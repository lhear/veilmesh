use crate::{
    config::{self, Signal},
    tls::{self, Key},
};
use anyhow::{anyhow, bail, ensure, Context, Result};
use aws_lc_rs::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM};
use percent_encoding::percent_decode_str;
use rumqttc::{
    AsyncClient, Broker, Event, EventLoop, LastWill, MqttOptions, Packet, PublishOptions, QoS,
    SubscribeFilter, TlsConfiguration, Transport,
};
use rustls::pki_types::{pem::PemObject, CertificateDer};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    io,
    net::{IpAddr, SocketAddrV6},
    sync::Arc,
    time::Duration,
};
use tokio::sync::{mpsc, watch};
use tracing::{info, warn};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Peer {
    pub public_key: Key,
    pub address: IpAddr,
    pub endpoint: Option<SocketAddrV6>,
    pub sni: String,
    pub boot: u64,
    pub mtu: u16,
}
#[derive(Serialize, Deserialize)]
enum Message {
    Online(Peer),
    Offline {
        key: Key,
        boot: u64,
    },
    Wake {
        from: Key,
        boot: u64,
        target_boot: u64,
    },
}
pub enum Update {
    BrokerAddresses(HashSet<IpAddr>, tokio::sync::oneshot::Sender<bool>),
    Snapshot,
    Online(Peer),
    Offline(Key, u64),
    Wake(Key, u64),
}
pub struct Bus {
    pub reconnect: Arc<tokio::sync::Notify>,
    pub updates: mpsc::Receiver<Update>,
    pub connected: watch::Receiver<bool>,
    pub wake: mpsc::Sender<(Key, u64)>,
    pub local: watch::Sender<Peer>,
    task: tokio::task::JoinHandle<()>,
}
impl Drop for Bus {
    fn drop(&mut self) {
        self.task.abort();
    }
}
fn tag(data: &[u8]) -> String {
    config::encode(&Sha256::digest(data)[..16])
}
struct Room {
    prefix: String,
    cipher: LessSafeKey,
}
impl Room {
    fn new(cfg: &Signal) -> Result<Self> {
        Ok(Self {
            prefix: format!("{}/{}", crate::PROTOCOL, tag(cfg.room.as_bytes())),
            cipher: LessSafeKey::new(
                UnboundKey::new(&AES_256_GCM, &config::key(&cfg.room_key)?)
                    .map_err(|_| anyhow!("invalid AES key"))?,
            ),
        })
    }
    fn topic(&self, key: &Key, kind: &str) -> String {
        format!("{}/{}/{}", self.prefix, kind, tag(key))
    }
    fn seal(&self, topic: &str, msg: &Message) -> Result<Vec<u8>> {
        let nonce = config::random::<12>()?;
        let mut body = serde_json::to_vec(msg)?;
        self.cipher
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(topic.as_bytes()),
                &mut body,
            )
            .map_err(|_| anyhow!("encrypt signal"))?;
        Ok([nonce.as_slice(), &body].concat())
    }
    fn open(&self, topic: &str, bytes: &[u8]) -> Option<Message> {
        if bytes.len() > 2048 {
            return None;
        }
        let (nonce, sealed) = bytes.split_at_checked(12)?;
        let mut buf = sealed.to_vec();
        let msg = self
            .cipher
            .open_in_place(
                Nonce::assume_unique_for_key(nonce.try_into().ok()?),
                Aad::from(topic.as_bytes()),
                &mut buf,
            )
            .ok()?;
        serde_json::from_slice(msg).ok()
    }
}
fn options(cfg: &Signal, client_id: String) -> Result<MqttOptions> {
    let mut url = cfg.broker()?;
    let host = url.host().context("missing MQTT host")?.to_string();
    let creds = if !url.username().is_empty() || url.password().is_some() {
        Some((
            percent_decode_str(url.username())
                .decode_utf8()?
                .into_owned(),
            percent_decode_str(url.password().unwrap_or(""))
                .decode_utf8()?
                .into_owned(),
        ))
    } else {
        None
    };
    url.set_password(None).map_err(|_| anyhow!("invalid URL"))?;
    url.set_username("").map_err(|_| anyhow!("invalid URL"))?;
    let secure = !matches!(url.scheme(), "tcp" | "mqtt");
    let ws = url.scheme() == "wss";
    let port = url.port().unwrap_or(if ws {
        443
    } else if secure {
        8883
    } else {
        1883
    });
    if ws && url.path() == "/" {
        url.set_path("/mqtt");
    }
    let mut opts = if secure {
        let mut roots = rustls::RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        if let Some(file) = &cfg.ca_file {
            for cert in CertificateDer::pem_file_iter(file)? {
                roots.add(cert?)?;
            }
        }
        if let Some(pem) = &cfg.ca_pem {
            for cert in CertificateDer::pem_slice_iter(pem.as_bytes()) {
                roots.add(cert?)?;
            }
        }
        let tls = rustls::ClientConfig::builder_with_provider(tls::provider())
            .with_safe_default_protocol_versions()?
            .with_root_certificates(roots)
            .with_no_client_auth();
        let tls = TlsConfiguration::Rustls(Arc::new(tls));
        if ws {
            MqttOptions::websocket_with_tls_config(client_id, url.as_str(), tls)?
        } else {
            let mut opts = MqttOptions::new(client_id, Broker::tcp(host, port));
            opts.set_transport(Transport::Tls(tls));
            opts
        }
    } else {
        MqttOptions::new(client_id, Broker::tcp(host, port))
    };
    if let Some((user, pwd)) = creds {
        opts.set_credentials(user, pwd);
    }
    opts.set_keep_alive(cfg.keep_alive_secs)
        .set_clean_session(true)
        .set_max_packet_size(8192, 8192);
    Ok(opts)
}
// Use exactly the DNS answers excluded from TUN routing. TLS and WebSocket
// still use the configured hostname for SNI, certificate validation and Host.
async fn connect_broker(
    host: String,
    options: rumqttc::NetworkOptions,
    local: IpAddr,
    events: mpsc::Sender<Update>,
) -> io::Result<tokio::net::TcpStream> {
    let addresses: Vec<_> = tokio::net::lookup_host(host)
        .await?
        .filter(|a| a.ip().to_canonical() != local)
        .collect();
    if addresses.is_empty() {
        return Err(io::Error::other("no usable MQTT broker address"));
    }
    let (ready, applied) = tokio::sync::oneshot::channel();
    let ips = addresses.iter().map(|a| a.ip().to_canonical()).collect();
    events
        .send(Update::BrokerAddresses(ips, ready))
        .await
        .map_err(io::Error::other)?;
    if !applied.await.map_err(io::Error::other)? {
        return Err(io::Error::other(
            "MQTT broker route is still assigned to the TUN",
        ));
    }
    let mut targets = addresses.into_iter();
    let mut attempts = tokio::task::JoinSet::new();
    let mut next_attempt = tokio::time::Instant::now();
    let mut last_error = io::Error::other("no reachable MQTT broker address");
    while targets.len() > 0 || !attempts.is_empty() {
        tokio::select! {
            _ = tokio::time::sleep_until(next_attempt), if targets.len() > 0 => {
                let addr = targets.next().unwrap();
                attempts.spawn(rumqttc::default_socket_connect(addr.to_string(), options.clone()));
                next_attempt = tokio::time::Instant::now() + Duration::from_millis(250);
            }
            Some(result) = attempts.join_next(), if !attempts.is_empty() => {
                match result.map_err(io::Error::other)? {
                    Ok(socket) => return Ok(socket),
                    Err(error) => last_error = error,
                }
                next_attempt = tokio::time::Instant::now();
            }
        }
    }
    Err(last_error)
}
pub fn start(cfg: &Signal, local: Peer) -> Result<Bus> {
    let room = Room::new(cfg)?;
    let ep = room.topic(&local.public_key, "peer");
    let mut opts = options(cfg, tag(format!("{ep}/client").as_bytes()))?;
    let will = room.seal(
        &ep,
        &Message::Offline {
            key: local.public_key,
            boot: local.boot,
        },
    )?;
    opts.set_last_will(LastWill::new(&ep, will, QoS::AtLeastOnce, true));
    let local_ip = local.address;
    let (local_tx, mut local_rx) = watch::channel(local);
    let (events, updates) = mpsc::channel(128);
    let route_events = events.clone();
    opts.set_socket_connector(move |host, options| {
        connect_broker(host, options, local_ip, route_events.clone())
    });
    let (wake, mut outgoing) = mpsc::channel(64);
    let (connection, connected) = watch::channel(false);
    let reconnect = Arc::new(tokio::sync::Notify::new());
    let changed = reconnect.clone();
    let task = tokio::spawn(async move {
        let mut backoff = 1;
        loop {
            let (client, eventloop) = AsyncClient::builder(opts.clone()).capacity(64).build();
            let session = Session {
                connection: &connection,
                room: &room,
                events: &events,
                client,
                ep: &ep,
            };
            tokio::select! {
                result = session.run(eventloop, &mut local_rx, &mut outgoing, &mut backoff) => {
                    if let Err(e) = result { warn!("MQTT connection: {e}"); }
                }
                _ = changed.notified() => {
                    connection.send_replace(false);
                    backoff = 1;
                    continue;
                }
            }
            connection.send_replace(false);
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(backoff)) => (),
                _ = changed.notified() => { backoff = 1; continue; }
            }
            backoff = (backoff * 2).min(30);
        }
    });
    Ok(Bus {
        reconnect,
        connected,
        local: local_tx,
        wake,
        updates,
        task,
    })
}
struct Session<'a> {
    connection: &'a watch::Sender<bool>,
    room: &'a Room,
    events: &'a mpsc::Sender<Update>,
    client: AsyncClient,
    ep: &'a str,
}
impl Session<'_> {
    async fn announce(&self, local: &mut watch::Receiver<Peer>) -> Result<()> {
        let msg = Message::Online(local.borrow_and_update().clone());
        let data = self.room.seal(self.ep, &msg)?;
        self.client
            .publish(self.ep, data, PublishOptions::at_least_once().retained())
            .await?;
        Ok(())
    }
    async fn publish_updates(
        &self,
        local: &mut watch::Receiver<Peer>,
        wakes: &mut mpsc::Receiver<(Key, u64)>,
    ) -> Result<()> {
        self.announce(local).await?;
        self.connection.send_replace(true);
        loop {
            tokio::select! {
                change = local.changed() => {
                    change?;
                    self.announce(local).await?;
                }
                wake = wakes.recv() => {
                    let Some((to, target_boot)) = wake else { bail!("mesh stopped") };
                    let topic = self.room.topic(&to, "wake");
                    let peer = local.borrow();
                    let msg = Message::Wake { from: peer.public_key, boot: peer.boot, target_boot };
                    let data = self.room.seal(&topic, &msg)?;
                    let _ = self.client.try_publish(topic, data, PublishOptions::at_most_once());
                }
            }
        }
    }
    async fn run(
        &self,
        mut poll: EventLoop,
        local: &mut watch::Receiver<Peer>,
        wakes: &mut mpsc::Receiver<(Key, u64)>,
        backoff: &mut u64,
    ) -> Result<()> {
        let (key, boot) = {
            let peer = local.borrow();
            (peer.public_key, peer.boot)
        };
        let wake_topic = self.room.topic(&key, "wake");
        let mut online = false;
        let mut stable_until = None;
        // Keep polling the socket while an announcement waits for request queue space.
        let writes = self.publish_updates(local, wakes);
        tokio::pin!(writes);
        loop {
            tokio::select! {
                ev=poll.poll()=>match ev? {
                    Event::Incoming(Packet::ConnAck(_))=>{
                        self.client.try_subscribe_many([SubscribeFilter::new(format!("{}/peer/+",self.room.prefix),QoS::AtLeastOnce),SubscribeFilter::new(wake_topic.clone(),QoS::AtLeastOnce)])?;
                        self.events.send(Update::Snapshot).await?;
                    }
                    Event::Incoming(Packet::SubAck(ack))=>{
                        ensure!(ack.return_codes.len()==2 && ack.return_codes.iter().all(|s|matches!(s,rumqttc::SubscribeReasonCode::Success(_))),"broker rejected subscriptions");
                        online=true;
                        stable_until=Some(tokio::time::Instant::now()+Duration::from_secs(30));
                        info!("MQTT room subscribed");
                    }
                    Event::Incoming(Packet::Publish(p))=>{
                        let Ok(topic) = std::str::from_utf8(&p.topic) else { continue };
                        let update=match self.room.open(topic,&p.payload) {
                            Some(Message::Online(peer)) if peer.public_key!=key && topic==self.room.topic(&peer.public_key,"peer")=> Update::Online(peer),
                            Some(Message::Offline{key:other,boot}) if other!=key && topic==self.room.topic(&other,"peer")=>Update::Offline(other,boot),
                            Some(Message::Wake{from,boot:sender_boot,target_boot}) if !p.retain && topic==wake_topic && boot==target_boot=>Update::Wake(from,sender_boot),
                            _=>continue,
                        };
                        self.events.send(update).await?;
                    }
                    _=>()
                },
                result = &mut writes, if online => return result,
                _ = async {
                    if let Some(until) = stable_until {
                        tokio::time::sleep_until(until).await;
                    }
                }, if stable_until.is_some() => {
                    *backoff=1;
                    stable_until=None;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn retained_announcement_uses_acknowledged_qos() {
        let cfg = Signal {
            room: "test".into(),
            room_key: config::encode(&[1; 32]),
            url: "tcp://localhost".into(),
            keep_alive_secs: 45,
            ca_file: None,
            ca_pem: None,
        };
        let room = Room::new(&cfg).unwrap();
        let (tx, requests) = flume::bounded(1);
        let client = AsyncClient::from_senders(tx);
        let (events, _updates) = mpsc::channel(1);
        let (connection, _connected) = watch::channel(false);
        let peer = Peer {
            public_key: Key::fixture(2),
            address: "10.0.0.2".parse().unwrap(),
            endpoint: None,
            sni: "peer.example".into(),
            boot: 17,
            mtu: 1280,
        };
        let topic = room.topic(&peer.public_key, "peer");
        let session = Session {
            room: &room,
            client,
            events: &events,
            connection: &connection,
            ep: &topic,
        };
        let (_tx, mut rx) = watch::channel(peer.clone());
        session.announce(&mut rx).await.unwrap();
        let Ok(rumqttc::Request::Publish(packet)) = requests.try_recv() else {
            panic!("missing announcement")
        };
        assert_eq!(
            std::str::from_utf8(&packet.topic).unwrap(),
            format!(
                "veilmesh/{}/peer/{}",
                tag(cfg.room.as_bytes()),
                tag(&peer.public_key)
            )
        );
        assert!(packet.retain);
        assert_eq!(packet.qos, QoS::AtLeastOnce);
        assert!(
            matches!(room.open(std::str::from_utf8(&packet.topic).unwrap(), &packet.payload), Some(Message::Online(p)) if p == peer)
        );
    }

    #[tokio::test]
    async fn broker_waits_for_route_exclusion_before_dialing() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, mut rx) = mpsc::channel(1);
        let dial = tokio::spawn(connect_broker(
            format!("localhost:{}", addr.port()),
            Default::default(),
            "10.0.0.2".parse().unwrap(),
            tx,
        ));
        let Some(Update::BrokerAddresses(ips, applied)) = rx.recv().await else {
            panic!("missing route update")
        };
        assert!(ips.contains(&addr.ip()));
        assert!(
            tokio::time::timeout(Duration::from_millis(10), listener.accept())
                .await
                .is_err()
        );
        applied.send(true).unwrap();
        assert_eq!(dial.await.unwrap().unwrap().peer_addr().unwrap(), addr);

        let (tx, mut rx) = mpsc::channel(1);
        let dial = tokio::spawn(connect_broker(
            addr.to_string(),
            Default::default(),
            "10.0.0.2".parse().unwrap(),
            tx,
        ));
        let Some(Update::BrokerAddresses(_, applied)) = rx.recv().await else {
            panic!("missing route update")
        };
        applied.send(false).unwrap();
        assert!(dial.await.unwrap().is_err());
    }

    #[test]
    fn signals_authenticate_topic_payload_and_room_secret() {
        let mut cfg: Signal =
            toml::from_str("room='test'\nurl='tcp://localhost'\nroom_key=''").unwrap();
        cfg.room_key = config::encode(&[1; 32]);
        let room = Room::new(&cfg).unwrap();
        let msg = Message::Offline {
            key: Key::fixture(2),
            boot: 3,
        };
        let mut wire = room.seal("peer", &msg).unwrap();
        assert!(room.open("peer", &wire).is_some());
        assert_ne!(room.seal("peer", &msg).unwrap(), wire);
        assert!(room.open("wake", &wire).is_none());
        cfg.room_key = config::encode(&[4; 32]);
        assert!(Room::new(&cfg).unwrap().open("peer", &wire).is_none());
        *wire.last_mut().unwrap() ^= 1;
        assert!(room.open("peer", &wire).is_none());
    }

    #[test]
    fn ipv6_tcp_broker_keeps_uri_brackets_for_socket_resolution() {
        let cfg = Signal {
            url: "tcp://[fd00::1]:1883".into(),
            room: "test".into(),
            room_key: config::encode(&[1; 32]),
            ca_file: None,
            ca_pem: None,
            keep_alive_secs: 45,
        };
        assert_eq!(
            options(&cfg, "test".into()).unwrap().broker().tcp_address(),
            Some(("[fd00::1]", 1883))
        );
    }
}

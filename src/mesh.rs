use crate::{
    config::{self, Config},
    device::{Device, Platform},
    net, packet,
    signal::{self, Bus, Peer, Update},
    socket, tcp,
    tls::{self, Identity, Key, Trusted},
};
use anyhow::{anyhow, Context, Result};
use bytes::Bytes;
use quinn::{Connection, Endpoint};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    net::{IpAddr, Ipv6Addr, SocketAddr, SocketAddrV6, UdpSocket},
    sync::Arc,
    time::Duration,
};
use tokio::{
    sync::{mpsc, watch},
    task::{AbortHandle, Id, JoinSet},
    time::{self, Instant},
};
use tracing::{debug, info, warn};

const MAX_PEERS: usize = 512;
const MAX_PENDING: usize = 32;
const MAX_PENDING_TOTAL: usize = 1024;
const RETRY: Duration = Duration::from_secs(3);
const DIAL_TIMEOUT: Duration = Duration::from_secs(8);
const EPISODE: Duration = Duration::from_secs(12);

struct Link {
    conn: Connection,
    last_data: Instant,
}
impl Drop for Link {
    fn drop(&mut self) {
        self.conn.close(0u8.into(), b"session ended");
    }
}
struct Pending {
    packets: VecDeque<Bytes>,
    started: Instant,
    attempt: Option<Instant>,
    dial: Option<AbortHandle>,
}
impl Default for Pending {
    fn default() -> Self {
        Self {
            packets: VecDeque::new(),
            started: Instant::now(),
            attempt: None,
            dial: None,
        }
    }
}
impl Pending {
    fn reset_path(&mut self) {
        if let Some(dial) = self.dial.take() {
            dial.abort();
        }
        self.started = Instant::now();
        self.attempt = None;
    }

    fn finish_dial(&mut self, id: Id) -> bool {
        self.dial.take_if(|dial| dial.id() == id).is_some()
    }
}
fn queue_packet(pending: &mut Pending, packets: &mut usize, data: &[u8]) {
    if pending.packets.len() < MAX_PENDING && *packets < MAX_PENDING_TOTAL {
        pending.packets.push_back(Bytes::copy_from_slice(data));
        *packets += 1;
    }
}
impl Drop for Pending {
    fn drop(&mut self) {
        if let Some(dial) = &self.dial {
            dial.abort();
        }
    }
}
enum Data {
    Received(Key, usize, Bytes),
    Closed(Key, usize),
}
type Handshake = (Option<Key>, Result<Connection>);

fn peer_routes(
    peers: &HashMap<Key, Peer>,
    local: &Peer,
    broker: &HashSet<IpAddr>,
) -> HashMap<IpAddr, Key> {
    let mut owners = HashMap::new();
    for peer in peers.values() {
        owners
            .entry(peer.address)
            .and_modify(|owner| *owner = None)
            .or_insert(Some(peer.public_key));
    }
    // A host route through the TUN must never capture a known transport address.
    for endpoint in peers
        .values()
        .chain(std::iter::once(local))
        .filter_map(|p| p.endpoint)
    {
        owners.remove(&IpAddr::V6(*endpoint.ip()));
    }
    for ip in broker {
        owners.remove(ip);
    }
    owners
        .into_iter()
        .filter_map(|(ip, owner)| Some((ip, owner?)))
        .collect()
}

fn endpoint_matches(peer: &Peer, remote: SocketAddr) -> bool {
    let SocketAddr::V6(remote) = remote else {
        return false;
    };
    peer.endpoint
        .is_some_and(|endpoint| endpoint.ip() == remote.ip() && endpoint.port() == remote.port())
}

#[cfg(any(windows, target_os = "android"))]
#[derive(serde::Serialize)]
pub(crate) struct PeerStatus {
    address: IpAddr,
    endpoint: Option<SocketAddrV6>,
    sni: String,
    key: String,
    route: &'static str,
}

pub struct Mesh {
    #[cfg(any(windows, target_os = "android"))]
    directory: Option<watch::Sender<Vec<PeerStatus>>>,
    network_change: Arc<tokio::sync::Notify>,
    tcp: tcp::Streams,
    cfg: Config,
    broker_ips: HashSet<IpAddr>,
    awaiting_records: HashSet<Key>,
    directory_deadline: Option<Instant>,
    identity: Identity,
    trusted: Trusted,
    endpoint: Endpoint,
    punch: UdpSocket,
    token: [u8; 16],
    device: Device,
    route_retry: Option<Instant>,
    bus: Bus,
    local: Peer,
    peers: HashMap<Key, Peer>,
    routes: HashMap<IpAddr, Key>,
    held_routes: HashMap<IpAddr, Key>,
    links: HashMap<Key, Link>,
    pending: HashMap<Key, Pending>,
    pending_packets: usize,
    hands: JoinSet<Handshake>,
    send: mpsc::Sender<Data>,
    recv: mpsc::Receiver<Data>,
    readers: JoinSet<()>,
}
impl Mesh {
    pub fn open(cfg: Config, platform: Platform) -> Result<Self> {
        let broker_ip = config::broker_ip(&cfg.signal.broker()?);
        let identity = Identity::new(&cfg.interface)?;
        let trusted = Trusted::default();
        let server = identity.server(trusted.clone())?;
        let i = &cfg.interface;
        let (endpoint, punch) = socket::bind(
            Some(server),
            i.advertise_ipv6.unwrap_or(Ipv6Addr::UNSPECIFIED),
            i.listen_port,
            i.mtu,
        )?;
        let ip = i.advertise_ipv6.or_else(net::public_ipv6);
        anyhow::ensure!(
            ip.map(IpAddr::V6) != Some(i.address.addr()),
            "virtual address matches local transport address"
        );
        let sni = if i.sni.is_empty() {
            let prefix = u64::from_be_bytes(identity.public[1..9].try_into()?);
            format!("vm-{prefix:016x}.invalid")
        } else {
            rustls::pki_types::DnsName::try_from(i.sni.as_str())?
                .as_ref()
                .to_owned()
        };
        let port = punch.local_addr()?.port();
        let local = Peer {
            address: i.address.addr(),
            sni,
            public_key: identity.public,
            endpoint: ip.map(|ip| SocketAddrV6::new(ip, port, 0, 0)),
            boot: u64::from_ne_bytes(config::random()?),
            mtu: i.mtu,
        };
        let device = Device::open(i, platform)?;
        let bus = signal::start(&cfg.signal, local.clone())?;
        info!(ip=%local.address,endpoint=?local.endpoint,sni=%local.sni,"mesh started");
        let (send, recv) = mpsc::channel(256);
        Ok(Self {
            #[cfg(any(windows, target_os = "android"))]
            directory: None,
            network_change: Arc::default(),
            tcp: tcp::Streams::new(local.address, local.mtu),
            cfg,
            broker_ips: broker_ip.into_iter().collect(),
            awaiting_records: HashSet::new(),
            directory_deadline: None,
            identity,
            trusted,
            endpoint,
            punch,
            token: config::random()?,
            device,
            route_retry: None,
            bus,
            local,
            peers: Default::default(),
            routes: Default::default(),
            held_routes: Default::default(),
            links: Default::default(),
            pending: Default::default(),
            pending_packets: 0,
            hands: JoinSet::new(),
            send,
            recv,
            readers: JoinSet::new(),
        })
    }
    #[cfg(any(windows, target_os = "android"))]
    pub(crate) fn with_directory(mut self, directory: watch::Sender<Vec<PeerStatus>>) -> Self {
        self.directory = Some(directory);
        self
    }

    pub(crate) fn network_change(&self) -> Arc<tokio::sync::Notify> {
        self.network_change.clone()
    }

    pub(crate) fn observe(&self) -> (watch::Receiver<bool>, watch::Receiver<Peer>) {
        (self.bus.connected.clone(), self.bus.local.subscribe())
    }
    pub async fn run(mut self, mut stop: watch::Receiver<bool>) -> Result<()> {
        let mut reader = crate::device::packets::PacketReader::new(&self.device, self.local.mtu);
        let mut address_check = time::interval(Duration::from_secs(15));
        address_check.set_missed_tick_behavior(time::MissedTickBehavior::Skip);
        let mut maintenance = time::interval(Duration::from_secs(1));
        maintenance.set_missed_tick_behavior(time::MissedTickBehavior::Skip);
        while !*stop.borrow() {
            let deadline = self.tcp.deadline();
            let ready = self.directory_deadline.is_none();
            tokio::select! {
                _ = stop.changed() => break,
                n = self.device.tun.recv(&mut reader.buffer), if ready => {
                    let n = match n {
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                        n => n.context("read TUN")?,
                    };
                    anyhow::ensure!(n > 0, "TUN closed");
                    let mut count = reader.dispatch(n, |ip| self.outbound(ip));
                    // Amortize stream framing over packets already waiting on the TUN.
                    // Return to select regularly so control messages and timers stay responsive.
                    while count < 32 {
                        match self.device.tun.try_recv(&mut reader.buffer) {
                            Ok(0) => anyhow::bail!("TUN closed"),
                            Ok(n) => count += reader.dispatch(n, |ip| self.outbound(ip)),
                            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => break,
                            Err(e) => return Err(e).context("read TUN"),
                        }
                    }
                    self.tcp.flush_packets(&mut self.device);
                }
                update = self.bus.updates.recv() => self.update(update.context("signal worker stopped")?)?,
                event = self.tcp.events.recv(), if ready => {
                    let event = event.context("TCP worker stopped")?;
                    let key = event.peer();
                    if let (Some(peer), Some(link)) = (self.peers.get(&key), self.links.get_mut(&key)) {
                        if self.routes.get(&peer.address) == Some(&key) {
                            link.last_data = Instant::now();
                            self.tcp.event(event, peer, &link.conn, &mut self.device);
                        }
                    }
                }
                _ = tcp::Streams::timer(self.directory_deadline), if !ready => self.finish_directory()?,
                _ = tcp::Streams::timer(deadline), if ready => self.tcp.timers(&mut self.device),
                packet = self.recv.recv(), if ready => self.inbound(packet.context("data worker stopped")?)?,
                incoming = self.endpoint.accept(), if ready => {
                    let incoming = incoming.context("QUIC endpoint stopped")?;
                    if self.hands.len() >= 64 {
                        incoming.refuse();
                    } else if !incoming.remote_address_validated() && incoming.may_retry() {
                        let _ = incoming.retry();
                    } else {
                        self.hands.spawn(async move { (None, handshake(incoming).await) });
                    }
                }
                Some(result) = self.hands.join_next_with_id(), if ready && !self.hands.is_empty() => {
                    match result {
                        Ok((id, (expected, outcome))) => self.connected(id, expected, outcome),
                        Err(error) if error.is_cancelled() => (),
                        Err(error) => return Err(error.into()),
                    }
                }
                Some(res) = self.readers.join_next(), if !self.readers.is_empty() => res?,
                _ = address_check.tick(), if self.cfg.interface.advertise_ipv6.is_none() => self.check_path(false)?,
                _ = self.network_change.notified() => {
                    self.check_path(true)?;
                    self.bus.reconnect.notify_one();
                }
                _ = maintenance.tick(), if ready && (!self.pending.is_empty() || !self.links.is_empty() || self.route_retry.is_some() || !self.held_routes.is_empty() || deadline.is_some()) => self.maintain(),
            }
        }
        self.endpoint.close(0u8.into(), b"shutdown");
        Ok(())
    }
    fn check_path(&mut self, force: bool) -> Result<()> {
        let i = &self.cfg.interface;
        let ip = i.advertise_ipv6.or_else(net::public_ipv6);
        if !force && ip == self.local.endpoint.map(|addr| *addr.ip()) {
            return Ok(());
        }
        for key in self.links.keys() {
            self.pending.entry(*key).or_default();
        }
        self.links.clear();
        self.tcp.detach_all();
        self.hands = JoinSet::new();
        for pending in self.pending.values_mut() {
            pending.reset_path();
        }
        if force && i.listen_port == 0 && ip.is_some() {
            // A socket created on a previous Android default network can retain its network mark.
            match socket::bind(
                Some(self.identity.server(self.trusted.clone())?),
                i.advertise_ipv6.unwrap_or(Ipv6Addr::UNSPECIFIED),
                0,
                i.mtu,
            ) {
                Ok((endpoint, punch)) => {
                    self.endpoint = endpoint;
                    self.punch = punch;
                }
                Err(error) => warn!(%error,"could not replace UDP socket after network change"),
            }
        }
        let port = self.punch.local_addr()?.port();
        self.local.endpoint = ip.map(|ip| SocketAddrV6::new(ip, port, 0, 0));
        self.bus.local.send_replace(self.local.clone());
        info!(endpoint=?self.local.endpoint,"local network changed");
        self.refresh_routes()
    }

    fn update(&mut self, update: Update) -> Result<()> {
        match update {
            Update::BrokerAddresses(ips, ready) => {
                if ips != self.broker_ips || self.route_retry.is_some() {
                    self.broker_ips = ips;
                    self.refresh_routes()?;
                }
                let _ = ready.send(self.broker_ips.iter().all(|ip| !self.device.has_route(ip)));
                return Ok(());
            }
            Update::Snapshot => {
                // MQTT has no end-of-retained-records marker. Keep the authenticated
                // transports, but pause forwarding until the old directory is reconciled.
                self.awaiting_records = self.peers.keys().copied().collect();
                if !self.awaiting_records.is_empty() {
                    self.directory_deadline
                        .get_or_insert(Instant::now() + Duration::from_secs(5));
                }
                return Ok(());
            }
            Update::Online(p) => {
                self.awaiting_records.remove(&p.public_key);
                if self.peers.get(&p.public_key) == Some(&p) {
                    return self.finish_if_confirmed();
                }
                let was_connected = self.links.remove(&p.public_key).is_some();
                self.tcp.detach(p.public_key);
                if self
                    .peers
                    .get(&p.public_key)
                    .is_some_and(|old| old.boot == p.boot && old.address == p.address)
                {
                    if was_connected {
                        self.pending.entry(p.public_key).or_default();
                    }
                    if let Some(pending) = self.pending.get_mut(&p.public_key) {
                        pending.reset_path();
                    }
                } else {
                    self.remove_pending(p.public_key);
                }
                // A withdrawn/invalid replacement also revokes the previous endpoint.
                if config::usable(self.cfg.interface.address, p.address)
                    && p.address != self.local.address
                    && config::valid_sni(&p.sni)
                    && p.mtu == self.local.mtu
                    && p.endpoint.is_some_and(|a| {
                        config::underlay(*a.ip())
                            && a.port() != 0
                            && a.scope_id() == 0
                            && a.flowinfo() == 0
                            && IpAddr::V6(*a.ip()) != p.address
                            && IpAddr::V6(*a.ip()) != self.local.address
                    })
                {
                    if self.peers.len() >= MAX_PEERS && !self.peers.contains_key(&p.public_key) {
                        // A full old snapshot must leave space for freshly confirmed peers.
                        let Some(stale) = self.awaiting_records.iter().next().copied() else {
                            return Ok(());
                        };
                        self.awaiting_records.remove(&stale);
                        self.peers.remove(&stale);
                        self.tcp.detach(stale);
                    }
                    // A broker may have evicted our retained advertisement. Reply once
                    // to a new peer/boot so late joiners can authenticate our handshake.
                    let new_boot = self
                        .peers
                        .get(&p.public_key)
                        .is_none_or(|old| old.boot != p.boot);
                    self.peers.insert(p.public_key, p);
                    if new_boot {
                        self.bus.local.send_replace(self.local.clone());
                    }
                } else {
                    if p.endpoint.is_some()
                        || self
                            .peers
                            .get(&p.public_key)
                            .is_some_and(|old| old.boot != p.boot || old.address != p.address)
                    {
                        self.tcp.forget(p.public_key, &mut self.device);
                    }
                    self.peers.remove(&p.public_key);
                }
            }
            Update::Offline(key, boot) => {
                if !self.peers.get(&key).is_some_and(|p| p.boot == boot) {
                    return Ok(());
                }
                self.tcp.detach(key);
                self.peers.remove(&key);
                self.awaiting_records.remove(&key);
            }
            Update::Wake(key, boot) => {
                if self.directory_deadline.is_none()
                    && self.peers.get(&key).is_some_and(|p| {
                        p.boot == boot && self.routes.get(&p.address) == Some(&key)
                    })
                    && !self.links.contains_key(&key)
                {
                    self.pending.entry(key).or_default();
                    self.attempt(key, false);
                }
                return Ok(());
            }
        }
        if self.directory_deadline.is_some() {
            return self.finish_if_confirmed();
        }
        self.refresh_routes()
    }
    fn finish_if_confirmed(&mut self) -> Result<()> {
        if self.directory_deadline.is_some() && self.awaiting_records.is_empty() {
            self.finish_directory()?;
        }
        Ok(())
    }
    fn finish_directory(&mut self) -> Result<()> {
        for key in self.awaiting_records.drain() {
            self.peers.remove(&key);
            self.tcp.detach(key);
        }
        self.directory_deadline = None;
        self.refresh_routes()
    }
    fn refresh_routes(&mut self) -> Result<()> {
        let routes = peer_routes(&self.peers, &self.local, &self.broker_ips);
        let keys: HashSet<_> = routes.values().copied().collect();
        let revoked: Vec<_> = self
            .links
            .keys()
            .filter(|k| !keys.contains(*k))
            .copied()
            .collect();
        for key in revoked {
            self.links.remove(&key);
            self.tcp.detach(key);
        }
        self.tcp.validate(&self.peers, &routes, &mut self.device);
        self.retain_pending(|key, _| keys.contains(key));
        *self
            .trusted
            .write()
            .map_err(|_| anyhow!("trust store unavailable"))? = keys;
        // Keep the OS route of a surviving TCP socket while MQTT rebuilds its directory.
        // Authorization always uses the fresh routes below, never this grace period.
        self.held_routes.extend(
            self.routes
                .iter()
                .filter(|(ip, _)| !routes.contains_key(ip))
                .map(|(ip, key)| (*ip, *key)),
        );
        let mut occupied: HashSet<_> = self.peers.values().map(|p| p.address).collect();
        occupied.extend(
            self.peers
                .values()
                .chain(std::iter::once(&self.local))
                .filter_map(|p| p.endpoint.map(|e| IpAddr::V6(*e.ip()))),
        );
        occupied.extend(&self.broker_ips);
        self.held_routes
            .retain(|ip, _| !occupied.contains(ip) && self.tcp.needs_route(*ip));
        self.routes = routes;
        self.sync_routes();
        Ok(())
    }
    fn remove_pending(&mut self, key: Key) {
        if let Some(pending) = self.pending.remove(&key) {
            self.pending_packets -= pending.packets.len();
        }
    }
    fn retain_pending(&mut self, mut keep: impl FnMut(&Key, &Pending) -> bool) {
        let mut retained_packets = 0;
        self.pending.retain(|key, pending| {
            if keep(key, pending) {
                retained_packets += pending.packets.len();
                true
            } else {
                false
            }
        });
        self.pending_packets = retained_packets;
    }
    fn sync_routes(&mut self) {
        self.route_retry = match self.device.sync(
            self.routes
                .keys()
                .chain(self.held_routes.keys())
                .copied()
                .collect(),
        ) {
            Ok(()) => None,
            Err(e) => {
                warn!("route update: {e:#}");
                Some(Instant::now() + Duration::from_secs(10))
            }
        };
        #[cfg(any(windows, target_os = "android"))]
        if let Some(directory) = &self.directory {
            let mut peers: Vec<_> = self
                .peers
                .values()
                .map(|peer| PeerStatus {
                    address: peer.address,
                    endpoint: peer.endpoint,
                    sni: peer.sni.clone(),
                    key: config::encode(&peer.public_key),
                    route: if self.routes.get(&peer.address) != Some(&peer.public_key) {
                        "conflict"
                    } else if self.device.has_route(&peer.address) {
                        "ready"
                    } else {
                        "pending"
                    },
                })
                .collect();
            peers.sort_by(|a, b| (a.address, &a.key).cmp(&(b.address, &b.key)));
            directory.send_replace(peers);
        }
    }
    fn outbound(&mut self, data: &[u8]) {
        let Some((src, dst)) = packet::addresses(data) else {
            return;
        };
        if src != self.local.address || data.len() > self.local.mtu as usize {
            return;
        }
        let Some(&key) = self.routes.get(&dst) else {
            if let Some(key) = self.held_routes.get(&dst) {
                self.tcp.held_packet(*key, data, &mut self.device);
            }
            return;
        };
        let connection = self.links.get(&key).map(|link| &link.conn);
        if let Some(peer) = self.peers.get(&key) {
            if self.tcp.packet(peer, connection, data, &mut self.device) {
                if connection.is_none() && self.tcp.needs_connection(key) {
                    self.pending.entry(key).or_default();
                    self.attempt(key, true);
                }
                return;
            }
        }
        if let Some(link) = self.links.get_mut(&key) {
            if link
                .conn
                .send_datagram(Bytes::copy_from_slice(data))
                .is_ok()
            {
                link.last_data = Instant::now();
                return;
            }
            self.links.remove(&key);
            self.tcp.detach(key);
        }
        let pending = self.pending.entry(key).or_default();
        queue_packet(pending, &mut self.pending_packets, data);
        self.attempt(key, true);
    }
    fn attempt(&mut self, key: Key, notify: bool) {
        let Some(p) = self.peers.get(&key) else {
            return;
        };
        let Some(addr) = p.endpoint else { return };
        let Some(pending) = self.pending.get_mut(&key) else {
            return;
        };
        if pending.attempt.is_some_and(|t| t.elapsed() < RETRY) {
            return;
        }
        pending.attempt = Some(Instant::now());
        // This socket is a duplicate of the one carrying QUIC, including its source port.
        for _ in 0..3 {
            let _ = self.punch.send_to(&self.token, addr);
        }
        if notify {
            let _ = self.bus.wake.try_send((key, p.boot));
        }
        // Only one side dials, even if both TUNs see their first packet simultaneously.
        if self.local.public_key > key || pending.dial.is_some() || self.hands.len() >= 64 {
            return;
        }
        let dial = self
            .identity
            .client(key)
            .and_then(|cfg| Ok(self.endpoint.connect_with(cfg, addr.into(), &p.sni)?));
        match dial {
            Ok(connecting) => {
                pending.dial = Some(
                    self.hands
                        .spawn(async move { (Some(key), handshake(connecting).await) }),
                );
            }
            Err(e) => warn!("QUIC dial: {e:#}"),
        }
    }
    fn connected(&mut self, id: Id, expected: Option<Key>, result: Result<Connection>) {
        if let Some(key) = expected {
            if !self
                .pending
                .get_mut(&key)
                .is_some_and(|p| p.finish_dial(id))
            {
                return;
            }
        }
        let conn = match result {
            Ok(c) => c,
            Err(e) => {
                debug!("QUIC handshake: {e:#}");
                return;
            }
        };
        let Some(key) = tls::peer_key(&conn) else {
            return;
        };
        let Some(peer) = self.peers.get(&key) else {
            return;
        };
        if self.routes.get(&peer.address) != Some(&key)
            || !endpoint_matches(peer, conn.remote_address())
            || self.links.contains_key(&key)
            || conn.max_datagram_size().unwrap_or(0) < self.local.mtu as usize
        {
            return;
        }
        if let Some(want) = expected {
            if key != want {
                return;
            }
        } else {
            let sni = conn
                .handshake_data()
                .and_then(|h| h.downcast::<quinn::crypto::rustls::HandshakeData>().ok())
                .and_then(|h| h.server_name);
            if key > self.local.public_key
                || !sni
                    .as_deref()
                    .is_some_and(|s| s.eq_ignore_ascii_case(&self.local.sni))
            {
                return;
            }
        }
        let id = conn.stable_id();
        let sender = self.send.clone();
        let reader = conn.clone();
        self.readers.spawn(async move {
            while let Ok(bytes) = reader.read_datagram().await {
                if sender.send(Data::Received(key, id, bytes)).await.is_err() {
                    return;
                }
            }
            let _ = sender.send(Data::Closed(key, id)).await;
        });
        self.tcp.connected(peer, &conn);
        let pending = self.pending.remove(&key);
        info!(peer=%peer.address,"QUIC session established");
        self.links.insert(
            key,
            Link {
                conn,
                last_data: Instant::now(),
            },
        );
        if let Some(mut pending) = pending {
            self.pending_packets -= pending.packets.len();
            for data in pending.packets.drain(..) {
                self.outbound(&data);
            }
            self.tcp.flush_packets(&mut self.device);
        }
    }
    fn inbound(&mut self, data: Data) -> Result<()> {
        match data {
            Data::Received(key, id, bytes) => {
                let Some(link) = self.links.get_mut(&key) else {
                    return Ok(());
                };
                if link.conn.stable_id() != id || bytes.len() > self.local.mtu as usize {
                    return Ok(());
                }
                if let Some((src, dst)) = packet::addresses(&bytes) {
                    if dst == self.local.address && self.routes.get(&src) == Some(&key) {
                        match crate::device::packets::send_packet(&self.device.tun, &bytes) {
                            Ok(_) => (),
                            Err(e)
                                if matches!(
                                    e.kind(),
                                    std::io::ErrorKind::WouldBlock
                                        | std::io::ErrorKind::Interrupted
                                ) =>
                            {
                                return Ok(())
                            }
                            Err(e) => return Err(e).context("write TUN"),
                        }
                        link.last_data = Instant::now();
                    }
                }
            }
            Data::Closed(key, id) => {
                if self
                    .links
                    .get(&key)
                    .is_some_and(|l| l.conn.stable_id() == id)
                {
                    let link = self.links.remove(&key).unwrap();
                    let idle = self.cfg.interface.keepalive_secs == 0
                        && matches!(
                            link.conn.close_reason(),
                            Some(quinn::ConnectionError::TimedOut)
                        );
                    self.tcp.disconnected(key, idle);
                    if self.tcp.needs_connection(key) {
                        self.pending.entry(key).or_default();
                    }
                }
            }
        }
        Ok(())
    }
    fn maintain(&mut self) {
        let held = self.held_routes.len();
        self.held_routes.retain(|ip, _| self.tcp.needs_route(*ip));
        if held != self.held_routes.len() || self.route_retry.is_some_and(|t| t <= Instant::now()) {
            self.sync_routes();
        }
        let linger = Duration::from_secs(self.cfg.interface.linger_secs.into());
        self.links
            .retain(|key, link| self.tcp.active(*key) || link.last_data.elapsed() < linger);
        self.retain_pending(|_, pending| pending.started.elapsed() < EPISODE);
        for key in self.routes.values() {
            if !self.links.contains_key(key) && self.tcp.needs_connection(*key) {
                self.pending.entry(*key).or_default();
            }
        }
        for key in self.pending.keys().copied().collect::<Vec<_>>() {
            self.attempt(key, true);
        }
    }
}

async fn handshake(
    future: impl std::future::IntoFuture<Output = Result<Connection, quinn::ConnectionError>>,
) -> Result<Connection> {
    Ok(time::timeout(DIAL_TIMEOUT, future).await??)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn peer(id: u8, address: &str, endpoint: &str) -> Peer {
        Peer {
            public_key: Key::fixture(id),
            address: address.parse().unwrap(),
            endpoint: Some(SocketAddrV6::new(endpoint.parse().unwrap(), 3333, 0, 0)),
            sni: "node.example".into(),
            boot: 1,
            mtu: 1280,
        }
    }

    #[test]
    fn conflicts_block_only_the_affected_routes_and_clear_on_departure() {
        let local = peer(1, "fd00::1", "fd01::1");
        let a = peer(2, "fd00::2", "fd01::2");
        let b = peer(3, "fd00::3", "fd01::3");
        let mut peers = HashMap::from([(a.public_key, a.clone()), (b.public_key, b.clone())]);
        let original = peer_routes(&peers, &local, &HashSet::new());
        assert_eq!(original.len(), 2);
        for (ip, outer) in [("fd00::2", "fd01::4"), ("fd01::1", "fd00::2")] {
            let conflicting = peer(4, ip, outer);
            peers.insert(conflicting.public_key, conflicting.clone());
            assert_eq!(
                peer_routes(&peers, &local, &HashSet::new()),
                HashMap::from([(b.address, b.public_key)])
            );
            peers.remove(&conflicting.public_key);
            assert_eq!(peer_routes(&peers, &local, &HashSet::new()), original);
        }
        assert_eq!(
            peer_routes(&peers, &local, &HashSet::from([b.address])),
            HashMap::from([(a.address, a.public_key)])
        );
    }

    #[test]
    fn a_handshake_must_come_from_the_currently_advertised_endpoint() {
        let peer = peer(2, "fd00::2", "fd01::2");
        let current = peer.endpoint.unwrap();
        assert!(endpoint_matches(&peer, current.into()));
        assert!(!endpoint_matches(
            &peer,
            SocketAddrV6::new(*current.ip(), current.port() + 1, 0, 0).into()
        ));
        assert!(!endpoint_matches(
            &peer,
            SocketAddrV6::new("fd01::3".parse().unwrap(), current.port(), 0, 0).into()
        ));
        assert!(!endpoint_matches(&peer, "192.0.2.2:3333".parse().unwrap()));
    }

    #[tokio::test]
    async fn replaced_dial_cannot_complete_the_current_attempt() {
        let mut hands = JoinSet::new();
        let old = hands.spawn(std::future::pending::<()>());
        let mut pending = Pending::default();
        pending.packets.push_back(Bytes::from_static(b"queued"));
        pending.dial = Some(old.clone());
        pending.reset_path();
        let new = hands.spawn(std::future::pending::<()>());
        pending.dial = Some(new.clone());
        assert!(hands.join_next().await.unwrap().unwrap_err().is_cancelled());
        assert!(!pending.finish_dial(old.id()));
        assert_eq!(pending.packets.len(), 1);
        assert_eq!(pending.dial.as_ref().unwrap().id(), new.id());
        drop(pending);
        assert!(hands.join_next().await.unwrap().unwrap_err().is_cancelled());
    }

    #[test]
    fn pending_packets_have_per_peer_and_global_limits() {
        let packet = vec![0; 9000];
        let mut packets = 0;
        let mut peers = Vec::new();
        for _ in 0..(MAX_PENDING_TOTAL / MAX_PENDING) {
            let mut pending = Pending::default();
            for _ in 0..MAX_PENDING {
                queue_packet(&mut pending, &mut packets, &packet);
            }
            peers.push(pending);
        }
        assert_eq!(packets, MAX_PENDING_TOTAL);
        assert!(peers.iter().all(|peer| peer.packets.len() == MAX_PENDING));
        queue_packet(&mut peers[0], &mut packets, &packet);
        assert_eq!(peers[0].packets.len(), MAX_PENDING);
    }
}

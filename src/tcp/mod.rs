mod flow;
mod local;
mod wire;

use crate::device::Device;
use crate::{config, packet, signal::Peer, tls::Key};
use bytes::Bytes;
use flow::Flow;
use quinn::Connection;
use smoltcp::wire::{IpProtocol, Ipv4Packet, Ipv6Packet, TcpOption, TcpPacket};
use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    sync::Arc,
};
use tokio::{
    sync::{mpsc, Semaphore},
    task::JoinSet,
    time::Instant,
};

pub(crate) use wire::Event;
pub(crate) const PER_PEER: u32 = 64;
pub(crate) const MAX_STREAM_WINDOW: u32 = 16 * 1024 * 1024;
const TOTAL: usize = 256;
type Id = [u8; 16];

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) struct FlowKey {
    peer: Key,
    local: u16,
    remote: u16,
}

fn segment(bytes: &[u8]) -> Option<TcpPacket<&[u8]>> {
    let payload = match bytes.first()? >> 4 {
        4 => {
            let ip = Ipv4Packet::new_checked(bytes).ok()?;
            if ip.header_len() != 20
                || ip.next_header() != IpProtocol::Tcp
                || ip.more_frags()
                || ip.frag_offset() != 0
            {
                return None;
            }
            ip.payload()
        }
        6 => {
            let ip = Ipv6Packet::new_checked(bytes).ok()?;
            if ip.next_header() != IpProtocol::Tcp {
                return None;
            }
            ip.payload()
        }
        _ => return None,
    };
    TcpPacket::new_checked(payload).ok()
}

// A SYN carrying application data or an end-to-end option such as TCP-AO
// must reach the remote kernel intact.
fn ordinary_syn(seg: &TcpPacket<&[u8]>) -> bool {
    if !seg.syn() || seg.ack() || seg.rst() || seg.fin() || !seg.payload().is_empty() {
        return false;
    }
    let mut options = seg.options();
    while !options.is_empty() {
        match TcpOption::parse(options) {
            Ok((_, TcpOption::EndOfList)) => break,
            Err(_) | Ok((_, TcpOption::Unknown { .. })) => return false,
            Ok((remaining, _)) => options = remaining,
        }
    }
    true
}

pub(crate) struct Streams {
    host: IpAddr,
    mtu: u16,
    flows: HashMap<FlowKey, Flow>,
    tx: mpsc::Sender<Event>,
    pub events: mpsc::Receiver<Event>,
    jobs: JoinSet<()>,
    budget: Arc<Semaphore>,
    next_timer: Option<Instant>,
    dirty: Vec<FlowKey>,
}
impl Streams {
    pub fn new(host: IpAddr, mtu: u16) -> Self {
        let (tx, events) = mpsc::channel(256);
        Self {
            host,
            mtu,
            flows: HashMap::new(),
            tx,
            events,
            jobs: JoinSet::new(),
            budget: Arc::new(Semaphore::new(32 * 1024 * 1024)),
            next_timer: None,
            dirty: Vec::new(),
        }
    }
    fn room(&self, peer: Key) -> bool {
        self.flows.len() < TOTAL
            && self.flows.keys().filter(|f| f.peer == peer).count() < PER_PEER as usize
    }
    pub fn active(&self, peer: Key) -> bool {
        self.flows.keys().any(|key| key.peer == peer)
    }
    pub fn needs_connection(&self, peer: Key) -> bool {
        self.flows
            .iter()
            .any(|(k, f)| k.peer == peer && f.recover_until.is_some())
    }
    pub fn deadline(&self) -> Option<Instant> {
        self.next_timer
    }
    pub async fn timer(deadline: Option<Instant>) {
        match deadline {
            Some(t) => tokio::time::sleep_until(t).await,
            None => std::future::pending().await,
        }
    }
    pub fn timers(&mut self, tun: &mut Device) {
        let now = Instant::now();
        let due: Vec<_> = self
            .flows
            .iter()
            .filter_map(|(&k, f)| f.next_poll().filter(|t| *t <= now).map(|_| k))
            .collect();
        self.next_timer = self
            .flows
            .values()
            .filter_map(Flow::next_poll)
            .filter(|t| *t > now)
            .min();
        for k in due {
            self.drive(k, tun, None);
        }
    }
    fn remove(&mut self, k: FlowKey, tun: &mut Device) {
        if let Some(mut f) = self.flows.remove(&k) {
            f.abort(tun);
        }
    }
    fn drive(&mut self, k: FlowKey, tun: &mut Device, packet: Option<&[u8]>) {
        let Some(f) = self.flows.get_mut(&k) else {
            return;
        };
        match f.drive(tun, packet, &self.budget) {
            Ok(false) => self.schedule(k),
            Ok(true) => {
                self.flows.remove(&k);
            }
            Err(e) => {
                tracing::debug!(local = k.local, remote = k.remote, "TCP flow ended: {e:#}");
                self.remove(k, tun);
            }
        }
    }
    fn schedule(&mut self, k: FlowKey) {
        if let Some(t) = self.flows.get(&k).and_then(Flow::next_poll) {
            self.next_timer = Some(t.min(self.next_timer.unwrap_or(t)));
        }
    }
    fn dial(&mut self, k: FlowKey, conn: &Connection, resume: bool) {
        while self.jobs.try_join_next().is_some() {}
        if resume {
            tracing::debug!(local = k.local, remote = k.remote, "resuming TCP stream");
        }
        self.schedule(k);
        let f = self.flows.get_mut(&k).unwrap();
        f.link = Some(conn.stable_id());
        self.jobs
            .spawn(wire::open(conn.clone(), k, f.id, resume, self.tx.clone()));
    }
    pub fn connected(&mut self, peer: &Peer, conn: &Connection) {
        while self.jobs.try_join_next().is_some() {}
        self.jobs
            .spawn(wire::accept(conn.clone(), peer.public_key, self.tx.clone()));
        let waiting: Vec<_> = self
            .flows
            .iter()
            .filter_map(|(&k, f)| {
                (k.peer == peer.public_key && f.boot == peer.boot && f.opener).then_some(k)
            })
            .collect();
        for k in waiting {
            self.dial(k, conn, true);
        }
    }
    pub fn detach_all(&mut self) {
        for f in self.flows.values_mut() {
            f.detach();
        }
        self.next_timer = self.flows.values().filter_map(Flow::next_poll).min();
    }
    pub fn detach(&mut self, peer: Key) {
        self.disconnected(peer, false);
    }
    pub fn disconnected(&mut self, peer: Key, idle_timeout: bool) {
        for (k, f) in &mut self.flows {
            if k.peer == peer {
                if idle_timeout {
                    f.park_after_idle_timeout();
                } else {
                    f.detach();
                }
            }
        }
        self.next_timer = self.flows.values().filter_map(Flow::next_poll).min();
    }
    pub fn needs_route(&self, ip: IpAddr) -> bool {
        self.flows
            .values()
            .any(|f| f.peer_ip == ip && f.needs_route())
    }
    pub fn forget(&mut self, peer: Key, tun: &mut Device) {
        let keys: Vec<_> = self
            .flows
            .keys()
            .filter(|k| k.peer == peer)
            .copied()
            .collect();
        for k in keys {
            self.remove(k, tun);
        }
    }

    pub fn validate(
        &mut self,
        peers: &HashMap<Key, Peer>,
        routes: &HashMap<IpAddr, Key>,
        tun: &mut Device,
    ) {
        let invalid: Vec<_> = self
            .flows
            .iter()
            .filter_map(|(&k, f)| {
                peers
                    .get(&k.peer)
                    .filter(|p| {
                        p.boot != f.boot
                            || p.address != f.peer_ip
                            || routes.get(&p.address) != Some(&k.peer)
                    })
                    .map(|_| k)
                    .or_else(|| {
                        routes
                            .get(&f.peer_ip)
                            .filter(|owner| **owner != k.peer)
                            .map(|_| k)
                    })
            })
            .collect();
        for k in invalid {
            self.remove(k, tun);
        }
    }

    pub fn held_packet(&mut self, peer: Key, bytes: &[u8], tun: &mut Device) {
        if let Some(seg) = segment(bytes) {
            let key = FlowKey {
                peer,
                local: seg.src_port(),
                remote: seg.dst_port(),
            };
            self.drive(key, tun, Some(bytes));
        }
    }

    pub fn packet(
        &mut self,
        peer: &Peer,
        conn: Option<&Connection>,
        bytes: &[u8],
        tun: &mut Device,
    ) -> bool {
        let Some(seg) = segment(bytes) else {
            return false;
        };
        let k = FlowKey {
            peer: peer.public_key,
            local: seg.src_port(),
            remote: seg.dst_port(),
        };
        if !self.flows.contains_key(&k) {
            let Some(conn) = conn else { return false };
            if !ordinary_syn(&seg) {
                return false;
            }
            let Some((src, dst)) = packet::addresses(bytes) else {
                return true;
            };
            if !seg.verify_checksum(&src.into(), &dst.into()) || !self.room(k.peer) {
                return true;
            }
            let flow = config::random().and_then(|id| {
                Flow::new(
                    SocketAddr::new(self.host, k.local),
                    SocketAddr::new(peer.address, k.remote),
                    self.mtu,
                    id,
                    peer.boot,
                    Some(Bytes::copy_from_slice(bytes)),
                )
            });
            match flow {
                Ok(f) => {
                    tracing::debug!(local = k.local, remote = k.remote, "opening TCP stream");
                    self.flows.insert(k, f);
                    self.dial(k, conn, false);
                }
                Err(e) => tracing::debug!("TCP open: {e:#}"),
            }
        } else {
            let f = self.flows.get_mut(&k).unwrap();
            if f.established && conn.is_some() {
                match f.local.ingest(tun, bytes) {
                    Ok(()) => {
                        if !self.dirty.contains(&k) {
                            self.dirty.push(k);
                        }
                    }
                    Err(_) => self.remove(k, tun),
                }
            } else {
                self.drive(k, tun, Some(bytes));
            }
        }
        true
    }

    pub fn flush_packets(&mut self, tun: &mut Device) {
        while let Some(k) = self.dirty.pop() {
            self.drive(k, tun, None);
        }
    }

    pub fn event(&mut self, event: Event, peer: &Peer, conn: &Connection, tun: &mut Device) {
        let (k, id, link) = event.tag();
        if link != conn.stable_id() {
            return;
        }
        if let Event::Attach {
            resume,
            pair,
            incoming,
            ..
        } = event
        {
            if incoming && !resume {
                if self.flows.contains_key(&k) || !self.room(k.peer) {
                    return;
                }
                let flow = Flow::new(
                    SocketAddr::new(self.host, k.local),
                    SocketAddr::new(peer.address, k.remote),
                    self.mtu,
                    id,
                    peer.boot,
                    None,
                );
                let Ok(f) = flow else { return };
                self.flows.insert(k, f);
            }
            let Some(f) = self.flows.get_mut(&k) else {
                return;
            };
            if f.id != id
                || f.boot != peer.boot
                || f.opener == incoming
                || (incoming && f.link.is_some())
            {
                return;
            }
            f.attach(pair, k, conn, self.tx.clone());
            self.drive(k, tun, None);
            return;
        }
        let Some(f) = self.flows.get_mut(&k) else {
            return;
        };
        if f.id != id || f.link != Some(link) {
            return;
        }
        match event {
            Event::Read(_, frame) => {
                if let Err(e) = f.frame(frame) {
                    tracing::debug!("invalid TCP stream: {e:#}");
                    self.remove(k, tun);
                    return;
                }
            }
            Event::Writable(_) => (),
            Event::Finished(_) => f.written(),
            Event::Failed(_) => {
                // The connection reader handles transport loss for all its flows.
                if conn.close_reason().is_none() {
                    self.remove(k, tun);
                }
                return;
            }
            Event::Attach { .. } => unreachable!(),
        }
        self.drive(k, tun, None);
    }
}
impl Event {
    fn tag(&self) -> wire::Tag {
        match self {
            Self::Attach { key, id, link, .. } => (*key, *id, *link),
            Self::Read(t, _) | Self::Writable(t) | Self::Finished(t) | Self::Failed(t) => *t,
        }
    }
    pub fn peer(&self) -> Key {
        self.tag().0.peer
    }
}

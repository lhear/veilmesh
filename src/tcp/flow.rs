use super::{
    local::Local,
    wire::{self, Frame, Transport, CHUNK, FIN_ACK, READY},
    FlowKey, Id,
};
use crate::device::Device;
use anyhow::{ensure, Result};
use bytes::{BufMut, Bytes, BytesMut};
use smoltcp::socket::tcp::State;
use std::sync::Arc;
use std::{collections::VecDeque, net::SocketAddr, time::Duration};
use tokio::{
    sync::{mpsc, OwnedSemaphorePermit, Semaphore},
    time::Instant,
};

// Retain bytes until the peer has put them in its surviving local TCP socket.
// This bounds replay memory and propagates backpressure to the application.
const MIN_WINDOW: usize = 128 * 1024;
const MAX_WINDOW: usize = super::MAX_STREAM_WINDOW as usize;
pub(super) const RECOVERY: Duration = Duration::from_secs(90);

// Store each payload once, including its wire length. Fully acknowledged
// blocks drop from the front. Only a resume in the middle needs a new header.
#[derive(Default)]
struct Replay {
    blocks: VecDeque<(u64, Bytes)>,
    end: u64,
    slab: BytesMut,
}
impl Replay {
    fn push(&mut self, data: &[u8]) {
        let size = data.len() + 2;
        if self.slab.capacity() < size {
            self.slab = BytesMut::with_capacity(CHUNK.max(size));
        }
        self.slab.put_u16(data.len() as u16);
        self.slab.extend_from_slice(data);
        self.end += data.len() as u64;
        self.blocks
            .push_back((self.end, self.slab.split().freeze()));
    }

    fn acknowledge(&mut self, offset: u64) {
        while self.blocks.front().is_some_and(|(end, _)| *end <= offset) {
            self.blocks.pop_front();
        }
    }

    fn frame_at(&self, offset: u64) -> (u64, Bytes) {
        let i = self.blocks.partition_point(|(end, _)| *end <= offset);
        let (end, block) = &self.blocks[i];
        let remaining = (end - offset) as usize;
        if remaining + 2 == block.len() {
            return (*end, block.clone());
        }
        let mut frame = BytesMut::with_capacity(remaining + 2);
        frame.put_u16(remaining as u16);
        frame.extend_from_slice(&block[block.len() - remaining..]);
        (*end, frame.freeze())
    }
}

pub(super) struct Flow {
    pub id: Id,
    pub boot: u64,
    pub peer_ip: std::net::IpAddr,
    pub opener: bool,
    pub link: Option<usize>,
    pub deadline: Option<Instant>,
    pub(super) recover_until: Option<Instant>,
    phase_until: Option<Instant>,
    pub(super) local: Local,
    window: usize,
    peer_window: usize,
    next_growth: u64,
    extra: Option<OwnedSemaphorePermit>,
    syn: Option<Bytes>,
    pub(super) established: bool,
    transport: Option<Transport>,
    // Absolute byte positions in the outbound direction.
    replay: Replay,
    base: u64,
    high: u64,
    cursor: Option<u64>,
    // Inbound data received on this stream but not yet accepted by local TCP.
    incoming: VecDeque<u8>,
    received: u64,
    peer_ready: bool,
    peer_fin: bool,
    applied_fin: bool,
    local_fin: bool,
    sent_fin: bool,
    confirmed_fin: bool,
    last_state: Option<(u64, u8, u32)>,
    sent_end: bool,
    read_end: bool,
    written_end: bool,
}

impl Flow {
    pub fn new(
        host: SocketAddr,
        peer: SocketAddr,
        mtu: u16,
        id: Id,
        boot: u64,
        syn: Option<Bytes>,
    ) -> Result<Self> {
        let opener = syn.is_some();
        Ok(Self {
            local: Local::new(host, peer, mtu, opener)?,
            peer_ip: peer.ip(),
            window: MIN_WINDOW,
            peer_window: MIN_WINDOW,
            next_growth: MIN_WINDOW as u64,
            extra: None,
            id,
            boot,
            opener,
            syn,
            established: false,
            link: None,
            deadline: None,
            recover_until: None,
            phase_until: Some(Instant::now() + Duration::from_secs(20)),
            transport: None,
            replay: Replay::default(),
            base: 0,
            high: 0,
            cursor: None,
            incoming: VecDeque::new(),
            received: 0,
            peer_ready: false,
            peer_fin: false,
            applied_fin: false,
            local_fin: false,
            sent_fin: false,
            confirmed_fin: false,
            last_state: None,
            sent_end: false,
            read_end: false,
            written_end: false,
        })
    }
    pub fn attach(
        &mut self,
        pair: wire::Pair,
        key: FlowKey,
        conn: &quinn::Connection,
        events: mpsc::Sender<wire::Event>,
    ) {
        self.detach();
        self.link = Some(conn.stable_id());
        self.transport = Some(Transport::new(
            pair,
            (key, self.id, conn.stable_id()),
            events,
            conn.clone(),
        ));
    }
    pub fn park_after_idle_timeout(&mut self) {
        let idle = self.established && self.cursor.is_some() && !self.has_pending_data();
        self.detach();
        if idle {
            self.recover_until = None;
        }
    }
    fn has_pending_data(&self) -> bool {
        self.base != self.replay.end
            || self.local_fin && !self.confirmed_fin
            || self.peer_fin && !self.applied_fin
            || self.local_fin && self.applied_fin
    }
    pub fn detach(&mut self) {
        self.link = None;
        self.transport = None;
        self.recover_until
            .get_or_insert_with(|| Instant::now() + RECOVERY);
        self.cursor = None;
        self.last_state = None;
        self.incoming.clear();
        self.peer_fin = self.applied_fin;
        self.sent_fin = false;
        self.read_end = false;
        self.sent_end = false;
        self.written_end = false;
    }
    pub fn next_poll(&self) -> Option<Instant> {
        [self.deadline, self.phase_until, self.recover_until]
            .into_iter()
            .flatten()
            .min()
    }
    pub fn frame(&mut self, frame: Frame) -> Result<()> {
        match frame {
            Frame::State(ack, flags, window) => {
                let window = window as usize;
                ensure!(
                    (self.peer_window..=MAX_WINDOW).contains(&window),
                    "invalid TCP window"
                );
                ensure!(
                    self.recover_until
                        .is_none_or(|until| Instant::now() < until),
                    "TCP recovery expired"
                );
                ensure!(
                    (self.base..=self.cursor.unwrap_or(self.high)).contains(&ack),
                    "invalid TCP byte acknowledgement"
                );
                self.replay.acknowledge(ack);
                self.base = ack;
                self.peer_window = window;
                self.cursor.get_or_insert(ack);
                self.peer_ready |= flags & READY != 0;
                if flags & FIN_ACK != 0 {
                    ensure!(
                        self.local_fin && self.base == self.replay.end,
                        "premature FIN acknowledgement"
                    );
                    self.confirmed_fin = true;
                }
                self.recover_until = None;
            }
            Frame::Data(data) => {
                ensure!(
                    self.cursor.is_some()
                        && !self.peer_fin
                        && self.incoming.len() + data.len() <= self.window,
                    "invalid TCP stream data"
                );
                self.incoming.extend(data.as_ref());
            }
            Frame::Fin => {
                ensure!(self.cursor.is_some(), "missing stream state");
                self.peer_fin = true;
            }
            Frame::End => {
                ensure!(
                    self.applied_fin && self.confirmed_fin,
                    "incomplete TCP stream"
                );
                self.read_end = true;
            }
        }
        Ok(())
    }
    pub fn written(&mut self) {
        self.written_end = true;
    }

    pub fn abort(&mut self, tun: &mut Device) {
        self.local.socket().abort();
        // A SYN held while the remote service was connecting also needs a reset.
        let _ = self.local.poll(tun, self.syn.take().as_deref());
    }

    pub fn needs_route(&self) -> bool {
        self.established && !(self.local_fin && self.applied_fin)
    }

    // Reserve extra replay and receive space only for sustained transfers.
    // Dropping the flow returns its reservation to the node.
    fn grow_window(&mut self, budget: &Arc<Semaphore>) {
        let progress = self.received.max(self.base);
        if self.window == MAX_WINDOW || progress < self.next_growth {
            return;
        }
        if let Ok(permit) = budget.clone().try_acquire_many_owned(self.window as u32) {
            match &mut self.extra {
                Some(existing) => existing.merge(permit),
                None => self.extra = Some(permit),
            }
            self.window *= 2;
        }
        self.next_growth = progress.saturating_add(self.window as u64);
    }

    pub fn drive(
        &mut self,
        tun: &mut Device,
        packet: Option<&[u8]>,
        budget: &Arc<Semaphore>,
    ) -> Result<bool> {
        let now = Instant::now();
        ensure!(
            ![self.phase_until, self.recover_until]
                .into_iter()
                .flatten()
                .any(|t| now >= t),
            "TCP connection timed out"
        );
        if self.syn.is_some() {
            // Delay the SYN-ACK until the remote service accepts our active open.
            if self.peer_ready {
                self.local.poll(tun, self.syn.take().as_deref())?;
            }
        } else if let Some(packet) = packet {
            self.local.ingest(tun, packet)?;
        }
        if !self.established && self.local.connected() {
            self.established = true;
            self.phase_until = None;
        }
        self.grow_window(budget);
        let window = self.window.min(self.peer_window);
        let socket = self.local.socket();
        if socket.state() == State::Closed
            && self.established
            && self.link.is_none()
            && !(self.applied_fin && self.local_fin)
        {
            // A local application can reset a parked socket. Resume once so that
            // dropping its stream also delivers the reset to the far end.
            self.recover_until.get_or_insert(now + RECOVERY);
            self.deadline = None;
            return Ok(false);
        }
        ensure!(
            socket.state() != State::Closed || self.applied_fin && self.local_fin,
            "local TCP reset"
        );
        // Bound descriptor overhead as well as bytes for tiny writes.
        let limit = self.base + window as u64;
        while socket.can_recv()
            && self.replay.end < limit
            && self.replay.blocks.len() < window / 128
        {
            socket.recv(|bytes| {
                let n = bytes
                    .len()
                    .min((limit - self.replay.end) as usize)
                    .min(CHUNK);
                self.replay.push(&bytes[..n]);
                (n, ())
            })?;
        }
        if self.established && !socket.may_recv() {
            self.local_fin = true;
        }
        while !self.incoming.is_empty() && socket.can_send() {
            let (head, tail) = self.incoming.as_slices();
            let bytes = if head.is_empty() { tail } else { head };
            let n = socket.send_slice(bytes)?;
            if n == 0 {
                break;
            }
            self.incoming.drain(..n);
            self.received += n as u64;
        }
        if self.peer_fin && !self.applied_fin && self.incoming.is_empty() && socket.may_send() {
            socket.close();
            self.applied_fin = true;
        }
        if self.link.is_none() && self.has_pending_data() {
            self.recover_until.get_or_insert(now + RECOVERY);
        }
        self.fill_writer();
        self.deadline = self.local.poll(tun, None)?;
        ensure!(
            self.local.socket().state() != State::Closed || self.applied_fin && self.local_fin,
            "local TCP reset"
        );
        if self.read_end && self.written_end {
            if matches!(self.local.socket().state(), State::Closed | State::TimeWait) {
                return Ok(true);
            }
            // Both streams ended. Only the local kernel's final ACK can remain.
            self.phase_until
                .get_or_insert(now + Duration::from_secs(120));
        }
        Ok(false)
    }

    fn fill_writer(&mut self) {
        let Some(wire) = &self.transport else { return };
        if self.sent_end {
            return;
        }
        let flags = (u8::from(self.established) * READY) | (u8::from(self.applied_fin) * FIN_ACK);
        let state = (self.received, flags, self.window as u32);
        if self.last_state != Some(state) {
            let Ok(slot) = wire.queue.try_reserve() else {
                return;
            };
            slot.send(Some(wire::state_frame(state.0, state.1, state.2)));
            self.last_state = Some(state);
        }
        let Some(cursor) = self.cursor.as_mut() else {
            return;
        };
        while *cursor < self.replay.end {
            let Ok(slot) = wire.queue.try_reserve() else {
                return;
            };
            let (end, frame) = self.replay.frame_at(*cursor);
            slot.send(Some(frame));
            *cursor = end;
            self.high = self.high.max(*cursor);
        }
        if self.local_fin && !self.sent_fin {
            if wire
                .queue
                .try_send(Some(Bytes::from_static(&[0xff, 0xff])))
                .is_err()
            {
                return;
            }
            self.sent_fin = true;
        }
        if self.applied_fin && self.confirmed_fin && wire.queue.try_send(None).is_ok() {
            self.sent_end = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flow() -> Flow {
        Flow::new(
            "10.0.0.1:20000".parse().unwrap(),
            "10.0.0.2:443".parse().unwrap(),
            1280,
            [1; 16],
            123,
            None,
        )
        .unwrap()
    }

    fn state(ack: u64) -> Frame {
        Frame::State(ack, READY, MIN_WINDOW as u32)
    }

    #[test]
    fn resume_discards_only_bytes_accepted_by_the_peer() {
        let mut f = flow();
        f.replay.push(b"abcdefgh");
        f.high = 6;
        f.cursor = Some(6);
        f.frame(state(2)).unwrap();
        f.frame(Frame::Data(Bytes::from_static(b"not delivered")))
            .unwrap();
        f.received = 3;
        f.detach();
        assert!(f.incoming.is_empty());
        assert_eq!(f.received, 3);
        assert!(f.frame(state(7)).is_err());
        f.frame(state(4)).unwrap();
        assert_eq!(&f.replay.frame_at(f.base).1[2..], b"efgh");
        assert_eq!(f.cursor, Some(4));
    }

    #[test]
    fn invalid_offsets_windows_and_half_closes_are_rejected() {
        let mut f = flow();
        let data = || Frame::Data(Bytes::from_static(b"x"));
        assert!(f.frame(data()).is_err());
        assert!(f.frame(Frame::Fin).is_err());
        assert!(f.frame(Frame::End).is_err());
        assert!(f.frame(Frame::State(0, READY, u32::MAX)).is_err());
        f.frame(state(0)).unwrap();
        assert!(f
            .frame(Frame::State(0, FIN_ACK, MIN_WINDOW as u32))
            .is_err());
        f.incoming.resize(MIN_WINDOW, 0);
        assert!(f.frame(data()).is_err());
        f.incoming.clear();
        f.frame(Frame::Fin).unwrap();
        assert!(f.frame(data()).is_err());
        f.replay.push(b"acknowledged");
        f.cursor = Some(1);
        f.high = 11;
        assert!(f.frame(state(2)).is_err());
        f.frame(state(1)).unwrap();
        assert!(f.frame(state(0)).is_err());
    }

    #[test]
    fn replay_reuses_whole_frames_and_resumes_at_any_byte() {
        let mut replay = Replay::default();
        replay.push(b"abc");
        replay.push(b"defg");
        assert_eq!(replay.frame_at(0).1.as_ptr(), replay.blocks[0].1.as_ptr());
        for offset in 0..7 {
            replay.acknowledge(offset);
            let (end, frame) = replay.frame_at(offset);
            assert_eq!(
                u16::from_be_bytes([frame[0], frame[1]]) as u64,
                end - offset
            );
            assert_eq!(&frame[2..], &b"abcdefg"[offset as usize..end as usize]);
        }
        replay.acknowledge(7);
        assert!(replay.blocks.is_empty());
    }

    #[test]
    fn repeated_detaches_preserve_the_original_recovery_deadline() {
        let mut f = flow();
        f.detach();
        let until = Instant::now() + Duration::from_secs(3);
        f.recover_until = Some(until);
        f.detach();
        assert_eq!(f.recover_until, Some(until));
        assert!(f.frame(state(1)).is_err());
        assert_eq!(f.recover_until, Some(until));
        f.frame(state(0)).unwrap();
        assert!(f.recover_until.is_none());
        f.recover_until = Some(Instant::now());
        assert!(f.frame(state(0)).is_err());
    }

    #[test]
    fn idle_timeout_parks_only_synchronized_flows_without_pending_data() {
        let mut f = flow();
        f.established = true;
        f.frame(state(0)).unwrap();
        f.park_after_idle_timeout();
        assert!(f.recover_until.is_none());
        f.frame(state(0)).unwrap();
        f.replay.push(b"unacknowledged");
        f.park_after_idle_timeout();
        assert!(f.recover_until.is_some());
    }

    #[test]
    fn bulk_windows_share_a_bounded_reservation_returned_on_close() {
        let budget = Arc::new(Semaphore::new(MIN_WINDOW));
        let mut a = flow();
        let mut b = flow();
        a.received = MIN_WINDOW as u64;
        b.received = a.received;
        a.grow_window(&budget);
        b.grow_window(&budget);
        assert_eq!((a.window, b.window), (2 * MIN_WINDOW, MIN_WINDOW));
        drop(a);
        b.received = b.next_growth;
        b.grow_window(&budget);
        assert_eq!(b.window, 2 * MIN_WINDOW);
        drop(b);
        assert_eq!(budget.available_permits(), MIN_WINDOW);
    }
}

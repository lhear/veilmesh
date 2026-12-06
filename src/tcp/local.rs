//! A TCP endpoint facing the local kernel through TUN. Each socket uses the
//! authenticated peer's virtual address and port, including for active opens.
#[cfg(target_os = "linux")]
use crate::device::packets::WriteBatch;
use crate::device::{packets::send_packet, Device};
use anyhow::{anyhow, Result};
use smoltcp::{
    iface::{Config, Interface, SocketHandle, SocketSet},
    phy::{self, DeviceCapabilities, Medium},
    socket::tcp::{Socket, SocketBuffer, State},
    time::{Duration as TcpDuration, Instant as TcpInstant},
    wire::{HardwareAddress, IpCidr},
};
use std::{io, net::SocketAddr, time::Duration};
use tokio::time::Instant;
use tun_rs::AsyncDevice;

pub(super) struct Local {
    iface: Interface,
    sockets: SocketSet<'static>,
    handle: SocketHandle,
    clock: Instant,
    scratch: Vec<u8>,
}

impl Local {
    pub fn new(host: SocketAddr, peer: SocketAddr, mtu: u16, listen: bool) -> Result<Self> {
        let mut cfg = Config::new(HardwareAddress::Ip);
        cfg.random_seed = u64::from_ne_bytes(crate::config::random()?);
        let mut scratch = vec![0; usize::from(mtu)];
        let mut port = Port {
            input: None,
            scratch: &mut scratch,
            tun: None,
            #[cfg(target_os = "linux")]
            batch: None,
            error: None,
        };
        let mut iface = Interface::new(cfg, &mut port, TcpInstant::ZERO);
        iface.update_ip_addrs(|ips| {
            ips.push(IpCidr::new(peer.ip().into(), 0)).unwrap();
        });
        let mut socket = Socket::new(
            SocketBuffer::new(vec![0; 64 * 1024]),
            SocketBuffer::new(vec![0; 64 * 1024]),
        );
        socket.set_ack_delay(None);
        socket.set_nagle_enabled(false);
        if listen {
            socket
                .listen(peer)
                .map_err(|e| anyhow!("TCP listen: {e}"))?;
        } else {
            socket
                .connect(iface.context(), host, peer)
                .map_err(|e| anyhow!("TCP connect: {e}"))?;
        }
        let mut sockets = SocketSet::new(vec![]);
        let handle = sockets.add(socket);
        Ok(Self {
            iface,
            sockets,
            handle,
            clock: Instant::now(),
            scratch,
        })
    }

    pub fn socket(&mut self) -> &mut Socket<'static> {
        self.sockets.get_mut(self.handle)
    }

    pub fn ingest(&mut self, device: &mut Device, packet: &[u8]) -> Result<()> {
        let time = TcpInstant::from_micros(self.clock.elapsed().as_micros() as i64);
        let mut port = Port {
            input: Some(packet),
            scratch: &mut self.scratch,
            tun: Some(&device.tun),
            #[cfg(target_os = "linux")]
            batch: None,
            error: None,
        };
        self.iface
            .poll_ingress_single(time, &mut port, &mut self.sockets);
        if let Some(error) = port.error {
            return Err(error.into());
        }
        Ok(())
    }

    pub fn poll(&mut self, device: &mut Device, input: Option<&[u8]>) -> Result<Option<Instant>> {
        // smoltcp also schedules its socket timeout for an idle established socket.
        // Arm it only while local payload is outstanding (e.g. a vanished host).
        let socket = self.socket();
        socket.set_timeout((socket.send_queue() > 0).then(|| TcpDuration::from_secs(120)));
        let now = Instant::now();
        let time = TcpInstant::from_micros((now - self.clock).as_micros() as i64);
        let mut port = Port {
            input,
            scratch: &mut self.scratch,
            tun: Some(&device.tun),
            #[cfg(target_os = "linux")]
            batch: device.writes.as_deref_mut(),
            error: None,
        };
        if input.is_some() {
            self.iface
                .poll_ingress_single(time, &mut port, &mut self.sockets);
        }
        // smoltcp dispatches at most one segment per socket per poll. Drain a
        // bounded burst before arming a timer for any remaining segments.
        for _ in 0..32 {
            if port.error.is_some()
                || self.iface.poll_egress(time, &mut port, &mut self.sockets)
                    == smoltcp::iface::PollResult::None
            {
                break;
            }
        }
        if let Some(error) = port.error {
            return Err(error.into());
        }
        #[cfg(target_os = "linux")]
        if let Some(batch) = &mut device.writes {
            if let Err(e) = batch.flush(&device.tun) {
                if !matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) {
                    return Err(e.into());
                }
            }
        }
        Ok(self
            .iface
            .poll_delay(time, &self.sockets)
            .map(|d| now + Duration::from_micros(d.total_micros())))
    }

    pub fn connected(&mut self) -> bool {
        matches!(self.socket().state(), State::Established | State::CloseWait)
    }
}

struct Port<'a> {
    input: Option<&'a [u8]>,
    scratch: &'a mut [u8],
    tun: Option<&'a AsyncDevice>,
    #[cfg(target_os = "linux")]
    batch: Option<&'a mut WriteBatch>,
    error: Option<io::Error>,
}
struct Rx<'a>(&'a [u8]);
impl phy::RxToken for Rx<'_> {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R {
        f(self.0)
    }
}
struct Tx<'a, 'b>(&'a mut Port<'b>);
impl phy::TxToken for Tx<'_, '_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R {
        #[cfg(target_os = "linux")]
        if let Some(batch) = self.0.batch.as_deref_mut() {
            return f(batch.packet(len));
        }
        let bytes = &mut self.0.scratch[..len];
        let result = f(bytes);
        if let Some(tun) = self.0.tun {
            if let Err(e) = send_packet(tun, bytes) {
                if !matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) {
                    self.0.error = Some(e);
                }
            }
        }
        result
    }
}
impl<'b> phy::Device for Port<'b> {
    type RxToken<'a>
        = Rx<'b>
    where
        Self: 'a;
    type TxToken<'a>
        = Tx<'a, 'b>
    where
        Self: 'a;
    fn receive(&mut self, _: TcpInstant) -> Option<(Self::RxToken<'_>, Self::TxToken<'_>)> {
        Some((Rx(self.input.take()?), Tx(self)))
    }
    fn transmit(&mut self, _: TcpInstant) -> Option<Self::TxToken<'_>> {
        Some(Tx(self))
    }
    fn capabilities(&self) -> DeviceCapabilities {
        let mut caps = DeviceCapabilities::default();
        caps.medium = Medium::Ip;
        caps.max_transmission_unit = self.scratch.len();
        caps
    }
}

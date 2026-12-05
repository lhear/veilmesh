use quinn::udp::{RecvMeta, Transmit};
use quinn::{AsyncUdpSocket, Endpoint, EndpointConfig, Runtime, ServerConfig, UdpPoller};
use socket2::SockRef;
use std::io::{self, IoSliceMut};
use std::net::{Ipv6Addr, SocketAddr, UdpSocket};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};
use tracing::{debug, warn};

const UDP_RECEIVE_BUFFER: usize = 1024 * 1024;

#[cfg(windows)]
const MESSAGE_TOO_LONG: i32 = 10040;
#[cfg(not(windows))]
const MESSAGE_TOO_LONG: i32 = if cfg!(any(
    target_vendor = "apple",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd"
)) {
    40
} else {
    90
};

pub fn bind(
    server: Option<ServerConfig>,
    ip: Ipv6Addr,
    port: u16,
    mtu: u16,
) -> io::Result<(Endpoint, UdpSocket)> {
    let runtime = Arc::new(quinn::TokioRuntime);
    let sock = UdpSocket::bind(SocketAddr::from((ip, port)))?;
    let socket_ref = SockRef::from(&sock);
    // Give Quinn time to drain bursts without reducing a larger system buffer.
    if socket_ref.recv_buffer_size().unwrap_or(0) < UDP_RECEIVE_BUFFER {
        if let Err(error) = socket_ref.set_recv_buffer_size(UDP_RECEIVE_BUFFER) {
            debug!(%error, "could not increase UDP receive buffer");
        }
    }
    sock.set_nonblocking(true)?;
    let punch = sock.try_clone()?;
    let socket = runtime.wrap_udp_socket(sock)?;
    let mut config = EndpointConfig::default();
    config
        .max_udp_payload_size(mtu + 64)
        .map_err(io::Error::other)?;
    let endpoint = Endpoint::new_with_abstract_socket(
        config,
        server,
        Arc::new(Datagram::new(socket)),
        runtime,
    )?;
    Ok((endpoint, punch))
}

#[derive(Debug)]
struct Datagram {
    inner: Arc<dyn AsyncUdpSocket>,
    warned: AtomicBool,
}

impl Datagram {
    fn new(inner: Arc<dyn AsyncUdpSocket>) -> Self {
        Self {
            inner,
            warned: AtomicBool::new(false),
        }
    }
}

impl AsyncUdpSocket for Datagram {
    fn create_io_poller(self: Arc<Self>) -> Pin<Box<dyn UdpPoller>> {
        self.inner.clone().create_io_poller()
    }

    fn try_send(&self, transmit: &Transmit<'_>) -> io::Result<()> {
        let mut transmit = transmit.clone();
        transmit.src_ip = None;
        match self.inner.try_send(&transmit) {
            Err(e) if e.raw_os_error() == Some(MESSAGE_TOO_LONG) => {
                if !self.warned.swap(true, Ordering::Relaxed) {
                    warn!("udp datagram larger than local mtu; treating as lost");
                }
                Ok(())
            }
            result => result,
        }
    }

    fn poll_recv(
        &self,
        cx: &mut Context<'_>,
        bufs: &mut [IoSliceMut<'_>],
        meta: &mut [RecvMeta],
    ) -> Poll<io::Result<usize>> {
        self.inner.poll_recv(cx, bufs, meta)
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.inner.local_addr()
    }

    fn may_fragment(&self) -> bool {
        self.inner.may_fragment()
    }

    fn max_transmit_segments(&self) -> usize {
        self.inner.max_transmit_segments()
    }

    fn max_receive_segments(&self) -> usize {
        self.inner.max_receive_segments()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_punch_socket_shares_the_endpoints_port() {
        let (endpoint, punch) = bind(None, Ipv6Addr::UNSPECIFIED, 0, 1280).expect("bind");
        let local = endpoint.local_addr().expect("endpoint addr");
        let source = punch.local_addr().expect("punch addr");
        assert_eq!(
            source.port(),
            local.port(),
            "a punch from another port would not open the path QUIC uses"
        );
        assert_eq!(source.ip(), local.ip());
    }
}

use std::net::{Ipv6Addr, SocketAddr, UdpSocket};

const PROBES: [&str; 3] = [
    "[2606:4700:4700::1111]:53",
    "[2001:4860:4860::8888]:53",
    "[2400:3200::1]:53",
];

pub fn public_ipv6() -> Option<Ipv6Addr> {
    let mut sock = None;
    for target in PROBES {
        let Ok(target) = target.parse::<SocketAddr>() else {
            continue;
        };
        let socket = match sock.take() {
            Some(socket) => socket,
            None => probe_socket()?,
        };
        if socket.connect(target).is_err() {
            sock = Some(socket);
            continue;
        }
        if let Some(addr) = public_source(&socket) {
            return Some(addr);
        }
    }
    None
}

fn probe_socket() -> Option<UdpSocket> {
    UdpSocket::bind(SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0))).ok()
}

fn public_source(socket: &UdpSocket) -> Option<Ipv6Addr> {
    match socket.local_addr().ok()? {
        SocketAddr::V6(addr) if is_public(*addr.ip()) => Some(*addr.ip()),
        _ => None,
    }
}

fn is_public(ip: Ipv6Addr) -> bool {
    (ip.segments()[0] & 0xe000) == 0x2000
}

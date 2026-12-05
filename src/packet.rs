use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
/// Validate the framing before using either address for routing or source authorization.
pub fn addresses(p: &[u8]) -> Option<(IpAddr, IpAddr)> {
    match p.first()? >> 4 {
        4 if p.len() >= 20 => {
            let h = usize::from(p[0] & 15) * 4;
            if h < 20 || h > p.len() || usize::from(u16::from_be_bytes([p[2], p[3]])) != p.len() {
                return None;
            }
            Some((
                Ipv4Addr::from(<[u8; 4]>::try_from(&p[12..16]).ok()?).into(),
                Ipv4Addr::from(<[u8; 4]>::try_from(&p[16..20]).ok()?).into(),
            ))
        }
        6 if p.len() >= 40 && usize::from(u16::from_be_bytes([p[4], p[5]])) + 40 == p.len() => {
            Some((
                Ipv6Addr::from(<[u8; 16]>::try_from(&p[8..24]).ok()?).into(),
                Ipv6Addr::from(<[u8; 16]>::try_from(&p[24..40]).ok()?).into(),
            ))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validates_the_entire_datagram_before_routing() {
        let mut ip = [0; 20];
        ip[0] = 0x45;
        ip[3] = 20;
        ip[12..20].copy_from_slice(&[10, 1, 2, 3, 10, 1, 2, 4]);
        assert_eq!(
            addresses(&ip),
            Some(("10.1.2.3".parse().unwrap(), "10.1.2.4".parse().unwrap()))
        );
        assert!(addresses(&ip[..19]).is_none());
        ip[0] = 0x46;
        assert!(addresses(&ip).is_none());
        ip[0] = 0x45;
        ip[3] = 21;
        assert!(addresses(&ip).is_none());
        let mut v6 = [0; 40];
        v6[0] = 0x60;
        assert!(addresses(&v6).is_some());
        v6[5] = 1;
        assert!(addresses(&v6).is_none());
    }
}

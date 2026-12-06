use super::{mtu, usable, Config, Interface, Signal, DEFAULT_ADDRESS};
use anyhow::{anyhow, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use ipnet::IpNet;
use rustls::pki_types::{pem::PemObject, CertificateDer};
use serde::{Deserialize, Serialize};
use std::net::IpAddr;

const FILE_LIMIT: usize = 64 * 1024;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Room {
    signal: Signal,
    #[serde(default, skip_serializing_if = "Network::is_default")]
    network: Network,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Network {
    #[serde(skip_serializing_if = "Option::is_none")]
    subnet: Option<IpNet>,
    #[serde(skip_serializing_if = "Option::is_none")]
    mtu: Option<u16>,
}

impl Network {
    fn is_default(&self) -> bool {
        self.subnet.is_none() && self.mtu.is_none()
    }
}

impl Room {
    pub fn export(config: &Config) -> Result<String> {
        config.validate()?;
        let mut signal = config.signal.clone();
        // Share public certificates only. A PEM bundle can also contain private keys.
        let mut certificates = String::new();
        if let Some(path) = signal.ca_file.take() {
            append_ca(&mut certificates, CertificateDer::pem_file_iter(path)?)?;
        }
        if let Some(pem) = signal.ca_pem.take() {
            append_ca(
                &mut certificates,
                CertificateDer::pem_slice_iter(pem.as_bytes()),
            )?;
        }
        signal.ca_pem = (!certificates.is_empty()).then_some(certificates);
        let subnet = config.interface.address.trunc();
        let room = Self {
            signal,
            network: Network {
                subnet: (subnet != DEFAULT_ADDRESS.trunc()).then_some(subnet),
                mtu: (config.interface.mtu != mtu()).then_some(config.interface.mtu),
            },
        };
        let text = toml::to_string_pretty(&room)?;
        ensure!(text.len() <= FILE_LIMIT, "room file exceeds 64 KiB");
        Ok(text)
    }

    pub fn parse(text: &str) -> Result<Self> {
        ensure!(text.len() <= FILE_LIMIT, "room file exceeds 64 KiB");
        let room: Self =
            toml::from_str(text).map_err(|e| anyhow!("invalid room file: {}", e.message()))?;
        ensure!(
            room.signal.ca_file.is_none(),
            "use signal.ca_pem in room files"
        );
        if let Some(net) = room.network.subnet {
            ensure!(
                net == net.trunc(),
                "network.subnet must be a network prefix"
            );
        }
        Ok(room)
    }

    pub fn join(self, mut local: Interface, address: Option<IpNet>) -> Result<Config> {
        let subnet = self
            .network
            .subnet
            .unwrap_or_else(|| DEFAULT_ADDRESS.trunc());
        local.address = if let Some(address) = address {
            ensure!(
                address.trunc() == subnet,
                "choose an address in {subnet} with the room prefix"
            );
            address
        } else {
            let broker = super::broker_ip(&self.signal.broker()?);
            let available = |ip: &IpAddr| {
                usable(subnet, *ip)
                    && Some(*ip) != broker
                    && Some(*ip) != local.advertise_ipv6.map(IpAddr::V6)
            };
            let ip = local.address.addr();
            // Prefer the local address, then its host number in the new network.
            let host = match local.address {
                IpNet::V4(n) => u128::from(u32::from(n.addr()) & u32::from(n.hostmask())),
                IpNet::V6(n) => u128::from(n.addr()) & u128::from(n.hostmask()),
            };
            let mapped = match subnet {
                IpNet::V4(n) => IpAddr::V4(
                    (u32::from(n.network()) | (host as u32 & u32::from(n.hostmask()))).into(),
                ),
                IpNet::V6(n) => {
                    IpAddr::V6((u128::from(n.network()) | (host & u128::from(n.hostmask()))).into())
                }
            };
            // Limit fallback work even for an unusable IPv6 prefix.
            let ip = [ip, mapped]
                .into_iter()
                .chain(subnet.hosts().take(8))
                .find(available)
                .with_context(|| format!("choose a usable virtual address in {subnet}"))?;
            IpNet::new(ip, subnet.prefix_len())?
        };
        local.mtu = self.network.mtu.unwrap_or_else(mtu);
        let config = Config {
            signal: self.signal,
            interface: local,
        };
        config.validate()?;
        Ok(config)
    }
}

fn append_ca(
    pem: &mut String,
    certs: impl Iterator<
        Item = std::result::Result<CertificateDer<'static>, rustls::pki_types::pem::Error>,
    >,
) -> Result<()> {
    let start = pem.len();
    for cert in certs {
        let cert = cert?;
        ensure!(
            cert.len() <= FILE_LIMIT,
            "CA certificate exceeds room file limit"
        );
        pem.push_str("-----BEGIN CERTIFICATE-----\n");
        for line in cert.as_ref().chunks(48) {
            STANDARD.encode_string(line, pem);
            pem.push('\n');
        }
        pem.push_str("-----END CERTIFICATE-----\n");
        ensure!(pem.len() <= FILE_LIMIT, "CA bundle exceeds room file limit");
    }
    ensure!(pem.len() > start, "CA bundle contains no certificates");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(ip: &str) -> Config {
        Config {
            signal: Signal::new_room(None).unwrap(),
            interface: Interface::new(ip.parse().unwrap()),
        }
    }

    #[test]
    fn default_room_contains_only_signal_and_preserves_local_settings() {
        let mut first = profile("10.100.0.77/24");
        first.interface.private_key = super::super::new_identity().unwrap();
        first.interface.sni = "first.example".into();
        let text = Room::export(&first).unwrap();
        let file: toml::Table = toml::from_str(&text).unwrap();
        assert_eq!(file.len(), 1);
        assert!(file.contains_key("signal"));
        assert!(!text.contains(&first.interface.private_key));
        let mut second = profile("10.100.0.3/16").interface;
        second.private_key = super::super::new_identity().unwrap();
        second.listen_port = 53000;
        second.sni = "second.example".into();
        second.advertise_ipv6 = Some("fd01::5".parse().unwrap());
        second.keepalive_secs = 0;
        second.linger_secs = 456;
        second.mtu = 1500;
        let joined = Room::parse(&text)
            .unwrap()
            .join(second.clone(), None)
            .unwrap();
        second.address = "10.100.0.3/24".parse().unwrap();
        second.mtu = 1280;
        assert_eq!(
            toml::to_string(&second).unwrap(),
            toml::to_string(&joined.interface).unwrap()
        );
        assert_eq!(first.signal.room_key, joined.signal.room_key);
    }

    #[test]
    fn custom_network_uses_a_prefix_and_preserves_only_applicable_overrides() {
        let mut config = profile("fd12::17/64");
        let room = Room::export(&config).unwrap();
        assert!(room.contains("fd12::/64"));
        assert!(!room.contains("::17") && !room.contains("mtu"));
        config.interface.mtu = 1420;
        let room = Room::export(&config).unwrap();
        let join = |addr: &str| {
            Room::parse(&room)
                .unwrap()
                .join(profile(addr).interface, None)
                .unwrap()
        };
        let v6 = join("10.100.0.3/24");
        assert_eq!(v6.interface.address.to_string(), "fd12::3/64");
        assert_eq!(v6.interface.mtu, 1420);
        assert_eq!(
            join("fd12::9/96").interface.address.to_string(),
            "fd12::9/64"
        );
        config.interface.address = "10.100.0.9/24".parse().unwrap();
        let room = Room::export(&config).unwrap();
        assert!(room.contains("mtu = 1420") && !room.contains("subnet"));
    }

    #[test]
    fn joins_validate_explicit_addresses_and_reject_node_files_and_local_paths() {
        let config = profile("192.0.2.1/31");
        assert!(Room::parse(&toml::to_string(&config).unwrap()).is_err());
        let text = Room::export(&config).unwrap();
        let join = |addr: &str| {
            Room::parse(&text).unwrap().join(
                profile("10.100.0.2/24").interface,
                Some(addr.parse().unwrap()),
            )
        };
        assert!(join("192.0.2.0/31").is_ok());
        assert!(join("192.0.2.0/24").is_err());
        assert!(join("10.100.0.3/24").is_err());
        assert!(Room::parse(&text.replace("192.0.2.0/31", "192.0.2.1/31")).is_err());
        assert!(
            Room::parse(&text.replace("[signal]", "[signal]\nca_file = 'private.pem'")).is_err()
        );
        let mut local = profile("10.100.0.3/24").interface;
        local.advertise_ipv6 = Some("fd12::1".parse().unwrap());
        let tiny = Room::export(&profile("fd12::1/127")).unwrap();
        let joined = Room::parse(&tiny).unwrap().join(local, None).unwrap();
        assert_eq!(joined.interface.address.to_string(), "fd12::/127");
    }

    #[test]
    fn ca_bundle_exports_only_certificates() {
        let mut cfg = profile("10.100.0.2/24");
        let temp = tempfile::NamedTempFile::new().unwrap();
        let cert = "-----BEGIN CERTIFICATE-----\nAQID\n-----END CERTIFICATE-----\n";
        std::fs::write(
            temp.path(),
            format!("{cert}-----BEGIN PRIVATE KEY-----\nBAUG\n-----END PRIVATE KEY-----\n"),
        )
        .unwrap();
        cfg.signal.ca_file = Some(temp.path().into());
        let text = Room::export(&cfg).unwrap();
        let room = Room::parse(&text).unwrap();
        assert_eq!(room.signal.ca_pem.as_deref(), Some(cert));
        assert!(room.signal.ca_file.is_none());
        assert!(!text.contains("BAUG"));
    }
}

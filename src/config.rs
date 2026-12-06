mod room;
pub use room::Room;

use anyhow::{anyhow, ensure, Context, Result};
use aws_lc_rs::rand::{SecureRandom, SystemRandom};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use ipnet::IpNet;
use serde::{Deserialize, Serialize};
use std::{
    io::Write,
    net::{IpAddr, Ipv6Addr},
    path::Path,
};
use url::Url;

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub signal: Signal,
    pub interface: Interface,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Signal {
    pub url: String,
    pub room: String,
    pub room_key: String,
    pub ca_file: Option<std::path::PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ca_pem: Option<String>,
    #[serde(default = "mqtt_interval")]
    pub keep_alive_secs: u16,
}
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Interface {
    pub address: IpNet,
    #[serde(default = "mtu")]
    pub mtu: u16,
    #[serde(default = "quic_interval")]
    pub keepalive_secs: u16,
    #[serde(default = "linger")]
    pub linger_secs: u16,
    #[serde(default)]
    pub private_key: String,
    #[serde(default)]
    pub sni: String,
    #[serde(default)]
    pub listen_port: u16,
    pub advertise_ipv6: Option<Ipv6Addr>,
}

fn mqtt_interval() -> u16 {
    45
}
pub const DEFAULT_ADDRESS: IpNet =
    IpNet::new_assert(IpAddr::V4(std::net::Ipv4Addr::new(10, 100, 0, 2)), 24);

fn mtu() -> u16 {
    1280
}
fn quic_interval() -> u16 {
    15
}
fn linger() -> u16 {
    120
}

pub fn random<const N: usize>() -> Result<[u8; N]> {
    let mut bytes = [0; N];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| anyhow!("system RNG unavailable"))?;
    Ok(bytes)
}
pub fn encode(key: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(key)
}
pub(crate) fn decode(text: &str) -> Result<Vec<u8>> {
    Ok(URL_SAFE_NO_PAD.decode(text.trim())?)
}

pub fn new_identity() -> Result<String> {
    use aws_lc_rs::signature::{EcdsaKeyPair, ECDSA_P384_SHA384_ASN1_SIGNING};
    let key = EcdsaKeyPair::generate(&ECDSA_P384_SHA384_ASN1_SIGNING)
        .and_then(|pair| pair.to_pkcs8v1())
        .map_err(|_| anyhow!("P-384 key generation failed"))?;
    Ok(encode(key.as_ref()))
}

pub(crate) fn identity_der(text: &str) -> Result<Vec<u8>> {
    use aws_lc_rs::signature::{EcdsaKeyPair, ECDSA_P384_SHA384_ASN1_SIGNING};
    let der = decode(text)?;
    EcdsaKeyPair::from_pkcs8(&ECDSA_P384_SHA384_ASN1_SIGNING, &der)
        .map_err(|_| anyhow!("expected a base64url-encoded P-384 PKCS#8 private key"))?;
    Ok(der)
}

pub fn key(s: &str) -> Result<[u8; 32]> {
    URL_SAFE_NO_PAD
        .decode(s.trim())
        .ok()
        .and_then(|v| v.try_into().ok())
        .context("expected a 32-byte base64url key without padding")
}
pub fn valid_sni(name: &str) -> bool {
    rustls::pki_types::DnsName::try_from(name).is_ok() && name.len() <= 253
}
pub fn usable(net: IpNet, addr: IpAddr) -> bool {
    net.contains(&addr)
        && match (net, addr) {
            (IpNet::V4(n), IpAddr::V4(v)) => {
                !(v.is_unspecified()
                    || v.is_loopback()
                    || v.is_multicast()
                    || v.is_broadcast()
                    || v.is_link_local()
                    || (n.prefix_len() < 31 && (v == n.network() || v == n.broadcast())))
            }
            (IpNet::V6(_), IpAddr::V6(v)) => {
                !v.is_unspecified()
                    && !v.is_multicast()
                    && !v.is_loopback()
                    && !v.is_unicast_link_local()
                    && v.to_ipv4_mapped().is_none()
            }
            _ => false,
        }
}
pub fn underlay(v: Ipv6Addr) -> bool {
    v.segments()[0] & 0xe000 == 0x2000 || v.is_unique_local()
}
pub(crate) fn broker_ip(url: &Url) -> Option<IpAddr> {
    url.host_str()?.trim_matches(['[', ']']).parse().ok()
}
impl Signal {
    pub fn new_room(url: Option<String>) -> Result<Self> {
        Ok(Self {
            url: url.unwrap_or_else(|| "tls://broker.emqx.io:8883".into()),
            room: encode(&random::<16>()?),
            room_key: encode(&random::<32>()?),
            ca_file: None,
            ca_pem: None,
            keep_alive_secs: mqtt_interval(),
        })
    }

    pub fn broker(&self) -> Result<Url> {
        let u = Url::parse(&self.url).context("invalid signal.url")?;
        ensure!(
            matches!(u.scheme(), "tcp" | "mqtt" | "tls" | "mqtts" | "wss"),
            "signal.url requires tcp, tls or wss"
        );
        ensure!(
            u.host().is_some() && u.fragment().is_none() && u.port() != Some(0),
            "invalid MQTT endpoint"
        );
        ensure!(
            !matches!(u.scheme(), "tls" | "mqtts") || !matches!(u.host(), Some(url::Host::Ipv6(_))),
            "TLS MQTT with an IPv6 literal requires a DNS hostname"
        );
        ensure!(
            u.scheme() == "wss"
                || ((u.path().is_empty() || u.path() == "/") && u.query().is_none()),
            "only WSS accepts a request path or query"
        );
        Ok(u)
    }
}
impl Interface {
    pub fn new(address: IpNet) -> Self {
        Self {
            address,
            mtu: mtu(),
            keepalive_secs: quic_interval(),
            linger_secs: linger(),
            private_key: String::new(),
            sni: String::new(),
            listen_port: 0,
            advertise_ipv6: None,
        }
    }
}
impl Config {
    pub fn parse(data: &str) -> Result<Self> {
        // TOML parse errors can quote lines containing secrets.
        let cfg: Self = toml::from_str(data)
            .map_err(|e: toml::de::Error| anyhow!("invalid TOML configuration: {}", e.message()))?;
        cfg.validate()?;
        Ok(cfg)
    }

    pub(crate) fn validate(&self) -> Result<()> {
        let broker = self.signal.broker()?;
        ensure!(
            !self.signal.room.trim().is_empty(),
            "signal.room is required"
        );
        key(&self.signal.room_key).context("signal.room_key")?;
        ensure!(
            self.signal.keep_alive_secs >= 5,
            "MQTT keepalive must be at least 5 s"
        );
        let i = &self.interface;
        ensure!(
            usable(i.address, i.address.addr()),
            "unusable interface.address"
        );
        ensure!(
            match i.address {
                IpNet::V4(net) => net.prefix_len() < 32,
                IpNet::V6(net) => net.prefix_len() < 128,
            },
            "interface.address prefix must leave at least one peer address"
        );
        ensure!((1280..=9000).contains(&i.mtu), "MTU must be in 1280..9000");
        ensure!(i.linger_secs > 0, "linger_secs must be positive");
        ensure!(
            i.sni.is_empty() || valid_sni(&i.sni),
            "SNI must be a DNS name"
        );
        ensure!(
            i.advertise_ipv6.is_none_or(underlay),
            "invalid advertised IPv6 address"
        );
        ensure!(
            Some(i.address.addr()) != broker_ip(&broker)
                && Some(i.address.addr()) != i.advertise_ipv6.map(IpAddr::V6),
            "virtual address matches a transport address"
        );
        if !i.private_key.is_empty() {
            identity_der(&i.private_key).context("interface.private_key")?;
        }
        Ok(())
    }

    pub fn load(path: &Path) -> Result<Self> {
        let mut cfg = Self::parse(
            &std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?,
        )?;
        if cfg.interface.private_key.is_empty() {
            let mut filename = path.as_os_str().to_owned();
            filename.push(".key");
            let file = Path::new(&filename);
            let secret = match std::fs::read_to_string(file) {
                Ok(existing) => existing,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    let generated = new_identity()?;
                    match write_new(file, generated.as_bytes()) {
                        Ok(()) => generated,
                        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                            std::fs::read_to_string(file)?
                        }
                        Err(e) => return Err(e.into()),
                    }
                }
                Err(e) => return Err(e.into()),
            };
            cfg.interface.private_key = secret.trim().to_owned();
            identity_der(&cfg.interface.private_key).context("invalid identity sidecar")?;
        }
        Ok(cfg)
    }
}
pub fn write_new(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    temp.write_all(data)?;
    temp.as_file().sync_all()?;
    temp.persist_noclobber(path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn broker_urls_handle_ipv6_literals_without_silent_tls_failure() {
        let tcp: Signal =
            toml::from_str("url='tcp://[fd00::1]:1883'\nroom='x'\nroom_key='x'").unwrap();
        assert_eq!(
            broker_ip(&tcp.broker().unwrap()),
            Some("fd00::1".parse().unwrap())
        );

        let wss: Signal =
            toml::from_str("url='wss://[fd00::1]:443/mqtt'\nroom='x'\nroom_key='x'").unwrap();
        assert_eq!(
            broker_ip(&wss.broker().unwrap()),
            Some("fd00::1".parse().unwrap())
        );

        let tls: Signal =
            toml::from_str("url='tls://[fd00::1]:8883'\nroom='x'\nroom_key='x'").unwrap();
        assert!(tls
            .broker()
            .unwrap_err()
            .to_string()
            .contains("DNS hostname"));
    }

    #[test]
    fn interface_prefix_must_allow_at_least_one_peer_address() {
        let config = |address: &str| {
            format!(
                "[signal]\nurl='tcp://localhost'\nroom='test'\nroom_key='{}'\n[interface]\naddress='{address}'",
                encode(&[1; 32])
            )
        };

        assert!(Config::parse(&config("10.0.0.1/32")).is_err());
        assert!(Config::parse(&config("fd00::1/128")).is_err());
        assert!(Config::parse(&config("10.0.0.1/31")).is_ok());
        assert!(Config::parse(&config("fd00::1/127")).is_ok());
    }
}

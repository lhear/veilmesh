use crate::config::Interface;
use anyhow::{Context, Result};
use quinn::crypto::rustls::{QuicClientConfig, QuicServerConfig};
use rustls::{
    client::{
        danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
        AlwaysResolvesClientRawPublicKeys,
    },
    pki_types::{CertificateDer, PrivatePkcs8KeyDer, ServerName, UnixTime},
    server::{
        danger::{ClientCertVerified, ClientCertVerifier},
        AlwaysResolvesServerRawPublicKeys,
    },
    sign::CertifiedKey,
    DigitallySignedStruct, DistinguishedName, Error, SignatureScheme,
};
use std::{
    collections::HashSet,
    sync::{Arc, OnceLock, RwLock},
    time::Duration,
};

const ALPN: &[u8] = b"h3";
// DER for id-ecPublicKey + secp384r1, followed by an uncompressed SEC1 point.
const P384_SPKI: &[u8] = &[
    0x30, 0x76, 0x30, 0x10, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06, 0x05, 0x2b,
    0x81, 0x04, 0x00, 0x22, 0x03, 0x62, 0x00, 0x04,
];

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct Key([u8; 49]);

impl std::ops::Deref for Key {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        &self.0
    }
}

impl serde::Serialize for Key {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&crate::config::encode(self))
    }
}

impl<'de> serde::Deserialize<'de> for Key {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::Error;
        let text = String::deserialize(deserializer)?;
        let bytes: [u8; 49] = crate::config::decode(&text)
            .ok()
            .and_then(|v| v.try_into().ok())
            .ok_or_else(|| D::Error::custom("invalid P-384 public key"))?;
        if !matches!(bytes[0], 2 | 3) {
            return Err(D::Error::custom("invalid SEC1 point"));
        }
        Ok(Self(bytes))
    }
}
#[cfg(test)]
impl Key {
    pub fn fixture(id: u8) -> Self {
        let mut bytes = [id; 49];
        bytes[0] = 2;
        Self(bytes)
    }
}

pub type Trusted = Arc<RwLock<HashSet<Key>>>;
fn public(der: &[u8]) -> Option<Key> {
    let xy: &[u8; 96] = der.strip_prefix(P384_SPKI)?.try_into().ok()?;
    let mut compressed = [0; 49];
    compressed[0] = 2 | (xy[95] & 1);
    compressed[1..].copy_from_slice(&xy[..48]);
    Some(Key(compressed))
}
pub fn peer_key(c: &quinn::Connection) -> Option<Key> {
    let chain = c
        .peer_identity()?
        .downcast::<Vec<CertificateDer<'static>>>()
        .ok()?;
    public(chain.first()?.as_ref())
}
pub fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    static P: OnceLock<Arc<rustls::crypto::CryptoProvider>> = OnceLock::new();
    P.get_or_init(|| Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
        .clone()
}
pub struct Identity {
    pub public: Key,
    cert: Arc<CertifiedKey>,
    transport: Arc<quinn::TransportConfig>,
}
impl Identity {
    pub fn new(cfg: &Interface) -> Result<Self> {
        let der = crate::config::identity_der(&cfg.private_key)?;
        let signer = provider()
            .key_provider
            .load_private_key(PrivatePkcs8KeyDer::from(der).into())?;
        let spki = signer.public_key().context("missing P-384 SPKI")?.to_vec();
        let public = public(&spki).context("invalid P-384 SPKI")?;
        let cert = Arc::new(CertifiedKey::new(vec![CertificateDer::from(spki)], signer));
        let mut t = quinn::TransportConfig::default();
        t.congestion_controller_factory(Arc::new(quinn::congestion::BbrConfig::default()));
        let udp_payload = cfg.mtu + 64;
        t.initial_mtu(udp_payload)
            .min_mtu(udp_payload)
            .mtu_discovery_config(None);
        // Absorb bursts from the tunnel and UDP socket before Quinn evicts queued datagrams.
        let datagram_buffer = 512 * 1024;
        let stream_window = crate::tcp::MAX_STREAM_WINDOW;
        let connection_window = 2 * stream_window;
        t.max_concurrent_bidi_streams(crate::tcp::PER_PEER.into())
            .max_concurrent_uni_streams(0u8.into())
            .stream_receive_window(stream_window.into())
            .receive_window(connection_window.into())
            .send_window(connection_window.into())
            .datagram_receive_buffer_size(Some(datagram_buffer))
            .datagram_send_buffer_size(datagram_buffer);
        let interval = u64::from(cfg.keepalive_secs);
        t.keep_alive_interval((interval > 0).then(|| Duration::from_secs(interval)));
        t.max_idle_timeout(Some(
            Duration::from_secs((interval * 3).max(30)).try_into()?,
        ));
        Ok(Self {
            public,
            cert,
            transport: Arc::new(t),
        })
    }
    pub fn client(&self, key: Key) -> Result<quinn::ClientConfig> {
        let mut tls = rustls::ClientConfig::builder_with_provider(provider())
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(ServerPin(key)))
            .with_client_cert_resolver(Arc::new(AlwaysResolvesClientRawPublicKeys::new(
                self.cert.clone(),
            )));
        tls.alpn_protocols = vec![ALPN.to_vec()];
        let mut cfg = quinn::ClientConfig::new(Arc::new(QuicClientConfig::try_from(tls)?));
        cfg.transport_config(self.transport.clone());
        Ok(cfg)
    }
    pub fn server(&self, keys: Trusted) -> Result<quinn::ServerConfig> {
        let mut tls = rustls::ServerConfig::builder_with_provider(provider())
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .with_client_cert_verifier(Arc::new(ClientPins(keys)))
            .with_cert_resolver(Arc::new(AlwaysResolvesServerRawPublicKeys::new(
                self.cert.clone(),
            )));
        tls.alpn_protocols = vec![ALPN.to_vec()];
        tls.send_tls13_tickets = 0;
        let mut cfg = quinn::ServerConfig::with_crypto(Arc::new(QuicServerConfig::try_from(tls)?));
        cfg.transport_config(self.transport.clone());
        Ok(cfg)
    }
}

fn rejected() -> Error {
    Error::General("unrecognized P-384 identity".into())
}
// Both directions verify CertificateVerify over the TLS transcript with the exact pinned SPKI.
macro_rules! p384_signatures {
    () => {
        fn requires_raw_public_keys(&self) -> bool {
            true
        }
        fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
            vec![SignatureScheme::ECDSA_NISTP384_SHA384]
        }
        fn verify_tls12_signature(
            &self,
            _: &[u8],
            _: &CertificateDer<'_>,
            _: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, Error> {
            Err(rejected())
        }
        fn verify_tls13_signature(
            &self,
            msg: &[u8],
            spki: &CertificateDer<'_>,
            sig: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, Error> {
            if sig.scheme != SignatureScheme::ECDSA_NISTP384_SHA384 {
                return Err(rejected());
            }
            rustls::crypto::verify_tls13_signature_with_raw_key(
                msg,
                &spki.as_ref().into(),
                sig,
                &provider().signature_verification_algorithms,
            )
        }
    };
}
#[derive(Debug)]
struct ServerPin(Key);
impl ServerCertVerifier for ServerPin {
    p384_signatures!();
    fn verify_server_cert(
        &self,
        cert: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        (public(cert.as_ref()) == Some(self.0))
            .then(ServerCertVerified::assertion)
            .ok_or_else(rejected)
    }
}
#[derive(Debug)]
struct ClientPins(Trusted);
impl ClientCertVerifier for ClientPins {
    p384_signatures!();
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }
    fn verify_client_cert(
        &self,
        cert: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: UnixTime,
    ) -> Result<ClientCertVerified, Error> {
        let key = public(cert.as_ref()).ok_or_else(rejected)?;
        self.0
            .read()
            .map_err(|_| rejected())?
            .contains(&key)
            .then(ClientCertVerified::assertion)
            .ok_or_else(rejected)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{new_identity, Interface};
    use std::net::Ipv6Addr;
    fn node() -> Identity {
        let mut cfg: Interface = toml::from_str("address = '10.1.2.3/24'").unwrap();
        cfg.private_key = new_identity().unwrap();
        Identity::new(&cfg).unwrap()
    }
    #[test]
    fn identity_rejects_another_curve_and_a_room_secret() {
        use aws_lc_rs::signature::{EcdsaKeyPair, ECDSA_P256_SHA256_ASN1_SIGNING};
        let other = EcdsaKeyPair::generate(&ECDSA_P256_SHA256_ASN1_SIGNING)
            .unwrap()
            .to_pkcs8v1()
            .unwrap();
        for bytes in [other.as_ref(), &[5; 32]] {
            assert!(crate::config::identity_der(&crate::config::encode(bytes)).is_err());
        }
    }

    async fn connect(correct_server: bool, known_client: bool) -> (bool, bool) {
        let client = node();
        let server = node();
        let trust = Trusted::default();
        if known_client {
            trust.write().unwrap().insert(client.public);
        }
        let (listener, _) = crate::socket::bind(
            Some(server.server(trust).unwrap()),
            Ipv6Addr::LOCALHOST,
            0,
            1280,
        )
        .unwrap();
        let (dialer, _) = crate::socket::bind(None, Ipv6Addr::LOCALHOST, 0, 1280).unwrap();
        let dial = dialer
            .connect_with(
                client
                    .client(if correct_server {
                        server.public
                    } else {
                        client.public
                    })
                    .unwrap(),
                listener.local_addr().unwrap(),
                "peer.example",
            )
            .unwrap();
        let (out, incoming) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(dial, async { listener.accept().await.unwrap().await })
        })
        .await
        .unwrap();
        if let (Ok(out), Ok(incoming)) = (&out, &incoming) {
            for connection in [out, incoming] {
                let handshake = connection
                    .handshake_data()
                    .unwrap()
                    .downcast::<quinn::crypto::rustls::HandshakeData>()
                    .unwrap();
                assert_eq!(handshake.protocol.as_deref(), Some(ALPN));
                assert!(connection
                    .congestion_state()
                    .into_any()
                    .is::<quinn::congestion::Bbr>());
            }
        }
        (
            out.is_ok_and(|c| peer_key(&c) == Some(server.public)),
            incoming.is_ok_and(|c| peer_key(&c) == Some(client.public)),
        )
    }
    #[tokio::test]
    async fn mutual_raw_public_key_handshake() {
        assert_eq!(connect(true, true).await, (true, true));
    }
    #[tokio::test]
    async fn wrong_server_key_rejects_handshake() {
        assert!(!connect(false, true).await.0);
    }
    #[tokio::test]
    async fn unknown_client_key_rejects_handshake() {
        assert!(!connect(true, false).await.1);
    }
}

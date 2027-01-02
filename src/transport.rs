use crate::{
    protocol::{MTU, PROTOCOL_VERSION, WIRE},
    store::*,
};
use anyhow::{Context, Result, bail, ensure};
use quinn::{
    Connection, Endpoint, TransportConfig,
    crypto::rustls::{QuicClientConfig, QuicServerConfig},
};
use rustls::{
    DigitallySignedStruct, Error, SignatureScheme,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    pki_types::*,
};
use std::{net::SocketAddrV4, path::Path, sync::Arc, time::Duration};
use tokio::time::{Instant, sleep};

#[allow(
    deprecated,
    reason = "This build selects Quinn rustls-ring and TLS 1.3 with Ed25519 raw public keys"
)]
fn default_provider() -> rustls::crypto::CryptoProvider {
    rustls::crypto::ring::default_provider()
}

fn alpn_protocols() -> Vec<Vec<u8>> {
    vec![format!("nexora/{PROTOCOL_VERSION}").into_bytes()]
}

#[derive(Debug)]
pub(crate) enum HandshakeRefusal {
    IdentityChanged,
    ProtocolMismatch,
}
impl std::fmt::Display for HandshakeRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::IdentityChanged => "服务器身份已变化，请向房主确认",
            Self::ProtocolMismatch => {
                "通信协议不匹配，请使用同一批发布的客户端和服务端，即使版本号相同也需要同时更新"
            }
        })
    }
}
impl std::error::Error for HandshakeRefusal {}

fn transport() -> Arc<TransportConfig> {
    let mut t = TransportConfig::default();
    let mut mtu = quinn::MtuDiscoveryConfig::default();
    mtu.upper_bound(1472);
    t.max_concurrent_uni_streams(0u32.into())
        .max_concurrent_bidi_streams(1u32.into())
        .max_idle_timeout(Some(Duration::from_secs(30).try_into().unwrap()))
        .mtu_discovery_config(Some(mtu))
        .datagram_receive_buffer_size(Some(256 * 1024))
        .datagram_send_buffer_size(128 * 1024);
    Arc::new(t)
}
pub fn listen(base: &Path, addr: SocketAddrV4) -> Result<(Endpoint, String)> {
    let path = base.join("server.key");
    let bytes = match existing(&path)? {
        Some(k) => k,
        None => {
            let key =
                ring::signature::Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new())
                    .map_err(|_| anyhow::anyhow!("生成服务端密钥失败"))?;
            save(&path, key.as_ref())?;
            key.as_ref().to_vec()
        }
    };
    let provider = Arc::new(default_provider());
    let key = provider
        .key_provider
        .load_private_key(PrivatePkcs8KeyDer::from(bytes).into())?;
    let public = key
        .public_key()
        .context("服务端密钥无效")?
        .as_ref()
        .to_vec();
    let fingerprint = hex(&digest(&public));
    let signer = rustls::sign::CertifiedKey::new(vec![CertificateDer::from(public)], key);
    let mut tls = rustls::ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_no_client_auth()
        .with_cert_resolver(Arc::new(
            rustls::server::AlwaysResolvesServerRawPublicKeys::new(Arc::new(signer)),
        ));
    tls.alpn_protocols = alpn_protocols();
    tls.send_tls13_tickets = 0;
    let mut cfg = quinn::ServerConfig::with_crypto(Arc::new(QuicServerConfig::try_from(tls)?));
    cfg.transport_config(transport());
    Ok((Endpoint::server(cfg, addr.into())?, fingerprint))
}

// Raw public keys: possession is checked by TLS, and the first validated key
// is pinned per endpoint before any device secret is sent.
#[derive(Debug)]
struct RawKey;
impl ServerCertVerifier for RawKey {
    fn requires_raw_public_keys(&self) -> bool {
        true
    }
    fn verify_server_cert(
        &self,
        key: &CertificateDer<'_>,
        chain: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        if !chain.is_empty() || key.len() != 44 {
            return Err(Error::General("bad Ed25519 SPKI".into()));
        }
        Ok(ServerCertVerified::assertion())
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }
    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        Err(Error::General("TLS 1.3 required".into()))
    }
    fn verify_tls13_signature(
        &self,
        msg: &[u8],
        key: &CertificateDer<'_>,
        sig: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        rustls::crypto::verify_tls13_signature_with_raw_key(
            msg,
            &SubjectPublicKeyInfoDer::from(key.as_ref()),
            sig,
            &default_provider().signature_verification_algorithms,
        )
    }
}
pub async fn dial(addr: SocketAddrV4, profile: &Path) -> Result<(Endpoint, Connection)> {
    let mut tls = rustls::ClientConfig::builder_with_provider(Arc::new(default_provider()))
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(RawKey))
        .with_no_client_auth();
    tls.alpn_protocols = alpn_protocols();
    let mut cfg = quinn::ClientConfig::new(Arc::new(QuicClientConfig::try_from(tls)?));
    cfg.transport_config(transport());
    let mut ep = Endpoint::client("0.0.0.0:0".parse()?)?;
    ep.set_default_client_config(cfg);
    let conn = tokio::time::timeout(
        Duration::from_secs(7),
        ep.connect(addr.into(), "nexora.local")?,
    )
    .await
    .context("服务器连接超时")?
    .map_err(|err| {
        let mismatch = quinn::TransportErrorCode::crypto(rustls::AlertDescription::NoApplicationProtocol.into());
        if matches!(&err, quinn::ConnectionError::ConnectionClosed(close) if close.error_code == mismatch) {
            anyhow::Error::new(HandshakeRefusal::ProtocolMismatch)
        } else {
            err.into()
        }
    })?;
    let identity = conn
        .peer_identity()
        .context("缺少服务器身份")?
        .downcast::<Vec<CertificateDer<'static>>>()
        .ok()
        .context("服务器身份格式错误")?;
    let hash = digest(identity.first().context("缺少公钥")?.as_ref());
    let path = profile.join("server.pin");
    match existing(&path)? {
        Some(b) => ensure!(b == hash, HandshakeRefusal::IdentityChanged),
        None => {
            ensure!(
                !profile.try_exists()? || std::fs::read_dir(profile)?.next().is_none(),
                HandshakeRefusal::IdentityChanged
            );
            save(&path, &hash)?
        }
    }
    Ok((ep, conn))
}
pub(crate) const MTU_TIMEOUT: Duration = Duration::from_secs(6);

pub async fn check_mtu(c: &Connection) -> Result<()> {
    let end = Instant::now() + MTU_TIMEOUT;
    loop {
        let available = c.max_datagram_size().context("不支持 QUIC DATAGRAM")?;
        if available >= WIRE {
            return Ok(());
        }
        if c.close_reason().is_some() {
            bail!("连接已关闭")
        }
        if Instant::now() >= end {
            bail!(
                "路径 MTU 不足，内层 {MTU} 字节需要 QUIC 数据报 {WIRE} 字节，当前上限 {available} 字节"
            )
        }
        sleep(Duration::from_millis(40)).await;
    }
}

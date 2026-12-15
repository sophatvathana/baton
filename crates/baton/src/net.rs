//! QUIC transport: identity, endpoint, per-peer links and pairing codes.
//!
//! TLS accepts any certificate at handshake time; the daemon then checks the peer's
//! certificate fingerprint against the paired list (or runs pairing) before trusting it.

use crate::proto::{self, ClipPayload, Control, Input};
use anyhow::{Context, Result};
use quinn::{Connection, Endpoint};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use sha2::{Digest, Sha256};
use std::net::SocketAddr;
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;

pub struct Identity {
    pub cert: CertificateDer<'static>,
    key: Vec<u8>,
    pub fingerprint: String,
}

impl Identity {
    pub fn load_or_create(dir: &Path) -> Result<Self> {
        let cert_path = dir.join("identity.crt.der");
        let key_path = dir.join("identity.key.der");
        if !cert_path.exists() || !key_path.exists() {
            std::fs::create_dir_all(dir)?;
            let ck = rcgen::generate_simple_self_signed(vec!["baton".to_string()])?;
            std::fs::write(&cert_path, ck.cert.der())?;
            write_private(&key_path, &ck.key_pair.serialize_der())?;
        }
        let cert = CertificateDer::from(std::fs::read(&cert_path).context("reading identity certificate")?);
        let key = std::fs::read(&key_path).context("reading identity key")?;
        let fingerprint = fingerprint(&cert);
        Ok(Identity { cert, key, fingerprint })
    }

    fn key(&self) -> PrivateKeyDer<'static> {
        PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(self.key.clone()))
    }
}

fn write_private(path: &Path, data: &[u8]) -> Result<()> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new().create(true).write(true).truncate(true).mode(0o600).open(path)?;
        f.write_all(data)?;
        Ok(())
    }
    #[cfg(not(unix))]
    {
        std::fs::write(path, data)?;
        Ok(())
    }
}

pub fn fingerprint(cert: &CertificateDer) -> String {
    hex::encode(Sha256::digest(cert.as_ref()))
}

/// Short code both users compare during pairing. Same on both sides; a MITM would see different codes.
pub fn pairing_code(a: &str, b: &str) -> String {
    let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
    let d = Sha256::digest(format!("baton-pair:{lo}:{hi}").as_bytes());
    let n = u32::from_be_bytes(d[..4].try_into().unwrap()) % 1_000_000;
    format!("{:03} {:03}", n / 1000, n % 1000)
}

#[derive(Debug)]
struct AcceptAny(Arc<rustls::crypto::CryptoProvider>);

impl rustls::client::danger::ServerCertVerifier for AcceptAny {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp: &[u8],
        _now: UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

impl rustls::server::danger::ClientCertVerifier for AcceptAny {
    fn root_hint_subjects(&self) -> &[rustls::DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<rustls::server::danger::ClientCertVerified, rustls::Error> {
        Ok(rustls::server::danger::ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

fn transport() -> Arc<quinn::TransportConfig> {
    let mut t = quinn::TransportConfig::default();
    t.keep_alive_interval(Some(Duration::from_millis(300)));
    t.max_idle_timeout(Some(Duration::from_millis(2000).try_into().unwrap()));
    Arc::new(t)
}

pub fn make_endpoint(id: &Identity, listen: SocketAddr) -> Result<Endpoint> {
    #[allow(deprecated)] // ring is pure-Rust-friendly to cross-build; PQ key exchange is not needed on a LAN
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let verifier = Arc::new(AcceptAny(provider.clone()));

    let mut server = rustls::ServerConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_client_cert_verifier(verifier.clone())
        .with_single_cert(vec![id.cert.clone()], id.key())?;
    server.alpn_protocols = vec![proto::ALPN.to_vec()];
    let mut server_cfg =
        quinn::ServerConfig::with_crypto(Arc::new(quinn::crypto::rustls::QuicServerConfig::try_from(server)?));
    server_cfg.transport_config(transport());

    let mut client = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_client_auth_cert(vec![id.cert.clone()], id.key())?;
    client.alpn_protocols = vec![proto::ALPN.to_vec()];
    let mut client_cfg =
        quinn::ClientConfig::new(Arc::new(quinn::crypto::rustls::QuicClientConfig::try_from(client)?));
    client_cfg.transport_config(transport());

    let mut endpoint = Endpoint::server(server_cfg, listen).with_context(|| format!("binding {listen}"))?;
    endpoint.set_default_client_config(client_cfg);
    Ok(endpoint)
}

pub fn peer_fingerprint(conn: &Connection) -> Option<String> {
    let any = conn.peer_identity()?;
    let certs = any.downcast::<Vec<CertificateDer<'static>>>().ok()?;
    certs.first().map(fingerprint)
}

#[derive(Debug)]
pub enum LinkEvent {
    Control(Control),
    Input(Input),
    Clip(ClipPayload),
    Closed(String),
}

/// Handle to one live connection. Cheap to clone.
#[derive(Clone, Debug)]
pub struct Link {
    pub id: usize,
    pub fingerprint: String,
    pub addr: SocketAddr,
    pub conn: Connection,
    control_tx: mpsc::UnboundedSender<Control>,
    input_tx: mpsc::UnboundedSender<Input>,
    /// The peer's protocol version from its Hello (0 until then): gates datagrams and timed motion.
    peer_version: Arc<AtomicU32>,
}

impl Link {
    /// Record the peer's protocol version from its Hello.
    pub fn set_peer_version(&self, version: u32) {
        self.peer_version.store(version, Ordering::Relaxed);
    }

    pub fn send(&self, msg: Control) {
        let _ = self.control_tx.send(msg);
    }

    pub fn send_input(&self, ev: Input) {
        // Capture stamps motion (Router); anything unstamped is stamped here.
        let ev = match ev {
            Input::Motion { dx, dy } => Input::MotionAt { dx, dy, t_us: proto::capture_clock_us() },
            ev => ev,
        };
        let _ = self.input_tx.send(ev);
    }

    /// Each clipboard item travels on its own stream so it never delays input.
    pub fn send_clip(&self, payload: ClipPayload) {
        let conn = self.conn.clone();
        tokio::spawn(async move {
            let res: Result<()> = async {
                let mut s = conn.open_uni().await?;
                s.write_all(&[proto::STREAM_CLIPBOARD]).await?;
                proto::write_frame(&mut s, &payload).await?;
                s.finish()?;
                s.stopped().await.ok();
                Ok(())
            }
            .await;
            if let Err(e) = res {
                tracing::warn!("clipboard send failed: {e:#}");
            }
        });
    }

    /// UDP packets received on this connection so far: grows with every ack and keep-alive.
    pub fn rx_packets(&self) -> u64 {
        self.conn.stats().udp_rx.datagrams
    }

    pub fn rtt_ms(&self) -> f64 {
        self.conn.rtt().as_secs_f64() * 1000.0
    }

    pub fn close(&self, reason: &str) {
        self.conn.close(0u32.into(), reason.as_bytes());
    }
}

/// Wire up streams for an established connection. Events are tagged with the link id.
pub async fn start_link(
    conn: Connection,
    dialer: bool,
    max_clip: usize,
    events: mpsc::UnboundedSender<(usize, LinkEvent)>,
) -> Result<Link> {
    let id = conn.stable_id();
    let fingerprint = peer_fingerprint(&conn).context("peer sent no certificate")?;
    let addr = conn.remote_address();

    // Control stream: the dialer opens it and sends a byte so the acceptor sees it.
    let (mut send, mut recv) = if dialer {
        let (mut s, r) = conn.open_bi().await?;
        s.write_all(&[0]).await?;
        (s, r)
    } else {
        let (s, mut r) = tokio::time::timeout(Duration::from_secs(5), conn.accept_bi()).await??;
        let mut b = [0u8; 1];
        r.read_exact(&mut b).await?;
        (s, r)
    };

    let (control_tx, mut control_rx) = mpsc::unbounded_channel::<Control>();
    tokio::spawn(async move {
        while let Some(msg) = control_rx.recv().await {
            if proto::write_frame(&mut send, &msg).await.is_err() {
                break;
            }
        }
    });

    let ev = events.clone();
    tokio::spawn(async move {
        loop {
            match proto::read_frame::<_, Control>(&mut recv, proto::MAX_CONTROL_FRAME).await {
                Ok(msg) => {
                    let _ = ev.send((id, LinkEvent::Control(msg)));
                }
                Err(_) => break,
            }
        }
    });

    // Input: keys and buttons on one long-lived ordered uni stream (opened lazily); motion and
    // scroll as datagrams so a lost packet on Wi-Fi never holds up what follows. Whatever is
    // already queued is merged before sending, which cuts packets without adding delay.
    let (input_tx, mut input_rx) = mpsc::unbounded_channel::<Input>();
    let peer_version = Arc::new(AtomicU32::new(0));
    let version = peer_version.clone();
    let c = conn.clone();
    tokio::spawn(async move {
        let mut stream: Option<quinn::SendStream> = None;
        // While a button is held, motion stays ordered with it so a drag never ends early.
        let mut held = std::collections::HashSet::new();
        while let Some(first) = input_rx.recv().await {
            let mut queued = vec![first];
            while let Ok(ev) = input_rx.try_recv() {
                queued.push(ev);
            }
            let v = version.load(Ordering::Relaxed);
            for ev in proto::coalesce(queued) {
                let ev = match ev {
                    Input::MotionAt { dx, dy, .. } if v < proto::TIMED_MOTION_SINCE => Input::Motion { dx, dy },
                    ev => ev,
                };
                if let Input::Button { code, down } = ev {
                    if down {
                        held.insert(code);
                    } else {
                        held.remove(&code);
                    }
                }
                if ev.is_lossy()
                    && held.is_empty()
                    && v >= proto::DATAGRAM_INPUT_SINCE
                    && c.max_datagram_size().is_some()
                {
                    if let Ok(buf) = postcard::to_stdvec(&ev) {
                        let _ = c.send_datagram(buf.into());
                    }
                    continue;
                }
                if stream.is_none() {
                    let Ok(mut s) = c.open_uni().await else { return };
                    if s.write_all(&[proto::STREAM_INPUT]).await.is_err() {
                        continue;
                    }
                    let _ = s.set_priority(10);
                    stream = Some(s);
                }
                if let Some(s) = stream.as_mut() {
                    if proto::write_frame(s, &ev).await.is_err() {
                        stream = None;
                    }
                }
            }
        }
    });

    // Incoming datagrams: motion and scroll only.
    let c = conn.clone();
    let ev = events.clone();
    tokio::spawn(async move {
        while let Ok(d) = c.read_datagram().await {
            if let Ok(i) = postcard::from_bytes::<Input>(&d) {
                if i.is_lossy() {
                    let _ = ev.send((id, LinkEvent::Input(i)));
                }
            }
        }
    });

    // Incoming uni streams: input or clipboard.
    let c = conn.clone();
    let ev = events.clone();
    tokio::spawn(async move {
        loop {
            let mut s = match c.accept_uni().await {
                Ok(s) => s,
                Err(e) => {
                    let _ = ev.send((id, LinkEvent::Closed(e.to_string())));
                    break;
                }
            };
            let ev = ev.clone();
            tokio::spawn(async move {
                let mut tag = [0u8; 1];
                if s.read_exact(&mut tag).await.is_err() {
                    return;
                }
                match tag[0] {
                    proto::STREAM_INPUT => loop {
                        match proto::read_frame::<_, Input>(&mut s, 1024).await {
                            Ok(i) => {
                                let _ = ev.send((id, LinkEvent::Input(i)));
                            }
                            Err(_) => break,
                        }
                    },
                    proto::STREAM_CLIPBOARD => {
                        match proto::read_frame::<_, ClipPayload>(&mut s, max_clip + 64 * 1024).await {
                            Ok(p) => {
                                let _ = ev.send((id, LinkEvent::Clip(p)));
                            }
                            Err(e) => tracing::warn!("clipboard receive failed: {e:#}"),
                        }
                    }
                    t => tracing::warn!("unknown stream tag {t}"),
                }
            });
        }
    });

    Ok(Link { id, fingerprint, addr, conn, control_tx, input_tx, peer_version })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_is_symmetric() {
        assert_eq!(pairing_code("aa", "bb"), pairing_code("bb", "aa"));
        assert_ne!(pairing_code("aa", "bb"), pairing_code("aa", "bc"));
        assert_eq!(pairing_code("aa", "bb").len(), 7);
    }

    #[tokio::test]
    async fn link_round_trip() {
        let dir_a = tempfile::tempdir().unwrap();
        let dir_b = tempfile::tempdir().unwrap();
        let a = Identity::load_or_create(dir_a.path()).unwrap();
        let b = Identity::load_or_create(dir_b.path()).unwrap();
        let ea = make_endpoint(&a, "127.0.0.1:0".parse().unwrap()).unwrap();
        let eb = make_endpoint(&b, "127.0.0.1:0".parse().unwrap()).unwrap();
        let addr_b = eb.local_addr().unwrap();

        let (txa, _rxa) = mpsc::unbounded_channel();
        let (txb, mut rxb) = mpsc::unbounded_channel();
        let accept = tokio::spawn(async move {
            let conn = eb.accept().await.unwrap().await.unwrap();
            let link = start_link(conn, false, 1 << 20, txb).await.unwrap();
            (link, eb)
        });
        let conn = ea.connect(addr_b, "baton").unwrap().await.unwrap();
        let la = start_link(conn, true, 1 << 20, txa).await.unwrap();
        let (lb, _eb) = accept.await.unwrap();

        assert_eq!(la.fingerprint, b.fingerprint);
        assert_eq!(lb.fingerprint, a.fingerprint);

        la.send(Control::Enter);
        la.send_input(Input::Motion { dx: 3, dy: -4 });
        la.send_clip(ClipPayload { id: 1, origin: "a".into(), hash: 9, formats: vec![] });

        let mut got = Vec::new();
        while got.len() < 3 {
            let (_, e) = tokio::time::timeout(Duration::from_secs(5), rxb.recv()).await.unwrap().unwrap();
            got.push(format!("{e:?}"));
        }
        assert!(got.iter().any(|e| e.contains("Enter")));
        assert!(got.iter().any(|e| e.contains("Motion")));
        assert!(got.iter().any(|e| e.contains("Clip")));
    }
}

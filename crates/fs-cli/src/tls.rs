//! TLS for the TCP transport: this machine's key
//! pair and self-signed certificate in the user config dir, its SPKI fingerprint
//! (`sha256:` + hex), the pinned (mode A) / unauthenticated (mode B) rustls handshakes, and a
//! split of the TLS stream into an independent reader and writer.
//!
//! Rules:
//! - TLS 1.3 only, `ring` provider, no session resumption (every connection checks the peer);
//! - mode A pins the peer's SPKI fingerprint in both directions; mode B checks neither side,
//!   but still verifies the handshake signature (the peer holds the key of the certificate it
//!   sent). The mode is the ALPN protocol, so a mode mismatch fails the handshake;
//! - the worker sends one accept byte after the handshake: the coordinator knows it was
//!   accepted (TLS 1.3 client auth finishes on the client before the server has checked it);
//! - a refusal (wrong fingerprint, coordinator not allowed, mode mismatch, a peer that does not
//!   speak this TLS) is an [`io::Error`] carrying [`Refused`]: never retried, never downgraded.
//!   Plain I/O failures (connect, reset, timeout) stay plain errors (retried by the caller).

use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, mpsc};
use std::time::{Duration, Instant};

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, WebPkiSupportedAlgorithms};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{AlertDescription, CertificateError, DigitallySignedStruct, DistinguishedName};

/// ALPN protocol of mode A (pinned) and mode B (no authentication).
pub const ALPN_PINNED: &[u8] = b"fsbatch-2/pinned";
pub const ALPN_NONE: &[u8] = b"fsbatch-2/none";
/// The whole handshake (including the accept byte) must finish within this time, however the
/// peer spreads its bytes.
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);
/// Environment override of the TLS directory (tests, several identities on one machine).
pub const DIR_ENV: &str = "FASTSPICE_TLS_DIR";
const ACCEPT: u8 = 1;
/// Encrypted bytes queued for the socket before a writer waits.
const HIGH_WATER: usize = 1 << 20;

/// The directory holding `key.pem`, `cert.pem` and `authorized`.
pub fn dir() -> io::Result<PathBuf> {
    let env = |k: &str| {
        std::env::var_os(k)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    if let Some(d) = env(DIR_ENV) {
        return Ok(d);
    }
    let base = if cfg!(windows) {
        env("APPDATA")
    } else if cfg!(target_os = "macos") {
        env("HOME").map(|h| h.join("Library").join("Application Support"))
    } else {
        env("XDG_CONFIG_HOME").or_else(|| env("HOME").map(|h| h.join(".config")))
    };
    base.map(|b| b.join("fastspice").join("tls"))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("no user config dir (HOME / APPDATA unset); set {DIR_ENV}"),
            )
        })
}

/// This machine's TLS identity: a self-signed certificate over the key in `key.pem`.
pub struct Identity {
    pub cert: CertificateDer<'static>,
    key: PrivatePkcs8KeyDer<'static>,
    /// `sha256:` + hex of the certificate's SubjectPublicKeyInfo.
    pub fp: String,
}

impl std::fmt::Debug for Identity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Identity({})", self.fp)
    }
}

impl Identity {
    fn key(&self) -> PrivateKeyDer<'static> {
        PrivateKeyDer::Pkcs8(self.key.clone_key())
    }
}

/// The fingerprint of a certificate: sha256 of its SubjectPublicKeyInfo DER.
pub fn fingerprint(cert: &CertificateDer<'_>) -> Result<String, String> {
    let ee = webpki::EndEntityCert::try_from(cert).map_err(|e| format!("bad certificate: {e}"))?;
    let spki = ee.subject_public_key_info();
    let d = ring::digest::digest(&ring::digest::SHA256, spki.as_ref());
    let mut s = String::with_capacity(7 + 64);
    s.push_str("sha256:");
    for b in d.as_ref() {
        s.push_str(&format!("{b:02x}"));
    }
    Ok(s)
}

fn bad_data(m: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, m)
}

/// Load this machine's identity from `dir`, creating the key pair on first use. The
/// certificate is re-issued from the key at every load (the fingerprint is the key's), and
/// `cert.pem` is written when missing.
pub fn load_or_create(dir: &Path) -> io::Result<Identity> {
    let kp = dir.join("key.pem");
    let key = match std::fs::read_to_string(&kp) {
        Ok(s) => {
            warn_mode(&kp);
            rcgen::KeyPair::from_pem(&s).map_err(|e| bad_data(format!("{}: {e}", kp.display())))?
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => create_key(dir, &kp)?,
        Err(e) => return Err(io::Error::new(e.kind(), format!("{}: {e}", kp.display()))),
    };
    let params = rcgen::CertificateParams::new(vec!["fastspice".to_string()])
        .map_err(|e| io::Error::other(format!("certificate: {e}")))?;
    let cert = params
        .self_signed(&key)
        .map_err(|e| io::Error::other(format!("certificate: {e}")))?;
    let cp = dir.join("cert.pem");
    if !cp.exists() {
        // informational copy for the user; the identity never reads it back
        let _ = write_new(dir, &cp, cert.pem().as_bytes(), 0o644);
    }
    let cert = cert.der().clone();
    let fp = fingerprint(&cert).map_err(bad_data)?;
    Ok(Identity {
        cert,
        key: PrivatePkcs8KeyDer::from(key.serialize_der()),
        fp,
    })
}

/// This process's identity from [`dir`] (loaded once).
pub fn local() -> io::Result<Arc<Identity>> {
    static ME: OnceLock<Arc<Identity>> = OnceLock::new();
    if let Some(me) = ME.get() {
        return Ok(Arc::clone(me));
    }
    let me = Arc::new(load_or_create(&dir()?)?);
    Ok(Arc::clone(ME.get_or_init(|| me)))
}

/// This machine's fingerprint (`fastspice id`); creates the key pair on first use.
pub fn id() -> io::Result<String> {
    Ok(local()?.fp.clone())
}

fn create_key(dir: &Path, kp: &Path) -> io::Result<rcgen::KeyPair> {
    let key = rcgen::KeyPair::generate().map_err(|e| io::Error::other(format!("key: {e}")))?;
    match write_new(dir, kp, key.serialize_pem().as_bytes(), 0o600) {
        Ok(()) => Ok(key),
        // another process created it first: use that one
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            let s = std::fs::read_to_string(kp)?;
            rcgen::KeyPair::from_pem(&s).map_err(|e| bad_data(format!("{}: {e}", kp.display())))
        }
        Err(e) => Err(io::Error::new(e.kind(), format!("{}: {e}", kp.display()))),
    }
}

/// Write `data` to the new file `path` (never replacing one): temp file with `mode` (POSIX),
/// then a hard link, which fails if `path` exists.
fn write_new(dir: &Path, path: &Path, data: &[u8], mode: u32) -> io::Result<()> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    create_dir(dir)?;
    let tmp = dir.join(format!(
        ".tmp-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, mode);
    #[cfg(not(unix))]
    let _ = mode;
    let r = o
        .open(&tmp)
        .and_then(|mut f| f.write_all(data).and_then(|()| f.sync_all()))
        .and_then(|()| std::fs::hard_link(&tmp, path));
    let _ = std::fs::remove_file(&tmp);
    r
}

fn create_dir(dir: &Path) -> io::Result<()> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b.create(dir)
}

fn warn_mode(kp: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(m) = std::fs::metadata(kp)
            && m.permissions().mode() & 0o077 != 0
        {
            eprintln!(
                "warning: {} is readable by other users (chmod 600 it)",
                kp.display()
            );
        }
    }
    #[cfg(not(unix))]
    let _ = kp;
}

/// A TLS refusal: the message names what failed and both fingerprints where known.
#[derive(Debug)]
pub struct Refused(pub String);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Refused {}

fn refused(m: String) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, Refused(m))
}

/// The refusal message if `e` is a TLS refusal (not to be retried).
pub fn refusal(e: &io::Error) -> Option<String> {
    e.get_ref()?.downcast_ref::<Refused>().map(|r| r.0.clone())
}

fn rustls_error(e: &io::Error) -> Option<&rustls::Error> {
    e.get_ref()?.downcast_ref::<rustls::Error>()
}

fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn tls_err(e: rustls::Error) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, e)
}

/// Peer check of one connection: the allowed fingerprints (`None` = mode B, anyone) and the
/// fingerprint the peer presented.
#[derive(Debug)]
struct Pin {
    allow: Option<Vec<String>>,
    seen: Mutex<Option<String>>,
    algs: WebPkiSupportedAlgorithms,
}

impl Pin {
    fn new(allow: Option<Vec<String>>, p: &CryptoProvider) -> Pin {
        Pin {
            allow,
            seen: Mutex::new(None),
            algs: p.signature_verification_algorithms,
        }
    }

    fn check(&self, cert: &CertificateDer<'_>) -> Result<(), rustls::Error> {
        let fp = fingerprint(cert)
            .map_err(|_| rustls::Error::InvalidCertificate(CertificateError::BadEncoding))?;
        *self.seen.lock().unwrap_or_else(|e| e.into_inner()) = Some(fp.clone());
        match &self.allow {
            Some(a) if !a.contains(&fp) => Err(rustls::Error::InvalidCertificate(
                CertificateError::ApplicationVerificationFailure,
            )),
            _ => Ok(()),
        }
    }

    fn seen(&self) -> String {
        self.seen
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .unwrap_or_else(|| "(none presented)".into())
    }
}

impl ServerCertVerifier for Pin {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        self.check(end_entity)
            .map(|()| ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.algs)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.algs)
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.algs.supported_schemes()
    }
}

impl ClientCertVerifier for Pin {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, rustls::Error> {
        self.check(end_entity)
            .map(|()| ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.algs)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.algs)
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.algs.supported_schemes()
    }
}

/// How the coordinator authenticates a worker.
#[derive(Clone, Debug)]
pub enum ClientAuth {
    /// Mode A: the worker's fingerprint must be `fp`; `me` is sent as client certificate.
    Pinned { fp: String, me: Arc<Identity> },
    /// Mode B: no check either way.
    NoAuth,
}

/// A socket for the handshake: every read and write waits at most until `until`, so a peer that
/// sends a byte now and then cannot stretch the handshake (a plain socket timeout counts per
/// read).
struct Deadline<'a> {
    sock: &'a TcpStream,
    until: Instant,
}

impl<'a> Deadline<'a> {
    fn new(sock: &'a TcpStream, limit: Duration) -> Deadline<'a> {
        Deadline {
            sock,
            until: Instant::now() + limit,
        }
    }

    /// The time left (never zero: a zero socket timeout is an error).
    fn left(&self) -> io::Result<Duration> {
        match self.until.saturating_duration_since(Instant::now()) {
            Duration::ZERO => Err(too_late()),
            d => Ok(d),
        }
    }
}

impl Read for Deadline<'_> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        dead_is_ok(self.sock.set_read_timeout(Some(self.left()?)))?;
        self.sock.read(b).map_err(late)
    }
}

impl Write for Deadline<'_> {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        dead_is_ok(self.sock.set_write_timeout(Some(self.left()?)))?;
        self.sock.write(b).map_err(late)
    }

    /// Passed on: after a failed handshake rustls writes what is queued (its own flight and the
    /// alert behind it) in one call; the default would send the first piece only.
    fn write_vectored(&mut self, b: &[io::IoSlice<'_>]) -> io::Result<usize> {
        dead_is_ok(self.sock.set_write_timeout(Some(self.left()?)))?;
        self.sock.write_vectored(b).map_err(late)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.sock.flush()
    }
}

/// macOS refuses a socket option (EINVAL) once both directions are closed, e.g. after a reset:
/// not an error here, the read or write that follows returns at once with the real one.
fn dead_is_ok(r: io::Result<()>) -> io::Result<()> {
    match r {
        Err(e) if e.kind() == io::ErrorKind::InvalidInput => Ok(()),
        r => r,
    }
}

fn too_late() -> io::Error {
    io::Error::new(
        io::ErrorKind::TimedOut,
        "the TLS handshake did not finish in time",
    )
}

/// A socket timeout (`WouldBlock` on Unix) during the handshake is its deadline.
fn late(e: io::Error) -> io::Error {
    match e.kind() {
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => too_late(),
        _ => e,
    }
}

fn mode_name(pinned: bool) -> &'static str {
    if pinned {
        "pinned (mode A)"
    } else {
        "--no-auth / auth=none (mode B)"
    }
}

/// The two halves of a TLS connection and how to close it.
pub struct Split {
    pub to: Box<dyn Write + Send>,
    pub from: Box<dyn Read + Send>,
    pub kill: Box<dyn FnMut() + Send>,
    /// The peer's fingerprint.
    pub peer: String,
}

/// Coordinator side: handshake on `sock` and wait for the worker's accept byte.
pub fn connect(sock: TcpStream, auth: &ClientAuth, read_timeout: Duration) -> io::Result<Split> {
    let p = provider();
    let pinned = matches!(auth, ClientAuth::Pinned { .. });
    let pin = Arc::new(Pin::new(
        match auth {
            ClientAuth::Pinned { fp, .. } => Some(vec![fp.clone()]),
            ClientAuth::NoAuth => None,
        },
        &p,
    ));
    let b = rustls::ClientConfig::builder_with_provider(Arc::clone(&p))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(tls_err)?
        .dangerous()
        .with_custom_certificate_verifier(Arc::clone(&pin) as Arc<dyn ServerCertVerifier>);
    let mut cfg = match auth {
        ClientAuth::Pinned { me, .. } => b
            .with_client_auth_cert(vec![me.cert.clone()], me.key())
            .map_err(tls_err)?,
        ClientAuth::NoAuth => b.with_no_client_auth(),
    };
    cfg.alpn_protocols = vec![if pinned { ALPN_PINNED } else { ALPN_NONE }.to_vec()];
    cfg.resumption = rustls::client::Resumption::disabled();
    let name = ServerName::try_from("fastspice").map_err(|e| io::Error::other(e.to_string()))?;
    let mut conn = rustls::ClientConnection::new(Arc::new(cfg), name).map_err(tls_err)?;
    let hs = (|| -> io::Result<()> {
        let mut io = Deadline::new(&sock, HANDSHAKE_TIMEOUT);
        while conn.is_handshaking() {
            conn.complete_io(&mut io)?;
        }
        let mut b = [0u8; 1];
        rustls::Stream::new(&mut conn, &mut io).read_exact(&mut b)?;
        if b[0] == ACCEPT {
            Ok(())
        } else {
            Err(bad_data(format!("bad accept byte {}", b[0])))
        }
    })();
    if let Err(e) = hs {
        let Some(re) = rustls_error(&e) else {
            return Err(e);
        };
        let seen = pin.seen();
        let (want, me) = match auth {
            ClientAuth::Pinned { fp, me } => (fp.as_str(), me.fp.as_str()),
            ClientAuth::NoAuth => ("(none: auth=none)", "(none: auth=none)"),
        };
        let m = match re {
            rustls::Error::InvalidCertificate(_) => format!(
                "TLS refused: the worker's fingerprint is {seen}, but the host entry says \
                 fp={want} (run `fastspice id` on the worker)"
            ),
            rustls::Error::NoApplicationProtocol
            | rustls::Error::AlertReceived(AlertDescription::NoApplicationProtocol) => format!(
                "TLS refused: authentication mode mismatch: this host entry uses {}, the worker \
                 runs the other mode (worker --no-auth needs auth=none in the host entry; \
                 worker fingerprint {seen}, host entry fp={want}, coordinator {me})",
                mode_name(pinned)
            ),
            rustls::Error::AlertReceived(a) if pinned => format!(
                "TLS refused: the worker (fingerprint {seen}) did not accept this coordinator \
                 (fingerprint {me}; alert {a:?}): on the worker add `--allow {me}` or a line in \
                 tls/authorized"
            ),
            other => format!(
                "TLS refused: handshake failed ({other}); worker fingerprint {seen}, host entry \
                 fp={want}, coordinator {me} (is `fastspice worker --listen` running there?)"
            ),
        };
        return Err(refused(m));
    }
    finish(
        rustls::Connection::from(conn),
        sock,
        read_timeout,
        pin.seen(),
    )
}

/// Worker side: [`handshake`], then the accept byte.
pub fn accept(
    sock: TcpStream,
    allow: Option<Vec<String>>,
    me: &Identity,
    read_timeout: Duration,
) -> io::Result<Split> {
    handshake(sock, allow, me)?.accept(read_timeout)
}

/// A coordinator whose handshake is done (mode A: its fingerprint is allowed) and that waits
/// for the accept byte.
pub struct Handshaken {
    conn: rustls::ServerConnection,
    sock: TcpStream,
    peer: String,
}

impl Handshaken {
    /// Send the accept byte and split the connection; reads then time out after `read_timeout`.
    pub fn accept(mut self, read_timeout: Duration) -> io::Result<Split> {
        let mut io = Deadline::new(&self.sock, HANDSHAKE_TIMEOUT);
        let mut s = rustls::Stream::new(&mut self.conn, &mut io);
        s.write_all(&[ACCEPT])?;
        s.flush()?;
        finish(
            rustls::Connection::from(self.conn),
            self.sock,
            read_timeout,
            self.peer,
        )
    }
}

/// Worker side: the handshake on `sock`, within [`HANDSHAKE_TIMEOUT`] in total; `allow` = the
/// accepted coordinator fingerprints (mode A) or `None` (mode B).
pub fn handshake(
    sock: TcpStream,
    allow: Option<Vec<String>>,
    me: &Identity,
) -> io::Result<Handshaken> {
    handshake_within(sock, allow, me, HANDSHAKE_TIMEOUT)
}

fn handshake_within(
    sock: TcpStream,
    allow: Option<Vec<String>>,
    me: &Identity,
    limit: Duration,
) -> io::Result<Handshaken> {
    let p = provider();
    let pinned = allow.is_some();
    let pin = Arc::new(Pin::new(allow, &p));
    let b = rustls::ServerConfig::builder_with_provider(Arc::clone(&p))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(tls_err)?;
    let b = if pinned {
        b.with_client_cert_verifier(Arc::clone(&pin) as Arc<dyn ClientCertVerifier>)
    } else {
        b.with_no_client_auth()
    };
    let mut cfg = b
        .with_single_cert(vec![me.cert.clone()], me.key())
        .map_err(tls_err)?;
    cfg.alpn_protocols = vec![if pinned { ALPN_PINNED } else { ALPN_NONE }.to_vec()];
    cfg.session_storage = Arc::new(rustls::server::NoServerSessionStorage {});
    cfg.send_tls13_tickets = 0;
    let mut conn = rustls::ServerConnection::new(Arc::new(cfg)).map_err(tls_err)?;
    let hs = (|| -> io::Result<()> {
        let mut io = Deadline::new(&sock, limit);
        while conn.is_handshaking() {
            conn.complete_io(&mut io)?;
        }
        Ok(())
    })();
    if let Err(e) = hs {
        let Some(re) = rustls_error(&e) else {
            return Err(e);
        };
        let seen = pin.seen();
        let m = match re {
            rustls::Error::InvalidCertificate(_) => format!(
                "refused a coordinator: its fingerprint {seen} is not in --allow or \
                 tls/authorized (this worker is {})",
                me.fp
            ),
            rustls::Error::NoApplicationProtocol => format!(
                "refused a coordinator: authentication mode mismatch (this worker runs {})",
                mode_name(pinned)
            ),
            other => format!("refused a coordinator: TLS handshake failed ({other})"),
        };
        // let the alert reach the peer before the socket closes (no reset)
        let _ = sock.shutdown(Shutdown::Write);
        let rest = Deadline::new(&sock, Duration::from_secs(2));
        let _ = io::copy(&mut rest.take(1 << 16), &mut io::sink());
        return Err(refused(m));
    }
    Ok(Handshaken {
        conn,
        sock,
        peer: pin.seen(),
    })
}

struct Tls {
    conn: rustls::Connection,
    tx: mpsc::Sender<Vec<u8>>,
}

struct Flow {
    queued: usize,
    dead: Option<io::ErrorKind>,
}

struct Shared {
    tls: Mutex<Tls>,
    flow: Mutex<Flow>,
    cv: Condvar,
}

impl Shared {
    fn tls(&self) -> std::sync::MutexGuard<'_, Tls> {
        self.tls.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn flow(&self) -> std::sync::MutexGuard<'_, Flow> {
        self.flow.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Move the connection's pending TLS records to the socket writer (in order: called with the
/// TLS lock held; never blocks on the socket).
fn queue(t: &mut Tls, sh: &Shared) -> io::Result<()> {
    let mut v = Vec::new();
    while t.conn.wants_write() {
        t.conn.write_tls(&mut v)?;
    }
    if v.is_empty() {
        return Ok(());
    }
    {
        let mut f = sh.flow();
        if let Some(k) = f.dead {
            return Err(k.into());
        }
        f.queued += v.len();
    }
    t.tx.send(v)
        .map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))
}

/// Split a finished handshake into reader, writer and kill. One thread owns the socket's
/// write side (fed in record order); the reader reads the socket without holding the TLS lock,
/// so a blocked write never stops reads (both sides may stream large data at once).
fn finish(
    conn: rustls::Connection,
    sock: TcpStream,
    read_timeout: Duration,
    peer: String,
) -> io::Result<Split> {
    sock.set_read_timeout(Some(read_timeout))?;
    sock.set_write_timeout(None)?;
    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    let sh = Arc::new(Shared {
        tls: Mutex::new(Tls { conn, tx }),
        flow: Mutex::new(Flow {
            queued: 0,
            dead: None,
        }),
        cv: Condvar::new(),
    });
    let mut out = sock.try_clone()?;
    let k = sock.try_clone()?;
    let sw = Arc::clone(&sh);
    std::thread::spawn(move || {
        for v in rx {
            let r = out.write_all(&v);
            let mut f = sw.flow();
            f.queued -= v.len();
            if let Err(e) = r {
                f.dead = Some(e.kind());
                sw.cv.notify_all();
                break;
            }
            sw.cv.notify_all();
        }
    });
    Ok(Split {
        to: Box::new(TlsWrite(Arc::clone(&sh))),
        from: Box::new(TlsRead {
            sh,
            sock,
            pend: Vec::new(),
            buf: vec![0; 1 << 16],
            eof: false,
        }),
        kill: Box::new(move || {
            let _ = k.shutdown(Shutdown::Both);
        }),
        peer,
    })
}

struct TlsWrite(Arc<Shared>);

impl Write for TlsWrite {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        {
            let mut f = self.0.flow();
            while f.queued > HIGH_WATER && f.dead.is_none() {
                f = self.0.cv.wait(f).unwrap_or_else(|e| e.into_inner());
            }
            if let Some(k) = f.dead {
                return Err(k.into());
            }
        }
        let mut t = self.0.tls();
        let n = t.conn.writer().write(buf)?;
        queue(&mut t, &self.0)?;
        Ok(n)
    }

    /// Waits until everything written so far is on the socket.
    fn flush(&mut self) -> io::Result<()> {
        let mut f = self.0.flow();
        while f.queued > 0 && f.dead.is_none() {
            f = self.0.cv.wait(f).unwrap_or_else(|e| e.into_inner());
        }
        match f.dead {
            Some(k) => Err(k.into()),
            None => Ok(()),
        }
    }
}

impl Drop for TlsWrite {
    /// End of our direction: `close_notify` (the peer reads a clean end, as on a closed pipe).
    fn drop(&mut self) {
        let mut t = self.0.tls();
        t.conn.send_close_notify();
        let _ = queue(&mut t, &self.0);
    }
}

struct TlsRead {
    sh: Arc<Shared>,
    sock: TcpStream,
    /// Socket bytes not yet taken by rustls (its plaintext buffer was full).
    pend: Vec<u8>,
    buf: Vec<u8>,
    eof: bool,
}

impl Read for TlsRead {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        loop {
            {
                let mut t = self.sh.tls();
                while !self.pend.is_empty() && t.conn.wants_read() {
                    let k = t.conn.read_tls(&mut &self.pend[..])?;
                    self.pend.drain(..k);
                    let r = t.conn.process_new_packets();
                    // replies (alerts, key updates) go out in order
                    let q = queue(&mut t, &self.sh);
                    r.map_err(tls_err)?;
                    q?;
                }
                match t.conn.reader().read(out) {
                    Ok(n) => return Ok(n),
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                    Err(e) => return Err(e),
                }
                if self.eof {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
            }
            let n = self.sock.read(&mut self.buf)?;
            if n == 0 {
                self.eof = true;
                let mut t = self.sh.tls();
                t.conn.read_tls(&mut io::empty())?;
                t.conn.process_new_packets().map_err(tls_err)?;
            } else {
                self.pend.extend_from_slice(&self.buf[..n]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("fs-tls-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn identity_is_stable_and_private() {
        let d = tmp("id");
        let a = load_or_create(&d).unwrap();
        let b = load_or_create(&d).unwrap();
        assert_eq!(a.fp, b.fp);
        assert!(crate::tcp::parse_fp(&a.fp).is_ok());
        // the fingerprint is the key's SPKI, as rcgen serializes it
        let k =
            rcgen::KeyPair::from_pem(&std::fs::read_to_string(d.join("key.pem")).unwrap()).unwrap();
        let h = ring::digest::digest(&ring::digest::SHA256, &k.public_key_der());
        let hex: String = h.as_ref().iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(a.fp, format!("sha256:{hex}"));
        assert!(d.join("cert.pem").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let m = std::fs::metadata(d.join("key.pem")).unwrap().permissions();
            assert_eq!(m.mode() & 0o777, 0o600);
        }
        let other = load_or_create(&tmp("id2")).unwrap();
        assert_ne!(a.fp, other.fp);
        let _ = std::fs::remove_dir_all(&d);
        let _ = std::fs::remove_dir_all(tmp("id2"));
    }

    /// Worker on 127.0.0.1:0 accepting one connection with `allow`; returns the handshake
    /// result's error text or echoes `n` bytes while sending `n` bytes of its own.
    fn pair(
        allow: Option<Vec<String>>,
        client: ClientAuth,
        worker: Arc<Identity>,
        n: usize,
    ) -> (io::Result<()>, Result<(), String>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let srv = std::thread::spawn(move || {
            let (s, _) = l.accept().unwrap();
            let sp = accept(s, allow, &worker, Duration::from_secs(10)).map_err(|e| {
                assert!(refusal(&e).is_some(), "{e}");
                e.to_string()
            })?;
            let Split {
                mut to, mut from, ..
            } = sp;
            // send n bytes while receiving n bytes (both directions at once)
            let w = std::thread::spawn(move || {
                to.write_all(&vec![7u8; n]).unwrap();
                to.flush().unwrap();
                to
            });
            let mut got = vec![0u8; n];
            from.read_exact(&mut got).unwrap();
            assert!(got.iter().all(|&b| b == 9));
            drop(w.join().unwrap());
            // the coordinator's close_notify reads as a clean end
            assert_eq!(from.read(&mut [0u8; 1]).unwrap(), 0);
            Ok(())
        });
        let s = TcpStream::connect(addr).unwrap();
        let c = connect(s, &client, Duration::from_secs(10)).map(|sp| {
            let Split {
                mut to, mut from, ..
            } = sp;
            let w = std::thread::spawn(move || {
                to.write_all(&vec![9u8; n]).unwrap();
                to.flush().unwrap();
                to
            });
            let mut got = vec![0u8; n];
            from.read_exact(&mut got).unwrap();
            assert!(got.iter().all(|&b| b == 7));
            drop(w.join().unwrap());
            assert_eq!(from.read(&mut [0u8; 1]).unwrap(), 0);
        });
        (c, srv.join().unwrap())
    }

    #[test]
    fn pinned_both_ways_and_refusals() {
        let (dw, dc, dx) = (tmp("w"), tmp("c"), tmp("x"));
        let w = Arc::new(load_or_create(&dw).unwrap());
        let c = Arc::new(load_or_create(&dc).unwrap());
        let x = Arc::new(load_or_create(&dx).unwrap());
        let pinned = |fp: &str, me: &Arc<Identity>| ClientAuth::Pinned {
            fp: fp.to_string(),
            me: Arc::clone(me),
        };
        // mode A, 8 MB each way at once
        let (cr, sr) = pair(
            Some(vec![c.fp.clone()]),
            pinned(&w.fp, &c),
            Arc::clone(&w),
            8 << 20,
        );
        cr.unwrap();
        sr.unwrap();
        // mode B
        let (cr, sr) = pair(None, ClientAuth::NoAuth, Arc::clone(&w), 1 << 16);
        cr.unwrap();
        sr.unwrap();
        // wrong worker fingerprint: refused on the coordinator, naming both
        let (cr, _) = pair(
            Some(vec![c.fp.clone()]),
            pinned(&x.fp, &c),
            Arc::clone(&w),
            0,
        );
        let m = refusal(&cr.unwrap_err()).unwrap();
        assert!(m.contains(&w.fp) && m.contains(&x.fp), "{m}");
        // coordinator not allowed: refused on both sides
        let (cr, sr) = pair(
            Some(vec![x.fp.clone()]),
            pinned(&w.fp, &c),
            Arc::clone(&w),
            0,
        );
        let m = refusal(&cr.unwrap_err()).unwrap();
        assert!(
            m.contains(&c.fp) && m.contains(&w.fp) && m.contains("--allow"),
            "{m}"
        );
        assert!(sr.unwrap_err().contains(&c.fp));
        // mode mismatch, both directions
        let (cr, sr) = pair(None, pinned(&w.fp, &c), Arc::clone(&w), 0);
        assert!(refusal(&cr.unwrap_err()).unwrap().contains("mode mismatch"));
        assert!(sr.unwrap_err().contains("mode mismatch"));
        let (cr, _) = pair(
            Some(vec![c.fp.clone()]),
            ClientAuth::NoAuth,
            Arc::clone(&w),
            0,
        );
        assert!(refusal(&cr.unwrap_err()).unwrap().contains("mode mismatch"));
        for d in [dw, dc, dx] {
            let _ = std::fs::remove_dir_all(d);
        }
    }

    /// The handshake limit is a total, not per read: a peer that starts a TLS record and
    /// then sends a byte now and then, and one that sends nothing, are dropped in time.
    #[test]
    fn slow_peer_cannot_stretch_the_handshake() {
        let d = tmp("slow");
        let me = load_or_create(&d).unwrap();
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        for trickle in [true, false] {
            let mut c = TcpStream::connect(addr).unwrap();
            let (s, _) = l.accept().unwrap();
            let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let stop = Arc::clone(&done);
            let peer = std::thread::spawn(move || {
                // a handshake record of 512 bytes, then its bytes one by one
                let _ = c.write_all(if trickle { &[0x16, 3, 1, 2, 0] } else { &[] });
                let t0 = Instant::now();
                while !stop.load(Ordering::SeqCst) && t0.elapsed() < Duration::from_secs(30) {
                    std::thread::sleep(Duration::from_millis(100));
                    if trickle && c.write_all(&[1]).is_err() {
                        break;
                    }
                }
            });
            let t0 = Instant::now();
            let e = handshake_within(s, Some(vec![]), &me, Duration::from_secs(1))
                .err()
                .unwrap();
            let t = t0.elapsed();
            done.store(true, Ordering::SeqCst);
            assert_eq!(e.kind(), io::ErrorKind::TimedOut, "{e}");
            assert!(refusal(&e).is_none(), "{e}");
            assert!(
                t >= Duration::from_millis(900) && t < Duration::from_secs(20),
                "{t:?}"
            );
            peer.join().unwrap();
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn plain_peer_is_refused_not_retried() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let t = std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let _ = s.write_all(b"SSH-2.0-not-tls\r\n");
            let _ = s.read(&mut [0u8; 512]);
        });
        let e = connect(
            TcpStream::connect(addr).unwrap(),
            &ClientAuth::NoAuth,
            Duration::from_secs(5),
        )
        .err()
        .unwrap();
        assert!(refusal(&e).is_some(), "{e}");
        t.join().unwrap();
        // a closed port is a plain (retried) error
        let e = TcpStream::connect("127.0.0.1:1").err().unwrap();
        assert!(refusal(&e).is_none());
    }
}

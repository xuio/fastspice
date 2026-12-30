//! Listening TCP worker for the multi-machine batch:
//! `fastspice worker --listen ADDR:PORT` starts a worker process ([`crate::remote::serve`]) for
//! each coordinator, at most [`SESSIONS`] at a time, and copies the bytes between it and the TLS
//! connection; one more coordinator gets `R_FAIL busy` and is closed. The processes share the
//! machine as other batches do ([`crate::share`]): `--jobs N` and `--jobs-mem` hold for all of
//! them together. Only a finished TLS handshake takes a session: a peer that connects and
//! stays silent, or that is not allowed, never keeps the worker from its coordinators.
//! The coordinator side is [`crate::transport::Tcp`].
//!
//! Bind rules: a bare port means `127.0.0.1:PORT`; an all-interfaces bind (`0.0.0.0`, `[::]`)
//! only when typed, with a warning. `--no-auth` is refused on a public address (only loopback,
//! RFC 1918, fc00::/7 and link-local; the unspecified address counts as public).
//!
//! Every connection is TLS 1.3 ([`crate::tls`]): mode A accepts a coordinator only if its
//! certificate fingerprint is in `--allow` or the `authorized` file (re-read for every
//! connection, so an edit needs no restart); mode B (`--no-auth`) checks nobody.

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use crate::remote::WorkerConfig;
use crate::transport::Conn;
use crate::wire::{self, Enc};

/// Suggested worker port (design 3b).
pub const DEFAULT_PORT: u16 = 47800;
/// Coordinators served at a time.
const SESSIONS: usize = 8;
/// Handshakes under way; one more closes the oldest, so silent peers cannot fill the list.
const HANDSHAKES: usize = 64;

/// How a listening worker authenticates coordinators.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ListenAuth {
    /// Mode A (default): mutual TLS; a coordinator is accepted only if its certificate's SPKI
    /// fingerprint (`sha256:<hex>`) is in `allow` or in the `authorized` file.
    Pinned {
        allow: Vec<String>,
        authorized: Option<PathBuf>,
    },
    /// Mode B (`--no-auth`): TLS encryption only, neither side verifies the other; refused on
    /// a public bind address.
    NoAuth,
}

/// Listening worker configuration (parsed by `main.rs`).
#[derive(Clone, Debug)]
pub struct ListenCfg {
    /// `--listen` value: `PORT` (= `127.0.0.1:PORT`) or `ADDR:PORT`.
    pub addr: String,
    pub auth: ListenAuth,
    /// The worker settings each session is served with (as for a stdin/stdout worker).
    pub worker: WorkerConfig,
}

/// A pinned fingerprint `sha256:` + 64 hex digits (any case in, lower case out).
pub fn parse_fp(s: &str) -> Result<String, String> {
    let h = s.trim().strip_prefix("sha256:").unwrap_or("");
    if h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(format!("sha256:{}", h.to_ascii_lowercase()))
    } else {
        Err(format!(
            "bad fingerprint {s:?} (sha256: and 64 hex digits, as printed by `fastspice id`)"
        ))
    }
}

/// The warning printed by worker and coordinator when TLS runs without authentication.
pub fn no_auth_warning(addr: &str) -> String {
    format!(
        "warning: TLS without authentication (--no-auth): traffic is encrypted, but any machine\n\
         that can reach {addr} can run simulations here, and the peer is not verified.\n\
         Use only on a network you trust."
    )
}

/// The bind address of a `--listen` value: a bare port is `127.0.0.1:PORT`.
pub fn parse_listen(s: &str) -> Result<SocketAddr, String> {
    let s = s.trim();
    if let Ok(p) = s.parse::<u16>() {
        return Ok(SocketAddr::from(([127, 0, 0, 1], p)));
    }
    if let Ok(a) = s.parse::<SocketAddr>() {
        return Ok(a);
    }
    match s.to_socket_addrs() {
        Ok(mut v) => v
            .next()
            .ok_or_else(|| format!("--listen {s:?}: the name has no address")),
        Err(_) => Err(format!(
            "--listen {s:?}: needs PORT or ADDR:PORT (e.g. {DEFAULT_PORT} or 192.168.1.5:{DEFAULT_PORT})"
        )),
    }
}

/// Loopback, RFC 1918, fc00::/7 or link-local (the addresses `--no-auth` may bind).
pub fn is_private(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => v.is_loopback() || v.is_private() || v.is_link_local(),
        IpAddr::V6(v) => match v.to_ipv4_mapped() {
            Some(m) => is_private(IpAddr::V4(m)),
            None => {
                let s0 = v.segments()[0];
                v.is_loopback() || s0 & 0xfe00 == 0xfc00 || s0 & 0xffc0 == 0xfe80
            }
        },
    }
}

/// Refuse `--no-auth` on a public bind address (hard error, no override; design Q-D).
pub fn check_bind(addr: SocketAddr, auth: &ListenAuth) -> Result<(), String> {
    if *auth == ListenAuth::NoAuth && !is_private(addr.ip()) {
        return Err(format!(
            "--no-auth is refused on {addr}: only loopback, private (RFC 1918, fc00::/7) and \
             link-local addresses may run without authentication (all interfaces counts as public)"
        ));
    }
    Ok(())
}

/// Run the listening worker until the process is stopped.
pub fn listen(cfg: &ListenCfg) -> io::Result<()> {
    let bad = |m: String| io::Error::new(io::ErrorKind::InvalidInput, m);
    let addr = parse_listen(&cfg.addr).map_err(bad)?;
    check_bind(addr, &cfg.auth).map_err(bad)?;
    if addr.ip().is_unspecified() {
        eprintln!(
            "warning: listening on all interfaces ({addr}); bind one address to limit who can connect"
        );
    }
    if cfg.auth == ListenAuth::NoAuth {
        eprintln!("{}", no_auth_warning(&addr.to_string()));
    }
    let me = crate::tls::local()?;
    if allowed(&cfg.auth).is_some_and(|a| a.is_empty()) {
        eprintln!(
            "warning: no coordinator is allowed yet: add --allow FP or a line in {}",
            authorized_path(&cfg.auth)
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "tls/authorized".into())
        );
    }
    let l = TcpListener::bind(addr)?;
    eprintln!(
        "fastspice worker: listening on {} (fingerprint {})",
        l.local_addr()?,
        me.fp
    );
    serve_listener(l, cfg, me)
}

/// The `authorized` file of mode A: the configured one, else `tls/authorized`.
fn authorized_path(auth: &ListenAuth) -> Option<PathBuf> {
    match auth {
        ListenAuth::Pinned {
            authorized: Some(p),
            ..
        } => Some(p.clone()),
        ListenAuth::Pinned { .. } => crate::tls::dir().ok().map(|d| d.join("authorized")),
        ListenAuth::NoAuth => None,
    }
}

/// The coordinator fingerprints accepted now (`--allow` plus the `authorized` file: one
/// fingerprint per line, `#` comments); `None` = mode B, anyone.
pub fn allowed(auth: &ListenAuth) -> Option<Vec<String>> {
    let ListenAuth::Pinned { allow, authorized } = auth else {
        return None;
    };
    let mut v = Vec::new();
    for a in allow {
        match parse_fp(a) {
            Ok(f) => v.push(f),
            Err(e) => eprintln!("warning: --allow: {e}"),
        }
    }
    if let Some(p) = authorized_path(auth) {
        match std::fs::read_to_string(&p) {
            Ok(s) => {
                for (i, line) in s.lines().enumerate() {
                    let t = line.split('#').next().unwrap_or("").trim();
                    if t.is_empty() {
                        continue;
                    }
                    match parse_fp(t) {
                        Ok(f) => v.push(f),
                        Err(e) => eprintln!("warning: {}:{}: {e}", p.display(), i + 1),
                    }
                }
            }
            // the default file is optional; a configured one should exist
            Err(e) if e.kind() == io::ErrorKind::NotFound && authorized.is_none() => {}
            Err(e) => eprintln!("warning: {}: {e}", p.display()),
        }
    }
    Some(v)
}

/// What the connections of a listener share.
#[derive(Default)]
struct Listener {
    sessions: Mutex<usize>,
    /// Sockets whose handshake is under way, oldest first.
    greeting: Mutex<VecDeque<(u64, TcpStream)>>,
}

pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// A session's worker process; its place is free again when this is dropped.
struct Session<'a>(&'a Listener, Conn);

impl<'a> Session<'a> {
    /// `None` while [`SESSIONS`] others run. The lock is held over the start of the process: two
    /// starts at once could leave one worker with the other's pipe.
    fn start(l: &'a Listener, wc: &WorkerConfig) -> io::Result<Option<Session<'a>>> {
        let mut n = lock(&l.sessions);
        if *n >= SESSIONS {
            return Ok(None);
        }
        let c = Conn::spawn(wc.command())?;
        *n += 1;
        Ok(Some(Session(l, c)))
    }
}

impl Drop for Session<'_> {
    fn drop(&mut self) {
        *lock(&self.0.sessions) -= 1;
    }
}

/// Accept coordinators on `l`. Every connection does its handshake on its own thread (at most
/// [`crate::tls::HANDSHAKE_TIMEOUT`], and [`HANDSHAKES`] of them).
pub fn serve_listener(
    l: TcpListener,
    cfg: &ListenCfg,
    me: Arc<crate::tls::Identity>,
) -> io::Result<()> {
    let all = Arc::new(Listener::default());
    for (id, s) in (0..).zip(l.incoming()) {
        let s = match s {
            Ok(s) => s,
            Err(e) => {
                eprintln!("fastspice worker: accept: {e}");
                std::thread::sleep(Duration::from_millis(100));
                continue;
            }
        };
        if let Ok(s) = s.try_clone() {
            let mut g = lock(&all.greeting);
            g.push_back((id, s));
            if let Some((_, old)) = (g.len() > HANDSHAKES).then(|| g.pop_front()).flatten() {
                let _ = old.shutdown(std::net::Shutdown::Both);
            }
        }
        let wc = cfg.worker.clone();
        let (allow, me, l) = (allowed(&cfg.auth), Arc::clone(&me), Arc::clone(&all));
        // no thread (process limit): this connection is dropped, the worker keeps listening
        let t = std::thread::Builder::new().spawn(move || connection(s, id, &wc, allow, &me, &l));
        if let Err(e) = t {
            eprintln!("fastspice worker: connection dropped: {e}");
            lock(&all.greeting).retain(|(i, _)| *i != id);
        }
    }
    Ok(())
}

/// One connection: handshake, then a session, or "busy".
fn connection(
    s: TcpStream,
    id: u64,
    wc: &WorkerConfig,
    allow: Option<Vec<String>>,
    me: &crate::tls::Identity,
    l: &Listener,
) {
    let peer = s.peer_addr().map(|a| a.to_string()).unwrap_or_default();
    let _ = s.set_nodelay(true);
    let hs = crate::tls::handshake(s, allow, me);
    lock(&l.greeting).retain(|(i, _)| *i != id);
    let hs = match hs {
        Ok(hs) => hs,
        Err(e) => {
            match crate::tls::refusal(&e) {
                Some(m) => eprintln!("fastspice worker: {peer}: {m}"),
                None => eprintln!("fastspice worker: {peer}: no session: {e}"),
            }
            return;
        }
    };
    let r = match Session::start(l, wc) {
        Ok(None) => return refuse_busy(hs),
        Ok(Some(s)) => session(hs, s),
        Err(e) => Err(e),
    };
    if let Err(e) = r {
        eprintln!("fastspice worker: session {peer} ended: {e}");
    }
}

/// One coordinator session. A socket error or [`wire::DEAD_AFTER`] of silence closes the input of
/// the worker process, which then stops its decks and ends; its end closes the connection.
fn session(hs: crate::tls::Handshaken, mut s: Session<'_>) -> io::Result<()> {
    let none = || Box::new(io::sink()) as Box<dyn Write + Send>;
    let r = hs.accept(wire::DEAD_AFTER).and_then(|mut sp| {
        let (from, to) = (sp.from, std::mem::replace(&mut s.1.to, none()));
        let up = std::thread::Builder::new().spawn(move || forward(from, to))?;
        let r = forward(&mut s.1.from, sp.to);
        // an error of the other direction counts only if it came first
        let lost = up.is_finished();
        (sp.kill)();
        let up = up.join().unwrap_or(Ok(()));
        if lost { up.and(r) } else { r }
    });
    s.1.to = none();
    (s.1.wait)();
    r
}

/// Copies until the end of `from`, every piece at once.
fn forward(mut from: impl Read, mut to: impl Write) -> io::Result<()> {
    let mut buf = vec![0; 1 << 16];
    loop {
        match from.read(&mut buf)? {
            0 => return Ok(()),
            n => to.write_all(&buf[..n]).and_then(|()| to.flush())?,
        }
    }
}

/// Tell one coordinator too many (after its TLS handshake: unknown ones are refused as usual) that
/// this worker is full, then close.
fn refuse_busy(hs: crate::tls::Handshaken) {
    let Ok(sp) = hs.accept(Duration::from_secs(5)) else {
        return;
    };
    let (mut to, from, mut kill) = (sp.to, sp.from, sp.kill);
    let mut e = Enc::default();
    e.str(&format!(
        "busy: this worker is serving {SESSIONS} coordinators"
    ));
    if wire::write_frame(&mut to, wire::R_FAIL, &e.0)
        .and_then(|()| to.flush())
        .is_ok()
    {
        drop(to);
        // drain until the coordinator closes, so our reply is not lost to a reset
        let _ = io::copy(&mut from.take(1 << 20), &mut io::sink());
    }
    kill();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprint_syntax() {
        let h = "AB".repeat(32);
        assert_eq!(
            parse_fp(&format!("sha256:{h}")).unwrap(),
            format!("sha256:{}", "ab".repeat(32))
        );
        assert!(parse_fp(&h).is_err());
        assert!(parse_fp(&format!("sha256:{}", &h[1..])).is_err());
        assert!(parse_fp(&format!("sha256:{}g", &h[1..])).is_err());
    }

    #[test]
    fn bind_rules() {
        assert_eq!(
            parse_listen("47800").unwrap().to_string(),
            "127.0.0.1:47800"
        );
        assert_eq!(parse_listen("0.0.0.0:9").unwrap().to_string(), "0.0.0.0:9");
        assert_eq!(parse_listen("[::1]:9").unwrap().to_string(), "[::1]:9");
        assert!(parse_listen("x y").is_err());
        assert!(parse_listen("70000").is_err());
    }

    #[test]
    fn no_auth_guard() {
        let ok = [
            "127.0.0.1:1",
            "10.1.2.3:1",
            "172.16.0.1:1",
            "192.168.1.5:1",
            "169.254.1.1:1",
        ];
        let ok6 = [
            "[::1]:1",
            "[fd00::1]:1",
            "[fe80::1]:1",
            "[::ffff:192.168.0.1]:1",
        ];
        for a in ok.iter().chain(ok6.iter()) {
            let a: SocketAddr = a.parse().unwrap();
            assert!(check_bind(a, &ListenAuth::NoAuth).is_ok(), "{a}");
        }
        for a in [
            "0.0.0.0:1",
            "[::]:1",
            "8.8.8.8:1",
            "172.32.0.1:1",
            "[2001:db8::1]:1",
        ] {
            let a: SocketAddr = a.parse().unwrap();
            assert!(check_bind(a, &ListenAuth::NoAuth).is_err(), "{a}");
            let pinned = ListenAuth::Pinned {
                allow: vec![],
                authorized: None,
            };
            assert!(check_bind(a, &pinned).is_ok(), "{a}");
        }
    }

    #[test]
    fn second_coordinator_gets_busy() {
        let d = std::env::temp_dir().join(format!("fs-tcp-busy-{}", std::process::id()));
        let me = crate::tls::load_or_create(&d).unwrap();
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let busy = std::thread::spawn(move || {
            let (_first, _) = l.accept().unwrap();
            let (second, _) = l.accept().unwrap();
            refuse_busy(crate::tls::handshake(second, None, &me).unwrap());
        });
        let _c1 = TcpStream::connect(addr).unwrap();
        let c2 = TcpStream::connect(addr).unwrap();
        let sp =
            crate::tls::connect(c2, &crate::tls::ClientAuth::NoAuth, wire::DEAD_AFTER).unwrap();
        let mut from = sp.from;
        let (kind, len) = wire::read_head(&mut from).unwrap().unwrap();
        assert_eq!(kind, wire::R_FAIL);
        let p = wire::read_payload(&mut from, len).unwrap();
        assert!(wire::Dec(&p).str().unwrap().starts_with("busy"));
        drop((sp.to, from));
        busy.join().unwrap();
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn authorized_file() {
        let d = std::env::temp_dir().join(format!("fs-tcp-auth-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let (a, b) = ("ab".repeat(32), "CD".repeat(32));
        std::fs::write(
            d.join("authorized"),
            format!("# mine\nsha256:{b}  # laptop\n\nbogus\n"),
        )
        .unwrap();
        let auth = ListenAuth::Pinned {
            allow: vec![format!("sha256:{a}")],
            authorized: Some(d.join("authorized")),
        };
        assert_eq!(
            allowed(&auth).unwrap(),
            vec![format!("sha256:{a}"), format!("sha256:{}", "cd".repeat(32))]
        );
        assert_eq!(allowed(&ListenAuth::NoAuth), None);
        let _ = std::fs::remove_dir_all(&d);
    }
}

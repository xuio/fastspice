//! Listening TCP worker for the multi-machine batch:
//! `fastspice worker --listen ADDR:PORT` accepts one coordinator session at a time and serves
//! it with [`crate::remote::serve`]; a second coordinator gets `R_FAIL busy` and is closed. Only
//! a finished TLS handshake takes the session: a peer that connects and stays silent, or
//! that is not allowed, never keeps the worker from its coordinator.
//! The coordinator side is [`crate::transport::Tcp`].
//!
//! Bind rules: a bare port means `127.0.0.1:PORT`; an all-interfaces bind (`0.0.0.0`, `[::]`)
//! only when typed, with a warning. `--no-auth` is refused on a public address (only loopback,
//! RFC 1918, fc00::/7 and link-local; the unspecified address counts as public).
//!
//! Every connection is TLS 1.3 ([`crate::tls`]): mode A accepts a coordinator only if its
//! certificate fingerprint is in `--allow` or the `authorized` file (re-read for every
//! connection, so an edit needs no restart); mode B (`--no-auth`) checks nobody.

use std::io::{self, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::remote::WorkerConfig;
use crate::wire::{self, Enc};

/// Suggested worker port (design 3b).
pub const DEFAULT_PORT: u16 = 47800;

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

/// The worker's one session slot; free again when dropped (also when a session panics).
struct Slot(Arc<AtomicBool>);

impl Slot {
    /// Take the slot; `None` while another session holds it.
    fn take(busy: &Arc<AtomicBool>) -> Option<Slot> {
        (!busy.swap(true, Ordering::SeqCst)).then(|| Slot(Arc::clone(busy)))
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// Accept coordinators on `l`, one session at a time. Every connection does its handshake on
/// its own thread (at most [`crate::tls::HANDSHAKE_TIMEOUT`]); there is no cap on handshakes
/// under way, since silent peers could fill it and lock the coordinator out again.
pub fn serve_listener(
    l: TcpListener,
    cfg: &ListenCfg,
    me: Arc<crate::tls::Identity>,
) -> io::Result<()> {
    let busy = Arc::new(AtomicBool::new(false));
    for s in l.incoming() {
        let s = match s {
            Ok(s) => s,
            Err(e) => {
                eprintln!("fastspice worker: accept: {e}");
                std::thread::sleep(Duration::from_millis(100));
                continue;
            }
        };
        let wc = cfg.worker.clone();
        let (allow, me, busy) = (allowed(&cfg.auth), Arc::clone(&me), Arc::clone(&busy));
        // no thread (process limit): this connection is dropped, the worker keeps listening
        let t = std::thread::Builder::new().spawn(move || connection(s, wc, allow, &me, &busy));
        if let Err(e) = t {
            eprintln!("fastspice worker: connection dropped: {e}");
        }
    }
    Ok(())
}

/// One connection: handshake, then the session if the slot is free, else "busy". The slot is
/// taken before the accept byte, so a coordinator that was accepted first is served first.
fn connection(
    s: TcpStream,
    wc: WorkerConfig,
    allow: Option<Vec<String>>,
    me: &crate::tls::Identity,
    busy: &Arc<AtomicBool>,
) {
    let peer = s.peer_addr().map(|a| a.to_string()).unwrap_or_default();
    let _ = s.set_nodelay(true);
    let hs = match crate::tls::handshake(s, allow, me) {
        Ok(hs) => hs,
        Err(e) => {
            match crate::tls::refusal(&e) {
                Some(m) => eprintln!("fastspice worker: {peer}: {m}"),
                None => eprintln!("fastspice worker: {peer}: no session: {e}"),
            }
            return;
        }
    };
    let Some(_slot) = Slot::take(busy) else {
        refuse_busy(hs);
        return;
    };
    if let Err(e) = session(hs, wc) {
        eprintln!("fastspice worker: session {peer} ended: {e}");
    }
}

/// One coordinator session; ends on `BYE`, a socket error or [`wire::DEAD_AFTER`] of silence.
fn session(hs: crate::tls::Handshaken, wc: WorkerConfig) -> io::Result<()> {
    let sp = hs.accept(wire::DEAD_AFTER)?;
    let mut kill = sp.kill;
    let r = crate::remote::serve(sp.from, sp.to, wc);
    kill();
    r
}

/// Tell a second coordinator (after its TLS handshake: unknown ones are refused as usual) that
/// this worker is serving another one, then close.
fn refuse_busy(hs: crate::tls::Handshaken) {
    let Ok(sp) = hs.accept(Duration::from_secs(5)) else {
        return;
    };
    let (mut to, from, mut kill) = (sp.to, sp.from, sp.kill);
    let mut e = Enc::default();
    e.str("busy: this worker is serving another coordinator");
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

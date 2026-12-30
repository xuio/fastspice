//! Byte-pipe connections to worker processes, shared by every fastspice protocol that talks to
//! a worker over its stdin/stdout: the multi-machine batch (`dist` -> `fastspice worker`) and
//! the `.step` point workers (steppar). A transport only has to start a worker and hand back
//! its two pipes and how to stop it; the protocol on top does not know whether the worker is a
//! local process, an `ssh` session or (later) a queue client.
//! One protocol serves all of them (pull queue, steppar).

use std::io::{Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long a worker process has to end by itself. A machine that no longer answers would hold the
/// end of the batch until its `ssh` gives up (a minute).
pub const END_GRACE: Duration = Duration::from_secs(10);

/// One worker's byte pipes and how to stop it.
pub struct Conn {
    pub to: Box<dyn Write + Send>,
    pub from: Box<dyn Read + Send>,
    /// Stop the worker now (cancel); idempotent.
    pub kill: Box<dyn FnMut() + Send>,
    /// Wait for the worker's end after its input was closed (reaps a process); stops it after
    /// [`END_GRACE`].
    pub wait: Box<dyn FnMut() + Send>,
}

/// Starts workers.
pub trait Transport: Sync + std::fmt::Debug {
    fn start(&self) -> std::io::Result<Conn>;
}

impl Conn {
    /// Spawn `cmd` (a local worker process, or `ssh` running one remotely) with piped
    /// stdin/stdout; its stderr is this process's.
    pub fn spawn(mut cmd: Command) -> std::io::Result<Conn> {
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()?;
        let (Some(to), Some(from)) = (child.stdin.take(), child.stdout.take()) else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(std::io::Error::other("worker pipes missing"));
        };
        let child: Arc<Mutex<Child>> = Arc::new(Mutex::new(child));
        let (k, w) = (Arc::clone(&child), child);
        Ok(Conn {
            to: Box::new(to),
            from: Box::new(from),
            kill: Box::new(move || {
                let mut c = k.lock().unwrap_or_else(|e| e.into_inner());
                let _ = c.kill();
                let _ = c.wait();
            }),
            wait: Box::new(move || {
                let end = Instant::now() + END_GRACE;
                loop {
                    let mut c = w.lock().unwrap_or_else(|e| e.into_inner());
                    match c.try_wait() {
                        Ok(None) if Instant::now() < end => {}
                        Ok(None) => {
                            let _ = c.kill();
                            let _ = c.wait();
                            return;
                        }
                        _ => return,
                    }
                    drop(c);
                    std::thread::sleep(Duration::from_millis(2));
                }
            }),
        })
    }

    /// A connection over a finished TLS handshake ([`crate::tls`]).
    pub fn tls(sp: crate::tls::Split) -> Conn {
        Conn {
            to: sp.to,
            from: sp.from,
            kill: sp.kill,
            wait: Box::new(|| {}),
        }
    }
}

/// Connects to a listening worker (`fastspice worker --listen`)
/// at `addr` (`host:port`) over TLS ([`crate::tls`]). A TLS refusal
/// ([`crate::tls::refusal`]) is returned at once (no further address is tried).
#[derive(Debug, Clone)]
pub struct Tcp {
    pub addr: String,
    pub auth: crate::tls::ClientAuth,
}

/// How long one address may take to accept the connection.
pub const CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

impl Transport for Tcp {
    fn start(&self) -> std::io::Result<Conn> {
        use std::net::ToSocketAddrs;
        let mut last = None;
        for a in self.addr.to_socket_addrs()? {
            match std::net::TcpStream::connect_timeout(&a, CONNECT_TIMEOUT) {
                Ok(s) => {
                    s.set_nodelay(true)?;
                    let sp = crate::tls::connect(s, &self.auth, crate::wire::DEAD_AFTER)?;
                    return Ok(Conn::tls(sp));
                }
                Err(e) => last = Some(e),
            }
        }
        Err(last.unwrap_or_else(|| std::io::Error::other(format!("{}: no address", self.addr))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tcp_conn_pipes_and_kill() {
        let d = std::env::temp_dir().join(format!("fs-transport-{}", std::process::id()));
        let me = crate::tls::load_or_create(&d).unwrap();
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let t = Tcp {
            addr: l.local_addr().unwrap().to_string(),
            auth: crate::tls::ClientAuth::NoAuth,
        };
        let echo = std::thread::spawn(move || {
            let (s, _) = l.accept().unwrap();
            let sp = crate::tls::accept(s, None, &me, crate::wire::DEAD_AFTER).unwrap();
            let (mut to, mut from) = (sp.to, sp.from);
            let mut b = [0u8; 4];
            from.read_exact(&mut b).unwrap();
            to.write_all(&b).unwrap();
            to.flush().unwrap();
            // the kill below ends the connection: the next read sees the end
            assert!(!matches!(from.read(&mut b), Ok(n) if n > 0));
        });
        let mut c = t.start().unwrap();
        c.to.write_all(b"ping").unwrap();
        let mut b = [0u8; 4];
        c.from.read_exact(&mut b).unwrap();
        assert_eq!(&b, b"ping");
        (c.kill)();
        echo.join().unwrap();
        let refused = Tcp {
            addr: "127.0.0.1:1".into(),
            auth: crate::tls::ClientAuth::NoAuth,
        };
        assert!(refused.start().is_err());
        let _ = std::fs::remove_dir_all(&d);
    }
}

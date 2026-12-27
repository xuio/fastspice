//! wasm32 stand-in for [`tls`](crate::tls): WASI preview 1 has no usable sockets, so
//! the TCP batch transport cannot run there, and the native module's rustls/ring/rcgen
//! (ring's C parts need a clang with the WebAssembly backend) are left out of the wasm build.
//! Same API as the native module; every operation that would need TLS returns an
//! `Unsupported` error naming the reason, so callers report it instead of panicking.

use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// Environment variable naming the TLS directory (kept for API parity).
pub const DIR_ENV: &str = "FASTSPICE_TLS_DIR";

fn unsupported() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "TLS / the TCP batch transport is not available in the wasm32 build",
    )
}

/// This machine's TLS identity (never constructed on wasm32).
#[derive(Debug)]
pub struct Identity {
    /// `sha256:` + hex of the certificate's SubjectPublicKeyInfo.
    pub fp: String,
}

/// A TLS refusal (never produced on wasm32).
#[derive(Debug)]
pub struct Refused(pub String);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Refused {}

/// The refusal message if `e` is a TLS refusal.
pub fn refusal(e: &io::Error) -> Option<String> {
    e.get_ref()?.downcast_ref::<Refused>().map(|r| r.0.clone())
}

/// How the coordinator authenticates a worker.
#[derive(Clone, Debug)]
pub enum ClientAuth {
    /// Mode A: the worker's fingerprint must be `fp`; `me` is sent as client certificate.
    Pinned { fp: String, me: Arc<Identity> },
    /// Mode B: no check either way.
    NoAuth,
}

/// The two halves of a TLS connection and how to close it.
pub struct Split {
    pub to: Box<dyn Write + Send>,
    pub from: Box<dyn Read + Send>,
    pub kill: Box<dyn FnMut() + Send>,
    /// The peer's fingerprint.
    pub peer: String,
}

/// The TLS directory: unsupported on wasm32.
pub fn dir() -> io::Result<PathBuf> {
    Err(unsupported())
}

/// Unsupported on wasm32.
pub fn load_or_create(_dir: &Path) -> io::Result<Identity> {
    Err(unsupported())
}

/// Unsupported on wasm32.
pub fn local() -> io::Result<Arc<Identity>> {
    Err(unsupported())
}

/// Unsupported on wasm32 (`fastspice id`).
pub fn id() -> io::Result<String> {
    Err(unsupported())
}

/// Unsupported on wasm32.
pub fn connect(_sock: TcpStream, _auth: &ClientAuth, _read_timeout: Duration) -> io::Result<Split> {
    Err(unsupported())
}

/// Unsupported on wasm32.
pub fn accept(
    _sock: TcpStream,
    _allow: Option<Vec<String>>,
    _me: &Identity,
    _read_timeout: Duration,
) -> io::Result<Split> {
    Err(unsupported())
}

/// A coordinator whose handshake is done (never constructed on wasm32).
pub struct Handshaken(std::convert::Infallible);

impl Handshaken {
    /// Unreachable on wasm32: there is no value of this type.
    pub fn accept(self, _read_timeout: Duration) -> io::Result<Split> {
        match self.0 {}
    }
}

/// Unsupported on wasm32.
pub fn handshake(
    _sock: TcpStream,
    _allow: Option<Vec<String>>,
    _me: &Identity,
) -> io::Result<Handshaken> {
    Err(unsupported())
}

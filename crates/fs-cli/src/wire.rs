//! The multi-machine batch protocol's framing: a frame is a
//! kind byte, a little-endian u64 payload length and the payload. Payload fields are
//! little-endian integers and length-prefixed byte strings ([`Enc`], [`Dec`]). Bulk data (a
//! blob, an output file) is the tail of its frame's payload and is streamed, never held in
//! memory as a whole. Blobs are hashed with the SHA-256 of `fs_analysis::sha256`.

use std::io::{self, Read, Write};

pub use fs_analysis::sha256::{Sha256, hex, sha256};

/// Protocol revision (in the handshake; both ends must agree). `fsbatch-2` adds the heartbeat
/// (`PING` / `R_PONG`), `fsbatch-3` the places of a machine shared by several batches (u32 runs,
/// u32 other batches) at the end of `R_PROBED`, `R_DONE` and `R_PONG`, `fsbatch-4` the workers of
/// a study (`TALK`, `LINE`, `R_LINE`).
pub const PROTO: &str = "fsbatch-4";

/// The coordinator sends `PING` after this long without other traffic to a worker.
pub const PING_EVERY: std::time::Duration = std::time::Duration::from_secs(15);
/// A link with no incoming bytes for this long is dead (4 missed heartbeats, as ssh keepalive).
pub const DEAD_AFTER: std::time::Duration = std::time::Duration::from_secs(60);

/// Largest metadata payload accepted (bulk tails are streamed and bounded separately).
pub const MAX_META: u64 = 64 << 20;

// coordinator -> worker host
pub const HELLO: u8 = 1;
pub const PROBE: u8 = 2;
pub const QUERY: u8 = 3;
pub const BLOB: u8 = 4;
pub const RUN: u8 = 5;
pub const CANCEL: u8 = 6;
pub const BYE: u8 = 7;
/// Heartbeat; the worker answers `R_PONG`.
pub const PING: u8 = 8;
/// Starts a study's worker (`study`): unit, bundle, bytes of one run, its first lines. Its end is
/// an `R_DONE` without files, of kind 3 when there is no room for it now.
pub const TALK: u8 = 9;
/// Unit and further lines for it.
pub const LINE: u8 = 10;
// worker host -> coordinator
pub const R_HELLO: u8 = 101;
pub const R_PROBED: u8 = 102;
pub const R_MISSING: u8 = 103;
pub const R_DONE: u8 = 104;
pub const R_FILE: u8 = 105;
pub const R_FAIL: u8 = 106;
pub const R_PONG: u8 = 107;
/// Unit, a line of its answer, places.
pub const R_LINE: u8 = 108;

/// A frame header: kind and payload length.
pub fn write_head(w: &mut impl Write, kind: u8, len: u64) -> io::Result<()> {
    let mut h = [0u8; 9];
    h[0] = kind;
    h[1..].copy_from_slice(&len.to_le_bytes());
    w.write_all(&h)
}

/// A whole frame with an in-memory payload.
pub fn write_frame(w: &mut impl Write, kind: u8, payload: &[u8]) -> io::Result<()> {
    write_head(w, kind, payload.len() as u64)?;
    w.write_all(payload)
}

/// The next frame header; `None` at a clean end of stream (EOF before the first byte).
pub fn read_head(r: &mut impl Read) -> io::Result<Option<(u8, u64)>> {
    let mut h = [0u8; 9];
    let mut got = 0;
    while got < h.len() {
        match r.read(&mut h[got..]) {
            Ok(0) if got == 0 => return Ok(None),
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(n) => got += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    let mut l = [0u8; 8];
    l.copy_from_slice(&h[1..]);
    Ok(Some((h[0], u64::from_le_bytes(l))))
}

/// `len` payload bytes into memory (metadata frames only: bounded by [`MAX_META`]).
pub fn read_payload(r: &mut impl Read, len: u64) -> io::Result<Vec<u8>> {
    if len > MAX_META {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("frame of {len} bytes exceeds the metadata limit"),
        ));
    }
    let mut v = vec![0u8; len as usize];
    r.read_exact(&mut v)?;
    Ok(v)
}

/// The head of a bulk frame (`BLOB`, `R_FILE`): payload = u32 metadata length, the metadata,
/// then `bulk` bytes that the caller streams after this call.
pub fn write_bulk_head(w: &mut impl Write, kind: u8, meta: &[u8], bulk: u64) -> io::Result<()> {
    write_head(w, kind, 4 + meta.len() as u64 + bulk)?;
    w.write_all(&(meta.len() as u32).to_le_bytes())?;
    w.write_all(meta)
}

/// The metadata of a bulk frame of payload length `len` and the length of its bulk tail (the
/// next bytes of `r`, read by the caller).
pub fn read_bulk_meta(r: &mut impl Read, len: u64) -> io::Result<(Vec<u8>, u64)> {
    let mut l = [0u8; 4];
    if len < 4 {
        return Err(bad("bulk frame"));
    }
    r.read_exact(&mut l)?;
    let m = u64::from(u32::from_le_bytes(l));
    if m > len - 4 {
        return Err(bad("bulk metadata"));
    }
    let meta = read_payload(r, m)?;
    Ok((meta, len - 4 - m))
}

/// Read and discard `len` bytes (a bulk tail nobody wants).
pub fn skip(r: &mut impl Read, len: u64) -> io::Result<()> {
    let n = io::copy(&mut r.take(len), &mut io::sink())?;
    if n != len {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(())
}

/// Payload encoder.
#[derive(Default)]
pub struct Enc(pub Vec<u8>);

impl Enc {
    pub fn u8(&mut self, v: u8) -> &mut Self {
        self.0.push(v);
        self
    }
    pub fn u32(&mut self, v: u32) -> &mut Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
    pub fn u64(&mut self, v: u64) -> &mut Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
    pub fn i64(&mut self, v: i64) -> &mut Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
    pub fn f64(&mut self, v: f64) -> &mut Self {
        self.0.extend_from_slice(&v.to_bits().to_le_bytes());
        self
    }
    pub fn bytes(&mut self, v: &[u8]) -> &mut Self {
        self.u64(v.len() as u64);
        self.0.extend_from_slice(v);
        self
    }
    pub fn str(&mut self, v: &str) -> &mut Self {
        self.bytes(v.as_bytes())
    }
    pub fn strs(&mut self, v: &[String]) -> &mut Self {
        self.u32(v.len() as u32);
        for s in v {
            self.str(s);
        }
        self
    }
    pub fn sha(&mut self, v: &[u8; 32]) -> &mut Self {
        self.0.extend_from_slice(v);
        self
    }
}

/// Payload decoder; every read checks the bounds (a malformed frame is an error, never a
/// panic).
pub struct Dec<'a>(pub &'a [u8]);

fn bad(what: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("malformed frame ({what})"),
    )
}

impl Dec<'_> {
    fn take(&mut self, n: usize, what: &str) -> io::Result<&[u8]> {
        if self.0.len() < n {
            return Err(bad(what));
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Ok(a)
    }
    pub fn u8(&mut self) -> io::Result<u8> {
        Ok(self.take(1, "u8")?[0])
    }
    pub fn u32(&mut self) -> io::Result<u32> {
        let b = self.take(4, "u32")?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    pub fn u64(&mut self) -> io::Result<u64> {
        let mut a = [0u8; 8];
        a.copy_from_slice(self.take(8, "u64")?);
        Ok(u64::from_le_bytes(a))
    }
    pub fn i64(&mut self) -> io::Result<i64> {
        Ok(self.u64()? as i64)
    }
    pub fn f64(&mut self) -> io::Result<f64> {
        Ok(f64::from_bits(self.u64()?))
    }
    pub fn bytes(&mut self) -> io::Result<Vec<u8>> {
        let n = self.u64()?;
        let n = usize::try_from(n).map_err(|_| bad("length"))?;
        Ok(self.take(n, "bytes")?.to_vec())
    }
    pub fn str(&mut self) -> io::Result<String> {
        String::from_utf8(self.bytes()?).map_err(|_| bad("utf-8"))
    }
    pub fn strs(&mut self) -> io::Result<Vec<String>> {
        let n = self.u32()?;
        // each string needs >= 8 bytes: a bound before allocating
        if n as usize > self.0.len() / 8 {
            return Err(bad("count"));
        }
        (0..n).map(|_| self.str()).collect()
    }
    pub fn sha(&mut self) -> io::Result<[u8; 32]> {
        let mut a = [0u8; 32];
        a.copy_from_slice(self.take(32, "sha256")?);
        Ok(a)
    }
    pub fn rest(&self) -> usize {
        self.0.len()
    }
}

/// Copy exactly `len` bytes from `r` to `w`, hashing them; the digest.
pub fn copy_hashed(r: &mut impl Read, w: &mut impl Write, len: u64) -> io::Result<[u8; 32]> {
    let mut s = Sha256::default();
    let mut buf = vec![0u8; 1 << 16];
    let mut left = len;
    while left > 0 {
        let n = (buf.len() as u64).min(left) as usize;
        r.read_exact(&mut buf[..n])?;
        s.update(&buf[..n]);
        w.write_all(&buf[..n])?;
        left -= n as u64;
    }
    Ok(s.finish())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_round_trip_and_reject_garbage() {
        let mut e = Enc::default();
        e.u8(7)
            .u32(9)
            .u64(1 << 40)
            .i64(-3)
            .f64(0.25)
            .str("ä/b")
            .strs(&["x".into(), String::new()])
            .sha(&[5; 32]);
        let mut buf = vec![];
        write_frame(&mut buf, RUN, &e.0).unwrap();
        let mut r = &buf[..];
        let (k, n) = read_head(&mut r).unwrap().unwrap();
        assert_eq!(k, RUN);
        let p = read_payload(&mut r, n).unwrap();
        let mut d = Dec(&p);
        assert_eq!(d.u8().unwrap(), 7);
        assert_eq!(d.u32().unwrap(), 9);
        assert_eq!(d.u64().unwrap(), 1 << 40);
        assert_eq!(d.i64().unwrap(), -3);
        assert_eq!(d.f64().unwrap(), 0.25);
        assert_eq!(d.str().unwrap(), "ä/b");
        assert_eq!(d.strs().unwrap(), vec!["x".to_string(), String::new()]);
        assert_eq!(d.sha().unwrap(), [5; 32]);
        assert_eq!(d.rest(), 0);
        assert!(read_head(&mut r).unwrap().is_none());
        // truncated header, truncated fields, absurd counts, oversized metadata
        assert!(read_head(&mut &buf[..4]).is_err());
        assert!(Dec(&p[..3]).u32().is_err());
        assert!(Dec(&[0xff; 8]).bytes().is_err());
        assert!(Dec(&[0xff, 0xff, 0xff, 0x7f]).strs().is_err());
        assert!(read_payload(&mut &buf[..], MAX_META + 1).is_err());
    }

    #[test]
    fn hashed_copy() {
        let data = vec![42u8; 200_000];
        let mut out = vec![];
        let d = copy_hashed(&mut &data[..], &mut out, data.len() as u64).unwrap();
        assert_eq!((d, out), (sha256(&data), data.clone()));
        assert!(copy_hashed(&mut &data[..10], &mut vec![], 11).is_err());
    }

    #[test]
    fn bulk_frames() {
        let mut buf = vec![];
        write_bulk_head(&mut buf, BLOB, b"meta", 3).unwrap();
        buf.extend_from_slice(b"xyz");
        write_frame(&mut buf, BYE, b"").unwrap();
        let mut r = &buf[..];
        let (k, n) = read_head(&mut r).unwrap().unwrap();
        assert_eq!((k, n), (BLOB, 4 + 4 + 3));
        let (m, bulk) = read_bulk_meta(&mut r, n).unwrap();
        assert_eq!((m.as_slice(), bulk), (&b"meta"[..], 3));
        skip(&mut r, bulk).unwrap();
        assert_eq!(read_head(&mut r).unwrap().unwrap(), (BYE, 0));
        // metadata longer than the payload, payload shorter than the length prefix
        let mut bad = vec![];
        bad.extend_from_slice(&9u32.to_le_bytes());
        assert!(read_bulk_meta(&mut &bad[..], 8).is_err());
        assert!(read_bulk_meta(&mut &bad[..], 3).is_err());
        assert!(skip(&mut &b"ab"[..], 3).is_err());
    }
}

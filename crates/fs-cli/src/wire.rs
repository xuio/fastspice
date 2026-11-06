//! The multi-machine batch protocol's framing: a frame is a
//! kind byte, a little-endian u64 payload length and the payload. Payload fields are
//! little-endian integers and length-prefixed byte strings ([`Enc`], [`Dec`]). Bulk data (a
//! blob, an output file) is the tail of its frame's payload and is streamed, never held in
//! memory as a whole. Plus a streaming SHA-256 for the content-addressed bundle.

use std::io::{self, Read, Write};

/// Protocol revision (in the handshake; both ends must agree). `fsbatch-2` adds the heartbeat
/// (`PING` / `R_PONG`).
pub const PROTO: &str = "fsbatch-2";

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
/// Heartbeat; the worker answers `R_PONG` (empty payloads).
pub const PING: u8 = 8;
// worker host -> coordinator
pub const R_HELLO: u8 = 101;
pub const R_PROBED: u8 = 102;
pub const R_MISSING: u8 = 103;
pub const R_DONE: u8 = 104;
pub const R_FILE: u8 = 105;
pub const R_FAIL: u8 = 106;
pub const R_PONG: u8 = 107;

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

// ---------------------------------------------------------------------------------------------
// SHA-256 (FIPS 180-4), streaming

const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

/// Streaming SHA-256.
#[derive(Clone)]
pub struct Sha256 {
    h: [u32; 8],
    buf: [u8; 64],
    fill: usize,
    len: u64,
}

impl Default for Sha256 {
    fn default() -> Self {
        Sha256 {
            h: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
                0x5be0cd19,
            ],
            buf: [0; 64],
            fill: 0,
            len: 0,
        }
    }
}

impl Sha256 {
    pub fn update(&mut self, mut data: &[u8]) {
        self.len = self.len.wrapping_add(data.len() as u64);
        while !data.is_empty() {
            let n = (64 - self.fill).min(data.len());
            self.buf[self.fill..self.fill + n].copy_from_slice(&data[..n]);
            self.fill += n;
            data = &data[n..];
            if self.fill == 64 {
                let b = self.buf;
                self.block(&b);
                self.fill = 0;
            }
        }
    }

    fn block(&mut self, chunk: &[u8; 64]) {
        let mut w = [0u32; 64];
        for (i, c) in chunk.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([c[0], c[1], c[2], c[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let mut v = self.h;
        for i in 0..64 {
            let s1 = v[4].rotate_right(6) ^ v[4].rotate_right(11) ^ v[4].rotate_right(25);
            let ch = (v[4] & v[5]) ^ (!v[4] & v[6]);
            let t1 = v[7]
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = v[0].rotate_right(2) ^ v[0].rotate_right(13) ^ v[0].rotate_right(22);
            let maj = (v[0] & v[1]) ^ (v[0] & v[2]) ^ (v[1] & v[2]);
            let t2 = s0.wrapping_add(maj);
            v[7] = v[6];
            v[6] = v[5];
            v[5] = v[4];
            v[4] = v[3].wrapping_add(t1);
            v[3] = v[2];
            v[2] = v[1];
            v[1] = v[0];
            v[0] = t1.wrapping_add(t2);
        }
        for (h, x) in self.h.iter_mut().zip(v) {
            *h = h.wrapping_add(x);
        }
    }

    pub fn finish(mut self) -> [u8; 32] {
        let bits = self.len.wrapping_mul(8);
        self.update(&[0x80]);
        while self.fill != 56 {
            self.update(&[0]);
        }
        self.update(&bits.to_be_bytes());
        let mut out = [0u8; 32];
        for (i, x) in self.h.iter().enumerate() {
            out[4 * i..4 * i + 4].copy_from_slice(&x.to_be_bytes());
        }
        out
    }
}

pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut s = Sha256::default();
    s.update(data);
    s.finish()
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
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
    fn sha256_vectors() {
        assert_eq!(
            hex(&sha256(b"")),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            hex(&sha256(b"abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let long = vec![b'a'; 1000];
        assert_eq!(
            hex(&sha256(&long)),
            "41edece42d63e8d9bf515a9ba6932e1c20cbc9f5a5d134645adb5db1b9737ea3"
        );
        // streaming in odd pieces = one shot (block boundaries 55/56/64)
        let data: Vec<u8> = (0..1000u32).map(|i| (i * 7 + 3) as u8).collect();
        for cut in [1, 55, 56, 63, 64, 65, 999] {
            let mut s = Sha256::default();
            s.update(&data[..cut]);
            s.update(&data[cut..]);
            assert_eq!(s.finish(), sha256(&data), "{cut}");
        }
    }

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

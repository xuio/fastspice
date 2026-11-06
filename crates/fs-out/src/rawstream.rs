//! Streamed `.raw` output (opt-in, `fastspice --raw-stream PATH|-`). fastspice's own
//! format, not an LTspice format: no LTspice tool reads it, and no compatibility is claimed.
//!
//! The file raw ([`crate::raw`]) knows its point count only at the end and patches the fixed
//! `No. Points:` field by seeking back, so it cannot go to a pipe. The stream form never seeks:
//!
//! - **header**: exactly the file raw's header (UTF-16LE, same fields, same flags, same
//!   variables), except `No. Points: stream` ([`STREAM_POINTS`]) in place of the `%12d` count.
//!   A reader of the file form refuses it (the count does not parse; [`crate::raw::read_raw`]
//!   reports `No. Points`), so a stream is never mistaken for a raw of zero or few points;
//! - **data**: the records of the file raw, byte for byte (same layout and value encoding:
//!   f64 axis, f32 values or f64 with `double`/`--raw-double`, complex pairs, D33 NaN bits),
//!   written in chunks of whole records of about 1 MiB, each chunk flushed to the writer;
//! - **trailer** ([`TRAILER_LEN`] bytes): `FSRAWEND`, the point count (u64 LE), the data bytes
//!   (u64 LE), `FSRAWEND`. It is written only after every record went out without an error.
//!
//! A stream is complete exactly when its last [`TRAILER_LEN`] bytes are a trailer whose counts
//! match the data before it. A run that dies (crash, kill, write error, an output error after
//! the header) leaves no trailer. This pre-FSRS-1 form is superseded by FSRS-1;
//! its reader is gone ([`crate::rawstream_read`] reads FSRS-1 and refuses this form loudly).

use std::io::{self, Write};

use crate::raw::{RawHeader, RowsPart, chunk_len, encode_part, rows_layout, utf16};

/// The value of `No. Points:` in a stream header.
pub const STREAM_POINTS: &str = "stream";
/// First and last 8 bytes of the trailer.
pub const END_MAGIC: [u8; 8] = *b"FSRAWEND";
/// Bytes of the trailer: magic, points, data bytes, magic.
pub const TRAILER_LEN: usize = 32;

/// The trailer for `points` records of `data_bytes` bytes in total.
pub fn trailer(points: u64, data_bytes: u64) -> [u8; TRAILER_LEN] {
    let mut t = [0u8; TRAILER_LEN];
    t[..8].copy_from_slice(&END_MAGIC);
    t[8..16].copy_from_slice(&points.to_le_bytes());
    t[16..24].copy_from_slice(&data_bytes.to_le_bytes());
    t[24..].copy_from_slice(&END_MAGIC);
    t
}

/// Write the parts as a stream (header, records in flushed chunks, trailer) to `w`, which may
/// be a pipe: nothing is sought. The records are those of [`crate::raw::write_raw_rows`] for
/// the same arguments. Returns the point count. On an error no trailer is written.
pub fn write_raw_rows_stream<W: Write>(
    w: &mut W,
    h: &RawHeader,
    parts: &[RowsPart<'_>],
) -> io::Result<usize> {
    let (n, rec) = rows_layout(h, parts)?;
    w.write_all(&utf16(&h.text_points(STREAM_POINTS)))?;
    w.flush()?;
    let mut data = 0u64;
    if n > 0 {
        let mut buf = vec![0u8; chunk_len(rec)];
        let mut pos = 0;
        let mut flush = |b: &[u8]| -> io::Result<()> {
            w.write_all(b)?;
            data += b.len() as u64;
            w.flush()
        };
        for p in parts {
            encode_part(h, p, rec, &mut buf, &mut pos, &mut flush)?;
        }
        flush(&buf[..pos])?;
    }
    // safety: the records add up to the layout's count (as the parallel file writer checks)
    if data != (n * rec) as u64 {
        return Err(io::Error::other(
            "raw stream: rows differ from the row counts",
        ));
    }
    w.write_all(&trailer(n as u64, data))?;
    w.flush()?;
    Ok(n)
}

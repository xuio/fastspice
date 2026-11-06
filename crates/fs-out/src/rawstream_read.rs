//! Reader of the raw stream FSRS-1 ("Raw stream FSRS-1"; fastspice's own format, not
//! an LTspice format) and of the plain binary `.raw` file, from any byte source (a file, a FIFO,
//! a pipe; never sought). The writer side is [`crate::rawstream`]; this module only reads.
//!
//! [`RawSource::open`] tells the forms apart by the stream's magic (`FSRSTRM\0`; a file raw
//! starts with its UTF-16 `Title:` line) and parses the header; [`RawSource::next`] then returns
//! the records in order, and for a stepped stream a [`Item::Step`] before each point's rows.
//! Every way a source can end other than a complete run is an error, never a shorter result:
//!
//! - [`ReadError::Truncated`]: the input ended before `END`/`ERRO` (anywhere, also inside a
//!   frame header or payload), or a file raw ended before its `No. Points:` records;
//! - [`ReadError::Bad`]: a format error: HEAD fields that disagree with the header text, a
//!   payload above [`MAX_PAYLOAD`], a second `HEAD`, rows or steps out of order, `END` counts
//!   that differ from what was read, bytes after the terminal frame;
//! - [`ReadError::Unsupported`]: another major version, an unknown frame without the optional
//!   flag, the pre-FSRS-1 trailer form;
//! - [`ReadError::Failed`]: an `ERRO` frame: the run failed (exit code and message); the rows
//!   before it are never a result. A run that fails before its header sends `ERRO` in place of
//!   `HEAD`: [`RawSource::open`] returns that failure.
//!
//! Unknown frames with the optional flag are skipped; trailing payload bytes of a known frame
//! (a later minor version's appended fields) are ignored, as are the reserved fields.
//!
//! Memory: about [`READ_CHUNK`] bytes of buffer plus the largest non-`ROWS` payload read whole
//! (`STEP`/`END`/`ERRO`, at most [`MAX_PAYLOAD`]; a few bytes in practice); `ROWS` payloads
//! are returned record by record, whatever their length.

use std::io::{self, Read};

use crate::raw::{RawHeader, header_field, parse_header, utf16};

/// First 8 bytes of a stream.
pub const MAGIC: [u8; 8] = *b"FSRSTRM\0";
/// The major version this reader reads; any other is refused.
pub const MAJOR: u16 = 1;
/// Bytes of the preamble: magic, major, minor, reserved.
pub const PREAMBLE_LEN: usize = 16;
/// Bytes of a frame header: tag, flags, payload length.
pub const FRAME_HEADER_LEN: usize = 16;
/// A payload longer than this is a format error.
pub const MAX_PAYLOAD: u64 = 256 << 20;
/// Frame flag bit 0: a reader that does not know the tag skips the frame.
pub const FLAG_OPTIONAL: u32 = 1;
pub const TAG_HEAD: [u8; 4] = *b"HEAD";
pub const TAG_STEP: [u8; 4] = *b"STEP";
pub const TAG_ROWS: [u8; 4] = *b"ROWS";
pub const TAG_END: [u8; 4] = *b"END\0";
pub const TAG_ERRO: [u8; 4] = *b"ERRO";
/// The value of `No. Points:` in a stream's header text.
pub const STREAM_POINTS: &str = "stream";
/// A file raw header longer than this (UTF-16 bytes) is refused.
const MAX_FILE_HEADER: usize = 64 << 20;
/// Bytes per read from the source.
pub const READ_CHUNK: usize = 1 << 20;
/// Fixed payload bytes of the known frames.
const HEAD_FIXED: usize = 16;
const STEP_FIXED: usize = 20;
const ROWS_FIXED: usize = 16;
const END_FIXED: usize = 32;
const ERRO_FIXED: usize = 20;

/// Which form a source has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Form {
    /// A `.raw` file: `No. Points:` holds the count.
    File { points: usize },
    /// An FSRS-1 stream of this minor version.
    Stream { minor: u16 },
}

/// One item of a source, in order.
#[derive(Debug, PartialEq)]
pub enum Item<'a> {
    /// A stepped stream's next point starts (0-based index, the `STEP` label).
    Step { index: u64, label: &'a str },
    /// One record, exactly the `.raw` file's bytes for that row.
    Record(&'a [u8]),
}

/// Why a source could not be read to the end of a complete run.
#[derive(Debug)]
pub enum ReadError {
    Io(io::Error),
    Truncated(String),
    Bad(String),
    Unsupported(String),
    /// An `ERRO` frame: the run failed. `note` is non-empty when the frame itself is
    /// inconsistent with what was read (its row count, bytes after it).
    Failed {
        code: i32,
        rows: u64,
        message: String,
        note: String,
    },
}

impl std::fmt::Display for ReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ReadError::Io(e) => write!(f, "read error: {e}"),
            ReadError::Truncated(m) => write!(f, "truncated: {m}"),
            ReadError::Bad(m) => write!(f, "bad raw: {m}"),
            ReadError::Unsupported(m) => write!(f, "unsupported: {m}"),
            ReadError::Failed {
                code,
                rows,
                message,
                note,
            } => {
                write!(
                    f,
                    "run failed (exit code {code}, {rows} rows sent): {message}"
                )?;
                if !note.is_empty() {
                    write!(f, " [{note}]")?;
                }
                Ok(())
            }
        }
    }
}

impl From<io::Error> for ReadError {
    fn from(e: io::Error) -> Self {
        ReadError::Io(e)
    }
}

/// Bytes of one record of a header's layout (0 without variables): f64 axis and f32 values,
/// all f64 with `double`, complex f64 pairs.
pub fn record_len(h: &RawHeader) -> usize {
    let nv = h.vars.len();
    if nv == 0 {
        0
    } else if h.complex {
        16 * nv
    } else if h.double {
        8 * nv
    } else {
        8 + 4 * (nv - 1)
    }
}

/// The values of a real record of header `h` (`out[0]` = the axis), as f64.
pub fn decode_real(h: &RawHeader, rec: &[u8], out: &mut Vec<f64>) {
    out.clear();
    let nv = h.vars.len();
    if nv == 0 {
        return;
    }
    out.push(f64::from_le_bytes(rec[..8].try_into().expect("8 bytes")));
    if h.double {
        out.extend(
            rec[8..8 * nv]
                .chunks_exact(8)
                .map(|c| f64::from_le_bytes(c.try_into().expect("8 bytes"))),
        );
    } else {
        out.extend(
            rec[8..8 + 4 * (nv - 1)]
                .chunks_exact(4)
                .map(|c| f32::from_le_bytes(c.try_into().expect("4 bytes")) as f64),
        );
    }
}

fn u16_at(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i + 1]])
}
fn u32_at(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(b[i..i + 4].try_into().expect("4 bytes"))
}
fn u64_at(b: &[u8], i: usize) -> u64 {
    u64::from_le_bytes(b[i..i + 8].try_into().expect("8 bytes"))
}

/// A read buffer over the source: `buf[at..end]` is read but not consumed; `buf[end..]` is
/// room for the next read (allocated once, not re-zeroed per read).
struct Buf<R: Read> {
    r: R,
    buf: Vec<u8>,
    at: usize,
    end: usize,
    eof: bool,
}

impl<R: Read> Buf<R> {
    fn new(r: R) -> Self {
        Buf {
            r,
            buf: vec![0; READ_CHUNK],
            at: 0,
            end: 0,
            eof: false,
        }
    }
    fn avail(&self) -> usize {
        self.end - self.at
    }
    /// The read, unconsumed bytes.
    fn rest(&self) -> &[u8] {
        &self.buf[self.at..self.end]
    }
    /// Read until at least `n` bytes are buffered or the source ends.
    fn want(&mut self, n: usize) -> io::Result<()> {
        while self.avail() < n && !self.eof {
            if self.buf.len() - self.end < READ_CHUNK && self.at > 0 {
                self.buf.copy_within(self.at..self.end, 0);
                self.end -= self.at;
                self.at = 0;
            }
            if self.buf.len() - self.end < READ_CHUNK {
                let len = (self.end + READ_CHUNK).max(self.at + n);
                self.buf.resize(len, 0);
            }
            let got = loop {
                match self.r.read(&mut self.buf[self.end..]) {
                    Ok(k) => break k,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) => return Err(e),
                }
            };
            self.end += got;
            self.eof = got == 0;
        }
        Ok(())
    }
    /// Consume `n` buffered bytes; their offset in `buf` (valid until the next `want`).
    fn take(&mut self, n: usize) -> usize {
        let a = self.at;
        self.at += n;
        a
    }
    /// Consume `n` bytes, buffered or not; false if the source ended first.
    fn skip(&mut self, mut n: u64) -> io::Result<bool> {
        while n > 0 {
            if self.avail() == 0 {
                self.want(1)?;
                if self.avail() == 0 {
                    return Ok(false);
                }
            }
            let k = (self.avail() as u64).min(n) as usize;
            self.at += k;
            n -= k as u64;
        }
        Ok(true)
    }
    /// The next `n` bytes as a whole, or `Truncated(what)`; their offset.
    fn exact(&mut self, n: usize, what: &str) -> Result<usize, ReadError> {
        self.want(n)?;
        if self.avail() < n {
            return Err(ReadError::Truncated(format!(
                "ends inside {what} ({} of {n} bytes)",
                self.avail()
            )));
        }
        Ok(self.take(n))
    }
}

/// What [`RawSource::advance`] found (offsets into the buffer, so no borrow crosses the loop).
enum Next {
    Record(usize),
    Step(u64),
    End,
}

/// Sequential reader of a raw in file or stream form.
pub struct RawSource<R: Read> {
    b: Buf<R>,
    pub header: RawHeader,
    pub form: Form,
    /// Bytes per record.
    pub rec: usize,
    /// Records returned so far.
    pub records: u64,
    /// `STEP` frames read so far.
    pub steps: u64,
    /// Frames read so far (after the preamble, `HEAD` included).
    pub frames: u64,
    rows_left: u64,
    skip_left: u64,
    label: String,
    done: bool,
}

impl<R: Read> RawSource<R> {
    /// Read the preamble and header of either form.
    pub fn open(r: R) -> Result<Self, ReadError> {
        let mut b = Buf::new(r);
        b.want(MAGIC.len())?;
        let head = b.rest();
        if head.len() >= MAGIC.len() && head[..MAGIC.len()] == MAGIC {
            return Self::open_stream(b);
        }
        if head.is_empty() {
            return Err(ReadError::Truncated("empty input (no header)".into()));
        }
        if head.len() < MAGIC.len() && MAGIC.starts_with(head) {
            return Err(ReadError::Truncated("ends inside the preamble".into()));
        }
        Self::open_file(b)
    }

    fn new(b: Buf<R>, header: RawHeader, form: Form, rec: usize) -> Self {
        RawSource {
            b,
            header,
            form,
            rec,
            records: 0,
            steps: 0,
            frames: 0,
            rows_left: 0,
            skip_left: 0,
            label: String::new(),
            done: false,
        }
    }

    fn open_file(mut b: Buf<R>) -> Result<Self, ReadError> {
        let marker = utf16("Binary:\n");
        let mut scanned = 0usize;
        let end = loop {
            // the marker starts at an even offset (UTF-16 code units)
            let mut p = scanned;
            let mut found = None;
            while p + marker.len() <= b.end {
                if b.buf[p..p + marker.len()] == marker[..] {
                    found = Some(p);
                    break;
                }
                p += 2;
            }
            if let Some(p) = found {
                break p;
            }
            scanned = p;
            if b.eof {
                return Err(ReadError::Truncated("no complete header".into()));
            }
            if b.end > MAX_FILE_HEADER {
                return Err(ReadError::Bad("header too long (not a binary raw?)".into()));
            }
            let n = b.avail() + 1;
            b.want(n)?;
        };
        let text = utf16_text(&b.buf[..end]);
        let header = parse_header(&text).map_err(|e| ReadError::Bad(e.to_string()))?;
        let points = match header_field(&text, "No. Points:") {
            Some(STREAM_POINTS) => {
                return Err(ReadError::Unsupported(
                    "pre-FSRS-1 trailer stream form (No. Points: stream without the FSRS preamble)"
                        .into(),
                ));
            }
            Some(s) => s
                .parse()
                .map_err(|_| ReadError::Bad(format!("No. Points: {s:?}")))?,
            None => return Err(ReadError::Bad("no No. Points".into())),
        };
        let rec = record_len(&header);
        b.at = end + marker.len();
        Ok(Self::new(b, header, Form::File { points }, rec))
    }

    fn open_stream(mut b: Buf<R>) -> Result<Self, ReadError> {
        let p = b.exact(PREAMBLE_LEN, "the preamble")?;
        let (major, minor) = (u16_at(&b.buf, p + 8), u16_at(&b.buf, p + 10));
        if major != MAJOR {
            return Err(ReadError::Unsupported(format!(
                "FSRS major version {major} (this reader reads {MAJOR})"
            )));
        }
        let Some((tag, _, len)) = frame_header(&mut b)? else {
            return Err(ReadError::Truncated("ends before HEAD".into()));
        };
        // a run that fails before its header sends a lone `ERRO`: the failure, no rows
        if tag == TAG_ERRO {
            return Err(erro_frame(&mut b, len, 0));
        }
        if tag != TAG_HEAD {
            return Err(ReadError::Bad(format!(
                "first frame is {}, not HEAD",
                tag_name(&tag)
            )));
        }
        let len = len as usize;
        if len < HEAD_FIXED {
            return Err(ReadError::Bad(format!("HEAD payload of {len} bytes")));
        }
        let o = b.exact(len, "the HEAD frame")?;
        let pl = &b.buf[o..o + len];
        let (nv, reclen, vform, hlen) = (
            u32_at(pl, 0) as usize,
            u32_at(pl, 4) as usize,
            pl[8],
            u32_at(pl, 12) as usize,
        );
        if hlen > len - HEAD_FIXED {
            return Err(ReadError::Bad(format!(
                "HEAD header length {hlen} beyond its payload of {len} bytes"
            )));
        }
        let hb = &pl[HEAD_FIXED..HEAD_FIXED + hlen];
        let marker = utf16("Binary:\n");
        if hlen % 2 != 0 || !hb.ends_with(&marker) {
            return Err(ReadError::Bad(
                "HEAD header text does not end with its UTF-16 Binary: line".into(),
            ));
        }
        let text = utf16_text(&hb[..hlen - marker.len()]);
        let header = parse_header(&text).map_err(|e| ReadError::Bad(e.to_string()))?;
        match header_field(&text, "No. Points:") {
            Some(STREAM_POINTS) => {}
            other => {
                return Err(ReadError::Bad(format!(
                    "HEAD header No. Points: {other:?}, not {STREAM_POINTS:?}"
                )));
            }
        }
        let rec = record_len(&header);
        if nv != header.vars.len() {
            return Err(ReadError::Bad(format!(
                "HEAD says {nv} variables, the header text {}",
                header.vars.len()
            )));
        }
        if reclen != rec {
            return Err(ReadError::Bad(format!(
                "HEAD record length {reclen}, the header's layout {rec}"
            )));
        }
        let want_form = match (header.complex, header.double) {
            (true, _) => 2,
            (false, true) => 1,
            (false, false) => 0,
        };
        if vform != want_form {
            return Err(ReadError::Bad(format!(
                "HEAD value form {vform}, the header's flags {want_form}"
            )));
        }
        let mut s = Self::new(b, header, Form::Stream { minor }, rec);
        s.frames = 1;
        Ok(s)
    }

    /// Bytes read from the source but not consumed yet: while at least
    /// `rec + FRAME_HEADER_LEN` are buffered, the next item needs no read.
    pub fn buffered(&self) -> usize {
        self.b.avail()
    }

    /// The next item; `None` after the end of a complete run. Every other end is an error.
    pub fn next_item(&mut self) -> Result<Option<Item<'_>>, ReadError> {
        Ok(match self.advance()? {
            Next::End => None,
            Next::Record(o) => Some(Item::Record(&self.b.buf[o..o + self.rec])),
            Next::Step(index) => Some(Item::Step {
                index,
                label: &self.label,
            }),
        })
    }

    fn advance(&mut self) -> Result<Next, ReadError> {
        if self.done {
            return Ok(Next::End);
        }
        let rec = self.rec;
        if let Form::File { points } = self.form {
            if self.records == points as u64 || rec == 0 {
                self.b.want(1)?;
                if self.b.avail() > 0 {
                    return Err(ReadError::Bad("data after the last point".into()));
                }
                self.done = true;
                return Ok(Next::End);
            }
            self.b.want(rec)?;
            if self.b.avail() < rec {
                return Err(ReadError::Truncated(format!(
                    "{} of {points} points",
                    self.records
                )));
            }
            self.records += 1;
            return Ok(Next::Record(self.b.take(rec)));
        }
        loop {
            if self.rows_left > 0 {
                self.b.want(rec)?;
                if self.b.avail() < rec {
                    return Err(ReadError::Truncated(format!(
                        "ends inside a ROWS frame after {} rows",
                        self.records
                    )));
                }
                self.rows_left -= 1;
                self.records += 1;
                return Ok(Next::Record(self.b.take(rec)));
            }
            if self.skip_left > 0 {
                if !self.b.skip(self.skip_left)? {
                    return Err(ReadError::Truncated(format!(
                        "ends inside a frame payload after {} rows",
                        self.records
                    )));
                }
                self.skip_left = 0;
            }
            let Some((tag, flags, len)) = frame_header(&mut self.b)? else {
                return Err(ReadError::Truncated(format!(
                    "ends without END or ERRO after {} rows",
                    self.records
                )));
            };
            self.frames += 1;
            match tag {
                TAG_HEAD => return Err(ReadError::Bad("a second HEAD frame".into())),
                TAG_STEP => return self.step(len),
                TAG_ROWS => self.rows(len)?,
                TAG_END => return self.end(len),
                TAG_ERRO => return Err(self.erro(len)),
                _ if flags & FLAG_OPTIONAL != 0 => self.skip_left = len,
                _ => {
                    return Err(ReadError::Unsupported(format!(
                        "unknown mandatory frame {}",
                        tag_name(&tag)
                    )));
                }
            }
        }
    }

    /// A whole known-tag payload of at least `fixed` bytes; its offset.
    fn payload(&mut self, len: u64, fixed: usize, what: &str) -> Result<usize, ReadError> {
        if len < fixed as u64 {
            return Err(ReadError::Bad(format!(
                "{what} payload of {len} bytes (< {fixed})"
            )));
        }
        self.b.exact(len as usize, &format!("a {what} frame"))
    }

    fn step(&mut self, len: u64) -> Result<Next, ReadError> {
        if !self.header.stepped {
            return Err(ReadError::Bad("STEP frame in an unstepped stream".into()));
        }
        let o = self.payload(len, STEP_FIXED, "STEP")?;
        let pl = &self.b.buf[o..o + len as usize];
        let (index, first, llen) = (u64_at(pl, 0), u64_at(pl, 8), u32_at(pl, 16) as usize);
        if index != self.steps {
            return Err(ReadError::Bad(format!(
                "STEP point {index} where point {} is next",
                self.steps
            )));
        }
        if first != self.records {
            return Err(ReadError::Bad(format!(
                "STEP point {index} starts at row {first}, {} rows were read",
                self.records
            )));
        }
        if llen > pl.len() - STEP_FIXED {
            return Err(ReadError::Bad(format!(
                "STEP label of {llen} bytes beyond its payload"
            )));
        }
        let label = std::str::from_utf8(&pl[STEP_FIXED..STEP_FIXED + llen])
            .map_err(|_| ReadError::Bad(format!("STEP point {index}: label is not UTF-8")))?;
        self.label.clear();
        self.label.push_str(label);
        self.steps += 1;
        Ok(Next::Step(index))
    }

    fn rows(&mut self, len: u64) -> Result<(), ReadError> {
        if len < ROWS_FIXED as u64 {
            return Err(ReadError::Bad(format!(
                "ROWS payload of {len} bytes (< {ROWS_FIXED})"
            )));
        }
        let o = self.b.exact(ROWS_FIXED, "a ROWS frame")?;
        let (first, n) = (u64_at(&self.b.buf, o), u32_at(&self.b.buf, o + 8) as u64);
        if first != self.records {
            return Err(ReadError::Bad(format!(
                "ROWS from row {first}, {} rows were read (rows out of order)",
                self.records
            )));
        }
        if n == 0 {
            return Err(ReadError::Bad(format!("empty ROWS frame at row {first}")));
        }
        if self.rec == 0 {
            return Err(ReadError::Bad("ROWS in a stream without variables".into()));
        }
        if self.header.stepped && self.steps == 0 {
            return Err(ReadError::Bad(
                "ROWS before the first STEP of a stepped stream".into(),
            ));
        }
        let body = n * self.rec as u64;
        let room = len - ROWS_FIXED as u64;
        if body > room {
            return Err(ReadError::Bad(format!(
                "ROWS of {n} records ({body} bytes) in a payload of {room} bytes"
            )));
        }
        self.rows_left = n;
        self.skip_left = room - body;
        Ok(())
    }

    fn end(&mut self, len: u64) -> Result<Next, ReadError> {
        let before = self.frames - 1;
        let o = self.payload(len, END_FIXED, "END")?;
        let pl = &self.b.buf[o..o + END_FIXED];
        let (rows, points, bytes, frames) =
            (u64_at(pl, 0), u64_at(pl, 8), u64_at(pl, 16), u64_at(pl, 24));
        let steps = if self.header.stepped { self.steps } else { 0 };
        let got = [
            ("rows", rows, self.records),
            ("points", points, steps),
            ("record bytes", bytes, self.records * self.rec as u64),
            ("frames", frames, before),
        ];
        for (what, said, read) in got {
            if said != read {
                return Err(ReadError::Bad(format!(
                    "END says {said} {what}, the stream had {read}"
                )));
            }
        }
        self.after_terminal("END")?;
        self.done = true;
        Ok(Next::End)
    }

    fn erro(&mut self, len: u64) -> ReadError {
        self.done = true;
        erro_frame(&mut self.b, len, self.records)
    }

    /// Nothing may follow the terminal frame.
    fn after_terminal(&mut self, what: &str) -> Result<(), ReadError> {
        after_terminal(&mut self.b, what)
    }
}

/// Nothing may follow the terminal frame.
fn after_terminal<R: Read>(b: &mut Buf<R>, what: &str) -> Result<(), ReadError> {
    b.want(1)?;
    if b.avail() > 0 {
        return Err(ReadError::Bad(format!("bytes after the {what} frame")));
    }
    Ok(())
}

/// The `ERRO` frame whose header was read (payload `len` bytes) as the run's failure, after
/// `records` rows were read (0 for a lone `ERRO` in place of `HEAD`); a row count that
/// differs or bytes after it go to the failure's note, it stays the failure.
fn erro_frame<R: Read>(b: &mut Buf<R>, len: u64, records: u64) -> ReadError {
    if len < ERRO_FIXED as u64 {
        return ReadError::Bad(format!("ERRO payload of {len} bytes (< {ERRO_FIXED})"));
    }
    let o = match b.exact(len as usize, "a ERRO frame") {
        Ok(o) => o,
        Err(e) => return e,
    };
    let pl = &b.buf[o..o + len as usize];
    let (code, rows, mlen) = (u32_at(pl, 0) as i32, u64_at(pl, 8), u32_at(pl, 16) as usize);
    if mlen > pl.len() - ERRO_FIXED {
        return ReadError::Bad(format!("ERRO message of {mlen} bytes beyond its payload"));
    }
    let message = String::from_utf8_lossy(&pl[ERRO_FIXED..ERRO_FIXED + mlen]).into_owned();
    let mut note = Vec::new();
    if rows != records {
        note.push(format!("ERRO says {rows} rows sent, {records} were read"));
    }
    if let Err(e) = after_terminal(b, "ERRO") {
        note.push(e.to_string());
    }
    ReadError::Failed {
        code,
        rows,
        message,
        note: note.join("; "),
    }
}

/// The next frame header (`None` at a clean end of input between frames).
fn frame_header<R: Read>(b: &mut Buf<R>) -> Result<Option<([u8; 4], u32, u64)>, ReadError> {
    b.want(FRAME_HEADER_LEN)?;
    match b.avail() {
        0 => return Ok(None),
        k if k < FRAME_HEADER_LEN => {
            return Err(ReadError::Truncated(format!(
                "ends inside a frame header ({k} of {FRAME_HEADER_LEN} bytes)"
            )));
        }
        _ => {}
    }
    let o = b.take(FRAME_HEADER_LEN);
    let h = &b.buf[o..o + FRAME_HEADER_LEN];
    let tag: [u8; 4] = h[..4].try_into().expect("4 bytes");
    let (flags, len) = (u32_at(h, 4), u64_at(h, 8));
    if len > MAX_PAYLOAD {
        return Err(ReadError::Bad(format!(
            "{} frame payload of {len} bytes (> {MAX_PAYLOAD})",
            tag_name(&tag)
        )));
    }
    Ok(Some((tag, flags, len)))
}

fn tag_name(t: &[u8; 4]) -> String {
    t.iter()
        .map(|&c| {
            if c.is_ascii_graphic() {
                (c as char).to_string()
            } else {
                format!("\\x{c:02x}")
            }
        })
        .collect()
}

fn utf16_text(b: &[u8]) -> String {
    let hw: Vec<u16> = b
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    String::from_utf16_lossy(&hw)
}

#[cfg(test)]
#[path = "rawstream_read_tests.rs"]
mod tests;

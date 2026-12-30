//! LTspice binary `.raw` files (D17): writer and reader.
//!
//! Format (LTspice 17.2.4, captured in `tests/fixtures/ltspice/meas/*.raw`):
//! - header: UTF-16LE without BOM, `\n` line ends: `Title:`, `Date:`, `Plotname:`, optional
//!   `Output:` (noise), `Flags:`, `No. Variables:`, `No. Points:` (`%12d`), `Offset:` (`%.16e`),
//!   `Command:`, `Variables:` then `\t<i>\t<name>\t<type>` per variable, then `Binary:\n`;
//! - real data, per point: the axis as f64 followed by every other variable as f32 (all f64 with
//!   the `double` flag); complex data: every variable as two f64 (re, im);
//! - `.step` runs are concatenated in one plot with the `stepped` flag (readers split where the
//!   axis restarts); LTspice marks some transient points by negating time (readers use |t|);
//! - with `.tran ... tstart`, LTspice stores `time - tstart` and writes `Offset: tstart`; its
//!   `.meas` uses that relative axis too.

use std::io::{self, Seek, SeekFrom, Write};

use fs_ir::output::RowSink;

use crate::fmt::c_e;
use crate::plot::{AnalysisKind, C64, Column, Plot};
use crate::rows::{Row, RowStore};

/// Header fields of one raw file.
#[derive(Clone, Debug, PartialEq)]
pub struct RawHeader {
    pub title: String,
    pub date: String,
    pub plotname: String,
    /// Extra lines after `Plotname:` (`Output: out` for noise).
    pub extra: Vec<String>,
    pub complex: bool,
    /// All values as f64 (LTspice `numdgt > 6`); otherwise f32 except the axis.
    pub double: bool,
    /// `forward` flag (every swept analysis; not the operating point).
    pub forward: bool,
    /// `log` flag (log-spaced sweeps).
    pub log: bool,
    /// `linear` flag (an explicitly linear sweep: `.ac lin`/`list`, `.dc lin`).
    pub linear: bool,
    /// `reverse` flag (a `.dc` sweep running downwards).
    pub reverse: bool,
    /// `nocompression` flag: always on swept plots (no waveform compression here); on `.op`/`.tf`
    /// exactly when the deck sets `plotwinsize=0`, as LTspice (probe devprobe/of3_opflag).
    pub nocompression: bool,
    pub stepped: bool,
    pub offset: f64,
    pub command: String,
    /// Variable names (LTspice spelling) and types (`time`, `voltage`, `device_current`, ...).
    pub vars: Vec<(String, String)>,
}

impl RawHeader {
    pub fn flags(&self) -> String {
        let mut f = vec![if self.complex { "complex" } else { "real" }];
        // LTspice flags AC data `double` too with `numdgt > 6` (probes devprobe/of3_acflag,
        // of3_sv_ac); complex values are f64 pairs either way
        if self.double {
            f.push("double");
        }
        if self.forward {
            f.push(if self.reverse { "reverse" } else { "forward" });
        }
        if self.log {
            f.push("log");
        }
        if self.linear {
            f.push("linear");
        }
        if self.nocompression {
            f.push("nocompression");
        }
        if self.stepped {
            f.push("stepped");
        }
        f.join(" ")
    }

    /// A header for a plot of the given kind with LTspice's flags for it.
    pub fn for_kind(
        kind: AnalysisKind,
        title: &str,
        date: &str,
        vars: Vec<(String, String)>,
    ) -> Self {
        RawHeader {
            title: title.to_string(),
            date: date.to_string(),
            plotname: kind.plotname().to_string(),
            extra: vec![],
            complex: matches!(kind, AnalysisKind::Ac | AnalysisKind::Hb),
            double: false,
            forward: !matches!(kind, AnalysisKind::Op | AnalysisKind::Tf),
            log: false,
            linear: false,
            reverse: false,
            nocompression: !matches!(kind, AnalysisKind::Op | AnalysisKind::Tf),
            stepped: false,
            offset: 0.0,
            command: format!(
                "fastspice {} (LTspice binary raw format)",
                crate::PRODUCT_VERSION
            ),
            vars,
        }
    }

    fn text(&self, npoints: usize) -> String {
        self.text_points(&format!("{npoints:>12}"))
    }

    /// The header text with `points` as the value of `No. Points:` (after one space): the file
    /// form's `%12d` count ([`RawHeader::text`]) or the stream marker
    /// ([`crate::rawstream::STREAM_POINTS`]).
    pub(crate) fn text_points(&self, points: &str) -> String {
        let mut s = String::new();
        s.push_str(&format!("Title: {}\n", self.title));
        s.push_str(&format!("Date: {}\n", self.date));
        s.push_str(&format!("Plotname: {}\n", self.plotname));
        for e in &self.extra {
            s.push_str(e);
            s.push('\n');
        }
        s.push_str(&format!("Flags: {}\n", self.flags()));
        s.push_str(&format!("No. Variables: {}\n", self.vars.len()));
        s.push_str(&format!("No. Points: {points}\n"));
        s.push_str(&format!("Offset: {:>25}\n", c_e(self.offset, 16)));
        s.push_str(&format!("Command: {}\n", self.command));
        s.push_str("Variables:\n");
        for (i, (n, t)) in self.vars.iter().enumerate() {
            s.push_str(&format!("\t{i}\t{n}\t{t}\n"));
        }
        s.push_str("Binary:\n");
        s
    }
}

/// LTspice variable type for a column name.
/// A device terminal current as LTspice names it (`Id(M1)`, `Ic(Q1)`, `I8(A1)`; lower case
/// here): `i`, one or two letters or digits, `(` (LTspice types them `device_current`, probe
/// devprobe/of3_case_op).
fn is_terminal_current(l: &str) -> bool {
    let Some((kind, _)) = l.split_once('(') else {
        return false;
    };
    let rest = kind.strip_prefix('i').unwrap_or("");
    (1..=2).contains(&rest.len()) && rest.bytes().all(|b| b.is_ascii_alphanumeric())
}

pub fn var_type(name: &str) -> &'static str {
    let l = name.to_ascii_lowercase();
    if l == "time" {
        "time"
    } else if l == "frequency" {
        "frequency"
    } else if l == "gain" {
        // `.noise`; `impedance` with a current-source input (the job layer)
        "gain"
    } else if l == "inoise" {
        // `.noise` input-referred noise of a current-source input (A/sqrt(Hz))
        "current"
    } else if l.starts_with("ix(") {
        "subckt_current"
    } else if l.starts_with("i(") || is_terminal_current(&l) {
        "device_current"
    } else {
        // `S21(v1)`: a network parameter
        l.split_once('(')
            .and_then(|(w, _)| fs_ir::output::net_type(w))
            .unwrap_or("voltage")
    }
}

pub(crate) fn utf16(s: &str) -> Vec<u8> {
    s.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

/// Write a whole raw file from columns (column 0 is the axis unless `axis` is false, as for an
/// operating point, where every variable is a value but the first is still stored as f64).
pub fn write_raw<W: Write>(w: &mut W, h: &RawHeader, cols: &[Column]) -> io::Result<()> {
    if cols.len() != h.vars.len() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "raw: columns and variables differ",
        ));
    }
    let n = cols.first().map_or(0, Column::len);
    if cols.iter().any(|c| c.len() != n) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "raw: columns differ in length",
        ));
    }
    w.write_all(&utf16(&h.text(n)))?;
    let mut buf = Vec::with_capacity(n * cols.len() * 8);
    for k in 0..n {
        for (i, c) in cols.iter().enumerate() {
            match c {
                Column::Complex(v) if h.complex => {
                    buf.extend_from_slice(&le64(v[k].re));
                    buf.extend_from_slice(&le64(v[k].im));
                }
                Column::Real(v) if h.complex => {
                    buf.extend_from_slice(&le64(v[k]));
                    buf.extend_from_slice(&0f64.to_le_bytes());
                }
                Column::Real(v) => push_real(&mut buf, v[k], i == 0 || h.double),
                Column::Complex(_) => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "raw: complex column in a real file",
                    ));
                }
            }
        }
    }
    w.write_all(&buf)
}

/// One analysis run for [`write_raw_rows`]: row-major values and how the scale is written.
#[derive(Clone, Copy, Debug)]
pub struct RowsPart<'a> {
    pub rows: &'a RowStore,
    /// `Some(offset)`: the scale is the first variable, stored as `scale - offset` (no
    /// subtraction when the offset is 0); `None`: no axis variable (operating point).
    pub axis_offset: Option<f64>,
    /// Without an axis: a constant first variable of every point of this part (the `.step`
    /// value of a stepped `.op`/`.tf`). Ignored when `axis_offset` is set.
    pub lead: Option<f64>,
}

impl RowsPart<'_> {
    fn has_first(&self) -> bool {
        self.axis_offset.is_some() || self.lead.is_some()
    }
    fn width(&self) -> usize {
        usize::from(self.has_first()) + self.rows.ncols()
    }
}

/// Bytes per data chunk of [`write_raw_rows`] (one reusable buffer).
const CHUNK_BYTES: usize = 1 << 20;

/// Stream a raw file from row-major parts (`.step` points are concatenated in order), with
/// exactly the bytes [`write_raw`] writes for the same values in columns: per point the first
/// variable (the axis, or the first value of an operating point) as f64, the others as f32
/// (f64 with `double`); complex files store every value as `(v, 0)`. Each part supplies the
/// first `h.vars.len()` values of its points (axis included). Data goes out in fixed-size chunks
/// from one buffer; no column or whole-file copy is made.
/// The checks of [`write_raw_rows`] and the file's layout: the point count of the header and
/// the bytes of one record (0 when there are no points).
pub(crate) fn rows_layout(h: &RawHeader, parts: &[RowsPart<'_>]) -> io::Result<(usize, usize)> {
    let nv = h.vars.len();
    if parts.iter().any(|p| p.width() < nv) || parts.first().is_some_and(|p| p.width() != nv) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "raw: columns and variables differ",
        ));
    }
    // float32 rows can only be written as float32 values (never widened into a double file),
    // and the first variable of a point without an axis is always f64
    if parts
        .iter()
        .any(|p| p.rows.is_f32() && (h.double || h.complex || !p.has_first()))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "raw: float32 rows for double values",
        ));
    }
    if let Some(e) = parts.iter().find_map(|p| p.rows.check().err()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("raw: {e}"),
        ));
    }
    // no variables: no points (as a file of zero columns)
    let n = if nv == 0 {
        0
    } else {
        parts.iter().map(|p| p.rows.len()).sum()
    };
    if n == 0 {
        return Ok((0, 0));
    }
    let rec = if h.complex {
        16 * nv
    } else if h.double {
        8 * nv
    } else {
        8 + 4 * (nv - 1)
    };
    Ok((n, rec))
}

/// [`write_raw_rows`] into a new file with `threads` threads: the parts are encoded and written
/// at their offsets in parallel (every record has the same size, so each part's offset follows
/// from the row counts before it). The same bytes as [`write_raw_rows`]; `threads` <= 1, one
/// part or a platform without positioned writes: [`write_raw_rows`].
pub fn write_raw_rows_file_par(
    f: &std::fs::File,
    h: &RawHeader,
    parts: &[RowsPart<'_>],
    threads: usize,
) -> io::Result<()> {
    #[cfg(unix)]
    if threads > 1 && parts.len() > 1 {
        use std::os::unix::fs::FileExt;
        let (n, rec) = rows_layout(h, parts)?;
        let head = utf16(&h.text(n));
        f.write_all_at(&head, 0)?;
        if n == 0 {
            return Ok(());
        }
        // the parts' start offsets, then contiguous runs of parts of about equal bytes
        let mut offs = Vec::with_capacity(parts.len() + 1);
        let mut at = head.len() as u64;
        for p in parts {
            offs.push(at);
            at += (p.rows.len() * rec) as u64;
        }
        offs.push(at);
        f.set_len(at)?;
        let k = threads.min(parts.len());
        let total = at - offs[0];
        let mut cuts = vec![0usize];
        for t in 1..k {
            let want = offs[0] + total * t as u64 / k as u64;
            let c = offs
                .partition_point(|&o| o < want)
                .clamp(*cuts.last().unwrap(), parts.len());
            cuts.push(c);
        }
        cuts.push(parts.len());
        return std::thread::scope(|sc| {
            let runs: Vec<_> = cuts
                .windows(2)
                .filter(|w| w[0] < w[1])
                .map(|w| {
                    let (a, b) = (w[0], w[1]);
                    let offs = &offs;
                    sc.spawn(move || -> io::Result<()> {
                        let mut buf = vec![0u8; chunk_len(rec)];
                        let mut pos = 0;
                        let mut at = offs[a];
                        let mut flush = |x: &[u8]| {
                            f.write_all_at(x, at)?;
                            at += x.len() as u64;
                            Ok(())
                        };
                        for p in &parts[a..b] {
                            encode_part(h, p, rec, &mut buf, &mut pos, &mut flush)?;
                        }
                        flush(&buf[..pos])?;
                        // safety: the records filled exactly the parts' ranges
                        if at != offs[b] {
                            return Err(io::Error::other("raw: rows differ from the row counts"));
                        }
                        Ok(())
                    })
                })
                .collect();
            runs.into_iter().try_for_each(|r| {
                r.join()
                    .unwrap_or_else(|_| Err(io::Error::other("raw: a writer thread panicked")))
            })
        });
    }
    let _ = threads;
    let mut w = f;
    write_raw_rows(&mut w, h, parts)
}

pub fn write_raw_rows<W: Write>(
    w: &mut W,
    h: &RawHeader,
    parts: &[RowsPart<'_>],
) -> io::Result<()> {
    let (n, rec) = rows_layout(h, parts)?;
    w.write_all(&utf16(&h.text(n)))?;
    if n == 0 {
        return Ok(());
    }
    let mut buf = vec![0u8; chunk_len(rec)];
    let mut pos = 0;
    let mut flush = |b: &[u8]| w.write_all(b);
    for p in parts {
        encode_part(h, p, rec, &mut buf, &mut pos, &mut flush)?;
    }
    flush(&buf[..pos])
}

/// The rows buffer of [`encode_part`]: whole records of about [`CHUNK_BYTES`].
pub(crate) fn chunk_len(rec: usize) -> usize {
    (CHUNK_BYTES / rec).max(1) * rec
}

/// One part's records into `buf` (from `pos`), `flush`ing the filled buffer whenever the next
/// record does not fit; the caller flushes the rest. Every record is `rec` bytes.
pub(crate) fn encode_part(
    h: &RawHeader,
    p: &RowsPart<'_>,
    rec: usize,
    buf: &mut [u8],
    pos: &mut usize,
    flush: &mut dyn FnMut(&[u8]) -> io::Result<()>,
) -> io::Result<()> {
    let nv = h.vars.len();
    let nvals = nv - usize::from(p.has_first());
    // spilled blocks are read back one at a time (rows::RowStore::for_each_row)
    let mut k = 0usize;
    let mut werr: Option<io::Error> = None;
    p.rows
        .for_each_row(|row| {
            if werr.is_some() {
                return;
            }
            let k = {
                k += 1;
                k - 1
            };
            if *pos + rec > buf.len() {
                if let Err(e) = flush(&buf[..*pos]) {
                    werr = Some(e);
                    return;
                }
                *pos = 0;
            }
            let out = &mut buf[*pos..*pos + rec];
            *pos += rec;
            let axis = match p.axis_offset {
                Some(off) => {
                    let t = p.rows.scale()[k];
                    Some(if off != 0.0 { t - off } else { t })
                }
                None => p.lead,
            };
            encode_record(
                h.double,
                h.complex,
                nvals,
                axis,
                row,
                p.rows.is_complex(),
                out,
            );
        })
        .map_err(io::Error::other)?;
    if let Some(e) = werr {
        return Err(e);
    }
    Ok(())
}

/// One record of a raw file: the first variable (`axis`, else the row's first value) as f64,
/// the other `nvals` values as f32 (`double`: f64); `complex` files store every value as
/// `(v, 0)`, complex rows (`complex_rows`, `.ac`) their (re, im) pairs. `out` is exactly one
/// record long. Shared by the file writers and the raw stream ([`crate::fsrs`]), so both write
/// the same bytes for the same row.
#[inline]
pub(crate) fn encode_record(
    double: bool,
    complex: bool,
    nvals: usize,
    axis: Option<f64>,
    row: Row<'_>,
    complex_rows: bool,
    out: &mut [u8],
) {
    let vals = match row {
        Row::F64(v) => v,
        Row::F32(v) => {
            // checked above: an axis, float32 values (the stored `as f32` of the double)
            out[..8].copy_from_slice(&le64(axis.unwrap_or(0.0)));
            for (d, &v) in out[8..].chunks_exact_mut(4).zip(&v[..nvals]) {
                d.copy_from_slice(&le32(v));
            }
            return;
        }
    };
    if complex && complex_rows {
        // `.ac` rows: (re, im) per column, the axis as (f, 0)
        let mut o = 0;
        if let Some(t) = axis {
            out[..8].copy_from_slice(&le64(t));
            out[8..16].copy_from_slice(&0f64.to_le_bytes());
            o = 16;
        }
        for v in &vals[..2 * nvals] {
            out[o..o + 8].copy_from_slice(&le64(*v));
            o += 8;
        }
        return;
    }
    let vals = &vals[..nvals];
    if complex {
        let mut o = 0;
        for v in axis.iter().chain(vals) {
            out[o..o + 8].copy_from_slice(&le64(*v));
            out[o + 8..o + 16].copy_from_slice(&0f64.to_le_bytes());
            o += 16;
        }
        return;
    }
    // the first variable is always f64
    let (first, rest) = match axis {
        Some(t) => (t, vals),
        None => (vals[0], &vals[1..]),
    };
    out[..8].copy_from_slice(&le64(first));
    if double {
        for (d, v) in out[8..].chunks_exact_mut(8).zip(rest) {
            d.copy_from_slice(&le64(*v));
        }
    } else {
        for (d, &v) in out[8..].chunks_exact_mut(4).zip(rest) {
            d.copy_from_slice(&le32(v as f32));
        }
    }
}

/// D33: every NaN goes into a raw file as fs_libm's generated NaN, so a NaN from a
/// hardware operation (0/0: x86 sets the sign bit, ARM does not) has the same bits on every
/// platform; every other value is written bit for bit.
fn le64(v: f64) -> [u8; 8] {
    if v.is_nan() {
        fs_libm::GENERATED_NAN_BITS.to_le_bytes()
    } else {
        v.to_le_bytes()
    }
}

/// The float32 form of [`fs_libm::GENERATED_NAN_BITS`] (sign clear, quiet bit only).
const F32_NAN_BITS: u32 = 0x7fc0_0000;

/// [`le64`] for float32 values.
fn le32(v: f32) -> [u8; 4] {
    if v.is_nan() {
        F32_NAN_BITS.to_le_bytes()
    } else {
        v.to_le_bytes()
    }
}

fn push_real(buf: &mut Vec<u8>, v: f64, wide: bool) {
    if wide {
        buf.extend_from_slice(&le64(v));
    } else {
        buf.extend_from_slice(&le32(v as f32));
    }
}

/// Streaming writer for real data (the core's rows): implements [`RowSink`]. The point count is
/// patched into the fixed-width `No. Points:` field by [`RawSink::finish`]. Each `begin` after
/// the first starts the next `.step` point (header must have `stepped`). Rows get `time -
/// header.offset` as their scale value (pass absolute time).
pub struct RawSink<W: Write + Seek> {
    w: W,
    header: RawHeader,
    started: bool,
    points: usize,
    count_pos: u64,
    buf: Vec<u8>,
    error: Option<io::Error>,
}

impl<W: Write + Seek> RawSink<W> {
    pub fn new(w: W, header: RawHeader) -> Self {
        RawSink {
            w,
            header,
            started: false,
            points: 0,
            count_pos: 0,
            buf: Vec::new(),
            error: None,
        }
    }

    fn start(&mut self) -> io::Result<()> {
        let text = self.header.text(0);
        let marker = "No. Points:";
        let at = text.find(marker).expect("points field") + marker.len();
        let pos0 = self.w.stream_position()?;
        self.count_pos = pos0 + 2 * text[..at].encode_utf16().count() as u64;
        self.w.write_all(&utf16(&text))
    }

    fn flush_buf(&mut self) -> io::Result<()> {
        self.w.write_all(&self.buf)?;
        self.buf.clear();
        Ok(())
    }

    /// Flush data and patch the point count. Returns the writer.
    pub fn finish(mut self) -> io::Result<W> {
        if let Some(e) = self.error.take() {
            return Err(e);
        }
        if !self.started {
            self.start()?;
        }
        self.flush_buf()?;
        let end = self.w.stream_position()?;
        self.w.seek(SeekFrom::Start(self.count_pos))?;
        self.w.write_all(&utf16(&format!(" {:>12}", self.points)))?;
        self.w.seek(SeekFrom::Start(end))?;
        self.w.flush()?;
        Ok(self.w)
    }
}

impl<W: Write + Seek> RowSink for RawSink<W> {
    fn begin(&mut self, _analysis: &str, columns: &[String]) {
        if self.started || self.error.is_some() {
            return;
        }
        if self.header.vars.len() != columns.len() + 1 {
            let axis = self
                .header
                .vars
                .first()
                .cloned()
                .unwrap_or(("time".into(), "time".into()));
            self.header.vars = std::iter::once(axis)
                .chain(columns.iter().map(|c| (c.clone(), var_type(c).to_string())))
                .collect();
        }
        if let Err(e) = self.start() {
            self.error = Some(e);
        }
        self.started = true;
    }
    fn row(&mut self, scale: f64, values: &[f64]) {
        if self.error.is_some() {
            return;
        }
        self.buf
            .extend_from_slice(&le64(scale - self.header.offset));
        for &v in values {
            push_real(&mut self.buf, v, self.header.double);
        }
        self.points += 1;
        if self.buf.len() > 1 << 20 {
            if let Err(e) = self.flush_buf() {
                self.error = Some(e);
            }
        }
    }
    fn end(&mut self) {}
}

/// A parsed raw file: the header and one plot per `.step` point.
#[derive(Clone, Debug)]
pub struct RawFile {
    pub header: RawHeader,
    pub npoints: usize,
    pub plots: Vec<Plot>,
}

fn field<'a>(header: &'a str, key: &str) -> Option<&'a str> {
    header
        .lines()
        .find_map(|l| l.strip_prefix(key))
        .map(str::trim)
}

fn bad(m: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, m.into())
}

/// Read an LTspice binary raw file (ported from the reference converter); stepped runs come
/// back as one plot per step (split where the axis decreases, or rises for a downward .dc).
pub fn read_raw(data: &[u8]) -> io::Result<RawFile> {
    let marker = utf16("Binary:\n");
    let end = data
        .windows(marker.len())
        .step_by(2)
        .position(|w| w == marker.as_slice())
        .map(|p| p * 2)
        .ok_or_else(|| bad("not a binary LTspice raw file"))?;
    let hw: Vec<u16> = data[..end]
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    let header = String::from_utf16_lossy(&hw);
    let npts: usize = field(&header, "No. Points:")
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| bad("No. Points"))?;
    let h = parse_header(&header)?;
    let (nvars, plotname) = (h.vars.len(), h.plotname.clone());
    let vars = h.vars.clone();
    let body = &data[end + marker.len()..];
    read_body(h, npts, nvars, &plotname, vars, body)
}

/// The text after `key` on the first header line starting with it, trimmed.
pub(crate) fn header_field<'a>(header: &'a str, key: &str) -> Option<&'a str> {
    field(header, key)
}

/// A raw header's fields (everything but `No. Points:`, which the file and the stream forms
/// write differently: [`read_raw`], [`crate::rawstream`]).
pub(crate) fn parse_header(header: &str) -> io::Result<RawHeader> {
    let flags = field(header, "Flags:").unwrap_or("").to_lowercase();
    let nvars: usize = field(header, "No. Variables:")
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| bad("No. Variables"))?;
    let plotname = field(header, "Plotname:").unwrap_or("").to_string();
    let offset = field(header, "Offset:")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0.0);
    let mut vars = Vec::new();
    let mut extra = Vec::new();
    let mut in_vars = false;
    for l in header.lines() {
        if l.starts_with("Variables:") {
            in_vars = true;
            continue;
        }
        if in_vars {
            let parts: Vec<&str> = l.split_whitespace().collect();
            if parts.len() >= 3 && parts[0].parse::<usize>().is_ok() {
                vars.push((parts[1].to_string(), parts[2].to_string()));
            }
        } else if l.starts_with("Output:") || l.starts_with("Output Reference:") {
            extra.push(l.to_string());
        }
    }
    vars.truncate(nvars);
    if vars.len() != nvars {
        return Err(bad("variable list shorter than No. Variables"));
    }
    let has = |f: &str| flags.split_whitespace().any(|x| x == f);
    Ok(RawHeader {
        title: field(header, "Title:").unwrap_or("").to_string(),
        date: field(header, "Date:").unwrap_or("").to_string(),
        plotname,
        extra,
        complex: has("complex"),
        double: has("double"),
        forward: has("forward") || has("reverse"),
        log: has("log"),
        linear: has("linear"),
        reverse: has("reverse"),
        nocompression: has("nocompression"),
        stepped: has("stepped"),
        offset,
        command: field(header, "Command:").unwrap_or("").to_string(),
        vars,
    })
}

/// The data of a raw file: `npts` points of the layout `h` gives.
fn read_body(
    h: RawHeader,
    npts: usize,
    nvars: usize,
    plotname: &str,
    vars: Vec<(String, String)>,
    body: &[u8],
) -> io::Result<RawFile> {
    let f64_at = |o: usize| f64::from_le_bytes(body[o..o + 8].try_into().expect("8 bytes"));
    let f32_at = |o: usize| f32::from_le_bytes(body[o..o + 4].try_into().expect("4 bytes")) as f64;
    let mut cols: Vec<Column>;
    if h.complex {
        let need = npts * nvars * 16;
        if body.len() < need {
            return Err(bad("truncated data"));
        }
        cols = (0..nvars)
            .map(|_| Column::Complex(Vec::with_capacity(npts)))
            .collect();
        for k in 0..npts {
            for (i, c) in cols.iter_mut().enumerate() {
                let o = (k * nvars + i) * 16;
                if let Column::Complex(v) = c {
                    v.push(C64::new(f64_at(o), f64_at(o + 8)));
                }
            }
        }
    } else {
        let rec = if h.double {
            8 * nvars
        } else {
            8 + 4 * nvars.saturating_sub(1)
        };
        if body.len() < npts * rec {
            return Err(bad("truncated data"));
        }
        cols = (0..nvars)
            .map(|_| Column::Real(Vec::with_capacity(npts)))
            .collect();
        for k in 0..npts {
            let base = k * rec;
            for (i, c) in cols.iter_mut().enumerate() {
                let v = if i == 0 {
                    f64_at(base)
                } else if h.double {
                    f64_at(base + 8 * i)
                } else {
                    f32_at(base + 8 + 4 * (i - 1))
                };
                if let Column::Real(col) = c {
                    col.push(v);
                }
            }
        }
    }
    let kind = AnalysisKind::from_plotname(plotname)
        .ok_or_else(|| bad(format!("unknown plot {plotname}")))?;
    let axis = if kind == AnalysisKind::Op {
        None
    } else {
        Some(0)
    };
    let names: Vec<String> = vars.iter().map(|v| v.0.clone()).collect();
    // axis values for splitting (|time| for transients)
    let xs: Vec<f64> = match cols.first() {
        Some(Column::Real(v)) => v
            .iter()
            .map(|&t| {
                if kind == AnalysisKind::Tran {
                    t.abs()
                } else {
                    t
                }
            })
            .collect(),
        Some(Column::Complex(v)) => v.iter().map(|z| z.re).collect(),
        None => vec![],
    };
    let mut starts = vec![0];
    if h.stepped && npts > 1 && axis.is_some() {
        // a .dc sweep may run downwards (`.dc V1 5 1 -1`): its steps restart where the axis
        // rises (W5; LTspice 17.2.4 fixture tests/fixtures/ltspice/meas/dc_rev)
        let down = kind == AnalysisKind::Dc && xs[1] < xs[0];
        let fra = plotname.eq_ignore_ascii_case(crate::fra::PLOTNAME);
        for k in 1..npts {
            // an FRA run's frequencies rise strictly, so an equal one starts the next step
            // too (runs of one frequency each)
            if (!down && xs[k] < xs[k - 1])
                || (down && xs[k] > xs[k - 1])
                || (fra && xs[k] == xs[k - 1])
            {
                starts.push(k);
            }
        }
    }
    starts.push(npts);
    let mut plots = Vec::new();
    for w in starts.windows(2) {
        let (a, b) = (w[0], w[1]);
        let pc: Vec<Column> = cols
            .iter()
            .enumerate()
            .map(|(i, c)| match c {
                Column::Real(v) if i == 0 && kind == AnalysisKind::Tran => {
                    Column::Real(v[a..b].iter().map(|t| t.abs()).collect())
                }
                Column::Real(v) => Column::Real(v[a..b].to_vec()),
                Column::Complex(v) => Column::Complex(v[a..b].to_vec()),
            })
            .collect();
        plots.push(Plot::new(kind, axis, names.clone(), pc).map_err(bad)?);
    }
    Ok(RawFile {
        header: h,
        npoints: npts,
        plots,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// LTspice's variable types (probe devprobe/of3_case_op, of3_order3_op).
    #[test]
    fn terminal_currents_are_device_currents() {
        for n in ["Id(M1)", "Ig(u1:Mq)", "Ic(Q1)", "Ia(T1)", "I8(A1)", "I(R1)"] {
            assert_eq!(var_type(n), "device_current", "{n}");
        }
        assert_eq!(var_type("Ix(u1:A)"), "subckt_current");
        assert_eq!(var_type("V(in)"), "voltage");
    }

    fn hdr(stepped: bool, double: bool) -> RawHeader {
        let mut h = RawHeader::for_kind(
            AnalysisKind::Tran,
            "* test",
            "Thu Oct  8 14:31:51 2026",
            vec![
                ("time".into(), "time".into()),
                ("V(out)".into(), "voltage".into()),
                ("I(R1)".into(), "device_current".into()),
            ],
        );
        h.stepped = stepped;
        h.double = double;
        h
    }

    #[test]
    fn header_text_like_ltspice() {
        let t = hdr(false, false).text(3257);
        assert!(t.contains("Flags: real forward nocompression\n"));
        assert!(t.contains("No. Points:         3257\n"));
        assert!(t.contains("Offset:    0.0000000000000000e+00\n"));
        assert!(t.contains("Variables:\n\t0\ttime\ttime\n\t1\tV(out)\tvoltage\n"));
        let mut h = hdr(true, true);
        h.offset = 5e-4;
        let t = h.text(1);
        assert!(t.contains("Flags: real double forward nocompression stepped\n"));
        assert!(t.contains("Offset:    5.0000000000000001e-04\n"));
        assert!(t.contains("No. Points:            1\n"));
    }

    #[test]
    fn roundtrip_float_and_double() {
        let t = vec![0.0, 1e-6, 2.5e-6, 1e-5];
        let v = vec![0.1, -0.2, 1.0 / 3.0, 7.0];
        let i = vec![1e-3, 2e-3, 3e-3, -4e-3];
        for double in [false, true] {
            let h = hdr(false, double);
            let mut out = Vec::new();
            write_raw(
                &mut out,
                &h,
                &[
                    Column::Real(t.clone()),
                    Column::Real(v.clone()),
                    Column::Real(i.clone()),
                ],
            )
            .unwrap();
            let r = read_raw(&out).unwrap();
            assert_eq!(r.header, h);
            assert_eq!(r.plots.len(), 1);
            let p = &r.plots[0];
            assert_eq!(p.x(), t.as_slice());
            let want: Vec<f64> = if double {
                v.clone()
            } else {
                v.iter().map(|&x| x as f32 as f64).collect()
            };
            assert_eq!(p.column("v(out)"), Some(&Column::Real(want)));
        }
    }

    #[test]
    fn streaming_with_steps_and_offset() {
        let mut h = hdr(true, false);
        h.offset = 1e-3;
        let mut s = RawSink::new(Cursor::new(Vec::new()), h);
        for step in 0..2 {
            s.begin("tran", &["V(out)".into(), "I(R1)".into()]);
            for k in 0..5 {
                let t = 1e-3 + k as f64 * 1e-4;
                s.row(t, &[step as f64 + k as f64, -(k as f64)]);
            }
            s.end();
        }
        let bytes = s.finish().unwrap().into_inner();
        let r = read_raw(&bytes).unwrap();
        assert_eq!(r.npoints, 10);
        assert_eq!(r.plots.len(), 2);
        assert_eq!(r.header.offset, 1e-3);
        assert_eq!(r.plots[1].x()[0], 0.0);
        assert_eq!(
            r.plots[1].column("v(out)"),
            Some(&Column::Real(vec![1.0, 2.0, 3.0, 4.0, 5.0]))
        );
    }

    /// `write_raw_rows` writes exactly `write_raw`'s bytes for the same values in columns.
    #[test]
    fn rows_writer_equals_column_writer() {
        let store = |n: usize, nc: usize, t0: f64, bv: usize| {
            let mut s = RowStore::with_block_values(bv);
            let cols: Vec<String> = (0..nc).map(|i| format!("V(n{i})")).collect();
            s.begin("tran", &cols);
            for k in 0..n {
                let v: Vec<f64> = (0..nc)
                    .map(|c| 1.0 / 3.0 + (k * 7 + c) as f64 * 1.000_000_1e-3)
                    .collect();
                s.row(t0 + k as f64 * 1e-6, &v);
            }
            s
        };
        let vars = |axis: bool, nc: usize| -> Vec<(String, String)> {
            let mut v: Vec<(String, String)> = Vec::new();
            if axis {
                v.push(("time".into(), "time".into()));
            }
            v.extend((0..nc).map(|i| (format!("V(n{i})"), "voltage".to_string())));
            v
        };
        let cols_of = |parts: &[(&RowStore, Option<f64>)]| -> Vec<Column> {
            let nc = parts[0].0.ncols();
            let axis = parts[0].1.is_some();
            let mut out = Vec::new();
            if axis {
                out.push(Column::Real(
                    parts
                        .iter()
                        .flat_map(|(s, o)| {
                            let o = o.unwrap();
                            s.scale()
                                .iter()
                                .map(move |t| if o != 0.0 { t - o } else { *t })
                        })
                        .collect(),
                ));
            }
            for c in 0..nc {
                out.push(Column::Real(
                    parts.iter().flat_map(|(s, _)| s.column(c)).collect(),
                ));
            }
            out
        };
        let a = store(37, 5, 1e-3, 7);
        let b = store(5, 5, 1e-3, 1 << 17);
        let op = store(1, 4, 0.0, 3);
        let none = store(0, 3, 0.0, 3);
        let none5 = store(0, 5, 0.0, 3);
        type Parts<'a> = Vec<(&'a RowStore, Option<f64>)>;
        let cases: Vec<(AnalysisKind, Parts)> = vec![
            (AnalysisKind::Tran, vec![(&a, Some(0.0))]),
            (AnalysisKind::Tran, vec![(&a, Some(1e-3)), (&b, Some(1e-3))]),
            (AnalysisKind::Tran, vec![(&none, Some(0.0))]),
            (AnalysisKind::Op, vec![(&op, None)]),
            (AnalysisKind::Op, vec![(&op, None), (&op, None)]),
            (AnalysisKind::Ac, vec![(&a, Some(0.0))]),
            // stepped runs of unequal parts (the parallel writer's offsets)
            (
                AnalysisKind::Tran,
                vec![
                    (&b, Some(1e-3)),
                    (&a, Some(1e-3)),
                    (&none5, Some(1e-3)),
                    (&a, Some(1e-3)),
                    (&b, Some(1e-3)),
                ],
            ),
            (AnalysisKind::Op, vec![(&op, None); 9]),
        ];
        for (kind, parts) in cases {
            for double in [false, true] {
                let axis = parts[0].1.is_some();
                let mut h = RawHeader::for_kind(kind, "* t", "d", vars(axis, parts[0].0.ncols()));
                h.double = double;
                h.stepped = parts.len() > 1;
                let mut want = Vec::new();
                write_raw(&mut want, &h, &cols_of(&parts)).unwrap();
                let rp: Vec<RowsPart> = parts
                    .iter()
                    .map(|&(rows, axis_offset)| RowsPart {
                        rows,
                        axis_offset,
                        lead: None,
                    })
                    .collect();
                let mut got = Vec::new();
                write_raw_rows(&mut got, &h, &rp).unwrap();
                assert!(
                    want == got,
                    "{kind:?} double {double} parts {}",
                    parts.len()
                );
                // the parallel file writer: the same bytes for every thread count
                for threads in [1, 2, 3, 8] {
                    let path = std::env::temp_dir().join(format!(
                        "fs-out-rawpar-{}-{kind:?}-{double}-{}-{threads}",
                        std::process::id(),
                        parts.len()
                    ));
                    let f = std::fs::File::create(&path).unwrap();
                    write_raw_rows_file_par(&f, &h, &rp, threads).unwrap();
                    drop(f);
                    let par = std::fs::read(&path).unwrap();
                    let _ = std::fs::remove_file(&path);
                    assert!(
                        want == par,
                        "{kind:?} double {double} parts {} threads {threads}",
                        parts.len()
                    );
                }
            }
        }
        // a big file crosses the chunk size
        let big = store(3000, 120, 0.0, 1 << 10);
        let h = RawHeader::for_kind(AnalysisKind::Tran, "* t", "d", vars(true, 120));
        let mut want = Vec::new();
        write_raw(&mut want, &h, &cols_of(&[(&big, Some(0.0))])).unwrap();
        let mut got = Vec::new();
        let rp = [RowsPart {
            rows: &big,
            axis_offset: Some(0.0),
            lead: None,
        }];
        write_raw_rows(&mut got, &h, &rp).unwrap();
        assert!(want.len() > CHUNK_BYTES && want == got);
        // a part narrower than the variables is an error, not a panic
        let narrow = store(3, 2, 0.0, 8);
        let rp = [
            RowsPart {
                rows: &big,
                axis_offset: Some(0.0),
                lead: None,
            },
            RowsPart {
                rows: &narrow,
                axis_offset: Some(0.0),
                lead: None,
            },
        ];
        assert!(write_raw_rows(&mut Vec::new(), &h, &rp).is_err());
        // float32 rows (rounded on entry) write the bytes of the double rows, stepped included;
        // a double or complex file, or an axis-less point, from float32 rows is an error
        let f32_store = |s: &RowStore| {
            let mut f = RowStore::with_block_values(11);
            f.begin("tran", s.columns());
            assert!(f.stream_output(None, true));
            for (k, r) in s.rows().enumerate() {
                f.row(s.scale()[k], &r.to_f64());
            }
            f.end();
            f
        };
        let (fa, fb) = (f32_store(&a), f32_store(&b));
        for (parts, fparts) in [
            (vec![(&a, Some(0.0))], vec![(&fa, Some(0.0))]),
            (
                vec![(&a, Some(1e-3)), (&b, Some(1e-3))],
                vec![(&fa, Some(1e-3)), (&fb, Some(1e-3))],
            ),
        ] {
            let mut h = RawHeader::for_kind(AnalysisKind::Tran, "* t", "d", vars(true, 5));
            h.stepped = parts.len() > 1;
            fn rp<'a>(p: &[(&'a RowStore, Option<f64>)]) -> Vec<RowsPart<'a>> {
                p.iter()
                    .map(|&(rows, axis_offset)| RowsPart {
                        rows,
                        axis_offset,
                        lead: None,
                    })
                    .collect()
            }
            let (mut want, mut got) = (Vec::new(), Vec::new());
            write_raw_rows(&mut want, &h, &rp(&parts)).unwrap();
            write_raw_rows(&mut got, &h, &rp(&fparts)).unwrap();
            assert!(want == got);
            h.double = true;
            assert!(write_raw_rows(&mut Vec::new(), &h, &rp(&fparts)).is_err());
            h.double = false;
            h.complex = true;
            assert!(write_raw_rows(&mut Vec::new(), &h, &rp(&fparts)).is_err());
        }
        let h = RawHeader::for_kind(AnalysisKind::Op, "* t", "d", vars(false, 5));
        let rp = [RowsPart {
            rows: &fa,
            axis_offset: None,
            lead: None,
        }];
        assert!(write_raw_rows(&mut Vec::new(), &h, &rp).is_err());
    }

    #[test]
    fn complex_roundtrip() {
        let mut h = RawHeader::for_kind(
            AnalysisKind::Ac,
            "* ac",
            "d",
            vec![
                ("frequency".into(), "frequency".into()),
                ("V(out)".into(), "voltage".into()),
            ],
        );
        h.log = true;
        assert_eq!(h.flags(), "complex forward log nocompression");
        let f = Column::Complex(vec![C64::real(1.0), C64::real(10.0)]);
        let v = Column::Complex(vec![C64::new(0.5, -0.25), C64::new(-1e-3, 2.0)]);
        let mut out = Vec::new();
        write_raw(&mut out, &h, &[f, v.clone()]).unwrap();
        let r = read_raw(&out).unwrap();
        assert_eq!(r.plots[0].x(), &[1.0, 10.0]);
        assert_eq!(r.plots[0].column("v(out)"), Some(&v));
    }

    /// D33: a NaN of any sign or payload is written as the generated NaN (real f32/f64 and
    /// complex); every other value keeps its bits (-0, infinities, subnormals).
    #[test]
    fn nan_written_canonical_other_bits_kept() {
        let neg_nan = f64::from_bits(0xfff8_0000_0000_0000); // x86's 0/0
        let payload_nan = f64::from_bits(0x7ff0_0000_0000_0001);
        let vals = vec![
            neg_nan,
            payload_nan,
            -0.0,
            f64::INFINITY,
            f64::NEG_INFINITY,
            5e-324,
            1.0,
        ];
        let t: Vec<f64> = (0..vals.len()).map(|k| k as f64).collect();
        let canon = fs_libm::GENERATED_NAN_BITS;
        for double in [false, true] {
            let h = hdr(false, double);
            let mut out = Vec::new();
            let cols = [
                Column::Real(t.clone()),
                Column::Real(vals.clone()),
                Column::Real(vals.clone()),
            ];
            write_raw(&mut out, &h, &cols).unwrap();
            let r = read_raw(&out).unwrap();
            let Some(Column::Real(got)) = r.plots[0].column("v(out)") else {
                panic!("v(out) missing")
            };
            for (&g, &v) in got.iter().zip(&vals) {
                let want = if v.is_nan() {
                    canon
                } else if double {
                    v.to_bits()
                } else {
                    (v as f32 as f64).to_bits()
                };
                assert_eq!(g.to_bits(), want, "{v:?} double={double}");
            }
        }
        assert_eq!(
            le32(f32::from_bits(0xffc0_0000)),
            F32_NAN_BITS.to_le_bytes()
        );
        assert_eq!((f32::from_bits(F32_NAN_BITS) as f64).to_bits(), canon);
        assert_eq!(le32(-0.0), (-0.0f32).to_le_bytes());
        let mut h = RawHeader::for_kind(
            AnalysisKind::Ac,
            "* ac",
            "d",
            vec![
                ("frequency".into(), "frequency".into()),
                ("V(out)".into(), "voltage".into()),
            ],
        );
        h.log = true;
        let f = Column::Complex(vec![C64::real(1.0), C64::real(10.0)]);
        let v = Column::Complex(vec![C64::new(neg_nan, -0.0), C64::new(-1e-3, payload_nan)]);
        let mut out = Vec::new();
        write_raw(&mut out, &h, &[f, v]).unwrap();
        let r = read_raw(&out).unwrap();
        let Some(Column::Complex(got)) = r.plots[0].column("v(out)") else {
            panic!("v(out) missing")
        };
        let bits: Vec<(u64, u64)> = got
            .iter()
            .map(|c| (c.re.to_bits(), c.im.to_bits()))
            .collect();
        assert_eq!(
            bits,
            [(canon, (-0.0f64).to_bits()), ((-1e-3f64).to_bits(), canon)]
        );
    }
}

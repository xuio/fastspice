//! Worker processes for the `.step` points of one deck (`fastspice deck.net --jobs N|auto|max`
//! MT-1 case A).
//!
//! The parent parses the deck and owns the run: [`crate::job::run_batch_with`] schedules the
//! points with `par::ordered` exactly as for threads (index order, the first failing point in
//! index order ends the run, the memory budget), but each of its threads hands its point to a
//! worker process and waits for the point's result. The parent merges the results in point
//! order and writes the `.raw`/`.log` itself, so the outputs are those of `--jobs 1` as long as
//! every point's result is (a point depends only on its circuit; the code caches a
//! worker keeps across its points hit only on full structural equality).
//!
//! A worker (`fastspice <options> --jobs-step-worker deck.net`) reads the deck once, elaborates
//! its first point, answers `fs-step-ready <points>` and then elaborates and simulates the points
//! it is sent, one at a time ([`points::Reader`]), with one set of code caches. Protocol (transport-agnostic: any byte pipe pair, [`Transport`]):
//! - parent -> worker: `pt <i> <threads> <bits of the point's swept values, hex>\n`; `quit\n` (or
//!   the end of its input) ends it. `threads` is the point's MT-1 thread maximum
//!   (`fs_core::set_max_threads`; 0: `FASTSPICE_MT_THREADS` as in a serial run);
//! - before a point also `model <key, hex> <0|1: out of the cache> <bytes, hex>\n` for every fitted model the
//!   parent has and this worker does not (`fs_sparam::stored::Handed`): no worker fits again what the parent
//!   fitted, also with `--model-cache off`. One that is missing or damaged costs a fit, never a result;
//! - worker -> parent: `fs-step-ready <n>\n` once, then per point `fs-pt <i>\n` and the point's
//!   `Result<Point, JobError>` ([`encode_result`]) as blocks: a `u64` length (little-endian, at
//!   most 1 MiB) and that many bytes each, ended by the length 0; the length `u64::MAX` voids the
//!   blocks before it (the result could not be encoded to the end) and a complete frame of the
//!   point follows (an internal error). Worker and parent stream the result (block framing
//!   below), neither holds a second copy of it. Other stdout lines are passed through to the
//!   parent's stdout; stderr is the parent's (as a thread's would be).
//!   A worker that cannot load the deck exits without a message: the parent reports its own
//!   load of the deck once (prestarted workers race the parent's load).
//!
//! Hybrid scheduling: when fewer points are left to start than the run has `--jobs` threads (a
//! deck with few points, the tail of every sweep), a point gets intra-point threads (MT-1:
//! parallel device evaluation) from the threads no other running point holds: `max(1, free /
//! points left)`, so the running points never hold more than `--jobs` threads together. MT-1's
//! gate still lowers it to what the point's device work pays for. Results are the same for every
//! thread count (fs-core mt.rs), so the outputs stay those of `--jobs 1`.
//!
//! Guards: the worker refuses a point whose swept values differ bitwise from its own parse
//! (`internal error`, never a silent wrong point; fires only if the front end were
//! nondeterministic); the parent refuses a worker whose point count differs. A worker that
//! cannot be started makes the point run in-process (the same result); a worker that dies fails
//! its point with an internal error (exit code 70), as a crash of the serial run would end it.

use std::collections::HashSet;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use fs_front::Severity;
use fs_out::AnalysisKind;
use fs_out::post::{AnalysisData, StepOutput};
use fs_out::rows::RowStore;

use crate::engine::{self, Counters, Partial, PartialLog};
use crate::job::{self, Control, DeviceGroup, Failure, Finding, JobError, Opts, Point};
use crate::points;
use fs_sparam::stored::{self, Handed};

/// The hidden flag that makes `fastspice` a point worker of one deck.
pub const STEP_WORKER_FLAG: &str = "--jobs-step-worker";

// ---------------------------------------------------------------------------------------------
// codec

/// Names the engine hands out as `&'static str` (counter names, diagnostic keys and messages,
/// failure labels) come back from the wire as the same text, leaked once per distinct name per
/// process: bounded by the fixed set of names compiled into the engine.
fn intern(s: String) -> &'static str {
    static NAMES: Mutex<Option<HashSet<&'static str>>> = Mutex::new(None);
    let mut g = NAMES.lock().unwrap_or_else(|e| e.into_inner());
    let set = g.get_or_insert_with(HashSet::new);
    if let Some(&k) = set.get(s.as_str()) {
        return k;
    }
    let k: &'static str = Box::leak(s.into_boxed_str());
    set.insert(k);
    k
}

/// Encoder over any byte sink. Write errors are not returned here: the worker's sink
/// ([`BlockWriter`]) keeps the first one and the caller checks it once at the end.
struct Enc<'a>(&'a mut dyn Write);

impl Enc<'_> {
    fn u(&mut self, v: u64) {
        let _ = self.0.write_all(&v.to_le_bytes());
    }
    fn f(&mut self, v: f64) {
        self.u(v.to_bits());
    }
    fn b(&mut self, v: bool) {
        self.u(u64::from(v));
    }
    fn bytes(&mut self, v: &[u8]) {
        self.u(v.len() as u64);
        let _ = self.0.write_all(v);
    }
    fn s(&mut self, v: &str) {
        self.bytes(v.as_bytes());
    }
    fn strs(&mut self, v: &[String]) {
        self.u(v.len() as u64);
        v.iter().for_each(|x| self.s(x));
    }
    fn pairs(&mut self, v: &[(String, String)]) {
        self.u(v.len() as u64);
        for (a, b) in v {
            self.s(a);
            self.s(b);
        }
    }
    fn counters(&mut self, c: &Counters) {
        self.u(c.len() as u64);
        for (k, v) in c {
            self.s(k);
            self.u(*v);
        }
    }
}

/// Decoder over any byte source: the parent reads a worker's blocks as they arrive
/// ([`BlockReader`]), never the whole result at once. A corrupt length cannot make it allocate
/// ahead of the data: strings grow as their bytes arrive, element lists one element at a time.
struct Dec<'a>(&'a mut dyn Read);

type DResult<T> = Result<T, String>;

impl Dec<'_> {
    fn u(&mut self) -> DResult<u64> {
        let mut h = [0u8; 8];
        self.0
            .read_exact(&mut h)
            .map_err(|_| "point result truncated")?;
        Ok(u64::from_le_bytes(h))
    }
    fn n(&mut self) -> DResult<usize> {
        usize::try_from(self.u()?).map_err(|e| e.to_string())
    }
    fn len(&mut self) -> DResult<usize> {
        self.n()
    }
    fn f(&mut self) -> DResult<f64> {
        Ok(f64::from_bits(self.u()?))
    }
    fn b(&mut self) -> DResult<bool> {
        match self.u()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err("point result: bad flag".into()),
        }
    }
    fn bytes(&mut self) -> DResult<Vec<u8>> {
        let n = self.len()?;
        let mut h = Vec::new();
        match (&mut self.0).take(n as u64).read_to_end(&mut h) {
            Ok(k) if k == n => Ok(h),
            _ => Err("point result truncated".into()),
        }
    }
    fn s(&mut self) -> DResult<String> {
        String::from_utf8(self.bytes()?).map_err(|e| e.to_string())
    }
    fn strs(&mut self) -> DResult<Vec<String>> {
        (0..self.len()?).map(|_| self.s()).collect()
    }
    fn pairs(&mut self) -> DResult<Vec<(String, String)>> {
        (0..self.len()?)
            .map(|_| Ok((self.s()?, self.s()?)))
            .collect()
    }
    fn counters(&mut self) -> DResult<Counters> {
        (0..self.len()?)
            .map(|_| Ok((intern(self.s()?), self.u()?)))
            .collect()
    }
}

const KINDS: [AnalysisKind; 7] = [
    AnalysisKind::Tran,
    AnalysisKind::Ac,
    AnalysisKind::Dc,
    AnalysisKind::Op,
    AnalysisKind::Noise,
    AnalysisKind::Tf,
    AnalysisKind::Hb,
];
const SEVERITIES: [Severity; 5] = [
    Severity::Note,
    Severity::Warning,
    Severity::Unsupported,
    Severity::Error,
    Severity::Notice,
];

fn enc_partial(e: &mut Enc<'_>, p: &Partial) {
    e.counters(&p.counters);
    e.f(p.time);
    e.strs(&p.notes);
    e.strs(&p.log.lines);
    e.s(&p.log.fatal);
}

fn dec_partial(d: &mut Dec<'_>) -> DResult<Partial> {
    Ok(Partial {
        counters: d.counters()?,
        time: d.f()?,
        notes: d.strs()?,
        log: Box::new(PartialLog {
            lines: d.strs()?,
            fatal: d.s()?,
        }),
    })
}

/// A point's result as the worker sends it: the run-dependent parts of [`Point`] (the swept
/// values, `.four` cards and `.meas` names come from the receiver's own circuit,
/// [`job::point_base`]). `Err` for a store that cannot be sent (column-major waveforms; the CLI
/// never produces them).
pub fn encode_result(r: &mut Result<Point, JobError>) -> Result<Vec<u8>, String> {
    let mut buf = Vec::new();
    encode_to(r, &mut buf)?;
    Ok(buf)
}

/// [`encode_result`] into the sink `w` as it goes (the worker: [`BlockWriter`], no copy of the
/// whole result). `Err` as for [`encode_result`] (or a rows spill that cannot be read back),
/// possibly after part of the result was written; write errors of `w` are the sink's to keep.
fn encode_to(r: &mut Result<Point, JobError>, w: &mut dyn Write) -> Result<(), String> {
    let mut e = Enc(w);
    match r {
        Ok(p) => {
            e.u(0);
            e.u(p.out.data.len() as u64);
            for a in &mut p.out.data {
                let kind = KINDS.iter().position(|k| *k == a.kind).expect("kind");
                e.u(kind as u64);
                // no rows: a point measured by its worker (`PointPlan`)
                let measured = p.out.post.is_some() && a.rows.is_none();
                if !a.waves.columns.is_empty() || (a.rows.is_none() && !measured) {
                    return Err("point result: column-major waveforms cannot be sent".into());
                }
                e.f(a.tstart);
                e.strs(&a.vsource_nodes);
                e.u(a.breakpoint_rows.len() as u64);
                for &k in &a.breakpoint_rows {
                    e.u(k as u64);
                }
                e.b(a.axis.is_some());
                if let Some((x, y)) = &a.axis {
                    e.s(x);
                    e.s(y);
                }
                e.b(a.axis_log);
                e.b(a.axis_linear);
                e.b(a.reverse);
                e.strs(&a.raw_extra);
                e.pairs(&a.var_types);
                for rows in [&mut a.rows, &mut a.meas_rows] {
                    e.b(rows.is_some());
                    if let Some(rows) = rows {
                        rows.write_wire(e.0).map_err(|x| x.to_string())?;
                    }
                }
            }
            e.strs(&p.out.messages);
            e.f(p.out.defcon_final);
            e.u(p.out.defcon_count);
            e.u(p.out.defcon.len() as u64);
            for &(a, b) in &p.out.defcon {
                e.f(a);
                e.f(b);
            }
            e.u(p.out.sw_jumps.len() as u64);
            for &t in &p.out.sw_jumps {
                e.f(t);
            }
            e.u(p.out.sw_free.len() as u64);
            for (n, a) in &p.out.sw_free {
                e.s(n);
                e.u(u64::from(*a));
            }
            e.u(p.out.sw_flips.len() as u64);
            for f in &p.out.sw_flips {
                f.iter().for_each(|&x| e.f(x));
            }
            e.f(p.out.sw_hj);
            e.u(p.out.sw_capflips);
            e.b(p.out.hb_doubt);
            e.s(&p.out.saved);
            e.u(p.out.files.len() as u64);
            for (name, bytes) in &p.out.files {
                e.s(name);
                e.bytes(bytes);
            }
            e.b(p.out.fra.is_some());
            if let Some(r) = &p.out.fra {
                let v = r.encode();
                e.u(v.len() as u64);
                v.iter().for_each(|&x| e.f(x));
                e.strs(&r.skipped);
            }
            match &p.out.post {
                None => e.u(0),
                Some(Ok(r)) => {
                    e.u(1);
                    let b = crate::pyres::post_bytes(r);
                    e.u(b.len() as u64);
                    let _ = e.0.write_all(&b);
                }
                Some(Err(m)) => {
                    e.u(2);
                    e.s(m);
                }
            }
            e.counters(&p.counters);
            e.s(&p.summary);
            e.strs(&p.warnings);
            e.strs(&p.notes);
            e.u(p.lu_peak.0);
            e.u(p.lu_peak.1);
            e.u(p.device.len() as u64);
            for g in &p.device {
                e.s(g.key);
                e.s(g.message);
                e.u(g.count);
                e.strs(&g.names);
            }
        }
        Err(x) => {
            e.u(1);
            match x {
                JobError::Usage(m) => {
                    e.u(0);
                    e.s(m);
                }
                JobError::Io(m) => {
                    e.u(1);
                    e.s(m);
                }
                JobError::Declined(fs) => {
                    e.u(2);
                    e.u(fs.len() as u64);
                    for f in fs {
                        e.s(&f.key);
                        let sv = SEVERITIES.iter().position(|s| *s == f.severity);
                        e.u(sv.expect("severity") as u64);
                        e.b(f.loc.is_some());
                        if let Some(l) = &f.loc {
                            e.s(l);
                        }
                        e.s(&f.message);
                        e.s(&f.text);
                    }
                }
                JobError::Failed(f) => {
                    e.u(3);
                    e.s(f.label);
                    e.s(&f.message);
                    enc_partial(&mut e, &f.partial);
                }
                JobError::Mismatch(m) => {
                    e.u(4);
                    e.s(m);
                }
                JobError::Unavailable(m) => {
                    e.u(5);
                    e.s(m);
                }
                JobError::Internal(m) => {
                    e.u(6);
                    e.s(m);
                }
                JobError::Timeout(m) => {
                    e.u(7);
                    e.s(m);
                }
                JobError::Cancelled => e.u(8),
            }
        }
    }
    Ok(())
}

/// [`encode_result`]'s inverse; `base` is the receiver's [`job::point_base`] of the point, `spill`
/// its rows spill configuration (`--rows-mem`).
pub fn decode_result(
    bytes: &[u8],
    base: StepOutput,
    spill: Option<(&Path, usize)>,
) -> DResult<Result<Point, JobError>> {
    let mut rd = bytes;
    let r = decode_from(&mut rd, base, spill)?;
    if !rd.is_empty() {
        return Err("point result: trailing bytes".into());
    }
    Ok(r)
}

/// [`decode_result`] from a byte source, as the bytes arrive; reads exactly one result (the
/// caller checks that its source ends there).
fn decode_from(
    rd: &mut dyn Read,
    base: StepOutput,
    spill: Option<(&Path, usize)>,
) -> DResult<Result<Point, JobError>> {
    let mut d = Dec(rd);
    let r = match d.u()? {
        0 => {
            let mut out = base;
            for _ in 0..d.len()? {
                let kind = *KINDS.get(d.n()?).ok_or("point result: bad analysis kind")?;
                let tstart = d.f()?;
                let vsource_nodes = d.strs()?;
                let breakpoint_rows = (0..d.len()?).map(|_| d.n()).collect::<DResult<Vec<_>>>()?;
                let axis = if d.b()? { Some((d.s()?, d.s()?)) } else { None };
                let (axis_log, axis_linear, reverse) = (d.b()?, d.b()?, d.b()?);
                let raw_extra = d.strs()?;
                let var_types = d.pairs()?;
                let mut store = || -> DResult<Option<RowStore>> {
                    Ok(if d.b()? {
                        Some(RowStore::read_wire(d.0, spill).map_err(|e| e.to_string())?)
                    } else {
                        None
                    })
                };
                let (rows, meas_rows) = (store()?, store()?);
                out.data.push(AnalysisData {
                    kind,
                    rows,
                    meas_rows,
                    tstart,
                    vsource_nodes,
                    breakpoint_rows,
                    axis,
                    axis_log,
                    axis_linear,
                    reverse,
                    raw_extra,
                    var_types,
                    ..AnalysisData::default()
                });
            }
            out.messages = d.strs()?;
            out.defcon_final = d.f()?;
            out.defcon_count = d.u()?;
            out.defcon = (0..d.len()?)
                .map(|_| Ok((d.f()?, d.f()?)))
                .collect::<DResult<Vec<_>>>()?;
            out.sw_jumps = (0..d.len()?).map(|_| d.f()).collect::<DResult<Vec<_>>>()?;
            out.sw_free = (0..d.len()?)
                .map(|_| Ok((d.s()?, d.u()? as u32)))
                .collect::<DResult<Vec<_>>>()?;
            out.sw_flips = (0..d.len()?)
                .map(|_| Ok([d.f()?, d.f()?, d.f()?]))
                .collect::<DResult<Vec<_>>>()?;
            out.sw_hj = d.f()?;
            out.sw_capflips = d.u()?;
            out.hb_doubt = d.b()?;
            out.saved = d.s()?;
            out.files = (0..d.len()?)
                .map(|_| Ok((d.s()?, d.bytes()?)))
                .collect::<DResult<Vec<_>>>()?;
            if d.b()? {
                let v = (0..d.len()?).map(|_| d.f()).collect::<DResult<Vec<_>>>()?;
                let r = fs_out::fra::FraRun::decode(&v, d.strs()?);
                out.fra = Some(r.ok_or("point result: bad .fra analysis")?);
            }
            out.post = match d.u()? {
                0 => None,
                1 => {
                    let n = d.len()?;
                    let mut b = Vec::new();
                    let got = (&mut d.0).take(n as u64).read_to_end(&mut b);
                    if !got.is_ok_and(|k| k == n) {
                        return Err("point result truncated".into());
                    }
                    Some(Ok(crate::pyres::post_from(&b).map_err(|e| e.to_string())?))
                }
                2 => Some(Err(d.s()?)),
                _ => return Err("point result: bad measurement tag".into()),
            };
            if out.post.is_none() && out.data.iter().any(|a| a.rows.is_none()) {
                return Err("point result: neither rows nor measurements".into());
            }
            let counters = d.counters()?;
            let summary = d.s()?;
            let warnings = d.strs()?;
            let notes = d.strs()?;
            let lu_peak = (d.u()?, d.u()?);
            let device = (0..d.len()?)
                .map(|_| {
                    Ok(DeviceGroup {
                        key: intern(d.s()?),
                        message: intern(d.s()?),
                        count: d.u()?,
                        names: d.strs()?,
                    })
                })
                .collect::<DResult<Vec<_>>>()?;
            Ok(Point {
                out,
                counters,
                summary,
                warnings,
                notes,
                lu_peak,
                device,
                // pool workers never run points that start from each other (`Chain`)
                end: None,
                unsolved: false,
                // library callers have no step processes
                ahead: Vec::new(),
                state: None,
                period: None,
            })
        }
        1 => Err(match d.u()? {
            0 => JobError::Usage(d.s()?),
            1 => JobError::Io(d.s()?),
            2 => JobError::Declined(
                (0..d.len()?)
                    .map(|_| {
                        Ok(Finding {
                            key: d.s()?,
                            severity: *SEVERITIES.get(d.n()?).ok_or("bad severity")?,
                            loc: if d.b()? { Some(d.s()?) } else { None },
                            message: d.s()?,
                            text: d.s()?,
                        })
                    })
                    .collect::<DResult<Vec<_>>>()?,
            ),
            3 => JobError::Failed(Failure {
                label: intern(d.s()?),
                message: d.s()?,
                partial: Box::new(dec_partial(&mut d)?),
                notices: Vec::new(),
            }),
            4 => JobError::Mismatch(d.s()?),
            5 => JobError::Unavailable(d.s()?),
            6 => JobError::Internal(d.s()?),
            7 => JobError::Timeout(d.s()?),
            8 => JobError::Cancelled,
            _ => return Err("point result: bad error kind".into()),
        }),
        _ => return Err("point result: bad tag".into()),
    };
    Ok(r)
}

// ---------------------------------------------------------------------------------------------
// block framing
//
// A point's result is streamed, never held twice: the worker encodes it straight into blocks of
// at most BLOCK bytes, the parent decodes the blocks as they arrive. Before, the worker encoded
// the whole result into one buffer beside its rows and the parent read the whole buffer before
// decoding it, so a large point (a noise point: tens of MB) cost twice its size on both sides.

/// The largest block a worker sends (and the parent accepts).
const BLOCK: usize = 1 << 20;
/// Block-length word: the point's result is complete.
const END: u64 = 0;
/// Block-length word: the blocks of this result so far are void (it could not be encoded to
/// the end); a complete frame of the same point follows.
const ABORT: u64 = u64::MAX;
/// Blocks a worker's reader thread holds ahead of the decoder (bounds the parent's buffer).
const AHEAD: usize = 2;

/// The worker's sink for one point's result: buffers up to [`BLOCK`] bytes and sends them as
/// a block (`u64` length, little-endian, then the bytes). Keeps the first write error; every
/// later write fails.
struct BlockWriter<'a> {
    w: &'a mut dyn Write,
    buf: Vec<u8>,
    sent: u64,
    err: Option<std::io::Error>,
}

impl<'a> BlockWriter<'a> {
    fn new(w: &'a mut dyn Write) -> Self {
        BlockWriter {
            w,
            buf: Vec::with_capacity(BLOCK),
            sent: 0,
            err: None,
        }
    }

    fn put(&mut self, b: &[u8]) {
        if self.err.is_none()
            && let Err(e) = self.w.write_all(b)
        {
            self.err = Some(e);
        }
    }

    fn emit(&mut self) {
        if self.buf.is_empty() {
            return;
        }
        let buf = std::mem::take(&mut self.buf);
        self.put(&(buf.len() as u64).to_le_bytes());
        self.put(&buf);
        self.sent += buf.len() as u64;
        self.buf = buf;
        self.buf.clear();
    }

    /// Sends the last block and the end word; the result's size in bytes.
    fn finish(mut self) -> std::io::Result<u64> {
        self.emit();
        self.put(&END.to_le_bytes());
        self.err.map_or(Ok(self.sent), Err)
    }

    /// Voids the blocks sent so far.
    fn abort(mut self) -> std::io::Result<()> {
        self.buf.clear();
        self.put(&ABORT.to_le_bytes());
        self.err.map_or(Ok(()), Err)
    }
}

impl Write for BlockWriter<'_> {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        if let Some(e) = &self.err {
            return Err(std::io::Error::new(e.kind(), e.to_string()));
        }
        let k = b.len().min(BLOCK - self.buf.len());
        self.buf.extend_from_slice(&b[..k]);
        if self.buf.len() == BLOCK {
            self.emit();
        }
        Ok(k)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Sends point `i`'s result `r` as `fs-pt <i>\n` and blocks. A result that cannot be encoded
/// to the end is voided ([`ABORT`]) and sent again as an internal error. `Err`: `out` can no
/// longer be written (the parent is gone); `Ok`: the size of the result sent.
fn send_result(
    out: &mut dyn Write,
    i: usize,
    r: &mut Result<Point, JobError>,
) -> std::io::Result<u64> {
    writeln!(out, "fs-pt {i}")?;
    let mut bw = BlockWriter::new(out);
    let n = match encode_to(r, &mut bw) {
        Ok(()) => bw.finish()?,
        Err(m) => {
            if let Some(e) = bw.err.take() {
                return Err(e);
            }
            bw.abort()?;
            return send_result(out, i, &mut Err(JobError::Internal(m)));
        }
    };
    out.flush()?;
    Ok(n)
}

/// Forwards one point's blocks (after its `fs-pt` line) from a worker's output to `tx`, ending
/// with [`Msg::Done`] or [`Msg::Abort`]. `Err`: the output broke off or is malformed (the
/// worker's end); `Ok(false)`: nobody receives any more.
fn forward_blocks(r: &mut dyn Read, tx: &mpsc::SyncSender<Msg>) -> Result<bool, String> {
    let cut = |_| "the worker's point result was cut short".to_string();
    loop {
        let mut h = [0u8; 8];
        r.read_exact(&mut h).map_err(cut)?;
        let msg = match u64::from_le_bytes(h) {
            END => Msg::Done,
            ABORT => Msg::Abort,
            n if n > BLOCK as u64 => {
                return Err(format!(
                    "the worker sent a block of {n} bytes (at most {BLOCK})"
                ));
            }
            n => {
                let mut b = vec![0u8; n as usize];
                r.read_exact(&mut b).map_err(cut)?;
                Msg::Block(b)
            }
        };
        let last = matches!(msg, Msg::Done | Msg::Abort);
        if tx.send(msg).is_err() {
            return Ok(false);
        }
        if last {
            return Ok(true);
        }
    }
}

/// Why a [`BlockReader`] stopped before the end of its result.
#[derive(Debug, PartialEq)]
enum Stop {
    /// The worker voided the result (a complete frame of the point follows).
    Abort,
    /// The worker is gone or answered out of protocol.
    Lost(String),
    Cancelled,
}

/// One point's result as a byte source for [`decode_from`]: the blocks a worker's reader thread
/// forwards, read as they arrive. Ends (`Ok(0)`) at the result's end word; any other stop is an
/// error with the reason in `stop`. Polls `cancel` while it waits.
struct BlockReader<'a> {
    rx: &'a mpsc::Receiver<Msg>,
    cancel: Option<&'a AtomicBool>,
    cur: Vec<u8>,
    pos: usize,
    done: bool,
    stop: Option<Stop>,
}

impl<'a> BlockReader<'a> {
    fn new(rx: &'a mpsc::Receiver<Msg>, cancel: Option<&'a AtomicBool>) -> Self {
        BlockReader {
            rx,
            cancel,
            cur: Vec::new(),
            pos: 0,
            done: false,
            stop: None,
        }
    }

    /// After the decoder: true iff the result ended exactly where the decoder stopped.
    fn finish(&mut self) -> bool {
        let mut b = [0u8; 1];
        matches!(self.read(&mut b), Ok(0))
    }
}

impl Read for BlockReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        while self.pos == self.cur.len() {
            if self.done {
                return Ok(0);
            }
            if self.stop.is_some() {
                return Err(std::io::Error::other("point result stopped"));
            }
            match self.rx.recv_timeout(Duration::from_millis(20)) {
                Ok(Msg::Block(b)) => {
                    self.cur = b;
                    self.pos = 0;
                }
                Ok(Msg::Done) => self.done = true,
                Ok(Msg::Abort) => self.stop = Some(Stop::Abort),
                Ok(Msg::End(m)) => self.stop = Some(Stop::Lost(m)),
                Ok(_) => self.stop = Some(Stop::Lost("unexpected answer".into())),
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    self.stop = Some(Stop::Lost("the worker's output ended".into()));
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if self.cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
                        self.stop = Some(Stop::Cancelled);
                    }
                }
            }
        }
        let n = buf.len().min(self.cur.len() - self.pos);
        buf[..n].copy_from_slice(&self.cur[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

/// The request line for point `i` (its swept `values` as bit patterns), run with at most
/// `threads` MT-1 threads (0: the environment's).
fn request(i: usize, threads: usize, values: &[(String, f64)]) -> String {
    let mut s = format!("pt {i} {threads}");
    for (_, v) in values {
        s.push_str(&format!(" {:x}", v.to_bits()));
    }
    s.push('\n');
    s
}

/// A fitted model as a line for a worker.
pub(crate) fn model_line(h: &Handed) -> String {
    let mut s = String::with_capacity(2 * (h.key.len() + h.bytes.len()) + 16);
    let hex = |s: &mut String, b: &[u8]| {
        for x in b {
            for d in [x >> 4, x & 15] {
                s.push(char::from(b"0123456789abcdef"[usize::from(d)]));
            }
        }
    };
    s.push_str("model ");
    hex(&mut s, &h.key);
    s.push_str(if h.cached { " 1 " } else { " 0 " });
    hex(&mut s, &h.bytes);
    s.push('\n');
    s
}

/// The model of a line without its first word.
pub(crate) fn model_from(line: &str) -> Option<Handed> {
    let hex = |t: &str| -> Option<Vec<u8>> {
        let digit = |c: u8| char::from(c).to_digit(16);
        let one = |p: &[u8]| Some((digit(p[0])? * 16 + digit(*p.get(1)?)?) as u8);
        t.as_bytes().chunks(2).map(one).collect()
    };
    let mut it = line.split_ascii_whitespace();
    Some(Handed {
        key: hex(it.next()?)?.try_into().ok()?,
        cached: it.next()? == "1",
        bytes: hex(it.next()?)?.into(),
    })
}

// ---------------------------------------------------------------------------------------------
// worker side

/// A point worker (`--jobs-step-worker deck`): see the module doc. Exit code 0 when its input
/// ended; 70 when the parent went away or a request was malformed.
pub fn worker_main(deck: &Path, o: &Opts) -> i32 {
    let o = job::with_spill_dir(deck, o);
    let mut d = match points::Reader::open(deck, &o) {
        Ok(d) => d,
        // silent: the parent loads the same deck and reports its error once. A worker
        // printing it too would add one copy per worker that got this far before the parent
        // stopped it, a count that depends on timing (`--jobs N` stderr != `--jobs 1`). A worker
        // whose load fails while the parent's succeeded is not started ([`Pool::ready`]: its
        // output ends) and its points run in-process with the same result.
        Err(e) => return e.exit_code(),
    };
    let n = d.len();
    let caches = engine::Caches::default();
    let _jitstats = engine::JitStatsOnDrop(&caches);
    let c0 = std::sync::Arc::clone(d.first());
    let plan = job::OutputPlan::new(&c0, &o)
        .fra(&c0, o.write_raw)
        .only(&c0, (!o.write_raw).then_some(&[]));
    let noise = crate::noisecols::of_steps(&c0, n, |i| d.circuit(i), &o);
    let ctl = Control {
        noise: noise.as_deref(),
        ..Control::default()
    };
    // made for the first point: it takes the names of the last one
    let mut post = None;
    let mut out = std::io::stdout().lock();
    if writeln!(out, "fs-step-ready {n}")
        .and_then(|()| out.flush())
        .is_err()
    {
        return 70;
    }
    let lines = parent_watch();
    for line in lines.iter() {
        let Ok(line) = line else { return 70 };
        if line.trim() == "quit" {
            break;
        }
        if let Some(m) = line.strip_prefix("model ") {
            if let Some(h) = model_from(m) {
                stored::take_over(h);
            }
            continue;
        }
        if !lines.start_point() {
            // the input ended after this request: nobody is left to read its result
            return 70;
        }
        let mut it = line.split_ascii_whitespace();
        let (Some("pt"), Some(Ok(i)), Some(Ok(threads))) = (
            it.next(),
            it.next().map(str::parse::<usize>),
            it.next().map(str::parse::<usize>),
        ) else {
            eprintln!("fastspice: internal error: bad point request {line:?}");
            return 70;
        };
        let mut r = match d.step(i) {
            Some(s) if request(i, threads, &s.values).trim_end() == line.trim_end() => {
                // performance only: a point's result is the same for every thread count
                fs_core::set_max_threads(threads);
                d.circuit(i).and_then(|c| {
                    if post.is_none() {
                        let mut bad = None;
                        let last = || match d.circuit(n - 1) {
                            Ok(c) => job::point_base(&c).env,
                            Err(e) => {
                                bad = Some(e);
                                Default::default()
                            }
                        };
                        let mut plan = job::point_plan(&c0, n, last, &o, false, None);
                        if let Some(p) = &mut plan {
                            p.keep_rows = o.write_raw;
                        }
                        if let Some(e) = bad {
                            return Err(e);
                        }
                        post = Some(plan);
                    }
                    let p = job::simulate_point_as(&c, &o, ctl, plan, &caches, None)?;
                    job::measure_point(post.as_ref().and_then(Option::as_ref), i, p)
                })
            }
            _ => Err(JobError::Internal(format!(
                "point worker: step point {i} differs from the worker's parse of the deck"
            ))),
        };
        let t_enc = Instant::now();
        let Ok(bytes) = send_result(&mut out, i, &mut r) else {
            return 70;
        };
        lines.end_point();
        if crate::engine::phases_on() {
            crate::engine::phase_line(format_args!(
                "fastspice: phases worker step {i}: encode+write {:.6} bytes {bytes} fits {}",
                t_enc.elapsed().as_secs_f64(),
                stored::made(),
            ));
        }
    }
    0
}

/// A worker's request lines, read by a thread of their own so that the end of the input is seen
/// while a point runs. The parent never closes a worker's input while a point of it is in flight
/// (it sends `quit` to idle workers and kills busy ones), so an end of input during a point means
/// the parent is gone (killed by a timeout, a job-queue cancel, a signal): the point's result has no
/// reader, and the worker ends at once ([`ParentWatch::orphaned`]) instead of finishing a point
/// that may run for minutes. Without this, a killed parent left its workers running and holding
/// the parent's stderr open, so whoever read that stderr (xtask e2e) waited for them.
/// Portable (any OS, no signals or unsafe code): it only needs the input pipe.
pub struct ParentWatch {
    rx: mpsc::Receiver<std::io::Result<String>>,
    state: Arc<Mutex<WatchState>>,
}

#[derive(Default)]
struct WatchState {
    busy: bool,
    ended: bool,
}

/// The process's own input under [`ParentWatch`]; an orphaned worker exits with code 70.
pub(crate) fn parent_watch() -> ParentWatch {
    ParentWatch::new(std::io::stdin(), || std::process::exit(70))
}

impl ParentWatch {
    /// Reads `input` line by line on a thread; `orphaned` runs on that thread when the input ends
    /// (without `quit`) while a point is in flight.
    pub fn new<R: Read + Send + 'static>(
        input: R,
        orphaned: impl FnOnce() + Send + 'static,
    ) -> ParentWatch {
        let (tx, rx) = mpsc::channel();
        let state = Arc::new(Mutex::new(WatchState::default()));
        let st = Arc::clone(&state);
        std::thread::spawn(move || {
            for line in BufReader::new(input).lines() {
                let stop = match &line {
                    Ok(l) => l.trim() == "quit",
                    Err(_) => true,
                };
                if tx.send(line).is_err() || stop {
                    return;
                }
            }
            let mut s = st.lock().unwrap_or_else(|e| e.into_inner());
            s.ended = true;
            if s.busy {
                orphaned();
            }
        });
        ParentWatch { rx, state }
    }

    /// The request lines (ends with the input).
    pub fn iter(&self) -> mpsc::Iter<'_, std::io::Result<String>> {
        self.rx.iter()
    }

    /// A point starts; false when the input has already ended (the request is orphaned).
    pub fn start_point(&self) -> bool {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        s.busy = !s.ended;
        s.busy
    }

    /// The point's result was written.
    pub fn end_point(&self) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).busy = false;
    }
}

// ---------------------------------------------------------------------------------------------
// parent side

/// The deck file itself has a `.step` card (a line starting with `.step`, any case): the parent
/// then starts its point workers while it loads the deck ([`Pool::prestart`]). A hint only: a
/// `.step` in an included file is not seen (the workers start after the load), and a wrong
/// guess costs worker start-ups, never a result.
pub fn deck_has_step(deck: &Path) -> bool {
    std::fs::read(deck).is_ok_and(|b| {
        b.split(|&c| c == b'\n').any(|l| {
            let mut l = l.trim_ascii_start();
            // a directive on a schematic: `TEXT X Y Left 2 !.step ...`
            if l.starts_with(b"TEXT ") {
                l = l.split(|&c| c == b'!').nth(1).unwrap_or(l);
            }
            l.len() >= 5 && l[..5].eq_ignore_ascii_case(b".step")
        })
    })
}

/// One worker's byte pipes and how to stop it. A transport (local processes here; a remote
/// shell later) only has to provide these.
pub struct Conn {
    pub to: Box<dyn Write + Send>,
    pub from: Box<dyn Read + Send>,
    /// Stop the worker now (cancel); idempotent.
    pub kill: Box<dyn FnMut() + Send>,
    /// Wait for the worker's end after its input was closed (reaps a process).
    pub wait: Box<dyn FnMut() + Send>,
}

/// Starts point workers of one deck.
pub trait Transport: Sync + std::fmt::Debug {
    fn start(&self) -> std::io::Result<Conn>;
}

/// Worker processes of this executable on this machine.
#[derive(Debug)]
pub struct Local {
    pub exe: PathBuf,
    /// The run's options (no decks, no `--jobs*`).
    pub args: Vec<String>,
    /// What kind of worker ([`STEP_WORKER_FLAG`], `study::RUN_WORKER_FLAG`).
    pub flag: &'static str,
    pub deck: PathBuf,
}

impl Transport for Local {
    fn start(&self) -> std::io::Result<Conn> {
        let mut child = Command::new(&self.exe)
            .args(&self.args)
            .arg(self.flag)
            .arg(&self.deck)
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
                let _ = w.lock().unwrap_or_else(|e| e.into_inner()).wait();
            }),
        })
    }
}

enum Msg {
    Ready(usize),
    /// `fs-pt <i>`: point `i`'s result follows as blocks.
    Begin(usize),
    Block(Vec<u8>),
    Done,
    Abort,
    End(String),
}

struct Worker {
    to: Box<dyn Write + Send>,
    rx: mpsc::Receiver<Msg>,
    kill: Box<dyn FnMut() + Send>,
    wait: Box<dyn FnMut() + Send>,
    /// When it was spawned.
    spawned: Instant,
    /// It answered `fs-step-ready` with the run's point count.
    ready: bool,
    /// So many of the parent's models it has.
    models: usize,
}

/// Reads a worker's output: frames to the channel, stray lines to stdout.
fn reader(from: Box<dyn Read + Send>, tx: mpsc::SyncSender<Msg>) {
    let mut r = BufReader::new(from);
    let mut line = String::new();
    let end = loop {
        line.clear();
        match r.read_line(&mut line) {
            Ok(0) => break "the worker's output ended".to_string(),
            Err(e) => break format!("reading the worker's output: {e}"),
            Ok(_) => {}
        }
        let mut it = line.split_ascii_whitespace();
        let msg = match (it.next(), it.next(), it.next()) {
            (Some("fs-step-ready"), Some(n), None) => n.parse().ok().map(Msg::Ready),
            (Some("fs-pt"), Some(i), None) => i.parse().ok().map(Msg::Begin),
            _ => None,
        };
        match msg {
            Some(m) => {
                let blocks = matches!(m, Msg::Begin(_));
                if tx.send(m).is_err() {
                    return;
                }
                if blocks {
                    match forward_blocks(&mut r, &tx) {
                        Ok(true) => {}
                        Ok(false) => return,
                        Err(e) => break e,
                    }
                }
            }
            None => {
                let _ = std::io::stdout().lock().write_all(line.as_bytes());
            }
        }
    };
    let _ = tx.send(Msg::End(end));
}

/// The point workers of one run: idle workers are reused (their caches warm), at most one per
/// thread of `par::ordered` is busy at a time. Workers may be started before the parent knows
/// the run's point count ([`Pool::prestart`], while it loads the deck): each one's count is
/// checked when it is first used.
pub struct Pool<'a> {
    tr: &'a dyn Transport,
    /// The run's point count (0: not known yet).
    points: AtomicUsize,
    /// Hybrid scheduling ([`Pool::set_hybrid`]): the threads all running points may hold
    /// together (0: off, every point runs with the environment's MT-1 setting).
    budget: AtomicUsize,
    /// Points handed to workers so far, and the MT-1 threads the running ones hold.
    begun: AtomicUsize,
    held: AtomicUsize,
    idle: Mutex<Vec<Worker>>,
    /// No worker could be started: points run in-process.
    broken: AtomicBool,
    report: Mutex<PoolReport>,
}

/// What a [`Pool`] did (`--jobs-report`): proves the points ran on worker processes and gives
/// the workers' start-up cost (spawn to `fs-step-ready`: process start plus the worker's own
/// load of the deck). Diagnostics only; never changes a result.
#[derive(Debug, Clone, Default)]
pub struct PoolReport {
    /// Workers spawned while the parent loaded the deck ([`Pool::prestart`]).
    pub prestarted: usize,
    /// Workers started (spawned and ready).
    pub started: usize,
    /// Seconds from spawn to ready, per started worker in start order.
    pub start_s: Vec<f64>,
    /// Points whose result came from a worker (also a failed point's).
    pub on_workers: usize,
    /// Points handed back to run in-process (no worker could be started).
    pub in_process: usize,
    /// Workers that could not be started or ended without a result.
    pub lost: usize,
}

impl<'a> Pool<'a> {
    pub fn new(tr: &'a dyn Transport, points: usize) -> Pool<'a> {
        Pool {
            tr,
            points: AtomicUsize::new(points),
            budget: AtomicUsize::new(0),
            begun: AtomicUsize::new(0),
            held: AtomicUsize::new(0),
            idle: Mutex::new(Vec::new()),
            broken: AtomicBool::new(false),
            report: Mutex::new(PoolReport::default()),
        }
    }

    /// A pool with `k` workers spawned now, before the run's point count is known (the parent
    /// loads the deck meanwhile; [`Pool::set_points`] before the first point). Workers that
    /// cannot be spawned are simply not there (the run starts them later or runs in-process).
    pub fn prestart(tr: &'a dyn Transport, k: usize) -> Pool<'a> {
        let p = Pool::new(tr, 0);
        for _ in 0..k {
            match p.spawn() {
                Ok(w) => {
                    p.idle.lock().unwrap_or_else(|e| e.into_inner()).push(w);
                    p.note(|r| r.prestarted += 1);
                }
                Err(_) => break,
            }
        }
        p
    }

    /// The run's point count (after [`Pool::prestart`]).
    pub fn set_points(&self, n: usize) {
        self.points.store(n, Ordering::SeqCst);
    }

    /// Hybrid scheduling on: the running points hold at most `threads` threads together
    /// (the run's `--jobs` threads); a point started when fewer points are left than free
    /// threads gets several (module doc). Performance only.
    pub fn set_hybrid(&self, threads: usize) {
        self.budget.store(threads, Ordering::SeqCst);
    }

    /// The MT-1 threads of the point starting now (0: hybrid off); [`Pool::release`] gives
    /// them back when the point ends.
    fn claim(&self) -> usize {
        let budget = self.budget.load(Ordering::SeqCst);
        if budget == 0 {
            return 0;
        }
        let points = self.points.load(Ordering::SeqCst);
        let left = points
            .saturating_sub(self.begun.fetch_add(1, Ordering::SeqCst))
            .max(1);
        let mut k = 1;
        let _ = self
            .held
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |held| {
                k = (budget.saturating_sub(held) / left).max(1);
                Some(held + k)
            });
        k
    }

    fn release(&self, k: usize) {
        if k > 0 {
            self.held.fetch_sub(k, Ordering::SeqCst);
        }
    }

    /// What the pool did so far.
    pub fn report(&self) -> PoolReport {
        self.report
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn note(&self, f: impl FnOnce(&mut PoolReport)) {
        f(&mut self.report.lock().unwrap_or_else(|e| e.into_inner()));
    }

    fn start(&self) -> Result<Worker, String> {
        let mut w = self.spawn()?;
        self.ready(&mut w)?;
        Ok(w)
    }

    /// Spawns a worker and its reader thread; does not wait for it to be ready.
    fn spawn(&self) -> Result<Worker, String> {
        // one start at a time: a pipe created while another thread spawns a process can leak
        // into that process (pipe and close-on-exec are two calls on some platforms), which
        // would keep a worker's input open after the parent closed it
        static START: Mutex<()> = Mutex::new(());
        let t = Instant::now();
        let c = {
            let _g = START.lock().unwrap_or_else(|e| e.into_inner());
            self.tr.start().map_err(|e| e.to_string())?
        };
        let (tx, rx) = mpsc::sync_channel(AHEAD);
        let from = c.from;
        std::thread::Builder::new()
            .name("fastspice-step-reader".into())
            .spawn(move || reader(from, tx))
            .map_err(|e| e.to_string())?;
        Ok(Worker {
            to: c.to,
            rx,
            kill: c.kill,
            wait: c.wait,
            spawned: t,
            ready: false,
            models: 0,
        })
    }

    /// Waits for a spawned worker's `fs-step-ready`; a worker whose point count differs from
    /// the run's is killed.
    fn ready(&self, w: &mut Worker) -> Result<(), String> {
        let points = self.points.load(Ordering::SeqCst);
        match w.rx.recv() {
            Ok(Msg::Ready(n)) if n == points && points > 0 => {
                let s = w.spawned.elapsed().as_secs_f64();
                w.ready = true;
                self.note(|r| {
                    r.started += 1;
                    r.start_s.push(s);
                });
                Ok(())
            }
            other => {
                self.note(|r| r.lost += 1);
                (w.kill)();
                Err(match other {
                    Ok(Msg::Ready(n)) => {
                        format!("the worker found {n} step point(s), the run {points}")
                    }
                    Ok(Msg::End(m)) => m,
                    _ => "the worker did not start".into(),
                })
            }
        }
    }

    /// Point `i` (swept `values`, output before its run `base`) on a worker. `None`: no worker can be started (the caller runs
    /// the point in-process, with the same result). A worker that fails mid-point fails the
    /// point (internal error); `cancel` kills the worker and gives `Cancelled`.
    pub fn run(
        &self,
        i: usize,
        values: &[(String, f64)],
        base: impl Fn() -> StepOutput,
        cancel: Option<&AtomicBool>,
        spill: Option<(&Path, usize)>,
    ) -> Option<Result<Point, JobError>> {
        if self.broken.load(Ordering::SeqCst) {
            self.note(|r| r.in_process += 1);
            return None;
        }
        let idle = self.idle.lock().unwrap_or_else(|e| e.into_inner()).pop();
        let started = match idle {
            Some(mut w) if !w.ready => self.ready(&mut w).map(|()| w),
            Some(w) => Ok(w),
            None => self.start(),
        };
        let w = match started {
            Ok(w) => w,
            Err(_) => {
                // nothing else can be started either: in-process from here on
                self.broken.store(true, Ordering::SeqCst);
                self.note(|r| r.in_process += 1);
                return None;
            }
        };
        self.note(|r| r.on_workers += 1);
        let threads = self.claim();
        let r = self.run_on(w, i, threads, values, base, cancel, spill);
        self.release(threads);
        r
    }

    /// [`Pool::run`] on the worker `w` with at most `threads` MT-1 threads.
    #[allow(clippy::too_many_arguments)]
    fn run_on(
        &self,
        mut w: Worker,
        i: usize,
        threads: usize,
        values: &[(String, f64)],
        base: impl Fn() -> StepOutput,
        cancel: Option<&AtomicBool>,
        spill: Option<(&Path, usize)>,
    ) -> Option<Result<Point, JobError>> {
        let lost = |m: String| {
            self.note(|r| r.lost += 1);
            Some(Err(JobError::Internal(format!(
                "the worker process of step point {} ended without its result: {m}",
                i + 1
            ))))
        };
        let t_req = Instant::now();
        let models = stored::handed(w.models);
        w.models += models.len();
        let sent = (models.iter()).try_for_each(|h| w.to.write_all(model_line(h).as_bytes()));
        if let Err(e) = sent
            .and_then(|()| w.to.write_all(request(i, threads, values).as_bytes()))
            .and_then(|()| w.to.flush())
        {
            (w.kill)();
            return lost(e.to_string());
        }
        loop {
            match w.rx.recv_timeout(Duration::from_millis(20)) {
                Ok(Msg::Begin(j)) if j == i => {
                    let t_got = Instant::now();
                    let mut rd = BlockReader::new(&w.rx, cancel);
                    let r = decode_from(&mut rd, base(), spill);
                    let r = match r {
                        Ok(r) if rd.finish() => Ok(r),
                        Ok(_) => Err("point result: trailing bytes".to_string()),
                        Err(m) => Err(m),
                    };
                    let stop = rd.stop.take();
                    drop(rd);
                    match (stop, r) {
                        // voided: the same point follows as a complete frame
                        (Some(Stop::Abort), _) => continue,
                        (Some(Stop::Cancelled), _) => {
                            (w.kill)();
                            return Some(Err(JobError::Cancelled));
                        }
                        (Some(Stop::Lost(m)), _) => {
                            (w.kill)();
                            return lost(m);
                        }
                        (None, Ok(r)) => {
                            if crate::engine::phases_on() {
                                crate::engine::phase_line(format_args!(
                                    "fastspice: phases pool step {i}: request-to-result {:.6} \
                                     decode {:.6}",
                                    t_got.duration_since(t_req).as_secs_f64(),
                                    t_got.elapsed().as_secs_f64()
                                ));
                            }
                            self.idle.lock().unwrap_or_else(|e| e.into_inner()).push(w);
                            return Some(r);
                        }
                        (None, Err(m)) => {
                            // a malformed result: where the worker's output stands is unknown,
                            // so the worker is not used again
                            (w.kill)();
                            return Some(Err(JobError::Internal(m)));
                        }
                    }
                }
                Ok(Msg::End(m)) => {
                    (w.kill)();
                    return lost(m);
                }
                Ok(_) => {
                    (w.kill)();
                    return lost("unexpected answer".into());
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    (w.kill)();
                    return lost("the worker's output ended".into());
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
                        (w.kill)();
                        return Some(Err(JobError::Cancelled));
                    }
                }
            }
        }
    }
}

impl Drop for Pool<'_> {
    fn drop(&mut self) {
        let idle = std::mem::take(self.idle.get_mut().unwrap_or_else(|e| e.into_inner()));
        for mut w in idle {
            if !w.ready {
                // never used (the run had fewer points than workers, or ended before its
                // points): it may still be loading the deck
                (w.kill)();
                continue;
            }
            // `quit` ends the worker (also when a leaked pipe end keeps its input open), as
            // does the end of its input
            let _ = w.to.write_all(b"quit\n").and_then(|()| w.to.flush());
            drop(std::mem::replace(&mut w.to, Box::new(std::io::sink())));
            (w.wait)();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fs_ir::output::RowSink;

    /// A worker whose whole output is `self.0` (its input is discarded).
    #[derive(Debug)]
    struct Canned(Vec<u8>);
    impl Transport for Canned {
        fn start(&self) -> std::io::Result<Conn> {
            Ok(Conn {
                to: Box::new(std::io::sink()),
                from: Box::new(std::io::Cursor::new(self.0.clone())),
                kill: Box::new(|| {}),
                wait: Box::new(|| {}),
            })
        }
    }

    /// A point with one transient analysis of `rows` rows and `ncols` columns.
    /// An `.fra` result with every shape the codec has.
    fn fra_run() -> fs_out::fra::FraRun {
        use fs_out::fra::{FraOut, FraRun};
        use fs_spec::fra::Margins;
        let found = |gm| {
            Some(Margins::Found {
                f0db: 9e4,
                pm: 66.2,
                gm,
            })
        };
        let out = |margins, points| FraOut {
            points,
            margins,
            end: 1e-3,
            doubt: vec![(1e3, 0.5)],
        };
        FraRun {
            outs: vec![
                FraOut::default(),
                out(Some(Margins::NoCrossover), vec![]),
                out(found(None), vec![(1e3, (1.0, -2.0), 0.01, None)]),
                out(
                    found(Some((12.7, 3e4))),
                    vec![
                        (1e3, (1.0, -2.0), 0.01, Some((0.5, f64::NAN))),
                        (2e3, (-0.0, 2.0), 0.01, None),
                    ],
                ),
            ],
            skipped: vec!["FRA Instance @1: skipped".into()],
        }
    }

    fn rows_point(rows: usize, ncols: usize) -> Point {
        let mut st = RowStore::new();
        let cols: Vec<String> = (0..ncols).map(|c| format!("V(n{c})")).collect();
        st.begin("tran", &cols);
        for k in 0..rows {
            let v: Vec<f64> = (0..ncols)
                .map(|c| (k * 7 + c) as f64 * 0.25 - 3.0)
                .collect();
            st.push_row(k as f64 * 1e-9, &v);
        }
        st.end();
        Point {
            out: StepOutput {
                data: vec![AnalysisData {
                    kind: AnalysisKind::Tran,
                    rows: Some(st),
                    ..AnalysisData::default()
                }],
                messages: vec!["msg".into()],
                defcon: vec![(1e-9, 2e-9), (5e-9, 5.5e-9)],
                defcon_count: 3,
                defcon_final: 1e-6,
                sw_jumps: vec![3e-9],
                sw_free: vec![("n1".into(), 2)],
                sw_flips: vec![[2e-9, 3e-9, 1e-9]],
                sw_hj: 1e-8,
                sw_capflips: 3,
                hb_doubt: true,
                saved: ".solution\n".into(),
                files: vec![("a.nds".into(), vec![0, 255])],
                fra: Some(fra_run()),
                ..StepOutput::default()
            },
            summary: "summary".into(),
            notes: vec!["note".into()],
            ..Point::default()
        }
    }

    /// The bytes a worker sends for point `i`'s result `r`.
    fn frame(i: usize, mut r: Result<Point, JobError>) -> Vec<u8> {
        let mut out = Vec::new();
        send_result(&mut out, i, &mut r).unwrap();
        out
    }

    /// The block-length words of a frame (after its `fs-pt` line) up to its end or abort word.
    fn block_lens(f: &[u8]) -> Vec<u64> {
        let mut p = f.iter().position(|&b| b == b'\n').unwrap() + 1;
        let mut v = Vec::new();
        loop {
            let n = u64::from_le_bytes(f[p..p + 8].try_into().unwrap());
            v.push(n);
            p += 8;
            if n == END || n == ABORT {
                return v;
            }
            p += n as usize;
        }
    }

    /// Point 0 of a one-point run on a worker that answers `out` after `fs-step-ready 1`.
    fn on_worker(out: &[u8]) -> (Result<Point, JobError>, PoolReport) {
        let mut b = b"fs-step-ready 1\n".to_vec();
        b.extend_from_slice(out);
        let tr = Canned(b);
        let pool = Pool::new(&tr, 1);
        let r = pool
            .run(0, &[], StepOutput::default, None, None)
            .expect("on a worker");
        (r, pool.report())
    }

    fn internal(r: &Result<Point, JobError>) -> &str {
        match r {
            Err(JobError::Internal(m)) => m,
            _ => panic!("not an internal error"),
        }
    }

    /// a result streamed in blocks decodes to the same result, bit for bit (its
    /// encoding is compared): an empty point, a point with no rows, one block, many blocks.
    #[test]
    fn blocks_round_trip() {
        // A point whose rows were freed after its `.fra` analysis
        let mut dropped = rows_point(100_000, 3);
        dropped.out.data[0].rows.as_mut().unwrap().drop_rows();
        // Points measured on the worker, without rows
        let measured = |post| {
            let mut p = rows_point(100_000, 3);
            p.out.data[0].rows = None;
            p.out.post = Some(post);
            p
        };
        let post = fs_out::post::PointPost {
            results: vec![fs_out::meas::MeasResult {
                name: "vmax".into(),
                value: Ok(fs_out::meas::Num::R(0.1 + 0.2)),
                at: Some(1e-3),
                from: None,
                to: Some(-0.0),
                decided: vec![1e-3],
                parts: vec![2.0],
            }],
            notices: vec!["notice".into()],
            fourier: vec!["f".into(), String::new()],
            saved: Some((1e-4, 2e-3)),
        };
        let good = measured(Ok(post.clone()));
        let (back, _) = on_worker(&frame(0, Ok(good.clone())));
        assert_eq!(back.unwrap().out.post, Some(Ok(post)));
        for (p, blocks) in [
            (Point::default(), 1),
            (rows_point(0, 3), 1),
            (rows_point(10, 3), 1),
            (rows_point(100_000, 3), 4),
            (dropped, 1),
            (good, 1),
            (measured(Err("rows".into())), 1),
        ] {
            let want = encode_result(&mut Ok(p.clone())).unwrap();
            let f = frame(0, Ok(p));
            assert!(f.starts_with(b"fs-pt 0\n"));
            let lens = block_lens(&f);
            assert_eq!(lens.len(), blocks + 1, "{lens:?}");
            assert_eq!(*lens.last().unwrap(), END);
            assert!(lens[..blocks - 1].iter().all(|&n| n == BLOCK as u64));
            assert_eq!(lens[..blocks].iter().sum::<u64>(), want.len() as u64);
            let (mut r, rep) = on_worker(&f);
            assert_eq!(encode_result(&mut r).unwrap(), want);
            assert_eq!((rep.on_workers, rep.lost), (1, 0));
        }
        // an error result
        let e = JobError::Timeout("t".into());
        let (r, _) = on_worker(&frame(0, Err(e)));
        assert!(matches!(r, Err(JobError::Timeout(m)) if m == "t"));
    }

    /// A result that cannot be encoded to the end after blocks of it were sent: the blocks are
    /// voided and the point comes back as an internal error (never a partial result).
    #[test]
    fn error_mid_point_voids_the_blocks() {
        let mut p = rows_point(100_000, 3);
        // no rows: cannot be sent
        p.out.data.push(AnalysisData {
            kind: AnalysisKind::Tran,
            ..AnalysisData::default()
        });
        let f = frame(0, Ok(p));
        let lens = block_lens(&f);
        assert!(lens.len() > 2, "blocks were sent before the error");
        assert_eq!(*lens.last().unwrap(), ABORT);
        let (r, rep) = on_worker(&f);
        assert!(internal(&r).contains("cannot be sent"), "{}", internal(&r));
        assert_eq!(rep.lost, 0);
    }

    /// A worker whose output ends mid-point (it died) fails the point; so does a malformed
    /// frame (an oversized block, bytes after the result, a result of another point).
    #[test]
    fn broken_frames_fail_the_point() {
        let f = frame(0, Ok(rows_point(100_000, 3)));
        let line = b"fs-pt 0\n".len();
        for cut in [line, line + 4, line + 8 + 1000, f.len() / 2, f.len() - 1] {
            let (r, rep) = on_worker(&f[..cut]);
            assert!(internal(&r).contains("ended without its result"), "{cut}");
            assert_eq!(rep.lost, 1);
        }
        let mut big = b"fs-pt 0\n".to_vec();
        big.extend_from_slice(&(BLOCK as u64 + 1).to_le_bytes());
        let (r, _) = on_worker(&big);
        assert!(internal(&r).contains("at most"), "{}", internal(&r));
        // one byte too many before the end word
        let mut f = frame(0, Ok(Point::default()));
        let end = f.len() - 8;
        f.splice(end..end, [1, 0, 0, 0, 0, 0, 0, 0, 0]);
        let (r, _) = on_worker(&f);
        assert!(internal(&r).contains("trailing"), "{}", internal(&r));
        let (r, _) = on_worker(&frame(1, Ok(Point::default())));
        assert!(
            internal(&r).contains("unexpected answer"),
            "{}",
            internal(&r)
        );
    }

    #[test]
    fn step_card_hint() {
        let dir = std::env::temp_dir().join(format!("fs-steppool-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("d.net");
        for (text, want) in [
            ("* t\nV1 1 0 1\n  .STEP param r 1 2 1\n.end\n", true),
            ("* t\r\n.step\tparam r list 1 2\r\n.end\r\n", true),
            ("* .step in a comment\nR1 1 0 1\n.end\n", false),
            ("* t\n.inc steps.inc\n.stepx\n.end\n", true),
            ("* t\n.end\n", false),
        ] {
            std::fs::write(&p, text).unwrap();
            assert_eq!(deck_has_step(&p), want, "{text:?}");
        }
        assert!(!deck_has_step(&dir.join("missing.net")));
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Input fed chunk by chunk from a channel; its end (sender dropped) is the end of input.
    struct Feed(mpsc::Receiver<Vec<u8>>, Vec<u8>);
    impl Read for Feed {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.1.is_empty() {
                match self.0.recv() {
                    Ok(b) => self.1 = b,
                    Err(_) => return Ok(0),
                }
            }
            let n = buf.len().min(self.1.len());
            buf[..n].copy_from_slice(&self.1[..n]);
            self.1.drain(..n);
            Ok(n)
        }
    }

    fn watch() -> (mpsc::Sender<Vec<u8>>, ParentWatch, mpsc::Receiver<()>) {
        let (tx, rx) = mpsc::channel();
        let (otx, orx) = mpsc::channel();
        let w = ParentWatch::new(Feed(rx, vec![]), move || {
            let _ = otx.send(());
        });
        (tx, w, orx)
    }

    #[test]
    fn a_model_line_comes_back() {
        let bytes: Vec<u8> = (0..=255).collect();
        let h = Handed {
            key: std::array::from_fn(|k| (7 * k) as u8),
            cached: true,
            bytes: bytes.into(),
        };
        let line = model_line(&h);
        let m = line.strip_prefix("model ").and_then(model_from).unwrap();
        assert!(m.key == h.key && m.cached && m.bytes == h.bytes);
        for bad in [
            "",
            "00",
            "00 1 00",
            &line[6..70],
            &line[6..line.len() - 2],
            &line[7..],
        ] {
            assert!(model_from(bad).is_none(), "{bad}");
        }
    }

    /// The end of input during a point is an orphaned worker; at rest or after `quit` it
    /// is a normal end; a request that arrives just before the end is refused.
    #[test]
    fn parent_watch_sees_the_end_of_input() {
        let t = Duration::from_secs(10);
        // mid-point: orphaned
        let (tx, w, orphan) = watch();
        tx.send(b"pt 0 1 x\n".to_vec()).unwrap();
        let l = w.iter().next().unwrap().unwrap();
        assert_eq!(l, "pt 0 1 x");
        assert!(w.start_point());
        drop(tx);
        assert!(orphan.recv_timeout(t).is_ok());
        // at rest: the lines end, nothing orphaned
        let (tx, w, orphan) = watch();
        tx.send(b"pt 0 1 x\n".to_vec()).unwrap();
        assert!(w.iter().next().is_some());
        assert!(w.start_point());
        w.end_point();
        drop(tx);
        assert!(w.iter().next().is_none());
        assert!(orphan.try_recv().is_err());
        // quit: reading stops, nothing orphaned even if a point were marked busy afterwards
        let (tx, w, orphan) = watch();
        tx.send(b"quit\n".to_vec()).unwrap();
        assert_eq!(w.iter().next().unwrap().unwrap(), "quit");
        drop(tx);
        assert!(w.iter().next().is_none());
        assert!(orphan.try_recv().is_err());
        // a request followed by the end before the point starts: refused
        let (tx, w, orphan) = watch();
        tx.send(b"pt 1 1 y\n".to_vec()).unwrap();
        drop(tx);
        let mut it = w.iter();
        assert!(it.next().is_some());
        assert!(it.next().is_none()); // the reader saw the end
        assert!(!w.start_point());
        assert!(orphan.try_recv().is_err());
    }
}

//! Streaming base-vs-candidate compare of two real raws (`fs-rawcmp`): both sides
//! are read once, front to back, from files, FIFOs or pipes, each in either form (an FSRS-1
//! stream or a `.raw` file, [`fs_out::rawstream_read`]), while the producers still run.
//!
//! **Concurrency and memory.** Each side has its own reader thread that parses its source and
//! hands whole records to the compare in blocks of at most [`BLOCK_BYTES`] under a byte budget
//! of [`LEAD_BLOCKS`] x [`BLOCK_BYTES`] in flight (sent and not yet consumed, the block in the
//! compare's hand included), so both pipes drain at once: neither producer waits on a full
//! pipe because the compare is busy with the other side. The budget counts bytes, not blocks:
//! a slow producer's small partial blocks do not shrink the lead. When one side runs ahead by
//! the lead limit, its thread waits on the budget and stops reading, and its producer waits on
//! the pipe (backpressure) until the compare needs its rows. Memory per side: the lead budget
//! (one oversized record may exceed it alone) plus the reader's buffer; in the
//! compare, one base row, a window of at most three candidate rows (the two that bracket the
//! base time and a held run start) and a few records of the byte-equality check, whatever the
//! length of the runs. Runs are cut at a `STEP` frame or where the time falls back; when both
//! sides are stepped streams their `STEP` labels must agree point by point (else
//! `RUNS_DIFFER`).
//!
//! The statistics are those of the offline A/B comparison script (`coldiff.py` v5), computed
//! online with the same arithmetic in the same order ([`offline_v5`] is a direct whole-array
//! port of it and the arbiter of the tests):
//!
//! - the candidate is linearly interpolated onto the base's time axis, run by run (a run ends
//!   where the time falls back: `.step` points); before a run's first candidate sample the
//!   first value, after its last the last value (`bisect_left` bracketing, `f = 0` on equal
//!   times);
//! - per base column: the largest `|base - cand|` (first maximum), its time and values, the
//!   largest `|base|` (`sc`, floor 1e-300), `rel = max|diff| / sc`;
//! - per side, on its own axis: time-weighted (trapezoid, forward intervals only) mean and
//!   RMS, min and max (`stats`); without a forward interval the plain mean and RMS;
//! - `rms_diff`: the same time-weighted RMS of `base - cand` on the base axis (the brief's
//!   RMS difference, v5's `stats` applied to the difference);
//! - deck fields as v5 prints them: the top 3 columns by `rel`, `STAT` (worst mean/RMS
//!   difference over `sc`), `XV`/`XI` (worst min/max difference of `v(...)` columns / all
//!   other columns: XI is the current-spike extreme), `OP0` (first samples), `END` (last
//!   samples, end times);
//! - `first_diff_t`: the base time of the first record whose bytes differ (the first record
//!   either side has and the other lacks when one is a prefix of the other).
//!
//! Deviations from v5, all loud rather than silent: v5's `FRAC10` (share of points beyond 10 %
//! of `max|base|`) needs `max|base|` before the pass and is not reported; when the run counts
//! differ v5 falls back to interpolating over the whole (non-monotonic) axis, here the verdict
//! is `RUNS_DIFFER` without statistics; complex (AC) raws are `UNSUPPORTED`. v5 reads double
//! raws only; float32 values are widened here exactly as the raw reader does.
//!
//! Verdicts: `SAME` (headers equal but for `Date:`/`Command:`, every record byte-equal, as the
//! reference comparison's `same_raw`), `DIFF` (with the statistics), `TRUNCATED_BASE` /
//! `TRUNCATED_CAND` (a side ended early: no statistics of half a run), `ERROR_BASE` /
//! `ERROR_CAND` (an `ERRO` frame: that run failed; its exit code and message, no statistics),
//! `RUNS_DIFFER`, `BAD_BASE` / `BAD_CAND`, `UNSUPPORTED`. The tool emits statistics, never
//! classes (PHASE/SMALL/... stay outside).

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::io::Read;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex};

use fs_out::raw::RawHeader;
use fs_out::rawstream_read::{FRAME_HEADER_LEN, Form, Item, RawSource, ReadError, decode_real};

#[cfg(test)]
#[path = "rawcmp_tests.rs"]
mod tests;

/// Record bytes per block a reader thread hands to the compare (at least one record).
pub const BLOCK_BYTES: usize = 256 << 10;
/// The per-side lead limit in blocks: a reader thread keeps at most `LEAD_BLOCKS` x
/// [`BLOCK_BYTES`] bytes in flight ahead of the compare.
pub const LEAD_BLOCKS: usize = 16;
const LEAD_BYTES: usize = LEAD_BLOCKS * BLOCK_BYTES;
/// Budget charge of a message without rows (`STEP` labels are charged their length on top),
/// so a stream of row-less frames is bounded too.
const MSG_COST: usize = 64;

/// Guard of the byte-equality check: the most record bytes it holds of the side that is
/// ahead. While the sides are equal the candidate is at most one record (plus a held run
/// start) ahead of the base, and the base runs ahead only over consecutive rows on one time
/// point (a breakpoint: a record or two), so the held bytes stay a few records; this fires
/// only for more than 64 MiB of equal records on one time point, and then the verdict is loud
/// (`UNSUPPORTED`), never a guessed SAME/DIFF. Nothing else holds record bytes.
const EQ_HOLD_BYTES: usize = 64 << 20;
/// Guard of the `STEP` label check: labels of one side not yet matched by the other. The
/// sides reach their points in lockstep (a point's label is read with its first row), so this
/// fires only with more than this many empty points on one side; the verdict is then loud.
const MAX_PENDING_LABELS: usize = 1 << 16;

/// Python's `max(a, b)`: `a` unless `b > a` (NaN never wins over a number already held).
fn pymax(a: f64, b: f64) -> f64 {
    if b > a { b } else { a }
}

/// v5 `stats` accumulated online: time-weighted mean/RMS over forward intervals, min, max.
#[derive(Clone, Debug, Default)]
pub struct Acc {
    n: u64,
    s1: f64,
    s2: f64,
    span: f64,
    sum: f64,
    sumsq: f64,
    min: f64,
    max: f64,
    prev: Option<(f64, f64)>,
}

impl Acc {
    pub fn push(&mut self, t: f64, y: f64) {
        if self.n == 0 {
            (self.min, self.max) = (y, y);
        } else {
            if y < self.min {
                self.min = y;
            }
            if y > self.max {
                self.max = y;
            }
        }
        self.n += 1;
        self.sum += y;
        self.sumsq += y * y;
        if let Some((tp, a)) = self.prev {
            let h = t - tp;
            // v5: `if h <= 0: continue` (a NaN step is not skipped, as in Python)
            if h.is_nan() || h > 0.0 {
                self.span += h;
                self.s1 += h * (a + y);
                self.s2 += h * (a * a + y * y);
            }
        }
        self.prev = Some((t, y));
    }

    /// (mean, rms, min, max); `None` without samples.
    pub fn get(&self) -> Option<[f64; 4]> {
        if self.n == 0 {
            return None;
        }
        let n = self.n as f64;
        Some(if self.span <= 0.0 {
            [self.sum / n, (self.sumsq / n).sqrt(), self.min, self.max]
        } else {
            [
                self.s1 / (2.0 * self.span),
                (self.s2 / (2.0 * self.span)).sqrt(),
                self.min,
                self.max,
            ]
        })
    }
}

/// One base column's result.
#[derive(Clone, Debug, PartialEq)]
pub struct ColStat {
    pub name: String,
    /// Index of the same name among the candidate's variables (`None`: missing in cand).
    pub cand: Option<usize>,
    /// Largest |base - cand| (first maximum) and where: base index, time, base, cand values.
    pub max_abs_diff: f64,
    pub at: u64,
    pub t: f64,
    pub base_at: f64,
    pub cand_at: f64,
    /// `sc`: largest |base| (floor 1e-300).
    pub max_abs_base: f64,
    /// `max_abs_diff / max_abs_base` (9 for a column missing in cand, as v5).
    pub rel: f64,
    /// Time-weighted RMS of base - cand on the base axis.
    pub rms_diff: f64,
    /// (mean, rms, min, max) of base and cand, each on its own axis.
    pub base: [f64; 4],
    pub cand_stats: [f64; 4],
    /// First and last samples (own axes).
    pub first: (f64, f64),
    pub last: (f64, f64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Same,
    Diff,
    TruncatedBase,
    TruncatedCand,
    ErrorBase,
    ErrorCand,
    RunsDiffer,
    BadBase,
    BadCand,
    Unsupported,
}

impl Verdict {
    pub fn name(self) -> &'static str {
        match self {
            Verdict::Same => "SAME",
            Verdict::Diff => "DIFF",
            Verdict::TruncatedBase => "TRUNCATED_BASE",
            Verdict::TruncatedCand => "TRUNCATED_CAND",
            Verdict::ErrorBase => "ERROR_BASE",
            Verdict::ErrorCand => "ERROR_CAND",
            Verdict::RunsDiffer => "RUNS_DIFFER",
            Verdict::BadBase => "BAD_BASE",
            Verdict::BadCand => "BAD_CAND",
            Verdict::Unsupported => "UNSUPPORTED",
        }
    }
    /// A verdict that compared complete runs (exit code 0 of the tool).
    pub fn compared(self) -> bool {
        matches!(self, Verdict::Same | Verdict::Diff)
    }
}

/// Result of one compare.
#[derive(Clone, Debug)]
pub struct CmpResult {
    pub verdict: Verdict,
    pub detail: String,
    /// Points, variables and runs of base and cand (as far as read).
    pub pts: (u64, u64),
    pub cols: (usize, usize),
    pub runs: (u64, u64),
    pub tend: (f64, f64),
    pub first_diff_t: Option<f64>,
    /// Per base column (not the axis); empty unless the verdict is `DIFF`.
    pub columns: Vec<ColStat>,
}

/// Per base column accumulators.
struct ColAcc {
    cand: Option<usize>,
    best: f64,
    at: u64,
    t: f64,
    b: f64,
    c: f64,
    sc: f64,
    base: Acc,
    diff: Acc,
}

/// Exact byte equality of the two record sequences, fed as each side reads (bounded: while
/// the sides are equal the candidate is at most one record ahead).
#[derive(Default)]
struct Eq {
    differ: bool,
    overflow: bool,
    /// Records of the side that is ahead, not yet compared (bytes, base-axis time for a base
    /// record, own time for a candidate record); at most one of the two is non-empty.
    base: VecDeque<(Vec<u8>, f64)>,
    cand: VecDeque<(Vec<u8>, f64)>,
    held: usize,
    first_diff_t: Option<f64>,
}

impl Eq {
    fn mark(&mut self, t: f64) {
        self.differ = true;
        self.first_diff_t = Some(t);
        self.base.clear();
        self.cand.clear();
    }
    /// A record of one side: compared with the other side's oldest held record, else held.
    fn on(&mut self, is_base: bool, rec: &[u8], t: f64) {
        if self.differ || self.overflow {
            return;
        }
        let (mine, other) = if is_base {
            (&mut self.base, &mut self.cand)
        } else {
            (&mut self.cand, &mut self.base)
        };
        match other.pop_front() {
            Some((o, to)) => {
                self.held -= o.len();
                if o != rec {
                    // the base time of the first differing record
                    self.mark(if is_base { t } else { to });
                }
            }
            None => {
                if self.held + rec.len() > EQ_HOLD_BYTES {
                    self.overflow = true;
                    return;
                }
                self.held += rec.len();
                mine.push_back((rec.to_vec(), t));
            }
        }
    }
    fn on_base(&mut self, rec: &[u8], t: f64) {
        self.on(true, rec, t);
    }
    fn on_cand(&mut self, rec: &[u8], t: f64) {
        self.on(false, rec, t);
    }
    /// At the end of both sides: a record one side has and the other lacks differs.
    fn finish(&mut self) {
        if self.differ || self.overflow {
            return;
        }
        if let Some((_, t)) = self.base.pop_front().or_else(|| self.cand.pop_front()) {
            self.mark(t);
        }
    }
}

/// What a reader thread hands to the compare, in source order.
enum Msg {
    /// The parsed header, the record length, true for the stream form.
    Head(RawHeader, usize, bool),
    Step(String),
    /// Whole records.
    Rows(Vec<u8>),
    End,
    Err(ReadError),
}

impl Msg {
    fn cost(&self) -> usize {
        match self {
            Msg::Rows(b) => b.len().max(1),
            Msg::Step(l) => MSG_COST + l.len(),
            _ => MSG_COST,
        }
    }
}

/// Bytes in flight between one reader thread and the compare, and whether the compare is gone.
#[derive(Default)]
struct Budget {
    state: Mutex<(usize, bool)>,
    cv: Condvar,
}

impl Budget {
    /// Wait until `cost` more bytes fit into [`LEAD_BYTES`] (at once while nothing is in
    /// flight, so one record larger than the budget still passes), then charge them; `false`
    /// once the compare is gone.
    fn acquire(&self, cost: usize) -> bool {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        while !s.1 && s.0 > 0 && s.0 + cost > LEAD_BYTES {
            s = self.cv.wait(s).unwrap_or_else(|e| e.into_inner());
        }
        if s.1 {
            return false;
        }
        s.0 += cost;
        true
    }

    fn release(&self, cost: usize) {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        s.0 = s.0.saturating_sub(cost);
        self.cv.notify_all();
    }

    fn close(&self) {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        s.1 = true;
        self.cv.notify_all();
    }
}

/// The reader thread's end: every message is charged to the budget before it is sent.
struct Tx {
    tx: Sender<Msg>,
    budget: Arc<Budget>,
}

impl Tx {
    /// `false` once the compare is gone.
    fn send(&self, m: Msg) -> bool {
        self.budget.acquire(m.cost()) && self.tx.send(m).is_ok()
    }
}

/// Start the reader thread of one side: it parses the source and sends [`Msg`]s under the
/// side's byte budget (it waits, and stops reading, while [`LEAD_BYTES`] are in flight). It
/// hands over its partial block before it would block on the source, so a slow producer's
/// rows reach the compare without waiting for a full block. The thread ends at the source's
/// end, or at its next send once the compare dropped its [`Feed`].
fn spawn_reader<R: Read + Send + 'static>(r: R, name: &str) -> std::io::Result<Link> {
    let (tx, rx) = channel();
    let budget = Arc::new(Budget::default());
    let tx = Tx {
        tx,
        budget: budget.clone(),
    };
    std::thread::Builder::new()
        .name(format!("fs-rawcmp-{name}"))
        .spawn(move || {
            let mut src = match RawSource::open(r) {
                Ok(s) => s,
                Err(e) => {
                    let _ = tx.send(Msg::Err(e));
                    return;
                }
            };
            let rec = src.rec;
            let stream = matches!(src.form, Form::Stream { .. });
            if !tx.send(Msg::Head(src.header.clone(), rec, stream)) {
                return;
            }
            let cap = BLOCK_BYTES.max(rec);
            let mut block: Vec<u8> = Vec::with_capacity(cap);
            loop {
                if !block.is_empty()
                    && (block.len() + rec > cap || src.buffered() < rec + FRAME_HEADER_LEN)
                {
                    let full = std::mem::replace(&mut block, Vec::with_capacity(cap));
                    if !tx.send(Msg::Rows(full)) {
                        return;
                    }
                }
                let m = match src.next_item() {
                    Ok(Some(Item::Record(r))) => {
                        block.extend_from_slice(r);
                        continue;
                    }
                    Ok(Some(Item::Step { label, .. })) => Msg::Step(label.to_string()),
                    Ok(None) => Msg::End,
                    Err(e) => Msg::Err(e),
                };
                let last = !matches!(m, Msg::Step(_));
                if !block.is_empty() {
                    let full = std::mem::take(&mut block);
                    if !tx.send(Msg::Rows(full)) {
                        return;
                    }
                }
                if !tx.send(m) || last {
                    return;
                }
            }
        })?;
    Ok(Link { rx, budget })
}

/// The compare's end of a reader thread: dropping it (the compare ended, or never opened this
/// side) releases a reader thread that waits on the budget, so it stops reading at once.
struct Link {
    rx: Receiver<Msg>,
    budget: Arc<Budget>,
}

impl Drop for Link {
    fn drop(&mut self) {
        self.budget.close();
    }
}

/// One event of a side, on the compare's thread.
enum Ev<'a> {
    Step(String),
    Rec(&'a [u8]),
}

/// The compare's end of a reader thread's channel.
struct Feed {
    link: Link,
    rec: usize,
    block: Vec<u8>,
    pos: usize,
    ended: bool,
}

impl Feed {
    /// Receive the next message and give its budget back, except a block's: that stays
    /// charged while it is in hand and is given back when the next message arrives.
    fn recv(&mut self) -> Option<Msg> {
        let m = self.link.rx.recv().ok();
        let held = std::mem::take(&mut self.block);
        if !held.is_empty() {
            self.link.budget.release(held.len());
        }
        self.pos = 0;
        if let Some(m) = &m
            && !matches!(m, Msg::Rows(_))
        {
            self.link.budget.release(m.cost());
        }
        m
    }

    /// Wait for the header (or the error that replaced it).
    fn open(link: Link) -> Result<(Feed, RawHeader, bool), ReadError> {
        let m = link.rx.recv();
        if let Ok(m) = &m {
            link.budget.release(m.cost());
        }
        match m {
            Ok(Msg::Head(h, rec, stream)) => Ok((
                Feed {
                    link,
                    rec,
                    block: Vec::new(),
                    pos: 0,
                    ended: false,
                },
                h,
                stream,
            )),
            Ok(Msg::Err(e)) => Err(e),
            Ok(_) => Err(ReadError::Bad("reader thread: no header first".into())),
            Err(_) => Err(ReadError::Bad(
                "reader thread ended without a header".into(),
            )),
        }
    }

    /// The next event; `None` after the end of a complete run.
    fn next(&mut self) -> Result<Option<Ev<'_>>, ReadError> {
        loop {
            if self.rec > 0 && self.pos + self.rec <= self.block.len() {
                let a = self.pos;
                self.pos += self.rec;
                return Ok(Some(Ev::Rec(&self.block[a..a + self.rec])));
            }
            if self.ended {
                return Ok(None);
            }
            match self.recv() {
                Some(Msg::Rows(b)) => self.block = b,
                Some(Msg::Step(l)) => return Ok(Some(Ev::Step(l))),
                Some(Msg::End) => self.ended = true,
                Some(Msg::Err(e)) => {
                    self.ended = true;
                    return Err(e);
                }
                Some(Msg::Head(..)) => {
                    self.ended = true;
                    return Err(ReadError::Bad("reader thread: a second header".into()));
                }
                None => {
                    self.ended = true;
                    return Err(ReadError::Bad(
                        "reader thread ended without END (panicked?)".into(),
                    ));
                }
            }
        }
    }
}

/// One side: the reader, its run counting and the per-column statistics of its own axis.
struct Side {
    feed: Feed,
    header: RawHeader,
    row: Vec<f64>,
    rec: Vec<u8>,
    n: u64,
    runs: u64,
    last_t: Option<f64>,
    first: Vec<f64>,
    acc: Vec<Acc>,
    err: Option<ReadError>,
    eof: bool,
    /// `STEP` frames read; a `STEP` was read since the last row; labels not yet matched
    /// (kept only when both sides are stepped streams).
    steps: u64,
    step_pending: bool,
    keep_labels: bool,
    labels: VecDeque<String>,
}

impl Side {
    fn new(feed: Feed, header: RawHeader) -> Self {
        let nv = header.vars.len();
        Side {
            feed,
            header,
            row: Vec::with_capacity(nv),
            rec: Vec::new(),
            n: 0,
            runs: 0,
            last_t: None,
            first: Vec::new(),
            acc: vec![Acc::default(); nv],
            err: None,
            eof: false,
            steps: 0,
            step_pending: false,
            keep_labels: false,
            labels: VecDeque::new(),
        }
    }

    /// The next row into `self.row` (false at the end or on an error, kept in `err`); true
    /// in `.1` when the row starts a new run (after a `STEP`, or where the time falls back).
    fn next(&mut self) -> (bool, bool) {
        if self.eof || self.err.is_some() {
            return (false, false);
        }
        loop {
            match self.feed.next() {
                Ok(Some(Ev::Rec(r))) => {
                    self.rec.clear();
                    self.rec.extend_from_slice(r);
                    break;
                }
                Ok(Some(Ev::Step(l))) => {
                    self.steps += 1;
                    self.step_pending = true;
                    if self.keep_labels {
                        self.labels.push_back(l);
                    }
                }
                Ok(None) => {
                    self.eof = true;
                    return (false, false);
                }
                Err(e) => {
                    self.err = Some(e);
                    return (false, false);
                }
            }
        }
        decode_real(&self.header, &self.rec, &mut self.row);
        let t = self.row[0];
        let new_run = self.step_pending
            || match self.last_t {
                None => true,
                Some(p) => t < p,
            };
        self.step_pending = false;
        if new_run {
            self.runs += 1;
        }
        if self.n == 0 {
            self.first = self.row.clone();
        }
        for (a, &y) in self.acc.iter_mut().zip(&self.row) {
            a.push(t, y);
        }
        self.last_t = Some(t);
        self.n += 1;
        (true, new_run)
    }
}

/// The candidate rows that bracket the current base time within the current run.
struct Window {
    /// Row m-1 (the last row with t < base time), or the run's last row after its end.
    lo: Option<Vec<f64>>,
    /// Row m (the first row with t >= base time); `hi_first`: it is the run's first row.
    hi: Option<Vec<f64>>,
    hi_first: bool,
    /// The first row of the next run, read ahead.
    next_run: Option<Vec<f64>>,
    /// The candidate has no run for the current base run.
    missing: bool,
}

/// The `STEP` label check of two stepped streams: labels are matched point by point as both
/// sides have read them.
#[derive(Default)]
struct Labels {
    /// Points matched so far.
    k: u64,
    /// The first point whose labels differ.
    differ: Option<String>,
    overflow: bool,
}

impl Labels {
    fn sync(&mut self, b: &mut Side, c: &mut Side) {
        while !b.labels.is_empty() && !c.labels.is_empty() {
            let (x, y) = (b.labels.pop_front(), c.labels.pop_front());
            if x != y && self.differ.is_none() {
                self.differ = Some(format!(
                    "STEP labels differ at point {}: {:?} / {:?}",
                    self.k,
                    x.unwrap_or_default(),
                    y.unwrap_or_default()
                ));
            }
            self.k += 1;
        }
        if b.labels.len().max(c.labels.len()) > MAX_PENDING_LABELS {
            self.overflow = true;
            b.labels.clear();
            c.labels.clear();
            b.keep_labels = false;
            c.keep_labels = false;
        }
    }
}

/// Compare two raws read from `base` and `cand` (files, FIFOs or pipes, either form), each on
/// its own reader thread.
pub fn compare<B, C>(base: B, cand: C) -> CmpResult
where
    B: Read + Send + 'static,
    C: Read + Send + 'static,
{
    let mut res = CmpResult {
        verdict: Verdict::Diff,
        detail: String::new(),
        pts: (0, 0),
        cols: (0, 0),
        runs: (0, 0),
        tend: (f64::NAN, f64::NAN),
        first_diff_t: None,
        columns: Vec::new(),
    };
    // both threads start before either header is awaited: both sources drain from the start
    let rxb = spawn_reader(base, "base");
    let rxc = spawn_reader(cand, "cand");
    let (rxb, rxc) = match (rxb, rxc) {
        (Ok(b), Ok(c)) => (b, c),
        (Err(e), _) | (_, Err(e)) => {
            res.verdict = Verdict::Unsupported;
            res.detail = format!("cannot start a reader thread: {e}");
            return res;
        }
    };
    let (fb, hb, sb) = match Feed::open(rxb) {
        Ok(x) => x,
        Err(e) => return fail(res, true, e),
    };
    let (fc, hc, sc) = match Feed::open(rxc) {
        Ok(x) => x,
        Err(e) => return fail(res, false, e),
    };
    res.cols = (hb.vars.len(), hc.vars.len());
    if hb.complex || hc.complex {
        res.verdict = Verdict::Unsupported;
        res.detail = "complex (AC) raws are not compared".into();
        return res;
    }
    let same_header = header_key(&hb) == header_key(&hc);
    let cand_names: Vec<String> = hc.vars.iter().map(|v| v.0.clone()).collect();
    let mut cols: Vec<(String, ColAcc)> = hb
        .vars
        .iter()
        .skip(1)
        .map(|(n, _)| {
            (
                n.clone(),
                ColAcc {
                    cand: cand_names.iter().position(|c| c == n),
                    best: f64::NAN,
                    at: 0,
                    t: f64::NAN,
                    b: f64::NAN,
                    c: f64::NAN,
                    sc: f64::NAN,
                    base: Acc::default(),
                    diff: Acc::default(),
                },
            )
        })
        .collect();
    // STEP labels are compared when both sides are stepped streams (a file raw has none)
    let labelled = sb && sc && hb.stepped && hc.stepped;
    let mut b = Side::new(fb, hb);
    let mut c = Side::new(fc, hc);
    b.keep_labels = labelled;
    c.keep_labels = labelled;
    let mut labels = Labels::default();
    let mut eq = Eq::default();
    let mut w = Window {
        lo: None,
        hi: None,
        hi_first: false,
        next_run: None,
        missing: false,
    };
    // the candidate's first row opens its first run
    if c.next().0 {
        eq.on_cand(&c.rec, c.row[0]);
        w.hi = Some(c.row.clone());
        w.hi_first = true;
    }
    let mut ci: Vec<f64> = vec![0.0; c.header.vars.len()];
    let mut runs_differ = false;
    loop {
        let (ok, new_run) = b.next();
        if !ok {
            break;
        }
        let t = b.row[0];
        eq.on_base(&b.rec, t);
        if new_run && b.runs > 1 {
            // the base starts its next run: so does the candidate
            while next_in_run(&mut c, &mut w, &mut eq).is_some() {}
            match w.next_run.take() {
                Some(r) => {
                    w.lo = None;
                    w.hi = Some(r);
                    w.hi_first = true;
                    w.missing = false;
                }
                None => {
                    (w.lo, w.hi, w.missing) = (None, None, true);
                }
            }
        }
        labels.sync(&mut b, &mut c);
        if w.missing || (w.lo.is_none() && w.hi.is_none()) {
            runs_differ = true;
            continue;
        }
        // advance to m = the first row with t >= base time (bisect_left within the run)
        while w.hi.as_ref().is_some_and(|h| h[0] < t) {
            w.lo = w.hi.take();
            w.hi_first = false;
            w.hi = next_in_run(&mut c, &mut w, &mut eq);
        }
        // the candidate's values at t, v5's three cases
        match (&w.lo, &w.hi) {
            (_, Some(h)) if w.hi_first => ci.copy_from_slice(h),
            (Some(l), None) => ci.copy_from_slice(l),
            (Some(l), Some(h)) => {
                let f = if h[0] != l[0] {
                    (t - l[0]) / (h[0] - l[0])
                } else {
                    0.0
                };
                for ((o, &x0), &x1) in ci.iter_mut().zip(l.iter()).zip(h.iter()) {
                    *o = x0 + f * (x1 - x0);
                }
            }
            (None, _) => unreachable!("a run without its first row"),
        }
        let k = b.n - 1;
        for (j, (_, a)) in cols.iter_mut().enumerate() {
            let y = b.row[j + 1];
            a.sc = if k == 0 {
                y.abs()
            } else {
                pymax(a.sc, y.abs())
            };
            a.base.push(t, y);
            let Some(cj) = a.cand else { continue };
            let d = y - ci[cj];
            a.diff.push(t, d);
            let ad = d.abs();
            if k == 0 || ad > a.best {
                (a.best, a.at, a.t, a.b, a.c) = (ad, k, t, y, ci[cj]);
            }
        }
    }
    // the rest of the candidate (its statistics, its trailer)
    while next_in_run(&mut c, &mut w, &mut eq).is_some() || w.next_run.take().is_some() {}
    eq.finish();
    labels.sync(&mut b, &mut c);
    res.pts = (b.n, c.n);
    res.runs = (b.runs, c.runs);
    res.tend = (b.last_t.unwrap_or(f64::NAN), c.last_t.unwrap_or(f64::NAN));
    res.first_diff_t = eq.first_diff_t;
    if let Some(e) = b.err.take() {
        return fail(res, true, e);
    }
    if let Some(e) = c.err.take() {
        return fail(res, false, e);
    }
    if eq.overflow {
        res.verdict = Verdict::Unsupported;
        res.detail = format!("byte-equality check held more than {EQ_HOLD_BYTES} bytes");
        return res;
    }
    if labels.overflow {
        res.verdict = Verdict::Unsupported;
        res.detail = format!("more than {MAX_PENDING_LABELS} unmatched STEP labels");
        return res;
    }
    if labelled && (b.steps != c.steps || labels.differ.is_some()) {
        res.verdict = Verdict::RunsDiffer;
        res.detail = labels
            .differ
            .unwrap_or_else(|| format!("STEP points {}/{}", b.steps, c.steps));
        return res;
    }
    if same_header && !eq.differ {
        res.verdict = Verdict::Same;
        return res;
    }
    if runs_differ || b.runs != c.runs {
        res.verdict = Verdict::RunsDiffer;
        res.detail = format!("runs {}/{}", b.runs, c.runs);
        return res;
    }
    if b.n == 0 || c.n == 0 {
        res.detail = format!("points {}/{}", b.n, c.n);
        return res;
    }
    res.columns = cols
        .into_iter()
        .enumerate()
        .map(|(j, (name, a))| {
            let cs = a.cand.and_then(|cj| c.acc[cj].get());
            let base = a.base.get().expect("base samples");
            let sc = pymax(a.sc, 1e-300);
            ColStat {
                name,
                cand: a.cand,
                max_abs_diff: a.best,
                at: a.at,
                t: a.t,
                base_at: a.b,
                cand_at: a.c,
                max_abs_base: sc,
                rel: if a.cand.is_some() { a.best / sc } else { 9.0 },
                rms_diff: a.diff.get().map_or(f64::NAN, |s| s[1]),
                base,
                cand_stats: cs.unwrap_or([f64::NAN; 4]),
                first: (b.first[j + 1], a.cand.map_or(f64::NAN, |cj| c.first[cj])),
                last: (
                    a.base.prev.map_or(f64::NAN, |p| p.1),
                    a.cand
                        .and_then(|cj| c.acc[cj].prev)
                        .map_or(f64::NAN, |p| p.1),
                ),
            }
        })
        .collect();
    res
}

/// The next candidate row of the current run (`None` at its end: the next run's first row is
/// held in `w.next_run`, or the candidate ended).
fn next_in_run(c: &mut Side, w: &mut Window, eq: &mut Eq) -> Option<Vec<f64>> {
    if w.next_run.is_some() {
        return None;
    }
    let (ok, new_run) = c.next();
    if !ok {
        return None;
    }
    eq.on_cand(&c.rec, c.row[0]);
    if new_run {
        w.next_run = Some(c.row.clone());
        return None;
    }
    Some(c.row.clone())
}

/// The loud verdict of a side's read error (`base`: the base side), without statistics.
fn fail(mut res: CmpResult, base: bool, e: ReadError) -> CmpResult {
    res.verdict = match (&e, base) {
        (ReadError::Truncated(_), true) => Verdict::TruncatedBase,
        (ReadError::Truncated(_), false) => Verdict::TruncatedCand,
        (ReadError::Failed { .. }, true) => Verdict::ErrorBase,
        (ReadError::Failed { .. }, false) => Verdict::ErrorCand,
        (ReadError::Unsupported(_), _) => Verdict::Unsupported,
        (_, true) => Verdict::BadBase,
        (_, false) => Verdict::BadCand,
    };
    res.detail = e.to_string();
    res.columns.clear();
    res
}

/// The header fields that must agree for `SAME` (all but `Date:` and `Command:`).
fn header_key(h: &RawHeader) -> RawHeader {
    let mut k = h.clone();
    k.date.clear();
    k.command.clear();
    k
}

/// Deck-level fields as v5 prints them, from the per-column statistics.
#[derive(Clone, Debug, PartialEq)]
pub struct Summary {
    /// Up to 3 columns by `rel`, largest first: (rel, name).
    pub top: Vec<(f64, String)>,
    /// (value, column, base pair, cand pair) of STAT (mean, rms), XV and XI (min, max).
    pub stat: Option<(f64, String, [f64; 2], [f64; 2])>,
    pub xv: Option<(f64, String, [f64; 2], [f64; 2])>,
    pub xi: Option<(f64, String, [f64; 2], [f64; 2])>,
    /// (value, column, base, cand) of OP0 (first samples) and END (last samples).
    pub op0: Option<(f64, String, f64, f64)>,
    pub end: Option<(f64, String, f64, f64)>,
}

/// v5's `max` over tuples (value, name): larger value, then larger name.
fn tmax<T>(best: &mut Option<(f64, String, T)>, v: f64, name: &str, rest: T) {
    let better = match best {
        None => true,
        Some((bv, bn, _)) => v > *bv || (v == *bv && name > bn.as_str()),
    };
    if better {
        *best = Some((v, name.to_string(), rest));
    }
}

pub fn summary(cols: &[ColStat]) -> Summary {
    let mut top: Vec<(f64, String)> = cols.iter().map(|c| (c.rel, c.name.clone())).collect();
    top.sort_by(|a, b| {
        b.0.partial_cmp(&a.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| b.1.cmp(&a.1))
    });
    top.truncate(3);
    let present: Vec<&ColStat> = cols.iter().filter(|c| c.cand.is_some()).collect();
    let isv = |n: &str| n.to_lowercase().starts_with("v(");
    let worst = |sel: &dyn Fn(&str) -> bool, idx: [usize; 2]| {
        let mut best = None;
        for c in present.iter().filter(|c| sel(&c.name)) {
            let v = pymax(
                (c.base[idx[0]] - c.cand_stats[idx[0]]).abs(),
                (c.base[idx[1]] - c.cand_stats[idx[1]]).abs(),
            ) / c.max_abs_base;
            tmax(
                &mut best,
                v,
                &c.name,
                (
                    [c.base[idx[0]], c.base[idx[1]]],
                    [c.cand_stats[idx[0]], c.cand_stats[idx[1]]],
                ),
            );
        }
        best.map(|(v, n, (b, c))| (v, n, b, c))
    };
    let pair = |f: &dyn Fn(&ColStat) -> (f64, f64)| {
        let mut best = None;
        for c in &present {
            let (x, y) = f(c);
            tmax(&mut best, (x - y).abs() / c.max_abs_base, &c.name, (x, y));
        }
        best.map(|(v, n, (x, y))| (v, n, x, y))
    };
    Summary {
        top,
        stat: worst(&|_| true, [0, 1]),
        xv: worst(&isv, [2, 3]),
        xi: worst(&|n| !isv(n), [2, 3]),
        op0: pair(&|c| c.first),
        end: pair(&|c| c.last),
    }
}

fn jnum(v: f64) -> String {
    if v.is_finite() {
        format!("{v:?}")
    } else {
        format!("\"{v}\"")
    }
}

fn jstr(s: &str) -> String {
    let mut o = String::from("\"");
    for ch in s.chars() {
        match ch {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            c if (c as u32) < 0x20 => {
                let _ = write!(o, "\\u{:04x}", c as u32);
            }
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

/// The result as one JSON object (`deck` names it; no deck text).
pub fn to_json(deck: &str, r: &CmpResult) -> String {
    let mut s = String::new();
    let _ = write!(
        s,
        "{{\"deck\":{},\"verdict\":\"{}\",\"detail\":{},\"pts\":[{},{}],\"cols\":[{},{}],\
         \"runs\":[{},{}],\"tend\":[{},{}],\"first_diff_t\":{}",
        jstr(deck),
        r.verdict.name(),
        jstr(&r.detail),
        r.pts.0,
        r.pts.1,
        r.cols.0,
        r.cols.1,
        r.runs.0,
        r.runs.1,
        jnum(r.tend.0),
        jnum(r.tend.1),
        r.first_diff_t.map_or("null".into(), jnum)
    );
    if r.verdict == Verdict::Diff && !r.columns.is_empty() {
        let sm = summary(&r.columns);
        s.push_str(",\"top\":[");
        for (i, (v, n)) in sm.top.iter().enumerate() {
            let _ = write!(
                s,
                "{}{{\"rel\":{},\"col\":{}}}",
                if i > 0 { "," } else { "" },
                jnum(*v),
                jstr(n)
            );
        }
        s.push(']');
        for (tag, x, lab) in [
            ("STAT", &sm.stat, ["mean", "rms"]),
            ("XV", &sm.xv, ["min", "max"]),
            ("XI", &sm.xi, ["min", "max"]),
        ] {
            if let Some((v, n, b, c)) = x {
                let _ = write!(
                    s,
                    ",\"{tag}\":{{\"rel\":{},\"col\":{},\"{}\":[{},{}],\"{}\":[{},{}]}}",
                    jnum(*v),
                    jstr(n),
                    lab[0],
                    jnum(b[0]),
                    jnum(c[0]),
                    lab[1],
                    jnum(b[1]),
                    jnum(c[1])
                );
            }
        }
        for (tag, x) in [("OP0", &sm.op0), ("END", &sm.end)] {
            if let Some((v, n, b, c)) = x {
                let _ = write!(
                    s,
                    ",\"{tag}\":{{\"rel\":{},\"col\":{},\"base\":{},\"cand\":{}}}",
                    jnum(*v),
                    jstr(n),
                    jnum(*b),
                    jnum(*c)
                );
            }
        }
        s.push_str(",\"columns\":[");
        for (i, c) in r.columns.iter().enumerate() {
            let _ = write!(
                s,
                "{}{{\"col\":{},\"missing\":{},\"rel\":{},\"max_abs_diff\":{},\"max_abs_base\":{},\
                 \"t\":{},\"base_at\":{},\"cand_at\":{},\"rms_diff\":{},\"base\":[{}],\"cand\":[{}]}}",
                if i > 0 { "," } else { "" },
                jstr(&c.name),
                c.cand.is_none(),
                jnum(c.rel),
                jnum(c.max_abs_diff),
                jnum(c.max_abs_base),
                jnum(c.t),
                jnum(c.base_at),
                jnum(c.cand_at),
                jnum(c.rms_diff),
                c.base.map(jnum).join(","),
                c.cand_stats.map(jnum).join(",")
            );
        }
        s.push(']');
    }
    s.push('}');
    s
}

/// The offline compare: a direct whole-array port of coldiff v5 (arbiter of the streaming
/// [`compare`]; columns as `(names, columns)` with column 0 the axis).
pub fn offline_v5(base: (&[String], &[Vec<f64>]), cand: (&[String], &[Vec<f64>])) -> Vec<ColStat> {
    fn segs(t: &[f64]) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        let mut s = 0;
        for i in 1..t.len() {
            if t[i] < t[i - 1] {
                out.push((s, i));
                s = i;
            }
        }
        out.push((s, t.len()));
        out
    }
    fn stats(t: &[f64], y: &[f64]) -> [f64; 4] {
        let mut a = Acc::default();
        for (&t, &y) in t.iter().zip(y) {
            a.push(t, y);
        }
        a.get().expect("samples")
    }
    let (nb, cb) = base;
    let (nc, cc) = cand;
    let (ta, tb) = (&cb[0], &cc[0]);
    let (sa, sb) = (segs(ta), segs(tb));
    assert_eq!(sa.len(), sb.len(), "offline_v5: run counts differ");
    let mut out = Vec::new();
    for (j, nm) in nb.iter().enumerate().skip(1) {
        let ca = &cb[j];
        let mut sc = ca[0].abs();
        for x in &ca[1..] {
            sc = pymax(sc, x.abs());
        }
        let sc = pymax(sc, 1e-300);
        let Some(cj) = nc.iter().position(|c| c == nm) else {
            out.push(ColStat {
                name: nm.clone(),
                cand: None,
                max_abs_diff: f64::NAN,
                at: 0,
                t: f64::NAN,
                base_at: f64::NAN,
                cand_at: f64::NAN,
                max_abs_base: sc,
                rel: 9.0,
                rms_diff: f64::NAN,
                base: stats(ta, ca),
                cand_stats: [f64::NAN; 4],
                first: (ca[0], f64::NAN),
                last: (ca[ca.len() - 1], f64::NAN),
            });
            continue;
        };
        let col = &cc[cj];
        let mut ci = Vec::with_capacity(ta.len());
        for (&(a0, a1), &(b0, b1)) in sa.iter().zip(&sb) {
            for &t in &ta[a0..a1] {
                let m = b0 + tb[b0..b1].partition_point(|&x| x < t);
                ci.push(if m <= b0 {
                    col[b0]
                } else if m >= b1 {
                    col[b1 - 1]
                } else {
                    let f = if tb[m] != tb[m - 1] {
                        (t - tb[m - 1]) / (tb[m] - tb[m - 1])
                    } else {
                        0.0
                    };
                    col[m - 1] + f * (col[m] - col[m - 1])
                });
            }
        }
        let d: Vec<f64> = ca.iter().zip(&ci).map(|(a, c)| a - c).collect();
        let mut k = 0;
        for i in 1..d.len() {
            if d[i].abs() > d[k].abs() {
                k = i;
            }
        }
        out.push(ColStat {
            name: nm.clone(),
            cand: Some(cj),
            max_abs_diff: d[k].abs(),
            at: k as u64,
            t: ta[k],
            base_at: ca[k],
            cand_at: ci[k],
            max_abs_base: sc,
            rel: d[k].abs() / sc,
            rms_diff: stats(ta, &d)[1],
            base: stats(ta, ca),
            cand_stats: stats(tb, col),
            first: (ca[0], col[0]),
            last: (ca[ca.len() - 1], col[col.len() - 1]),
        });
    }
    out
}

/// A whole raw (either form) as (names, columns) for [`offline_v5`].
pub fn load_columns<R: Read>(r: R) -> Result<(Vec<String>, Vec<Vec<f64>>), String> {
    let mut rd = RawSource::open(r).map_err(|e| e.to_string())?;
    let names: Vec<String> = rd.header.vars.iter().map(|v| v.0.clone()).collect();
    let mut cols = vec![Vec::new(); names.len()];
    let mut row = Vec::new();
    loop {
        let rec = match rd.next_item() {
            Ok(Some(Item::Record(r))) => r.to_vec(),
            Ok(Some(Item::Step { .. })) => continue,
            Ok(None) => break,
            Err(e) => return Err(e.to_string()),
        };
        decode_real(&rd.header, &rec, &mut row);
        for (c, &v) in cols.iter_mut().zip(&row) {
            c.push(v);
        }
    }
    Ok((names, cols))
}

//! Waveform comparator for transient `.raw` files: fastspice against LTspice.
//!
//! The sample-based gates (`.meas`, the Tier 1 state check at a few instants) miss results that
//! are wrong in *shape*: a ring that one side damps away, a spike of 1e9 V that falls between
//! the sample instants, a run that takes 4x fewer points and loses the dynamics. This crate
//! compares what a waveform *does* in each time window, independent of phase and of either
//! side's time grid:
//!
//! - **envelope** (min/max): each side's window envelope must lie inside the other side's
//!   envelope over the window dilated by `dilate` window widths (tolerant to small time shifts
//!   of edges), up to `max(floor, env_rel * span)` with `span` LTspice's dilated window span;
//! - **AC RMS** (exact time-averaged RMS about the window mean of the linear interpolant, so
//!   independent of either side's grid and of how narrow a pulse is):
//!   the ratio must stay within `rms_ratio` unless both sides are below the signal's floor;
//! - **crossing rate** ([`XVar::MidFlat`]): per side, Schmitt crossings of
//!   the window midrange `(min + max) / 2` with a half-band `max(hyst x own AC RMS, floor)`;
//!   counts within `max(zc_abs, zc_rel * count)`. Judged where both sides' RMS exceed the floor,
//!   and where one side is flat (RMS <= floor) only if the active side's peak-to-peak is at
//!   least `flat_pp` x floor (below that a one-sided window is floor ripple, the RMS check's
//!   business). `Tol::cross = XVar::Old` restores the earlier band for comparison;
//! - **point density** (accepted points per window): fastspice may not take `dens_ratio` times
//!   fewer points than LTspice in a window where LTspice took at least `dens_min`.
//!
//! The signal floor is `max(v_floor | i_floor, rel_floor * S, mag_floor * M)` with `S` and `M`
//! LTspice's span and largest magnitude of the signal over the compared interval (voltages:
//! names `v(...)`, currents: everything starting with `i`). A signal whose LTspice values are
//! not all finite is not judged (a note); a non-finite engine value is an envelope finding. Each check yields a *score*, 1.0 at its tolerance; a score above 1 is a finding.
//! Signals are matched by lower-case name, `.step` plots by index; only transient plots are
//! compared. Tolerances were set from data (main on Tier 1 and the e2e LTspice fixtures: no
//! finding on known-good runs; see `Tol::default`).
//!
//! Library entry: [`compare_raw`] (two raw files' bytes) or [`compare`] (parsed waves); the
//! `fs-wavecmp` binary is a thin wrapper; `xtask tier1`, `e2e` and `gates` call the library.

// a measurement tool, not spec arithmetic: std ln/sqrt and NaN-aware max/min written out
#![allow(clippy::disallowed_methods)]

use std::fmt::Write as _;

/// One transient plot: time axis and named real signals (lower-case names).
#[derive(Clone, Debug, Default)]
pub struct Wave {
    pub t: Vec<f64>,
    pub names: Vec<String>,
    pub cols: Vec<Vec<f64>>,
    /// The raw is waveform-COMPRESSED (its `Flags:` lack `nocompression`): its rows are
    /// not the simulator's accepted steps. LTspice compresses by default (plotwinsize 300;
    /// LTspice 17.2.4 probe, 1515 rows for 20023 steps with `.tran 0 20m 0 1u`)
    /// and writes `nocompression` only for `.options plotwinsize=0`; its `.log` prints no step
    /// count. fastspice transient raws are never compressed.
    pub compressed: bool,
}

impl Wave {
    fn col(&self, name: &str) -> Option<&[f64]> {
        self.names
            .iter()
            .position(|n| n == name)
            .map(|i| self.cols[i].as_slice())
    }
}

/// The transient plots of an LTspice binary raw file (one per `.step` point). Non-transient
/// raws give an empty list.
pub fn waves_from_raw(bytes: &[u8]) -> Result<Vec<Wave>, String> {
    let rf = fs_out::raw::read_raw(bytes).map_err(|e| e.to_string())?;
    let mut out = vec![];
    for p in &rf.plots {
        if p.kind != fs_out::AnalysisKind::Tran || p.is_complex() {
            continue;
        }
        let Some(ax) = p.axis else { continue };
        let mut w = Wave {
            t: p.x().to_vec(),
            compressed: !rf.header.nocompression,
            ..Wave::default()
        };
        for (i, (n, c)) in p.names.iter().zip(&p.cols).enumerate() {
            if i == ax {
                continue;
            }
            if let fs_out::Column::Real(v) = c {
                w.names.push(n.to_lowercase());
                w.cols.push(v.clone());
            }
        }
        out.push(w);
    }
    Ok(out)
}

/// Tolerances (a score of 1.0 = at the tolerance).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tol {
    /// Number of equal windows over the common time span.
    pub windows: usize,
    /// Envelope: dilation of the reference window on each side, in window widths.
    pub dilate: f64,
    /// Envelope: allowed excess as a fraction of the larger window span.
    pub env_rel: f64,
    /// AC RMS: allowed ratio between the sides.
    pub rms_ratio: f64,
    /// Crossings: Schmitt band in units of the larger AC RMS; allowed count difference.
    pub hyst: f64,
    pub zc_abs: f64,
    pub zc_rel: f64,
    /// The gated crossing band ([`XVar::MidFlat`] since; [`XVar::Old`] is the opt-out for
    /// comparisons only).
    pub cross: XVar,
    /// Flat-side rule of [`XVar::MidFlat`]: a window where one side's RMS is at or below the
    /// floor is judged only if the active side's peak-to-peak is at least `flat_pp` x floor.
    pub flat_pp: f64,
    /// Point density: minimum LTspice points in a window to judge it; allowed ratio.
    pub dens_min: usize,
    pub dens_ratio: f64,
    /// Signal floors: relative to LTspice's span of the signal, absolute for voltages (V) and
    /// currents (A).
    pub rel_floor: f64,
    /// Floor relative to LTspice's largest magnitude of the signal (covers the float32
    /// quantization of LTspice's raw values, 6e-8 relative).
    pub mag_floor: f64,
    pub v_floor: f64,
    pub i_floor: f64,
    /// Also compute the report-only crossing-band variants ([`Report::xvar`]). Never
    /// changes `counts`, `max_score`, the verdict, `line()` or `json()`.
    pub xvar: bool,
}

impl Default for Tol {
    fn default() -> Self {
        Tol {
            windows: 32,
            dilate: 0.5,
            env_rel: 0.25,
            rms_ratio: 3.0,
            hyst: 0.5,
            zc_abs: 4.0,
            zc_rel: 0.3,
            cross: XVar::MidFlat,
            flat_pp: 10.0,
            dens_min: 32,
            dens_ratio: 4.0,
            rel_floor: 1e-2,
            mag_floor: 1e-4,
            v_floor: 1e-3,
            i_floor: 1e-6,
            xvar: false,
        }
    }
}

/// The four checks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Envelope,
    Rms,
    Crossings,
    Density,
}

pub const KINDS: [Kind; 4] = [Kind::Envelope, Kind::Rms, Kind::Crossings, Kind::Density];

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Envelope => "envelope",
            Kind::Rms => "rms",
            Kind::Crossings => "crossings",
            Kind::Density => "density",
        }
    }
}

/// One check of one signal (empty for density) in one window.
#[derive(Clone, Debug, PartialEq)]
pub struct Finding {
    pub kind: Kind,
    pub signal: String,
    pub step: usize,
    pub t0: f64,
    pub t1: f64,
    pub score: f64,
    /// The compared quantity on each side (envelope: excess and allowed excess; rms: the two
    /// AC RMS values; crossings and density: the two counts).
    pub lt: f64,
    pub en: f64,
}

/// Result of one comparison.
#[derive(Clone, Debug, Default)]
pub struct Report {
    pub steps: usize,
    /// Signals actually judged (largest per step): common to both sides with a finite LTspice
    /// value. A common signal LTspice cannot represent is not counted.
    pub signals: usize,
    /// Signals common to both sides (largest per step), judged or not.
    pub common: usize,
    pub windows: usize,
    /// Findings per kind (score > 1) and the largest score per kind (also below 1).
    pub counts: [usize; 4],
    pub max_score: [f64; 4],
    /// The highest-scoring findings (at most `TOP` per kind), sorted by score.
    pub top: Vec<Finding>,
    /// Coverage notes: step count mismatch, the engine's plot ending early, no common signal.
    pub notes: Vec<String>,
    /// Raw rows of each side over the compared interval: accepted points only where the side
    /// is not compressed (`*_compressed`); a compressed side's rows are never steps.
    pub points_lt: usize,
    pub points_en: usize,
    pub points_lt_compressed: bool,
    pub points_en_compressed: bool,
    /// Report-only crossing-band variants per (step, signal) (filled only with
    /// [`Tol::xvar`]). Not part of the verdict.
    pub xvar: Vec<CrossVar>,
}

/// The crossing band, per variant ([`Tol::cross`] selects the gated one, default
/// [`XVar::MidFlat`], 00:4x; the others are measured with [`Tol::xvar`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum XVar {
    /// The band gated before judged only when both sides' AC RMS exceed the floor; one
    /// half-band `hyst` x the larger RMS, each side's crossings counted around its own mean.
    Old,
    /// Per side: half-band `max(hyst x own RMS, floor)` around the side's own mean; judged when
    /// either side's RMS exceeds the floor (a flat side gets the floor band, not a skip).
    Side,
    /// As [`XVar::Side`], centred on the side's window midrange `(min + max) / 2` instead of
    /// its mean (a two-level wave of duty d has its mean d of the way up: a mean-centred band of
    /// half-width 0.5 x RMS misses the low level for d < 0.2).
    Mid,
    /// The gated default: as [`XVar::Mid`], plus the flat-side rule: a window where one
    /// side's RMS is at or below the floor is judged only if the active side's peak-to-peak is
    /// at least [`Tol::flat_pp`] x floor (floor ripple on one side is not a crossing finding).
    MidFlat,
}

pub const XVARS: [XVar; 4] = [XVar::Old, XVar::Side, XVar::Mid, XVar::MidFlat];

impl XVar {
    pub fn name(self) -> &'static str {
        match self {
            XVar::Old => "old",
            XVar::Side => "side",
            XVar::Mid => "mid",
            XVar::MidFlat => "midf",
        }
    }
    pub fn parse(s: &str) -> Option<XVar> {
        XVARS.into_iter().find(|v| v.name() == s)
    }
}

/// Crossing results of one signal in one step under each [`XVar`] (index = `XVar as usize`):
/// windows with score > 1, the largest score, and the windows judged.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CrossVar {
    pub signal: String,
    pub step: usize,
    pub flagged: [usize; 4],
    pub max_score: [f64; 4],
    pub judged: [usize; 4],
    /// Worst window per variant: (t0, LTspice crossings, engine crossings).
    pub worst: [(f64, usize, usize); 4],
}

impl Report {
    /// Signals (step, signal) flagged by crossing variant `v` (score > 1 in some window).
    pub fn xvar_flagged(&self, v: XVar) -> usize {
        self.xvar
            .iter()
            .filter(|c| c.flagged[v as usize] > 0)
            .count()
    }
    /// One summary line of the crossing variants: per variant, flagged windows, flagged
    /// signals and the largest score.
    pub fn xvar_line(&self) -> String {
        let mut s = String::from("xvar");
        for v in XVARS {
            let i = v as usize;
            let w: usize = self.xvar.iter().map(|c| c.flagged[i]).sum();
            let m = self.xvar.iter().fold(0.0, |m, c| fmax(m, c.max_score[i]));
            let _ = write!(s, " {}={}/{}({:.2})", v.name(), w, self.xvar_flagged(v), m);
        }
        s
    }
    /// Per-signal lines of the crossing variants (signals with a score above 0 in any variant).
    pub fn xvar_signal_lines(&self) -> Vec<String> {
        let mut out = vec![];
        for c in &self.xvar {
            if c.max_score.iter().all(|&m| m <= 0.0) {
                continue;
            }
            let mut s = format!("xsig {} step {}", c.signal, c.step);
            for v in XVARS {
                let i = v as usize;
                let (t0, cl, ce) = c.worst[i];
                let _ = write!(
                    s,
                    " {} {}/{} ({:.2} lt/en {}/{}@{:.3e})",
                    v.name(),
                    c.flagged[i],
                    c.judged[i],
                    c.max_score[i],
                    cl,
                    ce,
                    t0
                );
            }
            out.push(s);
        }
        out
    }
}

const TOP: usize = 5;

impl Report {
    pub fn flagged(&self) -> bool {
        self.counts.iter().any(|&c| c > 0)
    }
    /// Nothing was compared (no common transient signal: AC/noise/OP raws, disjoint signal
    /// sets; or every common signal unjudgeable). Never a pass: callers must not read the absence of findings as agreement.
    pub fn vacuous(&self) -> bool {
        self.signals == 0
    }
    /// `WARN` (findings), `n/a` (nothing compared, [`Report::vacuous`]) or `PASS`.
    pub fn verdict(&self) -> &'static str {
        if self.flagged() {
            "WARN"
        } else if self.vacuous() {
            "n/a"
        } else {
            "PASS"
        }
    }
    /// Lost dynamics: an envelope, RMS or crossing finding (density alone is not).
    pub fn lost_dynamics(&self) -> bool {
        self.counts[..3].iter().any(|&c| c > 0)
    }
    /// The point counts of [`Report::line`]: ` pts lt/en A/B` only when neither side is
    /// compressed; a compressed side shows ` lt raw rows (compressed) A` (never a step
    /// count; LTspice's steps need a `.options plotwinsize=0` run).
    pub fn points_text(&self) -> String {
        if !self.points_lt_compressed && !self.points_en_compressed {
            return format!(" pts lt/en {}/{}", self.points_lt, self.points_en);
        }
        let side = |name: &str, n: usize, c: bool| {
            if c {
                format!(" {name} raw rows (compressed) {n}")
            } else {
                format!(" {name} pts {n}")
            }
        };
        side("lt", self.points_lt, self.points_lt_compressed)
            + &side("en", self.points_en, self.points_en_compressed)
    }
    /// One line: `PASS`/`WARN` with the counts and worst scores per kind.
    pub fn line(&self) -> String {
        let mut s = String::from(self.verdict());
        for k in KINDS {
            let i = k as usize;
            let _ = write!(
                s,
                " {}={}({:.2})",
                k.name(),
                self.counts[i],
                self.max_score[i]
            );
        }
        s.push_str(&self.points_text());
        let _ = write!(
            s,
            " sig {} win {}x{}",
            self.signals, self.steps, self.windows
        );
        for n in &self.notes {
            let _ = write!(s, "; {n}");
        }
        s
    }
    /// JSON object (hand-written: numbers and plain strings).
    pub fn json(&self) -> String {
        let num = |x: f64| {
            if x.is_finite() {
                format!("{x:e}")
            } else {
                "1e308".into()
            }
        };
        let st = |s: &str| {
            let mut o = String::from("\"");
            for c in s.chars() {
                match c {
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
        };
        let mut s = format!(
            "{{\"verdict\": \"{}\", \"lost_dynamics\": {}, \"steps\": {}, \"signals\": {}, \"windows\": {}",
            self.verdict(),
            self.lost_dynamics(),
            self.steps,
            self.signals,
            self.windows,
        );
        // A compressed side's rows go under a different key, so no consumer reads them
        // as points/steps by accident
        for (name, n, c) in [
            ("lt", self.points_lt, self.points_lt_compressed),
            ("en", self.points_en, self.points_en_compressed),
        ] {
            if c {
                let _ = write!(s, ", \"{name}_raw_rows_compressed\": {n}");
            } else {
                let _ = write!(s, ", \"points_{name}\": {n}");
            }
        }
        for k in KINDS {
            let i = k as usize;
            let _ = write!(
                s,
                ", \"{0}\": {1}, \"{0}_max\": {2}",
                k.name(),
                self.counts[i],
                num(self.max_score[i])
            );
        }
        let top: Vec<String> = self
            .top
            .iter()
            .map(|f| {
                format!(
                    "{{\"kind\": \"{}\", \"signal\": {}, \"step\": {}, \"t0\": {}, \"t1\": {}, \"score\": {}, \"lt\": {}, \"en\": {}}}",
                    f.kind.name(),
                    st(&f.signal),
                    f.step,
                    num(f.t0),
                    num(f.t1),
                    num(f.score),
                    num(f.lt),
                    num(f.en)
                )
            })
            .collect();
        let notes: Vec<String> = self.notes.iter().map(|n| st(n)).collect();
        let _ = write!(
            s,
            ", \"top\": [{}], \"notes\": [{}]}}",
            top.join(", "),
            notes.join(", ")
        );
        s
    }
}

/// Prefix of an error reading or parsing the LTspice (reference) raw, in [`compare_raw`] and in
/// the streamed sweep comparison ([`stream::sweep_error_common_stream`]): both paths name an
/// unreadable raw the same way.
pub const LT_RAW_ERR: &str = "LTspice raw: ";
/// [`LT_RAW_ERR`] for the engine (run) raw.
pub const EN_RAW_ERR: &str = "engine raw: ";

/// Whether `e` is an error reading or parsing one of the two raws (prefix [`LT_RAW_ERR`] or
/// [`EN_RAW_ERR`]), as opposed to a comparison error.
pub fn is_raw_error(e: &str) -> bool {
    e.starts_with(LT_RAW_ERR) || e.starts_with(EN_RAW_ERR)
}

/// Compare two raw files (LTspice first).
pub fn compare_raw(lt: &[u8], en: &[u8], tol: &Tol) -> Result<Report, String> {
    let a = waves_from_raw(lt).map_err(|e| format!("{LT_RAW_ERR}{e}"))?;
    let b = waves_from_raw(en).map_err(|e| format!("{EN_RAW_ERR}{e}"))?;
    Ok(compare(&a, &b, tol))
}

fn fmax(a: f64, b: f64) -> f64 {
    if a > b || b.is_nan() { a } else { b }
}
fn fmin(a: f64, b: f64) -> f64 {
    if a < b || b.is_nan() { a } else { b }
}

/// Linear interpolation of `x` at `t` (clamped to the ends); `t` sorted ascending.
fn interp(t: &[f64], x: &[f64], at: f64) -> f64 {
    let k = t.partition_point(|&s| s < at);
    if k == 0 {
        return x[0];
    }
    if k >= t.len() {
        return x[t.len() - 1];
    }
    let (t0, t1) = (t[k - 1], t[k]);
    if t1 <= t0 {
        return x[k];
    }
    x[k - 1] + (x[k] - x[k - 1]) * (at - t0) / (t1 - t0)
}

/// Min and max of the piecewise-linear signal over `[a, b]` (samples inside plus the
/// interpolated end values).
fn min_max(t: &[f64], x: &[f64], a: f64, b: f64) -> (f64, f64) {
    let (ya, yb) = (interp(t, x, a), interp(t, x, b));
    let (mut lo, mut hi) = (fmin(ya, yb), fmax(ya, yb));
    let i0 = t.partition_point(|&s| s < a);
    let i1 = t.partition_point(|&s| s <= b);
    for &v in &x[i0..i1] {
        if !v.is_finite() {
            return (f64::NEG_INFINITY, f64::INFINITY);
        }
        lo = fmin(lo, v);
        hi = fmax(hi, v);
    }
    (lo, hi)
}

/// Mean and AC RMS of one side in `[a, b]`: exact time averages of the linear interpolant
/// (clamped to the end values outside the samples). Time weighting makes the RMS independent
/// of either side's grid: a jump between two points weighs by its duration, not by the
/// (possibly 1000x different) length of the step that carries it. Exact integration
/// replaces point samples at 256 uniform instants, which aliased any feature narrower than
/// 1/256 of a window: a 13 ns discharge pulse every 4 us read as RMS 0 in every other window.
fn mean_rms(t: &[f64], x: &[f64], a: f64, b: f64) -> (f64, f64) {
    let w = b - a;
    if w.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
        // a degenerate window: the value at `a`, no AC part
        return (interp(t, x, a), 0.0);
    }
    // the window's breakpoints: (a, x(a)), the samples in [a, b], (b, x(b)); samples at `a` or
    // `b` themselves make zero-length pieces, so a jump (repeated time point) at `a` starts the
    // first piece at its right value and one at `b` ends the last piece at its left value
    let i0 = t.partition_point(|&s| s < a);
    let i1 = t.partition_point(|&s| s <= b);
    let inner = if i0 < i1 { i0..i1 } else { 0..0 };
    let pts = || {
        std::iter::once((a, interp(t, x, a)))
            .chain(inner.clone().map(|k| (t[k], x[k])))
            .chain(std::iter::once((b, interp(t, x, b))))
    };
    // values scaled by a power of two near the window's largest finite magnitude (exact): the
    // squares below cannot overflow (1e300 levels) or underflow
    let (mut lo, mut hi, mut big) = (f64::INFINITY, f64::NEG_INFINITY, 0.0f64);
    for (_, y) in pts() {
        lo = fmin(lo, y);
        hi = fmax(hi, y);
        if y.is_finite() {
            big = big.max(y.abs());
        }
    }
    let sc = if big > 0.0 {
        2f64.powi((big.log2().ceil() as i32).clamp(-1022, 1023))
    } else {
        1.0
    };
    // integral over the linear pieces; a zero-length piece (repeated time point) weighs nothing
    let integral = |f: &dyn Fn(f64, f64) -> f64| {
        let mut s = 0.0;
        let mut prev: Option<(f64, f64)> = None;
        for (tk, yk) in pts() {
            let yk = yk / sc;
            if let Some((tp, yp)) = prev {
                s += (tk - tp) * f(yp, yk);
            }
            prev = Some((tk, yk));
        }
        s
    };
    // the mean stays inside the window's range (a constant window: exactly its value, AC 0)
    let mut mean = integral(&|y0, y1| 0.5 * (y0 + y1)) / w;
    if lo <= hi && !mean.is_nan() {
        mean = fmin(fmax(mean, lo / sc), hi / sc);
    }
    // about the mean (no cancellation against a large DC level): (d0^2 + d0 d1 + d1^2) / 3
    let q = integral(&|y0, y1| {
        let (d0, d1) = (y0 - mean, y1 - mean);
        (d0 * d0 + d0 * d1 + d1 * d1) / 3.0
    }) / w;
    (mean * sc, q.max(0.0).sqrt() * sc)
}

/// One side of one window for the crossing check: samples, window mean, AC RMS, min, max.
struct WinSide<'a> {
    t: &'a [f64],
    x: &'a [f64],
    mean: f64,
    rms: f64,
    lo: f64,
    hi: f64,
}

/// Points in `[a, b]` and the [`WinSide`] of samples `(t, x)`.
fn win_side<'a>(t: &'a [f64], x: &'a [f64], a: f64, b: f64) -> (usize, WinSide<'a>) {
    let i0 = t.partition_point(|&s| s < a);
    let i1 = t.partition_point(|&s| s <= b);
    let (lo, hi) = min_max(t, x, a, b);
    let (mean, rms) = mean_rms(t, x, a, b);
    (
        i1 - i0,
        WinSide {
            t,
            x,
            mean,
            rms,
            lo,
            hi,
        },
    )
}

/// Whether band variant `v` judges a window with the sides `s` (signal floor `floor`).
fn cross_judged(v: XVar, tol: &Tol, floor: f64, s: [&WinSide; 2]) -> bool {
    let (big, small) = (fmax(s[0].rms, s[1].rms), fmin(s[0].rms, s[1].rms));
    match v {
        XVar::Old => small > floor,
        XVar::Side | XVar::Mid => big > floor,
        XVar::MidFlat => {
            // both active: judged; one side flat (RMS <= floor): judged only if the active
            // side's peak-to-peak clears the flat-side threshold; both flat or NaN: not judged
            // (a non-finite value is the envelope's finding)
            let act = if s[0].rms > s[1].rms { s[0] } else { s[1] };
            small > floor || (big > floor && act.hi - act.lo >= tol.flat_pp * floor)
        }
    }
}

/// Crossing counts (LTspice, engine) of the window `[a, b]` under band variant `v`.
fn cross_counts(v: XVar, tol: &Tol, floor: f64, a: f64, b: f64, s: [&WinSide; 2]) -> [f64; 2] {
    match v {
        XVar::Old => {
            let band = tol.hyst * fmax(s[0].rms, s[1].rms);
            s.map(|w| crossings(w.t, w.x, a, b, w.mean, band) as f64)
        }
        XVar::Side | XVar::Mid | XVar::MidFlat => s.map(|w| {
            let h = fmax(tol.hyst * w.rms, floor);
            let c = if v == XVar::Side {
                w.mean
            } else {
                0.5 * (w.lo + w.hi)
            };
            crossings2(w.t, w.x, a, b, c - h, c + h) as f64
        }),
    }
}

/// The signal floor of signal `name` with LTspice values `xl` over `[ta, tb]`.
fn signal_floor(name: &str, t: &[f64], xl: &[f64], ta: f64, tb: f64, tol: &Tol) -> f64 {
    let (gl, gh) = min_max(t, xl, ta, tb);
    let span = gh - gl;
    let mag = fmax(gh.abs(), gl.abs());
    let abs_floor = if is_current(name) {
        tol.i_floor
    } else {
        tol.v_floor
    };
    fmax(abs_floor, fmax(tol.rel_floor * span, tol.mag_floor * mag))
}

/// Schmitt crossings of `mean` with half-band `band` over the samples in `[a, b]`.
fn crossings(t: &[f64], x: &[f64], a: f64, b: f64, mean: f64, band: f64) -> usize {
    crossings2(t, x, a, b, mean - band, mean + band)
}

/// Schmitt crossings between the levels `lo` and `hi` over the samples in `[a, b]`.
fn crossings2(t: &[f64], x: &[f64], a: f64, b: f64, lo: f64, hi: f64) -> usize {
    let i0 = t.partition_point(|&s| s < a);
    let i1 = t.partition_point(|&s| s <= b);
    let mut state = 0i8;
    let mut n = 0;
    let mut feed = |v: f64| {
        let s = if v > hi {
            1
        } else if v < lo {
            -1
        } else {
            0
        };
        if s != 0 {
            if state != 0 && s != state {
                n += 1;
            }
            state = s;
        }
    };
    feed(interp(t, x, a));
    for &v in &x[i0..i1] {
        feed(v);
    }
    feed(interp(t, x, b));
    n
}

/// One window of one signal, both sides (`fs-wavecmp --dump SIGNAL`, diagnosis).
#[derive(Clone, Debug, PartialEq)]
pub struct WinRow {
    pub t0: f64,
    pub t1: f64,
    /// Per side (LTspice, engine): points, min, max, AC RMS, crossings (the gated band,
    /// [`Tol::cross`], counted in every window).
    pub n: [usize; 2],
    pub min: [f64; 2],
    pub max: [f64; 2],
    pub rms: [f64; 2],
    pub cross: [usize; 2],
}

/// Per-window metrics of `signal` (lower-case name) in plot `step` of both sides, on the
/// comparison's windows (`None`: the step or the signal is missing on a side).
pub fn window_table(
    lt: &[Wave],
    en: &[Wave],
    step: usize,
    signal: &str,
    tol: &Tol,
) -> Option<Vec<WinRow>> {
    let (a, b) = (lt.get(step)?, en.get(step)?);
    let (xl, xe) = (a.col(signal)?, b.col(signal)?);
    if a.t.len() < 2 || b.t.len() < 2 {
        return None;
    }
    let ta = fmax(a.t[0], b.t[0]);
    let tb = fmin(a.t[a.t.len() - 1], b.t[b.t.len() - 1]);
    let nw = tol.windows.max(1);
    let width = (tb - ta) / nw as f64;
    let floor = signal_floor(signal, &a.t, xl, ta, tb, tol);
    let mut rows = vec![];
    for k in 0..nw {
        let w0 = ta + width * k as f64;
        let w1 = if k + 1 == nw {
            tb
        } else {
            ta + width * (k + 1) as f64
        };
        let (nl, sl) = win_side(&a.t, xl, w0, w1);
        let (ne, se) = win_side(&b.t, xe, w0, w1);
        // the gated band's counts (also in windows the band does not judge)
        let [cl, ce] = cross_counts(tol.cross, tol, floor, w0, w1, [&sl, &se]);
        rows.push(WinRow {
            t0: w0,
            t1: w1,
            n: [nl, ne],
            min: [sl.lo, se.lo],
            max: [sl.hi, se.hi],
            rms: [sl.rms, se.rms],
            cross: [cl as usize, ce as usize],
        });
    }
    Some(rows)
}

impl CrossVar {
    fn add(&mut self, v: XVar, score: f64, t0: f64, cl: f64, ce: f64) {
        let i = v as usize;
        self.judged[i] += 1;
        if score > 1.0 {
            self.flagged[i] += 1;
        }
        if score > self.max_score[i] || self.judged[i] == 1 {
            self.max_score[i] = fmax(self.max_score[i], score);
            self.worst[i] = (t0, cl as usize, ce as usize);
        }
    }
}

fn is_current(name: &str) -> bool {
    name.starts_with('i')
}

/// Compare LTspice's plots `lt` with the engine's `en` (matched by index).
pub fn compare(lt: &[Wave], en: &[Wave], tol: &Tol) -> Report {
    let mut r = Report {
        steps: lt.len().min(en.len()),
        windows: tol.windows,
        ..Report::default()
    };
    if lt.len() != en.len() {
        r.notes.push(format!(
            "step count lt {} en {} (compared {})",
            lt.len(),
            en.len(),
            r.steps
        ));
    }
    let mut all: Vec<Finding> = vec![];
    for (step, (a, b)) in lt.iter().zip(en).enumerate() {
        compare_plot(step, a, b, tol, &mut r, &mut all);
    }
    // keep the TOP highest per kind
    all.sort_by(|x, y| y.score.total_cmp(&x.score));
    let mut per = [0usize; 4];
    for f in all {
        let i = f.kind as usize;
        if per[i] < TOP {
            per[i] += 1;
            r.top.push(f);
        }
    }
    r
}

/// Window `k` of `nw` equal windows over `[ta, tb]` (the last one ends exactly at `tb`).
pub(crate) fn window_bounds(ta: f64, tb: f64, nw: usize, k: usize) -> (f64, f64) {
    let width = (tb - ta) / nw as f64;
    let a = ta + width * k as f64;
    let b = if k + 1 == nw {
        tb
    } else {
        ta + width * (k + 1) as f64
    };
    (a, b)
}

/// Points of the sorted axis `t` in `[a, b)` (`[a, b]` for the last window).
pub(crate) fn count_in(t: &[f64], a: f64, b: f64, last: bool) -> usize {
    let i0 = t.partition_point(|&s| s < a);
    let i1 = if last {
        t.partition_point(|&s| s <= b)
    } else {
        t.partition_point(|&s| s < b)
    };
    i1 - i0
}

/// The point-density score of one window (`None`: LTspice took fewer than `dens_min` points,
/// the window is not judged): LTspice points over `dens_ratio` times the engine's.
pub(crate) fn density_score(nl: usize, ne: usize, tol: &Tol) -> Option<f64> {
    (nl >= tol.dens_min).then(|| nl as f64 / (ne.max(1) as f64 * tol.dens_ratio))
}

fn compare_plot(
    step: usize,
    lt: &Wave,
    en: &Wave,
    tol: &Tol,
    r: &mut Report,
    all: &mut Vec<Finding>,
) {
    if lt.t.len() < 2 || en.t.len() < 2 {
        r.notes.push(format!("step {step}: fewer than 2 points"));
        return;
    }
    let ta = fmax(lt.t[0], en.t[0]);
    let tb = fmin(lt.t[lt.t.len() - 1], en.t[en.t.len() - 1]);
    let lt_end = lt.t[lt.t.len() - 1];
    if tb < lt_end - 1e-9 * lt_end.abs() {
        r.notes.push(format!(
            "step {step}: engine plot ends at {tb:e} (LTspice {lt_end:e})"
        ));
    }
    if tb <= ta {
        return;
    }
    let nw = tol.windows.max(1);
    let width = (tb - ta) / nw as f64;
    let win = |k: usize| window_bounds(ta, tb, nw, k);
    let count = count_in;
    r.points_lt += count(&lt.t, ta, tb, true);
    r.points_en += count(&en.t, ta, tb, true);
    r.points_lt_compressed |= lt.compressed;
    r.points_en_compressed |= en.compressed;
    let mut note = |f: Finding, r: &mut Report| {
        let i = f.kind as usize;
        r.max_score[i] = fmax(r.max_score[i], f.score);
        if f.score > 1.0 {
            r.counts[i] += 1;
            all.push(f);
        }
    };
    // point density (per window, all signals)
    for k in 0..nw {
        let (a, b) = win(k);
        let (nl, ne) = (
            count(&lt.t, a, b, k + 1 == nw),
            count(&en.t, a, b, k + 1 == nw),
        );
        if let Some(score) = density_score(nl, ne, tol) {
            note(
                Finding {
                    kind: Kind::Density,
                    signal: String::new(),
                    step,
                    t0: a,
                    t1: b,
                    score,
                    lt: nl as f64,
                    en: ne as f64,
                },
                r,
            );
        }
    }
    let (mut ncommon, mut nsig) = (0, 0);
    let mut skipped: Vec<String> = vec![];
    for (name, xl) in lt.names.iter().zip(&lt.cols) {
        let Some(xe) = en.col(name) else { continue };
        ncommon += 1;
        // LTspice's own value is not finite (an overflowing expression, a float32 inf): the
        // signal cannot be judged (a note, not a finding)
        if xl.iter().any(|v| !v.is_finite()) {
            skipped.push(name.clone());
            continue;
        }
        nsig += 1;
        let floor = signal_floor(name, &lt.t, xl, ta, tb, tol);
        let dil = tol.dilate * width;
        let mut cv = CrossVar {
            signal: name.clone(),
            step,
            ..CrossVar::default()
        };
        for k in 0..nw {
            let (a, b) = win(k);
            let mk = |kind, score, lt, en| Finding {
                kind,
                signal: name.clone(),
                step,
                t0: a,
                t1: b,
                score,
                lt,
                en,
            };
            // envelope, both directions against the other side's dilated window
            let (ll, lh) = min_max(&lt.t, xl, a, b);
            let (el, eh) = min_max(&en.t, xe, a, b);
            let (dl, dh) = min_max(&lt.t, xl, a - dil, b + dil);
            let (fl, fh) = min_max(&en.t, xe, a - dil, b + dil);
            let ex_en = fmax(fmax(eh - dh, dl - el), 0.0);
            let ex_lt = fmax(fmax(lh - fh, fl - ll), 0.0);
            let excess = fmax(ex_en, ex_lt);
            // allowed excess: a fraction of LTspice's (dilated) span, at least the floor
            let allowed = fmax(floor, tol.env_rel * (dh - dl));
            let score = if excess.is_finite() && allowed.is_finite() {
                excess / allowed
            } else {
                f64::INFINITY
            };
            note(mk(Kind::Envelope, score, excess, allowed), r);
            // AC RMS
            let (ml, rl) = mean_rms(&lt.t, xl, a, b);
            let (me, re) = mean_rms(&en.t, xe, a, b);
            let (big, small) = (fmax(rl, re), fmin(rl, re));
            if big > floor && big - small > floor {
                let q = big / fmax(small, 1e-3 * floor);
                note(mk(Kind::Rms, q.ln() / tol.rms_ratio.ln(), rl, re), r);
            } else {
                note(mk(Kind::Rms, 0.0, rl, re), r);
            }
            // crossings under the gated band (tol.cross); with tol.xvar every variant is also
            // recorded (report-only)
            let sl = WinSide {
                t: &lt.t,
                x: xl,
                mean: ml,
                rms: rl,
                lo: ll,
                hi: lh,
            };
            let se = WinSide {
                t: &en.t,
                x: xe,
                mean: me,
                rms: re,
                lo: el,
                hi: eh,
            };
            for v in XVARS {
                if !(v == tol.cross || tol.xvar) || !cross_judged(v, tol, floor, [&sl, &se]) {
                    continue;
                }
                let [cl, ce] = cross_counts(v, tol, floor, a, b, [&sl, &se]);
                let allowed = fmax(tol.zc_abs, tol.zc_rel * fmax(cl, ce));
                let score = (cl - ce).abs() / allowed;
                if tol.xvar {
                    cv.add(v, score, a, cl, ce);
                }
                if v == tol.cross {
                    note(mk(Kind::Crossings, score, cl, ce), r);
                }
            }
        }
        if tol.xvar {
            r.xvar.push(cv);
        }
    }
    r.signals = r.signals.max(nsig);
    r.common = r.common.max(ncommon);
    if !skipped.is_empty() {
        r.notes.push(format!(
            "step {step}: {} signal(s) not judged (LTspice value not finite): {}",
            skipped.len(),
            skipped.join(" ")
        ));
    }
    if ncommon == 0 {
        r.notes.push(format!("step {step}: no common signal"));
    } else if nsig == 0 {
        r.notes.push(format!(
            "step {step}: no signal judged ({ncommon} common, none with a finite LTspice value)"
        ));
    }
}

#[cfg(test)]
mod tests;

pub mod dens;

pub mod features;
pub mod rawcmp;
pub mod referr;
pub mod stream;

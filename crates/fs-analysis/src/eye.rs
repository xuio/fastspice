//! The `eye` analysis: the eye diagram of a two-level (NRZ) data signal in a transient, its
//! numbers, and a pass / fail mask ([`crate::eye_mask`]).
//!
//! Definitions: the common textbook and oscilloscope ones, stated here exactly; no standard's
//! text. Q factor: N. S. Bergano, F. W. Kerfoot, C. R. Davidson, "Margin measurements in optical
//! amplifier system", IEEE Photon. Technol. Lett. 5 (1993) 304. Levels from the central 20 % of
//! the bit, 3 sigma eye height, crossing percentage, and the eye width between the 3 sigma points
//! of the two crossings: Anritsu application note 11410-00817B and similar instrument notes.
//!
//! The waveform is the straight line between the stored (adaptive) time points, as in
//! [`crate::cycles`]. Every number is an exact integral, crossing or extreme of that line, never a
//! count of samples, so points added on the line change nothing; a coarser time step changes
//! the numbers only by its interpolation error (notice below).
//!
//! # Folding
//!
//! * **Unit interval** UI: 1 / `freq` or `ui`; or the edge spacing of the clock signal (the
//!   least-squares spacing of [`crate::jitter`]); or measured from the data edges (the shortest
//!   run length is taken as one bit, longer ones as its multiples, then the least-squares line of
//!   `jitter`). With `reference` fit a given UI is nominal and the least-squares value is used.
//! * **Cells.** Bit k has the origin T_k: x = (t - T_k) / UI is 0 at the crossing that starts the
//!   bit, 0.5 at the eye centre, 1 at the crossing that ends it. Fixed grid: T_k = t_ref + k UI.
//!   Clock: T_k = c_k - p UI for clock edge c_k, with one phase p for the run (so the data is
//!   timed against each clock edge, as a scope triggered by the clock shows it; clock jitter
//!   common to both cancels). The phase (t_ref or p) makes the mean of all data crossings x = 0.
//! * Each bit draws its trace over x in [-0.5, 1.5] (2 UI, as on a scope: every instant is in two
//!   traces); only bits whose whole trace lies in the window count.
//!
//! # Numbers
//!
//! * **Bits**: 1 when the waveform is above `threshold` at x = 0.5 (`level`, default the
//!   midpoint of the range over the last half of the window), else 0.
//! * **Level 1 / level 0**: the time average over the central 20 % of the bit (x in
//!   [0.4, 0.6]) over all 1 / 0 bits; sigma1 / sigma0 the standard deviation there (over time
//!   and bits, so noise and intersymbol interference together). **Amplitude** = level 1 -
//!   level 0.
//! * **Eye height** = (level 1 - 3 sigma1) - (level 0 + 3 sigma0). **Q** = (level 1 - level 0) /
//!   (sigma1 + sigma0).
//! * **Crossing**: where the mean rising trace (average over all 0-to-1 bit boundaries) and the
//!   mean falling trace meet; its level, also in percent of the amplitude above level 0.
//! * **Jitter** at the crossing: of the times (against T_k) at which the bit boundaries cross
//!   the crossing level (the edges of `jitter`, same hysteresis): standard deviation (1 / N) and
//!   peak-peak. **Eye width** = UI - 6 x RMS jitter.
//! * **Opening** (the measured inner eye, no statistics): height = lowest 1 - highest 0 at x =
//!   `sample` (default 0.5); width = UI - peak-peak jitter. It is the worst case of the bits seen,
//!   not of all patterns.
//! * **Rise / fall time**: per edge from the last time below `rise` lo percent of the amplitude
//!   to the first time above hi percent (default 20 to 80), averaged over the edges that
//!   reach both within one UI of the crossing.
//! * **Density** grid: per time bin (2 UI) and level bin the fraction of the time the traces
//!   spend in it, exact for the straight lines; a time bin sums to 1.
//!
//! # Equaliser
//!
//! With `ctle` and / or `dfe` ([`crate::equalizer`], the user's settings, off by default) all of
//! this is measured on the equalised waveform: the CTLE output from its first point on, then
//! the DFE on the grid found from the CTLE output. With a DFE the bits are its decisions, taken at
//! `sample` instead of the eye centre. Its feedback switches at the bit start, so a crossing there
//! is the feedback's: no crossing, jitter, rise / fall time and 6 sigma width; the opening
//! width is the time around the sampling point, inside the bit, in which every bit is on
//! its side of the threshold.
//!
//! # Safety rules
//!
//! The signal fails with the reason: constant, fewer than 3 edges, fewer than [`MIN_BITS`] bits,
//! no 1 or no 0, a measured UI the edges do not fit, edges without a common phase on the grid
//! ([`PHASE_MIN`]). Null with a notice: height, Q and opening when a bit is within the hysteresis
//! of the threshold at the eye centre (it cannot be decided: the eye is closed there), widths
//! and jitter when a bit boundary does not have exactly the one crossing its bits need, any
//! height or width that is not positive (closed eye), Q without any spread. Bits are the decided
//! ones: the analysis does not know the sent pattern, so it reports no bit errors.

use crate::cycles::{clip_window, metrics, value_at};
use crate::equalizer::{self as eq, Ctle, DfeResult};
use crate::eye_mask::{Mask, MaskResult, Piece};
use crate::input::{RunSet, check_axis, first_non_finite};
use crate::jitter::{
    self, DATA_TIE_LIMIT, Edge, Edges, INTERP_NOTICE, JitterOptions, Reference, Stats, edges,
    interp_error,
};
use crate::json::{self, Obj};
use crate::settle::SettleOptions;
use crate::{Run, Signal};
use std::fmt::Write as _;

/// Fewest bits of an eye.
pub const MIN_BITS: usize = 10;
/// Most bits of one signal and run (a mistyped bit rate must not exhaust the memory).
pub const MAX_BITS: f64 = 1e7;
/// Smallest resultant length |mean exp(2 pi i x)| of the edge phases: 1 for edges on the grid,
/// about 0 for a wrong bit rate; 0.5 is a Gaussian jitter of 0.19 UI RMS (a closed eye).
pub const PHASE_MIN: f64 = 0.5;
/// Half width of the level window around the eye centre (UI): the central 20 %.
pub const LEVEL_HALF: f64 = 0.1;
/// A spread below this fraction of the amplitude is rounding: no Q.
pub const Q_FLOOR: f64 = 1e-12;
/// Default grid: time bins (2 UI) x level bins.
pub const DEFAULT_BINS: (usize, usize) = (200, 100);
/// Default size guard (values of the grids of all runs and signals), as `stft`.
pub const DEFAULT_MAX_CELLS: usize = 4_194_304;

const TWO_PI: f64 = 2.0 * std::f64::consts::PI;

/// Options of the `eye` analysis.
#[derive(Debug, Clone, PartialEq)]
pub struct EyeOptions {
    /// The data signals (trace names, case-insensitive), each its own eye.
    pub signals: Vec<String>,
    /// Bit rate (excludes `ui` and `clock`).
    pub freq: Option<f64>,
    /// Unit interval in s.
    pub ui: Option<f64>,
    /// With a given UI: fixed (default), or nominal and fitted.
    pub reference: Option<Reference>,
    /// Trigger on the edges of this signal, one per bit.
    pub clock: Option<String>,
    /// Clock edges used (default rising; both for a clock of half the bit rate).
    pub edges: Option<Edges>,
    /// Decision threshold and hysteresis of the data (None: the `jitter` defaults).
    pub level: Option<f64>,
    pub hyst: Option<f64>,
    /// Sampling point of the opening (UI, inside 0 to 1).
    pub sample: f64,
    /// The user's equaliser: CTLE, and the taps of the DFE (empty: none).
    pub ctle: Option<Ctle>,
    pub dfe: Vec<f64>,
    /// Rise / fall time thresholds in percent of the amplitude.
    pub rise: (f64, f64),
    /// Time bins (over 2 UI) and level bins of the density grid.
    pub bins: (usize, usize),
    /// Level range of the grid (None: the trace's range plus 10 % on both sides).
    pub range: Option<(f64, f64)>,
    /// Compute the density grid.
    pub grid: bool,
    pub max_cells: usize,
    /// The mask, its file name (echoed), and a margin (percent) instead of the file's.
    pub mask: Option<Mask>,
    pub mask_name: Option<String>,
    pub margin: Option<f64>,
    /// Start at the settle time of the clock (without `clock`: of the signal), as `jitter`.
    pub settle: Option<SettleOptions>,
    pub from: Option<f64>,
    pub to: Option<f64>,
}

impl Default for EyeOptions {
    fn default() -> Self {
        EyeOptions {
            signals: vec![],
            freq: None,
            ui: None,
            reference: None,
            clock: None,
            edges: None,
            level: None,
            hyst: None,
            sample: 0.5,
            ctle: None,
            dfe: vec![],
            rise: (20.0, 80.0),
            bins: DEFAULT_BINS,
            range: None,
            grid: true,
            max_cells: DEFAULT_MAX_CELLS,
            mask: None,
            mask_name: None,
            margin: None,
            settle: None,
            from: None,
            to: None,
        }
    }
}

impl EyeOptions {
    /// Checks the option values (the CLI reports a failure as a usage error).
    pub fn validate(&self) -> Result<(), String> {
        if self.signals.is_empty() {
            return Err("no signal given (--signal)".into());
        }
        for (v, n) in [(self.freq, "--freq"), (self.ui, "--ui")] {
            if let Some(v) = v {
                if !(v.is_finite() && v > 0.0 && (1.0 / v).is_finite()) {
                    return Err(format!("{n} {v}: need a positive value"));
                }
            }
        }
        let given = self.freq.is_some() || self.ui.is_some();
        if self.freq.is_some() && self.ui.is_some() {
            return Err("--freq and --ui exclude each other (ui = 1 / freq)".into());
        }
        if self.clock.is_some() && given {
            return Err(
                "--clock gives the unit interval (one clock edge per bit): it excludes --freq and \
                 --ui"
                    .into(),
            );
        }
        if self.edges.is_some() && self.clock.is_none() {
            return Err("--edges picks the edges of the --clock signal: it needs --clock".into());
        }
        if self.reference.is_some() && !given {
            return Err("--ref needs --freq or --ui (without them the UI is always fitted)".into());
        }
        if let Some(l) = self.level {
            if !l.is_finite() {
                return Err(format!("--level {l}: need a finite value"));
            }
        }
        if let Some(h) = self.hyst {
            if !(h.is_finite() && h >= 0.0) {
                return Err(format!("--hyst {h}: need a finite value >= 0"));
            }
        }
        if !(self.sample > 0.0 && self.sample < 1.0) {
            return Err(format!(
                "--sample {}: need a point inside the bit, 0 to 1 UI (0.5 is the eye centre)",
                self.sample
            ));
        }
        if let Some(c) = &self.ctle {
            c.shape()?;
        }
        if !self.dfe.is_empty() {
            eq::check_taps(&self.dfe)?;
        }
        let (a, b) = self.rise;
        if !(a > 0.0 && a < b && b < 100.0) {
            return Err(format!(
                "--rise-levels {a},{b}: need 0 < LO < HI < 100 (percent)"
            ));
        }
        let ok = |n: usize| (1..=100_000).contains(&n);
        if !(ok(self.bins.0) && ok(self.bins.1)) {
            return Err(format!(
                "--bins {},{}: need 1 to 100000 each",
                self.bins.0, self.bins.1
            ));
        }
        if let Some((l, h)) = self.range {
            if !(l.is_finite() && h.is_finite() && l < h) {
                return Err(format!("--range {l},{h}: need LO < HI"));
            }
        }
        if let Some(m) = self.margin {
            if self.mask.is_none() {
                return Err("--margin needs --mask".into());
            }
            crate::eye_mask::check_margin(m).map_err(|e| format!("--margin: {e}"))?;
        }
        if let (Some(f), Some(t)) = (self.from, self.to) {
            if t <= f {
                return Err(format!("--to {t:e} is not after --from {f:e}"));
            }
        }
        if let Some(s) = &self.settle {
            let mut s = s.clone();
            s.signals = self.signals.clone();
            s.validate()?;
        }
        Ok(())
    }

    /// The waveform is equalised.
    pub fn equalized(&self) -> bool {
        self.ctle.is_some() || !self.dfe.is_empty()
    }

    fn ctle_shape(&self) -> Option<eq::CtleShape> {
        self.ctle.and_then(|c| c.shape().ok())
    }

    fn given_ui(&self) -> Option<f64> {
        self.ui.or(self.freq.map(|f| 1.0 / f))
    }

    fn reference(&self) -> Reference {
        self.reference.unwrap_or(if self.given_ui().is_some() {
            Reference::Fixed
        } else {
            Reference::Fit
        })
    }
}

/// The clock a signal was triggered on.
#[derive(Debug, Clone, PartialEq)]
pub struct ClockInfo {
    pub name: String,
    pub edges: usize,
    /// Position of the clock edge in the bit (UI, 0 to 1).
    pub edge_ui: f64,
    /// RMS time interval error of the clock's own edges (`jitter`).
    pub tie_rms: f64,
}

/// Mean 20-80 % (or as set) edge time.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EdgeTime {
    /// None when no edge reaches both levels.
    pub mean: Option<f64>,
    pub count: usize,
    /// Edges that do not reach both levels within one UI.
    pub skipped: usize,
}

/// The density grid (time-major).
#[derive(Debug, Clone, PartialEq)]
pub struct Grid {
    pub lo: f64,
    pub hi: f64,
    pub density: Vec<f64>,
}

/// The eye of one signal of one run.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SignalEye {
    pub name: String,
    pub unit: String,
    pub error: Option<String>,
    pub t0: Option<f64>,
    pub t1: Option<f64>,
    pub settle_time: Option<f64>,
    pub ui: Option<f64>,
    pub clock: Option<ClockInfo>,
    /// Time of the first bit's starting crossing (x = 0).
    pub t_ref: Option<f64>,
    pub threshold: Option<f64>,
    pub hyst: Option<f64>,
    pub ones: usize,
    pub zeros: usize,
    /// Bit boundaries 0 to 1 / 1 to 0.
    pub rising: usize,
    pub falling: usize,
    pub level1: Option<f64>,
    pub level0: Option<f64>,
    pub sigma1: Option<f64>,
    pub sigma0: Option<f64>,
    pub height: Option<f64>,
    pub width: Option<f64>,
    pub q: Option<f64>,
    pub crossing: Option<f64>,
    pub jitter_rms: Option<f64>,
    pub jitter_pkpk: Option<f64>,
    pub rise: Option<EdgeTime>,
    pub fall: Option<EdgeTime>,
    /// Lowest 1 and highest 0 at the sampling point.
    pub low1: Option<f64>,
    pub high0: Option<f64>,
    pub open_height: Option<f64>,
    pub open_width: Option<f64>,
    pub interp_err: Option<f64>,
    /// What the DFE did (with `dfe`).
    pub dfe: Option<DfeResult>,
    pub mask: Option<MaskResult>,
    pub grid: Option<Grid>,
}

impl SignalEye {
    pub fn bits(&self) -> usize {
        self.ones + self.zeros
    }
    pub fn amplitude(&self) -> Option<f64> {
        Some(self.level1? - self.level0?)
    }
    /// The measured inner eye is open in both directions.
    pub fn open(&self) -> bool {
        self.error.is_none() && self.open_height.is_some() && self.open_width.is_some()
    }
}

/// One run.
#[derive(Debug, Clone, PartialEq)]
pub struct RunEye {
    pub step: usize,
    pub label: Option<String>,
    pub signals: Vec<SignalEye>,
    pub error: Option<String>,
    pub notices: Vec<String>,
}

impl RunEye {
    pub fn ok(&self) -> bool {
        self.error.is_none()
            && !self.signals.is_empty()
            && self.signals.iter().all(|s| s.error.is_none())
    }
}

/// The report of the `eye` analysis.
#[derive(Debug, Clone, PartialEq)]
pub struct EyeReport {
    pub source: String,
    pub options: EyeOptions,
    pub runs: Vec<RunEye>,
}

/// The unit interval from data edges: the shortest run length is one bit (the intervals within
/// 1.5 x the shortest, averaged), then from the shortest interval to the longest each is counted
/// in bits with the mean so far. None when nothing can be counted.
fn measure_ui(t: &[f64]) -> Option<(f64, bool)> {
    let mut d: Vec<f64> = t.windows(2).map(|w| w[1] - w[0]).collect();
    d.sort_by(f64::total_cmp);
    let first = *d.first()?;
    if first <= 0.0 {
        return None;
    }
    let n0 = d.partition_point(|&v| v <= 1.5 * first);
    let mut ui = d[..n0].iter().sum::<f64>() / n0 as f64;
    let (mut s, mut k) = (0.0, 0.0);
    for &v in &d {
        let n = (v / ui).round();
        s += v;
        k += if n < 1.0 { 1.0 } else { n };
        ui = s / k;
    }
    Some((ui, n0 == d.len()))
}

/// Mean phase of positions `x` (UI, any integer part): (phase in (-0.5, 0.5], resultant length).
/// The circular mean picks the branch, the mean about it the value.
fn phase(x: &[f64]) -> (f64, f64) {
    let (mut c, mut s) = (0.0, 0.0);
    for &v in x {
        let a = TWO_PI * (v - v.round());
        c += fs_libm::cos(a);
        s += fs_libm::sin(a);
    }
    let n = x.len() as f64;
    let r = (c * c + s * s).sqrt() / n;
    let p = fs_libm::atan2(s, c) / TWO_PI;
    let d = x
        .iter()
        .map(|&v| {
            let e = v - v.round() - p;
            e - e.round()
        })
        .sum::<f64>()
        / n;
    (p + d, r)
}

/// Index of the value of the ascending `v` nearest to `t`.
fn nearest(v: &[f64], t: f64) -> usize {
    let i = v.partition_point(|&c| c < t);
    if i == 0 {
        0
    } else if i >= v.len() || t - v[i - 1] <= v[i] - t {
        i - 1
    } else {
        i
    }
}

/// Where the bit origins come from.
enum Trigger {
    /// T_k = t_ref + k UI.
    Fixed(f64),
    /// T_k = c_k + p UI.
    Clock(Vec<f64>, f64),
}

impl Trigger {
    /// The origins of the bits whose whole 2 UI trace is in [lo, hi].
    fn cells(&self, ui: f64, lo: f64, hi: f64) -> Vec<f64> {
        // a relative slack so a window of exactly n traces holds n
        let (a, b) = (lo + 0.5 * ui - 1e-9 * ui, hi - 1.5 * ui + 1e-9 * ui);
        match self {
            Trigger::Fixed(r) => {
                let k0 = ((a - r) / ui).ceil();
                let k1 = ((b - r) / ui).floor();
                if k1 < k0 {
                    return vec![];
                }
                (0..=(k1 - k0) as usize)
                    .map(|k| r + (k0 + k as f64) * ui)
                    .collect()
            }
            Trigger::Clock(c, p) => c
                .iter()
                .map(|&c| c + p * ui)
                .filter(|&t| t >= a && t <= b)
                .collect(),
        }
    }
}

/// Calls `f(t0, v0, t1, v1)` for the straight pieces of the waveform over [a, b].
pub(crate) fn pieces(x: &[f64], y: &[f64], a: f64, b: f64, mut f: impl FnMut(f64, f64, f64, f64)) {
    let i0 = x.partition_point(|&v| v <= a);
    let i1 = x.partition_point(|&v| v < b);
    let (mut pt, mut pv) = (a, value_at(x, y, a));
    for i in i0..i1 {
        f(pt, pv, x[i], y[i]);
        (pt, pv) = (x[i], y[i]);
    }
    f(pt, pv, b, value_at(x, y, b));
}

/// First time after `t0` (up to `t1`) at which the waveform, not yet there at `t0`, reaches
/// `level` going `up` or down.
fn reach(x: &[f64], y: &[f64], (t0, t1): (f64, f64), level: f64, up: bool) -> Option<f64> {
    let there = |v: f64| if up { v >= level } else { v <= level };
    let (mut pt, mut pv) = (t0, value_at(x, y, t0));
    if there(pv) {
        return None;
    }
    for i in x.partition_point(|&v| v <= t0)..x.len() {
        if there(y[i]) {
            let t = pt + (x[i] - pt) * ((level - pv) / (y[i] - pv));
            return (t <= t1).then_some(t);
        }
        (pt, pv) = (x[i], y[i]);
        if pt > t1 {
            return None;
        }
    }
    None
}

/// Last time before `t1` (down to `t0`) at which the waveform, no longer there at `t1`, was at
/// `level`, coming from below (`up`) or above.
fn leave(x: &[f64], y: &[f64], (t0, t1): (f64, f64), level: f64, up: bool) -> Option<f64> {
    let there = |v: f64| if up { v <= level } else { v >= level };
    let (mut pt, mut pv) = (t1, value_at(x, y, t1));
    if there(pv) {
        return None;
    }
    for i in (0..x.partition_point(|&v| v < t1)).rev() {
        if there(y[i]) {
            let t = x[i] + (pt - x[i]) * ((level - y[i]) / (pv - y[i]));
            return (t >= t0).then_some(t);
        }
        (pt, pv) = (x[i], y[i]);
        if pt < t0 {
            return None;
        }
    }
    None
}

/// x (UI) where the mean rising and the mean falling trace meet, and that level. `rise` /
/// `fall`: the origins of the boundaries; the rising mean is below the falling one at -0.5 and
/// above it at 0.5 (bits decided there), so a crossing exists: regula falsi (Illinois).
fn crossing(x: &[f64], y: &[f64], ui: f64, rise: &[f64], fall: &[f64]) -> (f64, f64) {
    let mean = |v: &[f64], u: f64| {
        v.iter().map(|&t| value_at(x, y, t + u * ui)).sum::<f64>() / v.len() as f64
    };
    let at = |u: f64| {
        let (r, f) = (mean(rise, u), mean(fall, u));
        (r - f, 0.5 * (r + f))
    };
    let (mut a, mut b) = (-0.5, 0.5);
    let (mut ga, mut gb) = (at(a).0, at(b).0);
    let (mut u, mut v) = (0.0, at(0.0).1);
    let (mut side, mut last) = (0, f64::INFINITY);
    for _ in 0..100 {
        u = (a * gb - b * ga) / (gb - ga);
        if !(u > a && u < b) {
            u = 0.5 * (a + b);
        }
        let (g, m) = at(u);
        v = m;
        let still = (u - last).abs() < 1e-15;
        last = u;
        if g == 0.0 || still {
            break;
        }
        if g < 0.0 {
            (a, ga) = (u, g);
            if side == -1 {
                gb *= 0.5;
            }
            side = -1;
        } else {
            (b, gb) = (u, g);
            if side == 1 {
                ga *= 0.5;
            }
            side = 1;
        }
    }
    (u, v)
}

/// The density grid over all traces (module docs); also the fraction outside the level range.
fn density(
    x: &[f64],
    y: &[f64],
    cells: &[f64],
    ui: f64,
    (nt, nl): (usize, usize),
    (lo, hi): (f64, f64),
) -> (Vec<f64>, f64) {
    let mut g = vec![0.0; nt * nl];
    let mut outside = 0.0;
    let (wt, wl) = (2.0 / nt as f64, (hi - lo) / nl as f64);
    // adds the time `d` of a line from level position p to q (in bins) to time bin `i`
    let mut add = |i: usize, d: f64, p: f64, q: f64| {
        let (p, q) = if p <= q { (p, q) } else { (q, p) };
        let top = nl as f64;
        if q < 0.0 || p > top {
            outside += d;
            return;
        }
        if q == p {
            let j = p.floor() as usize;
            g[i * nl + if j < nl { j } else { nl - 1 }] += d;
            return;
        }
        let per = d / (q - p);
        if p < 0.0 {
            outside += -p * per;
        }
        if q > top {
            outside += (q - top) * per;
        }
        let (p, q) = (if p < 0.0 { 0.0 } else { p }, if q > top { top } else { q });
        let mut j = p.floor() as usize;
        let mut a = p;
        while j < nl && a < q {
            let e = (j + 1) as f64;
            let b = if e < q { e } else { q };
            g[i * nl + j] += (b - a) * per;
            a = b;
            j += 1;
        }
    };
    for &t in cells {
        let (a, b) = (t - 0.5 * ui, t + 1.5 * ui);
        pieces(x, y, a, b, |t0, v0, t1, v1| {
            if t1 <= t0 {
                return;
            }
            // positions in time bins and level bins
            let (p0, p1) = ((t0 - a) / ui / wt, (t1 - a) / ui / wt);
            let (l0, l1) = ((v0 - lo) / wl, (v1 - lo) / wl);
            let level = |p: f64| l0 + (l1 - l0) * ((p - p0) / (p1 - p0));
            let mut i = p0.floor() as usize;
            let (mut pa, mut la) = (p0, l0);
            while pa < p1 {
                let e = (i + 1) as f64;
                let last = e >= p1 || i + 1 >= nt;
                let (pb, lb) = if last { (p1, l1) } else { (e, level(e)) };
                add(if i < nt { i } else { nt - 1 }, pb - pa, la, lb);
                (pa, la) = (pb, lb);
                i += 1;
            }
        });
    }
    let n = cells.len() as f64;
    for v in &mut g {
        *v /= n;
    }
    (g, outside / (n * nt as f64))
}

/// Analyses one signal of a run; notices go to `notices`.
fn analyze_signal(
    run: &Run,
    sig: &Signal,
    clock: Option<&Signal>,
    o: &EyeOptions,
    notices: &mut Vec<String>,
) -> SignalEye {
    let mut r = SignalEye {
        name: sig.name.clone(),
        unit: sig.unit.clone(),
        ..SignalEye::default()
    };
    let equalized = o.ctle.map(|c| after_ctle(run, sig, &c, o));
    let done = match &equalized {
        None => measure(run, sig, (run, clock), o, &mut r, notices),
        Some(Ok(e)) => measure(e, &e.signals[0], (run, clock), o, &mut r, notices),
        Some(Err(e)) => Err(e.clone()),
    };
    match done {
        Ok(()) => {}
        Err(e) => r.error = Some(e),
    }
    r
}

fn check_points(x: &[f64], y: &[f64]) -> Result<(), String> {
    if y.len() != x.len() {
        return Err(format!("{} points, the time axis {}", y.len(), x.len()));
    }
    match first_non_finite(y) {
        Some(i) => Err(format!("not finite at point {i} (t = {:e})", x[i])),
        None => Ok(()),
    }
}

/// The run with the CTLE output of `sig` as its only signal.
fn after_ctle(run: &Run, sig: &Signal, c: &Ctle, o: &EyeOptions) -> Result<Run, String> {
    check_points(&run.x, &sig.y)?;
    let window = clip_window(&run.x, o.from, o.to)?;
    let (x, y) = eq::ctle(&run.x, &sig.y, &c.shape()?, window)?;
    Ok(Run {
        step: run.step,
        label: run.label.clone(),
        x,
        signals: vec![Signal {
            name: sig.name.clone(),
            unit: sig.unit.clone(),
            y,
        }],
    })
}

/// `sig` of `run`; the clock is a signal of its own run (it is not equalised).
fn measure(
    run: &Run,
    sig: &Signal,
    (clock_run, clock): (&Run, Option<&Signal>),
    o: &EyeOptions,
    r: &mut SignalEye,
    notices: &mut Vec<String>,
) -> Result<(), String> {
    let (x, y) = (&run.x[..], &sig.y[..]);
    let name = &sig.name;
    check_points(x, y)?;
    let (mut lo, hi) = clip_window(x, o.from, o.to)?;
    // the clock's edges, spacing and settle time from the jitter analysis of the clock
    let clk = match clock {
        None => None,
        Some(c) => {
            let jo = JitterOptions {
                signals: vec![c.name.clone()],
                edges: Some(o.edges.unwrap_or(Edges::Rising)),
                settle: o.settle.clone(),
                from: o.from,
                to: o.to,
                series: true,
                ..JitterOptions::default()
            };
            let j = jitter::analyze_signal(clock_run, c, &jo, &mut vec![]);
            if let Some(e) = j.error {
                return Err(format!("clock {}: {e}", c.name));
            }
            let (Some(tie), Some((t, _))) = (j.tie, j.series) else {
                return Err(format!("clock {}: no edges", c.name));
            };
            r.settle_time = j.settle_time;
            if let Some(t0) = j.t0 {
                lo = t0;
            }
            Some((c.name.clone(), t, tie, j.interp_err.unwrap_or(0.0)))
        }
    };
    if let (Some(so), None) = (&o.settle, &clk) {
        let t = jitter::settle_start(run, sig, so, (o.level, o.hyst), (lo, hi)).map_err(|why| {
            format!(
                "not settled ({why}): no eye of a start-up transient (a data signal is not \
                 periodic: give --from, or --clock to judge the clock)"
            )
        })?;
        r.settle_time = Some(t);
        if t > lo {
            lo = t;
        }
    }
    (r.t0, r.t1) = (Some(lo), Some(hi));
    let (thr, hyst) = match (o.level, o.hyst) {
        (Some(l), Some(h)) => (l, h),
        (l, h) => {
            let (dl, dh) = jitter::default_level(x, y, lo, hi).ok_or_else(|| {
                format!(
                    "no edges: the signal is constant ({:e}) over the last half of the window",
                    value_at(x, y, hi)
                )
            })?;
            (l.unwrap_or(dl), h.unwrap_or(dh))
        }
    };
    (r.threshold, r.hyst) = (Some(thr), Some(hyst));
    let times = |v: &[Edge]| -> Vec<f64> { v.iter().map(|e| e.t).collect() };
    let t = times(&edges(x, y, lo, hi, thr, hyst));
    if t.len() < 3 {
        return Err(format!(
            "too few edges: {} crossing(s) of level {thr:e} (hysteresis {hyst:e}) in the window, \
             need 3",
            t.len()
        ));
    }
    // the unit interval
    let ui = match (&clk, o.given_ui()) {
        (Some((_, _, tie, _)), _) => tie.spacing,
        (None, given) => {
            let nominal = match given {
                Some(u) => u,
                None => {
                    let (u, single) = measure_ui(&t)
                        .ok_or("the unit interval cannot be measured: give --freq")?;
                    notices.push(format!(
                        "{name}: unit interval measured from the edges, {u:e} s ({:e} bit/s): the \
                         shortest run is taken as one bit{}; give --freq when the bit rate is known",
                        1.0 / u,
                        if single {
                            " and every run has that length, so the bit rate may be a multiple"
                        } else {
                            ""
                        }
                    ));
                    u
                }
            };
            if o.reference() == Reference::Fixed {
                nominal
            } else {
                let u: Vec<f64> = t.iter().map(|&v| v - t[0]).collect();
                let k = jitter::data_indices(&t, nominal)?;
                let (a, s) = jitter::fit_line(&k, &u, None);
                let worst = k
                    .iter()
                    .zip(&u)
                    .map(|(&k, &u)| (u - (a + s * k)).abs())
                    .fold(0.0, |m, d| if d > m { d } else { m });
                if given.is_none() && worst > DATA_TIE_LIMIT * s {
                    return Err(format!(
                        "the unit interval cannot be measured: an edge is {worst:e} s off the \
                         fitted grid of {s:e} s (more than {DATA_TIE_LIMIT} UI): give --freq"
                    ));
                }
                s
            }
        }
    };
    if !(ui.is_finite() && ui > 0.0) {
        return Err(format!("no unit interval ({ui:e} s)"));
    }
    if (hi - lo) / ui > MAX_BITS {
        return Err(format!(
            "the window holds {:e} UI of {ui:e} s, at most {MAX_BITS:e}: check --freq / --ui",
            (hi - lo) / ui
        ));
    }
    r.ui = Some(ui);
    // the phase: mean data crossing at x = 0
    let no_phase = |q: f64| {
        format!(
            "the edges have no common phase on a grid of {ui:e} s (resultant {q:.2}, need \
             {PHASE_MIN}): a wrong bit rate, or an eye closed by jitter"
        )
    };
    let mut trig = match &clk {
        None => {
            let u: Vec<f64> = t.iter().map(|&v| (v - lo) / ui).collect();
            let (p, q) = phase(&u);
            if q < PHASE_MIN {
                return Err(no_phase(q));
            }
            Trigger::Fixed(lo + p * ui)
        }
        Some((_, c, _, _)) => {
            let u: Vec<f64> = t.iter().map(|&v| (v - c[nearest(c, v)]) / ui).collect();
            let (p, q) = phase(&u);
            if q < PHASE_MIN {
                return Err(no_phase(q));
            }
            Trigger::Clock(c.clone(), p)
        }
    };
    let few = |n: usize| {
        format!("too few bits: {n} whole 2 UI traces of UI {ui:e} s in the window, need {MIN_BITS}")
    };
    let bit = |t: f64| value_at(x, y, t) > thr;
    // origins of the 0 to 1 and the 1 to 0 boundaries
    let boundaries = |cells: &[f64]| -> (Vec<f64>, Vec<f64>) {
        let (mut up, mut down) = (vec![], vec![]);
        for &c in cells {
            match (bit(c - 0.5 * ui), bit(c + 0.5 * ui)) {
                (false, true) => up.push(c),
                (true, false) => down.push(c),
                _ => {}
            }
        }
        (up, down)
    };
    let mut cells = trig.cells(ui, lo, hi);
    if cells.len() < MIN_BITS {
        return Err(few(cells.len()));
    }
    let (up, down) = boundaries(&cells);
    // the crossing level, and the grid moved to the mean crossing of that level
    let mut at_cross: Vec<Edge> = vec![];
    if up.is_empty() || down.is_empty() {
        if o.dfe.is_empty() {
            notices.push(format!(
                "{name}: no crossing, jitter or width: {} rising and {} falling bit boundaries",
                up.len(),
                down.len()
            ));
        }
    } else {
        let (_, yc) = crossing(x, y, ui, &up, &down);
        r.crossing = Some(yc);
        at_cross = edges(x, y, lo, hi, yc, hyst);
        let u: Vec<f64> = at_cross
            .iter()
            .map(|e| (e.t - cells[nearest(&cells, e.t)]) / ui)
            .filter(|u| u.abs() <= 0.5)
            .collect();
        if !u.is_empty() {
            let d = u.iter().sum::<f64>() / u.len() as f64;
            match &mut trig {
                Trigger::Fixed(t) => *t += d * ui,
                Trigger::Clock(_, p) => *p += d,
            }
            cells = trig.cells(ui, lo, hi);
            if cells.len() < MIN_BITS {
                return Err(few(cells.len()));
            }
        }
    }
    // the DFE on this grid: from here on its output, its bits and the cells of the eye
    let fed;
    let (mut x, mut y) = (x, y);
    let mut decided: Option<Vec<bool>> = None;
    if !o.dfe.is_empty() {
        let v: Vec<f64> = cells
            .iter()
            .map(|&c| value_at(x, y, c + o.sample * ui))
            .collect();
        let d = eq::decide(&v, thr, &o.dfe).map_err(|e| match e {
            eq::Lost::Holds => {
                "the DFE decisions never become independent of the unknown bits before the window: \
                 the taps are too large for the signal (or --level is off), the feedback holds itself"
            }
            eq::Lost::TooMany => {
                "it cannot be shown that the DFE decisions become independent of the unknown bits \
                 before the window: too many histories are left (many taps, large for the signal)"
            }
        })?;
        if cells.len() < d.first + MIN_BITS {
            return Err(format!(
                "too few bits: {} in the window, {} of them bring the DFE in step, need \
                 {MIN_BITS} more",
                cells.len(),
                d.first
            ));
        }
        fed = eq::feed_back(x, y, &cells, ui, &d);
        (x, y) = (&fed.0, &fed.1);
        let at = |k: usize| cells[k] + o.sample * ui;
        let margin = |k: usize| (v[k] - d.feedback[k] - thr).abs();
        let eye = d.first..cells.len();
        let weak = || eye.clone().filter(|&k| margin(k) <= hyst);
        let least = eye
            .clone()
            .reduce(|a, b| if margin(b) < margin(a) { b } else { a })
            .unwrap_or(d.first);
        r.dfe = Some(DfeResult {
            start: cells[d.first],
            lead_in: d.first,
            changed: eye.clone().filter(|&k| (v[k] > thr) != d.ones[k]).count(),
            weak: weak().count(),
            weak_first: weak().next().map(at),
            min_margin: margin(least),
            min_margin_t: at(least),
        });
        // the crossing level only placed the grid
        r.crossing = None;
        notices.push(format!(
            "{name}: with a DFE there is no crossing, jitter, rise / fall time or 6 sigma width (the \
             feedback switches at the bit start); the opening width is the time around the sampling \
             point in which every bit is on its side of the threshold"
        ));
        for w in d.ones[d.first - 1..].windows(2) {
            r.rising += usize::from(!w[0] && w[1]);
            r.falling += usize::from(w[0] && !w[1]);
        }
        decided = Some(d.ones[d.first..].to_vec());
        cells.drain(..d.first);
    }
    let (x, y) = (x, y);
    let bit = |t: f64| value_at(x, y, t) > thr;
    r.t_ref = Some(cells[0]);
    if let (Trigger::Clock(_, p), Some((n, c, tie, _))) = (&trig, &clk) {
        let e = -p;
        r.clock = Some(ClockInfo {
            name: n.clone(),
            edges: c.len(),
            edge_ui: e - e.floor(),
            tie_rms: tie.rms,
        });
    }
    let ones = match decided {
        Some(d) => d,
        None => {
            let (up, down) = boundaries(&cells);
            (r.rising, r.falling) = (up.len(), down.len());
            cells.iter().map(|&c| bit(c + 0.5 * ui)).collect()
        }
    };
    r.ones = ones.iter().filter(|&&b| b).count();
    r.zeros = ones.len() - r.ones;
    if r.ones == 0 || r.zeros == 0 {
        return Err(format!(
            "only {} bits at the eye centre (threshold {thr:e}): no eye",
            if r.ones == 0 { "0" } else { "1" }
        ));
    }
    // levels: time averages over the central 20 %
    let window = |c: f64| (c + (0.5 - LEVEL_HALF) * ui, c + (0.5 + LEVEL_HALF) * ui);
    let level = |want: bool, n: usize| {
        let of = |v: &[f64], f: fn(crate::CycleMetrics) -> f64| {
            let mut s = 0.0;
            for (&c, _) in cells.iter().zip(&ones).filter(|(_, b)| **b == want) {
                let (a, b) = window(c);
                s += f(metrics(x, v, a, b));
            }
            s / n as f64
        };
        let mean = of(y, |m| m.mean);
        // about the mean, so a small spread keeps its digits
        let d: Vec<f64> = y.iter().map(|&v| v - mean).collect();
        (mean, of(&d, |m| m.rms * m.rms).sqrt())
    };
    let (l1, s1) = level(true, r.ones);
    let (l0, s0) = level(false, r.zeros);
    (r.level1, r.level0, r.sigma1, r.sigma0) = (Some(l1), Some(l0), Some(s1), Some(s0));
    let amp = l1 - l0;
    // vertical numbers
    let undecided = match &r.dfe {
        Some(d) => d.weak,
        None => cells
            .iter()
            .filter(|&&c| (value_at(x, y, c + 0.5 * ui) - thr).abs() <= hyst)
            .count(),
    };
    if let (true, Some(d)) = (undecided > 0, &r.dfe) {
        notices.push(format!(
            "{name}: eye closed: {undecided} DFE decision(s) within the hysteresis {hyst:e} of the \
             level {thr:e}, the first at t = {:e}: they may be wrong, and one wrong decision moves \
             a later bit by up to {:e}, which can cause more: no height, Q or opening (--hyst / \
             --level set the band)",
            d.weak_first.unwrap_or(f64::NAN),
            eq::error_shift(&o.dfe)
        ));
    } else if undecided > 0 {
        notices.push(format!(
            "{name}: eye closed: {undecided} bit(s) within the hysteresis {hyst:e} of the threshold \
             {thr:e} at the eye centre: no height, Q or opening (--hyst / --level set the band)"
        ));
    } else {
        let h = (l1 - 3.0 * s1) - (l0 + 3.0 * s0);
        if h > 0.0 {
            r.height = Some(h);
        } else {
            notices.push(format!(
                "{name}: eye height closed: the 3 sigma levels overlap by {:e}",
                -h
            ));
        }
        if s1 + s0 > Q_FLOOR * amp {
            r.q = Some(amp / (s1 + s0));
        } else {
            notices.push(format!(
                "{name}: no Q factor: the levels have no spread (neither noise nor intersymbol \
                 interference)"
            ));
        }
        let (mut low1, mut high0) = (f64::INFINITY, f64::NEG_INFINITY);
        for (&c, &one) in cells.iter().zip(&ones) {
            let v = value_at(x, y, c + o.sample * ui);
            if one && v < low1 {
                low1 = v;
            } else if !one && v > high0 {
                high0 = v;
            }
        }
        (r.low1, r.high0) = (Some(low1), Some(high0));
        if low1 > high0 {
            r.open_height = Some(low1 - high0);
        } else {
            notices.push(format!(
                "{name}: eye closed at the sampling point {} UI: lowest 1 {low1:e}, highest 0 \
                 {high0:e}",
                o.sample
            ));
        }
    }
    if r.dfe.is_some() && undecided == 0 {
        r.open_width = opening_width(x, y, (&cells, &ones), ui, o.sample, thr).map(|w| ui * w);
        if r.open_width.is_none() {
            notices.push(format!(
                "{name}: eye opening closed: the shortest bit ends before the sampling point"
            ));
        }
    }
    // horizontal numbers: every bit boundary has exactly the crossing its bits need
    if r.crossing.is_some() {
        let mut found: Vec<(usize, bool, f64)> = vec![(0, false, 0.0); cells.len()];
        for e in &at_cross {
            let i = nearest(&cells, e.t);
            if ((e.t - cells[i]) / ui).abs() <= 0.5 {
                found[i] = (found[i].0 + 1, e.rising, e.t);
            }
        }
        let mut bad = 0usize;
        let mut tie: Vec<f64> = vec![];
        let (mut rise, mut fall) = ((0.0, 0usize, 0usize), (0.0, 0usize, 0usize));
        let (ylo, yhi) = (l0 + o.rise.0 / 100.0 * amp, l0 + o.rise.1 / 100.0 * amp);
        let mut ie = clk.as_ref().map_or(0.0, |c| c.3);
        for (&c, &(n, rising, te)) in cells.iter().zip(&found) {
            let (b0, b1) = (bit(c - 0.5 * ui), bit(c + 0.5 * ui));
            if b0 == b1 {
                bad += usize::from(n > 0);
                continue;
            }
            if n != 1 || rising != b1 {
                bad += 1;
                continue;
            }
            tie.push(te - c);
            let e = interp_error(x, y, te);
            if e > ie {
                ie = e;
            }
            let (first, last) = if rising { (ylo, yhi) } else { (yhi, ylo) };
            let a = leave(x, y, (te - ui, te), first, rising);
            let b = reach(x, y, (te, te + ui), last, rising);
            let s = if rising { &mut rise } else { &mut fall };
            match (a, b) {
                (Some(a), Some(b)) => {
                    s.0 += b - a;
                    s.1 += 1;
                }
                _ => s.2 += 1,
            }
        }
        for (what, (s, n, skipped), slot) in
            [("rise", rise, &mut r.rise), ("fall", fall, &mut r.fall)]
        {
            if skipped > 0 {
                notices.push(format!(
                    "{name}: {skipped} of {} {what} edges do not go from {} % to {} % of the \
                     amplitude within one UI of the crossing: {}",
                    n + skipped,
                    if what == "rise" { o.rise.0 } else { o.rise.1 },
                    if what == "rise" { o.rise.1 } else { o.rise.0 },
                    if n > 0 {
                        format!("{what} time over the other {n}")
                    } else {
                        format!("no {what} time")
                    }
                ));
            }
            *slot = Some(EdgeTime {
                mean: (n > 0).then(|| s / n as f64),
                count: n,
                skipped,
            });
        }
        r.interp_err = Some(ie);
        if bad > 0 {
            notices.push(format!(
                "{name}: {bad} bit boundary(ies) without exactly one crossing of the crossing \
                 level (jitter beyond 0.5 UI, a runt or a glitch): no jitter or width"
            ));
        } else if let Some(s) = Stats::of(&tie) {
            (r.jitter_rms, r.jitter_pkpk) = (Some(s.std), Some(s.pkpk()));
            for (w, slot, what) in [
                (ui - 6.0 * s.std, &mut r.width, "width (6 sigma)"),
                (ui - s.pkpk(), &mut r.open_width, "opening (peak-peak)"),
            ] {
                if w > 0.0 {
                    *slot = Some(w);
                } else {
                    notices.push(format!("{name}: eye {what} closed: {w:e} s"));
                }
            }
            let far = if -s.min > s.max { -s.min } else { s.max };
            if far > DATA_TIE_LIMIT * ui {
                notices.push(format!(
                    "{name}: a crossing is {far:e} s off the grid, more than {DATA_TIE_LIMIT} UI: \
                     check the bit rate"
                ));
            }
            // below 1e-9 UI both are rounding
            if ie > INTERP_NOTICE * s.std && ie > 1e-9 * ui {
                notices.push(format!(
                    "{name}: edge times may be off by up to {ie:e} s (linear interpolation between \
                     time points, estimate from the waveform's curvature), not small against the \
                     jitter {:e} s RMS: it may be the time step's (refine the .tran maximum step)",
                    s.std
                ));
            }
        }
    }
    if let Some(m) = &o.mask {
        r.mask = Some(test_mask(x, y, &cells, ui, (l0, l1), m, o.margin)?);
        if r.mask.as_ref().is_some_and(|m| m.max_margin.is_none()) {
            notices.push(format!(
                "{name}: no mask margin: a top limit is not above level 1 or a bottom limit not below level 0"
            ));
        }
    }
    if o.grid {
        let range = o.range.unwrap_or_else(|| {
            let (mut mn, mut mx) = (f64::INFINITY, f64::NEG_INFINITY);
            for &c in &cells {
                pieces(x, y, c - 0.5 * ui, c + 1.5 * ui, |_, a, _, b| {
                    for v in [a, b] {
                        if v < mn {
                            mn = v;
                        }
                        if v > mx {
                            mx = v;
                        }
                    }
                });
            }
            (mn - 0.1 * (mx - mn), mx + 0.1 * (mx - mn))
        });
        let (g, outside) = density(x, y, &cells, ui, o.bins, range);
        if outside > 0.0 {
            notices.push(format!(
                "{name}: {:.3} % of the traces is outside the level range of the grid \
                 (--range)",
                outside * 100.0
            ));
        }
        r.grid = Some(Grid {
            lo: range.0,
            hi: range.1,
            density: g,
        });
    }
    Ok(())
}

/// The part of the bit (UI) around the sampling point in which every bit is on its side of the
/// threshold, inside the bit (up to where the feedback switches); all are at the sampling point.
/// The next bit's feedback ends a bit, so the opening ends with the shortest one; `None`
/// when that is before the sampling point.
fn opening_width(
    x: &[f64],
    y: &[f64],
    (cells, ones): (&[f64], &[bool]),
    ui: f64,
    sample: f64,
    thr: f64,
) -> Option<f64> {
    let (mut left, mut right) = (0.0, 1.0);
    for w in cells.windows(2) {
        let u = (w[1] - w[0]) / ui;
        // an even grid differs by rounding
        if u < 1.0 - eq::SWITCH && u < right {
            right = u;
        }
    }
    if right <= sample {
        return None;
    }
    for (i, (&c, &one)) in cells.iter().zip(ones).enumerate() {
        let t = c + sample * ui;
        let end = match cells.get(i + 1) {
            Some(&n) if n < c + ui => n,
            _ => c + ui,
        } - eq::SWITCH * ui;
        if let Some(a) = leave(x, y, (c, t), thr, one) {
            let u = (a - c) / ui;
            if u > left {
                left = u;
            }
        }
        if let Some(b) = reach(x, y, (t, end), thr, !one) {
            let u = (b - c) / ui;
            if u < right {
                right = u;
            }
        }
    }
    Some(right - left)
}

/// Every bit's trace against the mask; the limits see each instant once (up to the next bit's
/// origin: a clock grid is not evenly spaced).
fn test_mask(
    x: &[f64],
    y: &[f64],
    cells: &[f64],
    ui: f64,
    (l0, l1): (f64, f64),
    m: &Mask,
    margin: Option<f64>,
) -> Result<MaskResult, String> {
    let mut p = m
        .place(l0, l1, ui, margin.unwrap_or(m.margin))
        .map_err(|e| format!("mask: {e}"))?;
    let mut v: Vec<(Piece, bool)> = vec![];
    for (i, &c) in cells.iter().enumerate() {
        v.clear();
        let end = match cells.get(i + 1) {
            Some(&n) if n > c + ui && n < c + 1.5 * ui => n,
            // early: from there on it is the next bit's (an even grid differs by rounding)
            Some(&n) if n > c && n < c + ui * (1.0 - 1e-9) => n,
            _ => c + ui,
        };
        for (a, b, own) in [
            (c - 0.5 * ui, c, false),
            (c, end, true),
            (end, c + 1.5 * ui, false),
        ] {
            pieces(x, y, a, b, |t0, v0, t1, v1| {
                v.push(([[t0, (t0 - c) / ui, v0], [t1, (t1 - c) / ui, v1]], own));
            });
        }
        p.bit(&v);
    }
    Ok(p.finish())
}

/// Runs the `eye` analysis on every run of `set`; Err (a usage error) when the grids exceed
/// `max_cells`.
pub fn analyze(set: &RunSet, o: &EyeOptions) -> Result<EyeReport, String> {
    if o.grid {
        let n = set.runs.len() as f64 * o.signals.len() as f64 * o.bins.0 as f64 * o.bins.1 as f64;
        if n > o.max_cells as f64 {
            return Err(format!(
                "the grids need {n} values ({} run(s) x {} signal(s) x {} x {} bins), more than \
                 --max-cells {}: lower --bins, select --steps, raise --max-cells or use --no-grid",
                set.runs.len(),
                o.signals.len(),
                o.bins.0,
                o.bins.1,
                o.max_cells
            ));
        }
    }
    let mut runs = vec![];
    for run in &set.runs {
        let mut r = RunEye {
            step: run.step,
            label: run.label.clone(),
            signals: vec![],
            error: None,
            notices: vec![],
        };
        let clock = o.clock.as_deref().map(|c| run.signal(c));
        if let Err(e) = check_axis(&run.x) {
            r.error = Some(e);
        } else if let Some(None) = clock {
            r.error = Some(format!(
                "clock {} is not in the run",
                o.clock.as_deref().unwrap_or("")
            ));
        } else {
            for name in &o.signals {
                r.signals.push(match run.signal(name) {
                    Some(s) => analyze_signal(run, s, clock.flatten(), o, &mut r.notices),
                    None => SignalEye {
                        name: name.clone(),
                        error: Some("not in the run".into()),
                        ..SignalEye::default()
                    },
                });
            }
        }
        runs.push(r);
    }
    Ok(EyeReport {
        source: set.source.clone(),
        options: o.clone(),
        runs,
    })
}

fn least(it: impl Iterator<Item = Option<f64>>) -> Option<f64> {
    it.flatten().reduce(|a, b| if b < a { b } else { a })
}

fn most(it: impl Iterator<Item = Option<f64>>) -> Option<f64> {
    it.flatten().reduce(|a, b| if b > a { b } else { a })
}

impl EyeReport {
    fn signals(&self) -> impl Iterator<Item = &SignalEye> {
        self.runs.iter().flat_map(|r| r.signals.iter())
    }

    /// Every run and signal has an eye.
    pub fn all_ok(&self) -> bool {
        !self.runs.is_empty() && self.runs.iter().all(RunEye::ok)
    }

    /// Every eye is open (the measured opening).
    pub fn all_open(&self) -> bool {
        self.all_ok() && self.signals().all(SignalEye::open)
    }

    /// The mask verdict over all runs: None without a mask; a signal without an eye fails it.
    pub fn mask_pass(&self) -> Option<bool> {
        self.options.mask.as_ref()?;
        Some(
            self.all_ok()
                && self
                    .signals()
                    .all(|s| s.mask.as_ref().is_some_and(MaskResult::pass)),
        )
    }

    /// The negative result of `--fail`: a signal without an eye, a closed eye (also when a mask
    /// passes: one with limits only does not see the eye close), or a mask hit.
    pub fn negative(&self) -> bool {
        !self.all_open() || self.mask_pass() == Some(false)
    }

    /// Every notice and error, run-prefixed when the raw has more than one run.
    pub fn notices(&self) -> Vec<String> {
        let multi = self.runs.len() > 1;
        let mut v = vec![];
        if self.options.equalized() {
            v.push(eq::NOTE.to_string());
        }
        for r in &self.runs {
            let pre = if multi {
                format!("run {}: ", r.step)
            } else {
                String::new()
            };
            if let Some(e) = &r.error {
                v.push(format!("{pre}{e}"));
            }
            for s in &r.signals {
                if let Some(e) = &s.error {
                    v.push(format!("{pre}{}: {e}", s.name));
                }
            }
            for n in &r.notices {
                v.push(format!("{pre}{n}"));
            }
        }
        v
    }

    /// The computed grids as little-endian f32 (run, signal, time bin, level bin); the JSON
    /// written with `bin = true` has each signal's `offset` in values.
    pub fn bin(&self) -> Vec<u8> {
        self.signals()
            .filter_map(|s| s.grid.as_ref())
            .flat_map(|g| g.density.iter().flat_map(|&v| (v as f32).to_le_bytes()))
            .collect()
    }

    /// The JSON document (`fastspice-analysis-1`, kind `eye`); with `bin` the grids are not
    /// inlined.
    pub fn json(&self, bin: bool) -> String {
        let o = &self.options;
        let settle = match &o.settle {
            None => "null".into(),
            Some(s) => Obj::new()
                .num("tol", s.tol)
                .num("abstol", s.abstol)
                .int("cycles", s.min_cycles)
                .finish(),
        };
        let pair = |a: f64, b: f64| json::arr([json::num(a), json::num(b)]);
        let options = Obj::new()
            .raw("signals", json::arr(o.signals.iter().map(|s| json::str(s))))
            .opt("freq", o.freq)
            .opt("ui", o.ui)
            .str("ref", o.reference().name())
            .opt_str("clock", o.clock.as_deref())
            .opt_str(
                "edges",
                o.clock
                    .as_ref()
                    .map(|_| o.edges.unwrap_or(Edges::Rising).name()),
            )
            .opt("level", o.level)
            .opt("hyst", o.hyst)
            .num("sample", o.sample)
            .raw("rise_levels", pair(o.rise.0, o.rise.1))
            .bool("grid", o.grid)
            .int("time_bins", o.bins.0)
            .int("level_bins", o.bins.1)
            .raw("time_range_ui", pair(-0.5, 1.5))
            .raw("range", o.range.map_or("null".into(), |r| pair(r.0, r.1)))
            .int("max_cells", o.max_cells)
            .opt_str("mask", o.mask_name.as_deref())
            .opt(
                "margin_percent",
                o.mask.as_ref().map(|m| o.margin.unwrap_or(m.margin)),
            )
            .raw("settle", settle)
            .opt("from", o.from)
            .opt("to", o.to)
            .str("std", "population");
        // only with an equaliser, so an eye without one keeps its bytes
        let options = if o.equalized() {
            options.raw("equalizer", eq::json(o.ctle_shape().as_ref(), &o.dfe))
        } else {
            options
        }
        .finish();
        let mut offset = 0;
        let mut runs = vec![];
        for r in &self.runs {
            let mut sigs = vec![];
            for s in &r.signals {
                sigs.push(signal_json(s, o, bin.then_some(offset)));
                offset += s.grid.as_ref().map_or(0, |g| g.density.len());
            }
            runs.push(
                Obj::new()
                    .int("step", r.step)
                    .opt_str("label", r.label.as_deref())
                    .str("status", if r.ok() { "ok" } else { "failed" })
                    .opt_str("error", r.error.as_deref())
                    .raw("signals", json::arr(sigs))
                    .raw("notices", json::arr(r.notices.iter().map(|n| json::str(n))))
                    .finish(),
            );
        }
        // the first run (in order) with a hit
        let hit = self.runs.iter().find_map(|r| {
            r.signals
                .iter()
                .filter_map(|s| Some((s, s.mask.as_ref()?.first?)))
                .reduce(|a, b| if b.1[0] < a.1[0] { b } else { a })
                .map(|(s, f)| {
                    Obj::new()
                        .int("step", r.step)
                        .str("signal", &s.name)
                        .num("t", f[0])
                        .finish()
                })
        });
        let masks = || self.signals().filter_map(|s| s.mask.as_ref());
        // a mask margin over all runs needs one of every signal
        let margin = if self.all_ok() && masks().all(|m| m.max_margin.is_some()) {
            least(masks().map(|m| m.max_margin))
        } else {
            None
        };
        let summary = Obj::new()
            .int("runs", self.runs.len())
            .int("ok_runs", self.runs.iter().filter(|r| r.ok()).count())
            .bool("all_ok", self.all_ok())
            .bool("all_open", self.all_open())
            .opt("min_height", least(self.signals().map(|s| s.height)))
            .opt("min_width", least(self.signals().map(|s| s.width)))
            .opt(
                "min_opening_height",
                least(self.signals().map(|s| s.open_height)),
            )
            .opt(
                "min_opening_width",
                least(self.signals().map(|s| s.open_width)),
            )
            .opt("min_q", least(self.signals().map(|s| s.q)))
            .opt("max_jitter_rms", most(self.signals().map(|s| s.jitter_rms)))
            .opt(
                "max_jitter_pkpk",
                most(self.signals().map(|s| s.jitter_pkpk)),
            )
            .raw(
                "mask_pass",
                self.mask_pass().map_or("null".into(), |p| p.to_string()),
            )
            .raw(
                "mask_hits",
                match &o.mask {
                    Some(_) => masks().map(|m| m.hits).sum::<usize>().to_string(),
                    None => "null".into(),
                },
            )
            .raw("mask_first_hit", hit.unwrap_or("null".into()))
            .opt("mask_max_margin_percent", margin.map(|m| 100.0 * m))
            .finish();
        Obj::new()
            .str("format", crate::FORMAT)
            .str("kind", "eye")
            .str("source", &self.source)
            .raw("options", options)
            .raw("runs", json::arr(runs))
            .raw("summary", summary)
            .finish()
    }

    /// `.meas`-style text lines per run (under a `.step` header when stepped) and signal.
    pub fn meas_lines(&self) -> String {
        let mut out = String::new();
        let multi = self.runs.len() > 1;
        if self.options.equalized() {
            let _ = writeln!(
                out,
                "equalizer: {} ({})",
                eq::describe(self.options.ctle_shape().as_ref(), &self.options.dfe),
                eq::NOTE
            );
        }
        for r in &self.runs {
            if multi {
                match &r.label {
                    Some(l) => {
                        let _ = writeln!(out, ".step {l}");
                    }
                    None => {
                        let _ = writeln!(out, ".step run {}", r.step);
                    }
                }
            }
            if let Some(e) = &r.error {
                let _ = writeln!(out, "eye: FAILED: {e}");
                continue;
            }
            for s in &r.signals {
                self.signal_lines(s, &mut out);
            }
        }
        out
    }

    fn signal_lines(&self, s: &SignalEye, out: &mut String) {
        let n = &s.name;
        if let Some(e) = &s.error {
            let _ = writeln!(out, "eye({n}): FAILED: {e}");
            return;
        }
        let nan = f64::NAN;
        let _ = writeln!(
            out,
            "bits({n})={} ({} ones, {} zeros in [{:e}, {:e}])",
            s.bits(),
            s.ones,
            s.zeros,
            s.t0.unwrap_or(nan),
            s.t1.unwrap_or(nan)
        );
        let mut line = |key: &str, v: Option<f64>| {
            let _ = match v {
                Some(v) => writeln!(out, "{key}({n})={v:e}"),
                None => writeln!(out, "{key}({n})=none (see the notices)"),
            };
        };
        line("ui", s.ui);
        if let Some(c) = &s.clock {
            line("clock_edge_ui", Some(c.edge_ui));
        }
        line("level1", s.level1);
        line("level0", s.level0);
        line("eye_amplitude", s.amplitude());
        line("eye_height", s.height);
        line("eye_width", s.width);
        line("crossing_level", s.crossing);
        line("crossing_percent", crossing_percent(s));
        line("crossing_time", s.t_ref);
        line("rise_time", s.rise.and_then(|e| e.mean));
        line("fall_time", s.fall.and_then(|e| e.mean));
        line("jitter_rms", s.jitter_rms);
        line("jitter_pkpk", s.jitter_pkpk);
        line("q_factor", s.q);
        line("opening_height", s.open_height);
        line("opening_width", s.open_width);
        if let Some(d) = &s.dfe {
            line("dfe_level", s.threshold);
            line("dfe_sample_ui", Some(self.options.sample));
            line("dfe_min_margin", Some(d.min_margin));
            line("dfe_error_shift", Some(eq::error_shift(&self.options.dfe)));
            let _ = writeln!(
                out,
                "dfe_decisions({n})={}: {} within the hysteresis of the level, {} changed by the \
                 feedback, {} bits before them not counted",
                s.bits(),
                d.weak,
                d.changed,
                d.lead_in
            );
        }
        if let Some(m) = &s.mask {
            let _ = write!(
                out,
                "mask({n})={}: {} of {} bits hit at margin {} %",
                if m.pass() { "PASS" } else { "FAIL" },
                m.hits,
                m.bits,
                m.margin
            );
            if let Some(f) = m.first {
                let _ = write!(out, ", first at t={:e} ({:.4} UI, {:e})", f[0], f[1], f[2]);
            }
            out.push('\n');
            let _ = match m.max_margin {
                Some(v) => writeln!(out, "mask_max_margin_percent({n})={:e}", 100.0 * v),
                None => writeln!(out, "mask_max_margin_percent({n})=none (see the notices)"),
            };
        }
    }
}

fn crossing_percent(s: &SignalEye) -> Option<f64> {
    Some(100.0 * (s.crossing? - s.level0?) / s.amplitude()?)
}

fn first_json(f: Option<[f64; 3]>) -> String {
    f.map_or("null".into(), |f| {
        Obj::new()
            .num("t", f[0])
            .num("x_ui", f[1])
            .num("level", f[2])
            .finish()
    })
}

fn mask_json(m: &MaskResult) -> String {
    Obj::new()
        .bool("pass", m.pass())
        .num("margin_percent", m.margin)
        .int("bits", m.bits)
        .int("hits", m.hits)
        .raw("first_hit", first_json(m.first))
        .opt("max_margin_percent", m.max_margin.map(|v| 100.0 * v))
        .raw(
            "regions",
            json::arr(m.regions.iter().map(|r| {
                Obj::new()
                    .str("name", &r.name)
                    .int("hits", r.hits)
                    .raw("first_hit", first_json(r.first))
                    .opt("max_margin_percent", r.max_margin.map(|v| 100.0 * v))
                    .raw(
                        "polygon",
                        json::arr(
                            r.polygon
                                .iter()
                                .map(|p| json::arr(p.iter().map(|&v| json::num(v)))),
                        ),
                    )
                    .opt("limit", r.limit)
                    .finish()
            })),
        )
        .finish()
}

/// `offset`: the grid goes to the binary at this offset (values), not inline.
fn signal_json(s: &SignalEye, o: &EyeOptions, offset: Option<usize>) -> String {
    let edge = |e: &Option<EdgeTime>| {
        e.map_or("null".into(), |e| {
            Obj::new()
                .opt("mean", e.mean)
                .int("count", e.count)
                .int("skipped", e.skipped)
                .finish()
        })
    };
    let ratio = |v: Option<f64>| Some(v? / s.ui?);
    let clock = s.clock.as_ref().map_or("null".into(), |c| {
        Obj::new()
            .str("name", &c.name)
            .int("edges", c.edges)
            .num("edge_ui", c.edge_ui)
            .num("tie_rms", c.tie_rms)
            .finish()
    });
    let grid = s.grid.as_ref().map_or("null".into(), |g| {
        let g0 = Obj::new()
            .num("level_lo", g.lo)
            .num("level_hi", g.hi)
            .int("time_bins", o.bins.0)
            .int("level_bins", o.bins.1);
        match offset {
            Some(k) => g0.int("offset", k).raw("density", "null".into()),
            None => g0.raw(
                "density",
                json::arr(
                    g.density
                        .chunks(o.bins.1)
                        .map(|c| json::arr(c.iter().map(|&v| json::num(v)))),
                ),
            ),
        }
        .finish()
    });
    let all = Obj::new()
        .str("name", &s.name)
        .str("unit", &s.unit)
        .str("status", if s.error.is_some() { "failed" } else { "ok" })
        .opt_str("error", s.error.as_deref())
        .opt("t0", s.t0)
        .opt("t1", s.t1)
        .opt("settle_time", s.settle_time)
        .opt("ui", s.ui)
        .opt("bit_rate", s.ui.map(|u| 1.0 / u))
        .raw("clock", clock)
        .opt("threshold", s.threshold)
        .opt("hyst", s.hyst)
        .int("bits", s.bits())
        .int("ones", s.ones)
        .int("zeros", s.zeros)
        .int("rising", s.rising)
        .int("falling", s.falling)
        .opt("level1", s.level1)
        .opt("level0", s.level0)
        .opt("sigma1", s.sigma1)
        .opt("sigma0", s.sigma0)
        .opt("amplitude", s.amplitude())
        .opt("height", s.height)
        .opt("width", s.width)
        .opt("width_ui", ratio(s.width))
        .raw(
            "crossing",
            s.crossing.map_or("null".into(), |c| {
                Obj::new()
                    .num("level", c)
                    .opt("percent", crossing_percent(s))
                    .opt("time", s.t_ref)
                    .finish()
            }),
        )
        .opt("jitter_rms", s.jitter_rms)
        .opt("jitter_pkpk", s.jitter_pkpk)
        .raw("rise_time", edge(&s.rise))
        .raw("fall_time", edge(&s.fall))
        .opt("q", s.q)
        .raw(
            "opening",
            Obj::new()
                .num("sample_ui", o.sample)
                .opt("lowest_1", s.low1)
                .opt("highest_0", s.high0)
                .opt("height", s.open_height)
                .opt("width", s.open_width)
                .opt("width_ui", ratio(s.open_width))
                .finish(),
        )
        .bool("open", s.open())
        .raw("mask", s.mask.as_ref().map_or("null".into(), mask_json))
        .opt("interp_err", s.interp_err)
        .raw("grid", grid);
    match &s.dfe {
        Some(d) => all.raw(
            "dfe",
            Obj::new()
                .opt("level", s.threshold)
                .num("sample_ui", o.sample)
                .num("start", d.start)
                .int("lead_in_bits", d.lead_in)
                .int("changed_decisions", d.changed)
                .int("weak_decisions", d.weak)
                .opt("first_weak", d.weak_first)
                .num("min_margin", d.min_margin)
                .num("min_margin_time", d.min_margin_t)
                .finish(),
        ),
        None => all,
    }
    .finish()
}

#[cfg(test)]
#[path = "eye_tests.rs"]
mod tests;

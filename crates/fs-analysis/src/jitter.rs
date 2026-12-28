//! The `jitter` analysis: edge timing of a clock or data signal in a transient.
//!
//! The wiki's standards hold no jitter definitions (AES17 only has "jitter susceptibility"; no
//! JEDEC / IEEE text), so this module uses the common textbook definitions (as in JEDEC JESD65
//! style clock specs and oscilloscope jitter packages), stated here exactly:
//!
//! * **Edges.** Threshold crossings of `level` at the linear-interpolated time (the waveform
//!   between two time points is the straight line a raw viewer draws, as in [`crate::cycles`]).
//!   A rising edge counts only after the signal was at or below `level - hyst`, a falling edge
//!   only after it was at or above `level + hyst` (re-arm hysteresis: noise around the level
//!   gives one edge, not many). Defaults: `level` = midpoint of the signal's range over the last
//!   half of the window, `hyst` = 5 % of that range (the [`crate::cycles`] rule). Rising edges
//!   are [`rising_crossings`]; falling edges are the rising crossings of `-y` through `-level`
//!   (the same code, bit-identical interpolation). `edges` selects rising, falling or both.
//! * **Period** P_m = t_(m+d) - t_m between successive edges of the same polarity (d = 1 for
//!   rising or falling edges, d = 2 for both: rising-to-rising and falling-to-falling periods,
//!   pooled). **Period jitter**: RMS = the standard deviation of P_m (population, 1/N), pk-pk =
//!   max P - min P.
//! * **Cycle-to-cycle jitter** C_m = P_(m+d) - P_m (adjacent periods of the same polarity):
//!   RMS = sqrt(mean C_m^2), max = max |C_m|.
//! * **TIE** (time interval error) TIE_n = t_n - (a + s k_n) against an ideal clock with edge
//!   spacing s and phase a; k_n is the ideal edge index: n for a clock (spacing = the period
//!   for rising or falling edges, half the period for both), and for data edges (`data`) the
//!   number of unit intervals UI = 1 / freq since the first edge, k_n = k_(n-1) +
//!   max(1, round((t_n - t_(n-1)) / UI)). The ideal clock is the least-squares line through
//!   (k_n, t_n) (`reference` fit, the default without `freq`), or has the fixed spacing from
//!   `freq` with the least-squares phase (`reference` fixed, the default with `freq`); in both
//!   cases mean TIE = 0. TIE RMS = sqrt(mean TIE^2), pk-pk = max - min, plus a histogram of
//!   `bins` equal bins over [min, max].
//! * **Duty-cycle distortion** from all edges of both polarities (whatever `edges` selects),
//!   on the ideal grid of half the period (clock) or one UI (data): the least-squares fit with
//!   one common spacing and one phase per polarity, t = a_rise + s k or a_fall + s k;
//!   DCD = |a_rise - a_fall| (= the difference of the mean TIE of rising and of falling edges;
//!   for a clock = |mean high time - mean low time| / 2). Clock duty cycle = mean high time /
//!   (mean high time + mean low time).
//!
//! Window: [from, to], or from the settle time of the signal when `settle` is given (the
//! [`crate::settle`] criterion on the same signal, cycles from its rising crossings through the
//! same level / hysteresis): the start-up is skipped, and a signal that does not settle is a
//! failed result, never jitter of a start-up transient.
//!
//! Safety rules: fewer than 3 selected edges, a constant signal, clock periods that differ from
//! their median by more than [`CLOCK_GAP`] (a missing or runt edge: use `data` for data
//! signals), clock edges of both polarities that do not alternate (a runt pulse), or two data
//! edges in one UI fail the signal with the reason; a quantity that cannot be computed is
//! null with a notice. Data TIE beyond [`DATA_TIE_LIMIT`] UI gets a notice (a wrong bit rate
//! gives a meaningless TIE). The interpolation error of each edge time is estimated from the
//! waveform's curvature, |y''| / 2 * (t - t_0)(t_1 - t) / |y'| with y'' from the second divided
//! differences of the neighbouring samples (the larger one); when the largest estimate exceeds
//! [`INTERP_NOTICE`] of the TIE RMS (or the period jitter RMS) a notice says the jitter may be
//! the time step's (a transient's numerical edge jitter is no circuit jitter).

use crate::cycles::{clip_window, rising_crossings, value_at};
use crate::input::{RunSet, check_axis, first_non_finite};
use crate::json::{self, Obj};
use crate::settle::{self, SettleOptions};
use crate::{PeriodSource, Run, Signal};
use std::fmt::Write as _;

/// Clock periods further than this fraction from their median fail the signal.
pub const CLOCK_GAP: f64 = 0.25;
/// Data TIE beyond this many UI gets a notice.
pub const DATA_TIE_LIMIT: f64 = 0.25;
/// Interpolation error estimate, as a fraction of the measured jitter, above which a notice
/// is given.
pub const INTERP_NOTICE: f64 = 0.25;
/// Default number of TIE histogram bins.
pub const DEFAULT_BINS: usize = 50;
/// Default hysteresis as a fraction of the signal's range.
pub const DEFAULT_HYST_FRACTION: f64 = crate::cycles::DEFAULT_HYST_FRACTION;

/// The edges analysed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edges {
    Rising,
    Falling,
    Both,
}

impl Edges {
    pub fn name(self) -> &'static str {
        match self {
            Edges::Rising => "rising",
            Edges::Falling => "falling",
            Edges::Both => "both",
        }
    }
    pub fn parse(s: &str) -> Option<Edges> {
        match s.to_ascii_lowercase().as_str() {
            "rising" | "rise" => Some(Edges::Rising),
            "falling" | "fall" => Some(Edges::Falling),
            "both" => Some(Edges::Both),
            _ => None,
        }
    }
}

/// The ideal clock of the TIE.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reference {
    /// Least-squares spacing and phase.
    Fit,
    /// Spacing from `freq`, least-squares phase.
    Fixed,
}

impl Reference {
    pub fn name(self) -> &'static str {
        match self {
            Reference::Fit => "fit",
            Reference::Fixed => "fixed",
        }
    }
}

/// Options of the `jitter` analysis.
#[derive(Debug, Clone, PartialEq)]
pub struct JitterOptions {
    /// The signals (trace names, case-insensitive), each analysed on its own.
    pub signals: Vec<String>,
    /// Edges analysed (None: rising for a clock, both for data).
    pub edges: Option<Edges>,
    /// Crossing level and re-arm hysteresis (None: the defaults of the module docs).
    pub level: Option<f64>,
    pub hyst: Option<f64>,
    /// Data edges on a UI grid of 1 / `freq` (needs `freq`).
    pub data: bool,
    /// The ideal frequency: the clock frequency, or the bit rate with `data`.
    pub freq: Option<f64>,
    /// The ideal clock (None: fixed with `freq`, fit without).
    pub reference: Option<Reference>,
    /// TIE histogram bins.
    pub bins: usize,
    /// Start the window at the settle time (the criterion's tolerances from these options;
    /// their signals, period and window are set per signal).
    pub settle: Option<SettleOptions>,
    /// Analysis window (None: the whole record).
    pub from: Option<f64>,
    pub to: Option<f64>,
    /// Report the edge times and TIE values per signal.
    pub series: bool,
}

impl Default for JitterOptions {
    fn default() -> Self {
        JitterOptions {
            signals: vec![],
            edges: None,
            level: None,
            hyst: None,
            data: false,
            freq: None,
            reference: None,
            bins: DEFAULT_BINS,
            settle: None,
            from: None,
            to: None,
            series: false,
        }
    }
}

impl JitterOptions {
    /// Checks the option values (the CLI reports a failure as a usage error).
    pub fn validate(&self) -> Result<(), String> {
        if self.signals.is_empty() {
            return Err("no signal given (--signal)".into());
        }
        if let Some(f) = self.freq {
            if !(f.is_finite() && f > 0.0) {
                return Err(format!("--freq {f}: need a positive frequency"));
            }
        }
        if self.data && self.freq.is_none() {
            return Err("--data needs --freq (the bit rate: the UI is 1/freq)".into());
        }
        match (self.reference, self.freq) {
            (Some(Reference::Fixed), None) => {
                return Err("--ref fixed needs --freq (the ideal clock frequency)".into());
            }
            (Some(Reference::Fit), Some(_)) if !self.data => {
                return Err(
                    "--ref fit with a clock fits the frequency: drop --freq (with --data, --freq \
                     is the nominal bit rate)"
                        .into(),
                );
            }
            _ => {}
        }
        if let Some(h) = self.hyst {
            if !(h.is_finite() && h >= 0.0) {
                return Err(format!("--hyst {h}: need a finite value >= 0"));
            }
        }
        if let Some(l) = self.level {
            if !l.is_finite() {
                return Err(format!("--level {l}: need a finite value"));
            }
        }
        if !(1..=100_000).contains(&self.bins) {
            return Err(format!("--bins {}: need 1 to 100000", self.bins));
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

    /// The edges analysed.
    pub fn edges(&self) -> Edges {
        self.edges.unwrap_or(if self.data {
            Edges::Both
        } else {
            Edges::Rising
        })
    }

    /// The ideal clock.
    pub fn reference(&self) -> Reference {
        self.reference.unwrap_or(if self.freq.is_some() {
            Reference::Fixed
        } else {
            Reference::Fit
        })
    }
}

/// Count, mean, standard deviation (1/N), min, max of a series.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stats {
    pub count: usize,
    pub mean: f64,
    pub std: f64,
    pub min: f64,
    pub max: f64,
}

impl Stats {
    /// None for an empty series.
    pub fn of(v: &[f64]) -> Option<Stats> {
        if v.is_empty() {
            return None;
        }
        let n = v.len() as f64;
        let mean = v.iter().sum::<f64>() / n;
        let var = v.iter().map(|&p| (p - mean) * (p - mean)).sum::<f64>() / n;
        let (mut mn, mut mx) = (v[0], v[0]);
        for &p in v {
            if p < mn {
                mn = p;
            }
            if p > mx {
                mx = p;
            }
        }
        Some(Stats {
            count: v.len(),
            mean,
            std: var.sqrt(),
            min: mn,
            max: mx,
        })
    }
    pub fn pkpk(&self) -> f64 {
        self.max - self.min
    }
}

/// Root mean square of a series (0 for an empty one).
fn rms(v: &[f64]) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    (v.iter().map(|&c| c * c).sum::<f64>() / v.len() as f64).sqrt()
}

/// Cycle-to-cycle jitter.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct C2c {
    pub count: usize,
    pub rms: f64,
    pub max_abs: f64,
}

/// A histogram of equal bins over [lo, hi] (one bin when lo = hi).
#[derive(Debug, Clone, PartialEq)]
pub struct Histogram {
    pub lo: f64,
    pub hi: f64,
    pub width: f64,
    pub counts: Vec<usize>,
}

impl Histogram {
    pub fn of(v: &[f64], bins: usize) -> Histogram {
        let s = Stats::of(v).expect("histogram of an empty series");
        if s.max == s.min {
            return Histogram {
                lo: s.min,
                hi: s.max,
                width: 0.0,
                counts: vec![v.len()],
            };
        }
        let width = (s.max - s.min) / bins as f64;
        let mut counts = vec![0usize; bins];
        for &x in v {
            let i = ((x - s.min) / width).floor();
            let i = if i < 0.0 {
                0
            } else if i >= bins as f64 {
                bins - 1
            } else {
                i as usize
            };
            counts[i] += 1;
        }
        Histogram {
            lo: s.min,
            hi: s.max,
            width,
            counts,
        }
    }
}

/// TIE against the ideal clock.
#[derive(Debug, Clone, PartialEq)]
pub struct Tie {
    pub reference: Reference,
    /// Spacing of the ideal edges (s).
    pub spacing: f64,
    /// Ideal period: the clock period (spacing, or 2 x spacing with both edges), or the UI.
    pub period: f64,
    /// Time of the ideal edge k = 0 (the first edge's index).
    pub t_ref: f64,
    pub rms: f64,
    pub min: f64,
    pub max: f64,
    pub hist: Histogram,
}

/// Duty-cycle distortion.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Dcd {
    pub dcd: f64,
    /// Clock only (None for data).
    pub duty_cycle: Option<f64>,
    pub high_mean: Option<f64>,
    pub low_mean: Option<f64>,
}

/// The result for one signal of one run.
#[derive(Debug, Clone, PartialEq)]
pub struct SignalJitter {
    pub name: String,
    pub unit: String,
    pub error: Option<String>,
    /// The analysed window (after the settle time with `settle`).
    pub t0: Option<f64>,
    pub t1: Option<f64>,
    pub settle_time: Option<f64>,
    pub level: Option<f64>,
    pub hyst: Option<f64>,
    /// Selected edges, and the rising / falling edges found in the window.
    pub edges: usize,
    pub rising: usize,
    pub falling: usize,
    /// Period statistics (clock only); the period jitter is `std` and `pkpk()`.
    pub period: Option<Stats>,
    pub c2c: Option<C2c>,
    pub tie: Option<Tie>,
    pub dcd: Option<Dcd>,
    /// Largest estimated interpolation error of a selected edge time (s).
    pub interp_err: Option<f64>,
    /// Edge times and their TIE (with `series`).
    pub series: Option<(Vec<f64>, Vec<f64>)>,
}

impl SignalJitter {
    fn new(s: &Signal) -> Self {
        SignalJitter {
            name: s.name.clone(),
            unit: s.unit.clone(),
            error: None,
            t0: None,
            t1: None,
            settle_time: None,
            level: None,
            hyst: None,
            edges: 0,
            rising: 0,
            falling: 0,
            period: None,
            c2c: None,
            tie: None,
            dcd: None,
            interp_err: None,
            series: None,
        }
    }
}

/// One run.
#[derive(Debug, Clone, PartialEq)]
pub struct RunJitter {
    pub step: usize,
    pub label: Option<String>,
    pub signals: Vec<SignalJitter>,
    /// Run-level error (bad axis): no signal was analysed.
    pub error: Option<String>,
    pub notices: Vec<String>,
}

impl RunJitter {
    pub fn ok(&self) -> bool {
        self.error.is_none()
            && !self.signals.is_empty()
            && self.signals.iter().all(|s| s.error.is_none())
    }
}

/// The report of the `jitter` analysis.
#[derive(Debug, Clone, PartialEq)]
pub struct JitterReport {
    pub source: String,
    pub options: JitterOptions,
    pub runs: Vec<RunJitter>,
}

/// One edge: time and polarity.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Edge {
    pub t: f64,
    pub rising: bool,
}

/// Rising and falling edges of `y` in [lo, hi] (module docs), merged in time order.
pub fn edges(x: &[f64], y: &[f64], lo: f64, hi: f64, level: f64, hyst: f64) -> Vec<Edge> {
    let neg: Vec<f64> = y.iter().map(|&v| -v).collect();
    let r = rising_crossings(x, y, lo, hi, level, hyst);
    let f = rising_crossings(x, &neg, lo, hi, -level, hyst);
    let mut out = Vec::with_capacity(r.len() + f.len());
    let (mut i, mut j) = (0, 0);
    while i < r.len() || j < f.len() {
        if j >= f.len() || (i < r.len() && r[i] <= f[j]) {
            out.push(Edge {
                t: r[i],
                rising: true,
            });
            i += 1;
        } else {
            out.push(Edge {
                t: f[j],
                rising: false,
            });
            j += 1;
        }
    }
    out
}

/// Estimated linear-interpolation error of the crossing time `t` (module docs); 0 when `t` is
/// a sample time or the neighbourhood has too few distinct points.
pub fn interp_error(x: &[f64], y: &[f64], t: f64) -> f64 {
    let i = x.partition_point(|&v| v < t);
    if i == 0 || i >= x.len() || x[i] == t {
        return 0.0;
    }
    let (x0, x1) = (x[i - 1], x[i]);
    if x1 <= x0 {
        return 0.0;
    }
    let slope = (y[i] - y[i - 1]) / (x1 - x0);
    if slope == 0.0 {
        return 0.0;
    }
    // second divided difference of points a < b < c: y'' ~ 2 f[a,b,c]
    let dd2 = |a: usize, b: usize, c: usize| -> Option<f64> {
        if !(x[a] < x[b] && x[b] < x[c]) {
            return None;
        }
        let f1 = (y[b] - y[a]) / (x[b] - x[a]);
        let f2 = (y[c] - y[b]) / (x[c] - x[b]);
        Some(2.0 * ((f2 - f1) / (x[c] - x[a])).abs())
    };
    let mut curv: Option<f64> = None;
    if i >= 2 {
        curv = dd2(i - 2, i - 1, i);
    }
    if i + 1 < x.len() {
        if let Some(c) = dd2(i - 1, i, i + 1) {
            curv = Some(match curv {
                Some(p) if p > c => p,
                _ => c,
            });
        }
    }
    match curv {
        Some(c) => 0.5 * c * (t - x0) * (x1 - t) / slope.abs(),
        None => 0.0,
    }
}

/// Ideal edge indices of clock edges (0, 1, 2, ...) or data edges on a UI grid (module docs);
/// Err when two data edges fall into one UI.
pub(crate) fn data_indices(t: &[f64], ui: f64) -> Result<Vec<f64>, String> {
    let mut k = Vec::with_capacity(t.len());
    let mut kk = 0.0f64;
    k.push(0.0);
    for w in t.windows(2) {
        let n = ((w[1] - w[0]) / ui).round();
        if n < 1.0 {
            return Err(format!(
                "two data edges within one UI ({:e} s apart at t = {:e}, UI {ui:e}): check --freq \
                 (the bit rate) and the level / hysteresis",
                w[1] - w[0],
                w[1]
            ));
        }
        kk += n;
        k.push(kk);
    }
    Ok(k)
}

/// Least-squares line u = a + s k (or a fixed `s`): (a, s). `u` relative to the first edge.
pub(crate) fn fit_line(k: &[f64], u: &[f64], fixed: Option<f64>) -> (f64, f64) {
    let n = k.len() as f64;
    let km = k.iter().sum::<f64>() / n;
    let um = u.iter().sum::<f64>() / n;
    let s = match fixed {
        Some(s) => s,
        None => {
            let mut sxy = 0.0;
            let mut sxx = 0.0;
            for (&kv, &uv) in k.iter().zip(u) {
                sxy += (kv - km) * (uv - um);
                sxx += (kv - km) * (kv - km);
            }
            sxy / sxx
        }
    };
    (um - s * km, s)
}

/// Common-spacing fit with one phase per group (DCD): (a_group0, a_group1, s).
fn fit_two_phases(k: &[f64], u: &[f64], g: &[bool], fixed: Option<f64>) -> (f64, f64, f64) {
    let mean = |sel: bool, v: &[f64]| {
        let (mut s, mut n) = (0.0, 0.0);
        for (i, &x) in v.iter().enumerate() {
            if g[i] == sel {
                s += x;
                n += 1.0;
            }
        }
        s / n
    };
    let (k0, k1, u0, u1) = (mean(false, k), mean(true, k), mean(false, u), mean(true, u));
    let s = match fixed {
        Some(s) => s,
        None => {
            let (mut sxy, mut sxx) = (0.0, 0.0);
            for i in 0..k.len() {
                let (km, um) = if g[i] { (k1, u1) } else { (k0, u0) };
                sxy += (k[i] - km) * (u[i] - um);
                sxx += (k[i] - km) * (k[i] - km);
            }
            sxy / sxx
        }
    };
    (u0 - s * k0, u1 - s * k1, s)
}

/// Default crossing level / hysteresis over the last half of [lo, hi]: None for a constant
/// signal.
pub(crate) fn default_level(x: &[f64], y: &[f64], lo: f64, hi: f64) -> Option<(f64, f64)> {
    let mid = lo + 0.5 * (hi - lo);
    let a = x.partition_point(|&v| v < mid);
    let b = x.partition_point(|&v| v <= hi);
    let v0 = value_at(x, y, mid);
    let (mut mx, mut mn) = (v0, v0);
    for &v in &y[a..b] {
        if v > mx {
            mx = v;
        }
        if v < mn {
            mn = v;
        }
    }
    if mx == mn {
        None
    } else {
        Some((0.5 * (mx + mn), DEFAULT_HYST_FRACTION * (mx - mn)))
    }
}

/// The settle time of `sig` in the window (the settle criterion of `so`, cycles from the
/// signal's own rising crossings through `level_hyst`), or why it has none.
pub(crate) fn settle_start(
    run: &Run,
    sig: &Signal,
    so: &SettleOptions,
    level_hyst: (Option<f64>, Option<f64>),
    (lo, hi): (f64, f64),
) -> Result<f64, String> {
    let mut so = so.clone();
    so.signals = vec![sig.name.clone()];
    so.period_signal = None;
    so.period = PeriodSource::Crossings {
        level: level_hyst.0,
        hyst: level_hyst.1,
    };
    so.from = Some(lo);
    so.to = Some(hi);
    so.window_cycles = None;
    let one = RunSet {
        source: String::new(),
        runs: vec![Run {
            step: run.step,
            label: None,
            x: run.x.clone(),
            signals: vec![sig.clone()],
        }],
    };
    let rep = settle::analyze(&one, &so);
    let rs = &rep.runs[0];
    rs.settle_time().ok_or_else(|| {
        rs.error
            .clone()
            .or_else(|| rs.signals.first().and_then(|s| s.error.clone()))
            .unwrap_or_else(|| {
                format!(
                    "fewer than {} cycles meet the settle criterion",
                    so.min_cycles
                )
            })
    })
}

/// Analyses one signal of a run; notices go to `notices`.
pub(crate) fn analyze_signal(
    run: &Run,
    sig: &Signal,
    o: &JitterOptions,
    notices: &mut Vec<String>,
) -> SignalJitter {
    let mut r = SignalJitter::new(sig);
    let x = &run.x;
    let y = &sig.y;
    let fail = |mut r: SignalJitter, e: String| {
        r.error = Some(e);
        r
    };
    if y.len() != x.len() {
        let e = format!("{} points, the time axis {}", y.len(), x.len());
        return fail(r, e);
    }
    if let Some(i) = first_non_finite(y) {
        return fail(r, format!("not finite at point {i} (t = {:e})", x[i]));
    }
    let (mut lo, hi) = match clip_window(x, o.from, o.to) {
        Ok(w) => w,
        Err(e) => return fail(r, e),
    };
    // the settle time of this signal (the start-up is skipped)
    if let Some(so) = &o.settle {
        match settle_start(run, sig, so, (o.level, o.hyst), (lo, hi)) {
            Ok(t) => {
                r.settle_time = Some(t);
                if t > lo {
                    lo = t;
                }
            }
            Err(why) => {
                return fail(
                    r,
                    format!(
                        "not settled ({why}): jitter not measured on a start-up transient (give \
                         --from, or drop --settle)"
                    ),
                );
            }
        }
    }
    r.t0 = Some(lo);
    r.t1 = Some(hi);
    let (level, hyst) = match (o.level, o.hyst) {
        (Some(l), Some(h)) => (l, h),
        (l, h) => match default_level(x, y, lo, hi) {
            Some((dl, dh)) => (l.unwrap_or(dl), h.unwrap_or(dh)),
            None => {
                let v = value_at(x, y, hi);
                return fail(
                    r,
                    format!(
                        "no edges: the signal is constant ({v:e}) over the last half of the window"
                    ),
                );
            }
        },
    };
    r.level = Some(level);
    r.hyst = Some(hyst);
    let all = edges(x, y, lo, hi, level, hyst);
    r.rising = all.iter().filter(|e| e.rising).count();
    r.falling = all.len() - r.rising;
    let sel = o.edges();
    let picked: Vec<Edge> = all
        .iter()
        .copied()
        .filter(|e| match sel {
            Edges::Rising => e.rising,
            Edges::Falling => !e.rising,
            Edges::Both => true,
        })
        .collect();
    r.edges = picked.len();
    if picked.len() < 3 {
        return fail(
            r,
            format!(
                "too few edges: {} {} edge(s) of level {level:e} (hysteresis {hyst:e}) in the \
                 window, need 3",
                picked.len(),
                sel.name()
            ),
        );
    }
    let alternates = |v: &[Edge]| v.windows(2).position(|w| w[0].rising == w[1].rising);
    if !o.data && sel == Edges::Both {
        if let Some(i) = alternates(&picked) {
            return fail(
                r,
                format!(
                    "clock edges do not alternate at t = {:e} (a runt pulse or a level / \
                     hysteresis that misses an edge)",
                    picked[i + 1].t
                ),
            );
        }
    }
    let t: Vec<f64> = picked.iter().map(|e| e.t).collect();
    // interpolation error estimate
    let mut ie = 0.0f64;
    for &tv in &t {
        let e = interp_error(x, y, tv);
        if e > ie {
            ie = e;
        }
    }
    r.interp_err = Some(ie);
    let stride = if sel == Edges::Both { 2 } else { 1 };
    // period and cycle-to-cycle jitter (clock)
    if o.data {
        notices.push(format!(
            "{}: period and cycle-to-cycle jitter are not defined for data edges (--data): TIE \
             and DCD only",
            sig.name
        ));
    } else {
        let p: Vec<f64> = (0..t.len().saturating_sub(stride))
            .map(|m| t[m + stride] - t[m])
            .collect();
        let st = Stats::of(&p).expect("3 edges give a period");
        let med = st_median(&p);
        if let Some(m) = p.iter().position(|&v| (v - med).abs() > CLOCK_GAP * med) {
            return fail(
                r,
                format!(
                    "irregular clock: the period {:e} s from t = {:e} differs from the median {:e} \
                     s by more than {} % (a missing or runt edge; for a data signal use --data \
                     --freq BITRATE)",
                    p[m],
                    t[m],
                    med,
                    CLOCK_GAP * 100.0
                ),
            );
        }
        r.period = Some(st);
        let c: Vec<f64> = (0..p.len().saturating_sub(stride))
            .map(|m| p[m + stride] - p[m])
            .collect();
        if c.is_empty() {
            notices.push(format!(
                "{}: cycle-to-cycle jitter needs {} edges, found {}",
                sig.name,
                2 * stride + 1,
                t.len()
            ));
        } else {
            let mut mx = 0.0f64;
            for &v in &c {
                if v.abs() > mx {
                    mx = v.abs();
                }
            }
            r.c2c = Some(C2c {
                count: c.len(),
                rms: rms(&c),
                max_abs: mx,
            });
        }
    }
    // TIE
    let t_first = t[0];
    let u: Vec<f64> = t.iter().map(|&v| v - t_first).collect();
    let reference = o.reference();
    let (k, fixed) = if o.data {
        let ui = 1.0 / o.freq.expect("validated: --data has --freq");
        let k = match data_indices(&t, ui) {
            Ok(k) => k,
            Err(e) => return fail(r, e),
        };
        (k, (reference == Reference::Fixed).then_some(ui))
    } else {
        let k: Vec<f64> = (0..t.len()).map(|n| n as f64).collect();
        let fixed = match (reference, o.freq) {
            (Reference::Fixed, Some(f)) => Some(1.0 / (f * stride as f64)),
            _ => None,
        };
        (k, fixed)
    };
    let (a, s) = fit_line(&k, &u, fixed);
    let tie: Vec<f64> = k
        .iter()
        .zip(&u)
        .map(|(&kv, &uv)| uv - (a + s * kv))
        .collect();
    let ts = Stats::of(&tie).expect("3 edges");
    let period = if o.data { s } else { s * stride as f64 };
    let tie_rms = rms(&tie);
    let tie_abs = if -ts.min > ts.max { -ts.min } else { ts.max };
    if o.data && tie_abs > DATA_TIE_LIMIT * s {
        notices.push(format!(
            "{}: TIE reaches {tie_abs:e} s, more than {DATA_TIE_LIMIT} UI: check --freq (the bit \
             rate)",
            sig.name
        ));
    }
    r.tie = Some(Tie {
        reference,
        spacing: s,
        period,
        t_ref: t_first + a,
        rms: tie_rms,
        min: ts.min,
        max: ts.max,
        hist: Histogram::of(&tie, o.bins),
    });
    // interpolation error notice
    let jit = match &r.period {
        Some(p) if p.std > tie_rms => p.std,
        _ => tie_rms,
    };
    if ie > INTERP_NOTICE * jit {
        notices.push(format!(
            "{}: edge times may be off by up to {ie:e} s (linear interpolation between time \
             points, estimate from the waveform's curvature), not small against the measured \
             jitter {jit:e} s: the jitter may be the time step's (refine the .tran maximum step)",
            sig.name
        ));
    }
    // DCD from all edges
    r.dcd = dcd(&all, o, notices, &sig.name);
    if o.series {
        r.series = Some((t, tie));
    }
    r
}

fn st_median(v: &[f64]) -> f64 {
    let mut w = v.to_vec();
    w.sort_by(f64::total_cmp);
    let n = w.len();
    if n % 2 == 1 {
        w[n / 2]
    } else {
        0.5 * (w[n / 2 - 1] + w[n / 2])
    }
}

/// Duty-cycle distortion from all edges (module docs); None with a notice when not computable.
fn dcd(all: &[Edge], o: &JitterOptions, notices: &mut Vec<String>, name: &str) -> Option<Dcd> {
    let nr = all.iter().filter(|e| e.rising).count();
    let nf = all.len() - nr;
    if nr < 2 || nf < 2 {
        notices.push(format!(
            "{name}: DCD needs 2 rising and 2 falling edges, found {nr} and {nf}"
        ));
        return None;
    }
    let t: Vec<f64> = all.iter().map(|e| e.t).collect();
    let g: Vec<bool> = all.iter().map(|e| e.rising).collect();
    let u: Vec<f64> = t.iter().map(|&v| v - t[0]).collect();
    let (k, fixed, duty) = if o.data {
        let ui = 1.0 / o.freq.expect("validated");
        match data_indices(&t, ui) {
            Ok(k) => (k, (o.reference() == Reference::Fixed).then_some(ui), None),
            Err(e) => {
                notices.push(format!("{name}: no DCD: {e}"));
                return None;
            }
        }
    } else {
        if let Some(i) = all.windows(2).position(|w| w[0].rising == w[1].rising) {
            notices.push(format!(
                "{name}: no DCD: the edges do not alternate at t = {:e} (a runt pulse)",
                all[i + 1].t
            ));
            return None;
        }
        let (mut hs, mut ls) = (vec![], vec![]);
        for w in all.windows(2) {
            if w[0].rising {
                hs.push(w[1].t - w[0].t);
            } else {
                ls.push(w[1].t - w[0].t);
            }
        }
        let h = hs.iter().sum::<f64>() / hs.len() as f64;
        let l = ls.iter().sum::<f64>() / ls.len() as f64;
        let k: Vec<f64> = (0..t.len()).map(|n| n as f64).collect();
        let fixed = match (o.reference(), o.freq) {
            (Reference::Fixed, Some(f)) => Some(0.5 / f),
            _ => None,
        };
        (k, fixed, Some((h, l)))
    };
    let (a_fall, a_rise, _s) = fit_two_phases(&k, &u, &g, fixed);
    Some(Dcd {
        dcd: (a_rise - a_fall).abs(),
        duty_cycle: duty.map(|(h, l)| h / (h + l)),
        high_mean: duty.map(|d| d.0),
        low_mean: duty.map(|d| d.1),
    })
}

/// Runs the `jitter` analysis on every run of `set`.
pub fn analyze(set: &RunSet, o: &JitterOptions) -> JitterReport {
    let mut runs = vec![];
    for run in &set.runs {
        let mut r = RunJitter {
            step: run.step,
            label: run.label.clone(),
            signals: vec![],
            error: None,
            notices: vec![],
        };
        if let Err(e) = check_axis(&run.x) {
            r.error = Some(e);
            runs.push(r);
            continue;
        }
        for name in &o.signals {
            match run.signal(name) {
                Some(sig) => {
                    let s = analyze_signal(run, sig, o, &mut r.notices);
                    r.signals.push(s);
                }
                None => {
                    let mut s = SignalJitter::new(&Signal {
                        name: name.clone(),
                        unit: String::new(),
                        y: vec![],
                    });
                    s.error = Some("not in the run".into());
                    r.signals.push(s);
                }
            }
        }
        runs.push(r);
    }
    JitterReport {
        source: set.source.clone(),
        options: o.clone(),
        runs,
    }
}

fn max_of<'a>(
    it: impl Iterator<Item = &'a SignalJitter>,
    f: impl Fn(&SignalJitter) -> Option<f64>,
) -> Option<f64> {
    it.filter_map(f).reduce(|a, b| if b > a { b } else { a })
}

impl JitterReport {
    /// Every run and signal has a result.
    pub fn all_ok(&self) -> bool {
        !self.runs.is_empty() && self.runs.iter().all(RunJitter::ok)
    }

    /// Every notice and error, run-prefixed when the raw has more than one run.
    pub fn notices(&self) -> Vec<String> {
        let multi = self.runs.len() > 1;
        let mut v = vec![];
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

    /// The JSON document (`fastspice-analysis-1`, kind `jitter`).
    pub fn json(&self) -> String {
        let o = &self.options;
        let settle = match &o.settle {
            None => "null".into(),
            Some(s) => Obj::new()
                .num("tol", s.tol)
                .num("abstol", s.abstol)
                .int("cycles", s.min_cycles)
                .finish(),
        };
        let options = Obj::new()
            .raw("signals", json::arr(o.signals.iter().map(|s| json::str(s))))
            .str("edges", o.edges().name())
            .opt("level", o.level)
            .opt("hyst", o.hyst)
            .bool("data", o.data)
            .opt("freq", o.freq)
            .str("ref", o.reference().name())
            .int("bins", o.bins)
            .raw("settle", settle)
            .opt("from", o.from)
            .opt("to", o.to)
            .str("std", "population")
            .finish();
        let runs = self.runs.iter().map(|r| {
            let sigs = r.signals.iter().map(signal_json);
            Obj::new()
                .int("step", r.step)
                .opt_str("label", r.label.as_deref())
                .str("status", if r.ok() { "ok" } else { "failed" })
                .opt_str("error", r.error.as_deref())
                .raw("signals", json::arr(sigs))
                .raw("notices", json::arr(r.notices.iter().map(|n| json::str(n))))
                .finish()
        });
        let all = || self.runs.iter().flat_map(|r| r.signals.iter());
        let summary = Obj::new()
            .int("runs", self.runs.len())
            .int("ok_runs", self.runs.iter().filter(|r| r.ok()).count())
            .bool("all_ok", self.all_ok())
            .opt(
                "period_jitter_rms",
                max_of(all(), |s| s.period.map(|p| p.std)),
            )
            .opt(
                "period_jitter_pkpk",
                max_of(all(), |s| s.period.map(|p| p.pkpk())),
            )
            .opt("c2c_rms", max_of(all(), |s| s.c2c.map(|c| c.rms)))
            .opt("c2c_max", max_of(all(), |s| s.c2c.map(|c| c.max_abs)))
            .opt("tie_rms", max_of(all(), |s| s.tie.as_ref().map(|t| t.rms)))
            .opt(
                "tie_pkpk",
                max_of(all(), |s| s.tie.as_ref().map(|t| t.max - t.min)),
            )
            .opt("dcd", max_of(all(), |s| s.dcd.map(|d| d.dcd)))
            .finish();
        Obj::new()
            .str("format", crate::FORMAT)
            .str("kind", "jitter")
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
                let _ = writeln!(out, "jitter: FAILED: {e}");
                continue;
            }
            for s in &r.signals {
                let n = &s.name;
                if let Some(e) = &s.error {
                    let _ = writeln!(out, "jitter({n}): FAILED: {e}");
                    continue;
                }
                let _ = writeln!(
                    out,
                    "edges({n})={} ({} rising, {} falling in [{:e}, {:e}])",
                    s.edges,
                    s.rising,
                    s.falling,
                    s.t0.unwrap_or(f64::NAN),
                    s.t1.unwrap_or(f64::NAN)
                );
                if let Some(p) = &s.period {
                    let _ = writeln!(out, "period({n})={:e}", p.mean);
                    let _ = writeln!(out, "period_jitter_rms({n})={:e}", p.std);
                    let _ = writeln!(out, "period_jitter_pkpk({n})={:e}", p.pkpk());
                }
                if let Some(c) = &s.c2c {
                    let _ = writeln!(out, "c2c_jitter_rms({n})={:e}", c.rms);
                    let _ = writeln!(out, "c2c_jitter_max({n})={:e}", c.max_abs);
                }
                if let Some(t) = &s.tie {
                    let _ = writeln!(out, "tie_rms({n})={:e}", t.rms);
                    let _ = writeln!(out, "tie_pkpk({n})={:e}", t.max - t.min);
                }
                if let Some(d) = &s.dcd {
                    let _ = writeln!(out, "dcd({n})={:e}", d.dcd);
                    if let Some(dc) = d.duty_cycle {
                        let _ = writeln!(out, "duty_cycle({n})={dc:e}");
                    }
                }
            }
        }
        out
    }
}

fn signal_json(s: &SignalJitter) -> String {
    let period = match &s.period {
        None => "null".into(),
        Some(p) => Obj::new()
            .int("count", p.count)
            .num("mean", p.mean)
            .num("freq", 1.0 / p.mean)
            .num("jitter_rms", p.std)
            .num("jitter_pkpk", p.pkpk())
            .num("min", p.min)
            .num("max", p.max)
            .finish(),
    };
    let c2c = match &s.c2c {
        None => "null".into(),
        Some(c) => Obj::new()
            .int("count", c.count)
            .num("rms", c.rms)
            .num("max", c.max_abs)
            .finish(),
    };
    let tie = match &s.tie {
        None => "null".into(),
        Some(t) => Obj::new()
            .str("ref", t.reference.name())
            .num("spacing", t.spacing)
            .num("period", t.period)
            .num("t_ref", t.t_ref)
            .num("rms", t.rms)
            .num("pkpk", t.max - t.min)
            .num("min", t.min)
            .num("max", t.max)
            .raw(
                "histogram",
                Obj::new()
                    .num("lo", t.hist.lo)
                    .num("hi", t.hist.hi)
                    .num("width", t.hist.width)
                    .raw(
                        "counts",
                        json::arr(t.hist.counts.iter().map(|c| c.to_string())),
                    )
                    .finish(),
            )
            .finish(),
    };
    let dcd = match &s.dcd {
        None => "null".into(),
        Some(d) => Obj::new()
            .num("dcd", d.dcd)
            .opt("duty_cycle", d.duty_cycle)
            .opt("high_mean", d.high_mean)
            .opt("low_mean", d.low_mean)
            .finish(),
    };
    let mut o = Obj::new()
        .str("name", &s.name)
        .str("unit", &s.unit)
        .str("status", if s.error.is_some() { "failed" } else { "ok" })
        .opt_str("error", s.error.as_deref())
        .opt("t0", s.t0)
        .opt("t1", s.t1)
        .opt("settle_time", s.settle_time)
        .opt("level", s.level)
        .opt("hyst", s.hyst)
        .int("edges", s.edges)
        .int("rising", s.rising)
        .int("falling", s.falling)
        .raw("period", period)
        .raw("c2c", c2c)
        .raw("tie", tie)
        .raw("dcd", dcd)
        .opt("interp_err", s.interp_err);
    if let Some((t, e)) = &s.series {
        o = o.raw(
            "series",
            Obj::new()
                .raw("t", json::arr(t.iter().map(|&v| json::num(v))))
                .raw("tie", json::arr(e.iter().map(|&v| json::num(v))))
                .finish(),
        );
    }
    o.finish()
}

#[cfg(test)]
#[path = "jitter_tests.rs"]
mod tests;

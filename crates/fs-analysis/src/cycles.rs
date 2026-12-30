//! Cycles of a periodic (or settling periodic) transient: the period estimate, the cycle
//! boundaries, exact per-cycle metrics of the piecewise-linear waveform, and the whole-cycle
//! window API that FFT / EMC / RMS / power analyses use to read an integer number of periods.
//!
//! The waveform between two time points is taken as the straight line a raw viewer draws (the
//! same reading `.meas AVG / RMS` uses), so the integrals below are exact for that waveform.

use crate::input::{check_axis, first_non_finite};

/// Where the period comes from.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PeriodSource {
    /// A given fundamental in Hz: boundaries every 1 / f, anchored at the end of the window.
    Freq(f64),
    /// Rising crossings of a signal through `level` (default: the midpoint of its range over the
    /// last half of the window), re-armed only below `level - hyst` (default: 5 % of that
    /// range). The boundaries are the crossing times, so the cycles follow a drifting period.
    Crossings {
        level: Option<f64>,
        hyst: Option<f64>,
    },
}

/// Options of the period estimate.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PeriodOptions {
    pub source: PeriodSource,
    /// The analysis window [from, to] (None: the whole record).
    pub from: Option<f64>,
    pub to: Option<f64>,
}

/// Relative spread of the crossing intervals above which the period is reported as irregular.
pub const IRREGULAR_SPREAD: f64 = 0.05;
/// Default hysteresis as a fraction of the period signal's range.
pub const DEFAULT_HYST_FRACTION: f64 = 0.05;

/// Why no cycles could be found.
#[derive(Debug, Clone, PartialEq)]
pub enum CycleError {
    /// A malformed time axis, a non-finite sample, a bad option.
    Input(String),
    /// Fewer than 3 crossings (fewer than 2 whole cycles) in the window.
    TooFewCrossings { found: usize, level: f64 },
    /// The period signal is constant over the last half of the window.
    Constant(f64),
    /// The window is shorter than one period.
    ShorterThanPeriod { span: f64, period: f64 },
}

impl std::fmt::Display for CycleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CycleError::Input(m) => f.write_str(m),
            CycleError::TooFewCrossings { found, level } => write!(
                f,
                "no period: {found} rising crossing(s) of level {level:e} in the window, need 3 \
                 (give the fundamental with --freq, or --level / --period-from)"
            ),
            CycleError::Constant(v) => write!(
                f,
                "no period: the period signal is constant ({v:e}) over the last half of the window"
            ),
            CycleError::ShorterThanPeriod { span, period } => write!(
                f,
                "no whole cycle: the window ({span:e} s) is shorter than the period ({period:e} s)"
            ),
        }
    }
}

/// The cycles found in a window.
#[derive(Debug, Clone, PartialEq)]
pub struct Cycles {
    /// Cycle boundaries, increasing; cycle k is [bounds[k], bounds[k + 1]].
    pub bounds: Vec<f64>,
    /// The period: 1 / f, or the median crossing interval of the last half of the cycles.
    pub period: f64,
    /// Crossing level and hysteresis used (None with a given frequency).
    pub level: Option<f64>,
    pub hyst: Option<f64>,
    /// Largest relative deviation of the last half's crossing intervals from `period` (0 with a
    /// given frequency).
    pub spread: f64,
}

/// A whole-cycle window [t0, t1] of `n_cycles` cycles.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Window {
    pub t0: f64,
    pub t1: f64,
    pub n_cycles: usize,
}

impl Window {
    /// The mean period of the window's cycles.
    pub fn period(&self) -> f64 {
        (self.t1 - self.t0) / self.n_cycles as f64
    }
    /// True when the window starts before `t` (e.g. the settle time: the window then holds
    /// part of the start-up transient).
    pub fn starts_before(&self, t: f64) -> bool {
        self.t0 < t
    }
}

/// Metrics of one cycle of a signal (exact for the piecewise-linear waveform).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CycleMetrics {
    pub t0: f64,
    pub t1: f64,
    pub mean: f64,
    pub rms: f64,
    pub max: f64,
    pub min: f64,
}

/// Names of the metrics in [`CycleMetrics::get`] order.
pub const METRICS: [&str; 4] = ["mean", "rms", "max", "min"];

impl CycleMetrics {
    /// Metric `i` of [`METRICS`].
    pub fn get(&self, i: usize) -> f64 {
        match i {
            0 => self.mean,
            1 => self.rms,
            2 => self.max,
            _ => self.min,
        }
    }
}

/// The window [lo, hi] clipped to the record; errors on an empty or inverted window.
pub fn clip_window(x: &[f64], from: Option<f64>, to: Option<f64>) -> Result<(f64, f64), String> {
    let (first, last) = (x[0], x[x.len() - 1]);
    let lo = from.map_or(first, |f| if f > first { f } else { first });
    let hi = to.map_or(last, |t| if t < last { t } else { last });
    if hi <= lo {
        return Err(format!(
            "empty window [{lo:e}, {hi:e}] (the record spans [{first:e}, {last:e}])"
        ));
    }
    Ok((lo, hi))
}

/// The value of the piecewise-linear waveform at `t` (inside the record; at a repeated time
/// point, the value after it).
pub fn value_at(x: &[f64], y: &[f64], t: f64) -> f64 {
    let i = x.partition_point(|&v| v <= t);
    if i == 0 {
        return y[0];
    }
    if i >= x.len() {
        return y[x.len() - 1];
    }
    let (x0, x1, y0, y1) = (x[i - 1], x[i], y[i - 1], y[i]);
    if x1 == x0 {
        return y1;
    }
    y0 + (y1 - y0) * ((t - x0) / (x1 - x0))
}

/// Mean, RMS, max and min of the waveform over [a, b] (a < b, both inside the record).
pub fn metrics(x: &[f64], y: &[f64], a: f64, b: f64) -> CycleMetrics {
    // interior points strictly inside (a, b), plus the interpolated end points
    let i0 = x.partition_point(|&v| v <= a);
    let i1 = x.partition_point(|&v| v < b);
    let (mut pt, mut py) = (a, value_at(x, y, a));
    let (mut s1, mut s2) = (0.0, 0.0);
    let (mut mx, mut mn) = (py, py);
    let mut step = |t: f64, v: f64| {
        let dt = t - pt;
        let (a1, a2) = fs_spec::steady::segment(py, v, dt);
        s1 += a1;
        s2 += a2;
        if v > mx {
            mx = v;
        }
        if v < mn {
            mn = v;
        }
        pt = t;
        py = v;
    };
    for i in i0..i1 {
        step(x[i], y[i]);
    }
    step(b, value_at(x, y, b));
    let span = b - a;
    let ms = s2 / span;
    CycleMetrics {
        t0: a,
        t1: b,
        mean: s1 / span,
        // rounding can leave a tiny negative mean square for a zero signal
        rms: if ms > 0.0 { ms.sqrt() } else { 0.0 },
        max: mx,
        min: mn,
    }
}

/// Rising crossings of `level` with a time in [lo, hi], re-armed at or below `level - hyst`, at the
/// linear-interpolated crossing time. They are those of the whole record: the points on either side
/// of a crossing and the point that armed it may lie outside the window.
pub fn rising_crossings(x: &[f64], y: &[f64], lo: f64, hi: f64, level: f64, hyst: f64) -> Vec<f64> {
    let mut out = vec![];
    // the last point before the window
    let start = x.partition_point(|&v| v < lo).saturating_sub(1);
    // was the signal low there after it was last high?
    let low = |v: f64| v <= level - hyst;
    let mut armed = (y[..x.len().min(start + 1)].iter().rev())
        .find(|v| low(**v) || **v >= level)
        .is_some_and(|v| low(*v));
    for i in start + 1..x.len() {
        if x[i - 1] > hi {
            break;
        }
        if low(y[i]) {
            armed = true;
        }
        if armed && y[i] >= level && y[i - 1] < level {
            let (x0, x1, y0, y1) = (x[i - 1], x[i], y[i - 1], y[i]);
            let t = if x1 > x0 {
                x0 + (x1 - x0) * ((level - y0) / (y1 - y0))
            } else {
                x1
            };
            if t >= lo && t <= hi {
                out.push(t);
            }
            armed = low(y[i]);
        }
    }
    out
}

/// Smallest and largest value of the piecewise-linear waveform over [a, b], both inside the record.
pub fn extent(x: &[f64], y: &[f64], a: f64, b: f64) -> (f64, f64) {
    let v0 = value_at(x, y, a);
    let (mut mn, mut mx) = (v0, v0);
    let (i, j) = (
        x.partition_point(|&v| v < a),
        x.partition_point(|&v| v <= b),
    );
    for v in y[i..j].iter().copied().chain([value_at(x, y, b)]) {
        if v > mx {
            mx = v;
        }
        if v < mn {
            mn = v;
        }
    }
    (mn, mx)
}

fn median(v: &mut [f64]) -> f64 {
    v.sort_by(f64::total_cmp);
    let n = v.len();
    if n % 2 == 1 {
        v[n / 2]
    } else {
        0.5 * (v[n / 2 - 1] + v[n / 2])
    }
}

impl Cycles {
    /// Finds the cycles of a run in the window of `o`: `y` is the period signal (unused with a
    /// given frequency).
    pub fn estimate(x: &[f64], y: &[f64], o: &PeriodOptions) -> Result<Cycles, CycleError> {
        check_axis(x).map_err(CycleError::Input)?;
        let (lo, hi) = clip_window(x, o.from, o.to).map_err(CycleError::Input)?;
        match o.source {
            PeriodSource::Freq(f) => Self::from_freq(lo, hi, f),
            PeriodSource::Crossings { level, hyst } => {
                if y.len() != x.len() {
                    return Err(CycleError::Input(format!(
                        "period signal has {} points, the time axis {}",
                        y.len(),
                        x.len()
                    )));
                }
                if let Some(i) = first_non_finite(y) {
                    return Err(CycleError::Input(format!(
                        "period signal is not finite at point {i} (t = {:e})",
                        x[i]
                    )));
                }
                Self::from_crossings(x, y, lo, hi, level, hyst)
            }
        }
    }

    /// Boundaries every 1 / f, anchored at `hi` (the settled end matters most).
    pub fn from_freq(lo: f64, hi: f64, f: f64) -> Result<Cycles, CycleError> {
        if !(f.is_finite() && f > 0.0) {
            return Err(CycleError::Input(format!(
                "--freq {f}: need a positive frequency"
            )));
        }
        let period = 1.0 / f;
        let span = hi - lo;
        // a relative slack of 1e-9 so a window of exactly k periods holds k cycles
        let n = (span / period * (1.0 + 1e-9)).floor();
        if n < 1.0 {
            return Err(CycleError::ShorterThanPeriod { span, period });
        }
        let n = n as usize;
        let mut bounds: Vec<f64> = (0..=n).map(|k| hi - (n - k) as f64 * period).collect();
        if bounds[0] < lo {
            bounds[0] = lo;
        }
        Ok(Cycles {
            bounds,
            period,
            level: None,
            hyst: None,
            spread: 0.0,
        })
    }

    /// Boundaries at the rising crossings of `y`.
    pub fn from_crossings(
        x: &[f64],
        y: &[f64],
        lo: f64,
        hi: f64,
        level: Option<f64>,
        hyst: Option<f64>,
    ) -> Result<Cycles, CycleError> {
        // range over the last half of the window (the part closest to the settled state)
        let mid = lo + 0.5 * (hi - lo);
        let (mn, mx) = extent(x, y, mid, hi);
        if level.is_none() && mx == mn {
            return Err(CycleError::Constant(mx));
        }
        let level = level.unwrap_or(0.5 * (mx + mn));
        let hyst = hyst.unwrap_or(DEFAULT_HYST_FRACTION * (mx - mn));
        if !(level.is_finite() && hyst.is_finite() && hyst >= 0.0) {
            return Err(CycleError::Input(format!(
                "bad crossing level {level:e} / hysteresis {hyst:e}"
            )));
        }
        let bounds = rising_crossings(x, y, lo, hi, level, hyst);
        if bounds.len() < 3 {
            return Err(CycleError::TooFewCrossings {
                found: bounds.len(),
                level,
            });
        }
        // the intervals that reach into the last half of the window, by TIME: after a slow clock
        // became fast most crossings are fast ones, however long the slow part was
        let iv: Vec<f64> = bounds.windows(2).map(|w| w[1] - w[0]).collect();
        let first = bounds[1..].partition_point(|&b| b <= mid);
        let half = &iv[if first < iv.len() {
            first
        } else {
            iv.len() - 1
        }..];
        let period = median(&mut half.to_vec());
        let spread = half
            .iter()
            .map(|&d| (d - period).abs() / period)
            .fold(0.0, |m, d| if d > m { d } else { m });
        Ok(Cycles {
            bounds,
            period,
            level: Some(level),
            hyst: Some(hyst),
            spread,
        })
    }

    /// Number of whole cycles.
    pub fn len(&self) -> usize {
        self.bounds.len() - 1
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// True when the crossing intervals vary by more than [`IRREGULAR_SPREAD`].
    pub fn irregular(&self) -> bool {
        self.spread > IRREGULAR_SPREAD
    }

    /// The first boundary from which on every interval is one period (within
    /// [`IRREGULAR_SPREAD`]): cycles before it ran at another clock.
    pub fn regular_from(&self) -> usize {
        (self.bounds.windows(2))
            .rposition(|w| (w[1] - w[0] - self.period).abs() > IRREGULAR_SPREAD * self.period)
            .map_or(0, |i| i + 1)
    }

    /// The per-cycle metrics of signal `y` (same time axis `x`).
    pub fn metrics(&self, x: &[f64], y: &[f64]) -> Vec<CycleMetrics> {
        self.bounds
            .windows(2)
            .map(|w| metrics(x, y, w[0], w[1]))
            .collect()
    }

    /// The whole-cycle window API: the LATEST whole cycles inside [from, to] (None: unbounded),
    /// at most `max_cycles` of them (None: all), none from before a change of the clock
    /// ([`Cycles::regular_from`]). None when no whole cycle fits.
    pub fn window(
        &self,
        from: Option<f64>,
        to: Option<f64>,
        max_cycles: Option<usize>,
    ) -> Option<Window> {
        // boundaries within 1e-9 periods of the limits count as inside (floating-point slack)
        let eps = 1e-9 * self.period;
        let inside: Vec<f64> = self.bounds[self.regular_from()..]
            .iter()
            .copied()
            .filter(|&b| from.is_none_or(|f| b >= f - eps) && to.is_none_or(|t| b <= t + eps))
            .collect();
        if inside.len() < 2 {
            return None;
        }
        let mut n = inside.len() - 1;
        if let Some(m) = max_cycles {
            if m == 0 {
                return None;
            }
            if m < n {
                n = m;
            }
        }
        let t1 = inside[inside.len() - 1];
        let t0 = inside[inside.len() - 1 - n];
        Some(Window {
            t0,
            t1,
            n_cycles: n,
        })
    }
}

//! Engineering features of transient signals and their errors against a reference (the accuracy
//! measure of the comparison).
//!
//! Pointwise error is the wrong measure where phase drift dominates (oscillators, switchers): two
//! correct runs of a free-running oscillator differ pointwise by the full amplitude after enough
//! cycles. What an engineer reads off such a waveform are features, and those converge:
//!
//! | measure | definition (per signal) | window | unit of the raw error |
//! |---|---|---|---|
//! | `nrms` | RMS of `run - ref` over the uniform resampling | whole span | `scale` |
//! | `mean` | difference of the time averages (average / DC / output voltage) | 2nd half | `scale` |
//! | `ripple` | difference of the peak-to-peak values | 2nd half | `max(pp_ref, 0.1 scale)` |
//! | `acrms` | difference of the RMS about the mean (AC content, efficiency-relevant RMS) | 2nd half | `max(acrms_ref, 0.1 scale)` |
//! | `period` | relative difference of the mean period (frequency) | 2nd half | `period_ref` |
//! | `duty` | difference of the mean duty cycle | 2nd half | absolute |
//! | `overshoot` | difference of the overshoot beyond the final value, per unit step | whole span | absolute |
//! | `settle` | difference of the 2 % settling time | whole span | `max(settle_ref, 1e-2 span_t)` |
//!
//! `scale = max(span_ref, 1e-3 max|ref|, floor)` (floor 1 mV for `v(...)`, 1 uA otherwise), the
//! same as the reference gate (`referr`, D35). Periodic features apply only where the
//! **reference** has a robust, significant period ([`robust_period`]: at least [`MIN_CYCLES`]
//! Schmitt cycles about its mid level, cycle lengths within [`PERIOD_SPREAD_MAX`], settled
//! peak-to-peak at least [`PERIOD_MIN_PP`] of the signal's range; SCORE-1.1); step features
//! only where the reference moves by at least 20 % of its span from start to end and is not
//! periodic. A feature the reference has and the run lacks (a lost oscillation, or no robust period
//! in the run) is an error of 1 (100 %); a period error is capped there. No feature is chosen by a signal's or deck's name.
//!
//! Every raw error is divided by its engineering tolerance ([`Measure::tol`]), so 1.0 = at the
//! tolerance. Which measures judge a deck follows from its reference class ([`Class`], from the
//! reference gate): pointwise-converged decks (C) on all, switching decks (S) on the stable
//! measures only, chaotic decks (X) on the statistical ones at 10x the tolerance.

use crate::{Wave, fmax, interp, is_current};

/// Minimum Schmitt cycles of the reference in the window for the periodic features.
pub const MIN_CYCLES: usize = 4;
/// Floor of the ripple / AC RMS denominators, relative to `scale` (SCORE-1.1; SCORE-1: 1e-2).
/// With the 1e-2 tolerance of those measures the absolute floor is 1e-3 scale, the mean's
/// tolerance: the peak-to-peak or AC RMS of a nearly settled signal is not judged 10x more
/// strictly than any single value of it.
pub const AMP_FLOOR: f64 = 0.1;
/// Uniform samples for the pointwise RMS error.
const NRMS_SAMPLES: usize = 20_000;

/// Reference class of a deck (decided by the reference gate from the convergence of its own
/// reference levels, never by name; D35 section 3). `Unknown`: no class available, judged as S
/// (the stable measures hold for converged decks too, so this never flatters a run).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    C,
    S,
    X,
    Unknown,
}

impl Class {
    pub fn parse(s: &str) -> Class {
        match s {
            "C" | "c" => Class::C,
            "S" | "s" => Class::S,
            "X" | "x" => Class::X,
            _ => Class::Unknown,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Class::C => "C",
            Class::S => "S",
            Class::X => "X",
            Class::Unknown => "?",
        }
    }
    /// The measures that judge a deck of this class, and the tolerance multiplier.
    pub fn measures(self) -> (&'static [Measure], f64) {
        use Measure::*;
        match self {
            Class::C => (
                &[Nrms, Mean, Ripple, AcRms, Period, Duty, Overshoot, Settle],
                1.0,
            ),
            Class::S | Class::Unknown => (&[Mean, Ripple, AcRms, Period, Duty], 1.0),
            Class::X => (&[Mean, AcRms, Period], 10.0),
        }
    }
}

/// One accuracy measure.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Measure {
    Nrms,
    Mean,
    Ripple,
    AcRms,
    Period,
    Duty,
    Overshoot,
    Settle,
    /// Sweeps (non-transient plots, [`sweep_error`]): AC gain (dB) and phase (degrees), noise
    /// density (dB), OP / DC-sweep values (relative, with an absolute floor).
    Gain,
    Phase,
    Noise,
    Op,
}

pub const MEASURES: [Measure; 12] = [
    Measure::Nrms,
    Measure::Mean,
    Measure::Ripple,
    Measure::AcRms,
    Measure::Period,
    Measure::Duty,
    Measure::Overshoot,
    Measure::Settle,
    Measure::Gain,
    Measure::Phase,
    Measure::Noise,
    Measure::Op,
];

impl Measure {
    pub fn name(self) -> &'static str {
        match self {
            Measure::Nrms => "nrms",
            Measure::Mean => "mean",
            Measure::Ripple => "ripple",
            Measure::AcRms => "acrms",
            Measure::Period => "period",
            Measure::Duty => "duty",
            Measure::Overshoot => "overshoot",
            Measure::Settle => "settle",
            Measure::Gain => "gain",
            Measure::Phase => "phase",
            Measure::Noise => "noise",
            Measure::Op => "op",
        }
    }
    /// Engineering tolerance of the raw error (score definition SCORE-1; aligned with the D35
    /// contract at reltol 1e-3: rms 10 rl, mean 1 rl, pp 10 rl, period 1 rl). `Op` errors are
    /// already in units of `1e-3 |ref| + floor` (SPICE's own reltol/vntol form).
    pub fn tol(self) -> f64 {
        match self {
            Measure::Nrms => 1e-2,
            Measure::Mean => 1e-3,
            Measure::Ripple => 1e-2,
            Measure::AcRms => 1e-2,
            Measure::Period => 1e-3,
            Measure::Duty => 2e-3,
            Measure::Overshoot => 1e-2,
            Measure::Settle => 2e-2,
            Measure::Gain => 0.1,
            Measure::Phase => 1.0,
            Measure::Noise => 0.1,
            Measure::Op => 1.0,
        }
    }
}

/// Features of one signal over `[a, b]`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Feat {
    pub mean: f64,
    pub acrms: f64,
    pub min: f64,
    pub max: f64,
    /// Mean period and duty cycle (`None`: fewer than [`MIN_CYCLES`] cycles).
    pub period: Option<f64>,
    pub duty: Option<f64>,
    pub cycles: usize,
    /// Relative standard deviation of the cycle lengths (rise to rise; 0 for a perfectly
    /// periodic signal; `NaN` without a period).
    pub spread: f64,
}

impl Feat {
    pub fn pp(&self) -> f64 {
        self.max - self.min
    }
}

/// Time average and RMS about it of the piecewise-linear signal over `[a, b]` (exact integrals
/// of the interpolant, so independent of the grid).
fn mean_acrms(t: &[f64], x: &[f64], a: f64, b: f64) -> (f64, f64) {
    let w = b - a;
    if w <= 0.0 {
        let v = interp(t, x, a);
        return (v, 0.0);
    }
    let pts = segment_points(t, x, a, b);
    let (mut s1, mut s2) = (0.0, 0.0);
    for p in pts.windows(2) {
        let ((t0, y0), (t1, y1)) = (p[0], p[1]);
        let h = t1 - t0;
        s1 += 0.5 * h * (y0 + y1);
        // exact integral of the square of a linear segment
        s2 += h * (y0 * y0 + y0 * y1 + y1 * y1) / 3.0;
    }
    let m = s1 / w;
    let q = s2 / w - m * m;
    (m, q.max(0.0).sqrt())
}

/// The interpolant's points over `[a, b]`: the interpolated ends and every sample inside.
fn segment_points(t: &[f64], x: &[f64], a: f64, b: f64) -> Vec<(f64, f64)> {
    let i0 = t.partition_point(|&s| s <= a);
    let i1 = t.partition_point(|&s| s < b);
    let mut v = Vec::with_capacity(i1.saturating_sub(i0) + 2);
    v.push((a, interp(t, x, a)));
    for i in i0..i1 {
        v.push((t[i], x[i]));
    }
    v.push((b, interp(t, x, b)));
    v
}

/// Features of `x(t)` over `[a, b]`.
pub fn features(t: &[f64], x: &[f64], a: f64, b: f64) -> Feat {
    let pts = segment_points(t, x, a, b);
    let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
    for &(_, y) in &pts {
        lo = lo.min(y);
        hi = hi.max(y);
    }
    let (mean, acrms) = mean_acrms(t, x, a, b);
    let mut f = Feat {
        mean,
        acrms,
        min: lo,
        max: hi,
        spread: f64::NAN,
        ..Feat::default()
    };
    // Schmitt crossings of the mid level, band 10 % of the peak-to-peak value
    let mid = 0.5 * (lo + hi);
    let band = 0.1 * (hi - lo);
    if !band.is_finite() || band <= 0.0 {
        return f;
    }
    let (mut rises, mut falls) = (Vec::new(), Vec::new());
    let mut state = 0i8;
    // last sample on the other side of `mid` before the current excursion (for the crossing
    // instant: linear interpolation at `mid` between the last two samples around it)
    for k in 0..pts.len() {
        let y = pts[k].1;
        let s = if y > mid + band {
            1
        } else if y < mid - band {
            -1
        } else {
            0
        };
        if s != 0 && state != 0 && s != state {
            // walk back to the segment that crosses `mid`
            let mut j = k;
            while j > 0 && (pts[j - 1].1 - mid) * (pts[k].1 - mid) > 0.0 {
                j -= 1;
            }
            let tc = if j == 0 {
                pts[0].0
            } else {
                let ((t0, y0), (t1, y1)) = (pts[j - 1], pts[j]);
                if y1 == y0 {
                    t1
                } else {
                    t0 + (mid - y0) * (t1 - t0) / (y1 - y0)
                }
            };
            if s > 0 {
                rises.push(tc);
            } else {
                falls.push(tc);
            }
        }
        if s != 0 {
            state = s;
        }
    }
    if rises.len() > MIN_CYCLES {
        let n = rises.len() - 1;
        f.cycles = n;
        let period = (rises[n] - rises[0]) / n as f64;
        f.period = Some(period);
        let var = rises
            .windows(2)
            .map(|c| (c[1] - c[0] - period).powi(2))
            .sum::<f64>()
            / n as f64;
        f.spread = var.sqrt() / period;
        // duty: high time per cycle (rise to the next fall), averaged over the full cycles
        let mut sum = 0.0;
        let mut cnt = 0usize;
        for c in rises.windows(2) {
            let k = falls.partition_point(|&s| s <= c[0]);
            if let Some(&tf) = falls.get(k) {
                if tf < c[1] {
                    sum += (tf - c[0]) / (c[1] - c[0]);
                    cnt += 1;
                }
            }
        }
        if cnt > 0 {
            f.duty = Some(sum / cnt as f64);
        }
    }
    f
}

/// Largest relative spread of the cycle lengths of a robust period (SCORE-1.1): beyond it the
/// signal has no single period (burst / pulse-skipping modes, data-dependent edges, double
/// crossings of ringing), and a mean period is a count of edges, not a frequency.
pub const PERIOD_SPREAD_MAX: f64 = 0.05;
/// Smallest settled peak-to-peak of a significant period, relative to the signal's range
/// `max(span, max |x|)` over the whole window (SCORE-1.1): a smaller oscillation is ripple on a
/// level, judged by the ripple / AC RMS measures, not by its period.
pub const PERIOD_MIN_PP: f64 = 0.05;

/// The mean period of `f` if it is robust (at least [`MIN_CYCLES`] cycles with a spread of at
/// most [`PERIOD_SPREAD_MAX`]) and significant (peak-to-peak at least [`PERIOD_MIN_PP`] of
/// `range` and at least `floor`).
pub fn robust_period(f: &Feat, range: f64, floor: f64) -> Option<f64> {
    let p = f.period?;
    (f.spread <= PERIOD_SPREAD_MAX && f.pp() >= fmax(PERIOD_MIN_PP * range, floor) && p > 0.0)
        .then_some(p)
}

/// Step-response features over `[a, b]`: overshoot per unit step and 2 % settling time (from
/// `a`); `None` unless the signal moves by at least 20 % of its span from start to end.
pub fn step_features(t: &[f64], x: &[f64], a: f64, b: f64) -> Option<(f64, f64)> {
    let pts = segment_points(t, x, a, b);
    let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
    for &(_, y) in &pts {
        lo = lo.min(y);
        hi = hi.max(y);
    }
    let span = hi - lo;
    // final value: average over the last 5 % of the window
    let fin = mean_acrms(t, x, b - 0.05 * (b - a), b).0;
    let step = fin - pts[0].1;
    if span.is_nan() || span <= 0.0 || step.abs() < 0.2 * span {
        return None;
    }
    let over = if step > 0.0 { hi - fin } else { fin - lo };
    let band = 0.02 * step.abs();
    let mut settle = a;
    for p in pts.windows(2) {
        if (p[0].1 - fin).abs() > band || (p[1].1 - fin).abs() > band {
            settle = p[1].0;
        }
    }
    Some(((over / step.abs()).max(0.0), settle - a))
}

/// Raw errors (in tolerance units, before the class multiplier) of one run signal against the
/// reference signal, for every measure that applies.
pub fn signal_errors(
    rt: &[f64],
    rx: &[f64],
    wt: &[f64],
    wx: &[f64],
    a: f64,
    b: f64,
    floor: f64,
) -> Vec<(Measure, f64)> {
    let mut out = Vec::new();
    let mut maxabs = 0.0f64;
    let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
    for &v in rx {
        maxabs = fmax(maxabs, v.abs());
        lo = lo.min(v);
        hi = hi.max(v);
    }
    let scale = fmax(fmax(hi - lo, 1e-3 * maxabs), floor);
    // whole span: pointwise RMS on a uniform grid
    let mut s2 = 0.0;
    for j in 0..NRMS_SAMPLES {
        let at = a + (j as f64 + 0.5) * (b - a) / NRMS_SAMPLES as f64;
        let d = interp(wt, wx, at) - interp(rt, rx, at);
        s2 += d * d;
    }
    let nrms = (s2 / NRMS_SAMPLES as f64).sqrt() / scale;
    out.push((Measure::Nrms, nrms / Measure::Nrms.tol()));
    // settled half
    let h = 0.5 * (a + b);
    let fr = features(rt, rx, h, b);
    let fw = features(wt, wx, h, b);
    // amplitude measures are relative to the reference amplitude, but never stricter than a
    // pointwise value (the mean's tolerance, 1e-3 scale): floor [`AMP_FLOOR`] scale (SCORE-1.1)
    let den = |r: f64| fmax(r, AMP_FLOOR * scale);
    let push = |out: &mut Vec<(Measure, f64)>, m: Measure, e: f64| {
        let e = if e.is_nan() { f64::INFINITY } else { e };
        out.push((m, e / m.tol()));
    };
    push(&mut out, Measure::Mean, (fw.mean - fr.mean).abs() / scale);
    push(
        &mut out,
        Measure::Ripple,
        (fw.pp() - fr.pp()).abs() / den(fr.pp()),
    );
    push(
        &mut out,
        Measure::AcRms,
        (fw.acrms - fr.acrms).abs() / den(fr.acrms),
    );
    // SCORE-1.1: the periodic features apply only where the reference has a robust,
    // significant period ([`robust_period`]). The run's mean period is compared as it is: an
    // irregular run (missed or extra edges) against a regular reference is a real deviation,
    // and its mean period is off by the share of missed / extra edges; a run without cycles
    // lost the oscillation (error 1, the cap of the period error)
    if let Some(pr) = robust_period(&fr, fmax(hi - lo, maxabs), floor) {
        let e = fw.period.map_or(1.0, |pw| ((pw - pr).abs() / pr).min(1.0));
        push(&mut out, Measure::Period, e);
        if let Some(dr) = fr.duty {
            let e = fw.duty.map_or(1.0, |dw| (dw - dr).abs());
            push(&mut out, Measure::Duty, e);
        }
    } else if let Some((or, sr)) = step_features(rt, rx, a, b) {
        let (ow, sw) = step_features(wt, wx, a, b).unwrap_or((f64::NAN, f64::NAN));
        push(&mut out, Measure::Overshoot, (ow - or).abs());
        push(
            &mut out,
            Measure::Settle,
            (sw - sr).abs() / fmax(sr, 1e-2 * (b - a)),
        );
    }
    out
}

/// Per measure over signals: p90 and max (tolerance units), the count, and the index of the
/// worst signal in the reference (never a name).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MAgg {
    pub n: usize,
    pub p90: f64,
    pub max: f64,
    pub arg: usize,
}

/// A deck's accuracy against a reference.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DeckErr {
    pub class: Option<Class>,
    pub signals: usize,
    /// Fraction of the reference's span the run covers.
    pub cover: f64,
    pub per: Vec<(Measure, MAgg)>,
    /// The deck error: max over the class's measures of `max(p90, max / 10)`, times the class
    /// multiplier's inverse (1.0 = at the engineering tolerance). Infinity when the run does
    /// not cover the reference span (a run that stopped early is not accurate).
    pub e: f64,
    /// The measure that sets `e`.
    pub worst: Option<Measure>,
}

impl DeckErr {
    pub fn json(&self) -> String {
        let mut s = format!(
            "{{\"class\":\"{}\",\"signals\":{},\"cover\":{:.6},\"e\":{},\"worst\":\"{}\"",
            self.class.map_or("?", Class::name),
            self.signals,
            self.cover,
            num(self.e),
            self.worst.map_or("", Measure::name)
        );
        for (m, a) in &self.per {
            s.push_str(&format!(
                ",\"{}\":{{\"n\":{},\"p90\":{},\"max\":{},\"arg\":{}}}",
                m.name(),
                a.n,
                num(a.p90),
                num(a.max),
                a.arg
            ));
        }
        s.push('}');
        s
    }
}

/// A JSON number (NaN as null, infinity as 1e999).
pub fn num(v: f64) -> String {
    if v.is_nan() {
        "null".into()
    } else if v.is_infinite() {
        if v > 0.0 {
            "1e999".into()
        } else {
            "-1e999".into()
        }
    } else {
        format!("{v:.4e}")
    }
}

/// Accuracy of run `w` against reference `r` (first transient plots), judged by `class`.
pub fn deck_error(r: &Wave, w: &Wave, class: Class) -> Result<DeckErr, String> {
    let mut acc = DeckAcc::new(&r.t, &w.t, class)?;
    for (i, name) in r.names.iter().enumerate() {
        let Some(j) = w.names.iter().position(|n| n == name) else {
            continue;
        };
        acc.add(i, name, &r.t, &r.cols[i], &w.t, &w.cols[j]);
    }
    Ok(acc.finish())
}

/// [`deck_error`] signal by signal, so a caller can feed signals in batches (streamed raws,
/// bounded memory) and get the same result: `new` from the two time axes, `add` per reference
/// signal present in the run (any order; `i` = the signal's index in the reference), `finish`.
pub struct DeckAcc {
    d: DeckErr,
    class: Class,
    a: f64,
    b: f64,
    vals: Vec<(Measure, Vec<(f64, usize)>)>,
}

impl DeckAcc {
    pub fn new(rt: &[f64], wt: &[f64], class: Class) -> Result<DeckAcc, String> {
        let (Some(&r0), Some(&r1)) = (rt.first(), rt.last()) else {
            return Err("empty reference".into());
        };
        let (Some(&w0), Some(&w1)) = (wt.first(), wt.last()) else {
            return Err("empty run".into());
        };
        let a = r0.max(w0);
        let b = r1.min(w1);
        let cover = if r1 > r0 {
            ((b - a) / (r1 - r0)).max(0.0)
        } else {
            0.0
        };
        Ok(DeckAcc {
            d: DeckErr {
                class: Some(class),
                cover,
                e: f64::INFINITY,
                ..DeckErr::default()
            },
            class,
            a,
            b,
            vals: MEASURES.iter().map(|&m| (m, vec![])).collect(),
        })
    }

    /// One reference signal `rx` (index `i`, lower-case `name`) against the run's `wx`.
    /// Reference signals with non-finite values are skipped (not counted).
    pub fn add(&mut self, i: usize, name: &str, rt: &[f64], rx: &[f64], wt: &[f64], wx: &[f64]) {
        if self.b <= self.a || rx.iter().any(|v| !v.is_finite()) {
            return;
        }
        let floor = if is_current(name) { 1e-6 } else { 1e-3 };
        self.d.signals += 1;
        for (m, e) in signal_errors(rt, rx, wt, wx, self.a, self.b, floor) {
            if let Some(slot) = self.vals.iter_mut().find(|(k, _)| *k == m) {
                slot.1.push((e, i));
            }
        }
    }

    pub fn finish(self) -> DeckErr {
        let DeckAcc {
            mut d,
            class,
            a,
            b,
            mut vals,
        } = self;
        if b <= a {
            return d;
        }
        // reference order, as if added in it: ties in the aggregate break the same way
        for (_, v) in &mut vals {
            v.sort_by_key(|x| x.1);
        }
        let (ms, mult) = class.measures();
        let e = aggregate(&mut d, vals, ms, mult);
        // a run that misses more than 0.1 % of the reference span did not finish: no accuracy
        d.e = if d.signals == 0 || d.cover < 0.999 {
            f64::INFINITY
        } else {
            e
        };
        d
    }
}

/// Per-measure p90 / max over the collected `(error, signal index)` values into `d.per` and
/// `d.worst`; returns the deck error over the measures `ms` (divided by `mult`).
fn aggregate(
    d: &mut DeckErr,
    vals: Vec<(Measure, Vec<(f64, usize)>)>,
    ms: &[Measure],
    mult: f64,
) -> f64 {
    let aggs = vals
        .into_iter()
        .filter(|(_, v)| !v.is_empty())
        .map(|(m, mut v)| {
            v.sort_by(|x, y| x.0.total_cmp(&y.0));
            let n = v.len();
            let p90 = v[p90_rank(n)].0;
            let (max, arg) = v[n - 1];
            (m, MAgg { n, p90, max, arg })
        })
        .collect();
    finish(d, aggs, ms, mult)
}

/// The rank (0-based, ascending by `f64::total_cmp`) of the p90 of `n >= 1` values.
pub(crate) fn p90_rank(n: usize) -> usize {
    ((n - 1) as f64 * 0.9).round() as usize
}

/// The per-measure aggregates (in [`MEASURES`] order, non-empty measures only) into `d.per` and
/// `d.worst`; returns the deck error over the measures `ms` (divided by `mult`). Shared by the
/// in-memory and the streamed ([`crate::stream`]) aggregation.
pub(crate) fn finish(
    d: &mut DeckErr,
    aggs: Vec<(Measure, MAgg)>,
    ms: &[Measure],
    mult: f64,
) -> f64 {
    let mut e = 0.0f64;
    for (m, agg) in aggs {
        let (p90, max) = (agg.p90, agg.max);
        if ms.contains(&m) {
            let dm = fmax(p90, max / 10.0) / mult;
            if dm > e || d.worst.is_none() {
                e = fmax(e, dm);
                d.worst = Some(m);
            }
        }
        d.per.push((m, agg));
    }
    e
}

/// Accuracy of a non-transient result (AC, noise, OP, DC sweep; every plot of the raw, `.step`
/// plots by index) against a reference raw. Per signal and sweep point:
/// - AC (complex): gain error in dB and phase error in degrees (wrapped), at the points where the
///   reference magnitude is within 60 dB (gain) / 40 dB (phase) of the signal's peak;
/// - noise (real, densities): error in dB where the reference is within 60 dB of its peak;
/// - OP / DC sweep / TF (real): `|run - ref| / (1e-3 |ref| + floor)` (floor 10 uV / 10 nA).
///
/// The sweep axes must agree (to 1e-9 relative); the transient plots are skipped (that is
/// [`deck_error`]'s job). `Err` when the plots or axes do not correspond.
pub fn sweep_error(r: &[u8], w: &[u8]) -> Result<DeckErr, String> {
    sweep_error_sel(r, w, None)
}

/// [`sweep_error`] on the reference signals in `only` (lower-case names; `None`: every signal
/// the run and the reference share), so two runs can be judged on the same signal set.
pub fn sweep_error_sel(r: &[u8], w: &[u8], only: Option<&[String]>) -> Result<DeckErr, String> {
    sweep_error_impl(r, w, only, false, &SweepOpts::default()).map(|x| x.0)
}

/// [`sweep_error`] on the sweep points both raws have: per plot, one axis may extend the other
/// at the end (e.g. LTspice drops the `fstop` point of a log sweep in some `.step` plots); the
/// points only one side has are not compared and are counted instead:
/// `(error, reference-only points, run-only points)`. The common points must still agree.
pub fn sweep_error_common(r: &[u8], w: &[u8]) -> Result<(DeckErr, usize, usize), String> {
    sweep_error_impl(r, w, None, true, &SweepOpts::default()).map(|x| (x.0, x.1, x.2))
}

/// AC residue floor of [`SweepOpts::ac_floor`] for voltages (V): the transient absolute floors
/// (`Tol::v_floor` 1 mV, `Tol::i_floor` 1 uA) scaled by 1e-6, so the V:A ratio is the same.
pub const AC_V_FLOOR: f64 = 1e-9;
/// AC residue floor of [`SweepOpts::ac_floor`] for currents (A); see [`AC_V_FLOOR`].
pub const AC_I_FLOOR: f64 = 1e-12;

/// Opt-in relaxations of the sweep comparison for the corpus sweep's LTspice verdict (`xtask
/// e2e --sweep-cmp`). `Default` is no relaxation: the comparison gates, tier1 and the score
/// card use, unchanged.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SweepOpts {
    /// AC gain / phase: a point where both magnitudes are below the residue floor
    /// ([`AC_V_FLOOR`] / [`AC_I_FLOOR`]) is not compared (two rounding residues of a zero
    /// signal have no meaningful ratio). A point where only one side is above it is compared.
    pub ac_floor: bool,
    /// A sweep point whose LTspice value is not finite is not compared but counted
    /// ([`SweepNote::lt_nonfinite`]), as the transient comparison skips such signals with a
    /// note. The peaks the relative thresholds use are then taken over finite values only.
    pub skip_nonfinite_lt: bool,
    /// Lower-case signal names not compared.
    pub exclude: Vec<String>,
    /// Compare only these lower-case signal names (`None`: every shared signal).
    pub only: Option<Vec<String>>,
}

impl SweepOpts {
    /// Whether signal `lname` (lower case) is compared under these options.
    pub fn selects(&self, lname: &str) -> bool {
        !self.exclude.iter().any(|x| x == lname)
            && self
                .only
                .as_ref()
                .is_none_or(|o| o.iter().any(|x| x == lname))
    }
}

/// What the opt-in relaxations of [`SweepOpts`] skipped.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SweepNote {
    /// Sweep points not compared because LTspice's value is not finite.
    pub lt_nonfinite: usize,
    /// AC points not compared because both magnitudes are below the residue floor.
    pub ac_floored: usize,
}

/// [`sweep_error_common`] with opt-in relaxations; also returns what they skipped.
pub fn sweep_error_common_opts(
    r: &[u8],
    w: &[u8],
    opts: &SweepOpts,
) -> Result<(DeckErr, usize, usize, SweepNote), String> {
    sweep_error_impl(r, w, None, true, opts)
}

/// The measures of a sweep comparison (deck error over these).
pub(crate) const SWEEP_MEASURES: [Measure; 4] =
    [Measure::Gain, Measure::Phase, Measure::Noise, Measure::Op];

/// One column of a plot (or of a `.step` plot's slice of it).
#[derive(Clone, Copy)]
pub(crate) enum ColRef<'a> {
    Real(&'a [f64]),
    Complex(&'a [fs_out::C64]),
}

impl<'a> ColRef<'a> {
    pub(crate) fn of(c: &'a fs_out::Column) -> ColRef<'a> {
        match c {
            fs_out::Column::Real(v) => ColRef::Real(v),
            fs_out::Column::Complex(v) => ColRef::Complex(v),
        }
    }
}

/// The value aggregated for one sweep error `e` of measure `m`: in tolerance units, NaN as
/// infinity.
pub(crate) fn sweep_value(m: Measure, e: f64) -> f64 {
    let e = if e.is_nan() { f64::INFINITY } else { e };
    e / m.tol()
}

/// The sweep errors of one signal (reference column `ra`, run column `wb`, lower-case name
/// `lname`) of a plot of kind `kind`, in point order, through `push(measure, error)`; see
/// [`sweep_error`]. `opts` adds the opt-in relaxations of [`SweepOpts`] (none by default);
/// what they skipped is added to `note`. `Err` when one column is real and the other complex.
/// Shared by the in-memory and the streamed ([`crate::stream`]) comparison.
pub(crate) fn sweep_signal(
    kind: fs_out::AnalysisKind,
    ra: ColRef,
    wb: ColRef,
    lname: &str,
    opts: &SweepOpts,
    note: &mut SweepNote,
    push: &mut dyn FnMut(Measure, f64),
) -> Result<(), ()> {
    let skip_nf = opts.skip_nonfinite_lt;
    match (ra, wb) {
        (ColRef::Complex(ra), ColRef::Complex(wb)) => {
            let mag = |c: &fs_out::C64| c.re.hypot(c.im);
            let fin = |c: &fs_out::C64| c.re.is_finite() && c.im.is_finite();
            let peak = ra
                .iter()
                .filter(|c| !skip_nf || fin(c))
                .map(mag)
                .fold(0.0, fmax);
            let floor = if is_current(lname) {
                AC_I_FLOOR
            } else {
                AC_V_FLOOR
            };
            for (p, q) in ra.iter().zip(wb) {
                if skip_nf && !fin(p) {
                    note.lt_nonfinite += 1;
                    continue;
                }
                let (mr, mw) = (mag(p), mag(q));
                if opts.ac_floor && mr < floor && mw < floor {
                    note.ac_floored += 1;
                    continue;
                }
                if mr >= 1e-3 * peak && mr > 0.0 {
                    push(Measure::Gain, (20.0 * (mw / mr).log10()).abs());
                }
                if mr >= 1e-2 * peak && mr > 0.0 {
                    let dp = (q.im.atan2(q.re) - p.im.atan2(p.re)).to_degrees();
                    let dp = (dp + 180.0).rem_euclid(360.0) - 180.0;
                    push(Measure::Phase, dp.abs());
                }
            }
        }
        (ColRef::Real(ra), ColRef::Real(wb)) if kind == fs_out::AnalysisKind::Noise => {
            let peak = ra
                .iter()
                .filter(|v| !skip_nf || v.is_finite())
                .map(|v| v.abs())
                .fold(0.0, fmax);
            for (p, q) in ra.iter().zip(wb) {
                if skip_nf && !p.is_finite() {
                    note.lt_nonfinite += 1;
                    continue;
                }
                if p.abs() >= 1e-3 * peak && p.abs() > 0.0 {
                    push(Measure::Noise, (20.0 * (q.abs() / p.abs()).log10()).abs());
                }
            }
        }
        (ColRef::Real(ra), ColRef::Real(wb)) => {
            let floor = if is_current(lname) { 1e-8 } else { 1e-5 };
            for (p, q) in ra.iter().zip(wb) {
                if skip_nf && !p.is_finite() {
                    note.lt_nonfinite += 1;
                    continue;
                }
                push(Measure::Op, (q - p).abs() / (1e-3 * p.abs() + floor));
            }
        }
        _ => return Err(()),
    }
    Ok(())
}

fn sweep_error_impl(
    r: &[u8],
    w: &[u8],
    only: Option<&[String]>,
    tail_ok: bool,
    opts: &SweepOpts,
) -> Result<(DeckErr, usize, usize, SweepNote), String> {
    let mut note = SweepNote::default();
    use fs_out::AnalysisKind;
    let (mut ref_only, mut run_only) = (0usize, 0usize);
    let rf = fs_out::raw::read_raw(r).map_err(|e| format!("reference raw: {e}"))?;
    let wf = fs_out::raw::read_raw(w).map_err(|e| format!("run raw: {e}"))?;
    let rp: Vec<_> = rf
        .plots
        .iter()
        .filter(|p| p.kind != AnalysisKind::Tran)
        .collect();
    let wp: Vec<_> = wf
        .plots
        .iter()
        .filter(|p| p.kind != AnalysisKind::Tran)
        .collect();
    if rp.len() != wp.len() {
        return Err(format!("plots: reference {} run {}", rp.len(), wp.len()));
    }
    let mut d = DeckErr {
        cover: 1.0,
        e: f64::INFINITY,
        ..DeckErr::default()
    };
    let mut vals: Vec<(Measure, Vec<(f64, usize)>)> =
        MEASURES.iter().map(|&m| (m, vec![])).collect();
    let mut push = |m: Measure, e: f64, i: usize| {
        if let Some(slot) = vals.iter_mut().find(|(k, _)| *k == m) {
            slot.1.push((sweep_value(m, e), i));
        }
    };
    for (a, b) in rp.iter().zip(&wp) {
        if a.kind != b.kind {
            return Err(format!("plot kinds differ: {:?} vs {:?}", a.kind, b.kind));
        }
        let (xa, xb) = (a.x(), b.x());
        if tail_ok {
            ref_only += xa.len().saturating_sub(xb.len());
            run_only += xb.len().saturating_sub(xa.len());
        }
        if (xa.len() != xb.len() && !tail_ok)
            || xa
                .iter()
                .zip(xb)
                .any(|(p, q)| (p - q).abs() > 1e-9 * fmax(p.abs(), q.abs()))
        {
            return Err("sweep axes differ".into());
        }
        for (i, name) in a.names.iter().enumerate() {
            if a.axis == Some(i) {
                continue;
            }
            let lname = name.to_lowercase();
            if only.is_some_and(|o| !o.contains(&lname)) || !opts.selects(&lname) {
                continue;
            }
            let Some(cb) = b.column(&lname) else {
                continue;
            };
            d.signals += 1;
            sweep_signal(
                a.kind,
                ColRef::of(&a.cols[i]),
                ColRef::of(cb),
                &lname,
                opts,
                &mut note,
                &mut |m, e| push(m, e, i),
            )
            .map_err(|()| format!("signal {i}: real vs complex"))?;
        }
    }
    let e = aggregate(&mut d, vals, &SWEEP_MEASURES, 1.0);
    if d.signals > 0 {
        d.e = e;
    }
    Ok((d, ref_only, run_only, note))
}

#[cfg(test)]
mod tests;

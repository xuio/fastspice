//! The `stats` analysis: statistics over the runs of a `.step` / Monte Carlo sweep, of `.meas`
//! results (read by the caller from the run's `.log`) and of scalar trace metrics (computed here
//! from a [`RunSet`], [`trace_quantity`]). No netlist command: every setting is an option.
//!
//! Per quantity, over its valid runs (a FAILed / missing value and a NaN / inf are counted and
//! reported, never used and never dropped silently):
//!
//! * mean (run-order sum / n), sigma: the SAMPLE standard deviation sqrt(sum (x - mean)^2 /
//!   (n - 1)) (null with fewer than 2 valid runs), min / max with their runs;
//! * percentiles by linear interpolation between closest ranks (R-7, numpy's default "linear",
//!   Excel PERCENTILE.INC): sorted x_0..x_(n-1), h = (n - 1) p / 100, x_floor(h) + (h -
//!   floor(h)) (x_(floor(h)+1) - x_floor(h)); ties are ordinary equal entries of the sorted list;
//! * a histogram of equal-width bins over [min, max] (default ceil(sqrt(n)) bins, at most 50):
//!   edges e_k = min + (max - min) k / N, bin k = [e_k, e_(k+1)), the last bin closed; a value
//!   goes to the bin of the largest edge e_k <= x, so counts agree with the reported edges;
//! * with limits [lo, hi] (either may be open): pass = valid and lo <= x <= hi; `yield` = pass /
//!   runs (a failed or non-finite run counts as a fail), `yield_valid` = pass / valid; Cpu = (hi -
//!   mean) / (3 sigma), Cpl = (mean - lo) / (3 sigma), Cpk = the smaller of the defined ones, Cp
//!   = (hi - lo) / (6 sigma) with both limits; the worst-case run is the valid run with the
//!   smallest margin min(x - lo, hi - x) (negative: outside; the first such run on a tie);
//! * per `.step` parameter p (parsed from the run labels `a=1 b=2`), the finite-difference
//!   sensitivity: runs that share every other parameter value form a line, sorted by p; each
//!   pair of neighbours with distinct p gives the slope (Q_b - Q_a) / (p_b - p_a) and the
//!   normalised slope (dQ / Q_m) / (dp / p_m) at the midpoints p_m, Q_m (only where p_m and
//!   Q_m are nonzero); reported: the count, mean, min and max of each, and the pairs skipped
//!   because a neighbour has no valid value.

use crate::cycles::{self, clip_window, value_at};
use crate::input::{Run, RunSet, check_axis};
use crate::json::{self, Obj};
use std::collections::BTreeMap;
use std::fmt::Write as _;

/// One run's value of a quantity.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    /// A number; a NaN / inf is counted as `non_finite` and never used.
    Num(f64),
    /// No value (the measurement FAILed, its row is missing, the trace metric could not be
    /// computed), with the reason.
    Failed(String),
}

/// Where a quantity comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// A `.meas` result from the `.log`.
    Meas,
    /// A scalar metric of a trace of the raw ([`trace_quantity`]).
    Trace,
}

impl Origin {
    fn name(self) -> &'static str {
        match self {
            Origin::Meas => "meas",
            Origin::Trace => "trace",
        }
    }
}

/// One quantity over the runs: `values[i]` belongs to `StatsInput::runs[i]`.
#[derive(Debug, Clone, PartialEq)]
pub struct Quantity {
    pub name: String,
    /// SI unit when known (`V`, `A`, `dB`, `deg`), else empty.
    pub unit: String,
    pub origin: Origin,
    pub values: Vec<Value>,
    /// Run indices whose value is an exact 0 read from a stepped `.log` table, where a FAILed
    /// step is tabulated as 0 too (LTspice convention): kept as values, counted and reported.
    pub zero_suspect: Vec<usize>,
}

/// One run of the sweep.
#[derive(Debug, Clone, PartialEq)]
pub struct StatsRun {
    /// 1-based run index.
    pub step: usize,
    /// The `.step` label (`r=1000 c=1e-07`), when known.
    pub label: Option<String>,
}

/// The input of the analysis, built by the caller (fs-cli from the `.log` and the `.raw`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct StatsInput {
    pub source: String,
    pub runs: Vec<StatsRun>,
    pub quantities: Vec<Quantity>,
}

/// User limits of one quantity (at least one side).
#[derive(Debug, Clone, PartialEq)]
pub struct Limit {
    pub name: String,
    pub lo: Option<f64>,
    pub hi: Option<f64>,
}

/// The scalar trace metrics ([`trace_quantity`]): max, min, peak-to-peak, time average, RMS
/// (exact for the piecewise-linear waveform, as `settle`), the value at the window end.
pub const TRACE_METRICS: [&str; 6] = ["max", "min", "pp", "mean", "rms", "final"];

/// Default percentiles (percent).
pub const DEFAULT_PERCENTILES: [f64; 7] = [1.0, 5.0, 25.0, 50.0, 75.0, 95.0, 99.0];

/// Most bins of the default histogram.
pub const MAX_DEFAULT_BINS: usize = 50;

/// Options of the `stats` analysis. The input selection (`meas`, `signals`, `metrics`, `from`,
/// `to`, `zero_failed`, `complex`) is applied by the caller and echoed in the JSON.
#[derive(Debug, Clone, PartialEq)]
pub struct StatsOptions {
    /// `.meas` names asked for (empty: every measurement of the log).
    pub meas: Vec<String>,
    pub signals: Vec<String>,
    /// Indices into [`TRACE_METRICS`].
    pub metrics: Vec<usize>,
    pub from: Option<f64>,
    pub to: Option<f64>,
    /// Exact zeros of a stepped `.log` table count as failed.
    pub zero_failed: bool,
    /// Part of a complex (AC) `.meas` result: `db` or `phase` (as the log prints them).
    pub complex: String,
    /// Percentiles in percent, each in [0, 100].
    pub percentiles: Vec<f64>,
    /// Histogram bins (None: ceil(sqrt(valid)), at most [`MAX_DEFAULT_BINS`]).
    pub bins: Option<usize>,
    pub limits: Vec<Limit>,
    /// Per-parameter sensitivity of `.step` sweeps.
    pub sens: bool,
}

impl Default for StatsOptions {
    fn default() -> Self {
        StatsOptions {
            meas: vec![],
            signals: vec![],
            metrics: vec![],
            from: None,
            to: None,
            zero_failed: false,
            complex: "db".into(),
            percentiles: DEFAULT_PERCENTILES.to_vec(),
            bins: None,
            limits: vec![],
            sens: true,
        }
    }
}

impl StatsOptions {
    /// Checks the option values (the CLI reports a failure as a usage error).
    pub fn validate(&self) -> Result<(), String> {
        if !self.signals.is_empty() && self.metrics.is_empty() {
            return Err(format!(
                "--signal needs --metric (one or more of {})",
                TRACE_METRICS.join(", ")
            ));
        }
        if self.signals.is_empty() && !self.metrics.is_empty() {
            return Err("--metric needs --signal (the traces to measure)".into());
        }
        if let Some(p) = self
            .percentiles
            .iter()
            .find(|p| !(p.is_finite() && **p >= 0.0 && **p <= 100.0))
        {
            return Err(format!("--percentiles {p}: need values in [0, 100]"));
        }
        if let Some(b) = self.bins {
            if !(1..=1000).contains(&b) {
                return Err(format!("--bins {b}: need 1 to 1000"));
            }
        }
        if let (Some(f), Some(t)) = (self.from, self.to) {
            if t <= f {
                return Err(format!("--to {t:e} is not after --from {f:e}"));
            }
        }
        if !matches!(self.complex.as_str(), "db" | "phase") {
            return Err(format!("--complex {}: need db or phase", self.complex));
        }
        for (i, l) in self.limits.iter().enumerate() {
            if l.lo.is_none() && l.hi.is_none() {
                return Err(format!(
                    "--limit {}: give a low and / or a high limit",
                    l.name
                ));
            }
            if [l.lo, l.hi].iter().flatten().any(|v| !v.is_finite()) {
                return Err(format!("--limit {}: limits must be finite", l.name));
            }
            if let (Some(lo), Some(hi)) = (l.lo, l.hi) {
                if hi < lo {
                    return Err(format!("--limit {}: high {hi:e} < low {lo:e}", l.name));
                }
            }
            if self.limits[..i]
                .iter()
                .any(|m| m.name.eq_ignore_ascii_case(&l.name))
            {
                return Err(format!("--limit {}: given twice", l.name));
            }
        }
        Ok(())
    }
}

/// The values of trace metric `metric` (index into [`TRACE_METRICS`]) of signal `signal` over
/// [from, to] (clipped to each run's record), one per run of `set`. A run without the trace, with
/// a bad time axis or an empty window gives a failed value; a NaN / inf sample in the window
/// gives NaN (counted as non-finite).
pub fn trace_quantity(
    set: &RunSet,
    signal: &str,
    metric: usize,
    from: Option<f64>,
    to: Option<f64>,
) -> Quantity {
    let mut unit = String::new();
    let mut name = format!("{}({signal})", TRACE_METRICS[metric]);
    let values = set
        .runs
        .iter()
        .map(|r| {
            if let Some(s) = r.signal(signal) {
                unit.clone_from(&s.unit);
                name = format!("{}({})", TRACE_METRICS[metric], s.name);
            }
            trace_value(r, signal, metric, from, to)
        })
        .collect();
    Quantity {
        name,
        unit,
        origin: Origin::Trace,
        values,
        zero_suspect: vec![],
    }
}

fn trace_value(r: &Run, signal: &str, metric: usize, from: Option<f64>, to: Option<f64>) -> Value {
    let Some(s) = r.signal(signal) else {
        return Value::Failed(format!("no trace {signal}"));
    };
    if let Err(e) = check_axis(&r.x) {
        return Value::Failed(e);
    }
    if s.y.len() != r.x.len() {
        return Value::Failed(format!(
            "{} values for {} time points",
            s.y.len(),
            r.x.len()
        ));
    }
    let (a, b) = match clip_window(&r.x, from, to) {
        Ok(w) => w,
        Err(e) => return Value::Failed(e),
    };
    // the samples that enter the window (with the neighbours the end points interpolate)
    let i0 = r.x.partition_point(|&v| v < a).saturating_sub(1);
    let i1 = (r.x.partition_point(|&v| v <= b) + 1).min(r.x.len());
    if s.y[i0..i1].iter().any(|v| !v.is_finite()) {
        return Value::Num(f64::NAN);
    }
    let m = cycles::metrics(&r.x, &s.y, a, b);
    Value::Num(match metric {
        0 => m.max,
        1 => m.min,
        2 => m.max - m.min,
        3 => m.mean,
        4 => m.rms,
        _ => value_at(&r.x, &s.y, b),
    })
}

/// The `name=value` pairs of a `.step` label (`r=1000 c=1e-07`), when every word is one.
pub fn step_params(label: &str) -> Option<Vec<(String, f64)>> {
    let v: Option<Vec<(String, f64)>> = label
        .split_whitespace()
        .map(|w| {
            let (n, x) = w.split_once('=')?;
            let x = x.parse::<f64>().ok().filter(|x| x.is_finite())?;
            (!n.is_empty()).then(|| (n.to_ascii_lowercase(), x))
        })
        .collect();
    v.filter(|v| !v.is_empty())
}

/// A value with its run (index into the input runs).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct At {
    pub value: f64,
    pub run: usize,
}

/// Limit verdicts of one quantity.
#[derive(Debug, Clone, PartialEq)]
pub struct LimitStats {
    pub lo: Option<f64>,
    pub hi: Option<f64>,
    pub pass: usize,
    pub fail_lo: usize,
    pub fail_hi: usize,
    /// Pass / runs (failed and non-finite runs count as fails).
    pub yield_all: f64,
    /// Pass / valid runs (None without a valid run).
    pub yield_valid: Option<f64>,
    pub cp: Option<f64>,
    pub cpk: Option<f64>,
    pub cpu: Option<f64>,
    pub cpl: Option<f64>,
    /// The valid run with the smallest margin, and that margin.
    pub worst: Option<(At, f64)>,
}

/// Finite-difference sensitivity of a quantity to one `.step` parameter.
#[derive(Debug, Clone, PartialEq)]
pub struct Sens {
    pub param: String,
    /// Neighbour pairs with a slope.
    pub segments: usize,
    /// Neighbour pairs skipped (a run without a valid value).
    pub skipped: usize,
    pub slope_mean: Option<f64>,
    pub slope_min: Option<f64>,
    pub slope_max: Option<f64>,
    /// Pairs with a normalised slope (nonzero midpoints).
    pub rel_segments: usize,
    pub rel_mean: Option<f64>,
    pub rel_min: Option<f64>,
    pub rel_max: Option<f64>,
}

/// The histogram: `edges.len() == counts.len() + 1`.
#[derive(Debug, Clone, PartialEq)]
pub struct Histogram {
    pub edges: Vec<f64>,
    pub counts: Vec<usize>,
}

/// The statistics of one quantity.
#[derive(Debug, Clone, PartialEq)]
pub struct QuantityStats {
    pub name: String,
    pub unit: String,
    pub origin: Origin,
    pub runs: usize,
    pub valid: usize,
    pub failed: usize,
    pub non_finite: usize,
    pub zero_suspect: usize,
    /// (run index, reason) of every run without a valid value, in run order.
    pub failed_runs: Vec<(usize, String)>,
    /// The valid value of every run (None: failed or not finite).
    pub values: Vec<Option<f64>>,
    pub mean: Option<f64>,
    pub sigma: Option<f64>,
    pub min: Option<At>,
    pub max: Option<At>,
    /// (percent, value).
    pub percentiles: Vec<(f64, Option<f64>)>,
    pub histogram: Option<Histogram>,
    pub limits: Option<LimitStats>,
    pub sens: Vec<Sens>,
    pub notices: Vec<String>,
}

/// The report of the `stats` analysis.
#[derive(Debug, Clone, PartialEq)]
pub struct StatsReport {
    pub source: String,
    pub options: StatsOptions,
    pub runs: Vec<StatsRun>,
    /// The parsed `.step` parameters per run (None: unlabelled or not `name=value` words).
    pub params: Vec<Option<Vec<(String, f64)>>>,
    pub quantities: Vec<QuantityStats>,
    /// Report-level notices (e.g. no sensitivity because the labels are missing).
    pub notices: Vec<String>,
}

/// The percentile `p` (percent) of the sorted, non-empty `v` (R-7, see the module docs).
pub fn percentile(v: &[f64], p: f64) -> f64 {
    let n = v.len();
    let h = (n - 1) as f64 * p / 100.0;
    let i = h.floor() as usize;
    if i + 1 >= n {
        return v[n - 1];
    }
    let f = h - i as f64;
    v[i] + f * (v[i + 1] - v[i])
}

/// The default bin count: ceil(sqrt(n)), between 1 and [`MAX_DEFAULT_BINS`].
pub fn default_bins(n: usize) -> usize {
    let mut k = 1;
    while k * k < n && k < MAX_DEFAULT_BINS {
        k += 1;
    }
    k
}

/// Equal-width histogram of the non-empty `v` with `bins` bins over [min, max].
pub fn histogram(v: &[f64], bins: usize, min: f64, max: f64) -> Histogram {
    let span = max - min;
    let mut edges: Vec<f64> = (0..=bins)
        .map(|k| min + span * k as f64 / bins as f64)
        .collect();
    edges[bins] = max;
    let mut counts = vec![0; bins];
    for &x in v {
        // the largest edge e_k <= x among e_0..e_(bins-1)
        let k = edges[1..bins].partition_point(|&e| e <= x);
        counts[k] += 1;
    }
    Histogram { edges, counts }
}

/// A result that can be judged: not NaN or infinite, nor the +-1e308 that `.meas` writes for a
/// division by zero or an overflow on a waveform, as LTspice does.
pub fn usable(v: f64) -> bool {
    v.abs() < 1e300
}

fn mean_min_max(v: &[f64]) -> (f64, f64, f64) {
    let (mut s, mut mn, mut mx) = (0.0, v[0], v[0]);
    for &x in v {
        s += x;
        if x < mn {
            mn = x;
        }
        if x > mx {
            mx = x;
        }
    }
    if rounding(mn, mx) {
        // equal values have this mean, not the rounded sum over n
        s = v.iter().fold(0.0, |s, x| s + (x - mn));
        return (mn + s / v.len() as f64, mn, mx);
    }
    (s / v.len() as f64, mn, mx)
}

/// Values from `mn` to `mx` differ by no more than rounding: their spread says nothing.
fn rounding(mn: f64, mx: f64) -> bool {
    let (a, b) = (mn.abs(), mx.abs());
    mx - mn <= 1e-12 * if a > b { a } else { b }
}

fn stats_of(
    o: &StatsOptions,
    q: &Quantity,
    runs: &[StatsRun],
    params: &ParamTable,
) -> QuantityStats {
    let mut st = QuantityStats {
        name: q.name.clone(),
        unit: q.unit.clone(),
        origin: q.origin,
        runs: q.values.len(),
        valid: 0,
        failed: 0,
        non_finite: 0,
        zero_suspect: q.zero_suspect.len(),
        failed_runs: vec![],
        values: vec![],
        mean: None,
        sigma: None,
        min: None,
        max: None,
        percentiles: vec![],
        histogram: None,
        limits: None,
        sens: vec![],
        notices: vec![],
    };
    // valid[i]: the value of run i when it is usable
    let valid: Vec<Option<f64>> = q
        .values
        .iter()
        .enumerate()
        .map(|(i, v)| match v {
            Value::Num(x) if usable(*x) => Some(*x),
            Value::Num(x) => {
                st.non_finite += 1;
                st.failed_runs.push((i, format!("not finite ({x})")));
                None
            }
            Value::Failed(why) => {
                st.failed += 1;
                st.failed_runs.push((i, why.clone()));
                None
            }
        })
        .collect();
    let xs: Vec<f64> = valid.iter().flatten().copied().collect();
    st.valid = xs.len();
    st.values.clone_from(&valid);
    let run_name = |i: usize| match &runs[i].label {
        Some(l) => format!("run {} ({l})", runs[i].step),
        None => format!("run {}", runs[i].step),
    };
    let bad = st.failed + st.non_finite;
    if bad > 0 {
        let list: Vec<String> = st
            .failed_runs
            .iter()
            .take(5)
            .map(|(i, why)| format!("{}: {why}", run_name(*i)))
            .collect();
        let more = if bad > 5 {
            format!(", and {} more", bad - 5)
        } else {
            String::new()
        };
        st.notices.push(format!(
            "{} of {} runs have no valid value ({} failed, {} not finite): {}{more}; the \
             statistics use the {} valid runs",
            bad,
            st.runs,
            st.failed,
            st.non_finite,
            list.join("; "),
            st.valid
        ));
    }
    if !q.zero_suspect.is_empty() {
        let l: Vec<String> = q
            .zero_suspect
            .iter()
            .map(|&i| runs[i].step.to_string())
            .collect();
        st.notices.push(format!(
            "run(s) {} are exactly 0 in a stepped .log table, where a FAILed step is \
             tabulated as 0 too: counted as values (--zero-failed counts them as failed)",
            l.join(", ")
        ));
    }
    if xs.is_empty() {
        st.notices.push("no valid run: no statistics".to_string());
        st.percentiles = o.percentiles.iter().map(|&p| (p, None)).collect();
        if let Some(l) = limit_for(o, &q.name) {
            st.limits = Some(LimitStats {
                lo: l.lo,
                hi: l.hi,
                pass: 0,
                fail_lo: 0,
                fail_hi: 0,
                yield_all: 0.0,
                yield_valid: None,
                cp: None,
                cpk: None,
                cpu: None,
                cpl: None,
                worst: None,
            });
        }
        return st;
    }
    let (mean, mn, mx) = mean_min_max(&xs);
    st.mean = Some(mean);
    let first = |want: f64| {
        let run = valid.iter().position(|v| *v == Some(want)).unwrap_or(0);
        At { value: want, run }
    };
    st.min = Some(first(mn));
    st.max = Some(first(mx));
    if xs.len() >= 2 {
        let ss: f64 = xs.iter().map(|x| (x - mean) * (x - mean)).sum();
        st.sigma = Some((ss / (xs.len() - 1) as f64).sqrt());
    } else {
        st.notices
            .push("1 valid run: no sigma (needs 2)".to_string());
    }
    let mut sorted = xs.clone();
    sorted.sort_by(f64::total_cmp);
    st.percentiles = o
        .percentiles
        .iter()
        .map(|&p| (p, Some(percentile(&sorted, p))))
        .collect();
    let bins = if mx > mn {
        o.bins.unwrap_or_else(|| default_bins(xs.len()))
    } else {
        1
    };
    st.histogram = Some(histogram(&xs, bins, mn, mx));
    if let Some(l) = limit_for(o, &q.name) {
        st.limits = Some(limit_stats(
            l,
            &valid,
            st.runs,
            mean,
            // a capability index against rounding would be a huge number without a meaning
            st.sigma.map(|s| if rounding(mn, mx) { 0.0 } else { s }),
            &mut st.notices,
        ));
    }
    if o.sens {
        st.sens = sensitivity(&valid, params);
    }
    st
}

fn limit_for<'a>(o: &'a StatsOptions, name: &str) -> Option<&'a Limit> {
    o.limits.iter().find(|l| l.name.eq_ignore_ascii_case(name))
}

fn limit_stats(
    l: &Limit,
    valid: &[Option<f64>],
    runs: usize,
    mean: f64,
    sigma: Option<f64>,
    notices: &mut Vec<String>,
) -> LimitStats {
    let (mut pass, mut fail_lo, mut fail_hi) = (0, 0, 0);
    let mut worst: Option<(At, f64)> = None;
    let mut n_valid = 0;
    for (run, v) in valid.iter().enumerate() {
        let Some(x) = *v else { continue };
        n_valid += 1;
        let below = l.lo.is_some_and(|lo| x < lo);
        let above = l.hi.is_some_and(|hi| x > hi);
        if below {
            fail_lo += 1;
        } else if above {
            fail_hi += 1;
        } else {
            pass += 1;
        }
        let m_lo = l.lo.map(|lo| x - lo);
        let m_hi = l.hi.map(|hi| hi - x);
        let margin = match (m_lo, m_hi) {
            (Some(a), Some(b)) => {
                if a < b {
                    a
                } else {
                    b
                }
            }
            (Some(a), None) => a,
            (None, Some(b)) => b,
            (None, None) => continue,
        };
        if worst.is_none_or(|(_, w)| margin < w) {
            worst = Some((At { value: x, run }, margin));
        }
    }
    let usable_sigma = sigma.filter(|s| *s > 0.0);
    if sigma == Some(0.0) {
        notices.push("sigma is 0 (all valid runs equal within rounding): no Cp / Cpk".into());
    } else if sigma.is_none() {
        notices.push("no sigma: no Cp / Cpk".into());
    }
    let cpu =
        l.hi.zip(usable_sigma)
            .map(|(hi, s)| (hi - mean) / (3.0 * s));
    let cpl =
        l.lo.zip(usable_sigma)
            .map(|(lo, s)| (mean - lo) / (3.0 * s));
    let cpk = match (cpu, cpl) {
        (Some(a), Some(b)) => Some(if a < b { a } else { b }),
        (a, b) => a.or(b),
    };
    let cp = match (l.lo, l.hi, usable_sigma) {
        (Some(lo), Some(hi), Some(s)) => Some((hi - lo) / (6.0 * s)),
        _ => None,
    };
    let bad = runs - n_valid;
    if bad > 0 {
        notices.push(format!(
            "yield counts the {bad} run(s) without a valid value as fails"
        ));
    }
    LimitStats {
        lo: l.lo,
        hi: l.hi,
        pass,
        fail_lo,
        fail_hi,
        yield_all: pass as f64 / runs as f64,
        yield_valid: (n_valid > 0).then(|| pass as f64 / n_valid as f64),
        cp,
        cpk,
        cpu,
        cpl,
        worst,
    }
}

/// The parsed step parameters of the selected runs, when every run has the same names.
struct ParamTable {
    names: Vec<String>,
    /// `values[run][param]`.
    values: Vec<Vec<f64>>,
}

fn param_table(params: &[Option<Vec<(String, f64)>>]) -> Result<ParamTable, String> {
    let Some(Some(first)) = params.first() else {
        return Err("no .step labels (an unstepped run, or the .log is missing)".into());
    };
    let names: Vec<String> = first.iter().map(|p| p.0.clone()).collect();
    let mut values = vec![];
    for (i, p) in params.iter().enumerate() {
        match p {
            Some(p) if p.iter().map(|q| &q.0).eq(names.iter()) => {
                values.push(p.iter().map(|q| q.1).collect());
            }
            _ => {
                return Err(format!(
                    "run {} has no label naming the step parameters {}",
                    i + 1,
                    names.join(", ")
                ));
            }
        }
    }
    Ok(ParamTable { names, values })
}

fn mean_min_max_opt(v: &[f64]) -> (Option<f64>, Option<f64>, Option<f64>) {
    if v.is_empty() {
        (None, None, None)
    } else {
        let (a, b, c) = mean_min_max(v);
        (Some(a), Some(b), Some(c))
    }
}

fn sensitivity(valid: &[Option<f64>], t: &ParamTable) -> Vec<Sens> {
    let mut out = vec![];
    for (pi, name) in t.names.iter().enumerate() {
        // lines: runs sharing every other parameter value (bit-exact), in a fixed order
        let mut lines: BTreeMap<Vec<u64>, Vec<usize>> = BTreeMap::new();
        for (run, vals) in t.values.iter().enumerate() {
            let key: Vec<u64> = vals
                .iter()
                .enumerate()
                .filter(|(j, _)| *j != pi)
                .map(|(_, v)| v.to_bits())
                .collect();
            lines.entry(key).or_default().push(run);
        }
        let (mut slopes, mut rels, mut skipped) = (vec![], vec![], 0);
        let mut distinct = false;
        for runs in lines.values_mut() {
            runs.sort_by(|&a, &b| t.values[a][pi].total_cmp(&t.values[b][pi]).then(a.cmp(&b)));
            for w in runs.windows(2) {
                let (pa, pb) = (t.values[w[0]][pi], t.values[w[1]][pi]);
                if pb == pa {
                    continue;
                }
                distinct = true;
                let (Some(qa), Some(qb)) = (valid[w[0]], valid[w[1]]) else {
                    skipped += 1;
                    continue;
                };
                let slope = (qb - qa) / (pb - pa);
                slopes.push(slope);
                let (pm, qm) = (0.5 * (pa + pb), 0.5 * (qa + qb));
                if pm != 0.0 && qm != 0.0 {
                    rels.push(slope * pm / qm);
                }
            }
        }
        if !distinct {
            continue; // the parameter does not vary over the selected runs
        }
        let (slope_mean, slope_min, slope_max) = mean_min_max_opt(&slopes);
        let (rel_mean, rel_min, rel_max) = mean_min_max_opt(&rels);
        out.push(Sens {
            param: name.clone(),
            segments: slopes.len(),
            skipped,
            slope_mean,
            slope_min,
            slope_max,
            rel_segments: rels.len(),
            rel_mean,
            rel_min,
            rel_max,
        });
    }
    out
}

/// Runs the analysis. `Err` is an input error (a limit names no quantity, the quantities do not
/// match the runs).
pub fn analyze(inp: &StatsInput, o: &StatsOptions) -> Result<StatsReport, String> {
    for q in &inp.quantities {
        if q.values.len() != inp.runs.len() {
            return Err(format!(
                "{}: {} values for {} runs",
                q.name,
                q.values.len(),
                inp.runs.len()
            ));
        }
    }
    for l in &o.limits {
        if !inp
            .quantities
            .iter()
            .any(|q| q.name.eq_ignore_ascii_case(&l.name))
        {
            let names: Vec<&str> = inp.quantities.iter().map(|q| q.name.as_str()).collect();
            return Err(format!(
                "--limit {}: no such quantity (quantities: {})",
                l.name,
                names.join(" ")
            ));
        }
    }
    let params: Vec<Option<Vec<(String, f64)>>> = inp
        .runs
        .iter()
        .map(|r| r.label.as_deref().and_then(step_params))
        .collect();
    let mut notices = vec![];
    let table = if o.sens && inp.runs.len() > 1 {
        match param_table(&params) {
            Ok(t) => Some(t),
            Err(e) => {
                notices.push(format!("no sensitivity: {e}"));
                None
            }
        }
    } else {
        None
    };
    let empty = ParamTable {
        names: vec![],
        values: vec![],
    };
    let quantities = inp
        .quantities
        .iter()
        .map(|q| stats_of(o, q, &inp.runs, table.as_ref().unwrap_or(&empty)))
        .collect();
    Ok(StatsReport {
        source: inp.source.clone(),
        options: o.clone(),
        runs: inp.runs.clone(),
        params,
        quantities,
        notices,
    })
}

fn at_json(a: &Option<At>, runs: &[StatsRun]) -> String {
    match a {
        None => "null".into(),
        Some(a) => Obj::new()
            .num("value", a.value)
            .int("step", runs[a.run].step)
            .opt_str("label", runs[a.run].label.as_deref())
            .finish(),
    }
}

fn run_text(runs: &[StatsRun], i: usize) -> String {
    match &runs[i].label {
        Some(l) => format!("run {} ({l})", runs[i].step),
        None => format!("run {}", runs[i].step),
    }
}

/// `p` as a short label: `p5`, `p50`, `p99.9`.
fn pname(p: f64) -> String {
    format!("p{p}")
}

impl StatsReport {
    /// Every quantity has a valid value in every run.
    pub fn all_valid(&self) -> bool {
        self.quantities.iter().all(|q| q.valid == q.runs)
    }

    /// Every limited quantity passes in every run (None: no limits given).
    pub fn all_pass(&self) -> Option<bool> {
        let l: Vec<&LimitStats> = self
            .quantities
            .iter()
            .filter_map(|q| q.limits.as_ref())
            .collect();
        (!l.is_empty()).then(|| l.iter().all(|l| l.yield_all == 1.0))
    }

    /// A negative result for `--fail`: a run without a valid value, or a run outside its limits.
    pub fn negative(&self) -> bool {
        !self.all_valid() || self.all_pass() == Some(false) || self.quantities.is_empty()
    }

    /// Every notice, prefixed with its quantity.
    pub fn notices(&self) -> Vec<String> {
        let mut v = self.notices.clone();
        for q in &self.quantities {
            for n in &q.notices {
                v.push(format!("{}: {n}", q.name));
            }
        }
        v
    }

    /// The JSON document (`fastspice-analysis-1`, kind `stats`).
    pub fn json(&self) -> String {
        let o = &self.options;
        let strs = |v: &[String]| json::arr(v.iter().map(|s| json::str(s)));
        let limits = json::arr(o.limits.iter().map(|l| {
            Obj::new()
                .str("name", &l.name)
                .opt("lo", l.lo)
                .opt("hi", l.hi)
                .finish()
        }));
        let options = Obj::new()
            .raw("meas", strs(&o.meas))
            .raw("signals", strs(&o.signals))
            .raw(
                "metrics",
                json::arr(o.metrics.iter().map(|&i| json::str(TRACE_METRICS[i]))),
            )
            .opt("from", o.from)
            .opt("to", o.to)
            .bool("zero_failed", o.zero_failed)
            .str("complex", &o.complex)
            .raw(
                "percentiles",
                json::arr(o.percentiles.iter().map(|&p| json::num(p))),
            )
            .str("percentile_rule", "linear_closest_ranks_r7")
            .str("sigma_rule", "sample_n_minus_1")
            .raw("bins", o.bins.map_or("null".into(), |b| b.to_string()))
            .str("bins_rule", "ceil_sqrt_valid_max_50")
            .raw("limits", limits)
            .bool("sens", o.sens)
            .finish();
        let runs: Vec<String> = self
            .runs
            .iter()
            .enumerate()
            .map(|(i, r)| {
                let mut values = Obj::new();
                let mut errs = vec![];
                for q in &self.quantities {
                    if let Some((_, why)) = q.failed_runs.iter().find(|f| f.0 == i) {
                        errs.push(format!("{}: {why}", q.name));
                    }
                    values = values.raw(&q.name, json::opt(q.values[i]));
                }
                let params = match &self.params[i] {
                    None => "null".into(),
                    Some(p) => p.iter().fold(Obj::new(), |o, (n, v)| o.num(n, *v)).finish(),
                };
                Obj::new()
                    .int("step", r.step)
                    .opt_str("label", r.label.as_deref())
                    .str("status", if errs.is_empty() { "ok" } else { "failed" })
                    .opt_str(
                        "error",
                        (!errs.is_empty()).then(|| errs.join("; ")).as_deref(),
                    )
                    .raw("params", params)
                    .raw("values", values.finish())
                    .raw("notices", "[]".into())
                    .finish()
            })
            .collect();
        let qs = self.quantities.iter().map(|q| self.quantity_json(q));
        let summary = Obj::new()
            .int("runs", self.runs.len())
            .int("quantities", self.quantities.len())
            .int(
                "invalid_values",
                self.quantities.iter().map(|q| q.runs - q.valid).sum(),
            )
            .bool("all_valid", self.all_valid())
            .raw(
                "all_pass",
                self.all_pass().map_or("null".into(), |b| b.to_string()),
            )
            .finish();
        Obj::new()
            .str("format", crate::FORMAT)
            .str("kind", "stats")
            .str("source", &self.source)
            .raw("options", options)
            .raw("runs", json::arr(runs))
            .raw("quantities", json::arr(qs))
            .raw("summary", summary)
            .raw(
                "notices",
                json::arr(self.notices.iter().map(|n| json::str(n))),
            )
            .finish()
    }

    fn quantity_json(&self, q: &QuantityStats) -> String {
        let runs = &self.runs;
        let counts = Obj::new()
            .int("runs", q.runs)
            .int("valid", q.valid)
            .int("failed", q.failed)
            .int("non_finite", q.non_finite)
            .int("zero_suspect", q.zero_suspect)
            .finish();
        let failed_runs = json::arr(q.failed_runs.iter().map(|(i, why)| {
            Obj::new()
                .int("step", runs[*i].step)
                .opt_str("label", runs[*i].label.as_deref())
                .str("reason", why)
                .finish()
        }));
        let pct = json::arr(
            q.percentiles
                .iter()
                .map(|(p, v)| Obj::new().num("p", *p).opt("value", *v).finish()),
        );
        let median = if q.valid > 0 {
            let mut s: Vec<f64> = q.values.iter().flatten().copied().collect();
            s.sort_by(f64::total_cmp);
            Some(percentile(&s, 50.0))
        } else {
            None
        };
        let hist = match &q.histogram {
            None => "null".into(),
            Some(h) => Obj::new()
                .raw("edges", json::arr(h.edges.iter().map(|&e| json::num(e))))
                .raw("counts", json::arr(h.counts.iter().map(|c| c.to_string())))
                .finish(),
        };
        let limits = match &q.limits {
            None => "null".into(),
            Some(l) => {
                let worst = match &l.worst {
                    None => "null".into(),
                    Some((a, m)) => Obj::new()
                        .num("value", a.value)
                        .num("margin", *m)
                        .int("step", runs[a.run].step)
                        .opt_str("label", runs[a.run].label.as_deref())
                        .finish(),
                };
                Obj::new()
                    .opt("lo", l.lo)
                    .opt("hi", l.hi)
                    .int("pass", l.pass)
                    .int("fail_lo", l.fail_lo)
                    .int("fail_hi", l.fail_hi)
                    .int("invalid", q.runs - q.valid)
                    .num("yield", l.yield_all)
                    .opt("yield_valid", l.yield_valid)
                    .opt("cp", l.cp)
                    .opt("cpk", l.cpk)
                    .opt("cpu", l.cpu)
                    .opt("cpl", l.cpl)
                    .raw("worst", worst)
                    .finish()
            }
        };
        let sens = json::arr(q.sens.iter().map(|s| {
            Obj::new()
                .str("param", &s.param)
                .int("segments", s.segments)
                .int("skipped", s.skipped)
                .opt("slope_mean", s.slope_mean)
                .opt("slope_min", s.slope_min)
                .opt("slope_max", s.slope_max)
                .int("rel_segments", s.rel_segments)
                .opt("rel_mean", s.rel_mean)
                .opt("rel_min", s.rel_min)
                .opt("rel_max", s.rel_max)
                .finish()
        }));
        Obj::new()
            .str("name", &q.name)
            .str("unit", &q.unit)
            .str("origin", q.origin.name())
            .raw("counts", counts)
            .raw("failed_runs", failed_runs)
            .opt("mean", q.mean)
            .opt("sigma", q.sigma)
            .raw("min", at_json(&q.min, runs))
            .raw("max", at_json(&q.max, runs))
            .opt("median", median)
            .raw("percentiles", pct)
            .raw("histogram", hist)
            .raw("limits", limits)
            .raw("sensitivity", sens)
            .raw("notices", json::arr(q.notices.iter().map(|n| json::str(n))))
            .finish()
    }

    /// `.meas`-style text lines: per quantity `mean(NAME)=VALUE`, `sigma(NAME)=...`, ...
    pub fn meas_lines(&self) -> String {
        let mut out = String::new();
        let runs = &self.runs;
        for q in &self.quantities {
            let n = &q.name;
            let _ = writeln!(
                out,
                "{n}: {} runs, {} valid, {} failed, {} not finite",
                q.runs, q.valid, q.failed, q.non_finite
            );
            for (i, why) in &q.failed_runs {
                let _ = writeln!(out, "  {n}: FAILED in {}: {why}", run_text(runs, *i));
            }
            let Some(mean) = q.mean else {
                let _ = writeln!(out, "  {n}: no valid run, no statistics");
                continue;
            };
            let _ = writeln!(out, "mean({n})={mean:e}");
            match q.sigma {
                Some(s) => {
                    let _ = writeln!(out, "sigma({n})={s:e}");
                }
                None => {
                    let _ = writeln!(out, "sigma({n}): n/a (1 valid run)");
                }
            }
            for (what, a) in [("min", &q.min), ("max", &q.max)] {
                if let Some(a) = a {
                    let _ = writeln!(
                        out,
                        "{what}({n})={:e} at {}",
                        a.value,
                        run_text(runs, a.run)
                    );
                }
            }
            for (p, v) in &q.percentiles {
                if let Some(v) = v {
                    let _ = writeln!(out, "{}({n})={v:e}", pname(*p));
                }
            }
            if let Some(h) = &q.histogram {
                let bins: Vec<String> = h
                    .counts
                    .iter()
                    .enumerate()
                    .map(|(k, c)| format!("{:e}..{:e}: {c}", h.edges[k], h.edges[k + 1]))
                    .collect();
                let _ = writeln!(out, "histogram({n}): {}", bins.join(" | "));
            }
            if let Some(l) = &q.limits {
                let lo = l.lo.map_or("-inf".into(), |v| format!("{v:e}"));
                let hi = l.hi.map_or("+inf".into(), |v| format!("{v:e}"));
                let _ = writeln!(
                    out,
                    "yield({n})={:e} ({} of {} runs in [{lo}, {hi}]; {} below, {} above, {} without a value)",
                    l.yield_all,
                    l.pass,
                    q.runs,
                    l.fail_lo,
                    l.fail_hi,
                    q.runs - q.valid
                );
                for (what, v) in [("cp", l.cp), ("cpk", l.cpk)] {
                    match v {
                        Some(v) => {
                            let _ = writeln!(out, "{what}({n})={v:e}");
                        }
                        None => {
                            let _ = writeln!(out, "{what}({n}): n/a");
                        }
                    }
                }
                if let Some((a, m)) = &l.worst {
                    let _ = writeln!(
                        out,
                        "worst({n})={:e} at {} (margin {m:e})",
                        a.value,
                        run_text(runs, a.run)
                    );
                }
            }
            for s in &q.sens {
                match s.slope_mean {
                    Some(m) => {
                        let rel = s
                            .rel_mean
                            .map_or(String::new(), |r| format!(", relative {r:e}"));
                        let _ = writeln!(
                            out,
                            "sens({n},{})={m:e} per unit ({} pairs, min {:e}, max {:e}{rel}; {} skipped)",
                            s.param,
                            s.segments,
                            s.slope_min.unwrap_or(f64::NAN),
                            s.slope_max.unwrap_or(f64::NAN),
                            s.skipped
                        );
                    }
                    None => {
                        let _ = writeln!(
                            out,
                            "sens({n},{}): n/a ({} pairs skipped: no valid value)",
                            s.param, s.skipped
                        );
                    }
                }
            }
        }
        out
    }
}

#[cfg(test)]
#[path = "stats_tests.rs"]
mod tests;

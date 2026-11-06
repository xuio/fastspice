//! The `power` analysis: per (voltage, current) pair the average power, RMS values, apparent,
//! reactive and nonactive power, power factor and displacement factor over whole cycles of the
//! settled state; efficiency between an input and an output pair; optionally the IEC 61000-3-2
//! harmonic current verdict of the input pair ([`crate::iec61000_3_2`]).
//!
//! Definitions (over the whole-cycle window [t0, t1] of N cycles, period T = (t1 - t0) / N):
//!
//! * P = mean(v i), Vrms, Irms: exact integrals of the piecewise-linear waveforms (the reading a
//!   raw viewer and `.meas AVG / RMS` use), so |P| <= S holds up to rounding (Cauchy-Schwarz);
//!   PF is clamped to [-1, 1] (a resistor otherwise prints 1.0000000000000095).
//! * S = Vrms Irms.
//! * PF = P / S (true power factor, harmonics included), clamped to [-1, 1].
//! * Harmonics: the DFT of the window (fs-dsp linear resampling to M uniform samples and real
//!   FFT; order h is bin h N), RMS values V_h, I_h and phases.
//! * phi1 = arg V_1 - arg I_1 (positive: current lags, inductive); DPF = cos phi1
//!   (displacement factor); P1 = V1 I1 cos phi1; Q1 = V1 I1 sin phi1 (the fundamental reactive
//!   power, IEEE 1459). No Budeanu Q: the nonactive power N = sqrt(S^2 - P^2) holds all of
//!   S that is not P (reactive plus distortion).
//! * THD_v, THD_i = sqrt(sum_{h=2..40} X_h^2) / X_1 (IEC 61000-3-2 3.11, orders 2..40).
//!   A ratio to the fundamental needs a resolved fundamental: when X_1 <= [`FUNDAMENTAL_FLOOR`]
//!   x Xrms (the trace's whole RMS, DC included) the ratio, phi1 and DPF are null with a
//!   notice instead of a huge number (a DC pair gave THD_i = 6e6 from DFT rounding noise).
//! * Efficiency = P_out / P_in, loss = P_in - P_out. A device pair (v across, i through the
//!   device in the passive sign convention) gives the device's total loss as P; a split into
//!   switching and conduction loss is not attempted (it is not well defined from v and i alone).
//!
//! The sign of P is the user's: P = mean(v i) as given (`-I(V1)` negates a trace, e.g. the
//! current of a source, which LTspice and fastspice count into its + terminal).

use crate::cycles::{Cycles, PeriodOptions, PeriodSource, Window, metrics};
use crate::iec61000_3_2::{self as iec, IecClass, IecInput, IecReport, MAX_ORDER};
use crate::input::{Run, RunSet, Signal, check_axis, first_non_finite};
use crate::json::{self, Obj};
use crate::settle::{self, SettleOptions};
use std::fmt::Write as _;

/// One (voltage, current) pair.
#[derive(Debug, Clone, PartialEq)]
pub struct PairSpec {
    pub name: String,
    /// The voltage: `v_plus - v_minus` (traces).
    pub v_plus: String,
    pub v_minus: Option<String>,
    /// The current trace, negated when `i_negate`.
    pub i: String,
    pub i_negate: bool,
}

/// Splits at commas outside parentheses.
fn split_top(s: &str, sep: char) -> Vec<&str> {
    let mut out = vec![];
    let (mut depth, mut start) = (0i32, 0usize);
    for (k, c) in s.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            c if c == sep && depth == 0 => {
                out.push(&s[start..k]);
                start = k + c.len_utf8();
            }
            _ => {}
        }
    }
    out.push(&s[start..]);
    out
}

impl PairSpec {
    /// `NAME=VEXPR;IEXPR`: VEXPR a trace or `V(a,b)` (= V(a) - V(b); b = 0 is ground), IEXPR a
    /// trace with an optional leading `-`.
    pub fn parse(s: &str) -> Result<PairSpec, String> {
        let s = s.trim();
        let (name, rest) = s
            .split_once('=')
            .ok_or_else(|| format!("pair {s}: need NAME=V;I, e.g. in=V(l,n);-I(V1)"))?;
        let (v, i) = rest
            .split_once(';')
            .ok_or_else(|| format!("pair {s}: need NAME=V;I, e.g. in=V(l,n);-I(V1)"))?;
        let (name, v, i) = (name.trim(), v.trim(), i.trim());
        if name.is_empty() || v.is_empty() || i.is_empty() {
            return Err(format!("pair {s}: empty name, voltage or current"));
        }
        let (v_plus, v_minus) = match v
            .strip_prefix("V(")
            .or_else(|| v.strip_prefix("v("))
            .and_then(|r| r.strip_suffix(')'))
            .map(|inner| split_top(inner, ','))
        {
            Some(parts) if parts.len() == 2 => {
                let (a, b) = (parts[0].trim(), parts[1].trim());
                let minus = if b == "0" || b.eq_ignore_ascii_case("gnd") {
                    None
                } else {
                    Some(format!("V({b})"))
                };
                (format!("V({a})"), minus)
            }
            _ => (v.to_string(), None),
        };
        let (i, i_negate) = match i.strip_prefix('-') {
            Some(r) => (r.trim().to_string(), true),
            None => (i.to_string(), false),
        };
        Ok(PairSpec {
            name: name.into(),
            v_plus,
            v_minus,
            i,
            i_negate,
        })
    }

    /// A comma list of pairs (commas inside parentheses belong to the traces).
    pub fn parse_list(s: &str) -> Result<Vec<PairSpec>, String> {
        split_top(s, ',')
            .into_iter()
            .filter(|p| !p.trim().is_empty())
            .map(PairSpec::parse)
            .collect()
    }

    /// The traces the pair reads.
    pub fn traces(&self) -> Vec<&str> {
        let mut t = vec![self.v_plus.as_str()];
        if let Some(m) = &self.v_minus {
            t.push(m);
        }
        t.push(&self.i);
        t
    }

    /// The voltage expression as written back (JSON / text).
    pub fn v_expr(&self) -> String {
        match &self.v_minus {
            None => self.v_plus.clone(),
            Some(m) => format!("{}-{m}", self.v_plus),
        }
    }
    pub fn i_expr(&self) -> String {
        if self.i_negate {
            format!("-{}", self.i)
        } else {
            self.i.clone()
        }
    }
}

/// Options of the `power` analysis.
#[derive(Debug, Clone, PartialEq)]
pub struct PowerOptions {
    pub pairs: Vec<PairSpec>,
    /// Efficiency between these pairs (both or neither).
    pub input: Option<String>,
    pub output: Option<String>,
    /// The cycles: a fundamental or rising crossings of `period_signal` (a trace; None: the
    /// voltage of the first pair).
    pub period: PeriodSource,
    pub period_signal: Option<String>,
    pub from: Option<f64>,
    pub to: Option<f64>,
    /// Start the window at the settle time of every pair's v and i (settle criterion with
    /// `tol`, `abstol`, `min_cycles`); false: the latest whole cycles, unchecked (notice).
    pub settle: bool,
    pub tol: f64,
    pub abstol: f64,
    pub min_cycles: usize,
    /// Cycles of the window (None: all settled cycles).
    pub window_cycles: Option<usize>,
    /// IEC 61000-3-2 evaluation of `iec_pair` (None: the input pair, else the first pair).
    pub iec: Option<IecClass>,
    pub iec_pair: Option<String>,
    /// Rated / specified power for the class rules (None: the measured P).
    pub power: Option<f64>,
    /// Manufacturer fundamental current for Class C (None: the measured I1).
    pub fundamental_current: Option<f64>,
}

impl Default for PowerOptions {
    fn default() -> Self {
        let s = SettleOptions::default();
        PowerOptions {
            pairs: vec![],
            input: None,
            output: None,
            period: PeriodSource::Crossings {
                level: None,
                hyst: None,
            },
            period_signal: None,
            from: None,
            to: None,
            settle: true,
            tol: s.tol,
            abstol: s.abstol,
            min_cycles: s.min_cycles,
            window_cycles: None,
            iec: None,
            iec_pair: None,
            power: None,
            fundamental_current: None,
        }
    }
}

fn find<'a>(pairs: &'a [PairSpec], name: &str) -> Option<&'a PairSpec> {
    pairs.iter().find(|p| p.name.eq_ignore_ascii_case(name))
}

impl PowerOptions {
    /// Checks the option values (the CLI reports a failure as a usage error).
    pub fn validate(&self) -> Result<(), String> {
        if self.pairs.is_empty() {
            return Err("no pair given (--pair NAME=V;I, e.g. in=V(l,n);-I(V1))".into());
        }
        for (k, p) in self.pairs.iter().enumerate() {
            if self.pairs[..k]
                .iter()
                .any(|q| q.name.eq_ignore_ascii_case(&p.name))
            {
                return Err(format!("pair name {} given twice", p.name));
            }
        }
        match (&self.input, &self.output) {
            (Some(i), Some(o)) => {
                for n in [i, o] {
                    if find(&self.pairs, n).is_none() {
                        return Err(format!("--input / --output {n}: no such pair"));
                    }
                }
                if i.eq_ignore_ascii_case(o) {
                    return Err("--input and --output name the same pair".into());
                }
            }
            (None, None) => {}
            _ => return Err("--input and --output go together (efficiency)".into()),
        }
        if let Some(n) = &self.iec_pair {
            if find(&self.pairs, n).is_none() {
                return Err(format!("--iec-pair {n}: no such pair"));
            }
            if self.iec.is_none() {
                return Err("--iec-pair needs --iec61000-3-2 CLASS".into());
            }
        }
        if (self.power.is_some() || self.fundamental_current.is_some()) && self.iec.is_none() {
            return Err("--power / --fundamental-current need --iec61000-3-2 CLASS".into());
        }
        if let Some(p) = self.power {
            if !(p.is_finite() && p > 0.0) {
                return Err(format!("--power {p}: need a positive power in W"));
            }
        }
        if let Some(c) = self.fundamental_current {
            if !(c.is_finite() && c > 0.0) {
                return Err(format!(
                    "--fundamental-current {c}: need a positive current in A"
                ));
            }
        }
        if self.window_cycles == Some(0) {
            return Err("--window-cycles 0: need at least 1".into());
        }
        if self.settle {
            let s = self.settle_options(vec!["x".into()]);
            s.validate()?;
        } else if let (Some(f), Some(t)) = (self.from, self.to) {
            if t <= f {
                return Err(format!("--to {t:e} is not after --from {f:e}"));
            }
        }
        Ok(())
    }

    fn settle_options(&self, signals: Vec<String>) -> SettleOptions {
        SettleOptions {
            signals,
            period: self.period,
            period_signal: Some(PERIOD.into()),
            tol: self.tol,
            abstol: self.abstol,
            min_cycles: self.min_cycles,
            metrics: vec![],
            from: self.from,
            to: self.to,
            window_cycles: self.window_cycles,
        }
    }

    /// The traces the analysis reads (pairs and the period signal), first occurrence order.
    pub fn traces(&self) -> Vec<String> {
        let mut v: Vec<String> = vec![];
        let mut add = |t: &str| {
            if !v.iter().any(|w| w.eq_ignore_ascii_case(t)) {
                v.push(t.to_string());
            }
        };
        for p in &self.pairs {
            for t in p.traces() {
                add(t);
            }
        }
        if let Some(p) = &self.period_signal {
            add(p);
        }
        v
    }

    fn iec_pair_name(&self) -> &str {
        self.iec_pair
            .as_deref()
            .or(self.input.as_deref())
            .unwrap_or(&self.pairs[0].name)
    }
}

/// The shared fundamental floor (crate root, also used by `distortion`).
pub use crate::{FUNDAMENTAL_FLOOR, fundamental_resolved};

/// P / S clamped to [-1, 1]: |P| <= S holds only up to rounding (NaN stays NaN).
pub fn clamp_pf(pf: f64) -> f64 {
    pf.clamp(-1.0, 1.0)
}

/// Name of the period signal in the derived run.
const PERIOD: &str = "#period";

/// RMS values and phases of the DFT of `y` over the whole-cycle window `w`, orders 0..=hmax
/// (index 0: the mean, phase 0), plus the uniform samples used.
#[derive(Debug, Clone, PartialEq)]
pub struct Harmonics {
    pub rms: Vec<f64>,
    /// Phase of order h, rad, cos reference at w.t0.
    pub phase: Vec<f64>,
    pub samples: Vec<f64>,
}

/// Largest sample count of one DFT (2^22: 32 MiB of f64).
pub const MAX_SAMPLES: usize = 1 << 22;
/// Least samples per cycle (8 per cycle per order up to 40 keeps resampling aliasing small).
pub const MIN_SAMPLES_PER_CYCLE: usize = 512;

/// The DFT of the window: linear resampling (fs-dsp) to M uniform points over [t0, t1)
/// (M a power of two >= 8x the raw points in the window and >= 512 per cycle), real FFT;
/// order h is bin h N. Err when M would exceed [`MAX_SAMPLES`] at 512 per cycle.
pub fn harmonics(x: &[f64], y: &[f64], w: &Window, hmax: usize) -> Result<Harmonics, String> {
    let n = w.n_cycles;
    let pts = x.partition_point(|&v| v <= w.t1) - x.partition_point(|&v| v < w.t0);
    let need = {
        let a = 8 * pts;
        let b = MIN_SAMPLES_PER_CYCLE * n;
        if a > b { a } else { b }
    };
    if MIN_SAMPLES_PER_CYCLE * n > MAX_SAMPLES || hmax * n >= MAX_SAMPLES / 4 {
        return Err(format!(
            "{n} cycles in the window: too many for the harmonic DFT (at most {}): use \
             --window-cycles",
            MAX_SAMPLES / MIN_SAMPLES_PER_CYCLE
        ));
    }
    let m = fs_dsp::next_pow2(need as f64, 1024, MAX_SAMPLES);
    let mut s = fs_dsp::resample(x, y, m + 1, w.t0, w.t1);
    s.truncate(m);
    let (re, im) = fs_dsp::rfft(&s);
    let mf = m as f64;
    let mut rms = vec![0.0; hmax + 1];
    let mut phase = vec![0.0; hmax + 1];
    rms[0] = re[0] / mf;
    for h in 1..=hmax {
        let k = h * n;
        let (a, b) = (re[k], im[k]);
        rms[h] = (a * a + b * b).sqrt() * std::f64::consts::SQRT_2 / mf;
        phase[h] = fs_libm::atan2(b, a);
    }
    Ok(Harmonics {
        rms,
        phase,
        samples: s,
    })
}

/// Mean of the product of two piecewise-linear waveforms on the same axis over [a, b], exact.
pub fn mean_product(x: &[f64], u: &[f64], v: &[f64], a: f64, b: f64) -> f64 {
    let ua = crate::cycles::value_at(x, u, a);
    let va = crate::cycles::value_at(x, v, a);
    let i0 = x.partition_point(|&t| t <= a);
    let i1 = x.partition_point(|&t| t < b);
    let (mut pt, mut pu, mut pv) = (a, ua, va);
    let mut s = 0.0;
    let mut step = |t: f64, cu: f64, cv: f64| {
        let dt = t - pt;
        s += dt * (2.0 * pu * pv + pu * cv + cu * pv + 2.0 * cu * cv) / 6.0;
        pt = t;
        pu = cu;
        pv = cv;
    };
    for i in i0..i1 {
        step(x[i], u[i], v[i]);
    }
    step(
        b,
        crate::cycles::value_at(x, u, b),
        crate::cycles::value_at(x, v, b),
    );
    s / (b - a)
}

/// Results of one pair over the window.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PairPower {
    pub name: String,
    pub v: String,
    pub i: String,
    pub p: Option<f64>,
    pub vrms: Option<f64>,
    pub irms: Option<f64>,
    pub vavg: Option<f64>,
    pub iavg: Option<f64>,
    pub s: Option<f64>,
    pub pf: Option<f64>,
    /// Fundamental RMS values, phase difference (deg), P1, Q1, displacement factor.
    pub v1: Option<f64>,
    pub i1: Option<f64>,
    pub phi1_deg: Option<f64>,
    pub p1: Option<f64>,
    pub q1: Option<f64>,
    pub dpf: Option<f64>,
    /// Nonactive power sqrt(S^2 - P^2).
    pub n: Option<f64>,
    pub thd_v: Option<f64>,
    pub thd_i: Option<f64>,
    /// RMS current harmonics 0..=40 (index = order; empty when not computable).
    pub i_harmonics: Vec<f64>,
    pub error: Option<String>,
}

/// Efficiency between two pairs.
#[derive(Debug, Clone, PartialEq)]
pub struct Efficiency {
    pub input: String,
    pub output: String,
    pub p_in: Option<f64>,
    pub p_out: Option<f64>,
    pub eta: Option<f64>,
    pub loss: Option<f64>,
}

/// One run.
#[derive(Debug, Clone, PartialEq)]
pub struct RunPower {
    pub step: usize,
    pub label: Option<String>,
    pub window: Option<Window>,
    pub settle_time: Option<f64>,
    pub pairs: Vec<PairPower>,
    pub efficiency: Option<Efficiency>,
    pub iec: Option<IecReport>,
    pub iec_pair: Option<String>,
    pub error: Option<String>,
    pub notices: Vec<String>,
}

impl RunPower {
    pub fn ok(&self) -> bool {
        self.error.is_none() && self.pairs.iter().all(|p| p.error.is_none())
    }
}

/// The report of the `power` analysis.
#[derive(Debug, Clone, PartialEq)]
pub struct PowerReport {
    pub source: String,
    pub options: PowerOptions,
    pub runs: Vec<RunPower>,
}

fn wrap_deg(d: f64) -> f64 {
    let mut d = d;
    while d > 180.0 {
        d -= 360.0;
    }
    while d <= -180.0 {
        d += 360.0;
    }
    d
}

/// The derived run: per pair "V[name]" and "I[name]", plus the period signal.
fn derive(run: &Run, o: &PowerOptions) -> Result<Run, String> {
    let get = |t: &str| {
        run.signal(t)
            .map(|s| &s.y)
            .ok_or_else(|| format!("{t} is not in the run"))
    };
    let mut sigs = vec![];
    for p in &o.pairs {
        let vp = get(&p.v_plus)?;
        let v: Vec<f64> = match &p.v_minus {
            None => vp.clone(),
            Some(m) => {
                let vm = get(m)?;
                vp.iter().zip(vm).map(|(a, b)| a - b).collect()
            }
        };
        let i: Vec<f64> = get(&p.i)?
            .iter()
            .map(|&c| if p.i_negate { -c } else { c })
            .collect();
        for (y, what) in [(&v, "voltage"), (&i, "current")] {
            if y.len() != run.x.len() {
                return Err(format!(
                    "pair {}: {what} length differs from the time axis",
                    p.name
                ));
            }
            if let Some(j) = first_non_finite(y) {
                return Err(format!(
                    "pair {}: {what} not finite at point {j} (t = {:e})",
                    p.name, run.x[j]
                ));
            }
        }
        sigs.push(Signal {
            name: format!("V[{}]", p.name),
            unit: "V".into(),
            y: v,
        });
        sigs.push(Signal {
            name: format!("I[{}]", p.name),
            unit: "A".into(),
            y: i,
        });
    }
    let py = match &o.period_signal {
        Some(t) => get(t)?.clone(),
        None => sigs[0].y.clone(),
    };
    sigs.push(Signal {
        name: PERIOD.into(),
        unit: String::new(),
        y: py,
    });
    Ok(Run {
        step: run.step,
        label: run.label.clone(),
        x: run.x.clone(),
        signals: sigs,
    })
}

fn pair_power(
    x: &[f64],
    v: &[f64],
    i: &[f64],
    w: &Window,
    p: &PairSpec,
    notices: &mut Vec<String>,
) -> PairPower {
    let mut r = PairPower {
        name: p.name.clone(),
        v: p.v_expr(),
        i: p.i_expr(),
        ..Default::default()
    };
    let mv = metrics(x, v, w.t0, w.t1);
    let mi = metrics(x, i, w.t0, w.t1);
    let pw = mean_product(x, v, i, w.t0, w.t1);
    let s = mv.rms * mi.rms;
    r.p = Some(pw);
    r.vrms = Some(mv.rms);
    r.irms = Some(mi.rms);
    r.vavg = Some(mv.mean);
    r.iavg = Some(mi.mean);
    r.s = Some(s);
    if s > 0.0 {
        r.pf = Some(clamp_pf(pw / s));
        let d = s * s - pw * pw;
        r.n = Some(if d > 0.0 { d.sqrt() } else { 0.0 });
    } else {
        r.n = Some(0.0);
        notices.push(format!(
            "pair {}: S = 0 (zero voltage or current): no power factor",
            p.name
        ));
    }
    let hv = harmonics(x, v, w, MAX_ORDER);
    let hi = harmonics(x, i, w, MAX_ORDER);
    match (hv, hi) {
        (Ok(hv), Ok(hi)) => {
            let (v1, i1) = (hv.rms[1], hi.rms[1]);
            r.v1 = Some(v1);
            r.i1 = Some(i1);
            let thd = |h: &Harmonics| {
                let s: f64 = h.rms[2..].iter().map(|a| a * a).sum();
                s.sqrt() / h.rms[1]
            };
            let (v_ok, i_ok) = (
                fundamental_resolved(v1, mv.rms),
                fundamental_resolved(i1, mi.rms),
            );
            for (ok, x1, rms, what) in [(v_ok, v1, mv.rms, "V1"), (i_ok, i1, mi.rms, "I1")] {
                if !ok && rms > 0.0 {
                    notices.push(format!(
                        "pair {}: fundamental {what} = {x1:e} is below {FUNDAMENTAL_FLOOR:e} x \
                         its RMS {rms:e} (DC or not periodic at this period): no THD, phi1, DPF",
                        p.name
                    ));
                }
            }
            if v_ok {
                r.thd_v = Some(thd(&hv));
            }
            if i_ok {
                r.thd_i = Some(thd(&hi));
            }
            if v_ok && i_ok {
                let phi = hv.phase[1] - hi.phase[1];
                let (c, sn) = (fs_libm::cos(phi), fs_libm::sin(phi));
                r.phi1_deg = Some(wrap_deg(phi.to_degrees()));
                r.dpf = Some(c);
                r.p1 = Some(v1 * i1 * c);
                r.q1 = Some(v1 * i1 * sn);
            } else {
                r.p1 = Some(0.0);
                r.q1 = Some(0.0);
                // an unresolved nonzero fundamental already has its notice above
                let zero = |ok: bool, rms: f64| {
                    !ok && rms.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater)
                };
                if zero(v_ok, mv.rms) || zero(i_ok, mi.rms) {
                    notices.push(format!(
                        "pair {}: zero fundamental voltage or current: no displacement factor",
                        p.name
                    ));
                }
            }
            r.i_harmonics = hi.rms;
        }
        (Err(e), _) | (_, Err(e)) => {
            notices.push(format!("pair {}: no harmonics: {e}", p.name));
        }
    }
    r
}

/// Runs the `power` analysis on every run of `set`. The options must have passed
/// [`PowerOptions::validate`].
pub fn analyze(set: &RunSet, o: &PowerOptions) -> PowerReport {
    let mut runs = vec![];
    for run in &set.runs {
        runs.push(analyze_run(run, o));
    }
    PowerReport {
        source: set.source.clone(),
        options: o.clone(),
        runs,
    }
}

fn analyze_run(run: &Run, o: &PowerOptions) -> RunPower {
    let mut r = RunPower {
        step: run.step,
        label: run.label.clone(),
        window: None,
        settle_time: None,
        pairs: vec![],
        efficiency: None,
        iec: None,
        iec_pair: None,
        error: None,
        notices: vec![],
    };
    if let Err(e) = check_axis(&run.x) {
        r.error = Some(e);
        return r;
    }
    let d = match derive(run, o) {
        Ok(d) => d,
        Err(e) => {
            r.error = Some(e);
            return r;
        }
    };
    let window = if o.settle {
        let names: Vec<String> = d
            .signals
            .iter()
            .filter(|s| s.name != PERIOD)
            .map(|s| s.name.clone())
            .collect();
        let so = o.settle_options(names);
        let set = RunSet {
            source: String::new(),
            runs: vec![d.clone()],
        };
        let rep = settle::analyze(&set, &so);
        let sr = &rep.runs[0];
        if !sr.settled() {
            for n in &sr.notices {
                r.notices.push(n.clone());
            }
            let e = sr.error.clone().unwrap_or_else(|| {
                "not settled: the power quantities need the settled state (simulate longer, \
                 loosen --tol, or --no-settle for the latest cycles unchecked)"
                    .into()
            });
            r.error = Some(e);
            return r;
        }
        let t = sr.settle_time();
        r.settle_time = t;
        sr.cycles
            .as_ref()
            .and_then(|c| c.window(t, o.to, o.window_cycles))
    } else {
        let po = PeriodOptions {
            source: o.period,
            from: o.from,
            to: o.to,
        };
        let py = &d.signals[d.signals.len() - 1].y;
        match Cycles::estimate(&d.x, py, &po) {
            Ok(c) => {
                if c.irregular() {
                    r.error = Some(format!(
                        "irregular period: the crossing intervals vary by {:.1} % (give --freq \
                         or a cleaner --period-from)",
                        100.0 * c.spread
                    ));
                    return r;
                }
                r.notices.push(
                    "--no-settle: the window is the latest whole cycles; the settled state was \
                     not checked"
                        .into(),
                );
                c.window(o.from, o.to, o.window_cycles)
            }
            Err(e) => {
                r.error = Some(e.to_string());
                return r;
            }
        }
    };
    let Some(w) = window else {
        r.error = Some("no whole cycle in the window".into());
        return r;
    };
    r.window = Some(w);
    for (k, p) in o.pairs.iter().enumerate() {
        let v = &d.signals[2 * k].y;
        let i = &d.signals[2 * k + 1].y;
        let pp = pair_power(&d.x, v, i, &w, p, &mut r.notices);
        r.pairs.push(pp);
    }
    if let (Some(i), Some(out)) = (&o.input, &o.output) {
        let gp = |n: &str| {
            r.pairs
                .iter()
                .find(|p| p.name.eq_ignore_ascii_case(n))
                .and_then(|p| p.p)
        };
        let (pin, pout) = (gp(i), gp(out));
        let (eta, loss) = match (pin, pout) {
            (Some(a), Some(b)) if a > 0.0 => (Some(b / a), Some(a - b)),
            (Some(a), Some(b)) => {
                r.notices.push(format!(
                    "efficiency: input power {a:e} W <= 0 (check the current sign: -I(...) \
                     negates a trace)"
                ));
                (None, Some(a - b))
            }
            _ => (None, None),
        };
        r.efficiency = Some(Efficiency {
            input: i.clone(),
            output: out.clone(),
            p_in: pin,
            p_out: pout,
            eta,
            loss,
        });
    }
    if let Some(class) = o.iec {
        let name = o.iec_pair_name();
        r.iec_pair = Some(name.to_string());
        let k = o
            .pairs
            .iter()
            .position(|p| p.name.eq_ignore_ascii_case(name))
            .unwrap_or(0);
        let pp = &r.pairs[k];
        match (pp.p, pp.irms, pp.i_harmonics.is_empty()) {
            (Some(p), Some(irms), false) => {
                if (p.is_nan() || p <= 0.0) && o.power.is_none() {
                    r.notices.push(format!(
                        "IEC 61000-3-2: pair {name} draws no power ({p:e} W): check the current \
                         sign (-I(...)) or give --power"
                    ));
                } else {
                    let ip = &d.signals[2 * k + 1].y;
                    let hv = harmonics(&d.x, &d.signals[2 * k].y, &w, 1);
                    let hi = harmonics(&d.x, ip, &w, 1);
                    let (waveform, v1) = match (&hv, &hi) {
                        (Ok(hv), Ok(hi)) => (
                            iec::waveform_rule(&hi.samples, w.n_cycles, hv.phase[1]),
                            Some(hv.rms[1]),
                        ),
                        (Err(e), _) | (_, Err(e)) => (Err(e.clone()), None),
                    };
                    let pts =
                        d.x.partition_point(|&v| v <= w.t1) - d.x.partition_point(|&v| v < w.t0);
                    if pts < 4 * MAX_ORDER * w.n_cycles {
                        r.notices.push(format!(
                            "IEC 61000-3-2: {:.0} time points per cycle: harmonics up to {MAX_ORDER} \
                             need >= {} for a resolved waveform (set a smaller maximum timestep)",
                            pts as f64 / w.n_cycles as f64,
                            4 * MAX_ORDER
                        ));
                    }
                    let input = IecInput {
                        class,
                        harmonics: pp.i_harmonics.clone(),
                        irms,
                        power: o.power.unwrap_or(p),
                        power_given: o.power.is_some(),
                        measured_power: p,
                        i1_ref: o
                            .fundamental_current
                            .unwrap_or(pp.i_harmonics.get(1).copied().unwrap_or(0.0)),
                        i1_given: o.fundamental_current.is_some(),
                        pf: pp.pf,
                        waveform,
                        freq: 1.0 / w.period(),
                        v1,
                    };
                    let rep = iec::evaluate(&input);
                    for n in &rep.notices {
                        r.notices.push(format!("IEC 61000-3-2: {n}"));
                    }
                    r.iec = Some(rep);
                }
            }
            _ => r.notices.push(format!(
                "IEC 61000-3-2: pair {name} has no harmonic currents: no verdict"
            )),
        }
    }
    r
}

fn window_json(w: &Option<Window>) -> String {
    match w {
        None => "null".into(),
        Some(w) => Obj::new()
            .num("t0", w.t0)
            .num("t1", w.t1)
            .int("cycles", w.n_cycles)
            .num("period", w.period())
            .num("freq", 1.0 / w.period())
            .finish(),
    }
}

pub(crate) fn iec_json(r: &IecReport, pair: &str) -> String {
    let alts = r.alternatives.iter().map(|a| {
        let hs = a.harmonics.iter().map(|h| {
            Obj::new()
                .int("order", h.order)
                .num("current", h.current)
                .opt("limit", h.limit)
                .opt("ratio", h.ratio)
                .opt("margin", h.margin)
                .str("status", h.status.name())
                .finish()
        });
        let conds = a
            .conditions
            .iter()
            .map(|(n, ok)| Obj::new().str("condition", n).bool("pass", *ok).finish());
        Obj::new()
            .str("rule", &a.rule)
            .bool("pass", a.pass)
            .raw("conditions", json::arr(conds))
            .raw("harmonics", json::arr(hs))
            .finish()
    });
    let worst = r.worst().map_or("null".into(), |h| {
        Obj::new()
            .int("order", h.order)
            .opt("ratio", h.ratio)
            .opt("margin", h.margin)
            .finish()
    });
    Obj::new()
        .str("class", r.class.name())
        .str("pair", pair)
        .num("power", r.power)
        .str(
            "power_source",
            if r.power_given { "given" } else { "measured" },
        )
        .num("fundamental_current", r.i1_ref)
        .num("thc", r.thc)
        .opt("thd", r.thd)
        .num("pohc", r.pohc)
        .bool("no_limits", r.no_limits)
        .raw("pass", r.verdict().map_or("null".into(), |b| b.to_string()))
        .raw("chosen", r.chosen.map_or("null".into(), |c| c.to_string()))
        .raw("worst", worst)
        .raw("alternatives", json::arr(alts))
        .str("standard", "IEC 61000-3-2:2018+AMD1:2020+AMD2:2024")
        .finish()
}

impl PowerReport {
    /// Every run computed every pair.
    pub fn all_ok(&self) -> bool {
        !self.runs.is_empty() && self.runs.iter().all(RunPower::ok)
    }

    /// IEC verdict over all runs: None without --iec61000-3-2, false when a run has no verdict.
    pub fn iec_pass(&self) -> Option<bool> {
        self.options.iec?;
        Some(
            self.runs
                .iter()
                .all(|r| r.iec.as_ref().is_some_and(|i| i.pass)),
        )
    }

    /// A negative result for `--fail`: a run or pair failed, or the IEC verdict is FAIL / none.
    pub fn negative(&self) -> bool {
        !self.all_ok() || self.iec_pass() == Some(false)
    }

    /// Every notice, run-prefixed when the raw has more than one run.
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
                if !r.notices.iter().any(|n| n.ends_with(e.as_str())) {
                    v.push(format!("{pre}{e}"));
                }
            }
            for n in &r.notices {
                v.push(format!("{pre}{n}"));
            }
        }
        v
    }

    /// The JSON document (`fastspice-analysis-1`, kind `power`).
    pub fn json(&self) -> String {
        let o = &self.options;
        let (period, freq, level, hyst) = match o.period {
            PeriodSource::Freq(f) => ("freq", Some(f), None, None),
            PeriodSource::Crossings { level, hyst } => ("crossings", None, level, hyst),
        };
        let pairs = o.pairs.iter().map(|p| {
            Obj::new()
                .str("name", &p.name)
                .str("v", &p.v_expr())
                .str("i", &p.i_expr())
                .finish()
        });
        let iec_o = match o.iec {
            None => "null".into(),
            Some(c) => Obj::new()
                .str("class", c.name())
                .str("pair", o.iec_pair_name())
                .opt("power", o.power)
                .opt("fundamental_current", o.fundamental_current)
                .finish(),
        };
        let defs = Obj::new()
            .str(
                "p",
                "mean(v*i) over the window, exact for the piecewise-linear waveforms",
            )
            .str("s", "Vrms*Irms")
            .str("pf", "P/S")
            .str("phi1", "arg V1 - arg I1, deg (positive: current lags)")
            .str("dpf", "cos(phi1), displacement factor")
            .str(
                "q1",
                "V1*I1*sin(phi1), fundamental reactive power (IEEE 1459)",
            )
            .str("n", "sqrt(S^2-P^2), nonactive power (no Budeanu Q)")
            .str("thd", "sqrt(sum_{h=2..40} X_h^2)/X_1 (IEC 61000-3-2 3.11)")
            .str(
                "loss",
                "P_in-P_out; a device pair's P is its total loss (no switching / conduction split)",
            )
            .finish();
        let options = Obj::new()
            .raw("pairs", json::arr(pairs))
            .opt_str("input", o.input.as_deref())
            .opt_str("output", o.output.as_deref())
            .str("period", period)
            .opt("freq", freq)
            .str(
                "period_from",
                o.period_signal
                    .as_deref()
                    .unwrap_or(&format!("V[{}]", o.pairs[0].name)),
            )
            .opt("level", level)
            .opt("hyst", hyst)
            .bool("settle", o.settle)
            .num("tol", o.tol)
            .num("abstol", o.abstol)
            .int("cycles", o.min_cycles)
            .raw(
                "window_cycles",
                o.window_cycles.map_or("null".into(), |n| n.to_string()),
            )
            .opt("from", o.from)
            .opt("to", o.to)
            .raw("iec61000_3_2", iec_o)
            .raw("definitions", defs)
            .finish();
        let runs = self.runs.iter().map(|r| {
            let pairs = r.pairs.iter().map(|p| {
                Obj::new()
                    .str("name", &p.name)
                    .str("v", &p.v)
                    .str("i", &p.i)
                    .opt("p", p.p)
                    .opt("vrms", p.vrms)
                    .opt("irms", p.irms)
                    .opt("vavg", p.vavg)
                    .opt("iavg", p.iavg)
                    .opt("s", p.s)
                    .opt("pf", p.pf)
                    .opt("v1", p.v1)
                    .opt("i1", p.i1)
                    .opt("phi1", p.phi1_deg)
                    .opt("dpf", p.dpf)
                    .opt("p1", p.p1)
                    .opt("q1", p.q1)
                    .opt("n", p.n)
                    .opt("thd_v", p.thd_v)
                    .opt("thd_i", p.thd_i)
                    .opt_str("error", p.error.as_deref())
                    .finish()
            });
            let eff = r.efficiency.as_ref().map_or("null".into(), |e| {
                Obj::new()
                    .str("input", &e.input)
                    .str("output", &e.output)
                    .opt("p_in", e.p_in)
                    .opt("p_out", e.p_out)
                    .opt("eta", e.eta)
                    .opt("loss", e.loss)
                    .finish()
            });
            let iec = match (&r.iec, &r.iec_pair) {
                (Some(i), Some(p)) => iec_json(i, p),
                _ => "null".into(),
            };
            Obj::new()
                .int("step", r.step)
                .opt_str("label", r.label.as_deref())
                .str("status", if r.ok() { "ok" } else { "failed" })
                .opt_str("error", r.error.as_deref())
                .opt("settle_time", r.settle_time)
                .raw("window", window_json(&r.window))
                .raw("pairs", json::arr(pairs))
                .raw("efficiency", eff)
                .raw("iec61000_3_2", iec)
                .raw("notices", json::arr(r.notices.iter().map(|n| json::str(n))))
                .finish()
        });
        let summary = Obj::new()
            .int("runs", self.runs.len())
            .int("ok_runs", self.runs.iter().filter(|r| r.ok()).count())
            .bool("all_ok", self.all_ok())
            .raw(
                "iec_pass",
                self.iec_pass().map_or("null".into(), |b| b.to_string()),
            )
            .finish();
        Obj::new()
            .str("format", crate::FORMAT)
            .str("kind", "power")
            .str("source", &self.source)
            .raw("options", options)
            .raw("runs", json::arr(runs))
            .raw("summary", summary)
            .finish()
    }

    /// `.meas`-style text lines: per run (under a `.step` header when stepped) the window, per
    /// pair `p(NAME)=..` etc., the efficiency and the IEC verdict table.
    pub fn meas_lines(&self) -> String {
        let mut out = String::new();
        let multi = self.runs.len() > 1;
        let f = |v: Option<f64>| v.map_or("n/a".into(), |v| format!("{v:e}"));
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
                let _ = writeln!(out, "power: FAILED: {e}");
                continue;
            }
            if let Some(w) = &r.window {
                let _ = writeln!(
                    out,
                    "window [{:e}, {:e}] {} cycles, f={:e}{}",
                    w.t0,
                    w.t1,
                    w.n_cycles,
                    1.0 / w.period(),
                    r.settle_time
                        .map_or(" (settle not checked)".into(), |t| format!(
                            " (settled from {t:e})"
                        ))
                );
            }
            for p in &r.pairs {
                let n = &p.name;
                for (k, v) in [
                    ("p", p.p),
                    ("vrms", p.vrms),
                    ("irms", p.irms),
                    ("s", p.s),
                    ("pf", p.pf),
                    ("dpf", p.dpf),
                    ("phi1", p.phi1_deg),
                    ("q1", p.q1),
                    ("n", p.n),
                    ("thd_i", p.thd_i),
                ] {
                    let _ = writeln!(out, "{k}({n})={}", f(v));
                }
            }
            if let Some(e) = &r.efficiency {
                let _ = writeln!(out, "eta({}/{})={}", e.output, e.input, f(e.eta));
                let _ = writeln!(out, "loss({}-{})={}", e.input, e.output, f(e.loss));
            }
            if let (Some(i), Some(pair)) = (&r.iec, &r.iec_pair) {
                let verdict = if i.no_limits {
                    "PASS (no limits)"
                } else {
                    match i.verdict() {
                        Some(true) => "PASS",
                        Some(false) => "FAIL",
                        None => "NO VERDICT",
                    }
                };
                let _ = write!(
                    out,
                    "iec61000-3-2 class {} pair {pair} P={:e} W ({}): {verdict}",
                    i.class.name(),
                    i.power,
                    if i.power_given { "given" } else { "measured" }
                );
                if let Some(w) = i.worst() {
                    let _ = write!(
                        out,
                        ", worst h{} at {:.2} % of the limit",
                        w.order,
                        100.0 * w.ratio.unwrap_or(f64::NAN)
                    );
                }
                out.push('\n');
                if let Some(c) = i.chosen {
                    let a = &i.alternatives[c];
                    let _ = writeln!(out, "  rule: {}", a.rule);
                    for (cn, ok) in &a.conditions {
                        let _ = writeln!(out, "  {cn}: {}", if *ok { "pass" } else { "fail" });
                    }
                    for h in &a.harmonics {
                        if h.limit.is_none() {
                            continue;
                        }
                        let _ = writeln!(
                            out,
                            "  h{:<2} I={:e} limit={} ratio={} margin={} {}",
                            h.order,
                            h.current,
                            f(h.limit),
                            h.ratio
                                .map_or("n/a".into(), |r| format!("{:.2}%", 100.0 * r)),
                            f(h.margin),
                            h.status.name()
                        );
                    }
                }
            }
        }
        out
    }
}

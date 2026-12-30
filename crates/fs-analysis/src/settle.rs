//! The `settle` analysis: has a periodic (or DC) steady state been reached, and from when?
//!
//! Per run: the cycles of the period signal ([`Cycles::estimate`]), then for every selected
//! signal the per-cycle metrics (mean, RMS, max, min). The signal is settled from cycle j when,
//! for every cycle k from j to the last cycle L and every metric M:
//!
//! * |M_k - M_(k-1)| <= tol * s + abstol (cycle-to-cycle change, k > j), and
//! * |M_k - M_L| <= tol * s + abstol (band around the final cycle: a slow monotone drift whose
//!   single steps all pass the first rule still fails this one),
//!
//! with s = max |y| over the final cycle, and at least `min_cycles` cycles (j..=L) qualify.
//! The settle time is the start of cycle j. A record that never satisfies this is reported
//! "not settled" (with the worst metric of the last failing cycle), never with a settle time.
//!
//! Both rules look at what has changed, not at what is still to come. A settled signal is
//! therefore also given to the stop rule of `.tran ... steady` ([`fs_spec::steady`]): a drift
//! whose end may lie outside the tolerance is a notice.

use crate::cycles::{
    CycleError, CycleMetrics, Cycles, METRICS, PeriodOptions, PeriodSource, Window, value_at,
};
use crate::input::{RunSet, first_non_finite};
use crate::json::{self, Obj};
use fs_spec::steady::Detector;
use std::fmt::Write as _;

/// Options of the `settle` analysis.
#[derive(Debug, Clone, PartialEq)]
pub struct SettleOptions {
    /// The signals to judge (trace names, case-insensitive). Empty: an input error.
    pub signals: Vec<String>,
    /// The period source; with crossings, `period_signal` names the signal (None: the first of
    /// `signals`).
    pub period: PeriodSource,
    pub period_signal: Option<String>,
    /// Relative tolerance on the per-cycle metrics, relative to max |y| of the final cycle.
    pub tol: f64,
    /// Absolute tolerance added to `tol * s` (signal units).
    pub abstol: f64,
    /// Cycles that must satisfy the criterion (the final cycle included).
    pub min_cycles: usize,
    /// Metrics judged (indices into [`METRICS`]); empty: all.
    pub metrics: Vec<usize>,
    /// Analysis window (None: the whole record).
    pub from: Option<f64>,
    pub to: Option<f64>,
    /// Length of the reported whole-cycle window after the settle time (None: all settled cycles).
    pub window_cycles: Option<usize>,
}

impl Default for SettleOptions {
    fn default() -> Self {
        SettleOptions {
            signals: vec![],
            period: PeriodSource::Crossings {
                level: None,
                hyst: None,
            },
            period_signal: None,
            tol: 1e-3,
            abstol: 0.0,
            min_cycles: 5,
            metrics: vec![],
            from: None,
            to: None,
            window_cycles: None,
        }
    }
}

impl SettleOptions {
    /// Checks the option values (the CLI reports a failure as a usage error).
    pub fn validate(&self) -> Result<(), String> {
        if self.signals.is_empty() {
            return Err("no signal given (--signal)".into());
        }
        if !(self.tol.is_finite() && self.tol >= 0.0) {
            return Err(format!("--tol {}: need a finite value >= 0", self.tol));
        }
        if !(self.abstol.is_finite() && self.abstol >= 0.0) {
            return Err(format!(
                "--abstol {}: need a finite value >= 0",
                self.abstol
            ));
        }
        if self.tol == 0.0 && self.abstol == 0.0 {
            return Err("--tol and --abstol are both 0: nothing could ever settle".into());
        }
        if self.min_cycles < 2 {
            return Err(format!(
                "--cycles {}: need at least 2 (one cycle cannot show a change)",
                self.min_cycles
            ));
        }
        if self.window_cycles == Some(0) {
            return Err("--window-cycles 0: need at least 1".into());
        }
        if let (Some(f), Some(t)) = (self.from, self.to) {
            if t <= f {
                return Err(format!("--to {t:e} is not after --from {f:e}"));
            }
        }
        Ok(())
    }

    fn judged(&self) -> Vec<usize> {
        if self.metrics.is_empty() {
            (0..METRICS.len()).collect()
        } else {
            self.metrics.clone()
        }
    }
}

/// The worst metric deviation of the last cycle that fails the criterion.
#[derive(Debug, Clone, PartialEq)]
pub struct Worst {
    pub metric: &'static str,
    /// The failing cycle's start.
    pub t: f64,
    /// Its deviation (the larger of the step and band rules) relative to the scale s.
    pub rel: f64,
}

/// The verdict for one signal of one run.
#[derive(Debug, Clone, PartialEq)]
pub struct SignalSettle {
    pub name: String,
    pub unit: String,
    pub settled: bool,
    /// Start of the first settled cycle (settled only).
    pub settle_time: Option<f64>,
    /// Cycles (including the final one) that satisfy the criterion.
    pub settled_cycles: usize,
    /// The scale s: max |y| over the final cycle.
    pub scale: f64,
    /// Metrics of the final cycle.
    pub last: Option<CycleMetrics>,
    pub worst: Option<Worst>,
    /// The whole-cycle window after the settle time (settled only).
    pub window: Option<Window>,
    pub error: Option<String>,
}

/// One run.
#[derive(Debug, Clone, PartialEq)]
pub struct RunSettle {
    pub step: usize,
    pub label: Option<String>,
    /// Whole cycles found, the period, crossing level / hysteresis, spread.
    pub cycles: Option<Cycles>,
    pub signals: Vec<SignalSettle>,
    /// Run-level error (no period, bad axis): the run has no verdict.
    pub error: Option<String>,
    pub notices: Vec<String>,
}

impl RunSettle {
    /// All judged signals settled (false on a run error).
    pub fn settled(&self) -> bool {
        self.error.is_none() && !self.signals.is_empty() && self.signals.iter().all(|s| s.settled)
    }
    /// The latest settle time of the signals (settled runs only).
    pub fn settle_time(&self) -> Option<f64> {
        if !self.settled() {
            return None;
        }
        self.signals
            .iter()
            .filter_map(|s| s.settle_time)
            .reduce(|a, b| if b > a { b } else { a })
    }
}

/// The report of the `settle` analysis.
#[derive(Debug, Clone, PartialEq)]
pub struct SettleReport {
    pub source: String,
    pub options: SettleOptions,
    pub runs: Vec<RunSettle>,
}

/// Judges one signal's per-cycle metrics: (settled cycles count j..=L, first settled cycle j,
/// worst failing deviation).
fn judge(
    m: &[CycleMetrics],
    judged: &[usize],
    thr: f64,
    scale: f64,
) -> (usize, usize, Option<Worst>) {
    let l = m.len() - 1;
    let dev = |k: usize, i: usize, other: usize| (m[k].get(i) - m[other].get(i)).abs();
    let ok = |k: usize| {
        judged
            .iter()
            .all(|&i| dev(k, i, l) <= thr && dev(k + 1, i, k) <= thr)
    };
    // walk back from the final cycle while cycle j-1 is in the band and the step j-1 -> j passes
    let mut j = l;
    while j > 0 && ok(j - 1) {
        j -= 1;
    }
    let worst = (j > 0).then(|| {
        let k = j - 1;
        let s = if scale > 0.0 { scale } else { 1.0 };
        let mut w = Worst {
            metric: METRICS[judged[0]],
            t: m[k].t0,
            rel: 0.0,
        };
        for &i in judged {
            let d = dev(k, i, l);
            let d2 = dev(k + 1, i, k);
            let d = if d2 > d { d2 } else { d };
            if d / s > w.rel {
                w.rel = d / s;
                w.metric = METRICS[i];
            }
        }
        w
    });
    (l - j + 1, j, worst)
}

/// The slow part a settled signal may still hold: its largest distance from the steady state over
/// the tolerance, when above 1 (None also with too few cycles to tell).
pub fn slow_part(x: &[f64], y: &[f64], bounds: &[f64], tol: f64, abstol: f64) -> Option<f64> {
    let (&t0, rest) = bounds.split_first()?;
    let floor = vec![if abstol > 0.0 {
        abstol
    } else {
        f64::MIN_POSITIVE
    }];
    let mut d = Detector::new(tol, floor, t0, &[value_at(x, y, t0)]);
    let mut i = x.partition_point(|&t| t <= t0);
    for &b in rest {
        while i < x.len() && x[i] < b {
            d.advance(x[i], &[y[i]]);
            i += 1;
        }
        d.advance(b, &[value_at(x, y, b)]);
        d.end_period();
    }
    d.last()
        .filter(|v| v.rule > 1 && !v.steady())
        .map(|v| v.ratio)
}

/// Runs the `settle` analysis on every run of `set`. The options must have passed
/// [`SettleOptions::validate`].
pub fn analyze(set: &RunSet, o: &SettleOptions) -> SettleReport {
    let judged = o.judged();
    let mut runs = vec![];
    for run in &set.runs {
        let mut r = RunSettle {
            step: run.step,
            label: run.label.clone(),
            cycles: None,
            signals: vec![],
            error: None,
            notices: vec![],
        };
        let psig_name = o.period_signal.as_deref().unwrap_or(&o.signals[0]);
        let py: &[f64] = match o.period {
            PeriodSource::Freq(_) => &[],
            PeriodSource::Crossings { .. } => match run.signal(psig_name) {
                Some(s) => &s.y,
                None => {
                    r.error = Some(format!("period signal {psig_name} is not in the run"));
                    runs.push(r);
                    continue;
                }
            },
        };
        let po = PeriodOptions {
            source: o.period,
            from: o.from,
            to: o.to,
        };
        let cycles = match Cycles::estimate(&run.x, py, &po) {
            Ok(c) => c,
            Err(e) => {
                r.error = Some(e.to_string());
                if let CycleError::TooFewCrossings { .. } | CycleError::ShorterThanPeriod { .. } = e
                {
                    r.notices.push(format!("not settled: {e}"));
                }
                runs.push(r);
                continue;
            }
        };
        if cycles.irregular() {
            // the cycle boundaries are not one period apart: judging cycles against each other
            // would give a guessed verdict, so the run fails (the cycles stay in the report,
            // flagged irregular, for diagnosis)
            let e = format!(
                "irregular period: the crossing intervals of {psig_name} vary by {:.1} % around \
                 the median {:e} s (ringing through the level, or variable-frequency \
                 operation): give --freq, --level or a cleaner --period-from",
                100.0 * cycles.spread,
                cycles.period
            );
            r.notices.push(format!("not settled: {e}"));
            r.error = Some(e);
            r.cycles = Some(cycles);
            runs.push(r);
            continue;
        }
        if cycles.len() < o.min_cycles {
            r.notices.push(format!(
                "not settled: only {} whole cycle(s) in the window, the criterion needs {} \
                 (simulate longer, or lower --cycles)",
                cycles.len(),
                o.min_cycles
            ));
        }
        let regular = cycles.regular_from();
        if regular > 0 {
            r.notices.push(format!(
                "the clock {psig_name} changes: the period is {:e} s only from t = {:e} s on, so no \
                 signal counts as settled before",
                cycles.period, cycles.bounds[regular]
            ));
        }
        for name in &o.signals {
            let Some(sig) = run.signal(name) else {
                r.signals.push(SignalSettle {
                    name: name.clone(),
                    unit: String::new(),
                    settled: false,
                    settle_time: None,
                    settled_cycles: 0,
                    scale: f64::NAN,
                    last: None,
                    worst: None,
                    window: None,
                    error: Some(format!("{name} is not in the run")),
                });
                continue;
            };
            let mut s = SignalSettle {
                name: sig.name.clone(),
                unit: sig.unit.clone(),
                settled: false,
                settle_time: None,
                settled_cycles: 0,
                scale: f64::NAN,
                last: None,
                worst: None,
                window: None,
                error: None,
            };
            if let Some(i) = first_non_finite(&sig.y) {
                s.error = Some(format!("not finite at point {i} (t = {:e})", run.x[i]));
                r.signals.push(s);
                continue;
            }
            let m = cycles.metrics(&run.x, &sig.y);
            let last = m[m.len() - 1];
            let scale = if last.max.abs() > last.min.abs() {
                last.max.abs()
            } else {
                last.min.abs()
            };
            let thr = o.tol * scale + o.abstol;
            let (n, j, worst) = judge(&m, &judged, thr, scale);
            // cycles of another length are no repetition, whatever their values
            let j = if j < regular { regular } else { j };
            let n = if n > cycles.len() - regular {
                cycles.len() - regular
            } else {
                n
            };
            s.scale = scale;
            s.last = Some(last);
            s.settled_cycles = n;
            s.settled = n >= o.min_cycles;
            if s.settled {
                let t = cycles.bounds[j];
                s.settle_time = Some(t);
                s.window = cycles.window(Some(t), o.to, o.window_cycles);
                if let Some(k) = slow_part(&run.x, &sig.y, &cycles.bounds, o.tol, o.abstol) {
                    r.notices.push(format!(
                        "{}: settled, but it still drifts: a slow part may end up to {k:.1} times \
                         the tolerance away (simulate longer)",
                        s.name
                    ));
                }
                if j == 0 {
                    r.notices.push(format!(
                        "{}: settled from the first whole cycle of the window ({t:e} s): the true \
                         settle time may be earlier",
                        s.name
                    ));
                }
            } else {
                let why = worst.as_ref().map_or(String::new(), |w| {
                    format!(
                        "; the cycle at {:e} s differs in {} by {:.3e} of the scale {:e} (tol {:e})",
                        w.t, w.metric, w.rel, scale, o.tol
                    )
                });
                r.notices.push(format!(
                    "not settled: {} ({} of {} final cycle(s) within the criterion, need {}){why}",
                    s.name,
                    n,
                    m.len(),
                    o.min_cycles
                ));
            }
            s.worst = worst;
            r.signals.push(s);
        }
        r.cycles = Some(cycles);
        runs.push(r);
    }
    SettleReport {
        source: set.source.clone(),
        options: o.clone(),
        runs,
    }
}

fn window_json(w: &Option<Window>) -> String {
    match w {
        None => "null".into(),
        Some(w) => Obj::new()
            .num("t0", w.t0)
            .num("t1", w.t1)
            .int("cycles", w.n_cycles)
            .num("period", w.period())
            .finish(),
    }
}

fn metrics_json(m: &Option<CycleMetrics>) -> String {
    match m {
        None => "null".into(),
        Some(m) => Obj::new()
            .num("t0", m.t0)
            .num("t1", m.t1)
            .num("mean", m.mean)
            .num("rms", m.rms)
            .num("max", m.max)
            .num("min", m.min)
            .finish(),
    }
}

impl SettleReport {
    /// All runs settled.
    pub fn all_settled(&self) -> bool {
        !self.runs.is_empty() && self.runs.iter().all(RunSettle::settled)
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

    /// The JSON document (`fastspice-analysis-1`, kind `settle`).
    pub fn json(&self) -> String {
        let o = &self.options;
        let (period_json, freq) = match o.period {
            PeriodSource::Freq(f) => ("\"freq\"", Some(f)),
            PeriodSource::Crossings { .. } => ("\"crossings\"", None),
        };
        let (level, hyst) = match o.period {
            PeriodSource::Crossings { level, hyst } => (level, hyst),
            PeriodSource::Freq(_) => (None, None),
        };
        let judged = o.judged();
        let options = Obj::new()
            .raw("signals", json::arr(o.signals.iter().map(|s| json::str(s))))
            .raw("period", period_json.into())
            .opt("freq", freq)
            .opt_str(
                "period_from",
                match o.period {
                    PeriodSource::Freq(_) => None,
                    PeriodSource::Crossings { .. } => {
                        Some(o.period_signal.as_deref().unwrap_or(&o.signals[0]))
                    }
                },
            )
            .opt("level", level)
            .opt("hyst", hyst)
            .num("tol", o.tol)
            .num("abstol", o.abstol)
            .str("scale", "max_abs_final_cycle")
            .int("cycles", o.min_cycles)
            .raw(
                "metrics",
                json::arr(judged.iter().map(|&i| json::str(METRICS[i]))),
            )
            .opt("from", o.from)
            .opt("to", o.to)
            .raw(
                "window_cycles",
                o.window_cycles.map_or("null".into(), |n| n.to_string()),
            )
            .finish();
        let runs = self.runs.iter().map(|r| {
            let cyc = match &r.cycles {
                None => "null".into(),
                Some(c) => Obj::new()
                    .int("count", c.len())
                    .num("period", c.period)
                    .num("freq", 1.0 / c.period)
                    .opt("level", c.level)
                    .opt("hyst", c.hyst)
                    .num("spread", c.spread)
                    .bool("irregular", c.irregular())
                    .num("t0", c.bounds[0])
                    .num("t1", c.bounds[c.bounds.len() - 1])
                    .finish(),
            };
            let sigs = r.signals.iter().map(|s| {
                let worst = match &s.worst {
                    None => "null".into(),
                    Some(w) => Obj::new()
                        .str("metric", w.metric)
                        .num("t", w.t)
                        .num("rel", w.rel)
                        .finish(),
                };
                Obj::new()
                    .str("name", &s.name)
                    .str("unit", &s.unit)
                    .str("status", if s.error.is_some() { "failed" } else { "ok" })
                    .opt_str("error", s.error.as_deref())
                    .bool("settled", s.settled)
                    .opt("settle_time", s.settle_time)
                    .int("settled_cycles", s.settled_cycles)
                    .num("scale", s.scale)
                    .raw("last_cycle", metrics_json(&s.last))
                    .raw("worst", worst)
                    .raw("window", window_json(&s.window))
                    .finish()
            });
            Obj::new()
                .int("step", r.step)
                .opt_str("label", r.label.as_deref())
                .str("status", if r.error.is_some() { "failed" } else { "ok" })
                .opt_str("error", r.error.as_deref())
                .bool("settled", r.settled())
                .opt("settle_time", r.settle_time())
                .raw("cycles", cyc)
                .raw("signals", json::arr(sigs))
                .raw("notices", json::arr(r.notices.iter().map(|n| json::str(n))))
                .finish()
        });
        let latest = self
            .runs
            .iter()
            .filter_map(RunSettle::settle_time)
            .reduce(|a, b| if b > a { b } else { a });
        let summary = Obj::new()
            .int("runs", self.runs.len())
            .int(
                "settled_runs",
                self.runs.iter().filter(|r| r.settled()).count(),
            )
            .bool("all_settled", self.all_settled())
            .opt(
                "latest_settle_time",
                if self.all_settled() { latest } else { None },
            )
            .finish();
        Obj::new()
            .str("format", crate::FORMAT)
            .str("kind", "settle")
            .str("source", &self.source)
            .raw("options", options)
            .raw("runs", json::arr(runs))
            .raw("summary", summary)
            .finish()
    }

    /// `.meas`-style text lines: per run (under a `.step` header when stepped) the period and
    /// per signal `settle_time(NAME)=VALUE` or `settle_time(NAME): not settled`.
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
                let _ = writeln!(out, "settle: FAILED: {e}");
                continue;
            }
            if let Some(c) = &r.cycles {
                let _ = writeln!(
                    out,
                    "period={:e} ({} cycles from {:e} to {:e})",
                    c.period,
                    c.len(),
                    c.bounds[0],
                    c.bounds[c.len()]
                );
            }
            for s in &r.signals {
                if let Some(e) = &s.error {
                    let _ = writeln!(out, "settle_time({}): FAILED: {e}", s.name);
                } else if let Some(t) = s.settle_time {
                    let _ = write!(out, "settle_time({})={t:e}", s.name);
                    if let Some(w) = &s.window {
                        let _ = write!(
                            out,
                            "  window [{:e}, {:e}] {} cycles",
                            w.t0, w.t1, w.n_cycles
                        );
                    }
                    out.push('\n');
                } else {
                    let _ = writeln!(
                        out,
                        "settle_time({}): NOT SETTLED ({} of {} cycles needed)",
                        s.name, s.settled_cycles, self.options.min_cycles
                    );
                }
                if let Some(m) = &s.last {
                    let _ = writeln!(
                        out,
                        "  last cycle: mean={:e} rms={:e} max={:e} min={:e}",
                        m.mean, m.rms, m.max, m.min
                    );
                }
            }
        }
        out
    }
}

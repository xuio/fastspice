//! Loop / AC stability metrics of a frequency response (`fastspice analyze stability`): gain
//! crossover, phase margin, -180 deg (phase crossover) frequency, gain margin, and the -3 dB
//! bandwidth, peaking and Q of the closed loop (or of the response itself), per `.step` run.
//!
//! # Input
//!
//! An [`AcSet`]: per run the frequency axis and one complex trace, or the ratio of two traces
//! (loop gain `T = V(a) / V(b)`, e.g. a Middlebrook injection), optionally negated. The caller
//! (fs-cli) builds it from the complex AC plot of a raw; a frequency response analysis that
//! writes a complex plot over frequency is read the same way.
//!
//! # Definitions (stated, reproducible)
//!
//! * Magnitude `|H|` in dB (`20 log10`), phase `atan2(Im, Re)` in degrees.
//! * Phase unwrapping ([`unwrap_deg`]): anchored at the first point in (-180, 180]; every later
//!   step is the wrapped difference in (-180, 180] added on, so the phase is continuous. A step
//!   larger than [`COARSE_PHASE_DEG`] in magnitude makes a loud notice (the sweep is too coarse
//!   for an unambiguous unwrap there).
//! * Every crossing is interpolated linearly in `log10 f` on the Bode plot (dB or unwrapped
//!   degrees), the frequency as `10^x`; values at a crossing likewise.
//! * Loop input ([`InputKind::Loop`], default): the trace is the loop gain `T`, the closed loop is
//!   `T / (1 + T)` (instability at `T = -1`). Gain crossovers: `|T|` crosses 0 dB; the phase
//!   margin there is `PM = phase + 180` wrapped into (-180, 180]; the headline PM is the smallest
//!   over all crossovers. Phase crossovers: the unwrapped phase passes `-180 + 360 k` (any k,
//!   so independent of the unwrap branch); the gain margin there is `GM = -|T| dB`; the
//!   headline GM is the crossing with the smallest `|GM|`. `q_from_pm = sqrt(cos PM) / sin PM`
//!   (exact for the closed loop of a two-pole loop `T = K / (s (1 + s/p))`, defined for
//!   0 < PM <= 90).
//! * Response metrics (of `T / (1 + T)` for a loop input, of `H` for [`InputKind::Response`]):
//!   reference level = magnitude at the first point; `-3 dB` bandwidth = first downward crossing
//!   of `ref - drop` (drop default `10 log10 2` = 3.0103 dB, half power); peaking = max dB - ref
//!   (and its frequency); `q_from_peaking` = the Q of a second-order low-pass with that peak
//!   ratio `Mp`: `Q^2 = Mp (Mp + sqrt(Mp^2 - 1)) / 2` (no peak -> Q <= 0.707, not estimated).
//! * Verdict (`pass`) of a loop run: a gain crossover exists, PM >= `min_pm` and (no phase
//!   crossover in the sweep, or GM >= `min_gm`). A response run passes when it was computed.
//!
//! A quantity that cannot be computed is `null` with a notice saying why, never a guess.

use crate::json::{self, Obj};
use std::fmt::Write as _;

/// A phase step between neighbouring points above this (degrees, magnitude) makes a notice.
pub const COARSE_PHASE_DEG: f64 = 90.0;

/// Points this close to `--from` / `--to` (relative) are on them: far above the rounding of the
/// longest sweep, far below the distance of its points.
pub const LIMIT_SLACK: f64 = 1e-9;

/// A margin interpolated between points further apart than this (decades; a little more than an
/// octave) makes a notice: the phase of the points may look harmless there.
pub const WIDE_DECADES: f64 = 0.302;

/// Default bandwidth drop: half power, `10 log10 2` dB.
pub const HALF_POWER_DB: f64 = 3.010_299_956_639_812;

/// One run of an AC (frequency) plot.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AcRun {
    /// 1-based run index in the raw.
    pub step: usize,
    /// The `.step` label from the run's `.log`, when known.
    pub label: Option<String>,
    /// Frequency axis in Hz.
    pub f: Vec<f64>,
    /// The trace (numerator of a ratio), `[re, im]` per point.
    pub num: Vec<[f64; 2]>,
    /// The denominator trace of a ratio, `[re, im]` per point.
    pub den: Option<Vec<[f64; 2]>>,
    /// The trace of this run where a set holds several (one run per step and `.loopgain`
    /// probe); `None`: the options' signal.
    pub trace: Option<String>,
}

/// The runs a stability analysis reads.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AcSet {
    /// The raw (or deck) path as given; echoed in the JSON.
    pub source: String,
    pub runs: Vec<AcRun>,
}

/// What the trace is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum InputKind {
    /// A loop gain `T`: margins plus the closed loop `T / (1 + T)`.
    #[default]
    Loop,
    /// A closed-loop / filter response `H`: bandwidth, peaking, Q of `H`.
    Response,
}

impl InputKind {
    pub fn name(self) -> &'static str {
        match self {
            InputKind::Loop => "loop",
            InputKind::Response => "response",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct StabilityOptions {
    /// The trace (numerator), e.g. `V(a)`.
    pub signal: String,
    /// The denominator trace of a ratio, e.g. `V(b)`.
    pub denom: Option<String>,
    /// Use `-signal / denom`.
    pub negate: bool,
    pub input: InputKind,
    /// Frequency window in Hz (points inside it are used).
    pub from: Option<f64>,
    pub to: Option<f64>,
    /// Bandwidth drop below the reference level, dB (> 0).
    pub bw_drop_db: f64,
    /// Verdict thresholds: phase margin (deg) and gain margin (dB).
    pub min_pm: f64,
    pub min_gm: f64,
}

impl Default for StabilityOptions {
    fn default() -> Self {
        Self {
            signal: String::new(),
            denom: None,
            negate: false,
            input: InputKind::Loop,
            from: None,
            to: None,
            bw_drop_db: HALF_POWER_DB,
            min_pm: 0.0,
            min_gm: 0.0,
        }
    }
}

impl StabilityOptions {
    /// Checks the options (a usage error otherwise).
    pub fn validate(&self) -> Result<(), String> {
        if self.signal.is_empty() {
            return Err("no signal given (the loop gain or response trace)".into());
        }
        if !(self.bw_drop_db.is_finite() && self.bw_drop_db > 0.0) {
            return Err(format!("--bw-drop {}: need > 0 dB", self.bw_drop_db));
        }
        if !self.min_pm.is_finite() || !self.min_gm.is_finite() {
            return Err("--min-pm / --min-gm must be finite".into());
        }
        for v in [self.from, self.to].into_iter().flatten() {
            if v <= 0.0 {
                return Err(format!("--from / --to {v}: need a frequency > 0"));
            }
        }
        if let (Some(a), Some(b)) = (self.from, self.to) {
            if a >= b {
                return Err(format!("--from {a} must be below --to {b}"));
            }
        }
        Ok(())
    }

    /// The trace of one run as written in reports.
    fn run_trace(&self, own: Option<&str>) -> String {
        match own {
            Some(t) => format!("{}{t}", if self.negate { "-" } else { "" }),
            None => self.trace_name(),
        }
    }

    /// The analysed trace as written in reports: `V(a)`, `V(a)/V(b)`, `-V(a)/V(b)`.
    pub fn trace_name(&self) -> String {
        let mut s = String::new();
        if self.negate {
            s.push('-');
        }
        s.push_str(&self.signal);
        if let Some(d) = &self.denom {
            s.push('/');
            s.push_str(d);
        }
        s
    }
}

/// Complex division (Smith's algorithm: no overflow for large or small operands).
pub fn cdiv(a: [f64; 2], b: [f64; 2]) -> [f64; 2] {
    let [ar, ai] = a;
    let [br, bi] = b;
    if br.abs() >= bi.abs() {
        let r = bi / br;
        let d = br + bi * r;
        [(ar + ai * r) / d, (ai - ar * r) / d]
    } else {
        let r = br / bi;
        let d = br * r + bi;
        [(ar * r + ai) / d, (ai * r - ar) / d]
    }
}

/// Magnitude in dB.
pub fn mag_db(z: [f64; 2]) -> f64 {
    20.0 * fs_libm::log10(fs_libm::hypot(z[0], z[1]))
}

/// Phase in degrees, in (-180, 180].
pub fn phase_deg(z: [f64; 2]) -> f64 {
    let p = fs_libm::atan2(z[1], z[0]).to_degrees();
    if p <= -180.0 { p + 360.0 } else { p }
}

/// `d` wrapped into (-180, 180].
pub fn wrap180(d: f64) -> f64 {
    let mut d = d % 360.0;
    if d > 180.0 {
        d -= 360.0;
    } else if d <= -180.0 {
        d += 360.0;
    }
    d
}

/// Unwraps a wrapped phase sequence (degrees): the first point stays, each step is the wrapped
/// difference. Returns the unwrapped phase and the largest |step| with its index (the step from
/// point i-1 to i), for the coarse-sweep notice.
pub fn unwrap_deg(wrapped: &[f64]) -> (Vec<f64>, Option<(usize, f64)>) {
    let mut out = Vec::with_capacity(wrapped.len());
    let mut worst: Option<(usize, f64)> = None;
    for (i, &w) in wrapped.iter().enumerate() {
        if i == 0 {
            out.push(w);
            continue;
        }
        let d = wrap180(w - wrapped[i - 1]);
        if worst.is_none_or(|(_, m)| d.abs() > m.abs()) {
            worst = Some((i, d));
        }
        out.push(out[i - 1] + d);
    }
    (out, worst)
}

/// Crossing direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dir {
    Up,
    Down,
}

impl Dir {
    pub fn name(self) -> &'static str {
        match self {
            Dir::Up => "up",
            Dir::Down => "down",
        }
    }
}

/// Linear interpolation of `y` at `xq` in the interval `[i, i+1]`.
fn lerp(x: &[f64], y: &[f64], i: usize, xq: f64) -> f64 {
    let (x0, x1) = (x[i], x[i + 1]);
    if x1 == x0 {
        return y[i];
    }
    let t = (xq - x0) / (x1 - x0);
    y[i] + t * (y[i + 1] - y[i])
}

/// Every crossing of `y` through `level`: (interval index i, x of the crossing, direction).
/// A crossing lies in `[x_i, x_i+1]` when `y_i - level` and `y_i+1 - level` change sign
/// (`>= 0` counts as above, so a point exactly on the level is counted once).
pub fn crossings(x: &[f64], y: &[f64], level: f64) -> Vec<(usize, f64, Dir)> {
    let mut v = vec![];
    for i in 0..x.len().saturating_sub(1) {
        let (a, b) = (y[i] - level, y[i + 1] - level);
        let dir = if a < 0.0 && b >= 0.0 {
            Dir::Up
        } else if a >= 0.0 && b < 0.0 {
            Dir::Down
        } else {
            continue;
        };
        let xq = if b == a {
            x[i]
        } else {
            x[i] + (x[i + 1] - x[i]) * (a / (a - b))
        };
        v.push((i, xq, dir));
    }
    v
}

fn exp10(x: f64) -> f64 {
    fs_libm::pow(10.0, x)
}

/// A gain crossover (|T| = 0 dB).
#[derive(Debug, Clone, PartialEq)]
pub struct GainCrossing {
    pub freq: f64,
    pub dir: Dir,
    /// Unwrapped phase there, degrees.
    pub phase: f64,
    pub phase_margin: f64,
}

/// A phase crossover (unwrapped phase = -180 + 360 k).
#[derive(Debug, Clone, PartialEq)]
pub struct PhaseCrossing {
    pub freq: f64,
    /// The unwrapped phase level crossed (-180 + 360 k).
    pub phase: f64,
    pub gain_db: f64,
    pub gain_margin: f64,
}

/// Margins of a loop gain.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Loop {
    pub dc_gain_db: f64,
    pub dc_phase: f64,
    pub gain_crossings: Vec<GainCrossing>,
    pub phase_crossings: Vec<PhaseCrossing>,
    /// Index of the headline gain crossover (min PM) / phase crossover (min GM).
    pub pm_at: Option<usize>,
    pub gm_at: Option<usize>,
    pub q_from_pm: Option<f64>,
    /// The largest `|T|` of the sweep, dB.
    pub max_db: f64,
    /// Why the phase margin and its crossover are not given although |T| crosses 0 dB, and why
    /// the gain margin is not: the sweep is too coarse there.
    pub pm_open: Option<String>,
    pub gm_open: Option<String>,
    /// With `gm_open`: the gain margin is not below this.
    pub gm_low: Option<f64>,
}

impl Loop {
    /// Why there is no phase margin (no gain crossover in the sweep).
    pub fn no_crossover(&self) -> String {
        if self.max_db < 0.0 {
            format!(
                "the loop gain stays below 0 dB (largest {:.1} dB): the probe may not be in the \
                 loop, or the loop has another path around it",
                self.max_db
            )
        } else {
            "the loop gain never crosses 0 dB in the sweep: no crossover, no phase margin".into()
        }
    }
    pub fn phase_margin(&self) -> Option<f64> {
        self.pm_at.map(|i| self.gain_crossings[i].phase_margin)
    }
    pub fn crossover_freq(&self) -> Option<f64> {
        self.pm_at.map(|i| self.gain_crossings[i].freq)
    }
    pub fn gain_margin(&self) -> Option<f64> {
        self.gm_at.map(|i| self.phase_crossings[i].gain_margin)
    }
    pub fn phase_crossover_freq(&self) -> Option<f64> {
        self.gm_at.map(|i| self.phase_crossings[i].freq)
    }
}

/// Bandwidth / peaking / Q of a response.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Response {
    /// Magnitude at the first point, dB (the reference level).
    pub ref_db: f64,
    pub bw_freq: Option<f64>,
    pub peak_db: f64,
    pub peak_freq: f64,
    pub q_from_peaking: Option<f64>,
}

/// The result of one run.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RunStability {
    pub step: usize,
    pub label: Option<String>,
    /// [`AcRun::trace`].
    pub trace: Option<String>,
    /// Why the run could not be analysed (status `failed`).
    pub error: Option<String>,
    pub points: usize,
    pub f_min: Option<f64>,
    pub f_max: Option<f64>,
    pub loop_: Option<Loop>,
    pub response: Option<Response>,
    pub pass: bool,
    pub notices: Vec<String>,
}

/// The report of `fastspice analyze stability`.
#[derive(Debug, Clone, PartialEq)]
pub struct StabilityReport {
    pub source: String,
    pub options: StabilityOptions,
    pub runs: Vec<RunStability>,
}

/// Q of a second-order low-pass with peak ratio `mp` (> 1).
pub fn q_from_peak_ratio(mp: f64) -> f64 {
    (mp * (mp + (mp * mp - 1.0).sqrt()) / 2.0).sqrt()
}

/// `sqrt(cos PM) / sin PM` for 0 < PM <= 90 degrees.
pub fn q_from_phase_margin(pm_deg: f64) -> Option<f64> {
    if !(pm_deg > 0.0 && pm_deg <= 90.0) {
        return None;
    }
    let r = pm_deg.to_radians();
    let c = fs_libm::cos(r);
    let c = if c > 0.0 { c } else { 0.0 };
    Some(c.sqrt() / fs_libm::sin(r))
}

/// Bandwidth / peaking / Q of the magnitude curve `db` over `lf = log10 f`.
fn response_metrics(
    lf: &[f64],
    db: &[f64],
    drop: f64,
    what: &str,
    notes: &mut Vec<String>,
) -> Response {
    let ref_db = db[0];
    let mut pk = 0;
    for (i, &d) in db.iter().enumerate() {
        if d > db[pk] {
            pk = i;
        }
    }
    let peak_db = db[pk] - ref_db;
    let bw = crossings(lf, db, ref_db - drop)
        .into_iter()
        .find(|c| c.2 == Dir::Down)
        .map(|c| exp10(c.1));
    if bw.is_none() {
        notes.push(format!(
            "{what}: never drops {drop} dB below its level at the first point in the sweep: no bandwidth"
        ));
    }
    if pk + 1 == db.len() && pk > 0 {
        notes.push(format!(
            "{what}: the maximum is at the sweep end: peaking is a lower bound, Q not estimated"
        ));
    }
    let q = if peak_db > 0.0 && pk + 1 < db.len() {
        Some(q_from_peak_ratio(exp10(peak_db / 20.0)))
    } else {
        if peak_db <= 0.0 {
            notes.push(format!(
                "{what}: no peaking above the level at the first point: Q <= 0.707, not estimated"
            ));
        }
        None
    };
    Response {
        ref_db,
        bw_freq: bw,
        peak_db,
        peak_freq: exp10(lf[pk]),
        q_from_peaking: q,
    }
}

/// The interval of the sweep from point `i` on, in words.
fn between(lf: &[f64], i: usize) -> String {
    // six digits: the axis is a logarithm here
    let f = |x: f64| -> f64 { format!("{:.5e}", exp10(x)).parse().unwrap_or(f64::NAN) };
    format!("between {} and {} Hz", f(lf[i]), f(lf[i + 1]))
}

/// `coarse[i]`: the phase between the points i and i + 1 is ambiguous.
fn loop_metrics(
    lf: &[f64],
    db: &[f64],
    ph: &[f64],
    coarse: &[bool],
    h0: [f64; 2],
    notes: &mut Vec<String>,
) -> Loop {
    let mut l = Loop {
        dc_gain_db: db[0],
        dc_phase: ph[0],
        max_db: db.iter().fold(db[0], |m, &v| if v > m { v } else { m }),
        ..Loop::default()
    };
    if h0[0] < 0.0 && db[0] > 0.0 {
        notes.push(format!(
            "loop gain at the first point has phase {:.1} deg with |T| > 1: positive feedback, or the loop gain needs --negate",
            ph[0]
        ));
    }
    for (i, xq, dir) in crossings(lf, db, 0.0) {
        if coarse[i] {
            l.pm_open.get_or_insert_with(|| {
                format!(
                    "|T| crosses 0 dB {}, where the phase steps {:.0} deg from one point to the \
                     next: the sweep is too coarse to tell the phase margin",
                    between(lf, i),
                    (ph[i + 1] - ph[i]).abs()
                )
            });
            continue;
        }
        let phase = lerp(lf, ph, i, xq);
        l.gain_crossings.push(GainCrossing {
            freq: exp10(xq),
            dir,
            phase,
            phase_margin: wrap180(phase + 180.0),
        });
    }
    // the ambiguous interval with the largest gain (dB), which may hold the lowest margin
    let mut open: Option<(usize, f64)> = None;
    for i in 0..lf.len().saturating_sub(1) {
        // in an ambiguous interval the phase may cross -180 deg or not
        if coarse[i] {
            let hi = if db[i] > db[i + 1] { db[i] } else { db[i + 1] };
            if open.is_none_or(|o| hi > o.1) {
                open = Some((i, hi));
            }
            continue;
        }
        let (ka, kb) = (
            ((ph[i] + 180.0) / 360.0).floor(),
            ((ph[i + 1] + 180.0) / 360.0).floor(),
        );
        if ka == kb {
            continue;
        }
        // |step| <= 180 after unwrapping: exactly one boundary between the two points
        let level = 360.0 * if ka > kb { ka } else { kb } - 180.0;
        let (a, b) = (ph[i] - level, ph[i + 1] - level);
        let xq = if a == b {
            lf[i]
        } else {
            lf[i] + (lf[i + 1] - lf[i]) * (a / (a - b))
        };
        let g = lerp(lf, db, i, xq);
        l.phase_crossings.push(PhaseCrossing {
            freq: exp10(xq),
            phase: level,
            gain_db: g,
            gain_margin: -g,
        });
    }
    l.pm_at = (0..l.gain_crossings.len())
        .filter(|_| l.pm_open.is_none())
        .reduce(|a, b| {
            if l.gain_crossings[b].phase_margin < l.gain_crossings[a].phase_margin {
                b
            } else {
                a
            }
        });
    l.gm_at = (0..l.phase_crossings.len()).reduce(|a, b| {
        // the lowest, not the one nearest to 0 dB: a crossing far above 0 dB is a loop that
        // is at best conditionally stable, whatever margin follows
        if l.phase_crossings[b].gain_margin < l.phase_crossings[a].gain_margin {
            b
        } else {
            a
        }
    });
    // only an interval that may hold a smaller margin than the one found leaves it open
    let found = l.gain_margin();
    if let Some((i, hi)) = open.filter(|o| found.is_none_or(|g| -o.1 < g)) {
        l.gm_open = Some(format!(
            "the phase steps {:.0} deg {}: the sweep is too coarse to tell whether it crosses \
             -180 deg there",
            (ph[i + 1] - ph[i]).abs(),
            between(lf, i)
        ));
        l.gm_at = None;
        l.gm_low = Some(-hi);
    }
    for f in [l.crossover_freq(), l.phase_crossover_freq()] {
        let Some(x) = f.map(fs_libm::log10) else {
            continue;
        };
        let wide = |i: &usize| lf[*i] < x && x < lf[*i + 1] && lf[*i + 1] - lf[*i] > WIDE_DECADES;
        if let Some(i) = (0..lf.len().saturating_sub(1)).find(wide) {
            let m = format!(
                "few points: a margin is interpolated {}, more than an octave apart; use a finer \
                 sweep",
                between(lf, i)
            );
            if !notes.contains(&m) {
                notes.push(m);
            }
        }
    }
    match l.pm_at {
        None => notes.push(l.pm_open.clone().unwrap_or_else(|| l.no_crossover())),
        Some(i) => {
            let c = &l.gain_crossings[i];
            if (c.phase + 180.0).abs() > 180.0 {
                notes.push(format!(
                    "unwrapped phase at the crossover is {:.1} deg (beyond one turn): the phase margin is the wrapped distance to -180, check the Nyquist plot",
                    c.phase
                ));
            }
            l.q_from_pm = q_from_phase_margin(c.phase_margin);
            if l.q_from_pm.is_none() {
                notes.push(format!(
                    "phase margin {:.2} deg is outside (0, 90]: Q from the phase margin not estimated",
                    c.phase_margin
                ));
            }
        }
    }
    let of_sign = |s: bool| l.phase_crossings.iter().any(|c| (c.gain_margin < 0.0) == s);
    if of_sign(true) && of_sign(false) {
        let all: Vec<String> = (l.phase_crossings.iter())
            .map(|c| format!("{:.1} dB at {:.4e} Hz", c.gain_margin, c.freq))
            .collect();
        notes.push(format!(
            "the phase crosses -180 deg above and below 0 dB; gain margins {}: the lowest counts. A \
             loop like this is stable only within a range of gain (conditionally stable) or not \
             at all: check the Nyquist plot",
            all.join(", ")
        ));
    }
    if let Some(m) = &l.gm_open {
        notes.push(m.clone());
    } else if l.gm_at.is_none() {
        notes.push(
            "the phase never reaches -180 deg (mod 360) in the sweep: no gain margin within it"
                .into(),
        );
    }
    l
}

fn analyze_run(r: &AcRun, o: &StabilityOptions) -> RunStability {
    let mut out = RunStability {
        step: r.step,
        label: r.label.clone(),
        trace: r.trace.clone(),
        ..RunStability::default()
    };
    let fail = |mut out: RunStability, e: String| {
        out.notices.push(e.clone());
        out.error = Some(e);
        out.pass = false;
        out
    };
    let n = r.f.len();
    if r.num.len() != n || r.den.as_ref().is_some_and(|d| d.len() != n) {
        return fail(out, "trace length differs from the frequency axis".into());
    }
    let idx: Vec<usize> = (0..n)
        .filter(|&i| {
            // the axis is a running sum or product: a point meant to be ON a limit is inside,
            // whatever its last digits
            o.from.is_none_or(|a| r.f[i] >= a - LIMIT_SLACK * a.abs())
                && o.to.is_none_or(|b| r.f[i] <= b + LIMIT_SLACK * b.abs())
        })
        .collect();
    out.points = idx.len();
    if idx.len() < 2 {
        return fail(
            out,
            format!(
                "{} point(s) in the frequency window: need at least 2",
                idx.len()
            ),
        );
    }
    let f: Vec<f64> = idx.iter().map(|&i| r.f[i]).collect();
    if let Some(k) = f.iter().position(|v| !(v.is_finite() && *v > 0.0)) {
        return fail(
            out,
            format!(
                "frequency point {} is {:e}: need finite > 0 Hz (an AC sweep)",
                idx[k], f[k]
            ),
        );
    }
    if let Some(k) = f.windows(2).position(|w| w[1] <= w[0]) {
        return fail(
            out,
            format!(
                "frequency does not increase at point {} ({:e} -> {:e})",
                idx[k] + 1,
                f[k],
                f[k + 1]
            ),
        );
    }
    out.f_min = Some(f[0]);
    out.f_max = Some(f[f.len() - 1]);
    let name = o.run_trace(r.trace.as_deref());
    let mut h = Vec::with_capacity(f.len());
    for (k, &i) in idx.iter().enumerate() {
        let a = r.num[i];
        let mut z = match &r.den {
            Some(d) => {
                let b = d[i];
                if b[0] == 0.0 && b[1] == 0.0 {
                    return fail(out, format!("denominator is 0 at {:e} Hz", f[k]));
                }
                cdiv(a, b)
            }
            None => a,
        };
        if o.negate {
            z = [-z[0], -z[1]];
        }
        if !(z[0].is_finite() && z[1].is_finite()) {
            return fail(out, format!("{name} is not finite at {:e} Hz", f[k]));
        }
        if z[0] == 0.0 && z[1] == 0.0 {
            return fail(
                out,
                format!(
                    "{name} is 0 at {:e} Hz (no magnitude in dB, no phase){}",
                    f[k],
                    if o.input == InputKind::Loop {
                        "; a loop gain of 0: the probe may not be in the loop"
                    } else {
                        ""
                    }
                ),
            );
        }
        h.push(z);
    }
    let lf: Vec<f64> = f.iter().map(|&v| fs_libm::log10(v)).collect();
    let db: Vec<f64> = h.iter().map(|&z| mag_db(z)).collect();
    let wrapped: Vec<f64> = h.iter().map(|&z| phase_deg(z)).collect();
    let (ph, worst) = unwrap_deg(&wrapped);
    if let Some((i, d)) = worst {
        if d.abs() > COARSE_PHASE_DEG {
            out.notices.push(format!(
                "phase of {name} steps {d:.1} deg between {:e} and {:e} Hz: sweep too coarse for an unambiguous unwrap there",
                f[i - 1],
                f[i]
            ));
        }
    }
    match o.input {
        InputKind::Loop => {
            let coarse: Vec<bool> = (ph.windows(2))
                .map(|w| (w[1] - w[0]).abs() > COARSE_PHASE_DEG)
                .collect();
            let l = loop_metrics(&lf, &db, &ph, &coarse, h[0], &mut out.notices);
            // closed loop T / (1 + T)
            let mut cdb = Vec::with_capacity(h.len());
            for (k, &t) in h.iter().enumerate() {
                let d = [1.0 + t[0], t[1]];
                if d[0] == 0.0 && d[1] == 0.0 {
                    out.notices.push(format!(
                        "T = -1 at {:e} Hz: the closed loop has a pole on the axis, no closed-loop metrics",
                        f[k]
                    ));
                    cdb.clear();
                    break;
                }
                cdb.push(mag_db(cdiv(t, d)));
            }
            if !cdb.is_empty() {
                out.response = Some(response_metrics(
                    &lf,
                    &cdb,
                    o.bw_drop_db,
                    "closed loop",
                    &mut out.notices,
                ));
            }
            // an undecided margin is not a good one
            out.pass = l.phase_margin().is_some_and(|pm| pm >= o.min_pm)
                && (l.gain_margin().or(l.gm_low)).is_none_or(|gm| gm >= o.min_gm);
            out.loop_ = Some(l);
        }
        InputKind::Response => {
            out.response = Some(response_metrics(
                &lf,
                &db,
                o.bw_drop_db,
                &name,
                &mut out.notices,
            ));
            out.pass = true;
        }
    }
    out
}

/// Runs the stability analysis on every run of `set`.
pub fn analyze(set: &AcSet, o: &StabilityOptions) -> StabilityReport {
    StabilityReport {
        source: set.source.clone(),
        options: o.clone(),
        runs: set.runs.iter().map(|r| analyze_run(r, o)).collect(),
    }
}

fn opt_min_by(
    runs: &[RunStability],
    f: impl Fn(&RunStability) -> Option<f64>,
) -> Option<(f64, usize)> {
    runs.iter()
        .filter_map(|r| f(r).map(|v| (v, r.step)))
        .reduce(|a, b| if b.0 < a.0 { b } else { a })
}

impl StabilityReport {
    /// Every run passes (see the module docs).
    pub fn all_pass(&self) -> bool {
        !self.runs.is_empty() && self.runs.iter().all(|r| r.pass)
    }

    /// Every notice, run-prefixed when there is more than one run.
    pub fn notices(&self) -> Vec<String> {
        let (steps, probes) = (self.several_steps(), self.several_traces());
        let mut v = vec![];
        for r in &self.runs {
            let mut at = String::new();
            if steps {
                let _ = write!(at, "run {}: ", r.step);
            }
            if probes {
                let _ = write!(at, "{}: ", self.options.run_trace(r.trace.as_deref()));
            }
            v.extend(r.notices.iter().map(|n| format!("{at}{n}")));
        }
        v
    }

    /// The runs cover more than one `.step` run.
    fn several_steps(&self) -> bool {
        self.runs.windows(2).any(|w| w[0].step != w[1].step)
    }

    /// The runs cover more than one trace.
    fn several_traces(&self) -> bool {
        self.runs.windows(2).any(|w| w[0].trace != w[1].trace)
    }

    fn summary_json(&self) -> String {
        let loop_in = self.options.input == InputKind::Loop;
        let failed = self.runs.iter().filter(|r| r.error.is_some()).count();
        let pm = opt_min_by(&self.runs, |r| {
            r.loop_.as_ref().and_then(Loop::phase_margin)
        });
        let gm = opt_min_by(&self.runs, |r| r.loop_.as_ref().and_then(Loop::gain_margin));
        let fc_min = opt_min_by(&self.runs, |r| {
            r.loop_.as_ref().and_then(Loop::crossover_freq)
        });
        let fc_max = opt_min_by(&self.runs, |r| {
            r.loop_.as_ref().and_then(Loop::crossover_freq).map(|v| -v)
        });
        let bw_min = opt_min_by(&self.runs, |r| r.response.as_ref().and_then(|x| x.bw_freq));
        let pk_max = opt_min_by(&self.runs, |r| r.response.as_ref().map(|x| -x.peak_db));
        let mut s = Obj::new()
            .int("runs", self.runs.len())
            .int("failed_runs", failed);
        if loop_in {
            s = s
                .opt("worst_phase_margin", pm.map(|p| p.0))
                .raw(
                    "worst_phase_margin_step",
                    pm.map_or_else(|| "null".into(), |p| p.1.to_string()),
                )
                .opt("worst_gain_margin", gm.map(|p| p.0))
                .raw(
                    "worst_gain_margin_step",
                    gm.map_or_else(|| "null".into(), |p| p.1.to_string()),
                )
                .opt("min_crossover_freq", fc_min.map(|p| p.0))
                .opt("max_crossover_freq", fc_max.map(|p| -p.0));
        }
        s.opt("min_bw_freq", bw_min.map(|p| p.0))
            .opt("max_peak_db", pk_max.map(|p| -p.0))
            .bool("all_pass", self.all_pass())
            .finish()
    }

    /// The JSON document (`fastspice-analysis-1`, kind `stability`).
    pub fn json(&self) -> String {
        let o = &self.options;
        let options = Obj::new()
            .str("signal", &o.signal)
            .opt_str("denom", o.denom.as_deref())
            .bool("negate", o.negate)
            .str("trace", &o.trace_name())
            .str("input", o.input.name())
            .opt("from", o.from)
            .opt("to", o.to)
            .num("bw_drop_db", o.bw_drop_db)
            .num("min_pm", o.min_pm)
            .num("min_gm", o.min_gm)
            .str("interp", "linear_in_log10_f")
            .str("unwrap", "first_point_in_(-180,180]")
            .finish();
        let runs = json::arr(self.runs.iter().map(|r| {
            let mut ob = Obj::new()
                .int("step", r.step)
                .opt_str("label", r.label.as_deref())
                .str("status", if r.error.is_some() { "failed" } else { "ok" })
                .opt_str("error", r.error.as_deref())
                .str("signal", &o.run_trace(r.trace.as_deref()))
                .int("points", r.points)
                .opt("f_min", r.f_min)
                .opt("f_max", r.f_max);
            if o.input == InputKind::Loop {
                ob = ob.raw(
                    "loop",
                    r.loop_.as_ref().map_or_else(|| "null".into(), loop_json),
                );
            }
            let key = if o.input == InputKind::Loop {
                "closed_loop"
            } else {
                "response"
            };
            ob.raw(
                key,
                r.response
                    .as_ref()
                    .map_or_else(|| "null".into(), response_json),
            )
            .bool("pass", r.pass)
            .raw("notices", json::arr(r.notices.iter().map(|n| json::str(n))))
            .finish()
        }));
        Obj::new()
            .str("format", crate::FORMAT)
            .str("kind", "stability")
            .str("source", &self.source)
            .raw("options", options)
            .raw("runs", runs)
            .raw("summary", self.summary_json())
            .finish()
    }

    /// `.meas`-style lines, per run under a `.step` header when the raw has several runs.
    pub fn meas_lines(&self) -> String {
        let mut out = String::new();
        let multi = self.several_steps();
        let mut step = None;
        for r in &self.runs {
            let t = self.options.run_trace(r.trace.as_deref());
            let line = |out: &mut String, name: &str, v: Option<f64>| {
                let _ = match v {
                    Some(v) => writeln!(out, "{name}({t})={v:e}"),
                    None => writeln!(out, "{name}({t}): not found"),
                };
            };
            if multi && step.replace(r.step) != Some(r.step) {
                let _ = match &r.label {
                    Some(l) => writeln!(out, ".step {l}"),
                    None => writeln!(out, ".step run {}", r.step),
                };
            }
            if let Some(e) = &r.error {
                let _ = writeln!(out, "stability({t}): FAILED: {e}");
                continue;
            }
            if let Some(l) = &r.loop_ {
                let or_open = |out: &mut String, name: &str, v, open: &Option<String>| {
                    if open.is_some() {
                        let _ = writeln!(out, "{name}({t}): not decided (sweep too coarse)");
                    } else {
                        line(out, name, v);
                    }
                };
                or_open(&mut out, "crossover_freq", l.crossover_freq(), &l.pm_open);
                or_open(&mut out, "phase_margin", l.phase_margin(), &l.pm_open);
                let (f, g) = (l.phase_crossover_freq(), l.gain_margin());
                or_open(&mut out, "phase_crossover_freq", f, &l.gm_open);
                or_open(&mut out, "gain_margin", g, &l.gm_open);
                line(&mut out, "q_from_pm", l.q_from_pm);
            }
            if let Some(x) = &r.response {
                line(&mut out, "bw_freq", x.bw_freq);
                line(&mut out, "peak_db", Some(x.peak_db));
                line(&mut out, "peak_freq", Some(x.peak_freq));
                line(&mut out, "q_from_peaking", x.q_from_peaking);
            }
            if r.loop_.is_some() {
                let _ = writeln!(out, "pass({t})={}", r.pass);
            }
        }
        out
    }
}

fn loop_json(l: &Loop) -> String {
    let gc = json::arr(l.gain_crossings.iter().map(|c| {
        Obj::new()
            .num("freq", c.freq)
            .str("direction", c.dir.name())
            .num("phase", c.phase)
            .num("phase_margin", c.phase_margin)
            .finish()
    }));
    let pc = json::arr(l.phase_crossings.iter().map(|c| {
        Obj::new()
            .num("freq", c.freq)
            .num("phase", c.phase)
            .num("gain_db", c.gain_db)
            .num("gain_margin", c.gain_margin)
            .finish()
    }));
    Obj::new()
        .opt("crossover_freq", l.crossover_freq())
        .opt("phase_margin", l.phase_margin())
        .opt(
            "phase_at_crossover",
            l.pm_at.map(|i| l.gain_crossings[i].phase),
        )
        .opt("phase_crossover_freq", l.phase_crossover_freq())
        .opt("gain_margin", l.gain_margin())
        .num("dc_gain_db", l.dc_gain_db)
        .num("dc_phase", l.dc_phase)
        .opt("q_from_pm", l.q_from_pm)
        .raw("gain_crossovers", gc)
        .raw("phase_crossovers", pc)
        .finish()
}

fn response_json(x: &Response) -> String {
    Obj::new()
        .num("ref_db", x.ref_db)
        .opt("bw_freq", x.bw_freq)
        .num("peak_db", x.peak_db)
        .num("peak_freq", x.peak_freq)
        .opt("q_from_peaking", x.q_from_peaking)
        .finish()
}

#[cfg(test)]
#[path = "stability_tests.rs"]
mod tests;

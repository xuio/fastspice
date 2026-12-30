//! `.meas` evaluation on in-memory data: a port `Env` +
//! `Evaluator` (semantics verified against LTspice 17.2.4; see the module docs of [`super`]).
//!
//! Operation order is explicit and fixed: interpolation as numpy's `interp`
//! (`slope*(x - x0) + y0`, the last sample `<= x` as the left end), end-segment extrapolation as
//! meas.py `_interp`, crossings `x0 + (-a/(b - a))*(x1 - x0)`, Simpson per segment
//! `(dx/6)*((y0 + 4*ym) + y1)`, and every sum a left fold in point order (meas.py's `np.sum` is
//! pairwise; the difference is rounding-level and documented in MEAS notes).

use std::collections::HashMap;

use super::expr::{Node, parse};
use super::parse::{Cond, Edge, MeasOp, MeasSpec};
use super::sort::{Card, Names, Sort};
use super::value::*;
use crate::plot::{AnalysisKind, C64, Column, Plot};
use crate::si::si_value;

/// A measurement value.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Num {
    R(f64),
    C(C64),
}

impl Num {
    pub fn re(self) -> f64 {
        match self {
            Num::R(x) => x,
            Num::C(z) => z.re,
        }
    }
    pub fn to_c(self) -> C64 {
        match self {
            Num::R(x) => C64::real(x),
            Num::C(z) => z,
        }
    }
    fn to_v(self) -> V {
        match self {
            Num::R(x) => V::R(x),
            Num::C(z) => V::C(z),
        }
    }
}

/// Why a measurement FAILs (LTspice prints `Measurement "x" FAIL'ed`).
#[derive(Clone, Debug, PartialEq)]
pub enum FailReason {
    NoCrossing,
    CountNotReached,
    OutOfRange,
    /// FIND/DERIV without AT or WHEN: LTspice prints "Error: FIND can not be evaluated over an
    /// interval." instead of a FAIL line; dependents FAIL.
    Interval,
    /// A referenced measurement failed.
    Dependent(String),
    /// A spelling LTspice's .meas does not accept (`&& || !=`): FAIL'ed (probes syn_m_*).
    Syntax(String),
    /// A probed vector that is not in the data (e.g. `V(clk)` of a node inside a subcircuit):
    /// LTspice FAILs the measurement (public probe tests/decks/meas/novec.net,
    /// LTspice 17.2.4). The job layer also names the vector on stderr.
    NoVector(String),
}

/// A parse error as LTspice reports it.
fn parse_stop(e: String) -> Stop {
    match e.strip_prefix(super::expr::LT_FAIL) {
        Some(m) => Stop::Fail(FailReason::Syntax(m.to_string())),
        None => Stop::Error(e),
    }
}

/// A measurement that does not produce a value.
#[derive(Clone, Debug, PartialEq)]
pub enum Stop {
    Fail(FailReason),
    /// The form cannot be evaluated (unsupported, unknown name or vector, syntax).
    Error(String),
}

fn err<T>(m: impl Into<String>) -> Result<T, Stop> {
    Err(Stop::Error(m.into()))
}
fn fail<T>(r: FailReason) -> Result<T, Stop> {
    Err(Stop::Fail(r))
}
fn verr(r: Result<V, String>) -> Result<V, Stop> {
    r.map_err(Stop::Error)
}

/// How the operands of a `max`, `min`, `limit` or comparison are ordered when one of them is a
/// complex number of an `.ac` or `.hb` card.
struct Order {
    /// By magnitude (a signal is among them), else by the real part with its sign.
    mag: bool,
    /// `.hb`: the lines at 0 Hz are mean values, real numbers with a sign.
    dc: Vec<bool>,
}

impl Order {
    fn key(&self, i: usize, z: C64) -> f64 {
        if self.mag && !self.dc.get(i).copied().unwrap_or(false) {
            z.abs()
        } else {
            z.re
        }
    }

    /// The larger (`max`) or smaller operand as it is; the first of equal ones, and a NaN.
    fn pick(&self, a: &V, b: &V, max: bool) -> Result<V, String> {
        select_by(a, b, |i, x, y| {
            let (p, q) = (self.key(i, x), self.key(i, y));
            p.is_nan() || if max { p >= q } else { p <= q }
        })
    }

    /// The operand as the number that is compared.
    fn number(&self, v: &V) -> V {
        match v {
            V::R(_) | V::RA(_) if !self.mag => v.clone(),
            V::R(_) | V::C(_) => V::R(self.key(0, v.c_at(0))),
            _ => V::RA(
                (0..v.len().unwrap_or(1))
                    .map(|i| self.key(i, v.c_at(i)))
                    .collect(),
            ),
        }
    }
}

/// No level of a number other than 0 comes near it (the smallest double has -6460 dB); an exact 0
/// has -1e308 or no number, also after a factor.
const NO_LEVEL: f64 = 1e200;

const NONE: &str = "the signal is exactly 0 at a point, its level minus infinity; FROM and TO can \
     leave that point out";
const LEFT_OUT: &str = "without the points at which the signal is exactly 0 (level minus infinity)";
const TAKEN: &str = "with a point at which the signal is exactly 0: its level is minus infinity and \
     counts as -1e308 here; FROM and TO can leave it out";

/// The sample is the infinite level of an exact 0, or was interpolated beside one.
fn no_level(z: C64) -> bool {
    z.re.is_nan() || z.re.abs() > NO_LEVEL
}

/// A level for a notice.
fn level_text(x: f64) -> String {
    match no_level(C64::real(x)) {
        true if x > 0.0 => "infinity (the signal is exactly 0 there)".into(),
        true => "minus infinity (the signal is exactly 0 there)".into(),
        false => crate::fmt::g6(x),
    }
}

/// Result of one measurement, with the abscissae LTspice prints next to it.
#[derive(Clone, Debug, PartialEq)]
pub struct MeasResult {
    /// Lower-case name.
    pub name: String,
    pub value: Result<Num, Stop>,
    /// FIND/DERIV point (AT or WHEN crossing).
    pub at: Option<f64>,
    /// Range start (FROM, TRIG) and end (TO, TARG).
    pub from: Option<f64>,
    pub to: Option<f64>,
    /// The abscissae the value is decided at (never printed; the Def Con notice,
    /// G6): the MAX/MIN extremum sample, both PP extremum samples, the WHEN crossing or AT
    /// point of WHEN/FIND/DERIV, the TRIG/TARG crossings. Empty for AVG/RMS/INTEG/PARAM.
    pub decided: Vec<f64>,
    /// Numbers of a `.meas hb` function that the pass over all steps reads ([`super::hb::across`]).
    pub parts: Vec<f64>,
}

/// A `.param` definition visible to `.meas` expressions.
#[derive(Clone, Debug, PartialEq)]
pub enum ParamDef {
    /// LTspice expression text (evaluated lazily, may reference other parameters).
    Text(String),
    Value(f64),
}

/// The power into an element: the sum of `sign * V * I` over voltage column, current column and
/// sign.
pub type PowerTerms = Vec<(String, String, f64)>;

/// Names visible to `.meas` besides the measurements: parameters (incl. the swept values of
/// the current `.step` point and `temp`), `.func` definitions and probe aliases.
#[derive(Clone, Debug, Default)]
pub struct MeasEnv {
    pub params: Vec<(String, ParamDef)>,
    /// name, argument names, body text
    pub funcs: Vec<(String, Vec<String>, String)>,
    /// LTspice probe text (lower case, e.g. `i(r1)`) -> column name.
    pub probe_map: Vec<(String, String)>,
    /// `P(name)` on a `.hb` result, by the element's name in lower case.
    pub powers: Vec<(String, PowerTerms)>,
}

/// What `.meas` takes on a `.hb` result.
const HB_FORM: &str = "a .hb result takes only FIND expression AT=frequency (one line of the \
                       spectrum, 0 = mean value) and THD, GAIN, DBM, IP3, IP2, P1DB";

/// The plots available to `.meas`, by analysis.
#[derive(Clone, Copy, Debug, Default)]
pub struct Plots<'a> {
    pub tran: Option<&'a Plot>,
    pub ac: Option<&'a Plot>,
    pub dc: Option<&'a Plot>,
    pub op: Option<&'a Plot>,
    pub noise: Option<&'a Plot>,
    pub tf: Option<&'a Plot>,
    pub hb: Option<&'a Plot>,
}

impl<'a> Plots<'a> {
    pub fn get(&self, k: AnalysisKind) -> Option<&'a Plot> {
        match k {
            AnalysisKind::Tran => self.tran,
            AnalysisKind::Ac => self.ac,
            AnalysisKind::Dc => self.dc,
            AnalysisKind::Op => self.op,
            AnalysisKind::Noise => self.noise,
            AnalysisKind::Tf => self.tf,
            AnalysisKind::Hb => self.hb,
        }
    }
    pub fn set(&mut self, p: &'a Plot) {
        match p.kind {
            AnalysisKind::Tran => self.tran = Some(p),
            AnalysisKind::Ac => self.ac = Some(p),
            AnalysisKind::Dc => self.dc = Some(p),
            AnalysisKind::Op => self.op = Some(p),
            AnalysisKind::Noise => self.noise = Some(p),
            AnalysisKind::Tf => self.tf = Some(p),
            AnalysisKind::Hb => self.hb = Some(p),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Ctx<'p> {
    /// No waveform: probes are errors, `time` is not a name.
    Scalar,
    Plot(&'p Plot),
    /// Segment midpoints: every probe is linearly interpolated at `mids`.
    Mid(&'p Plot, &'p [f64]),
}

impl<'p> Ctx<'p> {
    fn x(&self) -> Option<&'p [f64]> {
        match *self {
            Ctx::Scalar => None,
            Ctx::Plot(p) => Some(p.x()),
            Ctx::Mid(_, m) => Some(m),
        }
    }
}

#[derive(Clone, Debug)]
enum State {
    Pending,
    Busy,
    Done(Num),
    Failed(FailReason),
    Error(String),
}

/// What the evaluation has to say about each measurement; no value depends on it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MeasNotes {
    pub spikes: Vec<Vec<SwSpike>>,
    /// What was ordered by magnitude ([`crate::log::order_notices`]).
    pub order: Vec<Option<String>>,
}

/// Evaluate measurements in deck order (PARAM forward references resolve on demand).
pub fn evaluate(specs: &[MeasSpec], plots: Plots<'_>, env: &MeasEnv) -> Vec<MeasResult> {
    evaluate_spikes(specs, plots, env, SpikeCx::default()).0
}

/// switch-spike notice (output only; [`switch_spike`]): a transient MAX/MIN/PP extremum
/// sample that sits in the fast transient right after a hard S/W switch flip.
#[derive(Clone, Debug, PartialEq)]
pub struct SwSpike {
    /// The extremum sample and its value.
    pub x: f64,
    pub value: f64,
    /// The end of the accepted step that crossed the flip (the first point after it) and the
    /// window length after it.
    pub t_flip: f64,
    pub window: f64,
    /// The best value of the measured interval outside the flip step and the window.
    pub rest: f64,
}

/// The switch flips of a transient for [`switch_spike`]: `[t_p, t_f, h_ref]` per accepted point
/// at which a hard S/W switch changed state (ascending), and the `fs_swloc` jump step (0: the
/// location was not in force).
#[derive(Clone, Copy, Debug, Default)]
pub struct SpikeCx<'a> {
    pub flips: &'a [[f64; 3]],
    pub hj: f64,
}

/// switch-spike rule (output only, never changes a value). The extremum sample `xs[i]`
/// (value `ys[i]`, `max`: a maximum, else a minimum) of a transient MAX/MIN/PP is in a
/// switch-closure spike when all of these hold:
/// 1. *window*: the last flip `[t_p, t_f, h_ref]` with `t_f <= x` has `x <= t_f + w`, where `w`
///    is the step resolution around the flip: `h_ref` (the largest of the flip step and the two
///    accepted steps before it), or, for a flip that `fs_swloc` located (`t_f - t_p <= hj`),
///    the jump step `hj` (the floor window, where steps are not error-controlled);
/// 2. *decay*: by `t_f + w` the waveform has come back from the extremum by at least
///    `SWSPIKE_DECAY` of the excursion from its value at `t_p` (`|y_x - y_e| >= SWSPIKE_DECAY *
///    |y_x - y_p| > 0`): a jump that stays (a load switched in) is no spike;
/// 3. *material*: the extremum beats every sample outside `(t_p, t_f + w]` by at least
///    `SWSPIKE_MATERIAL` of the interval's range (`max - min`).
///
/// Values at `t_p` and `t_f + w` are linearly interpolated (clamped to the interval). Such a
/// spike is faster than the step that resolves it, so the extremum depends on the time step.
pub fn switch_spike(
    cx: SpikeCx<'_>,
    xs: &[f64],
    ys: &[f64],
    i: usize,
    max: bool,
) -> Option<SwSpike> {
    use fs_spec::guards::{SWSPIKE_DECAY, SWSPIKE_MATERIAL};
    let (&x, &y) = (xs.get(i)?, ys.get(i)?);
    let k = cx.flips.partition_point(|f| f[1] <= x);
    let [tp, tf, href] = *cx.flips.get(k.checked_sub(1)?)?;
    let w = if cx.hj > 0.0 && tf - tp <= cx.hj * (1.0 + 1e-9) {
        cx.hj
    } else {
        href
    };
    let te = tf + w;
    if !(x <= te && y.is_finite()) {
        return None;
    }
    let (yp, ye) = (np_interp(tp, xs, ys), np_interp(te, xs, ys));
    let exc = (y - yp).abs();
    if !(exc > 0.0 && (y - ye).abs() >= SWSPIKE_DECAY * exc) {
        return None;
    }
    let sgn = if max { 1.0 } else { -1.0 };
    let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
    let mut rest = f64::NAN;
    for (&t, &v) in xs.iter().zip(ys) {
        if !v.is_finite() {
            continue;
        }
        lo = fs_spec::fmin(lo, v);
        hi = fs_spec::fmax(hi, v);
        if (t <= tp || t > te) && (rest.is_nan() || sgn * v > sgn * rest) {
            rest = v;
        }
    }
    if rest.is_nan() {
        // the window covers the interval: the values at its ends stand for the rest
        rest = if sgn * yp > sgn * ye { yp } else { ye };
    }
    let range = hi - lo;
    (range > 0.0 && sgn * (y - rest) >= SWSPIKE_MATERIAL * range).then_some(SwSpike {
        x,
        value: y,
        t_flip: tf,
        window: w,
        rest,
    })
}

/// [`evaluate`] with the switch flips of the transient: also the [`MeasNotes`] (the results are
/// the same as [`evaluate`]'s).
pub fn evaluate_spikes(
    specs: &[MeasSpec],
    plots: Plots<'_>,
    env: &MeasEnv,
    cx: SpikeCx<'_>,
) -> (Vec<MeasResult>, MeasNotes) {
    // a .dc sweep that runs downwards (`.dc V1 5 1 -1`) is measured on its points in ascending
    // order; crossings, PARAM's last point and the default FROM/TO keep the sweep order (W5,
    // LTspice 17.2.4 gives the same AVG/MAX/FIND/DERIV on `.dc V1 5 1 -1` as on
    // `.dc V1 1 5 1`, and INTEG from 5 to 1 = -INTEG from 1 to 5; probe tests/decks/meas/dc_desc)
    let rev = plots.dc.filter(|p| p.descending()).map(Plot::reversed);
    let mut asc = plots;
    if let Some(r) = &rev {
        asc.dc = Some(r);
    }
    let mut ev = Evaluator::new(specs, asc, env);
    ev.orig = plots;
    ev.spike_cx = cx;
    for i in 0..specs.len() {
        let _ = ev.lookup_index(i);
    }
    // a name that stands twice speaks once
    let at: Vec<usize> = specs.iter().map(|s| ev.index[&s.key()]).collect();
    let notes = MeasNotes {
        spikes: (at.iter().map(|&i| std::mem::take(&mut ev.spikes[i]))).collect(),
        order: (at.iter().map(|&i| ev.notes[i].take())).collect(),
    };
    (ev.results(), notes)
}

/// Evaluate an expression with parameters and `.func`s only (no measurements, no waveforms),
/// as LTspice does for `{...}` groups in `.meas` cards ([`super::braces`]).
pub fn eval_param_expr(text: &str, env: &MeasEnv) -> Result<f64, String> {
    let mut ev = Evaluator::new(&[], Plots::default(), env);
    ev.deg = false;
    ev.params_first = true;
    match ev.scalar(text) {
        Ok(v) => Ok(v.re_at(0)),
        Err(Stop::Error(e)) => Err(e),
        Err(Stop::Fail(r)) => Err(format!("{r:?}")),
    }
}

/// An item of a `.print hb` card.
pub(crate) struct Item {
    pub value: V,
    /// A power `P(name)`.
    pub power: bool,
    /// A value in dB or a logarithm: what the logarithms in it were taken of, line by line.
    pub log_of: Vec<Vec<f64>>,
    /// What was ordered by magnitude in it.
    pub note: Option<String>,
}

/// The items of a `.print hb` card on the spectrum `plot`.
pub(crate) fn evaluate_items(
    items: &[String],
    plot: &Plot,
    env: &MeasEnv,
) -> Vec<Result<Item, String>> {
    let mut plots = Plots::default();
    plots.set(plot);
    let mut ev = Evaluator::new(&[], plots, env);
    ev.by_order = true;
    let one = |text: &String| {
        ev.cur_note = None;
        let n = parse(text)?;
        let power = ev.power_of(&n).is_some();
        let level = ev.sort_of(&n) == Sort::Level;
        ev.log_of.clear();
        match ev.eval(&n, Ctx::Plot(plot)) {
            Ok(value) => Ok(Item {
                value,
                power,
                log_of: std::mem::take(&mut ev.log_of)
                    .into_iter()
                    .filter(|_| level)
                    .collect(),
                note: ev.cur_note.take(),
            }),
            Err(Stop::Error(e)) => Err(e),
            Err(Stop::Fail(FailReason::NoVector(v))) => Err(format!(
                "there is no {v} in the result (a current inside a subcircuit needs a .save)"
            )),
            Err(Stop::Fail(r)) => Err(format!("{r:?}")),
        }
    };
    items.iter().map(one).collect()
}

pub(super) struct Evaluator<'a> {
    specs: &'a [MeasSpec],
    index: HashMap<String, usize>,
    state: Vec<State>,
    extra: Vec<(Option<f64>, Option<f64>, Option<f64>)>,
    /// [`MeasResult::decided`] per measurement.
    decided: Vec<Vec<f64>>,
    /// [`MeasResult::parts`] per measurement.
    parts: Vec<Vec<f64>>,
    /// The decision abscissae of the measurement being evaluated.
    cur_decided: Vec<f64>,
    /// The switch flips, the [`SwSpike`]s per measurement and of the one being evaluated.
    spike_cx: SpikeCx<'a>,
    spikes: Vec<Vec<SwSpike>>,
    cur_spikes: Vec<SwSpike>,
    /// [`MeasNotes::order`] per measurement and of the one being evaluated.
    notes: Vec<Option<String>>,
    cur_note: Option<String>,
    /// [`Item::log_of`] of the item being evaluated.
    log_of: Vec<Vec<f64>>,
    /// The measurement being evaluated took the logarithm of an exact 0.
    cur_zero: bool,
    /// The plots with every axis ascending (a downward .dc sweep reversed).
    plots: Plots<'a>,
    /// The plots in sweep order.
    orig: Plots<'a>,
    param_src: HashMap<String, &'a ParamDef>,
    param_val: HashMap<String, V>,
    param_busy: Vec<String>,
    funcs: HashMap<String, (&'a [String], &'a str)>,
    probe_map: HashMap<&'a str, &'a str>,
    powers: &'a [(String, PowerTerms)],
    /// `.func` argument bindings, innermost last (dynamic scoping as in meas.py).
    scopes: Vec<HashMap<String, V>>,
    /// What the arguments in `scopes` are, for [`Evaluator::order`].
    scope_sorts: Vec<(String, Sort)>,
    /// Trigonometric functions in degrees (`.meas` context); false while a `.param`
    /// text or a `{...}` group is evaluated (radians, LTspice's parameter evaluator).
    deg: bool,
    /// The measurement being evaluated is an `.meas AC` one (atan2 FAILs there).
    ac: bool,
    /// Complex numbers are ordered by [`Evaluator::order`]: the measurement being evaluated is
    /// one of an `.ac` or `.hb`.
    by_order: bool,
    /// A `{...}` substitution ([`eval_param_expr`]): `.param` precedence, a deck parameter wins
    /// over the built-in constants (LTspice 17.2.4: `{k}` with `.param k=1` echoes ` 1`, probes
    /// tests/decks/meas/measdgt_*; the `.meas` expressions themselves keep the constants first).
    params_first: bool,
}

impl<'a> Evaluator<'a> {
    fn new(specs: &'a [MeasSpec], plots: Plots<'a>, env: &'a MeasEnv) -> Self {
        let mut index = HashMap::new();
        for (i, s) in specs.iter().enumerate() {
            // a later duplicate replaces an earlier one (meas.py dict semantics)
            index.insert(s.key(), i);
        }
        let mut param_src = HashMap::new();
        for (k, v) in &env.params {
            param_src.insert(k.to_lowercase(), v);
        }
        let mut funcs = HashMap::new();
        for (k, a, b) in &env.funcs {
            funcs.insert(k.to_lowercase(), (a.as_slice(), b.as_str()));
        }
        let probe_map = env
            .probe_map
            .iter()
            .map(|(a, b)| (a.as_str(), b.as_str()))
            .collect();
        Evaluator {
            specs,
            index,
            state: vec![State::Pending; specs.len()],
            extra: vec![(None, None, None); specs.len()],
            decided: vec![Vec::new(); specs.len()],
            parts: vec![Vec::new(); specs.len()],
            cur_decided: Vec::new(),
            spike_cx: SpikeCx::default(),
            spikes: vec![Vec::new(); specs.len()],
            cur_spikes: Vec::new(),
            notes: vec![None; specs.len()],
            cur_note: None,
            log_of: Vec::new(),
            cur_zero: false,
            plots,
            orig: plots,
            param_src,
            param_val: HashMap::new(),
            param_busy: Vec::new(),
            funcs,
            probe_map,
            powers: &env.powers,
            scopes: Vec::new(),
            scope_sorts: Vec::new(),
            deg: true,
            ac: false,
            by_order: false,
            params_first: false,
        }
    }

    fn results(&self) -> Vec<MeasResult> {
        self.specs
            .iter()
            .enumerate()
            .map(|(i, s)| {
                // a duplicate name reports the definition that won
                let j = self.index[&s.key()];
                let value = match &self.state[j] {
                    State::Done(v) => Ok(*v),
                    State::Failed(r) => Err(Stop::Fail(r.clone())),
                    State::Error(e) => Err(Stop::Error(e.clone())),
                    State::Pending | State::Busy => Err(Stop::Error("not evaluated".into())),
                };
                let k = if i == j { i } else { j };
                let (at, from, to) = self.extra[k];
                MeasResult {
                    name: s.key(),
                    value,
                    at,
                    from,
                    to,
                    decided: self.decided[k].clone(),
                    parts: self.parts[k].clone(),
                }
            })
            .collect()
    }

    fn lookup_index(&mut self, i: usize) -> Result<Num, Stop> {
        match &self.state[i] {
            State::Done(v) => return Ok(*v),
            State::Failed(_) => return fail(FailReason::Dependent(self.specs[i].key())),
            State::Error(e) => return err(e.clone()),
            State::Busy => return err(format!("circular measurement {}", self.specs[i].key())),
            State::Pending => {}
        }
        self.state[i] = State::Busy;
        let mut extra = (None, None, None);
        let saved_scopes = std::mem::take(&mut self.scopes);
        let saved_sorts = std::mem::take(&mut self.scope_sorts);
        let saved_note = self.cur_note.take();
        let saved_zero = std::mem::take(&mut self.cur_zero);
        let saved_decided = std::mem::take(&mut self.cur_decided);
        let saved_spikes = std::mem::take(&mut self.cur_spikes);
        let specs = self.specs;
        let saved_ac = std::mem::replace(&mut self.ac, specs[i].analysis == AnalysisKind::Ac);
        let by = matches!(specs[i].analysis, AnalysisKind::Ac | AnalysisKind::Hb);
        let saved_by = std::mem::replace(&mut self.by_order, by);
        let r = match (&specs[i].hb, self.plots.get(AnalysisKind::Hb)) {
            (Some(h), Some(plot)) if !plot.x().is_empty() => {
                let (r, at, parts) = self.hb_fn(specs[i].expr.as_deref().unwrap_or(""), h, plot);
                extra.0 = at;
                self.parts[i] = parts;
                r
            }
            _ => self.measure(&specs[i], &mut extra),
        };
        self.ac = saved_ac;
        self.by_order = saved_by;
        self.scopes = saved_scopes;
        self.scope_sorts = saved_sorts;
        self.notes[i] = std::mem::replace(&mut self.cur_note, saved_note);
        self.cur_zero = saved_zero;
        self.extra[i] = extra;
        self.decided[i] = std::mem::replace(&mut self.cur_decided, saved_decided);
        self.spikes[i] = std::mem::replace(&mut self.cur_spikes, saved_spikes);
        match r {
            Ok(v) => {
                self.state[i] = State::Done(v);
                Ok(v)
            }
            Err(Stop::Fail(reason)) => {
                self.state[i] = State::Failed(reason.clone());
                Err(Stop::Fail(reason))
            }
            Err(Stop::Error(e)) => {
                self.state[i] = State::Error(e.clone());
                Err(Stop::Error(e))
            }
        }
    }

    // ------------------------------------------------------------ names

    fn param(&mut self, key: &str) -> Option<Result<V, Stop>> {
        for s in self.scopes.iter().rev() {
            if let Some(v) = s.get(key) {
                return Some(Ok(v.clone()));
            }
        }
        if let Some(v) = self.param_val.get(key) {
            return Some(Ok(v.clone()));
        }
        let def = *self.param_src.get(key)?;
        if self.param_busy.iter().any(|b| b == key) {
            return Some(err(format!("recursive parameter {key}")));
        }
        self.param_busy.push(key.to_string());
        let r = match def {
            ParamDef::Value(x) => Ok(V::R(*x)),
            ParamDef::Text(src) => {
                let mut s = src.trim();
                if s.starts_with('{') && s.ends_with('}') && s.len() >= 2 {
                    s = &s[1..s.len() - 1];
                }
                if s.starts_with('\'') && s.ends_with('\'') && s.len() >= 2 {
                    s = &s[1..s.len() - 1];
                }
                match si_value(s) {
                    Some(v) => Ok(V::R(v)),
                    None => match parse(s) {
                        Ok(n) => {
                            // a `.param` value: LTspice's parameter evaluator (radians)
                            let deg = std::mem::replace(&mut self.deg, false);
                            // a real number, whichever card asks for it first
                            let by_order = std::mem::replace(&mut self.by_order, false);
                            let r = self.eval(&n, Ctx::Scalar);
                            self.by_order = by_order;
                            self.deg = deg;
                            r
                        }
                        Err(e) => Err(parse_stop(e)),
                    },
                }
            }
        };
        self.param_busy.pop();
        if let Ok(v) = &r {
            self.param_val.insert(key.to_string(), v.clone());
        }
        Some(r)
    }

    fn name(&mut self, name: &str, ctx: Ctx<'_>) -> Result<V, Stop> {
        let low = name.to_lowercase();
        if let Some(&i) = self.index.get(&low) {
            return self.lookup_index(i).map(Num::to_v);
        }
        if self.params_first {
            if let Some(r) = self.param(&low) {
                return r;
            }
        }
        // a `.noise` column without V() (`gain`; `inoise` of a current-source input): after the
        // results of `.meas`, before a `.param` (LTspice 17.2.4)
        if let (Ctx::Plot(p) | Ctx::Mid(p, _), "gain" | "inoise") = (ctx, low.as_str())
            && p.kind == AnalysisKind::Noise
            && p.column(&low).is_some()
        {
            return self.vector(&low, ctx);
        }
        // LTspice's built-in constants and the axis win over `.param`s of the same name, `temp`
        // does not (probes front/parity/shd_*; k and q are CODATA 2000, probe front/numbers)
        match low.as_str() {
            "pi" => return Ok(V::R(std::f64::consts::PI)),
            "e" => return Ok(V::R(std::f64::consts::E)),
            "k" => return Ok(V::R(1.3806503e-23)),
            "q" => return Ok(V::R(1.60217646e-19)),
            _ => {}
        }
        if matches!(low.as_str(), "time" | "frequency" | "freq") {
            if let Some(x) = ctx.x() {
                return Ok(V::RA(x.to_vec()));
            }
        }
        if let Some(r) = self.param(&low) {
            return r;
        }
        match low.as_str() {
            "temp" | "temper" => Ok(V::R(27.0)),
            _ => err(format!("unknown name {name}")),
        }
    }

    fn vector(&self, key: &str, ctx: Ctx<'_>) -> Result<V, Stop> {
        let (plot, mids) = match ctx {
            Ctx::Scalar => return err(format!("probe {key} outside a waveform context")),
            Ctx::Plot(p) => (p, None),
            Ctx::Mid(p, m) => (p, Some(m)),
        };
        let key = key.to_lowercase();
        if key == "v(0)" || key == "v(gnd)" {
            return Ok(V::RA(vec![0.0; ctx.x().map_or(0, <[f64]>::len)]));
        }
        let mapped = self.probe_map.get(key.as_str()).map(|s| s.to_lowercase());
        // the key as written (LTspice's `v(u1:n007)` names the column), then the
        // spellings fastspice accepted before: flattened `v(xu1.n007)`, `v(xu1:n007)`
        let lt = lt_probe(&key);
        let hier = hier_probe(&key);
        let found = mapped
            .iter()
            .chain([&key, &lt, &hier, &z17_probe(&key)])
            .find_map(|c| plot.column(c));
        let Some(col) = found else {
            if plot.kind == AnalysisKind::Noise {
                // LTspice FAILs a missing noise vector (`V(inoise)` of a current-source input,
                // whose column is `inoise`: probe tests/decks/noise/nz_diff)
                return fail(FailReason::NoCrossing);
            }
            // LTspice FAILs a measurement on a missing vector
            return fail(FailReason::NoVector(key));
        };
        Ok(match (col, mids) {
            (Column::Real(v), None) => V::RA(v.clone()),
            (Column::Complex(v), None) => V::CA(v.clone()),
            (Column::Real(v), Some(m)) => V::RA(interp_mids(m, plot.x(), v, plot.x_sorted())),
            (Column::Complex(v), Some(m)) => {
                let re: Vec<f64> = v.iter().map(|z| z.re).collect();
                let im: Vec<f64> = v.iter().map(|z| z.im).collect();
                V::CA(
                    m.iter()
                        .map(|&t| {
                            C64::new(np_interp(t, plot.x(), &re), np_interp(t, plot.x(), &im))
                        })
                        .collect(),
                )
            }
        })
    }

    /// A network parameter `s21(v1)`: the column, else the deck's own function of that
    /// name, else a missing vector.
    fn net_probe(&mut self, word: &str, text: &str, ctx: Ctx<'_>) -> Result<V, Stop> {
        let column = match ctx {
            Ctx::Plot(p) | Ctx::Mid(p, _) => p.column(&text.to_lowercase()).is_some(),
            Ctx::Scalar => false,
        };
        if !column && self.funcs.contains_key(word) {
            // the arguments: split at the commas outside of brackets
            let inner = &text[word.len() + 1..text.len() - 1];
            let (mut depth, mut from, mut args) = (0, 0, vec![]);
            for (i, c) in inner.char_indices().chain([(inner.len(), ',')]) {
                match c {
                    '(' => depth += 1,
                    ')' => depth -= 1,
                    ',' if depth == 0 => {
                        args.push(parse(&inner[from..i]).map_err(parse_stop)?);
                        from = i + 1;
                    }
                    _ => {}
                }
            }
            return self.eval(&Node::Call(word.to_string(), args), ctx);
        }
        self.vector(text, ctx)
    }

    fn probe(&mut self, text: &str, ctx: Ctx<'_>) -> Result<V, Stop> {
        if let Some((w, _)) = text.split_once('(')
            && fs_ir::output::net_type(w).is_some()
        {
            return self.net_probe(w, text, ctx);
        }
        if let Some(inner) = (text.strip_prefix("loopgain(")).and_then(|t| t.strip_suffix(')')) {
            // a `.loopgain` column; a deck's own `.func loopgain` only without one
            let column = match ctx {
                Ctx::Plot(p) | Ctx::Mid(p, _) => p.column(&text.to_lowercase()).is_some(),
                Ctx::Scalar => false,
            };
            if !column && self.funcs.contains_key("loopgain") {
                let args = inner.split(',').map(|a| parse(a).map_err(parse_stop));
                let call = Node::Call("loopgain".into(), args.collect::<Result<_, _>>()?);
                return self.eval(&call, ctx);
            }
            return self.vector(text, ctx);
        }
        if let Some((w, _)) = text.split_once('(')
            && super::expr::is_terminal_probe(&w.to_lowercase())
            && self.funcs.contains_key(&w.to_lowercase())
        {
            // `.func i1(x)` of the deck, unless there is a column of that name
            let w = w.to_lowercase();
            return self.net_probe(&w, &text.to_lowercase(), ctx);
        }
        if matches!(ctx, Ctx::Scalar) {
            return err(format!("probe {text} outside a waveform context"));
        }
        let open = text
            .find('(')
            .ok_or_else(|| Stop::Error(format!("bad probe {text}")))?;
        let f = text[..open].to_lowercase();
        let inner = &text[open + 1..text.len() - 1];
        if f == "ix" {
            // a subcircuit port current column `Ix(u1:OUT)` (probe of1_ix_tran)
            return self.vector(&format!("ix({inner})"), ctx);
        }
        if super::expr::is_terminal_probe(&f) {
            // a device terminal current column `Id(x1:M1)`, `Ic(Q1)`
            return self.vector(&format!("{f}({inner})"), ctx);
        }
        if f != "v" && f != "i" {
            // the tokenizer reads im(...) etc. as probes; LTspice has functions of that name
            if is_func(&f) {
                let n = parse(inner).map_err(parse_stop)?;
                let a = self.eval(&n, ctx)?;
                return self.builtin(&f, vec![a]);
            }
            return err(format!("unsupported probe {text}"));
        }
        if f == "v" {
            if let Some((a, b)) = inner.split_once(',') {
                let va = self.vector(&format!("v({a})"), ctx)?;
                let vb = self.vector(&format!("v({b})"), ctx)?;
                return verr(bin(&va, &vb, |x, y| x - y, C64::sub));
            }
        }
        self.vector(&format!("{f}({inner})"), ctx)
    }

    /// The element of `P(name)`; `None` for anything else, also with a deck's own function `P`.
    pub(super) fn power_of<'n>(&self, n: &'n Node) -> Option<&'n str> {
        match n {
            Node::Call(f, args) if f.eq_ignore_ascii_case("p") && !self.funcs.contains_key("p") => {
                match &args[..] {
                    [Node::Name(name)] => Some(name),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// The power into element `name` at each line of the spectrum: `Re(V conj(I))/2`, at 0 Hz
    /// `V I`, summed over its terminals.
    fn power(&mut self, name: &str, plot: &Plot) -> Result<V, Stop> {
        let low = name.to_lowercase();
        let powers = self.powers;
        let Some((_, terms)) = powers.iter().find(|p| p.0 == low) else {
            return err(format!(
                "P({name}): there is no such element, or not all its currents are known"
            ));
        };
        let ctx = Ctx::Plot(plot);
        let x = plot.x();
        let mut sum = vec![0.0; x.len()];
        for (v, i, sign) in terms {
            let (v, i) = (self.vector(v, ctx)?, self.vector(i, ctx)?);
            for (k, s) in sum.iter_mut().enumerate() {
                let (v, i) = (v.c_at(k), i.c_at(k));
                let share = if x[k] == 0.0 { 1.0 } else { 0.5 };
                *s += sign * share * (v.re * i.re + v.im * i.im);
            }
        }
        Ok(V::RA(sum))
    }

    // ------------------------------------------------------------ expressions

    /// What the value of `n` is, with the names visible here.
    fn sort_of(&self, n: &Node) -> Sort {
        let cards: Vec<Card> = self.specs.iter().map(Card::of).collect();
        let find = |f: &str| self.funcs.get(f).copied();
        let names = Names {
            cards: &cards,
            funcs: &find,
            args: self.scope_sorts.clone(),
        };
        names.sort(n, (cards.len() + self.funcs.len()).min(50))
    }

    /// How `what` orders its operands; `None`: none of them is complex, or the
    /// measurement is not one of an `.ac` or `.hb`. A signal has no sign, only a magnitude and a
    /// phase, so with a signal among them all count by magnitude, which is said. A level
    /// (`db()`, `ln()`, `log10()`) is a number: it counts by its real part, as every reader of
    /// the result takes it.
    fn order(&mut self, what: &str, nodes: &[&Node], vals: &[&V], ctx: Ctx<'_>) -> Option<Order> {
        if !self.by_order || !vals.iter().any(|v| v.is_complex()) {
            return None;
        }
        let mut both = nodes.iter().zip(vals);
        let mag = both.any(|(n, v)| v.is_complex() && self.sort_of(n) == Sort::Signal);
        if mag {
            (self.cur_note).get_or_insert_with(|| {
                format!(
                    "{what} of a complex signal goes by its magnitude; write mag(), re() or db() \
                     to say what counts"
                )
            });
        }
        let dc = match ctx {
            // a row of the spectrum each, unless all operands are single numbers
            Ctx::Plot(p) if p.kind == AnalysisKind::Hb && !vals.iter().all(|v| v.is_scalar()) => {
                p.x().iter().map(|&f| f == 0.0).collect()
            }
            _ => Vec::new(),
        };
        Some(Order { mag, dc })
    }

    fn eval(&mut self, n: &Node, ctx: Ctx<'_>) -> Result<V, Stop> {
        match n {
            Node::Num(x) => Ok(V::R(*x)),
            Node::Probe(t) => self.probe(t, ctx),
            Node::Name(t) => self.name(t, ctx),
            Node::Un(op, a) => {
                let a = self.eval(a, ctx)?;
                Ok(match op {
                    '-' => map(&a, |x| -x, C64::neg),
                    '+' => a,
                    _ => map_re(&a, |x| truth(x <= 0.5)),
                })
            }
            Node::Tern(c, a, b) => {
                let c = self.eval(c, ctx)?;
                let a = self.eval(a, ctx)?;
                let b = self.eval(b, ctx)?;
                verr(select(&c, &a, &b))
            }
            Node::Bin(op, a, b) => {
                let (na, nb) = (a, b);
                let a = self.eval(a, ctx)?;
                let b = self.eval(b, ctx)?;
                if matches!(*op, "<" | ">" | "<=" | ">=" | "==" | "=" | "!=" | "<>")
                    && let Some(o) = self.order(op, &[na, nb], &[&a, &b], ctx)
                {
                    return verr(binop(op, &o.number(&a), &o.number(&b)));
                }
                verr(binop(op, &a, &b))
            }
            Node::Call(name, args) => {
                if let (Ctx::Plot(p), Some(dev)) = (ctx, self.power_of(n))
                    && p.kind == AnalysisKind::Hb
                {
                    return self.power(dev, p);
                }
                let low = name.to_lowercase();
                if low == "if" {
                    if args.len() != 3 {
                        return err("if() needs 3 arguments");
                    }
                    let c = self.eval(&args[0], ctx)?;
                    let a = self.eval(&args[1], ctx)?;
                    let b = self.eval(&args[2], ctx)?;
                    return verr(select(&c, &a, &b));
                }
                let mut vals = Vec::with_capacity(args.len());
                for a in args {
                    vals.push(self.eval(a, ctx)?);
                }
                if let Some(&(pnames, body)) = self.funcs.get(&low) {
                    let known = self.scope_sorts.len();
                    if self.by_order {
                        let sort = |(a, v): (&Node, &V)| match v.is_complex() {
                            true => self.sort_of(a),
                            false => Sort::Plain,
                        };
                        let sorts: Vec<Sort> = args.iter().zip(&vals).map(sort).collect();
                        let own = pnames.iter().map(|p| p.to_lowercase());
                        self.scope_sorts.extend(own.zip(sorts));
                    }
                    let mut scope = HashMap::new();
                    for (p, v) in pnames.iter().zip(vals) {
                        scope.insert(p.to_lowercase(), v);
                    }
                    let r = match parse(body).map_err(parse_stop) {
                        Ok(node) => {
                            self.scopes.push(scope);
                            let r = self.eval(&node, ctx);
                            self.scopes.pop();
                            r
                        }
                        Err(e) => Err(e),
                    };
                    self.scope_sorts.truncate(known);
                    return r;
                }
                if low == "atan2" && self.ac && self.deg {
                    // LTspice FAILs atan2() in an `.meas AC`, also of real parts
                    // (`atan2(im(V(x)),re(V(x)))`) and of AC results (probe meas/actrig a1, a2)
                    return Err(Stop::Fail(FailReason::Syntax("atan2() in .meas AC".into())));
                }
                if matches!((&*low, vals.len()), ("min" | "max", 2) | ("limit", 3)) {
                    let nodes: Vec<&Node> = args.iter().collect();
                    let v: Vec<&V> = vals.iter().collect();
                    if let Some(o) = self.order(&format!("{low}()"), &nodes, &v, ctx) {
                        return verr(match v[..] {
                            [x, p, q] => o
                                .pick(p, q, false)
                                .and_then(|lo| o.pick(x, &lo, true))
                                .and_then(|x| o.pick(&x, &o.pick(p, q, true)?, false)),
                            _ => o.pick(v[0], v[1], low == "max"),
                        });
                    }
                }
                if matches!(&*low, "db" | "log" | "ln" | "log10")
                    && let [v] = &vals[..]
                {
                    let zero = |z: C64| z.re == 0.0 && z.im == 0.0;
                    self.cur_zero |= (0..v.len().unwrap_or(1)).any(|i| zero(v.c_at(i)));
                }
                self.builtin(&low, vals)
            }
        }
    }

    /// A built-in function. In `.hb` a logarithm is that of the size of a line, a real
    /// number, and minus infinity for a line that is 0; the complex logarithm, which LTspice shows in
    /// `.ac`, has the phase in it.
    fn builtin(&mut self, f: &str, mut a: Vec<V>) -> Result<V, Stop> {
        let hb = self.by_order && !self.ac && matches!(f, "db" | "log" | "ln" | "log10");
        if let (true, [v]) = (hb, &mut a[..])
            && (f == "db" || v.is_complex())
        {
            *v = map_to_re(v, f64::abs, C64::abs);
        }
        let of = if hb { a.first().cloned() } else { None };
        let mut r = call_builtin(f, a, self.deg, !self.by_order)?;
        if let (V::RA(r), Some(V::RA(of))) = (&mut r, of) {
            for (r, _) in r.iter_mut().zip(&of).filter(|x| *x.1 == 0.0) {
                *r = f64::NEG_INFINITY;
            }
            self.log_of.push(of);
        }
        Ok(r)
    }

    /// One more sentence for the notice of this measurement.
    fn say(&mut self, t: String) {
        let first = self.cur_note.take().map(|n| n + "; ").unwrap_or_default();
        self.cur_note = Some(first + &t);
    }

    fn scalar(&mut self, text: &str) -> Result<V, Stop> {
        let n = parse(text).map_err(parse_stop)?;
        let v = self.eval(&n, Ctx::Scalar)?;
        if !v.is_scalar() {
            return err(format!("{text} is not a scalar"));
        }
        Ok(v)
    }

    pub(super) fn scalar_re(&mut self, text: &str) -> Result<f64, Stop> {
        Ok(self.scalar(text)?.re_at(0))
    }

    pub(super) fn wave(&mut self, text: &str, ctx: Ctx<'_>) -> Result<V, Stop> {
        let n = parse(text).map_err(parse_stop)?;
        self.eval(&n, ctx)
    }

    // ------------------------------------------------------------ measurements

    fn count(&mut self, c: &Cond) -> Result<Count, Stop> {
        match c.count.as_deref() {
            None | Some("") => Ok(Count::N(1)),
            Some(t) if t.eq_ignore_ascii_case("last") => Ok(Count::Last),
            Some(t) => {
                let v = self.scalar_re(t)?;
                if !v.is_finite() {
                    return err(format!("bad count {t}"));
                }
                // Python int(round(x)): ties to even
                Ok(Count::N(v.round_ties_even() as i64))
            }
        }
    }

    fn crossing(&mut self, x: &[f64], c: &Cond, ctx: Ctx<'_>) -> Result<f64, Stop> {
        if let Some(at) = &c.at {
            return self.scalar_re(at);
        }
        let (Some(l), Some(r)) = (&c.lhs, &c.rhs) else {
            return err("incomplete WHEN/TRIG/TARG condition");
        };
        let a = self.wave(l, ctx)?;
        let b = self.wave(r, ctx)?;
        let d = verr(bin(&a, &b, |x, y| x - y, C64::sub))?;
        let td = match &c.td {
            Some(t) if !t.is_empty() => self.scalar_re(t)?,
            _ => f64::NEG_INFINITY,
        };
        let xs = crossings(x, &d, c.edge, td);
        let zero = self.cur_zero;
        let n = self.count(c)?;
        if xs.is_empty() {
            return fail(FailReason::NoCrossing);
        }
        let at = match n {
            Count::Last => *xs.last().expect("non-empty"),
            Count::N(n) if n < 1 || n as usize > xs.len() => {
                return fail(FailReason::CountNotReached);
            }
            Count::N(n) => xs[n as usize - 1],
        };
        if zero {
            // beside an infinite level the crossing falls on the other sample
            let gone = |i: usize| no_level(d.c_at(i));
            let on = |i: usize, w: f64| !gone(i) && (at - x[i]).abs() <= 1e-9 * w.abs();
            let k = (1..x.len().min(d.len().unwrap_or(0))).find(|&k| {
                let w = x[k] - x[k - 1];
                (gone(k - 1) && on(k, w)) || (gone(k) && on(k - 1, w))
            });
            if let Some(k) = k {
                let g6 = crate::fmt::g6;
                self.say(format!(
                    "the signal is exactly 0 at one of the points {} and {}, its level minus infinity: the \
                     crossing lies somewhere between them",
                    g6(x[k - 1]),
                    g6(x[k])
                ));
            }
        }
        Ok(at)
    }

    /// `FIND expr AT=frequency` on a `.hb` spectrum: the value of that line. Between the lines
    /// there is nothing, so nothing is interpolated and a frequency without a line is an error.
    fn line(
        &mut self,
        s: &MeasSpec,
        plot: &Plot,
        extra: &mut (Option<f64>, Option<f64>, Option<f64>),
    ) -> Result<Num, Stop> {
        let (MeasOp::Find, Some(at), None) = (s.op, &s.at, &s.when) else {
            return err(HB_FORM);
        };
        let f = self.scalar_re(at)?;
        let x = plot.x();
        let near = super::hb::row(x, f)?;
        extra.0 = Some(x[near]);
        self.cur_decided.push(x[near]);
        let of = |a: usize| if a == 1 { 0 } else { near };
        let y = self.wave(s.expr.as_deref().unwrap_or(""), Ctx::Plot(plot))?;
        if x[near] == 0.0 {
            // the mean value was ordered with its sign
            self.cur_note = None;
        }
        Ok(match y {
            V::R(v) => Num::R(v),
            V::C(z) => Num::C(z),
            V::RA(a) => Num::R(a[of(a.len())]),
            // the 0 Hz line is the mean value: a real number
            V::CA(a) if x[near] == 0.0 && a[of(a.len())].im == 0.0 => Num::R(a[of(a.len())].re),
            V::CA(a) => Num::C(a[of(a.len())]),
        })
    }

    fn measure(
        &mut self,
        s: &MeasSpec,
        extra: &mut (Option<f64>, Option<f64>, Option<f64>),
    ) -> Result<Num, Stop> {
        let expr = s.expr.as_deref().unwrap_or("");
        if s.op == MeasOp::Param {
            if let Some(plot) = self.orig.get(s.analysis) {
                if has_probe(expr) || has_net_column(expr, plot) {
                    if s.analysis == AnalysisKind::Hb {
                        return err(HB_FORM);
                    }
                    // probes in a PARAM evaluate at the last point of the analysis
                    let v = self.wave(expr, Ctx::Plot(plot))?;
                    return Ok(match v {
                        V::R(x) => Num::R(x),
                        V::C(z) => Num::C(z),
                        V::RA(a) => {
                            let x = plot.x();
                            Num::R(if a.len() == x.len() && a.len() > 1 {
                                // the last sample, through the interpolation rule (non-finite
                                // data gives NaN as in LTspice); np_interp wants an ascending
                                // axis, so a downward .dc sweep is read reversed (its last point
                                // in sweep order is the lowest x; LTspice fixture meas/dc_desc pv)
                                if plot.descending() {
                                    let xr: Vec<f64> = x.iter().rev().copied().collect();
                                    let ar: Vec<f64> = a.iter().rev().copied().collect();
                                    np_interp(xr[0], &xr, &ar)
                                } else {
                                    np_interp(x[x.len() - 1], x, &a)
                                }
                            } else {
                                *a.last().ok_or_else(|| Stop::Error("empty data".into()))?
                            })
                        }
                        V::CA(a) => {
                            Num::C(*a.last().ok_or_else(|| Stop::Error("empty data".into()))?)
                        }
                    });
                }
            }
            return Ok(to_num(self.scalar(expr)?));
        }
        let Some(plot) = self.plots.get(s.analysis) else {
            return err(format!("no {} data", s.analysis.keyword()));
        };
        let ctx = Ctx::Plot(plot);
        let x = plot.x();
        if x.is_empty() {
            return err("empty data");
        }
        if s.analysis == AnalysisKind::Hb {
            return self.line(s, plot, extra);
        }
        let (xmin, xmax) = (x[0], x[x.len() - 1]);
        // sweep order: crossings are counted along it and the default window runs from its
        // first to its last point
        let oplot = self.orig.get(s.analysis).unwrap_or(plot);
        let (ox, octx) = (oplot.x(), Ctx::Plot(oplot));
        let (x_first, x_last) = (ox[0], ox[ox.len() - 1]);
        let ac = s.analysis == AnalysisKind::Ac;
        let in_range = |v: f64| -> Result<f64, Stop> {
            if ac {
                return Ok(v); // LTspice extrapolates the end segments of an .ac sweep
            }
            let lo_tol = 1e-12 * py_max(1.0, xmin.abs());
            if v < xmin - lo_tol || v > xmax * (1.0 + 1e-12) + 1e-300 {
                return fail(FailReason::OutOfRange);
            }
            Ok(py_min(py_max(v, xmin), xmax))
        };

        if matches!(s.op, MeasOp::Find | MeasOp::Deriv | MeasOp::When) {
            let at = if let Some(a) = &s.at {
                let v = self.scalar_re(a)?;
                in_range(v)?
            } else if let Some(w) = &s.when {
                if s.analysis == AnalysisKind::Noise {
                    // LTspice 17.2.4 FAILs WHEN on noise data even where the density
                    // crosses (probe tests/decks/noise/nz_rc)
                    return fail(FailReason::NoCrossing);
                }
                self.crossing(ox, w, octx)?
            } else {
                return fail(FailReason::Interval);
            };
            extra.0 = Some(at);
            self.cur_decided.push(at);
            if s.op == MeasOp::When {
                return Ok(Num::R(at));
            }
            let y = self.wave(expr, ctx)?;
            if s.op == MeasOp::Deriv && ac {
                return err("DERIV in .ac: LTspice's difference scheme is not reproduced");
            }
            let v = match s.op {
                MeasOp::Find => interp_end(x, &y, at),
                _ => derivative(x, &y, at),
            };
            if self.cur_zero && !y.is_scalar() && no_level(v.to_c()) {
                // on such a sample, or between two of them
                let on = s.op == MeasOp::Find
                    && (0..x.len()).any(|i| y.re_at(i) == v.re() || at == x[i]);
                self.say(if on {
                    "the signal is exactly 0 there, its level is minus infinity".into()
                } else {
                    "the signal is exactly 0 at a point beside it, whose level is minus infinity: \
                     there is no value in between"
                        .into()
                });
                if !on && y.is_complex() {
                    return Ok(Num::C(C64::new(f64::NAN, f64::NAN)));
                }
            }
            return Ok(v);
        }

        let (mut lo, mut hi);
        let mut from_to = None;
        if s.op == MeasOp::TrigTarg && s.trig.is_none() && s.targ.is_none() {
            // no operation: the length of the interval (LTspice 17.2.4, probes m1/m2)
            let t1 = match &s.from {
                Some(f) => in_range(self.scalar_re(f)?)?,
                None => x_first,
            };
            let t2 = match &s.to {
                Some(t) => in_range(self.scalar_re(t)?)?,
                None => x_last,
            };
            extra.1 = Some(t1);
            extra.2 = Some(t2);
            return Ok(Num::R(t2 - t1));
        } else if s.op == MeasOp::TrigTarg || s.trig.is_some() || s.targ.is_some() {
            let t1 = match &s.trig {
                Some(c) => {
                    let t = self.crossing(ox, c, octx)?;
                    self.cur_decided.push(t);
                    t
                }
                None => x_first,
            };
            extra.1 = Some(t1);
            let t2 = match &s.targ {
                Some(c) => {
                    let t = self.crossing(ox, c, octx)?;
                    self.cur_decided.push(t);
                    t
                }
                None => x_last,
            };
            extra.2 = Some(t2);
            if s.op == MeasOp::TrigTarg {
                return Ok(Num::R(t2 - t1));
            }
            lo = t1;
            hi = t2;
        } else {
            lo = match &s.from {
                Some(f) => {
                    let v = self.scalar_re(f)?;
                    in_range(v)?
                }
                None => x_first,
            };
            hi = match &s.to {
                Some(t) => {
                    let v = self.scalar_re(t)?;
                    in_range(v)?
                }
                None => x_last,
            };
            from_to = Some((lo, hi));
        }
        if hi < lo {
            std::mem::swap(&mut lo, &mut hi);
        }
        // LTspice prints FROM/TO as given and integrates from FROM to TO: INTEG FROM 3m TO 1m
        // is negative, AVG/RMS divide by |TO - FROM| (.tran and .dc, probes tests/decks/meas/
        // dc_desc, dc_rev, tr_rev); TRIG/TARG windows are ordered
        let (e1, e2) = from_to.unwrap_or((lo, hi));
        extra.1 = Some(e1);
        extra.2 = Some(e2);
        let backwards = e2 < e1;
        if ac {
            // LTspice 17.2.4 prints FROM/TO as given but runs MAX/MIN/PP/AVG/RMS/INTEG over
            // their overlap with the sweep, AVG/RMS dividing by the overlap (probe acq:
            // INTEG FROM 500 TO 4k = FROM 1k TO 4k on a 1k..10k sweep, AVG likewise /3000, MIN
            // FROM 4k TO 30k = FROM 4k TO 10k); FIND/WHEN still extrapolate (above)
            lo = py_min(py_max(lo, xmin), xmax);
            hi = py_min(py_max(hi, xmin), xmax);
        }
        let y = self.wave(expr, ctx)?;
        let (xs, ys) = segment(x, plot.x_sorted(), &y, lo, hi);
        if s.analysis == AnalysisKind::Noise
            && !matches!(ys, V::R(_) | V::C(_))
            && let Some((a, b)) = unknown_noise(plot, lo, hi)
            && (0..xs.len()).any(|i| ys.re_at(i).is_nan())
        {
            // (LTspice's MAX and MIN pass over a NaN: here they would be the extreme of the rest)
            let g6 = crate::fmt::g6;
            self.say(format!(
                "no {}: the noise is not known from {} to {} Hz (see the notices of .noise); measure \
                 outside of that",
                s.op.log_name(),
                g6(a),
                g6(b)
            ));
            return Ok(Num::R(f64::NAN));
        }
        let span = hi - lo;
        let complex = ys.is_complex();
        let npts = xs.len();
        // Samples with the infinite level of an exact 0
        let gone: Vec<bool> = match self.cur_zero {
            true => (0..npts).map(|i| no_level(ys.c_at(i))).collect(),
            false => Vec::new(),
        };
        let gone = |i: usize| gone.get(i) == Some(&true);
        match s.op {
            MeasOp::Max | MeasOp::Min => {
                let left = s.op == MeasOp::Max && ac && !(0..npts).all(gone);
                let key: Vec<f64> = (0..npts)
                    .map(|i| {
                        if left && gone(i) {
                            // no value on the scale, though by magnitude the largest
                            f64::NAN
                        } else if complex {
                            ys.c_at(i).abs()
                        } else {
                            ys.re_at(i)
                        }
                    })
                    .collect();
                let max = s.op == MeasOp::Max;
                let pick = if max {
                    lt_argmax(&key)
                } else {
                    lt_argmin(&key)
                };
                let i = match pick {
                    Some(i) => i,
                    None if complex => {
                        if max {
                            np_argmax(&key)
                        } else {
                            np_argmin(&key)
                        }
                    }
                    None => {
                        // no sample above -inf (MAX) / below inf (MIN): every one NaN
                        if let Some(&x0) = xs.first() {
                            self.cur_decided.push(x0);
                        }
                        let v = if max {
                            f64::NEG_INFINITY
                        } else {
                            f64::INFINITY
                        };
                        return Ok(Num::R(v));
                    }
                };
                self.cur_decided.push(xs[i]);
                if gone(i) {
                    self.say(format!(
                        "the {} level is {}",
                        if max { "largest" } else { "smallest" },
                        level_text(ys.re_at(i))
                    ));
                } else if ac && (complex || (0..npts).any(gone)) {
                    // LTspice takes a level by |x| too (fixture ac/ac_step: MAX db(V(out)) of
                    // -0.002 to -36 dB gives the -36 dB): its value, but said
                    let re: Vec<f64> = (0..npts).map(|i| ys.c_at(i).re).collect();
                    let own = if max { lt_argmax(&re) } else { lt_argmin(&re) };
                    if own.is_some_and(|k| re[k] != re[i])
                        && (!complex || parse(expr).is_ok_and(|n| self.sort_of(&n) != Sort::Signal))
                    {
                        self.say(format!(
                            "{} of a value in dB or a logarithm, where LTspice also ignores the \
                             sign: with it the {} would be {}",
                            s.op.log_name(),
                            if max { "largest" } else { "smallest" },
                            level_text(re[own.unwrap_or(0)]),
                        ));
                    }
                }
                if !complex && s.analysis == AnalysisKind::Tran && !self.spike_cx.flips.is_empty() {
                    self.cur_spikes
                        .extend(switch_spike(self.spike_cx, &xs, &key, i, max));
                }
                return Ok(if complex {
                    Num::C(ys.c_at(i))
                } else {
                    Num::R(ys.re_at(i))
                });
            }
            MeasOp::Pp => {
                if ac {
                    let part = |i: &usize| !gone(*i);
                    let on: Vec<usize> = (0..npts).filter(part).collect();
                    if on.len() < npts {
                        self.say(format!("PP {LEFT_OUT}"));
                    }
                    if on.is_empty() {
                        return Ok(Num::C(C64::new(f64::NAN, f64::NAN)));
                    }
                    let key: Vec<f64> = on.iter().map(|&i| ys.c_at(i).abs()).collect();
                    let (a, b) = (ys.c_at(on[np_argmax(&key)]), ys.c_at(on[np_argmin(&key)]));
                    return a.div_py(b).map(Num::C).ok_or_else(|| {
                        Stop::Error("ZeroDivisionError: complex division by zero".into())
                    });
                }
                let r: Vec<f64> = (0..npts).map(|i| ys.re_at(i)).collect();
                self.cur_decided.push(xs[lt_argmax(&r).unwrap_or(0)]);
                self.cur_decided.push(xs[lt_argmin(&r).unwrap_or(0)]);
                if s.analysis == AnalysisKind::Tran && !self.spike_cx.flips.is_empty() {
                    for (pick, max) in [(lt_argmax(&r), true), (lt_argmin(&r), false)] {
                        if let Some(i) = pick {
                            self.cur_spikes
                                .extend(switch_spike(self.spike_cx, &xs, &r, i, max));
                        }
                    }
                }
                // all NaN: -inf - inf = -inf, as LTspice prints (probe measfn_nan a03)
                let hi = lt_argmax(&r).map_or(f64::NEG_INFINITY, |i| r[i]);
                let lo = lt_argmin(&r).map_or(f64::INFINITY, |i| r[i]);
                if (0..npts).any(gone) {
                    self.say(format!("PP {TAKEN}"));
                }
                return Ok(Num::R(hi - lo));
            }
            _ => {}
        }
        // INTEG/AVG/RMS: Simpson's rule per segment; the midpoint value is the expression on
        // linearly interpolated operands (.ac: plain trapezoid on the evaluated points)
        let ym: V = if ac && complex {
            V::CA(
                (0..npts - 1)
                    .map(|i| ys.c_at(i).add(ys.c_at(i + 1)).div(C64::real(2.0)))
                    .collect(),
            )
        } else if ac {
            V::RA(
                (0..npts - 1)
                    .map(|i| (ys.re_at(i) + ys.re_at(i + 1)) / 2.0)
                    .collect(),
            )
        } else {
            let mids: Vec<f64> = (0..npts - 1).map(|i| (xs[i] + xs[i + 1]) / 2.0).collect();
            let v = self.wave(expr, Ctx::Mid(plot, &mids))?;
            match v {
                V::R(r) => V::RA(vec![r; mids.len()]),
                V::C(z) => V::CA(vec![z; mids.len()]),
                a => a,
            }
        };
        let noise = s.analysis == AnalysisKind::Noise;
        if self.cur_zero
            && ((0..npts).any(gone) || (0..ym.len().unwrap_or(0)).any(|i| no_level(ym.c_at(i))))
        {
            let op = s.op.log_name();
            if ac && complex {
                self.say(format!("no {op}: {NONE}"));
                return Ok(Num::R(f64::NAN));
            }
            self.say(format!("{op} {TAKEN}"));
        }
        let seg = |i: usize| (xs[i + 1] - xs[i]) / 6.0;
        // the width the segments cover (their telescoped sum) and the reference value of the
        // relative accumulation below (0 for a non-finite first sample: inf - inf would be NaN)
        let width = if npts > 0 { xs[npts - 1] - xs[0] } else { 0.0 };
        let rel0 = |c: f64| if c.is_finite() { c } else { 0.0 };
        if ac && !noise && matches!(s.op, MeasOp::Integ | MeasOp::Avg | MeasOp::Rms) {
            // LTspice 17.2.4 in .ac (every value is complex there, also re()/ph()/db()): the
            // exact integral of |z| (RMS: |z|^2) along the linear interpolation of the
            // expression's values in f, a real result independent of the phase (fixtures
            // tests/decks/meas/ac2..ac4: AVG/RMS/INTEG of V(out) on .lin and
            // .dec, of V(out)*V(out), of re() through a sign change and of ph() reproduced to
            // 6 digits; Simpson with |(z0+z1)/2| is 1e-5..5e-4 off, the signed real part
            // 0.42 vs 0.62). For |z|^2, a quadratic, Simpson with the midpoint is exact.
            let (mut s1, mut s2) = (0.0, 0.0);
            for i in 0..npts - 1 {
                let (a0, a1, m) = (abs_at(&ys, i), abs_at(&ys, i + 1), abs_at(&ym, i));
                s1 += (xs[i + 1] - xs[i]) * abs_lin_mean(ys.c_at(i), ys.c_at(i + 1));
                s2 += seg(i) * (a0 * a0 + 4.0 * (m * m) + a1 * a1);
            }
            let a0 = abs_at(&ys, 0);
            return Ok(Num::R(match (s.op, span > 0.0) {
                (MeasOp::Integ, _) => s1,
                (MeasOp::Avg, true) => s1 / span,
                (MeasOp::Rms, true) => (s2 / span).sqrt(),
                _ => a0,
            }));
        }
        if noise && matches!(s.op, MeasOp::Integ | MeasOp::Avg | MeasOp::Rms) {
            let mut sq = 0.0;
            for i in 0..npts - 1 {
                let (a0, a1, m) = (abs_at(&ys, i), abs_at(&ys, i + 1), abs_at(&ym, i));
                sq += seg(i) * (a0 * a0 + 4.0 * (m * m) + a1 * a1);
            }
            return Ok(Num::R(if s.op == MeasOp::Integ {
                sq.sqrt()
            } else if span > 0.0 {
                (sq / span).sqrt()
            } else {
                abs_at(&ys, 0)
            }));
        }
        match s.op {
            MeasOp::Integ => {
                if complex || ym.is_complex() {
                    let z0 = ys.c_at(0);
                    let c = if z0.re.is_finite() && z0.im.is_finite() {
                        z0
                    } else {
                        C64::default()
                    };
                    let d = |z: C64| z.add(c.neg());
                    let mut acc = C64::default();
                    for i in 0..npts - 1 {
                        let t = d(ys.c_at(i))
                            .add(C64::real(4.0).mul(d(ym.c_at(i))))
                            .add(d(ys.c_at(i + 1)));
                        acc = acc.add(C64::real(seg(i)).mul(t));
                    }
                    let acc = c.mul(C64::real(width)).add(acc);
                    Ok(Num::C(if backwards { acc.neg() } else { acc }))
                } else {
                    let c = rel0(ys.re_at(0));
                    let mut acc = 0.0;
                    for i in 0..npts - 1 {
                        let (d0, dm, d1) = (ys.re_at(i) - c, ym.re_at(i) - c, ys.re_at(i + 1) - c);
                        acc += seg(i) * (d0 + 4.0 * dm + d1);
                    }
                    let acc = c * width + acc;
                    Ok(Num::R(if backwards { -acc } else { acc }))
                }
            }
            MeasOp::Avg | MeasOp::Rms => {
                if complex && (0..npts).any(|i| ys.c_at(i).im != 0.0) {
                    return err(format!("{} of a complex operand", s.op.log_name()));
                }
                // Simpson on the deviations d = y - c from the first sample c, so a
                // constant gives exactly c (AVG) / |c| (RMS) instead of ~75 ulp of summation
                // noise: AVG = c W/span + S(d)/span, RMS^2 = c^2 W/span + (2c S(d) + S(d^2))/span
                // (W = covered width; Simpson is linear in the samples, so this is the same
                // quadrature, only rounded differently)
                let r0 = ys.re_at(0);
                let c = rel0(r0);
                let (mut s1, mut s2) = (0.0, 0.0);
                for i in 0..npts - 1 {
                    let (d0, d1, dm) = (ys.re_at(i) - c, ys.re_at(i + 1) - c, ym.re_at(i) - c);
                    s1 += seg(i) * (d0 + 4.0 * dm + d1);
                    if s.op == MeasOp::Rms {
                        s2 += seg(i) * (d0 * d0 + 4.0 * (dm * dm) + d1 * d1);
                    }
                }
                Ok(Num::R(match (s.op, span > 0.0) {
                    (MeasOp::Avg, true) => c * (width / span) + s1 / span,
                    (MeasOp::Avg, false) => r0,
                    (_, true) => (c * c * (width / span) + (2.0 * c * s1 + s2) / span).sqrt(),
                    (_, false) => r0.abs(),
                }))
            }
            _ => err("unknown operation"),
        }
    }
}

enum Count {
    N(i64),
    Last,
}

/// First and last frequency in or just beside `lo..hi` whose noise or gain the run could not give
/// (`.noise ... hb` close to the line of an oscillator).
fn unknown_noise(plot: &Plot, lo: f64, hi: f64) -> Option<(f64, f64)> {
    let x = plot.x();
    let near = |i: usize| {
        x[i] >= lo && x[i] <= hi
            || x[i] < lo && x.get(i + 1).is_some_and(|&n| n > lo)
            || x[i] > hi && i > 0 && x[i - 1] < hi
    };
    let mut at = None;
    for name in ["gain", "v(onoise)"] {
        let Some(c) = plot.column(name) else { continue };
        for i in (0..x.len()).filter(|&i| near(i)) {
            let gone = match c {
                Column::Real(v) => v[i].is_nan(),
                Column::Complex(v) => v[i].re.is_nan(),
            };
            if gone {
                let (a, b) = at.unwrap_or((x[i], x[i]));
                at = Some((py_min(a, x[i]), py_max(b, x[i])));
            }
        }
    }
    at
}

fn to_num(v: V) -> Num {
    match v {
        V::R(x) => Num::R(x),
        V::C(z) => Num::C(z),
        // not reached: callers check scalars
        V::RA(a) => Num::R(a.first().copied().unwrap_or(f64::NAN)),
        V::CA(a) => Num::C(a.first().copied().unwrap_or_default()),
    }
}

/// The mean of |z0 + t·(z1 - z0)| over t in [0, 1], in closed form: with b = z1 - z0,
/// |z0 + t·b|² = |b|²·((t + p)² + k), p = Re(z0·b̄)/|b|², k = (Im(z0·b̄)/|b|²)², and
/// ∫ sqrt(u² + k) du = (u·sqrt(u² + k) + k·asinh(u/√k))/2 (k = 0: u·|u|/2, a real segment
/// through zero).
fn abs_lin_mean(z0: C64, z1: C64) -> f64 {
    let (br, bi) = (z1.re - z0.re, z1.im - z0.im);
    let a2 = br * br + bi * bi;
    if a2 == 0.0 {
        return z0.abs();
    }
    let p = (z0.re * br + z0.im * bi) / a2;
    let q = (z0.im * br - z0.re * bi) / a2;
    let k = q * q;
    let f = |u: f64| {
        let r = (u * u + k).sqrt();
        u * r
            + if k > 0.0 {
                k * fs_libm::asinh(u / k.sqrt())
            } else {
                0.0
            }
    };
    0.5 * a2.sqrt() * (f(1.0 + p) - f(p))
}

fn abs_at(v: &V, i: usize) -> f64 {
    if v.is_complex() {
        v.c_at(i).abs()
    } else {
        v.re_at(i).abs()
    }
}

/// Python `max(a, b)` / `min(a, b)` (first argument kept unless the second compares greater/less).
fn py_max(a: f64, b: f64) -> f64 {
    if b > a { b } else { a }
}
fn py_min(a: f64, b: f64) -> f64 {
    if b < a { b } else { a }
}

/// `expr` names a network-parameter column of the plot (`db(S21(v1))`).
fn has_net_column(expr: &str, plot: &Plot) -> bool {
    let mut words = expr.split(|c: char| !(c.is_alphanumeric() || c == '_'));
    if !words.any(|w| fs_ir::output::net_type(w).is_some()) {
        return false;
    }
    fn any(n: &Node, f: &dyn Fn(&str) -> bool) -> bool {
        match n {
            Node::Probe(t) => f(t),
            Node::Num(_) | Node::Name(_) => false,
            Node::Un(_, a) => any(a, f),
            Node::Bin(_, a, b) => any(a, f) || any(b, f),
            Node::Tern(a, b, c) => any(a, f) || any(b, f) || any(c, f),
            Node::Call(_, v) => v.iter().any(|a| any(a, f)),
        }
    }
    parse(expr).is_ok_and(|n| any(&n, &|t| plot.column(&t.to_lowercase()).is_some()))
}

/// meas.py's `re.search(r"\b[vi]\s*\(", expr, re.I)`.
fn has_probe(s: &str) -> bool {
    let cs: Vec<char> = s.chars().collect();
    // the axis as a bare name: LTspice's `.meas tran m param time` is the last time point, also
    // when a `.param time` exists (probe front/parity/shd_time: 1e-6, not the .param's 5)
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let mut k = 0;
    while k < cs.len() {
        if word(cs[k]) {
            let st = k;
            while k < cs.len() && word(cs[k]) {
                k += 1;
            }
            let w: String = cs[st..k].iter().collect::<String>().to_lowercase();
            let mut j = k;
            while j < cs.len() && cs[j].is_whitespace() {
                j += 1;
            }
            let call = j < cs.len() && cs[j] == '(';
            if !call && matches!(w.as_str(), "time" | "frequency" | "freq") {
                return true;
            }
            // any probe function the tokenizer reads as a probe (`Id(M1)`, `Ix(u1:a)`)
            if call && super::expr::is_probe(&w) {
                return true;
            }
        } else {
            k += 1;
        }
    }
    for (k, &c) in cs.iter().enumerate() {
        if !matches!(c, 'v' | 'V' | 'i' | 'I') {
            continue;
        }
        if k > 0 && (cs[k - 1].is_alphanumeric() || cs[k - 1] == '_') {
            continue;
        }
        let mut j = k + 1;
        while j < cs.len() && cs[j].is_whitespace() {
            j += 1;
        }
        if j < cs.len() && cs[j] == '(' {
            return true;
        }
    }
    false
}

/// A node probe in LTspice's column spelling: every `.`/`:`-separated path segment
/// without a leading `x`, `:`-joined, the last segment kept (`v(xu1.n007)` and `v(xu1:n007)`
/// -> `v(u1:n007)`, `v(xu1.x2.mid)` -> `v(u1:2:mid)`); other keys unchanged. A fallback for
/// spellings LTspice itself does not resolve; the key as written is looked up first.
pub fn lt_probe(key: &str) -> String {
    let Some(inner) = key.strip_prefix("v(").and_then(|s| s.strip_suffix(')')) else {
        return key.to_string();
    };
    if !inner.contains(['.', ':']) {
        return key.to_string();
    }
    let conv = |node: &str| -> String {
        let parts: Vec<&str> = node.split(['.', ':']).collect();
        let (leaf, path) = parts.split_last().expect("non-empty");
        let mut out: Vec<&str> = path
            .iter()
            .map(|p| p.strip_prefix(['x', 'X']).unwrap_or(p))
            .collect();
        out.push(leaf);
        out.join(":")
    };
    let args: Vec<String> = inner.split(',').map(|a| conv(a.trim())).collect();
    format!("v({})", args.join(","))
}

/// `Id(Z1)` / `Is(Z1)` of an IGBT, the names of LTspice 17, as the columns `Ic(Z1)` / `Ie(Z1)`
/// LTspice 26 and fastspice write; every other key unchanged.
fn z17_probe(key: &str) -> String {
    let leaf = key.rsplit(['(', ':', '.']).next().unwrap_or("");
    match key.get(..3) {
        Some("id(") if leaf.starts_with('z') => format!("ic{}", &key[2..]),
        Some("is(") if leaf.starts_with('z') => format!("ie{}", &key[2..]),
        _ => key.to_string(),
    }
}

/// LTspice `x:y` node paths -> flattened `xx.y` names.
fn hier_probe(key: &str) -> String {
    let Some(inner) = key.strip_prefix("v(").and_then(|s| s.strip_suffix(')')) else {
        return key.to_string();
    };
    if !inner.contains(':') {
        return key.to_string();
    }
    let conv = |node: &str| -> String {
        let parts: Vec<&str> = node.split(':').collect();
        let (leaf, path) = parts.split_last().expect("non-empty");
        let mut out: Vec<String> = path
            .iter()
            .map(|p| {
                if p.to_lowercase().starts_with('x') {
                    p.to_string()
                } else {
                    format!("x{p}")
                }
            })
            .collect();
        out.push(leaf.to_string());
        out.join(".")
    };
    let args: Vec<String> = inner.split(',').map(|a| conv(a.trim())).collect();
    format!("v({})", args.join(","))
}

/// numpy `interp(t, xp, fp)` for one point: the last sample `<= t` is the left end; exact hits
/// and the last sample return the sample value; `slope*(t - x0) + y0`, with numpy's NaN retry.
pub fn np_interp(t: f64, xp: &[f64], fp: &[f64]) -> f64 {
    let n = xp.len();
    if n == 0 {
        return f64::NAN;
    }
    if t.is_nan() {
        return t;
    }
    if t < xp[0] {
        return fp[0];
    }
    if t > xp[n - 1] {
        return fp[n - 1];
    }
    // last j with xp[j] <= t
    let j = xp.partition_point(|&v| v <= t) - 1;
    interp_at(t, xp, fp, j)
}

/// `np_interp` at many points `m` (the INTEG/AVG/RMS segment midpoints, ascending): the same
/// value bit for bit, but a cursor walks the axis instead of one binary search per point.
/// Only on a sorted, NaN-free axis (`Plot::x_sorted`, decided
/// once per plot): there the last sample `<= t` is unique, so the cursor and `partition_point`
/// agree; an unsorted axis keeps the per-point `np_interp`. NaN and out-of-range points take
/// `np_interp`'s early returns; a point below the previous one, or more than a few samples
/// beyond it, falls back to a binary search (on the remaining axis), so unordered or sparse
/// points cost no more than before.
fn interp_mids(m: &[f64], xp: &[f64], fp: &[f64], xp_sorted: bool) -> Vec<f64> {
    let n = xp.len();
    if !xp_sorted || n == 0 {
        return m.iter().map(|&t| np_interp(t, xp, fp)).collect();
    }
    const WALK: usize = 8;
    // the previous in-range point and its segment start
    let mut cur: Option<(f64, usize)> = None;
    m.iter()
        .map(|&t| {
            if t.is_nan() || t < xp[0] || t > xp[n - 1] {
                return np_interp(t, xp, fp);
            }
            let j = match cur {
                // xp[jp] <= tp <= t and xp is sorted: the answer lies at or after jp
                Some((tp, jp)) if t >= tp => {
                    let mut j = jp;
                    let mut k = 0;
                    while k < WALK && j + 1 < n && xp[j + 1] <= t {
                        j += 1;
                        k += 1;
                    }
                    if k == WALK && j + 1 < n && xp[j + 1] <= t {
                        j += xp[j..].partition_point(|&v| v <= t) - 1;
                    }
                    j
                }
                _ => xp.partition_point(|&v| v <= t) - 1,
            };
            cur = Some((t, j));
            interp_at(t, xp, fp, j)
        })
        .collect()
}

/// The interpolation of `np_interp` once `j` (the last sample `<= t`, `t` inside the axis and
/// not NaN) is known.
#[inline]
fn interp_at(t: f64, xp: &[f64], fp: &[f64], j: usize) -> f64 {
    let n = xp.len();
    // non-finite samples (float32 overflow to inf): LTspice interpolates as
    // y0 + (y1 - y0)*frac even on a sample, so inf data gives NaN (probe f32meas: FIND of a
    // 1e200 node prints nan); numpy would return the inf
    let seg = if j == n - 1 { j.saturating_sub(1) } else { j };
    if n > 1 && !(fp[seg].is_finite() && fp[seg + 1].is_finite()) {
        let frac = (t - xp[seg]) / (xp[seg + 1] - xp[seg]);
        return fp[seg] + (fp[seg + 1] - fp[seg]) * frac;
    }
    if j == n - 1 || xp[j] == t {
        return fp[j];
    }
    let slope = (fp[j + 1] - fp[j]) / (xp[j + 1] - xp[j]);
    let mut r = slope * (t - xp[j]) + fp[j];
    if r.is_nan() {
        r = slope * (t - xp[j + 1]) + fp[j + 1];
        if r.is_nan() && fp[j] == fp[j + 1] {
            r = fp[j];
        }
    }
    r
}

/// meas.py `_interp`: scalars pass through; outside the axis the end segment is extrapolated
/// (only `.ac` gets there); inside, numpy `interp` per component.
fn interp_end(x: &[f64], y: &V, at: f64) -> Num {
    match y {
        V::R(r) => return Num::R(*r),
        V::C(z) => return Num::C(*z),
        _ => {}
    }
    let n = x.len();
    if n > 1 && (at < x[0] || at > x[n - 1]) {
        let i = if at < x[0] { 0 } else { n - 2 };
        if y.is_complex() {
            let (a, b) = (y.c_at(i), y.c_at(i + 1));
            let f = at - x[i];
            let dx = x[i + 1] - x[i];
            // y[i] + (y[i+1] - y[i]) * (at - x[i]) / (x[i+1] - x[i]) in numpy complex arithmetic
            let d = b.sub(a).mul(C64::real(f)).div(C64::real(dx));
            return Num::C(a.add(d));
        }
        let (a, b) = (y.re_at(i), y.re_at(i + 1));
        return Num::R(a + (b - a) * (at - x[i]) / (x[i + 1] - x[i]));
    }
    match y {
        V::CA(v) => {
            let re: Vec<f64> = v.iter().map(|z| z.re).collect();
            let im: Vec<f64> = v.iter().map(|z| z.im).collect();
            Num::C(C64::new(np_interp(at, x, &re), np_interp(at, x, &im)))
        }
        V::RA(v) => Num::R(np_interp(at, x, v)),
        _ => unreachable!(),
    }
}

/// meas.py `_crossings`: linear interpolation of the sign changes of `d` (real part); a run
/// that starts exactly on the value counts as a crossing in the direction it leaves; crossings
/// before `td` are dropped.
fn crossings(x: &[f64], d: &V, edge: Edge, td: f64) -> Vec<f64> {
    let Some(n) = d.len() else {
        return Vec::new();
    };
    let dv: Vec<f64> = (0..n).map(|i| d.re_at(i)).collect();
    let mut xs = Vec::new();
    for i in 0..n.saturating_sub(1) {
        let (a, b) = (dv[i], dv[i + 1]);
        let rise = a < 0.0 && b >= 0.0;
        let fall = a > 0.0 && b <= 0.0;
        let sel = match edge {
            Edge::Rise => rise,
            Edge::Fall => fall,
            Edge::Cross => rise || fall,
        };
        if sel {
            let frac = -a / (b - a);
            xs.push(x[i] + frac * (x[i + 1] - x[i]));
        }
    }
    if n > 1 && dv[0] == 0.0 {
        let first = match dv.iter().find(|&&v| v != 0.0) {
            Some(&v) if v > 0.0 => Edge::Rise,
            Some(_) => Edge::Fall,
            None => Edge::Rise,
        };
        if edge == Edge::Cross || edge == first {
            xs.insert(0, x[0]);
        }
    }
    xs.retain(|&v| v >= td);
    xs
}

/// Points on [lo, hi] including linearly interpolated end points (meas.py `_segment`).
/// `x_sorted`: `x` is non-decreasing and NaN-free (`Plot::x_sorted`), so the samples strictly
/// inside the window are one index range found by two binary searches (same set as the scan).
fn segment(x: &[f64], x_sorted: bool, y: &V, lo: f64, hi: f64) -> (Vec<f64>, V) {
    let n = x.len();
    let sel: Vec<usize> = if x_sorted && !lo.is_nan() {
        // (a NaN `hi` gives b = 0: empty, as the scan; a NaN `lo` would give a = 0, so it
        // takes the scan, which selects nothing)
        let a = x.partition_point(|&v| v <= lo);
        let b = x.partition_point(|&v| v < hi);
        (a..b.max(a)).collect()
    } else {
        (0..n).filter(|&i| x[i] > lo && x[i] < hi).collect()
    };
    let mut xs = Vec::with_capacity(sel.len() + 2);
    xs.push(lo);
    xs.extend(sel.iter().map(|&i| x[i]));
    xs.push(hi);
    // a scalar becomes a constant waveform (its end points then go through np_interp: inf
    // gives NaN there); an array is used in place, not copied
    let spread;
    let full = match y {
        V::R(r) => {
            spread = V::RA(vec![*r; n]);
            &spread
        }
        V::C(z) => {
            spread = V::CA(vec![*z; n]);
            &spread
        }
        a => a,
    };
    let ys = if full.is_complex() {
        let mut v = Vec::with_capacity(xs.len());
        v.push(interp_end(x, full, lo).to_c());
        v.extend(sel.iter().map(|&i| full.c_at(i)));
        v.push(interp_end(x, full, hi).to_c());
        V::CA(v)
    } else {
        let mut v = Vec::with_capacity(xs.len());
        v.push(interp_end(x, full, lo).re());
        v.extend(sel.iter().map(|&i| full.re_at(i)));
        v.push(interp_end(x, full, hi).re());
        V::RA(v)
    };
    (xs, ys)
}

/// DERIV: slope of the segment holding the point (the last sample `<= at` starts it).
fn derivative(x: &[f64], y: &V, at: f64) -> Num {
    if y.is_scalar() || x.len() < 2 {
        return Num::R(0.0);
    }
    let n = x.len();
    let i = (x.partition_point(|&v| v <= at) as i64 - 1).clamp(0, n as i64 - 2) as usize;
    let dx = x[i + 1] - x[i];
    if y.is_complex() {
        Num::C(y.c_at(i + 1).sub(y.c_at(i)).div(C64::real(dx)))
    } else {
        Num::R((y.re_at(i + 1) - y.re_at(i)) / dx)
    }
}

/// numpy `argmax`: first maximum; a NaN wins at its first occurrence.
fn np_argmax(k: &[f64]) -> usize {
    let mut best = 0;
    for (i, &v) in k.iter().enumerate() {
        if v.is_nan() {
            return i;
        }
        if v > k[best] {
            best = i;
        }
    }
    best
}
fn np_argmin(k: &[f64]) -> usize {
    let mut best = 0;
    for (i, &v) in k.iter().enumerate() {
        if v.is_nan() {
            return i;
        }
        if v < k[best] {
            best = i;
        }
    }
    best
}
/// LTspice 17.2.4's MAX/MIN/PP over real samples (probe tests/decks/meas/measfn_nan): a
/// NaN sample never wins (the scan starts at -inf / inf and keeps the first strictly larger /
/// smaller sample), so an all-NaN wave gives MAX -inf, MIN inf, PP -inf; `None` when no sample
/// beats the start.
fn lt_argmax(k: &[f64]) -> Option<usize> {
    let mut best: Option<usize> = None;
    let mut bv = f64::NEG_INFINITY;
    for (i, &v) in k.iter().enumerate() {
        if v > bv {
            bv = v;
            best = Some(i);
        }
    }
    best
}
fn lt_argmin(k: &[f64]) -> Option<usize> {
    let mut best: Option<usize> = None;
    let mut bv = f64::INFINITY;
    for (i, &v) in k.iter().enumerate() {
        if v < bv {
            bv = v;
            best = Some(i);
        }
    }
    best
}

// ---------------------------------------------------------------- operators and functions

fn binop(op: &str, a: &V, b: &V) -> Result<V, String> {
    let t = |c: bool| truth(c);
    match op {
        "+" => bin(a, b, |x, y| x + y, C64::add),
        "-" => bin(a, b, |x, y| x - y, C64::sub),
        "*" => bin(a, b, |x, y| x * y, C64::mul),
        "/" => {
            if a.is_scalar() && b.is_scalar() && !a.is_complex() && !b.is_complex() {
                // Python scalar division with meas.py's zero rule
                let (x, y) = (a.re_at(0), b.re_at(0));
                Ok(V::R(if y != 0.0 {
                    x / y
                } else if x != 0.0 || x.is_nan() {
                    f64::INFINITY.copysign(x)
                } else {
                    f64::NAN
                }))
            } else {
                // on waveforms LTspice divides by zero as +-1e308 and 0/0 = 0 (probes
                // front/parity/var_tran d1-d3, mw_ndiv, mw_zz5)
                bin(a, b, vdiv, C64::div)
            }
        }
        "**" => bin(a, b, fs_libm::pow, C64::pow),
        "&" | "&&" => bin_re(a, b, |x, y| t(x > 0.5 && y > 0.5)),
        "|" | "||" => bin_re(a, b, |x, y| t(x > 0.5 || y > 0.5)),
        "^" => bin_re(a, b, |x, y| t((x > 0.5) != (y > 0.5))),
        "==" | "=" => bin_re(a, b, |x, y| t(x == y)),
        "!=" | "<>" => bin_re(a, b, |x, y| t(x != y)),
        "<" => bin_re(a, b, |x, y| t(x < y)),
        ">" => bin_re(a, b, |x, y| t(x > y)),
        "<=" => bin_re(a, b, |x, y| t(x <= y)),
        ">=" => bin_re(a, b, |x, y| t(x >= y)),
        _ => Err(format!("operator {op}")),
    }
}

fn vdiv(x: f64, y: f64) -> f64 {
    if y != 0.0 {
        x / y
    } else if x > 0.0 {
        crate::meas::value::WAVE_BIG
    } else if x < 0.0 {
        -crate::meas::value::WAVE_BIG
    } else if x == 0.0 {
        0.0
    } else {
        x
    }
}

fn is_func(f: &str) -> bool {
    matches!(
        f,
        "abs"
            | "mag"
            | "ph"
            | "phase"
            | "re"
            | "real"
            | "im"
            | "imag"
            | "db"
            | "sqrt"
            | "exp"
            | "ln"
            | "log"
            | "log10"
            | "sin"
            | "cos"
            | "tan"
            | "asin"
            | "acos"
            | "atan"
            | "arcsin"
            | "arccos"
            | "arctan"
            | "sinh"
            | "cosh"
            | "tanh"
            | "asinh"
            | "acosh"
            | "atanh"
            | "atan2"
            | "hypot"
            | "floor"
            | "ceil"
            | "int"
            | "round"
            | "sgn"
            | "u"
            | "stp"
            | "uramp"
            | "buf"
            | "inv"
            | "min"
            | "max"
            | "pow"
            | "pwr"
            | "pwrs"
            | "limit"
            | "table"
    )
}

const LN_10: f64 = std::f64::consts::LN_10;
const DEG: f64 = 180.0 / std::f64::consts::PI;
const RAD: f64 = std::f64::consts::PI / 180.0;

/// meas.py `_log`: complex principal log; real arrays numpy log (0 -> -inf, < 0 -> NaN); real
/// scalars `math.log(x) if x > 0 else nan`.
fn log_v(a: &V) -> V {
    match a {
        // ln(0) = -inf like LTspice 17.2.4 (probe measfn_dom p12; meas.py gave NaN)
        V::R(x) => V::R(if *x >= 0.0 {
            fs_libm::log(*x)
        } else {
            f64::NAN
        }),
        V::RA(v) => V::RA(
            v.iter()
                .map(|&x| {
                    if x.is_finite() {
                        wave_sat(fs_libm::log(x))
                    } else {
                        fs_libm::log(x)
                    }
                })
                .collect(),
        ),
        V::C(z) => V::C(z.ln()),
        V::CA(v) => V::CA(v.iter().map(|z| z.ln()).collect()),
    }
}

fn div_scalar(a: V, d: f64) -> V {
    map(&a, |x| x / d, |z| z.div(C64::real(d)))
}

/// `deg`: the `.meas` angle unit (degrees) applies; false for `.param` text and `{...}`.
/// `real`: not in a card of an `.ac` or `.hb`, so every voltage and current is a real number.
fn call_builtin(name: &str, a: Vec<V>, deg: bool, real: bool) -> Result<V, Stop> {
    let need = |k: usize| -> Result<(), Stop> {
        if a.len() != k {
            err(format!("{name}() expects {k} arguments, got {}", a.len()))
        } else {
            Ok(())
        }
    };
    let real_only = |v: &V| -> Result<(), Stop> {
        if v.is_complex() {
            err(format!("{name}() of a complex operand is not supported"))
        } else {
            Ok(())
        }
    };
    let unary_real = |f: fn(f64) -> f64| -> Result<V, Stop> {
        need(1)?;
        real_only(&a[0])?;
        Ok(map(&a[0], f, |z| z))
    };
    match name {
        "abs" | "mag" => {
            need(1)?;
            Ok(map_to_re(&a[0], f64::abs, C64::abs))
        }
        "ph" | "phase" => {
            need(1)?;
            Ok(map_to_re(
                &a[0],
                |x| truth(x < 0.0) * 180.0,
                |z| z.arg() * DEG,
            ))
        }
        "re" | "real" => {
            need(1)?;
            Ok(map_to_re(&a[0], |x| x, |z| z.re))
        }
        "im" | "imag" => {
            need(1)?;
            Ok(map_to_re(&a[0], |_| 0.0, |z| z.im))
        }
        "db" => {
            need(1)?;
            let x = &a[0];
            let neg = !x.is_complex() && (0..x.len().unwrap_or(1)).any(|i| x.re_at(i) < 0.0);
            let arg = if neg {
                match x {
                    V::R(r) => V::C(C64::real(*r)),
                    _ => V::CA(x.c_vec(x.len().unwrap_or(1))),
                }
            } else {
                x.clone()
            };
            let level = |x: &V| {
                let l = div_scalar(log_v(x), LN_10);
                verr(bin(&V::R(20.0), &l, |p, q| p * q, C64::mul))
            };
            // an exact 0 has the dB of a real 0 on this path too: the complex logarithm of 0 is
            // -inf + 0j, and its division and product are no number
            let none = |z: &C64| z.re == 0.0 && z.im == 0.0;
            let db = match (level(&arg)?, &arg) {
                (V::C(_), V::C(z)) if none(z) => V::C(C64::real(level(&V::R(0.0))?.re_at(0))),
                (V::CA(mut d), V::CA(z)) if z.iter().any(none) => {
                    let zero = C64::real(level(&V::RA(vec![0.0]))?.re_at(0));
                    for (d, _) in d.iter_mut().zip(z).filter(|(_, z)| none(z)) {
                        *d = zero;
                    }
                    V::CA(d)
                }
                (db, _) => db,
            };
            // the dB of a negative voltage are those of its magnitude, a real number: with the
            // imaginary part of its logarithm (20 pi / ln 10 = 27.3) max(), abs() and MAX took
            // the magnitude of that complex number, which no output shows
            Ok(if neg && real {
                map_to_re(&db, |x| x, |z| z.re)
            } else {
                db
            })
        }
        "sqrt" => {
            // LTspice .meas: sqrt of a negative value is NaN (probe tr6misc: sqrt(-4)=nan);
            // meas.py returns 0 there.
            need(1)?;
            Ok(map(&a[0], f64::sqrt, C64::sqrt))
        }
        "exp" => {
            need(1)?;
            Ok(map(&a[0], fs_libm::exp, C64::exp))
        }
        "ln" | "log" => {
            need(1)?;
            Ok(log_v(&a[0]))
        }
        "log10" => {
            need(1)?;
            Ok(div_scalar(log_v(&a[0]), LN_10))
        }
        // In `.meas` expressions LTspice 17.2.4 measures angles in DEGREES (probe
        // meas/mtrig: sin(30)=0.5, atan2(1,1)=45, asin(0.5)=30), while `.param` values, `{...}`
        // groups and behavioral sources use radians (mtrig t12 pa=atan2(1,1)=0.785398, t19).
        "sin" if deg => unary_real(|x| fs_libm::sin(x * RAD)),
        "cos" if deg => unary_real(|x| fs_libm::cos(x * RAD)),
        "tan" if deg => unary_real(|x| fs_libm::tan(x * RAD)),
        "asin" | "arcsin" if deg => unary_real(|x| fs_libm::asin(x) * DEG),
        "acos" | "arccos" if deg => unary_real(|x| fs_libm::acos(x) * DEG),
        "atan" | "arctan" if deg => unary_real(|x| fs_libm::atan(x) * DEG),
        "atan2" if deg => {
            need(2)?;
            verr(bin_re(&a[0], &a[1], |y, x| fs_libm::atan2(y, x) * DEG))
        }
        "sin" => unary_real(fs_libm::sin),
        "cos" => unary_real(fs_libm::cos),
        "tan" => unary_real(fs_libm::tan),
        "asin" | "arcsin" => unary_real(fs_libm::asin),
        "acos" | "arccos" => unary_real(fs_libm::acos),
        "atan" | "arctan" => unary_real(fs_libm::atan),
        "sinh" => unary_real(fs_libm::sinh),
        "cosh" => unary_real(fs_libm::cosh),
        "tanh" => unary_real(fs_libm::tanh),
        "asinh" => unary_real(fs_libm::asinh),
        // 0 below 1 (LTspice 17.2.4: acosh(0.5) = acosh(-3) = 0), as in `.param`
        "acosh" => unary_real(fs_spec::exprop::acosh),
        // LTspice's law (linear branch for |x| > x_c), as in `.param` and B sources
        "atanh" => unary_real(fs_spec::exprop::atanh),
        "atan2" => {
            need(2)?;
            verr(bin_re(&a[0], &a[1], fs_libm::atan2))
        }
        "hypot" => {
            need(2)?;
            verr(bin_re(&a[0], &a[1], fs_libm::hypot))
        }
        "floor" => {
            need(1)?;
            Ok(map_re(&a[0], f64::floor))
        }
        "ceil" => {
            need(1)?;
            Ok(map_re(&a[0], f64::ceil))
        }
        "int" => {
            need(1)?;
            Ok(map_re(&a[0], f64::trunc))
        }
        "round" => {
            need(1)?;
            Ok(map_re(&a[0], |x| np_sign(x) * (x.abs() + 0.5).floor()))
        }
        "sgn" => {
            need(1)?;
            Ok(map_re(&a[0], np_sign))
        }
        // LTspice: stp(x) is u(x) (fixture front/consts: stp(0)=0)
        "u" | "stp" => {
            need(1)?;
            Ok(map_re(&a[0], |x| truth(x > 0.0)))
        }
        "uramp" => {
            need(1)?;
            Ok(map_re(&a[0], |x| np_max(x, 0.0)))
        }
        "buf" => {
            need(1)?;
            Ok(map_re(&a[0], |x| truth(x > 0.5)))
        }
        "inv" => {
            need(1)?;
            Ok(map_re(&a[0], |x| truth(x <= 0.5)))
        }
        "min" | "max" => {
            need(2)?;
            if a[0].is_complex() || a[1].is_complex() {
                if name == "min" {
                    verr(select_by(&a[0], &a[1], |_, x, y| x.abs() <= y.abs()))
                } else {
                    verr(select_by(&a[0], &a[1], |_, x, y| x.abs() >= y.abs()))
                }
            } else if name == "min" {
                verr(bin_re(&a[0], &a[1], np_min))
            } else {
                verr(bin_re(&a[0], &a[1], np_max))
            }
        }
        "pow" => {
            need(2)?;
            verr(bin(&a[0], &a[1], fs_libm::pow, C64::pow))
        }
        "pwr" => {
            need(2)?;
            let m = map_to_re(&a[0], f64::abs, C64::abs);
            verr(bin(&m, &a[1], fs_libm::pow, C64::pow))
        }
        "pwrs" => {
            need(2)?;
            let m = map_to_re(&a[0], f64::abs, C64::abs);
            let p = verr(bin(&m, &a[1], fs_libm::pow, C64::pow))?;
            let s = map_re(&a[0], np_sign);
            verr(bin(&s, &p, |x, y| x * y, C64::mul))
        }
        "limit" => {
            need(3)?;
            let r = [&a[0], &a[1], &a[2]];
            verr(nary_re(&r, |v| {
                let (lo, hi) = (np_min(v[1], v[2]), np_max(v[1], v[2]));
                np_min(np_max(v[0], lo), hi)
            }))
        }
        "table" => {
            if a.len() < 3 || a.len() % 2 == 0 {
                return err("table() needs x followed by x,y pairs");
            }
            if a[1..].iter().any(|p| !p.is_scalar()) {
                return err("table() points must be constants");
            }
            let mut pts: Vec<(f64, f64)> = a[1..]
                .chunks(2)
                .map(|c| (c[0].re_at(0), c[1].re_at(0)))
                .collect();
            // numpy argsort(kind="stable")
            pts.sort_by(|p, q| p.0.partial_cmp(&q.0).unwrap_or(std::cmp::Ordering::Equal));
            let xs: Vec<f64> = pts.iter().map(|p| p.0).collect();
            let ys: Vec<f64> = pts.iter().map(|p| p.1).collect();
            Ok(map_re(&a[0], |x| np_interp(x, &xs, &ys)))
        }
        // LTspice 17.2.4 probe tests/decks/meas/mmod.net: the floored remainder in the
        // fused form x - y·floor(x/y) with one rounding (mod(1e20,3) = 4096, which only the
        // fused product gives; mod(-7,3) = 2, mod(7,-3) = -2, mod(7.5,2) = 1.5), and x for y = 0
        // (mod(7,0) = 7)
        "mod" => {
            need(2)?;
            real_only(&a[0])?;
            real_only(&a[1])?;
            verr(bin_re(&a[0], &a[1], meas_mod))
        }
        // (same probe): x·x (square(1e200) = inf, square(-1e-200) = 0)
        "square" => unary_real(|x| x * x),
        // LTspice 17.2.4 .meas knows these but fastspice does not evaluate them: loud
        _ if LT_MEAS_FUNCS_UNSUPPORTED.contains(&name) => {
            err(format!("unsupported function {name}()"))
        }
        // any other name is unknown to LTspice's .meas too: `Measurement "x" FAIL'ed`
        // (probes tests/decks/meas/mfunc.net: cbrt, fabs, erf, sinc, ddt, ... and
        // tests/decks/meas/mfail.net: par(), foo())
        _ => fail(FailReason::Syntax(format!("unknown function {name}()"))),
    }
}

/// `.meas` mod(x, y) as LTspice 17.2.4 evaluates it: `fma(-y, floor(x/y), x)`, and
/// `x` for `y == 0` (`fs_libm::fma`: the one central, correctly rounded fma).
fn meas_mod(x: f64, y: f64) -> f64 {
    if y == 0.0 {
        x
    } else {
        fs_libm::fma(-y, (x / y).floor(), x)
    }
}

/// Function names LTspice 17.2.4's `.meas` evaluates that fastspice does not (probe
/// tests/decks/meas/mfunc.net: they print values in LTspice). rand/random/white are LTspice's
/// own deterministic noise generator (probes tests/decks/meas/mrand.net, mrandb.net:
/// rand(n) is a 32-bit value / 2^32 per integer n, 0.5 for n <= 0; random and white
/// interpolate it with a smoothstep), whose values fastspice cannot reproduce exactly: loud.
const LT_MEAS_FUNCS_UNSUPPORTED: [&str; 3] = ["rand", "random", "white"];

#[cfg(test)]
mod tests {
    use super::*;

    /// switch-spike rule ([`switch_spike`]): window, decay and materiality.
    #[test]
    fn switch_spike_rule() {
        // flip step (1, 2], resolution 1: window (1, 3]
        let flips = [[1.0, 2.0, 1.0]];
        let cx = SpikeCx {
            flips: &flips,
            hj: 0.0,
        };
        let xs = [0.0, 1.0, 2.0, 2.5, 3.0, 4.0, 5.0];
        // a spike at the flip that is gone by the window end: fires
        let spike = [0.0, 0.0, 10.0, 1.0, 0.5, 0.5, 0.5];
        let h = switch_spike(cx, &xs, &spike, 2, true).expect("spike fires");
        assert_eq!((h.x, h.t_flip, h.window, h.rest), (2.0, 2.0, 1.0, 0.5));
        // a jump that stays (a load switched in): no spike
        let step = [0.0, 0.0, 10.0, 10.0, 9.9, 9.8, 9.7];
        assert_eq!(switch_spike(cx, &xs, &step, 2, true), None);
        // decayed by less than half of the excursion at the window end: no spike
        let slow = [0.0, 0.0, 10.0, 8.0, 6.0, 1.0, 0.0];
        assert_eq!(switch_spike(cx, &xs, &slow, 2, true), None);
        // the extremum after the window: not the flip's
        assert_eq!(switch_spike(cx, &xs, &spike, 5, true), None);
        // before the first flip: none
        assert_eq!(switch_spike(cx, &xs, &spike, 1, true), None);
        // immaterial: a larger value elsewhere comes within 1 % of the range
        let flat = [9.95, 0.0, 10.0, 1.0, 0.5, 0.5, 0.5];
        assert_eq!(switch_spike(cx, &xs, &flat, 2, true), None);
        // a downward spike for MIN
        let dip: Vec<f64> = spike.iter().map(|v| -v).collect();
        assert!(switch_spike(cx, &xs, &dip, 2, false).is_some());
        // a located flip (`fs_swloc`, flip step <= hj): the window is hj, not h_ref
        let xs3 = [0.0, 1.0, 1.9, 2.0, 2.05, 3.0, 4.0];
        let ys3 = [0.0, 0.0, 0.0, 10.0, 0.5, 0.5, 0.5];
        let flips = [[1.9, 2.0, 1.0]];
        let cx = SpikeCx {
            flips: &flips,
            hj: 0.2,
        };
        let h = switch_spike(cx, &xs3, &ys3, 3, true).expect("located spike fires");
        assert_eq!(h.window, 0.2);
        // a flip step longer than hj was not located: the window is h_ref
        let cx = SpikeCx {
            flips: &flips,
            hj: 0.04,
        };
        let h = switch_spike(cx, &xs3, &ys3, 3, true).expect("unlocated spike fires");
        assert_eq!(h.window, 1.0);
        // ... and its window ends before the decay: the value at 2.2 (interpolated, 6.4) is
        // not back by half of the excursion
        let late = [0.0, 0.0, 0.0, 10.0, 1.0, 0.5, 0.5];
        let xs2 = [0.0, 1.0, 1.9, 2.0, 2.5, 3.0, 4.0];
        let flips = [[1.9, 2.0, 1.0]];
        let cx = SpikeCx {
            flips: &flips,
            hj: 0.1,
        };
        // value at 2.1: 10 - 9 * 0.2 = 8.2, back by 1.8 of 10: no spike
        assert_eq!(switch_spike(cx, &xs2, &late, 3, true), None);
    }

    #[test]
    fn interp_rules() {
        let x = [0.0, 1.0, 1.0, 2.0];
        let y = [0.0, 10.0, 20.0, 40.0];
        assert_eq!(np_interp(0.5, &x, &y), 5.0);
        assert_eq!(np_interp(1.0, &x, &y), 20.0); // last duplicate wins
        assert_eq!(np_interp(1.5, &x, &y), 30.0);
        assert_eq!(np_interp(-1.0, &x, &y), 0.0);
        assert_eq!(np_interp(3.0, &x, &y), 40.0);
    }

    #[test]
    fn crossing_rules() {
        let x = [0.0, 1.0, 2.0, 3.0, 4.0];
        let d = V::RA(vec![0.0, 1.0, -1.0, 1.0, 1.0]);
        // start on the value counts as a rise (leaves upward)
        assert_eq!(
            crossings(&x, &d, Edge::Rise, f64::NEG_INFINITY),
            vec![0.0, 2.5]
        );
        assert_eq!(crossings(&x, &d, Edge::Fall, f64::NEG_INFINITY), vec![1.5]);
        assert_eq!(
            crossings(&x, &d, Edge::Cross, f64::NEG_INFINITY),
            vec![0.0, 1.5, 2.5]
        );
        assert_eq!(crossings(&x, &d, Edge::Cross, 1.0), vec![1.5, 2.5]);
        assert!(crossings(&x, &V::R(1.0), Edge::Cross, 0.0).is_empty());
    }

    #[test]
    fn probe_detection() {
        assert!(has_probe("V(out)*2"));
        assert!(has_probe("abs(i (l1))"));
        assert!(!has_probe("dev(3)"));
        assert!(!has_probe("if(a,1,0)"));
        assert!(has_probe("time"));
        assert!(has_probe("2*Freq+1"));
        assert!(!has_probe("mytime+time_x+1e-6"));
        assert!(has_probe("2*Id(x1:M1)"));
        assert!(has_probe("Ic (q1)+1"));
        assert!(has_probe("mag(I1(W1))"));
        assert!(!has_probe("i0(3)"));
        assert!(!has_probe("myid(3)"));
        assert_eq!(hier_probe("v(q8:11)"), "v(xq8.11)");
        assert_eq!(hier_probe("v(x1:a,b)"), "v(x1.a,b)");
        assert_eq!(lt_probe("v(xu1.n007)"), "v(u1:n007)");
        assert_eq!(lt_probe("v(xu1:n007)"), "v(u1:n007)");
        assert_eq!(lt_probe("v(u1:n007)"), "v(u1:n007)");
        assert_eq!(lt_probe("v(xu1.x2.mid,out)"), "v(u1:2:mid,out)");
        assert_eq!(lt_probe("v(out)"), "v(out)");
        assert_eq!(lt_probe("i(xu1.r1)"), "i(xu1.r1)");
    }

    // ---- midpoint cursor and in-place segment vs the code they replaced ----

    /// `np_interp` as it was before the cursor (one binary search per point), kept verbatim
    /// as the reference.
    fn old_np_interp(t: f64, xp: &[f64], fp: &[f64]) -> f64 {
        let n = xp.len();
        if n == 0 {
            return f64::NAN;
        }
        if t.is_nan() {
            return t;
        }
        if t < xp[0] {
            return fp[0];
        }
        if t > xp[n - 1] {
            return fp[n - 1];
        }
        let j = xp.partition_point(|&v| v <= t) - 1;
        let seg = if j == n - 1 { j.saturating_sub(1) } else { j };
        if n > 1 && !(fp[seg].is_finite() && fp[seg + 1].is_finite()) {
            let frac = (t - xp[seg]) / (xp[seg + 1] - xp[seg]);
            return fp[seg] + (fp[seg + 1] - fp[seg]) * frac;
        }
        if j == n - 1 || xp[j] == t {
            return fp[j];
        }
        let slope = (fp[j + 1] - fp[j]) / (xp[j + 1] - xp[j]);
        let mut r = slope * (t - xp[j]) + fp[j];
        if r.is_nan() {
            r = slope * (t - xp[j + 1]) + fp[j + 1];
            if r.is_nan() && fp[j] == fp[j + 1] {
                r = fp[j];
            }
        }
        r
    }

    /// `segment` as it was before (full scan, waveform cloned), kept verbatim as the reference.
    fn old_segment(x: &[f64], y: &V, lo: f64, hi: f64) -> (Vec<f64>, V) {
        let n = x.len();
        let sel: Vec<usize> = (0..n).filter(|&i| x[i] > lo && x[i] < hi).collect();
        let mut xs = Vec::with_capacity(sel.len() + 2);
        xs.push(lo);
        xs.extend(sel.iter().map(|&i| x[i]));
        xs.push(hi);
        let full = match y {
            V::R(r) => V::RA(vec![*r; n]),
            V::C(z) => V::CA(vec![*z; n]),
            a => a.clone(),
        };
        let ys = if full.is_complex() {
            let mut v = Vec::with_capacity(xs.len());
            v.push(interp_end(x, &full, lo).to_c());
            v.extend(sel.iter().map(|&i| full.c_at(i)));
            v.push(interp_end(x, &full, hi).to_c());
            V::CA(v)
        } else {
            let mut v = Vec::with_capacity(xs.len());
            v.push(interp_end(x, &full, lo).re());
            v.extend(sel.iter().map(|&i| full.re_at(i)));
            v.push(interp_end(x, &full, hi).re());
            V::RA(v)
        };
        (xs, ys)
    }

    fn v_bits(v: &V) -> Vec<u64> {
        match v {
            V::R(r) => vec![r.to_bits()],
            V::C(z) => vec![z.re.to_bits(), z.im.to_bits()],
            V::RA(a) => a.iter().map(|r| r.to_bits()).collect(),
            V::CA(a) => a
                .iter()
                .flat_map(|z| [z.re.to_bits(), z.im.to_bits()])
                .collect(),
        }
    }

    /// `Plot::x_sorted`'s rule.
    fn axis_sorted(x: &[f64]) -> bool {
        x.is_sorted() && !x.iter().any(|v| v.is_nan())
    }

    fn assert_mids_exact(m: &[f64], xp: &[f64], fp: &[f64]) {
        let got = interp_mids(m, xp, fp, axis_sorted(xp));
        assert_eq!(got.len(), m.len());
        for (&t, g) in m.iter().zip(&got) {
            let want = old_np_interp(t, xp, fp);
            assert_eq!(g.to_bits(), want.to_bits(), "t={t:e} xp={xp:?} fp={fp:?}");
            assert_eq!(np_interp(t, xp, fp).to_bits(), want.to_bits());
        }
    }

    /// Deterministic xorshift64* (fixed seed, no dependency).
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
        }
        fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }
        fn unit(&mut self) -> f64 {
            (self.next() >> 11) as f64 / (1u64 << 53) as f64
        }
    }

    /// Ascending midpoints of the sample points inside [lo, hi] (as the INTEG/AVG/RMS caller
    /// builds them).
    fn window_mids(x: &[f64], lo: f64, hi: f64) -> Vec<f64> {
        let mut xs = vec![lo];
        xs.extend(x.iter().copied().filter(|&v| v > lo && v < hi));
        xs.push(hi);
        (0..xs.len() - 1)
            .map(|i| (xs[i] + xs[i + 1]) / 2.0)
            .collect()
    }

    #[test]
    fn midpoint_cursor_fixed_cases() {
        let x = [0.0, 0.1, 0.1, 0.6, 1.0, 2.0];
        let y = [-0.0, 10.0, 20.0, 1.0, f64::INFINITY, 2.0];
        let cases: [&[f64]; 8] = [
            // ties: the last duplicate wins
            &[0.0, 0.05, 0.1, 0.1, 0.33, 0.6, 0.7, 1.0, 1.5, 2.0],
            // narrow window
            &[0.33, 0.35, 0.37],
            // out of range
            &[-1.0, 3.0, f64::INFINITY, f64::NEG_INFINITY],
            // unordered
            &[0.9, 0.2, 0.1, 1.9, 0.0],
            // NaN queries
            &[f64::NAN, 0.5, f64::NAN, 0.7],
            // empty
            &[],
            // signed zero, last sample
            &[-0.0, 0.0, 2.0],
            // repeated point
            &[0.7, 0.7, 0.7],
        ];
        for m in cases {
            assert_mids_exact(m, &x, &y);
            // single point
            assert_mids_exact(m, &x[..1], &y[..1]);
            // empty axis: NaN
            assert_mids_exact(m, &[], &[]);
            // unsorted axis
            assert_mids_exact(m, &[0.0, 1.0, 0.5, 2.0], &[1.0, 2.0, 3.0, 4.0]);
            // NaN in the axis
            assert_mids_exact(m, &[0.0, f64::NAN, 2.0], &[1.0, 2.0, 3.0]);
        }
        // a long walk past the cursor's linear steps goes through the binary search
        let x: Vec<f64> = (0..100).map(f64::from).collect();
        let y: Vec<f64> = x.iter().map(|v| v * v).collect();
        assert_mids_exact(&[0.5, 1.5, 50.5, 51.5, 99.0, 3.25], &x, &y);
    }

    #[test]
    fn midpoint_cursor_matches_per_point_lookup_randomized() {
        let mut r = Rng(0x0f16_95c0_ffee_1234);
        for case in 0..3000 {
            let n = r.below(40) as usize;
            // sorted axis with duplicate runs (breakpoints), occasionally unsorted / NaN
            let mut x = Vec::with_capacity(n);
            let mut t = -1.0 + r.unit();
            for _ in 0..n {
                if r.below(5) != 0 {
                    t += r.unit() * 1e-3;
                }
                x.push(t);
            }
            match case % 10 {
                7 if n > 2 => x.swap(0, n - 1),
                8 if n > 1 => x[r.below(n as u64) as usize] = f64::NAN,
                _ => {}
            }
            let y: Vec<f64> = (0..n)
                .map(|_| match r.below(30) {
                    0 => f64::INFINITY,
                    1 => f64::NEG_INFINITY,
                    2 => f64::NAN,
                    3 => -0.0,
                    _ => (r.unit() - 0.5) * 1e3,
                })
                .collect();
            let x0 = x.first().copied().unwrap_or(0.0);
            let x1 = x.last().copied().unwrap_or(0.0);
            let span = x1 - x0;
            // full window, narrow window, beyond both ends
            let a = x0 + r.unit() * span;
            let b = a + r.unit() * span * 0.05;
            let mut queries = vec![
                window_mids(&x, x0, x1),
                window_mids(&x, a, b),
                window_mids(&x, x0 - 1.0, x1 + 1.0),
            ];
            // random unordered points, with exact samples, NaN and out-of-range among them
            let k = r.below(20) as usize;
            queries.push(
                (0..k)
                    .map(|_| match r.below(6) {
                        0 if n > 0 => x[r.below(n as u64) as usize],
                        1 => f64::NAN,
                        2 => x0 - r.unit(),
                        _ => x0 + r.unit() * span,
                    })
                    .collect(),
            );
            for m in &queries {
                assert_mids_exact(m, &x, &y);
            }
            // segment: index range + in-place waveform against the old scan + clone
            if n > 0 {
                let sorted = axis_sorted(&x);
                let z: Vec<C64> = y.iter().map(|&v| C64::new(v, -v)).collect();
                let bits = |v: &[f64]| v.iter().map(|f| f.to_bits()).collect::<Vec<_>>();
                for yv in [
                    V::RA(y.clone()),
                    V::CA(z),
                    V::R(y[0]),
                    V::C(C64::new(1.0, 2.0)),
                ] {
                    for (lo, hi) in [(x0, x1), (a, b), (b, a), (f64::NAN, b), (a, f64::NAN)] {
                        let (xs_new, ys_new) = segment(&x, sorted, &yv, lo, hi);
                        let (xs_old, ys_old) = old_segment(&x, &yv, lo, hi);
                        assert_eq!(bits(&xs_new), bits(&xs_old));
                        assert_eq!(v_bits(&ys_new), v_bits(&ys_old));
                        assert_eq!(ys_new.is_complex(), ys_old.is_complex());
                    }
                }
            }
        }
    }
}

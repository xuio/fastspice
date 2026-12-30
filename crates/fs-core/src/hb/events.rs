//! What an expression does between two time samples: the jumps and bends that `fs_expr::events`
//! knows by name, at their exact instants on the solution's waveforms.
//!
//! The samples of `.hb` see a law only where they stand. For a law with a comparison the mean over
//! an interval, and the way it moves with a small signal, are something else: a pulse that is
//! 0.3 samples wide counts as one sample or as none, and a comparison has the slope 0 at every
//! sample although a small signal at it moves the instant of a jump. Both parts are added up here:
//!
//! - a jump `[f]` where the guard `u` passes its step at `theta`: a small signal `v` moves the
//!   instant by `-(du/dx v) / (du/dtheta)`, so the integral over the period changes by
//!   `[f] (du/dx v(theta)) / (du/dtheta)` (Leibniz' rule for an integral with a moving bound);
//! - between the jumps and bends the slopes are smooth: their integral (Gauss-Legendre) minus what
//!   the two samples give.
//!
//! With several tones the integral over the period is one over all axes. Every event is counted
//! along every axis with the weight `(du/dtheta_a)^2 / sum_b (du/dtheta_b)^2`: together 1, and none
//! where the guard turns along an axis.
//!
//! Every interval that is looked into is closed by the fundamental theorem: the change of `f` is
//! the integral of its slopes along the way plus the jumps. If it is not, the element cannot be
//! followed, and that is said.

use super::fourier::mul;
use super::solve::TIGHT;
use super::{Hb, Spec};
use crate::engine::Engine;
use fs_expr::events::{Events, Here};
use fs_expr::{Canon, canon::CNode};
use fs_ir::{Circuit, InstKind, Leaf, Value};
use fs_lu::{C64, Scalar};
use std::f64::consts::PI;

/// What the samples do not contain, of one element at one instant: rows R get
/// `row * sum(by * v(theta))` more, per period and small signal `v` at the unknowns N.
#[derive(Clone, Debug)]
pub(super) struct Term {
    pub inst: u32,
    /// In turns, per axis, and the axis along which it was found.
    pub theta: Vec<f64>,
    pub axis: usize,
    /// `(row R, value, a charge)`.
    pub rows: Vec<(usize, f64, bool)>,
    pub by: Vec<(usize, f64)>,
    /// Of [`Between::refused`]: what happens at the instant is known roughly only.
    pub open: Option<usize>,
    /// Of slopes: the part of `by` that four times the samples do not have either.
    pub left: Vec<(usize, f64)>,
    /// A jump whose instant moves; else slopes between two samples.
    pub jump: bool,
    /// Of a jump: `rows * size` is the step of the currents and charges along the axis, and `by /
    /// size` the move of the instant (earlier: positive), as a part of the period. Of slopes: what
    /// the samples miss of the change, as a part of the whole swing.
    pub size: f64,
    /// Its place between the two samples (0 to 1), and half the width of the step, in samples.
    pub at: f64,
    pub wide: f64,
    /// One sample as a part of the period, times the weight among the axes.
    pub share: f64,
    /// Another control has its step at the same instant: the unknowns N of both. A small signal at
    /// one of them has no answer.
    pub clash: Vec<usize>,
    /// Voltages jump with it (`moved.rs`).
    pub leap: Option<Leap>,
}

impl Term {
    /// The move of the instant by each of the `nn` unknowns N.
    pub fn moved_by(&self, nn: usize) -> Vec<f64> {
        let mut by = vec![0.0; nn];
        (self.by.iter()).for_each(|&(n, m)| by[n] += m / self.size);
        by
    }
}

/// The steps of the unknowns N at an instant, and both sides of it.
#[derive(Clone, Debug)]
pub(super) struct Leap {
    pub v: Vec<(usize, f64)>,
    /// The sample whose states the devices have there, all N just before and just after.
    pub sample: usize,
    pub sides: [Vec<f64>; 2],
}

/// The mean of an element over an interval minus what the two samples give, as part of the period.
#[derive(Clone, Debug)]
pub(super) struct Lump {
    /// The middle of the interval, and its axis.
    pub theta: Vec<f64>,
    pub axis: usize,
    /// `(row R, mean, first moment about the middle in lengths of the interval, a charge)`.
    pub rows: Vec<(usize, f64, f64, bool)>,
}

/// The loads of an instance at a sample: `(row R, current, charge)`.
pub(super) type Loads<'a, H> =
    dyn FnMut(&mut H, u32, usize) -> Result<Vec<(usize, f64, f64)>, u32> + 'a;

/// An event whose answer to a small signal is not known. A signal that does not reach what decides
/// it has its answer all the same.
#[derive(Clone, Debug)]
pub(super) struct Refused {
    pub inst: u32,
    /// The unknowns N that decide it.
    pub by: Vec<usize>,
    pub why: String,
    /// It has a [`Term`] that is nearly right: judged by how much that is of an answer
    /// ([`Doubt`]).
    pub term: bool,
}

/// How much of an answer comes from [`Term::open`].
#[derive(Default)]
pub(super) struct Doubt {
    pub share: f64,
    pub what: String,
    pub f: f64,
    /// The change is a small part of the largest value of the answer.
    pub minor: bool,
}

/// Terms and lumps of all elements that could be followed.
#[derive(Clone, Debug, Default)]
pub(super) struct Between {
    pub terms: Vec<Term>,
    pub lumps: Vec<Lump>,
    /// The first element whose control turns exactly on a step.
    pub touched: Option<u32>,
    /// What has no answer where a small signal reaches it.
    pub refused: Vec<Refused>,
    /// Elements that may switch where it was not seen.
    pub unsure: Vec<u32>,
    /// With several tones: elements whose edges cross between the samples of all axes, and the
    /// part of their mean that is there.
    pub crossed: Vec<(u32, f64)>,
}

/// Steps of one guard, and events of one element, between two samples at most: a quantizer with
/// more steps per sample is not one that the samples can carry.
const MAX_STEPS: usize = 256;
/// Two instants closer than this (of one sample distance) are told apart by their order, not by the
/// values there; below the second distance the order is not known: a small signal decides it.
const SAME: f64 = 1e-7;
const TIED: f64 = 1e-12;
/// Part of a change between samples that the slopes there must leave out before an interval
/// without a guard is looked into (as in `jumps.rs`).
const OPEN: f64 = 0.5;
/// Samples at which an expression is compared with the loads.
const LOOKS: usize = 5;
/// How well an interval must close, and how often its pieces are halved for that.
const CLOSED: f64 = 1e-3;
const HALVED: usize = 10;
/// A control that goes beyond its step by less than this part of its variables' size, before it
/// turns, touches it: a small signal decides whether it switches at all. It is what `.hb` itself
/// leaves open, 1e-3 of `reltol`. A sine is there within 1e-3 rad of its peak, `TURN` is that per turn
/// for the other axes.
const TOUCH: f64 = 5e-7;
const TURN: f64 = 2.0 * PI * 1e-3;
/// The distance at which the bend is read, in intervals.
const STEP: f64 = 1e-3;
/// The smallest piece of an interval on which a control must be shown to stay on its side of a
/// step, and how many pieces are looked at.
const PIECE: f64 = 1.0 / 4096.0;
const MAX_PIECES: usize = 1 << 14;
/// The same for all intervals of an element together, above a few for each of them: about a second.
const ALL_PIECES: usize = 1 << 18;
const TOUCHED: &str = "its control turns exactly where it switches, so a small signal decides \
                       whether it switches at all; move the threshold or the amplitude";
/// From this size on a piece counts on which a guard has no bounds, and how many are taken: four
/// poles on the way down to [`PIECE`].
const SMALL_PIECE: f64 = 1.0 / 16.0;
const MAX_LOST: usize = 64;
/// The grid of the stability check that must show a slope, over that of the samples.
const FINER: usize = 4;
/// Points per axis in a cell between the samples of several tones where edges cross, and the part
/// of the mean there that is said.
const POINTS: usize = 8;
const CROSSED: f64 = 1e-2;
/// Rounding of a sum over the lines, relative to its largest terms.
const ROUNDED: f64 = 16.0 * f64::EPSILON;
/// Gauss-Legendre with four points on 0 to 1.
const GAUSS: [(f64, f64); 4] = [
    (0.069_431_844_202_973_71, 0.173_927_422_568_726_93),
    (0.330_009_478_207_571_87, 0.326_072_577_431_273_07),
    (0.669_990_521_792_428_1, 0.326_072_577_431_273_07),
    (0.930_568_155_797_026_3, 0.173_927_422_568_726_93),
];

/// What the value of the expression is.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Law {
    /// The voltage, current, charge or flux itself.
    Itself,
    /// The resistance for the voltage that is the last variable.
    Ohms,
}

struct Element {
    inst: u32,
    ev: Events,
    law: Law,
    /// Per variable what it is of the unknowns N (nothing: ground); the canonical variables come
    /// first.
    vars: Vec<Vec<(usize, f64)>>,
    pars: Vec<f64>,
    rows: Vec<(usize, f64, bool)>,
    /// Its value is a voltage.
    volts: bool,
}

impl Element {
    /// A number per variable as one per unknown.
    fn over(&self, y: &[f64]) -> Vec<(usize, f64)> {
        let mut by: Vec<(usize, f64)> = Vec::new();
        for (of, y) in self.vars.iter().zip(y) {
            for &(n, s) in of {
                match by.iter_mut().find(|b| b.0 == n) {
                    Some(b) => b.1 += s * y,
                    None => by.push((n, s * y)),
                }
            }
        }
        by.retain(|b| b.1 != 0.0);
        by
    }

    fn at(&mut self, x: &[f64]) -> Here {
        let nv = self.ev.canon().n_vars();
        let mut h = self.ev.at(&x[..nv], &self.pars);
        h.df.resize(x.len(), 0.0);
        if self.law == Law::Ohms {
            let (r, v) = (h.f, x[nv]);
            h.f = v / r;
            h.above = v / h.above;
            h.df.iter_mut().for_each(|d| *d *= -v / (r * r));
            h.df[nv] = 1.0 / r;
        }
        h
    }

    fn slopes(&mut self, g: usize, x: &[f64]) -> Vec<f64> {
        let nv = self.ev.canon().n_vars();
        let mut d = self.ev.slopes(g, &x[..nv], &self.pars);
        d.resize(x.len(), 0.0);
        d
    }

    /// What rounding leaves of the law at `x`.
    fn rounding(&mut self, x: &[f64]) -> f64 {
        let nv = self.ev.canon().n_vars();
        let r = self.ev.rounding(&x[..nv], &self.pars);
        let r = match self.law {
            Law::Itself => r,
            Law::Ohms => {
                let i = self.at(x).f.abs();
                r * (i * self.at(x).df[nv]).abs() + 2.0 * f64::EPSILON * i
            }
        };
        // (not a number: nothing is known of it)
        if r.is_finite() { r } else { 0.0 }
    }

    fn sides(&mut self, x: &[f64], at: (usize, f64), held: &[(usize, f64, bool)]) -> [f64; 2] {
        let nv = self.ev.canon().n_vars();
        let s = self.ev.sides(&x[..nv], &self.pars, at, held);
        match self.law {
            Law::Itself => s,
            Law::Ohms => s.map(|r| x[nv] / r),
        }
    }
}

/// The variables of one element along the solution.
struct Waves {
    /// Phasors per variable and line, `k` per line.
    v: Vec<Vec<C64>>,
    k: Vec<Vec<i32>>,
    /// Per variable what rounding leaves of its sum over the lines.
    rough: Vec<f64>,
}

/// Values of the variables, and `[axis][variable]` their change per turn.
struct Place {
    x: Vec<f64>,
    d: Vec<Vec<f64>>,
}

impl Waves {
    /// Per variable a bound of its second derivative along `axis`, per interval of `n`.
    fn bend(&self, axis: usize, n: usize) -> Vec<f64> {
        (self.v.iter())
            .map(|v| {
                (v.iter().zip(&self.k))
                    .map(|(z, k)| {
                        let w = 2.0 * PI * f64::from(k[axis]) / n as f64;
                        w * w * fs_libm::hypot(z.re, z.im)
                    })
                    .sum()
            })
            .collect()
    }

    fn at(&self, theta: &[f64]) -> Place {
        let mut p = Place {
            x: vec![0.0; self.v.len()],
            d: vec![vec![0.0; self.v.len()]; theta.len()],
        };
        for (l, k) in self.k.iter().enumerate() {
            let e = turn(k, theta);
            for (n, v) in self.v.iter().enumerate() {
                let z = mul(v[l], e);
                p.x[n] += z.re;
                for (d, &k) in p.d.iter_mut().zip(k) {
                    d[n] -= 2.0 * PI * f64::from(k) * z.im;
                }
            }
        }
        p
    }
}

/// `exp(j 2 pi k theta)`.
pub(super) fn turn(k: &[i32], theta: &[f64]) -> C64 {
    // whole turns out of every axis first: `k` can be some thousands
    let t = (k.iter().zip(theta)).fold(0.0, |t, (&k, th)| {
        let t = t + f64::from(k) * th;
        t - t.floor()
    });
    let a = 2.0 * PI * t;
    C64::new(fs_libm::cos(a), fs_libm::sin(a))
}

/// The guards with a sharp step inside the bounds `vars` of the variables.
fn steps_in(e: &Element, vars: &[(f64, f64)], of: impl Fn(usize) -> bool) -> Vec<usize> {
    steps_of(e, e.ev.ranges(vars, &e.pars), of)
}

/// The same with the bounds `ranges` of the guards.
fn steps_of(
    e: &Element,
    ranges: Vec<Option<(f64, f64)>>,
    of: impl Fn(usize) -> bool,
) -> Vec<usize> {
    let mut out = Vec::new();
    for (g, (q, r)) in e.ev.guards().iter().zip(ranges).enumerate() {
        let Some((a, b)) = r.filter(|_| of(g) && !q.smooth()) else {
            continue;
        };
        if (q.between(a, b, MAX_STEPS)).is_none_or(|s| !s.is_empty()) {
            out.push(g);
        }
    }
    out
}

/// One step that a guard passes.
#[derive(Clone, Copy, Debug)]
struct Pass {
    /// In shares of the interval.
    at: f64,
    guard: usize,
    step: f64,
    up: bool,
}

/// One interval of one element: from sample to sample along an axis.
struct Gap<'a> {
    waves: &'a Waves,
    from: Vec<f64>,
    axis: usize,
    /// Its length in turns.
    h: f64,
}

impl Gap<'_> {
    fn theta(&self, t: f64) -> Vec<f64> {
        let mut th = self.from.clone();
        th[self.axis] += t * self.h;
        th
    }

    fn at(&self, t: f64) -> Place {
        self.waves.at(&self.theta(t))
    }
}

fn dot(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).map(|(a, b)| a * b).sum()
}

/// The size of a guard by its slopes `s` and those of its variables.
fn size_of(s: &[f64], reach: &[f64]) -> f64 {
    s.iter().zip(reach).map(|(s, r)| (s * r).abs()).sum()
}

/// The value of guard `g` and its change over the interval at the pace of `t`.
fn pace(e: &mut Element, gap: &Gap, g: usize, t: f64) -> (f64, f64) {
    let p = gap.at(t);
    let u = e.at(&p.x).u[g];
    let s = e.slopes(g, &p.x);
    (u, dot(&s, &p.d[gap.axis]) * gap.h)
}

/// Where guard `g` passes `step` between `a` and `b` (`up`: from below); `None`: it jumps over it,
/// which is the event of another guard inside.
fn root(
    e: &mut Element,
    gap: &Gap,
    g: usize,
    step: f64,
    (a, b): (f64, f64),
    up: bool,
) -> Option<f64> {
    let (mut lo, mut hi) = (a, b);
    let mut t = 0.5 * (a + b);
    let mut last = pace(e, gap, g, t);
    for _ in 0..90 {
        if (last.0 >= step) == up {
            hi = t;
        } else {
            lo = t;
        }
        if hi - lo <= 1e-15 {
            break;
        }
        // Newton inside the bracket, else its middle
        let n = t - (last.0 - step) / last.1;
        let next = if n > lo && n < hi { n } else { 0.5 * (lo + hi) };
        let near = (next - t).abs();
        t = next;
        last = pace(e, gap, g, t);
        if near <= 1e-14 {
            break;
        }
    }
    // does it pass, or jump? Its change close by against its slope there
    let d = 1e-6;
    let (l, r) = (fs_spec::fmax(a, t - d), fs_spec::fmin(b, t + d));
    let change = (pace(e, gap, g, r).0 - pace(e, gap, g, l).0).abs();
    let whole = (pace(e, gap, g, b).0 - pace(e, gap, g, a).0).abs();
    (change <= 4.0 * (r - l) * last.1.abs() + 1e-3 * whole).then_some(t)
}

/// Does the law itself step where the guard `g` is at its step `t`? Not where both sides have the
/// same value there: `if(V(a)>1,V(a),1)`, `atan2` where its second operand is above 0.
fn jumps_at(e: &mut Element, x: &[f64], (g, t): (usize, f64), top: f64) -> bool {
    if !e.ev.guards()[g].jumps {
        return false;
    }
    let [below, above] = e.sides(x, (g, t), &[]);
    // (`x` is as near to the step as `TOUCH` says; not a number: counts as a step)
    fs_spec::fmax((above - below).abs(), 0.0) > 2.0 * TOUCH * top || !(above - below).is_finite()
}

/// Where the slope of guard `g` changes its sign between two samples with opposite slopes.
fn turning(e: &mut Element, gap: &Gap, g: usize, down: bool) -> f64 {
    let (mut lo, mut hi) = (0.0, 1.0);
    for _ in 0..50 {
        let m = 0.5 * (lo + hi);
        if (pace(e, gap, g, m).1 < 0.0) == down {
            lo = m;
        } else {
            hi = m;
        }
    }
    0.5 * (lo + hi)
}

impl<E: Engine> Hb<'_, E> {
    /// The elements whose law is one expression with a guard; `Err`: one with an expression that
    /// cannot be looked at.
    fn expressions(&self) -> Result<Vec<Element>, u32> {
        let p = self.p;
        let c = &*p.circuit;
        let mut pos = vec![None; p.n_unk];
        self.nl
            .iter()
            .enumerate()
            .for_each(|(n, &u)| pos[u] = Some(n));
        let row = |u: u32| self.rows.iter().position(|&r| r == u as usize);
        let mut out = Vec::new();
        for (k, i) in c.instances.iter().enumerate() {
            let Some(key) = expression_of(c, k as u32) else {
                continue;
            };
            let (Value::Expr(root), _) = key else {
                continue;
            };
            let canon = Canon::with_state(&c.exprs, &[root]).map_err(|_| k as u32)?;
            let Some(ev) = Events::new(&canon) else {
                return Err(k as u32);
            };
            if ev.guards().is_empty() {
                continue;
            }
            let [a, b] = [0, 1].map(|t| i.terminals.get(t).copied().unwrap_or(0));
            let own = |u: u32, s: f64| pos[u as usize].map(|n: usize| (n, s));
            // `x` of Q= is a voltage: its two nodes; of Flux= the branch current
            let mut vars: Vec<Vec<(usize, f64)>> = Vec::new();
            for v in &canon.vars {
                let of = match v {
                    Leaf::V(u) | Leaf::Branch(u) => vec![own(*u, 1.0)],
                    Leaf::X if i.kind == InstKind::FluxInductor => {
                        vec![own(i.branch.unwrap_or(0), 1.0)]
                    }
                    Leaf::X => vec![own(a, 1.0), own(b, -1.0)],
                    _ => return Err(k as u32),
                };
                vars.push(of.into_iter().flatten().collect());
            }
            let mut law = Law::Itself;
            if i.kind == InstKind::BehavioralR {
                vars.push([own(a, 1.0), own(b, -1.0)].into_iter().flatten().collect());
                law = Law::Ohms;
            }
            let m = i.m;
            let list: Vec<(u32, f64, bool)> = match i.kind {
                InstKind::BehavioralV => vec![(i.branch.unwrap_or(0), -1.0, false)],
                InstKind::ChargeCap => vec![(a, m, true), (b, -m, true)],
                InstKind::FluxInductor => vec![(i.branch.unwrap_or(0), -1.0 / m, true)],
                _ => vec![(a, 1.0, false), (b, -1.0, false)],
            };
            out.push(Element {
                inst: k as u32,
                ev,
                law,
                vars,
                pars: (canon.pars.iter())
                    .map(|l| if *l == Leaf::Temp { p.run.temp } else { 0.0 })
                    .collect(),
                rows: (list.into_iter())
                    .filter(|r| r.0 != 0)
                    .filter_map(|(u, s, q)| Some((row(u)?, s, q)))
                    .collect(),
                volts: i.kind == InstKind::BehavioralV,
            });
        }
        Ok(out)
    }

    /// What to do where nothing was found and an element jumps at a level that the solution decides
    /// (not one between voltage sources alone): the samples let its instant move in whole steps only
    /// Empty: there is none.
    pub(super) fn advice_on_jumps(&self) -> String {
        let c = &*self.p.circuit;
        let mut held = vec![false; self.p.n_unk];
        held[0] = true;
        let ends = |i: &fs_ir::Instance, k: usize| i.terminals.get(k).map_or(0, |&u| u as usize);
        let sources: Vec<(usize, usize)> = (c.instances.iter())
            .filter(|i| i.kind == InstKind::Vsource)
            .map(|i| (ends(i, 0), ends(i, 1)))
            .collect();
        while let Some(&(a, b)) = sources.iter().find(|s| held[s.0] != held[s.1]) {
            (held[a], held[b]) = (true, true);
        }
        let by_expression = (self.expressions().unwrap_or_default().iter()).find_map(|e| {
            let far = |of: &Vec<(usize, f64)>| {
                let free = of.iter().any(|&(n, _)| !held[self.nl[n]]);
                let at: f64 = of.iter().map(|&(n, s)| s * self.x_op[self.nl[n]]).sum();
                if free { (-1e6, 1e6) } else { (at, at) }
            };
            let x: Vec<(f64, f64)> = e.vars.iter().map(far).collect();
            let nv = e.ev.canon().n_vars();
            let jumps = |g: usize| e.ev.guards()[g].jumps;
            (!steps_in(e, &x[..nv], jumps).is_empty()).then_some(e.inst)
        });
        let by_switch = || {
            (c.instances.iter()).position(|i| match i.kind {
                InstKind::LtSwitch => super::jumps(c, i) && !(held[ends(i, 2)] && held[ends(i, 3)]),
                InstKind::LtCSwitch => super::jumps(c, i),
                _ => false,
            })
        };
        let (inst, way) = if let Some(k) = by_expression {
            (
                k as usize,
                "for .hb give the comparison a small width, for example limit((V(a)-V(b))/w+0.5,0,1) \
                 for if(V(a)>V(b),1,0), with w about 1 % of the ramp",
            )
        } else if let Some(k) = by_switch() {
            (
                k,
                "give its model a negative Vh (Ih), about 10 % of the ramp",
            )
        } else {
            return String::new();
        };
        format!(
            ". {} switches at an instant that depends on the solution, and its pulse width can only move \
             in whole time samples: {way}; or use .tran ... steady",
            c.instances[inst].name
        )
    }

    /// The jumps and bends of all expressions along the solution `v`; `Err`: the element that
    /// cannot be followed. `own`: the rows of an instance at a sample as the loads have them.
    pub(super) fn between(&mut self, v: &Spec, own: &mut Loads<'_, Self>) -> Result<Between, u32> {
        let mut out = Between::default();
        for mut e in self.expressions()? {
            if let Some(stop) = self.e.interrupt() {
                stop();
            }
            self.same_law(&mut e, v, own)?;
            self.element(&mut e, v, &mut out).ok_or(e.inst)?;
        }
        Ok(out)
    }

    /// The expression as it is read here is the law of the loads: at some samples, every row.
    fn same_law(
        &mut self,
        e: &mut Element,
        v: &Spec,
        own: &mut Loads<'_, Self>,
    ) -> Result<(), u32> {
        let ns = self.sp.set.samples();
        let x: Vec<Vec<f64>> = v.iter().map(|v| self.sp.time_of(v, false)).collect();
        for q in 0..LOOKS {
            // (an odd step: other places on every axis)
            let j = (q * ns / LOOKS + q) % ns;
            let vars: Vec<f64> = (e.vars.iter())
                .map(|of| of.iter().map(|&(n, s)| s * x[n][j]).sum())
                .collect();
            // (a law that is the difference of large terms is not the same to the last digits)
            let (f, rest) = (e.at(&vars).f, 4.0 * e.rounding(&vars));
            let most = e.rows.iter().fold(0.0, |m, w| fs_spec::fmax(m, w.1.abs()));
            let rest = most * rest;
            for (r, i, charge) in own(self, e.inst, j)? {
                let mine = |c: bool| -> f64 {
                    (e.rows.iter().filter(|w| w.0 == r && w.2 == c))
                        .map(|w| w.1 * f)
                        .sum()
                };
                let near = |a: f64, b: f64| {
                    (a - b).abs() <= 1e-6 * fs_spec::fmax(a.abs(), b.abs()) + 1e-15 + rest
                };
                if !(near(mine(false), i) && near(mine(true), charge)) {
                    return Err(e.inst);
                }
            }
        }
        Ok(())
    }

    /// `None`: it cannot be followed.
    fn element(&self, e: &mut Element, v: &Spec, out: &mut Between) -> Option<()> {
        let set = &self.sp.set;
        let (ns, axes) = (set.samples(), set.grid.len());
        let waves = Waves {
            v: (e.vars.iter())
                .map(|of| {
                    let mut z = vec![C64::ZERO; set.lines.len()];
                    for &(n, s) in of {
                        for (z, v) in z.iter_mut().zip(&v[n]) {
                            *z = C64::new(z.re + s * v.re, z.im + s * v.im);
                        }
                    }
                    z
                })
                .collect(),
            k: set.lines.iter().map(|l| l.k.clone()).collect(),
            rough: (e.vars.iter())
                .map(|of| {
                    let size = |&(n, s): &(usize, f64)| {
                        s.abs() * v[n].iter().map(|v| v.re.abs() + v.im.abs()).sum::<f64>()
                    };
                    ROUNDED * of.iter().map(size).sum::<f64>()
                })
                .collect(),
        };
        // the variables at the samples as the loads have them, and their change per turn
        let x: Vec<Vec<f64>> = waves.v.iter().map(|v| self.sp.time_of(v, false)).collect();
        let d: Vec<Vec<Vec<f64>>> = (0..axes)
            .map(|a| {
                (waves.v.iter())
                    .map(|v| {
                        let v: Vec<C64> = (v.iter().zip(&waves.k))
                            .map(|(z, k)| {
                                let w = 2.0 * PI * f64::from(k[a]);
                                C64::new(-w * z.im, w * z.re)
                            })
                            .collect();
                        self.sp.time_of(&v, false)
                    })
                    .collect()
            })
            .collect();
        let of = |w: &[Vec<f64>], j: usize| -> Vec<f64> { w.iter().map(|w| w[j]).collect() };
        let ng = e.ev.guards().len();
        // per sample: the law, and per axis and guard the change of `u` per turn
        let mut here = Vec::with_capacity(ns);
        let mut du = vec![vec![0.0; ng * axes]; ns];
        for (j, du) in du.iter_mut().enumerate() {
            let x = of(&x, j);
            here.push(e.at(&x));
            for g in 0..ng {
                let s = e.slopes(g, &x);
                for (a, d) in d.iter().enumerate() {
                    du[a * ng + g] = dot(&s, &of(d, j));
                }
            }
        }
        if here.iter().any(|h| !h.f.is_finite()) {
            return None;
        }
        let top = here.iter().fold(0.0, |m, h| fs_spec::fmax(m, h.f.abs()));
        // what `.hb` does not know of a value itself (a law that is 0 but for rounding)
        let least = TIGHT
            * match (e.volts, e.rows.iter().any(|r| r.2)) {
                (true, _) => self.p.run.vntol,
                // (a charge whose current at the highest line is that)
                (_, true) => {
                    let w = self.sp.w.iter().fold(0.0, |m, w| fs_spec::fmax(m, *w));
                    self.p.run.abstol / w
                }
                _ => self.p.run.abstol,
            };
        let swing = here
            .iter()
            .fold(f64::NEG_INFINITY, |m, h| fs_spec::fmax(m, h.f))
            - here
                .iter()
                .fold(f64::INFINITY, |m, h| fs_spec::fmin(m, h.f));
        // per guard its largest slope, and per axis how far the variables can be from their tangents
        let speed = |j: usize, g: usize| -> f64 {
            (0..axes)
                .map(|a| du[j][a * ng + g])
                .map(|d| d * d)
                .sum::<f64>()
                .sqrt()
        };
        let fast: Vec<f64> = (0..ng)
            .map(|g| (0..ns).fold(0.0, |m, j| fs_spec::fmax(m, speed(j, g))))
            .collect();
        let reach: Vec<f64> = (x.iter())
            .map(|x| x.iter().fold(0.0, |m, x| fs_spec::fmax(m, x.abs())))
            .collect();
        let bend: Vec<Vec<f64>> = (0..axes).map(|a| waves.bend(a, set.grid[a])).collect();
        if axes > 1 {
            let part = self.cells(e, &waves, &here, (&x, &d), &du);
            if part > CROSSED {
                out.crossed.push((e.inst, part));
            }
        }
        let mut left = ALL_PIECES + 8 * ns;
        let mut stride = ns;
        for (axis, &n) in set.grid.iter().enumerate() {
            stride /= n;
            let on = |j: usize, by: usize| {
                let place = j / stride % n;
                j - place * stride + (place + by) % n * stride
            };
            let h = 1.0 / n as f64;
            for j in 0..ns {
                let to = on(j, 1);
                let (a, b) = (&here[j], &here[to]);
                let (sa, sb) = (&du[j][axis * ng..][..ng], &du[to][axis * ng..][..ng]);
                // the steps that a guard may have here; those of smooth laws are only steep
                let open = self.open(e, (j, to), (&x, &d[axis]), (&bend[axis], h));
                let open: Vec<usize> = (open.into_iter())
                    .filter(|&g| {
                        let most = (0..ns).map(|j| du[j][axis * ng + g].abs());
                        most.fold(0.0, fs_spec::fmax) > 1e-9 * fast[g]
                    })
                    .collect();
                let mut looked: Vec<usize> = (0..ng)
                    .filter(|&g| {
                        let q = &e.ev.guards()[g];
                        if !q.smooth() {
                            return false;
                        }
                        let (ua, ub) = (a.u[g], b.u[g]);
                        let mut far = (fs_spec::fmin(ua, ub), fs_spec::fmax(ua, ub));
                        let (pa, pb) = (sa[g] * h, sb[g] * h);
                        if pa * pb < 0.0 {
                            // not beyond the meeting point of the two tangents
                            let t = (ub - pb - ua) / (pa - pb);
                            let m = ua + pa * fs_spec::fmin(1.0, fs_spec::fmax(0.0, t));
                            far = (fs_spec::fmin(far.0, m), fs_spec::fmax(far.1, m));
                        }
                        far.1 - far.0 > 1.0
                            && (q.between(far.0, far.1, MAX_STEPS)).is_none_or(|s| !s.is_empty())
                    })
                    .collect();
                let mut from = Vec::with_capacity(axes);
                let mut s = ns;
                for &n in &set.grid {
                    s /= n;
                    from.push((j / s % n) as f64 / n as f64);
                }
                let gap = Gap {
                    waves: &waves,
                    from,
                    axis,
                    h,
                };
                let mut found = Vec::new();
                if !open.is_empty() {
                    let size = (&bend[axis][..], &reach[..], top);
                    match self.passes_of(e, &gap, (a, b), &open, size, &mut left)? {
                        Some((f, touched)) => {
                            found = f;
                            if !touched.is_empty() {
                                out.touched.get_or_insert(e.inst);
                                out.refused.push(Refused {
                                    inst: e.inst,
                                    by: touched,
                                    why: TOUCHED.into(),
                                    term: false,
                                });
                            }
                        }
                        None => {
                            // as far as its slopes at the samples tell
                            looked.extend(&open);
                            if !out.unsure.contains(&e.inst) {
                                out.unsure.push(e.inst);
                            }
                        }
                    }
                }
                let along = |j: usize| dot(&here[j].df, &of(&d[axis], j)) * h;
                if looked.is_empty() && found.is_empty() {
                    let missing = (b.f - a.f - 0.5 * (along(j) + along(to))).abs();
                    let near = (0..5).fold(0.0, |m, q| {
                        let a = on(j, (n + q).saturating_sub(2));
                        fs_spec::fmax(m, (here[on(a, 1)].f - here[a].f).abs())
                    });
                    if missing <= OPEN * near + 1e-9 * top + least {
                        continue;
                    }
                }
                self.look_between(
                    e,
                    &gap,
                    [(a, sa), (b, sb)],
                    (&looked, found),
                    (swing, least),
                    out,
                )?;
            }
        }
        Some(())
    }

    /// The part of the mean of the law, or of one of its slopes, that is in the cells between the
    /// samples of all axes in which edges of different directions can cross. The intervals along
    /// one axis see the other axes at the samples only.
    fn cells(
        &self,
        e: &mut Element,
        waves: &Waves,
        here: &[Here],
        (x, d): (&[Vec<f64>], &[Vec<Vec<f64>>]),
        du: &[Vec<f64>],
    ) -> f64 {
        let set = &self.sp.set;
        let (nv, ng) = (e.ev.canon().n_vars(), e.ev.guards().len());
        let h: Vec<f64> = set.grid.iter().map(|&n| 1.0 / n as f64).collect();
        // how far a variable can be from its tangent in a cell
        let bend: Vec<f64> = (waves.v.iter())
            .map(|v| {
                (v.iter().zip(&waves.k))
                    .map(|(z, k)| {
                        let w = k.iter().zip(&h).map(|(k, h)| f64::from(*k).abs() * h);
                        let w = 2.0 * PI * w.sum::<f64>();
                        0.5 * w * w * fs_libm::hypot(z.re, z.im)
                    })
                    .sum()
            })
            .collect();
        let sizes = |h: &Here| -> Vec<f64> {
            let v = std::iter::once(&h.f).chain(&h.df);
            v.copied().collect()
        };
        let ns = here.len();
        let mut mean = vec![0.0; 1 + x.len()];
        for h in here {
            let v = sizes(h);
            mean.iter_mut().zip(v).for_each(|(m, v)| *m += v.abs());
        }
        let mut more = vec![0.0; mean.len()];
        for (j, du) in du.iter().enumerate() {
            let vars: Vec<(f64, f64)> = (0..nv)
                .map(|n| {
                    let step = |a: usize| d[a][n][j] * h[a];
                    let (mut lo, mut hi) = (x[n][j] - bend[n], x[n][j] + bend[n]);
                    for a in 0..h.len() {
                        lo += fs_spec::fmin(step(a), 0.0);
                        hi += fs_spec::fmax(step(a), 0.0);
                    }
                    (lo, hi)
                })
                .collect();
            let open = steps_in(e, &vars, |_| true);
            let way = |g: usize| -> Vec<f64> {
                let v: Vec<f64> = (0..h.len()).map(|a| du[a * ng + g] * h[a]).collect();
                let size = v.iter().map(|v| v * v).sum::<f64>().sqrt();
                v.iter().map(|v| v / size).collect()
            };
            let ways: Vec<Vec<f64>> = open.iter().map(|&g| way(g)).collect();
            // (a direction that is no number is any)
            let crossing = (ways.iter().enumerate()).any(|(i, a)| {
                ways[..i].iter().any(|b| {
                    let along = dot(a, b).abs();
                    along.is_nan() || along < 1.0 - 1e-6
                })
            });
            if !crossing {
                continue;
            }
            let mut theta = Vec::with_capacity(h.len());
            let mut s = ns;
            for &n in &set.grid {
                s /= n;
                theta.push((j / s % n) as f64 / n as f64);
            }
            let mut inside = vec![0.0; mean.len()];
            let all = POINTS.pow(h.len() as u32);
            for p in 0..all {
                let mut p = p;
                let at: Vec<f64> = (theta.iter().zip(&h))
                    .map(|(t, h)| {
                        let q = p % POINTS;
                        p /= POINTS;
                        t + h * (q as f64 + 0.5) / POINTS as f64
                    })
                    .collect();
                let v = sizes(&e.at(&waves.at(&at).x));
                inside
                    .iter_mut()
                    .zip(v)
                    .for_each(|(m, v)| *m += v / all as f64);
            }
            // its corners
            let mut around = vec![0.0; mean.len()];
            let corners = 1usize << h.len();
            for c in 0..corners {
                let (mut at, mut s) = (j, ns);
                for (a, &n) in set.grid.iter().enumerate() {
                    s /= n;
                    let place = at / s % n;
                    at = at - place * s + (place + (c >> a & 1)) % n * s;
                }
                let v = sizes(&here[at]);
                around
                    .iter_mut()
                    .zip(v)
                    .for_each(|(m, v)| *m += v / corners as f64);
            }
            for ((m, a), b) in more.iter_mut().zip(inside).zip(around) {
                *m += (a - b).abs();
            }
        }
        (mean.iter().zip(&more))
            .filter(|(_, more)| **more > 0.0)
            .fold(0.0, |m, (mean, more)| {
                fs_spec::fmax(m, more / (mean + more))
            })
    }

    /// The guards that may pass a step between the samples `j` and `to`: bounds from the values,
    /// slopes and bends of the variables, each half of the way from its own sample.
    fn open(
        &self,
        e: &Element,
        (j, to): (usize, usize),
        (x, d): (&[Vec<f64>], &[Vec<f64>]),
        (bend, h): (&[f64], f64),
    ) -> Vec<usize> {
        let nv = e.ev.canon().n_vars();
        let vars: Vec<(f64, f64)> = (0..nv)
            .map(|n| {
                let far = bend[n] / 8.0;
                let half = |j: usize, s: f64| {
                    let (a, b) = (x[n][j], x[n][j] + s * 0.5 * h * d[n][j]);
                    (fs_spec::fmin(a, b) - far, fs_spec::fmax(a, b) + far)
                };
                let (a, b) = (half(j, 1.0), half(to, -1.0));
                (fs_spec::fmin(a.0, b.0), fs_spec::fmax(a.1, b.1))
            })
            .collect();
        steps_in(e, &vars, |_| true)
    }

    /// Where the guards `open` pass their steps in an interval: pieces on which one cannot be shown
    /// to stay between two steps are halved. `true`: one of them touches a step. `None`: the element
    /// cannot be followed; `Some(None)`: too many pieces.
    #[allow(clippy::type_complexity)]
    fn passes_of(
        &self,
        e: &mut Element,
        gap: &Gap,
        ends: (&Here, &Here),
        open: &[usize],
        (bend, reach, top): (&[f64], &[f64], f64),
        left: &mut usize,
    ) -> Option<Option<(Vec<Pass>, Vec<usize>)>> {
        let nv = e.ev.canon().n_vars();
        let mut found: Vec<Pass> = Vec::new();
        let mut parts = vec![(0.0, 1.0, open.to_vec())];
        let (mut looks, mut touched) = (0, Vec::new());
        let mut lost = vec![0; e.ev.guards().len()];
        while let Some((a, b, open)) = parts.pop() {
            looks += 1;
            *left = left.saturating_sub(1);
            if looks > MAX_PIECES || *left == 0 {
                return Some(None);
            }
            let (m, w) = (0.5 * (a + b), 0.5 * (b - a));
            let mid = gap.at(m);
            let vars: Vec<(f64, f64)> = (0..nv)
                .map(|n| {
                    let far = w * gap.h * mid.d[gap.axis][n].abs() + 0.5 * w * w * bend[n];
                    (mid.x[n] - far, mid.x[n] + far)
                })
                .collect();
            let ranges = e.ev.ranges(&vars, &e.pars);
            let mut open = steps_of(e, ranges.clone(), |g| open.contains(&g));
            // one that stands on its step, as near as the solution can tell: no instant to be found
            // (on a small piece every crossing is as near as that)
            open.retain(|&g| {
                let mut step = None;
                let on = b - a >= SMALL_PIECE
                    && [a, b, m].into_iter().all(|t| {
                        let x = gap.at(t).x;
                        let u = e.at(&x).u[g];
                        let near = TOUCH * size_of(&e.slopes(g, &x), reach);
                        let steps = e.ev.guards()[g].between(u - near, u + near, MAX_STEPS);
                        step = steps.and_then(|s| s.first().copied());
                        near > 0.0 && step.is_some()
                    })
                    && {
                        // (a slow signal that passes its step at an even pace does have an instant,
                        // the rounding of the difference of two equal ones does not)
                        let [p, q, r] = [a, m, b].map(|t| pace(e, gap, g, t).1);
                        let even = |p: f64| p * q > 0.0 && 0.5 < p / q && p / q < 2.0;
                        let moves = q.abs() * (b - a);
                        let rest = ROUNDED * size_of(&e.slopes(g, &mid.x), reach);
                        !(even(p) && even(r) && moves > rest)
                    };
                if on && step.is_some_and(|s| jumps_at(e, &mid.x, (g, s), top)) {
                    let s = e.slopes(g, &mid.x);
                    let by = e.over(&s.iter().map(|s| s.abs()).collect::<Vec<_>>());
                    touched.extend(by.iter().filter(|b| b.1 != 0.0).map(|b| b.0));
                }
                !on
            });
            if open.is_empty() {
                continue;
            }
            // a guard without bounds on a small piece: a pole has two such pieces at every size,
            // more is a function that cannot be bounded
            if b - a <= SMALL_PIECE {
                for &g in &open {
                    let none = ranges[g].is_some_and(|r| !(r.0.is_finite() && r.1.is_finite()));
                    lost[g] += usize::from(none);
                    if none && (b - a <= PIECE || lost[g] > MAX_LOST) {
                        return Some(None);
                    }
                }
            }
            if b - a > PIECE {
                parts.push((m, b, open.clone()));
                parts.push((a, m, open));
                continue;
            }
            for g in open {
                // (a sample has the same value for both of its intervals)
                let mut u = |t: f64| match t {
                    0.0 => ends.0.u[g],
                    1.0 => ends.1.u[g],
                    _ => pace(e, gap, g, t).0,
                };
                let (ua, ub) = (u(a), u(b));
                let steps = e.ev.guards()[g].between(ua, ub, MAX_STEPS)?;
                let mut at: Vec<(f64, f64)> = Vec::new();
                for step in &steps {
                    let up = ub > ua;
                    if let Some(at_) = root(e, gap, g, *step, (a, b), up) {
                        at.push((at_, *step));
                        found.push(Pass {
                            at: at_,
                            guard: g,
                            step: *step,
                            up,
                        });
                    }
                }
                // it turns there, on its step or closer to it than can be told
                if e.ev.guards()[g].jumps {
                    if steps.is_empty() {
                        // (as near as it moves on the piece, or as the solution is not exact)
                        let um = pace(e, gap, g, m).0;
                        let far = fs_spec::fmax((ua - um).abs(), (ub - um).abs());
                        let s = e.slopes(g, &gap.at(m).x);
                        let far = 2.0 * far + TOUCH * size_of(&s, reach);
                        let steps = e.ev.guards()[g].between(um - far, um + far, MAX_STEPS);
                        // (more steps than can be listed: at one of them)
                        for step in steps.unwrap_or_else(|| vec![um]) {
                            at.push((m, step));
                        }
                    }
                    for (t, step) in at {
                        let place = gap.at(t);
                        if !jumps_at(e, &place.x, (g, step), top) {
                            continue;
                        }
                        e.at(&place.x);
                        let s = e.slopes(g, &place.x);
                        let size = size_of(&s, reach);
                        // how far beyond the step it goes before it turns, by its bend here
                        let (before, after) = (t - STEP, t + STEP);
                        let bent = pace(e, gap, g, after).1 - pace(e, gap, g, before).1;
                        let pace = dot(&s, &place.d[gap.axis]) * gap.h;
                        let beyond = 0.5 * pace * pace * (after - before) / bent.abs();
                        let along = (place.d.iter().enumerate())
                            .filter(|(a, _)| *a != gap.axis)
                            .map(|(_, d)| dot(&s, d).abs())
                            .fold(0.0, fs_spec::fmax);
                        if beyond <= TOUCH * size && along <= TURN * size {
                            let by = e.over(&s.iter().map(|s| s.abs()).collect::<Vec<_>>());
                            touched.extend(by.iter().filter(|b| b.1 != 0.0).map(|b| b.0));
                        }
                    }
                }
            }
        }
        Some(Some((found, touched)))
    }

    /// One interval: `ends`: the law at its samples, `du`: the change of the guards per turn there,
    /// `swing`: that of the law over the period, `least`: what is not known of the law.
    fn look_between(
        &self,
        e: &mut Element,
        gap: &Gap,
        [from, to]: [(&Here, &[f64]); 2],
        (looked, found): (&[usize], Vec<Pass>),
        (swing, least): (f64, f64),
        out: &mut Between,
    ) -> Option<()> {
        let (ends, du) = ((from.0, to.0), (from.1, to.1));
        let mut all = found;
        let mut breaks = vec![0.0, 1.0];
        breaks.extend(all.iter().map(|p| p.at));
        let fine = if looked.is_empty() && all.is_empty() {
            3
        } else {
            0
        };
        for &g in looked {
            let (ua, ub) = (ends.0.u[g], ends.1.u[g]);
            // the parts on which it goes one way
            let mut parts = vec![(0.0, ua), (1.0, ub)];
            if du.0[g] * du.1[g] < 0.0 {
                let t = turning(e, gap, g, du.0[g] < 0.0);
                let u = pace(e, gap, g, t).0;
                parts.insert(1, (t, u));
                breaks.push(t);
            }
            for w in parts.windows(2) {
                let ((a, ua), (b, ub)) = (w[0], w[1]);
                for step in e.ev.guards()[g].between(ua, ub, MAX_STEPS)? {
                    let up = ub > ua;
                    if let Some(at) = root(e, gap, g, step, (a, b), up) {
                        all.push(Pass {
                            at,
                            guard: g,
                            step,
                            up,
                        });
                        breaks.push(at);
                    }
                }
            }
            if all.len() > MAX_STEPS {
                return None;
            }
        }
        all.sort_by(|a, b| a.at.total_cmp(&b.at).then(a.guard.cmp(&b.guard)));
        let share = 1.0 / self.sp.set.samples() as f64;
        let (mut jumps, mut weights) = (0.0, Vec::new());
        for (q, p) in all.iter().enumerate() {
            let place = gap.at(p.at);
            let s = e.slopes(p.guard, &place.x);
            let speed: Vec<f64> = place.d.iter().map(|d| dot(&s, d)).collect();
            let own = speed[gap.axis];
            let weight = own * own / speed.iter().map(|s| s * s).sum::<f64>();
            weights.push(weight);
            if !e.ev.guards()[p.guard].jumps {
                continue;
            }
            // the others at the same place are on the side that their order gives; where that is not
            // certain, the other order as well
            let mut sides = |turned: bool| -> f64 {
                let held: Vec<(usize, f64, bool)> = (all.iter().enumerate())
                    .filter(|(o, r)| *o != q && (r.at - p.at).abs() <= SAME)
                    .map(|(o, r)| {
                        let open = (r.at - p.at).abs() <= TIED;
                        (r.guard, r.step, r.up == ((o < q) != (turned && open)))
                    })
                    .collect();
                let [below, above] = e.sides(&place.x, (p.guard, p.step), &held);
                (above - below) * if p.up { 1.0 } else { -1.0 }
            };
            let (jump, other) = (sides(false), sides(true));
            let mut clash = Vec::new();
            if (jump - other).abs() > 1e-9 * fs_spec::fmax(jump.abs(), other.abs()) {
                // (moved by the same, they stay together)
                let move_of = |s: &[f64], own: f64| s.iter().map(|s| s / own).collect::<Vec<f64>>();
                let mine = move_of(&s, own);
                let tied = (all.iter().enumerate())
                    .filter(|(o, r)| *o != q && (r.at - p.at).abs() <= TIED);
                for (_, r) in tied {
                    let t = e.slopes(r.guard, &place.x);
                    let its = move_of(&t, dot(&t, &place.d[gap.axis]));
                    let size = |v: &[f64]| v.iter().fold(0.0, |m, v| fs_spec::fmax(m, v.abs()));
                    let d: Vec<f64> = its.iter().zip(&mine).map(|(a, b)| a - b).collect();
                    if size(&d) > 1e-6 * size(&mine) {
                        clash.extend(e.over(&s).iter().chain(&e.over(&t)).map(|v| v.0));
                    }
                }
            }
            // what rounding leaves of a law that only bends there
            let size = fs_spec::fmax(ends.0.f.abs(), ends.1.f.abs());
            if jump.abs() <= 1e-13 * size {
                continue;
            }
            jumps += jump;
            if !(own != 0.0 && jump.is_finite()) {
                return None;
            }
            // [f] (du/dx v) / (du/dtheta), one interval of the others axes
            let one = weight * jump * share / gap.h;
            out.terms.push(Term {
                inst: e.inst,
                open: None,
                theta: gap.theta(p.at),
                axis: gap.axis,
                rows: e.rows.clone(),
                by: e.over(&s.iter().map(|s| one * s / own).collect::<Vec<_>>()),
                left: Vec::new(),
                jump: true,
                size: jump,
                at: p.at,
                wide: 0.0,
                share: weight * share,
                clash,
                leap: None,
            });
        }
        // the slopes and the value between the breaks
        breaks.sort_by(f64::total_cmp);
        breaks.dedup();
        let nv = e.vars.len();
        let mut rest = None;
        for halved in fine..=HALVED {
            let mut mean = vec![0.0; nv];
            let (mut value, mut moment, mut way, mut size) = (0.0, 0.0, 0.0, 0.0);
            for w in breaks.windows(2) {
                let parts = 1usize << halved;
                let d = (w[1] - w[0]) / parts as f64;
                for q in 0..parts {
                    for (t, g) in GAUSS {
                        let t = w[0] + (q as f64 + t) * d;
                        let place = gap.at(t);
                        let h = e.at(&place.x);
                        value += g * d * h.f;
                        moment += g * d * (t - 0.5) * h.f;
                        let step = g * d * gap.h * dot(&h.df, &place.d[gap.axis]);
                        way += step;
                        size += step.abs();
                        mean.iter_mut()
                            .zip(&h.df)
                            .for_each(|(m, s)| *m += g * d * s);
                    }
                }
            }
            if !(value.is_finite() && way.is_finite()) {
                return None;
            }
            let (a, b) = ends;
            // (a step on a sample belongs to one of its two intervals)
            let change = b.above - a.above;
            let left = (change - way - jumps).abs();
            let big = fs_spec::fmax(a.above.abs(), b.above.abs());
            let rough = (0..nv).fold(0.0, |s, n| {
                s + gap.waves.rough[n] * fs_spec::fmax(a.df[n].abs(), b.df[n].abs())
            });
            if left > CLOSED * (size + jumps.abs() + change.abs()) + 1e-12 * big + rough + least
                // (both ends have it, and eight numbers may not show the largest; the smaller one:
                // a step can be beside one of the ends)
                && left
                    > 4.0
                        * *rest.get_or_insert_with(|| {
                            let [a, b] = [0.0, 1.0].map(|t| e.rounding(&gap.at(t).x));
                            fs_spec::fmin(a, b)
                        })
            {
                if halved == HALVED {
                    return None;
                }
                continue;
            }
            // the passing guards say how much of this axis counts
            let weight = if weights.is_empty() {
                1.0 / self.sp.set.grid.len() as f64
            } else {
                weights.iter().sum::<f64>() / weights.len() as f64
            };
            let theta = gap.theta(0.5);
            let slope = |n: usize| (a.df[n].abs() + b.df[n].abs() + mean[n].abs()) * 1e-9;
            let more: Vec<f64> = (0..nv)
                .map(|n| (n, mean[n] - 0.5 * (a.df[n] + b.df[n])))
                .map(|(n, c)| {
                    if c.abs() > slope(n) {
                        weight * share * c
                    } else {
                        0.0
                    }
                })
                .collect();
            let by = e.over(&more);
            if !by.is_empty() {
                let mut few = vec![0.0; nv];
                for q in 0..=FINER {
                    let ends = if q % FINER == 0 { 0.5 } else { 1.0 } / FINER as f64;
                    let h = e.at(&gap.at(q as f64 / FINER as f64).x);
                    few.iter_mut().zip(&h.df).for_each(|(m, s)| *m += ends * s);
                }
                let left: Vec<f64> = (mean.iter().zip(&few))
                    .map(|(m, few)| weight * share * (m - few))
                    .collect();
                let along = |h: &Here, t: f64| dot(&h.df, &gap.at(t).d[gap.axis]) * gap.h;
                let missing = (way - 0.5 * (along(a, 0.0) + along(b, 1.0))).abs();
                out.terms.push(Term {
                    inst: e.inst,
                    open: None,
                    theta: theta.clone(),
                    axis: gap.axis,
                    rows: e.rows.clone(),
                    by,
                    left: e.over(&left),
                    jump: false,
                    size: if missing > 0.0 { missing / swing } else { 0.0 },
                    at: 0.5,
                    wide: 0.0,
                    share: weight * share,
                    clash: Vec::new(),
                    leap: None,
                });
            }
            let lump = value - 0.5 * (a.f + b.f);
            let moment = moment - 0.25 * (b.f - a.f);
            if fs_spec::fmax(lump.abs(), moment.abs()) > 1e-12 * big {
                let one = |r: &(usize, f64, bool)| {
                    let s = r.1 * weight * share;
                    (r.0, s * lump, s * moment, r.2)
                };
                out.lumps.push(Lump {
                    theta,
                    axis: gap.axis,
                    rows: e.rows.iter().map(one).collect(),
                });
            }
            return Some(());
        }
        None
    }
}

/// The expression that is the whole law of an instance, for the kinds that have one.
fn expression_of(c: &Circuit, inst: u32) -> Option<(Value, &'static str)> {
    use InstKind::*;
    let i = &c.instances[inst as usize];
    let key = match i.kind {
        BehavioralV => "v",
        BehavioralI => "i",
        BehavioralR => "r",
        ChargeCap => "q",
        FluxInductor => "flux",
        _ => return None,
    };
    let of = |key: &str| (i.params.iter()).find(|p| p.key.eq_ignore_ascii_case(key));
    let p = of(key).or_else(|| of("value"))?;
    Some((p.value.clone(), key))
}

/// Has the instance a law that [`Hb::between`] looks at?
pub(super) fn is_expression(c: &Circuit, inst: u32) -> bool {
    let known = |e: u32| {
        Canon::with_state(&c.exprs, &[e]).is_ok_and(|c| {
            c.calls.is_empty() && !c.nodes.iter().any(|n| matches!(n, CNode::Pseudo { .. }))
        })
    };
    expression_of(c, inst).is_some_and(|(v, _)| match v {
        Value::Expr(e) => known(e),
        _ => true,
    })
}

//! `.pop`: the settled state of a switching circuit, by a correction of the start of one
//! period (Aprille, Trick, Proc. IEEE 60 (1972) p. 108).
//!
//! A period runs from one crossing of the trigger to the next. The states corrected are the charges
//! of the linear capacitors and the fluxes of the coils at its start; only their values at its END
//! are used, never a point in between. One run per state with that state moved gives how the end
//! follows the start, the correction makes both equal, and later passes improve the differences
//! from the pass itself. What else keeps something (latches, charges of semiconductors) comes along
//! with the end of the last period.
//!
//! **Guard.** A correction after which the change per period has not halved is taken back; if the
//! differences were fresh, [`WAIT`] periods are run as they come before the next try.
//!
//! The sources must repeat with the period: what happens once is held at its first value until the
//! state is found ([`circuit`]).

use fs_dev::api::Decline;
use fs_spec::wave::Waveform;
use std::sync::Arc;

use fs_ir::transtate::TranState;
use fs_lu::{C64, Scalar};

use fs_ir::{
    Circuit, ExprNode, InstId, InstKind, Leaf, Param, Pop, PwlRepeat, Value, Wave, WaveKind,
};

use crate::plan::{Decl, Plan};
use crate::sim::{ExecTier, RunStats, Sim, SimError};
use crate::spot::SpotSink;
use crate::tran::{Carry, Seg};
use crate::transtate::Loaded;

/// Periods from the start of the run before the first correction, and after one taken back whose
/// differences were fresh: an odd number, so that a circuit in turns of two periods is not met in the
/// same one again.
const LEAD: u32 = 5;
const WAIT: u32 = 19;
/// The start of the run may have pulses this many times longer than `maxperiod`.
const START: f64 = 20.0;
/// Points of a period at least.
pub(crate) const PARTS: f64 = 500.0;
/// The part of a state it is moved by for a difference, and the value (V, A) below which a state
/// counts as this large.
const MOVE: f64 = 1e-5;
const SMALL: f64 = 1e-3;
/// Steps of order 1 at the start of a period whose states were changed: where only coils meet at a node, the
/// trapezoidal rule would keep the jump of their voltage ringing.
pub(crate) const SETTLE: u32 = 8;
/// A change per period below this that no correction halves any more is the noise of the time steps.
const NOISE: f64 = 1e-6;
/// A state is settled when the correction of everything that keeps something moves no voltage or
/// current by more than this part.
const LEFT: f64 = 1e-4;
/// Charges of semiconductors and `idt` are states for the `.ac` as well when they have more than this
/// part of a change left after a period.
const SLOW: f64 = 1e-2;
/// A settled state is called unstable when a change of it grows by more than this part per period.
pub const GROWS: f64 = 1e-3;

/// The trigger of a run: it ends where `V(node) - level` passes 0 upwards (`sign` 1) or downwards.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Until {
    node: usize,
    level: f64,
    sign: f64,
    armed: bool,
    last: f64,
}

impl Until {
    /// An accepted point (`first`: the start, which may lie on the crossing): where between the
    /// last point and this one the crossing lies.
    pub fn passed(&mut self, x: &[f64], first: bool) -> Option<f64> {
        let v = self.sign * (x[self.node] - self.level);
        let last = std::mem::replace(&mut self.last, v);
        if first {
            return None;
        }
        if v < 0.0 {
            self.armed = true;
            return None;
        }
        (self.armed && last < 0.0).then(|| last / (last - v))
    }
}

/// What `.pop` found.
#[derive(Clone, Debug)]
pub struct Settled {
    /// The state at a trigger.
    pub state: TranState,
    /// The states corrected, there (V, A), and whether charges of semiconductors and `idt` are
    /// among them.
    pub values: Vec<f64>,
    pub all: bool,
    pub period: f64,
    /// Largest change of a state over the last period, as a part of the state, and whose it is.
    pub change: f64,
    pub worst: String,
    /// The same of a voltage or current when all that keeps something is corrected once more, and
    /// which (not looked at when a latch is not the same).
    pub left: Option<(f64, String)>,
    pub passes: u32,
    pub periods: u32,
    pub taken_back: u32,
    /// The latches, switches and comparators are the same at its start and end, and what is left
    /// moves no voltage or current by more than [`LEFT`].
    pub settled: bool,
    /// A small change of the settled state is this many times as large a period later.
    pub grows: f64,
    /// Sources that did not move at all in the search: name, and with period and value.
    pub slow: Vec<(String, String)>,
    pub stats: RunStats,
}

/// How the waves of the sources go with a period.
enum Repeats {
    /// With this period, from this time on.
    Every(Vec<f64>, f64),
    /// Once: held at its first value until the settled state is found.
    Once,
}

fn repeats(w: &Wave) -> Result<Repeats, &'static str> {
    let a = |k: usize| w.args.get(k).copied().unwrap_or(0.0);
    Ok(match w.kind {
        WaveKind::Pulse if a(6) > 0.0 && w.ncycles.is_none_or(|n| n == 0.0) => {
            Repeats::Every(vec![a(6)], a(2))
        }
        WaveKind::Sin if w.ncycles.is_none_or(|n| n == 0.0) && a(4) == 0.0 && a(2) > 0.0 => {
            Repeats::Every(vec![1.0 / a(2)], a(3))
        }
        WaveKind::Tones => {
            let f = w.args.get(1..).unwrap_or(&[]).chunks_exact(3).map(|t| t[1]);
            Repeats::Every(f.filter(|f| *f != 0.0).map(|f| 1.0 / f).collect(), 0.0)
        }
        WaveKind::Pulse | WaveKind::Exp => Repeats::Once,
        WaveKind::Pwl if w.pwl_repeat.is_none() => Repeats::Once,
        WaveKind::Pwl if w.pwl_repeat == Some(PwlRepeat::Times(1)) => Repeats::Once,
        WaveKind::Pwl => return Err("a PWL that repeats"),
        WaveKind::Sin => return Err("a SINE that is damped, ends or has no frequency"),
        WaveKind::Sffm => return Err("SFFM"),
        WaveKind::File => return Err("a sound file"),
        WaveKind::Fra => return Err(".fra"),
    })
}

/// The circuit whose settled state is looked for: what happens once is held at its first value.
/// With `found`, the circuit that goes on from there: those waves begin at the trigger.
pub fn circuit(c: &Circuit, found: Option<&Settled>) -> Result<Circuit, Decline> {
    let mut c = c.clone();
    if c.exprs.nodes.contains(&ExprNode::Leaf(Leaf::Time)) {
        return Err(Decline::new(
            "lt:pop:time",
            None,
            ".pop: an expression that contains time does not repeat with the period".to_string(),
        ));
    }
    if !c.heats.is_empty() {
        return Err(Decline::new(
            "lt:pop:heat",
            None,
            ".pop does not go with .heat: a temperature is no state that it corrects".to_string(),
        ));
    }
    for (k, i) in c.instances.iter_mut().enumerate() {
        let Some(w) = i.source.as_ref().and_then(|s| s.wave.as_ref()) else {
            continue;
        };
        let waves = match i.flags.idle_in_pop {
            true => Ok(Repeats::Once),
            false => repeats(w),
        };
        match waves {
            Ok(Repeats::Every(..)) => {}
            Ok(Repeats::Once) => {
                if !i.params.iter().any(|p| &*p.key == crate::INJECT) {
                    i.params.push(Param {
                        key: crate::INJECT.into(),
                        value: Value::Num(1.0),
                    });
                }
            }
            Err(what) => {
                return Err(Decline::new(
                    "lt:pop:source",
                    Some(k as InstId),
                    format!("{}: .pop does not go with {what}", i.name),
                ));
            }
        }
    }
    match found {
        None => Ok(crate::transtate::before_injection(&c)?.unwrap_or(c)),
        Some(s) => {
            c.tran_start = Some(Arc::new(s.state.clone()));
            Ok(c)
        }
    }
}

struct Null;
impl fs_ir::output::RowSink for Null {
    fn begin(&mut self, _: &str, _: &[String]) {}
    fn row(&mut self, _: f64, _: &[f64]) {}
    fn end(&mut self) {}
}

/// `a x = b` by elimination with row exchanges; `None`: singular.
fn solve<T: Scalar>(mut a: Vec<Vec<T>>, mut b: Vec<T>) -> Option<Vec<T>> {
    let n = b.len();
    for k in 0..n {
        let p = (k..n).reduce(|p, i| if a[i][k].mag() > a[p][k].mag() { i } else { p })?;
        a.swap(k, p);
        b.swap(k, p);
        if a[k][k].mag() == 0.0 || !a[k][k].mag().is_finite() {
            return None;
        }
        let one = a[k][k].recip();
        for i in k + 1..n {
            let f = a[i][k].mul(one);
            let (up, down) = a.split_at_mut(i);
            (down[0][k..].iter_mut().zip(&up[k][k..])).for_each(|(x, y)| *x = x.sub(f.mul(*y)));
            b[i] = b[i].sub(f.mul(b[k]));
        }
    }
    for k in (0..n).rev() {
        for j in k + 1..n {
            b[k] = b[k].sub(a[k][j].mul(b[j]));
        }
        b[k] = b[k].mul(a[k][k].recip());
    }
    b.iter().all(|x| x.mag().is_finite()).then_some(b)
}

/// The factor by which a small change grows per period in the end, `m` being how the change over a
/// period follows its start: the root of the size of a high power, so pairs that turn count as well.
fn growth(mut m: Vec<Vec<f64>>) -> f64 {
    m.iter_mut().enumerate().for_each(|(k, row)| row[k] += 1.0);
    let (mut ln, mut part) = (0.0, 1.0);
    for _ in 0..30 {
        let size = m
            .iter()
            .flatten()
            .fold(0.0, |a, x| fs_spec::fmax(a, x.abs()));
        if size == 0.0 {
            return 0.0;
        }
        ln += part * fs_libm::log(size);
        part *= 0.5;
        m.iter_mut().flatten().for_each(|x| *x /= size);
        let row = |r: &Vec<f64>| {
            let at = |k: usize| r.iter().zip(&m).map(|(x, o)| x * o[k]).sum::<f64>();
            (0..r.len()).map(at).collect::<Vec<f64>>()
        };
        m = m.iter().map(row).collect();
    }
    fs_libm::exp(ln)
}

/// Where a state lies: a history slot, or a change on its way ([`Loaded::on_way`]).
#[derive(Clone, Copy, PartialEq)]
enum At {
    Slot(u32),
    Way([usize; 2]),
}

/// The states that are corrected.
struct States {
    /// Place, value of its unit (C, L, or a delay), name.
    of: Vec<(At, f64, String)>,
}

impl States {
    /// `s`: any state of the circuit. `all`: with the charges of semiconductors and `idt`.
    fn new(p: &Plan, s: &Loaded, all: bool) -> States {
        let inst = |i: InstId| &p.circuit.instances[i as usize];
        let (c, l) = (&p.caps, &p.inds);
        let caps = (0..c.c.len()).map(|k| (c.q_base + k as u32, c.c[k], c.inst[k]));
        let inds = (0..l.l.len()).map(|k| (l.phi_base + k as u32, l.l[k], l.inst[k]));
        // with `Rser`, `Q=`, `Flux=`, a core or as `Cout` of an OTA they keep it themselves
        let own = p.groups.iter().flat_map(|g| &g.log).flat_map(|d| {
            use InstKind::{BehavioralI, BehavioralV, CapRser, ChargeCap, FluxInductor, LtADevice};
            let (i, slots) = match *d {
                Decl::Charge(i, q, _) | Decl::OwnCharge(i, q) => (i, q..q + 1),
                Decl::States(i, n, q) if matches!(inst(i).kind, BehavioralI | BehavioralV) => {
                    (i, q..q + n)
                }
                _ => return vec![],
            };
            let value = |k| fs_dev::params::num(&inst(i).params, k);
            let unit = match inst(i).kind {
                CapRser => value("c").or(value("value")),
                LtADevice => value("cout"),
                k if all || matches!(k, ChargeCap | FluxInductor) => None,
                _ => return vec![],
            };
            let own = |q: u32| (q, unit.unwrap_or(s.s0[q as usize].abs()), i);
            slots.map(own).collect()
        });
        // (`cshunt` capacitors are no part of the circuit)
        let n = p.circuit.instances.len();
        let of = (caps.chain(inds).chain(own)).filter(|o| o.1 > 0.0 && (o.2 as usize) < n);
        let of = of.map(|(q, u, i)| (At::Slot(q), u, i));
        let way = s.on_way(p).into_iter().map(|(w, i, u)| (At::Way(w), u, i));
        let of = of.chain(way);
        States {
            of: of
                .map(|(q, u, i)| (q, u, inst(i).name.to_string()))
                .collect(),
        }
    }

    /// Their values in V and A (the charge or flux of a nonlinear part: 1 in the state of `new`).
    fn at(&self, p: &Plan, s: &Loaded) -> Vec<f64> {
        let index = |slot: u32, base: u32, n: usize| {
            (slot.checked_sub(base).map(|k| k as usize)).filter(|k| *k < n)
        };
        (self.of.iter())
            .map(|&(at, unit, _)| {
                let slot = match at {
                    At::Slot(slot) => slot,
                    // (one that has come out: no time is left)
                    At::Way(w) => return s.way(w).unwrap_or(0.0) / unit,
                };
                let v = if let Some(k) = index(slot, p.inds.phi_base, p.inds.l.len()) {
                    crate::t0::flux(p, &s.x, k) / unit
                } else if let Some(k) = index(slot, p.caps.q_base, p.caps.c.len()) {
                    s.x[p.caps.a[k] as usize] - s.x[p.caps.b[k] as usize]
                } else {
                    s.s0[slot as usize] / unit
                };
                let moved = s.moved.iter().filter(|m| m.0 == slot);
                v + moved.map(|m| m.1 / unit).sum::<f64>()
            })
            .collect()
    }

    /// `s` with the values `to`, `have` being its own (none: not changed).
    fn put(&self, s: &Loaded, have: &[f64], to: &[f64]) -> Loaded {
        let d = |k: usize| have.get(k).map_or(0.0, |a| to[k] - a);
        let mut moved = vec![];
        let mut to = s.with(vec![]);
        for (k, o) in self.of.iter().enumerate() {
            match o.0 {
                At::Slot(slot) => moved.push((slot, d(k) * o.1)),
                At::Way(w) if d(k) != 0.0 => to.move_way(w, d(k) * o.1),
                At::Way(_) => {}
            }
        }
        to.with(moved)
    }
}

/// The same counts ([`Loaded::counts`]).
fn alike(a: &[f64], b: &[f64]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a == b || (a - b).abs() < 0.5)
}

/// Largest change from `a` to `b` as a part of the state `of`, and which.
fn change(a: &[f64], b: &[f64], of: &[f64]) -> (f64, usize) {
    (a.iter()
        .zip(b)
        .zip(of)
        .map(|((a, b), of)| (b - a).abs() / (of.abs() + SMALL))
        .enumerate())
    .fold((0.0, 0), |m, (k, d)| if d > m.0 { (d, k) } else { m })
}

/// The start of the next period that `j`, how the change over a period follows its start, gives
/// after `q`, and by how much it is another one. It goes on from the end of `q`, which has the
/// newest latches and inner charges.
fn corrected(z: &States, j: Vec<Vec<f64>>, q: &Pass) -> Option<(Vec<f64>, Loaded)> {
    let dx = solve(j, q.a.iter().zip(&q.b).map(|(a, b)| a - b).collect())?;
    let to: Vec<f64> = q.a.iter().zip(&dx).map(|(a, d)| a + d).collect();
    let s = z.put(&q.to, &q.b, &to);
    Some((dx, s))
}

/// One period: its start, end and the values of the states there.
struct Pass {
    from: Loaded,
    to: Loaded,
    a: Vec<f64>,
    b: Vec<f64>,
}

struct Finder<'s, 'a> {
    sim: &'s mut Sim<'a>,
    tier: ExecTier,
    pop: Pop,
    until: Until,
    maxstep: f64,
    stats: RunStats,
    periods: u32,
    /// The last time that was reached.
    latest: f64,
}

impl Finder<'_, '_> {
    /// From `start` (`None`: the start of the run) to the next trigger.
    fn run(&mut self, start: Option<&Loaded>) -> Result<Loaded, SimError> {
        let from = start.map_or(0.0, |s| s.time);
        let lead = if self.periods <= LEAD { START } else { 1.0 };
        let to = from + lead * self.pop.maxperiod;
        let seg = Seg {
            from,
            to,
            end: to,
            tstart: from,
            maxstep: self.maxstep,
            start,
            first: false,
            last: false,
            save: false,
            until: Some(self.until),
        };
        let mut null = Null;
        let mut sink = SpotSink::new(&mut null);
        loop {
            let mut carry = Carry::default();
            let r =
                (self.sim).run_tran_once(self.tier, &seg, Some(&self.stats), &mut carry, &mut sink);
            match r {
                Err(SimError::TimestepTooSmall { .. } | SimError::RescueBudget { .. })
                    if sink.replay() => {}
                Err(e) => return Err(e),
                Ok(st) => {
                    self.stats = st;
                    self.periods += 1;
                    let end = carry.end.as_ref().map_or(0.0, |e| e.time);
                    self.latest = fs_spec::fmax(self.latest, end);
                    return carry.end.map(|b| *b).ok_or_else(|| SimError::RunDeclined {
                        key: "lt:pop:trigger",
                        reason: format!(
                            ".pop: V({}) did not pass {} V {} from t = {:.6e} s to {:.6e} s, maxperiod = {} s",
                            self.pop.node,
                            self.pop.level,
                            if self.pop.rise { "upwards" } else { "downwards" },
                            from,
                            to,
                            self.pop.maxperiod
                        ),
                    });
                }
            }
        }
    }

    fn pass(&mut self, z: &States, from: Loaded) -> Result<Pass, SimError> {
        let p = self.sim.plan;
        let from = if from.moved.is_empty() {
            z.put(&from, &[], &[])
        } else {
            from
        };
        let to = self.run(Some(&from))?;
        let (a, b) = (z.at(p, &from), z.at(p, &to));
        Ok(Pass { from, to, a, b })
    }

    /// How the change over a period follows its start: one period per state. With `time` the time of the
    /// start is one more state: a trigger that the circuit sets itself may move against the clock.
    fn differences(
        &mut self,
        z: &States,
        at: &Pass,
        time: bool,
    ) -> Result<Vec<Vec<f64>>, SimError> {
        let p = self.sim.plan;
        let n = at.a.len();
        let period = at.to.time - at.from.time;
        let mut m = vec![vec![0.0; n + usize::from(time)]; n + usize::from(time)];
        for k in 0..m.len() {
            let mut d = MOVE;
            let from = if k < n {
                d *= at.a[k].abs() + 0.1;
                let mut to = at.a.clone();
                to[k] += d;
                let own = z.at(p, &at.from.with(vec![]));
                z.put(&at.from, &own, &to)
            } else {
                let mut from = at.from.clone();
                from.time += d * period;
                from
            };
            let q = self.pass(z, from)?;
            for (i, row) in m.iter_mut().enumerate() {
                row[k] = match i < n {
                    true => q.b[i] - at.b[i],
                    false => (q.to.time - at.to.time) / period,
                } / d
                    - f64::from(u8::from(i == k));
            }
        }
        Ok(m)
    }
}

/// The value of a pulse source that has no corner and no ramp from its start to the time `to`.
fn flat(w: &Wave, to: f64) -> Option<f64> {
    let pulse = Some(w).filter(|w| w.kind == WaveKind::Pulse)?;
    let pulse = Waveform::pulse(&pulse.args, pulse.ncycles).ok()?;
    let (v, mut next) = (pulse.value(0.0), f64::INFINITY);
    pulse.breakpoints(0.0, 0.0, &mut |t| {
        if t > 0.0 {
            next = fs_spec::fmin(next, t);
        }
    });
    (next >= to && pulse.value(to) == v).then_some(v)
}

/// The sources must repeat with the period found, or not move until `to`: these are given back
/// ([`Settled::slow`]).
fn fits(p: &Plan, from: f64, period: f64, to: f64) -> Result<Vec<(String, String)>, SimError> {
    let mut slow = vec![];
    for i in &p.circuit.instances {
        let Some(w) = i.source.as_ref().and_then(|s| s.wave.as_ref()) else {
            continue;
        };
        let Ok(Repeats::Every(each, start)) = repeats(w) else {
            continue;
        };
        for t in each {
            let n = period / t;
            if (n - n.round()).abs() > 1e-6 * fs_spec::fmax(n, 1.0)
                || n.round() < 1.0
                || start > from
            {
                if let Some(v) = flat(w, to) {
                    let unit = if i.kind == InstKind::Vsource {
                        "V"
                    } else {
                        "A"
                    };
                    let said = format!("{} (period {t} s) at {v} {unit}", i.name);
                    slow.push((i.name.to_string(), said));
                    continue;
                }
                return Err(SimError::RunDeclined {
                    key: "lt:pop:source",
                    reason: format!(
                        ".pop: the period from trigger to trigger is {period:.9e} s, that of {} is \
                         {t:.9e} s (from t = {start:.3e} s on): they do not go together",
                        i.name
                    ),
                });
            }
        }
    }
    Ok(slow)
}

impl Sim<'_> {
    /// The settled state at the trigger of the circuit's `.pop` card. The plan is that of
    /// [`circuit`] without a state.
    pub fn find_pop(&mut self, tier: ExecTier) -> Result<Settled, SimError> {
        let p = self.plan;
        let (Some(pop), Some(ts)) = (p.circuit.pop.clone(), p.tran) else {
            return Err(SimError::NoAnalysis("pop"));
        };
        let node = (p.unk_name.iter().position(|n| **n == *pop.node)).ok_or_else(|| {
            SimError::RunDeclined {
                key: "lt:pop:trigger",
                reason: format!(".pop: the circuit has no node {}", pop.node),
            }
        })?;
        let tmax = ts.tmax.filter(|m| *m > 0.0).unwrap_or(f64::INFINITY);
        let sign = if pop.rise { 1.0 } else { -1.0 };
        let until = Until {
            node,
            level: pop.level,
            sign,
            armed: false,
            last: 0.0,
        };
        let mut f = Finder {
            tier,
            until,
            maxstep: fs_spec::fmin(tmax, pop.maxperiod / PARTS),
            stats: self.stats(""),
            periods: 0,
            latest: 0.0,
            sim: self,
            pop,
        };
        let mut s = f.run(None)?;
        for _ in 0..LEAD {
            let e = f.run(Some(&s))?;
            f.maxstep = fs_spec::fmin(tmax, (e.time - s.time) / PARTS);
            s = e;
        }
        let mut z = States::new(p, &s, false);
        let mut q = f.pass(&z, s)?;
        let (mut d, _) = change(&q.a, &q.b, &q.a);
        let mut j: Option<Vec<Vec<f64>>> = None;
        let (mut passes, mut back, mut fresh) = (0, 0, false);
        let (mut settled, mut grows) = (false, 0.0);
        let (mut left, mut full, mut slow) = (None, false, false);
        let mut last = f64::INFINITY;
        let mut worst;
        loop {
            while d > f.pop.tol && passes < f.pop.passes * (1 + u32::from(full)) {
                passes += 1;
                if j.is_none() {
                    j = Some(f.differences(&z, &q, false)?);
                    fresh = true;
                }
                // (against the state before as well: over a wrong step to 1e10 A every change is small)
                let next = (j.clone()).and_then(|j| corrected(&z, j, &q));
                let better = next.and_then(|(dx, s)| {
                    let n = f.pass(&z, s).ok()?;
                    let e = change(&n.a, &n.b, &n.a).0;
                    Some((fs_spec::fmax(e, change(&n.a, &n.b, &q.a).0), e, dx, n))
                });
                match better {
                    Some((most, e, dx, n)) if most < 0.5 * d => {
                        // the pass itself is one more difference (Broyden)
                        let dd: f64 = dx.iter().map(|x| x * x).sum();
                        for (i, row) in j.iter_mut().flatten().enumerate() {
                            let jd: f64 = row.iter().zip(&dx).map(|(a, b)| a * b).sum();
                            let u = (n.b[i] - n.a[i]) - (q.b[i] - q.a[i]) - jd;
                            row.iter_mut().zip(&dx).for_each(|(x, d)| *x += u * d / dd);
                        }
                        (q, d, fresh) = (n, e, false);
                    }
                    _ if d < NOISE => break,
                    _ if !fresh => j = None,
                    _ => {
                        back += 1;
                        for _ in 0..WAIT {
                            q = f.pass(&z, q.to)?;
                        }
                        (d, _) = change(&q.a, &q.b, &q.a);
                        j = None;
                    }
                }
            }

            // One period as it comes: everything must repeat, also what is not corrected but shows
            // in a voltage or a current
            let was = q.to.x.clone();
            q = f.pass(&z, q.to)?;
            // (whole numbers, times and voltages: a count that went on differs by 1)
            let same = q.from.bits == q.to.bits && alike(&q.from.counts(p), &q.to.counts(p));
            let state = change(&q.a, &q.b, &q.a);
            let other = change(&was, &q.to.x, &was);
            (d, worst) = match state.0 <= LEFT && other.0 > LEFT {
                true => (other.0, p.unk_name[other.1].to_string()),
                false => (
                    state.0,
                    z.of.get(state.1).map_or(String::new(), |o| o.2.clone()),
                ),
            };
            if !same {
                break;
            }
            // what is left: the correction of all that keeps something, made
            let all = States::new(p, &q.to, true);
            (q.a, q.b) = (all.at(p, &q.from), all.at(p, &q.to));
            let n = q.a.len();
            let mut m = f.differences(&all, &q, true)?;
            grows = growth(m.clone());
            m.truncate(n);
            m.iter_mut().for_each(|row| row.truncate(n));
            // what else keeps something, and how much of itself it has after a period
            let more = |k: &usize| z.of.iter().all(|o| o.0 != all.of[*k].0);
            let more: Vec<usize> = (0..n).filter(more).collect();
            let own = |i: &usize| more.iter().map(|k| m[*i][*k]).collect();
            slow = growth(more.iter().map(own).collect()) > SLOW;
            let next = corrected(&all, m, &q).and_then(|(_, s)| f.pass(&all, s).ok());
            let rest =
                (next.as_ref()).map_or((f64::INFINITY, 0), |t| change(&q.to.x, &t.to.x, &q.to.x));
            left = Some((rest.0, p.unk_name[rest.1].to_string()));
            settled = d <= LEFT && rest.0 <= LEFT;
            if settled || (full && !(rest.0 < 0.5 * last && passes < 2 * f.pop.passes)) {
                break;
            }
            // that correction is good as long as each leaves less than half of the one before
            if let (true, Some(t)) = (full, next) {
                (q, last, passes) = (t, rest.0, passes + 1);
            }
            // something else is slow: it is one of the states from here on
            (z, j, full) = (all, None, true);
            (d, _) = change(&q.a, &q.b, &q.a);
        }
        let slow_sources = match settled || f.pop.onfail == 0.0 {
            true => fits(p, q.from.time, q.to.time - q.from.time, f.latest)?,
            false => vec![],
        };
        Ok(Settled {
            state: q.to.save(p),
            values: States::new(p, &q.to, full || slow).at(p, &q.to),
            all: full || slow,
            period: q.to.time - q.from.time,
            change: d,
            worst,
            left,
            passes,
            periods: f.periods,
            taken_back: back,
            settled,
            grows,
            slow: slow_sources,
            stats: f.stats,
        })
    }
}

/// `.ac` with `.pop`: the answer of the settled circuit to small tones.
#[derive(Clone, Debug)]
pub struct Response {
    pub freqs: Vec<f64>,
    pub log: bool,
    /// Per frequency, per column.
    pub rows: Vec<Vec<C64>>,
    /// Where two sizes of the tone do not agree: column, frequency, by how much.
    pub off: Vec<(usize, f64, f64)>,
    pub periods: u32,
}

/// One period of the settled circuit after a change: the states at its end, and per column and
/// frequency the integral of the column times `exp(-jw(t - start))`, over the period.
#[derive(Clone, Debug)]
pub struct Period {
    end: Vec<f64>,
    state: TranState,
    /// The values of the states of `state` itself.
    values: Vec<f64>,
    bits: Vec<bool>,
    counts: Vec<f64>,
    part: Vec<C64>,
    pub columns: Vec<String>,
    pub meta: fs_ir::output::RowMeta,
}

impl Period {
    /// The latches, switches, comparators and counts at the end are the same.
    fn like(&self, o: &Period) -> bool {
        self.bits == o.bits && alike(&self.counts, &o.counts)
    }

    /// `(self - o) * k`.
    fn less(&self, o: &Period, k: f64) -> (Vec<f64>, Vec<C64>) {
        let end = self.end.iter().zip(&o.end).map(|(a, b)| (a - b) * k);
        let part = (self.part.iter().zip(&o.part))
            .map(|(a, b)| C64::new((a.re - b.re) * k, (a.im - b.im) * k));
        (end.collect(), part.collect())
    }
}

/// Sizes of the tone (of the largest AC source) and of the change of a state for a difference: the
/// answer counts when two of them, a factor 10 apart and with other time steps, agree within
/// `AGREE` (0.1 dB, 1 degree).
const SIZES: [f64; 3] = [1e-4, 1e-5, 1e-6];
const AGREE: f64 = 0.012;
/// Where the period may begin, as parts of it from the trigger on.
const BEGIN: [f64; 3] = [0.0, 0.382, 0.618];
/// A column this much smaller than the largest one is not compared.
const TINY: f64 = 1e-6;

fn add(a: C64, b: C64) -> C64 {
    C64::new(a.re + b.re, a.im + b.im)
}

fn mag(v: C64) -> f64 {
    (v.re * v.re + v.im * v.im).sqrt()
}

fn cis(w: f64) -> C64 {
    C64::new(fs_libm::cos(w), fs_libm::sin(w))
}

/// The integrals over `[0, h]` of `exp(-jwt)` and of `t/h exp(-jwt)`, over `h`; `a = w h`.
fn weights(a: f64) -> [C64; 2] {
    if a.abs() > 1.0 {
        let e = cis(-a);
        // (1 - e) / (j a), (e (1 + j a) - 1) / a^2
        let f0 = C64::new(-e.im / a, -(1.0 - e.re) / a);
        let g = e.mul(C64::new(1.0, a)).sub(C64::new(1.0, 0.0));
        return [f0, C64::new(g.re / (a * a), g.im / (a * a))];
    }
    // sum of (-ja)^k / k! times 1/(k+1) and 1/(k+2)
    let (mut p, mut r) = (C64::new(1.0, 0.0), [C64::ZERO; 2]);
    for k in 0..20 {
        let k = f64::from(k);
        for (r, d) in r.iter_mut().zip([k + 1.0, k + 2.0]) {
            *r = add(*r, C64::new(p.re / d, p.im / d));
        }
        p = p.mul(C64::new(0.0, -a / (k + 1.0)));
    }
    r
}

/// The columns of a run, straight between two rows, times the tones.
struct Parts<'f> {
    freqs: &'f [f64],
    from: f64,
    last: Option<(f64, Vec<f64>)>,
    part: Vec<C64>,
    columns: Vec<String>,
    meta: fs_ir::output::RowMeta,
}

impl fs_ir::output::RowSink for Parts<'_> {
    fn begin(&mut self, _: &str, columns: &[String]) {
        self.columns = columns.to_vec();
        self.part = vec![C64::ZERO; columns.len() * self.freqs.len()];
    }
    fn meta(&mut self, meta: &fs_ir::output::RowMeta) {
        self.meta = meta.clone();
    }
    fn row(&mut self, t: f64, y: &[f64]) {
        // (the row at the start does not know a changed charge yet)
        if t <= self.from {
            return;
        }
        let first = self.last.is_none();
        let (t1, y1) = self.last.get_or_insert_with(|| (self.from, y.to_vec()));
        let h = t - *t1;
        for (k, f) in self.freqs.iter().enumerate() {
            let w = 2.0 * std::f64::consts::PI * f;
            let [a, b] = weights(w * h);
            let e = cis(-w * (*t1 - self.from));
            let e = C64::new(e.re * h, e.im * h);
            let (a, b) = (e.mul(a), e.mul(b));
            let n = y.len();
            for ((p, u), v) in self.part[k * n..].iter_mut().zip(&*y1).zip(y) {
                let d = v - u;
                *p = add(*p, C64::new(u * a.re + d * b.re, u * a.im + d * b.im));
            }
        }
        *t1 = t;
        if !first {
            y1.copy_from_slice(y);
        }
    }
    fn end(&mut self) {}
}

/// The settled circuit with a tone `size * cos(2 pi f (t - start) + turn)` on its AC sources; the
/// response is per volt or ampere of AC (`f = 0`: none).
fn with_tone(c: &Circuit, s: &Settled, f: f64, size: f64, turn: f64) -> Arc<Circuit> {
    let mut c = c.clone();
    for i in &mut c.instances {
        let Some(src) = &mut i.source else { continue };
        let Some((mag, phase)) = src.ac.filter(|a| a.0 != 0.0) else {
            continue;
        };
        let at = (90.0 + turn + phase - 360.0 * (f * s.state.time).fract()) % 360.0;
        src.wave = Some(Wave {
            kind: WaveKind::Sin,
            args: vec![src.dc.unwrap_or(0.0), size * mag, f, 0.0, 0.0, at],
            ncycles: None,
            pwl: vec![],
            pwl_repeat: None,
            samples: None,
        });
    }
    Arc::new(c)
}

/// Runs a period of a circuit from a settled state: states moved, frequencies of the integrals, steps at least.
pub type Runs<'r, E> =
    dyn FnMut(&Arc<Circuit>, &Settled, &[(usize, f64)], &[f64], f64) -> Result<Period, E> + 'r;
/// Columns that differ, and by how much.
type Far = Vec<(usize, f64)>;

/// `.ac` with `.pop`: one period from the settled state for every state moved a little and for every
/// tone gives how the end of a period follows both. The tone then finds the start `x` that comes
/// back turned by its own phase, `exp(jwT) x = J x + b`, and the answer is the mean of the column
/// times `exp(-jwt)`. All differences are of a change up and the same down. `pass` runs a circuit
/// with some states moved; `held` is the circuit the state was found with.
pub fn response<E>(
    of: &Circuit,
    held: &Circuit,
    s: &Settled,
    pass: &mut Runs<'_, E>,
    fail: &dyn Fn(Decline) -> E,
) -> Result<(Response, Period), E> {
    for part in BEGIN {
        let mut at = s.clone();
        if part > 0.0 {
            at.period *= part;
            let p = pass(&with_tone(held, s, 0.0, 0.0, 0.0), &at, &[], &[], PARTS)?;
            (at.state, at.values, at.period) = (p.state, p.values, s.period);
        }
        if let Some(r) = response_at(of, held, &at, pass, fail)? {
            return Ok(r);
        }
    }
    let text =
        ".ac with .pop: a switch, latch or comparator changes at every start tried for the period";
    Err(fail(Decline::new("lt:pop:ac", None, text)))
}

/// [`response`] with the period that begins at `s`. `None`: a small change moves an edge over the
/// end of the period, whose differences are those of two halves then.
fn response_at<E>(
    of: &Circuit,
    held: &Circuit,
    s: &Settled,
    pass: &mut Runs<'_, E>,
    fail: &dyn Fn(Decline) -> E,
) -> Result<Option<(Response, Period)>, E> {
    let c = held;
    let spec = crate::ac::SmallSignal::resolve(of).map_err(fail)?.ac;
    let Some(spec) = spec else {
        return Err(fail(Decline::new("lt:pop:ac", None, "no .ac")));
    };
    if !(of.loopgains.is_empty() && of.nets.is_empty()) {
        let text = ".loopgain and .net do not go with .pop: write AC 1 on the source in the loop and \
                    divide the voltages of its two nodes";
        return Err(fail(Decline::new("lt:pop:ac", None, text)));
    }
    let mut largest = 0.0f64;
    for (k, i) in c.instances.iter().enumerate() {
        let Some(src) = &i.source else { continue };
        let Some((mag, _)) = src.ac.filter(|a| a.0 != 0.0) else {
            continue;
        };
        if src.wave.is_some() {
            let text = format!("{}: with .pop an AC source has a DC value only", i.name);
            return Err(fail(Decline::new("lt:pop:ac", Some(k as InstId), text)));
        }
        largest = fs_spec::fmax(largest, mag.abs());
    }
    if largest == 0.0 {
        let text = ".ac: no source has an AC value".to_string();
        return Err(fail(Decline::new("lt:pop:ac", None, text)));
    }
    let n = s.values.len();
    let quiet = with_tone(c, s, 0.0, 0.0, 0.0);
    let mut like = pass(&quiet, s, &[], &[], PARTS)?;
    let mut periods = 1;
    // per size: how the end of a period and the integrals follow each state
    let mut by_state: Vec<Vec<(Vec<f64>, Vec<C64>)>> = vec![];
    let (mut rows, mut off) = (vec![], vec![]);
    for (fk, &f) in spec.freqs.iter().enumerate() {
        let turn = cis(2.0 * std::f64::consts::PI * f * s.period);
        let mut got: Vec<Vec<C64>> = vec![];
        // the worst difference of a pair, its smaller tone, all columns that differ
        let mut best: Option<(f64, usize, Far)> = None;
        for (k, size) in SIZES.into_iter().enumerate() {
            let n_steps = PARTS * (1.0 + 0.13 * k as f64);
            if by_state.len() == k {
                let mut of = vec![];
                for (i, v) in s.values.iter().enumerate() {
                    let d = size * (v.abs() + 0.1);
                    let up = pass(&quiet, s, &[(i, d)], &spec.freqs, n_steps)?;
                    let down = pass(&quiet, s, &[(i, -d)], &spec.freqs, n_steps)?;
                    if !up.like(&down) {
                        return Ok(None);
                    }
                    of.push(up.less(&down, 0.5 / d));
                    periods += 2;
                }
                by_state.push(of);
            }
            let d = size / largest;
            let mut tone = |turn: f64| -> Result<_, E> {
                let up = pass(&with_tone(c, s, f, d, turn), s, &[], &[f], n_steps)?;
                let down = pass(&with_tone(c, s, f, -d, turn), s, &[], &[f], n_steps)?;
                like = up.clone();
                periods += 2;
                Ok(up.like(&down).then(|| up.less(&down, 0.5 / d)))
            };
            // exp(jwt) = cos + j sin
            let (Some(re), Some(im)) = (tone(0.0)?, tone(-90.0)?) else {
                return Ok(None);
            };
            let j = |a: C64, b: C64| C64::new(a.re - b.im, a.im + b.re);
            let of = &by_state[k];
            let of_state = |r: usize, c: usize| C64::new(-of[c].0[r], 0.0);
            let at = |r, c| add(if c == r { turn } else { C64::ZERO }, of_state(r, c));
            let a = (0..n).map(|r| (0..n).map(|c| at(r, c)).collect());
            let b = re.0.iter().zip(&im.0).map(|(a, b)| C64::new(*a, *b));
            let Some(x) = solve(a.collect(), b.collect()) else {
                continue;
            };
            let nc = re.1.len();
            let row: Vec<C64> = (0..nc)
                .map(|c| {
                    let mut v = j(re.1[c], im.1[c]);
                    for (x, of) in x.iter().zip(of) {
                        v = x.fma(of.1[fk * nc + c], v);
                    }
                    C64::new(v.re / s.period, v.im / s.period)
                })
                .collect();
            if let Some(last) = got.last() {
                let top = row.iter().fold(0.0f64, |m, v| fs_spec::fmax(m, mag(*v)));
                let far: Far = (row.iter().zip(last).enumerate())
                    .map(|(c, (a, b))| (c, fs_spec::fmax(mag(*a), mag(*b)), mag(a.sub(*b))))
                    .filter(|(_, big, d)| *big > TINY * top && *d > AGREE * big)
                    .map(|(c, big, d)| (c, d / big))
                    .collect();
                let e = far.iter().fold(0.0, |m, f| fs_spec::fmax(m, f.1));
                if best.as_ref().is_none_or(|b| e < b.0) {
                    best = Some((e, got.len(), far));
                }
            }
            got.push(row);
            if best.as_ref().is_some_and(|b| b.2.is_empty()) {
                break;
            }
        }
        // (the smaller tone of the pair is the more linear one)
        let Some((_, k, far)) = best else {
            let text = format!(".ac with .pop: no answer at {f:.6e} Hz");
            return Err(fail(Decline::new("lt:pop:ac", None, text)));
        };
        off.extend(far.into_iter().map(|(c, e)| (c, f, e)));
        rows.push(got.swap_remove(k));
    }
    let r = Response {
        freqs: spec.freqs,
        log: spec.log,
        rows,
        off,
        periods,
    };
    Ok(Some((r, like)))
}

impl Sim<'_> {
    /// One period of at least `steps` steps from the settled state, with some of its states
    /// (their number, V or A) moved.
    pub fn pop_period(
        &mut self,
        tier: ExecTier,
        s: &Settled,
        moved: &[(usize, f64)],
        freqs: &[f64],
        steps: f64,
    ) -> Result<Period, SimError> {
        let p = self.plan;
        let ts = p.tran.ok_or(SimError::NoAnalysis("tran"))?;
        let start = crate::transtate::resolve(p, &s.state).map_err(crate::tran::state_err)?;
        let z = States::new(p, &start, s.all);
        let mut to = vec![0.0; z.of.len()];
        moved.iter().for_each(|&(k, d)| to[k] = d);
        let start = z.put(&start, &vec![0.0; to.len()], &to);
        let from = s.state.time;
        let tmax = ts.tmax.filter(|m| *m > 0.0).unwrap_or(f64::INFINITY);
        let seg = Seg {
            from,
            to: from + s.period,
            end: from + s.period,
            tstart: from,
            maxstep: fs_spec::fmin(tmax, s.period / steps),
            start: Some(&start),
            first: true,
            last: true,
            save: true,
            until: None,
        };
        let mut parts = Parts {
            freqs,
            from,
            last: None,
            part: vec![],
            columns: vec![],
            meta: fs_ir::output::RowMeta::default(),
        };
        let mut sink = SpotSink::new(&mut parts);
        let mut carry = Carry::default();
        loop {
            let r = self.run_tran_once(tier, &seg, None, &mut carry, &mut sink);
            match r {
                Err(SimError::TimestepTooSmall { .. } | SimError::RescueBudget { .. })
                    if sink.replay() => {}
                r => {
                    r?;
                    break;
                }
            };
        }
        let state = carry.state.take().ok_or(SimError::NoAnalysis("pop"))?;
        let end = crate::transtate::resolve(p, &state).map_err(crate::tran::state_err)?;
        Ok(Period {
            end: z.at(p, &end),
            state,
            values: States::new(p, &end, s.all).at(p, &end),
            counts: end.counts(p),
            bits: end.bits,
            part: parts.part,
            columns: parts.columns,
            meta: parts.meta,
        })
    }
}

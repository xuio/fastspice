//! A start for Newton's method where the ways from the operating point fail: the last period
//! of a `.tran` with the tones at full level, as lines of the set of the card.
//!
//! A clamp, a rectifier or a switched converter is far from its operating point, and the way there
//! over the level of the tones can have folds. A transient goes past those: after some periods every
//! device is in the state it has in the solution, and only slow parts still move, which Newton's
//! method settles at once. The transient decides nothing else: lines and samples are those of the
//! card, and the result is judged as every other one.
//!
//! Two successive periods are compared. If they differ and every second one is the same, the circuit
//! runs with half the frequency of its sources: `.hb` has no line there, and that is said.

use std::f64::consts::PI;

use fs_ir::output::{RowMeta, RowSink};
use fs_ir::{Analysis, SteadyStop};
use fs_lu::{C64, Scalar};

use super::set::FreqSet;
use super::solve::{ENOUGH, FREE, LINEAR, MAX_DENSE, MOVED, Space, TIGHT, TRUNC, factored, size};
use super::{Entry, Grid, Hb, Spec};
use crate::ac::engine_err;
use crate::engine::{Engine, IterOut};
use crate::plan::{PlanOptions, SaveCol, plan};
use crate::sim::{ExecTier, RunStats, Sim, SimError};

/// Periods of the transients, one after the other: a slow circuit needs the second one.
const PERIODS: [f64; 2] = [48.0, 768.0];
/// The common period: at most so many of the slowest axis, and of the fastest one.
const SLOW: u32 = 64;
const FAST: f64 = 2048.0;
/// Steps of one transient at most, by the largest step it may take.
const STEPS: f64 = 1e6;
/// Largest steps per period of an axis.
const LEAST_STEPS: f64 = 64.0;
/// Two periods are the same within this share of the largest swing; `HALF`: so much better
/// than its neighbour does the period before that one agree.
const SAME: f64 = 1e-2;
const HALF: f64 = 0.1;
/// Neighbours that differ by more than this are no noise of the time steps (2.5 % at an inner node of
/// `bsim4_tran_bc.net`, a plain chain of inverters; 100 % where a circuit alternates).
const CLEAR: f64 = 0.1;

/// An edge is a change by this part of the swing, of a voltage with a swing of at least this part of
/// the largest one.
const EDGE: f64 = 0.5;
/// With such an edge a second try has so many times the samples (a large
/// circuit found no solution on those of its card, nor on twice as many), at most so many of them.
const FINER: usize = 4;
const FINEST: usize = 1 << 14;
const SWINGS: f64 = 1e-2;

/// Holding: the factor of the conductance from one step to the next, and the last one.
const LESS: f64 = 0.1;
const NONE: f64 = 1e-12;
/// The first one: by this factor steeper until there is a solution, up to `MOST`.
const STEEPER: f64 = 30.0;
const MOST: f64 = 1e10;
/// Slopes above are those of an exponential far away.
const STEEPEST: f64 = 1e4;
/// The hold that is led by the residual: steps at most, what the hold is multiplied by beside the
/// ratio of the residuals, and the limits of both together.
const LED: u32 = 200;
const FALLS: f64 = 0.8;
const LEAST_BY: f64 = 0.1;
const MOST_BY: f64 = 3.0;
/// A secant this much steeper than the slopes at both of its ends is a jump.
const JUMP: f64 = 2.0;
/// Within the tolerances: so many steps more for a residual of half the size.
const AFTER: u32 = 30;
/// Small enough also for the current of a very steep device.
const DIGITS: f64 = 1e-9;
/// A point that a full step moves by no more than this part of the largest line is given, with a
/// warning that says by how much.
const NEAR: f64 = 1e-2;
/// The residual in tolerances (root of the sum of squares) at which the equations hold.
const HOLDS: f64 = 0.1;
/// Steps at most.
const HELD: u32 = 60;

/// A conductance from each nonlinear node to where the node was: `g (v - v0)` beside the devices'
/// current. An ideal diode or a clamp has a slope that changes by many decades within a
/// microvolt, and Newton's steps go round between its branches. As steep as the device itself, the
/// conductance leaves slopes within a factor of 2; then it is taken away in steps, each solution
/// the `v0` of the next (proximal point method: Rockafellar, SIAM J. Control Optim. 14, 1976).
#[derive(Clone, Debug, Default)]
pub(super) struct Hold {
    /// Entry on the diagonal, nonlinear unknown, conductance.
    at: Vec<(usize, usize, f64)>,
    /// `[n][sample]`
    v: Vec<Vec<f64>>,
}

impl Hold {
    pub(super) fn put(&self, o: &mut Grid, entries: &[Entry], wave: &[Vec<f64>]) {
        for &(e, n, g) in &self.at {
            o.g[e].iter_mut().for_each(|x| *x += g);
            let was = &self.v[n];
            for ((i, v), v0) in o.i[entries[e].r].iter_mut().zip(&wave[n]).zip(was) {
                *i += g * (v - v0);
            }
        }
    }
}

/// A device whose current jumps between two samples of the voltage: the slope of the jump may lie
/// where no step ever lands (a limit over a microvolt), and both sides look flat. Per nonlinear
/// node and sample the nearest points beyond a jump are kept, and the secant to them stands for
/// the slope while the steps go there (regula falsi: Dennis and Schnabel, Numerical Methods for
/// Unconstrained Optimization and Nonlinear Equations, 2.6). It is in the matrix only: where the
/// equations hold they hold without it.
#[derive(Default)]
struct Jumps {
    /// Entry on the diagonal, nonlinear unknown.
    at: Vec<(usize, usize)>,
    /// `[at][sample]`: the last point, the ones beyond a jump below and above.
    seen: Vec<Vec<[Option<Point>; 3]>>,
}

/// The size of the residual in tolerances, the step, by what it changes the devices' currents, the
/// residual.
type StepAt = (f64, Vec<f64>, Vec<Vec<C64>>, Vec<f64>);

/// Voltage, current and slope.
type Point = (f64, f64, f64);

impl Jumps {
    fn slope(a: Point, b: Point) -> f64 {
        let s = (a.1 - b.1) / (a.0 - b.0);
        // (as steep as one of the ends: no jump)
        if s.is_finite() && s > JUMP * fs_spec::fmax(a.2.abs(), b.2.abs()) {
            s
        } else {
            0.0
        }
    }

    /// Notes the devices `o` at `wave` and puts the secants in.
    fn put(&mut self, o: &mut Grid, entries: &[Entry], wave: &[Vec<f64>]) {
        let samples = wave.first().map_or(0, Vec::len);
        self.seen.resize(self.at.len(), vec![[None; 3]; samples]);
        for (&(e, n), seen) in self.at.iter().zip(&mut self.seen) {
            let i = &o.i[entries[e].r];
            for (((g, v), i), [last, low, high]) in
                (o.g[e].iter_mut().zip(&wave[n]).zip(i)).zip(seen)
            {
                let now = (*v, *i, *g);
                if let Some(l) = *last
                    && l.0 != now.0
                {
                    let came = (Self::slope(l, now) > 0.0).then_some(l);
                    let up = now.0 > l.0;
                    let (behind, ahead) = if up {
                        (&mut *low, &mut *high)
                    } else {
                        (&mut *high, &mut *low)
                    };
                    // what was ahead and has been passed is behind now
                    let passed = ahead.filter(|p| if up { p.0 <= now.0 } else { p.0 >= now.0 });
                    *behind = (passed.filter(|p| Self::slope(*p, now) > 0.0)).or(came);
                    if passed.is_some() {
                        *ahead = None;
                    }
                }
                *last = Some(now);
                for p in [*low, *high].into_iter().flatten() {
                    *g = fs_spec::fmax(*g, Self::slope(p, now));
                }
            }
        }
    }
}

/// The last rows of a transient.
struct Last {
    /// How long a row is kept.
    keep: f64,
    t: Vec<f64>,
    /// `[column][row]`
    v: Vec<Vec<f64>>,
}

impl RowSink for Last {
    fn begin(&mut self, _: &str, columns: &[String]) {
        self.v = vec![Vec::new(); columns.len()];
    }
    fn meta(&mut self, _: &RowMeta) {}
    fn row(&mut self, t: f64, values: &[f64]) {
        if self.t.last().is_some_and(|l| t <= *l) {
            return;
        }
        self.t.push(t);
        for (v, x) in self.v.iter_mut().zip(values) {
            v.push(*x);
        }
        let old = self.t.partition_point(|x| *x < t - self.keep);
        // (one row before the window stays)
        if old > 1024 && 2 * old > self.t.len() {
            self.t.drain(..old - 1);
            self.v.iter_mut().for_each(|v| drop(v.drain(..old - 1)));
        }
    }
    fn end(&mut self) {}
}

impl Last {
    /// `n` values of column `c` over `[from, from + long)`, on straight lines between the rows.
    fn period(&self, c: usize, from: f64, long: f64, n: usize) -> Vec<f64> {
        let v = &self.v[c];
        let mut at = 0;
        (0..n)
            .map(|j| {
                let t = from + long * j as f64 / n as f64;
                while at + 2 < self.t.len() && self.t[at + 1] < t {
                    at += 1;
                }
                let (a, b) = (self.t[at], self.t[at + 1]);
                let s = fs_spec::fmin(fs_spec::fmax((t - a) / (b - a), 0.0), 1.0);
                v[at] + s * (v[at + 1] - v[at])
            })
            .collect()
    }
}

/// The time after which every axis of the set repeats. `None`: there is none that is short enough.
fn common_period(set: &FreqSet) -> Option<f64> {
    let least = set.base.iter().copied().fold(f64::INFINITY, fs_spec::fmin);
    let most = set.base.iter().copied().fold(0.0, fs_spec::fmax);
    (1..=SLOW).map(|n| f64::from(n) / least).find(|t| {
        t.is_finite()
            && t * most <= FAST
            && (set.base.iter()).all(|f| {
                let n = t * f;
                (n - n.round()).abs() <= 1e-9 * n
            })
    })
}

/// Root mean square of the difference of two periods, as a share of the swing of the first.
fn apart(a: &[Vec<f64>], b: &[Vec<f64>], swing: &[f64], big: [f64; 2], amps: &[bool]) -> f64 {
    let mut worst = 0.0;
    for (((a, b), s), amps) in a.iter().zip(b).zip(swing).zip(amps) {
        // (what hardly moves beside the others does not count)
        let of = fs_spec::fmax(*s, 1e-3 * big[usize::from(*amps)]);
        let d: f64 = a.iter().zip(b).map(|(a, b)| (a - b) * (a - b)).sum();
        if of > 0.0 {
            worst = fs_spec::fmax(worst, (d / a.len() as f64).sqrt() / of);
        }
    }
    worst
}

/// A point and the devices' states there.
type Place = (Spec, Vec<Vec<f64>>);

impl<E: Engine> Hb<'_, E> {
    /// Newton's method from the last period of a transient. `Err`: why there is no result.
    pub(super) fn after_transient(
        &mut self,
        stats: &mut RunStats,
    ) -> Result<Result<Spec, String>, SimError> {
        let Some(long) = common_period(&self.sp.set) else {
            return Ok(Err(
                "the tones have no common period that is short enough".into()
            ));
        };
        let mut why = String::new();
        self.sharp = None;
        for periods in PERIODS {
            let (v, twice) = match self.last_period(long, periods)? {
                Ok(r) => r,
                Err(e) => return Ok(Err(e)),
            };
            if twice > CLEAR {
                // (whatever way finds a solution of one period after this)
                stats.notes.push(format!(
                    "WARNING: .hb: a .tran of this circuit repeats only every two periods of its \
                     sources, the result here repeats every one: give .hb the tone {:.10e} and compare",
                    0.5 / long
                ));
            }
            let mut r = self.newton_from(&v, stats)?;
            // (a small circuit has the long ways still to go: [`Hb::find`])
            if let Err(w) = &r
                && self.large()
                && let Some((at, edge, _)) = self.sharp.clone()
                && let Some(finer) = self.more_samples()
            {
                why.clone_from(w);
                let own = std::mem::replace(&mut self.sp, finer);
                self.work.1 = self.work.0 + FREE;
                r = self.newton_from(&v, stats)?;
                if r.is_ok() {
                    stats.notes.push(format!(
                        "NOTICE: .hb: {at} switches in every period within {edge:.2e} s: no solution \
                         on the {} time samples of this card, one on {}",
                        own.set.samples(),
                        self.sp.set.samples()
                    ));
                } else {
                    self.sp = own;
                }
            }
            match r {
                Ok(v) => {
                    self.sharp = None;
                    stats.notes.push(format!(
                        "NOTICE: .hb: no short way from the operating point, started from the \
                         last period of a .tran over {periods} periods of {long:.6e} s"
                    ));
                    return Ok(Ok(v));
                }
                Err(w) => why = w,
            }
            if twice > 0.0 {
                why = format!(
                    "it settles over two periods of its sources, and a line at half their \
                     frequency is not in the set: give .hb the tone {:.10e}",
                    0.5 / long
                );
            }
            // (less can be the time steps: the longer one tells, where it is no more than a run may take)
            if twice > CLEAR || self.large() {
                break;
            }
        }
        Ok(Err(why))
    }

    /// The present lines on [`FINER`] times the samples. `None`: too many.
    fn more_samples(&self) -> Option<Space> {
        let grid: Vec<usize> = self.sp.set.grid.iter().map(|g| FINER * g).collect();
        (grid.iter().product::<usize>() <= FINEST).then(|| self.sp.part(self.sp.set.on_grid(grid)))
    }

    /// Newton's method from `start` on the present set: full steps, led ones, held ones.
    fn newton_from(
        &mut self,
        start: &Spec,
        stats: &mut RunStats,
    ) -> Result<Result<Spec, String>, SimError> {
        let mut v = start.clone();
        // the devices' states are those of the start itself
        self.sp.states = vec![vec![0.0; self.p.n_states]; self.sp.set.samples()];
        self.slopes.clear();
        (self.elim, self.keep) = (None, None);
        self.how.settle = true;
        let ready = self.load(&v, false, false);
        self.how.settle = false;
        if ready.is_err() {
            return Ok(Err("a device has no finite current there".into()));
        }
        let states = self.sp.states.clone();
        let mut r = self.newton(&mut v, 1.0, (TIGHT, MAX_DENSE), stats)?;
        if r.is_err() {
            self.sp.states.clone_from(&states);
            v.clone_from(start);
            r = self.led(&mut v, stats)?;
        }
        if r.is_err() {
            v.clone_from(start);
            self.sp.states = states;
            r = self.held(&mut v, stats)?;
        }
        Ok(r.map(|()| v))
    }

    /// Per nonlinear unknown its entry on the diagonal (none: `usize::MAX`) and how steep the devices
    /// or the network around it are there.
    fn steepness(&mut self, v: &Spec) -> Result<Vec<(usize, f64)>, SimError> {
        // as steep as the steepest device at the node so far
        let mut g = vec![(usize::MAX, 0.0f64); self.nl.len()];
        for (k, (e, x)) in self.entries.iter().zip(&self.slopes).enumerate() {
            let most = fs_spec::fmin(*x, STEEPEST);
            if self.rows[e.r] == self.nl[e.n] && self.is_node(self.nl[e.n]) {
                g[e.n].0 = k;
            }
            g[e.n].1 = fs_spec::fmax(g[e.n].1, most);
        }
        // and at least as the network around it: a sharp limit may lie between all samples
        if let Ok(o) = self.load(v, false, false) {
            let el = self.eliminate(Self::means(&o))?;
            let (nn, nr) = (self.nl.len(), self.rows.len());
            for (n, g) in g.iter_mut().enumerate().filter(|(_, g)| g.0 != usize::MAX) {
                let r = self.entries[g.0].r;
                for l in 0..2.min(self.sp.lines()) {
                    let y = 1.0 / size(el.impedance((l * nn + n) * nr + r));
                    if y.is_finite() {
                        g.1 = fs_spec::fmax(g.1, fs_spec::fmin(y, STEEPEST));
                    }
                }
            }
        }
        Ok(g)
    }

    /// Newton's steps from `v`, every node held where the last step left it, and that the less the
    /// smaller the residual gets (pseudo-transient continuation with switched evolution relaxation:
    /// Kelley and Keyes, SIAM J. Numer. Anal. 35, 1998; Mulder and Van Leer, J. Comput. Phys. 59, 1985).
    fn led(&mut self, v: &mut Spec, stats: &mut RunStats) -> Result<Result<(), String>, SimError> {
        let g = self.steepness(v)?;
        let mut jumps = Jumps {
            at: (g.iter().enumerate())
                .filter(|(_, g)| g.0 != usize::MAX)
                .map(|(n, g)| (g.0, n))
                .collect(),
            ..Jumps::default()
        };
        let mut part = 1.0;
        let mut was = f64::INFINITY;
        // the smallest residual within the tolerances, where, and how many steps ago
        let mut best: (f64, Option<Place>, u32) = (1.0, None, 0);
        (self.elim, self.keep) = (None, None);
        let mut why = format!("{LED} steps, no end");
        for _ in 0..LED {
            if self.work.0 > self.work.1 {
                why = "the work limit is reached".into();
                break;
            }
            stats.iterations += 1;
            self.how.hold = Some(self.holding(&g, part, v));
            // (the devices go all the way to these voltages: the residual of a limited one is small
            // however far it still has to go)
            self.how.settle = true;
            let o = self.load(v, false, false);
            (self.how.hold, self.how.settle) = (None, false);
            let mut o = match o {
                Ok(o) => o,
                Err(e @ (IterOut::Mismatch | IterOut::Unwritten(_) | IterOut::TooLarge(_))) => {
                    return Err(engine_err(e, ".hb"));
                }
                Err(_) => {
                    why = "a device gave a non-finite value".into();
                    break;
                }
            };
            let wave: Vec<Vec<f64>> = v.iter().map(|s| self.sp.time_of(s, false)).collect();
            jumps.put(&mut o, &self.entries, &wave);
            let (now, d, ..) = match self.step_at(v, &o, stats)? {
                Ok(r) => r,
                Err(w) => {
                    why = w;
                    break;
                }
            };
            best.2 += 1;
            if now <= best.0 && o.limited == 0 {
                if now <= 0.5 * best.0 {
                    best.2 = 0;
                }
                (best.0, best.1) = (now, Some((v.clone(), self.sp.states.clone())));
            }
            if best.1.is_some() && (best.2 > AFTER || best.0 <= DIGITS) {
                break;
            }
            let flat = self.flat();
            for (n, s) in v.iter_mut().enumerate() {
                for (l, z) in s.iter_mut().enumerate() {
                    *z = z.sub(flat.get(&d, n, l));
                }
            }
            // a device that is not even there after all these loads: the voltage makes no sense
            let by = if o.limited > 0 {
                MOST_BY
            } else if was.is_finite() {
                fs_spec::fmin(fs_spec::fmax(FALLS * now / was, LEAST_BY), MOST_BY)
            } else {
                FALLS
            };
            part = fs_spec::fmin(part * by, 1.0);
            was = now;
        }
        (self.elim, self.keep) = (None, None);
        let Some((at, states)) = best.1 else {
            return Ok(Err(why));
        };
        v.clone_from(&at);
        self.sp.states.clone_from(&states);
        let r = self.newton(v, 1.0, (TIGHT, MAX_DENSE), stats)?;
        if r.is_ok() {
            return Ok(r);
        }
        // the full steps go round between two branches of a sharp limit, but how far they go from
        // here is how far this is from the solution
        *v = at;
        self.sp.states = states;
        (self.elim, self.keep) = (None, None);
        let o = self.load(v, false, false);
        let Ok(o) = o else {
            return Ok(r);
        };
        let (_, d, dy, f) = match self.step_at(v, &o, stats)? {
            Ok(r) => r,
            Err(w) => return Ok(Err(w)),
        };
        let (far, name) = self.part((v, &d), (&self.currents(&o), &dy), &o);
        if far > NEAR {
            // a limit without any width: a step says nothing there. The residual does: it is the
            // difference between the voltages and those that the network makes of the devices'
            // currents, and a passive device beside the network only makes it smaller
            let none = vec![vec![C64::ZERO; self.sp.lines()]; self.rows.len()];
            let (rest, at) = self.part((v, &f), (&none, &none), &o);
            if best.0 > HOLDS || rest > NEAR {
                return Ok(Err(format!(
                    "within the tolerances, but {name} (or a current there) still moves by {:.2} %",
                    100.0 * far
                )));
            }
            self.near = Some((rest, if at.is_empty() { name } else { at }));
            return Ok(Ok(()));
        }
        self.loose = (far > TRUNC).then_some((far, name));
        Ok(Ok(()))
    }

    /// Newton's step from `v` with the devices `o` there.
    fn step_at(
        &mut self,
        v: &Spec,
        o: &Grid,
        stats: &mut RunStats,
    ) -> Result<Result<StepAt, String>, SimError> {
        let mean = Self::means(o);
        let el = match self.elim.take() {
            Some(el) if self.moved(&el, &mean) <= MOVED => el,
            _ => self.eliminated(mean)?,
        };
        let f = self.residual(&el, v, 1.0, self.currents(o));
        let scale = self.scale(v);
        let size = (f.iter().zip(&scale))
            .map(|(f, s)| (f / s) * (f / s))
            .sum::<f64>()
            .sqrt();
        let mut keep = self.keep.take();
        let had = keep.clone();
        let jac = self.jac(&el, o, None);
        let d = jac.solve(&f, &scale, LINEAR, &mut keep, MAX_DENSE);
        let r = match d {
            Ok(d) if d.iter().all(|x| x.is_finite()) => {
                let dy = jac.change(&d);
                Ok((size, d, dy, f))
            }
            bad => Err(bad.err().unwrap_or("singular Newton matrix".into())),
        };
        stats.solves += 1;
        self.work.0 += factored(had.as_ref(), keep.as_ref());
        (self.keep, self.elim) = (keep, Some(el));
        Ok(r)
    }

    fn holding(&self, g: &[(usize, f64)], part: f64, at: &Spec) -> Hold {
        Hold {
            at: (g.iter().enumerate())
                .filter(|(_, g)| g.0 != usize::MAX && g.1 > 0.0)
                .map(|(n, g)| (g.0, n, part * g.1))
                .collect(),
            v: at.iter().map(|s| self.sp.time_of(s, false)).collect(),
        }
    }

    /// Newton's method from `v` with the nodes held less and less.
    fn held(&mut self, v: &mut Spec, stats: &mut RunStats) -> Result<Result<(), String>, SimError> {
        let g = self.steepness(v)?;
        let mut part = 1.0;
        let mut less = LESS;
        let mut any = false;
        let mut why = String::new();
        let mut good = (v.clone(), self.sp.states.clone());
        for _ in 0..HELD {
            let last = part < NONE;
            self.how.hold = (!last).then(|| self.holding(&g, part, &good.0));
            (self.elim, self.keep) = (None, None);
            let goal = if last { TIGHT } else { 1.0 };
            self.searched = true;
            let r = self.newton(v, 1.0, (goal, MAX_DENSE), stats);
            (self.how.hold, self.searched) = (None, false);
            match r? {
                Ok(()) if last => return Ok(Ok(())),
                Ok(()) => {
                    any = true;
                    good = (v.clone(), self.sp.states.clone());
                    part *= less;
                    less = fs_spec::fmax(less * less.sqrt(), LESS);
                }
                Err(w) => {
                    why = w;
                    v.clone_from(&good.0);
                    self.sp.states.clone_from(&good.1);
                    if !any {
                        // steeper than the devices were at the samples of the start
                        part *= STEEPER;
                        if part > MOST {
                            break;
                        }
                        continue;
                    }
                    // back, and on in smaller steps
                    let was = if last { NONE } else { part };
                    less = less.sqrt();
                    if less > 0.9 {
                        break;
                    }
                    part = was / (less * less) * less;
                }
            }
        }
        Ok(Err(why))
    }

    /// A circuit whose long transient takes more than a run may: its long ways are not tried, a second
    /// try on more samples takes their place. Not with several tones: their common period is long
    /// in a small circuit too.
    pub(super) fn large(&self) -> bool {
        let one = self.sp.set.base.len() == 1;
        common_period(&self.sp.set)
            .filter(|_| one)
            .is_some_and(|long| {
                self.transient_work(PERIODS[1] * long / self.largest_step()) > ENOUGH
            })
    }

    /// The largest time step of a transient for this set.
    fn largest_step(&self) -> f64 {
        let set = &self.sp.set;
        (set.base.iter().zip(&set.reach))
            .map(|(f, r)| 1.0 / (f * fs_spec::fmax(LEAST_STEPS, 4.0 * f64::from(*r))))
            .fold(f64::INFINITY, fs_spec::fmin)
    }

    /// The fastest edge ([`Hb::sharp`]) of a voltage a device reads, in the rows from `from` on: a
    /// quarter of the period of the highest line is the shortest one that the lines can follow.
    fn sharpest(&self, rows: &Last, from: f64) -> Option<(String, f64, f64)> {
        let top = (self.sp.set.lines.iter()).fold(0.0, |m, l| fs_spec::fmax(m, l.f));
        let can = 0.25 / top;
        let at = rows.t.partition_point(|t| *t < from);
        let t = &rows.t[at..];
        let mut found: Vec<(f64, f64, usize)> = Vec::new();
        for (k, e) in self.entries.iter().enumerate() {
            // (the voltage between the node of the current and the one that is read)
            let Some(r) = self.nl.iter().position(|&u| u == self.rows[e.r]) else {
                continue;
            };
            if r == e.n || !self.is_node(self.nl[r]) || !self.is_node(self.nl[e.n]) {
                continue;
            }
            let v: Vec<f64> = (rows.v[r][at..].iter().zip(&rows.v[e.n][at..]))
                .map(|(a, b)| a - b)
                .collect();
            let lo = v.iter().copied().fold(f64::INFINITY, fs_spec::fmin);
            let swing = v.iter().copied().fold(f64::NEG_INFINITY, fs_spec::fmax) - lo;
            let mut edge = f64::INFINITY;
            let mut a = 0;
            for b in 1..v.len() {
                // the latest row from which the voltage has gone so far
                while a < b && t[b] - t[a] > can {
                    a += 1;
                }
                if let Some(k) = (a..b).rev().find(|&k| (v[b] - v[k]).abs() >= EDGE * swing) {
                    edge = fs_spec::fmin(edge, t[b] - t[k]);
                }
            }
            found.push((swing, edge, k));
        }
        let most = found.iter().fold(0.0, |m, f| fs_spec::fmax(m, f.0));
        (found.iter())
            .filter(|f| f.0 > SWINGS * most && f.1 < can)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|&(_, edge, e)| {
                let name = |u: usize| self.p.unknown_names()[u].to_string();
                let e = &self.entries[e];
                let (read, at) = (name(self.nl[e.n]), name(self.rows[e.r]));
                (format!("V({read},{at})"), edge, can)
            })
    }

    /// The nonlinear unknowns over the last period of a transient, as lines, and, if only every
    /// second period is the same, by how much neighbours differ (else 0).
    fn last_period(
        &mut self,
        long: f64,
        periods: f64,
    ) -> Result<Result<(Spec, f64), String>, SimError> {
        let step = self.largest_step();
        let stop = fs_spec::fmin(periods, (STEPS * step / long).floor()) * long;
        if stop < 4.0 * long {
            return Ok(Err("a period needs too many time steps".into()));
        }
        let mut c = (*self.p.circuit).clone();
        // the circuit as `.hb` counts it: no initial conditions, a source without a tone holds its
        // value, the driven port of `.net ... hb` is a cosine
        c.ic.clear();
        for i in c.instances.iter_mut().filter(|i| super::has_ic(i)) {
            i.params.retain(|p| p.key != "ic");
        }
        let ports = c.hb_net().map_or(Vec::new(), |n| n.ports.clone());
        for e in ports.iter().filter_map(|p| p.elem) {
            let s = c.instances[e as usize].source.as_mut();
            if let Some([_, a, _, ph]) = s.and_then(|s| s.wave.as_mut()).map(|w| &mut w.args[..]) {
                *ph = if *a < 0.0 { -90.0 } else { 90.0 };
            }
        }
        for &(k, dc) in &self.still {
            if let Some(s) = &mut c.instances[k as usize].source {
                (s.wave, s.dc) = (None, Some(dc));
            }
        }
        c.analyses = vec![Analysis::Tran {
            tstep: step,
            tstop: stop,
            tstart: 0.0,
            tmax: Some(step),
            uic: false,
            startup: false,
            steady: SteadyStop::Window,
        }];
        let o = PlanOptions {
            spec: self.p.spec(),
            ..PlanOptions::default()
        };
        let mut q = match plan(&c, &o) {
            Ok(q) => q,
            Err(e) => return Ok(Err(format!("no .tran: {}", e.message))),
        };
        let names = self.p.unknown_names();
        if q.unknown_names() != names {
            return Ok(Err("no .tran with the same unknowns".into()));
        }
        // the nonlinear unknowns alone are written
        q.columns = self.nl.iter().map(|&u| names[u].to_string()).collect();
        q.saves = self.nl.iter().map(|&u| SaveCol::Unk(u as _)).collect();
        let mut rows = Last {
            keep: 3.5 * long,
            t: Vec::new(),
            v: Vec::new(),
        };
        let mut sim = Sim::new(&q)?;
        if let Some(stop) = self.e.interrupt() {
            sim.set_interrupt(stop);
        }
        match sim.run_tran(ExecTier::T1, &mut rows) {
            Ok(_) => {}
            Err(e @ SimError::Mismatch(_)) => return Err(e),
            Err(e) => return Ok(Err(format!("the .tran for a start failed: {e}"))),
        }
        let end = rows.t.last().copied().unwrap_or(0.0);
        if end < 3.0 * long || rows.t[0] > end - 3.0 * long {
            return Ok(Err("the .tran for a start was too short".into()));
        }
        self.sharp = self.sharpest(&rows, end - long);
        let set = &self.sp.set;
        let most = set
            .lines
            .iter()
            .map(|l| l.f * long)
            .fold(1.0, fs_spec::fmax);
        let n = ((8.0 * most) as usize)
            .clamp(512, 1 << 18)
            .next_power_of_two();
        let cols = 0..self.nl.len();
        let cycle = |back: f64| -> Vec<Vec<f64>> {
            (cols.clone())
                .map(|c| rows.period(c, end - back * long, long, n))
                .collect()
        };
        let (a, b, d) = (cycle(1.0), cycle(2.0), cycle(3.0));
        let amps: Vec<bool> = self.nl.iter().map(|&u| !self.is_node(u)).collect();
        let swing: Vec<f64> = (a.iter())
            .map(|a| {
                let lo = a.iter().copied().fold(f64::INFINITY, fs_spec::fmin);
                a.iter().copied().fold(f64::NEG_INFINITY, fs_spec::fmax) - lo
            })
            .collect();
        let mut big = [0.0; 2];
        for (s, amps) in swing.iter().zip(&amps) {
            let b = &mut big[usize::from(*amps)];
            *b = fs_spec::fmax(*b, *s);
        }
        let near = apart(&a, &b, &swing, big, &amps);
        let half = near > SAME && apart(&a, &d, &swing, big, &amps) < HALF * near;
        let twice = if half { near } else { 0.0 };

        let turn: Vec<C64> = (0..n)
            .map(|j| {
                let x = 2.0 * PI * j as f64 / n as f64;
                C64::new(fs_libm::cos(x), -fs_libm::sin(x))
            })
            .collect();
        let v = (a.iter().enumerate())
            .map(|(c, a)| {
                // what has not settled is a step at the seam: it goes to a straight line
                let last = rows.period(c, end, long, 1)[0];
                let slope = (last - a[0]) / n as f64;
                (set.lines.iter())
                    .map(|l| {
                        let k = (l.f * long).round() as usize;
                        let mut z = C64::ZERO;
                        for (j, a) in a.iter().enumerate() {
                            let a = a - slope * (j as f64 - 0.5 * n as f64);
                            let t = turn[(k * j) % n];
                            z = C64::new(z.re + a * t.re, z.im + a * t.im);
                        }
                        if k == 0 {
                            return C64::new(z.re / n as f64, 0.0);
                        }
                        let x = l.f * (end - long);
                        let x = 2.0 * PI * (x - x.floor());
                        let by = C64::new(fs_libm::cos(x), -fs_libm::sin(x));
                        let z = super::mul(z, by);
                        C64::new(2.0 * z.re / n as f64, 2.0 * z.im / n as f64)
                    })
                    .collect()
            })
            .collect::<Spec>();
        if v.iter().flatten().any(|z| !size(*z).is_finite()) {
            return Ok(Err("the .tran for a start has no finite values".into()));
        }
        Ok(Ok((v, twice)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_period_of_all_tones() {
        let of = |tones: &[f64]| {
            let order = vec![3; tones.len()];
            common_period(&FreqSet::new(tones, &order, 3, &vec![4; tones.len()]).unwrap())
        };
        let near = |a: Option<f64>, b: f64| a.is_some_and(|a| (a - b).abs() < 1e-9 * b);
        assert!(near(of(&[50.0]), 0.02));
        assert!(near(of(&[1e6, 1.25e6]), 4e-6), "{:?}", of(&[1e6, 1.25e6]));
        // no whole number of periods, and one that would take too long
        assert_eq!(of(&[1.0, std::f64::consts::SQRT_2]), None);
        assert_eq!(of(&[50.0, 1e6]), None);
    }

    #[test]
    fn periods_are_compared_by_their_swing() {
        let a = vec![vec![0.0, 1.0, 0.0, -1.0], vec![5.0, 5.0, 5.0, 5.0]];
        let mut b = a.clone();
        assert_eq!(apart(&a, &b, &[2.0, 0.0], [2.0, 0.0], &[false, false]), 0.0);
        b[0][1] = 1.4;
        let d = apart(&a, &b, &[2.0, 0.0], [2.0, 0.0], &[false, false]);
        assert!((d - 0.1).abs() < 1e-12, "{d}");
    }
}

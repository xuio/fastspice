//! The solver of `.hb`: Newton on the nonlinear unknowns, its linear systems, the start on
//! fewer harmonics, and the check of the result on more of them.
//!
//! With the stamps' mean values `Gm`, `Cm` in `A_k` ([`Hb::eliminate`]) the equation of line `k`
//! is `V - x0 + Z_k [I + jw Q - (Gm + jw Cm) V] = 0`, `Z_k = E_N^T A_k^-1 E_R`. It holds for any
//! `Gm`, `Cm`, so the elimination is kept while they move little. The Jacobian
//! `1 + Z_k T [(g(t) - Gm) + d/dt (c(t) - Cm)] T^-1` needs transforms and `Z_k` only: GMRES, or a
//! dense LU when it is small.
//!
//! GMRES gets one fixed preconditioner of two levels, as in multigrid (Brandt 1977): a solve per
//! time sample with `Z` of the top line, right for the high lines, whose `Z` hardly changes from
//! line to line; then a dense LU over the lowest lines on what is left.

use std::sync::Arc;

use fs_lu::{C64, Scalar};

use super::dense::Lu;
use super::fourier::{Fourier, mul};
use super::krylov::gmres;
use super::set::FreqSet;
use super::{Entry, Grid, Hb, HbStart, Spec, fail};
use crate::ac::engine_err;
use crate::engine::{Engine, IterOut};
use crate::sim::{RunStats, SimError};

/// Equations up to which a set of the ladder is worth its steps when a neighbour's solution is
/// the start.
const SMALL: usize = 2 * DIRECT;
/// Newton iterations per source level.
const MAX_ITER: u32 = 60;
/// The same with the nodes held (cycle.rs): a step that is short enough needs less.
const HELD_ITER: u32 = 20;
/// Source levels tried before giving up, and the smallest change of the level.
const MAX_LEVELS: u32 = 200;
/// After so many full steps without convergence each step is searched ([`Hb::search`]): Newton
/// can go round in circles between the sides of a kink (a hard clamp, an ideal diode).
const FULL_STEPS: u32 = 12;
/// Work of the second attempt, relative to the first one.
const SECOND: f64 = 1.5;
/// Loads of the full set after which a start from a transient is tried, and the most that the way
/// from the operating point gets after that.
const SOON: u64 = 60;
const LONG: u64 = 600;
/// Operations of a dense factorisation that take as long as the devices at one sample.
const SAMPLE: f64 = 1e5;
/// Operations per unknown of the whole circuit: of an elimination per line and right-hand side, and
/// of a step of a transient (measured with some 2000 unknowns).
const PER_SOLVE: f64 = 150.0;
const PER_STEP: f64 = 4500.0;
/// So many samples are no work: the least of both limits. And the most of them, for sets with several
/// tones: some ten seconds.
pub(super) const FREE: u64 = 1 << 19;
pub(super) const ENOUGH: u64 = 1 << 21;
/// The failure that a second attempt can cure.
const NO_SOLUTION: &str = "no solution found";
/// A step so many times the change that the last bits of its start make counts as rounding.
const ROUNDING: f64 = 8.0;
const MIN_LEVEL_STEP: f64 = 1e-4;
/// The Newton update must be this much below `reltol` / `vntol` / `abstol`; on the sets with
/// fewer harmonics, which only give a start, just below them.
pub(super) const TIGHT: f64 = 1e-3;
/// Messages about the size of the set, as shares of a node's largest line: a line of the result
/// moves when the harmonics or the samples double (what is still missing then is about as much
/// again at the worst, for errors that fall as 1/order); a line the set leaves out.
pub(super) const TRUNC: f64 = 5e-4;
/// Above it the order that is compared with is no better one either (a hard switch or edge).
pub(super) const NO_ESTIMATE: f64 = 0.5;
pub(super) const ABSENT: f64 = 1e-2;
/// The tolerances know the sum of all lines only. After them Newton goes on until a step is below
/// this part of the largest line above 0 Hz, unknown by unknown and current by current: a
/// microvolt on a supply of 100 V is a signal too.
const FINE: f64 = 1e-5;
/// It ends on rounding: near the solution a step that is not smaller than the last by this factor,
/// far from it (a law like `x^3` gains a third per step there) so many steps without a smaller one.
const SHRINKS: f64 = 0.25;
const IDLE: u32 = 8;
/// What the unknowns of a circuit are known to, as part of the largest one.
pub(super) const KNOWN: f64 = 1e-13;
/// Up to this many equations: dense LU of the whole Newton matrix.
pub(super) const DIRECT: usize = 240;
/// Equations in the dense part of the preconditioner.
pub(super) const COARSE: usize = 320;
/// The dense LU as the way out when GMRES stalls: up to this many equations (512 MB).
pub(super) const MAX_DENSE: usize = 8000;
/// The same for the check of the result, which may say that it does not know.
pub(super) const CHECK_DENSE: usize = 2000;
/// GMRES: residual, vectors.
pub(super) const LINEAR: f64 = 1e-3;
/// An end on rounding with a step above this part of the tolerances is said.
const ROUNDED: f64 = 1e-2;
/// The same where two steps are compared ([`Hb::rounding`]).
const EXACT: f64 = 1e-8;
/// While the last Newton step was above this many tolerances: this residual.
const ROUGH: (f64, f64) = (100.0, 1e-2);
const MAX_KRYLOV: usize = 120;
/// The same with the dense factorisation of an earlier step.
const MAX_REUSE: usize = 40;
/// The elimination is repeated when the mean stamps change the Jacobian by more than this.
pub(super) const MOVED: f64 = 0.25;
/// Values in `Z` (512 MB), and nonlinear unknowns for the solve per sample.
pub(super) const MAX_Z: usize = 1 << 25;
const MAX_POINT: usize = 24;
/// What a step of the check is solved to where no factorisation carries to more.
const PARTLY: f64 = 0.2;

/// What is left of the check with more harmonics: its set and solution, and [`Space::y`],
/// [`Space::b`] of its lines.
pub(super) struct Wide {
    pub set: FreqSet,
    pub v: Spec,
    pub y: Vec<Vec<(usize, C64)>>,
    pub b: Vec<Vec<(usize, C64)>>,
}

/// A frequency set with everything that belongs to its lines and samples.
pub(super) struct Space {
    pub set: FreqSet,
    pub ft: Fourier,
    /// Angular frequency per line, grid positions of `k` and `-k`.
    pub w: Vec<f64>,
    /// A power of two near the largest `w`: a charge shares a transform with a current only
    /// after scaling with it, else the current's rounding error, times `w`, swamps it.
    unit: f64,
    plus: Vec<usize>,
    minus: Vec<usize>,
    /// Per line `exp(j k delta)`: the samples lie `delta` later than those of the grid. Empty: 0.
    /// The devices know no time, so only the way from the lines to the samples and back has it.
    pub turn: Vec<C64>,
    /// Per line: the stamps of the frequency-dependent groups, the tones' right-hand side.
    pub y: Vec<Vec<(usize, C64)>>,
    pub b: Vec<Vec<(usize, C64)>>,
    /// Per sample: the group states (junction limiting memory).
    pub states: Vec<Vec<f64>>,
}

fn unit(w: &[f64]) -> f64 {
    let top = w.iter().fold(1.0, |m, w| fs_spec::fmax(m, *w));
    let mut unit = 1.0;
    while unit < top {
        unit *= 2.0;
    }
    unit
}

impl Space {
    pub fn new(set: FreqSet) -> Space {
        let zero = vec![0; set.base.len()];
        let n = set.lines.len();
        let w: Vec<f64> = (set.lines.iter())
            .map(|l| 2.0 * std::f64::consts::PI * l.f)
            .collect();
        Space {
            ft: Fourier::new(&set.grid, &set.reach),
            unit: unit(&w),
            w,
            plus: set.lines.iter().map(|l| set.pos(&l.k, &zero, 1)).collect(),
            minus: set.lines.iter().map(|l| set.pos(&zero, &l.k, -1)).collect(),
            turn: Vec::new(),
            y: vec![Vec::new(); n],
            b: vec![Vec::new(); n],
            states: Vec::new(),
            set,
        }
    }

    pub fn lines(&self) -> usize {
        self.w.len()
    }

    /// The same lines at the multiples of another tone; `y` is the caller's.
    pub(super) fn retune(&mut self, set: FreqSet) {
        assert!(set.grid == self.set.grid && set.lines.len() == self.set.lines.len());
        self.w = (set.lines.iter())
            .map(|l| 2.0 * std::f64::consts::PI * l.f)
            .collect();
        self.unit = unit(&self.w);
        self.set = set;
    }

    /// Reals per unknown.
    fn reals(&self) -> usize {
        2 * self.w.len() - 1
    }

    /// Two real waveforms from their lines, as real and imaginary part.
    fn waves(&self, a: &dyn Fn(usize) -> C64, b: Option<&dyn Fn(usize) -> C64>) -> Vec<C64> {
        let mut x = vec![C64::ZERO; self.set.samples()];
        for l in 0..self.w.len() {
            let (mut p, mut q) = (a(l), b.map_or(C64::ZERO, |b| b(l)));
            if let Some(&e) = self.turn.get(l) {
                (p, q) = (mul(p, e), mul(q, e));
            }
            if l == 0 {
                x[0] = C64::new(p.re, q.re);
                continue;
            }
            x[self.plus[l]] = C64::new(0.5 * (p.re - q.im), 0.5 * (p.im + q.re));
            x[self.minus[l]] = C64::new(0.5 * (p.re + q.im), 0.5 * (q.re - p.im));
        }
        self.ft.inverse(&mut x);
        x
    }

    /// The peak phasors of line `l` of two real waveforms, from the transform of `a + j b`.
    fn pair(&self, z: &[C64], l: usize) -> (C64, C64) {
        if l == 0 {
            return (C64::new(z[0].re, 0.0), C64::new(z[0].im, 0.0));
        }
        let (p, m) = (z[self.plus[l]], z[self.minus[l]]);
        let (a, b) = (
            C64::new(p.re + m.re, p.im - m.im),
            C64::new(p.im + m.im, m.re - p.re),
        );
        (self.back(a, l), self.back(b, l))
    }

    /// A line of the samples as the line at the time 0 of the circuit.
    pub fn back(&self, z: C64, l: usize) -> C64 {
        match self.turn.get(l) {
            Some(e) => mul(z, C64::new(e.re, -e.im)),
            None => z,
        }
    }

    /// Move the samples by parts of a sample distance, one per axis.
    pub fn move_samples(&mut self, by: &[f64]) {
        self.turn = (self.set.lines.iter())
            .map(|l| {
                let turns: f64 = (l.k.iter().zip(by).zip(&self.set.grid))
                    .map(|((&k, d), &g)| f64::from(k) * d / g as f64)
                    .sum();
                let a = 2.0 * std::f64::consts::PI * (turns - turns.floor());
                C64::new(fs_libm::cos(a), fs_libm::sin(a))
            })
            .collect();
    }

    /// `I + jw Q` of line `l`, from the transform of `i + j unit q`.
    fn current(&self, z: &[C64], l: usize) -> C64 {
        let ((i, q), w) = (self.pair(z, l), self.w[l] / self.unit);
        C64::new(i.re - w * q.im, i.im + w * q.re)
    }

    /// `I + jw Q` per line from the samples of a current and a charge.
    pub(super) fn currents_of(&self, i: &[f64], q: &[f64]) -> Vec<C64> {
        let mut z: Vec<C64> = (i.iter().zip(q))
            .map(|(&a, &b)| C64::new(a, self.unit * b))
            .collect();
        self.ft.forward_used(&mut z);
        (0..self.lines()).map(|l| self.current(&z, l)).collect()
    }

    /// The lines as waveforms; `shift`: half a sample later on every axis.
    pub fn time_of(&self, v: &[C64], shift: bool) -> Vec<f64> {
        let x = if shift {
            self.waves(&|l| mul(v[l], self.half(l)), None)
        } else {
            self.waves(&|l| v[l], None)
        };
        x.iter().map(|z| z.re).collect()
    }

    /// `exp(j k theta)` of half a sample on every axis.
    fn half(&self, l: usize) -> C64 {
        let a: f64 = (self.set.lines[l].k.iter().zip(&self.set.grid))
            .map(|(&k, &g)| std::f64::consts::PI * f64::from(k) / g as f64)
            .sum();
        C64::new(fs_libm::cos(a), fs_libm::sin(a))
    }

    /// `map[l]`: this line in `other`.
    pub fn map_to(&self, other: &Space) -> Vec<Option<usize>> {
        (self.set.lines.iter())
            .map(|l| other.set.index(&l.k).filter(|at| !at.1).map(|at| at.0))
            .collect()
    }

    /// Per sample: the nearest earlier one on the grid of `from`.
    fn samples_in(&self, from: &Space) -> Vec<usize> {
        (0..self.set.samples())
            .map(|j| {
                let (mut rest, mut at, mut size) = (j, 0, 1);
                for (&n, &o) in self.set.grid.iter().zip(&from.set.grid).rev() {
                    at += (rest % n) * o / n * size;
                    size *= o;
                    rest /= n;
                }
                at
            })
            .collect()
    }

    /// The sample states of `from` at the nearest earlier samples of this grid.
    pub(super) fn take_states(&mut self, from: &Space) {
        self.states = (self.samples_in(from).iter())
            .map(|&at| from.states[at].clone())
            .collect();
    }

    /// Space of `set` with the linear part and the sources of the lines this one has.
    pub(super) fn part(&self, set: FreqSet) -> Space {
        let mut sp = Space::new(set);
        for (l, at) in sp.map_to(self).into_iter().enumerate() {
            if let Some(at) = at {
                sp.y[l].clone_from(&self.y[at]);
                sp.b[l].clone_from(&self.b[at]);
            }
        }
        sp
    }

    /// The same lines on half the samples of every axis that keeps twice the least number.
    fn thin(&self) -> Option<Space> {
        let set = &self.set;
        let grid: Vec<usize> = (set.grid.iter().zip(&set.reach))
            .map(|(&g, &o)| {
                if g / 2 >= 2 * (2 * o as usize + 1) {
                    g / 2
                } else {
                    g
                }
            })
            .collect();
        (grid != set.grid).then(|| Space {
            turn: self.turn.clone(),
            ..Space::new(set.on_grid(grid))
        })
    }
}

/// The eliminated linear part.
pub(super) struct Elim {
    /// `Gm`, `Cm` per entry.
    mean: Vec<(f64, f64)>,
    /// `[line][n][r]`
    z: Vec<C64>,
    /// `[line][n]`: the tones at full level.
    x0: Vec<C64>,
    /// `[n]`: line 0 with the sources at their operating point values.
    rest: Vec<C64>,
}

impl Elim {
    /// One element of `[line][n][r]`.
    pub(super) fn impedance(&self, at: usize) -> C64 {
        self.z[at]
    }
}

pub(super) fn add(a: C64, b: C64) -> C64 {
    C64::new(a.re + b.re, a.im + b.im)
}

pub(super) fn size(z: C64) -> f64 {
    fs_libm::hypot(z.re, z.im)
}

/// `x` as what others are small against: a division by zero (1e200) is no measure of anything.
pub(super) fn measure(x: f64) -> f64 {
    if x < 1e100 { x } else { 0.0 }
}

/// Lines and unknowns of a flat vector: per unknown the mean, then re and im per line.
#[derive(Clone, Copy)]
pub(super) struct Flat(usize);

impl Flat {
    fn at(self, n: usize, l: usize) -> usize {
        n * self.0 + if l == 0 { 0 } else { 2 * l - 1 }
    }
    pub(super) fn get(self, f: &[f64], n: usize, l: usize) -> C64 {
        let i = self.at(n, l);
        C64::new(f[i], if l == 0 { 0.0 } else { f[i + 1] })
    }
    pub(super) fn add(self, f: &mut [f64], n: usize, l: usize, z: C64) {
        let i = self.at(n, l);
        f[i] += z.re;
        if l > 0 {
            f[i + 1] += z.im;
        }
    }
}

/// The Jacobian at one iterate.
pub(super) struct Jac<'a> {
    sp: &'a Space,
    entries: &'a [Entry],
    nn: usize,
    nr: usize,
    el: &'a Elim,
    /// `(g - Gm, c - Cm)` per entry and sample.
    gc: Vec<Vec<C64>>,
}

impl Jac<'_> {
    fn flat(&self) -> Flat {
        Flat(self.sp.reals())
    }

    /// `(g - Gm + d/dt (c - Cm)) d`: phasors `[r][line]`.
    fn currents(&self, d: &[f64]) -> Vec<Vec<C64>> {
        let f = self.flat();
        let mut wave = Vec::with_capacity(self.nn.div_ceil(2));
        for n in (0..self.nn).step_by(2) {
            let a = |l: usize| f.get(d, n, l);
            let b = |l: usize| f.get(d, n + 1, l);
            wave.push(self.sp.waves(&a, (n + 1 < self.nn).then_some(&b)));
        }
        let ns = self.sp.set.samples();
        let unit = self.sp.unit;
        let mut sum = vec![Vec::new(); self.nr];
        for (e, gc) in self.entries.iter().zip(&self.gc) {
            let s: &mut Vec<C64> = &mut sum[e.r];
            s.resize(ns, C64::ZERO);
            let x = &wave[e.n / 2];
            let part = |z: &C64| if e.n % 2 == 0 { z.re } else { z.im };
            for ((s, y), x) in s.iter_mut().zip(gc).zip(x) {
                let x = part(x);
                *s = C64::new(s.re + y.re * x, s.im + y.im * unit * x);
            }
        }
        (sum.into_iter())
            .map(|mut s| {
                if s.is_empty() {
                    return vec![C64::ZERO; self.sp.lines()];
                }
                self.sp.ft.forward_used(&mut s);
                (0..self.sp.lines())
                    .map(|l| self.sp.current(&s, l))
                    .collect()
            })
            .collect()
    }

    /// By how much a change `d` of the unknowns changes the devices' currents: `[r][line]`.
    pub(super) fn change(&self, d: &[f64]) -> Vec<Vec<C64>> {
        let f = self.flat();
        let mut y = self.currents(d);
        for (e, &(g, c)) in self.entries.iter().zip(&self.el.mean) {
            for (l, (y, w)) in y[e.r].iter_mut().zip(&self.sp.w).enumerate() {
                *y = add(*y, mul(C64::new(g, w * c), f.get(d, e.n, l)));
            }
        }
        y
    }

    /// Solve `J d = f` on the wider set of the check, with whatever carries: `all`, a
    /// factorisation over all its lines (kept here if one had to be made); `own`, the one of
    /// the result over the lines `old`; one made over the lowest lines or those; as far as
    /// [`PARTLY`] on a set too large for a factorisation.
    pub(super) fn any(
        &self,
        f: &[f64],
        (scale, tol): (&[f64], f64),
        (all, own): (&mut Option<Coarse>, Option<&Coarse>),
        old: &[usize],
    ) -> Option<Vec<f64>> {
        let go = |c: &Coarse| {
            let r = self.solve(f, scale, tol, &mut Some(c.clone()), 0).ok();
            r.filter(|d| d.iter().all(|x| x.is_finite()))
        };
        if let Some(d) = all.as_ref().and_then(go) {
            return Some(d);
        }
        *all = None;
        if let Some(d) = own.and_then(go) {
            return Some(d);
        }
        // (a result without one: the lowest lines were enough for it)
        let low = |tol: f64| {
            let r = self.solve(f, scale, tol, &mut None, 0).ok();
            r.filter(|d| d.iter().all(|x| x.is_finite()))
        };
        if own.is_none() {
            if let Some(d) = low(tol) {
                return Some(d);
            }
            if self.nn * 2 * old.len() <= CHECK_DENSE
                && let Some(d) = self.coarse(old.to_vec()).ok().as_ref().and_then(go)
            {
                return Some(d);
            }
        }
        if f.len() > CHECK_DENSE {
            // a step to a part of its size still says how far the result is, and the next goes on
            return (tol < PARTLY).then(|| low(PARTLY)).flatten();
        }
        *all = self.coarse((0..self.sp.lines()).collect()).ok();
        let mut d = f.to_vec();
        all.as_ref()?.lu.solve(&mut d);
        d.iter().all(|x| x.is_finite()).then_some(d)
    }

    fn mul(&self, d: &[f64], out: &mut [f64]) {
        let y = self.currents(d);
        out.copy_from_slice(d);
        self.sp
            .push(self.flat(), self.el, (self.nn, self.nr), &y, out);
    }

    /// The Jacobian restricted to some lines, dense by rows.
    fn dense(&self, idx: &[usize]) -> Vec<f64> {
        let (sp, set) = (self.sp, &self.sp.set);
        let m = 2 * idx.len() - 1; // `idx[0]` is DC
        let dim = self.nn * m;
        let spec: Vec<(Vec<C64>, Vec<C64>)> = (self.gc.iter())
            .map(|x| {
                let split = |f: &dyn Fn(&C64) -> f64| {
                    let mut z: Vec<C64> = x.iter().map(|v| C64::new(f(v), 0.0)).collect();
                    sp.ft.forward(&mut z);
                    z
                };
                (split(&|v| v.re), split(&|v| v.im))
            })
            .collect();
        let zero = vec![0; set.base.len()];
        let mut jac = vec![0.0; dim * dim];
        for (i, &l) in idx.iter().enumerate() {
            let w = sp.w[l];
            let k = &set.lines[l].k;
            let at: Vec<(usize, usize)> = (idx.iter())
                .map(|&b| {
                    let b = &set.lines[b].k;
                    (set.pos(k, b, -1), set.pos(k, b, 1))
                })
                .collect();
            // products of moved samples: at `k - b` and `k + b`
            let moved = |z: C64, b: usize, plus: bool| match sp.turn.get(b) {
                Some(&e) => {
                    let e = if plus { C64::new(e.re, -e.im) } else { e };
                    sp.back(mul(z, e), l)
                }
                None => z,
            };
            let own = set.pos(k, &zero, 1);
            for n in 0..self.nn {
                let row0 = Flat(m).at(n, i);
                let (re, im) = jac[row0 * dim..].split_at_mut(dim);
                re[row0] += 1.0;
                if l > 0 {
                    im[row0 + 1] += 1.0;
                }
                for (e, (fg, fc)) in self.entries.iter().zip(&spec) {
                    let z = self.el.z[(l * self.nn + n) * self.nr + e.r];
                    if z.re == 0.0 && z.im == 0.0 {
                        continue;
                    }
                    // the spectrum of g x + d/dt (c x) on this line, per column line
                    let y = |p: usize| C64::new(fg[p].re - w * fc[p].im, fg[p].im + w * fc[p].re);
                    let c0 = e.n * m;
                    let mut put = |col: usize, t: C64| {
                        let t = mul(z, t);
                        re[col] += t.re;
                        if l > 0 {
                            im[col] += t.im;
                        }
                    };
                    let t = sp.back(y(own), l);
                    if l == 0 {
                        put(c0, C64::new(t.re, 0.0));
                    } else {
                        put(c0, C64::new(2.0 * t.re, 2.0 * t.im));
                    }
                    for (b, &(lo, hi)) in at.iter().enumerate().skip(1) {
                        let (s, d) = (moved(y(hi), idx[b], true), moved(y(lo), idx[b], false));
                        if l == 0 {
                            // mean of g cos and of -g sin
                            put(c0 + 2 * b - 1, C64::new(s.re, 0.0));
                            put(c0 + 2 * b, C64::new(s.im, 0.0));
                            continue;
                        }
                        put(c0 + 2 * b - 1, C64::new(d.re + s.re, d.im + s.im));
                        // j (d - s)
                        put(c0 + 2 * b, C64::new(-(d.im - s.im), d.re - s.re));
                    }
                }
            }
        }
        jac
    }

    /// Solve `J d = f` to `tol`. `keep`: a dense factorisation that stays for the next systems
    /// once the two-level preconditioner has failed. `dense`: the largest system that is
    /// factored as a whole. `Err`: neither way works.
    pub(super) fn solve(
        &self,
        f: &[f64],
        scale: &[f64],
        tol: f64,
        keep: &mut Option<Coarse>,
        dense: usize,
    ) -> Result<Vec<f64>, String> {
        let dim = f.len();
        if dim > DIRECT {
            let k = if let Some(c) = keep {
                let all = c.idx.len() == self.sp.lines();
                let (max, point) = if all {
                    (MAX_REUSE, None)
                } else {
                    (MAX_KRYLOV, Point::new(self))
                };
                self.gmres(f, scale, (tol, max), c, point.as_ref())
            } else {
                let c = self.coarse(self.low_lines())?;
                self.gmres(f, scale, (tol, MAX_KRYLOV), &c, Point::new(self).as_ref())
            };
            if let Some(d) = k {
                return Ok(d);
            }
            if dim > dense {
                return Err(format!(
                    "the linear solver stalls, and {dim} equations are too many for the direct one"
                ));
            }
        }
        let c = self.coarse((0..self.sp.lines()).collect())?;
        let mut d = f.to_vec();
        c.lu.solve(&mut d);
        *keep = Some(c);
        Ok(d)
    }

    /// The dense factorisation over some lines (`idx[0]` is DC).
    fn coarse(&self, idx: Vec<usize>) -> Result<Coarse, String> {
        let lu = Lu::new(self.dense(&idx), self.nn * (2 * idx.len() - 1))
            .map_err(|_| "singular Newton matrix")?;
        Ok(Coarse {
            idx,
            lu: Arc::new(lu),
        })
    }

    /// GMRES with the two-level preconditioner: the dense block, then on what is left the solve
    /// per sample (without `point`: the mean stamps alone). `None`: stalls.
    fn gmres(
        &self,
        f: &[f64],
        scale: &[f64],
        (tol, max): (f64, usize),
        low: &Coarse,
        point: Option<&Point>,
    ) -> Option<Vec<f64>> {
        let flat = self.flat();
        let dim = f.len();
        let cm = Flat(2 * low.idx.len() - 1);
        let all = low.idx.len() == self.sp.lines();
        let mut pre = |v: &[f64], z: &mut [f64]| {
            let mut r: Vec<f64> = v.iter().zip(scale).map(|(a, s)| a * s).collect();
            let mut s = vec![0.0; self.nn * cm.0];
            for n in 0..self.nn {
                for (i, &l) in low.idx.iter().enumerate() {
                    cm.add(&mut s, n, i, flat.get(&r, n, l));
                }
            }
            low.lu.solve(&mut s);
            z.fill(0.0);
            for n in 0..self.nn {
                for (i, &l) in low.idx.iter().enumerate() {
                    flat.add(z, n, l, cm.get(&s, n, i));
                }
            }
            if !all {
                let mut t = vec![0.0; dim];
                self.mul(z, &mut t);
                for (r, t) in r.iter_mut().zip(&t) {
                    *r -= t;
                }
                if let Some(p) = point {
                    p.solve(self, &r, &mut t);
                    std::mem::swap(&mut r, &mut t);
                }
                for (z, r) in z.iter_mut().zip(&r) {
                    *z += r;
                }
            }
            for (z, s) in z.iter_mut().zip(scale) {
                *z /= s;
            }
        };
        let mut apply = |z: &[f64], w: &mut [f64]| {
            let x: Vec<f64> = z.iter().zip(scale).map(|(a, s)| a * s).collect();
            self.mul(&x, w);
            for (w, s) in w.iter_mut().zip(scale) {
                *w /= s;
            }
        };
        let b: Vec<f64> = f.iter().zip(scale).map(|(a, s)| a / s).collect();
        let k = gmres(&b, tol, max, &mut pre, &mut apply);
        (k.rel <= tol).then(|| k.x.iter().zip(scale).map(|(a, s)| a * s).collect())
    }

    /// The lines of the dense block: the lowest ones, each tone measured by its order.
    fn low_lines(&self) -> Vec<usize> {
        let set = &self.sp.set;
        let mut by: Vec<(f64, usize)> = (0..self.sp.lines()).map(|l| (set.weight(l), l)).collect();
        by.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        let max = (COARSE / self.nn).div_ceil(2).max(1);
        let mut idx: Vec<usize> = by.iter().take(max).map(|v| v.1).collect();
        idx.sort_unstable();
        idx
    }
}

/// A dense factorisation of the Jacobian over the lines `idx`.
#[derive(Clone, Debug)]
pub(super) struct Coarse {
    pub(super) idx: Vec<usize>,
    lu: Arc<Lu>,
}

impl Coarse {
    /// The same lines at other places of a set.
    pub(super) fn at(self, idx: Vec<usize>) -> Coarse {
        Coarse { idx, ..self }
    }
}

/// The work of a factorisation that `keep` has and `had` had not, in samples.
pub(super) fn factored(had: Option<&Coarse>, keep: Option<&Coarse>) -> u64 {
    let Some(k) = keep.filter(|k| had.is_none_or(|h| !Arc::ptr_eq(&h.lu, &k.lu))) else {
        return 0;
    };
    let n = k.lu.n() as f64;
    (n * n * n / (3.0 * SAMPLE)) as u64
}

/// `1 + Re(Z) (g - Gm) + Re(jw Z) (c - Cm)` per sample, `Z` of the top line.
struct Point {
    /// The inverses, `[sample][n][n]`.
    inv: Vec<f64>,
}

impl Point {
    fn new(j: &Jac) -> Option<Point> {
        if j.nn > MAX_POINT {
            return None;
        }
        let top = (0..j.sp.lines()).max_by(|&a, &b| j.sp.w[a].total_cmp(&j.sp.w[b]))?;
        let w = j.sp.w[top];
        let nn = j.nn;
        let mut inv = vec![0.0; j.sp.set.samples() * nn * nn];
        for (s, inv) in inv.chunks_exact_mut(nn * nn).enumerate() {
            let mut m = vec![0.0; nn * nn];
            for n in 0..nn {
                m[n * nn + n] = 1.0;
                for (e, gc) in j.entries.iter().zip(&j.gc) {
                    let z = j.el.z[(top * nn + n) * j.nr + e.r];
                    m[n * nn + e.n] += z.re * gc[s].re - w * z.im * gc[s].im;
                }
            }
            // a sample without a solution keeps the mean stamps
            let lu = Lu::new(m, nn).ok();
            for n in 0..nn {
                let mut x = vec![0.0; nn];
                x[n] = 1.0;
                if let Some(lu) = &lu {
                    lu.solve(&mut x);
                }
                for (r, x) in x.iter().enumerate() {
                    inv[r * nn + n] = *x;
                }
            }
        }
        Some(Point { inv })
    }

    fn solve(&self, j: &Jac, r: &[f64], d: &mut [f64]) {
        let f = j.flat();
        let nn = j.nn;
        let mut wave: Vec<Vec<C64>> = (0..nn)
            .step_by(2)
            .map(|n| {
                let a = |l: usize| f.get(r, n, l);
                let b = |l: usize| f.get(r, n + 1, l);
                j.sp.waves(&a, (n + 1 < nn).then_some(&b))
            })
            .collect();
        let mut x = vec![0.0; nn + 1];
        let mut y = vec![0.0; nn + 1];
        for (s, inv) in self.inv.chunks_exact(nn * nn).enumerate() {
            for (n, w) in wave.iter().enumerate() {
                (x[2 * n], x[2 * n + 1]) = (w[s].re, w[s].im);
            }
            for (y, row) in y.iter_mut().zip(inv.chunks_exact(nn)) {
                *y = row.iter().zip(&x).fold(0.0, |s, (a, x)| s + a * x);
            }
            for (n, w) in wave.iter_mut().enumerate() {
                w[s] = C64::new(y[2 * n], y[2 * n + 1]);
            }
        }
        d.fill(0.0);
        for (i, w) in wave.iter_mut().enumerate() {
            j.sp.ft.forward_used(w);
            for l in 0..j.sp.lines() {
                let (a, b) = j.sp.pair(w, l);
                f.add(d, 2 * i, l, a);
                if 2 * i + 1 < nn {
                    f.add(d, 2 * i + 1, l, b);
                }
            }
        }
    }
}

impl Space {
    /// `out[n][l] += Z_l y_l`.
    fn push(&self, f: Flat, el: &Elim, (nn, nr): (usize, usize), y: &[Vec<C64>], out: &mut [f64]) {
        let mut at = vec![C64::ZERO; nr];
        for l in 0..self.lines() {
            for (at, y) in at.iter_mut().zip(y) {
                *at = y[l];
            }
            for n in 0..nn {
                let z = &el.z[(l * nn + n) * nr..][..nr];
                let s = (z.iter().zip(&at)).fold(C64::ZERO, |s, (z, y)| add(s, mul(*z, *y)));
                f.add(out, n, l, s);
            }
        }
    }
}

/// A start at which a matrix is singular leads nowhere, like one without a solution.
pub(super) fn lost(
    r: Result<Result<(), String>, SimError>,
) -> Result<Result<(), String>, SimError> {
    match r {
        Err(SimError::OpFailed { reason }) => Ok(Err(reason)),
        r => r,
    }
}

impl<E: Engine> Hb<'_, E> {
    pub(super) fn flat(&self) -> Flat {
        Flat(self.sp.reals())
    }

    /// The work of an elimination over `lines`, in samples.
    fn elimination(&self, lines: usize) -> u64 {
        ((lines * (self.rows.len() + 1) * self.p.n) as f64 * PER_SOLVE / SAMPLE) as u64
    }

    /// The work of so many steps of a transient, in samples.
    pub(super) fn transient_work(&self, n: f64) -> u64 {
        (n * self.p.n as f64 * PER_STEP / SAMPLE) as u64
    }

    /// [`Hb::eliminate`] on the way to a solution: counted as work.
    pub(super) fn eliminated(&mut self, mean: Vec<(f64, f64)>) -> Result<Elim, SimError> {
        self.work.0 += self.elimination(self.sp.lines());
        self.eliminate(mean)
    }

    pub(super) fn eliminate(&mut self, mean: Vec<(f64, f64)>) -> Result<Elim, SimError> {
        let (nl, nn, nr) = (self.sp.lines(), self.nl.len(), self.rows.len());
        if nl * nn * nr > MAX_Z {
            return Err(fail(format!(
                "{nn} nonlinear unknowns with {nl} frequencies are too many; lower order= or maxorder="
            )));
        }
        let mut el = Elim {
            z: vec![C64::ZERO; nl * nn * nr],
            x0: vec![C64::ZERO; nl * nn],
            rest: vec![C64::ZERO; nn],
            mean,
        };
        let mut rhs = vec![vec![C64::ZERO; self.p.n]; nr + 1];
        for (r, &u) in self.rows.iter().enumerate() {
            rhs[r + 1][u - 1].re = 1.0;
        }
        for l in 0..nl {
            let a = self.matrix(l, &el.mean);
            rhs[0] = self.excitation(l, 1.0);
            let xs = self.solve_line(l, &a, &rhs)?;
            for (n, &u) in self.nl.iter().enumerate() {
                el.x0[l * nn + n] = xs[0][u - 1];
                for r in 0..nr {
                    el.z[(l * nn + n) * nr + r] = xs[r + 1][u - 1];
                }
            }
            if l == 0 {
                let at = if self.sp.b[0].is_empty() {
                    xs
                } else {
                    let b = self.excitation(0, 0.0);
                    self.solve(0.0, &a, &[b])?
                };
                for (r, &u) in el.rest.iter_mut().zip(&self.nl) {
                    *r = at[0][u - 1];
                }
            }
        }
        Ok(el)
    }

    /// How far new mean stamps move the Jacobian of an elimination.
    pub(super) fn moved(&self, el: &Elim, mean: &[(f64, f64)]) -> f64 {
        let (nn, nr) = (self.nl.len(), self.rows.len());
        let mut big = 0.0;
        for (l, &w) in self.sp.w.iter().enumerate() {
            for n in 0..nn {
                let z = &el.z[(l * nn + n) * nr..][..nr];
                let mut s = 0.0;
                for ((e, a), b) in self.entries.iter().zip(mean).zip(&el.mean) {
                    let y = (a.0 - b.0).abs() + w * (a.1 - b.1).abs();
                    s += y * (z[e.r].re.abs() + z[e.r].im.abs());
                }
                big = fs_spec::fmax(big, s);
            }
        }
        big
    }

    /// The residual at `v` from the devices' currents and charges `[r][line]`.
    pub(super) fn residual(
        &self,
        el: &Elim,
        v: &Spec,
        level: f64,
        mut y: Vec<Vec<C64>>,
    ) -> Vec<f64> {
        let (nn, nr) = (self.nl.len(), self.rows.len());
        let flat = self.flat();
        for (e, &(g, c)) in self.entries.iter().zip(&el.mean) {
            for ((y, v), w) in y[e.r].iter_mut().zip(&v[e.n]).zip(&self.sp.w) {
                *y = y.sub(mul(C64::new(g, w * c), *v));
            }
        }
        let mut f = vec![0.0; nn * flat.0];
        for (n, v) in v.iter().enumerate() {
            for (l, &v) in v.iter().enumerate() {
                let x = el.x0[l * nn + n];
                let x = if l == 0 {
                    let r = el.rest[n];
                    C64::new(r.re + level * (x.re - r.re), 0.0)
                } else {
                    C64::new(level * x.re, level * x.im)
                };
                flat.add(&mut f, n, l, v.sub(x));
            }
        }
        self.sp.push(flat, el, (nn, nr), &y, &mut f);
        f
    }

    /// `I + jw Q` per row and line.
    pub(super) fn currents(&self, o: &Grid) -> Vec<Vec<C64>> {
        (o.i.iter().zip(&o.q))
            .map(|(i, q)| self.sp.currents_of(i, q))
            .collect()
    }

    /// `thin`: with the products on its samples; the residual keeps all, so Newton ends at the
    /// same place.
    pub(super) fn jac<'j>(&'j self, el: &'j Elim, o: &Grid, thin: Option<&'j Space>) -> Jac<'j> {
        let sp = thin.unwrap_or(&self.sp);
        let at = sp.samples_in(&self.sp);
        let gc = (o.g.iter().zip(&o.c).zip(&el.mean))
            .map(|((g, c), m)| {
                at.iter()
                    .map(|&s| C64::new(g[s] - m.0, c[s] - m.1))
                    .collect()
            })
            .collect();
        Jac {
            sp,
            entries: &self.entries,
            nn: self.nl.len(),
            nr: self.rows.len(),
            el,
            gc,
        }
    }

    /// Absolute tolerance of a nonlinear unknown.
    pub(super) fn tol(&self, n: usize, peak: f64) -> f64 {
        self.tol_of(self.nl[n], peak)
    }

    /// ... of any unknown.
    pub(super) fn tol_of(&self, u: usize, peak: f64) -> f64 {
        let r = &self.p.run;
        let abs = match self.p.unk_kind[u] {
            fs_ir::UnknownKind::Node | fs_ir::UnknownKind::Internal => r.vntol,
            _ => r.abstol,
        };
        r.reltol * peak + abs
    }

    /// Per real equation: the tolerance of its unknown.
    pub(super) fn scale(&self, v: &Spec) -> Vec<f64> {
        let m = self.sp.reals();
        (v.iter().enumerate())
            .flat_map(|(n, s)| {
                let peak: f64 = s.iter().map(|z| z.re.abs() + z.im.abs()).sum();
                std::iter::repeat_n(self.tol(n, peak), m)
            })
            .collect()
    }

    pub(super) fn means(o: &Grid) -> Vec<(f64, f64)> {
        let m = |x: &[f64]| x.iter().sum::<f64>() / x.len() as f64;
        o.g.iter().zip(&o.c).map(|(g, c)| (m(g), m(c))).collect()
    }

    /// One Newton solve at a source level from `v`, down to `goal` times the tolerances.
    /// `Ok(Err(why))`: did not converge.
    pub(super) fn newton(
        &mut self,
        v: &mut Spec,
        level: f64,
        (goal, dense): (f64, usize),
        stats: &mut RunStats,
    ) -> Result<Result<(), String>, SimError> {
        let mut worst = String::new();
        let mut last = f64::INFINITY;
        let mut thin = self.sp.thin();
        (self.rough, self.loose) = (None, None);
        // steps after the tolerances were met: how many, the part the last one moved, the smallest
        // one and how many ago
        let mut more = 0;
        let (mut moved, mut best) = (f64::INFINITY, (f64::INFINITY, 0));
        // from where the smallest one went, or the first one within the tolerances: a run that ends
        // without an end of the steps goes back there
        let mut from_best: Option<(Spec, Vec<Vec<f64>>)> = None;
        let most = if self.how.hold.is_some() {
            HELD_ITER
        } else {
            MAX_ITER
        };
        for it in 0..most {
            if self.work.0 > self.work.1 {
                return Ok(Err("the work limit is reached".into()));
            }
            stats.iterations += 1;
            let o = match self.load(v, false, false) {
                Ok(o) => o,
                Err(e @ (IterOut::Mismatch | IterOut::Unwritten(_) | IterOut::TooLarge(_))) => {
                    return Err(engine_err(e, ".hb"));
                }
                Err(_) if more > 0 => return Ok(self.back(v, from_best)),
                Err(_) => return Ok(Err("a device gave a non-finite value".into())),
            };
            let before = (goal < 1.0).then(|| (v.clone(), self.sp.states.clone()));
            let mean = Self::means(&o);
            let from =
                (self.searched && more == 0 && it >= FULL_STEPS.min(most / 3)).then(|| v.clone());
            let el = match self.elim.take() {
                Some(el) if self.moved(&el, &mean) <= MOVED => el,
                _ => self.eliminated(mean)?,
            };
            let y = self.currents(&o);
            let f = self.residual(&el, v, level, y.clone());
            let mut keep = self.keep.take();
            let had = keep.clone();
            let scale = if more > 0 {
                self.scale_of_lines(v)
            } else {
                self.scale(v)
            };
            let d = self.jac(&el, &o, thin.as_ref()).solve(
                &f,
                &scale,
                if last > ROUGH.0 { ROUGH.1 } else { LINEAR },
                &mut keep,
                dense,
            );
            stats.solves += 1;
            self.work.0 += factored(had.as_ref(), keep.as_ref());
            let d = match d {
                Ok(d) if d.iter().all(|x| x.is_finite()) => d,
                // (the tolerances were met: what is left stands in `loose`)
                _ if more > 0 => {
                    (self.keep, self.elim) = (keep, Some(el));
                    return Ok(self.back(v, from_best));
                }
                bad => {
                    (self.keep, self.elim) = (keep, Some(el));
                    return Ok(Err(bad.err().unwrap_or("singular Newton matrix".into())));
                }
            };
            // a step that no longer shrinks, all of it within the plain tolerances
            let (d, floor) = if more == 0 && o.limited == 0 && self.stalled(v, &d, goal, last) {
                self.rounding((&el, &o), v, level, &f, goal, dense)
                    .unwrap_or((d, false))
            } else {
                (d, false)
            };
            // the test below is that of the full step, whatever part of it is taken
            let part = match &from {
                Some(_) => self.search(&el, v, level, &f, &d),
                None => 1.0,
            };
            (self.keep, self.elim) = (keep, Some(el));
            let flat = self.flat();
            let mut ok = o.limited == 0;
            worst = if ok {
                String::new()
            } else {
                format!("{} device samples still limited", o.limited)
            };
            let mut far = 0.0f64;
            for (n, spec) in v.iter_mut().enumerate() {
                let mut step = 0.0;
                let mut peak = 0.0;
                for (l, z) in spec.iter_mut().enumerate() {
                    let d = flat.get(&d, n, l);
                    *z = z.sub(d);
                    step += d.re.abs() + d.im.abs();
                    peak += z.re.abs() + z.im.abs();
                }
                let r = step / (goal * self.tol(n, peak));
                if r > 1.0 {
                    ok = false;
                }
                if r > far {
                    far = r;
                    if r > 1.0 {
                        worst = format!(
                            "{} still moves by {step:.3e}",
                            self.p.unknown_names()[self.nl[n]]
                        );
                    }
                }
            }
            // products on half the samples only while they serve: a step must gain a decade
            if last.is_finite() && far > 0.1 * last {
                thin = None;
            }
            last = far;
            if floor {
                self.rough = (!ok && far * goal > ROUNDED).then_some(worst);
                return Ok(Ok(()));
            }
            if ok || more > 0 {
                let el = self.elim.as_ref().filter(|_| goal < 1.0);
                let Some(el) = el else {
                    return Ok(Ok(()));
                };
                more += 1;
                if o.limited > 0 {
                    continue;
                }
                if more == 1 {
                    from_best.clone_from(&before);
                }
                let dy = self.jac(el, &o, None).change(&d);
                let (now, name) = self.part((v, &d), (&y, &dy), &o);
                best = if now < 0.9 * best.0 {
                    (now, 0)
                } else {
                    (best.0, best.1 + 1)
                };
                let ends = now <= TRUNC && now > SHRINKS * moved || best.1 >= IDLE;
                if best.1 == 0 {
                    from_best = before;
                    self.loose = (now > TRUNC).then_some((now, name));
                }
                if now <= FINE || ends {
                    // steps that go round between two branches: the point where they are smallest
                    if best.1 >= IDLE {
                        return Ok(self.back(v, from_best));
                    }
                    return Ok(Ok(()));
                }
                moved = now;
                continue;
            }
            if let Some(from) = from.filter(|_| part < 1.0) {
                for (v, a) in v.iter_mut().zip(&from) {
                    for (v, a) in v.iter_mut().zip(a) {
                        *v = C64::new(a.re + part * (v.re - a.re), a.im + part * (v.im - a.im));
                    }
                }
            }
        }
        if more > 0 {
            return Ok(self.back(v, from_best));
        }
        Ok(Err(format!("{most} iterations; {worst}")))
    }

    /// Ends a run within the tolerances at the point `to`, if there is one.
    fn back(&mut self, v: &mut Spec, to: Option<(Spec, Vec<Vec<f64>>)>) -> Result<(), String> {
        if let Some((at, states)) = to {
            (*v, self.sp.states) = (at, states);
        }
        Ok(())
    }

    /// Per real equation: the largest line above 0 Hz of its unknown, and a little of its tolerance.
    pub(super) fn scale_of_lines(&self, v: &Spec) -> Vec<f64> {
        let m = self.sp.reals();
        (v.iter().zip(self.scale(v).chunks(m)))
            .flat_map(|(v, s)| {
                let top = v[1..].iter().fold(0.0, |m, z| fs_spec::fmax(m, size(*z)));
                std::iter::repeat_n(self.p.run.reltol * top + 1e-6 * s[0], m)
            })
            .collect()
    }

    /// The largest of the unknowns of each kind, voltages and currents: what one is rounded against.
    pub(super) fn largest(&self, v: &Spec) -> [f64; 2] {
        let mut big = [0.0; 2];
        for (u, x) in self.x_op.iter().enumerate().skip(1) {
            let b = &mut big[usize::from(!self.is_node(u))];
            *b = fs_spec::fmax(*b, measure(x.abs()));
        }
        for (v, &u) in v.iter().zip(&self.nl) {
            let b = &mut big[usize::from(!self.is_node(u))];
            *b = fs_spec::fmax(*b, measure(v.iter().map(|z| size(*z)).sum()));
        }
        big
    }

    pub(super) fn is_node(&self, u: usize) -> bool {
        matches!(
            self.p.unk_kind[u],
            fs_ir::UnknownKind::Node | fs_ir::UnknownKind::Internal
        )
    }

    /// A voltage and a current below which nothing is a signal: far below what `vntol` and `abstol`
    /// ask for, which are no measure of a small signal, but above the noise of a node without any.
    pub(super) fn least(&self) -> [f64; 2] {
        [1e-6 * self.p.run.vntol, 1e-3 * self.p.run.abstol]
    }

    /// The largest part of a line that the step `d` from `v` and the change `dy` of the devices'
    /// currents `y` make: against the largest line above 0 Hz of the same unknown or current,
    /// the mean also against itself. What is rounding does not count.
    pub(super) fn part(
        &self,
        (v, d): (&Spec, &[f64]),
        (y, dy): (&[Vec<C64>], &[Vec<C64>]),
        o: &Grid,
    ) -> (f64, String) {
        let flat = self.flat();
        let big = self.largest(v);
        let mut worst = (0.0f64, usize::MAX);
        let mut see = |a: &[C64], d: &dyn Fn(usize) -> C64, floor: &dyn Fn(usize) -> f64, u| {
            let top = a[1..].iter().fold(0.0, |m, z| fs_spec::fmax(m, size(*z)));
            for (l, a) in a.iter().enumerate() {
                let d = size(d(l));
                let of = if l == 0 {
                    fs_spec::fmax(top, size(*a))
                } else {
                    top
                };
                let floor = floor(l);
                if !(d.is_finite() && floor.is_finite()) {
                    // (a division by zero: nothing is known, so nothing has settled)
                    worst = (f64::INFINITY, u);
                } else if d > floor && d > worst.0 * of {
                    worst = (d / of, u);
                }
            }
        };
        let least = self.least();
        for (n, (v, &u)) in v.iter().zip(&self.nl).enumerate() {
            let kind = usize::from(!self.is_node(u));
            let floor = KNOWN * big[kind] + least[kind];
            see(v, &|l| flat.get(d, n, l), &|_| floor, u);
        }
        // the terms `g v` and `w c v` a current is made of, and the same with the largest voltage of
        // the circuit: a current below that is what the rounding of the voltages leaves
        let most = |x: &[f64]| x.iter().fold(0.0, |m, v| fs_spec::fmax(m, v.abs()));
        let mut terms = vec![[0.0; 4]; self.rows.len()];
        for (e, (g, c)) in self.entries.iter().zip(o.g.iter().zip(&o.c)) {
            let own: f64 = v[e.n].iter().map(|z| size(*z)).sum();
            let any = big[usize::from(!self.is_node(self.nl[e.n]))];
            let (g, c) = (most(g), most(c));
            for (t, x) in terms[e.r]
                .iter_mut()
                .zip([g * own, c * own, g * any, c * any])
            {
                *t += x;
            }
        }
        for (r, &u) in self.rows.iter().enumerate() {
            let [g, c, g_any, c_any] = terms[r];
            // (the equation of a node adds currents, that of a branch voltages)
            let least = least[usize::from(self.is_node(u))];
            let none =
                |(l, z): (usize, &C64)| size(*z) <= KNOWN * (g_any + self.sp.w[l] * c_any) + least;
            if y[r].iter().enumerate().all(none) {
                continue;
            }
            let floor = |l: usize| KNOWN * (g + self.sp.w[l] * c) + least;
            see(&y[r], &|l| dy[r][l], &floor, u);
        }
        let name = match worst.1 {
            usize::MAX => String::new(),
            u => self.p.unknown_names()[u].to_string(),
        };
        (worst.0, name)
    }

    /// Size of the step `d` in unknown `n` over all lines.
    fn step_of(&self, d: &[f64], n: usize) -> f64 {
        let flat = self.flat();
        (0..self.sp.set.lines.len())
            .map(|l| flat.get(d, n, l))
            .map(|d| d.re.abs() + d.im.abs())
            .sum()
    }

    /// No unknown moves by more than its tolerance (`reltol`, `vntol`, `abstol`), and the step is not
    /// much smaller than the one before, `last` times `goal` tolerances.
    fn stalled(&self, v: &Spec, d: &[f64], goal: f64, last: f64) -> bool {
        let far = (v.iter().enumerate()).fold(0.0, |m, (n, s)| {
            let peak: f64 = s.iter().map(|z| z.re.abs() + z.im.abs()).sum();
            fs_spec::fmax(m, self.step_of(d, n) / self.tol(n, peak))
        });
        far > goal && far <= 1.0 && far > 0.25 * last * goal
    }

    /// The step from `v` (its residual is `f`) solved more precisely, and whether it is what the last
    /// bits of the numbers make: a device current can be a small difference of large terms. Those
    /// terms are not known here, so their rounding is measured: a second step from `v` with its
    /// last bits changed. What is left of a step that still goes somewhere is the same from both.
    fn rounding(
        &mut self,
        (el, o): (&Elim, &Grid),
        v: &Spec,
        level: f64,
        f: &[f64],
        goal: f64,
        dense: usize,
    ) -> Option<(Vec<f64>, bool)> {
        let mut bits = 0x9e37_79b9_7f4a_7c15u64;
        let mut turn = |x: f64| {
            bits = bits.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(1);
            x * (1.0 + ((bits >> 62) as f64 - 1.5) * f64::EPSILON)
        };
        let near: Spec = (v.iter())
            .map(|s| s.iter().map(|z| C64::new(turn(z.re), turn(z.im))).collect())
            .collect();
        let states = self.sp.states.clone();
        let there = self.load(&near, false, false);
        self.sp.states = states;
        let there = self.currents(&there.ok()?);
        let g = self.residual(el, &near, level, there);
        let scale = self.scale(v);
        let j = self.jac(el, o, None);
        let mut keep = None;
        let d = j.solve(f, &scale, EXACT, &mut keep, dense).ok()?;
        let other = j.solve(&g, &scale, EXACT, &mut keep, dense).ok()?;
        if !d.iter().chain(&other).all(|x| x.is_finite()) {
            return None;
        }
        let noise: Vec<f64> = d.iter().zip(&other).map(|(a, b)| a - b).collect();
        let floor = v.iter().enumerate().all(|(n, s)| {
            let peak: f64 = s.iter().map(|z| z.re.abs() + z.im.abs()).sum();
            let step = self.step_of(&d, n);
            step <= goal * self.tol(n, peak) || step <= ROUNDING * self.step_of(&noise, n)
        });
        Some((d, floor))
    }

    /// The part of the step `d` from `v` (1, 1/2, ... 1/32) that makes the residual smaller,
    /// in tolerances; the best one if none does (simple backtracking: Dennis and Schnabel,
    /// Numerical Methods for Unconstrained Optimization and Nonlinear Equations, 6.3).
    fn search(&mut self, el: &Elim, v: &Spec, level: f64, f: &[f64], d: &[f64]) -> f64 {
        let scale = self.scale(v);
        let norm = |f: &[f64]| -> f64 {
            (f.iter().zip(&scale))
                .map(|(f, s)| (f / s) * (f / s))
                .sum::<f64>()
                .sqrt()
        };
        let here = norm(f);
        let states = self.sp.states.clone();
        let flat = self.flat();
        let mut best = (f64::INFINITY, 1.0);
        let mut part = 1.0;
        for _ in 0..6 {
            let mut to = v.clone();
            for (n, s) in to.iter_mut().enumerate() {
                for (l, z) in s.iter_mut().enumerate() {
                    let d = flat.get(d, n, l);
                    *z = C64::new(z.re - part * d.re, z.im - part * d.im);
                }
            }
            let there = self.load(&to, false, false).map_or(f64::INFINITY, |o| {
                norm(&self.residual(el, &to, level, self.currents(&o)))
            });
            self.sp.states.clone_from(&states);
            if there < best.0 {
                best = (there, part);
            }
            if there <= (1.0 - 1e-4 * part) * here {
                break;
            }
            part *= 0.5;
        }
        best.1
    }

    /// Source stepping of the tones from the operating point (DC stays).
    fn step_up(&mut self, goal: f64, stats: &mut RunStats) -> Result<Spec, SimError> {
        let nl = self.sp.lines();
        let start: Spec = (self.nl.iter())
            .map(|&u| {
                let mut s = vec![C64::ZERO; nl];
                s[0].re = self.x_op[u];
                s
            })
            .collect();
        self.sp.states = vec![vec![0.0; self.p.n_states]; self.sp.set.samples()];
        let states = self.sp.states.clone();
        let mut v = start.clone();
        let mut why = match self.newton(&mut v, 1.0, (goal, MAX_DENSE), stats)? {
            Ok(()) => return Ok(v),
            Err(w) => w,
        };
        let (mut done, mut good, mut kept) = (0.0f64, start, states);
        let mut step = 0.1f64;
        // level 0 first: the DC state in the presence of the harmonics' matrices
        let mut next = 0.0f64;
        for _ in 0..MAX_LEVELS {
            v.clone_from(&good);
            self.sp.states.clone_from(&kept);
            match self.newton(&mut v, next, (goal, MAX_DENSE), stats)? {
                Ok(()) => {
                    if next >= 1.0 {
                        return Ok(v);
                    }
                    if next > 0.0 {
                        step *= 2.0;
                    }
                    done = next;
                    good.clone_from(&v);
                    kept.clone_from(&self.sp.states);
                }
                Err(w) => {
                    why = w;
                    if next == 0.0 {
                        break;
                    }
                    step /= 4.0;
                    if step < MIN_LEVEL_STEP {
                        break;
                    }
                }
            }
            next = fs_spec::fmin(1.0, done + step);
        }
        Err(fail(format!(
            "{NO_SOLUTION}: with the tones at {next:.4} of their level: {why}"
        )))
    }

    /// The solution on the set of the card: first with fewer harmonics, each solution the start
    /// of the next set. A set that does not converge from there starts from the operating point.
    /// `near`: a neighbour's solution and its factorisations, tried first.
    pub(super) fn find(
        &mut self,
        near: Option<HbStart>,
        stats: &mut RunStats,
    ) -> Result<Spec, SimError> {
        let sets = self.ladder();
        if let Some(n) = near.filter(|n| n.fits(self))
            && let Some(v) = self.go_on(n, &sets, stats)?
        {
            return Ok(v);
        }
        // the way over the sets is short or leads nowhere: after some work the transient comes first
        let loads = self.sp.set.samples() as u64;
        let mut before = self.work.0;
        self.work.1 = before + SOON * (loads + self.elimination(self.sp.lines()));
        let r = self.climb(&sets, stats);
        let gave_up = self.work.0 > self.work.1;
        self.work.1 = u64::MAX;
        let mut first = match r {
            Err(SimError::OpFailed { reason }) if reason.contains(NO_SOLUTION) => reason,
            r => return r,
        };
        let long = (LONG * loads).clamp(FREE, ENOUGH.max(SOON * loads));
        self.work.1 = self.work.0 + long;
        let r = self.after_transient(stats);
        self.work.1 = u64::MAX;
        // (a point at a limit without width that no step ends at is only taken if no way has an end)
        let (why, last) = match (r?, self.near.take()) {
            (Ok(v), None) => return Ok(v),
            (Ok(v), Some(near)) => {
                // (its last note: where this point came from)
                let said = stats.notes.pop();
                let states = self.sp.states.clone();
                (String::new(), Some((v, near, states, said)))
            }
            (Err(why), _) => (why, None),
        };
        let edge = self.sharp.take().map(|(name, edge, can)| {
            format!(
                "{name} switches in every period within {edge:.2e} s, and the harmonics of this \
                 card follow no edge below {can:.2e} s"
            )
        });
        // (more harmonics are what helps here, and the long way of a large circuit takes minutes)
        if let Some(e) = edge.as_ref().filter(|_| last.is_none() && self.large()) {
            return Err(fail(format!("{NO_SOLUTION}: {e} ({why})")));
        }
        // the long way: full steps, then, because those can go round in circles, searched ones;
        // with limits on the work: a deck without a solution says so soon
        for searched in [false, true] {
            if !searched && !gave_up {
                continue;
            }
            let most = if searched {
                ((SECOND * (self.work.0 - before) as f64) as u64).min(long.max(ENOUGH))
            } else {
                long
            };
            before = self.work.0;
            (self.searched, self.work.1) = (searched, before + most);
            let r = self.climb(&sets, stats);
            (self.searched, self.work.1) = (false, u64::MAX);
            match r {
                Err(SimError::OpFailed { reason }) => {
                    if !searched {
                        first = reason;
                    }
                }
                r => return r,
            }
        }
        if let Some((v, near, states, said)) = last {
            (self.near, self.sp.states) = (Some(near), states);
            stats.notes.extend(said);
            return Ok(v);
        }
        Err(SimError::OpFailed {
            reason: format!(
                "{first} (also tried from the last period of a .tran: {why}){}{}",
                self.advice_on_jumps(),
                edge.map_or(String::new(), |e| format!(". {e}"))
            ),
        })
    }

    /// From the smallest set up to the present one.
    fn climb(&mut self, sets: &[FreqSet], stats: &mut RunStats) -> Result<Spec, SimError> {
        let mut v: Option<Spec> = None;
        let mut target = std::mem::replace(&mut self.sp, Space::new(FreqSet::one(None)));
        for set in sets.iter().rev() {
            // a set that fails gives no start; the next one begins at the operating point
            v = self.on_set(target.part(set.clone()), v, 1.0, stats).ok();
        }
        target.states.clear();
        self.on_set(target, v, TIGHT, stats)
    }

    /// The sets that lead to the present one, the largest first: its lines on fewer samples,
    /// then half the orders each time until the direct solver takes the matrix.
    pub(super) fn ladder(&self) -> Vec<FreqSet> {
        let full = &self.sp.set;
        // the fundamental of every source must be in all sets
        let mut least = vec![3u32.min(full.maxorder.max(1)); full.tones.len()];
        let mut mix = 0;
        for k in &self.first {
            let Some((l, _)) = full.index(k) else {
                continue;
            };
            let Some(k) = full.lines[l].names.first() else {
                continue;
            };
            for (m, k) in least.iter_mut().zip(k) {
                *m = (*m).max(k.unsigned_abs());
            }
            if k.iter().filter(|k| **k != 0).count() > 1 {
                mix = mix.max(k.iter().map(|k| k.unsigned_abs()).sum());
            }
        }
        // starts need no fine grid: half the samples of the card, twice the least number
        let fine = full.per_tone(|g, r| (g as u32 / (2 * r + 2)).clamp(1, 2));
        let mut sets: Vec<FreqSet> = Vec::new();
        sets.extend(self.sp.thin().map(|sp| sp.set));
        loop {
            let last = sets.last().unwrap_or(full);
            if self.nl.len() * (2 * last.lines.len() - 1) <= DIRECT {
                break;
            }
            let order: Vec<u32> = (last.order.iter().zip(&least))
                .map(|(&o, &m)| o.div_ceil(2).max(m).min(o))
                .collect();
            if order == last.order {
                break;
            }
            let maxorder = last.maxorder.div_ceil(2).max(mix).min(last.maxorder);
            sets.push(full.resized(&order, maxorder, &fine));
        }
        sets
    }

    /// Newton from a neighbour's solution: the low lines on the small sets of the ladder, then
    /// all lines, the new ones from the neighbour, with its factorisation as the
    /// preconditioner. `None`: it leads nowhere.
    pub(super) fn go_on(
        &mut self,
        n: HbStart,
        sets: &[FreqSet],
        stats: &mut RunStats,
    ) -> Result<Option<Spec>, SimError> {
        let near = n.space();
        let target = std::mem::replace(&mut self.sp, n.space());
        let all = target.lines();
        let mut v = n.v.clone();
        // .step can change the orders too: then the matrix has another size
        let mut lu = n.lu.filter(|_| near.lines() == all);
        self.check_lu = n.check_lu;
        for set in sets.iter().rev() {
            let full = set.lines.len() == all;
            if !full && self.nl.len() * (2 * set.lines.len() - 1) > SMALL {
                continue;
            }
            v = self.carry(target.part(set.clone()), &v, Some((&near, &n.v)));
            if full {
                self.keep = lu.take();
            }
            // far from the solution a new factorisation does not last: where the neighbour's
            // does not carry, the cold way over all sets is the shorter one
            if lost(self.newton(&mut v, 1.0, (1.0, 0), stats))?.is_err() {
                self.sp = target;
                return Ok(None);
            }
        }
        v = self.carry(target, &v, Some((&near, &n.v)));
        if lu.is_some() {
            self.keep = lu;
        }
        let r = lost(self.newton(&mut v, 1.0, (TIGHT, MAX_DENSE), stats))?;
        Ok(r.ok().map(|()| v))
    }

    /// Solve on `sp`, which becomes the present set; `v`: the solution on the set before it.
    pub(super) fn on_set(
        &mut self,
        sp: Space,
        v: Option<Spec>,
        goal: f64,
        stats: &mut RunStats,
    ) -> Result<Spec, SimError> {
        if let Some(v) = v {
            let mut v = self.carry(sp, &v, None);
            if self.newton(&mut v, 1.0, (goal, MAX_DENSE), stats)?.is_ok() {
                return Ok(v);
            }
        } else {
            self.sp = sp;
            (self.elim, self.keep) = (None, None);
        }
        self.step_up(goal, stats)
    }

    /// Make `sp` the present set: `v` and the sample states of the set before it, on `sp`.
    /// `more`: a solution on another set, for the lines the set before did not have.
    pub(super) fn carry(&mut self, mut sp: Space, v: &Spec, more: Option<(&Space, &Spec)>) -> Spec {
        sp.take_states(&self.sp);
        let map = sp.map_to(&self.sp);
        let other = more.map(|(m, v)| (sp.map_to(m), v));
        self.sp = sp;
        // the same lines on another grid: the factorisations go on
        if map.len() != v.first().map_or(0, Vec::len)
            || !map.iter().enumerate().all(|(i, m)| *m == Some(i))
        {
            (self.elim, self.keep) = (None, None);
        }
        let line = |n: usize, l: usize| {
            let new = || other.as_ref().and_then(|(m, v)| Some(v[n][m[l]?]));
            map[l].map(|m| v[n][m]).or_else(new).unwrap_or(C64::ZERO)
        };
        (0..v.len())
            .map(|n| (0..map.len()).map(|l| line(n, l)).collect())
            .collect()
    }
}

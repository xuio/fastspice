//! Laplace sources with pure delays `exp(-s*T)` in `.tran`.
//!
//! [`super::split`] writes H(s) as fractions of polynomials with a delay each. A lane is one state
//! space ([`super::realize`]) per [`Part`], on the input `v = sum_i c_i u(t - T_i)`, plus a weighted
//! mean of `u` over a window where poles at s = 0 cancel (zero-order hold).
//!
//! **History.** `u` at the accepted points, linear between them, constant before the first. Within
//! the step being solved `u` is linear too, to the value that is solved for: with `T` below the
//! step, `u(t - T)` has a share of `u(t)`. So `v = a u(t) + b` with `a`, `b` known when a step
//! starts, and no step has to be shorter than a delay.
//!
//! **Window.** `s^-n exp(-s T)` is the n-fold integral of `u` at `t - T`. Each stored point holds
//! the integrals from an origin; what the origin changes, a polynomial in t, cancels with the poles.
//! The origin follows the window ([`History::drop_old`]), so the integrals never grow and rounding does
//! not add up. They are exact for the stored line.
//!
//! **Steps.** As the lossy line: a stored edge that arrives during the next step
//! ends it ([`chord_end`]), the chord of `u` has an error test, and corners of `u` that lie on a
//! breakpoint are posted again after each delay.

use std::collections::VecDeque;

use fs_ir::{InstId, UnknownId};
use fs_spec::defaults::MAXSTEP_DIVISOR;
use fs_spec::guards::TLINE_LTE_FLOOR;
use fs_spec::{fmax, fmin};

use super::split::{MOST_CANCELLED, Part, Window};
use super::{Output, Realization};
use crate::api::{CellId, StepCx};
use crate::memory::{Pack, Unpack};
use crate::rlgc::tran::chord_end;

/// Tolerance of the look-ahead relative to that of the error test (`rlgc/tran.rs`).
const AHEAD: f64 = 2.0;
/// The origin of the integrals moves when it lies more than this many windows back.
const ORIGIN: f64 = 3.0;

/// The integrals `s^-1 .. s^-n` of `u` from the origin.
type Sums = [f64; MOST_CANCELLED];

#[derive(Clone, Copy, Debug)]
struct Sample {
    t: f64,
    u: f64,
    /// The point lies on a breakpoint.
    landed: bool,
    sums: Sums,
}

/// `order`-fold integral a time `x` after a point with `u` and `sums`, without the share of the
/// slope of `u` behind it, and the factor of that slope.
fn integral(order: usize, u: f64, sums: &Sums, x: f64) -> (f64, f64) {
    // sum_j sums[order - j] x^j / j! + u x^order / order! + slope x^(order + 1) / (order + 1)!
    let (mut v, mut p) = (0.0, 1.0);
    for j in 0..order {
        v += sums[order - 1 - j] * p;
        p *= x / (j + 1) as f64;
    }
    (v + u * p, p * (x / (order + 1) as f64))
}

/// The input of a lane at the accepted points.
#[derive(Clone, Debug, Default)]
pub(super) struct History {
    pts: VecDeque<Sample>,
    /// Integrals kept (the order of the poles at s = 0 that cancel).
    m: usize,
    longest: f64,
    origin: f64,
}

impl History {
    fn new(m: usize, longest: f64) -> History {
        History {
            m,
            longest,
            ..History::default()
        }
    }

    /// The last point at least `td` before `t` and the time from it to `t - td`. Times are taken
    /// from the points and not from 0, so late in a run they are as exact as at its start.
    fn find(&self, t: f64, td: f64) -> (usize, f64) {
        let i = self.pts.partition_point(|s| t - s.t >= td).max(1) - 1;
        (i, (t - self.pts[i].t) - td)
    }

    /// Slope behind point `i`; `None`: the step from the last point to the one being solved.
    fn slope(&self, i: usize, x: f64) -> Option<f64> {
        // (before the first point `u` is constant)
        if x < 0.0 {
            return Some(0.0);
        }
        let (p, q) = (self.pts[i], self.pts.get(i + 1)?);
        Some((q.u - p.u) / (q.t - p.t))
    }

    /// Length of the step to `t` (from the points, as all times here).
    fn step(&self, t: f64) -> f64 {
        t - self.pts[self.pts.len() - 1].t
    }

    /// `u(t - td) = a u(t) + b`.
    fn tap(&self, t: f64, td: f64) -> (f64, f64) {
        if td == 0.0 {
            return (1.0, 0.0);
        }
        let (i, x) = self.find(t, td);
        let (h, u) = (self.step(t), self.pts[i].u);
        match self.slope(i, x) {
            Some(k) => (0.0, u + k * x),
            None => (x / h, u * (1.0 - x / h)),
        }
    }

    /// The weighted mean `a u(t) + b`.
    fn window(&self, w: &Window, t: f64) -> (f64, f64) {
        let h = self.step(t);
        let last = self.pts[self.pts.len() - 1].u;
        if h >= self.longest {
            // all of it within this step, where `u` is a line
            let r = w.ramp / h;
            return (w.dc + r, -r * last);
        }
        if w.narrow {
            // (from two inputs of the size of `u`, so that `a` keeps its digits)
            let d = fmax(last.abs(), 1.0);
            let y = self.sweep(w, t, last);
            let a = (self.sweep(w, t, last + d) - y) / d;
            return (a, y - a * last);
        }
        let (mut a, mut b) = (0.0, 0.0);
        for (td, n) in &w.taps {
            let (i, x) = self.find(t, *td);
            let (p, k) = (self.pts[i], self.slope(i, x));
            for (j, n) in n.iter().enumerate().take(w.m) {
                let (v, f) = integral(w.m - j, p.u, &p.sums, x);
                match k {
                    Some(k) => b += n * (v + k * f),
                    // (a run that goes on from a saved state loads its last point again)
                    None if h == 0.0 => b += n * v,
                    None => {
                        a += n * f / h;
                        b += n * (v - p.u * f / h);
                    }
                }
            }
        }
        (a, b)
    }

    /// The weighted mean with `u(t) = u`, from integrals that start where the window does.
    fn sweep(&self, w: &Window, t: f64, u: f64) -> f64 {
        let (mut i, x) = self.find(t, w.longest());
        // where the sums stand: the time before `t`, `u` there and the sums
        let mut age = w.longest();
        let mut here = self.pts[i].u + x * self.slope(i, x).unwrap_or(0.0);
        if x > 0.0 && i + 1 == self.pts.len() {
            here += (u - self.pts[i].u) * x / self.step(t);
        }
        let mut sums = [0.0; MOST_CANCELLED];
        let mut y = 0.0;
        if x < 0.0 {
            // before the first point
            i = usize::MAX;
        }
        for (td, n) in &w.taps {
            while age > *td {
                let q = self.pts.get(i.wrapping_add(1));
                let (next, v) = q.map_or((0.0, u), |q| (t - q.t, q.u));
                let to = fmax(next, *td);
                let (h, k) = (age - to, (v - here) / (age - next));
                let old = sums;
                for n in 1..=w.m {
                    let (v, f) = integral(n, here, &old, h);
                    sums[n - 1] = v + k * f;
                }
                here += k * h;
                age = to;
                if to == next {
                    here = v;
                    i = i.wrapping_add(1);
                }
            }
            for (j, n) in n.iter().enumerate().take(w.m) {
                y += n * sums[w.m - 1 - j];
            }
        }
        y
    }

    /// The integrals at point `i` from those at the point before.
    fn carry(&mut self, i: usize) {
        let (p, q) = (self.pts[i - 1], self.pts[i]);
        let h = q.t - p.t;
        let k = (q.u - p.u) / h;
        for n in 1..=self.m {
            let (v, f) = integral(n, p.u, &p.sums, h);
            self.pts[i].sums[n - 1] = v + k * f;
        }
    }

    /// Stores a point.
    fn commit(&mut self, t: f64, u: f64) {
        self.pts.push_back(Sample {
            t,
            u,
            landed: false,
            sums: [0.0; MOST_CANCELLED],
        });
        let n = self.pts.len();
        if n == 1 {
            self.origin = t;
            return;
        }
        if self.m > 0 {
            self.carry(n - 1);
        }
    }

    /// Points that no later step can reach go, and a long segment in front of the window is cut where
    /// the window starts, so that the origin of the integrals is never far.
    fn drop_old(&mut self) {
        let n = self.pts.len();
        if n < 2 {
            return;
        }
        let t = self.pts[n - 1].t;
        while self.pts.len() > 2 && t - self.pts[1].t >= self.longest {
            self.pts.pop_front();
        }
        let (p, q) = (self.pts[0], self.pts[1]);
        let x = (t - p.t) - self.longest;
        let cut = p.t + x;
        if x > self.longest && cut > p.t && cut < q.t {
            let u = p.u + (q.u - p.u) / (q.t - p.t) * x;
            self.pts[0] = Sample {
                t: cut,
                u,
                landed: false,
                ..p
            };
            self.origin = f64::NEG_INFINITY;
        }
        if self.m > 0 && !(t - self.origin <= ORIGIN * self.longest) {
            self.origin = self.pts[0].t;
            self.pts[0].sums = [0.0; MOST_CANCELLED];
            for i in 1..self.pts.len() {
                self.carry(i);
            }
        }
    }
}

impl History {
    fn save(&self, p: &mut Pack) {
        p.u(self.m as u64).f(self.origin).u(self.pts.len() as u64);
        for s in &self.pts {
            p.f(s.t).f(s.u).b(s.landed);
            for v in &s.sums[..self.m] {
                p.f(*v);
            }
        }
    }

    fn load(&mut self, w: &mut Unpack) -> Result<(), String> {
        if w.u()? != self.m as u64 {
            return Err("its transfer function had another form".into());
        }
        self.origin = w.f()?;
        self.pts.clear();
        for _ in 0..w.count()? {
            let mut s = Sample {
                t: w.f()?,
                u: w.f()?,
                landed: w.b()?,
                sums: [0.0; MOST_CANCELLED],
            };
            for v in &mut s.sums[..self.m] {
                *v = w.f()?;
            }
            self.pts.push_back(s);
        }
        // (a history that begins with the run is complete)
        if let (Some(a), Some(b)) = (self.pts.front(), self.pts.back())
            && a.t > 0.0
            && b.t - a.t < self.longest * (1.0 - 1e-9)
        {
            return Err(crate::memory::SHORT.into());
        }
        Ok(())
    }
}

/// One rational part: its state space, and where its rows lie.
pub(super) struct Block {
    pub part: Part,
    pub r: Realization,
    pub w: Vec<UnknownId>,
    /// The input as its window needs it.
    window: Option<History>,
}

impl Block {
    pub(super) fn new(part: Part, r: Realization, w: Vec<UnknownId>) -> Block {
        let window = part.window.as_ref().map(|w| {
            let m = if w.narrow { 0 } else { w.m };
            History::new(m, w.longest())
        });
        Block { part, r, w, window }
    }
}

/// A lane whose H(s) holds delays.
pub(super) struct DelayLane {
    pub inst: InstId,
    pub out: Output,
    pub blocks: Vec<Block>,
    pub lin: Vec<(UnknownId, f64)>,
    /// CONST cells and values: output incidence, states.
    pub ccells: Vec<CellId>,
    pub cvals: Vec<f64>,
    /// STEP cells `(cell, factor)`, the factor on `a` and on `b` of the input `v = a u + b` of each
    /// block's last state row, and on the sum `sum_blocks d (a, b)` of the output rows.
    pub in_a: Vec<Vec<(CellId, f64)>>,
    pub in_b: Vec<Option<CellId>>,
    pub out_a: Vec<(CellId, f64)>,
    pub out_b: Vec<(CellId, f64)>,
    pub unstable: bool,
    /// A sum of first-order terms ([`super::polesum`]): whether H(0) is infinite.
    pub summed: Option<bool>,
    /// Delays above 0, rising.
    delays: Vec<f64>,
    /// Delays above 0 at which the step control reads the stored input: those of the taps, and of the
    /// windows behind a delay (a pulse on its way in there was stepped over).
    taps: Vec<f64>,
    /// The shortest of them (+inf: none) and the shortest window (+inf: none).
    shortest: f64,
    mean: f64,
    /// The input as the taps need it.
    hist: History,
    pending: Option<(f64, f64)>,
    /// Of the last load: `v = a u + b` per block.
    ab: Vec<(f64, f64)>,
    largest: f64,
    post: Vec<f64>,
    posted: Vec<f64>,
}

impl DelayLane {
    pub(super) fn new(inst: InstId, out: Output, blocks: Vec<Block>) -> DelayLane {
        let mut taps: Vec<f64> = Vec::new();
        let mut delays = Vec::new();
        let mut mean = f64::INFINITY;
        for b in &blocks {
            taps.extend(b.part.taps.iter().map(|t| t.0).filter(|t| *t > 0.0));
            if let Some(w) = &b.part.window {
                mean = fmin(mean, w.longest());
                let late = w.taps.iter().map(|t| t.0).filter(|t| *t > 0.0);
                delays.extend(late.clone());
                if late.clone().count() == w.taps.len() {
                    taps.extend(late);
                }
            }
        }
        let shortest = taps.iter().fold(f64::INFINITY, |a, t| fmin(a, *t));
        let longest = taps.iter().fold(0.0, |a, t| fmax(a, *t));
        taps.sort_unstable_by(f64::total_cmp);
        taps.dedup();
        delays.extend(&taps);
        delays.sort_unstable_by(f64::total_cmp);
        delays.dedup();
        DelayLane {
            inst,
            out,
            lin: Vec::new(),
            ccells: Vec::new(),
            cvals: Vec::new(),
            in_a: Vec::new(),
            in_b: Vec::new(),
            out_a: Vec::new(),
            out_b: Vec::new(),
            unstable: blocks.iter().any(|b| super::unstable(&b.r)),
            summed: None,
            ab: vec![(0.0, 0.0); blocks.len()],
            blocks,
            delays,
            taps,
            shortest,
            mean,
            hist: History::new(0, longest),
            pending: None,
            largest: 0.0,
            post: Vec::new(),
            posted: Vec::new(),
        }
    }

    /// `v = a u` of a constant `u` (the operating point).
    fn settled(&mut self) {
        for (b, ab) in self.blocks.iter().zip(&mut self.ab) {
            let taps = b.part.taps.iter().fold(0.0, |a, t| a + t.1);
            *ab = (taps + b.part.window.as_ref().map_or(0.0, |w| w.dc), 0.0);
        }
    }

    fn histories(&mut self) -> impl Iterator<Item = &mut History> {
        let windows = self.blocks.iter_mut().filter_map(|b| b.window.as_mut());
        std::iter::once(&mut self.hist).chain(windows)
    }

    pub(super) fn clear(&mut self) {
        self.histories().for_each(|h| h.pts.clear());
        self.pending = None;
        self.largest = 0.0;
        self.post.clear();
        self.posted.clear();
    }

    fn input(&self, x: &[f64]) -> f64 {
        self.lin
            .iter()
            .fold(0.0, |u, &(k, c)| u + c * x[k as usize])
    }

    pub(super) fn eval_const(&self, out: &mut [f64]) {
        for (&c, &v) in self.ccells.iter().zip(&self.cvals) {
            out[c as usize] = v;
        }
    }

    pub(super) fn eval_step(&mut self, cx: &StepCx, tran: bool, out: &mut [f64]) {
        if !tran || self.hist.pts.is_empty() {
            self.settled();
        } else {
            for (b, ab) in self.blocks.iter().zip(&mut self.ab) {
                let (mut a, mut c) = (0.0, 0.0);
                for &(td, k) in &b.part.taps {
                    let v = self.hist.tap(cx.t, td);
                    a += k * v.0;
                    c += k * v.1;
                }
                if let (Some(w), Some(h)) = (&b.part.window, &b.window) {
                    let v = h.window(w, cx.t);
                    a += v.0;
                    c += v.1;
                }
                *ab = (a, c);
            }
        }
        let (mut da, mut db) = (0.0, 0.0);
        for (k, (b, &(a, c))) in self.blocks.iter().zip(&self.ab).enumerate() {
            da += b.r.d * a;
            db += b.r.d * c;
            for &(cell, f) in &self.in_a[k] {
                out[cell as usize] = f * a;
            }
            if let Some(cell) = self.in_b[k] {
                out[cell as usize] = c;
            }
        }
        for &(cell, f) in &self.out_a {
            out[cell as usize] = f * da;
        }
        for &(cell, f) in &self.out_b {
            out[cell as usize] = f * db;
        }
    }

    /// The output at `x` with the input of the last load.
    pub(super) fn output(&self, x: &[f64]) -> f64 {
        let u = self.input(x);
        let mut y = 0.0;
        for (b, &(a, c)) in self.blocks.iter().zip(&self.ab) {
            for (&w, beta) in b.w.iter().zip(&b.r.beta) {
                y += beta * x[w as usize];
            }
            y += b.r.d * (a * u + c);
        }
        y
    }

    pub(super) fn accept(&mut self, t: f64, x: &[f64]) {
        self.pending = Some((t, self.input(x)));
    }

    pub(super) fn commit(&mut self, cx: &StepCx) {
        let Some((t, u)) = self.pending.take() else {
            return;
        };
        self.largest = fmax(self.largest, u.abs());
        self.histories().for_each(|h| h.commit(t, u));
        self.corner(cx);
        self.histories().for_each(History::drop_old);
    }

    pub(super) fn on_breakpoint(&mut self) {
        if let Some(s) = self.hist.pts.back_mut() {
            s.landed = true;
        }
    }

    pub(super) fn breakpoints(&mut self, sink: &mut dyn FnMut(f64)) {
        self.post.drain(..).for_each(sink);
    }

    fn tol(&self, cx: &StepCx) -> f64 {
        cx.run.reltol * self.largest + cx.run.vntol
    }

    /// The shortest step an edge asks for (`rlgc/tran.rs`, `LineTran::finest`).
    fn finest(&self, cx: &StepCx) -> f64 {
        TLINE_LTE_FLOOR * fmin(self.shortest, cx.run.tstop / MAXSTEP_DIVISOR.value)
    }

    /// As `LineTran::corner`: if the point before the last one landed on a breakpoint and `u` has a
    /// corner there, its arrivals are posted, but for those so close to a posted one that a step
    /// across them stays within the tolerance.
    fn corner(&mut self, cx: &StepCx) {
        let p = &self.hist.pts;
        let k = p.len();
        if k < 2 || !p[k - 2].landed {
            return;
        }
        let (m, b) = (p[k - 2], p[k - 1]);
        // (constant before the first point)
        let before = if k > 2 {
            (m.u - p[k - 3].u) / (m.t - p[k - 3].t)
        } else {
            0.0
        };
        let jump = ((b.u - m.u) / (b.t - m.t) - before).abs() / self.tol(cx);
        let passed = self.posted.partition_point(|t| *t <= cx.t);
        self.posted.drain(..passed.saturating_sub(1));
        for d in &self.delays {
            let t = m.t + d;
            let i = self.posted.partition_point(|p| *p < t);
            let mut gap = self.delays[self.delays.len() - 1];
            if i > 0 {
                gap = fmin(gap, t - self.posted[i - 1]);
            }
            if let Some(p) = self.posted.get(i) {
                gap = fmin(gap, p - t);
            }
            if t > cx.t && 0.25 * jump * gap > 1.0 {
                self.post.push(t);
                self.posted.insert(i, t);
            }
        }
    }

    /// The longest delay of a tap or a window.
    pub(super) fn longest_delay(&self) -> f64 {
        self.delays.iter().fold(0.0, |m, &d| fmax(m, d))
    }

    /// Bound on the next step.
    pub(super) fn max_step(&self, cx: &StepCx) -> f64 {
        let p = &self.hist.pts;
        let Some(last) = p.back().filter(|_| self.shortest.is_finite()) else {
            return f64::INFINITY;
        };
        let finest = self.finest(cx);
        // whether `u` turns at a breakpoint shows at the next point: not beyond its first echo
        let mut best = if last.landed {
            fmax(self.shortest, finest)
        } else {
            cx.out_of_reach()
        };
        let tol = AHEAD * self.tol(cx);
        for &td in &self.taps {
            let (i, x) = self.hist.find(cx.t, td);
            let y0 = p[i].u + self.hist.slope(i, x).unwrap_or(0.0) * x;
            let x0 = cx.t - td;
            let points = p.range(i..).filter(|s| s.t > x0).map(|s| (s.t, s.u));
            best = chord_end(points, x0, y0, tol, best);
        }
        fmax(best, finest)
    }

    /// Error of the chord of `u` over the step just made, as the delayed input and the window see
    /// it. With `u'' = 2 c` a tap reads at most `c h^2 / 4` beside the chord, and one within the
    /// step `c T h`. Every chord errs to the same side, by `c h^2 / 6` in the mean: so does a window, of
    /// any length and order, and one within the step by not more than `c T h`.
    pub(super) fn trunc(&self, cx: &StepCx) -> f64 {
        let p = &self.hist.pts;
        let k = p.len();
        let (Some((t, u)), true) = (self.pending, k >= 2) else {
            return f64::INFINITY;
        };
        let (a, b) = (p[k - 2], p[k - 1]);
        // (a corner on a point costs the chords nothing)
        if b.landed {
            return f64::INFINITY;
        }
        let (h1, h0) = (b.t - a.t, t - b.t);
        let c = ((u - b.u) / h0 - (b.u - a.u) / h1).abs() / (h0 + h1);
        if c.is_nan() {
            return c;
        }
        if c == 0.0 {
            return f64::INFINITY;
        }
        let q = cx.run.trtol * (cx.run.reltol * fmax(self.largest, u.abs()) + cx.run.vntol) / c;
        let mut h = f64::INFINITY;
        if self.shortest.is_finite() {
            h = fmax(2.0 * q.sqrt(), q / self.hist.longest);
        }
        if self.mean.is_finite() {
            h = fmin(h, fmax((6.0 * q).sqrt(), q / self.mean));
        }
        fmax(h, self.finest(cx))
    }

    pub(super) fn save(&self) -> Pack {
        let mut p = Pack::default();
        let windows = self.blocks.iter().filter_map(|b| b.window.as_ref());
        std::iter::once(&self.hist)
            .chain(windows)
            .for_each(|h| h.save(&mut p));
        p.f(self.largest).fs(&self.post).fs(&self.posted);
        p
    }

    pub(super) fn load(&mut self, t: f64, w: &mut Unpack) -> Result<(), String> {
        for h in self.histories() {
            h.load(w)?;
        }
        (self.largest, self.post, self.posted) = (w.f()?, w.fs()?, w.fs()?);
        // corners on their way: the table of the run that goes on does not have them
        self.post.extend(&self.posted);
        self.post.retain(|p| *p > t);
        self.post.sort_unstable_by(f64::total_cmp);
        self.post.dedup();
        w.end()
    }
}

#[cfg(test)]
mod tests;

//! Lossy line in the transient: the delay form of [`fs_sparam::delay`] as a
//! [`Transient`] element.
//!
//! **Waves.** Modal power waves at each end: `v = W^-1 V`, `i = W' I`, `a = (v + i) / 2`,
//! `b = (v - i) / 2`. With the waves `w` that travel, for end 1 (end 2 with 1 and 2 exchanged)
//!
//! ```text
//! b1 = P a1 + sum_g A_g u_g,    w1 = a1 + sum_g C_g u_g,    u_g(t) = w2(t - T_g)
//! ```
//!
//! **Step.** The filters are poles on an input wave ([`crate::poles`], the run's own rule). `u_g` is
//! known when a step starts, because no step is longer than the shortest delay. So
//! `b = P0 a + c` with `P0 = P(s = ag0)` and a known `c`: the rows are
//! `(1 - P0) W^-1 V = (1 + P0) W' I + 2 c`, the two ends are not coupled. A short line has no delay;
//! `A` then acts on the unknown wave of the other end and the rows couple both.
//!
//! **History.** The sent waves at accepted points, linear between them: the weights are >= 0 with
//! sum 1, so the largest stored value never grows, whatever the steps. Before the first point: the
//! operating point.
//!
//! **Steps.** (1) `h <= T_1`. (2) Look ahead: the stored wave that arrives during the next step is
//! known, so the step ends where that wave would leave its chord by more than the tolerance
//! ([`LineTran::ahead`]); an arriving edge is never stepped over and nothing is rejected for it.
//! (3) The error test per state, and the chord error of the wave just sent, which the other end
//! will interpolate. (2) and the chord error resolve a wave down to [`LineTran::finest`], no further
//! the jump that a hard switch makes has no width, and it comes back with every echo.
//!
//! **Delayed corners.** A slope corner of a sent wave (a source corner) arrives `T_g` later, where the
//! circuit needs small steps again: after long steps the error test of a capacitor there sees too
//! little of it. Such corners are posted as breakpoints ([`LineTran::corner`]); the point where one
//! lands is tested again, so reflections follow until they are below the tolerance.
//!
//! **DC phases** (`ag = 0`): `S(0)` of the model, `x = -u / p`, constant waves.

use std::cell::RefCell;
use std::collections::VecDeque;

use fs_sparam::C64;
use fs_sparam::delay::Model;
use fs_sparam::linalg::dot;
use fs_sparam::packed::Packed;
use fs_sparam::rational::Rational;
use fs_spec::defaults::MAXSTEP_DIVISOR;
use fs_spec::guards::TLINE_LTE_FLOOR;
use fs_spec::{fmax, fmin};

use crate::api::{Phase, PhaseCx, States, StepCx};
use crate::memory::{Pack, Unpack};
use crate::nport::{Rows, Transient};
use crate::poles::{Lte, PoleBank};

/// Tolerance of the look-ahead relative to that of the error test.
const AHEAD: f64 = 2.0;

/// The poles of one filter and its coefficients `[(r * n + j) * order + state]`, output `r`,
/// input `j`.
struct Filter {
    bank: PoleBank,
    coef: Vec<f64>,
    /// The same as `[r][j * order + state]`, and per input `j` the residue sizes `[r][pole]`.
    rows: Packed,
    mag: Vec<Packed>,
    d: Vec<f64>,
    /// First state of input 0 within one end.
    first: usize,
}

impl Filter {
    fn new(n: usize, m: &Rational, first: usize) -> Filter {
        let bank = PoleBank::new(&m.poles);
        let (mut coef, mut mag) = (Vec::new(), Vec::new());
        for e in 0..m.m() {
            let (c, s) = bank.coefficients(m, e, 1.0);
            coef.extend(c);
            mag.extend(s);
        }
        let (k, np) = (bank.order(), bank.poles());
        let size = |j: usize| Packed::new(n, np, |r, i| mag[(r * n + j) * np + i]);
        Filter {
            rows: Packed::new(n, n * k, |r, i| coef[r * n * k + i]),
            mag: (0..n).map(size).collect(),
            bank,
            coef,
            d: m.d.clone(),
            first,
        }
    }

    /// `out[r] += sum_j coef x_j`.
    fn output(&self, n: usize, x: &[f64], out: &mut [f64]) {
        let k = self.bank.order();
        if k == 0 {
            return;
        }
        self.rows.add_to(&x[self.first..self.first + n * k], out);
    }

    /// `out[r] += sum_j d_rj u_j`.
    fn direct(&self, n: usize, u: &[f64], out: &mut [f64]) {
        for (o, row) in out.iter_mut().zip(self.d.chunks_exact(n)) {
            *o += dot(row, u);
        }
    }

    /// Transfer matrix of the current step.
    fn at_step(&self, out: &mut [f64]) {
        let k = self.bank.order();
        for (e, o) in out.iter_mut().enumerate() {
            *o = self.d[e] + dot(&self.coef[e * k..(e + 1) * k], self.bank.gain());
        }
    }
}

/// Adds the response of the states to the input `u`.
fn feed(bank: &PoleBank, u: f64, x: &mut [f64]) {
    for (x, g) in x.iter_mut().zip(bank.gain()) {
        *x += g * u;
    }
}

/// The waves sent at an accepted point, end 1 then end 2.
struct Sample {
    t: f64,
    w: Vec<f64>,
    /// The point lies on a breakpoint.
    landed: bool,
}

pub struct LineTran {
    /// Highest frequency of the fit, for a run that goes on from a saved state (`super::band`); 0:
    /// not from the sources.
    pub f_max: f64,
    n: usize,
    w_inv: Vec<f64>,
    /// `W'`.
    w_t: Vec<f64>,
    short: bool,
    delays: Vec<f64>,
    p: Filter,
    a: Vec<Filter>,
    c: Vec<Filter>,
    /// States of one end; of those the ones of `P` and `A`.
    nx: usize,
    /// `S(0)`, `2n x 2n`, and `(1 - C(0))^-1`, `(1 + C(0))^-1`.
    s0: Vec<f64>,
    echo: [Vec<f64>; 2],
    /// `vntol` in modal waves, per mode.
    unit: Vec<f64>,
    phase: Phase,
    hist: VecDeque<Sample>,
    pending: Option<Sample>,
    /// Largest sent wave at the points of the history so far, corners to post, the posted ones to come
    /// (rising) and the last one passed.
    largest: f64,
    post: Vec<f64>,
    posted: Vec<f64>,
    /// Of the current step: `P(ag0)`, `A(ag0)` (short line), the known states of both ends, the
    /// delayed waves `[(e * groups + g) * n + j]`.
    p0: Vec<f64>,
    a0: Vec<f64>,
    /// The rows of the caller are those of `p0` and `a0`.
    written: bool,
    x: Vec<f64>,
    u: Vec<f64>,
    scratch: RefCell<Vec<f64>>,
}

fn real(m: Vec<C64>) -> Vec<f64> {
    m.into_iter().map(|v| v.re).collect()
}

/// The waves at time `t`, linear between the stored points.
fn at(hist: &VecDeque<Sample>, t: f64, from: usize, out: &mut [f64]) {
    let i = hist.partition_point(|s| s.t < t);
    let n = out.len();
    let Some(last) = hist.back() else {
        out.fill(0.0);
        return;
    };
    if i == 0 || i == hist.len() {
        let s = if i == 0 { &hist[0] } else { last };
        out.copy_from_slice(&s.w[from..from + n]);
        return;
    }
    let (a, b) = (&hist[i - 1], &hist[i]);
    let r = (t - a.t) / (b.t - a.t);
    let (a, b) = (&a.w[from..from + n], &b.w[from..from + n]);
    for (o, (a, b)) in out.iter_mut().zip(a.iter().zip(b)) {
        *o = a * (1.0 - r) + b * r;
    }
}

/// The end, at most `best`, of the longest window from `(x0, y0)` in which the line through `points`
/// (times after `x0`, rising) stays within `tol` of the chord between the window's ends.
///
/// Each stored point `(x, y)` that a chord passes limits its slope to `(y - y0 -+ tol) / (x - x0)`.
/// The window grows point by point while the slope to its end lies within all limits so far; in the
/// segment where it leaves them the end is solved for (the slope to a point on a straight segment is
/// monotonic).
pub(crate) fn chord_end(
    points: impl Iterator<Item = (f64, f64)>,
    x0: f64,
    y0: f64,
    tol: f64,
    mut best: f64,
) -> f64 {
    let (mut lo, mut hi) = (f64::NEG_INFINITY, f64::INFINITY);
    let (mut xa, mut ya) = (0.0, y0);
    for (t, y) in points {
        if xa >= best {
            break;
        }
        let x = t - x0;
        let slope = (y - y0) / x;
        if slope < lo || slope > hi {
            // y = ya + m (x - xa) meets y0 + k x
            let k = if slope < lo { lo } else { hi };
            let m = (y - ya) / (x - xa);
            let end = (y0 - ya + m * xa) / (m - k);
            // written so that NaN keeps the last good point
            let end = if end > xa && end < x { end } else { xa };
            best = fmin(best, end);
            break;
        }
        lo = fmax(lo, (y - y0 - tol) / x);
        hi = fmin(hi, (y - y0 + tol) / x);
        (xa, ya) = (x, y);
    }
    best
}

impl LineTran {
    pub fn new(m: &Model) -> LineTran {
        let n = m.n;
        let nn = n * n;
        let mut first = 0;
        let mut filter = |f: &Rational| {
            let k = Filter::new(n, f, first);
            first += n * f.order();
            k
        };
        let p = filter(&m.p);
        let a: Vec<Filter> = m.a.iter().map(&mut filter).collect();
        let c: Vec<Filter> = m.c.iter().map(&mut filter).collect();
        let (e, o) = m.ends(0.0);
        let mut s0 = vec![0.0; 4 * nn];
        for i in 0..n {
            for j in 0..n {
                let (e, o) = (e[i * n + j].re, o[i * n + j].re);
                let (s11, s21) = (0.5 * (e + o), 0.5 * (e - o));
                s0[i * 2 * n + j] = s11;
                s0[(n + i) * 2 * n + n + j] = s11;
                s0[i * 2 * n + n + j] = s21;
                s0[(n + i) * 2 * n + j] = s21;
            }
        }
        let (kp, km) = m.echoes(0.0);
        let mut w_t = vec![0.0; nn];
        for i in 0..n {
            for j in 0..n {
                w_t[i * n + j] = m.w[j * n + i];
            }
        }
        let rows = m.w_inv.chunks_exact(n);
        let groups = m.delays.len();
        LineTran {
            f_max: 0.0,
            n,
            w_t,
            unit: rows.map(|r| r.iter().map(|v| v.abs()).sum()).collect(),
            w_inv: m.w_inv.clone(),
            short: m.is_short(),
            delays: m.delays.clone(),
            p,
            a,
            c,
            nx: first,
            s0,
            echo: [real(kp), real(km)],
            phase: Phase::DcOp,
            hist: VecDeque::new(),
            pending: None,
            largest: 0.0,
            post: Vec::new(),
            posted: Vec::new(),
            p0: vec![0.0; nn],
            a0: vec![0.0; nn],
            written: false,
            x: vec![0.0; 2 * first],
            u: vec![0.0; 2 * groups * n],
            scratch: RefCell::new(Vec::new()),
        }
    }

    /// Slots per end: the states, `a`, the delayed waves.
    fn end(&self) -> usize {
        self.nx + self.n * (1 + self.delays.len())
    }

    /// Writes the rows `(1 - S) v = (1 + S) i + 2 c` in port quantities, `s` = `2n x 2n`.
    fn write(&self, s: impl Fn(usize, usize) -> f64, rows: &mut Rows) {
        let n = self.n;
        for i in 0..2 * n {
            for e in 0..2 {
                for j in 0..n {
                    let (mut p, mut q) = (0.0, 0.0);
                    for k in 0..n {
                        let d = if i == e * n + k { 1.0 } else { 0.0 };
                        let v = s(i, e * n + k);
                        p += (d - v) * self.w_inv[k * n + j];
                        q += (d + v) * self.w_t[k * n + j];
                    }
                    let at = i * 2 * n + e * n + j;
                    rows.p[at] = C64::new(p, 0.0);
                    rows.q[at] = C64::new(q, 0.0);
                }
            }
        }
    }

    /// `A_g` and `C_g` with their group: the filters on the wave from the other end.
    fn filters(&self) -> impl Iterator<Item = (usize, &Filter)> {
        let g = self.a.iter().enumerate();
        g.chain(self.c.iter().enumerate())
    }

    /// Longest step for which every stored wave stays within `tol` (per mode) of the chord between
    /// its values at the two ends of the step, as seen after the delay; at most `most`
    /// ([`chord_end`]).
    fn ahead(&self, t: f64, most: f64, tol: impl Fn(usize) -> f64) -> f64 {
        let n = self.n;
        let mut best = most;
        let mut y0 = vec![0.0; 2 * n];
        for d in &self.delays {
            let x0 = t - d;
            at(&self.hist, x0, 0, &mut y0);
            let from = self.hist.partition_point(|s| s.t <= x0);
            for (j, y0) in y0.iter().enumerate() {
                let points = self.hist.range(from..).map(|s| (s.t, s.w[j]));
                best = chord_end(points, x0, *y0, tol(j % n), best);
            }
        }
        best
    }
}

impl LineTran {
    /// The shortest step that a wave asks for: 1/1024 of the shortest delay, or of the largest step
    /// that a run of this length takes by itself where that is less (a long cable with short edges).
    fn finest(&self, cx: &StepCx) -> f64 {
        TLINE_LTE_FLOOR * fmin(self.delays[0], cx.run.tstop / MAXSTEP_DIVISOR.value)
    }

    /// After a new point was stored: if the one before it landed on a breakpoint and a wave has a
    /// corner there, its arrivals are posted. With the slope jump `J`, a step `h` across the corner
    /// is wrong by `J h / 4`, and no step is longer than `T_1`; the smoothing of the output
    /// next to a breakpoint at the distance `g` by `J g / 4`. So an arrival is left out only
    /// where one is posted so near that this is below the tolerance (the two ends of a short
    /// edge both count).
    fn corner(&mut self, cx: &StepCx) {
        let k = self.hist.len();
        if self.short || k < 3 || !self.hist[k - 2].landed {
            return;
        }
        let (a, m, b) = (&self.hist[k - 3], &self.hist[k - 2], &self.hist[k - 1]);
        let (h1, h0) = (m.t - a.t, b.t - m.t);
        // the largest jump, in tolerances per second
        let jump = (0..2 * self.n).fold(0.0, |top, j| {
            let jump = ((b.w[j] - m.w[j]) / h0 - (m.w[j] - a.w[j]) / h1).abs();
            let tol = cx.run.reltol * self.largest + cx.run.vntol * self.unit[j % self.n];
            fmax(top, jump / tol)
        });
        let passed = self.posted.partition_point(|t| *t <= cx.t);
        self.posted.drain(..passed.saturating_sub(1));
        for d in &self.delays {
            let t = m.t + d;
            let i = self.posted.partition_point(|p| *p < t);
            let mut gap = self.delays[0];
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
}

impl Transient for LineTran {
    fn memory_save(&self, p: &mut Pack) {
        p.f(self.f_max).u(self.hist.len() as u64);
        for s in &self.hist {
            p.f(s.t).fs(&s.w).b(s.landed);
        }
        p.f(self.largest).fs(&self.post).fs(&self.posted);
    }
    fn memory_load(&mut self, t: f64, w: &mut Unpack) -> Result<(), String> {
        if w.f()?.to_bits() != self.f_max.to_bits() {
            return Err("its model is fitted up to another frequency".into());
        }
        self.hist.clear();
        for _ in 0..w.count()? {
            let s = Sample {
                t: w.f()?,
                w: w.fs()?,
                landed: w.b()?,
            };
            if s.w.len() != 2 * self.n {
                return Err("the saved waves belong to a line with other conductors".into());
            }
            self.hist.push_back(s);
        }
        (self.largest, self.post, self.posted) = (w.f()?, w.fs()?, w.fs()?);
        // corners on their way: the table of the run that goes on does not have them
        self.post.extend(&self.posted);
        self.post.retain(|p| *p > t);
        self.post.sort_unstable_by(f64::total_cmp);
        self.post.dedup();
        Ok(())
    }
    fn states(&self) -> u32 {
        // both ends, and the largest wave so far
        (2 * self.end() + 1) as u32
    }

    fn begin_phase(&mut self, cx: &PhaseCx) {
        // as the T line: a new history with every operating point, and with a transient that does
        // not follow its own operating point
        let fresh = cx.phase != Phase::Tran || self.phase != Phase::TranOp;
        self.phase = cx.phase;
        if fresh {
            self.hist.clear();
            self.pending = None;
            self.largest = 0.0;
            self.post.clear();
            self.posted.clear();
        }
    }

    fn step(&mut self, cx: &StepCx, st: &mut States, rows: &mut Rows, e: &mut [f64]) {
        let n = self.n;
        let mut changed = self.p.bank.set_step(cx);
        for f in self.a.iter_mut().chain(&mut self.c) {
            changed |= f.bank.set_step(cx);
        }
        e.fill(0.0);
        if cx.ag[0] == 0.0 {
            self.write(|i, j| self.s0[i * 2 * n + j], rows);
            self.written = false;
            return;
        }
        if changed {
            self.p.at_step(&mut self.p0);
            if self.short {
                self.a[0].at_step(&mut self.a0);
            }
        }
        if changed || !self.written {
            let s = |i: usize, j: usize| {
                let k = (i % n) * n + j % n;
                if i / n == j / n {
                    self.p0[k]
                } else if self.short {
                    self.a0[k]
                } else {
                    0.0
                }
            };
            self.write(s, rows);
            self.written = true;
        }
        let groups = self.delays.len();
        let end = self.end();
        if !self.short {
            for q in 0..2 * groups {
                let (to, g) = (q / groups, q % groups);
                let u = &mut self.u[q * n..(q + 1) * n];
                at(&self.hist, cx.t - self.delays[g], (1 - to) * n, u);
            }
        }
        let mut x = std::mem::take(&mut self.x);
        for to in 0..2 {
            let x = &mut x[to * self.nx..(to + 1) * self.nx];
            let (x1, x2) = (&st.hist[0][to * end..], &st.hist[1][to * end..]);
            let e = &mut e[to * n..(to + 1) * n];
            let mut one = |f: &Filter, j: usize, u1: f64, u0: Option<f64>| {
                let k = f.bank.order();
                let at = f.first + j * k..f.first + (j + 1) * k;
                let out = &mut x[at.clone()];
                f.bank.history(&x1[at.clone()], &x2[at], u1, out);
                if let Some(u) = u0 {
                    feed(&f.bank, u, out);
                }
            };
            for j in 0..n {
                one(&self.p, j, x1[self.nx + j], None);
            }
            for (g, f) in self.filters() {
                for j in 0..n {
                    let k = (to * groups + g) * n + j;
                    let u0 = (!self.short).then(|| self.u[k]);
                    one(f, j, x1[self.nx + (1 + g) * n + j], u0);
                }
            }
            self.p.output(n, x, e);
            for (g, f) in self.a.iter().enumerate() {
                f.output(n, x, e);
                if !self.short {
                    f.direct(n, &self.u[(to * groups + g) * n..][..n], e);
                }
            }
            for e in e {
                *e *= 2.0;
            }
        }
        self.x = x;
    }

    fn accept(&mut self, cx: &StepCx, v: &[f64], i: &[f64], st: &mut States) {
        let n = self.n;
        let groups = self.delays.len();
        let end = self.end();
        let start = cx.ag[0] == 0.0;
        let mut a = vec![0.0; 2 * n];
        let mut top: f64 = 0.0;
        for (k, a) in a.iter_mut().enumerate() {
            let (e, r) = (k / n, k % n);
            let modal = |m: &[f64], x: &[f64]| dot(&m[r * n..(r + 1) * n], &x[e * n..(e + 1) * n]);
            let (v, i) = (modal(&self.w_inv, v), modal(&self.w_t, i));
            *a = 0.5 * (v + i);
            top = fmax(top, fmax(a.abs(), (0.5 * (v - i)).abs()));
        }
        let mut w = a.clone();
        if start {
            // constant waves: w1 +- w2 = (1 -+ C(0))^-1 (a1 +- a2); a `uic` start comes here without
            // a `step`
            self.p.bank.set_step(cx);
            for f in self.a.iter_mut().chain(&mut self.c) {
                f.bank.set_step(cx);
            }
            self.x.fill(0.0);
            for r in 0..n {
                let part = |m: &[f64], s: f64| -> f64 {
                    (0..n).map(|j| m[r * n + j] * (a[j] + s * a[n + j])).sum()
                };
                let (p, m) = (part(&self.echo[0], 1.0), part(&self.echo[1], -1.0));
                w[r] = 0.5 * (p + m);
                w[n + r] = 0.5 * (p - m);
            }
            for to in 0..2 {
                for g in 0..groups {
                    let from = if self.short { &a } else { &w };
                    self.u[(to * groups + g) * n..][..n]
                        .copy_from_slice(&from[(1 - to) * n..][..n]);
                }
            }
        } else if self.short {
            for to in 0..2 {
                self.u[to * n..][..n].copy_from_slice(&a[(1 - to) * n..][..n]);
            }
        }
        for to in 0..2 {
            let x = &self.x[to * self.nx..(to + 1) * self.nx];
            let s0 = &mut st.s0[to * end..(to + 1) * end];
            let (out, inputs) = s0.split_at_mut(self.nx);
            out.copy_from_slice(x);
            // the inputs that were not known at the start of the step
            let mut finish = |f: &Filter, u: &[f64]| {
                let k = f.bank.order();
                for (j, u) in u.iter().enumerate() {
                    feed(
                        &f.bank,
                        *u,
                        &mut out[f.first + j * k..f.first + (j + 1) * k],
                    );
                }
            };
            let own = &a[to * n..(to + 1) * n];
            finish(&self.p, own);
            if start || self.short {
                for (g, f) in self.filters() {
                    finish(f, &self.u[(to * groups + g) * n..][..n]);
                }
            }
            inputs[..n].copy_from_slice(own);
            inputs[n..].copy_from_slice(&self.u[to * groups * n..(to + 1) * groups * n]);
            if !start {
                for f in &self.c {
                    f.output(n, out, &mut w[to * n..(to + 1) * n]);
                }
            }
        }
        for w in &w {
            top = fmax(top, w.abs());
        }
        let slot = 2 * end;
        st.s0[slot] = if start {
            top
        } else {
            fmax(top, st.hist[0][slot])
        };
        self.pending = Some(Sample {
            t: cx.t,
            w,
            landed: false,
        });
    }

    fn commit(&mut self, cx: &StepCx) {
        let Some(s) = self.pending.take() else {
            return;
        };
        let slowest = self.delays[self.delays.len() - 1];
        if self.hist.is_empty() {
            // the operating point stands for all earlier times
            self.hist.push_back(Sample {
                t: s.t - 2.0 * slowest - f64::MIN_POSITIVE,
                w: s.w.clone(),
                landed: false,
            });
        }
        let cut = s.t - slowest;
        for w in &s.w {
            self.largest = fmax(self.largest, w.abs());
        }
        self.hist.push_back(s);
        self.corner(cx);
        while self.hist.len() > 3 && self.hist[1].t <= cut {
            self.hist.pop_front();
        }
    }

    fn on_breakpoint(&mut self, _cx: &StepCx) {
        if let Some(s) = self.hist.back_mut() {
            s.landed = true;
        }
    }

    fn breakpoints(&mut self, _cx: &StepCx, sink: &mut dyn FnMut(f64)) {
        for t in self.post.drain(..) {
            sink(t);
        }
    }

    fn trunc(&self, cx: &StepCx, st: [&[f64]; 4]) -> f64 {
        let n = self.n;
        let end = self.end();
        let l = Lte::new(cx);
        let top = st[0][2 * end];
        let tol = |r: usize| cx.run.reltol * top + cx.run.vntol * self.unit[r];
        let mut h = f64::INFINITY;
        let mut scratch = self.scratch.borrow_mut();
        let mut sum = vec![0.0; 2 * n];
        for to in 0..2 {
            sum.fill(0.0);
            let all = std::iter::once((0, &self.p))
                .chain(self.a.iter().map(|f| (0, f)))
                .chain(self.c.iter().map(|f| (n, f)));
            for (out, f) in all {
                let (k, np) = (f.bank.order(), f.bank.poles());
                scratch.resize(np, 0.0);
                for j in 0..n {
                    let at = to * end + f.first + j * k;
                    f.bank.errors(&l, st.map(|s| &s[at..at + k]), &mut scratch);
                    f.mag[j].add_to(&scratch, &mut sum[out..out + n]);
                }
            }
            for (r, e) in sum.iter().enumerate() {
                let t = l.step(*e, tol(r % n));
                if t.is_nan() {
                    return t;
                }
                h = fmin(h, t);
            }
        }
        // the far end interpolates the wave just sent: error of the chord, h^2/8 w''
        let k = self.hist.len();
        if let (false, Some(s), true) = (self.short, &self.pending, k >= 2) {
            let (a, b) = (&self.hist[k - 2], &self.hist[k - 1]);
            let (h1, h0) = (b.t - a.t, s.t - b.t);
            let finest = self.finest(cx);
            for (j, w) in s.w.iter().enumerate() {
                let bend = ((w - b.w[j]) / h0 - (b.w[j] - a.w[j]) / h1).abs();
                let e = 0.25 * bend * h0 * h0 / (h0 + h1);
                if e.is_nan() {
                    return e;
                }
                if e > 0.0 {
                    let t = h0 * (cx.run.trtol * tol(j % n) / e).sqrt();
                    h = fmin(h, fmax(t, finest));
                }
            }
        }
        h
    }

    fn max_step(&self, cx: &StepCx, st: [&[f64]; 4]) -> f64 {
        if self.short || !matches!(self.phase, Phase::Tran | Phase::TranOp) {
            return f64::INFINITY;
        }
        let shortest = self.delays[0];
        let top = st[0][2 * self.end()];
        let tol = |r: usize| AHEAD * (cx.run.reltol * top + cx.run.vntol * self.unit[r]);
        // while the waves are quiet the look ahead would go through all points of a delay
        let most = fmin(shortest, cx.out_of_reach());
        fmax(self.ahead(cx.t, most, tol), self.finest(cx))
    }

    fn longest_delay(&self) -> f64 {
        self.delays.iter().fold(0.0, |a, &d| fmax(a, d))
    }
}

//! Poles acting on an input wave: the time-domain states of every element that is given by a sum
//! of partial fractions (S-parameter models; filters of lossy lines).
//!
//! **Equation.** For each pole `x' = p x + u(t)`, and the element's output is `D u + sum_k R_k x_k`
//! (plus the conjugate term for a pair). [`PoleBank`] holds the poles and the numbers of one step;
//! the states belong to the caller (state slots of the core), one slice of [`PoleBank::order`]
//! values per input wave.
//!
//! **Rule.** The run's own integration rule, so that a model of an RLC network gives
//! the values of the network itself, step by step:
//!
//! ```text
//! BE      x' = ag0 (x0 - x1)
//! trap    x' = ag0 (x0 - x1) - ag1 x1',   x1' = p x1 + u1
//! Gear    x' = ag0 x0 + ag1 x1 + ag2 x2
//! ```
//!
//! solved for the new point:
//! `x0 = [A1 x1 + A2 x2 + g w u1] + g u0`, `g = 1 / (ag0 - p)`, `w = ag1` for trap, else 0. The
//! bracket is known when the step starts ([`PoleBank::history`]); `u0` is added when it is known
//! ([`PoleBank::finish`]): after the solution for the wave at a port, at once for a delayed wave.
//! With `ag = 0` (DC phases) this is the steady state `x = -u / p`.
//!
//! **Exact rule** ([`PoleBank::exact`], S-parameter models). The solution of the equation
//! for an input that is linear over the step, with `z = p h`:
//!
//! ```text
//! x0 = e^z x1 + h b u1 + h a u0,   a = (e^z - 1 - z) / z^2,   b = (z e^z - e^z + 1) / z^2
//! ```
//!
//! (variation of constants; "first-order hold" of sampled systems). The run's rule turns a wave of
//! frequency `w` too slowly, by `X = (w h)^2 / 12` of its phase: a few tenths of a percent in a
//! short part, but a wave that makes 27 turns inside the network comes out late by a good part of
//! an edge. Here only the input is approximated, once, however long the wave stays inside. The price
//! is loss: the straight lines take `X` of the wave away (module [`crate::smodel`]), so this rule is
//! for long networks only.
//!
//! At order 1 both step with BE: the core takes order 1 where a solution may jump (an ideal switch,
//! a vertical edge, a `uic` start), and `u1` is then the value before the jump. The straight line
//! from it would leave `h / 2` times the jump in every state; BE has `u0` alone. (A constant input
//! `u0` with the exact `e^z` is as accurate, but its `D + sum R x` is the step response of the
//! element, which can overshoot 1; that of BE cannot.)
//!
//! **Order of the states** of one input: the real poles, then the real parts of all pairs, then
//! their imaginary parts, each in the order the poles were given. [`PoleBank::coefficients`] brings
//! residues into the same order, so that an output is one dot product (`fs_sparam::linalg::dot`).
//!
//! **Error test.** Per state, not per output: while a pulse is inside a line its poles cancel at
//! the ports, and a test there sees nothing ([`PoleBank::errors`]).

use fs_ir::Method;
use fs_libm::{exp, sincos};
use fs_sparam::C64;
use fs_sparam::rational::Rational;

use crate::api::StepCx;

/// SPICE's LTE factors by order (the core's `TRAP_FACTOR` / `GEAR_FACTOR`).
const TRAP_FACTOR: [f64; 2] = [0.5, 0.08333333333];
const GEAR_FACTOR: [f64; 2] = [0.5, 0.2222222222];
/// The core's `LTE_ROUNDOFF_K` (G20).
const ROUNDOFF_K: f64 = 8.0;

/// `e^z` and the `a`, `b` of the exact rule (module docs).
pub(crate) fn linear_input(z: C64) -> [C64; 3] {
    let mul = |a: C64, b: C64| C64::new(a.re * b.re - a.im * b.im, a.re * b.im + a.im * b.re);
    let (sin, cos) = sincos(z.im);
    let size = exp(z.re);
    let e = C64::new(size * cos, size * sin);
    let q = z.re * z.re + z.im * z.im;
    if q < 0.25 {
        // the closed forms cancel: sum z^k / (k + 2)!, sum (k + 1) z^k / (k + 2)!
        let (mut a, mut b) = (C64::new(0.0, 0.0), C64::new(0.0, 0.0));
        let mut t = C64::new(0.5, 0.0);
        for k in 0..14 {
            let k = f64::from(k);
            a = C64::new(a.re + t.re, a.im + t.im);
            b = C64::new(b.re + (k + 1.0) * t.re, b.im + (k + 1.0) * t.im);
            t = mul(t, C64::new(z.re / (k + 3.0), z.im / (k + 3.0)));
        }
        return [e, a, b];
    }
    let i = C64::new(z.re / q, -z.im / q);
    let i2 = mul(i, i);
    let ze = mul(z, e);
    let a = mul(C64::new(e.re - 1.0 - z.re, e.im - z.im), i2);
    let b = mul(C64::new(ze.re - e.re + 1.0, ze.im - e.im), i2);
    [e, a, b]
}

/// A set of poles with the numbers of the current step; see the module docs.
#[derive(Clone, Debug)]
pub struct PoleBank {
    /// Number of real poles and of pairs.
    nr: usize,
    np: usize,
    /// Real and imaginary part per pole, the real ones first.
    re: Vec<f64>,
    im: Vec<f64>,
    /// Row of [`Rational::coef`] of each state.
    row: Vec<usize>,
    /// The exact rule instead of the run's.
    exact: bool,
    /// Method, order, `ag` and (exact rule) the step the numbers below belong to.
    key: Option<(Method, u32, [u64; 4])>,
    /// `g` in the order of the states.
    gain: Vec<f64>,
    /// `A1`, `A2`: real and imaginary part per pole.
    a1: [Vec<f64>; 2],
    a2: [Vec<f64>; 2],
    /// `A2` is used (Gear, order 2).
    two: bool,
    w: f64,
    /// Exact rule: `h b`, in the order of the states; empty in a BE step and in a DC phase.
    past: Vec<f64>,
}

impl PoleBank {
    /// `poles`: real ones (`im = 0`) and the upper one of each pair, all with `re < 0`.
    pub fn new(poles: &[C64]) -> PoleBank {
        let (mut re, mut im) = (Vec::new(), Vec::new());
        let (mut row, mut upper) = (Vec::new(), Vec::new());
        let mut k = 0;
        for p in poles {
            if p.im == 0.0 {
                re.push(p.re);
                im.push(0.0);
                row.push(k);
                k += 1;
            } else {
                upper.push((*p, k));
                k += 2;
            }
        }
        let (nr, np) = (re.len(), upper.len());
        for (p, _) in &upper {
            re.push(p.re);
            im.push(p.im);
        }
        row.extend(upper.iter().map(|u| u.1));
        row.extend(upper.iter().map(|u| u.1 + 1));
        let z = vec![0.0; nr + np];
        PoleBank {
            nr,
            np,
            re,
            im,
            row,
            exact: false,
            key: None,
            gain: vec![0.0; nr + 2 * np],
            a1: [z.clone(), z.clone()],
            a2: [z.clone(), z],
            two: false,
            w: 0.0,
            past: Vec::new(),
        }
    }

    /// As [`PoleBank::new`], with the exact rule for every method, at order 1 BE.
    pub fn exact(poles: &[C64]) -> PoleBank {
        PoleBank {
            exact: true,
            ..PoleBank::new(poles)
        }
    }

    /// Number of states per input wave.
    pub fn order(&self) -> usize {
        self.nr + 2 * self.np
    }

    /// Number of poles, a pair counted once: the length of [`PoleBank::errors`].
    pub fn poles(&self) -> usize {
        self.nr + self.np
    }

    /// The coefficients of function `e` of a model with these poles, times `scale`: `out` such
    /// that `dot(out, x)` is its output, `mag` the size of the residue per pole (`|R|`, `2 |R|` for
    /// a pair) for the error test.
    pub fn coefficients(&self, m: &Rational, e: usize, scale: f64) -> (Vec<f64>, Vec<f64>) {
        let at = |row: usize| scale * m.coef[row * m.m() + e];
        let mut c: Vec<f64> = self.row.iter().map(|&k| at(k)).collect();
        let (nr, np) = (self.nr, self.np);
        // R x + conj(R x) = 2 (Re R Re x - Im R Im x)
        for k in 0..np {
            c[nr + k] *= 2.0;
            c[nr + np + k] *= -2.0;
        }
        let mut mag: Vec<f64> = c[..nr].iter().map(|v| v.abs()).collect();
        for k in 0..np {
            let (a, b) = (c[nr + k], c[nr + np + k]);
            mag.push((a * a + b * b).sqrt());
        }
        (c, mag)
    }

    /// Prepares the numbers of the step `cx` (all-zero `ag`: the steady state). `true` if they
    /// changed.
    pub fn set_step(&mut self, cx: &StepCx) -> bool {
        self.set(cx, cx.order, [cx.ag[0], cx.ag[1], cx.ag[2]])
    }

    /// As [`PoleBank::set_step`] with BE, whatever the run's order.
    pub fn set_be(&mut self, cx: &StepCx) -> bool {
        self.set(cx, 1, [1.0 / cx.h, -1.0 / cx.h, 0.0])
    }

    fn set(&mut self, cx: &StepCx, order: u32, ag: [f64; 3]) -> bool {
        let h = if self.exact { cx.h } else { 0.0 };
        let key = (cx.method, order, [ag[0], ag[1], ag[2], h].map(f64::to_bits));
        if self.key == Some(key) {
            return false;
        }
        self.key = Some(key);
        self.past.clear();
        if self.exact && order >= 2 && ag[0] != 0.0 {
            self.set_exact(h);
            return true;
        }
        let trap = cx.method != Method::Gear && order >= 2 && ag[0] != 0.0;
        self.two = cx.method == Method::Gear && order >= 2 && ag[0] != 0.0;
        self.w = if trap { ag[1] } else { 0.0 };
        let (nr, np) = (self.nr, self.np);
        for k in 0..nr + np {
            let (pr, pi) = (self.re[k], self.im[k]);
            // g = 1 / (ag0 - p)
            let d = ag[0] - pr;
            let q = d * d + pi * pi;
            let (gr, gi) = (d / q, pi / q);
            self.gain[k] = gr;
            if k >= nr {
                self.gain[k + np] = gi;
            }
            if trap {
                // (ag0 + ag1 p) g
                let (br, bi) = (ag[0] + ag[1] * pr, ag[1] * pi);
                self.a1[0][k] = br * gr - bi * gi;
                self.a1[1][k] = br * gi + bi * gr;
            } else {
                self.a1[0][k] = -ag[1] * gr;
                self.a1[1][k] = -ag[1] * gi;
                self.a2[0][k] = -ag[2] * gr;
                self.a2[1][k] = -ag[2] * gi;
            }
        }
        true
    }

    fn set_exact(&mut self, h: f64) {
        let (nr, np) = (self.nr, self.np);
        (self.two, self.w) = (false, 0.0);
        self.past.resize(nr + 2 * np, 0.0);
        for k in 0..nr + np {
            let [e, a, b] = linear_input(C64::new(self.re[k] * h, self.im[k] * h));
            (self.a1[0][k], self.a1[1][k]) = (e.re, e.im);
            (self.gain[k], self.past[k]) = (h * a.re, h * b.re);
            if k >= nr {
                (self.gain[k + np], self.past[k + np]) = (h * a.im, h * b.im);
            }
        }
    }

    /// The response of the states to `u0 = 1`; `D + dot(coefficients, gain)` is the element's
    /// output per input in this step (the run's rule: its transfer function at `s = ag0`).
    pub fn gain(&self) -> &[f64] {
        &self.gain
    }

    /// `out` = the part of the new states that is known when the step starts: `x1`, `x2` = the
    /// states at the last two accepted points, `u1` the input at the last one.
    pub fn history(&self, x1: &[f64], x2: &[f64], u1: f64, out: &mut [f64]) {
        let (nr, np, n) = (self.nr, self.np, self.order());
        assert!(x1.len() == n && x2.len() == n && out.len() == n);
        fn turn(a: &[Vec<f64>; 2], nr: usize, np: usize, x: &[f64], add: bool, out: &mut [f64]) {
            let (ar, ai) = (&a[0], &a[1]);
            for (o, (a, x)) in out.iter_mut().zip(ar[..nr].iter().zip(x)) {
                *o = if add { *o + a * x } else { a * x };
            }
            let (or, oi) = out[nr..].split_at_mut(np);
            let (xr, xi) = x[nr..].split_at(np);
            let (ar, ai) = (&ar[nr..nr + np], &ai[nr..nr + np]);
            let (or, oi) = (&mut or[..np], &mut oi[..np]);
            let (xr, xi) = (&xr[..np], &xi[..np]);
            for k in 0..np {
                let (r, i) = (ar[k] * xr[k] - ai[k] * xi[k], ar[k] * xi[k] + ai[k] * xr[k]);
                (or[k], oi[k]) = if add { (or[k] + r, oi[k] + i) } else { (r, i) };
            }
        }
        turn(&self.a1, nr, np, x1, false, out);
        if self.two {
            turn(&self.a2, nr, np, x2, true, out);
        }
        for (x, g) in out.iter_mut().zip(&self.past) {
            *x += g * u1;
        }
        if self.w != 0.0 {
            self.finish_in_place(self.w * u1, out);
        }
    }

    /// The new states `x0 = hist + g u0`.
    pub fn finish(&self, hist: &[f64], u0: f64, x0: &mut [f64]) {
        assert!(hist.len() == self.gain.len() && x0.len() == hist.len());
        for (x, (h, g)) in x0.iter_mut().zip(hist.iter().zip(&self.gain)) {
            *x = h + g * u0;
        }
    }

    fn finish_in_place(&self, u: f64, x: &mut [f64]) {
        for (x, g) in x.iter_mut().zip(&self.gain) {
            *x += g * u;
        }
    }

    /// Per pole the size of the divided difference of its state, `x` = the states at the new and
    /// the last three points, damped by `1 / |1 - p h / order|`: an error made in `x'` moves a
    /// state by `g`, not by `1/ag0`, so a pole much faster than the step does not limit it.
    /// `e += sum_k mag_k out_k` over all inputs is the error of an output ([`Lte::step`]).
    ///
    /// The exact rule keeps this test, the estimate of the error the run's rule would make. (Steps
    /// from the curvature of the port waves alone are fewer, but a stub then came out worse than its
    /// ordinary parts.)
    pub fn errors(&self, l: &Lte, x: [&[f64]; 4], out: &mut [f64]) {
        if l.ord == 2 {
            self.errors_of::<true>(l, x, out);
        } else {
            self.errors_of::<false>(l, x, out);
        }
    }

    /// `TWO`: order 2. Plain loops over slices of one length, so that they run on vectors.
    fn errors_of<const TWO: bool>(&self, l: &Lte, x: [&[f64]; 4], out: &mut [f64]) {
        let (nr, np) = (self.nr, self.np);
        let s = l.h / f64::from(l.ord);
        let (real, pairs) = out[..nr + np].split_at_mut(nr);
        let [x0, x1, x2, x3] = x.map(|x| &x[..nr]);
        let re = &self.re[..nr];
        for k in 0..nr {
            let d = l.difference::<TWO>([x0[k], x1[k], x2[k], x3[k]]);
            real[k] = d.abs() / (1.0 - re[k] * s);
        }
        let [r0, r1, r2, r3] = x.map(|x| &x[nr..][..np]);
        let [i0, i1, i2, i3] = x.map(|x| &x[nr + np..][..np]);
        let (re, im) = (&self.re[nr..][..np], &self.im[nr..][..np]);
        let pairs = &mut pairs[..np];
        for k in 0..np {
            let a = l.difference::<TWO>([r0[k], r1[k], r2[k], r3[k]]);
            let b = l.difference::<TWO>([i0[k], i1[k], i2[k], i3[k]]);
            let (d, q) = (1.0 - re[k] * s, im[k] * s);
            pairs[k] = ((a * a + b * b) / (d * d + q * q)).sqrt();
        }
    }

    /// The swing `|p x + u| / |p| = |x'| / |p|` of the states `x` of one input `u`, per pole: the
    /// amplitude of a mode that rings, 0 in a steady state.
    pub fn swings(&self, x: &[f64], u: f64, out: &mut [f64]) {
        let (nr, np) = (self.nr, self.np);
        for (k, o) in out[..nr].iter_mut().enumerate() {
            *o = (x[k] + u / self.re[k]).abs();
        }
        for (k, o) in out[nr..nr + np].iter_mut().enumerate() {
            let k = nr + k;
            let (a, b) = (x[k], x[k + np]);
            let (re, im) = (self.re[k], self.im[k]);
            let (c, d) = (re * a - im * b + u, re * b + im * a);
            *o = ((c * c + d * d) / (re * re + im * im)).sqrt();
        }
    }
}

/// The numbers of one truncation error test: divided differences over the step and the points
/// before it, as in the core.
#[derive(Clone, Copy, Debug)]
pub struct Lte {
    /// 1 or 2.
    ord: u8,
    h: f64,
    /// Reciprocals of the step sums of each difference order.
    r: [[f64; 3]; 3],
    factor: f64,
    /// Rounding error of the difference per unit state (G20).
    noise: f64,
    trtol: f64,
}

impl Lte {
    pub fn new(cx: &StepCx) -> Lte {
        let ord = if cx.order >= 2 { 2usize } else { 1 };
        let dt = &cx.delta_old;
        let mut r = [[0.0; 3]; 3];
        for i in 0..=ord {
            r[0][i] = 1.0 / dt[i];
        }
        r[1][0] = 1.0 / (dt[0] + dt[1]);
        let s = if ord == 1 {
            2.0 * (r[0][0] + r[0][1]) * r[1][0]
        } else {
            r[1][1] = 1.0 / (dt[1] + dt[2]);
            r[2][0] = 1.0 / (dt[0] + dt[1] + dt[2]);
            2.0 * r[2][0] * (r[1][0] * (r[0][0] + r[0][1]) + r[1][1] * (r[0][1] + r[0][2]))
        };
        let factor = match cx.method {
            Method::Gear => GEAR_FACTOR,
            _ => TRAP_FACTOR,
        }[ord - 1];
        Lte {
            ord: ord as u8,
            h: dt[0],
            r,
            factor,
            noise: ROUNDOFF_K * f64::EPSILON * s,
            trtol: cx.run.trtol,
        }
    }

    /// Divided difference of order `ord + 1`; 0 when it is rounding noise.
    #[inline(always)]
    fn difference<const TWO: bool>(&self, q: [f64; 4]) -> f64 {
        let r = &self.r;
        let a = (q[0] - q[1]) * r[0][0];
        let b = (q[1] - q[2]) * r[0][1];
        let mut d = (a - b) * r[1][0];
        let mut m = q[0].abs() + q[1].abs() + q[2].abs();
        if TWO {
            let c = (q[2] - q[3]) * r[0][2];
            d = (d - (b - c) * r[1][1]) * r[2][0];
            m += q[3].abs();
        }
        if d.abs() <= self.noise * m { 0.0 } else { d }
    }

    /// The longest step for the error sum `e` of an output wave with the tolerance `tol` (volts):
    /// the core's charge form, `r = trtol tol / h / (factor e)`, `r` or its root by order.
    pub fn step(&self, e: f64, tol: f64) -> f64 {
        let e = self.factor * e;
        if e.is_nan() {
            return f64::NAN;
        }
        if e == 0.0 {
            return f64::INFINITY;
        }
        let r = self.trtol * tol / self.h / e;
        if self.ord == 1 { r } else { r.sqrt() }
    }
}

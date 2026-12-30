//! Time-domain model of a uniform lossy line: the delays taken out, the rest rational.
//!
//! In *modal* coordinates
//! (`V = W v`, `I = W^-T i`, `v = a + b`, `i = a - b`, real reference 1) the two ends `1` and `2`
//! are mirror images:
//!
//! ```text
//! b1 = P(s) a1 + sum_g A_g(s) e^(-s T_g) w2          (and 1 <-> 2)
//! w1 =      a1 + sum_g C_g(s) e^(-s T_g) w2
//! ```
//!
//! `w` is the wave that travels. The line itself has `P = gamma`, `A = (1 - gamma^2) H`,
//! `C = -gamma H` with `gamma = (1 - yc)(1 + yc)^-1` and the propagation `H` of `w`; a high pass on
//! `C` moves the echoes of low frequencies into `P` and `A`, where they are smooth. Even and odd
//! part of the terminal behaviour are
//!
//! ```text
//! Se = P + A (1 - C)^-1,    So = P - A (1 + C)^-1
//! ```
//!
//! linear in the residues of `P` and `A`: one least-squares problem on what the terminals see
//! ([`fit`]), and a passivity correction like the one of [`crate::passive`] ([`passive`]).
//!
//! Sources: method of characteristics with the delay taken out, S. Grivet-Talocia et al., IEEE
//! Trans. Advanced Packaging 27, 2004; one delay for modes of similar speed, J. Cervantes et al.,
//! IPST 2019; poles from the modes, residues from the whole matrix, A. Morched et al., IEEE Trans.
//! Power Delivery 14, 1999; even and odd part of a line, B. Gustavsen, A. Semlyen, "folded line equivalent",
//! IEEE Trans. Power Delivery 24, 2009.

mod eig;
pub mod file;
mod large;
mod passive;
#[cfg(test)]
mod tests;

pub use passive::Correction;

use crate::C64;
use crate::dense::{Lu, ZERO, abs, add, finite, identity, matmul, mul, neg, scale, sub, svd};
use crate::linalg::{Mat, dot, each, least_squares_many};
use crate::line::uniform_line;
use crate::rational::{Rational, Samples, basis, basis_at_zero, log_grid, order, relocate};
use crate::work;

/// Points per decade of the frequency grid.
const PER_DECADE: f64 = 30.0;
/// The grid starts this factor below the lowest corner frequency of the line.
const BELOW: f64 = 1e-3;
/// A total series resistance (shunt conductance) relative to the reference below this does not
/// extend the grid downwards.
const LOSS_FLOOR: f64 = 1e-5;
/// Neighbouring modes whose phases differ by less than this at the top share one delay.
const SHARED: f64 = 2.0;
/// The same where that gives no passive model: poles stand for the rest of the delays of the modes that
/// share one, and above the band such a part grows (to 3.6 with 2 rad). Skin effect hides that, a constant
/// resistance does not.
const APART: f64 = 0.25;
/// Below this phase of the slowest mode at the top of the band the model has no delay at all. Such a
/// model overshoots when an ideal switch makes an edge faster than the band: by 50 % of the step at
/// 3 rad.
const SHORT: f64 = 1.0;
const MAX_ORDER: usize = 32;
const MAX_ORDER_C: usize = 14;
const ROUNDS: usize = 8;
/// Up to so many delays, states of one end times conductors and unknowns of one row the joint problem is
/// factorized as a whole; a larger model takes the way of [`large`].
pub const MAX_GROUPS: usize = 8;
pub const MAX_STATES: usize = 2000;
/// The cost of a factorization grows with the square of the unknowns, once per conductor.
pub const MAX_UNKNOWNS: usize = 1000;
/// A model above these limits first gives poles back until the search for one of its functions would end
/// above this many times the target. Beyond it the error of the whole passes 1e-2, and the model stays as
/// large as it is.
const LOOSEST: f64 = 8.0;
/// A model with an error up to this many times the target can be used.
const USABLE: f64 = 10.0;
/// With several delays the joint problem holds on to the residues of the parts with this weight,
/// relative to the size of each function: where the delays cannot be told apart it would else give
/// the parts large opposite residues.
const RIDGE: f64 = 1e-2;
/// Most fits.
const MAX_FITS: usize = 4;
/// A line without leakage or resistance at 0 Hz has a norm of `S(0)` of 1, and next to 0 Hz a fit then has
/// no room for its error. So `S(0)` keeps this distance to 1 in the fit and gets it back afterwards
/// ([`without_margin`]); as it is it would be a leakage of `2^20` times the impedance of the line.
const DC_MARGIN: f64 = 1.0 / (1u64 << 20) as f64;
/// Smallest deviation from the DC value that sets the weight of an error.
const WEIGHT_FLOOR: f64 = 0.03;

/// Impedance (ohm/m) and admittance (S/m) at an angular frequency >= 0, `n x n` row-major.
pub type Law<'a> = &'a dyn Fn(f64, &mut [C64], &mut [C64]);

/// A uniform line of `n` conductors and a reference.
pub struct Line<'a> {
    pub n: usize,
    pub len: f64,
    pub law: Law<'a>,
    /// L (H/m) and C (F/m) at high frequency, positive definite.
    pub l: &'a [f64],
    pub c: &'a [f64],
    /// A line without inductance (`l` is not used): no wave travels, so it has no delay and no
    /// natural reference. The form without a delay is taken with this resistance (ohm) as the
    /// reference of every conductor.
    pub reference: Option<f64>,
}

/// The model (module docs). All matrices `n x n` row-major, the functions of the [`Rational`]s are
/// their entries.
#[derive(Clone, Debug, PartialEq)]
pub struct Model {
    pub n: usize,
    /// `V = W v` and `W^-1` (`i = W' I`, `I = W^-T i`).
    pub w: Vec<f64>,
    pub w_inv: Vec<f64>,
    /// The delays (s), rising; one entry 0 for a short line.
    pub delays: Vec<f64>,
    pub p: Rational,
    pub a: Vec<Rational>,
    /// `C_g`, without constant terms; order 0 = nothing.
    pub c: Vec<Rational>,
}

/// What the fit found, for the log.
#[derive(Clone, Debug, PartialEq)]
pub struct Report {
    /// Largest error of `Se`, `So` on the grid and between its points.
    pub error: f64,
    /// Frequency (rad/s) of it.
    pub at: f64,
    /// Attenuation (Np) and phase delay (s) of the modes at the top of the band, fastest first.
    pub modes: Vec<(f64, f64)>,
    /// The band (rad/s) of the fit.
    pub band: (f64, f64),
    pub passivity: Correction,
    /// Number of fits (a correction that costs accuracy asks for a closer one).
    pub fits: usize,
}

/// Why there is no model.
#[derive(Clone, Debug, PartialEq)]
pub enum Error {
    /// L or C is not positive definite, or a value is not finite.
    Data,
    /// The eigenvalues of `z y` were not found at this frequency (rad/s).
    Modes(f64),
    /// There is a good model already and a closer one takes too long. [`fit`] never ends with this.
    Enough,
}

// ------------------------------------------------------------------ the line, exactly

/// Real coordinates in which L and C at high frequency are both `diag(tau)`, and `tau` (s/m),
/// rising. `L = K K'`, `K' C K = U d U'`, `W = K U d^(-1/4)`, `tau = sqrt(d)`.
fn modal(n: usize, l: &[f64], c: &[f64]) -> Option<(Vec<f64>, Vec<f64>, Vec<f64>)> {
    // Cholesky, lower
    let mut k = vec![0.0; n * n];
    for i in 0..n {
        for j in 0..=i {
            let mut s = l[i * n + j];
            for q in 0..j {
                s -= k[i * n + q] * k[j * n + q];
            }
            if i > j {
                k[i * n + j] = s / k[j * n + j];
            } else if s > 0.0 && s.is_finite() {
                k[i * n + i] = s.sqrt();
            } else {
                return None;
            }
        }
    }
    let k: Vec<C64> = k.into_iter().map(|v| C64::new(v, 0.0)).collect();
    let c: Vec<C64> = c.iter().map(|v| C64::new(*v, 0.0)).collect();
    let kt = crate::dense::transpose(n, &k);
    let d = svd(n, &matmul(n, &matmul(n, &kt, &c), &k))?;
    let mut o: Vec<usize> = (0..n).collect();
    o.sort_by(|a, b| d.s[*a].total_cmp(&d.s[*b]).then(a.cmp(b)));
    if !(d.s[o[0]] > 0.0 && d.s[o[n - 1]].is_finite()) {
        return None;
    }
    let mut u = vec![ZERO; n * n];
    let mut tau = Vec::with_capacity(n);
    for (j, q) in o.iter().enumerate() {
        let v = &d.v[q * n..(q + 1) * n];
        let mut top = 0;
        for i in 1..n {
            if v[i].re.abs() > v[top].re.abs() {
                top = i;
            }
        }
        let sign = if v[top].re < 0.0 { -1.0 } else { 1.0 };
        for i in 0..n {
            u[i * n + j] = scale(v[i], sign);
        }
        tau.push(d.s[*q].sqrt());
    }
    let mut w = matmul(n, &k, &u);
    for row in w.chunks_mut(n) {
        for (x, t) in row.iter_mut().zip(&tau) {
            *x = scale(*x, 1.0 / t.sqrt());
        }
    }
    let inv = Lu::new(n, &equal_rows(n, &w)?.0)?.solve(&equal_rows(n, &w)?.1);
    let re = |m: Vec<C64>| m.into_iter().map(|v| v.re).collect::<Vec<f64>>();
    Some((re(w), re(inv), tau))
}

/// `m` with every row divided by its largest entry, and the diagonal matrix of the factors.
fn equal_rows(n: usize, m: &[C64]) -> Option<(Vec<C64>, Vec<C64>)> {
    let mut a = m.to_vec();
    let mut b = vec![ZERO; n * n];
    for i in 0..n {
        let mut top = 0.0;
        for v in &m[i * n..(i + 1) * n] {
            if v.re.abs() > top {
                top = v.re.abs();
            }
        }
        if !(top > 0.0) {
            return None;
        }
        for v in &mut a[i * n..(i + 1) * n] {
            *v = scale(*v, 1.0 / top);
        }
        b[i * n + i] = C64::new(1.0 / top, 0.0);
    }
    Some((a, b))
}

/// The line in modal coordinates.
struct Exact<'a> {
    line: &'a Line<'a>,
    w: Vec<C64>,
    w_inv: Vec<C64>,
}

/// `gamma l` of the modes and the matrices around them at one frequency.
struct Modes {
    gl: Vec<C64>,
    /// Eigenvectors (columns) of `z y` and their inverse.
    t: Vec<C64>,
    ti: Vec<C64>,
    y: Vec<C64>,
}

impl Exact<'_> {
    fn zy(&self, w: f64) -> (Vec<C64>, Vec<C64>) {
        let n = self.line.n;
        let (mut z, mut y) = (vec![ZERO; n * n], vec![ZERO; n * n]);
        (self.line.law)(w, &mut z, &mut y);
        let t = |m: &[C64]| crate::dense::transpose(n, m);
        let z = matmul(n, &matmul(n, &self.w_inv, &z), &t(&self.w_inv));
        let y = matmul(n, &matmul(n, &t(&self.w), &y), &self.w);
        (z, y)
    }

    /// `(Se, So)`.
    fn ends(&self, w: f64) -> Option<(Vec<C64>, Vec<C64>)> {
        let n = self.line.n;
        let (z, y) = self.zy(w);
        let s = uniform_line(n, &z, &y, self.line.len, 1.0)?;
        let one = identity(n);
        let e = one.iter().zip(&s.rho_e).map(|(i, r)| sub(*i, *r)).collect();
        let o = one.iter().zip(&s.rho_o).map(|(i, r)| sub(*r, *i)).collect();
        Some((e, o))
    }

    fn modes(&self, w: f64) -> Option<Modes> {
        let n = self.line.n;
        let (z, y) = self.zy(w);
        let e = eig::eigen(n, &matmul(n, &z, &y))?;
        let gl = e.values.iter();
        let gl = gl.map(|v| scale(eig::sqrt(*v), self.line.len)).collect();
        let ti = Lu::new(n, &e.vectors)?.solve(&identity(n));
        Some(Modes {
            gl,
            t: e.vectors,
            ti,
            y,
        })
    }
}

impl Modes {
    fn permute(&mut self, n: usize, from: &[usize]) {
        let old = (self.gl.clone(), self.t.clone(), self.ti.clone());
        for (j, &q) in from.iter().enumerate() {
            self.gl[j] = old.0[q];
            for i in 0..n {
                self.t[i * n + j] = old.1[i * n + q];
                self.ti[j * n + i] = old.2[q * n + i];
            }
        }
    }

    /// `T diag(d) T^-1` over the modes `of`.
    fn function(&self, n: usize, of: &[usize], d: impl Fn(C64) -> C64) -> Vec<C64> {
        let mut m = vec![ZERO; n * n];
        for &q in of {
            let v = d(self.gl[q]);
            for i in 0..n {
                let x = mul(self.t[i * n + q], v);
                for j in 0..n {
                    m[i * n + j] = add(m[i * n + j], mul(x, self.ti[q * n + j]));
                }
            }
        }
        m
    }
}

/// For every column of `m` (magnitudes) the row with the largest entry that is still free, the
/// columns in the order `cols`.
fn assign(n: usize, m: &[f64], cols: &[usize]) -> Vec<usize> {
    let mut used = vec![false; n];
    let mut from = vec![0; n];
    for &j in cols {
        let mut best: Option<usize> = None;
        for i in 0..n {
            if !used[i] && best.is_none_or(|b| m[i * n + j] > m[b * n + j]) {
                best = Some(i);
            }
        }
        if let Some(b) = best {
            used[b] = true;
            from[j] = b;
        }
    }
    from
}

// ------------------------------------------------------------------ the model

fn none(n: usize) -> Rational {
    Rational {
        poles: Vec::new(),
        coef: Vec::new(),
        d: vec![0.0; n * n],
    }
}

fn unit(theta: f64) -> C64 {
    C64::new(fs_libm::cos(theta), fs_libm::sin(theta))
}

/// `(1 + s m)^-1`.
fn feedback(n: usize, m: &[C64], s: f64) -> Option<Vec<C64>> {
    let one = identity(n);
    let x: Vec<C64> = one
        .iter()
        .zip(m)
        .map(|(i, m)| add(*i, scale(*m, s)))
        .collect();
    Some(Lu::new(n, &x)?.solve(&one))
}

impl Model {
    pub fn is_short(&self) -> bool {
        self.delays[0] == 0.0
    }

    /// The model of `m` equal lines in parallel: the same waves, all impedances divided by `m`.
    pub fn parallel(&self, m: f64) -> Model {
        let k = m.sqrt();
        let mut model = self.clone();
        model.w.iter_mut().for_each(|v| *v /= k);
        model.w_inv.iter_mut().for_each(|v| *v *= k);
        model
    }

    /// States of one end: of `P`, all `A`, all `C`.
    pub fn states(&self) -> usize {
        let all = self.a.iter().chain(&self.c);
        self.p.order() + all.map(Rational::order).sum::<usize>()
    }

    /// `e^(-j w T_g)`.
    fn turns(&self, w: f64) -> Vec<C64> {
        self.delays.iter().map(|t| unit(-w * t)).collect()
    }

    /// `sum_g f_g(j w) z_g`.
    fn delayed(&self, f: &[Rational], w: f64, z: &[C64]) -> Vec<C64> {
        let mut m = vec![ZERO; self.n * self.n];
        for (f, z) in f.iter().zip(z) {
            for (m, v) in m.iter_mut().zip(f.eval(w)) {
                *m = add(*m, mul(v, *z));
            }
        }
        m
    }

    /// `(1 - C)^-1` and `(1 + C)^-1`; NaN where they do not exist.
    pub fn echoes(&self, w: f64) -> (Vec<C64>, Vec<C64>) {
        self.echoes_at(w, &self.turns(w))
    }

    /// [`Model::echoes`] with `z_g` instead of `e^(-j w T_g)`.
    fn echoes_at(&self, w: f64, z: &[C64]) -> (Vec<C64>, Vec<C64>) {
        let n = self.n;
        if self.c.iter().all(|c| c.order() == 0) {
            return (identity(n), identity(n));
        }
        let c = self.delayed(&self.c, w, z);
        let nan = || vec![C64::new(f64::NAN, f64::NAN); n * n];
        (
            feedback(n, &c, -1.0).unwrap_or_else(nan),
            feedback(n, &c, 1.0).unwrap_or_else(nan),
        )
    }

    /// `(Se, So)` at `s = j w`.
    pub fn ends(&self, w: f64) -> (Vec<C64>, Vec<C64>) {
        self.ends_at(w, &self.turns(w))
    }

    /// The leakage at 0 Hz of a model that kept some of its margin ([`without_margin`]): the resistance to ground over
    /// the impedance of the line. `None`: it adds none, or less than `10^-9`.
    pub fn leak(&self) -> Option<f64> {
        let (e, o) = self.ends(0.0);
        let norm = |s: &[C64]| crate::dense::largest_singular_value(self.n, s);
        let (e, o) = (norm(&e), norm(&o));
        let least = 1.0 - if e > o { e } else { o };
        (least > 1e-9 && least < 1.5 * DC_MARGIN).then(|| 1.0 / least)
    }

    /// [`Model::ends`] with `z_g` instead of `e^(-j w T_g)`.
    fn ends_at(&self, w: f64, z: &[C64]) -> (Vec<C64>, Vec<C64>) {
        let n = self.n;
        let (kp, km) = self.echoes_at(w, z);
        let a = self.delayed(&self.a, w, z);
        let p = self.p.eval(w);
        let with = |k: &[C64], s: f64| -> Vec<C64> {
            let m = matmul(n, &a, k);
            p.iter().zip(m).map(|(p, m)| add(*p, scale(m, s))).collect()
        };
        (with(&kp, 1.0), with(&km, -1.0))
    }
}

/// The unknowns of the least-squares problem and of the correction, per row `i` of the matrices
/// and column `j`: the coefficients of `P`, of `A_0`, `A_1`, .., then the constants of `A_1`, ...
/// The constants of `P` and `A_0` follow from the values at `w = 0`.
struct Unknowns {
    /// Values of the basis at 0.
    p0: Vec<f64>,
    a0: Vec<Vec<f64>>,
}

impl Unknowns {
    fn new(m: &Model) -> Unknowns {
        Unknowns {
            p0: basis_at_zero(&m.p.poles),
            a0: m.a.iter().map(|a| basis_at_zero(&a.poles)).collect(),
        }
    }

    fn len(&self) -> usize {
        self.p0.len() + self.a0.iter().map(Vec::len).sum::<usize>() + self.a0.len() - 1
    }

    /// The scalar factor of every unknown at `w`: first those of `P` (they act on the unit
    /// matrix), then those of `A` (they act on `(1 - C)^-1`, or minus `(1 + C)^-1`). `turns` = `z_g`
    /// in place of `e^(-j w T_g)`.
    fn row(&self, m: &Model, w: f64, turns: &[C64]) -> Vec<C64> {
        let mut out = Vec::with_capacity(self.len());
        let mut phi = Vec::new();
        basis(w, &m.p.poles, &mut phi);
        out.extend(
            phi.iter()
                .zip(&self.p0)
                .map(|(v, z)| C64::new(v.re - z, v.im)),
        );
        let first = turns[0];
        for ((a, z), e) in m.a.iter().zip(&self.a0).zip(turns) {
            basis(w, &a.poles, &mut phi);
            for (v, z) in phi.iter().zip(z) {
                out.push(sub(mul(*v, *e), scale(first, *z)));
            }
        }
        out.extend(turns[1..].iter().map(|e| sub(*e, first)));
        out
    }

    /// Adds `x[u](i, j)` to the coefficients; the values at 0 stay.
    fn apply(&self, m: &mut Model, x: impl Fn(usize, usize) -> f64) {
        let nn = m.n * m.n;
        let mut u = 0;
        let mut add = |f: &mut Rational, zero: &[f64], d: &mut [f64]| {
            for (k, z) in zero.iter().enumerate() {
                for (e, d) in d.iter_mut().enumerate() {
                    let v = x(u, e);
                    f.coef[k * nn + e] += v;
                    *d -= z * v;
                }
                u += 1;
            }
        };
        let mut dp = vec![0.0; nn];
        add(&mut m.p, &self.p0, &mut dp);
        let mut da = vec![0.0; nn];
        for (a, z) in m.a.iter_mut().zip(&self.a0) {
            add(a, z, &mut da);
        }
        for a in &mut m.a[1..] {
            for (e, d) in a.d.iter_mut().enumerate() {
                let v = x(u, e);
                *d += v;
                da[e] -= v;
            }
            u += 1;
        }
        for (d, v) in m.p.d.iter_mut().zip(dp) {
            *d += v;
        }
        for (d, v) in m.a[0].d.iter_mut().zip(da) {
            *d += v;
        }
    }
}

// ------------------------------------------------------------------ the fit

/// `count` damped pole pairs, spaced evenly on a logarithmic axis from `lo` over the band.
fn start(w: &[f64], lo: f64, count: usize) -> Vec<C64> {
    let hi = 0.7 * w[w.len() - 1];
    let mut g = Vec::new();
    if count == 1 {
        g.push(lo);
    } else {
        log_grid(lo, hi, count, &mut g);
    }
    g.into_iter().map(|x| C64::new(-0.7 * x, 0.7 * x)).collect()
}

/// Smooth functions need no sharp poles and none outside the band: sizes are limited to
/// `0.2 w_first .. 8 w_last`, `|re p| >= 0.02 |p|`, and equal ones are moved apart.
fn clamp(poles: &[C64], w: &[f64]) -> Vec<C64> {
    let (lo, hi) = (0.2 * w[0], 8.0 * w[w.len() - 1]);
    let mut out: Vec<C64> = Vec::with_capacity(poles.len());
    for p in poles {
        let a = abs(*p);
        let k = if a < lo {
            lo / a
        } else if a > hi {
            hi / a
        } else {
            1.0
        };
        let (re, im) = (-p.re * k, p.im * k);
        let least = 0.02 * a * k;
        out.push(C64::new(-(if re > least { re } else { least }), im));
    }
    out.sort_by(|a, b| {
        abs(*a)
            .total_cmp(&abs(*b))
            .then(a.im.total_cmp(&b.im))
            .then(a.re.total_cmp(&b.re))
    });
    for i in 1..out.len() {
        let d = abs(sub(out[i], out[i - 1]));
        if d < 1e-3 * abs(out[i]) {
            out[i] = scale(out[i], 1.05);
        }
    }
    out
}

/// How much the values count, for data that is not on the logarithmic grid of [`prepare`]
/// ([`file`]).
struct Weights {
    /// Per value of `gamma` and `h`: how well it is known. Counts in the fit of C and its error.
    trust: Vec<f64>,
    /// Per frequency: its share of the logarithmic axis. Counts in every least-squares problem, not
    /// in the errors.
    density: Vec<f64>,
}

/// Coefficients for given poles and the largest error; `weight`: in the problem per value, and in
/// the error, else 1.
fn coefficients(
    w: &[f64],
    f: &[C64],
    weight: Option<(&[f64], &[f64])>,
    poles: &[C64],
    constant: bool,
) -> (Rational, f64) {
    if let Some((weight, trust)) = weight {
        return weighted(w, f, (weight, trust), poles, constant);
    }
    let (kk, n) = (w.len(), order(poles));
    let m = f.len() / kk;
    let cols = n + usize::from(constant);
    let mut a = Mat::zeros(2 * kk, cols);
    let mut b = Mat::zeros(2 * kk, m);
    let mut phi = Vec::new();
    for (k, w) in w.iter().enumerate() {
        basis(*w, poles, &mut phi);
        for (j, v) in phi.iter().enumerate() {
            a.col_mut(j)[k] = v.re;
            a.col_mut(j)[kk + k] = v.im;
        }
        if constant {
            a.col_mut(n)[k] = 1.0;
        }
        for e in 0..m {
            b.col_mut(e)[k] = f[k * m + e].re;
            b.col_mut(e)[kk + k] = f[k * m + e].im;
        }
    }
    let x = least_squares_many(a, b);
    let mut r = Rational {
        poles: poles.to_vec(),
        coef: vec![0.0; n * m],
        d: vec![0.0; m],
    };
    for e in 0..m {
        for j in 0..n {
            r.coef[j * m + e] = x.at(j, e);
        }
        if constant {
            r.d[e] = x.at(n, e);
        }
    }
    let mut top = 0.0;
    for (w, f) in w.iter().zip(f.chunks(m)) {
        for (v, f) in r.eval(*w).iter().zip(f) {
            let d = abs(sub(*v, *f));
            if d > top || d.is_nan() {
                top = d;
            }
        }
    }
    (r, top)
}

/// [`coefficients`] with weights: every function has a problem of its own.
fn weighted(
    w: &[f64],
    f: &[C64],
    (weight, trust): (&[f64], &[f64]),
    poles: &[C64],
    constant: bool,
) -> (Rational, f64) {
    let (kk, n) = (w.len(), order(poles));
    let m = f.len() / kk;
    let mut r = Rational {
        poles: poles.to_vec(),
        coef: vec![0.0; n * m],
        d: vec![0.0; m],
    };
    let mut top = 0.0;
    for e in 0..m {
        let one = |x: &[C64]| -> Vec<C64> { x.iter().skip(e).step_by(m).copied().collect() };
        let wt: Vec<f64> = weight.iter().skip(e).step_by(m).copied().collect();
        let f = one(f);
        // the off-diagonal entries of the modes of a pair ([`file`]): the coefficients stay 0
        if f.iter().all(|f| f.re == 0.0 && f.im == 0.0) {
            continue;
        }
        let cols = n + usize::from(constant);
        let mut a = Mat::zeros(2 * kk, cols);
        let mut b = Mat::zeros(2 * kk, 1);
        let mut phi = Vec::new();
        for (k, w) in w.iter().enumerate() {
            basis(*w, poles, &mut phi);
            for (j, v) in phi.iter().enumerate() {
                a.col_mut(j)[k] = wt[k] * v.re;
                a.col_mut(j)[kk + k] = wt[k] * v.im;
            }
            if constant {
                a.col_mut(n)[k] = wt[k];
            }
            b.a[k] = wt[k] * f[k].re;
            b.a[kk + k] = wt[k] * f[k].im;
        }
        let x = least_squares_many(a, b);
        for j in 0..n {
            r.coef[j * m + e] = x.at(j, 0);
        }
        if constant {
            r.d[e] = x.at(n, 0);
        }
    }
    for (k, w) in w.iter().enumerate() {
        for (e, v) in r.eval(*w).iter().enumerate() {
            let d = trust[k * m + e] * abs(sub(*v, f[k * m + e]));
            if d > top || d.is_nan() {
                top = d;
            }
        }
    }
    (r, top)
}

/// Common poles for smooth functions: every order 2, 4, .. starts afresh from evenly spaced damped
/// pairs, up to [`ROUNDS`] relocations, the best round counts; ends at `target`, at `max_order`, or
/// when four orders brought less than 30 %.
fn smooth(
    w: &[f64],
    f: &[C64],
    weights: Option<(&[f64], &[f64])>,
    lowest: f64,
    target: f64,
    constant: bool,
    max_order: usize,
) -> Rational {
    let mut all = search(w, f, weights, lowest, target, constant, max_order);
    all.pop().expect("at least one").1
}

/// The search of [`smooth`]: every order that was at least 20 % better than all before it, with its
/// error; the last one is the result. Without any the function has no poles.
fn search(
    w: &[f64],
    f: &[C64],
    weights: Option<(&[f64], &[f64])>,
    lowest: f64,
    target: f64,
    constant: bool,
    max_order: usize,
) -> Vec<(f64, Rational)> {
    // in the problems the share of the logarithmic axis counts too
    let both = weights.map(|(trust, density)| {
        let per = f.len() / w.len();
        let mut v = trust.to_vec();
        for (v, d) in v.chunks_mut(per).zip(density) {
            for v in v {
                *v *= d;
            }
        }
        v
    });
    let used = (both.as_deref()).zip(weights.map(|w| w.0));
    let weight = both.clone().unwrap_or_else(|| vec![1.0; f.len()]);
    let samples = Samples {
        w,
        f,
        weight: &weight,
        at_zero: None,
        floor: &[],
        sums: &[],
    };
    let mut best: Vec<(f64, Rational)> = Vec::new();
    let mut errors: Vec<f64> = Vec::new();
    for pairs in 1..=max_order / 2 {
        let mut p = start(w, lowest, pairs);
        let mut own: Option<(f64, Rational)> = None;
        for _ in 0..ROUNDS {
            if work::over() {
                break;
            }
            let q = clamp(&relocate(&samples, p.clone(), 1), w);
            let same = q == p;
            p = q;
            let (r, e) = coefficients(w, f, used, &p, constant);
            if own.as_ref().is_none_or(|o| e < o.0) {
                own = Some((e, r));
            }
            if e < target || same {
                break;
            }
        }
        let Some(own) = own else { break };
        errors.push(own.0);
        if best.last().is_none_or(|b| own.0 < 0.8 * b.0) {
            best.push(own);
        }
        let now = best.last().map_or(f64::INFINITY, |b| b.0);
        if now < target {
            break;
        }
        let k = errors.len();
        if k > 4 && errors[..k - 3].iter().all(|e| now > 0.7 * e) {
            break;
        }
    }
    if best.is_empty() {
        let (r, e) = coefficients(w, f, used, &[], constant);
        best.push((e, r));
    }
    best
}

/// Everything about the line the fits need, computed once.
struct Data {
    n: usize,
    w: Vec<f64>,
    se: Vec<Vec<C64>>,
    so: Vec<Vec<C64>>,
    /// `Se(0)`, `So(0)`, scaled to a norm of at most 1, or by `1 - DC_MARGIN` ([`bounded`]).
    se0: Vec<f64>,
    so0: Vec<f64>,
    delays: Vec<f64>,
    short: bool,
    gamma: Vec<Vec<C64>>,
    /// `[g][k]`: `H_g e^(+s T_g)`.
    h: Vec<Vec<Vec<C64>>>,
    /// The modes of each delay, where the poles of `A` come from blocks ([`once`]); else empty.
    members: Vec<Vec<usize>>,
    weights: Option<Weights>,
    /// Size of the lowest start poles.
    lowest: f64,
    max_order: usize,
}

fn combine(a: &[C64], b: &[C64], s: f64) -> Vec<C64> {
    a.iter()
        .zip(b)
        .map(|(a, b)| add(*a, scale(*b, s)))
        .collect()
}

fn flat(m: Vec<Vec<C64>>) -> Vec<C64> {
    m.into_iter().flatten().collect()
}

/// Is a model large with these numbers of poles: `basis` functions of `P` and `A` with `groups` delays,
/// and `echo` poles of `C`?
fn is_large(n: usize, groups: usize, basis: usize, echo: usize) -> bool {
    let unknowns = (basis + groups - 1) * n;
    let states = (basis + echo) * n;
    groups > MAX_GROUPS || unknowns > MAX_UNKNOWNS || states > MAX_STATES
}

/// What [`fit_once`] may do about the size of a model.
#[derive(Clone, Copy)]
struct Room {
    /// A large model gives poles back up to this error.
    loosest: f64,
    /// If that is not enough it stays large, else [`Error::Enough`].
    large: bool,
    /// It also stays large with a greater error than this after giving poles back.
    enough: f64,
}

/// One fit to `target`, without a correction and of any size.
fn once(d: &Data, w_m: (&[f64], &[f64]), target: f64) -> Option<Model> {
    Some(fit_once(d, w_m, target, None).ok()?.0)
}

/// [`once`], and whether the model is large. With `room`, as long as it is large, that part of `A` goes
/// back to a lower order which then has the smallest error, up to the error `loosest`, and `P` when no
/// part can. The joint problem makes up for the missing poles of `A`, less so for those of `P`.
///
/// If the model misses the line by more than what is enough, the echoes are taken by blocks ([`fit_parts`]).
fn fit_once(
    d: &Data,
    w_m: (&[f64], &[f64]),
    target: f64,
    room: Option<Room>,
) -> Result<(Model, bool), Error> {
    let enough = room.map_or(f64::INFINITY, |r| r.enough);
    let first = fit_parts(d, w_m, target, room, false)?;
    if d.members.len() < 2 || !enough.is_finite() {
        return Ok(first);
    }
    let missed = on_grid(d, &first.0);
    if missed <= enough {
        return Ok(first);
    }
    match fit_parts(d, w_m, target, room, true) {
        Ok(second) if on_grid(d, &second.0) < missed => Ok(second),
        _ => Ok(first),
    }
}

/// One fit. `blocks`: how the echoes are shared among the delays. Usually the part `C_g` belongs to the
/// modes of the delay `g`. With many conductors some modes come so close that they change places
/// over the band; then these parts have steps, although their sum is smooth, and no poles follow them. Then
/// `C_g` is the block of the sum in the modal coordinates of high frequencies, as `A_g` always is.
fn fit_parts(
    d: &Data,
    w_m: (&[f64], &[f64]),
    target: f64,
    room: Option<Room>,
    blocks: bool,
) -> Result<(Model, bool), Error> {
    let n = d.n;
    let nn = n * n;
    let groups = d.delays.len();
    let kk = d.w.len();
    let half = |k: usize, s: f64| -> Vec<C64> {
        let m = combine(&d.se[k], &d.so[k], s);
        m.into_iter().map(|v| scale(v, 0.5)).collect()
    };
    let mut m = Model {
        n,
        w: w_m.0.to_vec(),
        w_inv: w_m.1.to_vec(),
        delays: d.delays.clone(),
        p: none(n),
        a: vec![none(n); groups],
        c: vec![none(n); groups],
    };
    // C first; everything else is defined with the C of the model
    if !d.short {
        let corner = 1.0 / d.delays[0];
        for g in 0..groups {
            let f = flat(
                (0..kk)
                    .map(|k| {
                        // (s / (s + 1/T))^2
                        let q = crate::dense::div(C64::new(0.0, d.w[k]), C64::new(corner, d.w[k]));
                        let q = neg(mul(q, q));
                        let m = if blocks {
                            let mut sum = vec![ZERO; nn];
                            for (h, t) in d.h[..].iter().zip(&d.delays) {
                                let e = unit(d.w[k] * (d.delays[g] - t));
                                for (s, h) in sum.iter_mut().zip(&h[k]) {
                                    *s = add(*s, mul(*h, e));
                                }
                            }
                            let all = matmul(n, &d.gamma[k], &sum);
                            let mut m = vec![ZERO; nn];
                            for i in &d.members[g] {
                                for j in &d.members[g] {
                                    m[i * n + j] = all[i * n + j];
                                }
                            }
                            m
                        } else {
                            matmul(n, &d.gamma[k], &d.h[g][k])
                        };
                        m.into_iter().map(|v| mul(v, q)).collect()
                    })
                    .collect(),
            );
            if f.iter().all(|v| abs(*v) < 0.05 * target) {
                continue;
            }
            let most = if blocks || d.max_order < MAX_ORDER_C {
                d.max_order
            } else {
                MAX_ORDER_C
            };
            m.c[g] = smooth(
                &d.w,
                &f,
                d.weights.as_ref().map(|w| (&w.trust[..], &w.density[..])),
                d.lowest,
                0.3 * target,
                false,
                most,
            );
        }
    }
    let mut p = Vec::with_capacity(kk);
    let mut a = vec![Vec::with_capacity(kk); groups];
    let apart = !d.short && d.members.len() > 1;
    for k in 0..kk {
        let (s11, s21) = (half(k, 1.0), half(k, -1.0));
        if d.short {
            p.push(s11);
            a[0].push(s21);
            continue;
        }
        let c = m.delayed(&m.c, d.w[k], &m.turns(d.w[k]));
        p.push(combine(&s11, &matmul(n, &s21, &c), -1.0));
        let one = identity(n);
        let mut rest = matmul(n, &s21, &combine(&one, &matmul(n, &c, &c), -1.0));
        if apart {
            // The eigenvectors turn where R = w L, far below the band that counts. All turns are 1
            // there, so the parts of the delays need no such functions, and no poles follow them.
            // Their sum is smooth, and so is its block of the modes of each delay.
            for ((a, of), t) in a.iter_mut().zip(&d.members).zip(&d.delays) {
                let e = unit(d.w[k] * t);
                let row = |i: usize| of.iter().map(move |j| i * n + j);
                let all = of.iter().flat_map(|i| row(*i));
                a.push(all.map(|at| mul(rest[at], e)).collect());
            }
            continue;
        }
        let q = combine(&one, &matmul(n, &d.gamma[k], &d.gamma[k]), -1.0);
        for (g, a) in a.iter_mut().enumerate() {
            let own = matmul(n, &q, &d.h[g][k]);
            let e = unit(-d.w[k] * d.delays[g]);
            for (r, v) in rest.iter_mut().zip(&own) {
                *r = sub(*r, mul(*v, e));
            }
            a.push(own);
        }
        // what the high pass took from C goes to the fastest group
        let e = unit(d.w[k] * d.delays[0]);
        for (v, r) in a[0][k].iter_mut().zip(rest) {
            *v = add(*v, mul(r, e));
        }
    }
    let known = vec![1.0; kk * nn];
    let shapes = |f: Vec<Vec<C64>>| {
        search(
            &d.w,
            &flat(f),
            d.weights.as_ref().map(|w| (&known[..], &w.density[..])),
            d.lowest,
            0.5 * target,
            true,
            d.max_order,
        )
    };
    // `P` first, then the parts of `A`
    let p = shapes(p);
    let mut found: Vec<Vec<(f64, Rational)>> = vec![p];
    found.extend(a.into_iter().map(&shapes));
    let mut large = false;
    // all poles, if some were given back
    let mut all: Option<Vec<Vec<(f64, Rational)>>> = None;
    let mut enough = f64::INFINITY;
    if let Some(Room {
        loosest,
        large: stay,
        enough: most,
    }) = room
    {
        enough = most;
        let count = |f: &[Vec<(f64, Rational)>]| f.iter().map(Vec::len).sum::<usize>();
        let whole = found.clone();
        let echo = m.c.iter().map(|c| order(&c.poles)).sum();
        let last = |f: &Vec<(f64, Rational)>| f.last().map_or(0, |f| order(&f.1.poles));
        while is_large(n, groups, found.iter().map(last).sum(), echo) {
            // fewer poles make no fewer delays
            if groups > MAX_GROUPS {
                large = true;
                break;
            }
            let mut back: Option<(f64, usize)> = None;
            for (g, f) in found.iter().enumerate().skip(1) {
                if let [.., (e, _), _] = f[..]
                    && e < loosest
                    && back.is_none_or(|b| e < b.0)
                {
                    back = Some((e, g));
                }
            }
            if let ([.., (e, _), _], None) = (&found[0][..], back)
                && *e < loosest
            {
                back = Some((*e, 0));
            }
            let Some((_, g)) = back else {
                large = true;
                break;
            };
            found[g].pop();
        }
        if large && !stay {
            return Err(Error::Enough);
        }
        if large {
            found = whole;
        } else if stay && count(&found) < count(&whole) {
            all = Some(whole);
        }
    }
    let ridge = if apart { RIDGE } else { 0.0 };
    let mut model = assemble(d, &m, found, apart)?;
    if let Some(all) = all {
        // the other way of the solution takes little time: are the poles that are left enough?
        work::add(large::work(d, Unknowns::new(&model).len()));
        let mut quick = model.clone();
        large::solve(d, &mut quick, ridge);
        if !(on_grid(d, &quick) <= enough) {
            large = true;
            model = assemble(d, &m, all, apart)?;
        }
    }
    let mut m = model;
    let nu = Unknowns::new(&m).len();
    let cost = if large {
        large::work(d, nu)
    } else {
        solve_work(d, nu)
    };
    if work::over() || !work::room(cost) {
        return Err(Error::Enough);
    }
    if large {
        large::solve(d, &mut m, ridge);
    } else {
        solve(d, &mut m, ridge);
    }
    Ok((m, large))
}

/// Largest error of `Se`, `So` at the points of the grid.
fn on_grid(d: &Data, m: &Model) -> f64 {
    let mut top = 0.0;
    for ((w, se), so) in d.w.iter().zip(&d.se).zip(&d.so) {
        let (a, b) = m.ends(*w);
        for (v, s) in a.iter().zip(se).chain(b.iter().zip(so)) {
            let e = abs(sub(*v, *s));
            if e > top || e.is_nan() {
                top = e;
            }
        }
    }
    top
}

/// The model with the `C` of `m` and the last functions of `found` for `P` and the parts of `A`, before the
/// joint problem of the residues; the values at 0 are exact. `apart`: every part belongs to the modes of
/// its delay.
fn assemble(
    d: &Data,
    m: &Model,
    found: Vec<Vec<(f64, Rational)>>,
    apart: bool,
) -> Result<Model, Error> {
    let n = d.n;
    let nn = n * n;
    let mut m = m.clone();
    let mut found = found.into_iter().filter_map(|mut f| Some(f.pop()?.1));
    m.p = found.next().ok_or(Error::Data)?;
    // all residues come from the joint problem; with several delays it only corrects those found here
    let empty = |r: Rational| Rational {
        coef: vec![0.0; order(&r.poles) * nn],
        d: vec![0.0; nn],
        poles: r.poles,
    };
    if apart {
        let place = |(r, of): (Rational, &Vec<usize>)| {
            let size = of.len() * of.len();
            let mut full = Rational {
                coef: vec![0.0; order(&r.poles) * nn],
                d: vec![0.0; nn],
                poles: r.poles,
            };
            for (e, (i, j)) in (of.iter())
                .flat_map(|i| of.iter().map(move |j| (i, j)))
                .enumerate()
            {
                for (to, from) in full.coef.chunks_mut(nn).zip(r.coef.chunks(size)) {
                    to[i * n + j] = from[e];
                }
                full.d[i * n + j] = r.d[e];
            }
            full
        };
        m.a = found.zip(&d.members).map(place).collect();
    } else {
        m.a = found.map(empty).collect();
        m.p = empty(m.p);
    }
    // the values at 0: Se(0) = P + A (1 - C)^-1, So(0) = P - A (1 + C)^-1
    let real = |m: &[f64]| m.iter().map(|v| C64::new(*v, 0.0)).collect::<Vec<C64>>();
    let (kp, km) = m.echoes(0.0);
    let sum = Lu::new(n, &combine(&kp, &km, 1.0))
        .ok_or(Error::Data)?
        .solve(&identity(n));
    let a_zero = matmul(n, &combine(&real(&d.se0), &real(&d.so0), -1.0), &sum);
    let p_zero = combine(&real(&d.se0), &matmul(n, &a_zero, &kp), -1.0);
    let re = |m: Vec<C64>| m.into_iter().map(|v| v.re).collect::<Vec<f64>>();
    let less = |a: &mut [f64], b: &[f64]| a.iter_mut().zip(b).for_each(|(a, b)| *a -= b);
    let (mut p_zero, mut a_zero) = (re(p_zero), re(a_zero));
    m.p.d.fill(0.0);
    less(&mut p_zero, &m.p.at_zero());
    m.a[0].d.fill(0.0);
    for a in &m.a {
        less(&mut a_zero, &a.at_zero());
    }
    m.p.d = p_zero;
    m.a[0].d = a_zero;
    Ok(m)
}

/// Operations of a fit with typical numbers: 65 basis functions in the end, one fit, checks for
/// 6 rounds of the correction. Within a factor of 2 for the first fit of 8 to 16 conductors; a fit
/// that has to be repeated takes more.
fn expected_work(d: &Data) -> f64 {
    let n = d.n as f64;
    let poles = 4e5 * n * n * (d.w.len() * (d.delays.len() + 1)) as f64;
    if is_large(d.n, d.delays.len(), 65, 0) {
        // measured with 9, 12, 16, 24 and 32 conductors: 0.9 to 1.7 times the time it takes; most of
        // it is the correction, which goes with the same numbers
        return 3.0 * poles + 2e7 * n * n * n;
    }
    poles + solve_work(d, 65) + 8.0 * 1e7 * n * n * n
}

/// Operations of [`solve`] with `nu` basis functions: one QR factorization per row of the matrices.
fn solve_work(d: &Data, nu: usize) -> f64 {
    let (n, cols) = (d.n as f64, (nu * d.n) as f64);
    n * 2.0 * cols * cols * (4.0 * d.w.len() as f64 * n - cols / 3.0)
}

/// The joint least-squares problem of the residues of `P` and `A`, one per row of the matrices.
fn solve(d: &Data, m: &mut Model, ridge: f64) {
    let n = d.n;
    let kk = d.w.len();
    let u = Unknowns::new(m);
    let nu = u.len();
    let np = u.p0.len();
    let rows: Vec<Vec<C64>> = d.w.iter().map(|w| u.row(m, *w, &m.turns(*w))).collect();
    let ks: Vec<(Vec<C64>, Vec<C64>)> = d.w.iter().map(|w| m.echoes(*w)).collect();
    // what is there already: the values at 0
    let base: Vec<(Vec<C64>, Vec<C64>)> = d.w.iter().map(|w| m.ends(*w)).collect();
    let cols = nu * n;
    if ridge == 0.0 && is_diagonal(d, m) {
        return solve_diagonal(d, m, &u, &rows, &ks, &base);
    }
    let flops = (n * 2 * 4 * kk * n) as f64 * (cols * cols) as f64;
    let x = each(n, flops, |i| {
        let size = 4 * kk * n;
        let more = if ridge > 0.0 { cols } else { 0 };
        let mut a = Mat::zeros(size + more, cols);
        let mut b = Mat::zeros(size + more, 1);
        for k in 0..kk {
            for (part, (want, zero)) in [(&d.se[k], &d.se0), (&d.so[k], &d.so0)]
                .into_iter()
                .enumerate()
            {
                let have = if part == 0 { &base[k].0 } else { &base[k].1 };
                let (echo, sign) = if part == 0 {
                    (&ks[k].0, 1.0)
                } else {
                    (&ks[k].1, -1.0)
                };
                for c in 0..n {
                    let s = want[i * n + c];
                    let wt = joint_weight(d, k, s, zero[i * n + c]);
                    let row = ((k * 2 + part) * n + c) * 2;
                    let e = sub(s, have[i * n + c]);
                    b.a[row] = wt * e.re;
                    b.a[row + 1] = wt * e.im;
                    for (q, phi) in rows[k].iter().enumerate() {
                        for j in 0..n {
                            let v = if q < np {
                                if j != c {
                                    continue;
                                }
                                *phi
                            } else {
                                scale(mul(*phi, echo[j * n + c]), sign)
                            };
                            let col = a.col_mut(q * n + j);
                            col[row] = wt * v.re;
                            col[row + 1] = wt * v.im;
                        }
                    }
                }
            }
        }
        for c in 0..more {
            let col = a.col_mut(c);
            col[size + c] = ridge * dot(&col[..size], &col[..size]).sqrt();
        }
        least_squares_many(a, b).a
    });
    u.apply(m, |q, e| x[e / n][q * n + e % n]);
}

/// Nothing but diagonals, exactly: the modes of a pair from a file. Then every mode is a problem of its own.
fn is_diagonal(d: &Data, m: &Model) -> bool {
    let n = d.n;
    let off = |k: usize| k / n != k % n;
    let none = |v: &[C64]| (0..n * n).all(|k| !off(k) || v[k].re == 0.0 && v[k].im == 0.0);
    let real = |v: &[f64]| (v.iter().enumerate()).all(|(k, v)| !off(k % (n * n)) || *v == 0.0);
    n > 1
        && d.se.iter().chain(&d.so).all(|v| none(v))
        && real(&d.se0)
        && real(&d.so0)
        && (m.c.iter()).all(|c| real(&c.coef) && real(&c.d))
}

/// Weight of an error of the entry `e` with the value `s` at the point `k` ([`solve`]).
fn joint_weight(d: &Data, k: usize, s: C64, zero: f64) -> f64 {
    let dev = abs(C64::new(s.re - zero, s.im));
    let dev = if dev > 1.0 { 1.0 } else { dev };
    let dev = if dev < WEIGHT_FLOOR {
        WEIGHT_FLOOR
    } else {
        dev
    };
    let share = d.weights.as_ref().map_or(1.0, |w| w.density[k]);
    1.0 / dev * share
}

type Pairs = [(Vec<C64>, Vec<C64>)];

/// [`solve`] for diagonal matrices ([`is_diagonal`]): one problem per mode, with `n` times fewer rows and
/// columns than the whole.
fn solve_diagonal(
    d: &Data,
    m: &mut Model,
    u: &Unknowns,
    rows: &[Vec<C64>],
    ks: &Pairs,
    base: &Pairs,
) {
    let (n, kk, nu, np) = (d.n, d.w.len(), u.len(), u.p0.len());
    let flops = (n * 2 * 4 * kk) as f64 * (nu * nu) as f64;
    let x = each(n, flops, |i| {
        let e = i * (n + 1);
        let mut a = Mat::zeros(4 * kk, nu);
        let mut b = Mat::zeros(4 * kk, 1);
        for k in 0..kk {
            let even = (&d.se[k], &d.se0, &base[k].0, &ks[k].0, 1.0);
            let odd = (&d.so[k], &d.so0, &base[k].1, &ks[k].1, -1.0);
            for (part, (want, zero, have, echo, sign)) in [even, odd].into_iter().enumerate() {
                let wt = joint_weight(d, k, want[e], zero[e]);
                let row = (k * 2 + part) * 2;
                let rest = sub(want[e], have[e]);
                b.a[row] = wt * rest.re;
                b.a[row + 1] = wt * rest.im;
                for (q, phi) in rows[k].iter().enumerate() {
                    let v = if q < np {
                        *phi
                    } else {
                        scale(mul(*phi, echo[e]), sign)
                    };
                    let col = a.col_mut(q);
                    col[row] = wt * v.re;
                    col[row + 1] = wt * v.im;
                }
            }
        }
        least_squares_many(a, b).a
    });
    u.apply(m, |q, e| if e / n == e % n { x[e / n][q] } else { 0.0 });
}

/// Largest error of `Se`, `So` on the grid and at the points between, and its frequency.
fn error(x: &Exact, d: &Data, m: &Model, w_max: f64) -> (f64, f64) {
    let mut top = (0.0, 0.0);
    let mut see = |w: f64, se: &[C64], so: &[C64]| {
        let (a, b) = m.ends(w);
        for (v, s) in a.iter().zip(se).chain(b.iter().zip(so)) {
            let e = abs(sub(*v, *s));
            if e > top.0 || e.is_nan() {
                top = (e, w);
            }
        }
    };
    for k in (0..d.w.len()).filter(|k| d.w[*k] <= w_max) {
        see(d.w[k], &d.se[k], &d.so[k]);
        if k > 0 {
            let w = (d.w[k - 1] * d.w[k]).sqrt();
            if let Some((se, so)) = x.ends(w) {
                see(w, &se, &so);
            }
        }
    }
    top
}

/// The samples of the line from `lo` to `top_w` (`own` = `l sqrt(LC)` of the modes) and attenuation
/// and phase delay of the modes at `top_w`. `short`: the form without a delay in any case. `finer` times as
/// many samples as usual, `shared` as for [`fit_line`].
fn prepare(
    x: &Exact,
    own: &[f64],
    lo: f64,
    top_w: f64,
    short: bool,
    finer: f64,
    shared: f64,
) -> Result<(Data, Vec<(f64, f64)>), Error> {
    let n = x.line.n;
    let len = x.line.len;
    let mut grid = Vec::new();
    let count = finer * PER_DECADE * fs_libm::log(top_w / lo) / std::f64::consts::LN_10;
    log_grid(lo, top_w, count.ceil() as usize, &mut grid);
    if let Some(v) = grid.last_mut() {
        *v = top_w;
    }
    let kk = grid.len();
    let (mut se, mut so) = (Vec::with_capacity(kk), Vec::with_capacity(kk));
    for w in &grid {
        let (e, o) = x.ends(*w).ok_or(Error::Data)?;
        if !e.iter().chain(&o).all(|v| finite(*v)) {
            return Err(Error::Data);
        }
        se.push(e);
        so.push(o);
    }
    let (e0, o0) = x.ends(0.0).ok_or(Error::Data)?;
    let inside = |m: Vec<C64>| -> Vec<f64> {
        let s = crate::dense::largest_singular_value(n, &m);
        let k = if s > 1.0 { 1.0 / s } else { 1.0 };
        m.into_iter().map(|v| k * v.re).collect()
    };
    let (se0, so0) = (inside(e0), inside(o0));
    // the modes, followed from the top of the band downwards
    let mut modes: Vec<Modes> = Vec::with_capacity(kk);
    for w in grid.iter().rev() {
        let mut m = x.modes(*w).ok_or(Error::Modes(*w))?;
        let from = match modes.last() {
            Some(above) => {
                let t = matmul(n, &m.ti, &above.t);
                let t: Vec<f64> = t.into_iter().map(abs).collect();
                assign(n, &t, &(0..n).collect::<Vec<_>>())
            }
            // the modal coordinates give the order at the top; the clearest column first
            None => {
                let t: Vec<f64> = crate::dense::transpose(n, &m.t)
                    .into_iter()
                    .map(abs)
                    .collect();
                let peak = |j: usize| {
                    let c = (0..n).map(|i| t[i * n + j]);
                    c.fold(0.0, |a: f64, b| if b > a { b } else { a })
                };
                let mut cols: Vec<usize> = (0..n).collect();
                cols.sort_by(|a, b| peak(*b).total_cmp(&peak(*a)).then(a.cmp(b)));
                assign(n, &t, &cols)
            }
        };
        m.permute(n, &from);
        modes.push(m);
    }
    modes.reverse();
    // delay: phase delay at the top less the lag that belongs to the loss, at least l sqrt(LC)
    let top = &modes[kk - 1].gl;
    let delay: Vec<f64> = (0..n)
        .map(|j| {
            let t = (top[j].im - top[j].re) / top_w;
            if t > own[j] { t } else { own[j] }
        })
        .collect();
    let mut o: Vec<usize> = (0..n).collect();
    o.sort_by(|a, b| delay[*a].total_cmp(&delay[*b]).then(a.cmp(b)));
    let short = short || top_w * delay[o[n - 1]] < SHORT;
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for &j in &o {
        match groups.last_mut() {
            Some(g) if short || (delay[j] - delay[g[0]]) * top_w < shared => g.push(j),
            _ => groups.push(vec![j]),
        }
    }
    let delays: Vec<f64> = groups
        .iter()
        .map(|g| if short { 0.0 } else { delay[g[0]] })
        .collect();
    let mut gamma = Vec::new();
    let mut h = vec![Vec::with_capacity(kk); groups.len()];
    if !short {
        for (k, m) in modes.iter().enumerate() {
            let one = identity(n);
            // yc = y (z y)^-1/2 = y l T diag(1 / gamma l) T^-1
            let all: Vec<usize> = (0..n).collect();
            let inv = m.function(n, &all, |g| crate::dense::div(C64::new(len, 0.0), g));
            let yc = matmul(n, &m.y, &inv);
            let plus = combine(&one, &yc, 1.0);
            let back = Lu::new(n, &plus)
                .ok_or(Error::Modes(grid[k]))?
                .solve(&identity(n));
            gamma.push(matmul(n, &combine(&one, &yc, -1.0), &back));
            for (q, (of, t)) in groups.iter().zip(&delays).enumerate() {
                let hv = m.function(n, of, |g| {
                    scale(unit(grid[k] * t - g.im), fs_libm::exp(-g.re))
                });
                h[q].push(matmul(n, &matmul(n, &plus, &hv), &back));
            }
        }
    }
    let list = o.iter().map(|j| (top[*j].re, top[*j].im / top_w)).collect();
    let data = Data {
        n,
        lowest: 10.0 * grid[0],
        w: grid,
        se,
        so,
        se0,
        so0,
        delays,
        short,
        gamma,
        h,
        members: if groups.len() > 1 { groups } else { Vec::new() },
        weights: None,
        max_order: MAX_ORDER,
    };
    Ok((data, list))
}

/// The model of `line` for signals up to the angular frequency `w_max`, with errors of `Se`, `So`
/// around `target` (1e-3).
///
/// A correction that raises the error above three times that of the plain fit and above the target
/// is repeated, up to three times: with a quarter of the target, or for a short line with twice the
/// band. The model with the smallest error is returned.
pub fn fit(line: &Line, w_max: f64, target: f64) -> Result<(Model, Report), Error> {
    fit_within(line, w_max, target, 0.0, &mut |_, _| ())
}

/// [`fit`]. Once there is a passive model with an error of at most ten times the target, no better one is
/// looked for beyond `limit` operations ([`work`]; 0 = no limit): a fit that takes longer always comes to
/// its end. `begin` is called before the long part starts, with the expected number of operations and the
/// number of delays.
pub fn fit_within(
    line: &Line,
    w_max: f64,
    target: f64,
    limit: f64,
    begin: &mut dyn FnMut(f64, usize),
) -> Result<(Model, Report), Error> {
    work::counted(0.0, || bounded(line, w_max, target, limit, begin))
}

/// [`fit_within`] without the count of the work. A line without leakage or resistance at 0 Hz keeps that in the
/// model. Where no passive model comes out of that, the modes that share a delay get one each
/// ([`APART`]), and then the fit has [`DC_MARGIN`], which is taken out of the result ([`without_margin`]).
fn bounded(
    line: &Line,
    w_max: f64,
    target: f64,
    limit: f64,
    begin: &mut dyn FnMut(f64, usize),
) -> Result<(Model, Report), Error> {
    let mut best = fit_line(line, w_max, target, limit, begin, false, SHARED);
    for (margin, shared) in [(false, APART), (true, SHARED), (true, APART)] {
        let again = match &best {
            Ok((m, r)) => !r.passivity.passive && (!margin || passive::lossless(m)),
            Err(_) => false,
        };
        if !again || work::over() {
            break;
        }
        let other = fit_line(line, w_max, target, limit, &mut |_, _| (), margin, shared);
        if matches!(&other, Ok((_, r)) if r.passivity.passive) {
            best = other;
        }
    }
    best
}

/// `margin`: with [`DC_MARGIN`]. Neighbouring modes less than `shared` apart at the top share one delay.
fn fit_line(
    line: &Line,
    w_max: f64,
    target: f64,
    limit: f64,
    begin: &mut dyn FnMut(f64, usize),
    margin: bool,
    shared: f64,
) -> Result<(Model, Report), Error> {
    let n = line.n;
    let (w, w_inv, tau) = match line.reference {
        Some(r) if r > 0.0 && r.is_finite() => {
            let q = r.sqrt();
            let one = |v: f64| {
                let at = |k: usize| if k / n == k % n { v } else { 0.0 };
                (0..n * n).map(at).collect()
            };
            (one(q), one(1.0 / q), vec![0.0; n])
        }
        Some(_) => return Err(Error::Data),
        None => modal(n, line.l, line.c).ok_or(Error::Data)?,
    };
    let real = |m: &[f64]| m.iter().map(|v| C64::new(*v, 0.0)).collect::<Vec<C64>>();
    let x = Exact {
        line,
        w: real(&w),
        w_inv: real(&w_inv),
    };
    let own: Vec<f64> = tau.iter().map(|t| t * line.len).collect();
    let (z0, y0) = x.zy(0.0);
    let slowest = if line.reference.is_some() {
        // the time constant R C l^2 of the slowest conductor
        let t = (0..n).map(|i| z0[i * n + i].re * x.w[0].re * x.w[0].re * line.c[i * n + i]);
        let t = t.fold(0.0, |a: f64, b| if b > a { b } else { a }) * line.len * line.len;
        if t > 0.0 { t } else { 1.0 / w_max }
    } else {
        own[n - 1]
    };
    if !(slowest > 0.0 && slowest.is_finite() && w_max > 0.0 && w_max.is_finite()) {
        return Err(Error::Data);
    }
    // grid: from below the lowest corner (1/T, R l/(Z T), 1/(R l/Z T) and the same with G)
    let mut corner = 1.0;
    for m in [&z0, &y0] {
        let mut k = 0.0;
        for v in m {
            let v = v.re.abs() * line.len;
            if v > k {
                k = v;
            }
        }
        if k > 0.0 {
            let k = if k < LOSS_FLOOR { LOSS_FLOOR } else { k };
            for v in [k, 1.0 / k] {
                if v < corner {
                    corner = v;
                }
            }
        }
    }
    let mut lo = BELOW * corner / slowest;
    if lo > 1e-3 * w_max {
        lo = 1e-3 * w_max;
    }
    let (mut data, mut modes) =
        prepare(&x, &own, lo, w_max, line.reference.is_some(), 1.0, shared)?;
    if data.delays.len() > MAX_GROUPS {
        // the unknowns grow with the delays: as many samples for each as with eight
        let finer = data.delays.len() as f64 / MAX_GROUPS as f64;
        (data, modes) = prepare(&x, &own, lo, w_max, false, finer, shared)?;
    }
    begin(expected_work(&data), data.delays.len());
    let one = |s: &[f64]| crate::dense::largest_singular_value(n, &real(s)) > 1.0 - DC_MARGIN;
    let edge = margin && (one(&data.se0) || one(&data.so0));
    let inside = |d: &mut Data| {
        if edge {
            for v in d.se0.iter_mut().chain(&mut d.so0) {
                *v *= 1.0 - DC_MARGIN;
            }
        }
    };
    inside(&mut data);
    let mut best: Option<(Model, Report)> = None;
    let mut best_large = false;
    let mut missed = false;
    let mut last: Option<Model> = None;
    let mut goal = target;
    for fits in 1..=MAX_FITS {
        // a closer fit with fewer poles is only worth it while there is no passive model
        let room = match &best {
            Some((_, r)) if r.passivity.passive => Room {
                loosest: 0.0,
                large: best_large,
                enough: f64::INFINITY,
            },
            _ => Room {
                loosest: LOOSEST * goal,
                large: true,
                enough: USABLE * target,
            },
        };
        let (plain, large) = match fit_once(&data, (&w, &w_inv), goal, Some(room)) {
            Ok(m) => m,
            Err(_) => break,
        };
        // the orders are at their limits: a closer target gives the same model again
        if !data.short && last.as_ref() == Some(&plain) {
            break;
        }
        last = Some(plain.clone());
        let before = error(&x, &data, &plain, w_max).0;
        let (m, passivity) = passive::enforce(&data, plain, large);
        if work::over() && !passivity.passive {
            break;
        }
        let (error, at) = error(&x, &data, &m, w_max);
        // one or two conductors are cheap, and without a leakage the room for a correction is small
        let (more, near) = if n <= 2 && passive::lossless(&m) {
            // one conductor that misses the target gets nearer with more poles
            missed |= n == 1 && before > target;
            (if missed { 0.0 } else { 1.1 }, 0.1 * target)
        } else {
            (3.0, target)
        };
        let changed = passivity.rounds > 0 || passivity.after != passivity.before;
        let costly = changed && !(passivity.passive && (error <= more * before || error <= near));
        let better = best.as_ref().is_none_or(|(_, b)| {
            (passivity.passive && !b.passivity.passive)
                || (passivity.passive == b.passivity.passive && error < b.error)
        });
        if better {
            let report = Report {
                error,
                at,
                modes: modes.clone(),
                band: (lo, w_max),
                passivity,
                fits,
            };
            best = Some((m, report));
            best_large = large;
        }
        if best
            .as_ref()
            .is_some_and(|(_, b)| b.passivity.passive && b.error <= USABLE * target)
        {
            work::end_at(limit);
        }
        if !costly || work::over() {
            break;
        }
        if data.short {
            // few poles leave the correction little choice: with a wider band it has more of them,
            // and the frequencies to be corrected move away from the band that counts
            let wide = w_max * (1u32 << fits) as f64;
            data = prepare(&x, &own, lo, wide, true, 1.0, shared)?.0;
            inside(&mut data);
        } else {
            goal *= 0.25;
        }
    }
    match best {
        Some(b) if edge => Ok(without_margin(&x, &data, b, best_large, target)),
        Some(b) => Ok(b),
        None => Err(Error::Data),
    }
}

/// What a correction is not tried for: the leakage left is `10^8` times the impedance of the line or more.
const LITTLE: f64 = 1e-8;
/// Rounds of that correction: where it helps, two to eight are enough. It also takes no more work than the
/// fit before it.
const FEW_ROUNDS: usize = 10;

/// Takes [`DC_MARGIN`] out of a passive model: `Se` and `So` are linear in `P` and `A`. The norm rises by the
/// margin at all frequencies. If it is above 1 then, by more than [`LITTLE`], there is another correction; what
/// is still above 1, mostly next to 0 Hz by some 1e-9, stays as margin ([`Model::leak`]).
fn without_margin(
    x: &Exact,
    data: &Data,
    (m, report): (Model, Report),
    large: bool,
    target: f64,
) -> (Model, Report) {
    if !report.passivity.passive {
        return (m, report);
    }
    let scaled = |m: &Model, k: f64| {
        let mut to = m.clone();
        for f in std::iter::once(&mut to.p).chain(&mut to.a) {
            f.coef.iter_mut().chain(&mut f.d).for_each(|v| *v *= k);
        }
        to
    };
    let mut to = scaled(&m, 1.0 / (1.0 - DC_MARGIN));
    let mut top = passive::top(data, &to, large);
    let mut rounds = 0;
    if top > 1.0 + LITTLE {
        let (other, c) = work::part(work::used(), || {
            passive::enforce_in(data, to.clone(), large, FEW_ROUNDS)
        });
        let e = error(x, data, &other, report.band.1).0;
        let less = if c.passive {
            c.after
        } else {
            passive::top(data, &other, large)
        };
        if less < top && (e <= 1.5 * report.error || e <= target) {
            (to, top, rounds) = (other, less, c.rounds);
        }
    }
    if !(top < 1.0 + 0.5 * DC_MARGIN) {
        return (m, report);
    }
    if top > 1.0 + passive::ROUNDING {
        // all singular values change by this factor; to the side of the rounding
        let k = (1.0 - passive::ROUNDING) / top;
        (to, top) = (scaled(&to, k), k * top);
    }
    let (error, at) = error(x, data, &to, report.band.1);
    let passivity = Correction {
        before: report.passivity.before,
        after: top,
        rounds: report.passivity.rounds + rounds,
        passive: true,
    };
    let report = Report {
        error,
        at,
        passivity,
        ..report
    };
    (to, report)
}

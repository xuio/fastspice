//! Passivity of a rational N-port model: `sigma_max(S(j w)) <= 1` at all frequencies.
//!
//! * [`near_crossings`]: the frequencies where a singular value may cross 1, from the eigenvalues of
//!   the Hamiltonian matrix, shifted and inverted (S. Boyd, V. Balakrishnan, P. Kabamba, "A bisection method for computing
//!   the H-infinity norm of a transfer matrix", Math. Control Signals Systems 2, 1989) or, for a
//!   symmetric model, of a product of half that size (A. Semlyen, B. Gustavsen, "A half-size
//!   singularity test matrix for fast and reliable passivity assessment of rational models", IEEE
//!   Trans. Power Delivery 24, 2009).
//! * [`check`]: samples, the crossings, the points between them, and then the proof of `proof.rs`.
//! * [`enforce`]: the smallest weighted change of the residues that makes the model passive; poles and
//!   `S(0)` stay (B. Gustavsen, A. Semlyen, "Enforcing passivity for admittance matrices approximated
//!   by rational functions", IEEE Trans. Power Systems 16, 2001; here for S-parameters, and as a convex
//!   problem).
//!
//! The functions of the [`Rational`] are the entries of S row by row, `m = P * P`.

use crate::C64;
use crate::change::{Metric, Pairs, Point, Row};
use crate::dense::{
    Lu, ZERO, conj, fma, identity, largest, largest_singular_value, mul, neg, norm, scale,
};
use crate::linalg::{Mat, axpy, each, eigenvalues, inverse_upper, norm2, qr};
use crate::planes::{Planes, retain};
use crate::proof::{prove, rounding};
use crate::rational::{Rational, Sum, basis, basis_at_zero, log_grid};
use crate::split::{self, Place, Problem, Split};
use crate::work;

/// Number of ports of a model whose functions are the entries of a square matrix.
fn ports(r: &Rational) -> usize {
    let p = r.m().isqrt();
    assert_eq!(p * p, r.m());
    p
}

fn real(m: &[f64]) -> Vec<C64> {
    m.iter().map(|x| C64::new(*x, 0.0)).collect()
}

/// Largest singular value of the model at `s = j w`.
pub fn sigma(r: &Rational, w: f64) -> f64 {
    norm(ports(r), &r.eval(w))
}

/// The largest singular value of `m` if it is at least `level`, else `None`. Below the level,
/// `level^2 I - M^H M` is positive definite, and a Cholesky factorization shows that much faster.
pub(crate) fn sigma_from(p: usize, m: &[C64], level: f64) -> Option<f64> {
    // the conjugate of the factor, column by column, with the reciprocals of its diagonal; a row at a time on
    // vectors, each entry with the terms in the order of `k`
    let mut l = vec![ZERO; p * p];
    let mut row = vec![ZERO; p];
    for i in 0..p {
        let row = &mut row[..=i];
        row.fill(ZERO);
        row[i] = C64::new(level * level, 0.0);
        for m in m.chunks_exact(p) {
            let a = neg(conj(m[i]));
            for (s, m) in row.iter_mut().zip(m) {
                *s = fma(a, *m, *s);
            }
        }
        for k in 0..i {
            let x = scale(row[k], l[k * p + k].re);
            let a = neg(x);
            for (s, l) in row[k + 1..i].iter_mut().zip(&l[k * p + k + 1..]) {
                *s = fma(a, *l, *s);
            }
            l[k * p + i] = conj(x);
            row[i] = fma(a, conj(x), row[i]);
        }
        if !(row[i].re > 0.0) {
            return Some(norm(p, m));
        }
        l[i * p + i] = C64::new(1.0 / row[i].re.sqrt(), 0.0);
    }
    None
}

/// Largest singular value at infinite frequency.
pub fn sigma_inf(r: &Rational) -> f64 {
    norm(ports(r), &real(&r.d))
}

fn symmetric(p: usize, m: &[f64]) -> bool {
    (0..p).all(|i| (0..i).all(|j| m[i * p + j] == m[j * p + i]))
}

/// `(A - t)^-1` for the states of one port at a shift `t` (real, no pole there), and what follows from it.
struct Shifted {
    /// The columns of the inverse: `[row, value]`, one entry for a real pole, two for a pair.
    inverse: Vec<Vec<(usize, f64)>>,
    /// `(A - t)^-1 b`.
    input: Vec<f64>,
    /// `C (A - t)^-1`, a block of `P * P` per state.
    output: Vec<Vec<f64>>,
    /// `S(t)`.
    value: Vec<f64>,
}

fn shifted(r: &Rational, t: f64) -> Shifted {
    let pp = r.m();
    let mut q = Shifted {
        inverse: Vec::new(),
        input: Vec::new(),
        output: Vec::new(),
        value: r.d.clone(),
    };
    for p in &r.poles {
        let k = q.input.len();
        let x = p.re - t;
        if p.im == 0.0 {
            q.inverse.push(vec![(k, 1.0 / x)]);
            q.input.push(1.0 / x);
        } else {
            // [x, y; -y, x]^-1, b = [2, 0]
            let d = x * x + p.im * p.im;
            let (x, y) = (x / d, p.im / d);
            q.inverse.push(vec![(k, x), (k + 1, y)]);
            q.inverse.push(vec![(k, -y), (k + 1, x)]);
            q.input.extend([2.0 * x, 2.0 * y]);
        }
    }
    let block = |k: usize| &r.coef[k * pp..(k + 1) * pp];
    for column in &q.inverse {
        let mut g = vec![0.0; pp];
        for (k, x) in column {
            axpy(*x, block(*k), &mut g);
        }
        q.output.push(g);
    }
    for (k, x) in q.input.iter().enumerate() {
        axpy(-x, block(k), &mut q.value);
    }
    q
}

/// `a b` of real `p * p` matrices.
fn product(p: usize, a: &[f64], b: &[f64]) -> Vec<f64> {
    let mut v = vec![0.0; p * p];
    for (v, a) in v.chunks_mut(p).zip(a.chunks(p)) {
        for (a, b) in a.iter().zip(b.chunks(p)) {
            axpy(*a, b, v);
        }
    }
    v
}

fn transposed(p: usize, a: &[f64]) -> Vec<f64> {
    (0..p * p).map(|k| a[k % p * p + k / p]).collect()
}

/// Eigenvalues this near to the axis count as a crossing (`|Re s| <= NEAR_AXIS |s|`). Two crossings close
/// together, and a singular value that only touches 1, are double eigenvalues: rounding moves them away
/// from the axis by the root of its size.
const NEAR_AXIS: f64 = 1e-2;

/// The angular frequencies > 0 where a singular value of `S(j w)` may cross 1, in rising order. `None` if
/// the eigenvalues cannot be found. The places are where to look, they prove nothing.
///
/// At a crossing `u = S(jw) v`, `v = S(jw)^H u`. With the states `x1` of `S` and `x2` of `S^T(-s)`
///
/// ```text
/// s x1 =  A x1 + B v,   u = C x1 + D v
/// s x2 = -A x2 - B u,   v = C' x2 + D^T u      (C' = C with every block transposed)
/// ```
///
/// Solved for `s x = H x` this takes the inverse of `1 - D^T D` (Boyd et al.). A corrected model has
/// singular values of D within 1e-5 of 1: the entries of H are then up to 1e12 times larger than the
/// eigenvalues looked for, which are lost in the rounding. So the matrix taken here is
/// `(H - a)^-1`, `a` real: with `s = a` in the equations the only inverse is that of `1 - S(a) S^T(-a)`,
/// and nothing is special about infinite frequency (eigenvalue 0). For a symmetric S the sum `x1 + x2`
/// alone has the eigenvalues `s^2` (Semlyen, Gustavsen), and `(H^2 - a^2)^-1` of half the size is taken.
pub fn near_crossings(r: &Rational) -> Option<Vec<f64>> {
    let p = ports(r);
    let n = r.order();
    let mut w: Vec<f64> = Vec::new();
    if n == 0 {
        return Some(w);
    }
    let sym = is_symmetric(r);
    let size = |x: &[f64]| x.iter().map(|x| x * x).sum::<f64>().sqrt();
    let (mut low, mut top) = (f64::INFINITY, 0.0);
    for q in &r.poles {
        let a = fs_libm::hypot(q.re, q.im);
        low = if a < low { a } else { low };
        top = if a > top { a } else { top };
    }
    // between the poles, nearer to the upper ones; of a few such shifts the one whose inverse is smallest
    let middle = ((low / top).sqrt()).sqrt() * top;
    let mut best: Option<(f64, f64, Shifted, Shifted, Vec<f64>)> = None;
    for k in [1.0, 1.19, 0.84, 1.41, 0.71] {
        let a = k * middle;
        if r.poles
            .iter()
            .any(|q| q.im == 0.0 && (q.re + a).abs() < 0.02 * a)
        {
            continue;
        }
        let (plus, minus) = (shifted(r, a), shifted(r, -a));
        let mut m = product(p, &plus.value, &transposed(p, &minus.value));
        for (k, x) in m.iter_mut().enumerate() {
            *x = if k % (p + 1) == 0 { 1.0 } else { 0.0 } - *x;
        }
        let Some(lu) = Lu::new(p, &real(&m)) else {
            continue;
        };
        let inverse: Vec<f64> = lu.solve(&identity(p)).iter().map(|x| x.re).collect();
        let cost = size(&inverse) * (1.0 + size(&plus.value)) * (1.0 + size(&minus.value));
        if cost.is_finite() && best.as_ref().is_none_or(|b| cost < b.0) {
            best = Some((cost, a, plus, minus, inverse));
        }
    }
    let (_, a, plus, minus, inverse) = best?;
    let back = transposed(p, &minus.value);
    let forth = product(p, &inverse, &plus.value);
    // for right sides f1, f2: u = U1 f1 + U2 f2, v = V1 f1 + V2 f2, and
    // x1 = (A - a)^-1 (f1 - B v), x2 = -(A + a)^-1 (f2 + B u); here the blocks of one state
    let parts = |l: usize| {
        let g2 = transposed(p, &minus.output[l]);
        let u1 = product(p, &inverse, &plus.output[l]);
        let mut u2 = product(p, &forth, &g2);
        u2.iter_mut().for_each(|x| *x = -*x);
        let v1 = product(p, &back, &u1);
        let mut v2 = product(p, &back, &u2);
        axpy(-1.0, &g2, &mut v2);
        (u1, u2, v1, v2)
    };
    let np = n * p;
    let put = |m: &mut [f64], width: usize, at: (usize, usize), f: f64, x: &[f64]| {
        for (i, x) in x.chunks(p).enumerate() {
            axpy(f, x, &mut m[(at.0 * p + i) * width + at.1 * p..][..p]);
        }
    };
    if sym {
        // a^2 (H^2 - a^2)^-1 : f1 = f2 = f / 2a, eigenvalues -1 / (1 + (w / a)^2)
        let mut m = vec![0.0; np * np];
        for l in 0..n {
            let (u1, u2, v1, v2) = parts(l);
            for k in 0..n {
                let (x, y) = (-0.5 * a * plus.input[k], -0.5 * a * minus.input[k]);
                put(&mut m, np, (k, l), x, &v1);
                put(&mut m, np, (k, l), x, &v2);
                put(&mut m, np, (k, l), y, &u1);
                put(&mut m, np, (k, l), y, &u2);
            }
            for (q, sign) in [(&plus, 0.5), (&minus, -0.5)] {
                for (k, x) in &q.inverse[l] {
                    for i in 0..p {
                        m[(k * p + i) * np + l * p + i] += sign * a * x;
                    }
                }
            }
        }
        for e in eigenvalues(np, &m)? {
            // (w / a)^2 = -1 - 1 / e
            let d = e.re * e.re + e.im * e.im;
            let (x, y) = (-1.0 - e.re / d, e.im / d);
            if x > 0.0 && y.abs() <= 2.0 * NEAR_AXIS * x && x.is_finite() {
                w.push(a * x.sqrt());
            }
        }
    } else {
        // a (H - a)^-1 : eigenvalues a / (j w - a)
        let nn = 2 * np;
        let mut m = vec![0.0; nn * nn];
        for l in 0..n {
            let (u1, u2, v1, v2) = parts(l);
            for k in 0..n {
                let (x, y) = (-a * plus.input[k], -a * minus.input[k]);
                put(&mut m, nn, (k, l), x, &v1);
                put(&mut m, nn, (k, n + l), x, &v2);
                put(&mut m, nn, (n + k, l), y, &u1);
                put(&mut m, nn, (n + k, n + l), y, &u2);
            }
            for (q, sign, from) in [(&plus, 1.0, 0), (&minus, -1.0, np)] {
                for (k, x) in &q.inverse[l] {
                    for i in 0..p {
                        m[(from + k * p + i) * nn + from + l * p + i] += sign * a * x;
                    }
                }
            }
        }
        for e in eigenvalues(nn, &m)? {
            // s / a = 1 + 1 / e
            let d = e.re * e.re + e.im * e.im;
            let (x, y) = (1.0 + e.re / d, -e.im / d);
            if y > 0.0 && x.abs() <= NEAR_AXIS * y && y.is_finite() {
                w.push(a * y);
            }
        }
    }
    w.sort_by(f64::total_cmp);
    Some(w)
}

/// The coefficients and the constant are exactly symmetric.
fn is_symmetric(r: &Rational) -> bool {
    let p = ports(r);
    symmetric(p, &r.d) && r.coef.chunks(p * p).all(|x| symmetric(p, x))
}

/// The points looked at in any case: 0, the samples `w` (> 0, rising) and the middle between them,
/// 13 points around each pole, 60 points up to 1e4 x the band and 30 below the first sample.
pub fn grid(r: &Rational, w: &[f64]) -> Vec<f64> {
    let mut x = vec![0.0];
    x.extend(w);
    x.extend(w.windows(2).map(|p| 0.5 * (p[0] + p[1])));
    if let (Some(lo), Some(hi)) = (w.first(), w.last()) {
        log_grid(*hi, 1e4 * hi, 60, &mut x);
        log_grid(1e-4 * lo, *lo, 30, &mut x);
    }
    const AROUND: [f64; 13] = [
        -10.0, -4.0, -2.0, -1.0, -0.5, -0.2, 0.0, 0.2, 0.5, 1.0, 2.0, 4.0, 10.0,
    ];
    for p in &r.poles {
        let c = if p.im == 0.0 { p.re.abs() } else { p.im };
        x.extend(AROUND.iter().map(|k| (c + k * p.re.abs()).abs()));
    }
    x.sort_by(f64::total_cmp);
    x.dedup();
    x
}

/// Where a model is not passive.
#[derive(Clone, Debug, PartialEq)]
pub struct Check {
    /// Largest singular value found, and where (`f64::INFINITY` = the constant term).
    pub sigma: f64,
    pub at: f64,
    /// Points for the correction: the peaks above 1 and up to five points in each bad stretch
    /// (`f64::INFINITY` last). Empty = passive.
    pub bad: Vec<f64>,
    /// Shown interval by interval that nothing lies above 1 (`proof.rs`). Without it a model does not
    /// count as passive, whatever `bad` says.
    pub proven: bool,
}

/// Points per bad stretch.
const PER_STRETCH: usize = 5;
/// Largest matrix whose eigenvalues are taken ([`matrix`]). For a larger model the grid and the proof do without them.
const EIGEN: usize = 2000;
/// Most places of the proof.
const MOST_PLACES: usize = 3_000_000;

/// Looks for `sigma > 1` on [`grid`], at the places of [`near_crossings`], between them and beyond the
/// last one, and refines every peak. A model that looks clean there has to be proven too: by
/// [`crate::proof`], which uses no eigenvalues. What that finds is looked at like the rest.
pub fn check(r: &Rational, w: &[f64]) -> Check {
    let p = ports(r);
    let mut x = grid(r, w);
    if !is_large(r.order(), p, is_symmetric(r)) {
        let c = near_crossings(r).unwrap_or_default();
        for (i, v) in c.iter().enumerate() {
            x.extend([v * (1.0 - 1e-6), *v, v * (1.0 + 1e-6)]);
            x.push(match c.get(i + 1) {
                Some(next) => 0.5 * (v + next),
                None => 2.0 * v,
            });
        }
        x.sort_by(f64::total_cmp);
        x.dedup();
    }
    let first = look(r, &x);
    if !first.bad.is_empty() || !first.sigma.is_finite() {
        return first;
    }
    let q = prove(r, p, MOST_PLACES);
    if q.bad.is_empty() {
        return Check {
            proven: q.proven,
            ..first
        };
    }
    x.extend(q.bad.iter().filter(|w| w.is_finite()));
    x.sort_by(f64::total_cmp);
    x.dedup();
    let mut c = look(r, &x);
    if c.bad.is_empty() {
        // so close to 1 that nothing can be shown: these places are corrected as well
        c.bad = q.bad;
    }
    c
}

/// Usual number of places of the proof per pole (measured, packages with 34 to 64 ports).
const PLACES: f64 = 100.0;

/// Size of the matrix of the eigenvalue test: the states, twice as many without symmetry.
fn matrix(order: usize, p: usize, symmetric: bool) -> usize {
    order * p * if symmetric { 1 } else { 2 }
}

/// Such a model is too large for the eigenvalues, and is corrected by [`crate::split`].
pub(crate) fn is_large(order: usize, p: usize, symmetric: bool) -> bool {
    matrix(order, p, symmetric) > EIGEN
}

/// The work of one [`check`], about.
pub(crate) fn work_of_check(order: usize, p: usize, symmetric: bool) -> f64 {
    let size = matrix(order, p, symmetric);
    if size > EIGEN {
        PLACES * order as f64 * (p * p * (8 * order + 30 * p)) as f64
    } else {
        let size = size as f64;
        25.0 * size * size * size
    }
}

/// The largest singular values at the places `x`.
fn look(r: &Rational, x: &[f64]) -> Check {
    let p = ports(r);
    work::add((x.len() * p * p * (4 * r.order() + 8 * p)) as f64);
    let s_inf = sigma_inf(r);
    let (mut top, mut at) = (s_inf, f64::INFINITY);
    // values below 1 and below the largest so far are not needed: 0 stands for them
    let mut v = Vec::with_capacity(x.len());
    for w in x {
        let s = sigma_from(p, &r.eval(*w), if top < 1.0 { top } else { 1.0 }).unwrap_or(0.0);
        if s > top || s.is_nan() {
            (top, at) = (s, *w);
        }
        v.push(s);
    }
    let mut bad = Vec::new();
    let last = x.len() - 1;
    for j in 0..x.len() {
        let up = j == 0 || v[j] >= v[j - 1];
        let down = j == last || v[j] >= v[j + 1];
        if !(v[j] > 1.0 && up && down) {
            continue;
        }
        let mut a = x[if j == 0 { 0 } else { j - 1 }];
        let mut b = x[if j == last { last } else { j + 1 }];
        let (mut peak, mut place) = (v[j], x[j]);
        for _ in 0..4 {
            let y: [f64; 9] = std::array::from_fn(|i| a + (b - a) * i as f64 / 8.0);
            // from the middle outwards: most of the others need no singular values
            let (mut k, mut most) = (4, sigma(r, y[4]));
            for i in [3, 5, 2, 6, 1, 7, 0, 8] {
                if let Some(s) = sigma_from(p, &r.eval(y[i]), most) {
                    if s > most {
                        (k, most) = (i, s);
                    }
                }
            }
            if most > peak {
                (peak, place) = (most, y[k]);
            }
            a = y[k.saturating_sub(1)];
            b = y[if k == 8 { 8 } else { k + 1 }];
        }
        if peak > top {
            (top, at) = (peak, place);
        }
        bad.push(place);
    }
    let mut j = 0;
    while j < x.len() {
        if !(v[j] > 1.0) {
            j += 1;
            continue;
        }
        let from = j;
        while j < x.len() && v[j] > 1.0 {
            j += 1;
        }
        let len = j - from;
        let n = if len < PER_STRETCH { len } else { PER_STRETCH };
        for i in 0..n {
            let step = if n > 1 { i * (len - 1) / (n - 1) } else { 0 };
            bad.push(x[from + step]);
        }
    }
    bad.sort_by(f64::total_cmp);
    bad.dedup();
    if s_inf > 1.0 {
        bad.push(f64::INFINITY);
    }
    Check {
        sigma: top,
        at,
        bad,
        proven: false,
    }
}

/// How the correction went.
#[derive(Clone, Debug, PartialEq)]
pub struct Correction {
    /// The check before and after.
    pub before: Check,
    pub after: Check,
    /// Rounds of the correction; 0 = nothing to do.
    pub rounds: usize,
    /// The last check found nothing, and this is proven.
    pub passive: bool,
    /// Factor on `S(0)` (below 1 only if its norm left no room, see [`enforce`]).
    pub dc_factor: f64,
}

/// Singular values are brought to `1 - margin`: 8 times the bound of the rounding error of the model, at
/// least this. A larger one would show: a series part of 1 mohm between 50 ohm is 1e-5 below a short, and
/// 1e-6 of that is lost.
const LEAST_MARGIN: f64 = 1.0 / (1u64 << 27) as f64;
/// At most this, and always in the delay form.
pub(crate) const MARGIN: f64 = 1.0 / (1u64 << 21) as f64;
/// Singular values this close below the limit get a constraint too (delay form only).
pub(crate) const NEAR: f64 = 5e-3;
const MAX_ROUNDS: usize = 40;
/// Solutions between two checks.
const MAX_INNER: usize = 120;
/// Above 0 the correction aims lower than `1 - margin`, by up to this or [`SHARE`] of the excess.
const DEPTH: f64 = 1e-5;
const SHARE: f64 = 1e-2;
/// Not where that alone makes more than this part of the change, and the change is more than `NOTICED` of the
/// target: see [`Forced`].
const FORCED: f64 = 0.5;
const NOTICED: f64 = 0.1;
/// Work of a fit from which on every correction goes on by splitting: 5 minutes on one core. No fit was allowed to
/// take longer before there was that correction.
const LONG: f64 = 300.0 * work::PER_SECOND;
/// Active conditions from which on a correction goes on by splitting: 1000 of them take 30 s a round, the splitting
/// takes 1 to 4 s (12 ports).
const MANY: usize = 600;
/// The correction by splitting comes close to its aims only slowly: so far above the band it aims lower.
const LOWER: f64 = 1e-4;
/// Beyond the band it aims lower by up to this.
const BEYOND: f64 = 3e-3;
/// So many rounds a correction by splitting usually takes, and so many places per pole it knows in the end.
const USUAL_ROUNDS: f64 = 6.0;
const PER_POLE: usize = 4;
/// The known points are brought to this part of the excess of the last check.
const PART: f64 = 0.1;
/// A round that ends by too many conditions and leaves more than this part of the excess: [`mixed`] is tried.
const SLOW: f64 = 0.25;
/// Largest part of the inner model in [`mixed`]: a change of S by about that much.
const MOST_MIXED: f64 = 1e-4;
/// Points with less than this part of the largest excess get no conditions yet.
const LEAST: f64 = 0.1;
/// Weight above the band against the median weight in it.
const ABOVE: f64 = 1e-3;
/// Poles that are added above the band, in units of its end. Well damped: over the band their
/// functions are smooth, above it they take what the correction has to change.
const ROOM: [(f64, f64); 3] = [(-0.25, 1.15), (-0.6, 1.6), (-3.0, 0.0)];
/// Their states.
const ROOM_ORDER: usize = 5;

/// What a correction has to respect.
pub struct Target<'a> {
    /// The samples (> 0, rising).
    pub w: &'a [f64],
    /// Weights of the errors there, `weight[k * P * P + e]`.
    pub weight: &'a [f64],
    /// Sums of entries (`i * P + j`) whose errors count by themselves.
    pub sums: &'a [Sum],
    /// This value stays. If its norm is above `1 - 2 margin` it is first scaled to that, because a
    /// lossless `S(0)` leaves no room next to 0.
    pub at_zero: Option<&'a [f64]>,
    /// A weighted change of an entry (root mean square over the samples) above this is worth poles
    /// above the band ...
    pub enough: f64,
    /// ... if the order stays within this.
    pub max_order: usize,
}

/// Makes a model passive with the smallest change of the residues. A symmetric model stays exactly
/// symmetric.
///
/// With fixed poles the set of passive models is convex: `Re(u^H S(jw) v) <= 1` for all unit vectors
/// `u`, `v` and all `w`, each a linear condition on the residues. They are collected where the present
/// model breaks them and all kept while they hold the solution, which is always the smallest change
/// of the ORIGINAL model (cutting planes: J. E. Kelley, "The cutting-plane method for solving convex
/// programs", J. SIAM 8, 1960; passive models with given poles as a convex problem: C. P. Coelho, J.
/// Phillips, L. M. Silveira, "A convex programming approach for generating guaranteed passive
/// approximations to tabulated frequency-data", IEEE Trans. CAD 23, 2004). [`check`] finds the points
/// and alone decides that a model is passive.
///
/// Gives up when the excess over 1 is not halved within 8 rounds, or after 40 rounds.
pub fn enforce(r: &Rational, t: &Target) -> (Rational, Correction) {
    let (model, c, _) = enforce_for(r, t, None, &mut |_| {});
    (model, c)
}

/// What a correction may cost whose result nobody can use.
pub(crate) struct Price<'a> {
    /// A model with the errors of this one is refused in any case. The change only grows from round to
    /// round, and with it the error.
    pub lost: &'a dyn Fn(&Rational) -> bool,
    /// Work from there on ([`work::used`]).
    pub most: f64,
}

/// [`enforce`] at a price. `true`: given up because of it; the model then has about the errors that the
/// passive one would have. `tell` gets the work that is expected before a correction by splitting begins.
pub(crate) fn enforce_for(
    r: &Rational,
    t: &Target,
    price: Option<&Price>,
    tell: &mut dyn FnMut(f64),
) -> (Rational, Correction, bool) {
    let p = ports(r);
    let margin = (8.0 * rounding(r, p, t.w)).clamp(LEAST_MARGIN, MARGIN);
    let mut zero = t.at_zero.map(<[f64]>::to_vec);
    let mut dc_factor = 1.0;
    if let Some(z) = &mut zero {
        let s = largest_singular_value(p, &real(z));
        if s > 1.0 - 2.0 * margin {
            dc_factor = (1.0 - 2.0 * margin) / s;
            for x in z.iter_mut() {
                *x *= dc_factor;
            }
        }
    }
    let start = match &zero {
        Some(z) => Rational::with_value_at_zero(r.poles.clone(), r.coef.clone(), z),
        None => r.clone(),
    };
    let before = check(&start, t.w);
    let done = |after: Check, rounds: usize| Correction {
        passive: after.bad.is_empty() && after.proven && after.sigma.is_finite(),
        before: before.clone(),
        after,
        rounds,
        dc_factor,
    };
    // unknowns: the coefficients, and d if S(0) is free
    if before.bad.is_empty() || r.order() == 0 && zero.is_some() {
        let c = done(before.clone(), 0);
        return (start, c, false);
    }
    let zero = zero.as_deref();
    let roomy = r.order() + ROOM_ORDER <= t.max_order;
    let limit = if roomy { t.enough } else { f64::INFINITY };
    let split = |r: &Rational| is_large(r.order(), p, is_symmetric(r));
    if split(&start) {
        let ne = if is_symmetric(&start) {
            p * (p + 1) / 2
        } else {
            p * p
        };
        let round = split::work_of(PER_POLE * r.order(), ne, r.order() + 1, p);
        tell(USUAL_ROUNDS * (round + work_of_check(r.order(), p, is_symmetric(&start))));
    }
    let run = |r: &Rational, limit| correct(r, &before, t, zero, margin, limit, price, split(r));
    match run(&start, limit) {
        Some((model, after, rounds, given_up)) => {
            let c = done(after, rounds);
            (model, c, given_up)
        }
        None => {
            let wide = with_room(&start, t.w);
            let (model, after, rounds, given_up) = run(&wide, f64::INFINITY)
                .unwrap_or_else(|| (start.clone(), before.clone(), 0, false));
            let c = done(after, rounds);
            (model, c, given_up)
        }
    }
}

/// The same model with the poles [`ROOM`], residues 0.
fn with_room(r: &Rational, w: &[f64]) -> Rational {
    let hi = w[w.len() - 1];
    let mut r = r.clone();
    for (re, im) in ROOM {
        r.poles.push(C64::new(re * hi, im * hi));
    }
    r.coef.resize(r.order() * r.m(), 0.0);
    r
}

type Corrected = Option<(Rational, Check, usize, bool)>;

/// Aiming lower than needed ([`DEPTH`]) is what changes the model, not its passivity.
///
/// A series impedance has `S11 + S21 = 1` at all frequencies, and that sum has a weight of its own ([`Sum`]): it is
/// known far better than 1e-5. "1e-5 below 1" then contradicts the data, and every other value would be bent
/// instead, by up to 0.4 where the fit is good to 2e-4.
struct Forced;

/// The corrected model, its check, the number of rounds and whether `price` ended it. `None`: the change of an
/// entry is above `limit` after the first round (it only grows from there), or there is no metric. `split`: by
/// [`crate::split`], for models above [`EIGEN`] and from [`LONG`] on; it looks for the same model, with larger margins.
#[allow(clippy::too_many_arguments)]
pub(crate) fn correct(
    start: &Rational,
    before: &Check,
    t: &Target,
    zero: Option<&[f64]>,
    margin: f64,
    limit: f64,
    price: Option<&Price>,
    split: bool,
) -> Corrected {
    let depth = (SHARE * (before.sigma - 1.0)).clamp(0.0, DEPTH);
    let run = |depth| correct_to(start, before, t, zero, [margin, depth], limit, price, split);
    run(depth).or_else(|Forced| run(0.0)).unwrap_or(None)
}

/// [`correct`] to `1 - margin` at 0 and `1 - margin - depth` far above the band.
#[allow(clippy::too_many_arguments)]
fn correct_to(
    start: &Rational,
    before: &Check,
    t: &Target,
    zero: Option<&[f64]>,
    [margin, depth]: [f64; 2],
    limit: f64,
    price: Option<&Price>,
    mut split: bool,
) -> Result<Corrected, Forced> {
    let p = ports(start);
    let pp = p * p;
    let n = start.order();
    let hi = t.w[t.w.len() - 1];
    let sym = is_symmetric(start);
    let nb = if zero.is_some() { n } else { n + 1 };
    let zero_basis = basis_at_zero(&start.poles);
    let row = |x: f64| -> Vec<C64> {
        let mut v = Vec::with_capacity(nb);
        if x.is_finite() {
            basis(x, &start.poles, &mut v);
        } else {
            v.resize(n, ZERO);
        }
        if zero.is_some() {
            for (v, z) in v.iter_mut().zip(&zero_basis) {
                v.re -= z;
            }
        } else {
            v.push(C64::new(1.0, 0.0));
        }
        v
    };
    let entries: Vec<(usize, usize)> = (0..p)
        .flat_map(|i| (if sym { i } else { 0 }..p).map(move |j| (i, j)))
        .collect();
    let ne = entries.len();
    let flops = (ne * 4 * (t.w.len() + 30)) as f64 * (nb * nb) as f64;
    let inverse = each(ne, flops, |e| {
        let (i, j) = entries[e];
        let mut l = metric_of(&row, nb, t.w, t.weight, pp, i * p + j)?;
        // it stands for two entries
        if sym && i != j {
            for q in 0..nb {
                l.col_mut(q).iter_mut().for_each(|x| *x *= 0.5f64.sqrt());
            }
        }
        Some(l)
    });
    let Some(inverse) = inverse.into_iter().collect::<Option<Vec<Mat>>>() else {
        return Ok(None);
    };
    let position = |of: usize| {
        let (i, j) = (of / p, of % p);
        let same = |x: &(usize, usize)| *x == (i, j) || sym && *x == (j, i);
        entries.iter().position(same).expect("an entry")
    };
    let kept = inverse.clone();
    let size =
        |inverse: Vec<Mat>, sums: &[Sum]| Metric::new(inverse, sums, position, |k| row(t.w[k]));
    // the splitting makes one with the sums and its points
    let metric = size(inverse, if split { &[] } else { t.sums });
    let whole = |inverse: Vec<Mat>| Metric::by_steps(inverse, t.sums, position, |k| row(t.w[k]));
    let mut state = Split::default();

    let aim = |x: f64| {
        let q = (x / hi) * (x / hi);
        1.0 - margin - depth * if q.is_finite() { q / (1.0 + q) } else { 1.0 }
    };
    let value = |m: &Rational, x: f64| {
        if x.is_finite() { m.eval(x) } else { real(&m.d) }
    };
    // how far the value `s` at `x` is above its aim; 0 = less than half way from 1
    let above = |s: &[C64], x: f64| -> f64 {
        let aim = aim(x);
        sigma_from(p, s, 0.5 * (1.0 + aim)).map_or(0.0, |top| top - aim)
    };
    // conditions against that: the factors `G` and the limit of
    // `Re(sum G phi^T dx)`; `first` = the value of the original model
    let conditions = |s: &[C64], first: &[C64], x: f64| -> Vec<(Vec<C64>, f64)> {
        let aim = aim(x);
        let Some(hits) = largest(p, s, aim) else {
            return Vec::new();
        };
        let rows = hits.iter().map(|t| {
            // Re(u^H S v)
            let uv = |i: usize, j: usize| mul(conj(t.u[i]), t.v[j]);
            let mut now = 0.0;
            for (e, s) in first.iter().enumerate() {
                now += mul(uv(e / p, e % p), *s).re;
            }
            let g = entries.iter().map(|(i, j)| {
                let g = uv(*i, *j);
                if sym && i != j {
                    let h = uv(*j, *i);
                    C64::new(g.re + h.re, g.im + h.im)
                } else {
                    g
                }
            });
            (g.collect(), aim - now)
        });
        rows.collect()
    };

    // the original model with this change of every entry
    let changed = |dx: &[Vec<f64>]| -> Rational {
        let mut cur = start.clone();
        for ((i, j), dx) in entries.iter().zip(dx) {
            for (a, b) in [(*i, *j), (*j, *i)] {
                for (s, dx) in dx[..n].iter().enumerate() {
                    cur.coef[s * pp + a * p + b] += dx;
                }
                if zero.is_none() {
                    cur.d[a * p + b] += dx[n];
                }
                if !sym || a == b {
                    break;
                }
            }
        }
        if let Some(z) = zero {
            cur = Rational::with_value_at_zero(cur.poles, cur.coef, z);
        }
        cur
    };

    let mut planes = Planes::default();
    let mut pairs = Pairs::default();
    let mut rows: Vec<Row> = Vec::new();
    let mut cur = start.clone();
    let mut now = before.clone();
    let mut points: Vec<f64> = Vec::new();
    let mut known: Vec<Point> = Vec::new();
    let mut first: Vec<Vec<C64>> = Vec::new();
    let mut excess = vec![now.sigma - 1.0];
    let mut rounds = 0;
    // without the lower aims the splitting ends even more slowly
    if split
        && depth == 0.0
        && let Some((model, after)) = mixed(start, before, t, zero, margin)
    {
        return Ok(Some((model, after, 0, false)));
    }
    // the work at which it ends, once the result is lost
    let end = |m: &Rational| match price {
        Some(x) if (x.lost)(m) => work::used() + x.most,
        _ => f64::INFINITY,
    };
    let mut most = end(start);
    let mut many = false;
    'rounds: while rounds < MAX_ROUNDS && !work::over() {
        let from = points.len();
        let was = now.sigma;
        for x in &now.bad {
            let same = |y: &f64| x == y || (x - y).abs() <= 1e-9 * y.abs() && y.is_finite();
            if !points.iter().any(same) {
                points.push(*x);
            }
        }
        let flops = ((points.len() - from) * 4 * ne * nb * nb) as f64;
        known.extend(each(points.len() - from, flops, |i| {
            metric.point(&row(points[from + i]))
        }));
        first.extend(points[from..].iter().map(|x| value(start, *x)));
        let allowed = PART * (now.sigma - 1.0);
        // conditions on the singular values one by one take too long here
        split |= work::used() > LONG;
        if split {
            let place = |(x, first): (&f64, &Vec<C64>)| {
                let q = (hi / x) * (hi / x);
                let beyond = *x > hi;
                let far = if beyond { BEYOND * (1.0 - q) } else { 0.0 };
                let lower = LOWER / (1.0 + q) + far;
                Place {
                    phi: row(*x),
                    first: first.clone(),
                    aim: aim(*x) - if depth > 0.0 { lower } else { 0.0 },
                    allowed: if beyond || allowed < 0.0 {
                        0.0
                    } else {
                        allowed
                    },
                }
            };
            let places: Vec<Place> = points.iter().zip(&first).map(place).collect();
            let problem = Problem {
                p,
                sym,
                entries: &entries,
                inverse: &kept,
                metric: &whole,
            };
            let Some(dx) = problem.solve(&places, &known, &mut state) else {
                return Ok(None);
            };
            cur = changed(&dx);
            let (all, deep) = state.shares(&places, 1.0 - margin);
            if depth > 0.0 && deep > FORCED * all {
                return Err(Forced);
            }
        }
        let mut best = (f64::INFINITY, None);
        let mut full = false;
        for inner in 0..if split { 0 } else { MAX_INNER } {
            let flops = (points.len() * pp * (4 * n + 16 * p)) as f64;
            work::add(flops);
            let found = each(points.len(), flops, |i| {
                let s = value(&cur, points[i]);
                let over = above(&s, points[i]);
                (s, over)
            });
            let mut worst = 0.0;
            for (_, over) in &found {
                if *over > worst {
                    worst = *over;
                }
            }
            let long = work::over() || work::used() > LONG;
            if !(worst > 0.0) || inner > 0 && worst <= allowed || long {
                break;
            }
            if work::used() > most {
                break;
            }
            if worst < best.0 {
                best = (worst, Some(cur.clone()));
            }
            // more active conditions than unknowns depend on each other: what the solution still does is
            // rounding, and it gets no better
            if rows.len() > ne * nb {
                full = true;
                cur = best.1.unwrap_or(cur);
                break;
            }
            // the others often go with these
            let least = LEAST * worst;
            let used: Vec<usize> = (0..points.len()).filter(|i| found[*i].1 > least).collect();
            let flops = (used.len() * pp * 64 * p) as f64;
            work::add(flops);
            let parts = each(used.len(), flops, |q| {
                let i = used[q];
                conditions(&found[i].0, &first[i], points[i])
            });
            let mut new: Vec<(usize, Vec<C64>, f64)> = Vec::new();
            for (i, rows) in used.iter().zip(parts) {
                new.extend(rows.into_iter().map(|(g, h)| (*i, g, h)));
            }
            if new.is_empty() {
                break;
            }
            let old = rows.len();
            rows.extend(metric.rows(&known, new.iter().map(|x| (x.0, &x.1[..]))));
            let h: Vec<f64> = new.iter().map(|x| x.2).collect();
            let g = metric.products(&known, &rows, old, &mut pairs);
            planes.add(g, &h);
            let on = planes.solve();
            retain(&mut rows, &on);
            if rows.len() > MANY {
                (split, many) = (true, true);
                continue 'rounds;
            }

            cur = changed(&metric.change(&known, &rows, planes.multipliers()));
        }
        rounds += 1;
        // the square of the size of the change is -sum l h: what of it is due to the depth?
        if depth > 0.0 && !split {
            let (mut all, mut deep) = (0.0, 0.0);
            for ((r, l), h) in rows.iter().zip(planes.multipliers()).zip(planes.limits()) {
                all -= l * h;
                deep += l * (1.0 - margin - aim(points[r.at]));
            }
            if deep > FORCED * all && change(start, &cur, t) > NOTICED * t.enough {
                return Err(Forced);
            }
        }
        if rounds == 1 && change(start, &cur, t) > limit {
            return Ok(None);
        }
        now = check(&cur, t.w);
        excess.push(now.sigma - 1.0);
        let k = excess.len();
        if now.bad.is_empty() || now.sigma.is_nan() {
            break;
        }
        if most == f64::INFINITY {
            most = end(&cur);
        }
        if work::used() > most {
            return Ok(Some((cur, now, rounds, true)));
        }
        // the splitting ends slowly
        let stuck = full && excess[k - 1] > SLOW * excess[k - 2] || split;
        // no new point and the same model: every further round is this one again
        let same = !split && points.len() == from && now.sigma == was;
        // written so that NaN gives up
        let vain = same || k > 8 && !(excess[k - 1] <= 0.5 * excess[k - 9]);
        if (stuck || vain)
            && let Some((model, after)) = mixed(&cur, &now, t, zero, margin)
        {
            return Ok(Some((model, after, rounds, false)));
        }
        if vain {
            break;
        }
        // the splitting ends slowly; from its model on few conditions do the rest, its own places are below their aims
        let near = excess[k - 1] < NEAR && excess[k - 1] > SLOW * excess[k - 2];
        if many && near && depth > 0.0 {
            let t = &Target {
                enough: f64::INFINITY,
                ..*t
            };
            let end = correct_to(
                &cur,
                &now,
                t,
                zero,
                [margin, 0.0],
                f64::INFINITY,
                price,
                false,
            )?;
            return Ok(end.map(|(m, c, more, lost)| (m, c, rounds + more, lost)));
        }
    }
    Ok(Some((cur, now, rounds, false)))
}

/// `(1 - x) S + x Q`, passive with a small `x`, for a model that is so close to it that the conditions one by
/// one get there slowly or not at all: a supply network is lossless at 0 Hz in all directions, and its
/// capacitors turn S there far below the first sample, so over decades a change may only go along the few
/// lossless ones.
///
/// The passive models with these poles and this `S(0)` are a convex set. `Q = S(0) a / (s + a)`, `-a` a real
/// pole of the model, lies well inside for all `w > 0`: its norm is at most `1 / sqrt(1 + (w / a)^2)`. If `S(0)`
/// is free, `Q = 0`. The norm of the mixture is at most the mixture of the norms, which gives `x`; [`check`]
/// decides. `None`: `x` would be above [`MOST_MIXED`], or there is no real pole.
fn mixed(
    r: &Rational,
    now: &Check,
    t: &Target,
    zero: Option<&[f64]>,
    margin: f64,
) -> Option<(Rational, Check)> {
    let pp = r.m();
    // the state of every real pole; without S(0) the place does not matter
    let mut inner: Vec<(usize, f64)> = Vec::new();
    let mut state = 0;
    for q in &r.poles {
        if q.im == 0.0 {
            inner.push((state, -q.re));
        }
        state += if q.im == 0.0 { 1 } else { 2 };
    }
    if zero.is_none() {
        inner = vec![(0, 0.0)];
    }
    // 1 - |Q| at w
    let room = |a: f64, w: f64| {
        let x = w / a;
        if zero.is_none() || !x.is_finite() || x > 1e8 {
            return 1.0;
        }
        let y = (1.0 + x * x).sqrt();
        x * x / (y * (1.0 + y))
    };
    let mix = |state: usize, a: f64, x: f64| {
        let mut m = r.clone();
        m.coef
            .iter_mut()
            .chain(&mut m.d)
            .for_each(|v| *v *= 1.0 - x);
        if let Some(z) = zero {
            axpy(x * a, z, &mut m.coef[state * pp..][..pp]);
            m = Rational::with_value_at_zero(m.poles, m.coef, z);
        }
        let c = check(&m, t.w);
        (m, c)
    };
    let passive = |c: &Check| c.bad.is_empty() && c.proven;
    let mut bad = now.bad.clone();
    let mut last = 0.5 * margin;
    for _ in 0..6 {
        let over: Vec<(f64, f64)> = bad
            .iter()
            .map(|w| {
                (
                    *w,
                    if w.is_finite() {
                        sigma(r, *w)
                    } else {
                        sigma_inf(r)
                    } - 1.0
                        + margin,
                )
            })
            .filter(|x| x.1 > 0.0)
            .collect();
        let need = |a: f64| {
            let x = over.iter().map(|(w, e)| e / (e + room(a, *w)));
            x.fold(0.0, |a: f64, b| if b > a { b } else { a })
        };
        let small = inner.iter().map(|q| need(q.1));
        let small = small.fold(f64::INFINITY, |a, b| if b < a { b } else { a });
        // of the poles that need about as little the highest one: below it S stays
        let mut own: Option<(usize, f64)> = None;
        for q in &inner {
            if need(q.1) <= 2.0 * small && own.is_none_or(|o| q.1 > o.1) {
                own = Some(*q);
            }
        }
        let (state, a) = own?;
        let mut x = need(a);
        if !(x > 2.0 * last) {
            x = 2.0 * last;
        }
        if !(x <= MOST_MIXED) {
            return None;
        }
        last = x;
        let mut found = mix(state, a, x);
        if passive(&found.1) {
            // the least that does it
            let (mut low, mut high) = (0.0, x);
            for _ in 0..4 {
                let x = 0.5 * (low + high);
                let less = mix(state, a, x);
                if passive(&less.1) {
                    (found, high) = (less, x);
                } else {
                    low = x;
                }
            }
            return Some(found);
        }
        if found.1.bad.is_empty() || work::over() {
            return None;
        }
        bad.append(&mut found.1.bad);
    }
    None
}

/// The largest weighted difference of an entry, root mean square over the samples.
pub(crate) fn change(a: &Rational, b: &Rational, t: &Target) -> f64 {
    let pp = a.m();
    let mut sum = vec![0.0; pp];
    for (w, weight) in t.w.iter().zip(t.weight.chunks(pp)) {
        let (a, b) = (a.eval(*w), b.eval(*w));
        for (e, sum) in sum.iter_mut().enumerate() {
            let (re, im) = (a[e].re - b[e].re, a[e].im - b[e].im);
            *sum += (re * re + im * im) * (weight[e] * weight[e]);
        }
    }
    let top = sum.into_iter().fold(0.0, |a, b| if b > a { b } else { a });
    (top / t.w.len() as f64).sqrt()
}

/// The factor `L` with `L L^T = H^-1`, `H` = the weighted squares of a change of one entry at the
/// samples, plus 30 points up to 1e3 x the band with [`ABOVE`] of the median weight, plus `1e-8` of the
/// size of each column.
fn metric_of(
    row: &(dyn Fn(f64) -> Vec<C64> + Sync),
    nb: usize,
    w: &[f64],
    weight: &[f64],
    pp: usize,
    e: usize,
) -> Option<Mat> {
    let kk = w.len();
    let mut own: Vec<f64> = weight.iter().skip(e).step_by(pp).copied().collect();
    let mut x = w.to_vec();
    log_grid(w[kk - 1], 1e3 * w[kk - 1], 30, &mut x);
    let mut sorted = own.clone();
    sorted.sort_by(f64::total_cmp);
    own.resize(kk + 30, ABOVE * sorted[kk / 2]);
    let k2 = x.len();
    let mut m = Mat::zeros(2 * k2 + nb, nb);
    for (k, (x, w)) in x.iter().zip(&own).enumerate() {
        for (j, v) in row(*x).iter().enumerate() {
            let c = m.col_mut(j);
            c[k] = w * v.re;
            c[k2 + k] = w * v.im;
        }
    }
    inverse_metric(m, 2 * k2)
}

/// `L` with `L L^T = (M^T M + ridge)^-1` for the rows `0..used` of `m`; the last `cols` rows are
/// free and take the ridge, `1e-8` of the size of each column.
pub(crate) fn inverse_metric(mut m: Mat, used: usize) -> Option<Mat> {
    let nb = m.cols;
    let mut size = vec![1.0; nb];
    let floor = 1e-8 * (used as f64).sqrt();
    for (j, size) in size.iter_mut().enumerate() {
        let c = m.col_mut(j);
        let s = norm2(c);
        if s > 0.0 {
            *size = s;
            for v in c.iter_mut() {
                *v /= s;
            }
        }
        c[used + j] = floor;
    }
    qr(&mut m, None);
    let mut l = inverse_upper(&m)?;
    for j in 0..nb {
        for (v, s) in l.col_mut(j).iter_mut().zip(&size) {
            *v /= s;
        }
    }
    Some(l)
}

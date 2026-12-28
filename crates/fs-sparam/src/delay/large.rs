//! The joint problem of the residues for a line with many conductors or many delays.
//!
//! It is the problem of [`super::solve`]: per row `i` of the matrices, minimize over the coefficients
//! `x_qj` the weighted distance of
//!
//! ```text
//! Se_ic = sum_q p_q x_qc + sum_j (sum_q a_q x_qj) (1 - C)^-1_jc
//! So_ic = sum_q p_q x_qc - sum_j (sum_q a_q x_qj) (1 + C)^-1_jc
//! ```
//!
//! from the exact line. One factorization of the whole costs `(functions x n)^2 x points x n`, and there
//! are `n` of them. But the conductors only meet in the echoes `C`, and those are small in modal
//! coordinates. Without them every column `c` is a problem of its own with `functions` unknowns; its
//! triangular factor makes the whole problem well conditioned, and conjugate gradients then need a few
//! tens of steps that cost no more than some products of matrices.
//!
//! Source: conjugate gradients for least squares with a right preconditioner, A. Bjorck, "Numerical
//! Methods for Least Squares Problems", SIAM 1996, sec. 7.4 and 7.5 (after M. R. Hestenes, E. Stiefel,
//! J. Research Nat. Bur. Standards 49, 1952).

use crate::C64;
use crate::dense::{abs, sub};
use crate::linalg::{Mat, axpy, dot, each, qr};
use crate::work;

use super::{Data, Model, Unknowns, WEIGHT_FLOOR};

/// Smallest weight of the rows that hold on to the first values, relative to the size of a column.
const LEAST_RIDGE: f64 = 1e-7;
/// The gradient has fallen by this at the end.
const CLOSE: f64 = 1e-9;
const MOST_STEPS: usize = 300;
/// Steps for the estimate of the work.
const STEPS: usize = 40;

/// Operations with `nu` functions.
pub(super) fn work(d: &Data, nu: usize) -> f64 {
    let (n, kk) = (d.n as f64, d.w.len() as f64);
    let nu = nu as f64;
    n * n * 2.0 * nu * nu * (4.0 * kk + nu) + STEPS as f64 * n * step(d, nu)
}

/// Operations of one step for one row.
fn step(d: &Data, nu: f64) -> f64 {
    let (n, kk) = (d.n as f64, d.w.len() as f64);
    2.0 * (4.0 * kk * nu * n + 16.0 * kk * n * n) + 2.0 * n * nu * nu
}

/// Everything that is the same for all rows; the values of one function over the points lie together, the
/// real parts before the imaginary parts.
struct Problem {
    n: usize,
    kk: usize,
    nu: usize,
    /// Functions of `P`; the others belong to `A`.
    np: usize,
    /// `[q]`: `2 kk` values.
    phi: Vec<Vec<f64>>,
    /// `[part][j n + c]`: the echoes with their sign, `2 kk` values.
    echo: [Vec<Vec<f64>>; 2],
}

/// `y += a b` for complex rows of `2 kk` numbers; `conj` takes `conj(a)`.
fn add_product(a: &[f64], b: &[f64], y: &mut [f64], conj: bool) {
    let kk = a.len() / 2;
    let ((ar, ai), (br, bi)) = (a.split_at(kk), b.split_at(kk));
    let (yr, yi) = y.split_at_mut(kk);
    let s = if conj { -1.0 } else { 1.0 };
    for k in 0..kk {
        let i = s * ai[k];
        yr[k] += ar[k] * br[k] - i * bi[k];
        yi[k] += ar[k] * bi[k] + i * br[k];
    }
}

impl Problem {
    fn new(d: &Data, m: &Model, u: &Unknowns) -> Problem {
        let (n, kk, nu) = (d.n, d.w.len(), u.len());
        let mut phi = vec![vec![0.0; 2 * kk]; nu];
        let mut echo = [
            vec![vec![0.0; 2 * kk]; n * n],
            vec![vec![0.0; 2 * kk]; n * n],
        ];
        for (k, w) in d.w.iter().enumerate() {
            for (q, v) in u.row(m, *w, &m.turns(*w)).into_iter().enumerate() {
                (phi[q][k], phi[q][kk + k]) = (v.re, v.im);
            }
            let (kp, km) = m.echoes(*w);
            for (e, (p, m)) in kp.iter().zip(&km).enumerate() {
                (echo[0][e][k], echo[0][e][kk + k]) = (p.re, p.im);
                (echo[1][e][k], echo[1][e][kk + k]) = (-m.re, -m.im);
            }
        }
        Problem {
            n,
            kk,
            nu,
            np: u.p0.len(),
            phi,
            echo,
        }
    }

    /// The weighted values of one row at all points for the coefficients `x[q n + j]`:
    /// `[part n + c]`, `2 kk` numbers each.
    fn values(&self, x: &[f64], weight: &[Vec<f64>]) -> Vec<Vec<f64>> {
        let (n, size) = (self.n, 2 * self.kk);
        let mut p = vec![vec![0.0; size]; n];
        let mut a = vec![vec![0.0; size]; n];
        for (q, (x, phi)) in x.chunks(n).zip(&self.phi).enumerate() {
            let to = if q < self.np { &mut p } else { &mut a };
            for (x, to) in x.iter().zip(to) {
                axpy(*x, phi, to);
            }
        }
        let mut out = Vec::with_capacity(2 * n);
        for echo in &self.echo {
            for c in 0..n {
                let mut y = p[c].clone();
                for (j, a) in a.iter().enumerate() {
                    add_product(&echo[j * n + c], a, &mut y, false);
                }
                scale(&mut y, &weight[out.len()]);
                out.push(y);
            }
        }
        out
    }

    /// The transposed map of [`Problem::values`].
    fn back(&self, r: &[Vec<f64>], weight: &[Vec<f64>]) -> Vec<f64> {
        let (n, size) = (self.n, 2 * self.kk);
        let mut p = vec![vec![0.0; size]; n];
        let mut a = vec![vec![0.0; size]; n];
        for (e, r) in r.iter().enumerate() {
            let (part, c) = (e / n, e % n);
            let mut y = r.clone();
            scale(&mut y, &weight[e]);
            axpy(1.0, &y, &mut p[c]);
            for (j, a) in a.iter_mut().enumerate() {
                add_product(&self.echo[part][j * n + c], &y, a, true);
            }
        }
        let mut x = Vec::with_capacity(self.nu * n);
        for (q, phi) in self.phi.iter().enumerate() {
            let from = if q < self.np { &p } else { &a };
            x.extend(from.iter().map(|v| dot(phi, v)));
        }
        x
    }

    /// The triangular factor of column `c` without the echoes, the ridge below.
    fn factor(&self, c: usize, weight: &[Vec<f64>], ridge: &[f64]) -> Mat {
        let size = 2 * self.kk;
        let mut a = Mat::zeros(2 * size + self.nu, self.nu);
        for (q, phi) in self.phi.iter().enumerate() {
            let col = a.col_mut(q);
            let sign = if q < self.np { 1.0 } else { -1.0 };
            for (part, sign) in [(0, 1.0), (1, sign)] {
                let wt = &weight[part * self.n + c];
                let to = &mut col[part * size..(part + 1) * size];
                for (i, (to, phi)) in to.iter_mut().zip(phi).enumerate() {
                    *to = sign * wt[i % self.kk] * phi;
                }
            }
            col[2 * size + q] = ridge[q * self.n + c];
        }
        qr(&mut a, None);
        // only the triangle is needed
        let mut r = Mat::zeros(self.nu, self.nu);
        for q in 0..self.nu {
            r.col_mut(q)[..=q].copy_from_slice(&a.col(q)[..=q]);
        }
        r
    }
}

fn scale(y: &mut [f64], weight: &[f64]) {
    let (re, im) = y.split_at_mut(weight.len());
    for ((re, im), w) in re.iter_mut().zip(im).zip(weight) {
        *re *= w;
        *im *= w;
    }
}

/// `R^-1 x` (`back` = false) or `R^-T x` for every column's own factor.
fn solve_factors(r: &[Mat], x: &mut [f64], transposed: bool) {
    let n = r.len();
    let nu = r[0].cols;
    let mut v = vec![0.0; nu];
    for (c, r) in r.iter().enumerate() {
        for (q, v) in v.iter_mut().enumerate() {
            *v = x[q * n + c];
        }
        if transposed {
            for q in 0..nu {
                let col = r.col(q);
                v[q] = (v[q] - dot(&col[..q], &v[..q])) / col[q];
            }
        } else {
            for q in (0..nu).rev() {
                let col = r.col(q);
                v[q] /= col[q];
                let k = v[q];
                axpy(-k, &col[..q], &mut v[..q]);
            }
        }
        for (q, v) in v.iter().enumerate() {
            x[q * n + c] = *v;
        }
    }
}

fn squares(r: &[Vec<f64>], low: &[f64]) -> f64 {
    r.iter().map(|r| dot(r, r)).sum::<f64>() + dot(low, low)
}

/// [`super::solve`] for a large model.
pub(super) fn solve(d: &Data, m: &mut Model, ridge: f64) {
    let (n, kk) = (d.n, d.w.len());
    let u = Unknowns::new(m);
    let pr = Problem::new(d, m, &u);
    let ridge = if ridge > LEAST_RIDGE {
        ridge
    } else {
        LEAST_RIDGE
    };
    // what is there already: the values at 0
    let base: Vec<(Vec<C64>, Vec<C64>)> = d.w.iter().map(|w| m.ends(*w)).collect();
    let x = each(n, work(d, pr.nu), |i| {
        let mut weight = vec![vec![0.0; kk]; 2 * n];
        let mut r = vec![vec![0.0; 2 * kk]; 2 * n];
        for k in 0..kk {
            let parts = [
                (&d.se[k], &d.se0, &base[k].0),
                (&d.so[k], &d.so0, &base[k].1),
            ];
            for (part, (want, zero, have)) in parts.into_iter().enumerate() {
                for c in 0..n {
                    let s = want[i * n + c];
                    let dev = abs(C64::new(s.re - zero[i * n + c], s.im));
                    let dev = if dev > 1.0 { 1.0 } else { dev };
                    let dev = if dev < WEIGHT_FLOOR {
                        WEIGHT_FLOOR
                    } else {
                        dev
                    };
                    let wt = 1.0 / dev * d.weights.as_ref().map_or(1.0, |w| w.density[k]);
                    let e = sub(s, have[i * n + c]);
                    let at = part * n + c;
                    weight[at][k] = wt;
                    (r[at][k], r[at][kk + k]) = (wt * e.re, wt * e.im);
                }
            }
        }
        // sizes of the columns, the echoes left out
        let mut hold = vec![0.0; pr.nu * n];
        for (hold, phi) in hold.chunks_mut(n).zip(&pr.phi) {
            for (c, hold) in hold.iter_mut().enumerate() {
                let mut s = 0.0;
                for wt in [&weight[c], &weight[n + c]] {
                    for (k, w) in wt.iter().enumerate() {
                        s += w * w * (phi[k] * phi[k] + phi[kk + k] * phi[kk + k]);
                    }
                }
                *hold = ridge * s.sqrt();
            }
        }
        let factors: Vec<Mat> = (0..n).map(|c| pr.factor(c, &weight, &hold)).collect();
        let mut x = vec![0.0; pr.nu * n];
        // rows of the ridge: wanted 0
        let mut low = vec![0.0; pr.nu * n];
        let gradient = |r: &[Vec<f64>], low: &[f64]| {
            let mut g = pr.back(r, &weight);
            for ((g, h), l) in g.iter_mut().zip(&hold).zip(low) {
                *g += h * l;
            }
            solve_factors(&factors, &mut g, true);
            g
        };
        let mut s = gradient(&r, &low);
        let mut p = s.clone();
        let mut now = dot(&s, &s);
        let end = CLOSE * CLOSE * now;
        for _ in 0..MOST_STEPS {
            // written so that NaN ends it
            if !(now > end) || work::stopped() {
                break;
            }
            work::add(step(d, pr.nu as f64));
            let mut dir = p.clone();
            solve_factors(&factors, &mut dir, false);
            let q = pr.values(&dir, &weight);
            let ql: Vec<f64> = dir.iter().zip(&hold).map(|(d, h)| d * h).collect();
            let a = now / squares(&q, &ql);
            if !a.is_finite() {
                break;
            }
            axpy(a, &dir, &mut x);
            for (r, q) in r.iter_mut().zip(&q) {
                axpy(-a, q, r);
            }
            axpy(-a, &ql, &mut low);
            s = gradient(&r, &low);
            let next = dot(&s, &s);
            let b = next / now;
            for (p, s) in p.iter_mut().zip(&s) {
                *p = s + b * *p;
            }
            now = next;
        }
        x
    });
    u.apply(m, |q, e| x[e / n][q * n + e % n]);
}

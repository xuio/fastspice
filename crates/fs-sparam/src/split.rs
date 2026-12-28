//! The correction of a model with many ports by splitting: the smallest change of the coefficients for
//! which no singular value at the known points is above its aim.
//!
//! Many singular values lie at their aims there, and a list of linear conditions would have thousands of
//! rows. Here every point keeps its whole matrix: `Z_i = S_i(dx)` with `|Z_i| <= aim_i`, by the alternating
//! direction method of multipliers (Boyd et al., Foundations and Trends in Machine Learning 3 (2011) 1,
//! sections 3.1, 3.4.3 and 5): in turn the best change for given `Z_i - U_i`, which is one linear system with the
//! same matrix every time, and `Z_i` = the nearest matrix within the aim, which cuts the singular values.

use crate::change::{Metric, Point};
use crate::dense::svd;
use crate::linalg::{Mat, axpy, dot, each, inverse_upper};
use crate::passive::sigma_from;
use crate::rational::cholesky_solve;
use crate::{C64, work};

/// Weight of the points against the size of the change, in units of what makes both equal. The end is the same
/// with every weight; with this one the first steps are the fastest (packages with 64 ports).
const WEIGHT: f64 = 10.0;
/// Over-relaxation, sec. 3.4.3 of the source.
const RELAX: f64 = 1.6;
/// Steps of one solution. The next one goes on from there, with more points.
const STEPS: usize = 60;
/// A step that moves the values by less than this part of their change so far is a small one.
const SETTLED: f64 = 3e-3;
/// Work of one singular value decomposition, in units of `p^3`.
const SVD: usize = 500;
/// Steps that [`Past`] knows.
const PAST: usize = 15;

/// A matrix per point.
type Values = Vec<Vec<C64>>;

/// One point: basis, value of the original model, the aim, and how far above 1 the solution may end.
pub(crate) struct Place {
    pub phi: Vec<C64>,
    pub first: Vec<C64>,
    pub aim: f64,
    pub allowed: f64,
}

/// What stays from one solution to the next.
#[derive(Default)]
pub(crate) struct Split {
    /// Multipliers of the points in units of `rho`, the sums of their singular values, and the weights `rho`.
    u: Vec<Vec<C64>>,
    sums: Vec<f64>,
    rho: Vec<f64>,
    /// The change so far.
    dx: Vec<Vec<f64>>,
}

/// `H_e^-1` with the points added: `(H_e + c sum rho_i phi_i phi_i^T)^-1 = L (I + W^T W)^-1 L^T`.
fn with_points(l: &Mat, places: &[Place], rho: &[f64], twice: f64) -> Option<Mat> {
    let nb = l.cols;
    let mut g = Mat::zeros(nb, nb);
    let mut w = vec![0.0; nb];
    for (p, r) in places.iter().zip(rho) {
        let k = (r * twice).sqrt();
        for part in 0..2 {
            for (q, w) in w.iter_mut().enumerate() {
                let c = &l.col(q)[..=q];
                let v = c.iter().zip(&p.phi);
                *w = k * v
                    .map(|(c, v)| c * if part == 0 { v.re } else { v.im })
                    .sum::<f64>();
            }
            for q in 0..nb {
                axpy(w[q], &w[..=q], &mut g.col_mut(q)[..=q]);
            }
        }
    }
    // upper factor R with R^T R = I + W^T W
    for q in 0..nb {
        for i in 0..=q {
            let s = dot(&g.col(i)[..i], &g.col(q)[..i]);
            let v = g.at(i, q) - s + if i == q { 1.0 } else { 0.0 };
            g.col_mut(q)[i] = if i == q { v.sqrt() } else { v / g.at(i, i) };
        }
    }
    let r = inverse_upper(&g)?;
    let mut out = Mat::zeros(nb, nb);
    for q in 0..nb {
        for k in 0..=q {
            let v = r.at(k, q);
            let c = &l.col(k)[..=k];
            axpy(v, c, &mut out.col_mut(q)[..=k]);
        }
    }
    Some(out)
}

pub(crate) struct Problem<'a> {
    pub p: usize,
    pub sym: bool,
    pub entries: &'a [(usize, usize)],
    pub inverse: &'a [Mat],
    pub metric: &'a (dyn Fn(Vec<Mat>) -> Metric + Sync),
}

/// Work of one [`Problem::solve`] with so many places, entries, unknowns of each and ports.
pub(crate) fn work_of(places: usize, ne: usize, nb: usize, p: usize) -> f64 {
    let step = places * p * p * (4 * nb + (SVD + 8) * p) + 8 * ne * places * nb;
    (ne * nb * nb * (4 * places + 2 * nb)) as f64 + STEPS as f64 * step as f64
}

impl Split {
    /// The square of the size of the change from the multipliers, and what of it comes from aims below `top`.
    pub fn shares(&self, places: &[Place], top: f64) -> (f64, f64) {
        let (mut all, mut deep) = (0.0, 0.0);
        for (((x, u), sum), r) in places.iter().zip(&self.u).zip(&self.sums).zip(&self.rho) {
            let now: f64 = (u.iter().zip(&x.first))
                .map(|(u, s)| u.re * s.re + u.im * s.im)
                .sum();
            all += r * (now - x.aim * sum);
            deep += r * (top - x.aim) * sum;
        }
        (all, deep)
    }
}

impl Problem<'_> {
    /// The change of every entry, after [`STEPS`] or once every point is as low as it has to be. `None`: a value is
    /// not finite.
    pub fn solve(
        &self,
        places: &[Place],
        known: &[Point],
        split: &mut Split,
    ) -> Option<Vec<Vec<f64>>> {
        let (p, ne, nb) = (self.p, self.entries.len(), self.inverse[0].cols);
        let pp = p * p;
        for k in &known[split.rho.len()..] {
            split.rho.push(WEIGHT / k.spread());
            split.u.push(vec![C64::new(0.0, 0.0); pp]);
            split.sums.push(0.0);
        }
        let twice = |e: usize| {
            if self.sym && self.entries[e].0 != self.entries[e].1 {
                2.0
            } else {
                1.0
            }
        };
        let flops = (ne * nb * nb * (4 * places.len() + 2 * nb)) as f64;
        work::add(flops);
        let inverse = each(ne, flops, |e| {
            with_points(&self.inverse[e], places, &split.rho, twice(e))
        });
        let m = (self.metric)(inverse.into_iter().collect::<Option<Vec<Mat>>>()?);
        if split.dx.is_empty() {
            split.dx = vec![vec![0.0; nb]; ne];
        }
        // the value at every point, and whether that is low enough
        let values = |dx: &[Vec<f64>]| -> Vec<(Vec<C64>, bool)> {
            let flops = (places.len() * pp * (4 * nb + 8 * p)) as f64;
            work::add(flops);
            each(places.len(), flops, |q| {
                let x = &places[q];
                let mut s = x.first.clone();
                for (dx, (i, j)) in dx.iter().zip(self.entries) {
                    let (mut re, mut im) = (0.0, 0.0);
                    for (d, f) in dx.iter().zip(&x.phi) {
                        re += d * f.re;
                        im += d * f.im;
                    }
                    for (a, b) in [(*i, *j), (*j, *i)] {
                        let v = &mut s[a * p + b];
                        (v.re, v.im) = (v.re + re, v.im + im);
                        if !self.sym || i == j {
                            break;
                        }
                    }
                }
                let low = sigma_from(p, &s, 1.0 + x.allowed).is_none();
                (s, low)
            })
        };
        let mut last = values(&split.dx);
        // V = Z + U
        let mut v: Vec<Vec<C64>> = (last.iter().zip(&split.u))
            .map(|(s, u)| {
                s.0.iter()
                    .zip(u)
                    .map(|(s, u)| C64::new(s.re + u.re, s.im + u.im))
                    .collect()
            })
            .collect();
        let mut past = Past::default();
        for _ in 0..STEPS {
            work::stopped();
            // U = what is above the aim, Z = the rest
            let flops = (places.len() * pp * SVD * p) as f64;
            work::add(flops);
            let u = each(places.len(), flops, |q| above(p, &v[q], places[q].aim));
            (split.u, split.sums) = u
                .into_iter()
                .collect::<Option<Vec<_>>>()?
                .into_iter()
                .unzip();
            // sum rho_i (Z_i - U_i - S_i) for every entry
            let flops = (ne * places.len() * 4 * nb) as f64;
            work::add(2.0 * flops);
            let b = each(ne, flops, |e| {
                let (i, j) = self.entries[e];
                let mut b = vec![0.0; nb];
                for (q, x) in places.iter().enumerate() {
                    let at = |k: usize| {
                        let (v, u, s) = (v[q][k], split.u[q][k], x.first[k]);
                        (v.re - 2.0 * u.re - s.re, v.im - 2.0 * u.im - s.im)
                    };
                    let mut v = at(i * p + j);
                    if self.sym && i != j {
                        let t = at(j * p + i);
                        v = (v.0 + t.0, v.1 + t.1);
                    }
                    let r = split.rho[q];
                    for (b, f) in b.iter_mut().zip(&x.phi) {
                        *b += r * (v.0 * f.re + v.1 * f.im);
                    }
                }
                b
            });
            split.dx = m.solve_all(&b.concat());
            let now = values(&split.dx);
            // low enough alone is not enough: the change can still be far from the smallest one
            let (mut moved, mut size) = (0.0, 0.0);
            for ((s, t), x) in now.iter().zip(&last).zip(places) {
                for ((s, t), f) in s.0.iter().zip(&t.0).zip(&x.first) {
                    let far = |a: &C64, b: &C64| {
                        let (re, im) = (a.re - b.re, a.im - b.im);
                        re * re + im * im
                    };
                    moved += far(s, t);
                    size += far(s, f);
                }
            }
            let settled = moved <= SETTLED * SETTLED * size;
            if settled && now.iter().all(|x| x.1) || work::over() {
                break;
            }
            // the next V: Z + U with Z over-relaxed
            let next: Vec<Vec<C64>> = each(places.len(), (places.len() * pp * 8) as f64, |q| {
                (now[q].0.iter().zip(&v[q]).zip(&split.u[q]))
                    .map(|((s, v), u)| {
                        let r = |s: f64, v: f64, u: f64| RELAX * s + (1.0 - RELAX) * (v - u) + u;
                        C64::new(r(s.re, v.re, u.re), r(s.im, v.im, u.im))
                    })
                    .collect()
            });
            past.next(&mut v, next, &split.rho);
            last = now;
        }
        Some(split.dx.clone())
    }
}

/// `sum (s_q - aim) u_q v_q^H` over the singular values above `aim`, and `sum (s_q - aim)`.
fn above(p: usize, y: &[C64], aim: f64) -> Option<(Vec<C64>, f64)> {
    let mut u = vec![C64::new(0.0, 0.0); p * p];
    let mut sum = 0.0;
    if sigma_from(p, y, aim).is_none() {
        return Some((u, sum));
    }
    let d = svd(p, y)?;
    for q in (0..p).filter(|q| d.s[*q] > aim) {
        let k = d.s[q] - aim;
        sum += k;
        for (a, row) in d.u[q * p..].iter().zip(u.chunks_mut(p)) {
            for (b, to) in d.v[q * p..].iter().zip(row) {
                to.re += k * (a.re * b.re + a.im * b.im);
                to.im += k * (a.im * b.re - a.re * b.im);
            }
        }
    }
    Some((u, sum))
}

/// The last steps, for a better next one: Anderson's method, D. G. Anderson, J. ACM 12 (1965) 547; type II as in
/// H. F. Walker, P. Ni, SIAM J. Numer. Anal. 49 (2011) 1715. Once the singular values at their aims stay the
/// same the iteration is nearly linear, and this ends it like GMRES.
#[derive(Default)]
struct Past {
    /// Differences of the residuals and of the images `G` between steps.
    df: Vec<Values>,
    dg: Vec<Values>,
    last: Option<(Values, Values)>,
    best: f64,
}

impl Past {
    /// `v` = the next point after `g` = the image of `v`.
    fn next(&mut self, v: &mut Values, g: Values, rho: &[f64]) {
        let n = v.len();
        let minus = |a: &[Vec<C64>], b: &[Vec<C64>]| -> Values {
            each(n, (n * v[0].len() * 4) as f64, |q| {
                a[q].iter()
                    .zip(&b[q])
                    .map(|(a, b)| C64::new(a.re - b.re, a.im - b.im))
                    .collect()
            })
        };
        let product = |a: &[Vec<C64>], b: &[Vec<C64>]| -> f64 {
            let one = |q: usize| {
                a[q].iter()
                    .zip(&b[q])
                    .map(|(a, b)| a.re * b.re + a.im * b.im)
                    .sum::<f64>()
            };
            let parts = each(n, (n * v[0].len() * 4) as f64, one);
            parts.iter().zip(rho).map(|(x, r)| r * x).sum()
        };
        let f = minus(&g, v);
        let size = product(&f, &f).sqrt();
        if let Some((lf, lg)) = &self.last {
            self.df.push(minus(&f, lf));
            self.dg.push(minus(&g, lg));
            if self.df.len() > PAST {
                self.df.remove(0);
                self.dg.remove(0);
            }
        }
        // a step that made it worse: from here on again
        if self.last.is_none() || size < self.best {
            self.best = size;
        } else if size > 2.0 * self.best {
            self.df.clear();
            self.dg.clear();
            self.best = size;
        }
        let k = self.df.len();
        let mut to = g.clone();
        if k > 0 {
            // least squares by the normal equations with a small ridge
            let mut a = Mat::zeros(k, k);
            for i in 0..k {
                for j in 0..=i {
                    a.col_mut(j)[i] = product(&self.df[i], &self.df[j]);
                }
            }
            let trace: f64 = (0..k).map(|i| a.at(i, i)).sum();
            for i in 0..k {
                a.col_mut(i)[i] += 1e-10 * trace;
            }
            let b = self.df.iter().map(|d| product(d, &f)).collect();
            let b = cholesky_solve(a, b).filter(|b| b.iter().all(|x| x.is_finite()));
            if let Some(b) = b {
                to = each(n, (n * v[0].len() * 4 * k) as f64, |q| {
                    let mut to = g[q].clone();
                    for (x, d) in b.iter().zip(&self.dg) {
                        for (t, d) in to.iter_mut().zip(&d[q]) {
                            (t.re, t.im) = (t.re - x * d.re, t.im - x * d.im);
                        }
                    }
                    to
                });
            }
        }
        self.last = Some((f, g));
        *v = to;
    }
}

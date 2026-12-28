//! CMA-ES: a normal cloud of points whose centre, width and shape follow the better half.
//! Formulas and constants: N. Hansen, "The CMA Evolution Strategy: A Tutorial",
//! arXiv:1604.00772, Table 1 and Appendix C, with positive weights only. Two differences:
//!
//! * the Cholesky factor A of C (C = A A^T) replaces the symmetric square root; the path of the
//!   step size then uses A^-1 y, which differs from C^(-1/2) y by a rotation only;
//! * on a grid the width of each parameter is kept large enough to reach the next grid value
//!   (the aim of "CMA-ES with margin", arXiv:2205.13482, in a simpler form).
//!
//! Sums run in index order, without fused multiply-add: the same bits on every platform.

#![allow(clippy::needless_range_loop)] // matrix code: the index is the coordinate

use super::simplex::clip;
use super::{Context, Score};
use crate::draw::inverse_normal;

/// The constants of one problem size.
struct Constants {
    lambda: usize,
    weights: Vec<f64>,
    mu_eff: f64,
    c_sigma: f64,
    d_sigma: f64,
    c_c: f64,
    c_1: f64,
    c_mu: f64,
    /// Expected length of a standard normal vector.
    chi: f64,
    /// Generations without progress that end a descent.
    stall: usize,
    /// Smallest standard deviation per parameter (0 = continuous).
    floor: Vec<f64>,
}

impl Constants {
    fn new(c: &Context) -> Constants {
        let dim = c.space.params().len();
        let n = dim as f64;
        let lambda = 4 + (3.0 * fs_libm::log(n)) as usize;
        let l = lambda as f64;
        let raw: Vec<f64> = (0..lambda / 2)
            .map(|i| fs_libm::log((l + 1.0) / 2.0) - fs_libm::log((i + 1) as f64))
            .collect();
        let sum: f64 = raw.iter().sum();
        let weights: Vec<f64> = raw.iter().map(|w| w / sum).collect();
        let m = 1.0 / weights.iter().map(|w| w * w).sum::<f64>();
        let c_sigma = (m + 2.0) / (n + m + 5.0);
        let grow = ((m - 1.0) / (n + 1.0)).sqrt() - 1.0;
        let c_1 = 2.0 / ((n + 1.3) * (n + 1.3) + m);
        let c_mu = 2.0 * (m - 2.0 + 1.0 / m) / ((n + 2.0) * (n + 2.0) + m);
        // the chance to leave the cell is at least 1/(n lambda) per point
        let reach = -inverse_normal(0.5 / (n * l));
        Constants {
            lambda,
            weights,
            mu_eff: m,
            c_sigma,
            d_sigma: 1.0 + 2.0 * if grow > 0.0 { grow } else { 0.0 } + c_sigma,
            c_c: (4.0 + m / n) / (n + 4.0 + 2.0 * m / n),
            c_1,
            c_mu: if c_mu < 1.0 - c_1 { c_mu } else { 1.0 - c_1 },
            chi: n.sqrt() * (1.0 - 1.0 / (4.0 * n) + 1.0 / (21.0 * n * n)),
            stall: 10 + (30.0 * n / l).ceil() as usize,
            floor: (c.space.params().iter())
                .map(|p| 0.5 * p.grid_step() / reach)
                .collect(),
        }
    }
}

/// Lower triangle `A` with `A A^T = c`, row by row (n x n, rows first); `None` when a squared
/// pivot falls below 1e-20.
pub(super) fn cholesky(c: &[f64], n: usize) -> Option<Vec<f64>> {
    let mut a = vec![0.0; n * n];
    for i in 0..n {
        for j in 0..=i {
            let mut s = c[i * n + j];
            for k in 0..j {
                s -= a[i * n + k] * a[j * n + k];
            }
            if i == j {
                if s.is_nan() || s < 1e-20 {
                    return None;
                }
                a[i * n + i] = s.sqrt();
            } else {
                a[i * n + j] = s / a[j * n + j];
            }
        }
    }
    Some(a)
}

pub(super) struct Cma {
    k: Constants,
    /// Width of the first descent; later ones use 0.2.
    first_sigma: f64,
    running: bool,
    restarts: u64,
    generation: i32,
    since: usize,
    descent_best: Option<Score>,
    mean: Vec<f64>,
    sigma: f64,
    c: Vec<f64>,
    a: Vec<f64>,
    p_sigma: Vec<f64>,
    p_c: Vec<f64>,
    asked: Vec<Vec<f64>>,
}

impl Cma {
    pub fn new(c: &Context, start: Vec<f64>, sigma: f64) -> Cma {
        Cma {
            k: Constants::new(c),
            first_sigma: sigma,
            running: false,
            restarts: 0,
            generation: 0,
            since: 0,
            descent_best: None,
            mean: start,
            sigma,
            c: vec![],
            a: vec![],
            p_sigma: vec![],
            p_c: vec![],
            asked: vec![],
        }
    }

    fn begin(&mut self, c: &Context) {
        let n = self.mean.len();
        let r = self.restarts;
        if r > 0 {
            // restarts: random point, best point, random, ...
            self.mean = if r % 2 == 0 {
                c.best.to_vec()
            } else {
                (0..n).map(|i| c.uniform(r, self.k.lambda, i)).collect()
            };
        }
        self.sigma = if r == 0 { self.first_sigma } else { 0.2 };
        self.c = (0..n * n)
            .map(|i| if i % (n + 1) == 0 { 1.0 } else { 0.0 })
            .collect();
        self.a = self.c.clone();
        self.p_sigma = vec![0.0; n];
        self.p_c = vec![0.0; n];
        self.generation = 0;
        self.since = 0;
        self.descent_best = None;
        self.running = true;
    }

    pub fn ask(&mut self, c: &Context) -> Vec<Vec<f64>> {
        if !self.running {
            self.begin(c);
        }
        let n = self.mean.len();
        self.asked = (0..self.k.lambda)
            .map(|k| {
                if k == 0 && self.generation == 0 && self.restarts == 0 {
                    return self.mean.clone();
                }
                let z: Vec<f64> = (0..n)
                    .map(|i| inverse_normal(c.uniform(self.restarts, k, i)))
                    .collect();
                (0..n)
                    .map(|i| {
                        let s: f64 = (0..=i).map(|j| self.a[i * n + j] * z[j]).sum();
                        clip(self.mean[i] + self.sigma * s)
                    })
                    .collect()
            })
            .collect();
        self.asked.clone()
    }

    pub fn tell(&mut self, scores: &[Score]) {
        let n = self.mean.len();
        let k = &self.k;
        let mut order: Vec<usize> = (0..scores.len()).collect();
        order.sort_by_key(|i| scores[*i]);
        self.generation += 1;
        let best = scores[order[0]];
        if self.descent_best.is_none_or(|b| best < b) {
            self.descent_best = Some(best);
            self.since = 0;
        } else {
            self.since += 1;
        }
        // steps of the better half and their weighted mean
        let y: Vec<Vec<f64>> = order[..k.weights.len()]
            .iter()
            .map(|i| {
                (self.asked[*i].iter().zip(&self.mean))
                    .map(|(x, m)| (x - m) / self.sigma)
                    .collect()
            })
            .collect();
        let mean_y: Vec<f64> = (0..n)
            .map(|i| k.weights.iter().zip(&y).map(|(w, y)| w * y[i]).sum())
            .collect();
        for i in 0..n {
            self.mean[i] += self.sigma * mean_y[i];
        }
        // t = A^-1 mean_y
        let mut t = vec![0.0; n];
        for i in 0..n {
            let s: f64 = (0..i).map(|j| self.a[i * n + j] * t[j]).sum();
            t[i] = (mean_y[i] - s) / self.a[i * n + i];
        }
        let g = (k.c_sigma * (2.0 - k.c_sigma) * k.mu_eff).sqrt();
        for i in 0..n {
            self.p_sigma[i] = (1.0 - k.c_sigma) * self.p_sigma[i] + g * t[i];
        }
        let length = self.p_sigma.iter().map(|p| p * p).sum::<f64>().sqrt();
        let settled = (1.0 - fs_libm::powi(1.0 - k.c_sigma, 2 * self.generation)).sqrt();
        let h = length / settled < (1.4 + 2.0 / (n as f64 + 1.0)) * k.chi;
        let g = (k.c_c * (2.0 - k.c_c) * k.mu_eff).sqrt();
        for i in 0..n {
            self.p_c[i] = (1.0 - k.c_c) * self.p_c[i] + if h { g * mean_y[i] } else { 0.0 };
        }
        let lost = if h {
            0.0
        } else {
            k.c_1 * k.c_c * (2.0 - k.c_c)
        };
        let keep = 1.0 - k.c_1 - k.c_mu + lost;
        for i in 0..n {
            for j in 0..=i {
                let half: f64 = (k.weights.iter().zip(&y))
                    .map(|(w, y)| w * y[i] * y[j])
                    .sum();
                let v =
                    keep * self.c[i * n + j] + k.c_1 * self.p_c[i] * self.p_c[j] + k.c_mu * half;
                self.c[i * n + j] = v;
                self.c[j * n + i] = v;
            }
        }
        let e = k.c_sigma / k.d_sigma * (length / k.chi - 1.0);
        let s = self.sigma * fs_libm::exp(if e < 1.0 { e } else { 1.0 });
        self.sigma = if s < 1.0 { s } else { 1.0 };
        // widths: at least the floor on a grid
        let mut widest = 0.0;
        for i in 0..n {
            let w = self.sigma * self.c[i * n + i].sqrt();
            let f = k.floor[i];
            if w < f && w > 0.0 {
                for j in 0..n {
                    self.c[i * n + j] *= f / w;
                    self.c[j * n + i] *= f / w;
                }
            }
            let w = if w < f { f } else { w };
            if w > widest {
                widest = w;
            }
        }
        let factor = cholesky(&self.c, n);
        self.running = self.since < k.stall && widest >= 1e-4 && factor.is_some();
        match factor {
            Some(a) if self.running => self.a = a,
            _ => self.restarts += 1,
        }
    }
}

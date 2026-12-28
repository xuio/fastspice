//! The smallest change that satisfies a growing set of linear conditions.

use crate::linalg::{axpy, dot};
use crate::work;

/// `min z^T M z` subject to `y_i^T z <= h_i`, in terms of the products `g_ij = y_i^T M^-1 y_j` alone.
/// Conditions are added in groups; [`Planes::solve`] goes on from the last solution, and conditions that
/// do not hold it are dropped. The minimum never falls, so a dropped one cannot make the sequence go
/// round in circles.
///
/// The dual active-set method of [`crate::linalg::dual_qp`]. The lowest index wins ties.
#[derive(Default)]
pub(crate) struct Planes {
    h: Vec<f64>,
    /// Multipliers: `z = -M^-1 sum l_i y_i`.
    l: Vec<f64>,
    /// The products, all rows whole.
    g: Vec<Vec<f64>>,
    /// Conditions with a multiplier, and the Cholesky factor of their products.
    act: Vec<usize>,
    chol: Vec<Vec<f64>>,
}

/// Added to the diagonal of the products, relative.
const RIDGE: f64 = 1e-12;

impl Planes {
    pub fn multipliers(&self) -> &[f64] {
        &self.l
    }

    /// The limits `h`.
    pub fn limits(&self) -> &[f64] {
        &self.h
    }

    /// Adds conditions. `g[i]`: the products of the new one `i` with all old ones and with the new
    /// ones `0..=i`. One without a direction (product 0 with itself) is never used.
    pub fn add(&mut self, g: Vec<Vec<f64>>, h: &[f64]) {
        for (mut g, h) in g.into_iter().zip(h) {
            assert_eq!(g.len(), self.h.len() + 1);
            for (old, new) in self.g.iter_mut().zip(&g) {
                old.push(*new);
            }
            g.reserve(16);
            self.g.push(g);
            self.h.push(*h);
            self.l.push(0.0);
        }
    }

    /// Finds the new solution. The answer says for every condition whether it stays; the others are gone.
    pub fn solve(&mut self) -> Vec<bool> {
        let n = self.h.len();
        let mut top = 0.0;
        for h in &self.h {
            if h.abs() > top {
                top = h.abs();
            }
        }
        let tol = 1e-10 * top;
        let mut barred = vec![false; n];
        let mut on = vec![false; n];
        for &i in &self.act {
            on[i] = true;
        }
        let mut r = vec![0.0; n];
        for _ in 0..6 * n + 20 {
            work::add((2 * n * (self.act.len() + 1)) as f64);
            if work::stopped() {
                break;
            }
            // the condition with the largest violation comes in
            r.fill(0.0);
            for &j in &self.act {
                axpy(-self.l[j], &self.g[j], &mut r);
            }
            let (mut k, mut most) = (n, 0.0);
            for i in 0..n {
                if !on[i] && !barred[i] && self.g[i][i] > 0.0 {
                    let r = r[i] - self.h[i];
                    if k == n || r > most {
                        (k, most) = (i, r);
                    }
                }
            }
            // written so that NaN ends the loop
            if k == n || !(most > tol) {
                break;
            }
            self.act.push(k);
            on[k] = true;
            self.settle(k, &mut on, &mut barred);
        }
        self.keep(&on);
        on
    }

    /// The multipliers of the active conditions after `k` came in: where one would turn negative the
    /// step is cut and that condition leaves.
    fn settle(&mut self, k: usize, on: &mut [bool], barred: &mut [bool]) {
        let g = &self.g[k];
        let mut c: Vec<f64> = Vec::with_capacity(self.act.len());
        for (row, j) in self.chol.iter().zip(&self.act) {
            let i = c.len();
            c.push((g[*j] - dot(&c, &row[..i])) / row[i]);
        }
        let d = g[k] * (1.0 + RIDGE) - dot(&c, &c);
        let floor = RIDGE * g[k];
        c.push(if d > floor { d } else { floor }.sqrt());
        self.chol.push(c);
        loop {
            let m = self.act.len();
            work::add((3 * m * m) as f64);
            let mut z: Vec<f64> = self.act.iter().map(|&i| -self.h[i]).collect();
            for i in 0..m {
                z[i] = (z[i] - dot(&self.chol[i][..i], &z[..i])) / self.chol[i][i];
            }
            for i in (0..m).rev() {
                z[i] /= self.chol[i][i];
                let t = z[i];
                axpy(-t, &self.chol[i][..i], &mut z[..i]);
            }
            let mut cut = 1.0;
            let mut whole = true;
            for (z, &i) in z.iter().zip(&self.act) {
                if !(*z > 0.0) {
                    whole = false;
                    let a = self.l[i] / (self.l[i] - z);
                    if a < cut {
                        cut = a;
                    }
                }
            }
            if whole {
                for (z, &i) in z.iter().zip(&self.act) {
                    self.l[i] = *z;
                }
                barred.fill(false);
                return;
            }
            let mut top = 0.0;
            for (z, &i) in z.iter().zip(&self.act) {
                self.l[i] += cut * (z - self.l[i]);
                if self.l[i] > top {
                    top = self.l[i];
                }
            }
            for q in (0..m).rev() {
                let i = self.act[q];
                if !(self.l[i] > 1e-14 * top) {
                    self.l[i] = 0.0;
                    on[i] = false;
                    // the one that just came in and leaves at once waits for the next change
                    barred[i] |= i == k;
                    self.leave(q);
                }
            }
            if self.act.is_empty() || self.act.len() == m {
                return;
            }
        }
    }

    /// Takes the active condition `q` out of the factor: rotations of neighbouring columns make it
    /// triangular again.
    fn leave(&mut self, q: usize) {
        self.act.remove(q);
        self.chol.remove(q);
        let m = self.chol.len();
        work::add((3 * (m - q) * (m - q)) as f64);
        let mut turn: Vec<(f64, f64)> = Vec::with_capacity(m - q);
        for c in &mut self.chol[q..] {
            for (j, (co, si)) in (q..).zip(&turn) {
                let (a, b) = (c[j], c[j + 1]);
                c[j] = co * a + si * b;
                c[j + 1] = co * b - si * a;
            }
            let b = c.pop().expect("two or more");
            let a = c.last_mut().expect("one or more");
            let r = (*a * *a + b * b).sqrt();
            turn.push((*a / r, b / r));
            *a = r;
        }
    }

    /// Only the conditions `on` stay.
    fn keep(&mut self, on: &[bool]) {
        let mut to = vec![0; on.len()];
        let mut n = 0;
        for (to, on) in to.iter_mut().zip(on) {
            *to = n;
            n += usize::from(*on);
        }
        for g in &mut self.g {
            retain(g, on);
        }
        retain(&mut self.g, on);
        retain(&mut self.h, on);
        retain(&mut self.l, on);
        for i in &mut self.act {
            *i = to[*i];
        }
    }
}

/// Only the elements `on` stay.
pub(crate) fn retain<T>(v: &mut Vec<T>, on: &[bool]) {
    let mut i = 0;
    v.retain(|_| {
        i += 1;
        on[i - 1]
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::linalg::tests::Rnd;

    /// The solution in one group and in small groups is the same; every condition holds, multipliers
    /// are positive, and only where a condition is met exactly.
    #[test]
    fn smallest_change() {
        let mut r = Rnd(7);
        for case in 0..200 {
            let (len, n) = (3 + case % 9, 1 + case % 34);
            // z = 0.3 fits, so there is a solution
            let rows: Vec<(Vec<f64>, f64)> = (0..n)
                .map(|_| {
                    let y: Vec<f64> = (0..len).map(|_| r.u()).collect();
                    let h = 0.3 * y.iter().sum::<f64>() + 0.1 * r.u().abs();
                    (y, h)
                })
                .collect();
            let mut all = Vec::new();
            for group in [n, 2, 5] {
                let mut p = Planes::default();
                let mut left: Vec<&(Vec<f64>, f64)> = Vec::new();
                let mut z = vec![0.0; len];
                let mut last = 0.0;
                for _ in 0..400 {
                    let old = left.len();
                    let new = rows.iter().filter(|(y, h)| dot(y, &z) > h + 1e-9);
                    left.extend(new.take(group));
                    if left.len() == old {
                        break;
                    }
                    let product = |i: usize| (0..=i).map(|j| dot(&left[i].0, &left[j].0)).collect();
                    let h: Vec<f64> = left[old..].iter().map(|x| x.1).collect();
                    p.add((old..left.len()).map(product).collect(), &h);
                    let on = p.solve();
                    retain(&mut left, &on);
                    assert_eq!(left.len(), p.multipliers().len());
                    z.fill(0.0);
                    for ((y, _), l) in left.iter().zip(p.multipliers()) {
                        assert!(*l > 0.0);
                        axpy(-l, y, &mut z);
                    }
                    for (y, h) in &left {
                        let off = (dot(y, &z) - h).abs();
                        assert!(off < 1e-7, "{case} {group}: {off:e}");
                    }
                    let size = dot(&z, &z);
                    assert!(size >= last - 1e-9, "{case}: {size} {last}");
                    last = size;
                }
                assert!(rows.iter().all(|(y, h)| dot(y, &z) <= h + 1e-9), "{case}");
                all.push(z);
            }
            for z in &all {
                assert!(
                    z.iter().zip(&all[0]).all(|(a, b)| (a - b).abs() < 1e-7),
                    "{case}"
                );
            }
        }
    }
}

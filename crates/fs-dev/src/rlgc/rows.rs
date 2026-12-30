//! The rows of a table in `.ac`, `.noise` and `.op` ("Rows"): R, L, G and C
//! equal the table at its rows, whatever the fit does there. Between two rows the matrices are
//! mixed with weights that sum to 1, then each conductor is scaled to its own value, so that they
//! stay positive (semi)definite and C keeps the signs of the Maxwell form. The own value has the
//! shape of the fit between the rows and the ratio table / fit goes from the one of the first to
//! that of the second row on a straight line in log-log scale.

use super::fit::Foster;
use super::foster_at;
use fs_sparam::C64;

/// One matrix over the rows, and the diagonal of the fit there.
#[derive(Clone, Debug)]
struct Matrix {
    table: Vec<Vec<f64>>,
    fit: Vec<Vec<f64>>,
}

/// The tables of one line. Row 0 of `loss` is at 0 Hz.
#[derive(Clone, Debug)]
pub struct TableRows {
    n: usize,
    /// rad/s, `w[0] = 0`.
    w: Vec<f64>,
    /// R and G.
    loss: [Matrix; 2],
    /// L and C from the first frequency above 0 on (entry `k` belongs to `w[k + 1]`); `None` with
    /// `causal=RG`, where they are those of the fit.
    store: Option<[Matrix; 2]>,
}

/// The matrices of a table file over the frequency.
pub struct Given<'a> {
    pub f: &'a [f64],
    pub r: &'a [Vec<f64>],
    pub l: &'a [Vec<f64>],
    pub g: &'a [Vec<f64>],
    pub c: &'a [Vec<f64>],
}

impl TableRows {
    pub fn new(t: &Given, z: &Foster, y: &Foster, causal_rg: bool) -> TableRows {
        let n = z.n;
        let dc = usize::from(t.f[0] == 0.0);
        let above = &t.f[dc..];
        let mut w = vec![0.0];
        w.extend(above.iter().map(|f| 2.0 * std::f64::consts::PI * f));
        let at = |m: &Foster, w: f64| {
            let mut v = vec![C64::new(0.0, 0.0); n * n];
            foster_at(m, w, &mut v);
            v
        };
        let loss = |m: &Foster, t: &[Vec<f64>]| {
            // without a row at 0 Hz the value of the fit is used there (and named in the log)
            let first = if dc == 1 { t[0].clone() } else { m.r0.clone() };
            let mut table = vec![first];
            table.extend(t[dc..].iter().cloned());
            let fit = (w.iter())
                .map(|&w| {
                    let v = at(m, w);
                    (0..n).map(|i| v[i * n + i].re).collect()
                })
                .collect();
            Matrix { table, fit }
        };
        let store = |m: &Foster, t: &[Vec<f64>]| Matrix {
            table: t[dc..].to_vec(),
            fit: (w[1..].iter())
                .map(|&w| {
                    let v = at(m, w);
                    (0..n).map(|i| v[i * n + i].im / w).collect()
                })
                .collect(),
        };
        TableRows {
            n,
            loss: [loss(z, t.r), loss(y, t.g)],
            store: (!causal_rg).then(|| [store(z, t.l), store(y, t.c)]),
            w,
        }
    }

    /// Replaces the values of the fit at `w` in `z` and `y`.
    pub fn follow(&self, w: f64, z: &mut [C64], y: &mut [C64]) {
        let n = self.n;
        let mut m = vec![0.0; n * n];
        let mut now = vec![0.0; n];
        let last = self.w.len() - 1;
        // the row at or below w
        let k = self.w.partition_point(|v| *v <= w).max(1) - 1;
        let t = if k == last || w == self.w[k] {
            0.0
        } else if k == 0 {
            w / self.w[1]
        } else {
            fs_libm::log(w / self.w[k]) / fs_libm::log(self.w[k + 1] / self.w[k])
        };
        for (of, out) in self.loss.iter().zip([&mut *z, &mut *y]) {
            for (i, v) in now.iter_mut().enumerate() {
                *v = out[i * n + i].re;
            }
            of.mix(k, t, w > self.w[last], &now, &mut m);
            for (o, m) in out.iter_mut().zip(&m) {
                o.re = *m;
            }
        }
        let Some(store) = self.store.as_ref().filter(|_| w > 0.0) else {
            return;
        };
        for (of, out) in store.iter().zip([z, y]) {
            for (i, v) in now.iter_mut().enumerate() {
                *v = out[i * n + i].im / w;
            }
            // below the first frequency there is no usable L: that row and the shape of the fit
            let (k, t, beyond) = if k == 0 {
                (0, 0.0, true)
            } else {
                (k - 1, t, w > self.w[last])
            };
            of.mix(k, t, beyond, &now, &mut m);
            for (o, m) in out.iter_mut().zip(&m) {
                o.im = w * *m;
            }
        }
    }
}

impl Matrix {
    /// The matrix the share `t` of the way from row `k` to the next one, or (`beyond`) outside the
    /// rows, next to row `k`. `now`: the diagonal of the fit there.
    fn mix(&self, k: usize, t: f64, beyond: bool, now: &[f64], out: &mut [f64]) {
        let n = now.len();
        let (a, fa) = (&self.table[k], &self.fit[k]);
        out.copy_from_slice(a);
        if t == 0.0 && !beyond {
            return;
        }
        let b = if beyond { k } else { k + 1 };
        let (b, fb) = (&self.table[b], &self.fit[b]);
        for (o, b) in out.iter_mut().zip(b) {
            *o = (1.0 - t) * *o + t * b;
        }
        for i in 0..n {
            let ii = i * n + i;
            // the scale of conductor i below: its row and column, so the diagonal twice
            let (ma, mb, mixed) = (a[ii], b[ii], out[ii]);
            if !(mixed > 0.0 && now[i] > 0.0) {
                continue;
            }
            let own = if ma > 0.0 && mb > 0.0 && fa[i] > 0.0 && fb[i] > 0.0 {
                let (la, lb) = (fs_libm::log(ma / fa[i]), fs_libm::log(mb / fb[i]));
                now[i] * fs_libm::exp((1.0 - t) * la + t * lb)
            } else {
                let fit = (1.0 - t) * fa[i] + t * fb[i];
                if !(fit > 0.0) {
                    continue;
                }
                mixed * (now[i] / fit)
            };
            let s = (own / mixed).sqrt();
            for j in 0..n {
                out[i * n + j] *= s;
                out[j * n + i] *= s;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::fit::{Reactive, fit, min_eigen_scaled};
    use super::*;
    use std::f64::consts::PI;

    struct Table {
        f: Vec<f64>,
        m: [Vec<Vec<f64>>; 4],
    }
    impl Table {
        fn rows(&self, n: usize) -> TableRows {
            let [r, l, g, c] = &self.m;
            let z = fit(n, &self.f, r, l, Reactive::Given);
            let y = fit(n, &self.f, g, c, Reactive::Given);
            let f = &self.f;
            TableRows::new(&Given { f, r, l, g, c }, &z, &y, false)
        }
    }
    /// R, L, G, C per metre at `f`.
    fn read(t: &TableRows, fits: &[Foster; 2], f: f64) -> [Vec<f64>; 4] {
        let (w, n) = (2.0 * PI * f, t.n);
        let mut v = [0, 1].map(|_| vec![C64::new(0.0, 0.0); n * n]);
        let [z, y] = &mut v;
        foster_at(&fits[0], w, z);
        foster_at(&fits[1], w, y);
        t.follow(w, z, y);
        let re = |v: &[C64]| v.iter().map(|v| v.re).collect::<Vec<f64>>();
        let im = |v: &[C64]| v.iter().map(|v| v.im / w).collect::<Vec<f64>>();
        [re(z), im(z), re(y), im(y)]
    }

    /// Random passive tables, most of them not causal: the rows come back, and between and beside
    /// them the matrices stay those of a passive line.
    #[test]
    fn random_tables_are_followed_and_stay_passive() {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut rnd = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 11) as f64 / (1u64 << 53) as f64
        };
        for case in 0..60 {
            let n = 1 + case % 3;
            let dc = case % 2 == 0;
            let mut f = if dc { vec![0.0] } else { vec![] };
            f.extend((0..5).map(|k| 1e6 * fs_libm::pow(10.0, 0.6 * f64::from(k))));
            // A A' plus some diagonal: positive definite; G is 0 in every third table
            let mut psd = |size: f64, sign: f64| {
                let a: Vec<f64> = (0..n * n).map(|_| rnd()).collect();
                let mut m = vec![0.0; n * n];
                for i in 0..n {
                    for j in 0..n {
                        let s: f64 = (0..n).map(|k| a[i * n + k] * a[j * n + k]).sum();
                        m[i * n + j] = size * if i == j { s + 0.1 } else { sign * s / 3.0 };
                    }
                }
                m
            };
            let g = if case % 3 == 0 { 0.0 } else { 1e-3 };
            let mut col = |size: f64, sign: f64| f.iter().map(|_| psd(size, sign)).collect();
            let m = [col(5.0, 1.0), col(3e-7, 1.0), col(g, 1.0), col(1e-10, -1.0)];
            let t = Table { f, m };
            let rows = t.rows(n);
            let fits =
                [(0, 1), (2, 3)].map(|(a, b)| fit(n, &t.f, &t.m[a], &t.m[b], Reactive::Given));
            for (k, &f) in t.f.iter().enumerate().skip(usize::from(dc)) {
                let v = read(&rows, &fits, f);
                for (v, m) in v.iter().zip(&t.m) {
                    let size = m[k].iter().fold(0.0, |a: f64, b| fs_spec::fmax(a, b.abs()));
                    for (a, b) in v.iter().zip(&m[k]) {
                        assert!((a - b).abs() <= 1e-9 * size, "{case} at {f:e}: {a} {b}");
                    }
                }
            }
            for i in 0..80 {
                let f = 1e5 * fs_libm::pow(10.0, f64::from(i) / 16.0);
                let v = read(&rows, &fits, f);
                for (what, v) in ["R", "L", "G", "C"].iter().zip(&v) {
                    assert!(v.iter().all(|v| v.is_finite()));
                    let e = min_eigen_scaled(n, v);
                    assert!(e > -1e-9, "{case}: {what} at {f:e}: {e:e}");
                }
                assert!((0..n * n).all(|k| k / n == k % n || v[3][k] <= 0.0));
            }
        }
    }

    /// R = 0.5/(1 + (f/1 MHz)^2) falls and L rises, which the fit cannot follow. At the rows
    /// the table, between them near the true curve (10 rows per decade: within 1 %).
    #[test]
    fn a_falling_resistance() {
        let law = |f: f64| {
            let d = 1.0 + (f / 1e6) * (f / 1e6);
            (0.5 / d, 250e-9 - 0.5 / (2.0 * PI * 1e6) / d)
        };
        let mut f = vec![0.0];
        f.extend((0..=30).map(|k| 1e5 * fs_libm::pow(10.0, 0.1 * f64::from(k))));
        let one = |g: &dyn Fn(f64) -> f64| f.iter().map(|f| vec![g(*f)]).collect::<Vec<_>>();
        let m = [
            one(&|f| law(f).0),
            one(&|f| law(f).1),
            one(&|_| 0.0),
            one(&|_| 1e-10),
        ];
        let t = Table { f, m };
        let rows = t.rows(1);
        let fits = [(0, 1), (2, 3)].map(|(a, b)| fit(1, &t.f, &t.m[a], &t.m[b], Reactive::Given));
        for i in 0..=300 {
            let f = 1e5 * fs_libm::pow(10.0, 0.01 * f64::from(i));
            let [r, l, g, c] = read(&rows, &fits, f);
            let want = law(f);
            assert!((r[0] / want.0 - 1.0).abs() < 1e-2, "R at {f:e}: {}", r[0]);
            assert!((l[0] / want.1 - 1.0).abs() < 1e-3, "L at {f:e}: {}", l[0]);
            assert_eq!(g[0], 0.0);
            assert!((c[0] / 1e-10 - 1.0).abs() < 1e-9);
        }
    }
}

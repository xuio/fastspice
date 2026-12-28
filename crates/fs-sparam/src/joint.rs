//! The passive model nearest to the samples, for given poles, all entries together.
//!
//! The search for poles fits first and corrects afterwards. That fails for samples that contradict a
//! passive causal part by themselves, for example a file whose singular values were cut to 1: the fit
//! takes over what no passive part can do, and the correction then has to undo it. Here both are one
//! convex problem,
//!
//! `min sum |S(jw) - data|^2` with `sigma_max(S(jw)) <= limit` on a dense grid,
//!
//! solved by the alternating direction method of multipliers (S. Boyd, N. Parikh, E. Chu, B. Peleato,
//! J. Eckstein, "Distributed Optimization and Statistical Learning via the Alternating Direction Method
//! of Multipliers", Foundations and Trends in Machine Learning 3, 2010, section 5): in turns a least
//! squares problem per entry and the projection of every matrix of the grid onto `sigma <= 1`.
//!
//! Its error is a property of the samples as soon as more poles do not lower it: no causal passive
//! model comes nearer. The values between the samples (a cubic in `log w`) count as much as the samples,
//! so that no model gets close by a resonance between two of them.

use crate::C64;
use crate::dense::{ZERO, add, conj, fma, scale, sub, svd};
use crate::linalg::{Mat, axpy, dot, each, norm2, qr};
use crate::passive::sigma_from;
use crate::rational::{Rational, basis, basis_at_zero, log_grid, order};
use crate::work;

/// The samples of a square matrix.
pub struct Goal<'a> {
    pub p: usize,
    /// rad/s, > 0, rising.
    pub w: &'a [f64],
    /// `s[k * P * P + i * P + j]`.
    pub s: &'a [C64],
    /// The value at 0 stays.
    pub at_zero: Option<&'a [f64]>,
    /// `S = S^T`: the entries `j >= i` alone are fitted.
    pub symmetric: bool,
    /// The largest singular value allowed on the grid.
    pub limit: f64,
    /// Weight of the errors of each entry `i * P + j`; 1 for all if empty.
    pub weight: &'a [f64],
}

/// Points of the even grid of values between the samples.
const BETWEEN: usize = 700;

/// Most points of the even part of the grid with `sigma <= 1`.
const BOUND: usize = 1500;

/// The grid with `sigma <= 1` is even up to this times the last sample.
const BEYOND: f64 = 1.6;

/// Weight of the bound against the errors, both as mean squares per point.
const PULL: f64 = 0.25;

/// Steps of the iteration.
const STEPS: usize = 80;

/// Columns of the basis with less than this left after the ones before are not used.
const DEPENDENT: f64 = 1e-10;

/// Evenly spaced broad poles over the band and 30 % beyond, `n` in the band: `|re p|` = distance.
pub fn ladder(w_max: f64, n: usize) -> Vec<C64> {
    let d = w_max / n as f64;
    let all = n + (3 * n).div_ceil(10);
    (0..all)
        .map(|k| C64::new(-d, d * (k as f64 + 0.5)))
        .collect()
}

/// `a` with the poles of `b`, in the order of [`Rational::poles`].
pub fn joined(a: &[C64], b: &[C64]) -> Vec<C64> {
    let mut all: Vec<(f64, C64)> = a
        .iter()
        .chain(b)
        .map(|p| (fs_libm::hypot(p.re, p.im), *p))
        .collect();
    all.sort_by(|x, y| x.0.total_cmp(&y.0).then(x.1.im.total_cmp(&y.1.im)));
    all.into_iter().map(|x| x.1).collect()
}

/// The natural cubic spline through `(x, y)` at the rising points `at` within `x`.
fn spline(x: &[f64], y: &[f64], at: &[f64]) -> Vec<f64> {
    let n = x.len();
    // second derivatives from a tridiagonal system
    let (mut c, mut m) = (vec![0.0; n], vec![0.0; n]);
    for i in 1..n - 1 {
        let (a, b) = (x[i] - x[i - 1], x[i + 1] - x[i]);
        let r = 6.0 * ((y[i + 1] - y[i]) / b - (y[i] - y[i - 1]) / a);
        let q = 1.0 / (2.0 * (a + b) - a * c[i - 1]);
        c[i] = b * q;
        m[i] = (r - a * m[i - 1]) * q;
    }
    for i in (1..n - 1).rev() {
        m[i] -= c[i] * m[i + 1];
    }
    let mut k = 0;
    at.iter()
        .map(|t| {
            while k + 2 < n && x[k + 1] < *t {
                k += 1;
            }
            let h = x[k + 1] - x[k];
            let (a, b) = ((x[k + 1] - t) / h, (t - x[k]) / h);
            let bend = (a * a * a - a) * m[k] + (b * b * b - b) * m[k + 1];
            a * y[k] + b * y[k + 1] + bend * h * h / 6.0
        })
        .collect()
}

/// Points between the samples and the values of all entries there.
fn between(g: &Goal) -> (Vec<f64>, Vec<C64>) {
    let (kk, pp) = (g.w.len(), g.p * g.p);
    let (a, b) = (g.w[0], g.w[kk - 1]);
    let w: Vec<f64> = (0..BETWEEN)
        .map(|i| a + (b - a) * (i as f64 + 0.5) / BETWEEN as f64)
        .collect();
    let log = |w: &[f64]| w.iter().map(|w| fs_libm::log(w / a)).collect::<Vec<f64>>();
    let (x, at) = (log(g.w), log(&w));
    let mut s = vec![ZERO; BETWEEN * pp];
    for e in 0..pp {
        let of = |f: fn(C64) -> f64| {
            let y: Vec<f64> = (0..kk).map(|k| f(g.s[k * pp + e])).collect();
            spline(&x, &y, &at)
        };
        for (i, (re, im)) in of(|c| c.re).into_iter().zip(of(|c| c.im)).enumerate() {
            s[i * pp + e] = C64::new(re, im);
        }
    }
    (w, s)
}

/// Root mean square, largest of all entries, of what a cubic through every second sample misses at the
/// others: how well the samples resolve the data. The error of all the samples is far below that.
pub fn coarse(g: &Goal) -> f64 {
    let (kk, pp) = (g.w.len(), g.p * g.p);
    if kk < 8 {
        return f64::INFINITY;
    }
    let x: Vec<f64> = g.w.iter().map(|w| fs_libm::log(w / g.w[0])).collect();
    let used: Vec<usize> = (0..kk).filter(|k| k % 2 == 0 || *k == kk - 1).collect();
    let left: Vec<usize> = (0..kk - 1).filter(|k| k % 2 == 1).collect();
    let at = |i: &[usize]| i.iter().map(|k| x[*k]).collect::<Vec<f64>>();
    let (xu, xl) = (at(&used), at(&left));
    let mut top = 0.0;
    for e in 0..pp {
        let mut sum = 0.0;
        for part in [|c: C64| c.re, |c: C64| c.im] {
            let y: Vec<f64> = used.iter().map(|k| part(g.s[k * pp + e])).collect();
            for (v, k) in spline(&xu, &y, &xl).iter().zip(&left) {
                let d = v - part(g.s[k * pp + e]);
                sum += d * d;
            }
        }
        let r = (sum / left.len() as f64).sqrt();
        if r > top {
            top = r;
        }
    }
    top
}

/// The grid with `sigma <= 1`: finer than every pole, from 0 to far above the band.
fn bound(w: &[f64], poles: &[C64]) -> Vec<f64> {
    let last = w[w.len() - 1];
    let top = BEYOND * last;
    let mut fine = last / 100.0;
    for p in poles {
        if p.im > 0.02 * last && -p.re < fine {
            fine = -p.re;
        }
    }
    let n = (2.0 * top / fine).ceil();
    let n = if n > BOUND as f64 { BOUND } else { n as usize };
    let mut h: Vec<f64> = (0..=n).map(|i| top * i as f64 / n as f64).collect();
    h.extend_from_slice(w);
    log_grid(top, 1e3 * last, 40, &mut h);
    log_grid(w[0], last, 60, &mut h);
    for p in poles {
        for k in [-1.0, -0.4, 0.0, 0.4, 1.0] {
            let x = p.im - k * p.re;
            if x > 0.0 {
                h.push(x);
            }
        }
    }
    h.sort_by(f64::total_cmp);
    h.dedup();
    h
}

/// Solves `L L^T x = b` in place; `l` holds the lower triangle by columns.
fn substitute(l: &Mat, b: &mut [f64]) {
    let n = l.cols;
    for j in 0..n {
        b[j] /= l.at(j, j);
        let t = b[j];
        axpy(-t, &l.col(j)[j + 1..], &mut b[j + 1..]);
    }
    for j in (0..n).rev() {
        let t = dot(&l.col(j)[j + 1..], &b[j + 1..]);
        b[j] = (b[j] - t) / l.at(j, j);
    }
}

fn cholesky(mut a: Mat) -> Option<Mat> {
    let n = a.cols;
    for j in 0..n {
        let d = a.at(j, j);
        if !(d > 0.0 && d.is_finite()) {
            return None;
        }
        let k = 1.0 / d.sqrt();
        for v in &mut a.col_mut(j)[j..] {
            *v *= k;
        }
        let (left, right) = a.a.split_at_mut((j + 1) * n);
        let c = &left[j * n..];
        for (i, next) in right.chunks_exact_mut(n).enumerate() {
            let i = j + 1 + i;
            axpy(-c[i], &c[i..], &mut next[i..]);
        }
    }
    Some(a)
}

/// The nearest passive model with some poles.
pub struct Nearest {
    pub model: Rational,
    /// How far its largest singular value on the grid still is above 1; it is passive up to that, and
    /// [`crate::passive::enforce`] proves and corrects the rest.
    pub over: f64,
    /// Its error between the samples, root mean square of the worst entry.
    pub between: f64,
}

/// `None` if the work was stopped or a number is not finite.
pub fn nearest(g: &Goal, poles: &[C64]) -> Option<Nearest> {
    let (p, pp, kk) = (g.p, g.p * g.p, g.w.len());
    let (mid, values) = between(g);
    let h = bound(g.w, poles);
    let states = order(poles);
    let cols = states + usize::from(g.at_zero.is_none());
    let fitted = kk + BETWEEN;
    let all = fitted + h.len();
    // real parts, then imaginary parts; the bound below the samples
    let mut a = Mat::zeros(2 * all, cols);
    let zero = basis_at_zero(poles);
    let mut phi = Vec::new();
    let at = g.w.iter().chain(&mid).chain(&h);
    for (k, w) in at.enumerate() {
        basis(*w, poles, &mut phi);
        for (j, v) in phi.iter().enumerate() {
            let z = if g.at_zero.is_some() { zero[j] } else { 0.0 };
            a.a[j * 2 * all + k] = v.re - z;
            a.a[j * 2 * all + all + k] = v.im;
        }
        if cols > states {
            a.a[states * 2 * all + k] = 1.0;
        }
    }
    let mut size = vec![1.0; cols];
    for (j, size) in size.iter_mut().enumerate() {
        let c = a.col_mut(j);
        let s = norm2(c);
        if !(s > 0.0 && s.is_finite()) {
            return None;
        }
        *size = s;
        c.iter_mut().for_each(|v| *v /= s);
    }
    let start = a.a.clone();
    qr(&mut a, None);
    if work::stopped() {
        return None;
    }
    // orthogonal columns `Q = A R^-1`, twice as one pass loses digits with near poles; a dependent column
    // is left out
    let used: Vec<bool> = (0..cols).map(|j| a.at(j, j).abs() > DEPENDENT).collect();
    let mut q = Mat {
        rows: 2 * all,
        cols,
        a: start,
    };
    // the coefficients of every orthogonal column in the scaled ones
    let mut back = Mat::zeros(cols, cols);
    work::add(8.0 * (2 * all) as f64 * (cols * cols) as f64);
    for j in 0..cols {
        if work::stopped() {
            return None;
        }
        back.a[j * cols + j] = 1.0;
        let (left, right) = q.a.split_at_mut(j * 2 * all);
        let c = &mut right[..2 * all];
        let (bl, br) = back.a.split_at_mut(j * cols);
        let b = &mut br[..cols];
        for _ in 0..2 {
            for i in (0..j).filter(|i| used[*i]) {
                let o = &left[i * 2 * all..(i + 1) * 2 * all];
                let t = dot(o, c);
                axpy(-t, o, c);
                axpy(-t, &bl[i * cols..(i + 1) * cols], b);
            }
        }
        let s = norm2(c);
        if used[j] && s > 0.0 {
            c.iter_mut().for_each(|v| *v /= s);
            b.iter_mut().for_each(|v| *v /= s);
        } else {
            c.fill(0.0);
            b.fill(0.0);
        }
    }

    let entries: Vec<usize> = (0..pp).filter(|e| !g.symmetric || e % p >= e / p).collect();
    // the samples count as much as the values between them
    let scaled = |k: usize| (0.5 / if k < kk { kk } else { BETWEEN } as f64).sqrt();
    let rho = PULL / h.len() as f64;
    let mut c = Mat::zeros(2 * fitted, cols);
    for j in 0..cols {
        let (o, c) = (q.col(j), c.col_mut(j));
        for k in 0..fitted {
            c[k] = scaled(k) * o[k];
            c[fitted + k] = scaled(k) * o[all + k];
        }
    }
    work::add(2.0 * (2 * all) as f64 * (cols * cols) as f64);
    // per entry with its weight: the squares of the errors and those of the bound
    let (mut own, mut pull) = (Mat::zeros(cols, cols), Mat::zeros(cols, cols));
    for j in 0..cols {
        for i in j..cols {
            let (a, b) = (q.col(i), q.col(j));
            own.a[j * cols + i] = dot(c.col(i), c.col(j));
            pull.a[j * cols + i] =
                dot(&a[fitted..all], &b[fitted..all]) + dot(&a[all + fitted..], &b[all + fitted..]);
        }
    }
    let square = |e: usize| g.weight.get(e).map_or(1.0, |w| w * w);
    let mut factors: Vec<(f64, Mat)> = Vec::new();
    for e in &entries {
        let k = square(*e);
        if factors.iter().any(|f| f.0 == k) {
            continue;
        }
        let mut m = Mat::zeros(cols, cols);
        for (m, (a, b)) in m.a.iter_mut().zip(own.a.iter().zip(&pull.a)) {
            *m = k * a + rho * b;
        }
        for j in (0..cols).filter(|j| !used[*j]) {
            m.a[j * cols + j] = 1.0;
        }
        work::add((cols * cols * cols) as f64 / 3.0);
        factors.push((k, cholesky(m)?));
    }
    let right: Vec<Vec<f64>> = entries
        .iter()
        .map(|e| {
            let z = g.at_zero.map_or(0.0, |z| z[*e]);
            let mut y = vec![0.0; 2 * fitted];
            for k in 0..fitted {
                let v = if k < kk {
                    g.s[k * pp + e]
                } else {
                    values[(k - kk) * pp + e]
                };
                y[k] = scaled(k) * (v.re - z);
                y[fitted + k] = scaled(k) * v.im;
            }
            (0..cols).map(|j| square(*e) * dot(c.col(j), &y)).collect()
        })
        .collect();

    let nh = h.len();
    let mut target = vec![ZERO; nh * pp];
    let mut dual = vec![ZERO; nh * pp];
    let mut found: Vec<Vec<f64>> = Vec::new();
    let mut top = 1.0;
    for step in 0..=STEPS {
        if work::stopped() {
            return None;
        }
        let flops = (entries.len() * 8 * nh * cols) as f64;
        work::add(flops);
        // (coefficients, values on the grid) per entry
        let of = each(entries.len(), flops, |n| {
            let e = entries[n];
            let z = g.at_zero.map_or(0.0, |z| z[e]);
            let (mut re, mut im) = (vec![0.0; nh], vec![0.0; nh]);
            // the first step: the errors alone, with the bound as a pull to the wanted value 0
            if step > 0 {
                for k in 0..nh {
                    let t = sub(target[k * pp + e], dual[k * pp + e]);
                    (re[k], im[k]) = (t.re - z, t.im);
                }
            }
            let mut x = right[n].clone();
            for (j, x) in x.iter_mut().enumerate() {
                let o = q.col(j);
                *x += rho * (dot(&o[fitted..all], &re) + dot(&o[all + fitted..], &im));
            }
            let k = square(e);
            if let Some(l) = factors.iter().find(|f| f.0 == k) {
                substitute(&l.1, &mut x);
            }
            re.fill(z);
            im.fill(0.0);
            for (j, x) in x.iter().enumerate() {
                let o = q.col(j);
                axpy(*x, &o[fitted..all], &mut re);
                axpy(*x, &o[all + fitted..], &mut im);
            }
            (x, re, im)
        });
        let entry = |k: usize| {
            let mut m = vec![ZERO; pp];
            for (e, (_, re, im)) in entries.iter().zip(&of) {
                let v = C64::new(re[k], im[k]);
                m[*e] = v;
                if g.symmetric {
                    m[e % p * p + e / p] = v;
                }
            }
            m
        };
        let flops = (nh * 40 * pp * p) as f64;
        work::add(flops);
        let last = step == STEPS;
        let now = each(nh, flops, |k| {
            let x = entry(k);
            let own = if last { sigma_from(p, &x, 1.0) } else { None };
            let m: Vec<C64> = x
                .iter()
                .zip(&dual[k * pp..])
                .map(|(a, b)| add(*a, *b))
                .collect();
            let t = match sigma_from(p, &m, g.limit) {
                Some(s) if s.is_finite() => svd(p, &m).map(|d| {
                    // less what is above the limit
                    let mut t = m.clone();
                    for q in 0..p {
                        let over = d.s[q] - g.limit;
                        if over > 0.0 {
                            for i in 0..p {
                                for j in 0..p {
                                    let u = scale(d.u[q * p + i], -over);
                                    t[i * p + j] = fma(u, conj(d.v[q * p + j]), t[i * p + j]);
                                }
                            }
                        }
                    }
                    t
                }),
                Some(_) => None,
                None => Some(m.clone()),
            };
            t.map(|t| {
                let u: Vec<C64> = m.iter().zip(&t).map(|(m, t)| sub(*m, *t)).collect();
                (t, u, own)
            })
        });
        for (k, x) in now.into_iter().enumerate() {
            let (t, u, own) = x?;
            target[k * pp..(k + 1) * pp].copy_from_slice(&t);
            dual[k * pp..(k + 1) * pp].copy_from_slice(&u);
            if let Some(s) = own {
                if s > top {
                    top = s;
                }
            }
        }
        if last {
            found = of.into_iter().map(|x| x.0).collect();
        }
    }

    let mut coef = vec![0.0; states * pp];
    let mut d = vec![0.0; pp];
    for (e, x) in entries.iter().zip(&found) {
        let mut c = vec![0.0; cols];
        for (j, x) in x.iter().enumerate() {
            axpy(*x, back.col(j), &mut c);
        }
        let other = if g.symmetric { e % p * p + e / p } else { *e };
        for i in [*e, other] {
            for j in 0..states {
                coef[j * pp + i] = c[j] / size[j];
            }
            if cols > states {
                d[i] = c[states] / size[states];
            }
        }
    }
    if !coef.iter().chain(&d).all(|x| x.is_finite()) {
        return None;
    }
    let poles = poles.to_vec();
    let model = match g.at_zero {
        Some(z) => Rational::with_value_at_zero(poles, coef, z),
        None => Rational { poles, coef, d },
    };
    let mut sum = vec![0.0; pp];
    for (w, m) in mid.iter().zip(values.chunks(pp)) {
        for ((v, m), sum) in model.eval(*w).iter().zip(m).zip(&mut sum) {
            let d = sub(*v, *m);
            *sum += d.re * d.re + d.im * d.im;
        }
    }
    let mut most = 0.0;
    for x in sum {
        if x > most {
            most = x;
        }
    }
    Some(Nearest {
        model,
        over: top - 1.0,
        between: (most / BETWEEN as f64).sqrt(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dense::{abs, mul};
    use crate::rational::{Options, Samples, fit};
    use std::f64::consts::TAU;

    /// A two-port in 50 ohm of series and shunt impedances `r + s l + 1 / (s c)` in turns.
    fn ladder_network(f: &[f64], parts: &[(f64, f64, f64)]) -> Vec<C64> {
        let one = C64::new(1.0, 0.0);
        let inverse = |x: C64| {
            let d = x.re * x.re + x.im * x.im;
            C64::new(x.re / d, -x.im / d)
        };
        let mut s = Vec::new();
        for f in f {
            let w = TAU * f;
            let mut m = [one, ZERO, ZERO, one];
            for (k, (r, l, c)) in parts.iter().enumerate() {
                let x = if *c > 0.0 { -1.0 / (w * c) } else { 0.0 };
                let z = C64::new(r / 50.0, (w * l + x) / 50.0);
                let [a, b, c, d] = m;
                m = if k % 2 == 0 {
                    [a, fma(a, z, b), c, fma(c, z, d)]
                } else {
                    let y = inverse(z);
                    [fma(b, y, a), b, fma(d, y, c), d]
                };
            }
            let [a, b, c, d] = m;
            let q = inverse(add(add(a, b), add(c, d)));
            let t = scale(q, 2.0);
            s.extend([
                mul(sub(add(a, b), add(c, d)), q),
                t,
                t,
                mul(sub(add(b, d), add(a, c)), q),
            ]);
        }
        s
    }

    const FILTER: [(f64, f64, f64); 4] = [
        (0.4, 8e-9, 0.0),
        (0.2, 0.0, 3e-12),
        (0.3, 5e-9, 0.0),
        (0.1, 0.0, 2e-12),
    ];

    /// The error of the nearest passive model at the samples and between them in per cent, with the poles
    /// of a search of this order and `n` broad ones.
    fn size(f: &[f64], s: &[C64], order: usize, n: usize) -> (f64, f64) {
        let w: Vec<f64> = f.iter().map(|f| TAU * f).collect();
        let weight = vec![1.0; s.len()];
        let x = Samples {
            w: &w,
            f: s,
            weight: &weight,
            at_zero: None,
            floor: &[],
            sums: &[],
        };
        let opt = Options {
            max_order: order,
            ..Options::default()
        };
        let found = fit(&x, &opt).unwrap().model.poles;
        let g = Goal {
            p: 2,
            w: &w,
            s,
            at_zero: None,
            symmetric: s.chunks(4).all(|m| m[1] == m[2]),
            limit: 1.0,
            weight: &[],
        };
        let r = nearest(&g, &joined(&found, &ladder(w[w.len() - 1], n))).unwrap();
        assert!(r.over < 0.03, "{}", r.over);
        let mut sum = [0.0; 4];
        for (w, m) in w.iter().zip(s.chunks(4)) {
            for ((v, m), sum) in r.model.eval(*w).iter().zip(m).zip(&mut sum) {
                *sum += abs(sub(*v, *m)) * abs(sub(*v, *m));
            }
        }
        let mut top = 0.0;
        for x in sum {
            if x > top {
                top = x;
            }
        }
        (100.0 * (top / w.len() as f64).sqrt(), 100.0 * r.between)
    }

    fn even(n: usize) -> Vec<f64> {
        (0..n)
            .map(|k| 1e7 + (1e10 - 1e7) * k as f64 / (n - 1) as f64)
            .collect()
    }

    fn turn(x: f64) -> C64 {
        C64::new(fs_libm::cos(x), fs_libm::sin(x))
    }

    #[test]
    fn a_clean_file_has_no_contradiction() {
        let f = even(401);
        let x = size(&f, &ladder_network(&f, &FILTER), 28, 16);
        assert!(x.0 < 0.4 && x.1 < 0.4, "{x:?}");
    }

    /// A wave that leaves before the one that causes it.
    #[test]
    fn an_early_wave_is_measured() {
        let f = even(401);
        for by in [0.01, 0.03] {
            let mut s = ladder_network(&f, &FILTER);
            for (f, m) in f.iter().zip(s.chunks_mut(4)) {
                m[0] = add(m[0], scale(turn(TAU * 1.5 * f / 1e10), by));
            }
            for (order, n) in [(28, 16), (28, 64), (6, 16)] {
                let x = size(&f, &s, order, n);
                assert!((x.0 - 100.0 * by).abs() < 10.0 * by, "{by}: {x:?}");
                assert!((x.1 - 100.0 * by).abs() < 10.0 * by, "{by}: {x:?}");
            }
        }
    }

    /// Too large by 4 % in waves, then cut to 1.
    #[test]
    fn a_cut_file_is_measured() {
        let f = even(401);
        let mut s = ladder_network(&f, &FILTER);
        for (f, m) in f.iter().zip(s.chunks_mut(4)) {
            let k = 1.0 + 0.04 * fs_libm::sin(9.0 * f / 1e10);
            m.iter_mut().for_each(|x| *x = scale(*x, k));
            let top = crate::dense::largest_singular_value(2, m);
            if top > 1.0 {
                m.iter_mut().for_each(|x| *x = scale(*x, 1.0 / top));
            }
        }
        let x = size(&f, &s, 28, 16);
        assert!(x.0 > 0.7 && x.0 < 1.2, "{x:?}");
    }

    /// Two directions that differ by 5 % are no contradiction by themselves: the model follows both.
    #[test]
    fn an_unsymmetric_file_is_followed() {
        let f = even(401);
        let mut s = ladder_network(&f, &FILTER);
        s.chunks_mut(4).for_each(|m| m[1] = scale(m[1], 0.95));
        let x = size(&f, &s, 28, 16);
        assert!(x.0 < 0.4, "{x:?}");
    }

    /// A search that ended with too few poles is no contradiction: more broad poles lower the error.
    #[test]
    fn too_few_poles_do_not_settle() {
        let f = even(401);
        let mut parts = Vec::new();
        for k in 0..12 {
            let k = k as f64;
            parts.push((0.5, 0.4e-9 + 0.03e-9 * k, 0.0));
            parts.push((0.3 + 0.1 * k, 0.5e-9, 1e-12 / (1.0 + 0.6 * k)));
        }
        let s = ladder_network(&f, &parts);
        let (few, many) = (size(&f, &s, 6, 16), size(&f, &s, 6, 64));
        assert!(few.1 > 1.0 && many.1 < 0.8 * few.1, "{few:?} {many:?}");
    }

    #[test]
    fn a_spline_meets_its_points() {
        let x: Vec<f64> = (0..20).map(|k| (k * k) as f64 / 100.0).collect();
        let y: Vec<f64> = x.iter().map(|x| fs_libm::sin(*x)).collect();
        for (a, b) in spline(&x, &y, &x).iter().zip(&y) {
            assert!((a - b).abs() < 1e-14);
        }
        let v = spline(&x, &y, &[1.7, 3.3]);
        assert!((v[0] - fs_libm::sin(1.7)).abs() < 1e-3, "{v:?}");
        assert!((v[1] - fs_libm::sin(3.3)).abs() < 2e-2, "{v:?}");
    }
}

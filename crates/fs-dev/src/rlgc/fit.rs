//! Tables R(f), L(f) (or G, C) to a causal, passive impedance per metre:
//!
//! ```text
//! z(s) = R0 + s Linf + sum_k r_k s / (s + p_k),     R0, Linf, r_k positive semidefinite
//! ```
//!
//! (Foster's form of an RL impedance, R. M. Foster, "A reactance theorem", BSTJ 3, 1924, with
//! matrix residues.) The poles are fixed, so the fit is a linear least-squares problem over
//! semidefinite matrices. It is solved as C. L. Lawson and R. J. Hanson solve the scalar case
//! ("Solving Least Squares Problems", 1974, chapter 23, NNLS): `X = sum c_a v_a v_a'` with
//! `c_a >= 0`; the candidates `v` are the eigenvectors of the residual's gradient with a positive
//! eigenvalue (a direction `v v'` lowers the error exactly if `v' G v > 0`), and after every round
//! all coefficients are solved anew. For one conductor this is NNLS itself.
//!
//! Real arithmetic with + - x / and sqrt in a fixed order; every loop is bounded by a count.

use fs_sparam::memo::Memo;

/// Poles per decade. With 2 the ripple of a fitted sqrt(f) is 1.5e-3 and shows on long lines,
/// with 3 it is 2e-4.
const POLES_PER_DECADE: f64 = 3.0;
/// Most rounds of new directions, and the relative gain of the square sum at which the fit stops
/// (16 conductors: 1e-6 takes twice the rounds and changes the S error from 6.3e-4 to 5.9e-4).
const MAX_ROUNDS: usize = 40;
const MIN_GAIN: f64 = 1e-3;
/// Weight of the L (C) value at f = 0 relative to the others. No signal at 0 Hz sees it, and it is
/// often not known: the internal inductance of the published skin effect law `Rs sqrt(f) (1 + j)`
/// grows like 1/sqrt(f), so its table has no true value there.
const DC_WEIGHT: f64 = 1e-4;
/// The lowest pole below the first frequency above 0. A row `0` fixes R0, so the rise of R from
/// there to the first frequency needs poles between the two; without it R0 is free and takes it.
const BELOW: f64 = 3.0;
const BELOW_DC: f64 = 30.0;

/// Eigenvalues and eigenvectors (`v[k*n..]` = k-th vector) of a symmetric matrix, by cyclic Jacobi
/// rotations (C. G. J. Jacobi 1846; the rotation as in Golub and Van Loan, "Matrix
/// Computations", 8.5), largest eigenvalue first, ties in index order.
pub fn eigen_sym(n: usize, a: &[f64]) -> (Vec<f64>, Vec<f64>) {
    let mut a = a.to_vec();
    let mut v = vec![0.0; n * n];
    for i in 0..n {
        v[i * n + i] = 1.0;
    }
    for _ in 0..60 {
        let mut rotated = false;
        for p in 0..n {
            for q in p + 1..n {
                let g = a[p * n + q];
                let (x, y) = (a[p * n + p], a[q * n + q]);
                if g == 0.0 || g.abs() <= 1e-17 * (x.abs() + y.abs()) {
                    continue;
                }
                rotated = true;
                let th = (y - x) / (2.0 * g);
                let t = 1.0 / (th.abs() + (1.0 + th * th).sqrt());
                let t = if th < 0.0 { -t } else { t };
                let c = 1.0 / (1.0 + t * t).sqrt();
                let s = t * c;
                for k in 0..n {
                    let (x, y) = (a[k * n + p], a[k * n + q]);
                    a[k * n + p] = c * x - s * y;
                    a[k * n + q] = s * x + c * y;
                }
                for k in 0..n {
                    let (x, y) = (a[p * n + k], a[q * n + k]);
                    a[p * n + k] = c * x - s * y;
                    a[q * n + k] = s * x + c * y;
                }
                a[p * n + q] = 0.0;
                a[q * n + p] = 0.0;
                for k in 0..n {
                    let (x, y) = (v[p * n + k], v[q * n + k]);
                    v[p * n + k] = c * x - s * y;
                    v[q * n + k] = s * x + c * y;
                }
            }
        }
        if !rotated {
            break;
        }
    }
    let mut ix: Vec<usize> = (0..n).collect();
    ix.sort_by(|&i, &j| a[j * n + j].total_cmp(&a[i * n + i]));
    let w = ix.iter().map(|&i| a[i * n + i]).collect();
    let v = ix
        .iter()
        .flat_map(|&i| v[i * n..(i + 1) * n].to_vec())
        .collect();
    (w, v)
}

/// The smallest eigenvalue of `D a D`, `D = diag(1 / sqrt(a_ii))`: 1 for a diagonal matrix, <= 0
/// for one that is not positive definite. A diagonal entry <= 0 counts as `-inf` unless its row is
/// zero (then the row is left out: semidefinite).
pub fn min_eigen_scaled(n: usize, a: &[f64]) -> f64 {
    let mut d = vec![0.0; n];
    for i in 0..n {
        let x = a[i * n + i];
        if x > 0.0 {
            d[i] = 1.0 / x.sqrt();
        } else if x < 0.0 || x.is_nan() || (0..n).any(|j| a[i * n + j] != 0.0) {
            return f64::NEG_INFINITY;
        }
    }
    let m: Vec<f64> = (0..n * n).map(|k| a[k] * d[k / n] * d[k % n]).collect();
    let keep: Vec<usize> = (0..n).filter(|&i| d[i] > 0.0).collect();
    if keep.is_empty() {
        return 0.0;
    }
    let k = keep.len();
    let sub: Vec<f64> = (0..k * k)
        .map(|c| m[keep[c / k] * n + keep[c % k]])
        .collect();
    eigen_sym(k, &sub).0[k - 1]
}

/// One set of rows of the least-squares problem: at every row `f` the matrix `t[f]` is to equal
/// `sum_k b[f][k] X_k`, entry (i, j) weighted with `1 / (d[f][i] d[f][j])`.
struct Row {
    b: Vec<f64>,
    d: Vec<f64>,
    t: Vec<f64>,
}

/// Appends the row of variable `i` to the Cholesky factor `l` of `h` on the variables `ix`.
/// `false`: the pivot is at rounding level, the direction is a copy of earlier ones.
fn append(h: &[f64], n: usize, ix: &mut Vec<usize>, l: &mut Vec<Vec<f64>>, i: usize) -> bool {
    let mut row = Vec::with_capacity(ix.len() + 1);
    for (j, lj) in ix.iter().zip(l.iter()) {
        let mut s = h[i * n + j];
        for (a, b) in row.iter().zip(lj) {
            s -= a * b;
        }
        row.push(s / lj[row.len()]);
    }
    let mut s = h[i * n + i];
    for a in &row {
        s -= a * a;
    }
    if s.is_nan() || s <= 1e-13 {
        return false;
    }
    row.push(s.sqrt());
    ix.push(i);
    l.push(row);
    true
}

/// Minimizes `x'h x / 2 - g'x` over `x >= 0` (`h` with a unit diagonal), from the feasible start `x`
/// (its positive entries are the first active set). The factor of the active set is kept: a new
/// variable adds one row, a removed one costs the rows after it.
fn nnls(h: &[f64], g: &[f64], x: &mut [f64]) {
    let n = g.len();
    let scale = g.iter().fold(0.0, |m: f64, v| fs_spec::fmax(m, v.abs()));
    let mut banned = vec![false; n];
    let (mut ix, mut l): (Vec<usize>, Vec<Vec<f64>>) = (Vec::new(), Vec::new());
    for i in 0..n {
        if x[i] > 0.0 && !append(h, n, &mut ix, &mut l, i) {
            banned[i] = true;
            x[i] = 0.0;
        }
    }
    for _ in 0..4 * n + 20 {
        // solve on the active set; step back to the boundary while a value is not positive
        for _ in 0..n + 1 {
            let k = ix.len();
            if k == 0 {
                break;
            }
            let mut z = vec![0.0; k];
            for i in 0..k {
                let mut s = g[ix[i]];
                for (a, b) in l[i].iter().zip(&z[..i]) {
                    s -= a * b;
                }
                z[i] = s / l[i][i];
            }
            for i in (0..k).rev() {
                z[i] /= l[i][i];
                let v = z[i];
                for (z, a) in z.iter_mut().zip(&l[i][..i]) {
                    *z -= a * v;
                }
            }
            let mut a = 1.0;
            let mut hit = None;
            for (i, &c) in ix.iter().enumerate() {
                if z[i] <= 0.0 {
                    let q = x[c] / (x[c] - z[i]);
                    if hit.is_none() || q < a {
                        (a, hit) = (q, Some(c));
                    }
                }
            }
            for (i, &c) in ix.iter().enumerate() {
                x[c] += a * (z[i] - x[c]);
            }
            let Some(c) = hit else { break };
            // drop what reached the boundary; the rows before the first one stay valid
            let gone = |i: usize, x: &[f64]| i == c || x[i] <= 0.0;
            let first = ix.iter().position(|&i| gone(i, x)).unwrap_or(k);
            let rest = ix.split_off(first);
            l.truncate(first);
            for i in rest {
                if gone(i, x) {
                    x[i] = 0.0;
                } else if !append(h, n, &mut ix, &mut l, i) {
                    banned[i] = true;
                    x[i] = 0.0;
                }
            }
        }
        // the inactive value with the largest gradient
        loop {
            let mut on = vec![false; n];
            let mut w = g.to_vec();
            for &j in &ix {
                on[j] = true;
                for (w, h) in w.iter_mut().zip(&h[j * n..(j + 1) * n]) {
                    *w -= h * x[j];
                }
            }
            let mut best = None;
            let mut top = 1e-13 * scale;
            for i in (0..n).filter(|&i| !on[i] && !banned[i]) {
                if w[i] > top {
                    (top, best) = (w[i], Some(i));
                }
            }
            let Some(i) = best else { return };
            if append(h, n, &mut ix, &mut l, i) {
                break;
            }
            banned[i] = true;
        }
    }
}

/// The semidefinite least squares of the module docs: `k` matrices `n x n`.
fn fit_psd(n: usize, k: usize, rows: &[Row]) -> Vec<Vec<f64>> {
    let mut x = vec![vec![0.0; n * n]; k];
    // scale of the directions: the mean weight per conductor
    let mut s = vec![0.0; n];
    for r in rows {
        for (s, d) in s.iter_mut().zip(&r.d) {
            *s += d;
        }
    }
    // weighted residual (d^-1 (t - sum b x) d^-1) and its square sum
    let residual = |x: &[Vec<f64>]| {
        let mut o = 0.0;
        let e: Vec<Vec<f64>> = rows
            .iter()
            .map(|r| {
                let mut e = vec![0.0; n * n];
                for (c, e) in e.iter_mut().enumerate() {
                    let mut v = r.t[c];
                    for (b, x) in r.b.iter().zip(x) {
                        v -= b * x[c];
                    }
                    *e = v / r.d[c / n] / r.d[c % n];
                    o += *e * *e;
                }
                e
            })
            .collect();
        (o, e)
    };
    let mut last = f64::INFINITY;
    for round in 0..=MAX_ROUNDS {
        let (o, e) = residual(&x);
        if round == MAX_ROUNDS || o == 0.0 || last - o < MIN_GAIN * o {
            break;
        }
        last = o;
        // directions: the present matrices, then the gradient's positive eigenvectors
        let (mut at, mut start): (Vec<(usize, Vec<f64>)>, Vec<f64>) = (Vec::new(), Vec::new());
        for (m, x) in x.iter().enumerate() {
            let (w, v) = eigen_sym(n, x);
            for i in (0..n).filter(|&i| w[i] > 1e-14 * w[0]) {
                let q = w[i].sqrt();
                at.push((m, v[i * n..(i + 1) * n].iter().map(|v| v * q).collect()));
                start.push(1.0);
            }
            let mut g = vec![0.0; n * n];
            for (r, e) in rows.iter().zip(&e) {
                for (c, g) in g.iter_mut().enumerate() {
                    *g += r.b[m] * e[c] / r.d[c / n] / r.d[c % n];
                }
            }
            for (c, g) in g.iter_mut().enumerate() {
                *g *= s[c / n] * s[c % n];
            }
            let (w, v) = eigen_sym(n, &g);
            for i in (0..n).filter(|&i| w[i] > 0.0) {
                at.push((m, (0..n).map(|j| v[i * n + j] * s[j]).collect()));
                start.push(0.0);
            }
        }
        // normal equations: <v v', u u'> = (v' D^-2 u)^2 per row
        let na = at.len();
        let (mut h, mut g) = (vec![0.0; na * na], vec![0.0; na]);
        let mut u = vec![0.0; na * n];
        // rows of equal weights share their products
        for rows in rows.chunk_by(|a, b| a.d == b.d) {
            let d = &rows[0].d;
            for (a, (_, v)) in at.iter().enumerate() {
                for i in 0..n {
                    u[a * n + i] = v[i] / d[i];
                }
            }
            let mut bb = vec![0.0; k * k];
            for r in rows {
                for (c, v) in bb.iter_mut().enumerate() {
                    *v += r.b[c / k] * r.b[c % k];
                }
            }
            // sum of b t, weighted: one matrix per unknown
            let mut bt = vec![0.0; k * n * n];
            for r in rows {
                for (bt, b) in bt.chunks_mut(n * n).zip(&r.b) {
                    for (c, v) in bt.iter_mut().enumerate() {
                        *v += b * (r.t[c] / d[c / n] / d[c % n]);
                    }
                }
            }
            for a in 0..na {
                let ma = at[a].0;
                let ua = &u[a * n..(a + 1) * n];
                let mut q = 0.0;
                for (c, t) in bt[ma * n * n..(ma + 1) * n * n].iter().enumerate() {
                    q += ua[c / n] * t * ua[c % n];
                }
                g[a] += q;
                for b in 0..=a {
                    let w = bb[ma * k + at[b].0];
                    if w == 0.0 {
                        continue;
                    }
                    let mut q = 0.0;
                    for (p, w) in ua.iter().zip(&u[b * n..(b + 1) * n]) {
                        q += p * w;
                    }
                    h[a * na + b] += w * (q * q);
                }
            }
        }
        // unit diagonal
        let c: Vec<f64> = (0..na)
            .map(|a| {
                let d = h[a * na + a];
                if d > 0.0 { 1.0 / d.sqrt() } else { 0.0 }
            })
            .collect();
        for a in 0..na {
            for b in 0..=a {
                let v = h[a * na + b] * c[a] * c[b];
                h[a * na + b] = v;
                h[b * na + a] = v;
            }
            g[a] *= c[a];
        }
        let mut q: Vec<f64> = (0..na)
            .map(|a| if c[a] > 0.0 { start[a] / c[a] } else { 0.0 })
            .collect();
        nnls(&h, &g, &mut q);
        let mut y = vec![vec![0.0; n * n]; k];
        for (a, (m, v)) in at.iter().enumerate() {
            let w = q[a] * c[a];
            if w > 0.0 {
                for (i, y) in y[*m].iter_mut().enumerate() {
                    *y += w * v[i / n] * v[i % n];
                }
            }
        }
        // never accept a worse point (rounding at the end of the search)
        if !(residual(&y).0 <= o) {
            break;
        }
        x = y;
    }
    x
}

/// `z(s) = r0 + s linf + sum r_k s/(s + p_k)` per metre (`n x n` row-major).
#[derive(Clone, Debug, PartialEq)]
pub struct Foster {
    pub n: usize,
    pub r0: Vec<f64>,
    pub linf: Vec<f64>,
    /// `(p_k, r_k)`, rad/s, only poles in use.
    pub poles: Vec<(f64, Vec<f64>)>,
}

/// What [`fit`] uses of the reactive table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reactive {
    /// Fit R and L together.
    Given,
    /// `causal=RG`: fit R alone; L follows from it, equal to the table at the highest frequency.
    FromLoss,
}

/// Fits remembered: a run plans its circuit more than once (engine, check mode, log lines, every
/// `.step` point), with the same table each time.
static SEEN: Memo<Foster> = Memo::new(64);

/// [`fit`], remembered: a pure function of its arguments, compared bit by bit.
pub fn fit(n: usize, f: &[f64], r: &[Vec<f64>], l: &[Vec<f64>], mode: Reactive) -> Foster {
    let data = f.iter().chain(r.iter().flatten()).chain(l.iter().flatten());
    let key: Vec<u64> = [n as u64, u64::from(mode == Reactive::Given)]
        .into_iter()
        .chain(data.map(|v| v.to_bits()))
        .collect();
    SEEN.get(key, || fit_new(n, f, r, l, mode)).as_ref().clone()
}

/// Fits the table `r[f]`, `l[f]` (`n x n` each) at the rising frequencies `f` (Hz). A row at
/// `f = 0` fixes R0 exactly.
fn fit_new(n: usize, f: &[f64], r: &[Vec<f64>], l: &[Vec<f64>], mode: Reactive) -> Foster {
    use std::f64::consts::PI;
    let dc = f[0] == 0.0;
    let first = usize::from(dc);
    let below = if dc { BELOW_DC } else { BELOW };
    let (lo, hi) = (
        2.0 * PI * f[first] / below,
        2.0 * PI * f[f.len() - 1] * 10.0,
    );
    let decades = fs_libm::log10(hi / lo);
    let np = (POLES_PER_DECADE * decades).ceil() as usize + 1;
    let p: Vec<f64> = (0..np)
        .map(|k| lo * fs_libm::pow(10.0, decades * k as f64 / (np - 1) as f64))
        .collect();
    // unknowns: [Linf,] [R0,] r_k
    let with_l = mode == Reactive::Given;
    let head = usize::from(with_l) + usize::from(!dc);
    let zero = vec![0.0; n * n];
    let r0 = if dc { &r[0] } else { &zero };
    let top = |m: &[Vec<f64>], i: usize| {
        m.iter()
            .fold(0.0, |t: f64, m| fs_spec::fmax(t, m[i * n + i]))
    };
    let mut rows = Vec::new();
    for (k, &fk) in f.iter().enumerate().skip(first) {
        let w = 2.0 * PI * fk;
        let mut b = Vec::with_capacity(head + np);
        if with_l {
            b.push(0.0);
        }
        if !dc {
            b.push(1.0);
        }
        b.extend(p.iter().map(|p| w * w / (w * w + p * p)));
        // R relative to itself, but not finer than 1e-6 of the reactance
        let d = (0..n)
            .map(|i| {
                let a = fs_spec::fmax(r[k][i * n + i], 1e-9 * top(r, i));
                let d = fs_spec::fmax(a, 1e-6 * w * l[k][i * n + i]);
                d.sqrt()
            })
            .collect();
        let t = (r[k].iter().zip(r0)).map(|(a, b)| a - b).collect();
        rows.push(Row { b, d, t });
    }
    if with_l {
        for (k, &fk) in f.iter().enumerate() {
            let w = 2.0 * PI * fk;
            let mut b = vec![1.0];
            if !dc {
                b.push(0.0);
            }
            b.extend(p.iter().map(|p| p / (w * w + p * p)));
            // L relative to itself at every frequency: with the internal inductance of a rough or thin
            // conductor the largest L of the table can be many times that of the signal band
            let d = (0..n)
                .map(|i| {
                    let v = l[k][i * n + i];
                    if fk == 0.0 {
                        (fs_spec::fmax(v, l[1][i * n + i]) / DC_WEIGHT).sqrt()
                    } else {
                        v.sqrt()
                    }
                })
                .collect();
            rows.push(Row {
                b,
                d,
                t: l[k].clone(),
            });
        }
    }
    let mut x = fit_psd(n, head + np, &rows).into_iter();
    let mut linf = if with_l { x.next() } else { None };
    let r0 = if dc {
        r0.clone()
    } else {
        x.next().unwrap_or(zero)
    };
    let poles: Vec<(f64, Vec<f64>)> = p
        .into_iter()
        .zip(x)
        .filter(|(_, r)| r.iter().any(|&v| v != 0.0))
        .collect();
    let linf = linf.take().unwrap_or_else(|| {
        let w = 2.0 * PI * f[f.len() - 1];
        let mut m = l[l.len() - 1].clone();
        for (p, r) in &poles {
            let b = p / (w * w + p * p);
            for (m, r) in m.iter_mut().zip(r) {
                *m -= b * r;
            }
        }
        m
    });
    Foster { n, r0, linf, poles }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eigenvectors_of_a_symmetric_matrix() {
        let a = [4.0, 1.0, 0.5, 1.0, 3.0, -0.2, 0.5, -0.2, 1.0];
        let (w, v) = eigen_sym(3, &a);
        assert!(w[0] > w[1] && w[1] > w[2]);
        for (k, w) in w.iter().enumerate() {
            let v = &v[3 * k..3 * k + 3];
            for i in 0..3 {
                let av: f64 = (0..3).map(|j| a[i * 3 + j] * v[j]).sum();
                assert!((av - w * v[i]).abs() < 1e-14);
            }
        }
        assert!(min_eigen_scaled(2, &[1.0, 1.0, 1.0, 1.0]).abs() < 1e-15);
        assert!(min_eigen_scaled(2, &[1.0, 2.0, 2.0, 1.0]) < -0.9);
        assert_eq!(
            min_eigen_scaled(2, &[1.0, 0.1, 0.1, 0.0]),
            f64::NEG_INFINITY
        );
        assert_eq!(min_eigen_scaled(2, &[1.0, 0.0, 0.0, 0.0]), 1.0);
    }

    /// Data of the form itself with poles on the fit's grid, matrix residues of rank 1 and 2: found
    /// again, and every matrix stays semidefinite.
    #[test]
    fn finds_a_foster_table_again() {
        let f: Vec<f64> = std::iter::once(0.0)
            .chain((0..41).map(|k| 1e5 * fs_libm::pow(10.0, k as f64 / 8.0)))
            .collect();
        // the grid of `fit` for this table: 24 poles
        let lo = 2.0 * std::f64::consts::PI * 1e5 / BELOW_DC;
        let grid = |k: f64| lo * fs_libm::pow(10.0, fs_libm::log10(3e7) * k / 23.0);
        let truth = Foster {
            n: 2,
            r0: vec![5.0, 0.5, 0.5, 4.0],
            linf: vec![0.3e-6, 0.06e-6, 0.06e-6, 0.35e-6],
            poles: vec![
                (grid(10.0), vec![8.0, 2.0, 2.0, 0.5]),
                (grid(17.0), vec![90.0, 10.0, 10.0, 70.0]),
            ],
        };
        let (mut r, mut l) = (Vec::new(), Vec::new());
        for f in &f {
            let w = 2.0 * std::f64::consts::PI * f;
            let (mut a, mut b) = (truth.r0.clone(), truth.linf.clone());
            for (p, m) in &truth.poles {
                for c in 0..4 {
                    a[c] += m[c] * w * w / (w * w + p * p);
                    b[c] += m[c] * p / (w * w + p * p);
                }
            }
            r.push(a);
            l.push(b);
        }
        let z = fit(2, &f, &r, &l, Reactive::Given);
        assert_eq!(z.r0, truth.r0);
        for (k, f) in f.iter().enumerate() {
            let w = 2.0 * std::f64::consts::PI * f;
            for c in 0..4 {
                let (mut a, mut b) = (z.r0[c], z.linf[c]);
                for (p, m) in &z.poles {
                    a += m[c] * w * w / (w * w + p * p);
                    b += m[c] * p / (w * w + p * p);
                }
                assert!(
                    (a - r[k][c]).abs() < 1e-4 * r[k][0],
                    "R {f} {c}: {a} {}",
                    r[k][c]
                );
                assert!(
                    (b - l[k][c]).abs() < 1e-4 * l[k][0],
                    "L {f} {c}: {b} {}",
                    l[k][c]
                );
            }
        }
        for (_, m) in &z.poles {
            assert!(min_eigen_scaled(2, m) > -1e-12);
        }
    }
}

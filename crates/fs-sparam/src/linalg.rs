//! Dense real linear algebra for the rational fit: Householder QR, least squares, eigenvalues of a
//! real matrix, and the dual of a small quadratic program. Every routine has one fixed order of
//! operations and only uses `+ - * / sqrt`, so the results are the same bits on every platform.
//!
//! Sources: Householder QR and least squares, Hessenberg reduction, Francis' double-shift QR with
//! deflation, balancing: G. H. Golub, C. F. Van Loan, "Matrix Computations", chapters 5 and 7;
//! B. N. Parlett, C. Reinsch, "Balancing a matrix for calculation of eigenvalues and eigenvectors",
//! Numer. Math. 13, 1969; R. S. Martin, G. Peters, J. H. Wilkinson, "The QR algorithm for real
//! Hessenberg matrices", Numer. Math. 14, 1970. Active set for multipliers >= 0: C. L. Lawson,
//! R. J. Hanson, "Solving Least Squares Problems", 1974, chapter 23.

use std::sync::atomic::{AtomicUsize, Ordering};

mod deflate;
mod wy;

use crate::C64;
use crate::dense::pow2_inv;
use crate::work;

/// `sum a_i b_i` in eight interleaved partial sums `s_j` (`i mod 8 = j`), added as
/// `((s0 + s4) + (s2 + s6)) + ((s1 + s5) + (s3 + s7))`.
pub fn dot(a: &[f64], b: &[f64]) -> f64 {
    assert_eq!(a.len(), b.len());
    let mut s = [0.0f64; 8];
    let (ca, cb) = (a.chunks_exact(8), b.chunks_exact(8));
    let (ra, rb) = (ca.remainder(), cb.remainder());
    for (x, y) in ca.zip(cb) {
        for j in 0..8 {
            s[j] += x[j] * y[j];
        }
    }
    for (j, (x, y)) in ra.iter().zip(rb).enumerate() {
        s[j] += x * y;
    }
    ((s[0] + s[4]) + (s[2] + s[6])) + ((s[1] + s[5]) + (s[3] + s[7]))
}

/// The products `a_i b_j`, `a_0` with all `b` first. Each one is a sum of four parts of its own, whatever
/// goes with it; several times faster than [`dot`] one by one.
pub(crate) fn products(a: &[&[f64]], b: &[&[f64]]) -> Vec<f64> {
    let mut out = vec![0.0; a.len() * b.len()];
    // four `b` stay in the caches for all `a`
    for (j, four) in b.chunks(wy::FOUR).enumerate() {
        let v = std::array::from_fn(|q| four[if q < four.len() { q } else { 0 }]);
        for (i, two) in a.chunks(2).enumerate() {
            let all = wy::dots(v, two[0], two[two.len() - 1]);
            for (q, all) in all.iter().enumerate().take(two.len()) {
                let to = (2 * i + q) * b.len() + wy::FOUR * j;
                out[to..to + four.len()].copy_from_slice(&all[..four.len()]);
            }
        }
    }
    out
}

/// `t = L^-1 t` for every `t`, with the rows of a lower triangle `L`; what a `t` has beyond them stays.
/// Four rows at a time go through all `t`: `L` may be larger than the caches.
pub(crate) fn forward(l: &[Vec<f64>], t: &mut [Vec<f64>]) {
    for (i, four) in l.chunks(wy::FOUR).enumerate() {
        let i = wy::FOUR * i;
        let v = std::array::from_fn(|q| &four[if q < four.len() { q } else { 0 }][..i]);
        for two in t.chunks_mut(2) {
            let all = wy::dots(v, &two[0][..i], &two[two.len() - 1][..i]);
            for (t, all) in two.iter_mut().zip(&all) {
                for (r, (l, s)) in four.iter().zip(all).enumerate() {
                    let mut x = t[i + r] - s;
                    for c in i..i + r {
                        x -= l[c] * t[c];
                    }
                    t[i + r] = x / l[i + r];
                }
            }
        }
    }
}

/// `y += k x`.
pub fn axpy(k: f64, x: &[f64], y: &mut [f64]) {
    for (y, x) in y.iter_mut().zip(x) {
        *y += k * x;
    }
}

/// [`axpy`]`(k, x, y)`, then [`dot`]`(v, y)`, in one pass and with the same bits.
fn axpy_dot(k: f64, x: &[f64], y: &mut [f64], v: &[f64]) -> f64 {
    assert!(x.len() == y.len() && v.len() == y.len());
    let mut s = [0.0f64; 8];
    let (cx, rx) = x.as_chunks::<8>();
    let (cy, ry) = y.as_chunks_mut::<8>();
    let (cv, rv) = v.as_chunks::<8>();
    for ((x, y), v) in cx.iter().zip(cy).zip(cv) {
        for j in 0..8 {
            y[j] += k * x[j];
            s[j] += v[j] * y[j];
        }
    }
    for (j, ((x, y), v)) in rx.iter().zip(ry).zip(rv).enumerate() {
        *y += k * x;
        s[j] += v * *y;
    }
    ((s[0] + s[4]) + (s[2] + s[6])) + ((s[1] + s[5]) + (s[3] + s[7]))
}

/// `y += k_0 x_0`, then `y += k_1 x_1`, .. for four vectors, in one pass and with the same bits.
fn axpy4(k: [f64; 4], x: [&[f64]; 4], y: &mut [f64]) {
    let n = y.len();
    let [a, b, c, d] = x.map(|x| &x[..n]);
    for i in 0..n {
        y[i] = (((y[i] + k[0] * a[i]) + k[1] * b[i]) + k[2] * c[i]) + k[3] * d[i];
    }
}

fn abs_max(x: &[f64]) -> f64 {
    let mut m = 0.0;
    for v in x {
        if v.abs() > m {
            m = v.abs();
        }
    }
    m
}

/// `sqrt(sum x_i^2)` without overflow or harmful underflow.
pub fn norm2(x: &[f64]) -> f64 {
    let s = dot(x, x);
    if s > 1e-200 && s < 1e200 {
        return s.sqrt();
    }
    let top = abs_max(x);
    if top == 0.0 || !top.is_finite() {
        return if s.is_nan() { s } else { top };
    }
    let k = pow2_inv(top);
    let y: Vec<f64> = x.iter().map(|v| v * k).collect();
    dot(&y, &y).sqrt() / k
}

/// A real matrix stored column by column.
#[derive(Clone, Debug)]
pub struct Mat {
    pub rows: usize,
    pub cols: usize,
    pub a: Vec<f64>,
}

impl Mat {
    pub fn zeros(rows: usize, cols: usize) -> Mat {
        Mat {
            rows,
            cols,
            a: vec![0.0; rows * cols],
        }
    }
    pub fn col(&self, j: usize) -> &[f64] {
        &self.a[j * self.rows..(j + 1) * self.rows]
    }
    pub fn col_mut(&mut self, j: usize) -> &mut [f64] {
        &mut self.a[j * self.rows..(j + 1) * self.rows]
    }
    pub fn at(&self, i: usize, j: usize) -> f64 {
        self.a[j * self.rows + i]
    }
}

/// The reflector `I - tau v v^T` with `v_0 = 1` that maps `x` to `(beta, 0, ...)`. On return `x`
/// holds `beta` and `v_1..`. `tau = 0` if there is nothing to do.
fn reflector(x: &mut [f64]) -> f64 {
    let alpha = x[0];
    if abs_max(&x[1..]) == 0.0 {
        return 0.0;
    }
    let n = norm2(x);
    let beta = if alpha > 0.0 { -n } else { n };
    let d = alpha - beta;
    for v in &mut x[1..] {
        *v /= d;
    }
    x[0] = beta;
    (beta - alpha) / beta
}

/// Reflectors applied to a column in one go take at most this many numbers (2 MiB).
const PANEL: usize = 1 << 18;

/// Householder QR in place, columns from left to right, no pivoting; `R` is left in the upper
/// triangle (its diagonal may have either sign). `extra` columns are transformed as well.
///
/// The reflectors reach the columns behind them in groups, one column after the other, so that a
/// matrix larger than the cache is read once per group. Every column still gets every reflector in
/// the same order: the numbers do not depend on the groups. From [`WIDE`] columns on
/// four reflectors at a time are one product ([`wy`]), a third faster, with other last digits.
pub fn qr(m: &mut Mat, extra: Option<&mut Mat>) {
    if m.cols >= WIDE && m.rows >= WIDE {
        qr_by(m, extra, wy::FOUR, true);
    } else {
        qr_by(m, extra, (PANEL / (m.rows + 1)).clamp(1, 32), false);
    }
}

/// Columns from which on [`qr`] applies whole groups of reflectors.
const WIDE: usize = 48;

fn qr_by(m: &mut Mat, extra: Option<&mut Mat>, group: usize, product: bool) {
    let rows = m.rows;
    let steps = if rows < m.cols { rows } else { m.cols };
    let mut extra = extra;
    let others = m.cols + extra.as_ref().map_or(0, |b| b.cols);
    let (r, c, s) = (rows as f64, others as f64, steps as f64);
    // the sum of 4 (r - k) (c - k)
    work::add(4.0 * (r * c * s - 0.5 * (r + c) * s * s + s * s * s / 3.0));
    // column `c` after the reflectors of the steps `from..`, whose `v_1..` stand in the columns `v`
    let apply = |from: usize, taus: &[f64], v: &[f64], c: &mut [f64]| {
        let below = |k: usize| &v[k * rows + k + 1..(k + 1) * rows];
        // the product with the next column, if the last update formed it
        let mut ready = None;
        for (i, tau) in taus.iter().enumerate() {
            let k = from + i;
            if *tau == 0.0 {
                continue;
            }
            let p = ready.take().unwrap_or_else(|| dot(below(k), &c[k + 1..]));
            let s = tau * (c[k] + p);
            c[k] -= s;
            let v = below(k);
            if taus.get(i + 1).is_some_and(|t| *t != 0.0) {
                c[k + 1] += -s * v[0];
                ready = Some(axpy_dot(-s, &v[1..], &mut c[k + 2..], below(k + 1)));
            } else {
                axpy(-s, v, &mut c[k + 1..]);
            }
        }
    };
    let mut taus = Vec::with_capacity(group);
    let mut from = 0;
    while from < steps {
        let to = if from + group < steps {
            from + group
        } else {
            steps
        };
        let (left, right) = m.a.split_at_mut(to * rows);
        taus.clear();
        for k in from..to {
            if work::stopped() {
                return;
            }
            // the columns of the group one after the other: each first gets the reflectors before it
            let (before, own) = left.split_at_mut(k * rows);
            apply(from, &taus, before, &mut own[..rows]);
            taus.push(reflector(&mut own[k..rows]));
        }
        let behind = extra.iter_mut().flat_map(|b| b.a.chunks_exact_mut(rows));
        let behind = right.chunks_exact_mut(rows).chain(behind);
        if product {
            let below = |j: usize| &left[(from + j) * rows + from + j + 1..(from + j + 1) * rows];
            let group = wy::Group::new(rows - from, &taus, below);
            group.apply(behind.map(|c| &mut c[from..]));
        } else {
            for c in behind {
                apply(from, &taus, left, c);
            }
        }
        from = to;
    }
}

/// Most threads of one fit.
static THREADS: AtomicUsize = AtomicUsize::new(8);

/// Bounds the threads of every later fit of this process (at least 1, 8 when never called). For
/// runs with several workers of their own. No result depends on it.
pub fn limit_threads(n: usize) {
    THREADS.store(if n > 1 { n } else { 1 }, Ordering::Relaxed);
}

/// `f(0), .., f(n - 1)`, on up to 8 threads ([`limit_threads`]) if `flops` (all of them together) is worth it. Every
/// result is computed alone and stored by its index, so the number of threads changes nothing.
pub(crate) fn each<T: Send>(n: usize, flops: f64, f: impl Fn(usize) -> T + Sync) -> Vec<T> {
    let mut threads = if flops > 3e7 {
        std::thread::available_parallelism().map_or(1, usize::from)
    } else {
        1
    };
    for most in [THREADS.load(Ordering::Relaxed), n] {
        if threads > most {
            threads = most;
        }
    }
    let mut out: Vec<Option<T>> = Vec::new();
    out.resize_with(n, || None);
    if threads > 1 {
        let size = n.div_ceil(threads);
        std::thread::scope(|s| {
            for (t, part) in out.chunks_mut(size).enumerate() {
                let f = &f;
                let meter = work::handle();
                // where a thread cannot be started its part is left for below
                let _ = std::thread::Builder::new().spawn_scoped(s, move || {
                    meter.help(|| {
                        for (i, x) in part.iter_mut().enumerate() {
                            // Ctrl-C: the calling thread unwinds below
                            if work::stopped() {
                                break;
                            }
                            *x = Some(f(t * size + i));
                        }
                    });
                });
            }
        });
    }
    let _ = work::stopped();
    let out = out.into_iter().enumerate();
    let one = |(i, x): (usize, Option<T>)| {
        x.unwrap_or_else(|| {
            let _ = work::stopped();
            f(i)
        })
    };
    out.map(one).collect()
}

/// Relative size of a diagonal entry of `R` (columns scaled to norm 1) below which the column
/// counts as dependent on the ones before it.
const RANK_TOL: f64 = 1e-13;

/// Least squares `min |A x - b|` by QR. Every column is first divided by its norm; a column that
/// depends on earlier ones gets the coefficient 0.
pub fn least_squares(a: Mat, b: &[f64]) -> Vec<f64> {
    let b = Mat {
        rows: b.len(),
        cols: 1,
        a: b.to_vec(),
    };
    least_squares_many(a, b).a
}

/// [`least_squares`] for several right-hand sides, the columns of `b`; one solution per column.
pub fn least_squares_many(mut a: Mat, mut b: Mat) -> Mat {
    assert_eq!(a.rows, b.rows);
    let n = a.cols;
    let mut c = vec![1.0; n];
    for (j, cj) in c.iter_mut().enumerate() {
        let s = norm2(a.col(j));
        if s > 0.0 && s.is_finite() {
            *cj = s;
            for v in a.col_mut(j) {
                *v /= s;
            }
        }
    }
    qr(&mut a, Some(&mut b));
    let steps = if a.rows < n { a.rows } else { n };
    let mut top = 0.0;
    for j in 0..steps {
        let d = a.at(j, j).abs();
        if d > top {
            top = d;
        }
    }
    let mut all = Mat::zeros(n, b.cols);
    for q in 0..b.cols {
        let y = b.col_mut(q);
        let x = all.col_mut(q);
        for j in (0..steps).rev() {
            let d = a.at(j, j);
            // written so that NaN counts as dependent
            if !(d.abs() >= RANK_TOL * top && d != 0.0) {
                continue;
            }
            x[j] = y[j] / d;
            axpy(-x[j], &a.col(j)[..j], &mut y[..j]);
        }
        for (x, c) in x.iter_mut().zip(&c) {
            *x /= c;
        }
    }
    all
}

/// The inverse of the upper triangle of `r` (its first `cols` rows). `None` if a diagonal entry
/// is 0 or not finite.
pub fn inverse_upper(r: &Mat) -> Option<Mat> {
    let n = r.cols;
    let mut x = Mat::zeros(n, n);
    work::add((n * n * n) as f64 / 3.0);
    for j in 0..n {
        if work::stopped() {
            return None;
        }
        let c = x.col_mut(j);
        c[j] = 1.0;
        for i in (0..=j).rev() {
            let d = r.at(i, i);
            if d == 0.0 || !d.is_finite() {
                return None;
            }
            c[i] /= d;
            let t = c[i];
            axpy(-t, &r.col(i)[..i], &mut c[..i]);
        }
    }
    Some(x)
}

/// Iterations before giving up, times the size of the matrix. A bound per eigenvalue would fail on
/// models with many ports, where every pole occurs once per port and the first of a group of nearly
/// equal eigenvalues takes most of the work.
const MAX_ITER: usize = 30;

/// The eigenvalues of a real `n x n` matrix (row-major), in the order they are found; a complex
/// pair is exactly conjugate. `None` if an entry is not finite or the iteration does not end.
///
/// Balancing by powers of two, Householder reduction to Hessenberg form, then the double-shift QR
/// iteration with the exceptional shifts of Martin, Peters and Wilkinson after every 10 iterations
/// for one eigenvalue.
pub fn eigenvalues(n: usize, a: &[f64]) -> Option<Vec<C64>> {
    assert_eq!(a.len(), n * n);
    if a.iter().any(|x| !x.is_finite()) {
        return None;
    }
    let mut h = a.to_vec();
    balance(n, &mut h);
    hessenberg(n, &mut h);
    francis(n, &mut h, SWEEP, None)
}

/// Diagonal similarity by powers of two until row and column sums differ by less than a factor 2.
fn balance(n: usize, a: &mut [f64]) {
    for _ in 0..60 {
        let mut done = true;
        for i in 0..n {
            let (mut c, mut r) = (0.0, 0.0);
            for j in 0..n {
                if j != i {
                    c += a[j * n + i].abs();
                    r += a[i * n + j].abs();
                }
            }
            if c == 0.0 || r == 0.0 || !(c + r).is_finite() {
                continue;
            }
            let s = c + r;
            let mut f = 1.0;
            while c < r / 2.0 {
                f *= 2.0;
                c *= 4.0;
            }
            while c >= r * 2.0 {
                f /= 2.0;
                c /= 4.0;
            }
            if (c + r) / f < 0.95 * s {
                done = false;
                let g = 1.0 / f;
                for x in &mut a[i * n..(i + 1) * n] {
                    *x *= g;
                }
                for j in 0..n {
                    a[j * n + i] *= f;
                }
            }
        }
        if done {
            break;
        }
    }
}

fn hessenberg(n: usize, a: &mut [f64]) {
    let mut v = vec![0.0; n];
    let mut w = vec![0.0; n];
    for k in 0..n.saturating_sub(2) {
        let m = n - k - 1;
        work::add((4 * m * (m + n)) as f64);
        if work::stopped() {
            return;
        }
        for i in 0..m {
            v[i] = a[(k + 1 + i) * n + k];
        }
        let tau = reflector(&mut v[..m]);
        for i in 0..m {
            a[(k + 1 + i) * n + k] = if i == 0 { v[0] } else { 0.0 };
        }
        if tau == 0.0 {
            continue;
        }
        v[0] = 1.0;
        let (v, w) = (&v[..m], &mut w[..m]);
        w.fill(0.0);
        let (above, below) = a.split_at_mut((k + 1) * n);
        let (vs, last) = v.as_chunks::<4>();
        let mut rows = below.chunks_exact(4 * n);
        for (v, rows) in vs.iter().zip(&mut rows) {
            axpy4(
                *v,
                std::array::from_fn(|i| &rows[i * n + k + 1..(i + 1) * n]),
                w,
            );
        }
        for (v, row) in last.iter().zip(rows.remainder().chunks_exact(n)) {
            axpy(*v, &row[k + 1..], w);
        }
        // from the left and from the right, row by row
        for (x, row) in v.iter().zip(below.chunks_exact_mut(n)) {
            let s = tau * axpy_dot(-(tau * x), w, &mut row[k + 1..], v);
            axpy(-s, v, &mut row[k + 1..]);
        }
        for row in above.chunks_exact_mut(n) {
            let s = tau * dot(&row[k + 1..], v);
            axpy(-s, v, &mut row[k + 1..]);
        }
    }
}

/// Rows that a sweep treats side by side.
const LANES: usize = 4;

fn copysign(a: f64, s: f64) -> f64 {
    if s >= 0.0 { a.abs() } else { -a.abs() }
}

/// Reflectors of a sweep that are applied to the far parts of the matrix together.
const SWEEP: usize = 24;

/// A step of a sweep: `(1, q, r)` and `(vx, vy, vz)` act on three rows or columns from `k` on, or on two.
#[derive(Clone, Copy)]
struct Bulge {
    k: usize,
    three: bool,
    q: f64,
    r: f64,
    v: [f64; 3],
}

impl Bulge {
    /// Applied from the left to the columns `from..to`.
    #[inline(always)]
    fn rows(&self, n: usize, h: &mut [f64], from: usize, to: usize) {
        let (q, r, [vx, vy, vz]) = (self.q, self.r, self.v);
        let (r0, rest) = h[self.k * n..].split_at_mut(n);
        let (r1, rest) = rest.split_at_mut(n);
        let (r0, r1) = (&mut r0[from..to], &mut r1[from..to]);
        if self.three {
            for ((a, b), c) in r0.iter_mut().zip(r1).zip(&mut rest[from..to]) {
                let t = *a + q * *b + r * *c;
                *a -= t * vx;
                *b -= t * vy;
                *c -= t * vz;
            }
        } else {
            for (a, b) in r0.iter_mut().zip(r1) {
                let t = *a + q * *b;
                *a -= t * vx;
                *b -= t * vy;
            }
        }
    }

    /// Applied from the right to `L` rows side by side; `x[0]` is column `first`.
    #[inline(always)]
    fn cols<const L: usize>(&self, x: &mut [[f64; L]], first: usize) {
        let (q, r, [vx, vy, vz]) = (self.q, self.r, self.v);
        let k = self.k - first;
        if self.three {
            let [a, b, c] = &mut x[k..k + 3] else { return };
            for i in 0..L {
                let t = vx * a[i] + vy * b[i] + vz * c[i];
                a[i] -= t;
                b[i] -= t * q;
                c[i] -= t * r;
            }
        } else {
            let [a, b] = &mut x[k..k + 2] else { return };
            for i in 0..L {
                let t = vx * a[i] + vy * b[i];
                a[i] -= t;
                b[i] -= t * q;
            }
        }
    }
}

/// Applies `all` from the right to `L` whole rows, of which the columns `from..to` change.
#[inline(always)]
fn sweep_rows<const L: usize>(
    n: usize,
    rows: &mut [f64],
    from: usize,
    to: usize,
    all: &[Bulge],
    x: &mut [[f64; L]],
) {
    let x = &mut x[..to - from];
    for (l, row) in rows.chunks_exact(n).enumerate() {
        for (x, v) in x.iter_mut().zip(&row[from..to]) {
            x[l] = *v;
        }
    }
    for b in all {
        b.cols(x, from);
    }
    for (l, row) in rows.chunks_exact_mut(n).enumerate() {
        for (x, v) in x.iter().zip(&mut row[from..to]) {
            *v = x[l];
        }
    }
}

/// Step `k` of a sweep over the rows and columns `l..=hi`: the reflector for the entries below the diagonal
/// in column `k - 1` (or for `start`), applied to the columns `k..end` of its rows and to the rows from `from` on
/// of its columns. `None` if there is nothing to do.
#[inline(always)]
fn reflect(
    n: usize,
    h: &mut [f64],
    k: usize,
    start: Option<[f64; 3]>,
    (l, hi): (usize, usize),
    (from, end): (usize, usize),
) -> Option<Bulge> {
    let three = k + 1 != hi;
    let mut scale = 1.0;
    let [mut p, mut q, mut r] = start.unwrap_or_else(|| {
        let r = if three { h[(k + 2) * n + k - 1] } else { 0.0 };
        [h[k * n + k - 1], h[(k + 1) * n + k - 1], r]
    });
    if start.is_none() {
        scale = p.abs() + q.abs() + r.abs();
        if scale == 0.0 {
            return None;
        }
        p /= scale;
        q /= scale;
        r /= scale;
    }
    let s = copysign((p * p + q * q + r * r).sqrt(), p);
    if s == 0.0 {
        return None;
    }
    if start.is_none() {
        h[k * n + k - 1] = -s * scale;
        h[(k + 1) * n + k - 1] = 0.0;
        if three {
            h[(k + 2) * n + k - 1] = 0.0;
        }
    } else if k > l {
        h[k * n + k - 1] = -h[k * n + k - 1];
    }
    p += s;
    let v = [p / s, q / s, r / s];
    q /= p;
    r /= p;
    let b = Bulge { k, three, q, r, v };
    b.rows(n, h, k, end);
    let last = if k + 3 < hi { k + 3 } else { hi };
    for row in h[from * n..(last + 1) * n].chunks_exact_mut(n) {
        b.cols(row[from..end].as_chunks_mut::<1>().0, from);
    }
    Some(b)
}

/// `group`: reflectors that reach the far parts together; no number depends on it. A sweep runs down the
/// diagonal in windows of so many steps. Inside the window every reflector acts at once. The columns
/// to the right of it take only products from the left, the rows above it only products from the right, so
/// both get them afterwards, in the same order.
///
/// With `v` the whole of `h` becomes its Schur form (diagonal blocks of one or two rows) and `v` is multiplied by
/// the basis. Without it only the eigenvalues are right, and a large matrix takes the way of [`deflate`].
fn francis(n: usize, h: &mut [f64], group: usize, mut v: Option<&mut [f64]>) -> Option<Vec<C64>> {
    let mut bulges: Vec<Bulge> = Vec::with_capacity(group);
    let mut lanes = vec![[0.0; LANES]; group + 2];
    let mut lane = vec![[0.0; 1]; group + 2];
    let mut e = Vec::with_capacity(n);
    let mut norm = 0.0;
    for i in 0..n {
        for j in i.saturating_sub(1)..n {
            norm += h[i * n + j].abs();
        }
    }
    let mut shift = 0.0;
    // the active block is l..=hi
    let mut end = n;
    let (mut its, mut total) = (0, 0);
    while end > 0 {
        let hi = end - 1;
        let mut l = hi;
        while l > 0 {
            let mut s = h[(l - 1) * n + l - 1].abs() + h[l * n + l].abs();
            if s == 0.0 {
                s = norm;
            }
            if h[l * n + l - 1].abs() + s == s {
                h[l * n + l - 1] = 0.0;
                break;
            }
            l -= 1;
        }
        let mut x = h[hi * n + hi];
        if l == hi {
            e.push(C64::new(x + shift, 0.0));
            h[hi * n + hi] = x + shift;
            end -= 1;
            its = 0;
            continue;
        }
        let mut y = h[(hi - 1) * n + hi - 1];
        let mut w = h[hi * n + hi - 1] * h[(hi - 1) * n + hi];
        if l + 1 == hi {
            let p = 0.5 * (y - x);
            let q = p * p + w;
            let z = q.abs().sqrt();
            x += shift;
            h[hi * n + hi] = x;
            h[(hi - 1) * n + hi - 1] = y + shift;
            if q >= 0.0 {
                let z = p + copysign(z, p);
                e.push(C64::new(x + z, 0.0));
                e.push(C64::new(if z != 0.0 { x - w / z } else { x }, 0.0));
            } else {
                e.push(C64::new(x + p, z));
                e.push(C64::new(x + p, -z));
            }
            end -= 2;
            its = 0;
            continue;
        }
        if total == MAX_ITER * n || work::stopped() {
            return None;
        }
        total += 1;
        if v.is_none() && end - l >= deflate::LARGE {
            let size = end - l;
            let (window, pairs) = deflate::sizes(size);
            work::add((25 * window * window * window + 2 * size * window * window) as f64);
            let (ready, mut shifts) = deflate::deflate(n, h, (l, hi), window)?;
            if ready > 0 {
                its = 0;
            }
            // enough were ready: the next look costs less than a sweep
            if 7 * ready > window {
                continue;
            }
            its += 1;
            if its % 6 == 0 {
                // no progress: other shifts
                shifts.clear();
                for i in (l + 2..=hi).rev().step_by(2).take(pairs) {
                    let s = h[i * n + i - 1].abs() + h[(i - 1) * n + i - 2].abs();
                    let x = h[i * n + i] + 0.75 * s;
                    shifts.push([x, x, -0.4375 * s * s]);
                }
            }
            if shifts.is_empty() {
                let at = |i: usize, k: usize| h[(hi - i) * n + hi - k];
                shifts.push([at(0, 0), at(1, 1), at(0, 1) * at(1, 0)]);
            }
            shifts.truncate(pairs);
            work::add((10 * shifts.len() * size * size) as f64);
            deflate::train(n, h, (l, hi), &shifts, 3 * pairs);
            continue;
        }
        work::add((10 * (end - l) * (end - l)) as f64);
        if its > 0 && its % 10 == 0 {
            shift += x;
            for i in 0..=hi {
                h[i * n + i] -= x;
            }
            let s = h[hi * n + hi - 1].abs() + h[(hi - 1) * n + hi - 2].abs();
            x = 0.75 * s;
            y = x;
            w = -0.4375 * s * s;
        }
        its += 1;
        // first column of (H - s1)(H - s2), started as low as two small subdiagonals allow
        let mut m = hi - 2;
        let (mut p, mut q, mut r);
        loop {
            let z = h[m * n + m];
            let (a, b) = (x - z, y - z);
            p = (a * b - w) / h[(m + 1) * n + m] + h[m * n + m + 1];
            q = h[(m + 1) * n + m + 1] - z - a - b;
            r = h[(m + 2) * n + m + 1];
            let s = p.abs() + q.abs() + r.abs();
            if s > 0.0 {
                p /= s;
                q /= s;
                r /= s;
            }
            if m == l {
                break;
            }
            let u = h[m * n + m - 1].abs() * (q.abs() + r.abs());
            let v =
                p.abs() * (h[(m - 1) * n + m - 1].abs() + z.abs() + h[(m + 1) * n + m + 1].abs());
            if u + v == v {
                break;
            }
            m -= 1;
        }
        let (right, first) = if v.is_some() { (n, 0) } else { (hi + 1, l) };
        let mut from = m;
        while from < hi {
            let to = if from + group < hi { from + group } else { hi };
            // the last column that a reflector of this window reaches, and one more
            let end = if to + 2 < hi + 1 { to + 2 } else { hi + 1 };
            bulges.clear();
            for k in from..to {
                let start = (k == m).then_some([p, q, r]);
                bulges.extend(reflect(n, h, k, start, (l, hi), (from, end)));
            }
            for b in &bulges {
                b.rows(n, h, end, right);
            }
            let whole = v.as_deref_mut().unwrap_or(&mut []);
            for part in [&mut h[first * n..from * n], whole] {
                let mut fours = part.chunks_exact_mut(LANES * n);
                for rows in &mut fours {
                    sweep_rows(n, rows, from, end, &bulges, &mut lanes);
                }
                for row in fours.into_remainder().chunks_exact_mut(n) {
                    sweep_rows(n, row, from, end, &bulges, &mut lane);
                }
            }
            from = to;
        }
    }
    Some(e)
}

/// The multipliers `l >= 0` of `min 1/2 |z|^2` subject to `Y z <= h`; then `z = -Y^T l`. `y` holds
/// the rows of `Y` one after the other. (`min 1/2 x^T H x` with `A x <= h` is this problem for
/// `Y = A L`, `L L^T = H^-1`, `x = L z`.)
///
/// This is the dual, `min 1/2 l^T G l + h^T l` with `G = Y Y^T`, whose diagonal gets
/// `1e-12 trace(G) / n`. Active set: the constraint with the largest violation enters (lowest index
/// on ties), the set is solved by Cholesky, and where a multiplier would turn negative the step is
/// cut there and that constraint leaves. Ends when no violation is above `1e-10 max|h|`, or after
/// `6 n + 20` entries.
pub fn dual_qp(y: &[f64], h: &[f64]) -> Vec<f64> {
    let n = h.len();
    let mut l = vec![0.0; n];
    if n == 0 {
        return l;
    }
    let len = y.len() / n;
    assert_eq!(y.len(), n * len);
    let row = |i: usize| &y[i * len..(i + 1) * len];
    let reg = 1e-12 * dot(y, y) / n as f64;
    let tol = 1e-10 * (1e-300 + abs_max(h));
    let mut act: Vec<usize> = Vec::new();
    // Cholesky factor of G over the active set, one row per active constraint
    let mut chol: Vec<Vec<f64>> = Vec::new();
    let mut barred = vec![false; n];
    let mut on = vec![false; n];
    for _ in 0..6 * n + 20 {
        // z, and the violation of every constraint (three times: the rows come from memory)
        work::add((6 * len * (act.len() + n)) as f64);
        if work::stopped() {
            break;
        }
        let mut z = vec![0.0; len];
        for &j in &act {
            axpy(-l[j], row(j), &mut z);
        }
        let (mut k, mut most) = (n, 0.0);
        for i in 0..n {
            if !on[i] && !barred[i] {
                let r = dot(row(i), &z) - h[i];
                if k == n || r > most {
                    (k, most) = (i, r);
                }
            }
        }
        // written so that NaN ends the loop
        if k == n || !(most > if act.is_empty() { 0.0 } else { tol }) {
            break;
        }
        act.push(k);
        on[k] = true;
        loop {
            for i in chol.len()..act.len() {
                work::add((6 * i * (len + i / 2)) as f64);
                let mut c = Vec::with_capacity(i + 1);
                for j in 0..i {
                    let s = dot(row(act[i]), row(act[j])) - dot(&c[..j], &chol[j][..j]);
                    c.push(s / chol[j][j]);
                }
                let d = dot(row(act[i]), row(act[i])) + reg - dot(&c, &c);
                let d = if d > reg { d } else { reg };
                c.push(d.sqrt());
                chol.push(c);
            }
            let m = act.len();
            work::add((2 * m * m) as f64);
            let mut z: Vec<f64> = act.iter().map(|&i| -h[i]).collect();
            for i in 0..m {
                z[i] = (z[i] - dot(&chol[i][..i], &z[..i])) / chol[i][i];
            }
            for i in (0..m).rev() {
                z[i] /= chol[i][i];
                let t = z[i];
                axpy(-t, &chol[i][..i], &mut z[..i]);
            }
            let mut cut = 1.0;
            let mut whole = true;
            for (z, &i) in z.iter().zip(&act) {
                if !(*z > 0.0) {
                    whole = false;
                    let a = l[i] / (l[i] - z);
                    if a < cut {
                        cut = a;
                    }
                }
            }
            if whole {
                for (z, &i) in z.iter().zip(&act) {
                    l[i] = *z;
                }
                barred.fill(false);
                break;
            }
            let mut top = 0.0;
            for (z, &i) in z.iter().zip(&act) {
                l[i] += cut * (z - l[i]);
                if l[i] > top {
                    top = l[i];
                }
            }
            let mut first = m;
            for (q, &i) in act.iter().enumerate() {
                if !(l[i] > 1e-14 * top) {
                    l[i] = 0.0;
                    on[i] = false;
                    // the one that just came in and leaves at once waits for the next change
                    barred[i] |= i == k;
                    if q < first {
                        first = q;
                    }
                }
            }
            act.retain(|&i| on[i]);
            chol.truncate(first);
            if act.is_empty() || first == m {
                break;
            }
        }
    }
    l
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::dense::abs;

    /// Reproducible numbers in -1..1.
    pub struct Rnd(pub u64);
    impl Rnd {
        pub fn u(&mut self) -> f64 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (self.0 >> 11) as f64 / (1u64 << 52) as f64 - 1.0
        }
        fn mat(&mut self, rows: usize, cols: usize) -> Mat {
            let mut m = Mat::zeros(rows, cols);
            m.a.fill_with(|| self.u());
            m
        }
    }

    /// `A^T B`.
    fn tmul(a: &Mat, b: &Mat) -> Mat {
        let mut c = Mat::zeros(a.cols, b.cols);
        for j in 0..b.cols {
            for i in 0..a.cols {
                c.col_mut(j)[i] = dot(a.col(i), b.col(j));
            }
        }
        c
    }

    /// A random orthogonal matrix: the reflectors applied to the unit matrix.
    fn orthogonal(r: &mut Rnd, n: usize) -> Mat {
        let mut a = r.mat(n, n);
        let mut q = Mat::zeros(n, n);
        for i in 0..n {
            q.col_mut(i)[i] = 1.0;
        }
        qr(&mut a, Some(&mut q));
        q
    }

    #[test]
    fn threads_keep_the_order() {
        for n in 0..40 {
            let want: Vec<usize> = (0..n).collect();
            assert_eq!(each(n, 1e9, |i| i), want);
            assert_eq!(each(n, 0.0, |i| i), want);
        }
    }

    #[test]
    fn qr_keeps_the_gram_matrix() {
        let mut r = Rnd(1);
        for (rows, cols) in [
            (1, 1),
            (7, 7),
            (40, 13),
            (5, 9),
            (200, 38),
            (203, 97),
            (90, 131),
        ] {
            let a = r.mat(rows, cols);
            let mut q = a.clone();
            qr(&mut q, None);
            for j in 0..cols {
                q.col_mut(j).iter_mut().skip(j + 1).for_each(|x| *x = 0.0);
            }
            let (g, h) = (tmul(&a, &a), tmul(&q, &q));
            for (x, y) in g.a.iter().zip(&h.a) {
                assert!((x - y).abs() < 1e-14 * rows as f64, "{x} {y}");
            }
        }
    }

    #[test]
    fn least_squares_known_solutions() {
        let mut r = Rnd(2);
        // columns from 1e-150 to 1e150
        let (rows, cols) = (60, 11);
        let mut a = r.mat(rows, cols);
        let x: Vec<f64> = (0..cols).map(|_| r.u()).collect();
        let mut b = vec![0.0; rows];
        for (j, x) in x.iter().enumerate() {
            axpy(*x, a.col(j), &mut b);
        }
        let scale = |j: usize| fs_libm::exp2(100.0 * (j as f64 - 5.0));
        for j in 0..cols {
            a.col_mut(j).iter_mut().for_each(|v| *v *= scale(j));
        }
        let y = least_squares(a.clone(), &b);
        for (j, x) in x.iter().enumerate() {
            assert!((y[j] * scale(j) - x).abs() < 1e-13);
        }
        // a residual is orthogonal to the columns
        b[3] += 1.0;
        let y = least_squares(a.clone(), &b);
        for (j, y) in y.iter().enumerate() {
            axpy(-y, a.col(j), &mut b);
        }
        for j in 0..cols {
            assert!(dot(a.col(j), &b).abs() < 1e-13 * scale(j));
        }
        // a repeated column and a zero column get the coefficient 0
        let mut m = Mat::zeros(4, 3);
        m.a.copy_from_slice(&[1.0, 2.0, 3.0, 4.0, 2.0, 4.0, 6.0, 8.0, 0.0, 0.0, 0.0, 0.0]);
        let y = least_squares(m, &[2.0, 4.0, 6.0, 8.0]);
        assert!((y[0] - 2.0).abs() < 1e-15 && y[1] == 0.0 && y[2] == 0.0);
    }

    #[test]
    fn one_pass_has_the_bits_of_two() {
        let mut r = Rnd(11);
        for n in 0..40 {
            let mut row = || (0..n).map(|_| r.u()).collect::<Vec<f64>>();
            let (x, y, v) = (row(), row(), row());
            let (mut a, mut b) = (y.clone(), y.clone());
            axpy(0.3, &x, &mut a);
            assert_eq!(
                axpy_dot(0.3, &x, &mut b, &v).to_bits(),
                dot(&v, &a).to_bits()
            );
            assert_eq!(a, b);
            let k = [0.7, -0.2, 1.1, 0.4];
            let all = [&x[..], &y, &v, &x];
            for (k, x) in k.iter().zip(all) {
                axpy(*k, x, &mut a);
            }
            axpy4(k, all, &mut b);
            assert_eq!(a, b);
        }
    }

    #[test]
    fn windows_of_a_sweep_change_no_number() {
        let mut r = Rnd(5);
        for n in [3, 4, 9, 30, 61] {
            let mut h: Vec<f64> = (0..n * n).map(|_| r.u()).collect();
            hessenberg(n, &mut h);
            let of = |group| francis(n, &mut h.clone(), group, None).unwrap();
            let one = of(1);
            assert_eq!(one.len(), n);
            for group in [2, 3, 7, SWEEP, 1000] {
                assert_eq!(of(group), one, "{n} {group}");
            }
        }
    }

    /// `v t v^T - a`, largest entry.
    fn residual(n: usize, v: &[f64], t: &[f64], a: &[f64]) -> f64 {
        let mut worst = 0.0f64;
        for i in 0..n {
            let mut vt = vec![0.0; n];
            for k in 0..n {
                axpy(v[i * n + k], &t[k * n..(k + 1) * n], &mut vt);
            }
            for j in 0..n {
                let d = (dot(&vt, &v[j * n..(j + 1) * n]) - a[i * n + j]).abs();
                worst = if d > worst { d } else { worst };
            }
        }
        worst
    }

    fn unit_matrix(n: usize) -> Vec<f64> {
        (0..n * n).map(|i| f64::from(i % (n + 1) == 0)).collect()
    }

    #[test]
    fn schur_form_and_exchange_of_blocks() {
        let mut r = Rnd(11);
        for n in [2, 3, 5, 12, 40] {
            let mut a: Vec<f64> = (0..n * n).map(|_| r.u()).collect();
            if n == 12 {
                // the roots of 1 need other shifts than the usual ones
                a = (0..n * n)
                    .map(|i| f64::from(i / n == (i % n + 1) % n))
                    .collect();
            }
            hessenberg(n, &mut a);
            let (mut t, mut v) = (a.clone(), unit_matrix(n));
            let e = francis(n, &mut t, SWEEP, Some(&mut v)).unwrap();
            assert_eq!(e.len(), n);
            assert!(residual(n, &v, &t, &a) < 1e-13 * n as f64, "{n}");
            // the last block goes up to the top
            let mut done = 0;
            let block = |t: &[f64], end: usize| {
                1 + usize::from(end > 1 && t[(end - 1) * n + end - 2] != 0.0)
            };
            let own = block(&t, n);
            let mut at = n - own;
            let trace = |t: &[f64], at: usize| (at..at + own).map(|i| t[i * n + i]).sum::<f64>();
            let want = trace(&t, at);
            while at > 0 {
                let before = block(&t, at);
                assert!(deflate::exchange(
                    n,
                    &mut t,
                    &mut v,
                    at - before,
                    before,
                    own
                ));
                at -= before;
                done += 1;
            }
            assert!((trace(&t, 0) - want).abs() < 1e-12, "{n} {done}");
            assert!(residual(n, &v, &t, &a) < 1e-13 * n as f64, "{n}");
            for i in 0..n {
                for j in 0..i {
                    assert!(j + 1 == i || t[i * n + j] == 0.0, "{n} {i} {j}");
                }
            }
        }
        // equal eigenvalues stay where they are
        let mut t = [2.0, 1.0, 0.0, 2.0];
        assert!(!deflate::exchange(2, &mut t, &mut unit_matrix(2), 0, 1, 1));
        assert_eq!(t, [2.0, 1.0, 0.0, 2.0]);
    }

    /// Many shifts and one double shift find the same eigenvalues.
    #[test]
    fn eigenvalues_of_large_matrices() {
        let mut r = Rnd(12);
        for (n, kind) in [(150, 0), (151, 1), (190, 2), (260, 0), (330, 3), (200, 4)] {
            let mut a: Vec<f64> = (0..n * n).map(|_| r.u()).collect();
            for i in 0..n {
                for j in 0..n {
                    let x = &mut a[i * n + j];
                    match kind {
                        // rows of very different size
                        1 => *x *= [1e-3, 1e-2, 0.1, 1.0, 10.0, 1e2, 1e3][i % 7],
                        // two halves that hardly see each other
                        2 if (i < n / 2) != (j < n / 2) => *x *= 1e-14,
                        // many nearly equal eigenvalues next to a line
                        3 => {
                            *x *= 1e-3;
                            if i == j {
                                *x -= (i / 20) as f64;
                            }
                        }
                        // the roots of 1: the usual shifts are 0 and change nothing
                        4 => *x = f64::from(i == (j + 1) % n),
                        _ => {}
                    }
                }
            }
            balance(n, &mut a);
            hessenberg(n, &mut a);
            let size = norm2(&a);
            let (mut t, mut v) = (a.clone(), unit_matrix(n));
            let mut want = francis(n, &mut t, SWEEP, Some(&mut v)).unwrap();
            let got = francis(n, &mut a.clone(), SWEEP, None).unwrap();
            assert_eq!(got.len(), n);
            let mut worst = 0.0f64;
            for x in &got {
                let far = |y: &C64| fs_libm::hypot(x.re - y.re, x.im - y.im);
                let (i, d) = (want.iter().map(far).enumerate())
                    .min_by(|a, b| a.1.total_cmp(&b.1))
                    .unwrap();
                worst = if d > worst { d } else { worst };
                want.swap_remove(i);
            }
            assert!(worst < 1e-10 * size, "{n} {kind}: {worst:e} of {size:e}");
            let sum = |e: &[C64]| e.iter().map(|e| e.re).sum::<f64>();
            let trace: f64 = (0..n).map(|i| a[i * n + i]).sum();
            assert!((sum(&got) - trace).abs() < 1e-12 * size * n as f64);
        }
    }

    #[test]
    fn eigenvalues_known() {
        let mut r = Rnd(3);
        for (n, scaled) in [
            (1, false),
            (2, false),
            (9, false),
            (40, false),
            (9, true),
            (40, true),
        ] {
            // block diagonal with known pairs, turned by an orthogonal matrix, badly scaled rows
            let mut want: Vec<C64> = Vec::new();
            let mut d = Mat::zeros(n, n);
            let mut i = 0;
            while i < n {
                let (x, y) = (r.u() - 1.5, 3.0 * (r.u() + 1.2));
                if i + 1 < n && i % 3 != 2 {
                    d.col_mut(i)[i] = x;
                    d.col_mut(i + 1)[i + 1] = x;
                    d.col_mut(i + 1)[i] = y;
                    d.col_mut(i)[i + 1] = -y;
                    want.extend([C64::new(x, y), C64::new(x, -y)]);
                    i += 2;
                } else {
                    d.col_mut(i)[i] = x;
                    want.push(C64::new(x, 0.0));
                    i += 1;
                }
            }
            let q = orthogonal(&mut r, n);
            let a = tmul(&tmul(&d, &q), &q);
            let s = |i: usize| {
                if scaled {
                    fs_libm::exp2(((i * 7) % 11) as f64 * 6.0)
                } else {
                    1.0
                }
            };
            let m: Vec<f64> = (0..n * n)
                .map(|k| a.at(k / n, k % n) * s(k / n) / s(k % n))
                .collect();
            let mut got = eigenvalues(n, &m).expect("converges");
            assert_eq!(got.len(), n);
            for w in want {
                let e = |g: &C64| abs(C64::new(g.re - w.re, g.im - w.im));
                let k = (0..got.len()).min_by(|a, b| e(&got[*a]).total_cmp(&e(&got[*b])));
                let g = got.swap_remove(k.unwrap());
                assert!(e(&g) < 1e-12 * n as f64, "{n} {scaled}: {g:?} {w:?}");
            }
        }
        // companion matrix of (x - 1)...(x - 5), a zero matrix, a Jordan block, bad input
        let c = [
            15.0, -85.0, 225.0, -274.0, 120.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0,
            0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0,
        ];
        let mut e = eigenvalues(5, &c).unwrap();
        e.sort_by(|a, b| a.re.total_cmp(&b.re));
        for (i, e) in e.iter().enumerate() {
            assert!((e.re - (i + 1) as f64).abs() < 1e-10 && e.im == 0.0);
        }
        assert!(
            eigenvalues(3, &[0.0; 9])
                .unwrap()
                .iter()
                .all(|e| e.re == 0.0)
        );
        let e = eigenvalues(3, &[2.0, 1.0, 0.0, 0.0, 2.0, 1.0, 0.0, 0.0, 2.0]).unwrap();
        assert!(e.iter().all(|e| (e.re - 2.0).abs() < 1e-4));
        assert!(eigenvalues(1, &[f64::NAN]).is_none());
        assert_eq!(eigenvalues(0, &[]), Some(vec![]));
    }

    /// The groups of reflectors change no bit; also with a column of zeros and more columns than
    /// rows.
    #[test]
    fn qr_is_the_same_in_groups() {
        let mut r = Rnd(11);
        for (rows, cols) in [(40, 17), (23, 23), (9, 14), (60, 1), (1, 3)] {
            let mut a = r.mat(rows, cols);
            if cols > 5 {
                a.col_mut(4).fill(0.0);
            }
            let b = r.mat(rows, 2);
            let by = |group: usize| {
                let (mut a, mut b) = (a.clone(), b.clone());
                qr_by(&mut a, Some(&mut b), group, false);
                a.a.iter()
                    .chain(&b.a)
                    .map(|v| v.to_bits())
                    .collect::<Vec<u64>>()
            };
            let one = by(1);
            for group in [2, 5, 32] {
                assert_eq!(by(group), one, "{rows} x {cols} by {group}");
            }
        }
    }

    /// Groups as products give the same factors within rounding.
    #[test]
    fn products_and_forward() {
        let mut r = Rnd(13);
        for n in [0, 1, 3, 4, 9, 30] {
            for (k, m) in [(1, 1), (2, 4), (3, 5), (5, 2)] {
                let (a, b) = (r.mat(n, k), r.mat(n, m));
                let a: Vec<&[f64]> = (0..k).map(|j| a.col(j)).collect();
                let b: Vec<&[f64]> = (0..m).map(|j| b.col(j)).collect();
                let all = products(&a, &b);
                assert_eq!(all.len(), k * m);
                for (i, a) in a.iter().enumerate() {
                    for (j, b) in b.iter().enumerate() {
                        let v = all[i * m + j];
                        assert!((v - dot(a, b)).abs() < 1e-14);
                        // the same bits whatever goes with it
                        assert_eq!(v.to_bits(), products(&[a], &[b])[0].to_bits());
                    }
                }
            }
            // a lower triangle by rows, and columns with two numbers more
            let l: Vec<Vec<f64>> = (0..n)
                .map(|i| {
                    (0..=i)
                        .map(|j| r.u() + if i == j { 4.0 } else { 0.0 })
                        .collect()
                })
                .collect();
            for k in [1, 2, 3] {
                let b: Vec<Vec<f64>> = (0..k)
                    .map(|_| (0..n + 2).map(|_| r.u()).collect())
                    .collect();
                let mut t = b.clone();
                forward(&l, &mut t);
                for (t, b) in t.iter().zip(&b) {
                    for (i, l) in l.iter().enumerate() {
                        assert!((dot(l, &t[..=i]) - b[i]).abs() < 1e-13);
                    }
                    assert_eq!(t[n..], b[n..]);
                }
            }
        }
    }

    #[test]
    fn qr_with_products() {
        let mut r = Rnd(12);
        for (rows, cols, others) in [
            (60, 49, 1),
            (131, 90, 2),
            (50, 77, 0),
            (75, 3, 5),
            (7, 7, 1),
        ] {
            let mut a = r.mat(rows, cols);
            a.col_mut(2).fill(0.0);
            let b = r.mat(rows, others);
            let by = |group: usize, product: bool| {
                let (mut a, mut b) = (a.clone(), b.clone());
                qr_by(&mut a, Some(&mut b), group, product);
                (a.a, b.a)
            };
            let one = by(1, false);
            for group in 1..=wy::FOUR {
                let got = by(group, true);
                for (x, y) in got.0.iter().chain(&got.1).zip(one.0.iter().chain(&one.1)) {
                    assert!((x - y).abs() < 1e-11, "{rows} x {cols} by {group}: {x} {y}");
                }
            }
        }
    }

    #[test]
    fn dual_qp_meets_the_optimality_conditions() {
        let mut r = Rnd(4);
        for (m, n, scaled) in [
            (1, 1, false),
            (5, 8, false),
            (30, 12, false),
            (30, 40, true),
        ] {
            for _ in 0..20 {
                let mut a = r.mat(n, m);
                let mut h: Vec<f64> = (0..m).map(|_| r.u()).collect();
                if m > 2 {
                    // a constraint given twice
                    let c = a.col(0).to_vec();
                    a.col_mut(1).copy_from_slice(&c);
                    h[1] = h[0];
                }
                for (j, h) in h.iter_mut().enumerate() {
                    let k = if scaled {
                        fs_libm::exp2((j % 9) as f64 * 2.0 - 8.0)
                    } else {
                        1.0
                    };
                    a.col_mut(j).iter_mut().for_each(|x| *x *= k);
                    *h *= k;
                }
                if n < m {
                    // more constraints than unknowns: keep 0 or a multiple of it feasible
                    h.iter_mut().for_each(|x| *x = x.abs() - 0.3);
                    let p: Vec<f64> = (0..n).map(|_| 3.0 * r.u()).collect();
                    for (j, h) in h.iter_mut().enumerate() {
                        let v = dot(a.col(j), &p);
                        if *h < v {
                            *h = v;
                        }
                    }
                }
                let l = dual_qp(&a.a, &h);
                // what the regularization and the stopping rule leave
                let reg = 1e-12 * dot(&a.a, &a.a) / m as f64;
                let tol = 1e-9 * abs_max(&h) + 2.0 * reg * abs_max(&l);
                let mut x = vec![0.0; n];
                for (j, l) in l.iter().enumerate() {
                    assert!(*l >= 0.0);
                    axpy(-l, a.col(j), &mut x);
                }
                for (j, l) in l.iter().enumerate() {
                    let s = dot(a.col(j), &x) - h[j];
                    assert!(s < tol, "{m} {n}: violated by {s:e}");
                    assert!(*l == 0.0 || s.abs() < tol, "{m} {n}: slack {s:e} at {l}");
                }
            }
        }
        assert!(dual_qp(&[], &[]).is_empty());
    }
}

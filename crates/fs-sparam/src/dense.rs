//! Small dense complex matrices (row-major slices of [`C64`]) with a fixed order of operations.
//!
//! LU with partial pivoting, column by column: for column `j`, first `u_ij = a_ij - sum l_ik u_kj`
//! for `i < j`, then the same sum for `i >= j` (`k` ascending, fused), then the pivot = the first
//! row with the largest `|re| + |im|`, then `l_ij = a_ij * (1 / u_jj)`. Right-hand sides are solved
//! column by column.

use crate::C64;
use fs_lu::Scalar;

/// Below this estimate of `1 / (|M| |M^-1|)` a matrix counts as singular. Matrices that are
/// singular by nature reach a few 1e-16 in doubles; the margin leaves at least three digits.
pub const RCOND_MIN: f64 = 1e-13;

pub const ONE: C64 = C64::new(1.0, 0.0);
pub const ZERO: C64 = C64::new(0.0, 0.0);
pub const NAN: C64 = C64::new(f64::NAN, f64::NAN);

pub(crate) fn add(a: C64, b: C64) -> C64 {
    C64::new(a.re + b.re, a.im + b.im)
}
pub(crate) fn sub(a: C64, b: C64) -> C64 {
    Scalar::sub(a, b)
}
pub(crate) fn mul(a: C64, b: C64) -> C64 {
    Scalar::mul(a, b)
}
/// `a b + c`.
pub(crate) fn fma(a: C64, b: C64, c: C64) -> C64 {
    Scalar::fma(a, b, c)
}
pub(crate) fn neg(a: C64) -> C64 {
    C64::new(-a.re, -a.im)
}
pub(crate) fn conj(a: C64) -> C64 {
    C64::new(a.re, -a.im)
}
pub(crate) fn scale(a: C64, k: f64) -> C64 {
    C64::new(a.re * k, a.im * k)
}
pub(crate) fn div(a: C64, b: C64) -> C64 {
    Scalar::mul(a, Scalar::recip(b))
}
/// `|a|^2 = re re + im im`.
pub(crate) fn abs2(a: C64) -> f64 {
    a.re * a.re + a.im * a.im
}
/// `1 - |a|^2` to the last digits also where `|a|` is next to 1: the rounding errors of the two
/// squares are taken along (T. J. Dekker, "A Floating-Point Technique for Extending the Available
/// Precision", Numer. Math. 18, 1971).
pub(crate) fn one_less_abs2(a: C64) -> f64 {
    let (p, q) = (a.re * a.re, a.im * a.im);
    let (dp, dq) = (fs_libm::fma(a.re, a.re, -p), fs_libm::fma(a.im, a.im, -q));
    let (big, small) = if p > q { (p, q) } else { (q, p) };
    let v = ((1.0 - big) - small) - dp - dq;
    if v.is_nan() { 1.0 - abs2(a) } else { v }
}
pub(crate) fn abs(a: C64) -> f64 {
    fs_libm::hypot(a.re, a.im)
}
pub(crate) fn finite(a: C64) -> bool {
    a.re.is_finite() && a.im.is_finite()
}

/// The `n x n` identity.
pub fn identity(n: usize) -> Vec<C64> {
    let mut m = vec![ZERO; n * n];
    for i in 0..n {
        m[i * n + i] = ONE;
    }
    m
}

/// `y += a x`, entry by entry.
fn add_scaled(a: C64, x: &[C64], y: &mut [C64]) {
    for (x, y) in x.iter().zip(y) {
        *y = fma(a, *x, *y);
    }
}

/// `A B` for `n x n` matrices, sums with `k` ascending (a row of them at a time, on vectors).
pub fn matmul(n: usize, a: &[C64], b: &[C64]) -> Vec<C64> {
    let mut c = vec![ZERO; n * n];
    for i in 0..n {
        for k in 0..n {
            add_scaled(a[i * n + k], &b[k * n..][..n], &mut c[i * n..][..n]);
        }
    }
    c
}

/// The transpose.
pub fn transpose(n: usize, a: &[C64]) -> Vec<C64> {
    let mut t = vec![ZERO; n * n];
    for i in 0..n {
        for j in 0..n {
            t[j * n + i] = a[i * n + j];
        }
    }
    t
}

/// `T C T^H`.
pub fn congruence(n: usize, t: &[C64], c: &[C64]) -> Vec<C64> {
    let th: Vec<C64> = transpose(n, t).into_iter().map(conj).collect();
    matmul(n, &matmul(n, t, c), &th)
}

/// Largest column sum of `|re| + |im|`; NaN if an entry is NaN.
fn norm1(n: usize, a: &[C64]) -> f64 {
    let mut m = 0.0;
    for j in 0..n {
        let mut s = 0.0;
        for i in 0..n {
            s += a[i * n + j].mag();
        }
        if s > m || s.is_nan() {
            m = s;
        }
        if m.is_nan() {
            return m;
        }
    }
    m
}

/// The LU factors of one matrix, accepted only if it is safely regular ([`RCOND_MIN`]).
pub struct Lu {
    n: usize,
    lu: Vec<C64>,
    /// Row of the original matrix at each pivot position.
    perm: Vec<usize>,
    dinv: Vec<C64>,
    rcond: f64,
}

impl Lu {
    /// Factors `a` (row-major). `None` if a pivot is zero, an entry is not finite, or
    /// `1 / (|A|_1 |A^-1|_1) < RCOND_MIN`.
    pub fn new(n: usize, a: &[C64]) -> Option<Lu> {
        assert_eq!(a.len(), n * n);
        if !a.iter().all(|x| finite(*x)) {
            return None;
        }
        let mut lu = a.to_vec();
        let mut perm: Vec<usize> = (0..n).collect();
        let mut dinv = vec![ZERO; n];
        for j in 0..n {
            for i in 0..n {
                let mut s = lu[i * n + j];
                for k in 0..i.min(j) {
                    s = fma(neg(lu[i * n + k]), lu[k * n + j], s);
                }
                lu[i * n + j] = s;
            }
            let mut p = j;
            for i in j + 1..n {
                if lu[i * n + j].mag() > lu[p * n + j].mag() {
                    p = i;
                }
            }
            let piv = lu[p * n + j];
            if piv.mag() == 0.0 || !piv.mag().is_finite() {
                return None;
            }
            if p != j {
                for k in 0..n {
                    lu.swap(p * n + k, j * n + k);
                }
                perm.swap(p, j);
            }
            let d = piv.recip();
            dinv[j] = d;
            for i in j + 1..n {
                lu[i * n + j] = mul(lu[i * n + j], d);
            }
        }
        let mut f = Lu {
            n,
            lu,
            perm,
            dinv,
            rcond: 0.0,
        };
        let inv = f.solve(&identity(n));
        f.rcond = 1.0 / (norm1(n, a) * norm1(n, &inv));
        (f.rcond >= RCOND_MIN).then_some(f)
    }

    /// `1 / (|A|_1 |A^-1|_1)`.
    pub fn rcond(&self) -> f64 {
        self.rcond
    }

    /// `A^-1 B` for an `n x n` matrix `B`.
    pub fn solve(&self, b: &[C64]) -> Vec<C64> {
        let n = self.n;
        assert_eq!(b.len(), n * n);
        // all columns at once, a row at a time: on vectors, and each column in its own fixed order
        let mut x = Vec::with_capacity(n * n);
        for p in &self.perm {
            x.extend_from_slice(&b[p * n..][..n]);
        }
        for i in 0..n {
            let (done, rest) = x.split_at_mut(i * n);
            for (k, row) in done.chunks_exact(n).enumerate() {
                add_scaled(neg(self.lu[i * n + k]), row, &mut rest[..n]);
            }
        }
        for i in (0..n).rev() {
            let (rest, done) = x.split_at_mut((i + 1) * n);
            let own = &mut rest[i * n..];
            for (k, row) in done.chunks_exact(n).enumerate() {
                add_scaled(neg(self.lu[i * n + i + 1 + k]), row, own);
            }
            for x in own {
                *x = mul(*x, self.dinv[i]);
            }
        }
        x
    }
}

/// `A^-1 B`, `None` if `A` is singular in the sense of [`Lu::new`].
pub fn solve_left(n: usize, a: &[C64], b: &[C64]) -> Option<Vec<C64>> {
    Some(Lu::new(n, a)?.solve(b))
}

/// `B A^-1` (from the transposed system), `None` if `A` is singular.
pub fn solve_right(n: usize, b: &[C64], a: &[C64]) -> Option<Vec<C64>> {
    let x = Lu::new(n, &transpose(n, a))?.solve(&transpose(n, b));
    Some(transpose(n, &x))
}

/// The exact power of two `2^-e` with `e` the exponent of `x` (`x` finite, > 0), limited so that it
/// is a normal number.
pub(crate) fn pow2_inv(x: f64) -> f64 {
    let e = ((x.to_bits() >> 52) as i64 & 0x7ff) - 1023;
    f64::from_bits(((1023 - e.clamp(-1022, 1022)) as u64) << 52)
}

/// Scales every row of `[A | B]` by a power of two so that its largest entry in `A` is about 1.
/// `A^-1 B` stays the same; the condition estimate no longer depends on the units of the rows.
pub(crate) fn equilibrate_rows(n: usize, a: &mut [C64], b: &mut [C64]) {
    for i in 0..n {
        let mut m = 0.0;
        for x in &a[i * n..(i + 1) * n] {
            if x.mag() > m {
                m = x.mag();
            }
        }
        if m > 0.0 && m.is_finite() {
            let k = pow2_inv(m);
            for x in a[i * n..(i + 1) * n]
                .iter_mut()
                .chain(&mut b[i * n..(i + 1) * n])
            {
                *x = scale(*x, k);
            }
        }
    }
}

/// The largest singular value, by one-sided Jacobi rotations of the columns (M. R. Hestenes,
/// "Inversion of Matrices by Biorthogonalization and Related Results", J. SIAM 6, 1958; the complex
/// form turns the phase of column `q` first). Cyclic order, until all pairs are orthogonal to
/// 1e-15, at most 30 sweeps. NaN if an entry is not finite.
pub fn largest_singular_value(n: usize, a: &[C64]) -> f64 {
    let (u, k) = match jacobi(n, a, None) {
        Ok(x) => x,
        Err(v) => return v,
    };
    let mut m = 0.0;
    for c in u.chunks_exact(n) {
        let s: f64 = c.iter().map(|x| abs2(*x)).sum();
        if s > m {
            m = s;
        }
    }
    m.sqrt() / k
}

/// `A^H A` of a matrix times `k`, in tridiagonal form.
struct Reduced {
    k: f64,
    /// Diagonal, and the entries `(j - 1, j)` with their squares, `j` from 1 on.
    d: Vec<f64>,
    off: Vec<C64>,
    e2: Vec<f64>,
    /// The reflectors `1 - tau_j v v^H`: row `j` left of the diagonal has `v`; `tau_j = 0` is none.
    tau: Vec<f64>,
    re: Vec<f64>,
    im: Vec<f64>,
}

/// By reflectors (A. S. Householder, 1958; G. H. Golub, C. F. Van Loan, "Matrix Computations", 8.3). `Err`
/// as [`unit`].
fn reduce(n: usize, a: &[C64]) -> Result<Reduced, f64> {
    let k = unit(a)?;
    // the lower triangle of the Hermitian matrix, real and imaginary parts
    let (mut gr, mut gi) = (vec![0.0; n * n], vec![0.0; n * n]);
    let (mut xr, mut xi) = (vec![0.0; n], vec![0.0; n]);
    for row in a.chunks_exact(n) {
        for ((r, i), x) in xr.iter_mut().zip(&mut xi).zip(row) {
            (*r, *i) = (x.re * k, x.im * k);
        }
        for j in 0..n {
            let (br, bi) = (xr[j], xi[j]);
            let (gr, gi) = (&mut gr[j * n..][..=j], &mut gi[j * n..][..=j]);
            for (((gr, gi), r), i) in gr.iter_mut().zip(gi).zip(&xr).zip(&xi) {
                *gr += br * r + bi * i;
                *gi += br * i - bi * r;
            }
        }
    }
    // the rows from the last one up: row j left of the diagonal becomes (0, .., 0, x)
    let mut d = vec![0.0; n];
    let mut e2 = vec![0.0; n];
    let mut tau = vec![0.0; n];
    let mut off = vec![ZERO; n];
    let (mut pr, mut pi) = (vec![0.0; n], vec![0.0; n]);
    for j in (0..n).rev() {
        d[j] = gr[j * n + j];
        if j == 0 {
            break;
        }
        let (gr, last) = gr.split_at_mut(j * n);
        let (gi, lasti) = gi.split_at_mut(j * n);
        // v = the conjugate of the row
        let (vr, vi) = (&mut last[..j], &mut lasti[..j]);
        let mut s = 0.0;
        for (r, i) in vr.iter().zip(vi.iter_mut()) {
            *i = -*i;
            s += r * r + *i * *i;
        }
        e2[j] = s;
        let (hr, hi) = (vr[j - 1], vi[j - 1]);
        let head = hr * hr + hi * hi;
        off[j] = C64::new(hr, hi);
        if s - head <= 0.0 || j == 1 {
            continue;
        }
        // v + phase(v_last) |v| e_last, and 2 / |that|^2 = 1 / (s + |v| |v_last|)
        let (size, own) = (s.sqrt(), head.sqrt());
        if own > 0.0 {
            let k = 1.0 + size / own;
            (vr[j - 1], vi[j - 1]) = (hr * k, hi * k);
            off[j] = scale(off[j], -size / own);
        } else {
            vr[j - 1] = size;
            off[j] = C64::new(-size, 0.0);
        }
        let t = 1.0 / (s + size * own);
        tau[j] = t;
        // p = t G v
        let (pr, pi) = (&mut pr[..j], &mut pi[..j]);
        pr.fill(0.0);
        pi.fill(0.0);
        for i in 0..j {
            let (r, im) = (&gr[i * n..][..i], &gi[i * n..][..i]);
            let (wr, wi) = (vr[i], vi[i]);
            let (mut sr, mut si) = (0.0, 0.0);
            for q in 0..i {
                sr += r[q] * vr[q] - im[q] * vi[q];
                si += r[q] * vi[q] + im[q] * vr[q];
                pr[q] += r[q] * wr + im[q] * wi;
                pi[q] += r[q] * wi - im[q] * wr;
            }
            let own = gr[i * n + i];
            pr[i] += sr + own * wr;
            pi[i] += si + own * wi;
        }
        let mut half = 0.0;
        for q in 0..j {
            pr[q] *= t;
            pi[q] *= t;
            half += vr[q] * pr[q] + vi[q] * pi[q];
        }
        half *= 0.5 * t;
        for q in 0..j {
            pr[q] -= half * vr[q];
            pi[q] -= half * vi[q];
        }
        // G - v p^H - p v^H
        for i in 0..j {
            let (r, im) = (&mut gr[i * n..][..=i], &mut gi[i * n..][..=i]);
            let (ar, ai, br, bi) = (vr[i], vi[i], pr[i], pi[i]);
            for q in 0..=i {
                r[q] -= ar * pr[q] + ai * pi[q] + br * vr[q] + bi * vi[q];
                im[q] -= ai * pr[q] - ar * pi[q] + bi * vr[q] - br * vi[q];
            }
        }
    }
    Ok(Reduced {
        k,
        d,
        off,
        e2,
        tau,
        re: gr,
        im: gi,
    })
}

/// The largest singular value from `A^H A`: tridiagonal form, then bisection with the signs of the leading
/// minors (Sturm; Golub, Van Loan, 8.4). Squaring costs the small singular values their digits, the
/// largest one keeps them: within a few `n` units of the last place of [`largest_singular_value`], and
/// many times faster. NaN if an entry is not finite.
pub(crate) fn norm(n: usize, a: &[C64]) -> f64 {
    let Reduced { k, d, e2, .. } = match reduce(n, a) {
        Ok(r) => r,
        Err(v) => return v,
    };
    // the largest eigenvalue lies between the largest diagonal entry and the largest row sum
    let (mut lo, mut hi) = (0.0, 0.0);
    for j in 0..n {
        let next = if j + 1 < n { e2[j + 1].sqrt() } else { 0.0 };
        let sum = d[j] + e2[j].sqrt() + next;
        if d[j] > lo {
            lo = d[j];
        }
        if sum > hi {
            hi = sum;
        }
    }
    hi *= 1.0 + 4.0 * f64::EPSILON;
    // x is above all eigenvalues if every quotient of neighbouring minors of x - T is positive
    let above = |x: f64| {
        let mut q = 1.0;
        (0..n).all(|j| {
            q = x - d[j] - if j > 0 { e2[j] / q } else { 0.0 };
            q > 0.0
        })
    };
    while hi - lo > f64::EPSILON * hi {
        let mid = 0.5 * (lo + hi);
        if !(mid > lo && mid < hi) {
            break;
        }
        if above(mid) {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    lo.sqrt() / k
}

/// A singular value and its vectors: `u^H A v = s`.
pub(crate) struct Triple {
    pub s: f64,
    pub u: Vec<C64>,
    pub v: Vec<C64>,
}

/// The singular values above `level`, the largest first, with their vectors, from `A^H A`: for values of
/// the size of the largest one as good as [`svd`], and many times faster. The eigenvalues come from
/// implicit QR steps (Golub, Van Loan, 8.3). `None` if an entry is not finite.
pub(crate) fn largest(n: usize, a: &[C64], level: f64) -> Option<Vec<Triple>> {
    let r = match reduce(n, a) {
        Ok(r) => r,
        Err(v) => return (v == 0.0).then(Vec::new),
    };
    let mut d = r.d;
    // one vector after the other
    let mut z = vec![0.0; n * n];
    for i in 0..n {
        z[i * n + i] = 1.0;
    }
    let mut e: Vec<f64> = r.e2.iter().skip(1).map(|x| x.sqrt()).collect();
    if !diagonalize(&mut d, &mut e, &mut z) {
        // not seen; the rotations always end
        let all = svd(n, a)?;
        let hit = (0..n).filter(|q| all.s[*q] > level);
        return Some(
            hit.map(|q| Triple {
                s: all.s[q],
                u: all.u[q * n..][..n].to_vec(),
                v: all.v[q * n..][..n].to_vec(),
            })
            .collect(),
        );
    }
    // the phases that make the entries beside the diagonal positive
    let mut phase = vec![ONE; n];
    for j in 1..n {
        let size = abs(r.off[j]);
        let turn = if size > 0.0 {
            scale(conj(r.off[j]), 1.0 / size)
        } else {
            ONE
        };
        phase[j] = mul(phase[j - 1], turn);
    }
    let least = level * r.k * (level * r.k) * (1.0 - 1e-12);
    let mut hits: Vec<usize> = (0..n).filter(|q| d[*q] > least).collect();
    hits.sort_by(|p, q| d[*q].total_cmp(&d[*p]));
    let found = hits.into_iter().map(|q| {
        let mut v: Vec<C64> = (z[q * n..][..n].iter().zip(&phase))
            .map(|(z, p)| scale(*p, *z))
            .collect();
        for j in 1..n {
            if r.tau[j] == 0.0 {
                continue;
            }
            let row = || r.re[j * n..][..j].iter().zip(&r.im[j * n..][..j]);
            let (mut re, mut im) = (0.0, 0.0);
            for ((x, y), v) in row().zip(&v) {
                re += x * v.re + y * v.im;
                im += x * v.im - y * v.re;
            }
            (re, im) = (r.tau[j] * re, r.tau[j] * im);
            for ((x, y), v) in row().zip(&mut v) {
                *v = C64::new(v.re - (x * re - y * im), v.im - (x * im + y * re));
            }
        }
        let mut u = Vec::with_capacity(n);
        let mut s = 0.0;
        for row in a.chunks_exact(n) {
            let (mut re, mut im) = (0.0, 0.0);
            for (a, v) in row.iter().zip(&v) {
                re += a.re * v.re - a.im * v.im;
                im += a.re * v.im + a.im * v.re;
            }
            s += re * re + im * im;
            u.push(C64::new(re, im));
        }
        let s = s.sqrt();
        for x in &mut u {
            *x = scale(*x, 1.0 / s);
        }
        Triple { s, u, v }
    });
    Some(found.filter(|t| t.s > level).collect())
}

/// Turns the symmetric tridiagonal matrix with the diagonal `d` and `e` beside it into its eigenvalues
/// `d`; the vectors `z`, one after the other, get the same rotations. `false` after too many steps.
fn diagonalize(d: &mut [f64], e: &mut [f64], z: &mut [f64]) -> bool {
    let n = d.len();
    let mut top = 0.0;
    for x in d.iter().chain(&*e) {
        if x.abs() > top {
            top = x.abs();
        }
    }
    let tol = 0.5 * f64::EPSILON * top;
    let mut hi = n - 1;
    let mut steps = 0;
    while hi > 0 {
        if e[hi - 1].abs() <= tol {
            hi -= 1;
            continue;
        }
        let mut lo = hi - 1;
        while lo > 0 && e[lo - 1].abs() > tol {
            lo -= 1;
        }
        steps += 1;
        if steps > 60 * n {
            return false;
        }
        // the eigenvalue of the last two rows that is closer to the last one
        let (half, last) = (0.5 * (d[hi - 1] - d[hi]), e[hi - 1]);
        let root = (half * half + last * last).sqrt();
        let shift = d[hi] - last * last / (half + if half < 0.0 { -root } else { root });
        let (mut x, mut y) = (d[lo] - shift, e[lo]);
        for k in lo..hi {
            let r = (x * x + y * y).sqrt();
            let (c, s) = if r > 0.0 { (x / r, y / r) } else { (1.0, 0.0) };
            if k > lo {
                e[k - 1] = r;
            }
            let (a, b, g) = (d[k], e[k], d[k + 1]);
            d[k] = c * c * a + 2.0 * c * s * b + s * s * g;
            d[k + 1] = s * s * a - 2.0 * c * s * b + c * c * g;
            e[k] = c * s * (g - a) + (c * c - s * s) * b;
            if k + 1 < hi {
                x = e[k];
                y = s * e[k + 1];
                e[k + 1] *= c;
            }
            let (p, q) = z[k * n..(k + 2) * n].split_at_mut(n);
            for (p, q) in p.iter_mut().zip(q) {
                (*p, *q) = (c * *p + s * *q, c * *q - s * *p);
            }
        }
    }
    true
}

/// The power of two that brings the largest entry near 1. `Err` with the largest singular value
/// if it is 0, NaN or infinite.
fn unit(a: &[C64]) -> Result<f64, f64> {
    let mut top = 0.0;
    for x in a {
        if !finite(*x) {
            return Err(f64::NAN);
        }
        if x.mag() > top {
            top = x.mag();
        }
    }
    if top == 0.0 {
        return Err(0.0);
    }
    if !f64::is_finite(top) {
        return Err(f64::INFINITY);
    }
    Ok(pow2_inv(top))
}

/// All singular values with their vectors, `A = sum s_q u_q v_q^H`.
pub struct Svd {
    /// In the order of the columns after the rotations (not sorted).
    pub s: Vec<f64>,
    /// `u[q * n + i]` = entry `i` of `u_q`; 0 for a singular value 0.
    pub u: Vec<C64>,
    /// `v[q * n + i]` = entry `i` of `v_q`.
    pub v: Vec<C64>,
}

/// The rotations of [`largest_singular_value`] with both sets of vectors. `None` if an entry is
/// not finite.
pub fn svd(n: usize, a: &[C64]) -> Option<Svd> {
    let mut v = identity(n);
    let (mut u, k) = match jacobi(n, a, Some(&mut v)) {
        Ok(x) => x,
        Err(0.0) => (vec![ZERO; n * n], 1.0),
        Err(_) => return None,
    };
    let mut s = vec![0.0; n];
    for (c, s) in u.chunks_exact_mut(n).zip(&mut s) {
        let t: f64 = c.iter().map(|x| abs2(*x)).sum();
        let t = t.sqrt();
        *s = t / k;
        if t > 0.0 {
            for x in c {
                *x = scale(*x, 1.0 / t);
            }
        }
    }
    Some(Svd { s, u, v })
}

/// The columns `p < q` of a matrix stored column by column.
fn columns(u: &mut [C64], n: usize, p: usize, q: usize) -> (&mut [C64], &mut [C64]) {
    let (left, right) = u.split_at_mut(q * n);
    (&mut left[p * n..(p + 1) * n], &mut right[..n])
}

/// Products of columns below this are 0 (far above the smallest number whose square is not 0).
const TINY: f64 = 1e-140;

/// Rotates the columns of `a` (stored one after the other, scaled by the returned power of two)
/// until they are orthogonal; `v` gets the same rotations. `Err` with the largest singular value
/// if it is 0, NaN or infinite.
fn jacobi(n: usize, a: &[C64], mut v: Option<&mut [C64]>) -> Result<(Vec<C64>, f64), f64> {
    assert_eq!(a.len(), n * n);
    // columns stored one after the other, scaled by a power of two
    let k = unit(a)?;
    let mut u: Vec<C64> = transpose(n, a).into_iter().map(|x| scale(x, k)).collect();
    for _ in 0..30 {
        let mut rotated = false;
        for p in 0..n {
            for q in p + 1..n {
                let (mut al, mut be, mut g) = (0.0, 0.0, ZERO);
                let (a, b) = columns(&mut u, n, p, q);
                for (x, y) in a.iter().zip(&*b) {
                    al += abs2(*x);
                    be += abs2(*y);
                    g = fma(conj(*x), *y, g);
                }
                let ga = abs(g);
                // the largest entry is about 1: a column this small is 0, and `1/ga` must stay finite
                if ga <= 1e-15 * (al * be).sqrt() || ga < TINY {
                    continue;
                }
                rotated = true;
                let z = (be - al) / (2.0 * ga);
                let t = 1.0 / (z.abs() + (1.0 + z * z).sqrt());
                let t = if z < 0.0 { -t } else { t };
                let c = 1.0 / (1.0 + t * t).sqrt();
                let s = c * t;
                let ph = scale(conj(g), 1.0 / ga);
                let turn = |u: &mut [C64]| {
                    let (a, b) = columns(u, n, p, q);
                    for (a, b) in a.iter_mut().zip(b) {
                        let (x, y) = (*a, mul(*b, ph));
                        *a = sub(scale(x, c), scale(y, s));
                        *b = add(scale(x, s), scale(y, c));
                    }
                };
                turn(&mut u);
                if let Some(v) = v.as_deref_mut() {
                    turn(v);
                }
            }
        }
        if !rotated {
            break;
        }
    }
    Ok((u, k))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::linalg::tests::Rnd;

    #[test]
    fn largest_values_with_vectors() {
        let mut rnd = Rnd(11);
        for n in [1, 2, 3, 5, 8, 17, 32] {
            for kind in 0..4 {
                let mut a: Vec<C64> = (0..n * n)
                    .map(|_| C64::new(rnd.u(), if kind == 1 { 0.0 } else { rnd.u() }))
                    .collect();
                if kind == 2 {
                    // the last column is the first one
                    (0..n).for_each(|i| a[i * n + n - 1] = a[i * n]);
                }
                if kind == 3 {
                    // all values the same but one, in the directions of another matrix
                    let q = svd(n, &a).unwrap();
                    let s = |k: usize| if k == 0 { 1.0 } else { 3.0 };
                    for i in 0..n {
                        for j in 0..n {
                            let mut x = ZERO;
                            for k in 0..n {
                                let y = mul(q.u[k * n + i], conj(q.v[k * n + j]));
                                x = C64::new(x.re + s(k) * y.re, x.im + s(k) * y.im);
                            }
                            a[i * n + j] = x;
                        }
                    }
                }
                let all = svd(n, &a).unwrap();
                let mut s = all.s.clone();
                s.sort_by(|a, b| b.total_cmp(a));
                let level = 0.4 * s[0];
                let hits = largest(n, &a, level).unwrap();
                assert_eq!(hits.len(), s.iter().filter(|s| **s > level).count());
                for (q, (t, s)) in hits.iter().zip(&s).enumerate() {
                    assert!(
                        (t.s - s).abs() < 1e-13 * n as f64 * s,
                        "{n} {kind}: {} {s}",
                        t.s
                    );
                    // A v = s u, A^H u = s v, and the vectors are at right angles
                    for i in 0..n {
                        let (mut x, mut y) = (ZERO, ZERO);
                        for j in 0..n {
                            let (a, b) =
                                (mul(a[i * n + j], t.v[j]), mul(conj(a[j * n + i]), t.u[j]));
                            x = C64::new(x.re + a.re, x.im + a.im);
                            y = C64::new(y.re + b.re, y.im + b.im);
                        }
                        let off = abs(sub(x, scale(t.u[i], t.s))) + abs(sub(y, scale(t.v[i], t.s)));
                        assert!(off < 1e-13 * n as f64 * s, "{n} {kind}: {off:e}");
                    }
                    for (r, o) in hits[..=q].iter().enumerate() {
                        let mut x = ZERO;
                        for (a, b) in o.v.iter().zip(&t.v) {
                            let y = mul(conj(*a), *b);
                            x = C64::new(x.re + y.re, x.im + y.im);
                        }
                        let want = C64::new(if r == q { 1.0 } else { 0.0 }, 0.0);
                        assert!(abs(sub(x, want)) < 1e-13 * n as f64, "{n} {kind}");
                    }
                }
            }
        }
        assert!(largest(3, &[ZERO; 9], 0.0).unwrap().is_empty());
        assert!(largest(2, &[C64::new(f64::NAN, 0.0); 4], 0.0).is_none());
    }

    #[test]
    fn singular_values_of_dependent_columns() {
        // columns 1 and 3 are sums of the others: they shrink until their products underflow
        for i in 1..=40 {
            for j in 1..=40 {
                let a = C64::new(f64::from(i) / 64.0, f64::from(j) / 64.0);
                let b = C64::new(f64::from(j) / 128.0, f64::from(i) / 128.0);
                let mut m = vec![ZERO; 16];
                (m[4], m[5], m[7]) = (ONE, a, b);
                (m[13], m[14], m[15]) = (b, ONE, a);
                // A A^H = [[p, q], [q, p]] in the two rows that are not 0
                let p = 1.0 + abs2(a) + abs2(b);
                let q = add(mul(a, conj(b)), mul(b, conj(a)));
                let want = (p + abs(q)).sqrt();
                let got = largest_singular_value(4, &m);
                assert!((got - want).abs() < 1e-14 * want, "{i} {j}: {got} {want}");
                let got = norm(4, &m);
                assert!((got - want).abs() < 1e-14 * want, "{i} {j}: {got} {want}");
                let d = svd(4, &m).unwrap();
                assert!(d.s.iter().all(|x| x.is_finite()), "{i} {j}: {:?}", d.s);
                assert!(d.u.iter().chain(&d.v).all(|x| finite(*x)), "{i} {j}");
            }
        }
    }
}

//! Eigenvalues and eigenvectors of a small complex matrix: Householder reduction to Hessenberg
//! form, single-shift QR with Givens rotations to the Schur form, back substitution
//! (G. Golub, C. Van Loan, "Matrix Computations", ch. 7).

use crate::C64;
use crate::dense::{ZERO, abs, abs2, add, conj, div, finite, identity, mul, scale, sub};

const ONE: C64 = C64 { re: 1.0, im: 0.0 };
/// Iterations per eigenvalue before giving up.
const MAX_ITER: usize = 40;
/// Distance of two eigenvalues, relative to the largest entry of the Schur form, below which they
/// count as equal in the back substitution: the coupling of truly equal ones is rounding noise and
/// must not be divided by rounding noise.
const EQUAL: f64 = 1e-10;

/// Principal square root (`re >= 0`).
pub(super) fn sqrt(z: C64) -> C64 {
    let m = abs(z);
    if m == 0.0 {
        return ZERO;
    }
    let big = (0.5 * (m + z.re.abs())).sqrt();
    let small = 0.5 * z.im.abs() / big;
    let (re, im) = if z.re >= 0.0 {
        (big, small)
    } else {
        (small, big)
    };
    C64::new(re, if z.im < 0.0 { -im } else { im })
}

/// Eigenvalues and the matrix whose columns are the eigenvectors (length 1), row-major.
pub(super) struct Eigen {
    pub values: Vec<C64>,
    pub vectors: Vec<C64>,
}

/// `None` if an entry is not finite or the iteration does not end.
pub(super) fn eigen(n: usize, a: &[C64]) -> Option<Eigen> {
    if !a.iter().all(|v| finite(*v)) {
        return None;
    }
    let mut h = a.to_vec();
    let mut q = identity(n);
    for k in 0..n.saturating_sub(2) {
        // reflector for column k, rows k+1..
        let mut v: Vec<C64> = (k + 1..n).map(|i| h[i * n + k]).collect();
        let tail: f64 = v[1..].iter().map(|x| abs2(*x)).sum();
        if tail == 0.0 {
            continue;
        }
        let a0 = abs(v[0]);
        let norm = (a0 * a0 + tail).sqrt();
        let phase = if a0 == 0.0 {
            ONE
        } else {
            scale(v[0], 1.0 / a0)
        };
        v[0] = add(v[0], scale(phase, norm));
        let vv: f64 = v.iter().map(|x| abs2(*x)).sum();
        let left = |m: &mut [C64]| {
            for j in 0..n {
                let mut s = ZERO;
                for (r, v) in v.iter().enumerate() {
                    s = add(s, mul(conj(*v), m[(k + 1 + r) * n + j]));
                }
                let s = scale(s, 2.0 / vv);
                for (r, v) in v.iter().enumerate() {
                    let x = &mut m[(k + 1 + r) * n + j];
                    *x = sub(*x, mul(*v, s));
                }
            }
        };
        let right = |m: &mut [C64]| {
            for i in 0..n {
                let mut s = ZERO;
                for (r, v) in v.iter().enumerate() {
                    s = add(s, mul(m[i * n + k + 1 + r], *v));
                }
                let s = scale(s, 2.0 / vv);
                for (r, v) in v.iter().enumerate() {
                    let x = &mut m[i * n + k + 1 + r];
                    *x = sub(*x, mul(s, conj(*v)));
                }
            }
        };
        left(&mut h);
        right(&mut h);
        right(&mut q);
        for i in k + 2..n {
            h[i * n + k] = ZERO;
        }
    }
    let mut hi = n.saturating_sub(1);
    let mut iter = 0;
    while hi > 0 {
        let mut lo = hi;
        while lo > 0 {
            let s = abs(h[lo * n + lo]) + abs(h[(lo - 1) * n + lo - 1]);
            let e = abs(h[lo * n + lo - 1]);
            if s + e == s {
                h[lo * n + lo - 1] = ZERO;
                break;
            }
            lo -= 1;
        }
        if lo == hi {
            hi -= 1;
            iter = 0;
            continue;
        }
        iter += 1;
        if iter > MAX_ITER {
            return None;
        }
        let (a, b, c, d) = (
            h[(hi - 1) * n + hi - 1],
            h[(hi - 1) * n + hi],
            h[hi * n + hi - 1],
            h[hi * n + hi],
        );
        let shift = if iter == 10 || iter == 20 {
            C64::new(d.re + abs(c), d.im)
        } else {
            // the eigenvalue of the last 2 x 2 block closer to its last entry
            let p = scale(sub(a, d), 0.5);
            let bc = mul(b, c);
            let r = sqrt(add(mul(p, p), bc));
            let (x, y) = (add(p, r), sub(p, r));
            let x = if abs2(x) >= abs2(y) { x } else { y };
            if x == ZERO { d } else { sub(d, div(bc, x)) }
        };
        for i in lo..=hi {
            h[i * n + i] = sub(h[i * n + i], shift);
        }
        let mut turns = Vec::with_capacity(hi - lo);
        for k in lo..hi {
            let (x, y) = (h[k * n + k], h[(k + 1) * n + k]);
            let r = (abs2(x) + abs2(y)).sqrt();
            let (c, s) = if r == 0.0 {
                (ONE, ZERO)
            } else {
                (scale(x, 1.0 / r), scale(y, 1.0 / r))
            };
            for j in k..n {
                let (u, v) = (h[k * n + j], h[(k + 1) * n + j]);
                h[k * n + j] = add(mul(conj(c), u), mul(conj(s), v));
                h[(k + 1) * n + j] = sub(mul(c, v), mul(s, u));
            }
            h[(k + 1) * n + k] = ZERO;
            turns.push((c, s));
        }
        for (k, (c, s)) in (lo..hi).zip(turns) {
            let turn = |m: &mut [C64], rows: usize| {
                for i in 0..rows {
                    let (u, v) = (m[i * n + k], m[i * n + k + 1]);
                    m[i * n + k] = add(mul(u, c), mul(v, s));
                    m[i * n + k + 1] = sub(mul(v, conj(c)), mul(u, conj(s)));
                }
            };
            turn(&mut h, k + 2);
            turn(&mut q, n);
        }
        for i in lo..=hi {
            h[i * n + i] = add(h[i * n + i], shift);
        }
    }
    let mut size = 0.0;
    for v in &h {
        let v = abs(*v);
        if v > size {
            size = v;
        }
    }
    let near = EQUAL * size;
    let mut vectors = vec![ZERO; n * n];
    for k in 0..n {
        let t = h[k * n + k];
        let mut x = vec![ZERO; k + 1];
        x[k] = ONE;
        for i in (0..k).rev() {
            let mut s = ZERO;
            for (j, x) in x.iter().enumerate().skip(i + 1) {
                s = add(s, mul(h[i * n + j], *x));
            }
            if s == ZERO {
                continue;
            }
            let mut d = sub(t, h[i * n + i]);
            if abs(d) < near {
                d = C64::new(near, 0.0);
            }
            x[i] = div(s, d);
        }
        let mut v = vec![ZERO; n];
        for (i, v) in v.iter_mut().enumerate() {
            for (j, x) in x.iter().enumerate() {
                *v = add(*v, mul(q[i * n + j], *x));
            }
        }
        let norm = v.iter().map(|x| abs2(*x)).sum::<f64>().sqrt();
        for (i, v) in v.iter().enumerate() {
            vectors[i * n + k] = scale(*v, 1.0 / norm);
        }
    }
    Some(Eigen {
        values: (0..n).map(|k| h[k * n + k]).collect(),
        vectors,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dense::matmul;
    use crate::linalg::tests::Rnd;

    /// `A V = V D` for random, equal and nearly equal eigenvalues.
    #[test]
    fn vectors_belong_to_the_values() {
        let mut r = Rnd(7);
        for n in 1..9 {
            for kind in 0..3 {
                let mut a: Vec<C64> = (0..n * n)
                    .map(|_| C64::new(r.u() - 0.5, r.u() - 0.5))
                    .collect();
                if kind > 0 {
                    // a multiple of the identity, exact or with a tiny disturbance
                    let k = if kind == 1 { 0.0 } else { 1e-15 };
                    for i in 0..n {
                        for j in 0..n {
                            let d = if i == j { 1.0 } else { 0.0 };
                            let v = &mut a[i * n + j];
                            *v = C64::new(3.0 * d + k * v.re, -2.0 * d + k * v.im);
                        }
                    }
                }
                let e = eigen(n, &a).unwrap();
                let av = matmul(n, &a, &e.vectors);
                for i in 0..n {
                    for j in 0..n {
                        let want = mul(e.vectors[i * n + j], e.values[j]);
                        assert!(abs(sub(av[i * n + j], want)) < 1e-13 * (n as f64 + 3.0));
                    }
                }
                assert!(crate::dense::Lu::new(n, &e.vectors).is_some());
            }
        }
    }

    #[test]
    fn square_root() {
        for z in [
            (4.0, 0.0),
            (-4.0, 0.0),
            (0.0, 2.0),
            (-3.0, -4.0),
            (1e-9, -5.0),
        ] {
            let z = C64::new(z.0, z.1);
            let r = sqrt(z);
            assert!(r.re >= 0.0 && abs(sub(mul(r, r), z)) <= 1e-15 * abs(z));
        }
    }
}

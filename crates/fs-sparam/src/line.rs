//! The exact two-end network of a uniform line of N coupled conductors, from its series impedance
//! `z` and shunt admittance `y` per metre at one frequency.
//!
//! The line is symmetric, so its S matrix (every port with the same real reference `r`) is
//! `[[A, B], [B, A]]` and splits into the even part `Se = A + B` (both ends driven alike) and the
//! odd part `So = A - B`. Carried are the two *small* matrices
//!
//! ```text
//! rho_e = 1 - Se   (about 2 r y l/2 for a short line)
//! rho_o = 1 + So   (about 2 z l/2 / r)
//! ```
//!
//! so a tiny series resistance or shunt conductance keeps its own relative accuracy next to the
//! ones of `B` (`1 - 1e-12` could not hold it).
//!
//! **Start:** a half piece of length `h = l / 2^(k+1)` with `|z y| h^2 <= 2^-8`: with
//! `T(x) = tanh(sqrt x) / sqrt x = 1 - x/3 + 2x^2/15 - 17x^3/315 + 62x^4/2835 - 1382x^5/155925`
//! (Maclaurin series of tanh, next term below 2e-17) the half line shorted at its end has the
//! impedance `Zo = h T(z y h^2) z`, left open the admittance `Ye = h y T(z y h^2)`;
//! `rho_o = 2 (1 + Zo/r)^-1 Zo/r`, `rho_e = 2 (1 + r Ye)^-1 r Ye`.
//!
//! **Doubling:** two equal pieces in a row, driven alike, have an open at the joint, driven
//! oppositely a short. Eliminating the waves at the joint gives, with `A = (rho_o - rho_e) / 2`,
//!
//! ```text
//! rho_e' = rho_e (1 - A)^-1 (2 - rho_o),    rho_o' = rho_o (1 + A)^-1 (2 - rho_e)
//! ```
//!
//! Both are products, so the relative error of `rho_e` and `rho_o` only adds up. No eigenvectors
//! are needed: equal modes are no special case. Only + - x /, square root free.

use crate::C64;
use crate::dense::{Lu, ZERO, add, finite, identity, matmul, neg, scale, sub};

/// Bound of `|z y| h^2` (1-norm with `|re| + |im|`) of the first piece.
const START: f64 = 1.0 / 256.0;
/// Most doublings: `2^MAX_DOUBLINGS` pieces (a line that needs more is refused).
const MAX_DOUBLINGS: u32 = 120;
/// Maclaurin coefficients of `tanh(sqrt x) / sqrt x`, highest power first.
const TANH: [f64; 6] = [
    -1382.0 / 155925.0,
    62.0 / 2835.0,
    -17.0 / 315.0,
    2.0 / 15.0,
    -1.0 / 3.0,
    1.0,
];

/// `rho_e = 1 - Se` and `rho_o = 1 + So` of a uniform line (module docs), `n x n` row-major.
#[derive(Clone, Debug, PartialEq)]
pub struct EvenOdd {
    pub n: usize,
    pub rho_e: Vec<C64>,
    pub rho_o: Vec<C64>,
}

fn norm1(n: usize, a: &[C64]) -> f64 {
    let mut m = 0.0;
    for j in 0..n {
        let mut s = 0.0;
        for i in 0..n {
            s += a[i * n + j].re.abs() + a[i * n + j].im.abs();
        }
        if s > m {
            m = s;
        }
    }
    m
}

/// `2 (1 + x)^-1 x`.
fn cayley(n: usize, x: &[C64]) -> Option<Vec<C64>> {
    let one: Vec<C64> = identity(n)
        .iter()
        .zip(x)
        .map(|(i, x)| add(*i, *x))
        .collect();
    let v = Lu::new(n, &one)?.solve(x);
    Some(v.into_iter().map(|v| scale(v, 2.0)).collect())
}

/// `b (1 + s a)^-1 (2 - c)`.
fn double(n: usize, b: &[C64], s: f64, a: &[C64], c: &[C64]) -> Option<Vec<C64>> {
    let id = identity(n);
    let m: Vec<C64> = id
        .iter()
        .zip(a)
        .map(|(i, a)| add(*i, scale(*a, s)))
        .collect();
    let r: Vec<C64> = id
        .iter()
        .zip(c)
        .map(|(i, c)| sub(scale(*i, 2.0), *c))
        .collect();
    Some(matmul(n, b, &Lu::new(n, &m)?.solve(&r)))
}

/// The line of `n` conductors with `z` (ohm/m) and `y` (S/m), length `l` (m), reference `r` (ohm)
/// at every port. `None`: a value is not finite, `l` or `r` is not positive, or the line is longer
/// than [`MAX_DOUBLINGS`] can hold.
pub fn uniform_line(n: usize, z: &[C64], y: &[C64], l: f64, r: f64) -> Option<EvenOdd> {
    assert!(z.len() == n * n && y.len() == n * n);
    let positive = |v: f64| v.is_finite() && v > 0.0;
    if !(positive(l) && positive(r) && z.iter().chain(y).all(|v| finite(*v))) {
        return None;
    }
    let zy = matmul(n, z, y);
    let mut h = 0.5 * l;
    let mut size = norm1(n, &zy) * h * h;
    if !size.is_finite() {
        return None;
    }
    let mut k = 0;
    while size > START {
        size *= 0.25;
        h *= 0.5;
        k += 1;
        if k > MAX_DOUBLINGS {
            return None;
        }
    }
    let h2 = h * h;
    let x: Vec<C64> = zy.into_iter().map(|v| scale(v, h2)).collect();
    let mut t = vec![ZERO; n * n];
    for c in TANH {
        t = matmul(n, &x, &t);
        for i in 0..n {
            t[i * n + i].re += c;
        }
    }
    let (kz, ky) = (h / r, h * r);
    let zo: Vec<C64> = matmul(n, &t, z).into_iter().map(|v| scale(v, kz)).collect();
    let ye: Vec<C64> = matmul(n, y, &t).into_iter().map(|v| scale(v, ky)).collect();
    let (mut e, mut o) = (cayley(n, &ye)?, cayley(n, &zo)?);
    for _ in 0..k {
        let a: Vec<C64> = o
            .iter()
            .zip(&e)
            .map(|(o, e)| scale(sub(*o, *e), 0.5))
            .collect();
        let e2 = double(n, &e, -1.0, &a, &o)?;
        o = double(n, &o, 1.0, &a, &e)?;
        e = e2;
    }
    Some(EvenOdd {
        n,
        rho_e: e,
        rho_o: o,
    })
}

impl EvenOdd {
    /// The S matrix, `2n x 2n` row-major: ports `0..n` are the first end, `n..2n` the second.
    pub fn s(&self) -> Vec<C64> {
        let n = self.n;
        let id = identity(n);
        let mut s = vec![ZERO; 4 * n * n];
        for i in 0..n {
            for j in 0..n {
                let (e, o) = (self.rho_e[i * n + j], self.rho_o[i * n + j]);
                let a = scale(sub(o, e), 0.5);
                let b = add(id[i * n + j], neg(scale(add(o, e), 0.5)));
                s[i * 2 * n + j] = a;
                s[(n + i) * 2 * n + n + j] = a;
                s[i * 2 * n + n + j] = b;
                s[(n + i) * 2 * n + j] = b;
            }
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dense::abs;

    fn c(re: f64, im: f64) -> C64 {
        C64::new(re, im)
    }
    fn close(a: &[C64], b: &[C64], tol: f64) {
        for (i, (x, y)) in a.iter().zip(b).enumerate() {
            assert!(abs(sub(*x, *y)) <= tol, "entry {i}: {x:?} {y:?}");
        }
    }

    /// Lossless line: S11 = 0 and S21 = e^(-j w l / v) with r = Z0, 1600 rad long.
    #[test]
    fn lossless_line_is_a_delay() {
        let (l, cc) = (0.25e-6, 100e-12); // 50 ohm, 5 ns/m
        for (w, len) in [(1e3, 0.3), (6e9, 0.3), (6e10, 5.0)] {
            let q = uniform_line(1, &[c(0.0, w * l)], &[c(0.0, w * cc)], len, 50.0).unwrap();
            let th = w * len * 5e-9;
            let s = q.s();
            let want = c(fs_libm::cos(th), -fs_libm::sin(th));
            close(
                &s,
                &[c(0.0, 0.0), want, want, c(0.0, 0.0)],
                1e-15 + 1e-14 * th,
            );
        }
    }

    /// Two conductors with equal modes, closed form from the common propagation constant:
    /// z = zs M, y = ys M^-1, so tanh and cosh are scalars.
    #[test]
    fn equal_modes_match_the_closed_form() {
        let (zs, ys) = (c(3.0, 900.0), c(1e-4, 0.3));
        let m = [2.0, 0.5, 0.5, 1.0];
        let det = m[0] * m[3] - m[1] * m[2];
        let mi = [m[3] / det, -m[1] / det, -m[2] / det, m[0] / det];
        let z: Vec<C64> = m.iter().map(|k| scale(zs, *k)).collect();
        let y: Vec<C64> = mi.iter().map(|k| scale(ys, *k)).collect();
        // the reference 40 ohm splits M into its eigenvalues: check through the ABCD identity
        // cosh = (1 + X)/(1 - X), X = tanh^2(g l/2) = Zo Ye, a multiple of the identity
        let q = uniform_line(2, &z, &y, 0.2, 40.0).unwrap();
        let lu = |rho: &[C64], s: f64| {
            // immittance = (2 - rho)^-1 rho (times r or 1/r)
            let d: Vec<C64> = identity(2)
                .iter()
                .zip(rho)
                .map(|(i, r)| sub(scale(*i, 2.0), *r))
                .collect();
            Lu::new(2, &d)
                .unwrap()
                .solve(rho)
                .into_iter()
                .map(|v| scale(v, s))
                .collect::<Vec<_>>()
        };
        let x = matmul(2, &lu(&q.rho_o, 40.0), &lu(&q.rho_e, 1.0 / 40.0));
        // scalar line with the same zs, ys
        let q1 = uniform_line(1, &[zs], &[ys], 0.2, 40.0).unwrap();
        let t = |r: C64| crate::dense::div(r, sub(c(2.0, 0.0), r));
        let x1 = crate::dense::mul(t(q1.rho_o[0]), t(q1.rho_e[0]));
        let k = 1e-13 * (1.0 + abs(x1));
        close(&x, &[x1, ZERO, ZERO, x1], k);
    }

    /// A line of length l is two of l/2 (S cascaded), and the tiny R l keeps its digits.
    #[test]
    fn small_resistance_survives_the_doubling() {
        let w = 2.0 * std::f64::consts::PI;
        let (z, y) = ([c(3e-3, w * 0.3e-6)], [c(0.0, w * 120e-12)]);
        let q = uniform_line(1, &z, &y, 70.0, 50.0).unwrap();
        // z l /(r + ..): series impedance from rho_o = 2 x / (1 + x), x = Zo/r
        let x = crate::dense::div(q.rho_o[0], sub(c(2.0, 0.0), q.rho_o[0]));
        let zl = scale(x, 100.0);
        assert!((zl.re / (3e-3 * 70.0) - 1.0).abs() < 1e-10, "{zl:?}");
        // the same for the shunt side: Ye = y l/2 = x / r
        let g = crate::dense::div(q.rho_e[0], sub(c(2.0, 0.0), q.rho_e[0]));
        assert!(
            (2.0 * g.im / 50.0 / (w * 120e-12 * 70.0) - 1.0).abs() < 1e-10,
            "{g:?}"
        );
        // DC without G: rho_e is exactly zero
        let q = uniform_line(1, &[c(5.0, 0.0)], &[ZERO], 0.5, 50.0).unwrap();
        assert_eq!(q.rho_e[0], ZERO);
        assert_eq!(q.rho_o[0].im, 0.0);
        let x = q.rho_o[0].re / (2.0 - q.rho_o[0].re) * 100.0;
        assert!((x - 2.5).abs() < 1e-14, "{x}");
    }

    #[test]
    fn refuses_what_is_no_line() {
        let z = [c(1.0, 1.0)];
        assert!(uniform_line(1, &z, &z, 0.0, 50.0).is_none());
        assert!(uniform_line(1, &z, &z, 1.0, f64::NAN).is_none());
        assert!(uniform_line(1, &[c(f64::INFINITY, 0.0)], &z, 1.0, 50.0).is_none());
        assert!(uniform_line(1, &[c(1e200, 0.0)], &[c(1e200, 0.0)], 1.0, 50.0).is_none());
    }
}

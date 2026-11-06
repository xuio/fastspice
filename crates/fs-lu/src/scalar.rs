//! The scalar arithmetic of the factorizations: real (`f64`) and complex ([`C64`],
//! the small-signal analyses). The ordering engine (`order.rs`) and the complex
//! executor (`cplx.rs`) are generic over [`Scalar`]; the real instantiation is the FSSPEC-1
//! arithmetic unchanged (every operation below is the one the real code wrote before).
//!
//! Complex spec arithmetic (part of the spec of `.ac`):
//! - `fma(l, u, acc)` = `(fma(l.re, u.re, fma(-l.im, u.im, acc.re)),
//!   fma(l.re, u.im, fma(l.im, u.re, acc.im)))`;
//! - `a * b` = `(fma(a.re, b.re, -(a.im*b.im)), fma(a.re, b.im, a.im*b.re))`;
//! - `a - b` componentwise;
//! - `1/u` by Smith's method: `|re| >= |im|`: `r = im/re, d = re + im*r, (1/d, -r/d)`, else
//!   `r = re/im, d = re*r + im, (r/d, -1/d)`;
//! - pivot magnitude `|re| + |im|` (the pivot tests use it in place of `|u|`).

use std::fmt::Debug;

/// Arithmetic of one factorization scalar type.
pub trait Scalar: Copy + PartialEq + Debug + Send + Sync + 'static {
    const ZERO: Self;
    fn sub(self, b: Self) -> Self;
    fn mul(self, b: Self) -> Self;
    /// `self * b + acc` (the spec's fused accumulation).
    fn fma(self, b: Self, acc: Self) -> Self;
    fn recip(self) -> Self;
    /// Magnitude used by the pivot tests (`|u|` for reals).
    fn mag(self) -> f64;
    /// The value reported in diagnostics ([`crate::StaticFailure::value`]): the value itself
    /// for reals, the magnitude for complex numbers.
    fn report(self) -> f64;
}

impl Scalar for f64 {
    const ZERO: f64 = 0.0;
    #[inline(always)]
    fn sub(self, b: f64) -> f64 {
        self - b
    }
    #[inline(always)]
    fn mul(self, b: f64) -> f64 {
        self * b
    }
    #[inline(always)]
    fn fma(self, b: f64, acc: f64) -> f64 {
        fs_libm::fma(self, b, acc)
    }
    #[inline(always)]
    fn recip(self) -> f64 {
        1.0 / self
    }
    #[inline(always)]
    fn mag(self) -> f64 {
        self.abs()
    }
    #[inline(always)]
    fn report(self) -> f64 {
        self
    }
}

/// A complex double (small-signal analyses).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct C64 {
    pub re: f64,
    pub im: f64,
}

impl C64 {
    #[inline(always)]
    pub const fn new(re: f64, im: f64) -> C64 {
        C64 { re, im }
    }
}

impl Scalar for C64 {
    const ZERO: C64 = C64 { re: 0.0, im: 0.0 };
    #[inline(always)]
    fn sub(self, b: C64) -> C64 {
        C64::new(self.re - b.re, self.im - b.im)
    }
    #[inline(always)]
    fn mul(self, b: C64) -> C64 {
        C64::new(
            fs_libm::fma(self.re, b.re, -(self.im * b.im)),
            fs_libm::fma(self.re, b.im, self.im * b.re),
        )
    }
    #[inline(always)]
    fn fma(self, b: C64, acc: C64) -> C64 {
        C64::new(
            fs_libm::fma(self.re, b.re, fs_libm::fma(-self.im, b.im, acc.re)),
            fs_libm::fma(self.re, b.im, fs_libm::fma(self.im, b.re, acc.im)),
        )
    }
    #[inline]
    fn recip(self) -> C64 {
        if self.re.abs() >= self.im.abs() {
            let r = self.im / self.re;
            let d = self.re + self.im * r;
            C64::new(1.0 / d, -r / d)
        } else {
            let r = self.re / self.im;
            let d = self.re * r + self.im;
            C64::new(r / d, -1.0 / d)
        }
    }
    #[inline(always)]
    fn mag(self) -> f64 {
        self.re.abs() + self.im.abs()
    }
    #[inline(always)]
    fn report(self) -> f64 {
        self.mag()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn complex_ops() {
        let a = C64::new(3.0, -4.0);
        let r = a.recip();
        assert!((r.re - 0.12).abs() < 1e-16 && (r.im - 0.16).abs() < 1e-16);
        let p = a.mul(r);
        assert!((p.re - 1.0).abs() < 1e-15 && p.im.abs() < 1e-15);
        let b = C64::new(0.5, 2.0);
        let f = a.fma(b, C64::new(1.0, 1.0));
        assert_eq!(
            f,
            C64::new(3.0 * 0.5 + 4.0 * 2.0 + 1.0, 3.0 * 2.0 - 4.0 * 0.5 + 1.0)
        );
        assert_eq!(C64::new(0.0, 2.0).recip(), C64::new(0.0, -0.5));
        assert_eq!(a.mag(), 7.0);
    }
}

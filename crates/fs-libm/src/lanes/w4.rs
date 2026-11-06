//! [`W4`]: four lanes. AVX2 `__m256d` on x86-64 (every x86-64 build targets
//! x86-64-v3), a portable `[f64; 4]` elsewhere (same bits). The libm methods run the
//! scalar function per lane (exact by construction), except exp, log, exp_fast and log_fast,
//! which use the AVX2 kernels of `crate::x86` on x86-64 (same bits per lane).

use super::Lanes;

/// Four lanes: AVX2 on x86-64, a portable quadruple elsewhere (same bits per lane as [`super::S1`]).
#[derive(Clone, Copy, Debug, Default)]
pub struct W4;

#[cfg(all(
    target_arch = "x86_64",
    target_feature = "avx2",
    target_feature = "fma"
))]
pub use avx4::{F4, M4};
#[cfg(not(all(
    target_arch = "x86_64",
    target_feature = "avx2",
    target_feature = "fma"
)))]
pub use port4::{F4, M4};

/// AVX2 backend of [`W4`]. Every intrinsic is a register-only lane-wise IEEE operation (the
/// features are enabled for the whole build, so the calls are sound; `unsafe` only for the
/// intrinsics' signatures on older toolchains, hence `unused_unsafe`). Comparisons use the
/// ordered, non-signalling predicates, so a NaN lane compares false like the scalar operators.
#[cfg(all(
    target_arch = "x86_64",
    target_feature = "avx2",
    target_feature = "fma"
))]
#[allow(unsafe_code, unused_unsafe, clippy::undocumented_unsafe_blocks)]
mod avx4 {
    use core::arch::x86_64::*;
    use core::ops::{Add, Div, Mul, Neg, Sub};

    use super::{Lanes, W4};

    /// Four f64 lanes.
    #[derive(Clone, Copy, Debug)]
    pub struct F4(pub(crate) __m256d);
    /// Four mask lanes (all-ones = true, all-zeros = false).
    #[derive(Clone, Copy, Debug)]
    pub struct M4(pub(crate) __m256d);

    macro_rules! op {
        ($t:ident, $f:ident, $i:ident) => {
            impl $t for F4 {
                type Output = F4;
                #[inline(always)]
                fn $f(self, b: F4) -> F4 {
                    F4(unsafe { $i(self.0, b.0) })
                }
            }
        };
    }
    op!(Add, add, _mm256_add_pd);
    op!(Sub, sub, _mm256_sub_pd);
    op!(Mul, mul, _mm256_mul_pd);
    op!(Div, div, _mm256_div_pd);
    impl Neg for F4 {
        type Output = F4;
        /// Sign-bit flip, as scalar `-x` (also on NaN).
        #[inline(always)]
        fn neg(self) -> F4 {
            F4(unsafe { _mm256_xor_pd(self.0, _mm256_set1_pd(-0.0)) })
        }
    }

    #[inline(always)]
    fn ones() -> __m256d {
        unsafe { _mm256_castsi256_pd(_mm256_set1_epi64x(-1)) }
    }
    #[inline(always)]
    fn a4(v: __m256d) -> [f64; 4] {
        let mut a = [0.0; 4];
        // SAFETY: `a` has 4 elements; unaligned store.
        unsafe { _mm256_storeu_pd(a.as_mut_ptr(), v) };
        a
    }
    #[inline(always)]
    fn f1(v: F4, f: impl Fn(f64) -> f64) -> F4 {
        let a = a4(v.0);
        F4(unsafe { _mm256_setr_pd(f(a[0]), f(a[1]), f(a[2]), f(a[3])) })
    }

    impl Lanes for W4 {
        const N: usize = 4;
        type F = F4;
        type M = M4;

        #[inline(always)]
        fn splat(x: f64) -> F4 {
            F4(unsafe { _mm256_set1_pd(x) })
        }
        #[inline(always)]
        fn from_fn(mut f: impl FnMut(usize) -> f64) -> F4 {
            let (a, b, c) = (f(0), f(1), f(2));
            let d = f(3);
            F4(unsafe { _mm256_setr_pd(a, b, c, d) })
        }
        #[inline(always)]
        fn load(s: &[f64]) -> F4 {
            let s = &s[..4];
            // SAFETY: `s` has 4 elements (the slice above panics otherwise); unaligned load.
            F4(unsafe { _mm256_loadu_pd(s.as_ptr()) })
        }
        #[inline(always)]
        fn store(v: F4, s: &mut [f64]) {
            let s = &mut s[..4];
            // SAFETY: `s` has 4 elements; unaligned store.
            unsafe { _mm256_storeu_pd(s.as_mut_ptr(), v.0) }
        }
        #[inline(always)]
        fn get(v: F4, k: usize) -> f64 {
            a4(v.0)[k]
        }
        #[inline(always)]
        fn arr(v: F4) -> [f64; crate::lanes::MAX_LANES] {
            a4(v.0)
        }
        #[inline(always)]
        fn marr(m: M4) -> [bool; crate::lanes::MAX_LANES] {
            let b = unsafe { _mm256_movemask_pd(m.0) };
            [b & 1 != 0, b & 2 != 0, b & 4 != 0, b & 8 != 0]
        }
        #[inline(always)]
        fn sqrt(v: F4) -> F4 {
            // crate::sqrt: the generated NaN for x < 0 (incl. -inf; not -0, not NaN)
            unsafe {
                let neg = _mm256_cmp_pd::<_CMP_LT_OQ>(v.0, _mm256_setzero_pd());
                let gen_nan = _mm256_set1_pd(crate::common::GEN_NAN);
                F4(_mm256_blendv_pd(_mm256_sqrt_pd(v.0), gen_nan, neg))
            }
        }
        #[inline(always)]
        fn abs(v: F4) -> F4 {
            F4(unsafe { _mm256_andnot_pd(_mm256_set1_pd(-0.0), v.0) })
        }
        #[inline(always)]
        fn fma(a: F4, b: F4, c: F4) -> F4 {
            F4(unsafe { _mm256_fmadd_pd(a.0, b.0, c.0) })
        }
        #[inline(always)]
        fn lt(a: F4, b: F4) -> M4 {
            M4(unsafe { _mm256_cmp_pd::<_CMP_LT_OQ>(a.0, b.0) })
        }
        #[inline(always)]
        fn le(a: F4, b: F4) -> M4 {
            M4(unsafe { _mm256_cmp_pd::<_CMP_LE_OQ>(a.0, b.0) })
        }
        #[inline(always)]
        fn gt(a: F4, b: F4) -> M4 {
            M4(unsafe { _mm256_cmp_pd::<_CMP_GT_OQ>(a.0, b.0) })
        }
        #[inline(always)]
        fn ge(a: F4, b: F4) -> M4 {
            M4(unsafe { _mm256_cmp_pd::<_CMP_GE_OQ>(a.0, b.0) })
        }
        #[inline(always)]
        fn eq(a: F4, b: F4) -> M4 {
            M4(unsafe { _mm256_cmp_pd::<_CMP_EQ_OQ>(a.0, b.0) })
        }
        #[inline(always)]
        fn sel(m: M4, a: F4, b: F4) -> F4 {
            F4(unsafe { _mm256_blendv_pd(b.0, a.0, m.0) })
        }
        #[inline(always)]
        fn mand(a: M4, b: M4) -> M4 {
            M4(unsafe { _mm256_and_pd(a.0, b.0) })
        }
        #[inline(always)]
        fn mor(a: M4, b: M4) -> M4 {
            M4(unsafe { _mm256_or_pd(a.0, b.0) })
        }
        #[inline(always)]
        fn mnot(a: M4) -> M4 {
            M4(unsafe { _mm256_xor_pd(a.0, ones()) })
        }
        #[inline(always)]
        fn any(m: M4) -> bool {
            unsafe { _mm256_movemask_pd(m.0) != 0 }
        }
        #[inline(always)]
        fn all(m: M4) -> bool {
            unsafe { _mm256_movemask_pd(m.0) == 0xf }
        }
        #[inline(always)]
        fn mget(m: M4, k: usize) -> bool {
            unsafe { (_mm256_movemask_pd(m.0) >> k) & 1 != 0 }
        }
        #[inline(always)]
        fn mfrom_fn(mut f: impl FnMut(usize) -> bool) -> M4 {
            let (a, b, c) = (f(0), f(1), f(2));
            let d = f(3);
            let m = |x: bool| -(x as i64);
            M4(unsafe { _mm256_castsi256_pd(_mm256_setr_epi64x(m(a), m(b), m(c), m(d))) })
        }
        #[inline(always)]
        fn exp(v: F4) -> F4 {
            F4(crate::x86::exp(crate::x86::X4(v.0)).0)
        }
        #[inline(always)]
        fn log(v: F4) -> F4 {
            F4(crate::x86::log(crate::x86::X4(v.0)).0)
        }
        #[inline(always)]
        fn exp_fast(v: F4) -> F4 {
            F4(crate::x86::exp_fast(crate::x86::X4(v.0)).0)
        }
        #[inline(always)]
        fn log_fast(v: F4) -> F4 {
            F4(crate::x86::log_fast(crate::x86::X4(v.0)).0)
        }
        #[inline(always)]
        fn log1p(v: F4) -> F4 {
            f1(v, crate::log1p)
        }
        #[inline(always)]
        fn tanh(v: F4) -> F4 {
            f1(v, crate::tanh)
        }
        #[inline(always)]
        fn atan(v: F4) -> F4 {
            f1(v, crate::atan)
        }
    }
}

/// Portable backend of [`W4`]: four scalar lanes (every target without AVX2; same bits).
#[cfg(not(all(
    target_arch = "x86_64",
    target_feature = "avx2",
    target_feature = "fma"
)))]
mod port4 {
    use core::ops::{Add, Div, Mul, Neg, Sub};

    use super::{Lanes, W4};

    /// Four f64 lanes.
    #[derive(Clone, Copy, Debug)]
    pub struct F4(pub(crate) [f64; 4]);
    /// Four mask lanes.
    #[derive(Clone, Copy, Debug)]
    pub struct M4(pub(crate) [bool; 4]);

    macro_rules! op {
        ($t:ident, $f:ident, $o:tt) => {
            impl $t for F4 {
                type Output = F4;
                #[inline(always)]
                fn $f(self, b: F4) -> F4 {
                    F4(core::array::from_fn(|k| self.0[k] $o b.0[k]))
                }
            }
        };
    }
    op!(Add, add, +);
    op!(Sub, sub, -);
    op!(Mul, mul, *);
    op!(Div, div, /);
    impl Neg for F4 {
        type Output = F4;
        #[inline(always)]
        fn neg(self) -> F4 {
            F4(self.0.map(|x| -x))
        }
    }

    #[inline(always)]
    fn f1(v: F4, f: impl Fn(f64) -> f64) -> F4 {
        F4(v.0.map(f))
    }
    #[inline(always)]
    fn c4(a: F4, b: F4, f: impl Fn(f64, f64) -> bool) -> M4 {
        M4(core::array::from_fn(|k| f(a.0[k], b.0[k])))
    }

    impl Lanes for W4 {
        const N: usize = 4;
        type F = F4;
        type M = M4;

        #[inline(always)]
        fn splat(x: f64) -> F4 {
            F4([x; 4])
        }
        #[inline(always)]
        fn from_fn(f: impl FnMut(usize) -> f64) -> F4 {
            F4(core::array::from_fn(f))
        }
        #[inline(always)]
        fn load(s: &[f64]) -> F4 {
            F4([s[0], s[1], s[2], s[3]])
        }
        #[inline(always)]
        fn store(v: F4, s: &mut [f64]) {
            s[..4].copy_from_slice(&v.0);
        }
        #[inline(always)]
        fn get(v: F4, k: usize) -> f64 {
            v.0[k]
        }
        #[inline(always)]
        fn arr(v: F4) -> [f64; crate::lanes::MAX_LANES] {
            v.0
        }
        #[inline(always)]
        fn marr(m: M4) -> [bool; crate::lanes::MAX_LANES] {
            m.0
        }
        #[inline(always)]
        fn sqrt(v: F4) -> F4 {
            f1(v, crate::sqrt)
        }
        #[inline(always)]
        fn abs(v: F4) -> F4 {
            f1(v, f64::abs)
        }
        #[inline(always)]
        fn fma(a: F4, b: F4, c: F4) -> F4 {
            F4(core::array::from_fn(|k| crate::fma(a.0[k], b.0[k], c.0[k])))
        }
        #[inline(always)]
        fn lt(a: F4, b: F4) -> M4 {
            c4(a, b, |x, y| x < y)
        }
        #[inline(always)]
        fn le(a: F4, b: F4) -> M4 {
            c4(a, b, |x, y| x <= y)
        }
        #[inline(always)]
        fn gt(a: F4, b: F4) -> M4 {
            c4(a, b, |x, y| x > y)
        }
        #[inline(always)]
        fn ge(a: F4, b: F4) -> M4 {
            c4(a, b, |x, y| x >= y)
        }
        #[inline(always)]
        fn eq(a: F4, b: F4) -> M4 {
            c4(a, b, |x, y| x == y)
        }
        #[inline(always)]
        fn sel(m: M4, a: F4, b: F4) -> F4 {
            F4(core::array::from_fn(
                |k| if m.0[k] { a.0[k] } else { b.0[k] },
            ))
        }
        #[inline(always)]
        fn mand(a: M4, b: M4) -> M4 {
            M4(core::array::from_fn(|k| a.0[k] & b.0[k]))
        }
        #[inline(always)]
        fn mor(a: M4, b: M4) -> M4 {
            M4(core::array::from_fn(|k| a.0[k] | b.0[k]))
        }
        #[inline(always)]
        fn mnot(a: M4) -> M4 {
            M4(a.0.map(|x| !x))
        }
        #[inline(always)]
        fn any(m: M4) -> bool {
            m.0[0] | m.0[1] | m.0[2] | m.0[3]
        }
        #[inline(always)]
        fn all(m: M4) -> bool {
            m.0[0] & m.0[1] & m.0[2] & m.0[3]
        }
        #[inline(always)]
        fn mget(m: M4, k: usize) -> bool {
            m.0[k]
        }
        #[inline(always)]
        fn mfrom_fn(f: impl FnMut(usize) -> bool) -> M4 {
            M4(core::array::from_fn(f))
        }
        #[inline(always)]
        fn exp(v: F4) -> F4 {
            f1(v, crate::exp)
        }
        #[inline(always)]
        fn log(v: F4) -> F4 {
            f1(v, crate::log)
        }
        #[inline(always)]
        fn exp_fast(v: F4) -> F4 {
            f1(v, crate::exp_fast)
        }
        #[inline(always)]
        fn log_fast(v: F4) -> F4 {
            f1(v, crate::log_fast)
        }
        #[inline(always)]
        fn log1p(v: F4) -> F4 {
            f1(v, crate::log1p)
        }
        #[inline(always)]
        fn tanh(v: F4) -> F4 {
            f1(v, crate::tanh)
        }
        #[inline(always)]
        fn atan(v: F4) -> F4 {
            f1(v, crate::atan)
        }
    }
}

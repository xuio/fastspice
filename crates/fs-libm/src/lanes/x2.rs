//! x86-64 backend of [`super::W2`]: SSE2/AVX `__m128d` lanes with FMA3 (every
//! x86-64 build targets x86-64-v3). Replaces the portable pair there: lane-wise IEEE
//! operations in one instruction for both lanes, masks as compare masks (all-ones / all-zeros),
//! selects as blends, `any`/`all` via `movmskpd`. Same bits per lane as [`super::S1`] (the
//! operations are the same IEEE operations; nothing is contracted, fma only through
//! [`Lanes::fma`]). Comparisons use the ordered, non-signalling predicates, so a NaN lane
//! compares false like the scalar operators. The libm methods are [`crate::x86`]'s 2-lane kernels
//! where one exists, else the scalar function per lane.

#![allow(unsafe_code, unused_unsafe, clippy::undocumented_unsafe_blocks)]

use core::arch::x86_64::*;
use core::ops::{Add, Div, Mul, Neg, Sub};

use super::{Lanes, W2};

/// Two f64 lanes.
#[derive(Clone, Copy, Debug)]
pub struct F2(pub(crate) __m128d);
/// Two mask lanes (all-ones = true, all-zeros = false).
#[derive(Clone, Copy, Debug)]
pub struct M2(pub(crate) __m128d);

// SAFETY (every `unsafe` block in this module): register-only SSE2/SSE4.1/AVX/FMA intrinsics on
// values (the features are enabled for the whole build by the cfg on `mod x2`), or unaligned
// loads/stores of exactly two f64 to/from slices/arrays whose length is checked first.

macro_rules! op {
    ($t:ident, $f:ident, $i:ident) => {
        impl $t for F2 {
            type Output = F2;
            #[inline(always)]
            fn $f(self, b: F2) -> F2 {
                F2(unsafe { $i(self.0, b.0) })
            }
        }
    };
}
op!(Add, add, _mm_add_pd);
op!(Sub, sub, _mm_sub_pd);
op!(Mul, mul, _mm_mul_pd);
op!(Div, div, _mm_div_pd);
impl Neg for F2 {
    type Output = F2;
    /// Sign-bit flip, as scalar `-x` (also on NaN).
    #[inline(always)]
    fn neg(self) -> F2 {
        F2(unsafe { _mm_xor_pd(self.0, _mm_set1_pd(-0.0)) })
    }
}

#[inline(always)]
fn ones() -> __m128d {
    unsafe { _mm_castsi128_pd(_mm_set1_epi64x(-1)) }
}
#[inline(always)]
fn a2(v: __m128d) -> [f64; 2] {
    let mut a = [0.0; 2];
    unsafe { _mm_storeu_pd(a.as_mut_ptr(), v) };
    a
}
#[inline(always)]
fn f1(v: F2, f: impl Fn(f64) -> f64) -> F2 {
    let a = a2(v.0);
    F2(unsafe { _mm_setr_pd(f(a[0]), f(a[1])) })
}

impl Lanes for W2 {
    const N: usize = 2;
    type F = F2;
    type M = M2;

    #[inline(always)]
    fn splat(x: f64) -> F2 {
        F2(unsafe { _mm_set1_pd(x) })
    }
    #[inline(always)]
    fn from_fn(mut f: impl FnMut(usize) -> f64) -> F2 {
        let a = f(0);
        let b = f(1);
        F2(unsafe { _mm_setr_pd(a, b) })
    }
    #[inline(always)]
    fn load(s: &[f64]) -> F2 {
        let s = &s[..2];
        F2(unsafe { _mm_loadu_pd(s.as_ptr()) })
    }
    #[inline(always)]
    fn store(v: F2, s: &mut [f64]) {
        let s = &mut s[..2];
        unsafe { _mm_storeu_pd(s.as_mut_ptr(), v.0) }
    }
    #[inline(always)]
    fn get(v: F2, k: usize) -> f64 {
        a2(v.0)[k]
    }
    #[inline(always)]
    fn arr(v: F2) -> [f64; super::MAX_LANES] {
        let a = a2(v.0);
        [a[0], a[1], 0.0, 0.0]
    }
    #[inline(always)]
    fn marr(m: M2) -> [bool; super::MAX_LANES] {
        let b = unsafe { _mm_movemask_pd(m.0) };
        [b & 1 != 0, b & 2 != 0, false, false]
    }
    #[inline(always)]
    fn sqrt(v: F2) -> F2 {
        // crate::sqrt: the generated NaN for x < 0 (incl. -inf; not -0, not NaN)
        unsafe {
            let neg = _mm_cmp_pd::<_CMP_LT_OQ>(v.0, _mm_setzero_pd());
            let gen_nan = _mm_set1_pd(crate::common::GEN_NAN);
            F2(_mm_blendv_pd(_mm_sqrt_pd(v.0), gen_nan, neg))
        }
    }
    #[inline(always)]
    fn abs(v: F2) -> F2 {
        F2(unsafe { _mm_andnot_pd(_mm_set1_pd(-0.0), v.0) })
    }
    #[inline(always)]
    fn fma(a: F2, b: F2, c: F2) -> F2 {
        F2(unsafe { _mm_fmadd_pd(a.0, b.0, c.0) })
    }
    #[inline(always)]
    fn lt(a: F2, b: F2) -> M2 {
        M2(unsafe { _mm_cmp_pd::<_CMP_LT_OQ>(a.0, b.0) })
    }
    #[inline(always)]
    fn le(a: F2, b: F2) -> M2 {
        M2(unsafe { _mm_cmp_pd::<_CMP_LE_OQ>(a.0, b.0) })
    }
    #[inline(always)]
    fn gt(a: F2, b: F2) -> M2 {
        M2(unsafe { _mm_cmp_pd::<_CMP_GT_OQ>(a.0, b.0) })
    }
    #[inline(always)]
    fn ge(a: F2, b: F2) -> M2 {
        M2(unsafe { _mm_cmp_pd::<_CMP_GE_OQ>(a.0, b.0) })
    }
    #[inline(always)]
    fn eq(a: F2, b: F2) -> M2 {
        M2(unsafe { _mm_cmp_pd::<_CMP_EQ_OQ>(a.0, b.0) })
    }
    #[inline(always)]
    fn sel(m: M2, a: F2, b: F2) -> F2 {
        F2(unsafe { _mm_blendv_pd(b.0, a.0, m.0) })
    }
    #[inline(always)]
    fn mand(a: M2, b: M2) -> M2 {
        M2(unsafe { _mm_and_pd(a.0, b.0) })
    }
    #[inline(always)]
    fn mor(a: M2, b: M2) -> M2 {
        M2(unsafe { _mm_or_pd(a.0, b.0) })
    }
    #[inline(always)]
    fn mnot(a: M2) -> M2 {
        M2(unsafe { _mm_xor_pd(a.0, ones()) })
    }
    #[inline(always)]
    fn any(m: M2) -> bool {
        unsafe { _mm_movemask_pd(m.0) != 0 }
    }
    #[inline(always)]
    fn all(m: M2) -> bool {
        unsafe { _mm_movemask_pd(m.0) == 0x3 }
    }
    #[inline(always)]
    fn mget(m: M2, k: usize) -> bool {
        unsafe { (_mm_movemask_pd(m.0) >> k) & 1 != 0 }
    }
    #[inline(always)]
    fn mfrom_fn(mut f: impl FnMut(usize) -> bool) -> M2 {
        let a = f(0);
        let b = f(1);
        let m = |x: bool| -(x as i64);
        M2(unsafe { _mm_castsi128_pd(_mm_set_epi64x(m(b), m(a))) })
    }
    #[inline(always)]
    fn exp(v: F2) -> F2 {
        F2(crate::x86::exp(crate::x86::X2(v.0)).0)
    }
    #[inline(always)]
    fn log(v: F2) -> F2 {
        F2(crate::x86::log(crate::x86::X2(v.0)).0)
    }
    #[inline(always)]
    fn exp_fast(v: F2) -> F2 {
        F2(crate::x86::exp_fast(crate::x86::X2(v.0)).0)
    }
    #[inline(always)]
    fn log_fast(v: F2) -> F2 {
        F2(crate::x86::log_fast(crate::x86::X2(v.0)).0)
    }
    #[inline(always)]
    fn log1p(v: F2) -> F2 {
        f1(v, crate::log1p)
    }
    #[inline(always)]
    fn tanh(v: F2) -> F2 {
        f1(v, crate::tanh)
    }
    #[inline(always)]
    fn atan(v: F2) -> F2 {
        f1(v, crate::atan)
    }
}

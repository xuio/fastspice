//! `v128` backend of [`W2`] for WebAssembly modules built with `relaxed-simd`.
//! Every operation is lane-wise and IEEE-exact (WebAssembly core specification, "Numerics");
//! [`Lanes::fma`] is `relaxed_madd` under the condition of [`crate::fma`] (a fusing host), the libm
//! functions are the pair kernels of [`crate::wasm`].
#![allow(unsafe_code)]

use core::arch::wasm32::*;
use core::ops::{Add, Div, Mul, Neg, Sub};

use super::{Lanes, MAX_LANES, W2};

/// Two f64 lanes in a `v128`.
#[derive(Clone, Copy, Debug)]
pub struct F2(pub(crate) v128);
/// Two mask lanes (all ones = true).
#[derive(Clone, Copy, Debug)]
pub struct M2(pub(crate) v128);

macro_rules! op {
    ($t:ident, $f:ident, $i:ident) => {
        impl $t for F2 {
            type Output = F2;
            #[inline(always)]
            fn $f(self, b: F2) -> F2 {
                F2($i(self.0, b.0))
            }
        }
    };
}
op!(Add, add, f64x2_add);
op!(Sub, sub, f64x2_sub);
op!(Mul, mul, f64x2_mul);
op!(Div, div, f64x2_div);
impl Neg for F2 {
    type Output = F2;
    #[inline(always)]
    fn neg(self) -> F2 {
        F2(f64x2_neg(self.0))
    }
}

#[inline(always)]
fn m(b: bool) -> i64 {
    -i64::from(b)
}

macro_rules! cmp {
    ($($f:ident $i:ident),*) => {$(
        #[inline(always)]
        fn $f(a: F2, b: F2) -> M2 {
            M2($i(a.0, b.0))
        }
    )*};
}
macro_rules! libm {
    ($($f:ident),*) => {$(
        #[inline(always)]
        fn $f(v: F2) -> F2 {
            F2(crate::wasm::$f(v.0))
        }
    )*};
}

impl Lanes for W2 {
    const N: usize = 2;
    type F = F2;
    type M = M2;

    #[inline(always)]
    fn splat(x: f64) -> F2 {
        F2(f64x2_splat(x))
    }
    #[inline(always)]
    fn from_fn(mut f: impl FnMut(usize) -> f64) -> F2 {
        let a = f(0);
        F2(f64x2(a, f(1)))
    }
    #[inline(always)]
    fn load(s: &[f64]) -> F2 {
        F2(crate::wasm::from_slice(s))
    }
    #[inline(always)]
    fn store(v: F2, s: &mut [f64]) {
        crate::wasm::to_slice(v.0, s);
    }
    #[inline(always)]
    fn get(v: F2, k: usize) -> f64 {
        if k == 0 {
            f64x2_extract_lane::<0>(v.0)
        } else {
            f64x2_extract_lane::<1>(v.0)
        }
    }
    #[inline(always)]
    fn arr(v: F2) -> [f64; MAX_LANES] {
        [Self::get(v, 0), Self::get(v, 1), 0.0, 0.0]
    }
    #[inline(always)]
    fn marr(c: M2) -> [bool; MAX_LANES] {
        [Self::mget(c, 0), Self::mget(c, 1), false, false]
    }
    libm!(sqrt, exp, log, exp_fast, log_fast, log1p, tanh, atan);
    #[inline(always)]
    fn abs(v: F2) -> F2 {
        F2(f64x2_abs(v.0))
    }
    #[inline(always)]
    fn fma(a: F2, b: F2, c: F2) -> F2 {
        F2(f64x2_relaxed_madd(a.0, b.0, c.0))
    }
    cmp!(lt f64x2_lt, le f64x2_le, gt f64x2_gt, ge f64x2_ge, eq f64x2_eq);
    #[inline(always)]
    fn sel(c: M2, a: F2, b: F2) -> F2 {
        F2(v128_bitselect(a.0, b.0, c.0))
    }
    /// `f64x2.pmax(b, a)` is `b < a ? a : b`: the spec's `a > b ? a : b`, NaNs and signed zeros
    /// included (`f64x2.max` is not).
    #[inline(always)]
    fn fmax(a: F2, b: F2) -> F2 {
        F2(f64x2_pmax(b.0, a.0))
    }
    /// `f64x2.pmin(b, a)` is `a < b ? a : b`.
    #[inline(always)]
    fn fmin(a: F2, b: F2) -> F2 {
        F2(f64x2_pmin(b.0, a.0))
    }
    #[inline(always)]
    fn sel0(c: M2, a: F2) -> F2 {
        F2(v128_and(c.0, a.0))
    }
    #[inline(always)]
    fn mand(a: M2, b: M2) -> M2 {
        M2(v128_and(a.0, b.0))
    }
    #[inline(always)]
    fn mor(a: M2, b: M2) -> M2 {
        M2(v128_or(a.0, b.0))
    }
    #[inline(always)]
    fn mnot(a: M2) -> M2 {
        M2(v128_not(a.0))
    }
    #[inline(always)]
    fn any(c: M2) -> bool {
        v128_any_true(c.0)
    }
    #[inline(always)]
    fn all(c: M2) -> bool {
        i64x2_all_true(c.0)
    }
    #[inline(always)]
    fn mget(c: M2, k: usize) -> bool {
        if k == 0 {
            i64x2_extract_lane::<0>(c.0) != 0
        } else {
            i64x2_extract_lane::<1>(c.0) != 0
        }
    }
    #[inline(always)]
    fn mfrom_fn(mut f: impl FnMut(usize) -> bool) -> M2 {
        let a = m(f(0));
        M2(i64x2(a, m(f(1))))
    }
}

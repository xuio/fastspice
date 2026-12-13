//! Lanes: the one SIMD abstraction of the spec crates (D34 code rule "platform
//! intrinsics only behind the SIMD abstraction, with a scalar fallback").
//!
//! A kernel is written once, generic over `L: Lanes`, and runs at any width: [`S1`] (one lane,
//! plain `f64`/`bool`: the T0 reference and every target), [`W2`] (two lanes, including paired
//! exp/log on relaxed SIMD Wasm when its multiply-add is fused), and [`W4`] (four lanes).
//! Every operation is lane-wise and IEEE-exact, so a lane's result does
//! not depend on the width or on the other lanes:
//!
//! - arithmetic `+ - * /` and `-x` (operators on [`Lanes::F`]), [`Lanes::sqrt`] (= [`crate::sqrt`],
//!   generated NaN for x < 0), [`Lanes::abs`]; nothing is contracted;
//! - fma only through [`Lanes::fma`], which is [`crate::fma`] (the central fma function) per lane;
//! - comparisons return masks; [`Lanes::sel`] is `m ? a : b` per lane (both arms already
//!   computed, so a select equals the branch bitwise; the unselected arm's NaNs are discarded);
//!   [`Lanes::fmax`]/[`Lanes::fmin`] are the spec's `a > b ? a : b` / `a < b ? a : b`;
//! - libm functions return exactly the scalar function's bits per lane (fs-libm's NEON kernels
//!   recompute lanes needing a special path with the scalar function, README invariant 1).
//!   Feed them benign values in lanes whose result is discarded (a NaN or out-of-range input
//!   in such a lane is correct but sends the pair through the scalar path).
//!
//! Reductions across lanes are not provided: callers reduce in lane order after extracting the
//! lanes ([`Lanes::get`]), which keeps every sum independent of the width.

use core::ops::{Add, Div, Mul, Neg, Sub};

/// The most lanes any width has (AVX2 later: 4); the length of [`Lanes::arr`].
pub const MAX_LANES: usize = 4;

/// A lane width with its vector and mask types (see the module docs).
pub trait Lanes: Copy + Default + Send + Sync + 'static {
    /// Lanes per vector.
    const N: usize;
    /// `N` f64 lanes.
    type F: Copy
        + Add<Output = Self::F>
        + Sub<Output = Self::F>
        + Mul<Output = Self::F>
        + Div<Output = Self::F>
        + Neg<Output = Self::F>;
    /// `N` boolean lanes.
    type M: Copy;

    fn splat(x: f64) -> Self::F;
    /// Lane `k` = `f(k)` for `k < N`.
    fn from_fn(f: impl FnMut(usize) -> f64) -> Self::F;
    /// `N` consecutive values from `s[0..N]` (panics if `s` is shorter).
    fn load(s: &[f64]) -> Self::F;
    /// Store the lanes to `s[0..N]` (panics if `s` is shorter).
    fn store(v: Self::F, s: &mut [f64]);
    /// Lane `k` (`k < N`).
    fn get(v: Self::F, k: usize) -> f64;
    /// The lanes as an array (entries `N..` are 0).
    fn arr(v: Self::F) -> [f64; MAX_LANES];
    /// The mask lanes as an array (entries `N..` are false).
    fn marr(m: Self::M) -> [bool; MAX_LANES];

    fn sqrt(v: Self::F) -> Self::F;
    fn abs(v: Self::F) -> Self::F;
    /// `a * b + c` with one rounding: [`crate::fma`] per lane.
    fn fma(a: Self::F, b: Self::F, c: Self::F) -> Self::F;

    fn lt(a: Self::F, b: Self::F) -> Self::M;
    fn le(a: Self::F, b: Self::F) -> Self::M;
    fn gt(a: Self::F, b: Self::F) -> Self::M;
    fn ge(a: Self::F, b: Self::F) -> Self::M;
    fn eq(a: Self::F, b: Self::F) -> Self::M;
    /// `m ? a : b` per lane.
    fn sel(m: Self::M, a: Self::F, b: Self::F) -> Self::F;

    fn mand(a: Self::M, b: Self::M) -> Self::M;
    fn mor(a: Self::M, b: Self::M) -> Self::M;
    fn mnot(a: Self::M) -> Self::M;
    fn any(m: Self::M) -> bool;
    fn all(m: Self::M) -> bool;
    fn mget(m: Self::M, k: usize) -> bool;
    fn mfrom_fn(f: impl FnMut(usize) -> bool) -> Self::M;

    /// The spec's `max(a, b)`: `a > b ? a : b` per lane.
    #[inline(always)]
    fn fmax(a: Self::F, b: Self::F) -> Self::F {
        Self::sel(Self::gt(a, b), a, b)
    }
    /// The spec's `min(a, b)`: `a < b ? a : b` per lane.
    #[inline(always)]
    fn fmin(a: Self::F, b: Self::F) -> Self::F {
        Self::sel(Self::lt(a, b), a, b)
    }
    /// `m ? a : 0.0` per lane.
    #[inline(always)]
    fn sel0(m: Self::M, a: Self::F) -> Self::F {
        Self::sel(m, a, Self::splat(0.0))
    }

    /// [`crate::exp`] per lane.
    fn exp(v: Self::F) -> Self::F;
    /// [`crate::log`] per lane.
    fn log(v: Self::F) -> Self::F;
    /// [`crate::exp_fast`] per lane.
    fn exp_fast(v: Self::F) -> Self::F;
    /// [`crate::log_fast`] per lane.
    fn log_fast(v: Self::F) -> Self::F;
    /// [`crate::log1p`] per lane.
    fn log1p(v: Self::F) -> Self::F;
    /// [`crate::tanh`] per lane.
    fn tanh(v: Self::F) -> Self::F;
    /// [`crate::atan`] per lane.
    fn atan(v: Self::F) -> Self::F;
    /// Any scalar function per lane (for functions without a vector kernel).
    #[inline(always)]
    fn map(v: Self::F, f: impl Fn(f64) -> f64) -> Self::F {
        Self::from_fn(|k| f(Self::get(v, k)))
    }
}

/// One lane: plain `f64` and `bool` (the T0 width; the scalar fallback on every target).
#[derive(Clone, Copy, Debug, Default)]
pub struct S1;

impl Lanes for S1 {
    const N: usize = 1;
    type F = f64;
    type M = bool;

    #[inline(always)]
    fn splat(x: f64) -> f64 {
        x
    }
    #[inline(always)]
    fn from_fn(mut f: impl FnMut(usize) -> f64) -> f64 {
        f(0)
    }
    #[inline(always)]
    fn load(s: &[f64]) -> f64 {
        s[0]
    }
    #[inline(always)]
    fn store(v: f64, s: &mut [f64]) {
        s[0] = v;
    }
    #[inline(always)]
    fn get(v: f64, _k: usize) -> f64 {
        v
    }
    #[inline(always)]
    fn arr(v: f64) -> [f64; MAX_LANES] {
        [v, 0.0, 0.0, 0.0]
    }
    #[inline(always)]
    fn marr(m: bool) -> [bool; MAX_LANES] {
        [m, false, false, false]
    }
    #[inline(always)]
    fn sqrt(v: f64) -> f64 {
        crate::sqrt(v)
    }
    #[inline(always)]
    fn abs(v: f64) -> f64 {
        v.abs()
    }
    #[inline(always)]
    fn fma(a: f64, b: f64, c: f64) -> f64 {
        crate::fma(a, b, c)
    }
    #[inline(always)]
    fn lt(a: f64, b: f64) -> bool {
        a < b
    }
    #[inline(always)]
    fn le(a: f64, b: f64) -> bool {
        a <= b
    }
    #[inline(always)]
    fn gt(a: f64, b: f64) -> bool {
        a > b
    }
    #[inline(always)]
    fn ge(a: f64, b: f64) -> bool {
        a >= b
    }
    #[inline(always)]
    fn eq(a: f64, b: f64) -> bool {
        a == b
    }
    #[inline(always)]
    fn sel(m: bool, a: f64, b: f64) -> f64 {
        if m { a } else { b }
    }
    #[inline(always)]
    fn mand(a: bool, b: bool) -> bool {
        a & b
    }
    #[inline(always)]
    fn mor(a: bool, b: bool) -> bool {
        a | b
    }
    #[inline(always)]
    fn mnot(a: bool) -> bool {
        !a
    }
    #[inline(always)]
    fn any(m: bool) -> bool {
        m
    }
    #[inline(always)]
    fn all(m: bool) -> bool {
        m
    }
    #[inline(always)]
    fn mget(m: bool, _k: usize) -> bool {
        m
    }
    #[inline(always)]
    fn mfrom_fn(mut f: impl FnMut(usize) -> bool) -> bool {
        f(0)
    }
    #[inline(always)]
    fn exp(v: f64) -> f64 {
        crate::exp(v)
    }
    #[inline(always)]
    fn log(v: f64) -> f64 {
        crate::log(v)
    }
    #[inline(always)]
    fn exp_fast(v: f64) -> f64 {
        crate::exp_fast(v)
    }
    #[inline(always)]
    fn log_fast(v: f64) -> f64 {
        crate::log_fast(v)
    }
    #[inline(always)]
    fn log1p(v: f64) -> f64 {
        crate::log1p(v)
    }
    #[inline(always)]
    fn tanh(v: f64) -> f64 {
        crate::tanh(v)
    }
    #[inline(always)]
    fn atan(v: f64) -> f64 {
        crate::atan(v)
    }
}

/// Two lanes: NEON on AArch64, a portable pair elsewhere (same bits).
#[derive(Clone, Copy, Debug, Default)]
pub struct W2;

mod w4;
pub use w4::{F4, M4, W4};

#[cfg(all(
    target_arch = "x86_64",
    target_feature = "avx2",
    target_feature = "fma"
))]
mod x2;

#[cfg(target_arch = "aarch64")]
pub use neon2::{F2, M2};
#[cfg(not(any(
    target_arch = "aarch64",
    all(
        target_arch = "x86_64",
        target_feature = "avx2",
        target_feature = "fma"
    )
)))]
pub use port2::{F2, M2};
#[cfg(all(
    target_arch = "x86_64",
    target_feature = "avx2",
    target_feature = "fma"
))]
pub use x2::{F2, M2};

/// NEON backend of [`W2`]. Every intrinsic is a register-only lane-wise operation (NEON is a
/// baseline feature of AArch64; safe functions on current toolchains, `unsafe` on the MSRV,
/// hence `unused_unsafe`).
#[cfg(target_arch = "aarch64")]
#[allow(unsafe_code, unused_unsafe, clippy::undocumented_unsafe_blocks)]
mod neon2 {
    use core::arch::aarch64::*;
    use core::ops::{Add, Div, Mul, Neg, Sub};

    use super::{Lanes, W2};

    /// Two f64 lanes in a NEON register.
    #[derive(Clone, Copy, Debug)]
    pub struct F2(pub(crate) float64x2_t);
    /// Two mask lanes (all ones = true).
    #[derive(Clone, Copy, Debug)]
    pub struct M2(pub(crate) uint64x2_t);

    // SAFETY (every block in this module): register-only NEON intrinsics on values.
    impl Add for F2 {
        type Output = F2;
        #[inline(always)]
        fn add(self, b: F2) -> F2 {
            F2(unsafe { vaddq_f64(self.0, b.0) })
        }
    }
    impl Sub for F2 {
        type Output = F2;
        #[inline(always)]
        fn sub(self, b: F2) -> F2 {
            F2(unsafe { vsubq_f64(self.0, b.0) })
        }
    }
    impl Mul for F2 {
        type Output = F2;
        #[inline(always)]
        fn mul(self, b: F2) -> F2 {
            F2(unsafe { vmulq_f64(self.0, b.0) })
        }
    }
    impl Div for F2 {
        type Output = F2;
        #[inline(always)]
        fn div(self, b: F2) -> F2 {
            F2(unsafe { vdivq_f64(self.0, b.0) })
        }
    }
    impl Neg for F2 {
        type Output = F2;
        #[inline(always)]
        fn neg(self) -> F2 {
            F2(unsafe { vnegq_f64(self.0) })
        }
    }

    #[inline(always)]
    fn m(b: bool) -> u64 {
        if b { u64::MAX } else { 0 }
    }

    impl Lanes for W2 {
        const N: usize = 2;
        type F = F2;
        type M = M2;

        #[inline(always)]
        fn splat(x: f64) -> F2 {
            F2(unsafe { vdupq_n_f64(x) })
        }
        #[inline(always)]
        fn from_fn(mut f: impl FnMut(usize) -> f64) -> F2 {
            let (a, b) = (f(0), f(1));
            F2(unsafe { vsetq_lane_f64::<1>(b, vdupq_n_f64(a)) })
        }
        #[inline(always)]
        fn load(s: &[f64]) -> F2 {
            let s = &s[..2];
            // SAFETY: `s` has two elements (checked by the slice above); unaligned f64 loads
            // are fine for vld1q.
            F2(unsafe { vld1q_f64(s.as_ptr()) })
        }
        #[inline(always)]
        fn store(v: F2, s: &mut [f64]) {
            let s = &mut s[..2];
            // SAFETY: `s` has two elements (checked by the slice above).
            unsafe { vst1q_f64(s.as_mut_ptr(), v.0) }
        }
        #[inline(always)]
        fn get(v: F2, k: usize) -> f64 {
            if k == 0 {
                unsafe { vgetq_lane_f64::<0>(v.0) }
            } else {
                unsafe { vgetq_lane_f64::<1>(v.0) }
            }
        }
        #[inline(always)]
        fn arr(v: F2) -> [f64; super::MAX_LANES] {
            unsafe { [vgetq_lane_f64::<0>(v.0), vgetq_lane_f64::<1>(v.0), 0.0, 0.0] }
        }
        #[inline(always)]
        fn marr(c: M2) -> [bool; super::MAX_LANES] {
            unsafe {
                [
                    vgetq_lane_u64::<0>(c.0) != 0,
                    vgetq_lane_u64::<1>(c.0) != 0,
                    false,
                    false,
                ]
            }
        }
        #[inline(always)]
        fn sqrt(v: F2) -> F2 {
            F2(crate::neon::sqrt(v.0))
        }
        #[inline(always)]
        fn abs(v: F2) -> F2 {
            F2(unsafe { vabsq_f64(v.0) })
        }
        #[inline(always)]
        fn fma(a: F2, b: F2, c: F2) -> F2 {
            // one rounding per lane: the same operation as `crate::fma` (f64::mul_add)
            F2(unsafe { vfmaq_f64(c.0, a.0, b.0) })
        }
        #[inline(always)]
        fn lt(a: F2, b: F2) -> M2 {
            M2(unsafe { vcltq_f64(a.0, b.0) })
        }
        #[inline(always)]
        fn le(a: F2, b: F2) -> M2 {
            M2(unsafe { vcleq_f64(a.0, b.0) })
        }
        #[inline(always)]
        fn gt(a: F2, b: F2) -> M2 {
            M2(unsafe { vcgtq_f64(a.0, b.0) })
        }
        #[inline(always)]
        fn ge(a: F2, b: F2) -> M2 {
            M2(unsafe { vcgeq_f64(a.0, b.0) })
        }
        #[inline(always)]
        fn eq(a: F2, b: F2) -> M2 {
            M2(unsafe { vceqq_f64(a.0, b.0) })
        }
        #[inline(always)]
        fn sel(c: M2, a: F2, b: F2) -> F2 {
            F2(unsafe { vbslq_f64(c.0, a.0, b.0) })
        }
        #[inline(always)]
        fn mand(a: M2, b: M2) -> M2 {
            M2(unsafe { vandq_u64(a.0, b.0) })
        }
        #[inline(always)]
        fn mor(a: M2, b: M2) -> M2 {
            M2(unsafe { vorrq_u64(a.0, b.0) })
        }
        #[inline(always)]
        fn mnot(a: M2) -> M2 {
            M2(unsafe { vreinterpretq_u64_u32(vmvnq_u32(vreinterpretq_u32_u64(a.0))) })
        }
        #[inline(always)]
        fn any(c: M2) -> bool {
            unsafe { vmaxvq_u32(vreinterpretq_u32_u64(c.0)) != 0 }
        }
        #[inline(always)]
        fn all(c: M2) -> bool {
            unsafe { vminvq_u32(vreinterpretq_u32_u64(c.0)) != 0 }
        }
        #[inline(always)]
        fn mget(c: M2, k: usize) -> bool {
            if k == 0 {
                unsafe { vgetq_lane_u64::<0>(c.0) != 0 }
            } else {
                unsafe { vgetq_lane_u64::<1>(c.0) != 0 }
            }
        }
        #[inline(always)]
        fn mfrom_fn(mut f: impl FnMut(usize) -> bool) -> M2 {
            let (a, b) = (m(f(0)), m(f(1)));
            M2(unsafe { vsetq_lane_u64::<1>(b, vdupq_n_u64(a)) })
        }
        #[inline(always)]
        fn exp(v: F2) -> F2 {
            F2(crate::neon::exp(v.0))
        }
        #[inline(always)]
        fn log(v: F2) -> F2 {
            F2(crate::neon::log(v.0))
        }
        #[inline(always)]
        fn exp_fast(v: F2) -> F2 {
            F2(crate::neon::exp_fast(v.0))
        }
        #[inline(always)]
        fn log_fast(v: F2) -> F2 {
            F2(crate::neon::log_fast(v.0))
        }
        #[inline(always)]
        fn log1p(v: F2) -> F2 {
            F2(crate::neon::log1p(v.0))
        }
        #[inline(always)]
        fn tanh(v: F2) -> F2 {
            F2(crate::neon::tanh(v.0))
        }
        #[inline(always)]
        fn atan(v: F2) -> F2 {
            F2(crate::neon::atan(v.0))
        }
    }
}

/// Portable backend of [`W2`]: two scalar lanes (targets without NEON or AVX2+FMA; x86-64
/// builds use [`x2`]). Same bits as NEON and as [`S1`] per lane.
#[cfg(not(any(
    target_arch = "aarch64",
    all(
        target_arch = "x86_64",
        target_feature = "avx2",
        target_feature = "fma"
    )
)))]
mod port2 {
    use core::ops::{Add, Div, Mul, Neg, Sub};

    use super::{Lanes, W2};

    /// Two f64 lanes.
    #[derive(Clone, Copy, Debug)]
    pub struct F2(pub(crate) [f64; 2]);
    /// Two mask lanes.
    #[derive(Clone, Copy, Debug)]
    pub struct M2(pub(crate) [bool; 2]);

    macro_rules! op {
        ($t:ident, $f:ident, $o:tt) => {
            impl $t for F2 {
                type Output = F2;
                #[inline(always)]
                fn $f(self, b: F2) -> F2 {
                    F2([self.0[0] $o b.0[0], self.0[1] $o b.0[1]])
                }
            }
        };
    }
    op!(Add, add, +);
    op!(Sub, sub, -);
    op!(Mul, mul, *);
    op!(Div, div, /);
    impl Neg for F2 {
        type Output = F2;
        #[inline(always)]
        fn neg(self) -> F2 {
            F2([-self.0[0], -self.0[1]])
        }
    }

    #[inline(always)]
    fn f1(v: F2, f: impl Fn(f64) -> f64) -> F2 {
        F2([f(v.0[0]), f(v.0[1])])
    }
    #[inline(always)]
    fn c2(a: F2, b: F2, f: impl Fn(f64, f64) -> bool) -> M2 {
        M2([f(a.0[0], b.0[0]), f(a.0[1], b.0[1])])
    }

    impl Lanes for W2 {
        const N: usize = 2;
        type F = F2;
        type M = M2;

        #[inline(always)]
        fn splat(x: f64) -> F2 {
            F2([x, x])
        }
        #[inline(always)]
        fn from_fn(mut f: impl FnMut(usize) -> f64) -> F2 {
            let a = f(0);
            F2([a, f(1)])
        }
        #[inline(always)]
        fn load(s: &[f64]) -> F2 {
            F2([s[0], s[1]])
        }
        #[inline(always)]
        fn store(v: F2, s: &mut [f64]) {
            s[..2].copy_from_slice(&v.0);
        }
        #[inline(always)]
        fn get(v: F2, k: usize) -> f64 {
            v.0[k]
        }
        #[inline(always)]
        fn arr(v: F2) -> [f64; super::MAX_LANES] {
            [v.0[0], v.0[1], 0.0, 0.0]
        }
        #[inline(always)]
        fn marr(m: M2) -> [bool; super::MAX_LANES] {
            [m.0[0], m.0[1], false, false]
        }
        #[inline(always)]
        fn sqrt(v: F2) -> F2 {
            f1(v, crate::sqrt)
        }
        #[inline(always)]
        fn abs(v: F2) -> F2 {
            f1(v, f64::abs)
        }
        #[inline(always)]
        fn fma(a: F2, b: F2, c: F2) -> F2 {
            F2([
                crate::fma(a.0[0], b.0[0], c.0[0]),
                crate::fma(a.0[1], b.0[1], c.0[1]),
            ])
        }
        #[inline(always)]
        fn lt(a: F2, b: F2) -> M2 {
            c2(a, b, |x, y| x < y)
        }
        #[inline(always)]
        fn le(a: F2, b: F2) -> M2 {
            c2(a, b, |x, y| x <= y)
        }
        #[inline(always)]
        fn gt(a: F2, b: F2) -> M2 {
            c2(a, b, |x, y| x > y)
        }
        #[inline(always)]
        fn ge(a: F2, b: F2) -> M2 {
            c2(a, b, |x, y| x >= y)
        }
        #[inline(always)]
        fn eq(a: F2, b: F2) -> M2 {
            c2(a, b, |x, y| x == y)
        }
        #[inline(always)]
        fn sel(m: M2, a: F2, b: F2) -> F2 {
            F2([
                if m.0[0] { a.0[0] } else { b.0[0] },
                if m.0[1] { a.0[1] } else { b.0[1] },
            ])
        }
        #[inline(always)]
        fn mand(a: M2, b: M2) -> M2 {
            M2([a.0[0] & b.0[0], a.0[1] & b.0[1]])
        }
        #[inline(always)]
        fn mor(a: M2, b: M2) -> M2 {
            M2([a.0[0] | b.0[0], a.0[1] | b.0[1]])
        }
        #[inline(always)]
        fn mnot(a: M2) -> M2 {
            M2([!a.0[0], !a.0[1]])
        }
        #[inline(always)]
        fn any(m: M2) -> bool {
            m.0[0] | m.0[1]
        }
        #[inline(always)]
        fn all(m: M2) -> bool {
            m.0[0] & m.0[1]
        }
        #[inline(always)]
        fn mget(m: M2, k: usize) -> bool {
            m.0[k]
        }
        #[inline(always)]
        fn mfrom_fn(mut f: impl FnMut(usize) -> bool) -> M2 {
            let a = f(0);
            M2([a, f(1)])
        }
        #[inline(always)]
        fn exp(v: F2) -> F2 {
            #[cfg(all(target_arch = "wasm32", target_feature = "relaxed-simd"))]
            if let Some(y) = crate::wasm_pair::exp::<false>(v.0) {
                return F2(y);
            }
            f1(v, crate::exp)
        }
        #[inline(always)]
        fn log(v: F2) -> F2 {
            #[cfg(all(target_arch = "wasm32", target_feature = "relaxed-simd"))]
            if let Some(y) = crate::wasm_pair::log::<false>(v.0) {
                return F2(y);
            }
            f1(v, crate::log)
        }
        #[inline(always)]
        fn exp_fast(v: F2) -> F2 {
            #[cfg(all(target_arch = "wasm32", target_feature = "relaxed-simd"))]
            if let Some(y) = crate::wasm_pair::exp::<true>(v.0) {
                return F2(y);
            }
            f1(v, crate::exp_fast)
        }
        #[inline(always)]
        fn log_fast(v: F2) -> F2 {
            #[cfg(all(target_arch = "wasm32", target_feature = "relaxed-simd"))]
            if let Some(y) = crate::wasm_pair::log::<true>(v.0) {
                return F2(y);
            }
            f1(v, crate::log_fast)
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
}

//! AArch64 NEON wrappers of the pair kernels ([`super`]): `2 x f64` / `2 x u64` registers.
//!
//! NEON is a baseline feature of every AArch64 target, so the intrinsics are always available.
//! They are safe functions on current toolchains (target_feature 1.1) and `unsafe` on older ones;
//! the `unsafe` blocks keep the MSRV building (hence `unused_unsafe` is allowed in this module).
#![allow(unused_unsafe)]
#![allow(clippy::undocumented_unsafe_blocks)]

use core::arch::aarch64::*;

use crate::common::{INF_BITS, MIN_NORMAL_BITS};

/// Two f64 lanes.
pub type F64x2 = float64x2_t;

#[derive(Clone, Copy)]
pub(super) struct V2(pub(super) float64x2_t);
#[derive(Clone, Copy)]
pub(super) struct U2(pub(super) uint64x2_t);

// SAFETY (all blocks in this module): register-only NEON intrinsics on values; NEON is baseline on
// AArch64 (no memory access, no precondition).
impl V2 {
    #[inline(always)]
    pub(super) fn splat(x: f64) -> V2 {
        V2(unsafe { vdupq_n_f64(x) })
    }
    #[inline(always)]
    pub(super) fn make(a: f64, b: f64) -> V2 {
        V2(unsafe { vsetq_lane_f64::<1>(b, vdupq_n_f64(a)) })
    }
    #[inline(always)]
    pub(super) fn l0(self) -> f64 {
        unsafe { vgetq_lane_f64::<0>(self.0) }
    }
    #[inline(always)]
    pub(super) fn l1(self) -> f64 {
        unsafe { vgetq_lane_f64::<1>(self.0) }
    }
    #[inline(always)]
    pub(super) fn bits(self) -> U2 {
        U2(unsafe { vreinterpretq_u64_f64(self.0) })
    }
    #[inline(always)]
    pub(super) fn add(self, b: V2) -> V2 {
        V2(unsafe { vaddq_f64(self.0, b.0) })
    }
    #[inline(always)]
    pub(super) fn sub(self, b: V2) -> V2 {
        V2(unsafe { vsubq_f64(self.0, b.0) })
    }
    #[inline(always)]
    pub(super) fn mul(self, b: V2) -> V2 {
        V2(unsafe { vmulq_f64(self.0, b.0) })
    }
    #[inline(always)]
    pub(super) fn div(self, b: V2) -> V2 {
        V2(unsafe { vdivq_f64(self.0, b.0) })
    }
    #[inline(always)]
    pub(super) fn neg(self) -> V2 {
        V2(unsafe { vnegq_f64(self.0) })
    }
    #[inline(always)]
    pub(super) fn sqrt(self) -> V2 {
        V2(unsafe { vsqrtq_f64(self.0) })
    }
    #[inline(always)]
    pub(super) fn gt(self, b: V2) -> U2 {
        U2(unsafe { vcgtq_f64(self.0, b.0) })
    }
    #[inline(always)]
    pub(super) fn lt(self, b: V2) -> U2 {
        U2(unsafe { vcltq_f64(self.0, b.0) })
    }
    #[inline(always)]
    pub(super) fn eq(self, b: V2) -> U2 {
        U2(unsafe { vceqq_f64(self.0, b.0) })
    }
}

/// fma(a, b, c) lane-wise (single rounding).
#[inline(always)]
pub(super) fn vfma(a: V2, b: V2, c: V2) -> V2 {
    V2(unsafe { vfmaq_f64(c.0, a.0, b.0) })
}
/// fma(-a, b, c) lane-wise.
#[inline(always)]
pub(super) fn vfnma(a: V2, b: V2, c: V2) -> V2 {
    V2(unsafe { vfmsq_f64(c.0, a.0, b.0) })
}
/// m ? a : b per lane.
#[inline(always)]
pub(super) fn sel(m: U2, a: V2, b: V2) -> V2 {
    V2(unsafe { vbslq_f64(m.0, a.0, b.0) })
}
impl U2 {
    #[inline(always)]
    pub(super) fn splat(x: u64) -> U2 {
        U2(unsafe { vdupq_n_u64(x) })
    }
    #[inline(always)]
    pub(super) fn make(a: u64, b: u64) -> U2 {
        U2(unsafe { vsetq_lane_u64::<1>(b, vdupq_n_u64(a)) })
    }
    #[inline(always)]
    pub(super) fn f(self) -> V2 {
        V2(unsafe { vreinterpretq_f64_u64(self.0) })
    }
    #[inline(always)]
    pub(super) fn l0(self) -> u64 {
        unsafe { vgetq_lane_u64::<0>(self.0) }
    }
    #[inline(always)]
    pub(super) fn l1(self) -> u64 {
        unsafe { vgetq_lane_u64::<1>(self.0) }
    }
    #[inline(always)]
    pub(super) fn and(self, b: U2) -> U2 {
        U2(unsafe { vandq_u64(self.0, b.0) })
    }
    #[inline(always)]
    pub(super) fn or(self, b: U2) -> U2 {
        U2(unsafe { vorrq_u64(self.0, b.0) })
    }
    #[inline(always)]
    pub(super) fn xor(self, b: U2) -> U2 {
        U2(unsafe { veorq_u64(self.0, b.0) })
    }
    #[inline(always)]
    pub(super) fn not(self) -> U2 {
        U2(unsafe { vreinterpretq_u64_u32(vmvnq_u32(vreinterpretq_u32_u64(self.0))) })
    }
    #[inline(always)]
    pub(super) fn add(self, b: U2) -> U2 {
        U2(unsafe { vaddq_u64(self.0, b.0) })
    }
    #[inline(always)]
    pub(super) fn sub(self, b: U2) -> U2 {
        U2(unsafe { vsubq_u64(self.0, b.0) })
    }
    #[inline(always)]
    pub(super) fn shl45(self) -> U2 {
        U2(unsafe { vshlq_n_u64::<45>(self.0) })
    }
    #[inline(always)]
    pub(super) fn shl62(self) -> U2 {
        U2(unsafe { vshlq_n_u64::<62>(self.0) })
    }
    #[inline(always)]
    pub(super) fn shr45(self) -> U2 {
        U2(unsafe { vshrq_n_u64::<45>(self.0) })
    }
    #[inline(always)]
    pub(super) fn shr52(self) -> U2 {
        U2(unsafe { vshrq_n_u64::<52>(self.0) })
    }
    /// arithmetic shift right by 52, converted to f64 (log's k)
    #[inline(always)]
    pub(super) fn sar52_to_f64(self) -> V2 {
        V2(unsafe { vcvtq_f64_s64(vshrq_n_s64::<52>(vreinterpretq_s64_u64(self.0))) })
    }
    #[inline(always)]
    pub(super) fn gt(self, b: U2) -> U2 {
        U2(unsafe { vcgtq_u64(self.0, b.0) })
    }
    #[inline(always)]
    pub(super) fn ge(self, b: U2) -> U2 {
        U2(unsafe { vcgeq_u64(self.0, b.0) })
    }
    #[inline(always)]
    pub(super) fn lt(self, b: U2) -> U2 {
        U2(unsafe { vcltq_u64(self.0, b.0) })
    }
    #[inline(always)]
    pub(super) fn eq(self, b: U2) -> U2 {
        U2(unsafe { vceqq_u64(self.0, b.0) })
    }
    #[inline(always)]
    pub(super) fn tst(self, b: U2) -> U2 {
        U2(unsafe { vtstq_u64(self.0, b.0) })
    }
    #[inline(always)]
    pub(super) fn usel(self, a: U2, b: U2) -> U2 {
        U2(unsafe { vbslq_u64(self.0, a.0, b.0) })
    }
    #[inline(always)]
    pub(super) fn any(self) -> bool {
        unsafe { vmaxvq_u32(vreinterpretq_u32_u64(self.0)) != 0 }
    }
    #[inline(always)]
    pub(super) fn all(self) -> bool {
        unsafe { vminvq_u32(vreinterpretq_u32_u64(self.0)) != 0 }
    }
}

/// Table pairs `tab[2 i], tab[2 i + 1]` for both lanes (u64 tables).
#[inline(always)]
pub(super) fn gather_pair_u64(tab: &[u64], i: U2) -> (U2, U2) {
    let i0 = i.l0() as usize;
    let i1 = i.l1() as usize;
    (
        U2::make(tab[2 * i0], tab[2 * i1]),
        U2::make(tab[2 * i0 + 1], tab[2 * i1 + 1]),
    )
}
/// `tab[4 i], tab[4 i + 1], tab[4 i + 2]` for both lanes (the log table).
#[inline(always)]
pub(super) fn gather_log(tab: &[f64], i: U2) -> (V2, V2, V2) {
    let i0 = i.l0() as usize;
    let i1 = i.l1() as usize;
    (
        V2::make(tab[4 * i0], tab[4 * i1]),
        V2::make(tab[4 * i0 + 1], tab[4 * i1 + 1]),
        V2::make(tab[4 * i0 + 2], tab[4 * i1 + 2]),
    )
}

/// `tab[2 i], tab[2 i + 1]` for both lanes (f64 tables).
#[inline(always)]
pub(super) fn gather_pair_f64(tab: &[f64], i: U2) -> (V2, V2) {
    let i0 = i.l0() as usize;
    let i1 = i.l1() as usize;
    (
        V2::make(tab[2 * i0], tab[2 * i1]),
        V2::make(tab[2 * i0 + 1], tab[2 * i1 + 1]),
    )
}

/// `(s[0], s[1])` (panics if `s` is shorter).
#[inline(always)]
pub(super) fn load2(s: &[f64]) -> V2 {
    V2::make(s[0], s[1])
}
/// Store the lanes to `s[0]`, `s[1]` (panics if `s` is shorter).
#[inline(always)]
pub(super) fn store2(v: V2, s: &mut [f64]) {
    s[0] = v.l0();
    s[1] = v.l1();
}

/// Bits of a value that is not a positive normal finite number (NaN, inf, <= 0, subnormal).
#[inline(always)]
pub(super) fn not_pos_normal(ix: U2) -> U2 {
    ix.sub(U2::splat(MIN_NORMAL_BITS))
        .ge(U2::splat(INF_BITS - MIN_NORMAL_BITS))
}
/// The same set from the sign and exponent field (`pow`'s test).
#[inline(always)]
pub(super) fn pow_bad_x(ix: U2) -> U2 {
    ix.shr52().sub(U2::splat(1)).ge(U2::splat(0x7fe))
}
/// Biased exponent of the bits `ix` (sign ignored) not in `LO..HI`.
#[inline(always)]
pub(super) fn exp_outside<const LO: u64, const HI: u64>(ix: U2) -> U2 {
    ix.shr52()
        .and(U2::splat(0x7ff))
        .sub(U2::splat(LO))
        .ge(U2::splat(HI - LO))
}

/// A named constant in both lanes.
macro_rules! c {
    ($k:expr) => {
        V2::splat($k)
    };
}
pub(super) use c;

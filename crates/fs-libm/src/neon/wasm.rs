//! WebAssembly wrappers of the pair kernels ([`super`]): `v128` as `2 x f64` / `2 x u64`, for
//! modules built with `relaxed-simd`.
//!
//! Semantics: WebAssembly core specification, "Numerics" (every `f64x2` operation used here is
//! the lane-wise IEEE operation, comparisons are ordered and give all-ones / all-zeros masks,
//! `f64x2.neg` and the bit operations are exact) and the relaxed-simd proposal:
//! `f64x2.relaxed_madd(a, b, c)` is `a b + c` with one *or* two roundings, the host's choice being
//! fixed. [`crate::fma`] has the same condition (a host that does not fuse must not get here).
//! `fma(-a, b, c)` is `relaxed_madd(neg(a), b, c)`, not `relaxed_nmadd`, whose fusion is a separate
//! choice of the host that nothing here has checked.
//!
//! Two things are written for the code the engines make of them (V8 on arm64 looked at):
//! - there are no unsigned 64-bit compares, and LLVM turns signed ones of non-negative values into
//!   unsigned ones, which it then computes lane by lane; so ordered compares of bits are `f64x2`
//!   compares (see `U2::gt`);
//! - `v128.const` becomes up to five integer instructions and a move to the vector register, a
//!   load from memory two or three; so the kernels' named constants (`c!`) are loads.

use core::arch::wasm32::*;

use crate::common::{INF_BITS, MIN_NORMAL_BITS};

/// Two f64 lanes.
pub type F64x2 = v128;

#[derive(Clone, Copy)]
pub(super) struct V2(pub(super) v128);
#[derive(Clone, Copy)]
pub(super) struct U2(pub(super) v128);

impl V2 {
    #[inline(always)]
    pub(super) fn splat(x: f64) -> V2 {
        V2(f64x2_splat(x))
    }
    #[inline(always)]
    pub(super) fn make(a: f64, b: f64) -> V2 {
        V2(f64x2(a, b))
    }
    #[inline(always)]
    pub(super) fn l0(self) -> f64 {
        f64x2_extract_lane::<0>(self.0)
    }
    #[inline(always)]
    pub(super) fn l1(self) -> f64 {
        f64x2_extract_lane::<1>(self.0)
    }
    #[inline(always)]
    pub(super) fn bits(self) -> U2 {
        U2(self.0)
    }
    #[inline(always)]
    pub(super) fn add(self, b: V2) -> V2 {
        V2(f64x2_add(self.0, b.0))
    }
    #[inline(always)]
    pub(super) fn sub(self, b: V2) -> V2 {
        V2(f64x2_sub(self.0, b.0))
    }
    #[inline(always)]
    pub(super) fn mul(self, b: V2) -> V2 {
        V2(f64x2_mul(self.0, b.0))
    }
    #[inline(always)]
    pub(super) fn div(self, b: V2) -> V2 {
        V2(f64x2_div(self.0, b.0))
    }
    #[inline(always)]
    pub(super) fn neg(self) -> V2 {
        V2(f64x2_neg(self.0))
    }
    #[inline(always)]
    pub(super) fn sqrt(self) -> V2 {
        V2(f64x2_sqrt(self.0))
    }
    #[inline(always)]
    pub(super) fn gt(self, b: V2) -> U2 {
        U2(f64x2_gt(self.0, b.0))
    }
    #[inline(always)]
    pub(super) fn lt(self, b: V2) -> U2 {
        U2(f64x2_lt(self.0, b.0))
    }
    #[inline(always)]
    pub(super) fn eq(self, b: V2) -> U2 {
        U2(f64x2_eq(self.0, b.0))
    }
}

/// fma(a, b, c) lane-wise (single rounding, see the module docs).
#[inline(always)]
pub(super) fn vfma(a: V2, b: V2, c: V2) -> V2 {
    V2(f64x2_relaxed_madd(a.0, b.0, c.0))
}
/// fma(-a, b, c) lane-wise.
#[inline(always)]
pub(super) fn vfnma(a: V2, b: V2, c: V2) -> V2 {
    V2(f64x2_relaxed_madd(f64x2_neg(a.0), b.0, c.0))
}
/// m ? a : b per lane.
#[inline(always)]
pub(super) fn sel(m: U2, a: V2, b: V2) -> V2 {
    V2(v128_bitselect(a.0, b.0, m.0))
}

impl U2 {
    #[inline(always)]
    pub(super) fn splat(x: u64) -> U2 {
        U2(u64x2_splat(x))
    }
    #[inline(always)]
    pub(super) fn f(self) -> V2 {
        V2(self.0)
    }
    #[inline(always)]
    pub(super) fn l0(self) -> u64 {
        u64x2_extract_lane::<0>(self.0)
    }
    #[inline(always)]
    pub(super) fn l1(self) -> u64 {
        u64x2_extract_lane::<1>(self.0)
    }
    #[inline(always)]
    pub(super) fn and(self, b: U2) -> U2 {
        U2(v128_and(self.0, b.0))
    }
    #[inline(always)]
    pub(super) fn or(self, b: U2) -> U2 {
        U2(v128_or(self.0, b.0))
    }
    #[inline(always)]
    pub(super) fn xor(self, b: U2) -> U2 {
        U2(v128_xor(self.0, b.0))
    }
    #[inline(always)]
    pub(super) fn not(self) -> U2 {
        U2(v128_not(self.0))
    }
    #[inline(always)]
    pub(super) fn add(self, b: U2) -> U2 {
        U2(i64x2_add(self.0, b.0))
    }
    #[inline(always)]
    pub(super) fn sub(self, b: U2) -> U2 {
        U2(i64x2_sub(self.0, b.0))
    }
    #[inline(always)]
    pub(super) fn shl45(self) -> U2 {
        U2(i64x2_shl(self.0, 45))
    }
    #[inline(always)]
    pub(super) fn shl62(self) -> U2 {
        U2(i64x2_shl(self.0, 62))
    }
    #[inline(always)]
    pub(super) fn shr45(self) -> U2 {
        U2(u64x2_shr(self.0, 45))
    }
    #[inline(always)]
    pub(super) fn shr52(self) -> U2 {
        U2(u64x2_shr(self.0, 52))
    }
    /// Arithmetic shift right by 52, converted to f64 (log's k): the shift by 20 of the high
    /// halves, which hold all of the 12-bit field, converted from i32 (exact).
    #[inline(always)]
    pub(super) fn sar52_to_f64(self) -> V2 {
        let k = i32x4_shr(self.0, 20);
        V2(f64x2_convert_low_i32x4(i32x4_shuffle::<1, 3, 1, 3>(k, k)))
    }
    // The ordered compares are `f64x2` compares of the same bits: for `a`, `b` below 2^63 and
    // `b` not a NaN pattern (all callers: absolute values and exponent fields against finite
    // constants or each other) the order of the bits is the order of the values, subnormals
    // included (WebAssembly has no flush to zero), and a NaN `a` is above every `b`.
    #[inline(always)]
    fn check(self, b: U2) {
        debug_assert!(
            (self.l0() | self.l1()) >> 63 == 0 && b.l0().max(b.l1()) <= INF_BITS,
            "pair kernel: compare outside its range"
        );
    }
    #[inline(always)]
    pub(super) fn gt(self, b: U2) -> U2 {
        self.check(b);
        U2(v128_not(f64x2_le(self.0, b.0)))
    }
    #[inline(always)]
    pub(super) fn ge(self, b: U2) -> U2 {
        self.check(b);
        U2(v128_not(f64x2_lt(self.0, b.0)))
    }
    #[inline(always)]
    pub(super) fn lt(self, b: U2) -> U2 {
        self.check(b);
        U2(f64x2_lt(self.0, b.0))
    }
    #[inline(always)]
    pub(super) fn eq(self, b: U2) -> U2 {
        U2(i64x2_eq(self.0, b.0))
    }
    #[inline(always)]
    pub(super) fn tst(self, b: U2) -> U2 {
        U2(i64x2_ne(v128_and(self.0, b.0), i64x2_splat(0)))
    }
    #[inline(always)]
    pub(super) fn usel(self, a: U2, b: U2) -> U2 {
        U2(v128_bitselect(a.0, b.0, self.0))
    }
    #[inline(always)]
    pub(super) fn any(self) -> bool {
        v128_any_true(self.0)
    }
    #[inline(always)]
    pub(super) fn all(self) -> bool {
        i64x2_all_true(self.0)
    }
}

/// `t[k]`, `t[k + 1]` in one load.
#[inline(always)]
fn row_u64(t: &[u64], k: usize) -> v128 {
    let r = &t[k..k + 2];
    // SAFETY: `r` has two u64 (16 bytes); v128.load has no alignment requirement.
    unsafe { v128_load(r.as_ptr().cast()) }
}
/// `t[k]`, `t[k + 1]` in one load.
#[inline(always)]
fn row_f64(t: &[f64], k: usize) -> v128 {
    let r = &t[k..k + 2];
    // SAFETY: `r` has two f64 (16 bytes); v128.load has no alignment requirement.
    unsafe { v128_load(r.as_ptr().cast()) }
}

/// Table pairs `tab[2 i], tab[2 i + 1]` for both lanes (u64 tables).
#[inline(always)]
pub(super) fn gather_pair_u64(tab: &[u64], i: U2) -> (U2, U2) {
    let a = row_u64(tab, 2 * i.l0() as usize);
    let b = row_u64(tab, 2 * i.l1() as usize);
    (
        U2(i64x2_shuffle::<0, 2>(a, b)),
        U2(i64x2_shuffle::<1, 3>(a, b)),
    )
}

/// `tab[4 i], tab[4 i + 1], tab[4 i + 2]` for both lanes (the log table).
#[inline(always)]
pub(super) fn gather_log(tab: &[f64], i: U2) -> (V2, V2, V2) {
    let i0 = 4 * i.l0() as usize;
    let i1 = 4 * i.l1() as usize;
    let (a, b) = (row_f64(tab, i0), row_f64(tab, i1));
    (
        V2(i64x2_shuffle::<0, 2>(a, b)),
        V2(i64x2_shuffle::<1, 3>(a, b)),
        V2(i64x2_shuffle::<0, 2>(
            row_f64(tab, i0 + 2),
            row_f64(tab, i1 + 2),
        )),
    )
}

/// `tab[2 i], tab[2 i + 1]` for both lanes (f64 tables).
#[inline(always)]
pub(super) fn gather_pair_f64(tab: &[f64], i: U2) -> (V2, V2) {
    let a = row_f64(tab, 2 * i.l0() as usize);
    let b = row_f64(tab, 2 * i.l1() as usize);
    (
        V2(i64x2_shuffle::<0, 2>(a, b)),
        V2(i64x2_shuffle::<1, 3>(a, b)),
    )
}

/// `(s[0], s[1])` (panics if `s` is shorter).
#[inline(always)]
pub(super) fn load2(s: &[f64]) -> V2 {
    V2(row_f64(s, 0))
}
/// Store the lanes to `s[0]`, `s[1]` (panics if `s` is shorter).
#[inline(always)]
pub(super) fn store2(v: V2, s: &mut [f64]) {
    let s = &mut s[..2];
    // SAFETY: `s` has two f64 (16 bytes); v128.store has no alignment requirement.
    unsafe { v128_store(s.as_mut_ptr().cast(), v.0) }
}

/// Bits of a value that is not a positive normal finite number (NaN, inf, <= 0, subnormal).
#[inline(always)]
pub(super) fn not_pos_normal(ix: U2) -> U2 {
    let lo = f64x2_ge(ix.0, u64x2_splat(MIN_NORMAL_BITS));
    U2(v128_not(v128_and(
        lo,
        f64x2_lt(ix.0, u64x2_splat(INF_BITS)),
    )))
}
/// The same set (`pow`'s test).
#[inline(always)]
pub(super) fn pow_bad_x(ix: U2) -> U2 {
    not_pos_normal(ix)
}
/// Biased exponent of the bits `ix` (sign ignored) not in `LO..HI` (`0 < LO`, `HI <= 0x7ff`):
/// `|x|` not in `[2^(LO - 1023), 2^(HI - 1023))`, NaN included.
#[inline(always)]
pub(super) fn exp_outside<const LO: u64, const HI: u64>(ix: U2) -> U2 {
    const { assert!(0 < LO && LO < HI && HI <= 0x7ff) };
    let a = f64x2_abs(ix.0);
    let lo = f64x2_ge(a, u64x2_splat(LO << 52));
    U2(v128_not(v128_and(lo, f64x2_lt(a, u64x2_splat(HI << 52)))))
}

/// A constant in both lanes, in memory.
#[repr(C, align(16))]
pub(super) struct Pair(pub(super) [f64; 2]);

/// The constant as a load that LLVM does not turn back into a `v128.const`.
#[inline(always)]
pub(super) fn konst(p: &'static Pair) -> V2 {
    // SAFETY: a volatile read of 16 initialized, 16-byte aligned bytes behind a shared reference;
    // every bit pattern is a v128.
    V2(unsafe { core::ptr::read_volatile(core::ptr::from_ref(p).cast::<v128>()) })
}

/// A named constant in both lanes.
macro_rules! c {
    ($k:expr) => {{
        static K: Pair = Pair([$k; 2]);
        konst(&K)
    }};
}
pub(super) use c;

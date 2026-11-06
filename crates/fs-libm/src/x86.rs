//! x86-64 vector kernels of exp, log, exp_fast and log_fast for the lane widths
//! [`crate::lanes::W2`] (`__m128d`) and [`crate::lanes::W4`] (`__m256d`). Every function returns,
//! per lane, exactly the bits of the scalar function of the same name, for every input:
//! - the kernels are the NEON kernels of [`crate::neon`] (= the scalar kernels) written once over
//!   the width trait [`V`]: the same IEEE operations in the same order (`fma(-a, b, c)` is
//!   `vfnmadd`, one rounding of the exact `-(a b) + c`; negation, bit operations and the integer
//!   steps are exact);
//! - when any lane needs a special path (|x| > 708 for exp, x not positive-normal-finite for log)
//!   every lane of the vector is recomputed with the scalar function (README invariant 1);
//! - the table loads use the lane's index as the scalar code does (indices are masked to the
//!   table, plain bounds-checked loads).
//!
//! The only step without a direct AVX2 instruction is log's `(tmp as i64 >> 52) as f64`; it is
//! computed exactly as `(2^52 + (k + 2048)) - (2^52 + 2048)` from the 12-bit field (both operands
//! and the difference are integers below 2^53, so the subtraction is exact).

#![allow(unsafe_code, unused_unsafe, clippy::undocumented_unsafe_blocks)]

use core::arch::x86_64::*;

use crate::common::*;
use crate::consts::*;
use crate::tables::{EXP_TAB, LOG_TAB};

// SAFETY (every `unsafe` block in this module): register-only SSE2/SSE4.2/AVX/AVX2/FMA
// intrinsics on values (the features are enabled for the whole build: this module is compiled
// only with them, see lib.rs), and unaligned stores of exactly N lanes into arrays of N elements.

/// A vector of `N` f64 lanes and its u64 view (both stored as the float register type).
pub(crate) trait V: Copy {
    /// Lane-wise u64 view.
    type U: Copy;
    const N: usize;
    fn d(x: f64) -> Self;
    fn u(x: u64) -> Self::U;
    fn add(self, b: Self) -> Self;
    fn sub(self, b: Self) -> Self;
    fn mul(self, b: Self) -> Self;
    fn neg(self) -> Self;
    /// fma(a, b, c), one rounding.
    fn fma(a: Self, b: Self, c: Self) -> Self;
    /// fma(-a, b, c), one rounding.
    fn fnma(a: Self, b: Self, c: Self) -> Self;
    /// Ordered compares as all-ones / all-zeros u64 masks.
    fn lt(self, b: Self) -> Self::U;
    fn gt(self, b: Self) -> Self::U;
    /// `m ? a : b` per lane (m a compare mask).
    fn sel(m: Self::U, a: Self, b: Self) -> Self;
    fn bits(self) -> Self::U;
    fn f(u: Self::U) -> Self;
    fn and(a: Self::U, b: Self::U) -> Self::U;
    fn or(a: Self::U, b: Self::U) -> Self::U;
    fn xor(a: Self::U, b: Self::U) -> Self::U;
    fn uadd(a: Self::U, b: Self::U) -> Self::U;
    fn usub(a: Self::U, b: Self::U) -> Self::U;
    fn shl45(a: Self::U) -> Self::U;
    fn shr45(a: Self::U) -> Self::U;
    fn shr52(a: Self::U) -> Self::U;
    /// Signed 64-bit `a > b` as a mask.
    fn sgt(a: Self::U, b: Self::U) -> Self::U;
    fn any(m: Self::U) -> bool;
    /// The u64 lanes.
    fn ul(a: Self::U) -> [u64; 4];
    fn fl(a: Self) -> [f64; 4];
    fn from_u(a: [u64; 4]) -> Self::U;
    fn from_f(a: [f64; 4]) -> Self;
}

#[derive(Clone, Copy)]
pub(crate) struct X2(pub(crate) __m128d);
#[derive(Clone, Copy)]
pub(crate) struct U2x(__m128i);
#[derive(Clone, Copy)]
pub(crate) struct X4(pub(crate) __m256d);
#[derive(Clone, Copy)]
pub(crate) struct U4x(__m256i);

impl V for X2 {
    type U = U2x;
    const N: usize = 2;
    #[inline(always)]
    fn d(x: f64) -> X2 {
        X2(unsafe { _mm_set1_pd(x) })
    }
    #[inline(always)]
    fn u(x: u64) -> U2x {
        U2x(unsafe { _mm_set1_epi64x(x as i64) })
    }
    #[inline(always)]
    fn add(self, b: X2) -> X2 {
        X2(unsafe { _mm_add_pd(self.0, b.0) })
    }
    #[inline(always)]
    fn sub(self, b: X2) -> X2 {
        X2(unsafe { _mm_sub_pd(self.0, b.0) })
    }
    #[inline(always)]
    fn mul(self, b: X2) -> X2 {
        X2(unsafe { _mm_mul_pd(self.0, b.0) })
    }
    #[inline(always)]
    fn neg(self) -> X2 {
        X2(unsafe { _mm_xor_pd(self.0, _mm_set1_pd(-0.0)) })
    }
    #[inline(always)]
    fn fma(a: X2, b: X2, c: X2) -> X2 {
        X2(unsafe { _mm_fmadd_pd(a.0, b.0, c.0) })
    }
    #[inline(always)]
    fn fnma(a: X2, b: X2, c: X2) -> X2 {
        X2(unsafe { _mm_fnmadd_pd(a.0, b.0, c.0) })
    }
    #[inline(always)]
    fn lt(self, b: X2) -> U2x {
        U2x(unsafe { _mm_castpd_si128(_mm_cmp_pd::<_CMP_LT_OQ>(self.0, b.0)) })
    }
    #[inline(always)]
    fn gt(self, b: X2) -> U2x {
        U2x(unsafe { _mm_castpd_si128(_mm_cmp_pd::<_CMP_GT_OQ>(self.0, b.0)) })
    }
    #[inline(always)]
    fn sel(m: U2x, a: X2, b: X2) -> X2 {
        X2(unsafe { _mm_blendv_pd(b.0, a.0, _mm_castsi128_pd(m.0)) })
    }
    #[inline(always)]
    fn bits(self) -> U2x {
        U2x(unsafe { _mm_castpd_si128(self.0) })
    }
    #[inline(always)]
    fn f(u: U2x) -> X2 {
        X2(unsafe { _mm_castsi128_pd(u.0) })
    }
    #[inline(always)]
    fn and(a: U2x, b: U2x) -> U2x {
        U2x(unsafe { _mm_and_si128(a.0, b.0) })
    }
    #[inline(always)]
    fn or(a: U2x, b: U2x) -> U2x {
        U2x(unsafe { _mm_or_si128(a.0, b.0) })
    }
    #[inline(always)]
    fn xor(a: U2x, b: U2x) -> U2x {
        U2x(unsafe { _mm_xor_si128(a.0, b.0) })
    }
    #[inline(always)]
    fn uadd(a: U2x, b: U2x) -> U2x {
        U2x(unsafe { _mm_add_epi64(a.0, b.0) })
    }
    #[inline(always)]
    fn usub(a: U2x, b: U2x) -> U2x {
        U2x(unsafe { _mm_sub_epi64(a.0, b.0) })
    }
    #[inline(always)]
    fn shl45(a: U2x) -> U2x {
        U2x(unsafe { _mm_slli_epi64::<45>(a.0) })
    }
    #[inline(always)]
    fn shr45(a: U2x) -> U2x {
        U2x(unsafe { _mm_srli_epi64::<45>(a.0) })
    }
    #[inline(always)]
    fn shr52(a: U2x) -> U2x {
        U2x(unsafe { _mm_srli_epi64::<52>(a.0) })
    }
    #[inline(always)]
    fn sgt(a: U2x, b: U2x) -> U2x {
        U2x(unsafe { _mm_cmpgt_epi64(a.0, b.0) })
    }
    #[inline(always)]
    fn any(m: U2x) -> bool {
        unsafe { _mm_movemask_pd(_mm_castsi128_pd(m.0)) != 0 }
    }
    #[inline(always)]
    fn ul(a: U2x) -> [u64; 4] {
        let mut r = [0u64; 2];
        unsafe { _mm_storeu_si128(r.as_mut_ptr().cast(), a.0) };
        [r[0], r[1], 0, 0]
    }
    #[inline(always)]
    fn fl(a: X2) -> [f64; 4] {
        let mut r = [0.0; 2];
        unsafe { _mm_storeu_pd(r.as_mut_ptr(), a.0) };
        [r[0], r[1], 0.0, 0.0]
    }
    #[inline(always)]
    fn from_u(a: [u64; 4]) -> U2x {
        U2x(unsafe { _mm_set_epi64x(a[1] as i64, a[0] as i64) })
    }
    #[inline(always)]
    fn from_f(a: [f64; 4]) -> X2 {
        X2(unsafe { _mm_setr_pd(a[0], a[1]) })
    }
}

impl V for X4 {
    type U = U4x;
    const N: usize = 4;
    #[inline(always)]
    fn d(x: f64) -> X4 {
        X4(unsafe { _mm256_set1_pd(x) })
    }
    #[inline(always)]
    fn u(x: u64) -> U4x {
        U4x(unsafe { _mm256_set1_epi64x(x as i64) })
    }
    #[inline(always)]
    fn add(self, b: X4) -> X4 {
        X4(unsafe { _mm256_add_pd(self.0, b.0) })
    }
    #[inline(always)]
    fn sub(self, b: X4) -> X4 {
        X4(unsafe { _mm256_sub_pd(self.0, b.0) })
    }
    #[inline(always)]
    fn mul(self, b: X4) -> X4 {
        X4(unsafe { _mm256_mul_pd(self.0, b.0) })
    }
    #[inline(always)]
    fn neg(self) -> X4 {
        X4(unsafe { _mm256_xor_pd(self.0, _mm256_set1_pd(-0.0)) })
    }
    #[inline(always)]
    fn fma(a: X4, b: X4, c: X4) -> X4 {
        X4(unsafe { _mm256_fmadd_pd(a.0, b.0, c.0) })
    }
    #[inline(always)]
    fn fnma(a: X4, b: X4, c: X4) -> X4 {
        X4(unsafe { _mm256_fnmadd_pd(a.0, b.0, c.0) })
    }
    #[inline(always)]
    fn lt(self, b: X4) -> U4x {
        U4x(unsafe { _mm256_castpd_si256(_mm256_cmp_pd::<_CMP_LT_OQ>(self.0, b.0)) })
    }
    #[inline(always)]
    fn gt(self, b: X4) -> U4x {
        U4x(unsafe { _mm256_castpd_si256(_mm256_cmp_pd::<_CMP_GT_OQ>(self.0, b.0)) })
    }
    #[inline(always)]
    fn sel(m: U4x, a: X4, b: X4) -> X4 {
        X4(unsafe { _mm256_blendv_pd(b.0, a.0, _mm256_castsi256_pd(m.0)) })
    }
    #[inline(always)]
    fn bits(self) -> U4x {
        U4x(unsafe { _mm256_castpd_si256(self.0) })
    }
    #[inline(always)]
    fn f(u: U4x) -> X4 {
        X4(unsafe { _mm256_castsi256_pd(u.0) })
    }
    #[inline(always)]
    fn and(a: U4x, b: U4x) -> U4x {
        U4x(unsafe { _mm256_and_si256(a.0, b.0) })
    }
    #[inline(always)]
    fn or(a: U4x, b: U4x) -> U4x {
        U4x(unsafe { _mm256_or_si256(a.0, b.0) })
    }
    #[inline(always)]
    fn xor(a: U4x, b: U4x) -> U4x {
        U4x(unsafe { _mm256_xor_si256(a.0, b.0) })
    }
    #[inline(always)]
    fn uadd(a: U4x, b: U4x) -> U4x {
        U4x(unsafe { _mm256_add_epi64(a.0, b.0) })
    }
    #[inline(always)]
    fn usub(a: U4x, b: U4x) -> U4x {
        U4x(unsafe { _mm256_sub_epi64(a.0, b.0) })
    }
    #[inline(always)]
    fn shl45(a: U4x) -> U4x {
        U4x(unsafe { _mm256_slli_epi64::<45>(a.0) })
    }
    #[inline(always)]
    fn shr45(a: U4x) -> U4x {
        U4x(unsafe { _mm256_srli_epi64::<45>(a.0) })
    }
    #[inline(always)]
    fn shr52(a: U4x) -> U4x {
        U4x(unsafe { _mm256_srli_epi64::<52>(a.0) })
    }
    #[inline(always)]
    fn sgt(a: U4x, b: U4x) -> U4x {
        U4x(unsafe { _mm256_cmpgt_epi64(a.0, b.0) })
    }
    #[inline(always)]
    fn any(m: U4x) -> bool {
        unsafe { _mm256_movemask_pd(_mm256_castsi256_pd(m.0)) != 0 }
    }
    #[inline(always)]
    fn ul(a: U4x) -> [u64; 4] {
        let mut r = [0u64; 4];
        unsafe { _mm256_storeu_si256(r.as_mut_ptr().cast(), a.0) };
        r
    }
    #[inline(always)]
    fn fl(a: X4) -> [f64; 4] {
        let mut r = [0.0; 4];
        unsafe { _mm256_storeu_pd(r.as_mut_ptr(), a.0) };
        r
    }
    #[inline(always)]
    fn from_u(a: [u64; 4]) -> U4x {
        U4x(unsafe { _mm256_setr_epi64x(a[0] as i64, a[1] as i64, a[2] as i64, a[3] as i64) })
    }
    #[inline(always)]
    fn from_f(a: [f64; 4]) -> X4 {
        X4(unsafe { _mm256_setr_pd(a[0], a[1], a[2], a[3]) })
    }
}

#[inline(always)]
fn d<T: V>(x: f64) -> T {
    T::d(x)
}
#[inline(always)]
fn u<T: V>(x: u64) -> T::U {
    T::u(x)
}

/// The scalar function per lane (the special path of a vector).
#[inline(always)]
fn scalar1<T: V>(f: fn(f64) -> f64, x: T) -> T {
    let a = T::fl(x);
    let mut r = [0.0; 4];
    for k in 0..T::N {
        r[k] = f(a[k]);
    }
    T::from_f(r)
}

/// `EXP_TAB[2 i]`, `EXP_TAB[2 i + 1]` per lane.
#[inline(always)]
fn gather_exp<T: V>(i: T::U) -> (T::U, T::U) {
    let ix = T::ul(i);
    let mut a = [0u64; 4];
    let mut b = [0u64; 4];
    for k in 0..T::N {
        let j = ix[k] as usize;
        a[k] = EXP_TAB[2 * j];
        b[k] = EXP_TAB[2 * j + 1];
    }
    (T::from_u(a), T::from_u(b))
}

#[inline(always)]
fn two_sum_v<T: V>(a: T, b: T) -> (T, T) {
    let s = a.add(b);
    let bb = s.sub(a);
    (s, a.sub(s.sub(bb)).add(b.sub(bb)))
}
#[inline(always)]
fn fast_two_sum_v<T: V>(a: T, b: T) -> (T, T) {
    let s = a.add(b);
    (s, a.sub(s).add(b))
}

// ------------------------------------------------------------------ exp
const EXP_LIM_BITS: u64 = crate::exp::EXP_LIM_BITS;

/// [`crate::exp::exp_dd`] per lane with `elo = 0`, `sign_bias = 0` (the NEON `exp_dd_v`).
#[inline(always)]
fn exp_dd_v<T: V>(ehi: T, elo: T) -> T {
    let low = ehi.lt(d(-512.0));
    let high = ehi.gt(d(512.0));
    let z = T::fma(ehi, d(INVLN2N), d(EXP_SHIFT));
    let ki = z.bits();
    let kd = z.sub(d(EXP_SHIFT));
    let rh = T::fnma(kd, d(LN2N_HI), ehi);
    let rl = T::fnma(kd, d(LN2N_LO), elo);
    let i = T::and(ki, u::<T>(EXP_N - 1));
    let (tailb, sb) = gather_exp::<T>(i);
    let tail = T::f(tailb);
    let off = T::or(
        T::and(low, u::<T>(600u64 << 52)),
        T::and(high, u::<T>((600u64 << 52).wrapping_neg())),
    );
    let scale = T::f(T::uadd(T::uadd(sb, T::shl45(ki)), off));
    let r2 = rh.mul(rh);
    let p = T::fma(
        r2,
        T::fma(rh, d(EXP_C3), d(EXP_C2)),
        T::fma(rh, d(EXP_C1), d(EXP_C0)),
    );
    let (th, te) = two_sum_v(rh, tail);
    let tl = T::fma(rh, rl.add(tail), r2.mul(p)).add(rl).add(te);
    let ph = scale.mul(th);
    let pe = T::fma(scale, th, ph.neg());
    let (s, se) = fast_two_sum_v(scale, ph);
    let res = s.add(se.add(pe.add(scale.mul(tl))));
    res.mul(T::sel(
        low,
        d(pow2(-600)),
        T::sel(high, d(pow2(600)), d(1.0)),
    ))
}

#[inline(always)]
fn exp_special_any<T: V>(x: T) -> bool {
    T::any(T::sgt(
        T::and(x.bits(), u::<T>(ABS_MASK)),
        u::<T>(EXP_LIM_BITS),
    ))
}

/// [`crate::exp`] per lane.
#[inline]
pub(crate) fn exp<T: V>(x: T) -> T {
    if exp_special_any(x) {
        return scalar1(crate::exp, x);
    }
    exp_dd_v(x, d(0.0))
}

/// [`crate::exp_fast`] per lane (the scalar's operations in the same order).
#[inline]
pub(crate) fn exp_fast<T: V>(x: T) -> T {
    if exp_special_any(x) {
        return scalar1(crate::exp_fast, x);
    }
    let z = T::fma(x, d(INVLN2N), d(EXP_SHIFT));
    let ki = z.bits();
    let kd = z.sub(d(EXP_SHIFT));
    let r = T::fnma(kd, d(LN2N_HI), x);
    let r = T::fnma(kd, d(LN2N_LO), r);
    let i = T::and(ki, u::<T>(EXP_N - 1));
    let (tailb, sb) = gather_exp::<T>(i);
    let scale = T::f(T::uadd(sb, T::shl45(ki)));
    let r2 = r.mul(r);
    let p = T::fma(
        r2,
        T::fma(r, d(EXP_C3), d(EXP_C2)),
        T::fma(r, d(EXP_C1), d(EXP_C0)),
    );
    let t = T::fma(r2, p, T::f(tailb).add(r));
    T::fma(scale, t, scale)
}

// ------------------------------------------------------------------ log
/// [`crate::log::log_front`] per lane.
#[inline(always)]
fn log_front_v<T: V>(ix: T::U) -> (T, T, T, T, T) {
    let tmp = T::usub(ix, u::<T>(LOG_OFF));
    let i = T::and(T::shr45(tmp), u::<T>(LOG_N - 1));
    // (tmp as i64 >> 52) as f64, exactly (module docs)
    let kb = T::xor(T::shr52(tmp), u::<T>(0x800));
    let kd = T::f(T::or(kb, u::<T>(0x4330_0000_0000_0000)))
        .sub(d(f64::from_bits(0x4330_0000_0000_0800)));
    let z = T::f(T::usub(ix, T::and(tmp, u::<T>(0xfffu64 << 52))));
    let il = T::ul(i);
    let mut invc = [0.0; 4];
    let mut lhi = [0.0; 4];
    let mut llo = [0.0; 4];
    for k in 0..T::N {
        let j = il[k] as usize;
        invc[k] = LOG_TAB[4 * j];
        lhi[k] = LOG_TAB[4 * j + 1];
        llo[k] = LOG_TAB[4 * j + 2];
    }
    (z, kd, T::from_f(invc), T::from_f(lhi), T::from_f(llo))
}

/// [`crate::log::log_dd`] per lane, high part.
#[inline(always)]
fn log_dd_hi<T: V>(ix: T::U) -> T {
    let (z, kd, invc, lhi, llo) = log_front_v::<T>(ix);
    let r = T::fma(z, invc, d(-1.0));
    let t1 = T::fma(kd, d(LN2HI_LOG), lhi);
    let t2 = t1.add(r);
    let lo1 = t1.sub(t2).add(r);
    let lo2 = T::fma(kd, d(LN2LO_LOG), llo);
    let ar = d::<T>(-0.5).mul(r);
    let ar2 = r.mul(ar);
    let ar2l = T::fma(r, ar, ar2.neg());
    let h = t2.add(ar2);
    let lo3 = t2.sub(h).add(ar2);
    let r2 = r.mul(r);
    let r2l = T::fma(r, r, r2.neg());
    let r3 = r2.mul(r);
    let r3l = T::fma(r2, r, r3.neg()).add(r2l.mul(r));
    let r4 = r2.mul(r2);
    let q = T::fma(
        r4,
        T::fma(r, d(POWLOG_A6), d(POWLOG_A5)),
        T::fma(
            r2,
            T::fma(r, d(POWLOG_A4), d(POWLOG_A3)),
            T::fma(r, d(POWLOG_A2), d(POWLOG_A1)),
        ),
    );
    let ph = r3.mul(d(POWLOG_A0));
    let pe = T::fma(r3, d(POWLOG_A0), ph.neg());
    let (h2, lo4) = two_sum_v(h, ph);
    let p = T::fma(r3, r.mul(q), pe).add(r3l.mul(d(POWLOG_A0)));
    let l = ar2l.add(p).add(lo2).add(lo1).add(lo3).add(lo4);
    h2.add(l)
}

/// [`crate::log::log_is_special`] for any lane: `ix - MIN_NORMAL >= INF - MIN_NORMAL` unsigned,
/// i.e. not `(INF - MIN_NORMAL) > ix - MIN_NORMAL` (signed compare on sign-flipped values).
#[inline(always)]
fn log_special_any<T: V>(ix: T::U) -> bool {
    let flip = u::<T>(1u64 << 63);
    let a = T::xor(T::usub(ix, u::<T>(MIN_NORMAL_BITS)), flip);
    let b = u::<T>((INF_BITS - MIN_NORMAL_BITS) ^ (1u64 << 63));
    // special iff a >= b (signed) iff !(b > a); any special iff not all lanes have b > a
    let ok = T::sgt(b, a);
    T::any(T::xor(ok, u::<T>(u64::MAX)))
}

/// [`crate::log`] per lane.
#[inline]
pub(crate) fn log<T: V>(x: T) -> T {
    let ix = x.bits();
    if log_special_any::<T>(ix) {
        return scalar1(crate::log, x);
    }
    log_dd_hi::<T>(ix)
}

/// [`crate::log_fast`] per lane (the scalar's operations in the same order).
#[inline]
pub(crate) fn log_fast<T: V>(x: T) -> T {
    let ix = x.bits();
    if log_special_any::<T>(ix) {
        return scalar1(crate::log_fast, x);
    }
    let (z, kd, invc, lhi, llo) = log_front_v::<T>(ix);
    let r = T::fma(z, invc, d(-1.0));
    let t1 = T::fma(kd, d(LN2HI_LOG), lhi);
    let hi = t1.add(r);
    let lo1 = t1.sub(hi).add(r);
    let lo2 = T::fma(kd, d(LN2LO_LOG), llo);
    let r2 = r.mul(r);
    let q = T::fma(
        r2,
        T::fma(
            r2,
            T::fma(r, d(POWLOG_A6), d(POWLOG_A5)),
            T::fma(r, d(POWLOG_A4), d(POWLOG_A3)),
        ),
        T::fma(r, d(POWLOG_A2), d(POWLOG_A1)),
    );
    let p = T::fma(r2, q, T::fma(r, d(POWLOG_A0), d(-0.5)));
    hi.add(T::fma(r2, p, lo1.add(lo2)))
}

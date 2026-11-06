//! NEON 2-lane entry points (AArch64). Every function returns, per lane, exactly the bits of the
//! scalar function of the same name, for every input:
//! - the vector kernels perform the same IEEE operations in the same order as the scalar kernels
//!   (`fma(-a, b, c)` and `vfmsq(c, a, b)` are the same single-rounding operation; negation and
//!   bit selects are exact);
//! - when any lane needs a special path (overflow/underflow, NaN/inf, huge trig arguments, atan2
//!   extremes, pow fast paths, ...) both lanes are recomputed with the scalar function;
//! - functions without a vector kernel (tan, asin, acos, asinh, acosh, atanh, cbrt, hypot, erf,
//!   erfc, fmod) evaluate the scalar function per lane.
//!
//! Every intrinsic call is inside [`V2`]/[`U2`] methods or the small helpers below. NEON is a
//! baseline feature of every AArch64 target, so the intrinsics are always available. They are
//! safe functions on current toolchains (target_feature 1.1) and `unsafe` on older ones; the
//! `unsafe` blocks keep the MSRV building (hence `unused_unsafe` is allowed in this module).
#![allow(unused_unsafe)]
#![allow(clippy::undocumented_unsafe_blocks)]

use core::arch::aarch64::*;

use crate::common::*;
use crate::consts::*;
use crate::tables::{ATAN_TAB, EXP_TAB, LOG_TAB};

/// Two f64 lanes.
pub type F64x2 = float64x2_t;

#[derive(Clone, Copy)]
struct V2(float64x2_t);
#[derive(Clone, Copy)]
struct U2(uint64x2_t);

// SAFETY (all blocks below): register-only NEON intrinsics on values; NEON is baseline on
// AArch64 (no memory access, no precondition).
impl V2 {
    #[inline(always)]
    fn splat(x: f64) -> V2 {
        V2(unsafe { vdupq_n_f64(x) })
    }
    #[inline(always)]
    fn make(a: f64, b: f64) -> V2 {
        V2(unsafe { vsetq_lane_f64::<1>(b, vdupq_n_f64(a)) })
    }
    #[inline(always)]
    fn l0(self) -> f64 {
        unsafe { vgetq_lane_f64::<0>(self.0) }
    }
    #[inline(always)]
    fn l1(self) -> f64 {
        unsafe { vgetq_lane_f64::<1>(self.0) }
    }
    #[inline(always)]
    fn bits(self) -> U2 {
        U2(unsafe { vreinterpretq_u64_f64(self.0) })
    }
    #[inline(always)]
    fn add(self, b: V2) -> V2 {
        V2(unsafe { vaddq_f64(self.0, b.0) })
    }
    #[inline(always)]
    fn sub(self, b: V2) -> V2 {
        V2(unsafe { vsubq_f64(self.0, b.0) })
    }
    #[inline(always)]
    fn mul(self, b: V2) -> V2 {
        V2(unsafe { vmulq_f64(self.0, b.0) })
    }
    #[inline(always)]
    fn div(self, b: V2) -> V2 {
        V2(unsafe { vdivq_f64(self.0, b.0) })
    }
    #[inline(always)]
    fn neg(self) -> V2 {
        V2(unsafe { vnegq_f64(self.0) })
    }
    #[inline(always)]
    fn sqrt(self) -> V2 {
        V2(unsafe { vsqrtq_f64(self.0) })
    }
    #[inline(always)]
    fn gt(self, b: V2) -> U2 {
        U2(unsafe { vcgtq_f64(self.0, b.0) })
    }
    #[inline(always)]
    fn lt(self, b: V2) -> U2 {
        U2(unsafe { vcltq_f64(self.0, b.0) })
    }
    #[inline(always)]
    fn eq(self, b: V2) -> U2 {
        U2(unsafe { vceqq_f64(self.0, b.0) })
    }
}

/// fma(a, b, c) lane-wise (single rounding).
#[inline(always)]
fn vfma(a: V2, b: V2, c: V2) -> V2 {
    V2(unsafe { vfmaq_f64(c.0, a.0, b.0) })
}
/// fma(-a, b, c) lane-wise.
#[inline(always)]
fn vfnma(a: V2, b: V2, c: V2) -> V2 {
    V2(unsafe { vfmsq_f64(c.0, a.0, b.0) })
}
/// m ? a : b per lane.
#[inline(always)]
fn sel(m: U2, a: V2, b: V2) -> V2 {
    V2(unsafe { vbslq_f64(m.0, a.0, b.0) })
}
#[inline(always)]
fn d(x: f64) -> V2 {
    V2::splat(x)
}
#[inline(always)]
fn u(x: u64) -> U2 {
    U2::splat(x)
}

impl U2 {
    #[inline(always)]
    fn splat(x: u64) -> U2 {
        U2(unsafe { vdupq_n_u64(x) })
    }
    #[inline(always)]
    fn make(a: u64, b: u64) -> U2 {
        U2(unsafe { vsetq_lane_u64::<1>(b, vdupq_n_u64(a)) })
    }
    #[inline(always)]
    fn f(self) -> V2 {
        V2(unsafe { vreinterpretq_f64_u64(self.0) })
    }
    #[inline(always)]
    fn l0(self) -> u64 {
        unsafe { vgetq_lane_u64::<0>(self.0) }
    }
    #[inline(always)]
    fn l1(self) -> u64 {
        unsafe { vgetq_lane_u64::<1>(self.0) }
    }
    #[inline(always)]
    fn and(self, b: U2) -> U2 {
        U2(unsafe { vandq_u64(self.0, b.0) })
    }
    #[inline(always)]
    fn or(self, b: U2) -> U2 {
        U2(unsafe { vorrq_u64(self.0, b.0) })
    }
    #[inline(always)]
    fn xor(self, b: U2) -> U2 {
        U2(unsafe { veorq_u64(self.0, b.0) })
    }
    #[inline(always)]
    fn not(self) -> U2 {
        U2(unsafe { vreinterpretq_u64_u32(vmvnq_u32(vreinterpretq_u32_u64(self.0))) })
    }
    #[inline(always)]
    fn add(self, b: U2) -> U2 {
        U2(unsafe { vaddq_u64(self.0, b.0) })
    }
    #[inline(always)]
    fn sub(self, b: U2) -> U2 {
        U2(unsafe { vsubq_u64(self.0, b.0) })
    }
    #[inline(always)]
    fn shl45(self) -> U2 {
        U2(unsafe { vshlq_n_u64::<45>(self.0) })
    }
    #[inline(always)]
    fn shl62(self) -> U2 {
        U2(unsafe { vshlq_n_u64::<62>(self.0) })
    }
    #[inline(always)]
    fn shr45(self) -> U2 {
        U2(unsafe { vshrq_n_u64::<45>(self.0) })
    }
    #[inline(always)]
    fn shr52(self) -> U2 {
        U2(unsafe { vshrq_n_u64::<52>(self.0) })
    }
    /// arithmetic shift right by 52, converted to f64 (log's k)
    #[inline(always)]
    fn sar52_to_f64(self) -> V2 {
        V2(unsafe { vcvtq_f64_s64(vshrq_n_s64::<52>(vreinterpretq_s64_u64(self.0))) })
    }
    #[inline(always)]
    fn gt(self, b: U2) -> U2 {
        U2(unsafe { vcgtq_u64(self.0, b.0) })
    }
    #[inline(always)]
    fn ge(self, b: U2) -> U2 {
        U2(unsafe { vcgeq_u64(self.0, b.0) })
    }
    #[inline(always)]
    fn lt(self, b: U2) -> U2 {
        U2(unsafe { vcltq_u64(self.0, b.0) })
    }
    #[inline(always)]
    fn eq(self, b: U2) -> U2 {
        U2(unsafe { vceqq_u64(self.0, b.0) })
    }
    #[inline(always)]
    fn tst(self, b: U2) -> U2 {
        U2(unsafe { vtstq_u64(self.0, b.0) })
    }
    #[inline(always)]
    fn usel(self, a: U2, b: U2) -> U2 {
        U2(unsafe { vbslq_u64(self.0, a.0, b.0) })
    }
    #[inline(always)]
    fn any(self) -> bool {
        unsafe { vmaxvq_u32(vreinterpretq_u32_u64(self.0)) != 0 }
    }
    #[inline(always)]
    fn all(self) -> bool {
        unsafe { vminvq_u32(vreinterpretq_u32_u64(self.0)) != 0 }
    }
}

#[inline(always)]
fn two_sum_v(a: V2, b: V2) -> (V2, V2) {
    let s = a.add(b);
    let bb = s.sub(a);
    (s, a.sub(s.sub(bb)).add(b.sub(bb)))
}
#[inline(always)]
fn fast_two_sum_v(a: V2, b: V2) -> (V2, V2) {
    let s = a.add(b);
    (s, a.sub(s).add(b))
}

#[inline(always)]
fn scalar1(f: fn(f64) -> f64, x: V2) -> V2 {
    V2::make(f(x.l0()), f(x.l1()))
}
#[inline(always)]
fn scalar2(f: fn(f64, f64) -> f64, x: V2, y: V2) -> V2 {
    V2::make(f(x.l0(), y.l0()), f(x.l1(), y.l1()))
}

/// Table pairs `tab[2 i], tab[2 i + 1]` for both lanes (u64 tables).
#[inline(always)]
fn gather_pair_u64(tab: &[u64], i: U2) -> (U2, U2) {
    let i0 = i.l0() as usize;
    let i1 = i.l1() as usize;
    (
        U2::make(tab[2 * i0], tab[2 * i1]),
        U2::make(tab[2 * i0 + 1], tab[2 * i1 + 1]),
    )
}

// ------------------------------------------------------------------ exp family
const EXP_LIM_BITS: u64 = 0x4086_2000_0000_0000;
const EXP2_LIM_BITS: u64 = 0x408f_f000_0000_0000;
const EXPM1_HI_BITS: u64 = 0x4046_0000_0000_0000;
const TINY54_BITS: u64 = 0x3c90_0000_0000_0000;

#[inline(always)]
fn expm1_dd_v(x: V2) -> (V2, V2) {
    let z = vfma(x, d(INVLN2N), d(EXP_SHIFT));
    let ki = z.bits();
    let kd = z.sub(d(EXP_SHIFT));
    let rh = vfnma(kd, d(LN2N_HI), x);
    let rl = kd.neg().mul(d(LN2N_LO));
    let i = ki.and(u(EXP_N - 1));
    let (tailb, sb) = gather_pair_u64(&EXP_TAB, i);
    let scale = sb.add(ki.shl45()).f();
    let tl = scale.mul(tailb.f());
    let r2 = rh.mul(rh);
    let pp = vfma(
        r2,
        vfma(r2, d(EXPM1_C4), vfma(rh, d(EXPM1_C3), d(EXPM1_C2))),
        vfma(rh, d(EXPM1_C1), d(EXPM1_C0)),
    );
    let rp = r2.mul(pp);
    let uh = rh.add(rp);
    let ul = rh.sub(uh).add(rp).add(vfma(rl, rh, rl));
    let (ah, al) = two_sum_v(scale, d(-1.0));
    let bh = scale.mul(uh);
    let bl = vfma(scale, uh, bh.neg());
    let (ch, cl) = two_sum_v(ah, bh);
    let l = vfma(tl, uh, tl).add(scale.mul(ul)).add(bl).add(al).add(cl);
    let h = ch.add(l);
    (h, ch.sub(h).add(l))
}

#[inline(always)]
fn exp_dd_v(ehi: V2, elo: V2) -> V2 {
    let low = ehi.lt(d(-512.0));
    let high = ehi.gt(d(512.0));
    let z = vfma(ehi, d(INVLN2N), d(EXP_SHIFT));
    let ki = z.bits();
    let kd = z.sub(d(EXP_SHIFT));
    let rh = vfnma(kd, d(LN2N_HI), ehi);
    let rl = vfnma(kd, d(LN2N_LO), elo);
    let i = ki.and(u(EXP_N - 1));
    let (tailb, sb) = gather_pair_u64(&EXP_TAB, i);
    let tail = tailb.f();
    let off = low
        .and(u(600u64 << 52))
        .or(high.and(u((600u64 << 52).wrapping_neg())));
    let scale = sb.add(ki.shl45()).add(off).f();
    let r2 = rh.mul(rh);
    let p = vfma(
        r2,
        vfma(rh, d(EXP_C3), d(EXP_C2)),
        vfma(rh, d(EXP_C1), d(EXP_C0)),
    );
    let (th, te) = two_sum_v(rh, tail);
    let tl = vfma(rh, rl.add(tail), r2.mul(p)).add(rl).add(te);
    let ph = scale.mul(th);
    let pe = vfma(scale, th, ph.neg());
    let (s, se) = fast_two_sum_v(scale, ph);
    let res = s.add(se.add(pe.add(scale.mul(tl))));
    res.mul(sel(low, d(pow2(-600)), sel(high, d(pow2(600)), d(1.0))))
}

#[inline(always)]
fn abs_bits(x: V2) -> U2 {
    x.bits().and(u(ABS_MASK))
}

/// e^x per lane.
#[inline]
pub fn exp(x: F64x2) -> F64x2 {
    let x = V2(x);
    if abs_bits(x).gt(u(EXP_LIM_BITS)).any() {
        return scalar1(crate::exp, x).0;
    }
    exp_lim(x.0)
}

/// [`crate::exp_lim`] per lane.
#[inline]
pub fn exp_lim(x: F64x2) -> F64x2 {
    exp_dd_v(V2(x), d(0.0)).0
}

/// [`crate::exp_fast`] per lane (the scalar's operations in the same order).
#[inline]
pub fn exp_fast(x: F64x2) -> F64x2 {
    let x = V2(x);
    if abs_bits(x).gt(u(EXP_LIM_BITS)).any() {
        return scalar1(crate::exp_fast, x).0;
    }
    exp_fast_lim(x.0)
}

/// [`crate::exp_fast_lim`] per lane.
#[inline]
pub fn exp_fast_lim(x: F64x2) -> F64x2 {
    let x = V2(x);
    let z = vfma(x, d(INVLN2N), d(EXP_SHIFT));
    let ki = z.bits();
    let kd = z.sub(d(EXP_SHIFT));
    let r = vfnma(kd, d(LN2N_HI), x);
    let r = vfnma(kd, d(LN2N_LO), r);
    let i = ki.and(u(EXP_N - 1));
    let (tailb, sb) = gather_pair_u64(&EXP_TAB, i);
    let scale = sb.add(ki.shl45()).f();
    let r2 = r.mul(r);
    let p = vfma(
        r2,
        vfma(r, d(EXP_C3), d(EXP_C2)),
        vfma(r, d(EXP_C1), d(EXP_C0)),
    );
    let t = vfma(r2, p, tailb.f().add(r));
    vfma(scale, t, scale).0
}

/// 2^x per lane.
#[inline]
pub fn exp2(x: F64x2) -> F64x2 {
    let x = V2(x);
    if abs_bits(x).gt(u(EXP2_LIM_BITS)).any() {
        return scalar1(crate::exp2, x).0;
    }
    let eh = x.mul(d(LN2_HI));
    let el = vfma(x, d(LN2_HI), eh.neg()).add(x.mul(d(LN2_LO)));
    exp_dd_v(eh, el).0
}

/// e^x - 1 per lane.
#[inline]
pub fn expm1(x: F64x2) -> F64x2 {
    let x = V2(x);
    let ax = abs_bits(x);
    if ax.gt(u(EXPM1_HI_BITS)).any() {
        return scalar1(crate::expm1, x).0;
    }
    let (h, _) = expm1_dd_v(x);
    sel(ax.lt(u(TINY54_BITS)), x, h).0
}

// ------------------------------------------------------------------ log family
#[inline(always)]
fn log_front_v(ix: U2) -> (V2, V2, V2, V2, V2) {
    let tmp = ix.sub(u(LOG_OFF));
    let i = tmp.shr45().and(u(LOG_N - 1));
    let kd = tmp.sar52_to_f64();
    let z = ix.sub(tmp.and(u(0xfffu64 << 52))).f();
    let i0 = i.l0() as usize;
    let i1 = i.l1() as usize;
    let invc = V2::make(LOG_TAB[4 * i0], LOG_TAB[4 * i1]);
    let lhi = V2::make(LOG_TAB[4 * i0 + 1], LOG_TAB[4 * i1 + 1]);
    let llo = V2::make(LOG_TAB[4 * i0 + 2], LOG_TAB[4 * i1 + 2]);
    (z, kd, invc, lhi, llo)
}

#[inline(always)]
fn log_dd_v(ix: U2) -> (V2, V2) {
    let (z, kd, invc, lhi, llo) = log_front_v(ix);
    let r = vfma(z, invc, d(-1.0));
    let t1 = vfma(kd, d(LN2HI_LOG), lhi);
    let t2 = t1.add(r);
    let lo1 = t1.sub(t2).add(r);
    let lo2 = vfma(kd, d(LN2LO_LOG), llo);
    let ar = d(-0.5).mul(r);
    let ar2 = r.mul(ar);
    let ar2l = vfma(r, ar, ar2.neg());
    let h = t2.add(ar2);
    let lo3 = t2.sub(h).add(ar2);
    let r2 = r.mul(r);
    let r2l = vfma(r, r, r2.neg());
    let r3 = r2.mul(r);
    let r3l = vfma(r2, r, r3.neg()).add(r2l.mul(r));
    let r4 = r2.mul(r2);
    let q = vfma(
        r4,
        vfma(r, d(POWLOG_A6), d(POWLOG_A5)),
        vfma(
            r2,
            vfma(r, d(POWLOG_A4), d(POWLOG_A3)),
            vfma(r, d(POWLOG_A2), d(POWLOG_A1)),
        ),
    );
    let ph = r3.mul(d(POWLOG_A0));
    let pe = vfma(r3, d(POWLOG_A0), ph.neg());
    let (h2, lo4) = two_sum_v(h, ph);
    let p = vfma(r3, r.mul(q), pe).add(r3l.mul(d(POWLOG_A0)));
    let l = ar2l.add(p).add(lo2).add(lo1).add(lo3).add(lo4);
    let y = h2.add(l);
    (y, h2.sub(y).add(l))
}

#[inline(always)]
fn log_special_mask_v(ix: U2) -> U2 {
    ix.sub(u(MIN_NORMAL_BITS)).ge(u(INF_BITS - MIN_NORMAL_BITS))
}

/// Natural logarithm per lane.
#[inline]
pub fn log(x: F64x2) -> F64x2 {
    let x = V2(x);
    let ix = x.bits();
    if log_special_mask_v(ix).any() {
        return scalar1(crate::log, x).0;
    }
    log_dd_v(ix).0.0
}

/// [`crate::log_fast`] per lane (the scalar's operations in the same order).
#[inline]
pub fn log_fast(x: F64x2) -> F64x2 {
    let x = V2(x);
    let ix = x.bits();
    if log_special_mask_v(ix).any() {
        return scalar1(crate::log_fast, x).0;
    }
    let (z, kd, invc, lhi, llo) = log_front_v(ix);
    let r = vfma(z, invc, d(-1.0));
    let t1 = vfma(kd, d(LN2HI_LOG), lhi);
    let hi = t1.add(r);
    let lo1 = t1.sub(hi).add(r);
    let lo2 = vfma(kd, d(LN2LO_LOG), llo);
    let r2 = r.mul(r);
    let q = vfma(
        r2,
        vfma(
            r2,
            vfma(r, d(POWLOG_A6), d(POWLOG_A5)),
            vfma(r, d(POWLOG_A4), d(POWLOG_A3)),
        ),
        vfma(r, d(POWLOG_A2), d(POWLOG_A1)),
    );
    let p = vfma(r2, q, vfma(r, d(POWLOG_A0), d(-0.5)));
    hi.add(vfma(r2, p, lo1.add(lo2))).0
}

/// [`crate::log_pos`] per lane.
#[inline]
pub fn log_pos(x: F64x2) -> F64x2 {
    log_dd_v(V2(x).bits()).0.0
}

#[inline(always)]
fn log_scaled_v(ix: U2, ch: f64, cl: f64) -> V2 {
    let (hi, lo) = log_dd_v(ix);
    let p = hi.mul(d(ch));
    let pl = vfma(hi, d(ch), p.neg()).add(vfma(hi, d(cl), lo.mul(d(ch))));
    p.add(pl)
}

/// Base-2 logarithm per lane.
#[inline]
pub fn log2(x: F64x2) -> F64x2 {
    let x = V2(x);
    let ix = x.bits();
    if log_special_mask_v(ix).any() {
        return scalar1(crate::log2, x).0;
    }
    log_scaled_v(ix, INVLN2_HI, INVLN2_LO).0
}

/// Base-10 logarithm per lane.
#[inline]
pub fn log10(x: F64x2) -> F64x2 {
    let x = V2(x);
    let ix = x.bits();
    if log_special_mask_v(ix).any() {
        return scalar1(crate::log10, x).0;
    }
    log_scaled_v(ix, INVLN10_HI, INVLN10_LO).0
}

const SMALL20_BITS: u64 = 0x3eb0_0000_0000_0000;
const THIRD: f64 = f64::from_bits(0x3fd5_5555_5555_5555);

/// log(1 + x) per lane.
#[inline]
pub fn log1p(x: F64x2) -> F64x2 {
    let x = V2(x);
    let ax = abs_bits(x);
    // special: not (x > -1) (includes NaN) or |x| = inf
    let bad = x.gt(d(-1.0)).not().or(ax.ge(u(INF_BITS)));
    if bad.any() {
        return scalar1(crate::log1p, x).0;
    }
    let (s, sl) = two_sum_v(d(1.0), x);
    let (hi, lo) = log_dd_v(s.bits());
    let res = hi.add(lo.add(sl.div(s)));
    let sm = vfma(x.mul(x), vfma(x, vfma(x, d(-0.25), d(THIRD)), d(-0.5)), x);
    let res = sel(ax.lt(u(SMALL20_BITS)), sm, res);
    sel(ax.lt(u(TINY54_BITS)), x, res).0
}

// ------------------------------------------------------------------ pow
#[inline(always)]
fn pow_main_v(ix: U2, y: V2) -> (V2, bool) {
    let (hi, lo) = log_dd_v(ix);
    let ehi = y.mul(hi);
    let elo = vfma(y, lo, vfma(y, hi, ehi.neg()));
    let spec = abs_bits(ehi).gt(u(EXP_LIM_BITS)).any();
    (exp_dd_v(ehi, elo), spec)
}

/// x^y per lane.
#[inline]
pub fn pow(x: F64x2, y: F64x2) -> F64x2 {
    let x = V2(x);
    let y = V2(y);
    let ix = x.bits();
    let iy = y.bits();
    let badx = ix.shr52().sub(u(1)).ge(u(0x7fe));
    let bady = iy.shr52().and(u(0x7ff)).sub(u(0x3be)).ge(u(0x43e - 0x3be));
    let fast = y
        .eq(d(2.0))
        .or(y.eq(d(1.0)))
        .or(y.eq(d(-1.0)).or(y.eq(d(0.5))));
    if badx.or(bady).or(fast).any() {
        if y.eq(d(2.0)).all() {
            return x.mul(x).0;
        }
        return scalar2(crate::pow, x, y).0;
    }
    let (res, spec) = pow_main_v(ix, y);
    if spec {
        return scalar2(crate::pow, x, y).0;
    }
    res.0
}

/// [`crate::pow_pos`] per lane.
#[inline]
pub fn pow_pos(x: F64x2, y: F64x2) -> F64x2 {
    pow_main_v(V2(x).bits(), V2(y)).0.0
}

#[inline(always)]
fn dd_mul_v(ah: V2, al: V2, bh: V2, bl: V2) -> (V2, V2) {
    let p = ah.mul(bh);
    let mut e = vfma(ah, bh, p.neg());
    e = vfma(ah, bl, e);
    e = vfma(al, bh, e);
    fast_two_sum_v(p, e)
}

/// x^n per lane (bit-identical to [`crate::powi`]).
#[inline]
pub fn powi(x: F64x2, n: i32) -> F64x2 {
    let x = V2(x);
    if n == 0 {
        return d(1.0).0;
    }
    let mut un = n.unsigned_abs();
    if !crate::pow::powi_ok(asu64(x.l0()), un) || !crate::pow::powi_ok(asu64(x.l1()), un) {
        return V2::make(crate::powi(x.l0(), n), crate::powi(x.l1(), n)).0;
    }
    let (mut bh, mut bl, mut rh, mut rl) = (x, d(0.0), d(1.0), d(0.0));
    loop {
        if un & 1 != 0 {
            (rh, rl) = dd_mul_v(rh, rl, bh, bl);
        }
        un >>= 1;
        if un == 0 {
            break;
        }
        (bh, bl) = dd_mul_v(bh, bl, bh, bl);
    }
    if n > 0 {
        return rh.0;
    }
    let q = d(1.0).div(rh);
    let rho = vfnma(q, rh, d(1.0)).sub(q.mul(rl));
    vfma(q, rho, q).0
}

/// [`crate::sqrt`] per lane.
#[inline]
pub fn sqrt(x: F64x2) -> F64x2 {
    let x = V2(x);
    sel(x.lt(d(0.0)), d(GEN_NAN), x.sqrt()).0
}

// ------------------------------------------------------------------ sin / cos
const TRIG_BIG_BITS: u64 = 0x41b0_0000_0000_0000;
const TRIG_TINY_BITS: u64 = 0x3e50_0000_0000_0000;

#[inline(always)]
fn trig_reduce_small_v(x: V2) -> (U2, V2, V2) {
    let z = vfma(x, d(TWO_OVER_PI), d(EXP_SHIFT));
    let ki = z.bits();
    let n = z.sub(d(EXP_SHIFT));
    let r1 = vfnma(n, d(PIO2_1), x);
    let w = n.mul(d(PIO2_2));
    let wl = vfma(n, d(PIO2_2), w.neg());
    let (h, e) = two_sum_v(r1, w.neg());
    let rl = e.sub(wl).sub(n.mul(d(PIO2_3)));
    (ki, h, rl)
}

#[inline(always)]
fn sin_kern_v(rh: V2, rl: V2) -> V2 {
    let z = rh.mul(rh);
    let zl = vfma(rh, rh, z.neg());
    let v = z.mul(rh);
    let vl = vfma(z, rh, v.neg()).add(zl.mul(rh));
    let z2 = z.mul(z);
    let q = vfma(
        z2,
        vfma(z2, d(SIN_S5), vfma(z, d(SIN_S4), d(SIN_S3))),
        vfma(z, d(SIN_S2), d(SIN_S1)),
    );
    let a = v.mul(d(SIN_S0));
    let ae = vfma(v, d(SIN_S0), a.neg());
    let (s, se) = fast_two_sum_v(rh, a);
    let t0 = vfma(d(-0.5).mul(z), rl, rl);
    let lo = vfma(v.mul(z), q, vl.mul(d(SIN_S0))).add(t0).add(ae).add(se);
    s.add(lo)
}

#[inline(always)]
fn cos_kern_v(rh: V2, rl: V2) -> V2 {
    let z = rh.mul(rh);
    let zl = vfma(rh, rh, z.neg());
    let hz = d(0.5).mul(z);
    let w = d(1.0).sub(hz);
    let corr = d(1.0).sub(w).sub(hz).sub(d(0.5).mul(zl));
    let z2 = z.mul(z);
    let c = vfma(
        z2,
        vfma(
            z2,
            vfma(z, d(COS_C5), d(COS_C4)),
            vfma(z, d(COS_C3), d(COS_C2)),
        ),
        vfma(z, d(COS_C1), d(COS_C0)),
    );
    let t = vfma(z2, c, corr.sub(rh.mul(rl)));
    w.add(t)
}

/// select by quadrant bit 0, flip sign by bit 1 of (n + add)
#[inline(always)]
fn quadrant(n: U2, s: V2, c: V2, cos: bool) -> V2 {
    let odd = n.tst(u(1));
    let (r, nn) = if cos {
        (sel(odd, s, c), n.add(u(1)))
    } else {
        (sel(odd, c, s), n)
    };
    let sgn = nn.and(u(2)).shl62(); // bit 1 -> sign bit
    r.bits().xor(sgn).f()
}

#[inline(always)]
fn trig_big_v(x: V2) -> U2 {
    abs_bits(x).ge(u(TRIG_BIG_BITS))
}
#[inline(always)]
fn trig_tiny_v(x: V2) -> U2 {
    abs_bits(x).lt(u(TRIG_TINY_BITS))
}

/// Sine per lane.
#[inline]
pub fn sin(x: F64x2) -> F64x2 {
    let xv = V2(x);
    if trig_big_v(xv).any() {
        return scalar1(crate::sin, xv).0;
    }
    sin_lim(x)
}

/// Cosine per lane.
#[inline]
pub fn cos(x: F64x2) -> F64x2 {
    let xv = V2(x);
    if trig_big_v(xv).any() {
        return scalar1(crate::cos, xv).0;
    }
    cos_lim(x)
}

/// [`crate::sin_lim`] per lane.
#[inline]
pub fn sin_lim(x: F64x2) -> F64x2 {
    let x = V2(x);
    let (n, rh, rl) = trig_reduce_small_v(x);
    let r = quadrant(n, sin_kern_v(rh, rl), cos_kern_v(rh, rl), false);
    sel(trig_tiny_v(x), x, r).0
}

/// [`crate::cos_lim`] per lane.
#[inline]
pub fn cos_lim(x: F64x2) -> F64x2 {
    let (n, rh, rl) = trig_reduce_small_v(V2(x));
    quadrant(n, sin_kern_v(rh, rl), cos_kern_v(rh, rl), true).0
}

/// (sin x, cos x) per lane.
#[inline]
pub fn sincos(x: F64x2) -> (F64x2, F64x2) {
    let x = V2(x);
    if trig_big_v(x).any() {
        let (s0, c0) = crate::sincos(x.l0());
        let (s1, c1) = crate::sincos(x.l1());
        return (V2::make(s0, s1).0, V2::make(c0, c1).0);
    }
    let (n, rh, rl) = trig_reduce_small_v(x);
    let sk = sin_kern_v(rh, rl);
    let ck = cos_kern_v(rh, rl);
    let s = quadrant(n, sk, ck, false);
    let c = quadrant(n, sk, ck, true);
    (sel(trig_tiny_v(x), x, s).0, c.0)
}

// ------------------------------------------------------------------ atan / atan2
const ATAN_HUGE_BITS: u64 = 0x43b0_0000_0000_0000;
const ATAN_TINY_BITS: u64 = 0x3e40_0000_0000_0000;
const ONE_BITS: u64 = 0x3ff0_0000_0000_0000;

#[inline(always)]
fn atan01_dd_v(ah: V2, al: V2) -> (V2, V2) {
    let z = vfma(ah, d(16.0), d(EXP_SHIFT));
    let j = z.bits().and(u(31));
    let c = z.sub(d(EXP_SHIFT)).mul(d(0.0625));
    let num = ah.sub(c);
    let den = vfma(ah, c, d(1.0));
    let denl = vfma(ah, c, d(1.0).sub(den)).add(al.mul(c));
    let dd = num.div(den);
    let rho = vfnma(dd, den, num).add(al.sub(dd.mul(denl)));
    let dl = rho.div(den);
    let zz = dd.mul(dd);
    let p = zz.mul(dd).mul(vfma(
        zz,
        vfma(zz, vfma(zz, d(ATAN_T3), d(ATAN_T2)), d(ATAN_T1)),
        d(ATAN_T0),
    ));
    let j0 = j.l0() as usize;
    let j1 = j.l1() as usize;
    let th = V2::make(ATAN_TAB[2 * j0], ATAN_TAB[2 * j1]);
    let tl = V2::make(ATAN_TAB[2 * j0 + 1], ATAN_TAB[2 * j1 + 1]);
    let (s, e) = fast_two_sum_v(th, dd);
    (s, tl.add(vfnma(zz, dl, dl)).add(p).add(e))
}

#[inline(always)]
fn atan_combine_v(kh: V2, kl: V2, s: V2, h: V2, l: V2) -> V2 {
    let (vh, e) = two_sum_v(kh, s.mul(h));
    vh.add(e.add(kl).add(s.mul(l)))
}

/// Arc tangent per lane.
#[inline]
pub fn atan(x: F64x2) -> F64x2 {
    let x = V2(x);
    let ix = x.bits();
    let ax = ix.and(u(ABS_MASK));
    if ax.ge(u(ATAN_HUGE_BITS)).any() {
        return scalar1(crate::atan, x).0;
    }
    let a = ax.f();
    let big = ax.gt(u(ONE_BITS));
    let ih = d(1.0).div(a);
    let il = vfnma(ih, a, d(1.0)).div(a);
    let (h, l) = atan01_dd_v(sel(big, ih, a), sel(big, il, d(0.0)));
    let r = atan_combine_v(
        sel(big, d(PIO2_HI), d(0.0)),
        sel(big, d(PIO2_LO), d(0.0)),
        sel(big, d(-1.0), d(1.0)),
        h,
        l,
    );
    let r = r.bits().xor(ix.and(u(SIGN_MASK))).f();
    sel(ax.lt(u(ATAN_TINY_BITS)), x, r).0
}

/// atan2(y, x) per lane.
#[inline]
pub fn atan2(y: F64x2, x: F64x2) -> F64x2 {
    let y = V2(y);
    let x = V2(x);
    let ix = x.bits();
    let iy = y.bits();
    let ex = ix.shr52().and(u(0x7ff));
    let ey = iy.shr52().and(u(0x7ff));
    let mut bad = ex
        .sub(u(1023 - 500))
        .ge(u(1000))
        .or(ey.sub(u(1023 - 500)).ge(u(1000)));
    let dist = ex.gt(ey).usel(ex.sub(ey), ey.sub(ex));
    bad = bad.or(dist.gt(u(60)));
    if bad.any() {
        return scalar2(crate::atan2, y, x).0;
    }
    let a = ix.and(u(ABS_MASK)).f();
    let b = iy.and(u(ABS_MASK)).f();
    let swap = b.gt(a);
    let num = sel(swap, a, b);
    let den = sel(swap, b, a);
    let t = num.div(den);
    let tl = vfnma(t, den, num).div(den);
    let (h, l) = atan01_dd_v(t, tl);
    let xneg = ix.tst(u(SIGN_MASK));
    let kh = sel(swap, d(PIO2_HI), sel(xneg, d(PI_HI), d(0.0)));
    let kl = sel(swap, d(PIO2_LO), sel(xneg, d(PI_LO), d(0.0)));
    let s = sel(swap.eq(xneg), d(1.0), d(-1.0));
    let r = atan_combine_v(kh, kl, s, h, l);
    r.bits().xor(iy.and(u(SIGN_MASK))).f().0
}

// ------------------------------------------------------------------ tanh / sinh / cosh
const HYP_TINY_BITS: u64 = 0x3e30_0000_0000_0000;
const HYP_BIG_BITS: u64 = 0x4036_0000_0000_0000;

/// Hyperbolic tangent per lane.
#[inline]
pub fn tanh(x: F64x2) -> F64x2 {
    let x = V2(x);
    let ix = x.bits();
    let ax = ix.and(u(ABS_MASK));
    if ax.gt(u(HYP_BIG_BITS)).any() {
        return scalar1(crate::tanh, x).0;
    }
    let a = ax.f();
    let (qh, ql) = expm1_dd_v(d(2.0).mul(a));
    let (dh, dl) = two_sum_v(qh, d(2.0));
    let dl = dl.add(ql);
    let t = qh.div(dh);
    let rho = vfnma(t, dh, qh).add(ql.sub(t.mul(dl)));
    let r = t.add(rho.div(dh));
    let r = r.bits().xor(ix.and(u(SIGN_MASK))).f();
    sel(ax.lt(u(HYP_TINY_BITS)), x, r).0
}

/// Hyperbolic sine per lane.
#[inline]
pub fn sinh(x: F64x2) -> F64x2 {
    let x = V2(x);
    let ix = x.bits();
    let ax = ix.and(u(ABS_MASK));
    if ax.gt(u(HYP_BIG_BITS)).any() {
        return scalar1(crate::sinh, x).0;
    }
    let a = ax.f();
    let (qh, ql) = expm1_dd_v(a);
    let (dh, dl) = two_sum_v(d(1.0), qh);
    let dl = dl.add(ql);
    let t = qh.div(dh);
    let rho = vfnma(t, dh, qh).add(ql.sub(t.mul(dl)));
    let tl = rho.div(dh);
    let (sh, e) = two_sum_v(qh, t);
    let r = d(0.5).mul(sh.add(e.add(ql).add(tl)));
    let r = r.bits().xor(ix.and(u(SIGN_MASK))).f();
    sel(ax.lt(u(HYP_TINY_BITS)), x, r).0
}

/// Hyperbolic cosine per lane.
#[inline]
pub fn cosh(x: F64x2) -> F64x2 {
    let x = V2(x);
    let ax = abs_bits(x);
    if ax.gt(u(HYP_BIG_BITS)).any() {
        return scalar1(crate::cosh, x).0;
    }
    let a = ax.f();
    let (qh, ql) = expm1_dd_v(a);
    let (eh, el) = two_sum_v(d(1.0), qh);
    let el = el.add(ql);
    let ih = d(1.0).div(eh);
    let rho = vfnma(ih, eh, d(1.0)).sub(ih.mul(el));
    let il = ih.mul(rho);
    let (s, e) = fast_two_sum_v(eh, ih);
    d(0.5).mul(s.add(e.add(el).add(il))).0
}

// ------------------------------------------------------------------ scalar per lane
macro_rules! per_lane1 {
    ($($name:ident),*) => {$(
        #[doc = concat!("[`crate::", stringify!($name), "`] per lane (scalar evaluation).")]
        #[inline]
        pub fn $name(x: F64x2) -> F64x2 {
            scalar1(crate::$name, V2(x)).0
        }
    )*};
}
macro_rules! per_lane2 {
    ($($name:ident),*) => {$(
        #[doc = concat!("[`crate::", stringify!($name), "`] per lane (scalar evaluation).")]
        #[inline]
        pub fn $name(x: F64x2, y: F64x2) -> F64x2 {
            scalar2(crate::$name, V2(x), V2(y)).0
        }
    )*};
}
per_lane1!(tan, asin, acos, asinh, acosh, atanh, cbrt, erf, erfc);
per_lane2!(hypot, fmod);

// ------------------------------------------------------------------ helpers for callers/tests
/// Builds a vector from two lanes.
#[inline]
pub fn from_lanes(a: f64, b: f64) -> F64x2 {
    V2::make(a, b).0
}

/// The two lanes of a vector.
#[inline]
pub fn to_lanes(v: F64x2) -> [f64; 2] {
    let v = V2(v);
    [v.l0(), v.l1()]
}

//! Pair (2-lane) entry points: NEON on AArch64 (this file as `crate::neon`) and `v128` in
//! WebAssembly modules with `relaxed-simd` (the same file as `crate::wasm`, lib.rs). Every function
//! returns, per lane, exactly the bits of the scalar function of the same name, for every input:
//! - the vector kernels perform the same IEEE operations in the same order as the scalar kernels
//!   (`fma(-a, b, c)` and `vfmsq(c, a, b)` are the same single-rounding operation; negation and
//!   bit selects are exact);
//! - when any lane needs a special path (overflow/underflow, NaN/inf, huge trig arguments, atan2
//!   extremes, pow fast paths, ...) both lanes are recomputed with the scalar function;
//! - functions without a vector kernel (tan, asin, acos, asinh, acosh, atanh, cbrt, hypot, erf,
//!   erfc, fmod) evaluate the scalar function per lane.
//!
//! Every intrinsic call is inside the target's wrapper module (`neon/arm.rs`, `neon/wasm.rs`): the
//! `V2`/`U2` methods and a few small helpers.

#[cfg(target_arch = "aarch64")]
#[path = "neon/arm.rs"]
mod arch;
#[cfg(target_family = "wasm")]
#[path = "neon/wasm.rs"]
mod arch;

pub use arch::F64x2;
use arch::*;

use crate::common::*;
use crate::consts::*;
use crate::tables::{ATAN_TAB, EXP_TAB, LOG_TAB};

#[inline(always)]
fn d(x: f64) -> V2 {
    V2::splat(x)
}
#[inline(always)]
fn u(x: u64) -> U2 {
    U2::splat(x)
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

// ------------------------------------------------------------------ exp family
const EXP_LIM_BITS: u64 = 0x4086_2000_0000_0000;
const EXP2_LIM_BITS: u64 = 0x408f_f000_0000_0000;
const EXPM1_HI_BITS: u64 = 0x4046_0000_0000_0000;
const TINY54_BITS: u64 = 0x3c90_0000_0000_0000;

#[inline(always)]
fn expm1_dd_v(x: V2) -> (V2, V2) {
    let z = vfma(x, c!(INVLN2N), d(EXP_SHIFT));
    let ki = z.bits();
    let kd = z.sub(d(EXP_SHIFT));
    let rh = vfnma(kd, c!(LN2N_HI), x);
    let rl = kd.neg().mul(c!(LN2N_LO));
    let i = ki.and(u(EXP_N - 1));
    let (tailb, sb) = gather_pair_u64(&EXP_TAB, i);
    let scale = sb.add(ki.shl45()).f();
    let tl = scale.mul(tailb.f());
    let r2 = rh.mul(rh);
    let pp = vfma(
        r2,
        vfma(r2, c!(EXPM1_C4), vfma(rh, c!(EXPM1_C3), c!(EXPM1_C2))),
        vfma(rh, c!(EXPM1_C1), c!(EXPM1_C0)),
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
    let z = vfma(ehi, c!(INVLN2N), d(EXP_SHIFT));
    let ki = z.bits();
    let kd = z.sub(d(EXP_SHIFT));
    let rh = vfnma(kd, c!(LN2N_HI), ehi);
    let rl = vfnma(kd, c!(LN2N_LO), elo);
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
        vfma(rh, c!(EXP_C3), c!(EXP_C2)),
        vfma(rh, c!(EXP_C1), c!(EXP_C0)),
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
    let z = vfma(x, c!(INVLN2N), d(EXP_SHIFT));
    let ki = z.bits();
    let kd = z.sub(d(EXP_SHIFT));
    let r = vfnma(kd, c!(LN2N_HI), x);
    let r = vfnma(kd, c!(LN2N_LO), r);
    let i = ki.and(u(EXP_N - 1));
    let (tailb, sb) = gather_pair_u64(&EXP_TAB, i);
    let scale = sb.add(ki.shl45()).f();
    let r2 = r.mul(r);
    let p = vfma(
        r2,
        vfma(r, c!(EXP_C3), c!(EXP_C2)),
        vfma(r, c!(EXP_C1), c!(EXP_C0)),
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
    let eh = x.mul(c!(LN2_HI));
    let el = vfma(x, c!(LN2_HI), eh.neg()).add(x.mul(c!(LN2_LO)));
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
    let (invc, lhi, llo) = gather_log(&LOG_TAB, i);
    (z, kd, invc, lhi, llo)
}

#[inline(always)]
fn log_dd_v(ix: U2) -> (V2, V2) {
    let (z, kd, invc, lhi, llo) = log_front_v(ix);
    let r = vfma(z, invc, d(-1.0));
    let t1 = vfma(kd, c!(LN2HI_LOG), lhi);
    let t2 = t1.add(r);
    let lo1 = t1.sub(t2).add(r);
    let lo2 = vfma(kd, c!(LN2LO_LOG), llo);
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
        vfma(r, c!(POWLOG_A6), c!(POWLOG_A5)),
        vfma(
            r2,
            vfma(r, c!(POWLOG_A4), c!(POWLOG_A3)),
            vfma(r, c!(POWLOG_A2), c!(POWLOG_A1)),
        ),
    );
    let ph = r3.mul(c!(POWLOG_A0));
    let pe = vfma(r3, c!(POWLOG_A0), ph.neg());
    let (h2, lo4) = two_sum_v(h, ph);
    let p = vfma(r3, r.mul(q), pe).add(r3l.mul(c!(POWLOG_A0)));
    let l = ar2l.add(p).add(lo2).add(lo1).add(lo3).add(lo4);
    let y = h2.add(l);
    (y, h2.sub(y).add(l))
}

#[inline(always)]
fn log_special_mask_v(ix: U2) -> U2 {
    not_pos_normal(ix)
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
    let t1 = vfma(kd, c!(LN2HI_LOG), lhi);
    let hi = t1.add(r);
    let lo1 = t1.sub(hi).add(r);
    let lo2 = vfma(kd, c!(LN2LO_LOG), llo);
    let r2 = r.mul(r);
    let q = vfma(
        r2,
        vfma(
            r2,
            vfma(r, c!(POWLOG_A6), c!(POWLOG_A5)),
            vfma(r, c!(POWLOG_A4), c!(POWLOG_A3)),
        ),
        vfma(r, c!(POWLOG_A2), c!(POWLOG_A1)),
    );
    let p = vfma(r2, q, vfma(r, c!(POWLOG_A0), d(-0.5)));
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
    let sm = vfma(x.mul(x), vfma(x, vfma(x, d(-0.25), c!(THIRD)), d(-0.5)), x);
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
    let badx = pow_bad_x(ix);
    let bady = exp_outside::<0x3be, 0x43e>(iy);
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
    let z = vfma(x, c!(TWO_OVER_PI), d(EXP_SHIFT));
    let ki = z.bits();
    let n = z.sub(d(EXP_SHIFT));
    let r1 = vfnma(n, c!(PIO2_1), x);
    let w = n.mul(c!(PIO2_2));
    let wl = vfma(n, c!(PIO2_2), w.neg());
    let (h, e) = two_sum_v(r1, w.neg());
    let rl = e.sub(wl).sub(n.mul(c!(PIO2_3)));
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
        vfma(z2, c!(SIN_S5), vfma(z, c!(SIN_S4), c!(SIN_S3))),
        vfma(z, c!(SIN_S2), c!(SIN_S1)),
    );
    let a = v.mul(c!(SIN_S0));
    let ae = vfma(v, c!(SIN_S0), a.neg());
    let (s, se) = fast_two_sum_v(rh, a);
    let t0 = vfma(d(-0.5).mul(z), rl, rl);
    let lo = vfma(v.mul(z), q, vl.mul(c!(SIN_S0)))
        .add(t0)
        .add(ae)
        .add(se);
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
            vfma(z, c!(COS_C5), c!(COS_C4)),
            vfma(z, c!(COS_C3), c!(COS_C2)),
        ),
        vfma(z, c!(COS_C1), c!(COS_C0)),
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
        vfma(zz, vfma(zz, c!(ATAN_T3), c!(ATAN_T2)), c!(ATAN_T1)),
        c!(ATAN_T0),
    ));
    let (th, tl) = gather_pair_f64(&ATAN_TAB, j);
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
        sel(big, c!(PIO2_HI), d(0.0)),
        sel(big, c!(PIO2_LO), d(0.0)),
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
    let mut bad = exp_outside::<523, 1523>(ix).or(exp_outside::<523, 1523>(iy));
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
    let kh = sel(swap, c!(PIO2_HI), sel(xneg, c!(PI_HI), d(0.0)));
    let kl = sel(swap, c!(PIO2_LO), sel(xneg, c!(PI_LO), d(0.0)));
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

/// The pair `(s[0], s[1])` (panics if `s` is shorter).
#[inline(always)]
pub(crate) fn from_slice(s: &[f64]) -> F64x2 {
    load2(s).0
}

/// Store the lanes to `s[0]`, `s[1]` (panics if `s` is shorter).
#[inline(always)]
pub(crate) fn to_slice(v: F64x2, s: &mut [f64]) {
    store2(V2(v), s);
}

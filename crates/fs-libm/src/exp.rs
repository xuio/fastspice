//! exp, exp2, expm1 and the exponential kernels shared with pow, sinh, cosh, tanh, erfc.
//!
//! Reduction: x = (n/N) ln2 + r, N = 128, n = round(x N / ln2) via the 0x1.8p52 shift (round to
//! nearest), |r| <= ln2/256. `r_hi = fma(-n, ln2/N hi, x)` is exact for every |x| < 746 (ln2/N hi
//! has ulp 2^-60; x - n ln2/N_hi is a multiple of min(ulp(x), 2^-60) below 2^-8, i.e. at most 52
//! bits). 2^(n/N) = 2^k 2^(i/N), i = n mod N, from the table as bits (the exponent is added as an
//! integer) times (1 + tail), tail the *relative* rounding error of the table entry.
//! exp (and pow, sinh/cosh beyond 22) keep e^r (1 + tail) - 1 as a double-double and add it to the
//! scale with one rounding ([`exp_dd`]); ncm's single-double t cost up to ~0.005 ulp.

use crate::common::*;
use crate::consts::*;
use crate::tables::EXP_TAB;

pub(crate) const EXP_LIM_BITS: u64 = 0x4086_2000_0000_0000; // 708.0
const EXP2_LIM_BITS: u64 = 0x408f_f000_0000_0000; // 1022.0
const EXPM1_HI_BITS: u64 = 0x4046_0000_0000_0000; // 44.0
pub(crate) const TINY54_BITS: u64 = 0x3c90_0000_0000_0000; // 2^-54

/// e^(x + xtail) = scale (1 + t) with scale = from_bits(sbits), n = kd. Valid where the exponent
/// of scale stays in the normal range (|x| <= 708); beyond that use [`exp_special_finish`].
/// `has_tail` is a compile-time constant at every call site.
#[inline(always)]
pub(crate) fn exp_t(x: f64, xtail: f64, has_tail: bool) -> (f64, u64, f64) {
    let z = fma(x, INVLN2N, EXP_SHIFT);
    let ki = asu64(z);
    let kd = z - EXP_SHIFT;
    let mut r = fma(-kd, LN2N_HI, x);
    r = fma(-kd, LN2N_LO, r);
    if has_tail {
        r += xtail;
    }
    let i = (ki & (EXP_N - 1)) as usize;
    let tail = asf64(EXP_TAB[2 * i]);
    let sbits = EXP_TAB[2 * i + 1].wrapping_add(ki << 45);
    let r2 = r * r;
    let p = fma(r2, fma(r, EXP_C3, EXP_C2), fma(r, EXP_C1, EXP_C0));
    (fma(r2, p, tail + r), sbits, kd)
}

/// scale (1 + t) when the exponent of scale may be out of range: kd > 0 (overflow side) or
/// kd < 0 (subnormal results, rounded once at the subnormal ulp). `extra_e2` is added to the
/// exponent (sinh/cosh use -1 to compute e^x / 2 without spurious overflow).
#[inline(never)]
pub(crate) fn exp_special_finish(t: f64, sbits: u64, kd: f64, extra_e2: i64) -> f64 {
    let mut sbits = sbits.wrapping_add((extra_e2 as u64) << 52);
    if kd > 0.0 {
        let scale = asf64(sbits.wrapping_sub(1009u64 << 52));
        return pow2(1009) * fma(scale, t, scale);
    }
    // also restores the sign bit borrowed by a negative exponent
    sbits = sbits.wrapping_add(1022u64 << 52);
    let scale = asf64(sbits);
    let mut y = fma(scale, t, scale);
    if y.abs() < 1.0 {
        // round once at 2^-52 granularity (== 2^-1074 after scaling): 1 + y as hi + lo
        let one = if y < 0.0 { -1.0 } else { 1.0 };
        let mut lo = fma(scale, t, scale - y);
        let hi = one + y;
        lo = ((one - hi) + y) + lo;
        y = (hi + lo) - one;
        if y == 0.0 {
            y = asf64(sbits & SIGN_MASK);
        }
    }
    pow2(-1022) * y
}

/// e^x - 1 as (hi, lo) with relative error ~2^-64, for |x| <= 44.
#[inline(always)]
pub(crate) fn expm1_dd(x: f64) -> (f64, f64) {
    let z = fma(x, INVLN2N, EXP_SHIFT);
    let ki = asu64(z);
    let kd = z - EXP_SHIFT;
    let rh = fma(-kd, LN2N_HI, x); // exact
    let rl = -kd * LN2N_LO;
    let i = (ki & (EXP_N - 1)) as usize;
    let tail = asf64(EXP_TAB[2 * i]);
    let scale = asf64(EXP_TAB[2 * i + 1].wrapping_add(ki << 45));
    let tl = scale * tail; // 2^(n/N) = scale + tl (+ O(2^-106))
    // u = e^(rh + rl) - 1 = uh + ul
    let r2 = rh * rh;
    let pp = fma(
        r2,
        fma(r2, EXPM1_C4, fma(rh, EXPM1_C3, EXPM1_C2)),
        fma(rh, EXPM1_C1, EXPM1_C0),
    );
    let rp = r2 * pp;
    let uh = rh + rp;
    let ul = ((rh - uh) + rp) + fma(rl, rh, rl);
    // e^x - 1 = (scale - 1) + scale*u + tl*(1 + u)
    let (ah, al) = two_sum(scale, -1.0);
    let bh = scale * uh;
    let bl = fma(scale, uh, -bh);
    let (ch, cl) = two_sum(ah, bh);
    let l = (((fma(tl, uh, tl) + scale * ul) + bl) + al) + cl;
    let h = ch + l;
    (h, (ch - h) + l)
}

/// e^(ehi + elo) for -708.39 <= ehi <= 709.8, |elo| <= 2^-40 |ehi|: scale (1 + th + tl), one final
/// rounding. Beyond +-512 the sum is formed with scale 2^+-600 (so the partial products stay
/// normal and finite) and rescaled exactly: e^-708.39 is normal, and on the high side the rescale
/// overflows exactly when the correctly rounded result does (rounding commutes with the scaling).
#[inline(always)]
pub(crate) fn exp_dd(ehi: f64, elo: f64, sign_bias: u64) -> f64 {
    let low = ehi < -512.0;
    let high = ehi > 512.0;
    let z = fma(ehi, INVLN2N, EXP_SHIFT);
    let ki = asu64(z);
    let kd = z - EXP_SHIFT;
    let rh = fma(-kd, LN2N_HI, ehi); // exact
    let rl = fma(-kd, LN2N_LO, elo); // |rl| < 2^-40
    let i = (ki & (EXP_N - 1)) as usize;
    let tail = asf64(EXP_TAB[2 * i]);
    let off = if low {
        600u64 << 52
    } else if high {
        (600u64 << 52).wrapping_neg()
    } else {
        0
    };
    let scale = asf64(
        EXP_TAB[2 * i + 1]
            .wrapping_add(ki << 45)
            .wrapping_add(sign_bias)
            .wrapping_add(off),
    );
    let r2 = rh * rh;
    let p = fma(r2, fma(rh, EXP_C3, EXP_C2), fma(rh, EXP_C1, EXP_C0));
    // e^(rh + rl) (1 + tail) - 1 = rh + tail + [rl + rh (rl + tail) + rh^2 p] (+ 2^-90)
    let (th, te) = two_sum(rh, tail);
    let tl = (fma(rh, rl + tail, r2 * p) + rl) + te;
    let ph = scale * th;
    let pe = fma(scale, th, -ph);
    let (s, se) = fast_two_sum(scale, ph);
    let res = s + (se + (pe + scale * tl));
    res * if low {
        pow2(-600)
    } else if high {
        pow2(600)
    } else {
        1.0
    }
}

// ------------------------------------------------------------------ exp
#[inline(never)]
fn exp_special(x: f64) -> f64 {
    if is_nan(x) {
        return x + x;
    }
    if x > 709.8 {
        return f64::INFINITY;
    }
    if x < -746.0 {
        return 0.0; // also exp(-inf)
    }
    if x >= -708.39 {
        return exp_dd(x, 0.0, 0); // 708 < |x|, result normal: e^-708.39 > 2^-1022
    }
    let (t, sbits, kd) = exp_t(x, 0.0, false);
    exp_special_finish(t, sbits, kd, 0)
}

/// e^x.
#[inline]
pub fn exp(x: f64) -> f64 {
    if (asu64(x) & ABS_MASK) > EXP_LIM_BITS {
        return exp_special(x);
    }
    exp_lim(x)
}

/// e^x for |x| <= 708 (no special-case checks). Inside the domain it returns exactly the bits of
/// [`exp`]; outside, the result is unspecified (but no panic).
#[inline]
pub fn exp_lim(x: f64) -> f64 {
    exp_dd(x, 0.0, 0)
}

/// e^x with a single-double reduction result (SPEC option `fs_fastexp`): the
/// ncm form `scale (1 + t)` with `t` from [`exp_t`] and one final fma, no double-double
/// correction; error <= ~0.51 ulp (vs 0.502 of [`exp`]). |x| > 708: the bits of [`exp`].
/// Deterministic like every function here (same operations on every target; [`crate::neon`]
/// has the 2-lane form).
#[inline]
pub fn exp_fast(x: f64) -> f64 {
    if (asu64(x) & ABS_MASK) > EXP_LIM_BITS {
        return exp_special(x);
    }
    exp_fast_lim(x)
}

/// [`exp_fast`] for |x| <= 708 (no special-case checks; outside the result is unspecified).
#[inline]
pub fn exp_fast_lim(x: f64) -> f64 {
    let (t, sbits, _) = exp_t(x, 0.0, false);
    let scale = asf64(sbits);
    fma(scale, t, scale)
}

// ------------------------------------------------------------------ exp2
#[inline(always)]
pub(crate) fn exp2_t(x: f64) -> (f64, u64, f64) {
    let z = x + EXP2_SHIFT;
    let ki = asu64(z);
    let kd = z - EXP2_SHIFT;
    let r = x - kd; // exact
    let i = (ki & (EXP_N - 1)) as usize;
    let tail = asf64(EXP_TAB[2 * i]);
    let sbits = EXP_TAB[2 * i + 1].wrapping_add(ki << 45);
    let r2 = r * r;
    let p = fma(r2, fma(r, EXP2_C4, EXP2_C3), fma(r, EXP2_C2, EXP2_C1));
    (fma(r2, p, fma(r, EXP2_C0, tail)), sbits, kd)
}

#[inline(never)]
fn exp2_special(x: f64) -> f64 {
    if is_nan(x) {
        return x + x;
    }
    if x >= 1024.0 {
        return f64::INFINITY;
    }
    if x < -1076.0 {
        return 0.0;
    }
    if x > 0.0 {
        return exp2_dd(x); // 1022 < x < 1024
    }
    let (t, sbits, kd) = exp2_t(x);
    exp_special_finish(t, sbits, kd, 0)
}

/// 2^x = e^(x ln2) with x ln2 as a double-double (exact product via fma), |x| < 1024.
#[inline(always)]
fn exp2_dd(x: f64) -> f64 {
    let eh = x * LN2_HI;
    let el = fma(x, LN2_HI, -eh) + x * LN2_LO;
    exp_dd(eh, el, 0)
}

/// 2^x.
#[inline]
pub fn exp2(x: f64) -> f64 {
    if (asu64(x) & ABS_MASK) > EXP2_LIM_BITS {
        return exp2_special(x);
    }
    exp2_dd(x)
}

// ------------------------------------------------------------------ expm1
#[inline(never)]
fn expm1_special(x: f64) -> f64 {
    if is_nan(x) {
        return x + x;
    }
    if x < 0.0 {
        return -1.0; // x < -44: e^x < 2^-63, rounds to -1
    }
    exp(x) // x > 44: e^x > 2^63, the -1 is below half an ulp
}

/// e^x - 1.
#[inline]
pub fn expm1(x: f64) -> f64 {
    let ax = asu64(x) & ABS_MASK;
    if ax > EXPM1_HI_BITS {
        return expm1_special(x);
    }
    if ax < TINY54_BITS {
        return x;
    }
    expm1_dd(x).0
}

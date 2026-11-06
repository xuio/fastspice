//! atan, atan2, asin, acos.
//!
//! All reduce to atan(a), a = ah + al in [0, 1] (al the rounding error of a quotient), then
//! atan(a) = atan(c) + atan(d), c = j/16 nearest to a, d = (a - c)/(1 + a c) as a double-double
//! (|d| <= 1/32), atan(c) from a table as hi + lo. The result is K + s atan(a) with
//! K in {0, pi/2, pi}, s = +-1, summed with an exact two_sum so a single final rounding remains.
//! asin(x) = atan2(x, sqrt(1 - x^2)) and acos(x) = atan2(sqrt(1 - x^2), x) with the square root
//! carried as a double-double into the same core.

use crate::common::*;
use crate::consts::*;
use crate::tables::ATAN_TAB;

const ATAN_TINY_BITS: u64 = 0x3e40_0000_0000_0000; // 2^-27: atan(x) = x
pub(crate) const ATAN_HUGE_BITS: u64 = 0x43b0_0000_0000_0000; // 2^60: atan(x) = +-pi/2
pub(crate) const ONE_BITS: u64 = 0x3ff0_0000_0000_0000;

/// atan(ah + al) as (hi, lo) for ah in [0, 1].
#[inline(always)]
pub(crate) fn atan01_dd(ah: f64, al: f64) -> (f64, f64) {
    let z = fma(ah, 16.0, EXP_SHIFT);
    let j = (asu64(z) & 31) as usize;
    let c = (z - EXP_SHIFT) * 0.0625;
    let num = ah - c; // exact (Sterbenz)
    let den = fma(ah, c, 1.0);
    let denl = fma(ah, c, 1.0 - den) + al * c;
    let d = num / den;
    let rho = fma(-d, den, num) + (al - d * denl);
    let dl = rho / den;
    let zz = d * d;
    let p = (zz * d) * fma(zz, fma(zz, fma(zz, ATAN_T3, ATAN_T2), ATAN_T1), ATAN_T0);
    // j <= 16: ah <= 1
    let (s, e) = fast_two_sum(ATAN_TAB[2 * j], d); // |atan(c)| >= |d| or c = 0
    let lo = ((ATAN_TAB[2 * j + 1] + fma(-zz, dl, dl)) + p) + e;
    (s, lo)
}

/// K + s (h + l), one rounding.
#[inline(always)]
pub(crate) fn atan_combine(kh: f64, kl: f64, s: f64, h: f64, l: f64) -> f64 {
    let (vh, e) = two_sum(kh, s * h);
    vh + ((e + kl) + s * l)
}

#[inline(never)]
fn atan_special(x: f64) -> f64 {
    if is_nan(x) {
        return x + x;
    }
    if asu64(x) >> 63 != 0 {
        -PIO2_HI
    } else {
        PIO2_HI
    } // |x| >= 2^60
}

/// Arc tangent.
#[inline]
pub fn atan(x: f64) -> f64 {
    let ix = asu64(x);
    let ax = ix & ABS_MASK;
    if ax < ATAN_TINY_BITS {
        return x;
    }
    if ax >= ATAN_HUGE_BITS {
        return atan_special(x);
    }
    let a = asf64(ax);
    let big = ax > ONE_BITS;
    let ih = 1.0 / a;
    let il = fma(-ih, a, 1.0) / a;
    let (h, l) = atan01_dd(if big { ih } else { a }, if big { il } else { 0.0 });
    let r = atan_combine(
        if big { PIO2_HI } else { 0.0 },
        if big { PIO2_LO } else { 0.0 },
        if big { -1.0 } else { 1.0 },
        h,
        l,
    );
    if ix >> 63 != 0 { -r } else { r }
}

/// atan2 of |y| = bh + bl, |x| = ah + al (both positive, double-doubles, quotients within
/// range), xneg the sign of x; returns the non-negative angle.
#[inline(always)]
fn atan2_core(bh: f64, bl: f64, ah: f64, al: f64, xneg: bool) -> f64 {
    let swap = bh > ah;
    let (nh, nl, dh, dl) = if swap {
        (ah, al, bh, bl)
    } else {
        (bh, bl, ah, al)
    };
    let t = nh / dh;
    let tl = (fma(-t, dh, nh) + (nl - t * dl)) / dh;
    let (h, l) = atan01_dd(t, tl);
    let kh = if swap {
        PIO2_HI
    } else if xneg {
        PI_HI
    } else {
        0.0
    };
    let kl = if swap {
        PIO2_LO
    } else if xneg {
        PI_LO
    } else {
        0.0
    };
    let s = if swap == xneg { 1.0 } else { -1.0 };
    atan_combine(kh, kl, s, h, l)
}

/// finite, nonzero, both within 2^+-500 and exponents at most 60 apart
#[inline(always)]
pub(crate) fn atan2_main(y: f64, x: f64) -> f64 {
    let ix = asu64(x);
    let iy = asu64(y);
    let a = asf64(ix & ABS_MASK);
    let b = asf64(iy & ABS_MASK);
    let swap = b > a;
    let num = if swap { a } else { b };
    let den = if swap { b } else { a };
    let t = num / den;
    let tl = fma(-t, den, num) / den;
    let (h, l) = atan01_dd(t, tl);
    let xneg = ix >> 63 != 0;
    let kh = if swap {
        PIO2_HI
    } else if xneg {
        PI_HI
    } else {
        0.0
    };
    let kl = if swap {
        PIO2_LO
    } else if xneg {
        PI_LO
    } else {
        0.0
    };
    let s = if swap == xneg { 1.0 } else { -1.0 };
    let r = atan_combine(kh, kl, s, h, l);
    if iy >> 63 != 0 { -r } else { r }
}

#[inline(always)]
pub(crate) fn atan2_is_main(ix: u64, iy: u64) -> bool {
    let ex = (ix >> 52) & 0x7ff;
    let ey = (iy >> 52) & 0x7ff;
    let d = ex.abs_diff(ey);
    ex.wrapping_sub(1023 - 500) < 1000 && ey.wrapping_sub(1023 - 500) < 1000 && d <= 60
}

#[inline(never)]
fn atan2_special(y: f64, x: f64) -> f64 {
    let ix = asu64(x);
    let iy = asu64(y);
    let ax = ix & ABS_MASK;
    let ay = iy & ABS_MASK;
    let xneg = ix >> 63 != 0;
    let yneg = iy >> 63 != 0;
    if is_nan(x) || is_nan(y) {
        return nan2(y, x); // first argument first
    }
    let r = if ay == 0 {
        // atan2(+-0, x)
        if xneg { PI_HI } else { 0.0 }
    } else if ax == 0 {
        // atan2(y != 0, +-0)
        PIO2_HI
    } else if ax == INF_BITS {
        if ay == INF_BITS {
            if xneg { P3IO4_HI } else { PIO4_HI }
        } else if xneg {
            PI_HI
        } else {
            0.0
        }
    } else if ay == INF_BITS {
        PIO2_HI
    } else {
        let ex = ax >> 52;
        let ey = ay >> 52;
        if ex > ey + 60 || ey > ex + 60 {
            // |atan(t)| = t to full precision; t may underflow
            let a = asf64(ax);
            let b = asf64(ay);
            let swap = b > a;
            let t = if swap { a / b } else { b / a };
            let kh = if swap {
                PIO2_HI
            } else if xneg {
                PI_HI
            } else {
                0.0
            };
            let kl = if swap {
                PIO2_LO
            } else if xneg {
                PI_LO
            } else {
                0.0
            };
            let s = if swap == xneg { 1.0 } else { -1.0 };
            if kh == 0.0 {
                t
            } else {
                atan_combine(kh, kl, s, t, 0.0)
            }
        } else {
            // exponent fields within 60 but outside 2^+-500 (or subnormal): scale the larger to
            // [2^-52, 2) by 2^k = p1 p2 (both normal, products exact); the scaled pair is either a
            // main-path pair or has exponents more than 60 apart (no further scaling)
            let k = 1023 - (if ex > ey { ex } else { ey }) as i32;
            let p1 = asf64(((1023 + k / 2) as u64) << 52);
            let p2 = asf64(((1023 + k - k / 2) as u64) << 52);
            return atan2(y * p1 * p2, x * p1 * p2);
        }
    };
    if yneg { -r } else { r }
}

/// atan2(y, x): the angle of (x, y) in [-pi, pi], with C17 Annex F special cases.
#[inline]
pub fn atan2(y: f64, x: f64) -> f64 {
    if !atan2_is_main(asu64(x), asu64(y)) {
        return atan2_special(y, x);
    }
    atan2_main(y, x)
}

// ------------------------------------------------------------------ asin / acos
const HALF_BITS: u64 = 0x3fe0_0000_0000_0000;
const ASIN_TINY_BITS: u64 = 0x3e50_0000_0000_0000; // 2^-26: asin(x) = x

/// sqrt(1 - x^2) as a double-double for |x| < 1 (a = |x|).
#[inline(always)]
fn sqrt1mx2(a: f64) -> (f64, f64) {
    let (dh, dl) = if asu64(a) >= HALF_BITS {
        // 1 - a^2 = (1 - a)(1 + a), 1 - a exact (Sterbenz)
        let u = 1.0 - a;
        let (vh, vl) = two_sum(1.0, a);
        let ph = u * vh;
        let pl = fma(u, vh, -ph) + u * vl;
        fast_two_sum(ph, pl)
    } else {
        let p = a * a;
        let pl = fma(a, a, -p);
        let (sh, sl) = two_sum(1.0, -p);
        fast_two_sum(sh, sl - pl)
    };
    let sh = dh.sqrt();
    let sl = (fma(-sh, sh, dh) + dl) / (2.0 * sh);
    (sh, sl)
}

#[inline(never)]
fn asin_special(x: f64) -> f64 {
    if is_nan(x) {
        return x + x;
    }
    let ax = asu64(x) & ABS_MASK;
    if ax == ONE_BITS {
        return if x < 0.0 { -PIO2_HI } else { PIO2_HI };
    }
    GEN_NAN // |x| > 1
}

/// Arc sine.
#[inline]
pub fn asin(x: f64) -> f64 {
    let ix = asu64(x);
    let ax = ix & ABS_MASK;
    if ax >= ONE_BITS {
        return asin_special(x);
    }
    if ax < ASIN_TINY_BITS {
        return x;
    }
    let a = asf64(ax);
    let (sh, sl) = sqrt1mx2(a);
    let r = atan2_core(a, 0.0, sh, sl, false);
    if ix >> 63 != 0 { -r } else { r }
}

#[inline(never)]
fn acos_special(x: f64) -> f64 {
    if is_nan(x) {
        return x + x;
    }
    if x == 1.0 {
        return 0.0;
    }
    if x == -1.0 {
        return PI_HI;
    }
    GEN_NAN // |x| > 1
}

/// Arc cosine.
#[inline]
pub fn acos(x: f64) -> f64 {
    let ix = asu64(x);
    let ax = ix & ABS_MASK;
    if ax >= ONE_BITS {
        return acos_special(x);
    }
    if ax < ASIN_TINY_BITS {
        // acos(x) = pi/2 - x - x^3/6 - ...; for |x| < 2^-26 the cubic term is below 2^-80 and
        // the rounding of (PIO2_LO - x) below 2^-80, against ulp(pi/2) = 2^-52
        return PIO2_HI + (PIO2_LO - x);
    }
    let a = asf64(ax);
    let (sh, sl) = sqrt1mx2(a);
    atan2_core(sh, sl, a, 0.0, ix >> 63 != 0)
}

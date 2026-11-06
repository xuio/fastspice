//! pow, pow_pos, powi, sqrt.
//!
//! pow(x, y) = exp(y log x) with log x as a double-double (relative error ~2^-72, `log_dd`) and
//! y log x as ehi + elo (exact product via fma). The exp step (`exp_dd`) keeps
//! e^(ehi + elo) - 1 as a double-double (reduction remainder, table tail and cross terms) and adds
//! it to the table scale with one final rounding (ncm: single-double t and a ~2^-68 log, 0.515 ulp
//! on the full reference set; now 0.503). Exact fast paths: y = 2 -> x*x, y = 1 -> x,
//! y = -1 -> 1/x, y = 0.5 -> sqrt(x) (with pow's -0/-inf rules), y = 0 -> 1; each returns the
//! correctly rounded result, which the general path would also return in all but pathological
//! cases.

use crate::common::*;
use crate::exp::{EXP_LIM_BITS, exp_dd, exp_special_finish, exp_t};
use crate::log::{log_dd, prenormalize};

/// 0: not an integer, 1: odd integer, 2: even integer (iy finite).
#[inline(always)]
pub(crate) fn checkint(iy: u64) -> u32 {
    let e = ((iy >> 52) & 0x7ff) as i32;
    if e < 0x3ff {
        return 0;
    }
    if e > 0x3ff + 52 {
        return 2;
    }
    let sh = (0x3ff + 52 - e) as u32;
    if iy & ((1u64 << sh) - 1) != 0 {
        return 0;
    }
    if iy & (1u64 << sh) != 0 {
        return 1;
    }
    2
}

#[inline(never)]
fn pow_exp_special(x: f64, xtail: f64, sign_bias: u64) -> f64 {
    let sign = if sign_bias != 0 { -1.0 } else { 1.0 };
    if x > 709.8 {
        return sign * f64::INFINITY;
    }
    if x < -746.0 {
        return sign * 0.0;
    }
    if x >= -708.39 {
        return exp_dd(x, xtail, sign_bias); // 708 < |x|, result normal
    }
    let (t, sbits, kd) = exp_t(x, xtail, true);
    exp_special_finish(t, sbits.wrapping_add(sign_bias), kd, 0)
}

/// |x|^y for positive normal x (bits ix, possibly pre-normalized), sign from sign_bias.
#[inline(always)]
fn pow_main(ix: u64, y: f64, sign_bias: u64) -> f64 {
    let (hi, lo) = log_dd(ix);
    let ehi = y * hi;
    let elo = fma(y, lo, fma(y, hi, -ehi));
    if (asu64(ehi) & ABS_MASK) > EXP_LIM_BITS {
        return pow_exp_special(ehi, elo, sign_bias);
    }
    exp_dd(ehi, elo, sign_bias)
}

#[inline(never)]
fn pow_special(x: f64, y: f64) -> f64 {
    let mut ix = asu64(x);
    let iy = asu64(y);
    let mut x = x;
    let mut sign_bias = 0u64;
    if x == 1.0 {
        return 1.0; // even for y = NaN
    }
    if is_nan(x) || is_nan(y) {
        return nan2(x, y);
    }
    if (iy & ABS_MASK) == INF_BITS {
        // y = +-inf
        let ax = x.abs();
        if ax == 1.0 {
            return 1.0;
        }
        return if (ax < 1.0) == (y < 0.0) {
            f64::INFINITY
        } else {
            0.0
        };
    }
    let yint = checkint(iy);
    if (ix & ABS_MASK) == 0 || (ix & ABS_MASK) == INF_BITS {
        // x = +-0, +-inf
        let mut x2 = x * x;
        if (ix >> 63) != 0 && yint == 1 {
            x2 = -x2;
        }
        return if (iy >> 63) != 0 { 1.0 / x2 } else { x2 };
    }
    if (ix >> 63) != 0 {
        // finite x < 0
        if yint == 0 {
            return GEN_NAN;
        }
        if yint == 1 {
            sign_bias = SIGN_MASK;
        }
        ix &= ABS_MASK;
        x = -x;
    }
    let ay = iy & ABS_MASK;
    if ay < 0x3be0_0000_0000_0000 {
        // |y| < 2^-65: |y log x| < 2^-55
        return 1.0;
    }
    if ay >= 0x43e0_0000_0000_0000 {
        // |y| >= 2^63 (even integer)
        if x == 1.0 {
            return 1.0;
        }
        return if (x < 1.0) == (y > 0.0) {
            0.0
        } else {
            f64::INFINITY
        };
    }
    if ix < MIN_NORMAL_BITS {
        ix = prenormalize(x); // subnormal x
    }
    pow_main(ix, y, sign_bias)
}

#[inline(always)]
pub(crate) fn pow_fast_y(y: f64) -> bool {
    y == 2.0 || y == 1.0 || y == -1.0 || y == 0.5 || y == 0.0
}

#[inline(never)]
fn pow_fast(x: f64, y: f64) -> f64 {
    if y == 2.0 {
        return x * x;
    }
    if y == 1.0 {
        return x;
    }
    if y == -1.0 {
        return 1.0 / x;
    }
    if y == 0.0 {
        return 1.0;
    }
    // y == 0.5
    if x == 0.0 {
        return 0.0; // pow(-0, 0.5) = +0
    }
    if x == f64::NEG_INFINITY {
        return f64::INFINITY;
    }
    if x < 0.0 {
        return GEN_NAN;
    }
    x.sqrt()
}

#[inline(always)]
pub(crate) fn pow_is_special(ix: u64, iy: u64) -> bool {
    (ix >> 52).wrapping_sub(1) >= 0x7fe || ((iy >> 52) & 0x7ff).wrapping_sub(0x3be) >= 0x43e - 0x3be
}

/// x^y with C17 Annex F special cases.
#[inline]
pub fn pow(x: f64, y: f64) -> f64 {
    if pow_fast_y(y) {
        return pow_fast(x, y);
    }
    let ix = asu64(x);
    let iy = asu64(y);
    if pow_is_special(ix, iy) {
        return pow_special(x, y);
    }
    pow_main(ix, y, 0)
}

/// x^y for x positive normal finite, y finite with 2^-65 <= |y| < 2^63, y not in
/// {0, 0.5, 1, 2, -1} and |y log x| <= 708 (no special-case checks). Inside the domain it returns
/// exactly the bits of [`pow`]; outside, the result is unspecified (but no panic).
#[inline]
pub fn pow_pos(x: f64, y: f64) -> f64 {
    let (hi, lo) = log_dd(asu64(x));
    let ehi = y * hi;
    let elo = fma(y, lo, fma(y, hi, -ehi));
    exp_dd(ehi, elo, 0)
}

// ------------------------------------------------------------------ powi
#[inline(always)]
pub(crate) fn dd_mul(ah: f64, al: f64, bh: f64, bl: f64) -> (f64, f64) {
    let p = ah * bh;
    let mut e = fma(ah, bh, -p);
    e = fma(ah, bl, e);
    e = fma(al, bh, e);
    fast_two_sum(p, e)
}

#[inline(always)]
pub(crate) fn powi_ok(ix: u64, un: u32) -> bool {
    let ax = ix & ABS_MASK;
    let e = (ax >> 52) as i32 - 1023;
    let ae = e.unsigned_abs() + 1;
    (ax >> 52) != 0 && ax < INF_BITS && (un as u64) * (ae as u64) <= 960
}

/// x^n by binary powering in double-double (~0.5 ulp). A different function from
/// `pow(x, n as f64)`: NOT bit-identical to it. Falls back to [`pow`] when |n| (|e_x| + 1) > 960
/// or x is zero, subnormal, infinite or NaN.
#[inline]
pub fn powi(x: f64, n: i32) -> f64 {
    if n == 0 {
        return 1.0;
    }
    let mut un = n.unsigned_abs();
    if !powi_ok(asu64(x), un) {
        return pow(x, n as f64);
    }
    let (mut bh, mut bl, mut rh, mut rl) = (x, 0.0, 1.0, 0.0);
    loop {
        if un & 1 != 0 {
            (rh, rl) = dd_mul(rh, rl, bh, bl);
        }
        un >>= 1;
        if un == 0 {
            break;
        }
        (bh, bl) = dd_mul(bh, bl, bh, bl);
    }
    if n > 0 {
        return rh;
    }
    let q = 1.0 / rh;
    let rho = fma(-q, rh, 1.0) - q * rl;
    fma(q, rho, q)
}

// ------------------------------------------------------------------ sqrt
/// IEEE square root with the generated-NaN pattern for x < 0 on every platform (x86 hardware
/// returns 0xfff8...).
///
/// The negative test is written on the bits (x in [-inf, -min subnormal], i.e. bits in
/// [0x8000_0000_0000_0001, 0xfff0_0000_0000_0000]; not -0, not NaN): LLVM folds
/// `if x < 0.0 { NaN } else { x.sqrt() }` into the bare square root because any NaN is "a NaN"
/// to it, and x86 then returned 0xfff8... (found by the D33 identity run: golden hash and the
/// Annex F test on Windows x64, Linux x64 and Rosetta; arm64 hid it, its default NaN is ours).
#[inline]
pub fn sqrt(x: f64) -> f64 {
    let negative = x.to_bits().wrapping_sub(0x8000_0000_0000_0001) < 0x7ff0_0000_0000_0000;
    if negative { GEN_NAN } else { x.sqrt() }
}

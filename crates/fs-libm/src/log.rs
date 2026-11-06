//! log, log2, log10, log1p and the logarithm kernels shared with pow, atanh, asinh, acosh.
//!
//! x = 2^k z, z in [0x1.6p-1, 0x1.6p0) (bits relative to `LOG_OFF`), i = 7 mantissa bits of z.
//! log(x) = k ln2 + log(c) + log1p(r), r = z/c - 1 = fma(z, invc, -1).
//! - invc is on a coarse grid so that r is EXACT (checked by gen_tables.py), |r| < 2^-7;
//! - the two intervals touching 1.0 use invc = 1, log(c) = 0, so log is accurate near 1;
//! - log(c) = logc_hi + logc_lo with logc_hi a multiple of 2^-43 and ln2_hi a 42-bit constant,
//!   so k ln2_hi + logc_hi is exact for every k of a double (|k| <= 1074).
//!
//! The argument is passed as bits so that subnormals can be pre-normalized (bits of x 2^52 minus
//! 52 << 52; the exponent may wrap, the arithmetic below is modular).

use crate::common::*;
use crate::consts::*;
use crate::exp::TINY54_BITS;
use crate::tables::LOG_TAB;

#[inline(always)]
pub(crate) fn log_front(ix: u64) -> (f64, f64, f64, f64, f64) {
    let tmp = ix.wrapping_sub(LOG_OFF);
    let i = ((tmp >> 45) & (LOG_N - 1)) as usize;
    let k = (tmp as i64) >> 52;
    let z = asf64(ix.wrapping_sub(tmp & (0xfffu64 << 52)));
    let kd = k as f64;
    (
        z,
        kd,
        LOG_TAB[4 * i],
        LOG_TAB[4 * i + 1],
        LOG_TAB[4 * i + 2],
    )
}

/// log(x) = (hi, lo) for positive normal x given as bits (or pre-normalized subnormal bits),
/// relative error ~2^-72 (log, pow, log2, log10, log1p, atanh, asinh, acosh).
///
/// log(x) = k ln2 + log c + r - r^2/2 + A0 r^3 + r^4 q(r): -r^2/2 and A0 r^3 (r^3 = r3 + r3l via
/// fma splits) are exact products added with error-free sums, so only the r^4 q term and the low
/// parts carry evaluation rounding. (ncm rounded the r^3 term, ~2^-68 relative: enough for log
/// but amplified up to 708x in pow.)
#[inline(always)]
pub(crate) fn log_dd(ix: u64) -> (f64, f64) {
    let (z, kd, invc, lhi, llo) = log_front(ix);
    let r = fma(z, invc, -1.0); // exact
    let t1 = fma(kd, LN2HI_LOG, lhi); // exact
    let t2 = t1 + r;
    let lo1 = (t1 - t2) + r;
    let lo2 = fma(kd, LN2LO_LOG, llo);
    let ar = -0.5 * r;
    let ar2 = r * ar; // -r^2/2
    let ar2l = fma(r, ar, -ar2); // exact error
    let h = t2 + ar2;
    let lo3 = (t2 - h) + ar2;
    let r2 = r * r;
    let r2l = fma(r, r, -r2); // exact
    let r3 = r2 * r;
    let r3l = fma(r2, r, -r3) + r2l * r; // r^3 = r3 + r3l (+ 2^-104 relative)
    let r4 = r2 * r2;
    let q = fma(
        r4,
        fma(r, POWLOG_A6, POWLOG_A5),
        fma(
            r2,
            fma(r, POWLOG_A4, POWLOG_A3),
            fma(r, POWLOG_A2, POWLOG_A1),
        ),
    );
    let ph = r3 * POWLOG_A0;
    let pe = fma(r3, POWLOG_A0, -ph); // exact
    let (h2, lo4) = two_sum(h, ph);
    let p = fma(r3, r * q, pe) + r3l * POWLOG_A0;
    let l = ((((ar2l + p) + lo2) + lo1) + lo3) + lo4;
    let y = h2 + l;
    (y, (h2 - y) + l)
}

/// Bits of a positive subnormal pre-normalized for [`log_dd`].
#[inline(always)]
pub(crate) fn prenormalize(x: f64) -> u64 {
    asu64(x * pow2(52)).wrapping_sub(52u64 << 52)
}

/// x not in [min normal, inf): 0, subnormal, negative, inf, NaN. Returns Err(result) for a final
/// special result, Ok(bits) with normalized bits for positive subnormals.
#[inline(always)]
pub(crate) fn log_special_arg(x: f64) -> Result<u64, f64> {
    let ix = asu64(x);
    if is_nan(x) {
        return Err(x + x);
    }
    if ix & ABS_MASK == 0 {
        return Err(f64::NEG_INFINITY); // log(+-0) = -inf
    }
    if ix >> 63 != 0 {
        return Err(GEN_NAN); // log(x < 0) = NaN
    }
    if ix == INF_BITS {
        return Err(x);
    }
    Ok(prenormalize(x)) // subnormal
}

#[inline(always)]
pub(crate) fn log_is_special(ix: u64) -> bool {
    ix.wrapping_sub(MIN_NORMAL_BITS) >= INF_BITS - MIN_NORMAL_BITS
}

#[inline(never)]
fn log_special(x: f64) -> f64 {
    match log_special_arg(x) {
        Ok(ix) => log_dd(ix).0,
        Err(r) => r,
    }
}

/// Natural logarithm.
#[inline]
pub fn log(x: f64) -> f64 {
    let ix = asu64(x);
    if log_is_special(ix) {
        return log_special(x);
    }
    log_dd(ix).0
}

/// log(x) for positive normal finite x (no special-case checks). Inside the domain it returns
/// exactly the bits of [`log`]; outside, the result is unspecified (but no panic).
#[inline]
pub fn log_pos(x: f64) -> f64 {
    log_dd(asu64(x)).0
}

/// Single-double log kernel (SPEC option `fs_fastexp`): the reduction of
/// [`log_dd`], then `hi = t1 + r` (exact low part: |t1| >= |r| or t1 = 0) and one polynomial
/// `r^2 (-1/2 + A0 r + r^2 q(r))` in single double; error <= ~0.52 ulp.
#[inline(always)]
pub(crate) fn log_fast_core(ix: u64) -> f64 {
    let (z, kd, invc, lhi, llo) = log_front(ix);
    let r = fma(z, invc, -1.0); // exact
    let t1 = fma(kd, LN2HI_LOG, lhi); // exact
    let hi = t1 + r;
    let lo1 = (t1 - hi) + r;
    let lo2 = fma(kd, LN2LO_LOG, llo);
    let r2 = r * r;
    let q = fma(
        r2,
        fma(
            r2,
            fma(r, POWLOG_A6, POWLOG_A5),
            fma(r, POWLOG_A4, POWLOG_A3),
        ),
        fma(r, POWLOG_A2, POWLOG_A1),
    );
    let p = fma(r2, q, fma(r, POWLOG_A0, -0.5));
    hi + fma(r2, p, lo1 + lo2)
}

#[inline(never)]
fn log_fast_special(x: f64) -> f64 {
    match log_special_arg(x) {
        Ok(ix) => log_fast_core(ix),
        Err(r) => r,
    }
}

/// Natural logarithm, single-double kernel [`log_fast_core`] (SPEC option `fs_fastexp`).
#[inline]
pub fn log_fast(x: f64) -> f64 {
    let ix = asu64(x);
    if log_is_special(ix) {
        return log_fast_special(x);
    }
    log_fast_core(ix)
}

/// log(x) (ch + cl), one final rounding.
#[inline(always)]
pub(crate) fn log_scaled(ix: u64, ch: f64, cl: f64) -> f64 {
    let (hi, lo) = log_dd(ix);
    let p = hi * ch;
    let pl = fma(hi, ch, -p) + fma(hi, cl, lo * ch);
    p + pl
}

#[inline(never)]
fn log2_special(x: f64) -> f64 {
    match log_special_arg(x) {
        Ok(ix) => log_scaled(ix, INVLN2_HI, INVLN2_LO),
        Err(r) => r,
    }
}

#[inline(never)]
fn log10_special(x: f64) -> f64 {
    match log_special_arg(x) {
        Ok(ix) => log_scaled(ix, INVLN10_HI, INVLN10_LO),
        Err(r) => r,
    }
}

/// Base-2 logarithm.
#[inline]
pub fn log2(x: f64) -> f64 {
    let ix = asu64(x);
    if log_is_special(ix) {
        return log2_special(x);
    }
    log_scaled(ix, INVLN2_HI, INVLN2_LO)
}

/// Base-10 logarithm.
#[inline]
pub fn log10(x: f64) -> f64 {
    let ix = asu64(x);
    if log_is_special(ix) {
        return log10_special(x);
    }
    log_scaled(ix, INVLN10_HI, INVLN10_LO)
}

pub(crate) const SMALL20_BITS: u64 = 0x3eb0_0000_0000_0000; // 2^-20
pub(crate) const THIRD: f64 = f64::from_bits(0x3fd5_5555_5555_5555); // 0x1.5555555555555p-2

/// log1p for 2^-54 <= |x| < 2^-20: x - x^2/2 + x^3/3 - x^4/4 (the 1 + x split loses accuracy
/// once the rounding error of 1 + x is comparable to x).
#[inline(always)]
pub(crate) fn log1p_small(x: f64) -> f64 {
    fma(x * x, fma(x, fma(x, -0.25, THIRD), -0.5), x)
}

/// log(1 + x) as (hi, lo) for x > -1 finite, |x| >= 2^-54 (relative error ~2^-72).
#[inline(always)]
pub(crate) fn log1p_dd(x: f64) -> (f64, f64) {
    let (s, sl) = two_sum(1.0, x); // 1 + x = s + sl exactly, s >= 2^-53
    let (hi, lo) = log_dd(asu64(s));
    (hi, lo + sl / s)
}

#[inline(never)]
fn log1p_special(x: f64) -> f64 {
    if is_nan(x) {
        return x + x;
    }
    if x == -1.0 {
        return f64::NEG_INFINITY;
    }
    if x < -1.0 {
        return GEN_NAN;
    }
    x // +inf
}

/// log(1 + x).
#[inline]
pub fn log1p(x: f64) -> f64 {
    let ax = asu64(x) & ABS_MASK;
    #[allow(clippy::neg_cmp_op_on_partial_ord)]
    if !(x > -1.0) || ax >= INF_BITS {
        return log1p_special(x);
    }
    if ax < TINY54_BITS {
        return x;
    }
    if ax < SMALL20_BITS {
        return log1p_small(x);
    }
    let (hi, lo) = log1p_dd(x);
    hi + lo
}

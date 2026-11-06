//! erf, erfc.
//!
//! - |x| < 1/2: erf(x) = x (E0 + E1 z + z^2 Q(z)), z = x^2, E0 = 2/sqrt(pi) and E1 = -E0/3 as
//!   double-doubles, so only the z^2 Q term (< 2^-4 of the result) carries evaluation rounding.
//! - 1/2 <= x < 28: erfc(x) = exp(-x^2) R(x), R(x) = erfc(x) e^(x^2), piecewise on 24 intervals
//!   with R(c + d) = R0 + R1 d + d^2 P(d) (R0, R1 double-doubles; d = x - c exact by Sterbenz).
//!   exp(-x^2) uses the exp kernel with -x^2 as a double-double (x^2 exact via fma). The product
//!   is formed in a domain scaled by 2^600 so subnormal results come from one final scaling.
//! - erf(x) = 1 - erfc(x) for 1/2 <= |x| < 6 (erfc as a double-double); erf = +-1 beyond 6
//!   (erfc(6) < 2^-54). erfc(x) = 1 - erf(x) for |x| < 1/2, 2 - erfc(-x) for x <= -1/2, 2 for
//!   x <= -6, 0 for x >= 28 (erfc(27.3) is already below 2^-1075). Subnormal results are
//!   rounded once (`unscale600`).
//!
//! Coefficients: tools/gen_tables.py (Remez in mpmath).

use crate::common::*;
use crate::consts::*;
use crate::exp::exp_t;
use crate::tables::{ERFC_BOUNDS, ERFC_TAB};

const HALF_BITS: u64 = 0x3fe0_0000_0000_0000; // 0.5
const SIX_BITS: u64 = 0x4018_0000_0000_0000; // 6.0
const ERF_TINY_BITS: u64 = 0x3df0_0000_0000_0000; // 2^-32

/// erf(x) as (hi, lo) for |x| < 1/2.
#[inline(always)]
fn erf_small_dd(x: f64) -> (f64, f64) {
    let z = x * x;
    let zl = fma(x, x, -z);
    let z2 = z * z;
    let z4 = z2 * z2;
    let q = fma(
        z4,
        fma(
            z4,
            ERF_Q8,
            fma(z2, fma(z, ERF_Q7, ERF_Q6), fma(z, ERF_Q5, ERF_Q4)),
        ),
        fma(z2, fma(z, ERF_Q3, ERF_Q2), fma(z, ERF_Q1, ERF_Q0)),
    );
    let p = ERF_E1_HI * z;
    let pl = fma(ERF_E1_HI, z, -p);
    let (s, se) = fast_two_sum(ERF_E0_HI, p);
    let lo = ((((z2 * q + ERF_E1_LO * z) + ERF_E1_HI * zl) + ERF_E0_LO) + pl) + se;
    let rh = x * s;
    let rl = fma(x, s, -rh) + x * lo;
    fast_two_sum(rh, rl)
}

/// erfc(x) 2^600 as (hi, lo) for 1/2 <= x < 28.
#[inline(always)]
fn erfc_scaled_dd(x: f64) -> (f64, f64) {
    // interval: last i with BOUNDS[i] <= x (x < BOUNDS[ERFC_N])
    let mut i = 0usize;
    while i + 1 < ERFC_N && ERFC_BOUNDS[i + 1] <= x {
        i += 1;
    }
    let c = &ERFC_TAB[i];
    let d = x - c[0]; // exact (Sterbenz: every interval lies within [c/2, 2c])
    // P(d), Horner (degree ERFC_DEG)
    let mut pp = c[5 + ERFC_DEG];
    let mut j = ERFC_DEG;
    while j > 0 {
        j -= 1;
        pp = fma(pp, d, c[5 + j]);
    }
    let p = c[3] * d;
    let pl = fma(c[3], d, -p);
    let (rh, se) = fast_two_sum(c[1], p);
    let rl = (((d * d) * pp + c[4] * d) + c[2] + pl) + se;
    // exp(-x^2) = scale (1 + t), scale carried with a 2^600 offset
    let xx = x * x;
    let xxl = fma(x, x, -xx);
    let (t, sbits, _) = exp_t(-xx, -xxl, true);
    let scale = asf64(sbits.wrapping_add(600u64 << 52));
    // R (1 + t) = rh + w, w = rl + (rh + rl) t (rl is not a tiny low part: it carries d^2 P(d))
    let w = fma(rh + rl, t, rl);
    let ph = scale * rh;
    let pl2 = fma(scale, rh, -ph) + scale * w;
    fast_two_sum(ph, pl2)
}

/// erfc(x) as (hi, lo) for 1/2 <= x < 6 (normal results, exact unscaling).
#[inline(always)]
fn erfc_mid_dd(x: f64) -> (f64, f64) {
    let (h, l) = erfc_scaled_dd(x);
    (h * pow2(-600), l * pow2(-600))
}

/// Error function.
#[inline]
pub fn erf(x: f64) -> f64 {
    let ix = asu64(x);
    let ax = ix & ABS_MASK;
    if ax >= SIX_BITS {
        if is_nan(x) {
            return x + x;
        }
        return if ix >> 63 != 0 { -1.0 } else { 1.0 };
    }
    if ax < ERF_TINY_BITS {
        // 2/sqrt(pi) x (1 - x^2/3): the cubic term is below 2^-65 relative
        return fma(x, ERF_E0_HI, x * ERF_E0_LO);
    }
    if ax < HALF_BITS {
        let (h, l) = erf_small_dd(x);
        return h + l;
    }
    let (eh, el) = erfc_mid_dd(asf64(ax));
    let (s, e) = two_sum(1.0, -eh);
    let r = s + (e - el);
    if ix >> 63 != 0 { -r } else { r }
}

/// Complementary error function 1 - erf(x), accurate for large x.
#[inline]
pub fn erfc(x: f64) -> f64 {
    let ix = asu64(x);
    let ax = ix & ABS_MASK;
    if ax < HALF_BITS {
        let (h, l) = erf_small_dd(x);
        let (s, e) = two_sum(1.0, -h);
        return s + (e - l);
    }
    if is_nan(x) {
        return x + x;
    }
    if ix >> 63 != 0 {
        // x <= -1/2: 2 - erfc(-x)
        if ax >= SIX_BITS {
            return 2.0;
        }
        let (h, l) = erfc_mid_dd(asf64(ax));
        let (s, e) = two_sum(2.0, -h);
        return s + (e - l);
    }
    if x >= 28.0 {
        return 0.0; // also +inf
    }
    let (h, l) = erfc_scaled_dd(x);
    unscale600(h, l)
}

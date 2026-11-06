//! tanh, sinh, cosh (from the double-double expm1 kernel, relative error ~2^-64) and asinh,
//! acosh, atanh (from the double-double log kernel, relative error ~2^-72).
//!
//! - tanh |x| = q / (q + 2),           q = expm1(2|x|)
//! - sinh |x| = (q + q / (1 + q)) / 2, q = expm1(|x|)
//! - cosh  x  = (e + 1/e) / 2,          e = 1 + expm1(|x|)
//!
//! each with a double-double quotient, so one final rounding dominates. |x| > 22: tanh = +-1,
//! sinh/cosh = e^|x| / 2 through the exp kernel (with an exponent offset, so no spurious
//! overflow up to 710.47).
//! - asinh |x| = log(|x| + sqrt(x^2 + 1)), acosh x = log(x + sqrt(x^2 - 1)) with the argument of
//!   the log as a double-double (log(uh + ul) = log(uh) + ul/uh); |x| > 2^28: log(2|x|).
//! - atanh |x| = (log1p(|x|) - log1p(-|x|)) / 2: both terms have the same sign, no cancellation.

use crate::common::*;
use crate::consts::*;
use crate::exp::{EXP_LIM_BITS, exp_dd, exp_special_finish, exp_t, expm1_dd};
use crate::log::{SMALL20_BITS, THIRD, log_dd, log1p_dd};

pub(crate) const HYP_TINY_BITS: u64 = 0x3e30_0000_0000_0000; // 2^-28: tanh(x) = sinh(x) = x
pub(crate) const HYP_BIG_BITS: u64 = 0x4036_0000_0000_0000; // 22.0

/// e^a / 2 for 22 < a (finite).
#[inline(never)]
fn half_exp(a: f64) -> f64 {
    if a > 711.0 {
        return f64::INFINITY;
    }
    if asu64(a) <= EXP_LIM_BITS {
        return 0.5 * exp_dd(a, 0.0, 0);
    }
    let (t, sbits, kd) = exp_t(a, 0.0, false);
    exp_special_finish(t, sbits, kd, -1)
}

#[inline(never)]
fn tanh_special(x: f64) -> f64 {
    if is_nan(x) {
        return x + x;
    }
    if asu64(x) >> 63 != 0 { -1.0 } else { 1.0 }
}

/// Hyperbolic tangent.
#[inline]
pub fn tanh(x: f64) -> f64 {
    let ix = asu64(x);
    let ax = ix & ABS_MASK;
    if ax < HYP_TINY_BITS {
        return x;
    }
    if ax > HYP_BIG_BITS {
        return tanh_special(x);
    }
    let a = asf64(ax);
    let (qh, ql) = expm1_dd(2.0 * a);
    let (dh, dl) = two_sum(qh, 2.0);
    let dl = dl + ql;
    let t = qh / dh;
    let rho = fma(-t, dh, qh) + (ql - t * dl);
    let r = t + rho / dh;
    if ix >> 63 != 0 { -r } else { r }
}

#[inline(never)]
fn sinh_special(x: f64) -> f64 {
    if is_nan(x) {
        return x + x;
    }
    let r = half_exp(x.abs());
    if asu64(x) >> 63 != 0 { -r } else { r }
}

/// Hyperbolic sine.
#[inline]
pub fn sinh(x: f64) -> f64 {
    let ix = asu64(x);
    let ax = ix & ABS_MASK;
    if ax < HYP_TINY_BITS {
        return x;
    }
    if ax > HYP_BIG_BITS {
        return sinh_special(x);
    }
    let a = asf64(ax);
    let (qh, ql) = expm1_dd(a);
    let (dh, dl) = two_sum(1.0, qh);
    let dl = dl + ql;
    let t = qh / dh;
    let rho = fma(-t, dh, qh) + (ql - t * dl);
    let tl = rho / dh;
    let (sh, e) = two_sum(qh, t);
    let r = 0.5 * (sh + ((e + ql) + tl));
    if ix >> 63 != 0 { -r } else { r }
}

#[inline(never)]
fn cosh_special(x: f64) -> f64 {
    if is_nan(x) {
        return x + x;
    }
    half_exp(x.abs())
}

/// Hyperbolic cosine.
#[inline]
pub fn cosh(x: f64) -> f64 {
    let ax = asu64(x) & ABS_MASK;
    if ax > HYP_BIG_BITS {
        return cosh_special(x);
    }
    let a = asf64(ax);
    let (qh, ql) = expm1_dd(a);
    let (eh, el) = two_sum(1.0, qh);
    let el = el + ql;
    let ih = 1.0 / eh;
    let rho = fma(-ih, eh, 1.0) - ih * el;
    let il = ih * rho;
    let (s, e) = fast_two_sum(eh, ih);
    0.5 * (s + ((e + el) + il))
}

// ------------------------------------------------------------------ inverse hyperbolic
const AHYP_BIG_BITS: u64 = 0x41b0_0000_0000_0000; // 2^28
const ASINH_TINY_BITS: u64 = 0x3e50_0000_0000_0000; // 2^-26: asinh(x) = x

/// log(uh + ul), uh >= 1 normal, |ul| <= ulp(uh).
#[inline(always)]
fn log_of_dd(uh: f64, ul: f64) -> f64 {
    let (h, l) = log_dd(asu64(uh));
    h + (l + ul / uh)
}

/// log(2a) for a > 2^28 finite.
#[inline(always)]
fn log_twice(a: f64) -> f64 {
    let (h, l) = log_dd(asu64(a));
    let (s, e) = two_sum(h, LN2_HI);
    s + (e + (l + LN2_LO))
}

/// sqrt(qh + ql) as a double-double, qh > 0 normal.
#[inline(always)]
fn sqrt_dd(qh: f64, ql: f64) -> (f64, f64) {
    let sh = qh.sqrt();
    let sl = (fma(-sh, sh, qh) + ql) / (2.0 * sh);
    (sh, sl)
}

/// Inverse hyperbolic sine.
#[inline]
pub fn asinh(x: f64) -> f64 {
    let ix = asu64(x);
    let ax = ix & ABS_MASK;
    if ax > INF_BITS {
        return x + x; // NaN
    }
    if ax < ASINH_TINY_BITS || ax == INF_BITS {
        return x; // asinh(x) = x - x^3/6: below half an ulp; asinh(+-inf) = +-inf
    }
    let a = asf64(ax);
    let r = if ax > AHYP_BIG_BITS {
        log_twice(a)
    } else {
        let p = a * a;
        let pl = fma(a, a, -p);
        let (qh, ql) = two_sum(p, 1.0);
        let (qh, ql) = fast_two_sum(qh, ql + pl);
        let (sh, sl) = sqrt_dd(qh, ql);
        let (uh, ul) = two_sum(a, sh);
        let (uh, ul) = fast_two_sum(uh, ul + sl);
        log_of_dd(uh, ul)
    };
    if ix >> 63 != 0 { -r } else { r }
}

#[inline(never)]
fn acosh_special(x: f64) -> f64 {
    if is_nan(x) {
        return x + x;
    }
    if x == f64::INFINITY {
        return x;
    }
    if x == 1.0 {
        return 0.0;
    }
    GEN_NAN // x < 1
}

/// Inverse hyperbolic cosine.
#[inline]
pub fn acosh(x: f64) -> f64 {
    let ix = asu64(x);
    // special: x <= 1 (incl. -0, negatives), inf, NaN
    if ix <= 0x3ff0_0000_0000_0000 || ix >= INF_BITS {
        return acosh_special(x);
    }
    if ix > AHYP_BIG_BITS {
        return log_twice(x);
    }
    let (qh, ql) = if x <= 2.0 {
        // x^2 - 1 = (x - 1)(x + 1), x - 1 exact (Sterbenz)
        let u = x - 1.0;
        let (vh, vl) = two_sum(x, 1.0);
        let ph = u * vh;
        let pl = fma(u, vh, -ph) + u * vl;
        fast_two_sum(ph, pl)
    } else {
        let p = x * x;
        let pl = fma(x, x, -p);
        let (qh, ql) = two_sum(p, -1.0);
        fast_two_sum(qh, ql + pl)
    };
    let (sh, sl) = sqrt_dd(qh, ql);
    let (uh, ul) = two_sum(x, sh);
    let (uh, ul) = fast_two_sum(uh, ul + sl);
    log_of_dd(uh, ul)
}

#[inline(never)]
fn atanh_special(x: f64) -> f64 {
    if is_nan(x) {
        return x + x;
    }
    if x == 1.0 {
        return f64::INFINITY;
    }
    if x == -1.0 {
        return f64::NEG_INFINITY;
    }
    GEN_NAN // |x| > 1
}

/// Inverse hyperbolic tangent.
#[inline]
pub fn atanh(x: f64) -> f64 {
    let ix = asu64(x);
    let ax = ix & ABS_MASK;
    if ax >= 0x3ff0_0000_0000_0000 {
        return atanh_special(x);
    }
    if ax < SMALL20_BITS {
        // x + x^3/3 (+ x^5/5 below 2^-80 relative): one rounding of x + small correction
        return fma(x * x, x * THIRD, x);
    }
    let a = asf64(ax);
    let (h1, l1) = log1p_dd(a);
    let (h2, l2) = log1p_dd(-a);
    let (s, e) = two_sum(h1, -h2);
    let r = 0.5 * (s + (e + (l1 - l2)));
    if ix >> 63 != 0 { -r } else { r }
}

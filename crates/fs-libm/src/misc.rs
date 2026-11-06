//! cbrt, hypot, fmod.

use crate::common::*;

const MANT_MASK: u64 = (1u64 << 52) - 1;

/// Cube root (cbrt(-x) = -cbrt(x)).
///
/// |x| = 2^(3k) t with t in [1, 8); y ~ t^(1/3) from the exponent-thirds bit estimate (~5 bits),
/// three Halley steps (each triples the bits, limited by double rounding), then one Newton
/// correction with the exact residual t - y^3 (fma): y + (t - y^3) / (3 y^2) with one rounding.
/// The result is scaled by 2^k exactly (|cbrt| >= 2^-358 is always normal).
#[inline]
pub fn cbrt(x: f64) -> f64 {
    let ix = asu64(x);
    let ax = ix & ABS_MASK;
    if ax == 0 || ax >= INF_BITS {
        return x + x; // +-0, +-inf, NaN
    }
    let (e, frac) = if ax < MIN_NORMAL_BITS {
        let n = asu64(asf64(ax) * pow2(54));
        ((n >> 52) as i32 - 1023 - 54, n & MANT_MASK)
    } else {
        ((ax >> 52) as i32 - 1023, ax & MANT_MASK)
    };
    let k = e.div_euclid(3);
    let rem = e.rem_euclid(3);
    let t = asf64(frac | (((1023 + rem) as u64) << 52)); // t in [1, 8)
    let mut y = asf64(asu64(t) / 3 + 0x2aa0_0000_0000_0000);
    for _ in 0..3 {
        let y3 = y * y * y;
        y = y * ((y3 + 2.0 * t) / (2.0 * y3 + t));
    }
    let y2 = y * y;
    let y2l = fma(y, y, -y2);
    let y3 = y2 * y;
    let y3l = fma(y2, y, -y3) + y2l * y;
    let res = (t - y3) - y3l; // t - y3 exact (Sterbenz)
    let r = y + res / (3.0 * y2);
    asf64(asu64(r * pow2(k)) | (ix & SIGN_MASK))
}

/// sqrt(x^2 + y^2) without spurious overflow or underflow; hypot(+-inf, y) = +inf even for NaN y.
///
/// With a = max(|x|, |y|), b = min: exponent gap > 60 -> a + b (rounds to a); otherwise both are
/// scaled exactly into a safe range, a^2 + b^2 is formed as a double-double (fma) and its square
/// root gets one Newton correction: h + (s - h^2) / (2h), one final rounding.
#[inline]
pub fn hypot(x: f64, y: f64) -> f64 {
    let ax = asu64(x) & ABS_MASK;
    let ay = asu64(y) & ABS_MASK;
    if ax >= INF_BITS || ay >= INF_BITS {
        if ax == INF_BITS || ay == INF_BITS {
            return f64::INFINITY;
        }
        return nan2(x, y); // NaN
    }
    let (ab, bb) = if ax >= ay { (ax, ay) } else { (ay, ax) };
    let a = asf64(ab);
    let b = asf64(bb);
    if bb == 0 {
        return a;
    }
    let ea = (ab >> 52) as i32;
    let eb = (bb >> 52) as i32;
    if ea - eb > 60 {
        return a + b;
    }
    let (scale, unscale) = if ea > 1023 + 500 {
        (pow2(-600), pow2(600))
    } else if ea < 1023 - 450 {
        (pow2(600), pow2(-600))
    } else {
        (1.0, 1.0)
    };
    let a = a * scale;
    let b = b * scale;
    let a2 = a * a;
    let a2l = fma(a, a, -a2);
    let b2 = b * b;
    let b2l = fma(b, b, -b2);
    let (sh, sl) = fast_two_sum(a2, b2);
    let sl = sl + (a2l + b2l);
    let h = sh.sqrt();
    let e = (fma(-h, h, sh) + sl) / (2.0 * h);
    if ea < 1023 - 450 {
        return unscale600(h, e); // possibly subnormal: one rounding
    }
    (h + e) * unscale
}

/// C `fmod`: x - n y with n = trunc(x / y), computed exactly (the result is always representable).
/// The result has the sign of x; fmod(x, 0), fmod(+-inf, y) = NaN; fmod(x, +-inf) = x.
///
/// With x = mx 2^qx, y = my 2^qy (integer significands, qx >= qy when |x| >= |y|):
/// x mod y = ((mx 2^(qx - qy)) mod my) 2^qy, the power of two applied in steps of 64 bits with
/// u128 remainders.
#[inline]
pub fn fmod(x: f64, y: f64) -> f64 {
    let ix = asu64(x);
    let iy = asu64(y);
    let ax = ix & ABS_MASK;
    let ay = iy & ABS_MASK;
    if ax >= INF_BITS || ay > INF_BITS || ay == 0 {
        if is_nan(x) || is_nan(y) {
            return nan2(x, y);
        }
        return GEN_NAN; // fmod(+-inf, y), fmod(x, 0)
    }
    if ax < ay {
        return x; // includes y = +-inf
    }
    let sign = ix & SIGN_MASK;
    if ax == ay {
        return asf64(sign);
    }
    let split = |a: u64| -> (u64, i32) {
        let e = (a >> 52) as i32;
        if e == 0 {
            (a & MANT_MASK, 1 - 1075)
        } else {
            ((a & MANT_MASK) | (1u64 << 52), e - 1075)
        }
    };
    let (mx, qx) = split(ax);
    let (my, qy) = split(ay);
    let mut r = mx % my;
    let mut d = qx - qy;
    while d > 0 && r != 0 {
        let s = if d > 64 { 64 } else { d };
        r = ((u128::from(r) << s) % u128::from(my)) as u64;
        d -= s;
    }
    if r == 0 {
        return asf64(sign);
    }
    // r 2^qy is exactly representable (a multiple of y's quantum below |y|)
    let v = if qy >= -1022 {
        r as f64 * pow2(qy)
    } else {
        r as f64 * pow2(qy + 600) * pow2(-600)
    };
    asf64(asu64(v) | sign)
}

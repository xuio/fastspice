//! sin, cos, sincos, tan and their argument reduction.
//!
//! x = n pi/2 + r, |r| <= pi/4 (+ rounding), r = rh + rl (double-double).
//! - |x| < 2^28: n = round(x 2/pi) (0x1.8p52 shift), r1 = fma(-n, P1, x) is exact (P1 = pi/2 to
//!   53 bits; x - n P1 is a multiple of min(ulp(x), 2^-52) below 1), then n (P2 + P3) is removed
//!   with exact products and sums; pi/2 is carried to ~161 bits, enough for the worst-case
//!   cancellation.
//! - |x| >= 2^28: Payne-Hanek with 192 bits of 2/pi around the binary point of x (integer math
//!   in u128), scalar only (vector lanes fall back to the scalar function).
//!
//! Kernels: sin degree 13 odd (rel. 2^-57.9), cos degree 14 even (2^-63.9) with z = r^2 split exactly
//! (fma) so the 1 - z/2 step has no rounding error.

use crate::common::*;
use crate::consts::*;
use crate::tables::TWOPI_BITS;

pub(crate) const TRIG_BIG_BITS: u64 = 0x41b0_0000_0000_0000; // 2^28
pub(crate) const TRIG_TINY_BITS: u64 = 0x3e50_0000_0000_0000; // 2^-26: sin(x) = x
const TAN_TINY_BITS: u64 = 0x3e40_0000_0000_0000; // 2^-27: tan(x) = x

/// |x| < 2^28; returns n (quadrant count; the low bits are what matter) and r = rh + rl.
#[inline(always)]
pub(crate) fn trig_reduce_small(x: f64) -> (u64, f64, f64) {
    let z = fma(x, TWO_OVER_PI, EXP_SHIFT);
    let ki = asu64(z);
    let n = z - EXP_SHIFT;
    let r1 = fma(-n, PIO2_1, x); // exact
    let w = n * PIO2_2;
    let wl = fma(n, PIO2_2, -w); // exact
    let (h, e) = two_sum(r1, -w);
    let rl = (e - wl) - n * PIO2_3;
    (ki, h, rl)
}

/// sin(rh + rl), |rh| <= ~pi/4: (s, lo) with sin = s + lo, |lo| <= ~ulp(s).
///
/// sin = r + S0 r^3 + r^5 q(z): r^3 = v + vl is carried exactly (fma splits) and S0 v is an exact
/// product summed into r with a fast_two_sum, so only the r^5 q term (< 0.5 % of the result) and
/// the low parts carry evaluation rounding. In ncm the r^3 term (up to 8 % of the result) was
/// rounded twice, which is why its sin/cos reached 0.7 ulp.
#[inline(always)]
pub(crate) fn sin_kern_parts(rh: f64, rl: f64) -> (f64, f64) {
    let z = rh * rh;
    let zl = fma(rh, rh, -z); // exact
    let v = z * rh;
    let vl = fma(z, rh, -v) + zl * rh; // r^3 = v + vl (+ 2^-104 relative)
    let z2 = z * z;
    let q = fma(
        z2,
        fma(z2, SIN_S5, fma(z, SIN_S4, SIN_S3)),
        fma(z, SIN_S2, SIN_S1),
    );
    let a = v * SIN_S0;
    let ae = fma(v, SIN_S0, -a); // exact
    let (s, se) = fast_two_sum(rh, a); // |a| <= 0.11 |rh|
    let t0 = fma(-0.5 * z, rl, rl); // rl cos(rh) ~ rl (1 - z/2)
    let lo = ((fma(v * z, q, vl * SIN_S0) + t0) + ae) + se;
    (s, lo)
}

#[inline(always)]
pub(crate) fn sin_kern(rh: f64, rl: f64) -> f64 {
    let (a, t) = sin_kern_parts(rh, rl);
    a + t
}

/// cos(rh + rl), |rh| <= ~pi/4: (w, t) with cos = w + t.
#[inline(always)]
pub(crate) fn cos_kern_parts(rh: f64, rl: f64) -> (f64, f64) {
    let z = rh * rh;
    let zl = fma(rh, rh, -z); // exact
    let hz = 0.5 * z;
    let w = 1.0 - hz;
    let corr = ((1.0 - w) - hz) - 0.5 * zl; // (1 - w) - hz is exact
    let z2 = z * z;
    let c = fma(
        z2,
        fma(z2, fma(z, COS_C5, COS_C4), fma(z, COS_C3, COS_C2)),
        fma(z, COS_C1, COS_C0),
    );
    let t = fma(z2, c, corr - rh * rl); // - sin(rh) rl ~ - rh rl
    (w, t)
}

#[inline(always)]
pub(crate) fn cos_kern(rh: f64, rl: f64) -> f64 {
    let (w, t) = cos_kern_parts(rh, rl);
    w + t
}

// ------------------------------------------------------------------ Payne-Hanek
/// 256-bit left shift, limbs little-endian (v[0] least significant), 0 <= s < 256.
fn shl256(v: &mut [u64; 4], s: u32) {
    let q = (s >> 6) as usize;
    let r = s & 63;
    let mut o = [0u64; 4];
    for (i, oi) in o.iter_mut().enumerate() {
        let hi = if i >= q { v[i - q] } else { 0 };
        let lo = if i > q { v[i - q - 1] } else { 0 };
        *oi = if r != 0 {
            (hi << r) | (lo >> (64 - r))
        } else {
            hi
        };
    }
    *v = o;
}

fn neg256(v: &mut [u64; 4]) {
    let mut c = 1u64;
    for vi in v.iter_mut() {
        let t = (!*vi).wrapping_add(c);
        c = u64::from(c != 0 && t == 0);
        *vi = t;
    }
}

/// Payne-Hanek: |x| >= 2^28, finite. Returns n with x = n pi/2 + rh + rl.
pub(crate) fn trig_reduce_large(x: f64) -> (u64, f64, f64) {
    let ax = asu64(x) & ABS_MASK;
    let ex = (ax >> 52) as i32 - 1075; // |x| = m 2^ex
    let m = (ax & ((1u64 << 52) - 1)) | (1u64 << 52);
    // bits of 2/pi with weight 2^-j, j <= ex - 2, give multiples of 4: keep j >= j0
    let j0 = if ex >= 2 { ex - 1 } else { 1 };
    let sh = (j0 + 191 - ex) as u32; // product = (x 2/pi mod 4) 2^sh, sh in [190, 216]
    let b = (j0 - 1) as usize;
    let wi = b >> 6;
    let s = (b & 63) as u32;
    let t = &TWOPI_BITS[wi..wi + 4];
    let (w2, w1, w0) = if s != 0 {
        (
            (t[0] << s) | (t[1] >> (64 - s)),
            (t[1] << s) | (t[2] >> (64 - s)),
            (t[2] << s) | (t[3] >> (64 - s)),
        )
    } else {
        (t[0], t[1], t[2])
    };
    let mm = u128::from(m);
    let p0 = mm * u128::from(w0);
    let p1 = mm * u128::from(w1);
    let p2 = mm * u128::from(w2);
    let mut pp = [0u64; 4];
    pp[0] = p0 as u64;
    let mut acc = p1 + (p0 >> 64);
    pp[1] = acc as u64;
    acc = p2 + (acc >> 64);
    pp[2] = acc as u64;
    pp[3] = (acc >> 64) as u64;
    let top = (u128::from(pp[3]) << 64) | u128::from(pp[2]);
    let mut n = (top >> (sh - 128)) as u64;
    shl256(&mut pp, 256 - sh); // fraction at the top, frac = pp / 2^256
    let mut neg = false;
    if pp[3] >> 63 != 0 {
        // frac >= 1/2: round n up, frac -= 1
        n = n.wrapping_add(1);
        neg256(&mut pp);
        neg = true;
    }
    let mut lz = 0i32;
    while lz < 192 && pp[3] == 0 {
        // frac < 2^-64 essentially never happens
        pp = [0, pp[0], pp[1], pp[2]];
        lz += 64;
    }
    let c = if pp[3] != 0 { pp[3].leading_zeros() } else { 0 };
    if c != 0 {
        shl256(&mut pp, c);
    }
    lz += c as i32;
    // frac = (g1 2^64 + g0) 2^-(128 + lz) with g1 = pp[3], g0 = pp[2]
    let a = pp[3] >> 11;
    let rem = ((pp[3] & 0x7ff) << 53) | (pp[2] >> 11);
    let fh = a as f64 * asf64(((1023 - 53 - lz) as u64) << 52);
    let fl = rem as f64 * asf64(((1023 - 117 - lz) as u64) << 52);
    let h = fh * PIO2_HI;
    let l = fma(fh, PIO2_HI, -h) + fma(fh, PIO2_LO, fl * PIO2_HI);
    let (mut h, mut e) = fast_two_sum(h, l);
    if neg {
        h = -h;
        e = -e;
    }
    if asu64(x) >> 63 != 0 {
        h = -h;
        e = -e;
        n = n.wrapping_neg();
    }
    (n, h, e)
}

/// NaN / inf (Err(result)) or Payne-Hanek.
#[inline(never)]
fn trig_reduce_special(x: f64) -> Result<(u64, f64, f64), f64> {
    if is_nan(x) {
        return Err(x + x);
    }
    if (asu64(x) & ABS_MASK) == INF_BITS {
        return Err(GEN_NAN);
    }
    Ok(trig_reduce_large(x))
}

#[inline(always)]
pub(crate) fn trig_reduce(x: f64, ax: u64) -> Result<(u64, f64, f64), f64> {
    if ax < TRIG_BIG_BITS {
        return Ok(trig_reduce_small(x));
    }
    trig_reduce_special(x)
}

#[inline(always)]
pub(crate) fn sin_from(n: u64, rh: f64, rl: f64) -> f64 {
    let s = if n & 1 != 0 {
        cos_kern(rh, rl)
    } else {
        sin_kern(rh, rl)
    };
    if n & 2 != 0 { -s } else { s }
}

#[inline(always)]
pub(crate) fn cos_from(n: u64, rh: f64, rl: f64) -> f64 {
    let c = if n & 1 != 0 {
        sin_kern(rh, rl)
    } else {
        cos_kern(rh, rl)
    };
    if n.wrapping_add(1) & 2 != 0 { -c } else { c }
}

/// Sine.
#[inline]
pub fn sin(x: f64) -> f64 {
    let ax = asu64(x) & ABS_MASK;
    if ax < TRIG_TINY_BITS {
        return x;
    }
    match trig_reduce(x, ax) {
        Ok((n, rh, rl)) => sin_from(n, rh, rl),
        Err(r) => r,
    }
}

/// Cosine.
#[inline]
pub fn cos(x: f64) -> f64 {
    let ax = asu64(x) & ABS_MASK;
    match trig_reduce(x, ax) {
        Ok((n, rh, rl)) => cos_from(n, rh, rl),
        Err(r) => r,
    }
}

/// (sin x, cos x); each bit-identical to [`sin`] and [`cos`].
#[inline]
pub fn sincos(x: f64) -> (f64, f64) {
    let ax = asu64(x) & ABS_MASK;
    match trig_reduce(x, ax) {
        Ok((n, rh, rl)) => {
            let s = if ax < TRIG_TINY_BITS {
                x
            } else {
                sin_from(n, rh, rl)
            };
            (s, cos_from(n, rh, rl))
        }
        Err(r) => (r, r),
    }
}

/// sin(x) for |x| < 2^28 (no Payne-Hanek, no inf/NaN handling). Inside the domain it returns
/// exactly the bits of [`sin`]; outside, the result is unspecified (but no panic).
#[inline]
pub fn sin_lim(x: f64) -> f64 {
    if (asu64(x) & ABS_MASK) < TRIG_TINY_BITS {
        return x;
    }
    let (n, rh, rl) = trig_reduce_small(x);
    sin_from(n, rh, rl)
}

/// cos(x) for |x| < 2^28; see [`sin_lim`].
#[inline]
pub fn cos_lim(x: f64) -> f64 {
    let (n, rh, rl) = trig_reduce_small(x);
    cos_from(n, rh, rl)
}

// ------------------------------------------------------------------ tan
/// tan(x) = sin(r)/cos(r) (n even) or -cos(r)/sin(r) (n odd), with both kernels kept as
/// double-doubles and a double-double quotient (one final rounding dominates).
#[inline(always)]
fn tan_from(n: u64, rh: f64, rl: f64) -> f64 {
    let (sa, st) = sin_kern_parts(rh, rl);
    let (sh, sl) = fast_two_sum(sa, st);
    let (ca, ct) = cos_kern_parts(rh, rl);
    let (ch, cl) = fast_two_sum(ca, ct);
    let odd = n & 1 != 0;
    let (nh, nl, dh, dl) = if odd {
        (-ch, -cl, sh, sl)
    } else {
        (sh, sl, ch, cl)
    };
    let q = nh / dh;
    let rho = fma(-q, dh, nh) + (nl - q * dl);
    q + rho / dh
}

/// Tangent.
#[inline]
pub fn tan(x: f64) -> f64 {
    let ax = asu64(x) & ABS_MASK;
    if ax < TAN_TINY_BITS {
        return x;
    }
    match trig_reduce(x, ax) {
        Ok((n, rh, rl)) => tan_from(n, rh, rl),
        Err(r) => r,
    }
}

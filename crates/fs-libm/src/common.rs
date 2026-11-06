//! Bit casts, explicit FMA and error-free transforms shared by every kernel.
//!
//! Determinism rules for every kernel in this crate:
//! - every fused multiply-add is written explicitly ([`fma`]); Rust never contracts `a * b + c`;
//! - the scalar and the NEON kernel of a function perform the same IEEE operations in the same
//!   order on every lane; lanes that need a special path are recomputed with the scalar function;
//! - round-to-nearest-even is assumed (the shift-based rounding to integer depends on it);
//! - tables and constants are exact bit patterns (`tools/gen_tables.py`);
//! - integer arithmetic on bit patterns is modular and written with `wrapping_*` (debug builds
//!   would otherwise trap on the intended wrap-around).

/// Pattern of every NaN this library generates.
pub(crate) const GEN_NAN: f64 = f64::from_bits(0x7ff8_0000_0000_0000);
pub(crate) const ABS_MASK: u64 = 0x7fff_ffff_ffff_ffff;
pub(crate) const SIGN_MASK: u64 = 0x8000_0000_0000_0000;
pub(crate) const INF_BITS: u64 = 0x7ff0_0000_0000_0000;
pub(crate) const MIN_NORMAL_BITS: u64 = 0x0010_0000_0000_0000;

/// 2^e for -1022 <= e <= 1023, exact.
#[inline(always)]
pub(crate) const fn pow2(e: i32) -> f64 {
    f64::from_bits(((1023 + e) as u64) << 52)
}

#[inline(always)]
pub(crate) fn asu64(x: f64) -> u64 {
    x.to_bits()
}

#[inline(always)]
pub(crate) fn asf64(u: u64) -> f64 {
    f64::from_bits(u)
}

/// Single-rounding `a * b + c`: the crate-wide [`crate::fma`].
#[inline(always)]
pub(crate) fn fma(a: f64, b: f64, c: f64) -> f64 {
    crate::fma::fma(a, b, c)
}

/// `s + e == a + b` exactly for any finite a, b (no overflow).
#[inline(always)]
pub(crate) fn two_sum(a: f64, b: f64) -> (f64, f64) {
    let s = a + b;
    let bb = s - a;
    let e = (a - (s - bb)) + (b - bb);
    (s, e)
}

/// `s + e == a + b` exactly; requires exponent(a) >= exponent(b) or a == 0.
#[inline(always)]
pub(crate) fn fast_two_sum(a: f64, b: f64) -> (f64, f64) {
    let s = a + b;
    let e = (a - s) + b;
    (s, e)
}

/// `x` is NaN (written as a comparison so it is the same IEEE operation everywhere).
#[inline(always)]
#[allow(clippy::eq_op)]
pub(crate) fn is_nan(x: f64) -> bool {
    x != x
}

/// Result of a two-operand function with a NaN operand: the first NaN operand, quieted. Integer
/// operations, so the bits do not depend on code generation. (`x + y` leaves the choice to the
/// compiler and the ISA: LLVM may commute the operands, and x86 returns the first operand while
/// arm64 prefers a signaling NaN; found as a debug-vs-release difference of pow on x86-64.)
#[inline(always)]
pub(crate) fn nan2(x: f64, y: f64) -> f64 {
    let b = if is_nan(x) { asu64(x) } else { asu64(y) };
    asf64(b | 0x0008_0000_0000_0000)
}

/// (h + l) 2^-600 with one rounding, also when the result is subnormal: h + l is rounded at the
/// subnormal quantum (2^-474 before scaling) by adding the anchor +-2^-422, whose binade has
/// exactly that ulp; the scaling of the rounded value is then exact. Plain (h + l) 2^-600 would
/// round twice (53 bits, then the subnormal grid): up to 0.75 ulp. Requires |l| <= ulp(h).
#[inline(always)]
pub(crate) fn unscale600(h: f64, l: f64) -> f64 {
    if h.abs() < pow2(-422) {
        let c = if h < 0.0 { -pow2(-422) } else { pow2(-422) };
        let (s, e) = two_sum(c, h);
        let s2 = s + (e + l);
        return (s2 - c) * pow2(-600);
    }
    (h + l) * pow2(-600)
}

//! Special values (C17 Annex F) and exactly known results, checked bit for bit in the scalar,
//! NEON (special value in either lane, ordinary value in the other) and array form (first
//! element and scalar tail). Generated NaNs must be exactly 0x7ff8000000000000 (GNAN); NaN inputs
//! must come back as a quiet NaN with the input's payload (PNAN).

#![allow(clippy::disallowed_methods)] // std powi only builds exact powers of two and ten here

mod common;
use common::*;

const GNAN: f64 = f64::from_bits(0x7ff8_0000_0000_0000);
const PNAN: f64 = f64::from_bits(0x7ff8_0000_0000_1234); // payload input
const INF: f64 = f64::INFINITY;
const PI_HI: f64 = f64::from_bits(0x400921fb54442d18);
const PIO2_HI: f64 = f64::from_bits(0x3ff921fb54442d18);
const PIO4_HI: f64 = f64::from_bits(0x3fe921fb54442d18);
const P3IO4_HI: f64 = f64::from_bits(0x4002d97c7f3321d2);
const TINY: f64 = f64::from_bits(1); // 2^-1074
const MAXD: f64 = f64::MAX;

fn h(s: &str) -> f64 {
    // hex float "0x1.8p-3" / "-0x1p+2"
    let (neg, s) = s.strip_prefix('-').map_or((false, s), |r| (true, r));
    let s = s.strip_prefix("0x").expect("hex");
    let (m, e) = s.split_once('p').expect("p");
    let (ip, fp) = m.split_once('.').unwrap_or((m, ""));
    let mut mant = u64::from_str_radix(ip, 16).expect("int");
    for c in fp.chars() {
        mant = mant * 16 + c.to_digit(16).expect("digit") as u64;
    }
    let exp: i32 = e.parse::<i32>().expect("exp") - 4 * fp.len() as i32;
    // mant < 2^53 for every literal used here: exact
    let v =
        mant as f64 * 2f64.powi(exp.clamp(-1022, 1023)) * 2f64.powi(exp - exp.clamp(-1022, 1023));
    if neg { -v } else { v }
}

fn cases() -> Vec<(&'static str, f64, f64, f64)> {
    let mut c: Vec<(&'static str, f64, f64, f64)> = vec![
        // exp
        ("exp", 0.0, 0.0, 1.0),
        ("exp_fast", 0.0, 0.0, 1.0),
        ("exp", -0.0, 0.0, 1.0),
        ("exp_fast", -0.0, 0.0, 1.0),
        ("exp", -INF, 0.0, 0.0),
        ("exp_fast", -INF, 0.0, 0.0),
        ("exp", INF, 0.0, INF),
        ("exp_fast", INF, 0.0, INF),
        ("exp", PNAN, 0.0, PNAN),
        ("exp_fast", PNAN, 0.0, PNAN),
        ("exp", 710.0, 0.0, INF),
        ("exp_fast", 710.0, 0.0, INF),
        ("exp", 1e308, 0.0, INF),
        ("exp_fast", 1e308, 0.0, INF),
        ("exp", -746.0, 0.0, 0.0),
        ("exp_fast", -746.0, 0.0, 0.0),
        ("exp", -1e308, 0.0, 0.0),
        ("exp_fast", -1e308, 0.0, 0.0),
        ("exp", -745.2, 0.0, 0.0),
        ("exp_fast", -745.2, 0.0, 0.0),
        ("exp", -745.1, 0.0, TINY),
        ("exp_fast", -745.1, 0.0, TINY),
        ("exp", h("0x1p-60"), 0.0, 1.0),
        ("exp_fast", h("0x1p-60"), 0.0, 1.0),
        ("exp", -h("0x1p-60"), 0.0, 1.0),
        ("exp_fast", -h("0x1p-60"), 0.0, 1.0),
        ("exp", 1.0, 0.0, h("0x1.5bf0a8b145769p+1")),
        ("exp", TINY, 0.0, 1.0),
        ("exp_fast", TINY, 0.0, 1.0),
        ("exp_lim", 0.0, 0.0, 1.0),
        ("exp_fast_lim", 0.0, 0.0, 1.0),
        ("exp_lim", 1.0, 0.0, h("0x1.5bf0a8b145769p+1")),
        // exp2
        ("exp2", 10.0, 0.0, 1024.0),
        ("exp2", -1074.0, 0.0, TINY),
        ("exp2", -1075.0, 0.0, 0.0),
        ("exp2", -1074.5, 0.0, TINY),
        ("exp2", 1023.0, 0.0, h("0x1p1023")),
        ("exp2", 1024.0, 0.0, INF),
        ("exp2", -1022.0, 0.0, h("0x1p-1022")),
        ("exp2", 0.5, 0.0, h("0x1.6a09e667f3bcdp+0")),
        ("exp2", -INF, 0.0, 0.0),
        ("exp2", INF, 0.0, INF),
        ("exp2", PNAN, 0.0, PNAN),
        ("exp2", 0.0, 0.0, 1.0),
        ("exp2", -0.0, 0.0, 1.0),
        ("exp2", -1080.0, 0.0, 0.0),
        // expm1
        ("expm1", 0.0, 0.0, 0.0),
        ("expm1", -0.0, 0.0, -0.0),
        ("expm1", -INF, 0.0, -1.0),
        ("expm1", INF, 0.0, INF),
        ("expm1", PNAN, 0.0, PNAN),
        ("expm1", 1e-300, 0.0, 1e-300),
        ("expm1", -TINY, 0.0, -TINY),
        ("expm1", -50.0, 0.0, -1.0),
        ("expm1", 710.0, 0.0, INF),
        // log family
        ("log", 1.0, 0.0, 0.0),
        ("log_fast", 1.0, 0.0, 0.0),
        ("log", 0.0, 0.0, -INF),
        ("log_fast", 0.0, 0.0, -INF),
        ("log", -0.0, 0.0, -INF),
        ("log_fast", -0.0, 0.0, -INF),
        ("log", -1.0, 0.0, GNAN),
        ("log_fast", -1.0, 0.0, GNAN),
        ("log", -TINY, 0.0, GNAN),
        ("log_fast", -TINY, 0.0, GNAN),
        ("log", INF, 0.0, INF),
        ("log_fast", INF, 0.0, INF),
        ("log", -INF, 0.0, GNAN),
        ("log_fast", -INF, 0.0, GNAN),
        ("log", PNAN, 0.0, PNAN),
        ("log_fast", PNAN, 0.0, PNAN),
        ("log", 2.0, 0.0, h("0x1.62e42fefa39efp-1")),
        ("log_pos", 1.0, 0.0, 0.0),
        ("log_pos", 2.0, 0.0, h("0x1.62e42fefa39efp-1")),
        ("log2", 1.0, 0.0, 0.0),
        ("log2", 1024.0, 0.0, 10.0),
        ("log2", TINY, 0.0, -1074.0),
        ("log2", h("0x1p-1022"), 0.0, -1022.0),
        ("log2", h("0x1p1023"), 0.0, 1023.0),
        ("log2", 0.0, 0.0, -INF),
        ("log2", -2.0, 0.0, GNAN),
        ("log2", INF, 0.0, INF),
        ("log2", PNAN, 0.0, PNAN),
        ("log10", 1.0, 0.0, 0.0),
        ("log10", 0.0, 0.0, -INF),
        ("log10", -1.0, 0.0, GNAN),
        ("log10", INF, 0.0, INF),
        ("log1p", 0.0, 0.0, 0.0),
        ("log1p", -0.0, 0.0, -0.0),
        ("log1p", -1.0, 0.0, -INF),
        ("log1p", -2.0, 0.0, GNAN),
        ("log1p", -INF, 0.0, GNAN),
        ("log1p", INF, 0.0, INF),
        ("log1p", PNAN, 0.0, PNAN),
        ("log1p", TINY, 0.0, TINY),
        ("log1p", 1.0, 0.0, h("0x1.62e42fefa39efp-1")),
        // pow, Annex F F.10.4.4
        ("pow", 0.0, -3.0, INF),
        ("pow", -0.0, -3.0, -INF),
        ("pow", 0.0, -INF, INF),
        ("pow", -0.0, -INF, INF),
        ("pow", 0.0, -2.0, INF),
        ("pow", -0.0, -2.0, INF),
        ("pow", -0.0, -2.5, INF),
        ("pow", 0.0, 3.0, 0.0),
        ("pow", -0.0, 3.0, -0.0),
        ("pow", -0.0, 2.0, 0.0),
        ("pow", -0.0, 2.5, 0.0),
        ("pow", -1.0, INF, 1.0),
        ("pow", -1.0, -INF, 1.0),
        ("pow", 1.0, PNAN, 1.0),
        ("pow", 1.0, -INF, 1.0),
        ("pow", 1.0, 1e300, 1.0),
        ("pow", PNAN, 0.0, 1.0),
        ("pow", PNAN, -0.0, 1.0),
        ("pow", 5.0, -0.0, 1.0),
        ("pow", -2.0, 0.5, GNAN),
        ("pow", -2.0, 1.5, GNAN),
        ("pow", 0.5, -INF, INF),
        ("pow", 2.0, -INF, 0.0),
        ("pow", -0.5, -INF, INF),
        ("pow", 0.5, INF, 0.0),
        ("pow", 2.0, INF, INF),
        ("pow", -2.0, INF, INF),
        ("pow", -INF, -3.0, -0.0),
        ("pow", -INF, -2.0, 0.0),
        ("pow", -INF, -2.5, 0.0),
        ("pow", -INF, 3.0, -INF),
        ("pow", -INF, 2.0, INF),
        ("pow", -INF, 2.5, INF),
        ("pow", INF, -1.0, 0.0),
        ("pow", INF, 0.5, INF),
        ("pow", INF, 3.0, INF),
        ("pow", PNAN, 2.5, PNAN),
        ("pow", 2.5, PNAN, PNAN),
        ("pow", 2.0, 10.0, 1024.0),
        ("pow", -2.0, 3.0, -8.0),
        ("pow", -2.0, -3.0, -0.125),
        ("pow", 10.0, 22.0, 1e22),
        ("pow", 2.0, -1074.0, TINY),
        ("pow", 2.0, -1075.0, 0.0),
        ("pow", -2.0, -1075.0, -0.0),
        ("pow", 2.0, 1024.0, INF),
        ("pow", -2.0, 1025.0, -INF),
        ("pow", 0.5, 1074.0, TINY),
        ("pow", 4.0, 0.5, 2.0),
        ("pow", -0.0, 0.5, 0.0),
        ("pow", -INF, 0.5, INF),
        ("pow", -4.0, 0.5, GNAN),
        ("pow", 3.0, 2.0, 9.0),
        ("pow", h("0x1.8p-537"), 2.0, h("0x1p-1073")),
        ("pow", 7.0, -1.0, 1.0 / 7.0),
        ("pow", 9.0, 1.0, 9.0),
        ("pow", TINY, 0.5, h("0x1p-537")),
        ("pow", TINY, 1.5, 0.0),
        ("pow", 1e300, 1e300, INF),
        ("pow", 1e-300, 1e300, 0.0),
        ("pow", -1e300, 1e300, INF),
        ("pow", 0.999, h("0x1p70"), 0.0),
        ("pow", 1.001, -h("0x1p70"), 0.0),
        ("pow", 1.001, h("0x1p70"), INF),
        ("pow", 2.0, h("0x1p-70"), 1.0),
        ("pow", -8.0, 1.0 / 3.0, GNAN),
        ("pow", -1.0, h("0x1p60"), 1.0),
        ("pow", -1.0, h("0x1p60") + h("0x1p8"), 1.0),
        ("pow", -1.0, 9007199254740991.0, -1.0),
        // sqrt
        ("sqrt", -0.0, 0.0, -0.0),
        ("sqrt", 0.0, 0.0, 0.0),
        ("sqrt", -1.0, 0.0, GNAN),
        ("sqrt", -INF, 0.0, GNAN),
        ("sqrt", INF, 0.0, INF),
        ("sqrt", 4.0, 0.0, 2.0),
        ("sqrt", PNAN, 0.0, PNAN),
        ("sqrt", TINY, 0.0, h("0x1p-537")),
        // trig
        ("sin", 0.0, 0.0, 0.0),
        ("sin", -0.0, 0.0, -0.0),
        ("sin", INF, 0.0, GNAN),
        ("sin", -INF, 0.0, GNAN),
        ("sin", PNAN, 0.0, PNAN),
        ("sin", TINY, 0.0, TINY),
        ("sin", -1e-30, 0.0, -1e-30),
        ("sin", h("0x1.6ac5b262ca1ffp+849"), 0.0, 1.0),
        ("cos", 0.0, 0.0, 1.0),
        ("cos", -0.0, 0.0, 1.0),
        ("cos", INF, 0.0, GNAN),
        ("cos", -INF, 0.0, GNAN),
        ("cos", PNAN, 0.0, PNAN),
        ("cos", 1e-30, 0.0, 1.0),
        (
            "cos",
            h("0x1.6ac5b262ca1ffp+849"),
            0.0,
            -h("0x1.14ae72e6ba22fp-61"),
        ),
        ("sin_lim", -0.0, 0.0, -0.0),
        ("cos_lim", 0.0, 0.0, 1.0),
        ("tan", 0.0, 0.0, 0.0),
        ("tan", -0.0, 0.0, -0.0),
        ("tan", INF, 0.0, GNAN),
        ("tan", -INF, 0.0, GNAN),
        ("tan", PNAN, 0.0, PNAN),
        ("tan", TINY, 0.0, TINY),
        ("tan", -1e-30, 0.0, -1e-30),
        ("atan", 0.0, 0.0, 0.0),
        ("atan", -0.0, 0.0, -0.0),
        ("atan", INF, 0.0, PIO2_HI),
        ("atan", -INF, 0.0, -PIO2_HI),
        ("atan", PNAN, 0.0, PNAN),
        ("atan", 1.0, 0.0, PIO4_HI),
        ("atan", -1.0, 0.0, -PIO4_HI),
        ("atan", TINY, 0.0, TINY),
        ("atan", 1e300, 0.0, PIO2_HI),
        ("asin", 0.0, 0.0, 0.0),
        ("asin", -0.0, 0.0, -0.0),
        ("asin", 1.0, 0.0, PIO2_HI),
        ("asin", -1.0, 0.0, -PIO2_HI),
        ("asin", 1.5, 0.0, GNAN),
        ("asin", -1.5, 0.0, GNAN),
        ("asin", INF, 0.0, GNAN),
        ("asin", -INF, 0.0, GNAN),
        ("asin", PNAN, 0.0, PNAN),
        ("asin", TINY, 0.0, TINY),
        ("asin", 0.5, 0.0, h("0x1.0c152382d7366p-1")),
        ("acos", 1.0, 0.0, 0.0),
        ("acos", -1.0, 0.0, PI_HI),
        ("acos", 0.0, 0.0, PIO2_HI),
        ("acos", -0.0, 0.0, PIO2_HI),
        ("acos", 2.0, 0.0, GNAN),
        ("acos", -2.0, 0.0, GNAN),
        ("acos", INF, 0.0, GNAN),
        ("acos", PNAN, 0.0, PNAN),
        ("acos", TINY, 0.0, PIO2_HI),
        ("acos", 0.5, 0.0, h("0x1.0c152382d7366p+0")),
        // atan2(y, x), F.10.1.4
        ("atan2", 0.0, -0.0, PI_HI),
        ("atan2", -0.0, -0.0, -PI_HI),
        ("atan2", 0.0, 0.0, 0.0),
        ("atan2", -0.0, 0.0, -0.0),
        ("atan2", 0.0, -1.0, PI_HI),
        ("atan2", -0.0, -1.0, -PI_HI),
        ("atan2", 0.0, 1.0, 0.0),
        ("atan2", -0.0, 1.0, -0.0),
        ("atan2", -1.0, 0.0, -PIO2_HI),
        ("atan2", -1.0, -0.0, -PIO2_HI),
        ("atan2", 1.0, 0.0, PIO2_HI),
        ("atan2", 1.0, -0.0, PIO2_HI),
        ("atan2", 1.0, -INF, PI_HI),
        ("atan2", -1.0, -INF, -PI_HI),
        ("atan2", 1.0, INF, 0.0),
        ("atan2", -1.0, INF, -0.0),
        ("atan2", INF, 1.0, PIO2_HI),
        ("atan2", -INF, 1.0, -PIO2_HI),
        ("atan2", INF, -INF, P3IO4_HI),
        ("atan2", -INF, -INF, -P3IO4_HI),
        ("atan2", INF, INF, PIO4_HI),
        ("atan2", -INF, INF, -PIO4_HI),
        ("atan2", PNAN, 1.0, PNAN),
        ("atan2", 1.0, PNAN, PNAN),
        ("atan2", 1.0, 1.0, PIO4_HI),
        ("atan2", -1.0, -1.0, -P3IO4_HI),
        ("atan2", TINY, 1.0, TINY),
        ("atan2", TINY, -1.0, PI_HI),
        ("atan2", 1.0, TINY, PIO2_HI),
        ("atan2", h("0x1p1023"), h("0x1p-1000"), PIO2_HI),
        ("atan2", 3e-320, 3e-320, PIO4_HI),
        ("atan2", h("0x1p1023"), h("0x1p1023"), PIO4_HI),
        ("atan2", -TINY, -h("0x1p1023"), -PI_HI),
        // hyperbolic
        ("tanh", 0.0, 0.0, 0.0),
        ("tanh", -0.0, 0.0, -0.0),
        ("tanh", INF, 0.0, 1.0),
        ("tanh", -INF, 0.0, -1.0),
        ("tanh", PNAN, 0.0, PNAN),
        ("tanh", 30.0, 0.0, 1.0),
        ("tanh", -30.0, 0.0, -1.0),
        ("tanh", TINY, 0.0, TINY),
        ("sinh", 0.0, 0.0, 0.0),
        ("sinh", -0.0, 0.0, -0.0),
        ("sinh", INF, 0.0, INF),
        ("sinh", -INF, 0.0, -INF),
        ("sinh", PNAN, 0.0, PNAN),
        ("sinh", 711.0, 0.0, INF),
        ("sinh", -711.0, 0.0, -INF),
        ("sinh", -TINY, 0.0, -TINY),
        ("cosh", 0.0, 0.0, 1.0),
        ("cosh", -0.0, 0.0, 1.0),
        ("cosh", INF, 0.0, INF),
        ("cosh", -INF, 0.0, INF),
        ("cosh", PNAN, 0.0, PNAN),
        ("cosh", 711.0, 0.0, INF),
        ("cosh", -711.0, 0.0, INF),
        ("cosh", 1e-300, 0.0, 1.0),
        ("asinh", 0.0, 0.0, 0.0),
        ("asinh", -0.0, 0.0, -0.0),
        ("asinh", INF, 0.0, INF),
        ("asinh", -INF, 0.0, -INF),
        ("asinh", PNAN, 0.0, PNAN),
        ("asinh", TINY, 0.0, TINY),
        ("asinh", MAXD, 0.0, h("0x1.633ce8fb9f87ep+9")),
        ("acosh", 1.0, 0.0, 0.0),
        ("acosh", 0.5, 0.0, GNAN),
        ("acosh", 0.0, 0.0, GNAN),
        ("acosh", -0.0, 0.0, GNAN),
        ("acosh", -INF, 0.0, GNAN),
        ("acosh", INF, 0.0, INF),
        ("acosh", PNAN, 0.0, PNAN),
        ("acosh", MAXD, 0.0, h("0x1.633ce8fb9f87ep+9")),
        ("atanh", 0.0, 0.0, 0.0),
        ("atanh", -0.0, 0.0, -0.0),
        ("atanh", 1.0, 0.0, INF),
        ("atanh", -1.0, 0.0, -INF),
        ("atanh", 2.0, 0.0, GNAN),
        ("atanh", INF, 0.0, GNAN),
        ("atanh", -INF, 0.0, GNAN),
        ("atanh", PNAN, 0.0, PNAN),
        ("atanh", TINY, 0.0, TINY),
        ("atanh", -TINY, 0.0, -TINY),
        // cbrt
        ("cbrt", 0.0, 0.0, 0.0),
        ("cbrt", -0.0, 0.0, -0.0),
        ("cbrt", INF, 0.0, INF),
        ("cbrt", -INF, 0.0, -INF),
        ("cbrt", PNAN, 0.0, PNAN),
        ("cbrt", 8.0, 0.0, 2.0),
        ("cbrt", -27.0, 0.0, -3.0),
        ("cbrt", 0.125, 0.0, 0.5),
        ("cbrt", TINY, 0.0, h("0x1p-358")),
        ("cbrt", 1e300, 0.0, 1e100),
        ("cbrt", 1.0, 0.0, 1.0),
        ("cbrt", -1.0, 0.0, -1.0),
        // hypot, F.10.4.3
        ("hypot", INF, PNAN, INF),
        ("hypot", PNAN, -INF, INF),
        ("hypot", -INF, 1.0, INF),
        ("hypot", 1.0, -INF, INF),
        ("hypot", -3.0, 0.0, 3.0),
        ("hypot", 0.0, -3.0, 3.0),
        ("hypot", -0.0, -0.0, 0.0),
        ("hypot", 3.0, 4.0, 5.0),
        ("hypot", -3.0, -4.0, 5.0),
        ("hypot", PNAN, 1.0, PNAN),
        ("hypot", 1.0, PNAN, PNAN),
        ("hypot", MAXD, MAXD, INF),
        ("hypot", TINY, TINY, TINY),
        ("hypot", 3e300, 4e300, 5e300),
        ("hypot", 3e-310, 4e-310, 5e-310),
        ("hypot", 1.0, h("0x1p-60"), 1.0),
        // erf / erfc
        ("erf", 0.0, 0.0, 0.0),
        ("erf", -0.0, 0.0, -0.0),
        ("erf", INF, 0.0, 1.0),
        ("erf", -INF, 0.0, -1.0),
        ("erf", PNAN, 0.0, PNAN),
        ("erf", 10.0, 0.0, 1.0),
        ("erf", -10.0, 0.0, -1.0),
        ("erf", 6.0, 0.0, 1.0),
        ("erfc", 0.0, 0.0, 1.0),
        ("erfc", -0.0, 0.0, 1.0),
        ("erfc", INF, 0.0, 0.0),
        ("erfc", -INF, 0.0, 2.0),
        ("erfc", PNAN, 0.0, PNAN),
        ("erfc", 30.0, 0.0, 0.0),
        ("erfc", -30.0, 0.0, 2.0),
        ("erfc", 28.0, 0.0, 0.0),
        // fmod, F.10.7.1
        ("fmod", 0.0, 1.0, 0.0),
        ("fmod", -0.0, 1.0, -0.0),
        ("fmod", 0.0, INF, 0.0),
        ("fmod", 2.5, INF, 2.5),
        ("fmod", -2.5, -INF, -2.5),
        ("fmod", INF, 2.0, GNAN),
        ("fmod", -INF, 2.0, GNAN),
        ("fmod", 2.0, 0.0, GNAN),
        ("fmod", 2.0, -0.0, GNAN),
        ("fmod", PNAN, 1.0, PNAN),
        ("fmod", 1.0, PNAN, PNAN),
        ("fmod", 5.5, 2.0, 1.5),
        ("fmod", -5.5, 2.0, -1.5),
        ("fmod", 5.5, -2.0, 1.5),
        ("fmod", 4.0, 2.0, 0.0),
        ("fmod", -4.0, 2.0, -0.0),
        ("fmod", 5.0 * TINY, 2.0 * TINY, TINY),
        ("fmod", MAXD, TINY, 0.0),
        ("fmod", 1.0, 3.0, 1.0),
        ("fmod", 1e300, 1e-300, h("0x1.4f722a6f79f9cp-998")),
        ("fmod", h("0x1p1023"), 3.0, 2.0),
        ("fmod", 7.0, 7.0, 0.0),
        ("fmod", -7.0, 7.0, -0.0),
    ];
    // exact powers
    for k in 0..=22 {
        c.push(("log10", 10f64.powi(k), 0.0, k as f64));
    }
    for k in -1074..=1023 {
        c.push((
            "log2",
            h("0x1p0") * 2f64.powi(k.clamp(-1022, 1023)) * 2f64.powi(k - k.clamp(-1022, 1023)),
            0.0,
            k as f64,
        ));
    }
    c
}

fn ok(got: f64, want: f64, x: f64, y: f64) -> bool {
    if want.is_nan() {
        if same(want, GNAN) {
            return same(got, GNAN);
        }
        // propagated: quiet NaN with the payload of the NaN argument
        let pay = if x.is_nan() { x.to_bits() } else { y.to_bits() };
        let q = 0x0008_0000_0000_0000u64;
        return got.is_nan() && (got.to_bits() | q) == (pay | q);
    }
    same(got, want)
}

#[test]
fn annex_f_and_exact_values() {
    let funcs = funcs();
    let mut bad = Vec::new();
    let mut n = 0;
    for (name, x, y, want) in cases() {
        let f = funcs
            .iter()
            .find(|f| f.name == name)
            .unwrap_or_else(|| panic!("unknown fn {name}"));
        let s = (f.s)(x, y);
        let va = (f.v)([x, 0.75], [y, 1.25])[0];
        let vb = (f.v)([1.5, x], [0.5, y])[1];
        let mut out = [0.0; 3];
        (f.a)(&mut out, &[x, x, x], &[y, y, y]);
        for (what, got) in [
            ("scalar", s),
            ("v2 lane0", va),
            ("v2 lane1", vb),
            ("array", out[0]),
            ("array tail", out[2]),
        ] {
            n += 1;
            if !ok(got, want, x, y) {
                bad.push(format!(
                    "{what} {name}({x:e}, {y:e}): got {got:e} ({:#018x}) want {want:e}",
                    got.to_bits()
                ));
            }
        }
    }
    assert!(
        bad.is_empty(),
        "{} of {n} checks failed:\n{}",
        bad.len(),
        bad.join("\n")
    );
}

#[test]
fn sincos_and_powi_entry_points() {
    let xs = [
        0.0,
        -0.0,
        1.0,
        -2.5,
        1e-300,
        3e8,
        1e300,
        f64::INFINITY,
        f64::NAN,
        0.79,
        100.0,
    ];
    for &x in &xs {
        let (s, c) = fs_libm::sincos(x);
        assert!(
            same(s, fs_libm::sin(x)) && same(c, fs_libm::cos(x)),
            "sincos({x:e})"
        );
        #[cfg(any(
            target_arch = "aarch64",
            all(target_family = "wasm", target_feature = "relaxed-simd")
        ))]
        {
            #[cfg(target_arch = "aarch64")]
            use fs_libm::neon;
            #[cfg(target_family = "wasm")]
            use fs_libm::wasm as neon;
            let (vs, vc) = neon::sincos(neon::from_lanes(x, 0.3));
            assert!(
                same(neon::to_lanes(vs)[0], s) && same(neon::to_lanes(vc)[0], c),
                "neon sincos({x:e})"
            );
        }
    }
    assert!(same(fs_libm::powi(2.0, 10), 1024.0));
    assert!(same(fs_libm::powi(-2.0, 3), -8.0));
    assert!(same(fs_libm::powi(2.0, -1074), TINY));
    assert!(same(fs_libm::powi(0.0, -1), f64::INFINITY));
    assert!(same(fs_libm::powi(-0.0, -1), f64::NEG_INFINITY));
    assert!(same(fs_libm::powi(f64::NAN, 0), 1.0));
    assert!(same(fs_libm::powi(10.0, 22), 1e22));
}

/// Two NaN operands: the first NaN operand, quieted, in every build profile and on every ISA
/// (`x + y` left the choice to the compiler: pow differed between debug and release on x86-64).
#[test]
fn nan_operands_propagate_the_first_nan() {
    let snan_neg = f64::from_bits(0xfff6_a8bb_fd1b_4fb3);
    let snan = f64::from_bits(0x7ff1_acc5_d238_3b48);
    let qnan = f64::from_bits(0x7ff8_0000_0000_0000);
    let qnan2 = f64::from_bits(0x7ffb_79ef_fa46_a8be);
    let quiet = |v: f64| v.to_bits() | 0x0008_0000_0000_0000;
    type F2 = fn(f64, f64) -> f64;
    let fs: [(&str, F2); 4] = [
        ("pow", fs_libm::pow),
        ("atan2", fs_libm::atan2),
        ("hypot", fs_libm::hypot),
        ("fmod", fs_libm::fmod),
    ];
    for (name, f) in fs {
        for (x, y) in [(snan_neg, qnan), (snan, qnan), (qnan, qnan2), (qnan2, snan)] {
            let (x, y) = (std::hint::black_box(x), std::hint::black_box(y));
            let (xb, yb) = (x.to_bits(), y.to_bits());
            assert_eq!(f(x, y).to_bits(), quiet(x), "{name}({xb:#x}, {yb:#x})");
        }
        // one NaN operand (all four return NaN here)
        let (a, n, s) = (std::hint::black_box(2.5), qnan2, snan);
        assert_eq!(f(a, n).to_bits(), quiet(n), "{name}(2.5, NaN)");
        assert_eq!(f(s, a).to_bits(), quiet(s), "{name}(sNaN, 2.5)");
    }
}

//! Part of the fastspice BSIM4 port, derived from the UC Berkeley BSIM4.6.1 model (developed
//! by the UC Berkeley BSIM Research Group). Copyright 2006 Regents of the University of
//! California; used under the BSIM4 terms of use (B4TERMS_OF_USE), reproduced in `mod.rs` and
//! `NOTICE.txt` next to this file. Not MIT-0 (THIRD_PARTY.md).
//!
//! Math helpers for the transcribed BSIM4 C code: the C library functions it calls, mapped to
//! the deterministic `fs_libm` (cross-platform bit identity), the SPICE `MAX`/`MIN`
//! macros, and C `%g` formatting for the model's warning texts.

#[inline(always)]
pub fn exp(x: f64) -> f64 {
    fs_libm::exp(x)
}
#[inline(always)]
pub fn log(x: f64) -> f64 {
    fs_libm::log(x)
}
#[inline(always)]
pub fn sqrt(x: f64) -> f64 {
    fs_libm::sqrt(x)
}
#[inline(always)]
pub fn pow(x: f64, y: f64) -> f64 {
    fs_libm::pow(x, y)
}
#[inline(always)]
pub fn atan(x: f64) -> f64 {
    fs_libm::atan(x)
}
#[inline(always)]
pub fn fabs(x: f64) -> f64 {
    x.abs()
}
/// SPICE `MAX(a, b)`: `((a) > (b) ? (a) : (b))`.
#[inline(always)]
pub fn max_(a: f64, b: f64) -> f64 {
    if a > b { a } else { b }
}
/// SPICE `MIN(a, b)`: `((a) < (b) ? (a) : (b))`.
#[inline(always)]
pub fn min_(a: f64, b: f64) -> f64 {
    if a < b { a } else { b }
}

/// C `printf("%g", x)`: 6 significant digits, trailing zeros removed, exponent with at least two
/// digits (`-1e-09`, `0.0005`, `1e+18`).
pub fn fmt_g(x: f64) -> String {
    if x == 0.0 {
        return if x.is_sign_negative() {
            "-0".into()
        } else {
            "0".into()
        };
    }
    if !x.is_finite() {
        return if x.is_nan() {
            "nan".into()
        } else if x > 0.0 {
            "inf".into()
        } else {
            "-inf".into()
        };
    }
    // the exponent after rounding to 6 significant digits
    let e = format!("{x:.5e}");
    let (mant, exp) = e.split_once('e').expect("exp form");
    let exp: i32 = exp.parse().expect("exponent");
    let strip = |s: &str| -> String {
        if s.contains('.') {
            s.trim_end_matches('0').trim_end_matches('.').to_string()
        } else {
            s.to_string()
        }
    };
    if !(-4..6).contains(&exp) {
        let sign = if exp < 0 { '-' } else { '+' };
        format!("{}e{sign}{:02}", strip(mant), exp.abs())
    } else {
        let prec = (5 - exp).max(0) as usize;
        strip(&format!("{x:.prec$}"))
    }
}

#[cfg(test)]
mod tests {
    use super::fmt_g;

    #[test]
    fn printf_g() {
        assert_eq!(fmt_g(-1e-9), "-1e-09");
        assert_eq!(fmt_g(-1e18), "-1e+18");
        assert_eq!(fmt_g(5e-11), "5e-11");
        assert_eq!(fmt_g(-0.01), "-0.01");
        assert_eq!(fmt_g(-1e-7), "-1e-07");
        assert_eq!(fmt_g(1000.0), "1000");
        assert_eq!(fmt_g(0.0005), "0.0005");
        assert_eq!(fmt_g(123456.7), "123457");
        assert_eq!(fmt_g(1234567.0), "1.23457e+06");
        assert_eq!(fmt_g(-1.0), "-1");
    }
}

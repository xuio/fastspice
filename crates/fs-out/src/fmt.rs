//! C `printf` number formats used by LTspice's `.log` and `.raw` files, written out exactly.
//!
//! Rust's float formatting is exact (shortest/fixed-precision conversions are correctly rounded,
//! ties to even on the exact binary value), which is what the macOS libc `printf` that LTspice
//! uses does too, so `%g`/`%e` output here is bit-for-bit the C output.

/// C `%.{prec}e` (exponent with sign and at least two digits).
pub fn c_e(x: f64, prec: usize) -> String {
    if !x.is_finite() {
        return nonfinite(x);
    }
    let s = format!("{x:.prec$e}");
    let (mant, exp) = s.split_once('e').expect("e format");
    let e: i32 = exp.parse().expect("exponent");
    format!(
        "{mant}e{}{:02}",
        if e < 0 { '-' } else { '+' },
        e.unsigned_abs()
    )
}

/// C `%g` with `prec` significant digits (LTspice uses 6 in `.log` files).
pub fn c_g(x: f64, prec: usize) -> String {
    if !x.is_finite() {
        return nonfinite(x);
    }
    let p = if prec == 0 { 1 } else { prec };
    if x == 0.0 {
        return if x.is_sign_negative() {
            "-0".into()
        } else {
            "0".into()
        };
    }
    // exponent after rounding to p significant digits
    let s = format!("{x:.prec$e}", prec = p - 1);
    let (_, exp) = s.split_once('e').expect("e format");
    let e: i32 = exp.parse().expect("exponent");
    if e < -4 || e >= p as i32 {
        let (mant, _) = s.split_once('e').expect("e format");
        let mant = strip_zeros(mant);
        format!(
            "{mant}e{}{:02}",
            if e < 0 { '-' } else { '+' },
            e.unsigned_abs()
        )
    } else {
        let decimals = (p as i32 - 1 - e) as usize;
        strip_zeros(&format!("{x:.decimals$}")).to_string()
    }
}

/// `%g` with LTspice's 6 digits.
pub fn g6(x: f64) -> String {
    c_g(x, 6)
}

fn strip_zeros(s: &str) -> &str {
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.')
    } else {
        s
    }
}

fn nonfinite(x: f64) -> String {
    if x.is_nan() {
        // macOS printf prints "nan" for every NaN (LTspice log: `sqrt(-4)=nan`)
        "nan".into()
    } else if x > 0.0 {
        "inf".into()
    } else {
        "-inf".into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn g_matches_c() {
        let cases: &[(f64, &str)] = &[
            (0.437341, "0.437341"),
            (0.0012345, "0.0012345"),
            (1.2288e6, "1.2288e+06"),
            (1e-9, "1e-09"),
            (123456789.0, "1.23457e+08"),
            (1.5e-20, "1.5e-20"),
            (-0.000123456789, "-0.000123457"),
            (4.85723e-18, "4.85723e-18"),
            (0.0001, "0.0001"),
            (0.00001, "1e-05"),
            (100000.0, "100000"),
            (1000000.0, "1e+06"),
            (-5.74096e-05, "-5.74096e-05"),
            (2.0, "2"),
            (0.0, "0"),
            (-0.0, "-0"),
            (f64::INFINITY, "inf"),
            (f64::NEG_INFINITY, "-inf"),
            (f64::NAN, "nan"),
            (999999.5, "1e+06"),
            (0.5, "0.5"),
            (2.5e-7, "2.5e-07"),
            (3.03966e-34, "3.03966e-34"),
        ];
        for &(x, want) in cases {
            assert_eq!(g6(x), want, "{x:e}");
        }
    }

    #[test]
    fn e16_matches_c() {
        assert_eq!(c_e(0.0, 16), "0.0000000000000000e+00");
        assert_eq!(c_e(5e-4, 16), "5.0000000000000001e-04");
        assert_eq!(c_e(-1.5e300, 3), "-1.500e+300");
    }
}

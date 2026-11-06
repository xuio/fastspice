//! SPICE numbers with scale suffixes (ported from the reference converter).
//!
//! `NUM_RE = (?:\d+\.?\d*|\.\d+)(?:[eE][+-]?\d+)?([A-Za-zµ]*)`; the suffix is checked for the
//! prefixes `meg`, `mil`, `gig` first, then its first letter (`t g k m u µ n p f`); any further
//! letters are units and ignored (`10uF`, `2.5V`, `1Meg`). No sign: `-5` is an expression.
//! RKM notation (LTspice 17.2.4, probes lt1/lt2 and `tests/decks/front/fe2/parse/rkm*`):
//! digits right after a scale suffix of an all-digit mantissa are its fraction, the decimal
//! point sits at the suffix (`1k5` = 1.5k, `1meg5` = 1.5meg, `3m3` = 3.3m, `1e3k5` = 1.5e3k);
//! letters after those digits are units (`10u5meg` = 10.5u, `1k5ohm` = 1.5k). After a mantissa
//! with a `.` or a suffix that is no scale the digits are ignored (`1.5k5` = 1.5k, `2V5` = 2).
//!
//! LTspice reads numbers with two parsers (probes `tests/decks/front/parity/num_*`, `sub_*`):
//! - [`si_value`]: literals inside `.param`/`{...}` expressions and subcircuit instance
//!   parameters: the correctly rounded mantissa times the suffix scale;
//! - [`lt_value`] (the netlist parser): plain instance values (`V1 a 0 0.3`), literals in B-source
//!   expressions and `.step` values: the digits as an integer times a correctly rounded power of
//!   ten, `0.3 = 3 * 0.1 = 0.30000000000000004`. Verified for decimal exponents |k| <= 50;
//!   LTspice's power of ten is inexact beyond (1e-100 is 47 ulp off, not reproduced).
//!
//! Values computed by expressions reach devices, B sources (as `.param` references) and
//! subcircuits as 15-significant-digit text ([`round15`]).

use std::borrow::Cow;

/// Scale factors.
/// Scale factor of a suffix as [`letters`] matches it (ASCII letters and `µ`), case-insensitive.
fn scale(suffix: &str) -> f64 {
    let b = suffix.as_bytes();
    let starts = |p: &[u8]| b.len() >= p.len() && b[..p.len()].eq_ignore_ascii_case(p);
    if starts(b"meg") {
        return 1e6;
    }
    if starts(b"mil") {
        return 25.4e-6;
    }
    if starts(b"gig") {
        return 1e9;
    }
    match suffix.chars().next().map(|c| c.to_ascii_lowercase()) {
        Some('t') => 1e12,
        Some('g') => 1e9,
        Some('k') => 1e3,
        Some('m') => 1e-3,
        Some('u') | Some('µ') => 1e-6,
        Some('n') => 1e-9,
        Some('p') => 1e-12,
        Some('f') => 1e-15,
        _ => 1.0,
    }
}

fn digits(b: &[u8], mut i: usize) -> usize {
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    i
}

/// Match `NUM_RE` at the start of `s`: `(end of mantissa+exponent, end of suffix)` in bytes.
pub fn match_number(s: &str) -> Option<(usize, usize)> {
    let b = s.as_bytes();
    let mut i;
    if b.first().is_some_and(|c| c.is_ascii_digit()) {
        i = digits(b, 0);
        if i < b.len() && b[i] == b'.' {
            i = digits(b, i + 1);
        }
    } else if b.first() == Some(&b'.') {
        i = digits(b, 1);
        if i == 1 {
            return None;
        }
    } else {
        return None;
    }
    if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
        let mut j = i + 1;
        if j < b.len() && (b[j] == b'+' || b[j] == b'-') {
            j += 1;
        }
        let k = digits(b, j);
        if k > j {
            i = k;
        }
    }
    let num_end = i;
    i = letters(s, i);
    // RKM tail (module docs): digits after the suffix letters, then letters again (ignored)
    if i > num_end {
        let j = digits(b, i);
        if j > i {
            i = letters(s, j);
        }
    }
    Some((num_end, i))
}

fn letters(s: &str, mut i: usize) -> usize {
    for c in s[i..].chars() {
        if c.is_ascii_alphabetic() || c == 'µ' {
            i += c.len_utf8();
        } else {
            break;
        }
    }
    i
}

/// Mantissa and suffix of a number token matched by [`match_number`] (module docs, RKM): the
/// digits after a scale suffix are the fraction of an all-digit mantissa (`1k5` -> `1.5`, `k`;
/// `1e3k5` -> `1.5e3`, `k`) and are ignored otherwise (`1.5k5`, `2V5`).
fn rkm_split(text: &str, num_end: usize) -> (Cow<'_, str>, &str) {
    let num = &text[..num_end];
    let suf_end = letters(text, num_end);
    let suffix = &text[num_end..suf_end];
    let tail = &text[suf_end..];
    // the common case: no digits after the suffix
    if !tail.as_bytes().first().is_some_and(u8::is_ascii_digit) {
        return (Cow::Borrowed(num), suffix);
    }
    let tail_digits = &tail[..digits(tail.as_bytes(), 0)];
    let (mant, exp) = num.split_at(num.find(['e', 'E']).unwrap_or(num.len()));
    if tail_digits.is_empty() || scale(suffix) == 1.0 || !mant.bytes().all(|c| c.is_ascii_digit()) {
        return (Cow::Borrowed(num), suffix);
    }
    (Cow::Owned(format!("{mant}.{tail_digits}{exp}")), suffix)
}

/// Value of a whole token as a SPICE number, or None.
pub fn si_value(text: &str) -> Option<f64> {
    let (num_end, end) = match_number(text)?;
    if end != text.len() {
        return None;
    }
    let (num, suffix) = rkm_split(text, num_end);
    let base: f64 = num.parse().ok()?;
    let sc = scale(suffix);
    Some(if sc == 1.0 { base } else { base * sc })
}

/// Exact power of ten as a correctly rounded double (decimal string conversion is exact).
fn pow10(k: i32) -> f64 {
    format!("1e{k}").parse().unwrap_or(f64::NAN)
}

/// Exponent shift of a scale suffix; None for `mil` (a factor, not a power of ten).
fn suffix_exp(suffix: &str) -> Option<i32> {
    let s = suffix.to_lowercase();
    if s.starts_with("meg") {
        return Some(6);
    }
    if s.starts_with("mil") {
        return None;
    }
    if s.starts_with("gig") {
        return Some(9);
    }
    Some(match s.chars().next() {
        Some('t') => 12,
        Some('g') => 9,
        Some('k') => 3,
        Some('m') => -3,
        Some('u') | Some('µ') => -6,
        Some('n') => -9,
        Some('p') => -12,
        Some('f') => -15,
        _ => 0,
    })
}

/// LTspice's netlist number model: `digits * 10^k` (module docs). `int`/`frac` are the digit
/// strings of the mantissa, `exp` the decimal exponent.
fn digits_times_pow10(int: &str, frac: &str, exp: i32) -> f64 {
    let all = int.bytes().chain(frac.bytes());
    let mut m: u128 = 0;
    let mut wide = false;
    for d in all.clone() {
        match m
            .checked_mul(10)
            .and_then(|x| x.checked_add(u128::from(d - b'0')))
        {
            Some(x) => m = x,
            None => {
                wide = true;
                break;
            }
        }
    }
    let mf = if wide {
        all.fold(0.0f64, |a, d| a * 10.0 + f64::from(d - b'0'))
    } else {
        m as f64
    };
    let k = exp.saturating_sub(frac.len() as i32);
    if mf == 0.0 { 0.0 } else { mf * pow10(k) }
}

/// Value of a whole token with LTspice's netlist number parser (module docs), or None.
pub fn lt_value(text: &str) -> Option<f64> {
    let (num_end, end) = match_number(text)?;
    if end != text.len() {
        return None;
    }
    let (num, suffix) = rkm_split(text, num_end);
    let (mant, exp) = match num.find(['e', 'E']) {
        Some(i) => (&num[..i], num[i + 1..].parse::<i32>().ok()?),
        None => (&num[..], 0),
    };
    let (int, frac) = mant.split_once('.').unwrap_or((mant, ""));
    Some(match suffix_exp(suffix) {
        Some(se) => digits_times_pow10(int, frac, exp.saturating_add(se)),
        None => digits_times_pow10(int, frac, exp) * scale(suffix),
    })
}

/// `v` as LTspice hands a computed value on: printed with 15 significant digits (C `%.15g`)
/// and read back, with the netlist parser ([`lt_value`], `netlist = true`: device values,
/// `.param`s in B sources) or the expression parser ([`si_value`]: subcircuit parameters).
/// Non-finite values are returned unchanged (the callers decide).
pub fn round15(v: f64, netlist: bool) -> f64 {
    if !v.is_finite() || v == 0.0 {
        return v;
    }
    // `%.15g` = 15 significant digits with trailing zeros stripped; the (digits, exponent) pair
    // is the same whether %g picks fixed or scientific notation.
    let s = format!("{:.14e}", v.abs());
    let (mant, exp) = s.split_once('e').expect("exponent");
    let exp: i32 = exp.parse().expect("exponent digits");
    let digits: String = mant.chars().filter(|c| *c != '.').collect();
    let digits = digits.trim_end_matches('0');
    // digits d1 d2 ... dn with the point after d1: value = digits * 10^(exp - (n - 1))
    let r = if netlist {
        digits_times_pow10(digits, "", exp - (digits.len() as i32 - 1))
    } else {
        format!("{digits}e{}", exp - (digits.len() as i32 - 1))
            .parse()
            .unwrap_or(f64::NAN)
    };
    if v < 0.0 { -r } else { r }
}

/// A number with an optional leading sign (`-5`, `+1u`).
pub fn signed_value(text: &str) -> Option<f64> {
    let t = text.trim();
    if let Some(r) = t.strip_prefix('-') {
        si_value(r).map(|v| -v)
    } else if let Some(r) = t.strip_prefix('+') {
        si_value(r)
    } else {
        si_value(t)
    }
}

#[cfg(test)]
#[allow(clippy::excessive_precision, clippy::approx_constant)] // LTspice raw doubles
mod tests {
    use super::*;

    #[test]
    fn suffixes() {
        assert_eq!(si_value("10k"), Some(10e3));
        assert_eq!(si_value("1Meg"), Some(1e6));
        assert_eq!(si_value("1MEGohm"), Some(1e6));
        assert_eq!(si_value("2mil"), Some(2.0 * 25.4e-6));
        assert_eq!(si_value("1gig"), Some(1e9));
        assert_eq!(si_value("10uF"), Some(10.0 * 1e-6));
        assert_eq!(si_value("4.7µ"), Some(4.7 * 1e-6));
        assert_eq!(si_value("2.5V"), Some(2.5));
        assert_eq!(si_value("1m"), Some(1e-3));
        assert_eq!(si_value("1e-3"), Some(1e-3));
        assert_eq!(si_value("1e"), Some(1.0));
        assert_eq!(si_value("1."), Some(1.0));
        assert_eq!(si_value(".5"), Some(0.5));
        assert_eq!(si_value("1.e3k"), Some(1e6));
        assert_eq!(si_value("1f"), Some(1e-15));
        assert_eq!(si_value("3t"), Some(3e12));
        assert_eq!(si_value("x"), None);
        assert_eq!(si_value("-1"), None);
        assert_eq!(si_value("1k2"), Some(1.2e3));
        assert_eq!(si_value("1meg5"), Some(1.5e6));
        assert_eq!(si_value("10u5meg"), Some(10.5e-6));
        assert_eq!(si_value("1.5k5"), Some(1.5e3));
        assert_eq!(si_value("1k5ohm"), Some(1.5e3));
        assert_eq!(si_value("1e3k5"), Some(1.5e6));
        assert_eq!(si_value("2V5"), Some(2.0));
        assert_eq!(lt_value("3m3"), Some(33.0 * 1e-4));
        assert_eq!(lt_value("1k5"), Some(1500.0));
        assert_eq!(signed_value("-1k"), Some(-1e3));
    }

    /// `scale` without allocating = the `to_lowercase` form it replaced, on every suffix shape
    /// [`letters`] can produce (ASCII letters, `µ`).
    #[test]
    fn scale_matches_lowercase_form() {
        fn reference(suffix: &str) -> f64 {
            let s = suffix.to_lowercase();
            for (p, v) in [("meg", 1e6), ("mil", 25.4e-6), ("gig", 1e9)] {
                if s.starts_with(p) {
                    return v;
                }
            }
            match s.chars().next() {
                Some('t') => 1e12,
                Some('g') => 1e9,
                Some('k') => 1e3,
                Some('m') => 1e-3,
                Some('u') | Some('µ') => 1e-6,
                Some('n') => 1e-9,
                Some('p') => 1e-12,
                Some('f') => 1e-15,
                _ => 1.0,
            }
        }
        let cases = [
            "", "k", "K", "meg", "MEG", "MeG", "me", "Mil", "MILs", "gig", "GIGa", "g", "T", "m",
            "M", "u", "U", "µ", "µF", "n", "N", "p", "P", "f", "F", "V", "ohm", "Ohm", "x",
            "megohm", "mi",
        ];
        for s in cases {
            assert_eq!(scale(s).to_bits(), reference(s).to_bits(), "{s:?}");
        }
    }

    /// LTspice raw values of B-source / V-source literals (probe parity/num_b, num_v, num_exp).
    #[test]
    fn netlist_parser_matches_ltspice() {
        let cases: [(&str, f64); 22] = [
            ("0.1", 0.1),
            ("0.3", 0.30000000000000004),
            ("1e-12", 1e-12),
            ("0.333333333333333", 0.33333333333333304),
            ("1.5707963267949", 1.5707963267949),
            ("2.2u", 2.2e-06),
            ("4.7k", 4700.0),
            ("1e23", 1e23),
            ("1.23456789012345e-5", 1.23456789012345e-05),
            ("5u", 4.9999999999999996e-06),
            ("1meg", 1e6),
            ("9007199254740993", 9007199254740992.0),
            ("0.1e1", 1.0),
            ("100e-3", 0.1),
            ("123456789.123456789", 123456789.12345679),
            ("7e-9", 7.000000000000001e-09),
            ("6.02214e23", 6.02214e+23),
            ("2.5e-10", 2.4999999999999996e-10),
            ("3e-30", 3.0000000000000003e-30),
            ("2.2e-33", 2.1999999999999997e-33),
            ("47e-27", 4.7000000000000005e-26),
            ("1e-50", 1e-50),
        ];
        for (t, want) in cases {
            assert_eq!(lt_value(t), Some(want), "{t}");
        }
    }

    /// Computed values handed on as 15-digit text (probes parity/sub_b, sub_chain, sub_where).
    #[test]
    fn round15_matches_ltspice() {
        assert_eq!(round15(1.0 / 3.0, true), 0.33333333333333304);
        assert_eq!(round15(1.0 / 3.0, false), 0.333333333333333);
        assert_eq!(round15(std::f64::consts::PI, true), 3.14159265358979);
        assert_eq!(round15(2f64.sqrt(), true), 1.4142135623731);
        assert_eq!(round15(2.0 / 3.0 * 1e-12, true), 6.66666666666667e-13);
        assert_eq!(round15(1e15 / 3.0, true), 333333333333333.0);
        assert_eq!(round15(fs_libm::exp(1.0), true), 2.71828182845905);
        assert_eq!(round15(0.3, true), 0.30000000000000004);
        assert_eq!(round15(9007199254740993.0, true), 9007199254740990.0);
        assert_eq!(round15(-0.1, true), -0.1);
        assert_eq!(round15(f64::INFINITY, true), f64::INFINITY);
    }
}

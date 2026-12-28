//! IBIS numbers. Not the SPICE rules: `M` is mega (milli in SPICE), the letters are
//! case-sensitive, and only the first letter after the digits counts ("SYNTAX RULES", item 8).

/// A number of the file; `NA` is NaN.
#[derive(Clone, Copy, Debug)]
pub struct Number {
    pub value: f64,
    /// The first letter when it is neither a scaling factor nor a usual unit (`K`, `U`, ...):
    /// read without scaling, as the format says, but probably not what was meant.
    pub odd_unit: Option<char>,
}

/// Parses `s`; `None` if it is no number (or not a finite one). `NA` in any case gives NaN.
pub fn number(s: &[u8]) -> Option<Number> {
    if s.eq_ignore_ascii_case(b"NA") {
        return Some(Number {
            value: f64::NAN,
            odd_unit: None,
        });
    }
    let digits = |mut i: usize| {
        let from = i;
        while i < s.len() && s[i].is_ascii_digit() {
            i += 1;
        }
        (i, i - from)
    };
    let sign = usize::from(matches!(s.first(), Some(b'+' | b'-')));
    let (mut i, mut n) = digits(sign);
    if s.get(i) == Some(&b'.') {
        let (j, m) = digits(i + 1);
        (i, n) = (j, n + m);
    }
    if n == 0 {
        return None;
    }
    let mantissa = i;
    if matches!(s.get(i), Some(b'e' | b'E')) {
        let from = i + 1 + usize::from(matches!(s.get(i + 1), Some(b'+' | b'-')));
        let (j, m) = digits(from);
        if m > 0 {
            i = j;
        }
    }
    let mut odd_unit = None;
    let scale = match s.get(i) {
        Some(b'T') => 12,
        Some(b'G') => 9,
        Some(b'M') => 6,
        Some(b'k') => 3,
        Some(b'm') => -3,
        Some(b'u') => -6,
        Some(b'n') => -9,
        Some(b'p') => -12,
        Some(b'f') => -15,
        None => 0,
        Some(b'V' | b'v' | b'A' | b'a' | b'O' | b'o' | b'F' | b'H' | b'h' | b's' | b'S' | b'C') => {
            0
        }
        Some(c) if c.is_ascii_alphabetic() => {
            odd_unit = Some(*c as char);
            0
        }
        Some(_) => return None,
    };
    // the scaling goes into the decimal exponent, so "1.1n" is the same double as "1.1e-9"
    let digits = std::str::from_utf8(&s[..mantissa]).ok()?;
    let exp = std::str::from_utf8(&s[mantissa..i]).ok()?;
    let exp: i32 = match exp.get(1..) {
        Some(e) => e.parse().ok()?,
        None => 0,
    };
    let value: f64 = format!("{digits}e{}", exp.checked_add(scale)?)
        .parse()
        .ok()?;
    // the rest must be a unit, not a second number
    let unit = &s[i..];
    if !unit.iter().all(u8::is_ascii_alphabetic) || !value.is_finite() {
        return None;
    }
    Some(Number { value, odd_unit })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scaling_letters() {
        let v = |s: &str| number(s.as_bytes()).map(|n| n.value);
        for (s, x) in [
            ("1M", 1e6),
            ("1m", 1e-3),
            ("1MEG", 1e6),
            ("-2.5mA", -2.5e-3),
            ("1.23pF", 1.23e-12),
            ("15.0nH", 15e-9),
            ("330ohm", 330.0),
            (".5V", 0.5),
            ("5.", 5.0),
            ("+1e-9s", 1e-9),
            ("1.2E+3V", 1200.0),
            ("10f", 1e-14),
            ("10F", 10.0),
            ("1T", 1e12),
            ("2k", 2000.0),
            ("0", 0.0),
            ("1.1nH", 1.1e-9),
            ("4.7e-3u", 4.7e-9),
        ] {
            assert_eq!(v(s), Some(x), "{s}");
        }
        assert!(v("NA").unwrap().is_nan() && v("na").unwrap().is_nan());
        for s in [
            "", "-", ".", "V", "1.2.3", "1,5", "1e999", "nan", "inf", "0x10", "1-2", "1\u{b5}F",
        ] {
            assert!(number(s.as_bytes()).is_none(), "{s}");
        }
        // the value the format prescribes, with a mark
        let k = number(b"50K").unwrap();
        assert_eq!((k.value, k.odd_unit), (50.0, Some('K')));
        assert_eq!(number(b"1e").unwrap().odd_unit, Some('e'));
        assert_eq!(number(b"5V").unwrap().odd_unit, None);
    }
}

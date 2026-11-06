//! SPICE numbers with scale suffixes, as `si_value` reads them
//! (validated against LTspice): `(\d+\.?\d*|\.\d+)([eE][+-]?\d+)?[A-Za-zµ]*`, trailing letters
//! after the suffix are units. Value = `float(base) * scale` (one IEEE multiply).

/// Value of a number with optional suffix, or `None` if `text` is not a number.
pub fn si_value(text: &str) -> Option<f64> {
    let (base_len, rest) = number_prefix(text)?;
    if !rest.chars().all(|c| c.is_ascii_alphabetic() || c == 'µ') {
        return None;
    }
    let base: f64 = text[..base_len].parse().ok()?;
    let s = rest.to_lowercase();
    let scale = if s.starts_with("meg") {
        1e6
    } else if s.starts_with("mil") {
        25.4e-6
    } else if s.starts_with("gig") {
        1e9
    } else {
        match s.chars().next() {
            Some('t') => 1e12,
            Some('g') => 1e9,
            Some('k') => 1e3,
            Some('m') => 1e-3,
            Some('u') | Some('µ') => 1e-6,
            Some('n') => 1e-9,
            Some('p') => 1e-12,
            Some('f') => 1e-15,
            _ => return Some(base),
        }
    };
    Some(base * scale)
}

/// Length of the numeric part `(\d+\.?\d*|\.\d+)([eE][+-]?\d+)?` at the start of `s`, and the
/// rest. `None` if `s` does not start with a number.
pub(crate) fn number_prefix(s: &str) -> Option<(usize, &str)> {
    let b = s.as_bytes();
    let mut i = 0;
    let digits = |i: &mut usize| {
        let st = *i;
        while *i < b.len() && b[*i].is_ascii_digit() {
            *i += 1;
        }
        *i - st
    };
    if digits(&mut i) > 0 {
        if i < b.len() && b[i] == b'.' {
            i += 1;
            digits(&mut i);
        }
    } else if i < b.len() && b[i] == b'.' {
        i += 1;
        if digits(&mut i) == 0 {
            return None;
        }
    } else {
        return None;
    }
    // optional exponent, only if followed by at least one digit
    if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
        let mut j = i + 1;
        if j < b.len() && (b[j] == b'+' || b[j] == b'-') {
            j += 1;
        }
        let st = j;
        while j < b.len() && b[j].is_ascii_digit() {
            j += 1;
        }
        if j > st {
            i = j;
        }
    }
    Some((i, &s[i..]))
}

#[cfg(test)]
mod tests {
    use super::si_value;

    #[test]
    fn suffixes() {
        assert_eq!(si_value("1.2345m"), Some(1.2345 * 1e-3));
        assert_eq!(si_value("1Meg"), Some(1e6));
        assert_eq!(si_value("2MEGohm"), Some(2e6));
        assert_eq!(si_value("10mil"), Some(10.0 * 25.4e-6));
        assert_eq!(si_value(".5"), Some(0.5));
        assert_eq!(si_value("3."), Some(3.0));
        assert_eq!(si_value("1e3k"), Some(1e3 * 1e3));
        assert_eq!(si_value("2exp"), Some(2.0));
        assert_eq!(si_value("4µF"), Some(4.0 * 1e-6));
        assert_eq!(si_value("5V"), Some(5.0));
        assert_eq!(si_value("1e-3"), Some(1e-3));
        assert_eq!(si_value("abc"), None);
        assert_eq!(si_value("1.2.3"), None);
        assert_eq!(si_value("-1"), None);
        assert_eq!(si_value("."), None);
    }
}

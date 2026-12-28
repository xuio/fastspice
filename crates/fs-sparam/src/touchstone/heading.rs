//! The frequency unit in a comment line that is the heading of the columns.

/// The names of the units, with their decimal exponents.
const UNITS: [(&str, i64); 5] = [("Hz", 0), ("kHz", 3), ("MHz", 6), ("GHz", 9), ("THz", 12)];

/// The unit with the decimal exponent `exp`.
pub(super) fn unit_name(exp: i64) -> &'static str {
    (UNITS.iter())
        .find(|u| u.1 == exp)
        .map_or("another unit", |u| u.0)
}

/// Words that say what a column holds, beside the name of the entry.
const PARTS: &str = "m a r i p ma ri db mag magnitude lin abs re real im imag ang angle arg phase pha \
                     deg degree degrees rad";

fn part(w: &str) -> bool {
    PARTS.split(' ').any(|p| p == w)
}

/// Splits the letters at the start off, in lower case.
fn letters(l: &[u8]) -> (String, &[u8]) {
    let n = l.iter().take_while(|c| c.is_ascii_alphabetic()).count();
    let w = l[..n].iter().map(|c| c.to_ascii_lowercase() as char);
    (w.collect(), &l[n..])
}

/// The text from the next letter or digit on.
fn next(l: &[u8]) -> &[u8] {
    let n = l.iter().take_while(|c| !c.is_ascii_alphanumeric()).count();
    &l[n..]
}

/// `11`, `(2,1)`, `10_1`: do the two indices of an entry stand here?
fn indices(l: &[u8]) -> bool {
    let l = match l {
        [b'(' | b'[' | b'_', t @ ..] => t,
        _ => l,
    };
    let digits = l.iter().take_while(|c| c.is_ascii_digit()).count();
    match &l[digits..] {
        _ if digits == 0 => false,
        [b',' | b'_' | b'.' | b':' | b';' | b'-', t @ ..] => {
            digits > 1 || next(t).first().is_some_and(u8::is_ascii_digit)
        }
        _ => digits > 1,
    }
}

/// Is `w` the name of an S, Y or Z entry, alone (`s`, `sdd`) or with its part before it (`dbs`)?
fn entry(w: &str) -> bool {
    matches!(w, "sdd" | "sdc" | "scd" | "scc")
        || (w.strip_suffix(['s', 'y', 'z'])).is_some_and(|p| p.is_empty() || part(p))
}

/// The decimal exponent of the frequency unit when the comment `l` (with its comment sign) is the
/// heading of the columns: a unit, or a word for the frequency with a unit (`MHZ`, `freq[Hz]`,
/// `FREQ.GHZ`), and after it nothing but the names of S, Y or Z columns (`S11(MAG/ANG)`,
/// `Real(S21)`, `dbS12`). Every word must be known: other text about frequencies does not count.
pub(super) fn heading_unit(l: &[u8]) -> Option<i64> {
    if !l.is_ascii() {
        return None;
    }
    let (mut w, mut rest) = letters(next(l));
    let after = (["frequency", "freq", "f"].iter()).find_map(|f| w.strip_prefix(f));
    if let Some(unit) = after {
        if unit.is_empty() {
            (w, rest) = letters(next(rest));
        } else {
            // `FreqGHz` is one word
            w = unit.to_string();
        }
    }
    let exp = UNITS.iter().find(|u| u.0.eq_ignore_ascii_case(&w))?.1;
    let mut named = false;
    loop {
        rest = next(rest);
        if rest.is_empty() {
            return named.then_some(exp);
        }
        let w;
        (w, rest) = letters(rest);
        if w.is_empty() {
            // the indices of the entry before, or its port impedance
            let n = rest.iter().take_while(|c| c.is_ascii_digit()).count();
            rest = &rest[n..];
        } else if entry(&w) && indices(rest) {
            named = true;
        } else if !part(&w) {
            return None;
        }
    }
}

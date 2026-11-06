//! Decimal numbers `m * 10^e` and their netlist spellings. Values are generated as decimals so
//! the netlist text is exact and no transcendental function is needed (platform independence).

use crate::rng::Rng;

/// `m * 10^e`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Num {
    pub m: i64,
    pub e: i32,
}

/// How a number is spelled in the netlist.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NumStyle {
    /// SI suffix: `4.7k`, `220n`, `1.5meg`.
    Si,
    /// Exponent: `4.7e3`.
    Exp,
    /// Plain decimal: `4700`, `0.00000022`.
    Plain,
}

/// The E12 series (two significant digits).
pub const E12: [i64; 12] = [10, 12, 15, 18, 22, 27, 33, 39, 47, 56, 68, 82];

const SUFFIXES: [(i32, &str); 10] = [
    (-15, "f"),
    (-12, "p"),
    (-9, "n"),
    (-6, "u"),
    (-3, "m"),
    (0, ""),
    (3, "k"),
    (6, "meg"),
    (9, "g"),
    (12, "t"),
];

impl Num {
    pub const ZERO: Num = Num { m: 0, e: 0 };

    pub fn new(m: i64, e: i32) -> Num {
        Num { m, e }.normalized()
    }

    pub fn int(m: i64) -> Num {
        Num::new(m, 0)
    }

    fn normalized(mut self) -> Num {
        if self.m == 0 {
            return Num::ZERO;
        }
        while self.m % 10 == 0 {
            self.m /= 10;
            self.e += 1;
        }
        self
    }

    pub fn negated(self) -> Num {
        Num::new(-self.m, self.e)
    }

    /// Multiply by 10^k.
    pub fn scale10(self, k: i32) -> Num {
        Num::new(self.m, self.e + k)
    }

    /// Approximate binary64 value (deterministic: repeated exact-op scaling).
    pub fn value(self) -> f64 {
        let mut v = self.m as f64;
        if self.e >= 0 {
            for _ in 0..self.e {
                v *= 10.0;
            }
        } else {
            for _ in 0..(-self.e) {
                v /= 10.0;
            }
        }
        v
    }

    /// Decimal exponent of the leading digit.
    pub fn lead(self) -> i32 {
        if self.m == 0 {
            return 0;
        }
        self.e + self.m.unsigned_abs().to_string().len() as i32 - 1
    }

    pub fn text(self, style: NumStyle) -> String {
        if self.m == 0 {
            return "0".into();
        }
        let sign = if self.m < 0 { "-" } else { "" };
        let digits = self.m.unsigned_abs().to_string();
        match style {
            NumStyle::Plain => format!("{sign}{}", shifted(&digits, self.e)),
            NumStyle::Exp => {
                let lead = self.lead();
                let mant = if digits.len() > 1 {
                    format!("{}.{}", &digits[..1], &digits[1..])
                } else {
                    digits.clone()
                };
                format!("{sign}{mant}e{lead}")
            }
            NumStyle::Si => {
                let lead = self.lead();
                let mut s = SUFFIXES[0];
                for &cand in SUFFIXES.iter() {
                    if cand.0 <= lead {
                        s = cand;
                    }
                }
                format!("{sign}{}{}", shifted(&digits, self.e - s.0), s.1)
            }
        }
    }
}

/// `digits * 10^shift` as a plain decimal string.
fn shifted(digits: &str, shift: i32) -> String {
    if shift >= 0 {
        let mut s = digits.to_string();
        s.extend(std::iter::repeat_n('0', shift as usize));
        return s;
    }
    let point = digits.len() as i32 + shift;
    if point > 0 {
        let (a, b) = digits.split_at(point as usize);
        format!("{a}.{b}")
    } else {
        let zeros: String = std::iter::repeat_n('0', (-point) as usize).collect();
        format!("0.{zeros}{digits}")
    }
}

/// An E12 value with its leading digit at decade `lead`: `E12[k] * 10^(lead-1)`.
pub fn e12(rng: &mut Rng, lead: i32) -> Num {
    Num::new(*rng.pick(&E12), lead - 1)
}

/// A value with `digits` significant digits (first digit non-zero) and leading decade `lead`.
pub fn sig(rng: &mut Rng, digits: u32, lead: i32) -> Num {
    let lo = 10i64.pow(digits - 1);
    let m = rng.int(lo, 10 * lo - 1);
    Num::new(m, lead - digits as i32 + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spellings() {
        let n = Num::new(47, 2);
        assert_eq!(n.text(NumStyle::Si), "4.7k");
        assert_eq!(n.text(NumStyle::Exp), "4.7e3");
        assert_eq!(n.text(NumStyle::Plain), "4700");
        assert_eq!(Num::new(22, -8).text(NumStyle::Si), "220n");
        assert_eq!(Num::new(15, 5).text(NumStyle::Si), "1.5meg");
        assert_eq!(Num::new(1, 0).text(NumStyle::Si), "1");
        assert_eq!(Num::new(-33, -4).text(NumStyle::Plain), "-0.0033");
        assert_eq!(Num::new(-33, -4).text(NumStyle::Si), "-3.3m");
        assert_eq!(Num::new(5, -1).text(NumStyle::Si), "500m");
        assert_eq!(Num::new(1, -18).text(NumStyle::Si), "0.001f");
        assert_eq!(Num::new(120, 0), Num::new(12, 1));
        assert_eq!(Num::new(0, 5).text(NumStyle::Si), "0");
    }

    #[test]
    fn values() {
        assert_eq!(Num::new(47, 2).value(), 4700.0);
        assert!((Num::new(22, -8).value() - 220e-9).abs() < 1e-22);
        assert_eq!(Num::new(-5, 0).value(), -5.0);
    }
}

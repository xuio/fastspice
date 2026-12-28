//! Reproducible random numbers of a study (tolerance analysis, optimizer): a draw is a pure
//! function of its name, never the state of a generator. A draw is therefore the same bits on
//! every platform, for every `--jobs`, after a restart, and whatever other draws are made.
//!
//! `u = (top 52 bits of SHA-256(text) + 0.5) * 2^-52`, text = tag and fields joined with `|`.
//! It is strictly between 0 and 1 and exact in f64. Check with Python:
//!
//! ```text
//! k = int.from_bytes(hashlib.sha256(b"fs-draw-1|1|r1|517").digest()[:8], "big") >> 12
//! u = (k + 0.5) * 2.0**-52
//! ```

use crate::sha256::Sha256;
use std::fmt::Display;

/// Uniform draw in (0, 1), never 0 or 1, named by `tag` and `fields`.
///
/// Each use has its own `tag` (`fs-draw-1`, `fs-opt-1`): the same fields under another tag give
/// an unrelated number. The text is hashed as written, so the caller decides on one spelling of
/// a name (upper / lower case). At most one field may be free text; the others are numbers, so
/// that two different draws never share a text.
pub fn uniform(tag: &str, fields: &[&dyn Display]) -> f64 {
    let mut h = Sha256::default();
    h.update(tag.as_bytes());
    for f in fields {
        h.update(format!("|{f}").as_bytes());
    }
    let d = h.finish();
    let top = u64::from_be_bytes([d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7]]) >> 12;
    // top + 0.5 needs 53 bits: exact
    (top as f64 + 0.5) * f64::EPSILON
}

/// Standard normal draw named like [`uniform`].
pub fn normal(tag: &str, fields: &[&dyn Display]) -> f64 {
    inverse_normal(uniform(tag, fields))
}

// Coefficients of PPND16 in M. J. Wichura, "Algorithm AS 241: The percentage points of the
// normal distribution", Applied Statistics 37 (1988) 477-484, constant term first. Compared
// digit by digit between two published copies; the hash sums printed there are in the test.
#[allow(clippy::excessive_precision)]
const A: [f64; 8] = [
    3.3871328727963666080,
    133.14166789178437745,
    1971.5909503065514427,
    13731.693765509461125,
    45921.953931549871457,
    67265.770927008700853,
    33430.575583588128105,
    2509.0809287301226727,
];
#[allow(clippy::excessive_precision)]
const B: [f64; 8] = [
    1.0,
    42.313330701600911252,
    687.18700749205790830,
    5394.1960214247511077,
    21213.794301586595867,
    39307.895800092710610,
    28729.085735721942674,
    5226.4952788528545610,
];
#[allow(clippy::excessive_precision)]
const C: [f64; 8] = [
    1.42343711074968357734,
    4.63033784615654529590,
    5.76949722146069140550,
    3.64784832476320460504,
    1.27045825245236838258,
    0.241780725177450611770,
    0.0227238449892691845833,
    0.000774545014278341407640,
];
#[allow(clippy::excessive_precision)]
const D: [f64; 8] = [
    1.0,
    2.05319162663775882187,
    1.67638483018380384940,
    0.689767334985100004550,
    0.148103976427480074590,
    0.0151986665636164571966,
    0.000547593808499534494600,
    1.05075007164441684324e-9,
];
#[allow(clippy::excessive_precision)]
const E: [f64; 8] = [
    6.65790464350110377720,
    5.46378491116411436990,
    1.78482653991729133580,
    0.296560571828504891230,
    0.0265321895265761230930,
    0.00124266094738807843860,
    0.0000271155556874348757815,
    2.01033439929228813265e-7,
];
#[allow(clippy::excessive_precision)]
const F: [f64; 8] = [
    1.0,
    0.599832206555887937690,
    0.136929880922735805310,
    0.0148753612908506148525,
    0.000786869131145613259100,
    0.0000184631831751005468180,
    1.42151175831644588870e-7,
    2.04426310338993978564e-15,
];

fn poly(c: &[f64; 8], r: f64) -> f64 {
    c.iter().rev().fold(0.0, |s, &k| s * r + k)
}

/// The value a standard normal variable stays below with probability `p` (AS 241, PPND16;
/// relative accuracy about 1e-16). 0 and 1 give -inf and inf, anything outside NaN.
pub fn inverse_normal(p: f64) -> f64 {
    if !(0.0..=1.0).contains(&p) {
        return f64::NAN;
    }
    let q = p - 0.5;
    if q.abs() <= 0.425 {
        let r = 0.180625 - q * q;
        return q * poly(&A, r) / poly(&B, r);
    }
    let tail = if q < 0.0 { p } else { 1.0 - p };
    if tail == 0.0 {
        return if q < 0.0 {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        };
    }
    let r = (-fs_libm::log(tail)).sqrt();
    let x = if r <= 5.0 {
        poly(&C, r - 1.6) / poly(&D, r - 1.6)
    } else {
        poly(&E, r - 5.0) / poly(&F, r - 5.0)
    };
    if q < 0.0 { -x } else { x }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Bits from Python: hashlib.sha256(text), top 52 bits, (k + 0.5) * 2.0**-52.
    #[test]
    fn uniform_equals_hashlib() {
        let max = u64::MAX;
        let cases: [(f64, u64); 5] = [
            (uniform("fs-draw-1", &[&1, &"R1", &0]), 0x3fc45cea6258b444),
            (uniform("fs-draw-1", &[&1, &"R1", &517]), 0x3fa0b58120f22f90),
            (
                uniform("fs-draw-1", &[&max, &"x1.\u{b5}3(Bf)", &1]),
                0x3fe79e0898d57799,
            ),
            (
                uniform("fs-opt-1", &[&1, &0, &0, &0, &0]),
                0x3fe049ec0a1093cb,
            ),
            (
                uniform("fs-opt-1", &[&7, &3, &12, &9, &4]),
                0x3fe55e63977ef169,
            ),
        ];
        for (i, (u, bits)) in cases.into_iter().enumerate() {
            assert_eq!(u.to_bits(), bits, "case {i}: {u}");
        }
    }

    #[test]
    #[allow(clippy::excessive_precision)] // digits as published
    fn coefficients_have_the_published_hash_sums() {
        // the sum of the mantissas (d.ddd...) of each pair, without the leading 1 of B, D, F
        let mantissa = |x: f64| -> f64 {
            let s = format!("{x:e}");
            s[..s.find('e').unwrap()].parse().unwrap()
        };
        for (p, q, sum) in [
            (&A, &B, 55.8831928806149014439),
            (&C, &D, 49.33206503301610289036),
            (&E, &F, 47.52583317549289671629),
        ] {
            let s: f64 = p.iter().chain(&q[1..]).map(|&x| mantissa(x)).sum();
            assert!((s - sum).abs() < 1e-13, "{s} {sum}");
        }
    }

    #[test]
    fn inverse_normal_known_values() {
        // p = 0.25, 0.001, 1e-20: one per branch
        for (p, z) in [
            (0.25, -0.6744897501960817),
            (0.001, -3.090232306167813),
            (1e-20, -9.262340089798407),
            (0.075, -1.439531470938456),
            (0.925, 1.439531470938456),
            (f64::EPSILON / 2.0, -8.209536151601386),
            (1.0 - f64::EPSILON / 2.0, 8.209536151601386),
        ] {
            let x = inverse_normal(p);
            assert!((x - z).abs() <= 4e-16 * z.abs(), "{p}: {x} {z}");
        }
        assert_eq!(inverse_normal(0.5), 0.0);
        assert_eq!(inverse_normal(0.0), f64::NEG_INFINITY);
        assert_eq!(inverse_normal(1.0), f64::INFINITY);
        for p in [-0.1, 1.1, f64::NAN] {
            assert!(inverse_normal(p).is_nan());
        }
        // against the distribution function itself
        for i in 1..400 {
            let p = f64::from(i) / 400.0;
            let back = 0.5 * fs_libm::erfc(-inverse_normal(p) / std::f64::consts::SQRT_2);
            assert!((back - p).abs() < 1e-15, "{p} {back}");
        }
    }

    #[test]
    fn draws_have_the_right_distribution() {
        let n = 20_000;
        let (mut mean, mut m1, mut m2) = (0.0, 0.0, 0.0);
        for i in 0..n {
            let u = uniform("fs-draw-1", &[&1, &"r1", &i]);
            assert!(u > 0.0 && u < 1.0);
            let z = inverse_normal(u);
            mean += u;
            m1 += z;
            m2 += z * z;
        }
        let n = f64::from(n);
        // four standard errors
        assert!((mean / n - 0.5).abs() < 4.0 * 0.2887 / n.sqrt());
        assert!((m1 / n).abs() < 4.0 / n.sqrt());
        assert!((m2 / n - 1.0).abs() < 4.0 * (2.0 / n).sqrt());
    }
}

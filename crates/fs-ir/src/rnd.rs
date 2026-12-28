//! The random stream of `rand(x)`, `random(x)`, `white(x)` and of COUNTER `pseudo`.
//!
//! LTspice's functions return one fixed number per integer, but its generator is not known, so
//! the values here are fastspice's own: the same distribution (uniform in (0, 1)) and the same
//! use, not the same numbers. Every use reports a notice.
//!
//! `unit(n)`: four rounds of a quadratic congruential map `x -> x^2 + a x + c mod M` with the
//! prime `M = 2^26 - 5` (Knuth, TAOCP vol. 2, 3.2.2: quadratic congruential sequences), here as
//! a hash of `n`. Every product stays below 2^53, so plain f64 operations are exact and the same
//! on every platform; the front end builds the same steps from expression operators.

/// The modulus, a prime below 2^26.
pub const M: f64 = 67_108_859.0;
/// `(a, c)` of each round.
pub const ROUNDS: [(f64, f64); 4] = [
    (12_345_701.0, 40_503.0),
    (22_695_477.0, 9_176_263.0),
    (8_253_729.0, 31_415_927.0),
    (16_843_009.0, 27_182_818.0),
];
/// The value for `n < 1` (LTspice: rand(x) = 0.5 below x = 1).
pub const START: f64 = 0.5;

/// The number of integer `n`: uniform in (0, 1) for `n >= 1`, [`START`] below.
pub fn unit(n: f64) -> f64 {
    if n.is_nan() || n < 1.0 {
        return START;
    }
    let wrap = |v: f64| v - M * (v / M).floor();
    let mut x = wrap(n);
    for (a, c) in ROUNDS {
        x = wrap((x + a) * x + c);
    }
    (x + 1.0) / (M + 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Uniform, no correlation of neighbours, inside (0, 1).
    #[test]
    fn unit_is_uniform() {
        let n = 100_000;
        let v: Vec<f64> = (1..=n).map(|i| unit(f64::from(i))).collect();
        assert!(v.iter().all(|u| (0.0..1.0).contains(u)));
        let nf = f64::from(n);
        let mean = v.iter().sum::<f64>() / nf;
        let var = v.iter().map(|u| (u - 0.5) * (u - 0.5)).sum::<f64>() / nf * 12.0;
        assert!((mean - 0.5).abs() < 0.005, "{mean}");
        assert!((var - 1.0).abs() < 0.02, "{var}");
        for lag in [1, 2, 3, 16, 256] {
            let c = v.iter().zip(&v[lag..]).map(|(a, b)| (a - 0.5) * (b - 0.5));
            let c = c.sum::<f64>() / nf * 12.0;
            assert!(c.abs() < 0.015, "lag {lag}: {c}");
        }
        assert_eq!((unit(0.0), unit(-3.0), unit(f64::NAN)), (0.5, 0.5, 0.5));
    }
}

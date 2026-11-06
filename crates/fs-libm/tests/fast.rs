//! The single-double exp/log variants (SPEC option `fs_fastexp`) against the
//! double-double functions over the device-model argument ranges: at most 1 ulp apart (each is
//! within its own bound of the true value: 0.502 for exp/log, 0.55 for the fast forms on the
//! mpmath sets, `accuracy.rs`). Prints the largest difference and the share of differing results.

#![allow(clippy::disallowed_methods)]

use fs_libm as m;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 * (1.0 / (1u64 << 53) as f64)
    }
}

fn ulp(y: f64) -> f64 {
    let a = y.abs();
    if a < f64::MIN_POSITIVE {
        return f64::from_bits(1);
    }
    f64::from_bits(a.to_bits() + 1) - a
}

fn check(name: &str, xs: impl Iterator<Item = f64>, fast: fn(f64) -> f64, dd: fn(f64) -> f64) {
    let (mut maxd, mut ndiff, mut n, mut worst) = (0.0f64, 0u64, 0u64, 0.0);
    for x in xs {
        let (a, b) = (fast(x), dd(x));
        n += 1;
        if a.to_bits() == b.to_bits() {
            continue;
        }
        assert!(
            a.is_finite() == b.is_finite(),
            "{name}({x:e}): {a:e} vs {b:e}"
        );
        ndiff += 1;
        let d = (a - b).abs() / ulp(b);
        if d > maxd {
            maxd = d;
            worst = x;
        }
    }
    println!(
        "{name}: n={n} differing={:.3} % max {maxd:.3} ulp at x={worst:e}",
        100.0 * ndiff as f64 / n as f64
    );
    assert!(
        maxd <= 1.0,
        "{name}: {maxd} ulp from the dd result at x={worst:e}"
    );
}

#[test]
fn fast_exp_log_within_one_ulp_of_dd() {
    let n = 2_000_000;
    let mut r = Rng(0x9e37_79b9_7f4a_7c15);
    // exp: the BSIM ranges (|x| <= 40: Vgsteff, junctions, EXP_THRESHOLD 34), the whole normal range
    let xs: Vec<f64> = (0..n)
        .map(|k| match k % 4 {
            0 => (r.unit() - 0.5) * 80.0,
            1 => (r.unit() - 0.5) * 1416.0,
            2 => (r.unit() - 0.5) * 2.0f64.powi(-((r.next() % 60) as i32)),
            _ => -r.unit() * 745.0,
        })
        .collect();
    check("exp_fast", xs.iter().copied(), m::exp_fast, m::exp);
    check(
        "exp_fast_lim",
        xs.iter().copied().filter(|x| x.abs() <= 708.0),
        m::exp_fast_lim,
        m::exp,
    );
    // log: positive normals (random bit patterns), log-uniform over 1e-30..1e30, near 1
    let ys: Vec<f64> = (0..n)
        .map(|k| match k % 3 {
            0 => f64::from_bits((r.next() >> 1) % 0x7ff0_0000_0000_0000).max(f64::MIN_POSITIVE),
            1 => 10f64.powf((r.unit() - 0.5) * 60.0),
            _ => 1.0 + (r.unit() - 0.5) * 2.0f64.powi(-((r.next() % 40) as i32)),
        })
        .collect();
    check("log_fast", ys.iter().copied(), m::log_fast, m::log);
    // subnormals and the special arguments take the general path
    for x in [0.0, -0.0, 5e-324, 1e-310, f64::INFINITY, -1.0, f64::NAN] {
        let (a, b) = (m::log_fast(x), m::log(x));
        assert!(
            a.to_bits() == b.to_bits() || (a.is_nan() && b.is_nan()) || (a - b).abs() <= ulp(b),
            "log_fast({x:e})"
        );
    }
}

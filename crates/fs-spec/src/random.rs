//! LTspice's parameter random functions `mc(x, tol)`, `flat(x)` and `gauss(x)` (LTspice
//! 17.2.4 probes `tests/decks/front/mc_*.net`; FSSPEC-1 `random`).
//!
//! One generator per run, seeded the same way every run (the samples repeat run to run and do
//! not depend on the `.step` values: `.step param run 5 9 1` gives the same first samples as
//! `run 1 ..`). The generator is the Park–Miller "minimal standard" `minstd_rand0`:
//! `x(k+1) = 16807 * x(k) mod (2^31 - 1)`, `x(0) = 1`; a uniform sample is
//! `u = x / (2^31 - 1)` (in `(0, 1)`). The first samples are 16807/m, 282475249/m, ...
//! (probe mc_seq: 600 samples, every one equal to this sequence).
//!
//! - `mc(x, tol) = x * (1 + tol * (2u - 1))` (one sample);
//! - `flat(x) = x * (2u - 1)` (one sample);
//! - `gauss(x) = x * n` with `n` from the polar (Marsaglia) method: `v1 = 2u1 - 1`,
//!   `v2 = 2u2 - 1`, `s = v1^2 + v2^2`, drawn again while `s >= 1` or `s == 0`;
//!   `f = sqrt(-2 ln(s) / s)`; the call returns `v2 * f` and keeps `v1 * f` for the next call
//!   (which then draws nothing). Probe mc_order: 400 steps, every value exact.
//!
//! Draw order (mc_order): per step point, the global `.param`s that use a random function in
//! reverse card order (each once per step, also when unused; a parameter used twice has one
//! value), then the element cards in netlist order. The generator continues across step points.

/// `2^31 - 1`.
pub const MODULUS: u32 = 2_147_483_647;
const MULT: u64 = 16_807;

/// The run's random generator (module docs).
#[derive(Clone, Debug, PartialEq)]
pub struct LtRandom {
    x: u32,
    gauss_next: Option<f64>,
}

impl Default for LtRandom {
    fn default() -> Self {
        LtRandom {
            x: 1,
            gauss_next: None,
        }
    }
}

impl LtRandom {
    /// The next uniform sample in `(0, 1)`.
    pub fn uniform(&mut self) -> f64 {
        self.x = ((u64::from(self.x) * MULT) % u64::from(MODULUS)) as u32;
        f64::from(self.x) / f64::from(MODULUS)
    }

    /// `mc(x, tol)`.
    pub fn mc(&mut self, x: f64, tol: f64) -> f64 {
        let u = self.uniform();
        x * (1.0 + tol * (2.0 * u - 1.0))
    }

    /// `flat(x)`.
    pub fn flat(&mut self, x: f64) -> f64 {
        x * (2.0 * self.uniform() - 1.0)
    }

    /// `gauss(x)`.
    pub fn gauss(&mut self, x: f64) -> f64 {
        if let Some(n) = self.gauss_next.take() {
            return x * n;
        }
        loop {
            let v1 = 2.0 * self.uniform() - 1.0;
            let v2 = 2.0 * self.uniform() - 1.0;
            let s = v1 * v1 + v2 * v2;
            if s < 1.0 && s != 0.0 {
                let f = fs_libm::sqrt(-2.0 * fs_libm::log(s) / s);
                self.gauss_next = Some(v1 * f);
                return x * (v2 * f);
            }
        }
    }
}

/// Whether `name` (lower case) is one of the random functions.
pub fn is_random_fn(name: &str) -> bool {
    matches!(name, "mc" | "flat" | "gauss")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minstd_sequence() {
        let mut r = LtRandom::default();
        let m = f64::from(MODULUS);
        assert_eq!(r.uniform(), 16807.0 / m);
        assert_eq!(r.uniform(), 282_475_249.0 / m);
        assert_eq!(r.uniform(), 1_622_650_073.0 / m);
        // the 10000th state of minstd_rand0 (C++ [rand.predef])
        let mut r = LtRandom::default();
        for _ in 0..9999 {
            r.uniform();
        }
        r.uniform();
        assert_eq!(r.x, 1_043_618_065);
    }

    #[test]
    fn gauss_pairs() {
        let mut r = LtRandom::default();
        let a = r.gauss(1.0);
        let state = r.x;
        let b = r.gauss(1.0);
        assert_eq!(r.x, state, "the second value of a pair draws nothing");
        assert!(a.is_finite() && b.is_finite() && a != b);
    }
}

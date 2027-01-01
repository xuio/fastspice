//! An H(s) without a form of fractions (`1/sqrt(s)`, `1/(s*(a-b*ln(s)))`, `1/(1+sqrt(s*T))`) as a sum
//! of first-order terms for `.tran`.
//!
//! If H is analytic but for the negative real axis, `H(s) = g + int m(p) / (s + p) dp` with
//! `m(p) = -Im H(-p + i0) / pi`. In ln p that is a smooth integral over the whole line, where the plain
//! sum with step 1 errs by about 2 exp(-pi^2) = 1e-4: nothing is fitted. A weight below zero counts as
//! zero, so the sum in use is stable and, as a current source across its own input, takes up energy
//! only (R-L branches in parallel). Whether it is H says the comparison at s = jw.

use fs_ir::HExpr;
use fs_spec::fmax;

use super::hexpr::eval;

/// Slowest and fastest term, rad/s. H(s) at the slowest stands for an infinite H(0).
pub const SLOWEST: f64 = 1e-11;
const FASTEST: f64 = 2.0 * core::f64::consts::PI * 1e13;
/// Largest relative error of a sum that is used, from 1 Hz to 10 GHz.
const TOL: f64 = 1e-3;

/// `g + sum_k r / (s + p)`, all `r > 0`, `g >= 0`.
#[derive(Clone, Debug, PartialEq)]
pub struct Sum {
    pub g: f64,
    /// `(r, p)`.
    pub terms: Vec<(f64, f64)>,
    /// Largest relative error from 1 Hz to 10 GHz and the frequency where it is.
    pub worst: (f64, f64),
}

impl Sum {
    fn at(&self, re: f64, im: f64) -> (f64, f64) {
        self.terms.iter().fold((self.g, 0.0), |y, &(r, p)| {
            let k = r / ((re + p) * (re + p) + im * im);
            (y.0 + k * (re + p), y.1 - k * im)
        })
    }

    fn new(h: &HExpr, step: f64) -> Sum {
        let real = |s: f64| eval(h, (s, 0.0)).0;
        let count = (fs_libm::log(FASTEST / SLOWEST) / step) as usize;
        let mut sum = Sum {
            g: 0.0,
            terms: Vec::with_capacity(count + 1),
            worst: (0.0, 0.0),
        };
        for k in 1..=count {
            let p = SLOWEST * fs_libm::exp(k as f64 * step);
            let r = -eval(h, (-p, 1e-9 * p)).1 / core::f64::consts::PI * p * step;
            if r > 0.0 && r.is_finite() {
                sum.terms.push((r, p));
            }
        }
        // what lies above the fastest term is a constant, what lies below the slowest one more term
        let high = FASTEST / 100.0;
        let h0 = eval(h, (0.0, 0.0));
        if h0.0.is_finite() && h0.1 == 0.0 {
            sum.g = fmax(real(high) - sum.at(high, 0.0).0, 0.0);
            // the operating point is H(0)
            let k = fmax(h0.0 / sum.at(0.0, 0.0).0, 0.0);
            sum.g *= k;
            sum.terms.iter_mut().for_each(|t| t.0 *= k);
        } else {
            let low = SLOWEST * 1e5;
            let r = (real(low) - sum.at(low, 0.0).0) * (low + SLOWEST);
            if r > 0.0 {
                sum.terms.push((r, SLOWEST));
            }
            sum.g = fmax(real(high) - sum.at(high, 0.0).0, 0.0);
        }
        for k in 0..=30 {
            let f = fs_libm::pow(10.0, k as f64 / 3.0);
            let w = 2.0 * core::f64::consts::PI * f;
            let (a, b) = (sum.at(0.0, w), eval(h, (0.0, w)));
            let e = fs_libm::hypot(a.0 - b.0, a.1 - b.1) / fs_libm::hypot(b.0, b.1);
            // (a NaN is kept, also against what follows)
            if !sum.worst.0.is_nan() && !(e <= sum.worst.0) {
                sum.worst = (e, f);
            }
        }
        sum
    }
}

/// The sum for `h`, or the one that misses it.
pub fn pole_sum(h: &HExpr) -> Result<Sum, Sum> {
    let fits = |s: &Sum| s.worst.0 <= TOL;
    let sum = Sum::new(h, 1.0);
    if fits(&sum) {
        return Ok(sum);
    }
    // (H with a smooth resonance needs the finer one)
    let fine = Sum::new(h, 0.5);
    if fits(&fine) { Ok(fine) } else { Err(fine) }
}

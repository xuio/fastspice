//! Stability circles and circles of constant noise figure of a two-port, as numbers: centre and
//! radius in the plane of the source or load reflection coefficient (for the reference resistance
//! of that port).

use crate::C64;
use crate::dense::{ONE, abs, abs2, add, conj, fma, mul, one_less_abs2, scale};

/// The circle where the reflection at the other port has the magnitude 1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StabilityCircle {
    /// NaN if the boundary is a straight line or does not exist (`|S22| = |D|`, load plane).
    pub center: C64,
    /// NaN together with the centre; 0 without reverse or forward transmission (the pole of the
    /// other reflection).
    pub radius: f64,
    /// True: the terminations outside the circle are the stable ones; false: those inside.
    pub stable_outside: bool,
}

/// The boundary for the load, `|Gamma_in| = 1`, of `s = [S11, S12, S21, S22]`.
///
/// `|Gamma_in| < 1` is `|S11 - D g|^2 < |1 - S22 g|^2`, i.e.
/// `A |g|^2 - 2 Re(B g) + 1 - |S11|^2 > 0` with `A = |S22|^2 - |D|^2`, `B = S22 - D S11*`. So the
/// centre is `B*/A`, the radius `|S12 S21| / |A|` (the textbook form: D. M. Pozar, "Microwave
/// Engineering", "Stability Circles"), and the sign of `A` alone tells the stable side.
pub fn load_circle(s: &[C64]) -> StabilityCircle {
    assert_eq!(s.len(), 4);
    circle(s[0], s[3], mul(s[1], s[2]))
}

/// The boundary for the source, `|Gamma_out| = 1`: [`load_circle`] with the ports exchanged.
pub fn source_circle(s: &[C64]) -> StabilityCircle {
    assert_eq!(s.len(), 4);
    circle(s[3], s[0], mul(s[1], s[2]))
}

/// `near`: reflection of the port that is judged, `far`: of the port with the termination.
fn circle(near: C64, far: C64, loop_: C64) -> StabilityCircle {
    // |far|^2 - |D|^2 and far - D near*, without the differences of nearly equal numbers next to
    // |near| = 1
    let p = one_less_abs2(near);
    let a = abs2(far) * p + 2.0 * mul(mul(near, far), conj(loop_)).re - abs2(loop_);
    if a == 0.0 || a.is_nan() {
        return StabilityCircle {
            center: crate::dense::NAN,
            radius: f64::NAN,
            stable_outside: true,
        };
    }
    let b = fma(conj(near), loop_, scale(far, p));
    StabilityCircle {
        center: scale(conj(b), 1.0 / a),
        radius: abs(loop_) / a.abs(),
        stable_outside: a > 0.0,
    }
}

/// The source reflection coefficients with the noise factor `f` (a ratio): centre and radius.
/// `fmin` (ratio), `gopt`, `rn` (ohm) are the noise parameters, `r1` the reference resistance of
/// port 1. From [`crate::noise::noise_factor`] with
/// `N = (f - fmin) |1 + gopt|^2 / (4 rn/r1)`: `|g - gopt|^2 = N (1 - |g|^2)`, so the centre is
/// `gopt/(1 + N)` and the radius `sqrt(N (1 + N - |gopt|^2))/(1 + N)`. `None` below the minimum
/// (`f < fmin`) and where the noise does not depend on the source (`rn = 0`).
pub fn noise_circle(fmin: f64, gopt: C64, rn: f64, r1: f64, f: f64) -> Option<(C64, f64)> {
    let n = (f - fmin) * abs2(add(ONE, gopt)) / (4.0 * (rn / r1));
    if !(n >= 0.0 && n.is_finite()) {
        return None;
    }
    let q = n * (n + one_less_abs2(gopt));
    if !(q >= 0.0 && q.is_finite()) {
        return None;
    }
    Some((scale(gopt, 1.0 / (1.0 + n)), q.sqrt() / (1.0 + n)))
}

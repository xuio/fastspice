//! Stability, gains, VSWR and group delay: pure functions of S.
//!
//! `D = S11 S22 - S12 S21`, `t = |S12 S21|`, `n = 1 - |S11|^2 - |S22|^2 + |D|^2`.
//!
//! These textbook forms lose all digits when both reflections are next to 1 (a part close to
//! an open got K = 0). With `p = 1 - |S11|^2`, `q = 1 - |S22|^2` they are, exactly,
//! `n = p q - 2 Re(S11 S22 (S12 S21)*) + t^2` and `S22 - D S11* = S22 p + S11* S12 S21`; nothing
//! cancels there that does not cancel in the network.

use crate::dense::{ONE, abs, abs2, add, conj, fma, mul, neg, one_less_abs2, scale, sub};
use crate::{C64, NPort};

/// Stability and maximum gain of a two-port at one frequency (ratios, not dB).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stability {
    /// Rollett's factor `n / (2 t)` (J. M. Rollett, "Stability and Power-Gain Invariants of
    /// Linear Twoports", IRE Trans. CT-9, 1962). Without reverse transmission: +inf for `n > 0`,
    /// -inf for `n < 0`, NaN for 0. `K > 1` alone is not sufficient for stability.
    pub k: f64,
    /// `|D|`.
    pub delta: f64,
    /// `(1 - |S11|^2) / (|S22 - D S11*| + t)`; `mu1 > 1` alone decides unconditional stability
    /// (M. L. Edwards, J. H. Sinsky, "A New Criterion for Linear 2-Port Stability Using a Single
    /// Geometrically Derived Parameter", IEEE Trans. MTT-40, 1992).
    pub mu1: f64,
    /// The same with ports 1 and 2 exchanged.
    pub mu2: f64,
    /// Maximum stable gain `|S21| / |S12|`.
    pub msg: f64,
    /// Maximum available gain; NaN unless `mu1 >= 1`. The usual `|S21/S12| (K - sqrt(K^2 - 1))`
    /// written without a division by S12: `2 |S21|^2 / (n + sqrt(n^2 - 4 t^2))`.
    pub mag: f64,
    /// `mag` if `mu1 >= 1`, else `msg`.
    pub gmax: f64,
}

/// [`Stability`] of `s = [S11, S12, S21, S22]`.
pub fn stability(s: &[C64]) -> Stability {
    assert_eq!(s.len(), 4);
    let (a, b, c, e) = (s[0], s[1], s[2], s[3]);
    let bc = mul(b, c);
    let d = fma(a, e, neg(bc));
    let t = abs(bc);
    let (p, q) = (one_less_abs2(a), one_less_abs2(e));
    let n = p * q - 2.0 * mul(mul(a, e), conj(bc)).re + abs2(bc);
    let mu1 = p / (abs(fma(conj(a), bc, scale(e, p))) + t);
    let mu2 = q / (abs(fma(conj(e), bc, scale(a, q))) + t);
    let msg = abs(c) / abs(b);
    let mag = if mu1 >= 1.0 {
        let q = (n - 2.0 * t) * (n + 2.0 * t);
        let q = if q > 0.0 { q } else { 0.0 };
        2.0 * abs2(c) / (n + q.sqrt())
    } else {
        f64::NAN
    };
    Stability {
        k: n / (2.0 * t),
        delta: abs(d),
        mu1,
        mu2,
        msg,
        mag,
        gmax: if mu1 >= 1.0 { mag } else { msg },
    }
}

/// Power gains of a two-port between a source and a load with the reflection coefficients
/// `gs`, `gl` (both 0 = the reference resistances). Definitions as in the textbooks (D. M. Pozar,
/// "Microwave Engineering", 4th ed., section "Two-Port Power Gains"), written with
/// `u = 1 - S11 gs`, `v = 1 - S22 gl`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Gains {
    /// Transducer gain: power in the load / power available from the source,
    /// `(1 - |gs|^2) |S21|^2 (1 - |gl|^2) / |u v - S12 S21 gs gl|^2`.
    pub gt: f64,
    /// Available gain: power available from the output / from the source,
    /// `(1 - |gs|^2) |S21|^2 / (|u|^2 - |S22 u + S12 S21 gs|^2)`; NaN if the reflection at the
    /// output is >= 1.
    pub ga: f64,
    /// Operating gain: power in the load / power into the input,
    /// `|S21|^2 (1 - |gl|^2) / (|v|^2 - |S11 v + S12 S21 gl|^2)`; NaN if the reflection at the
    /// input is >= 1.
    pub gp: f64,
}

/// [`Gains`] of `s = [S11, S12, S21, S22]`.
pub fn gains(s: &[C64], gs: C64, gl: C64) -> Gains {
    assert_eq!(s.len(), 4);
    let (a, e) = (s[0], s[3]);
    let bc = mul(s[1], s[2]);
    let g = abs2(s[2]);
    let u = fma(neg(a), gs, ONE);
    let v = fma(neg(e), gl, ONE);
    let ps = one_less_abs2(gs);
    let pl = one_less_abs2(gl);
    // |x|^2 - |s x + y|^2
    let less = |x: C64, s: C64, y: C64| {
        abs2(x) * one_less_abs2(s) - 2.0 * mul(mul(s, x), conj(y)).re - abs2(y)
    };
    let over = |num: f64, den: f64| if den > 0.0 { num / den } else { f64::NAN };
    let loop_ = fma(u, v, neg(mul(bc, mul(gs, gl))));
    Gains {
        gt: ps * g * pl / abs2(loop_),
        ga: over(ps * g, less(u, e, mul(bc, gs))),
        gp: over(g * pl, less(v, a, mul(bc, gl))),
    }
}

/// Voltage standing wave ratio `(1 + |Sii|)/(1 - |Sii|)`; inf for `|Sii| >= 1`.
pub fn vswr(sii: C64) -> f64 {
    // (1 - m) (1 + m)
    let q = one_less_abs2(sii);
    if q <= 0.0 {
        return f64::INFINITY;
    }
    let m = abs(sii);
    (1.0 + m) * (1.0 + m) / q
}

/// Group delay of one S-parameter.
#[derive(Clone, Debug, PartialEq)]
pub struct GroupDelay {
    /// Middle of each pair of neighbouring frequencies, Hz.
    pub f: Vec<f64>,
    /// Delay, s; NaN where a value is 0 or not finite.
    pub delay: Vec<f64>,
    /// Number of steps with a phase change above 90 degrees: the sweep is too coarse there and
    /// the delay may be wrong by whole turns.
    pub coarse: usize,
}

/// `-arg(S[k+1] conj(S[k])) / (2 pi (f[k+1] - f[k]))` of `S[row][col]` (0-based). No phase
/// unwrapping is needed.
pub fn group_delay(p: &NPort, row: usize, col: usize) -> GroupDelay {
    let n = p.n();
    assert!(row < n && col < n);
    let f = p.f();
    let mut out = GroupDelay {
        f: Vec::new(),
        delay: Vec::new(),
        coarse: 0,
    };
    for k in 1..f.len() {
        let x = mul(p.at(k)[row * n + col], conj(p.at(k - 1)[row * n + col]));
        out.f.push(f[k - 1] + 0.5 * (f[k] - f[k - 1]));
        if x == C64::default() {
            out.delay.push(f64::NAN);
            continue;
        }
        if x.re < 0.0 {
            out.coarse += 1;
        }
        let w = 2.0 * std::f64::consts::PI * (f[k] - f[k - 1]);
        out.delay.push(-fs_libm::atan2(x.im, x.re) / w);
    }
    out
}

/// Reflection at port 1 with `gl` at port 2: `S11 + S12 S21 gl / (1 - S22 gl)`.
pub fn gamma_in(s: &[C64], gl: C64) -> C64 {
    let v = sub(ONE, mul(s[3], gl));
    add(s[0], crate::dense::div(mul(mul(s[1], s[2]), gl), v))
}

/// Reflection at port 2 with `gs` at port 1: `S22 + S12 S21 gs / (1 - S11 gs)`.
pub fn gamma_out(s: &[C64], gs: C64) -> C64 {
    let u = sub(ONE, mul(s[0], gs));
    add(s[3], crate::dense::div(mul(mul(s[1], s[2]), gs), u))
}

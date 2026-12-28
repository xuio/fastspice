//! Noise of N-ports as waves, and the noise figure of two-ports.
//!
//! A noisy network is `b = S a + c`; `C_pq = <c_p conj(c_q)>` is the correlation matrix of the
//! noise waves that leave the network with every port terminated in its (noiseless) reference
//! resistance, one-sided, in W/Hz. A resistor `R` at the temperature `T` has the open-circuit
//! density `4 k T R`, so a matched one sends out `k T`.
//!
//! Two-port, port 1 = source. The part of `c` that a source reflection `g` does not change is
//! `beta = c2/S21` (referred to the input) and `alpha = c1 - S11 beta` (wave towards the source).
//! With `A = <|beta|^2>`, `B = <|alpha|^2>`, `X = <beta conj(alpha)>` and `k0 = k 290 K`:
//! `F(g) = 1 + (A + |g|^2 B + 2 Re(conj(g) X)) / (k0 (1 - |g|^2))`.
//! Minimum and four-parameter form follow from this quadratic form; derived here, checked against
//! direct evaluation in the tests. Wave descriptions of the same content: R. P. Meys, "A Wave
//! Approach to the Noise Properties of Linear Microwave Devices", IEEE Trans. MTT-26, 1978;
//! correlation matrices: H. Hillbrand, P. Russer, "An Efficient Method for Computer Aided Noise
//! Analysis of Linear Amplifier Networks", IEEE Trans. CAS-23, 1976.

use crate::dense::{ONE, abs2, add, conj, div, fma, mul, neg, scale, sub};
use crate::{C64, Error, NPort, NoisePoint};

/// The Boltzmann constant of the engine's noise analysis (fs-dev), so that both agree.
pub const BOLTZ: f64 = 1.3806503e-23;
/// Source temperature in the definition of the noise figure, K (H. T. Friis, "Noise Figures of
/// Radio Receivers", Proc. IRE 32, 1944; IEEE standard temperature).
pub const T0: f64 = 290.0;

/// Noise factors (ratios, not dB) and parameters of a two-port at one frequency.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Noise {
    /// Noise factor with the reference resistance of port 1 as the source.
    pub f: f64,
    /// Minimum noise factor.
    pub fmin: f64,
    /// Source reflection coefficient of the minimum.
    pub gopt: C64,
    /// Noise resistance, ohm.
    pub rn: f64,
}

/// Noise of a two-port from `s = [S11, S12, S21, S22]`, the correlation matrix `c` (same order) and
/// the reference resistance of port 1. `S21 = 0` (or so small that the noise referred to the input
/// overflows): the noise factors are inf (`f`) and NaN.
pub fn noise(s: &[C64], c: &[C64], r1: f64) -> Noise {
    assert!(s.len() == 4 && c.len() == 4);
    let nan = C64::new(f64::NAN, f64::NAN);
    let k0 = BOLTZ * T0;
    // <c2 c2*>/|S21|^2
    let a = c[3].re / abs2(s[2]);
    if s[2] == C64::default() || (a / k0).is_infinite() || (a.is_nan() && c[3].re == 0.0) {
        return Noise {
            f: f64::INFINITY,
            fmin: f64::NAN,
            gopt: nan,
            rn: f64::NAN,
        };
    }
    // X = <beta c1*> - conj(S11) A; B = <|c1|^2> - 2 Re(S11 <beta c1*>) + |S11|^2 A
    let bc = div(c[2], s[2]);
    let x = sub(bc, scale(conj(s[0]), a));
    let b = c[0].re - 2.0 * mul(s[0], bc).re + abs2(s[0]) * a;
    let q = (a + b) * (a + b) - 4.0 * abs2(x);
    let r = if q > 0.0 { q.sqrt() } else { 0.0 };
    let den = a + b + r;
    Noise {
        f: 1.0 + a / k0,
        fmin: 1.0 + (a - b + r) / (2.0 * k0),
        // a noiseless network has no optimum: 0 by convention
        gopt: if den == 0.0 {
            C64::default()
        } else {
            scale(x, -2.0 / den)
        },
        rn: r1 * (a + b - 2.0 * x.re) / (4.0 * k0),
    }
}

/// Noise factor for the source reflection `gs`:
/// `Fmin + 4 (Rn/R1) |gs - gopt|^2 / ((1 - |gs|^2) |1 + gopt|^2)`; NaN for `|gs| >= 1`.
pub fn noise_factor(p: &Noise, r1: f64, gs: C64) -> f64 {
    let m = 1.0 - abs2(gs);
    if m.is_nan() || m <= 0.0 {
        return f64::NAN;
    }
    p.fmin + 4.0 * (p.rn / r1) * abs2(sub(gs, p.gopt)) / (m * abs2(add(ONE, p.gopt)))
}

/// The correlation matrix that belongs to `Fmin` (ratio), `gopt`, `rn`: the inverse of [`noise`],
/// for data that comes from a file. With `N = 4 (Rn/R1)/|1 + gopt|^2`: `A = k0 (Fmin - 1 + N |gopt|^2)`,
/// `B = k0 (N - (Fmin - 1))`, `X = -k0 N gopt`.
pub fn waves_from_parameters(s: &[C64], fmin: f64, gopt: C64, rn: f64, r1: f64) -> [C64; 4] {
    assert_eq!(s.len(), 4);
    let k0 = BOLTZ * T0;
    let nn = 4.0 * (rn / r1) / abs2(add(ONE, gopt));
    let a = k0 * (fmin - 1.0 + nn * abs2(gopt));
    let b = k0 * (nn - (fmin - 1.0));
    waves_from_input(s, a, b, scale(gopt, -k0 * nn))
}

/// The correlation matrix of the waves from that of the input-referred ones (module docs).
pub(crate) fn waves_from_input(s: &[C64], a: f64, b: f64, x: C64) -> [C64; 4] {
    // <beta c1*> = X + conj(S11) A
    let bc = add(x, scale(conj(s[0]), a));
    let c21 = mul(s[2], bc);
    [
        C64::new(b + 2.0 * mul(s[0], bc).re - abs2(s[0]) * a, 0.0),
        conj(c21),
        c21,
        C64::new(abs2(s[2]) * a, 0.0),
    ]
}

/// Noise waves of a passive network with the uniform temperature `t` (K): `k T (1 - S S^H)`
/// (H. Bosma, "On the Theory of Linear Noisy Systems", Philips Res. Rep. Suppl. 10, 1967).
pub fn passive_waves(n: usize, s: &[C64], t: f64) -> Vec<C64> {
    assert_eq!(s.len(), n * n);
    let mut c = Vec::with_capacity(n * n);
    for i in 0..n {
        for j in 0..n {
            let mut x = if i == j { ONE } else { C64::default() };
            for k in 0..n {
                x = fma(neg(s[i * n + k]), conj(s[j * n + k]), x);
            }
            c.push(scale(x, BOLTZ * t));
        }
    }
    c
}

/// A ratio of powers in dB.
pub fn db10(x: f64) -> f64 {
    10.0 * fs_libm::log10(x)
}

impl NPort {
    /// [`noise`] at every frequency; `None` without noise waves or for other than two
    /// single-ended ports.
    pub fn noise_figures(&self) -> Option<Vec<Noise>> {
        if self.n() != 2 || !self.modes().is_empty() {
            return None;
        }
        self.waves()?;
        (0..self.f().len())
            .map(|k| Some(noise(self.at(k), self.waves_at(k)?, self.z0()[0])))
            .collect()
    }

    /// Fills the noise parameter table (the noise block of a file) from the noise waves.
    /// Frequencies without forward transmission have no parameters and are left out.
    pub fn tabulate_noise(self) -> Result<NPort, Error> {
        let Some(v) = self.noise_figures() else {
            return Err(Error::new(
                "noise parameters need the noise waves of two single-ended ports",
            ));
        };
        let t = (self.f().iter().zip(&v))
            .filter(|(_, p)| !p.fmin.is_nan())
            .map(|(f, p)| NoisePoint {
                f: *f,
                nfmin_db: db10(p.fmin),
                gopt: p.gopt,
                rn: p.rn,
            })
            .collect();
        self.with_noise(t)
    }
}

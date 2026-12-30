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

use crate::dense::{ONE, abs, abs2, add, conj, div, fma, mul, neg, one_less_abs2, scale, sub};
use crate::{C64, Error, NPort, NoisePoint};

/// `NFmin` below 0 dB by up to this is the rounding of a file with two decimals.
const NFMIN_DIGITS: f64 = 0.005;
/// Half a digit of a reflection coefficient with three decimals.
const GOPT_DIGITS: f64 = 5e-4;
/// Rounding of `Rn` and `NFmin` in files with two or three digits, relative.
const RN_DIGITS: f64 = 0.02;
/// A network with less excess noise than this (0.0004 dB) has none, and no optimum source.
const NOISELESS: f64 = 1e-4;
/// The smallest eigenvalue of the noise matrix may be below 0 by this times its trace: beyond it the
/// noise is no longer that of the file, whatever the output.
const NEGATIVE: f64 = 0.05;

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
    let m = one_less_abs2(gs);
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

/// Can a real two-port have these noise parameters?
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Physical {
    /// Yes, within the digits of a file.
    Yes,
    /// `Rn` is smaller than `NFmin` and `Gopt` allow, by less than what makes them useless:
    /// [`nearest`] changes the noise by 5 % at most.
    Nearly,
    /// No, and why.
    No(&'static str),
}

/// The two limits, each on its own scale (a large `Rn` made room for a noise figure below 0 dB, and
/// that noise was negative): the excess noise `e = Fmin - 1` is not negative, and
/// `e <= N (1 - |gopt|^2)`, `N = 4 (Rn/R1)/|1 + gopt|^2`, i.e. `Fmin - 1 <= 4 Rn Re Yopt`, the
/// condition for a noise matrix without negative eigenvalue (H. Hillbrand, P. Russer, module docs).
pub fn physical(p: &NoisePoint, r1: f64) -> Physical {
    let few = "Rn is too small for NFmin and Gopt";
    if !(p.nfmin_db >= -NFMIN_DIGITS) {
        return Physical::No("NFmin is below 0 dB");
    }
    let [e, nn] = excess_and_slope(p, r1);
    let (g, room) = (abs(p.gopt), one_less_abs2(p.gopt));
    if nn >= 0.0 && e + nn * (1.0 + g * g) <= NOISELESS {
        return Physical::Yes;
    }
    if !(room > 0.0) {
        return Physical::No("|Gopt| is not below 1");
    }
    let (a, b) = (e + nn * g * g, nn - e);
    let least = eigenvalues(a, b, nn * g)[0];
    if !(nn >= 0.0 && least >= -NEGATIVE * (a.abs() + b.abs())) {
        return Physical::No(few);
    }
    // what the last digit of Gopt is worth in N (1 - |gopt|^2)
    let digit = 2.0 * GOPT_DIGITS * nn * (g + room / abs(add(ONE, p.gopt)));
    if e - nn * room > RN_DIGITS * e + digit {
        return Physical::Nearly;
    }
    Physical::Yes
}

/// The eigenvalues of `[[a, x], [conj x, b]]`, the smaller one first; `x`: its amount.
fn eigenvalues(a: f64, b: f64, x: f64) -> [f64; 2] {
    let d = ((a - b) * (a - b) + 4.0 * x * x).sqrt();
    [0.5 * (a + b - d), 0.5 * (a + b + d)]
}

/// `A`, `B`, `X` of a row of a noise table over `k0`, as the nearest matrix a two-port can have: the
/// negative eigenvalue `m` of `M` becomes 0, `M - m u u^H` with `u u^H = (h - M)/(h - m)`, `h` the other
/// one. (Without that the noise analysis meets a negative density at port 1 and leaves out all that is
/// correlated with it: `NFmin` = 3 dB, `Gopt` = 0.1, `Rn` = 14.6 ohm gave `Gopt` = 0, `Rn` = 12.56 ohm.)
/// Changes by rounding alone are left out.
pub(crate) fn nearest(p: &NoisePoint, r1: f64) -> (f64, f64, C64) {
    let [e, nn] = excess_and_slope(p, r1);
    let (a, b) = (e + nn * abs2(p.gopt), nn - e);
    let x = C64::new(-nn * p.gopt.re, -nn * p.gopt.im);
    let [m, h] = eigenvalues(a, b, abs(x));
    if !(m < -1e-12 * h) {
        return (a, b, x);
    }
    let k = m / (h - m);
    (
        a - k * (h - a),
        b - k * (h - b),
        C64::new(x.re + k * x.re, x.im + k * x.im),
    )
}

/// `Fmin - 1`, not below 0, and `N = 4 (Rn/R1)/|1 + gopt|^2`.
fn excess_and_slope(p: &NoisePoint, r1: f64) -> [f64; 2] {
    let e = fs_libm::pow(10.0, p.nfmin_db / 10.0) - 1.0;
    let nn = 4.0 * (p.rn / r1) / abs2(add(ONE, p.gopt));
    [if e < 0.0 { 0.0 } else { e }, nn]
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

    /// The rows of the noise table whose four parameters do not contain the noise of the network: they
    /// miss the noise figure that is known directly ([`NPort::matched_nf`]) by more than 1e-3 dB. Next to a
    /// short, or a shunt at port 1, `Rn` is the difference of nearly equal numbers and `1 + Gopt` is
    /// nearly 0; no digit of their ratio is left.
    pub fn lost_noise(&self) -> Vec<usize> {
        let r1 = self.z0()[0];
        let misses = |(p, nf): (&NoisePoint, &f64)| {
            let q = Noise {
                f: f64::NAN,
                fmin: fs_libm::pow(10.0, p.nfmin_db / 10.0),
                gopt: p.gopt,
                rn: p.rn,
            };
            let d = db10(noise_factor(&q, r1, C64::default())) - nf;
            // written so that NaN counts
            nf.is_finite() && !(d.abs() <= 1e-3)
        };
        let rows = self.noise().iter().zip(self.matched_nf()).enumerate();
        rows.filter(|(_, x)| misses(*x)).map(|(k, _)| k).collect()
    }

    /// The rows of the noise table that no two-port can have ([`physical`]), and why. Rows with a noise
    /// figure of their own ([`NPort::matched_nf`]) come from a network that was computed; what looks
    /// impossible there is rounding, and [`NPort::lost_noise`] judges it.
    pub fn impossible_noise(&self) -> Vec<(usize, &'static str)> {
        let r1 = self.z0()[0];
        let own = |k: usize| self.matched_nf().get(k).is_some_and(|nf| nf.is_finite());
        (self.noise().iter().enumerate())
            .filter(|(k, _)| !own(*k))
            .filter_map(|(k, p)| match physical(p, r1) {
                Physical::No(why) => Some((k, why)),
                _ => None,
            })
            .collect()
    }

    /// Without the rows of [`NPort::lost_noise`], and how many they were: for a file, or another
    /// reference resistance, which have nothing but the four parameters.
    pub fn without_lost_noise(&self) -> Result<(NPort, usize), Error> {
        let lost = self.lost_noise();
        let net = self.noise_rows(self.clone(), |k| !lost.contains(&k))?;
        Ok((net, lost.len()))
    }

    /// `to` with the rows `keep` of the noise table of this network.
    pub(crate) fn noise_rows(
        &self,
        to: NPort,
        keep: impl Fn(usize) -> bool,
    ) -> Result<NPort, Error> {
        let rows = (0..self.noise().len()).filter(|k| keep(*k));
        let k: Vec<usize> = rows.collect();
        let to = to.with_noise(k.iter().map(|k| self.noise()[*k]).collect())?;
        if self.matched_nf().is_empty() {
            return Ok(to);
        }
        to.with_matched_nf(k.iter().map(|k| self.matched_nf()[*k]).collect())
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

//! Z, Y, H and G from S and back, input impedances, change of the reference resistance.
//!
//! With `q = diag(sqrt(R_i))`, `V = q (a + b)` and `I = q^-1 (a - b)`. From these definitions:
//! `Z = q (1 - S)^-1 (1 + S) q`, `Y = q^-1 (1 + S)^-1 (1 - S) q^-1`; the hybrid parameters of a
//! two-port are written out below (same results as the tables of D. A. Frickey, "Conversions
//! Between S, Z, Y, h, ABCD, and T Parameters which are Valid for Complex Source and Load
//! Impedances", IEEE Trans. MTT-42, 1994, for real reference resistances).
//!
//! One matrix at a time: row-major `n x n` slices, reference resistances `r` of length `n`.

use crate::dense::{
    NAN, ONE, ZERO, abs, add, congruence, div, equilibrate_rows, fma, identity, mul, neg, scale,
    solve_left, solve_right, sub,
};
use crate::mixed::mode_z0;
use crate::nport::zeros;
use crate::{C64, Error, NPort, NoisePoint};

fn plus_one(n: usize, s: &[C64], sign: f64) -> Vec<C64> {
    let mut m: Vec<C64> = s.iter().map(|x| scale(*x, sign)).collect();
    for i in 0..n {
        m[i * n + i] = add(ONE, m[i * n + i]);
    }
    m
}

/// Z from S, ohm. All NaN if `1 - S` is singular ([`crate::dense::Lu::new`]).
pub fn s_to_z(s: &[C64], r: &[f64]) -> Vec<C64> {
    let n = r.len();
    match solve_left(n, &plus_one(n, s, -1.0), &plus_one(n, s, 1.0)) {
        Some(mut z) => {
            for i in 0..n {
                for j in 0..n {
                    z[i * n + j] = scale(z[i * n + j], (r[i] * r[j]).sqrt());
                }
            }
            z
        }
        None => vec![NAN; n * n],
    }
}

/// Y from S, 1/ohm. All NaN if `1 + S` is singular.
pub fn s_to_y(s: &[C64], r: &[f64]) -> Vec<C64> {
    let n = r.len();
    match solve_left(n, &plus_one(n, s, 1.0), &plus_one(n, s, -1.0)) {
        Some(mut y) => {
            for i in 0..n {
                for j in 0..n {
                    y[i * n + j] = scale(y[i * n + j], 1.0 / (r[i] * r[j]).sqrt());
                }
            }
            y
        }
        None => vec![NAN; n * n],
    }
}

/// H of a two-port from S (`V1 = H11 I1 + H12 V2`, `I2 = H21 I1 + H22 V2`), directly, so it also
/// exists for networks without Z or Y. With `d = (1 - S11)(1 + S22) + S12 S21`:
/// `H11 = R1 ((1 + S11)(1 + S22) - S12 S21)/d`, `H12 = 2 S12 sqrt(R1/R2)/d`,
/// `H21 = -2 S21 sqrt(R1/R2)/d`, `H22 = ((1 - S11)(1 - S22) - S12 S21)/(R2 d)`.
/// All NaN if `|d| <= 1e-13 (1 + |S11|)(1 + |S22|) + 1e-13 |S12 S21|` (d is only rounding).
pub fn s_to_h(s: &[C64], r: &[f64]) -> [C64; 4] {
    assert!(s.len() == 4 && r.len() == 2);
    let (a, b, c, e) = (s[0], s[1], s[2], s[3]);
    let bc = mul(b, c);
    let d = fma(sub(ONE, a), add(ONE, e), bc);
    let small = 1e-13 * (1.0 + abs(a)) * (1.0 + abs(e)) + 1e-13 * abs(bc);
    let ad = abs(d);
    if ad.is_nan() || ad <= small {
        return [NAN; 4];
    }
    let q = (r[0] / r[1]).sqrt();
    [
        scale(div(fma(add(ONE, a), add(ONE, e), neg(bc)), d), r[0]),
        scale(div(b, d), 2.0 * q),
        scale(div(c, d), -2.0 * q),
        scale(div(fma(sub(ONE, a), sub(ONE, e), neg(bc)), d), 1.0 / r[1]),
    ]
}

/// The parameters a file or a caller can give instead of S.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    S,
    /// Impedance, ohm: `V = Z I`.
    Z,
    /// Admittance, 1/ohm: `I = Y V`.
    Y,
    /// Hybrid-h (two-port): `V1 = H11 I1 + H12 V2`, `I2 = H21 I1 + H22 V2`.
    H,
    /// Hybrid-g (two-port): `I1 = G11 V1 + G12 I2`, `V2 = G21 V1 + G22 I2`.
    G,
}

/// S from any of the parameters. `None` if S does not exist (some passive termination of the
/// network has no solution) or the kind needs two ports.
///
/// In all four forms the result of port `i` is `x_i = V_i/q_i` (`sigma_i = 1`) or `x_i = I_i q_i`
/// (`sigma_i = -1`), and the variable of port `j` is the other one of the two. Hence
/// `a + sigma b = M (a - sigma b)` with the normalized matrix `M`, and
/// `S = sigma (M + 1)^-1 (M - 1)`.
pub fn to_s(kind: Kind, m: &[C64], r: &[f64]) -> Option<Vec<C64>> {
    let n = r.len();
    assert_eq!(m.len(), n * n);
    let volt = |i: usize| match kind {
        Kind::S | Kind::Z => true,
        Kind::Y => false,
        Kind::H => i == 0,
        Kind::G => i == 1,
    };
    match kind {
        Kind::S => return Some(m.to_vec()),
        Kind::H | Kind::G if n != 2 => return None,
        _ => {}
    }
    // x_i / y_j: divide by q for a voltage result, multiply for a current one; the variable of
    // port j is a current when its result is a voltage: again divide by q_j
    let w = |i: usize| if volt(i) { 1.0 / r[i] } else { r[i] };
    let mut x = zeros(n, 1);
    for i in 0..n {
        for j in 0..n {
            x[i * n + j] = scale(m[i * n + j], (w(i) * w(j)).sqrt());
        }
    }
    let mut den = plus_one(n, &x, 1.0);
    let mut num = x;
    for i in 0..n {
        num[i * n + i] = sub(num[i * n + i], ONE);
    }
    equilibrate_rows(n, &mut den, &mut num);
    let mut s = solve_left(n, &den, &num)?;
    for i in 0..n {
        if !volt(i) {
            for x in &mut s[i * n..(i + 1) * n] {
                *x = neg(*x);
            }
        }
    }
    Some(s)
}

/// Impedance at port `i` with every other port terminated in its reference resistance:
/// `R (1 + Sii)/(1 - Sii)`; NaN if `Sii` is exactly 1.
pub fn z_in(sii: C64, r: f64) -> C64 {
    let d = sub(ONE, sii);
    if d == ZERO {
        return NAN;
    }
    scale(div(add(ONE, sii), d), r)
}

/// Admittance at port `i`, same terminations; NaN if `Sii` is exactly -1.
pub fn y_in(sii: C64, r: f64) -> C64 {
    let d = add(ONE, sii);
    if d == ZERO {
        return NAN;
    }
    scale(div(sub(ONE, sii), d), 1.0 / r)
}

/// S (and the noise wave correlation matrix `c`) for new reference resistances `rn`. From the
/// definitions of the waves, `a' = P a - M b`, `b' = P b - M a` with the diagonal matrices
/// `P = (R + R')/(2 sqrt(R R'))`, `M = (R' - R)/(2 sqrt(R R'))`, so
/// `S' = (P S - M)(P - M S)^-1`, and noise waves `c` in `b = S a + c` become `(P + S' M) c`.
/// Works without Z or Y. All NaN if `P - M S` is singular (the network has no solution with the
/// new terminations).
pub fn renormalize_matrix(
    s: &[C64],
    c: Option<&[C64]>,
    r: &[f64],
    rn: &[f64],
) -> (Vec<C64>, Option<Vec<C64>>) {
    let n = r.len();
    if r == rn {
        return (s.to_vec(), c.map(<[C64]>::to_vec));
    }
    let d = |i: usize| 2.0 * (r[i] * rn[i]).sqrt();
    let p: Vec<f64> = (0..n).map(|i| (r[i] + rn[i]) / d(i)).collect();
    let m: Vec<f64> = (0..n).map(|i| (rn[i] - r[i]) / d(i)).collect();
    let mut num = zeros(n, 1);
    let mut den = zeros(n, 1);
    for i in 0..n {
        for j in 0..n {
            num[i * n + j] = scale(s[i * n + j], p[i]);
            den[i * n + j] = scale(s[i * n + j], -m[i]);
        }
        num[i * n + i] = sub(num[i * n + i], C64::new(m[i], 0.0));
        den[i * n + i] = add(den[i * n + i], C64::new(p[i], 0.0));
    }
    let Some(sn) = solve_right(n, &num, &den) else {
        return (vec![NAN; n * n], c.map(|_| vec![NAN; n * n]));
    };
    let cn = c.map(|c| {
        let mut t = identity(n);
        for i in 0..n {
            for j in 0..n {
                t[i * n + j] = scale(sn[i * n + j], m[j]);
            }
            t[i * n + i] = add(t[i * n + i], C64::new(p[i], 0.0));
        }
        congruence(n, &t, c)
    });
    (sn, cn)
}

/// A reflection coefficient seen in `rn` instead of `r`: `(G - g)/(1 - g G)`,
/// `g = (R' - R)/(R' + R)`.
pub fn renormalize_reflection(g: C64, r: f64, rn: f64) -> C64 {
    if r == rn {
        return g;
    }
    let k = (rn - r) / (rn + r);
    div(sub(g, C64::new(k, 0.0)), sub(ONE, scale(g, k)))
}

impl NPort {
    /// Z over frequency, same layout as [`NPort::s`]; NaN where it does not exist.
    pub fn z(&self) -> Vec<C64> {
        self.each(|s| s_to_z(s, self.z0()))
    }
    /// Y over frequency; NaN where it does not exist.
    pub fn y(&self) -> Vec<C64> {
        self.each(|s| s_to_y(s, self.z0()))
    }
    /// H over frequency, `None` unless there are two single-ended ports.
    pub fn h(&self) -> Option<Vec<C64>> {
        (self.n() == 2 && self.modes().is_empty())
            .then(|| self.each(|s| s_to_h(s, self.z0()).to_vec()))
    }

    fn each(&self, g: impl Fn(&[C64]) -> Vec<C64>) -> Vec<C64> {
        let mut out = Vec::with_capacity(self.s().len());
        for k in 0..self.f().len() {
            out.extend(g(self.at(k)));
        }
        out
    }

    /// The same network for other reference resistances (one per port). Equal values copy the data
    /// bit for bit. Noise waves are transformed with S; in a noise parameter table the minimum
    /// noise figure and Rn are properties of the network and stay, the optimum source reflection
    /// is converted. NaN at frequencies where the new S does not exist.
    ///
    /// Mixed-mode data: `rn` belongs to the lines, one value per single-ended line, the same for both
    /// lines of a pair; its modes get `2 R` and `R/2` ([`NPort::mixed`]).
    pub fn renormalize(&self, rn: &[f64]) -> Result<NPort, Error> {
        let n = self.n();
        if rn.len() != n {
            return Err(Error::new(format!(
                "{} reference resistances for {n} ports",
                rn.len()
            )));
        }
        let of_modes;
        let rn = if self.modes().is_empty() {
            rn
        } else {
            of_modes = mode_z0(self.modes(), rn)?;
            &of_modes
        };
        let mut s = Vec::with_capacity(self.s().len());
        let mut c = self.waves().map(|c| Vec::with_capacity(c.len()));
        for k in 0..self.f().len() {
            let (sk, ck) = renormalize_matrix(self.at(k), self.waves_at(k), self.z0(), rn);
            s.extend(sk);
            if let (Some(c), Some(ck)) = (&mut c, ck) {
                c.extend(ck);
            }
        }
        let mut out = self.rebuilt(rn.to_vec(), s, c)?;
        if rn[0] == self.z0()[0] {
            out = self.noise_rows(out, |_| true)?;
        } else {
            let (own, _) = self.without_lost_noise()?;
            let noise = (own.noise().iter())
                .map(|p| NoisePoint {
                    gopt: renormalize_reflection(p.gopt, self.z0()[0], rn[0]),
                    ..*p
                })
                .collect();
            out = out.with_noise(noise)?;
        }
        if !self.names().is_empty() {
            out = out.with_names(self.names().to_vec())?;
        }
        if !self.modes().is_empty() {
            out = out.with_modes(self.modes().to_vec())?;
        }
        Ok(out)
    }
}

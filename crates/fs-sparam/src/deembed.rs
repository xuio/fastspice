//! De-embedding: removes known fixtures from a measured (or simulated) N-port.
//!
//! All fixtures together form a 2N-port with outer ports (instrument side) and inner ports (device
//! side): `b_o = Foo a_o + Foi a_i`, `b_i = Fio a_o + Fii a_i`. With the device S between the
//! inner ports the outside sees `Sm = Foo + Foi S (1 - Fii S)^-1 Fio`, therefore
//! `X = Foi^-1 (Sm - Foo) Fio^-1`, `S = X (1 + Fii X)^-1`. This needs a fixture that transmits,
//! but not a device that does (S21 = 0 is fine), and any number of ports.

use crate::dense::{
    NAN, ONE, ZERO, add, fma, identity, largest_singular_value, matmul, solve_right, sub,
};
use crate::nport::{check_order, zeros};
use crate::{C64, Error, NPort};

/// The amplification above which a point counts as not recoverable.
pub const AMPLIFICATION_MAX: f64 = 1e10;

/// One fixture. Port numbers are 0-based.
#[derive(Clone, Copy, Debug)]
pub struct Fixture<'a> {
    /// The ports of the measured network behind this fixture.
    pub ports: &'a [usize],
    /// The fixture itself, with `2 ports.len()` single-ended ports.
    pub net: &'a NPort,
    /// Ports of `net` at the instrument, in the order of `ports`.
    pub outer: &'a [usize],
    /// Ports of `net` at the device, in the order of `ports`.
    pub inner: &'a [usize],
}

/// A de-embedded network.
#[derive(Clone, Debug)]
pub struct Deembedded {
    /// The device, with the reference resistances and port names of the measured network. NaN at
    /// lost frequencies. Noise data is not carried over (removing the noise of a fixture is not
    /// defined here).
    pub net: NPort,
    /// `|(1 - D Fii) Foi^-1| |Fio^-1 (1 - Fii D)|` (largest singular values, `D` = the device) per
    /// frequency: by this factor a small error of the measurement grows, in the worst direction. 100 for
    /// 20 dB of loss on each side of a matched fixture; a reflection of its inner side can make that up to
    /// 4 times as much for a passive device. Inf if the fixture does not transmit.
    pub amplification: Vec<f64>,
    /// Number of lost frequencies: the amplification exceeds [`AMPLIFICATION_MAX`], a matrix is
    /// singular, or the input was not finite.
    pub lost: usize,
}

/// Fixtures that fit a network, converted to its reference resistances.
pub(crate) struct Prepared {
    n: usize,
    used: Vec<bool>,
    nets: Vec<NPort>,
}

/// The blocks of the 2N-port of all fixtures at one frequency.
pub(crate) struct Blocks {
    pub oo: Vec<C64>,
    pub oi: Vec<C64>,
    pub io: Vec<C64>,
    pub ii: Vec<C64>,
}

pub(crate) fn prepare(measured: &NPort, fixtures: &[Fixture]) -> Result<Prepared, Error> {
    let n = measured.n();
    if !measured.modes().is_empty() {
        return Err(Error::new(
            "fixtures work on single-ended data; use them before the mixed-mode conversion",
        ));
    }
    let mut used = vec![false; n];
    let mut nets = Vec::new();
    for (k, x) in fixtures.iter().enumerate() {
        let m = x.ports.len();
        let bad = |msg: String| Err(Error::new(format!("fixture {}: {msg}", k + 1)));
        if m == 0 || x.outer.len() != m || x.inner.len() != m || x.net.n() != 2 * m {
            return bad(format!(
                "a fixture for {m} ports needs {m} outer and {m} inner ports and a file with {} \
                 ports; this one has {} ports",
                2 * m,
                x.net.n()
            ));
        }
        if !x.net.modes().is_empty() {
            return bad("mixed-mode data cannot be used as a fixture".into());
        }
        let all: Vec<usize> = x.outer.iter().chain(x.inner).copied().collect();
        if let Err(e) = check_order(2 * m, &all) {
            return bad(e.msg);
        }
        for &p in x.ports {
            if p >= n || std::mem::replace(&mut used[p], true) {
                return bad(format!(
                    "port {} of the network does not exist or has a second fixture",
                    p + 1
                ));
            }
        }
        if !measured.same_grid(x.net) {
            return bad("its frequencies differ from those of the network".into());
        }
        let r: Vec<f64> = (x.ports.iter().chain(x.ports))
            .map(|&p| measured.z0()[p])
            .collect();
        nets.push(x.net.permute(&all)?.renormalize(&r)?);
    }
    Ok(Prepared { n, used, nets })
}

impl Prepared {
    pub(crate) fn blocks(&self, fixtures: &[Fixture], k: usize) -> Blocks {
        let (n, used) = (self.n, &self.used);
        // blocks of the 2N-port; a port without a fixture is a through
        let (mut oo, mut ii) = (zeros(n, 1), zeros(n, 1));
        let (mut oi, mut io) = (zeros(n, 1), zeros(n, 1));
        for p in 0..n {
            if !used[p] {
                oi[p * n + p] = ONE;
                io[p * n + p] = ONE;
            }
        }
        for (x, net) in fixtures.iter().zip(&self.nets) {
            let (m, f) = (x.ports.len(), net.at(k));
            for (i, &p) in x.ports.iter().enumerate() {
                for (j, &q) in x.ports.iter().enumerate() {
                    let at = |r: usize, c: usize| f[r * 2 * m + c];
                    oo[p * n + q] = at(i, j);
                    oi[p * n + q] = at(i, m + j);
                    io[p * n + q] = at(m + i, j);
                    ii[p * n + q] = at(m + i, m + j);
                }
            }
        }
        Blocks { oo, oi, io, ii }
    }
}

/// Removes `fixtures` from `measured`. Ports without a fixture stay as they are. Frequencies
/// must agree to 1e-9 relative; fixtures are first converted to the reference resistances of the
/// measured ports on both sides.
pub fn deembed(measured: &NPort, fixtures: &[Fixture]) -> Result<Deembedded, Error> {
    let n = measured.n();
    let prepared = prepare(measured, fixtures)?;
    let points = measured.f().len();
    let mut s = Vec::with_capacity(measured.s().len());
    let mut amplification = Vec::with_capacity(points);
    let mut lost = 0;
    for k in 0..points {
        let Blocks { oo, oi, io, ii } = prepared.blocks(fixtures, k);
        let (amp, dut) = one(n, measured.at(k), &oo, &oi, &io, &ii);
        amplification.push(amp);
        match dut {
            Some(d) => s.extend(d),
            None => {
                lost += 1;
                s.extend(std::iter::repeat_n(NAN, n * n));
            }
        }
    }
    let mut net = measured.rebuilt(measured.z0().to_vec(), s, None)?;
    if !measured.names().is_empty() {
        net = net.with_names(measured.names().to_vec())?;
    }
    Ok(Deembedded {
        net,
        amplification,
        lost,
    })
}

fn one(
    n: usize,
    sm: &[C64],
    oo: &[C64],
    oi: &[C64],
    io: &[C64],
    ii: &[C64],
) -> (f64, Option<Vec<C64>>) {
    // The usual test for singular matrices would refuse a fixture whose ports have very different
    // losses; here the amplification is the criterion.
    let id = identity(n);
    let (Some(a), Some(b)) = (inverse(n, oi, &id), inverse(n, io, &id)) else {
        return (f64::INFINITY, None);
    };
    let amp = largest_singular_value(n, &a) * largest_singular_value(n, &b);
    if amp.is_nan() || amp > AMPLIFICATION_MAX {
        return (if amp.is_nan() { f64::INFINITY } else { amp }, None);
    }
    let d: Vec<C64> = sm.iter().zip(oo).map(|(x, y)| sub(*x, *y)).collect();
    let x = matmul(n, &matmul(n, &a, &d), &b);
    let mut m = vec![ZERO; n * n];
    for i in 0..n {
        for j in 0..n {
            let mut v = ZERO;
            for k in 0..n {
                v = fma(ii[i * n + k], x[k * n + j], v);
            }
            m[i * n + j] = v;
        }
        m[i * n + i] = add(m[i * n + i], ONE);
    }
    let Some(dut) = solve_right(n, &x, &m) else {
        return (amp, None);
    };
    // M = Foo + Foi (1 - D Fii)^-1 D Fio, so dD = (1 - D Fii) Foi^-1 dM Fio^-1 (1 - Fii D)
    let rest = |a: &[C64], b: &[C64]| -> Vec<C64> {
        let ab = matmul(n, a, b);
        id.iter().zip(ab).map(|(i, v)| sub(*i, v)).collect()
    };
    let left = matmul(n, &rest(&dut, ii), &a);
    let right = matmul(n, &b, &rest(ii, &dut));
    let amp = largest_singular_value(n, &left) * largest_singular_value(n, &right);
    if amp.is_nan() || amp > AMPLIFICATION_MAX {
        return (if amp.is_nan() { f64::INFINITY } else { amp }, None);
    }
    (amp, Some(dut))
}

fn inverse(n: usize, a: &[C64], id: &[C64]) -> Option<Vec<C64>> {
    let (mut a, mut b) = (a.to_vec(), id.to_vec());
    crate::dense::equilibrate_rows(n, &mut a, &mut b);
    crate::dense::solve_left(n, &a, &b)
}

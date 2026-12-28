//! Differential and common mode of line pairs.
//!
//! For two lines (+, -) with the same reference resistance R the mode waves are
//! `a_d = (a+ - a-)/sqrt 2`, `a_c = (a+ + a-)/sqrt 2`, the same for b, with the reference
//! resistances 2 R (differential) and R/2 (common): Touchstone 2.1 specification, "Introduction to
//! Mixed-Mode Concepts", eq. (i)-(l); introduced by D. E. Bockelman, W. R. Eisenstadt, "Combined
//! Differential and Common-Mode Scattering Parameters: Theory and Simulation", IEEE Trans. MTT-43,
//! 1995. So `Smm = T S T^T` with an orthogonal T.

use crate::dense::{ZERO, transpose};
use crate::{C64, Error, Mode, NPort};

const H: f64 = std::f64::consts::FRAC_1_SQRT_2;

/// A logical port for [`NPort::mixed`], 0-based single-ended port numbers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pairing {
    /// Lines (+, -).
    Pair(usize, usize),
    Single(usize),
}

/// The names of the logical ports: `d1`, `c1`, `s3` ...; the number is the position in the list
/// given to [`NPort::mixed`].
fn name(prefix: char, k: usize) -> String {
    format!("{prefix}{}", k + 1)
}

fn matrix(n: usize, modes: &[Mode]) -> Vec<C64> {
    let mut t = vec![ZERO; n * n];
    for (i, m) in modes.iter().enumerate() {
        match *m {
            Mode::Single(a) => t[i * n + a] = C64::new(1.0, 0.0),
            Mode::Diff(a, b) => {
                t[i * n + a] = C64::new(H, 0.0);
                t[i * n + b] = C64::new(-H, 0.0);
            }
            Mode::Common(a, b) => {
                t[i * n + a] = C64::new(H, 0.0);
                t[i * n + b] = C64::new(H, 0.0);
            }
        }
    }
    t
}

impl NPort {
    /// Mixed-mode S. The result has all differential modes first, then all common modes, then the
    /// single-ended ports, each in the order of `ports`; the ports get the names `d1`, `c1`,
    /// `s3`, so S of row `d2`, column `c1` is what is usually called Sdc21. Every port must
    /// appear once. Both lines of a pair need the same reference resistance.
    pub fn mixed(&self, ports: &[Pairing]) -> Result<NPort, Error> {
        if !self.modes().is_empty() {
            return Err(Error::new("the data is in mixed mode already"));
        }
        let (mut modes, mut names) = (Vec::new(), Vec::new());
        for (k, p) in ports.iter().enumerate() {
            if let Pairing::Pair(a, b) = *p {
                modes.push(Mode::Diff(a, b));
                names.push(name('d', k));
            }
        }
        for (k, p) in ports.iter().enumerate() {
            if let Pairing::Pair(a, b) = *p {
                modes.push(Mode::Common(a, b));
                names.push(name('c', k));
            }
        }
        for (k, p) in ports.iter().enumerate() {
            if let Pairing::Single(a) = *p {
                modes.push(Mode::Single(a));
                names.push(name('s', k));
            }
        }
        if modes.len() != self.n() {
            return Err(Error::new(format!(
                "the pairs and single ports name {} ports, the network has {}: name every port \
                 once (a single number stays single-ended)",
                modes.len(),
                self.n()
            )));
        }
        crate::nport::check_modes(self.n(), &modes).map_err(Error::new)?;
        let z0 = mode_z0(&modes, self.z0())?;
        let (s, c) = self.transform(&matrix(self.n(), &modes));
        self.rebuilt(z0, s, c)?.with_names(names)?.with_modes(modes)
    }

    /// Back to single-ended ports 1..n (the port names of the modes are dropped).
    pub fn single_ended(&self) -> Result<NPort, Error> {
        if self.modes().is_empty() {
            return Ok(self.clone());
        }
        let z0 = self.line_z0()?;
        let n = self.n();
        let (s, c) = self.transform(&transpose(n, &matrix(n, self.modes())));
        self.rebuilt(z0, s, c)
    }

    /// The reference resistance of every single-ended line: the port's own for single-ended data;
    /// R of `2 R` and `R/2` for mixed-mode data, an error if a pair does not have this ratio.
    pub fn line_z0(&self) -> Result<Vec<f64>, Error> {
        if self.modes().is_empty() {
            return Ok(self.z0().to_vec());
        }
        let mut r = vec![0.0; self.n()];
        for (m, z) in self.modes().iter().zip(self.z0()) {
            match *m {
                Mode::Single(a) => r[a] = *z,
                Mode::Diff(a, b) => (r[a], r[b]) = (0.5 * z, 0.5 * z),
                Mode::Common(..) => {}
            }
        }
        for (m, z) in self.modes().iter().zip(self.z0()) {
            if let Mode::Common(a, b) = *m
                && r[a] != 2.0 * z
            {
                return Err(Error::new(format!(
                    "lines {} and {} have the reference {} ohm in the differential and {z} ohm in \
                     the common mode; only 2 R and R/2 of the same R can be split into lines",
                    a + 1,
                    b + 1,
                    2.0 * r[a]
                )));
            }
        }
        Ok(r)
    }
}

/// The reference resistances of the modes for lines with the resistances `r`.
pub(crate) fn mode_z0(modes: &[Mode], r: &[f64]) -> Result<Vec<f64>, Error> {
    (modes.iter())
        .map(|m| match *m {
            Mode::Single(a) => Ok(r[a]),
            Mode::Diff(a, b) | Mode::Common(a, b) if r[a] != r[b] => Err(Error::new(format!(
                "lines {} and {} of a pair have different reference resistances ({} and {} ohm); \
                 renormalize them to one value first",
                a + 1,
                b + 1,
                r[a],
                r[b]
            ))),
            Mode::Diff(a, _) => Ok(2.0 * r[a]),
            Mode::Common(a, _) => Ok(0.5 * r[a]),
        })
        .collect()
}

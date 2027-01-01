//! The N-port data type.

use crate::dense::{ZERO, congruence, transpose};
use crate::{C64, Error};

/// What a row/column of the matrices stands for. The numbers are 0-based single-ended lines.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// A single-ended port.
    Single(usize),
    /// Differential mode of the line pair (+, -): `V = V+ - V-`, `I = (I+ - I-)/2`.
    Diff(usize, usize),
    /// Common mode of the line pair (+, -): `V = (V+ + V-)/2`, `I = I+ + I-`.
    Common(usize, usize),
}

/// The four noise parameters of a two-port at one frequency; port 1 is the source.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NoisePoint {
    /// Frequency, Hz.
    pub f: f64,
    /// Minimum noise figure, dB.
    pub nfmin_db: f64,
    /// Source reflection coefficient of the minimum, for the reference resistance of port 1.
    pub gopt: C64,
    /// Noise resistance, ohm.
    pub rn: f64,
}

/// Network parameters of an N-port over frequency, stored as S. The constructors keep these rules:
/// at least one port; frequencies finite, >= 0 and strictly rising; reference resistances real,
/// finite and > 0; `s` has one `n x n` matrix per frequency, row by row. S itself may hold NaN
/// (a tool's "does not exist here").
#[derive(Clone, Debug, PartialEq)]
pub struct NPort {
    f: Vec<f64>,
    z0: Vec<f64>,
    s: Vec<C64>,
    names: Vec<String>,
    modes: Vec<Mode>,
    waves: Option<Vec<C64>>,
    noise: Vec<NoisePoint>,
    /// See [`NPort::matched_nf`].
    matched: Vec<f64>,
    large: Vec<String>,
}

fn rising(f: impl Iterator<Item = f64>) -> Result<(), Error> {
    let mut last = -1.0;
    for x in f {
        if !x.is_finite() || x < 0.0 {
            return Err(Error::new(format!("frequency {x:?} is not a number >= 0")));
        }
        if x <= last {
            return Err(Error::new(format!(
                "frequencies must rise: {x:?} Hz follows {last:?} Hz"
            )));
        }
        last = x;
    }
    Ok(())
}

impl NPort {
    /// Single-ended data: frequencies (Hz), reference resistance per port (ohm), and S as
    /// `s[(k * n + row) * n + column]`.
    pub fn new(f: Vec<f64>, z0: Vec<f64>, s: Vec<C64>) -> Result<NPort, Error> {
        let n = z0.len();
        if n == 0 {
            return Err(Error::new("a network needs at least one port"));
        }
        for (i, r) in z0.iter().enumerate() {
            if !(r.is_finite() && *r > 0.0) {
                return Err(Error::new(format!(
                    "reference resistance of port {} is {r:?}; it must be a real number > 0",
                    i + 1
                )));
            }
        }
        rising(f.iter().copied())?;
        let want = n.checked_mul(n).and_then(|m| m.checked_mul(f.len()));
        if want != Some(s.len()) {
            return Err(Error::new(format!(
                "{} S values do not fit {} frequencies and {n} ports",
                s.len(),
                f.len()
            )));
        }
        Ok(NPort {
            f,
            z0,
            s,
            names: Vec::new(),
            modes: Vec::new(),
            waves: None,
            noise: Vec::new(),
            matched: Vec::new(),
            large: Vec::new(),
        })
    }

    /// Port names (one per port).
    pub fn with_names(mut self, names: Vec<String>) -> Result<NPort, Error> {
        if names.len() != self.n() {
            return Err(Error::new(format!(
                "{} port names for {} ports",
                names.len(),
                self.n()
            )));
        }
        self.names = names;
        Ok(self)
    }

    /// Large-signal S-parameters: `lines` say so and for which levels, the first beginning with
    /// [`crate::touchstone::LARGE_SIGNAL`]. The writer puts them into every file.
    pub fn with_large_signal(mut self, lines: Vec<String>) -> NPort {
        self.large = lines;
        self
    }

    /// Empty: a linear network, as far as is known.
    pub fn large_signal(&self) -> &[String] {
        &self.large
    }

    /// Declares mixed-mode data: one mode per row. Every line `0..n` must appear either in one
    /// `Single` or in one `Diff` and one `Common` of the same ordered pair.
    pub fn with_modes(mut self, modes: Vec<Mode>) -> Result<NPort, Error> {
        check_modes(self.n(), &modes).map_err(Error::new)?;
        if !self.noise.is_empty() {
            return Err(Error::new("noise parameters need two single-ended ports"));
        }
        self.modes = modes;
        Ok(self)
    }

    /// Noise wave correlation matrices ([`crate::noise`]), W/Hz, same layout as S.
    pub fn with_waves(mut self, c: Vec<C64>) -> Result<NPort, Error> {
        if c.len() != self.s.len() {
            return Err(Error::new(format!(
                "{} noise wave values for {} S values",
                c.len(),
                self.s.len()
            )));
        }
        self.waves = Some(c);
        Ok(self)
    }

    /// A table of noise parameters (two single-ended ports only; own frequencies, rising).
    pub fn with_noise(mut self, noise: Vec<NoisePoint>) -> Result<NPort, Error> {
        if !noise.is_empty() && (self.n() != 2 || !self.modes.is_empty()) {
            return Err(Error::new("noise parameters need two single-ended ports"));
        }
        rising(noise.iter().map(|p| p.f))?;
        self.noise = noise;
        self.matched = Vec::new();
        Ok(self)
    }

    /// Noise figures (dB) with the reference resistance of port 1 as the source, one per row of the
    /// noise table, from a source that computed them directly.
    pub fn with_matched_nf(mut self, nf_db: Vec<f64>) -> Result<NPort, Error> {
        if nf_db.len() != self.noise.len() {
            return Err(Error::new(format!(
                "{} noise figures for {} rows of noise parameters",
                nf_db.len(),
                self.noise.len()
            )));
        }
        self.matched = nf_db;
        Ok(self)
    }

    /// The same network with the matrix `s` at 0 Hz in front, which must be real; noise data gets no
    /// row there.
    pub fn with_zero_hz(mut self, s: Vec<C64>) -> Result<NPort, Error> {
        if self.waves.is_some() || s.len() != self.n() * self.n() {
            return Err(Error::new("a row at 0 Hz does not fit this network"));
        }
        if let Some(z) = s.iter().find(|z| !z.re.is_finite() || z.im != 0.0) {
            return Err(Error::new(format!("S is {:e} {:+e}j there", z.re, z.im)));
        }
        self.f.insert(0, 0.0);
        self.s
            .splice(0..0, s.iter().map(|z| C64 { re: z.re, im: 0.0 }));
        Ok(self)
    }

    /// Number of ports.
    pub fn n(&self) -> usize {
        self.z0.len()
    }
    /// Frequencies, Hz.
    pub fn f(&self) -> &[f64] {
        &self.f
    }
    /// Reference resistance per port, ohm (mixed mode: 2 R for a differential, R/2 for a common
    /// mode of two lines with R).
    pub fn z0(&self) -> &[f64] {
        &self.z0
    }
    /// All S values, `[(k * n + row) * n + column]`.
    pub fn s(&self) -> &[C64] {
        &self.s
    }
    /// The S matrix at frequency `k`, row by row.
    pub fn at(&self, k: usize) -> &[C64] {
        let m = self.n() * self.n();
        &self.s[k * m..(k + 1) * m]
    }
    /// Port names; empty if there are none.
    pub fn names(&self) -> &[String] {
        &self.names
    }
    /// The modes of mixed-mode data; empty = single-ended ports 1..n.
    pub fn modes(&self) -> &[Mode] {
        &self.modes
    }
    /// The noise figures of [`NPort::with_matched_nf`]; empty if there are none.
    pub fn matched_nf(&self) -> &[f64] {
        &self.matched
    }
    /// Noise wave correlation matrices, if known.
    pub fn waves(&self) -> Option<&[C64]> {
        self.waves.as_deref()
    }
    /// The noise wave correlation matrix at frequency `k`.
    pub fn waves_at(&self, k: usize) -> Option<&[C64]> {
        let m = self.n() * self.n();
        Some(&self.waves.as_ref()?[k * m..(k + 1) * m])
    }
    /// The table of noise parameters; empty if there is none.
    pub fn noise(&self) -> &[NoisePoint] {
        &self.noise
    }

    /// The ports in a new order: port `i` of the result is port `order[i]` (0-based) of `self`.
    /// `permute(&[1, 0])` turns a two-port round. The noise parameter table belongs to port 1 as
    /// the source, so it is kept only if the order does not change; the noise waves move along.
    pub fn permute(&self, order: &[usize]) -> Result<NPort, Error> {
        let n = self.n();
        check_order(n, order)?;
        let pick = |s: &[C64]| {
            let mut out = Vec::with_capacity(s.len());
            for m in s.chunks_exact(n * n) {
                for &i in order {
                    for &j in order {
                        out.push(m[i * n + j]);
                    }
                }
            }
            out
        };
        let same = order.iter().enumerate().all(|(i, o)| i == *o);
        Ok(NPort {
            f: self.f.clone(),
            z0: order.iter().map(|&i| self.z0[i]).collect(),
            s: pick(&self.s),
            names: (self.names.iter().enumerate())
                .map(|(i, _)| self.names[order[i]].clone())
                .collect(),
            modes: (self.modes.iter().enumerate())
                .map(|(i, _)| self.modes[order[i]])
                .collect(),
            waves: self.waves.as_deref().map(pick),
            noise: if same { self.noise.clone() } else { Vec::new() },
            matched: if same {
                self.matched.clone()
            } else {
                Vec::new()
            },
            large: self.large.clone(),
        })
    }

    /// Applies `S' = T S T^T`, `C' = T C T^T` with a real orthogonal `T` (row-major).
    pub(crate) fn transform(&self, t: &[C64]) -> (Vec<C64>, Option<Vec<C64>>) {
        let n = self.n();
        debug_assert_eq!(transpose(n, &transpose(n, t)), t);
        let all = |s: &[C64]| {
            let mut out = Vec::with_capacity(s.len());
            for m in s.chunks_exact(n * n) {
                out.extend(congruence(n, t, m));
            }
            out
        };
        (all(&self.s), self.waves.as_deref().map(all))
    }

    /// Same frequencies, new matrices; names, modes, noise data are not taken over.
    pub(crate) fn rebuilt(
        &self,
        z0: Vec<f64>,
        s: Vec<C64>,
        waves: Option<Vec<C64>>,
    ) -> Result<NPort, Error> {
        let mut p = NPort::new(self.f.clone(), z0, s)?;
        p.waves = waves;
        Ok(p)
    }

    /// True if both have the same frequencies to 1e-9 relative.
    pub fn same_grid(&self, other: &NPort) -> bool {
        self.f.len() == other.f.len()
            && (self.f.iter().zip(&other.f)).all(|(a, b)| (a - b).abs() <= 1e-9 * a.abs())
    }
}

/// `order` must be a permutation of `0..n`.
pub(crate) fn check_order(n: usize, order: &[usize]) -> Result<(), Error> {
    let mut seen = vec![false; n];
    if order.len() != n
        || !order
            .iter()
            .all(|&i| i < n && !std::mem::replace(&mut seen[i], true))
    {
        return Err(Error::new(format!(
            "the port order must name each of the {n} ports once"
        )));
    }
    Ok(())
}

/// The rules of the Touchstone 2.1 specification for `[Mixed-Mode Order]`.
pub(crate) fn check_modes(n: usize, modes: &[Mode]) -> Result<(), String> {
    if modes.len() != n {
        return Err(format!("{} mode descriptors for {n} ports", modes.len()));
    }
    // per line: 0 = unused, 1 = single, 2 = pair
    let mut single = vec![false; n];
    let mut diff = vec![None; n];
    let mut comm = vec![None; n];
    for m in modes {
        let (a, b, t) = match *m {
            Mode::Single(a) => {
                if a >= n || std::mem::replace(&mut single[a], true) {
                    return Err(format!("port {} is out of range or named twice", a + 1));
                }
                continue;
            }
            Mode::Diff(a, b) => (a, b, &mut diff),
            Mode::Common(a, b) => (a, b, &mut comm),
        };
        if a >= n || b >= n || a == b || t[a].is_some() || t[b].is_some() {
            return Err(format!(
                "the pair {},{} is out of range or uses a port twice",
                a + 1,
                b + 1
            ));
        }
        t[a] = Some((a, b));
        t[b] = Some((a, b));
    }
    for i in 0..n {
        if diff[i] != comm[i] || single[i] == diff[i].is_some() {
            return Err(format!(
                "port {} needs either one S descriptor or a D and a C descriptor of the same pair",
                i + 1
            ));
        }
    }
    Ok(())
}

/// A zero matrix set for `points` frequencies.
pub(crate) fn zeros(n: usize, points: usize) -> Vec<C64> {
    vec![ZERO; n * n * points]
}

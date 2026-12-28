//! Names and selection of ports, frequency window, symmetry.

use crate::check::{PerFrequency, per_frequency};
use crate::dense::{abs, finite, sub};
use crate::nport::check_order;
use crate::{Error, Mode, NPort};

impl NPort {
    /// The labels of the modes of mixed-mode data, `d1`, `c1`, `s3`; `None` for single-ended data.
    /// The port names if they have this form ([`NPort::mixed`] gives them), else the pairs are
    /// numbered in the order of their differential modes and the single lines after them.
    pub fn mode_labels(&self) -> Option<Vec<String>> {
        if self.modes().is_empty() {
            return None;
        }
        let ok = |(name, m): (&String, &Mode)| {
            let letter = match m {
                Mode::Single(_) => 's',
                Mode::Diff(..) => 'd',
                Mode::Common(..) => 'c',
            };
            (name.strip_prefix(letter))
                .is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
        };
        if self.names().len() == self.n() && self.names().iter().zip(self.modes()).all(ok) {
            return Some(self.names().to_vec());
        }
        let pairs: Vec<(usize, usize)> = (self.modes().iter())
            .filter_map(|m| match *m {
                Mode::Diff(a, b) => Some((a, b)),
                _ => None,
            })
            .collect();
        let mut single = pairs.len();
        let at = |p: (usize, usize)| pairs.iter().position(|q| *q == p).map_or(0, |i| i + 1);
        Some(
            (self.modes().iter())
                .map(|m| match *m {
                    Mode::Diff(a, b) => format!("d{}", at((a, b))),
                    Mode::Common(a, b) => format!("c{}", at((a, b))),
                    Mode::Single(_) => {
                        single += 1;
                        format!("s{single}")
                    }
                })
                .collect(),
        )
    }

    /// Indices as in `S21`: `21`, from ten ports on `10_2`, for mixed-mode data `dd21` (output mode,
    /// input mode, output port, input port). 0-based row and column.
    pub fn entry_label(&self, row: usize, col: usize) -> String {
        let sep = if self.n() < 10 { "" } else { "_" };
        match self.mode_labels() {
            None => format!("{}{sep}{}", row + 1, col + 1),
            Some(l) => {
                let ((a, i), (b, j)) = (l[row].split_at(1), l[col].split_at(1));
                format!("{a}{b}{i}{sep}{j}")
            }
        }
    }

    /// Some of the ports (0-based), in the given order; the others stay terminated in their
    /// reference resistances. `select(&[1, 0])` of a two-port turns it round. A part of mixed-mode
    /// data, e.g. all differential modes, is an ordinary network with the modes' reference
    /// resistances and the labels of the modes as port names. A noise parameter table is kept only
    /// if nothing changes.
    pub fn select(&self, ports: &[usize]) -> Result<NPort, Error> {
        let n = self.n();
        if ports.len() == n {
            return self.permute(ports);
        }
        let mut seen = vec![false; n];
        for &p in ports {
            if p >= n || std::mem::replace(&mut seen[p], true) {
                return Err(Error::new(format!(
                    "port {} does not exist or is named twice (the network has {n} ports)",
                    p + 1
                )));
            }
        }
        let pick = |s: &[crate::C64]| {
            let mut out = Vec::with_capacity(self.f().len() * ports.len() * ports.len());
            for m in s.chunks_exact(n * n) {
                for &i in ports {
                    out.extend(ports.iter().map(|&j| m[i * n + j]));
                }
            }
            out
        };
        let z0 = ports.iter().map(|&p| self.z0()[p]).collect();
        let out = self.rebuilt(z0, pick(self.s()), self.waves().map(pick))?;
        let names = self.mode_labels().unwrap_or_else(|| self.names().to_vec());
        if names.is_empty() {
            return Ok(out);
        }
        out.with_names(ports.iter().map(|&p| names[p].clone()).collect())
    }

    /// The part with `from <= f <= to`, network and noise data.
    pub fn window(&self, from: f64, to: f64) -> Result<NPort, Error> {
        let m = self.n() * self.n();
        let inside = |f: f64| f >= from && f <= to;
        let k: Vec<usize> = (0..self.f().len())
            .filter(|&k| inside(self.f()[k]))
            .collect();
        let pick = |s: &[crate::C64]| {
            (k.iter())
                .flat_map(|&k| s[k * m..(k + 1) * m].iter().copied())
                .collect::<Vec<_>>()
        };
        let f = k.iter().map(|&k| self.f()[k]).collect();
        let mut out = NPort::new(f, self.z0().to_vec(), pick(self.s()))?;
        if let Some(c) = self.waves() {
            out = out.with_waves(pick(c))?;
        }
        if !self.names().is_empty() {
            out = out.with_names(self.names().to_vec())?;
        }
        if !self.modes().is_empty() {
            return out.with_modes(self.modes().to_vec());
        }
        out.with_noise(
            (self.noise().iter())
                .filter(|p| inside(p.f))
                .copied()
                .collect(),
        )
    }

    /// Whether the network stays the same when its ports change places: per frequency the largest
    /// `|Sij - Sp(i)p(j)|`, `p(i)` = `partner[i]` (0-based; `[1, 0]` turns a two-port round, so this
    /// compares S11 with S22 and S12 with S21). Frequencies with NaN are skipped. Ports that change
    /// places need the same reference resistance.
    pub fn symmetry(&self, partner: &[usize], limit: f64) -> Result<PerFrequency, Error> {
        let n = self.n();
        check_order(n, partner)?;
        for (i, &p) in partner.iter().enumerate() {
            if self.z0()[i] != self.z0()[p] {
                return Err(Error::new(format!(
                    "ports {} and {} have different reference resistances ({} and {} ohm); \
                     renormalize them to one value to test the symmetry",
                    i + 1,
                    p + 1,
                    self.z0()[i],
                    self.z0()[p]
                )));
            }
        }
        let worst: Vec<f64> = (0..self.f().len())
            .map(|k| {
                let s = self.at(k);
                if !s.iter().all(|x| finite(*x)) {
                    return f64::NAN;
                }
                let mut w = 0.0;
                for i in 0..n {
                    for j in 0..n {
                        let d = abs(sub(s[i * n + j], s[partner[i] * n + partner[j]]));
                        if d > w {
                            w = d;
                        }
                    }
                }
                w
            })
            .collect();
        Ok(per_frequency(&worst, limit))
    }
}

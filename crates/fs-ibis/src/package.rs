//! The coupled package of some pins of a component as a circuit of ordinary elements.
//!
//! The matrices of `[Define Package Model]` ("RLC Matrix Notes" of the format): `L` self and
//! mutual inductances, `R` the same for the resistances, `C` Maxwell's capacitance matrix
//! (couplings negative). For the pins that take part in the simulation
//!
//! ```text
//! v_pin,i - v_die,i = SUM_j ( R_ij i_j + L_ij di_j/dt )
//! i_C,i = SUM_j C_ij dv_pin,j/dt = C_i0 dv_i/dt + SUM_(j != i) (-C_ij) d(v_i - v_j)/dt,
//! C_i0 = SUM_j C_ij
//! ```
//!
//! The sums run over the chosen pins only: a pin without a part carries no current and rests at
//! ground. That is a part of the matrix around its diagonal, so it is passive when the whole is.

use crate::{Error, Matrix, PackageModel};

/// Rounding of the text of a file that a sum of matrix entries may show.
const ROUNDING: f64 = 1e-6;
/// Smallest pivot of a positive definite matrix, as a part of the diagonal.
const PIVOT: f64 = 1e-12;

/// The elements between the pins and dies of a group; numbers count the pins of the group.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Network {
    /// In series from the pin to the die.
    pub r: Vec<f64>,
    pub l: Vec<f64>,
    /// Couplings `i < j`: inductive as a coupling factor, mutual resistance, capacitance between
    /// the pins.
    pub k: Vec<(usize, usize, f64)>,
    pub r_mutual: Vec<(usize, usize, f64)>,
    pub c_mutual: Vec<(usize, usize, f64)>,
    /// From the pin to ground.
    pub c: Vec<f64>,
    /// Pins outside of the group that couple to it, and the strongest inductive one: pin of the
    /// group, other pin (index in the package model), coupling factor.
    pub open: usize,
    pub strongest: Option<(usize, usize, f64)>,
}

/// Cholesky factorisation of the symmetric matrix `a` (`n` rows): the first row whose pivot is not
/// positive, or `None` for a definite matrix. With `semi` a pivot may be 0 when the rest of its
/// column is. Rows that are 0 everywhere are left out.
fn indefinite(a: &mut [f64], n: usize, semi: bool) -> Option<usize> {
    for j in 0..n {
        if (0..n).all(|i| a[i * n + j] == 0.0 && a[j * n + i] == 0.0) {
            continue;
        }
        let diag = a[j * n + j];
        let mut d = diag;
        for k in 0..j {
            d -= a[j * n + k] * a[j * n + k];
        }
        let least = PIVOT * diag;
        let zero = semi && diag > 0.0 && d.abs() <= least;
        if !(d > least) && !zero {
            return Some(j);
        }
        let root = if zero { 0.0 } else { d.sqrt() };
        a[j * n + j] = root;
        for i in j + 1..n {
            let mut s = a[i * n + j];
            for k in 0..j {
                s -= a[i * n + k] * a[j * n + k];
            }
            if zero {
                if s.abs() > PIVOT.sqrt() * diag {
                    return Some(j);
                }
                a[i * n + j] = 0.0;
            } else {
                a[i * n + j] = s / root;
            }
        }
    }
    None
}

impl Matrix {
    /// The rows and columns `pins`, row by row.
    fn part(&self, pins: &[usize]) -> Vec<f64> {
        let rows = pins
            .iter()
            .flat_map(|&i| pins.iter().map(move |&j| self.get(i, j)));
        rows.collect()
    }

    /// The first of `pins` at which this part of the matrix stops being positive definite.
    fn not_definite(&self, pins: &[usize], semi: bool) -> Option<usize> {
        indefinite(&mut self.part(pins), pins.len(), semi).map(|k| pins[k])
    }

    /// The same for the whole matrix of `n` pins, one connected block after the other.
    pub(crate) fn indefinite_at(&self, n: usize, semi: bool) -> Option<usize> {
        let mut root: Vec<usize> = (0..n).collect();
        fn find(root: &mut [usize], mut i: usize) -> usize {
            while root[i] != i {
                root[i] = root[root[i]];
                i = root[i];
            }
            i
        }
        for &(i, j, v) in &self.entries {
            let (a, b) = (find(&mut root, i), find(&mut root, j));
            if v != 0.0 && a != b {
                let (a, b) = if a < b { (a, b) } else { (b, a) };
                root[b] = a;
            }
        }
        let mut blocks = vec![vec![]; n];
        for i in 0..n {
            let r = find(&mut root, i);
            blocks[r].push(i);
        }
        let mut blocks = blocks.iter().filter(|b| !b.is_empty());
        blocks.find_map(|b| self.not_definite(b, semi))
    }

    fn couples(&self, pin: usize) -> bool {
        let to = |&(i, j, v): &(usize, usize, f64)| i != j && (i == pin || j == pin) && v != 0.0;
        self.entries.iter().any(to)
    }
}

impl PackageModel {
    /// The pin (a place in [`PackageModel::pins`]) has a coupling to another one.
    pub fn couples(&self, pin: usize) -> bool {
        let all = [&self.r, &self.l, &self.c];
        all.into_iter().flatten().any(|m| m.couples(pin))
    }

    /// The circuit of `pins`, all different.
    pub fn network(&self, pins: &[usize]) -> Result<Network, Error> {
        let n = pins.len();
        let mut o = Network {
            r: vec![0.0; n],
            l: vec![0.0; n],
            c: vec![0.0; n],
            ..Network::default()
        };
        let name = |p: usize| &self.pins[p];
        for (m, what, semi) in [
            (&self.l, "Inductance", false),
            (&self.r, "Resistance", true),
        ] {
            if let Some(m) = m
                && let Some(p) = m.not_definite(pins, semi)
            {
                let msg = format!(
                    "package model {}: the [{what} Matrix] of the pins in use is not positive \
                     definite (pin {}): the package would deliver energy",
                    self.name,
                    name(p)
                );
                return Err(Error::at(m.line, msg));
            }
        }
        let pairs = || (0..n).flat_map(|i| (i + 1..n).map(move |j| (i, j)));
        if let Some(m) = &self.r {
            o.r = pins.iter().map(|&p| m.get(p, p)).collect();
            let all = pairs().map(|(i, j)| (i, j, m.get(pins[i], pins[j])));
            o.r_mutual = all.filter(|e| e.2 != 0.0).collect();
        }
        if let Some(m) = &self.l {
            o.l = pins.iter().map(|&p| m.get(p, p)).collect();
            let all = pairs().map(|(i, j)| (i, j, m.get(pins[i], pins[j])));
            let all = all.filter(|e| e.2 != 0.0);
            o.k = all
                .map(|(i, j, v)| (i, j, v / (o.l[i] * o.l[j]).sqrt()))
                .collect();
        }
        if let Some(m) = &self.c {
            for i in 0..n {
                let own = m.get(pins[i], pins[i]);
                let mut c = own;
                for j in (0..n).filter(|&j| j != i) {
                    let v = m.get(pins[i], pins[j]);
                    if v > 0.0 {
                        let msg = format!(
                            "package model {}: the capacitance between pins {} and {} is \
                             positive in the matrix, that is a negative capacitor",
                            self.name,
                            name(pins[i]),
                            name(pins[j])
                        );
                        return Err(Error::at(m.line, msg));
                    }
                    c += v;
                    if v != 0.0 && i < j {
                        o.c_mutual.push((i, j, -v));
                    }
                }
                if !(c >= -ROUNDING * own) {
                    let msg = format!(
                        "package model {}: the capacitances between pin {} and the others are \
                         larger than its own: a negative capacitance to ground remains",
                        self.name,
                        name(pins[i])
                    );
                    return Err(Error::at(m.line, msg));
                }
                o.c[i] = if c > 0.0 { c } else { 0.0 };
            }
        }
        self.outside(pins, &mut o);
        Ok(o)
    }

    /// The couplings to pins that are not in the group.
    fn outside(&self, pins: &[usize], o: &mut Network) {
        let mut at = vec![usize::MAX; self.pins.len()];
        for (k, &p) in pins.iter().enumerate() {
            at[p] = k;
        }
        let mut seen = vec![false; self.pins.len()];
        for (m, is_l) in [(&self.r, false), (&self.l, true), (&self.c, false)] {
            let Some(m) = m else { continue };
            for &(i, j, v) in &m.entries {
                let (own, other) = match (at[i] != usize::MAX, at[j] != usize::MAX) {
                    (true, false) => (i, j),
                    (false, true) => (j, i),
                    _ => continue,
                };
                if v == 0.0 {
                    continue;
                }
                seen[other] = true;
                let size = (m.get(i, i) * m.get(j, j)).sqrt();
                if is_l && size > 0.0 {
                    let k = v / size;
                    if o.strongest.is_none_or(|s| k.abs() > s.2.abs()) {
                        o.strongest = Some((at[own], other, k));
                    }
                }
            }
        }
        o.open = seen.iter().filter(|s| **s).count();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn matrix(n: usize, v: &[f64]) -> Option<Matrix> {
        let all = (0..n).flat_map(|i| (i..n).map(move |j| (i, j, v[i * n + j])));
        Some(Matrix {
            line: 9,
            entries: all.filter(|e| e.2 != 0.0).collect(),
        })
    }

    fn model(r: Option<Matrix>, l: Option<Matrix>, c: Option<Matrix>) -> PackageModel {
        PackageModel {
            name: "P".into(),
            line: 1,
            description: String::new(),
            pins: ["A", "B", "C"].map(String::from).into(),
            merged: vec![],
            r,
            l,
            c,
            unsupported: vec![],
            notes: vec![],
        }
    }

    const L: [f64; 9] = [4e-9, 1e-9, 2e-9, 1e-9, 4e-9, 0.0, 2e-9, 0.0, 1e-8];
    const C: [f64; 9] = [
        2e-12, -5e-13, 0.0, -5e-13, 3e-12, -1e-12, 0.0, -1e-12, 1e-12,
    ];

    #[test]
    fn elements_of_two_pins() {
        let r = [0.1, 0.02, 0.0, 0.02, 0.2, 0.0, 0.0, 0.0, 0.3];
        let m = model(matrix(3, &r), matrix(3, &L), matrix(3, &C));
        let n = m.network(&[1, 0]).unwrap();
        assert_eq!((n.r.clone(), n.l.clone()), (vec![0.2, 0.1], vec![4e-9; 2]));
        assert_eq!(n.k, [(0, 1, 0.25)]);
        assert_eq!(n.r_mutual, [(0, 1, 0.02)]);
        assert_eq!(n.c_mutual, [(0, 1, 5e-13)]);
        // to ground: the own value less the coupling inside the group
        assert!((n.c[0] - 2.5e-12).abs() < 1e-24 && (n.c[1] - 1.5e-12).abs() < 1e-24);
        // pin C is left out; its coupling to A counts, 2 / sqrt(40)
        let (own, other, k) = n.strongest.unwrap();
        assert_eq!((n.open, own, other), (1, 1, 2));
        assert!((k - 0.1f64.sqrt()).abs() < 1e-12, "{k}");
        assert!(m.couples(2));
        let alone = m.network(&[2]).unwrap();
        assert_eq!((alone.c[0], alone.open, alone.k.len()), (1e-12, 2, 0));
    }

    #[test]
    fn a_package_that_is_not_passive_is_refused() {
        // every coupling factor is below 1, but the three together are not passive
        let bad = [1e-9, 9e-10, 9e-10, 9e-10, 1e-9, -9e-10, 9e-10, -9e-10, 1e-9];
        let m = model(None, matrix(3, &bad), None);
        assert!(m.network(&[0, 1]).is_ok());
        let e = m.network(&[0, 1, 2]).unwrap_err();
        assert_eq!(e.line, 9);
        assert!(e.msg.contains("not positive definite (pin C)"), "{e}");
        assert_eq!(m.l.unwrap().indefinite_at(3, false), Some(2));
        assert_eq!(matrix(3, &L).unwrap().indefinite_at(3, false), None);
        // a common return resistance is passive, k = 1 is not an inductance
        let same = [1.0; 9];
        assert!(
            model(matrix(3, &same), None, None)
                .network(&[0, 1, 2])
                .is_ok()
        );
        assert!(
            model(None, matrix(3, &same), None)
                .network(&[0, 1])
                .is_err()
        );
        let mut c = C;
        c[0] = 4e-13;
        assert!(model(None, None, matrix(3, &c)).network(&[0, 1]).is_err());
        c = C.map(|c| c.abs());
        assert!(model(None, None, matrix(3, &c)).network(&[0, 1]).is_err());
        // a mutual value without the own one
        let mut l = L;
        l[0] = 0.0;
        assert!(model(None, matrix(3, &l), None).network(&[0, 1]).is_err());
    }
}

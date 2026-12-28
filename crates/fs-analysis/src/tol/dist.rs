//! Tolerances, distributions and matched groups: from the name of a part and the number of a
//! board to its value.

use crate::draw;

/// Tag of the draws ([`draw::uniform`]): `fs-draw-1|seed|name|board`.
pub const TAG: &str = "fs-draw-1";

/// How a value lies between its limits. All are cut at the limits, nothing is drawn again.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Dist {
    /// Every value between the limits is as likely as any other (LTspice `mc()`).
    #[default]
    Uniform,
    /// Around the middle of the limits; `None`: a sixth of their distance, so that a plain
    /// tolerance is 3 sigma.
    Normal { sigma: Option<f64> },
    /// One of the two limits, each in half of the boards.
    Corner,
}

/// Something that varies on its own: a deviation from nominal between two limits. It is a
/// fraction of the nominal value (0.01 = 1 %) or an amount in the value's unit ([`Part`]).
#[derive(Clone, Debug, PartialEq)]
pub struct Quantity {
    /// Names its draws, so other parts do not change them. Lower case.
    pub name: String,
    /// `lo <= 0 <= hi`.
    pub lo: f64,
    pub hi: f64,
    pub dist: Dist,
}

/// Normal distribution function.
fn phi(x: f64) -> f64 {
    0.5 * fs_libm::erfc(-x * std::f64::consts::FRAC_1_SQRT_2)
}

impl Quantity {
    /// The deviation for a uniform number in (0, 1); it grows with `u`.
    pub fn at(&self, u: f64) -> f64 {
        let (lo, hi) = (self.lo, self.hi);
        let mid = 0.5 * (lo + hi);
        let v = match self.dist {
            // from the middle: a symmetric tolerance gives the same amount on both sides
            Dist::Uniform => mid + (2.0 * u - 1.0) * (0.5 * (hi - lo)),
            Dist::Corner => return if u < 0.5 { lo } else { hi },
            Dist::Normal { sigma } => {
                let s = sigma.unwrap_or((hi - lo) / 6.0);
                let z = 0.5 * (hi - lo) / s;
                // [-z, z] holds the part `w` of all values around the middle
                let below = phi(-z);
                let w = 1.0 - 2.0 * below;
                mid + s * draw::inverse_normal(below + u * w)
            }
        };
        if v < lo {
            lo
        } else if v > hi {
            hi
        } else {
            v
        }
    }

    /// The deviation of board `board`.
    pub fn draw(&self, seed: u64, board: u64) -> f64 {
        self.at(draw::uniform(TAG, &[&seed, &self.name, &board]))
    }

    /// The deviation at a level of the worst-case search: -1 lower limit, 0 nominal, 1 upper.
    pub fn level(&self, l: i8) -> f64 {
        match l {
            0 => 0.0,
            l if l < 0 => self.lo,
            _ => self.hi,
        }
    }
}

/// What a deviation does to a value.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Change {
    Scale(f64),
    Add(f64),
}

/// A value of the circuit and the quantities that move it.
#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    pub target: String,
    /// Deviations are amounts, not fractions.
    pub absolute: bool,
    /// Indices of its quantities.
    pub by: Vec<usize>,
}

/// All that varies in a study.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Model {
    pub quantities: Vec<Quantity>,
    pub parts: Vec<Part>,
}

/// Limits of a matched group: every part within `tol` of nominal, any two of them within `ratio`
/// of each other.
///
/// Each part is `nominal * (1 + shared) * (1 + own)`. With `own` up to `o = ratio / (2 + ratio)`
/// two parts differ by at most `(1 + o) / (1 - o) = 1 + ratio`, and with `shared` up to
/// `(1 + tol) / (1 + o) - 1` the upper limit is exactly `tol`. The lower one is then inside:
/// `(1 - s)(1 - o) >= 1 - tol` for every `o <= tol`.
pub fn group_limits(tol: f64, ratio: f64) -> Result<(f64, f64), String> {
    if !(tol > 0.0 && tol < 1.0) {
        return Err("tol must be above 0 and below 100 %".into());
    }
    let own = ratio / (2.0 + ratio);
    if !(ratio >= 0.0 && own <= tol) {
        return Err(
            "ratio must be 0 or more, and at most about twice tol (parts further apart are not \
             matched)"
                .into(),
        );
    }
    Ok(((1.0 + tol) / (1.0 + own) - 1.0, own))
}

impl Model {
    /// A part with its own tolerance.
    pub fn part(&mut self, target: &str, absolute: bool, q: Quantity) {
        self.quantities.push(q);
        self.parts.push(Part {
            target: target.into(),
            absolute,
            by: vec![self.quantities.len() - 1],
        });
    }

    /// A matched group.
    pub fn group(
        &mut self,
        name: &str,
        parts: &[String],
        tol: f64,
        ratio: f64,
        dist: Dist,
    ) -> Result<(), String> {
        let (shared, own) = group_limits(tol, ratio)?;
        let q = |name: String, l: f64| Quantity {
            name,
            lo: -l,
            hi: l,
            dist,
        };
        let s = self.quantities.len();
        // brackets cannot stand in the name of a part
        self.quantities
            .push(q(format!("[group.{}]", name.to_lowercase()), shared));
        for p in parts {
            let mut by = vec![s];
            if own > 0.0 {
                by.push(self.quantities.len());
                self.quantities.push(q(p.to_lowercase(), own));
            }
            self.parts.push(Part {
                target: p.clone(),
                absolute: false,
                by,
            });
        }
        Ok(())
    }

    /// The deviations of a board.
    pub fn board(&self, seed: u64, board: u64) -> Vec<f64> {
        (self.quantities.iter())
            .map(|q| q.draw(seed, board))
            .collect()
    }

    /// The changed values for these deviations. A part whose quantities are all at nominal is
    /// left out, so its run is the deck as written.
    pub fn changes(&self, dev: &[f64]) -> Vec<(&str, Change)> {
        (self.parts.iter())
            .filter(|p| p.by.iter().any(|&q| dev[q] != 0.0))
            .map(|p| {
                let c = if p.absolute {
                    Change::Add(p.by.iter().fold(0.0, |s, &q| s + dev[q]))
                } else {
                    Change::Scale(p.by.iter().fold(1.0, |s, &q| s * (1.0 + dev[q])))
                };
                (p.target.as_str(), c)
            })
            .collect()
    }
}

/// The value of a preferred-number series nearest to `v` in ratio. `decade`: one decade as whole
/// numbers from 100 to 999, ascending.
pub fn nearest(decade: &[u32], v: f64) -> f64 {
    let a = v.abs();
    let e = fs_libm::log10(a).floor() as i32 - 2;
    let mut best = (f64::INFINITY, v);
    // the decade below and above too: 9.9 is nearest to 10
    for e in [e - 1, e, e + 1] {
        for m in decade {
            // the double nearest to the decimal text
            let x: f64 = format!("{m}e{e}").parse().unwrap_or(f64::NAN);
            let r = if x > a { x / a } else { a / x };
            if r < best.0 {
                best = (r, x);
            }
        }
    }
    if v < 0.0 { -best.1 } else { best.1 }
}

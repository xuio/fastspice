//! `.hb ... save` and `.hb ... start=<file>`: the settled spectrum of an earlier run as the
//! start of Newton's method (`fs_ir::hbfile`).
//!
//! The circuit, its values, tones and orders may all have changed: unknowns are found by name,
//! lines by their frequency or by their harmonics of matching tones. A circuit can have several
//! settled states, and then the start decides which one is found. So the way without a file is
//! gone as well: on the smallest set of the ladder, and from there on the whole set, where the first
//! solution's factorisation serves again; where that does not lead back to the first solution,
//! over all sets, and a WARNING has the difference.

use fs_ir::fx::FxHashMap;
use fs_ir::hbfile::HbSolution;
use fs_lu::{C64, Scalar};

use super::chain::HbStart;
use super::set::FreqSet;
use super::solve::{Space, TIGHT, lost};
use super::{Hb, Spec};
use crate::engine::Engine;
use crate::plan::Plan;
use crate::sim::{RunStats, SimError};

/// The same tone in the file and on the card.
const EQUAL: f64 = 1e-9;
/// Loads that bring the devices' limiting memory to a given state; junctions need about ten.
const SETTLE: u32 = 40;

fn equal(a: f64, b: f64) -> bool {
    (a - b).abs() <= EQUAL * b.abs()
}

/// The solution `full[line][unknown]` for a file.
pub(super) fn saved(p: &Plan, set: &FreqSet, full: &[Vec<C64>], port: Option<&str>) -> HbSolution {
    let at = set.sorted();
    let zero = vec![0; set.tones.len()];
    HbSolution {
        step: p.circuit.step.values.clone(),
        port: port.map(Into::into),
        tones: set.tones.clone(),
        lines: (at.iter().map(|&l| &set.lines[l]))
            .map(|l| (l.f, l.names.first().unwrap_or(&zero).clone()))
            .collect(),
        rows: (p.unknown_names().iter().enumerate().skip(1))
            .filter(|&(u, _)| u < full[0].len())
            .map(|(u, name)| {
                let v = at.iter().map(|&l| [full[l][u].re, full[l][u].im]);
                (name.to_string(), v.collect())
            })
            .collect(),
    }
}

/// Where the lines of a file go in `set` (`true`: as the conjugate), and whether every tone of
/// `set` is in the file.
fn places(s: &HbSolution, set: &FreqSet) -> (Vec<Option<(usize, bool)>>, bool) {
    // all tones of the file are lines here: the file's waveform is one of this set
    if s.tones.iter().all(|&f| set.find(f).is_some_and(|l| l > 0)) {
        let to = s.lines.iter().map(|l| Some((set.find(l.0)?, false)));
        let known = |t: &f64| s.lines.iter().any(|l| equal(l.0, *t));
        return (to.collect(), set.tones.iter().all(known));
    }
    // tone by tone: the equal ones, then the others in their order
    let mut to: Vec<Option<usize>> = (s.tones.iter())
        .map(|&f| set.tones.iter().position(|&t| equal(f, t)))
        .collect();
    let mut free = (0..set.tones.len())
        .filter(|i| !to.contains(&Some(*i)))
        .collect::<Vec<_>>()
        .into_iter();
    for t in to.iter_mut().filter(|t| t.is_none()) {
        *t = free.next();
    }
    let all = free.next().is_none();
    let place = |k: &[i32]| {
        let mut name = vec![0; set.tones.len()];
        for (&k, t) in k.iter().zip(&to).filter(|(k, _)| **k != 0) {
            name[(*t)?] = k;
        }
        set.named(&name)
    };
    let zero = |k: &[i32]| k.iter().all(|&k| k == 0);
    let to = (s.lines.iter())
        .map(|(_, k)| place(k).filter(|at| at.0 > 0 || zero(k)))
        .collect();
    (to, all)
}

impl<E: Engine> Hb<'_, E> {
    /// How many of the nonlinear unknowns and of the present lines a file's solution has.
    fn overlap(&self, s: &HbSolution, to: &[Option<(usize, bool)>]) -> (usize, usize) {
        let rows: std::collections::BTreeSet<&str> = s.rows.iter().map(|r| r.0.as_str()).collect();
        let names = self.p.unknown_names();
        let lines: std::collections::BTreeSet<usize> = to.iter().flatten().map(|t| t.0).collect();
        (
            (self.nl.iter().filter(|&&u| rows.contains(&*names[u]))).count(),
            lines.len(),
        )
    }

    /// The nonlinear unknowns of a file's solution on the present set; one the file does not
    /// have is at its operating point.
    fn take(&self, s: &HbSolution, to: &[Option<(usize, bool)>]) -> Spec {
        let rows: FxHashMap<&str, &Vec<[f64; 2]>> =
            s.rows.iter().map(|(n, v)| (n.as_str(), v)).collect();
        let names = self.p.unknown_names();
        (self.nl.iter())
            .map(|&u| {
                let mut out = vec![C64::ZERO; self.sp.lines()];
                let Some(row) = rows.get(&*names[u]) else {
                    out[0].re = self.x_op[u];
                    return out;
                };
                for (&[re, im], at) in row.iter().zip(to) {
                    let Some((l, back)) = *at else { continue };
                    let o = &mut out[l];
                    let im = if l == 0 { 0.0 } else { im };
                    *o = C64::new(o.re + re, o.im + if back { -im } else { im });
                }
                out
            })
            .collect()
    }

    /// The devices' limiting memory at `v`: without it they would hold the first step back as
    /// on the way up from nothing.
    fn settle(&mut self, v: &Spec) {
        self.sp.states = vec![vec![0.0; self.p.n_states]; self.sp.set.samples()];
        for _ in 0..SETTLE {
            if !self.load(v, false, false).is_ok_and(|o| o.limited > 0) {
                break;
            }
        }
    }

    /// [`Hb::find`] from the solution `s` of the file `name`.
    pub(super) fn find_from(
        &mut self,
        s: &HbSolution,
        name: &str,
        stats: &mut RunStats,
    ) -> Result<Spec, SimError> {
        let (to, all) = places(s, &self.sp.set);
        let (names, lines) = self.overlap(s, &to);
        let both = (self.nl.len(), self.sp.lines());
        if names == 0 || lines == 0 {
            stats.notes.push(format!(
                "WARNING: .hb: start={name} is not used: it has {} of this circuit; is it the file of \
                 another one?",
                if names == 0 {
                    "no node or current"
                } else {
                    "no frequency"
                }
            ));
            return self.find(None, stats);
        }
        if (names, lines) != both {
            stats.notes.push(format!(
                "NOTICE: .hb: start={name} has {names} of the {} voltages and currents that .hb solves \
                 for and {lines} of the {} frequencies; the others start from the operating point",
                both.0, both.1
            ));
        }
        let start = self.take(s, &to);
        self.settle(&start);
        let near = HbStart::on(self, start.clone());
        let mut found = None;
        // a tone that is new comes on small sets first, else nothing is nearer than the file
        for whole in [all, !all] {
            if found.is_some() {
                break;
            }
            if whole {
                self.sp.states.clone_from(near.states());
                (self.elim, self.keep) = (None, None);
                let mut v = start.clone();
                let r = lost(self.newton(&mut v, 1.0, (TIGHT, super::solve::MAX_DENSE), stats))?;
                found = r.ok().map(|()| v);
            } else {
                let sets = self.ladder();
                found = self.go_on(near.clone(), &sets, stats)?;
            }
        }
        let Some(v) = found else {
            stats.notes.push(format!(
                "NOTICE: .hb: no solution from start={name}; found from the operating point"
            ));
            return self.find(None, stats);
        };
        // the result with all that goes with it, while the other way is gone
        let mine = std::mem::replace(&mut self.sp, Space::new(FreqSet::one(None)));
        let kept = (
            self.elim.take(),
            self.keep.take(),
            self.rough.take(),
            self.check_lu.take(),
        );
        let r = self.other(&mine, &v, kept.1.clone(), stats);
        self.sp = mine;
        (self.elim, self.keep, self.rough, self.check_lu) = kept;
        stats.notes.extend(match r? {
            Way::Same => None,
            Way::Nowhere => Some(format!(
                "NOTICE: .hb: only start={name} leads to this solution; from the operating point \
                 none is found, so whether it is the only one is not known"
            )),
            Way::Other(text) => Some(format!(
                "WARNING: .hb: the circuit has more than one settled state, and start={name} decides \
                 which one is found: {text} without start="
            )),
        });
        Ok(v)
    }

    /// Where the run without a file ends, against the result `found` on the set of `mine`.
    /// `keep`: its factorisation.
    fn other(
        &mut self,
        mine: &Space,
        found: &Spec,
        mut keep: Option<super::solve::Coarse>,
        stats: &mut RunStats,
    ) -> Result<Way, SimError> {
        self.sp = Space::new(mine.set.clone());
        self.sp.states.clone_from(&mine.states);
        let sets = self.ladder();
        if let Some(small) = sets.last() {
            let mut near = self.carry(mine.part(small.clone()), found, None);
            let goal = (TIGHT, super::solve::MAX_DENSE);
            let ours = lost(self.newton(&mut near, 1.0, goal, stats))?;
            let cold = self.on_set(mine.part(small.clone()), None, TIGHT, stats);
            if ours.is_ok()
                && let Ok(cold) = cold
                && self.apart(&near, &cold).is_none()
            {
                // a state that only the whole set has is not on the small one
                let mut v = self.carry(mine.part(mine.set.clone()), &cold, None);
                self.keep = keep.take();
                if lost(self.newton(&mut v, 1.0, goal, stats))?.is_ok()
                    && self.apart(found, &v).is_none()
                {
                    return Ok(Way::Same);
                }
            }
        }
        self.sp = mine.part(mine.set.clone());
        (self.elim, self.keep) = (None, None);
        match self.find(None, stats) {
            Ok(cold) => Ok(self.apart(found, &cold).map_or(Way::Same, Way::Other)),
            Err(SimError::OpFailed { .. }) => Ok(Way::Nowhere),
            Err(e) => Err(e),
        }
    }

    /// The unknown and the line on which two solutions of the present set differ most, if that
    /// is more than the tolerance.
    fn apart(&self, a: &Spec, b: &Spec) -> Option<String> {
        let mut worst = (1.0, None);
        for (n, (a, b)) in a.iter().zip(b).enumerate() {
            let size = |v: &Vec<C64>| v.iter().map(|z| z.re.abs() + z.im.abs()).sum::<f64>();
            let tol = self.tol(n, fs_spec::fmax(size(a), size(b)));
            for (l, (a, b)) in a.iter().zip(b).enumerate() {
                let d = a.sub(*b);
                let d = fs_libm::hypot(d.re, d.im) / tol;
                if d > worst.0 {
                    worst = (d, Some((n, l, *a, *b)));
                }
            }
        }
        let (n, l, a, b) = worst.1?;
        let amp = |z: C64| {
            if l == 0 {
                z.re
            } else {
                fs_libm::hypot(z.re, z.im)
            }
        };
        Some(format!(
            "{} at {:e} Hz is {:.4e}, and {:.4e}",
            self.p.unknown_names()[self.nl[n]],
            self.sp.set.lines[l].f,
            amp(a),
            amp(b)
        ))
    }
}

/// Where the run without a file ends.
enum Way {
    Same,
    Other(String),
    Nowhere,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(tones: &[f64], lines: &[(f64, &[i32])]) -> HbSolution {
        HbSolution {
            tones: tones.to_vec(),
            lines: lines.iter().map(|(f, k)| (*f, k.to_vec())).collect(),
            ..HbSolution::default()
        }
    }

    #[test]
    fn lines_of_a_file_in_another_set() {
        let set = |tones: &[f64], order: &[u32]| {
            FreqSet::new(tones, order, 3, &vec![4; tones.len()]).unwrap()
        };
        let at = |s: &FreqSet, to: &[Option<(usize, bool)>]| -> Vec<Option<(f64, bool)>> {
            to.iter()
                .map(|t| t.map(|(l, c)| (s.lines[l].f, c)))
                .collect()
        };
        let one = file(
            &[1e6],
            &[(0.0, &[0]), (1e6, &[1]), (2e6, &[2]), (9e6, &[9])],
        );
        // half the tone: the same frequencies are other harmonics; 9 MHz is not in the set
        let s = set(&[0.5e6], &[4]);
        let (to, all) = places(&one, &s);
        let want = [
            Some((0.0, false)),
            Some((1e6, false)),
            Some((2e6, false)),
            None,
        ];
        assert_eq!(at(&s, &to), want);
        assert!(!all); // nothing is known at 0.5 MHz
        // another frequency of the tone
        let s = set(&[1.1e6], &[3]);
        let (to, all) = places(&one, &s);
        assert_eq!(
            at(&s, &to)[..3],
            [
                Some((0.0, false)),
                Some((1.1e6, false)),
                Some((2.2e6, false))
            ]
        );
        assert!(all && to[3].is_none());
        // a second tone, before the one that is known
        let s = set(&[1.3e6, 1e6], &[3, 3]);
        let (to, all) = places(&one, &s);
        assert_eq!(at(&s, &to)[..3], want[..3]);
        assert!(!all);
        // two tones, one of them moved so that the difference changes its sign
        let two = file(
            &[1e6, 1.3e6],
            &[(0.0, &[0, 0]), (0.3e6, &[-1, 1]), (1.3e6, &[0, 1])],
        );
        let s = set(&[1e6, 0.9e6], &[3, 3]);
        let (to, all) = places(&two, &s);
        let got = at(&s, &to);
        assert!(all && got[2] == Some((0.9e6, false)), "{got:?}");
        assert!(got[1].is_some_and(|g| equal(g.0, 0.1e6) && g.1), "{got:?}");
        // a tone less
        let s = set(&[1e6], &[3]);
        let (to, all) = places(&two, &s);
        assert_eq!(at(&s, &to), [Some((0.0, false)), None, None]);
        assert!(all);
    }
}

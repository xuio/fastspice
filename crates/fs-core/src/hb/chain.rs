//! Sweeps of `.hb` (`.step`): a point starts from the solution of the point before it, and a
//! point without a solution is a row set of NaN with the reason, not the end of the sweep.
//!
//! The start changes the last bits of a result (Newton stops inside its tolerance), so who
//! starts from whom must not depend on the machine or `--jobs`: the caller cuts the sweep into
//! chains of a fixed length (`fs-cli` job.rs, `HB_CHAIN`). Where one chain ends and the next begins
//! it asks [`HbStart::same`] whether going on would have led to the same solution.
//!
//! `.nodeset` selects one of several solutions, so a point whose `.nodeset` differs from that of
//! the point before does not start from there.

use fs_ir::output::{RowFlags, RowSink};
use fs_lu::Scalar;

use super::set::FreqSet;
use super::solve::{Coarse, Space};
use super::{Hb, Solved, Spec, ports, solve_from, write};
use crate::engine::Engine;
use crate::plan::Plan;
use crate::sim::{Diag, Driver, RunStats, SimError};

fn size(z: &fs_lu::C64) -> f64 {
    z.re.abs() + z.im.abs()
}

/// A solution as the start of another run of the same circuit with other values.
#[derive(Clone, Debug)]
pub struct HbStart {
    /// The unknowns of `v`.
    nl: Vec<usize>,
    set: FreqSet,
    pub(super) v: Spec,
    /// Every unknown `[line][unknown]` (0 = ground), and the tolerance of each (`reltol`, `vntol`,
    /// `abstol`).
    full: Vec<Vec<fs_lu::C64>>,
    tol: Vec<f64>,
    nodeset: Vec<(fs_ir::UnknownId, f64)>,
    states: Vec<Vec<f64>>,
    /// Dense factorisations of its last steps and of the check, the preconditioners of the next
    /// point.
    pub(super) lu: Option<Coarse>,
    pub(super) check_lu: Option<Coarse>,
    /// The solutions with the further ports driven (`ports.rs`).
    more: Vec<HbStart>,
}

impl HbStart {
    pub(super) fn of<E: Engine>(mut s: Solved<'_, E>) -> HbStart {
        let n = s.point.full.first().map_or(0, Vec::len);
        let tol = (0..n)
            .map(|u| {
                s.hb.tol_of(u, s.point.full.iter().map(|x| size(&x[u])).sum())
            })
            .collect();
        HbStart {
            tol,
            full: std::mem::take(&mut s.point.full),
            nodeset: s.hb.p.circuit.nodeset.clone(),
            nl: std::mem::take(&mut s.hb.nl),
            set: s.hb.sp.set.clone(),
            states: std::mem::take(&mut s.hb.sp.states),
            lu: s.hb.keep.take(),
            check_lu: s.hb.check_lu.take(),
            v: s.point.v,
            more: Vec::new(),
        }
    }

    /// The solution `v` on the present set of `hb`, with its sample states, as a start of this circuit.
    pub(super) fn on<E: Engine>(hb: &Hb<'_, E>, v: Spec) -> HbStart {
        HbStart {
            nl: hb.nl.clone(),
            set: hb.sp.set.clone(),
            // (never asked whether it is the same as another)
            tol: Vec::new(),
            full: Vec::new(),
            nodeset: hb.p.circuit.nodeset.clone(),
            states: hb.sp.states.clone(),
            lu: None,
            check_lu: None,
            v,
            more: Vec::new(),
        }
    }

    pub(super) fn states(&self) -> &Vec<Vec<f64>> {
        &self.states
    }

    /// Several solutions as one start, and back.
    pub(super) fn join(all: Vec<HbStart>) -> Option<HbStart> {
        let mut all = all.into_iter();
        let mut first = all.next()?;
        first.more = all.collect();
        Some(first)
    }
    pub(super) fn split(mut self) -> Vec<HbStart> {
        let more = std::mem::take(&mut self.more);
        std::iter::once(self).chain(more).collect()
    }

    /// Are two solutions of one point the same one, every unknown within the tolerance of the
    /// solver? (Each is much nearer to its own solution than that.) Not only those that a nonlinear
    /// device reads: half a millivolt there can be a volt behind an amplifier.
    pub fn same(&self, other: &HbStart) -> bool {
        self.nl == other.nl
            && self.set == other.set
            && self.tol.len() == other.tol.len()
            && (self.tol.iter().zip(&other.tol).enumerate()).all(|(u, (&s, &t))| {
                let away: f64 = (self.full.iter().zip(&other.full))
                    .map(|(a, b)| size(&a[u].sub(b[u])))
                    .sum();
                away <= fs_spec::fmax(s, t)
            })
            && self.more.len() == other.more.len()
            && (self.more.iter().zip(&other.more)).all(|(a, b)| a.same(b))
    }

    pub(super) fn fits<E: Engine>(&self, hb: &Hb<'_, E>) -> bool {
        self.nl == hb.nl
            && self.nodeset == hb.p.circuit.nodeset
            // (the same axes: an index is the same product of the tones)
            && self.set.map == hb.sp.set.map
            && self.states.first().map(Vec::len) == Some(hb.p.n_states)
    }

    /// The set and the sample states, to go on from ([`Hb::carry`]).
    pub(super) fn space(&self) -> Space {
        let mut sp = Space::new(self.set.clone());
        sp.states.clone_from(&self.states);
        sp
    }
}

/// One point of a sweep.
pub(crate) struct PointDriver<'a, 's> {
    pub p: &'a Plan,
    pub sink: &'s mut dyn RowSink,
    pub start: Option<HbStart>,
    /// The solution, for the next point.
    pub end: Option<HbStart>,
}

impl Driver for PointDriver<'_, '_> {
    fn run<E: Engine>(&mut self, e: &mut E, st: &mut RunStats, d: Diag) -> Result<(), SimError> {
        let start = self.start.take();
        let r = match self.p.circuit.hb_net() {
            Some(net) => ports::run(self.p, net, e, start, self.sink, st, d),
            None => solve_from(self.p, e, start, st, d).map(|mut s| {
                write(&mut s.hb, &s.drives, &s.grid, &s.point.full, self.sink, st);
                Some(HbStart::of(s))
            }),
        };
        match r {
            Ok(end) => {
                self.end = end;
                Ok(())
            }
            Err(SimError::OpFailed { reason } | SimError::OpDeclined { reason, .. }) => {
                failed(self.p, self.sink, st);
                st.hb_failed = Some(reason);
                Ok(())
            }
            Err(e) => Err(e),
        }
    }
}

/// The rows of a point without a solution: its frequencies, every value NaN.
fn failed(p: &Plan, sink: &mut dyn RowSink, stats: &mut RunStats) {
    if let Some(net) = p.circuit.hb_net() {
        return ports::failed(p, net, sink, stats);
    }
    let Some(spec) = &p.ss.hb else { return };
    stats.hb_lines = Some(spec.set.rows_line());
    sink.begin("hb", &p.columns);
    sink.meta(&p.meta);
    let row = vec![fs_spec::NAN; 2 * p.columns.len()];
    for l in spec.set.sorted() {
        sink.row_flags(spec.set.lines[l].f, &row, RowFlags::default());
        stats.rows += 1;
    }
    sink.end();
}

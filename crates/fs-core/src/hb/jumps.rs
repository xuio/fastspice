//! Small signals and elements that switch between two samples (a hard switch, a comparison).
//!
//! A small signal at the control of such an element moves the instant at which it switches: a
//! pulse of current with the area `[i] dt`. The derivative of the device law is 0 or a finite
//! number at every sample and knows nothing of that, and a Dirac pulse in `g(t)` would not do:
//! the voltage at the element jumps at the same instant, so `g(t) dv(t)` has no value there. The
//! instant is a term of its own in the small-signal equations (`small.rs`), its height the jump of
//! the current, its slope that of the finished waveform; see `moved.rs` for what jumps with it.
//! This module finds the jumps of the devices and by what they are decided.
//!
//! The laws that are expressions are read (`events.rs`): every comparison and step in them is
//! known. For the devices (switches, ideal diodes, A-devices) the samples show an edge ([`OPEN`]):
//! is a good part of the change of a current or charge between two samples missing in the slopes there?
//! The law is then followed between the samples; a bend (a clamp that begins to conduct) is no
//! edge: the slopes of its two halves explain the change. It is looked at as well halfway between
//! two samples and wherever a control turns: a device that switches there and back is declined.
//! Transistors and diodes are looked at too, for a WARNING only.

use super::events::{Between, Doubt, Lump, Refused, Term, is_expression, turn};
use super::floquet::Samples;
use super::fourier::mul;
use super::reads::{declared, smooth};
use super::solve::TIGHT;
use super::{AG_Q, FLOAT, Hb, Spec, refuse, step_cx};
use crate::engine::{Engine, IterOut};
use crate::plan::Target;
use crate::sim::SimError;
use fs_dev::api::{Class, IterCx};
use fs_ir::InstKind;
use fs_lu::{C64, Scalar};

/// A row, whether of charges, and what its slopes per unknown N change by.
type SlopeRow = (usize, bool, Vec<(usize, f64)>);

/// Part of the change close by that the slopes at two samples must leave out for an edge that the
/// samples do not show. For `tanh(x / w)` 1/2 is reached at a distance of the samples of 2.5 `w`: the
/// edge (10 to 90 %) is then 0.9 of it wide, and twice the samples, on which the results of a
/// small signal are checked, show that edge. Below that they need not.
const OPEN: f64 = 0.5;
/// Part of the swing of an element's current that counts as a change: less than `.hb` itself says.
const SMALL: f64 = 1e-4;
/// Part of it that rounding can be; a law that is rougher is not followed.
const ROUNDED: f64 = 1e-4;
/// Part of an element's swing below which a step of its current is none (an ideal diode turns on at
/// the current 0, on 1 / 2^36 of a sample).
const FLIP: f64 = 1e-9;
/// Width in samples at which an edge is a jump.
const NARROW: f64 = 1.0 / (1u64 << 36) as f64;
/// Loads at most: per sample of the grid, and besides per edge and unknown that is read there (52
/// halvings, twice where the first push is too large).
const MAX_LOADS: usize = 200;
const EDGE_LOADS: usize = 120;
/// Loads at one place until no device limits.
const SETTLE: usize = 100;
/// A loop through an instant: its gain in samples per sample; a loop through slopes that the
/// samples do not have: its gain.
const LOOP: f64 = 1e-6;
const LOOP_SLOPE: f64 = 1e-2;
/// Part of the largest voltage (or current) of an answer that the solver leaves of a 0 (its
/// residual is 1e-11 of the right-hand side).
const REST: f64 = 1e-9;
/// Part of an answer that comes from an event which is known roughly only: not said, and refused.
const DOUBTED: f64 = 1e-4;
const DENIED: f64 = 1e-2;
/// ... of a value that is itself this part of the largest one: always said, not refused.
const MINOR: f64 = 1e-4;
/// One jump along the large signal.
#[derive(Clone, Debug)]
pub(super) struct Jump {
    pub inst: u32,
    /// Its place in turns, per tone.
    theta: Vec<f64>,
    axis: usize,
    /// The change of a current, or of a charge (`true`), per row R, along the axis.
    pub rows: Vec<(usize, f64, bool)>,
    /// The change of its slopes: `(row R, a charge, per unknown N)`.
    slopes: Vec<SlopeRow>,
    /// Its place between the two samples (0 to 1), and half its width.
    at: f64,
    wide: f64,
    /// Move of the instant in samples per unit of the unknowns N that decide it.
    pub by: Vec<(usize, f64)>,
    /// One sample as a part of the period, times its weight among the axes (`events.rs`).
    share: f64,
}

/// A transistor or diode whose edges lie between two samples.
#[derive(Clone, Debug)]
pub(super) struct Steep {
    pub inst: u32,
    /// In N, and in R.
    pub reads: Vec<usize>,
    pub rows: Vec<usize>,
    /// A small signal gets there.
    pub seen: bool,
}

/// (row R, its matrix cells and their positions in N, its right-hand sides)
pub(super) type LawRow = (usize, Vec<(usize, usize)>, Vec<usize>);

/// The cells of one element that is not smooth, per row R.
pub(super) struct Law {
    pub inst: u32,
    pub rows: Vec<LawRow>,
    reads: Vec<usize>,
    /// What can switch it, each as a sum of N: of a switch its control, of others every voltage
    /// that they read and the one across them.
    controls: Vec<Vec<(usize, f64)>>,
}

/// The laws at one place: currents per row, then charges; conductances per matrix cell, then
/// capacitances.
#[derive(Clone, Default)]
pub(super) struct Here {
    at: f64,
    /// The unknowns N there.
    x: Vec<f64>,
    pub i: Vec<f64>,
    pub g: Vec<f64>,
}

/// The way from one sample to the next along an axis, on the waveforms themselves.
struct Way<'a> {
    sample: usize,
    v: &'a Spec,
    /// Its start in turns.
    theta: &'a [f64],
    axis: usize,
    /// Its length in turns.
    h: f64,
    /// Added to one unknown.
    push: Option<(usize, f64)>,
    /// Loads that are left.
    left: &'a std::cell::Cell<usize>,
}

/// Where the values of one law stand in a [`Here`] of all.
struct Part {
    row: std::ops::Range<usize>,
    cell: std::ops::Range<usize>,
    all: (usize, usize),
}

impl Part {
    fn of(laws: &[Law], k: usize) -> Part {
        let n = |l: &[Law]| -> (usize, usize) {
            let rows = || l.iter().flat_map(|l| &l.rows);
            (rows().count(), rows().map(|r| r.1.len()).sum())
        };
        let (a, b) = (n(&laws[..k]), n(&laws[..=k]));
        Part {
            row: a.0..b.0,
            cell: a.1..b.1,
            all: n(laws),
        }
    }

    fn rows(&self, v: &[f64]) -> Vec<f64> {
        [&v[self.row.clone()], &v[self.all.0..][self.row.clone()]].concat()
    }

    fn cells(&self, v: &[f64]) -> Vec<f64> {
        [&v[self.cell.clone()], &v[self.all.1..][self.cell.clone()]].concat()
    }

    fn take(&self, h: &Here) -> Here {
        Here {
            at: h.at,
            x: h.x.clone(),
            i: self.rows(&h.i),
            g: self.cells(&h.g),
        }
    }
}

/// Which elements.
#[derive(Clone, Copy, PartialEq)]
enum Of {
    /// Transistors and diodes.
    Smooth,
    /// Laws that are an expression (`events.rs`).
    Expressions,
    Others,
}

impl<E: Engine> Hb<'_, E> {
    fn laws(&self, of: Of) -> Vec<Law> {
        let p = self.p;
        let c = &*p.circuit;
        let mut pos = vec![usize::MAX; p.n_unk];
        let mut row = vec![usize::MAX; p.n_unk];
        self.nl.iter().enumerate().for_each(|(k, &u)| pos[u] = k);
        self.rows.iter().enumerate().for_each(|(k, &u)| row[u] = k);
        let kind: Vec<Of> = (c.instances.iter().enumerate())
            .map(|(k, i)| {
                if smooth(i.kind) {
                    Of::Smooth
                } else if is_expression(c, k as u32) {
                    Of::Expressions
                } else {
                    Of::Others
                }
            })
            .collect();
        let mut out: std::collections::BTreeMap<u32, Law> = std::collections::BTreeMap::new();
        for (at, k) in p.contribs.iter().enumerate() {
            if k.class != Class::Iter
                || k.cell as usize >= p.n_dev_cells[2]
                || self.net[at]
                || kind[k.inst as usize] != of
            {
                continue;
            }
            let l = out.entry(k.inst).or_insert_with(|| Law {
                inst: k.inst,
                rows: Vec::new(),
                reads: (declared(c, k.inst).iter())
                    .map(|&u| pos[u as usize])
                    .filter(|&n| n != usize::MAX)
                    .collect(),
                controls: Vec::new(),
            });
            let r = match k.target {
                Target::Mat(r, _) | Target::Rhs(r) => row[r as usize],
            };
            let at = (l.rows.iter().position(|x| x.0 == r)).unwrap_or_else(|| {
                l.rows.push((r, Vec::new(), Vec::new()));
                l.rows.len() - 1
            });
            match k.target {
                Target::Mat(_, n) => {
                    l.rows[at].1.push((k.cell as usize, pos[n as usize]));
                    l.reads.push(pos[n as usize]);
                }
                Target::Rhs(_) => l.rows[at].2.push(k.cell as usize),
            }
        }
        out.into_values()
            .map(|mut l| {
                l.reads.sort_unstable();
                l.reads.dedup();
                let i = &c.instances[l.inst as usize];
                let two = |a: usize, b: usize| -> Vec<(usize, f64)> {
                    ([(a, 1.0), (b, -1.0)].iter())
                        .filter_map(|&(t, s)| Some((*i.terminals.get(t)?, s)))
                        .map(|(u, s)| (pos[u as usize], s))
                        .filter(|u| u.0 != usize::MAX)
                        .collect()
                };
                l.controls = match i.kind {
                    InstKind::LtSwitch | InstKind::PSwitch => vec![two(2, 3)],
                    InstKind::LtCSwitch | InstKind::PCSwitch => {
                        let own: Vec<usize> = (l.reads.iter().copied())
                            .filter(|&n| branch(p, self.nl[n]))
                            .collect();
                        own.into_iter().map(|n| vec![(n, 1.0)]).collect()
                    }
                    _ => {
                        let mut all: Vec<_> = l.reads.iter().map(|&n| vec![(n, 1.0)]).collect();
                        all.push(two(0, 1));
                        all
                    }
                };
                l
            })
            .collect()
    }

    /// Every device with a law of its own.
    pub(super) fn all_laws(&self) -> Vec<Law> {
        let mut all = self.laws(Of::Smooth);
        all.extend(self.laws(Of::Expressions));
        all.extend(self.laws(Of::Others));
        all
    }

    /// The unknowns N at a place of the way.
    fn along(&self, way: &Way, at: f64) -> Vec<f64> {
        let mut theta = way.theta.to_vec();
        theta[way.axis] += at * way.h;
        let e: Vec<C64> = (self.sp.set.lines.iter())
            .map(|l| turn(&l.k, &theta))
            .collect();
        (way.v.iter())
            .map(|v| {
                v.iter()
                    .zip(&e)
                    .map(|(v, e)| v.re * e.re - v.im * e.im)
                    .sum()
            })
            .collect()
    }

    fn there(&mut self, laws: &[Law], way: &Way, at: f64) -> Result<Here, u32> {
        let mut x = self.along(way, at);
        if let Some((k, d)) = way.push {
            x[k] += d;
        }
        self.here(laws, (way.sample, way.left), at, x)
    }

    /// Loads at one place until no device limits its voltage; `Err`: the element that has no value there.
    pub(super) fn here(
        &mut self,
        laws: &[Law],
        (sample, left): (usize, &std::cell::Cell<usize>),
        at: f64,
        n: Vec<f64>,
    ) -> Result<Here, u32> {
        if let Some(stop) = self.e.interrupt() {
            stop();
        }
        let lost = laws.first().map_or(0, |l| l.inst);
        let Some(less) = left.get().checked_sub(1) else {
            self.tired = true;
            return Err(lost);
        };
        left.set(less);
        let mut x = self.nowhere();
        for (&u, &v) in self.nl.iter().zip(&n) {
            x[u] = v;
        }
        self.e.set_x(&x);
        let mut o = Here {
            at,
            ..Here::default()
        };
        // (the parts of a current can be much larger than itself: a closed switch)
        let mut parts = Vec::new();
        for ag0 in [0.0, AG_Q] {
            self.load_here(sample, ag0).map_err(|k| k.unwrap_or(lost))?;
            let cells = &self.e.hb_cells()[2];
            let inv = if ag0 == 0.0 { 1.0 } else { 1.0 / AG_Q };
            let (n0, c0) = (o.i.len(), o.g.len());
            for (_, mat, rhs) in laws.iter().flat_map(|l| &l.rows) {
                let a = mat.iter().fold(0.0, |s, &(c, k)| s + cells[c] * n[k]);
                o.i.push(rhs.iter().fold(a, |s, &c| s - cells[c]) * inv);
                if ag0 == 0.0 {
                    let a = mat
                        .iter()
                        .fold(0.0, |s, &(c, k)| s + (cells[c] * n[k]).abs());
                    parts.push(rhs.iter().fold(a, |s, &c| s + cells[c].abs()));
                }
                o.g.extend(mat.iter().map(|&(c, _)| cells[c] * inv));
            }
            if ag0 != 0.0 {
                // take the current's share out of the charge load, and what rounding leaves of it
                let clean = |v: &mut [f64], n: usize, parts: &[f64]| {
                    let (own, q) = v.split_at_mut(n);
                    for ((q, i), part) in q.iter_mut().zip(own).zip(parts) {
                        *q -= *i / AG_Q;
                        if q.abs() <= 1e-12 * part.abs() / AG_Q {
                            *q = 0.0;
                        }
                    }
                };
                clean(&mut o.i, n0, &parts);
                let own = o.g[..c0].to_vec();
                clean(&mut o.g, c0, &own);
            }
        }
        if let Some(r) = o.i.iter().position(|v| !v.is_finite()) {
            let owner = laws.iter().flat_map(|l| l.rows.iter().map(|_| l.inst));
            let rows = o.i.len() / 2;
            return Err(owner.clone().nth(r % rows).unwrap_or(lost));
        }
        o.x = n;
        Ok(o)
    }

    /// The devices at the unknowns that are set, from the states of `sample`, until none limits its
    /// voltage; `Err`: not found, for the element.
    pub(super) fn load_here(&mut self, sample: usize, ag0: f64) -> Result<(), Option<u32>> {
        self.e.hb_put_state(&self.sp.states[sample]);
        let sc = step_cx(self.p, ag0, 0.0);
        let ic = IterCx {
            step: &sc,
            mode: FLOAT,
            iter: 2,
            lin_check: false,
        };
        for _ in 0..=SETTLE {
            match self.e.hb_sample(&self.grid_groups, &ic, false) {
                Ok(0) => return Ok(()),
                Ok(_) => {}
                Err(IterOut::Eval(inst)) => return Err(Some(inst)),
                Err(_) => return Err(None),
            }
        }
        Err(None)
    }

    /// Looks at the devices along the solution `v` ([`Hb::jumps`], [`Hb::steep`]); `small`: a small
    /// signal is computed on it.
    pub(super) fn look_at_edges(&mut self, v: &Spec, small: bool) {
        self.tired = false;
        match self.follow(v) {
            Ok((jumps, between)) => (self.jumps, self.between) = (Ok(jumps), between),
            Err(k) => (self.jumps, self.between) = (Err(k), Between::default()),
        }
        if small {
            let tired = self.tired;
            // an edge that could not be followed is one
            let mut steep: Vec<u32> = match self.edges_of(v, Of::Smooth) {
                Ok(j) => j.into_iter().map(|j| j.inst).collect(),
                Err(k) => vec![k],
            };
            steep.sort_unstable();
            steep.dedup();
            self.steep = (self.laws(Of::Smooth).into_iter())
                .filter(|l| steep.contains(&l.inst))
                .map(|l| Steep {
                    inst: l.inst,
                    reads: l.reads,
                    rows: l.rows.iter().map(|r| r.0).collect(),
                    seen: false,
                })
                .collect();
            self.tired = tired;
        }
    }

    /// The jumps of the devices, and all that the samples do not contain.
    fn follow(&mut self, v: &Spec) -> Result<(Vec<Jump>, Between), u32> {
        let laws = self.laws(Of::Expressions);
        let wave: Vec<Vec<f64>> = v.iter().map(|s| self.sp.time_of(s, false)).collect();
        let mut own = |hb: &mut Self, inst: u32, sample: usize| {
            let Some(l) = laws.iter().find(|l| l.inst == inst) else {
                return Ok(Vec::new());
            };
            let x = wave.iter().map(|w| w[sample]).collect();
            let left = std::cell::Cell::new(1);
            let h = hb.here(std::slice::from_ref(l), (sample, &left), 0.0, x)?;
            let nr = l.rows.len();
            Ok((l.rows.iter().enumerate())
                .map(|(k, r)| (r.0, h.i[k], h.i[nr + k]))
                .collect())
        };
        let mut all = self.between(v, &mut own)?;
        let jumps = self.edges_of(v, Of::Others)?;
        for j in &jumps {
            j.between(&self.sp.set.grid, &mut all);
        }
        Ok((jumps, all))
    }

    /// The edges that the samples do not show. `Err`: the element that cannot be followed.
    /// (Of transistors and diodes without what moves the instant.)
    fn edges_of(&mut self, v: &Spec, of: Of) -> Result<Vec<Jump>, u32> {
        let laws = self.laws(of);
        if laws.is_empty() {
            return Ok(Vec::new());
        }
        let ns = self.sp.set.samples();
        let grid = self.sp.set.grid.clone();
        let left = std::cell::Cell::new(MAX_LOADS * ns);
        let wave: Vec<Vec<f64>> = v.iter().map(|s| self.sp.time_of(s, false)).collect();
        let x: Vec<Vec<f64>> = (0..ns)
            .map(|j| wave.iter().map(|w| w[j]).collect())
            .collect();
        let mut bits = 0x9e37_79b9_7f4a_7c15u64;
        let mut all = Vec::with_capacity(ns);
        let mut near = Vec::with_capacity(ns);
        for (j, x) in x.iter().enumerate() {
            all.push(self.here(&laws, (j, &left), 0.0, x.clone())?);
            let moved: Vec<f64> = (x.iter())
                .map(|x| {
                    bits = bits.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(1);
                    x * (1.0 + ((bits >> 62) as f64 - 1.5) * f64::EPSILON)
                })
                .collect();
            near.push(self.here(&laws, (j, &left), 0.0, moved)?);
        }
        // A current that is a small difference of large terms (not known here) has rough last digits:
        // what it changes by when the last bits of the unknowns do. A sample beside a jump may
        // cross it, which is no rounding.
        // Nor is it known better than the unknowns are (a current that is 0).
        let tol: Vec<f64> = (0..x[0].len()).map(|n| TIGHT * self.tol(n, 0.0)).collect();
        let mut c = 0..;
        let cells: Vec<Vec<(usize, usize)>> = (0..2)
            .flat_map(|_| laws.iter().flat_map(|l| &l.rows))
            .map(|r| {
                (r.1.iter().zip(c.by_ref()))
                    .map(|(m, c)| (c, m.1))
                    .collect()
            })
            .collect();
        let least: Vec<f64> = (0..all[0].i.len())
            .map(|r| {
                let (lo, hi) = (all.iter()).fold((f64::INFINITY, f64::NEG_INFINITY), |m, h| {
                    (fs_spec::fmin(m.0, h.i[r]), fs_spec::fmax(m.1, h.i[r]))
                });
                let top = fs_spec::fmax(lo.abs(), hi.abs());
                let rough = (all.iter().zip(&near))
                    .map(|(a, b)| (a.i[r] - b.i[r]).abs())
                    .filter(|d| *d <= ROUNDED * top)
                    .fold(0.0, fs_spec::fmax);
                let blur = (cells[r].iter())
                    .map(|&(c, k)| {
                        all.iter().fold(0.0, |m, h| fs_spec::fmax(m, h.g[c].abs())) * tol[k]
                    })
                    .sum();
                fs_spec::fmax(fs_spec::fmax(SMALL * (hi - lo), 8.0 * rough), blur)
            })
            .collect();
        let most: Vec<f64> = (0..all[0].g.len())
            .map(|c| (all.iter()).fold(0.0, |m, h| fs_spec::fmax(m, h.g[c].abs())))
            .collect();
        let mut out: Vec<Jump> = Vec::new();
        let mut stride = ns;
        for (axis, &n) in grid.iter().enumerate() {
            stride /= n;
            let h = 1.0 / n as f64;
            // the waveforms half a sample further on
            let half: Vec<Vec<f64>> = (v.iter())
                .map(|v| {
                    let v: Vec<C64> = (v.iter().zip(&self.sp.set.lines))
                        .map(|(v, l)| {
                            let mut on = vec![0.0; grid.len()];
                            on[axis] = 0.5 * h;
                            mul(*v, turn(&l.k, &on))
                        })
                        .collect();
                    self.sp.time_of(&v, false)
                })
                .collect();
            // how fast the controls move, at the samples and halfway
            let speeds: Vec<Vec<[Vec<f64>; 2]>> = (laws.iter())
                .map(|l| {
                    let all = l.controls.iter().filter(|_| of != Of::Smooth);
                    all.map(|c| self.speeds(v, c, axis)).collect()
                })
                .collect();
            // the sample `d` places further along this axis
            let on = |j: usize, d: usize| {
                let place = j / stride % n;
                j - place * stride + (place + d) % n * stride
            };
            for j in 0..ns {
                let to = on(j, 1);
                let mut theta: Vec<f64> = Vec::with_capacity(grid.len());
                let mut s = ns;
                for &n in &grid {
                    s /= n;
                    theta.push((j / s % n) as f64 / n as f64);
                }
                let way = Way {
                    sample: j,
                    v,
                    theta: &theta,
                    axis,
                    h,
                    push: None,
                    left: &left,
                };
                let there = half.iter().map(|w| w[j]).collect();
                let middle = self.here(&laws, (j, &left), 0.5, there)?;
                // the largest change between two samples close by
                let near: Vec<f64> = (0..least.len())
                    .map(|r| {
                        (0..5).fold(least[r], |m, d| {
                            let a = on(j, (n + d).saturating_sub(2));
                            fs_spec::fmax(m, (all[on(a, 1)].i[r] - all[a].i[r]).abs())
                        })
                    })
                    .collect();
                // slopes that a neighbour has as well
                let slope: Vec<f64> = (0..all[0].g.len())
                    .map(|c| {
                        let two = |a: usize, b: usize| {
                            fs_spec::fmin(all[a].g[c].abs(), all[b].g[c].abs())
                        };
                        fs_spec::fmax(two(on(j, n - 1), j), two(to, on(to, 1)))
                    })
                    .collect();
                let end = Here {
                    at: 1.0,
                    ..all[to].clone()
                };
                for (k, l) in laws.iter().enumerate() {
                    let at = Part::of(&laws, k);
                    let (a, m, b) = (at.take(&all[j]), at.take(&middle), at.take(&end));
                    let (near, slope) = (at.rows(&near), at.cells(&slope));
                    let open = |a: &Here, b: &Here| open(l, a, b, &near);
                    // where a control turns it can switch and be back before the next sample
                    for (c, d) in l.controls.iter().zip(&speeds[k]) {
                        let d = [d[0][j], d[1][j], d[0][to]];
                        let mut places = Vec::new();
                        for (p, d) in d.windows(2).enumerate() {
                            if d[0] * d[1] < 0.0 {
                                places.push(self.turns(c, &way, 0.5 * p as f64, d[0]));
                            }
                        }
                        if d[1] == 0.0 && d[0] * d[2] < 0.0 {
                            places.push(0.5);
                        }
                        for p in places {
                            let m = self.there(std::slice::from_ref(l), &way, p)?;
                            if !conducts(&a, &m, &b, &at.cells(&most)) {
                                continue;
                            }
                            // (on the way of a smooth law from one side to the other)
                            let parts = [(a.clone(), m.clone()), (m, b.clone())];
                            let mut edges = 0;
                            for part in parts.into_iter().filter(|_| open(&a, &b)) {
                                let e = self.edge(l, part, &way, &near, &slope)?;
                                edges += usize::from(e.is_some());
                            }
                            if edges == 2 || !open(&a, &b) {
                                return Err(l.inst);
                            }
                        }
                    }
                    // a hard switch at a small voltage changes its current by little
                    let most = at.cells(&most);
                    let hard = of == Of::Others && !open(&a, &b) && steps(&a, &b, &most);
                    if !open(&a, &b) && !hard {
                        // on both sides the same: a pulse between the samples
                        let line = |r: usize| 0.5 * (a.i[r] + b.i[r]);
                        let far = |r: usize| (m.i[r] - line(r)).abs() > 2.0 * near[r];
                        // (its own height where the samples show nothing)
                        let near: Vec<f64> = (near.iter().enumerate())
                            .map(|(r, n)| fs_spec::fmax(*n, (m.i[r] - line(r)).abs()))
                            .collect();
                        let open = |a: &Here, b: &Here| super::jumps::open(l, a, b, &near);
                        if (0..near.len()).any(far) && open(&a, &m) && open(&m, &b) {
                            return Err(l.inst);
                        }
                        continue;
                    }
                    left.set(left.get() + EDGE_LOADS * (1 + l.reads.len()));
                    let ends = (a.clone(), b.clone());
                    let edge = if hard {
                        self.flip(l, ends, &way, &most, &at.rows(&least))?
                    } else {
                        self.edge(l, ends, &way, &near, &slope)?
                    };
                    let Some(edge) = edge else {
                        continue;
                    };
                    let by = if of == Of::Smooth {
                        Vec::new()
                    } else {
                        self.decided(l, &edge, &way, &near)?.ok_or(l.inst)?
                    };
                    let mut theta = theta.clone();
                    theta[axis] += 0.5 * (edge.0.at + edge.1.at) * h;
                    let nr = l.rows.len();
                    // how far the edge goes along the other axes in one of their turns
                    let mut s = ns;
                    let far = (grid.iter().enumerate()).fold(0.0, |f, (other, &m)| {
                        s /= m;
                        let next = j - j / s % m * s + (j / s + 1) % m * s;
                        let d = by
                            .iter()
                            .map(|&(k, y): &(usize, f64)| y * (x[next][k] - x[j][k]));
                        let d = d.sum::<f64>() * m as f64;
                        f + if other == axis { 0.0 } else { d * d }
                    });
                    let own = (n * n) as f64;
                    out.push(Jump {
                        inst: l.inst,
                        theta,
                        axis,
                        rows: (0..2 * nr)
                            .map(|r| (l.rows[r % nr].0, edge.1.i[r] - edge.0.i[r], r >= nr))
                            .filter(|r| r.1 != 0.0)
                            .collect(),
                        slopes: change_of_slopes(l, &edge),
                        at: 0.5 * (edge.0.at + edge.1.at),
                        wide: 0.5 * (edge.1.at - edge.0.at),
                        by,
                        share: own / (own + far) / ns as f64,
                    });
                }
            }
        }
        Ok(out)
    }

    /// The change per turn along an axis of a sum of the unknowns N, at the samples and halfway to the
    /// next; 0 for one that stands still.
    fn speeds(&self, v: &Spec, c: &[(usize, f64)], axis: usize) -> [Vec<f64>; 2] {
        let set = &self.sp.set;
        let mut most = 0.0;
        let mut d = Vec::with_capacity(set.lines.len());
        for (l, line) in set.lines.iter().enumerate() {
            let z = c.iter().fold(C64::ZERO, |s, &(n, by)| {
                C64::new(s.re + by * v[n][l].re, s.im + by * v[n][l].im)
            });
            let w = 2.0 * std::f64::consts::PI * f64::from(line.k[axis]);
            most += w.abs() * size(z);
            d.push(C64::new(-w * z.im, w * z.re));
        }
        let still = TIGHT * most;
        let mut on = vec![0.0; set.grid.len()];
        on[axis] = 0.5 / set.grid[axis] as f64;
        let half: Vec<C64> = (d.iter().zip(&set.lines))
            .map(|(d, l)| mul(*d, turn(&l.k, &on)))
            .collect();
        [d, half].map(|d| {
            let mut t = self.sp.time_of(&d, false);
            for t in &mut t {
                if t.abs() <= still {
                    *t = 0.0;
                }
            }
            t
        })
    }

    /// Where a control turns in the half of the way from `from` on; `d`: how fast it moves there.
    fn turns(&self, c: &[(usize, f64)], way: &Way, from: f64, d: f64) -> f64 {
        let lines = &self.sp.set.lines;
        let speed = |at: f64| -> f64 {
            let mut theta = way.theta.to_vec();
            theta[way.axis] += at * way.h;
            (lines.iter().enumerate())
                .map(|(l, line)| {
                    let e = turn(&line.k, &theta);
                    let im = (c.iter())
                        .map(|&(n, by)| by * (way.v[n][l].re * e.im + way.v[n][l].im * e.re));
                    -f64::from(line.k[way.axis]) * im.sum::<f64>()
                })
                .sum()
        };
        let (mut lo, mut hi) = (from, from + 0.5);
        for _ in 0..40 {
            let m = 0.5 * (lo + hi);
            if speed(m) * d > 0.0 {
                lo = m;
            } else {
                hi = m;
            }
        }
        0.5 * (lo + hi)
    }

    /// The edge between two places that the slopes there do not explain, as narrow as it is;
    /// `None`: a bend (a clamp begins to conduct), which the slopes at the samples know.
    fn edge(
        &mut self,
        l: &Law,
        (mut a, mut b): (Here, Here),
        way: &Way,
        near: &[f64],
        slope: &[f64],
    ) -> Result<Option<(Here, Here)>, u32> {
        let one = std::slice::from_ref(l);
        loop {
            let width = b.at - a.at;
            let m = self.there(one, way, 0.5 * (a.at + b.at))?;
            match (open(l, &a, &m, near), open(l, &m, &b, near)) {
                // two edges, or a product of two large changes that cancel (a smooth switch in
                // front of a coil), which the slopes of shorter pieces explain
                (true, true) => {
                    let first = self.edge(l, (a, m.clone()), way, near, slope)?;
                    return match (first, self.edge(l, (m, b), way, near, slope)?) {
                        // (a steep one without a jump, cut in its middle)
                        (Some(a), Some(b)) if a.1.at == b.0.at => Ok(Some((a.0, b.1))),
                        (Some(_), Some(_)) => Err(l.inst),
                        (e, None) | (None, e) => Ok(e),
                    };
                }
                (true, false) if width > NARROW => b = m,
                (false, true) if width > NARROW => a = m,
                // two equal steps are no bend: the slopes of both halves do not explain them
                (false, false) if !missing(l, &[&a, &m, &b], near).is_empty() => {
                    // (what the slopes miss of a smooth law falls to a quarter with every halving)
                    let place = |a: &Here, b: &Here| 0.5 * (a.at + b.at);
                    let p = self.there(one, way, place(&a, &m))?;
                    let q = self.there(one, way, place(&m, &b))?;
                    let before = missing(l, &[&a, &m, &b], near);
                    let stays =
                        |x: &(usize, f64)| before.iter().any(|b| b.0 == x.0 && x.1 > 0.5 * b.1);
                    if (missing(l, &[&a, &p, &m, &q, &b], near).iter()).any(stays) {
                        return Err(l.inst);
                    }
                    return Ok(None);
                }
                (false, false) => {
                    // steeper inside than at the samples, by what the change needs
                    let cells = l.rows.iter().flat_map(|r| &r.1);
                    let steps = cells.clone().chain(cells).map(|c| b.x[c.1] - a.x[c.1]);
                    let mut c = steps.zip(slope).zip(&m.g).zip(a.g.iter().zip(&b.g));
                    let inside = c.any(|(((step, s), m), (a, b))| {
                        let g = fs_spec::fmax(m.abs(), fs_spec::fmax(a.abs(), b.abs()));
                        g > 2.0 * s && step != 0.0
                    });
                    return Ok(inside.then_some((a, b)));
                }
                _ => return Ok(Some((a, b))),
            }
        }
    }

    /// The place between two others at which a slope jumps, with the current: `None`: it does not
    /// jump, or the current does not (an ideal diode).
    fn flip(
        &mut self,
        l: &Law,
        (mut a, mut b): (Here, Here),
        way: &Way,
        most: &[f64],
        least: &[f64],
    ) -> Result<Option<(Here, Here)>, u32> {
        while b.at - a.at > NARROW {
            let m = self.there(std::slice::from_ref(l), way, 0.5 * (a.at + b.at))?;
            match (steps(&a, &m, most), steps(&m, &b, most)) {
                // (a smooth one passes many sizes on its way)
                (true, true) => {
                    let first = self.flip(l, (a, m.clone()), way, most, least)?;
                    return match (first, self.flip(l, (m, b), way, most, least)?) {
                        (Some(_), Some(_)) => Err(l.inst),
                        (e, None) | (None, e) => Ok(e),
                    };
                }
                (true, false) => b = m,
                (false, true) => a = m,
                (false, false) => return Ok(None),
            }
        }
        let jumps = (a.i.iter().zip(&b.i).zip(least))
            .any(|((a, b), least)| (b - a).abs() > FLIP * least / SMALL);
        Ok(jumps.then_some((a, b)))
    }

    /// By which unknowns the instant of an edge is decided: its move in samples per unit. `None`: no
    /// single instant.
    fn decided(
        &mut self,
        l: &Law,
        (a, b): &(Here, Here),
        way: &Way,
        near: &[f64],
    ) -> Result<Option<Vec<(usize, f64)>>, u32> {
        let one = std::slice::from_ref(l);
        // by its conductances (the current of a closed switch is a small voltage times a large
        // number, and says little about the control); where these do not jump, by the currents
        let mats = l.rows.iter().chain(&l.rows).flat_map(|r| &r.1);
        let own = mats.map(|&(_, k)| l.rows.iter().any(|r| self.rows[r.0] == self.nl[k]));
        let mut top: Vec<f64> = (a.g.iter().zip(&b.g).zip(own))
            .map(|((a, b), own)| {
                let step = (b - a).abs();
                let clear = step > OPEN * fs_spec::fmax(a.abs(), b.abs());
                if own && clear { step } else { 0.0 }
            })
            .collect();
        let mut by_slopes = top.iter().any(|t| *t > 0.0);
        if !by_slopes {
            by_slopes =
                (a.i.iter().zip(&b.i).zip(near)).all(|((a, b), n)| (b - a).abs() <= OPEN * n);
            top = (a.g.iter().zip(&b.g)).map(|(a, b)| (b - a).abs()).collect();
        }
        let far = |x: &Here, to: &Here| {
            let sum = |x: &[f64], to: &[f64], by: &[f64]| {
                (x.iter().zip(to).zip(by)).fold(0.0, |s, ((x, y), n)| {
                    s + if *n > 0.0 { (x - y).abs() / n } else { 0.0 }
                })
            };
            if by_slopes {
                sum(&x.g, &to.g, &top)
            } else {
                sum(&x.i, &to.i, near)
            }
        };
        let at = 0.5 * (a.at + b.at);
        let width = 0.5 * (b.at - a.at);
        // how fast the unknowns move there, per sample
        let d = 1.0 / 1024.0;
        let step: Vec<f64> = (self.along(way, at + d).iter().zip(self.along(way, at - d)))
            .map(|(b, a)| (b - a) / (2.0 * d))
            .collect();
        let top = (l.reads.iter()).fold(0.0, |m, &k| fs_spec::fmax(m, step[k].abs()));
        let place = |hb: &mut Self, push: Option<(usize, f64)>| -> Result<Option<f64>, u32> {
            let way = Way { push, ..*way };
            let mut after = |x: f64| -> Result<bool, u32> {
                let h = hb.there(one, &way, x)?;
                Ok(far(&h, a) > far(&h, b))
            };
            let mut w = width;
            while after(at - w)? || !after(at + w)? {
                w *= 4.0;
                if w > 0.5 {
                    return Ok(None);
                }
            }
            let (mut lo, mut hi) = (at - w, at + w);
            for _ in 0..52 {
                let m = 0.5 * (lo + hi);
                if after(m)? {
                    hi = m;
                } else {
                    lo = m;
                }
            }
            Ok(Some(0.5 * (lo + hi)))
        };
        let Some(p0) = place(self, None)? else {
            return Ok(None);
        };
        let mut by = Vec::new();
        let mut sum = 0.0;
        for &k in &l.reads {
            // volts and amperes stand side by side: the push must be a small one for `k`
            let mut d = 1e-5 * top;
            let mut p = place(self, Some((k, d)))?;
            for _ in 0..8 {
                if p.is_some_and(|p| (p - p0).abs() <= 1e-3) {
                    break;
                }
                d *= 0.03125;
                p = place(self, Some((k, d)))?;
            }
            let Some(p) = p else {
                return Ok(None);
            };
            let m = (p - p0) / d;
            if (m * top).abs() > 1e-7 {
                by.push((k, m));
                sum += m * step[k];
            }
        }
        // the unknowns found explain the crossing itself
        Ok(((sum + 1.0).abs() <= 0.1).then_some(by))
    }

    /// The element whose switching instants the devices' own currents can move, if any: then the
    /// linear equations along the solution are not the whole loop. `own`: conductances and
    /// capacitances, `now`: currents and charges, `[..][sample]`.
    pub(super) fn jump_loop(&self, v: &Spec, own: Samples<'_>, now: Samples<'_>) -> Option<u32> {
        let jumps = self.jumps.as_ref().ok()?;
        let el = self.elim.as_ref()?;
        let top = |x: &[f64]| x.iter().fold(0.0, |m, v| fs_spec::fmax(m, v.abs()));
        // an element without a current now can still have gain: the current that its slopes give
        // for a signal as large as the largest there is
        let large = (v.iter())
            .map(|s| s.iter().map(|z| size(*z)).sum())
            .fold(0.0, fs_spec::fmax);
        let row = |now: &[Vec<f64>], own: &[Vec<f64>]| -> Vec<f64> {
            let mut s: Vec<f64> = now.iter().map(|i| top(i)).collect();
            for (e, g) in self.entries.iter().zip(own) {
                s[e.r] += top(g) * large;
            }
            s
        };
        let (i, q) = (row(now.0, own.0), row(now.1, own.1));
        let (nn, nr) = (self.nl.len(), self.rows.len());
        let ns = self.sp.set.samples() as f64;
        let back = |by: &[(usize, f64)], l: usize, r: usize| {
            size(by.iter().fold(C64::ZERO, |s, &(n, m)| {
                let z = el.impedance((l * nn + n) * nr + r);
                C64::new(s.re + m * z.re, s.im + m * z.im)
            }))
        };
        let lines = || self.sp.w.iter().enumerate();
        let device = (jumps.iter()).find(|j| {
            lines()
                .any(|(l, w)| (0..nr).any(|r| back(&j.by, l, r) * (i[r] + w.abs() * q[r]) > LOOP))
        });
        // of the expressions the heights are exact; a smooth pulse is looked at with finer grids
        let law = |t: &Term| {
            let (by, most) = if t.jump {
                (&t.by, LOOP / ns)
            } else {
                (&t.left, LOOP_SLOPE)
            };
            lines().any(|(l, w)| {
                (t.rows.iter()).any(|&(r, v, charge)| {
                    back(by, l, r) * v.abs() * if charge { w.abs() } else { 1.0 } > most
                })
            })
        };
        device.map(|j| j.inst).or_else(|| {
            let own = self.between.terms.iter();
            own.filter(|t| is_expression(&self.p.circuit, t.inst))
                .find(|t| law(t))
                .map(|t| t.inst)
        })
    }

    /// What the samples do not contain, or the deck is declined.
    pub(super) fn known(&self) -> Result<&[Term], SimError> {
        match &self.jumps {
            Ok(_) => Ok(&self.between.terms),
            Err(inst) if self.tired => Err(refuse(
                self.p,
                *inst,
                "the elements that switch have too many edges to follow between so few time samples, \
                 so a small signal on .hb was not checked; a higher order= or oversample= helps",
            )),
            Err(inst) => Err(refuse(
                self.p,
                *inst,
                "it switches more than once between two time samples, or has no value there, so a \
                 small signal on .hb can be wrong; a higher order= can help",
            )),
        }
    }

    /// The answer `x[side][unknown - 1]` for [`Steep::seen`]; `back`: the transposed one, where the
    /// currents count.
    pub(super) fn reaches(&mut self, x: &[Vec<C64>], back: bool) {
        let clash = self.between.terms.iter().filter(|t| !t.clash.is_empty());
        let refused = &self.between.refused;
        if self.steep.iter().all(|s| s.seen) && clash.clone().next().is_none() && refused.is_empty()
        {
            return;
        }
        let most = largest(self.p, x);
        // (transposed: a current into the control, which counts if its voltage does)
        let seen = |n: &usize| {
            let u = self.nl[*n];
            most.0[u - 1] > REST * most.1[usize::from(branch(self.p, u))]
        };
        if self.denied.is_none() {
            let of = |r: &&Refused| !r.term && r.by.iter().any(seen);
            self.denied = refused.iter().find(of).map(|r| (r.inst, r.why.clone()));
        }
        for t in clash {
            if t.clash.iter().any(seen) {
                self.clashed.get_or_insert(t.inst);
            }
        }
        for t in &mut self.steep {
            let at = |u: usize| {
                let least = REST * most.1[usize::from(branch(self.p, u))];
                most.0[u - 1] > least
            };
            t.seen |= if back {
                t.rows.iter().any(|&r| at(self.rows[r]))
            } else {
                t.reads.iter().any(|&n| at(self.nl[n]))
            };
        }
    }

    /// The answers `x` with and `y` without the terms of [`Term::open`]: the largest change of an
    /// unknown over its largest sideband.
    pub(super) fn weigh(&self, d: &mut Doubt, (x, y): (&[Vec<C64>], &[Vec<C64>]), f: f64) {
        let ((a, m), (b, n)) = (largest(self.p, x), largest(self.p, y));
        for u in 0..self.p.n {
            let kind = usize::from(branch(self.p, u + 1));
            let change =
                (x.iter().zip(y)).fold(0.0, |m, (x, y)| fs_spec::fmax(m, size(x[u].sub(y[u]))));
            // (what the solver leaves of a 0 is no difference)
            let change = change - REST * fs_spec::fmax(m[kind], n[kind]);
            let share = change / fs_spec::fmax(a[u], b[u]);
            let minor = change <= MINOR * fs_spec::fmax(m[kind], n[kind]);
            // (what would be refused before what is only said)
            let more = match (minor || share <= DENIED, d.minor || d.share <= DENIED) {
                (false, true) => true,
                (true, false) => false,
                _ => share > d.share,
            };
            if change.is_nan() || change > 0.0 && more {
                *d = Doubt {
                    share,
                    what: self.p.unknown_names()[u + 1].to_string(),
                    f,
                    minor,
                };
            }
        }
    }

    /// What follows from it: nothing, a WARNING, or the refusal.
    pub(super) fn doubt(&self, d: &Doubt, card: &str) -> Result<Option<String>, SimError> {
        let Some(r) = self.between.refused.iter().find(|r| r.term) else {
            return Ok(None);
        };
        if d.share <= DOUBTED {
            return Ok(None);
        }
        if d.share.is_nan() || d.share > DENIED && !d.minor {
            return Err(refuse(self.p, r.inst, &r.why));
        }
        Ok(Some(format!(
            "WARNING: {card}: what a small signal does at an instant at which {} switches is known \
             roughly only; it is about {:.2} % of {} at {:.4e} Hz; use a higher order= or \
             oversample=",
            self.p.circuit.instances[r.inst as usize].name,
            100.0 * d.share,
            d.what,
            d.f
        )))
    }

    /// The refusal where a small signal reaches what has no answer, or decides which of two
    /// switches is the first
    /// (after [`Hb::reaches`] for every answer).
    pub(super) fn no_clash(&self) -> Result<(), SimError> {
        if let Some((inst, why)) = &self.denied {
            return Err(refuse(self.p, *inst, why));
        }
        self.clashed.map_or(Ok(()), |inst| {
            Err(refuse(
                self.p,
                inst,
                "it switches at the same instant as another element, each by its own control, and \
                 voltages jump there: a small signal decides which of the two is the first; a small \
                 capacitance between the two helps",
            ))
        })
    }

    /// Expressions that may switch where the time samples do not show it: WARNINGs.
    pub(super) fn unsure_notes(&self, card: &str) -> Vec<String> {
        let name = |k: u32| self.p.circuit.instances[k as usize].name.as_str();
        let mut out = Vec::new();
        let all = &self.between.unsure;
        if !all.is_empty() {
            let names: Vec<&str> = all.iter().take(5).map(|&k| name(k)).collect();
            out.push(format!(
                "WARNING: {card}: it could not be shown that {}{} does not switch between two time \
                 samples; compare with a higher order= or oversample=",
                names.join(", "),
                if all.len() > names.len() { ", ..." } else { "" }
            ));
        }
        if let Some((k, part)) = (self.between.crossed.iter()).max_by(|a, b| a.1.total_cmp(&b.1)) {
            out.push(format!(
                "WARNING: {card}: conditions of {} on different tones overlap between the time \
                 samples, where {:.0} % of its mean is; use a higher oversample=",
                name(*k),
                100.0 * part
            ));
        }
        out
    }

    /// Transistors and diodes that switch between two samples: a WARNING.
    pub(super) fn steep_note(&self, card: &str) -> Option<String> {
        let all: Vec<&str> = (self.steep.iter().filter(|s| s.seen))
            .map(|s| self.p.circuit.instances[s.inst as usize].name.as_str())
            .collect();
        let names = &all[..all.len().min(5)];
        (!names.is_empty()).then(|| {
            let more = if all.len() > names.len() { ", ..." } else { "" };
            let order: Vec<String> = (self.sp.set.order.iter())
                .map(|o| (2 * o).to_string())
                .collect();
            format!(
                "WARNING: {card}: the edges of {}{more} lie between two time samples, so the small \
                 signal does not see all of them; compare with order={}",
                names.join(", "),
                order.join(",")
            )
        })
    }
}

pub(super) fn size(z: C64) -> f64 {
    z.re.abs() + z.im.abs()
}

fn branch(p: &crate::plan::Plan, u: usize) -> bool {
    p.unk_kind[u] == fs_ir::UnknownKind::Branch
}

/// Per unknown its largest sideband; the largest of all voltages and of all currents.
fn largest(p: &crate::plan::Plan, x: &[Vec<C64>]) -> (Vec<f64>, [f64; 2]) {
    let top: Vec<f64> = (0..p.n)
        .map(|u| x.iter().fold(0.0, |m, x| fs_spec::fmax(m, size(x[u]))))
        .collect();
    let mut most = [0.0; 2];
    for (u, t) in top.iter().enumerate() {
        let m = &mut most[usize::from(branch(p, u + 1))];
        *m = fs_spec::fmax(*m, *t);
    }
    (top, most)
}

impl Jump {
    /// What it adds to the samples: the instant that moves, and between them the steps of the
    /// currents and of their slopes at its place `p`, `1/2 - p` of the interval more than the
    /// samples count.
    fn between(&self, grid: &[usize], out: &mut Between) {
        let mut middle = self.theta.clone();
        middle[self.axis] += (0.5 - self.at) / grid[self.axis] as f64;
        let more = 0.5 - self.at;
        let term = Term {
            inst: self.inst,
            open: None,
            theta: self.theta.clone(),
            axis: self.axis,
            rows: self.rows.clone(),
            by: (self.by.iter())
                .map(|&(n, m)| (n, -m * self.share))
                .collect(),
            left: Vec::new(),
            jump: true,
            size: 1.0,
            at: self.at,
            wide: self.wide,
            share: self.share,
            clash: Vec::new(),
            leap: None,
        };
        for (r, charge, by) in &self.slopes {
            let by: Vec<(usize, f64)> = (by.iter())
                .map(|&(n, g)| (n, g * more * self.share))
                .collect();
            out.terms.push(Term {
                theta: middle.clone(),
                rows: vec![(*r, 1.0, *charge)],
                left: by.clone(),
                by,
                jump: false,
                size: 0.0,
                ..term.clone()
            });
        }
        out.terms.push(term);
        // (about the middle: the step itself, less what the two samples give)
        let moment = -(0.125 + 0.5 * more * more);
        let one = |&(r, j, q): &(usize, f64, bool)| {
            let j = j * self.share;
            (r, j * more, j * moment, q)
        };
        out.lumps.push(Lump {
            theta: middle,
            axis: self.axis,
            rows: self.rows.iter().map(one).collect(),
        });
    }
}

/// The step of the slopes of every row's currents and charges over an edge.
fn change_of_slopes(l: &Law, (a, b): &(Here, Here)) -> Vec<SlopeRow> {
    let mut c = 0;
    let mut out = Vec::new();
    for (r, (row, mat, _)) in l.rows.iter().chain(&l.rows).enumerate() {
        let mut by: Vec<(usize, f64)> = Vec::new();
        for &(_, n) in mat {
            let d = b.g[c] - a.g[c];
            c += 1;
            match by.iter_mut().find(|b| b.0 == n) {
                Some(b) => b.1 += d,
                None => by.push((n, d)),
            }
        }
        by.retain(|b| b.1 != 0.0);
        if !by.is_empty() {
            out.push((*row, r >= l.rows.len(), by));
        }
    }
    out
}

/// The currents and charges of which a good part of the change along `way` is not in the slopes at
/// its places (the trapezoidal rule), and how much. `near`: the largest change between two samples
/// close by.
fn missing(l: &Law, way: &[&Here], near: &[f64]) -> Vec<(usize, f64)> {
    let mut c = 0;
    let mut out = Vec::new();
    for (r, (_, mat, _)) in l.rows.iter().chain(&l.rows).enumerate() {
        let mut d = way[way.len() - 1].i[r] - way[0].i[r];
        let mut whole = d.abs();
        for &(_, k) in mat {
            let s: f64 = (way.windows(2))
                .map(|w| 0.5 * (w[0].g[c] + w[1].g[c]) * (w[1].x[k] - w[0].x[k]))
                .sum();
            d -= s;
            whole = fs_spec::fmax(whole, s.abs());
            c += 1;
        }
        if near[r] > 0.0 && d.abs() > OPEN * near[r] + 1e-13 * whole {
            out.push((r, d.abs()));
        }
    }
    out
}

/// A slope of a law is clearly another at `b` than at `a`. `most`: its largest at any sample.
fn steps(a: &Here, b: &Here, most: &[f64]) -> bool {
    (a.g.iter().zip(&b.g).zip(most)).any(|((a, b), most)| {
        let top = fs_spec::fmax(a.abs(), b.abs());
        (b - a).abs() > fs_spec::fmax(OPEN * top, SMALL * most)
    })
}

/// A slope of a law is another at `m` than at both samples, by half of it or more; `most`: its
/// largest at any sample.
fn conducts(a: &Here, m: &Here, b: &Here, most: &[f64]) -> bool {
    (a.g.iter().zip(&m.g).zip(&b.g).zip(most)).any(|(((a, m), b), most)| {
        let top = fs_spec::fmax(m.abs(), fs_spec::fmax(a.abs(), b.abs()));
        let least = fs_spec::fmax(OPEN * top, SMALL * most);
        (m - a).abs() > least && (m - b).abs() > least && (m - a) * (m - b) > 0.0
    })
}

/// [`missing`] between two places.
fn open(l: &Law, a: &Here, b: &Here, near: &[f64]) -> bool {
    !missing(l, &[a, b], near).is_empty()
}

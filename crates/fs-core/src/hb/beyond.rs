//! What a small signal has above the set.
//!
//! The checks of `.ac ... hb` and `.noise ... hb` compare the result with one on a wider set. A
//! product that neither has is missing in both: `cos 9wt` in two multipliers in a row brings the
//! signal down again, and a set up to 7 says 0 as one up to 3 does. But the devices show it: their
//! small currents are known at every sample, so their Fourier coefficients outside the set are what
//! the equations of the set leave over, and the linear part of the circuit makes voltages of them.
//! Where one is not small beside the largest one of its node inside, the check goes on with a set
//! that holds them, until nothing new comes or only the regular tail of a hard edge, whose end the
//! comparison of two sets has already seen. What a moved instant of switching brings (`events.rs`) does
//! not count here: it has all sidebands alike, and how many there are is said on the card.

use std::collections::BTreeMap;

use fs_ir::UnknownKind;
use fs_lu::{C64, Scalar};

use super::ac::MAX_CELLS;
use super::set::FreqSet;
use super::small::{Factor, Sideband, Small, conj, w_of};
use super::solve::{MAX_Z, Space};
use super::{Hb, MAX_SAMPLES, Spec};
use crate::engine::Engine;

/// Products outside count from this part of the change that is said.
const COUNTS: f64 = 0.2;
/// They fall if the largest one is below this part of the largest in the outer shell of the set.
const FALLS: f64 = 0.7;
/// A larger set may leave out this share of their squares: those of a hard edge fall like `1/k`.
const LEFT: f64 = 0.6;
/// A voltage below this share of the largest one is rounding; a current below the second share of what
/// cancels in it cannot bring one that counts.
const NOISE: f64 = 1e-11;
const SMALL: f64 = 1e-7;
/// Index vectors that are solved for, as a multiple of the sidebands of the set.
const MOST: usize = 4;
/// The set grows at most by two to this power at once; and this many times.
const DOUBLINGS: u32 = 5;
pub(super) const ROUNDS: usize = 5;
/// Index vectors that are looked at for one set.
const MAX_NAMES: f64 = 4e6;

/// The products outside the present set.
#[derive(Default)]
pub(super) struct Above {
    /// Index vector and share of each one that counts.
    products: BTreeMap<Vec<i32>, f64>,
    /// One is about as large as those in the shell that the set before did not have.
    pub rises: bool,
}

/// How a check goes on.
pub(super) enum Further {
    Enough,
    Set(Box<FreqSet>),
    /// They are not in any set that can be solved.
    TooLarge,
}

/// A set that was solved, for the next one.
pub(super) struct Solved {
    pub sides: Vec<Sideband>,
    pub keep: Option<Factor>,
    pub v: Spec,
}

impl Above {
    /// `x[side][unknown - 1]` is an answer of `small` at `f`, `turned`: one of the transposed system.
    /// `inner`: the set before, `limit`: the change that is said.
    pub fn see<E: Engine>(
        &mut self,
        hb: &mut Hb<'_, E>,
        small: &Small,
        (f, x, turned): (f64, &[Vec<C64>], bool),
        (inner, limit): (&FreqSet, f64),
    ) {
        let n = hb.p.n;
        // per unknown the largest one inside and in the shell; what is rounding beside all
        let mut top = vec![0.0; n];
        let mut shell = vec![0.0; n];
        for (s, x) in small.sides.iter().zip(x) {
            let outer = inner.index(&s.k).is_none();
            for (u, z) in x.iter().enumerate() {
                top[u] = fs_spec::fmax(top[u], size(*z));
                if outer {
                    shell[u] = fs_spec::fmax(shell[u], size(*z));
                }
            }
        }
        // Judged: the voltages, and the currents that a device is controlled by. In the transposed system
        // all: behind a voltage source the value stands in the row of its branch, the node has 0.
        let node: Vec<bool> = (hb.p.unk_kind[1..].iter())
            .map(|k| matches!(k, UnknownKind::Node | UnknownKind::Internal))
            .collect();
        let judged: Vec<usize> = (0..n)
            .filter(|&u| turned || node[u] || hb.nl.contains(&(u + 1)))
            .collect();
        let most = [false, true].map(|kind| {
            (judged.iter().filter(|&&u| node[u] == kind))
                .fold(0.0, |m, &u| fs_spec::fmax(m, top[u]))
        });

        for (k, b) in outside(hb, small, (f, x, turned)) {
            let shift = (k.iter().zip(&hb.sp.set.base))
                .map(|(&k, b)| f64::from(k) * b)
                .sum::<f64>();
            let f = f + shift;
            // (the matrix is the conjugate one at the negative frequency)
            let b: Vec<C64> = if f < 0.0 {
                b.into_iter().map(conj).collect()
            } else {
                b
            };
            let mut v = [vec![C64::ZERO; n]];
            let solved = small.lanes(hb, &[f], (&[&b], turned), &mut v).is_ok();
            for &u in &judged {
                let v = size(v[0][u]);
                let share = match solved {
                    true if v <= COUNTS * limit * top[u]
                        || v <= NOISE * most[usize::from(node[u])] =>
                    {
                        continue;
                    }
                    true => fs_spec::fmin(v / top[u], 1.0),
                    false => 1.0,
                };
                self.rises |= !solved || v > FALLS * shell[u];
                let old = self.products.entry(k.clone()).or_insert(0.0);
                *old = fs_spec::fmax(*old, share);
            }
        }
    }

    /// The next set. `first`: nothing was compared yet beside the usual check.
    pub fn further<E: Engine>(&self, hb: &Hb<'_, E>, set: &FreqSet, first: bool) -> Further {
        if self.products.is_empty() || (!first && !self.rises) {
            return Further::Enough;
        }
        let all: f64 = self.products.values().map(|s| s * s).sum();
        for n in 1..=DOUBLINGS {
            let order: Vec<u32> = (set.order.iter())
                .map(|o| o.saturating_mul(1 << n))
                .collect();
            let names: f64 = order.iter().map(|&o| 2.0 * f64::from(o) + 1.0).product();
            if names > MAX_NAMES {
                break;
            }
            let w = set.wider(&order, set.maxorder.saturating_mul(1 << n));
            // the spectra of g and c up to twice the order, and as much again
            let grid: Vec<usize> = (w.grid.iter().zip(&w.reach))
                .map(|(&g, &r)| g.max((8 * r as usize + 1).next_power_of_two()))
                .collect();
            let samples: usize = grid.iter().product();
            let sides = 2 * w.lines.len() - 1;
            if samples > MAX_SAMPLES
                || samples * hb.entries.len() > MAX_CELLS
                || sides * hb.nl.len() * hb.rows.len() > MAX_Z
            {
                break;
            }
            let left: f64 = (self.products.iter())
                .filter(|(k, _)| w.index(k).is_none())
                .map(|(_, s)| s * s)
                .sum();
            if left <= LEFT * all {
                return Further::Set(Box::new(w.on_grid(grid)));
            }
        }
        // (a tail that falls was judged by the usual check)
        if self.rises {
            Further::TooLarge
        } else {
            Further::Enough
        }
    }
}

fn size(z: C64) -> f64 {
    fs_libm::hypot(z.re, z.im)
}

/// The index vectors outside the set at which the devices bring a current for the answer `x` (`turned`:
/// the transposed operator), and the current into every row; the ones that are largest beside what
/// cancels in their row.
fn outside<E: Engine>(
    hb: &Hb<'_, E>,
    small: &Small,
    (f, x, turned): (f64, &[Vec<C64>], bool),
) -> Vec<(Vec<i32>, Vec<C64>)> {
    let set = &hb.sp.set;
    let ns = set.samples();
    let pos = |s: &Sideband| if turned { s.opposite } else { s.pos };
    let mut inside = vec![false; ns];
    small.sides.iter().for_each(|s| inside[pos(s)] = true);
    let index = |mut p: usize| -> Option<Vec<i32>> {
        let mut k = vec![0; set.grid.len()];
        for (k, &n) in k.iter_mut().zip(&set.grid).rev() {
            let i = p % n;
            p /= n;
            // (half the samples: up and down are one)
            if 2 * i == n {
                return None;
            }
            let i = if 2 * i > n {
                i as i32 - n as i32
            } else {
                i as i32
            };
            *k = if turned { -i } else { i };
        }
        Some(k)
    };
    let (from, to) = if turned {
        (&hb.rows, &hb.nl)
    } else {
        (&hb.nl, &hb.rows)
    };
    let wave = |u: usize, charge: bool| -> Vec<C64> {
        let mut v = vec![C64::ZERO; ns];
        for (s, x) in small.sides.iter().zip(x) {
            let x = x[u - 1];
            v[pos(s)] = if charge && turned {
                let w = w_of(f + s.shift);
                C64::new(-w * x.im, w * x.re)
            } else {
                x
            };
        }
        hb.sp.ft.inverse(&mut v);
        v
    };
    let waves: Vec<[Vec<C64>; 2]> = (from.iter())
        .map(|&u| {
            let charge = if turned { wave(u, true) } else { Vec::new() };
            [wave(u, false), charge]
        })
        .collect();
    let out: Vec<(usize, Vec<i32>, f64)> = (0..ns)
        .filter(|&p| !inside[p])
        .filter_map(|p| {
            let k = index(p)?;
            let shift: f64 = (k.iter().zip(&set.base))
                .map(|(&k, b)| f64::from(k) * b)
                .sum();
            Some((p, k, w_of(f + shift)))
        })
        .collect();
    // per place the largest share of a row, and the currents of all rows
    let mut share = vec![0.0; out.len()];
    let mut rows = Vec::with_capacity(to.len());
    for r in 0..to.len() {
        // the currents of `g` and of `c`, and the sums of their sizes
        let mut sum = [vec![C64::ZERO; ns], vec![C64::ZERO; ns]];
        let mut gross = [0.0; 2];
        for (i, e) in hb.entries.iter().enumerate() {
            let (here, there) = if turned { (e.n, e.r) } else { (e.r, e.n) };
            if here != r {
                continue;
            }
            for (q, y) in [&small.pt.g[i], &small.pt.c[i]].into_iter().enumerate() {
                let x = &waves[there][if turned { q } else { 0 }];
                for ((s, y), x) in sum[q].iter_mut().zip(y).zip(x) {
                    *s = C64::new(s.re + y * x.re, s.im + y * x.im);
                    gross[q] += y.abs() * size(*x);
                }
            }
        }
        sum.iter_mut().for_each(|s| hb.sp.ft.forward(s));
        let gross = gross.map(|g| g / ns as f64);
        let row: Vec<C64> = (out.iter().zip(&mut share))
            .map(|(&(p, _, w), share)| {
                let (g, c) = (sum[0][p], sum[1][p]);
                let (z, all) = if turned {
                    (C64::new(g.re + c.re, g.im + c.im), gross[0] + gross[1])
                } else {
                    let z = C64::new(g.re - w * c.im, g.im + w * c.re);
                    (z, gross[0] + w.abs() * gross[1])
                };
                if size(z) > SMALL * all {
                    *share = fs_spec::fmax(*share, size(z) / all);
                }
                // what stands on the left side
                C64::new(-z.re, -z.im)
            })
            .collect();
        rows.push(row);
    }
    let mut by: Vec<usize> = (0..out.len()).filter(|&i| share[i] > 0.0).collect();
    by.sort_by(|&a, &b| share[b].total_cmp(&share[a]).then(a.cmp(&b)));
    by.truncate(MOST * small.sides.len());
    (by.into_iter())
        .map(|i| {
            let mut b = vec![C64::ZERO; hb.p.n];
            for (row, &u) in rows.iter().zip(to) {
                b[u - 1] = row[i];
            }
            (out[i].1.clone(), b)
        })
        .collect()
}

/// The space of `set` with the states of `from`, and `v` of its lines there.
pub(super) fn continued<E: Engine>(
    hb: &mut Hb<'_, E>,
    set: FreqSet,
    from: &Space,
    v: &Spec,
) -> (Space, Spec) {
    let mut sp = from.part(set);
    sp.take_states(from);
    let map = sp.map_to(from);
    for l in (0..map.len()).filter(|&l| map[l].is_none()) {
        sp.y[l] = hb.network(sp.w[l]);
    }
    let v = (v.iter())
        .map(|v| map.iter().map(|m| m.map_or(C64::ZERO, |m| v[m])).collect())
        .collect();
    (sp, v)
}

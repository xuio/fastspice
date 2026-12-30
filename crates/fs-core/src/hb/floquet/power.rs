//! Power and stored energy of a small deviation: what no part of the circuit can feed cannot grow.
//!
//! With `D = -1` for branch rows, `S` the symmetric part of `D G` and `Q = D C` symmetric without
//! negative eigenvalues, `x Q x` is twice the energy a deviation stores and `x S x` the power it
//! loses. Resistors, capacitors, coils and diodes have `S` and `Q` without negative eigenvalues.

use fs_ir::UnknownKind;

use super::super::Hb;
use super::super::dense::dot;
use super::{Part, Peeled, Samples, Target, Union, span};
use crate::engine::Engine;

/// Rounding of a sum of a few numbers.
const NEAR: f64 = 8.0 * f64::EPSILON;
/// Largest group of coupled coils or capacitors looked at as a whole.
const GROUP: usize = 128;
/// Rounding of the power of a direction that comes from a solution, per direction.
const POWER: f64 = 1e-14;

/// `a + b` and what rounding took from it (Knuth, "The Art of Computer Programming" 2, 4.2.2).
pub(in crate::hb) fn two_sum(a: f64, b: f64) -> (f64, f64) {
    let s = a + b;
    let c = s - a;
    (s, (a - (s - c)) + (b - c))
}

/// Has the symmetric `a` (by rows) no eigenvalue below about `-tol`? `L D L^T` with the largest
/// pivot on the diagonal (Higham, "Accuracy and Stability of Numerical Algorithms", 10.3).
fn positive(mut a: Vec<f64>, n: usize, tol: f64) -> bool {
    let mut left: Vec<usize> = (0..n).collect();
    while !left.is_empty() {
        let mut at = 0;
        for (i, &k) in left.iter().enumerate() {
            if a[k * n + k] > a[left[at] * n + left[at]] {
                at = i;
            }
        }
        let k = left[at];
        let d = a[k * n + k];
        if d.is_nan() || d <= tol {
            // nothing but rounding may be left
            return (left.iter()).all(|&i| {
                left.iter().all(|&j| a[i * n + j].abs() <= 4.0 * tol) && a[i * n + i] >= -tol
            });
        }
        left.swap_remove(at);
        for &i in &left {
            let f = a[i * n + k] / d;
            if f != 0.0 {
                for &j in &left {
                    a[i * n + j] -= f * a[k * n + j];
                }
            }
        }
    }
    true
}

/// What is known about a part along the solution.
#[derive(Clone, Copy)]
pub(super) struct Bound {
    /// No deviation grows by more over the period, `ln`.
    pub ln: f64,
    /// `Q` is symmetric without negative eigenvalues at every sample.
    pub stores: bool,
}

/// Places of `S` and `Q`.
pub(super) struct Power {
    branch: Vec<bool>,
    /// The part of an unknown, `usize::MAX`: none.
    part: Vec<usize>,
    /// The parts with the same rows and columns; the others have no energy.
    whole: Vec<bool>,
    /// Rows and columns of a triangle.
    pair: Vec<(usize, usize)>,
    /// Slot, pair, above the diagonal, sign.
    place: Vec<(usize, usize, bool, f64)>,
    /// Pairs with a charge that is rounded by itself: it depends on a voltage or comes from a device.
    moves: Vec<bool>,
}

/// `Q` of a group at the last sample, and whether it has no negative eigenvalue.
type Known = std::collections::BTreeMap<usize, (Vec<f64>, bool)>;

impl Power {
    pub fn new<E: Engine>(hb: &Hb<'_, E>, parts: &[Part]) -> Power {
        let nu = hb.p.n;
        let mut part = vec![usize::MAX; nu];
        for (i, p) in parts.iter().enumerate() {
            p.of.rows.iter().for_each(|&r| part[r] = i);
        }
        let mut me = Power {
            branch: (hb.p.unk_kind[1..].iter())
                .map(|k| !matches!(k, UnknownKind::Node | UnknownKind::Internal))
                .collect(),
            part,
            whole: parts.iter().map(|p| p.of.rows == p.of.cols).collect(),
            pair: Vec::new(),
            place: Vec::new(),
            moves: Vec::new(),
        };
        let mut of: std::collections::BTreeMap<(usize, usize), usize> = Default::default();
        let mut seen = vec![usize::MAX; hb.g.len()];
        for k in &hb.p.contribs {
            if let Target::Mat(r, u) = k.target {
                let (slot, r, u) = (k.index as usize, r as usize - 1, u as usize - 1);
                let on = me.part[r] != usize::MAX && me.part[r] == me.part[u];
                if on && seen[slot] == usize::MAX {
                    let key = (r.min(u), r.max(u));
                    let e = *of.entry(key).or_insert(me.pair.len());
                    if e == me.pair.len() {
                        me.pair.push(key);
                        me.moves.push(false);
                    }
                    seen[slot] = e;
                    let sign = if me.branch[r] { -1.0 } else { 1.0 };
                    me.place.push((slot, e, u > r, sign));
                }
            }
        }
        let rough = (hb.low.rough.iter().enumerate()).filter(|(_, r)| **r);
        for s in hb.entries.iter().map(|e| e.slot).chain(rough.map(|r| r.0)) {
            if let Some(m) = me.moves.get_mut(seen[s]) {
                *m = true;
            }
        }
        me
    }

    /// `S` and what rounding took, `Q` below and above the diagonal and what rounding took, for the
    /// values `g`, `c` of the slots.
    fn pairs<E: Engine>(&self, hb: &Hb<'_, E>, g: &[f64], c: &[f64]) -> Vec<[f64; 5]> {
        let mut m = vec![[0.0; 5]; self.pair.len()];
        for &(slot, e, upper, sign) in &self.place {
            let m = &mut m[e];
            // (what the devices add is rounded by itself)
            let rest = hb.low.g[slot] + two_sum(hb.g[slot], g[slot] - hb.g[slot]).1;
            let (sum, err) = two_sum(m[0], sign * g[slot]);
            m[0] = sum;
            m[1] += err + sign * rest;
            m[2 + usize::from(upper)] += sign * c[slot];
            if !upper {
                m[4] += sign * hb.low.c[slot];
            }
        }
        m
    }

    /// The logarithmic norm (Dahlquist 1958) by Gershgorin's circles: `d/dt (x Q x) <= 2 b x Q x` holds if
    /// `P + b Q` has no negative eigenvalue, `P` the symmetric part of `D G + D C'/2`. The sum of `b`
    /// over all samples bounds every deviation; infinite where nothing can be said.
    pub fn bounds<E: Engine>(
        &self,
        hb: &Hb<'_, E>,
        s: Samples<'_>,
        n: usize,
        t: f64,
    ) -> Vec<Bound> {
        let nu = hb.p.n;
        let h = t / n as f64;
        let mut all: Vec<Bound> = (self.whole.iter())
            .map(|&w| Bound {
                ln: if w { 0.0 } else { f64::INFINITY },
                stores: w,
            })
            .collect();
        let mut known = Known::new();
        for i in 0..n {
            let (mut g, mut c) = (hb.g.clone(), hb.c.clone());
            for (e, k) in hb.entries.iter().enumerate() {
                let q = |i: usize| s.1[e][i % n];
                g[k.slot] += s.0[e][i] + (q(i + 1) - q(i + n - 1)) / (4.0 * h);
                c[k.slot] += q(i);
            }
            let m = self.pairs(hb, &g, &c);
            let mut own = vec![0.0; nu];
            for (&(r, u), m) in self.pair.iter().zip(&m) {
                if r == u {
                    own[r] = m[2];
                }
            }
            // what the diagonal has more than the row, and what rounding took: S, then Q
            let mut row = vec![[0.0; 4]; nu];
            let mut moves = vec![false; nu];
            let add = |row: &mut [f64], v: f64, low: f64| {
                let (sum, err) = two_sum(row[0], v);
                (row[0], row[1]) = (sum, row[1] + err + low);
            };
            for ((&(r, u), m), &moving) in self.pair.iter().zip(&m).zip(&self.moves) {
                if r == u {
                    add(&mut row[r][..2], m[0], m[1]);
                    add(&mut row[r][2..], m[2], m[4]);
                    moves[r] |= moving;
                    continue;
                }
                let odd = (m[2] - m[3]).abs() > NEAR * (m[2].abs() + m[3].abs());
                if odd || self.branch[r] != self.branch[u] && m[2] != 0.0 {
                    let part = &mut all[self.part[r]];
                    (part.ln, part.stores) = (f64::INFINITY, false);
                }
                let up = if m[0] < 0.0 { 0.5 } else { -0.5 };
                let low = if m[2] < 0.0 { m[4] } else { -m[4] };
                for r in [r, u] {
                    add(&mut row[r][..2], up * m[0], up * m[1]);
                    add(&mut row[r][2..], -m[2].abs(), low);
                    moves[r] |= moving;
                }
            }
            // rows of `Q` that are not dominated by their diagonal; plain capacitors add up exactly
            let less: Vec<bool> = (row.iter().enumerate())
                .map(|(r, v)| {
                    let c = v[2] + v[3];
                    if moves[r] || self.branch[r] {
                        c < -NEAR * own[r].abs()
                    } else {
                        c < 0.0
                    }
                })
                .collect();
            let odd = self.groups(&m, &own, &less, &mut known);
            let mut worst = vec![0.0; all.len()];
            for (r, v) in row.iter().enumerate() {
                let Some(b) = worst.get_mut(self.part[r]) else {
                    continue;
                };
                if odd[r] == Some(false) {
                    (all[self.part[r]].stores, *b) = (false, f64::INFINITY);
                }
                let (g, c) = (v[0] + v[1], v[2] + v[3]);
                if g < 0.0 {
                    let sure = odd[r].is_none() && c > NEAR * own[r];
                    *b = fs_spec::fmax(*b, if sure { -g / c } else { f64::INFINITY });
                }
            }
            (all.iter_mut().zip(worst)).for_each(|(a, b)| a.ln += b * h);
        }
        all
    }

    /// Per unknown in a group with such a row: has `Q` of the group no negative eigenvalue?
    fn groups(
        &self,
        m: &[[f64; 5]],
        own: &[f64],
        less: &[bool],
        known: &mut Known,
    ) -> Vec<Option<bool>> {
        let nu = own.len();
        let mut out = vec![None; nu];
        if !less.iter().zip(own).any(|(l, o)| *l || *o < 0.0) {
            return out;
        }
        let mut group = Union::new(nu);
        for (&(r, u), m) in self.pair.iter().zip(m) {
            if m[2] != 0.0 {
                group.join(r, u);
            }
        }
        let mut list: std::collections::BTreeMap<usize, Vec<usize>> = Default::default();
        for r in (0..nu).filter(|&r| less[r] || own[r] < 0.0) {
            list.entry(group.root(r)).or_default();
        }
        let mut place = vec![0; nu];
        for (r, place) in place.iter_mut().enumerate() {
            if let Some(l) = list.get_mut(&group.root(r)) {
                *place = l.len();
                l.push(r);
            }
        }
        let mut a: std::collections::BTreeMap<usize, Vec<f64>> = (list.iter())
            .filter(|(_, l)| l.len() <= GROUP && l.iter().all(|&r| own[r] > 0.0))
            .map(|(&g, l)| (g, vec![0.0; l.len() * l.len()]))
            .collect();
        for (&(r, u), m) in self.pair.iter().zip(m).filter(|(_, m)| m[2] != 0.0) {
            let g = group.root(r);
            if let Some(a) = a.get_mut(&g) {
                let (n, v) = (list[&g].len(), m[2] / (own[r] * own[u]).sqrt());
                a[place[r] * n + place[u]] = v;
                a[place[u] * n + place[r]] = v;
            }
        }
        for (g, l) in list {
            // (with a row of plain capacitors below 0 it is not rounding)
            let plain = |r: &usize| less[*r] && !self.branch[*r];
            let ok = a.remove(&g).is_some_and(|a| {
                if let Some((old, ok)) = known.get(&g)
                    && *old == a
                {
                    return *ok;
                }
                let n = l.len();
                let tol = if l.iter().any(plain) {
                    0.0
                } else {
                    NEAR * n as f64
                };
                let ok = positive(a.clone(), n, tol);
                known.insert(g, (a, ok));
                ok
            });
            l.iter().for_each(|&r| out[r] = Some(ok));
        }
        out
    }

    /// Does the circuit take power from every motion within the span of `lost`? `x`: the unknowns per charge,
    /// `[unknown][charge]`, at a sample with the conductances `g` of the slots; `lost`: charges as columns
    /// `[direction][charge]`. With a stored energy that is not negative none of them can grow.
    pub fn takes<E: Engine>(
        &self,
        hb: &Hb<'_, E>,
        of: &Peeled,
        g: &[f64],
        x: &[f64],
        lost: &[Vec<f64>],
    ) -> bool {
        let (r, k) = (lost[0].len(), lost.len());
        let mut on = vec![usize::MAX; hb.p.n];
        of.rows.iter().enumerate().for_each(|(i, &u)| on[u] = i);
        // the unknowns of each direction, and the sizes before anything cancels
        let mut v = vec![0.0; of.rows.len() * k];
        let mut size = v.clone();
        for (i, &u) in of.rows.iter().enumerate() {
            let x = &x[u * r..][..r];
            for (j, l) in lost.iter().enumerate() {
                v[i * k + j] = dot(x, l);
                size[i * k + j] = x.iter().zip(l).map(|(x, l)| (x * l).abs()).sum();
            }
        }
        let mut w = vec![0.0; v.len()];
        let mut top = vec![0.0; k];
        for (&(a, b), m) in self.pair.iter().zip(self.pairs(hb, g, &hb.c)) {
            let s = m[0] + m[1];
            let (a, b) = (on[a], on[b]);
            if s == 0.0 || a == usize::MAX || b == usize::MAX {
                continue;
            }
            for j in 0..k {
                w[a * k + j] += 0.5 * s * v[b * k + j];
                w[b * k + j] += 0.5 * s * v[a * k + j];
                top[j] += s.abs() * size[a * k + j] * size[b * k + j];
            }
        }
        let mut a = vec![0.0; k * k];
        for (v, w) in v.chunks_exact(k).zip(w.chunks_exact(k)) {
            for (a, v) in a.chunks_exact_mut(k).zip(v) {
                a.iter_mut().zip(w).for_each(|(a, w)| *a += v * w);
            }
        }
        for i in 0..k {
            for j in 0..k {
                let s = (top[i] * top[j]).sqrt();
                if s > 0.0 {
                    a[i * k + j] /= s;
                }
            }
        }
        positive(a, k, POWER * (k + r) as f64)
    }
}

/// `k` orthonormal directions of the range of `1 - p`.
pub(super) fn outside(p: &[f64], r: usize, k: usize) -> Option<Vec<Vec<f64>>> {
    let cols = (0..r)
        .map(|c| {
            (0..r)
                .map(|i| f64::from(u8::from(i == c)) - p[i * r + c])
                .collect()
        })
        .collect();
    let mut q = span(cols, r, 1e-9).0;
    q.truncate(k);
    (q.len() == k).then_some(q)
}

#[cfg(test)]
mod tests {
    use super::{positive, two_sum};

    #[test]
    fn coupled_coils() {
        let m = |k: [f64; 3]| vec![1.0, k[0], k[1], k[0], 1.0, k[2], k[1], k[2], 1.0];
        let tol = 24.0 * f64::EPSILON;
        for (k, ok) in [
            ([0.999, 0.999, 0.999], true),
            ([1.0, 1.0, 1.0], true),
            ([0.9, 0.9, 0.0], false),
            ([0.7, 0.7, 0.0], true),
            ([1.0, 1.0, 0.99], false),
            ([-0.5, -0.5, -0.5], true),
            ([-0.51, -0.51, -0.51], false),
        ] {
            assert_eq!(positive(m(k), 3, tol), ok, "{k:?}");
        }
        assert!(!positive(vec![-1e-3], 1, tol));
        assert!(!positive(vec![0.0, 1.0, 1.0, 0.0], 2, tol));
    }

    #[test]
    fn sums() {
        assert_eq!(two_sum(1.0, 1e-20), (1.0, 1e-20));
        assert_eq!(two_sum(-1e-20, 1.0), (1.0, -1e-20));
    }
}

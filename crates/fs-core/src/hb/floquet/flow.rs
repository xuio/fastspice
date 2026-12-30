//! The flow of a small deviation over one period for circuits with few states: a product of matrix
//! exponentials, one per sample.
//!
//! With the charges and fluxes `y = C x` the deviation obeys `y' = B(t) y`. Over the time `h` of a
//! sample it goes through `exp(h B_i)`, the exponential midpoint rule (second-order Magnus method:
//! Blanes, Casas, Oteo, Ros, "The Magnus expansion and some of its applications", Physics Reports
//! 470, 2009). It is exact for a constant circuit whatever `h` is. For a periodic one a motion that is
//! fast against the samples keeps its full growth or decay, which every rational step rule (the
//! trapezoidal rule among them) squeezes towards a factor -1 or 0; what is left is the error of the
//! sampling itself, and that is seen by comparing two grids.
//!
//! `B` comes from the sparse factors of `A = G + 2/s C` with a free time `s`: `E = -2 G A^-1` on the
//! charges has the eigenvalue `e = z s w`, `w = 1 + e/2 = 1 / (1 - z s/2)`, for each exponent `z`, without a
//! cancellation for slow ones. `w = 0` belongs to charges that are no states (a capacitor at a
//! voltage source); they are split off by the spectral projector, and with them what decays within a
//! sample far faster than all the rest moves. `s` is set by the fastest exponent that is left.
//! Nothing that grows may hide in what is split off. Either the circuit takes power from every such
//! motion (`power.rs`), or its exponents are counted with a time that is short against all of them,
//! or each is read; what stays open is said.
//!
//! The exponential: Pade (3, 3) and squaring (Moler, Van Loan, "Nineteen dubious ways to compute the
//! exponential of a matrix, twenty-five years later", SIAM Review 45, 2003), with `P - I` in place of
//! `P`, so slow exponents keep their digits beside fast ones. Sizes are kept as logarithms.

use std::cell::RefCell;
use std::rc::Rc;

use fs_lu::C64;

use super::super::Hb;
use super::super::dense::dot;
use super::power::{Power, outside};
use super::{
    FAST, LANES, Peeled, Period, Samples, Vector, eigenvalues, largest, ln, size, strongest, vector,
};
use crate::engine::Engine;

/// `|z s|` of the fastest exponent at most.
const REACH: f64 = 100.0;
/// Growth within one step that is not looked at for a pole.
const MILD: f64 = 1e-3;
/// An exponent is read from a free time with `|z| <= SIGHT 2/s`.
const SIGHT: f64 = 1e3;
/// `|w|` between what is followed (0.02 and more) and what is gone (1.6e-4 and less).
const GAP: f64 = 1.8e-3;
/// `-Re z h` from which on a motion is gone after a sample (2e-22).
const DEAD: f64 = 50.0;
/// Rounding of `w` at the shortest free time.
const NOTHING: f64 = 1e-9;
/// The same for a charge that acts on no other and back: its exponent is known to 1e-9.
const ALONE: f64 = 1e-6;
/// Samples times cubed states whose exponents are read to judge a growth.
const EIGEN: usize = 1 << 26;
/// Numbers stored for the steps of a period at most (128 MB).
const MAX_STEPS: usize = 1 << 24;
/// Norm of one Pade step: relative error of an exponent below 1e-8, none in its real part for an
/// oscillation without growth.
const PADE: f64 = 0.25;

/// What one grid says.
pub(super) struct Look {
    /// `ln |mu|` of the multiplier farthest out.
    pub ln: f64,
    /// The same with what rounding could hide: a deviation that grows a lot before it decays covers
    /// a slower one.
    pub above: f64,
    /// `ln` of the most a deviation grows on the way, over the end of the period.
    pub hides: f64,
    /// `ln |mu|` stands clear of the rounding.
    pub clear: bool,
    /// An exponent goes through infinity ([`pole`]).
    pub pole: bool,
    /// The flow over the period up to a factor.
    whole: Vec<f64>,
    steps: Vec<Step>,
    frame: Frame,
}

struct Step {
    /// `exp(h B)`.
    exp: Scaled,
    /// `ln` of the most that was split off as gone, in units of the rounding of a product.
    lost: f64,
    /// `s B` and `1/s`.
    z: Vec<f64>,
    free: f64,
}

/// `(P, ln)`: the matrix is `P e^ln`.
type Scaled = (Vec<f64>, f64);

/// Coordinates of the charges a part of the circuit can have.
pub(super) struct Frame {
    part: Peeled,
    /// All charges of the part, not a block of them.
    all: bool,
    /// Its energy is never negative.
    stores: bool,
    /// Its rows, as positions in the rows with charge.
    own: Vec<usize>,
    q: Vec<Vec<f64>>,
    /// The row where a vector of `q` is a unit vector.
    unit: Vec<Option<usize>>,
    scale: Vec<f64>,
}

/// The conductance matrix on the rows with charge.
struct Conductance {
    /// Position of the row, column.
    at: Vec<(usize, usize)>,
    g: Vec<f64>,
    /// Nonlinear entries that add to one of them.
    moving: Vec<(usize, usize)>,
}

impl Conductance {
    fn new<E: Engine>(hb: &Hb<'_, E>, rows: &[usize]) -> Conductance {
        let mut of = vec![usize::MAX; hb.p.n];
        rows.iter().enumerate().for_each(|(i, &r)| of[r] = i);
        let mut seen = vec![usize::MAX; hb.g.len()];
        let mut used = vec![false; hb.g.len()];
        hb.entries.iter().for_each(|e| used[e.slot] = true);
        let mut me = Conductance {
            at: Vec::new(),
            g: Vec::new(),
            moving: Vec::new(),
        };
        for k in &hb.p.contribs {
            if let super::Target::Mat(r, u) = k.target {
                let (s, r) = (k.index as usize, of[r as usize - 1]);
                if seen[s] == usize::MAX && r != usize::MAX && (used[s] || hb.g[s] != 0.0) {
                    seen[s] = me.at.len();
                    me.at.push((r, u as usize - 1));
                    me.g.push(hb.g[s]);
                }
            }
        }
        me.moving = (hb.entries.iter().enumerate())
            .filter(|(_, e)| seen[e.slot] != usize::MAX)
            .map(|(i, e)| (seen[e.slot], i))
            .collect();
        me
    }

    fn sample(&self, g: &[Vec<f64>], j: usize) -> Vec<f64> {
        let mut v = self.g.clone();
        self.moving.iter().for_each(|&(at, e)| v[at] += g[e][j]);
        v
    }
}

/// `R` rows of `a` from row `i` on times `C` columns of `b` from column `j` on: sums in registers.
#[inline(always)]
fn tile<const R: usize, const C: usize>(
    (a, b, o): (&[f64], &[f64], &mut [f64]),
    n: usize,
    (i, j): (usize, usize),
) {
    let mut sum = [[0.0; C]; R];
    let row: [&[f64]; R] = std::array::from_fn(|r| &a[(i + r) * n..][..n]);
    for (k, b) in b.chunks_exact(n).enumerate() {
        let b: &[f64; C] = b[j..j + C].try_into().unwrap();
        for (sum, row) in sum.iter_mut().zip(&row) {
            for (s, b) in sum.iter_mut().zip(b) {
                *s += row[k] * b;
            }
        }
    }
    for (r, sum) in sum.iter().enumerate() {
        o[(i + r) * n + j..][..C].copy_from_slice(sum);
    }
}

/// `a b` of square matrices by rows, plain sums in one order.
fn times(a: &[f64], b: &[f64], n: usize) -> Vec<f64> {
    fn rows<const R: usize>(a: &[f64], b: &[f64], o: &mut [f64], n: usize, i: usize) {
        let mut j = 0;
        while j + 8 <= n {
            tile::<R, 8>((a, b, o), n, (i, j));
            j += 8;
        }
        while j + 2 <= n {
            tile::<R, 2>((a, b, o), n, (i, j));
            j += 2;
        }
        if j < n {
            tile::<R, 1>((a, b, o), n, (i, j));
        }
    }
    let mut o = vec![0.0; n * n];
    let mut i = 0;
    while i + 4 <= n {
        rows::<4>(a, b, &mut o, n, i);
        i += 4;
    }
    for i in i..n {
        rows::<1>(a, b, &mut o, n, i);
    }
    o
}

/// `b^-1 a` by rows; `None`: singular.
fn under(mut b: Vec<f64>, mut a: Vec<f64>, n: usize) -> Option<Vec<f64>> {
    let take = |to: &mut [f64], f: f64, from: &[f64]| {
        to.iter_mut().zip(from).for_each(|(t, v)| *t -= f * v);
    };
    for k in 0..n {
        let mut at = k;
        for i in k + 1..n {
            if b[i * n + k].abs() > b[at * n + k].abs() {
                at = i;
            }
        }
        if at != k {
            for m in [&mut a, &mut b] {
                let (x, y) = m.split_at_mut(at * n);
                x[k * n..k * n + n].swap_with_slice(&mut y[..n]);
            }
        }
        let d = 1.0 / b[k * n + k];
        if !d.is_finite() {
            return None;
        }
        let (b0, b1) = b.split_at_mut(k * n + n);
        let (a0, a1) = a.split_at_mut(k * n + n);
        for (b1, a1) in b1.chunks_exact_mut(n).zip(a1.chunks_exact_mut(n)) {
            let f = b1[k] * d;
            if f != 0.0 {
                take(&mut b1[k + 1..], f, &b0[k * n + k + 1..]);
                take(a1, f, &a0[k * n..]);
            }
        }
    }
    for k in (0..n).rev() {
        let (a0, a1) = a.split_at_mut(k * n + n);
        let row = &mut a0[k * n..];
        for (j, a1) in (k + 1..n).zip(a1.chunks_exact(n)) {
            take(row, b[k * n + j], a1);
        }
        let d = 1.0 / b[k * n + k];
        row.iter_mut().for_each(|a| *a *= d);
    }
    a.iter().all(|a| a.is_finite()).then_some(a)
}

/// `ln` of the spectral radius of `M e^base`: `ln |M^k| / k` for k = 2, 4, 8 ... (Gelfand's formula). It is off by
/// `ln c / k`, `c` the most a deviation grows before the period's own factor takes over, up to 1e30:
/// `k` goes on until that is small beside the distance to the limit. Values that stand still
/// are no sign: a transient grows as evenly at first.
///
/// `c` can be far more, up to the norm to the power of the size: a circuit that only passes on what
/// comes in from outside has a large norm and no growth at all.
fn radius(mut m: Vec<f64>, base: f64, n: usize) -> f64 {
    let (mut sum, mut k) = (0.0, 1.0);
    let first = ln(norm(&m, n));
    loop {
        let a = norm(&m, n);
        if a == 0.0 {
            return f64::NEG_INFINITY;
        }
        m.iter_mut().for_each(|m| *m /= a);
        sum += ln(a);
        let now = base + sum / k;
        let transient = 100.0 * n as f64 * fs_spec::fmax(first + base - now, 0.0);
        if k > 1e13 || k * (now - super::LIMIT).abs() > fs_spec::fmax(1e5, transient) && k > 1.0 {
            return now;
        }
        m = times(&m, &m, n);
        (sum, k) = (2.0 * sum, 2.0 * k);
    }
}

fn norm(a: &[f64], n: usize) -> f64 {
    (a.chunks_exact(n))
        .map(|r| r.iter().fold(0.0, |s, a| s + a.abs()))
        .fold(0.0, fs_spec::fmax)
}

fn trace(a: &[f64], n: usize) -> f64 {
    (0..n).map(|i| a[i * n + i]).sum()
}

fn plus_one(mut a: Vec<f64>, n: usize, one: f64) -> Vec<f64> {
    (0..n).for_each(|i| a[i * n + i] += one);
    a
}

/// `exp(f z)` with `one` for the identity on the states.
fn exp(z: &[f64], one: &Option<Vec<f64>>, f: f64, n: usize) -> Option<Scaled> {
    let all = norm(z, n) * f;
    if !all.is_finite() {
        return None;
    }
    let (mut k, mut f) = (0, f);
    let mut left = all;
    while left > PADE {
        (k, f, left) = (k + 1, 0.5 * f, 0.5 * left);
    }
    let x: Vec<f64> = z.iter().map(|z| z * f).collect();
    let x2 = times(&x, &x, n);
    let x3 = times(&x2, &x, n);
    let num = x.iter().zip(&x3).map(|(x, y)| x + y / 60.0).collect();
    let den = (x.iter().zip(&x2).zip(&x3))
        .map(|((x, y), z)| -0.5 * x + 0.1 * y - z / 120.0)
        .collect();
    // P - 1 as long as it is no large number
    let mut e = under(plus_one(den, n, 1.0), num, n)?;
    let mut whole: Option<f64> = None;
    let sum = |e: Vec<f64>| match one {
        None => plus_one(e, n, 1.0),
        Some(p) => e.iter().zip(p).map(|(e, p)| e + p).collect(),
    };
    for _ in 0..k {
        let q = times(&e, &e, n);
        if let Some(l) = &mut whole {
            let s = norm(&q, n);
            *l *= 2.0;
            e = q;
            if s > 0.0 {
                *l += ln(s);
                e.iter_mut().for_each(|e| *e /= s);
            }
        } else {
            e.iter_mut().zip(&q).for_each(|(e, q)| *e = 2.0 * *e + q);
            // from here on relative to its own size: beside 1 a decay ends at the rounding
            let p = sum(e.clone());
            let s = norm(&p, n);
            if !(0.1..=1e60).contains(&s) {
                whole = Some(if s > 0.0 { ln(s) } else { 0.0 });
                e = p;
                if s > 0.0 {
                    e.iter_mut().for_each(|e| *e /= s);
                }
            }
        }
    }
    Some(match whole {
        Some(l) => (e, l),
        None => (sum(e), 0.0),
    })
}

/// `ln(e^a + e^b)`.
fn both(a: f64, b: f64) -> f64 {
    let (a, b) = (fs_spec::fmax(a, b), fs_spec::fmin(a, b));
    if b == f64::NEG_INFINITY {
        return a;
    }
    a + ln(1.0 + fs_libm::exp(b - a))
}

/// `ln` of the rounding of a product of two matrices, relative to their norms.
fn rounding(n: usize) -> f64 {
    ln(8.0 * f64::EPSILON * n as f64)
}

/// The product of the steps one after the other: per step `ln` of its norm so far, what rounding adds
/// included, then the product and its `ln`. `back`: from the last step on, each from the right.
///
/// A product can be 0 although no step is: what is small beside the largest entry of one step falls
/// out of the numbers, and the next step takes the rest. From there on it is not known, only
/// bounded: by the rounding at that place times the norm of what follows.
fn chain(steps: &[Step], n: usize, back: bool) -> (Vec<f64>, Vec<f64>, f64, bool) {
    let unit = || plus_one(vec![0.0; n * n], n, 1.0);
    let (mut m, mut size, mut lost) = (unit(), 0.0, false);
    let mut so_far = Vec::with_capacity(steps.len());
    for i in 0..steps.len() {
        let s = &steps[if back { steps.len() - 1 - i } else { i }];
        so_far.push(size);
        let (p, l) = &s.exp;
        let next = if back {
            times(&m, p, n)
        } else {
            times(p, &m, n)
        };
        let a = norm(&next, n);
        if a > 0.0 {
            m = next;
            m.iter_mut().for_each(|m| *m /= a);
            size += l + ln(a);
        } else {
            (m, lost) = (unit(), true);
            size += s.norm(n) + rounding(n);
        }
    }
    (so_far, m, size, lost)
}

/// Does an exponent go through infinity and come back with the other sign? A coil in series with
/// a conductance that changes its sign does that, and a capacitor beside such a resistance: the
/// circuit has no solution there, and the growth over the period no limit with finer grids.
///
/// `up`: the sum of the growing exponents per sample, times its length. The losses are not in it, as
/// a fast one would hide the rest, and two alike add up. Beside a pole it is `c/x` at the last sample,
/// `x` steps away with `0 < x <= 1`, `c/(1 + x)` and `c/(2 + x)` before that, and without it behind; or
/// the same backwards. So the last rise is at least half of the drop, and the one before at most a
/// third of it, on every grid; a finite exponent becomes less from grid to grid.
fn pole(up: &[f64]) -> bool {
    let n = up.len();
    n >= 4
        && (0..n).any(|i| {
            let a: [f64; 4] = std::array::from_fn(|k| up[(i + k) % n]);
            let falls = |[a, b, c, d]: [f64; 4]| {
                let (first, last, drop) = (b - a, c - b, c - d);
                drop > 10.0 * MILD
                    && last > 0.45 * drop
                    && first < 0.4 * last
                    && first > -0.1 * last
            };
            falls(a) || falls([a[3], a[2], a[1], a[0]])
        })
}

/// Is a change of the sign of `det(G + s C)` along the period, `s` above all exponents? It is that of
/// `c` in `c (s - z1) (s - z2) ...`, and `c = 0` is where one of them is infinite ([`pole`]).
pub fn turns(per: &Period) -> bool {
    (1..per.lu.len()).any(|i| per.sign(i) != per.sign(0))
}

/// The strongly connected components of a graph, `on[to * n + from]`: from each node all it reaches,
/// both ways (Warshall 1962; few nodes).
fn circles(on: &[bool], n: usize) -> Vec<Vec<usize>> {
    let words = n.div_ceil(64);
    let mut reach = vec![0u64; n * words];
    for to in 0..n {
        for from in (0..n).filter(|&from| on[to * n + from]) {
            reach[from * words + to / 64] |= 1 << (to % 64);
        }
    }
    let has = |reach: &[u64], a: usize, b: usize| reach[a * words + b / 64] >> (b % 64) & 1 == 1;
    for k in 0..n {
        let row = reach[k * words..][..words].to_vec();
        for a in (0..n).filter(|&a| a != k) {
            if has(&reach, a, k) {
                let to = &mut reach[a * words..][..words];
                to.iter_mut().zip(&row).for_each(|(t, r)| *t |= r);
            }
        }
    }
    let mut done = vec![false; n];
    let mut out = Vec::new();
    for a in 0..n {
        if done[a] {
            continue;
        }
        let same = |b: &usize| *b == a || has(&reach, a, *b) && has(&reach, *b, a);
        let list: Vec<usize> = (a..n).filter(same).collect();
        list.iter().for_each(|&b| done[b] = true);
        out.push(list);
    }
    out
}

impl Step {
    /// `ln` of its norm, what was split off included.
    fn norm(&self, n: usize) -> f64 {
        both(self.exp.1 + ln(norm(&self.exp.0, n)), self.lost)
    }
}

impl Frame {
    /// The vectors of `basis` that belong to `part`.
    fn new(
        per: &Period,
        basis: &[Vector],
        lead: &[Vec<usize>],
        part: &Peeled,
        stores: bool,
    ) -> Frame {
        let own: Vec<usize> = (part.rows.iter())
            .filter_map(|r| per.rows.binary_search(r).ok())
            .collect();
        let q: Vec<Vec<f64>> = (own.iter().flat_map(|&k| &lead[k]))
            .map(|&b| {
                let mut q = vec![0.0; own.len()];
                for (at, v) in basis[b].at.iter().zip(&basis[b].v) {
                    // (a group of coupled charges is in one part)
                    if let Ok(k) = own.binary_search(at) {
                        q[k] = *v;
                    }
                }
                q
            })
            .collect();
        let unit = (q.iter())
            .map(|q| {
                let at = q.iter().position(|v| *v != 0.0)?;
                (q[at] == 1.0 && q[at + 1..].iter().all(|v| *v == 0.0)).then_some(at)
            })
            .collect();
        Frame {
            part: part.clone(),
            all: true,
            stores,
            q,
            unit,
            scale: own.iter().map(|&k| per.scale[k]).collect(),
            own,
        }
    }

    pub fn states(&self) -> usize {
        self.q.len()
    }

    /// Some of its charges alone.
    fn some(&self, list: &[usize]) -> Frame {
        Frame {
            part: self.part.clone(),
            all: false,
            stores: self.stores,
            own: self.own.clone(),
            q: list.iter().map(|&i| self.q[i].clone()).collect(),
            unit: list.iter().map(|&i| self.unit[i]).collect(),
            scale: self.scale.clone(),
        }
    }

    /// `E` at sample `i` of `per`, and the unknowns per charge, `[unknown][charge]`.
    fn rate(&self, per: &Period, i: usize, g: &Conductance, now: &[f64]) -> (Vec<f64>, Vec<f64>) {
        let r = self.q.len();
        let mut a = vec![0.0; r * r];
        let mut unk = vec![0.0; per.n * r];
        let mut work = per.work::<LANES>();
        let mut y = vec![[0.0; LANES]; per.n];
        let mut all = vec![[0.0; LANES]; per.rows.len()];
        let mut o = vec![0.0; self.own.len()];
        for (c, q) in self.q.chunks(LANES).enumerate() {
            for (k, (&at, s)) in self.own.iter().zip(&self.scale).enumerate() {
                y[per.rows[at]] = std::array::from_fn(|l| q.get(l).map_or(0.0, |q| q[k] / s));
            }
            per.solve(i, &y, &mut work);
            for (u, x) in unk.chunks_exact_mut(r).zip(&work.x) {
                u[c * LANES..].iter_mut().zip(x).for_each(|(u, x)| *u = *x);
            }
            all.iter_mut().for_each(|o| *o = [0.0; LANES]);
            for (&(row, col), g) in g.at.iter().zip(now) {
                for (o, x) in all[row].iter_mut().zip(&work.x[col]) {
                    *o -= 2.0 * g * x;
                }
            }
            for l in 0..q.len() {
                for (o, (&at, s)) in o.iter_mut().zip(self.own.iter().zip(&self.scale)) {
                    *o = all[at][l] * s;
                }
                for (k, (q, unit)) in self.q.iter().zip(&self.unit).enumerate() {
                    a[k * r + c * LANES + l] = match unit {
                        Some(u) => o[*u],
                        None => dot(q, &o),
                    };
                }
            }
        }
        (a, unk)
    }
}

/// No exponent is far above this rate: conductance over capacitance, resistance over inductance and
/// the resonance of the smallest of both, with the largest gain of a controlled source.
fn fastest<E: Engine>(hb: &Hb<'_, E>, s: Samples<'_>) -> f64 {
    let node = |u: u32| {
        let k = &hb.p.unk_kind[u as usize];
        matches!(k, fs_ir::UnknownKind::Node | fs_ir::UnknownKind::Internal)
    };
    let (mut most, mut least) = ([0.0; 2], [f64::INFINITY; 2]);
    let mut gain = 1.0;
    let mut small = [f64::INFINITY; 2];
    let mut see = |(r, c): (u32, u32), g: f64, q: f64| {
        let (g, q, k) = (g.abs(), q.abs(), usize::from(!node(r)));
        if g > 0.0 && node(r) == node(c) {
            most[k] = fs_spec::fmax(most[k], g);
            least[k] = fs_spec::fmin(least[k], g);
        } else {
            gain = fs_spec::fmax(gain, g);
        }
        if q > 0.0 {
            small[k] = fs_spec::fmin(small[k], q);
        }
    };
    for (at, &rc) in
        hb.p.slot_rc
            .iter()
            .enumerate()
            .filter(|(_, rc)| rc.0 > 0 && rc.1 > 0)
    {
        see(rc, hb.g[at], hb.c[at]);
    }
    for (e, (g, c)) in hb.entries.iter().zip(s.0.iter().zip(s.1)) {
        let (g0, c0, rc) = (hb.g[e.slot], hb.c[e.slot], hb.p.slot_rc[e.slot]);
        g.iter().zip(c).for_each(|(g, c)| see(rc, g0 + g, c0 + c));
    }
    let g = fs_spec::fmax(most[0], 1.0 / least[1]);
    let r = fs_spec::fmax(most[1], 1.0 / least[0]);
    let mut top = 0.0;
    for v in [
        g / small[0],
        r / small[1],
        1.0 / (small[0] * small[1]).sqrt(),
    ] {
        if v.is_finite() {
            top = fs_spec::fmax(top, v);
        }
    }
    fs_spec::fmin(top * gain, 1e40)
}

/// The circuit along one grid of samples.
pub(super) struct Flow<'a, 'b, E: Engine> {
    hb: &'a Hb<'b, E>,
    t: f64,
    s: Samples<'a>,
    /// Which samples.
    at: Vec<usize>,
    whole: &'a Peeled,
    power: &'a Power,
    basis: Vec<Vector>,
    /// The vectors of `basis` that begin at a row with charge.
    lead: Vec<Vec<usize>>,
    /// Rows whose number of states is in doubt.
    doubt: Vec<bool>,
    g: Conductance,
    /// [`fastest`]
    cap: f64,
    /// Factors in use: `2/s`, the sample or `usize::MAX` for all of them.
    held: RefCell<Vec<(u64, usize, Rc<Period>)>>,
}

impl<'a, 'b, E: Engine> Flow<'a, 'b, E> {
    pub fn new(
        hb: &'a Hb<'b, E>,
        t: f64,
        s: Samples<'a>,
        n: usize,
        (whole, power): (&'a Peeled, &'a Power),
    ) -> Result<Self, String> {
        let at: Vec<usize> = (0..n).collect();
        let two = 2.0 / (t / n as f64);
        let per = Period::new(hb, t, s, &at, two, whole)?;
        let (basis, mut doubt) = per.basis();
        let mut lead = vec![Vec::new(); per.rows.len()];
        let mut size = vec![0; per.rows.len()];
        for (i, q) in basis.iter().enumerate() {
            lead[q.at[0]].push(i);
            size[q.at[0]] += 1;
        }
        // a capacitor out of a group with a constraint, too small to be seen beside the others
        let caps = &hb.p.caps;
        let mut of = vec![usize::MAX; hb.p.n_unk];
        for q in basis.iter().filter(|q| q.at.len() > 1) {
            q.at.iter().for_each(|&k| of[per.rows[k] + 1] = q.at[0]);
        }
        for k in (0..caps.c.len()).filter(|&k| caps.c[k] != 0.0) {
            let (a, b) = (of[caps.a[k] as usize], of[caps.b[k] as usize]);
            if a != b {
                for g in [a, b].into_iter().filter(|g| *g != usize::MAX) {
                    doubt[g] = true;
                }
            }
        }
        Ok(Flow {
            hb,
            t,
            s,
            whole,
            power,
            lead,
            doubt,
            basis,
            g: Conductance::new(hb, &per.rows),
            cap: fastest(hb, s),
            held: RefCell::new(vec![(two.to_bits(), usize::MAX, Rc::new(per))]),
            at,
        })
    }

    pub fn steps(&self) -> usize {
        self.at.len()
    }

    /// Is the number of states of this part in doubt?
    pub fn doubt(&self, frame: &Frame) -> bool {
        frame.own.iter().any(|&k| self.doubt[k])
    }

    pub fn fastest(&self) -> f64 {
        self.cap
    }

    /// Time of a sample.
    fn h(&self) -> f64 {
        self.t / self.at.len() as f64
    }

    pub fn frame(&self, part: &Peeled, stores: bool) -> Result<Frame, String> {
        let per = self.period(usize::MAX, 2.0 / self.h())?;
        Ok(Frame::new(&per, &self.basis, &self.lead, part, stores))
    }

    /// The charges in blocks that act on each other in one direction only, over the whole period.
    /// Ordered by them the flow is block triangular, so its multipliers are those of the blocks, and
    /// each has its own size: a block that decays does not end in the rounding of one that grows.
    pub fn blocks(&self, frame: Frame) -> Result<Vec<Frame>, String> {
        let r = frame.states();
        if r < 2 {
            return Ok(vec![frame]);
        }
        let per = self.period(usize::MAX, 2.0 / self.h())?;
        let mut on = vec![false; r * r];
        for (i, &j) in self.at.iter().enumerate() {
            let e = frame.rate(&per, i, &self.g, &self.g.sample(self.s.0, j)).0;
            on.iter_mut().zip(&e).for_each(|(on, e)| *on |= *e != 0.0);
            if on.iter().all(|on| *on) {
                return Ok(vec![frame]);
            }
        }
        let list = circles(&on, r);
        if list.len() == 1 {
            return Ok(vec![frame]);
        }
        Ok(list.iter().map(|l| frame.some(l)).collect())
    }

    /// The factors with `2/s = two` at one sample, or at all.
    fn period(&self, one: usize, two: f64) -> Result<Rc<Period>, String> {
        let key = (two.to_bits(), one);
        if let Some(p) = (self.held.borrow().iter()).find(|p| (p.0, p.1) == key) {
            return Ok(p.2.clone());
        }
        let at = std::slice::from_ref(&one);
        let at = if one == usize::MAX { &self.at } else { at };
        let per = Period::new(self.hb, self.t, self.s, at, two, self.whole)?;
        let per = Rc::new(per);
        let mut held = self.held.borrow_mut();
        // two of the large ones, some of the small ones
        let most = if one == usize::MAX { 2 } else { 32 };
        let same = |p: &(u64, usize, Rc<Period>)| (p.1 == usize::MAX) == (one == usize::MAX);
        if held.iter().filter(|p| same(p)).count() >= most {
            let old = held.iter().position(same);
            old.map(|i| held.remove(i));
        }
        held.push((key.0, key.1, per.clone()));
        Ok(per)
    }

    /// The finite exponents in 1/s at sample `j`: from longer to shorter free times, each shows
    /// those within its sight. `false`: there may be faster ones, as the circuit cannot be solved with
    /// a shorter time (nodes that only hang on coils are lost beside the capacitances).
    fn exponents(&self, frame: &Frame, j: usize) -> Result<(Vec<C64>, bool), String> {
        let r = frame.states();
        let now = self.g.sample(self.s.0, j);
        let mut two = 2.0 / self.h();
        let mut z: Vec<C64> = Vec::new();
        let mut from = 0.0;
        while z.len() < r {
            let per = match self.period(j, two) {
                Err(_) if from > 0.0 => return Ok((z, false)),
                per => per?,
            };
            let e = frame.rate(&per, 0, &self.g, &now).0;
            super::finite(&e)?;
            let last = two > SIGHT * self.cap;
            let to = if from == 0.0 {
                SIGHT * two
            } else {
                from * SIGHT
            };
            for e in eigenvalues(&e, r)? {
                let w = C64::new(1.0 + 0.5 * e.re, 0.5 * e.im);
                if size(w) * SIGHT < 0.5 {
                    if last && size(w) > NOTHING {
                        return Err("whether some charge is a state of its own is not clear".into());
                    }
                    continue;
                }
                let v = super::div(C64::new(0.5 * two * e.re, 0.5 * two * e.im), w);
                if (from == 0.0 || size(v) > from) && size(v) <= to {
                    z.push(v);
                }
            }
            if last {
                break;
            }
            (from, two) = (to, two * SIGHT);
        }
        Ok((z, true))
    }

    /// `2/s` for a sample: the fastest exponent that has to be followed.
    fn reach(&self, z: &[C64]) -> f64 {
        let h = self.h();
        let mut z: Vec<(f64, bool)> = (z.iter()).map(|z| (size(*z), z.re * h < -DEAD)).collect();
        z.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
        let live = z.iter().rposition(|z| !z.1);
        let mut fast = live.map_or(0.0, |i| z[i].0);
        for (z, _) in &z[live.map_or(0, |i| i + 1)..] {
            // no gap: it is followed too
            if *z > 1e3 * fs_spec::fmax(fast, 1.0 / h) {
                break;
            }
            fast = *z;
        }
        // a ladder, so that parts share the factors
        let mut two = 2.0 / h;
        while two < 2.0 / REACH * fast {
            two *= 8.0;
        }
        two
    }

    /// `s B` from `E` and the projector on what is followed (`None`: all).
    fn generator(e: Vec<f64>, r: usize) -> Option<(Vec<f64>, Option<Vec<f64>>)> {
        let w = plus_one(e.iter().map(|e| 0.5 * e).collect(), r, 1.0);
        let w2 = times(&w, &w, r);
        // w^2 / (w^2 + d^2) is 1 or 0 up to little, p <- 3 p^2 - 2 p^3 takes that away
        let mut p = under(plus_one(w2.clone(), r, GAP * GAP), w2, r)?;
        for k in 0.. {
            let q = times(&p, &p, r);
            let off = (p.iter().zip(&q)).fold(0.0, |m, (p, q)| fs_spec::fmax(m, (p - q).abs()));
            if off <= 1e-13 * fs_spec::fmax(1.0, norm(&p, r)) || k == 8 {
                if off > 1e-6 {
                    return None;
                }
                break;
            }
            let c = times(&q, &p, r);
            p = q.iter().zip(&c).map(|(q, c)| 3.0 * q - 2.0 * c).collect();
        }
        let n = trace(&p, r).round();
        if !(0.0..=r as f64).contains(&n) {
            return None;
        }
        let n = n as usize;
        if n == r {
            return Some((under(w, e, r)?, None));
        }
        let kept = times(&w, &p, r);
        let den = kept.iter().zip(&p).map(|(w, p)| w - p).collect();
        let z = times(&under(plus_one(den, r, 1.0), e, r)?, &p, r);
        Some((z, Some(p)))
    }

    /// `2/s` for the first try: without eigenvalues if nothing has to be split off.
    fn start(&self, frame: &Frame) -> Result<f64, String> {
        let n = self.at.len();
        let r = frame.states();
        let few = if n == 1 { 1 } else { 3 };
        let mut two = 2.0 / self.h();
        // far more than the slow motions of a period can stand beside
        while two * self.t < 1e7 {
            let per = self.period(self.at[0], two)?;
            let e = frame
                .rate(&per, 0, &self.g, &self.g.sample(self.s.0, self.at[0]))
                .0;
            super::finite(&e)?;
            if Self::generator(e, r).is_some_and(|b| b.1.is_none()) {
                return Ok(two);
            }
            two *= 512.0;
        }
        // the fastest exponent at some samples; the others tell when they have a faster one
        let mut two = 0.0;
        for i in 0..few {
            let z = self.exponents(frame, self.at[i * n / few])?.0;
            two = fs_spec::fmax(two, self.reach(&z));
        }
        Ok(two)
    }

    /// Can nothing grow in what `p` leaves out at sample `j`? `x`: the unknowns per charge there.
    fn takes(&self, frame: &Frame, j: usize, x: &[f64], p: &[f64], kept: usize) -> bool {
        let r = frame.states();
        // (a block alone does not have the motions of the whole)
        if !frame.stores || !frame.all {
            return false;
        }
        let Some(lost) = outside(p, r, r - kept) else {
            return false;
        };
        let mut g = self.hb.g.clone();
        for (e, v) in self.hb.entries.iter().zip(self.s.0) {
            g[e.slot] += v[j];
        }
        self.power.takes(self.hb, &frame.part, &g, x, &lost)
    }

    /// How many exponents sample `j` has that are finite, `None`: not clear. Two free times have to
    /// give the same number: what rounding makes of a circuit that is nearly singular differs.
    fn finite(&self, frame: &Frame, j: usize) -> Result<Option<usize>, String> {
        let r = frame.states();
        let g = self.g.sample(self.s.0, j);
        let mut count = None;
        for more in [1.0, 5.3] {
            let Ok(per) = self.period(j, more * SIGHT * self.cap) else {
                return Ok(None);
            };
            let e = frame.rate(&per, 0, &self.g, &g).0;
            super::finite(&e)?;
            // `w` is 1 for each of them and 0 for a constraint
            let n = r as f64 + 0.5 * trace(&e, r);
            let whole = n.round();
            if (n - whole).abs() >= 0.3 || !(0.0..=r as f64).contains(&whole) {
                return Ok(None);
            }
            let whole = whole as usize;
            if count.is_some_and(|c| c != whole) {
                return Ok(None);
            }
            count = Some(whole);
        }
        Ok(count)
    }

    /// `2/s` above every finite exponent.
    pub fn top(&self) -> f64 {
        SIGHT * self.cap
    }

    /// All steps of the period. `finer`: another free time, for a second opinion about rounding.
    pub fn look(&self, frame: Frame, finer: f64) -> Result<Look, String> {
        let n = self.at.len();
        let h = self.h();
        let r = frame.states();
        let mut look = Look {
            ln: f64::NEG_INFINITY,
            above: f64::NEG_INFINITY,
            hides: 0.0,
            clear: true,
            pole: false,
            whole: Vec::new(),
            steps: Vec::new(),
            frame,
        };
        if r == 0 {
            return Ok(look);
        }
        if 2 * n * r * r > MAX_STEPS {
            return Err(format!("too large ({r} states, {n} samples)"));
        }
        let frame = &look.frame;
        let mut two = finer * self.start(frame)?;
        let mut steps: Vec<Step> = Vec::with_capacity(n);
        let mut redo = 0;
        let mut rough = 0.0;
        let mut up = Vec::with_capacity(n);
        while steps.len() < n {
            let i = steps.len();
            let per = self.period(usize::MAX, two)?;
            let (e, x) = frame.rate(&per, i, &self.g, &self.g.sample(self.s.0, self.at[i]));
            super::finite(&e)?;
            // one state: the flow is the exponential of the sum of its exponent, nothing falls out
            let w = 1.0 + 0.5 * e[0];
            if r == 1 && w.abs() > ALONE {
                let (z, free) = (e[0] / w, 0.5 * two);
                up.push(fs_spec::fmax(free * h * z, 0.0));
                rough += (free * h * z).abs() * 8.0 * f64::EPSILON * (1.0 + 1.0 / w.abs());
                steps.push(Step {
                    exp: (vec![1.0], free * h * z),
                    lost: f64::NEG_INFINITY,
                    z: vec![z],
                    free,
                });
                continue;
            }
            if r == 1 && two <= SIGHT * self.cap {
                two *= SIGHT;
                continue;
            }
            let b = Self::generator(e, r);
            let mut want = two;
            let open = match &b {
                None => true,
                Some((_, None)) => false,
                Some((_, Some(p))) => {
                    let kept = trace(p, r).round() as usize;
                    !self.takes(frame, self.at[i], &x, p, kept)
                        && self.finite(frame, self.at[i])? != Some(kept)
                }
            };
            if open {
                let (z, all) = self.exponents(frame, self.at[i])?;
                // nothing that lasts may be split off
                let lasts = |z: &C64| z.re * h >= -DEAD && size(*z) > REACH / 2.0 * two;
                if b.is_none() || z.iter().any(lasts) {
                    want = fs_spec::fmax(finer * self.reach(&z), 8.0 * two);
                } else if !all {
                    return Err("the fastest motions of the circuit are hidden by rounding".into());
                }
            }
            if want > two {
                redo += 1;
                if redo > 12 {
                    return Err("the fastest motion of the circuit was not found".into());
                }
                // (the steps so far stay: each is right with its own free time)
                two = want;
                continue;
            }
            let (z, one) = b.unwrap();
            up.push(if 0.5 * two * h * norm(&z, r) < MILD {
                0.0
            } else {
                let z = eigenvalues(&z, r)?;
                0.5 * two * h * z.iter().map(|z| fs_spec::fmax(z.re, 0.0)).sum::<f64>()
            });
            let exp = exp(&z, &one, 0.5 * two * h, r).ok_or(super::OVERFLOW)?;
            let free = 0.5 * two;
            let lost = (one.as_ref()).map_or(f64::NEG_INFINITY, |p| {
                ln(1.0 + norm(p, r)) - DEAD - rounding(r)
            });
            steps.push(Step { exp, lost, z, free });
        }
        // the norms of the steps before and behind each one: what is rounded there grows on
        let (before, m, size_of, lost) = chain(&steps, r, false);
        let (behind, ..) = chain(&steps, r, true);
        let hides = (steps.iter().zip(&before).zip(behind.iter().rev()))
            .map(|((s, a), b)| s.norm(r) + a + b)
            .fold(f64::NEG_INFINITY, fs_spec::fmax);
        let floor = hides + rounding(r);
        if lost {
            look.ln = f64::NEG_INFINITY;
            look.above = both(floor, size_of);
        } else {
            look.ln = radius(m.clone(), size_of, r);
            // ln(|mu| + noise)
            look.above = both(look.ln, floor) + rough;
        }
        look.hides = hides;
        look.pole = pole(&up);
        look.clear = look.ln > floor + 7.0 && look.ln > 2.0 * rough;
        (look.whole, look.steps) = (m, steps);
        Ok(look)
    }

    /// The growth over the period if the circuit at each instant gives its own fastest exponent, `ln`.
    fn supply(&self, look: &Look) -> Result<f64, String> {
        let (n, r) = (look.steps.len(), look.frame.states());
        let some = (EIGEN / (r * r * r)).clamp(16, n.max(16)).min(n);
        let mut sum = 0.0;
        for k in 0..some {
            let s = &look.steps[k * n / some];
            let z = eigenvalues(&s.z, r)?;
            sum += s.free
                * z.iter()
                    .fold(f64::NEG_INFINITY, |m, z| fs_spec::fmax(m, z.re));
        }
        Ok(sum * self.t / some as f64)
    }

    /// Node that moves most and frequency of the motion a look found, and whether the grid can say
    /// so. A step takes the circuit as constant. That is right for a motion however fast it turns, as long
    /// as it follows an eigenvector of the circuit at each instant; but one that turns by more than a
    /// radian per step against them meets the changes of the circuit once per step only, and then the
    /// grid itself can pump it: near half a turn, one turn .. per step it "grows", on the next grid of
    /// twice the steps too. Such a growth counts if the circuit gives as much at each instant.
    pub fn motion(&self, look: &Look, node: &[bool]) -> Result<(usize, f64, bool), String> {
        let (n, r, frame) = (self.at.len(), look.frame.states(), &look.frame);
        let Some(mu) = largest(&eigenvalues(&look.whole, r)?) else {
            return Err("no motion".into());
        };
        let h = self.h();
        let per = self.period(usize::MAX, 2.0 / h)?;
        let turns = 2.0 * std::f64::consts::PI;
        let turn = fs_libm::atan2(mu.im, mu.re);
        let mut work = per.work::<2>();
        let mut y = vec![[0.0; 2]; per.n];
        let mut v = vector(&look.whole, r, mu);
        let mut wave = Vec::with_capacity(n);
        let mut top = vec![0.0; per.n];
        let mut fast = 0.0;
        let mut grown = 0.0;
        let mut stirred = 0.0;
        for (i, s) in look.steps.iter().enumerate() {
            for (k, (&at, s)) in frame.own.iter().zip(&frame.scale).enumerate() {
                let z = (frame.q.iter().zip(&v)).fold([0.0; 2], |a, (q, v)| {
                    [a[0] + q[k] * v.re, a[1] + q[k] * v.im]
                });
                y[per.rows[at]] = z.map(|z| z / s);
            }
            per.solve(i, &y, &mut work);
            let part = i as f64 / n as f64;
            let d = fs_libm::exp(grown - look.ln * part);
            let a = -turn * part;
            let e = C64::new(d * fs_libm::cos(a), d * fs_libm::sin(a));
            let row: Vec<C64> = (work.x.iter())
                .map(|x| super::mul(C64::new(x[0], x[1]), e))
                .collect();
            for (t, z) in top.iter_mut().zip(&row) {
                *t = fs_spec::fmax(*t, size(*z));
            }
            wave.push(row);
            let times = |m: &[f64], v: &[C64]| -> Vec<C64> {
                (m.chunks_exact(r))
                    .map(|m| {
                        (m.iter().zip(v)).fold(C64::new(0.0, 0.0), |a, (m, v)| {
                            C64::new(a.re + m * v.re, a.im + m * v.im)
                        })
                    })
                    .collect()
            };
            let b = times(&s.z, &v);
            // its size is 1
            let im = (v.iter().zip(&b)).fold(0.0, |a, (v, b)| a + (v.re * b.im - v.im * b.re));
            fast += im.abs() * s.free / n as f64;
            v = times(&s.exp.0, &v);
            let a = (v.iter().fold(0.0, |a, v| a + v.re * v.re + v.im * v.im)).sqrt();
            if a == 0.0 || a.is_nan() {
                return Err("no motion".into());
            }
            v.iter_mut().for_each(|v| *v = C64::new(v.re / a, v.im / a));
            grown += s.exp.1 + ln(a);
            // what is left of `B v` beside `v`, after the step: what decays fast has settled by then
            let b = times(&s.z, &v);
            let along = (v.iter().zip(&b)).fold(C64::new(0.0, 0.0), |a, (v, b)| {
                let z = super::mul(C64::new(v.re, -v.im), *b);
                C64::new(a.re + z.re, a.im + z.im)
            });
            let rest = (v.iter().zip(&b)).fold(0.0, |a, (v, b)| {
                let z = super::mul(along, *v);
                a + (b.re - z.re) * (b.re - z.re) + (b.im - z.im) * (b.im - z.im)
            });
            stirred += rest.sqrt() * s.free * h / n as f64;
        }
        let sure = n == 1 || stirred <= 1.0 || {
            let a = self.supply(look)?;
            (look.ln - a).abs() <= super::AGREE * a
        };
        let mut unk = 0;
        for u in 0..per.n {
            if node[u] && (!node[unk] || top[u] > top[unk]) {
                unk = u;
            }
        }
        if n == 1 {
            // the exponent itself
            let z = eigenvalues(&look.steps[0].z, r)?;
            let best = (z.iter()).fold(C64::new(f64::NEG_INFINITY, 0.0), |b, z| {
                if z.re > b.re { *z } else { b }
            });
            return Ok((unk, best.im.abs() * look.steps[0].free / turns, sure));
        }
        if fast * h > FAST {
            return Ok((unk, fast / turns, sure));
        }
        let at = strongest(&wave, unk);
        Ok((unk, ((turn / turns + at as f64) / self.t).abs(), sure))
    }
}

#[cfg(test)]
mod tests {
    use super::{circles, exp, ln, pole, radius, times, under};

    #[test]
    fn poles() {
        let turn = |t: f64| fs_libm::sin(2.0 * std::f64::consts::PI * t);
        for n in [32, 64, 512, 4096] {
            for shift in [0.0, 1e-9, 0.01, 0.3, 0.5, 0.7, 0.99] {
                let of = |f: &dyn Fn(f64) -> f64| -> bool {
                    let up: Vec<f64> = (0..n)
                        .map(|i| f((i as f64 + shift) / n as f64) / n as f64)
                        // (one that is infinite at a sample is not among the finite ones)
                        .map(|z| {
                            if z.is_finite() {
                                fs_spec::fmax(z, 0.0)
                            } else {
                                0.0
                            }
                        })
                        .collect();
                    pole(&up)
                };
                // a coil in series with a conductance that changes its sign, strong and weak
                for c in [1e6, 1e3, 1.0, -1.0, -1e3] {
                    assert!(of(&|t| c / (0.2 + turn(t))), "{n} {shift} {c}");
                    assert!(of(&|t| c / turn(t)), "{n} {shift} {c}");
                }
                // the sign stays, a zero, growth and then a strong loss at once
                assert!(!of(&|t| 1e3 / (1.2 + turn(t))), "{n} {shift}");
                assert!(!of(&|t| 1e3 * (0.2 + turn(t))), "{n} {shift}");
                let cut = |t: f64| if t < 0.5 { 1e3 } else { -1e6 };
                assert!(!of(&cut), "{n} {shift}");
            }
        }
    }

    #[test]
    fn blocks() {
        // 0 <-> 2 -> 1 <-> 70, all others alone
        let n = 71;
        let mut on = vec![false; n * n];
        for (from, to) in [(0, 2), (2, 0), (2, 1), (1, 70), (70, 1), (5, 6), (6, 70)] {
            on[to * n + from] = true;
        }
        let got = circles(&on, n);
        assert_eq!(got[..2], [vec![0, 2], vec![1, 70]]);
        assert_eq!(got.len(), n - 2);
        // a ring
        let mut on = vec![false; n * n];
        (0..n).for_each(|i| on[(i + 1) % n * n + i] = true);
        assert_eq!(circles(&on, n).len(), 1);
    }

    /// A transient of 1e5 beside a mode of `1 - 1e-7`, with and without a factor taken out.
    #[test]
    fn spectral_radius() {
        for (slow, base) in [
            (-1e-7, 0.0),
            (-1e-7, 0.9),
            (3e-6, 0.9),
            (-2.0, 5.0),
            (40.0, -3.0),
        ] {
            let f = fs_libm::exp(slow - base);
            let m = vec![f, 1e5 * f, 0.0, 0.3 * f];
            let got = radius(m, base, 2);
            assert!(
                (got - slow).abs() < 1e-3 * (slow - 1e-6).abs(),
                "{got} {slow}"
            );
        }
        assert_eq!(radius(vec![0.0, 1.0, 0.0, 0.0], 0.0, 2), f64::NEG_INFINITY);
    }

    /// `exp` of a triangular matrix with exponents a, b: the corner is `(e^a - e^b) / (a - b)`.
    #[test]
    fn exponentials() {
        for (a, b) in [(-1e-9, -3.0), (-900.0, -950.0), (900.0, 2.0), (1e-7, -1e6)] {
            for f in [1.0, 0.5, 0.25] {
                let (p, l) = exp(&[a, 1.0, 0.0, b], &None, f, 2).unwrap();
                let top = ln(p[0]) + l;
                assert!((top - f * a).abs() <= 1e-8 * a.abs() + 1e-14, "{top} {a}");
                let corner = (1.0 - fs_libm::exp(f * (b - a))) / (a - b);
                assert!((p[1] / p[0] - corner).abs() < 1e-9 * corner, "{a} {b} {f}");
            }
        }
    }

    #[test]
    fn products() {
        for n in 1..20 {
            let m = |f: usize| -> Vec<f64> {
                (0..n * n).map(|i| ((i * f) % 11) as f64 - 5.0).collect()
            };
            let (a, b) = (m(7), m(3));
            let o = times(&a, &b, n);
            for i in 0..n * n {
                let want: f64 = (0..n).map(|k| a[i / n * n + k] * b[k * n + i % n]).sum();
                assert_eq!(o[i], want, "{n} {i}");
            }
        }
    }

    #[test]
    fn division() {
        // the first pivot is 0
        let b = vec![0.0, 2.0, 4.0, 1.0];
        let x = under(b.clone(), vec![2.0, 4.0, 5.0, 14.0], 2).unwrap();
        assert_eq!(x, vec![1.0, 3.0, 1.0, 2.0]);
        assert!(under(vec![1.0, 2.0, 2.0, 4.0], b, 2).is_none());
    }
}

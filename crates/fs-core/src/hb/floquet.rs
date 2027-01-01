//! Does the state `.hb` found hold? Floquet multipliers of the circuit linearised along the
//! periodic solution.
//!
//! A small deviation obeys `d/dt (C(t) x) + G(t) x = 0` with the periodic `G`, `C` of the devices.
//! After one period T it has gone through the monodromy matrix M; the state holds if no
//! eigenvalue `mu` of M lies outside the unit circle (Floquet 1883; for circuits: Aprille and
//! Trick, "Steady-state analysis of nonlinear circuits with periodic inputs", Proc. IEEE 60,
//! 1972). `ln(mu) / T` is the exponent: growth rate and, up to multiples of the tone, frequency.
//!
//! The circuit falls into parts without a connection for small deviations (what is at a voltage
//! source does not move); each has its own answer, found in this order:
//! 1. a bound: in resistors, capacitors, coils and diodes no deviation gains energy (`energy`), whatever
//!    their number;
//! 2. up to `DENSE` states the exact flow, a product of matrix exponentials (`flow.rs`);
//! 3. more states around active devices: the trapezoidal rule and Arnoldi's method can find a growth;
//!    without a find the state is not decided.
//!
//! The answer is given when two grids agree about the growth within 2 % of its distance to the limit,
//! or three converge within half of it; else finer ones are tried, and in the end the log says "not
//! decided" with the numbers.
//!
//! The trapezoidal rule: with `K_i = 2/h C_i`, `A_i = G_i + K_i` a step is `x = A_i^-1 y`,
//! `y <- 2 K_i x - y`. For constant `G`, `C` it has `|mu| > 1` exactly where the real part of the exponent
//! is above 0, but a motion that is fast against the samples has `|mu|` near 1 whatever its rate: what
//! it finds is real, what it does not find proves nothing.
//!
//! Single instants are never judged, only the whole period.
//!
//! Several tones have a common period if they are multiples of one frequency: the solution is
//! then followed over that period. Otherwise there is no M and nothing is said about the state.
//!
//! Arnoldi's method: Saad, "Numerical Methods for Large Eigenvalue Problems", ch. 6.

use fs_ir::UnknownKind;
use fs_lu::{C64, Numeric, PivotParams, Tier};

use super::dense::{Lu, dot};
use super::fourier::mul;
use super::set::FreqSet;
use super::solve::Space;
use super::{Hb, MAX_SAMPLES, Spec, Target};
use crate::engine::Engine;

mod flow;
mod power;
use flow::Flow;
use power::Power;
pub(super) use power::two_sum;

/// Growth per period, `ln |mu|`, up to which a state counts as holding: a lossless resonator and
/// a node with only `gmin` have 0, and two multipliers near 1 are known to the square root of
/// the rounding, 1e-8 to 1e-7.
const LIMIT: f64 = 1e-6;
/// A large part up to this many rows with charge or flux gets the whole matrix of the trapezoidal
/// rule.
const FULL: usize = 256;
/// The flow is followed exactly up to this many states, and up to this product of samples and
/// cubed states: some tenths of a second.
const DENSE: usize = 256;
const WORK: usize = 1 << 26;
/// Arnoldi vectors at most.
const MAX_VECTORS: usize = 160;
/// Blocks of them at least before a search without a find ends.
const MIN_BLOCKS: usize = 5;
/// Stored numbers of all factorisations at most.
const MAX_STORE: usize = 1 << 23;
/// Samples of the coarsest grid at least.
const MIN_GRID: usize = 32;
/// Finer grids tried, and the change of the growth between two that is small enough to name it.
const REFINE: u32 = 4;
const AGREE: f64 = 0.1;
/// Two grids that differ by this part of the distance to the limit agree; else the changes over three
/// have to shrink: two coarse ones can agree by chance.
const CLOSE: f64 = 0.02;
/// Tones count as multiples of a common frequency when each lies this close to one (relative):
/// far above the rounding of a computed frequency (1e-16 to 1e-15), and over the longest period
/// allowed a tone is then off by less than 1e-8 of a turn.
const MULTIPLE: f64 = 1e-12;
/// Samples of the common period of several tones at most.
const MAX_COMMON: usize = 8192;
/// Loads per sample until the junction limiting is at rest.
const LOADS: usize = 20;
/// `|z| h/2` from which on the rate and the frequency come from the steps, not from the period.
const FAST: f64 = 0.25;
/// Vectors that go through a period together.
const LANES: usize = 8;

/// What is known about the state.
#[derive(Clone, Debug)]
pub(super) enum Verdict {
    Holds,
    /// Growth rate in 1/s, frequency in Hz (`None`: too fast for one), the node that moves most.
    Grows {
        rate: f64,
        f: Option<f64>,
        unk: usize,
    },
    /// Not checked, and why.
    Open(String),
    /// Looked at, but no two grids agree, with the numbers.
    Undecided(String),
}

/// `dI/dV`, `dQ/dV` of the nonlinear entries, `[entry][sample]`.
pub(super) type Samples<'a> = (&'a [Vec<f64>], &'a [Vec<f64>]);
pub(super) type Own = (Vec<Vec<f64>>, Vec<Vec<f64>>);

/// Sets of numbers that belong together.
struct Union(Vec<usize>);

impl Union {
    fn new(n: usize) -> Union {
        Union((0..n).collect())
    }

    fn root(&self, mut i: usize) -> usize {
        while self.0[i] != i {
            i = self.0[i];
        }
        i
    }

    fn join(&mut self, a: usize, b: usize) {
        let (a, b) = (self.root(a), self.root(b));
        self.0[a.max(b)] = a.min(b);
    }
}

/// The circuit without what cannot move: a deviation of a node at a voltage source is 0, and the
/// source's current follows from the rest.
#[derive(Clone)]
struct Peeled {
    rows: Vec<usize>,
    cols: Vec<usize>,
}

impl Peeled {
    /// What is left, and its parts without a connection to each other: the rows with charge of each.
    fn new<E: Engine>(hb: &Hb<'_, E>) -> (Peeled, Vec<Peeled>) {
        let n = hb.p.n;
        let mut moving = vec![false; hb.g.len()];
        hb.entries.iter().for_each(|e| moving[e.slot] = true);
        let mut seen = vec![false; hb.g.len()];
        // row, column, a plain conductance (or 1 of a source)
        let mut all: Vec<(usize, usize, bool)> = Vec::new();
        for k in &hb.p.contribs {
            if let Target::Mat(r, u) = k.target {
                let s = k.index as usize;
                let on = moving[s] || hb.g[s] != 0.0 || hb.c[s] != 0.0;
                if on && !std::mem::replace(&mut seen[s], true) {
                    let plain = !moving[s] && hb.c[s] == 0.0;
                    all.push((r as usize - 1, u as usize - 1, plain));
                }
            }
        }
        let (mut rows, mut cols) = (vec![true; n], vec![true; n]);
        loop {
            // entries left per row and column, and whether the last one is plain
            let (mut row, mut col) = (vec![(0, 0, true); n], vec![(0, 0, true); n]);
            for &(r, u, plain) in all.iter().filter(|e| rows[e.0] && cols[e.1]) {
                row[r] = (row[r].0 + 1, u, row[r].2 && plain);
                col[u] = (col[u].0 + 1, r, col[u].2 && plain);
            }
            // one at a time from each side: two rows may name the same column
            let mut more = false;
            for (r, &(k, u, plain)) in row.iter().enumerate() {
                if rows[r] && k == 1 && plain && cols[u] {
                    (rows[r], cols[u], more) = (false, false, true);
                }
            }
            if more {
                continue;
            }
            for (u, &(k, r, plain)) in col.iter().enumerate() {
                if cols[u] && k == 1 && plain && rows[r] {
                    (rows[r], cols[u], more) = (false, false, true);
                }
            }
            if !more {
                break;
            }
        }
        // rows and columns that share an entry
        let mut group = Union::new(2 * n);
        for &(r, u, _) in all.iter().filter(|e| rows[e.0] && cols[e.1]) {
            group.join(r, n + u);
        }
        let mut parts: std::collections::BTreeMap<usize, Peeled> = Default::default();
        for i in 0..2 * n {
            if if i < n { rows[i] } else { cols[i - n] } {
                let p = parts.entry(group.root(i)).or_insert_with(|| Peeled {
                    rows: Vec::new(),
                    cols: Vec::new(),
                });
                if i < n {
                    p.rows.push(i);
                } else {
                    p.cols.push(i - n);
                }
            }
        }
        let list = |on: &[bool]| (0..n).filter(|&i| on[i]).collect();
        let whole = Peeled {
            rows: list(&rows),
            cols: list(&cols),
        };
        (whole, parts.into_values().collect())
    }
}

/// Factors of one pivot order: per step the entries left and right of the diagonal.
struct Layout {
    hash: u64,
    piv: Vec<(u32, u32)>,
    /// `(column step, position)`, `beg[2 s]..beg[2 s + 1]` left, `..beg[2 s + 2]` right.
    ent: Vec<(u32, u32)>,
    beg: Vec<u32>,
    diag: Vec<u32>,
    /// The order of the rows against that of the columns is an odd permutation.
    odd: bool,
    /// Factors at the first sample with this order. Only what a nonlinear device reaches in the
    /// elimination changes along the period.
    v: Vec<f64>,
}

/// Work space: `x`, a scratch vector, the factors and `2 K` of the present sample.
struct Work<const W: usize> {
    x: Vec<[f64; W]>,
    w: Vec<[f64; W]>,
    v: Vec<Vec<f64>>,
    k: Vec<f64>,
}

/// One period of the linearised circuit.
struct Period {
    n: usize,
    t: f64,
    layouts: Vec<Layout>,
    /// Per sample: layout, factors where they are not those of the layout.
    lu: Vec<(usize, Vec<(u32, f64)>)>,
    /// `2 K`: row, column, values; per sample those that change.
    at: Vec<(u32, u32)>,
    k0: Vec<f64>,
    k: Vec<Vec<(u32, f64)>>,
    /// Rows with charge or flux.
    rows: Vec<usize>,
    /// Scale of `y` per such row: the norm of `y` is the square root of the energy.
    scale: Vec<f64>,
}

impl Period {
    /// The samples `at` with `2/h = two`.
    fn new<E: Engine>(
        hb: &Hb<'_, E>,
        t: f64,
        (g, c): Samples<'_>,
        at: &[usize],
        two: f64,
        of: &Peeled,
    ) -> Result<Period, String> {
        let (p, n) = (hb.p, at.len());
        let nl_c: Vec<bool> = c.iter().map(|c| c.iter().any(|v| *v != 0.0)).collect();
        // slots with charge; an entry of a device adds to the linear part of its slot
        let mut slots: Vec<(u32, u32, usize)> = Vec::new();
        let mut seen = vec![usize::MAX; hb.c.len()];
        let mut moving = vec![false; hb.c.len()];
        for (e, m) in hb.entries.iter().zip(&nl_c) {
            moving[e.slot] |= *m;
        }
        let mask = |list: &[usize]| {
            let mut on = vec![false; p.n];
            list.iter().for_each(|&i| on[i] = true);
            on
        };
        let (row, col) = (mask(&of.rows), mask(&of.cols));
        for k in &p.contribs {
            if let Target::Mat(r, u) = k.target {
                let s = k.index as usize;
                let on = row[r as usize - 1] && col[u as usize - 1];
                if seen[s] == usize::MAX && on && (hb.c[s] != 0.0 || moving[s]) {
                    seen[s] = slots.len();
                    slots.push((r - 1, u - 1, s));
                }
            }
        }
        let mut rows: Vec<usize> = slots.iter().map(|s| s.0 as usize).collect();
        rows.sort_unstable();
        rows.dedup();
        // the block solver is for large dense circuits only
        let Some(sym) = p.sym.sparse() else {
            return Err(format!("too large ({} unknowns)", p.n));
        };
        let mut num = Numeric::new(sym, Tier::Tape);
        let piv = PivotParams {
            // a node that hangs on 1e-16 S is no reason to give up: the solution was found with it
            pivtol: fs_spec::fmin(p.opts.pivtol, 1e-40),
            pivrel: p.opts.pivrel,
        };
        let mut me = Period {
            n: p.n,
            t,
            layouts: Vec::new(),
            lu: Vec::with_capacity(n),
            at: slots.iter().map(|s| (s.0, s.1)).collect(),
            k0: slots.iter().map(|s| 2.0 * two * hb.c[s.2]).collect(),
            k: Vec::with_capacity(n),
            rows,
            scale: Vec::new(),
        };
        let base: Vec<f64> = hb.g.iter().zip(&hb.c).map(|(g, c)| g + two * c).collect();
        let mut stored = 0;
        for (i, &j) in at.iter().enumerate() {
            let mut a = base.clone();
            let mut k = me.k0.clone();
            for (e, ent) in hb.entries.iter().enumerate() {
                a[ent.slot] += g[e][j] + two * c[e][j];
                if nl_c[e] && seen[ent.slot] != usize::MAX {
                    k[seen[ent.slot]] += 2.0 * two * c[e][j];
                }
            }
            // the block without nonlinear devices once, the rest per sample
            if i == 0 || num.factor_iter(&a, piv).is_err() {
                (num.reorder(&a, piv))
                    .and_then(|()| num.factor_step(&a, piv))
                    .and_then(|()| num.factor_iter(&a, piv))
                    .map_err(|_| "a singular matrix along the period".to_string())?;
            }
            let hash = num.program_hash();
            let v = num.factor_values();
            let l = match me.layouts.iter().position(|l| l.hash == hash) {
                Some(l) => l,
                None => {
                    me.layouts.push(Layout::new(&num, p.n));
                    me.layouts.len() - 1
                }
            };
            let other = |a: &f64, b: &f64| a.to_bits() != b.to_bits();
            let lu: Vec<(u32, f64)> = (v.iter().zip(&me.layouts[l].v).enumerate())
                .filter(|(_, (a, b))| other(a, b))
                .map(|(e, (a, _))| (e as u32, *a))
                .collect();
            let k: Vec<(u32, f64)> = (k.iter().zip(&me.k0).enumerate())
                .filter(|(_, (a, b))| other(a, b))
                .map(|(e, (a, _))| (e as u32, *a))
                .collect();
            stored += 2 * (lu.len() + k.len());
            if stored > MAX_STORE {
                return Err(format!("too large ({} unknowns, {n} samples)", p.n));
            }
            me.lu.push((l, lu));
            me.k.push(k);
        }
        // the largest entry of a row stands for its capacitance or inductance, over all samples there
        // are: one that is 0 at the ones looked at counts too
        let mut top = vec![0.0; p.n];
        let mut size: Vec<f64> = slots.iter().map(|s| hb.c[s.2].abs()).collect();
        for (e, ent) in hb.entries.iter().enumerate().filter(|(e, _)| nl_c[*e]) {
            if seen[ent.slot] != usize::MAX {
                size[seen[ent.slot]] += c[e].iter().fold(0.0, |m, c| fs_spec::fmax(m, c.abs()));
            }
        }
        for (&(r, _), v) in me.at.iter().zip(&size) {
            top[r as usize] = fs_spec::fmax(top[r as usize], 2.0 * two * v);
        }
        me.scale = me.rows.iter().map(|&r| 1.0 / top[r].sqrt()).collect();
        Ok(me)
    }

    /// `2 K` at sample `i`.
    fn charge(&self, i: usize) -> Vec<f64> {
        let mut k = self.k0.clone();
        self.k[i].iter().for_each(|&(e, v)| k[e as usize] = v);
        k
    }

    fn work<const W: usize>(&self) -> Work<W> {
        Work {
            x: vec![[0.0; W]; self.n],
            w: vec![[0.0; W]; self.n],
            v: self.layouts.iter().map(|l| l.v.clone()).collect(),
            k: self.k0.clone(),
        }
    }

    /// Is the determinant of `A_i` negative? From the pivots and their order.
    fn sign(&self, i: usize) -> bool {
        let (l, lu) = &self.lu[i];
        let l = &self.layouts[*l];
        l.diag.iter().fold(l.odd, |odd, &d| {
            let own = lu.binary_search_by_key(&d, |e| e.0);
            odd ^ (own.map_or(l.v[d as usize], |k| lu[k].1) < 0.0)
        })
    }

    /// `x = A_i^-1 y` for `W` vectors.
    fn solve<const W: usize>(&self, i: usize, y: &[[f64; W]], work: &mut Work<W>) {
        let (at, lu) = &self.lu[i];
        let l = &self.layouts[*at];
        let (x, w, v) = (&mut work.x, &mut work.w, &mut work.v[*at]);
        lu.iter().for_each(|&(e, a)| v[e as usize] = a);
        for (s, &(r, _)) in l.piv.iter().enumerate() {
            let mut a = y[r as usize];
            for &(c, e) in &l.ent[l.beg[2 * s] as usize..l.beg[2 * s + 1] as usize] {
                let (m, z) = (v[e as usize], w[c as usize]);
                for (a, z) in a.iter_mut().zip(z) {
                    *a -= m * z;
                }
            }
            w[s] = a;
        }
        for (s, &(_, u)) in l.piv.iter().enumerate().rev() {
            let mut a = w[s];
            for &(c, e) in &l.ent[l.beg[2 * s + 1] as usize..l.beg[2 * s + 2] as usize] {
                let (m, z) = (v[e as usize], w[c as usize]);
                for (a, z) in a.iter_mut().zip(z) {
                    *a -= m * z;
                }
            }
            let d = v[l.diag[s] as usize];
            a.iter_mut().for_each(|a| *a *= d);
            w[s] = a;
            x[u as usize] = a;
        }
        lu.iter()
            .for_each(|&(e, _)| v[e as usize] = l.v[e as usize]);
    }

    /// `W` vectors through sample `i`: `x = A_i^-1 y`, then `y <- 2 K_i x - y`.
    fn step<const W: usize>(&self, i: usize, y: &mut [[f64; W]], work: &mut Work<W>) {
        self.solve(i, y, work);
        let (x, k) = (&work.x, &mut work.k);
        self.k[i].iter().for_each(|&(e, a)| k[e as usize] = a);
        for &r in &self.rows {
            y[r].iter_mut().for_each(|y| *y = -*y);
        }
        for (&(r, c), k) in self.at.iter().zip(k.iter()) {
            let z = x[c as usize];
            for (y, z) in y[r as usize].iter_mut().zip(z) {
                *y += k * z;
            }
        }
        self.k[i]
            .iter()
            .for_each(|&(e, _)| k[e as usize] = self.k0[e as usize]);
    }

    /// Scaled vectors (one number per row with charge) through the whole period.
    fn go<const W: usize>(&self, v: &mut [&mut Vec<f64>]) {
        let (mut y, mut work) = (vec![[0.0; W]; self.n], self.work());
        for (l, v) in v.iter().enumerate() {
            for ((&r, s), v) in self.rows.iter().zip(&self.scale).zip(v.iter()) {
                y[r][l] = v / s;
            }
        }
        for i in 0..self.lu.len() {
            self.step(i, &mut y, &mut work);
        }
        for (l, v) in v.iter_mut().enumerate() {
            for ((&r, s), v) in self.rows.iter().zip(&self.scale).zip(v.iter_mut()) {
                *v = y[r][l] * s;
            }
        }
    }

    /// Samples with different charges: one if no charge depends on a voltage.
    fn few(&self) -> Vec<usize> {
        (0..self.k.len())
            .filter(|&i| i == 0 || self.k[i] != self.k[i - 1])
            .collect()
    }

    /// An orthonormal basis of the charges and fluxes the circuit can have: the columns of `C`
    /// at the samples (a loop of capacitors has fewer states than rows), for each group of
    /// connected capacitors or coupled inductors by itself. Also per row: is the number of states of
    /// its group in doubt, as what is left of a charge has the size of rounding?
    fn basis(&self) -> (Vec<Vector>, Vec<bool>) {
        let m = self.rows.len();
        let mut of = vec![usize::MAX; self.n];
        self.rows.iter().enumerate().for_each(|(i, &r)| of[r] = i);
        // groups: rows that share a column
        let mut group = Union::new(m);
        let mut first = vec![usize::MAX; self.n];
        for &(r, c) in &self.at {
            let r = of[r as usize];
            let f = &mut first[c as usize];
            if *f == usize::MAX {
                *f = r;
            }
            group.join(*f, r);
        }
        let mut cols: Vec<Vec<Vec<f64>>> = vec![Vec::new(); m];
        let mut size = vec![0; m];
        let mut place = vec![0; m];
        for (i, p) in place.iter_mut().enumerate() {
            let g = group.root(i);
            *p = size[g];
            size[g] += 1;
        }
        let mut moves = vec![false; self.n];
        for &(e, _) in self.k.iter().flatten() {
            moves[self.at[e as usize].1 as usize] = true;
        }
        for (nth, i) in self.few().into_iter().enumerate() {
            let mut c = vec![Vec::new(); self.n];
            for (&(r, u), k) in self.at.iter().zip(self.charge(i)) {
                if nth > 0 && !moves[u as usize] {
                    continue;
                }
                let (r, c) = (of[r as usize], &mut c[u as usize]);
                if c.is_empty() {
                    *c = vec![0.0; size[group.root(r)]];
                }
                c[place[r]] += k * self.scale[r];
            }
            for (c, f) in c.into_iter().zip(&first).filter(|(c, _)| !c.is_empty()) {
                cols[group.root(*f)].push(c);
            }
        }
        let mut rows: Vec<Vec<usize>> = vec![Vec::new(); m];
        (0..m).for_each(|i| rows[group.root(i)].push(i));
        let (mut q, mut doubt) = (Vec::new(), vec![false; m]);
        for (rows, mut cols) in rows.into_iter().zip(cols).filter(|(_, c)| !c.is_empty()) {
            for c in &mut cols {
                let s = dot(c, c).sqrt();
                if s > 0.0 {
                    c.iter_mut().for_each(|c| *c /= s);
                }
            }
            // what is left of a dependent column is the rounding of its values, a few units of the
            // last place; 1 fF beside 10 uF leaves 1e-10
            let near = f64::EPSILON * (rows.len() as f64).sqrt();
            let (own, least) = span(cols, rows.len(), 8.0 * near);
            if least < 64.0 * near {
                rows.iter().for_each(|&r| doubt[r] = true);
            }
            if own.len() == rows.len() {
                // every charge is a state: the rows themselves keep small numbers beside large ones
                q.extend(rows.iter().map(|&r| Vector {
                    at: vec![r],
                    v: vec![1.0],
                }));
                continue;
            }
            q.extend(own.into_iter().map(|v| Vector {
                at: rows.clone(),
                v,
            }));
        }
        (q, doubt)
    }

    /// The eigenvalue farthest out and its scaled vector; `Err`: not found.
    fn outermost(&self, limit: f64) -> Result<Option<(C64, Vec<C64>)>, String> {
        if self.rows.is_empty() {
            return Ok(None);
        }
        if self.rows.len() <= FULL {
            self.whole()
        } else {
            self.arnoldi(limit)
        }
    }

    fn whole(&self) -> Result<Option<(C64, Vec<C64>)>, String> {
        let q: Vec<Vec<f64>> = (self.basis().0.iter())
            .map(|q| {
                let mut x = vec![0.0; self.rows.len()];
                q.at.iter().zip(&q.v).for_each(|(&r, v)| x[r] = *v);
                x
            })
            .collect();
        let r = q.len();
        let mut m = q.clone();
        for m in m.chunks_mut(LANES) {
            let mut v: Vec<&mut Vec<f64>> = m.iter_mut().collect();
            self.go::<LANES>(&mut v);
        }
        let mut a = vec![0.0; r * r];
        for (i, q) in q.iter().enumerate() {
            for (j, m) in m.iter().enumerate() {
                a[i * r + j] = dot(q, m);
            }
        }
        finite(&a)?;
        let mu = eigenvalues(&a, r)?;
        Ok(largest(&mu).map(|mu| (mu, combine(&q, &vector(&a, r, mu)))))
    }

    /// Arnoldi's method with a block of vectors: together they cost little more than one.
    fn arnoldi(&self, limit: f64) -> Result<Option<(C64, Vec<C64>)>, String> {
        let mut seed = 1u64;
        let mut next = || {
            seed = (seed.wrapping_mul(6364136223846793005)).wrapping_add(1442695040888963407);
            (seed >> 40) as f64 / 16777216.0 - 0.5
        };
        // starts the circuit can have: charges of some voltages, each voltage with the same weight
        // whatever its capacitance
        let mut scale = vec![0.0; self.n];
        (self.rows.iter().zip(&self.scale)).for_each(|(&r, s)| scale[r] = *s);
        let mut q: Vec<Vec<f64>> = Vec::new();
        let few: Vec<Vec<f64>> = self.few().iter().map(|&i| self.charge(i)).collect();
        for _ in 0..LANES {
            let mut y = vec![0.0; self.n];
            for k in &few {
                let mut size = vec![0.0; self.n];
                for (&(r, c), k) in self.at.iter().zip(k) {
                    let v = k * scale[r as usize];
                    size[c as usize] += v * v;
                }
                let x: Vec<f64> = (size.iter())
                    .map(|s: &f64| if *s > 0.0 { next() / s.sqrt() } else { 0.0 })
                    .collect();
                for (&(r, c), k) in self.at.iter().zip(k) {
                    y[r as usize] += k * scale[r as usize] * x[c as usize];
                }
            }
            let mut v: Vec<f64> = self.rows.iter().map(|&r| y[r]).collect();
            against(&q, &mut v);
            let s = dot(&v, &v).sqrt();
            v.iter_mut().for_each(|v| *v /= s);
            q.push(v);
        }
        // column j: M q_j in the q
        let mut h: Vec<Vec<f64>> = Vec::new();
        loop {
            let mut block = q[h.len()..].to_vec();
            let mut v: Vec<&mut Vec<f64>> = block.iter_mut().collect();
            self.go::<LANES>(&mut v);
            for mut v in block {
                finite(&v)?;
                let mut c = against(&q, &mut v);
                let s = dot(&v, &v).sqrt();
                if s > 1e-13 && q.len() < self.rows.len() {
                    v.iter_mut().for_each(|v| *v /= s);
                    c.push(s);
                    q.push(v);
                }
                h.push(c);
            }
            let (m, all) = (h.len(), q.len());
            let mut a = vec![0.0; m * m];
            for (j, c) in h.iter().enumerate() {
                for (i, c) in c.iter().take(m).enumerate() {
                    a[i * m + j] = *c;
                }
            }
            let mu = eigenvalues(&a, m)?;
            // what M q_j has outside the q so far: the residual of an eigenvalue
            let rest = |z: &[C64]| -> f64 {
                let mut sum = 0.0;
                for i in m..all {
                    let r = h.iter().zip(z).fold(C64::new(0.0, 0.0), |r, (c, z)| {
                        let c = c.get(i).copied().unwrap_or(0.0);
                        C64::new(r.re + c * z.re, r.im + c * z.im)
                    });
                    sum += r.re * r.re + r.im * r.im;
                }
                sum.sqrt()
            };
            let most = (h.iter().flat_map(|c| c.iter().skip(m)).map(|c| c * c))
                .sum::<f64>()
                .sqrt();
            // outside the circle for sure, for sure not, or not known
            let side = |mu: C64| {
                let r = size(mu);
                if r + 10.0 * most <= 1.0 {
                    return Some(false);
                }
                let e = 10.0 * rest(&vector(&a, m, mu));
                if r - e > 1.0 + limit {
                    Some(true)
                } else {
                    (r + e <= 1.0 + limit).then_some(false)
                }
            };
            let sides: Vec<Option<bool>> = mu.iter().map(|mu| side(*mu)).collect();
            let last = m >= MAX_VECTORS || m == all;
            let quiet = sides.iter().all(|s| s.is_some())
                && (m >= MIN_BLOCKS * LANES || sides.contains(&Some(true)));
            if quiet || last {
                q.truncate(m);
                let out: Vec<C64> = (mu.iter().zip(&sides))
                    .filter(|(_, s)| **s == Some(true))
                    .map(|(mu, _)| *mu)
                    .collect();
                return Ok(largest(&out).map(|mu| (mu, combine(&q, &vector(&a, m, mu)))));
            }
        }
    }

    /// Why a part without a growing multiplier is not decided.
    fn large(&self) -> String {
        format!(
            "no growth was found, but a part with {} capacitors and inductors around active devices \
             is too large to be sure",
            self.rows.len()
        )
    }

    /// A deviation that leaves the range of numbers within one period: `ln` of its growth in the
    /// second of two periods, scaled down on the way, and the node that moves most at the end.
    fn runaway(&self, node: &[bool]) -> Option<(f64, usize)> {
        let (mut y, mut work) = (vec![[0.0; 1]; self.n], self.work());
        for ((&r, s), k) in self.rows.iter().zip(&self.scale).zip(0usize..) {
            y[r][0] = (1.0 + (k % 7) as f64 / 8.0) / s;
        }
        let mut growth = 0.0;
        for _ in 0..2 {
            growth = 0.0;
            for i in 0..self.lu.len() {
                self.step(i, &mut y, &mut work);
                let sum = (self.rows.iter().zip(&self.scale))
                    .fold(0.0, |a, (&r, s)| a + (y[r][0] * s) * (y[r][0] * s));
                let size = sum.sqrt();
                if !(size > 0.0 && size.is_finite()) {
                    return None;
                }
                y.iter_mut().for_each(|y| y[0] /= size);
                growth += ln(size);
            }
        }
        let mut unk = 0;
        for u in 0..self.n {
            if node[u] && (!node[unk] || work.x[u][0].abs() > work.x[unk][0].abs()) {
                unk = u;
            }
        }
        Some((growth, unk))
    }

    /// The deviation of an eigenvector along the period: the node that moves most, the growth
    /// rate and the frequency of its strongest line.
    ///
    /// The multiplier alone does not name a motion that is fast against the samples: the rule
    /// maps an exponent `z` to the factor `r = (1 + zh/2) / (1 - zh/2)` per step, near -1 for
    /// every large `z`. There the mean of `z = 2/h (r - 1) / (r + 1)` over the steps is named,
    /// which is exact for a constant circuit.
    fn shape(&self, mu: C64, v: &[C64], node: &[bool]) -> (usize, f64, f64) {
        let ns = self.lu.len();
        let (mut y, mut work) = (vec![[0.0; 2]; self.n], self.work());
        for ((&r, s), v) in self.rows.iter().zip(&self.scale).zip(v) {
            y[r] = [v.re / s, v.im / s];
        }
        // without the growth and the phase of the exponent the motion is periodic
        let (growth, turn) = (ln(size(mu)), fs_libm::atan2(mu.im, mu.re));
        let mut wave = Vec::with_capacity(ns);
        let mut top = vec![0.0; self.n];
        let state = |y: &[[f64; 2]]| -> Vec<C64> {
            (self.rows.iter().zip(&self.scale))
                .map(|(&r, s)| C64::new(y[r][0] * s, y[r][1] * s))
                .collect()
        };
        let mut before = state(&y);
        let mut mean = C64::new(0.0, 0.0);
        for i in 0..ns {
            self.step(i, &mut y, &mut work);
            let now = state(&y);
            let (mut a, mut b) = (C64::new(0.0, 0.0), 0.0);
            for (p, q) in before.iter().zip(&now) {
                let z = mul(C64::new(p.re, -p.im), *q);
                a = C64::new(a.re + z.re, a.im + z.im);
                b += p.re * p.re + p.im * p.im;
            }
            let z = div(C64::new(a.re - b, a.im), C64::new(a.re + b, a.im));
            mean = C64::new(mean.re + z.re / ns as f64, mean.im + z.im / ns as f64);
            before = now;
            let part = i as f64 / ns as f64;
            let d = fs_libm::exp(-growth * part);
            let e = C64::new(
                d * fs_libm::cos(turn * part),
                -d * fs_libm::sin(turn * part),
            );
            let row: Vec<C64> = (work.x.iter())
                .map(|x| mul(C64::new(x[0], x[1]), e))
                .collect();
            for (t, z) in top.iter_mut().zip(&row) {
                *t = fs_spec::fmax(*t, size(*z));
            }
            wave.push(row);
        }
        let mut unk = 0;
        for u in 0..self.n {
            if node[u] && (!node[unk] || top[u] > top[unk]) {
                unk = u;
            }
        }
        let at = strongest(&wave, unk);
        let turns = 2.0 * std::f64::consts::PI;
        if size(mean) > FAST && mean.re > 0.0 {
            let two = 2.0 * ns as f64 / self.t;
            return (unk, two * mean.re, two * mean.im.abs() / turns);
        }
        let f = (turn / turns + at as f64) / self.t;
        (unk, growth / self.t, f.abs())
    }
}

/// The strongest line of an unknown along the period, in multiples of its frequency.
fn strongest(wave: &[Vec<C64>], unk: usize) -> i64 {
    let ns = wave.len();
    let tw: Vec<C64> = (0..ns)
        .map(|i| {
            let a = -2.0 * std::f64::consts::PI * i as f64 / ns as f64;
            C64::new(fs_libm::cos(a), fs_libm::sin(a))
        })
        .collect();
    let (mut at, mut big) = (0i64, -1.0);
    // from the lowest frequency on
    for m in 0..ns as i64 {
        let k = if m % 2 == 0 { m / 2 } else { -(m + 1) / 2 };
        let z = (wave.iter().enumerate()).fold(C64::new(0.0, 0.0), |z, (i, w)| {
            let t = tw[(i as i64 * k).rem_euclid(ns as i64) as usize];
            let p = mul(w[unk], t);
            C64::new(z.re + p.re, z.im + p.im)
        });
        if size(z) > big * (1.0 + 1e-9) {
            (at, big) = (k, size(z));
        }
    }
    at
}

impl Layout {
    fn new(num: &Numeric, n: usize) -> Layout {
        let mut row = vec![[Vec::new(), Vec::new()]; n];
        let mut diag = vec![0; n];
        for (e, &(r, c, _)) in num.factor_entries().iter().enumerate() {
            if r == c {
                diag[r as usize] = e as u32;
            } else {
                row[r as usize][usize::from(c > r)].push((c, e as u32));
            }
        }
        let (mut ent, mut beg) = (Vec::new(), vec![0]);
        for side in row.iter_mut().flatten() {
            side.sort_unstable();
            ent.append(side);
            beg.push(ent.len() as u32);
        }
        let piv = num.pivot_sequence().0;
        // from row to column; a circle of `k` is `k - 1` swaps
        let mut to = vec![0; n];
        piv.iter().for_each(|&(r, u)| to[r as usize] = u as usize);
        let mut odd = false;
        for i in 0..n {
            while to[i] != i {
                let k = to[i];
                to.swap(i, k);
                odd = !odd;
            }
        }
        Layout {
            hash: num.program_hash(),
            piv,
            odd,
            ent,
            beg,
            diag,
            v: num.factor_values().to_vec(),
        }
    }
}

fn size(z: C64) -> f64 {
    fs_libm::hypot(z.re, z.im)
}

fn ln(x: f64) -> f64 {
    fs_libm::log(x)
}

fn finite(a: &[f64]) -> Result<(), String> {
    if a.iter().all(|a| a.is_finite()) {
        return Ok(());
    }
    Err(OVERFLOW.into())
}

/// Not decided, and no finer grid helps (`flow::pole`).
const POLE: &str = "an exponent goes through infinity where a conductance in series with a coil or \
                    a resistance beside a capacitor changes its sign";

/// Numbers above 1e308 within one period.
const OVERFLOW: &str = "numbers out of range";

fn largest(mu: &[C64]) -> Option<C64> {
    let mut best: Option<C64> = None;
    for &m in mu {
        if best.is_none_or(|b| size(m) > size(b)) {
            best = Some(m);
        }
    }
    best
}

/// Orthonormal vectors that span `cols` (of length `m`) up to rests of the size `stop`, the largest
/// remaining one first; with the size of the smallest rest that counts.
fn span(mut cols: Vec<Vec<f64>>, m: usize, stop: f64) -> (Vec<Vec<f64>>, f64) {
    let mut q: Vec<Vec<f64>> = Vec::new();
    let mut least = f64::INFINITY;
    while q.len() < m {
        let (mut at, mut big) = (0, 0.0);
        for (i, c) in cols.iter().enumerate() {
            let s = dot(c, c);
            if s > big {
                (at, big) = (i, s);
            }
        }
        if big.sqrt() <= stop {
            break;
        }
        let mut v = cols.swap_remove(at);
        against(&q, &mut v);
        let s = dot(&v, &v).sqrt();
        if s <= stop {
            continue;
        }
        least = fs_spec::fmin(least, s);
        v.iter_mut().for_each(|v| *v /= s);
        for c in &mut cols {
            let d = dot(c, &v);
            c.iter_mut().zip(&v).for_each(|(c, v)| *c -= d * v);
        }
        q.push(v);
    }
    (q, least)
}

/// A vector over the rows with charge: positions, values.
struct Vector {
    at: Vec<usize>,
    v: Vec<f64>,
}

/// Takes the parts along the orthonormal `q` out of `v`, twice; returns them.
fn against(q: &[Vec<f64>], v: &mut [f64]) -> Vec<f64> {
    let mut c = vec![0.0; q.len()];
    for _ in 0..2 {
        for (c, q) in c.iter_mut().zip(q) {
            let d = dot(q, v);
            v.iter_mut().zip(q).for_each(|(v, q)| *v -= d * q);
            *c += d;
        }
    }
    c
}

fn combine(q: &[Vec<f64>], z: &[C64]) -> Vec<C64> {
    let mut v = vec![C64::new(0.0, 0.0); q[0].len()];
    for (q, z) in q.iter().zip(z) {
        for (v, q) in v.iter_mut().zip(q) {
            *v = C64::new(v.re + q * z.re, v.im + q * z.im);
        }
    }
    v
}

/// The eigenvector of the real `a` (by rows) at the computed eigenvalue `mu`, size 1: inverse
/// iteration.
fn vector(a: &[f64], n: usize, mu: C64) -> Vec<C64> {
    let m = 2 * n;
    // beside the eigenvalue by some roundings: never exactly singular
    let near = 1e-14 * (1.0 + size(mu));
    let mut b = vec![0.0; m * m];
    for r in 0..n {
        for c in 0..n {
            b[r * m + c] = a[r * n + c];
            b[(r + n) * m + c + n] = a[r * n + c];
        }
        b[r * m + r] -= mu.re + near;
        b[(r + n) * m + r + n] -= mu.re + near;
        b[r * m + r + n] += mu.im;
        b[(r + n) * m + r] -= mu.im;
    }
    let mut x: Vec<f64> = (0..m).map(|i| 1.0 + (i % 7) as f64 / 8.0).collect();
    if let Ok(lu) = Lu::new(b, m) {
        for _ in 0..3 {
            let mut y = x.clone();
            lu.solve(&mut y);
            let s = dot(&y, &y).sqrt();
            if !(s > 0.0 && s.is_finite()) {
                break;
            }
            x = y.iter().map(|y| y / s).collect();
        }
    }
    (0..n).map(|i| C64::new(x[i], x[i + n])).collect()
}

/// All eigenvalues of the real `n` x `n` matrix `a` (by rows): Householder's reduction to
/// Hessenberg form, then QR steps with Wilkinson's shift in complex numbers (Golub, Van Loan,
/// "Matrix Computations", 7.4 and 7.5).
pub(crate) fn eigenvalues(a: &[f64], n: usize) -> Result<Vec<C64>, String> {
    // squares of numbers above 1e154 are out of range, and below 1e-154
    let big = a.iter().fold(0.0, |m, a| fs_spec::fmax(m, a.abs()));
    if big > 1e100 || big > 0.0 && big < 1e-10 {
        let a: Vec<f64> = a.iter().map(|a| a / big).collect();
        let mu = eigenvalues(&a, n)?;
        return Ok((mu.iter())
            .map(|m| C64::new(m.re * big, m.im * big))
            .collect());
    }
    let mut a: Vec<f64> = (a.iter())
        .map(|&a| if a.abs() < 1e-140 * big { 0.0 } else { a })
        .collect();
    for k in 0..n.saturating_sub(2) {
        let mut v: Vec<f64> = (k + 1..n).map(|r| a[r * n + k]).collect();
        if v[1..].iter().all(|v| *v == 0.0) {
            continue;
        }
        let s = dot(&v, &v).sqrt();
        v[0] += if v[0] < 0.0 { -s } else { s };
        let f = 2.0 / dot(&v, &v);
        for c in k..n {
            let d: f64 =
                f * (v.iter().enumerate()).fold(0.0, |d, (i, v)| d + v * a[(k + 1 + i) * n + c]);
            for (i, v) in v.iter().enumerate() {
                a[(k + 1 + i) * n + c] -= d * v;
            }
        }
        for r in 0..n {
            let row = &mut a[r * n + k + 1..r * n + n];
            let d = f * dot(row, &v);
            row.iter_mut().zip(&v).for_each(|(a, v)| *a -= d * v);
        }
        for r in k + 2..n {
            a[r * n + k] = 0.0;
        }
    }
    let mut h: Vec<C64> = a.iter().map(|&a| C64::new(a, 0.0)).collect();
    let conj = |z: C64| C64::new(z.re, -z.im);
    let sub = |a: C64, b: C64| C64::new(a.re - b.re, a.im - b.im);
    let add = |a: C64, b: C64| C64::new(a.re + b.re, a.im + b.im);
    let one = |z: C64| z.re.abs() + z.im.abs();
    let mut out = vec![C64::new(0.0, 0.0); n];
    let norm = h.iter().fold(0.0, |m, z| fs_spec::fmax(m, one(*z)));
    let mut hi = n;
    let mut tries = 0;
    while hi > 0 {
        let e = hi - 1;
        let mut lo = e;
        while lo > 0 {
            let near = one(h[lo * n + lo]) + one(h[(lo - 1) * n + lo - 1]);
            // (rows of very different size can pass their rounding to each other without end)
            let near = if near > 0.0 && tries < 60 { near } else { norm };
            if one(h[lo * n + lo - 1]) <= f64::EPSILON * near {
                h[lo * n + lo - 1] = C64::new(0.0, 0.0);
                break;
            }
            lo -= 1;
        }
        if lo == e {
            out[e] = h[e * n + e];
            hi -= 1;
            tries = 0;
            continue;
        }
        tries += 1;
        if tries > 200 {
            return Err("the eigenvalues do not converge".into());
        }
        // the eigenvalue of the last 2 x 2 block nearer to its corner
        let (p, q) = (h[(e - 1) * n + e - 1], h[(e - 1) * n + e]);
        let (r, d) = (h[e * n + e - 1], h[e * n + e]);
        let mut shift = d;
        if tries % 12 == 0 {
            shift = C64::new(d.re + one(r), d.im);
        } else {
            let half = sub(p, d);
            let half = C64::new(0.5 * half.re, 0.5 * half.im);
            let qr = mul(q, r);
            let root = sqrt(add(mul(half, half), qr));
            let (s, t) = (add(half, root), sub(half, root));
            let s = if one(s) > one(t) { s } else { t };
            if one(s) > 0.0 {
                shift = sub(d, div(qr, s));
            }
        }
        for i in lo..hi {
            h[i * n + i] = sub(h[i * n + i], shift);
        }
        let mut turns = Vec::with_capacity(e - lo);
        for k in lo..e {
            let (x, y) = (h[k * n + k], h[(k + 1) * n + k]);
            let s = (x.re * x.re + x.im * x.im + y.re * y.re + y.im * y.im).sqrt();
            let (c, s) = if s > 0.0 {
                (C64::new(x.re / s, x.im / s), C64::new(y.re / s, y.im / s))
            } else {
                (C64::new(1.0, 0.0), C64::new(0.0, 0.0))
            };
            for j in k..hi {
                let (x, y) = (h[k * n + j], h[(k + 1) * n + j]);
                h[k * n + j] = add(mul(conj(c), x), mul(conj(s), y));
                h[(k + 1) * n + j] = sub(mul(c, y), mul(s, x));
            }
            turns.push((c, s));
        }
        for (k, (c, s)) in (lo..e).zip(turns) {
            for i in lo..(k + 2).min(hi) {
                let (x, y) = (h[i * n + k], h[i * n + k + 1]);
                h[i * n + k] = add(mul(x, c), mul(y, s));
                h[i * n + k + 1] = sub(mul(y, conj(c)), mul(x, conj(s)));
            }
        }
        for i in lo..hi {
            h[i * n + i] = add(h[i * n + i], shift);
        }
    }
    Ok(out)
}

fn div(a: C64, b: C64) -> C64 {
    // scaled first: b times its conjugate cannot overflow
    let s = 1.0 / (b.re.abs() + b.im.abs());
    let (br, bi) = (b.re * s, b.im * s);
    let d = s / (br * br + bi * bi);
    C64::new((a.re * br + a.im * bi) * d, (a.im * br - a.re * bi) * d)
}

fn sqrt(z: C64) -> C64 {
    let r = size(z);
    if r == 0.0 {
        return z;
    }
    let t = (0.5 * (r + z.re.abs())).sqrt();
    let o = 0.5 * z.im.abs() / t;
    let (re, im) = if z.re >= 0.0 { (t, o) } else { (o, t) };
    C64::new(re, if z.im < 0.0 { -im } else { im })
}

/// The numbers `n` with `tones[i] = n[i] f0` for the largest such `f0`, if `n[0]` is at most `most`.
fn multiples(tones: &[f64], most: u32) -> Option<Vec<u32>> {
    (1..=most).find_map(|n0| {
        let f0 = tones[0] / f64::from(n0);
        (tones.iter())
            .map(|&f| {
                let n = (f / f0).round();
                let near = (f - n * f0).abs() <= MULTIPLE * f;
                (near && (1.0..=f64::from(most)).contains(&n)).then_some(n as u32)
            })
            .collect()
    })
}

/// A solution over several tones on the one time axis of their common period.
struct Common {
    n: Vec<u32>,
    f0: f64,
    /// The highest line in multiples of `f0`, samples of the period.
    top: u32,
    samples: usize,
    v: Spec,
}

impl Common {
    fn new(set: &FreqSet, v: &Spec) -> Option<Common> {
        let n = multiples(&set.base, MAX_COMMON as u32 / 4)?;
        let at: Vec<i64> = (set.lines.iter())
            .map(|l| {
                (l.k.iter().zip(&n))
                    .map(|(&k, &n)| i64::from(k) * i64::from(n))
                    .sum()
            })
            .collect();
        let top = at.iter().map(|k| k.unsigned_abs()).max()?;
        let samples = MIN_GRID.max(2 * (2 * top as usize + 1)).next_power_of_two();
        if samples > MAX_COMMON {
            return None;
        }
        let v = (v.iter())
            .map(|v| {
                let mut o = vec![C64::new(0.0, 0.0); top as usize + 1];
                for (z, &k) in v.iter().zip(&at) {
                    let o = &mut o[k.unsigned_abs() as usize];
                    o.re += z.re;
                    // a mixing product at 0 Hz is its real part; below 0 Hz the conjugate
                    o.im += z.im * k.signum() as f64;
                }
                o
            })
            .collect();
        Some(Common {
            f0: set.base[0] / f64::from(n[0]),
            n,
            top: top as u32,
            samples,
            v,
        })
    }

    /// The period on `more` times the samples, each with the states of the nearest earlier
    /// sample of the tones' own grid.
    fn space(&self, own: &Space, more: usize) -> Space {
        let ns = more * self.samples;
        let set = FreqSet::one(Some((self.f0, self.top))).on_grid(vec![ns]);
        let mut sp = Space::new(set);
        sp.states = (0..ns)
            .map(|j| {
                let at = (self.n.iter().zip(&own.set.grid)).fold(0, |at, (&n, &g)| {
                    let turn = (n as usize * j) % ns;
                    at * g + turn * g / ns
                });
                own.states[at].clone()
            })
            .collect();
        sp
    }
}

/// `.options fs_hbstable=0` takes the check out.
pub(crate) fn stable_option(c: &fs_ir::Circuit) -> Result<bool, fs_dev::api::Decline> {
    let set = |p: &&fs_ir::Param| p.key == "fs_hbstable";
    match c.options.other.iter().rev().find(set).map(|p| &p.value) {
        None => Ok(true),
        Some(fs_ir::Value::Num(v)) if *v == 0.0 || *v == 1.0 => Ok(*v == 1.0),
        Some(_) => Err(super::bad(
            "lt:option:fs_hbstable:invalid",
            "option fs_hbstable must be 0 or 1: does .hb check whether its solution is stable",
        )),
    }
}

/// Separate active parts times unknowns, up to which each of them is followed.
const MAX_OPEN: usize = 1 << 21;
const NO_VALUES: &str = "no values of the devices on a finer time grid";

/// `a0 b0 a1 b1 ..` per entry.
fn mixed(a: &[Vec<f64>], b: &[Vec<f64>]) -> Vec<Vec<f64>> {
    (a.iter().zip(b))
        .map(|(a, b)| a.iter().zip(b).flat_map(|(a, b)| [*a, *b]).collect())
        .collect()
}

fn every_second(v: &[Vec<f64>]) -> Vec<Vec<f64>> {
    v.iter()
        .map(|v| v.iter().step_by(2).copied().collect())
        .collect()
}

/// The mean of a periodic course over each of `n` steps, whose middles are samples: a sample on
/// the border of two belongs to each by half, so all count the same.
fn means(v: &[Vec<f64>], n: usize) -> Vec<Vec<f64>> {
    let mean = |v: &Vec<f64>| {
        let (all, wide) = (v.len(), v.len() / n);
        if wide <= 1 {
            return v.clone();
        }
        let at = |i: usize| v[i % all];
        (0..n)
            .map(|i| {
                let from = i * wide + all - wide / 2;
                let sum =
                    (1..wide).fold(0.5 * (at(from) + at(from + wide)), |s, k| s + at(from + k));
                sum / wide as f64
            })
            .collect()
    };
    v.iter().map(mean).collect()
}

/// `ln |mu|` far below this is only "gone".
const GONE: f64 = -20.0;
/// Growth of the raw multiplier of a large circuit that is no rounding.
const RAW: f64 = 1e-9;
/// Rate in 1/s, frequency in Hz, node.
type Motion = (f64, f64, usize);

/// What one grid shows of a part of the circuit.
#[derive(Default)]
struct Seen {
    ln: f64,
    above: f64,
    clear: bool,
    /// Why this grid proves nothing.
    but: Option<String>,
    /// Frequency (`None`: too fast for one) and node, if it grows.
    motion: Option<(Option<f64>, usize)>,
}

/// A part of the circuit and what is known about it.
struct Part {
    of: Peeled,
    /// Followed exactly.
    exact: bool,
    /// Its energy is never negative ([`power::Bound::stores`]).
    stores: bool,
    /// Samples and `ln` of the growth, grid by grid.
    seen: Vec<(usize, f64)>,
    why: String,
    /// No more grids.
    done: bool,
    /// Rate, frequency, node.
    grows: Option<(f64, Option<f64>, usize)>,
}

impl Part {
    /// The grids have to agree about the growth within a part of its distance to the limit.
    fn judge(&mut self, now: Result<Seen, String>, samples: usize, t: f64) {
        self.grows = None;
        let now = match now {
            Ok(now) => now,
            Err(e) => {
                (self.why, self.done) = (e, true);
                return;
            }
        };
        let ln = fs_spec::fmax(now.ln, GONE);
        let last = self.seen.last().map(|l| l.1);
        let far = (ln - LIMIT).abs();
        let same = last.is_some_and(|l| {
            let d = (l - ln).abs();
            let shrinks = match &self.seen[..] {
                [.., a, b] => d <= 0.5 * (a.1 - b.1).abs(),
                // a linear circuit has no grid, only other roundings
                _ => samples == 1,
            };
            d <= CLOSE * far || d <= 0.5 * far && shrinks
        });
        // after a jump two grids can agree by chance (an exponent that goes through infinity): the
        // next one has to confirm it
        let jumped = matches!(&self.seen[..], [.., a, b]
            if fs_spec::fmax(a.1, b.1) > LIMIT
                && (a.1 - b.1).abs() > 0.5 * fs_spec::fmax(a.1.abs(), b.1.abs()));
        self.seen.push((samples, ln));
        self.why = now.but.unwrap_or_default();
        if self.exact && self.why.is_empty() && jumped && ln > LIMIT {
            self.why = "the growth jumps from grid to grid".into();
        }
        if !self.why.is_empty() || !same {
            // a search that found nothing proves nothing, on a finer grid neither
            self.done = !self.exact && !self.why.is_empty();
            return;
        }
        if ln <= LIMIT {
            self.done = now.above <= LIMIT;
        } else if now.clear {
            let (f, unk) = now.motion.unwrap_or((None, 0));
            self.grows = Some((now.ln / t, f, unk + 1));
            // good enough to name the rate
            self.done = last.is_some_and(|l| (l - ln).abs() <= AGREE * ln);
        }
    }

    fn holds(&self) -> bool {
        self.done && self.why.is_empty() && self.grows.is_none()
    }

    fn numbers(&self, still: bool, t: f64) -> String {
        let last = &self.seen[self.seen.len().saturating_sub(2)..];
        let list: Vec<String> = last.iter().map(|l| format!("{:.2e}", l.1)).collect();
        let grids: Vec<String> = last.iter().map(|l| l.0.to_string()).collect();
        let number = if still {
            format!("ln of the growth in {t:.3e} s is {}", list.join(" or "))
        } else {
            format!(
                "ln of the growth per period is {} with {} time steps",
                list.join(" and "),
                grids.join(" and ")
            )
        };
        if self.why.is_empty() {
            format!("{number}, too close to 0 for that difference")
        } else if self.seen.is_empty() || self.seen.iter().all(|l| l.1 == 0.0) {
            self.why.clone()
        } else {
            format!("{number}; {}", self.why)
        }
    }
}

/// The period of a linear circuit under several tones: that of all together, else of the lowest
/// one. The order of the tones does not matter.
fn whole_time(tones: &[f64]) -> f64 {
    let mut f = tones.to_vec();
    f.sort_unstable_by(f64::total_cmp);
    match multiples(&f, 1 << 16) {
        Some(n) => f64::from(n[0]) / f[0],
        None => 1.0 / f[0],
    }
}

impl<E: Engine> Hb<'_, E> {
    /// Does the solution `v` hold? `g`, `c`: the devices along it on the samples of the set.
    ///
    /// The answer counts when two grids agree about the growth within half of its distance to the
    /// limit; else finer ones are looked at, and in the end nothing is decided.
    pub(super) fn stability(&mut self, v: &Spec, own: Samples<'_>) -> Verdict {
        if let Some(&k) = self.freq.first() {
            let name = &self.p.circuit.instances[self.p.contribs[k].inst as usize].name;
            // a helper part of an element: b1#delay1t
            let name = name.split('#').next().unwrap_or(name);
            return Verdict::Open(format!(
                "{name} has a memory longer than a state (a line, a delay, a Laplace function or an \
                 S-parameter file)"
            ));
        }
        let set = &self.sp.set;
        // nothing changes along the solution: a linear circuit
        let still =
            (own.0.iter().chain(own.1)).all(|v| v.iter().all(|x| x.to_bits() == v[0].to_bits()));
        let common = if set.base.len() > 1 && !still {
            let c = Common::new(set, v);
            if c.is_none() {
                return Verdict::Open(format!(
                    "several tones without a common period of at most {MAX_COMMON} time steps"
                ));
            }
            c
        } else {
            None
        };
        let (t, order) = match &common {
            Some(c) => (1.0 / c.f0, c.top),
            None if still => (whole_time(&set.tones), 0),
            None => (1.0 / set.base[0], set.reach[0]),
        };
        let node: Vec<bool> = (self.p.unk_kind[1..].iter())
            .map(|k| matches!(k, UnknownKind::Node))
            .collect();
        let (whole, parts) = Peeled::new(self);
        let mut parts: Vec<Part> = (parts.into_iter())
            .map(|of| Part {
                of,
                exact: true,
                stores: false,
                seen: Vec::new(),
                why: String::new(),
                done: false,
                grows: None,
            })
            .collect();
        let samples = match &common {
            Some(c) => c.samples,
            None if still => 1,
            None => set.samples(),
        };
        // the result's own samples and those half way between them, in turns: a pulse of a slope
        // that all of the first ones miss is in the others
        let own: Own = if still {
            let one = |v: &[Vec<f64>]| v.iter().map(|v| vec![v[0]]).collect();
            (one(own.0), one(own.1))
        } else if common.is_some() {
            (Vec::new(), Vec::new())
        } else {
            (own.0.to_vec(), own.1.to_vec())
        };
        let half = self.half.take().filter(|_| common.is_none());
        let fine = match half {
            _ if still => Some(own.clone()),
            Some(h) => Some((mixed(&own.0, &h.0), mixed(&own.1, &h.1))),
            None => self.finer(v, common.as_ref(), 2),
        };
        let Some(fine) = fine else {
            return Verdict::Undecided(NO_VALUES.into());
        };
        let own = if common.is_some() {
            (every_second(&fine.0), every_second(&fine.1))
        } else {
            own
        };
        let twice = if still { 1 } else { 2 * samples };
        let power = Power::new(self, &parts);
        let bounds = power.bounds(self, (&fine.0, &fine.1), twice, t);
        for (p, b) in parts.iter_mut().zip(&bounds) {
            p.stores = b.stores;
            if b.ln <= LIMIT {
                p.seen.push((twice, b.ln));
                p.done = true;
            }
        }
        let open = parts.iter().filter(|p| !p.done).count();
        if open * self.p.n > MAX_OPEN {
            return Verdict::Undecided(format!(
                "too large ({open} separate active parts in {} unknowns)",
                self.p.n
            ));
        }
        // the exact flow takes the mean over each step: from the own samples alone, then from all,
        // on grids of 1, 2, 4 .. times `first` steps; the search of large parts each sample
        let first = MIN_GRID.max(2 * order as usize + 1).next_power_of_two();
        let first = first.min(samples);
        let mut left = REFINE;
        for round in 0.. {
            if parts.iter().all(|p| p.done) {
                break;
            }
            let steps = if still { 1 } else { first << round };
            let large = if still { 1 } else { samples << round };
            let mut raw = |n: usize| {
                if n > twice {
                    self.finer(v, common.as_ref(), n / samples)
                } else if n == samples {
                    Some(own.clone())
                } else {
                    Some(fine.clone())
                }
            };
            let mean = |v: &Own| (means(&v.0, steps), means(&v.1, steps));
            let few = if round == 0 {
                Some(mean(&own))
            } else if steps <= twice {
                Some(mean(&fine))
            } else {
                raw(steps)
            };
            // (which parts are large shows on the first grid)
            let many = if round == 0 || parts.iter().any(|p| !p.done && !p.exact) {
                raw(large)
            } else {
                few.clone()
            };
            let (Some(few), Some(many)) = (few, many) else {
                for p in parts.iter_mut().filter(|p| !p.done) {
                    p.why = NO_VALUES.into();
                }
                break;
            };
            if steps > twice {
                // values that were not looked at so far
                let bounds = power.bounds(self, (&few.0, &few.1), steps, t);
                (parts.iter_mut().zip(bounds)).for_each(|(p, b)| p.stores &= b.stores);
            }
            let flow = Flow::new(self, t, (&few.0, &few.1), steps, (&whole, &power));
            // a linear circuit has no grid: twice with other roundings
            let finer = if still && round > 0 { 3.7 } else { 1.0 };
            for p in parts.iter_mut().filter(|p| !p.done) {
                let now = self.look(
                    flow.as_ref(),
                    (finer, round == 0),
                    p,
                    (t, (&many.0, &many.1), large),
                    &node,
                );
                p.judge(now, if p.exact { steps } else { large }, t);
            }
            // a growth is known, and nothing open looks faster
            let last = |p: &Part| p.seen.last().map_or(f64::NEG_INFINITY, |l| l.1);
            let known = (parts.iter().filter(|p| p.done && p.grows.is_some()))
                .map(last)
                .fold(f64::NEG_INFINITY, fs_spec::fmax);
            let grows = known > LIMIT && parts.iter().all(|p| p.done || last(p) <= known);
            if round > 0 && (still || grows) {
                break;
            }
            if steps >= twice {
                if left == 0 {
                    break;
                }
                left -= 1;
            }
        }
        // the fastest growth
        let fast = (parts.iter().filter_map(|p| p.grows)).max_by(|a, b| a.0.total_cmp(&b.0));
        if let Some((rate, f, unk)) = fast {
            return Verdict::Grows { rate, f, unk };
        }
        let last = |p: &Part| p.seen.last().map_or(f64::INFINITY, |l| l.1);
        match (parts.iter().filter(|p| !p.holds())).max_by(|a, b| last(a).total_cmp(&last(b))) {
            None => Verdict::Holds,
            Some(p) if p.seen.is_empty() => Verdict::Open(p.why.clone()),
            Some(p) => Verdict::Undecided(p.numbers(still, t)),
        }
    }

    /// One part on one grid.
    fn look(
        &self,
        flow: Result<&Flow<'_, '_, E>, &String>,
        (finer, first): (f64, bool),
        p: &mut Part,
        (t, s, large): (f64, Samples<'_>, usize),
        node: &[bool],
    ) -> Result<Seen, String> {
        let flow = flow.map_err(|e| e.clone())?;
        let frame = flow.frame(&p.of, p.stores)?;
        let r = frame.states();
        let work = flow.steps() * r * r * r;
        if first {
            p.exact = r <= DENSE && work <= WORK;
        }
        if !p.exact {
            return if large == 1 {
                self.still(t, s, &p.of, flow.fastest(), node)
            } else {
                let at: Vec<usize> = (0..large).collect();
                self.multiplier(flow, t, s, &at, &p.of, node)
            };
        }
        if work > 4 * WORK {
            return Err(format!("too large for a finer grid ({r} states)"));
        }
        let doubt = flow.doubt(&frame);
        let mut seen = Seen {
            ln: f64::NEG_INFINITY,
            above: f64::NEG_INFINITY,
            clear: true,
            ..Seen::default()
        };
        let mut open = None;
        let blocks = flow.blocks(frame)?;
        let alone = blocks.len() == 1;
        for frame in blocks {
            let mut now = match self.flow(flow, frame, finer, node) {
                Err(why) if !alone => {
                    open = open.or(Some(why));
                    continue;
                }
                now => now?,
            };
            open = open.or(now.but.take().inspect(|_| {
                // what it shows is no number to report
                now.motion = None;
            }));
            let above = fs_spec::fmax(seen.above, now.above);
            // a clear growth counts before one that is not
            let better = (now.motion.is_some(), now.ln) > (seen.motion.is_some(), seen.ln);
            if better {
                seen = now;
            }
            seen.above = above;
        }
        if seen.motion.is_none() {
            seen.but = open;
        }
        if seen.but.is_none() && seen.ln <= LIMIT && doubt {
            seen.but = Some(
                "capacitors far apart in size leave a charge of the size of the rounding, which \
                 may be a state of its own or none"
                    .into(),
            );
        }
        Ok(seen)
    }

    /// Few states: the exact flow.
    fn flow(
        &self,
        flow: &Flow<'_, '_, E>,
        frame: flow::Frame,
        finer: f64,
        node: &[bool],
    ) -> Result<Seen, String> {
        let look = flow.look(frame, finer)?;
        let hidden = look.ln <= LIMIT && look.above > LIMIT || look.ln > LIMIT && !look.clear;
        let mut but = hidden.then(|| {
            format!(
                "on the way through the period a deviation grows by a factor of exp({:.0}), and beside \
                 that rounding hides what is left at its end",
                look.hides
            )
        });
        if look.pole {
            but = Some(POLE.into());
        }
        let motion = if look.ln > LIMIT && but.is_none() {
            let (unk, f, sure) = flow.motion(&look, node)?;
            if !sure {
                but = Some(
                    "an oscillation turns by more than a radian per time step while the circuit changes"
                        .into(),
                );
            }
            sure.then_some((Some(f), unk))
        } else {
            None
        };
        let seen = Seen {
            ln: look.ln,
            above: look.above,
            clear: look.clear,
            but,
            motion,
        };
        Ok(seen)
    }

    /// Many states: the multiplier farthest out by the trapezoidal rule. It finds a growth, but as
    /// it squeezes what is fast against the samples it never shows that there is none.
    fn multiplier(
        &self,
        flow: &Flow<'_, '_, E>,
        t: f64,
        s: Samples<'_>,
        at: &[usize],
        of: &Peeled,
        node: &[bool],
    ) -> Result<Seen, String> {
        let m = Period::new(self, t, s, at, 2.0 * at.len() as f64 / t, of)?;
        let mut seen = Seen {
            clear: true,
            ..Seen::default()
        };
        match m.outermost(RAW) {
            Ok(Some((mu, v))) if ln(size(mu)) > RAW => {
                let (unk, rate, f) = m.shape(mu, &v, node);
                seen.ln = rate * t;
                seen.motion = Some((Some(f), unk));
            }
            Ok(_) => {}
            Err(why) if why == OVERFLOW => {
                let (growth, unk) = m.runaway(node).ok_or(why)?;
                seen.ln = growth;
                seen.motion = Some((None, unk));
            }
            Err(why) => return Err(why),
        }
        if seen.ln <= LIMIT {
            seen.but = Some(m.large());
        } else {
            // (where that cannot be told either there is no number)
            let per = Period::new(self, t, s, at, flow.top(), of);
            if per.is_ok_and(|p| !flow::turns(&p)) {
                return Ok(seen);
            }
            (seen.but, seen.motion) = (Some(POLE.into()), None);
        }
        Ok(seen)
    }

    /// Many states of a linear circuit: single steps of very different lengths, each shows the
    /// growing exponents near its own rate. `(1 + z h/2) / (1 - z h/2)` is outside the circle exactly
    /// for those that grow.
    fn still(
        &self,
        t: f64,
        s: Samples<'_>,
        of: &Peeled,
        most: f64,
        node: &[bool],
    ) -> Result<Seen, String> {
        let step = |two: f64| -> Result<(Period, Option<Motion>), String> {
            let m = Period::new(self, t, s, &[0], two, of)?;
            let mut found = None;
            if let Some((mu, v)) = m.outermost(RAW)?.filter(|m| ln(size(m.0)) > RAW) {
                let one = |s: f64| C64::new(mu.re + s, mu.im);
                let z = div(one(-1.0), one(1.0));
                let f = (two * z.im).abs() / (2.0 * std::f64::consts::PI);
                found = Some((two * z.re, f, m.shape(mu, &v, node).0));
            }
            Ok((m, found))
        };
        let mut seen = Seen {
            clear: true,
            ..Seen::default()
        };
        let mut two = 2.0 / t;
        loop {
            let (m, found) = step(two)?;
            if let Some((rate, f, unk)) = found.filter(|f| f.0 * t > LIMIT) {
                // the same with another step
                let again = step(1.7 * two)?.1;
                if again.is_some_and(|a| (a.0 - rate).abs() <= AGREE * rate) {
                    (seen.ln, seen.motion) = (rate * t, Some((Some(f), unk)));
                    return Ok(seen);
                }
            }
            if two > most {
                seen.but = Some(m.large());
                return Ok(seen);
            }
            two *= 30.0;
        }
    }

    /// The devices along `v`, or along the common period of its tones, on `more` times the samples.
    fn finer(&mut self, v: &Spec, common: Option<&Common>, more: usize) -> Option<Own> {
        let sp = if let Some(c) = common {
            c.space(&self.sp, more)
        } else {
            let set = &self.sp.set;
            let grid: Vec<usize> = set.grid.iter().map(|g| more * g).collect();
            if grid.iter().product::<usize>() > MAX_SAMPLES {
                return None;
            }
            let mut sp = Space::new(set.on_grid(grid));
            sp.take_states(&self.sp);
            sp
        };
        let v = common.map_or(v, |c| &c.v);
        let own = std::mem::replace(&mut self.sp, sp);
        // the states come from a sample nearby: until no junction is limited any more
        let o = (0..LOADS).find_map(|_| match self.load(v, false, false) {
            Ok(o) if o.limited > 0 => None,
            o => Some(o.ok()),
        });
        self.sp = own;
        o.flatten().map(|o| (o.g, o.c))
    }

    /// The line for the log, if there is something to say.
    pub(super) fn stability_note(
        &mut self,
        v: &Spec,
        own: Samples<'_>,
        now: Samples<'_>,
    ) -> Option<String> {
        let name = |k: u32| &self.p.circuit.instances[k as usize].name;
        if let Some(k) = self.jumps.as_ref().err().copied().or(self.between.touched) {
            let why = "switches in a way that could not be followed";
            return Some(format!(
                "NOTICE: .hb: stability not checked: {} {why}",
                name(k)
            ));
        }
        if let Some(k) = self.jump_loop(v, own, now) {
            return Some(format!(
                "NOTICE: .hb: stability not checked: {} switches faster than the time samples \
                 show, at an instant that depends on the state; .tran shows whether the state holds",
                name(k)
            ));
        }
        match self.stability(v, own) {
            Verdict::Holds => None,
            Verdict::Open(why) => Some(format!("NOTICE: .hb: stability not checked: {why}")),
            Verdict::Undecided(why) => Some(format!(
                "NOTICE: .hb: stability not decided: {why}; .tran shows whether the state holds"
            )),
            Verdict::Grows { rate, f, unk } => Some(format!(
                "WARNING: .hb: the solution is not stable: a small deviation at {} grows at \
                 {rate:.2e} 1/s {}; the circuit leaves this state, run .tran to see where it goes",
                self.p.unknown_names()[unk],
                match f {
                    Some(f) if f * 1e3 > rate => format!("and oscillates near {f:.3e} Hz"),
                    Some(_) => "without oscillation (0 Hz)".into(),
                    None => "(too fast to name a frequency)".into(),
                }
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use fs_lu::C64;

    use super::{eigenvalues, multiples, size, vector};

    /// Rounded frequencies find their divisor, a near miss has none.
    #[test]
    fn common_divisor() {
        let f = |t: &[f64]| multiples(t, 2048);
        assert_eq!(f(&[100e6, 110e6]), Some(vec![10, 11]));
        assert_eq!(f(&[100e6, 100e6 * 1.1]), Some(vec![10, 11]));
        assert_eq!(f(&[0.1 + 0.2, 0.1, 0.7]), Some(vec![3, 1, 7]));
        assert_eq!(f(&[1e6, 2e6]), Some(vec![1, 2]));
        assert_eq!(f(&[1e9 / 3.0, 1e9 / 7.0]), Some(vec![7, 3]));
        assert_eq!(f(&[2047.0, 2048.0]), Some(vec![2047, 2048]));
        for near in [1e-11, 1e-9, 1e-7, 1e-5] {
            assert_eq!(f(&[100e6, 110e6 * (1.0 + near)]), None, "{near}");
        }
        assert_eq!(f(&[80e6, 80e6 + 1e3]), None);
        assert_eq!(f(&[80e6, 1e3]), None);
        assert_eq!(f(&[1.0, std::f64::consts::SQRT_2]), None);
    }

    /// Known values: a companion matrix of (x - 1)(x + 2)(x^2 - 2 x + 5), a rotation with growth,
    /// and for a larger one trace and residuals.
    #[test]
    fn eigenvalues_are_right() {
        // x^4 - x^3 + x^2 + 9 x - 10
        let a = [
            1.0, -1.0, -9.0, 10.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0,
        ];
        let mu = eigenvalues(&a, 4).unwrap();
        for want in [(1.0, 0.0), (-2.0, 0.0), (1.0, 2.0), (1.0, -2.0)] {
            let near = |m: &C64| size(C64::new(m.re - want.0, m.im - want.1)) < 1e-13;
            assert!(mu.iter().any(near), "{want:?} in {mu:?}");
        }
        // parts that are nothing beside the rest
        let a = [
            1.0, 0.0, 0.0, 0.0, 3e-190, 1e-180, 2e-180, 1e-185, 0.0, 5e-181, 3e-180, 0.0, 0.0,
            1e-190, 0.0, 4e-200,
        ];
        assert_eq!(size(eigenvalues(&a, 4).unwrap()[0]), 1.0);
        let n = 40;
        let mut s = 7u64;
        let a: Vec<f64> = (0..n * n)
            .map(|_| {
                s = (s.wrapping_mul(6364136223846793005)).wrapping_add(1442695040888963407);
                (s >> 40) as f64 / 16777216.0 - 0.5
            })
            .collect();
        let mu = eigenvalues(&a, n).unwrap();
        let trace: f64 = (0..n).map(|i| a[i * n + i]).sum();
        let sum = (mu.iter()).fold((0.0, 0.0), |s, m| (s.0 + m.re, s.1 + m.im));
        assert!(
            (sum.0 - trace).abs() < 1e-12 && sum.1.abs() < 1e-12,
            "{sum:?} {trace}"
        );
        for &m in &mu {
            let z = vector(&a, n, m);
            for r in 0..n {
                let (mut re, mut im) = (0.0, 0.0);
                for c in 0..n {
                    re += a[r * n + c] * z[c].re;
                    im += a[r * n + c] * z[c].im;
                }
                re -= m.re * z[r].re - m.im * z[r].im;
                im -= m.re * z[r].im + m.im * z[r].re;
                assert!(re.abs() + im.abs() < 1e-11, "{m:?}: {re:e} {im:e}");
            }
        }
    }
}

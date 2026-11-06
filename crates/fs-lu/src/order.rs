//! Ordering (design "B"). Deterministic: ties are broken by explicit keys, no
//! iteration order of a hash container reaches a result.
//!
//! **S1, structure only** ([`static_sequence`]):
//! 1. Partition: a row (column) is N if it receives an ITER contribution. A unit (r, c) is L only
//!    if row r and column c are both L.
//! 2. Matching (MC21-style): every column with a structural diagonal is matched to it (ascending);
//!    then each unmatched column, ascending, by a depth-first augmenting path: a column first
//!    takes its smallest free row (look-ahead, once when the column is reached), otherwise its
//!    rows are visited in ascending order (each row at most once per augmentation).
//! 3. Minimum degree on the symmetrized unit graph (edge c1-c2 if A(m(c1), c2) or A(m(c2), c1)
//!    is structural) with explicit fill (the eliminated unit's neighbours become a clique); key
//!    (class, degree, column) with class L = 0 before N = 1. FSSPEC-2 ([`LPhase::Capped`]): the
//!    class key holds only while the minimum-degree L unit's degree d has `d * d <= cap`.
//!
//! The rule ([`LPhase`]) is part of the [`StaticSeq`] and governs its reorders: under FSSPEC-2
//! the Markowitz L phase also ends when the best L x L product exceeds the cap, and `p` is the
//! leading run of steps with an L pivot row and an L pivot column.
//!
//! **Reorder point, numeric** ([`order_numeric`]): a right-looking elimination of the active
//! submatrix in the spec arithmetic (per active entry `a` and `acc`; at step k:
//! `acc_it = fma(L(i,k), U(k,t), acc_it)`, fill starting at `a = +0.0, acc = +0.0`). Because every
//! entry accumulates the same pairs in the same order k ascending, its values are bitwise those of
//! the left-looking factorization (schedule freedom), so the static check sees exactly
//! the pivots the factor will produce.
//! - Static path: the static pivot (r, c) at step s is accepted if `v = a - acc` is finite,
//!   non-zero, `|v| >= pivtol` and `|v| >= pivrel * cmax(c)`, `cmax(c)` = max over active rows of
//!   `|a_ic - acc_ic|` (NaN if any of them is NaN, which rejects).
//! - At the first failing step every remaining step is a Markowitz search. Candidates: active
//!   entries passing the same test (FSSPEC-1, `OrderRules::PROPOSED`: a pivot whose active row
//!   is a singleton passes on the absolute test alone), restricted to L rows x L columns while
//!   the L phase lasts (the phase ends when no such candidate exists; the remaining rows and
//!   columns join N). Smallest Markowitz product (r_i - 1)(c_t - 1) (active structural counts),
//!   then largest |v|, then smallest column, then smallest row. No candidate:
//!   `Singular { col: smallest active }`. (Diagnostic rules `OrderRules::FSSPEC1`: diagonal
//!   candidates, row == column in IR numbering, win over off-diagonal ones.)
//!
//! **Two engines, identical results.** [`Engine`] is the reference: the rules written out with
//! full scans per Markowitz step (O(n + nnz) per step; T0 and the differential tests use it).
//! [`Fast`] (Tier::Tape) keeps the same state and multiply-adds in unsorted lists with a position
//! map ([`Act`]: an elimination costs O(pivot row + pivot column + updates), not the length of
//! every updated row), caches column maxima and keeps lazy heaps of candidates keyed by the full
//! Markowitz key; see its docs for why the pick and the values are the reference's. T0 vs T1 (check mode, `verify::differential`, the fuzzers)
//! compares the two engines bitwise at every reorder point.

use std::cmp::Reverse;
use std::collections::{BTreeSet, BinaryHeap};

use crate::pattern::{Csr, NONE};
use crate::scalar::Scalar;
use crate::{LPhase, LuError, PivotParams, S1Order, pivot_ok};

#[derive(Clone, Debug)]
pub(crate) struct StaticSeq {
    pub piv_row: Vec<u32>,
    pub piv_col: Vec<u32>,
    /// L units at the front.
    pub p: usize,
    /// The rule this sequence was built with; reorders follow it.
    pub lphase: crate::LPhase,
}

/// MC21-style deterministic matching. Returns `mrow[c]` = row matched to column c.
pub(crate) fn match_columns(csr: &Csr) -> Result<Vec<u32>, LuError> {
    match_columns_pref(csr, None)
}

/// Branch pivot rule ratio: see [`branch_order`]. The branch current
/// formed through a row of weight `w` next to a row of weight `w0` carries a cancellation error of
/// about `eps * w / w0` relative; the rule acts only where that exceeds ~1e-6 (`eps * 1e10`), far
/// below reltol but visible in .meas digits. At 1e6 it also moved harmless columns (LTC4009
/// examples: ratio 3e7 at weight 3e-4, a different sequence that failed the transient).
pub(crate) const BRANCH_RATIO: f64 = 1e10;

/// Weight of row `r` for a column `c` without a structural diagonal: the largest magnitude of
/// the row's entries in other columns that have a structural diagonal, `mag(pidx)` per pattern
/// entry (NaN: +inf). Entries in columns without a structural diagonal (other branch currents)
/// are left out: they are +-1 incidences or dimensionless gains that multiply a current,
/// not conductances that multiply a node voltage, so they carry no `eps * g * |V|` cancellation
/// (as in the LTC7149 demos: many 1.0 incidences of other sources' branch currents).
pub(crate) fn row_weight(csr: &Csr, r: u32, c: u32, mag: &dyn Fn(u32) -> f64) -> f64 {
    row_weight_ex(csr, r, c, mag, true)
}

/// Coupling weight of row `r` for the branch column `c`: [`row_weight`] without the row's own
/// diagonal. Pivoting the branch current on row r forms it from the row's other terms;
/// a cancellation `g * Va - g * Vb` needs a coupling conductance to another node, while a row
/// whose only large term is its own diagonal (a node tied to ground by 1 S) gives the current
/// as one product with a relative error of eps (LTC4009 examples: a 1 S diagonal row next to a
/// 1.1e-11 S row fired the ratio and raised the Newton failures by half).
pub(crate) fn row_coupling(csr: &Csr, r: u32, c: u32, mag: &dyn Fn(u32) -> f64) -> f64 {
    row_weight_ex(csr, r, c, mag, false)
}

fn row_weight_ex(csr: &Csr, r: u32, c: u32, mag: &dyn Fn(u32) -> f64, own: bool) -> f64 {
    let (cols, base) = csr.row(r as usize);
    let mut w = 0.0f64;
    for (k, &j) in cols.iter().enumerate() {
        if j != c && (own || j != r) && csr.find(j, j).is_some() {
            let m = mag(base + k as u32);
            w = if m.is_nan() {
                f64::INFINITY
            } else if m > w {
                m
            } else {
                w
            };
            if w == f64::INFINITY {
                break;
            }
        }
    }
    w
}

/// Branch pivot rule: the visiting order of the rows of a column `c`
/// without a structural diagonal (a 0 V source / VCVS branch column) in the matching. Default:
/// ascending row. With values (`mag`), if some row's [`row_coupling`] exceeds [`BRANCH_RATIO`]
/// times the smallest [`row_weight`] of the column's rows (all weights finite, smallest > 0), the rows are visited by
/// ascending (weight, row): the branch current is then pivoted on the terminal
/// row whose other entries are small, so back substitution does not form it as the difference of
/// two large terms (`i = g * (Va - Vb)` across a sub-mOhm resistor, error `eps * g * |V|`).
pub(crate) fn branch_order(csr: &Csr, c: u32, mag: Option<&dyn Fn(u32) -> f64>) -> Vec<u32> {
    let rows = csr.col(c as usize).0;
    let Some(mag) = mag else {
        return rows.to_vec();
    };
    if rows.len() < 2 {
        return rows.to_vec();
    }
    let w: Vec<f64> = rows.iter().map(|&r| row_weight(csr, r, c, mag)).collect();
    if w.iter().any(|x| !x.is_finite()) {
        return rows.to_vec();
    }
    let wmin = w
        .iter()
        .copied()
        .fold(f64::INFINITY, |a, x| if x < a { x } else { a });
    // wmin == 0 (a row whose other entries are all exactly 0 at this iterate): the ratio carries
    // no magnitude information, so the rule does not act (6ad9ef31 failed the
    // transient with sequences moved on 0-weight rows; every ratio up to 1e300 fired there).
    if wmin <= 0.0
        || !rows
            .iter()
            .any(|&r| row_coupling(csr, r, c, mag) > BRANCH_RATIO * wmin)
    {
        return rows.to_vec();
    }
    let mut k: Vec<usize> = (0..rows.len()).collect();
    k.sort_by(|&a, &b| w[a].total_cmp(&w[b]).then(rows[a].cmp(&rows[b])));
    k.into_iter().map(|i| rows[i]).collect()
}

/// [`match_columns`] with the branch pivot rule ([`branch_order`]) when `mag` is given: only
/// the columns without a structural diagonal change their row visiting order (look-ahead and
/// augmenting search).
pub(crate) fn match_columns_pref(
    csr: &Csr,
    mag: Option<&dyn Fn(u32) -> f64>,
) -> Result<Vec<u32>, LuError> {
    let n = csr.n;
    let mut mrow = vec![NONE; n];
    let mut rmatch = vec![NONE; n];
    for c in 0..n {
        if csr.find(c as u32, c as u32).is_some() {
            mrow[c] = c as u32;
            rmatch[c] = c as u32;
        }
    }
    let mut visit = vec![NONE; n];
    let mut stack: Vec<(u32, u32)> = Vec::new(); // (column, next row position)
    let mut via: Vec<u32> = Vec::new(); // via[k-1] = row through which stack[k] was reached
    let free_row = |rmatch: &[u32], c: u32| -> u32 {
        csr.col(c as usize)
            .0
            .iter()
            .copied()
            .find(|&r| rmatch[r as usize] == NONE)
            .unwrap_or(NONE)
    };
    for c0 in 0..n as u32 {
        if mrow[c0 as usize] != NONE {
            continue;
        }
        stack.clear();
        via.clear();
        stack.push((c0, 0));
        let rows0 = mag.map(|m| branch_order(csr, c0, Some(m)));
        let mut found = match &rows0 {
            Some(r0) => r0
                .iter()
                .copied()
                .find(|&r| rmatch[r as usize] == NONE)
                .unwrap_or(NONE),
            None => free_row(&rmatch, c0),
        };
        while found == NONE {
            let Some(&(cc, pos)) = stack.last() else {
                break;
            };
            let rows = match &rows0 {
                Some(r0) if cc == c0 => r0.as_slice(),
                _ => csr.col(cc as usize).0,
            };
            let mut next = None;
            for (k, &r) in rows.iter().enumerate().skip(pos as usize) {
                if visit[r as usize] != c0 {
                    next = Some((k, r));
                    break;
                }
            }
            match next {
                Some((k, r)) => {
                    visit[r as usize] = c0;
                    stack.last_mut().expect("non-empty").1 = k as u32 + 1;
                    let c2 = rmatch[r as usize];
                    via.push(r);
                    stack.push((c2, 0));
                    found = free_row(&rmatch, c2);
                }
                None => {
                    stack.pop();
                    via.pop();
                }
            }
        }
        if found == NONE {
            return Err(LuError::StructurallySingular { col: c0 });
        }
        let mut r = found;
        for k in (0..stack.len()).rev() {
            let cc = stack[k].0;
            mrow[cc as usize] = r;
            rmatch[r as usize] = cc;
            if k > 0 {
                r = via[k - 1];
            }
        }
    }
    Ok(mrow)
}

/// One neighbour update of an explicit elimination graph: `best` (with former neighbours `nb`)
/// was eliminated; `adj[x] := (adj[x] ∪ nb) \ {x, best}` as a set (the graph is symmetric, so
/// best is in adj[x]).
fn elim_update(adj: &mut [Vec<u32>], aidx: &mut [ListIdx], x: usize, best: usize, nb: &[u32]) {
    let a = &adj[x];
    let rp = aidx[x]
        .find(best as u32, a.len(), |q| a[q])
        .expect("fs-lu: symmetric unit graph");
    aidx[x].removing(rp, a.len(), |q| a[q]);
    adj[x].swap_remove(rp);
    for &y in nb {
        let a = &adj[x];
        if y as usize != x && aidx[x].find(y, a.len(), |q| a[q]).is_none() {
            adj[x].push(y);
            let a = &adj[x];
            aidx[x].pushed(a.len(), |q| a[q]);
        }
    }
}

/// G14 lower bound of the factor multiply-adds of a sequence while [`min_degree`] builds it
/// The symmetric core `S = P ∩ P^T` of the matched pattern `P` (`P(c, c2)` =
/// `A(m(c), c2)`, diagonal structural) is a subgraph of `P`'s directed graph, so for the same
/// elimination order every fill path of `S` is one of `P`: the filled `S` is inside the filled
/// `P` (L and U both). At step k the eliminated unit's neighbours in the filled `S` (`d` of them,
/// all later) give `d` L entries in column k and `d` U entries in row k, so `d * d` of the pairs
/// the layout counts ([`crate::program`]: entry (i, t) has one pair per k < min(i, t) with
/// L(i, k) and U(k, t)); `n + 2 * sum d` entries are in L+U. Both sums are lower bounds of the
/// exact counts, so a bound above the budget (or the entries cap) declines exactly what the
/// layout would decline, only earlier: the ordering stops after O(budget) work instead of
/// O(all multiply-adds) (rcgrid_1M 83 s, nand4_1M ~490 s in the ordering alone).
struct CoreBound {
    /// The explicit elimination graph of `S`; `None` when `S` is the whole unit graph
    /// (structurally symmetric `P`): then `d` is the unit graph's own degree.
    graph: Option<(Vec<Vec<u32>>, Vec<ListIdx>)>,
    budget: u64,
    fma: u64,
    entries: u64,
    nnz: u64,
}

impl CoreBound {
    fn new(csr: &Csr, mrow: &[u32], adj: &[Vec<u32>], budget: u64) -> CoreBound {
        let n = csr.n;
        let mut core: Vec<Vec<u32>> = vec![Vec::new(); n];
        let mut edges = 0usize;
        for c in 0..n {
            for &c2 in csr.row(mrow[c] as usize).0 {
                let back = || {
                    csr.row(mrow[c2 as usize] as usize)
                        .0
                        .binary_search(&(c as u32))
                        .is_ok()
                };
                if (c2 as usize) > c && back() {
                    core[c].push(c2);
                    core[c2 as usize].push(c as u32);
                    edges += 1;
                }
            }
        }
        let gedges = adj.iter().map(Vec::len).sum::<usize>() / 2;
        let graph = (edges != gedges).then(|| {
            let mut idx = vec![ListIdx::default(); n];
            for (x, a) in core.iter().enumerate() {
                if a.len() > SHORT {
                    idx[x].rebuild(a.len(), |q| a[q]);
                }
            }
            (core, idx)
        });
        CoreBound {
            graph,
            budget,
            fma: 0,
            entries: n as u64,
            nnz: csr.nnz() as u64,
        }
    }

    /// Eliminate `best` (its unit-graph neighbours were `nb`); the G14 decline once a bound is
    /// over the budget or the entries cap.
    fn step(&mut self, best: usize, nb: &[u32], n: usize) -> Result<(), LuError> {
        let d = match &mut self.graph {
            None => nb.len(),
            Some((adj, idx)) => {
                let nbs = std::mem::take(&mut adj[best]);
                idx[best] = ListIdx::default();
                for &x in &nbs {
                    elim_update(adj, idx, x as usize, best, &nbs);
                }
                nbs.len()
            }
        } as u64;
        self.fma = self.fma.saturating_add(d * d);
        self.entries = self.entries.saturating_add(2 * d);
        if self.fma > self.budget || self.entries > fs_spec::guards::G14_LU_ENTRIES_CAP {
            return Err(LuError::TooLarge(crate::LuSize {
                n: n as u64,
                fma: self.fma,
                entries: self.entries.max(self.nnz),
                budget: self.budget,
                exact: false,
                looped: false,
            }));
        }
        Ok(())
    }
}

/// Constrained minimum degree on the unit graph. Returns the unit (column) order.
/// [`LPhase::All`]: key (class, degree, column), L = 0 before N = 1. [`LPhase::Capped`]: the same
/// while the L phase lasts; it ends when no L unit is left or the minimum-degree L unit has
/// degree `d` with `d * d > cap`, and from then on the key is (degree, column) for every unit.
/// `budget` (G14, `min(max_fma, G14_LU_FMA_CAP)`): stop with [`LuError::TooLarge`] once the
/// [`CoreBound`] of the order so far exceeds it (the layout would decline the sequence); the
/// order itself does not depend on it. With `amd_rest` the bound ends at the AMD switch.
pub(crate) fn min_degree(
    csr: &Csr,
    mrow: &[u32],
    unit_n: &[bool],
    lphase: LPhase,
    amd_rest: bool,
    budget: Option<u64>,
) -> Result<Vec<u32>, LuError> {
    min_degree_bound(csr, mrow, unit_n, lphase, amd_rest, budget).map(|r| r.0)
}

/// [`min_degree`] and its final [`CoreBound`] (with a budget).
fn min_degree_bound(
    csr: &Csr,
    mrow: &[u32],
    unit_n: &[bool],
    lphase: LPhase,
    amd_rest: bool,
    budget: Option<u64>,
) -> Result<(Vec<u32>, Option<CoreBound>), LuError> {
    let n = csr.n;
    let mut adj: Vec<Vec<u32>> = vec![Vec::new(); n];
    for c in 0..n {
        let r = mrow[c] as usize;
        for &c2 in csr.row(r).0 {
            if c2 as usize != c {
                adj[c].push(c2);
                adj[c2 as usize].push(c as u32);
            }
        }
    }
    for a in adj.iter_mut() {
        a.sort_unstable();
        a.dedup();
    }
    // adjacency lists stay unsorted from here on, long ones with a hash index, so a neighbour
    // update costs O(|nb|), not O(|adj[x]|) (a supply node's list reaches 10^4)
    let mut aidx = vec![ListIdx::default(); n];
    for (x, a) in adj.iter().enumerate() {
        if a.len() > SHORT {
            aidx[x].rebuild(a.len(), |q| a[q]);
        }
    }
    // phase_l only ever turns false under LPhase::Capped
    let mut phase_l = true;
    let key =
        |c: usize, d: usize, phase_l: bool| ((phase_l && unit_n[c]) as u8, d as u32, c as u32);
    let mut set: BTreeSet<(u8, u32, u32)> = (0..n).map(|c| key(c, adj[c].len(), true)).collect();
    let mut order = Vec::with_capacity(n);
    let mut bound = budget.map(|b| CoreBound::new(csr, mrow, &adj, b));
    loop {
        if let (true, Some(cap), Some(&(class, d, _))) = (phase_l, lphase.cap(), set.first()) {
            if class == 1 || (d as u64) * (d as u64) > cap {
                phase_l = false;
                if amd_rest {
                    // FSSPEC-2: the remainder (with the L phase's fill) is ordered by AMD;
                    // local ids ascend with the unit index
                    let mut rest: Vec<u32> = set.iter().map(|&(_, _, c)| c).collect();
                    rest.sort_unstable();
                    let mut loc = vec![NONE; n];
                    for (k, &c) in rest.iter().enumerate() {
                        loc[c as usize] = k as u32;
                    }
                    let g: Vec<Vec<u32>> = rest
                        .iter()
                        .map(|&c| {
                            let mut a: Vec<u32> =
                                adj[c as usize].iter().map(|&x| loc[x as usize]).collect();
                            a.sort_unstable();
                            a
                        })
                        .collect();
                    order.extend(amd(g, None).into_iter().map(|k| rest[k as usize]));
                    return Ok((order, bound));
                }
                set = std::mem::take(&mut set)
                    .into_iter()
                    .map(|(_, d, c)| (0, d, c))
                    .collect();
            }
        }
        let Some(first) = set.pop_first() else {
            break;
        };
        let best = first.2 as usize;
        order.push(best as u32);
        let nb = std::mem::take(&mut adj[best]);
        aidx[best] = ListIdx::default();
        for &x in &nb {
            let x = x as usize;
            set.remove(&key(x, adj[x].len(), phase_l));
            elim_update(&mut adj, &mut aidx, x, best, &nb);
            set.insert(key(x, adj[x].len(), phase_l));
        }
        if let Some(b) = &mut bound {
            b.step(best, &nb, n)?;
        }
    }
    Ok((order, bound))
}

/// Reference [`min_degree`] (sorted merges per neighbour update; the tests compare the two).
#[cfg(test)]
pub(crate) fn min_degree_merge(
    csr: &Csr,
    mrow: &[u32],
    unit_n: &[bool],
    lphase: LPhase,
    amd_rest: bool,
) -> Vec<u32> {
    let n = csr.n;
    let mut adj: Vec<Vec<u32>> = vec![Vec::new(); n];
    for c in 0..n {
        let r = mrow[c] as usize;
        for &c2 in csr.row(r).0 {
            if c2 as usize != c {
                adj[c].push(c2);
                adj[c2 as usize].push(c as u32);
            }
        }
    }
    for a in adj.iter_mut() {
        a.sort_unstable();
        a.dedup();
    }
    // phase_l only ever turns false under LPhase::Capped
    let mut phase_l = true;
    let key =
        |c: usize, d: usize, phase_l: bool| ((phase_l && unit_n[c]) as u8, d as u32, c as u32);
    let mut set: BTreeSet<(u8, u32, u32)> = (0..n).map(|c| key(c, adj[c].len(), true)).collect();
    let mut order = Vec::with_capacity(n);
    let mut merged: Vec<u32> = Vec::new();
    loop {
        if let (true, Some(cap), Some(&(class, d, _))) = (phase_l, lphase.cap(), set.first()) {
            if class == 1 || (d as u64) * (d as u64) > cap {
                phase_l = false;
                if amd_rest {
                    // FSSPEC-2: the remainder (with the L phase's fill) is ordered by AMD;
                    // local ids ascend with the unit index
                    let mut rest: Vec<u32> = set.iter().map(|&(_, _, c)| c).collect();
                    rest.sort_unstable();
                    let mut loc = vec![NONE; n];
                    for (k, &c) in rest.iter().enumerate() {
                        loc[c as usize] = k as u32;
                    }
                    let g: Vec<Vec<u32>> = rest
                        .iter()
                        .map(|&c| adj[c as usize].iter().map(|&x| loc[x as usize]).collect())
                        .collect();
                    order.extend(amd(g, None).into_iter().map(|k| rest[k as usize]));
                    return order;
                }
                set = std::mem::take(&mut set)
                    .into_iter()
                    .map(|(_, d, c)| (0, d, c))
                    .collect();
            }
        }
        let Some(first) = set.pop_first() else {
            break;
        };
        let best = first.2 as usize;
        order.push(best as u32);
        let nb = std::mem::take(&mut adj[best]);
        for &x in &nb {
            let x = x as usize;
            set.remove(&key(x, adj[x].len(), phase_l));
            // adj[x] := (adj[x] ∪ nb) \ {x, best}, sorted
            merged.clear();
            let (a, b) = (&adj[x], &nb);
            let (mut i, mut j) = (0, 0);
            while i < a.len() || j < b.len() {
                let v = if j >= b.len() || (i < a.len() && a[i] < b[j]) {
                    i += 1;
                    a[i - 1]
                } else if i >= a.len() || b[j] < a[i] {
                    j += 1;
                    b[j - 1]
                } else {
                    i += 1;
                    j += 1;
                    a[i - 1]
                };
                if v as usize != x && v as usize != best {
                    merged.push(v);
                }
            }
            std::mem::swap(&mut adj[x], &mut merged);
            set.insert(key(x, adj[x].len(), phase_l));
        }
    }
    order
}

/// Approximate minimum degree (AMD; Amestoy, Davis and Duff 1996) on an undirected graph given
/// by sorted adjacency lists without self loops. Returns the elimination order of all nodes.
/// Deterministic, integer only. The rules (FSSPEC-2 "AMD remainder"):
/// - Dense nodes (initial degree > max(16, 10·sqrt(n))) are removed and ordered last, ascending.
/// - Quotient graph: each eliminated pivot becomes an element; a variable keeps a list of its
///   elements and of its variable neighbours; elements adjacent to a new pivot are absorbed.
/// - Pivot: the principal variable of smallest approximate external degree, ties to the
///   smallest index. It is output with every variable merged into it (ascending), followed by
///   the variables mass-eliminated with it (each with its merged variables, ascending), in
///   ascending order of their principal index.
/// - Approximate degree of i in the new element's list Lme: `min(d_old(i) , A + E) + |Lme| - |i|`
///   bounded by the remaining weight `nleft - |i|`, where A sums the weights of i's variable
///   neighbours outside Lme, E sums |Le \ Lme| over i's other elements; an element with
///   |Le \ Lme| = 0 is absorbed into the new element (aggressive absorption). A variable left
///   with no other element and no variable neighbour is mass-eliminated with the pivot.
/// - Supervariables: variables of Lme with identical element and variable lists merge into the
///   smallest of them (compared after the degree update, in ascending order).
pub(crate) fn amd(adj0: Vec<Vec<u32>>, nv0: Option<Vec<u64>>) -> Vec<u32> {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum K {
        Var,
        Merged,
        Elem,
        Dead,
        Dense,
        Done,
    }
    let n = adj0.len();
    let thr = {
        // integer sqrt, exact
        let mut s = (n as f64).sqrt() as usize;
        while s * s > n {
            s -= 1;
        }
        while (s + 1) * (s + 1) <= n {
            s += 1;
        }
        (10 * s).max(16)
    };
    let mut kind = vec![K::Var; n];
    let mut ndense = 0usize;
    for i in 0..n {
        if adj0[i].len() > thr {
            kind[i] = K::Dense;
            ndense += 1;
        }
    }
    let mut vars: Vec<Vec<u32>> = adj0;
    for i in 0..n {
        if kind[i] == K::Dense {
            vars[i] = Vec::new();
        } else if ndense > 0 {
            vars[i].retain(|&j| kind[j as usize] != K::Dense);
        }
    }
    let mut elems: Vec<Vec<u32>> = vec![Vec::new(); n];
    let mut le: Vec<Vec<u32>> = vec![Vec::new(); n];
    let mut edeg = vec![0u64; n];
    let mut nv = nv0.unwrap_or_else(|| vec![1u64; n]);
    let mut members: Vec<Vec<u32>> = (0..n as u32).map(|i| vec![i]).collect();
    let mut degree: Vec<u64> = (0..n)
        .map(|i| vars[i].iter().map(|&j| nv[j as usize]).sum())
        .collect();
    let mut set: BTreeSet<(u64, u32)> = (0..n)
        .filter(|&i| kind[i] == K::Var)
        .map(|i| (degree[i], i as u32))
        .collect();
    let mut mark = vec![0u32; n];
    let mut stamp = vec![0u32; n];
    let mut ext = vec![0u64; n];
    let mut step = 0u32;
    let mut nel = 0u64;
    let nlive: u64 = (0..n).filter(|&i| kind[i] != K::Dense).map(|i| nv[i]).sum();
    let mut order: Vec<u32> = Vec::with_capacity(n);
    let mut lme: Vec<u32> = Vec::new();
    let mut mass: Vec<u32> = Vec::new();
    while let Some((_, me)) = set.pop_first() {
        let me = me as usize;
        step += 1;
        nel += nv[me];
        mark[me] = step;
        // --- the new element Lme = (A_me ∪ the Le of me's elements) \ {me}, principal only
        lme.clear();
        let em = std::mem::take(&mut elems[me]);
        for &e in &em {
            let e = e as usize;
            if kind[e] != K::Elem {
                continue;
            }
            for &i in &le[e] {
                let iu = i as usize;
                if kind[iu] == K::Var && mark[iu] != step {
                    mark[iu] = step;
                    lme.push(i);
                }
            }
            kind[e] = K::Dead;
            le[e] = Vec::new();
        }
        for &j in &std::mem::take(&mut vars[me]) {
            let ju = j as usize;
            if kind[ju] == K::Var && mark[ju] != step {
                mark[ju] = step;
                lme.push(j);
            }
        }
        lme.sort_unstable();
        for &i in &lme {
            let iu = i as usize;
            set.remove(&(degree[iu], i));
        }
        // --- |Le \ Lme| for every element adjacent to Lme
        for &i in &lme {
            let iu = i as usize;
            for &e in &elems[iu] {
                let eu = e as usize;
                if kind[eu] != K::Elem {
                    continue;
                }
                if stamp[eu] != step {
                    stamp[eu] = step;
                    ext[eu] = edeg[eu];
                }
                ext[eu] = ext[eu].saturating_sub(nv[iu]);
            }
        }
        // --- degree update, aggressive absorption, mass elimination
        mass.clear();
        for &i in &lme {
            let iu = i as usize;
            let mut deg = 0u64;
            let mut ne: Vec<u32> = Vec::with_capacity(elems[iu].len() + 1);
            ne.push(me as u32);
            for &e in &elems[iu] {
                let eu = e as usize;
                if kind[eu] != K::Elem {
                    continue;
                }
                let dext = ext[eu];
                if dext > 0 {
                    deg += dext;
                    ne.push(e);
                } else {
                    kind[eu] = K::Dead;
                    le[eu] = Vec::new();
                }
            }
            let mut nvars: Vec<u32> = Vec::with_capacity(vars[iu].len());
            for &j in &vars[iu] {
                let ju = j as usize;
                if kind[ju] == K::Var && mark[ju] != step {
                    deg += nv[ju];
                    nvars.push(j);
                }
            }
            if ne.len() == 1 && nvars.is_empty() {
                mass.push(i);
                kind[iu] = K::Done;
                elems[iu] = Vec::new();
                vars[iu] = Vec::new();
                nel += nv[iu];
            } else {
                degree[iu] = degree[iu].min(deg);
                ne.sort_unstable();
                elems[iu] = ne;
                vars[iu] = nvars;
            }
        }
        lme.retain(|&i| kind[i as usize] == K::Var);
        // --- supervariables: identical lists merge into the smallest index
        if lme.len() > 1 {
            let mut keyed: Vec<(u64, u32)> = lme
                .iter()
                .map(|&i| {
                    let iu = i as usize;
                    let h = elems[iu]
                        .iter()
                        .chain(vars[iu].iter())
                        .fold(0u64, |a, &x| a.wrapping_add(x as u64));
                    (h, i)
                })
                .collect();
            keyed.sort_unstable();
            let mut a = 0;
            while a < keyed.len() {
                let mut b = a + 1;
                while b < keyed.len() && keyed[b].0 == keyed[a].0 {
                    b += 1;
                }
                for x in a..b {
                    let i = keyed[x].1 as usize;
                    if kind[i] != K::Var {
                        continue;
                    }
                    for y in x + 1..b {
                        let j = keyed[y].1 as usize;
                        if kind[j] == K::Var && elems[i] == elems[j] && vars[i] == vars[j] {
                            nv[i] += nv[j];
                            nv[j] = 0;
                            kind[j] = K::Merged;
                            let mj = std::mem::take(&mut members[j]);
                            members[i].extend(mj);
                            elems[j] = Vec::new();
                            vars[j] = Vec::new();
                        }
                    }
                }
                a = b;
            }
            lme.retain(|&i| kind[i as usize] == K::Var);
        }
        // --- finalize degrees; me becomes an element
        let degme: u64 = lme.iter().map(|&i| nv[i as usize]).sum();
        let nleft = nlive - nel;
        for &i in &lme {
            let iu = i as usize;
            let d = (degree[iu] + degme)
                .saturating_sub(nv[iu])
                .min(nleft.saturating_sub(nv[iu]));
            degree[iu] = d;
            set.insert((d, i));
        }
        let mut mm = std::mem::take(&mut members[me]);
        mm.sort_unstable();
        order.extend(mm);
        for &i in &mass {
            let mut mi = std::mem::take(&mut members[i as usize]);
            mi.sort_unstable();
            order.extend(mi);
        }
        kind[me] = K::Elem;
        edeg[me] = degme;
        le[me] = std::mem::take(&mut lme);
    }
    for i in 0..n {
        if kind[i] == K::Dense {
            order.push(i as u32);
        }
    }
    debug_assert_eq!(order.len(), n);
    order
}

pub(crate) fn static_sequence(
    csr: &Csr,
    nlrow: &[bool],
    nlcol: &[bool],
    lphase: LPhase,
    s1: S1Order,
    budget: Option<u64>,
) -> Result<StaticSeq, LuError> {
    match s1 {
        S1Order::MinDegree => md_sequence(csr, nlrow, nlcol, lphase, false, budget),
        S1Order::Hybrid(k) => hybrid_sequence(csr, nlrow, nlcol, lphase, k as u64),
    }
}

/// Matching + [`min_degree`]; `amd_rest`: the remainder after a capped L phase is ordered by
/// [`amd`] (the hybrid rule's second phase).
fn md_sequence(
    csr: &Csr,
    nlrow: &[bool],
    nlcol: &[bool],
    lphase: LPhase,
    amd_rest: bool,
    budget: Option<u64>,
) -> Result<StaticSeq, LuError> {
    let mrow = match_columns(csr)?;
    md_from_matching(csr, mrow, nlrow, nlcol, lphase, amd_rest, budget)
}

/// The value-aware static sequence (branch pivot rule): the matching
/// with [`branch_order`] on the magnitudes `mag` (per pattern entry), then the same
/// [`min_degree`] as [`md_sequence`] (no AMD remainder: the MinDegree S1 rule). `None` if the
/// matching equals the one of `st` (the structural sequence stays) or if the new sequence is
/// over the budget (G14: the structural sequence stays, never a decline).
pub(crate) fn branch_sequence(
    csr: &Csr,
    nlrow: &[bool],
    nlcol: &[bool],
    st: &StaticSeq,
    mag: &dyn Fn(u32) -> f64,
    budget: Option<u64>,
) -> Option<(StaticSeq, u32)> {
    let n = csr.n;
    let mut mrow0 = vec![NONE; n];
    for (&r, &c) in st.piv_row.iter().zip(&st.piv_col) {
        mrow0[c as usize] = r;
    }
    let mrow = match_columns_pref(csr, Some(mag)).ok()?;
    let moved = (0..n).filter(|&c| mrow[c] != mrow0[c]).count() as u32;
    if moved == 0 {
        return None;
    }
    let s = md_from_matching(csr, mrow, nlrow, nlcol, st.lphase, false, budget).ok()?;
    Some((s, moved))
}

/// Pivots of a sequence that sit on a branch-column row the branch pivot rule would avoid: a
/// column without a structural diagonal whose pivot row's [`row_coupling`] exceeds
/// [`BRANCH_RATIO`] times the smallest [`row_weight`] of the column's other rows, that weight > 0
/// (detector).
pub(crate) fn branch_risk(
    csr: &Csr,
    piv_row: &[u32],
    piv_col: &[u32],
    mag: &dyn Fn(u32) -> f64,
) -> u32 {
    let mut risk = 0;
    for (&r, &c) in piv_row.iter().zip(piv_col) {
        if csr.find(c, c).is_some() {
            continue;
        }
        let rows = csr.col(c as usize).0;
        if rows.len() < 2 {
            continue;
        }
        let wr = row_coupling(csr, r, c, mag);
        let wo = rows
            .iter()
            .filter(|&&t| t != r)
            .map(|&t| row_weight(csr, t, c, mag))
            .fold(f64::INFINITY, |a, x| if x < a { x } else { a });
        if wr.is_finite() && wo.is_finite() && wo > 0.0 && wr > BRANCH_RATIO * wo {
            risk += 1;
        }
    }
    risk
}

/// [`min_degree`] on the units of the matching `mrow` (the second half of [`md_sequence`]).
fn md_from_matching(
    csr: &Csr,
    mrow: Vec<u32>,
    nlrow: &[bool],
    nlcol: &[bool],
    lphase: LPhase,
    amd_rest: bool,
    budget: Option<u64>,
) -> Result<StaticSeq, LuError> {
    let n = csr.n;
    let unit_n: Vec<bool> = (0..n)
        .map(|c| nlrow[mrow[c] as usize] || nlcol[c])
        .collect();
    let order = min_degree(csr, &mrow, &unit_n, lphase, amd_rest, budget)?;
    let piv_col = order.clone();
    let piv_row: Vec<u32> = order.iter().map(|&c| mrow[c as usize]).collect();
    let p = order.iter().take_while(|&&c| !unit_n[c as usize]).count();
    Ok(StaticSeq {
        piv_row,
        piv_col,
        p,
        lphase,
    })
}

/// The hybrid S1 rule ([`S1Order::Hybrid`]; an option, not a spec default).
/// Phase 1, structural Markowitz with explicit fill: while an active L x L entry (row and column
/// both L) has Markowitz product `(r - 1)(c - 1) <= k` (active structural counts of the whole
/// active part), eliminate the one with the smallest key (product, column, row). Every such
/// pivot creates at most `k` fill entries; singleton rows and columns (0 V-source shorts,
/// pads) cost nothing here, while the symmetrized unit graph of [`min_degree`] would make them
/// cliques. Phase 2: the remaining active submatrix (with phase 1's fill), local indices
/// ascending, is ordered by matching + [`min_degree`]; once a capped L phase ends
/// ([`LPhase::Capped`]) its remainder is ordered by [`amd`]. `p` = phase-1 steps + the
/// remainder's leading L run.
fn hybrid_sequence(
    csr: &Csr,
    nlrow: &[bool],
    nlcol: &[bool],
    lphase: LPhase,
    k: u64,
) -> Result<StaticSeq, LuError> {
    let n = csr.n;
    let mut rows: Vec<Vec<u32>> = (0..n).map(|r| csr.row(r).0.to_vec()).collect();
    let mut cols: Vec<Vec<u32>> = (0..n).map(|c| csr.col(c).0.to_vec()).collect();
    for v in rows.iter_mut().chain(cols.iter_mut()) {
        v.sort_unstable();
    }
    let (mut ract, mut cact) = (vec![true; n], vec![true; n]);
    let lin = |r: u32, c: u32| !nlrow[r as usize] && !nlcol[c as usize];
    // product of an active entry; both counts include the entry itself
    let prod = |rows: &[Vec<u32>], cols: &[Vec<u32>], r: u32, c: u32| {
        (rows[r as usize].len() as u64 - 1) * (cols[c as usize].len() as u64 - 1)
    };
    let mut heap: BinaryHeap<Reverse<(u64, u32, u32)>> = BinaryHeap::new();
    for r in 0..n as u32 {
        for &c in &rows[r as usize] {
            let p = prod(&rows, &cols, r, c);
            if p <= k && lin(r, c) {
                heap.push(Reverse((p, c, r)));
            }
        }
    }
    let remove = |v: &mut Vec<u32>, x: u32| {
        if let Ok(i) = v.binary_search(&x) {
            v.remove(i);
        }
    };
    let (mut pr, mut pc) = (Vec::new(), Vec::new());
    let mut merged: Vec<u32> = Vec::new();
    while let Some(Reverse((p, c, r))) = heap.pop() {
        let (ru, cu) = (r as usize, c as usize);
        if !ract[ru] || !cact[cu] || rows[ru].binary_search(&c).is_err() {
            continue;
        }
        if prod(&rows, &cols, r, c) != p {
            continue;
        }
        ract[ru] = false;
        cact[cu] = false;
        pr.push(r);
        pc.push(c);
        let mut urow = std::mem::take(&mut rows[ru]);
        let mut lcol = std::mem::take(&mut cols[cu]);
        remove(&mut urow, c);
        remove(&mut lcol, r);
        for &t in &urow {
            remove(&mut cols[t as usize], r);
        }
        for &i in &lcol {
            let iu = i as usize;
            remove(&mut rows[iu], c);
            // rows[i] := rows[i] ∪ urow (sorted); each new (i, t) also enters cols[t]
            merged.clear();
            let a = &rows[iu];
            let (mut x, mut y) = (0, 0);
            while x < a.len() || y < urow.len() {
                if y >= urow.len() || (x < a.len() && a[x] < urow[y]) {
                    merged.push(a[x]);
                    x += 1;
                } else if x >= a.len() || urow[y] < a[x] {
                    let t = urow[y];
                    let ct = &mut cols[t as usize];
                    let pos = ct.binary_search(&i).unwrap_err();
                    ct.insert(pos, i);
                    merged.push(t);
                    y += 1;
                } else {
                    merged.push(a[x]);
                    x += 1;
                    y += 1;
                }
            }
            std::mem::swap(&mut rows[iu], &mut merged);
        }
        // Re-push the entries whose product changed: those of the rows in lcol and of the
        // columns in urow. A row (column) with count - 1 > k only has entries of product 0
        // left within the bound (singleton column / row), which do not depend on its count
        // and were pushed when that column (row) became a singleton.
        for &i in &lcol {
            if rows[i as usize].len() as u64 > k + 1 {
                continue;
            }
            for &t in &rows[i as usize] {
                let p = prod(&rows, &cols, i, t);
                if p <= k && lin(i, t) {
                    heap.push(Reverse((p, t, i)));
                }
            }
        }
        for &t in &urow {
            if cols[t as usize].len() as u64 > k + 1 {
                continue;
            }
            for &i in &cols[t as usize] {
                let p = prod(&rows, &cols, i, t);
                if p <= k && lin(i, t) {
                    heap.push(Reverse((p, t, i)));
                }
            }
        }
        urow.clear();
        lcol.clear();
    }
    let n1 = pr.len();
    if n1 == n {
        return Ok(StaticSeq {
            piv_row: pr,
            piv_col: pc,
            p: n,
            lphase,
        });
    }
    // phase 2 on the remainder, local indices ascending
    let rl: Vec<u32> = (0..n as u32).filter(|&r| ract[r as usize]).collect();
    let cl: Vec<u32> = (0..n as u32).filter(|&c| cact[c as usize]).collect();
    let mut lc = vec![NONE; n];
    for (q, &c) in cl.iter().enumerate() {
        lc[c as usize] = q as u32;
    }
    let mut entries = Vec::new();
    for (q, &r) in rl.iter().enumerate() {
        for &c in &rows[r as usize] {
            entries.push((q as u32, lc[c as usize]));
        }
    }
    drop(rows);
    drop(cols);
    let sub = crate::Pattern {
        n: rl.len(),
        entries,
        nonlinear_row: rl.iter().map(|&r| nlrow[r as usize]).collect(),
        nonlinear_col: cl.iter().map(|&c| nlcol[c as usize]).collect(),
    };
    let scsr = Csr::build(&sub)?;
    let ss = md_sequence(
        &scsr,
        &sub.nonlinear_row,
        &sub.nonlinear_col,
        lphase,
        lphase.cap().is_some(),
        None,
    )
    .map_err(|e| match e {
        LuError::StructurallySingular { col } => LuError::StructurallySingular {
            col: cl[col as usize],
        },
        e => e,
    })?;
    pr.extend(ss.piv_row.iter().map(|&r| rl[r as usize]));
    pc.extend(ss.piv_col.iter().map(|&c| cl[c as usize]));
    Ok(StaticSeq {
        piv_row: pr,
        piv_col: pc,
        p: n1 + ss.p,
        lphase,
    })
}

/// Result of a numeric reorder.
#[derive(Clone, Debug)]
pub(crate) struct NumOrder<S: Scalar = f64> {
    pub piv_row: Vec<u32>,
    pub piv_col: Vec<u32>,
    pub p: usize,
    pub static_steps: usize,
    /// Pivot value `u = a - acc` per step (equals U(j,j) of the factor, bitwise).
    pub piv_u: Vec<S>,
    /// Optional record of every factor value in IR coordinates: (row, col, value) where the
    /// diagonal holds rpiv, as the factor stores it.
    pub record: Vec<(u32, u32, S)>,
    /// The first failing static pivot.
    pub fail: Option<crate::StaticFailure>,
    /// Probe mode: static pivots failing only the relative test (the static order was kept).
    pub probe_fails: u32,
    /// Entries (L + U incl. fill) of the resulting factorization.
    pub nent: usize,
}

/// Engine options.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct EngineOpts {
    pub force_fail: Option<u32>,
    /// Record every factor value (tests).
    pub record: bool,
    /// Diagnostic: keep the static order through relative-test failures (count them); fall back
    /// only when the absolute test fails. Not a spec path.
    pub probe: bool,
    /// Diagnostic (not FSSPEC-1): accept a static pivot whose active row is a singleton (no
    /// update of other rows' U parts, hence no growth) without the relative test.
    pub singleton_exempt: bool,
    /// Diagnostic (not FSSPEC-1): no diagonal preference in the Markowitz search.
    pub no_diag_pref: bool,
    /// Run the reference engine (full scans) instead of the fast one (T0, differential tests).
    pub reference: bool,
    /// Second pass of the singular recovery: Markowitz counts exclude exactly-zero active
    /// entries (`ReorderOptions::recovery`).
    pub nz_counts: bool,
}

#[derive(Clone, Copy)]
struct Ent<S: Scalar> {
    col: u32,
    a: S,
    acc: S,
}

impl<S: Scalar> Ent<S> {
    #[inline]
    fn v(&self) -> S {
        self.a.sub(self.acc)
    }
}

struct Engine<S: Scalar> {
    rows: Vec<Vec<Ent<S>>>,
    cols: Vec<Vec<u32>>,
    ract: Vec<bool>,
    cact: Vec<bool>,
    tmp: Vec<Ent<S>>,
    urow: Vec<(u32, S)>,
    cmax: Vec<f64>,
    nent: usize,
}

#[inline]
fn acceptable<S: Scalar>(v: S, cmax: f64, prm: PivotParams) -> bool {
    let m = v.mag();
    pivot_ok(m, prm.pivtol) && m >= prm.pivrel * cmax
}

impl<S: Scalar> Engine<S> {
    fn new(csr: &Csr, a_of: &dyn Fn(u32) -> S) -> Engine<S> {
        let n = csr.n;
        let mut rows = Vec::with_capacity(n);
        let mut cols: Vec<Vec<u32>> = vec![Vec::new(); n];
        for r in 0..n {
            let (cs, base) = csr.row(r);
            let mut row = Vec::with_capacity(cs.len() + 4);
            for (k, &c) in cs.iter().enumerate() {
                row.push(Ent {
                    col: c,
                    a: a_of(base + k as u32),
                    acc: S::ZERO,
                });
                cols[c as usize].push(r as u32);
            }
            rows.push(row);
        }
        Engine {
            rows,
            cols,
            ract: vec![true; n],
            cact: vec![true; n],
            tmp: Vec::new(),
            urow: Vec::new(),
            cmax: vec![0.0; n],
            nent: 0,
        }
    }

    fn find(&self, r: usize, c: u32) -> Option<&Ent<S>> {
        let row = &self.rows[r];
        row.binary_search_by_key(&c, |e| e.col)
            .ok()
            .map(|k| &row[k])
    }

    fn col_max(&self, c: u32) -> f64 {
        let mut m = 0.0f64;
        for &i in &self.cols[c as usize] {
            let v = self.find(i as usize, c).map_or(0.0, |e| e.v().mag());
            if v.is_nan() {
                return f64::NAN;
            }
            if v > m {
                m = v;
            }
        }
        m
    }

    /// Eliminate pivot (r, c); returns u.
    fn eliminate(&mut self, r: usize, c: u32, rec: Option<&mut Vec<(u32, u32, S)>>) -> S {
        let prow = std::mem::take(&mut self.rows[r]);
        let u = prow.iter().find(|e| e.col == c).map_or(S::ZERO, |e| e.v());
        let rpiv = u.recip();
        self.urow.clear();
        for e in &prow {
            if e.col != c {
                self.urow.push((e.col, e.v()));
            }
        }
        let mut rec = rec;
        if let Some(rec) = rec.as_deref_mut() {
            rec.push((r as u32, c, rpiv));
            for &(t, ut) in &self.urow {
                rec.push((r as u32, t, ut));
            }
        }
        let colc = std::mem::take(&mut self.cols[c as usize]);
        for &i in &colc {
            let i = i as usize;
            if i == r {
                continue;
            }
            let row = std::mem::take(&mut self.rows[i]);
            let l = row
                .iter()
                .find(|e| e.col == c)
                .map_or(S::ZERO, |e| e.v())
                .mul(rpiv);
            if let Some(rec) = rec.as_deref_mut() {
                rec.push((i as u32, c, l));
            }
            self.tmp.clear();
            let (mut x, mut y) = (0, 0);
            while x < row.len() || y < self.urow.len() {
                let ca = if x < row.len() { row[x].col } else { NONE };
                let cb = if y < self.urow.len() {
                    self.urow[y].0
                } else {
                    NONE
                };
                if ca == c {
                    x += 1;
                    continue;
                }
                if ca < cb {
                    self.tmp.push(row[x]);
                    x += 1;
                } else if cb < ca {
                    // fill: a = +0.0, acc = fma(L, U, +0.0)
                    let ut = self.urow[y].1;
                    self.tmp.push(Ent {
                        col: cb,
                        a: S::ZERO,
                        acc: l.fma(ut, S::ZERO),
                    });
                    self.cols[cb as usize].push(i as u32);
                    y += 1;
                } else {
                    let mut e = row[x];
                    e.acc = l.fma(self.urow[y].1, e.acc);
                    self.tmp.push(e);
                    x += 1;
                    y += 1;
                }
            }
            let mut row = row;
            std::mem::swap(&mut row, &mut self.tmp);
            self.rows[i] = row;
        }
        for e in &prow {
            if e.col != c {
                let ct = &mut self.cols[e.col as usize];
                if let Some(q) = ct.iter().position(|&x| x as usize == r) {
                    ct.swap_remove(q);
                }
            }
        }
        self.nent += prow.len() + colc.len() - 1;
        self.ract[r] = false;
        self.cact[c as usize] = false;
        u
    }

    /// Markowitz search. Returns (row, col) or None.
    fn markowitz(
        &mut self,
        nlrow: &[bool],
        nlcol: &[bool],
        phase_l: bool,
        prm: PivotParams,
        o: EngineOpts,
    ) -> Option<(usize, u32)> {
        let n = self.rows.len();
        // column maxima over active rows (rows only hold active columns)
        for t in 0..n {
            self.cmax[t] = 0.0;
        }
        // nz_counts: per column, active entries not exactly zero
        let mut cnz: Vec<u64> = if o.nz_counts { vec![0; n] } else { Vec::new() };
        for i in 0..n {
            if !self.ract[i] {
                continue;
            }
            for e in &self.rows[i] {
                let v = e.v().mag();
                if o.nz_counts && v != 0.0 {
                    cnz[e.col as usize] += 1;
                }
                let m = &mut self.cmax[e.col as usize];
                if v.is_nan() || m.is_nan() {
                    *m = f64::NAN;
                } else if v > *m {
                    *m = v;
                }
            }
        }
        // best[d]: (product, |v|, col, row); d = 1 for diagonal candidates
        let mut best: [Option<(u64, f64, u32, u32)>; 2] = [None, None];
        for i in 0..n {
            if !self.ract[i] || (phase_l && nlrow[i]) {
                continue;
            }
            let ri = if o.nz_counts {
                self.rows[i].iter().filter(|e| e.v().mag() != 0.0).count() as u64
            } else {
                self.rows[i].len() as u64
            };
            for e in &self.rows[i] {
                let t = e.col;
                if phase_l && nlcol[t as usize] {
                    continue;
                }
                let v = e.v();
                if !(acceptable(v, self.cmax[t as usize], prm)
                    || (o.singleton_exempt && ri == 1 && pivot_ok(v.mag(), prm.pivtol)))
                {
                    continue;
                }
                let ct = if o.nz_counts {
                    cnz[t as usize]
                } else {
                    self.cols[t as usize].len() as u64
                };
                let prod = (ri - 1) * (ct - 1);
                let av = v.mag();
                let d = (t as usize == i && !o.no_diag_pref) as usize;
                let better = match best[d] {
                    None => true,
                    Some((bp, bv, bt, bi)) => {
                        prod < bp
                            || (prod == bp
                                && (av > bv
                                    || (av == bv && (t < bt || (t == bt && (i as u32) < bi)))))
                    }
                };
                if better {
                    best[d] = Some((prod, av, t, i as u32));
                }
            }
        }
        best[1].or(best[0]).map(|(_, _, t, i)| (i as usize, t))
    }
}

/// Lists up to this length are searched by a scan; longer ones get a [`ListIdx`].
const SHORT: usize = 16;

/// Hash index of one unsorted list (a row of [`Act`], an adjacency list of [`min_degree`]) by a
/// u32 key per element: open addressing over positions + 1 (0 = empty), linear probing,
/// backward-shift deletion, load <= 1/4. Empty (no table) while the list has at most [`SHORT`]
/// elements: [`ListIdx::find`] then scans. The caller passes the list's keys (`key(position)`)
/// and announces every push and swap-remove. Only looked up, never iterated: no hash order
/// reaches a result.
#[derive(Clone, Default)]
struct ListIdx {
    tab: Vec<u32>,
}

impl ListIdx {
    #[inline]
    fn home(&self, k: u32) -> usize {
        let bits = self.tab.len().trailing_zeros();
        (k.wrapping_mul(0x9E37_79B9) >> (32 - bits)) as usize
    }

    /// Position of key k in a list of length `len`.
    #[inline]
    fn find(&self, k: u32, len: usize, key: impl Fn(usize) -> u32) -> Option<usize> {
        if self.tab.is_empty() {
            return (0..len).find(|&q| key(q) == k);
        }
        let mask = self.tab.len() - 1;
        let mut s = self.home(k);
        loop {
            let v = self.tab[s];
            if v == 0 {
                return None;
            }
            if key(v as usize - 1) == k {
                return Some(v as usize - 1);
            }
            s = (s + 1) & mask;
        }
    }

    fn insert(&mut self, k: u32, pos: usize) {
        let mask = self.tab.len() - 1;
        let mut s = self.home(k);
        while self.tab[s] != 0 {
            s = (s + 1) & mask;
        }
        self.tab[s] = pos as u32 + 1;
    }

    fn rebuild(&mut self, len: usize, key: impl Fn(usize) -> u32) {
        self.tab = vec![0; (4 * len).next_power_of_two()];
        for q in 0..len {
            self.insert(key(q), q);
        }
    }

    /// The list has grown to `len` (its last element is new).
    #[inline]
    fn pushed(&mut self, len: usize, key: impl Fn(usize) -> u32) {
        if self.tab.is_empty() {
            if len > SHORT {
                self.rebuild(len, key);
            }
        } else if 4 * len > self.tab.len() {
            self.rebuild(len, key);
        } else {
            self.insert(key(len - 1), len - 1);
        }
    }

    /// The list (length `len`, keys `key`) is about to swap-remove position `pos`: the last
    /// element moves to `pos`.
    fn removing(&mut self, pos: usize, len: usize, key: impl Fn(usize) -> u32) {
        if self.tab.is_empty() {
            return;
        }
        let mask = self.tab.len() - 1;
        let mut s = self.slot_of(pos, key(pos));
        let mut j = s;
        loop {
            j = (j + 1) & mask;
            let v = self.tab[j];
            if v == 0 {
                break;
            }
            // v may fill the hole at s unless its home lies cyclically in (s, j]
            let h = self.home(key(v as usize - 1));
            let stays = if s <= j {
                s < h && h <= j
            } else {
                s < h || h <= j
            };
            if !stays {
                self.tab[s] = v;
                s = j;
            }
        }
        self.tab[s] = 0;
        if pos + 1 < len {
            let s = self.slot_of(len - 1, key(len - 1));
            self.tab[s] = pos as u32 + 1;
        }
    }

    /// The slot holding position q (key k).
    #[inline]
    fn slot_of(&self, q: usize, k: u32) -> usize {
        let mask = self.tab.len() - 1;
        let mut s = self.home(k);
        while self.tab[s] != q as u32 + 1 {
            s = (s + 1) & mask;
        }
        s
    }
}

/// An active entry of [`Act`]: [`Ent`] plus its position in its column's list.
#[derive(Clone, Copy)]
struct AEnt<S: Scalar> {
    col: u32,
    cpos: u32,
    a: S,
    acc: S,
}

impl<S: Scalar> AEnt<S> {
    #[inline]
    fn v(&self) -> S {
        self.a.sub(self.acc)
    }
}

/// The active submatrix of the fast engine ([`Fast`]): the state of the reference [`Engine`]
/// in unsorted, cross-linked lists: row i's entries (each with its position in its column's
/// list) with a [`ListIdx`] by column once longer than [`SHORT`], and per column the (row,
/// position in the row) of its entries. An elimination costs O(pivot row + pivot column +
/// multiply-adds) instead of the length of every updated row and column (a supply node's row
/// and column reach 10^4 active entries, and the reference merge copies them at every update).
/// Every entry receives the same multiply-adds as in [`Engine`] (same `l`, same `u`, steps in
/// the same order), so all values are bitwise the reference's; list order never reaches a
/// result (the searches use strict total keys, maxima are order-free).
struct Act<S: Scalar> {
    rows: Vec<Vec<AEnt<S>>>,
    ridx: Vec<ListIdx>,
    cols: Vec<Vec<(u32, u32)>>,
    ract: Vec<bool>,
    cact: Vec<bool>,
    urow: Vec<(u32, S)>,
    cmax: Vec<f64>,
    nent: usize,
}

impl<S: Scalar> Act<S> {
    fn new(csr: &Csr, a_of: &dyn Fn(u32) -> S) -> Act<S> {
        let n = csr.n;
        let mut rows = Vec::with_capacity(n);
        let mut ridx = vec![ListIdx::default(); n];
        let mut cols: Vec<Vec<(u32, u32)>> = (0..n)
            .map(|c| Vec::with_capacity((csr.cbeg[c + 1] - csr.cbeg[c]) as usize + 4))
            .collect();
        for r in 0..n {
            let (cs, base) = csr.row(r);
            let mut row = Vec::with_capacity(cs.len() + 4);
            for (k, &c) in cs.iter().enumerate() {
                let col = &mut cols[c as usize];
                row.push(AEnt {
                    col: c,
                    cpos: col.len() as u32,
                    a: a_of(base + k as u32),
                    acc: S::ZERO,
                });
                col.push((r as u32, k as u32));
            }
            if row.len() > SHORT {
                let rw = &row;
                ridx[r].rebuild(rw.len(), |q| rw[q].col);
            }
            rows.push(row);
        }
        Act {
            rows,
            ridx,
            cols,
            ract: vec![true; n],
            cact: vec![true; n],
            urow: Vec::new(),
            cmax: vec![0.0; n],
            nent: 0,
        }
    }

    #[inline]
    fn find_pos(&self, r: usize, c: u32) -> Option<usize> {
        let row = &self.rows[r];
        self.ridx[r].find(c, row.len(), |q| row[q].col)
    }

    #[inline]
    fn find(&self, r: usize, c: u32) -> Option<&AEnt<S>> {
        self.find_pos(r, c).map(|q| &self.rows[r][q])
    }

    /// [`Engine::col_max`].
    fn col_max(&self, c: u32) -> f64 {
        let mut m = 0.0f64;
        for &(i, rp) in &self.cols[c as usize] {
            let v = self.rows[i as usize][rp as usize].v().mag();
            if v.is_nan() {
                return f64::NAN;
            }
            if v > m {
                m = v;
            }
        }
        m
    }

    /// Swap-remove position q of row i (the moved entry's column link is updated).
    #[inline]
    fn row_remove(&mut self, i: usize, q: usize) -> AEnt<S> {
        let row = &self.rows[i];
        self.ridx[i].removing(q, row.len(), |x| row[x].col);
        let e = self.rows[i].swap_remove(q);
        if let Some(m) = self.rows[i].get(q) {
            self.cols[m.col as usize][m.cpos as usize].1 = q as u32;
        }
        e
    }

    /// Swap-remove position cp of column t's list (the moved entry's link is updated).
    #[inline]
    fn col_remove(&mut self, t: u32, cp: u32) {
        let col = &mut self.cols[t as usize];
        col.swap_remove(cp as usize);
        if let Some(&(j, rp)) = col.get(cp as usize) {
            self.rows[j as usize][rp as usize].cpos = cp;
        }
    }

    /// [`Engine::eliminate`] (the record holds the same entries; their order may differ).
    fn eliminate(&mut self, r: usize, c: u32, rec: Option<&mut Vec<(u32, u32, S)>>) -> S {
        let prow = std::mem::take(&mut self.rows[r]);
        self.ridx[r] = ListIdx::default();
        let mut u = S::ZERO;
        self.urow.clear();
        for e in &prow {
            if e.col == c {
                u = e.v();
            } else {
                self.urow.push((e.col, e.v()));
                self.col_remove(e.col, e.cpos);
            }
        }
        let rpiv = u.recip();
        let mut rec = rec;
        if let Some(rec) = rec.as_deref_mut() {
            self.urow.sort_unstable_by_key(|x| x.0);
            rec.push((r as u32, c, rpiv));
            for &(t, ut) in &self.urow {
                rec.push((r as u32, t, ut));
            }
        }
        let colc = std::mem::take(&mut self.cols[c as usize]);
        for &(i, rp) in &colc {
            let i = i as usize;
            if i == r {
                continue;
            }
            let l = self.row_remove(i, rp as usize).v().mul(rpiv);
            if let Some(rec) = rec.as_deref_mut() {
                rec.push((i as u32, c, l));
            }
            for q in 0..self.urow.len() {
                let (t, ut) = self.urow[q];
                match self.find_pos(i, t) {
                    Some(p) => {
                        let e = &mut self.rows[i][p];
                        e.acc = l.fma(ut, e.acc);
                    }
                    None => {
                        // fill: a = +0.0, acc = fma(L, U, +0.0)
                        let col = &mut self.cols[t as usize];
                        let cpos = col.len() as u32;
                        col.push((i as u32, self.rows[i].len() as u32));
                        self.rows[i].push(AEnt {
                            col: t,
                            cpos,
                            a: S::ZERO,
                            acc: l.fma(ut, S::ZERO),
                        });
                        let row = &self.rows[i];
                        self.ridx[i].pushed(row.len(), |x| row[x].col);
                    }
                }
            }
        }
        self.nent += prow.len() + colc.len() - 1;
        self.ract[r] = false;
        self.cact[c as usize] = false;
        u
    }

    /// [`Engine::markowitz`] without the diagonal preference (a diagnostic rule the fast engine
    /// never runs); `nz_counts` as there (full scans).
    fn markowitz(
        &mut self,
        nlrow: &[bool],
        nlcol: &[bool],
        phase_l: bool,
        prm: PivotParams,
        o: EngineOpts,
    ) -> Option<(usize, u32)> {
        debug_assert!(o.no_diag_pref);
        let n = self.rows.len();
        for t in 0..n {
            self.cmax[t] = 0.0;
        }
        let mut cnz: Vec<u64> = if o.nz_counts { vec![0; n] } else { Vec::new() };
        for i in 0..n {
            if !self.ract[i] {
                continue;
            }
            for e in &self.rows[i] {
                let v = e.v().mag();
                if o.nz_counts && v != 0.0 {
                    cnz[e.col as usize] += 1;
                }
                let m = &mut self.cmax[e.col as usize];
                if v.is_nan() || m.is_nan() {
                    *m = f64::NAN;
                } else if v > *m {
                    *m = v;
                }
            }
        }
        let mut best: Option<(u64, f64, u32, u32)> = None;
        for i in 0..n {
            if !self.ract[i] || (phase_l && nlrow[i]) {
                continue;
            }
            let ri = if o.nz_counts {
                self.rows[i].iter().filter(|e| e.v().mag() != 0.0).count() as u64
            } else {
                self.rows[i].len() as u64
            };
            for e in &self.rows[i] {
                let t = e.col;
                if phase_l && nlcol[t as usize] {
                    continue;
                }
                let v = e.v();
                if !(acceptable(v, self.cmax[t as usize], prm)
                    || (o.singleton_exempt && ri == 1 && pivot_ok(v.mag(), prm.pivtol)))
                {
                    continue;
                }
                let ct = if o.nz_counts {
                    cnz[t as usize]
                } else {
                    self.cols[t as usize].len() as u64
                };
                let prod = (ri - 1) * (ct - 1);
                let av = v.mag();
                let better = match best {
                    None => true,
                    Some((bp, bv, bt, bi)) => {
                        prod < bp
                            || (prod == bp
                                && (av > bv
                                    || (av == bv && (t < bt || (t == bt && (i as u32) < bi)))))
                    }
                };
                if better {
                    best = Some((prod, av, t, i as u32));
                }
            }
        }
        best.map(|(_, _, t, i)| (i as usize, t))
    }
}

/// What the driver ([`drive`]) needs from a pivot engine: the active entries' values and
/// counts, the column maximum over active rows, the Markowitz search and the elimination.
/// [`Engine`] is the reference (full scans, sorted merges, the rules written out literally);
/// [`Fast`] produces the same pivots and values with incremental data structures.
trait Pivoting<S: Scalar> {
    /// `a - acc` of active entry (r, c); zero if (r, c) is not an active entry.
    fn value(&self, r: usize, c: u32) -> S;
    fn row_count(&self, r: usize) -> usize;
    fn col_count(&self, c: u32) -> usize;
    fn col_active(&self, c: usize) -> bool;
    /// Entries (L + U incl. fill) of the steps eliminated so far.
    fn nent(&self) -> usize;
    fn col_max(&mut self, c: u32) -> f64;
    fn markowitz(
        &mut self,
        nlrow: &[bool],
        nlcol: &[bool],
        phase_l: bool,
        prm: PivotParams,
        o: EngineOpts,
    ) -> Option<(usize, u32)>;
    fn eliminate(&mut self, r: usize, c: u32, rec: Option<&mut Vec<(u32, u32, S)>>) -> S;
}

impl<S: Scalar> Pivoting<S> for Engine<S> {
    fn value(&self, r: usize, c: u32) -> S {
        self.find(r, c).map_or(S::ZERO, |x| x.v())
    }
    fn row_count(&self, r: usize) -> usize {
        self.rows[r].len()
    }
    fn col_count(&self, c: u32) -> usize {
        self.cols[c as usize].len()
    }
    fn col_active(&self, c: usize) -> bool {
        self.cact[c]
    }
    fn nent(&self) -> usize {
        self.nent
    }
    fn col_max(&mut self, c: u32) -> f64 {
        Engine::col_max(self, c)
    }
    fn markowitz(
        &mut self,
        nlrow: &[bool],
        nlcol: &[bool],
        phase_l: bool,
        prm: PivotParams,
        o: EngineOpts,
    ) -> Option<(usize, u32)> {
        Engine::markowitz(self, nlrow, nlcol, phase_l, prm, o)
    }
    fn eliminate(&mut self, r: usize, c: u32, rec: Option<&mut Vec<(u32, u32, S)>>) -> S {
        Engine::eliminate(self, r, c, rec)
    }
}

/// Heap key of a candidate entry: `(product, |v| bits reversed, column, row)`. Ascending tuple
/// order is the spec's Markowitz order as `Engine::markowitz` applies it (smaller
/// product, then larger |v|, then smaller column, then smaller row), because pushed entries
/// have a positive finite |v| (they pass `pivot_ok`), whose bit patterns order like the values.
/// A strict total order over distinct entries: the minimum does not depend on visiting order.
type Key = (u64, Reverse<u64>, u32, u32);

/// The fast pivot engine (no diagonal preference): the reference [`Engine`]'s state and
/// elimination with O(1) entry positions ([`Act`]), plus
/// - column maxima cached per column and invalidated only for the columns an elimination
///   touches (the pivot row's columns: the only columns whose active values or rows change);
/// - two lazy min-heaps of entries keyed by the full Markowitz key ([`Key`]), one for L x L
///   entries (the L phase searches only these) and one for the rest.
///
/// Invariant: every active entry that is acceptable now (the reference predicate) has a heap
/// element carrying its *current* key. A key (r_i, c_t, v) changes only for entries of the
/// rows that received an update (the pivot column's rows) or of the columns that did (the
/// pivot row's columns): only those columns lose an active row or change values, only those
/// rows lose an entry or change values. Acceptability depends on v, r_i (singleton exemption)
/// and `cmax(t)`, so it too changes only there. After each elimination every entry of those
/// rows and columns, fill included, is visited again and pushed if acceptable (an entry in
/// both is pushed once); an unacceptable entry is not pushed, and it cannot become acceptable
/// before it is visited again. A search pops elements whose key is stale (value, product, or
/// the entry is gone) or whose entry is not acceptable now, and returns the first valid one
/// without popping it: the minimum key over all acceptable entries, which is the reference's
/// pick. Every element is popped at most once, so the total search cost is bounded by the
/// pushes, i.e. by the elimination work.
///
/// The heaps are built at the first Markowitz search (the static path needs none). When the
/// active submatrix fills in, re-pushing whole rows and columns per step costs more than a full
/// scan; once 8 x the maintenance pushes exceed the entries a full scan per search would have
/// visited (plus 16n; judged at the end of each window of 32 searches, or as soon as they exceed
/// 32 scans of the current active entries), the engine drops the heaps and
/// runs the reference search ([`Engine::markowitz`]) for the remaining steps. Both searches
/// return the same pivot, so the switch changes nothing but the cost.
///
/// `nz_counts` (the singular recovery's second pass): the key's counts are the active entries
/// not exactly zero per row and column (`rnz`, `cnz`), kept while the heaps run. They change
/// only in the rows and columns the invariant above already re-pushes (an elimination removes
/// the pivot row's entries from the pivot row's columns and the pivot column's entries from
/// the pivot column's rows, and updates or fills only entries in those rows x columns), so
/// those rows and columns are recounted before their entries are pushed again.
///
/// Dense lines (not with `nz_counts`): a supply node's row and column can hold almost every
/// node, and every elimination next to it would re-push the whole line (O(n) per step, which
/// also trips the switch to full scans). At the heap build, rows and columns with more than
/// max(64, 8 x the average) active entries are marked dense (at most [`DENSE_CAP`] per side,
/// longest first); the marks never change. Entries of a dense row or column are never pushed:
/// the heap invariant above holds for the other entries, unchanged (their keys and
/// acceptability do not depend on the marks). Each dense line has an exact lower bound on the
/// product of every one of its entries: a dense column t's entries have r_i >= 1, and r_i = 1
/// only for a singleton row, so prod >= 0 if the column holds a singleton row (`nsc[t] > 0`)
/// and prod >= c_t - 1 otherwise; a dense row likewise with singleton columns (`nsr`). The
/// singleton counts change only for the rows of the pivot column and the columns of the pivot
/// row (the only lines whose lengths change), so they are kept in O(|pivot row| + |pivot
/// column|) per step. A search takes the heap minimum and then scans each active dense line
/// (the L phase skips nonlinear lines and entries, as the heaps do) whose bound is <= the best
/// product so far (ties on the product are decided by |v|, t, i, so a bound equal to it can
/// still win); a scan computes every entry's exact key with the reference predicate, and a
/// dense row's scan skips the entries of dense columns (their column covers them: scanned, or
/// skipped because its bound exceeds a product >= the final one). The result is the minimum key
/// over all acceptable entries, the same pick as without the marks; they change only the cost.
struct Fast<S: Scalar> {
    e: Act<S>,
    cm: Vec<f64>,
    cm_ok: Vec<bool>,
    nlrow: Vec<bool>,
    nlcol: Vec<bool>,
    heaps: [BinaryHeap<Reverse<Key>>; 2],
    prm: PivotParams,
    trows: Vec<u32>,
    tcols: Vec<u32>,
    /// Heaps built (first search done) / switched to full scans.
    heap_on: bool,
    scan: bool,
    /// Elements pushed after the heaps were built (maintenance); entries a full scan per search
    /// would have visited; active entries now.
    pushes: u64,
    scan_equiv: u64,
    searches: u32,
    active: u64,
    /// `nz_counts`: per row / column, active entries with `|v| != 0` (valid while the heaps run).
    nz: bool,
    rnz: Vec<u32>,
    cnz: Vec<u32>,
    /// `singleton_exempt` (the same in every search of one ordering).
    sx: bool,
    /// Rows already pushed in the current elimination's maintenance (all false between steps).
    tmark: Vec<bool>,
    /// Dense lines exist (then `drow`, `dcol`, `nsr`, `nsc` have length n, else they are empty).
    dense: bool,
    drow: Vec<bool>,
    dcol: Vec<bool>,
    dense_rows: Vec<u32>,
    dense_cols: Vec<u32>,
    /// Per dense row: its active columns with one active entry; per dense column: its active
    /// rows with one active entry.
    nsr: Vec<u32>,
    nsc: Vec<u32>,
    /// Entries visited by dense-line scans (cost model of the switch to scans, with `pushes`).
    dscan: u64,
}

/// At most this many dense rows (and columns): a dense line is scanned whenever its bound can
/// win, so the cap bounds the per-search overhead.
const DENSE_CAP: usize = 32;

#[cfg(test)]
thread_local! {
    /// Test override of the dense-line selection: (count threshold, cap).
    static DENSE_OVERRIDE: std::cell::Cell<Option<(usize, usize)>> =
        const { std::cell::Cell::new(None) };
    /// Test counters: dense lines selected, dense lines scanned, dense lines skipped by bound.
    static DENSE_STATS: std::cell::Cell<[u64; 3]> = const { std::cell::Cell::new([0; 3]) };
}

#[cfg(test)]
fn dense_stat(k: usize, by: u64) {
    DENSE_STATS.with(|c| {
        let mut s = c.get();
        s[k] += by;
        c.set(s);
    });
}

/// Indices of the lines (with activity `act`, lengths `len`) longer than `thr`, longest first
/// (ties by index), at most `cap`.
fn pick_dense(act: &[bool], len: impl Fn(usize) -> usize, thr: usize, cap: usize) -> Vec<u32> {
    let mut v: Vec<u32> = (0..act.len())
        .filter(|&k| act[k] && len(k) > thr)
        .map(|k| k as u32)
        .collect();
    v.sort_unstable_by_key(|&k| (Reverse(len(k as usize)), k));
    v.truncate(cap);
    v
}

impl<S: Scalar> Fast<S> {
    fn new(e: Act<S>, nlrow: &[bool], nlcol: &[bool], prm: PivotParams, o: EngineOpts) -> Fast<S> {
        let nz = o.nz_counts;
        let n = e.rows.len();
        let active = e.rows.iter().map(|r| r.len() as u64).sum();
        Fast {
            e,
            cm: vec![0.0; n],
            cm_ok: vec![false; n],
            nlrow: nlrow.to_vec(),
            nlcol: nlcol.to_vec(),
            heaps: [BinaryHeap::new(), BinaryHeap::new()],
            prm,
            trows: Vec::new(),
            tcols: Vec::new(),
            heap_on: false,
            scan: false,
            pushes: 0,
            scan_equiv: 0,
            searches: 0,
            active,
            nz,
            rnz: if nz { vec![0; n] } else { Vec::new() },
            cnz: if nz { vec![0; n] } else { Vec::new() },
            sx: o.singleton_exempt,
            tmark: vec![false; n],
            dense: false,
            drow: Vec::new(),
            dcol: Vec::new(),
            dense_rows: Vec::new(),
            dense_cols: Vec::new(),
            nsr: Vec::new(),
            nsc: Vec::new(),
            dscan: 0,
        }
    }

    /// Marks the dense lines and counts their singletons (at the heap build, before the
    /// pushes). Nothing with `nz_counts`.
    fn init_dense(&mut self) {
        if self.nz {
            return;
        }
        let n = self.e.rows.len();
        let nact = self.e.ract.iter().filter(|&&a| a).count().max(1) as u64;
        let avg = self.active.div_ceil(nact) as usize;
        let (thr, cap) = {
            let d = (64usize.max(8 * avg), DENSE_CAP);
            #[cfg(test)]
            let d = DENSE_OVERRIDE.with(|c| c.get()).unwrap_or(d);
            d
        };
        let e = &self.e;
        let dr = pick_dense(&e.ract, |i| e.rows[i].len(), thr, cap);
        let dc = pick_dense(&e.cact, |t| e.cols[t].len(), thr, cap);
        if dr.is_empty() && dc.is_empty() {
            return;
        }
        #[cfg(test)]
        dense_stat(0, (dr.len() + dc.len()) as u64);
        self.dense = true;
        self.drow = vec![false; n];
        self.dcol = vec![false; n];
        self.nsr = vec![0; n];
        self.nsc = vec![0; n];
        for &i in &dr {
            self.drow[i as usize] = true;
        }
        for &t in &dc {
            self.dcol[t as usize] = true;
        }
        (self.dense_rows, self.dense_cols) = (dr, dc);
        for i in 0..n {
            if self.e.ract[i] {
                self.single_row(i, 1);
            }
        }
        for t in 0..n {
            if self.e.cact[t] {
                self.single_col(t, 1);
            }
        }
    }

    /// If active row i has one entry and its column is dense, add `d` (+1 / -1) to that
    /// column's singleton count.
    #[inline]
    fn single_row(&mut self, i: usize, d: i32) {
        if let [en] = self.e.rows[i][..] {
            let t = en.col as usize;
            if self.dcol[t] {
                self.nsc[t] = self.nsc[t].wrapping_add_signed(d);
            }
        }
    }

    /// If active column t has one entry and its row is dense, add `d` to that row's count.
    #[inline]
    fn single_col(&mut self, t: usize, d: i32) {
        if let [(i, _)] = self.e.cols[t][..] {
            let i = i as usize;
            if self.drow[i] {
                self.nsr[i] = self.nsr[i].wrapping_add_signed(d);
            }
        }
    }

    /// The singleton counts recomputed from scratch equal the maintained ones.
    #[cfg(test)]
    fn check_dense(&self) {
        for &t in &self.dense_cols {
            let t = t as usize;
            if self.e.cact[t] {
                let k = self.e.cols[t]
                    .iter()
                    .filter(|&&(i, _)| self.e.rows[i as usize].len() == 1)
                    .count();
                assert_eq!(self.nsc[t] as usize, k, "nsc[{t}]");
            }
        }
        for &i in &self.dense_rows {
            let i = i as usize;
            if self.e.ract[i] {
                let k = self.e.rows[i]
                    .iter()
                    .filter(|en| self.e.cols[en.col as usize].len() == 1)
                    .count();
                assert_eq!(self.nsr[i] as usize, k, "nsr[{i}]");
            }
        }
    }

    /// Lowers `best` to the minimum key over the acceptable entries of the dense lines (L x L
    /// entries only in the L phase); see the struct doc for why skipped lines cannot win.
    fn dense_search(&mut self, mut best: Option<Key>, phase_l: bool) -> Option<Key> {
        #[cfg(test)]
        self.check_dense();
        let (sx, prm) = (self.sx, self.prm);
        let beats = |best: &Option<Key>, prod: u64| best.is_none_or(|b| prod <= b.0);
        for k in 0..self.dense_cols.len() {
            let t = self.dense_cols[k];
            let tu = t as usize;
            if !self.e.cact[tu] || (phase_l && self.nlcol[tu]) || self.e.cols[tu].is_empty() {
                continue;
            }
            let ct = self.e.cols[tu].len() as u64;
            let lb = if self.nsc[tu] > 0 { 0 } else { ct - 1 };
            if !beats(&best, lb) {
                #[cfg(test)]
                dense_stat(2, 1);
                continue;
            }
            #[cfg(test)]
            dense_stat(1, 1);
            self.dscan += ct;
            let cm = self.cmax(t);
            for q in 0..ct as usize {
                let (i, rp) = self.e.cols[tu][q];
                if phase_l && self.nlrow[i as usize] {
                    continue;
                }
                let ri = self.e.rows[i as usize].len() as u64;
                let prod = (ri - 1) * (ct - 1);
                if !beats(&best, prod) {
                    continue;
                }
                let v = self.e.rows[i as usize][rp as usize].v();
                if !((sx && ri == 1 && pivot_ok(v.mag(), prm.pivtol)) || acceptable(v, cm, prm)) {
                    continue;
                }
                let key = (prod, Reverse(v.mag().to_bits()), t, i);
                if best.is_none_or(|b| key < b) {
                    best = Some(key);
                }
            }
        }
        for k in 0..self.dense_rows.len() {
            let i = self.dense_rows[k];
            let iu = i as usize;
            if !self.e.ract[iu] || (phase_l && self.nlrow[iu]) || self.e.rows[iu].is_empty() {
                continue;
            }
            let ri = self.e.rows[iu].len() as u64;
            let lb = if self.nsr[iu] > 0 { 0 } else { ri - 1 };
            if !beats(&best, lb) {
                #[cfg(test)]
                dense_stat(2, 1);
                continue;
            }
            #[cfg(test)]
            dense_stat(1, 1);
            self.dscan += ri;
            for q in 0..ri as usize {
                let en = self.e.rows[iu][q];
                let t = en.col;
                if self.dcol[t as usize] || (phase_l && self.nlcol[t as usize]) {
                    continue;
                }
                let ct = self.e.cols[t as usize].len() as u64;
                let prod = (ri - 1) * (ct - 1);
                if !beats(&best, prod) {
                    continue;
                }
                let v = en.v();
                if !((sx && ri == 1 && pivot_ok(v.mag(), prm.pivtol))
                    || acceptable(v, self.cmax(t), prm))
                {
                    continue;
                }
                let key = (prod, Reverse(v.mag().to_bits()), t, i);
                if best.is_none_or(|b| key < b) {
                    best = Some(key);
                }
            }
        }
        best
    }

    /// Row i's count in the Markowitz key (structural, or not exactly zero with `nz`).
    #[inline]
    fn rcount(&self, i: usize) -> usize {
        if self.nz {
            self.rnz[i] as usize
        } else {
            self.e.rows[i].len()
        }
    }

    /// Column t's count in the Markowitz key.
    #[inline]
    fn ccount(&self, t: usize) -> usize {
        if self.nz {
            self.cnz[t] as usize
        } else {
            self.e.cols[t].len()
        }
    }

    fn recount_row(&mut self, i: u32) {
        let row = &self.e.rows[i as usize];
        self.rnz[i as usize] = row.iter().filter(|x| x.v().mag() != 0.0).count() as u32;
    }

    fn recount_col(&mut self, t: u32) {
        let e = &self.e;
        let k = e.cols[t as usize]
            .iter()
            .filter(|&&(j, rp)| e.rows[j as usize][rp as usize].v().mag() != 0.0)
            .count();
        self.cnz[t as usize] = k as u32;
    }

    #[inline]
    fn cmax(&mut self, t: u32) -> f64 {
        let t = t as usize;
        if !self.cm_ok[t] {
            self.cm[t] = self.e.col_max(t as u32);
            self.cm_ok[t] = true;
        }
        self.cm[t]
    }

    /// Push entry (i, t) if it is acceptable now (`valid`'s predicate); `pushes` counts the
    /// `pivot_ok` entries visited (the cost model of the switch to scans).
    #[inline]
    fn push(&mut self, i: u32, t: u32, v: S, ri: usize, ct: usize) {
        if self.dense && (self.drow[i as usize] || self.dcol[t as usize]) {
            return;
        }
        if !pivot_ok(v.mag(), self.prm.pivtol) {
            return;
        }
        self.pushes += 1;
        if !((self.sx && ri == 1) || acceptable(v, self.cmax(t), self.prm)) {
            return;
        }
        let prod = (ri as u64 - 1) * (ct as u64 - 1);
        let h = (self.nlrow[i as usize] || self.nlcol[t as usize]) as usize;
        self.heaps[h].push(Reverse((prod, Reverse(v.mag().to_bits()), t, i)));
    }

    fn push_row(&mut self, i: u32) {
        if self.dense && self.drow[i as usize] {
            return;
        }
        let ri = self.rcount(i as usize);
        for q in 0..self.e.rows[i as usize].len() {
            let en = self.e.rows[i as usize][q];
            let ct = self.ccount(en.col as usize);
            self.push(i, en.col, en.v(), ri, ct);
        }
    }

    /// Push column t's entries except those of rows marked in `tmark` (pushed by `push_row`
    /// with the same, current key).
    fn push_col(&mut self, t: u32) {
        if self.dense && self.dcol[t as usize] {
            return;
        }
        let ct = self.ccount(t as usize);
        for q in 0..self.e.cols[t as usize].len() {
            let (i, rp) = self.e.cols[t as usize][q];
            if self.tmark[i as usize] {
                continue;
            }
            let ri = self.rcount(i as usize);
            let v = self.e.rows[i as usize][rp as usize].v();
            self.push(i, t, v, ri, ct);
        }
    }

    /// The heap element's key is the entry's current key and the entry is acceptable now
    /// (the reference predicate).
    fn valid(&mut self, k: Key, o: EngineOpts) -> bool {
        let (prod, Reverse(avb), t, i) = k;
        let Some(en) = self.e.find(i as usize, t) else {
            return false;
        };
        let v = en.v();
        let ri = self.rcount(i as usize) as u64;
        let ct = self.ccount(t as usize) as u64;
        if v.mag().to_bits() != avb || (ri - 1) * (ct - 1) != prod {
            return false;
        }
        (o.singleton_exempt && ri == 1 && pivot_ok(v.mag(), self.prm.pivtol))
            || acceptable(v, self.cmax(t), self.prm)
    }

    /// The minimum valid element of heap `h` (stale and unacceptable elements are dropped).
    fn top(&mut self, h: usize, o: EngineOpts) -> Option<Key> {
        while let Some(&Reverse(k)) = self.heaps[h].peek() {
            if self.valid(k, o) {
                return Some(k);
            }
            self.heaps[h].pop();
        }
        None
    }
}

impl<S: Scalar> Pivoting<S> for Fast<S> {
    fn value(&self, r: usize, c: u32) -> S {
        self.e.find(r, c).map_or(S::ZERO, |x| x.v())
    }
    fn row_count(&self, r: usize) -> usize {
        self.e.rows[r].len()
    }
    fn col_count(&self, c: u32) -> usize {
        self.e.cols[c as usize].len()
    }
    fn col_active(&self, c: usize) -> bool {
        self.e.cact[c]
    }
    fn nent(&self) -> usize {
        self.e.nent
    }
    fn col_max(&mut self, c: u32) -> f64 {
        self.cmax(c)
    }
    fn markowitz(
        &mut self,
        nlrow: &[bool],
        nlcol: &[bool],
        phase_l: bool,
        prm: PivotParams,
        o: EngineOpts,
    ) -> Option<(usize, u32)> {
        debug_assert!(o.no_diag_pref && o.singleton_exempt == self.sx);
        debug_assert!(prm.pivtol.to_bits() == self.prm.pivtol.to_bits());
        if self.scan {
            return self.e.markowitz(nlrow, nlcol, phase_l, prm, o);
        }
        if !self.heap_on {
            self.heap_on = true;
            if self.nz {
                for i in 0..self.e.rows.len() {
                    if self.e.ract[i] {
                        self.recount_row(i as u32);
                    }
                }
                for t in 0..self.e.cols.len() {
                    if self.e.cact[t] {
                        self.recount_col(t as u32);
                    }
                }
            }
            self.init_dense();
            for i in 0..self.e.rows.len() {
                if self.e.ract[i] {
                    self.push_row(i as u32);
                }
            }
            self.pushes = 0;
        }
        self.scan_equiv += self.active;
        self.searches += 1;
        // a push (heap sift, cache misses) costs about 8 entry visits of a scan (dense-line
        // scans count as scan entries); judged at the end of each window of 32 searches, or
        // earlier once the cost already exceeds what scans would cost over the whole window: one
        // burst (eliminating a supply node's pivot re-pushes all its neighbours once) must not
        // switch the remaining steps to full scans when it is cheap over the window
        let cost = 8 * self.pushes + self.dscan;
        let slack = 16 * self.e.rows.len() as u64;
        let switch = cost > 32 * self.active + slack
            || (self.searches == 32 && cost > self.scan_equiv + slack);
        if self.searches == 32 {
            (self.pushes, self.scan_equiv, self.searches, self.dscan) = (0, 0, 0, 0);
        }
        if switch {
            // fill made the heap maintenance dearer than scanning: full scans from here
            self.scan = true;
            self.heaps = [BinaryHeap::new(), BinaryHeap::new()];
            return self.e.markowitz(nlrow, nlcol, phase_l, prm, o);
        }
        let a = self.top(0, o);
        let b = if phase_l { None } else { self.top(1, o) };
        let mut best = match (a, b) {
            (Some(x), Some(y)) => Some(x.min(y)),
            (x, y) => x.or(y),
        };
        if self.dense {
            best = self.dense_search(best, phase_l);
        }
        best.map(|(_, _, t, i)| (i as usize, t))
    }
    fn eliminate(&mut self, r: usize, c: u32, rec: Option<&mut Vec<(u32, u32, S)>>) -> S {
        self.trows.clear();
        self.trows.extend(
            self.e.cols[c as usize]
                .iter()
                .map(|x| x.0)
                .filter(|&i| i as usize != r),
        );
        self.tcols.clear();
        self.tcols
            .extend(self.e.rows[r].iter().map(|x| x.col).filter(|&t| t != c));
        let rlen = |e: &Act<S>, rows: &[u32]| -> u64 {
            rows.iter().map(|&i| e.rows[i as usize].len() as u64).sum()
        };
        let before = self.e.rows[r].len() as u64 + rlen(&self.e, &self.trows);
        // singleton counts of the dense lines: only the pivot column's rows and the pivot
        // row's columns change length; take them out before, add the survivors back after
        let dense = self.dense && self.heap_on && !self.scan;
        if dense {
            self.single_row(r, -1);
            self.single_col(c as usize, -1);
            for k in 0..self.trows.len() {
                self.single_row(self.trows[k] as usize, -1);
            }
            for k in 0..self.tcols.len() {
                self.single_col(self.tcols[k] as usize, -1);
            }
        }
        let u = self.e.eliminate(r, c, rec);
        if dense {
            for k in 0..self.trows.len() {
                self.single_row(self.trows[k] as usize, 1);
            }
            for k in 0..self.tcols.len() {
                self.single_col(self.tcols[k] as usize, 1);
            }
        }
        self.active = self.active + rlen(&self.e, &self.trows) - before;
        let (trows, tcols) = (
            std::mem::take(&mut self.trows),
            std::mem::take(&mut self.tcols),
        );
        for &t in &tcols {
            self.cm_ok[t as usize] = false;
        }
        if self.heap_on && !self.scan {
            if self.nz {
                for &i in &trows {
                    self.recount_row(i);
                }
                for &t in &tcols {
                    self.recount_col(t);
                }
            }
            for &i in &trows {
                self.push_row(i);
                self.tmark[i as usize] = true;
            }
            for &t in &tcols {
                self.push_col(t);
            }
            for &i in &trows {
                self.tmark[i as usize] = false;
            }
        }
        (self.trows, self.tcols) = (trows, tcols);
        u
    }
}

/// Numeric ordering at a reorder point. `a_of(pidx)` gives the value of pattern entry pidx.
/// The fast engine runs unless `o.reference` is set or the rules ask for the diagonal preference
/// (a diagnostic rule; the reference engine only).
pub(crate) fn order_numeric<S: Scalar>(
    csr: &Csr,
    nlrow: &[bool],
    nlcol: &[bool],
    st: &StaticSeq,
    a_of: &dyn Fn(u32) -> S,
    prm: PivotParams,
    o: EngineOpts,
) -> Result<NumOrder<S>, LuError> {
    if o.reference || !o.no_diag_pref {
        let mut e = Engine::new(csr, a_of);
        drive(&mut e, csr.n, nlrow, nlcol, st, prm, o)
    } else {
        let mut f = Fast::new(Act::new(csr, a_of), nlrow, nlcol, prm, o);
        drive(&mut f, csr.n, nlrow, nlcol, st, prm, o)
    }
}

fn drive<S: Scalar, P: Pivoting<S>>(
    e: &mut P,
    n: usize,
    nlrow: &[bool],
    nlcol: &[bool],
    st: &StaticSeq,
    prm: PivotParams,
    o: EngineOpts,
) -> Result<NumOrder<S>, LuError> {
    let mut out = NumOrder {
        piv_row: Vec::with_capacity(n),
        piv_col: Vec::with_capacity(n),
        p: n,
        static_steps: n,
        piv_u: Vec::with_capacity(n),
        record: Vec::new(),
        fail: None,
        probe_fails: 0,
        nent: 0,
    };
    let mut use_static = true;
    let mut phase_l = true;
    let cap = st.lphase.cap();
    for s in 0..n {
        if use_static && phase_l && s == st.p {
            phase_l = false;
            out.p = s;
        }
        let mut pick = None;
        if use_static {
            let (r, c) = (st.piv_row[s] as usize, st.piv_col[s]);
            let v = e.value(r, c);
            let cmax = e.col_max(c);
            let rcount = e.row_count(r) as u32;
            let ccount = e.col_count(c) as u32;
            let ok = o.force_fail != Some(s as u32)
                && (acceptable(v, cmax, prm)
                    || (o.singleton_exempt && rcount == 1 && pivot_ok(v.mag(), prm.pivtol)));
            if ok {
                pick = Some((r, c));
            } else if o.probe && pivot_ok(v.mag(), prm.pivtol) && o.force_fail != Some(s as u32) {
                out.probe_fails += 1;
                if out.fail.is_none() {
                    out.fail = Some(crate::StaticFailure {
                        step: s as u32,
                        row: r as u32,
                        col: c,
                        value: v.report(),
                        cmax,
                        row_count: rcount,
                        col_count: ccount,
                    });
                }
                pick = Some((r, c));
            } else {
                use_static = false;
                out.static_steps = s;
                if out.fail.is_none() {
                    out.fail = Some(crate::StaticFailure {
                        step: s as u32,
                        row: r as u32,
                        col: c,
                        value: v.report(),
                        cmax,
                        row_count: rcount,
                        col_count: ccount,
                    });
                }
            }
        }
        if pick.is_none() {
            loop {
                if let Some(rc) = e.markowitz(nlrow, nlcol, phase_l, prm, o) {
                    if let (true, Some(cap)) = (phase_l, cap) {
                        // LPhase::Capped: the best L x L candidate costs too much
                        let ri = e.row_count(rc.0) as u64;
                        let ct = e.col_count(rc.1) as u64;
                        if (ri - 1) * (ct - 1) > cap {
                            phase_l = false;
                            out.p = s;
                            continue;
                        }
                    }
                    pick = Some(rc);
                    break;
                }
                if phase_l {
                    phase_l = false;
                    out.p = s;
                    continue;
                }
                let col = (0..n).find(|&t| e.col_active(t)).unwrap_or(0) as u32;
                return Err(LuError::Singular { col });
            }
        }
        let (r, c) = pick.expect("pivot chosen");
        let u = e.eliminate(
            r,
            c,
            if o.record {
                Some(&mut out.record)
            } else {
                None
            },
        );
        out.piv_row.push(r as u32);
        out.piv_col.push(c);
        out.piv_u.push(u);
    }
    if phase_l {
        out.p = n;
    }
    if cap.is_some() {
        // LPhase::Capped: the leading steps whose pivot row and column are both L
        out.p = (0..n)
            .take_while(|&s| !nlrow[out.piv_row[s] as usize] && !nlcol[out.piv_col[s] as usize])
            .count();
    }
    out.nent = e.nent();
    Ok(out)
}

#[cfg(test)]
mod act_tests {
    use super::*;
    use crate::mnagen::{self, MnaOpts, Rng};
    use crate::{Pattern, Symbolic};
    use std::collections::BTreeMap;

    /// [`ListIdx`] against a scan under random pushes and swap-removes, growing through and
    /// shrinking below [`SHORT`].
    #[test]
    fn listidx_matches_scan() {
        let mut rng = Rng(7);
        for round in 0..40 {
            let mut list: Vec<u32> = Vec::new();
            let mut idx = ListIdx::default();
            let span = [8, 40, 400, 5000][round % 4];
            for _ in 0..20_000 {
                let k = rng.below(span) as u32;
                let found = idx.find(k, list.len(), |q| list[q]);
                assert_eq!(found, list.iter().position(|&x| x == k));
                match found {
                    None if rng.below(3) > 0 || list.is_empty() => {
                        list.push(k);
                        idx.pushed(list.len(), |q| list[q]);
                    }
                    _ if !list.is_empty() => {
                        let q = found.unwrap_or(rng.below(list.len()));
                        idx.removing(q, list.len(), |x| list[x]);
                        list.swap_remove(q);
                    }
                    _ => {}
                }
            }
            for k in 0..span as u32 {
                assert_eq!(
                    idx.find(k, list.len(), |q| list[q]),
                    list.iter().position(|&x| x == k)
                );
            }
        }
    }

    /// Mixed MNA plus `rails` supply-like nodes coupled to a random `share` of the nodes (dense
    /// rows and columns, the case [`Act`] exists for).
    fn railed(
        seed: u64,
        nodes: usize,
        rails: usize,
        share: f64,
    ) -> (Pattern, Vec<(u32, u32, f64)>) {
        let m = mnagen::mna(&MnaOpts::mixed(nodes), seed);
        let mut rng = Rng(seed ^ 0xa11);
        let mut e: BTreeMap<(u32, u32), f64> = BTreeMap::new();
        for &(r, c, x) in &m.entries {
            e.insert((r, c), x);
        }
        for k in 0..rails.min(m.n) as u32 {
            for j in 0..m.n as u32 {
                if j != k && rng.chance(share) {
                    let g = rng.logu(1e-6, 1e3);
                    *e.entry((k, j)).or_insert(0.0) -= g;
                    *e.entry((j, k)).or_insert(0.0) -= g;
                    *e.entry((k, k)).or_insert(0.0) += g;
                    *e.entry((j, j)).or_insert(0.0) += g;
                }
            }
        }
        let entries: Vec<(u32, u32, f64)> = e.into_iter().map(|((r, c), x)| (r, c, x)).collect();
        let pat = Pattern {
            n: m.n,
            entries: entries.iter().map(|&(r, c, _)| (r, c)).collect(),
            nonlinear_row: m.nonlinear_row.clone(),
            nonlinear_col: m.nonlinear_col.clone(),
        };
        (pat, entries)
    }

    /// G14 lower bound: on mixed MNA patterns with supply rails (structurally
    /// symmetric after the matching or not, both L-phase rules) the final [`CoreBound`] never
    /// exceeds the layout's exact multiply-adds and entries of the same sequence, and the order
    /// does not depend on the budget; so for every budget the ordering declines only what the
    /// layout declines. Both bound kinds (the unit graph's own degrees, the core graph) and
    /// tight bounds (which decline at budget = exact - 1 in the ordering) are exercised.
    #[test]
    fn core_bound_is_a_lower_bound() {
        let (mut own, mut core, mut tight) = (0, 0, 0);
        for seed in 0..48u64 {
            let nodes = [20, 60, 150][seed as usize % 3];
            let rails = seed as usize % 3;
            let share = [0.2, 0.6][(seed / 3) as usize % 2];
            let (mut pat, _) = railed(seed, nodes, rails, share);
            if seed % 4 == 3 {
                // structurally symmetric with a full diagonal (the matching keeps it)
                let mut e: Vec<(u32, u32)> = pat
                    .entries
                    .iter()
                    .flat_map(|&(r, c)| [(r, c), (c, r)])
                    .collect();
                e.extend((0..pat.n as u32).map(|r| (r, r)));
                e.sort_unstable();
                e.dedup();
                pat.entries = e;
            }
            let Ok(csr) = Csr::build(&pat) else {
                continue;
            };
            let Ok(mrow) = match_columns(&csr) else {
                continue;
            };
            let nlrow = crate::pattern::partition(&pat.nonlinear_row, pat.n).unwrap();
            let nlcol = crate::pattern::partition(&pat.nonlinear_col, pat.n).unwrap();
            let unit_n: Vec<bool> = (0..csr.n)
                .map(|c| nlrow[mrow[c] as usize] || nlcol[c])
                .collect();
            for lphase in [LPhase::All, LPhase::Capped(4)] {
                let Ok(sym) = Symbolic::analyze_limited(&pat, lphase, u64::MAX) else {
                    continue;
                };
                let (exact, ent) = (sym.info().pairs, sym.info().entries as u64);
                let (order, b) = min_degree_bound(&csr, &mrow, &unit_n, lphase, false, Some(exact))
                    .expect("bound <= exact");
                let b = b.expect("bound");
                assert!(b.fma <= exact && b.entries <= ent, "seed {seed}");
                assert_eq!(
                    order,
                    min_degree(&csr, &mrow, &unit_n, lphase, false, None).unwrap()
                );
                assert_eq!(
                    sym.static_sequence().0,
                    order
                        .iter()
                        .map(|&c| (mrow[c as usize], c))
                        .collect::<Vec<_>>()
                );
                if b.graph.is_some() {
                    core += 1;
                } else {
                    own += 1;
                }
                if b.fma == exact && exact > 0 {
                    tight += 1;
                    let e = min_degree(&csr, &mrow, &unit_n, lphase, false, Some(exact - 1));
                    assert!(
                        matches!(e, Err(LuError::TooLarge(sz)) if sz.fma == exact && !sz.exact),
                        "seed {seed}: {e:?}"
                    );
                }
            }
        }
        assert!(own > 5 && core > 5 && tight > 5, "{own} {core} {tight}");
    }

    /// [`min_degree`] (position map, unsorted lists) against the sorted-merge reference on
    /// matrices with dense supply rows, both L-phase rules, with and without the AMD remainder.
    #[test]
    fn min_degree_equals_merge_reference() {
        for seed in 0..30u64 {
            let nodes = [30, 100, 400][seed as usize % 3];
            let rails = seed as usize % 3;
            let share = [0.2, 0.6, 1.0][(seed / 3) as usize % 3];
            let (pat, _) = railed(seed, nodes, rails, share);
            let Ok(csr) = Csr::build(&pat) else {
                continue;
            };
            let Ok(mrow) = match_columns(&csr) else {
                continue;
            };
            let mut rng = Rng(seed ^ 0x3d);
            let unit_n: Vec<bool> = (0..csr.n).map(|_| rng.chance(0.3)).collect();
            for lphase in [LPhase::All, LPhase::Capped(4), LPhase::Capped(64)] {
                for amd_rest in [false, true] {
                    assert_eq!(
                        min_degree(&csr, &mrow, &unit_n, lphase, amd_rest, None).unwrap(),
                        min_degree_merge(&csr, &mrow, &unit_n, lphase, amd_rest),
                        "seed {seed} {lphase:?} {amd_rest}"
                    );
                }
            }
        }
    }

    /// The fast engine ([`Act`] + heaps) against the reference [`Engine`] on matrices with dense
    /// supply rows: pivot sequence, L phase, static steps, first failure, entry count, every
    /// pivot and every recorded factor value bitwise (records compared as sorted sets).
    #[test]
    fn fast_engine_equals_reference_with_rails() {
        // default dense-line selection, then every line with > 2 entries dense (no cap, and a
        // cap of 3), so the dense-line paths run on every seed
        for ovr in [None, Some((2, usize::MAX)), Some((2, 3))] {
            DENSE_OVERRIDE.with(|c| c.set(ovr));
            DENSE_STATS.with(|c| c.set([0; 3]));
            fast_engine_equals_reference_with_rails_once();
            DENSE_OVERRIDE.with(|c| c.set(None));
            let st = DENSE_STATS.with(|c| c.get());
            if ovr.is_some() {
                // lines marked, scanned, and skipped by their bound
                assert!(st.iter().all(|&x| x > 100), "{ovr:?} {st:?}");
            }
        }
    }

    fn fast_engine_equals_reference_with_rails_once() {
        let (mut fallbacks, mut nz_runs) = (0, 0);
        for seed in 0..24u64 {
            let nodes = [40, 120, 300][seed as usize % 3];
            let rails = 1 + seed as usize % 3;
            let share = [0.3, 0.7, 1.0][(seed / 3) as usize % 3];
            let (pat, entries) = railed(seed, nodes, rails, share);
            let Ok(sym) = Symbolic::analyze(&pat) else {
                continue;
            };
            let mut v = vec![0.0; sym.n_slots()];
            for &(r, c, x) in &entries {
                v[sym.slot(r, c).expect("entry") as usize] = x;
            }
            let si = &sym.inner;
            let mut rng = Rng(seed);
            // nz_counts (singular recovery, second pass) on values with exact zeros
            let mut vz = v.clone();
            for x in vz.iter_mut() {
                if rng.below(12) == 0 {
                    *x = if rng.below(2) == 0 { 0.0 } else { -0.0 };
                }
            }
            for (force, pivrel, nz) in [None, Some(0), Some(rng.below(si.csr.n) as u32)]
                .into_iter()
                .flat_map(|f| [1e-3, 0.5].map(|p| (f, p)))
                .flat_map(|(f, p)| [false, true].map(|z| (f, p, z)))
            {
                let vals = if nz { &vz } else { &v };
                let a_of = |pidx: u32| vals[si.slot_of_pidx[pidx as usize] as usize];
                {
                    let prm = PivotParams {
                        pivrel,
                        ..PivotParams::DEFAULT
                    };
                    let o = EngineOpts {
                        force_fail: force,
                        record: true,
                        no_diag_pref: true,
                        nz_counts: nz,
                        ..Default::default()
                    };
                    let (cs, st) = (&si.csr, &si.st);
                    let oa = EngineOpts {
                        reference: true,
                        ..o
                    };
                    let ra = order_numeric(cs, &si.nlrow, &si.nlcol, st, &a_of, prm, oa);
                    let rb = order_numeric(cs, &si.nlrow, &si.nlcol, st, &a_of, prm, o);
                    let (mut a, mut b) = match (ra, rb) {
                        (Ok(a), Ok(b)) => (a, b),
                        (ra, rb) => {
                            assert_eq!(ra.err(), rb.err(), "seed {seed}");
                            continue;
                        }
                    };
                    fallbacks += (a.static_steps < cs.n) as u32;
                    nz_runs += (nz && a.static_steps < cs.n) as u32;
                    let seq = |x: &NumOrder| (x.piv_row.clone(), x.piv_col.clone(), x.p);
                    assert_eq!(seq(&a), seq(&b), "seed {seed}");
                    assert_eq!(a.static_steps, b.static_steps);
                    assert_eq!(a.fail, b.fail);
                    assert_eq!(a.nent, b.nent);
                    let bits = |x: &[f64]| x.iter().map(|v| v.to_bits()).collect::<Vec<_>>();
                    assert_eq!(bits(&a.piv_u), bits(&b.piv_u));
                    let key = |r: &mut Vec<(u32, u32, f64)>| {
                        r.sort_by_key(|x| (x.0, x.1));
                        r.iter()
                            .map(|x| (x.0, x.1, x.2.to_bits()))
                            .collect::<Vec<_>>()
                    };
                    assert_eq!(key(&mut a.record), key(&mut b.record), "seed {seed}");
                }
            }
        }
        assert!(fallbacks > 20 && nz_runs > 10, "{fallbacks} {nz_runs}");
    }
}

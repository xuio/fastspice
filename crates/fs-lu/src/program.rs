//! Symbolic factorization of a pivot sequence (S1 for the static sequence, S6 after a fallback).
//!
//! Step coordinates: step s has pivot row `piv_row[s]` and pivot column `piv_col[s]` (IR); the
//! permuted matrix B(s,t) = A(piv_row[s], piv_col[t]) is factored in natural order. Steps
//! `0..p` are the L phase, `p..n` the N phase.
//!
//! Entry layout (the value index `e` of every structural entry of L+U, original or fill):
//! - region S = all entries of L-phase columns (j < p), column-major, rows ascending, followed by
//!   the entries of N columns in L-phase rows (i < p <= j), column-major, rows ascending;
//! - region N (`nb_start..nent`) = the N block (i >= p and j >= p), column-major, rows ascending.
//!
//! Region S is step data (an ITER entry has an N row and an N column, so it lies in
//! the N block; every entry outside the N block and every pair with k < p is constant within a
//! step). For the static sequence the layout is the slot layout of `values`.

use std::collections::BinaryHeap;

use std::cmp::Reverse;

use crate::pattern::{Csr, Fnv, NONE};
use crate::{LuError, LuSize, ProgramExport, ProgramInfo};
use fs_spec::guards::{G14_LU_ENTRIES_CAP, G14_LU_FMA_CAP};

/// A program/tape index or count as u32. G14 bounds every program before allocation
/// (`G14_LU_FMA_CAP`, `G14_LU_ENTRIES_CAP`), so this never fires; it turns a would-be wrap
/// into a loud failure instead of a corrupted program.
#[inline]
pub(crate) fn ix(x: usize) -> u32 {
    u32::try_from(x).unwrap_or_else(|_| {
        panic!("fs-lu: program index {x} exceeds u32 (G14 size guard bypassed)")
    })
}

/// G14 budgets of one program build (loop tier): `pair` = the per-pair
/// program's multiply-add budget (`min(max_fma, G14_LU_FMA_CAP)`), `looped` = the loop tier's
/// (`fs_luloopfma`, 0 = no loop tier). A program with at most `pair` multiply-adds gets its pair
/// lists (T0/T1/T2); one above `pair` and at most `looped` is a loop program (no pair lists,
/// memory O(entries), executed by `loopk` in every tier); above both it is never built.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Budget {
    pub pair: u64,
    pub looped: u64,
}

impl Budget {
    pub fn new(max_fma: u64, loop_fma: u64) -> Budget {
        Budget {
            pair: max_fma.min(G14_LU_FMA_CAP),
            looped: loop_fma,
        }
    }
    /// Pair programs only (the complex LU, tests of the pair budget).
    pub fn pair_only(max_fma: u64) -> Budget {
        Self::new(max_fma, 0)
    }
    /// The decline threshold: a program above it is never built.
    pub fn total(self) -> u64 {
        self.pair.max(self.looped)
    }
    /// The loop tier's budget is the binding one (a decline names `fs_luloopfma`).
    pub fn loop_binds(self) -> bool {
        self.looped > self.pair
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Program {
    pub n: usize,
    pub p: usize,
    pub nnz: usize,
    pub piv_row: Vec<u32>,
    pub piv_col: Vec<u32>,
    pub nent: usize,
    pub nb_start: usize,
    /// Step coordinates of entry e.
    pub ent_row: Vec<u32>,
    pub ent_col: Vec<u32>,
    /// Static slot of the original entry (index into `values`), or NONE for fill.
    pub ent_src: Vec<u32>,
    /// Entries of column j (rows ascending: upper, diagonal, lower).
    pub col_beg: Vec<u32>,
    pub col_ent: Vec<u32>,
    /// Entry of the diagonal of step j (holds rpiv after factorization).
    pub diag: Vec<u32>,
    /// Pairs of entry e: `pl[q]` = entry of L(i,k), `pu[q]` = entry of U(k,j), k ascending.
    pub pair_beg: Vec<u32>,
    pub pl: Vec<u32>,
    pub pu: Vec<u32>,
    /// Number of pairs of entry e with k < p (the `acc_L` prefix).
    pub nlpair: Vec<u32>,
    /// Forward solve: row s has L(s,k) entries `lrow_e` with `lrow_k`, k ascending.
    pub lrow_beg: Vec<u32>,
    pub lrow_e: Vec<u32>,
    pub lrow_k: Vec<u32>,
    /// Number of L(s,k) with k < p per row.
    pub lrow_nl: Vec<u32>,
    /// Backward solve: row s has U(s,t) entries `urow_e` with `urow_t`, t ascending.
    pub urow_beg: Vec<u32>,
    pub urow_e: Vec<u32>,
    pub urow_t: Vec<u32>,
    pub hash: u64,
    /// Loop program: more multiply-adds than the pair budget; `pair_beg`, `pl`, `pu`,
    /// `nlpair` are empty and every tier factors with `loopk` (the same spec arithmetic).
    pub looped: bool,
    /// Factor multiply-adds (the layout's exact count).
    pub fma: u64,
}

/// Symbolic factorization result of a pivot sequence: the filled entries in program order.
struct Layout {
    /// Per column: (row, pidx or NONE), rows ascending.
    cols: Vec<Vec<(u32, u32)>>,
    /// Per column position: entry index.
    col_idx: Vec<Vec<u32>>,
    ent_row: Vec<u32>,
    ent_col: Vec<u32>,
    ent_pidx: Vec<u32>,
    nb_start: usize,
    nent: usize,
    cnt_fma: u64,
}

/// The static program's slots: pattern entry pidx gets its entry index.
fn static_slot_of_pidx(nnz: usize, ent_pidx: &[u32]) -> Vec<u32> {
    let mut slot_of_pidx = vec![NONE; nnz];
    for (ei, &pidx) in ent_pidx.iter().enumerate() {
        if pidx != NONE {
            slot_of_pidx[pidx as usize] = ei as u32;
        }
    }
    slot_of_pidx
}

impl Program {
    /// Build the program of a pivot sequence. `static_slots`: slot of each pattern entry (pidx) for
    /// a non-static program; `None` builds the static program whose layout defines the slots.
    /// Returns the program and, for the static build, the slot of each pidx.
    ///
    /// G14: the symbolic pass counts the factor multiply-adds exactly (u64) before
    /// anything per pair is allocated; above `budget.total()` multiply-adds or
    /// `G14_LU_ENTRIES_CAP` entries the build stops with [`LuError::TooLarge`]; above
    /// `budget.pair` it builds a loop program (no pair lists).
    #[allow(clippy::too_many_arguments)]
    pub fn build(
        csr: &Csr,
        nlrow: &[bool],
        nlcol: &[bool],
        piv_row: &[u32],
        piv_col: &[u32],
        p: usize,
        static_slots: Option<&[u32]>,
        budget: Budget,
    ) -> Result<(Program, Vec<u32>), LuError> {
        let Layout {
            cols,
            col_idx,
            ent_row,
            ent_col,
            ent_pidx,
            nb_start,
            nent,
            cnt_fma,
        } = Self::layout(csr, piv_row, piv_col, p, budget)?;
        let n = csr.n;
        let looped = cnt_fma > budget.pair;
        let mut col_beg = Vec::with_capacity(n + 1);
        let mut col_ent = Vec::with_capacity(nent);
        let mut diag = vec![NONE; n];
        col_beg.push(0u32);
        for j in 0..n {
            for (q, &(i, _)) in cols[j].iter().enumerate() {
                let ei = col_idx[j][q];
                col_ent.push(ei);
                if i as usize == j {
                    diag[j] = ei;
                }
            }
            col_beg.push(ix(col_ent.len()));
        }
        // --- row lists (L by rows, U by rows), k ascending since j ascending ---
        let mut lrows: Vec<Vec<(u32, u32)>> = vec![Vec::new(); n]; // (k, e)
        let mut urows: Vec<Vec<(u32, u32)>> = vec![Vec::new(); n]; // (t, e)
        for j in 0..n {
            for (q, &(i, _)) in cols[j].iter().enumerate() {
                let ei = col_idx[j][q];
                if (i as usize) > j {
                    lrows[i as usize].push((j as u32, ei));
                } else if (i as usize) < j {
                    urows[i as usize].push((j as u32, ei));
                }
            }
        }
        let (pair_beg, pl, pu, nlpair) = if looped {
            Default::default()
        } else {
            pairs_by_rows(n, p, nent, cnt_fma, &diag, &lrows, &urows)
        };
        #[cfg(test)]
        assert!(
            looped
                || pairs_by_merge(p, &ent_row, &ent_col, &lrows, &cols, &col_idx)
                    == (pair_beg.clone(), pl.clone(), pu.clone(), nlpair.clone()),
            "fs-lu: pair builders disagree"
        );
        let flat = |rows: &Vec<Vec<(u32, u32)>>| {
            let mut beg = Vec::with_capacity(n + 1);
            let mut es = Vec::new();
            let mut ks = Vec::new();
            beg.push(0u32);
            for r in rows {
                for &(k, ei) in r {
                    ks.push(k);
                    es.push(ei);
                }
                beg.push(ix(es.len()));
            }
            (beg, es, ks)
        };
        let (lrow_beg, lrow_e, lrow_k) = flat(&lrows);
        let (urow_beg, urow_e, urow_t) = flat(&urows);
        let lrow_nl: Vec<u32> = lrows
            .iter()
            .map(|r| r.iter().filter(|&&(k, _)| (k as usize) < p).count() as u32)
            .collect();
        // --- sources ---
        let mut slot_of_pidx = Vec::new();
        let ent_src: Vec<u32> = match static_slots {
            None => {
                slot_of_pidx = static_slot_of_pidx(csr.nnz(), &ent_pidx);
                ent_pidx
                    .iter()
                    .enumerate()
                    .map(|(ei, &x)| if x == NONE { NONE } else { ei as u32 })
                    .collect()
            }
            Some(sl) => ent_pidx
                .iter()
                .map(|&x| if x == NONE { NONE } else { sl[x as usize] })
                .collect(),
        };
        // --- hash: pattern + partition + pivot sequence + p ---
        let mut h = Fnv::new();
        h.u32(n as u32);
        h.u32(csr.nnz() as u32);
        for &x in &csr.rbeg {
            h.u32(x);
        }
        for &x in &csr.rcol {
            h.u32(x);
        }
        for i in 0..n {
            h.u32(nlrow[i] as u32 | (nlcol[i] as u32) << 1);
        }
        for i in 0..n {
            h.u32(piv_row[i]);
            h.u32(piv_col[i]);
        }
        h.u32(p as u32);
        let prog = Program {
            n,
            p,
            nnz: csr.nnz(),
            piv_row: piv_row.to_vec(),
            piv_col: piv_col.to_vec(),
            nent,
            nb_start,
            ent_row,
            ent_col,
            ent_src,
            col_beg,
            col_ent,
            diag,
            pair_beg,
            pl,
            pu,
            nlpair,
            lrow_beg,
            lrow_e,
            lrow_k,
            lrow_nl,
            urow_beg,
            urow_e,
            urow_t,
            hash: h.0,
            looped,
            fma: cnt_fma,
        };
        Ok((prog, slot_of_pidx))
    }

    /// Slot of each pattern entry (pidx) as the static build ([`Program::build`] with
    /// `static_slots = None`) would assign it, and the number of slots (the program's entry
    /// count), without building the program: the symbolic pass and the entry layout only, with
    /// the same G14 check (the static program is built lazily). Also returns the
    /// program's factor multiply-add count (its pair count, the G14 count).
    pub fn slots(
        csr: &Csr,
        piv_row: &[u32],
        piv_col: &[u32],
        p: usize,
        budget: Budget,
    ) -> Result<(usize, Vec<u32>, u64), LuError> {
        let l = Self::layout(csr, piv_row, piv_col, p, budget)?;
        Ok((
            l.nent,
            static_slot_of_pidx(csr.nnz(), &l.ent_pidx),
            l.cnt_fma,
        ))
    }

    /// Symbolic factorization (with the G14 count) and the entry layout of a pivot sequence.
    fn layout(
        csr: &Csr,
        piv_row: &[u32],
        piv_col: &[u32],
        p: usize,
        b: Budget,
    ) -> Result<Layout, LuError> {
        let n = csr.n;
        let mut inv_col = vec![NONE; n];
        for (s, &c) in piv_col.iter().enumerate() {
            inv_col[c as usize] = s as u32;
        }
        // --- symbolic factorization, row by row (up-looking) ---
        // rows[i]: (t, pidx or NONE) ascending over the filled row i
        let mut rows: Vec<Vec<(u32, u32)>> = Vec::with_capacity(n);
        let mut mark = vec![NONE; n];
        let mut tag = vec![NONE; n];
        let mut heap: BinaryHeap<Reverse<u32>> = BinaryHeap::new();
        let mut list: Vec<u32> = Vec::new();
        // U part of finished rows (t > k), for the merges
        let mut ubeg: Vec<usize> = Vec::with_capacity(n + 1);
        let mut ucols: Vec<u32> = Vec::new();
        // G14 counts: entries of L+U and factor multiply-adds. Entry (i, t) has one pair per
        // k < min(i, t) with L(i, k) and U(k, t); every U(k, t) of a row k in L(i, .) is in
        // row i (fill), so row i contributes sum over its L entries k of |U row k|.
        let budget = b.total();
        let mut cnt_ent: u64 = 0;
        let mut cnt_fma: u64 = 0;
        for i in 0..n {
            let r = piv_row[i] as usize;
            list.clear();
            let (cs, base) = csr.row(r);
            for (k, &c) in cs.iter().enumerate() {
                let t = inv_col[c as usize];
                mark[t as usize] = i as u32;
                tag[t as usize] = base + k as u32;
                list.push(t);
                if (t as usize) < i {
                    heap.push(Reverse(t));
                }
            }
            while let Some(Reverse(k)) = heap.pop() {
                let k = k as usize;
                for q in ubeg[k]..if k + 1 < ubeg.len() {
                    ubeg[k + 1]
                } else {
                    ucols.len()
                } {
                    let t = ucols[q];
                    if mark[t as usize] != i as u32 {
                        mark[t as usize] = i as u32;
                        tag[t as usize] = NONE;
                        list.push(t);
                        if (t as usize) < i {
                            heap.push(Reverse(t));
                        }
                    }
                }
            }
            if mark[i] != i as u32 {
                // pivot not structural: cannot happen for sequences from the matching or the
                // engine; keep the program well-formed (fill diagonal, pivot check fails)
                debug_assert!(false, "pivot ({i},{i}) not structural");
                mark[i] = i as u32;
                tag[i] = NONE;
                list.push(i as u32);
            }
            list.sort_unstable();
            cnt_ent += list.len() as u64;
            for &k in list.iter().take_while(|&&k| (k as usize) < i) {
                let k = k as usize;
                let end = if k + 1 < ubeg.len() {
                    ubeg[k + 1]
                } else {
                    ucols.len()
                };
                cnt_fma += (end - ubeg[k]) as u64;
            }
            // early stop: the multiply-adds counted so far, or the fill alone (each fill entry
            // has >= 1 pair), exceed the budget, or the entries cap; the symbolic memory stays
            // O(nnz + budget) and the time O(budget) (without the multiply-add test a
            // deck with fill < budget ran the whole O(fma) merge, ~590 s for 30G on)
            let fill = cnt_ent.saturating_sub(csr.nnz() as u64);
            if cnt_fma > budget || fill > budget || cnt_ent > G14_LU_ENTRIES_CAP {
                return Err(LuError::TooLarge(LuSize {
                    n: n as u64,
                    fma: cnt_fma.max(fill),
                    entries: cnt_ent,
                    budget,
                    exact: i + 1 == n,
                    looped: b.loop_binds(),
                }));
            }
            ubeg.push(ucols.len());
            ucols.extend(list.iter().copied().filter(|&t| t as usize > i));
            rows.push(list.iter().map(|&t| (t, tag[t as usize])).collect());
        }
        if cnt_fma > budget {
            return Err(LuError::TooLarge(LuSize {
                n: n as u64,
                fma: cnt_fma,
                entries: cnt_ent,
                budget,
                exact: true,
                looped: b.loop_binds(),
            }));
        }
        // --- columns and layout ---
        let mut cols: Vec<Vec<(u32, u32)>> = vec![Vec::new(); n]; // (i, pidx)
        for (i, row) in rows.iter().enumerate() {
            for &(t, pidx) in row {
                cols[t as usize].push((i as u32, pidx));
            }
        }
        let nent: usize = cols.iter().map(|c| c.len()).sum();
        debug_assert_eq!(nent as u64, cnt_ent);
        let mut ent_row = vec![0u32; nent];
        let mut ent_col = vec![0u32; nent];
        let mut ent_pidx = vec![NONE; nent];
        let mut col_idx: Vec<Vec<u32>> = vec![Vec::new(); n]; // entry index per column position
        let mut e = 0usize;
        let mut place = |j: usize, q: usize, e: &mut usize, col_idx: &mut Vec<Vec<u32>>| {
            let (i, pidx) = cols[j][q];
            ent_row[*e] = i;
            ent_col[*e] = j as u32;
            ent_pidx[*e] = pidx;
            col_idx[j][q] = *e as u32;
            *e += 1;
        };
        for (j, ci) in col_idx.iter_mut().enumerate() {
            ci.resize(cols[j].len(), NONE);
        }
        for j in 0..p {
            for q in 0..cols[j].len() {
                place(j, q, &mut e, &mut col_idx);
            }
        }
        for j in p..n {
            for q in 0..cols[j].len() {
                if (cols[j][q].0 as usize) < p {
                    place(j, q, &mut e, &mut col_idx);
                }
            }
        }
        let nb_start = e;
        for j in p..n {
            for q in 0..cols[j].len() {
                if (cols[j][q].0 as usize) >= p {
                    place(j, q, &mut e, &mut col_idx);
                }
            }
        }
        debug_assert_eq!(e, nent);
        Ok(Layout {
            cols,
            col_idx,
            ent_row,
            ent_col,
            ent_pidx,
            nb_start,
            nent,
            cnt_fma,
        })
    }

    #[inline]
    pub fn pairs(&self, e: usize) -> std::ops::Range<usize> {
        self.pair_beg[e] as usize..self.pair_beg[e + 1] as usize
    }

    /// Entry is in the N block.
    #[inline]
    pub fn in_nblock(&self, e: usize) -> bool {
        e >= self.nb_start
    }

    /// Smallest admissible `values.len()`.
    pub fn nslots_min(&self) -> usize {
        self.ent_src
            .iter()
            .filter(|&&s| s != NONE)
            .map(|&s| s as usize + 1)
            .max()
            .unwrap_or(0)
    }

    pub fn export(&self) -> ProgramExport {
        ProgramExport {
            n: self.n,
            p: self.p,
            nent: self.nent,
            nb_start: self.nb_start,
            nslots_min: self.nslots_min(),
            piv_row: self.piv_row.clone(),
            piv_col: self.piv_col.clone(),
            ent_row: self.ent_row.clone(),
            ent_col: self.ent_col.clone(),
            ent_src: self.ent_src.clone(),
            col_beg: self.col_beg.clone(),
            col_ent: self.col_ent.clone(),
            diag: self.diag.clone(),
            pair_beg: self.pair_beg.clone(),
            pl: self.pl.clone(),
            pu: self.pu.clone(),
            nlpair: self.nlpair.clone(),
            lrow_beg: self.lrow_beg.clone(),
            lrow_e: self.lrow_e.clone(),
            lrow_k: self.lrow_k.clone(),
            lrow_nl: self.lrow_nl.clone(),
            urow_beg: self.urow_beg.clone(),
            urow_e: self.urow_e.clone(),
            urow_t: self.urow_t.clone(),
            hash: self.hash,
        }
    }

    /// Structural equality with an export (no allocation).
    pub fn same_as(&self, x: &ProgramExport) -> bool {
        self.n == x.n
            && self.p == x.p
            && self.nent == x.nent
            && self.nb_start == x.nb_start
            && self.hash == x.hash
            && self.nslots_min() == x.nslots_min
            && self.piv_row == x.piv_row
            && self.piv_col == x.piv_col
            && self.ent_row == x.ent_row
            && self.ent_col == x.ent_col
            && self.ent_src == x.ent_src
            && self.col_beg == x.col_beg
            && self.col_ent == x.col_ent
            && self.diag == x.diag
            && self.pair_beg == x.pair_beg
            && self.pl == x.pl
            && self.pu == x.pu
            && self.nlpair == x.nlpair
            && self.lrow_beg == x.lrow_beg
            && self.lrow_e == x.lrow_e
            && self.lrow_k == x.lrow_k
            && self.lrow_nl == x.lrow_nl
            && self.urow_beg == x.urow_beg
            && self.urow_e == x.urow_e
            && self.urow_t == x.urow_t
    }

    pub fn info(&self) -> ProgramInfo {
        ProgramInfo {
            n: self.n as u32,
            p: self.p as u32,
            nnz: self.nnz as u32,
            entries: self.nent as u32,
            pairs: if self.looped {
                self.fma
            } else {
                self.pl.len() as u64
            },
            pairs_l: self.nlpair.iter().map(|&c| c as u64).sum(),
            n_block: (self.nent - self.nb_start) as u32,
            fwd: self.lrow_e.len() as u32,
            bwd: self.urow_e.len() as u32,
        }
    }
}

/// Pair lists `(pair_beg, pl, pu, nlpair)` of [`Program`]: for entry e = (i, j) the pairs
/// (L(i,k), U(k,j)), k < min(i, j) ascending. Row by row: row i's entries are scattered by
/// column, and each L(i,k), k ascending, meets every U(k,j) of row k, which adds a pair to
/// entry (i, j) (present: the symbolic factorization is closed under fill). A counting pass,
/// then a filling pass; cost O(pairs + entries). (The reference [`pairs_by_merge`] intersects
/// L row i with the upper part of column j per entry, O(|L row| + |column|) per entry, which a
/// supply node's dense row turns quadratic.)
#[allow(clippy::type_complexity)]
fn pairs_by_rows(
    n: usize,
    p: usize,
    nent: usize,
    cnt_fma: u64,
    diag: &[u32],
    lrows: &[Vec<(u32, u32)>],
    urows: &[Vec<(u32, u32)>],
) -> (Vec<u32>, Vec<u32>, Vec<u32>, Vec<u32>) {
    let mut cnt = vec![0u32; nent];
    let mut nlpair = vec![0u32; nent];
    let mut epos = vec![NONE; n];
    let mut mark = vec![NONE; n];
    let scatter = |i: usize, epos: &mut [u32], mark: &mut [u32]| {
        for &(j, e) in lrows[i].iter().chain(&urows[i]) {
            epos[j as usize] = e;
            mark[j as usize] = i as u32;
        }
        epos[i] = diag[i];
        mark[i] = i as u32;
    };
    let mut total: u64 = 0;
    for i in 0..n {
        scatter(i, &mut epos, &mut mark);
        for &(k, _) in &lrows[i] {
            let k = k as usize;
            total += urows[k].len() as u64;
            for &(j, _) in &urows[k] {
                assert!(
                    mark[j as usize] == i as u32,
                    "fs-lu: pair target ({i}, {j}) not in the symbolic factor"
                );
                let e = epos[j as usize] as usize;
                cnt[e] += 1;
                if k < p {
                    nlpair[e] += 1;
                }
            }
        }
    }
    // the G14 count is the program's pair count (a mismatch would void the guard)
    assert_eq!(total, cnt_fma, "fs-lu: G14 multiply-add count");
    let mut pair_beg = Vec::with_capacity(nent + 1);
    pair_beg.push(0u32);
    let mut acc = 0usize;
    for &c in &cnt {
        acc += c as usize;
        pair_beg.push(ix(acc));
    }
    let mut cur: Vec<u32> = pair_beg[..nent].to_vec();
    let mut pl = vec![0u32; acc];
    let mut pu = vec![0u32; acc];
    for i in 0..n {
        scatter(i, &mut epos, &mut mark);
        for &(k, lik) in &lrows[i] {
            for &(j, ukj) in &urows[k as usize] {
                let e = epos[j as usize] as usize;
                let q = cur[e] as usize;
                pl[q] = lik;
                pu[q] = ukj;
                cur[e] += 1;
            }
        }
    }
    (pair_beg, pl, pu, nlpair)
}

/// Reference pair builder (the tests cross-check [`pairs_by_rows`] against it at every
/// build): per entry, a merge of L row i with the upper part of column j.
#[cfg(test)]
#[allow(clippy::type_complexity)]
fn pairs_by_merge(
    p: usize,
    ent_row: &[u32],
    ent_col: &[u32],
    lrows: &[Vec<(u32, u32)>],
    cols: &[Vec<(u32, u32)>],
    col_idx: &[Vec<u32>],
) -> (Vec<u32>, Vec<u32>, Vec<u32>, Vec<u32>) {
    let nent = ent_row.len();
    let mut pair_beg = Vec::with_capacity(nent + 1);
    let mut pl = Vec::new();
    let mut pu = Vec::new();
    let mut nlpair = vec![0u32; nent];
    pair_beg.push(0u32);
    for ei in 0..nent {
        let (i, j) = (ent_row[ei] as usize, ent_col[ei] as usize);
        let lr = &lrows[i];
        let cj = &cols[j];
        let (mut x, mut y) = (0, 0);
        let mut nl = 0u32;
        while x < lr.len() && y < cj.len() {
            let k = lr[x].0;
            let (kk, _) = cj[y];
            if kk as usize >= j || k as usize >= j {
                break; // column j's upper part ends at the diagonal
            }
            if k < kk {
                x += 1;
            } else if kk < k {
                y += 1;
            } else {
                pl.push(lr[x].1);
                pu.push(col_idx[j][y]);
                if (k as usize) < p {
                    nl += 1;
                }
                x += 1;
                y += 1;
            }
        }
        nlpair[ei] = nl;
        pair_beg.push(ix(pl.len()));
    }
    (pair_beg, pl, pu, nlpair)
}

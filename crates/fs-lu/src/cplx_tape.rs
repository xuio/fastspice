//! T1 executor of the complex LU ([`crate::ComplexLu`]): the factor program
//! and the solve lists flattened into sequential record streams. Bitwise equal to the literal
//! T0 executor in `cplx.rs` (compared by every check-mode AC/noise run).
//!
//! Only the bookkeeping changes, never the arithmetic:
//! - **Program order.** The factor stream visits the entries in exactly the literal order
//!   (columns ascending, `col_ent` order inside a column: upper, diagonal, lower; one column
//!   record `[nU, nL, d_piv, np_piv]` replaces the per-entry kind dispatch), and every
//!   entry's pairs in `pairs(e)` order, so every `fma`, `sub`, `mul` and `recip` sees the same
//!   operands in the same order. The literal executor's running `rp` (the reciprocal pivot of
//!   the current column) is read back from `lu[diag[j]]`, which holds exactly that value when
//!   the lower entries of column j run (they follow the diagonal; checked at build).
//! - **Copy then ops** (as the real tape): `lu` starts as a copy of the inputs (one memcpy for
//!   the static layout, a gather otherwise), fill cells set to `+0.0 + 0.0j`, so every entry
//!   reads its `a` from `lu[d]`, and fill is `0 - acc` as in the literal executor.
//! - **No-op upper entries.** An upper entry without pairs computes `a - (+0)`, which is `a`
//!   bit for bit for every non-signalling value (`-0 - +0 = -0`; a quiet NaN stays the same
//!   NaN); it keeps the copied `a` and has no record (as the real tape). The inputs are never
//!   signalling NaNs: they come from arithmetic, and the AC/noise drivers reject non-finite
//!   matrices (G1) before factoring.
//! - **Pivot failure** returns at the first failing step in program order, as the literal
//!   executor does, with the same step and column; the reuse screen ([`Screen`])
//!   at the pivot, after the absolute test (it reads matrix values only, no factor entry).
//! - **Solves** keep the literal row/column orders and accumulation orders.
//!
//! - **Lanes** ([`CTape::factor_lanes`], [`CTape::solve_lanes`],
//!   [`CTape::solve_transposed_lanes`]): `L` independent systems of
//!   the same program (consecutive frequencies of a sweep) run in lockstep, each lane through
//!   exactly the single-system operation sequence; only the record decoding is shared. This
//!   overlaps the long serial dependency chains of the lanes (pivot reciprocals, substitution
//!   rows), which bound a single system. A lane whose pivot fails keeps running on garbage
//!   and is reported in the returned mask; the caller discards it and every later lane.
//!   The lane values are stored as [`CLanes`]: real parts of all lanes, then
//!   imaginary parts, so two lanes share one NEON register on aarch64; each lane still runs
//!   the same fused operations as [`C64`] (`vfmaq_f64` is the single-rounding fma). WebAssembly
//!   modules with `relaxed-simd` do the same on [`fs_libm::lanes::W2`] pairs.
//!
//! Memory safety: every index stored in a stream is validated against the array length it is
//! used with when the tape is built ([`CTape::build`]), and the executors assert those lengths
//! before running the unchecked loops.

use crate::LuError;
use crate::cplx::Screen;
use crate::pattern::NONE;
use crate::program::Program;
use crate::scalar::{C64, Scalar};
use crate::{pivot_ok, screen_fold};
#[cfg(all(target_family = "wasm", target_feature = "relaxed-simd"))]
use fs_libm::lanes::{Lanes, W2};

/// Header words of a column record: `[nU, nL, d_piv, np_piv]`.
const CH: usize = 4;

/// How `lu` gets its initial values.
#[derive(Debug)]
enum CopyPlan {
    /// `lu[e] = values[e]` for all e (static layout), then the fill cells are zeroed.
    Identity { fill: Vec<u32> },
    /// `lu[e] = values[src[e]]`, zero for `NONE`.
    Gather { src: Vec<u32> },
}

/// The compiled complex LU of one [`Program`].
#[derive(Debug)]
pub(crate) struct CTape {
    n: usize,
    nent: usize,
    n_slots: usize,
    copy: CopyPlan,
    /// Factor: per column `[nU, nL, d_piv, np_piv]`, then nU upper records `[np, d, pairs]`,
    /// the pivot's `np_piv` pairs, nL lower records `[np, d, pairs]`; a pair is `[pl, pu]`.
    fac: Vec<u32>,
    /// Forward solve: per step ascending `[cnt, piv_row]`, then `cnt` pairs `[e, k]`.
    fwd: Vec<u32>,
    /// Backward solve: per step descending `[cnt, diag]`, then `cnt` pairs `[e, t]`.
    bwd: Vec<u32>,
    /// Transposed forward: per step ascending `[cnt, piv_col, diag]`, then pairs `[e, i]`.
    tfwd: Vec<u32>,
    /// Transposed backward: per step descending `[cnt]`, then pairs `[e, i]`.
    tbwd: Vec<u32>,
    piv_row: Vec<u32>,
    piv_col: Vec<u32>,
    /// Fused lane load: the input slot of every entry (`NONE`: zero), and per
    /// column j the upper entries without pairs (`pre_e[pre_beg[j]..pre_beg[j + 1]]`, which
    /// `fac` does not list: their value is the input value). `fused`: `fac` plus `pre` write
    /// every entry exactly once, each before any pair reads it (checked at build), so
    /// [`CTape::factor_lanes_gc`] forms every input value where the factor first needs it
    /// instead of in a separate load pass.
    src: Vec<u32>,
    pre_beg: Vec<u32>,
    pre_e: Vec<u32>,
    fused: bool,
}

impl CTape {
    /// Compile `prog` (values of `n_slots` cells). Panics if the program breaks an invariant
    /// the executors rely on (a bug, never input-dependent).
    pub(crate) fn build(prog: &Program, n_slots: usize) -> CTape {
        let (n, nent) = (prog.n, prog.nent);
        let ident = nent <= n_slots
            && prog
                .ent_src
                .iter()
                .enumerate()
                .all(|(e, &s)| s == NONE || s as usize == e);
        let copy = if ident {
            let fill = (0..nent as u32)
                .filter(|&e| prog.ent_src[e as usize] == NONE)
                .collect();
            CopyPlan::Identity { fill }
        } else {
            CopyPlan::Gather {
                src: prog.ent_src.clone(),
            }
        };
        let mut fac = Vec::with_capacity(CH * n + 2 * nent + 2 * prog.pl.len());
        let push_pairs = |fac: &mut Vec<u32>, e: usize| {
            for p in prog.pairs(e) {
                fac.push(prog.pl[p]);
                fac.push(prog.pu[p]);
            }
        };
        let (mut pre_beg, mut pre_e) = (Vec::with_capacity(n + 1), Vec::new());
        pre_beg.push(0u32);
        for j in 0..n {
            let dj = prog.diag[j] as usize;
            let h = fac.len();
            let npiv = prog.pairs(dj).len() as u32;
            fac.extend_from_slice(&[0, 0, dj as u32, npiv]);
            let mut seen_diag = false;
            for q in prog.col_beg[j] as usize..prog.col_beg[j + 1] as usize {
                let e = prog.col_ent[q] as usize;
                let i = prog.ent_row[e] as usize;
                let np = prog.pairs(e).len() as u32;
                if i < j {
                    assert!(!seen_diag, "cplx tape: upper entry after the diagonal");
                    if np > 0 {
                        fac.extend_from_slice(&[np, e as u32]);
                        push_pairs(&mut fac, e);
                        fac[h] += 1;
                    } else {
                        pre_e.push(e as u32);
                    }
                } else if i == j {
                    assert!(e == dj, "cplx tape: diagonal entry");
                    seen_diag = true;
                    push_pairs(&mut fac, e);
                } else {
                    assert!(seen_diag, "cplx tape: lower entry before the diagonal");
                    fac.extend_from_slice(&[np, e as u32]);
                    push_pairs(&mut fac, e);
                    fac[h + 1] += 1;
                }
            }
            assert!(seen_diag, "cplx tape: column without diagonal");
            pre_beg.push(pre_e.len() as u32);
        }
        let mut fwd = Vec::new();
        for s in 0..n {
            let r = prog.lrow_beg[s] as usize..prog.lrow_beg[s + 1] as usize;
            fwd.extend_from_slice(&[r.len() as u32, prog.piv_row[s]]);
            for q in r {
                fwd.push(prog.lrow_e[q]);
                fwd.push(prog.lrow_k[q]);
            }
        }
        let mut bwd = Vec::new();
        for s in (0..n).rev() {
            let r = prog.urow_beg[s] as usize..prog.urow_beg[s + 1] as usize;
            bwd.extend_from_slice(&[r.len() as u32, prog.diag[s]]);
            for q in r {
                bwd.push(prog.urow_e[q]);
                bwd.push(prog.urow_t[q]);
            }
        }
        let col = |j: usize| prog.col_beg[j] as usize..prog.col_beg[j + 1] as usize;
        let mut tfwd = Vec::new();
        for j in 0..n {
            let h = tfwd.len();
            tfwd.extend_from_slice(&[0, prog.piv_col[j], prog.diag[j]]);
            for q in col(j) {
                let e = prog.col_ent[q];
                let i = prog.ent_row[e as usize];
                if (i as usize) < j {
                    tfwd.push(e);
                    tfwd.push(i);
                    tfwd[h] += 1;
                }
            }
        }
        let mut tbwd = Vec::new();
        for j in (0..n).rev() {
            let h = tbwd.len();
            tbwd.push(0);
            for q in col(j) {
                let e = prog.col_ent[q];
                let i = prog.ent_row[e as usize];
                if (i as usize) > j {
                    tbwd.push(e);
                    tbwd.push(i);
                    tbwd[h] += 1;
                }
            }
        }
        let t = CTape {
            n,
            nent,
            n_slots,
            copy,
            fac,
            fwd,
            bwd,
            tfwd,
            tbwd,
            piv_row: prog.piv_row.clone(),
            piv_col: prog.piv_col.clone(),
            src: prog.ent_src.clone(),
            pre_beg,
            pre_e,
            fused: false,
        };
        t.validate();
        let fused = t.fused_order_ok();
        CTape { fused, ..t }
    }

    /// The fused-load precondition: walking `fac` with each column's `pre`
    /// entries first, every entry is written exactly once and no pair reads an entry before
    /// it is written. Any program that breaks it keeps the separate load pass (never wrong,
    /// only slower).
    fn fused_order_ok(&self) -> bool {
        let f = &self.fac;
        let mut done = vec![false; self.nent];
        let put = |e: usize, done: &mut [bool]| !std::mem::replace(&mut done[e], true);
        let read =
            |q: usize, np: usize, done: &[bool]| f[q..q + 2 * np].iter().all(|&e| done[e as usize]);
        let mut q = 0;
        for j in 0..self.n {
            for &e in &self.pre_e[self.pre_beg[j] as usize..self.pre_beg[j + 1] as usize] {
                if !put(e as usize, &mut done) {
                    return false;
                }
            }
            let (nu, nl, dp, npiv) = (
                f[q] as usize,
                f[q + 1] as usize,
                f[q + 2] as usize,
                f[q + 3] as usize,
            );
            q += CH;
            for k in 0..nu + 1 + nl {
                let (np, d, at) = if k == nu {
                    (npiv, dp, q)
                } else {
                    (f[q] as usize, f[q + 1] as usize, q + 2)
                };
                if !read(at, np, &done) || !put(d, &mut done) {
                    return false;
                }
                q = at + 2 * np;
            }
        }
        done.iter().all(|&d| d)
    }

    /// G14: an upper bound of the memory in bytes of the tape of `prog` plus
    /// the buffers of `lanes` lane systems, computed without building anything; the built
    /// tape's [`CTape::bytes`] never exceeds it (tested).
    pub(crate) fn estimate_bytes(prog: &Program, lanes: usize) -> u64 {
        let (n, nent, pairs) = (prog.n as u64, prog.nent as u64, prog.pl.len() as u64);
        let (nl, nu) = (prog.lrow_e.len() as u64, prog.urow_e.len() as u64);
        // fac <= 4n + 2 nent + 2 pairs, fwd 2n + 2 nl, bwd 2n + 2 nu, tfwd 3n + 2 nu,
        // tbwd n + 2 nl, copy plan <= nent, pivot rows and columns 2n, fused load: src nent,
        // pre_beg n + 1, pre_e <= nent (u32 words)
        let words = 15 * n + 1 + 5 * nent + 2 * pairs + 4 * (nl + nu);
        4 * words + 16 * lanes as u64 * (nent + 2 * n)
    }

    /// Whether [`CTape::factor_lanes_gc`] runs with the fused load.
    #[cfg(test)]
    pub(crate) fn fused(&self) -> bool {
        self.fused
    }

    /// The memory in bytes of this tape plus the buffers of `lanes` lane systems.
    #[cfg(test)]
    pub(crate) fn bytes(&self, lanes: usize) -> u64 {
        let copy = match &self.copy {
            CopyPlan::Identity { fill } => fill.len(),
            CopyPlan::Gather { src } => src.len(),
        };
        let words = self.fac.len()
            + self.fwd.len()
            + self.bwd.len()
            + self.tfwd.len()
            + self.tbwd.len()
            + copy
            + self.piv_row.len()
            + self.piv_col.len()
            + self.src.len()
            + self.pre_beg.len()
            + self.pre_e.len();
        4 * words as u64 + 16 * (lanes * (self.nent + 2 * self.n)) as u64
    }

    /// Bounds of every stored index (the executors rely on this).
    fn validate(&self) {
        let (n, nent) = (self.n, self.nent);
        match &self.copy {
            CopyPlan::Identity { fill } => {
                assert!(nent <= self.n_slots, "cplx tape: identity copy");
                assert!(fill.iter().all(|&e| (e as usize) < nent), "cplx tape: fill");
            }
            CopyPlan::Gather { src } => {
                assert!(src.len() == nent, "cplx tape: gather length");
                assert!(
                    src.iter()
                        .all(|&s| s == NONE || (s as usize) < self.n_slots),
                    "cplx tape: gather source"
                );
            }
        }
        let f = &self.fac;
        let mut q = 0;
        let pairs = |q: usize, np: usize| {
            assert!(q + 2 * np <= f.len(), "cplx tape: truncated pairs");
            assert!(
                f[q..q + 2 * np].iter().all(|&e| (e as usize) < nent),
                "cplx tape: pair out of range"
            );
            q + 2 * np
        };
        for _ in 0..n {
            assert!(q + CH <= f.len(), "cplx tape: truncated column");
            let (nu, nl, npiv) = (f[q] as usize, f[q + 1] as usize, f[q + 3] as usize);
            assert!((f[q + 2] as usize) < nent, "cplx tape: pivot out of range");
            q += CH;
            for k in 0..nu + 1 + nl {
                if k == nu {
                    q = pairs(q, npiv);
                } else {
                    assert!(q + 2 <= f.len(), "cplx tape: truncated record");
                    assert!((f[q + 1] as usize) < nent, "cplx tape: d out of range");
                    let np = f[q] as usize;
                    q = pairs(q + 2, np);
                }
            }
        }
        assert!(q == f.len(), "cplx tape: trailing factor records");
        // solve streams: header bounds `hb`, then pairs [lu entry, vector index < n]
        let check = |v: &[u32], hb: &[usize], steps: usize| {
            let mut q = 0;
            for _ in 0..steps {
                assert!(
                    q + 1 + hb.len() <= v.len(),
                    "cplx tape: truncated solve record"
                );
                let cnt = v[q] as usize;
                for (k, &b) in hb.iter().enumerate() {
                    assert!(
                        (v[q + 1 + k] as usize) < b,
                        "cplx tape: solve header out of range"
                    );
                }
                q += 1 + hb.len();
                assert!(q + 2 * cnt <= v.len(), "cplx tape: truncated solve pairs");
                for p in 0..cnt {
                    assert!((v[q + 2 * p] as usize) < nent, "cplx tape: solve entry");
                    assert!((v[q + 2 * p + 1] as usize) < n, "cplx tape: solve index");
                }
                q += 2 * cnt;
            }
            assert!(q == v.len(), "cplx tape: trailing solve records");
        };
        check(&self.fwd, &[n], n);
        check(&self.bwd, &[nent], n);
        check(&self.tfwd, &[n, nent], n);
        check(&self.tbwd, &[], n);
        assert!(self.piv_row.len() == n && self.piv_row.iter().all(|&r| (r as usize) < n));
        assert!(self.piv_col.len() == n && self.piv_col.iter().all(|&c| (c as usize) < n));
        assert!(
            self.src.len() == nent
                && self
                    .src
                    .iter()
                    .all(|&s| s == NONE || (s as usize) < self.n_slots),
            "cplx tape: entry source"
        );
        assert!(
            self.pre_beg.len() == n + 1
                && self.pre_beg[0] == 0
                && self.pre_beg.windows(2).all(|w| w[0] <= w[1])
                && self.pre_beg[n] as usize == self.pre_e.len()
                && self.pre_e.iter().all(|&e| (e as usize) < nent),
            "cplx tape: pre-load lists"
        );
    }

    /// Full factorization; identical bits and errors to `ComplexLu::factor`'s literal executor.
    pub(crate) fn factor(
        &self,
        values: &[C64],
        lu: &mut [C64],
        pivtol: f64,
        scr: Option<&Screen>,
    ) -> Result<(), LuError> {
        assert!(values.len() == self.n_slots && lu.len() == self.nent);
        match &self.copy {
            CopyPlan::Identity { fill } => {
                lu.copy_from_slice(&values[..self.nent]);
                for &e in fill {
                    lu[e as usize] = C64::ZERO;
                }
            }
            CopyPlan::Gather { src } => {
                for (l, &s) in lu.iter_mut().zip(src) {
                    *l = if s == NONE {
                        C64::ZERO
                    } else {
                        values[s as usize]
                    };
                }
            }
        }
        let lp = lu.as_mut_ptr();
        // SAFETY: validate() checked the record layout of `fac` (n column records) and every
        // stored entry index (d, d_piv, pairs) against nent; lu.len() == nent is asserted above.
        unsafe {
            let mut r = self.fac.as_ptr();
            for j in 0..self.n {
                let (nu, nl, dp, npiv) = (
                    *r as usize,
                    *r.add(1) as usize,
                    *r.add(2) as usize,
                    *r.add(3) as usize,
                );
                r = r.add(CH);
                for _ in 0..nu {
                    let (np, d) = (*r as usize, *r.add(1) as usize);
                    r = r.add(2);
                    let mut acc = C64::ZERO;
                    for _ in 0..np {
                        acc = (*lp.add(*r as usize)).fma(*lp.add(*r.add(1) as usize), acc);
                        r = r.add(2);
                    }
                    *lp.add(d) = (*lp.add(d)).sub(acc);
                }
                let mut acc = C64::ZERO;
                for _ in 0..npiv {
                    acc = (*lp.add(*r as usize)).fma(*lp.add(*r.add(1) as usize), acc);
                    r = r.add(2);
                }
                let v = (*lp.add(dp)).sub(acc);
                let pm = v.mag();
                if !pivot_ok(pm, pivtol)
                    || scr.is_some_and(|sc| !sc.ok(j, pm, || sc.scale(j, values)))
                {
                    return Err(LuError::Pivot {
                        step: j as u32,
                        col: self.piv_col[j],
                    });
                }
                let rp = v.recip();
                *lp.add(dp) = rp;
                for _ in 0..nl {
                    let (np, d) = (*r as usize, *r.add(1) as usize);
                    r = r.add(2);
                    let mut acc = C64::ZERO;
                    for _ in 0..np {
                        acc = (*lp.add(*r as usize)).fma(*lp.add(*r.add(1) as usize), acc);
                        r = r.add(2);
                    }
                    *lp.add(d) = (*lp.add(d)).sub(acc).mul(rp);
                }
            }
        }
        Ok(())
    }

    /// Solve in place with factors `lu` (scratch `y`, `x` of length n); literal order.
    pub(crate) fn solve(&self, lu: &[C64], b: &mut [C64], y: &mut [C64], x: &mut [C64]) {
        let n = self.n;
        assert!(lu.len() == self.nent && b.len() == n && y.len() == n && x.len() == n);
        let (lp, bp, yp, xp) = (lu.as_ptr(), b.as_mut_ptr(), y.as_mut_ptr(), x.as_mut_ptr());
        // SAFETY: validate() checked the record layout of fwd/bwd (n records each), every
        // entry index < nent and every vector index < n; the lengths are asserted above.
        unsafe {
            let mut r = self.fwd.as_ptr();
            for s in 0..n {
                let (cnt, pr) = (*r as usize, *r.add(1) as usize);
                r = r.add(2);
                let mut acc = C64::ZERO;
                for _ in 0..cnt {
                    acc = (*lp.add(*r as usize)).fma(*yp.add(*r.add(1) as usize), acc);
                    r = r.add(2);
                }
                *yp.add(s) = (*bp.add(pr)).sub(acc);
            }
            let mut r = self.bwd.as_ptr();
            for s in (0..n).rev() {
                let (cnt, dg) = (*r as usize, *r.add(1) as usize);
                r = r.add(2);
                let mut acc = C64::ZERO;
                for _ in 0..cnt {
                    acc = (*lp.add(*r as usize)).fma(*xp.add(*r.add(1) as usize), acc);
                    r = r.add(2);
                }
                *xp.add(s) = (*yp.add(s)).sub(acc).mul(*lp.add(dg));
            }
        }
        for s in 0..n {
            b[self.piv_col[s] as usize] = x[s];
        }
    }

    /// Transposed solve in place (`.noise`); literal order of `ComplexLu::solve_transposed`.
    pub(crate) fn solve_transposed(&self, lu: &[C64], c: &mut [C64], v: &mut [C64], w: &mut [C64]) {
        let n = self.n;
        assert!(lu.len() == self.nent && c.len() == n && v.len() == n && w.len() == n);
        let (lp, cp, vp, wp) = (lu.as_ptr(), c.as_mut_ptr(), v.as_mut_ptr(), w.as_mut_ptr());
        // SAFETY: as in solve (tfwd/tbwd validated the same way).
        unsafe {
            let mut r = self.tfwd.as_ptr();
            for j in 0..n {
                let (cnt, pc, dg) = (*r as usize, *r.add(1) as usize, *r.add(2) as usize);
                r = r.add(3);
                let mut acc = C64::ZERO;
                for _ in 0..cnt {
                    acc = (*lp.add(*r as usize)).fma(*vp.add(*r.add(1) as usize), acc);
                    r = r.add(2);
                }
                *vp.add(j) = (*cp.add(pc)).sub(acc).mul(*lp.add(dg));
            }
            let mut r = self.tbwd.as_ptr();
            for j in (0..n).rev() {
                let cnt = *r as usize;
                r = r.add(1);
                let mut acc = C64::ZERO;
                for _ in 0..cnt {
                    acc = (*lp.add(*r as usize)).fma(*wp.add(*r.add(1) as usize), acc);
                    r = r.add(2);
                }
                *wp.add(j) = (*vp.add(j)).sub(acc);
            }
        }
        for s in 0..n {
            c[self.piv_row[s] as usize] = w[s];
        }
    }

    /// `L` factorizations in lockstep into `lub` (`lub[e]` holds entry e of every lane).
    /// Returns the mask of lanes whose pivot test failed at some step (their entries are
    /// garbage); every other lane holds exactly the factors [`CTape::factor`] computes.
    pub(crate) fn factor_lanes<const L: usize>(
        &self,
        ys: [&[C64]; L],
        lub: &mut [CLanes<L>],
        pivtol: f64,
        scr: Option<&Screen>,
        thr: &mut Vec<f64>,
    ) -> u32 {
        assert!(L >= 1 && L <= 32 && lub.len() == self.nent);
        for y in &ys {
            assert!(y.len() == self.n_slots);
        }
        match &self.copy {
            CopyPlan::Identity { fill } => {
                for (e, c) in lub.iter_mut().enumerate() {
                    for l in 0..L {
                        c.set(l, ys[l][e]);
                    }
                }
                for &e in fill {
                    lub[e as usize] = CLanes::ZERO;
                }
            }
            CopyPlan::Gather { src } => {
                for (c, &s) in lub.iter_mut().zip(src) {
                    for l in 0..L {
                        c.set(
                            l,
                            if s == NONE {
                                C64::ZERO
                            } else {
                                ys[l][s as usize]
                            },
                        );
                    }
                }
            }
        }
        // reuse screen, per lane as `factor` on one: the step's screened entries still hold
        // their input values at its pivot (column j's lower entries are written after the
        // pivot, row j's upper ones by later columns), the lane values of the slots
        // `factor` folds (the copy above), folded lane-parallel
        let bounds = |lp: *const CLanes<L>, j: usize| -> Option<[f64; L]> {
            let sc = scr?;
            let k = sc.k(j);
            if k == 0.0 {
                return None;
            }
            let (mut r, mut i) = ([0.0; L], [0.0; L]);
            for &e in sc.ents(j) {
                // SAFETY: screen entries are entries of the program (< nent == lub.len())
                let v = unsafe { &*lp.add(e as usize) };
                for l in 0..L {
                    screen_fold(&mut r[l], v.re[l]);
                    screen_fold(&mut i[l], v.im[l]);
                }
            }
            Some(std::array::from_fn(|l| k * (r[l] + i[l])))
        };
        // the lane thresholds before the stream: the screened entries hold their input values
        // from the copy on
        let lp = lub.as_ptr();
        thr.clear();
        for j in 0..self.n {
            match bounds(lp, j) {
                Some(t) => thr.extend(t.iter().map(|&t| lane_threshold(t, pivtol))),
                None => thr.extend([lane_threshold(pivtol, pivtol); L]),
            }
        }
        self.factor_lanes_body::<L, true>(lub, thr)
    }

    /// [`CTape::factor_lanes`] of the frequency-independent AC systems `Y_l = G + j w_l C`
    /// lane l's input value of slot s is `C64::new(g[s], ws[l] * c[s])`,
    /// built while loading the lanes (the same product the caller would form), so no lane
    /// matrices are materialized.
    pub(crate) fn factor_lanes_gc<const L: usize>(
        &self,
        g: &[f64],
        c: &[f64],
        ws: [f64; L],
        lub: &mut [CLanes<L>],
        pivtol: f64,
        gct: Option<&[[f64; 3]]>,
        thr1: &[f64],
        thr: &mut Vec<f64>,
    ) -> u32 {
        assert!(L >= 1 && L <= 32 && lub.len() == self.nent);
        assert!(g.len() == self.n_slots && c.len() == self.n_slots);
        assert!(gct.is_none_or(|t| t.len() == self.n), "screen terms");
        assert!(thr1.len() == self.n, "pass-1 thresholds");
        // reuse screen from `Screen::gc_terms`: lane l's bound `t_l = k * (r + |w_l| c)` with
        // `[k, r, c]` the step's terms (`k = 0`: the step is not screened). Pass 1
        // one threshold per step, `thr1` ([`pass1_thresholds`] for some
        // `a >= max_l |w_l|`, so each is >= `lane_threshold(t_l, pivtol)` of every lane): a
        // lane it does not flag passes its exact tests. Its flags only accumulate (no per-step
        // branch). Only if it flags a lane, pass 2 factors the batch again with each lane's own
        // threshold: the verdicts of `factor`. The thresholds never change a value, so the
        // factors are those of either pass.
        if self.gc_run::<L, false>(g, c, ws, lub, thr1) == 0 {
            return 0;
        }
        let aw: [f64; L] = std::array::from_fn(|l| ws[l].abs());
        thr.clear();
        for j in 0..self.n {
            match gct {
                Some(t) if t[j][0] != 0.0 => {
                    let [k, r, ci] = t[j];
                    thr.extend(aw.iter().map(|&a| lane_threshold(k * (r + a * ci), pivtol)));
                }
                _ => thr.extend([lane_threshold(pivtol, pivtol); L]),
            }
        }
        self.gc_run::<L, true>(g, c, ws, lub, thr)
    }

    /// One factor pass of [`CTape::factor_lanes_gc`] with the thresholds `thr` (per step, or
    /// with `PER_LANE` per step and lane).
    #[inline(always)]
    fn gc_run<const L: usize, const PER_LANE: bool>(
        &self,
        g: &[f64],
        c: &[f64],
        ws: [f64; L],
        lub: &mut [CLanes<L>],
        thr: &[f64],
    ) -> u32 {
        let at = |s: usize| {
            let mut v = CLanes::<L>::ZERO;
            for l in 0..L {
                v.re[l] = g[s];
                v.im[l] = ws[l] * c[s];
            }
            v
        };
        if self.fused {
            let src = &self.src[..];
            return self.factor_lanes_run::<L, true, PER_LANE>(
                lub,
                |_, e| {
                    // SAFETY: e < nent == src.len() (every index the body passes is
                    // validated); src[e] is NONE or < n_slots == g.len() == c.len()
                    // (validated, asserted by the caller)
                    unsafe {
                        let s = *src.get_unchecked(e);
                        if s == NONE {
                            return CLanes::ZERO;
                        }
                        let (gs, cs) = (*g.get_unchecked(s as usize), *c.get_unchecked(s as usize));
                        let mut v = CLanes::<L>::ZERO;
                        for l in 0..L {
                            v.re[l] = gs;
                            v.im[l] = ws[l] * cs;
                        }
                        v
                    }
                },
                thr,
            );
        }
        match &self.copy {
            CopyPlan::Identity { fill } => {
                for (e, v) in lub.iter_mut().enumerate() {
                    *v = at(e);
                }
                for &e in fill {
                    lub[e as usize] = CLanes::ZERO;
                }
            }
            CopyPlan::Gather { src } => {
                for (v, &s) in lub.iter_mut().zip(src) {
                    *v = if s == NONE {
                        CLanes::ZERO
                    } else {
                        at(s as usize)
                    };
                }
            }
        }
        self.factor_lanes_body::<L, PER_LANE>(lub, thr)
    }

    /// The factor stream over loaded lanes (`lub.len() == nent`, asserted by the callers).
    #[inline(always)]
    fn factor_lanes_body<const L: usize, const PER_LANE: bool>(
        &self,
        lub: &mut [CLanes<L>],
        thr: &[f64],
    ) -> u32 {
        // SAFETY (closure): e < nent == lub.len() (every index the body passes is validated)
        self.factor_lanes_run::<L, false, PER_LANE>(lub, |lp, e| unsafe { *lp.add(e) }, thr)
    }

    /// The factor stream; `orig(lub, e)` is entry e's input value, read where the stream first
    /// needs it. `FUSED` (only with `self.fused`): `lub` holds no input
    /// values, `orig` forms them, and each column first writes its `pre` entries; else `lub`
    /// is loaded and `orig` reads it (the `pre` entries already hold their values). Pivot
    /// thresholds `thr`: per step (`thr[j]`), with `PER_LANE` per step and lane
    /// (`thr[j * L + l]`, each a [`lane_threshold`]); lane l fails step j iff
    /// `!lane_ok(|u_jj|, threshold)`.
    #[inline(always)]
    fn factor_lanes_run<const L: usize, const FUSED: bool, const PER_LANE: bool>(
        &self,
        lub: &mut [CLanes<L>],
        orig: impl Fn(*const CLanes<L>, usize) -> CLanes<L>,
        thr: &[f64],
    ) -> u32 {
        assert!(lub.len() == self.nent && (!FUSED || self.fused));
        assert!(
            thr.len() == if PER_LANE { self.n * L } else { self.n },
            "pivot thresholds"
        );
        let lp = lub.as_mut_ptr();
        let mut bad = 0u32;
        // SAFETY: as in `factor`: every entry index is validated < nent == lub.len(), the pre
        // lists too (pre_beg monotone, ending at pre_e.len()).
        unsafe {
            let mut r = self.fac.as_ptr();
            for j in 0..self.n {
                if FUSED {
                    let (a, b) = (
                        *self.pre_beg.get_unchecked(j) as usize,
                        *self.pre_beg.get_unchecked(j + 1) as usize,
                    );
                    for &e in self.pre_e.get_unchecked(a..b) {
                        *lp.add(e as usize) = orig(lp, e as usize);
                    }
                }
                let (nu, nl, dp, npiv) = (
                    *r as usize,
                    *r.add(1) as usize,
                    *r.add(2) as usize,
                    *r.add(3) as usize,
                );
                r = r.add(CH);
                for _ in 0..nu {
                    let (np, d) = (*r as usize, *r.add(1) as usize);
                    r = r.add(2);
                    let mut acc = CLanes::ZERO;
                    for _ in 0..np {
                        acc.fma(&*lp.add(*r as usize), &*lp.add(*r.add(1) as usize));
                        r = r.add(2);
                    }
                    *lp.add(d) = orig(lp, d).sub(&acc);
                }
                let mut acc = CLanes::ZERO;
                for _ in 0..npiv {
                    acc.fma(&*lp.add(*r as usize), &*lp.add(*r.add(1) as usize));
                    r = r.add(2);
                }
                let v = orig(lp, dp).sub(&acc);
                // pivot tests: the absolute test and the reuse screen in one
                // (`lane_threshold`)
                if PER_LANE {
                    let tj = thr.as_ptr().add(j * L);
                    for l in 0..L {
                        bad |= u32::from(!lane_ok(v.get(l).mag(), *tj.add(l))) << l;
                    }
                } else {
                    let tj = *thr.get_unchecked(j);
                    for l in 0..L {
                        bad |= u32::from(!lane_ok(v.get(l).mag(), tj)) << l;
                    }
                }
                let rp = v.recip();
                *lp.add(dp) = rp;
                for _ in 0..nl {
                    let (np, d) = (*r as usize, *r.add(1) as usize);
                    r = r.add(2);
                    let mut acc = CLanes::ZERO;
                    for _ in 0..np {
                        acc.fma(&*lp.add(*r as usize), &*lp.add(*r.add(1) as usize));
                        r = r.add(2);
                    }
                    *lp.add(d) = orig(lp, d).sub(&acc).mul(&rp);
                }
            }
        }
        bad
    }

    /// `L` solves in lockstep with the lane factors of [`CTape::factor_lanes`] (scratch `y`, `x`
    /// of length n); lane l is exactly [`CTape::solve`] of `bs[l]`.
    pub(crate) fn solve_lanes<const L: usize>(
        &self,
        lub: &[CLanes<L>],
        bs: &mut [&mut [C64]],
        y: &mut [CLanes<L>],
        x: &mut [CLanes<L>],
    ) {
        let n = self.n;
        assert!(lub.len() == self.nent && bs.len() == L && y.len() == n && x.len() == n);
        for b in bs.iter() {
            assert!(b.len() == n);
        }
        let mut bp = [std::ptr::null_mut::<C64>(); L];
        for l in 0..L {
            bp[l] = bs[l].as_mut_ptr();
        }
        // SAFETY: bp[l] points to a live slice of length n (asserted above), pr < n (fwd
        // validated).
        self.solve_lanes_body(
            lub,
            |pr| {
                let mut bv = CLanes::ZERO;
                for l in 0..L {
                    bv.set(l, unsafe { *bp[l].add(pr) });
                }
                bv
            },
            y,
            x,
        );
        scatter_lanes(x, &self.piv_col, bs);
    }

    /// [`CTape::solve_lanes`] with one right-hand side `b` shared by all lanes
    /// (the AC excitation): lane l's solution goes to `xs[l]`, exactly
    /// [`CTape::solve`] of a copy of `b`.
    pub(crate) fn solve_lanes_shared<const L: usize>(
        &self,
        lub: &[CLanes<L>],
        b: &[C64],
        xs: &mut [&mut [C64]],
        y: &mut [CLanes<L>],
        x: &mut [CLanes<L>],
    ) {
        let n = self.n;
        assert!(lub.len() == self.nent && b.len() == n && xs.len() == L && y.len() == n);
        assert!(x.len() == n && xs.iter().all(|v| v.len() == n));
        self.solve_lanes_body(
            lub,
            |pr| {
                let v = b[pr];
                CLanes {
                    re: [v.re; L],
                    im: [v.im; L],
                }
            },
            y,
            x,
        );
        scatter_lanes(x, &self.piv_col, xs);
    }

    /// Forward and backward substitution of the lanes; `rhs(pr)` is the right-hand side at
    /// unknown `pr` (`pr < n`), the solution (pivot order) ends in `x`.
    #[inline(always)]
    fn solve_lanes_body<const L: usize>(
        &self,
        lub: &[CLanes<L>],
        rhs: impl Fn(usize) -> CLanes<L>,
        y: &mut [CLanes<L>],
        x: &mut [CLanes<L>],
    ) {
        let n = self.n;
        assert!(lub.len() == self.nent && y.len() == n && x.len() == n);
        let (lp, yp, xp) = (lub.as_ptr(), y.as_mut_ptr(), x.as_mut_ptr());
        // SAFETY: as in `solve` (entry indices < nent == lub.len(), vector indices < n ==
        // y.len() == x.len(), validated).
        unsafe {
            let mut r = self.fwd.as_ptr();
            for s in 0..n {
                let (cnt, pr) = (*r as usize, *r.add(1) as usize);
                r = r.add(2);
                let mut acc = CLanes::ZERO;
                for _ in 0..cnt {
                    acc.fma(&*lp.add(*r as usize), &*yp.add(*r.add(1) as usize));
                    r = r.add(2);
                }
                *yp.add(s) = rhs(pr).sub(&acc);
            }
            let mut r = self.bwd.as_ptr();
            for s in (0..n).rev() {
                let (cnt, dg) = (*r as usize, *r.add(1) as usize);
                r = r.add(2);
                let mut acc = CLanes::ZERO;
                for _ in 0..cnt {
                    acc.fma(&*lp.add(*r as usize), &*xp.add(*r.add(1) as usize));
                    r = r.add(2);
                }
                *xp.add(s) = (*yp.add(s)).sub(&acc).mul(&*lp.add(dg));
            }
        }
    }

    /// `L` transposed solves in lockstep with the lane factors of [`CTape::factor_lanes`]
    /// (`.noise`; scratch `v`, `w` of length n); lane l is exactly
    /// [`CTape::solve_transposed`] of `cs[l]`.
    pub(crate) fn solve_transposed_lanes<const L: usize>(
        &self,
        lub: &[CLanes<L>],
        cs: &mut [&mut [C64]],
        v: &mut [CLanes<L>],
        w: &mut [CLanes<L>],
    ) {
        let n = self.n;
        assert!(lub.len() == self.nent && cs.len() == L && v.len() == n && w.len() == n);
        for c in cs.iter() {
            assert!(c.len() == n);
        }
        let mut cp = [std::ptr::null_mut::<C64>(); L];
        for l in 0..L {
            cp[l] = cs[l].as_mut_ptr();
        }
        let (lp, vp, wp) = (lub.as_ptr(), v.as_mut_ptr(), w.as_mut_ptr());
        // SAFETY: as in `solve_transposed` (tfwd/tbwd validated: entry indices < nent ==
        // lub.len(), vector indices < n == v.len() == w.len()); cp[l] points to a live slice
        // of length n (asserted above).
        unsafe {
            let mut r = self.tfwd.as_ptr();
            for j in 0..n {
                let (cnt, pc, dg) = (*r as usize, *r.add(1) as usize, *r.add(2) as usize);
                r = r.add(3);
                let mut acc = CLanes::ZERO;
                for _ in 0..cnt {
                    acc.fma(&*lp.add(*r as usize), &*vp.add(*r.add(1) as usize));
                    r = r.add(2);
                }
                let mut cv = CLanes::ZERO;
                for l in 0..L {
                    cv.set(l, *cp[l].add(pc));
                }
                *vp.add(j) = cv.sub(&acc).mul(&*lp.add(dg));
            }
            let mut r = self.tbwd.as_ptr();
            for j in (0..n).rev() {
                let cnt = *r as usize;
                r = r.add(1);
                let mut acc = CLanes::ZERO;
                for _ in 0..cnt {
                    acc.fma(&*lp.add(*r as usize), &*wp.add(*r.add(1) as usize));
                    r = r.add(2);
                }
                *wp.add(j) = (*vp.add(j)).sub(&acc);
            }
        }
        scatter_lanes(w, &self.piv_row, cs);
    }
}

/// `outs[l][perm[s]] = src[s].get(l)` for every lane l and step s (the lane solutions back to
/// unknown order), lane by lane. Pure copies. Keep this order: with the one-pass order (all
/// `L` stores of a step together) rlc_ladder_ac ran 38 % slower at 16 lanes on the M4 although
/// cachegrind showed fewer instructions and D1 misses on Linux (likely the
/// `L` page-aligned output vectors hitting one L1 set at the same index).
#[inline(always)]
fn scatter_lanes<const L: usize>(src: &[CLanes<L>], perm: &[u32], outs: &mut [&mut [C64]]) {
    let n = src.len();
    assert!(perm.len() == n && outs.len() == L);
    for (o, l) in outs.iter_mut().zip(0..L) {
        for (v, &p) in src.iter().zip(perm) {
            o[p as usize] = v.get(l);
        }
    }
}

/// One entry (or vector element) of `L` lane systems, structure of arrays: the real parts of
/// all lanes, then the imaginary parts. Every lane-wise operation is exactly the [`C64`]
/// operation of [`Scalar`] on that lane (the same fused multiply-adds on the same operands in
/// the same order); the layout only lets two lanes share one 128-bit register (NEON on
/// aarch64, `CLanes::fma`/`sub`/`mul`) without shuffles.
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(C, align(16))]
pub(crate) struct CLanes<const L: usize> {
    pub(crate) re: [f64; L],
    pub(crate) im: [f64; L],
}

/// Lanes `l`, `l + 1` of one part of a [`CLanes`] as a `v128` pair and back (WebAssembly with
/// `relaxed-simd`; the operations on the pair are the lane-wise ones of [`W2`], one rounding per
/// `W2::fma`).
#[cfg(all(target_family = "wasm", target_feature = "relaxed-simd"))]
#[inline(always)]
fn ld<const L: usize>(p: &[f64; L], l: usize) -> <W2 as Lanes>::F {
    W2::load(&p[l..l + 2])
}
#[cfg(all(target_family = "wasm", target_feature = "relaxed-simd"))]
#[inline(always)]
fn st<const L: usize>(p: &mut [f64; L], l: usize, v: <W2 as Lanes>::F) {
    W2::store(v, &mut p[l..l + 2]);
}

impl<const L: usize> CLanes<L> {
    pub(crate) const ZERO: CLanes<L> = CLanes {
        re: [0.0; L],
        im: [0.0; L],
    };

    #[inline(always)]
    pub(crate) fn get(&self, l: usize) -> C64 {
        C64::new(self.re[l], self.im[l])
    }

    #[inline(always)]
    pub(crate) fn set(&mut self, l: usize, v: C64) {
        self.re[l] = v.re;
        self.im[l] = v.im;
    }

    /// `self = a.fma(b, self)` lane-wise ([`C64`]'s `fma`).
    #[inline(always)]
    fn fma(&mut self, a: &CLanes<L>, b: &CLanes<L>) {
        #[cfg(target_arch = "aarch64")]
        if L % 2 == 0 {
            // SAFETY: NEON is part of the aarch64 base ISA; every access is to l and l + 1 < L
            // of the [f64; L] arrays (L even). vfmaq_f64(c, x, y) is the fused c + x * y per
            // element (one rounding), as fs_libm::fma; vnegq_f64 is the exact sign flip `-x`.
            unsafe {
                use std::arch::aarch64::*;
                let mut l = 0;
                while l < L {
                    let (ar, ai) = (
                        vld1q_f64(a.re.as_ptr().add(l)),
                        vld1q_f64(a.im.as_ptr().add(l)),
                    );
                    let (br, bi) = (
                        vld1q_f64(b.re.as_ptr().add(l)),
                        vld1q_f64(b.im.as_ptr().add(l)),
                    );
                    let (cr, ci) = (
                        vld1q_f64(self.re.as_ptr().add(l)),
                        vld1q_f64(self.im.as_ptr().add(l)),
                    );
                    let re = vfmaq_f64(vfmaq_f64(cr, vnegq_f64(ai), bi), ar, br);
                    let im = vfmaq_f64(vfmaq_f64(ci, ai, br), ar, bi);
                    vst1q_f64(self.re.as_mut_ptr().add(l), re);
                    vst1q_f64(self.im.as_mut_ptr().add(l), im);
                    l += 2;
                }
            }
            return;
        }
        #[cfg(all(target_family = "wasm", target_feature = "relaxed-simd"))]
        if L % 2 == 0 {
            for l in (0..L).step_by(2) {
                let (ar, ai) = (ld(&a.re, l), ld(&a.im, l));
                let (br, bi) = (ld(&b.re, l), ld(&b.im, l));
                let (cr, ci) = (ld(&self.re, l), ld(&self.im, l));
                st(&mut self.re, l, W2::fma(ar, br, W2::fma(-ai, bi, cr)));
                st(&mut self.im, l, W2::fma(ar, bi, W2::fma(ai, br, ci)));
            }
            return;
        }
        for l in 0..L {
            let v = a.get(l).fma(b.get(l), self.get(l));
            self.set(l, v);
        }
    }

    /// `self - b` lane-wise ([`C64`]'s `sub`).
    #[inline(always)]
    fn sub(&self, b: &CLanes<L>) -> CLanes<L> {
        let mut o = CLanes::ZERO;
        #[cfg(all(target_family = "wasm", target_feature = "relaxed-simd"))]
        if L % 2 == 0 {
            for l in (0..L).step_by(2) {
                st(&mut o.re, l, ld(&self.re, l) - ld(&b.re, l));
                st(&mut o.im, l, ld(&self.im, l) - ld(&b.im, l));
            }
            return o;
        }
        for l in 0..L {
            o.re[l] = self.re[l] - b.re[l];
            o.im[l] = self.im[l] - b.im[l];
        }
        o
    }

    /// `self * b` lane-wise ([`C64`]'s `mul`).
    #[inline(always)]
    fn mul(&self, b: &CLanes<L>) -> CLanes<L> {
        #[cfg(target_arch = "aarch64")]
        if L % 2 == 0 {
            let mut o = CLanes::ZERO;
            // SAFETY: as in `fma`. re = fma(a.re, b.re, -(a.im * b.im)), im = fma(a.re, b.im,
            // a.im * b.re): the product is rounded first, then negated exactly, as in C64::mul.
            unsafe {
                use std::arch::aarch64::*;
                let mut l = 0;
                while l < L {
                    let (ar, ai) = (
                        vld1q_f64(self.re.as_ptr().add(l)),
                        vld1q_f64(self.im.as_ptr().add(l)),
                    );
                    let (br, bi) = (
                        vld1q_f64(b.re.as_ptr().add(l)),
                        vld1q_f64(b.im.as_ptr().add(l)),
                    );
                    let re = vfmaq_f64(vnegq_f64(vmulq_f64(ai, bi)), ar, br);
                    let im = vfmaq_f64(vmulq_f64(ai, br), ar, bi);
                    vst1q_f64(o.re.as_mut_ptr().add(l), re);
                    vst1q_f64(o.im.as_mut_ptr().add(l), im);
                    l += 2;
                }
            }
            return o;
        }
        let mut o = CLanes::ZERO;
        #[cfg(all(target_family = "wasm", target_feature = "relaxed-simd"))]
        if L % 2 == 0 {
            for l in (0..L).step_by(2) {
                let (ar, ai) = (ld(&self.re, l), ld(&self.im, l));
                let (br, bi) = (ld(&b.re, l), ld(&b.im, l));
                st(&mut o.re, l, W2::fma(ar, br, -(ai * bi)));
                st(&mut o.im, l, W2::fma(ar, bi, ai * br));
            }
            return o;
        }
        for l in 0..L {
            o.set(l, self.get(l).mul(b.get(l)));
        }
        o
    }

    /// `1 / self` lane-wise, bitwise [`C64`]'s `recip` on every lane, without its branch
    /// with `c1 = |re| >= |im|`, `a, b = c1 ? (re, im) : (im, re)`,
    /// `r = b / a`, `d = a + b * r`, the result is `(p / d, q / d)` with
    /// `p, q = c1 ? (1, -r) : (r, -1)`. Case `c1` is `recip`'s first branch literally; the other
    /// is its second with `re * r + im` written `im + re * r` (IEEE addition is commutative, and
    /// the two operands are never both NaN where the result is used: a lane whose pivot passes
    /// the test has finite `re`, `im`, `a != 0`, hence finite `r` and `b * r`). Every division
    /// is a correctly rounded IEEE division, so lane-parallel division is the scalar one.
    #[inline(always)]
    fn recip(&self) -> CLanes<L> {
        let mut o = CLanes::ZERO;
        #[cfg(target_arch = "aarch64")]
        if L % 2 == 0 {
            // SAFETY: as in `fma` (NEON base ISA, accesses l, l + 1 < L). vbslq_f64 selects
            // per element by the all-ones/all-zeros compare mask; vdivq_f64 is the IEEE
            // division per element; vaddq/vmulq are separately rounded (no fusing).
            unsafe {
                use std::arch::aarch64::*;
                let mut l = 0;
                while l < L {
                    let re = vld1q_f64(self.re.as_ptr().add(l));
                    let im = vld1q_f64(self.im.as_ptr().add(l));
                    let c1 = vcgeq_f64(vabsq_f64(re), vabsq_f64(im));
                    let a = vbslq_f64(c1, re, im);
                    let b = vbslq_f64(c1, im, re);
                    let r = vdivq_f64(b, a);
                    let d = vaddq_f64(a, vmulq_f64(b, r));
                    let p = vbslq_f64(c1, vdupq_n_f64(1.0), r);
                    let q = vbslq_f64(c1, vnegq_f64(r), vdupq_n_f64(-1.0));
                    vst1q_f64(o.re.as_mut_ptr().add(l), vdivq_f64(p, d));
                    vst1q_f64(o.im.as_mut_ptr().add(l), vdivq_f64(q, d));
                    l += 2;
                }
            }
            return o;
        }
        #[cfg(all(target_family = "wasm", target_feature = "relaxed-simd"))]
        if L % 2 == 0 {
            for l in (0..L).step_by(2) {
                let (re, im) = (ld(&self.re, l), ld(&self.im, l));
                let c1 = W2::ge(W2::abs(re), W2::abs(im));
                let (a, b) = (W2::sel(c1, re, im), W2::sel(c1, im, re));
                let r = b / a;
                let d = a + b * r;
                let (p, q) = (
                    W2::sel(c1, W2::splat(1.0), r),
                    W2::sel(c1, -r, W2::splat(-1.0)),
                );
                st(&mut o.re, l, p / d);
                st(&mut o.im, l, q / d);
            }
            return o;
        }
        for l in 0..L {
            let (re, im) = (self.re[l], self.im[l]);
            let c1 = re.abs() >= im.abs();
            let (a, b) = if c1 { (re, im) } else { (im, re) };
            let r = b / a;
            let d = a + b * r;
            let (p, q) = if c1 { (1.0, -r) } else { (r, -1.0) };
            o.re[l] = p / d;
            o.im[l] = q / d;
        }
        o
    }
}

/// The pass-1 thresholds of [`CTape::factor_lanes_gc`] for lanes with `|w| <= a`
/// `lane_threshold(k * (r + a c), pivtol)` per step from the screen terms `gct`
/// (`lane_threshold(pivtol, pivtol)` everywhere without screen; an unscreened step has k = 0
/// and finite r, c, so its threshold is that one; a NaN only sends a batch to pass 2). Monotone in `a` (k, r, c >= 0,
/// every rounding monotone).
pub(crate) fn pass1_thresholds(
    gct: Option<&[[f64; 3]]>,
    a: f64,
    pivtol: f64,
    n: usize,
    out: &mut Vec<f64>,
) {
    out.clear();
    out.resize(n, lane_threshold(pivtol, pivtol));
    if let Some(t) = gct {
        assert!(t.len() == n, "screen terms");
        for (d, &[k, r, ci]) in out.iter_mut().zip(t) {
            *d = lane_threshold(k * (r + a * ci), pivtol);
        }
    }
}

/// The least power of two `>= a` for a finite `a >= 0` (0 for 0; +inf past the largest).
pub(crate) fn pow2_at_or_above(a: f64) -> f64 {
    const MANT: u64 = (1 << 52) - 1;
    let b = a.to_bits();
    if a == 0.0 || b & MANT == 0 && a.is_normal() {
        return a;
    }
    f64::from_bits((b & !MANT) + (1 << 52))
}

/// A lane's pivot threshold of a step: `pivtol` raised to the
/// lane's reuse screen bound `t`, then a threshold `<= 0` raised to the least positive
/// subnormal (NaN if `t` or `pivtol` is NaN). For a pivot magnitude `m` (`|re| + |im|`: `>= 0` or NaN),
/// `lane_ok(m, lane_threshold(t, pivtol))` is exactly `pivot_ok(m, pivtol) && m >= t`, the two
/// tests of `factor`, with one comparison fewer per lane than `pivot_ok`: `m > 0` is
/// `m >= 5e-324`; for `max(t, pivtol) > 0`, `m >= max(t, pivtol)` gives `m > 0`, `m >= pivtol`
/// and `m >= t`; for `max(t, pivtol) <= 0` the tests `m >= pivtol` and `m >= t` hold for every
/// `m >= 0`; a NaN `t` or `pivtol` fails every form (no `m >= NaN`), as does a NaN `m`.
#[inline(always)]
fn lane_threshold(t: f64, pivtol: f64) -> f64 {
    let t = if t > pivtol {
        t
    } else if t <= pivtol {
        pivtol
    } else {
        f64::NAN
    };
    if t <= 0.0 { f64::from_bits(1) } else { t }
}

/// The lane pivot test for a [`lane_threshold`] `thr`: finite and at least `thr`.
#[inline(always)]
fn lane_ok(m: f64, thr: f64) -> bool {
    m >= thr && m <= f64::MAX
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The one-compare lane test is exactly the two tests of `factor`:
    /// `lane_ok(m, lane_threshold(t, p)) == (pivot_ok(m, p) && m >= t)` for magnitudes
    /// `m >= 0` or NaN and any `t`, `p` (signed zeros, subnormals, extremes, infinities, NaN).
    #[test]
    fn lane_ok_is_pivot_ok_and_screen() {
        let ms = [
            0.0,
            -0.0,
            5e-324,
            1e-310,
            2.2250738585072014e-308,
            1e-300,
            1e-12,
            0.5,
            1.0,
            2.0,
            1e300,
            f64::MAX,
            f64::INFINITY,
            f64::NAN,
        ];
        let mut ts: Vec<f64> = ms.iter().flat_map(|&m| [m, -m]).collect();
        ts.extend([f64::NEG_INFINITY, -1.0, -5e-324]);
        let mut n = 0;
        for &m in &ms {
            for &t in &ts {
                for &p in &ts {
                    let want = pivot_ok(m, p) && m >= t;
                    assert_eq!(
                        lane_ok(m, lane_threshold(t, p)),
                        want,
                        "m {m:e} t {t:e} p {p:e}"
                    );
                    n += 1;
                }
            }
        }
        assert!(n > 10_000);
    }

    /// The branch-free lane reciprocal is bitwise `C64::recip` on every lane:
    /// edge values (signed zeros, equal magnitudes, subnormals, extremes, infinities, a NaN in
    /// one part) and pseudo-random pairs over the whole exponent range, both branches mixed
    /// inside one lane group.
    #[test]
    fn lane_recip_is_scalar_recip() {
        let edge = [
            0.0,
            -0.0,
            1.0,
            -1.0,
            0.5,
            3.0,
            -7.25,
            f64::MIN_POSITIVE,
            -f64::MIN_POSITIVE / 8.0,
            5e-324,
            f64::MAX,
            -f64::MAX,
            1e300,
            -1e-300,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NAN,
        ];
        let mut vals: Vec<C64> = Vec::new();
        for &a in &edge {
            for &b in &edge {
                if !(a.is_nan() && b.is_nan()) {
                    vals.push(C64::new(a, b));
                }
            }
        }
        let mut s = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = || {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            s
        };
        // finite: random sign and mantissa, biased exponent in [1, 2046]
        let f =
            |u: u64| f64::from_bits((u & 0x800f_ffff_ffff_ffff) | ((1 + (u >> 52) % 2046) << 52));
        for _ in 0..20_000 {
            let (a, b) = (next(), next());
            vals.push(C64::new(f(a), f(b)));
        }
        fn check<const L: usize>(vals: &[C64]) {
            for ch in vals.chunks(L) {
                let mut v = CLanes::<L>::ZERO;
                for (l, &x) in ch.iter().enumerate() {
                    v.set(l, x);
                }
                let r = v.recip();
                for (l, &x) in ch.iter().enumerate() {
                    let (a, b) = (r.get(l), x.recip());
                    assert!(
                        a.re.to_bits() == b.re.to_bits() && a.im.to_bits() == b.im.to_bits(),
                        "recip({x:?}): lanes {a:?}, scalar {b:?}"
                    );
                }
            }
        }
        check::<4>(&vals);
        check::<8>(&vals);
        check::<1>(&vals);
    }
}

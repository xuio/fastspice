//! Loop tier: the factorization of a loop program (more multiply-adds than
//! the pair budget, within the loop budget) without pair lists. Memory O(n + L+U entries).
//!
//! Left-looking column kernel, columns j ascending. Column j: every row of its structure starts
//! with `acc = +0.0`; for k ascending over the U entries U(k, j): U(k, j) = A - acc[k] (all its
//! contributions, from columns k' < k, are in by then), then `acc[i] = fma(L(i,k), U(k,j),
//! acc[i])` for the L entries of column k. Then the diagonal `u = A - acc[j]` (pivot check),
//! `rpiv = 1 / u`, and `L(i, j) = (A - acc[i]) * rpiv`. Every entry thus accumulates exactly the
//! pairs `L(i,k)·U(k,j)` of the filled structure, k ascending, with the operands T0 uses
//! (`t0::entry`): the loop tier equals T0 (and T1/T2) bitwise for the same pivot sequence.
//!
//! Parts: `Full` computes every entry; `Step` the entries outside the N block (`t0::factor_step`);
//! `Iter` the N block, given the step part of the same values (the `factor_iter` precondition).
#![forbid(unsafe_code)]

use crate::pattern::NONE;
use crate::pivot_ok;
use crate::program::Program;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Part {
    Full,
    Step,
    Iter,
}

/// Work arrays of one Numeric: the dense accumulators (by step row) and the position of each
/// column's diagonal in `col_ent` (L(:,k) = the entries after it).
#[derive(Clone, Debug, Default)]
pub(crate) struct LoopWork {
    acc: Vec<f64>,
    dpos: Vec<u32>,
}

impl LoopWork {
    /// Copy `o` into `self`, reusing the capacity (debug reuse check, no time-loop allocation).
    #[cfg(debug_assertions)]
    pub fn copy_from(&mut self, o: &Self) {
        self.acc.clone_from(&o.acc);
        self.dpos.clone_from(&o.dpos);
    }

    /// Size for `prog` (a loop program), or release everything (any other program).
    pub fn prepare(&mut self, prog: &Program) {
        self.acc = Vec::new();
        self.dpos = Vec::new();
        if !prog.looped {
            return;
        }
        let n = prog.n;
        self.acc = vec![0.0; n];
        self.dpos = (0..n)
            .map(|j| {
                let (b, e) = (prog.col_beg[j] as usize, prog.col_beg[j + 1] as usize);
                let q = (b..e)
                    .find(|&q| prog.col_ent[q] == prog.diag[j])
                    .expect("fs-lu loopk: column without its diagonal");
                q as u32
            })
            .collect();
    }
}

#[inline]
fn a_of(prog: &Program, values: &[f64], e: usize) -> f64 {
    let s = prog.ent_src[e];
    if s == NONE { 0.0 } else { values[s as usize] }
}

/// Factor the part `part` of a loop program. Err(step) on the first failing pivot (step order,
/// as T0).
pub(crate) fn factor(
    prog: &Program,
    values: &[f64],
    lu: &mut [f64],
    w: &mut LoopWork,
    part: Part,
    pivtol: f64,
) -> Result<(), u32> {
    let (n, p) = (prog.n, prog.p);
    debug_assert!(
        w.acc.len() == n && w.dpos.len() == n,
        "loopk: work not prepared"
    );
    let acc = &mut w.acc;
    let dpos = &w.dpos;
    let j0 = if part == Part::Iter { p } else { 0 };
    for j in j0..n {
        // rows [lo, hi) of column j are computed by this part
        let lo = if part == Part::Iter { p } else { 0 };
        let hi = if part == Part::Step && j >= p { p } else { n };
        let (cb, ce) = (prog.col_beg[j] as usize, prog.col_beg[j + 1] as usize);
        for q in cb..ce {
            acc[prog.ent_row[prog.col_ent[q] as usize] as usize] = 0.0;
        }
        let dq = dpos[j] as usize;
        for q in cb..dq {
            let e = prog.col_ent[q] as usize;
            let k = prog.ent_row[e] as usize;
            let u = if k >= lo && k < hi {
                let v = a_of(prog, values, e) - acc[k];
                lu[e] = v;
                v
            } else {
                lu[e]
            };
            for q2 in dpos[k] as usize + 1..prog.col_beg[k + 1] as usize {
                let e2 = prog.col_ent[q2] as usize;
                let i = prog.ent_row[e2] as usize;
                if i >= hi {
                    break;
                }
                if i >= lo {
                    acc[i] = fs_libm::fma(lu[e2], u, acc[i]);
                }
            }
        }
        if j >= lo && j < hi {
            let e = prog.col_ent[dq] as usize;
            let u = a_of(prog, values, e) - acc[j];
            if !pivot_ok(u, pivtol) {
                return Err(j as u32);
            }
            let rp = 1.0 / u;
            lu[e] = rp;
            for q in dq + 1..ce {
                let e = prog.col_ent[q] as usize;
                let i = prog.ent_row[e] as usize;
                lu[e] = (a_of(prog, values, e) - acc[i]) * rp;
            }
        }
    }
    Ok(())
}

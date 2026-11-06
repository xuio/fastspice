//! T0: the spec arithmetic of the LU executed literally over the program structure.
//! No unsafe, no reordering, no skipping. This is the executable spec of the LU.
#![forbid(unsafe_code)]

use crate::pattern::NONE;
use crate::pivot_ok;
use crate::program::Program;

#[inline]
fn a_of(prog: &Program, values: &[f64], e: usize) -> f64 {
    let s = prog.ent_src[e];
    if s == NONE { 0.0 } else { values[s as usize] }
}

/// Compute entry e of column j (rows ascending within the column, so `rp` is set before lower
/// entries). Returns Err(()) on a pivot failure.
#[inline]
fn entry(
    prog: &Program,
    values: &[f64],
    lu: &mut [f64],
    e: usize,
    j: usize,
    rp: &mut f64,
    pivtol: f64,
) -> Result<(), ()> {
    let a = a_of(prog, values, e);
    let mut acc = 0.0f64;
    for q in prog.pairs(e) {
        acc = fs_libm::fma(lu[prog.pl[q] as usize], lu[prog.pu[q] as usize], acc);
    }
    let i = prog.ent_row[e] as usize;
    if i < j {
        lu[e] = a - acc;
    } else if i == j {
        let u = a - acc;
        if !pivot_ok(u, pivtol) {
            return Err(());
        }
        *rp = 1.0 / u;
        lu[e] = *rp;
    } else {
        lu[e] = (a - acc) * *rp;
    }
    Ok(())
}

/// Full factorization. Err(step) on the first failing pivot.
pub(crate) fn factor(
    prog: &Program,
    values: &[f64],
    lu: &mut [f64],
    pivtol: f64,
) -> Result<(), u32> {
    for j in 0..prog.n {
        let mut rp = 0.0;
        for q in prog.col_beg[j] as usize..prog.col_beg[j + 1] as usize {
            let e = prog.col_ent[q] as usize;
            entry(prog, values, lu, e, j, &mut rp, pivtol).map_err(|_| j as u32)?;
        }
    }
    Ok(())
}

/// Step part: every entry outside the N block (L-phase columns, and U entries of N columns in
/// L-phase rows). Pivot checks of the L phase. Literal; the N block is left untouched.
pub(crate) fn factor_step(
    prog: &Program,
    values: &[f64],
    lu: &mut [f64],
    pivtol: f64,
) -> Result<(), u32> {
    for j in 0..prog.n {
        let mut rp = 0.0;
        for q in prog.col_beg[j] as usize..prog.col_beg[j + 1] as usize {
            let e = prog.col_ent[q] as usize;
            if prog.in_nblock(e) {
                continue;
            }
            entry(prog, values, lu, e, j, &mut rp, pivtol).map_err(|_| j as u32)?;
        }
    }
    Ok(())
}

/// Full solve: `b` (row order) becomes x (column order). `y`, `x`: work arrays of length n.
pub(crate) fn solve(prog: &Program, lu: &[f64], b: &mut [f64], y: &mut [f64], x: &mut [f64]) {
    let n = prog.n;
    for s in 0..n {
        let mut acc = 0.0f64;
        for q in prog.lrow_beg[s] as usize..prog.lrow_beg[s + 1] as usize {
            acc = fs_libm::fma(lu[prog.lrow_e[q] as usize], y[prog.lrow_k[q] as usize], acc);
        }
        y[s] = b[prog.piv_row[s] as usize] - acc;
    }
    for s in (0..n).rev() {
        let mut acc = 0.0f64;
        for q in prog.urow_beg[s] as usize..prog.urow_beg[s + 1] as usize {
            acc = fs_libm::fma(lu[prog.urow_e[q] as usize], x[prog.urow_t[q] as usize], acc);
        }
        x[s] = (y[s] - acc) * lu[prog.diag[s] as usize];
    }
    for s in 0..n {
        b[prog.piv_col[s] as usize] = x[s];
    }
}

/// Transposed solve `A^T z = c` with the factors of [`solve`] (`A = Pr^T L U Pc`, L unit lower,
/// the diagonal of U stored as reciprocals): `c` (unknown/column order) becomes z (row order).
/// `U^T` forward, then `L^T` backward, both as scatters over the row lists of the factors in a
/// fixed order (plain IEEE operations and `fs_libm::fma`: the same bits in every tier and on
/// every platform). `y`, `x`: scratch of length >= n.
pub(crate) fn solve_transposed(
    prog: &Program,
    lu: &[f64],
    c: &mut [f64],
    y: &mut [f64],
    x: &mut [f64],
) {
    let n = prog.n;
    y[..n].fill(0.0);
    for s in 0..n {
        let v = (c[prog.piv_col[s] as usize] - y[s]) * lu[prog.diag[s] as usize];
        y[s] = v;
        for q in prog.urow_beg[s] as usize..prog.urow_beg[s + 1] as usize {
            let t = prog.urow_t[q] as usize;
            y[t] = fs_libm::fma(lu[prog.urow_e[q] as usize], v, y[t]);
        }
    }
    x[..n].fill(0.0);
    for s in (0..n).rev() {
        let u = y[s] - x[s];
        x[s] = u;
        for q in prog.lrow_beg[s] as usize..prog.lrow_beg[s + 1] as usize {
            let k = prog.lrow_k[q] as usize;
            x[k] = fs_libm::fma(lu[prog.lrow_e[q] as usize], u, x[k]);
        }
    }
    for s in 0..n {
        c[prog.piv_row[s] as usize] = x[s];
    }
}

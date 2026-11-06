//! Numeric block (supernodal) LU, tier Tb0: the
//! per-entry spec arithmetic executed literally over the supernodal schedule. Safe scalar Rust,
//! no reordering of any accumulation. Tb1 kernels (M2) must reproduce these bits.
//!
//! Factorization, supernode J = steps `f..=l` (width w, rows below `R_J`, r = |R_J|), J ascending:
//! 1. Every stored value of J starts as `acc = +0.0`; the original entries of J are scattered
//!    into a separate A buffer (fill has A = +0.0).
//! 2. Updates from the descendants K (every K < J whose row list meets `f..=l`), K ascending, k
//!    ascending inside K: `acc = fma(L(i,k), U(k,j), acc)` for every entry (i, j) of J with i, j
//!    both in K's row list (diagonal block, L panel, U panel).
//! 3. Column j of J (Crout, j ascending): U entries `i < j` continue their chain over J's own
//!    columns `k < i` and become `A - acc`; the candidates `i >= j` (diagonal block and L panel)
//!    continue over `k < j` and become `v_i = A - acc`. Pivot (rule below), `rpiv = 1 / v_piv`,
//!    `L(i,j) = v_i * rpiv`; then the U-panel row j continues over `k < j` and becomes `A - acc`.
//! 4. Pivot rule (structure-free): `cmax` = max |v| over all candidates of column j. The static
//!    row j is kept if `pivot_ok(v_j)` and `|v_j| >= pivrel * cmax`. Otherwise the row of the
//!    diagonal block with the largest |v_i| (i >= j, smallest i on ties) is swapped into row j if
//!    it is strictly larger; the swap exchanges the whole rows of the diagonal block, of the U
//!    panel and of the A buffer (the structure of J is dense, so nothing else changes). The
//!    pivot must then pass `pivot_ok`, else the factorization fails at step `f + j`. A kept
//!    pivot below `pivrel * cmax` is counted as weak ([`BlockStats::weak`]).
//! 5. Any non-finite stored value fails the factorization at its column's step (D3: padding
//!    relies on `0 * x == 0`).
//!
//! Solve (`b` in row order -> x in column order): forward by supernodes ascending with one
//! accumulator per step; at J the swaps of J are applied to the accumulators and source rows (in
//! column order), then `y_i = b_src(i) - acc_i` after continuing over J's columns `k < i`, then
//! the panel rows' accumulators continue over J's columns. Backward by rows descending:
//! `x_i = (y_i - acc) * rpiv_i`, acc over the U entries of row i, t ascending (diagonal block,
//! then the U panel). Without swaps every chain is the chain of the sparse program of the same
//! sequence plus exact zero pairs (padding), so Tb0 equals T0 bitwise on finite data.
#![forbid(unsafe_code)]

use crate::bsym::BlockSym;
use crate::pattern::{Csr, Fnv, NONE};
use crate::{LuError, PivotParams, pivot_ok};

/// Counters of the last factorization.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BlockStats {
    /// Factorizations done (successful or not).
    pub factors: u64,
    /// Rows swapped by the pivot rule in the last factorization.
    pub swaps: u64,
    /// Pivots kept below `pivrel * cmax` in the last factorization.
    pub weak: u64,
}

/// The numeric plan and storage of a block program.
#[derive(Clone, Debug)]
pub(crate) struct BlockNum {
    pub sym: BlockSym,
    /// Values of supernode J: `vals[val_beg[J]..val_beg[J+1]]` = diagonal block (w x w,
    /// column-major), L panel (r x w, column-major), U panel (w x r, row-major).
    val_beg: Vec<u64>,
    /// Original entries of J: local offset and CSR index.
    a_beg: Vec<u64>,
    a_off: Vec<u32>,
    a_pidx: Vec<u32>,
    /// Updates of J: descendant K and the range `[ua, ub)` of K's row list inside J.
    up_beg: Vec<u64>,
    up_k: Vec<u32>,
    up_a: Vec<u32>,
    up_b: Vec<u32>,
    nnz: usize,
    pub vals: Vec<f64>,
    /// Swap partner per step (the step itself if none) of the last factorization.
    pub swp: Vec<u32>,
    /// IR row pivoted at each step (after the swaps).
    pub final_row: Vec<u32>,
    pub stats: BlockStats,
    /// The factor in `vals` is complete (last factorization succeeded).
    pub valid: bool,
    /// Tb1 panel width (columns per panel and k-block).
    pub nb: usize,
}

/// Tb1: panel rows per block of the descendant updates.
const PB: usize = 64;

/// Default Tb1 panel width.
pub(crate) const TB1_NB: usize = 64;

fn internal() -> LuError {
    LuError::InvalidPattern {
        row: u32::MAX,
        col: u32::MAX,
    }
}

impl BlockNum {
    /// Builds the numeric plan (value layout, scatter map, update lists) of `sym` for `csr`.
    /// Nothing per value is allocated before the G14b check of the caller.
    pub(crate) fn new(csr: &Csr, sym: BlockSym) -> Result<BlockNum, LuError> {
        let n = sym.n;
        let ns = sym.sn_beg.len() - 1;
        let mut sn_of = vec![0u32; n];
        for s in 0..ns {
            for j in sym.sn_beg[s]..sym.sn_beg[s + 1] {
                sn_of[j as usize] = s as u32;
            }
        }
        let mut val_beg = Vec::with_capacity(ns + 1);
        val_beg.push(0u64);
        for s in 0..ns {
            let w = (sym.sn_beg[s + 1] - sym.sn_beg[s]) as u64;
            let r = sym.rbeg[s + 1] - sym.rbeg[s];
            val_beg.push(val_beg[s] + w * w + 2 * w * r);
        }
        if val_beg[ns] != sym.size.entries {
            return Err(internal());
        }
        // scatter map of the original entries
        let mut rowpos = vec![NONE; n];
        let mut colpos = vec![NONE; n];
        for s in 0..n {
            rowpos[sym.piv_row[s] as usize] = s as u32;
            colpos[sym.piv_col[s] as usize] = s as u32;
        }
        let nnz = csr.nnz();
        let mut a_sn = vec![0u32; nnz];
        let mut a_loc = vec![0u32; nnz];
        for r in 0..n {
            let (cols, q0) = csr.row(r);
            for (k, &c) in cols.iter().enumerate() {
                let q = q0 as usize + k;
                let (i, j) = (rowpos[r] as usize, colpos[c as usize] as usize);
                let jn = sn_of[i.min(j)] as usize;
                let f = sym.sn_beg[jn] as usize;
                let l = sym.sn_beg[jn + 1] as usize - 1;
                let w = l - f + 1;
                let rows = &sym.rows[sym.rbeg[jn] as usize..sym.rbeg[jn + 1] as usize];
                let rr = rows.len();
                let off = if i <= l && j <= l {
                    (i - f) + (j - f) * w
                } else if i > l {
                    let t = rows.binary_search(&(i as u32)).map_err(|_| internal())?;
                    w * w + t + (j - f) * rr
                } else {
                    let t = rows.binary_search(&(j as u32)).map_err(|_| internal())?;
                    w * w + w * rr + (i - f) * rr + t
                };
                a_sn[q] = jn as u32;
                a_loc[q] = u32::try_from(off).map_err(|_| internal())?;
            }
        }
        let mut a_beg = vec![0u64; ns + 1];
        for &s in &a_sn {
            a_beg[s as usize + 1] += 1;
        }
        for s in 0..ns {
            a_beg[s + 1] += a_beg[s];
        }
        let mut fill: Vec<u64> = a_beg.clone();
        let mut a_off = vec![0u32; nnz];
        let mut a_pidx = vec![0u32; nnz];
        for q in 0..nnz {
            let s = a_sn[q] as usize;
            a_off[fill[s] as usize] = a_loc[q];
            a_pidx[fill[s] as usize] = q as u32;
            fill[s] += 1;
        }
        // update lists: K ascending into each J's bucket
        let mut ups: Vec<(u32, u32, u32, u32)> = Vec::new(); // (J, K, a, b)
        for k in 0..ns {
            let rows = &sym.rows[sym.rbeg[k] as usize..sym.rbeg[k + 1] as usize];
            let mut a = 0;
            while a < rows.len() {
                let jn = sn_of[rows[a] as usize] as usize;
                let last = sym.sn_beg[jn + 1];
                let mut b = a;
                while b < rows.len() && rows[b] < last {
                    b += 1;
                }
                ups.push((jn as u32, k as u32, a as u32, b as u32));
                a = b;
            }
        }
        let mut up_beg = vec![0u64; ns + 1];
        for u in &ups {
            up_beg[u.0 as usize + 1] += 1;
        }
        for s in 0..ns {
            up_beg[s + 1] += up_beg[s];
        }
        let mut fill = up_beg.clone();
        let m = ups.len();
        let (mut up_k, mut up_a, mut up_b) = (vec![0u32; m], vec![0u32; m], vec![0u32; m]);
        for u in &ups {
            let p = fill[u.0 as usize] as usize;
            up_k[p] = u.1;
            up_a[p] = u.2;
            up_b[p] = u.3;
            fill[u.0 as usize] += 1;
        }
        let final_row = sym.piv_row.clone();
        Ok(BlockNum {
            swp: (0..n as u32).collect(),
            final_row,
            vals: Vec::new(),
            sym,
            val_beg,
            a_beg,
            a_off,
            a_pidx,
            up_beg,
            up_k,
            up_a,
            up_b,
            nnz,
            stats: BlockStats::default(),
            valid: false,
            nb: TB1_NB,
        })
    }

    fn dims(&self, s: usize) -> (usize, usize, usize) {
        let f = self.sym.sn_beg[s] as usize;
        let w = self.sym.sn_beg[s + 1] as usize - f;
        let r = (self.sym.rbeg[s + 1] - self.sym.rbeg[s]) as usize;
        (f, w, r)
    }

    fn rows_of(&self, s: usize) -> &[u32] {
        &self.sym.rows[self.sym.rbeg[s] as usize..self.sym.rbeg[s + 1] as usize]
    }

    /// Factorization of the values `a` (one per CSR entry, row-major CSR order). Err(Pivot) at
    /// the first step whose pivot fails the rule or whose column produces a non-finite value.
    /// Executed by Tb1 ([`BlockNum::tb1`]); if Tb1 meets any failure the factorization is redone
    /// by Tb0, so the error, the counters and the swap state are Tb0's by construction.
    pub(crate) fn factor(&mut self, a: &[f64], prm: PivotParams) -> Result<(), LuError> {
        assert_eq!(
            a.len(),
            self.nnz,
            "block factor: one value per pattern entry"
        );
        self.stats.factors += 1;
        if self.tb1(a, prm) {
            return Ok(());
        }
        self.tb0(a, prm)
    }

    /// Tb0 factorization (the reference executor; tests compare Tb1 with it).
    #[cfg(test)]
    pub(crate) fn factor_tb0(&mut self, a: &[f64], prm: PivotParams) -> Result<(), LuError> {
        assert_eq!(
            a.len(),
            self.nnz,
            "block factor: one value per pattern entry"
        );
        self.stats.factors += 1;
        self.tb0(a, prm)
    }

    fn tb0(&mut self, a: &[f64], prm: PivotParams) -> Result<(), LuError> {
        self.stats.swaps = 0;
        self.stats.weak = 0;
        self.valid = false;
        let n = self.sym.n;
        let ns = self.sym.sn_beg.len() - 1;
        let total = self.val_beg[ns] as usize;
        if self.vals.len() != total {
            self.vals = vec![0.0; total];
        }
        let mut abuf: Vec<f64> = Vec::new();
        let mut map = vec![NONE; n];
        for s in 0..n {
            self.swp[s] = s as u32;
            self.final_row[s] = self.sym.piv_row[s];
        }
        for jn in 0..ns {
            let (f, w, r) = self.dims(jn);
            let (vb, ve) = (self.val_beg[jn] as usize, self.val_beg[jn + 1] as usize);
            let len = ve - vb;
            abuf.clear();
            abuf.resize(len, 0.0);
            for q in self.a_beg[jn] as usize..self.a_beg[jn + 1] as usize {
                abuf[self.a_off[q] as usize] = a[self.a_pidx[q] as usize];
            }
            let rows_j: Vec<u32> = self.rows_of(jn).to_vec();
            for (t, &st) in rows_j.iter().enumerate() {
                map[st as usize] = t as u32;
            }
            let (head, tail) = self.vals.split_at_mut(vb);
            let v = &mut tail[..len];
            v.fill(0.0);
            // 2. descendant updates
            for u in self.up_beg[jn] as usize..self.up_beg[jn + 1] as usize {
                let kn = self.up_k[u] as usize;
                let (ua, ub) = (self.up_a[u] as usize, self.up_b[u] as usize);
                let kf = self.sym.sn_beg[kn] as usize;
                let kw = self.sym.sn_beg[kn + 1] as usize - kf;
                let kr = (self.sym.rbeg[kn + 1] - self.sym.rbeg[kn]) as usize;
                let rows_k =
                    &self.sym.rows[self.sym.rbeg[kn] as usize..self.sym.rbeg[kn + 1] as usize];
                let kb = self.val_beg[kn] as usize;
                let lk = &head[kb + kw * kw..kb + kw * kw + kr * kw]; // r x w col-major
                let uk = &head[kb + kw * kw + kr * kw..kb + kw * kw + 2 * kr * kw]; // w x r row-major
                for pj in ua..ub {
                    let j = rows_k[pj] as usize - f;
                    for (pi, &si) in rows_k.iter().enumerate().skip(ua) {
                        let dst = if pi < ub {
                            (si as usize - f) + j * w
                        } else {
                            w * w + map[si as usize] as usize + j * r
                        };
                        let mut acc = v[dst];
                        for k in 0..kw {
                            acc = fs_libm::fma(lk[pi + k * kr], uk[k * kr + pj], acc);
                        }
                        v[dst] = acc;
                    }
                }
                for pi in ua..ub {
                    let i = rows_k[pi] as usize - f;
                    for (pj, &sj) in rows_k.iter().enumerate().skip(ub) {
                        let dst = w * w + w * r + i * r + map[sj as usize] as usize;
                        let mut acc = v[dst];
                        for k in 0..kw {
                            acc = fs_libm::fma(lk[pi + k * kr], uk[k * kr + pj], acc);
                        }
                        v[dst] = acc;
                    }
                }
            }
            // 3./4. internal Crout with the pivot rule
            let (d, rest) = v.split_at_mut(w * w);
            let (lp, up) = rest.split_at_mut(w * r);
            let (ad, arest) = abuf.split_at_mut(w * w);
            let (al, au) = arest.split_at_mut(w * r);
            let fail = |j: usize| LuError::Pivot {
                step: (f + j) as u32,
                col: self.sym.piv_col[f + j],
            };
            for j in 0..w {
                for i in 0..j {
                    let mut acc = d[i + j * w];
                    for k in 0..i {
                        acc = fs_libm::fma(d[i + k * w], d[k + j * w], acc);
                    }
                    let u = ad[i + j * w] - acc;
                    if !u.is_finite() {
                        return Err(fail(j));
                    }
                    d[i + j * w] = u;
                }
                let mut cmax = 0.0f64;
                let mut finite = true;
                for i in j..w {
                    let mut acc = d[i + j * w];
                    for k in 0..j {
                        acc = fs_libm::fma(d[i + k * w], d[k + j * w], acc);
                    }
                    let x = ad[i + j * w] - acc;
                    finite &= x.is_finite();
                    cmax = fs_spec::fmax(cmax, x.abs());
                    d[i + j * w] = x;
                }
                for t in 0..r {
                    let mut acc = lp[t + j * r];
                    for k in 0..j {
                        acc = fs_libm::fma(lp[t + k * r], d[k + j * w], acc);
                    }
                    let x = al[t + j * r] - acc;
                    finite &= x.is_finite();
                    cmax = fs_spec::fmax(cmax, x.abs());
                    lp[t + j * r] = x;
                }
                if !finite {
                    return Err(fail(j));
                }
                let vj = d[j + j * w];
                if !(pivot_ok(vj, prm.pivtol) && vj.abs() >= prm.pivrel * cmax) {
                    let mut p = j;
                    for i in j + 1..w {
                        if d[i + j * w].abs() > d[p + j * w].abs() {
                            p = i;
                        }
                    }
                    if p != j {
                        for c in 0..w {
                            d.swap(j + c * w, p + c * w);
                            ad.swap(j + c * w, p + c * w);
                        }
                        for t in 0..r {
                            up.swap(j * r + t, p * r + t);
                            au.swap(j * r + t, p * r + t);
                        }
                        self.swp[f + j] = (f + p) as u32;
                        self.final_row.swap(f + j, f + p);
                        self.stats.swaps += 1;
                    }
                }
                let piv = d[j + j * w];
                if !pivot_ok(piv, prm.pivtol) {
                    return Err(fail(j));
                }
                if piv.abs() < prm.pivrel * cmax {
                    self.stats.weak += 1;
                }
                let rp = 1.0 / piv;
                if !rp.is_finite() {
                    return Err(fail(j));
                }
                d[j + j * w] = rp;
                let mut finite = true;
                for i in j + 1..w {
                    let x = d[i + j * w] * rp;
                    finite &= x.is_finite();
                    d[i + j * w] = x;
                }
                for t in 0..r {
                    let x = lp[t + j * r] * rp;
                    finite &= x.is_finite();
                    lp[t + j * r] = x;
                }
                for t in 0..r {
                    let mut acc = up[j * r + t];
                    for k in 0..j {
                        acc = fs_libm::fma(d[j + k * w], up[k * r + t], acc);
                    }
                    let x = au[j * r + t] - acc;
                    finite &= x.is_finite();
                    up[j * r + t] = x;
                }
                if !finite {
                    return Err(fail(j));
                }
            }
            for &st in &rows_j {
                map[st as usize] = NONE;
            }
        }
        self.valid = true;
        Ok(())
    }

    /// Tb1 factorization: the Tb0 chains in blocked loop order (module header
    /// of `bkern`). Descendant updates are three tiled products per (K, J) with gathered
    /// accumulators; the internal Crout runs in panels of `nb` columns: (a) by k-blocks below the
    /// panel, the triangle of the U rows of the block, then the product into all rows below;
    /// (b) the panel's columns left-looking inside the panel with Tb0's pivot rule and row swaps
    /// (a swap moves a row's accumulated products together with its L row, so every chain still
    /// pairs the same factors in the same order); (c) the U-panel rows of the panel: the product
    /// over k < j0, then the triangle inside the panel. Returns false at the first failure of any
    /// Tb0 check (the caller then reruns Tb0); true = the factor is Tb0's bit for bit.
    fn tb1(&mut self, a: &[f64], prm: PivotParams) -> bool {
        use crate::bkern::gemm;
        let fma = fs_libm::fma;
        self.stats.swaps = 0;
        self.stats.weak = 0;
        self.valid = false;
        let n = self.sym.n;
        let ns = self.sym.sn_beg.len() - 1;
        let total = self.val_beg[ns] as usize;
        if self.vals.len() != total {
            self.vals = vec![0.0; total];
        }
        let nb = self.nb.max(1);
        let mut abuf: Vec<f64> = Vec::new();
        let mut map = vec![NONE; n];
        let (mut ro, mut co): (Vec<usize>, Vec<usize>) = (Vec::new(), Vec::new());
        let mut bp: Vec<f64> = Vec::new();
        let mut cur: Vec<usize> = Vec::new();
        for s in 0..n {
            self.swp[s] = s as u32;
            self.final_row[s] = self.sym.piv_row[s];
        }
        for jn in 0..ns {
            let (f, w, r) = self.dims(jn);
            let (vb, ve) = (self.val_beg[jn] as usize, self.val_beg[jn + 1] as usize);
            let len = ve - vb;
            abuf.clear();
            abuf.resize(len, 0.0);
            for q in self.a_beg[jn] as usize..self.a_beg[jn + 1] as usize {
                abuf[self.a_off[q] as usize] = a[self.a_pidx[q] as usize];
            }
            let rows_j = &self.sym.rows[self.sym.rbeg[jn] as usize..self.sym.rbeg[jn + 1] as usize];
            for (t, &st) in rows_j.iter().enumerate() {
                map[st as usize] = t as u32;
            }
            let (head, tail) = self.vals.split_at_mut(vb);
            let v = &mut tail[..len];
            v.fill(0.0);
            // descendant updates (Tb0 step 2), K ascending per entry: the diagonal block first,
            // then the L and U panels by blocks of PB panel rows (the block of J stays in cache
            // while every K contributes its rows in the block, K ascending)
            let (u0, u1) = (self.up_beg[jn] as usize, self.up_beg[jn + 1] as usize);
            let kdims = |u: usize| {
                let kn = self.up_k[u] as usize;
                let kf = self.sym.sn_beg[kn] as usize;
                let kw = self.sym.sn_beg[kn + 1] as usize - kf;
                let (rb, re) = (self.sym.rbeg[kn] as usize, self.sym.rbeg[kn + 1] as usize);
                let kb = self.val_beg[kn] as usize;
                (kw, re - rb, &self.sym.rows[rb..re], kb)
            };
            for u in u0..u1 {
                let (kw, kr, rows_k, kb) = kdims(u);
                let (ua, ub) = (self.up_a[u] as usize, self.up_b[u] as usize);
                let lk = &head[kb + kw * kw..kb + kw * kw + kr * kw]; // r x w col-major
                let uk = &head[kb + kw * kw + kr * kw..kb + kw * kw + 2 * kr * kw]; // w x r row-major
                ro.clear();
                ro.extend(rows_k[ua..ub].iter().map(|&s| s as usize - f));
                co.clear();
                co.extend(rows_k[ua..ub].iter().map(|&s| (s as usize - f) * w));
                gemm(v, &ro, &co, &lk[ua..], kr, &uk[ua..], kr, kw);
            }
            if r > 0 {
                cur.clear();
                cur.extend(self.up_b[u0..u1].iter().map(|&b| b as usize));
                let mut t0 = 0;
                while t0 < r {
                    let t1 = (t0 + PB).min(r);
                    for u in u0..u1 {
                        let (kw, kr, rows_k, kb) = kdims(u);
                        let (ua, ub) = (self.up_a[u] as usize, self.up_b[u] as usize);
                        let c0 = cur[u - u0];
                        let mut c1 = c0;
                        while c1 < kr && (map[rows_k[c1] as usize] as usize) < t1 {
                            c1 += 1;
                        }
                        if c1 == c0 {
                            continue;
                        }
                        cur[u - u0] = c1;
                        let lk = &head[kb + kw * kw..kb + kw * kw + kr * kw];
                        let uk = &head[kb + kw * kw + kr * kw..kb + kw * kw + 2 * kr * kw];
                        co.clear();
                        co.extend(rows_k[ua..ub].iter().map(|&s| (s as usize - f) * r));
                        // L panel: K's rows c0..c1, columns ua..ub
                        ro.clear();
                        ro.extend(
                            rows_k[c0..c1]
                                .iter()
                                .map(|&s| w * w + map[s as usize] as usize),
                        );
                        gemm(v, &ro, &co, &lk[c0..], kr, &uk[ua..], kr, kw);
                        // U panel (transposed): panel columns c0..c1 as rows, rows ua..ub as columns
                        ro.clear();
                        ro.extend(
                            rows_k[c0..c1]
                                .iter()
                                .map(|&s| w * w + w * r + map[s as usize] as usize),
                        );
                        gemm(v, &ro, &co, &uk[c0..], kr, &lk[ua..], kr, kw);
                    }
                    t0 = t1;
                }
            }
            // internal Crout (Tb0 steps 3/4) in panels
            let (d, rest) = v.split_at_mut(w * w);
            let (lp, up) = rest.split_at_mut(w * r);
            let (ad, arest) = abuf.split_at_mut(w * w);
            let (al, au) = arest.split_at_mut(w * r);
            let mut ok = true;
            let mut j0 = 0;
            while j0 < w {
                let j1 = (j0 + nb).min(w);
                let pn = j1 - j0;
                // (a) k-blocks left of the panel
                let mut k0 = 0;
                while k0 < j0 {
                    let k1 = (k0 + nb).min(j0);
                    for k in k0..k1 {
                        for j in j0..j1 {
                            let x = ad[k + j * w] - d[k + j * w];
                            ok &= x.is_finite();
                            d[k + j * w] = x;
                            for i in k + 1..k1 {
                                d[i + j * w] = fma(d[i + k * w], x, d[i + j * w]);
                            }
                        }
                    }
                    bp.clear();
                    for k in k0..k1 {
                        bp.extend((j0..j1).map(|j| d[k + j * w]));
                    }
                    let (dl, dr) = d.split_at_mut(j0 * w);
                    ro.clear();
                    ro.extend(k1..w);
                    co.clear();
                    co.extend((0..pn).map(|j| j * w));
                    gemm(dr, &ro, &co, &dl[k1 + k0 * w..], w, &bp, pn, k1 - k0);
                    if r > 0 {
                        let (ll, lr) = lp.split_at_mut(j0 * r);
                        ro.clear();
                        ro.extend(0..r);
                        co.clear();
                        co.extend((0..pn).map(|j| j * r));
                        gemm(lr, &ro, &co, &ll[k0 * r..], r, &bp, pn, k1 - k0);
                    }
                    k0 = k1;
                }
                // (b) the panel's columns
                for j in j0..j1 {
                    for k in j0..j {
                        let x = ad[k + j * w] - d[k + j * w];
                        ok &= x.is_finite();
                        d[k + j * w] = x;
                        for i in k + 1..w {
                            d[i + j * w] = fma(d[i + k * w], x, d[i + j * w]);
                        }
                        for t in 0..r {
                            lp[t + j * r] = fma(lp[t + k * r], x, lp[t + j * r]);
                        }
                    }
                    let mut cmax = 0.0f64;
                    for i in j..w {
                        let x = ad[i + j * w] - d[i + j * w];
                        ok &= x.is_finite();
                        cmax = fs_spec::fmax(cmax, x.abs());
                        d[i + j * w] = x;
                    }
                    for t in 0..r {
                        let x = al[t + j * r] - lp[t + j * r];
                        ok &= x.is_finite();
                        cmax = fs_spec::fmax(cmax, x.abs());
                        lp[t + j * r] = x;
                    }
                    if !ok {
                        return false;
                    }
                    let vj = d[j + j * w];
                    if !(pivot_ok(vj, prm.pivtol) && vj.abs() >= prm.pivrel * cmax) {
                        let mut p = j;
                        for i in j + 1..w {
                            if d[i + j * w].abs() > d[p + j * w].abs() {
                                p = i;
                            }
                        }
                        if p != j {
                            for c in 0..w {
                                d.swap(j + c * w, p + c * w);
                                ad.swap(j + c * w, p + c * w);
                            }
                            for t in 0..r {
                                up.swap(j * r + t, p * r + t);
                                au.swap(j * r + t, p * r + t);
                            }
                            self.swp[f + j] = (f + p) as u32;
                            self.final_row.swap(f + j, f + p);
                            self.stats.swaps += 1;
                        }
                    }
                    let piv = d[j + j * w];
                    if !pivot_ok(piv, prm.pivtol) {
                        return false;
                    }
                    if piv.abs() < prm.pivrel * cmax {
                        self.stats.weak += 1;
                    }
                    let rp = 1.0 / piv;
                    if !rp.is_finite() {
                        return false;
                    }
                    d[j + j * w] = rp;
                    for i in j + 1..w {
                        let x = d[i + j * w] * rp;
                        ok &= x.is_finite();
                        d[i + j * w] = x;
                    }
                    for t in 0..r {
                        let x = lp[t + j * r] * rp;
                        ok &= x.is_finite();
                        lp[t + j * r] = x;
                    }
                }
                // (c) U-panel rows of the panel
                if r > 0 {
                    if j0 > 0 {
                        bp.clear();
                        for k in 0..j0 {
                            bp.extend((j0..j1).map(|j| d[j + k * w]));
                        }
                        let (ul, ur) = up.split_at_mut(j0 * r);
                        ro.clear();
                        ro.extend(0..r);
                        co.clear();
                        co.extend((0..pn).map(|j| j * r));
                        gemm(ur, &ro, &co, ul, r, &bp, pn, j0);
                    }
                    for j in j0..j1 {
                        let (prev, cur) = up.split_at_mut(j * r);
                        let cur = &mut cur[..r];
                        for k in j0..j {
                            let l = d[j + k * w];
                            let pk = &prev[k * r..k * r + r];
                            for t in 0..r {
                                cur[t] = fma(l, pk[t], cur[t]);
                            }
                        }
                        for t in 0..r {
                            let x = au[j * r + t] - cur[t];
                            ok &= x.is_finite();
                            cur[t] = x;
                        }
                    }
                }
                if !ok {
                    return false;
                }
                j0 = j1;
            }
            for &st in rows_j {
                map[st as usize] = NONE;
            }
        }
        self.valid = true;
        true
    }

    /// Solve with the last successful factorization: `b` (IR row order) becomes x (IR column
    /// order). Tb1: Tb0's chains, the forward pass column-oriented (each row's accumulator
    /// continues over k ascending exactly as in Tb0; the panel rows' accumulators are gathered
    /// once per supernode), the backward pass with the panel's x gathered once per supernode.
    pub(crate) fn solve(&self, b: &mut [f64]) {
        assert!(self.valid, "block solve without a valid factorization");
        let fma = fs_libm::fma;
        let n = self.sym.n;
        let ns = self.sym.sn_beg.len() - 1;
        let mut acc = vec![0.0f64; n];
        let mut src: Vec<u32> = self.sym.piv_row.clone();
        let mut y = vec![0.0f64; n];
        let mut tmp: Vec<f64> = Vec::new();
        for jn in 0..ns {
            let (f, w, r) = self.dims(jn);
            let vb = self.val_beg[jn] as usize;
            let d = &self.vals[vb..vb + w * w];
            let lp = &self.vals[vb + w * w..vb + w * w + r * w];
            let rows = self.rows_of(jn);
            for j in 0..w {
                let p = self.swp[f + j] as usize;
                if p != f + j {
                    acc.swap(f + j, p);
                    src.swap(f + j, p);
                }
            }
            let aj = &mut acc[f..f + w];
            for k in 0..w {
                let yk = b[src[f + k] as usize] - aj[k];
                y[f + k] = yk;
                let col = &d[k * w..k * w + w];
                for i in k + 1..w {
                    aj[i] = fma(col[i], yk, aj[i]);
                }
            }
            if r > 0 {
                tmp.clear();
                tmp.extend(rows.iter().map(|&st| acc[st as usize]));
                for k in 0..w {
                    let yk = y[f + k];
                    let col = &lp[k * r..k * r + r];
                    for t in 0..r {
                        tmp[t] = fma(col[t], yk, tmp[t]);
                    }
                }
                for (t, &st) in rows.iter().enumerate() {
                    acc[st as usize] = tmp[t];
                }
            }
        }
        let mut x = vec![0.0f64; n];
        for jn in (0..ns).rev() {
            let (f, w, r) = self.dims(jn);
            let vb = self.val_beg[jn] as usize;
            let d = &self.vals[vb..vb + w * w];
            let up = &self.vals[vb + w * w + r * w..vb + w * w + 2 * r * w];
            let rows = self.rows_of(jn);
            tmp.clear();
            tmp.extend(rows.iter().map(|&st| x[st as usize]));
            for i in (0..w).rev() {
                let mut a = 0.0f64;
                for k in i + 1..w {
                    a = fma(d[i + k * w], x[f + k], a);
                }
                let ur = &up[i * r..i * r + r];
                for t in 0..r {
                    a = fma(ur[t], tmp[t], a);
                }
                x[f + i] = (y[f + i] - a) * d[i + i * w];
            }
        }
        for s in 0..n {
            b[self.sym.piv_col[s] as usize] = x[s];
        }
    }

    /// Transposed solve: `c` (IR column order) becomes z with `A^T z = c` (IR row order). The
    /// exact adjoint (reverse mode) of [`BlockNum::solve`]: its backward pass in reverse
    /// (supernodes and rows ascending), then its forward pass in reverse (supernodes and
    /// columns descending, each supernode's row swaps undone last). Fixed operation order, plain
    /// IEEE operations and `fs_libm::fma`: platform-independent bits.
    pub(crate) fn solve_transposed(&self, c: &mut [f64]) {
        assert!(self.valid, "block solve without a valid factorization");
        let fma = fs_libm::fma;
        let n = self.sym.n;
        let ns = self.sym.sn_beg.len() - 1;
        // the row read at each step after its supernode's swaps (later swaps never touch it)
        let mut src: Vec<u32> = self.sym.piv_row.clone();
        for jn in 0..ns {
            let (f, w, _) = self.dims(jn);
            for j in 0..w {
                let p = self.swp[f + j] as usize;
                if p != f + j {
                    src.swap(f + j, p);
                }
            }
        }
        let mut xb: Vec<f64> = (0..n).map(|s| c[self.sym.piv_col[s] as usize]).collect();
        let mut yb = vec![0.0f64; n];
        // adjoint of the backward pass: x[f+i] = (y[f+i] - a) * d_ii
        for jn in 0..ns {
            let (f, w, r) = self.dims(jn);
            let vb = self.val_beg[jn] as usize;
            let d = &self.vals[vb..vb + w * w];
            let up = &self.vals[vb + w * w + r * w..vb + w * w + 2 * r * w];
            let rows = self.rows_of(jn);
            for i in 0..w {
                let t0 = xb[f + i] * d[i + i * w];
                yb[f + i] = t0;
                let ab = -t0;
                for k in i + 1..w {
                    xb[f + k] = fma(d[i + k * w], ab, xb[f + k]);
                }
                let ur = &up[i * r..i * r + r];
                for (t, &st) in rows.iter().enumerate() {
                    xb[st as usize] = fma(ur[t], ab, xb[st as usize]);
                }
            }
        }
        // adjoint of the forward pass
        let mut accb = vec![0.0f64; n];
        for jn in (0..ns).rev() {
            let (f, w, r) = self.dims(jn);
            let vb = self.val_beg[jn] as usize;
            let d = &self.vals[vb..vb + w * w];
            let lp = &self.vals[vb + w * w..vb + w * w + r * w];
            let rows = self.rows_of(jn);
            if r > 0 {
                for k in 0..w {
                    let col = &lp[k * r..k * r + r];
                    let mut a = yb[f + k];
                    for (t, &st) in rows.iter().enumerate() {
                        a = fma(col[t], accb[st as usize], a);
                    }
                    yb[f + k] = a;
                }
            }
            for k in (0..w).rev() {
                let col = &d[k * w..k * w + w];
                let mut g = yb[f + k];
                for i in k + 1..w {
                    g = fma(col[i], accb[f + i], g);
                }
                c[src[f + k] as usize] = g;
                accb[f + k] = -g;
            }
            for j in (0..w).rev() {
                let p = self.swp[f + j] as usize;
                if p != f + j {
                    accb.swap(f + j, p);
                }
            }
        }
    }

    /// Tb0 solve (reference; tests compare [`BlockNum::solve`] with it).
    #[cfg(test)]
    pub(crate) fn solve_tb0(&self, b: &mut [f64]) {
        assert!(self.valid, "block solve without a valid factorization");
        let n = self.sym.n;
        let ns = self.sym.sn_beg.len() - 1;
        let mut acc = vec![0.0f64; n];
        let mut src: Vec<u32> = self.sym.piv_row.clone();
        let mut y = vec![0.0f64; n];
        for jn in 0..ns {
            let (f, w, r) = self.dims(jn);
            let vb = self.val_beg[jn] as usize;
            let d = &self.vals[vb..vb + w * w];
            let lp = &self.vals[vb + w * w..vb + w * w + r * w];
            let rows = self.rows_of(jn);
            for j in 0..w {
                let p = self.swp[f + j] as usize;
                if p != f + j {
                    acc.swap(f + j, p);
                    src.swap(f + j, p);
                }
            }
            for i in 0..w {
                let mut a = acc[f + i];
                for k in 0..i {
                    a = fs_libm::fma(d[i + k * w], y[f + k], a);
                }
                y[f + i] = b[src[f + i] as usize] - a;
            }
            for (t, &st) in rows.iter().enumerate() {
                let mut a = acc[st as usize];
                for k in 0..w {
                    a = fs_libm::fma(lp[t + k * r], y[f + k], a);
                }
                acc[st as usize] = a;
            }
        }
        let mut x = vec![0.0f64; n];
        for jn in (0..ns).rev() {
            let (f, w, r) = self.dims(jn);
            let vb = self.val_beg[jn] as usize;
            let d = &self.vals[vb..vb + w * w];
            let up = &self.vals[vb + w * w + r * w..vb + w * w + 2 * r * w];
            let rows = self.rows_of(jn);
            for i in (0..w).rev() {
                let mut a = 0.0f64;
                for k in i + 1..w {
                    a = fs_libm::fma(d[i + k * w], x[f + k], a);
                }
                for (t, &st) in rows.iter().enumerate() {
                    a = fs_libm::fma(up[i * r + t], x[st as usize], a);
                }
                x[f + i] = (y[f + i] - a) * d[i + i * w];
            }
        }
        for s in 0..n {
            b[self.sym.piv_col[s] as usize] = x[s];
        }
    }

    /// Factor value at step coordinates (i, j) of the final pivot sequence, if stored (diagonal:
    /// rpiv). An L entry of a descendant column of a swapped row is stored at the row's position
    /// before its supernode's swaps. Tests and tools.
    pub(crate) fn value_at(&self, i: usize, j: usize) -> Option<f64> {
        let ns = self.sym.sn_beg.len() - 1;
        let sn = |x: usize| self.sym.sn_beg[..ns].partition_point(|&b| b as usize <= x) - 1;
        let si = sn(i);
        let fi = self.sym.sn_beg[si] as usize;
        let i = if j < fi {
            // undo the swaps of i's supernode: position of the row before them
            let wi = self.sym.sn_beg[si + 1] as usize - fi;
            let mut perm: Vec<usize> = (fi..fi + wi).collect();
            for k in 0..wi {
                perm.swap(k, self.swp[fi + k] as usize - fi);
            }
            perm[i - fi]
        } else {
            i
        };
        let s = sn(i.min(j));
        let (f, w, r) = self.dims(s);
        let l = f + w - 1;
        let vb = self.val_beg[s] as usize;
        let rows = self.rows_of(s);
        let off = if i <= l && j <= l {
            (i - f) + (j - f) * w
        } else if i > l {
            w * w + rows.binary_search(&(i as u32)).ok()? + (j - f) * r
        } else {
            w * w + w * r + (i - f) * r + rows.binary_search(&(j as u32)).ok()?
        };
        Some(self.vals[vb + off])
    }

    /// FNV hash of the factor bits, the final rows and the swaps (determinism checks).
    pub(crate) fn hash(&self) -> u64 {
        let mut h = Fnv::new();
        for &x in &self.vals {
            let b = x.to_bits();
            h.u32(b as u32);
            h.u32((b >> 32) as u32);
        }
        for s in 0..self.sym.n {
            h.u32(self.final_row[s]);
            h.u32(self.swp[s]);
        }
        h.0
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use crate::mnagen::{self, MnaOpts, Rng};
    use crate::{BlockLu, Numeric, Pattern, PivotParams, Symbolic, Tier};

    /// Values per CSR entry of `blk` from (row, col, value) stamps (summed).
    pub(crate) fn csr_values(blk: &BlockLu, entries: &[(u32, u32, f64)]) -> Vec<f64> {
        let mut v = vec![0.0; blk.nnz()];
        for &(r, c, x) in entries {
            v[blk.index(r, c).expect("entry in pattern") as usize] += x;
        }
        v
    }

    /// max |A x - b| / (max|A| max|x| + max|b|).
    pub(crate) fn rel_residual(n: usize, entries: &[(u32, u32, f64)], x: &[f64], b: &[f64]) -> f64 {
        let mut r: Vec<f64> = b.iter().map(|v| -v).collect();
        let mut amax = 0.0f64;
        for &(i, j, a) in entries {
            r[i as usize] += a * x[j as usize];
            amax = fs_spec::fmax(amax, a.abs());
        }
        let m = |v: &[f64]| v.iter().fold(0.0f64, |a, x| fs_spec::fmax(a, x.abs()));
        let _ = n;
        m(&r) / (amax * m(x) + m(b))
    }

    /// An IBM-like two-layer power grid (synthetic, public): layer 0 wires along x, layer 1
    /// along y, vias = 0 V sources between the layers, pads = V sources to ground on layer 1,
    /// stub nodes tied to layer 1 only by a 0 V source and a capacitor (exact-0 diagonal at DC),
    /// capacitors to ground (value `cap`, structurally present also when 0), current loads.
    pub(crate) fn grid(
        nx: usize,
        ny: usize,
        stubs: usize,
        cap: f64,
        seed: u64,
    ) -> (usize, Vec<(u32, u32, f64)>, Vec<f64>) {
        let mut rng = Rng(seed);
        let nn = 2 * nx * ny + stubs;
        let id = |l: usize, x: usize, y: usize| (l * nx * ny + y * nx + x) as u32;
        let mut e: Vec<(u32, u32, f64)> = Vec::new();
        let res = |e: &mut Vec<(u32, u32, f64)>, a: u32, b: u32, g: f64| {
            e.extend_from_slice(&[(a, a, g), (b, b, g), (a, b, -g), (b, a, -g)]);
        };
        for y in 0..ny {
            for x in 0..nx {
                if x + 1 < nx {
                    res(&mut e, id(0, x, y), id(0, x + 1, y), rng.logu(1.0, 100.0));
                }
                if y + 1 < ny {
                    res(&mut e, id(1, x, y), id(1, x, y + 1), rng.logu(1.0, 100.0));
                }
            }
        }
        let mut vs: Vec<(u32, Option<u32>, f64)> = Vec::new(); // (a, b or ground, value)
        for y in 0..ny {
            for x in 0..nx {
                if (x + 2 * y) % 3 == 0 {
                    vs.push((id(0, x, y), Some(id(1, x, y)), 0.0));
                }
                if (x * 7 + y * 3) % 11 == 0 {
                    vs.push((id(1, x, y), None, 1.8));
                }
            }
        }
        for s in 0..stubs {
            let a = (2 * nx * ny + s) as u32;
            let b = id(1, rng.below(nx), rng.below(ny));
            vs.push((a, Some(b), 0.0));
            e.push((a, a, cap));
        }
        let n = nn + vs.len();
        let mut rhs = vec![0.0; n];
        for (k, &(a, b, val)) in vs.iter().enumerate() {
            let br = (nn + k) as u32;
            e.push((br, a, 1.0));
            e.push((a, br, 1.0));
            if let Some(b) = b {
                e.push((br, b, -1.0));
                e.push((b, br, -1.0));
            }
            rhs[br as usize] = val;
        }
        for v in 0..2 * nx * ny {
            if v % 2 == 0 {
                e.push((v as u32, v as u32, cap * rng.logu(0.5, 2.0)));
            }
            if v % 5 == 0 {
                rhs[v] = -1e-3 * rng.f();
            }
        }
        (n, e, rhs)
    }

    fn pattern_of(n: usize, e: &[(u32, u32, f64)]) -> Pattern {
        Pattern {
            n,
            entries: e.iter().map(|&(r, c, _)| (r, c)).collect(),
            nonlinear_row: vec![],
            nonlinear_col: vec![],
        }
    }

    fn dedup(e: &[(u32, u32, f64)]) -> Vec<(u32, u32, f64)> {
        let mut m = std::collections::BTreeMap::new();
        for &(r, c, x) in e {
            *m.entry((r, c)).or_insert(0.0) += x;
        }
        m.into_iter().map(|((r, c), x)| (r, c, x)).collect()
    }

    const NOREL: PivotParams = PivotParams {
        pivtol: 1e-13,
        pivrel: 0.0,
    };

    /// (n, stamps, rhs, branch flags)
    type Case = (usize, Vec<(u32, u32, f64)>, Vec<f64>, Vec<bool>);

    /// Passive RLV circuits (conductances over 9 decades, V sources with and without series
    /// resistance, inductors, gmin): the class the block path is built for.
    fn passive(nodes: usize) -> MnaOpts {
        MnaOpts {
            vcvs: 0,
            vccs: 0,
            diodes: 0,
            bcur: 0,
            bvolt: 0,
            gmin_ctrl: 0,
            ..MnaOpts::mixed(nodes)
        }
    }

    /// Test matrices: mixed MNA, passive RLV, grids with shorts at DC and in transient.
    fn cases() -> Vec<(&'static str, Case)> {
        let mut v: Vec<(&'static str, Case)> = Vec::new();
        for seed in 0..30u64 {
            let nodes = 20 + (seed as usize * 37) % 400;
            // mnagen numbers the branch unknowns after all nodes (incl. the gmin-only ones)
            let o = MnaOpts::mixed(nodes);
            let m = mnagen::mna(&o, seed);
            let br = (0..m.n).map(|x| x >= o.nodes + o.gmin_ctrl).collect();
            v.push(("mixed", (m.n, m.entries, m.rhs, br)));
            let o = passive(nodes);
            let m = mnagen::mna(&o, 500 + seed);
            let br = (0..m.n).map(|x| x >= o.nodes + o.gmin_ctrl).collect();
            v.push(("passive", (m.n, m.entries, m.rhs, br)));
        }
        for seed in 0..10u64 {
            let (nx, ny) = (6 + seed as usize * 3, 5 + seed as usize * 2);
            let cap = if seed % 2 == 0 { 0.0 } else { 1e-3 };
            let (n, e, rhs) = grid(nx, ny, 2 + seed as usize, cap, 40 + seed);
            let br = (0..n)
                .map(|x| x >= 2 * nx * ny + 2 + seed as usize)
                .collect();
            v.push(("grid", (n, e, rhs, br)));
        }
        v
    }

    /// Tb0 equals the sparse T0 of its final pivot sequence bit for bit (factor values and
    /// solution): the block chains are the sparse chains plus exact-zero padding pairs, and a
    /// row swap inside a supernode only renames positions (with and without swaps).
    #[test]
    fn tb0_equals_t0_on_the_final_sequence() {
        let (mut compared, mut with_swaps) = (0, 0);
        for prm in [NOREL, PivotParams::DEFAULT] {
            for (kind, (n, e, rhs, br)) in cases() {
                let p = pattern_of(n, &e);
                let mut blk = BlockLu::analyze_branches(&p, &br).unwrap();
                let v = csr_values(&blk, &e);
                if blk.factor(&v, prm).is_err() {
                    continue;
                }
                let seq = blk.pivot_sequence();
                let sym = Symbolic::analyze_with_sequence(&p, &seq, n).unwrap();
                let mut num = Numeric::new(&sym, Tier::Ref);
                let mut sv = vec![0.0; sym.n_slots()];
                for &(r, c, x) in &e {
                    sv[sym.slot(r, c).unwrap() as usize] += x;
                }
                if num.factor(&sv, NOREL).is_err() {
                    panic!("{kind} n {n}: sparse T0 fails where Tb0 passes");
                }
                for (i, j, x) in num.factor_entries() {
                    let y = blk
                        .value_at(i as usize, j as usize)
                        .expect("sparse entry stored in block");
                    assert_eq!(
                        x.to_bits(),
                        y.to_bits(),
                        "{kind} n {n} entry ({i},{j}) {x} vs {y}"
                    );
                }
                let mut b1 = rhs.clone();
                let mut b2 = rhs.clone();
                num.solve(&mut b1);
                blk.solve(&mut b2);
                for k in 0..n {
                    assert_eq!(b1[k].to_bits(), b2[k].to_bits(), "{kind} n {n} x[{k}]");
                }
                compared += 1;
                with_swaps += (blk.stats().swaps > 0) as usize;
            }
        }
        eprintln!("T0 equality: {compared} cases, {with_swaps} with swaps");
        assert!(
            compared >= 100 && with_swaps >= 10,
            "compared {compared} with swaps {with_swaps}"
        );
    }

    /// Default thresholds: passive RLV circuits and grids always factor, to a small residual
    /// close to the sparse engine's, deterministically. Mixed MNA matrices (controlled sources,
    /// diodes over many decades) either solve to a small residual or fail with a pivot error
    /// (the engine then declines loudly); never a silent bad factor.
    #[test]
    fn tb0_solves_or_fails_loudly() {
        let (mut ok, mut swaps, mut weak, mut fails, mut singular) = (0, 0u64, 0u64, 0, 0);
        let (mut worst, mut worst_ratio) = (0.0f64, 0.0f64);
        for (kind, (n, e, rhs, br)) in cases() {
            let p = pattern_of(n, &e);
            let mut blk = BlockLu::analyze_branches(&p, &br).unwrap();
            let v = csr_values(&blk, &e);
            match blk.factor(&v, PivotParams::DEFAULT) {
                Ok(()) => {}
                Err(crate::LuError::Pivot { .. }) if kind == "mixed" => {
                    fails += 1;
                    continue;
                }
                Err(x) => {
                    // only a matrix the sparse engine also finds singular may fail here
                    let sym = Symbolic::analyze(&p).unwrap();
                    let mut num = Numeric::new(&sym, Tier::Ref);
                    let mut sv = vec![0.0; sym.n_slots()];
                    for &(r, c, a) in &e {
                        sv[sym.slot(r, c).unwrap() as usize] += a;
                    }
                    let rs = num.reorder(&sv, PivotParams::DEFAULT);
                    assert!(
                        matches!(rs, Err(crate::LuError::Singular { .. })),
                        "{kind} n {n}: block {x:?}, sparse engine {rs:?}"
                    );
                    singular += 1;
                    continue;
                }
            }
            swaps += blk.stats().swaps;
            weak += blk.stats().weak;
            let h = blk.factor_hash();
            let mut x = rhs.clone();
            blk.solve(&mut x);
            let e = dedup(&e);
            let res = rel_residual(n, &e, &x, &rhs);
            assert!(res < 1e-9, "{kind} n {n}: residual {res:e}");
            let sym = Symbolic::analyze(&p).unwrap();
            let mut num = Numeric::new(&sym, Tier::Ref);
            let mut sv = vec![0.0; sym.n_slots()];
            for &(r, c, a) in &e {
                sv[sym.slot(r, c).unwrap() as usize] = a;
            }
            num.reorder(&sv, PivotParams::DEFAULT).unwrap();
            let mut xs = rhs.clone();
            num.solve(&mut xs);
            let res_s = rel_residual(n, &e, &xs, &rhs);
            if kind != "mixed" {
                assert!(
                    res < 1e-12,
                    "{kind} n {n}: residual {res:e} (sparse {res_s:e})"
                );
            }
            worst = fs_spec::fmax(worst, res);
            worst_ratio = fs_spec::fmax(worst_ratio, res / fs_spec::fmax(res_s, 1e-18));
            blk.factor(&v, PivotParams::DEFAULT).unwrap();
            assert_eq!(h, blk.factor_hash(), "{kind} n {n}: repeat");
            ok += 1;
        }
        eprintln!(
            "solve: ok {ok} mixed fails {fails} singular (both engines) {singular} swaps {swaps} weak {weak} worst residual {worst:.1e} worst ratio to sparse {worst_ratio:.1e}"
        );
        assert!(ok >= 40, "ok {ok}");
    }

    /// Power grid with 0 V vias and stubs, at DC (capacitors exact 0) and in transient.
    #[test]
    fn tb0_solves_grid_with_shorts() {
        for (case, &(nx, ny, stubs, cap)) in [
            (12, 10, 6, 0.0),
            (12, 10, 6, 1e-3),
            (30, 25, 20, 0.0),
            (30, 25, 20, 2e-2),
        ]
        .iter()
        .enumerate()
        {
            let (n, e, rhs) = grid(nx, ny, stubs, cap, 5 + case as u64);
            let p = pattern_of(n, &e);
            let mut blk = BlockLu::analyze(&p).unwrap();
            let v = csr_values(&blk, &e);
            let r = blk.factor(&v, PivotParams::DEFAULT);
            eprintln!(
                "grid case {case} n {n}: {r:?} swaps {} weak {}",
                blk.stats().swaps,
                blk.stats().weak
            );
            r.unwrap();
            let mut x = rhs.clone();
            blk.solve(&mut x);
            let res = rel_residual(n, &dedup(&e), &x, &rhs);
            assert!(res < 1e-12, "grid case {case}: residual {res:e}");
        }
    }

    /// Platform identity: the factor and solution bits of a fixed grid and MNA set hash to a
    /// golden value on every host (x86-64 and aarch64).
    #[test]
    fn block_golden_hash() {
        let mut h = crate::pattern::Fnv::new();
        let mut add = |blk: &BlockLu, x: &[f64]| {
            let fh = blk.factor_hash();
            h.u32(fh as u32);
            h.u32((fh >> 32) as u32);
            for v in x {
                h.u32(v.to_bits() as u32);
                h.u32((v.to_bits() >> 32) as u32);
            }
        };
        for (nx, ny, st, cap) in [(30, 25, 20, 0.0), (40, 30, 9, 1e-3)] {
            let (n, e, rhs) = grid(nx, ny, st, cap, 77);
            let mut blk = BlockLu::analyze(&pattern_of(n, &e)).unwrap();
            blk.factor(&csr_values(&blk, &e), PivotParams::DEFAULT)
                .unwrap();
            let mut x = rhs.clone();
            blk.solve(&mut x);
            add(&blk, &x);
        }
        for seed in 0..6u64 {
            let m = mnagen::mna(&MnaOpts::mixed(300), 900 + seed);
            let mut blk = BlockLu::analyze(&m.pattern_all_l()).unwrap();
            if blk
                .factor(&csr_values(&blk, &m.entries), PivotParams::DEFAULT)
                .is_ok()
            {
                let mut x = m.rhs.clone();
                blk.solve(&mut x);
                add(&blk, &x);
            }
        }
        eprintln!("block golden hash {}", h.0);
        // the block order is the better of ND and AMD (bsym item 3), new value
        assert_eq!(h.0, 15276468242855439407, "block golden hash");
    }

    /// `solve_transposed` solves `A^T z = c` (residual against the transposed entries) on grids
    /// with shorts, dense matrices with many swaps and MNA matrices, and is the adjoint of
    /// `solve` (`<A^-1 u, v> = <u, A^-T v>` to roundoff) (error bound, G17).
    #[test]
    fn solve_transposed_is_the_adjoint() {
        type Case = (usize, Vec<(u32, u32, f64)>);
        let mut cases: Vec<Case> = Vec::new();
        for (nx, ny, st, cap) in [(12, 10, 6, 0.0), (30, 25, 20, 2e-2)] {
            let (n, e, _) = grid(nx, ny, st, cap, 3);
            cases.push((n, e));
        }
        for seed in 0..6u64 {
            let (n, e, _, _) = dense(12 + 7 * seed as usize, 40 + seed);
            cases.push((n, e));
        }
        for seed in 0..4u64 {
            let m = mnagen::mna(&MnaOpts::mixed(60), 300 + seed);
            cases.push((m.n, m.entries));
        }
        let mut tested = 0;
        for (k, (n, e)) in cases.into_iter().enumerate() {
            let mut blk = BlockLu::analyze(&pattern_of(n, &e)).unwrap();
            if blk
                .factor(&csr_values(&blk, &e), PivotParams::DEFAULT)
                .is_err()
            {
                continue;
            }
            tested += 1;
            let mut rng = Rng(7 + k as u64);
            let c: Vec<f64> = (0..n).map(|_| rng.f() - 0.5).collect();
            let u: Vec<f64> = (0..n).map(|_| rng.f() - 0.5).collect();
            let mut z = c.clone();
            blk.solve_transposed(&mut z);
            let et: Vec<(u32, u32, f64)> = dedup(&e).iter().map(|&(i, j, a)| (j, i, a)).collect();
            let res = rel_residual(n, &et, &z, &c);
            assert!(res < 1e-11, "case {k} n {n}: transposed residual {res:e}");
            let mut x = u.clone();
            blk.solve(&mut x);
            let (l, r): (f64, f64) = (
                x.iter().zip(&c).map(|(a, b)| a * b).sum(),
                u.iter().zip(&z).map(|(a, b)| a * b).sum(),
            );
            let s: f64 = x.iter().zip(&c).map(|(a, b)| (a * b).abs()).sum();
            assert!(
                (l - r).abs() <= 1e-10 * s,
                "case {k}: <A^-1 u, c> {l:e} vs {r:e}"
            );
        }
        assert!(tested >= 8, "tested {tested}");
    }

    /// Dense random matrices (one large supernode, many swaps with weak diagonals).
    fn dense(n: usize, seed: u64) -> Case {
        let mut rng = Rng(seed);
        let mut e = Vec::new();
        for i in 0..n as u32 {
            for j in 0..n as u32 {
                let x = rng.f() - 0.5;
                let x = if i == j && rng.below(4) == 0 {
                    x * 1e-9
                } else {
                    x
                };
                e.push((i, j, x));
            }
        }
        let rhs = (0..n).map(|_| rng.f()).collect();
        (n, e, rhs, vec![])
    }

    fn same_state(a: &super::BlockNum, b: &super::BlockNum) -> bool {
        a.vals.len() == b.vals.len()
            && a.vals
                .iter()
                .zip(&b.vals)
                .all(|(x, y)| x.to_bits() == y.to_bits())
            && a.swp == b.swp
            && a.final_row == b.final_row
            && a.stats.swaps == b.stats.swaps
            && a.stats.weak == b.stats.weak
    }

    /// Tb1 == Tb0 bit for bit (factor values, swaps, final rows, counters) for every panel
    /// width; Tb1 succeeds exactly where Tb0 does; `factor` (Tb1 with Tb0 fallback) returns
    /// Tb0's result and state also on failures.
    #[test]
    fn tb1_equals_tb0_bitwise() {
        let mut cs = cases();
        for seed in 0..6u64 {
            cs.push(("dense", dense(20 + 31 * seed as usize, 900 + seed)));
        }
        for (k, &(nx, ny, st, cap)) in [(40, 30, 9, 1e-3), (30, 25, 20, 0.0)].iter().enumerate() {
            let (n, e, rhs) = grid(nx, ny, st, cap, 70 + k as u64);
            let br = (0..n).map(|x| x >= 2 * nx * ny + st).collect();
            cs.push(("grid-big", (n, e, rhs, br)));
        }
        let (mut ok, mut fail, mut swaps) = (0, 0, 0);
        for prm in [NOREL, PivotParams::DEFAULT] {
            for (kind, (n, e, rhs, br)) in &cs {
                let p = pattern_of(*n, e);
                let blk = BlockLu::analyze_branches(&p, br).unwrap();
                let v = csr_values(&blk, e);
                let mut r0 = blk.clone();
                let res0 = r0.num.factor_tb0(&v, prm);
                for nb in [1, 2, 3, 7, 64] {
                    let mut r1 = blk.clone();
                    r1.num.nb = nb;
                    let t1 = r1.num.tb1(&v, prm);
                    assert_eq!(
                        t1,
                        res0.is_ok(),
                        "{kind} n {n} nb {nb}: Tb1 ok {t1} vs Tb0 {res0:?}"
                    );
                    if t1 {
                        assert!(
                            same_state(&r0.num, &r1.num),
                            "{kind} n {n} nb {nb}: Tb1 != Tb0"
                        );
                        let mut x0 = rhs.clone();
                        let mut x1 = rhs.clone();
                        r0.num.solve_tb0(&mut x0);
                        r1.num.solve(&mut x1);
                        assert!(
                            x0.iter().zip(&x1).all(|(a, b)| a.to_bits() == b.to_bits()),
                            "{kind} n {n}: Tb1 solve != Tb0"
                        );
                    }
                    let mut r2 = blk.clone();
                    r2.num.nb = nb;
                    assert_eq!(r2.num.factor(&v, prm), res0, "{kind} n {n} nb {nb}");
                    assert!(
                        same_state(&r0.num, &r2.num),
                        "{kind} n {n} nb {nb}: factor state"
                    );
                    assert_eq!(r2.num.valid, r0.num.valid);
                }
                match res0 {
                    Ok(()) => {
                        ok += 1;
                        swaps += (r0.num.stats.swaps > 0) as usize;
                    }
                    Err(_) => fail += 1,
                }
            }
        }
        eprintln!("Tb1 == Tb0: {ok} ok ({swaps} with swaps), {fail} failing");
        assert!(
            ok >= 100 && swaps >= 10 && fail >= 10,
            "ok {ok} swaps {swaps} fail {fail}"
        );
    }

    /// Timing of Tb0 vs Tb1 on a large grid (manual: `BLK_NX=.. BLK_NY=.. cargo test --release
    /// -p fs-lu tb1_bench -- --ignored --nocapture`; BLK_TB0=0 skips Tb0).
    #[test]
    #[ignore]
    fn tb1_bench() {
        let env = |k: &str, d: usize| {
            std::env::var(k)
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(d)
        };
        let (nx, ny, reps) = (env("BLK_NX", 300), env("BLK_NY", 300), env("BLK_REPS", 2));
        let st = nx * ny / 50;
        let (n, e, rhs) = grid(nx, ny, st, 1e-3, 5);
        let br: Vec<bool> = (0..n).map(|x| x >= 2 * nx * ny + st).collect();
        let t = std::time::Instant::now();
        let blk = BlockLu::analyze_branches(&pattern_of(n, &e), &br).unwrap();
        let z = blk.size();
        let sn = blk.supernodes();
        let wmax = sn.iter().map(|s| s.0).max().unwrap_or(0);
        eprintln!(
            "grid {nx}x{ny}: n {n} fma {:.3e} entries {:.3e} supernodes {} wmax {wmax} analyze {:.2} s",
            z.fma as f64,
            z.entries as f64,
            sn.len(),
            t.elapsed().as_secs_f64()
        );
        let v = csr_values(&blk, &e);
        let mut b0 = blk.clone();
        if env("BLK_TB0", 1) == 1 {
            let t = std::time::Instant::now();
            b0.num.factor_tb0(&v, PivotParams::DEFAULT).unwrap();
            let s = t.elapsed().as_secs_f64();
            eprintln!("Tb0 factor {s:.3} s ({:.2} Gfma/s)", z.fma as f64 / s / 1e9);
        }
        let mut b1 = blk.clone();
        for nb in [env("BLK_NB", 64)] {
            b1.num.nb = nb;
            for _ in 0..reps {
                let t = std::time::Instant::now();
                assert!(b1.num.tb1(&v, PivotParams::DEFAULT));
                let s = t.elapsed().as_secs_f64();
                eprintln!(
                    "Tb1 nb {nb} factor {s:.3} s ({:.2} Gfma/s)",
                    z.fma as f64 / s / 1e9
                );
            }
        }
        if !b0.num.vals.is_empty() {
            assert!(same_state(&b0.num, &b1.num), "Tb1 != Tb0");
            eprintln!("Tb1 == Tb0 bitwise");
        }
        let t = std::time::Instant::now();
        let mut x = rhs.clone();
        b1.num.solve_tb0(&mut x);
        eprintln!("solve Tb0 {:.3} s", t.elapsed().as_secs_f64());
        let t = std::time::Instant::now();
        let mut x1 = rhs.clone();
        b1.num.solve(&mut x1);
        eprintln!("solve Tb1 {:.3} s", t.elapsed().as_secs_f64());
        assert!(x.iter().zip(&x1).all(|(a, b)| a.to_bits() == b.to_bits()));
    }
}

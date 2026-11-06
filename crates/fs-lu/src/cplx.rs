//! Complex LU for the small-signal analyses (`.ac`).
//!
//! Same structure and rules as the real factorization, in the complex spec
//! arithmetic of [`crate::scalar`]:
//! - values in the real matrix's **slot order** (the [`Symbolic`] of the circuit; the complex
//!   matrix `G + jwC` has the same structure);
//! - [`ComplexLu::reorder`]: the numeric ordering engine (static order with the pivot tests,
//!   Markowitz fallback from the first failing static pivot), generic over the scalar, with
//!   the magnitude `|re| + |im|` in the tests; T0 ([`Tier::Ref`]) orders with the reference
//!   engine, T1 with the fast one (identical picks, compared by check mode);
//! - [`ComplexLu::factor`]: left-looking factorization of the current program with the absolute
//!   pivot test only; a failure reports the step and the caller reorders (as the transient does
//!   at a pivot failure);
//! - [`ComplexLu::solve`]: forward and backward substitution.
//!
//! T0 ([`Tier::Ref`]) runs the literal executor below (written like `t0.rs`, no unsafe, no
//! skipping). T1 runs the same program compiled into sequential record streams
//! (`cplx_tape.rs`): the identical operation sequence without the index chasing (the AC solve
//! runs once per frequency, `.ac dec 20000` means 10^5 factorizations of the same structure).
//! The ordering engines and the executors differ per tier and are compared by every T0/T1
//! comparison.
#![forbid(unsafe_code)]

use std::sync::Arc;

use crate::cplx_tape::{CLanes, CTape};
use crate::pattern::NONE;
use crate::pivot_ok;
use crate::program::Program;
use crate::scalar::{C64, Scalar};
use crate::{LuError, PivotParams, ReorderInfo, Symbolic, Tier, order};

/// Systems per [`ComplexLu::factor_solve_lanes`] call (T1). Every lane is exactly the one-system
/// arithmetic, so the count only sets speed, never results: 16 on aarch64 (the
/// factor and substitution chains are latency-bound; rlc_ladder_ac on the M4, quiet best of 5:
/// 4 lanes 4.108 s, 8 lanes 2.768 s, 16 lanes 2.577 s), 4 elsewhere (8 was slower on Zen 2,
/// whose 512 KB L2 no longer holds the lane factors).
#[cfg(target_arch = "aarch64")]
pub const AC_LANES: usize = 16;
/// Systems per [`ComplexLu::factor_solve_lanes`] call (T1); see the aarch64 definition.
#[cfg(not(target_arch = "aarch64"))]
pub const AC_LANES: usize = 4;

/// The lane count the G14 tape budget assumes on every platform: the largest [`AC_LANES`] of
/// any target, so the budget decision (and its diagnostic) is the same everywhere and the
/// estimate stays an upper bound of the lane memory.
pub const G14_AC_LANES: usize = 16;
const _: () = assert!(AC_LANES <= G14_AC_LANES);

/// Short-sweep gate: a sweep of at most this many points runs T1 without the
/// compiled tape (the literal executor, bitwise the same results): compiling costs more than it
/// saves there. Measured on the M4.
pub const AC_TAPE_MIN_POINTS: usize = 32;

/// G14: the compiled complex LU did not fit the budget, the literal executor
/// ran instead (same results, slower). The first such program; `programs` counts them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TapeOver {
    /// Factor multiply-adds of the program.
    pub fma: u64,
    /// Estimated tape and lane-buffer memory (bytes).
    pub tape_bytes: u64,
    /// The multiply-add budget in force (`.options fs_lumaxfma`).
    pub budget: u64,
    pub programs: u64,
}

/// Complex numeric factorization state (one per engine and AC run).
pub struct ComplexLu {
    sym: Symbolic,
    tier: Tier,
    prog: Arc<Program>,
    /// The program the tape decision was made for (at the first factorization with it) and
    /// its compilation: T1 within the G14 budget only (T0 runs the budget test too, so both
    /// tiers report the same [`TapeOver`]).
    tape: Option<(Arc<Program>, Option<Arc<CTape>>)>,
    /// Not switched off by [`ComplexLu::set_sweep_points`] (short sweep).
    want_tape: bool,
    tape_over: Option<TapeOver>,
    lu: Vec<C64>,
    y: Vec<C64>,
    x: Vec<C64>,
    /// T1 lanes: factors (`lub[e]` holds entry e of every lane), substitution scratch.
    lub: Vec<CLanes<AC_LANES>>,
    yb: Vec<CLanes<AC_LANES>>,
    xb: Vec<CLanes<AC_LANES>>,
    /// Deferred state: `Some(l)` when the current factors are lane l of
    /// `lub` and `lu` is stale (copied on the next single-system solve).
    lu_lane: Option<usize>,
    factored: bool,
    last: ReorderInfo,
    reorders: u64,
    fallbacks: u64,
    /// The value-aware static sequence (branch pivot rule), as in [`crate::Numeric`];
    /// `None`: the structural S1 sequence.
    s1v: Option<order::StaticSeq>,
}

impl ComplexLu {
    pub fn new(sym: &Symbolic, tier: Tier) -> ComplexLu {
        let prog = sym.inner.s1().0.clone();
        let n = prog.n;
        ComplexLu {
            sym: sym.clone(),
            tier,
            tape: None,
            want_tape: true,
            tape_over: None,
            lu: vec![C64::ZERO; prog.nent],
            prog,
            y: vec![C64::ZERO; n],
            x: vec![C64::ZERO; n],
            lub: Vec::new(),
            yb: Vec::new(),
            xb: Vec::new(),
            lu_lane: None,
            factored: false,
            last: ReorderInfo::default(),
            reorders: 0,
            fallbacks: 0,
            s1v: None,
        }
    }

    /// The number of systems the caller will solve (sweep points): at most
    /// [`AC_TAPE_MIN_POINTS`] switches the tape off for this factorization state (T1 then runs
    /// the literal executor, bitwise the same results).
    pub fn set_sweep_points(&mut self, points: usize) {
        if points <= AC_TAPE_MIN_POINTS {
            self.want_tape = false;
            self.tape = None;
        }
    }

    /// G14: the programs whose tape did not fit the budget (none: `None`).
    pub fn tape_over(&self) -> Option<TapeOver> {
        self.tape_over
    }

    /// The tape decision for the current program, once per program: the G14 budget test (the
    /// program's multiply-adds plus the tape and lane memory in multiply-add equivalents of
    /// `G14_BYTES_PER_FMA` bytes), then on T1 the compilation.
    fn sync_tape(&mut self) {
        if !self.want_tape || matches!(&self.tape, Some((p, _)) if Arc::ptr_eq(p, &self.prog)) {
            return;
        }
        let fma = self.prog.pl.len() as u64;
        let bytes = CTape::estimate_bytes(&self.prog, G14_AC_LANES);
        let budget = self.sym.inner.max_fma.min(fs_spec::guards::G14_LU_FMA_CAP);
        let need = fma.saturating_add(bytes.div_ceil(fs_spec::guards::G14_BYTES_PER_FMA));
        let t = if need > budget {
            let o = self.tape_over.get_or_insert(TapeOver {
                fma,
                tape_bytes: bytes,
                budget,
                programs: 0,
            });
            o.programs += 1;
            None
        } else if self.tier == Tier::Tape {
            Some(self.sym.inner.ctape(&self.prog, self.sym.n_slots()))
        } else {
            None
        };
        self.tape = Some((self.prog.clone(), t));
    }

    /// Numeric ordering on `values` (slot order) and factorization; see the module docs.
    pub fn reorder(&mut self, values: &[C64], prm: PivotParams) -> Result<(), LuError> {
        assert!(
            values.len() == self.sym.n_slots(),
            "values.len() != n_slots"
        );
        self.reorders += 1;
        self.factored = false;
        self.lu_lane = None;
        let si = self.sym.inner.clone();
        let a_of = |pidx: u32| values[si.slot_of_pidx[pidx as usize] as usize];
        let eo = order::EngineOpts {
            singleton_exempt: true,
            no_diag_pref: true,
            reference: self.tier == Tier::Ref,
            ..Default::default()
        };
        // branch pivot rule, as in `Numeric::reorder` (magnitudes `|re| + |im|`)
        if si.md && crate::numeric::branch_rule_on() {
            let mag = |pidx: u32| a_of(pidx).mag();
            let s = self.s1v.as_ref().unwrap_or(&si.st);
            if order::branch_risk(&si.csr, &s.piv_row, &s.piv_col, &mag) > 0 {
                let b = Some(crate::program::Budget::pair_only(si.max_fma).total());
                self.s1v = order::branch_sequence(&si.csr, &si.nlrow, &si.nlcol, &si.st, &mag, b)
                    .map(|(s, _)| s);
            }
        }
        let s1v = self.s1v.clone();
        let st = s1v.as_ref().unwrap_or(&si.st);
        let no = order::order_numeric(&si.csr, &si.nlrow, &si.nlcol, st, &a_of, prm, eo)?;
        let n = si.csr.n;
        if no.static_steps < n {
            self.fallbacks += 1;
        }
        let is_static = s1v.is_none()
            && no.p == si.st.p
            && no.piv_row == si.st.piv_row
            && no.piv_col == si.st.piv_col;
        if is_static {
            self.prog = si.s1().0.clone();
        } else if !(self.prog.p == no.p
            && self.prog.piv_row == no.piv_row
            && self.prog.piv_col == no.piv_col)
        {
            self.prog = si.program(
                &no.piv_row,
                &no.piv_col,
                no.p,
                crate::program::Budget::pair_only(si.max_fma),
            )?;
        }
        self.refuse_loop()?;
        self.sync_tape();
        self.lu.clear();
        self.lu.resize(self.prog.nent, C64::ZERO);
        self.last = ReorderInfo {
            static_steps: no.static_steps as u32,
            n: n as u32,
            p: no.p as u32,
            entries: self.prog.nent as u32,
        };
        let r = self.factor(values, prm);
        if r.is_ok() {
            debug_assert!(
                (0..n).all(|s| self.lu[self.prog.diag[s] as usize] == no.piv_u[s].recip()),
                "complex reorder engine and factorization disagree"
            );
        }
        r
    }

    /// Full factorization with the current program; `Err(Pivot)` at the first step whose pivot
    /// fails the absolute test (finite, non-zero, magnitude >= pivtol).
    /// The complex LU has no loop tier: a loop program (from a Symbolic analyzed with
    /// a loop budget) is refused like a program over the pair budget.
    fn refuse_loop(&mut self) -> Result<(), LuError> {
        if !self.prog.looped {
            return Ok(());
        }
        self.factored = false;
        Err(LuError::TooLarge(crate::LuSize {
            n: self.prog.n as u64,
            fma: self.prog.fma,
            entries: self.prog.nent as u64,
            budget: self.sym.inner.max_fma.min(fs_spec::guards::G14_LU_FMA_CAP),
            exact: true,
            looped: false,
        }))
    }

    pub fn factor(&mut self, values: &[C64], prm: PivotParams) -> Result<(), LuError> {
        self.refuse_loop()?;
        assert!(
            values.len() == self.sym.n_slots(),
            "values.len() != n_slots"
        );
        self.factored = false;
        self.lu_lane = None;
        self.sync_tape();
        if let Some((_, Some(t))) = &self.tape {
            t.factor(values, &mut self.lu, prm.pivtol)?;
            self.factored = true;
            return Ok(());
        }
        let prog = &*self.prog;
        let lu = &mut self.lu;
        for j in 0..prog.n {
            let mut rp = C64::ZERO;
            for q in prog.col_beg[j] as usize..prog.col_beg[j + 1] as usize {
                let e = prog.col_ent[q] as usize;
                let s = prog.ent_src[e];
                let a = if s == NONE {
                    C64::ZERO
                } else {
                    values[s as usize]
                };
                let mut acc = C64::ZERO;
                for p in prog.pairs(e) {
                    acc = lu[prog.pl[p] as usize].fma(lu[prog.pu[p] as usize], acc);
                }
                let i = prog.ent_row[e] as usize;
                let v = a.sub(acc);
                if i < j {
                    lu[e] = v;
                } else if i == j {
                    if !pivot_ok(v.mag(), prm.pivtol) {
                        return Err(LuError::Pivot {
                            step: j as u32,
                            col: prog.piv_col[j],
                        });
                    }
                    rp = v.recip();
                    lu[e] = rp;
                } else {
                    lu[e] = v.mul(rp);
                }
            }
        }
        self.factored = true;
        Ok(())
    }

    /// Lanes per [`ComplexLu::factor_solve_lanes`] call: [`AC_LANES`] on T1, 0 on T0 (which
    /// only factors one system at a time).
    pub fn lanes(&self) -> usize {
        if matches!(self.tape, Some((_, Some(_)))) {
            AC_LANES
        } else {
            0
        }
    }

    /// Factor and solve [`AC_LANES`] independent systems with the current program, in lane
    /// order (T1; consecutive frequencies). Returns k: lanes `0..k` end exactly as
    /// `factor(ys[l])` (Ok) followed by `solve(bs[l])` would; lane k (k < AC_LANES) failed the
    /// pivot test with this program, and it and every later lane are untouched (their `bs`
    /// too), for the caller to continue one system at a time (factor, reorder) as before. The
    /// state afterwards is the state after lane k - 1 (kept as lane k - 1 of the lane buffer
    /// and copied out at the next single-system solve). For k = 0 it is unchanged, except
    /// that a state still held in the lane buffer is lost: then nothing is factored (`solve`
    /// gives NaN; the callers refactor, as they do after any failed batch).
    pub fn factor_solve_lanes(
        &mut self,
        ys: &[&[C64]],
        bs: &mut [&mut [C64]],
        prm: PivotParams,
    ) -> usize {
        self.lanes_impl(ys, bs, None, prm)
    }

    /// [`ComplexLu::factor_solve_lanes`] plus the transposed solve of `.noise`: lanes `0..k`
    /// end exactly as `factor(ys[l])`, `solve(bs[l])`, `solve_transposed(cs[l])` would (lane
    /// by lane in this order); from lane k on, `bs` and `cs` are untouched.
    pub fn factor_solve_noise_lanes(
        &mut self,
        ys: &[&[C64]],
        bs: &mut [&mut [C64]],
        cs: &mut [&mut [C64]],
        prm: PivotParams,
    ) -> usize {
        self.lanes_impl(ys, bs, Some(cs), prm)
    }

    fn lanes_impl(
        &mut self,
        ys: &[&[C64]],
        bs: &mut [&mut [C64]],
        mut cs: Option<&mut [&mut [C64]]>,
        prm: PivotParams,
    ) -> usize {
        const L: usize = AC_LANES;
        let Some((_, Some(t))) = &self.tape else {
            return 0;
        };
        assert!(ys.len() == L && bs.len() == L, "lanes != AC_LANES");
        assert!(
            cs.as_ref().is_none_or(|c| c.len() == L),
            "lanes != AC_LANES"
        );
        let (n, nent) = (self.prog.n, self.prog.nent);
        self.lub.resize(nent, CLanes::ZERO);
        self.yb.resize(n, CLanes::ZERO);
        self.xb.resize(n, CLanes::ZERO);
        // the lane buffer is overwritten: a deferred state cannot be kept (the callers
        // refactor after a batch that solved no lane), it becomes "not factored"
        if self.lu_lane.take().is_some() {
            self.factored = false;
        }
        let ya: [&[C64]; L] = std::array::from_fn(|l| ys[l]);
        let bad = t.factor_lanes::<L>(ya, &mut self.lub, prm.pivtol);
        let k = (bad.trailing_zeros() as usize).min(L);
        if k == L {
            t.solve_lanes::<L>(&self.lub, bs, &mut self.yb, &mut self.xb);
            if let Some(cs) = cs {
                t.solve_transposed_lanes::<L>(&self.lub, cs, &mut self.yb, &mut self.xb);
            }
            self.lu_lane = Some(L - 1);
        } else {
            // rare (a pivot failure inside the batch): the leading lanes one at a time
            for (l, b) in bs.iter_mut().enumerate().take(k) {
                lane_into(&self.lub, &mut self.lu, l);
                t.solve(&self.lu, b, &mut self.y, &mut self.x);
                if let Some(cs) = cs.as_deref_mut() {
                    t.solve_transposed(&self.lu, cs[l], &mut self.y, &mut self.x);
                }
            }
        }
        if k > 0 {
            self.factored = true;
        }
        k
    }

    /// [`ComplexLu::factor_solve_lanes`] of the frequency-independent AC systems
    /// lane l is `ys[l][s] = C64::new(g[s], ws[l] * c[s])` (slot order) with the
    /// right-hand side `b` (length n) for every lane, its solution into `xs[l]`. Returns k as
    /// `factor_solve_lanes` does; lanes `0..k` end exactly as `factor(ys[l])` (Ok) followed by
    /// `solve` of a copy of `b` would, `xs[k..]` are untouched.
    pub fn factor_solve_gc_lanes(
        &mut self,
        g: &[f64],
        c: &[f64],
        ws: &[f64],
        b: &[C64],
        xs: &mut [&mut [C64]],
        prm: PivotParams,
    ) -> usize {
        const L: usize = AC_LANES;
        let Some((_, Some(t))) = &self.tape else {
            return 0;
        };
        assert!(ws.len() == L && xs.len() == L, "lanes != AC_LANES");
        let (n, nent) = (self.prog.n, self.prog.nent);
        assert!(b.len() == n, "b.len() != n");
        self.lub.resize(nent, CLanes::ZERO);
        self.yb.resize(n, CLanes::ZERO);
        self.xb.resize(n, CLanes::ZERO);
        // the lane buffer is overwritten: a deferred state cannot be kept (the callers
        // refactor after a batch that solved no lane), it becomes "not factored"
        if self.lu_lane.take().is_some() {
            self.factored = false;
        }
        let wa: [f64; L] = std::array::from_fn(|l| ws[l]);
        let bad = t.factor_lanes_gc::<L>(g, c, wa, &mut self.lub, prm.pivtol);
        let k = (bad.trailing_zeros() as usize).min(L);
        if k == L {
            t.solve_lanes_shared::<L>(&self.lub, b, xs, &mut self.yb, &mut self.xb);
            self.lu_lane = Some(L - 1);
        } else {
            for (l, x) in xs.iter_mut().enumerate().take(k) {
                lane_into(&self.lub, &mut self.lu, l);
                x.copy_from_slice(b);
                t.solve(&self.lu, x, &mut self.y, &mut self.x);
            }
        }
        if k > 0 {
            self.factored = true;
        }
        k
    }

    /// Materialize a deferred state into `lu` (before a single-system solve).
    fn sync_lu(&mut self) {
        if let Some(l) = self.lu_lane.take() {
            lane_into(&self.lub, &mut self.lu, l);
        }
    }

    /// Solve in place: `b` (length n, unknown order) becomes x. Without a valid factorization
    /// `b` is filled with NaN (the caller's G1 check fires).
    pub fn solve(&mut self, b: &mut [C64]) {
        self.sync_lu();
        let prog = &*self.prog;
        let n = prog.n;
        assert!(b.len() == n, "b.len() != n");
        if !self.factored {
            b.iter_mut()
                .for_each(|v| *v = C64::new(fs_spec_nan(), fs_spec_nan()));
            return;
        }
        if let Some((_, Some(t))) = &self.tape {
            t.solve(&self.lu, b, &mut self.y, &mut self.x);
            return;
        }
        let (lu, y, x) = (&self.lu, &mut self.y, &mut self.x);
        for s in 0..n {
            let mut acc = C64::ZERO;
            for q in prog.lrow_beg[s] as usize..prog.lrow_beg[s + 1] as usize {
                acc = lu[prog.lrow_e[q] as usize].fma(y[prog.lrow_k[q] as usize], acc);
            }
            y[s] = b[prog.piv_row[s] as usize].sub(acc);
        }
        for s in (0..n).rev() {
            let mut acc = C64::ZERO;
            for q in prog.urow_beg[s] as usize..prog.urow_beg[s + 1] as usize {
                acc = lu[prog.urow_e[q] as usize].fma(x[prog.urow_t[q] as usize], acc);
            }
            x[s] = y[s].sub(acc).mul(lu[prog.diag[s] as usize]);
        }
        for s in 0..n {
            b[prog.piv_col[s] as usize] = x[s];
        }
    }

    /// Solve the transposed system `A^T z = c` in place with the current factors (the adjoint
    /// solve of `.noise`): `c` (length n, unknown order) becomes z. With
    /// `P_r A P_c = L U` (steps `s`: row `piv_row[s]`, column `piv_col[s]`) this is
    /// `U^T v = c[piv_col]` forward, `L^T w = v` backward, `z[piv_row[s]] = w[s]`, both
    /// gathering over the factor columns (`col_ent`: `i < j` is `U[i][j]`, `i > j` is
    /// `L[i][j]`) in program order. Without a valid factorization `c` is filled with NaN.
    pub fn solve_transposed(&mut self, c: &mut [C64]) {
        self.sync_lu();
        let prog = &*self.prog;
        let n = prog.n;
        assert!(c.len() == n, "c.len() != n");
        if !self.factored {
            c.iter_mut()
                .for_each(|v| *v = C64::new(fs_spec_nan(), fs_spec_nan()));
            return;
        }
        if let Some((_, Some(t))) = &self.tape {
            t.solve_transposed(&self.lu, c, &mut self.y, &mut self.x);
            return;
        }
        let (lu, v, w) = (&self.lu, &mut self.y, &mut self.x);
        let col = |j: usize| prog.col_beg[j] as usize..prog.col_beg[j + 1] as usize;
        for j in 0..n {
            let mut acc = C64::ZERO;
            for q in col(j) {
                let e = prog.col_ent[q] as usize;
                let i = prog.ent_row[e] as usize;
                if i < j {
                    acc = lu[e].fma(v[i], acc);
                }
            }
            v[j] = c[prog.piv_col[j] as usize]
                .sub(acc)
                .mul(lu[prog.diag[j] as usize]);
        }
        for j in (0..n).rev() {
            let mut acc = C64::ZERO;
            for q in col(j) {
                let e = prog.col_ent[q] as usize;
                let i = prog.ent_row[e] as usize;
                if i > j {
                    acc = lu[e].fma(w[i], acc);
                }
            }
            w[j] = v[j].sub(acc);
        }
        for s in 0..n {
            c[prog.piv_row[s] as usize] = w[s];
        }
    }

    /// What the last reorder decided.
    pub fn last_reorder(&self) -> ReorderInfo {
        self.last
    }
    /// Reorders and Markowitz fallbacks so far.
    pub fn counts(&self) -> (u64, u64) {
        (self.reorders, self.fallbacks)
    }
    /// The current pivot sequence `(row, col)` per step (tests, check mode).
    pub fn pivot_sequence(&self) -> Vec<(u32, u32)> {
        self.prog
            .piv_row
            .iter()
            .copied()
            .zip(self.prog.piv_col.iter().copied())
            .collect()
    }
}

/// The spec's explicit NaN (from a constant, never from an operation).
#[inline]
/// Lane `l` of the lane factors into the single-system factors.
fn lane_into<const L: usize>(lub: &[CLanes<L>], lu: &mut [C64], l: usize) {
    for (d, c) in lu.iter_mut().zip(lub) {
        *d = c.get(l);
    }
}

fn fs_spec_nan() -> f64 {
    f64::from_bits(0x7ff8_0000_0000_0000)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Pattern;

    /// Dense complex reference solve (Gaussian elimination with partial pivoting).
    fn dense_solve(n: usize, a: &[(u32, u32, C64)], b: &[C64]) -> Vec<C64> {
        let mut m = vec![vec![C64::ZERO; n + 1]; n];
        for &(r, c, v) in a {
            m[r as usize][c as usize] = v;
        }
        for (r, row) in m.iter_mut().enumerate() {
            row[n] = b[r];
        }
        for k in 0..n {
            let p = (k..n)
                .max_by(|&x, &y| m[x][k].mag().partial_cmp(&m[y][k].mag()).unwrap())
                .unwrap();
            m.swap(k, p);
            let inv = m[k][k].recip();
            for r in k + 1..n {
                let l = m[r][k].mul(inv);
                for c in k..=n {
                    let t = m[k][c];
                    m[r][c] = m[r][c].sub(l.mul(t));
                }
            }
        }
        let mut x = vec![C64::ZERO; n];
        for k in (0..n).rev() {
            let mut s = m[k][n];
            for c in k + 1..n {
                s = s.sub(m[k][c].mul(x[c]));
            }
            x[k] = s.mul(m[k][k].recip());
        }
        x
    }

    fn lcg(s: &mut u64) -> f64 {
        *s = s
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((*s >> 11) as f64) / ((1u64 << 53) as f64) - 0.5
    }

    #[test]
    fn complex_lu_matches_dense_and_tiers_agree() {
        for seed in 1..40u64 {
            let mut s = seed;
            let n = 3 + (seed as usize % 9);
            let mut entries = Vec::new();
            for i in 0..n as u32 {
                entries.push((i, i));
                for j in 0..n as u32 {
                    if i != j && lcg(&mut s) > 0.2 {
                        entries.push((i, j));
                    }
                }
            }
            let pat = Pattern {
                n,
                entries: entries.clone(),
                nonlinear_row: vec![],
                nonlinear_col: vec![],
            };
            let sym = Symbolic::analyze(&pat).unwrap();
            let mut vals = vec![C64::ZERO; sym.n_slots()];
            let mut trip = Vec::new();
            for &(r, c) in &entries {
                // some diagonals purely imaginary or zero: forces the Markowitz fallback
                let v = if r == c && seed % 3 == 0 {
                    C64::new(0.0, lcg(&mut s) * 1e-3)
                } else if r == c && seed % 5 == 0 {
                    C64::ZERO
                } else {
                    C64::new(lcg(&mut s), lcg(&mut s))
                };
                vals[sym.slot(r, c).unwrap() as usize] = v;
                trip.push((r, c, v));
            }
            let b: Vec<C64> = (0..n).map(|_| C64::new(lcg(&mut s), lcg(&mut s))).collect();
            let mut got = [b.clone(), b.clone()];
            let mut got_t = [b.clone(), b.clone()];
            let mut res = Vec::new();
            for (k, tier) in [Tier::Ref, Tier::Tape].into_iter().enumerate() {
                let mut lu = ComplexLu::new(&sym, tier);
                let r = lu.reorder(&vals, PivotParams::DEFAULT);
                if r.is_ok() {
                    lu.solve(&mut got[k]);
                    lu.solve_transposed(&mut got_t[k]);
                }
                res.push(r);
            }
            if res[0].is_ok() {
                // the adjoint solve: A^T z = b
                let trip_t: Vec<(u32, u32, C64)> =
                    trip.iter().map(|&(r, c, v)| (c, r, v)).collect();
                let want_t = dense_solve(n, &trip_t, &b);
                for i in 0..n {
                    assert_eq!(got_t[0][i].re.to_bits(), got_t[1][i].re.to_bits());
                    assert_eq!(got_t[0][i].im.to_bits(), got_t[1][i].im.to_bits());
                    let d = got_t[0][i].sub(want_t[i]).mag();
                    assert!(d <= 1e-9 * (1.0 + want_t[i].mag()), "seed {seed} (T): {d}");
                }
            }
            assert_eq!(res[0], res[1], "seed {seed}");
            if res[0].is_err() {
                // structurally or numerically singular (zero diagonals): both tiers agree
                assert!(seed % 5 == 0, "seed {seed}: {:?}", res[0]);
                continue;
            }
            let want = dense_solve(n, &trip, &b);
            for i in 0..n {
                assert_eq!(
                    got[0][i].re.to_bits(),
                    got[1][i].re.to_bits(),
                    "seed {seed}"
                );
                assert_eq!(
                    got[0][i].im.to_bits(),
                    got[1][i].im.to_bits(),
                    "seed {seed}"
                );
                let d = got[0][i].sub(want[i]).mag();
                assert!(d <= 1e-9 * (1.0 + want[i].mag()), "seed {seed}: {d}");
            }
        }
    }

    /// The T1 tape against the literal T0 executor over repeated factorizations of one program
    /// (the AC sweep): identical bits of solve and transposed solve, identical pivot errors.
    #[test]
    fn tape_refactor_matches_literal() {
        for seed in 1..60u64 {
            let mut s = seed.wrapping_mul(977);
            let n = 4 + (seed as usize % 23);
            let mut entries = Vec::new();
            for i in 0..n as u32 {
                entries.push((i, i));
                for j in 0..n as u32 {
                    if i != j && lcg(&mut s) > 0.3 {
                        entries.push((i, j));
                    }
                }
            }
            let pat = Pattern {
                n,
                entries: entries.clone(),
                nonlinear_row: vec![],
                nonlinear_col: vec![],
            };
            let sym = Symbolic::analyze(&pat).unwrap();
            let mut lus = [
                ComplexLu::new(&sym, Tier::Ref),
                ComplexLu::new(&sym, Tier::Tape),
            ];
            let mut ordered = false;
            for round in 0..6 {
                let mut vals = vec![C64::ZERO; sym.n_slots()];
                for &(r, c) in &entries {
                    let v = if r == c && round == 3 && r as usize == n / 2 {
                        C64::ZERO // a failing pivot on the current program
                    } else {
                        C64::new(lcg(&mut s), lcg(&mut s))
                    };
                    vals[sym.slot(r, c).unwrap() as usize] = v;
                }
                let b: Vec<C64> = (0..n).map(|_| C64::new(lcg(&mut s), lcg(&mut s))).collect();
                let res: Vec<_> = lus
                    .iter_mut()
                    .map(|lu| {
                        let mut r = if ordered {
                            lu.factor(&vals, PivotParams::DEFAULT)
                        } else {
                            Err(LuError::Pivot { step: 0, col: 0 })
                        };
                        let f = r.clone();
                        if r.is_err() {
                            r = lu.reorder(&vals, PivotParams::DEFAULT);
                        }
                        let (mut x, mut z) = (b.clone(), b.clone());
                        lu.solve(&mut x);
                        lu.solve_transposed(&mut z);
                        (f, r, x, z, lu.pivot_sequence())
                    })
                    .collect();
                let bits = |v: &[C64]| -> Vec<(u64, u64)> {
                    v.iter().map(|c| (c.re.to_bits(), c.im.to_bits())).collect()
                };
                assert_eq!(res[0].0, res[1].0, "seed {seed} round {round}");
                assert_eq!(res[0].1, res[1].1, "seed {seed} round {round}");
                assert_eq!(res[0].4, res[1].4, "seed {seed} round {round}");
                assert_eq!(
                    bits(&res[0].2),
                    bits(&res[1].2),
                    "seed {seed} round {round}"
                );
                assert_eq!(
                    bits(&res[0].3),
                    bits(&res[1].3),
                    "seed {seed} round {round}"
                );
                ordered = res[0].1.is_ok();
            }
        }
    }

    /// T1 lanes against T0 one system at a time over a sweep of independent systems, with
    /// pivot failures inside a batch (any lane): identical solutions, pivot sequence, counts.
    #[test]
    fn lanes_match_one_at_a_time() {
        for seed in 1..40u64 {
            let mut s = seed.wrapping_mul(7919);
            let n = 3 + (seed as usize % 17);
            let mut entries = Vec::new();
            for i in 0..n as u32 {
                entries.push((i, i));
                for j in 0..n as u32 {
                    if i != j && lcg(&mut s) > 0.35 {
                        entries.push((i, j));
                    }
                }
            }
            let pat = Pattern {
                n,
                entries: entries.clone(),
                nonlinear_row: vec![],
                nonlinear_col: vec![],
            };
            let sym = Symbolic::analyze(&pat).unwrap();
            let mut t0 = ComplexLu::new(&sym, Tier::Ref);
            let mut t1 = ComplexLu::new(&sym, Tier::Tape);
            // the tape is built lazily, at the first factorization
            assert_eq!((t0.lanes(), t1.lanes()), (0, 0));
            let rnd = |s: &mut u64| -> Vec<C64> {
                let mut v = vec![C64::ZERO; sym.n_slots()];
                for &(r, c) in &entries {
                    v[sym.slot(r, c).unwrap() as usize] = C64::new(lcg(s), lcg(s));
                }
                v
            };
            let v0 = rnd(&mut s);
            let ok = t0.reorder(&v0, PivotParams::DEFAULT).is_ok();
            assert_eq!(ok, t1.reorder(&v0, PivotParams::DEFAULT).is_ok());
            if !ok {
                continue;
            }
            assert_eq!((t0.lanes(), t1.lanes()), (0, AC_LANES));
            if let Some((_, Some(t))) = &t1.tape {
                assert!(t.bytes(AC_LANES) <= CTape::estimate_bytes(&t1.prog, AC_LANES));
                // the fused lane load applies to every well-formed program
                assert!(t.fused());
            }
            // one-at-a-time step of the AC driver: factor, reorder at a failure, solve (and the
            // transposed solve of .noise)
            let one = |lu: &mut ComplexLu, y: &[C64], b: &mut [C64], c: Option<&mut [C64]>| {
                let r = lu.factor(y, PivotParams::DEFAULT);
                let r = if r.is_err() {
                    lu.reorder(y, PivotParams::DEFAULT)
                } else {
                    r
                };
                if r.is_ok() {
                    lu.solve(b);
                    if let Some(c) = c {
                        lu.solve_transposed(c);
                    }
                }
                r.is_ok()
            };
            for round in 0..16 {
                // rounds 8.. run the .noise lanes (solve and transposed solve)
                let noise = round >= 8;
                let mut ys: Vec<Vec<C64>> = (0..AC_LANES).map(|_| rnd(&mut s)).collect();
                if round % 2 == 1 {
                    // the first pivot of the current program fails in one lane
                    let (r, c) = t1.pivot_sequence()[0];
                    ys[(round / 2) % AC_LANES][sym.slot(r, c).unwrap() as usize] = C64::ZERO;
                }
                let bs: Vec<Vec<C64>> = (0..AC_LANES)
                    .map(|_| (0..n).map(|_| C64::new(lcg(&mut s), lcg(&mut s))).collect())
                    .collect();
                let cs: Vec<Vec<C64>> = (0..AC_LANES)
                    .map(|_| (0..n).map(|_| C64::new(lcg(&mut s), lcg(&mut s))).collect())
                    .collect();
                let (mut x0, mut z0) = (bs.clone(), cs.clone());
                let r0: Vec<bool> = (0..AC_LANES)
                    .map(|l| {
                        let c = noise.then_some(z0[l].as_mut_slice());
                        one(&mut t0, &ys[l], &mut x0[l], c)
                    })
                    .collect();
                let (mut x1, mut z1) = (bs.clone(), cs.clone());
                let yr: Vec<&[C64]> = ys.iter().map(Vec::as_slice).collect();
                let k = {
                    let mut br: Vec<&mut [C64]> = x1.iter_mut().map(Vec::as_mut_slice).collect();
                    if noise {
                        let mut cr: Vec<&mut [C64]> =
                            z1.iter_mut().map(Vec::as_mut_slice).collect();
                        t1.factor_solve_noise_lanes(&yr, &mut br, &mut cr, PivotParams::DEFAULT)
                    } else {
                        t1.factor_solve_lanes(&yr, &mut br, PivotParams::DEFAULT)
                    }
                };
                assert!(
                    k == AC_LANES || round % 2 == 1,
                    "seed {seed} round {round}: k {k}"
                );
                for l in k..AC_LANES {
                    assert_eq!((&x1[l], &z1[l]), (&bs[l], &cs[l]), "untouched lane");
                }
                let mut r1 = vec![true; k];
                for l in k..AC_LANES {
                    let c = noise.then_some(z1[l].as_mut_slice());
                    r1.push(one(&mut t1, &ys[l], &mut x1[l], c));
                }
                assert_eq!(r0, r1, "seed {seed} round {round}");
                for l in 0..AC_LANES {
                    for (a, b) in x0[l].iter().zip(&x1[l]).chain(z0[l].iter().zip(&z1[l])) {
                        assert_eq!(
                            (a.re.to_bits(), a.im.to_bits()),
                            (b.re.to_bits(), b.im.to_bits()),
                            "seed {seed} round {round} lane {l}"
                        );
                    }
                }
                assert_eq!(t0.pivot_sequence(), t1.pivot_sequence());
                assert_eq!(t0.counts(), t1.counts());
                // the state after the batch is the last lane's: transposed solves agree
                let c: Vec<C64> = (0..n).map(|_| C64::new(lcg(&mut s), lcg(&mut s))).collect();
                let (mut c0, mut c1) = (c.clone(), c);
                t0.solve_transposed(&mut c0);
                t1.solve_transposed(&mut c1);
                for (a, b) in c0.iter().zip(&c1) {
                    assert_eq!(
                        (a.re.to_bits(), a.im.to_bits()),
                        (b.re.to_bits(), b.im.to_bits())
                    );
                }
            }
        }
    }

    /// `factor_solve_gc_lanes` against T0 one system at a time on the built
    /// matrices `G + j w C` with copies of the shared right-hand side: identical solutions,
    /// verdicts, pivot sequence, counts, and the deferred state (a transposed solve after the
    /// batch); rounds with a pivot that fails at every frequency (no lane solved, reorder).
    #[test]
    fn gc_lanes_match_one_at_a_time() {
        for seed in 1..30u64 {
            let mut s = seed.wrapping_mul(104_729);
            let n = 3 + (seed as usize % 13);
            let mut entries = Vec::new();
            for i in 0..n as u32 {
                entries.push((i, i));
                for j in 0..n as u32 {
                    if i != j && lcg(&mut s) > 0.4 {
                        entries.push((i, j));
                    }
                }
            }
            let pat = Pattern {
                n,
                entries: entries.clone(),
                nonlinear_row: vec![],
                nonlinear_col: vec![],
            };
            let sym = Symbolic::analyze(&pat).unwrap();
            let mut t0 = ComplexLu::new(&sym, Tier::Ref);
            let mut t1 = ComplexLu::new(&sym, Tier::Tape);
            let rnd = |s: &mut u64| -> Vec<f64> {
                let mut v = vec![0.0; sym.n_slots()];
                for &(r, c) in &entries {
                    v[sym.slot(r, c).unwrap() as usize] = lcg(s);
                }
                v
            };
            let (mut g, c) = (rnd(&mut s), rnd(&mut s));
            let y0 = gc(&g, &c, 1.0);
            let ok = t0.reorder(&y0, PivotParams::DEFAULT).is_ok();
            assert_eq!(ok, t1.reorder(&y0, PivotParams::DEFAULT).is_ok());
            if !ok {
                continue;
            }
            let one = |lu: &mut ComplexLu, y: &[C64], b: &mut [C64]| {
                let r = lu.factor(y, PivotParams::DEFAULT);
                let r = if r.is_err() {
                    lu.reorder(y, PivotParams::DEFAULT)
                } else {
                    r
                };
                if r.is_ok() {
                    lu.solve(b);
                }
                r.is_ok()
            };
            let mut cc = c.clone();
            for round in 0..12 {
                if round == 5 {
                    // the first pivot of the current program is zero at every frequency
                    let (r, k) = t1.pivot_sequence()[0];
                    let sl = sym.slot(r, k).unwrap() as usize;
                    g[sl] = 0.0;
                    cc[sl] = 0.0;
                }
                let ws: Vec<f64> = (0..AC_LANES).map(|_| 10.0 * lcg(&mut s)).collect();
                let b: Vec<C64> = (0..n).map(|_| C64::new(lcg(&mut s), lcg(&mut s))).collect();
                let mut x0 = vec![b.clone(); AC_LANES];
                let r0: Vec<bool> = (0..AC_LANES)
                    .map(|l| one(&mut t0, &gc(&g, &cc, ws[l]), &mut x0[l]))
                    .collect();
                let mut x1 = vec![vec![C64::ZERO; n]; AC_LANES];
                let k = {
                    let mut xr: Vec<&mut [C64]> = x1.iter_mut().map(Vec::as_mut_slice).collect();
                    t1.factor_solve_gc_lanes(&g, &cc, &ws, &b, &mut xr, PivotParams::DEFAULT)
                };
                assert!(k == AC_LANES || k == 0, "seed {seed} round {round}: k {k}");
                for x in &x1[k..] {
                    assert!(x.iter().all(|v| *v == C64::ZERO), "untouched lane");
                }
                let mut r1 = vec![true; k];
                for l in k..AC_LANES {
                    x1[l].copy_from_slice(&b);
                    r1.push(one(&mut t1, &gc(&g, &cc, ws[l]), &mut x1[l]));
                }
                assert_eq!(r0, r1, "seed {seed} round {round}");
                for l in 0..AC_LANES {
                    for (a, b) in x0[l].iter().zip(&x1[l]) {
                        assert_eq!(
                            (a.re.to_bits(), a.im.to_bits()),
                            (b.re.to_bits(), b.im.to_bits()),
                            "seed {seed} round {round} lane {l}"
                        );
                    }
                }
                assert_eq!(t0.pivot_sequence(), t1.pivot_sequence());
                assert_eq!(t0.counts(), t1.counts());
                let z: Vec<C64> = (0..n).map(|_| C64::new(lcg(&mut s), lcg(&mut s))).collect();
                let (mut z0, mut z1) = (z.clone(), z);
                t0.solve_transposed(&mut z0);
                t1.solve_transposed(&mut z1);
                for (a, b) in z0.iter().zip(&z1) {
                    assert_eq!(
                        (a.re.to_bits(), a.im.to_bits()),
                        (b.re.to_bits(), b.im.to_bits())
                    );
                }
            }
        }
    }

    /// `G + j w C` slot by slot.
    fn gc(g: &[f64], c: &[f64], w: f64) -> Vec<C64> {
        g.iter().zip(c).map(|(&a, &b)| C64::new(a, w * b)).collect()
    }

    /// G14: a program that fits the budget while its tape does not runs the
    /// literal executor on T1 (no lanes), reports [`TapeOver`] on both tiers and gives the
    /// same bits; with room for the tape nothing is reported.
    #[test]
    fn tape_over_budget_runs_literal() {
        let mut hit = 0;
        for seed in 1..30u64 {
            let mut s = seed.wrapping_mul(104_729);
            let n = 4 + (seed as usize % 13);
            let mut entries = Vec::new();
            for i in 0..n as u32 {
                entries.push((i, i));
                for j in 0..n as u32 {
                    if i != j && lcg(&mut s) > 0.5 {
                        entries.push((i, j));
                    }
                }
            }
            let pat = Pattern {
                n,
                entries: entries.clone(),
                nonlinear_row: vec![],
                nonlinear_col: vec![],
            };
            let full = Symbolic::analyze(&pat).unwrap();
            let fma = full.inner.s1().0.pl.len() as u64;
            let sym = Symbolic::analyze_limited(&pat, crate::LPhase::All, fma.max(1)).unwrap();
            let mut v = vec![C64::ZERO; sym.n_slots()];
            for &(r, c) in &entries {
                let d = if r == c { 10.0 } else { 0.0 };
                v[sym.slot(r, c).unwrap() as usize] = C64::new(d + lcg(&mut s), lcg(&mut s));
            }
            let mut t0 = ComplexLu::new(&sym, Tier::Ref);
            let mut t1 = ComplexLu::new(&sym, Tier::Tape);
            let mut t2 = ComplexLu::new(&full, Tier::Tape);
            let ok = t0.reorder(&v, PivotParams::DEFAULT).is_ok();
            assert_eq!(ok, t1.reorder(&v, PivotParams::DEFAULT).is_ok());
            if !ok || t1.prog.pl.len() as u64 != fma {
                continue;
            }
            t2.reorder(&v, PivotParams::DEFAULT).unwrap();
            assert_eq!((t1.lanes(), t2.lanes()), (0, AC_LANES), "seed {seed}");
            let o = t1.tape_over().expect("tape over budget");
            assert_eq!(Some(o), t0.tape_over());
            assert_eq!((o.fma, o.budget, o.programs), (fma, fma.max(1), 1));
            assert!(o.tape_bytes > 0 && t2.tape_over().is_none());
            let b: Vec<C64> = (0..n).map(|_| C64::new(lcg(&mut s), lcg(&mut s))).collect();
            let mut x = [b.clone(), b.clone(), b.clone()];
            let mut z = [b.clone(), b.clone(), b];
            for (k, lu) in [&mut t0, &mut t1, &mut t2].into_iter().enumerate() {
                lu.factor(&v, PivotParams::DEFAULT).unwrap();
                lu.solve(&mut x[k]);
                lu.solve_transposed(&mut z[k]);
            }
            for k in 1..3 {
                for (a, b) in x[0].iter().zip(&x[k]).chain(z[0].iter().zip(&z[k])) {
                    assert_eq!(
                        (a.re.to_bits(), a.im.to_bits()),
                        (b.re.to_bits(), b.im.to_bits()),
                        "seed {seed} tier {k}"
                    );
                }
            }
            hit += 1;
        }
        assert!(hit >= 10, "only {hit} seeds exercised the budget");
    }
}

//! T1: the fast tier without JIT. The fold runs from the planner's CSR
//! schedule; per Newton iteration only ITER slots and rows are folded (non-ITER slots of `A` are
//! materialized at S3); linear C/L and LTE run as SoA loops with the method/order dispatch
//! hoisted out of the loops; finiteness and convergence tests are branch-free reductions.
//! Every operation on every value is the one T0 performs, in the same order, so the bits are
//! identical; check mode verifies it.
// Hot-kernel opt-out (workspace lint policy: unsafe only in the fs-lu/fs-core hot
// kernels), scoped to this module: only the fold's unchecked accesses (`at`, `put_at`), each
// behind a per-call length assert and with a SAFETY comment.
#![allow(unsafe_code)]

use fs_dev::api::{StepCx, Tier as DevTier};
use fs_ir::{Method, UnknownKind};
use fs_spec::{fmax, fmin};

use crate::coeffs::LteStep;
use crate::engine::{Bufs, LteMin, TierImpl};
use crate::lu;
use crate::mtpool::Team;
use crate::plan::{Csr, Plan};
use std::ops::Range;

pub(crate) struct T1 {
    /// Absolute tolerance per unknown (vntol or abstol).
    atol: Vec<f64>,
    lte_q: Vec<u32>,
    lte_i: Vec<u32>,
    /// The LTE states as long runs and the states of the short ones (see `LteRuns`,
    /// `lte_scan`), in `mt::plan_threads()` parts (MT-1; one part by default), each with the
    /// scratch of its strided blocks.
    lte_parts: Vec<LtePart>,
    /// Scratch: capacitor history `[-hist | +hist]` (the values of the cells at a / at b),
    /// history per inductor.
    hbuf: Vec<f64>,
    hist_l: Vec<f64>,
    /// Capacitors as `(c, a)` and in runs `[lo, hi, to ground]` of consecutive capacitors
    /// that all are / are not capacitors to ground (`b == 0`, `a != 0`; see `charges_flow`).
    cg: Vec<(f64, u32)>,
    cseg: Vec<[u32; 3]>,
    /// Non-ITER slots of `A` materialized at every S3 (STEP-touched, diagonals for diagGmin,
    /// held rows); the remaining non-ITER slots are written once at S2.
    s3_slots: Vec<u32>,
    s2_slots: Vec<u32>,
    /// `A_const` and `rhs_const` are finite (checked once per phase at S2).
    const_finite: bool,
    /// Finiteness of the STEP targets written by the last `s3_fold`, of the ITER targets
    /// written by the last `iter_fold` (computed while folding; `step_finite` /
    /// `iter_finite` return them).
    step_fin: bool,
    iter_fin: bool,
    /// The fold's target lists split by contribution count (most targets have exactly one
    /// cell): ITER slots / rows (for gmin == 0), STEP slots / rows (slots and RHS rows with
    /// STEP contributions; the others keep the S2 value all phase).
    /// The iteration fold in `mt::plan_threads()` parts by target range (`FoldPart`; one part
    /// by default).
    fold: Vec<FoldPart>,
    /// `A_step` of the ITER slots in the iteration fold's order (per part: single-cell
    /// targets, then the others), so the iteration fold streams its base values instead of
    /// gathering them from `A_step`: written at S2 (`A_const`), by the fused S3 path (STEP
    /// slots) or copied from `A_step` by the unfused one. `ib_t`: the slots, in that order.
    ib: Vec<f64>,
    ib_t: Vec<u32>,
    step_slots_f: Split,
    step_rows_f: Split,
    /// Fused transient STEP stamping; `fused_now`: the last `lin_step` was a transient one
    /// (not OP), so `s3_fold` takes the fused path.
    fz: Fused,
    fused_now: bool,
    a0: f64,
    /// Inputs of the last full `s3_agg` pass `(a0 bits, gmin bits, W)` and its finiteness
    /// reduction; `None` once anything else may have written its targets (`s2_fold`: new
    /// `m_init` and `ib`, the unfused `s3_fold`: `A`, `A_step`, `ib`). See `s3_agg`.
    agg_last: Option<([u64; 2], bool, f64)>,
    /// Write every linear C/L cell also on the fused path (check mode: its mismatch report
    /// lists the cells of a target).
    pub keep_cells: bool,
}

/// Fold targets split into single-cell (target, cell) pairs and multi-cell targets. `init[t] +
/// cells[c]` for a single cell is the same operation the general loop performs, so the split
/// does not change any bits.
///
/// The folds index without bounds checks (the checks were ~40 % of the fold's
/// instructions): `lim_t` / `lim_x` bound every target / cell index of the split (computed
/// once), and each fold asserts once per call that its slices are at least that long, which
/// makes every unchecked access in it in bounds.
struct Split {
    one: Vec<[u32; 2]>,
    multi: Packed,
    /// 1 + the largest target index (0: no targets), 1 + the largest cell index, and the
    /// number of targets (`fold_base`'s base values).
    lim_t: usize,
    lim_x: usize,
    n: usize,
}

/// `v[i]` without a bounds check.
///
/// # Safety
/// `i < v.len()`.
#[inline(always)]
unsafe fn at(v: &[f64], i: usize) -> f64 {
    debug_assert!(i < v.len());
    // SAFETY: the caller guarantees `i < v.len()`.
    unsafe { *v.get_unchecked(i) }
}

/// `v[i] = x` without a bounds check.
///
/// # Safety
/// `i < v.len()`.
#[inline(always)]
unsafe fn put_at(v: &mut [f64], i: usize, x: f64) {
    debug_assert!(i < v.len());
    // SAFETY: the caller guarantees `i < v.len()`.
    unsafe { *v.get_unchecked_mut(i) = x }
}

/// Multi-cell fold targets packed by cell count: one group per count `k`
/// (ascending), its targets and their cells flattened `k` per target in CSR order, so the fold
/// streams the cell indices instead of looking up `ptr[t]..ptr[t+1]` per target, and the
/// counts up to [`PACK_K`] run with a fixed trip count (unrolled). Every target is folded as
/// `((init + c_1) + c_2) + ...` in CSR order, the operations `fold_csr` performs, and written
/// once, so neither the grouping nor the target order changes any bits.
struct Packed {
    groups: Vec<PGroup>,
}

struct PGroup {
    k: usize,
    t: Vec<u32>,
    c: Vec<u32>,
}

/// Largest cell count with a fixed-trip-count fold loop (the rest take the dynamic loop).
const PACK_K: usize = 8;

impl Packed {
    fn new(targets: &[u32], csr: &Csr) -> Packed {
        let mut groups: Vec<PGroup> = Vec::new();
        let mut ks: Vec<usize> = targets
            .iter()
            .map(|&t| csr.range(t as usize).len())
            .collect();
        ks.sort_unstable();
        ks.dedup();
        for k in ks {
            let (mut t, mut c) = (Vec::new(), Vec::new());
            for &x in targets {
                let cells = &csr.cell[csr.range(x as usize)];
                if cells.len() == k {
                    t.push(x);
                    c.extend_from_slice(cells);
                }
            }
            groups.push(PGroup { k, t, c });
        }
        Packed { groups }
    }

    /// The targets in fold order.
    fn targets(&self) -> impl Iterator<Item = u32> + '_ {
        self.groups.iter().flat_map(|g| g.t.iter().copied())
    }

    /// For every target `t` (fold order, `j`-th): `put(t, init(j, t) + its cells)`; returns the
    /// sum of `put`'s results.
    ///
    /// # Safety
    /// Every cell index of the groups is `< cells.len()`.
    #[inline(always)]
    unsafe fn fold(
        &self,
        cells: &[f64],
        mut init: impl FnMut(usize, usize) -> f64,
        mut put: impl FnMut(usize, f64) -> f64,
    ) -> f64 {
        let mut acc = 0.0f64;
        let mut j = 0usize;
        for g in &self.groups {
            acc += match g.k {
                // SAFETY (all arms): the caller guarantees the cell indices are in bounds.
                2 => unsafe { fold_k::<2>(g, cells, &mut j, &mut init, &mut put) },
                3 => unsafe { fold_k::<3>(g, cells, &mut j, &mut init, &mut put) },
                4 => unsafe { fold_k::<4>(g, cells, &mut j, &mut init, &mut put) },
                5 => unsafe { fold_k::<5>(g, cells, &mut j, &mut init, &mut put) },
                6 => unsafe { fold_k::<6>(g, cells, &mut j, &mut init, &mut put) },
                7 => unsafe { fold_k::<7>(g, cells, &mut j, &mut init, &mut put) },
                8 => unsafe { fold_k::<PACK_K>(g, cells, &mut j, &mut init, &mut put) },
                k => {
                    let mut a = 0.0f64;
                    for (n, &t) in g.t.iter().enumerate() {
                        let t = t as usize;
                        let mut v = init(j, t);
                        for &x in &g.c[n * k..(n + 1) * k] {
                            // SAFETY: the caller guarantees the cell indices are in bounds.
                            v += unsafe { at(cells, x as usize) };
                        }
                        a += put(t, v);
                        j += 1;
                    }
                    a
                }
            };
        }
        acc
    }
}

/// [`Packed::fold`] of one group with `K` cells per target.
///
/// # Safety
/// Every cell index of `g` is `< cells.len()`.
#[inline(always)]
unsafe fn fold_k<const K: usize>(
    g: &PGroup,
    cells: &[f64],
    j: &mut usize,
    init: &mut impl FnMut(usize, usize) -> f64,
    put: &mut impl FnMut(usize, f64) -> f64,
) -> f64 {
    debug_assert_eq!(g.k, K);
    let mut acc = [0.0f64; 2];
    for (n, (&t, c)) in g.t.iter().zip(g.c.chunks_exact(K)).enumerate() {
        let t = t as usize;
        let mut v = init(*j + n, t);
        for &x in &c[..K] {
            // SAFETY: the caller guarantees the cell indices are in bounds.
            v += unsafe { at(cells, x as usize) };
        }
        acc[n & 1] += put(t, v);
    }
    *j += g.t.len();
    acc[0] + acc[1]
}

impl Split {
    fn new(targets: &[u32], csr: &Csr) -> Split {
        let (mut one, mut multi) = (Vec::new(), Vec::new());
        for &t in targets {
            let cells = &csr.cell[csr.range(t as usize)];
            if cells.len() == 1 {
                one.push([t, cells[0]]);
            } else {
                multi.push(t);
            }
        }
        // single-cell targets in cell order: the cells are written device by
        // device, so the fold streams them (and the base values in `fold_base`) and scatters
        // into the smaller target vector, instead of gathering cells in matrix order (12-13 %
        // of the D1 misses on the BSIM3 decks). Every target is written once from its own
        // values, so the order changes no bits (the finiteness reduction adds `v*0` terms:
        // zeros, or NaN once any is NaN, in every order).
        one.sort_unstable_by_key(|&[t, c]| (c, t));
        let lim_t = targets.iter().map(|&t| t as usize + 1).max().unwrap_or(0);
        let lim_x = targets
            .iter()
            .flat_map(|&t| csr.cell[csr.range(t as usize)].iter())
            .map(|&c| c as usize + 1)
            .max()
            .unwrap_or(0);
        Split {
            one,
            multi: Packed::new(&multi, csr),
            lim_t,
            lim_x,
            n: targets.len(),
        }
    }

    /// The split with every target index lowered by `lo` (all targets are `>= lo`): it folds
    /// into the subslice of the arrays that starts at `lo` (cell indices unchanged).
    fn shifted(mut self, lo: usize) -> Split {
        let lo32 = lo as u32;
        for x in &mut self.one {
            x[0] -= lo32;
        }
        for g in &mut self.multi.groups {
            for t in &mut g.t {
                *t -= lo32;
            }
        }
        self.lim_t = self.lim_t.saturating_sub(lo);
        self
    }

    /// `dst[t] = init[t] + sum of the target's cells`, for every target of the split; returns
    /// the finiteness reduction `sum(v*0)` of the written values (see `finite_all`).
    #[inline(always)]
    fn fold(&self, dst: &mut [f64], init: &[f64], cells: &[f64]) -> f64 {
        // every target index is < lim_t and every cell index < lim_x (`Split::new`)
        assert!(dst.len() >= self.lim_t && init.len() >= self.lim_t && cells.len() >= self.lim_x);
        let mut acc = [0.0f64; 4];
        // SAFETY (the unchecked accesses below): t < lim_t <= dst.len(), init.len() and
        // c < lim_x <= cells.len() by the assert above.
        let mut one = |t: u32, c: u32| -> f64 {
            let t = t as usize;
            let v = unsafe { at(init, t) + at(cells, c as usize) };
            unsafe { put_at(dst, t, v) };
            v * 0.0
        };
        let mut ch = self.one.chunks_exact(4);
        for c in &mut ch {
            for j in 0..4 {
                let [t, c] = c[j];
                acc[j] += one(t, c);
            }
        }
        for &[t, c] in ch.remainder() {
            acc[0] += one(t, c);
        }
        // SAFETY: cell indices < lim_x <= cells.len(); the closures' t < lim_t (assert above).
        acc[1] += unsafe {
            self.multi.fold(
                cells,
                |_, t| at(init, t),
                |t, v| {
                    put_at(dst, t, v);
                    v * 0.0
                },
            )
        };
        (acc[0] + acc[1]) + (acc[2] + acc[3])
    }
}

impl Split {
    /// `a[t] = base[j] + sum of the target's cells` (`j`: position of the target in `one`, then
    /// `multi`; the same operation as `fold` with `init[t] = base[j]`), plus `gmin` on
    /// diagonals (`G`). Returns the finiteness reduction of the written values.
    #[inline(always)]
    fn fold_base<const G: bool>(
        &self,
        a: &mut [f64],
        base: &[f64],
        cells: &[f64],
        diag: &[bool],
        gmin: f64,
    ) -> f64 {
        // every target index is < lim_t, every cell index < lim_x, n targets (`Split::new`)
        assert!(a.len() >= self.lim_t && cells.len() >= self.lim_x && base.len() >= self.n);
        assert!(!G || diag.len() >= self.lim_t);
        let n1 = self.one.len();
        let (b1, bm) = base.split_at(n1);
        let mut acc = [0.0f64; 4];
        // SAFETY (the unchecked accesses below): t < lim_t <= a.len() (and diag.len() for G),
        // x < lim_x <= cells.len() by the asserts above; `bm` holds the multi targets' n - n1
        // base values and the j-th multi target reads bm[j].
        let mut put = |t: usize, v: f64| -> f64 {
            let w = if G && diag[t] { v + gmin } else { v };
            unsafe { put_at(a, t, w) };
            w * 0.0
        };
        let mut ch = self.one.chunks_exact(4).zip(b1.chunks_exact(4));
        for (c, b) in &mut ch {
            for j in 0..4 {
                let [t, x] = c[j];
                acc[j] += put(t as usize, b[j] + unsafe { at(cells, x as usize) });
            }
        }
        let n4 = n1 - n1 % 4;
        for (&[t, x], &b) in self.one[n4..].iter().zip(&b1[n4..]) {
            acc[0] += put(t as usize, b + unsafe { at(cells, x as usize) });
        }
        // SAFETY: cell indices < lim_x <= cells.len() (assert above); j < n - n1 = bm.len().
        acc[1] += unsafe { self.multi.fold(cells, |j, _| at(bm, j), put) };
        (acc[0] + acc[1]) + (acc[2] + acc[3])
    }

    /// The targets in `fold_base`'s order.
    fn order(&self) -> Vec<u32> {
        self.one
            .iter()
            .map(|x| x[0])
            .chain(self.multi.targets())
            .collect()
    }
}

/// MT-1: one part of the iteration fold, the ITER slots of `A` in the slot range `a` and the
/// ITER rows of `rhs` in the row range `r` (the parts' ranges are ascending and together cover
/// all slots / rows), as splits with indices relative to the range starts; `ib`: the range of
/// its base values in `T1::ib`. Every target is folded from its own cells in its own order
/// whatever the parts, so the partition changes no bits (and the finiteness reductions only
/// add `v*0` terms: zeros, or NaN once any is NaN).
struct FoldPart {
    slots: Split,
    rows: Split,
    a: Range<usize>,
    r: Range<usize>,
    ib: Range<usize>,
}

impl FoldPart {
    /// The part's iteration fold into `a` / `rhs` (subslices of `A` / `rhs` that start at
    /// slot `a0` / row `r0`); returns its finiteness reduction.
    #[allow(clippy::too_many_arguments)]
    #[inline(always)]
    fn fold<const G: bool>(
        &self,
        a: &mut [f64],
        a0: usize,
        rhs: &mut [f64],
        r0: usize,
        x: &FoldIn<'_>,
    ) -> f64 {
        let (al, rl) = (
            self.a.start - a0..self.a.end - a0,
            self.r.start - r0..self.r.end - r0,
        );
        let ib = &x.ib[self.ib.clone()];
        let diag = &x.diag[self.a.clone()];
        self.slots
            .fold_base::<G>(&mut a[al], ib, x.cells, diag, x.gmin)
            + self
                .rows
                .fold(&mut rhs[rl], &x.rhs_step[self.r.clone()], x.cells)
    }
}

/// The read-only inputs of the iteration fold.
struct FoldIn<'a> {
    ib: &'a [f64],
    cells: &'a [f64],
    rhs_step: &'a [f64],
    diag: &'a [bool],
    gmin: f64,
}

/// The folds of `parts` into `a` / `rhs` (starting at slot `a0` / row `r0`); the sum of their
/// finiteness reductions.
fn fold_parts(
    parts: &[FoldPart],
    a: &mut [f64],
    a0: usize,
    rhs: &mut [f64],
    r0: usize,
    x: &FoldIn<'_>,
) -> f64 {
    let mut fin = 0.0;
    if x.gmin != 0.0 {
        for f in parts {
            fin += f.fold::<true>(a, a0, rhs, r0, x);
        }
    } else {
        for f in parts {
            fin += f.fold::<false>(a, a0, rhs, r0, x);
        }
    }
    fin
}

/// Boundaries `0 = c_0 <= c_1 <= ... <= c_k = n` of `k` index ranges over `0..n` with about
/// equal total weight `w(i)` (performance only).
fn balanced_cuts(n: usize, k: usize, w: impl Fn(usize) -> u64) -> Vec<usize> {
    let total: u64 = (0..n).map(&w).sum();
    let mut cuts = vec![0usize; k + 1];
    let (mut acc, mut j) = (0u64, 1usize);
    for i in 0..n {
        acc += w(i);
        while j < k && acc * k as u64 >= total * j as u64 && acc > 0 {
            cuts[j] = i + 1;
            j += 1;
        }
    }
    for c in &mut cuts[j..] {
        *c = n;
    }
    cuts[k] = n;
    cuts
}

/// The iteration fold of the ITER `slots` (of `n_slots`) and `rows` (of `n_rows`) in `k`
/// parts balanced by cell count, and the base-value order (`T1::ib_t`: the parts' orders).
fn fold_parts_new(
    slots: &[u32],
    mat: &Csr,
    n_slots: usize,
    rows: &[u32],
    rhs: &Csr,
    n_rows: usize,
    k: usize,
) -> (Vec<FoldPart>, Vec<u32>) {
    let w = |list: &[u32], csr: &Csr, n: usize| {
        let mut w = vec![0u64; n];
        for &t in list {
            w[t as usize] = csr.range(t as usize).len() as u64 + 1;
        }
        w
    };
    let (ws, wr) = (w(slots, mat, n_slots), w(rows, rhs, n_rows));
    let (cs, cr) = (
        balanced_cuts(n_slots, k, |i| ws[i]),
        balanced_cuts(n_rows, k, |i| wr[i]),
    );
    let (mut parts, mut ib_t) = (Vec::with_capacity(k), Vec::new());
    for j in 0..k {
        let (a, r) = (cs[j]..cs[j + 1], cr[j]..cr[j + 1]);
        let ts: Vec<u32> = slots
            .iter()
            .copied()
            .filter(|&t| a.contains(&(t as usize)))
            .collect();
        let rs: Vec<u32> = rows
            .iter()
            .copied()
            .filter(|&t| r.contains(&(t as usize)))
            .collect();
        let sp = Split::new(&ts, mat);
        let i0 = ib_t.len();
        ib_t.extend(sp.order());
        parts.push(FoldPart {
            slots: sp.shifted(a.start),
            rows: Split::new(&rs, rhs).shifted(r.start),
            ib: i0..ib_t.len(),
            a,
            r,
        });
    }
    (parts, ib_t)
}

/// Transient STEP stamping of the linear C aggregates and capacitor histories fused with the
/// STEP fold: a STEP slot whose only STEP cell is an aggregate `g` gets
/// `A_step[t] = A_const[t] + ag0 * sum_g` directly, and a STEP row whose only STEP cell is a
/// capacitor's history cell gets `rhs_step[r] = rhs_const[r] + (-+hist_k)` directly; slots and
/// rows without ITER contributions take the same value into `A` / `rhs` in the same pass. These
/// are the operations the cell write + one-cell fold performs, on the same values, so the bits
/// do not change. Every other STEP target (several cells, device cells, inductors) keeps the
/// cell write + CSR fold. OP phases (aggregate value `CAP_OP_G * op_sum`) take the unfused path.
struct Fused {
    /// Aggregate-only slots `(t, g)`, by destination: `[0]` ITER slot (`A_step` only; the
    /// iteration fold writes `A`), `[1]` non-ITER off-diagonal, `[2]` non-ITER diagonal
    /// (diagGmin).
    m_slot: [Vec<u32>; 3],
    m_sum: [Vec<f64>; 3],
    /// `A_const` of the `m_slot` slots in list order (copied at S2, so S3 streams it), and
    /// for `[0]` the slot's position in `T1::ib`.
    m_init: [Vec<f64>; 3],
    m_pos0: Vec<u32>,
    /// Other STEP slots that are ITER slots `(t, position in T1::ib)`: copied `A_step -> ib`
    /// after their fold.
    rest_ib: Vec<[u32; 2]>,
    /// Aggregates not fused (their cell is written).
    agg_rest: Vec<u32>,
    /// Rows whose STEP cells are all capacitor history cells, as indices into `T1::hbuf`
    /// (`[-hist | +hist]`: cell_a of capacitor k is `k`, cell_b `ncap + k`): one-cell rows
    /// `(r, idx)` and several-cell rows (CSR in the fold's cell order); `[0]` ITER row
    /// (`rhs_step` only), `[1]` non-ITER row (also `rhs`).
    r_one: [Vec<[u32; 2]>; 2],
    /// Two-cell rows `(r, idx_1, idx_2)` (most several-cell rows: a node's own shunt and one
    /// capacitor), then the others.
    r_two: [Vec<[u32; 3]>; 2],
    r_multi: [Multi; 2],
    /// History cells not fused `(cell, idx)` (written as before).
    c_rest: Vec<[u32; 2]>,
    /// The other STEP slots / rows (cell write + fold).
    slots_rest: Split,
    rows_rest: Split,
    /// Non-ITER slots materialized at S3 that no fused list writes (other STEP slots,
    /// diagonals for diagGmin, held rows).
    a_rest: Vec<u32>,
    /// Non-ITER rows copied `rhs_step -> rhs` at S3 that no fused list writes (other STEP
    /// rows, held rows); the remaining non-ITER rows keep `rhs_const`, written at S2.
    rhs_rest: Vec<u32>,
}

#[derive(Default)]
struct Multi {
    rows: Vec<u32>,
    ptr: Vec<u32>,
    idx: Vec<u32>,
}

impl Fused {
    fn new(
        p: &Plan,
        step_slots: &[u32],
        step_rows: &[u32],
        s3_slots: &[u32],
        ib_pos: &[u32],
    ) -> Fused {
        use fs_dev::api::DISCARD;
        const NONE: u32 = u32::MAX;
        let s = &p.sched;
        let n_cells = p.n_cells[1];
        let mut agg_of = vec![NONE; n_cells];
        for (g, a) in p.cagg.iter().enumerate() {
            agg_of[a.cell as usize] = g as u32;
        }
        let (mut m_slot, mut m_sum) = (<[Vec<u32>; 3]>::default(), <[Vec<f64>; 3]>::default());
        let mut agg_fused = vec![false; p.cagg.len()];
        let mut slot_fused = vec![false; p.slot_diag.len()];
        let mut slots_rest = Vec::new();
        for &t in step_slots {
            let cells = &s.mat[1].cell[s.mat[1].range(t as usize)];
            let g = if cells.len() == 1 {
                agg_of[cells[0] as usize]
            } else {
                NONE
            };
            if g == NONE {
                slots_rest.push(t);
                continue;
            }
            let d = if p.slot_iter[t as usize] {
                0
            } else if p.slot_diag[t as usize] {
                2
            } else {
                1
            };
            m_slot[d].push(t);
            m_sum[d].push(p.cagg[g as usize].sum);
            agg_fused[g as usize] = true;
            slot_fused[t as usize] = true;
        }
        let agg_rest = (0..p.cagg.len() as u32)
            .filter(|&g| !agg_fused[g as usize])
            .collect();
        // history cell -> index into `hbuf`
        let c = &p.caps;
        let ncap = c.c.len() as u32;
        let mut hidx = vec![NONE; n_cells];
        for k in 0..ncap {
            let (ca, cb) = (c.cell_a[k as usize], c.cell_b[k as usize]);
            if ca != DISCARD {
                hidx[ca as usize] = k;
            }
            if cb != DISCARD {
                hidx[cb as usize] = ncap + k;
            }
        }
        let mut r_one = <[Vec<[u32; 2]>; 2]>::default();
        let mut r_two = <[Vec<[u32; 3]>; 2]>::default();
        let mut r_multi = <[Multi; 2]>::default();
        for m in &mut r_multi {
            m.ptr.push(0);
        }
        let mut cell_fused = vec![false; n_cells];
        let mut row_fused = vec![false; p.n_unk];
        let mut rows_rest = Vec::new();
        for &r in step_rows {
            let cells = &s.rhs[1].cell[s.rhs[1].range(r as usize)];
            if cells.iter().any(|&x| hidx[x as usize] == NONE) {
                rows_rest.push(r);
                continue;
            }
            let d = usize::from(!p.row_iter[r as usize]);
            if cells.len() == 1 {
                r_one[d].push([r, hidx[cells[0] as usize]]);
            } else if cells.len() == 2 {
                r_two[d].push([r, hidx[cells[0] as usize], hidx[cells[1] as usize]]);
            } else {
                let m = &mut r_multi[d];
                m.rows.push(r);
                m.idx.extend(cells.iter().map(|&x| hidx[x as usize]));
                m.ptr.push(m.idx.len() as u32);
            }
            for &x in cells {
                cell_fused[x as usize] = true;
            }
            row_fused[r as usize] = true;
        }
        let c_rest = (0..n_cells as u32)
            .filter(|&x| hidx[x as usize] != NONE && !cell_fused[x as usize])
            .map(|x| [x, hidx[x as usize]])
            .collect();
        let a_rest = s3_slots
            .iter()
            .copied()
            .filter(|&t| !slot_fused[t as usize])
            .collect();
        let mut rest_row = vec![false; p.n_unk];
        for &r in &rows_rest {
            rest_row[r as usize] = true;
        }
        for h in &p.holds {
            rest_row[h.row as usize] = true;
        }
        let rhs_rest = (0..p.n_unk as u32)
            .filter(|&r| rest_row[r as usize] && !row_fused[r as usize] && !p.row_iter[r as usize])
            .collect();
        let m_init = [0, 1, 2].map(|d| vec![0.0; m_slot[d].len()]);
        let m_pos0: Vec<u32> = m_slot[0].iter().map(|&t| ib_pos[t as usize]).collect();
        let rest_ib = slots_rest
            .iter()
            .filter(|&&t| p.slot_iter[t as usize])
            .map(|&t| [t, ib_pos[t as usize]])
            .collect::<Vec<_>>();
        // every ITER slot has a position in `T1::ib` (the ITER fold's targets)
        assert!(
            m_pos0
                .iter()
                .chain(rest_ib.iter().map(|x| &x[1]))
                .all(|&j| j != NONE)
        );
        Fused {
            m_slot,
            m_sum,
            agg_rest,
            r_one,
            r_two,
            r_multi,
            c_rest,
            m_init,
            m_pos0,
            rest_ib,
            slots_rest: Split::new(&slots_rest, &s.mat[1]),
            rows_rest: Split::new(&rows_rest, &s.rhs[1]),
            a_rest,
            rhs_rest,
        }
    }
}

/// `v = init[j] + a0 * sum[j]` (`init`: `A_const[ts[j]]`) for the aggregate-only slots `ts`:
/// ITER slots (`I`) into `ib[pos[j]]`, the others into `a[t]` (plus `gmin`: `G`); `W`: also
/// into `A_step[t]` (check mode, held rows). Returns the finiteness reduction of the values.
#[allow(clippy::too_many_arguments)]
#[inline(always)]
fn fused_agg<const I: bool, const G: bool, const W: bool>(
    ts: &[u32],
    pos: &[u32],
    init: &[f64],
    sum: &[f64],
    a0: f64,
    ib: &mut [f64],
    a: &mut [f64],
    a_step: &mut [f64],
    gmin: f64,
) -> f64 {
    let n = ts.len();
    let (init, sum) = (&init[..n], &sum[..n]);
    let mut acc = [0.0f64; 4];
    let mut one = |j: usize| -> f64 {
        let t = ts[j] as usize;
        let v = init[j] + a0 * sum[j];
        if I {
            ib[pos[j] as usize] = v;
        } else {
            a[t] = if G { v + gmin } else { v };
        }
        if W {
            a_step[t] = v;
        }
        v * 0.0
    };
    let n4 = n - n % 4;
    for j in (0..n4).step_by(4) {
        for (i, a) in acc.iter_mut().enumerate() {
            *a += one(j + i);
        }
    }
    for j in n4..n {
        acc[0] += one(j);
    }
    (acc[0] + acc[1]) + (acc[2] + acc[3])
}

/// `dst[r] = init[r] + hbuf[idx]` for the rows `ri`; `R`: also into `rhs[r]`. Returns the
/// finiteness reduction of the `dst` values.
#[inline(always)]
fn fused_one<const R: bool>(
    ri: &[[u32; 2]],
    hbuf: &[f64],
    init: &[f64],
    dst: &mut [f64],
    rhs: &mut [f64],
) -> f64 {
    let mut acc = [0.0f64; 4];
    let mut one = |[r, i]: [u32; 2]| -> f64 {
        let r = r as usize;
        let v = init[r] + hbuf[i as usize];
        dst[r] = v;
        if R {
            rhs[r] = v;
        }
        v * 0.0
    };
    let mut ch = ri.chunks_exact(4);
    for c in &mut ch {
        for j in 0..4 {
            acc[j] += one(c[j]);
        }
    }
    for &p in ch.remainder() {
        acc[0] += one(p);
    }
    (acc[0] + acc[1]) + (acc[2] + acc[3])
}

/// `dst[r] = (init[r] + hbuf[idx_1]) + hbuf[idx_2]` (the fold's order) for the rows `ri`; `R`:
/// also into `rhs[r]`. Returns the finiteness reduction of the `dst` values.
#[inline(always)]
fn fused_two<const R: bool>(
    ri: &[[u32; 3]],
    hbuf: &[f64],
    init: &[f64],
    dst: &mut [f64],
    rhs: &mut [f64],
) -> f64 {
    let mut acc = [0.0f64; 4];
    let mut one = |[r, i, j]: [u32; 3]| -> f64 {
        let r = r as usize;
        let v = init[r] + hbuf[i as usize] + hbuf[j as usize];
        dst[r] = v;
        if R {
            rhs[r] = v;
        }
        v * 0.0
    };
    let mut ch = ri.chunks_exact(4);
    for c in &mut ch {
        for j in 0..4 {
            acc[j] += one(c[j]);
        }
    }
    for &p in ch.remainder() {
        acc[0] += one(p);
    }
    (acc[0] + acc[1]) + (acc[2] + acc[3])
}

/// `dst[r] = init[r] + hbuf[idx_1] + hbuf[idx_2] + ...` (the fold's order) for the rows of
/// `m`; `R`: also into `rhs[r]`. Returns the finiteness reduction of the `dst` values.
#[inline(always)]
fn fused_multi<const R: bool>(
    m: &Multi,
    hbuf: &[f64],
    init: &[f64],
    dst: &mut [f64],
    rhs: &mut [f64],
) -> f64 {
    let mut acc = 0.0f64;
    for (&r, w) in m.rows.iter().zip(m.ptr.windows(2)) {
        let r = r as usize;
        let mut v = init[r];
        for &i in &m.idx[w[0] as usize..w[1] as usize] {
            v += hbuf[i as usize];
        }
        dst[r] = v;
        if R {
            rhs[r] = v;
        }
        acc += v * 0.0;
    }
    acc
}

/// Runs `[lo, hi, g]` of consecutive capacitors with the same `g` = "to ground" (`b == 0`,
/// `a != 0`), covering `0..n` in order.
fn cap_runs(a: &[u32], b: &[u32]) -> Vec<[u32; 3]> {
    let mut runs: Vec<[u32; 3]> = Vec::new();
    for k in 0..a.len() {
        let g = u32::from(b[k] == 0 && a[k] != 0);
        match runs.last_mut() {
            Some(r) if r[2] == g => r[1] = k as u32 + 1,
            _ => runs.push([k as u32, k as u32 + 1, g]),
        }
    }
    runs
}

/// NaN/Inf-detecting reduction: `sum(v*0)` is 0 iff all finite. `v*0` is ±0 for a finite `v`
/// and NaN otherwise, so any grouping of the sum gives the same verdict: four independent
/// accumulators break the serial add chain (and let the loop vectorize).
#[inline(always)]
fn finite_all(v: &[f64]) -> bool {
    let mut acc = [0.0f64; 4];
    let mut ch = v.chunks_exact(4);
    for c in &mut ch {
        for j in 0..4 {
            acc[j] += c[j] * 0.0;
        }
    }
    for &x in ch.remainder() {
        acc[0] += x * 0.0;
    }
    (acc[0] + acc[1]) + (acc[2] + acc[3]) == 0.0
}

/// `finite_all` over `v[idx[k]]`.
#[inline(always)]
fn finite_gather(v: &[f64], idx: &[u32]) -> f64 {
    let mut acc = [0.0f64; 4];
    let mut ch = idx.chunks_exact(4);
    for c in &mut ch {
        for j in 0..4 {
            acc[j] += v[c[j] as usize] * 0.0;
        }
    }
    for &i in ch.remainder() {
        acc[0] += v[i as usize] * 0.0;
    }
    (acc[0] + acc[1]) + (acc[2] + acc[3])
}

#[inline(always)]
fn fold_csr(init: f64, csr: &Csr, t: usize, cells: &[f64]) -> f64 {
    let mut acc = init;
    for &c in &csr.cell[csr.range(t)] {
        acc += cells[c as usize];
    }
    acc
}

/// History of n consecutive states starting at `qb` (flows at `ib`), into `out`.
#[inline(always)]
fn history_soa(sc: &StepCx, st: &[Vec<f64>; 4], qb: usize, ib: usize, out: &mut [f64]) {
    let n = out.len();
    let ag = &sc.ag;
    let q1 = &st[1][qb..qb + n];
    match (sc.method, sc.order) {
        (Method::Gear, o) => {
            let q2 = &st[2][qb..qb + n];
            for k in 0..n {
                let mut acc = 0.0;
                if o >= 2 {
                    acc += ag[2] * q2[k];
                }
                acc += ag[1] * q1[k];
                out[k] = acc;
            }
        }
        (_, 1) => {
            let a1 = ag[1];
            for k in 0..n {
                out[k] = a1 * q1[k];
            }
        }
        _ => {
            let i1 = &st[1][ib..ib + n];
            let (a0, a1) = (ag[0], ag[1]);
            for k in 0..n {
                out[k] = -a1 * i1[k] - a0 * q1[k];
            }
        }
    }
}

/// Flow at accept of n consecutive states with new values `q0` (already stored in st[0]).
#[inline(always)]
fn flow_soa(sc: &StepCx, st: &mut [Vec<f64>; 4], qb: usize, ib: usize, n: usize) {
    let ag = sc.ag;
    let [s0, s1, s2, _] = st;
    let (q0, i0) = {
        let (lo, hi) = if qb < ib {
            let (a, b) = s0.split_at_mut(ib);
            (&a[qb..qb + n], &mut b[..n])
        } else {
            let (a, b) = s0.split_at_mut(qb);
            (&b[..n], &mut a[ib..ib + n])
        };
        (lo, hi)
    };
    let q1 = &s1[qb..qb + n];
    match (sc.method, sc.order) {
        (Method::Gear, o) => {
            let q2 = &s2[qb..qb + n];
            for k in 0..n {
                let mut acc = 0.0;
                if o >= 2 {
                    acc += ag[2] * q2[k];
                }
                acc += ag[1] * q1[k];
                i0[k] = acc + ag[0] * q0[k];
            }
        }
        (_, 1) => {
            for k in 0..n {
                i0[k] = ag[0] * q0[k] + ag[1] * q1[k];
            }
        }
        _ => {
            let i1 = &s1[ib..ib + n];
            for k in 0..n {
                i0[k] = -i1[k] * ag[1] + ag[0] * (q0[k] - q1[k]);
            }
        }
    }
}

/// The capacitors `r` of `charges_flow`: `q0[k] = q(k)` (`k` local to `r`) and the flow at
/// accept (`flow_soa`'s expressions on the value just stored). Indexed loops over slices of
/// the run's length (an iterator zip chain is slower here).
#[allow(clippy::too_many_arguments)]
#[inline(always)]
fn cf_run(
    sc: &StepCx,
    r: std::ops::Range<usize>,
    q0: &mut [f64],
    i0: &mut [f64],
    q1: &[f64],
    i1: &[f64],
    q2: &[f64],
    q: impl Fn(usize) -> f64,
) {
    let ag = sc.ag;
    let m = r.len();
    let (q0, i0, q1) = (
        &mut q0[r.clone()][..m],
        &mut i0[r.clone()][..m],
        &q1[r.clone()][..m],
    );
    match (sc.method, sc.order) {
        (Method::Gear, o) => {
            let q2 = &q2[r][..m];
            for k in 0..m {
                let v = q(k);
                q0[k] = v;
                let mut acc = 0.0;
                if o >= 2 {
                    acc += ag[2] * q2[k];
                }
                acc += ag[1] * q1[k];
                i0[k] = acc + ag[0] * v;
            }
        }
        (_, 1) => {
            for k in 0..m {
                let v = q(k);
                q0[k] = v;
                i0[k] = ag[0] * v + ag[1] * q1[k];
            }
        }
        _ => {
            let i1 = &i1[r][..m];
            for k in 0..m {
                let v = q(k);
                q0[k] = v;
                i0[k] = -i1[k] * ag[1] + ag[0] * (v - q1[k]);
            }
        }
    }
}

impl T1 {
    /// `s3_fold` on the fused transient path (see `Fused`); same values as the unfused path.
    /// The aggregate-only slots of the fused S3 path (`W`: also into `A_step`).
    ///
    /// The values depend only on `m_init` (written at S2), the plan's `m_sum`, `a0`, `gmin` and
    /// `W`; their targets (`ib` positions `m_pos0`, `A` and with `W` `A_step` at the non-ITER
    /// `m_slot` slots) are written by no other code between two fused S3 passes of a phase:
    /// the rest of the fused path writes disjoint targets (`slots_rest`, `rest_ib`, `a_rest`:
    /// slots without an aggregate-only cell), the iteration fold reads `ib` and writes ITER
    /// slots of `A` only, the LU reads `A`, and a released hold restores the S3 value from
    /// `A_step` (written here when there are holds: `W`). `s2_fold` and the unfused
    /// `s3_fold` reset `agg_last`. So when the inputs are bit-identical to those of the last
    /// pass, every target already holds the value this pass would store, and the pass is
    /// skipped with the same finiteness reduction.
    fn s3_agg<const W: bool>(&mut self, b: &mut Bufs, gmin: f64) -> f64 {
        let key = [self.a0.to_bits(), gmin.to_bits()];
        if let Some((k, w, fin)) = self.agg_last {
            if k == key && w == W {
                return fin;
            }
        }
        let (fz, a0) = (&self.fz, self.a0);
        let (ib, aa, ast) = (&mut self.ib, &mut b.a, &mut b.a_step);
        let [i0, i1, i2] = &fz.m_init;
        let [s0, s1, s2] = &fz.m_sum;
        let [t0, t1, t2] = &fz.m_slot;
        let mut fin = fused_agg::<true, false, W>(t0, &fz.m_pos0, i0, s0, a0, ib, aa, ast, 0.0)
            + fused_agg::<false, false, W>(t1, &[], i1, s1, a0, ib, aa, ast, 0.0);
        fin += if gmin != 0.0 {
            fused_agg::<false, true, W>(t2, &[], i2, s2, a0, ib, aa, ast, gmin)
        } else {
            fused_agg::<false, false, W>(t2, &[], i2, s2, a0, ib, aa, ast, 0.0)
        };
        self.agg_last = Some((key, W, fin));
        fin
    }

    fn s3_fused(&mut self, p: &Plan, b: &mut Bufs, gmin: f64) {
        let w = self.keep_cells || !p.holds.is_empty();
        let mut fin = if w {
            self.s3_agg::<true>(b, gmin)
        } else {
            self.s3_agg::<false>(b, gmin)
        };
        let (fz, hbuf) = (&self.fz, &self.hbuf);
        fin += fz.slots_rest.fold(&mut b.a_step, &b.a_const, &b.cells[1]);
        for &[t, j] in &fz.rest_ib {
            self.ib[j as usize] = b.a_step[t as usize];
        }
        let (rc, rst, rr) = (&b.rhs_const, &mut b.rhs_step, &mut b.rhs);
        fin += fused_one::<false>(&fz.r_one[0], hbuf, rc, rst, rr)
            + fused_one::<true>(&fz.r_one[1], hbuf, rc, rst, rr)
            + fused_two::<false>(&fz.r_two[0], hbuf, rc, rst, rr)
            + fused_two::<true>(&fz.r_two[1], hbuf, rc, rst, rr)
            + fused_multi::<false>(&fz.r_multi[0], hbuf, rc, rst, rr)
            + fused_multi::<true>(&fz.r_multi[1], hbuf, rc, rst, rr);
        fin += fz
            .rows_rest
            .fold(&mut b.rhs_step, &b.rhs_const, &b.cells[1]);
        self.step_fin = fin == 0.0;
        if gmin != 0.0 {
            for &t in &fz.a_rest {
                let t = t as usize;
                let v = b.a_step[t];
                b.a[t] = if p.slot_diag[t] { v + gmin } else { v };
            }
        } else {
            for &t in &fz.a_rest {
                b.a[t as usize] = b.a_step[t as usize];
            }
        }
        for &r in &fz.rhs_rest {
            b.rhs[r as usize] = b.rhs_step[r as usize];
        }
    }

    fn fluxes(p: &Plan, x: &[f64], s0: &mut [f64]) {
        let l = &p.inds;
        let fb = l.phi_base as usize;
        for k in 0..l.l.len() {
            let mut phi = l.l[k] * x[l.br[k] as usize];
            for j in l.mptr[k] as usize..l.mptr[k + 1] as usize {
                phi += l.m[j] * x[l.other[j] as usize];
            }
            s0[fb + k] = phi;
        }
    }

    /// `charges` and the capacitors' `flow_soa` in one pass: the same expressions on the same
    /// values (`q0` is the value just stored), so the same bits. Capacitors to ground
    /// (`b == 0`, `a != 0`) take `q = c * x[a]`: with `x[0] = +0.0`, `x[a] - x[0]` is `x[a]`
    /// for every `x[a]` (also `-0.0`; NaN stays NaN), so the value is the same, without the
    /// second gather and subtraction. Runs of such capacitors are planned in `cseg`; when
    /// `x[0]` is not `+0.0` every capacitor takes the general expression.
    fn charges_flow(&self, p: &Plan, x: &[f64], sc: &StepCx, st: &mut [Vec<f64>; 4]) {
        let c = &p.caps;
        let n = c.c.len();
        let (qb, ib) = (c.q_base as usize, c.i_base as usize);
        let [s0, s1, s2, _] = st;
        let (q0, i0) = if qb < ib {
            let (lo, hi) = s0.split_at_mut(ib);
            (&mut lo[qb..qb + n], &mut hi[..n])
        } else {
            let (lo, hi) = s0.split_at_mut(qb);
            (&mut hi[..n], &mut lo[ib..ib + n])
        };
        let (q1, i1, q2) = (&s1[qb..qb + n], &s1[ib..ib + n], &s2[qb..qb + n]);
        let (cc, ca, cb, cg) = (&c.c[..n], &c.a[..n], &c.b[..n], &self.cg[..n]);
        let x0 = x[0].to_bits() == 0;
        for &[lo, hi, gnd] in &self.cseg {
            let r = lo as usize..hi as usize;
            if gnd != 0 && x0 {
                let m = r.len();
                let g = &cg[r.clone()][..m];
                cf_run(sc, r, q0, i0, q1, i1, q2, |k| g[k].0 * x[g[k].1 as usize]);
            } else {
                let m = r.len();
                let (c, a, b) = (
                    &cc[r.clone()][..m],
                    &ca[r.clone()][..m],
                    &cb[r.clone()][..m],
                );
                let q = |k: usize| c[k] * (x[a[k] as usize] - x[b[k] as usize]);
                cf_run(sc, r, q0, i0, q1, i1, q2, q);
            }
        }
    }

    fn charges(p: &Plan, x: &[f64], s0: &mut [f64]) {
        let c = &p.caps;
        let qb = c.q_base as usize;
        for k in 0..c.c.len() {
            s0[qb + k] = c.c[k] * (x[c.a[k] as usize] - x[c.b[k] as usize]);
        }
    }
}

impl TierImpl for T1 {
    const DEV: DevTier = DevTier::Fast;
    const LU: lu::Tier = lu::Tier::Tape;
    const POISON: bool = false;

    fn build(p: &Plan) -> Self {
        let atol = (0..p.n_unk)
            .map(|u| match p.unk_kind[u] {
                UnknownKind::Branch => p.opts.abstol,
                _ => p.opts.vntol,
            })
            .collect();
        let s = &p.sched;
        let n_slots = p.slot_diag.len();
        let step_slots: Vec<u32> = (0..n_slots as u32)
            .filter(|&t| !s.mat[1].range(t as usize).is_empty())
            .collect();
        let step_rows: Vec<u32> = (0..p.n_unk as u32)
            .filter(|&r| !s.rhs[1].range(r as usize).is_empty())
            .collect();
        let mut s3 = vec![false; n_slots];
        for &t in &step_slots {
            s3[t as usize] = true;
        }
        for (t, &d) in p.slot_diag.iter().enumerate() {
            s3[t] |= d;
        }
        for h in &p.holds {
            for &t in h.zero.iter().chain(std::iter::once(&h.diag)) {
                s3[t as usize] = true;
            }
        }
        let (mut s3_slots, mut s2_slots) = (Vec::new(), Vec::new());
        for &t in &s.non_iter_slots {
            if s3[t as usize] {
                s3_slots.push(t);
            } else {
                s2_slots.push(t);
            }
        }
        let k = crate::mt::plan_threads(p);
        let (fold, ib_t) = fold_parts_new(
            &s.iter_slots,
            &s.mat[2],
            n_slots,
            &s.iter_rows,
            &s.rhs[2],
            p.n_unk,
            k,
        );
        let mut ib_pos = vec![u32::MAX; n_slots];
        for (j, &t) in ib_t.iter().enumerate() {
            ib_pos[t as usize] = j as u32;
        }
        let fz = Fused::new(p, &step_slots, &step_rows, &s3_slots, &ib_pos);
        T1 {
            fz,
            fused_now: false,
            a0: 0.0,
            agg_last: None,
            keep_cells: false,
            atol,
            lte_q: p.lte.iter().map(|&(q, _)| q).collect(),
            lte_i: p.lte.iter().map(|&(_, i)| i).collect(),
            lte_parts: lte_split(lte_runs(&p.lte), k)
                .into_iter()
                .map(|r| (r, Box::new([[0.0; LTE_BLOCK]; 7])))
                .collect(),
            hbuf: vec![0.0; 2 * p.caps.c.len()],
            hist_l: vec![0.0; p.inds.l.len()],
            cg: p
                .caps
                .c
                .iter()
                .zip(&p.caps.a)
                .map(|(&c, &a)| (c, a))
                .collect(),
            cseg: cap_runs(&p.caps.a, &p.caps.b),
            ib: vec![0.0; ib_t.len()],
            ib_t,
            fold,
            step_slots_f: Split::new(&step_slots, &s.mat[1]),
            step_rows_f: Split::new(&step_rows, &s.rhs[1]),
            s3_slots,
            s2_slots,
            const_finite: true,
            step_fin: true,
            iter_fin: true,
        }
    }

    fn s2_fold(&mut self, p: &Plan, b: &mut Bufs) {
        let s = &p.sched;
        self.agg_last = None;
        for (t, v) in b.a_const.iter_mut().enumerate() {
            *v = fold_csr(0.0, &s.mat[0], t, &b.cells[0]);
        }
        for (t, v) in b.rhs_const.iter_mut().enumerate() {
            *v = fold_csr(0.0, &s.rhs[0], t, &b.cells[0]);
        }
        // targets without STEP contributions: A_step = A_const for the whole phase; non-ITER,
        // non-diagonal slots outside held rows: A = A_step (no diagGmin) for the whole phase
        b.a_step.copy_from_slice(&b.a_const);
        b.rhs_step.copy_from_slice(&b.rhs_const);
        for (v, &t) in self.ib.iter_mut().zip(&self.ib_t) {
            *v = b.a_const[t as usize];
        }
        for (init, ts) in self.fz.m_init.iter_mut().zip(&self.fz.m_slot) {
            for (v, &t) in init.iter_mut().zip(ts) {
                *v = b.a_const[t as usize];
            }
        }
        for &t in &self.s2_slots {
            b.a[t as usize] = b.a_const[t as usize];
        }
        // rows without STEP and ITER contributions keep this all phase (the fused S3 path
        // writes only STEP and held rows)
        b.rhs.copy_from_slice(&b.rhs_const);
        self.const_finite = finite_all(&b.a_const) & finite_all(&b.rhs_const);
    }

    fn s3_fold(&mut self, p: &Plan, b: &mut Bufs, gmin: f64) {
        if self.fused_now {
            self.s3_fused(p, b, gmin);
            return;
        }
        self.agg_last = None;
        let fin = self
            .step_slots_f
            .fold(&mut b.a_step, &b.a_const, &b.cells[1])
            + self
                .step_rows_f
                .fold(&mut b.rhs_step, &b.rhs_const, &b.cells[1]);
        self.step_fin = fin == 0.0;
        if gmin != 0.0 {
            for &t in &self.s3_slots {
                let t = t as usize;
                let v = b.a_step[t];
                b.a[t] = if p.slot_diag[t] { v + gmin } else { v };
            }
        } else {
            for &t in &self.s3_slots {
                b.a[t as usize] = b.a_step[t as usize];
            }
        }
        // rows without ITER contributions keep rhs_step for every iteration of the step
        b.rhs.copy_from_slice(&b.rhs_step);
        for (v, &t) in self.ib.iter_mut().zip(&self.ib_t) {
            *v = b.a_step[t as usize];
        }
    }

    fn iter_fold(&mut self, p: &Plan, b: &mut Bufs, gmin: f64) {
        let x = FoldIn {
            ib: &self.ib,
            cells: &b.cells[2],
            rhs_step: &b.rhs_step,
            diag: &p.slot_diag,
            gmin,
        };
        self.iter_fin = fold_parts(&self.fold, &mut b.a, 0, &mut b.rhs, 0, &x) == 0.0;
    }

    fn iter_fold_mt(&mut self, p: &Plan, b: &mut Bufs, gmin: f64, team: &Team) {
        let (n, k) = (team.members(), self.fold.len());
        if k < n {
            return self.iter_fold(p, b, gmin);
        }
        /// Member `m`: the parts `m*k/n..(m+1)*k/n`, their contiguous chunks of `A` and `rhs`.
        struct Job<'a> {
            parts: &'a [FoldPart],
            a: &'a mut [f64],
            a0: usize,
            rhs: &'a mut [f64],
            r0: usize,
            fin: f64,
        }
        let x = FoldIn {
            ib: &self.ib,
            cells: &b.cells[2],
            rhs_step: &b.rhs_step,
            diag: &p.slot_diag,
            gmin,
        };
        let mut jobs: Vec<Job<'_>> = Vec::with_capacity(n);
        let (mut a_rest, mut r_rest) = (&mut b.a[..], &mut b.rhs[..]);
        let (mut a0, mut r0) = (0usize, 0usize);
        for m in 0..n {
            let parts = &self.fold[m * k / n..(m + 1) * k / n];
            let last = parts.last().expect("k >= n: every member has a part");
            let (a, ar) = std::mem::take(&mut a_rest).split_at_mut(last.a.end - a0);
            let (rhs, rr) = std::mem::take(&mut r_rest).split_at_mut(last.r.end - r0);
            (a_rest, r_rest) = (ar, rr);
            jobs.push(Job {
                parts,
                a,
                a0,
                rhs,
                r0,
                fin: 0.0,
            });
            (a0, r0) = (last.a.end, last.r.end);
        }
        let f = |j: &mut Job<'_>| j.fin = fold_parts(j.parts, j.a, j.a0, j.rhs, j.r0, &x);
        team.run_each(&mut jobs, &f);
        self.iter_fin = jobs.iter().map(|j| j.fin).sum::<f64>() == 0.0;
    }

    fn step_finite(&self, _p: &Plan, _b: &Bufs) -> bool {
        // the STEP targets as written by `s3_fold` (the engine calls this right after it);
        // targets without STEP contributions hold the CONST values checked at S2
        self.const_finite & self.step_fin
    }

    fn iter_finite(&self, p: &Plan, b: &Bufs) -> bool {
        if !b.hold_dirty {
            // the ITER targets as written by `iter_fold` (no hold applied in this iteration;
            // restoring held rows writes only non-ITER targets)
            self.iter_fin
        } else {
            // held rows were rewritten after the fold: the targets' current values
            let s = &p.sched;
            finite_gather(&b.a, &s.iter_slots) + finite_gather(&b.rhs, &s.iter_rows) == 0.0
        }
    }

    fn x_finite(&self, x: &[f64]) -> bool {
        finite_all(x)
    }

    fn take_solution(&self, p: &Plan, b: &mut Bufs, test: bool) -> (bool, bool) {
        // x_new := sol by swapping the buffers (sol then holds the old x_new, which the next
        // solve overwrites); one pass: NaN/Inf test and, if `test`, the node test (its value is
        // only used when finite)
        b.sol[0] = 0.0;
        std::mem::swap(&mut b.x_new, &mut b.sol);
        let n = b.x_new.len() - 1;
        let xn = &b.x_new[1..=n];
        // integer counts of the lanes that pass (vectorizable, no serial FP add chain):
        // `|v| <= MAX` <=> v finite, the same verdict as `x_finite` (`v*0 == 0`)
        if !test {
            let fin: u64 = xn.iter().map(|&v| (v.abs() <= f64::MAX) as u64).sum();
            return (fin == n as u64, false);
        }
        let rt = p.opts.reltol;
        let (x, atol) = (&b.x[1..=n], &self.atol[1..=n]);
        let (mut fin, mut good) = (0u64, 0u64);
        for i in 0..n {
            let (v, o) = (xn[i], x[i]);
            let an = v.abs();
            let m = fmax(o.abs(), an);
            good += ((v - o).abs() <= rt * m + atol[i]) as u64;
            fin += (an <= f64::MAX) as u64;
        }
        let finite = fin == n as u64;
        (finite, finite && good == n as u64)
    }

    fn conv_test(&self, p: &Plan, old: &[f64], new: &[f64]) -> bool {
        let rt = p.opts.reltol;
        let mut ok = true;
        for i in 1..old.len() {
            let (o, n) = (old[i], new[i]);
            let (ao, an) = (o.abs(), n.abs());
            let m = if ao > an { ao } else { an };
            let tol = rt * m + self.atol[i];
            ok &= (n - o).abs() <= tol;
        }
        ok
    }

    fn lin_step(&mut self, p: &Plan, b: &mut Bufs, sc: &StepCx, op: bool) {
        let c = &p.caps;
        let n = c.c.len();
        let (hneg, hpos) = self.hbuf.split_at_mut(n);
        history_soa(sc, &b.st, c.q_base as usize, c.i_base as usize, hpos);
        for (m, &h) in hneg.iter_mut().zip(hpos.iter()) {
            *m = -h;
        }
        let cells = &mut b.cells[1];
        let a0 = sc.ag[0];
        self.fused_now = !op;
        self.a0 = a0;
        if op || self.keep_cells {
            for k in 0..n {
                cells[c.cell_a[k] as usize] = self.hbuf[k];
                cells[c.cell_b[k] as usize] = self.hbuf[n + k];
            }
            for g in &p.cagg {
                cells[g.cell as usize] = g.c_value(a0, op);
            }
        } else {
            // the cells the fused S3 fold does not read (see `Fused`)
            let fz = &self.fz;
            for &[cell, i] in &fz.c_rest {
                cells[cell as usize] = self.hbuf[i as usize];
            }
            for &g in &fz.agg_rest {
                let g = &p.cagg[g as usize];
                cells[g.cell as usize] = g.c_value(a0, op);
            }
        }
        let l = &p.inds;
        history_soa(
            sc,
            &b.st,
            l.phi_base as usize,
            l.v_base as usize,
            &mut self.hist_l,
        );
        for k in 0..self.hist_l.len() {
            cells[l.cell[k] as usize] = self.hist_l[k];
        }
        for g in &p.lagg {
            cells[g.cell as usize] = -(a0 * g.sum);
        }
    }

    fn lin_accept(&mut self, p: &Plan, b: &mut Bufs, sc: &StepCx) {
        self.charges_flow(p, &b.x, sc, &mut b.st);
        let l = &p.inds;
        Self::fluxes(p, &b.x, &mut b.st[0]);
        flow_soa(
            sc,
            &mut b.st,
            l.phi_base as usize,
            l.v_base as usize,
            l.l.len(),
        );
    }

    fn lin_init(&mut self, p: &Plan, b: &mut Bufs, uic: bool) {
        let c = &p.caps;
        Self::charges(p, &b.x, &mut b.st[0]);
        if uic {
            let qb = c.q_base as usize;
            for k in 0..c.c.len() {
                if !c.ic[k].is_nan() {
                    b.st[0][qb + k] = c.c[k] * c.ic[k];
                }
            }
        }
        let ib = c.i_base as usize;
        b.st[0][ib..ib + c.c.len()]
            .iter_mut()
            .for_each(|v| *v = 0.0);
        let l = &p.inds;
        Self::fluxes(p, &b.x, &mut b.st[0]);
        if !uic {
            crate::t0::ic_start_fluxes(p, &b.x, &mut b.st[0]);
        }
        let vb = l.v_base as usize;
        b.st[0][vb..vb + l.l.len()]
            .iter_mut()
            .for_each(|v| *v = 0.0);
    }

    fn lte_min(&mut self, _p: &Plan, b: &Bufs, l: &LteStep) -> LteMin {
        if l.ord == 1 {
            self.lte_scan::<true>(b, l)
        } else {
            self.lte_scan::<false>(b, l)
        }
    }

    fn lte_min_mt(&mut self, p: &Plan, b: &Bufs, l: &LteStep, team: &Team) -> LteMin {
        let (n, k) = (team.members(), self.lte_parts.len());
        if k < n {
            return self.lte_min(p, b, l);
        }
        let st = [&b.st[0][..], &b.st[1][..], &b.st[2][..], &b.st[3][..]];
        // member m: the parts m*k/n..(m+1)*k/n, its lanes' (fmin, NaN seen)
        let mut jobs: Vec<(&mut [LtePart], Lanes)> = Vec::with_capacity(n);
        let mut rest = &mut self.lte_parts[..];
        for m in 0..n {
            let (a, r) = std::mem::take(&mut rest).split_at_mut((m + 1) * k / n - m * k / n);
            rest = r;
            jobs.push((a, LANES0));
        }
        let ord1 = l.ord == 1;
        let f = |j: &mut (&mut [LtePart], Lanes)| {
            for (runs, g) in j.0.iter_mut() {
                let x = if ord1 {
                    lte_lanes::<true>(runs, st, l, g)
                } else {
                    lte_lanes::<false>(runs, st, l, g)
                };
                j.1 = lanes_min(j.1, x);
            }
        };
        team.run_each(&mut jobs, &f);
        let lanes = jobs.iter().fold(LANES0, |a, j| lanes_min(a, j.1));
        if ord1 {
            lte_finish::<true>(lanes, &self.lte_q, &self.lte_i, st, l)
        } else {
            lte_finish::<false>(lanes, &self.lte_q, &self.lte_i, st, l)
        }
    }
}

impl T1 {
    /// [`TierImpl::lte_min`] with the order resolved once, over the runs `lte_runs` (contiguous
    /// slices or gathered strided blocks, four lanes: the ratios vectorize, divisions included).
    /// Runs shorter than `LTE_SHORT` (device charge blocks, a few capacitors) skip the block
    /// machinery: their ratios are computed in place and spread over the four lanes.
    ///
    /// The ratios are the same expressions on the same values (`ratio_u`, no contraction), so
    /// every `r` has the bits of the sequential scan's. Only the min reduction is regrouped:
    /// lane `j` takes `fmin(acc_j, r)` (the sequential rule) over its states, then the lanes are
    /// combined. Without NaN, the sequential `fmin` chain ends at a minimal `r` (ties: the
    /// later one) or at `+inf` (no state below it); every grouping gives the same value, and
    /// two non-NaN values that compare equal have the same bits unless both are zeros. So the
    /// result is that of the sequential scan unless some `r` is NaN or the minimum is zero
    /// (`+0`/`-0` ties): those cases rescan sequentially (`lte_seq`), which is also the
    /// reference this path is checked against in debug builds.
    #[inline(always)]
    fn lte_scan<const ORD1: bool>(&mut self, b: &Bufs, l: &LteStep) -> LteMin {
        let st = [&b.st[0][..], &b.st[1][..], &b.st[2][..], &b.st[3][..]];
        let mut lanes = LANES0;
        for (runs, g) in &mut self.lte_parts {
            lanes = lanes_min(lanes, lte_lanes::<ORD1>(runs, st, l, g));
        }
        lte_finish::<ORD1>(lanes, &self.lte_q, &self.lte_i, st, l)
    }
}

/// States per block of `lte_scan_runs` (stack buffer of the ratios).
const LTE_BLOCK: usize = 64;

/// Runs shorter than this are scanned as one index list (`LteRuns::sq`; cost only: the gather,
/// block and lane-reduction set-up of a 2- or 3-state run cost more than its ratios).
const LTE_SHORT: usize = 8;

/// The LTE list split for `lte_scan_runs`: the runs `[q0, i0, n, s]` with `n >= LTE_SHORT`
/// (states `q0 + j*s` with flows `i0 + j*s`, `j < n`) and the states `(sq[k], si[k])` of the
/// shorter runs. Together they cover the list exactly once (order is irrelevant to the scan).
struct LteRuns {
    long: Vec<[u32; 4]>,
    sq: Vec<u32>,
    si: Vec<u32>,
}

/// Gathered values of a strided LTE block (q0..q3, then the flows at i in st[0], st[1]), then
/// the block's ratios (kept here: no per-call initialisation of a stack buffer).
type LteGather = [[f64; LTE_BLOCK]; 7];

/// One part of the LTE scan (MT-1): its runs and the scratch of its strided blocks.
type LtePart = (LteRuns, Box<LteGather>);

/// Four lanes' `fmin` of the LTE ratios, whether a lane saw a NaN ratio, and whether the scan
/// saw an unresolved state (`LteStep::ratio_u`; an `or` over all states, so any grouping).
type Lanes = ([f64; 4], [bool; 4], bool);

/// The lanes before any state.
const LANES0: Lanes = ([f64::INFINITY; 4], [false; 4], false);

/// Lane-wise `fmin` / or of two partial scans (of disjoint states).
#[inline(always)]
fn lanes_min(a: Lanes, b: Lanes) -> Lanes {
    (
        std::array::from_fn(|j| fmin(a.0[j], b.0[j])),
        std::array::from_fn(|j| a.1[j] | b.1[j]),
        a.2 | b.2,
    )
}

/// `T1::lte_scan` on the state vectors `st` (see there) over one run list.
#[cfg(test)]
fn lte_scan_runs<const ORD1: bool>(
    runs: &LteRuns,
    lq: &[u32],
    li: &[u32],
    st: [&[f64]; 4],
    l: &LteStep,
    g: &mut LteGather,
) -> LteMin {
    lte_finish::<ORD1>(lte_lanes::<ORD1>(runs, st, l, g), lq, li, st, l)
}

/// The result of the LTE scan from the lanes of all its parts (every state in exactly one):
/// their minimum, unless a ratio was NaN or the minimum is zero, which rescan sequentially
/// (`T1::lte_scan`: then every grouping of the `fmin` gives the sequential scan's bits).
#[inline(always)]
fn lte_finish<const ORD1: bool>(
    (acc, nan, unres): Lanes,
    lq: &[u32],
    li: &[u32],
    st: [&[f64]; 4],
    l: &LteStep,
) -> LteMin {
    let rmin = fmin(fmin(acc[0], acc[1]), fmin(acc[2], acc[3]));
    let res = if (nan[0] | nan[1] | nan[2] | nan[3]) || rmin == 0.0 {
        lte_seq::<ORD1>(lq, li, st, l)
    } else {
        (rmin, false, unres)
    };
    debug_assert_eq!(
        (res.0.to_bits(), res.1, res.2),
        {
            let s = lte_seq::<ORD1>(lq, li, st, l);
            (s.0.to_bits(), s.1, s.2)
        },
        "lte_scan differs from the sequential scan"
    );
    res
}

/// The lanes of the LTE ratios of the states of `runs`.
#[inline(always)]
fn lte_lanes<const ORD1: bool>(
    runs: &LteRuns,
    st: [&[f64]; 4],
    l: &LteStep,
    g: &mut LteGather,
) -> Lanes {
    let n = st[0].len();
    let (s0, s1, s2, s3) = (st[0], &st[1][..n], &st[2][..n], &st[3][..n]);
    let mut acc = [f64::INFINITY; 4];
    let mut nan = [false; 4];
    let mut unres = false;
    // the ratios of up to LTE_BLOCK states of a run into `buf` (a plain loop over slices: it
    // vectorizes), then the lanes' `fmin` over `buf`
    let (g, buf) = g
        .split_first_chunk_mut::<6>()
        .expect("LteGather has 7 rows");
    let buf = &mut buf[0];
    // the states of the short runs, four at a time: each lane's values gathered by index, the
    // four ratios side by side (they vectorize), lane j of a quadruple into acc[j]
    let (sq, si) = (&runs.sq[..], &runs.si[..runs.sq.len()]);
    let (mut cq, mut ci) = (sq.chunks_exact(4), si.chunks_exact(4));
    for (q4, i4) in (&mut cq).zip(&mut ci) {
        let ld = |s: &[f64], ix: &[u32]| -> [f64; 4] { std::array::from_fn(|j| s[ix[j] as usize]) };
        let (a0, a1, a2, j0, j1) = (ld(s0, q4), ld(s1, q4), ld(s2, q4), ld(s0, i4), ld(s1, i4));
        // order 1 reads no q3
        let a3 = if ORD1 { [0.0; 4] } else { ld(s3, q4) };
        for j in 0..4 {
            let (r, u) = l.ratio_u::<ORD1>([a0[j], a1[j], a2[j], a3[j]], j0[j], j1[j]);
            unres |= u;
            nan[j] |= r.is_nan();
            acc[j] = fmin(acc[j], r);
        }
    }
    for (&q, &i) in cq.remainder().iter().zip(ci.remainder()) {
        let (q, i) = (q as usize, i as usize);
        let q3 = if ORD1 { 0.0 } else { s3[q] };
        let (r, u) = l.ratio_u::<ORD1>([s0[q], s1[q], s2[q], q3], s0[i], s1[i]);
        unres |= u;
        nan[0] |= r.is_nan();
        acc[0] = fmin(acc[0], r);
    }
    for &[q0, i0, m, sd] in &runs.long {
        let (mut q0, mut i0, mut m, sd) = (q0 as usize, i0 as usize, m as usize, sd as usize);
        while m > 0 {
            let b = m.min(LTE_BLOCK);
            let out = &mut buf[..b];
            if sd == 1 {
                let (a0, a1, a2) = (&s0[q0..q0 + b], &s1[q0..q0 + b], &s2[q0..q0 + b]);
                // order 1 reads no q3 (`a2` stands in, unread)
                let a3 = if ORD1 { a2 } else { &s3[q0..q0 + b] };
                let (j0, j1) = (&s0[i0..i0 + b], &s1[i0..i0 + b]);
                unres |= lte_ratios::<ORD1>([a0, a1, a2, a3], j0, j1, l, out);
            } else {
                // strided run: gather the block's values (the same values, so the same ratios)
                let (qe, ie) = (q0 + (b - 1) * sd, i0 + (b - 1) * sd);
                let src = [&s0[q0..=qe], &s1[q0..=qe], &s2[q0..=qe], &s3[q0..=qe]];
                let nq = if ORD1 { 3 } else { 4 };
                for (gv, sv) in g.iter_mut().zip(src).take(nq) {
                    for k in 0..b {
                        gv[k] = sv[k * sd];
                    }
                }
                let (si0, si1) = (&s0[i0..=ie], &s1[i0..=ie]);
                for k in 0..b {
                    g[4][k] = si0[k * sd];
                    g[5][k] = si1[k * sd];
                }
                let [g0, g1, g2, g3, g4, g5] = &*g;
                let a3 = if ORD1 { &g2[..b] } else { &g3[..b] };
                unres |= lte_ratios::<ORD1>(
                    [&g0[..b], &g1[..b], &g2[..b], a3],
                    &g4[..b],
                    &g5[..b],
                    l,
                    out,
                );
            }
            let mut ch = out.chunks_exact(4);
            for c in &mut ch {
                for j in 0..4 {
                    nan[j] |= c[j].is_nan();
                    acc[j] = fmin(acc[j], c[j]);
                }
            }
            for &v in ch.remainder() {
                nan[0] |= v.is_nan();
                acc[0] = fmin(acc[0], v);
            }
            (q0, i0, m) = (q0 + b * sd, i0 + b * sd, m - b);
        }
    }
    (acc, nan, unres)
}

/// The LTE ratios of one block (`a`: q0..q3 histories, `j0`, `j1`: the flows) into `out`
/// (a plain loop over slices: it vectorizes, divisions included); whether a state was
/// unresolved.
#[inline(always)]
fn lte_ratios<const ORD1: bool>(
    a: [&[f64]; 4],
    j0: &[f64],
    j1: &[f64],
    l: &LteStep,
    out: &mut [f64],
) -> bool {
    let b = out.len();
    let (a0, a1, a2, a3) = (&a[0][..b], &a[1][..b], &a[2][..b], &a[3][..b]);
    let (j0, j1) = (&j0[..b], &j1[..b]);
    let mut unres = false;
    for k in 0..b {
        let q3 = if ORD1 { 0.0 } else { a3[k] };
        let (r, u) = l.ratio_u::<ORD1>([a0[k], a1[k], a2[k], q3], j0[k], j1[k]);
        out[k] = r;
        unres |= u;
    }
    unres
}

/// The sequential LTE scan: states `(lq[k], li[k])` in order, one `fmin` chain (the T0
/// sequence).
#[cold]
fn lte_seq<const ORD1: bool>(lq: &[u32], li: &[u32], st: [&[f64]; 4], l: &LteStep) -> LteMin {
    let mut rmin = f64::INFINITY;
    let mut nan = false;
    let mut unres = false;
    let n = st[0].len();
    let (s0, s1, s2, s3) = (st[0], &st[1][..n], &st[2][..n], &st[3][..n]);
    for (&q, &i) in lq.iter().zip(li) {
        let (q, i) = (q as usize, i as usize);
        let (r, u) = l.ratio_u::<ORD1>([s0[q], s1[q], s2[q], s3[q]], s0[i], s1[i]);
        nan |= r.is_nan();
        unres |= u;
        // same selection expression and sequence as T0 (signed-zero ties included)
        rmin = fmin(rmin, r);
    }
    (rmin, nan, unres)
}

/// `r` in `k` parts of about equal state counts (MT-1; runs may be cut anywhere: every state
/// stays in exactly one part, and the scan's result does not depend on the order or grouping
/// of its states, see `T1::lte_scan`). `k == 1`: `r` itself.
fn lte_split(r: LteRuns, k: usize) -> Vec<LteRuns> {
    if k <= 1 {
        return vec![r];
    }
    let total: usize = r.long.iter().map(|x| x[2] as usize).sum::<usize>() + r.sq.len();
    let goal = total.div_ceil(k).max(1);
    let mut parts: Vec<LteRuns> = (0..k)
        .map(|_| LteRuns {
            long: Vec::new(),
            sq: Vec::new(),
            si: Vec::new(),
        })
        .collect();
    let (mut j, mut room) = (0usize, goal);
    for &[q0, i0, n, s] in &r.long {
        let (mut q0, mut i0, mut n) = (q0, i0, n as usize);
        while n > 0 {
            let take = n.min(room);
            parts[j].long.push([q0, i0, take as u32, s]);
            (q0, i0, n, room) = (
                q0 + take as u32 * s,
                i0 + take as u32 * s,
                n - take,
                room - take,
            );
            if room == 0 && j + 1 < k {
                (j, room) = (j + 1, goal);
            } else if room == 0 {
                room = usize::MAX;
            }
        }
    }
    for (&q, &i) in r.sq.iter().zip(&r.si) {
        parts[j].sq.push(q);
        parts[j].si.push(i);
        room -= 1;
        if room == 0 && j + 1 < k {
            (j, room) = (j + 1, goal);
        } else if room == 0 {
            room = usize::MAX;
        }
    }
    parts
}

/// The LTE states as runs (`guards::strided_runs`), split at `LTE_SHORT` (see `LteRuns`).
fn lte_runs(lte: &[(u32, u32)]) -> LteRuns {
    let mut r = LteRuns {
        long: Vec::new(),
        sq: Vec::new(),
        si: Vec::new(),
    };
    for [_, q0, i0, n, s] in crate::guards::strided_runs(lte) {
        if n as usize >= LTE_SHORT {
            r.long.push([q0, i0, n, s]);
        } else {
            for j in 0..n {
                r.sq.push(q0 + j * s);
                r.si.push(i0 + j * s);
            }
        }
    }
    r
}

#[cfg(test)]
mod lte_tests {
    use super::{lte_runs, lte_scan_runs, lte_seq};
    use crate::coeffs::LteStep;
    use fs_ir::Method;

    /// Deterministic generator.
    struct Lcg(u64);
    impl Lcg {
        fn next(&mut self) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            self.0 >> 11
        }
        fn f(&mut self) -> f64 {
            (self.next() as f64 / (1u64 << 53) as f64) * 2.0 - 1.0
        }
    }

    /// The run-based, four-lane scan returns the bits of the sequential scan: random states in
    /// runs of mixed length (caps: consecutive q and i; device charges: stride 5, i = q + 1),
    /// repeated values (ties), and the special cases that take the sequential fallback (NaN,
    /// zero ratios of both signs, infinities).
    #[test]
    fn lte_scan_matches_sequential() {
        let mut g = Lcg(7);
        let mut checked = 0;
        let mut gb = [[0.0; super::LTE_BLOCK]; 7];
        for case in 0..400 {
            let n_st = 600;
            let mut st: [Vec<f64>; 4] = Default::default();
            for v in st.iter_mut() {
                *v = (0..n_st).map(|_| g.f() * 1e-9).collect();
            }
            // a few repeated values: equal ratios in different lanes
            if case % 3 == 0 {
                for k in 0..n_st / 2 {
                    for v in st.iter_mut() {
                        v[2 * k + 1] = v[2 * k];
                    }
                }
            }
            let mut lte: Vec<(u32, u32)> = Vec::new();
            // every fourth case: short runs only (the in-place path below LTE_SHORT)
            let short = case % 4 == 3;
            let ncap = (g.next() % if short { 8 } else { 120 }) as u32;
            for k in 0..ncap {
                lte.push((k, 200 + k));
            }
            let ndev = (g.next() % if short { 8 } else { 40 }) as u32;
            for k in 0..ndev {
                lte.push((400 + 5 * k, 401 + 5 * k));
            }
            match case % 7 {
                // NaN state
                1 if !lte.is_empty() => st[0][lte[0].0 as usize] = f64::NAN,
                // infinite history
                2 if !lte.is_empty() => st[2][lte[lte.len() / 2].0 as usize] = f64::INFINITY,
                _ => {}
            }
            let runs = lte_runs(&lte);
            let lq: Vec<u32> = lte.iter().map(|x| x.0).collect();
            let li: Vec<u32> = lte.iter().map(|x| x.1).collect();
            let s = [&st[0][..], &st[1][..], &st[2][..], &st[3][..]];
            for ord in 1..=2u32 {
                for &(trtol, abstol) in &[(7.0, 1e-12), (0.0, 1e-12), (-0.0, 1e-12), (-7.0, 0.0)] {
                    let d = [1e-6, 2e-6, 1.5e-6, 0.0, 0.0, 0.0, 0.0];
                    let l = LteStep::new(Method::Trap, ord, &d, trtol, 1e-3, abstol, 1e-14);
                    let (a, b) = if ord == 1 {
                        (
                            lte_scan_runs::<true>(&runs, &lq, &li, s, &l, &mut gb),
                            lte_seq::<true>(&lq, &li, s, &l),
                        )
                    } else {
                        (
                            lte_scan_runs::<false>(&runs, &lq, &li, s, &l, &mut gb),
                            lte_seq::<false>(&lq, &li, s, &l),
                        )
                    };
                    assert_eq!(
                        (a.0.to_bits(), a.1, a.2),
                        (b.0.to_bits(), b.1, b.2),
                        "case {case} ord {ord}"
                    );
                    // MT-1: the scan in parts (`lte_split`), lanes combined, gives the same bits
                    for k in [2usize, 3, 8] {
                        let parts = super::lte_split(lte_runs(&lte), k);
                        let cnt: usize = parts
                            .iter()
                            .map(|r| {
                                r.sq.len() + r.long.iter().map(|x| x[2] as usize).sum::<usize>()
                            })
                            .sum();
                        assert_eq!(cnt, lte.len(), "every state in exactly one part");
                        let mut lanes = super::LANES0;
                        for r in &parts {
                            let x = if ord == 1 {
                                super::lte_lanes::<true>(r, s, &l, &mut gb)
                            } else {
                                super::lte_lanes::<false>(r, s, &l, &mut gb)
                            };
                            lanes = super::lanes_min(lanes, x);
                        }
                        let c = if ord == 1 {
                            super::lte_finish::<true>(lanes, &lq, &li, s, &l)
                        } else {
                            super::lte_finish::<false>(lanes, &lq, &li, s, &l)
                        };
                        assert_eq!(
                            (c.0.to_bits(), c.1, c.2),
                            (b.0.to_bits(), b.1, b.2),
                            "case {case} ord {ord} parts {k}"
                        );
                    }
                    checked += 1;
                }
            }
        }
        assert_eq!(checked, 400 * 8);
    }
}

#[cfg(test)]
mod fold_tests {
    use super::{Split, fold_csr};
    use crate::plan::Csr;

    /// `Split::fold` / `fold_base` (single cells, packed multi-cell groups incl. counts above
    /// `PACK_K` and empty targets) write the bits of the per-target CSR fold, and the
    /// finiteness reduction is 0 iff every written value is finite.
    #[test]
    fn split_fold_matches_csr() {
        let mut s = 12345u64;
        let mut next = move || {
            s = s
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            s >> 33
        };
        for case in 0..200 {
            let nt = 1 + (next() % 60) as usize;
            let nc = 1 + (next() % 300) as usize;
            let (mut ptr, mut cell) = (vec![0u32], Vec::new());
            for _ in 0..nt {
                let k = match next() % 6 {
                    0 => 0,
                    1 | 2 => 1,
                    3 => 2 + next() % 3,
                    4 => 5 + next() % 4,
                    _ => 9 + next() % 7,
                };
                for _ in 0..k {
                    cell.push((next() % nc as u64) as u32);
                }
                ptr.push(cell.len() as u32);
            }
            let csr = Csr { ptr, cell };
            let mut cells: Vec<f64> = (0..nc).map(|_| (next() as f64 - 2e9) * 1.3e-7).collect();
            if case % 9 == 4 {
                cells[(next() % nc as u64) as usize] = f64::NAN;
            }
            if case % 9 == 7 {
                cells[(next() % nc as u64) as usize] = f64::INFINITY;
            }
            let init: Vec<f64> = (0..nt).map(|_| (next() as f64 - 2e9) * 0.7e-9).collect();
            let targets: Vec<u32> = (0..nt as u32).filter(|_| next() % 4 != 0).collect();
            let sp = Split::new(&targets, &csr);
            let want: Vec<(u32, u64)> = targets
                .iter()
                .map(|&t| {
                    let v = fold_csr(init[t as usize], &csr, t as usize, &cells);
                    (t, v.to_bits())
                })
                .collect();
            let all_fin = want.iter().all(|&(_, b)| f64::from_bits(b).is_finite());
            let mut dst = vec![0.0; nt];
            let fin = sp.fold(&mut dst, &init, &cells);
            for &(t, b) in &want {
                assert_eq!(dst[t as usize].to_bits(), b, "fold case {case} target {t}");
            }
            assert_eq!(fin == 0.0, all_fin, "fold finiteness case {case}");
            let order = sp.order();
            let base: Vec<f64> = order.iter().map(|&t| init[t as usize]).collect();
            let diag = vec![false; nt];
            let mut a = vec![0.0; nt];
            let fin = sp.fold_base::<false>(&mut a, &base, &cells, &diag, 0.0);
            for &(t, b) in &want {
                assert_eq!(
                    a[t as usize].to_bits(),
                    b,
                    "fold_base case {case} target {t}"
                );
            }
            assert_eq!(fin == 0.0, all_fin, "fold_base finiteness case {case}");
        }
    }

    /// The folds index without bounds checks behind per-call length asserts: every slice one
    /// element shorter than a target or cell index of the split needs must panic (release
    /// builds too: the asserts are `assert!`), and exact lengths must not.
    #[test]
    fn split_folds_reject_short_slices() {
        use std::panic::{AssertUnwindSafe, catch_unwind};
        // targets: 0 -> one cell (3), 1 -> cells (0, 5), 2 -> cells (1, 2), 3 -> one cell (4):
        // the largest cell index (5) lies in a packed multi-cell group, the largest target is
        // single-cell
        let csr = Csr {
            ptr: vec![0, 1, 3, 5, 6],
            cell: vec![3, 0, 5, 1, 2, 4],
        };
        let sp = Split::new(&[0, 1, 2, 3], &csr);
        let (nt, nc) = (4, 6);
        let fold = |nd: usize, ni: usize, nx: usize| {
            catch_unwind(AssertUnwindSafe(|| {
                let mut dst = vec![0.0; nd];
                sp.fold(&mut dst, &vec![1.0; ni], &vec![2.0; nx])
            }))
            .is_ok()
        };
        assert!(fold(nt, nt, nc));
        assert!(!fold(nt - 1, nt, nc), "short dst");
        assert!(!fold(nt, nt - 1, nc), "short init");
        assert!(!fold(nt, nt, nc - 1), "short cells");
        let fold_base = |na: usize, nb: usize, nx: usize, ng: usize| {
            catch_unwind(AssertUnwindSafe(|| {
                let mut a = vec![0.0; na];
                let diag = vec![true; ng];
                sp.fold_base::<true>(&mut a, &vec![1.0; nb], &vec![2.0; nx], &diag, 1e-12)
            }))
            .is_ok()
        };
        assert!(fold_base(nt, nt, nc, nt));
        assert!(!fold_base(nt - 1, nt, nc, nt), "short a");
        assert!(!fold_base(nt, nt - 1, nc, nt), "short base");
        assert!(!fold_base(nt, nt, nc - 1, nt), "short cells");
        assert!(!fold_base(nt, nt, nc, nt - 1), "short diag");
    }
}

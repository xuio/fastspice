//! Runtime buffers and the per-tier engine. The shared controller (Newton,
//! OP, step control, guards) drives an [`Engine`]; [`Rt`] is the engine of one tier, generic over
//! the tier's arithmetic loops ([`TierImpl`]: T0 in `t0.rs`, T1 in `t1.rs`); `check.rs` runs two
//! engines in lockstep.

use fs_dev::api::{
    Class, Decisions, Group, IterCx, Phase, PhaseCx, States, StepCx, Tier as DevTier,
};
use fs_spec::breakpoints::BreakTable;
use fs_spec::fmin;

use crate::check::DiffReport;
use crate::coeffs::LteStep;
use crate::jit::LuStage;
use crate::lu;
use crate::mtpool::Team;
use crate::plan::{Plan, SaveCol, class_rank};

/// Outcome of one Newton iteration (S4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum IterOut {
    Ok {
        noncon: u32,
        convfail: u32,
        /// Node convergence test passed (only evaluated when requested; includes G7).
        conv: bool,
        /// The convergence was granted by G7 (attainable precision).
        g7: bool,
        /// G7 also waived the failing device convergence tests (`convfail > 0`).
        waived: bool,
        /// G7 was evaluated but its estimate had no significant digits (`g7_meaningful`).
        g7_void: bool,
        /// G17: the backward error of this (acceptable) iterate's solve exceeded `G17_OMEGA`.
        g17_fired: bool,
        /// G17: the refined iterate replaced it (a polish within the node tolerance, or an S1
        /// candidate whose acceptance test follows).
        g17_kept: bool,
        /// G17: the refined iterate replaced a converged iterate from which it is farther than
        /// the node tolerance; the iteration counts as not converged (Newton continues).
        g17_cont: bool,
        /// G17: refinement solves of this iteration.
        g17_refines: u8,
        /// G17: the backward error before refinement (bits; 0 when not fired).
        g17_omega: u64,
        /// G17: this iterate was a candidate (it may be accepted, no device limited).
        g17_cand: bool,
        /// G17: its backward error was computed (a scheduled check).
        g17_checked: bool,
        /// G17: it was checked because the growth indicator fired (not on the schedule).
        g17_grown: bool,
        /// G17: the computed backward error exceeded `G17_WATCH` (the analysis checks every
        /// further candidate).
        g17_watch: bool,
        /// G17: a componentwise-only failure whose probe was skipped because the factors use a
        /// fresh order or no reorder is allowed (the probe looks for stale pivot orders only):
        /// counted, so the skip stays visible.
        g17_cw_skipped: bool,
        /// incidence (report-only, `Rt::g17_cw` only): a checked candidate whose normwise
        /// backward error passed `G17_OMEGA` while the componentwise one (the probe's) failed,
        /// whether the probe ran or was skipped.
        g17_cw_hidden: bool,
        /// significance (report-only, `Rt::g17_cw` only): a hidden candidate whose
        /// componentwise refinement gives a finite iterate outside the node-test tolerance of
        /// the unrefined one (a skipped probe's refinement runs on a copy).
        g17_cw_sig: bool,
        /// G17 error-bound gate: a forward-error bound was estimated for a hidden
        /// candidate's componentwise refinement (in the sticky mode: for any refinement of
        /// this iteration that left the node tolerance).
        g17_ferr: bool,
        /// G17 error-bound gate: the refinement moved some unknown beyond its node
        /// tolerance and beyond `G17_FERR_MARGIN` times the bound; the check failed on it.
        /// Engages (or keeps engaged) the sticky error-bound mode (`G17Cx::cw_on`).
        g17_cw_prov: bool,
        /// G19 events of this iteration (`G19_TRIAL`, `G19_ENGAGE`, `G19_REFINED`,
        /// `G19_RELEVANT` bits).
        g19: u8,
        /// G17 stall rule: the candidate was a node-test-failed iteration from
        /// `G17_STALL_ITER` on (checked every time).
        g17_stall: bool,
        /// (counts only): residual row passes over `A` this iteration made for G19, G17
        /// and G7 (refinement loops not counted), and those the fused pass saved.
        res_passes: u8,
        res_saved: u8,
    },
    /// Numeric pivot failure without a reorder in this iteration: reorder and repeat.
    PivotFail,
    /// G17 re-pivot (`fs_g17repivot`): refinement did not converge; the pivot threshold was
    /// raised: reorder and repeat the iteration. `g17_fired` and `g17_refines` as in `Ok`: the
    /// firing counts in `g17` like every other one (s3adevA12: a guard's firing count
    /// covers every firing).
    Repivot { g17_fired: bool, g17_refines: u8 },
    /// G17 reorder: a converged iterate's refinement lay outside the node tolerance under a
    /// pivot order not computed in this Newton attempt: reorder and repeat the iteration
    /// (`g17_fired`, `g17_refines` as for `Repivot`).
    /// `g17_ferr`, `g17_cw_prov` as in `Ok` (a provable refinement under a stale order
    /// ends here; it is counted, and the repeated iteration under the fresh order decides
    /// whether the sticky mode engages).
    Reorder {
        g17_fired: bool,
        g17_refines: u8,
        g17_ferr: bool,
        g17_cw_prov: bool,
    },
    /// Singular even after reordering: the unknown (IR id) of the LU's failing column, 0 if
    /// the LU did not name one.
    Singular(u32),
    /// G1: a device reported an evaluation error.
    Eval(u32),
    /// G1: non-finite stamp or iterate.
    NonFinite,
    /// A device did not write a declared cell (T0 check of the device contract).
    Unwritten(u32),
    /// Check mode: tiers differ.
    Mismatch,
    /// G14: a reorder's LU program exceeds the size budget (nothing allocated); ends the run.
    TooLarge(fs_lu::LuSize),
}

/// The tier-specific arithmetic. Everything here must produce identical bits across tiers.
pub(crate) trait TierImpl {
    const DEV: DevTier;
    const LU: lu::Tier;
    /// Poison device cells before evaluation and verify every declared cell was written.
    const POISON: bool;
    fn build(p: &Plan) -> Self;
    /// S2: `A_const`, `rhs_const` from the CONST cells.
    fn s2_fold(&mut self, p: &Plan, b: &mut Bufs);
    /// S3: `A_step`, `rhs_step` from the STEP cells; non-ITER part of `A` (+ diagGmin).
    fn s3_fold(&mut self, p: &Plan, b: &mut Bufs, gmin: f64);
    /// S4: `A` (ITER part + diagGmin) and `rhs` from the ITER cells.
    fn iter_fold(&mut self, p: &Plan, b: &mut Bufs, gmin: f64);
    /// `iter_fold` on the MT-1 team (`crate::mt`): the same values (every target is folded
    /// from its own cells in its own order by exactly one member). Default: serial.
    fn iter_fold_mt(&mut self, p: &Plan, b: &mut Bufs, gmin: f64, _team: &Team) {
        self.iter_fold(p, b, gmin)
    }
    /// `A_step` and `rhs_step` finite (G1). Call right after `s3_fold` (T1 returns the verdict
    /// it computed while folding).
    fn step_finite(&self, p: &Plan, b: &Bufs) -> bool;
    /// `A` and `rhs` finite (G1), given `step_finite` held. Call right after `iter_fold` and
    /// `apply_holds` (T1 returns the fold's verdict unless a hold was applied: `hold_dirty`).
    fn iter_finite(&self, p: &Plan, b: &Bufs) -> bool;
    fn x_finite(&self, x: &[f64]) -> bool;
    /// Node convergence test.
    fn conv_test(&self, p: &Plan, old: &[f64], new: &[f64]) -> bool;
    /// `x_new = sol` (`sol[0]` is 0), then `(finite, conv)`: `x_finite(x_new)` and, if `test` and finite,
    /// `conv_test(x, x_new)`. T1 fuses the three passes; the results are the same.
    fn take_solution(&self, p: &Plan, b: &mut Bufs, test: bool) -> (bool, bool) {
        b.x_new[0] = 0.0;
        b.x_new[1..].copy_from_slice(&b.sol[1..]);
        if !self.x_finite(&b.x_new) {
            return (false, false);
        }
        (true, test && self.conv_test(p, &b.x, &b.x_new))
    }
    /// Core STEP cells: linear C/L aggregates (`Agg::c_value`: `ag0*Csum`, in OP phases the
    /// OP capacitor conductance), `-ag0*Lsum` and history RHS.
    fn lin_step(&mut self, p: &Plan, b: &mut Bufs, sc: &StepCx, op: bool);
    /// S5: `q0 = C*v`, `i0` (and flux/voltage of inductors) at the converged x.
    fn lin_accept(&mut self, p: &Plan, b: &mut Bufs, sc: &StepCx);
    /// After the OP / `uic` initialization: `q0 = C*v` (with `uic`: `C*IC` where an instance
    /// IC is given), `i0 = 0`; inductors `phi0` from x (the controller puts `ic=` into x).
    fn lin_init(&mut self, p: &Plan, b: &mut Bufs, uic: bool);
    /// Minimum LTE ratio over the LTE states, whether any ratio was NaN, and whether any state's
    /// divided difference was unresolved (roundoff, `LteStep::ratio_u`).
    fn lte_min(&mut self, p: &Plan, b: &Bufs, l: &LteStep) -> LteMin;
    /// `lte_min` on the MT-1 team: the same result (bits included). Default: serial.
    fn lte_min_mt(&mut self, p: &Plan, b: &Bufs, l: &LteStep, _team: &Team) -> LteMin {
        self.lte_min(p, b, l)
    }
}

/// `TierImpl::lte_min`'s result: (minimum ratio, a ratio was NaN, a state was unresolved).
pub type LteMin = (f64, bool, bool);

/// `Engine::lte_who` tag of a device group's own `trunc` estimate.
pub const LTE_WHO_GROUP: u32 = 1 << 31;

/// ownership seal (debug and test builds only; release builds carry none and run no
/// check). The api.rs exact-skip contract lets a T1 group leave its ITER (and STEP) cells
/// unwritten because the core never writes the device cells `1..n_dev_cells[k]` of those
/// classes itself. The seal records their bits after every evaluation of the class
/// ([`Rt::unwritten`]) and compares them before the next one ([`Rt::poison`], ahead of T0's
/// poison): a core write in between panics, naming the class, cell and instance.
#[cfg(any(debug_assertions, test))]
/// The per-class bit buffers are reused across evaluations (`armed` marks a live seal), so
/// a debug run allocates no more often than a release run (tests/alloc.rs).
#[derive(Default)]
pub(crate) struct OwnSeal {
    bits: [Vec<u64>; 3],
    armed: [bool; 3],
}

/// Test-only deliberate core write: when armed with a class rank, the next
/// [`Rt::poison`] of that class first overwrites the first device cell of a sealed array, as
/// a core write between two loads would.
#[cfg(test)]
pub(crate) mod seal_poke {
    thread_local! {
        pub(crate) static ARM: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
    }
}

/// Runtime state of one engine (sized at S2; the time loop never allocates).
pub(crate) struct Bufs {
    /// Current iterate x_{k-1} (after `commit`: the newest), IR unknown order, x[0] = 0.
    pub x: Vec<f64>,
    pub x_new: Vec<f64>,
    pub a_const: Vec<f64>,
    pub a_step: Vec<f64>,
    pub a: Vec<f64>,
    pub rhs_const: Vec<f64>,
    pub rhs_step: Vec<f64>,
    pub rhs: Vec<f64>,
    /// `[0, solution]` (the LU solves `sol[1..]` in place; index 0 is never written).
    pub sol: Vec<f64>,
    pub cells: [Vec<f64>; 3],
    /// ownership seal (debug and test builds only, [`OwnSeal`]).
    #[cfg(any(debug_assertions, test))]
    pub seal: OwnSeal,
    /// S0..S3.
    pub st: [Vec<f64>; 4],
    pub dec_bits: Vec<bool>,
    pub dec_cross: Vec<f64>,
    pub groups: Vec<(usize, Box<dyn Group>)>,
    /// Indices into `groups` of the groups that can ask for a B-source trip cut
    /// (`Group::btrip_mindt` finite), in group order; fixed per run.
    pub btrip_g: Vec<u32>,
    /// The groups with a source that can jump an edge (`Group::edge_arm`).
    pub edge_g: Vec<u32>,
    pub lu: crate::lublk::RealLu,
    pub ordered: bool,
    /// The current order is a singular recovery's (pivtol 0): its factorizations
    /// keep pivtol 0, since T1's partial refactor does not re-check the pivots of unchanged
    /// columns, which passed only with pivtol 0 (T0 ≡ T1, probes core/piv_r16, piv_r22).
    pub recovered: bool,
    pub snap_x: Vec<f64>,
    pub snap_s0: Vec<f64>,
    /// G7 scratch (LU dimension).
    pub g7: Vec<f64>,
    /// (op.rs `op_loose`): G7 with the wide limit for node voltages.
    pub g7_loose: bool,
    /// G17 scratch: residual, then correction (LU dimension), and the unrefined iterate.
    pub g17_r: Vec<f64>,
    pub g17_x: Vec<f64>,
    /// G17 componentwise probe: the LU solve's own scratch (LU dimension + 1).
    pub g17_ys: Vec<f64>,
    pub g17_xs: Vec<f64>,
    /// G17 pivot-move indicator baseline: reciprocal pivots of the last factorization of the
    /// current order whose check passed (empty: none yet).
    pub g17_piv: Vec<f64>,
    /// G17 exact-Newton mode of the current Newton attempt (after a continuation).
    pub g17_att: bool,
    /// G17 error-bound gate: the exact-Newton mode of this attempt was entered (or
    /// extended) by the gate, so componentwise failures are refined too.
    pub g17_att_cw: bool,
    /// G17 error bound: per-row bound numerator `f` and the estimator's vector (LU
    /// dimension).
    pub g17_f: Vec<f64>,
    pub g17_v: Vec<f64>,
    /// G17: candidates still checked unconditionally after the last LU reorder.
    pub g17_warm: u32,
    /// G17 re-pivot: lower bound of the reorder's `pivrel` (0 until a re-pivot).
    pub pivrel_floor: f64,
    /// G17 reorder: the LU was reordered in the current Newton attempt.
    pub g17_ordered: bool,
    /// G7 per-device waiver: x_{k-2} (copied from `x_new` before the solve of iteration k when
    /// G7 may act) and the CONVFAIL count of each group's last evaluation (position in
    /// `groups`).
    pub x_km2: Vec<f64>,
    pub grp_convfail: Vec<u32>,
    /// A hold zeroed slots since the last S3 materialization (T1 must restore them).
    pub hold_dirty: bool,
    /// The phase's values of the `Plan::src_scaled` CONST cells (captured at S2) and the
    /// scale `srcfact` they are folded with now (1 outside source stepping).
    pub src_orig: Vec<f64>,
    pub src_k: f64,
    /// Device current probes (`Plan::probes`): values of the last output row, and per group
    /// with saved probes (position in `groups`, first probe, count).
    pub probe_vals: Vec<f64>,
    pub probe_groups: Vec<(usize, u32, u32)>,
    /// `Engine::forget_loads` was called and no load (S3/S4) ran since: an output row reads
    /// the STEP and ITER cells as zeros (a fresh engine's), while the arrays themselves keep
    /// the groups' last values (api.rs exact-skip contract: the core never writes them).
    pub loads_forgotten: bool,
    /// The ITER cells the plain port-current columns read (`PortCol::mat_cells`/`rhs_cells`
    /// of class ITER), sorted, distinct (empty: no such column, the S1 hooks do nothing), and
    /// their values as kept by [`Engine::port_cells_keep`].
    pub port_snap_idx: Vec<u32>,
    pub port_snap: Vec<f64>,
    /// Node pseudo-capacitance of the pseudo-transient OP method 10. (op.rs): the BE
    /// conductance `C/h` (0 = off), the last accepted point it pulls towards, and the (diagonal
    /// slot, row) of every voltage unknown whose slot and row are both ITER (built on first use).
    /// Kept last: cold data, off the hot fields' cache lines.
    pub pcap_g: f64,
    pub pcap_x: Vec<f64>,
    pub pcap_slots: Vec<(u32, u32)>,
}

pub(crate) fn is_op(phase: Phase) -> bool {
    matches!(phase, Phase::DcOp | Phase::TranOp)
}

/// OP holds (`Hold`): `.nodeset` rows in the INITJCT/INITFIX iterations of DC
/// phases, then `.ic` rows in every transient-OP iteration. Shared by all tiers: assignments
/// only (plus the products `1e10 * value * src_fact` / `value * src_fact`), after the fold and
/// diagGmin. A released hold restores the slots T1 materialized at S3 with the S3 expression.
pub(crate) fn apply_holds(p: &Plan, b: &mut Bufs, ic: &IterCx, gmin: f64) {
    use fs_dev::api::Init;
    let dc = is_op(ic.mode.phase);
    let ns_on = dc && matches!(ic.mode.init, Init::Jct | Init::Fix);
    let ic_on = p.run.ic_hold(ic.mode.phase);
    // `.ic` in the `.op`/`.ac`/`.noise` OP: a Norton hold (LTspice probe series q7), exact in
    // the transient OP
    let ic_norton = ic.mode.phase == Phase::DcOp;
    let sf = ic.step.src_fact;
    if b.hold_dirty {
        // restore every held row (non-ITER slots: the S3 materialization; non-ITER RHS rows:
        // rhs_step; ITER slots and rows were just refolded)
        for h in &p.holds {
            if !p.row_iter[h.row as usize] {
                b.rhs[h.row as usize] = b.rhs_step[h.row as usize];
            }
            for &s in h.zero.iter().chain(std::iter::once(&h.diag)) {
                let s = s as usize;
                if !p.slot_iter[s] {
                    let v = b.a_step[s];
                    b.a[s] = if gmin != 0.0 && p.slot_diag[s] {
                        v + gmin
                    } else {
                        v
                    };
                }
            }
        }
        b.hold_dirty = false;
    }
    for h in &p.holds {
        if !(if h.nodeset { ns_on } else { ic_on }) {
            continue;
        }
        let r = h.row as usize;
        if !h.nodeset && ic_norton {
            b.a[h.diag as usize] += crate::plan::IC_OP_HOLD_G;
            b.rhs[r] += crate::plan::IC_OP_HOLD_G * h.value * sf;
            b.hold_dirty = true;
            continue;
        }
        for &s in &h.zero {
            b.a[s as usize] = 0.0;
        }
        if h.big {
            b.a[h.diag as usize] = crate::plan::HOLD_BIG_G;
            b.rhs[r] = crate::plan::HOLD_BIG_G * h.value * sf;
        } else {
            b.a[h.diag as usize] = 1.0;
            b.rhs[r] = h.value * sf;
        }
        b.hold_dirty = true;
    }
}

/// Node pseudo-capacitance (op.rs 10.): backward Euler of a capacitor
/// `C` from a voltage unknown to ground, `a[diag] += C/h`, `rhs[row] += (C/h) * x_prev`.
/// Shared by all tiers, after the fold and diagGmin (before the OP holds, which never act in
/// the pseudo transient's `Tran` phase). Only unknowns whose diagonal slot AND row are ITER
/// carry it (`Engine::pseudo_caps`): every tier refolds exactly those each iteration (T0 all
/// slots and rows, T1 its ITER parts) and the LU's partial refactor and per-step forward
/// prefix (T1 LU) cover exactly those, so nothing needs restoring and T0 ≡ T1 holds. A slot or
/// row without ITER contributions is materialized at S3 only (T1: only the step-dependent
/// ones), so a change there would persist into later solves in one tier alone.
/// Cold and out of line: only method 10. calls it, so it stays out of every other
/// Newton iteration's code.
#[cold]
#[inline(never)]
pub(crate) fn apply_pcap(b: &mut Bufs) {
    let g = b.pcap_g;
    for &(s, r) in &b.pcap_slots {
        let (s, r) = (s as usize, r as usize);
        b.a[s] += g;
        b.rhs[r] += g * b.pcap_x[r];
    }
}

// G7 attainable precision: `e = |A^-1 r|` with `r_i = eps * (sum_j |A_ij||x_j| +
// |b_i|)` (one extra solve with the current LU; row sums in ascending slot order), converged if
// `|x_k - x_{k-1}| <= reltol*max(|x_k|,|x_{k-1}|) + atol + e` for every unknown. Shared code:
// the LU tiers solve bit-identically. Called with `b.x` = x_{k-1}, `b.x_new` = x_k: the
// estimate is `g7_estimate`, the test `g7_node_test`, the per-device waiver `g7_waivable`.

/// G7 per-device waiver: every group with CONVFAIL reports exactly
/// as many instances as it counted ([`Group::convfail_insts`]), and every reported instance's
/// inputs (the columns of its ITER matrix cells, `Plan::iter_cols`) moved within their
/// attainable precision over the iteration its test measured: `|x_{k-1,j} - x_{k-2,j}| <=
/// e_j` (`e` from [`g7_estimate`]; no tolerance term: a change within the node tolerance but
/// above roundoff is a real non-convergence the device test exists to catch). An instance
/// without ITER matrix cells is never waived.
pub(crate) fn g7_waivable(p: &Plan, b: &Bufs) -> bool {
    for (k, (_, g)) in b.groups.iter().enumerate() {
        let cf = b.grp_convfail[k];
        if cf == 0 {
            continue;
        }
        let mut n = 0u32;
        let mut ok = true;
        g.convfail_insts(&mut |inst| {
            n += 1;
            let i = inst as usize;
            if i + 1 >= p.iter_cols_ptr.len() {
                ok = false;
                return;
            }
            let cols = &p.iter_cols[p.iter_cols_ptr[i] as usize..p.iter_cols_ptr[i + 1] as usize];
            ok &= !cols.is_empty();
            for &j in cols {
                let j = j as usize;
                ok &= (b.x[j] - b.x_km2[j]).abs() <= b.g7[j - 1].abs();
            }
        });
        if n != cf || !ok {
            return false;
        }
    }
    true
}

/// G7: the attainable-precision estimate `e` into `b.g7` (LU dimension, index `unknown - 1`).
pub(crate) fn g7_estimate(p: &Plan, b: &mut Bufs) {
    g7_rows(rows(p), &b.a, &b.x_new, &b.rhs, &mut b.g7);
    g7_solve(b);
}

/// The matrix rows a residual pass reads: CSR over unknown ids (`Plan::row_ptr`, `row_slots`,
/// `row_cols`, slots ascending per row). Slices, so the passes are testable without a plan.
#[derive(Clone, Copy)]
pub(crate) struct Rows<'a> {
    pub n_unk: usize,
    pub ptr: &'a [u32],
    pub slots: &'a [u32],
    pub cols: &'a [u32],
}

/// G23: residual `r = rhs - A x` in double-double (TwoProduct by FMA, TwoSum; one
/// rounding per row), into `r_out` (LU dimension). `fs_libm::fma` is correctly rounded on every
/// platform (hardware or libm), so the result is bitwise the same everywhere.
fn dd_residual(m: Rows, a: &[f64], x: &[f64], rhs: &[f64], r_out: &mut [f64]) {
    for r in 1..m.n_unk {
        let (lo, hi) = (m.ptr[r] as usize, m.ptr[r + 1] as usize);
        let (mut s, mut c) = (rhs[r], 0.0f64);
        for (&sl, &col) in m.slots[lo..hi].iter().zip(&m.cols[lo..hi]) {
            let (av, xv) = (a[sl as usize], x[col as usize]);
            let p = -(av * xv);
            let pe = fs_libm::fma(-av, xv, -p);
            let t = s + p;
            let bp = t - s;
            c += ((s - (t - bp)) + (p - bp)) + pe;
            s = t;
        }
        r_out[r - 1] = s + c;
    }
}

fn rows(p: &Plan) -> Rows<'_> {
    Rows {
        n_unk: p.n_unk,
        ptr: &p.row_ptr,
        slots: &p.row_slots,
        cols: &p.row_cols,
    }
}

/// G7 row bounds `eps * (sum_j |A_ij||x_j| + |rhs_i|)` into `out` (LU dimension).
pub(crate) fn g7_rows(m: Rows, a: &[f64], x: &[f64], rhs: &[f64], out: &mut [f64]) {
    let eps = fs_spec::guards::G7_EPS;
    for r in 1..m.n_unk {
        let mut acc = 0.0;
        let (lo, hi) = (m.ptr[r] as usize, m.ptr[r + 1] as usize);
        for (&s, &c) in m.slots[lo..hi].iter().zip(&m.cols[lo..hi]) {
            acc += a[s as usize].abs() * x[c as usize].abs();
        }
        out[r - 1] = eps * (acc + rhs[r].abs());
    }
}

/// G7: the solve half of [`g7_estimate`], on the row bounds already in `b.g7` (written by
/// [`residual_fused`] for the same `x_new`).
pub(crate) fn g7_solve(b: &mut Bufs) {
    b.lu.solve(&mut b.g7);
    // the full solve reused fs-lu's forward scratch: recompute the per-step forward prefix of
    // the L rows (same inputs, same bits) so the next `solve_iter` stays exact
    b.lu.solve_step(&b.rhs_step[1..]);
}

/// G17 context of an iteration (set by Newton): `s1` = the iterate may be accepted by the
/// FSSPEC-2 S1 test; `cont` = the per-analysis budget of G17 continuations is not spent;
/// `reorder` = the per-analysis budget of G17 reorders is not spent;
/// `check` = Newton's schedule asks for the backward error of a candidate (watch mode or the
/// sampling grid; the engine adds the first `G17_WARM` candidates after each LU reorder).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct G17Cx {
    pub s1: bool,
    pub cont: bool,
    pub reorder: bool,
    pub check: bool,
    /// G19: refinement of every transient solve is engaged in this analysis.
    pub g19: bool,
    /// G17 sticky error-bound mode: engaged in this analysis, every Newton
    /// attempt starts in exact-Newton mode on both measures.
    pub cw_on: bool,
}

/// G19 event bits of an iteration ([`IterOut::Ok`] `g19`): a trial refinement ran (not
/// engaged); it engaged the analysis; the solve was refined while engaged (or by the engaging
/// trial); the correction exceeded the node tolerance.
pub(crate) const G19_TRIAL: u8 = 1;
pub(crate) const G19_ENGAGE: u8 = 2;
pub(crate) const G19_REFINED: u8 = 4;
pub(crate) const G19_RELEVANT: u8 = 8;

/// G17 test: the backward error exceeds `G17_OMEGA` or is NaN.
#[inline]
fn g17_fails(om: f64) -> bool {
    om.is_nan() || om > fs_spec::guards::G17_OMEGA
}

/// G17 backward errors of the iterate `x_new` for the system `A x = rhs` of this
/// iteration: per row `r_i = rhs_i - sum_j A_ij x_j`, `d_i = |rhs_i| + sum_j |A_ij||x_j|` and
/// `a_i = max_j |A_ij|` (slots in ascending order per row, plain IEEE operations: identical bits
/// in every tier and on every platform). Returns `(normwise, componentwise)`: normwise `max_i
/// |r_i| / max_i d_i` (0 when every `r_i` is 0; NaN when an `r_i` or `d_i` is not finite), which
/// drives the watch mode, the indicator baseline and refinement; componentwise
/// `max_i |r_i| / e_i` with `e_i = d_i` where `d_i > tau_i =
/// G17_TAU * n * eps * (a_i ||x||_inf + |rhs_i|)`, else `e_i = d_i + a_i ||x||_inf` (Arioli,
/// Demmel, Duff 1989: invariant to row scaling, the fallback keeps rows with a near-zero `d_i`
/// from reporting roundoff as error; NaN as normwise or when `||x||_inf` is not finite), which
/// only decides whether a probe refinement may change the outcome (see `iterate`). Leaves `r` in
/// `g17_r` (LU dimension) for a refinement solve.
pub(crate) fn g17_residual(p: &Plan, b: &mut Bufs) -> (f64, f64) {
    g17_rows(rows(p), &b.a, &b.x_new, &b.rhs, &mut b.g17_r)
}

/// [`g17_residual`] on slices (`r` into `r_out`, LU dimension).
pub(crate) fn g17_rows(
    m: Rows,
    a: &[f64],
    x: &[f64],
    rhs: &[f64],
    r_out: &mut [f64],
) -> (f64, f64) {
    let mut xmax = 0.0f64;
    for &v in &x[1..m.n_unk] {
        xmax = fs_spec::fmax(xmax, v.abs());
    }
    let tau_n = fs_spec::guards::G17_TAU * (m.n_unk - 1) as f64 * f64::EPSILON;
    let (mut rmax, mut dmax, mut om) = (0.0f64, 0.0f64, 0.0f64);
    let mut nan = false;
    for r in 1..m.n_unk {
        let (lo, hi) = (m.ptr[r] as usize, m.ptr[r + 1] as usize);
        let (mut acc, mut den, mut amax) = (rhs[r], rhs[r].abs(), 0.0f64);
        for (&s, &c) in m.slots[lo..hi].iter().zip(&m.cols[lo..hi]) {
            let av = a[s as usize];
            let t = av * x[c as usize];
            acc -= t;
            den += t.abs();
            amax = fs_spec::fmax(amax, av.abs());
        }
        r_out[r - 1] = acc;
        nan |= acc.is_nan() || den.is_nan();
        rmax = fs_spec::fmax(rmax, acc.abs());
        dmax = fs_spec::fmax(dmax, den);
        if acc != 0.0 {
            let ax = amax * xmax;
            let e = if den > tau_n * (ax + rhs[r].abs()) {
                den
            } else {
                den + ax
            };
            om = fs_spec::fmax(om, acc.abs() / e);
        }
    }
    let norm = if nan {
        f64::NAN
    } else if rmax == 0.0 {
        0.0
    } else {
        rmax / dmax
    };
    let comp = if nan || xmax.is_nan() { f64::NAN } else { om };
    (norm, comp)
}

/// G19: componentwise backward error of the iterate `x_new`, `max_i |r_i| / d_i`
/// over the rows with `d_i > 0` (`r_i`, `d_i` as in [`g17_residual`], same operation order;
/// NaN when an operand is not finite); leaves `r` in `g17_r` for a refinement solve. Unlike
/// G17's normwise ratio it is not diluted by an unrelated row of a much larger scale.
pub(crate) fn g19_residual(p: &Plan, b: &mut Bufs) -> f64 {
    g19_rows(rows(p), &b.a, &b.x_new, &b.rhs, &mut b.g17_r)
}

/// [`g19_residual`] on slices (`r` into `r_out`, LU dimension).
pub(crate) fn g19_rows(m: Rows, a: &[f64], x: &[f64], rhs: &[f64], r_out: &mut [f64]) -> f64 {
    let mut om = 0.0f64;
    let mut nan = false;
    for r in 1..m.n_unk {
        let (lo, hi) = (m.ptr[r] as usize, m.ptr[r + 1] as usize);
        let (mut acc, mut den) = (rhs[r], rhs[r].abs());
        for (&s, &c) in m.slots[lo..hi].iter().zip(&m.cols[lo..hi]) {
            let t = a[s as usize] * x[c as usize];
            acc -= t;
            den += t.abs();
        }
        r_out[r - 1] = acc;
        nan |= acc.is_nan() || den.is_nan();
        if den > 0.0 {
            om = fs_spec::fmax(om, acc.abs() / den);
        }
    }
    if nan { f64::NAN } else { om }
}

/// One row pass over `A x_new = rhs` for an iteration that needs several of the residual
/// measures (a G19 trial, the G17 stall check and the G7 estimate of one iteration used
/// to read `A` three times): G17's `(normwise, componentwise)` errors exactly as
/// [`g17_residual`], G19's error exactly as [`g19_residual`] (the same `r_i` and `d_i`) and,
/// with `g7`, G7's row bounds `eps * (sum_j |A_ij||x_j| + |rhs_i|)` into `b.g7` exactly as the
/// first loop of [`g7_estimate`] (`|A_ij||x_j|` equals `|A_ij x_j|` bitwise: IEEE rounding is
/// sign-symmetric). Each quantity keeps its own accumulator with the same operations in the
/// same slot order, so every result is bitwise the one of the separate functions. Leaves `r`
/// in `g17_r`. Returns `(g17 normwise, g17 componentwise, g19)`.
pub(crate) fn residual_fused(p: &Plan, b: &mut Bufs, g7: bool) -> (f64, f64, f64) {
    let g7 = if g7 { Some(&mut b.g7[..]) } else { None };
    fused_rows(rows(p), &b.a, &b.x_new, &b.rhs, &mut b.g17_r, g7)
}

/// [`residual_fused`] on slices (`r` into `r_out`, the G7 row bounds into `g7`).
pub(crate) fn fused_rows(
    m: Rows,
    a: &[f64],
    x: &[f64],
    rhs: &[f64],
    r_out: &mut [f64],
    mut g7: Option<&mut [f64]>,
) -> (f64, f64, f64) {
    let mut xmax = 0.0f64;
    for &v in &x[1..m.n_unk] {
        xmax = fs_spec::fmax(xmax, v.abs());
    }
    let tau_n = fs_spec::guards::G17_TAU * (m.n_unk - 1) as f64 * f64::EPSILON;
    let eps = fs_spec::guards::G7_EPS;
    let (mut rmax, mut dmax, mut om, mut om19) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
    let mut nan = false;
    for r in 1..m.n_unk {
        let (lo, hi) = (m.ptr[r] as usize, m.ptr[r + 1] as usize);
        let (mut acc, mut den, mut amax) = (rhs[r], rhs[r].abs(), 0.0f64);
        let mut s7 = 0.0f64;
        for (&s, &c) in m.slots[lo..hi].iter().zip(&m.cols[lo..hi]) {
            let av = a[s as usize];
            let t = av * x[c as usize];
            acc -= t;
            den += t.abs();
            s7 += t.abs();
            amax = fs_spec::fmax(amax, av.abs());
        }
        r_out[r - 1] = acc;
        if let Some(g) = g7.as_deref_mut() {
            g[r - 1] = eps * (s7 + rhs[r].abs());
        }
        nan |= acc.is_nan() || den.is_nan();
        rmax = fs_spec::fmax(rmax, acc.abs());
        dmax = fs_spec::fmax(dmax, den);
        if acc != 0.0 {
            let ax = amax * xmax;
            let e = if den > tau_n * (ax + rhs[r].abs()) {
                den
            } else {
                den + ax
            };
            om = fs_spec::fmax(om, acc.abs() / e);
        }
        if den > 0.0 {
            om19 = fs_spec::fmax(om19, acc.abs() / den);
        }
    }
    let norm = if nan {
        f64::NAN
    } else if rmax == 0.0 {
        0.0
    } else {
        rmax / dmax
    };
    let comp = if nan || xmax.is_nan() { f64::NAN } else { om };
    (norm, comp, if nan { f64::NAN } else { om19 })
}

/// G7 precondition: the estimate describes a solution with
/// significant digits. For each unknown kind (node voltages, branch currents) the largest `e`
/// of that kind is at most `G7_E_REL` times the largest `|x_k|` of that kind; NaN fails. A
/// near-singular matrix (e.g. a step far below the time constants of the circuit) gives an `e`
/// as large as the solution or larger, and the node test with `e` would then accept any
/// iterate. In a transient (`tran`) branch currents may also be uncertain by `G7_TRAN_E_ABSTOL *
/// abstol`: after an edge in a quiet circuit they are all still near 0.
pub(crate) fn g7_meaningful(p: &Plan, b: &Bufs, tran: bool) -> bool {
    // per kind (node, branch) the running maxima in scalars, updated by selects: the same
    // `fmax` sequence per kind as indexing a 2-array by kind, without its store-to-load chain
    let (mut en, mut eb, mut xn, mut xb) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
    for i in 1..p.n_unk {
        let br = matches!(p.unk_kind[i], fs_ir::UnknownKind::Branch);
        let e = b.g7[i - 1].abs();
        if e.is_nan() {
            return false;
        }
        let xa = b.x_new[i].abs();
        let (e_n, x_n) = (fs_spec::fmax(en, e), fs_spec::fmax(xn, xa));
        let (e_b, x_b) = (fs_spec::fmax(eb, e), fs_spec::fmax(xb, xa));
        (en, xn) = if br { (en, xn) } else { (e_n, x_n) };
        (eb, xb) = if br { (e_b, x_b) } else { (eb, xb) };
    }
    let rel = fs_spec::guards::G7_E_REL;
    let rel_n = if b.g7_loose {
        fs_spec::guards::G7_LOOSE_E_REL
    } else {
        rel
    };
    let floor = if tran {
        fs_spec::guards::G7_TRAN_E_ABSTOL * p.opts.abstol
    } else {
        0.0
    };
    en <= rel_n * xn && eb <= fs_spec::fmax(rel * xb, floor)
}

/// G17 componentwise probe move test: the
/// refinement moved some unknown by more than `reltol * s_kind + atol_kind`, `s_kind` the largest
/// `max(|old_i|, |new_i|)` over the unknowns of its kind (node voltages with `vntol`, branch
/// currents with `abstol`), as G7 scales per kind. The Newton node test scales by the unknown
/// itself, so a near-zero unknown (a constraint row's branch current, solved as -2.4e-7 A of
/// roundoff where the largest branch current is 4e-4 A) fired the probe on roundoff
/// (a corpus deck: 9.1M firings). A stale pivot that matters moves a solution of
/// its kind's scale. Both slices finite.
pub(crate) fn g17_cw_moved(p: &Plan, old: &[f64], new: &[f64]) -> bool {
    let o = &p.opts;
    g17_cw_moved_by(
        &p.unk_kind[..p.n_unk],
        old,
        new,
        o.reltol,
        o.vntol,
        o.abstol,
    )
}

/// [`g17_cw_moved`] over explicit unknown kinds (index 0, ground, is skipped) and tolerances.
pub(crate) fn g17_cw_moved_by(
    kind: &[fs_ir::UnknownKind],
    old: &[f64],
    new: &[f64],
    reltol: f64,
    vntol: f64,
    abstol: f64,
) -> bool {
    let br = |i: usize| matches!(kind[i], fs_ir::UnknownKind::Branch);
    let (mut sn, mut sb) = (0.0f64, 0.0f64);
    for i in 1..kind.len() {
        let s = fs_spec::fmax(old[i].abs(), new[i].abs());
        if br(i) {
            sb = fs_spec::fmax(sb, s);
        } else {
            sn = fs_spec::fmax(sn, s);
        }
    }
    let (tn, tb) = (reltol * sn + vntol, reltol * sb + abstol);
    (1..kind.len()).any(|i| (new[i] - old[i]).abs() > if br(i) { tb } else { tn })
}

/// G17 error bound: estimate of the
/// forward-error bound of the iterate `x_new` of the system of this iteration, `FERR = || |A^-1|
/// f ||_inf` with `f_i = |r_i| + (m_i + 1) eps d_i` (`r`, `d` as in [`g17_residual`], `m_i` the
/// entries of row i: LAPACK dgerfs, the second term bounds the rounding of the residual itself).
/// `FERR = ||B||_1` for `B = diag(f) A^-T`, estimated by Hager-Higham in a fixed 4 solves with
/// the current LU (`B (1/n)`, `B^T sign`, `B e_j` at the largest entry, Higham's alternating
/// vector `2 ||B v||_1 / (3n)`); the estimate is a lower bound, in practice within a factor 3.
/// Scratch solves only (the LU's forward-reuse state stays); NaN when an operand is not finite.
pub(crate) fn g17_ferr(p: &Plan, b: &mut Bufs) -> f64 {
    let eps = f64::EPSILON;
    let mut nan = false;
    {
        let (a, x) = (&b.a[..], &b.x_new[..]);
        for r in 1..p.n_unk {
            let (lo, hi) = (p.row_ptr[r] as usize, p.row_ptr[r + 1] as usize);
            let (mut acc, mut den) = (b.rhs[r], b.rhs[r].abs());
            for (&s, &c) in p.row_slots[lo..hi].iter().zip(&p.row_cols[lo..hi]) {
                let t = a[s as usize] * x[c as usize];
                acc -= t;
                den += t.abs();
            }
            let f = acc.abs() + ((hi - lo) as f64 + 1.0) * eps * den;
            nan |= f.is_nan();
            b.g17_f[r - 1] = f;
        }
    }
    let n = p.n;
    if nan || n == 0 {
        return if nan { f64::NAN } else { 0.0 };
    }
    // ||B v||_1 for the v in `g17_v` (overwritten by A^-T v)
    let bnorm = |b: &mut Bufs| -> f64 {
        b.lu.solve_transposed_scratch(&mut b.g17_v, &mut b.g17_ys, &mut b.g17_xs);
        let mut s = 0.0f64;
        for (v, f) in b.g17_v.iter().zip(&b.g17_f) {
            s += (f * v).abs();
        }
        s
    };
    b.g17_v.fill(1.0 / n as f64);
    let e1 = bnorm(b);
    // B^T sign(B v) = A^-1 (f * sign(f * A^-T v)); f >= 0, so sign(A^-T v) (+1 at 0)
    for (v, f) in b.g17_v.iter_mut().zip(&b.g17_f) {
        *v = if *v >= 0.0 { *f } else { -*f };
    }
    b.lu.solve_scratch(&mut b.g17_v, &mut b.g17_ys, &mut b.g17_xs);
    let (mut j, mut zmax) = (0usize, -1.0f64);
    for (i, v) in b.g17_v.iter().enumerate() {
        if v.abs() > zmax {
            (j, zmax) = (i, v.abs());
        }
    }
    b.g17_v.fill(0.0);
    b.g17_v[j] = 1.0;
    let e2 = bnorm(b);
    let den = if n > 1 { (n - 1) as f64 } else { 1.0 };
    for (i, v) in b.g17_v.iter_mut().enumerate() {
        let m = 1.0 + i as f64 / den;
        *v = if i % 2 == 0 { m } else { -m };
    }
    let e3 = 2.0 * bnorm(b) / (3.0 * n as f64);
    if e1.is_nan() || e2.is_nan() || e3.is_nan() || zmax.is_nan() {
        return f64::NAN;
    }
    fs_spec::fmax(fs_spec::fmax(e1, e2), e3)
}

/// G17 error-bound gate: some unknown moved from `old` (unrefined) to `new`
/// (refined) beyond its node-test tolerance (`reltol * max(|old|, |new|)` plus `vntol` or
/// `abstol`) and beyond `G17_FERR_MARGIN * ferr`. False for a NaN bound.
pub(crate) fn g17_cw_provable(p: &Plan, old: &[f64], new: &[f64], ferr: f64) -> bool {
    if ferr.is_nan() || ferr < 0.0 {
        return false;
    }
    let o = &p.opts;
    let lim = fs_spec::guards::G17_FERR_MARGIN * ferr;
    (1..p.n_unk).any(|i| {
        let atol = match p.unk_kind[i] {
            fs_ir::UnknownKind::Branch => o.abstol,
            _ => o.vntol,
        };
        let d = (new[i] - old[i]).abs();
        d > o.reltol * fs_spec::fmax(old[i].abs(), new[i].abs()) + atol && d > lim
    })
}

/// G7 node test: `|x_k - x_{k-1}| <= tol + e` for every unknown (`e` from [`g7_estimate`]).
pub(crate) fn g7_node_test(p: &Plan, b: &Bufs) -> bool {
    let o = &p.opts;
    let mut ok = true;
    for i in 1..p.n_unk {
        let (old, new) = (b.x[i], b.x_new[i]);
        let atol = match p.unk_kind[i] {
            fs_ir::UnknownKind::Branch => o.abstol,
            _ => o.vntol,
        };
        let tol = o.reltol * fs_spec::fmax(old.abs(), new.abs()) + atol + b.g7[i - 1].abs();
        ok &= (new - old).abs() <= tol;
    }
    ok
}

/// The IR unknown of the column an LU error names (LU column `c` is unknown `c + 1`); 0 if the
/// error names none.
pub(crate) fn lu_err_unknown(e: &fs_lu::LuError) -> u32 {
    let col = match *e {
        fs_lu::LuError::StructurallySingular { col }
        | fs_lu::LuError::Pivot { col, .. }
        | fs_lu::LuError::Singular { col }
        | fs_lu::LuError::InvalidPattern { col, .. } => col,
        fs_lu::LuError::TooLarge(_) => return 0,
    };
    col.checked_add(1).unwrap_or(0)
}

/// Poison pattern for unwritten-cell detection (a NaN payload no arithmetic produces).
const POISON_BITS: u64 = 0x7ff4_dead_beef_0001;

pub(crate) fn states_mut(st: &mut [Vec<f64>; 4]) -> States<'_> {
    let [s0, s1, s2, s3] = st;
    States {
        s0,
        hist: [s1, s2, s3],
    }
}

/// Step-factor cache entries for dt-only circuits: the step grid has 4 levels per
/// octave, two integration orders, plus restart steps; fs-lu caps it by its memory budget.
const STEP_CACHE_ENTRIES: usize = 64;

/// FNV-1a over 64-bit words.
#[derive(Clone, Copy)]
pub(crate) struct Fnv(pub u64);

impl Fnv {
    pub fn new() -> Self {
        Fnv(0xcbf2_9ce4_8422_2325)
    }
    #[inline]
    pub fn word(&mut self, w: u64) {
        self.0 = (self.0 ^ w).wrapping_mul(0x100_0000_01b3);
    }
    pub fn f64s(&mut self, v: &[f64]) {
        for x in v {
            self.word(x.to_bits());
        }
    }
}

/// What the controller needs from a tier (or from two tiers in lockstep).
pub(crate) trait Engine {
    fn plan(&self) -> &Plan;
    /// S2 (once per analysis phase): groups' `begin_phase`, CONST evaluation and fold.
    fn s2(&mut self, phase: Phase) -> Result<(), String>;
    /// S3: STEP evaluation and fold, `diagGmin`. Errors: `NonFinite` (G1) or `Unwritten`.
    fn s3(&mut self, sc: &StepCx, gmin: f64) -> Result<(), IterOut>;
    /// After `s3` returned `NonFinite` (G1): where, for the stop message ([`nonfinite_where`]).
    fn nonfinite_where(&self) -> String;
    /// One Newton iteration: [`Engine::load`] then [`Engine::solve`]. `g7`: G7 may grant
    /// convergence (iteration >= G7_MIN_ITER).
    fn iterate(
        &mut self,
        ic: &IterCx,
        gmin: f64,
        reorder: bool,
        test: bool,
        g7: bool,
        g17c: G17Cx,
    ) -> IterOut {
        match self.load(ic) {
            Ok((noncon, convfail, _)) => {
                self.solve(ic, gmin, reorder, test, g7, g17c, noncon, convfail)
            }
            Err(o) => o,
        }
    }
    /// The load of an iteration: every group's ITER evaluation at the current iterate (cells,
    /// states, decisions; counted as a load). `(noncon, convfail, lin_fail)` (the last only
    /// with `ic.lin_check`, FSSPEC-2 S1) or the failure (`Eval`, `Unwritten`, check-mode
    /// `Mismatch`).
    fn load(&mut self, ic: &IterCx) -> Result<(u32, u32, u32), IterOut>;
    /// How many of the last load's CONVFAIL are function
    /// tests of nonlinear sources (`Group::fn_test`), and the first such instance.
    fn fn_failed(&self) -> (u32, Option<fs_ir::InstId>);
    /// The rest of an iteration after [`Engine::load`]: fold, holds, factor, solve (counted),
    /// solution, convergence test (with G7).
    #[allow(clippy::too_many_arguments)]
    fn solve(
        &mut self,
        ic: &IterCx,
        gmin: f64,
        reorder: bool,
        test: bool,
        g7: bool,
        g17c: G17Cx,
        noncon: u32,
        convfail: u32,
    ) -> IterOut;
    /// Accept the last iterate: x <- x_new.
    fn commit(&mut self);
    /// G13 non-root verification: called after `commit`, the largest KCL
    /// residual `|rhs - A x|` over the node rows of the last load at the iterate it was loaded
    /// at; a row below `G13N_ROUND` x its roundoff counts as zero. With an unlimited load this
    /// is the circuit's residual at that iterate. Reads only.
    fn kcl_resid(&self) -> f64;
    fn x(&self) -> &[f64];
    /// NONCON of the last load from region flips and from cut-limited devices (4.2 16).
    fn noncon_split(&self) -> (u32, u32);
    fn state(&self, k: usize) -> &[f64];
    fn decisions(&self) -> &[bool];
    /// The decisions' crossing values of the last load (`fs_dev::api::Decisions::cross`).
    fn dec_cross(&self) -> &[f64];
    /// The located decisions (`Group::start_decisions`) at the current solution and
    /// `t = 0`, bits and crossing values, after an operating point found by inspection.
    fn start_decisions(&self) -> (Vec<bool>, Vec<f64>);
    fn zero(&mut self);
    /// The start of a transient after a skipped OP (tran.rs): the outputs of the last
    /// load (STEP/ITER cells as an output row reads them until the next load, device probe
    /// currents) and the older state vectors back to a fresh engine's zeros, as at a `uic`
    /// start. Without it the t = 0 row's port currents were the failed OP's last iterate's
    /// (an external deck, whose rows 0-1 changed with the methods that failed
    /// before the skip). The cell arrays themselves are not touched (api.rs exact-skip
    /// contract).
    fn forget_loads(&mut self);
    fn set_x(&mut self, x: &[f64]);
    /// Writes the unknowns in place: `f` gets the vector (the predictor without a scratch
    /// copy; `f` must write every entry it means to set, as `set_x` would).
    fn set_x_with(&mut self, f: &mut dyn FnMut(&mut [f64]));
    fn snapshot(&mut self);
    fn restore(&mut self);
    /// G13n save-and-undo hold (C2): saves everything an iteration changes
    /// (unknowns, loads, states, decisions, G17 and LU-order flags, load/solve counters) in a
    /// slot of its own (`snapshot` is the OP methods' slot). The LU's numeric factor is not
    /// saved: every later solve refactors it (its order: `NFail`-side `g13n_inexact`).
    fn g13n_save(&mut self);
    /// Before the load of an OP/DC FLOAT iteration that may end in a G13n trigger: saves the
    /// load's inputs that the load itself overwrites (unknowns, states, decisions), so that
    /// `g13n_restore` can repeat that load.
    fn g13n_pre(&mut self);
    /// Puts back what `g13n_save` saved, after repeating the trigger iteration's load `ic`
    /// (`g13n_pre` ran right before that load) from the inputs `g13n_pre` saved: every group's
    /// own record of its last evaluation (e.g. a B source's output value, read by its probe
    /// current and the next step's S1 check) is the unguarded run's again. The engine is
    /// bit-identical to the saved point.
    fn g13n_restore(&mut self, ic: &IterCx);
    /// Full point save (what `g13n_save` keeps) in slot `slot` (0 or 1) of its own, for a
    /// method that repeats a Newton from a saved point (op.rs `newton_reorder_retry`).
    fn point_save(&mut self, slot: usize);
    /// Puts back what `point_save(slot)` saved, except the group-owned arrays (ITER cells,
    /// decisions, probe values: kept as the last load left them, as after `restore`; no load
    /// is repeated).
    fn point_restore(&mut self, slot: usize);
    fn lin_init(&mut self, uic: bool);
    /// S5 on a converged attempt: linear C/L state update and groups' `accept`.
    fn accept(&mut self, sc: &StepCx);
    /// The point is final (after LTE and the accept decision): groups' `commit`.
    fn commit_point(&mut self, sc: &StepCx);
    /// The longest of the groups' `longest_delay`, at the transient's first point.
    fn longest_delay(&mut self) -> f64;
    /// Minimum of the groups' `max_step` bounds after a committed point (before rotation).
    fn max_step(&mut self, sc: &StepCx) -> f64;
    /// Minimum of the groups' `xpred_step` bounds (crossing-cut prediction), called right
    /// after [`Engine::max_step`] when `fs_xcut` and `fs_xpred` are on.
    fn xpred_step(&mut self, sc: &StepCx) -> f64;
    /// Collect the groups' diagnostics (end of an analysis).
    fn diagnostics(&self, out: &mut Vec<fs_dev::api::Diagnostic>);
    /// LTE step estimate `min(root, device trunc)`; `None` if a ratio was NaN (G1).
    fn lte(&mut self, sc: &StepCx, l: &LteStep) -> Option<f64>;
    /// Whether the last `lte` call's scan had a state whose divided difference was unresolved
    /// (roundoff floor, taken as zero: `LteStep::ratio_u`, counter `lte_unresolved`).
    fn lte_unresolved(&self) -> bool;
    /// Which state sets `lte`'s estimate: the `Plan::lte` index (the first one at the minimum
    /// ratio), or `LTE_WHO_GROUP | group index` for a device's own `trunc`; `u32::MAX` when
    /// unknown. Recomputed from the current states (no side effects). Read by the LTE trace
    /// (`Sim::set_lte_trace`) and by G21, so every engine that runs transients must
    /// implement it with the scan's own ratios (shared scalar code: T0 == T1).
    fn lte_who(&mut self, _sc: &StepCx, _l: &LteStep) -> u32 {
        u32::MAX
    }
    /// Minimum of the groups' strict device estimates (`Group::trunc_strict`, accepted only
    /// above `STRICT_ACCEPT·h`) at `sc` (its `order` is the estimate's
    /// order); +inf when none, `None` if one was NaN (G1).
    fn lte_strict(&mut self, sc: &StepCx) -> Option<f64>;
    /// Any group reports the converged candidate as a G5 event (`Group::g5_event`)
    fn g5_event(&mut self, sc: &StepCx) -> bool;
    /// Any group asks for a crossing cut of the converged candidate (`Group::xcut_event`)
    fn xcut_event(&mut self, sc: &StepCx) -> bool;
    /// Any group has an instance that can ask for a crossing cut (`Group::xcut_possible`; fixed
    /// per run, so the core skips the per-point query otherwise).
    fn xcut_possible(&self) -> bool;
    /// Any group can return a finite crossing-cut prediction (`Group::xpred_possible`; fixed per
    /// run, so the core skips [`Engine::xpred_step`] otherwise).
    fn xpred_possible(&self) -> bool;
    /// Any group asks for a B-source trip cut of the converged candidate
    /// (`Group::btrip_event`).
    fn btrip_event(&mut self, sc: &StepCx) -> bool;
    /// The smallest `tripdt` of the groups that can ask for a trip cut (`Group::btrip_mindt`;
    /// fixed per run; +inf: none). A step at or below it never cuts, so the core asks
    /// [`Engine::btrip_event`] only of longer steps.
    fn btrip_mindt(&self) -> f64;
    /// ([`fs_dev::api::Group::edge_arm`]): some source can jump an edge.
    fn edge_arm(&mut self) -> bool;
    /// The edges the candidate of step `h` jumped over, into `out` (cleared first).
    fn edges(&mut self, h: f64, out: &mut Vec<fs_dev::api::JumpedEdge>);
    /// Some hard switch is controlled by an A-device output (`Group::xdrv_outputs`,
    /// `Group::xdrv_possible`; fixed per run).
    fn xdrv_possible(&self) -> bool;
    /// At the converged candidate an output switched (`Group::xdrv_flips`) and a hard switch it
    /// controls changed state (`Group::xdrv_switched`): the driven-switch cut of the step controller.
    fn xdrv_event(&mut self, sc: &StepCx) -> bool;
    /// Marks the hard switches no A-device output controls (`Group::xhard_mark`) and reports
    /// whether there is one (fixed per run; call once before the time loop).
    fn xhard_possible(&mut self) -> bool;
    /// A marked hard switch changed state at the last evaluation (state0) against state1
    /// (`Group::xhard_switched`): the free hard-switch cut of the step controller. Asked of a converged
    /// candidate and, before [`Engine::latch_retry`], of a rejected attempt.
    fn xhard_event(&mut self) -> bool;
    /// The on/off states of the marked hard switches (`Group::xhard_states`; fixed per run,
    /// call once after [`Engine::xhard_possible`]).
    fn xhard_states(&mut self) -> Vec<u32>;
    /// One of `sts` (from [`Engine::xhard_states`]) is off at the last evaluation (state0,
    /// <= 0.5) and was on at the last accepted point (state1, > 0.5): a marked hard switch
    /// turned off. Asked at an accepted point.
    /// (walks only `sts`)
    fn xhard_opened(&mut self, sts: &[u32]) -> bool;
    /// Before [`Engine::latch_retry`] (`.options fs_xhard=2`): the marked
    /// hard switches drop a flip of the rejected attempt (`Group::xhard_unlatch`), so the latch
    /// does not carry it. Reports whether one was dropped.
    fn xhard_unlatch(&mut self) -> bool;
    /// Switch-crossing location (`.options fs_swloc`): the
    /// smallest step fraction at which a marked hard switch that flipped at the candidate
    /// crossed its threshold, the control linear between `xn` (the last accepted solution) and
    /// the candidate (`Group::xhard_cross`, `prev` as there); `None` when none flipped.
    fn xhard_cross(&mut self, xn: &[f64], prev: Option<(&[f64], f64)>) -> Option<f64>;
    /// FSSPEC-2 S3 hook: the LTE estimate from the states at the current iterate, at any
    /// Newton iteration (linear C/L states are recomputed from x; S0 is rewritten at accept).
    fn lte_now(&mut self, sc: &StepCx, l: &LteStep) -> Option<f64>;
    /// FSSPEC-2 S1: `Group::consistency` at the current iterate of every nonlinear group that
    /// does not check its residual inside the load (`Group::lin_check`); `None` if one of them
    /// has no rule. Not called in FSSPEC-1.
    fn consistency(&mut self, ic: &IterCx) -> Option<bool>;
    /// Device loads (ITER evaluations), LU solves, and reorders that needed the Markowitz
    /// fallback, so far.
    fn work(&self) -> (u64, u64, u64);
    /// LU branch pivot rule: branch columns moved by the value-aware static
    /// sequence, and the detector's most pivots on avoided branch rows (fs-lu `LuStats`).
    fn lu_branch(&self) -> (u64, u64);
    fn rotate(&mut self);
    fn copy_state(&mut self, from: usize, to: usize);
    /// Retry of a step: copy the latched-memory slots
    /// (`PlanCx::latch`) from state0 (the rejected attempt's last evaluation) into state1.
    fn latch_retry(&mut self);
    /// Set the latched-memory slots of state1 to `v`, in `PlanCx::latch` order: the retry of a
    /// G16 step cut takes back what `latch_retry` carried since the last accepted point.
    fn latch_set(&mut self, v: &[f64]);
    /// G6 Def Con heightened gmin: forwarded to every group's
    /// `Group::defcon_gmin`.
    fn defcon_gmin(&mut self, gmin: f64);
    /// The transient goes on without the default inductor damping
    /// (`Group::drop_damping`).
    fn drop_damping(&mut self);
    /// The largest `Group::defcon_gmin_vmax` at the current `x` over the groups that
    /// estimate it, and whether every group does (false: some group stamps the heightened gmin
    /// without an estimate).
    fn defcon_gmin_vmax(&self) -> (f64, bool);
    /// G23: after `commit`, whether one refinement step of the accepted iterate with
    /// an extended-precision residual of the last load's system moves some unknown beyond the
    /// node-test tolerance (the double-precision solve does not resolve the node test).
    fn solve_unresolved(&mut self) -> bool;
    /// (op.rs `op_loose`): G7 with the wide limit for node voltages from now on.
    fn g7_loose(&mut self, on: bool);
    /// The node voltage of the committed iterate with the largest attainable precision
    /// (G7's estimate), when that is beyond G7's usual limit.
    fn g7_beyond(&mut self) -> Option<(usize, f64)>;
    /// The OP was found by inspection: forwarded to every group's `Group::op_by_inspection`.
    fn op_by_inspection(&mut self);
    /// The OP last resort (op.rs `last_resort`): forwarded to every group's
    /// `Group::op_freeze`, the tallies summed.
    fn op_freeze(&mut self, cmd: fs_dev::api::FreezeCmd) -> fs_dev::api::FreezeTally;
    /// Every group's `Group::diag_save` / `Group::diag_restore`.
    fn diag_save(&mut self);
    fn diag_restore(&mut self);
    /// The OP last resort's fallback: `work_save` keeps every run counter the statistics
    /// report (loads, solves, the check hash and trace, the LU counters, the LU JIT report, the S1
    /// port-snapshot mark); `work_restore` puts them back, so a last resort that falls back leaves
    /// the statistics as without it. Both also forward to every group's `Group::work_save` /
    /// `Group::work_restore` (group-internal load state).
    fn work_save(&mut self);
    fn work_restore(&mut self);
    /// Diagnostic switch (`Sim::set_op_last_resort`, default on): off skips the OP last resort.
    fn op_last_resort(&self) -> bool;
    /// Pseudo-transient OP: forwarded to every group's `Group::hold_sources`.
    fn hold_sources(&mut self, phase: Option<Phase>);
    /// Pseudo-transient OP 10.: node pseudo-capacitance `apply_pcap` with BE
    /// conductance `g` (0 = off) towards the point `x` (unknown-indexed, ground at 0).
    fn pseudo_caps(&mut self, g: f64, x: &[f64]);
    /// Devices post breakpoints after a finally accepted point; `on_bk`: that point lies on a
    /// breakpoint (the 4.2 step-9 test; also the transient's start), forwarded first to every
    /// group's `Group::on_breakpoint`.
    fn breakpoints(&mut self, sc: &StepCx, bt: &mut BreakTable, on_bk: bool);
    fn output(&mut self, out: &mut [f64]);
    /// The t = 0 row of a `uic` transient: LTspice writes an unsolved
    /// vector, every unknown 0 except the V sources' branches, which hold their t = 0 values;
    /// device currents follow from that vector. The engine's solution is left unchanged.
    fn output_uic_row(&mut self, out: &mut [f64]);
    /// Hidden Newton diagnostics of the fast engine, if enabled.
    fn ndiag(&mut self) -> Option<&mut crate::ndiag::NewtonDiag> {
        None
    }
    /// Check mode: the first mismatch, if any.
    fn take_mismatch(&mut self) -> Option<Box<DiffReport>> {
        None
    }
    /// Small signal: one more DC load at the converged x (no fold, no solve), then
    /// every group's `ac_load` into the engine's [`AcBufs`] (allocated here, once per run).
    fn ac_load(&mut self, ic: &IterCx) -> Result<(), IterOut>;
    /// The frequency-dependent cells at `omega` (`Group::ac_freq`).
    fn ac_freq(&mut self, omega: f64);
    /// [`Engine::ac_freq`], needed only for the instances `of`.
    fn ac_freq_of(&mut self, omega: f64, _of: &[bool]) {
        self.ac_freq(omega);
    }
    /// `.tf`: the rows with an undefined DC gain (`Group::tf_undefined`), after `ac_load`.
    fn tf_undefined(&self, out: &mut Vec<fs_ir::UnknownId>);
    fn ac_bufs(&self) -> &AcBufs;
    /// The number of frequencies the analysis will solve (after [`Engine::ac_load`]); a short
    /// sweep runs the complex LU without its compiled tape (`fs_lu::AC_TAPE_MIN_POINTS`).
    fn ac_sweep(&mut self, points: usize);
    /// G14: the complex LU tape did not fit the budget (`fs_lu::ComplexLu::tape_over`).
    fn ac_tape_over(&self) -> Option<fs_lu::TapeOver>;
    /// Solve `Y x = b` in place (complex LU: factor with the current program, reorder at the
    /// first call and after a pivot failure). `Err(Singular)` when no pivot order works.
    fn ac_solve(&mut self, y: &[fs_lu::C64], b: &mut [fs_lu::C64]) -> Result<(), IterOut>;
    /// Independent systems (consecutive frequencies), exactly as [`Engine::ac_solve`] on each
    /// lane in order, stopping at the first error (returned with its lane; later lanes are
    /// untouched). T1 factors and solves [`fs_lu::AC_LANES`] lanes in lockstep.
    fn ac_solve_lanes(
        &mut self,
        ys: &[&[fs_lu::C64]],
        bs: &mut [&mut [fs_lu::C64]],
    ) -> Result<(), (usize, IterOut)> {
        for (l, (y, b)) in ys.iter().zip(bs.iter_mut()).enumerate() {
            self.ac_solve(y, b).map_err(|e| (l, e))?;
        }
        Ok(())
    }
    /// Lanes of a frequency-independent `.ac` sweep: lane l is
    /// `Y_l = G + j ws[l] C`, i.e. `Y_l[s] = C64::new(g[s], ws[l] * c[s])` per slot, with the
    /// right-hand side `b` (length n) shared by all lanes and its solution in `xs[l]`: exactly
    /// building those matrices and copies of `b` and calling [`Engine::ac_solve_lanes`] (same
    /// verdicts, same bits; `xs` of the lanes from the failing one on are unspecified). T1
    /// builds the lanes inside the factorization instead.
    fn ac_solve_gc_lanes(
        &mut self,
        gc: &fs_lu::GcSys,
        ws: &[f64],
        b: &[fs_lu::C64],
        xs: &mut [&mut [fs_lu::C64]],
    ) -> Result<(), (usize, IterOut)> {
        let (g, c) = (gc.g(), gc.c());
        assert!(ws.len() == xs.len(), "lanes: ws/xs");
        let ys: Vec<Vec<fs_lu::C64>> = ws.iter().map(|&w| ac_y(g, c, w)).collect();
        for x in xs.iter_mut() {
            x.copy_from_slice(b);
        }
        let yr: Vec<&[fs_lu::C64]> = ys.iter().map(Vec::as_slice).collect();
        self.ac_solve_lanes(&yr, xs)
    }
    /// `.noise`: solve the transposed system `Y^T z = c` in place with the
    /// factors of the last successful [`Engine::ac_solve`] (no refactorization; NaN without
    /// one).
    fn ac_solve_t(&mut self, c: &mut [fs_lu::C64]) -> Result<(), IterOut>;
    /// `.noise` lanes (consecutive frequencies): exactly [`Engine::ac_solve`] of `bs[l]` then
    /// [`Engine::ac_solve_t`] of `cs[l]` on each lane in order, stopping at the first error
    /// (returned with its lane; later lanes are untouched). T1 runs [`fs_lu::AC_LANES`] lanes
    /// in lockstep.
    fn ac_noise_lanes(
        &mut self,
        ys: &[&[fs_lu::C64]],
        bs: &mut [&mut [fs_lu::C64]],
        cs: &mut [&mut [fs_lu::C64]],
    ) -> Result<(), (usize, IterOut)> {
        assert!(
            ys.len() == bs.len() && ys.len() == cs.len(),
            "lanes: ys/bs/cs"
        );
        for (l, y) in ys.iter().enumerate() {
            self.ac_solve(y, bs[l]).map_err(|e| (l, e))?;
            self.ac_solve_t(cs[l]).map_err(|e| (l, e))?;
        }
        Ok(())
    }
    /// Frequency-independent `.noise` lanes: lane l is
    /// `Y_l = G + j ws[l] C` (as [`Engine::ac_solve_gc_lanes`]) with the forward right-hand
    /// side `b` and the adjoint one `cv` shared by all lanes, solutions into `bs[l]` / `cs[l]`:
    /// exactly building those matrices and copies and calling [`Engine::ac_noise_lanes`]
    /// (same verdicts, same bits; lanes from the failing one on are unspecified). T1 builds
    /// the lanes inside the factorization instead.
    #[allow(clippy::too_many_arguments)]
    fn ac_noise_gc_lanes(
        &mut self,
        gc: &fs_lu::GcSys,
        ws: &[f64],
        b: &[fs_lu::C64],
        cv: &[fs_lu::C64],
        bs: &mut [&mut [fs_lu::C64]],
        cs: &mut [&mut [fs_lu::C64]],
    ) -> Result<(), (usize, IterOut)> {
        let (g, c) = (gc.g(), gc.c());
        assert!(
            ws.len() == bs.len() && ws.len() == cs.len(),
            "lanes: ws/bs/cs"
        );
        let ys: Vec<Vec<fs_lu::C64>> = ws.iter().map(|&w| ac_y(g, c, w)).collect();
        for (x, z) in bs.iter_mut().zip(cs.iter_mut()) {
            x.copy_from_slice(b);
            z.copy_from_slice(cv);
        }
        let yr: Vec<&[fs_lu::C64]> = ys.iter().map(Vec::as_slice).collect();
        self.ac_noise_lanes(&yr, bs, cs)
    }
    /// Several right-hand sides per frequency on one factorization: lane l (matrix `ys[l]`) is
    /// factored once (reordered as in [`Engine::ac_solve`] at the first call and after a pivot
    /// failure), then every `rhs.fwd[q]` is solved into `xs[q * m + l]` and every `rhs.adj[p]`
    /// (transposed system) into `zs[p * m + l]`, m = `ys.len()`. Lanes in order, stopping at
    /// the first error (returned with its lane; solutions from that lane on are unspecified).
    /// A solution has the bits of its own [`Engine::ac_solve`] / [`Engine::ac_solve_t`], so on
    /// [`AcSys::Circuit`] `xs[..m]` for `fwd[0] = b` equals [`Engine::ac_solve_lanes`] of
    /// copies of `b`. T1 runs [`fs_lu::AC_LANES`] lanes in lockstep.
    fn ac_multi_lanes(
        &mut self,
        sys: AcSys,
        ys: &[&[fs_lu::C64]],
        rhs: &fs_lu::MultiRhs,
        xs: &mut [&mut [fs_lu::C64]],
        zs: &mut [&mut [fs_lu::C64]],
    ) -> Result<(), (usize, IterOut)>;
    /// [`Engine::ac_multi_lanes`] of the matrices `Y_l = G + j ws[l] C` (as
    /// [`Engine::ac_solve_gc_lanes`]: T1 builds the lanes inside the factorization).
    #[allow(clippy::too_many_arguments)]
    fn ac_multi_gc_lanes(
        &mut self,
        sys: AcSys,
        gc: &fs_lu::GcSys,
        ws: &[f64],
        rhs: &fs_lu::MultiRhs,
        xs: &mut [&mut [fs_lu::C64]],
        zs: &mut [&mut [fs_lu::C64]],
    ) -> Result<(), (usize, IterOut)>;
    /// `.noise`: every group's noise sources (`Group::ac_noise`) at the converged OP, as
    /// `sink(plan group index, k, a, b, psd)`; once per analysis (`psd.at(f)` per frequency).
    fn ac_noise(&mut self, sink: &mut dyn FnMut(usize, u32, u32, u32, fs_dev::api::noise::Psd));
    /// `.noise ... hb`: the sources at one instant of the large signal (`Group::noise_moving`),
    /// after a load and `ac_load` there.
    fn noise_moving(&mut self, sink: &mut dyn FnMut(usize, fs_dev::api::noise::Moving));
    /// Noise, per frequency after [`Engine::ac_freq`] and the adjoint solves: the output densities
    /// of the frequency-dependent groups (`Group::ac_noise_freq`) as `(group index, column, lower
    /// triangle of the outputs' correlation, V^2/Hz)`; `z[p]` is the adjoint solution of output p
    /// by unknown.
    fn ac_noise_freq(
        &mut self,
        z: &[&[fs_lu::C64]],
        sink: &mut dyn FnMut(usize, u32, &[fs_lu::C64]),
    );
    /// `.dc`: set the DC value of independent source `inst` (`Group::dc_sweep`); false if no
    /// group owns it.
    fn dc_set(&mut self, inst: u32, value: f64) -> bool;
    /// `.dc`: a sweep starts (`on`) or ends (`!on`); `Group::dc_sweep_mode` on every group.
    fn dc_mode(&mut self, on: bool);
    /// `.dc`: a point is about to be solved; `Group::dc_point` on every group, with the present
    /// unknowns as the previous point's solution unless `first`.
    fn dc_point(&mut self, sc: &StepCx, first: bool, last: bool);
    /// `.dc temp`: the last accepted point's states `(slot, value)`; `Group::dc_memory`.
    fn dc_memory(&mut self, kept: &[(usize, f64)]);
    /// `.hb`: the selected groups (by plan group index) enter the transient phase and
    /// write their CONST cells; the other groups keep the operating point's phase.
    fn hb_begin(&mut self, sel: &[bool]) -> Result<(), String>;
    /// `.hb`: STEP and ITER cells of the selected groups at the present x and states (no fold,
    /// no core cells), with their current probes on request. Returns the limited instances.
    fn hb_sample(&mut self, sel: &[bool], ic: &IterCx, probes: bool) -> Result<u32, IterOut>;
    /// The cells per class, and the probe values of the last [`Engine::hb_sample`].
    fn hb_cells(&self) -> &[Vec<f64>; 3];
    fn hb_probes(&self) -> &[f64];
    /// `.hb`: the present states; the history is zero.
    fn hb_put_state(&mut self, s0: &[f64]);
    /// The state of the accepted point at `t`, `step` after the one before (transtate.rs).
    fn tran_state(&self, t: f64, step: f64) -> Result<fs_ir::transtate::TranState, String>;
    /// `transtate::between`.
    fn tran_between(
        &self,
        t: f64,
        step: f64,
        back: &[f64],
        f: f64,
    ) -> Result<crate::transtate::Loaded, String>;
    /// Puts a saved state into an engine that has not solved anything yet.
    fn tran_load(&mut self, st: &crate::transtate::Loaded) -> Result<(), String>;
    /// After the first load at the saved solution: its states are put back, but for the charges of
    /// parts that were changed.
    fn tran_loaded(&mut self, st: &crate::transtate::Loaded);
    /// The caller's cancellation hook, called once per Newton iteration (`newton.rs`).
    fn interrupt(&self) -> Option<&dyn Fn()> {
        None
    }
    /// G9: hold the groups that declared the flagged decisions for the rest of the attempt;
    /// returns the number of groups newly held.
    fn g9_hold(&mut self, flagged: &[bool]) -> u32;
    /// G9: release every hold.
    fn g9_release(&mut self);
}

/// `Y = G + j w C` of a frequency-independent `.ac` system, slot by slot
/// (`C64::new(g[s], w * c[s])`, the products of `ac::run_ac`).
pub(crate) fn ac_y(g: &[f64], c: &[f64], w: f64) -> Vec<fs_lu::C64> {
    g.iter()
        .zip(c)
        .map(|(&gs, &cs)| fs_lu::C64::new(gs, w * cs))
        .collect()
}

/// Which matrix a multi right-hand-side solve is for: each has its own factorization state
/// (pivot order), so solving one never changes the bits of the other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AcSys {
    /// The deck's small-signal matrix, the state of [`Engine::ac_solve`].
    Circuit,
    /// A second matrix of the same structure (the reference system of network parameters).
    Reference,
}

/// A complex LU with the driver's reorder rule.
pub(crate) struct AcLu {
    pub lu: fs_lu::ComplexLu,
    pub ordered: bool,
}

impl AcLu {
    /// Factor `y`: with the current program, else (first call, pivot failure) reorder.
    fn factor(&mut self, y: &[fs_lu::C64], piv: lu::PivotParams) -> Result<(), IterOut> {
        let mut ok = self.ordered && self.lu.factor(y, piv).is_ok();
        if !ok {
            match self.lu.reorder(y, piv) {
                Ok(()) => ok = true,
                Err(fs_lu::LuError::TooLarge(sz)) => {
                    self.ordered = false;
                    return Err(IterOut::TooLarge(sz));
                }
                Err(_) => {}
            }
            self.ordered = ok;
        }
        if !ok {
            return Err(IterOut::Singular(0));
        }
        Ok(())
    }

    /// Factor `y` once and solve lane `l` of `m` for every right-hand side.
    #[allow(clippy::too_many_arguments)]
    fn multi_one(
        &mut self,
        y: &[fs_lu::C64],
        (l, m): (usize, usize),
        rhs: &fs_lu::MultiRhs,
        xs: &mut [&mut [fs_lu::C64]],
        zs: &mut [&mut [fs_lu::C64]],
        piv: lu::PivotParams,
    ) -> Result<(), IterOut> {
        self.factor(y, piv)?;
        for (q, b) in rhs.fwd.iter().enumerate() {
            let x = &mut *xs[q * m + l];
            x.copy_from_slice(b);
            self.lu.solve(x);
        }
        for (p, c) in rhs.adj.iter().enumerate() {
            let z = &mut *zs[p * m + l];
            z.copy_from_slice(c);
            self.lu.solve_transposed(z);
        }
        Ok(())
    }
}

/// Small-signal cell arrays of one engine (per class, indexed like `Bufs::cells`).
pub(crate) struct AcBufs {
    /// The cells of the operating point's own matrix (`.heat`): unlike `g` with the parts that have
    /// their rows per frequency and with what holds a node that only capacitors lead to.
    pub op: [Vec<f64>; 3],
    pub g: [Vec<f64>; 3],
    pub c: [Vec<f64>; 3],
    pub sre: [Vec<f64>; 3],
    pub sim: [Vec<f64>; 3],
    pub fre: [Vec<f64>; 3],
    pub fim: [Vec<f64>; 3],
    pub lu: AcLu,
    /// The LU of [`AcSys::Reference`], made at its first use.
    pub lu_ref: Option<Box<AcLu>>,
    /// [`Engine::ac_sweep`] (for `lu_ref`).
    pub points: Option<usize>,
    /// Positions (in `Bufs::groups`) of the frequency-dependent groups.
    pub freq_groups: Vec<usize>,
    /// Per device probe: its `AcProbe::Row` entries `(column, g, c)` (`Group::ac_probe_row`;
    /// empty for the other forms).
    pub rows: Vec<Vec<(u32, f64, f64)>>,
    /// Per device probe: the frequency-dependent part `(column, re, im)` of its `AcProbe::Row`
    /// at the last `ac_freq` (`Group::ac_probe_row_freq`; empty for the other forms
    /// and for groups without frequency dependence).
    pub rowsf: Vec<Vec<(u32, f64, f64)>>,
}

impl AcBufs {
    pub fn arrays(&self) -> [&[f64]; 18] {
        [
            &self.g[0],
            &self.g[1],
            &self.g[2],
            &self.c[0],
            &self.c[1],
            &self.c[2],
            &self.sre[0],
            &self.sre[1],
            &self.sre[2],
            &self.sim[0],
            &self.sim[1],
            &self.sim[2],
            &self.fre[0],
            &self.fre[1],
            &self.fre[2],
            &self.fim[0],
            &self.fim[1],
            &self.fim[2],
        ]
    }
}

/// What `Engine::work_save` keeps.
pub(crate) struct WorkSave {
    hash: u64,
    loads: u64,
    solves: u64,
    port_snap_at: (u64, u64),
    lu: (fs_lu::LuStats, u64, u64),
    jit: Option<crate::jit::LuJitReport>,
}

/// The engine of one tier.
pub(crate) struct Rt<'p, F: TierImpl> {
    pub p: &'p Plan,
    pub f: F,
    pub b: Bufs,
    /// Check mode: hash of the last iteration.
    pub hashing: bool,
    pub hash: u64,
    pub loads: u64,
    /// `(loads, solves)` right after the last FSSPEC-2 S1 verification load (`lin_check`) kept
    /// the port ITER cells ([`Rt::port_cells_keep`]); `loads == u64::MAX`: none (reset by
    /// `s3`). While both counters still match (no load and no solve since: the S1 test passed
    /// and the Newton returned that iterate), an output row's port currents read
    /// `Bufs::port_snap` for those cells.
    port_snap_at: (u64, u64),
    /// `!Bufs::port_snap_idx.is_empty()`: the one test the load and output paths of decks
    /// without such columns pay (Ir bar a field, not the Vec length and the counters).
    port_snap_on: bool,
    /// Probes of `Group::probes_from_cells` groups with a saved column: (probe index,
    /// its value formed from cells like a port current, [`port_value`]), in probe order.
    probe_cols: Vec<(u32, crate::plan::PortCol)>,
    /// NONCON of the last load from region flips and from cut-limited devices
    /// ([`fs_dev::api::NonconClass`] `Flip`, `CutLimit`); read by the limiting cut (4.2 16).
    pub noncon_split: (u32, u32),
    pub solves: u64,
    /// The analysis phase of the last `s2`.
    pub phase: Phase,
    /// T2 LU integration (fast engine only; `None` = T1 tape only).
    pub jit: Option<crate::jit::JitCtl>,
    /// Small-signal buffers (`.ac` runs only).
    pub ac: Option<Box<AcBufs>>,
    /// Diagnostic, not FSSPEC-1 (proposal): at a reorder point check
    /// the current program's order first instead of the S1 static order.
    pub reuse_order: bool,
    /// report-only counters (`Sim::set_g17_cw_stats`, env `FASTSPICE_G17_CW`): count hidden
    /// componentwise candidates and their significance, running the probe's refinement on a
    /// copy for skipped probes. Off: none of that work runs and both counters stay 0; results are
    /// identical either way.
    pub g17_cw: bool,
    /// Hidden Newton diagnostics (`Sim::set_newton_diag`); read-only observer.
    pub nd: Option<Box<crate::ndiag::NewtonDiag>>,
    /// The caller's cancellation hook ([`crate::Sim::set_interrupt`]).
    pub interrupt: Option<&'p dyn Fn()>,
    /// G9 branch hold.
    pub g9: G9Hold,
    /// The output columns by kind (`output`).
    pub saves_g: SaveGather,
    /// MT-1 parallel device evaluation (`crate::mt`; `None`: serial).
    pub mt: Option<crate::mt::MtLoad>,
    /// The positions in `Bufs::groups` of each original group the plan split into two
    /// or more chunks, in instance order ([`fs_dev::api::Group::chunk_sync`]); empty unsplit.
    pub chunk_fams: Vec<Vec<u32>>,
    /// The last `lte` scan had an unresolved state (`Engine::lte_unresolved`).
    pub lte_unres: bool,
    /// The G13n hold's saved state (`Engine::g13n_save`; allocated at the first hold).
    pub g13n: Option<Box<HoldSave>>,
    /// `Engine::point_save`'s slots (allocated at the first save).
    pub pts: [Option<Box<HoldSave>>; 2],
    /// `Engine::work_save` slot.
    work_saved: Option<Box<WorkSave>>,
    /// `Engine::op_last_resort`.
    pub op_lr: bool,
}

/// What `Engine::g13n_save` keeps: every field an iteration (load, fold, factor, solve,
/// G17, commit) writes. Copied with `clone_from` (no allocation after the first hold).
#[derive(Default)]
pub(crate) struct HoldSave {
    v: [Vec<f64>; 23],
    v2: [Vec<f64>; 4],
    dec_bits: Vec<bool>,
    grp_convfail: Vec<u32>,
    flags: [bool; 8],
    flags2: [bool; 3],
    g17_warm: u32,
    pivrel_floor: f64,
    counts: [u64; 3],
    noncon_split: (u32, u32),
    /// `g13n_pre`: the next load's unknowns, states and decisions
    pre: [Vec<f64>; 3],
    pre_dec: Vec<bool>,
}

/// The saved f64 vectors of `HoldSave::v`, in order (one place, so save and restore agree).
macro_rules! hold_vecs {
    ($b:expr) => {{
        let [c0, c1, c2] = &mut $b.cells;
        let [s0, s1, s2, s3] = &mut $b.st;
        [
            &mut $b.x,
            &mut $b.x_new,
            &mut $b.a_const,
            &mut $b.a_step,
            &mut $b.a,
            &mut $b.rhs_const,
            &mut $b.rhs_step,
            &mut $b.rhs,
            &mut $b.sol,
            c0,
            c1,
            c2,
            s0,
            s1,
            s2,
            s3,
            &mut $b.dec_cross,
            &mut $b.g7,
            &mut $b.g17_r,
            &mut $b.g17_x,
            &mut $b.g17_ys,
            &mut $b.g17_xs,
            &mut $b.g17_piv,
        ]
    }};
}

/// The other f64 vectors an iteration writes (kept apart: `hold_vecs` has a fixed arity).
macro_rules! hold_vecs2 {
    ($b:expr) => {
        [
            &mut $b.g17_f,
            &mut $b.g17_v,
            &mut $b.x_km2,
            &mut $b.probe_vals,
        ]
    };
}

/// The output columns `Plan::saves` by kind: `(column, index)` for the plain
/// copies of an unknown, a probe value or a state, and the columns of the other kinds, which
/// take the inline column match in `output`. Every column gets the value `save_value`
/// returns for it (a copy), so the split changes no bits; it saves the per-column dispatch
/// (2.3 % of the Ir on a Tier-1 slice with 167 columns, measured against a call per column).
/// Neighbouring columns with neighbouring sources are copied as one block ([`Copies`]).
pub(crate) struct SaveGather {
    unk: Copies,
    probe: Copies,
    state: Copies,
    /// The plain port-current columns (`SaveCol::Port` with neither `nan` nor nested `cols`),
    /// flattened into one program ([`PortProg`]).
    port: PortProg,
    rest: Vec<u32>,
}

/// Copies `out[column] = from[index]`: the single ones `[column, index]`, and the blocks
/// `[column, index, length]` of at least [`Copies::BLOCK`] neighbours.
#[derive(Default)]
struct Copies {
    single: Vec<[u32; 2]>,
    block: Vec<[u32; 3]>,
}

impl Copies {
    /// A shorter block costs more than its single copies (the call against about 8 instructions
    /// per column).
    const BLOCK: usize = 8;

    /// From the pairs `[column, index]` in column order.
    fn new(pairs: &[[u32; 2]]) -> Copies {
        let mut c = Copies::default();
        for run in pairs.chunk_by(|a, b| b[0] == a[0] + 1 && b[1] == a[1] + 1) {
            if run.len() >= Copies::BLOCK {
                c.block.push([run[0][0], run[0][1], run.len() as u32]);
            } else {
                c.single.extend_from_slice(run);
            }
        }
        c
    }

    #[inline]
    fn copy(&self, from: &[f64], out: &mut [f64]) {
        for &[k, j] in &self.single {
            out[k as usize] = from[j as usize];
        }
        for &[k, j, n] in &self.block {
            let (k, j, n) = (k as usize, j as usize, n as usize);
            out[k..k + n].copy_from_slice(&from[j..j + n]);
        }
    }
}

/// The plain port-current output columns as one flat program: per column
/// `[out column, #mat, #rhs, #caps]`, and the terms of all columns back to back in the
/// column order. [`PortProg::run`] forms each column with exactly the terms and the order of
/// [`port_value`] (`acc = 0.0`, then the matrix cells, the RHS cells and the capacitor
/// currents), so the values are bit-identical; it saves the per-column call, the `nan`/`cols`
/// tests and the four loop setups on every accepted point (port_value was 4-10 % of the M4
/// cycles on SMPS decks with many `Ix(U1:p)` columns, prof6c2).
#[derive(Default)]
pub(crate) struct PortProg {
    cols: Vec<[u32; 4]>,
    /// (cell class rank, cell, unknown, sign).
    mat: Vec<(u32, u32, u32, f64)>,
    /// (cell class rank, cell, sign).
    rhs: Vec<(u32, u32, f64)>,
    /// (state index of the capacitor current `i0`, sign).
    caps: Vec<(u32, f64)>,
}

impl PortProg {
    /// Append column `k` from `col` (a plain column: `!col.nan && col.cols.is_empty()`).
    fn push(&mut self, k: u32, col: &crate::plan::PortCol, i_base: u32) {
        debug_assert!(!col.nan && col.cols.is_empty());
        self.cols.push([
            k,
            col.mat_cells.len() as u32,
            col.rhs_cells.len() as u32,
            col.caps.len() as u32,
        ]);
        self.mat.extend_from_slice(&col.mat_cells);
        self.rhs.extend_from_slice(&col.rhs_cells);
        self.caps
            .extend(col.caps.iter().map(|&(k, sg)| (i_base + k as u32, sg)));
    }

    fn run(&self, cells: &[Vec<f64>; 3], x: &[f64], s0: &[f64], out: &mut [f64]) {
        let cells = [&cells[0][..], &cells[1][..], &cells[2][..]];
        let (mut mat, mut rhs, mut caps) = (&self.mat[..], &self.rhs[..], &self.caps[..]);
        for &[k, nm, nr, nc] in &self.cols {
            let mut acc = 0.0;
            let (m, rest) = mat.split_at(nm as usize);
            mat = rest;
            for &(r, c, xi, sg) in m {
                acc += sg * (cells[r as usize][c as usize] * x[xi as usize]);
            }
            let (m, rest) = rhs.split_at(nr as usize);
            rhs = rest;
            for &(r, c, sg) in m {
                acc += sg * cells[r as usize][c as usize];
            }
            let (m, rest) = caps.split_at(nc as usize);
            caps = rest;
            for &(j, sg) in m {
                acc += sg * s0[j as usize];
            }
            out[k as usize] = acc;
        }
    }
}

impl SaveGather {
    fn new(p: &Plan) -> SaveGather {
        let (mut unk, mut probe, mut state) = (Vec::new(), Vec::new(), Vec::new());
        let (mut port, mut rest) = (PortProg::default(), Vec::new());
        for (k, s) in p.saves.iter().enumerate() {
            let k = k as u32;
            match *s {
                SaveCol::Unk(u) => unk.push([k, u]),
                SaveCol::Probe(j) | SaveCol::UnkProbe(_, j) => probe.push([k, j]),
                SaveCol::State(j) => state.push([k, j]),
                SaveCol::Port(j) => {
                    let col = &p.port_cols[j as usize];
                    if col.nan || !col.cols.is_empty() {
                        rest.push(k);
                    } else {
                        port.push(k, col, p.caps.i_base);
                    }
                }
                _ => rest.push(k),
            }
        }
        SaveGather {
            unk: Copies::new(&unk),
            probe: Copies::new(&probe),
            state: Copies::new(&state),
            port,
            rest,
        }
    }
}

/// G9 branch hold of one engine: groups whose decisions chatter in
/// a Newton 2-cycle are held, i.e. not re-evaluated for the rest of the attempt; their ITER
/// cells, states and decision bits keep the values of their last evaluation (exactly what a
/// T1 exact-skip keeps, api.rs contract), and they report no NONCON/CONVFAIL.
pub(crate) struct G9Hold {
    pub any: bool,
    /// Per group position in `Bufs::groups`.
    pub held: Vec<bool>,
    /// Per decision: the position of the group that declared it (`u32::MAX`: none).
    dec_group: Vec<u32>,
    /// Per ITER cell: the position of the group that declared it (`u32::MAX`: none).
    cell_group: Vec<u32>,
    /// Per group position: the grouping-time recipe it was split from (MT chunking); a hold
    /// holds every chunk of it, as the unsplit plan would.
    orig: Vec<u32>,
}

/// The chunk families of `orig` (per group position: its grouping-time recipe), i.e. the
/// positions of every recipe with two or more chunks, in position (= instance) order.
fn chunk_families(orig: &[u32]) -> Vec<Vec<u32>> {
    let mut fams: Vec<Vec<u32>> = Vec::new();
    let mut of: std::collections::HashMap<u32, usize> = std::collections::HashMap::new();
    for (pos, &o) in orig.iter().enumerate() {
        let k = *of.entry(o).or_insert_with(|| {
            fams.push(Vec::new());
            fams.len() - 1
        });
        fams[k].push(pos as u32);
    }
    fams.retain(|f| f.len() > 1);
    fams
}

/// After a load, the group-scoped state of every chunked group (serial, in instance
/// order; `Group::chunk_sync`): the same for every chunk size and thread count.
fn chunk_sync(fams: &[Vec<u32>], groups: &mut [(usize, Box<dyn Group>)], x: &[f64]) {
    for f in fams {
        let mut acc: fs_dev::api::ChunkAcc = [0; 16];
        for &k in f {
            groups[k as usize].1.chunk_sync(x, &mut acc);
        }
        for (j, &k) in f.iter().enumerate() {
            groups[k as usize].1.chunk_publish(&acc, j == 0);
        }
    }
}

impl G9Hold {
    fn new(p: &Plan, groups: &[(usize, Box<dyn Group>)]) -> Self {
        let mut inst_group = vec![u32::MAX; p.circuit.instances.len()];
        for (pos, (gi, _)) in groups.iter().enumerate() {
            for &i in &p.groups[*gi].insts {
                if let Some(s) = inst_group.get_mut(i as usize) {
                    *s = pos as u32;
                }
            }
        }
        let of = |i: fs_ir::InstId| inst_group.get(i as usize).copied().unwrap_or(u32::MAX);
        G9Hold {
            any: false,
            held: vec![false; groups.len()],
            dec_group: p.dec_inst.iter().map(|&i| of(i)).collect(),
            cell_group: p.cell_inst[class_rank(Class::Iter)]
                .iter()
                .map(|&i| of(i))
                .collect(),
            orig: groups.iter().map(|(gi, _)| p.groups[*gi].orig).collect(),
        }
    }

    fn cell_held(&self, cell: usize) -> bool {
        match self.cell_group.get(cell) {
            Some(&g) if g != u32::MAX => self.held[g as usize],
            _ => false,
        }
    }

    /// Hold the groups of the flagged decisions; the number of groups newly held.
    pub fn hold(&mut self, flagged: &[bool]) -> u32 {
        let mut n = 0;
        for (d, &f) in flagged.iter().enumerate() {
            if !f {
                continue;
            }
            if let Some(&g) = self.dec_group.get(d) {
                if g != u32::MAX && !self.held[g as usize] {
                    // every chunk of the original group (one position when unsplit), counted
                    // once as the unsplit group
                    let o = self.orig[g as usize];
                    for (h, &og) in self.held.iter_mut().zip(&self.orig) {
                        *h |= og == o;
                    }
                    n += 1;
                }
            }
        }
        self.any |= n > 0;
        n
    }

    pub fn release(&mut self) {
        if self.any {
            self.held.iter_mut().for_each(|h| *h = false);
            self.any = false;
        }
    }
}

impl<'p, F: TierImpl> Rt<'p, F> {
    /// FSSPEC-2 S1, output only: at the start of the S1 verification load
    /// (at x1), keep the ITER cells the port-current columns read, as the solve that produced
    /// x1 used them, before this load poisons (T0) or overwrites them; `port_snap_at` marks the
    /// counters after this load. Out of
    /// line and only on decks with such columns, so the load path of other decks gains one
    /// test of `lin_check`.
    #[cold]
    #[inline(never)]
    fn port_cells_keep(&mut self) {
        let b = &mut self.b;
        for (v, &i) in b.port_snap.iter_mut().zip(&b.port_snap_idx) {
            *v = b.cells[2][i as usize];
        }
        self.port_snap_at = (self.loads + 1, self.solves);
    }

    /// `dev`: the code caches lent to the device groups (`crate::JitCaches::dev`).
    pub fn new(p: &'p Plan, dev: &fs_dev::api::DevCaches) -> Result<Self, String> {
        let groups = p.instantiate_groups(dev)?;
        let n_slots = p.sym.n_slots();
        let mut probe_groups = Vec::with_capacity(p.probes.used.len());
        for &gi in &p.probes.used {
            let pos = groups
                .iter()
                .position(|(g, _)| *g == gi)
                .ok_or_else(|| format!("current probes of a group without runtime ({gi})"))?;
            let (first, n) = p.probes.range[gi];
            probe_groups.push((pos, first, n));
        }
        let n_groups = groups.len();
        let g9 = G9Hold::new(p, &groups);
        let chunk_fams = chunk_families(&g9.orig);
        let mt = crate::mt::MtLoad::new(p, &groups, [p.n_cells[2], p.n_states, p.n_decisions]);
        // probes the core forms from cells (`Group::probes_from_cells`): only those of
        // groups with a saved probe (`probe_groups`)
        let mut probe_cols = Vec::new();
        for &gi in &p.probes.used {
            if p.groups[gi].probes_from_cells {
                let (first, n) = p.probes.range[gi];
                for k in first..first + n {
                    probe_cols.push((k, crate::ac::probe_port_col(p, k)));
                }
            }
        }
        let port_snap_idx = {
            let rk = class_rank(Class::Iter) as u32;
            let cols = p.port_cols.iter().chain(probe_cols.iter().map(|(_, c)| c));
            let mut v: Vec<u32> = (cols.filter(|c| !c.nan))
                .flat_map(|c| {
                    let m = c.mat_cells.iter().map(|&(r, i, _, _)| (r, i));
                    m.chain(c.rhs_cells.iter().map(|&(r, i, _)| (r, i)))
                })
                .filter(|&(r, _)| r == rk)
                .map(|(_, i)| i)
                .collect();
            v.sort_unstable();
            v.dedup();
            v
        };
        let port_snap_on = !port_snap_idx.is_empty();
        // trip cut: the groups that can ask for one, in group order (fixed per run)
        let btrip_g = (0..groups.len() as u32)
            .filter(|&i| groups[i as usize].1.btrip_mindt() < f64::INFINITY)
            .collect();
        let b = Bufs {
            #[cfg(any(debug_assertions, test))]
            seal: OwnSeal::default(),
            btrip_g,
            edge_g: Vec::new(),
            x: vec![0.0; p.n_unk],
            x_new: vec![0.0; p.n_unk],
            a_const: vec![0.0; n_slots],
            a_step: vec![0.0; n_slots],
            a: vec![0.0; n_slots],
            rhs_const: vec![0.0; p.n_unk],
            rhs_step: vec![0.0; p.n_unk],
            rhs: vec![0.0; p.n_unk],
            sol: vec![0.0; p.n + 1],
            cells: [
                vec![0.0; p.n_cells[0]],
                vec![0.0; p.n_cells[1]],
                vec![0.0; p.n_cells[2]],
            ],
            st: [
                vec![0.0; p.n_states],
                vec![0.0; p.n_states],
                vec![0.0; p.n_states],
                vec![0.0; p.n_states],
            ],
            dec_bits: vec![false; p.n_decisions],
            dec_cross: vec![0.0; p.n_decisions],
            groups,
            lu: {
                let mut lu = crate::lublk::RealLu::new(&p.sym, F::LU);
                // On the opt-in step grid the step matrices of a
                // dt-only circuit repeat (90-98 % reuse on pg_rc70/pg_rc100/pdn_mesh);
                // on LTspice's own step sequence the cache served only 0.2-3 % of the step
                // factorizations beyond the one-entry reuse, so it runs with the grid only. Keys
                // are exact bits: the cache changes only the cost, never a result.
                if p.step_grid() {
                    lu.set_step_cache(STEP_CACHE_ENTRIES);
                }
                lu
            },
            ordered: false,
            recovered: false,
            snap_x: vec![0.0; p.n_unk],
            snap_s0: vec![0.0; p.n_states],
            g7: vec![0.0; p.n],
            g7_loose: false,
            g17_r: vec![0.0; p.n],
            g17_x: vec![0.0; p.n_unk],
            g17_ys: vec![0.0; p.n + 1],
            g17_xs: vec![0.0; p.n + 1],
            g17_piv: Vec::with_capacity(p.n),
            g17_att: false,
            g17_att_cw: false,
            g17_f: vec![0.0; p.n],
            g17_v: vec![0.0; p.n],
            g17_warm: 0,
            pivrel_floor: 0.0,
            g17_ordered: false,
            x_km2: vec![0.0; p.n_unk],
            grp_convfail: vec![0; n_groups],
            hold_dirty: false,
            pcap_g: 0.0,
            pcap_x: Vec::new(),
            pcap_slots: Vec::new(),
            src_orig: vec![0.0; p.src_scaled.len()],
            src_k: 1.0,
            probe_vals: vec![0.0; p.probes.list.len()],
            probe_groups,
            loads_forgotten: false,
            port_snap: vec![0.0; port_snap_idx.len()],
            port_snap_idx,
        };
        Ok(Rt {
            p,
            f: F::build(p),
            b,
            hashing: false,
            hash: 0,
            loads: 0,
            port_snap_at: (u64::MAX, 0),
            port_snap_on,
            probe_cols,
            noncon_split: (0, 0),
            solves: 0,
            phase: Phase::Tran,
            jit: None,
            reuse_order: false,
            g17_cw: false,
            nd: None,
            ac: None,
            interrupt: None,
            g9,
            saves_g: SaveGather::new(p),
            mt,
            chunk_fams,
            lte_unres: false,
            g13n: None,
            pts: [None, None],
            work_saved: None,
            op_lr: true,
        })
    }

    /// Fills `h` with every field an iteration writes (`g13n_save`, `point_save`).
    fn hold_fill(&mut self, h: &mut HoldSave) {
        let b = &mut self.b;
        for (d, src) in h.v.iter_mut().zip(hold_vecs!(b)) {
            d.clone_from(src);
        }
        h.v2.iter_mut()
            .zip(hold_vecs2!(b))
            .for_each(|(d, src)| d.clone_from(src));
        h.dec_bits.clone_from(&b.dec_bits);
        h.grp_convfail.clone_from(&b.grp_convfail);
        h.flags = [
            b.ordered,
            b.recovered,
            b.g17_att,
            b.g17_att_cw,
            b.g17_ordered,
            b.hold_dirty,
            b.loads_forgotten,
            self.lte_unres,
        ];
        h.flags2 = [self.g17_cw, self.reuse_order, self.hashing];
        h.g17_warm = b.g17_warm;
        h.pivrel_floor = b.pivrel_floor;
        h.counts = [self.hash, self.loads, self.solves];
        h.noncon_split = self.noncon_split;
    }

    /// `Engine::g13n_restore`'s copy back of the saved point.
    fn g13n_put(&mut self, h: &HoldSave) {
        let b = &mut self.b;
        for (src, d) in h.v.iter().zip(hold_vecs!(b)) {
            d.clone_from(src);
        }
        h.v2.iter()
            .zip(hold_vecs2!(b))
            .for_each(|(src, d)| d.clone_from(src));
        b.dec_bits.clone_from(&h.dec_bits);
        b.grp_convfail.clone_from(&h.grp_convfail);
        [
            b.ordered,
            b.recovered,
            b.g17_att,
            b.g17_att_cw,
            b.g17_ordered,
            b.hold_dirty,
            b.loads_forgotten,
            self.lte_unres,
        ] = h.flags;
        [self.g17_cw, self.reuse_order, self.hashing] = h.flags2;
        b.g17_warm = h.g17_warm;
        b.pivrel_floor = h.pivrel_floor;
        [self.hash, self.loads, self.solves] = h.counts;
        self.noncon_split = h.noncon_split;
    }

    /// The factorization state of `sys` (the reference one is made at its first use).
    fn ac_lu(&mut self, sys: AcSys) -> &mut AcLu {
        let a = self.ac.as_deref_mut().expect("ac_load ran");
        match sys {
            AcSys::Circuit => &mut a.lu,
            AcSys::Reference => a.lu_ref.get_or_insert_with(|| {
                let sym = self
                    .p
                    .sym
                    .sparse()
                    .expect("complex LU on a block-path plan");
                let mut lu = fs_lu::ComplexLu::new(sym, F::LU);
                if let Some(n) = a.points {
                    lu.set_sweep_points(n);
                }
                Box::new(AcLu { lu, ordered: false })
            }),
        }
    }

    fn piv(&self) -> lu::PivotParams {
        lu::PivotParams {
            pivtol: if self.b.recovered {
                0.0
            } else {
                self.p.opts.pivtol
            },
            pivrel: self.p.opts.pivrel,
        }
    }

    /// MT-1 `load`: the groups are evaluated by the team (`crate::mt`), then the outcomes are
    /// reduced in group order exactly as the serial loop does (same counts, same first error).
    fn load_mt(&mut self, ic: &IterCx) -> Result<(u32, u32, u32), IterOut> {
        let Some(mt) = self.mt.as_mut() else {
            unreachable!("load_mt without a team")
        };
        let b = &mut self.b;
        {
            let [s0, s1, s2, s3] = &mut b.st;
            mt.eval(
                F::DEV,
                ic,
                &b.x,
                [&s1[..], &s2[..], &s3[..]],
                &mut b.groups,
                &mut b.cells[2],
                s0,
                &mut b.dec_bits,
                &mut b.dec_cross,
            );
        }
        chunk_sync(&self.chunk_fams, &mut b.groups, &b.x);
        let (mut noncon, mut convfail, mut lin_fail) = (0u32, 0u32, 0u32);
        let (mut flips, mut cuts) = (0u32, 0u32);
        let mut first_err = None;
        for (k, ((_, g), r)) in b.groups.iter().zip(&mt.res).enumerate() {
            match r {
                Ok(s) => {
                    noncon += s.noncon;
                    if s.noncon > 0 {
                        match g.noncon_class() {
                            fs_dev::api::NonconClass::Flip => flips += s.noncon,
                            fs_dev::api::NonconClass::CutLimit => cuts += s.noncon,
                            fs_dev::api::NonconClass::Limit => {}
                        }
                    }
                    convfail += s.convfail;
                    b.grp_convfail[k] = s.convfail;
                    lin_fail += s.lin_fail;
                }
                Err(e) => {
                    first_err.get_or_insert(e.inst);
                }
            }
        }
        if let Some(inst) = first_err {
            return Err(IterOut::Eval(inst));
        }
        if let Some(inst) = self.unwritten(Class::Iter) {
            return Err(IterOut::Unwritten(inst));
        }
        self.noncon_split = (flips, cuts);
        Ok((noncon, convfail, lin_fail))
    }

    fn poison(&mut self, class: Class) {
        #[cfg(any(debug_assertions, test))]
        self.seal_check(class);
        if F::POISON {
            let k = class_rank(class);
            let n = self.p.n_dev_cells[k];
            let hold = self.g9.any && class == Class::Iter;
            for (i, v) in self.b.cells[k][1..n].iter_mut().enumerate() {
                // G9: cells of held groups keep their last evaluation
                if hold && self.g9.cell_held(i + 1) {
                    continue;
                }
                *v = f64::from_bits(POISON_BITS);
            }
        }
    }

    /// The device cells of `class` must hold what its last evaluation left ([`OwnSeal`]).
    #[cfg(any(debug_assertions, test))]
    fn seal_check(&mut self, class: Class) {
        let k = class_rank(class);
        let n = self.p.n_dev_cells[k];
        #[cfg(test)]
        if seal_poke::ARM.with(|a| a.get()) == Some(k) && self.b.seal.armed[k] && n > 1 {
            seal_poke::ARM.with(|a| a.set(None));
            self.b.cells[k][1] = f64::from_bits(self.b.cells[k][1].to_bits() ^ 1);
        }
        // taken: an evaluation that ends early (an `EvalError`) never reaches `unwritten`, so
        // its partly rewritten cells are never compared with the earlier seal
        if !std::mem::take(&mut self.b.seal.armed[k]) {
            return;
        }
        let s = &self.b.seal.bits[k];
        let cells = &self.b.cells[k][1..n];
        if let Some(i) = cells.iter().zip(s).position(|(v, &b)| v.to_bits() != b) {
            panic!(
                "Core write into device-owned {class:?} cell {} (instance {}) between \
                 two evaluations: {:e} -> {:e}",
                i + 1,
                self.p.cell_inst[k][i + 1],
                f64::from_bits(s[i]),
                cells[i]
            );
        }
    }

    #[cfg(any(debug_assertions, test))]
    fn seal(&mut self, class: Class) {
        if class != Class::Const {
            let k = class_rank(class);
            let n = self.p.n_dev_cells[k];
            let bits = &mut self.b.seal.bits[k];
            bits.clear();
            bits.extend(self.b.cells[k][1..n].iter().map(|v| v.to_bits()));
            self.b.seal.armed[k] = true;
        }
    }

    /// First device cell of `class` left unwritten, if any. (Debug and test builds: seals the
    /// device cells of a STEP or ITER evaluation, [`OwnSeal`].)
    fn unwritten(&mut self, class: Class) -> Option<u32> {
        #[cfg(any(debug_assertions, test))]
        self.seal(class);
        if !F::POISON {
            return None;
        }
        let k = class_rank(class);
        let n = self.p.n_dev_cells[k];
        self.b.cells[k][1..n]
            .iter()
            .position(|v| v.to_bits() == POISON_BITS)
            .map(|i| self.p.cell_inst[k][i + 1])
    }

    pub fn iter_hash(&self, ic: &IterCx) -> u64 {
        let mut h = Fnv::new();
        h.f64s(&self.b.x_new);
        h.f64s(&self.b.a);
        h.f64s(&self.b.rhs);
        h.f64s(&self.b.st[0]);
        for &bit in &self.b.dec_bits {
            h.word(bit as u64);
        }
        h.word(ic.step.h.to_bits());
        h.word(ic.step.order as u64);
        h.word(ic.mode.init as u64);
        h.word(ic.iter as u64);
        h.0
    }
}

/// G1 diagnostic for a failed S3 or Newton iteration (`IterOut::NonFinite`), built only after
/// the failure (no hot-path cost): the first non-finite folded target (RHS rows before matrix
/// slots, STEP before CONST, in index order), named by its unknown(s), and the instances whose
/// CONST/STEP cells stamp it, non-finite cells first. Targets without a non-finite device cell
/// (a fold that overflowed, a linear C/L history term) name the target only. With finite
/// STEP/CONST folds (a G1 cut inside a transient Newton iteration): the iteration fold
/// (the system the LU reads, every cell class), then the solve's first non-finite unknown.
pub(crate) fn nonfinite_where(p: &Plan, b: &Bufs) -> String {
    use crate::plan::Target;
    const MAX_INST: usize = 4;
    let unk = |u: usize| p.unk_name.get(u).map_or("?", |s| s.as_str());
    let first = |v: &[f64]| v.iter().skip(1).position(|x| !x.is_finite()).map(|i| i + 1);
    let first_slot = |v: &[f64]| v.iter().position(|x| !x.is_finite());
    // (description, value, is RHS, index)
    let hit = if let Some(r) = first(&b.rhs_step) {
        Some((format!("RHS row of '{}'", unk(r)), b.rhs_step[r], true, r))
    } else if let Some(s) = first_slot(&b.a_step) {
        let (r, c) = p.slot_rc.get(s).copied().unwrap_or((0, 0));
        let d = format!(
            "matrix entry ('{}', '{}')",
            unk(r as usize),
            unk(c as usize)
        );
        Some((d, b.a_step[s], false, s))
    } else if let Some(r) = first(&b.rhs_const) {
        Some((format!("RHS row of '{}'", unk(r)), b.rhs_const[r], true, r))
    } else if let Some(s) = first_slot(&b.a_const) {
        let (r, c) = p.slot_rc.get(s).copied().unwrap_or((0, 0));
        let d = format!(
            "matrix entry ('{}', '{}')",
            unk(r as usize),
            unk(c as usize)
        );
        Some((d, b.a_const[s], false, s))
    } else {
        None
    };
    // The iteration fold (`iter_fold` plus holds), every cell class
    let (hit, iter) = match hit {
        Some(h) => (Some(h), false),
        None => {
            let h = if let Some(r) = first(&b.rhs) {
                Some((
                    format!("iteration RHS row of '{}'", unk(r)),
                    b.rhs[r],
                    true,
                    r,
                ))
            } else if let Some(s) = first_slot(&b.a) {
                let (r, c) = p.slot_rc.get(s).copied().unwrap_or((0, 0));
                let d = format!(
                    "iteration matrix entry ('{}', '{}')",
                    unk(r as usize),
                    unk(c as usize)
                );
                Some((d, b.a[s], false, s))
            } else {
                None
            };
            (h, true)
        }
    };
    let Some((what, val, rhs, idx)) = hit else {
        // a finite system whose solve is not: the first non-finite unknown. The solution
        // is in `x_new` (`take_solution` copies `sol` there; T1 swaps the two buffers, so `sol`
        // then holds the previous, finite iterate), else still in `sol` (a failure
        // before `take_solution`)
        for v in [&b.x_new, &b.sol] {
            if let Some(u) = first(v) {
                return format!(
                    "linear solve result of '{}' = {:e} (finite system)",
                    unk(u),
                    v[u]
                );
            }
        }
        return "no non-finite folded target found".into();
    };
    let mut bad = Vec::new();
    let mut ok = Vec::new();
    for c in &p.contribs {
        if (c.class == Class::Iter && !iter) || c.index as usize != idx {
            continue;
        }
        if matches!(c.target, Target::Rhs(_)) != rhs {
            continue;
        }
        let v = b.cells[class_rank(c.class)]
            .get(c.cell as usize)
            .copied()
            .unwrap_or(f64::NAN);
        let name = p
            .circuit
            .instances
            .get(c.inst as usize)
            .map_or("<core>", |x| x.name.as_str());
        let e = format!("{name} ({:?} cell = {v:e})", c.class);
        if v.is_finite() { &mut ok } else { &mut bad }.push(e);
    }
    let n = bad.len() + ok.len();
    let mut list: Vec<String> = bad.into_iter().chain(ok).take(MAX_INST).collect();
    if n > MAX_INST {
        list.push(format!("{} more", n - MAX_INST));
    }
    if list.is_empty() {
        format!("{what} = {val:e}, no device cell stamps it")
    } else {
        format!("{what} = {val:e}, stamped by {}", list.join(", "))
    }
}

impl<F: TierImpl> Engine for Rt<'_, F> {
    fn nonfinite_where(&self) -> String {
        nonfinite_where(self.p, &self.b)
    }

    fn plan(&self) -> &Plan {
        self.p
    }

    fn interrupt(&self) -> Option<&dyn Fn()> {
        self.interrupt
    }

    fn s2(&mut self, phase: Phase) -> Result<(), String> {
        let pc = PhaseCx {
            phase,
            tier: F::DEV,
            run: self.p.run,
        };
        for (_, g) in self.b.groups.iter_mut() {
            g.begin_phase(&pc);
        }
        self.poison(Class::Const);
        for (_, g) in &self.b.groups {
            g.eval_const(&mut self.b.cells[0]);
        }
        if let Some(inst) = self.unwritten(Class::Const) {
            return Err(format!(
                "device {} did not write a CONST cell",
                self.p.circuit.instances[inst as usize].name
            ));
        }
        // core CONST cells: the floating-node shunts, in every phase
        // (LTspice keeps them in the transient, probes core/float_*)
        let g = fs_spec::defaults::FLOAT_SHUNT_G.value;
        for &c in &self.p.op_shunt_cells {
            self.b.cells[0][c as usize] = g;
        }
        for (o, &c) in self.b.src_orig.iter_mut().zip(&self.p.src_scaled) {
            *o = self.b.cells[0][c as usize];
        }
        self.b.src_k = 1.0;
        self.phase = phase;
        self.f.s2_fold(self.p, &mut self.b);
        Ok(())
    }

    fn s3(&mut self, sc: &StepCx, gmin: f64) -> Result<(), IterOut> {
        self.port_snap_at.0 = u64::MAX;
        // (LTspice 17.2.4 probes tests/decks/core/srcstep_ctl*):
        // the gains of the linear controlled sources are folded with `srcfact` (as the
        // independent voltage sources): a source step refolds the CONST part when the
        // factor changed; `srcfact = 1` restores the S2 values exactly (`v * 1.0 == v`)
        // with LTspice's scaling only (`StepCx::src_lt`, op.rs item 9; else 1)
        self.b.loads_forgotten = false;
        let k = sc.ctl_fact();
        if k.to_bits() != self.b.src_k.to_bits() && !self.p.src_scaled.is_empty() {
            for (&o, &c) in self.b.src_orig.iter().zip(&self.p.src_scaled) {
                self.b.cells[0][c as usize] = o * k;
            }
            self.b.src_k = k;
            self.f.s2_fold(self.p, &mut self.b);
        }
        self.poison(Class::Step);
        {
            let b = &mut self.b;
            let mut st = states_mut(&mut b.st);
            for (_, g) in b.groups.iter_mut() {
                g.eval_step(sc, &mut st, &mut b.cells[1]);
            }
        }
        if let Some(inst) = self.unwritten(Class::Step) {
            return Err(IterOut::Unwritten(inst));
        }
        self.f.lin_step(self.p, &mut self.b, sc, is_op(self.phase));
        self.f.s3_fold(self.p, &mut self.b, gmin);
        self.b.hold_dirty = false;
        if !self.f.step_finite(self.p, &self.b) {
            return Err(IterOut::NonFinite);
        }
        let piv = self.piv();
        let b = &mut self.b;
        if let Some(j) = &mut self.jit {
            // step boundary: attach finished T2 kernels, Auto's cost-model decision
            let progress = match (self.phase, &self.p.tran) {
                (Phase::Tran, Some(ts)) if ts.tstop > 0.0 => Some(sc.t / ts.tstop),
                _ => None,
            };
            if let Some(num) = b.lu.sparse_mut() {
                j.at_step(num, progress);
            }
        }
        let clk = self.jit.as_ref().and_then(|j| j.clock());
        if b.ordered && b.lu.factor_step(&b.a, piv).is_ok() {
            // L block and acc_L prefixes once per step, then the forward solve of the L rows
            // On a pivot failure here, factor_iter repeats the full factorization
            // and reports it.
            b.lu.solve_step(&b.rhs_step[1..]);
        }
        if let Some(j) = &mut self.jit {
            j.add(LuStage::Step, clk);
        }
        Ok(())
    }

    fn load(&mut self, ic: &IterCx) -> Result<(u32, u32, u32), IterOut> {
        // before the poison: T0 (`TierImpl::POISON`) overwrites the ITER cells there, so a
        // keep after it read NaN on T0 and the stale cells on T1 (check mode mismatch, ptran
        // op_skip_port)
        if self.port_snap_on && ic.lin_check {
            self.port_cells_keep();
        }
        self.b.loads_forgotten = false;
        self.poison(Class::Iter);
        self.loads += 1;
        let (mut noncon, mut convfail, mut lin_fail) = (0u32, 0u32, 0u32);
        let (mut flips, mut cuts) = (0u32, 0u32);
        if let Some(bp) = self.nd.as_deref_mut().and_then(|d| d.bp.as_mut()) {
            bp.observe(self.p, &self.b.groups, &self.b.x, ic.iter);
        }
        if self.mt.is_some() && self.nd.is_none() && !self.g9.any {
            // MT-1: the same loads on several threads (no Newton diagnostic, no G9 hold)
            return self.load_mt(ic);
        }
        // Every group is evaluated, also after an evaluation
        // error; the first error in group order is the result. A load is thus independent of how
        // the groups are split into chunks and of the thread count that evaluates them (MT-1).
        let mut first_err = None;
        if !self.g9.any && self.nd.is_none() {
            // the common case as a lean loop: no G9 hold and no Newton
            // diagnostic to test per group; the same calls, counts and order as below
            let b = &mut self.b;
            let mut st = states_mut(&mut b.st);
            let mut dec = Decisions {
                bits: &mut b.dec_bits,
                cross: &mut b.dec_cross,
            };
            let cells = &mut b.cells[2];
            // one convfail slot per group (the zip below must not drop a group)
            assert_eq!(b.grp_convfail.len(), b.groups.len());
            for ((_, g), cf) in b.groups.iter_mut().zip(b.grp_convfail.iter_mut()) {
                match g.eval_iter(F::DEV, ic, &b.x, &mut st, cells, &mut dec) {
                    Ok(s) => {
                        noncon += s.noncon;
                        if s.noncon > 0 {
                            match g.noncon_class() {
                                fs_dev::api::NonconClass::Flip => flips += s.noncon,
                                fs_dev::api::NonconClass::CutLimit => cuts += s.noncon,
                                fs_dev::api::NonconClass::Limit => {}
                            }
                        }
                        convfail += s.convfail;
                        *cf = s.convfail;
                        lin_fail += s.lin_fail;
                    }
                    Err(e) => {
                        first_err.get_or_insert(e.inst);
                    }
                }
            }
        } else {
            let b = &mut self.b;
            let mut st = states_mut(&mut b.st);
            let mut dec = Decisions {
                bits: &mut b.dec_bits,
                cross: &mut b.dec_cross,
            };
            for (k, (gi, g)) in b.groups.iter_mut().enumerate() {
                if self.g9.any && self.g9.held[k] {
                    // G9: held, keeps its last evaluation (frozen linearization)
                    b.grp_convfail[k] = 0;
                    continue;
                }
                match g.eval_iter(F::DEV, ic, &b.x, &mut st, &mut b.cells[2], &mut dec) {
                    Ok(s) => {
                        noncon += s.noncon;
                        if s.noncon > 0 {
                            match g.noncon_class() {
                                fs_dev::api::NonconClass::Flip => flips += s.noncon,
                                fs_dev::api::NonconClass::CutLimit => cuts += s.noncon,
                                fs_dev::api::NonconClass::Limit => {}
                            }
                        }
                        convfail += s.convfail;
                        b.grp_convfail[k] = s.convfail;
                        lin_fail += s.lin_fail;
                        if let Some(d) = self.nd.as_deref_mut() {
                            if ic.mode.init == fs_dev::api::Init::Float {
                                if let Some((ev, tot)) = g.eval_lanes() {
                                    d.grp_loads[*gi] += 1;
                                    d.grp_evals[*gi] += ev as u64;
                                    d.grp_lanes[*gi] += tot as u64;
                                }
                            }
                            if ic.lin_check && (s.noncon + s.convfail + s.lin_fail) > 0 {
                                d.grp_consfail[*gi] += 1;
                                let w = &mut d.grp_s1why[*gi];
                                w[0] += (s.noncon > 0) as u64;
                                w[1] += (s.convfail > 0) as u64;
                                w[2] += (s.lin_fail > 0) as u64;
                            }
                            if s.noncon > 0 {
                                if ic.iter == 1 {
                                    d.grp_noncon1[*gi] += 1;
                                } else {
                                    d.grp_noncon[*gi] += 1;
                                }
                            }
                            if s.convfail > 0 {
                                d.grp_convfail[*gi] += 1;
                            }
                        }
                    }
                    Err(e) => {
                        first_err.get_or_insert(e.inst);
                    }
                }
            }
        }
        // Both loops end with the chunk sync of the group-scoped counts (MT-1 chunks)
        chunk_sync(&self.chunk_fams, &mut self.b.groups, &self.b.x);
        if let Some(inst) = first_err {
            return Err(IterOut::Eval(inst));
        }
        if let Some(inst) = self.unwritten(Class::Iter) {
            return Err(IterOut::Unwritten(inst));
        }
        self.noncon_split = (flips, cuts);
        Ok((noncon, convfail, lin_fail))
    }

    fn solve(
        &mut self,
        ic: &IterCx,
        gmin: f64,
        reorder: bool,
        test: bool,
        g7: bool,
        g17c: G17Cx,
        noncon: u32,
        convfail: u32,
    ) -> IterOut {
        match self.mt.as_ref() {
            // MT-1: the fold on the team (same values)
            Some(mt) => self.f.iter_fold_mt(self.p, &mut self.b, gmin, mt.team()),
            None => self.f.iter_fold(self.p, &mut self.b, gmin),
        }
        if self.b.pcap_g != 0.0 {
            apply_pcap(&mut self.b);
        }
        if !self.p.holds.is_empty() {
            apply_holds(self.p, &mut self.b, ic, gmin);
        }
        if !self.f.iter_finite(self.p, &self.b) {
            return IterOut::NonFinite;
        }
        let piv = self.piv();
        let b = &mut self.b;
        b.sol[1..].copy_from_slice(&b.rhs[1..]);
        let clk = self.jit.as_ref().and_then(|j| j.clock());
        let fresh = !b.ordered;
        if reorder || !b.ordered {
            // a reorder leaves a full factorization (fs-lu); solve directly
            b.recovered = false;
            let piv = lu::PivotParams {
                pivtol: self.p.opts.pivtol,
                pivrel: fs_spec::fmax(self.p.opts.pivrel, b.pivrel_floor),
            };
            let ro = lu::ReorderOptions {
                reuse_current: self.reuse_order,
                ..Default::default()
            };
            if let Err(e) = b.lu.reorder_with(&b.a, piv, ro) {
                if let fs_lu::LuError::TooLarge(sz) = e {
                    // G14: never retried (the recovery's order is no smaller in general)
                    b.ordered = false;
                    return IterOut::TooLarge(sz);
                }
                // singular recovery (FSSPEC-2): only an
                // exactly-zero pivot is singular (LTspice has no absolute pivot floor, probes
                // q2/q4): reorder again with pivtol 0, Markowitz from step 0 (structural
                // counts; if that finds no pivot, counts of non-zero entries)
                let ro = lu::ReorderOptions {
                    recovery: true,
                    ..ro
                };
                let p0 = lu::PivotParams { pivtol: 0.0, ..piv };
                if let Err(e) = b.lu.reorder_with(&b.a, p0, ro) {
                    b.ordered = false;
                    if let fs_lu::LuError::TooLarge(sz) = e {
                        // G14 on the recovery's order (b2mem: a near-dense LU at an OP)
                        return IterOut::TooLarge(sz);
                    }
                    return IterOut::Singular(lu_err_unknown(&e));
                }
                b.recovered = true;
            }
            b.ordered = true;
            if let Some(j) = &mut self.jit {
                // a new program: cached T2 kernels, or a forced (T2) compile
                if let Some(num) = b.lu.sparse_mut() {
                    j.after_reorder(num);
                }
            }
            b.lu.solve(&mut b.sol[1..]);
            if let Some(j) = &mut self.jit {
                j.add(LuStage::Reorder, clk);
            }
        } else {
            if let Some(j) = &mut self.jit {
                j.count_iteration(self.phase == Phase::Tran, b.lu.kernels_active());
            }
            match b.lu.factor_iter(&b.a, piv) {
                Ok(()) => {}
                Err(fs_lu::LuError::Pivot { .. }) => return IterOut::PivotFail,
                Err(e) => return IterOut::Singular(lu_err_unknown(&e)),
            }
            // rows without ITER contributions equal rhs_step (Pattern::nonlinear_row covers
            // every ITER RHS row), so the per-step forward prefix is reused exactly
            b.lu.solve_iter(&mut b.sol[1..]);
            if let Some(j) = &mut self.jit {
                j.add(LuStage::Iter, clk);
            }
        }
        self.solves += 1;
        let g7_on = g7 && test && noncon == 0;
        if g7_on {
            // x_new still holds x_{k-2} (commit swaps x and x_new; a pivot-failure repeat
            // returns before this point): keep it for the per-device waiver
            self.b.x_km2.copy_from_slice(&self.b.x_new);
        }
        let (finite, mut conv) = self.f.take_solution(self.p, &mut self.b, test);
        if !finite {
            return IterOut::NonFinite;
        }
        // G19: sticky refinement of transient solves. Not engaged: a late
        // iteration (G7's window) whose node test failed with no device limited gets one trial
        // refinement step; if its correction exceeds the node tolerance, the solve's roundoff
        // decides convergence (a small-scale row next to companion rows of scale ~1e9, error
        // invisible to G17's normwise backward error and to G7's estimate), so the analysis
        // engages and keeps the refined iterate; else the iterate is restored bitwise.
        // Engaged: every transient solve gets one refinement step (Newton switches it off
        // after `G19_QUIET` consecutive corrections within the node tolerance).
        let mut g19 = 0u8;
        let g19_trial = !g17c.g19 && g7 && test && !conv && noncon == 0;
        // Residual measures of the current `x_new` already computed by one fused row
        // pass (`residual_fused`): G17's errors with `r` in `g17_r` (`pre17`), G7's row bounds
        // in `g7` (`pre7`); each is dropped when `x_new` (or `g17_r`) changes. Counts: residual
        // row passes made and passes the fusion saved (`res_passes`, `res_saved`)
        let (mut pre17, mut pre7) = (None::<(f64, f64)>, false);
        let (mut res_passes, mut res_saved) = (0u8, 0u8);
        if self.phase == Phase::Tran && self.p.opts.g19 && (g17c.g19 || g19_trial) {
            let (p, b) = (self.p, &mut self.b);
            // refinement can only help a solve that is not backward stable row by row: below
            // `G19_OMEGA` the residual is at its own roundoff floor (e.g. a large C/h history
            // current, G7's islands) and a correction would be noise
            res_passes += 1;
            let om = if g19_trial {
                // a trial is an iteration in G7's window whose node test failed with no device
                // limited: the G7 estimate follows, and so does the G17 stall check (same
                // conditions from `G17_STALL_ITER` = `G7_MIN_ITER` on)
                let (n, c, om) = residual_fused(p, b, true);
                (pre17, pre7) = (Some((n, c)), true);
                om
            } else {
                g19_residual(p, b)
            };
            if om > fs_spec::guards::G19_OMEGA {
                // the refinement solve overwrites `g17_r`
                pre17 = None;
                b.g17_x.copy_from_slice(&b.x_new);
                b.lu.solve(&mut b.g17_r);
                for i in 1..p.n_unk {
                    b.x_new[i] += b.g17_r[i - 1];
                }
                // the full solve reused fs-lu's forward scratch: recompute the per-step
                // forward prefix of the L rows (as G17 does) so the next `solve_iter` is exact
                b.lu.solve_step(&b.rhs_step[1..]);
                let ok = self.f.x_finite(&b.x_new);
                let relevant = ok && !self.f.conv_test(p, &b.g17_x, &b.x_new);
                if g17c.g19 && ok {
                    g19 |= G19_REFINED;
                } else if relevant {
                    g19 |= G19_TRIAL | G19_ENGAGE | G19_REFINED;
                } else {
                    // a trial whose correction does not matter (or a non-finite one)
                    g19 |= if g17c.g19 { 0 } else { G19_TRIAL };
                    b.x_new.copy_from_slice(&b.g17_x);
                }
                if relevant {
                    g19 |= G19_RELEVANT;
                }
                if g19 & G19_REFINED != 0 {
                    pre7 = false;
                    if test {
                        conv = self.f.conv_test(p, &b.x, &b.x_new);
                    }
                }
            } else if !g17c.g19 {
                g19 |= G19_TRIAL;
            }
        }
        // G17: backward error of the solve of an iterate that may be accepted (a
        // converged iteration, or an FSSPEC-2 S1 iteration-1 acceptance candidate); refined,
        // and the refined iterate replaces it only within the node-test tolerance of it
        let (mut g17_fired, mut g17_kept, mut g17_cont) = (false, false, false);
        let (mut g17_refines, mut g17_omega) = (0u8, 0u64);
        if ic.iter == 1 {
            // a Newton attempt starts without exact-Newton mode, unless the sticky error-bound
            // mode is engaged: then in it, on both measures
            self.b.g17_att = g17c.cw_on;
            self.b.g17_att_cw = g17c.cw_on;
            self.b.g17_ordered = false;
        }
        if reorder || fresh {
            self.b.g17_warm = fs_spec::guards::G17_WARM;
            self.b.g17_ordered = true;
            // a new order: no checked factorization of it yet
            self.b.g17_piv.clear();
        }
        // G17 stall rule: an iteration from `G17_STALL_ITER` on whose node
        // test failed with no device limited is a candidate too, checked every time: a solve
        // error that changes from iteration to iteration by more than the node tolerance keeps
        // the node test failing, so Newton would crawl to the iteration limit without ever
        // producing a candidate the schedule could check (G18 decks: B-source branch currents);
        // `.options fs_g17stall=0` turns the rule off
        let g17_stall = self.p.opts.g17stall
            && test
            && !conv
            && noncon == 0
            && ic.iter >= fs_spec::guards::G17_STALL_ITER;
        let cand = noncon == 0 && ((test && conv) || g17c.s1 || g17_stall);
        let scheduled = g17c.check || self.b.g17_warm > 0 || g17_stall;
        // pivot-move indicator: a candidate off the schedule is checked when a pivot of
        // the current factors moved by more than `G17_PIVMOVE` (either way) from the last
        // factorization of this order whose check passed (`g17_piv`): the values changed
        // under the stale order since a solve with it was last verified
        let g17_grown = cand
            && !scheduled
            && !self.b.g17_att
            && self
                .b
                .lu
                .g17_moved(&self.b.g17_piv, fs_spec::guards::G17_PIVMOVE);
        let g17_checked = cand && (scheduled || g17_grown);
        if cand {
            self.b.g17_warm = self.b.g17_warm.saturating_sub(1);
        }
        let (mut g17_watch, mut g17_cw_skipped) = (false, false);
        let (mut g17_cw_hidden, mut g17_cw_sig) = (false, false);
        let g7_on_fail = |conv: bool| g7_on && (!conv || convfail > 0);
        let (mut g17_ferr_run, mut g17_cw_prov) = (false, false);
        if g17_checked || self.b.g17_att {
            let (om0, oc0) = if let Some(v) = pre17 {
                res_saved += 1;
                v
            } else if g7_on_fail(conv) && !pre7 {
                // the G7 estimate follows (unless this check fires): one pass for both
                res_passes += 1;
                let (n, c, _) = residual_fused(self.p, &mut self.b, true);
                pre7 = true;
                (n, c)
            } else {
                res_passes += 1;
                g17_residual(self.p, &mut self.b)
            };
            g17_watch = cand && (om0.is_nan() || om0 > fs_spec::guards::G17_WATCH);
            if om0 <= fs_spec::guards::G17_WATCH {
                // a verified solve: the indicator's new baseline (a failed check keeps the
                // old one, so a re-solve with these factors is checked again)
                let b = &mut self.b;
                b.lu.g17_baseline(&mut b.g17_piv);
            }
            // componentwise probe: the normwise error
            // passed but the componentwise one did not (a row-scaled stale pivot can hide
            // behind the normwise measure): refine on the componentwise measure; the check
            // fails only if that refinement converged and moved some unknown beyond the
            // tolerance of its kind (`g17_cw_moved`), otherwise the unrefined iterate stays (the
            // outcome of the normwise check) and nothing is counted
            let cw_fail = !g17_fails(om0) && g17_fails(oc0);
            // the probe looks for a stale pivot order, so it runs only while the factors use an
            // order from an earlier attempt and a reorder is still allowed; otherwise it is
            // skipped and counted. Under a fresh order a
            // componentwise-only failure is the conditioning of the matrix, which refinement in
            // working precision does not fix: one corpus deck fired at h = 1.2e-15 again right
            // after the reorder, then exact-Newton mode chased the refinement moves to
            // `Timestep too small`; another spent 10M refinement solves on such probes
            // with every outcome unchanged
            g17_cw_skipped = cw_fail && (!g17c.reorder || self.b.g17_ordered);
            // an exact-Newton attempt entered through the error-bound gate refines every
            // componentwise failure: the gate excluded the conditioning the skip stands for
            let cw = cw_fail && (!g17_cw_skipped || self.b.g17_att_cw);
            // counters (report-only, only with `g17_cw`): hidden = a candidate whose
            // normwise error passed and whose componentwise one failed; sig = its componentwise
            // refinement left the Newton node-test tolerance of the unrefined iterate (mostly
            // roundoff of near-zero unknowns at tight tolerances, not an error measure)
            g17_cw_hidden = self.g17_cw && cand && cw_fail;
            // G17 error-bound gate: a hidden candidate
            // whose probe is skipped is refined on a copy (scratch solves: the LU's
            // forward-reuse state stays) on the componentwise measure; the refined iterate is
            // taken only if the refinement converged and moved some unknown beyond its node
            // tolerance and beyond `G17_FERR_MARGIN` times the refined iterate's forward-error
            // bound (`g17_ferr`): then the unrefined iterate is provably farther from the exact
            // solution of this linear system (LU growth of a well-conditioned matrix,
            // probe: 0.28-1.86 V next to a 1 MV source). Roundoff of an ill-conditioned matrix
            // stays within the bound (the reason for the skip). Otherwise the iterate is
            // restored bitwise and nothing changes.
            let mut prov_refines = 0u8;
            if cand && cw_fail && !cw {
                // the refinement moves `x_new` and `g17_r` (restored or not): drop the fused
                // G7 residual (s66 merge onto the fused pass)
                pre7 = false;
                let (p, b) = (self.p, &mut self.b);
                b.g17_x.copy_from_slice(&b.x_new);
                let (mut om, mut k) = (oc0, 0u8);
                while g17_fails(om) && u32::from(k) < fs_spec::guards::G17_MAX_REFINE {
                    b.lu.solve_scratch(&mut b.g17_r, &mut b.g17_ys, &mut b.g17_xs);
                    for i in 1..p.n_unk {
                        b.x_new[i] += b.g17_r[i - 1];
                    }
                    k += 1;
                    om = g17_residual(p, b).1;
                }
                let moved = self.f.x_finite(&b.x_new) && !self.f.conv_test(p, &b.g17_x, &b.x_new);
                if g17_cw_hidden {
                    g17_cw_sig = moved;
                }
                if moved && !g17_fails(om) {
                    g17_ferr_run = true;
                    let fe = g17_ferr(p, b);
                    g17_cw_prov = g17_cw_provable(p, &b.g17_x, &b.x_new, fe);
                }
                if g17_cw_prov {
                    prov_refines = k;
                } else {
                    b.x_new.copy_from_slice(&b.g17_x);
                }
            }
            if g17_cw_prov {
                // the refined iterate is in `x_new`, the unrefined one in `g17_x`
                let b = &mut self.b;
                g17_fired = true;
                g17_omega = oc0.to_bits();
                g17_refines += prov_refines;
                if b.g17_att {
                    // exact-Newton mode already (normwise): componentwise failures too
                    b.g17_att_cw = true;
                    g17_kept = true;
                    if test {
                        conv = self.f.conv_test(self.p, &b.x, &b.x_new);
                    }
                } else if !((test && conv) || g17_stall) {
                    // S1 candidate: its acceptance test verifies the refined iterate
                    g17_kept = true;
                } else if g17c.cont {
                    // Newton continues from the refined iterate, refining every further solve
                    // of this attempt on both measures (a stall would otherwise repeat: each
                    // unrefined solve misses the refined iterate by the same error)
                    g17_cont = true;
                    b.g17_att = true;
                    b.g17_att_cw = true;
                    conv = false;
                } else {
                    // continuation budget spent: unresolved, the unrefined iterate stays
                    b.x_new.copy_from_slice(&b.g17_x);
                }
            }
            if g17_fails(om0) || cw {
                // refinement moves `x_new` (it may be restored, but G7 recomputes its bounds)
                pre7 = false;
                let (p, b) = (self.p, &mut self.b);
                b.g17_x.copy_from_slice(&b.x_new);
                let mut om = if cw { oc0 } else { om0 };
                let mut refines = 0u8;
                while g17_fails(om) && u32::from(refines) < fs_spec::guards::G17_MAX_REFINE {
                    if cw {
                        // the probe solves with its own scratch: the LU's forward-reuse
                        // state (the `solve_step` prefix) stays as it was, so a probe
                        // that does not fire leaves every later solve bit-identical
                        b.lu.solve_scratch(&mut b.g17_r, &mut b.g17_ys, &mut b.g17_xs);
                    } else {
                        b.lu.solve(&mut b.g17_r);
                    }
                    for i in 1..p.n_unk {
                        b.x_new[i] += b.g17_r[i - 1];
                    }
                    refines += 1;
                    let (n, c) = g17_residual(p, b);
                    om = if cw { c } else { n };
                }
                // the full solves reused fs-lu's forward scratch: recompute the per-step
                // forward prefix of the L rows (as G7 does) so the next `solve_iter` is exact
                if !cw {
                    b.lu.solve_step(&b.rhs_step[1..]);
                }
                let ok = !g17_fails(om) && self.f.x_finite(&b.x_new);
                let moved = self.f.x_finite(&b.x_new) && !self.f.conv_test(p, &b.g17_x, &b.x_new);
                let mut fails =
                    !cw || (ok && (b.g17_att_cw || g17_cw_moved(p, &b.g17_x, &b.x_new)));
                if (!fails || g17c.cw_on) && ok && moved {
                    // the error-bound gate where the kind-scaled move test does not fire;
                    // in the sticky mode for every refinement that left the node tolerance (a
                    // provable one keeps the mode engaged, see `G17_CW_QUIET`)
                    g17_ferr_run = true;
                    let fe = g17_ferr(p, b);
                    g17_cw_prov = g17_cw_provable(p, &b.g17_x, &b.x_new, fe);
                    fails |= g17_cw_prov;
                }
                if g17_cw_hidden && cw {
                    g17_cw_sig = moved;
                }
                if fails {
                    g17_fired = cand;
                    g17_omega = if cand {
                        if cw { oc0 } else { om0 }.to_bits()
                    } else {
                        0
                    };
                    g17_refines += refines;
                }
                if !fails {
                    b.x_new.copy_from_slice(&b.g17_x);
                } else if ok {
                    if b.g17_att {
                        // exact-Newton mode of this attempt: every solve refined, the node
                        // test on refined iterates
                        g17_kept = cand;
                        if test {
                            conv = self.f.conv_test(p, &b.x, &b.x_new);
                        }
                    } else if !((test && conv) || (g17_cw_prov && g17_stall))
                        || self.f.conv_test(p, &b.g17_x, &b.x_new)
                    {
                        // S1 candidate (its acceptance test verifies the refined iterate) or
                        // a polish within the node tolerance
                        g17_kept = true;
                    } else if g17c.reorder && !b.g17_ordered {
                        // a converged iterate off by more than the tolerance under a pivot
                        // order from an earlier attempt (stale: the matrix values moved): a
                        // fresh order, and Newton repeats this iteration (x is not committed)
                        return IterOut::Reorder {
                            g17_fired,
                            g17_refines,
                            g17_ferr: g17_ferr_run,
                            g17_cw_prov,
                        };
                    } else if g17c.cont {
                        // a converged iterate off by more than the tolerance: Newton
                        // continues from the refined iterate, refining every further solve
                        // of this attempt
                        g17_cont = true;
                        b.g17_att = true;
                        conv = false;
                    }
                }
                if !ok || !(g17_kept || g17_cont || b.g17_att) {
                    b.x_new.copy_from_slice(&b.g17_x);
                }
                let rp = p.opts.g17_repivot;
                if fails && !ok && rp > b.pivrel_floor && rp > p.opts.pivrel {
                    // G17 re-pivot (option): a stricter pivot order for the rest of the run;
                    // Newton reorders and repeats this iteration (x is not committed)
                    b.pivrel_floor = rp;
                    b.g17_att = false;
                    b.g17_att_cw = false;
                    return IterOut::Repivot {
                        g17_fired,
                        g17_refines,
                    };
                }
            }
        }
        let (mut g7_hit, mut waived) = (false, false);
        let mut g7_void = false;
        // G7 acts on an iteration whose node test failed, or (per-device waiver, every phase)
        // whose node test passed while device tests failed. OP/DC since the change: a device test
        // that fails at an iterate stuck within roundoff (devprobe m3_dc: MOS3 at Vds =
        // -1.4e-16 recomputes vds = vgs - vgd = 0, x bitwise stationary) never passes, and
        // every OP stage stalled the same way at itl1.
        if g7_on_fail(conv) {
            if pre7 {
                res_saved += 1;
                g7_solve(&mut self.b);
            } else {
                res_passes += 1;
                g7_estimate(self.p, &mut self.b);
            }
            if !g7_meaningful(self.p, &self.b, ic.mode.phase == Phase::Tran) {
                // no significant digits: G7 grants nothing (outcome unchanged)
                g7_void = true;
            } else if conv || g7_node_test(self.p, &self.b) {
                if convfail == 0 {
                    conv = true;
                    g7_hit = true;
                } else if g7_waivable(self.p, &self.b) {
                    // device convergence tests failed: waived only if every failing device's
                    // inputs moved within their attainable precision
                    conv = true;
                    g7_hit = true;
                    waived = true;
                }
            }
        }
        if self.hashing {
            self.hash = self.iter_hash(ic);
        }
        if test {
            if let Some(d) = self.nd.as_deref_mut() {
                crate::ndiag::record_test(
                    d,
                    self.p,
                    &self.b.x,
                    &self.b.x_new,
                    noncon,
                    convfail,
                    conv,
                    ic.iter,
                );
            }
        }
        IterOut::Ok {
            noncon,
            convfail,
            conv,
            g7: g7_hit,
            waived,
            g7_void,
            g17_fired,
            g17_kept,
            g17_cont,
            g17_refines,
            g17_omega,
            g17_cand: cand,
            g17_checked,
            g17_grown,
            g17_watch,
            g17_cw_skipped,
            g17_cw_hidden,
            g17_cw_sig,
            g17_ferr: g17_ferr_run,
            g17_cw_prov,
            g19,
            g17_stall,
            res_passes,
            res_saved,
        }
    }

    fn fn_failed(&self) -> (u32, Option<fs_ir::InstId>) {
        let (mut n, mut first) = (0, None);
        for (&cf, (_, g)) in self.b.grp_convfail.iter().zip(&self.b.groups) {
            if cf > 0 && g.fn_test() {
                n += cf;
                if first.is_none() {
                    g.convfail_insts(&mut |i| {
                        first.get_or_insert(i);
                    });
                }
            }
        }
        (n, first)
    }

    fn commit(&mut self) {
        std::mem::swap(&mut self.b.x, &mut self.b.x_new);
    }

    fn kcl_resid(&self) -> f64 {
        let m = rows(self.p);
        // after `commit`, `x_new` holds the iterate the last load was evaluated at
        let (a, x, rhs) = (&self.b.a, &self.b.x_new, &self.b.rhs);
        let round = fs_spec::guards::G13N_ROUND * f64::EPSILON;
        let mut rmax = 0.0f64;
        for (r, &b) in rhs.iter().enumerate().take(m.n_unk).skip(1) {
            if matches!(self.p.unk_kind[r], fs_ir::UnknownKind::Branch) {
                continue;
            }
            let (lo, hi) = (m.ptr[r] as usize, m.ptr[r + 1] as usize);
            let (mut acc, mut mag) = (b, b.abs());
            for (&s, &c) in m.slots[lo..hi].iter().zip(&m.cols[lo..hi]) {
                let t = a[s as usize] * x[c as usize];
                acc -= t;
                mag += t.abs();
            }
            if acc.abs() > round * mag {
                rmax = fs_spec::fmax(rmax, acc.abs());
            }
        }
        rmax
    }

    fn g9_hold(&mut self, flagged: &[bool]) -> u32 {
        self.g9.hold(flagged)
    }

    fn g9_release(&mut self) {
        self.g9.release();
    }

    fn noncon_split(&self) -> (u32, u32) {
        self.noncon_split
    }
    fn x(&self) -> &[f64] {
        &self.b.x
    }

    fn state(&self, k: usize) -> &[f64] {
        &self.b.st[k]
    }

    fn decisions(&self) -> &[bool] {
        &self.b.dec_bits
    }

    fn dec_cross(&self) -> &[f64] {
        &self.b.dec_cross
    }

    fn start_decisions(&self) -> (Vec<bool>, Vec<f64>) {
        let (mut bits, mut cross) = (self.b.dec_bits.clone(), self.b.dec_cross.clone());
        let mut dec = Decisions {
            bits: &mut bits,
            cross: &mut cross,
        };
        for (_, g) in &self.b.groups {
            g.start_decisions(0.0, &self.b.x, &mut dec);
        }
        (bits, cross)
    }

    fn zero(&mut self) {
        self.b.x.iter_mut().for_each(|v| *v = 0.0);
        self.b.st[0].iter_mut().for_each(|v| *v = 0.0);
    }

    fn forget_loads(&mut self) {
        // the cells only as an output sees them (`output`): T1 groups may leave the ITER
        // cells of an exact-skipped lane unwritten at their next load (api.rs), so zeroing
        // the arrays here would drop those stamps from the matrix
        self.b.loads_forgotten = true;
        self.b.probe_vals.fill(0.0);
        for s in &mut self.b.st[1..] {
            s.fill(0.0);
        }
    }

    fn set_x(&mut self, x: &[f64]) {
        self.b.x.copy_from_slice(x);
    }

    fn set_x_with(&mut self, f: &mut dyn FnMut(&mut [f64])) {
        f(&mut self.b.x);
    }

    fn snapshot(&mut self) {
        self.b.snap_x.copy_from_slice(&self.b.x);
        self.b.snap_s0.copy_from_slice(&self.b.st[0]);
    }

    fn restore(&mut self) {
        self.b.x.copy_from_slice(&self.b.snap_x);
        self.b.st[0].copy_from_slice(&self.b.snap_s0);
    }

    fn g13n_save(&mut self) {
        let mut h = self.g13n.take().unwrap_or_default();
        self.hold_fill(&mut h);
        self.g13n = Some(h);
    }

    fn point_save(&mut self, slot: usize) {
        let mut h = self.pts[slot].take().unwrap_or_default();
        self.hold_fill(&mut h);
        self.pts[slot] = Some(h);
    }

    fn point_restore(&mut self, slot: usize) {
        if let Some(h) = self.pts[slot].take() {
            // the group-owned arrays as the groups left them (api.rs exact-skip contract: a
            // T1 group that reuses its last evaluation leaves its ITER cells, decisions and
            // probe values untouched; the OP's snapshot/restore keeps them too)
            let b = &mut self.b;
            let keep = (
                std::mem::take(&mut b.cells),
                std::mem::take(&mut b.dec_cross),
                std::mem::take(&mut b.dec_bits),
                std::mem::take(&mut b.probe_vals),
            );
            self.g13n_put(&h);
            let b = &mut self.b;
            (b.cells, b.dec_cross, b.dec_bits, b.probe_vals) = keep;
            self.pts[slot] = Some(h);
        }
    }

    fn g13n_pre(&mut self) {
        let h = self.g13n.get_or_insert_with(Default::default);
        let b = &self.b;
        h.pre[0].clone_from(&b.x);
        h.pre[1].clone_from(&b.st[0]);
        h.pre[2].clone_from(&b.dec_cross);
        h.pre_dec.clone_from(&b.dec_bits);
    }

    fn g13n_restore(&mut self, ic: &IterCx) {
        let Some(h) = self.g13n.take() else {
            return;
        };
        // the trigger iteration's load again, in its own surroundings (the saved point) from its
        // own inputs: its group-side records are then those of the unguarded run; its outputs
        // (states, counters) are replaced by the saved ones below. The device STEP/ITER cells
        // stay as the last load left them until then: a T1 group that reuses that load's result
        // leaves them unwritten (api.rs exact-skip contract), so only the groups may change them
        let live = [self.b.cells[1].clone(), self.b.cells[2].clone()];
        self.g13n_put(&h);
        for (k, v) in [1, 2].into_iter().zip(&live) {
            let n = self.p.n_dev_cells[k];
            self.b.cells[k][1..n].copy_from_slice(&v[1..n]);
        }
        self.b.x.clone_from(&h.pre[0]);
        self.b.st[0].clone_from(&h.pre[1]);
        self.b.dec_cross.clone_from(&h.pre[2]);
        self.b.dec_bits.clone_from(&h.pre_dec);
        let _ = self.load(ic);
        // the repeated load wrote the saved device cells again (same inputs), so this changes
        // none of them: the seal checks that at the next load
        self.g13n_put(&h);
        self.g13n = Some(h);
    }

    fn lin_init(&mut self, uic: bool) {
        self.f.lin_init(self.p, &mut self.b, uic);
    }

    fn accept(&mut self, sc: &StepCx) {
        self.f.lin_accept(self.p, &mut self.b, sc);
        let b = &mut self.b;
        if let Some(mt) = self.mt.as_mut() {
            // MT-1: the groups' accepts on the team (bit-identical: disjoint state ranges)
            let [s0, s1, s2, s3] = &mut b.st;
            mt.accept(sc, &b.x, [&s1[..], &s2[..], &s3[..]], &mut b.groups, s0);
            return;
        }
        let mut st = states_mut(&mut b.st);
        for (_, g) in b.groups.iter_mut() {
            g.accept(sc, &b.x, &mut st);
        }
    }

    fn commit_point(&mut self, sc: &StepCx) {
        let b = &mut self.b;
        let st = states_mut(&mut b.st);
        for (_, g) in b.groups.iter_mut() {
            g.commit(sc);
            // runtime regime diagnostics (also before tstart, where no row is written)
            g.observe(&st);
        }
    }

    fn longest_delay(&mut self) -> f64 {
        let b = &mut self.b;
        let st = states_mut(&mut b.st);
        (b.groups.iter()).fold(0.0, |a, (_, g)| fs_spec::fmax(a, g.longest_delay(&st)))
    }

    fn max_step(&mut self, sc: &StepCx) -> f64 {
        let b = &mut self.b;
        let st = states_mut(&mut b.st);
        let mut h = f64::INFINITY;
        for (_, g) in &b.groups {
            h = fmin(h, g.max_step(sc, &b.x, &st));
        }
        h
    }

    fn xpred_step(&mut self, sc: &StepCx) -> f64 {
        let b = &mut self.b;
        let st = states_mut(&mut b.st);
        let mut h = f64::INFINITY;
        for (_, g) in &mut b.groups {
            h = fmin(h, g.xpred_step(sc, &b.x, &st));
        }
        h
    }

    fn diagnostics(&self, out: &mut Vec<fs_dev::api::Diagnostic>) {
        for (_, g) in &self.b.groups {
            g.diagnostics(&mut |d| out.push(d.clone()));
        }
    }

    fn lte(&mut self, sc: &StepCx, l: &LteStep) -> Option<f64> {
        let (rmin, nan, unres) = match self.mt.as_ref() {
            Some(mt) => self.f.lte_min_mt(self.p, &self.b, l, mt.team()),
            None => self.f.lte_min(self.p, &self.b, l),
        };
        self.lte_unres = unres;
        if nan {
            return None;
        }
        let mut h = l.root(rmin);
        let b = &mut self.b;
        let st = states_mut(&mut b.st);
        for (_, g) in &b.groups {
            let t = g.trunc(sc, &b.x, &st);
            if t.is_nan() {
                return None;
            }
            h = fmin(h, t);
        }
        Some(h)
    }

    fn lte_unresolved(&self) -> bool {
        self.lte_unres
    }

    fn lte_who(&mut self, sc: &StepCx, l: &LteStep) -> u32 {
        let b = &mut self.b;
        let mut who = u32::MAX;
        let mut rmin = f64::INFINITY;
        for (k, &(q, i)) in self.p.lte.iter().enumerate() {
            let (q, i) = (q as usize, i as usize);
            let qs = [b.st[0][q], b.st[1][q], b.st[2][q], b.st[3][q]];
            let r = l.ratio(qs, b.st[0][i], b.st[1][i]);
            if r < rmin {
                rmin = r;
                who = k as u32;
            }
        }
        let mut h = l.root(rmin);
        let st = states_mut(&mut b.st);
        for (gi, g) in &b.groups {
            let t = g.trunc(sc, &b.x, &st);
            if t < h {
                h = t;
                who = LTE_WHO_GROUP | *gi as u32;
            }
        }
        who
    }

    fn lte_strict(&mut self, sc: &StepCx) -> Option<f64> {
        let b = &mut self.b;
        let st = states_mut(&mut b.st);
        let mut h = f64::INFINITY;
        for (_, g) in &b.groups {
            let t = g.trunc_strict(sc, &b.x, &st);
            if t.is_nan() {
                return None;
            }
            h = fmin(h, t);
        }
        Some(h)
    }

    fn g5_event(&mut self, sc: &StepCx) -> bool {
        let b = &mut self.b;
        let st = states_mut(&mut b.st);
        b.groups.iter().any(|(_, g)| g.g5_event(sc, &b.x, &st))
    }

    fn xcut_event(&mut self, sc: &StepCx) -> bool {
        let b = &mut self.b;
        let st = states_mut(&mut b.st);
        b.groups.iter().any(|(_, g)| g.xcut_event(sc, &b.x, &st))
    }

    fn xcut_possible(&self) -> bool {
        self.b.groups.iter().any(|(_, g)| g.xcut_possible())
    }

    fn xpred_possible(&self) -> bool {
        self.b.groups.iter().any(|(_, g)| g.xpred_possible())
    }

    fn btrip_event(&mut self, sc: &StepCx) -> bool {
        let b = &mut self.b;
        let st = states_mut(&mut b.st);
        // only the groups that can cut (the others answer false)
        b.btrip_g
            .iter()
            .any(|&i| b.groups[i as usize].1.btrip_event(sc, &b.x, &st))
    }

    fn edge_arm(&mut self) -> bool {
        let b = &mut self.b;
        b.edge_g = (0..b.groups.len() as u32)
            .filter(|&i| b.groups[i as usize].1.edge_arm())
            .collect();
        !b.edge_g.is_empty()
    }

    fn edges(&mut self, h: f64, out: &mut Vec<fs_dev::api::JumpedEdge>) {
        out.clear();
        for &i in &self.b.edge_g {
            self.b.groups[i as usize].1.edges(h, &mut |j| out.push(j));
        }
    }

    fn btrip_mindt(&self) -> f64 {
        let b = &self.b;
        b.btrip_g.iter().fold(f64::INFINITY, |m, &i| {
            fs_spec::fmin(m, b.groups[i as usize].1.btrip_mindt())
        })
    }

    fn xdrv_possible(&self) -> bool {
        let mut outs = Vec::new();
        for (_, g) in &self.b.groups {
            g.xdrv_outputs(&mut |u| outs.push(u));
        }
        outs.sort_unstable();
        outs.dedup();
        !outs.is_empty() && self.b.groups.iter().any(|(_, g)| g.xdrv_possible(&outs))
    }

    fn xdrv_event(&mut self, sc: &StepCx) -> bool {
        let b = &mut self.b;
        let st = states_mut(&mut b.st);
        // no allocation unless an output switched at the candidate (rare)
        let mut outs = Vec::new();
        for (_, g) in &b.groups {
            g.xdrv_flips(sc, &st, &mut |u| outs.push(u));
        }
        if outs.is_empty() {
            return false;
        }
        outs.sort_unstable();
        outs.dedup();
        b.groups.iter().any(|(_, g)| g.xdrv_switched(&st, &outs))
    }

    fn xhard_possible(&mut self) -> bool {
        let mut outs = Vec::new();
        for (_, g) in &self.b.groups {
            g.xdrv_outputs(&mut |u| outs.push(u));
        }
        outs.sort_unstable();
        outs.dedup();
        // every group is marked (no short-circuit)
        let mut any = false;
        for (_, g) in &mut self.b.groups {
            any |= g.xhard_mark(&outs);
        }
        any
    }

    fn xhard_event(&mut self) -> bool {
        let b = &mut self.b;
        let st = states_mut(&mut b.st);
        b.groups.iter().any(|(_, g)| g.xhard_switched(&st))
    }

    fn xhard_states(&mut self) -> Vec<u32> {
        let mut sts = Vec::new();
        for (_, g) in &self.b.groups {
            g.xhard_states(&mut |s| sts.push(s));
        }
        sts
    }

    fn xhard_opened(&mut self, sts: &[u32]) -> bool {
        let [s0, s1, _, _] = &self.b.st;
        sts.iter().any(|&s| {
            let s = s as usize;
            s0[s] <= 0.5 && s1[s] > 0.5
        })
    }

    fn xhard_unlatch(&mut self) -> bool {
        let b = &mut self.b;
        let mut st = states_mut(&mut b.st);
        // every group drops its flips (no short-circuit)
        let mut any = false;
        for (_, g) in &b.groups {
            any |= g.xhard_unlatch(&mut st);
        }
        any
    }

    fn xhard_cross(&mut self, xn: &[f64], prev: Option<(&[f64], f64)>) -> Option<f64> {
        let b = &mut self.b;
        let st = states_mut(&mut b.st);
        let x = &b.x;
        let mut best: Option<f64> = None;
        for (_, g) in &b.groups {
            if let Some(f) = g.xhard_cross(&st, xn, x, prev) {
                best = Some(best.map_or(f, |m| fs_spec::fmin(m, f)));
            }
        }
        best
    }

    fn lte_now(&mut self, sc: &StepCx, l: &LteStep) -> Option<f64> {
        self.f.lin_accept(self.p, &mut self.b, sc);
        self.lte(sc, l)
    }

    fn consistency(&mut self, ic: &IterCx) -> Option<bool> {
        let b = &mut self.b;
        let mut st = states_mut(&mut b.st);
        let mut all = true;
        let mut none = false;
        for (gi, g) in b.groups.iter_mut() {
            if !self.p.groups[*gi].nonlinear || g.lin_check() {
                continue;
            }
            let Some(ok) = g.consistency(ic, &b.x, &mut st) else {
                // no rule: S1 off for the analysis. With diagnostics, record every such group
                // (`consistency` writes no states, so scanning the rest changes nothing).
                let d = self.nd.as_deref_mut()?;
                d.grp_nos1[*gi] = true;
                none = true;
                continue;
            };
            if !ok {
                if let Some(d) = self.nd.as_deref_mut() {
                    d.grp_consfail[*gi] += 1;
                }
            }
            all &= ok;
        }
        (!none).then_some(all)
    }

    fn work(&self) -> (u64, u64, u64) {
        (self.loads, self.solves, self.b.lu.stats().fallbacks)
    }

    fn lu_branch(&self) -> (u64, u64) {
        let s = self.b.lu.stats();
        (s.branch_moved, s.branch_risk)
    }

    fn rotate(&mut self) {
        // S[k+1] = S[k], S0 = old S3 (no copy: the vectors rotate)
        self.b.st.rotate_right(1);
    }

    fn copy_state(&mut self, from: usize, to: usize) {
        let (src, dst) = if from < to {
            let (lo, hi) = self.b.st.split_at_mut(to);
            (&lo[from], &mut hi[0])
        } else {
            let (lo, hi) = self.b.st.split_at_mut(from);
            (&hi[0], &mut lo[to])
        };
        dst.copy_from_slice(src);
    }

    fn latch_retry(&mut self) {
        let (s0, rest) = self.b.st.split_at_mut(1);
        for &k in &self.p.latch {
            rest[0][k as usize] = s0[0][k as usize];
        }
    }

    fn latch_set(&mut self, v: &[f64]) {
        for (&k, &x) in self.p.latch.iter().zip(v) {
            self.b.st[1][k as usize] = x;
        }
    }

    fn defcon_gmin(&mut self, gmin: f64) {
        for (_, g) in self.b.groups.iter_mut() {
            g.defcon_gmin(gmin);
        }
    }

    fn drop_damping(&mut self) {
        let mut any = false;
        for (_, g) in self.b.groups.iter_mut() {
            if g.drop_damping() {
                g.eval_const(&mut self.b.cells[0]);
                any = true;
            }
        }
        if any {
            self.f.s2_fold(self.p, &mut self.b);
        }
    }

    fn g7_loose(&mut self, on: bool) {
        self.b.g7_loose = on;
    }

    fn g7_beyond(&mut self) -> Option<(usize, f64)> {
        let (p, b) = (self.p, &mut self.b);
        // the estimate reads `x_new`, the committed iterate is `x`
        std::mem::swap(&mut b.x, &mut b.x_new);
        g7_estimate(p, b);
        std::mem::swap(&mut b.x, &mut b.x_new);
        let node = |&i: &usize| !matches!(p.unk_kind[i], fs_ir::UnknownKind::Branch);
        let top = (1..p.n_unk).filter(node);
        let xn = (top.clone()).fold(0.0, |m, i| fs_spec::fmax(m, b.x[i].abs()));
        let (u, e) = top.fold((0, 0.0), |(u, m), i| {
            let e = b.g7[i - 1].abs();
            if e > m { (i, e) } else { (u, m) }
        });
        (e > fs_spec::guards::G7_E_REL * xn).then_some((u, e))
    }

    fn solve_unresolved(&mut self) -> bool {
        let (p, b) = (self.p, &mut self.b);
        dd_residual(rows(p), &b.a, &b.x, &b.rhs, &mut b.g17_r);
        b.lu.solve_scratch(&mut b.g17_r, &mut b.g17_ys, &mut b.g17_xs);
        b.g17_x.copy_from_slice(&b.x);
        for i in 1..p.n_unk {
            b.g17_x[i] += b.g17_r[i - 1];
        }
        !(self.f.x_finite(&self.b.g17_x) && self.f.conv_test(self.p, &self.b.x, &self.b.g17_x))
    }

    fn defcon_gmin_vmax(&self) -> (f64, bool) {
        let x = &self.b.x;
        self.b.groups.iter().fold((0.0, true), |(m, all), (_, g)| {
            match g.defcon_gmin_vmax(x) {
                Some(v) => (fs_spec::fmax(m, v), all),
                None => (m, false),
            }
        })
    }

    fn op_freeze(&mut self, cmd: fs_dev::api::FreezeCmd) -> fs_dev::api::FreezeTally {
        let mut t = fs_dev::api::FreezeTally::default();
        for (_, g) in self.b.groups.iter_mut() {
            t.add(g.op_freeze(cmd));
        }
        t
    }

    fn diag_save(&mut self) {
        for (_, g) in self.b.groups.iter_mut() {
            g.diag_save();
        }
    }

    fn diag_restore(&mut self) {
        for (_, g) in self.b.groups.iter_mut() {
            g.diag_restore();
        }
    }

    fn work_save(&mut self) {
        self.work_saved = Some(Box::new(WorkSave {
            hash: self.hash,
            loads: self.loads,
            solves: self.solves,
            port_snap_at: self.port_snap_at,
            lu: self.b.lu.counters(),
            jit: self.jit.as_ref().map(|j| j.report.clone()),
        }));
        for (_, g) in self.b.groups.iter_mut() {
            g.work_save();
        }
    }

    fn work_restore(&mut self) {
        if let Some(w) = self.work_saved.take() {
            (self.hash, self.loads, self.solves) = (w.hash, w.loads, w.solves);
            self.port_snap_at = w.port_snap_at;
            self.b.lu.set_counters(w.lu);
            if let (Some(j), Some(r)) = (self.jit.as_mut(), w.jit) {
                j.report = r;
            }
            for (_, g) in self.b.groups.iter_mut() {
                g.work_restore();
            }
        }
    }

    fn op_last_resort(&self) -> bool {
        self.op_lr
    }

    fn op_by_inspection(&mut self) {
        for (_, g) in self.b.groups.iter_mut() {
            g.op_by_inspection();
        }
    }

    fn hold_sources(&mut self, phase: Option<Phase>) {
        for (_, g) in self.b.groups.iter_mut() {
            g.hold_sources(phase);
        }
    }

    fn pseudo_caps(&mut self, g: f64, x: &[f64]) {
        let p = self.p;
        let b = &mut self.b;
        if g != 0.0 && b.pcap_slots.is_empty() {
            // diagonal slot of every voltage unknown whose slot and row are ITER (see
            // `apply_pcap`), in slot order (deterministic)
            for (s, &(r, _)) in p.slot_rc.iter().enumerate() {
                if p.slot_diag[s]
                    && r != 0
                    && p.unk_kind[r as usize] != fs_ir::UnknownKind::Branch
                    && p.slot_iter[s]
                    && p.row_iter[r as usize]
                {
                    b.pcap_slots.push((s as u32, r));
                }
            }
        }
        b.pcap_g = g;
        if g != 0.0 {
            b.pcap_x.clear();
            b.pcap_x.extend_from_slice(x);
        }
    }

    fn breakpoints(&mut self, sc: &StepCx, bt: &mut BreakTable, on_bk: bool) {
        let now = sc.t;
        let mut sink = |t: f64| {
            bt.set(now, t);
        };
        for (_, g) in self.b.groups.iter_mut() {
            if on_bk {
                g.on_breakpoint(sc);
            }
            g.breakpoints(sc, &mut sink);
        }
    }

    fn ndiag(&mut self) -> Option<&mut crate::ndiag::NewtonDiag> {
        self.nd.as_deref_mut()
    }

    fn hb_begin(&mut self, sel: &[bool]) -> Result<(), String> {
        let pc = PhaseCx {
            phase: Phase::Tran,
            tier: F::DEV,
            run: self.p.run,
        };
        // the samples are evaluations of their own: what they leave in the cells is no core write
        // also for an operating point after them (`hb/ports.rs`)
        #[cfg(any(debug_assertions, test))]
        {
            self.b.seal.armed = Default::default();
        }
        for (gi, g) in self.b.groups.iter_mut().filter(|g| sel[g.0]) {
            let _ = gi;
            g.begin_phase(&pc);
            g.eval_const(&mut self.b.cells[0]);
        }
        Ok(())
    }

    fn hb_sample(&mut self, sel: &[bool], ic: &IterCx, probes: bool) -> Result<u32, IterOut> {
        // an evaluation by the devices like any other: `.noise ... hb` has it in turns with
        // `ac_load`
        #[cfg(any(debug_assertions, test))]
        for c in [Class::Step, Class::Iter] {
            self.seal_check(c);
        }
        let b = &mut self.b;
        let mut st = states_mut(&mut b.st);
        let mut dec = Decisions {
            bits: &mut b.dec_bits,
            cross: &mut b.dec_cross,
        };
        let mut limited = 0;
        for (_, g) in b.groups.iter_mut().filter(|g| sel[g.0]) {
            g.eval_step(ic.step, &mut st, &mut b.cells[1]);
            match g.eval_iter(F::DEV, ic, &b.x, &mut st, &mut b.cells[2], &mut dec) {
                Ok(s) => limited += s.noncon,
                Err(e) => return Err(IterOut::Eval(e.inst)),
            }
        }
        if probes {
            for &(pos, first, n) in b.probe_groups.iter().filter(|g| sel[b.groups[g.0].0]) {
                let (first, n) = (first as usize, n as usize);
                let o = &mut b.probe_vals[first..first + n];
                b.groups[pos].1.currents(&b.x, &st, o);
            }
        }
        #[cfg(any(debug_assertions, test))]
        for c in [Class::Step, Class::Iter] {
            self.seal(c);
        }
        Ok(limited)
    }

    fn hb_cells(&self) -> &[Vec<f64>; 3] {
        &self.b.cells
    }

    fn hb_probes(&self) -> &[f64] {
        &self.b.probe_vals
    }

    fn tran_state(&self, t: f64, step: f64) -> Result<fs_ir::transtate::TranState, String> {
        crate::transtate::take(self.p, &self.b, t, step)
    }

    fn tran_between(
        &self,
        t: f64,
        step: f64,
        back: &[f64],
        f: f64,
    ) -> Result<crate::transtate::Loaded, String> {
        crate::transtate::between(self.p, &self.b, t, step, back, f)
    }

    fn tran_load(&mut self, st: &crate::transtate::Loaded) -> Result<(), String> {
        self.b.x.copy_from_slice(&st.x);
        self.f.lin_init(self.p, &mut self.b, false);
        crate::transtate::put(self.p, &mut self.b, st)
    }

    fn tran_loaded(&mut self, st: &crate::transtate::Loaded) {
        crate::transtate::loaded(&mut self.b, st);
    }

    fn hb_put_state(&mut self, s0: &[f64]) {
        self.b.st[0].copy_from_slice(s0);
        for h in &mut self.b.st[1..] {
            h.fill(0.0);
        }
    }

    fn ac_load(&mut self, ic: &IterCx) -> Result<(), IterOut> {
        use fs_dev::api::{AcCx, AcStamp, AcSupport};
        // one more DC load at the converged x: the Newton Jacobian at the OP
        self.poison(Class::Iter);
        {
            let b = &mut self.b;
            let mut st = states_mut(&mut b.st);
            let mut dec = Decisions {
                bits: &mut b.dec_bits,
                cross: &mut b.dec_cross,
            };
            for (_, g) in b.groups.iter_mut() {
                if let Err(e) = g.eval_iter(F::DEV, ic, &b.x, &mut st, &mut b.cells[2], &mut dec) {
                    return Err(IterOut::Eval(e.inst));
                }
            }
            chunk_sync(&self.chunk_fams, &mut b.groups, &b.x);
        }
        if let Some(inst) = self.unwritten(Class::Iter) {
            return Err(IterOut::Unwritten(inst));
        }
        let p = self.p;
        let zero = |k: usize| vec![0.0; p.n_cells[k]];
        let mut a = Box::new(AcBufs {
            op: self.b.cells.clone(),
            g: [
                self.b.cells[0].clone(),
                self.b.cells[1].clone(),
                self.b.cells[2].clone(),
            ],
            c: [zero(0), zero(1), zero(2)],
            sre: [zero(0), zero(1), zero(2)],
            sim: [zero(0), zero(1), zero(2)],
            fre: [zero(0), zero(1), zero(2)],
            fim: [zero(0), zero(1), zero(2)],
            lu: AcLu {
                lu: fs_lu::ComplexLu::new(
                    p.sym
                        .sparse()
                        .expect("complex LU on a block-path plan (Sim::small_signal_lu guards it)"),
                    F::LU,
                ),
                ordered: false,
            },
            lu_ref: None,
            points: None,
            freq_groups: Vec::new(),
            rows: vec![Vec::new(); p.probes.list.len()],
            rowsf: vec![Vec::new(); p.probes.list.len()],
        });
        // core cells: the OP-only conductances (capacitor C*1e-12, floating shunts) are not in
        // AC (probe ac_float); linear C/L aggregates go to C (C, -L, -M)
        for k in 0..3 {
            for v in &mut a.g[k][p.n_dev_cells[k]..] {
                *v = 0.0;
            }
        }
        for ag in &p.cagg {
            a.c[1][ag.cell as usize] = ag.sum;
        }
        for ag in &p.lagg {
            a.c[1][ag.cell as usize] = -ag.sum;
        }
        let cx = AcCx {
            run: p.run,
            tier: F::DEV,
        };
        let b = &mut self.b;
        let mut st = states_mut(&mut b.st);
        for (pos, (gi, g)) in b.groups.iter_mut().enumerate() {
            if p.groups[*gi].ac == AcSupport::Frequency {
                a.freq_groups.push(pos);
            }
            let ab = &mut *a;
            let [g0, g1, g2] = &mut ab.g;
            let [c0, c1, c2] = &mut ab.c;
            let [r0, r1, r2] = &mut ab.sre;
            let [i0, i1, i2] = &mut ab.sim;
            let mut stamp = AcStamp {
                g: [g0, g1, g2],
                c: [c0, c1, c2],
                src_re: [r0, r1, r2],
                src_im: [i0, i1, i2],
            };
            if let Err(e) = g.ac_load(&cx, &b.x, &mut st, &mut stamp) {
                return Err(IterOut::Eval(e.inst));
            }
            let (first, n) = p.probes.range[*gi];
            for k in 0..n {
                if p.groups[*gi].ac_probes[k as usize] == fs_dev::api::AcProbe::Row {
                    let row = &mut a.rows[(first + k) as usize];
                    g.ac_probe_row(k as usize, &mut |u, gv, cv| row.push((u, gv, cv)));
                    if !row
                        .iter()
                        .all(|&(_, gv, cv)| gv.is_finite() && cv.is_finite())
                    {
                        return Err(IterOut::NonFinite);
                    }
                }
            }
        }
        for arr in a.arrays() {
            if !arr.iter().all(|v| v.is_finite()) {
                return Err(IterOut::NonFinite);
            }
        }
        self.ac = Some(a);
        Ok(())
    }

    fn ac_freq(&mut self, omega: f64) {
        self.ac_freq_of(omega, &[]);
    }

    /// (empty `of`: all)
    fn ac_freq_of(&mut self, omega: f64, of: &[bool]) {
        use fs_dev::api::{AcCx, AcFreq};
        let Some(a) = self.ac.as_deref_mut() else {
            return;
        };
        let cx = AcCx {
            run: self.p.run,
            tier: F::DEV,
        };
        for k in 0..3 {
            a.fre[k].iter_mut().for_each(|v| *v = 0.0);
            a.fim[k].iter_mut().for_each(|v| *v = 0.0);
        }
        for &pos in &a.freq_groups {
            let [r0, r1, r2] = &mut a.fre;
            let [i0, i1, i2] = &mut a.fim;
            let mut out = AcFreq {
                re: [r0, r1, r2],
                im: [i0, i1, i2],
            };
            let (gi, g) = &mut self.b.groups[pos];
            let insts = &self.p.groups[*gi].insts;
            if of.is_empty() || insts.iter().any(|&i| of[i as usize]) {
                g.ac_freq_of(&cx, omega, of, &mut out);
            }
        }
        // the frequency-dependent part of the groups' own-row probes
        for &pos in &a.freq_groups {
            let (gi, g) = &self.b.groups[pos];
            let (first, n) = self.p.probes.range[*gi];
            for k in 0..n {
                if self.p.groups[*gi].ac_probes[k as usize] == fs_dev::api::AcProbe::Row {
                    let row = &mut a.rowsf[(first + k) as usize];
                    row.clear();
                    g.ac_probe_row_freq(k as usize, omega, &mut |u, re, im| row.push((u, re, im)));
                }
            }
        }
    }

    fn ac_bufs(&self) -> &AcBufs {
        self.ac.as_deref().expect("ac_load ran")
    }

    fn tf_undefined(&self, out: &mut Vec<fs_ir::UnknownId>) {
        for (_, g) in &self.b.groups {
            g.tf_undefined(&mut |u| out.push(u));
        }
    }

    fn ac_sweep(&mut self, points: usize) {
        if let Some(a) = self.ac.as_deref_mut() {
            a.points = Some(points);
            a.lu.lu.set_sweep_points(points);
        }
    }

    fn ac_tape_over(&self) -> Option<fs_lu::TapeOver> {
        let a = self.ac.as_deref()?;
        let r = a.lu_ref.as_deref().and_then(|r| r.lu.tape_over());
        a.lu.lu.tape_over().or(r)
    }

    fn ac_solve(&mut self, y: &[fs_lu::C64], b: &mut [fs_lu::C64]) -> Result<(), IterOut> {
        // AC pivots: finite and non-zero, no absolute floor (capacitor-only nodes at very low
        // frequencies have |Y| ~ 1e-20, LTspice solves them exactly: probe ac_float); the
        // relative test of the spec LU applies at reorder points and its reuse screen
        // on reuse of the program (`ComplexLu::factor`): a weak pivot reorders at that frequency
        let piv = lu::PivotParams {
            pivtol: 0.0,
            ..self.piv()
        };
        let a = self.ac.as_deref_mut().expect("ac_load ran");
        a.lu.factor(y, piv)?;
        a.lu.lu.solve(b);
        self.solves += 1;
        Ok(())
    }

    fn ac_solve_lanes(
        &mut self,
        ys: &[&[fs_lu::C64]],
        bs: &mut [&mut [fs_lu::C64]],
    ) -> Result<(), (usize, IterOut)> {
        assert!(ys.len() == bs.len(), "lanes: ys/bs");
        let piv = lu::PivotParams {
            pivtol: 0.0,
            ..self.piv()
        };
        let a = self.ac.as_deref_mut().expect("ac_load ran");
        // lanes with the current program; from the first failing lane on, one at a time
        // (factor, then reorder: ac_solve)
        let done = if a.lu.ordered && a.lu.lu.lanes() == ys.len() {
            a.lu.lu.factor_solve_lanes(ys, bs, piv)
        } else {
            0
        };
        self.solves += done as u64;
        for l in done..ys.len() {
            self.ac_solve(ys[l], bs[l]).map_err(|e| (l, e))?;
        }
        Ok(())
    }

    fn ac_solve_gc_lanes(
        &mut self,
        gc: &fs_lu::GcSys,
        ws: &[f64],
        b: &[fs_lu::C64],
        xs: &mut [&mut [fs_lu::C64]],
    ) -> Result<(), (usize, IterOut)> {
        let (g, c) = (gc.g(), gc.c());
        assert!(ws.len() == xs.len(), "lanes: ws/xs");
        let piv = lu::PivotParams {
            pivtol: 0.0,
            ..self.piv()
        };
        let a = self.ac.as_deref_mut().expect("ac_load ran");
        // as `ac_solve_lanes`: lanes with the current program, from the first failing lane on
        // one at a time
        let done = if a.lu.ordered && a.lu.lu.lanes() == ws.len() {
            a.lu.lu.factor_solve_gc_lanes(gc, ws, b, xs, piv)
        } else {
            0
        };
        self.solves += done as u64;
        for l in done..ws.len() {
            let y = ac_y(g, c, ws[l]);
            xs[l].copy_from_slice(b);
            self.ac_solve(&y, xs[l]).map_err(|e| (l, e))?;
        }
        Ok(())
    }

    fn ac_solve_t(&mut self, c: &mut [fs_lu::C64]) -> Result<(), IterOut> {
        let a = self.ac.as_deref_mut().expect("ac_load ran");
        if !a.lu.ordered {
            return Err(IterOut::Singular(0));
        }
        a.lu.lu.solve_transposed(c);
        self.solves += 1;
        Ok(())
    }

    fn ac_noise_lanes(
        &mut self,
        ys: &[&[fs_lu::C64]],
        bs: &mut [&mut [fs_lu::C64]],
        cs: &mut [&mut [fs_lu::C64]],
    ) -> Result<(), (usize, IterOut)> {
        assert!(
            ys.len() == bs.len() && ys.len() == cs.len(),
            "lanes: ys/bs/cs"
        );
        let piv = lu::PivotParams {
            pivtol: 0.0,
            ..self.piv()
        };
        let a = self.ac.as_deref_mut().expect("ac_load ran");
        // as `ac_solve_lanes`, with the transposed solve after each lane's solve
        let done = if a.lu.ordered && a.lu.lu.lanes() == ys.len() {
            a.lu.lu.factor_solve_noise_lanes(ys, bs, cs, piv)
        } else {
            0
        };
        self.solves += 2 * done as u64;
        for l in done..ys.len() {
            self.ac_solve(ys[l], bs[l]).map_err(|e| (l, e))?;
            self.ac_solve_t(cs[l]).map_err(|e| (l, e))?;
        }
        Ok(())
    }

    fn ac_noise_gc_lanes(
        &mut self,
        gc: &fs_lu::GcSys,
        ws: &[f64],
        b: &[fs_lu::C64],
        cv: &[fs_lu::C64],
        bs: &mut [&mut [fs_lu::C64]],
        cs: &mut [&mut [fs_lu::C64]],
    ) -> Result<(), (usize, IterOut)> {
        let (g, c) = (gc.g(), gc.c());
        assert!(
            ws.len() == bs.len() && ws.len() == cs.len(),
            "lanes: ws/bs/cs"
        );
        let piv = lu::PivotParams {
            pivtol: 0.0,
            ..self.piv()
        };
        let a = self.ac.as_deref_mut().expect("ac_load ran");
        // as `ac_noise_lanes`, the lane matrices built inside the factorization
        let done = if a.lu.ordered && a.lu.lu.lanes() == ws.len() {
            a.lu.lu
                .factor_solve_noise_gc_lanes(gc, ws, b, cv, bs, cs, piv)
        } else {
            0
        };
        self.solves += 2 * done as u64;
        for l in done..ws.len() {
            let y = ac_y(g, c, ws[l]);
            bs[l].copy_from_slice(b);
            cs[l].copy_from_slice(cv);
            self.ac_solve(&y, bs[l]).map_err(|e| (l, e))?;
            self.ac_solve_t(cs[l]).map_err(|e| (l, e))?;
        }
        Ok(())
    }

    fn ac_multi_lanes(
        &mut self,
        sys: AcSys,
        ys: &[&[fs_lu::C64]],
        rhs: &fs_lu::MultiRhs,
        xs: &mut [&mut [fs_lu::C64]],
        zs: &mut [&mut [fs_lu::C64]],
    ) -> Result<(), (usize, IterOut)> {
        let m = ys.len();
        assert!(
            xs.len() == rhs.fwd.len() * m && zs.len() == rhs.adj.len() * m,
            "multi: solutions"
        );
        let piv = lu::PivotParams {
            pivtol: 0.0,
            ..self.piv()
        };
        let a = self.ac_lu(sys);
        // as `ac_solve_lanes`: lanes with the current program, from the first failing lane on
        // one at a time
        let done = if a.ordered && a.lu.lanes() == m {
            a.lu.factor_multi_lanes(ys, rhs, xs, zs, piv)
        } else {
            0
        };
        let mut r = (m, Ok(()));
        for (l, y) in ys.iter().enumerate().skip(done) {
            if let Err(e) = a.multi_one(y, (l, m), rhs, xs, zs, piv) {
                r = (l, Err((l, e)));
                break;
            }
        }
        self.solves += (r.0 * rhs.count()) as u64;
        r.1
    }

    fn ac_multi_gc_lanes(
        &mut self,
        sys: AcSys,
        gc: &fs_lu::GcSys,
        ws: &[f64],
        rhs: &fs_lu::MultiRhs,
        xs: &mut [&mut [fs_lu::C64]],
        zs: &mut [&mut [fs_lu::C64]],
    ) -> Result<(), (usize, IterOut)> {
        let m = ws.len();
        assert!(
            xs.len() == rhs.fwd.len() * m && zs.len() == rhs.adj.len() * m,
            "multi: solutions"
        );
        let piv = lu::PivotParams {
            pivtol: 0.0,
            ..self.piv()
        };
        let a = self.ac_lu(sys);
        // as `ac_multi_lanes`, the lane matrices built inside the factorization
        let done = if a.ordered && a.lu.lanes() == m {
            a.lu.factor_multi_gc_lanes(gc, ws, rhs, xs, zs, piv)
        } else {
            0
        };
        let mut r = (m, Ok(()));
        for (l, &w) in ws.iter().enumerate().skip(done) {
            let y = ac_y(gc.g(), gc.c(), w);
            if let Err(e) = a.multi_one(&y, (l, m), rhs, xs, zs, piv) {
                r = (l, Err((l, e)));
                break;
            }
        }
        self.solves += (r.0 * rhs.count()) as u64;
        r.1
    }

    fn ac_noise(&mut self, sink: &mut dyn FnMut(usize, u32, u32, u32, fs_dev::api::noise::Psd)) {
        let cx = fs_dev::api::AcCx {
            run: self.p.run,
            tier: F::DEV,
        };
        let b = &mut self.b;
        let st = states_mut(&mut b.st);
        for (gi, g) in b.groups.iter_mut() {
            let gi = *gi;
            g.ac_noise(&cx, &b.x, &st, &mut |k, a, bb, psd| sink(gi, k, a, bb, psd));
        }
    }

    fn noise_moving(&mut self, sink: &mut dyn FnMut(usize, fs_dev::api::noise::Moving)) {
        let cx = fs_dev::api::AcCx {
            run: self.p.run,
            tier: F::DEV,
        };
        let b = &mut self.b;
        let st = states_mut(&mut b.st);
        for (gi, g) in b.groups.iter_mut() {
            let gi = *gi;
            g.noise_moving(&cx, &b.x, &st, &mut |m| sink(gi, m));
        }
    }

    fn ac_noise_freq(
        &mut self,
        z: &[&[fs_lu::C64]],
        sink: &mut dyn FnMut(usize, u32, &[fs_lu::C64]),
    ) {
        let cx = fs_dev::api::AcCx {
            run: self.p.run,
            tier: F::DEV,
        };
        let Some(a) = self.ac.as_deref() else {
            return;
        };
        for &pos in &a.freq_groups {
            let (gi, g) = &mut self.b.groups[pos];
            let gi = *gi;
            g.ac_noise_freq(&cx, z, &mut |k, v| sink(gi, k, v));
        }
    }

    fn dc_set(&mut self, inst: u32, value: f64) -> bool {
        let mut hit = false;
        for (_, g) in self.b.groups.iter_mut() {
            hit |= g.dc_sweep(inst, value);
        }
        hit
    }

    fn dc_mode(&mut self, on: bool) {
        for (_, g) in self.b.groups.iter_mut() {
            g.dc_sweep_mode(on);
        }
    }

    fn dc_memory(&mut self, kept: &[(usize, f64)]) {
        for &(s, v) in kept {
            self.b.st[1][s] = v;
        }
        for (_, g) in self.b.groups.iter_mut() {
            g.dc_memory();
        }
    }

    fn dc_point(&mut self, sc: &StepCx, first: bool, last: bool) {
        let b = &mut self.b;
        for (_, g) in b.groups.iter_mut() {
            g.dc_point(sc, (!first).then_some(&b.x[..]), last);
        }
    }

    fn output_uic_row(&mut self, out: &mut [f64]) {
        let keep = self.b.x.clone();
        self.b.x.fill(0.0);
        for (_, g) in &self.b.groups {
            g.uic_row(&mut self.b.x);
        }
        for &n in self.p.circuit.heats.iter().flat_map(|h| &h.cold) {
            self.b.x[n as usize] = keep[n as usize];
        }
        self.output(out);
        self.b.x.copy_from_slice(&keep);
    }

    fn output(&mut self, out: &mut [f64]) {
        // after `forget_loads` (until the next load) the row sees zero STEP/ITER cells; the
        // groups' arrays are put back below (rare: the t = 0 row of a skipped-OP transient)
        let held = self.b.loads_forgotten.then(|| {
            let c = &mut self.b.cells;
            let z = |v: &Vec<f64>| vec![0.0; v.len()];
            let (z1, z2) = (z(&c[1]), z(&c[2]));
            [
                std::mem::replace(&mut c[1], z1),
                std::mem::replace(&mut c[2], z2),
            ]
        });
        // S1-accepted point: the port currents (and cell-formed probes) from the cells x was
        // solved with; the groups' `currents` never read the cells, so the swap moves
        // ahead of the probes only when cell-formed probes exist (decks without them keep the
        // pre-code shape: Ir bar, +0.28 % on one deck)
        let snap =
            self.port_snap_on && self.port_snap_at == (self.loads, self.solves) && held.is_none();
        let cell_probes = !self.probe_cols.is_empty();
        if snap && cell_probes {
            swap_port_snap(&mut self.b);
        }
        let b = &mut self.b;
        {
            let st = states_mut(&mut b.st);
            // runtime regime diagnostics of a final point (`.op`, `.dc`, transient rows)
            for (_, g) in b.groups.iter_mut() {
                g.observe(&st);
            }
            for &(pos, first, n) in &b.probe_groups {
                let (first, n) = (first as usize, n as usize);
                let (g, o) = (&b.groups[pos].1, &mut b.probe_vals[first..first + n]);
                if held.is_some() {
                    // no cached value of the forgotten loads either
                    g.currents_unloaded(&b.x, &st, o);
                } else {
                    g.currents(&b.x, &st, o);
                }
            }
        }
        // core-owned capacitor currents of device probes (`Group::probe_caps`)
        // (disjoint borrows hoisted out of the loop: the same values)
        {
            let (pv, s0, i_base) = (&mut b.probe_vals, &b.st[0], self.p.caps.i_base);
            for &(k, kc, sg) in &self.p.probes.caps {
                pv[k as usize] += sg * s0[(i_base + kc) as usize];
            }
        }
        // probes formed from cells (their lists hold the capacitors already)
        if cell_probes {
            for (k, col) in &self.probe_cols {
                b.probe_vals[*k as usize] = port_value(self.p, col, b);
            }
        }
        // plain copies gathered by kind (`SaveGather`); the other columns inline here,
        // not through `save_value` (recursion keeps that out of line, a call per column and
        // point); the same values
        let g = &self.saves_g;
        g.unk.copy(&b.x, out);
        g.probe.copy(&b.probe_vals, out);
        if snap && !cell_probes {
            swap_port_snap(b);
        }
        let s0 = &b.st[0];
        g.state.copy(s0, out);
        g.port.run(&b.cells, &b.x, s0, out);
        for &k in &g.rest {
            let s = &self.p.saves[k as usize];
            out[k as usize] = match *s {
                SaveCol::Unk(u) => b.x[u as usize],
                SaveCol::Probe(j) | SaveCol::UnkProbe(_, j) => b.probe_vals[j as usize],
                SaveCol::State(j) => s0[j as usize],
                SaveCol::StateProbe(j, k) => s0[j as usize] + b.probe_vals[k as usize],
                SaveCol::Nan => fs_spec::NAN,
                SaveCol::Zero => 0.0,
                SaveCol::Port(j) => port_value(self.p, &self.p.port_cols[j as usize], b),
                SaveCol::Sum(_) | SaveCol::Lin(_) => save_value(self.p, s, b),
            };
        }
        if snap {
            swap_port_snap(&mut self.b);
        }
        if let Some([c1, c2]) = held {
            self.b.cells[1] = c1;
            self.b.cells[2] = c2;
        }
    }
}

/// Exchange the kept port ITER cells ([`Engine::port_cells_keep`]) with the live ones; twice
/// restores both exactly. Out of line: only decks with such columns call it.
#[cold]
#[inline(never)]
fn swap_port_snap(b: &mut Bufs) {
    let c = &mut b.cells[2];
    for (v, &i) in b.port_snap.iter_mut().zip(&b.port_snap_idx) {
        std::mem::swap(v, &mut c[i as usize]);
    }
}

/// The value of one output column at the accepted point (after the probe currents; a port
/// current's own-terminal columns, [`port_value`]).
fn save_value(p: &Plan, s: &SaveCol, b: &Bufs) -> f64 {
    match *s {
        SaveCol::Unk(u) => b.x[u as usize],
        SaveCol::Probe(j) | SaveCol::UnkProbe(_, j) => b.probe_vals[j as usize],
        SaveCol::State(j) => b.st[0][j as usize],
        SaveCol::StateProbe(j, k) => b.st[0][j as usize] + b.probe_vals[k as usize],
        SaveCol::Nan => fs_spec::NAN,
        SaveCol::Zero => 0.0,
        SaveCol::Port(j) => port_value(p, &p.port_cols[j as usize], b),
        SaveCol::Sum(ref v) => {
            let mut acc = save_value(p, &v[0], b);
            for s in &v[1..] {
                acc += save_value(p, s, b);
            }
            acc
        }
        SaveCol::Lin(ref v) => lin_value(v, &b.x),
    }
}

/// `sum k * x[u]` of a [`SaveCol::Lin`] column, accumulated in order (no FMA: Rust never
/// contracts, so every tier and platform rounds alike).
pub(crate) fn lin_value(v: &[(f64, fs_ir::UnknownId)], x: &[f64]) -> f64 {
    let mut acc = 0.0;
    for &(k, u) in v {
        acc += k * x[u as usize];
    }
    acc
}

/// A port current `Ix(U1:p)` ([`crate::plan::PortCol`]) from the last load's device cells at
/// the accepted `x` and the linear capacitors' `i0` states, summed in recipe order.
fn port_value(p: &Plan, col: &crate::plan::PortCol, b: &Bufs) -> f64 {
    if col.nan {
        return fs_spec::NAN;
    }
    // the contributions resolved to their cells at plan time (`PortCol::resolve`)
    let mut acc = 0.0;
    for &(r, c, x, sg) in &col.mat_cells {
        acc += sg * (b.cells[r as usize][c as usize] * b.x[x as usize]);
    }
    for &(r, c, sg) in &col.rhs_cells {
        acc += sg * b.cells[r as usize][c as usize];
    }
    for &(k, sg) in &col.caps {
        acc += sg * b.st[0][p.caps.i_base as usize + k];
    }
    for (s, sg) in &col.cols {
        acc += sg * save_value(p, s, b);
    }
    acc
}

#[cfg(test)]
mod copies_tests {
    use super::Copies;

    /// Blocks and single copies give every column the value of its own source; a block ends where
    /// the column or the source jumps.
    #[test]
    fn copies_equal_the_single_ones() {
        let from: Vec<f64> = (0..60).map(|i| 1.5 * f64::from(i) - 7.0).collect();
        let mut pairs: Vec<[u32; 2]> = Vec::new();
        pairs.extend((0..8).map(|i| [1 + i, 20 + i])); // just long enough
        pairs.extend((0..7).map(|i| [9 + i, 40 + i])); // the source jumps; one too short
        pairs.extend((0..12).map(|i| [17 + i, 47 + i])); // the column jumps
        pairs.extend([[29, 5], [31, 4], [32, 4]]);
        let c = Copies::new(&pairs);
        assert_eq!(c.block, [[1, 20, 8], [17, 47, 12]]);
        assert_eq!(c.single.len(), 10);
        let (mut a, mut b) = (vec![-1.0; 34], vec![-1.0; 34]);
        c.copy(&from, &mut a);
        for &[k, j] in &pairs {
            b[k as usize] = from[j as usize];
        }
        assert_eq!(a, b);
        assert_eq!(Copies::new(&[]).block.len(), 0);
    }
}

#[cfg(test)]
mod g17_cw_tests {
    use super::g17_cw_moved_by;
    use fs_ir::UnknownKind::{Branch, Ground, Node};

    // reltol 1e-3, vntol 1e-6, abstol 1e-12 (SPICE defaults)
    fn moved(kind: &[fs_ir::UnknownKind], old: &[f64], new: &[f64]) -> bool {
        g17_cw_moved_by(kind, old, new, 1e-3, 1e-6, 1e-12)
    }

    #[test]
    fn roundoff_of_a_near_zero_branch_current_is_no_move() {
        // a corpus deck: a constraint branch current solved as -2.4e-7 A, refined ~0,
        // largest branch current 4e-4 A: within reltol * 4e-4 + abstol of its kind; the
        // per-unknown node test (reltol * 2.4e-7 + 1e-12) called it a move
        let k = [Ground, Node, Branch, Branch];
        let old = [0.0, 24.0, 4e-4, -2.4e-7];
        let new = [0.0, 24.0, 4e-4, 1e-20];
        assert!(!moved(&k, &old, &new));
        // the same move on a branch current of its kind's scale is a move
        let new2 = [0.0, 24.0, 4e-4 + 5e-7, -2.4e-7];
        assert!(moved(&k, &old, &new2));
    }

    #[test]
    fn node_moves_are_judged_on_the_node_scale() {
        // stale pivot: a clamp node solved 1e-2 V off where nodes reach 5 V: a move
        let k = [Ground, Node, Node, Branch];
        let old = [0.0, 5.0, 1e-2, 1e-3];
        assert!(moved(&k, &old, &[0.0, 5.0, 2e-9, 1e-3]));
        // below reltol * 5 V + vntol: no move; index 0 (ground) never counts
        assert!(!moved(&k, &old, &[1.0, 5.0, 1e-2 + 4e-3, 1e-3]));
    }
}

#[cfg(test)]
mod residual_fused_tests {
    use super::{Rows, fused_rows, g7_rows, g17_rows, g19_rows};

    /// CSR `ptr`, `slots`, `cols`, matrix values, `x`, `rhs`.
    type System = (Vec<u32>, Vec<u32>, Vec<u32>, Vec<f64>, Vec<f64>, Vec<f64>);

    /// A seeded random sparse system with mixed scales (1e-15 .. 1e9, both signs), empty rows,
    /// zero RHS entries and zero unknowns: the scales of companion rows next to small device rows.
    fn system(seed: u64, n_unk: usize) -> System {
        let mut st = seed;
        let mut next = move || {
            st = st
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            st >> 11
        };
        let val = |next: &mut dyn FnMut() -> u64| {
            let k = next() % 25;
            let scale = (0..k).fold(1e-15f64, |f, _| f * 10.0);
            let m = 1.0 + (next() % 1000) as f64 / 997.0;
            let sg = if next() % 2 == 0 { 1.0 } else { -1.0 };
            if next() % 9 == 0 { 0.0 } else { sg * m * scale }
        };
        let (mut ptr, mut slots, mut cols, mut a) =
            (vec![0u32, 0], Vec::new(), Vec::new(), Vec::new());
        for r in 1..n_unk {
            if next() % 11 != 0 {
                let mut cs: Vec<u32> = (1..n_unk as u32).filter(|_| next() % 4 == 0).collect();
                if !cs.contains(&(r as u32)) {
                    cs.push(r as u32);
                }
                cs.sort_unstable();
                for c in cs {
                    slots.push(a.len() as u32);
                    cols.push(c);
                    a.push(val(&mut next));
                }
            }
            ptr.push(slots.len() as u32);
        }
        let x: Vec<f64> = (0..n_unk)
            .map(|i| if i == 0 { 0.0 } else { val(&mut next) })
            .collect();
        let rhs: Vec<f64> = (0..n_unk)
            .map(|i| if i == 0 { 0.0 } else { val(&mut next) })
            .collect();
        (ptr, slots, cols, a, x, rhs)
    }

    fn same(a: f64, b: f64) -> bool {
        a.to_bits() == b.to_bits() || (a.is_nan() && b.is_nan())
    }

    /// The fused pass gives every measure bitwise as the separate passes (G17 normwise
    /// and componentwise, G19, the residual vector and G7's row bounds), also with a NaN or an
    /// infinite matrix entry.
    #[test]
    fn fused_pass_is_bitwise_the_separate_passes() {
        for seed in 0..400u64 {
            let n_unk = 2 + (seed % 37) as usize;
            let (ptr, slots, cols, mut a, x, rhs) = system(seed, n_unk);
            if seed % 50 == 7 && !a.is_empty() {
                a[0] = f64::NAN;
            }
            if seed % 50 == 9 && !a.is_empty() {
                let k = a.len() / 2;
                a[k] = f64::INFINITY;
            }
            let m = Rows {
                n_unk,
                ptr: &ptr,
                slots: &slots,
                cols: &cols,
            };
            let n = n_unk - 1;
            let (mut r17, mut r19, mut rf) = (vec![0.0; n], vec![0.0; n], vec![0.0; n]);
            let (mut g7a, mut g7b) = (vec![0.0; n], vec![0.0; n]);
            let (n17, c17) = g17_rows(m, &a, &x, &rhs, &mut r17);
            let o19 = g19_rows(m, &a, &x, &rhs, &mut r19);
            g7_rows(m, &a, &x, &rhs, &mut g7a);
            let (fn17, fc17, fo19) = fused_rows(m, &a, &x, &rhs, &mut rf, Some(&mut g7b));
            assert!(
                same(n17, fn17) && same(c17, fc17) && same(o19, fo19),
                "seed {seed}"
            );
            for i in 0..n {
                assert!(
                    same(r17[i], rf[i]) && same(r19[i], rf[i]),
                    "seed {seed} r[{i}]"
                );
                assert!(same(g7a[i], g7b[i]), "seed {seed} g7[{i}]");
            }
            // without G7 the bounds buffer is not touched
            let mut rf2 = vec![0.0; n];
            let w = fused_rows(m, &a, &x, &rhs, &mut rf2, None);
            assert!(
                same(w.0, fn17) && same(w.1, fc17) && same(w.2, fo19),
                "seed {seed}"
            );
        }
    }
}

/// The ownership seal holds on a real transient run in both tiers (no core write into
/// device STEP/ITER cells), and catches a deliberate core write ([`seal_poke`]).
#[cfg(test)]
mod own_seal_tests {
    use super::seal_poke;
    use crate::ExecTier;

    /// `op_ptran_rcd` (tests/decks/core: a diode, `.tran`) with an optional deliberate core
    /// write into the first device cell of class rank `poke` before the run's second
    /// evaluation of that class.
    fn run(tier: ExecTier, poke: Option<usize>) {
        let path = fs_spec::manifest_dir!().join("../../tests/decks/core/op_ptran_rcd.net");
        let d = fs_front::load(&path, &fs_front::FrontOptions::default()).expect("deck loads");
        assert!(!d.has_errors(), "{}", d.render_diagnostics());
        let c = d
            .circuits
            .into_iter()
            .next()
            .map(std::sync::Arc::unwrap_or_clone);
        let p = crate::plan(&c.expect("one circuit"), &crate::PlanOptions::default())
            .unwrap_or_else(|d| panic!("{d:?}"));
        seal_poke::ARM.with(|a| a.set(poke));
        let mut sim = crate::Sim::new(&p).unwrap();
        sim.set_lu_tier(crate::LuTier::T1);
        let mut w = fs_ir::output::Waveforms::default();
        let r = sim.run_tran(tier, &mut w);
        seal_poke::ARM.with(|a| a.set(None));
        r.expect("run completes");
    }

    #[test]
    fn own_seal_holds_without_a_core_write() {
        run(ExecTier::T1, None);
        run(ExecTier::T0, None);
    }

    /// A G13n hold that is undone (`Engine::g13n_restore`) repeats the trigger's load on
    /// the live device cells, and the saved ones it puts back are what that load wrote.
    #[test]
    fn own_seal_holds_through_an_undone_g13n_hold() {
        let path = fs_spec::manifest_dir!().join("../../tests/decks/devprobe/idiode_ilim_op.net");
        let d = fs_front::load(&path, &fs_front::FrontOptions::default()).expect("deck loads");
        let p = crate::plan(&d.circuits[0], &crate::PlanOptions::default())
            .unwrap_or_else(|d| panic!("{d:?}"));
        for tier in [ExecTier::T0, ExecTier::T1] {
            let mut sim = crate::Sim::new(&p).unwrap();
            sim.set_lu_tier(crate::LuTier::T1);
            let mut w = fs_ir::output::Waveforms::default();
            let r = sim.run_op(tier, &mut w).expect("run completes");
            assert!(r.guards.g13n_undone > 0, "{tier:?}: the hold must fire");
        }
    }

    #[test]
    fn own_seal_catches_a_core_write() {
        for (tier, k) in [(ExecTier::T1, 2), (ExecTier::T0, 2), (ExecTier::T1, 1)] {
            let e = std::panic::catch_unwind(|| run(tier, Some(k))).expect_err("caught");
            let m = e.downcast_ref::<String>().cloned().unwrap_or_default();
            assert!(
                m.starts_with("Core write into device-owned"),
                "{tier:?} {k}: {m}"
            );
        }
    }
}

#[cfg(test)]
mod nonfinite_where_tests {
    use super::{Rt, TierImpl, nonfinite_where};
    use crate::{t0::T0, t1::T1};

    /// A finite system whose solve is not. `take_solution` moves the solve result into
    /// `x_new` (T1 by swapping it with `sol`, so `sol` then holds the previous, finite iterate);
    /// the G1 stop message must still name the non-finite unknown in every tier.
    fn named<F: TierImpl>() -> String {
        let dir = std::env::temp_dir().join(format!("fs-nonfinite-solve-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("rdiv.net");
        std::fs::write(
            &path,
            "* divider\nV1 a 0 1\nR1 a b 1k\nR2 b 0 1k\n.op\n.end\n",
        )
        .unwrap();
        let d = fs_front::load(&path, &fs_front::FrontOptions::default()).expect("deck loads");
        std::fs::remove_dir_all(&dir).ok();
        let c = d
            .circuits
            .into_iter()
            .next()
            .map(std::sync::Arc::unwrap_or_clone);
        let p = crate::plan(&c.expect("one circuit"), &crate::PlanOptions::default())
            .unwrap_or_else(|d| panic!("{d:?}"));
        let dev = fs_dev::api::DevCaches::new();
        let mut rt = Rt::<F>::new(&p, &dev).expect("engine");
        let u = p.unk_name.iter().position(|s| s == "b").expect("unknown b");
        rt.b.x_new.iter_mut().for_each(|v| *v = 0.5);
        rt.b.sol.iter_mut().for_each(|v| *v = 0.25);
        rt.b.sol[u] = f64::INFINITY;
        let (finite, _) = rt.f.take_solution(&p, &mut rt.b, false);
        assert!(!finite, "the solve result is not finite");
        nonfinite_where(&p, &rt.b)
    }

    #[test]
    fn nonfinite_solve_is_named_in_every_tier() {
        for m in [named::<T0>(), named::<T1>()] {
            assert!(
                m.contains("linear solve result of 'b' = inf (finite system)"),
                "{m}"
            );
        }
    }
}

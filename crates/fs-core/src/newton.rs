//! Newton iteration control. Shared by all tiers: the per-iteration arithmetic is
//! the engine's; modes, reorder points, the convergence decision and the limit live here.
//!
//! - Iteration k evaluates at `x_{k-1}`, folds, factors, solves to `x_k`.
//! - Convergence is tested only in INITFLOAT at k >= 2: no NONCON/CONVFAIL and the node test.
//! - Transitions: JCT -> FIX (reorder next); FIX -> FLOAT when no device limited; TRAN, PRED ->
//!   FLOAT.
//! - Reorder points: INITJCT; INITTRAN iteration 1; the iteration after JCT -> FIX; after a
//!   failed pivot check (the iteration is repeated at the same iterate and counts).
//! - The limit counts every iteration including pivot-failure repeats.
//!
//! FSSPEC-2 ([`Lever`], set per attempt by the step controller):
//! - S2: iteration 1 runs in INITFLOAT at the prediction the controller put into x (and
//!   `S0 := S1`) instead of INITPRED.
//! - S1 (LDA): after iteration 1 (no limiting in load 1), the load of iteration 2 is
//!   evaluated at x1 with `IterCx::lin_check` (states, cells; counted as a load): groups with
//!   `Group::lin_check` test their linearization residual inside it (NONCON, CONVFAIL,
//!   `lin_fail`), the other nonlinear groups run `Group::consistency` at x1 before it. If
//!   every test passes, x1 is accepted with those states (no second solve); otherwise that
//!   load is iteration 2's load and Newton continues (its convergence test ignores
//!   `lin_fail`). A group without any rule switches S1 off for the rest of the analysis.
//! - S3 (ELTE): when iteration 2 fails its convergence test and load 2 did no limiting, the
//!   LTE step estimate from the states at x1 (load 2; linear C/L recomputed from x1, before x2
//!   replaces it); below `ELTE_RATIO * h` (0.25) the attempt ends as `NFail::Elte(estimate)`.
//!   The step controller adds COOL and the self-check cool-off.

use fs_dev::api::{Init, IterCx, Mode, Phase, StepCx};

use crate::engine::{Engine, IterOut};
use crate::sim::RunStats;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum NFail {
    Limit,
    Eval(u32),
    NonFinite,
    /// The IR unknown of the LU's singular column (0: not named).
    Singular(u32),
    Unwritten(u32),
    Mismatch,
    /// FSSPEC-2 S3: early LTE abort with the LTE step estimate at x1.
    Elte(f64),
    /// G14: the LU program of a reorder exceeds the size budget (fatal).
    TooLarge(fs_lu::LuSize),
    /// G13 non-root verification (`fs_g13n`): a held OP/DC convergence that was not
    /// superlinear left the node tolerance on continuing (a minimum of |f|, no root).
    NonRoot,
}

/// FSSPEC-2 levers of one transient attempt (all off in FSSPEC-1).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Lever {
    /// S1 iteration-1 acceptance allowed for this attempt.
    pub lda: bool,
    /// S2: x holds the prediction and S0 = S1; iteration 1 runs in INITFLOAT.
    pub predicted: bool,
    /// S3: the LTE estimator of this attempt (`h` from the step context).
    pub elte: Option<crate::coeffs::LteStep>,
}

impl NFail {
    /// For failure messages: the variant with instance / unknown names resolved (`Singular
    /// (column V(n5))`, `Eval(D1)`); the leading word is the variant name as before.
    pub(crate) fn describe(self, p: &crate::plan::Plan) -> String {
        let inst = |i: u32| {
            p.circuit
                .instances
                .get(i as usize)
                .map_or_else(|| i.to_string(), |x| x.name.to_string())
        };
        match self {
            NFail::Singular(u) if u != 0 => format!(
                "Singular (column {})",
                p.unk_name.get(u as usize).map_or("?", |s| s.as_str())
            ),
            NFail::Singular(_) => "Singular".into(),
            NFail::Eval(i) => format!("Eval({})", inst(i)),
            NFail::Unwritten(i) => format!("Unwritten({})", inst(i)),
            f => format!("{f:?}"),
        }
    }
}

/// Optional 2-cycle detector (G6 trigger at the step floor; G9 in M2): buffers for x_{k-1} and
/// x_{k-2}, preallocated by the caller.
#[derive(Clone)]
pub(crate) struct Cycle {
    pub on: bool,
    pub found: bool,
    pub km1: Vec<f64>,
    pub km2: Vec<f64>,
    /// FSSPEC-2 S3 hook (diagnostic in FSSPEC-1): when set, the LTE estimate is evaluated
    /// after iteration 2 fails its convergence test (states at x1); no action is taken.
    pub elte: Option<crate::coeffs::LteStep>,
    pub elte_est: Option<f64>,
    pub elte_probes: u64,
    /// FSSPEC-2 S1 is off for the rest of the analysis (a nonlinear group has no
    /// consistency rule).
    pub lda_off: bool,
    /// Diagnostic switch: G7 disabled (tests of the guard only; not a spec option).
    pub g7_off: bool,
    /// Diagnostic switch: the OP runs only its pseudo-transient method (op.rs, 6.; tests of that
    /// method only; not a spec option).
    pub ptran_only: bool,
    /// Firing bound of the pseudo-transient OP (Newton solves): `PTRAN_MAX_STEPS`, lower only
    /// through the diagnostic `Sim::set_op_ptran_max_steps` (tests of the bound).
    pub ptran_max_steps: u32,
    /// Diagnostic switch: the OP runs only its source stepping from x = 0 (op.rs, 7.; tests of
    /// that method only; not a spec option).
    pub src0_only: bool,
    /// Firing bound of every source-stepping ramp (op.rs 3., 7., 8.; Newton solves):
    /// `SRC0_MAX_STEPS`, lower
    /// only through the diagnostic `Sim::set_op_src0_max_steps` (tests of the bound).
    pub src0_max_steps: u32,
    /// The next Newton starts with an LU reorder whatever its INIT mode (consumed by it; set by
    /// op.rs `newton_reorder_retry`).
    pub reorder_first: bool,
    /// G9: decision bits of the previous iteration, the flip mask, and the hold
    /// state of the attempt (0 none, 1 held, 2 released for the verification iteration).
    dec_prev: Vec<bool>,
    flip: Vec<bool>,
    g9: u8,
    /// Diagnostic switch: G9 disabled (tests of the guard only; not a spec option).
    pub g9_off: bool,
    /// The last attempt converged by an S1 test: its last load was evaluated at the returned
    /// x (`fs_ldreuse`).
    pub at_x: bool,
    /// G13: x_{k-1} of the current OP/DC iteration, and whether the last
    /// accepted OP/DC Newton converged linearly (a singular limit).
    xs: Vec<f64>,
    g13_singular: bool,
    /// Diagnostic switch: G13 disabled (tests of the guard only; not a spec option).
    pub g13_off: bool,
    /// Decision-flip Newton cut (`.options fs_ncut=1`, candidate, not a spec):
    /// a transient FLOAT iteration `k >= NCUT_MIN_ITER` whose decision bits changed in at
    /// least `NCUT_FLIPS` of the last 8 iterations ends the attempt (NFail::Limit, the usual
    /// h/8 retry). Disarmed until the next accepted point, so the retry has the full limit.
    /// Experimental variants (study only): `fs_ncut` is a bit set,
    /// `NCUT_*` below; 0 = off.
    pub ncut_on: u32,
    ncut_prev: Vec<bool>,
    ncut_prev2: Vec<bool>,
    ncut_hist: u8,
    /// Consecutive flipping iterations that return to the bits of two iterations before.
    ncut_p2: u32,
    /// Set by an attempt the cut ended (read by the transient loop for the retry step).
    pub ncut_fired: bool,
    /// `stats.points` at the last cut (u64::MAX = none): armed while they differ.
    ncut_pt: u64,
    /// Transient soft iteration limit (= itl4, `.options fs_itl`; 0 = off): a FLOAT
    /// iteration `k >= itl` that is not contracting ends the attempt (`NFail::Limit`, the
    /// usual h/8 retry). Set per attempt by the transient loop (0 for backstop attempts).
    pub itl: u32,
    /// Contraction window of the soft limit (`.options fs_itlw=W`, 0..=ITL_W_MAX): the attempt
    /// continues while `s_k <= ITL_CONTRACT * s_{k-W}` (s = the node test's largest step ratio,
    /// W consecutive FLOAT iterations); 0 = a plain cap at `itl`.
    pub itl_w: u32,
    /// Set by an attempt the soft limit ended (read by the transient loop).
    pub itl_fired: bool,
    /// Set by an attempt that ends in `NFail::Limit`: the iterations in a row at its end whose
    /// node test held while device convergence tests failed and were not waived (G7), 0
    /// otherwise. Read only by failure messages (a stall below the device tests).
    pub dev_stall: u32,
    /// The last attempt ended (`NFail::Limit`) while only function tests failed
    /// (`FN_RUN` iterations in a row or more); transient: such attempts in a row.
    pub fn_stall: bool,
    pub fn_fails: u32,
    /// The transient loop's own attempts (not an OP's pseudo transient, whose points are
    /// trials) may take the last resort of a transient point.
    pub fn_tran: bool,
    /// the OP's last resort (op.rs): function tests do not hold a convergence back; a
    /// point accepted against one is counted and warned about.
    pub fn_off: bool,
    /// Iterations of the current attempt whose load limited a device (NONCON > 0), and whether
    /// iteration 1 did. Read by the transient loop's limiting cut (`.options fs_limcut`)
    /// never change the Newton itself.
    pub lim_iters: u32,
    pub lim_k1: bool,
    /// Iterations whose load limited a cut-limited device ([`fs_dev::api::NonconClass`]
    /// `CutLimit`).
    pub cut_iters: u32,
    /// Iterations whose load flipped a region ([`fs_dev::api::NonconClass`] `Flip`).
    pub flip_iters: u32,
    /// G22 kink bracketing: decision bits of the last two transient FLOAT loads of
    /// the attempt (`kb1` the newest; `kb2` meaningful only after a flipping load), the load
    /// point of the last flipping load (`kx`), and the bracket ends (`kp` bits `kb1`, `kq` bits
    /// `kb2`) and the saved iterate (`ks`) of a search (sized at the first search).
    kb1: Vec<bool>,
    kb2: Vec<bool>,
    kx: Vec<f64>,
    kp: Vec<f64>,
    kq: Vec<f64>,
    ks: Vec<f64>,
    /// Diagnostic switch: G22 disabled (tests of the guard only; not a spec option).
    pub g22_off: bool,
    /// G22 no-progress bound: searches in a row without a find, their limit
    /// (`G22_MAX_MISSES`), and G22 switched off for the rest of the run once it is reached.
    kmiss: u32,
    kmiss_max: u32,
    g22_spent: bool,
}

/// fs_ncut: first iteration that may cut, and flips needed in the last 8 iterations.
const NCUT_MIN_ITER: u32 = 10;
const NCUT_FLIPS: u32 = 3;
/// fs_ncut bits (Newton-cut study): 1 the rule; 2 at most one cut per `NCUT_GAP` accepted
/// points (firing bound: cuts <= points / NCUT_GAP + 1); 4 only a period-2 decision cycle
/// (`NCUT_P2` flipping iterations in a row each returning to the bits of two iterations
/// before); 8 the retry keeps h/2 instead of h/8; 16 first iteration `NCUT_MIN_ITER_HI`.
pub const NCUT_BITS_MAX: u32 = 31;
const NCUT_GAP: u64 = 64;
const NCUT_P2: u32 = 4;
const NCUT_MIN_ITER_HI: u32 = 50;
/// fs_itl: largest contraction window, and the contraction factor over the window.
pub const ITL_W_MAX: u32 = 8;
const ITL_CONTRACT: f64 = 0.5;
/// fs_itlb: largest multiplier, and the cut chain after which the retry has the full limit
/// (the retry after `ITLB_CHAIN` cuts in a row runs the full limit: no cascade of soft cuts
/// skips the step sizes at which the full limit converges).
pub const ITLB_MAX: u32 = 10;
pub const ITLB_CHAIN: u32 = 2;

impl Cycle {
    /// Buffers for `n` unknowns and `n_dec` decisions.
    pub fn new(n: usize, n_dec: usize) -> Self {
        Cycle {
            on: false,
            found: false,
            km1: vec![0.0; n],
            km2: vec![0.0; n],
            elte: None,
            elte_est: None,
            elte_probes: 0,
            lda_off: false,
            g7_off: false,
            ptran_only: false,
            ptran_max_steps: fs_spec::op::PTRAN_MAX_STEPS,
            src0_only: false,
            src0_max_steps: fs_spec::op::SRC0_MAX_STEPS,
            reorder_first: false,
            dec_prev: vec![false; n_dec],
            flip: vec![false; n_dec],
            g9: 0,
            g9_off: false,
            at_x: false,
            xs: vec![0.0; n],
            g13_singular: false,
            dev_stall: 0,
            fn_stall: false,
            fn_fails: 0,
            fn_tran: false,
            fn_off: false,
            g13_off: false,
            ncut_on: 0,
            ncut_prev: vec![false; n_dec],
            ncut_prev2: vec![false; n_dec],
            ncut_hist: 0,
            ncut_p2: 0,
            ncut_fired: false,
            ncut_pt: u64::MAX,
            itl: 0,
            itl_w: 0,
            itl_fired: false,
            lim_iters: 0,
            lim_k1: false,
            cut_iters: 0,
            flip_iters: 0,
            kb1: vec![false; n_dec],
            kb2: vec![false; n_dec],
            kx: vec![0.0; n],
            kp: Vec::new(),
            kq: Vec::new(),
            ks: Vec::new(),
            g22_off: false,
            kmiss: 0,
            kmiss_max: fs_spec::guards::G22_MAX_MISSES,
            g22_spent: false,
        }
    }
}

fn close(reltol: f64, atol: f64, a: f64, b: f64) -> bool {
    (a - b).abs() <= reltol * fs_spec::fmax(a.abs(), b.abs()) + atol
}

/// `x == x_{k-2}` within the node tolerance and `x != x_{k-1}` (at iteration >= G9_MIN_ITER).
#[allow(clippy::needless_range_loop)]
fn two_cycle<E: Engine>(e: &E, c: &Cycle) -> bool {
    let p = e.plan();
    let (x, o) = (e.x(), &p.opts);
    let mut same2 = true;
    let mut same1 = true;
    for i in 1..x.len() {
        let atol = match p.unk_kind[i] {
            fs_ir::UnknownKind::Branch => o.abstol,
            _ => o.vntol,
        };
        same2 &= close(o.reltol, atol, x[i], c.km2[i]);
        same1 &= close(o.reltol, atol, x[i], c.km1[i]);
    }
    same2 && !same1
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn newton<E: Engine>(
    e: &mut E,
    sc: &StepCx,
    phase: Phase,
    init: Init,
    maxiter: u32,
    gmin: f64,
    stats: &mut RunStats,
    cyc: &mut Cycle,
) -> Result<u32, NFail> {
    newton_v(
        e,
        sc,
        phase,
        init,
        maxiter,
        gmin,
        stats,
        cyc,
        Lever::default(),
    )
}

/// [`newton`] with the FSSPEC-2 levers of a transient attempt.
#[allow(clippy::too_many_arguments)]
pub(crate) fn newton_v<E: Engine>(
    e: &mut E,
    sc: &StepCx,
    phase: Phase,
    init: Init,
    maxiter: u32,
    gmin: f64,
    stats: &mut RunStats,
    cyc: &mut Cycle,
    lv: Lever,
) -> Result<u32, NFail> {
    cyc.g9 = 0;
    let mut hold = None;
    // (cost only): one instantiation per phase class, so a transient iteration carries
    // none of the OP-only state (G13/G13n creep, stall, two-pass) in its registers
    let mut r = if crate::engine::is_op(phase) {
        newton_inner::<E, true>(e, sc, phase, init, maxiter, gmin, stats, cyc, lv, &mut hold)
    } else {
        newton_inner::<E, false>(e, sc, phase, init, maxiter, gmin, stats, cyc, lv, &mut hold)
    };
    if let Some(h) = hold {
        // G13n save-and-undo (C2): only a non-root changes the attempt; every other end
        // of a held attempt (root, cap, limit, error) returns the trigger iterate exactly as
        // without the guard. A check-mode T0/T1 mismatch inside the hold is never undone: it
        // stays a failure (the lockstep report is kept anyway, but the attempt must not go on).
        if !matches!(r, Err(NFail::NonRoot | NFail::Mismatch)) {
            r = Ok(g13n_undo(e, sc, phase, stats, cyc, *h));
        }
    }
    if cyc.g9 == 1 {
        // a held attempt that failed: holds end with the attempt
        e.g9_release();
    }
    cyc.g9 = 0;
    r
}

/// G13: the largest step of iteration k (`x` = x_k, `old` = x_{k-1}) in units of the node
/// test's tolerance, and the unknown it is at (the first of equal maxima; 0 when no step).
#[allow(clippy::needless_range_loop)]
fn norm_step<E: Engine>(e: &E, old: &[f64]) -> (f64, usize) {
    let p = e.plan();
    let (x, o) = (e.x(), &p.opts);
    let (mut s, mut at) = (0.0f64, 0usize);
    for i in 1..x.len() {
        let atol = match p.unk_kind[i] {
            fs_ir::UnknownKind::Branch => o.abstol,
            _ => o.vntol,
        };
        let tol = o.reltol * fs_spec::fmax(x[i].abs(), old[i].abs()) + atol;
        let si = (x[i] - old[i]).abs() / tol;
        if si > s {
            (s, at) = (si, i);
        }
    }
    (s, at)
}

/// G13n save-and-undo (C2): the Newton state at the first held iterate of an
/// attempt (the engine's part: `Engine::g13n_save`), and whether the LU order changed since.
struct G13nHold {
    k: u32,
    run: u32,
    s_at: usize,
    g7: bool,
    waived: bool,
    cyc: Cycle,
    stats: RunStats,
    inexact: bool,
}

/// Undoes a G13n hold that did not end as a non-root: the engine, `cyc` and `stats` go back to
/// the trigger iterate (the G13n counters stay as counted), which is then accepted the way the
/// unguarded `newton_inner` accepts it there (converged, no creep, `cyc.g9 == 0`).
fn g13n_undo<E: Engine>(
    e: &mut E,
    sc: &StepCx,
    phase: Phase,
    stats: &mut RunStats,
    cyc: &mut Cycle,
    h: G13nHold,
) -> u32 {
    // the trigger iteration's load (an unlimited FLOAT load, as `newton_inner` built it)
    let ic = IterCx {
        step: sc,
        mode: Mode {
            phase,
            init: Init::Float,
        },
        iter: h.k,
        lin_check: false,
    };
    e.g13n_restore(&ic);
    *cyc = h.cyc;
    let g = stats.guards.clone();
    *stats = h.stats;
    let gs = &mut stats.guards;
    (gs.g13n_root, gs.g13n_nonroot, gs.g13n_capped) = (g.g13n_root, g.g13n_nonroot, g.g13n_capped);
    gs.g13n_undone = g.g13n_undone + 1;
    gs.g13n_inexact = g.g13n_inexact + h.inexact as u64;
    g13_linear(e, stats, cyc, h.run, h.s_at);
    if h.g7 {
        stats.guards.g7 += 1;
    }
    if h.waived {
        stats.guards.g7_waived += 1;
    }
    h.k
}

/// G13: a convergence after `G13_RUN` step ratios in the linear band (`run`, largest step at
/// `s_at`) is a singular limit: counted, and the next OP/DC attempt has to confirm.
fn g13_linear<E: Engine>(e: &E, stats: &mut RunStats, cyc: &mut Cycle, run: u32, s_at: usize) {
    if run >= fs_spec::guards::G13_RUN {
        if e.plan().nojac_unk[s_at] {
            // G13 NoJacob exemption: the largest step is at a NoJacob B source's unknown,
            // whose fixed point converges linearly by design (no singular limit); LTspice
            // accepts it at the tolerance (nja*). Counted only.
            stats.guards.g13_nojacob += 1;
        } else {
            // G13: converged linearly (a singular limit): accepted, counted, and the next
            // OP/DC attempt has to confirm
            cyc.g13_singular = true;
            stats.guards.g13_singular += 1;
        }
    }
}

/// G13 budget per analysis: `max(G13_MIN_BUDGET, G13_BUDGET_FRACTION * (points + rows))`.
fn g13_budget_ok(stats: &RunStats) -> bool {
    let b = fs_spec::fmax(
        fs_spec::guards::G13_MIN_BUDGET as f64,
        (stats.points + stats.rows) as f64 * fs_spec::guards::G13_BUDGET_FRACTION,
    );
    (stats.guards.g13_holds as f64) < b
}

/// G15 budget per analysis: `max(G15_MIN_BUDGET, G15_BUDGET_FRACTION * (points + rows))`.
fn g15_budget_ok(stats: &RunStats) -> bool {
    let b = fs_spec::fmax(
        fs_spec::guards::G15_MIN_BUDGET as f64,
        (stats.points + stats.rows) as f64 * fs_spec::guards::G15_BUDGET_FRACTION,
    );
    (stats.guards.g15 as f64) < b
}

/// G9 budget per analysis: `max(G9_MIN_BUDGET, G9_BUDGET_FRACTION * points)` holds.
fn g9_budget_ok(stats: &RunStats) -> bool {
    let b = fs_spec::fmax(
        fs_spec::guards::G9_MIN_BUDGET as f64,
        stats.points as f64 * fs_spec::guards::G9_BUDGET_FRACTION,
    );
    (stats.guards.g9_holds as f64) < b
}

/// G13n trigger at a converged iteration `k`: `(creep, jump)`. `ratio` the
/// last step ratio `s_k/s_k-1`, `rratio` the residual ratio `R_k/R_k-1`, `r_cur` = `R_k`, `nojac`
/// whether the step maximum sits at a NoJacob unknown.
fn g13n_trigger(
    k: u32,
    ratio: f64,
    rratio: f64,
    r_cur: f64,
    abstol: f64,
    nojac: bool,
) -> (bool, bool) {
    use fs_spec::guards::{G13_RATIO_LO, G13N_JUMP, G13N_RFLOOR, G13N_RMIN};
    // only where the residual did not converge superlinearly (`G13N_RMIN`), from iteration 3 (x_1
    // and the initial guess say nothing about the limit)
    let live = k >= 3 && r_cur > 0.0 && ratio.is_finite() && rratio >= G13N_RMIN;
    // a NoJacob B source's fixed point converges linearly by design (G13 exemption): no creep
    // trigger at its unknown
    let creep = live && ratio >= G13_RATIO_LO && !nojac;
    // the jump test needs the previous residual above the current tolerance and above
    // `G13N_RFLOOR` (a ratio of two residuals at that level is noise of the device evaluation,
    // whatever abstol the deck sets)
    let jump = live
        && ratio > 0.0
        && r_cur / rratio > fs_spec::fmax(abstol, G13N_RFLOOR)
        && rratio > G13N_JUMP * ratio;
    (creep, jump)
}

/// `OP` = [`crate::engine::is_op`]`(phase)`, fixed at compile time.
#[allow(clippy::too_many_arguments)]
fn newton_inner<E: Engine, const OP: bool>(
    e: &mut E,
    sc: &StepCx,
    phase: Phase,
    init: Init,
    maxiter: u32,
    gmin: f64,
    stats: &mut RunStats,
    cyc: &mut Cycle,
    lv: Lever,
    hold: &mut Option<Box<G13nHold>>,
) -> Result<u32, NFail> {
    debug_assert_eq!(OP, crate::engine::is_op(phase));
    let mut mode = if lv.predicted { Init::Float } else { init };
    let mut reorder =
        matches!(init, Init::Jct | Init::Tran) | std::mem::take(&mut cyc.reorder_first);
    let mut k = 0u32;
    // DC with nodesets: one extra pass after leaving INITFIX
    // (SPICE3 `ipass`)
    let two_pass = e.plan().has_nodeset && OP;
    let mut ipass = false;
    // S1: iteration 2's load, already evaluated at x1 by a failed iteration-1 acceptance
    let mut pre: Option<(u32, u32)> = None;
    cyc.found = false;
    cyc.elte_est = None;
    cyc.at_x = false;
    stats.guards.g17_last = None;
    let nb = cyc.ncut_on;
    let ncut = nb & 1 != 0
        && phase == Phase::Tran
        && cyc.ncut_pt != stats.points
        && (nb & 2 == 0
            || cyc.ncut_pt == u64::MAX
            || stats.points >= cyc.ncut_pt.saturating_add(NCUT_GAP));
    cyc.ncut_fired = false;
    if ncut {
        cyc.ncut_hist = 0;
        cyc.ncut_p2 = 0;
        cyc.ncut_prev.copy_from_slice(e.decisions());
        cyc.ncut_prev2.copy_from_slice(e.decisions());
    }
    // fs_itl soft limit: the step ratios of the last FLOAT iterations (ring indexed by k),
    // `nt` how many consecutive FLOAT iterations they cover; tracking starts W + 1 iterations
    // before the limit
    let itl_on = cyc.itl > 0 && phase == Phase::Tran;
    let itl_w = cyc.itl_w.min(ITL_W_MAX);
    let itl_from = cyc.itl.saturating_sub(itl_w + 1);
    let mut s_ring = [0.0f64; (ITL_W_MAX + 1) as usize];
    let mut nt = 0u32;
    cyc.itl_fired = false;
    cyc.dev_stall = 0;
    cyc.lim_iters = 0;
    cyc.lim_k1 = false;
    cyc.cut_iters = 0;
    cyc.flip_iters = 0;
    // iterations in a row whose node test held while device tests failed unwaived
    let mut dstall = 0u32;
    // Of those, the iterations in a row where only function tests failed; `fn_carry`: a
    // failed function test of a load whose solve was repeated at the same x (pivot failure,
    // reorder): the repeated load has equal inputs and cannot fail, so the failure is kept
    let (mut fstall, mut fn_carry) = (0u32, false);
    cyc.fn_stall = false;
    // per-iteration trace (diagnostics only; reads, never changes a result)
    let tr = phase == Phase::Tran && e.ndiag().is_some_and(|d| d.it.is_some());
    if tr {
        let (x0, bits) = (e.x().to_vec(), e.decisions().to_vec());
        if let Some(it) = e.ndiag().and_then(|d| d.it.as_mut()) {
            it.begin(sc.t, sc.h, lv.predicted, lv.lda, &x0, &bits);
        }
    }
    // G13: OP/DC only; `s_prev` the last normalized step, `ratio` the last step
    // ratio, `run` the ratios in a row inside the linear band; `verify`: this attempt starts
    // from a singular limit and must confirm a superlinear convergence (`held`: budget taken)
    let creep_on = OP && !cyc.g13_off;
    let verify = creep_on && std::mem::take(&mut cyc.g13_singular);
    let (mut s_prev, mut ratio, mut run, mut held) = (0.0f64, f64::INFINITY, 0u32, false);
    // G13 non-root verification: `r_prev` the KCL residual of the last unlimited FLOAT
    // iteration (NaN: none), `rratio` the last residual ratio (NaN: unknown), `n_hold` the
    // iterations held so far (0: not holding); `g13n` holds (else count only)
    let (mut r_prev, mut r_cur, mut rratio) = (f64::NAN, f64::NAN, f64::NAN);
    let mut n_hold = 0u32;
    // the iteration whose load inputs `Engine::g13n_pre` saved last (0: none)
    let mut pre_k = 0u32;
    let g13n = creep_on && e.plan().opts.g13n;
    // the unknown of the last step's maximum (G13 NoJacob exemption)
    let mut s_at = 0usize;
    // G15: OP/DC only; `g15_run` the stalled iterations in a row (node test held,
    // device tests failing unwaived, unlimited FLOAT, normalized step <= G15_SIGMA)
    let stall_on = OP;
    let mut g15_run = 0u32;
    // G22 kink bracketing: transient only; `kn` the FLOAT loads tracked since the
    // attempt start or the last search, `kflip` the last tracked load flipped the bits, `kback`
    // flipping loads in a row that returned to the bits of two loads before, `kfire` this
    // iteration completed a bit 2-cycle (a search is due), `ksearch` searches of this attempt
    let kink_on = phase == Phase::Tran && !cyc.g22_off && !cyc.g22_spent;
    let (mut kn, mut kflip, mut kback, mut ksearch) = (0u32, false, 0u32, 0u32);
    loop {
        // the caller's cancellation hook (Sim::set_interrupt): it may unwind; no lock or shared
        // state is held here. Never changes a result: it returns or the run is gone.
        if let Some(stop) = e.interrupt() {
            stop();
        }
        k += 1;
        if k > maxiter {
            cyc.dev_stall = dstall;
            fn_ended(cyc, fstall);
            return Err(NFail::Limit);
        }
        let test = mode == Init::Float && k >= 2;
        let ic = IterCx {
            step: sc,
            mode: Mode { phase, init: mode },
            iter: k,
            lin_check: false,
        };
        if reorder {
            stats.reorders += 1;
        }
        let g7 = k >= fs_spec::guards::G7_MIN_ITER && !cyc.g7_off;
        // G17: this iterate may be accepted by the FSSPEC-2 S1 test below (same conditions
        // except the load's NONCON, which the engine knows)
        let g17c = crate::engine::G17Cx {
            s1: lv.lda
                && !cyc.lda_off
                && (k == 1 || (k >= 2 && e.plan().opts.ldak && mode == Init::Float && cyc.g9 == 0)),
            cont: (stats.guards.g17_continued as f64)
                < fs_spec::fmax(
                    fs_spec::guards::G17_CONT_MIN as f64,
                    fs_spec::guards::G17_CONT_FRACTION * (stats.points + stats.rows) as f64,
                ),
            reorder: (stats.guards.g17_reorders as f64)
                < fs_spec::fmax(
                    fs_spec::guards::G17_REORDER_MIN as f64,
                    fs_spec::guards::G17_REORDER_FRACTION * (stats.points + stats.rows) as f64,
                ),
            // the check schedule: every candidate once a check of this analysis
            // exceeded G17_WATCH, else every G17_EVERY-th candidate
            check: stats.guards.g17_watch > 0
                || stats.guards.g17_cands % fs_spec::guards::G17_EVERY == 0,
            g19: stats.guards.g19_on,
            cw_on: stats.guards.g17_cw_on,
        };
        // G13n save-and-undo (C2): the inputs of a load that may end in a trigger (k >= 3,
        // FLOAT, not the S1 iteration-2 load evaluated before), while not holding
        if g13n && n_hold == 0 && k >= 3 && mode == Init::Float && pre.is_none() {
            e.g13n_pre();
            pre_k = k;
        }
        let itl_track = itl_on && itl_w > 0 && k >= itl_from && mode == Init::Float;
        if creep_on || stall_on || itl_track {
            cyc.xs.copy_from_slice(e.x());
        }
        let out = match pre.take() {
            Some((noncon, convfail)) => {
                e.solve(&ic, gmin, reorder, test, g7, g17c, noncon, convfail)
            }
            None => {
                stats.iterations += 1;
                e.iterate(&ic, gmin, reorder, test, g7, g17c)
            }
        };
        reorder = false;
        if matches!(
            out,
            IterOut::PivotFail | IterOut::Repivot { .. } | IterOut::Reorder { .. }
        ) {
            fn_carry |= e.fn_failed().0 > 0;
        }
        match out {
            IterOut::PivotFail => {
                stats.pivot_failures += 1;
                // G13n: the LU order may change during a hold (not restorable; counted)
                if let Some(h) = hold.as_mut() {
                    h.inexact = true;
                }
                reorder = true;
                continue;
            }
            IterOut::Repivot {
                g17_fired,
                g17_refines,
            } => {
                // the firing that led here counts like every other one
                stats.guards.g17 += u64::from(g17_fired);
                stats.guards.g17_refines += u64::from(g17_refines);
                stats.guards.g17_repivots += 1;
                if let Some(h) = hold.as_mut() {
                    h.inexact = true;
                }
                reorder = true;
                continue;
            }
            IterOut::Reorder {
                g17_fired,
                g17_refines,
                g17_ferr,
                g17_cw_prov,
            } => {
                stats.guards.g17 += u64::from(g17_fired);
                stats.guards.g17_refines += u64::from(g17_refines);
                // Counted (the scan's firing census), the sticky mode is not engaged here
                stats.guards.g17_ferr += u64::from(g17_ferr);
                stats.guards.g17_cw_prov += u64::from(g17_cw_prov);
                stats.guards.g17_cw_reord += u64::from(g17_cw_prov);
                stats.guards.g17_reorders += 1;
                if let Some(h) = hold.as_mut() {
                    h.inexact = true;
                }
                reorder = true;
                continue;
            }
            IterOut::Singular(u) => return Err(NFail::Singular(u)),
            IterOut::Eval(i) => {
                stats.guards.g1 += 1;
                return Err(NFail::Eval(i));
            }
            IterOut::NonFinite => {
                stats.guards.g1 += 1;
                return Err(NFail::NonFinite);
            }
            IterOut::Unwritten(i) => return Err(NFail::Unwritten(i)),
            IterOut::Mismatch => return Err(NFail::Mismatch),
            IterOut::TooLarge(sz) => return Err(NFail::TooLarge(sz)),
            IterOut::Ok {
                noncon,
                convfail,
                conv,
                g7,
                waived,
                g7_void,
                g17_fired,
                g17_kept,
                g17_cont,
                g17_refines,
                g17_omega,
                g17_cand,
                g17_checked,
                g17_grown,
                g17_watch,
                g17_cw_skipped,
                g17_cw_hidden,
                g17_cw_sig,
                g17_ferr,
                g17_cw_prov,
                g19,
                g17_stall,
                res_passes,
                res_saved,
            } => {
                if noncon > 0 {
                    cyc.lim_iters += 1;
                    cyc.lim_k1 |= k == 1;
                    let (flips, cuts) = e.noncon_split();
                    cyc.cut_iters += (cuts > 0) as u32;
                    cyc.flip_iters += (flips > 0) as u32;
                }
                if g7_void {
                    stats.guards.g7_void += 1;
                }
                if g17_fired {
                    stats.guards.note_g17(
                        sc.t,
                        f64::from_bits(g17_omega),
                        g17_kept,
                        g17_cont,
                        g17c.cont,
                    );
                }
                // (stats only): whether this iterate, if it ends the attempt, carries an
                // unresolved inaccurate solve (`g17_fired` implies a candidate)
                stats.guards.g17_last =
                    (g17_fired && !g17_kept && !g17_cont).then(|| f64::from_bits(g17_omega));
                stats.guards.g17_refines += u64::from(g17_refines);
                stats.guards.g17_cands += u64::from(g17_cand);
                stats.guards.g17_checks += u64::from(g17_checked);
                stats.guards.g17_watch += u64::from(g17_watch);
                stats.guards.g17_grown += u64::from(g17_grown);
                stats.guards.g17_cw_skipped += u64::from(g17_cw_skipped);
                stats.guards.g17_cw_hidden += u64::from(g17_cw_hidden);
                stats.guards.g17_cw_sig += u64::from(g17_cw_sig);
                stats.guards.g17_ferr += u64::from(g17_ferr);
                stats.guards.g17_cw_prov += u64::from(g17_cw_prov);
                // G17 sticky error-bound mode: a provable refinement engages
                // the analysis (or keeps it engaged); `G17_CW_QUIET` consecutive iterations
                // without one disengage it
                {
                    let gs = &mut stats.guards;
                    if g17_cw_prov {
                        gs.g17_cw_engaged += u64::from(!gs.g17_cw_on);
                        gs.g17_cw_on = true;
                        gs.g17_cw_quiet = 0;
                    } else if gs.g17_cw_on {
                        gs.g17_cw_quiet += 1;
                        if gs.g17_cw_quiet >= fs_spec::guards::G17_CW_QUIET {
                            gs.g17_cw_on = false;
                            gs.g17_cw_quiet = 0;
                            gs.g17_cw_disengaged += 1;
                        }
                    }
                }
                // G19: engage on a relevant trial; while engaged, switch off after
                // `G19_QUIET` consecutive transient solves whose correction stayed within the
                // node tolerance (a solve below `G19_OMEGA`, not refined, counts as one)
                {
                    use crate::engine::{G19_ENGAGE, G19_REFINED, G19_RELEVANT, G19_TRIAL};
                    let gs = &mut stats.guards;
                    gs.g19_trials += u64::from(g19 & G19_TRIAL != 0);
                    gs.g19_refines += u64::from(g19 & G19_REFINED != 0);
                    if g19 & G19_ENGAGE != 0 {
                        gs.g19_engaged += 1;
                        gs.g19_on = true;
                        gs.g19_quiet = 0;
                    } else if gs.g19_on {
                        if g19 & G19_RELEVANT != 0 {
                            gs.g19_quiet = 0;
                        } else {
                            gs.g19_quiet += 1;
                            if gs.g19_quiet >= fs_spec::guards::G19_QUIET {
                                gs.g19_on = false;
                                gs.g19_quiet = 0;
                                gs.g19_disengaged += 1;
                            }
                        }
                    }
                }
                stats.guards.g17_stall += u64::from(g17_stall);
                stats.guards.res_passes += u64::from(res_passes);
                stats.guards.res_saved += u64::from(res_saved);
                // G7 per-device waiver: `waived` stands in for `convfail == 0`,
                // at most `G7_WAIVE_MIN + G7_WAIVE_FRACTION * points` per analysis (OP/DC: the
                // rows written so far stand for the points)
                let waive_ok = waived && {
                    let pts = if phase == Phase::Tran {
                        stats.points
                    } else {
                        stats.rows
                    };
                    let budget = fs_spec::guards::G7_WAIVE_MIN as f64
                        + pts as f64 * fs_spec::guards::G7_WAIVE_FRACTION;
                    let ok = (stats.guards.g7_waived as f64) < budget;
                    if !ok && test && noncon == 0 && conv && !ipass {
                        stats.guards.g7_waive_saturated += 1;
                    }
                    ok
                };
                // What only the sources' own functions hold
                // back, and the last resort that accepts it with a WARNING: the OP's (`fn_off`)
                // or a transient point whose attempts keep ending this way
                let (nfn, fn_inst) = if convfail > 0 {
                    e.fn_failed()
                } else {
                    (0, None)
                };
                let others_ok = convfail == nfn || waive_ok;
                let carried = std::mem::take(&mut fn_carry);
                let node_ok = test && noncon == 0 && conv && !ipass;
                let fn_only = node_ok && others_ok && ((nfn > 0 && !waive_ok) || carried);
                fstall = if fn_only { fstall + 1 } else { 0 };
                let unmet = fn_only
                    && (cyc.fn_off
                        || (cyc.fn_tran
                            && phase == Phase::Tran
                            && cyc.fn_fails >= FN_FAILS
                            && fstall >= FN_RUN));
                let converged = node_ok && others_ok && (!fn_only || unmet);
                dstall = if test && noncon == 0 && conv && !ipass && convfail > 0 && !waive_ok {
                    dstall + 1
                } else {
                    0
                };
                if k == 2 && !converged {
                    // S3 (and its FSSPEC-1 diagnostic probe): the states of load 2 are at x1,
                    // and so is x until the commit below
                    // only when load 2 evaluated every device at x1 (no limiting)
                    if let Some(l) = lv.elte.filter(|_| noncon == 0) {
                        if let Some(est) = e.lte_now(sc, &l) {
                            if est < crate::hooks::ELTE_RATIO * sc.h {
                                return Err(NFail::Elte(est));
                            }
                        }
                    } else if let Some(l) = cyc.elte {
                        cyc.elte_est = e.lte_now(sc, &l);
                        cyc.elte_probes += 1;
                    }
                }
                if cyc.on {
                    std::mem::swap(&mut cyc.km1, &mut cyc.km2);
                    cyc.km1.copy_from_slice(e.x());
                }
                // G22: the decision bits of this load, evaluated at its load point x_{k-1}
                // (`e.x()` until the commit)
                let mut kfire = false;
                if kink_on && mode == Init::Float {
                    let bits = e.decisions();
                    if kn == 0 {
                        cyc.kb1.copy_from_slice(bits);
                        kflip = false;
                        kback = 0;
                    } else if bits != &cyc.kb1[..] {
                        let back = kflip && bits == &cyc.kb2[..];
                        kback = if back { kback + 1 } else { 0 };
                        if kback >= fs_spec::guards::G22_MIN_BACK {
                            // bracket: P = this load point (these bits), Q = the last flipping
                            // load point (the bits of the previous load)
                            kfire = true;
                            let n = cyc.kx.len();
                            cyc.kp.resize(n, 0.0);
                            cyc.kq.resize(n, 0.0);
                            cyc.kp.copy_from_slice(e.x());
                            cyc.kq.copy_from_slice(&cyc.kx);
                        }
                        cyc.kx.copy_from_slice(e.x());
                        std::mem::swap(&mut cyc.kb1, &mut cyc.kb2);
                        cyc.kb1.copy_from_slice(bits);
                        kflip = true;
                    } else {
                        kflip = false;
                        kback = 0;
                    }
                    kn += 1;
                }
                e.commit();
                if tr {
                    let (x, bits) = (e.x().to_vec(), e.decisions().to_vec());
                    if let Some(it) = e.ndiag().and_then(|d| d.it.as_mut()) {
                        it.iter(k, mode_code(mode), noncon, convfail, conv, &x, &bits);
                        if converged && cyc.g9 != 1 {
                            it.converged(&x);
                        }
                    }
                }
                if itl_track {
                    s_ring[(k % (ITL_W_MAX + 1)) as usize] = norm_step(e, &cyc.xs).0;
                    nt += 1;
                } else {
                    nt = 0;
                }
                if creep_on {
                    // G13: only unlimited FLOAT iterations extend a creep run
                    if noncon == 0 && mode == Init::Float {
                        let (s, at) = norm_step(e, &cyc.xs);
                        s_at = at;
                        ratio = if s == 0.0 {
                            0.0
                        } else if s_prev > 0.0 {
                            s / s_prev
                        } else {
                            f64::INFINITY
                        };
                        let in_band = (fs_spec::guards::G13_RATIO_LO
                            ..=fs_spec::guards::G13_RATIO_HI)
                            .contains(&ratio);
                        run = if in_band { run + 1 } else { 0 };
                        s_prev = s;
                        r_cur = e.kcl_resid();
                        rratio = if r_cur == 0.0 {
                            0.0
                        } else if r_prev > 0.0 {
                            r_cur / r_prev
                        } else {
                            f64::NAN
                        };
                        r_prev = r_cur;
                    } else {
                        (run, s_prev, ratio, s_at) = (0, 0.0, f64::INFINITY, 0);
                        (r_prev, r_cur, rratio) = (f64::NAN, f64::NAN, f64::NAN);
                    }
                }
                if stall_on {
                    // G15: the stall counts only iterations whose node test held (`dstall`)
                    let q = dstall > 0 && conv && noncon == 0;
                    let s = if q {
                        norm_step(e, &cyc.xs).0
                    } else {
                        f64::INFINITY
                    };
                    g15_run = if q && s <= fs_spec::guards::G15_SIGMA {
                        g15_run + 1
                    } else {
                        0
                    };
                    if g15_run >= fs_spec::guards::G15_RUN {
                        if g15_budget_ok(stats) {
                            // G15: accept this iterate (the node test held)
                            stats.guards.g15 += 1;
                            return Ok(k);
                        }
                        stats.guards.g15_saturated += 1;
                        g15_run = 0;
                    }
                }
                // G13: an attempt that starts from a singular limit accepts only a superlinear
                // convergence (k >= 3, last step ratio below the linear band); otherwise Newton
                // continues within the same limit (one budget unit per attempt)
                let creep =
                    converged && verify && !(k >= 3 && ratio < fs_spec::guards::G13_RATIO_LO) && {
                        if held {
                            true
                        } else if g13_budget_ok(stats) {
                            held = true;
                            stats.guards.g13_holds += 1;
                            true
                        } else {
                            stats.guards.g13_saturated += 1;
                            false
                        }
                    };
                // G13 non-root verification: a convergence with a residual above roundoff
                // that is not superlinear (creep) or whose residual shrank far less than its
                // step (jump: the Jacobian changed, a kink) is held; Newton continues
                if creep_on && cyc.g9 == 0 {
                    let (g13n_creep, g13n_jump) = if converged && !creep {
                        g13n_trigger(
                            k,
                            ratio,
                            rratio,
                            r_cur,
                            e.plan().opts.abstol,
                            e.plan().nojac_unk[s_at],
                        )
                    } else {
                        (false, false)
                    };
                    let trig = g13n_creep || g13n_jump;
                    if trig && n_hold == 0 {
                        stats.guards.g13n_creep += g13n_creep as u64;
                        stats.guards.g13n_jump += g13n_jump as u64;
                    }
                    if g13n && n_hold > 0 && (!conv || noncon > 0) {
                        // the held iterate was no root: the attempt fails (next OP method)
                        stats.guards.g13n_nonroot += 1;
                        return Err(NFail::NonRoot);
                    }
                    if g13n && trig {
                        if n_hold < fs_spec::guards::G13N_HOLD_MAX {
                            if n_hold == 0 {
                                // C2: save the trigger iterate (undone by `newton_v` unless
                                // the attempt ends as a non-root). Its load can be repeated:
                                // `g13n_pre` ran before it (S1, whose load 2 comes earlier, is
                                // a transient lever)
                                debug_assert_eq!(pre_k, k, "G13n: no saved load inputs");
                                e.g13n_save();
                                *hold = Some(Box::new(G13nHold {
                                    k,
                                    run,
                                    s_at,
                                    g7,
                                    waived,
                                    cyc: cyc.clone(),
                                    stats: stats.clone(),
                                    inexact: false,
                                }));
                            }
                            n_hold += 1;
                            continue;
                        }
                        // still converged and not superlinear at the cap: accepted (an exact
                        // double root converges linearly; undone to the trigger iterate)
                        stats.guards.g13n_capped += 1;
                    } else if g13n && n_hold > 0 && converged && !creep {
                        stats.guards.g13n_root += 1;
                    }
                }
                if converged && !creep && creep_on {
                    g13_linear(e, stats, cyc, run, s_at);
                }
                if converged && !creep && cyc.g9 == 1 {
                    // G9: converged with held groups; release them and verify with one more
                    // iteration in which every group is evaluated at this iterate
                    e.g9_release();
                    cyc.g9 = 2;
                    continue;
                }
                if converged && !creep {
                    if g7 {
                        stats.guards.g7 += 1;
                    }
                    if waived {
                        stats.guards.g7_waived += 1;
                    }
                    if cyc.g9 == 2 {
                        stats.guards.g9_consistent += 1;
                    }
                    if unmet {
                        stats.guards.fn_unmet += 1;
                        if stats.guards.fn_unmet_first.is_none() {
                            let name = fn_inst
                                .and_then(|i| e.plan().circuit.instances.get(i as usize))
                                .map_or_else(String::new, |i| i.name.to_string());
                            stats.guards.fn_unmet_first = Some((sc.t, name));
                        }
                    } else {
                        cyc.fn_fails = 0;
                    }
                    return Ok(k);
                }
                if cyc.g9 == 2 {
                    // the released groups do not agree with the held branches: the attempt
                    // fails (the step is reduced: event location by bisection)
                    stats.guards.g9_inconsistent += 1;
                    return Err(NFail::Limit);
                }
                if ncut {
                    let bits = e.decisions();
                    let flip = bits != &cyc.ncut_prev[..];
                    let back = flip && bits == &cyc.ncut_prev2[..];
                    cyc.ncut_p2 = if back { cyc.ncut_p2 + 1 } else { 0 };
                    cyc.ncut_prev2.copy_from_slice(&cyc.ncut_prev);
                    cyc.ncut_prev.copy_from_slice(bits);
                    cyc.ncut_hist = (cyc.ncut_hist << 1) | flip as u8;
                    let kmin = if nb & 16 != 0 {
                        NCUT_MIN_ITER_HI
                    } else {
                        NCUT_MIN_ITER
                    };
                    if mode == Init::Float
                        && cyc.g9 == 0
                        && k >= kmin
                        && cyc.ncut_hist.count_ones() >= NCUT_FLIPS
                        && (nb & 4 == 0 || cyc.ncut_p2 >= NCUT_P2)
                    {
                        cyc.ncut_pt = stats.points;
                        cyc.ncut_fired = true;
                        stats.guards.ncut += 1;
                        return Err(NFail::Limit);
                    }
                }
                if itl_on && mode == Init::Float && cyc.g9 == 0 && k >= cyc.itl {
                    // fs_itl: past the soft limit only a contracting attempt continues (step
                    // ratio down by ITL_CONTRACT over W consecutive FLOAT iterations)
                    let contracting = itl_w > 0 && nt > itl_w && {
                        let w = ITL_W_MAX + 1;
                        let now = s_ring[(k % w) as usize];
                        let then = s_ring[((k - itl_w) % w) as usize];
                        now <= ITL_CONTRACT * then
                    };
                    if !contracting {
                        cyc.itl_fired = true;
                        stats.guards.itl_cuts += 1;
                        fn_ended(cyc, fstall);
                        return Err(NFail::Limit);
                    }
                }
                // `.options fs_ldak=1` (default off, not a spec): the S1 test after
                // every iteration k (no limiting in load k), as LTspice's stop rule (output x_k
                // without a verifying solve); a failed test's load is iteration k+1's load
                let ldak = k >= 2 && e.plan().opts.ldak && mode == Init::Float && cyc.g9 == 0;
                if (k == 1 || ldak) && lv.lda && !cyc.lda_off && noncon == 0 {
                    // S1: iteration-1 acceptance at x1: the consistency rules of the groups
                    // that do not check inside the load, then the load at x1 (iteration 2's
                    // load) with the in-load residual checks
                    let ic2 = IterCx {
                        step: sc,
                        mode: Mode {
                            phase,
                            init: Init::Float,
                        },
                        iter: k + 1,
                        lin_check: true,
                    };
                    match e.consistency(&ic2) {
                        None => cyc.lda_off = true,
                        Some(ok) => {
                            stats.iter1_tests += (k == 1) as u64;
                            stats.iterations += 1;
                            match e.load(&ic2) {
                                Err(o) => return Err(load_fail(o, stats)),
                                Ok((n2, c2, l2)) => {
                                    let pass = ok && n2 == 0 && c2 == 0 && l2 == 0;
                                    if tr {
                                        let x = e.x().to_vec();
                                        if let Some(it) = e.ndiag().and_then(|d| d.it.as_mut()) {
                                            it.s1_load(k + 1, ok, n2, c2, l2);
                                            if pass {
                                                it.converged(&x);
                                            }
                                        }
                                    }
                                    if pass {
                                        cyc.at_x = true;
                                        cyc.fn_fails = 0;
                                        stats.iter1_passes += (k == 1) as u64;
                                        return Ok(k);
                                    }
                                    stats.consistency_failures += (k == 1) as u64;
                                    pre = Some((n2, c2));
                                }
                            }
                        }
                    }
                }
                if mode == Init::Float {
                    ipass = false;
                }
                if cyc.on {
                    // G9: a Newton 2-cycle at the step floor whose decision bits
                    // flip holds the groups of the flipping decisions (once per attempt)
                    let bits = e.decisions();
                    let mut any = false;
                    for ((f, &b), &p) in cyc.flip.iter_mut().zip(bits).zip(&cyc.dec_prev) {
                        *f = b != p;
                        any |= *f;
                    }
                    let cycle = k >= fs_spec::guards::G9_MIN_ITER && two_cycle(e, cyc);
                    cyc.dec_prev.copy_from_slice(bits);
                    if cycle {
                        cyc.found = true;
                        if any && cyc.g9 == 0 && !cyc.g9_off && phase == Phase::Tran {
                            if !g9_budget_ok(stats) {
                                stats.guards.g9_saturated += 1;
                            } else if e.g9_hold(&cyc.flip) > 0 {
                                cyc.g9 = 1;
                                stats.guards.g9_holds += 1;
                            }
                        }
                    }
                }
                if kfire
                    && pre.is_none()
                    && hold.is_none()
                    && n_hold == 0
                    && cyc.g9 == 0
                    && ksearch < fs_spec::guards::G22_MAX_SEARCHES
                    && !cyc.g22_spent
                {
                    // G22: a Newton whose decision bits alternate between two
                    // patterns jumps over the interior of a kink (a steep clamp: the band
                    // between its flat sides). Bisect the segment between the two load points
                    // until a load shows a third pattern on the flipping bits and continue
                    // from there; else continue from x_k. The bit history restarts either way.
                    ksearch += 1;
                    kn = 0;
                    stats.guards.kink_searches += 1;
                    if kink_search(e, &ic, cyc, stats)? {
                        stats.guards.kink_found += 1;
                        cyc.kmiss = 0;
                    } else {
                        // no-progress bound: G22 off for the rest of the run after
                        // `kmiss_max` searches in a row without a find
                        cyc.kmiss += 1;
                        let g = &mut stats.guards;
                        g.kink_miss_max = g.kink_miss_max.max(u64::from(cyc.kmiss));
                        if cyc.kmiss >= cyc.kmiss_max {
                            cyc.g22_spent = true;
                            g.kink_off += 1;
                            g.kink_off_at = g.kink_searches;
                        }
                    }
                }
                match mode {
                    Init::Jct => {
                        mode = Init::Fix;
                        reorder = true;
                    }
                    Init::Fix => {
                        if noncon == 0 {
                            mode = Init::Float;
                        }
                        ipass = two_pass;
                    }
                    Init::Tran | Init::Pred => mode = Init::Float,
                    Init::Float => {}
                }
            }
        }
    }
}

/// last resort in a transient: iterations in a row whose
/// node test held while only function tests failed that make an ended attempt a function stall
/// (a source that jumps between two values within the node tolerance alternates every
/// iteration; a converging one needs one or two), and the function stalls in a row (each one
/// cuts the step) after which the next such run is accepted with a WARNING.
const FN_RUN: u32 = 4;
const FN_FAILS: u32 = 2;

/// An attempt ended at an iteration limit with `fstall` iterations in a row held back by
/// function tests alone.
fn fn_ended(cyc: &mut Cycle, fstall: u32) {
    cyc.fn_stall = fstall >= FN_RUN;
    cyc.fn_fails = if cyc.fn_stall { cyc.fn_fails + 1 } else { 0 };
}

/// Trace code of an iteration mode (FLOAT 0, PRED 1, TRAN 2, FIX 4, JCT 5; 3 = S1 load).
fn mode_code(m: Init) -> u8 {
    match m {
        Init::Float => 0,
        Init::Pred => 1,
        Init::Tran => 2,
        Init::Fix => 4,
        Init::Jct => 5,
    }
}

/// A failed load (anything but `Ok`): the Newton failure it means.
/// G22 search: bisects between `cyc.kp` (bits `cyc.kb1`) and `cyc.kq` (bits
/// `cyc.kb2`) with probe loads at the midpoint, classified on the bits where the two patterns
/// differ, at most `G22_MAX_LOADS` loads. `true`: a probe showed a third pattern and x is left
/// at that probe point (the next iteration loads there); `false`: x is restored to the
/// iterate it had on entry. The engine's load state is that of the last probe either way.
fn kink_search<E: Engine>(
    e: &mut E,
    ic: &IterCx,
    cyc: &mut Cycle,
    stats: &mut RunStats,
) -> Result<bool, NFail> {
    cyc.ks.resize(cyc.kx.len(), 0.0);
    cyc.ks.copy_from_slice(e.x());
    for _ in 0..fs_spec::guards::G22_MAX_LOADS {
        let (p, q) = (&cyc.kp, &cyc.kq);
        e.set_x_with(&mut |x: &mut [f64]| {
            for ((v, &a), &b) in x.iter_mut().zip(p).zip(q) {
                *v = 0.5 * (a + b);
            }
        });
        stats.guards.kink_loads += 1;
        if let Err(o) = e.load(ic) {
            return Err(load_fail(o, stats));
        }
        let bits = e.decisions();
        let (mut is_a, mut is_b) = (true, true);
        for ((&d, &a), &b) in bits.iter().zip(&cyc.kb1).zip(&cyc.kb2) {
            if a != b {
                is_a &= d == a;
                is_b &= d == b;
            }
        }
        if is_a {
            cyc.kp.copy_from_slice(e.x());
        } else if is_b {
            cyc.kq.copy_from_slice(e.x());
        } else {
            return Ok(true);
        }
    }
    e.set_x(&cyc.ks);
    Ok(false)
}

fn load_fail(o: IterOut, stats: &mut RunStats) -> NFail {
    match o {
        IterOut::Eval(i) => {
            stats.guards.g1 += 1;
            NFail::Eval(i)
        }
        IterOut::NonFinite => {
            stats.guards.g1 += 1;
            NFail::NonFinite
        }
        IterOut::Unwritten(i) => NFail::Unwritten(i),
        IterOut::Mismatch => NFail::Mismatch,
        IterOut::Singular(u) => NFail::Singular(u),
        IterOut::TooLarge(sz) => NFail::TooLarge(sz),
        _ => NFail::Singular(0),
    }
}

#[cfg(test)]
mod tests {
    use super::g13n_trigger;

    /// The jump floor `max(abstol, G13N_RFLOOR)`: n498's first trigger (k = 4, step ratio
    /// 1.36e-3, residual ratio 0.100, R_k-1 = 3.35e-12, the thinnest margin) fires; the same
    /// iteration with R_k-1 = 5e-13 does not, also not with a deck abstol far below the floor.
    #[test]
    fn g13n_jump_floor() {
        let (ratio, rratio) = (1.359e-3, 0.1001);
        let at = |r_prev: f64, abstol: f64| {
            g13n_trigger(4, ratio, rratio, r_prev * rratio, abstol, false)
        };
        assert_eq!(at(3.35e-12, 1e-12), (false, true));
        assert_eq!(at(5e-13, 1e-12), (false, false));
        assert_eq!(at(5e-13, 1e-18), (false, false));
        assert_eq!(at(3.35e-12, 1e-11), (false, false));
        // k < 3 and a superlinear residual never trigger
        assert_eq!(
            g13n_trigger(2, ratio, rratio, 3.35e-13, 1e-12, false),
            (false, false)
        );
        assert_eq!(
            g13n_trigger(4, ratio, 5e-3, 1.7e-14, 1e-12, false),
            (false, false)
        );
        // creep (n520 k = 11), not at a NoJacob unknown
        assert_eq!(
            g13n_trigger(11, 0.5446, 0.2607, 2.818e-13, 1e-12, false),
            (true, false)
        );
        assert_eq!(
            g13n_trigger(11, 0.5446, 0.2607, 2.818e-13, 1e-12, true),
            (false, false)
        );
    }
}

//! `Sim`: one job's mutable state and the run entry points.

use std::fmt;
use std::sync::Arc;

use fs_dev::api::{Init, Phase, StepCx};
use fs_ir::Method;
use fs_ir::output::RowSink;

use crate::check::{DiffReport, Lockstep};
use crate::engine::{Engine, Rt};
use crate::jit::{JitCtl, LuJitReport, LuTier};
use crate::newton::Cycle;
use crate::op::op_checked;
use crate::plan::Plan;
use crate::spot::SpotSink;
use crate::t0::T0;
use crate::t1::T1;
use crate::tran;

/// Execution tier: `T0` = `ref` mode, `T1` = `run` mode (the fast engine: T1,
/// with T2 LU kernels per [`Sim::set_lu_tier`]), `Check` = T0 and the fast engine in lockstep
/// with per-iteration hash comparison.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExecTier {
    T0,
    T1,
    Check,
}

/// How the operating point was found.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OpPath {
    #[default]
    None,
    Direct,
    Gmin,
    Source,
    /// `.tran ... uic`: no OP.
    Uic,
    /// LTspice's "OP point found by inspection": the zero vector, no Newton (inspect.rs).
    Inspection,
    /// Pseudo-transient OP (op.rs, 6.): a Newton from the settled end point of backward-Euler
    /// pseudo-time steps (`RunStats::ptran_time`).
    PseudoTran,
    /// Every OP method failed in a `.tran` (LTspice's "Trouble finding operating
    /// point....skipping operating point for Transient analysis."): the transient starts as
    /// under `uic` but without the `.ic` node values (`RunStats::op_skipped`, tran.rs).
    Skipped,
}

/// Guard counters. Every firing and every bound hit is counted.
#[derive(Clone, Debug, Default, PartialEq)]
// cache-line (64 B) alignment; recovers an M4 wall-time loss from layout shifts (bit-identical).
#[repr(align(64))]
pub struct GuardStats {
    /// Iterations or attempts failed for a non-finite value or an evaluation error.
    pub g1: u64,
    /// G2 firings (rejections), confirmations on the retry, saturated (log-only) hits.
    pub g2_fired: u64,
    pub g2_confirmed: u64,
    pub g2_saturated: u64,
    /// G2 firings (normal path) whose retry would repeat the fired attempt (order 1 at a step at
    /// or below the retry floor: same step, same order), handled by the floor rule or not.
    pub g2_floor: u64,
    /// Of these, the firings at a step that Newton failures cut down since the last accepted
    /// point (the G2 floor rule's case, handled as a Newton failure).
    pub g2_floor_nf: u64,
    /// The same on a G6 Def Con point (its G2 check, 4.9).
    pub g2_floor_dc: u64,
    /// G2 exhaustion notice (warn only): accepted points that carry a jump G2 would
    /// have rejected on a node whose `G2_MAX_FIRE` firings are spent, and the first such point
    /// (`limit` = the node's G2 envelope then).
    pub g2_unguarded: u64,
    pub g2_unguarded_first: Option<G12Hit>,
    /// Voltage alternation counters (stats only, no WARNING): accepted points with a
    /// voltage unknown in a sustained alternation run, runs that reached `VALT_RUN`, the longest
    /// run.
    pub valt_points: u64,
    pub valt_sustained: u64,
    pub valt_run_max: u64,
    /// G3 firings (accepted points with at least one ringing state) and saturated hits.
    pub g3_fired: u64,
    pub g3_saturated: u64,
    /// G3 band vetoes: band candidates rejected for a G3 hit (bounded, see
    /// `Guards::veto_g3`).
    pub g3_vetoed: u64,
    /// G3 hits of the charge-unit threshold that holds (per candidate and state): on a
    /// linear-inductor flux (legacy threshold there) and below the `chgtol` floor.
    pub g3_flux_held: u64,
    pub g3_floor_held: u64,
    /// G18 trap ghost current: firings (rejected candidates retried at order 1) and saturated
    /// hits (a state at its firing bound).
    pub g18_fired: u64,
    pub g18_saturated: u64,
    /// G18 firings that only the lock-step link caused (no device-linked knee crossing)
    /// included in `g18_fired`.
    pub g18_sync: u64,
    /// G18 firings on a self-linked BJT junction charge state (`.options fs_ghostj=1`)
    /// included in `g18_fired`.
    pub g18_junction: u64,
    /// G18 junction link (`fs_ghostj`): complementary BJT latch pairs
    /// found at setup (their junction charge states are self-linked); 0 with `fs_ghostj=0`.
    pub g18_jpairs: u64,
    /// G20 LTE roundoff floor: LTE tests in which at least one charge state's divided
    /// difference was below its roundoff floor and taken as zero. Bound: one per LTE test.
    pub lte_unresolved: u64,
    /// G21 frozen trapezoidal history: order-2 LTE rejections retried at order 1 with
    /// the same step because the limiting charge state's history was frozen (`q1 == q2`
    /// bitwise). Bound: at most one per accepted point (the retry runs at order 1, and the
    /// order returns to 2 only at an accepted point).
    pub g21: u64,
    /// G4 decision flips at accepted points, order-1 restarts caused, suspensions.
    pub g4_flips: u64,
    pub g4_restarts: u64,
    pub g4_suspensions: u64,
    /// G4 flips the rate rule held (`.options fs_g4rate`; no restart, no G5 event).
    pub g4_rate_held: u64,
    /// Decisions the probation released from the rate rule (`.options fs_g4probe`, default
    /// on). Bound: at most the number of decisions.
    pub g4_rate_physical: u64,
    /// Of `g4_rate_held`: flips of ideal-diode sharp knees (held without probation
    /// `.options fs_g4probek=1` restores probation). Bound: only above `K`/64 flips
    /// per point per knee.
    pub g4_knee_held: u64,
    /// Newton attempts ended by the decision-flip cut (`.options fs_ncut=1`).
    pub ncut: u64,
    /// Newton attempts ended by the transient soft iteration limit (`.options fs_itl`).
    pub itl_cuts: u64,
    /// Attempts run with the full limit by the soft limit's backstop (`.options fs_itl`).
    pub itl_backstop: u64,
    /// Full-limit probe attempts while the storm detector is armed (`.options fs_itl=1`).
    pub itl_probes: u64,
    /// Accepted points whose next step the Newton-fail ceiling lowered (`.options fs_nfcap`).
    pub nfcap_points: u64,
    /// G5: points with `0.5 < newh/h <= 0.9` rejected because of a G2/G3/G4 event.
    pub g5_blocked: u64,
    /// G5 Newton-loads events (`.options fs_g5itl`): band candidates (`0.5 < newh/h <= 0.9`)
    /// rejected because their Newton took more than `itl4` loads (counted where they decide).
    pub g5_itl: u64,
    /// Band-acceptance voltage guard (`Opts::band_vtol`): points with
    /// `0.5 < newh/h <= 0.9` and no event rejected because the node-voltage LTE estimate was
    /// at or below `0.5 h`.
    pub band_vrej: u64,
    /// Limiting cuts (`.options fs_limcut`): LTE/G5 rejections retried at
    /// `h/8`, order 1, because the attempt's Newton limited devices in >= `LIMCUT_ITERS`
    /// iterations. Bound: <= `rejected_lte`.
    pub limcuts: u64,
    /// Crossing cuts (`.options fs_xcut`): converged
    /// candidates retried at `h/8` because an implicit A-device switched across a step longer
    /// than its crossing bracket.
    pub xcuts: u64,
    /// Driven-switch cuts (`.options fs_xdrv`):
    /// trapezoidal candidates retried at `h/8`, order 1, because an A-device output and a hard
    /// switch it controls both switched (included in `xcuts`).
    pub xdcuts: u64,
    /// B-source trip cuts (`.options fs_btrip`): converged
    /// candidates retried at `h/8`, order 1, because a B `V=`/`I=` or E/G `VALUE=` source moved
    /// by more than its `tripdv` in a step longer than its `tripdt`. Bound: per accepted point at
    /// most `ceil(log8(h / tripdt))` (a step <= `tripdt` never cuts).
    pub btrips: u64,
    /// Free hard-switch cuts (`.options fs_xhard`): trapezoidal
    /// candidates retried at `h/8`, order 1, because a hard switch no A-device output controls
    /// changed state (included in `xcuts`).
    pub xhcuts: u64,
    /// Free hard-switch flips of a rejected attempt not carried into the retry (`.options
    /// fs_xhard=2`).
    pub xhunlatch: u64,
    /// Free hard-switch flips the step-13 latch carried out of a rejected attempt (diagnostic
    /// count; `fs_xhard=1` only).
    pub xhlatched: u64,
    /// Large-step node-voltage cuts (`.options fs_vgrow`): candidates
    /// of h >= 0.5 maxstep retried at h/2 because the node-voltage LTE asked for a step below h.
    /// Bound: two per accepted point.
    pub vgrows: u64,
    /// Voltage unknowns `fs_vgrow` does not check only because a behavioural source whose
    /// expression holds a `delay()` drives them, summed over transient runs.
    pub vgrow_dlnodes: u64,
    /// G6 Def Con intervals entered, Def Con points (accepted without the LTE test) and raises
    /// (LTspice's '+': the first raise of an interval and every further one).
    pub g6_entries: u64,
    pub g6_points: u64,
    pub g6_raises: u64,
    /// G6 breakpoint sliver: breakpoints a raise found closer than `G6_BK_SLIVER_REL`
    /// times its step, counted as reached at `t` instead of clamping the raise (bound: <=
    /// breakpoints of the analysis), and the `t` of the first.
    pub g6_bk_cross: u64,
    pub g6_bk_cross_first: Option<f64>,
    /// G6 noise crawl: most slow windows in a row seen (the bound is `G6_NOISE_WINDOWS`).
    pub g6_slow_windows: u64,
    /// statistics only (no effect on the run): most windows in a row that are slow by the
    /// *median* rule, i.e. at least half of the window's points have a step below
    /// `G6_NOISE_MEAN_REL * maxstep` and LTE rejections were frequent (the mean rule misses a
    /// stationary fine-step ring whose few larger steps lift the mean).
    pub g6_slow_windows_med: u64,
    /// statistics only: the largest projected number of further points `(tstop - t) / mean
    /// step` over the windows that are slow by the median rule (0 when none is).
    pub g6_med_proj_points: u64,
    /// The start time of the first run of `G6_NOISE_WINDOWS` median-rule slow windows in
    /// a row (the log NOTICE of a persistent LTE-limited fine-step ring; no effect on the run).
    pub g6_med_t: Option<f64>,
    /// G6 Newton-limited crawls rescued by a Def Con raise (`G6_CRAWL_NEWTON_FAILS` Newton
    /// failures below the floor within one crawl).
    pub g6_ncrawl_raises: u64,
    /// G6 Def Con crawl: the largest count of normally accepted points below the crawl
    /// floor not reset by the first normal point after a Def Con point, how many such points
    /// carried a count > 0 across a raise, and the time the count first reached
    /// `G6_DC_CRAWL_POINTS` (the crawl WARNING, once per run, [`Sim::set_notice`]; warn only:
    /// the run goes on unchanged).
    pub g6_crawl_dc_max: u64,
    pub g6_crawl_dc_bridged: u64,
    pub g6_crawl_dc_t: Option<f64>,
    /// The crawl WARNING was given (`g6_crawl_dc_t` set and `fs_dccrawl` on).
    pub g6_crawl_dc_warned: bool,
    /// Def Con points (accepted without error control) and the sum of their steps (simulated
    /// time without error control).
    pub g6_uncontrolled: u64,
    pub g6_uncontrolled_time: f64,
    /// G6 detector (diagnostics only): Def Con points whose LTE estimate the normal rule would
    /// have rejected (`est <= 0.9 h`: the unchecked step may have damped resolved dynamics), and
    /// the largest `h / est` among them (0 when none).
    pub g6_lte_fail: u64,
    pub g6_lte_worst: f64,
    /// Highest Def Con level (raises in one interval) whose heightened gmin `gmin*2^(level+1)`
    /// was applied (0 = never).
    pub g6_gmin_level: u32,
    /// Def Con raises whose gmin level was capped at `fs_g6gminlevel` because some group has no
    /// shunt estimate.
    pub g6_gmin_capped: u64,
    /// Def Con points solved above `fs_g6gminlevel` that the G6 law check rejected.
    pub g6_law_rejects: u64,
    /// G23: round-off-scale-step points checked / rejected (each reject = a G24 floor retry, or a Def Con raise when G24 is off or used up).
    pub g23_checks: u64,
    pub g23_rejects: u64,
    /// G24: converged floor-step attempts accepted although a step-error test rejected
    /// them (LTE-exempt points), their summed step, and steps raised to the floor (retries and
    /// next steps the step-error estimates asked below it).
    pub g24_accepts: u64,
    pub g24_time: f64,
    pub g24_floors: u64,
    /// G23 rejects retried at the G24 floor step instead of a Def Con raise (the arming events).
    pub g24_retries: u64,
    /// G24 crawl bound: the largest G6 crawl count (normal points in a row below the
    /// crawl floor) at a G24 retry, and the G23 rejects at a count of `G24_CRAWL_POINTS` or more
    /// that went to the Def Con raise instead.
    pub g24_crawl_max: u64,
    pub g24_crawl_stops: u64,
    /// The time of the G24 retry from which on G24 was off in the replay of this run (the
    /// first run stopped within one `maxstep` after it); the counters are the replay's.
    pub g24_replay: Option<f64>,
    /// Accepted points solved with a heightened gmin boost above `G6_GMIN_HI_BOOST`
    /// (stats only).
    pub g6_gmin_hi_points: u64,
    /// The heightened gmin boost (S, above the run's gmin) of the current attempt; 0 outside
    /// Def Con (stats only).
    pub g6_gmin_boost: f64,
    /// G6 law notice (stats only): accepted points whose shunt current estimate
    /// `g6_gmin_boost * Group::defcon_gmin_vmax` exceeded `G6_GMIN_LAW_I`, the first such `t`
    /// and the largest estimate (A).
    pub g6_law_points: u64,
    pub g6_law_first_t: f64,
    pub g6_law_worst: f64,
    /// Every Def Con interval `(from, to)`, up to `G6_NOTICE_KEEP` (`g6_entries` counts all): the
    /// log's `Heightened Def Con` lines and the Def Con notice (G6; output only, never
    /// read by the step control).
    pub defcon_all: Vec<(f64, f64)>,
    /// (output only, never read by the step control): the accepted times at which a
    /// switch that closes into a capacitance-free node group changed state (up to
    /// `SW_JUMP_KEEP`; `sw_jump_count` counts all), and the nodes of those groups (name, anchor
    /// component; [`crate::swpeak`]).
    pub sw_jumps: Vec<f64>,
    pub sw_jump_count: u64,
    pub sw_free: Vec<(String, u32)>,
    /// switch-spike notice (output only, never read by the step control): per accepted
    /// point at which a hard S/W switch changed state, `[t_p, t_f, h_ref]`: the start and end
    /// of the step that crossed the flip and the resolution around it
    /// ([`crate::guards::Guards::swh_flipped`]); up to `SW_JUMP_KEEP` (`sw_flip_count` counts
    /// all).
    pub sw_flips: Vec<[f64; 3]>,
    pub sw_flip_count: u64,
    /// (output only): with the switch-crossing location off (`fs_swloc=0`), the flips
    /// of hard switches whose closure is a capacitive spike
    /// ([`crate::swpeak::switch_cap_loops`]; the run-level notice), 0 otherwise.
    pub sw_capflip_count: u64,
    /// The jump step of the switch-crossing location (`.options fs_swloc`; 0 when it is not in
    /// force): the switch-spike window of a located flip, and the notice names the mode.
    pub sw_hj: f64,
    /// G7: Newton iterations whose convergence was granted by attainable precision.
    pub g7: u64,
    /// G7 grants that also waived failing device convergence tests (every phase; every
    /// failing device's inputs moved within their attainable precision). Included in `g7`.
    pub g7_waived: u64,
    /// Waivers refused because the per-analysis waiver budget was spent (log only).
    pub g7_waive_saturated: u64,
    /// Iterations where G7 was evaluated but its estimate had no significant digits (largest
    /// `e` of a kind above `G7_E_REL` times the largest unknown of that kind): nothing granted.
    pub g7_void: u64,
    /// G8: linear capacitors excluded from LTE.
    pub g8_excluded: u64,
    /// G9 branch holds (attempts at the step floor whose Newton 2-cycle flipped decisions),
    /// holds whose verification iteration converged / did not (the attempt failed), and
    /// holds refused because the per-analysis budget was spent.
    pub g9_holds: u64,
    pub g9_consistent: u64,
    pub g9_inconsistent: u64,
    pub g9_saturated: u64,
    /// G22 kink bracketing: searches (transient Newton bit 2-cycles), searches
    /// that found a load point inside the kink, and their probe loads.
    pub kink_searches: u64,
    pub kink_found: u64,
    pub kink_loads: u64,
    /// G22 no-progress bound: the longest run of searches in a row without a find,
    /// the runs in which the bound switched G22 off, and `kink_searches` at the last switch-off.
    pub kink_miss_max: u64,
    pub kink_off: u64,
    pub kink_off_at: u64,
    /// G13: OP/DC convergences accepted at a singular limit (linear convergence), attempts
    /// after one that had to iterate on to a superlinear convergence (holds), and holds
    /// refused because the per-analysis budget was spent.
    pub g13_singular: u64,
    pub g13_holds: u64,
    pub g13_saturated: u64,
    /// G13: linear convergences not taken as a singular limit because the iteration's largest
    /// step is at a `NoJacob` B source's unknown (its fixed point converges linearly by design).
    pub g13_nojacob: u64,
    /// G13 non-root verification: OP/DC convergences that were not
    /// superlinear (last step ratio at least `G13_RATIO_LO`: `g13n_creep`) or whose residual
    /// shrank far less than the step (`G13N_JUMP`: `g13n_jump`); of the verified ones (with
    /// `fs_g13n`), those confirmed as a root, those that left the tolerance (a non-root: the
    /// attempt fails), and those accepted at the hold cap.
    pub g13n_creep: u64,
    pub g13n_jump: u64,
    pub g13n_root: u64,
    pub g13n_nonroot: u64,
    pub g13n_capped: u64,
    /// G13n save-and-undo (C2): holds whose attempt ended other than as a non-root
    /// (root, cap, any other end), undone to the trigger iterate (accepted as without the
    /// guard), and of those the ones whose LU order changed during the hold (a pivot failure
    /// or reorder; not restorable, so later solves may differ from the unguarded run in bits).
    pub g13n_undone: u64,
    pub g13n_inexact: u64,
    /// G15: OP/DC Newton iterates accepted at a device-test stall (the node test held with
    /// steps at roundoff level for `G15_RUN` iterations in a row while device convergence
    /// tests kept failing), and stalls not accepted because the per-analysis budget was spent.
    pub g15: u64,
    /// Points accepted as the last resort although a
    /// nonlinear source disagrees with its own function there, and the first one (time,
    /// instance name). Always reported by a WARNING.
    pub fn_unmet: u64,
    pub fn_unmet_first: Option<(f64, String)>,
    /// (op.rs `op_loose`): operating points accepted with a node voltage known only to its
    /// attainable precision, and the largest one with its node. Always reported by a WARNING.
    pub op_loose: u64,
    pub op_loose_worst: Option<(f64, String)>,
    /// (op.rs `beyond`): the largest node voltage of an operating point beyond
    /// `OP_BEYOND_V`, with its node. Reported by a WARNING.
    pub op_beyond: Option<(f64, String)>,
    pub g15_saturated: u64,
    /// OP envelope check (op.rs `op_checked`): direct Newton OPs beyond the envelope
    /// that got gmin stepping as a second opinion (declined or kept).
    pub op_env: u64,
    /// OP last resort (op.rs `last_resort`): rounds used by the OPs it
    /// accepted, the A-device output decisions those OPs hold, and fallbacks after which the
    /// device diagnostics differed from before the last resort (internal check, 0 expected).
    pub op_freeze_rounds: u64,
    pub op_freeze_held: u64,
    pub op_freeze_drift: u64,
    /// G12 (warn + flag): accepted points with a node voltage beyond `G12_FACTOR` times the
    /// node's initial G2 envelope, and the first such point.
    pub g12_points: u64,
    pub g12_first: Option<G12Hit>,
    /// Round-off jump notice (G12; warn only): accepted points at a
    /// round-off-scale step on which a node moved by more than `G12_JUMP_FACTOR` times its
    /// initial G2 envelope, and the first such point (`value` = the node's accepted voltage).
    pub g12_jump: u64,
    pub g12_jump_first: Option<G12Hit>,
    /// G12 stop: the hit that ended the run (`SimError::Diverged`).
    pub g12_stop: Option<G12Hit>,
    /// G16 (warn only): accepted transient points with a long Newton path across a change of
    /// a discrete-state decision, and the first `G16_NOTICE_MAX` of them.
    pub g16_points: u64,
    /// G16 step cut (`.options fs_g16cut`): steps cut, and steps accepted although they
    /// fired because the cut had reached its bound.
    pub g16_cuts: u64,
    pub g16_cut_bound: u64,
    /// Time of the first of these accepted steps.
    pub g16_cut_bound_t: Option<f64>,
    /// (statistics only): accepted transient points across which a MOSFET decision
    /// (region select) changed, and of these the ones the LTE test accepted with an estimate
    /// of at least twice the step (LTE-blind; `Guards::mos_region`).
    pub mos_region_points: u64,
    pub mos_region_lte_blind: u64,
    pub g16_hits: Vec<G16Hit>,
    /// G17: acceptable Newton iterates whose solve had a backward error above `G17_OMEGA`;
    /// of these, the ones replaced by their refined iterate (`g17_kept`) and the ones kept
    /// unchanged because refinement did not converge or its iterate failed the node test
    /// (`g17_unresolved`: warned about); refinement solves; the first unresolved firing.
    /// `g17` and `g17_refines` also count the firings that end in a G17 reorder or re-pivot
    /// (`g17_reorders`, `g17_repivots`; before s3adevA12, those went uncounted), so
    /// `g17 = g17_kept + g17_continued + g17_unresolved + g17_reorders` plus the re-pivots of
    /// candidates (a re-pivot of an exact-Newton solve that is no candidate is not a firing).
    pub g17: u64,
    pub g17_kept: u64,
    /// G17: converged iterates whose refined iterate was farther than the node tolerance:
    /// Newton continued from it (budget `max(G17_CONT_MIN, G17_CONT_FRACTION * (points +
    /// rows))` per analysis; refusals counted in `g17_saturated`, then unresolved).
    pub g17_continued: u64,
    pub g17_saturated: u64,
    pub g17_unresolved: u64,
    /// G17 at accepted transient points (stats only): points whose accepted iterate (the
    /// final iterate of the converged Newton attempt) was an unresolved firing, and the worst
    /// backward error among them. `g17_unresolved` also counts iterates of attempts that were
    /// rejected later (Newton or LTE), so it does not say whether a result point carries one.
    pub g17_acc_points: u64,
    pub g17_acc_worst: f64,
    /// The backward error of the current attempt's latest iterate if that iterate was an
    /// unresolved G17 firing (`None` otherwise); read and cleared when a point is accepted.
    pub g17_last: Option<f64>,
    pub g17_refines: u64,
    /// G17 schedule: candidates seen, backward errors computed, and computed ones above
    /// `G17_WATCH` (the first one switches the analysis to checking every candidate).
    pub g17_cands: u64,
    pub g17_checks: u64,
    pub g17_watch: u64,
    /// G17 pivot-move indicator: candidates off the schedule checked because a pivot moved by
    /// more than `G17_PIVMOVE` since the last passing check of the order.
    pub g17_grown: u64,
    /// G17 componentwise-only failures whose probe was skipped: the factors used a fresh order
    /// or no reorder was allowed, so a firing could not have been a stale pivot order
    pub g17_cw_skipped: u64,
    /// G17 stall rule: candidates that were node-test-failed iterations
    /// from `G17_STALL_ITER` on (each one checked; fired/kept counted in `g17`/`g17_kept`).
    pub g17_stall: u64,
    /// (counts only): residual row passes over the matrix made for G19 trials, G17 checks
    /// and G7 estimates (not counting refinement loops), and the passes the fused pass
    /// (`residual_fused`: one pass for the measures of one iterate) saved.
    pub res_passes: u64,
    pub res_saved: u64,
    /// incidence (report-only; `Sim::set_g17_cw_stats`, else 0): checked G17 candidates
    /// whose normwise backward error passed `G17_OMEGA` and whose componentwise one (the probe's
    /// measure, `engine::g17_residual`) did not, whether the probe ran or was skipped.
    pub g17_cw_hidden: u64,
    /// (report-only; as `g17_cw_hidden`): hidden candidates whose componentwise
    /// refinement (the probe's loop; for a skipped probe on a copy) gives a finite iterate
    /// outside the Newton node-test tolerance of the unrefined one. Not a significance measure:
    /// at tight tolerances it counts roundoff of near-zero unknowns (probes decl4/vd_theta_*: 1e-14 A
    /// branch currents at abstol 1e-18) as well as real solve errors; the error-bound gate
    /// (`g17_cw_prov`) separates the two.
    pub g17_cw_sig: u64,
    /// G17 error-bound gate: forward-error bounds estimated (4 solves each)
    /// for hidden candidates whose componentwise refinement converged and left the node
    /// tolerance.
    pub g17_ferr: u64,
    /// G17 error-bound gate: of those, the refinements that moved some unknown beyond
    /// its node tolerance and beyond `G17_FERR_MARGIN` times the bound (the check failed; also
    /// counted in `g17`).
    pub g17_cw_prov: u64,
    /// G17 error-bound gate: of `g17_cw_prov`, the provable refinements under a pivot
    /// order from an earlier attempt that ended in a G17 reorder (also in `g17_reorders`); the
    /// sticky mode engages only if the repeated iteration under the fresh order fires again.
    pub g17_cw_reord: u64,
    /// G17 sticky error-bound mode:
    /// engagements (a provable refinement while not engaged) and disengagements
    /// (`G17_CW_QUIET` consecutive Newton iterations without one). While engaged every Newton
    /// attempt runs in exact-Newton mode on both measures, and `g17_ferr`/`g17_cw_prov` also
    /// count the bounds and provable refinements of its solves.
    pub g17_cw_engaged: u64,
    pub g17_cw_disengaged: u64,
    /// Sticky error-bound mode state of the analysis: engaged, and the current run of
    /// iterations without a provable refinement.
    pub g17_cw_on: bool,
    pub g17_cw_quiet: u32,
    /// G17 re-pivots (`fs_g17repivot`; at most one per run).
    pub g17_repivots: u64,
    /// G17 reorders: a converged iterate's refinement outside the node tolerance under a pivot
    /// order from an earlier Newton attempt (budget `max(G17_REORDER_MIN, G17_REORDER_FRACTION
    /// * (points + rows))` per analysis; beyond it the continuation rule applies).
    pub g17_reorders: u64,
    pub g17_first: Option<G17Hit>,
    /// G19 sticky refinement: trial refinements (late failing node test,
    /// no device limited, not engaged), engagements (a trial's correction exceeded the node
    /// tolerance), refinement solves while engaged (the engaging trial included), and
    /// disengagements (`G19_QUIET` consecutive corrections within the tolerance).
    pub g19_trials: u64,
    pub g19_engaged: u64,
    pub g19_refines: u64,
    pub g19_disengaged: u64,
    /// G19 state of the analysis: engaged, and the current run of irrelevant corrections.
    pub g19_on: bool,
    pub g19_quiet: u32,
    /// Order-1 steps forced after an inductor-current interruption by a free hard switch
    /// (`.options fs_xhbe`): accepted off-flip points at which a
    /// linear inductor's current changed by more than half.
    /// (Last field: added state stays off the offsets of the hot counters)
    pub xhbe: u64,
    /// Switch-crossing location (`.options fs_swloc`): converged
    /// candidates on which a free hard switch flipped, retried to end before the located
    /// crossing (`swlocs`); steps then planned across it at order 1 (`swloc_jumps`); flips not
    /// located because located flips were dense (`swloc_held`); attempts at the step floor
    /// around a located crossing accepted although a step-error test rejected them
    /// (`swloc_ltex`).
    pub swlocs: u64,
    pub swloc_jumps: u64,
    pub swloc_held: u64,
    pub swloc_ltex: u64,
    /// `fs_swloc`: rejected jump attempts whose crossing was re-pended.
    pub swloc_rejumps: u64,
    /// `fs_swloc`: locations after the first of a flip: a retry still held it, or the jump step
    /// ended before it.
    pub swloc_relocs: u64,
    /// `fs_swloc`: located flips given back to the step that converged across them, after
    /// Newton failed on the short steps.
    pub swloc_yields: u64,
    /// Behavioral jump location (`.options fs_bloc`): candidates
    /// retried to end before a located jump; jumps not located because they were dense or used
    /// up their locations.
    pub blocs: u64,
    pub bloc_held: u64,
    /// Narrow edges of behavioral sources inside accepted steps, per source.
    pub edges: Vec<EdgeHits>,
}

impl GuardStats {
    /// Counts the edge `g` that the accepted step `h` to `t` jumped.
    pub(crate) fn edge(&mut self, g: &fs_dev::api::JumpedEdge, t: f64, h: f64) {
        let width = (g.to - g.from) * h;
        match self.edges.iter_mut().find(|x| x.inst == g.inst) {
            Some(x) => {
                x.count += 1;
                x.width = fs_spec::fmin(x.width, width);
                x.steps += h;
            }
            None => self.edges.push(EdgeHits {
                inst: g.inst,
                count: 1,
                t,
                width,
                steps: h,
            }),
        }
    }
}

/// The jumped edges of one source: how many, the end of the step with the first one, the
/// narrowest (s), and the sum of the steps that jumped (s).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EdgeHits {
    pub inst: fs_ir::InstId,
    pub count: u64,
    pub t: f64,
    pub width: f64,
    pub steps: f64,
}

/// The first unresolved G17 firing of an analysis and the largest backward error of any.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct G17Hit {
    pub t: f64,
    pub omega: f64,
    pub worst: f64,
}

/// The first G12 firing of an analysis: time, step, unknown, value and its limit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct G12Hit {
    pub t: f64,
    pub h: f64,
    pub unknown: u32,
    pub value: f64,
    pub limit: f64,
}

/// A G16 firing: time, step, Newton loads of the accepted attempt, the declaring instance of
/// the first changed discrete decision and the number of changed discrete decisions.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct G16Hit {
    pub t: f64,
    pub h: f64,
    pub loads: u64,
    pub inst: u32,
    pub changed: u32,
}

impl GuardStats {
    pub(crate) fn note_g17(&mut self, t: f64, omega: f64, kept: bool, cont: bool, budget: bool) {
        self.g17 += 1;
        if kept {
            self.g17_kept += 1;
            return;
        }
        if cont {
            self.g17_continued += 1;
            return;
        }
        // budget spent: a continuation may have been refused (log only)
        self.g17_saturated += u64::from(!budget);
        self.g17_unresolved += 1;
        match &mut self.g17_first {
            Some(h) => h.worst = fs_spec::fmax(h.worst, omega),
            None => {
                self.g17_first = Some(G17Hit {
                    t,
                    omega,
                    worst: omega,
                })
            }
        }
    }
    pub(crate) fn log_rescue(&mut self, from: f64, to: f64) {
        if self.defcon_all.len() < fs_spec::guards::G6_NOTICE_KEEP {
            self.defcon_all.push((from, to));
        }
    }
}

/// One accepted point of the step trace (diagnostics only).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct StepRec {
    pub t: f64,
    pub h: f64,
    /// What limited the planned step at the top of the step loop: 0 growth/LTE, 1 maxstep,
    /// 2 device max_step, 3 source rule cap, 4 breakpoint restart, 5 PULSE corner, 6 landing on
    /// a breakpoint, 8 the step across a located behavioral jump (`fs_bloc`); +16 when the step started at a breakpoint, +32 forced order 1 (G3/G4),
    /// +64 Def Con point.
    pub lim: u8,
    pub ord: u8,
    /// Rejections of this point's attempts (Newton, LTE).
    pub rej_newton: u32,
    pub rej_lte: u32,
    /// Newton loads of the accepted attempt (diagnostics).
    pub iters: u32,
    /// LTE step estimate over h of the accepted attempt (`min(est, strict) / h`; NaN for a Def
    /// Con point; diagnostics).
    pub est_ratio: f64,
}

/// LTE/decision trace record (diagnostics only, `Sim::set_lte_trace`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LteRec {
    pub t: f64,
    pub h: f64,
    /// The LTE estimate (kind 0, 1, 3); NaN for kind 2.
    pub est: f64,
    /// 0 LTE rejection, 1 accepted point whose next step the LTE limited (`est < 2h`), 2 G4
    /// decision flip at an accepted point (`who` = decision index; one record per flipped
    /// decision), 3 S3 early LTE abort, 4 G5-blocked rejection (`0.5h < newh <= 0.9h` with an
    /// event), 5 band-acceptance voltage-guard rejection (`Opts::band_vtol`).
    pub kind: u8,
    pub ord: u8,
    /// `Engine::lte_who` (kinds 0, 1, 4), the decision index (kind 2), `u32::MAX` unknown.
    pub who: u32,
}

/// The first device diagnostic of the finished analysis that declines the
/// run (`fs_dev::api::RUN_DECLINE`), as [`SimError::RunDeclined`].
pub(crate) fn run_declined(stats: &RunStats) -> Result<(), SimError> {
    match fs_dev::api::run_decline(&stats.diagnostics) {
        Some(d) => Err(SimError::RunDeclined {
            key: d.key,
            reason: format!("{} (instance {:?})", d.message, d.inst),
        }),
        None => Ok(()),
    }
}

/// Run statistics.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RunStats {
    /// Finished log lines of the analysis (`WARNING: ...`, `NOTICE: ...`; `.hb`).
    pub notes: Vec<String>,
    /// What a `.hb` solution used: tones, orders, the index vector of every row (`hb/name.rs`).
    pub hb_lines: Option<String>,
    /// Why a sweep point of `.hb` has no solution ([`Sim::run_hb_point`]); its rows are NaN.
    pub hb_failed: Option<String>,
    /// `.hb ... save`: the solutions of this point, one per run of `.net ... hb`.
    pub hb_saved: Vec<fs_ir::hbfile::HbSolution>,
    /// What the `.savebias` cards kept.
    pub bias: Vec<fs_ir::files::Bias>,
    /// Step trace (diagnostics only, `Sim::set_step_trace`): one record per
    /// accepted point, empty otherwise.
    pub step_trace: Vec<StepRec>,
    /// LTE/decision trace (diagnostics only, `Sim::set_lte_trace`), empty otherwise.
    pub lte_trace: Vec<LteRec>,
    pub spec: &'static str,
    pub tier: &'static str,
    /// fs-libm is still the std shim (not cross-platform deterministic).
    pub libm_shim: bool,
    /// Accepted transient points after t = 0.
    pub points: u64,
    /// Rows written to the sink.
    pub rows: u64,
    pub rejected: u64,
    pub rejected_newton: u64,
    pub rejected_lte: u64,
    /// Newton iterations, all phases (including the OP).
    pub iterations: u64,
    pub op_iterations: u64,
    /// Dynamic gmin stepping runs ended by the step bound (`GMIN_MAX_STEPS`).
    pub gmin_step_bound: u64,
    /// Pseudo-transient OP (op.rs, 6.): runs, Newton solves of its steps, runs ended by the
    /// step bound (`PTRAN_MAX_STEPS`), and the pseudo time of the OP it found (s).
    pub ptran_runs: u64,
    pub ptran_steps: u64,
    pub ptran_bound: u64,
    /// Pseudo-transient runs ended by the stall exit (`PTRAN_STALL_N`), at most 1 per run.
    pub ptran_stall: u64,
    pub ptran_time: f64,
    /// Newtons after a settled pseudo transient that failed and were repeated once from the
    /// settled point with a fresh LU order (op.rs `newton_reorder_retry`).
    pub ptran_reorder_retry: u64,
    /// OPs found by the pseudo transient with node pseudo-capacitance (op.rs item 10;
    /// stats.json `ptran_pcap_ops` and a NOTICE, only when > 0).
    pub ptran_pcap_ops: u64,
    /// Transient OPs skipped after every OP method failed (`OpPath::Skipped`), and the
    /// failure of the last OP method.
    pub op_skipped: u64,
    pub op_skip_reason: Option<String>,
    /// Seeded source-stepping ramps (op.rs, 3., and its rerun in 9.) ended by the step bound
    /// (`SRC0_MAX_STEPS`).
    pub src_bound: u64,
    /// Source stepping from x = 0 (op.rs, 7.): runs, Newton solves of its ramp, runs ended by
    /// the step bound (`SRC0_MAX_STEPS`).
    pub src0_runs: u64,
    pub src0_steps: u64,
    pub src0_bound: u64,
    /// LTspice's source-step schedule (op.rs, 8.): runs, Newton solves (the sources-off solve
    /// and the levels), runs ended by the step bound (`SRC0_MAX_STEPS`).
    pub srclt_runs: u64,
    pub srclt_steps: u64,
    pub srclt_bound: u64,
    /// `.dc` points (after the first) whose continuation Newton failed, so the point was
    /// solved by the OP direct Newton or a full `.op` search instead (sweep.rs; LTspice
    /// logs the `.op` methods of such points).
    pub dc_op_fallbacks: u64,
    /// The OP method that solved each of those points, in sweep order (LTspice logs its
    /// status line per point; the log only).
    pub dc_point_paths: Vec<OpPath>,
    /// G-OPPIN (counters only): one-sided behavioural current clamps that
    /// conduct at most `G_OPPIN_I` at the transient OP of a deck with `.ic` (instance index,
    /// OP current in A). Read-only: never changes a value.
    pub oppin: Vec<(u32, f64)>,
    /// OPs solved by source stepping with LTspice's source scaling (op.rs 9.
    /// stats.json `src_lt_ops`, only when > 0).
    pub src_lt_ops: u64,
    pub op_path: OpPath,
    pub reorders: u64,
    pub pivot_failures: u64,
    /// Attempts that ended in a Newton failure (limit, singular, evaluation error).
    pub newton_failures: u64,
    /// Device loads (ITER evaluation + stamping) and LU solves, counted separately.
    pub loads: u64,
    pub solves: u64,
    /// LU reorders whose static order failed the numeric check (Markowitz fallback).
    pub lu_fallbacks: u64,
    /// LU branch pivot rule: branch columns whose matched row the
    /// value-aware static sequence moved, and the detector's most pivots on avoided branch rows
    /// in any installed order (fs-lu `LuStats::branch_moved`, `branch_risk`).
    pub lu_branch_moved: u64,
    pub lu_branch_risk: u64,
    /// FSSPEC-2 counters (always 0 in FSSPEC-1): S1 iteration-1 tests (the
    /// consistency evaluations), passes (points accepted at x1) and failures (consistency or
    /// limiting/CONVFAIL in the load at x1: Newton continued); S3 early-LTE aborts; S2
    /// predicted attempts; COOL periods (Newton failures outside a COOL window) and attempts
    /// whose S1 was blocked by COOL.
    pub iter1_tests: u64,
    pub iter1_passes: u64,
    pub consistency_failures: u64,
    pub elte_aborts: u64,
    pub predictions: u64,
    pub cool_periods: u64,
    pub cool_skips: u64,
    /// FSSPEC-2 S3 self-check: aborts found false by the retry's converged estimate, and
    /// attempts whose S3 was off in the resulting cool-off window.
    pub elte_false: u64,
    pub elte_cool_skips: u64,
    /// FSSPEC-2: S1 was switched off for the analysis (a nonlinear group without a
    /// consistency rule).
    pub lda_off: bool,
    /// Diagnostic ELTE estimates evaluated (only with the hidden probe switch).
    pub elte_probes: u64,
    pub guards: GuardStats,
    /// Device diagnostics for the log (`Group::diagnostics`, collected at the end of the run).
    pub diagnostics: Vec<fs_dev::api::Diagnostic>,
    /// G14: AC/noise ran the literal complex LU executor because the
    /// compiled tape did not fit the budget (logged and on stderr).
    pub ac_tape_over: Option<fs_lu::TapeOver>,
    pub final_time: f64,
    /// `.tran ... steady` (crate::steady): where and why the run ended.
    pub steady: Option<crate::steady::SteadyReport>,
    /// Unchecked steps (reporting only; they never feed
    /// back into the run): accepted transient points that did not pass the LTE accept rule,
    /// i.e. the G6 Def Con points (there is no step-floor clamp since G6 Def Con). The first point after
    /// the OP (no LTE estimate exists) is not counted.
    pub unchecked: Unchecked,
}

/// Unchecked-step counters of one transient analysis (see `RunStats::unchecked`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Unchecked {
    /// Points accepted without passing the LTE check, the sum of their steps (simulated time
    /// without error control) and the largest of their steps.
    pub points: u64,
    pub time: f64,
    pub step_max: f64,
    /// Largest `|v|` of a node (or internal node) unknown over the accepted points.
    pub node_abs_max: f64,
    /// The circuit's source scale: the G2 envelope base amplitude (largest independent
    /// voltage source amplitude and `.ic` value, at least 1 V).
    pub src_scale: f64,
    /// `.tran` stop time and maximum step of the analysis (denominators of the ratios).
    pub tstop: f64,
    pub maxstep: f64,
}

impl Unchecked {
    pub(crate) fn note(&mut self, h: f64) {
        self.points += 1;
        self.time += h;
        self.step_max = fs_spec::fmax(self.step_max, h);
    }
}

/// G1 (non-finite value or device evaluation error) cuts of the transient step since the last
/// accepted point, named in a step-failure stop's message. Message text only.
#[derive(Clone, Debug, PartialEq)]
pub struct G1Cuts {
    /// Rejected attempts that ended on G1 since the last accepted point.
    pub count: u32,
    /// The last one: what was non-finite where, or which instance failed to evaluate.
    pub last: String,
}

impl fmt::Display for G1Cuts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "; G1 cut the step {} time(s) since the last accepted point, last: {}",
            self.count, self.last
        )
    }
}

#[derive(Clone, Debug)]
pub enum SimError {
    /// The plan has no analysis of this kind.
    NoAnalysis(&'static str),
    /// G0: the FP environment is not round-to-nearest with subnormals.
    FpEnv(&'static str),
    OpFailed {
        reason: String,
    },
    /// The OP failed in a way fastspice declines instead of reporting a plain failure (a
    /// decline key; `core:op:device-test-stall`, op.rs).
    OpDeclined {
        key: &'static str,
        reason: String,
    },
    /// A device found at run time that the analysis used a semantics fastspice declines (a
    /// device diagnostic in `fs_dev::api::RUN_DECLINE`); the analysis ran to its end and
    /// its result is not reported.
    RunDeclined {
        key: &'static str,
        reason: String,
    },
    TimestepTooSmall {
        t: f64,
        h: f64,
        /// G1 cuts since the last accepted point, for the message (G1).
        g1: Option<G1Cuts>,
    },
    /// G6 rescue budget exhausted: `bound` names the bound that ended the run.
    RescueBudget {
        t: f64,
        bound: &'static str,
        /// As in `TimestepTooSmall`.
        g1: Option<G1Cuts>,
    },
    /// G12 stop: at an accepted point whose step is at most
    /// `G12_STOP_HMIN_FACTOR` times the G6 minimum step, a node voltage jumped beyond its G12
    /// limit within that one step: the solution is round-off garbage, the run ends instead of
    /// continuing on it.
    Diverged {
        t: f64,
        h: f64,
        /// `V(node)` of the largest hit.
        node: String,
        value: f64,
        limit: f64,
        /// `G12_STOP_HMIN_FACTOR * hmin(t)`.
        step_limit: f64,
    },
    /// `.heat`: a thermal runaway, or a part far above its limit (heat.rs).
    Heat(String),
    /// Check mode: T0 and T1 differ.
    Mismatch(Box<DiffReport>),
    Internal(String),
    /// G14: a reorder's LU program exceeds the size budget; nothing was allocated.
    LuTooLarge(fs_lu::LuSize),
}

impl fmt::Display for SimError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SimError::NoAnalysis(a) => write!(f, "no .{a} analysis in the plan"),
            SimError::FpEnv(m) => write!(f, "floating-point environment: {m}"),
            SimError::OpFailed { reason } => write!(f, "operating point failed: {reason}"),
            SimError::OpDeclined { reason, .. } => write!(f, "operating point declined: {reason}"),
            SimError::RunDeclined { reason, .. } => write!(f, "run declined: {reason}"),
            SimError::LuTooLarge(sz) => write!(f, "{sz}"),
            SimError::TimestepTooSmall { t, h, g1 } => {
                write!(f, "Timestep too small at t={t:e} (h={h:e})")?;
                g1.iter().try_for_each(|g| write!(f, "{g}"))
            }
            SimError::RescueBudget { t, bound, g1 } => {
                write!(f, "Timestep too small (rescue budget: {bound}) at t={t:e}")?;
                g1.iter().try_for_each(|g| write!(f, "{g}"))
            }
            SimError::Diverged {
                t,
                h,
                node,
                value,
                limit,
                step_limit,
            } => write!(
                f,
                "solution diverged at t={t:e}: {node} jumped to {value:.6e} V within one step of \
                 {h:.3e} s (round-off scale: at most {step_limit:.3e} s; G12 limit {limit:.3e} V): the \
                 result is round-off garbage, run stopped (G12 stop)"
            ),
            SimError::Heat(m) => write!(f, ".heat {m}"),
            SimError::Mismatch(d) => write!(f, "{d}"),
            SimError::Internal(m) => write!(f, "internal error: {m}"),
        }
    }
}

impl std::error::Error for SimError {}

/// G0: round-to-nearest-even and no FTZ/DAZ.
pub fn fp_env_check() -> Result<(), SimError> {
    use std::hint::black_box;
    let one = black_box(1.0f64);
    let eps = black_box(f64::EPSILON);
    let nearest = one + eps * 0.5 == one
        && one + eps * 0.25 == one
        && one + eps * 0.75 == one + eps
        && -one - eps * 0.75 == -one - eps;
    if !nearest {
        return Err(SimError::FpEnv(
            "rounding mode is not round-to-nearest-even",
        ));
    }
    let tiny = black_box(f64::MIN_POSITIVE);
    let sub = black_box(tiny / 2.0);
    if sub == 0.0 || black_box(sub) * 2.0 != tiny {
        return Err(SimError::FpEnv("subnormals are flushed (FTZ/DAZ)"));
    }
    Ok(())
}

/// Diagnostic switches of a run (hidden; results with the defaults are the spec).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Diag {
    /// Evaluate the FSSPEC-2 ELTE estimate after every failed iteration 2 (no action).
    pub elte_probe: bool,
    /// Disable G7 (to show what the guard prevents).
    pub g7_off: bool,
    /// The OP runs only its pseudo-transient method (`Sim::set_op_ptran_only`).
    pub ptran_only: bool,
    /// Lower pseudo-transient step bound (`Sim::set_op_ptran_max_steps`).
    pub ptran_max_steps: Option<u32>,
    /// The OP runs only its source stepping from x = 0 (`Sim::set_op_src0_only`).
    pub src0_only: bool,
    /// Lower bound of the source stepping from x = 0 (`Sim::set_op_src0_max_steps`).
    pub src0_max_steps: Option<u32>,
    /// Disable G9 (to show what the guard prevents).
    pub g9_off: bool,
    /// Disable G22 (to show what the guard prevents).
    pub g22_off: bool,
    /// Time the fast engine's LU calls.
    pub lu_timing: bool,
    /// Reorder points check the current order first (not FSSPEC-1).
    pub reuse_order: bool,
    /// Collect Newton diagnostics (`Sim::newton_diag`).
    pub newton_diag: bool,
    /// With `newton_diag`: the per-iteration trace (`Sim::set_iter_trace`).
    pub iter_trace: bool,
    /// With `newton_diag`: the bypass upper-bound probe (`Sim::set_bypass_probe`).
    pub bypass_probe: bool,
    /// FSSPEC-2 lever ablation (`Sim::set_fs2_ablation`; not a spec option): bits removed
    /// from S1 (1), S2 (2), S3 (4); 8 = S2 also on the first step after a breakpoint; 16 = no COOL;
    /// 32 = no G4 (diagnostics; CLI env `FASTSPICE_FS2_ABLATION`); 64 = G4 flips never
    /// restart at order 1, 128 = G4 flips are no G5 event.
    pub fs2_ablation: u8,
    /// Record `RunStats::step_trace` (`Sim::set_step_trace`). Result-neutral (it was
    /// ablation bit 32, which also switched G4 off, so a trace showed another trajectory).
    pub step_trace: bool,
    /// Record `RunStats::lte_trace` (`Sim::set_lte_trace`). Result-neutral.
    pub lte_trace: bool,
    /// G17 componentwise counters (`Sim::set_g17_cw_stats`). Result-neutral.
    pub g17_cw: bool,
    /// diagnostic (`Sim::set_op_last_resort`): skip the OP last resort.
    pub op_lr_off: bool,
    /// The stats-only counters (`valt_*`) are not read (`Sim::set_stats_counters`):
    /// skip their work; they stay 0. Result-neutral.
    pub stats_off: bool,
    /// G4 experiment (`Sim::set_g4_extra`; diagnostics only, NOT a spec).
    pub g4_extra: u8,
    /// Diagnostic step control (`Sim::set_fast_diag`; NOT a spec):
    /// LTspice-mimicking step rules removed. 1 = LTE-only acceptance, 2 = no source step rules
    /// (SIN/PWL caps, PULSE corner rule), 4 = Newton failure cuts h/2 (not h/8), 8 = the T-line
    /// wave LTE (the `xtask fsref` reference path), 16 = the Newton-limited crawl rescue
    /// (`G6_CRAWL_NEWTON_FAILS`) also with `fs_ncrawl=0`.
    pub fast_diag: u8,
}

/// One job on a plan. Engines are sized at the start of each run (S2).
pub struct Sim<'p> {
    pub(crate) plan: &'p Plan,
    diag: Diag,
    lu_tier: LuTier,
    jit_verifier: Option<bool>,
    caches: crate::jit::JitCaches,
    lu_jit: LuJitReport,
    check_trace: u64,
    nd: Option<crate::ndiag::NewtonDiag>,
    interrupt: Option<&'p dyn Fn()>,
    notice: Option<&'p dyn Fn(&str)>,
    /// Statistics of the last run (also a failed one).
    last: Option<RunStats>,
    /// The start vector of the next `.op` ([`Sim::set_op_start`]; taken by the run).
    op_start: Option<OpStart>,
    /// The solution of the last successful `.op` ([`Sim::op_solution`]).
    op_x: OpStart,
    /// Keep the `.op` solution ([`Sim::keep_op_solution`]); off by default, so a plain `.op`
    /// copies nothing.
    op_keep: bool,
    /// The state the last `.tran` kept (`Circuit::tran_save`).
    state: Option<Arc<fs_ir::transtate::TranState>>,
}

impl<'p> Sim<'p> {
    pub fn new(plan: &'p Plan) -> Result<Self, SimError> {
        fp_env_check()?;
        Ok(Sim {
            plan,
            diag: Diag::default(),
            lu_tier: LuTier::default(),
            jit_verifier: None,
            // created here, not in the run (allocates)
            caches: crate::jit::JitCaches::new(),
            lu_jit: LuJitReport::default(),
            check_trace: 0,
            nd: None,
            interrupt: None,
            notice: None,
            last: None,
            op_start: None,
            op_x: OpStart::default(),
            op_keep: false,
            state: None,
        })
    }

    /// Warm start of the next [`Sim::run_op`] (the points of a
    /// `.dc temp` level, each from the previous point's solution): the OP first continues
    /// Newton from `x` as a `.dc` sweep point does (INITFLOAT, limit `itl2`; then the direct
    /// Newton, INITJCT, its limit, from the iterate it left; then the full OP sequence, which
    /// zeroes the unknowns first; a deck that holds by inspection is not inspected). The unknowns and the switch states are given
    /// ([`OpStart`]; everything else starts as in a fresh engine). A vector whose length is not the plan's unknown count is
    /// ignored (cold start). Used once: the run takes it.
    pub fn set_op_start(&mut self, x: OpStart) {
        self.op_start = Some(x);
    }

    /// Keep the unknowns of every later successful [`Sim::run_op`] for [`Sim::op_solution`]
    /// (the warm chain of a `.dc temp` level).
    pub fn keep_op_solution(&mut self) {
        self.op_keep = true;
    }

    /// The unknowns of the last successful [`Sim::run_op`] after [`Sim::keep_op_solution`]
    /// (empty otherwise, before one, or after a failed run).
    pub fn op_solution(&self) -> &OpStart {
        &self.op_x
    }

    /// Cancellation hook (library callers: timeouts, Ctrl-C). `stop` is called at the start of
    /// every Newton iteration of every run of this `Sim` (OP and homotopies, every transient
    /// step including the part before `tstart`, all tiers and check mode), at every frequency of
    /// `.ac` and `.noise` and at every sample of `.hb`. To stop the run it
    /// unwinds (`std::panic::resume_unwind` with the caller's payload, caught by the caller's
    /// `catch_unwind`); the engine holds no lock or shared state across the call, so the `Sim`
    /// and its engines are simply dropped. Returning normally changes nothing: results are
    /// bitwise those without a hook. Without a hook the cost is one branch per iteration.
    pub fn set_interrupt(&mut self, stop: &'p dyn Fn()) {
        self.interrupt = Some(stop);
    }

    /// Live notice hook (warn-only guards whose run may never end, so an end-of-run log line
    /// could be lost to a kill): called with one line at the moment the guard fires, at most
    /// once per transient run of this `Sim` per guard (today only the G6 crawl WARNING)
    /// The hook only reports; results are bitwise those without a hook.
    pub fn set_notice(&mut self, notice: &'p dyn Fn(&str)) {
        self.notice = Some(notice);
    }

    /// LU tier of the fast engine (`ExecTier::T1` and the fast side of `ExecTier::Check`):
    /// T1 tape only, T2 forced (compile at every reorder point and wait), or Auto (the
    /// default: cost model, background compile). Results are bitwise the same.
    pub fn set_lu_tier(&mut self, t: LuTier) {
        self.lu_tier = t;
    }

    pub fn lu_tier(&self) -> LuTier {
        self.lu_tier
    }

    /// Cranelift IR verifier for the T2 LU compiles (`fs_jit::JitOptions::verifier`): `None`
    /// (the default) = on in debug builds and in check mode, off in release-build runs
    /// ([`crate::jit::verify_ir`]); `Some(v)` forces it. The verifier never changes the emitted
    /// code (fs-jit `tests::verifier_changes_no_code`), so results are bitwise the same.
    pub fn set_jit_verifier(&mut self, v: Option<bool>) {
        self.jit_verifier = v;
    }

    /// The T2 LU code cache (default: this Sim's own, see [`crate::JitCaches`]).
    pub fn set_jit_cache(&mut self, c: Arc<fs_jit::JitCache>) {
        self.caches.lu = c;
    }

    /// Share code caches with other Sims (`.step` points, a job, a batch): T2 LU kernels and
    /// the device groups' caches (expression JIT) compile once per program. Default: this
    /// Sim's own (`Sim::new`). Results never depend on the caches' content.
    pub fn set_jit_caches(&mut self, c: &crate::jit::JitCaches) {
        self.caches = c.clone();
    }

    /// What the T2 integration did in the last run (empty after T0 runs).
    pub fn lu_jit_report(&self) -> &LuJitReport {
        &self.lu_jit
    }

    /// Diagnostic: time the fast engine's LU calls (reorder points, per step, per iteration)
    /// into [`Sim::lu_jit_report`]. Costs two clock reads per LU call; results are unchanged.
    #[doc(hidden)]
    pub fn set_lu_timing(&mut self, on: bool) {
        self.diag.lu_timing = on;
    }

    /// Diagnostic, NOT FSSPEC-1 (results differ): at every reorder point the numeric check
    /// starts from the current program's pivot order instead of the S1 static order (the
    /// Markowitz fallback from its first failing pivot as usual). Measures the
    /// proposal for the spec LU (fewer program rebuilds and T2 recompiles).
    #[doc(hidden)]
    pub fn set_lu_reuse_order(&mut self, on: bool) {
        self.diag.reuse_order = on;
    }

    /// `check`: the fast engine of check mode (T2 compiles always run the IR verifier there).
    fn jit_ctl(&self, check: bool) -> Option<JitCtl> {
        Some(JitCtl::new(
            self.lu_tier,
            self.caches.lu.clone(),
            self.diag.lu_timing,
            crate::jit::verify_ir(check, self.jit_verifier),
        ))
    }

    /// The last check-mode run's fingerprint (0 if there was none): every Newton iteration's
    /// state hash `(x, A, rhs, states, decision bits, h, order, mode, iteration)` and outcome,
    /// chained in order (FNV-1a). Equal on two platforms means the same iterates bit for bit
    /// (`xtask identity`, D33).
    pub fn check_trace(&self) -> u64 {
        self.check_trace
    }

    /// Diagnostic: evaluate the FSSPEC-2 early-LTE estimate after every failed iteration 2 (no
    /// action; results must not change). For tests of the hook.
    #[doc(hidden)]
    pub fn set_elte_probe(&mut self, on: bool) {
        self.diag.elte_probe = on;
    }

    /// Diagnostic: disable G7 (attainable precision). For tests of the guard only; results
    /// with G7 off are not the spec.
    #[doc(hidden)]
    pub fn set_g7(&mut self, on: bool) {
        self.diag.g7_off = !on;
    }

    /// Diagnostic: collect where the Newton iterations of the next transient go
    /// ([`Sim::newton_diag`]; fast engine only). Results are unchanged.
    #[doc(hidden)]
    pub fn set_newton_diag(&mut self, on: bool) {
        self.diag.newton_diag = on;
    }

    /// Diagnostic: the Newton diagnostics plus a per-iteration trace of every transient
    /// attempt (`NewtonDiag::it`; fast engine only). Results are unchanged.
    #[doc(hidden)]
    pub fn set_iter_trace(&mut self, on: bool) {
        self.diag.iter_trace = on;
        self.diag.newton_diag |= on;
    }

    /// Diagnostic: the bypass upper-bound probe (`NewtonDiag::bp`; fast
    /// engine only). Results are unchanged.
    #[doc(hidden)]
    pub fn set_bypass_probe(&mut self, on: bool) {
        self.diag.bypass_probe = on;
        self.diag.newton_diag |= on;
    }

    /// Diagnostic, NOT a spec (tests of the pseudo-transient OP, op.rs 6.): every OP skips
    /// methods 1-5 and runs only the pseudo transient.
    #[doc(hidden)]
    pub fn set_op_ptran_only(&mut self, on: bool) {
        self.diag.ptran_only = on;
    }

    /// Diagnostic, NOT a spec (tests of the pseudo-transient step bound): the bound is
    /// `min(n, PTRAN_MAX_STEPS)` Newton solves instead of `PTRAN_MAX_STEPS`.
    #[doc(hidden)]
    pub fn set_op_ptran_max_steps(&mut self, n: u32) {
        self.diag.ptran_max_steps = Some(n);
    }

    /// Diagnostic, NOT a spec (tests of the source stepping from x = 0, op.rs 7.): every OP
    /// skips methods 1-6 and runs only that ramp.
    #[doc(hidden)]
    pub fn set_op_src0_only(&mut self, on: bool) {
        self.diag.src0_only = on;
    }

    /// Diagnostic, NOT a spec (tests of the source-stepping bound, every ramp): the bound is
    /// `min(n, SRC0_MAX_STEPS)` Newton solves instead of `SRC0_MAX_STEPS`.
    #[doc(hidden)]
    pub fn set_op_src0_max_steps(&mut self, n: u32) {
        self.diag.src0_max_steps = Some(n);
    }

    /// Diagnostic (the CLI's env `FASTSPICE_G17_CW`, set by `xtask gates` only): count the
    /// G17 componentwise incidence (`GuardStats::g17_cw_hidden`, `g17_cw_sig`). Off (default,
    /// also with plain `--stats`), the significance refinement of skipped probes does not run
    /// and those counters stay 0. Results are unchanged either way.
    #[doc(hidden)]
    pub fn set_g17_cw_stats(&mut self, on: bool) {
        self.diag.g17_cw = on;
    }

    /// diagnostic: `false` skips the OP last resort (op.rs `last_resort`), e.g. to compare a
    /// fallback's statistics with the run without it. Default on.
    #[doc(hidden)]
    pub fn set_op_last_resort(&mut self, on: bool) {
        self.diag.op_lr_off = !on;
    }

    /// (cost only): whether the stats-only counters (`valt_*` in `--stats`) are
    /// computed; on by default. Off: they stay 0. Never changes a result.
    pub fn set_stats_counters(&mut self, on: bool) {
        self.diag.stats_off = !on;
    }

    /// Diagnostic: record one `StepRec` per accepted transient point in
    /// `RunStats::step_trace`. Results are unchanged (no step, guard or Newton decision reads it).
    #[doc(hidden)]
    pub fn set_step_trace(&mut self, on: bool) {
        self.diag.step_trace = on;
    }

    /// Diagnostic, NOT a spec: extra G4 masks for the decisions of behavioral
    /// sources: bit 1 = flips count as G5 events, bit 2 = flips restart at order 1, both
    /// without the rate rule (no effect while those decisions are ordinary G4 decisions).
    #[doc(hidden)]
    pub fn set_g4_extra(&mut self, bits: u8) {
        self.diag.g4_extra = bits;
    }

    /// Diagnostic: record `LteRec`s (LTE rejections with the limiting state, LTE-limited
    /// accepted points, G4 flips) in `RunStats::lte_trace`. Results are unchanged.
    #[doc(hidden)]
    pub fn set_lte_trace(&mut self, on: bool) {
        self.diag.lte_trace = on;
    }

    /// Diagnostic, NOT a spec (results are neither FSSPEC-1 nor FSSPEC-2): FSSPEC-2 runs
    /// without some of its levers, to measure each one alone. Bits: 1 = no S1, 2 = no S2,
    /// 4 = no S3, 8 = S2 also on the first step after a breakpoint, 16 = no COOL (S1/S3 not
    /// suspended after a Newton failure), 32 = no G4.
    #[doc(hidden)]
    pub fn set_fs2_ablation(&mut self, bits: u8) {
        self.diag.fs2_ablation = bits;
    }

    /// Diagnostic, NOT a spec (the `xtask fsref` reference path):
    /// transient step control without LTspice-mimicking rules. Bits: 1 = LTE-only acceptance
    /// (accept iff the LTE step estimate is at least `h`; next step `min(2h, 0.9 est)`; no
    /// 0.5h/0.9h windows, no G5 event block), 2 = no source step rules (SIN and PWL caps,
    /// PULSE corner rule; breakpoints are still landed on), 4 = a Newton failure cuts the step
    /// by 2 instead of 8, 8 = the T-line wave LTE (`RunCx::wave_lte`), 16 = the Newton-limited
    /// crawl rescue also with `fs_ncrawl=0`. 0 (default) leaves every result unchanged.
    #[doc(hidden)]
    pub fn set_fast_diag(&mut self, bits: u8) {
        self.diag.fast_diag = bits;
    }

    /// The Newton diagnostics of the last transient (with [`Sim::set_newton_diag`]).
    #[doc(hidden)]
    pub fn newton_diag(&self) -> Option<&crate::ndiag::NewtonDiag> {
        self.nd.as_ref()
    }

    fn new_nd(&self) -> Option<Box<crate::ndiag::NewtonDiag>> {
        if !self.diag.newton_diag {
            return None;
        }
        let p = self.plan;
        let mut d = crate::ndiag::NewtonDiag::new(p.groups.len(), p.n_unk);
        for (k, g) in p.groups.iter().enumerate() {
            let first = g
                .insts
                .first()
                .map(|&i| p.circuit.instances[i as usize].name.as_str())
                .unwrap_or("");
            d.grp_name[k] = format!("{} x{} ({first})", g.kind.key(), g.insts.len());
        }
        d.dec_group = vec![0; p.n_decisions];
        d.dec_g4 = p.g4_mask.clone();
        for (k, g) in p.groups.iter().enumerate() {
            for l in &g.log {
                if let crate::plan::Decl::Decision(_, id) | crate::plan::Decl::Crossing(_, id) = l {
                    d.dec_group[*id as usize] = k as u32;
                }
            }
        }
        if self.diag.iter_trace {
            d.it = Some(crate::ndiag::ItTrace::new(p));
        }
        if self.diag.bypass_probe {
            d.bp = Some(crate::bpprobe::BypassProbe::default());
        }
        Some(Box::new(d))
    }

    /// Diagnostic: disable G9 (branch hold). For tests of the guard only; results with G9 off
    /// are not the spec.
    #[doc(hidden)]
    pub fn set_g9(&mut self, on: bool) {
        self.diag.g9_off = !on;
    }

    /// Diagnostic: disable G22 (kink bracketing). For tests of the guard only; results with G22
    /// off are not the spec.
    #[doc(hidden)]
    pub fn set_g22(&mut self, on: bool) {
        self.diag.g22_off = !on;
    }

    pub fn plan(&self) -> &Plan {
        self.plan
    }

    /// The statistics of the last run, also when it failed: on a failure the
    /// counters up to the failure, with `final_time` = the time of the last accepted point
    /// (the failure time of `TimestepTooSmall` / `RescueBudget`; 0 for an OP failure). `None`
    /// before the first run.
    pub fn last_stats(&self) -> Option<&RunStats> {
        self.last.as_ref()
    }

    fn keep(&mut self, r: Result<(), SimError>, st: RunStats) -> Result<RunStats, SimError> {
        match r {
            Ok(()) => {
                self.last = Some(st.clone());
                Ok(st)
            }
            Err(e) => {
                self.last = Some(st);
                Err(e)
            }
        }
    }

    pub(crate) fn stats(&self, tier: &'static str) -> RunStats {
        RunStats {
            spec: self.plan.spec.name(),
            tier,
            libm_shim: fs_libm::IS_SHIM,
            guards: GuardStats {
                g8_excluded: self.plan.g8_excluded as u64,
                ..GuardStats::default()
            },
            ..RunStats::default()
        }
    }

    /// Transient analysis; rows go to `sink` (begin/row.../end).
    pub fn run_tran(
        &mut self,
        tier: ExecTier,
        sink: &mut dyn RowSink,
    ) -> Result<RunStats, SimError> {
        let p = self.plan;
        if p.tran.is_none() {
            return Err(SimError::NoAnalysis("tran"));
        }
        self.state = None;
        let segs = tran::segments(p)?;
        let mut from = match &p.circuit.tran_start {
            Some(st) => Some(crate::transtate::resolve(p, st).map_err(tran::state_err)?),
            None => None,
        };
        let mut stats: Option<RunStats> = None;
        if let Some(l) = &from {
            let mut st = self.stats("");
            st.notes = l.notes();
            stats = Some(st);
        }
        let mut watch: Option<crate::heat::Watch> = None;
        for s in &segs {
            // `steady jump`: what the next part begins with, and where the last jump began
            let mut go_on: Option<tran::GoOn> = None;
            let mut began: Option<(Box<crate::transtate::Loaded>, Box<crate::steady::SteadyRun>)> =
                None;
            let mut first = s.first;
            let mut heat = crate::heatround::Rounds::default();
            let mut before = watch.take();
            let state = loop {
                let seg = tran::Seg {
                    // (the point itself, as a run from the file has it)
                    from: from.as_ref().map_or(s.from, |l| l.time),
                    start: from.as_ref(),
                    first,
                    ..*s
                };
                let mut carry;
                // A G6 stop next to a G24 retry replays the run once with G24 off from there on
                let mut spot = SpotSink::new(&mut *sink);
                let mut unclocked = None;
                let r = loop {
                    carry = tran::Carry {
                        go_on: go_on.clone(),
                        heat: heat.clone(),
                        watch: before.clone(),
                        no_clock: unclocked.is_some(),
                        ..tran::Carry::default()
                    };
                    let r = self.run_tran_once(tier, &seg, stats.as_ref(), &mut carry, &mut spot);
                    match &r {
                        Err(SimError::TimestepTooSmall { .. } | SimError::RescueBudget { .. })
                            if spot.replay() => {}
                        // `.fra` steps limited by the clock: once more without the limit
                        Err(
                            e @ (SimError::TimestepTooSmall { .. } | SimError::RescueBudget { .. }),
                        ) if carry.clocked && seg.first => {
                            unclocked = Some(format!(
                                "NOTICE: .fra: with steps of at most 1/{} of the switching period the \
                                 run stopped ({e}); it was repeated with the normal steps, which \
                                 measure a small tone less well",
                                fs_spec::defaults::FRA_STEPS_PER_PERIOD.value
                            ));
                            spot = SpotSink::new(&mut *sink);
                        }
                        _ => {
                            spot.release();
                            break r;
                        }
                    }
                };
                first = false;
                let failed = match r {
                    Ok(mut st) => {
                        st.notes.extend(unclocked);
                        stats = Some(st);
                        false
                    }
                    // the circuit cannot go on from a computed state: wait
                    Err(
                        SimError::TimestepTooSmall { .. }
                        | SimError::RescueBudget { .. }
                        | SimError::Diverged { .. },
                    ) if began.is_some() => {
                        sink.restart();
                        true
                    }
                    Err(e) => return Err(e),
                };
                (heat, before) = (carry.heat, None);
                match carry.hop {
                    Some(tran::Hop::Heat(to)) if !failed => {
                        (go_on, began) = (None, None);
                        from = Some(*to);
                    }
                    Some(tran::Hop::Jump {
                        to,
                        lead,
                        back,
                        rule,
                    }) if !failed => {
                        go_on = Some(tran::GoOn::Test(lead));
                        began = Some((back, rule));
                        from = Some(*to);
                    }
                    None if !failed => {
                        watch = carry.watch;
                        break carry.state;
                    }
                    _ => {
                        let Some((back, mut rule)) = began.take() else {
                            return Err(SimError::Internal("no state to go back to".into()));
                        };
                        if failed {
                            rule.keep_from(back.time);
                        }
                        if let Some(Ok(l)) = &mut rule.lead {
                            l.failed();
                            if failed {
                                l.stop();
                            }
                        }
                        go_on = Some(tran::GoOn::Back(rule));
                        from = Some(*back);
                    }
                }
            };
            if let Some(st) = state {
                if !s.last {
                    from = Some(crate::transtate::resolve(p, &st).map_err(tran::state_err)?);
                }
                self.state = Some(Arc::new(st));
            }
        }
        stats.ok_or(SimError::NoAnalysis("tran"))
    }

    /// The state the last [`Sim::run_tran`] kept, when the circuit asks for one
    /// (`Circuit::tran_save`). Put into `Circuit::tran_start` of the same circuit, or of one with
    /// other values, the next run goes on from it.
    pub fn take_state(&mut self) -> Option<Arc<fs_ir::transtate::TranState>> {
        self.state.take()
    }

    pub(crate) fn run_tran_once(
        &mut self,
        tier: ExecTier,
        seg: &tran::Seg<'_>,
        before: Option<&RunStats>,
        carry: &mut tran::Carry,
        sink: &mut SpotSink<'_>,
    ) -> Result<RunStats, SimError> {
        let p = self.plan;
        let probe = self.diag;
        let stats = |tier| match before {
            Some(st) => RunStats { tier, ..st.clone() },
            None => self.stats(tier),
        };
        match tier {
            ExecTier::T0 => {
                let mut e = Rt::<T0>::new(p, &self.caches.dev).map_err(SimError::Internal)?;
                e.reuse_order = self.diag.reuse_order;
                e.g17_cw = self.diag.g17_cw;
                e.op_lr = !self.diag.op_lr_off;
                e.interrupt = self.interrupt;
                let mut st = stats("T0");
                self.lu_jit = LuJitReport::default();
                {
                    let r = tran::run(p, seg, carry, &mut e, sink, &mut st, probe, self.notice);
                    self.keep(finish(&mut e, r), st)
                }
            }
            ExecTier::T1 => {
                let mut e = Rt::<T1>::new(p, &self.caches.dev).map_err(SimError::Internal)?;
                e.jit = self.jit_ctl(false);
                e.reuse_order = self.diag.reuse_order;
                e.g17_cw = self.diag.g17_cw;
                e.op_lr = !self.diag.op_lr_off;
                e.nd = self.new_nd();
                e.interrupt = self.interrupt;
                let mut st = stats("T1");
                let r = tran::run(p, seg, carry, &mut e, sink, &mut st, probe, self.notice);
                self.nd = e.nd.take().map(|b| *b);
                self.lu_jit = e.jit.take().map(|j| j.report).unwrap_or_default();
                self.lu_jit.program = Some(e.b.lu.info());
                let lus = e.b.lu.stats();
                self.lu_jit.program_peak = (lus.peak_entries, lus.peak_pairs);
                self.lu_jit.step_reuse = e.b.lu.step_reuse();
                self.keep(finish(&mut e, r), st)
            }
            ExecTier::Check => {
                let mut e = Lockstep::new(p, &self.caches.dev).map_err(SimError::Internal)?;
                e.r1.jit = self.jit_ctl(true);
                (e.r0.reuse_order, e.r1.reuse_order) =
                    (self.diag.reuse_order, self.diag.reuse_order);
                (e.r0.g17_cw, e.r1.g17_cw) = (self.diag.g17_cw, self.diag.g17_cw);
                (e.r0.op_lr, e.r1.op_lr) = (!self.diag.op_lr_off, !self.diag.op_lr_off);
                e.r1.nd = self.new_nd();
                e.r0.interrupt = self.interrupt;
                let mut st = stats("check");
                let r = tran::run(p, seg, carry, &mut e, sink, &mut st, probe, self.notice);
                self.nd = e.r1.nd.take().map(|b| *b);
                self.lu_jit = e.r1.jit.take().map(|j| j.report).unwrap_or_default();
                self.lu_jit.program = Some(e.r1.b.lu.info());
                let lus = e.r1.b.lu.stats();
                self.lu_jit.program_peak = (lus.peak_entries, lus.peak_pairs);
                self.lu_jit.step_reuse = e.r1.b.lu.step_reuse();
                self.check_trace = e.trace.0;
                self.keep(finish(&mut e, r), st)
            }
        }
    }

    /// `.op`: one row (scale 0) with the saved columns.
    pub fn run_op(&mut self, tier: ExecTier, sink: &mut dyn RowSink) -> Result<RunStats, SimError> {
        let p = self.plan;
        let start = self.op_start.take().filter(|x| x.0.len() == p.n_unk);
        let mut xo = OpStart::default();
        let ws = OpWarm {
            start: start.as_ref(),
            out: self.op_keep.then_some(&mut xo),
        };
        let res = match tier {
            ExecTier::T0 => {
                let mut e = Rt::<T0>::new(p, &self.caches.dev).map_err(SimError::Internal)?;
                e.reuse_order = self.diag.reuse_order;
                e.g17_cw = self.diag.g17_cw;
                e.op_lr = !self.diag.op_lr_off;
                e.interrupt = self.interrupt;
                let mut st = self.stats("T0");
                self.lu_jit = LuJitReport::default();
                let r = run_op(p, &mut e, sink, &mut st, self.diag, ws);
                self.keep(finish(&mut e, r), st)
            }
            ExecTier::T1 => {
                let mut e = Rt::<T1>::new(p, &self.caches.dev).map_err(SimError::Internal)?;
                e.jit = self.jit_ctl(false);
                e.reuse_order = self.diag.reuse_order;
                e.g17_cw = self.diag.g17_cw;
                e.op_lr = !self.diag.op_lr_off;
                e.interrupt = self.interrupt;
                let mut st = self.stats("T1");
                let r = run_op(p, &mut e, sink, &mut st, self.diag, ws);
                self.lu_jit = e.jit.take().map(|j| j.report).unwrap_or_default();
                self.lu_jit.program = Some(e.b.lu.info());
                let lus = e.b.lu.stats();
                self.lu_jit.program_peak = (lus.peak_entries, lus.peak_pairs);
                self.lu_jit.step_reuse = e.b.lu.step_reuse();
                self.keep(finish(&mut e, r), st)
            }
            ExecTier::Check => {
                let mut e = Lockstep::new(p, &self.caches.dev).map_err(SimError::Internal)?;
                e.r1.jit = self.jit_ctl(true);
                (e.r0.reuse_order, e.r1.reuse_order) =
                    (self.diag.reuse_order, self.diag.reuse_order);
                (e.r0.g17_cw, e.r1.g17_cw) = (self.diag.g17_cw, self.diag.g17_cw);
                (e.r0.op_lr, e.r1.op_lr) = (!self.diag.op_lr_off, !self.diag.op_lr_off);
                e.r0.interrupt = self.interrupt;
                let mut st = self.stats("check");
                let r = run_op(p, &mut e, sink, &mut st, self.diag, ws);
                self.lu_jit = e.r1.jit.take().map(|j| j.report).unwrap_or_default();
                self.lu_jit.program = Some(e.r1.b.lu.info());
                let lus = e.r1.b.lu.stats();
                self.lu_jit.program_peak = (lus.peak_entries, lus.peak_pairs);
                self.lu_jit.step_reuse = e.r1.b.lu.step_reuse();
                self.check_trace = e.trace.0;
                self.keep(finish(&mut e, r), st)
            }
        };
        self.op_x = if res.is_ok() { xo } else { OpStart::default() };
        res
    }
}

impl Sim<'_> {
    /// Run one engine of `tier` through `f` (the `.ac`/`.dc`/`.tf` drivers; same tier set-up as
    /// [`Sim::run_op`]).
    pub(crate) fn with_engine(
        &mut self,
        tier: ExecTier,
        f: &mut impl Driver,
    ) -> Result<RunStats, SimError> {
        let p = self.plan;
        match tier {
            ExecTier::T0 => {
                let mut e = Rt::<T0>::new(p, &self.caches.dev).map_err(SimError::Internal)?;
                e.g17_cw = self.diag.g17_cw;
                e.op_lr = !self.diag.op_lr_off;
                e.interrupt = self.interrupt;
                let mut st = self.stats("T0");
                self.lu_jit = LuJitReport::default();
                let r = f.run(&mut e, &mut st, self.diag);
                finish(&mut e, r).map(|_| st)
            }
            ExecTier::T1 => {
                let mut e = Rt::<T1>::new(p, &self.caches.dev).map_err(SimError::Internal)?;
                e.jit = self.jit_ctl(false);
                e.g17_cw = self.diag.g17_cw;
                e.op_lr = !self.diag.op_lr_off;
                e.interrupt = self.interrupt;
                let mut st = self.stats("T1");
                let r = f.run(&mut e, &mut st, self.diag);
                self.lu_jit = e.jit.take().map(|j| j.report).unwrap_or_default();
                finish(&mut e, r).map(|_| st)
            }
            ExecTier::Check => {
                let mut e = Lockstep::new(p, &self.caches.dev).map_err(SimError::Internal)?;
                e.r1.jit = self.jit_ctl(true);
                (e.r0.g17_cw, e.r1.g17_cw) = (self.diag.g17_cw, self.diag.g17_cw);
                (e.r0.op_lr, e.r1.op_lr) = (!self.diag.op_lr_off, !self.diag.op_lr_off);
                e.r0.interrupt = self.interrupt;
                let mut st = self.stats("check");
                let r = f.run(&mut e, &mut st, self.diag);
                self.lu_jit = e.r1.jit.take().map(|j| j.report).unwrap_or_default();
                self.check_trace = e.trace.0;
                finish(&mut e, r).map(|_| st)
            }
        }
    }

    /// `.ac`: complex rows (re, im interleaved per column), scale = frequency.
    pub fn run_ac(&mut self, tier: ExecTier, sink: &mut dyn RowSink) -> Result<RunStats, SimError> {
        let p = self.plan;
        self.small_signal_lu()?;
        self.with_engine(tier, &mut AnDriver { p, sink, kind: 0 })
    }

    /// The part of `plan` (that of this `Sim`) that stays as it is when only the elements `names`
    /// change ([`crate::acfix`]). `None`: nothing to gain, or a circuit it is not made for.
    pub fn keep_ac(
        &mut self,
        plan: &std::sync::Arc<Plan>,
        names: &[String],
    ) -> Option<crate::Kept> {
        self.small_signal_lu().ok()?;
        let mut d = crate::acfix::KeepDriver {
            plan,
            names,
            kept: None,
        };
        self.with_engine(ExecTier::T1, &mut d).ok()?;
        d.kept
    }

    /// [`Sim::run_ac`] with what `kept` has of the circuit. `None`: it does not fit; nothing was
    /// written.
    pub fn run_ac_kept(
        &mut self,
        kept: &crate::Kept,
        sink: &mut dyn RowSink,
    ) -> Result<Option<RunStats>, SimError> {
        let mut d = crate::acfix::KeptDriver {
            p: self.plan,
            kept,
            sink,
            done: false,
        };
        let st = self.with_engine(ExecTier::T1, &mut d)?;
        Ok(d.done.then_some(st))
    }

    /// `.ac`, `.noise` and `.tf` need the complex LU, which the block path does not have; the
    /// planner never selects it for such a circuit (`lublk::eligible`), this guards the API.
    pub(crate) fn small_signal_lu(&self) -> Result<(), SimError> {
        if self.plan.sym.is_block() {
            return Err(SimError::Internal(
                "small-signal analysis on a block-LU plan (no complex block LU)".into(),
            ));
        }
        Ok(())
    }

    /// `.dc` sweep: rows with the inner swept value as the scale.
    pub fn run_dc(&mut self, tier: ExecTier, sink: &mut dyn RowSink) -> Result<RunStats, SimError> {
        let p = self.plan;
        self.with_engine(tier, &mut AnDriver { p, sink, kind: 1 })
    }

    /// `.noise`: real rows (gain, device noise columns, onoise, inoise), scale
    /// = frequency.
    pub fn run_noise(
        &mut self,
        tier: ExecTier,
        sink: &mut dyn RowSink,
    ) -> Result<RunStats, SimError> {
        let p = self.plan;
        self.small_signal_lu()?;
        self.with_engine(tier, &mut AnDriver { p, sink, kind: 3 })
    }

    /// `.hb`: complex rows as `.ac`, one per frequency of the set, from 0 Hz.
    pub fn run_hb(&mut self, tier: ExecTier, sink: &mut dyn RowSink) -> Result<RunStats, SimError> {
        let p = self.plan;
        self.small_signal_lu()?;
        self.with_engine(tier, &mut AnDriver { p, sink, kind: 4 })
    }

    /// One point of a `.hb` sweep: [`Sim::run_hb`] that first tries the solution `start` of
    /// another point, and gives its own for the next one. A point without a solution is no
    /// error: its rows are NaN and [`RunStats::hb_failed`] has the reason.
    pub fn run_hb_point(
        &mut self,
        tier: ExecTier,
        sink: &mut dyn RowSink,
        start: Option<crate::HbStart>,
    ) -> Result<(RunStats, Option<crate::HbStart>), SimError> {
        self.small_signal_lu()?;
        let mut d = crate::hb::PointDriver {
            p: self.plan,
            sink,
            start,
            end: None,
        };
        let st = self.with_engine(tier, &mut d)?;
        Ok((st, d.end))
    }

    /// `.tf`: one row (transfer function, input impedance, output impedance).
    pub fn run_tf(&mut self, tier: ExecTier, sink: &mut dyn RowSink) -> Result<RunStats, SimError> {
        let p = self.plan;
        self.small_signal_lu()?;
        self.with_engine(tier, &mut AnDriver { p, sink, kind: 2 })
    }
}

/// A driver generic over the engine (the tier dispatch of [`Sim::with_engine`]).
pub(crate) trait Driver {
    fn run<E: Engine>(&mut self, e: &mut E, st: &mut RunStats, d: Diag) -> Result<(), SimError>;
}

/// `.ac` (0), `.dc` (1), `.tf` (2), `.noise` (3), `.hb` (4).
struct AnDriver<'a, 's> {
    p: &'a Plan,
    sink: &'s mut dyn RowSink,
    kind: u8,
}

impl Driver for AnDriver<'_, '_> {
    fn run<E: Engine>(&mut self, e: &mut E, st: &mut RunStats, d: Diag) -> Result<(), SimError> {
        let r = match self.kind {
            0 => crate::ac::run_ac(self.p, e, self.sink, st, d),
            1 => crate::sweep::run_dc(self.p, e, self.sink, st, d),
            3 => crate::noise::run_noise(self.p, e, self.sink, st, d),
            4 => crate::hb::run_hb(self.p, e, self.sink, st, d),
            _ => crate::sweep::run_tf(self.p, e, self.sink, st, d),
        };
        st.ac_tape_over = e.ac_tape_over();
        r
    }
}

fn finish<E: Engine>(e: &mut E, r: Result<(), SimError>) -> Result<(), SimError> {
    if let Some(m) = e.take_mismatch() {
        return Err(SimError::Mismatch(m));
    }
    r
}

/// The warm start of an `.op` ([`Sim::set_op_start`]) and where its solution goes.
struct OpWarm<'a> {
    start: Option<&'a OpStart>,
    out: Option<&'a mut OpStart>,
}

/// Where a `.dc temp` point starts: the unknowns of the one before and the states of the parts that
/// LTspice keeps from temperature to temperature (a switch or SCHMITT inside its band), by
/// name and number, since the temperature can move the slots.
pub type OpStart = (Vec<f64>, std::collections::HashMap<(String, u32), f64>);

/// The state slots of [`OpStart`] (of a part with several blocks the first, which has the memory).
fn op_slots(p: &Plan) -> std::collections::HashMap<(String, u32), usize> {
    use fs_ir::InstKind::{LtADevice, LtCSwitch, LtSwitch};
    let mut m = std::collections::HashMap::new();
    for d in p.groups.iter().flat_map(|g| &g.log) {
        if let crate::plan::Decl::States(i, n, s) = *d
            && let inst = &p.circuit.instances[i as usize]
            && matches!(inst.kind, LtSwitch | LtCSwitch | LtADevice)
        {
            for k in 0..n {
                let key = (inst.name.to_string(), k);
                m.entry(key).or_insert((s + k) as usize);
            }
        }
    }
    m
}

/// The continued Newton of a warm-started `.op` ([`Sim::set_op_start`]): from `x`, INITFLOAT
/// with `itl2`, then INITJCT with the OP direct limit from the iterate it left (the `.dc` point
/// rule, sweep.rs). `Ok(Some(path))` when one converged (`OpPath::None` for the continuation,
/// `Direct` for the direct Newton), `Ok(None)` when both failed.
fn op_continue<E: Engine>(
    p: &Plan,
    e: &mut E,
    sc: &StepCx,
    x: &[f64],
    stats: &mut RunStats,
    cyc: &mut Cycle,
) -> Result<Option<OpPath>, SimError> {
    let gshunt = p.opts.gshunt;
    e.set_x(x);
    e.s3(sc, gshunt)
        .map_err(|o| crate::ac::engine_err(o, ".op warm start"))?;
    for (init, limit) in [
        (Init::Float, p.opts.itl2_dc),
        (Init::Jct, p.opts.itl1_direct),
    ] {
        let it0 = stats.iterations;
        let r = crate::newton::newton(e, sc, Phase::DcOp, init, limit, gshunt, stats, cyc);
        stats.op_iterations += stats.iterations - it0;
        match r {
            Ok(_) => {
                return Ok(Some(if init == Init::Jct {
                    OpPath::Direct
                } else {
                    OpPath::None
                }));
            }
            Err(crate::newton::NFail::Mismatch) => {
                return Err(SimError::Internal("check mismatch".into()));
            }
            Err(crate::newton::NFail::TooLarge(sz)) => return Err(SimError::LuTooLarge(sz)),
            Err(_) if init == Init::Float => stats.dc_op_fallbacks += 1,
            Err(_) => {}
        }
    }
    Ok(None)
}

fn run_op<E: Engine>(
    p: &Plan,
    e: &mut E,
    sink: &mut dyn RowSink,
    stats: &mut RunStats,
    diag: Diag,
    ws: OpWarm<'_>,
) -> Result<(), SimError> {
    let sc = StepCx {
        run: p.run,
        t: 0.0,
        h: 0.0,
        order: 1,
        method: Method::Trap,
        ag: [0.0; 7],
        delta_old: [0.0; 7],
        minbreak: 0.0,
        src_fact: 1.0,
        src_lt: false,
    };
    e.s2(Phase::DcOp).map_err(SimError::Internal)?;
    let mut cyc = Cycle::new(p.n_unk, p.n_decisions);
    cyc.g7_off = diag.g7_off;
    cyc.ptran_only = diag.ptran_only;
    if let Some(n) = diag.ptran_max_steps {
        cyc.ptran_max_steps = cyc.ptran_max_steps.min(n);
    }
    cyc.src0_only = diag.src0_only;
    if let Some(n) = diag.src0_max_steps {
        cyc.src0_max_steps = cyc.src0_max_steps.min(n);
    }
    let warm = match ws.start {
        Some((x, states)) => {
            let at = op_slots(p).into_iter();
            let kept: Vec<_> = at
                .filter_map(|(k, s)| Some((s, *states.get(&k)?)))
                .collect();
            e.dc_memory(&kept);
            op_continue(p, e, &sc, x, stats, &mut cyc)?
        }
        None => None,
    };
    let found = if let Some(path) = warm {
        Ok(path)
    } else if crate::inspect::holds(&p.circuit, false) {
        crate::op::inspection(e, &sc, p.opts.gshunt)
    } else {
        op_checked(e, &sc, Phase::DcOp, stats, &mut cyc)
    };
    stats.op_path = match found {
        Ok(path) => path,
        Err(err) => {
            // partial statistics of the failed OP (`Sim::last_stats`)
            (stats.loads, stats.solves, stats.lu_fallbacks) = e.work();
            (stats.lu_branch_moved, stats.lu_branch_risk) = e.lu_branch();
            e.diagnostics(&mut stats.diagnostics);
            return Err(crate::heat::why(p, err, false));
        }
    };
    crate::bias::at_op(p, e.x(), stats);
    crate::heat::balance(p, e, &sc, Phase::DcOp, stats, Some(""))?;
    let mut row = vec![0.0; p.saves.len()];
    e.output(&mut row);
    sink.begin("op", &p.columns);
    sink.meta(&p.meta);
    sink.row_flags(
        0.0,
        &row,
        fs_ir::output::RowFlags {
            breakpoint: true,
            ..Default::default()
        },
    );
    sink.end();
    stats.rows = 1;
    if let Some(out) = ws.out {
        let at = op_slots(p).into_iter();
        *out = (
            e.x().to_vec(),
            at.map(|(k, s)| (k, e.state(0)[s])).collect(),
        );
    }
    (stats.loads, stats.solves, stats.lu_fallbacks) = e.work();
    (stats.lu_branch_moved, stats.lu_branch_risk) = e.lu_branch();
    e.diagnostics(&mut stats.diagnostics);
    run_declined(stats)
}

//! The core/device contract.
//!
//! Life cycle: at S1 the planner offers each instance to the registry; the matching
//! [`DeviceKind`] plans groups of instances through [`PlanCx`] (declaring stamp cells, internal
//! unknowns, states, charges, linear capacitances/inductances and decisions) and returns a
//! [`Group`]. The core then calls the group per stage.
//!
//! **Stamp cells.** Every contribution a device can make is a *cell* declared at S1 with its
//! target (matrix entry or RHS row) and class. Devices write values into the class's cell array
//! (`out[cell] = v`); the core folds cells into matrix slots in canonical order (instance order,
//! then declaration order within the instance: declare in schema order!). Cell 0 of every class
//! is the discard cell: contributions to ground return it, so kernels may write unconditionally.
//! Every eval of a class MUST write every cell of that class it declared (no stale values).
//! Exception (wave 3): a T1 ([`Tier::Fast`]) `eval_iter` that reuses an exact-skip
//! result (inputs bitwise equal to its last evaluation under the same step key) may
//! leave that instance's ITER cells and decisions untouched: they still hold the values of its
//! last evaluation, which are exactly the values a re-evaluation would write, because the core
//! keeps the ITER cell array and the decision arrays between iterations and never writes them
//! itself (T0 poisons cells before every eval and never skips). As the ITER cell array of a T1
//! engine lives as long as its groups and only they write it, a T1 group may also leave a cell
//! unwritten whose value it knows equals what it wrote there last, at any later load (addition,
//! A-device output pins whose stamp code is unchanged). States are different:
//! the core does rewrite state0 between loads (S0 := S1 at every transient attempt, the OP's
//! snapshot/restore), so a retried attempt under the same step key can find the recorded inputs
//! in state0 but not the recorded outputs. A hit must therefore either write the states its
//! recorded evaluation wrote (the record keeps them) or only reuse
//! records made since the last [`Group::eval_step`]: the core calls `eval_step` at the start of
//! every attempt (after S0 := S1) and of every OP step (after a restore), so within one
//! `eval_step` state0 changes only by the group's own loads (A-devices: the evaluation epoch
//! test `ltadev_probes::t0_equals_t1_retry`). A group that returns an error must
//! not reuse records of lanes it did not finish (diode/switch: the step key is invalidated).
//!
//! **Signs.** Matrix cells hold G (conductance-like) entries; RHS cells hold source terms of
//! `A x = rhs`, i.e. currents *into* the row's node.
//!
//! **Linear C and L** are not evaluated by devices per step: devices declare them with
//! [`PlanCx::capacitance`] / [`PlanCx::inductance`] / [`PlanCx::mutual`] and the core does the
//! aggregated companion model, history, state update and LTE.
//!
//! **Nonlinear charges** live in core-owned state vectors; devices integrate them with
//! [`integrate`] and declare them with [`PlanCx::charge`] so the core runs LTE on them.
//!
//! **Small-signal contract (`.ac`; M2).** After the operating point
//! the core loads every group once more at the converged solution (DC phase, INITFLOAT) and
//! hands the resulting cells to [`Group::ac_load`] as the small-signal conductances `G`. The
//! group corrects them where LTspice's AC matrix differs from its Newton Jacobian, adds its
//! capacitances (`dQ/dx`, into the same cells it writes `ag0*C` into in the transient) and its
//! AC source excitation; frequency-dependent kinds (Laplace, T-line) add complex cells per
//! frequency in [`Group::ac_freq`]. No new cells are needed: every AC target is a cell the
//! group already declared (declare extra cells at S1 if a kind needs AC-only targets, e.g.
//! as CONST cells it writes 0 in the DC phases). Device current columns in AC come from the
//! instance's own row contributions ([`Group::ac_probe_node`]). A kind that does not implement
//! [`Group::ac_support`] makes `.ac` decks decline (`core:ac:<kind key>`). `.tf` and `.dc`
//! need nothing beyond the DC contract.
//!
//! **Noise contract (`.noise`; M2).** On top of the small-signal
//! contract a group lists its noise current sources: [`Group::noise_names`] declares its
//! output columns once, [`Group::ac_noise`] gives `(column, node a, node b, PSD(f))` once
//! at the operating point (the core evaluates each PSD per frequency); the core weights each PSD with `|z_a - z_b|^2` of the
//! adjoint solution `Y^T z = e_out` and sums. A kind without [`Group::noise_support`] makes
//! `.noise` decks decline (`core:noise:<kind key>`).

use fs_ir::{Circuit, InstId, Method, UnknownId, UnknownKind};

/// Stamp class.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Class {
    /// Constant for the analysis phase.
    Const,
    /// Changes only with the step (time, h, sources, history).
    Step,
    /// Changes per Newton iteration.
    Iter,
}

/// Index into a class's cell array. 0 = discard.
pub type CellId = u32;
pub const DISCARD: CellId = 0;
/// Index into the state vectors.
pub type StateId = u32;
/// Index into the decision arrays (bits and crossing values).
pub type DecisionId = u32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// `.op` / DC sweep point.
    DcOp,
    /// The transient's operating point.
    TranOp,
    Tran,
}

/// Newton initialization mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Init {
    Jct,
    Fix,
    Float,
    /// First iteration of the first transient step.
    Tran,
    /// First iteration of later steps (predictor point).
    Pred,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mode {
    pub phase: Phase,
    pub init: Init,
}

/// Execution tier: `Ref` = T0 per-instance scalar spec functions; `Fast` = T1
/// kernels. Both MUST produce identical bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tier {
    Ref,
    Fast,
}

/// Run-level constants resolved at S2.
#[derive(Clone, Copy, Debug)]
pub struct RunCx {
    pub temp: f64,
    pub tnom: f64,
    pub gmin: f64,
    pub reltol: f64,
    pub abstol: f64,
    pub vntol: f64,
    pub tstep: f64,
    pub tstop: f64,
    /// The `.tran` has `uic`. In the transient's own [`StepCx::run`] (after its OP, from the
    /// t = 0 accept on): the transient started without an OP, by `uic` or because its OP was
    /// skipped.
    pub uic: bool,
    /// Effective `trtol` (given, else LTspice's default).
    /// (device truncation estimates of [`Group::trunc_strict`].)
    pub trtol: f64,
    /// The DC OP of this run is an analysis OP (`.op`, `.ac`, `.noise`): `.ic` and C/L `ic=`
    /// are held in it as in the transient OP (LTspice probe series q6); false with a `.dc` or
    /// `.tf` analysis (a `.dc` sweep never holds them).
    pub op_ic: bool,
    /// `.options fs_dvconv=1` (default off, not a spec): junction convergence
    /// tests also pass when the linearization residual, divided by the device's conductance,
    /// is within the voltage tolerance `reltol*|v| + vntol` (LTspice-like volt form, measured
    /// black-box on a behavioral source).
    pub conv_volt: bool,
    /// The T-line wave LTE and delayed-corner breakpoints are on (`tline`):
    /// set only by the `xtask fsref` reference path (`FASTSPICE_FASTMODE_DIAG` bit 8),
    /// false in every normal run.
    pub wave_lte: bool,
    /// Device bypass tolerance `kappa` (0 = off, the default
    /// unless `.options fs_bypass` sets it): a kind that supports bypass may reuse its last
    /// model evaluation in a FLOAT load when every input moved by at most
    /// `kappa * (reltol * max(|v|, |v_last|) + vntol)` and the DC current change bound passes
    /// the device tolerance (`reltol * |i| + abstol`).
    pub bypass: f64,
    /// The bypass `kappa` of BSIM3 groups: `bypass` when `.options fs_bypass`
    /// is given, else `fs_spec::guards::LTC_BSIM3_BYPASS_KAPPA`.
    pub bypass_bsim3: f64,
    /// The bypass `kappa` of BJT groups: `bypass` when `.options
    /// fs_bypass` is given, else `fs_spec::guards::LTC_BJT_BYPASS_KAPPA`.
    pub bypass_bjt: f64,
    /// The diode's bypass `kappa` (as `bypass_bjt`): `.options
    /// fs_bypass` when given, else `fs_spec::guards::LTC_DIODE_BYPASS_KAPPA`; 0 = off.
    pub bypass_diode: f64,
    /// The bypass `kappa` of MOS1 groups (as
    /// `bypass_bjt`): `.options fs_bypass` when given, else
    /// `fs_spec::guards::LTC_MOS1_BYPASS_KAPPA`; only groups of at least
    /// `fs_spec::guards::BYPASS_MIN_LANES` lanes; 0 = off.
    pub bypass_mos1: f64,
    /// FSSPEC-2 S1 rules of BJT, JFET, MOS2/3, OTA, SAMPLEHOLD, VARISTOR, MODULATOR, DAC5 and
    /// `.machine` (`.options fs_s1lanes=N`): 0 = none of these kinds
    /// has a rule (S1 off for a run with one of them), 1 (the default) = all except the opt-in
    /// kinds, 2 = all (opt-in: MOS2/3, `devlanes::Kernel::S1_LEVEL`).
    pub s1_lanes: u8,
    /// BSIM3 records may be used from iteration 1 of an attempt
    /// (`.options fs_bypass_it1`, default on): a record then can come from an earlier
    /// attempt or step; the same input and current-change tests bound its use. False: from
    /// iteration 2 only (records of the attempt).
    pub bypass_iter1: bool,
    /// `.options fs_fastexp` (default
    /// on): the BSIM3 kernel's voltage-dependent exp/log use `fs_libm::exp_fast` / `log_fast`
    /// (<= 1 ulp from the double-double forms; deterministic and identical on every target).
    /// False (`fs_fastexp=0`): the double-double `exp`/`log`.
    pub fastexp: bool,
    /// Latent lanes (LAT-1; `.options fs_latent=<k>`, 0 = off): BSIM3 wake factor
    /// `k_lat`. A lane whose FLOAT transient load was a bypass stays latent while its raw inputs
    /// stay within `k_lat*(reltol*max(|v|,|v_rec|)+vntol)` of its record and the record's DC
    /// current-change bound holds; a latent load reuses the record (finish at the record once
    /// per step generation, charges and terminal currents first order at v every load).
    /// Needs bypass (`bypass_bsim3 > 0`).
    pub latent_bsim3: f64,
}

impl RunCx {
    /// Are `.ic` and C/L `ic=` held in `phase`? The transient OP without `uic` and the OP of
    /// `.op`/`.ac`/`.noise` ([`RunCx::op_ic`]); never the transient itself or a `.dc` sweep.
    pub fn ic_hold(&self, phase: Phase) -> bool {
        match phase {
            Phase::TranOp => !self.uic,
            Phase::DcOp => self.op_ic,
            Phase::Tran => false,
        }
    }
}

/// The explicit time seen by time functions of a group ([`Group::hold_sources`]): the OP time 0
/// while the pseudo-transient OP holds the sources (a `time` that followed the pseudo
/// time settled the OP at a different source value than the final OP Newton at t = 0), else
/// the time `t` of the point.
#[inline]
pub fn held_time(held: bool, t: f64) -> f64 {
    if held { 0.0 } else { t }
}

/// Step-level values (S3).
#[derive(Clone, Copy, Debug)]
pub struct StepCx {
    pub run: RunCx,
    /// Time of the point being computed.
    pub t: f64,
    pub h: f64,
    pub order: u32,
    pub method: Method,
    /// Integration coefficients ag[0..=order].
    pub ag: [f64; 7],
    /// deltaOld[0] = h, then previous steps.
    pub delta_old: [f64; 7],
    pub minbreak: f64,
    /// Source stepping factor (1 outside source stepping).
    pub src_fact: f64,
    /// LTspice 17.2.4's source scaling (probes
    /// tests/decks/core/srcstep_ctl*, srcstep_rpar*): the voltage sources and the
    /// controlled-source outputs (B/E/F/G/H) are scaled by `src_fact`, the independent current
    /// sources are not. Set by the OP's last method (op.rs 9.) and the study option
    /// `fs_srcscale=1`; false everywhere else: FSSPEC-1's scaling (every independent source
    /// scaled, controlled-source outputs not). Devices read the factors through
    /// [`StepCx::ctl_fact`] and [`StepCx::isrc_fact`].
    pub src_lt: bool,
}

/// `ag[0]` of the charge load of `.hb` ([`StepCx::hb_load`]): a power of two, so scaling is exact.
pub const HB_AG: f64 = 1_267_650_600_228_229_401_496_703_205_376.0; // 2^100

impl StepCx {
    /// One of the two loads per sample of `.hb` (fs-core hb/mod.rs): `h = 1` with `ag[0] = 0`
    /// (currents) or [`HB_AG`] (charges), no history. It is no step of a method and follows no
    /// other point: charges must enter with `ag[0]`, and nothing may be compared with the load
    /// before. (A real step has `ag[0] >= 1 / h`, an operating point `h = 0`.)
    pub fn hb_load(&self) -> bool {
        self.h == 1.0 && (self.ag[0] == 0.0 || self.ag[0] == HB_AG)
    }

    /// The span after `t` in which the core keeps no breakpoint: the table drops entries
    /// within `minbreak`, the step control those within its minimum step; twice that also covers
    /// the rounding of the two tests. `near` of `fs_spec::wave::Waveform::breakpoints_lazy`.
    pub fn bk_near(&self) -> f64 {
        use fs_spec::{fmax, guards};
        2.0 * fmax(
            self.minbreak,
            fmax(guards::G6_HMIN, guards::G6_HMIN_REL * self.t),
        )
    }

    /// A bound that no step of the transient reaches: twice the run's largest step, which is
    /// `1e10 minbreak` (-3). A [`Group::max_step`] above it changes nothing, so a
    /// device need not look farther ahead. +inf without a transient.
    pub fn out_of_reach(&self) -> f64 {
        if self.minbreak > 0.0 {
            2e10 * self.minbreak
        } else {
            f64::INFINITY
        }
    }

    /// The source-stepping factor of the controlled-source outputs (B/E/F/G/H): 1, or
    /// `src_fact` with LTspice's scaling (`src_lt`).
    #[inline]
    pub fn ctl_fact(&self) -> f64 {
        if self.src_lt { self.src_fact } else { 1.0 }
    }

    /// The source-stepping factor of the independent current sources: `src_fact`, or 1 with
    /// LTspice's scaling (`src_lt`).
    #[inline]
    pub fn isrc_fact(&self) -> f64 {
        if self.src_lt { 1.0 } else { self.src_fact }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct IterCx<'a> {
    pub step: &'a StepCx,
    pub mode: Mode,
    /// Newton iteration number, from 1.
    pub iter: u32,
    /// (FSSPEC-2 S1) This load is the iteration-1 acceptance load at
    /// x1: groups with [`Group::lin_check`] report every instance whose linearization residual
    /// against the previous load fails its tolerance in [`IterStatus::lin_fail`] (the residual
    /// rules of [`Group::consistency`], evaluated inside the load). Always false in FSSPEC-1;
    /// it must not change anything else of the load.
    pub lin_check: bool,
}

impl IterCx<'_> {
    /// This load runs the function test: every FLOAT load after the first
    /// load of the Newton attempt (the first one has no linearization of this attempt).
    #[inline]
    pub fn fn_test(&self) -> bool {
        self.mode.init == Init::Float && self.iter >= 2
    }
}

/// State vectors: s0 is the current point (written), hist[k] = state k+1 (read-only).
pub struct States<'a> {
    pub s0: &'a mut [f64],
    pub hist: [&'a [f64]; 3],
}

/// Per-group outcome of an iteration evaluation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IterStatus {
    /// Instances whose limiting fired (NONCON): the iteration cannot converge.
    pub noncon: u32,
    /// Instances failing their own convergence test (CONVFAIL; kept apart for G7).
    pub convfail: u32,
    /// FSSPEC-2 S1 (only with [`IterCx::lin_check`]): instances whose linearization residual
    /// beyond what CONVFAIL/NONCON already test fails. Not a convergence criterion.
    pub lin_fail: u32,
}

/// What a group's NONCON reports ([`Group::noncon_class`]; read only by the limiting cut)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NonconClass {
    /// Device voltage limiting.
    Limit,
    /// Limiting of a device whose hard turn-on LTspice answers with an `h/8` cut (VDMOS).
    CutLimit,
    /// A discrete region flip (a switch changing on/off), not limiting.
    Flip,
}

/// Evaluation error (G1): non-finite value or expression error flag.
#[derive(Clone, Debug, PartialEq)]
pub struct EvalError {
    pub inst: InstId,
    pub what: &'static str,
}

/// A construct the engine does not support; names the feature key.
#[derive(Clone, Debug, PartialEq)]
pub struct Decline {
    pub key: String,
    pub inst: Option<InstId>,
    pub message: String,
}

impl Decline {
    pub fn new(key: impl Into<String>, inst: Option<InstId>, message: impl Into<String>) -> Self {
        Decline {
            key: key.into(),
            inst,
            message: message.into(),
        }
    }
}

/// Decision outputs (G4/G9/section 7): a bit and a crossing value g whose sign change is the
/// event, per declared decision.
pub struct Decisions<'a> {
    pub bits: &'a mut [bool],
    pub cross: &'a mut [f64],
}

/// (no process-wide caches.) Code caches the core owns and
/// lends to device groups through [`PlanCx::caches`]: one set per `Sim`, or one shared by the
/// caller across `Sim`s (`.step` points, a job). Opaque to the core; a kind downcasts the entry
/// it knows (`expr`: the behavioral kind's fs-exprjit cache). No result depends on a cache's
/// content (a hit requires full structural equality; every tier gives the same bits).
#[derive(Clone, Default)]
pub struct DevCaches {
    pub expr: Option<std::sync::Arc<dyn std::any::Any + Send + Sync>>,
}

impl DevCaches {
    /// Fresh, empty caches for the kinds built in (the expression cache with feature `jit`).
    pub fn new() -> DevCaches {
        DevCaches {
            expr: crate::behavioral::new_expr_cache(),
        }
    }
}

impl std::fmt::Debug for DevCaches {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DevCaches")
            .field("expr", &self.expr.is_some())
            .finish()
    }
}

/// Implemented by the core's planner.
pub trait PlanCx {
    fn circuit(&self) -> &Circuit;
    /// Declare a matrix contribution (row, col) of `inst`. Ground → [`DISCARD`].
    fn matrix(&mut self, inst: InstId, row: UnknownId, col: UnknownId, class: Class) -> CellId;
    /// Declare an RHS contribution to `row`. Ground → [`DISCARD`].
    fn rhs(&mut self, inst: InstId, row: UnknownId, class: Class) -> CellId;
    /// Allocate a device-internal unknown (`<instance>#<role>`), appended after IR unknowns.
    fn internal(&mut self, inst: InstId, role: &str, kind: UnknownKind) -> UnknownId;
    /// Allocate `n` consecutive state slots for `inst`.
    fn states(&mut self, inst: InstId, n: u32) -> StateId;
    /// Declare a nonlinear charge (q, i state pair) for LTE.
    fn charge(&mut self, inst: InstId, q: StateId, i: StateId);
    /// The state `q` is a charge that the device integrates without error control. (Both kinds are
    /// formed again when a run goes on from a saved state with other values of the device)
    fn own_charge(&mut self, inst: InstId, q: StateId);
    /// Linear capacitance `c` between a and b (aggregated by the core). `lte = false` excludes it
    /// from LTE regardless of G8 (e.g. A-device slewing capacitor).
    fn capacitance(&mut self, inst: InstId, a: UnknownId, b: UnknownId, c: f64, lte: bool);
    /// Linear inductance on a branch unknown (the device stamps the incidence and Rser itself).
    fn inductance(&mut self, inst: InstId, branch: UnknownId, l: f64);
    /// Mutual inductance between two branch unknowns.
    fn mutual(&mut self, inst: InstId, b1: UnknownId, b2: UnknownId, m: f64);
    /// Declare a decision (discontinuity indicator) of `inst`.
    fn decision(&mut self, inst: InstId) -> DecisionId;
    /// Declare a *crossing-only* decision of `inst`: its bit and crossing value are
    /// kept for event location, but a flip is not by itself an analog discontinuity (e.g. an
    /// A-device input threshold whose flip may not change the output), so G4 SHOULD NOT force an
    /// order-1 restart on it. Default: an ordinary [`PlanCx::decision`].
    fn crossing(&mut self, inst: InstId) -> DecisionId {
        self.decision(inst)
    }
    /// Declare a decision of a behavioral expression (`if`/ternary/`u()`/comparison) of `inst`:
    /// an ordinary [`PlanCx::decision`] for G4 that the core may hold under the G4 rate rule
    /// with its own probation setting (`.options fs_g4probeb`, G4).
    fn behavioral_decision(&mut self, inst: InstId) -> DecisionId {
        self.decision(inst)
    }
    /// Mark decision `d` as one whose flips `.options fs_bloc` locates: its
    /// crossing value is a continuous control and the device can jump there. Default: ignored.
    fn locate(&mut self, d: DecisionId) {
        let _ = d;
    }
    /// Mark input crossing `d` of a part that switches at once (an A-device without `Td`), whose
    /// output state is decision `out`: `.options fs_bloc=2` locates its flips that switch the
    /// output. Default: ignored.
    fn locate_gate(&mut self, d: DecisionId, out: DecisionId) {
        let _ = (d, out);
    }
    /// `.options fs_bloc=2`: the delay (s) of a gate, SCHMITT or flop without `Td`; 0: none, the
    /// output follows the solution being computed.
    fn gate_delay(&self) -> f64 {
        0.0
    }
    /// Declare the sharp-knee decision of an ideal diode (idealdiode SPEC 3, epsilon = 0):
    /// an ordinary [`PlanCx::decision`] for G4 that the G4 rate rule holds without probation
    /// (`.options fs_g4probek=1` keeps probation; G4).
    fn knee_decision(&mut self, inst: InstId) -> DecisionId {
        self.decision(inst)
    }
    /// A part with `.heat`, planned at a temperature that need not be its own in the end.
    fn heated(&self) -> bool {
        false
    }
    /// Declare state slot `s`
    /// of `inst` a *latched memory*: its value at the last evaluation, also one of a rejected
    /// attempt, is the memory the next attempt starts from. The core copies the slot from
    /// state0 into state1 before every retry of a step, so a device that reads its
    /// memory from `st.hist[0]` on the first iteration sees the rejected attempt's last state
    /// (LTspice: a hysteresis switch keeps the state a rejected attempt switched it to, probes
    /// `tests/decks/sw_interrupt`). Default: nothing.
    fn latch(&mut self, _inst: InstId, _s: StateId) {}
    /// Declare CONST cell `cell` of `inst` a
    /// controlled-source output coefficient (the gain of a linear E/F/G/H): during the OP's
    /// source stepping the core multiplies its value by `srcfact`, as LTspice 17.2.4 scales
    /// the outputs of B/E/F/G/H (behavioral sources scale their own stamps, `api::StepCx`).
    /// Incidence entries are not declared. Default: nothing.
    fn src_scaled(&mut self, _inst: InstId, _cell: CellId) {}
    fn run(&self) -> &RunCx;
    /// (MT-1.) The instance count of the grouping-time group this
    /// `plan` call belongs to. The core may plan one group in chunks of consecutive instances
    /// (single-deck multi-threading); a rule that depends on the group's size (e.g.
    /// `fs_spec::guards::BYPASS_MIN_LANES`) MUST use this count, so that results do not depend
    /// on the chunking. Default (no chunking known): `None`, i.e. the `insts` passed to `plan`.
    fn group_insts(&self) -> Option<usize> {
        None
    }
    /// Initial voltage `v(a) - v(b)` of the linear capacitance declared
    /// by `inst` (instance `IC=`). The core uses it when the transient starts with `uic`
    /// to initialize the charge state. Without `uic` the device holds the
    /// capacitor at IC in the transient OP itself (see [`Group::begin_phase`]).
    fn capacitance_ic(&mut self, inst: InstId, ic: f64);
    /// Initial branch current of the inductance declared by `inst`
    /// (instance `ic=`), used with `uic`. Without `uic` the device holds the current in the
    /// transient OP itself.
    fn inductance_ic(&mut self, inst: InstId, ic: f64);
    /// The share `frac` (in `[0, 1]`) of the transient OP's held
    /// branch current deviation `x[br] - ic` that the inductor's flux state starts from when the
    /// transient starts without `uic`: the self term of the flux uses `ic + frac*(x[br] - ic)`
    /// instead of `x[br]` (mutual terms keep `x[br]`). Declared after [`Self::inductance_ic`]
    /// only when the device's OP hold carries a conductance that is not part of the state
    /// current (LTspice's extra `1e-5` S with `Rser = 0`); not declared, the flux starts from
    /// `x[br]`.
    fn inductance_ic_frac(&mut self, inst: InstId, frac: f64);
    /// The code caches of the `Sim` the group is planned for (the core
    /// instantiates the runtime groups per engine and passes its caches here). Default: none (a
    /// kind then uses a private cache of its own).
    fn caches(&self) -> DevCaches {
        DevCaches::default()
    }
}

/// Analysis-phase context given to [`Group::begin_phase`].
#[derive(Clone, Copy, Debug)]
pub struct PhaseCx {
    pub phase: Phase,
    /// Tier for the stage functions without a tier argument (`eval_const`, `eval_step`).
    pub tier: Tier,
    pub run: RunCx,
}

/// the small-signal NOTICE of an expression whose `pwr`/`pwrs`/`**`/`sqrt` has a
/// base of exactly 0 at the OP with an exponent in (0, 1) and a nonzero base tangent, where the
/// composed slope could not be resolved as a limit (`T0::singular_slopes`: divergent, a kink or
/// one-sided domain, too slow, below the resolution floor): the slope through that root is used
/// as 0 (as LTspice 17.2.4 does), so `.ac`/`.noise`/`.tf` results through it can be wrong.
/// Result-neutral.
pub const ZERO_POWER_SLOPE_KEY: &str = "lt:expr:zero-power-slope";
pub const ZERO_POWER_SLOPE_MSG: &str = "NOTICE: small-signal slope used as 0: pwr/pwrs/**/sqrt \
     at a base of exactly 0 with exponent < 1 and no resolvable finite limit of the composed \
     slope (LTspice uses 0 too); the AC result may be wrong";
/// The same situation with the composed slope resolved as a limit (e.g. a flux
/// `pwrs(tanh(pwrs(x,a)),1/a)` has L = 1 at x = 0); LTspice 17.2.4 uses 0 there.
pub const ZERO_POWER_LIMIT_KEY: &str = "lt:expr:zero-power-limit";
pub const ZERO_POWER_LIMIT_MSG: &str = "NOTICE: small-signal slope through pwr/pwrs/**/sqrt at a \
     base of exactly 0 resolved as a limit (LTspice uses 0 there; the AC result differs)";

/// A device diagnostic for the run log (guard firings, chattering, experimental devices).
#[derive(Clone, Debug, PartialEq)]
pub struct Diagnostic {
    pub inst: InstId,
    /// Feature or guard key, e.g. `lt:adev:chatter`.
    pub key: &'static str,
    /// Count of firings (windows, holds, ...) the message refers to.
    pub count: u64,
    pub message: &'static str,
}

/// The OP last resort (fs-core op.rs `last_resort`): what the core asks of a
/// group that owns discrete output decisions (A-device outputs).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FreezeCmd {
    /// Forget held and seen decisions; the tally's `seen` is the number of decisions the group
    /// can freeze (0: the last resort has nothing to do).
    Start,
    /// From now on every OP load holds each decision at its first value since the last
    /// [`FreezeCmd::Check`] (the held value) and records the rule's value (the seen value).
    On,
    /// OP loads use the rule again.
    Off,
    /// Tally the decisions seen since the last check (`changed`: seen value != held value),
    /// then hold the seen values for the next round; `held`: decisions now held.
    Check,
    /// Off, and forget everything.
    End,
}

/// The answer to a [`FreezeCmd`] (summed over the groups by the core).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FreezeTally {
    pub seen: usize,
    pub changed: usize,
    pub held: usize,
    /// After `Check`: a signature of the held decisions (index and value), combined over the groups
    /// in order; equal held sets give equal signatures (op.rs `last_resort` cycle stop).
    pub sig: u64,
}

impl FreezeTally {
    pub fn add(&mut self, o: FreezeTally) {
        self.seen += o.seen;
        self.changed += o.changed;
        self.held += o.held;
        self.sig = (self.sig ^ o.sig).wrapping_mul(0x0000_0100_0000_01b3);
    }
}

/// Device diagnostics that are statistics only (G-A, G-B): no log line; their count summed over
/// the run's instances is the named run counter (`--stats` / `deck.stats.json`, present only when
/// non-zero). Pairs of (diagnostic key, counter name).
pub const STAT_ONLY: [(&str, &str); 5] = [
    ("lt:adev:schmitt-idle", "adev_schmitt_idle"),
    ("lt:adev:logic-idle", "adev_logic_idle"),
    ("lt:adev:OTA:cout-be-steps", "ota_cout_be_steps"),
    ("lt:adev:OTA:cout-be-inst", "ota_cout_be_instances"),
    // ideal-diode limiter loads (the limiting also counts in NONCON)
    ("fs:D:ideal:limit", "id_limit_fires"),
];

/// The run counter a statistics-only device diagnostic goes to ([`STAT_ONLY`]), `None` for a
/// diagnostic that is logged.
pub fn stat_counter(key: &str) -> Option<&'static str> {
    STAT_ONLY.iter().find(|(k, _)| *k == key).map(|&(_, n)| n)
}

/// Device diagnostics that decline the run (a semantics a device finds unmeasured
/// only at run time): the core turns the first one into a decline with that key when the
/// analysis ends (`fs_core::sim::SimError::RunDeclined`, exit 3; no result file is written).
pub const RUN_DECLINE: &[&str] = &[
    // run-time COUNTER `cycles`
    "lt:adev:cycles-changed",
    "lt:adev:cycles-invalid",
    "lt:adev:cycles-uic",
    // PWMLATCH `cycles` above PWM_N_MAX saturated, and the skip count reached it
    "lt:adev:PWMLATCH:cycles-cap",
    // TIMER without maxon past the measured range
    "lt:adev:TIMER:maxon_unmeasured",
    // EXTOSC ic=1 with the oscillator enabled at the OP
    "lt:adev:EXTOSC:ic",
    // PWMLATCH ic=1 without an operating point (uic)
    "lt:adev:PWMLATCH:ic",
    // IBIS: more running edges than the element keeps
    "ibis:edges",
];

/// The first diagnostic in `diags` that declines the run ([`RUN_DECLINE`]).
pub fn run_decline(diags: &[Diagnostic]) -> Option<&Diagnostic> {
    first_in(diags, RUN_DECLINE)
}

/// The first diagnostic in `diags` whose key is one of `keys`.
fn first_in<'a>(diags: &'a [Diagnostic], keys: &[&str]) -> Option<&'a Diagnostic> {
    diags.iter().find(|d| keys.contains(&d.key))
}

#[cfg(test)]
mod run_decline_tests {
    use super::{Diagnostic, first_in};

    /// The first diagnostic with a listed key declines; other keys never do.
    #[test]
    fn first_listed_key_declines() {
        let d = |key: &'static str, inst| Diagnostic {
            inst,
            key,
            count: 1,
            message: "m",
        };
        let diags = [d("lt:adev:chatter", 1), d("x:b", 2), d("x:a", 3)];
        assert_eq!(first_in(&diags, &["x:a", "x:b"]).map(|d| d.inst), Some(2));
        assert_eq!(first_in(&diags, &["x:c"]), None);
        assert_eq!(first_in(&diags, &[]), None);
    }
}

/// The accumulator of [`Group::chunk_sync`] (its layout is the kind's).
pub type ChunkAcc = [u64; 16];

/// One device kind.
pub trait DeviceKind: Sync {
    /// Feature key, e.g. `lt:elem:R`.
    fn key(&self) -> &'static str;
    /// True if this kind implements the instance (by InstKind and model type).
    fn handles(&self, ir: &Circuit, inst: InstId) -> bool;
    /// Instances with equal group keys are planned together (e.g. per expression shape).
    fn group_key(&self, _ir: &Circuit, _inst: InstId) -> u64 {
        0
    }
    /// The instances act on each other inside the group: it must hold all of them.
    fn whole(&self) -> bool {
        false
    }
    /// S1: plan a group. `Ok(None)` when the kind needs no runtime group (purely declarative,
    /// e.g. linear capacitors).
    fn plan(
        &self,
        insts: &[InstId],
        cx: &mut dyn PlanCx,
    ) -> Result<Option<Box<dyn Group>>, Decline>;
}

/// An edge of a behavioral source inside a step ([`Group::edges`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct JumpedEdge {
    pub inst: InstId,
    /// Where the source leaves the level it had and where it reaches the new one, as fractions
    /// of the step.
    pub from: f64,
    pub to: f64,
}

/// A planned group of instances of one kind. Dispatch is per group, never per
/// instance. Default methods do nothing.
pub trait Group: Send {
    /// What this group remembers between two time points (`.tran ... save`). There is no
    /// default: a kind that forgot to answer would lose its memory without a word when a run goes
    /// on from a saved state.
    fn memory(&self) -> crate::memory::Memory;
    /// With [`crate::memory::Memory::Own`]: the memory outside the state slots at the last
    /// committed point, one list of words per instance that has some.
    fn memory_save(&self, _sink: &mut dyn FnMut(InstId, crate::memory::Pack)) {}
    /// Takes back what [`Group::memory_save`] gave for `inst`. Called on a group that has seen
    /// `begin_phase` for the transient's operating point and then for the transient, but no load.
    /// `t`: the time of the saved point; `s0`: the state vector, which holds the saved slots
    /// already (only for a slot that depends on a value of the part, which may have changed).
    fn memory_load(
        &mut self,
        _inst: InstId,
        _t: f64,
        _words: &mut crate::memory::Unpack,
        _s0: &mut [f64],
    ) -> Result<(), String> {
        Err("this kind of part keeps no memory of its own".into())
    }
    /// Called by the core at the start of every analysis phase (DcOp,
    /// TranOp, Tran) **before** that phase's `eval_const`; the core re-folds `A_const` per
    /// phase. CONST cells may differ between phases (capacitor/inductor IC holds exist only in
    /// the transient OP), sources pick their DC-OP vs transient value rule, and `eval_step`
    /// uses `cx.tier`. Default: nothing.
    fn begin_phase(&mut self, _cx: &PhaseCx) {}
    /// (G6.) Transient Def Con "heightened gmin": the core
    /// passes the gmin to use from now on (`gmin * 2^(level+1)` while a Def Con interval is
    /// open, the run's gmin again when it closes). A group that implements it uses this value
    /// wherever it stamps gmin (measured: `SW`, LTspice probe q-dcsw; diode, ideal diode,
    /// MOS1/2/3, BSIM3/4, BJT, JFET, probe `tests/decks/g6/defcon_gmin_dev.net`; not
    /// VDMOS or `W`) and must not reuse cached evaluations across a change. Default: ignored.
    fn defcon_gmin(&mut self, _gmin: f64) {}
    /// From now on without the default inductor damping (`Rpar = L * 1e12`): true when
    /// the group has some; the core then evaluates its CONST cells again. Only for the periods
    /// after a finished `.tran ... steady` that test the result. Default: nothing.
    fn drop_damping(&mut self) -> bool {
        false
    }
    /// (stats only.) The largest `|V|` at `x` across one of this group's gmin stamps
    /// that follow [`Group::defcon_gmin`], each scaled by its multiple of that gmin (the G6 law
    /// notice estimates the heightened shunt current as `boost * vmax`). `None`: the group
    /// stamps the heightened gmin but has no estimate: G6 then keeps the hard level
    /// cap `fs_g6gminlevel` for the whole circuit. Default `Some(0.0)` (no heightened gmin
    /// stamp); implemented by `SW` and the diode, `None` for the other `defcon_gmin` groups.
    fn defcon_gmin_vmax(&self, _x: &[f64]) -> Option<f64> {
        Some(0.0)
    }
    /// The OP of the current phase was found by inspection: x = 0 after a single
    /// S3 evaluation, no Newton solve. Called after that evaluation, before `accept`. Only
    /// reporting may depend on it (a `startup`-ramped I source's OP-row current, source.rs).
    fn op_by_inspection(&mut self) {}
    /// The OP last resort: see [`FreezeCmd`]. Default: no decisions.
    fn op_freeze(&mut self, _cmd: FreezeCmd) -> FreezeTally {
        FreezeTally::default()
    }
    /// Save the state behind [`Group::diagnostics`] (the run counters); [`Group::diag_restore`]
    /// puts it back, so OP attempts the core discards (the last resort's fallback) leave
    /// no trace in the diagnostics. Default: nothing (a group whose OP loads do not count).
    fn diag_save(&mut self) {}
    fn diag_restore(&mut self) {}
    /// Save the group-internal work state that OP loads change outside the engine point and
    /// states (iteration records, exact-skip records and epoch, run-time cycle bookkeeping);
    /// [`Group::work_restore`] puts it back exactly, so OP attempts the core discards (the
    /// last resort's fallback) leave the group as without them. Called once before the
    /// attempts and once after (cold path; one save slot). Unlike `diag_save`, this covers state
    /// later loads read, not the run counters. Default: nothing (a group whose loads keep no
    /// such state).
    fn work_save(&mut self) {}
    fn work_restore(&mut self) {}
    /// Pseudo-transient OP (fs-core op.rs, 6.): `Some(phase)` holds the independent sources at
    /// their values in `phase` (an OP phase) through the transient steps that follow, `None`
    /// releases them. Default: ignored. Every group whose values depend on the explicit time
    /// (independent sources, and the `time` of expressions: B sources, charge/flux
    /// expressions, Laplace, OTA, state machines, Verilog-A `$abstime`) holds it at the OP time
    /// 0 ([`held_time`]); device-internal dynamics (delays, timers, T-lines,
    /// stateful functions) still advance in the pseudo time.
    fn hold_sources(&mut self, _phase: Option<Phase>) {}
    /// S2: write CONST cells.
    fn eval_const(&self, _out: &mut [f64]) {}
    /// S3: write STEP cells (const RHS of sources, history terms of non-aggregated states).
    /// Called at the start of every transient attempt (after S0 := S1, also on a retry at the
    /// same step key) and of every OP Newton run (after a snapshot restore).
    fn eval_step(&mut self, _cx: &StepCx, _st: &mut States, _out: &mut [f64]) {}
    /// S4: write ITER cells at iterate `x` (IR unknown order, x[0] = 0).
    fn eval_iter(
        &mut self,
        _tier: Tier,
        _cx: &IterCx,
        _x: &[f64],
        _st: &mut States,
        _out: &mut [f64],
        _dec: &mut Decisions,
    ) -> Result<IterStatus, EvalError> {
        Ok(IterStatus::default())
    }
    /// (G7 per-device waiver.) Report the instances whose own
    /// convergence test failed (CONVFAIL) in the last [`Group::eval_iter`]: exactly the
    /// instances that call counted in `IterStatus::convfail` (including instances a T1
    /// exact-skip left untouched, whose flags still count), in lane order. Called by the core
    /// only on Newton iterations where G7 may waive device tests (rare); must not allocate.
    /// Every tier MUST report the same instances. Default: none, which means a group with a
    /// CONVFAIL never gets the waiver (the core compares the count with `convfail`).
    fn convfail_insts(&self, _sink: &mut dyn FnMut(InstId)) {}
    /// This group's CONVFAIL is the function
    /// test of a nonlinear source ([`IterCx::fn_test`]): the value at this load's x against the
    /// value the previous load's linearization gives there (which is the value x was solved
    /// with). Read by the core only for a group that reported a CONVFAIL.
    fn fn_test(&self) -> bool {
        false
    }
    /// (diagnostic only.) `(evaluated, total)` lanes of the last
    /// [`Group::eval_iter`]: `total - evaluated` lanes reused their exact-skip record. Read by
    /// the hidden Newton diagnostic after the fast tier's loads; never changes a result.
    /// Default `None`: not instrumented.
    fn eval_lanes(&self) -> Option<(u32, u32)> {
        None
    }
    /// (Addition, FSSPEC-2 hook; ITER-RESEARCH 3 / 8 S1.) Evaluate value,
    /// gradient and states at `x` WITHOUT stamping or writing states, and return whether every
    /// instance passes its linearization-residual test
    /// `|f(u(x1)) - f(u0) - J(u0)·(u(x1) - u0)| <= reltol·max(|f1|, |f0|) + abstol` (vntol for
    /// voltage outputs) against its last load. `None` = no rule for this kind (disables the
    /// lever for the run). FSSPEC-1 results MUST NOT depend on it.
    fn consistency(&mut self, _cx: &IterCx, _x: &[f64], _st: &mut States) -> Option<bool> {
        None
    }
    /// (Addition, FSSPEC-2 S1.) True if this group checks its linearization residual inside
    /// `eval_iter` when [`IterCx::lin_check`] is set: a load at x1 then reports a failing
    /// instance through NONCON, CONVFAIL or [`IterStatus::lin_fail`], so the core needs no
    /// separate [`Group::consistency`] evaluation (the load at x1 is needed anyway: its states
    /// are the accepted point's, or it is the load of iteration 2). Default false: the core
    /// calls [`Group::consistency`] before that load.
    fn lin_check(&self) -> bool {
        false
    }
    /// What this group's NONCON reports. Read only by the transient loop's limiting cut
    /// (`.options fs_limcut`); the Newton treats all classes alike.
    fn noncon_class(&self) -> NonconClass {
        NonconClass::Limit
    }
    /// S5: on every converged attempt, before LTE (state updates, logic commit). Also called
    /// once after the transient's operating point (or the `uic` initialization) with `t = 0`,
    /// `h = 0` and all-zero `ag`.
    fn accept(&mut self, _cx: &StepCx, _x: &[f64], _st: &mut States) {}
    /// S5: the point of the last [`Group::accept`] call was finally accepted (after LTE and
    /// guards), before [`Group::breakpoints`] is asked for the next step. A converged attempt that
    /// is then rejected gets no `commit`; its `accept` effects on `st.s0` die with the rejected
    /// state vector, so only group-owned mirrors need this hook. Also called once after the
    /// transient OP.
    fn commit(&mut self, _cx: &StepCx) {}
    /// Device step limit for the next step; +inf = none.
    fn trunc(&self, _cx: &StepCx, _x: &[f64], _st: &States) -> f64 {
        f64::INFINITY
    }
    /// Device truncation estimate with the
    /// strict acceptance: the point is accepted only if the estimate exceeds
    /// `STRICT_ACCEPT·h` (0.9, LTspice's rule for these limits, measured on A-device slewing
    /// stages), and the next step is at most the estimate. Called after [`Group::accept`] on
    /// every converged attempt that reaches the LTE test, with `cx.order` the order of the
    /// estimate (the core asks again with order 2 after an order-1 point). NaN = G1. +inf = none.
    fn trunc_strict(&self, _cx: &StepCx, _x: &[f64], _st: &States) -> f64 {
        f64::INFINITY
    }
    /// (G5.) The converged candidate is a G5
    /// event: the core then accepts an LTE-limited point only above `0.9·h` (as for G2-G4
    /// events). `st.s0` holds the candidate's states, `st.hist[0]` the last accepted point's.
    /// Asked only when the answer matters (LTE estimate in `(0.5h, 0.9h]`). Default: never.
    fn g5_event(&self, _cx: &StepCx, _x: &[f64], _st: &States) -> bool {
        false
    }
    /// (crossing cut.) The
    /// converged candidate switched an implicit (Td = 0) output on an input crossing inside a
    /// step longer than that device's crossing bracket (a crossing the 5.4 extrapolation did
    /// not predict, e.g. behind a saturated comparator): the core retries it as a Newton
    /// failure (`h/8`, order 1). `st.s0` holds the candidate's states, `st.hist[0]` the last
    /// accepted point's; `cx.h` is the candidate step. Default: never.
    fn xcut_event(&self, _cx: &StepCx, _x: &[f64], _st: &States) -> bool {
        false
    }
    /// Some instance of the group can ever ask
    /// [`Group::xcut_event`] (fixed after setup; the core skips the per-point query when no group
    /// can). Default: never.
    fn xcut_possible(&self) -> bool {
        false
    }
    /// (B-source trip cut) The converged
    /// candidate moved some B `V=`/`I=` or E/G `VALUE=` source's value by more than its
    /// `tripdv` from the last accepted point in a step `cx.h` longer than its `tripdt`: the core
    /// retries it as a Newton failure (`h/8`, order 1). Default: never.
    fn btrip_event(&self, _cx: &StepCx, _x: &[f64], _st: &States) -> bool {
        false
    }
    /// The smallest `tripdt` of the instances
    /// that can ask [`Group::btrip_event`] (fixed after setup): a step `h` at or below it never
    /// cuts, so the core skips the query. Default: +inf (never).
    fn btrip_mindt(&self) -> f64 {
        f64::INFINITY
    }
    /// Some source of the group has a steep function
    /// (`Canon::steep`); from this call on the group keeps the committed inputs of these sources
    /// for [`Group::edges`]. Called once per run before the time loop. Default: none.
    fn edge_arm(&mut self) -> bool {
        false
    }
    /// The edges that the step from the last accepted point to the converged
    /// candidate, `h` later, jumped over, one per source at most. Default: none.
    fn edges(&self, _h: f64, _sink: &mut dyn FnMut(JumpedEdge)) {}
    /// (driven-switch cut)
    /// The output unknowns whose level an instance switches (A-device output pins): fixed after
    /// setup; the core asks [`Group::xdrv_possible`] of every group with them once per run.
    /// Default: none.
    fn xdrv_outputs(&self, _sink: &mut dyn FnMut(UnknownId)) {}
    /// The output unknowns of the instances whose output function
    /// switched at the candidate (`st.s0` vs the last accepted point's `st.hist[0]`; a subset of
    /// [`Group::xdrv_outputs`]). Default: none.
    fn xdrv_flips(&self, _cx: &StepCx, _st: &States, _sink: &mut dyn FnMut(UnknownId)) {}
    /// Some hard (two-state) switch of the group is controlled by
    /// one of `outs` (sorted; fixed after setup). Default: never.
    fn xdrv_possible(&self, _outs: &[UnknownId]) -> bool {
        false
    }
    /// A hard switch controlled by one of `outs` (sorted; the
    /// outputs that switched at the candidate) changed its state at the candidate. Default:
    /// never.
    fn xdrv_switched(&self, _st: &States, _outs: &[UnknownId]) -> bool {
        false
    }
    /// (free hard-switch cut.) Marks the
    /// hard (two-state) switches whose control pins include none of `outs` (every A-device
    /// output, sorted; empty without A-devices) and reports whether the group has one. Called
    /// once per run before the time loop. Default: none.
    fn xhard_mark(&mut self, _outs: &[UnknownId]) -> bool {
        false
    }
    /// A hard switch marked by [`Group::xhard_mark`]
    /// changed its state at the candidate (`st.s0` vs the last accepted point's `st.hist[0]`).
    /// Default: never.
    fn xhard_switched(&self, _st: &States) -> bool {
        false
    }
    /// (`.options fs_xhbe`.) Reports
    /// the on/off state of every hard switch marked by [`Group::xhard_mark`] (a lane is on
    /// while its state is > 0.5); called once per run after the marking, so the per-point
    /// test of an opening (on at `st.hist[0]`, off in `st.s0`) walks only these states
    /// Default: none.
    fn xhard_states(&self, _f: &mut dyn FnMut(StateId)) {}
    /// (`.options fs_xhard=2`.) Before
    /// the step-13 latch of a retry: a hard switch marked by
    /// [`Group::xhard_mark`] takes back the last accepted point's state (`st.s0` := `st.hist[0]`)
    /// so the latch does not carry its flip into the retry. Reports whether a flip was dropped.
    /// Default: none.
    fn xhard_unlatch(&self, _st: &mut States) -> bool {
        false
    }
    /// (`.options fs_swloc`.) Over the
    /// hard switches marked by [`Group::xhard_mark`] that changed state at the candidate
    /// (`st.s0` vs `st.hist[0]`): the smallest fraction `f` in [0, 1] of the step at which the
    /// control voltage, linear between the last accepted solution `xn` and the candidate `x`,
    /// reaches the threshold of the flip (`Vt + Vh` turning on, `Vt - Vh` turning off).
    /// A candidate control that is not past the threshold (the flip moved the control
    /// itself, or a Newton iterate overshot and the hysteresis latched it) does not show the
    /// crossing: the control is then continued from the accepted points, `prev` = the solution
    /// before `xn` and the step's length over the one between them; 1 when that does not reach
    /// the threshold within the step either (nothing to estimate from). Default: none.
    fn xhard_cross(
        &self,
        _st: &States,
        _xn: &[f64],
        _x: &[f64],
        _prev: Option<(&[f64], f64)>,
    ) -> Option<f64> {
        None
    }
    /// Upper bound on the next step after a finally accepted point (called after
    /// [`Group::commit`], before the state rotation: `st.s0` holds the accepted point's states,
    /// `st.hist[0]` the previous point's; `cx` is the accepted step). Unlike [`Group::trunc`] it
    /// never rejects the current point; the core applies `h = min(h, max_step)` where it applies
    /// `maxstep`. +inf = none. (A-device `tripdt`.)
    fn max_step(&self, _cx: &StepCx, _x: &[f64], _st: &States) -> f64 {
        f64::INFINITY
    }
    /// The longest pure delay of the group (s), at the transient's first point:
    /// what goes in shows at a node this much later at the latest. For `.tran ... steady`, which
    /// must not take a circuit for settled while a change is still on its way. Default: none.
    fn longest_delay(&self, _st: &States) -> f64 {
        0.0
    }
    /// (predicted form) Crossing-cut
    /// prediction: called once per finally accepted point right after [`Group::max_step`] (same
    /// arguments; also after the transient OP), only on runs where the crossing cut and its
    /// prediction are on (`fs_xcut`, `fs_xpred`). Returns an upper bound on the next step such
    /// that the candidate is predicted not to trigger [`Group::xcut_event`] (the core applies it
    /// as a `max_step` bound); +inf = none. `&mut`: the group may record the accepted point
    /// for its extrapolation. Default: none.
    fn xpred_step(&mut self, _cx: &StepCx, _x: &[f64], _st: &States) -> f64 {
        f64::INFINITY
    }
    /// (predicted form.) Some instance of the group can ever
    /// return a finite [`Group::xpred_step`] (fixed after setup): the core calls the prediction
    /// only on runs where some group can, so decks without one pay no per-point call
    /// (+0.10 % Ir on an A-device deck). Default: never.
    fn xpred_possible(&self) -> bool {
        false
    }
    /// The finally accepted point `cx.t` lies on a breakpoint (the
    /// core's step-9 test, before new breakpoints are posted; also the transient's
    /// start after its OP). Called after [`Group::commit`], right before
    /// [`Group::breakpoints`]. Default: nothing.
    fn on_breakpoint(&mut self, _cx: &StepCx) {}
    /// The located decisions ([`PlanCx::locate`]) at `x` and time `t`, for a
    /// transient that starts from an operating point found by inspection (no load ran, so
    /// `eval_iter` wrote none): bits and crossing values of every such decision. Called once,
    /// after [`Group::accept`] of that point; reads only. Default: nothing.
    fn start_decisions(&self, _t: f64, _x: &[f64], _dec: &mut Decisions) {}
    /// Post breakpoints at or after `cx.t`.
    fn breakpoints(&mut self, _cx: &StepCx, _sink: &mut dyn FnMut(f64)) {}
    /// Output currents (LTspice saves every device current): declare the current
    /// probes this group reports, once (the core asks at S1 on the planned group), in the order
    /// [`Group::currents`] writes them. `name` is LTspice's probe prefix: `"I"` for the current
    /// of a two-terminal element **into its first terminal** (through the element to the
    /// second: `I(R1)` from n1 to n2, `I(D1)` anode to cathode, `I(I1)` = the source value),
    /// `"Id"`, `"Ig"`, `"Is"`, `"Ib"` for transistor terminal currents (into the terminal).
    /// Elements whose current is a branch unknown (V, L, E, H, B `V=`) declare nothing: the
    /// core reports their branch column. Linear capacitors are reported by the core from the
    /// charge state (their kind needs no runtime group). Default: none. (Interface change:
    /// replaces the per-instance `current(inst, x, st)`.)
    fn current_probes(&self, _sink: &mut dyn FnMut(InstId, &'static str)) {}
    /// Values of the probes declared by [`Group::current_probes`], in that order, at the
    /// accepted point: `x` is the converged solution, `st.s0` its states (after
    /// [`Group::accept`]). Called per output row (and on `.op`); must not allocate. Values come
    /// from the state of the last evaluation (as LTspice reports them) or from `x`; every tier
    /// gives the same bits.
    fn currents(&self, _x: &[f64], _st: &States, _out: &mut [f64]) {}
    /// [`Group::currents`] for a row the core outputs while it has forgotten the loads (the
    /// t = 0 row of a transient whose OP was skipped): a value that `currents` takes
    /// from a cache of the last load is the never-loaded group's here, as at a `uic` start, not
    /// the failed OP's last iterate's. Default: [`Group::currents`] (values from `x` and
    /// `st.s0`; the core zeroes the states before that row).
    fn currents_unloaded(&self, x: &[f64], st: &States, out: &mut [f64]) {
        self.currents(x, st, out)
    }
    /// The core-owned linear capacitors (declared by the probe's instance through
    /// [`PlanCx::capacitance`]) whose current the core adds to probe `k` of
    /// [`Group::current_probes`]: `(ordinal, sign)`, `ordinal` = the position of the capacitor
    /// among the instance's `capacitance` declarations (0-based, declaration order), `sign` =
    /// +1 if the probe's terminal is the capacitor's first node `a` (the current into `a`), -1
    /// if it is `b`. In the time domain the core adds `sign * i` (the capacitor's current
    /// state) to the value [`Group::currents`] wrote; in AC to an [`AcProbe::Cells`] or
    /// [`AcProbe::Row`] probe (a row sum, [`AcProbe::Terminal`], holds them already). MOS
    /// overlap capacitances in `Id`/`Ig`/`Is`/`Ib` (LTspice includes them; devprobe m1_tran).
    /// Called once at S1. Default: none.
    fn probe_caps(&self, _k: usize, _sink: &mut dyn FnMut(u32, f64)) {}
    /// The core forms the time-domain value (`.op`, `.dc`, transient rows) of every probe of
    /// this group from the probe's AC description instead of [`Group::currents`]: the same
    /// terms as in AC ([`AcProbe::Terminal`] row sum or [`AcProbe::Cells`] cells, each with
    /// its [`Group::probe_caps`]), read from the cells of the load that `x` was solved with
    /// and the capacitors' current states. Only `Terminal` and `Cells` probes are allowed
    /// (others give NaN). For stages whose current is exactly their own stamps (the LTspice
    /// A-device output pins). Default false.
    fn probes_from_cells(&self) -> bool {
        false
    }
    /// The t = 0 row of a `uic` transient (LTspice writes an unsolved vector there): write this
    /// group's entries into `x`, which the core has zeroed; [`Group::currents`] then reports
    /// from it. V sources write their t = 0 value into their branch unknown (LTspice's
    /// `I(V1)` column at t = 0 under `uic`); default nothing.
    fn uic_row(&self, _x: &mut [f64]) {}
    /// Report diagnostics (guard firings, chattering) accumulated so far; called by the core at
    /// the end of an analysis for the log. Must not allocate per call in the time loop (devices
    /// keep counters).
    fn diagnostics(&self, _sink: &mut dyn FnMut(&Diagnostic)) {}
    /// (MT-1.) Group-scoped state of a group that the core
    /// planned in chunks ([`PlanCx::group_insts`] above the chunk's instance count). After
    /// every iteration load (`eval_iter` of all groups, every tier, serial at the join) the
    /// core calls `chunk_sync` on each chunk of the original group in instance order with one
    /// accumulator (zeroed per load and group), then `chunk_publish` on each with the final
    /// accumulator (`first`: the chunk holding the group's first instance). A chunked group
    /// uses them so that every result and diagnostic equals the unsplit group's (chunk size
    /// and thread count invariance): `x` is the load's input. Unsplit groups are never called.
    /// Default: nothing.
    fn chunk_sync(&mut self, _x: &[f64], _acc: &mut ChunkAcc) {}
    fn chunk_publish(&mut self, _acc: &ChunkAcc, _first: bool) {}
    /// A final solution point (every written `.op`/`.dc` point, every committed transient point
    /// incl. those before `tstart`): `st.s0` holds the states of its converged load. For
    /// runtime regime diagnostics only (reported by [`Group::diagnostics`]); MUST NOT change
    /// any result, and every tier MUST observe the same thing (exact-skip restores states).
    /// Must not allocate.
    fn observe(&mut self, _st: &States) {}

    // ------------------------------------------------------------ small signal (AC)
    // (M2;. See the module section "Small-signal contract".)

    /// How this group takes part in `.ac`. Default [`AcSupport::No`]: a deck
    /// with `.ac` declines `core:ac:<kind key>` at S1, so a kind without an AC stamp can never
    /// give a silently wrong small-signal result. Every kind MUST implement it.
    fn ac_support(&self) -> AcSupport {
        AcSupport::No
    }
    /// Small-signal load, once per `.ac` run after the operating point. `x` is the converged
    /// OP solution, `st.s0` its states (read only). On entry `ac.g` holds this group's cells of
    /// one more DC load at `x` ([`Phase::DcOp`], [`Init::Float`]: CONST, STEP and ITER cells,
    /// i.e. the Newton Jacobian at the OP); `ac.c`, `ac.src_re`, `ac.src_im` are zero. The group
    ///
    /// - overwrites `ac.g` matrix cells whose small-signal conductance differs from its Newton
    ///   Jacobian (LTspice conventions, e.g. MOS1 drops its drain-source gmin in AC);
    /// - writes the charge Jacobian `dQ/dx` (capacitances in F; flux `dPhi/di` as `-L` in a
    ///   branch row, the transient's `-ag0*L` sign) into `ac.c` at the matrix cells of the
    ///   same targets (the cells it writes `ag0*C` into in the transient);
    /// - writes independent-source AC excitations (`mag*cos(phase)`, `mag*sin(phase)`) into
    ///   `ac.src_re`/`ac.src_im` at its RHS cells (sign as the DC value's RHS).
    ///
    /// The core assembles `Y = G + jw*C` (plus [`Group::ac_freq`]) and the excitation per
    /// frequency; RHS cells of `ac.g` and matrix cells of `ac.src_*` are ignored. Core-owned
    /// linear capacitances/inductances/mutuals are added by the core. The OP-only conductances
    /// (capacitor `C*1e-12`, floating-node shunt, `.ic`/`.nodeset` holds) are not in AC
    /// (LTspice probe `ac_float`). Must not write states.
    fn ac_load(
        &mut self,
        _cx: &AcCx,
        _x: &[f64],
        _st: &mut States,
        _ac: &mut AcStamp,
    ) -> Result<(), EvalError> {
        Ok(())
    }
    /// Frequency-dependent part ([`AcSupport::Frequency`] only), per frequency: complex
    /// contributions at angular frequency `omega` (rad/s) into matrix cells, added to
    /// `G + jw*C` of the same cells. `out` is zero on entry.
    fn ac_freq(&mut self, _cx: &AcCx, _omega: f64, _out: &mut AcFreq) {}
    /// [`Group::ac_freq`], needed only for the instances `of` (by number; empty: all).
    fn ac_freq_of(&mut self, cx: &AcCx, omega: f64, _of: &[bool], out: &mut AcFreq) {
        self.ac_freq(cx, omega, out);
    }
    /// `.tf` (after [`Group::ac_load`]): the rows whose DC small-signal gain is undefined
    /// (a behavioral `idt`'s `1/(j0)`, LTspice's NaN). The core reports every `.tf` output that
    /// depends on such a row as NaN, as LTspice. Default none.
    fn tf_undefined(&self, _sink: &mut dyn FnMut(UnknownId)) {}
    /// How the `k`-th probe of [`Group::current_probes`] is formed in AC (default
    /// [`AcProbe::Terminal`]`(0)`: `I(R1)`, `I(D1)` (anode), `I(I1)`, `Id(M1)` (drain)).
    fn ac_probe(&self, _k: usize) -> AcProbe {
        AcProbe::Terminal(0)
    }
    /// The cells of an [`AcProbe::Cells`] probe `k`: `(class, cell, sign)` of the instance's
    /// own cells whose contributions (`sign * (G + jwC + freq)·x`, minus `sign *` excitation at
    /// RHS cells) sum to the probe's current. Default: none.
    fn ac_probe_cells(&self, _k: usize, _sink: &mut dyn FnMut(Class, CellId, f64)) {}
    /// The small-signal row of an [`AcProbe::Row`] probe `k`, valid after [`Group::ac_load`]:
    /// `(column unknown, g, c)` with the probe's current `sum (g + jw*c) * x[column]` (ground
    /// columns allowed, they contribute nothing). For terminals whose current no row sum or
    /// cell list can separate (two terminals on ground). Default: none.
    fn ac_probe_row(&self, _k: usize, _sink: &mut dyn FnMut(UnknownId, f64, f64)) {}
    /// The frequency-dependent part ([`AcSupport::Frequency`] groups) of an [`AcProbe::Row`]
    /// probe `k` at angular frequency `omega`: `(column unknown, re, im)`, added as
    /// `(re + j*im) * x[column]` to [`Group::ac_probe_row`]'s current (the row's share of
    /// [`Group::ac_freq`]). Default: none.
    fn ac_probe_row_freq(
        &self,
        _k: usize,
        _omega: f64,
        _sink: &mut dyn FnMut(UnknownId, f64, f64),
    ) {
    }
    /// `.dc` sweep: if `inst` is an independent source of this group, use `value`
    /// as its DC value from the next `eval_step` on (all phases) and return true. Only
    /// independent V/I sources implement it.
    fn dc_sweep(&mut self, _inst: InstId, _value: f64) -> bool {
        false
    }
    /// `.dc` sweep running (`on`, set before the first point) or ended (`!on`, also after an
    /// error). The points' Newton runs are `Phase::DcOp` like an `.op`; a group whose `.op`
    /// rule differs inside a source sweep keys on this (OTA `ic=0`: LTspice applies it at
    /// `.op` and ignores it at every `.dc` point). Default: nothing.
    fn dc_sweep_mode(&mut self, _on: bool) {}
    /// A `.dc` point is about to be solved. `prev` is the
    /// accepted solution of the previous point (`None` at the first one), `last` marks the
    /// sweep's last point. For groups with a memory that only accepted points may change
    /// (Verilog-A variables); [`Group::accept`] is not called in a sweep. Default: nothing.
    fn dc_point(&mut self, _cx: &StepCx, _prev: Option<&[f64]>, _last: bool) {}
    /// A point of a `.dc temp` sweep goes on from the one before, whose states
    /// are in `hist[0]`: a memory that a `.dc` sweep keeps counts from here. Default: nothing.
    fn dc_memory(&mut self) {}

    // ------------------------------------------------------------ noise
    // (M2;. See the module section "Noise contract".)

    /// Whether this group takes part in `.noise` (it also needs
    /// [`Group::ac_support`]). Default false: a deck with `.noise` declines
    /// `core:noise:<kind key>` at S1, so a kind whose noise sources nobody wrote down can never
    /// give a silently low noise result. A noiseless kind returns true and declares nothing.
    fn noise_support(&self) -> bool {
        false
    }
    /// The noise columns of this group, once at S1, in order: `(instance, component)`. The
    /// `k`-th declaration is the index `k` of [`Group::ac_noise`]'s sink. Component `""` is
    /// the instance's only column (`V(r1)`); named components (`"rs"`, `"sid"`, `"fid"`) give
    /// `V(d1.rs)`, ... and the core adds the instance total `V(d1)` after them. An instance
    /// without noise declares nothing (LTspice omits it). Declarations of one instance are
    /// consecutive.
    fn noise_names(&self, _sink: &mut dyn FnMut(InstId, &'static str)) {}
    /// The sources of [`Group::ac_noise`] at one instant of a large periodic signal (`.noise ...
    /// hb`), after a load and [`Group::ac_load`] there; the same list at every instant.
    /// A kind with flicker noise names the direction of its current ([`noise::Moving::sign`]).
    fn noise_moving(
        &mut self,
        cx: &AcCx,
        x: &[f64],
        st: &States,
        sink: &mut dyn FnMut(noise::Moving),
    ) {
        self.ac_noise(cx, x, st, &mut |k, a, b, psd| {
            sink(noise::Moving::new(k, a, b, psd));
        });
    }
    /// Noise sources, once per `.noise` analysis after [`Group::ac_load`]: `x` is the converged
    /// OP solution, `st.s0` its states (read only; the same values [`Group::ac_load`] saw). For
    /// each uncorrelated source call `sink(k, a, b, psd)`: one-sided power spectral density
    /// `psd.at(f) >= 0` ([`noise::Psd`], the frequency dependence in the device's own
    /// expression form) of a current injected into the RHS of unknown `a` and taken out of
    /// unknown `b` (0 = ground), in A^2/Hz; on a branch row it is a series voltage source, in
    /// V^2/Hz. `k` indexes [`Group::noise_names`]; several sources may share one `k`. Call
    /// order is part of the result bits (the core sums per column in call order).
    fn ac_noise(
        &mut self,
        _cx: &AcCx,
        _x: &[f64],
        _st: &States,
        _sink: &mut dyn FnMut(u32, UnknownId, UnknownId, noise::Psd),
    ) {
    }
    /// Correlated or frequency-dependent noise ([`AcSupport::Frequency`] groups), per frequency
    /// after [`Group::ac_freq`] at the same frequency. `z[p]` are the adjoint solutions of one or
    /// several outputs (by unknown, ground = 0). `sink(k, c)` adds the densities (V^2/Hz) of all of
    /// a column's sources together, `c_pq = z_p^T <e e^H> z_q^*` with their one-sided correlation
    /// matrix: the correlation `<V_p conj(V_q)>` of the outputs. `c` is the lower triangle row by
    /// row ([`noise::tri`]: `c_00, c_10, c_11, ..`), its diagonal real and >= 0. `k` indexes
    /// [`Group::noise_names`]. Added after the sources of [`Group::ac_noise`]. Default: none.
    /// (several outputs.)
    fn ac_noise_freq(
        &mut self,
        _cx: &AcCx,
        _z: &[&[fs_sparam::C64]],
        _sink: &mut dyn FnMut(u32, &[fs_sparam::C64]),
    ) {
    }
}

/// Noise constants: Boltzmann's constant and the elementary
/// charge as the device models use them (LTspice 17.2.4 probes `tests/decks/noise/nz_r*`: its
/// `4kT/R` fits `k = 1.3806503e-23` to 1e-7, float32 raw), and the Celsius offset.
pub mod noise {
    // literal (a path into the diode module would make every kind depend on it for
    // gate selection); `tests::noise_constants_match_the_diode_model` keeps them equal
    pub const BOLTZ: f64 = 1.3806503e-23;
    /// Place of `(p, q)`, `q <= p`, in a lower triangle stored row by row.
    pub const fn tri(p: usize, q: usize) -> usize {
        p * (p + 1) / 2 + q
    }
    pub const CHARGE: f64 = 1.602176462e-19;
    pub const CTOK: f64 = 273.15;

    /// Thermal noise current PSD `4kT*g` (A^2/Hz) at `temp` (Celsius); 0 at or below 0 K.
    #[inline]
    pub fn thermal(temp: f64, g: f64) -> f64 {
        let t = temp + CTOK;
        if t > 0.0 { 4.0 * BOLTZ * t * g } else { 0.0 }
    }
    /// Shot noise PSD `2q|i|`.
    #[inline]
    pub fn shot(i: f64) -> f64 {
        2.0 * CHARGE * i.abs()
    }

    /// One noise source's one-sided PSD as a function of the frequency `f` (Hz), in the form
    /// the device computes it, so [`Psd::at`] reproduces the device expression bit for bit
    /// (same operations in the same order) while everything independent of `f` is computed
    /// once per `.noise` analysis (S3-b).
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub enum Psd {
        /// Frequency independent (thermal, shot): `psd`.
        White(f64),
        /// SPICE flicker on a current: `num / f` (`num = (m*kf)*|i|^af`).
        OverF(f64),
        /// MOS flicker: `num / (den * f^ef)` (`fs_libm::pow(f, ef)`).
        OverPowF { num: f64, den: f64, ef: f64 },
    }

    /// One source at an instant of a large signal ([`super::Group::noise_moving`]).
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct Moving {
        pub k: u32,
        pub a: super::UnknownId,
        pub b: super::UnknownId,
        pub psd: Psd,
        /// Direction (+1, -1) of the current that modulates the noise: flicker noise is one slow
        /// process times that current, sign included (Coram, McAndrew, Gullapalli, Kundert,
        /// "Flicker noise formulations in compact models", IEEE Trans. CAD 39, 2020). `None`:
        /// not known; white noise does not need it.
        pub sign: Option<f64>,
        /// The PSD of [`super::Group::ac_noise`] where this one is another.
        pub plain: Option<Psd>,
    }

    impl Moving {
        pub fn new(k: u32, a: super::UnknownId, b: super::UnknownId, psd: Psd) -> Moving {
            let sign = matches!(psd, Psd::White(_)).then_some(1.0);
            Moving {
                k,
                a,
                b,
                psd,
                sign,
                plain: None,
            }
        }
    }

    /// Thermal noise `4kT g` of a long channel in its linear region: `(2/3) (1 + a + a^2) / (1 + a)`
    /// of the conductance at `Vds = 0`, `a = 1 - Vds / Vdsat` (van der Ziel, "Noise in Solid State
    /// Devices and Circuits", 1986, ch. 5). `g0`: the model's conductance at `Vds = 0`, `gsat`: its
    /// transconductance where saturation begins. The two are equal in the square law; where a
    /// model has them apart, `4kT g0` holds at `Vds = 0` (equilibrium) and `8/3 kT gsat` at the
    /// other end, as `.noise` has it from there on.
    pub fn channel(a: f64, g0: f64, gsat: f64) -> f64 {
        2.0 / 3.0 * (1.0 + a + a * a) / (1.0 + a) * (a * g0 + (1.0 - a) * gsat)
    }

    impl Psd {
        /// The PSD at `f` Hz.
        #[inline]
        pub fn at(self, f: f64) -> f64 {
            match self {
                Psd::White(v) => v,
                Psd::OverF(num) => num / f,
                Psd::OverPowF { num, den, ef } => num / (den * fs_libm::pow(f, ef)),
            }
        }

        /// Bitwise equality (check mode: the tiers must list the same sources).
        pub fn same_bits(self, o: Psd) -> bool {
            let b = |v: f64, w: f64| v.to_bits() == w.to_bits();
            match (self, o) {
                (Psd::White(x), Psd::White(y)) | (Psd::OverF(x), Psd::OverF(y)) => b(x, y),
                (
                    Psd::OverPowF { num, den, ef },
                    Psd::OverPowF {
                        num: n2,
                        den: d2,
                        ef: e2,
                    },
                ) => b(num, n2) && b(den, d2) && b(ef, e2),
                _ => false,
            }
        }
    }
}

/// An AC current column.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AcProbe {
    /// The current into the element at terminal `t` (index into the instance's terminals):
    /// the core sums the instance's own contributions to that terminal's row, `sum (G + jwC +
    /// freq)·x - excitation` (at a grounded terminal: minus the same sum over the instance's
    /// other terminal rows, i.e. KCL over the element).
    Terminal(usize),
    /// `sign * x[u]` (a branch unknown, e.g. the T-line port currents).
    Unknown(UnknownId, f64),
    /// The sum over the instance's own cells listed by [`Group::ac_probe_cells`]: for terminals
    /// whose node row is shared with another terminal of the instance (BJT substrate tied to
    /// the emitter, JFET gate tied to the source, grounded terminal pairs), where a row sum
    /// cannot separate them. Linear capacitors the core owns for the instance are included only
    /// as listed by [`Group::probe_caps`].
    Cells,
    /// The device's own small-signal row ([`Group::ac_probe_row`]) plus its
    /// [`Group::probe_caps`]: for a terminal whose row is shared or ground.
    Row,
    /// Minus the sum of the instance's other probes of the group (KCL over the element), each
    /// of which must be formable (not `Kcl` or `None`; else NaN): for one terminal that shares
    /// its node when the others can be formed.
    Kcl,
    /// Not available in AC: the column is NaN.
    None,
}

/// How a group takes part in the small-signal analyses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AcSupport {
    /// Not implemented: decks with `.ac` decline `core:ac:<kind key>`.
    No,
    /// `G + jw*C` from [`Group::ac_load`] only.
    Static,
    /// [`Group::ac_load`] plus [`Group::ac_freq`] at every frequency.
    Frequency,
}

/// Small-signal context.
#[derive(Clone, Copy, Debug)]
pub struct AcCx {
    pub run: RunCx,
    /// Tier of the engine (both MUST give identical bits).
    pub tier: Tier,
}

/// [`Class`] index of the per-class arrays of [`AcStamp`] and [`AcFreq`].
#[inline]
pub fn class_index(c: Class) -> usize {
    match c {
        Class::Const => 0,
        Class::Step => 1,
        Class::Iter => 2,
    }
}

/// Cell arrays of [`Group::ac_load`], per [`Class`] (index [`class_index`]), each indexed by
/// the [`CellId`]s the group declared for that class (cell 0 = discard, writable).
pub struct AcStamp<'a> {
    /// Small-signal conductances (prefilled with the DC load at the OP, see `ac_load`).
    pub g: [&'a mut [f64]; 3],
    /// Capacitances `dQ/dx` (zero on entry).
    pub c: [&'a mut [f64]; 3],
    /// AC excitation, real and imaginary part, at RHS cells (zero on entry).
    pub src_re: [&'a mut [f64]; 3],
    pub src_im: [&'a mut [f64]; 3],
}

impl AcStamp<'_> {
    #[inline]
    pub fn g(&mut self, class: Class) -> &mut [f64] {
        self.g[class_index(class)]
    }
    #[inline]
    pub fn c(&mut self, class: Class) -> &mut [f64] {
        self.c[class_index(class)]
    }
    /// Excitation `mag∠phase_deg` at RHS cell `cell` of `class`, times `sign`.
    pub fn source(&mut self, class: Class, cell: CellId, mag: f64, phase_deg: f64, sign: f64) {
        let k = class_index(class);
        let (re, im) = ac_phasor(mag, phase_deg);
        self.src_re[k][cell as usize] = sign * re;
        self.src_im[k][cell as usize] = sign * im;
    }
}

/// `mag * (cos, sin)(phase_deg)` as LTspice applies an `AC mag phase` specification. The
/// angle is converted with `phase * (pi / 180)` (probe `ac_src`: `AC 2 45` gives
/// 1.4142135623730951 on both parts, `AC 1 90` a real part of 6.123233995736766e-17).
pub fn ac_phasor(mag: f64, phase_deg: f64) -> (f64, f64) {
    if phase_deg == 0.0 {
        return (mag, 0.0);
    }
    let a = phase_deg * (std::f64::consts::PI / 180.0);
    (mag * fs_libm::cos(a), mag * fs_libm::sin(a))
}

/// Frequency-dependent cells of [`Group::ac_freq`], per [`Class`] (index [`class_index`]).
pub struct AcFreq<'a> {
    pub re: [&'a mut [f64]; 3],
    pub im: [&'a mut [f64]; 3],
}

/// Integrate a nonlinear charge: writes i0 into `st.s0[i]` from q states and
/// returns (geq, ceq) for capacitance `cap = dq/dv`. Spec function shared by all tiers.
#[inline]
pub fn integrate(cx: &StepCx, st: &mut States, q: StateId, i: StateId, cap: f64) -> (f64, f64) {
    let (q, i) = (q as usize, i as usize);
    let q0 = st.s0[q];
    let ag = &cx.ag;
    let i0 = match (cx.method, cx.order) {
        (Method::Gear, ord) => {
            let mut acc = 0.0;
            for k in (1..=ord as usize).rev() {
                acc += ag[k] * st.hist[k - 1][q];
            }
            acc + ag[0] * q0
        }
        (_, 1) => ag[0] * q0 + ag[1] * st.hist[0][q],
        _ => -st.hist[0][i] * ag[1] + ag[0] * (q0 - st.hist[0][q]),
    };
    st.s0[i] = i0;
    (ag[0] * cap, i0 - ag[0] * q0)
}

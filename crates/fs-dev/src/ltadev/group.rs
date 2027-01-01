//! The A-device group: per-instance SoA tables and state, stamps of the output stages, logic
//! evaluation inside Newton, commit at S5.
//!
//! **State** lives in the core's state vectors (`cx.states`, [`NSTATE`] slots per instance), so
//! the committed state is `hist[0]` (the last accepted point) and every attempt writes its trial
//! state into `s0`. A rejected attempt's `s0` is discarded by the core: rejected steps never
//! commit, by construction. Group-owned mirrors (breakpoints to post, diagnostics) are staged in
//! `accept` and promoted in `commit`.

use crate::api::{FreezeCmd, FreezeTally};
use crate::memory::{Pack, Unpack};
use fs_ir::{InstId, InstKind, Method, UnknownId};

use super::config::{
    CS, Cfg, CmpProg, CycProg, OffProg, OscCfg, StageCfg, TimerCfg, counter_phases, cycles_of,
};
use super::logic::{Activity, Ic, Kind, Logic, Out, Placement, osc, pin};
use crate::api::{
    CellId, Class, DecisionId, Decisions, Diagnostic, EvalError, Group, IterCx, IterStatus, Phase,
    PlanCx, StepCx, Tier,
};

/// State slots per instance.
pub const NSTATE: u32 = 13;
const S_FLAGS: usize = 0; // bit 0 q, bit 1 heading, bit 2 INIT (written by an OP or a commit)
const S_TE: usize = 1; // pending transition time (0 when none)
const S_TYPE: usize = 2; // type state: latch bit, counter n, PFD bits
const S_PREV: usize = 3; // input word at the last accepted point
const S_WFIRE: usize = 4; // chatter window: points with a transition
const S_WPTS: usize = 5; // chatter window: points
const S_CHAT: usize = 6; // chattering windows so far
// the chatter window is copied as one slice
const _: () = assert!(S_WPTS == S_WFIRE + 1 && S_CHAT == S_WFIRE + 2);
const S_U: usize = 7; // 5 slots: input voltages u_k at the accepted point (tripdt; SCHMITT: u in 0;
// PWMLATCH: the set input and the comparator, each minus its threshold)
const S_TSET: usize = 12; // PWMLATCH: time of the last set (spec 15)

const F_Q: u32 = 1;
const F_HEAD: u32 = 2;
const F_INIT: u32 = 4;

/// Chatter window (spec 11): a window of this many accepted points with transitions on more than
/// half of them is counted and reported.
pub const CHATTER_WINDOW: u32 = 64;
/// Implicit-flip branch hold (spec 9): the earliest Newton iteration at which an A B A B cycle of
/// an implicit instance's input word freezes it.
pub const HOLD_MIN_ITER: u32 = 4;
const NO_HOLD: u8 = 0xff;
const NO_DEC: DecisionId = u32::MAX;
/// A slewing pin without the slew-capacitor LTE (spec 6.2.1).
const NO_LTE: u32 = u32::MAX;
/// [`ADevGroup::probe`]: the instance's com current I8, not a pin.
const NO_PIN: u32 = u32::MAX;
/// [`Pin::cap`]: the pin declared no capacitor.
const NO_CAP: u32 = u32::MAX;
/// A slewing pin without the tripdt band (spec 5.4.1).
const NO_BAND: u32 = u32::MAX;
/// Spec 5.4.2: with an implicit tripdt the band bounds the step (by the edge's
/// own Trise or Tfall) only while the output moved over the accepted step at least this
/// fraction of that edge's slew rate `(Vhigh − Vlow)/Trise` (a transition), not while it is
/// settled, held inside the band by its load, or dragged slowly.
const IMPLICIT_BAND_RATE: f64 = 0.1;
/// Spec 5.4.6 (`fs_chainbr`, default on): a chained implicit slewing stage
/// (Td = 0, implicit tripdt, its output read by another implicit instance) brackets its input
/// crossings and bounds its band by this fraction of its edge time. A step of exactly the edge
/// time T across the flip leaves the trapezoidal half swing h/(2T)·(Vhigh − Vlow) at exactly
/// the midpoint, the default Ref of its readers: a reader then decides on rounding noise (one
/// reader of Q and _Q flips at the point, the other a point later). At T/2 the output sits at
/// a quarter swing after the flip step and the readers' own 5.4 brackets time their crossings.
const CHAIN_BRACKET: f64 = 0.5;

#[derive(Clone, Copy, Debug)]
enum PinKind {
    /// Norton: matrix g = 1/R (CONST when Rhigh == Rlow), RHS Vtgt/R.
    Step {
        r_hi: f64,
        r_lo: f64,
        m_iter: bool,
        m: [CellId; 4],
        rhs: [CellId; 2],
    },
    /// Clamped driver: ITER (g or 0, G·Vtgt or the clamp current); CONST shunt.
    Slew {
        g: f64,
        isrc: f64,
        isnk: f64,
        m: [CellId; 4],
        rhs: [CellId; 2],
        gsh_hi: f64,
        gsh_lo: f64,
        /// Shunt cells: CONST when `gsh_hi == gsh_lo` (bitwise), else ITER by target.
        msh_iter: bool,
        msh: [CellId; 4],
        /// Slew-capacitor LTE (spec 6.2.1, both shunts present): first of two state slots
        /// (charge `Cs·(v_o − v_com)`, its current), [`NO_LTE`] when the stage has none.
        lte: u32,
        /// `ADEV_SLEW_LTE_SHUNT·(Rhigh·Isrc + Rlow·Isnk)`, added to the current in vtol.
        lte_xtra: f64,
        /// tripdt slewing band (spec 5.4.1): state slot of `v_o − v_com` at the accepted point,
        /// [`NO_BAND`] without tripdt.
        band: u32,
        /// The band's open interval (10 % and 90 % of the clamped range).
        band_lo: f64,
        band_hi: f64,
        /// Implicit tripdt (spec 5.4.2): the rising and falling edge times (Trise, Tfall) that
        /// gate and size the band bound; `[0, 0]` with a given tripdt (5.4.1 as measured).
        edge_t: [f64; 2],
    },
    /// Current-source stage (spec 6.4): ITER conductance and current of the target state, plus
    /// the rail clamp `(lo, hi)` (conductance `gclamp` = 1/Rclamp) beyond the target's level
    /// when present.
    Norton {
        i_hi: f64,
        g_hi: f64,
        i_lo: f64,
        g_lo: f64,
        clamp: Option<(f64, f64)>,
        gclamp: f64,
        m: [CellId; 4],
        rhs: [CellId; 2],
    },
    /// PHASEDET charge pump (spec 4.6): ITER clamp conductance (cells only with a clamp) and
    /// the pump plus clamp current; CONST shunt `PUMP_GSH`.
    Pump {
        iout: f64,
        gclamp: f64,
        clamp: Option<(f64, f64)>,
        m: [CellId; 4],
        rhs: [CellId; 2],
        msh: [CellId; 4],
    },
}

/// COUNTER phase starts at an iterate (spec 4.5): the Phi2 start `off` and the n5
/// `clkoffset` shift `clk` (both < N; 0 and the constant `off` for other types).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Ph {
    off: u32,
    clk: u32,
}

/// COUNTER n4/n5 (spec 4.5): an ideal current source of `COUNTER_IOUT` from its return
/// node into the pin while its phase is on (ITER right-hand side), and no conductance: the pin
/// is not a DC path, so an unloaded pin is a DC-floating node and gets the 1e-12 S floating-node
/// shunt to ground (LT q10/q22/q31: "Node O4 is floating.", the pin sits at exactly
/// 1e9 V also with com = 1 V or -2 V, and a loaded pin carries exactly 1 mA: 1.0 V on 1k).
#[derive(Clone, Copy, Debug)]
struct IPin {
    k: u32,
    /// The bit of [`ADevGroup::sc_q45`]: 0 = n4, 1 = n5.
    bit: u8,
    rhs: [CellId; 2],
}

#[derive(Clone, Copy, Debug)]
struct Pin {
    /// Owning instance index within the group.
    k: u32,
    inverted: bool,
    o: UnknownId,
    kind: PinKind,
    /// The ordinal of the pin's own capacitor among its instance's `capacitance`
    /// declarations, [`NO_CAP`] without one (`Group::probe_caps`).
    cap: u32,
}

/// Counters reported through [`Group::diagnostics`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counters {
    /// Branch holds engaged (attempt level).
    pub holds: u64,
    /// Holds released because the held word stayed inconsistent with the iterate.
    pub hold_releases: u64,
    /// Accepted points at which an implicit instance committed its stamped word instead of
    /// the word of the converged solution (bound: instances x points).
    pub stamp_commits: u64,
}

pub struct ADevGroup {
    n: usize,
    inst: Vec<InstId>,
    logic: Vec<Logic>,
    /// Input pins actually read (mask without forced bits).
    read: Vec<u8>,
    force: Vec<u8>,
    inp: Vec<[UnknownId; 5]>,
    neg: Vec<UnknownId>,
    com: Vec<UnknownId>,
    thr: Vec<f64>,
    thr_lo: Vec<f64>,
    minon: Vec<f64>,
    /// PWMLATCH `minoff` (spec 15.2 item 5), 0 for other types.
    minoff: Vec<f64>,
    /// PWMLATCH: the committed state carries `PWM_HIT` (staged at accept, set at commit).
    staged_mhit: Vec<bool>,
    mhit: Vec<bool>,
    /// PWMLATCH (spec 15.2 item 3): `cycles` saturated to `PWM_N_MAX` ([`Cfg::pwm_cap`]).
    pcap: Vec<bool>,
    /// Sticky: a saturated PWMLATCH skipped `PWM_N_MAX` breaks in a row (run decline).
    staged_mcap: Vec<bool>,
    mcap: Vec<bool>,
    /// PWMLATCH with an unmeasured clock source (spec 15.10 item 4, `Cfg::clk_unm`).
    clk_unm: Vec<bool>,
    /// Some instance has `clk_unm` (a cost measure only: without one the
    /// `cskip` marks stay false, so accept and commit skip them).
    any_clk_unm: bool,
    /// Such a latch skipped a falling-`S` break (sticky; staged at accept, set at commit).
    staged_cskip: Vec<bool>,
    cskip: Vec<bool>,
    td: Vec<f64>,
    /// `Hot::late`.
    late: Vec<bool>,
    /// Spec 4.3: D read from n6's extrapolated trajectory ([`ADevGroup::pred_word`]).
    dpred: Vec<bool>,
    /// Some instance has `dpred` (plain groups skip [`ADevGroup::pred_word_slow`]).
    any_dpred: bool,
    tripdt: Vec<f64>,
    /// The tripdt is the implicit one (spec 5.4, 5.4.2).
    tripdt_implicit: Vec<bool>,
    /// Spec 5.4.1: the given tripdt that steps the band (0: `tripdt`; see `Cfg::band_dt`).
    band_dt: Vec<f64>,
    /// Spec 5.4.3: the instances that may ask for a crossing cut (given tripdt, Td = 0, not
    /// EXTOSC/TIMER/PHASEDET).
    xcut_ix: Vec<usize>,
    /// Spec 5.4.4: the instances whose output pins may drive a driven-switch cut (Td = 0, not
    /// EXTOSC/TIMER/PHASEDET).
    xdrv_ok: Vec<bool>,
    ic: Vec<Ic>,
    dl0: Vec<bool>,
    vhigh: Vec<f64>,
    vlow: Vec<f64>,
    st: Vec<u32>,
    dec_in: Vec<[DecisionId; 6]>,
    dec_out: Vec<DecisionId>,
    pins: Vec<Pin>,
    /// COUNTER n4/n5 current outputs (spec 4.5).
    ipins: Vec<IPin>,
    /// Current probes (`Group::current_probes`): (instance index, pin index into
    /// `pins`, or [`NO_PIN`] for the com current I8), per instance I8, I7, I6 as LTspice.
    probe: Vec<(u32, u32)>,
    placement: Placement,
    /// Per instance: the per-attempt scratch the iteration loop reads first ([`Sk`]).
    sk: Vec<Sk>,
    /// Stamped targets of this iteration: n7 (q) and n6 (complement of q, or COUNTER's Phi2).
    sc_q7: Vec<bool>,
    sc_q6: Vec<bool>,
    /// COUNTER: the stamped n4 (bit 0) and n5 (bit 1) current states; 0 for other types.
    sc_q45: Vec<u8>,
    /// COUNTER `pseudo` (spec 4.5): `Cfg::pseudo`, and the draw `j` its n5 shows.
    pseudo: Vec<Option<(u32, f64)>>,
    sc_j: Vec<u32>,
    /// COUNTER (spec 4.5): the run-time `offset` program (`offset=V(x)`); `None`: `logic.off`.
    /// Such an instance takes no exact or quiet skip (the trial is no longer a function of the
    /// input word alone).
    off_prog: Vec<Option<OffProg>>,
    /// COUNTER (spec 4.5): the `clkoffset` program (n5 shift); `None`: no shift.
    /// Such an instance takes no skip either (counted in `any_off`).
    clk_prog: Vec<Option<OffProg>>,
    /// Some instance has an `off_prog` (plain groups read `logic.off` directly).
    any_off: bool,
    /// COUNTER (spec 4.5): the run-time `cycles` program; `None`: the constant
    /// `logic.cycles`. [`Self::cyc_ix`] lists the instances that have one.
    cyc_prog: Vec<Option<CycProg>>,
    cyc_ix: Vec<u32>,
    /// PWMLATCH (spec 15.3): the comparator's slope/verr terms; `None`: the pin sum alone.
    cmp_prog: Vec<Option<CmpProg>>,
    /// Some instance has a `cmp_prog`.
    any_cmp: bool,
    /// Per instance with a run-time `cycles`: the state slot of the cycles value at the
    /// accepted point (spec 4.5, the half-integer level bracket of [`Group::max_step`]);
    /// [`NO_CYC_SLOT`] otherwise (constant-N COUNTERs allocate no slot).
    cyc_slot: Vec<u32>,
    /// The transient phase: N still follows the iterate, the run declines apply.
    cyc_frozen: bool,
    /// An operating-point load evaluated N since the last operating-point phase began.
    cyc_seen_op: bool,
    /// Per instance: the last evaluated N was invalid ([`super::config::cycles_of`]).
    cyc_last_bad: Vec<bool>,
    /// Per instance: the run declines ([`CYC_OK`], [`CYC_CHANGED`], [`CYC_INVALID`],
    /// [`CYC_NO_OP`]); the first reason sticks.
    cyc_fail: Vec<u8>,
    /// TIMER n6 ramp target of this iteration (spec 17.2): `Some` inside an on-phase, where it
    /// replaces the n6 level; `None` otherwise and for other types.
    sc_vr: Vec<Option<f64>>,
    /// PHASEDET pump direction of this iteration: UP − DN while enabled (spec 4.6).
    sc_dir: Vec<i8>,
    sc_hold_at: Vec<u32>,
    /// Per pin: the piece the last load stamped (slewing pins: 0 linear, 1 source clamp, 2 sink
    /// clamp; FSSPEC-2 consistency).
    sc_piece: Vec<u8>,
    last_op: bool,
    /// `.dc` after its first point: a SCHMITT inside its band keeps the state of the point before
    /// (`hist[0]`). Ends when a transient phase writes the history.
    dc_mem: bool,
    // mirrors: staged in accept, promoted in commit
    staged_te: Vec<f64>,
    staged_chat: Vec<u32>,
    /// TIMER without maxon (spec 17.3): an on-phase longer than the probed bound was accepted
    /// (sticky; reported as the run decline `lt:adev:TIMER:maxon_unmeasured`).
    staged_tmr_long: Vec<bool>,
    tmr_long: Vec<bool>,
    /// EXTOSC `ic=1` (spec 16.6): an accepted OP state seen in this phase / no
    /// OP before the transient (uic; sticky; reported as the run decline `lt:adev:EXTOSC:ic`).
    ic1_seen: Vec<bool>,
    ic1_bad: Vec<bool>,
    te_committed: Vec<f64>,
    to_post: Vec<bool>,
    chat: Vec<u32>,
    counters: Counters,
    frz: Freeze,
    /// `Group::work_save` slot (last-resort fallback; cold path, `None` otherwise).
    work_saved: Option<Box<Work>>,
    /// Spec 5.4/5.4.2 implicit tripdt: accepted points after which an implicit crossing
    /// bracket (`.0`) or an implicit band bound (`.1`) limited the next step (diagnostics).
    implicit_fired: std::cell::Cell<(u64, u64)>,
    /// Spec 5.4.6 (`fs_chainbr`): per instance, a chained implicit slewing stage (its crossing
    /// bracket and band bound use [`CHAIN_BRACKET`] of the edge time).
    chain: Vec<bool>,
    /// Spec 5.4.6: points whose next step a chained bound below the plain one limited.
    chain_fired: std::cell::Cell<u64>,
    /// Per instance: the last transient trial ([`TrialMemo`]).
    memo: Vec<TrialMemo>,
    /// Per instance: the hot constants ([`Hot`]).
    hot: Vec<Hot>,
    /// T1 exact-skip (a cost measure only; api.rs exception): the evaluation
    /// epoch. Advanced by every event after which the states or the step may differ from the
    /// last load (a new step key `(t, h, OP)`, `eval_step`, `begin_phase`, `accept`, a T0 load),
    /// so within one epoch the committed states, the step and the phase are those of the last
    /// load. [`ADevGroup::eval_iter`] skips an instance whose last full evaluation lies in the
    /// current epoch and whose evaluation would write exactly what it wrote then.
    epoch: u64,
    /// The step key `(t, h, OP)` of the last load.
    ep_key: [u64; 3],
    /// Per pin (T1 only): the stamp code its ITER cells hold ([`NO_STAMP`]: unknown); slewing
    /// pins `high | piece << 1`, step pins `high`. The core never writes a T1 engine's ITER
    /// cells (api.rs), so an equal code needs no rewrite.
    sc_cells: Vec<u8>,
    /// EXTOSC analog parts (spec 16), in instance order.
    osc: Vec<Osc>,
    /// Per instance: its index in `osc` ([`NO_OSC`]: not an EXTOSC).
    osc_ix: Vec<u32>,
    /// Per instance: EXTOSC, the committed type state of this step (ramp mode, spec 16.3).
    sc_s: Vec<u32>,
    /// Per instance: TIMER constants (spec 17); `None` for other types.
    tmr: Vec<Option<TimerCfg>>,
    /// Spec 5.4.5 ring damping: the (reader instance, source pin) pairs, a
    /// slewing pin of another instance driving a node the reader reads (static).
    ring: Vec<(u32, u32)>,
    /// Per pair: the source stage's linear-region rate `a = (G + max shunt)/Cs` (1/s).
    ring_a: Vec<f64>,
    /// Per instance (only with pairs): its pairs are `ring[ring_ix[k]..ring_ix[k + 1]]` (the
    /// pairs are built in reader order).
    ring_ix: Vec<u32>,
    /// Per pair: the source pin voltage (minus com) at the reader's last three firing points
    /// (`[v_n, v_{n−1}, v_{n−2}]`), committed and staged. The rule reads them only when the
    /// reader fired at each of the last RING_FLIPS accepted points, where these are the
    /// voltages of the last three accepted points (cost).
    ring_v: Vec<[f64; 3]>,
    staged_ring_v: Vec<[f64; 3]>,
    /// Per instance (only with pairs): the output fired at the last accepted points (bit 0: the
    /// last one), committed and staged.
    ring_fl: Vec<u8>,
    staged_ring_fl: Vec<u8>,
    /// The readers with pairs whose output fired at the staged point (reader order), and the
    /// committed ones among them that fired at each of the last RING_FLIPS points (the only
    /// readers the rule can bound; reader order). Cost only.
    staged_ring_fired: Vec<u32>,
    ring_armed: Vec<u32>,
    /// Accepted points whose next step the ring damping bounded (diagnostics).
    ring_fired: std::cell::Cell<u64>,
    /// G-A (diagnostics only): the SCHMITT instances, and per SCHMITT the range
    /// `[min, max]` of its differential input over the accepted transient points (committed and
    /// staged; `[INF, -INF]` before the first one).
    sch_ix: Vec<u32>,
    sch_range: Vec<[f64; 2]>,
    staged_sch_range: Vec<[f64; 2]>,
    /// Chatter warning (diagnostics only): per instance, its output or inverted output is
    /// a control node of a voltage-controlled switch or a linear controlled source (E, G).
    drives_ctl: Vec<bool>,
    /// G-B (diagnostics only): per instance the input word at the last accepted point
    /// (`GB_NONE` before the first one) and the flags `GB_IN` (the word changed between two
    /// accepted transient points) and `GB_OUT` (the output fired at an accepted transient point)
    /// since the transient's OP (committed and staged).
    gb_w: Vec<u16>,
    staged_gb_w: Vec<u16>,
    gb_fl: Vec<u8>,
    staged_gb_fl: Vec<u8>,
    /// (cost only): per instance its accept features (`FT_*`), constant after `plan`.
    feat: Vec<u8>,
    /// (cost only): the instances `max_step` bounds (tripdt > 0, EXTOSC, or
    /// [`ADevGroup::interp_te`]), in instance order; the others add nothing to the bound.
    ms_ix: Vec<u32>,
    /// (cost only): the TIMER instances with an n2 pin, in instance order; `max_step`
    /// lands their moved wait ends. Empty in decks without one, so those run the pre-
    /// `max_step` loop.
    n2_ix: Vec<u32>,
    /// (cost only): the slewing pins with a band slot (spec 5.4.1) and with an LTE slot
    /// (spec 6.2.1), in pin order.
    band_pins: Vec<u32>,
    lte_pins: Vec<u32>,
}

/// feature: accept reads the input voltages (tripdt > 0, interp_te, EXTOSC, TIMER n2).
const FT_U: u8 = 1;
/// feature: a PWMLATCH.
const FT_PWM: u8 = 2;

/// G-B: no input word recorded yet (input words are `u8`).
const GB_NONE: u16 = 0x100;
/// G-B: the input word changed between two accepted transient points.
const GB_IN: u8 = 1;
/// G-B: the output fired at an accepted transient point.
const GB_OUT: u8 = 2;

/// Spec 5.4.5: the reader's output fired at each of this many consecutive accepted points.
const RING_FLIPS: u32 = 3;

const NO_OSC: u32 = u32::MAX;

/// [`ADevGroup::cyc_fail`] codes (spec 4.5).
const CYC_OK: u8 = 0;
const CYC_CHANGED: u8 = 1;
/// [`Group::cyc_slot`] of an instance without a run-time `cycles`.
const NO_CYC_SLOT: u32 = u32::MAX;
/// Spec 4.5 [I]: the floor of the half-integer `cycles` level bracket when the
/// instance has no tripdt (LTspice switched 0.1 ns after a sharp N step, counter_vcycles).
const CYC_BRACKET: f64 = 1e-10;

/// Spec 4.5: the step bound that brackets the next half-integer level of a run-time
/// COUNTER `cycles` value (where `round(v)`, halves away from zero, changes), extrapolated
/// linearly from `v0` (previous accepted point) to `v1` (this one) over `h`: `max(d/2, tol)`
/// with `d` the time to that level, as the input bracket of spec 5.4 does; +inf when flat.
fn cyc_bracket(v1: f64, v0: f64, h: f64, tol: f64) -> f64 {
    let slope = (v1 - v0) / h;
    if !(slope.is_finite() && v1.is_finite()) || slope == 0.0 || h <= 0.0 {
        return f64::INFINITY;
    }
    let level = if slope > 0.0 {
        (v1 + 0.5).floor() + 0.5
    } else {
        let l = (v1 - 0.5).ceil() - 0.5;
        if v1 - l >= 1.0 { l + 1.0 } else { l }
    };
    let d = (level - v1) / slope;
    if d.is_finite() {
        fs_spec::fmax(0.5 * d, tol)
    } else {
        f64::INFINITY
    }
}
const CYC_INVALID: u8 = 2;
const CYC_NO_OP: u8 = 3;

/// Debug builds: cross-epoch quiet skips taken (read by tests and by
/// `FS_ADEVACT_STATS=1` at group drop).
#[cfg(debug_assertions)]
pub static QUIET_SKIPS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[cfg(debug_assertions)]
impl Drop for ADevGroup {
    fn drop(&mut self) {
        if std::env::var_os("FS_ADEVACT_STATS").is_some() {
            eprintln!(
                "ADEVACT quiet_skips={}",
                QUIET_SKIPS.load(std::sync::atomic::Ordering::Relaxed)
            );
        }
    }
}

/// One EXTOSC's analog part (spec 16): the n1 current `F(u1, u2, u3)` from com into n1 with its
/// Jacobian (ITER), the n1 shunt and the n2 Thevenin source (CONST).
#[derive(Clone, Debug)]
struct Osc {
    k: u32,
    cfg: OscCfg,
    n1: UnknownId,
    vhi: f64,
    vlo: f64,
    /// Rows n1, com by columns n1, n2, n3, com.
    m: [CellId; 8],
    rhs: [CellId; 2],
    /// CONST: n1 shunt quad, n2 Thevenin quad and its RHS (n2, com).
    gsh: [CellId; 4],
    rt: [CellId; 4],
    rt_rhs: [CellId; 2],
    /// Piece code of the last stamp (FSSPEC-2 lin check).
    piece: u32,
}

/// Per-instance scratch of the iteration loop (implicit-flip guard and T1 exact-skip), kept
/// together so the skip test reads one record (layout only).
#[derive(Clone, Copy)]
struct Sk {
    /// The epoch of the last full evaluation (0: none; [`ADevGroup::epoch`]).
    ev_at: u64,
    /// Raw input word of the last iteration.
    bits: u8,
    /// Raw input words two and three iterations back.
    w2: u8,
    w3: u8,
    /// Held word ([`NO_HOLD`]: none).
    hold: u8,
    /// Stamped target code `q | n6 << 1` of the last iteration (NONCON).
    c1: u8,
    /// Quiet record (a cost measure only): the last full evaluation was a
    /// transient one that stamped the trial of its raw word `bits` (no hold), that trial came
    /// from a quiet [`TrialMemo`] of a committed (`init`) state, and the instance is no EXTOSC.
    /// Then [`Sk::mgen`] names that memo entry ([`ADevGroup::eval_iter`] cross-epoch skip).
    qs: bool,
    /// [`TrialMemo::mgen`] of the memo entry the last full evaluation used.
    mgen: u16,
}

/// [`ADevGroup::sc_cells`]: the pin's cells hold no known stamp.
const NO_STAMP: u8 = 0xff;

/// Per instance: copies of the plan-time constants the Newton load reads, in one record
/// (a cost measure only: one bounds check and one cache line per instance in the hot
/// path instead of one per SoA table). Filled at the end of [`ADevGroup::plan`] from the tables,
/// which stay the source for everything else.
#[derive(Clone, Copy, Debug)]
struct Hot {
    thr: f64,
    thr_lo: f64,
    inp: [UnknownId; 5],
    dec_in: [DecisionId; 6],
    com: UnknownId,
    neg: UnknownId,
    /// First state slot.
    st: u32,
    dec_out: DecisionId,
    kind: Kind,
    read: u8,
    force: u8,
    /// Td == 0 (implicit outside the OP).
    td0: bool,
    /// Its `Td` is `PlanCx::gate_delay`: the output decision is the state it goes to.
    late: bool,
}

/// Committed (or trial) logic state of one instance.
#[derive(Clone, Copy, Debug, PartialEq)]
struct LState {
    out: Out,
    s: u32,
    prev: u8,
    init: bool,
    /// PWMLATCH: time of the last set (0 for other types).
    tset: f64,
}

/// Spec 5.4: the pins of `q` (input `r` at `now[u + r]`, `before[u + r]`) whose
/// extrapolated crossing of `th` lies at exactly `d` (> 0, finite), i.e.
/// `(th - r1) / ((r1 - r0) / h) == d` with a nonzero slope. Out of line (a cost
/// measure only: inlined it slowed the per-pin loop of `trip_limit` on every deck, Ir
/// up to +1.5 % on decks it never fires on). A pin whose input does not move towards `th`
/// (`th - r1` and `r1 - r0` not both > 0 or both < 0; `h` > 0) has a quotient <= 0 or NaN,
/// never `d`, so it skips the divisions: the same pins as the plain test.
#[inline(never)]
fn same_time_pins(mut q: u8, u: usize, h: f64, th: f64, d: f64, now: &[f64], before: &[f64]) -> u8 {
    let mut x = 0;
    while q != 0 {
        let r = q.trailing_zeros() as usize;
        q &= q - 1;
        let (r1, r0) = (now[u + r], before[u + r]);
        let (a, dr) = (th - r1, r1 - r0);
        if !((a > 0.0 && dr > 0.0) || (a < 0.0 && dr < 0.0)) {
            continue;
        }
        let sr = dr / h;
        if sr != 0.0 && a / sr == d {
            x |= 1 << r;
        }
    }
    x
}

fn rd(v: &[f64], i: usize) -> u32 {
    v[i] as u32
}

/// The committed-state slots a transient trial reads from `hist[0]` (spec 8; [`ADevGroup::load`]).
const MEMO_SLOTS: [usize; 5] = [S_FLAGS, S_TE, S_TYPE, S_PREV, S_TSET];

/// Exact memo of one instance's transient trial (a cost measure only): the trial
/// `advance(committed(hist0, w), w, t, h)` is a pure function of the committed-state slots
/// [`MEMO_SLOTS`] of `hist[0]`, the input word `w` and the point `(t, h)` (every other input is a
/// plan-time constant of the instance). The key holds all of them bitwise, so a hit returns
/// exactly what the evaluation would compute; nothing about the engine's call order is assumed.
///
/// A *quiet* entry also hits at any other point `(t, h)`: the committed state
/// has no pending transition and its advance to `w` changes nothing (`trial == committed`, no
/// activity), and the type is not PWMLATCH (whose blanking reads `t`). Then `(t, h)` cannot
/// matter: [`Out::step`] fires only a pending transition (`due` needs `pending`), the logic
/// result `f` equals the heading (else the heading would have moved), so nothing is scheduled
/// or cancelled at any `t`, and `te` stays 0 (no pending transition); the logic (`next`) and the
/// committed state read no time. The skipped evaluation would return the same states bitwise.
#[derive(Clone, Copy)]
struct TrialMemo {
    /// `MEMO_SLOTS` of `hist[0]`, a TIMER's V(n2) slot (else 0), then `t` and `h`, as bits.
    key: [u64; 8],
    w: u8,
    valid: bool,
    /// The entry holds for every `(t, h)` (see above).
    quiet: bool,
    committed: LState,
    trial: LState,
    act: Activity,
    /// Generation: advanced (wrapping) at every rewrite of the entry, so an
    /// equal generation means the entry is the one a [`Sk::mgen`] recorded. A wrap to an equal
    /// value needs 65536 rewrites between two full evaluations of the instance; every rewrite
    /// (a miss) is followed by a full evaluation at the instance's next load (the skip needs
    /// an equal generation), so between two of them lie at most the `stepped` calls of one
    /// attempt (three per load, `consistency`, `accept`; bounded by the iteration limit).
    mgen: u16,
}

impl TrialMemo {
    const EMPTY: TrialMemo = TrialMemo {
        mgen: 0,
        key: [0; 8],
        w: 0,
        valid: false,
        quiet: false,
        committed: LState {
            out: Out {
                q: false,
                heading: false,
                te: 0.0,
            },
            s: 0,
            prev: 0,
            init: false,
            tset: 0.0,
        },
        trial: LState {
            out: Out {
                q: false,
                heading: false,
                te: 0.0,
            },
            s: 0,
            prev: 0,
            init: false,
            tset: 0.0,
        },
        act: Activity {
            fired: false,
            cancelled: false,
            scheduled: false,
        },
    };
}

impl ADevGroup {
    /// S1: declare unknowns, cells, states and decisions for `cfgs` (canonical order).
    pub fn plan(
        cfgs: Vec<Cfg>,
        placement: Placement,
        chainbr: bool,
        cx: &mut dyn PlanCx,
    ) -> ADevGroup {
        let n = cfgs.len();
        let mut g = ADevGroup {
            n,
            inst: Vec::with_capacity(n),
            logic: Vec::with_capacity(n),
            read: Vec::with_capacity(n),
            force: Vec::with_capacity(n),
            inp: Vec::with_capacity(n),
            neg: Vec::with_capacity(n),
            com: Vec::with_capacity(n),
            thr: Vec::with_capacity(n),
            thr_lo: Vec::with_capacity(n),
            minon: Vec::with_capacity(n),
            minoff: Vec::with_capacity(n),
            staged_mhit: vec![false; n],
            mhit: vec![false; n],
            pcap: Vec::with_capacity(n),
            staged_mcap: vec![false; n],
            mcap: vec![false; n],
            clk_unm: Vec::with_capacity(n),
            any_clk_unm: false,
            staged_cskip: vec![false; n],
            cskip: vec![false; n],
            td: Vec::with_capacity(n),
            late: Vec::with_capacity(n),
            dpred: Vec::with_capacity(n),
            any_dpred: false,
            tripdt: Vec::with_capacity(n),
            tripdt_implicit: Vec::with_capacity(n),
            band_dt: Vec::with_capacity(n),
            xcut_ix: Vec::new(),
            xdrv_ok: Vec::new(),
            ic: Vec::with_capacity(n),
            dl0: Vec::with_capacity(n),
            vhigh: Vec::with_capacity(n),
            vlow: Vec::with_capacity(n),
            st: Vec::with_capacity(n),
            dec_in: Vec::with_capacity(n),
            dec_out: Vec::with_capacity(n),
            pins: Vec::new(),
            ipins: Vec::new(),
            pseudo: Vec::with_capacity(n),
            sc_j: vec![0; n],
            probe: Vec::new(),
            placement,
            sk: vec![
                Sk {
                    ev_at: 0,
                    bits: 0,
                    w2: 0,
                    w3: 0,
                    hold: NO_HOLD,
                    c1: 0,
                    qs: false,
                    mgen: 0,
                };
                n
            ],
            sc_q7: vec![false; n],
            sc_q6: vec![false; n],
            sc_q45: vec![0; n],
            off_prog: Vec::with_capacity(n),
            clk_prog: Vec::with_capacity(n),
            any_off: false,
            cyc_prog: Vec::with_capacity(n),
            cyc_ix: Vec::new(),
            cmp_prog: Vec::with_capacity(n),
            any_cmp: false,
            cyc_slot: vec![NO_CYC_SLOT; n],
            cyc_frozen: false,
            cyc_seen_op: false,
            cyc_last_bad: vec![false; n],
            cyc_fail: vec![CYC_OK; n],
            sc_vr: vec![None; n],
            sc_dir: vec![0; n],
            sc_hold_at: vec![0; n],
            sc_piece: Vec::new(),
            last_op: true,
            dc_mem: false,
            staged_te: vec![0.0; n],
            staged_chat: vec![0; n],
            staged_tmr_long: vec![false; n],
            tmr_long: vec![false; n],
            ic1_seen: vec![false; n],
            ic1_bad: vec![false; n],
            te_committed: vec![0.0; n],
            to_post: vec![false; n],
            chat: vec![0; n],
            counters: Counters::default(),
            frz: Freeze::default(),
            work_saved: None,
            implicit_fired: std::cell::Cell::new((0, 0)),
            chain: Vec::new(),
            chain_fired: std::cell::Cell::new(0),
            memo: vec![TrialMemo::EMPTY; n],
            hot: Vec::with_capacity(n),
            epoch: 1,
            ep_key: [0; 3],
            sc_cells: Vec::new(),
            osc: Vec::new(),
            osc_ix: vec![NO_OSC; n],
            sc_s: vec![0; n],
            tmr: Vec::with_capacity(n),
            ring: Vec::new(),
            ring_a: Vec::new(),
            ring_ix: Vec::new(),
            ring_v: Vec::new(),
            staged_ring_v: Vec::new(),
            ring_fl: Vec::new(),
            staged_ring_fl: Vec::new(),
            staged_ring_fired: Vec::new(),
            ring_armed: Vec::new(),
            ring_fired: std::cell::Cell::new(0),
            sch_ix: Vec::new(),
            sch_range: Vec::new(),
            staged_sch_range: Vec::new(),
            drives_ctl: vec![false; n],
            gb_w: vec![GB_NONE; n],
            staged_gb_w: vec![GB_NONE; n],
            gb_fl: vec![0; n],
            staged_gb_fl: vec![0; n],
            feat: Vec::new(),
            ms_ix: Vec::new(),
            n2_ix: Vec::new(),
            band_pins: Vec::new(),
            lte_pins: Vec::new(),
        };
        for (k, mut c) in cfgs.into_iter().enumerate() {
            let i = c.inst;
            let at_once = !(c.td > 0.0) && edge_kind(c.logic.kind);
            let late = at_once && cx.gate_delay() > 0.0;
            if late {
                (c.td, c.dpred) = (cx.gate_delay(), false);
            }
            g.st.push(cx.states(i, NSTATE));
            // input crossings: one per threshold of a read input
            let mut dec = [NO_DEC; 6];
            if c.logic.kind == Kind::Schmitt {
                dec[0] = cx.crossing(i);
                dec[1] = cx.crossing(i);
            } else if matches!(c.logic.kind, Kind::ExtOsc | Kind::Timer) {
                // one per trip point: EXTOSC n1 always, n4 and n5 when connected (bits 0..5);
                // TIMER n1 and n4 when connected (bits 0..3)
                let read = c.logic.mask & !c.force;
                for (p, d) in dec.iter_mut().enumerate() {
                    if read & (1 << p) != 0 {
                        *d = cx.crossing(i);
                    }
                }
            } else {
                for (p, d) in dec.iter_mut().enumerate() {
                    if (c.logic.mask & !c.force) & (1 << p) != 0 {
                        *d = cx.crossing(i);
                    }
                }
            }
            g.dec_in.push(dec);
            // the output state: a crossing only (no G4 order-1 restart at its flip). A slewing
            // stage's output stays continuous through Cs and LTspice keeps the integration
            // order across its target flip (spec 6.2.1, probes k300/k10_t4
            // match 22/22 points at order 2, 8/22 and 7/22 with an order-1 restart). A step
            // stage's output jumps, but LTspice does not restart there either (probes:
            // Chip AD rv200 and the SRFLOP set-window surrogate, LTspice doubles 0.2 -> 0.4 ns
            // across a BUF/TIMER step-output flip where an order-1 restart cut to 0.022 ns)
            let out = cx.crossing(i);
            g.dec_out.push(out);
            if at_once {
                for d in dec.into_iter().filter(|d| *d != NO_DEC) {
                    cx.locate_gate(d, out);
                }
            }
            // probes in LTspice's column order: I8 (into com), then I7, I6 of the driven pins
            g.probe.push((k as u32, NO_PIN));
            let mut ncap = 0u32;
            for (slot, inverted) in [(0usize, false), (1, true)] {
                let Some(o) = c.outs[slot] else { continue };
                let (kind, has_cap) = plan_pin(cx, &c, o, inverted);
                // the probe current of this pin (I7 for n7, I6 for n6)
                g.probe.push((k as u32, g.pins.len() as u32));
                let cap = if has_cap { ncap } else { NO_CAP };
                ncap += has_cap as u32;
                g.pins.push(Pin {
                    k: k as u32,
                    inverted,
                    o,
                    kind,
                    cap,
                });
            }
            for (bit, o) in c.iouts.iter().enumerate() {
                let Some(o) = *o else { continue };
                let (i, com) = (c.inst, c.com);
                g.ipins.push(IPin {
                    k: k as u32,
                    bit: bit as u8,
                    rhs: [cx.rhs(i, o, Class::Iter), cx.rhs(i, com, Class::Iter)],
                });
            }
            if let Some(o) = &c.osc {
                g.osc_ix[k] = g.osc.len() as u32;
                g.osc.push(plan_osc(cx, &c, k as u32, o));
            }
            g.tmr.push(c.timer);
            g.pseudo.push(c.pseudo);
            g.any_off |= c.off_prog.is_some() || c.clk_prog.is_some();
            g.off_prog.push(c.off_prog);
            g.clk_prog.push(c.clk_prog);
            if c.cyc_prog.is_some() {
                g.cyc_ix.push(k as u32);
                g.cyc_slot[k] = cx.states(i, 1);
            }
            g.cyc_prog.push(c.cyc_prog);
            g.any_cmp |= c.cmp_prog.is_some();
            g.cmp_prog.push(c.cmp_prog);
            g.pcap.push(c.pwm_cap);
            g.inst.push(i);
            g.read.push(c.logic.mask & !c.force);
            g.logic.push(c.logic);
            g.force.push(c.force);
            g.inp.push(c.inp);
            g.neg.push(c.neg);
            g.com.push(c.com);
            g.thr.push(c.thr);
            g.thr_lo.push(c.thr_lo);
            g.minon.push(c.minon);
            g.minoff.push(c.minoff);
            g.any_clk_unm |= c.clk_unm;
            g.clk_unm.push(c.clk_unm);
            g.td.push(c.td);
            g.late.push(late);
            g.any_dpred |= c.dpred;
            g.dpred.push(c.dpred);
            g.tripdt_implicit.push(c.tripdt_implicit);
            g.band_dt.push(c.band_dt);
            // spec 5.4 "Implicit step stages": without a tripdt bracket to STEP_BRACKET_REL ·
            // tstop; a given tripdt is LTspice's own bracket and stays
            // (was the smaller of the two, which bracketed an SRFLOP with tripdt=3n
            // to tstop/65536 = 0.4 ns where LTspice doubles 1.28 -> 2.56 ns across the crossing)
            let mut w = super::config::STEP_BRACKET_REL * cx.run().tstop;
            // spec 5.4: a step stage with a pin capacitor (Tau or
            // Cout, 6.3) has a time scale of its own, its fastest R·C, and brackets to it when
            // that is shorter. Before, a SCHMITT with Tau = 10 ns at tstop 50 ms flipped inside a
            // 763 ns step; the edge detector behind it (XOR with its 20 ns delayed copy, clocking
            // a DFLOP) saw D and CLK move within the same coarse points and latched the wrong
            // state for good (W3, LTspice 17.2.4 and reltol 1e-5 clear it)
            if let StageCfg::Step { r_hi, r_lo, cpin } = c.stage
                && cpin > 0.0
            {
                let tau = cpin * fs_spec::fmin(r_hi, r_lo);
                if tau > 0.0 && tau.is_finite() {
                    w = fs_spec::fmin(w, tau);
                }
            }
            let usable = w > 0.0 && w.is_finite();
            let tripdt = if !c.step_bracket || !usable || c.tripdt > 0.0 {
                c.tripdt
            } else {
                w
            };
            g.tripdt.push(tripdt);
            g.ic.push(c.ic);
            g.dl0.push(c.dl0);
            g.vhigh.push(c.vhigh);
            g.vlow.push(c.vlow);
        }
        // spec 5.3/5.4: a device that places its transitions Td
        // after the interpolated crossing brackets its switching crossings to Td (with tripdt:
        // the smaller), so the crossing lies at most Td before the detecting point and the
        // transition is not overdue there (due exactly there: the restart bound of max_step)
        for k in 0..n {
            if g.interp_te(k) {
                let td = g.td[k];
                g.tripdt[k] = if g.tripdt[k] > 0.0 {
                    fs_spec::fmin(g.tripdt[k], td)
                } else {
                    td
                };
            }
        }
        // spec 5.4.5 ring damping: a reader of a node that a slewing pin of another instance
        // drives (SCHMITT: its input and its negative input; other types: the read inputs)
        let mut ring_ix = Vec::with_capacity(n + 1);
        for k in 0..n {
            ring_ix.push(g.ring.len() as u32);
            let mut nodes = [UnknownId::MAX; 6];
            for (p, node) in nodes.iter_mut().take(5).enumerate() {
                if g.read[k] & (1 << p) != 0 {
                    *node = g.inp[k][p];
                }
            }
            if g.logic[k].kind == Kind::Schmitt {
                nodes[0] = g.inp[k][0];
                nodes[5] = g.neg[k];
            }
            for (pi, p) in g.pins.iter().enumerate() {
                if p.k as usize == k || !nodes.contains(&p.o) {
                    continue;
                }
                if let PinKind::Slew {
                    g: gs,
                    gsh_hi,
                    gsh_lo,
                    ..
                } = p.kind
                {
                    g.ring.push((k as u32, pi as u32));
                    g.ring_a.push((gs + fs_spec::fmax(gsh_hi, gsh_lo)) / CS);
                }
            }
        }
        ring_ix.push(g.ring.len() as u32);
        if !g.ring.is_empty() {
            g.ring_ix = ring_ix;
            g.ring_v = vec![[0.0; 3]; g.ring.len()];
            g.staged_ring_v = g.ring_v.clone();
            g.ring_fl = vec![0; n];
            g.staged_ring_fl = vec![0; n];
        }
        // (diagnostics only): SCHMITT input ranges (G-A) and the control nodes A-device
        // outputs drive (chatter warning)
        g.sch_ix = (0..n as u32)
            .filter(|&k| g.logic[k as usize].kind == Kind::Schmitt)
            .collect();
        g.sch_range = vec![[f64::INFINITY, f64::NEG_INFINITY]; g.sch_ix.len()];
        g.staged_sch_range = g.sch_range.clone();
        {
            let c = cx.circuit();
            let mut ctl = std::collections::BTreeSet::new();
            for e in &c.instances {
                if matches!(e.kind, InstKind::LtSwitch | InstKind::Vcvs | InstKind::Vccs) {
                    ctl.extend(e.terminals.iter().skip(2).take(2).copied());
                }
            }
            ctl.remove(&fs_ir::GROUND);
            for k in 0..n {
                let t = &c.instances[g.inst[k] as usize].terminals;
                g.drives_ctl[k] = t.iter().skip(6).take(2).any(|u| ctl.contains(u));
            }
        }
        g.hot = (0..n)
            .map(|k| Hot {
                thr: g.thr[k],
                thr_lo: g.thr_lo[k],
                inp: g.inp[k],
                dec_in: g.dec_in[k],
                com: g.com[k],
                neg: g.neg[k],
                st: g.st[k],
                dec_out: g.dec_out[k],
                kind: g.logic[k].kind,
                read: g.read[k],
                force: g.force[k],
                td0: g.td[k] == 0.0,
                late: g.late[k],
            })
            .collect();
        // spec 5.4.3: the instances a crossing cut can ask for (fixed per run; empty on most
        // decks, so the per-point query costs nothing there)
        g.xcut_ix = (0..n)
            .filter(|&k| {
                g.band_dt[k] > 0.0
                    && g.tripdt[k] > 0.0
                    && g.td[k] == 0.0
                    && !matches!(g.logic[k].kind, Kind::ExtOsc | Kind::Timer | Kind::PhaseDet)
            })
            .collect();
        // spec 5.4.4: the instances whose output flips can ask for a driven-switch cut
        g.xdrv_ok = (0..n)
            .map(|k| {
                g.td[k] == 0.0
                    && !matches!(g.logic[k].kind, Kind::ExtOsc | Kind::Timer | Kind::PhaseDet)
            })
            .collect();
        // spec 5.4.6 (fs_chainbr): the chained implicit slewing instances, whose output pin
        // another implicit (Td = 0) instance reads at one of its read inputs
        let mut chain = vec![false; n];
        if chainbr {
            let read_by_implicit = |k: usize, o: UnknownId| {
                (0..n)
                    .filter(|&j| j != k && g.td[j] == 0.0)
                    .any(|j| (0..5).any(|p| g.read[j] & (1 << p) != 0 && g.inp[j][p] == o))
            };
            for p in &g.pins {
                let k = p.k as usize;
                if g.tripdt_implicit[k]
                    && matches!(p.kind, PinKind::Slew { .. })
                    && read_by_implicit(k, p.o)
                {
                    chain[k] = true;
                }
            }
        }
        g.chain = chain;
        g.plan_features();
        g
    }

    /// (cost only): the per-instance feature mask and the index lists `accept`, `commit`
    /// and `max_step` use to skip what an instance or pin does not have (same order, so the
    /// results are bitwise those of the full scans).
    fn plan_features(&mut self) {
        self.feat = (0..self.n)
            .map(|k| {
                let n2 = self.tmr[k].is_some_and(|c| c.n2);
                let u = self.tripdt[k] > 0.0 || self.interp_te(k) || self.osc_ix[k] != NO_OSC || n2;
                (u8::from(u) * FT_U) | (u8::from(self.logic[k].kind == Kind::PwmLatch) * FT_PWM)
            })
            .collect();
        self.ms_ix = (0..self.n)
            .filter(|&k| self.tripdt[k] > 0.0 || self.osc_ix[k] != NO_OSC || self.interp_te(k))
            .map(|k| k as u32)
            .collect();
        self.n2_ix = (0..self.n)
            .filter(|&k| self.tmr[k].is_some_and(|c| c.n2))
            .map(|k| k as u32)
            .collect();
        self.band_pins.clear();
        self.lte_pins.clear();
        for (i, p) in self.pins.iter().enumerate() {
            if let PinKind::Slew { band, lte, .. } = p.kind {
                if band != NO_BAND {
                    self.band_pins.push(i as u32);
                }
                if lte != NO_LTE {
                    self.lte_pins.push(i as u32);
                }
            }
        }
    }

    /// Spec 3: the input word at iterate `x`; writes the crossing decisions when `dec` is given.
    #[inline(always)]
    fn bits(&self, k: usize, x: &[f64], dec: Option<&mut Decisions>) -> u8 {
        self.bits_u(k, x, dec, None)
    }

    /// `bits`, and for the plain gates, SCHMITT and PWMLATCH also the input voltages `u` of
    /// the `trip_pins` slots into `uo` (the same subtractions `u` does, so the same values;
    /// the other slots stay as given). EXTOSC and TIMER leave `uo` untouched (their `u`
    /// slots need not match what `bits` computes): callers use `u` for them.
    #[inline(always)]
    fn bits_u(
        &self,
        k: usize,
        x: &[f64],
        dec: Option<&mut Decisions>,
        uo: Option<&mut [f64; 5]>,
    ) -> u8 {
        let h = &self.hot[k];
        let mut w = h.force;
        if h.kind == Kind::Schmitt {
            let u = x[h.inp[0] as usize] - x[h.neg as usize];
            if let Some(uo) = uo {
                uo[0] = u;
            }
            let (ch, cl) = (u - h.thr, h.thr_lo - u);
            // both trip points inclusive (probes o20 A3, o27 A6)
            if ch >= 0.0 {
                w |= pin::SCH_HI;
            }
            if cl >= 0.0 {
                w |= pin::SCH_LO;
            }
            if let Some(d) = dec {
                let ids = h.dec_in;
                d.bits[ids[0] as usize] = ch >= 0.0;
                d.cross[ids[0] as usize] = ch;
                d.bits[ids[1] as usize] = cl >= 0.0;
                d.cross[ids[1] as usize] = cl;
            }
            return w;
        }
        if h.kind == Kind::ExtOsc {
            let o = &self.osc[self.osc_ix[k] as usize];
            let vc = x[h.com as usize];
            let u1 = x[h.inp[0] as usize] - vc;
            // (crossing value, bit) per trip point; each >= 0 sets its bit (inclusive, as SCHMITT)
            let mut c = [
                (u1 - h.thr, pin::OSC_HI),
                (h.thr_lo - u1, pin::OSC_LO),
                (0.0, 0),
                (0.0, 0),
                (0.0, 0),
                (0.0, 0),
            ];
            if let Some((hi, lo, inv)) = o.cfg.run {
                let u4 = x[h.inp[3] as usize] - vc;
                let (up, dn) = (u4 - hi, lo - u4);
                // invburst: low runs (spec 16.5)
                let (on, off) = if inv { (dn, up) } else { (up, dn) };
                c[2] = (on, pin::OSC_RUN_ON);
                c[3] = (off, pin::OSC_RUN_OFF);
            }
            if let Some((hi, lo)) = o.cfg.go {
                let u5 = x[h.inp[4] as usize] - vc;
                c[4] = (u5 - hi, pin::OSC_GO_ON);
                c[5] = (lo - u5, pin::OSC_GO_OFF);
            }
            let mut dec = dec;
            for (p, (v, bit)) in c.into_iter().enumerate() {
                if h.read & bit == 0 {
                    continue;
                }
                if v >= 0.0 {
                    w |= bit;
                }
                if let Some(d) = dec.as_deref_mut() {
                    let id = h.dec_in[p] as usize;
                    d.bits[id] = v >= 0.0;
                    d.cross[id] = v;
                }
            }
            return w;
        }
        if h.kind == Kind::Timer {
            let Some(tc) = &self.tmr[k] else {
                return w;
            };
            let vc = x[h.com as usize];
            let mut c = [(0.0, 0u8); 5];
            if let Some((hi, lo)) = tc.go {
                let u1 = x[h.inp[0] as usize] - vc;
                c[0] = (u1 - hi, pin::TMR_GO_ON);
                c[1] = (lo - u1, pin::TMR_GO_OFF);
            }
            if let Some((hi, lo, inv)) = tc.run {
                let u4 = x[h.inp[3] as usize] - vc;
                let (up, dn) = (u4 - hi, lo - u4);
                // invburst: low runs (spec 17.2, as EXTOSC 16.5)
                let (on, off) = if inv { (dn, up) } else { (up, dn) };
                c[2] = (on, pin::TMR_RUN_ON);
                c[3] = (off, pin::TMR_RUN_OFF);
            }
            if tc.n3 {
                // spec 17.2: n3 at or above the trip level ends the on-phase
                c[4] = (x[h.inp[2] as usize] - vc - pin::TMR_TRIP_V, pin::TMR_TRIP);
            }
            let mut dec = dec;
            for (p, (v, bit)) in c.into_iter().enumerate() {
                if h.read & bit == 0 {
                    continue;
                }
                // inclusive trip points (as SCHMITT and EXTOSC)
                if v >= 0.0 {
                    w |= bit;
                }
                if let Some(d) = dec.as_deref_mut() {
                    let id = h.dec_in[p] as usize;
                    d.bits[id] = v >= 0.0;
                    d.cross[id] = v;
                }
            }
            return w;
        }
        if h.kind == Kind::PwmLatch {
            let (cs, cc) = (self.u(k, 0, x), self.u(k, 1, x));
            if let Some(uo) = uo {
                // trip_pins: read & (PWM_SET | PWM_CMP), slots 0 and 1
                if h.read & pin::PWM_SET != 0 {
                    uo[0] = cs;
                }
                if h.read & pin::PWM_CMP != 0 {
                    uo[1] = cc;
                }
            }
            if h.read & pin::PWM_SET != 0 && cs >= 0.0 {
                w |= pin::PWM_SET;
            }
            if cc >= 0.0 {
                w |= pin::PWM_CMP;
            }
            if let Some(d) = dec {
                let ids = h.dec_in;
                if h.read & pin::PWM_SET != 0 {
                    d.bits[ids[0] as usize] = cs >= 0.0;
                    d.cross[ids[0] as usize] = cs;
                }
                d.bits[ids[1] as usize] = cc >= 0.0;
                d.cross[ids[1] as usize] = cc;
            }
            return w;
        }
        let vc = x[h.com as usize];
        let mut dec = dec;
        let mut uo = uo;
        // the read pins only, in ascending order (set bits of the five-pin mask; = trip_pins)
        let mut m = h.read & 0x1f;
        while m != 0 {
            let p = m.trailing_zeros() as usize;
            m &= m - 1;
            let u = x[h.inp[p] as usize] - vc;
            if let Some(uo) = uo.as_deref_mut() {
                uo[p] = u;
            }
            // b = (u >= Ref): equality counts as high (probe o20 A1/A2, l2 A8)
            let c = u - h.thr;
            let hi = c >= 0.0;
            w |= u8::from(hi) << p;
            if let Some(d) = dec.as_deref_mut() {
                let id = h.dec_in[p] as usize;
                d.bits[id] = hi;
                d.cross[id] = c;
            }
        }
        w
    }

    /// Spec 4.3: the input word of a `dpred` DFLOP (Td = 0,
    /// slewing stage, D on the node of its own n6) with the D bit read from n6 linearly
    /// extrapolated to the point being computed from the last two accepted points (`u` slot 0
    /// of `hist[0]`, `hist[1]`; `>= thr` as [`ADevGroup::bits`]): the trajectory without the flop's own
    /// reaction, as LTspice 17.2.4 reads it (probes p3/p8: a clock edge on n6's own
    /// crossing toggles though n6 never reaches the threshold at an accepted point; p5: an edge
    /// while n6 is mid-slew away from the threshold keeps the state). Reading the iterate has
    /// no fixed point when the edge falls on n6's crossing (Q flips, D follows; "Timestep too
    /// small"). Without a previous accepted step `u0` alone; the OP and a point without
    /// a committed state keep the iterate word. Other instances: `raw`.
    #[inline(always)]
    fn pred_word(
        &self,
        k: usize,
        raw: u8,
        op: bool,
        hist: [&[f64]; 2],
        cx: &StepCx,
        dec: Option<&mut Decisions>,
    ) -> u8 {
        // The plain instance (every instance of a group without `dpred`) stays inline
        if !self.any_dpred || op || !self.dpred[k] {
            return raw;
        }
        self.pred_word_slow(k, raw, op, hist, cx, dec)
    }

    /// [`Self::pred_word`] for a `dpred` instance (out of line: rare).
    #[cold]
    #[inline(never)]
    fn pred_word_slow(
        &self,
        k: usize,
        raw: u8,
        op: bool,
        hist: [&[f64]; 2],
        cx: &StepCx,
        dec: Option<&mut Decisions>,
    ) -> u8 {
        let [h0, h1] = hist;
        if !self.dpred[k] || op || !self.load(k, h0).init {
            return raw;
        }
        let b = self.st[k] as usize;
        let u0 = h0[b + S_U];
        let hp = cx.delta_old[1];
        let u = if hp > 0.0 && self.load(k, h1).init {
            u0 + (u0 - h1[b + S_U]) * (cx.h / hp)
        } else {
            u0
        };
        let c = u - self.hot[k].thr;
        let hi = c >= 0.0;
        if let Some(d) = dec {
            let id = self.hot[k].dec_in[0] as usize;
            d.bits[id] = hi;
            d.cross[id] = c;
        }
        (raw & !pin::D) | if hi { pin::D } else { 0 }
    }

    /// Spec 4.3: the bound on the first transient step of a
    /// `dpred` DFLOP whose n6 (= D) lies across the threshold from its stage target at the
    /// starting point (only under uic / .ic): half the stage's own ramp time to the threshold,
    /// `d/2` with `d = |thr − v0| · T_edge / (Vhigh − Vlow)` (the spec 5.4 bracket with the
    /// slope of the edge in progress, as no second accepted point exists yet). Without it the
    /// first step can jump over n6's own crossing, where [`ADevGroup::pred_word`] has `u0`
    /// alone. LTspice 17.2.4 lands on that crossing (probe p8: points 19.5 ps, 39 ps,
    /// 1.25 ns, 2.5 ns for a 5 ns edge from 0 V). INF otherwise.
    fn dpred_first(&self, k: usize, edge_t: [f64; 2], x: &[f64], st: &crate::api::States) -> f64 {
        let s = self.load(k, st.s0);
        if !s.init {
            return f64::INFINITY;
        }
        let (v0, thr) = (self.u(k, 0, x), self.hot[k].thr);
        let swing = self.vhigh[k] - self.vlow[k];
        // n6 is _Q: its target is high while Q is low
        let d = if !s.out.q && v0 < thr {
            (thr - v0) * edge_t[0] / swing
        } else if s.out.q && v0 > thr {
            (v0 - thr) * edge_t[1] / swing
        } else {
            return f64::INFINITY;
        };
        // non-finite or non-positive (degenerate swing): no bound
        if d > 0.0 && d.is_finite() {
            0.5 * d
        } else {
            f64::INFINITY
        }
    }

    /// Input voltage of read pin `p` (SCHMITT: the differential input, p = 0).
    #[inline]
    fn u(&self, k: usize, p: usize, x: &[f64]) -> f64 {
        let h = &self.hot[k];
        let i = &h.inp;
        if h.kind == Kind::PwmLatch {
            // spec 15: p = 0 the set input against Ref, p = 1 the comparator against Vt
            return if p == 0 {
                (x[i[0] as usize] - x[h.com as usize]) - h.thr
            } else {
                let pins =
                    ((x[i[1] as usize] - x[i[2] as usize]) + x[i[3] as usize]) - x[i[4] as usize];
                // spec 15.3: the slope/verr terms of the comparator (none: the pin sum)
                let c = match self.any_cmp {
                    true => self.cmp_prog[k].as_ref().map_or(pins, |c| c.apply(pins, x)),
                    false => pins,
                };
                c - h.thr_lo
            };
        }
        if h.kind == Kind::ExtOsc {
            // spec 16: p = 0 the ramp n1, 1 run n4, 2 go n5 (against com)
            const PIN: [usize; 3] = [0, 3, 4];
            return x[i[PIN[p]] as usize] - x[h.com as usize];
        }
        if h.kind == Kind::Timer {
            // spec 17: p = 0 go n1, 1 run n4, 2 trip n3 (against com)
            const PIN: [usize; 3] = [0, 3, 2];
            return x[i[PIN[p]] as usize] - x[h.com as usize];
        }
        if h.kind == Kind::Schmitt {
            x[i[0] as usize] - x[h.neg as usize]
        } else {
            x[i[p] as usize] - x[h.com as usize]
        }
    }

    /// The pins `u` reads for tripdt prediction, and their thresholds.
    #[inline]
    fn trip_pins(&self, k: usize) -> (u8, [f64; 2]) {
        let h = &self.hot[k];
        if h.kind == Kind::Schmitt {
            (1, [h.thr, h.thr_lo])
        } else if h.kind == Kind::PwmLatch {
            (h.read & (pin::PWM_SET | pin::PWM_CMP), [0.0, 0.0])
        } else if h.kind == Kind::ExtOsc {
            // u slots 0 (n1), 1 (n4), 2 (n5); the trip points come from `osc_trips`
            let r = h.read;
            let m = 1
                | u8::from(r & pin::OSC_RUN_ON != 0) << 1
                | u8::from(r & pin::OSC_GO_ON != 0) << 2;
            (m, [0.0, 0.0])
        } else if h.kind == Kind::Timer {
            // u slots 0 (n1), 1 (n4), 2 (n3); the trip points come from `tmr`
            let r = h.read;
            let m = u8::from(r & pin::TMR_GO_ON != 0)
                | u8::from(r & pin::TMR_RUN_ON != 0) << 1
                | u8::from(r & pin::TMR_TRIP != 0) << 2;
            (m, [0.0, 0.0])
        } else {
            (h.read, [h.thr, h.thr])
        }
    }

    /// Spec 5.4 tripdt: from the input voltages at the last two accepted points, the linearly
    /// extrapolated time to each threshold `d`; the next step is bounded by `max(d/2, tripdt)`
    /// (steps halve towards the crossing until the step across it is at most tripdt). Only
    /// crossings that switch the output function count: the input word of the accepted point
    /// with that threshold's bit flipped must change `f` from the committed state (LTspice
    /// brackets no other crossing: probes adev2 tf_gates, tf_dflop, tf_dflop_pc, tf_srflop).
    fn trip_limit(&self, k: usize, h: f64, now: &[f64], before: &[f64]) -> f64 {
        let b = self.hot[k].st as usize;
        let (pins, thr) = self.trip_pins(k);
        let mut lim = f64::INFINITY;
        if h.is_nan() || h <= 0.0 {
            return lim;
        }
        let l = &self.logic[k];
        let (s, w) = (rd(now, b + S_TYPE), rd(now, b + S_PREV) as u8);
        if l.kind == Kind::ExtOsc {
            return self.osc_trip_limit(k, h, now, before, s, w);
        }
        if l.kind == Kind::Timer {
            return self.tmr_trip_limit(k, h, now, before, s, w);
        }
        // what the output shows for a word after the accepted point: (type state, f); for
        // PHASEDET the pump direction (enable included)
        let shown = |word: u8| {
            let (s1, f1) = l.next(s, w, word);
            if l.kind == Kind::PhaseDet {
                let st = LState {
                    out: Out::idle(f1),
                    s: s1,
                    prev: word,
                    init: true,
                    tset: 0.0,
                };
                (u32::from((self.pump_dir(k, &st) + 1) as u8), false)
            } else {
                (s1, f1)
            }
        };
        // `shown(w)`, computed at the first candidate that could lower the bound
        // (a cost measure only: a candidate whose bound is not below `lim` leaves it unchanged,
        // so testing the bound before the switching test gives the same `lim`)
        let mut f0 = None;
        let schmitt = l.kind == Kind::Schmitt;
        // spec 5.4.6: a chained implicit stage brackets to a fraction of its edge time
        let tripdt = if self.chain[k] {
            CHAIN_BRACKET * self.tripdt[k]
        } else {
            self.tripdt[k]
        };
        let mut m = pins & 0x1f;
        while m != 0 {
            let p = m.trailing_zeros() as usize;
            m &= m - 1;
            let (u1, u0) = (now[b + S_U + p], before[b + S_U + p]);
            let slope = (u1 - u0) / h;
            if slope == 0.0 || slope.is_nan() {
                continue;
            }
            for (j, th) in thr.into_iter().enumerate() {
                let bit = match (schmitt, j) {
                    (true, 0) => pin::SCH_HI,
                    (true, _) => pin::SCH_LO,
                    (false, 0) => 1 << p,
                    // single-ended inputs have one threshold
                    (false, _) => continue,
                };
                let d = (th - u1) / slope;
                // d > 0 and tripdt > 0: the bound is a positive number (never NaN)
                if !(d > 0.0) {
                    continue;
                }
                let v = fs_spec::fmax(0.5 * d, tripdt);
                if !(v < lim) {
                    continue;
                }
                let f0 = *f0.get_or_insert_with(|| shown(w));
                // the word just past the crossing. SCHMITT (spec
                // 5.4): u reaches one trip point only through the other's side, so the other
                // bit is its value at u = th (inclusive, as `word`) and this one is entered
                // (moving into its region) or left; flipping only this bit of the accepted
                // word tested "above Vt+Vh and below Vt-Vh at once" (HI wins: no switch) for a
                // fall from above the band, so a crossing whose step skips the band was never
                // bracketed (W3: Vh = 1 mV, a 49 us step across the 2 mV band, the
                // flip one step late)
                let past = if schmitt {
                    let entering = (j == 0) == (slope > 0.0);
                    let other = if j == 0 {
                        (self.hot[k].thr_lo - th >= 0.0).then_some(pin::SCH_LO)
                    } else {
                        (th - self.hot[k].thr >= 0.0).then_some(pin::SCH_HI)
                    };
                    (w & !(pin::SCH_HI | pin::SCH_LO))
                        | if entering { bit } else { 0 }
                        | other.unwrap_or(0)
                } else {
                    // spec 5.4: every input that reaches
                    // the threshold at the same extrapolated time crosses with this one (inputs
                    // on one node: AND(in, in) switched for no single-bit flip, so its crossing
                    // was never bracketed while BUF/OR/INV were)
                    let q = (pins & 0x1f) & !(1 << p);
                    let x = if q == 0 {
                        bit
                    } else {
                        bit | same_time_pins(q, b + S_U, h, th, d, now, before)
                    };
                    w ^ x
                };
                if shown(past) == f0 {
                    continue;
                }
                lim = v;
            }
        }
        lim
    }

    /// Spec 16.3: tripdt for an EXTOSC. Each trip point whose crossing changes the type state
    /// (ramp direction, run or go latch) bounds the next step by `max(d/2, b)`: `b` the tripdt
    /// for n4 and n5, and for the ramp n1 `OSC_BRACKET_REL` of its ramp time (the span between
    /// the trip points over the slope), so the turn instants do not depend on the output stage.
    fn osc_trip_limit(&self, k: usize, h: f64, now: &[f64], before: &[f64], s: u32, w: u8) -> f64 {
        let b = self.st[k] as usize;
        let o = &self.osc[self.osc_ix[k] as usize];
        let (on_run, off_run) = match o.cfg.run {
            Some((hi, lo, false)) => (hi, lo),
            Some((hi, lo, true)) => (lo, hi),
            None => (0.0, 0.0),
        };
        let (on_go, off_go) = o.cfg.go.unwrap_or((0.0, 0.0));
        // (u slot, trip point, bit)
        let trips = [
            (0, o.vhi, pin::OSC_HI),
            (0, o.vlo, pin::OSC_LO),
            (1, on_run, pin::OSC_RUN_ON),
            (1, off_run, pin::OSC_RUN_OFF),
            (2, on_go, pin::OSC_GO_ON),
            (2, off_go, pin::OSC_GO_OFF),
        ];
        let s0 = super::logic::extosc_next(s, w);
        let mut lim = f64::INFINITY;
        for (p, th, bit) in trips {
            if self.read[k] & bit == 0 {
                continue;
            }
            let (u1, u0) = (now[b + S_U + p], before[b + S_U + p]);
            let slope = (u1 - u0) / h;
            if slope == 0.0 || slope.is_nan() {
                continue;
            }
            let d = (th - u1) / slope;
            if !(d > 0.0) {
                continue;
            }
            let brk = if p == 0 {
                super::config::OSC_BRACKET_REL * (o.vhi - o.vlo) / slope.abs()
            } else {
                self.tripdt[k]
            };
            let v = fs_spec::fmax(0.5 * d, brk);
            if !(v < lim) || super::logic::extosc_next(s, w ^ bit) == s0 {
                continue;
            }
            lim = v;
        }
        lim
    }

    /// Spec 17.4: tripdt for a TIMER. Each trip point of n1, n4 and n3 whose crossing changes the
    /// state bounds the next step by `max(d/2, tripdt)`.
    fn tmr_trip_limit(&self, k: usize, h: f64, now: &[f64], before: &[f64], s: u32, w: u8) -> f64 {
        let b = self.st[k] as usize;
        let Some(tc) = &self.tmr[k] else {
            return f64::INFINITY;
        };
        let (on_go, off_go) = tc.go.unwrap_or((0.0, 0.0));
        let (on_run, off_run) = match tc.run {
            Some((hi, lo, false)) => (hi, lo),
            Some((hi, lo, true)) => (lo, hi),
            None => (0.0, 0.0),
        };
        // (u slot, trip point, bit)
        let trips = [
            (0, on_go, pin::TMR_GO_ON),
            (0, off_go, pin::TMR_GO_OFF),
            (1, on_run, pin::TMR_RUN_ON),
            (1, off_run, pin::TMR_RUN_OFF),
            (2, pin::TMR_TRIP_V, pin::TMR_TRIP),
        ];
        let s0 = super::logic::timer_latches(s, w);
        let mut lim = f64::INFINITY;
        for (p, th, bit) in trips {
            if self.read[k] & bit == 0 {
                continue;
            }
            let (u1, u0) = (now[b + S_U + p], before[b + S_U + p]);
            let slope = (u1 - u0) / h;
            if slope == 0.0 || slope.is_nan() {
                continue;
            }
            let d = (th - u1) / slope;
            if !(d > 0.0) {
                continue;
            }
            let v = fs_spec::fmax(0.5 * d, self.tripdt[k]);
            // n3 rising ends an on-phase; the latch crossings change a latch
            let changes = if bit == pin::TMR_TRIP {
                s & super::logic::tmr::Q != 0 && w & bit == 0
            } else {
                super::logic::timer_latches(s, w ^ bit) != s0
            };
            if !(v < lim) || !changes {
                continue;
            }
            lim = v;
        }
        lim
    }

    /// Spec 5.3: does instance `k` place its scheduled transitions Td after the interpolated
    /// input crossing (Td > 0, Exact placement, a gate, SCHMITT or flop)?
    #[inline]
    fn interp_te(&self, k: usize) -> bool {
        self.td[k] > 0.0 && self.placement == Placement::Exact && edge_kind(self.logic[k].kind)
    }

    /// Spec 5.3: the time of the input crossing that changed the word from `prev` (the last
    /// accepted point, input voltages in `hist0`) to `w` (at `x`, time `cx.t`), linearly
    /// interpolated between the two points. Only when exactly one input bit changed (several
    /// crossings in one step act once, at the detecting point, as measured: probes s1 A1-A3)
    /// and the interpolation is well defined; else None (the detecting point).
    fn crossing_time(
        &self,
        k: usize,
        prev: u8,
        w: u8,
        x: &[f64],
        hist0: &[f64],
        cx: &StepCx,
    ) -> Option<f64> {
        let d = prev ^ w;
        if d.count_ones() != 1 || cx.h.is_nan() || cx.h <= 0.0 {
            return None;
        }
        let b = self.st[k] as usize;
        let (p, th) = if self.logic[k].kind == Kind::Schmitt {
            if d == pin::SCH_HI {
                (0, self.thr[k])
            } else if d == pin::SCH_LO {
                (0, self.thr_lo[k])
            } else {
                return None;
            }
        } else {
            (d.trailing_zeros() as usize, self.thr[k])
        };
        let schmitt = self.logic[k].kind == Kind::Schmitt;
        if p >= 5 || (!schmitt && self.read[k] & (1 << p) == 0) {
            return None;
        }
        let (u0, u1) = (hist0[b + S_U + p], self.u(k, p, x));
        let du = u1 - u0;
        let f = (th - u0) / du;
        // the crossing lies inside the step (0 <= f <= 1); NaN or a degenerate step: None
        if !(0.0..=1.0).contains(&f) {
            return None;
        }
        Some((cx.t - cx.h) + f * cx.h)
    }

    fn load(&self, k: usize, v: &[f64]) -> LState {
        let b = self.st[k] as usize;
        let f = rd(v, b + S_FLAGS);
        LState {
            out: Out {
                q: f & F_Q != 0,
                heading: f & F_HEAD != 0,
                te: v[b + S_TE],
            },
            s: rd(v, b + S_TYPE),
            prev: rd(v, b + S_PREV) as u8,
            init: f & F_INIT != 0,
            tset: v[b + S_TSET],
        }
    }

    fn store(&self, k: usize, s: &LState, v: &mut [f64]) {
        let b = self.hot[k].st as usize;
        let f = u32::from(s.out.q) * F_Q + u32::from(s.out.heading) * F_HEAD + F_INIT;
        v[b + S_FLAGS] = f64::from(f);
        v[b + S_TE] = if s.out.pending() { s.out.te } else { 0.0 };
        v[b + S_TYPE] = f64::from(s.s);
        v[b + S_PREV] = f64::from(s.prev);
        v[b + S_TSET] = s.tset;
    }

    /// Debug check of the cross-epoch quiet skip in [`Group::eval_iter`]:
    /// the full evaluation of instance `k` at word `w` would stamp and store exactly what the
    /// skip leaves in place (the stamp scratch of the last full evaluation, the committed slots
    /// of `hist0`).
    #[cfg(debug_assertions)]
    fn check_quiet_skip(&mut self, k: usize, w: u8, td0: bool, hist0: &[f64], cx: &StepCx) {
        let m = self.memo[k].trial;
        let t = self.trial(k, false, hist0, w, cx);
        assert_eq!(t, m, "adevact1: quiet skip trial");
        assert_eq!(
            t,
            self.committed(k, hist0, w),
            "adevact1: quiet skip not quiet"
        );
        assert_eq!(self.sc_q7[k], t.out.q, "adevact1: quiet skip q7");
        // (an instance with a run-time offset takes no skip: the constant one applies here)
        let off = Ph {
            off: self.logic[k].off,
            clk: 0,
        };
        let q6 = if td0 && self.logic[k].kind != Kind::PhaseDet {
            self.code(k, false, &t, off) & 2 != 0
        } else {
            self.n6_at(k, false, &t, off.off)
        };
        assert_eq!(self.sc_q6[k], q6, "adevact1: quiet skip q6");
        if self.logic[k].kind == Kind::Counter {
            assert_eq!(
                self.sc_q45[k],
                (self.code(k, false, &t, off) >> 2) & 3,
                "adevact1: quiet skip q4/q5"
            );
        }
        if self.logic[k].kind == Kind::PhaseDet {
            assert_eq!(
                self.sc_dir[k],
                self.pump_dir(k, &t),
                "adevact1: quiet skip dir"
            );
        }
        if td0 {
            assert_eq!(
                self.sk[k].c1,
                self.code(k, false, &t, off),
                "adevact1: quiet skip c1"
            );
        }
        let b = self.hot[k].st as usize;
        let mut v = [0.0f64; NSTATE as usize];
        let hot_st = self.hot[k].st;
        self.hot[k].st = 0;
        self.store(k, &t, &mut v);
        self.hot[k].st = hot_st;
        for s in MEMO_SLOTS {
            assert_eq!(
                v[s].to_bits(),
                hist0[b + s].to_bits(),
                "adevact1: quiet skip slot {s}"
            );
        }
    }

    /// Spec 7: the OP state. Edge detectors start from 0 (probes o20 A13, o27: a clock high at
    /// the OP clocks at the first time point). `dc_mem`: SCHMITT from the state in `hist0`, as
    /// LTspice; its other types keep nothing from one `.dc` point to the next.
    fn op_state(&self, k: usize, w: u8, hist0: &[f64]) -> LState {
        let kept = (self.dc_mem && self.logic[k].kind == Kind::Schmitt)
            .then(|| self.load(k, hist0))
            .filter(|c| c.init);
        let (s, q) = if let Some(c) = kept {
            self.logic[k].next(c.s, c.prev, w)
        } else {
            let (s, q) = self.logic[k].op(w);
            self.ic[k].op(s, q)
        };
        LState {
            out: Out::idle(q),
            s,
            prev: 0,
            init: true,
            tset: 0.0,
        }
    }

    /// Spec 7.1: the state carried from the OP (or, with `uic`, the OP rules at the first
    /// point) into the transient. Equal to the OP state, except that with Td > 0 the delay line
    /// restarts at `dl0` for XOR, DFLOP and SRFLOP always, and for BUF/AND/OR/SCHMITT when `ic`
    /// is given (probes o29, o30, adev2 ic_gates_td, ic_flops, ic_schmitt, ic_negref): the
    /// output then moves to the OP value after Td. Without `ic` and with Ref >= 0, `dl0` is 0
    /// (the XOR drop of o29/o30).
    fn start_state(&self, k: usize, w: u8, hist0: &[f64]) -> LState {
        let mut s = self.op_state(k, w, hist0);
        if self.td[k] > 0.0 {
            let restart = match self.logic[k].kind {
                Kind::Xor | Kind::DFlop | Kind::SrFlop => true,
                Kind::Buf | Kind::And | Kind::Or | Kind::Schmitt => self.ic[k] != Ic::None,
                Kind::Counter | Kind::PhaseDet | Kind::PwmLatch | Kind::ExtOsc | Kind::Timer => {
                    false
                }
            };
            if restart {
                s.out = Out::idle(self.dl0[k]);
            }
        }
        s
    }

    /// Spec 5, 8: the state at point t from the committed state and the word `w`.
    /// `v2`: a TIMER's V(n2) at the last accepted point (spec 17.2; 0 for every other case).
    fn advance(&self, k: usize, c: &LState, w: u8, v2: f64, cx: &StepCx) -> (LState, Activity) {
        if self.logic[k].kind == Kind::PwmLatch {
            // spec 15: an implicit latch (no Td), blanking by `minon` after each set
            let (st, tset) = super::logic::pwmlatch_next(
                &self.logic[k],
                c.s,
                c.tset,
                c.prev,
                w,
                cx.t,
                self.minon[k],
                self.minoff[k],
            );
            let q = st & 1 != 0;
            let a = Activity {
                fired: q != c.out.q,
                ..Activity::default()
            };
            let s = LState {
                out: Out::idle(q),
                s: st,
                prev: w,
                init: true,
                tset,
            };
            return (s, a);
        }
        if let Some(tc) = &self.tmr[k] {
            // spec 17: an implicit timer (no Td), phase ends at the posted breakpoints
            let wait = if tc.n2 {
                super::logic::timer_wait(tc.minoff, v2)
            } else {
                tc.minoff
            };
            let (st, tset) = super::logic::timer_next_blank(
                c.s,
                c.tset,
                w,
                cx.t - cx.h,
                cx.t,
                tc.maxon,
                wait,
                tc.minon,
                tc.blank,
            );
            let q = st & super::logic::tmr::Q != 0;
            // spec 17.3: with Td the output follows the timer's Q through the inertial
            // delay of 5.2 (the phase logic above runs on the undelayed Q)
            let (out, a) = if self.td[k] > 0.0 {
                c.out.step(q, cx.t, cx.h, self.td[k], self.placement)
            } else {
                let a = Activity {
                    fired: q != c.out.q,
                    ..Activity::default()
                };
                (Out::idle(q), a)
            };
            let s = LState {
                out,
                s: st,
                prev: w,
                init: true,
                tset,
            };
            return (s, a);
        }
        let (s, f) = self.logic[k].next(c.s, c.prev, w);
        let (out, a) = c.out.step(f, cx.t, cx.h, self.td[k], self.placement);
        (
            LState {
                out,
                s,
                prev: w,
                init: true,
                tset: 0.0,
            },
            a,
        )
    }

    /// Stamped-word commit: the input word an implicit instance
    /// (Td = 0, or the OP) commits at an accepted point is the word its last load of this
    /// attempt stamped (the held word under a hold), not the word of the converged solution
    /// `w`. The Newton test accepts `x_{k+1}`, solved with the stamp decided at `x_k`; when
    /// that stamp itself moves the input back across a trip point within the tolerance (a
    /// SCHMITT whose output switches its own input current), `bits(x_{k+1})` names the state
    /// the solution was NOT computed with, and committing it left the output slewing towards
    /// the stamped level while the committed state reverted (a bounce at every edge). The
    /// stamped word is the one `x` is consistent with. EXTOSC instances stamp their committed
    /// state (spec 16.3), Td > 0 instances a delayed output: both keep `w`. Equal words (every
    /// point without such a reversal): `w` unchanged, bit-identical. Firing bound: one per
    /// instance per accepted point (`Counters::stamp_commits`).
    #[inline(always)]
    fn stamped_word(&mut self, k: usize, w: u8) -> u8 {
        let sk = self.sk[k];
        // accept has advanced the epoch: the last full evaluation lies in this attempt
        if !(self.last_op || self.hot[k].td0)
            || self.osc_ix[k] != NO_OSC
            || sk.ev_at + 1 != self.epoch
        {
            return w;
        }
        let ws = if sk.hold != NO_HOLD { sk.hold } else { sk.bits };
        if ws != w {
            self.counters.stamp_commits += 1;
        }
        ws
    }

    /// Committed state for a transient point: hist[0], or (uic / no OP state) the OP rules on the
    /// current word.
    fn committed(&self, k: usize, hist0: &[f64], w: u8) -> LState {
        let c = self.load(k, hist0);
        if c.init {
            c
        } else {
            self.start_state(k, w, hist0)
        }
    }

    /// The OP last resort holds output `k` at its first value of the round
    /// and records the rule's value.
    #[cold]
    #[inline(never)]
    fn frz_hold(&mut self, k: usize, mut s: LState) -> LState {
        let f = &mut self.frz;
        if f.seen.len() <= k {
            f.seen.resize(k + 1, None);
        }
        f.seen[k] = Some(s.out.q);
        if f.held.len() <= k {
            f.held.resize(k + 1, None);
        }
        let q = *f.held[k].get_or_insert(s.out.q);
        s.out = Out::idle(q);
        s
    }

    fn trial(&mut self, k: usize, op: bool, hist0: &[f64], w: u8, cx: &StepCx) -> LState {
        if op {
            let s = self.op_state(k, w, hist0);
            if self.frz.on { self.frz_hold(k, s) } else { s }
        } else {
            self.stepped(k, hist0, w, cx).trial
        }
    }

    /// The committed state and `advance` of it to the word `w` at point `cx` (through the
    /// instance's [`TrialMemo`]).
    #[inline]
    fn stepped(&mut self, k: usize, hist0: &[f64], w: u8, cx: &StepCx) -> &TrialMemo {
        let b = self.st[k] as usize;
        let h = &hist0[b..b + NSTATE as usize];
        // spec 17.2: a TIMER's wait reads V(n2) at the last accepted point (slot S_U + 3)
        let v2 = if self.tmr[k].is_some_and(|c| c.n2) {
            h[S_U + 3]
        } else {
            0.0
        };
        let key = [
            h[MEMO_SLOTS[0]].to_bits(),
            h[MEMO_SLOTS[1]].to_bits(),
            h[MEMO_SLOTS[2]].to_bits(),
            h[MEMO_SLOTS[3]].to_bits(),
            h[MEMO_SLOTS[4]].to_bits(),
            v2.to_bits(),
            cx.t.to_bits(),
            cx.h.to_bits(),
        ];
        let m = &self.memo[k];
        let hit =
            m.valid && m.w == w && m.key[..6] == key[..6] && (m.quiet || m.key[6..] == key[6..]);
        if !hit {
            let c = self.committed(k, hist0, w);
            let (s, a) = self.advance(k, &c, w, v2, cx);
            let quiet = !matches!(self.logic[k].kind, Kind::PwmLatch | Kind::Timer)
                && !c.out.pending()
                && s == c
                && a == Activity::default();
            self.memo[k] = TrialMemo {
                mgen: self.memo[k].mgen.wrapping_add(1),
                key,
                w,
                valid: true,
                quiet,
                committed: c,
                trial: s,
                act: a,
            };
        }
        &self.memo[k]
    }

    /// The piece of a pin at `x`: slewing pins 0 linear, 1 source clamp, 2 sink clamp; pump
    /// pins 0 inside the clamp window, 1 above, 2 below (spec 6.2).
    #[inline]
    fn slew_piece(&self, p: &Pin, high: bool, x: &[f64]) -> u8 {
        let k = p.k as usize;
        let ramp = if p.inverted { self.sc_vr[k] } else { None };
        let vt = ramp.unwrap_or(if high { self.vhigh[k] } else { self.vlow[k] });
        let vo = x[p.o as usize] - x[self.com[k] as usize];
        piece_at(&p.kind, high, vt, vo)
    }

    /// The stamped n4/n5 states of COUNTER `k` with code `c` and count `s`.
    #[inline(never)]
    fn set_counter(&mut self, k: usize, c: u8, s: u32) {
        self.sc_q45[k] = (c >> 2) & 3;
        if let Some((p, _)) = self.pseudo[k] {
            self.sc_j[k] = s / p;
        }
    }

    /// COUNTER n4/n5 (spec 4.5): the phase current, rewritten at every load. Out of line, like the
    /// other COUNTER parts: inlined they cost every A-device load registers.
    #[inline(never)]
    fn stamp_ipins(&self, out: &mut [f64]) {
        for p in &self.ipins {
            let on = (self.sc_q45[p.k as usize] >> p.bit) & 1 != 0;
            let i = match self.pseudo[p.k as usize] {
                Some((_, iout)) if p.bit == 1 => {
                    iout * fs_ir::rnd::unit(f64::from(self.sc_j[p.k as usize]))
                }
                _ if on => super::config::COUNTER_IOUT,
                _ => 0.0,
            };
            out[p.rhs[0] as usize] = i;
            out[p.rhs[1] as usize] = -i;
        }
    }

    /// Stamps of every pin; with `check` (FSSPEC-2 S1) the number of slewing and clamped pump
    /// pins whose piece differs from the previous load's. `fast` (T1): a pin whose cells hold
    /// the stamp of its current code ([`ADevGroup::sc_cells`]) is not rewritten.
    fn stamp_iter(&mut self, x: &[f64], out: &mut [f64], check: bool, fast: bool) -> u32 {
        let mut changed = 0;
        if !self.ipins.is_empty() {
            self.stamp_ipins(out);
        }
        if self.sc_piece.len() != self.pins.len() {
            self.sc_piece = vec![0; self.pins.len()];
            self.sc_cells = vec![NO_STAMP; self.pins.len()];
        }
        let ADevGroup {
            pins,
            sc_piece,
            sc_cells,
            sc_q6,
            sc_q7,
            sc_vr,
            sc_dir,
            vhigh,
            vlow,
            com,
            ..
        } = self;
        for ((p, last), held) in pins
            .iter()
            .zip(sc_piece.iter_mut())
            .zip(sc_cells.iter_mut())
        {
            let k = p.k as usize;
            let high = if p.inverted { sc_q6[k] } else { sc_q7[k] };
            // a TIMER n6 ramp (spec 17.2) changes with t: its pin is never cached
            let ramp = if p.inverted { sc_vr[k] } else { None };
            if ramp.is_some() {
                *held = NO_STAMP;
            }
            let vt = ramp.unwrap_or(if high { vhigh[k] } else { vlow[k] });
            match p.kind {
                PinKind::Step {
                    r_hi,
                    r_lo,
                    m_iter,
                    m,
                    rhs,
                } => {
                    let code = u8::from(high);
                    if *held == code {
                        continue;
                    }
                    *held = if fast { code } else { NO_STAMP };
                    let r = if high { r_hi } else { r_lo };
                    if m_iter {
                        let g = 1.0 / r;
                        out[m[0] as usize] = g;
                        out[m[1] as usize] = -g;
                        out[m[2] as usize] = -g;
                        out[m[3] as usize] = g;
                    }
                    let i = vt / r;
                    out[rhs[0] as usize] = i;
                    out[rhs[1] as usize] = -i;
                }
                PinKind::Norton {
                    i_hi,
                    g_hi,
                    i_lo,
                    g_lo,
                    clamp,
                    gclamp: gc,
                    m,
                    rhs,
                } => {
                    let vo = x[p.o as usize] - x[com[k] as usize];
                    let piece = piece_at(&p.kind, high, vt, vo);
                    changed += u32::from(check && piece != *last);
                    *last = piece;
                    let (mut g, mut i) = if high { (g_hi, i_hi) } else { (g_lo, i_lo) };
                    // the rail clamp of the target state (continuous PWL, no NONCON)
                    if let Some((lo, hi)) = clamp {
                        if piece == 1 {
                            g += gc;
                            i += gc * hi;
                        } else if piece == 2 {
                            g += gc;
                            i += gc * lo;
                        }
                    }
                    out[m[0] as usize] = g;
                    out[m[1] as usize] = -g;
                    out[m[2] as usize] = -g;
                    out[m[3] as usize] = g;
                    out[rhs[0] as usize] = i;
                    out[rhs[1] as usize] = -i;
                }
                PinKind::Pump {
                    iout,
                    gclamp,
                    clamp,
                    m,
                    rhs,
                    ..
                } => {
                    let vo = x[p.o as usize] - x[com[k] as usize];
                    let piece = piece_at(&p.kind, high, vt, vo);
                    changed += u32::from(check && piece != *last);
                    *last = piece;
                    let mut i = iout * f64::from(sc_dir[k]);
                    // clamp: Rclamp to the violated limit (continuous PWL, no NONCON)
                    let mut gg = 0.0;
                    if let Some((lo, hi)) = clamp {
                        if vo > hi {
                            gg = gclamp;
                            i += gclamp * hi;
                        } else if vo < lo {
                            gg = gclamp;
                            i += gclamp * lo;
                        }
                        out[m[0] as usize] = gg;
                        out[m[1] as usize] = -gg;
                        out[m[2] as usize] = -gg;
                        out[m[3] as usize] = gg;
                    }
                    out[rhs[0] as usize] = i;
                    out[rhs[1] as usize] = -i;
                }
                PinKind::Slew {
                    g,
                    isrc,
                    isnk,
                    m,
                    rhs,
                    gsh_hi,
                    gsh_lo,
                    msh_iter,
                    msh,
                    ..
                } => {
                    // one-sided clamp (spec 6.2): source limit while the target is high, sink
                    // limit while it is low
                    let vo = x[p.o as usize] - x[com[k] as usize];
                    let piece = piece_at(&p.kind, high, vt, vo);
                    changed += u32::from(check && piece != *last);
                    *last = piece;
                    let code = u8::from(high) | (piece << 1);
                    if *held == code {
                        continue;
                    }
                    *held = if fast { code } else { NO_STAMP };
                    if msh_iter {
                        // state-dependent shunt (spec 6.2, adev2 sr_*)
                        let gs = if high { gsh_hi } else { gsh_lo };
                        out[msh[0] as usize] = gs;
                        out[msh[1] as usize] = -gs;
                        out[msh[2] as usize] = -gs;
                        out[msh[3] as usize] = gs;
                    }
                    let (gg, i) = match piece {
                        1 => (0.0, isrc),
                        2 => (0.0, -isnk),
                        _ => (g, g * vt),
                    };
                    out[m[0] as usize] = gg;
                    out[m[1] as usize] = -gg;
                    out[m[2] as usize] = -gg;
                    out[m[3] as usize] = gg;
                    out[rhs[0] as usize] = i;
                    out[rhs[1] as usize] = -i;
                }
            }
        }
        changed
    }

    /// Spec 16.2-16.4: the EXTOSC n1 currents at `x` for the committed type states (`sc_s`):
    /// charging `+Ic`, discharging `-Ic·duty/(1-duty)`, stopped a sink `(u1-Vlo)·Id/(Vhi-Vlo)`
    /// above Vlo, none at the OP; `Ic = m·base`, base `Icharge` or the n2 current
    /// `|Vextres - u2|/RT`, `m` from n3. Linearized at `x` (Newton). With `check`: the
    /// number of oscillators whose piece (mode, clamps, table segment) changed (FSSPEC-2 S1).
    fn stamp_osc(&mut self, x: &[f64], out: &mut [f64], op: bool, check: bool) -> u32 {
        let mut changed = 0;
        let ADevGroup { osc, sc_s, com, .. } = self;
        for o in osc.iter_mut() {
            let k = o.k as usize;
            let vc = x[com[k] as usize];
            let u1 = x[o.n1 as usize] - vc;
            let u2 = o.cfg.n2.map_or(0.0, |n| x[n as usize] - vc);
            let u3 = o.cfg.n3.map_or(0.0, |n| x[n as usize] - vc);
            // base current and d/du2
            let (base, db2, pb) = match o.cfg.icharge {
                Some(i) => (i, 0.0, 0),
                None => {
                    // the magnitude of the current through the internal resistor: an RT to
                    // com draws it out of n2, a current source pushes it in (spec 16.2)
                    let i = (o.cfg.vextres - u2) / super::config::OSC_RT;
                    if i >= 0.0 {
                        (i, -1.0 / super::config::OSC_RT, 0)
                    } else {
                        (-i, 1.0 / super::config::OSC_RT, 1)
                    }
                }
            };
            // multiplier and d/du3
            let (m, dm3, pm) = osc_mult(&o.cfg, u3);
            let (ic, di2, di3) = (m * base, m * db2, dm3 * base);
            let s = sc_s[k];
            let r = o.cfg.ratio;
            // F and its partials by u1, u2, u3; mode for the piece code
            let (f, a1, a2, a3, mode) = if op {
                (0.0, 0.0, 0.0, 0.0, 0)
            } else if !osc::enabled(s) {
                let span = o.vhi - o.vlo;
                let e = u1 - o.vlo;
                if e > 0.0 {
                    let q = r / span;
                    (-e * ic * q, -ic * q, -e * di2 * q, -e * di3 * q, 1)
                } else {
                    (0.0, 0.0, 0.0, 0.0, 2)
                }
            } else if s & osc::DIS != 0 {
                (-ic * r, 0.0, -di2 * r, -di3 * r, 3)
            } else {
                (ic, 0.0, di2, di3, 4)
            };
            let piece = mode | (pb << 3) | (pm << 4);
            changed += u32::from(check && piece != o.piece);
            o.piece = piece;
            let ac = a1 + a2 + a3;
            let row = [-a1, -a2, -a3, ac];
            for (j, v) in row.into_iter().enumerate() {
                out[o.m[j] as usize] = v;
                out[o.m[4 + j] as usize] = -v;
            }
            let i = f - (a1 * u1 + a2 * u2 + a3 * u3);
            out[o.rhs[0] as usize] = i;
            out[o.rhs[1] as usize] = -i;
        }
        changed
    }

    /// [`Self::code`] of a COUNTER from the code `c` of its n6 and n7.
    #[inline(never)]
    fn counter_code(&self, k: usize, s: &LState, ph: Ph, c: u8) -> u8 {
        // the n4/n5 current outputs (spec 4.5): a count step may switch them alone
        let l = &self.logic[k];
        let n5 = match self.pseudo[k] {
            // a new draw changes the stamp: its parity stands for it (one draw per point)
            Some((p, _)) => (s.s / p) & 1 != 0,
            None => l.n5_clk(s.s, ph.clk),
        };
        c | (u8::from(l.n4_off(s.s, ph.off)) << 2) | (u8::from(n5) << 3)
    }

    /// The stamped targets of a state as a code `q | n6 << 1`.
    #[inline]
    fn code(&self, k: usize, op: bool, s: &LState, ph: Ph) -> u8 {
        if self.logic[k].kind == Kind::PhaseDet {
            return (self.pump_dir(k, s) + 1) as u8;
        }
        let c = u8::from(s.out.q) | (u8::from(self.n6_at(k, op, s, ph.off)) << 1);
        if self.logic[k].kind == Kind::Counter {
            self.counter_code(k, s, ph, c)
        } else {
            c
        }
    }

    /// Spec 4.5: while N is not frozen, set each run-time `cycles` instance's N (and
    /// the phases that depend on it) from iterate `x`; an invalid value keeps the last N and is
    /// remembered ([`Self::cyc_last_bad`]). A change of any N starts a new exact-skip epoch
    /// (the skip assumes the logic constants of the last full evaluation).
    fn cycles_at(&mut self, x: &[f64]) {
        let mut changed = false;
        for j in 0..self.cyc_ix.len() {
            let k = self.cyc_ix[j] as usize;
            let Some(c) = &self.cyc_prog[k] else { continue };
            let n = c.cycles(x);
            self.cyc_last_bad[k] = n.is_none();
            if let Some(n) = n {
                if n != self.logic[k].cycles {
                    let (width, off) = counter_phases(n, c.duty, c.offset);
                    let l = &mut self.logic[k];
                    l.cycles = n;
                    l.width = width;
                    l.off = off;
                    // the trial memo is keyed by the committed state and the word, not by N:
                    // a new N invalidates it (and with it the quiet record of the cross-epoch
                    // skip and the quiet accept, which both require a valid entry)
                    self.memo[k].valid = false;
                    changed = true;
                }
            }
        }
        if changed {
            self.epoch += 1;
        }
    }

    /// COUNTER phase starts at iterate `x` (spec 4.5): Phi2 from the run-time `offset` when given as an
    /// expression, else the constant `logic.off` (also for every other type, which ignores it).
    #[inline(always)]
    fn off_at(&self, k: usize, x: &[f64]) -> Ph {
        let l = &self.logic[k];
        if self.any_off {
            let off = match &self.off_prog[k] {
                Some(p) => p.off(x, l.cycles),
                None => l.off,
            };
            let clk = self.clk_prog[k].as_ref().map_or(0, |p| p.off(x, l.cycles));
            return Ph { off, clk };
        }
        Ph { off: l.off, clk: 0 }
    }

    /// PHASEDET (spec 4.6): UP − DN while the enable n3 is high (or tied to com); the word of
    /// the state is its own input word (`prev` of a trial state).
    #[inline]
    fn pump_dir(&self, k: usize, s: &LState) -> i8 {
        let en = self.read[k] & pin::PD_EN == 0 || s.prev & pin::PD_EN != 0;
        if !en {
            return 0;
        }
        (s.s & 1) as i8 - ((s.s >> 1) & 1) as i8
    }

    /// The n6 target: `Logic::n6`, except in the OP of a DFLOP/SRFLOP, where n6 shows the
    /// complement of the delay-line start `dl0` while n7 shows the latch (spec 7.1; probes
    /// adev2 ic_flops, ic_negref, ic_values, ic_slew: with ic = 5, Vhigh = 5 both pins are high
    /// at the OP; with Ref < 0 and no ic both are low).
    #[inline]
    fn n6_at(&self, k: usize, op: bool, s: &LState, off: u32) -> bool {
        match self.logic[k].kind {
            Kind::DFlop | Kind::SrFlop if op => !self.dl0[k],
            _ => self.logic[k].n6_off(s.s, s.out.q, off),
        }
    }

    /// Counters of the guards (for tests and the log).
    pub fn counters(&self) -> Counters {
        self.counters
    }
}

/// Spec 11: the chatter window of the instance with first state slot `b` at an accepted point
/// (from `hist0`, into `s0`); returns the chattering windows so far.
#[inline]
fn chatter_window(h: &[f64], s0: &mut [f64], b: usize, fired: bool) -> u32 {
    let mut fires = rd(h, b + S_WFIRE) + u32::from(fired);
    let mut pts = rd(h, b + S_WPTS) + 1;
    let mut chat = rd(h, b + S_CHAT);
    if pts >= CHATTER_WINDOW {
        if 2 * fires > CHATTER_WINDOW {
            chat += 1;
        }
        fires = 0;
        pts = 0;
    }
    s0[b + S_WFIRE] = f64::from(fires);
    s0[b + S_WPTS] = f64::from(pts);
    s0[b + S_CHAT] = f64::from(chat);
    chat
}

/// The piece of a pin (see [`ADevGroup::slew_piece`]) from its target level `vt` and its output
/// voltage `vo` (minus com).
#[inline]
fn piece_at(kind: &PinKind, high: bool, vt: f64, vo: f64) -> u8 {
    match *kind {
        PinKind::Slew { g, isrc, isnk, .. } => {
            let ilin = g * (vt - vo);
            if high && ilin > isrc {
                1
            } else if !high && ilin < -isnk {
                2
            } else {
                0
            }
        }
        // the clamp of a PHASEDET pump: Rclamp to the violated limit (spec 6.2)
        PinKind::Pump {
            clamp: Some((lo, hi)),
            ..
        } => {
            if vo > hi {
                1
            } else if vo < lo {
                2
            } else {
                0
            }
        }
        // the rail clamp of the current-source stage (spec 6.4): only the target state's side
        PinKind::Norton {
            clamp: Some((lo, hi)),
            ..
        } => {
            if high && vo > hi {
                1
            } else if !high && vo < lo {
                2
            } else {
                0
            }
        }
        PinKind::Step { .. }
        | PinKind::Pump { clamp: None, .. }
        | PinKind::Norton { clamp: None, .. } => 0,
    }
}

/// Trapezoidal current of a linear charge at accept (the core's formulas): order 1
/// `ag0·q0 + ag1·q1`, order 2 `−i1·ag1 + ag0·(q0 − q1)`.
#[inline]
fn slew_flow(cx: &StepCx, q0: f64, q1: f64, i1: f64) -> f64 {
    let ag = &cx.ag;
    if cx.order == 1 {
        ag[0] * q0 + ag[1] * q1
    } else {
        -i1 * ag[1] + ag[0] * (q0 - q1)
    }
}

/// SPICE's trapezoidal LTE factors (the core's `TRAP_FACTOR`).
const TRAP_FACTOR: [f64; 2] = [0.5, 0.08333333333];

/// Spec 6.2.1: step estimate of one slew capacitor with charges `q = [q0, q1, q2, q3]` (this
/// point first) and currents `i0, i1`, the core's LTE form (divided differences
/// over `cx.delta_old`, `r = trtol·tol/max(abstol, factor·|d|)`, one root) with its own
/// tolerances: `tol = max(REL·(max(|i0|, |i1|) + xtra), REL·max(|q0|, |q1|)/h)`.
fn slew_lte(cx: &StepCx, q: [f64; 4], i0: f64, i1: f64, xtra: f64) -> f64 {
    use fs_spec::fmax;
    let rel = fs_spec::defaults::ADEV_SLEW_LTE_REL.value;
    let ord = if cx.order <= 1 { 1 } else { 2 };
    let dl = &cx.delta_old;
    let h = dl[0];
    let vtol = rel * (fmax(i0.abs(), i1.abs()) + xtra);
    let ctol = rel * fmax(q[0].abs(), q[1].abs()) / h;
    let tol = fmax(vtol, ctol);
    let d0 = (q[0] - q[1]) / dl[0];
    let d1 = (q[1] - q[2]) / dl[1];
    let (d, factor) = if ord == 1 {
        ((d0 - d1) / (dl[0] + dl[1]), TRAP_FACTOR[0])
    } else {
        let d2 = (q[2] - q[3]) / dl[2];
        let e0 = (d0 - d1) / (dl[0] + dl[1]);
        let e1 = (d1 - d2) / (dl[1] + dl[2]);
        ((e0 - e1) / (dl[0] + dl[1] + dl[2]), TRAP_FACTOR[1])
    };
    let r = cx.run.trtol * tol / fmax(cx.run.abstol, factor * d.abs());
    if ord == 1 { r } else { r.sqrt() }
}

/// Spec 5.4.1: the tripdt bound of one slewing pin after an accepted point, from its output
/// voltage `v1` there and `v0` at the point before (`h` apart). Inside the open band `(lo, hi)`:
/// `tripdt`. Outside, moving towards the band: the linearly extrapolated time to its edge, at
/// least `tripdt` (the next point lands at the edge, the steps from there are tripdt). Else none.
/// With `rate > 0` (implicit tripdt, spec 5.4.2) only while `|v1 − v0| ≥ rate·h`: a settled or
/// held output gives no bound.
fn band_limit(v1: f64, v0: f64, h: f64, (lo, hi): (f64, f64), tripdt: f64, rate: f64) -> f64 {
    // NaN h or voltages: no bound
    if rate > 0.0 && !((v1 - v0).abs() >= rate * h) {
        return f64::INFINITY;
    }
    if lo < v1 && v1 < hi {
        return tripdt;
    }
    if h.is_nan() || h <= 0.0 {
        return f64::INFINITY;
    }
    let slope = (v1 - v0) / h;
    let d = if v1 <= lo && slope > 0.0 {
        (lo - v1) / slope
    } else if v1 >= hi && slope < 0.0 {
        (hi - v1) / slope
    } else {
        return f64::INFINITY;
    };
    // fmax(NaN, tripdt) would bound by tripdt: non-finite voltages give no bound
    if d.is_nan() {
        return f64::INFINITY;
    }
    fs_spec::fmax(d, tripdt)
}

/// Spec 16.2: the multiplier `m(u3)` (n3 tied: 1; a table: piecewise linear, clamped at the ends;
/// else `max(0, u3)`), its slope and a piece index.
fn osc_mult(c: &OscCfg, u3: f64) -> (f64, f64, u32) {
    if c.n3.is_none() {
        return (1.0, 0.0, 0);
    }
    let t = &c.table;
    if t.is_empty() {
        return if u3 > 0.0 {
            (u3, 1.0, 0)
        } else {
            (0.0, 0.0, 1)
        };
    }
    let n = t.len();
    if u3 <= t[0].0 {
        return (t[0].1, 0.0, 0);
    }
    if u3 >= t[n - 1].0 {
        return (t[n - 1].1, 0.0, n as u32);
    }
    // first segment whose right end lies above u3
    let j = t.iter().position(|p| p.0 > u3).unwrap_or(n - 1);
    let ((x0, y0), (x1, y1)) = (t[j - 1], t[j]);
    let sl = (y1 - y0) / (x1 - x0);
    (y0 + sl * (u3 - x0), sl, j as u32)
}

/// Spec 16: the cells of one EXTOSC's analog part.
fn plan_osc(cx: &mut dyn PlanCx, c: &Cfg, k: u32, o: &OscCfg) -> Osc {
    let (i, com, n1) = (c.inst, c.com, c.inp[0]);
    let cols = [Some(n1), o.n2, o.n3, Some(com)];
    let mut m = [crate::api::DISCARD; 8];
    for (r, row) in [n1, com].into_iter().enumerate() {
        for (j, col) in cols.iter().enumerate() {
            if let Some(col) = col {
                m[4 * r + j] = cx.matrix(i, row, *col, Class::Iter);
            }
        }
    }
    let rhs = [cx.rhs(i, n1, Class::Iter), cx.rhs(i, com, Class::Iter)];
    let quad = |cx: &mut dyn PlanCx, a: UnknownId| {
        [
            cx.matrix(i, a, a, Class::Const),
            cx.matrix(i, a, com, Class::Const),
            cx.matrix(i, com, a, Class::Const),
            cx.matrix(i, com, com, Class::Const),
        ]
    };
    let gsh = quad(cx, n1);
    let (rt, rt_rhs) = match o.n2 {
        Some(n2) => (
            quad(cx, n2),
            [cx.rhs(i, n2, Class::Const), cx.rhs(i, com, Class::Const)],
        ),
        None => ([crate::api::DISCARD; 4], [crate::api::DISCARD; 2]),
    };
    Osc {
        k,
        cfg: o.clone(),
        n1,
        vhi: c.thr,
        vlo: c.thr_lo,
        m,
        rhs,
        gsh,
        rt,
        rt_rhs,
        piece: u32::MAX,
    }
}

/// The cells whose contributions sum to the current into output pin `p` (its stage between
/// `o` and com, without the capacitor): the `o`-row cells, or with `o` on ground the com-row
/// cells negated (the stage is a two-terminal element). Unallocated cells are skipped.
fn pin_cells(p: &Pin, sink: &mut dyn FnMut(Class, CellId, f64)) {
    let (r, sg) = if p.o == fs_ir::GROUND {
        (1, -1.0)
    } else {
        (0, 1.0)
    };
    let mut put = |cl: Class, c: CellId| {
        if c != crate::api::DISCARD {
            sink(cl, c, sg);
        }
    };
    let (m, rhs, m_cl, msh) = match p.kind {
        PinKind::Step { m_iter, m, rhs, .. } => {
            let cl = if m_iter { Class::Iter } else { Class::Const };
            (m, rhs, cl, None)
        }
        PinKind::Norton { m, rhs, .. } => (m, rhs, Class::Iter, None),
        PinKind::Pump { m, rhs, msh, .. } => (m, rhs, Class::Iter, Some((msh, Class::Const))),
        PinKind::Slew {
            m,
            rhs,
            msh,
            msh_iter,
            ..
        } => {
            let cl = if msh_iter { Class::Iter } else { Class::Const };
            (m, rhs, Class::Iter, Some((msh, cl)))
        }
    };
    put(m_cl, m[2 * r]);
    put(m_cl, m[2 * r + 1]);
    put(Class::Iter, rhs[r]);
    if let Some((msh, cl)) = msh {
        put(cl, msh[2 * r]);
        put(cl, msh[2 * r + 1]);
    }
}

/// The pin's stage cells and whether it declared its own capacitor (`cpin`, or the slewing
/// stage's `CS`; the pin's probe current includes it).
fn plan_pin(cx: &mut dyn PlanCx, c: &Cfg, o: UnknownId, inverted: bool) -> (PinKind, bool) {
    let (i, com) = (c.inst, c.com);
    let quad = |cx: &mut dyn PlanCx, a: UnknownId, b: UnknownId, cl: Class| {
        [
            cx.matrix(i, a, a, cl),
            cx.matrix(i, a, b, cl),
            cx.matrix(i, b, a, cl),
            cx.matrix(i, b, b, cl),
        ]
    };
    let mut cap = false;
    let kind = match c.stage {
        StageCfg::Step { r_hi, r_lo, cpin } => {
            let m_iter = r_hi.to_bits() != r_lo.to_bits();
            let cl = if m_iter { Class::Iter } else { Class::Const };
            let m = quad(cx, o, com, cl);
            let rhs = [cx.rhs(i, o, Class::Iter), cx.rhs(i, com, Class::Iter)];
            if cpin > 0.0 {
                cap = true;
                cx.capacitance(i, o, com, cpin, true);
            }
            PinKind::Step {
                r_hi,
                r_lo,
                m_iter,
                m,
                rhs,
            }
        }
        StageCfg::Norton {
            i_hi,
            g_hi,
            i_lo,
            g_lo,
            clamp,
            gclamp,
            cpin,
        } => {
            let m = quad(cx, o, com, Class::Iter);
            let rhs = [cx.rhs(i, o, Class::Iter), cx.rhs(i, com, Class::Iter)];
            if cpin > 0.0 {
                cap = true;
                cx.capacitance(i, o, com, cpin, true);
            }
            PinKind::Norton {
                i_hi,
                g_hi,
                i_lo,
                g_lo,
                clamp,
                gclamp,
                m,
                rhs,
            }
        }
        StageCfg::Pump {
            iout,
            gclamp,
            clamp,
            cpin,
        } => {
            let m = if clamp.is_some() {
                quad(cx, o, com, Class::Iter)
            } else {
                [crate::api::DISCARD; 4]
            };
            let rhs = [cx.rhs(i, o, Class::Iter), cx.rhs(i, com, Class::Iter)];
            let msh = quad(cx, o, com, Class::Const);
            if cpin > 0.0 {
                cap = true;
                cx.capacitance(i, o, com, cpin, true);
            }
            PinKind::Pump {
                iout,
                gclamp,
                clamp,
                m,
                rhs,
                msh,
            }
        }
        StageCfg::Slew {
            g,
            isrc,
            isnk,
            gsh_hi,
            gsh_lo,
            lte: lte_ctl,
        } => {
            // the slewing capacitor is not LTE-controlled (spec 6.2, measured t04/t05)
            cap = true;
            cx.capacitance(i, o, com, CS, false);
            let m = quad(cx, o, com, Class::Iter);
            let rhs = [cx.rhs(i, o, Class::Iter), cx.rhs(i, com, Class::Iter)];
            let msh_iter = gsh_hi.to_bits() != gsh_lo.to_bits();
            let msh = if msh_iter {
                quad(cx, o, com, Class::Iter)
            } else if gsh_hi > 0.0 {
                quad(cx, o, com, Class::Const)
            } else {
                [crate::api::DISCARD; 4]
            };
            // spec 6.2.1: with both shunts given LTspice controls the slew capacitor's LTE (own
            // tolerances, strict acceptance); state: its charge and current per accepted point.
            // The default 1e-12 S shunts (no Rhigh/Rlow/Rout) do not count
            // (counting them LTE-controlled every plain gate output, td drift).
            let both = lte_ctl;
            let lte = if both { cx.states(i, 2) } else { NO_LTE };
            let lte_xtra = if both {
                fs_spec::defaults::ADEV_SLEW_LTE_SHUNT.value * (isrc / gsh_hi + isnk / gsh_lo)
            } else {
                0.0
            };
            // spec 5.4.1 (q1): with tripdt the step is at most tripdt while the output
            // is inside 10 %..90 % of the clamped range [Vlow + Isnk/G, Vhigh − Isrc/G]; the
            // slot holds v_o − v_com at the accepted point (none without tripdt).
            // With a given tripdt only Q has the band, _Q only when Q is not driven
            // (tied to com); probes slowprof/tbprobe.py b/j (Q and _Q) vs h/k (_Q only)
            let q_band_only = c.band_dt > 0.0 && c.outs[0].is_some();
            let band = if c.tripdt > 0.0 && !(inverted && q_band_only) {
                cx.states(i, 1)
            } else {
                NO_BAND
            };
            let (cl_lo, cl_hi) = (c.vlow + isnk / g, c.vhigh - isrc / g);
            let edge = 0.1 * (cl_hi - cl_lo);
            // spec 5.4.2: an implicit tripdt bounds by the edge in progress (isrc/CS = swing/Trise)
            let edge_t = if c.tripdt_implicit {
                let q = (c.vhigh - c.vlow) * CS;
                [q / isrc, q / isnk]
            } else {
                [0.0; 2]
            };
            PinKind::Slew {
                g,
                isrc,
                isnk,
                m,
                rhs,
                gsh_hi,
                gsh_lo,
                msh_iter,
                msh,
                lte,
                lte_xtra,
                band,
                band_lo: cl_lo + edge,
                band_hi: cl_hi - edge,
                edge_t,
            }
        }
    };
    (kind, cap)
}

/// A gate, SCHMITT or flop: its output edge has the time of an input crossing.
fn edge_kind(k: Kind) -> bool {
    matches!(
        k,
        Kind::Buf | Kind::And | Kind::Or | Kind::Xor | Kind::Schmitt | Kind::DFlop | Kind::SrFlop
    )
}

/// The OP last-resort decision freeze of a group's outputs.
#[derive(Clone, Debug, Default)]
struct Freeze {
    on: bool,
    held: Vec<Option<bool>>,
    seen: Vec<Option<bool>>,
    saved: Option<Counters>,
}

/// Every [`ADevGroup`] field that loads (`eval_iter`, `consistency`, the cycle
/// measurement) write and later loads read, saved by `Group::work_save` before the OP last
/// resort and put back by `Group::work_restore` on its fallback. What describes the core's T1
/// ITER cell array rather than the group (api.rs exact-skip contract: the exact-skip epoch and
/// the held stamp codes `sc_cells`) is not restored but invalidated: the restore starts a new
/// epoch (no record survives) and forgets every held stamp, because the array holds the values
/// of the discarded rounds' last loads, not those at the save.
struct Work {
    logic: Vec<Logic>,
    last_op: bool,
    cyc_seen_op: bool,
    cyc_last_bad: Vec<bool>,
    ep_key: [u64; 3],
    memo: Vec<TrialMemo>,
    hot: Vec<Hot>,
    sk: Vec<Sk>,
    sc_vr: Vec<Option<f64>>,
    sc_dir: Vec<i8>,
    sc_hold_at: Vec<u32>,
    sc_piece: Vec<u8>,
    sc_q7: Vec<bool>,
    sc_q6: Vec<bool>,
    sc_q45: Vec<u8>,
    sc_j: Vec<u32>,
    sc_s: Vec<u32>,
}

impl Group for ADevGroup {
    fn memory(&self) -> crate::memory::Memory {
        crate::memory::Memory::Own
    }
    /// The transition under way (posted again as a break point), the marks that decline a run, the
    /// output firings and voltages of the ring damping. The counters of the diagnostics start new.
    fn memory_save(&self, sink: &mut dyn FnMut(InstId, Pack)) {
        for k in 0..self.n {
            let mut p = Pack::default();
            p.f(self.te_committed[k]);
            p.b(self.mhit[k]).b(self.mcap[k]).b(self.cskip[k]);
            p.b(self.tmr_long[k]).b(self.ic1_bad[k]);
            p.u(u64::from(self.cyc_fail[k])).b(self.cyc_last_bad[k]);
            if !self.ring.is_empty() {
                p.u(u64::from(self.ring_fl[k]));
                for v in &self.ring_v[self.ring_ix[k] as usize..self.ring_ix[k + 1] as usize] {
                    p.f(v[0]).f(v[1]).f(v[2]);
                }
            }
            sink(self.inst[k], p);
        }
    }
    fn memory_load(
        &mut self,
        inst: InstId,
        t: f64,
        w: &mut Unpack,
        _s0: &mut [f64],
    ) -> Result<(), String> {
        let k = (self.inst.iter().position(|&i| i == inst)).ok_or("no such A-device")?;
        let te = w.f()?;
        (self.te_committed[k], self.staged_te[k]) = (te, te);
        self.to_post[k] = te > t;
        let (hit, cap, skip, long) = (w.b()?, w.b()?, w.b()?, w.b()?);
        (self.mhit[k], self.staged_mhit[k]) = (hit, hit);
        (self.mcap[k], self.staged_mcap[k]) = (cap, cap);
        (self.cskip[k], self.staged_cskip[k]) = (skip, skip);
        (self.tmr_long[k], self.staged_tmr_long[k]) = (long, long);
        // `begin_phase` saw no load of an operating point: the saved run had its own
        self.ic1_bad[k] = w.b()?;
        self.cyc_fail[k] = u8::try_from(w.u()?).map_err(|_| "a mark of the counter is wrong")?;
        self.cyc_last_bad[k] = w.b()?;
        if !self.ring.is_empty() {
            let fl = u8::try_from(w.u()?).map_err(|_| "a mark of the ring damping is wrong")?;
            (self.ring_fl[k], self.staged_ring_fl[k]) = (fl, fl);
            for i in self.ring_ix[k] as usize..self.ring_ix[k + 1] as usize {
                let v = [w.f()?, w.f()?, w.f()?];
                (self.ring_v[i], self.staged_ring_v[i]) = (v, v);
            }
            let full = (1u8 << RING_FLIPS) - 1;
            if fl & full == full && self.ring_ix[k] < self.ring_ix[k + 1] {
                self.ring_armed.push(k as u32);
            }
        }
        w.end()
    }
    fn op_freeze(&mut self, cmd: FreezeCmd) -> FreezeTally {
        let f = &mut self.frz;
        let mut t = FreezeTally::default();
        match cmd {
            FreezeCmd::Start | FreezeCmd::End => {
                *f = Freeze {
                    saved: f.saved,
                    ..Freeze::default()
                };
                if cmd == FreezeCmd::Start {
                    t.seen = self.n;
                }
            }
            FreezeCmd::On => f.on = true,
            FreezeCmd::Off => f.on = false,
            FreezeCmd::Check => {
                if f.held.len() < f.seen.len() {
                    f.held.resize(f.seen.len(), None);
                }
                for (k, s) in f.seen.iter().enumerate() {
                    if let Some(q) = *s {
                        t.seen += 1;
                        if f.held[k] != Some(q) {
                            t.changed += 1;
                        }
                        f.held[k] = Some(q);
                    }
                }
                f.seen.clear();
                t.held = f.held.iter().filter(|h| h.is_some()).count();
                t.sig =
                    f.held
                        .iter()
                        .enumerate()
                        .fold(0xcbf2_9ce4_8422_2325, |s, (k, h)| match h {
                            Some(q) => (s ^ (((k as u64) << 1) | u64::from(*q)))
                                .wrapping_mul(0x0000_0100_0000_01b3),
                            None => s,
                        });
            }
        }
        t
    }

    fn diag_save(&mut self) {
        self.frz.saved = Some(self.counters);
    }

    fn diag_restore(&mut self) {
        if let Some(c) = self.frz.saved.take() {
            self.counters = c;
        }
    }

    #[cold]
    fn work_save(&mut self) {
        self.work_saved = Some(Box::new(Work {
            logic: self.logic.clone(),
            last_op: self.last_op,
            cyc_seen_op: self.cyc_seen_op,
            cyc_last_bad: self.cyc_last_bad.clone(),
            ep_key: self.ep_key,
            memo: self.memo.clone(),
            hot: self.hot.clone(),
            sk: self.sk.clone(),
            sc_vr: self.sc_vr.clone(),
            sc_dir: self.sc_dir.clone(),
            sc_hold_at: self.sc_hold_at.clone(),
            sc_piece: self.sc_piece.clone(),
            sc_q7: self.sc_q7.clone(),
            sc_q6: self.sc_q6.clone(),
            sc_q45: self.sc_q45.clone(),
            sc_j: self.sc_j.clone(),
            sc_s: self.sc_s.clone(),
        }));
    }

    #[cold]
    fn work_restore(&mut self) {
        if let Some(w) = self.work_saved.take() {
            let w = *w;
            self.logic = w.logic;
            self.last_op = w.last_op;
            self.cyc_seen_op = w.cyc_seen_op;
            self.cyc_last_bad = w.cyc_last_bad;
            self.epoch += 1;
            self.ep_key = w.ep_key;
            self.memo = w.memo;
            self.hot = w.hot;
            self.sk = w.sk;
            self.sc_vr = w.sc_vr;
            self.sc_dir = w.sc_dir;
            self.sc_hold_at = w.sc_hold_at;
            self.sc_piece = w.sc_piece;
            self.sc_cells.fill(NO_STAMP);
            self.sc_q7 = w.sc_q7;
            self.sc_q6 = w.sc_q6;
            self.sc_q45 = w.sc_q45;
            self.sc_j = w.sc_j;
            self.sc_s = w.sc_s;
        }
    }

    /// FSSPEC-2 S1 inside the load: at iteration 2 an implicit instance whose stamped code
    /// changes reports NONCON (Td > 0: the stamps do not depend on x within the step), and with
    /// `IterCx::lin_check` a slewing or clamped pump pin that changes its piece reports
    /// `lin_fail`.
    fn lin_check(&self) -> bool {
        true
    }

    /// FSSPEC-2 S1: the stamps are piecewise constant in the inputs (the stamped
    /// target code of the trial state) and, for slewing pins, piecewise linear in
    /// the output voltage (linear or clamped piece). Within one code and piece the stamp is
    /// exact (residual 0), so x1 passes iff every instance's trial code from the input word at
    /// x1 equals the code of the last load, no branch hold is active, and every slewing pin
    /// stays on the piece of the last load.
    fn consistency(&mut self, cx: &IterCx, x: &[f64], st: &mut crate::api::States) -> Option<bool> {
        if self.sc_piece.len() != self.pins.len() {
            // no load yet
            return Some(false);
        }
        // spec 16: the EXTOSC currents are nonlinear in the iterate (not piecewise constant)
        if !self.osc.is_empty() {
            return Some(false);
        }
        // spec 4.5: a run-time COUNTER N that x would change
        if self.cyc_ix.iter().any(|&k| {
            let k = k as usize;
            self.cyc_prog[k]
                .as_ref()
                .is_some_and(|c| c.cycles(x) != Some(self.logic[k].cycles))
        }) {
            return Some(false);
        }
        let op = matches!(cx.mode.phase, Phase::DcOp | Phase::TranOp);
        for k in 0..self.n {
            if self.sk[k].hold != NO_HOLD {
                return Some(false);
            }
            let raw = self.bits(k, x, None);
            let raw = self.pred_word(k, raw, op, [st.hist[0], st.hist[1]], cx.step, None);
            let tr = self.trial(k, op, st.hist[0], raw, cx.step);
            let last =
                u8::from(self.sc_q7[k]) | (u8::from(self.sc_q6[k]) << 1) | (self.sc_q45[k] << 2);
            // PHASEDET codes are pump directions, not q bits: never equal here (conservative)
            if self.code(k, op, &tr, self.off_at(k, x)) != last {
                return Some(false);
            }
        }
        for (pi, p) in self.pins.iter().enumerate() {
            let k = p.k as usize;
            let high = if p.inverted {
                self.sc_q6[k]
            } else {
                self.sc_q7[k]
            };
            if self.slew_piece(p, high, x) != self.sc_piece[pi] {
                return Some(false);
            }
        }
        Some(true)
    }

    /// Small signal: the DC load at the OP is the small-signal model.
    /// A group with a PWMLATCH declines (`core:ac:lt:adev`, also for `.noise`): its OP state
    /// (reset, spec 15.5) is not measured against LTspice, and the output level it fixes sets
    /// the operating point every other device is linearized at.
    fn ac_support(&self) -> crate::api::AcSupport {
        if self
            .logic
            .iter()
            .any(|l| matches!(l.kind, Kind::PwmLatch | Kind::ExtOsc | Kind::Timer))
        {
            crate::api::AcSupport::No
        } else {
            crate::api::AcSupport::Static
        }
    }
    /// LTspice gives A-devices no noise, their output resistances included (probes
    /// `tests/decks/noise/nz_adev`, `nz_adev2`: AND, OR, XOR, SCHMITT, DFLOP, SRFLOP, COUNTER, BUF
    /// with Cout; `nz_pdet`: PHASEDET). The kinds without `.ac` ([`Group::ac_support`]) decline.
    fn noise_support(&self) -> bool {
        true
    }
    /// LTspice 17.2.4 writes per A-device I8 (into com) always, then I7 / I6 for n7 / n6 not
    /// on com, each output its own stage current incl. its capacitor (fixtures devprobe adp_*)
    /// The core forms them from the stage cells in every analysis.
    fn current_probes(&self, sink: &mut dyn FnMut(InstId, &'static str)) {
        for &(k, p) in &self.probe {
            let name = match p {
                NO_PIN => "I8",
                p if self.pins[p as usize].inverted => "I6",
                _ => "I7",
            };
            sink(self.inst[k as usize], name);
        }
    }
    fn probes_from_cells(&self) -> bool {
        true
    }
    fn ac_probe(&self, k: usize) -> crate::api::AcProbe {
        match self.probe[k].1 {
            // com is terminal 8: the instance's row sum there (KCL over the element at ground)
            NO_PIN => crate::api::AcProbe::Terminal(7),
            _ => crate::api::AcProbe::Cells,
        }
    }
    fn ac_probe_cells(&self, k: usize, sink: &mut dyn FnMut(Class, CellId, f64)) {
        let p = self.probe[k].1;
        if p != NO_PIN {
            pin_cells(&self.pins[p as usize], sink);
        }
    }
    fn probe_caps(&self, k: usize, sink: &mut dyn FnMut(u32, f64)) {
        let p = self.probe[k].1;
        if p != NO_PIN && self.pins[p as usize].cap != NO_CAP {
            // declared as capacitance(o, com): the current into o
            sink(self.pins[p as usize].cap, 1.0);
        }
    }
    fn eval_const(&self, out: &mut [f64]) {
        for p in &self.pins {
            match p.kind {
                PinKind::Step {
                    r_hi, m_iter, m, ..
                } if !m_iter => {
                    let g = 1.0 / r_hi;
                    out[m[0] as usize] = g;
                    out[m[1] as usize] = -g;
                    out[m[2] as usize] = -g;
                    out[m[3] as usize] = g;
                }
                PinKind::Slew {
                    gsh_hi,
                    msh_iter,
                    msh,
                    ..
                } if !msh_iter && gsh_hi > 0.0 => {
                    out[msh[0] as usize] = gsh_hi;
                    out[msh[1] as usize] = -gsh_hi;
                    out[msh[2] as usize] = -gsh_hi;
                    out[msh[3] as usize] = gsh_hi;
                }
                PinKind::Pump { msh, .. } => {
                    let g = super::config::PUMP_GSH;
                    out[msh[0] as usize] = g;
                    out[msh[1] as usize] = -g;
                    out[msh[2] as usize] = -g;
                    out[msh[3] as usize] = g;
                }
                _ => {}
            }
        }
        // spec 16.2/16.3: the EXTOSC n1 shunt and n2 Thevenin source
        for o in &self.osc {
            let g = super::config::OSC_GSH;
            for (c, v) in o.gsh.iter().zip([g, -g, -g, g]) {
                out[*c as usize] = v;
            }
            let g = 1.0 / super::config::OSC_RT;
            for (c, v) in o.rt.iter().zip([g, -g, -g, g]) {
                out[*c as usize] = v;
            }
            let i = o.cfg.vextres * g;
            out[o.rt_rhs[0] as usize] = i;
            out[o.rt_rhs[1] as usize] = -i;
        }
    }

    fn eval_iter(
        &mut self,
        tier: Tier,
        cx: &IterCx,
        x: &[f64],
        st: &mut crate::api::States,
        out: &mut [f64],
        dec: &mut Decisions,
    ) -> Result<IterStatus, EvalError> {
        let op = matches!(cx.mode.phase, Phase::DcOp | Phase::TranOp);
        self.last_op = op;
        let mut status = IterStatus::default();
        // T1 exact-skip: a new epoch unless this load has the step key of the
        // last one (T0 never skips)
        let fast = tier == Tier::Fast;
        let key = [cx.step.t.to_bits(), cx.step.h.to_bits(), u64::from(op)];
        if !fast || key != self.ep_key {
            self.epoch += 1;
        }
        self.ep_key = key;
        // spec 4.5: run-time COUNTER cycles follow the iterate during operating points
        // and during the transient (LTspice switches N at once, counter_vcycles)
        if !self.cyc_ix.is_empty() {
            if !self.cyc_frozen {
                self.cyc_seen_op |= op;
            }
            self.cycles_at(x);
        }
        for k in 0..self.n {
            let raw = self.bits(k, x, Some(dec));
            let raw = self.pred_word(k, raw, op, [st.hist[0], st.hist[1]], cx.step, Some(dec));
            // spec 4.5: a run-time COUNTER offset is read at every iterate (no skip)
            let dyn_off =
                self.any_off && (self.off_prog[k].is_some() || self.clk_prog[k].is_some());
            let off = self.off_at(k, x);
            let (td0, b, d) = {
                let h = &self.hot[k];
                (h.td0, h.st as usize, h.dec_out as usize)
            };
            let implicit = op || td0;
            // Skip: the last full evaluation lies in this epoch (same committed state, step and
            // phase) with the same input word, and the word history is at its fixed point (no
            // hold, the last three words equal to this one). The evaluation then writes exactly
            // what that one wrote (the trial is a function of the word; the stamped code equals
            // the last one, so no NONCON) and the input decisions are written above.
            let sk = self.sk[k];
            if sk.ev_at == self.epoch
                && !dyn_off
                && raw == sk.bits
                && (!implicit || (sk.hold == NO_HOLD && sk.w2 == raw && sk.w3 == raw))
            {
                continue;
            }
            // Cross-epoch quiet skip (a cost measure only): the first load of
            // an attempt (a new epoch) whose last full evaluation stamped a quiet trial of this
            // word from the memo entry that still holds it, for the committed state of this
            // step (key bitwise equal). The quiet trial is the committed state for every (t, h)
            // (TrialMemo), so the evaluation would stamp what it stamped then (sc_q7, sc_q6,
            // sc_dir and c1 still hold it: no full evaluation since), write the input-word
            // history as now and copy the committed slots S_FLAGS..S_CHAT and S_TSET of hist[0]
            // into s0 (store of load(hist[0]) is the identity on a committed, not pending state,
            // which store wrote; the window is copied as is)
            if fast && !op && cx.iter <= 1 && sk.qs && !dyn_off && raw == sk.bits {
                let m = &self.memo[k];
                let h0 = &st.hist[0][b..b + NSTATE as usize];
                if m.valid
                    && m.quiet
                    && m.mgen == sk.mgen
                    && m.w == raw
                    && m.key[0] == h0[MEMO_SLOTS[0]].to_bits()
                    && m.key[1] == h0[MEMO_SLOTS[1]].to_bits()
                    && m.key[2] == h0[MEMO_SLOTS[2]].to_bits()
                    && m.key[3] == h0[MEMO_SLOTS[3]].to_bits()
                    && m.key[4] == h0[MEMO_SLOTS[4]].to_bits()
                {
                    let q = m.trial.out.q;
                    #[cfg(debug_assertions)]
                    {
                        self.check_quiet_skip(k, raw, td0, st.hist[0], cx.step);
                        QUIET_SKIPS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    }
                    let s0 = &mut st.s0[b..b + NSTATE as usize];
                    s0[..=S_CHAT].copy_from_slice(&h0[..=S_CHAT]);
                    s0[S_TSET] = h0[S_TSET];
                    let mut sk = sk;
                    sk.ev_at = self.epoch;
                    sk.hold = NO_HOLD;
                    if td0 {
                        sk.w2 = raw;
                        sk.w3 = raw;
                    }
                    self.sk[k] = sk;
                    dec.bits[d] = q;
                    dec.cross[d] = if q { 1.0 } else { -1.0 };
                    continue;
                }
            }
            let mut sk = sk;
            sk.ev_at = self.epoch;
            let t_raw = self.trial(k, op, st.hist[0], raw, cx.step);
            // spec 16.3/16.5: in the transient the EXTOSC outputs n7/n6 (and so the
            // stamped code) follow the committed state of the last accepted point, as its n1
            // current does. Decided at the trial point, a clock that discharges its own ramp
            // (n6 driving a switch on n1) has no consistent iterate across a trip point.
            let osc_c =
                (self.osc_ix[k] != NO_OSC && !op).then(|| self.committed(k, st.hist[0], raw));
            let mut w = raw;
            let mut tr = t_raw;
            // the stamped code of `tr`, when computed (implicit instances)
            let mut code_tr = None;
            if implicit {
                let c_raw = self.code(k, op, osc_c.as_ref().unwrap_or(&t_raw), off);
                let c1 = sk.c1;
                let (w1, w2, w3) = (sk.bits, sk.w2, sk.w3);
                let mut nc = false;
                if cx.iter <= 1 {
                    sk.hold = NO_HOLD;
                } else if sk.hold != NO_HOLD {
                    w = sk.hold;
                    tr = self.trial(k, op, st.hist[0], w, cx.step);
                    if self.code(k, op, osc_c.as_ref().unwrap_or(&tr), off) != c_raw {
                        // the held word disagrees with the iterate: cannot converge like this
                        nc = true;
                        if cx.iter >= self.sc_hold_at[k] + 2 {
                            // still inconsistent after a solve with the held word: release
                            sk.hold = NO_HOLD;
                            self.counters.hold_releases += 1;
                            w = raw;
                            tr = t_raw;
                        }
                    }
                } else if cx.iter >= HOLD_MIN_ITER && raw == w2 && w1 == w3 && raw != w1 {
                    // the input word cycles A B A B: freeze the previous word (spec 9, as G9)
                    w = w1;
                    sk.hold = w;
                    self.sc_hold_at[k] = cx.iter;
                    self.counters.holds += 1;
                    tr = self.trial(k, op, st.hist[0], w, cx.step);
                    nc = true;
                }
                // a stamp change since the last iteration: not converged
                // (the trial is a function of the word: the same word, the same code)
                let c = if w == raw {
                    c_raw
                } else {
                    self.code(k, op, osc_c.as_ref().unwrap_or(&tr), off)
                };
                if cx.iter > 1 && c != c1 {
                    nc = true;
                }
                status.noncon += u32::from(nc);
                sk.c1 = c;
                code_tr = Some(c);
                if cx.iter <= 1 {
                    sk.w2 = raw;
                    sk.w3 = raw;
                } else {
                    sk.w3 = w2;
                    sk.w2 = w1;
                }
            }
            // spec 16.3: the EXTOSC n1 current follows the committed state (the last accepted
            // point): a turn detected at a point drives the steps after it. Decided at the
            // trial point instead, a step across a trip point has no consistent solution (the
            // turned current moves n1 back inside the band, where the committed state holds)
            if let Some(c) = &osc_c {
                self.sc_s[k] = c.s;
            }
            // input-word history holds the raw words (the hold freezes a raw word)
            sk.bits = raw;
            // the quiet record of this evaluation (cross-epoch skip above)
            let m = &self.memo[k];
            sk.qs = !op
                && w == raw
                && !dyn_off
                && self.osc_ix[k] == NO_OSC
                && m.valid
                && m.quiet
                && m.w == raw
                && m.committed.init;
            sk.mgen = m.mgen;
            self.sk[k] = sk;
            // the stamped outputs: the trial state, or an EXTOSC's committed one (above)
            let os = osc_c.as_ref().unwrap_or(&tr);
            self.sc_q7[k] = os.out.q;
            // n6 is bit 1 of the stamped code (but a PHASEDET code is its pump direction)
            self.sc_q6[k] = match code_tr {
                Some(c) if self.logic[k].kind != Kind::PhaseDet => c & 2 != 0,
                _ => self.n6_at(k, op, os, off.off),
            };
            if self.logic[k].kind == Kind::Counter {
                let c = code_tr.unwrap_or_else(|| self.code(k, op, os, off));
                self.set_counter(k, c, os.s);
            }
            // spec 17.2: inside a TIMER on-phase n6 is the ramp of the elapsed on-time
            if let Some(tc) = &self.tmr[k] {
                self.sc_vr[k] = (!op && tr.out.q)
                    .then(|| super::logic::timer_ramp(cx.step.t, tr.tset, tc.maxon));
            }
            // the pump direction is stamped by PHASEDET pump pins only (plan_pin)
            if self.logic[k].kind == Kind::PhaseDet {
                self.sc_dir[k] = self.pump_dir(k, &tr);
            }
            // trial state into s0 (the OP stores the state carried into the transient), chatter
            // counters carried from the committed state
            if op {
                self.store(k, &self.start_state(k, w, st.hist[0]), st.s0);
            } else {
                self.store(k, &tr, st.s0);
            }
            // the chatter window slots S_WFIRE, S_WPTS, S_CHAT (contiguous)
            let win = b + S_WFIRE..b + S_CHAT + 1;
            let dst: &mut [f64; 3] = (&mut st.s0[win.clone()]).try_into().unwrap();
            *dst = if op {
                [0.0; 3]
            } else {
                st.hist[0][win].try_into().unwrap()
            };
            let q = if self.hot[k].late {
                tr.out.heading
            } else {
                tr.out.q
            };
            dec.bits[d] = q;
            dec.cross[d] = if q { 1.0 } else { -1.0 };
        }
        status.lin_fail += self.stamp_iter(x, out, cx.lin_check, fast);
        if !self.osc.is_empty() {
            status.lin_fail += self.stamp_osc(x, out, op, cx.lin_check);
        }
        Ok(status)
    }

    /// No STEP cells; a new step attempt starts a new exact-skip epoch (the core calls this
    /// after S0 := S1 and after an OP restore, so no record survives a state reset; api.rs).
    fn eval_step(&mut self, _cx: &StepCx, _st: &mut crate::api::States, _out: &mut [f64]) {
        self.epoch += 1;
    }

    fn dc_point(&mut self, _cx: &StepCx, prev: Option<&[f64]>, _last: bool) {
        self.dc_mem = prev.is_some();
    }
    fn dc_memory(&mut self) {
        self.dc_mem = true;
    }

    fn begin_phase(&mut self, cx: &crate::api::PhaseCx) {
        self.epoch += 1;
        self.dc_mem &= !matches!(cx.phase, Phase::Tran);
        // spec 16.6: EXTOSC ic=1 without an operating point (uic) is unmeasured
        for k in 0..self.n {
            if self.ic[k] == Ic::OscIc1 {
                if matches!(cx.phase, Phase::Tran) {
                    self.ic1_bad[k] |= !self.ic1_seen[k];
                }
                self.ic1_seen[k] = false;
            }
        }
        // spec 4.5: run-time COUNTER cycles freeze when the transient begins (at the
        // operating point's N); without an operating point (uic) N is not measured
        if !self.cyc_ix.is_empty() {
            if matches!(cx.phase, Phase::Tran) {
                for &k in &self.cyc_ix {
                    let k = k as usize;
                    if self.cyc_fail[k] == CYC_OK {
                        if !self.cyc_seen_op {
                            self.cyc_fail[k] = CYC_NO_OP;
                        } else if self.cyc_last_bad[k] {
                            self.cyc_fail[k] = CYC_INVALID;
                        }
                    }
                }
                self.cyc_frozen = true;
            } else {
                self.cyc_frozen = false;
                self.cyc_seen_op = false;
            }
        }
    }

    fn accept(&mut self, cx: &StepCx, x: &[f64], st: &mut crate::api::States) {
        // accept rewrites the states: a new exact-skip epoch
        self.epoch += 1;
        // spec 4.5: the run-time COUNTER cycles value at this point (the level
        // bracket of max_step); in the transient an invalid N, or a count at or above 2N after
        // a downward N step (not measured), declines the run
        for &k in &self.cyc_ix {
            let k = k as usize;
            let Some(c) = &self.cyc_prog[k] else { continue };
            let v = c.prog.eval(x);
            st.s0[self.cyc_slot[k] as usize] = v;
            if self.cyc_frozen && self.cyc_fail[k] == CYC_OK {
                match cycles_of(v) {
                    Some(n) => {
                        let b = self.hot[k].st as usize;
                        let cnt = rd(st.hist[0], b + S_TYPE).max(rd(st.s0, b + S_TYPE));
                        if u64::from(cnt) >= 2 * u64::from(n) {
                            self.cyc_fail[k] = CYC_CHANGED;
                        }
                    }
                    None => self.cyc_fail[k] = CYC_INVALID,
                }
            }
        }
        self.staged_ring_fired.clear();
        for k in 0..self.n {
            let b = self.st[k] as usize;
            // the input voltages at this point: tripdt (spec 5.4) and the event time of Td > 0
            // (spec 5.3, Exact placement) read them at the next point
            let w = if self.feat[k] & FT_U != 0 {
                let kind = self.hot[k].kind;
                if kind == Kind::ExtOsc || kind == Kind::Timer {
                    let n2 = self.tmr[k].is_some_and(|c| c.n2);
                    let (pins, _) = self.trip_pins(k);
                    let u = &mut st.s0[b + S_U..b + S_U + 5];
                    u.fill(0.0);
                    let mut m = pins & 0x1f;
                    while m != 0 {
                        let p = m.trailing_zeros() as usize;
                        m &= m - 1;
                        u[p] = self.u(k, p, x);
                    }
                    // spec 17.2: V(n2), read by the next point's wait
                    if n2 {
                        u[3] = x[self.hot[k].inp[1] as usize] - x[self.hot[k].com as usize];
                    }
                    self.bits(k, x, None)
                } else {
                    // The u values bits computes for the
                    // trip_pins slots (same subtractions as `u`), unread slots 0
                    let mut u = [0.0; 5];
                    let w = self.bits_u(k, x, None, Some(&mut u));
                    st.s0[b + S_U..b + S_U + 5].copy_from_slice(&u);
                    w
                }
            } else {
                self.bits(k, x, None)
            };
            let w = self.pred_word(k, w, self.last_op, [st.hist[0], st.hist[1]], cx, None);
            let w = self.stamped_word(k, w);
            // G-B (diagnostics only): the input word at this point; the flags restart at
            // the transient's OP and collect input changes and output firings after it
            let gb_in = if self.gb_w[k] != GB_NONE && self.gb_w[k] != u16::from(w) {
                GB_IN
            } else {
                0
            };
            self.staged_gb_w[k] = u16::from(w);
            if self.last_op {
                self.staged_gb_fl[k] = 0;
                let s = self.start_state(k, w, st.hist[0]);
                if self.ic[k] == Ic::OscIc1 {
                    self.ic1_seen[k] = true;
                }
                self.store(k, &s, st.s0);
                for s in [S_WFIRE, S_WPTS, S_CHAT] {
                    st.s0[b + s] = 0.0;
                }
                self.staged_te[k] = 0.0;
                self.staged_chat[k] = 0;
                self.staged_mhit[k] = false;
                self.staged_mcap[k] = false;
                if self.any_clk_unm {
                    self.staged_cskip[k] = false;
                }
                if !self.ring.is_empty() {
                    self.staged_ring_fl[k] = 0;
                }
                continue;
            }
            // Quiet accept (a cost measure only): the last load of this
            // instance lies in this attempt (the epoch before this accept's) and stamped the
            // quiet trial of this word from the memo entry that still holds it (the quiet
            // record; the entry's key is this step's hist[0], checked by that attempt's first
            // load). Then s0 holds that trial already, nothing fired or was scheduled and no
            // transition is pending (quiet; not PWMLATCH or TIMER): only the chatter window and
            // the staged time (0) remain.
            let sk = self.sk[k];
            let mq = &self.memo[k];
            if sk.qs
                && sk.ev_at + 1 == self.epoch
                && sk.bits == w
                && mq.valid
                && mq.quiet
                && mq.mgen == sk.mgen
                && mq.w == w
            {
                #[cfg(debug_assertions)]
                {
                    let h0 = &st.hist[0][b..b + NSTATE as usize];
                    for (i, s) in MEMO_SLOTS.into_iter().enumerate() {
                        assert_eq!(mq.key[i], h0[s].to_bits(), "adevact1: quiet accept key");
                    }
                    let t = self.stepped(k, st.hist[0], w, cx).trial;
                    assert_eq!(t, self.load(k, st.s0), "adevact1: quiet accept s0");
                    assert!(!t.out.pending(), "adevact1: quiet accept pending");
                }
                let chat = chatter_window(st.hist[0], st.s0, b, false);
                self.staged_gb_fl[k] = self.gb_fl[k] | gb_in;
                self.staged_te[k] = 0.0;
                self.staged_chat[k] = chat;
                self.staged_mhit[k] = self.mhit[k];
                self.staged_mcap[k] = self.mcap[k];
                if self.any_clk_unm {
                    self.staged_cskip[k] = self.cskip[k];
                }
                if !self.ring.is_empty() {
                    self.staged_ring_fl[k] = self.ring_fl[k] << 1;
                }
                continue;
            }
            let m = self.stepped(k, st.hist[0], w, cx);
            let (c, mut s, a) = (m.committed, m.trial, m.act);
            // spec 5.3: a transition scheduled at this point is
            // due Td after the interpolated input crossing, not Td after the detecting point
            if a.scheduled && c.init && self.interp_te(k) {
                if let Some(tx) = self.crossing_time(k, c.prev, w, x, st.hist[0], cx) {
                    s.out.te = fs_spec::fmax(tx + self.td[k], cx.t);
                }
            }
            self.store(k, &s, st.s0);
            // spec 15.2 item 5: the sticky minoff-window mark of the PWMLATCH state
            let pwm = self.feat[k] & FT_PWM != 0;
            self.staged_mhit[k] = pwm && s.s & super::logic::PWM_HIT != 0;
            // spec 15.2 item 3: past PWM_N_MAX skipped breaks a saturated `cycles` would differ
            self.staged_mcap[k] = self.mcap[k]
                || (self.pcap[k] && super::logic::pwm_skips(s.s) >= super::logic::PWM_N_MAX);
            // spec 15.10 item 4: the set latch counted a skipped falling S
            if self.any_clk_unm {
                self.staged_cskip[k] = self.cskip[k]
                    || (self.clk_unm[k]
                        && s.s & 1 != 0
                        && super::logic::pwm_skips(s.s) > super::logic::pwm_skips(c.s));
            }
            // chatter window (spec 11)
            let chat = chatter_window(st.hist[0], st.s0, b, a.fired);
            self.staged_gb_fl[k] = self.gb_fl[k] | gb_in | if a.fired { GB_OUT } else { 0 };
            debug_assert!(!s.out.pending() || s.out.te >= cx.t, "t_e in the past");
            self.staged_te[k] = if s.out.pending() {
                s.out.te
            } else if pwm && s.out.q && self.minon[k] > 0.0 {
                // spec 15: the end of the blanking is a breakpoint (posted once per set)
                let te = s.tset + self.minon[k];
                if te > cx.t { te } else { 0.0 }
            } else if let Some(tc) = &self.tmr[k] {
                // spec 17: the end of the on-phase or of the minoff wait is a breakpoint (the
                // wait with n2: V(n2) at this point, as the next point's trial reads it; no
                // breakpoint without maxon; a Q held by minon after go fell: its end)
                let q = s.s & super::logic::tmr::Q != 0;
                let te = if q && s.s & super::logic::tmr::GO == 0 {
                    s.tset + tc.minon
                } else if q && tc.blank > 0.0 && cx.t < s.tset + tc.blank {
                    // spec 17.2: the end of the n3 blanking (a trip held by it ends there)
                    s.tset + tc.blank
                } else if q {
                    s.tset + tc.maxon
                } else if s.s & super::logic::tmr::WAIT != 0
                    && tc.n2
                    && c.s & super::logic::tmr::WAIT != 0
                    && c.tset.to_bits() == s.tset.to_bits()
                {
                    // spec 17.2: one breakpoint per n2
                    // wait, at its end as read when the wait started; a wait end that V(n2)
                    // moves later is landed by `max_step`. Re-posting the moved end at every
                    // point left the superseded ends in the table (a breakpoint cannot be
                    // withdrawn), and stepping through them crawled (chip S: 360k posts, G6
                    // crawl at 288 us)
                    let te = self.te_committed[k];
                    if te > cx.t { te } else { 0.0 }
                } else if s.s & super::logic::tmr::WAIT != 0 {
                    let wait = if tc.n2 {
                        super::logic::timer_wait(tc.minoff, st.s0[b + S_U + 3])
                    } else {
                        tc.minoff
                    };
                    s.tset + wait
                } else {
                    0.0
                };
                // spec 17.3: an on-phase without maxon beyond the probed bound declines the run
                self.staged_tmr_long[k] = self.tmr_long[k]
                    || (tc.maxon_unmeasured
                        && s.s & super::logic::tmr::Q != 0
                        && cx.t - s.tset > super::config::TIMER_MAXON_PROBED);
                if te > cx.t && te.is_finite() { te } else { 0.0 }
            } else {
                0.0
            };
            self.staged_chat[k] = chat;
            if !self.ring.is_empty() {
                self.staged_ring_fl[k] = (self.ring_fl[k] << 1) | u8::from(a.fired);
                if a.fired && self.ring_ix[k] < self.ring_ix[k + 1] {
                    self.staged_ring_fired.push(k as u32);
                }
            }
        }
        // G-A (diagnostics only): the SCHMITT input range over the transient's points
        if !self.last_op {
            for (j, &k) in self.sch_ix.iter().enumerate() {
                let u = self.u(k as usize, 0, x);
                let r = self.sch_range[j];
                self.staged_sch_range[j] = [fs_spec::fmin(r[0], u), fs_spec::fmax(r[1], u)];
            }
        }
        // spec 5.4.5: the source pin voltages of the ring-damping pairs whose reader fired at
        // this point. The rule reads a pair's last RING_FLIPS voltages only when its reader
        // fired at each of the last RING_FLIPS accepted points (every accept shifts one bit into
        // ring_fl), so recording at the reader's firing points only gives the same values bit
        // for bit and skips the solution reads at every other point
        // The OP point never fires (staged_ring_fl = 0), so nothing is recorded.
        for &k in &self.staged_ring_fired {
            let k = k as usize;
            for i in self.ring_ix[k] as usize..self.ring_ix[k + 1] as usize {
                let p = &self.pins[self.ring[i].1 as usize];
                let v = x[p.o as usize] - x[self.com[p.k as usize] as usize];
                let r = self.ring_v[i];
                self.staged_ring_v[i] = [v, r[0], r[1]];
            }
        }
        // spec 5.4.1: the output voltage of each banded slewing pin at this point
        for &i in &self.band_pins {
            let p = &self.pins[i as usize];
            if let PinKind::Slew { band, .. } = p.kind {
                let c = self.com[p.k as usize] as usize;
                st.s0[band as usize] = x[p.o as usize] - x[c];
            }
        }
        // spec 6.2.1: the slew capacitors' charge and current at this point (trap and modified
        // trap only, as measured; the OP point has no current)
        if cx.method != Method::Gear {
            for &i in &self.lte_pins {
                let p = &self.pins[i as usize];
                let PinKind::Slew { lte, .. } = p.kind else {
                    continue;
                };
                let (b, c) = (lte as usize, self.com[p.k as usize] as usize);
                let q0 = CS * (x[p.o as usize] - x[c]);
                st.s0[b] = q0;
                st.s0[b + 1] = if self.last_op {
                    0.0
                } else {
                    slew_flow(cx, q0, st.hist[0][b], st.hist[0][b + 1])
                };
            }
        }
    }

    fn commit(&mut self, _cx: &StepCx) {
        for k in 0..self.n {
            let te = self.staged_te[k];
            if te != 0.0 && te.to_bits() != self.te_committed[k].to_bits() {
                self.to_post[k] = true;
            }
            self.te_committed[k] = te;
        }
        self.chat.copy_from_slice(&self.staged_chat);
        self.mhit.copy_from_slice(&self.staged_mhit);
        self.mcap.copy_from_slice(&self.staged_mcap);
        if self.any_clk_unm {
            self.cskip.copy_from_slice(&self.staged_cskip);
        }
        self.tmr_long.copy_from_slice(&self.staged_tmr_long);
        self.sch_range.copy_from_slice(&self.staged_sch_range);
        self.gb_w.copy_from_slice(&self.staged_gb_w);
        self.gb_fl.copy_from_slice(&self.staged_gb_fl);
        if !self.ring.is_empty() {
            // spec 5.4.5: only the pairs whose reader fired at this point recorded a voltage; a
            // reader that fired at each of the last RING_FLIPS points fired at this one
            let full = (1u8 << RING_FLIPS) - 1;
            self.ring_armed.clear();
            for &k in &self.staged_ring_fired {
                let (k, a, b) = (
                    k as usize,
                    self.ring_ix[k as usize] as usize,
                    self.ring_ix[k as usize + 1] as usize,
                );
                self.ring_v[a..b].copy_from_slice(&self.staged_ring_v[a..b]);
                if self.staged_ring_fl[k] & full == full {
                    self.ring_armed.push(k as u32);
                }
            }
            self.ring_fl.copy_from_slice(&self.staged_ring_fl);
        }
    }

    fn max_step(&self, cx: &StepCx, x: &[f64], st: &crate::api::States) -> f64 {
        let mut lim = f64::INFINITY;
        if self.last_op {
            // spec 4.3: the first step of a `dpred` DFLOP
            // whose n6 starts across the threshold from its stage target
            for p in &self.pins {
                if let PinKind::Slew { edge_t, .. } = p.kind
                    && p.inverted
                    && self.dpred[p.k as usize]
                {
                    lim = fs_spec::fmin(lim, self.dpred_first(p.k as usize, edge_t, x, st));
                }
            }
            return lim;
        }
        // spec 4.5: bracket the half-integer levels of run-time COUNTER cycles
        for &k in &self.cyc_ix {
            let k = k as usize;
            let slot = self.cyc_slot[k] as usize;
            let tol = if self.tripdt[k] > 0.0 {
                self.tripdt[k]
            } else {
                CYC_BRACKET
            };
            lim = fs_spec::fmin(lim, cyc_bracket(st.s0[slot], st.hist[0][slot], cx.h, tol));
        }
        let (mut fired_trip, mut fired_band, mut fired_chain) = (false, false, false);
        for &k in &self.ms_ix {
            let k = k as usize;
            // A non-EXTOSC bound is INF or max(d/2, tripdt) >=
            // tripdt, so with tripdt >= lim it cannot lower lim (fmin keeps lim bitwise);
            // implicit instances still run for the implicit_fired count
            let skip =
                self.tripdt[k] >= lim && self.osc_ix[k] == NO_OSC && !self.tripdt_implicit[k];
            if !skip && (self.tripdt[k] > 0.0 || self.osc_ix[k] != NO_OSC) {
                let l = self.trip_limit(k, cx.h, st.s0, st.hist[0]);
                fired_trip |= self.tripdt_implicit[k] && l < f64::INFINITY;
                // spec 5.4.6: only the chained fraction bounds below the edge time
                fired_chain |= self.chain[k] && l < self.tripdt[k];
                lim = fs_spec::fmin(lim, l);
            }
            // spec 5.3: a transition due at the next point
            // without a breakpoint (t_e <= t: the input crossing lay Td or more before this
            // point, e.g. an input landing on the threshold or jumping inside a step) starts the
            // way a breakpoint restart would: the next step at most 0.1·h (the core's restart).
            // Else the step after it doubled and skipped the output ramp (first td=1n stage
            // behind a slewing SCHMITT 2.01 ns, reference 1.25; probes mj4)
            if self.interp_te(k) {
                let s = self.load(k, st.s0);
                // (no step at all before the first one from a saved state: 0.1·0 would be the operating
                // point again)
                if cx.h > 0.0 && s.out.pending() && s.out.te <= cx.t {
                    lim = fs_spec::fmin(lim, 0.1 * cx.h);
                }
            }
        }
        // spec 17.2: a TIMER n2 wait ends at
        // tset + minoff / V(n2) with V(n2) at this accepted point; the step lands there
        // (only the wait's first end is a breakpoint). An end within minbreak needs no
        // landing (the next point ends the wait). Own loop (cost only): decks without an
        // n2 TIMER walk an empty list; the bound is a min of positive finite values, so
        // its order does not change `lim` bitwise.
        for &k in &self.n2_ix {
            let k = k as usize;
            if let Some(tc) = &self.tmr[k]
                && tc.n2
            {
                let s = self.load(k, st.s0);
                let wait = s.s & (super::logic::tmr::WAIT | super::logic::tmr::Q)
                    == super::logic::tmr::WAIT;
                if wait {
                    let b = self.st[k] as usize;
                    let te = s.tset + super::logic::timer_wait(tc.minoff, st.s0[b + S_U + 3]);
                    let d = te - cx.t;
                    // the posted end itself is landed by its breakpoint
                    let moved = te.to_bits() != self.te_committed[k].to_bits();
                    if moved && d > cx.minbreak && d.is_finite() {
                        lim = fs_spec::fmin(lim, d);
                    }
                }
            }
        }
        for &i in &self.band_pins {
            let p = &self.pins[i as usize];
            if let PinKind::Slew {
                band,
                band_lo,
                band_hi,
                edge_t,
                ..
            } = p.kind
            {
                let b = band as usize;
                let (v1, v0) = (st.s0[b], st.hist[0][b]);
                // spec 5.4.2: an implicit tripdt bounds by the edge in progress, Trise rising,
                // Tfall falling, and only while the output moves at IMPLICIT_BAND_RATE of that
                // edge's slew rate
                let k = p.k as usize;
                let (dt, rate, te) = if edge_t[0] > 0.0 {
                    let te = if v1 > v0 { edge_t[0] } else { edge_t[1] };
                    let rate = IMPLICIT_BAND_RATE * (self.vhigh[k] - self.vlow[k]) / te;
                    // spec 5.4.6: a chained stage steps its edge by a fraction of it (the
                    // transition test keeps the edge's own slew rate)
                    if self.chain[k] {
                        (CHAIN_BRACKET * te, rate, te)
                    } else {
                        (te, rate, te)
                    }
                } else if self.band_dt[k] > 0.0 {
                    (self.band_dt[k], 0.0, 0.0)
                } else {
                    (self.tripdt[k], 0.0, 0.0)
                };
                let l = band_limit(v1, v0, cx.h, (band_lo, band_hi), dt, rate);
                fired_chain |= self.chain[k] && l < te;
                fired_band |= edge_t[0] > 0.0 && l < f64::INFINITY;
                lim = fs_spec::fmin(lim, l);
            }
        }
        // spec 5.4.5: ring damping. A reader whose output fired at each of
        // the last RING_FLIPS accepted points, fed by a slewing pin that zig-zags over the last
        // two steps on a step above 2/a (the trapezoidal rule's oscillating regime of that
        // stage's linear mode), bounds the next step by 2/a, where the trapezoidal factor of
        // that mode, (1 − a·h/2)/(1 + a·h/2), is 0: the ringing that flips the reader dies.
        // Only the armed readers (fired at each of the last RING_FLIPS committed points, set at
        // commit; reader order, so the pairs are visited in the same order as a full scan).
        let mut fired_ring = false;
        for &k in &self.ring_armed {
            let k = k as usize;
            debug_assert_eq!(
                self.ring_fl[k] & ((1 << RING_FLIPS) - 1),
                (1 << RING_FLIPS) - 1
            );
            for i in self.ring_ix[k] as usize..self.ring_ix[k + 1] as usize {
                let [v0, v1, v2] = self.ring_v[i];
                let a = self.ring_a[i];
                if (v0 - v1) * (v1 - v2) < 0.0 && cx.h * a > 2.0 {
                    lim = fs_spec::fmin(lim, 2.0 / a);
                    fired_ring = true;
                }
            }
        }
        if fired_ring {
            self.ring_fired.set(self.ring_fired.get() + 1);
        }
        if fired_chain {
            self.chain_fired.set(self.chain_fired.get() + 1);
        }
        let (a, b) = self.implicit_fired.get();
        self.implicit_fired
            .set((a + u64::from(fired_trip), b + u64::from(fired_band)));
        lim
    }

    /// Spec 5.4.3: an implicit (Td = 0)
    /// instance with a GIVEN tripdt (`band_dt[k] > 0`; COUNTER, whose tripdt LTspice ignores,
    /// has none) whose output function switched at the candidate (`heading` differs from the
    /// last accepted point's) across a step longer than its bracket (`tripdt[k]` =
    /// min(tripdt, Trise, Tfall)) asks for a crossing cut. The 5.4 bound only brackets
    /// crossings it can extrapolate; an input that jumps inside one step (behind a saturated
    /// comparator or another implicit flip) switched the output at the end of an unbracketed
    /// step, which places the transition up to a whole step late. Without a given tripdt
    /// LTspice is late the same way (probe d3probe/xota_nt), so the implicit bracket
    /// (5.4.2) and the step-stage bracket never ask. EXTOSC, TIMER and PHASEDET keep their own
    /// trip rules and never ask.
    fn xcut_possible(&self) -> bool {
        !self.xcut_ix.is_empty()
    }

    fn xcut_event(&self, cx: &StepCx, _x: &[f64], st: &crate::api::States) -> bool {
        if self.xcut_ix.is_empty() || self.last_op || !(cx.h > 0.0) {
            return false;
        }
        self.xcut_ix.iter().any(|&k| {
            if cx.h <= self.tripdt[k] {
                return false;
            }
            let (c, a) = (self.load(k, st.s0), self.load(k, st.hist[0]));
            a.init && c.out.heading != a.out.heading
        })
    }

    /// Spec 5.4.4: the output pins of the instances whose
    /// output function can switch inside a step (Td = 0, not EXTOSC/TIMER/PHASEDET, whose
    /// transitions are scheduled); the core pairs them with the hard switches they control.
    fn xdrv_outputs(&self, sink: &mut dyn FnMut(UnknownId)) {
        for p in &self.pins {
            if self.xdrv_ok[p.k as usize] && p.o != fs_ir::GROUND {
                sink(p.o);
            }
        }
    }

    fn xdrv_flips(&self, cx: &StepCx, st: &crate::api::States, sink: &mut dyn FnMut(UnknownId)) {
        if self.last_op || !(cx.h > 0.0) {
            return;
        }
        for p in &self.pins {
            let k = p.k as usize;
            if !self.xdrv_ok[k] || p.o == fs_ir::GROUND {
                continue;
            }
            let (c, a) = (self.load(k, st.s0), self.load(k, st.hist[0]));
            if a.init && c.out.heading != a.out.heading {
                sink(p.o);
            }
        }
    }

    /// Spec 6.2.1: the slew-capacitor LTE of stages with both shunts (strict acceptance).
    fn trunc_strict(&self, cx: &StepCx, _x: &[f64], st: &crate::api::States) -> f64 {
        let mut lim = f64::INFINITY;
        if self.last_op || cx.method == Method::Gear {
            return lim;
        }
        for p in &self.pins {
            let PinKind::Slew { lte, lte_xtra, .. } = p.kind else {
                continue;
            };
            if lte == NO_LTE {
                continue;
            }
            let b = lte as usize;
            let q = [st.s0[b], st.hist[0][b], st.hist[1][b], st.hist[2][b]];
            lim = fs_spec::fmin(
                lim,
                slew_lte(cx, q, st.s0[b + 1], st.hist[0][b + 1], lte_xtra),
            );
        }
        lim
    }

    fn breakpoints(&mut self, cx: &StepCx, sink: &mut dyn FnMut(f64)) {
        if self.placement != Placement::Exact {
            return;
        }
        for k in 0..self.n {
            if self.to_post[k] {
                self.to_post[k] = false;
                let te = self.te_committed[k];
                // a transition due right after this point (spec 5.3 interpolation, t_e = t)
                // needs no breakpoint
                if te > cx.t {
                    sink(te);
                }
            }
        }
    }

    fn diagnostics(&self, sink: &mut dyn FnMut(&Diagnostic)) {
        // spec 4.5: run declines (api::RUN_DECLINE); an operating point that ends on an
        // invalid N declines as well
        for &k in &self.cyc_ix {
            let k = k as usize;
            let why = match self.cyc_fail[k] {
                CYC_OK if self.cyc_last_bad[k] && !self.cyc_frozen => CYC_INVALID,
                f => f,
            };
            let (key, message) = match why {
                CYC_CHANGED => (
                    "lt:adev:cycles-changed",
                    "COUNTER cycles from the circuit stepped N down below half the count \
                     during the transient (count >= 2N: not measured)",
                ),
                CYC_INVALID => (
                    "lt:adev:cycles-invalid",
                    "COUNTER cycles from the circuit rounded outside [1, 2^30] (not measured)",
                ),
                CYC_NO_OP => (
                    "lt:adev:cycles-uic",
                    "COUNTER cycles from the circuit in a transient without an operating point \
                     (uic): not measured",
                ),
                _ => continue,
            };
            sink(&Diagnostic {
                inst: self.inst[k],
                key,
                count: 1,
                message,
            });
        }
        for k in 0..self.n {
            // spec 15.2 item 5: a loud notice (log and stderr), the run's result stands
            if self.mcap[k] {
                sink(&Diagnostic {
                    inst: self.inst[k],
                    key: "lt:adev:PWMLATCH:cycles-cap",
                    count: 1,
                    message: "PWMLATCH cycles above 2^29 - 1 was saturated there, and the latch \
                              skipped that many breaks in a row: LTspice's further skips are not \
                              modelled", // spec 15.2 item 3
                });
            }
            if self.mhit[k] {
                sink(&Diagnostic {
                    inst: self.inst[k],
                    key: "lt:adev:PWMLATCH:minoff_unverified",
                    count: 1,
                    message: "WARNING: PWMLATCH minoff: the set input rose inside a minoff window; \
                              minoff was applied with no effect, verified against LTspice on 4 \
                              such decks only", // spec 15.2 item 5
                });
            }
            if self.ic1_bad[k] {
                let pwm = self.logic[k].kind == Kind::PwmLatch;
                sink(&Diagnostic {
                    inst: self.inst[k],
                    key: if pwm {
                        "lt:adev:PWMLATCH:ic"
                    } else {
                        "lt:adev:EXTOSC:ic"
                    },
                    count: 1,
                    message: if pwm {
                        "PWMLATCH ic=1 without an operating point (uic): unmeasured" // spec 15.5
                    } else {
                        "EXTOSC ic=1 without an operating point (uic): unmeasured" // spec 16.6
                    },
                });
            }
            // spec 15.10 item 4: result-neutral, the generic count decided an edge
            if self.cskip[k] {
                sink(&Diagnostic {
                    inst: self.inst[k],
                    key: "lt:adev:PWMLATCH:clock-unmeasured",
                    count: 1,
                    message: "NOTICE: PWMLATCH nobreak cycles: a falling set input was skipped \
                              by the generic count, but the set source (not a TIMER, EXTOSC, \
                              COUNTER n7, one AND gate of these, or a SCHMITT) is not measured \
                              against LTspice",
                });
            }
            // spec 4.5: result-neutral for the circuit's function, other numbers than LTspice's
            if self.pseudo[k].is_some_and(|(_, iout)| iout != 0.0) {
                sink(&Diagnostic {
                    inst: self.inst[k],
                    key: "lt:adev:COUNTER:pseudo",
                    count: 1,
                    message: "NOTICE: COUNTER pseudo: the random numbers are fastspice's own \
                              (uniform, repeatable), not LTspice's; compare averages and \
                              spectra, not single periods",
                });
            }
            if self.tmr_long[k] {
                sink(&Diagnostic {
                    inst: self.inst[k],
                    key: "lt:adev:TIMER:maxon_unmeasured",
                    count: 1,
                    message: "TIMER without maxon: an on-phase longer than 20 ms, beyond the \
                              measured range", // spec 17.3
                });
            }
            if self.chat[k] > 0 {
                sink(&Diagnostic {
                    inst: self.inst[k],
                    key: "lt:adev:chatter",
                    count: u64::from(self.chat[k]),
                    message: "A-device output switched on more than half of 64 accepted points",
                });
                // Chatter that drives a switch or controlled source is a warning (the
                // result likely depends on the step sequence)
                if self.drives_ctl[k] {
                    sink(&Diagnostic {
                        inst: self.inst[k],
                        key: "lt:adev:chatter-drive",
                        count: u64::from(self.chat[k]),
                        message: "WARNING: a chattering A-device output drives the control of a \
                                  switch or controlled source; check the result",
                    });
                }
            }
        }
        // G-A: a SCHMITT whose input never reached its trip band [Vt-Vh, Vt+Vh] over the
        // accepted transient points kept its output constant (at most once per instance;
        // statistics only, api::STAT_ONLY: the run counter adev_schmitt_idle, no log line)
        for (j, &k) in self.sch_ix.iter().enumerate() {
            let k = k as usize;
            let [lo, hi] = self.sch_range[j];
            let (b0, b1) = (
                fs_spec::fmin(self.thr[k], self.thr_lo[k]),
                fs_spec::fmax(self.thr[k], self.thr_lo[k]),
            );
            if lo <= hi && (hi < b0 || lo > b1) {
                sink(&Diagnostic {
                    inst: self.inst[k],
                    key: "lt:adev:schmitt-idle",
                    count: 1,
                    message: "SCHMITT input never reached its trip band during .tran \
                              (output constant)",
                });
            }
        }
        // G-B: an A-device (not SCHMITT, G-A covers it) whose input word changed between
        // accepted transient points while its output never fired after the transient's OP: it
        // was driven but its output stayed constant (at most once per instance; statistics
        // only, api::STAT_ONLY: the run counter adev_logic_idle, no log line)
        for k in 0..self.n {
            if self.logic[k].kind != Kind::Schmitt && self.gb_fl[k] == GB_IN {
                sink(&Diagnostic {
                    inst: self.inst[k],
                    key: "lt:adev:logic-idle",
                    count: 1,
                    message: "A-device inputs switched during .tran but its output never did \
                              (output constant)",
                });
            }
        }
        if self.counters.holds > 0 && self.n > 0 {
            sink(&Diagnostic {
                inst: self.inst[0],
                key: "lt:adev:hold",
                count: self.counters.holds,
                message: "implicit-flip branch holds engaged (group total)",
            });
        }
        let (trip, band) = self.implicit_fired.get();
        for (count, key, message) in [
            (
                trip,
                "lt:adev:implicit-trip",
                "points whose next step an implicit tripdt crossing bracket bounded",
            ),
            (
                band,
                "lt:adev:implicit-band",
                "points whose next step an implicit tripdt band bounded",
            ),
            (
                self.chain_fired.get(),
                "lt:adev:chain-bracket",
                "points whose next step a chained implicit stage's half-edge bound limited",
            ),
            (
                self.ring_fired.get(),
                "lt:adev:ring-damp",
                "points whose next step the ring damping bounded",
            ),
        ] {
            if count > 0 && self.n > 0 {
                sink(&Diagnostic {
                    inst: self.inst[0],
                    key,
                    count,
                    message,
                });
            }
        }
        if self.counters.hold_releases > 0 && self.n > 0 {
            sink(&Diagnostic {
                inst: self.inst[0],
                key: "lt:adev:hold-release",
                count: self.counters.hold_releases,
                message: "branch holds released as inconsistent (group total)",
            });
        }
        if self.counters.stamp_commits > 0 && self.n > 0 {
            sink(&Diagnostic {
                inst: self.inst[0],
                key: "lt:adev:stamp-commit",
                count: self.counters.stamp_commits,
                message: "accepted points at which an implicit instance committed its stamped \
                          word, not the solution's (group total)",
            });
        }
    }
}

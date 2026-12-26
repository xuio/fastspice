//! Options resolved from the IR with LTspice defaults and analysis selection.

use fs_dev::api::Decline;
use fs_ir::{Analysis, Circuit, Method};
use fs_spec::defaults as d;

/// Newton iteration limit per gmin/source step (SPICE `itl2`; fs-spec).
pub use fs_spec::op::ITL2;

/// Options the core reads, with defaults applied.
#[derive(Clone, Copy, Debug)]
// cache-line (64 B) alignment; recovers an M4 wall-time loss from layout shifts (bit-identical).
#[repr(align(64))]
pub struct Opts {
    pub reltol: f64,
    pub abstol: f64,
    pub vntol: f64,
    pub chgtol: f64,
    pub trtol: f64,
    pub gmin: f64,
    pub gshunt: f64,
    /// `cshunt`: capacitance from every voltage unknown to ground (0 = none, LTspice default).
    pub cshunt: f64,
    pub pivrel: f64,
    pub pivtol: f64,
    pub itl1: u32,
    /// The OP direct Newton's iteration limit (LTspice): `max(itl1, ITL1_DIRECT_MIN) - 1`
    /// (default `ITL1_DIRECT_MIN - 1`); a solve converging on iteration `max(itl1, 50)` fails.
    pub itl1_direct: u32,
    /// LTspice's `itl2`: the Newton limit of a `.dc` sweep point after the
    /// first (continued from the previous point; on failure the point runs the full OP).
    /// Default `itl1` (unchanged behaviour); gmin and source steps keep `ITL2` (LTspice's
    /// source-step levels ignore `itl2`).
    pub itl2_dc: u32,
    pub itl4: u32,
    pub method: Method,
    pub maxord: u32,
    pub noopiter: bool,
    pub gminsteps: i32,
    pub srcsteps: i32,
    /// LTspice's `itl6`: the number of source steps N of LTspice's
    /// schedule (op.rs 8., levels 1/N, then +10/N; default `SRC_LT_N` = 33). `itl6=1` turns
    /// source stepping off as in LTspice 17.2.4 (here: `srcsteps = 0`).
    pub itl6: u32,
    /// `fs_srclt` (study): the OP's source stepping (method 3) with
    /// LTspice's fixed levels: 0 = the adaptive ramp (default), 1 = LTspice's levels after the
    /// sources-off solve, 2 = LTspice's levels from x = 0 without it.
    pub srclt: u32,
    /// `fs_srcscale` (study): 1 = every source-stepping method uses
    /// LTspice 17.2.4's source scaling (`StepCx::src_lt`); 0 (default) = FSSPEC-1's scaling,
    /// LTspice's only in the OP's last method (op.rs 9.).
    pub srcscale: u32,
    pub tnom: f64,
    pub maxstep: Option<f64>,
    /// G6 crawl bounds (`.options fs_crawl=0` turns both off).
    pub crawl_guard: bool,
    /// G6 Newton-limited crawl rescue on the LT-compat path
    /// (`.options fs_ncrawl=0` restores the fast-mode-only rescue).
    pub ncrawl: bool,
    /// G6 crawl WARNING (`G6_DC_CRAWL_POINTS`; warn only; `.options fs_dccrawl=0`
    /// silences it, the stats counters stay).
    pub dccrawl: bool,
    /// G2 floor rule (G2;
    /// `.options fs_g2floor=0` turns it off): a G2 firing whose retry would repeat the fired
    /// attempt, at a step a Newton failure cut down (or on a G6 Def Con point), is handled as a
    /// Newton failure.
    pub g2floor: bool,
    /// G23 round-off-scale-step solve check. On by default
    /// (`.options fs_g23=0` turns it off).
    pub g23: bool,
    /// G24 round-off step floor factor (`.options fs_g24=<factor>`, 0 off):
    /// the floor is this factor times the G12 stop step.
    pub g24: f64,
    /// LTspice's default first step after a `uic` start (F2 under `uic`)
    /// On by default (`.options fs_uicfirst=0` keeps FSSPEC-1's
    /// `min(tstop/100, maxstep)/100` as the first step: on a private uic family LTspice's
    /// start fails at the same seed and recovers through Def Con, which no step rule reproduces).
    pub uic_first: bool,
    /// G12 stop (`.options fs_g12stop=0` turns it off: G12 warns only).
    pub g12_stop: bool,
    /// Step quantization for step-factor reuse: planned steps of
    /// a circuit whose matrix depends only on the step are rounded down to the grid
    /// `maxstep*2^(-k/4)`. On in fast mode (`.options fsmode=fast`), off in
    /// LT-compat because it gives up LTspice's step sequence; `.options fs_dtq=0|1` wins in
    /// either mode.
    pub dt_quant: bool,
    /// The step grid's size gate (`Plan::step_grid`): the grid applies only when the
    /// static LU program has at least this many L+U entries. Fast mode's grid uses
    /// [`DTQ_MIN_LU_ENTRIES`]; an explicit `fs_dtq=1` forces the grid (0); `.options
    /// fs_dtqmin=<n>` sets it in either case.
    pub dt_quant_min: u64,
    /// FSSPEC-2 S1 test after every Newton iteration, not only the first (`.options
    /// fs_ldak=1`; default off, not a spec).
    pub ldak: bool,
    /// G13 non-root verification: an OP/DC
    /// convergence that is not superlinear is held and verified (newton.rs); on by default,
    /// `.options fs_g13n=0` counts only.
    pub g13n: bool,
    /// Junction convergence tests also in volt form (`.options fs_dvconv=1`;
    /// default off, not a spec; `fs_dev::api::RunCx::conv_volt`).
    pub dvconv: bool,
    /// Newton guess = the last accepted point `x_n` in INITFLOAT (LTspice's guess, instead of
    /// S2) when that point was accepted by an S1 test, i.e. its last load was at `x_n`: load 1
    /// then reuses that load's exact-skip records (`.options fs_ldreuse=1`;
    /// default off, not a spec).
    pub ldreuse: bool,
    /// LTspice's acceptance rule `newh > 0.9 h` instead of 0.5 h + G5 (`.options fs_accept09=1`,
    /// default off pending the; probes q6/q7;
    /// on by default under `fs_ltstep=1`).
    pub accept09: bool,
    /// G5 Newton-loads event (`.options fs_g5itl`, default off, nonzero = on)
    /// a candidate in the 0.5-0.9 h acceptance band whose Newton took more
    /// than `itl4` loads is rejected (G5). Default off since
    /// is covered by `fs_bandv`, and the rule's only decision on a private deck
    /// moved it away from LTspice.
    pub g5itl: bool,
    /// Band-acceptance voltage guard:
    /// a point accepted only by fs's own band (`0.5 h < newh <= 0.9 h`, no event; LTspice rejects
    /// it) that moves some node voltage by more than `band_move` of its scale also needs the
    /// node-voltage LTE estimate (`VLte`, tolerance multiplier `band_vtol`) above `0.5 h`, else
    /// it is rejected as LTspice rejects it. The charge LTE does not see a voltage jump on a
    /// node with little capacitance (a reference latched off across such a point).
    /// `.options fs_bandv=K` sets the multiplier (default `BAND_VTOL_DEFAULT`), `fs_bandv=0`
    /// switches the guard off; without the band (`accept09`) it never applies.
    pub band_vtol: f64,
    /// The band guard's trigger (`.options fs_bandm=J`): it judges only a band
    /// acceptance that moves some node voltage by more than `J` of its scale
    /// (`max(|v0|, |v1|, vmax)`) in the step; `0` judges every band acceptance.
    pub band_move: f64,
    /// Retry predictor (`.options fs_rpred=N`, study, default 0 = off, not a
    /// spec): after a converged attempt rejected by the LTE test (or G5), the retry's Newton
    /// guess is built from the rejected solution instead of S2's extrapolation: 1 = linear
    /// interpolation `x_n + (h/h_rej)(x_rej - x_n)`, 2 = the quadratic through `x_{n-1}`, `x_n`
    /// and `x_rej`; 3 = 2 and 4 = 1 but only after G5 rejections.
    pub rpred: u32,
    /// G14 LU size budget, factor multiply-adds per program (`.options fs_lumaxfma=<n>`;
    /// default `fs_spec::guards::G14_LU_MAX_FMA`).
    pub lu_max_fma: u64,
    /// G14 loop tier budget (`.options fs_luloopfma=<n>`, 0 = off; default
    /// `fs_spec::guards::G14_LU_LOOP_FMA`).
    pub lu_loop_fma: u64,
    /// G4 rate rule (G4): a decision with more than `K`
    /// flips in `G4_WINDOW` accepted points stops restarting (`.options fs_g4rate=K`, 0..=16;
    /// default `G4_RATE_K` = 4; 0 = off).
    pub g4_rate: u32,
    /// Probation of the G4 rate rule also for behavioral-expression decisions
    /// (`.options fs_g4probeb=1`; default off: behavioral decisions are exempt, G4)
    pub g4_probe_b: bool,
    /// G4 rate rule probation for ideal-diode sharp knees (`.options fs_g4probek=1`; default
    /// off: sharp knees are exempt like behavioral decisions, G4).
    pub g4_probe_k: bool,
    /// G4 rate rule probation (`.options fs_g4probe`, default on, `fs_g4probe=0` = off; only
    /// with `fs_g4rate > 0`).
    pub g4_probe: bool,
    /// G18 trap ghost-current guard (`.options fs_ghost`, default on, `fs_ghost=0` = off;
    /// G18).
    pub ghost: bool,
    /// G19 sticky refinement of transient solves (`.options fs_g19`, default on, `fs_g19=0` =
    /// off; G19).
    pub g19: bool,
    /// G17 stall rule (`.options fs_g17stall`, default on, `fs_g17stall=0` = off: no
    /// node-test-failed iteration is a G17 candidate by its iteration count; G17)
    pub g17stall: bool,
    /// G21 frozen trapezoidal history guard (`.options fs_g21`, default on, `fs_g21=0` = off;
    /// G21).
    pub g21: bool,
    /// G18 chatter filter window (`.options fs_ghostq=Q`, 0..=`G18_QUIET_MAX`, 0 = off; default
    /// `G18_QUIET`; iteration 2).
    pub ghost_q: u32,
    /// G18 lock-step link (`.options fs_ghostb`, default on, `fs_ghostb=0` = off;
    /// G18).
    pub ghost_b: bool,
    /// G18 junction link (`.options fs_ghostj=0` turns it off; default on)
    /// the junction charge states of BJTs in a
    /// complementary latch pair (NPN and PNP, each collector on the other's base) are G18-scanned
    /// self-linked (no knee crossing needed; ghost above `G18_SELF_TOL_X` times the threshold).
    pub ghost_j: bool,
    /// Decision-flip Newton cut (`.options fs_ncut=1`; default off; candidate).
    pub ncut: u32,
    /// Transient soft Newton iteration limit = itl4; 0 =
    /// off (`.options fs_itl=0`, or itl4 outside 2..100). See `newton::Cycle::itl`.
    pub itl: u32,
    /// Contraction window of the soft limit (`.options fs_itlw=W`, 0..=8, default 3; 0 = a
    /// plain cap).
    pub itl_w: u32,
    /// Soft limit of the retry after a cut (`.options fs_itlb=B`, 0..=ITLB_MAX, default 2)
    /// `B * itl4` with the same contraction exemption, for at most
    /// `newton::ITLB_CHAIN - 1` cut retries in a row; 0 = the full limit (the backstop).
    pub itl_b: u32,
    /// Newton-fail step ceiling (`.options fs_nfcap=N`, 0 = off = the default since, 6 = the
    /// study value): after a repeated Newton failure of a step h, the next N
    /// accepted points ask for at most `fs_nfcapf * h` (default 0.3), so the regrowth after the
    /// h/8 retry does not run into the same failing step again. See `tran.rs` `nf_cap`.
    pub nfcap: u32,
    pub nfcapf: f64,
    /// Large-step node-voltage check (`.options fs_vgrow=K`, default `VGROW_DEFAULT`, 0 = off)
    /// an LT-compat candidate the
    /// charge LTE accepted at h >= `VGROW_MIN_REL` x maxstep is retried at h/2 when the
    /// node-voltage LTE (`VLte`, trtol multiplier K) asks for a step below h. See `tran.rs`.
    pub vgrow: f64,
    /// `fs_vgrowq=Q` (default `VGROWQ_DEFAULT`; 0 = every large step): the
    /// check cuts only after Q consecutive accepted points were quiet large steps (every checked
    /// node's node-voltage estimate at least `fs_vgrowm` x the step), or after a cut with no
    /// quiet point since.
    pub vgrowq: u32,
    /// `fs_vgrowm=M` (default `VGROWM_DEFAULT`, >= 1): the quiet margin of `fs_vgrowq`.
    pub vgrowm: f64,
    /// `fs_vgrowj=J` (default `VGROWJ_DEFAULT`, >= 0): a node counts as below only when the
    /// step also moved it by more than J x K x (reltol x scale + vntol), scale = the largest |v|
    /// of the independent voltage sources' nodes so far (an excursion, not a kink or a node
    /// leaving 0 V).
    pub vgrowj: f64,
    /// `fs_nfcapw=W` (default 8; 0 = every failure): the ceiling is set only by a failure within
    /// W accepted points of the previous one (a repeated failure at the same event).
    pub nfcapw: u32,
    /// G6 heightened-gmin hold (`.options fs_g6hold=K`, LT-compat opt-in):
    /// the Def Con gmin stays for the first K points accepted by the normal rule after a Def Con
    /// interval (each LTE-checked; the interval itself still closes at the first). Default 1 =
    /// the G6 rule (gmin returns after the first normal point's output); LTspice holds its Def
    /// Con for the Def Con point + 3 steps (K = 3). See `tran.rs` `g6_hold`.
    pub g6_hold: u32,
    /// G6 heightened-gmin level cap (`.options fs_g6gminlevel=K`; default
    /// `G6_GMIN_MAX_LEVEL`): Def Con raise n uses gmin * 2^(min(n, K) + 1).
    pub g6_gmin_max_level: u32,
    /// G3 trap-ringing threshold in charge units (default on): a charge
    /// state's step `|q0 - q1|` is compared with `G3_TOL_FACTOR * tol * h` (the ampere
    /// tolerance times the step: a charge). `.options fs_g3units=0` (ablation) restores the
    /// legacy `G3_TOL_FACTOR * tol` (amperes, blind on small capacitors). See
    /// `Guards::g3_state`.
    pub g3units: bool,
    /// The soft limit only while the storm detector is armed (`fs_itl=1`, the LT-compat
    /// default; `tran.rs` Storm); `fs_itl=2` (the fast-mode default): always.
    pub itl_adapt: bool,
    /// Storm window outcome (`.options fs_itlrej`, default on, `fs_itlrej=0` = off)
    /// a full-limit attempt that ran past itl4 counts as failed also when it
    /// converged but its point was not accepted (LTE, G2 or G5 rejection: its iterations were
    /// spent for nothing too).
    pub itl_rej: bool,
    /// FSSPEC-2 S1 rules of BJT, JFET, MOS2/3, OTA, SAMPLEHOLD, VARISTOR, MODULATOR, DAC5 and
    /// `.machine` (`fs_dev::api::RunCx::s1_lanes`): `.options
    /// fs_s1lanes=0` none (default), 1 all but MOS2/3, 2 all.
    pub s1_lanes: u8,
    /// D35 fast mode: transient step control answers to the LTE estimate alone
    /// (`tran.rs`), `trtol` is fixed to 1. RETIRED: always `false`, also
    /// with `.options fsmode=fast` (see `fsmode`); the code it selects is deleted later.
    pub fast: bool,
    /// Device bypass tolerance `kappa` (`fs_dev::api::RunCx::bypass`): fast
    /// mode `fs_spec::guards::FAST_BYPASS_KAPPA`, LT-compat 0 (off); `.options fs_bypass=<k>`
    /// (k >= 0, 0 = off) overrides it in either mode (not a spec in LT-compat).
    pub bypass: f64,
    /// BSIM3's bypass `kappa` (`fs_dev::api::RunCx::bypass_bsim3`): `bypass`
    /// when `fs_bypass` is given or in fast mode, else `LTC_BSIM3_BYPASS_KAPPA` (LT-compat
    /// default). `fs_bypass=0` turns it off (the behaviour before).
    pub bypass_bsim3: f64,
    /// The BJT's bypass `kappa` (`fs_dev::api::RunCx::bypass_bjt`): `bypass`
    /// when `fs_bypass` is given or in fast mode, else `LTC_BJT_BYPASS_KAPPA`.
    pub bypass_bjt: f64,
    /// The diode's bypass `kappa` (`fs_dev::api::RunCx::bypass_diode`), as
    /// `bypass_bjt` with `LTC_DIODE_BYPASS_KAPPA`.
    pub bypass_diode: f64,
    /// MOS1's bypass `kappa` (`fs_dev::api::RunCx::bypass_mos1`), as
    /// `bypass_bjt` with `LTC_MOS1_BYPASS_KAPPA`.
    pub bypass_mos1: f64,
    /// BSIM3's bypass from iteration 1 of an attempt (`RunCx::bypass_iter1`)
    /// on by default, `.options fs_bypass_it1=0` restores the
    /// attempt-local records (bypass from iteration 2) bit for bit.
    pub bypass_iter1: bool,
    /// BSIM3 kernel exp/log in the fast deterministic forms (`RunCx::fastexp`)
    /// on by default, `.options fs_fastexp=0`
    /// restores the double-double exp/log bit for bit.
    pub fastexp: bool,
    /// Limiting cut (`.options fs_limcut=N`): a
    /// converged attempt rejected by the LTE test, the strict rule or G5 whose Newton limited a
    /// device in at least `LIMCUT_ITERS` iterations retries at `h/8`, order 1 (as a Newton
    /// failure). 0 = off; 1 (default) = a VDMOS limited (`NonconClass::CutLimit`) and no
    /// switch region flipped in the attempt; 2 = any NONCON, only when iteration 1 did not
    /// limit and the step had grown; 3 = any NONCON (every device, switch flips included).
    pub limcut: u32,
    /// Crossing cut (`.options fs_xcut=0|1`):
    /// a converged candidate on which an implicit A-device switched its output across a
    /// step longer than its crossing bracket (`Group::xcut_event`) retries at `h/8`, order 1 (as
    /// a Newton failure). Default 1; 0 restores the previous acceptance.
    pub xcut: bool,
    /// Crossing-cut prediction (`.options fs_xpred=0|1`, predicted form)
    /// with `fs_xcut`, a group whose crossing cut has fired bounds the
    /// next step so the candidate is predicted not to cut again (`Group::xpred_step`): a
    /// shorter step before the solve instead of a rejected solve. Default 1; 0 = the cut alone.
    pub xpred: bool,
    /// B-source trip cut (`.options fs_btrip=0|1`)
    /// a converged candidate on which a B `V=`/`I=` or E/G `VALUE=` source moved by
    /// more than its `tripdv` from the last accepted point in a step longer than its `tripdt`
    /// (`Group::btrip_event`) retries at `h/8`, order 1, as LTspice 17.2.4. Default 1; 0 turns
    /// the rule off (diagnostics).
    pub btrip: bool,
    /// G16 step cut (`.options fs_g16cut=N`, `g16cut.rs`): Newton
    /// loads from which a candidate across a discrete-state change retries at `h/4`, order 1.
    /// Default 0 = off; 1 = `G16CUT_LOADS`.
    pub g16cut: u64,
    /// Driven-switch cut (`.options fs_xdrv=0|1`):
    /// a converged trapezoidal candidate on which an A-device output switched
    /// and a hard switch it controls changed state (`Engine::xdrv_event`) retries at `h/8`,
    /// order 1 (a crossing cut), once per flip. Default 1; 0 restores the previous
    /// acceptance.
    pub xdrv: bool,
    /// Free hard switches (`.options fs_xhard=0|1|2`,
    /// /16): 1 = cut (a converged trapezoidal candidate whose free hard switch
    /// flip was carried by the step-13 latch out of a rejected attempt retries at `h/8`, order
    /// 1, once per flip); 2 (default) = no carry (a retry does not take a free hard switch's
    /// flip from the rejected attempt, `Engine::xhard_unlatch`); 0 = neither (the previous
    /// behaviour).
    pub xhard: u8,
    /// Order-1 step after an inductor-current interruption (`.options fs_xhbe`)
    /// at an accepted point where a free hard switch
    /// turned off and a linear inductor's current changed by more than half, the next step
    /// runs at order 1 (`xhbe`). Default 1; 0 restores the previous behaviour.
    pub xhbe: bool,
    /// Switch-crossing location (`.options fs_swloc=0|1`)
    /// a converged candidate on which a free hard switch flipped retries so that it
    /// ends just before the located crossing; the next step crosses it at order 1 with at
    /// most `maxstep * 10^-fs_swlocj` beyond it, with a step floor around the crossing
    /// Once per flip; held while flips are dense. Default 1
    /// 0 restores the previous behaviour.
    pub swloc: bool,
    /// The jump step of `fs_swloc` past the located crossing, `maxstep * 10^-k`
    /// (`.options fs_swlocj=k`, 1..=9, default 1; k >= 2 resolves sub-ps switch
    /// transients LTspice never shows).
    pub swlocj: u8,
    /// OP envelope check (`.options fs_openv`, op.rs `op_checked`): on by default; 0
    /// accepts a direct Newton OP beyond the envelope without the second opinion.
    pub openv: bool,
    /// BSIM3 latent lanes (LAT-1, `RunCx::latent_bsim3`): `.options fs_latent=<k>`
    /// (k >= 0, 0 = off), default `fs_spec::guards::LTC_BSIM3_LATENT_K`.
    pub latent_bsim3: f64,
    /// Fast mode: the deck's own `trtol`, reported and ignored (`None`: not given).
    pub trtol_ignored: Option<f64>,
    /// S1 ordering rule (`.options fs_luhybrid=<k>`: [`fs_lu::S1Order::Hybrid`] `k`, 0 = the
    /// default minimum degree; not a spec).
    pub lu_s1: fs_lu::S1Order,
    /// G17 re-pivot (`.options fs_g17repivot=<pivrel>`; default 0 = off,
    /// not a spec): when G17 refinement does not converge, the LU is reordered with
    /// `pivrel = max(pivrel, this)` for the rest of the run and the iteration repeated (once).
    pub g17_repivot: f64,
    /// Fast-mode step-rule tuning (`.options fs_ftrtol fs_fsafety fs_faccept fs_fgrow
    /// fs_fnosrc`; read only with `fsmode=fast`, not a spec: the defaults
    /// are the spec).
    pub ftune: FastTune,
}

/// Fast-mode step-rule tuning knobs (`None`: the spec value). Measurement aids
/// for the fast-mode step rules; LT-compat never reads them.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FastTune {
    /// `fs_fsafety`: the next step's fraction of the LTE estimate.
    pub safety: Option<f64>,
    /// `fs_faccept`: a point is accepted iff `est >= faccept * h`.
    pub accept: Option<f64>,
    /// `fs_fgrow`: the largest step growth factor per point.
    pub grow: Option<f64>,
    /// `fs_fvtol`: the node-voltage LTE's tolerance multiplier (`tran.rs` `VLte`).
    pub vtol: Option<f64>,
    /// `fs_fvinst=1`: the node-voltage LTE tolerance relative to the instantaneous |v| (not the
    /// signal's running maximum).
    pub vinst: bool,
    /// `fs_fvmode`: the node-voltage LTE's part in acceptance: 0 steers the next step only,
    /// 1 also rejects once per point, 2 rejects whenever it fails (`tran.rs` `VLte`).
    pub vmode: Option<u8>,
    /// `fs_fdtrtol`: the `trtol` of the devices' own step estimates in fast mode (T-line wave
    /// LTE, A-devices; default: fast mode's `trtol`).
    pub dtrtol: Option<f64>,
    /// `fs_fnobe=1`: no forced backward-Euler steps (G3 damping, G4 decision restarts).
    pub nobe: bool,
    /// `fs_fbkr`: the step after a breakpoint as a fraction of `min(saveDelta, span)`.
    pub bkr: Option<f64>,
    /// `fs_fnosrc=1`: no source step rules (SIN/PWL caps, PULSE corner rule).
    pub nosrc: bool,
    /// `fs_fmaxdiv`: the step cap `tstop / fmaxdiv` when the deck gives neither `.tran` Tmax
    /// nor `.options maxstep` (LT-compat: `tstop / 1024`). Only the step cap: `delmin`, the
    /// breakpoint tolerance, the floor and EXP's defaults keep LTspice's maxstep.
    pub maxdiv: Option<f64>,
    /// `fs_fevent`: the acceptance threshold at an event point (G2 jump, G3, G4 decision
    /// flip), `est >= fevent * h` (LT-compat: 0.9); unset: events change nothing.
    pub event: Option<f64>,
}

/// `.tran` parameters.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TranSpec {
    pub tstep: f64,
    pub tstop: f64,
    pub tstart: f64,
    pub tmax: Option<f64>,
    pub uic: bool,
    /// `startup`: DC-only independent sources ramp from 0 over 20 us (the source kind reads
    /// the flag from the IR analysis).
    pub startup: bool,
}

/// LTspice options in fs-ir `Options::other` that the core reads (`itl6`;
/// `itl2`).
const LT_OPTIONS: &[&str] = &["itl2", "itl6"];

/// Largest `itl2` accepted; larger values decline (`lt:option:itl2:invalid`).
const ITL2_MAX: u32 = 1_000_000;

/// Options that only affect output formatting or that LTspice ignores; any other key in fs-ir
/// `Options::other` that no module reads is a decline, whatever its value.
const IGNORED_OPTIONS: &[&str] = &[
    "numdgt",
    // `.meas` log digits: read by fs-cli (fs-out `MeasDigits`)
    "measdgt",
    "nomarch",
    "plotreltol",
    "plotvntol",
    "plotabstol",
    "nowave",
    "noopiter",
    // SPICE3/ngspice run statistics flag: LTspice 17.2.4 runs ISCAS85 decks with
    // `.OPTIONS GMIN=1e-015 ABSTOL=1e-13 ACCT` without a message (testdata ngspice
    // refs/ltspice-17.2.4/.../85/c880.log)
    "acct",
    // `.meas` display of complex results (fs-out `CplxFmt`)
    "meascplxfmt",
];

/// G24 round-off step floor factor without `.options fs_g24` (on by default; `fs_g24=0` off).
const G24_DEFAULT: f64 = fs_spec::guards::G24_FLOOR_FACTOR;

/// fastspice-only options the core itself reads.
pub const OPTIONS: &[&str] = &[
    "fs_crawl",
    "fs_ncrawl",
    "fs_dccrawl",
    "fs_g2floor",
    "fs_g23",
    "fs_g24",
    "fs_uicfirst",
    "fs_g12stop",
    "fs_dtq",
    "fs_dtqmin",
    "fs_ldak",
    "fs_g13n",
    "fs_dvconv",
    "fs_ldreuse",
    "fs_accept09",
    "fs_g5itl",
    "fs_bandv",
    "fs_bandm",
    "fs_ltstep",
    "fs_rpred",
    "fs_lumaxfma",
    "fs_luloopfma",
    "fs_g4rate",
    "fs_g4probeb",
    "fs_g4probek",
    "fs_g4probe",
    "fs_ghost",
    "fs_g19",
    "fs_g17stall",
    "fs_ghostq",
    "fs_ghostb",
    "fs_ghostj",
    "fs_g21",
    "fs_ncut",
    "fs_itl",
    "fs_srclt",
    "fs_srcscale",
    "fs_itlw",
    "fs_itlb",
    "fs_nfcap",
    "fs_nfcapf",
    "fs_vgrow",
    "fs_vgrowq",
    "fs_vgrowm",
    "fs_vgrowj",
    "fs_nfcapw",
    "fs_g6hold",
    "fs_g6gminlevel",
    "fs_g3units",
    "fs_itlrej",
    "fs_s1lanes",
    "fsmode",
    "fs_luhybrid",
    "fs_g17repivot",
    "fs_bypass",
    // read by fs-cli's output stage (fast mode: LTspice's output smoothing on/off)
    "fs_fastsmooth",
    "fs_ftrtol",
    "fs_fsafety",
    "fs_faccept",
    "fs_fgrow",
    "fs_fnosrc",
    "fs_fvtol",
    "fs_fvinst",
    "fs_fvmode",
    "fs_fdtrtol",
    "fs_fnobe",
    "fs_fbkr",
    "fs_bypass_it1",
    "fs_fastexp",
    "fs_limcut",
    "fs_xcut",
    "fs_xpred",
    "fs_btrip",
    "fs_g16cut",
    "fs_xdrv",
    "fs_xhard",
    "fs_xhbe",
    "fs_swloc",
    "fs_swlocj",
    "fs_openv",
    "fs_latent",
    "fs_fmaxdiv",
    "fs_fevent",
];

/// `fs_g17repivot`: the last setting wins; 0 (off) or a pivot threshold in (0, 1].
fn g17_repivot(c: &Circuit) -> Result<f64, Decline> {
    match c
        .options
        .other
        .iter()
        .rev()
        .find(|p| p.key == "fs_g17repivot")
    {
        None => Ok(0.0),
        Some(p) => match p.value {
            fs_ir::Value::Num(v) if (0.0..=1.0).contains(&v) => Ok(v),
            _ => Err(Decline::new(
                "lt:option:fs_g17repivot:invalid",
                None,
                "option fs_g17repivot must be 0 (off) or a pivot threshold in (0, 1]".to_string(),
            )),
        },
    }
}

/// `fs_bypass`: the last setting wins; a finite number >= 0 (0 = off).
/// Default: `FAST_BYPASS_KAPPA` in fast mode, 0 (off) in LT-compat.
fn bypass(c: &Circuit, fast: bool) -> Result<f64, Decline> {
    match c.options.other.iter().rev().find(|p| p.key == "fs_bypass") {
        None if fast => Ok(fs_spec::guards::FAST_BYPASS_KAPPA),
        None => Ok(0.0),
        Some(p) => match p.value {
            fs_ir::Value::Num(v) if v.is_finite() && v >= 0.0 => Ok(v),
            _ => Err(Decline::new(
                "fs:option:fs_bypass",
                None,
                "fs_bypass must be a number >= 0",
            )),
        },
    }
}

/// `fs_latent` (LAT-1): the last setting wins; a number >= 0 (0 = off).
fn latent_bsim3(c: &Circuit) -> Result<f64, Decline> {
    match c.options.other.iter().rev().find(|p| p.key == "fs_latent") {
        None => Ok(fs_spec::guards::LTC_BSIM3_LATENT_K),
        Some(p) => match p.value {
            fs_ir::Value::Num(v) if v.is_finite() && v >= 0.0 => Ok(v),
            _ => Err(Decline::new(
                "fs:option:fs_latent",
                None,
                "fs_latent must be a number >= 0",
            )),
        },
    }
}

/// `fs_s1lanes`: the last setting wins; 0, 1 or 2, default 0
/// (level 1 moved the error against LTspice beyond the reltol noise spread on
/// LTC7800 and LTC3260).
fn s1_level(c: &Circuit) -> Result<u8, Decline> {
    match c.options.other.iter().rev().find(|p| p.key == "fs_s1lanes") {
        None => Ok(0),
        Some(p) => match p.value {
            fs_ir::Value::Num(v) if v == 0.0 || v == 1.0 || v == 2.0 => Ok(v as u8),
            _ => Err(Decline::new(
                "lt:option:fs_s1lanes:invalid",
                None,
                "option fs_s1lanes must be 0, 1 or 2".to_string(),
            )),
        },
    }
}

/// BSIM3's bypass `kappa`: `fs_bypass` when given (any mode), the fast-mode default in fast
/// mode, else the LT-compat BSIM3 default.
fn bypass_bsim3(c: &Circuit, fast: bool) -> Result<f64, Decline> {
    if fast || c.options.other.iter().any(|p| p.key == "fs_bypass") {
        bypass(c, fast)
    } else {
        Ok(fs_spec::guards::LTC_BSIM3_BYPASS_KAPPA)
    }
}

/// A kind's bypass `kappa`: `fs_bypass` when given (any mode), the fast-mode default in fast
/// mode, else the kind's LT-compat default `ltc`.
fn bypass_kind(c: &Circuit, fast: bool, ltc: f64) -> Result<f64, Decline> {
    if fast || c.options.other.iter().any(|p| p.key == "fs_bypass") {
        bypass(c, fast)
    } else {
        Ok(ltc)
    }
}

/// `fs_lumaxfma`: the last setting wins; a positive integer up to `G14_LU_FMA_CAP`.
/// Fast mode's step-grid size gate: the least static L+U entry count at which the grid's
/// factorization reuse outweighs its extra steps. Calibrated by A/B timing on an Apple M4 on 32 test
/// decks where the grid acts plus pg_rc70/pg_rc100/pdn_mesh (fast mode):
/// every deck with 465 entries or fewer was in band or slower (down to 0.79x), the one
/// with 2390 in band (0.998), pdn_mesh (77673) 2.18x, pg_rc70 (170617) 6.88x, pg_rc100
/// (400525) 8.49x. 2048 is the power of two below the smallest deck that did not lose.
pub(crate) const DTQ_MIN_LU_ENTRIES: u64 = 2048;

/// `fs_dtq` / `fs_dtqmin`: (grid on, size gate). Without `fs_dtq` the grid
/// follows fast mode with the size gate [`DTQ_MIN_LU_ENTRIES`]; an explicit `fs_dtq` wins and
/// carries no gate; `fs_dtqmin` (an integer >= 0) sets the gate in either case.
fn dt_quant(c: &Circuit, fast_v2: bool) -> Result<(bool, u64), Decline> {
    let find = |k: &str| c.options.other.iter().rev().find(|p| p.key == k);
    let (on, min) = match find("fs_dtq") {
        None if fast_v2 => (true, DTQ_MIN_LU_ENTRIES),
        None => (false, 0),
        Some(p) => (!matches!(p.value, fs_ir::Value::Num(v) if v == 0.0), 0),
    };
    match find("fs_dtqmin") {
        None => Ok((on, min)),
        Some(p) => match p.value {
            fs_ir::Value::Num(v) if v >= 0.0 && v <= u32::MAX as f64 && v.fract() == 0.0 => {
                Ok((on, v as u64))
            }
            _ => Err(Decline::new(
                "lt:option:fs_dtqmin:invalid",
                None,
                format!("option fs_dtqmin must be an integer in 0..={}", u32::MAX),
            )),
        },
    }
}

fn lu_max_fma(c: &Circuit) -> Result<u64, Decline> {
    use fs_spec::guards::{G14_LU_FMA_CAP, G14_LU_MAX_FMA};
    match c
        .options
        .other
        .iter()
        .rev()
        .find(|p| p.key == "fs_lumaxfma")
    {
        None => Ok(G14_LU_MAX_FMA),
        Some(p) => match p.value {
            fs_ir::Value::Num(v) if v >= 1.0 && v <= G14_LU_FMA_CAP as f64 && v.fract() == 0.0 => {
                Ok(v as u64)
            }
            _ => Err(Decline::new(
                "lt:option:fs_lumaxfma:invalid",
                None,
                format!("option fs_lumaxfma must be an integer in 1..={G14_LU_FMA_CAP}"),
            )),
        },
    }
}

/// `fs_luloopfma`: the last setting wins; an integer in `0..=G14_LU_LOOP_FMA_MAX` (0 = no loop
/// tier).
fn lu_loop_fma(c: &Circuit) -> Result<u64, Decline> {
    use fs_spec::guards::{G14_LU_LOOP_FMA, G14_LU_LOOP_FMA_MAX};
    match c
        .options
        .other
        .iter()
        .rev()
        .find(|p| p.key == "fs_luloopfma")
    {
        None => Ok(G14_LU_LOOP_FMA),
        Some(p) => match p.value {
            fs_ir::Value::Num(v)
                if v >= 0.0 && v <= G14_LU_LOOP_FMA_MAX as f64 && v.fract() == 0.0 =>
            {
                Ok(v as u64)
            }
            _ => Err(Decline::new(
                "lt:option:fs_luloopfma:invalid",
                None,
                format!("option fs_luloopfma must be an integer in 0..={G14_LU_LOOP_FMA_MAX}"),
            )),
        },
    }
}

/// `fs_g4rate`: the last setting wins; an integer in `0..=G4_RATE_K_MAX` (0 = off); default
/// `G4_RATE_K`.
fn g4_rate(c: &Circuit) -> Result<u32, Decline> {
    use fs_spec::guards::{G4_RATE_K, G4_RATE_K_MAX};
    match c.options.other.iter().rev().find(|p| p.key == "fs_g4rate") {
        None => Ok(G4_RATE_K),
        Some(p) => match p.value {
            fs_ir::Value::Num(v)
                if (0.0..=G4_RATE_K_MAX as f64).contains(&v) && v.fract() == 0.0 =>
            {
                Ok(v as u32)
            }
            _ => Err(Decline::new(
                "lt:option:fs_g4rate:invalid",
                None,
                format!("option fs_g4rate must be an integer in 0..={G4_RATE_K_MAX}"),
            )),
        },
    }
}

/// `fs_ghostq`: the last setting wins; an integer in `0..=G18_QUIET_MAX` (0 = off); default
/// `G18_QUIET`.
fn ghost_q(c: &Circuit) -> Result<u32, Decline> {
    use fs_spec::guards::{G18_QUIET, G18_QUIET_MAX};
    match c.options.other.iter().rev().find(|p| p.key == "fs_ghostq") {
        None => Ok(G18_QUIET),
        Some(p) => match p.value {
            fs_ir::Value::Num(v)
                if (0.0..=G18_QUIET_MAX as f64).contains(&v) && v.fract() == 0.0 =>
            {
                Ok(v as u32)
            }
            _ => Err(Decline::new(
                "lt:option:fs_ghostq:invalid",
                None,
                format!("option fs_ghostq must be an integer in 0..={G18_QUIET_MAX}"),
            )),
        },
    }
}

/// `fs_ncut` (study): the last setting wins; an integer bit set in
/// `0..=NCUT_BITS_MAX` (0 = off, default).
fn ncut_bits(c: &Circuit) -> Result<u32, Decline> {
    let max = crate::newton::NCUT_BITS_MAX;
    match c.options.other.iter().rev().find(|p| p.key == "fs_ncut") {
        None => Ok(0),
        Some(p) => match p.value {
            fs_ir::Value::Num(v) if (0.0..=max as f64).contains(&v) && v.fract() == 0.0 => {
                Ok(v as u32)
            }
            _ => Err(Decline::new(
                "lt:option:fs_ncut:invalid",
                None,
                format!("option fs_ncut must be an integer in 0..={max}"),
            )),
        },
    }
}

/// `fs_itlb` default: the retry after a single cut gets a soft limit at 2 * itl4
const ITL_B_DEFAULT: u32 = 2;
/// `fs_nfcap`: largest value, and the defaults of the point
/// count, the window `fs_nfcapw` and the ceiling factor `fs_nfcapf`.
const NFCAP_MAX: u32 = 1000;
/// Off by default; with 6 the ceiling ended 9 corpus decks
/// that ran without it in "time step too small".
const NFCAP_DEFAULT: u32 = 0;
const NFCAPW_DEFAULT: u32 = 8;
const NFCAPF_DEFAULT: f64 = 0.3;
/// `fs_vgrow` default: the node-voltage LTE's trtol
/// multiplier for large steps. Chosen as the cheapest setting that resolved all 122 grid-phase
/// variants of the deck (K 1: same, +1 % more points; K 3: 2 misses).
pub const VGROW_DEFAULT: f64 = 2.0;
/// `fs_vgrowq` / `fs_vgrowm` / `fs_vgrowj` defaults: see
/// `Opts::vgrowq`. One-at-a-time sweep around the defaults (switch terminals
/// unchecked): the grid-phase variants (62 + 60) all resolve
/// with Q 0-8 (16: 13 + 3 misses; Q 0 cuts k1_e2e_id 5 times), M 1-4 (5: 1 miss, 6: 2; M 1-2
/// lose the public dip, vgrow_dip min 0.319 vs LTspice 0.116), J 0-16 (32: 5 misses, 64: 18; J 0
/// and 4 cut the public kink decks dl_pwl and k1_e2e_id) and K 1-2 (3: 1 miss). J 16 is the
/// geometric middle of the kink-free 8 and the missing 32; Q 4 and M 3 sit inside their ranges.
pub const VGROWQ_DEFAULT: u32 = 4;
pub const VGROWM_DEFAULT: f64 = 3.0;
pub const VGROWJ_DEFAULT: f64 = 16.0;
/// `fs_g6hold`: default 1 (the G6 rule) and largest value.
const G6_HOLD_DEFAULT: u32 = 1;
const G6_HOLD_MAX: u32 = 64;
/// `fs_itlw` default: the soft limit's contraction window.
const ITL_W_DEFAULT: u32 = 3;
/// `fs_itl` default in LT-compat mode: 1 = storm-armed soft limit
/// (no regression deck worse, tests/decks bit-identical).
const ITL_MODE_DEFAULT: u32 = 1;
/// `fs_itl` default in fast mode: off (held: `fs_itl=2` makes 2-3 regression decks fail
/// in fast mode; candidate 2 = always).
const ITL_MODE_DEFAULT_FAST: u32 = 0;
/// `fs_limcut` default (limiting cut).
const LIMCUT_DEFAULT: u32 = 1;

/// Largest `itl6` accepted (levels of 1e-6; the ramp's firing bound `SRC0_MAX_STEPS` ends
/// longer schedules anyway); larger values decline (`lt:option:itl6:invalid`).
const ITL6_MAX: u32 = 1_000_000;

/// An integer fastspice option in `lo..=hi` (the last setting wins; absent = `def`); anything
/// else declines (`lt:option:<key>:invalid`).
fn int_opt(c: &Circuit, key: &str, lo: u32, hi: u32, def: u32) -> Result<u32, Decline> {
    match c.options.other.iter().rev().find(|p| p.key == key) {
        None => Ok(def),
        Some(p) => match p.value {
            fs_ir::Value::Num(v) if (lo as f64..=hi as f64).contains(&v) && v.fract() == 0.0 => {
                Ok(v as u32)
            }
            _ => Err(Decline::new(
                format!("lt:option:{key}:invalid"),
                None,
                format!("option {key} must be an integer in {lo}..={hi}"),
            )),
        },
    }
}

/// `fs_rpred` (study): the last setting wins; 0 (off, default) to 4.
fn rpred(c: &Circuit) -> Result<u32, Decline> {
    match c.options.other.iter().rev().find(|p| p.key == "fs_rpred") {
        None => Ok(0),
        Some(p) => match p.value {
            fs_ir::Value::Num(v) if (0.0..=4.0).contains(&v) && v.fract() == 0.0 => Ok(v as u32),
            _ => Err(Decline::new(
                "lt:option:fs_rpred:invalid",
                None,
                "option fs_rpred must be an integer in 0..=4".to_string(),
            )),
        },
    }
}

/// `.options fsmode=...` as requested by the deck (the one parser, also used by
/// fs-cli for its warning).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FsMode {
    /// `ltcompat` / `0` or no `fsmode` option: the default engine (LT-compat FSSPEC-2).
    LtCompat,
    /// `fast` / `1`: fast mode v2: the default engine with the step grid
    /// on unless `fs_dtq` is given; fs-cli prints `FAST_MODE_NOTE` once. The
    /// retired D35 v1 code stays off.
    Fast,
}

/// The one-line note for a fast-mode run (stderr and log).
pub const FAST_MODE_NOTE: &str = "fast mode: default engine with the step grid";

/// `.options fsmode=...` (the last setting wins; key and value case-insensitive): `fast` / `1`
/// = fast mode v2, `ltcompat` / `0` (default) = LT-compat. Any other value declines
/// (never a silent default).
pub fn fsmode(c: &Circuit) -> Result<FsMode, Decline> {
    let Some(p) = c
        .options
        .other
        .iter()
        .rev()
        .find(|p| p.key.eq_ignore_ascii_case("fsmode"))
    else {
        return Ok(FsMode::LtCompat);
    };
    match &p.value {
        fs_ir::Value::Num(v) if *v == 1.0 => Ok(FsMode::Fast),
        fs_ir::Value::Num(v) if *v == 0.0 => Ok(FsMode::LtCompat),
        fs_ir::Value::Str(s) if s.eq_ignore_ascii_case("fast") => Ok(FsMode::Fast),
        fs_ir::Value::Str(s) if s.eq_ignore_ascii_case("ltcompat") => Ok(FsMode::LtCompat),
        _ => Err(Decline::new(
            "fs:option:fsmode",
            None,
            "fsmode must be fast (1) or ltcompat (0)",
        )),
    }
}

/// `fs_luhybrid`: the last setting wins; 0 (the default) or an integer in
/// `1..=S1Order::HYBRID_MAX_K`.
fn lu_s1(c: &Circuit) -> Result<fs_lu::S1Order, Decline> {
    use fs_lu::S1Order;
    match c
        .options
        .other
        .iter()
        .rev()
        .find(|p| p.key == "fs_luhybrid")
    {
        None => Ok(S1Order::MinDegree),
        Some(p) => match p.value {
            fs_ir::Value::Num(v)
                if v >= 0.0 && v <= S1Order::HYBRID_MAX_K as f64 && v.fract() == 0.0 =>
            {
                Ok(match v as u32 {
                    0 => S1Order::MinDegree,
                    k => S1Order::Hybrid(k),
                })
            }
            _ => Err(Decline::new(
                "lt:option:fs_luhybrid:invalid",
                None,
                format!(
                    "option fs_luhybrid must be an integer in 0..={}",
                    S1Order::HYBRID_MAX_K
                ),
            )),
        },
    }
}

/// Default tolerance multiplier of the band-acceptance voltage guard (`Opts::band_vtol`)
/// Chosen by data at 2bf0d307 with `BAND_MOVE_DEFAULT`:
/// the grids (16 tstop variants x 24 .step points) latch 31/384 points without the guard,
/// 0 at 2, 3 and 5, 2 at 7 (the 5 grid re-run at a904e7ac: 0/384). 5 (main
/// 10-17) rejects least while closing the grid: on the deck it fires 1-5 times per .step
/// (3: 4-11) and matches LTspice (fs-wavecmp PASS; 3 stepped over a fast dip after its start-up
/// firings shifted the time grid); 1 = the move-blind broad form cost Tier L -5.8 %.
pub const BAND_VTOL_DEFAULT: f64 = 5.0;

/// Default trigger of the band guard (`Opts::band_move`): a node moves by more than this
/// fraction of its scale in the step (a regime change such as a latch flipping, not a smooth
/// signal's step; with 0, every band step is judged: xtal_pierce 325k rejections).
pub const BAND_MOVE_DEFAULT: f64 = 0.5;

/// A fastspice-only number >= 0 (`fs_bandv`, `fs_bandm`): the last setting wins, `default`
/// when not given; negative or non-finite declines `lt:option:<key>:invalid`.
fn fs_nonneg(c: &Circuit, key: &str, default: f64) -> Result<f64, Decline> {
    match c.options.other.iter().rev().find(|p| p.key == key) {
        None => Ok(default),
        Some(p) => match p.value {
            fs_ir::Value::Num(v) if v.is_finite() && v >= 0.0 => Ok(v),
            _ => Err(Decline::new(
                format!("lt:option:{key}:invalid"),
                None,
                format!("option {key} must be finite and >= 0"),
            )),
        },
    }
}

/// A fastspice-only positive number (fast-mode tuning): the last setting wins; `None` when
/// not given; finite and > 0 else a decline.
fn fs_pos(c: &Circuit, key: &str) -> Result<Option<f64>, Decline> {
    match c.options.other.iter().rev().find(|p| p.key == key) {
        None => Ok(None),
        Some(p) => match p.value {
            fs_ir::Value::Num(v) if v.is_finite() && v > 0.0 => Ok(Some(v)),
            _ => Err(Decline::new(
                format!("lt:option:{key}:invalid"),
                None,
                format!("option {key} must be finite and > 0"),
            )),
        },
    }
}

/// `fs_fvmode`: the last setting wins; 0, 1 or 2.
fn fs_vmode(c: &Circuit) -> Result<Option<u8>, Decline> {
    match c.options.other.iter().rev().find(|p| p.key == "fs_fvmode") {
        None => Ok(None),
        Some(p) => match p.value {
            fs_ir::Value::Num(v) if v == 0.0 || v == 1.0 || v == 2.0 => Ok(Some(v as u8)),
            _ => Err(Decline::new(
                "lt:option:fs_fvmode:invalid".to_string(),
                None,
                "option fs_fvmode must be 0, 1 or 2".to_string(),
            )),
        },
    }
}

/// A fastspice-only on/off option: the last setting wins; off unless set to a nonzero number.
fn fs_flag(c: &Circuit, key: &str) -> bool {
    c.options
        .other
        .iter()
        .rev()
        .find(|p| p.key == key)
        .is_some_and(|p| matches!(p.value, fs_ir::Value::Num(v) if v != 0.0))
}

/// A fastspice-only option that is on by default: the last setting wins; off only when set
/// to 0.
fn fs_flag_on(c: &Circuit, key: &str) -> bool {
    c.options
        .other
        .iter()
        .rev()
        .find(|p| p.key == key)
        .is_none_or(|p| !matches!(p.value, fs_ir::Value::Num(v) if v == 0.0))
}

fn pos(v: Option<f64>, key: &str, dflt: f64) -> Result<f64, Decline> {
    match v {
        None => Ok(dflt),
        Some(x) if x.is_finite() && x >= 0.0 => Ok(x),
        Some(_) => Err(Decline::new(
            format!("lt:option:{key}:invalid"),
            None,
            format!("option {key} must be finite and >= 0"),
        )),
    }
}

impl Opts {
    pub fn resolve(c: &Circuit) -> Result<Opts, Decline> {
        let o = &c.options;
        let understood = |k: &str| {
            IGNORED_OPTIONS.contains(&k)
                || fs_dev::ltadev::OPTIONS.contains(&k)
                || fs_dev::linear::OPTIONS.contains(&k)
                || fs_dev::crser::OPTIONS.contains(&k)
                || OPTIONS.contains(&k)
                || LT_OPTIONS.contains(&k)
        };
        if let Some(p) = o.other.iter().find(|p| !understood(p.key.as_str())) {
            return Err(Decline::new(
                format!("lt:option:{}", p.key),
                None,
                "option not understood by the engine",
            ));
        }
        let method = o.method.unwrap_or(Method::ModTrap);
        let maxord = o.maxord.unwrap_or(2);
        if !(1..=2).contains(&maxord) {
            return Err(Decline::new(
                "lt:option:maxord",
                None,
                "maxord must be 1 or 2",
            ));
        }
        // fast mode v2 = the default engine + the step grid; the retired D35
        // v1 code stays off (`fast`) until it is deleted
        let fast_v2 = fsmode(c)? == FsMode::Fast;
        let fast = false;
        let (dt_quant, dt_quant_min) = dt_quant(c, fast_v2)?;
        let itl4 = o.itl4.unwrap_or(d::ITL4.value as u32);
        // LTspice's `itl6`: a whole number of source steps >= 1 (else a loud decline)
        let itl6 = int_opt(c, "itl6", 1, ITL6_MAX, fs_spec::op::SRC_LT_N)?;
        let itl1 = o.itl1.unwrap_or(d::ITL1.value as u32).max(1);
        // LTspice's `itl2`: a whole number >= 1 (else a loud decline); default `itl1`
        let itl2_dc = int_opt(c, "itl2", 1, ITL2_MAX, itl1)?;
        // LT-compat step rules (`.options fs_ltstep=1`):
        // the defaults of `fs_accept09` (1), `fs_itl` (2) and `fs_itlw` (0) become LTspice's
        // rules; an explicit setting of each still wins
        let ltstep = fs_flag(c, "fs_ltstep");
        // transient soft limit at itl4: `fs_itl` 0 = off, 1 =
        // while a storm is detected (LT-compat default), 2 = always (fast-mode default); an
        // itl4 of 100 or more (or below 2) keeps only the full limit
        let itl_mode = int_opt(
            c,
            "fs_itl",
            0,
            2,
            if ltstep {
                2
            } else if fast {
                ITL_MODE_DEFAULT_FAST
            } else {
                ITL_MODE_DEFAULT
            },
        )?;
        let itl = if itl_mode > 0 && (2..100).contains(&itl4) {
            itl4
        } else {
            0
        };
        Ok(Opts {
            reltol: pos(o.reltol, "reltol", d::RELTOL.value)?,
            abstol: pos(o.abstol, "abstol", d::ABSTOL.value)?,
            vntol: pos(o.vntol, "vntol", d::VNTOL.value)?,
            chgtol: pos(o.chgtol, "chgtol", d::CHGTOL.value)?,
            // fast mode: the LTE tolerance IS reltol (D35 section 6)
            trtol: if fast {
                fs_pos(c, "fs_ftrtol")?.unwrap_or(fs_spec::guards::FAST_TRTOL)
            } else {
                pos(o.trtol, "trtol", d::TRTOL.value)?
            },
            gmin: pos(o.gmin, "gmin", d::GMIN.value)?,
            gshunt: pos(o.gshunt, "gshunt", 0.0)?,
            cshunt: pos(o.cshunt, "cshunt", 0.0)?,
            pivrel: pos(o.pivrel, "pivrel", d::PIVREL.value)?,
            pivtol: pos(o.pivtol, "pivtol", d::PIVTOL.value)?,
            itl1,
            itl1_direct: o.itl1.map_or(d::ITL1_DIRECT_MIN.value as u32, |v| {
                v.max(d::ITL1_DIRECT_MIN.value as u32)
            }) - 1,
            itl2_dc,
            itl4: o.itl4.unwrap_or(d::ITL4.value as u32),
            method,
            maxord,
            noopiter: o.noopiter,
            gminsteps: o.gminsteps.unwrap_or(1),
            srcsteps: if itl6 == 1 {
                0
            } else {
                o.srcsteps.unwrap_or(1)
            },
            itl6,
            srclt: int_opt(c, "fs_srclt", 0, 2, 0)?,
            srcscale: int_opt(c, "fs_srcscale", 0, 1, 0)?,
            tnom: o.tnom.unwrap_or(d::TNOM),
            maxstep: o.maxstep,
            // the last setting wins; any value but 0 keeps the bounds
            crawl_guard: o
                .other
                .iter()
                .rev()
                .find(|p| p.key == "fs_crawl")
                .is_none_or(|p| !matches!(p.value, fs_ir::Value::Num(v) if v == 0.0)),
            // the last setting wins; any value but 0 keeps the rescue
            ncrawl: o
                .other
                .iter()
                .rev()
                .find(|p| p.key == "fs_ncrawl")
                .is_none_or(|p| !matches!(p.value, fs_ir::Value::Num(v) if v == 0.0)),
            // the last setting wins; on unless set to 0
            dccrawl: o
                .other
                .iter()
                .rev()
                .find(|p| p.key == "fs_dccrawl")
                .is_none_or(|p| !matches!(p.value, fs_ir::Value::Num(v) if v == 0.0)),
            g2floor: o
                .other
                .iter()
                .rev()
                .find(|p| p.key == "fs_g2floor")
                .is_none_or(|p| !matches!(p.value, fs_ir::Value::Num(v) if v == 0.0)),
            g23: o
                .other
                .iter()
                .rev()
                .find(|p| p.key == "fs_g23")
                .is_none_or(|p| !matches!(p.value, fs_ir::Value::Num(v) if v == 0.0)),
            g24: o
                .other
                .iter()
                .rev()
                .find(|p| p.key == "fs_g24")
                .and_then(|p| match p.value {
                    fs_ir::Value::Num(v) if v.is_finite() && v >= 0.0 => Some(v),
                    _ => None,
                })
                .unwrap_or(G24_DEFAULT),
            uic_first: o
                .other
                .iter()
                .rev()
                .find(|p| p.key == "fs_uicfirst")
                .is_none_or(|p| !matches!(p.value, fs_ir::Value::Num(v) if v == 0.0)),
            g12_stop: o
                .other
                .iter()
                .rev()
                .find(|p| p.key == "fs_g12stop")
                .is_none_or(|p| !matches!(p.value, fs_ir::Value::Num(v) if v == 0.0)),
            dt_quant,
            dt_quant_min,
            ldak: fs_flag(c, "fs_ldak"),
            g13n: fs_flag_on(c, "fs_g13n"),
            dvconv: fs_flag(c, "fs_dvconv"),
            ldreuse: fs_flag(c, "fs_ldreuse"),
            accept09: if ltstep {
                fs_flag_on(c, "fs_accept09")
            } else {
                fs_flag(c, "fs_accept09")
            },
            g5itl: fs_flag(c, "fs_g5itl"),
            band_vtol: fs_nonneg(c, "fs_bandv", BAND_VTOL_DEFAULT)?,
            band_move: fs_nonneg(c, "fs_bandm", BAND_MOVE_DEFAULT)?,
            rpred: rpred(c)?,
            lu_max_fma: lu_max_fma(c)?,
            lu_loop_fma: lu_loop_fma(c)?,
            g4_rate: g4_rate(c)?,
            g4_probe_b: fs_flag(c, "fs_g4probeb"),
            g4_probe_k: fs_flag(c, "fs_g4probek"),
            g4_probe: fs_flag_on(c, "fs_g4probe"),
            ghost: fs_flag_on(c, "fs_ghost"),
            g19: fs_flag_on(c, "fs_g19"),
            g17stall: fs_flag_on(c, "fs_g17stall"),
            g21: fs_flag_on(c, "fs_g21"),
            ghost_q: ghost_q(c)?,
            ghost_b: fs_flag_on(c, "fs_ghostb"),
            ghost_j: fs_flag_on(c, "fs_ghostj"),
            ncut: ncut_bits(c)?,
            bypass: bypass(c, fast)?,
            bypass_bsim3: bypass_bsim3(c, fast)?,
            bypass_bjt: bypass_kind(c, fast, fs_spec::guards::LTC_BJT_BYPASS_KAPPA)?,
            bypass_diode: bypass_kind(c, fast, fs_spec::guards::LTC_DIODE_BYPASS_KAPPA)?,
            bypass_mos1: bypass_kind(c, fast, fs_spec::guards::LTC_MOS1_BYPASS_KAPPA)?,
            bypass_iter1: fs_flag_on(c, "fs_bypass_it1"),
            fastexp: fs_flag_on(c, "fs_fastexp"),
            limcut: int_opt(c, "fs_limcut", 0, 3, LIMCUT_DEFAULT)?,
            xcut: int_opt(c, "fs_xcut", 0, 1, 1)? == 1,
            xpred: int_opt(c, "fs_xpred", 0, 1, 1)? == 1,
            btrip: int_opt(c, "fs_btrip", 0, 1, 1)? == 1,
            g16cut: match int_opt(c, "fs_g16cut", 0, 1000, 0)? as u64 {
                1 => fs_spec::guards::G16CUT_LOADS,
                n => n,
            },
            xdrv: int_opt(c, "fs_xdrv", 0, 1, 1)? == 1,
            xhard: int_opt(c, "fs_xhard", 0, 2, 2)? as u8,
            xhbe: int_opt(c, "fs_xhbe", 0, 1, 1)? == 1,
            swloc: int_opt(c, "fs_swloc", 0, 1, 1)? == 1,
            swlocj: int_opt(c, "fs_swlocj", 1, 9, 1)? as u8,
            openv: fs_flag_on(c, "fs_openv"),
            latent_bsim3: latent_bsim3(c)?,
            itl,
            itl_w: int_opt(
                c,
                "fs_itlw",
                0,
                crate::newton::ITL_W_MAX,
                if ltstep { 0 } else { ITL_W_DEFAULT },
            )?,
            itl_b: int_opt(c, "fs_itlb", 0, crate::newton::ITLB_MAX, ITL_B_DEFAULT)?,
            nfcap: int_opt(c, "fs_nfcap", 0, NFCAP_MAX, NFCAP_DEFAULT)?,
            nfcapw: int_opt(c, "fs_nfcapw", 0, NFCAP_MAX, NFCAPW_DEFAULT)?,
            g6_hold: int_opt(c, "fs_g6hold", 1, G6_HOLD_MAX, G6_HOLD_DEFAULT)?,
            g6_gmin_max_level: int_opt(
                c,
                "fs_g6gminlevel",
                0,
                fs_spec::guards::G6_MAX_RAISES,
                fs_spec::guards::G6_GMIN_MAX_LEVEL,
            )?,
            g3units: fs_flag_on(c, "fs_g3units"),
            nfcapf: match fs_pos(c, "fs_nfcapf")? {
                Some(f) if f < 1.0 => f,
                Some(_) => {
                    return Err(Decline::new(
                        "lt:option:fs_nfcapf:invalid",
                        None,
                        "option fs_nfcapf must be in (0, 1)",
                    ));
                }
                None => NFCAPF_DEFAULT,
            },
            vgrow: match c.options.other.iter().rev().find(|p| p.key == "fs_vgrow") {
                None => VGROW_DEFAULT,
                Some(p) => match p.value {
                    fs_ir::Value::Num(v) if v.is_finite() && v >= 0.0 => v,
                    _ => {
                        return Err(Decline::new(
                            "lt:option:fs_vgrow:invalid",
                            None,
                            "option fs_vgrow must be finite and >= 0",
                        ));
                    }
                },
            },
            vgrowq: int_opt(c, "fs_vgrowq", 0, NFCAP_MAX, VGROWQ_DEFAULT)?,
            vgrowm: match c.options.other.iter().rev().find(|p| p.key == "fs_vgrowm") {
                None => VGROWM_DEFAULT,
                Some(p) => match p.value {
                    fs_ir::Value::Num(v) if v.is_finite() && v >= 1.0 => v,
                    _ => {
                        return Err(Decline::new(
                            "lt:option:fs_vgrowm:invalid",
                            None,
                            "option fs_vgrowm must be finite and >= 1",
                        ));
                    }
                },
            },
            vgrowj: match c.options.other.iter().rev().find(|p| p.key == "fs_vgrowj") {
                None => VGROWJ_DEFAULT,
                Some(p) => match p.value {
                    fs_ir::Value::Num(v) if v.is_finite() && v >= 0.0 => v,
                    _ => {
                        return Err(Decline::new(
                            "lt:option:fs_vgrowj:invalid",
                            None,
                            "option fs_vgrowj must be finite and >= 0",
                        ));
                    }
                },
            },
            itl_adapt: itl_mode == 1,
            itl_rej: fs_flag_on(c, "fs_itlrej"),
            s1_lanes: s1_level(c)?,
            fast,
            trtol_ignored: if fast { o.trtol } else { None },
            lu_s1: lu_s1(c)?,
            g17_repivot: g17_repivot(c)?,
            ftune: FastTune {
                safety: fs_pos(c, "fs_fsafety")?,
                accept: fs_pos(c, "fs_faccept")?,
                grow: fs_pos(c, "fs_fgrow")?,
                vtol: fs_pos(c, "fs_fvtol")?,
                vinst: fs_flag(c, "fs_fvinst"),
                vmode: fs_vmode(c)?,
                dtrtol: fs_pos(c, "fs_fdtrtol")?,
                nobe: fs_flag(c, "fs_fnobe"),
                bkr: fs_pos(c, "fs_fbkr")?,
                nosrc: fs_flag(c, "fs_fnosrc"),
                maxdiv: fs_pos(c, "fs_fmaxdiv")?,
                event: fs_pos(c, "fs_fevent")?,
            },
        })
    }
}

/// The analyses the core runs: at most one `.tran` and/or `.op`. Others decline.
pub fn analyses(c: &Circuit) -> Result<(Option<TranSpec>, bool), Decline> {
    let mut tran = None;
    let mut op = false;
    for a in &c.analyses {
        match a {
            Analysis::Tran {
                tstep,
                tstop,
                tstart,
                tmax,
                uic,
                startup,
            } => {
                if tran.is_some() {
                    return Err(Decline::new(
                        "lt:tran:multiple",
                        None,
                        "more than one .tran",
                    ));
                }
                let span_ok = tstop.is_finite()
                    && *tstop > 0.0
                    && tstart.is_finite()
                    && *tstart >= 0.0
                    && *tstart < *tstop;
                if !span_ok || !tstep.is_finite() || tmax.is_some_and(|m| !m.is_finite() || m < 0.0)
                {
                    return Err(Decline::new(
                        "lt:tran:invalid",
                        None,
                        "invalid .tran parameters",
                    ));
                }
                tran = Some(TranSpec {
                    tstep: *tstep,
                    tstop: *tstop,
                    tstart: *tstart,
                    tmax: *tmax,
                    uic: *uic,
                    startup: *startup,
                });
            }
            Analysis::Op => op = true,
            // small-signal and sweep analyses: crate::ac::SmallSignal (`.noise`: crate::noise)
            Analysis::Ac { .. }
            | Analysis::Dc { .. }
            | Analysis::Tf { .. }
            | Analysis::Noise { .. } => {}
        }
    }
    Ok((tran, op))
}

#[cfg(test)]
mod fs_option_tests {
    use super::*;

    fn circuit(opts: &[(&str, f64)]) -> Circuit {
        let mut c = Circuit::default();
        for (k, v) in opts {
            c.options.other.push(fs_ir::Param {
                key: (*k).into(),
                value: fs_ir::Value::Num(*v),
            });
        }
        c
    }

    /// LTspice's `itl2`: accepted as a whole number >= 1, default `itl1`; anything
    /// else declines `lt:option:itl2:invalid`.
    #[test]
    fn itl2_sets_the_dc_point_limit() {
        assert_eq!(Opts::resolve(&circuit(&[])).unwrap().itl2_dc, 100);
        assert_eq!(
            Opts::resolve(&circuit(&[("itl2", 3.0)])).unwrap().itl2_dc,
            3
        );
        let mut c = circuit(&[]);
        c.options.itl1 = Some(70);
        assert_eq!(Opts::resolve(&c).unwrap().itl2_dc, 70);
        for bad in [0.0, 2.5, -1.0] {
            let e = Opts::resolve(&circuit(&[("itl2", bad)])).unwrap_err();
            assert_eq!(e.key, "lt:option:itl2:invalid", "{bad}");
        }
    }

    /// `fs_ldak` / `fs_dvconv` are off by default, on for a nonzero value; the
    /// last setting wins.
    /// `fs_bandv` defaults to `BAND_VTOL_DEFAULT`, 0 switches the guard off, the last
    /// setting wins; negative or non-finite declines `lt:option:fs_bandv:invalid`.
    #[test]
    fn band_vtol_default_off_and_invalid() {
        assert_eq!(
            Opts::resolve(&circuit(&[])).unwrap().band_vtol,
            BAND_VTOL_DEFAULT
        );
        let o = Opts::resolve(&circuit(&[("fs_bandv", 3.0), ("fs_bandv", 0.0)])).unwrap();
        assert_eq!(o.band_vtol, 0.0);
        for bad in [-1.0, f64::INFINITY, f64::NAN] {
            let e = Opts::resolve(&circuit(&[("fs_bandv", bad)])).unwrap_err();
            assert_eq!(e.key, "lt:option:fs_bandv:invalid", "{bad}");
        }
    }

    #[test]
    fn iter_options_default_off_last_wins() {
        let o = Opts::resolve(&circuit(&[])).unwrap();
        assert!(!o.ldak && !o.dvconv && !o.ldreuse);
        let o = Opts::resolve(&circuit(&[("fs_ldreuse", 1.0)])).unwrap();
        assert!(o.ldreuse && !o.ldak);
        assert_eq!(o.rpred, 0);
        assert!(!o.g4_probe_b);
        let o = Opts::resolve(&circuit(&[("fs_g4probeb", 1.0)])).unwrap();
        assert!(o.g4_probe_b);
        let o = Opts::resolve(&circuit(&[("fs_rpred", 2.0)])).unwrap();
        assert_eq!(o.rpred, 2);
        assert!(Opts::resolve(&circuit(&[("fs_rpred", 5.0)])).is_err());
        let o = Opts::resolve(&circuit(&[("fs_ldak", 1.0), ("fs_dvconv", 1.0)])).unwrap();
        assert!(o.ldak && o.dvconv);
        let o = Opts::resolve(&circuit(&[("fs_ldak", 1.0), ("fs_ldak", 0.0)])).unwrap();
        assert!(!o.ldak);
    }

    #[test]
    fn g5itl_default_off() {
        // G5 Newton-loads event: off by default since (fs_bandv covers),
        // on for nonzero, last setting wins
        assert!(!Opts::resolve(&circuit(&[])).unwrap().g5itl);
        assert!(Opts::resolve(&circuit(&[("fs_g5itl", 1.0)])).unwrap().g5itl);
        let o = Opts::resolve(&circuit(&[("fs_g5itl", 1.0), ("fs_g5itl", 0.0)])).unwrap();
        assert!(!o.g5itl);
    }

    #[test]
    fn g3units_default_on() {
        // G3 charge-unit threshold: on by default, `fs_g3units=0` restores the legacy rule
        assert!(Opts::resolve(&circuit(&[])).unwrap().g3units);
        assert!(
            !Opts::resolve(&circuit(&[("fs_g3units", 0.0)]))
                .unwrap()
                .g3units
        );
    }

    #[test]
    fn itl_soft_limit_modes() {
        // LT-compat default: storm-armed; fast mode: off (held)
        let o = Opts::resolve(&circuit(&[])).unwrap();
        assert_eq!(
            (o.itl, o.itl_adapt, o.itl_b, o.itl_rej),
            (10, true, 2, true)
        );
        assert!(!o.accept09 && o.itl_w == 3);
        // LT-compat step rules: 0.9 h acceptance, LTspice's hard itl4 cut on every
        // attempt; each explicit option still wins
        let o = Opts::resolve(&circuit(&[("fs_ltstep", 1.0)])).unwrap();
        assert_eq!(
            (o.itl, o.itl_adapt, o.itl_w, o.accept09),
            (10, false, 0, true)
        );
        let o = Opts::resolve(&circuit(&[
            ("fs_ltstep", 1.0),
            ("fs_accept09", 0.0),
            ("fs_itl", 1.0),
            ("fs_itlw", 3.0),
        ]))
        .unwrap();
        assert_eq!(
            (o.itl, o.itl_adapt, o.itl_w, o.accept09),
            (10, true, 3, false)
        );
        let o = Opts::resolve(&circuit(&[("fs_ltstep", 0.0)])).unwrap();
        assert_eq!(
            format!("{o:?}"),
            format!("{:?}", Opts::resolve(&circuit(&[])).unwrap())
        );
        let o = Opts::resolve(&circuit(&[("fs_itlrej", 0.0)])).unwrap();
        assert!(!o.itl_rej);
        let o = Opts::resolve(&circuit(&[("fs_itlb", 0.0)])).unwrap();
        assert_eq!(o.itl_b, 0);
        assert!(Opts::resolve(&circuit(&[("fs_itlb", 11.0)])).is_err());
        // fast mode v2: every option equals the default's but the step grid (the D35 v1
        // rules are retired, `itl` included); an explicit `fs_dtq` wins in either mode
        let mut o = Opts::resolve(&circuit(&[("fsmode", 1.0)])).unwrap();
        let d = Opts::resolve(&Circuit::default()).unwrap();
        assert!(o.dt_quant && !d.dt_quant);
        assert_eq!((o.dt_quant_min, d.dt_quant_min), (DTQ_MIN_LU_ENTRIES, 0));
        o.dt_quant = false;
        o.dt_quant_min = 0;
        assert_eq!(format!("{o:?}"), format!("{d:?}"));
        let o = Opts::resolve(&circuit(&[("fsmode", 1.0), ("fs_dtq", 0.0)])).unwrap();
        assert_eq!(format!("{o:?}"), format!("{d:?}"));
        let o = Opts::resolve(&circuit(&[("fs_dtq", 1.0)])).unwrap();
        assert!(o.dt_quant && o.dt_quant_min == 0);
        // The size gate (fast mode only), `fs_dtqmin` sets it, integers >= 0 only
        let o = Opts::resolve(&circuit(&[("fsmode", 1.0), ("fs_dtqmin", 7.0)])).unwrap();
        assert!(o.dt_quant && o.dt_quant_min == 7);
        let o = Opts::resolve(&circuit(&[("fs_dtq", 1.0), ("fs_dtqmin", 0.0)])).unwrap();
        assert!(o.dt_quant && o.dt_quant_min == 0);
        assert!(Opts::resolve(&circuit(&[("fs_dtqmin", 1.5)])).is_err());
        assert!(Opts::resolve(&circuit(&[("fs_dtqmin", -1.0)])).is_err());
        // storm-armed soft limit at itl4 = 10, window 3
        let o = Opts::resolve(&circuit(&[("fs_itl", 1.0)])).unwrap();
        assert_eq!((o.itl, o.itl_adapt, o.itl_w), (10, true, 3));
        let o = Opts::resolve(&circuit(&[("fs_itl", 0.0)])).unwrap();
        assert_eq!(o.itl, 0);
        let o = Opts::resolve(&circuit(&[("fs_itl", 2.0), ("fs_itlw", 0.0)])).unwrap();
        assert_eq!((o.itl, o.itl_adapt, o.itl_w), (10, false, 0));
        // itl4 follows the deck; 100 or more keeps only the full limit
        let mut c = circuit(&[]);
        c.options.itl4 = Some(20);
        assert_eq!(Opts::resolve(&c).unwrap().itl, 20);
        c.options.itl4 = Some(100);
        assert_eq!(Opts::resolve(&c).unwrap().itl, 0);
        for bad in [("fs_itl", 3.0), ("fs_itl", 1.5), ("fs_itlw", 9.0)] {
            let e = Opts::resolve(&circuit(&[bad])).unwrap_err();
            assert_eq!(e.key, format!("lt:option:{}:invalid", bad.0));
        }
    }

    /// `fs_s1lanes` defaults to 0 (level 1 moved the error against
    /// LTspice beyond the reltol noise spread); 1 and 2 are opt-in, the last setting wins, any
    /// other value declines.
    #[test]
    fn s1_lanes_default_zero_opt_in_last_wins() {
        assert_eq!(Opts::resolve(&circuit(&[])).unwrap().s1_lanes, 0);
        assert_eq!(
            Opts::resolve(&circuit(&[("fs_s1lanes", 1.0)]))
                .unwrap()
                .s1_lanes,
            1
        );
        assert_eq!(
            Opts::resolve(&circuit(&[("fs_s1lanes", 2.0)]))
                .unwrap()
                .s1_lanes,
            2
        );
        let c = circuit(&[("fs_s1lanes", 1.0), ("fs_s1lanes", 0.0)]);
        assert_eq!(Opts::resolve(&c).unwrap().s1_lanes, 0);
        assert_eq!(
            key_of(&circuit(&[("fs_s1lanes", 3.0)])),
            "lt:option:fs_s1lanes:invalid"
        );
    }

    fn key_of(c: &Circuit) -> String {
        match Opts::resolve(c) {
            Ok(_) => "ok".into(),
            Err(d) => d.key,
        }
    }

    /// Every numeric tolerance option declines a negative or
    /// non-finite value with `lt:option:<key>:invalid` (never a silent default) and takes 0 and
    /// a positive value as given. Spec: FSSPEC-1 "Option value ranges".
    #[test]
    fn tolerance_options_reject_negative_and_non_finite() {
        type Set = fn(&mut fs_ir::Options, f64);
        type Get = fn(&Opts) -> f64;
        let keys: [(&str, Set, Get); 10] = [
            ("reltol", |o, v| o.reltol = Some(v), |o| o.reltol),
            ("abstol", |o, v| o.abstol = Some(v), |o| o.abstol),
            ("vntol", |o, v| o.vntol = Some(v), |o| o.vntol),
            ("chgtol", |o, v| o.chgtol = Some(v), |o| o.chgtol),
            ("trtol", |o, v| o.trtol = Some(v), |o| o.trtol),
            ("gmin", |o, v| o.gmin = Some(v), |o| o.gmin),
            ("gshunt", |o, v| o.gshunt = Some(v), |o| o.gshunt),
            ("cshunt", |o, v| o.cshunt = Some(v), |o| o.cshunt),
            ("pivrel", |o, v| o.pivrel = Some(v), |o| o.pivrel),
            ("pivtol", |o, v| o.pivtol = Some(v), |o| o.pivtol),
        ];
        for (key, set, get) in keys {
            for bad in [-1.0, -1e-300, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
                let mut c = Circuit::default();
                set(&mut c.options, bad);
                assert_eq!(
                    key_of(&c),
                    format!("lt:option:{key}:invalid"),
                    "{key}={bad}"
                );
            }
            for good in [0.0, 1e-3] {
                let mut c = Circuit::default();
                set(&mut c.options, good);
                let o = Opts::resolve(&c).unwrap_or_else(|d| panic!("{key}={good}: {}", d.key));
                assert_eq!(
                    get(&o).to_bits(),
                    good.to_bits(),
                    "{key}={good} taken as given"
                );
            }
        }
    }

    /// `maxord` 1 and 2 are taken, anything else declines `lt:option:maxord`.
    #[test]
    fn maxord_range() {
        for (m, want) in [
            (0, "lt:option:maxord"),
            (1, "ok"),
            (2, "ok"),
            (3, "lt:option:maxord"),
            (6, "lt:option:maxord"),
        ] {
            let mut c = Circuit::default();
            c.options.maxord = Some(m);
            assert_eq!(key_of(&c), want, "maxord={m}");
        }
        assert_eq!(Opts::resolve(&Circuit::default()).unwrap().maxord, 2);
    }

    /// LTspice's `itl6`: a whole number >= 1 of source steps (default 33); `itl6=1`
    /// turns source stepping off (`srcsteps = 0`); 0, fractions and negatives decline.
    #[test]
    fn itl6_source_steps() {
        let d = Opts::resolve(&Circuit::default()).unwrap();
        assert_eq!((d.itl6, d.srcsteps), (fs_spec::op::SRC_LT_N, 1));
        assert_eq!(1.0 / f64::from(d.itl6), fs_spec::op::SRC_LT_FIRST);
        assert_eq!(10.0 / f64::from(d.itl6), fs_spec::op::SRC_LT_STEP);
        for (v, want) in [
            (8.0, Some((8, 1))),
            (2.0, Some((2, 1))),
            (1.0, Some((1, 0))),
        ] {
            let o = Opts::resolve(&circuit(&[("itl6", v)])).map(|o| (o.itl6, o.srcsteps));
            assert_eq!(o.ok(), want, "itl6={v}");
        }
        for v in [0.0, 2.5, -3.0] {
            assert_eq!(
                key_of(&circuit(&[("itl6", v)])),
                "lt:option:itl6:invalid",
                "{v}"
            );
        }
    }

    /// The formatting-only options are accepted with any value; an unknown option declines
    /// with its own key; `fsmode` takes only fast/1/ltcompat/0.
    #[test]
    fn ignored_unknown_and_fsmode_options() {
        for k in IGNORED_OPTIONS {
            assert_eq!(key_of(&circuit(&[(k, 7.0)])), "ok", "{k}");
        }
        assert_eq!(key_of(&circuit(&[("bogusopt", 1.0)])), "lt:option:bogusopt");
        for (v, want) in [
            (1.0, Some(false)),
            (0.0, Some(false)),
            (2.0, None),
            (-1.0, None),
        ] {
            let r = Opts::resolve(&circuit(&[("fsmode", v)]));
            match want {
                Some(f) => assert_eq!(r.unwrap().fast, f, "fsmode={v}"),
                None => assert_eq!(r.err().map(|d| d.key).as_deref(), Some("fs:option:fsmode")),
            }
        }
        let s = |v: &str| {
            let mut c = Circuit::default();
            c.options.other.push(fs_ir::Param {
                key: "fsmode".into(),
                value: fs_ir::Value::Str(v.into()),
            });
            Opts::resolve(&c).map(|o| o.fast).map_err(|d| d.key)
        };
        // retired fast mode: accepted, runs the default engine
        assert_eq!(s("FAST"), Ok(false));
        assert_eq!(s("ltcompat"), Ok(false));
        assert_eq!(s("quick"), Err("fs:option:fsmode".into()));
    }
}

#[cfg(test)]
mod fsmode_tests {
    use super::{FsMode, fsmode as parse};
    use fs_ir::{Circuit, Param, Value};

    /// `true` = the deck asked for fast mode
    fn fsmode(c: &Circuit) -> Result<bool, crate::Decline> {
        parse(c).map(|m| m == FsMode::Fast)
    }

    /// The key matches case-insensitively too
    #[test]
    fn fsmode_key_case() {
        let mut c = Circuit::default();
        c.options.other.push(Param {
            key: "FsMode".into(),
            value: Value::Str("Fast".into()),
        });
        assert_eq!(parse(&c).ok(), Some(FsMode::Fast));
    }

    fn deck(vals: &[Value]) -> Circuit {
        let mut c = Circuit::default();
        for v in vals {
            c.options.other.push(Param {
                key: "fsmode".into(),
                value: v.clone(),
            });
        }
        c
    }

    /// `fsmode` spellings, the last setting wins, anything else declines
    /// with the key `fs:option:fsmode`.
    #[test]
    fn fsmode_parse_and_decline() {
        let s = |x: &str| Value::Str(x.into());
        assert_eq!(fsmode(&deck(&[])).ok(), Some(false));
        for (v, want) in [
            (Value::Num(1.0), true),
            (Value::Num(0.0), false),
            (s("fast"), true),
            (s("FAST"), true),
            (s("ltcompat"), false),
            (s("LTCompat"), false),
        ] {
            assert_eq!(
                fsmode(&deck(std::slice::from_ref(&v))).ok(),
                Some(want),
                "{v:?}"
            );
        }
        assert_eq!(
            fsmode(&deck(&[s("fast"), Value::Num(0.0)])).ok(),
            Some(false)
        );
        assert_eq!(
            fsmode(&deck(&[Value::Num(0.0), s("fast")])).ok(),
            Some(true)
        );
        for bad in [
            Value::Num(2.0),
            Value::Num(0.5),
            Value::Num(f64::NAN),
            s("quick"),
        ] {
            let e = fsmode(&deck(std::slice::from_ref(&bad))).expect_err("declines");
            assert_eq!(e.key, "fs:option:fsmode", "{bad:?}");
        }
        // a bad earlier setting is overridden by a valid later one (last wins)
        assert_eq!(fsmode(&deck(&[s("quick"), s("fast")])).ok(), Some(true));
    }
}

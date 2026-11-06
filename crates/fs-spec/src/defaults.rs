//! LTspice option defaults and implicit behaviour, with provenance.
//! Every `Doc` value MUST be probed (`Measured`) before the spec freezes at M1 (probe F7
//! is still open). `PIVTOL` is not an option: `.options pivtol` is ignored.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Provenance {
    /// Measured on an LTspice 17.2.4 probe deck.
    Measured,
    /// LTspice help text only.
    Doc,
    /// Rule validated by the reference converter (checked against LTspice).
    Converter,
}

#[derive(Clone, Copy, Debug)]
pub struct Default {
    pub value: f64,
    pub provenance: Provenance,
    pub note: &'static str,
}

const fn d(value: f64, provenance: Provenance, note: &'static str) -> Default {
    Default {
        value,
        provenance,
        note,
    }
}

pub const TRTOL: Default = d(
    2.0,
    Provenance::Measured,
    "step-control measurements; help says 1",
);
pub const RELTOL: Default = d(1e-3, Provenance::Doc, "probe F7");
pub const ABSTOL: Default = d(1e-12, Provenance::Doc, "probe F7");
pub const VNTOL: Default = d(1e-6, Provenance::Doc, "probe F7");
pub const CHGTOL: Default = d(1e-14, Provenance::Doc, "probe F7");
pub const GMIN: Default = d(1e-12, Provenance::Doc, "probe F7");
pub const PIVREL: Default = d(1e-3, Provenance::Doc, "probe F7");
pub const PIVTOL: Default = d(1e-13, Provenance::Doc, "probe F7");
/// maxstep = tstop / this when no Tmax is given (F1, settled: probes `tests/decks/step/dc_r*`
/// give exactly tstop/1024 for tstop 1 and 3, with or without tstart and tstep).
pub const MAXSTEP_DIVISOR: Default = d(1024.0, Provenance::Measured, "probes step/dc_r*");
/// LTspice's first transient step (F2; measured, NOT used by FSSPEC-1):
/// `min(FIRST_STEP_FACTOR * maxstep, FIRST_STEP_MAX)`, taken twice, then doubling while LTE
/// allows (probes `tests/decks/step/*`: 1e-5*maxstep for maxstep <= 1e-4, 1e-9 for maxstep
/// 9.77e-4, 1e-3 and 2.93e-3).
pub const FIRST_STEP_FACTOR: Default = d(1e-5, Provenance::Measured, "probes step/*");
pub const FIRST_STEP_MAX: Default = d(
    1e-9,
    Provenance::Measured,
    "probes step/dc_r*, sin_r_tmax_big",
);
/// SIN source step cap: while a V/I SIN source is active, the step from t is
/// at most `T * min(SIN_CAP_MAX, SIN_CAP_MIN + SIN_CAP_SLOPE * (1 - |sin(phase(t))|))`, T the
/// period. A fitted approximation of an LTspice rule that is not identified exactly (probes
/// `tests/decks/step/sin_*`): it gives LTspice's point count per period (24.2) and its step
/// range (0.0154 T at the peaks, 0.1 T at the zero crossings).
pub const SIN_CAP_MIN: Default = d(0.0154, Provenance::Measured, "fitted, probes step/sin_*");
pub const SIN_CAP_SLOPE: Default = d(0.174, Provenance::Measured, "fitted, probes step/sin_*");
pub const SIN_CAP_MAX: Default = d(0.1, Provenance::Measured, "probe step/sin_r_tmax_big");
/// SFFM source step cap: with `Tc = 1/|Fcar|` and the
/// instantaneous phase `phi(t)` in cycles, `a` the distance from `phi(t)` to the next peak of
/// `|sin|` in the direction phi moves and `b` the distance back to the last one, the step from t
/// is at most `Tc * min(SFFM_CAP_MAX, SFFM_CAP_APPROACH_SLOPE * a + SFFM_CAP_APPROACH_MIN,
/// SFFM_CAP_DEPART_SLOPE * b + SFFM_CAP_DEPART_MIN)`. Fitted to LTspice 17.2.4 (probes
/// `tests/decks/devprobe/rs1_sffm_*`, point counts from plotwinsize=0
/// raws): steps shrink linearly towards a peak (0.0076 Tc at the peak), grow after it, 0.0573 Tc
/// between peaks (38.2 points per carrier period); amplitude, MDI and V vs I do not change it;
/// `Fcar = 0` has no cap. Point counts 0.990..1.013 of LTspice's on the 11 `e2e_sffm` probes.
const SFFM_SRC: &str = "fitted, probes devprobe/rs1_sffm_* (LTspice 17.2.4)";
pub const SFFM_CAP_APPROACH_SLOPE: Default = d(0.217, Provenance::Measured, SFFM_SRC);
pub const SFFM_CAP_APPROACH_MIN: Default = d(0.0051, Provenance::Measured, SFFM_SRC);
pub const SFFM_CAP_DEPART_SLOPE: Default = d(0.31, Provenance::Measured, SFFM_SRC);
pub const SFFM_CAP_DEPART_MIN: Default = d(0.0075, Provenance::Measured, SFFM_SRC);
pub const SFFM_CAP_MAX: Default = d(0.0573, Provenance::Measured, SFFM_SRC);
/// PWL source step cap: while `t` is before the last time
/// point `T_last` of a (non-repeating) PWL V/I source, the step is at most
/// `PWL_CAP_FRACTION * T_last` (probes `step/pwl_*`: 0.03 x 6u, 4u, 40u, 14u (first point at 10u,
/// the cap also holds before it), 2u and 20u for two sources (the smaller while both run);
/// lifted at `T_last`).
pub const PWL_CAP_FRACTION: Default = d(0.03, Provenance::Measured, "probes step/pwl_*");
/// PULSE corner rule: a corner closer than this to `t` counts
/// as passed, and a remainder below it is not taken first (probes `step/pulse_rem*`: 7e-13
/// is not, 1e-12 is taken first, for maxstep 9.8e-8, 9.8e-7 and 9.8e-6 alike, i.e. an absolute
/// time in LTspice). FSSPEC uses `max(this, minbreak)`.
pub const PULSE_CORNER_TOL: Default = d(1e-12, Provenance::Measured, "probes step/pulse_rem*");
/// PULSE corner rule 9a(ii): the remainder is taken first when
/// `t + PULSE_SPLIT·h > c` (not `2·h`): LTspice takes the full step when the overshoot of a
/// second step is below ~0.1 h (step-control probes k300, ref0p15, k100_t5: 1.9 fits, 1.8 and 1.95
/// do not). Confirmed on the committed step fixtures: every
/// maxstep-limited approach with `(c - t)/h <= 1.898` splits, every one with `>= 1.903` takes
/// the full step (40+ approaches, `pulse_*`, `adev_slew_shunt*`).
pub const PULSE_SPLIT: Default = d(
    1.9,
    Provenance::Measured,
    "step-control probes q3 k300/ref0p15/k100_t5",
);
/// Strict acceptance of device truncation estimates (`Group::trunc_strict`):
/// the point is rejected unless the estimate exceeds this fraction of h (a 0.79 h
/// estimate rejects in LTspice, probe f01; chains of retries at 0.9 reproduce t1, r3_t1).
pub const STRICT_ACCEPT: Default = d(0.9, Provenance::Measured, "step-control probes q1/q2");
/// B `V=`/`I=` and E/G `VALUE=` source `tripdv` (trip cut): a step
/// longer than `tripdt` across which the source's value moved by more than this (its own
/// units: V or A) is rejected and retried at `h/8` (LTspice 17.2.4: max accepted move 0.9996,
/// min rejected 1.002 over an amplitude sweep 1m..1k; ramp 1meg*time accepted at 1.0 us).
pub const TRIPDV: Default = d(
    1.0,
    Provenance::Measured,
    "wfind1c probes f81b/d/e (laptop LT 17.2.4); fixtures devprobe/btrip_*",
);
/// ... and its `tripdt` (seconds): steps up to this are never cut (LTspice 17.2.4: 0.512 us
/// steps accepted with a move of 26; 1.0 us accepted, 1.01 us rejected on the ramp).
pub const TRIPDT: Default = d(
    1e-6,
    Provenance::Measured,
    "wfind1c probes f81d/f (laptop LT 17.2.4); fixtures devprobe/btrip_*",
);
/// A-device slewing stage with both shunts: relative tolerance of its slew
/// capacitor's LTE (vtol on the current, ctol on the charge); independent of reltol, chgtol,
/// abstol (probes p4 f02-f06, a2).
pub const ADEV_SLEW_LTE_REL: Default = d(0.002, Provenance::Measured, "step-control probes q1/q2");
/// ... and the coefficient (S) of `Rhigh·Isrc + Rlow·Isnk` added to the current in vtol
/// (step-control probes g003..g100, as1..as4, r5, tf100, vh3: exact).
pub const ADEV_SLEW_LTE_SHUNT: Default =
    d(0.002, Provenance::Measured, "step-control probes q1/q4");
/// Inductor series resistance when Rser is not given (explicit Rser=0 keeps 0).
pub const INDUCTOR_RSER: Default = d(1e-3, Provenance::Converter, "");
/// `.tran ... startup`: DC-only sources ramp from 0 over this time.
pub const STARTUP_RAMP: Default = d(20e-6, Provenance::Converter, "");
/// Accept a converged step when the LTE step estimate exceeds this fraction of h (guarded by G5).
pub const ACCEPT_RATIO: Default = d(0.5, Provenance::Measured, "step-control measurements");
/// Trapezoidal xmu.
pub const XMU: f64 = 0.5;
/// Newton iteration limits.
pub const ITL1: Default = d(100.0, Provenance::Doc, "probe");
/// The OP direct Newton's limit is `max(itl1, ITL1_DIRECT_MIN)` (default: this value), and a
/// solve that converges on the limit's last iteration fails (LTspice
/// 17.2.4 probes, `tests/decks/core/itl1/`).
pub const ITL1_DIRECT_MIN: Default = d(50.0, Provenance::Measured, "convergence probes");
pub const ITL4: Default = d(10.0, Provenance::Doc, "probe; spec uses max(itl4, 100)");
pub const TEMP: f64 = 27.0;
pub const TNOM: f64 = 27.0;
/// Operating point: every linear capacitor conducts `C * CAP_OP_G` (LTspice; probe
/// `tests/decks/core/cap_op_1f`: 1 F on a 1k/1k divider gives V = 2.49999999875, 1 kF gives
/// 2.49999875; independent of gmin, probe `caponly_gmin`).
pub const CAP_OP_G: Default = d(1e-12, Provenance::Measured, "probe core/cap_op_1f");
/// Operating point: one shunt to ground of this conductance per DC-floating node group
/// (LTspice "WARNING: Node B is floating."; probes `core/caponly*`, independent of gmin).
pub const FLOAT_SHUNT_G: Default = d(1e-12, Provenance::Measured, "probe core/caponly");
/// Behavioral `R=` whose resistance is exactly 0 with no voltage across (in practice the
/// all-zero first OP iterate of `R=V(..)`): conductance of the lane, with no current
/// (LTspice 17.2.4 probes `tests/decks/front/fe2/expr/rz_isl*`, `rz_only`: its
/// direct Newton solves nodes whose only DC paths are such resistors, which an open lane leaves
/// singular). The value cannot be observed in a converged OP (any finite non-zero value gives
/// the same solution); this is the floating-node shunt's.
pub const RZ_OPEN_G: Default = d(
    1e-12,
    Provenance::Measured,
    "probes fe2/expr/rz_isl*, rz_only",
);
/// `.fra` / `@` FRA device (tier F1; fs-spec `fra`): LTspice 17.2.4 probes
/// `tests/decks/fra/*` and the decks. Steps per period of the highest tone of
/// the active segment (every step inside a segment is exactly `T_hi / this`: probes p1u,
/// c_nmax3u, 100.0 points per period for single and multi-tone segments).
pub const FRA_STEPS_PER_PERIOD: Default =
    d(100.0, Provenance::Measured, "probes fra p1u, c_nmax3u");
/// Segment length `tsettle + FRA_TAIL_PERIODS * T_hi (+ first segment: min(FRA_FIRST_PERIODS *
/// T_hi, tsettle)) + N * T_base` (probes p1, p2 a..j, p3: every logged segment time).
pub const FRA_TAIL_PERIODS: Default = d(0.08, Provenance::Measured, "probes fra p1, p2, p3");
pub const FRA_FIRST_PERIODS: Default = d(0.25, Provenance::Measured, "probes fra p1, p2, p3");
/// `oct` default (points per octave; probe h_default).
pub const FRA_OCT: Default = d(4.0, Provenance::Measured, "probe fra h_default");
/// `tsettle` default `FRA_TSETTLE_PERIODS / fend` (probe h_default).
pub const FRA_TSETTLE_PERIODS: Default = d(10.0, Provenance::Measured, "probe fra h_default");
/// `pp0` default, peak-to-peak (gain mode probe h_default; zm assumed the same).
pub const FRA_PP0: Default = d(
    1e-3,
    Provenance::Measured,
    "probe fra h_default (gain mode)",
);

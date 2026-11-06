//! Operating-point sequence constants.

/// Newton iteration limit per gmin/source step (SPICE `itl2`).
pub const ITL2: u32 = 50;
/// gmin stepping: start, factor, smallest factor before giving up.
pub const GMIN_START: f64 = 1e-2;
pub const GMIN_FACTOR: f64 = 10.0;
pub const GMIN_FACTOR_MIN: f64 = 1.00005;
/// Source stepping: the raise after a converged step, the smallest step before giving up.
pub const SRC_RAISE: f64 = 1e-3;
pub const SRC_MIN_STEP: f64 = 1e-7;
/// LTspice's gmin stepping start and factor (its logs: `Gmin = 10, 1.07374, 0.115292, ...`,
/// i.e. 10 S times (2^30/1e10)^k); OP method 2. (right after the direct Newton, as in
/// LTspice 17.2.4; was the last-resort method 5.).
pub const GMIN_LT_START: f64 = 10.0;
pub const GMIN_LT_FACTOR: f64 = 1e10 / 1_073_741_824.0;
/// LTspice's initial-diagonal raise (its logs: "Increasing initial diagonal Gmin to 100", ...
/// "to 1e+06", then "Initial Gmin=1e+06 failed"; probe clamp3): when the first Newton of
/// 2. fails at `GMIN_LT_START`, the diagonal is multiplied by `GMIN_LT_RAISE` and the Newton
/// repeated, at most up to `GMIN_LT_RAISE_MAX`; the stepping then starts from the first
/// diagonal that converged.
pub const GMIN_LT_RAISE: f64 = 10.0;
pub const GMIN_LT_RAISE_MAX: f64 = 1e6;
/// Pseudo-transient OP (6.): backward-Euler steps in pseudo time from
/// x = 0 with the sources held at their OP values. First step (s), growth after a step that
/// converged within `PTRAN_FAST_ITERS` iterations, cut after a failed one, smallest step (s).
pub const PTRAN_H0: f64 = 1e-9;
pub const PTRAN_GROW: f64 = 2.0;
pub const PTRAN_FAST_ITERS: u32 = 10;
pub const PTRAN_CUT: f64 = 8.0;
pub const PTRAN_HMIN: f64 = 1e-18;
/// Largest pseudo-time step (s): BE at this step is a DC Newton anchored at the last point.
pub const PTRAN_HMAX: f64 = 1e6;
/// The steady-state test (an accepted step's change within the Newton tolerances) counts from
/// this step size (s) on; the final OP Newton follows `PTRAN_STEADY_N` steady steps in a row.
pub const PTRAN_STEADY_H: f64 = 1.0;
pub const PTRAN_STEADY_N: u32 = 3;
/// Firing bound: Newton solves (accepted and failed steps) per pseudo-transient run.
pub const PTRAN_MAX_STEPS: u32 = 5000;
/// Stall exit: the run fails (counter `ptran_stall`) when
/// (a) over the last `PTRAN_STALL_N` Newton solves the pseudo time grew by less than a factor
/// `PTRAN_STALL_GROW` while the step is below `PTRAN_STEADY_H`, or (b) `PTRAN_STALL_N` solves
/// in a row at steps of at least `PTRAN_STEADY_H` set no new minimum of the step's largest
/// change in units of the Newton tolerance. It only ends a run sooner than `PTRAN_MAX_STEPS`.
pub const PTRAN_STALL_N: u32 = 250;
pub const PTRAN_STALL_GROW: f64 = 2.0;
/// Pseudo-transient with node pseudo-capacitance (10.): capacitance (F)
/// from every voltage unknown to ground in the pseudo-time steps only (BE: `C/h` on the
/// diagonal, `(C/h) * x_prev` on the RHS). A node without capacitance has no pseudo-time
/// dynamics, so 6. can only follow the static Newton map there (test deck
/// `op_pchan_latch`); the OP accepted after it is the plain OP Newton without it.
pub const PTRAN_PCAP: f64 = 1e-12;
/// Source stepping from x = 0 (7.), firing bound: Newton
/// solves (converged and failed ramp steps) per run. Easy steps grow the raise by 1.5 (16
/// solves on the fs-core test deck `op_ptran_rcd`); the bound ends ramps that crawl at steps
/// near `SRC_MIN_STEP` (up to ~1e7 solves without it). Since
/// it bounds the seeded ramp (3.) as well (counter `src_bound`).
pub const SRC0_MAX_STEPS: u32 = 5000;
/// LTspice's source-step schedule (8.): the first level and the
/// step after a converged level (LTspice's logs: 3.03 %, then +30.3 % per level, e.g. 3.03 %,
/// 33.3 %, 63.6 %, 93.9 %). Firing bound `SRC0_MAX_STEPS` as 7.
/// Documented deviation: where LTspice finds no OP at all (corpus deck 7157f587, LT)
/// 8. may still return one.
pub const SRC_LT_FIRST: f64 = 1.0 / 33.0;
pub const SRC_LT_STEP: f64 = 10.0 / 33.0;
/// LTspice's `itl6` default: the number of source steps N behind `SRC_LT_FIRST = 1/N` and
/// `SRC_LT_STEP = 10/N` (`.options itl6=N` sets the levels to 1/N and
/// +10/N, LTspice 17.2.4 probes).
pub const SRC_LT_N: u32 = 33;

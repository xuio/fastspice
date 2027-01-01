//! Operating point. Shared by all tiers. The sequence and its constants are part
//! of FSSPEC-1 (written out here, as the design requires):
//!
//! 1. **Direct Newton** (unless `noopiter`): x = 0, states 0, INITJCT, limit
//!    `max(itl1, 50) - 1` (LTspice's; default 49).
//! 2. **Dynamic gmin stepping, LTspice's start** (unless `gminsteps = 0`;
//!    LTspice 17.2.4's order, was 5.): the schedule below with `old = 10 * f`,
//!    `f = 1e10/2^30` (first diagonal 10 S, factor at most `f`), the start and factor LTspice's
//!    logs show. While no diagonal has converged, a failed Newton raises the diagonal by
//!    `GMIN_LT_RAISE` (from x = 0 again) up to `GMIN_LT_RAISE_MAX`, where the method fails
//!    (LTspice's "Increasing initial diagonal Gmin to 100 ... 1e+06",
//!    "Initial Gmin=1e+06 failed"; two corpus decks).
//!
//!    The schedule (FSSPEC-1's start, used by 5.): from x = 0, states 0;
//!    `factor = 10`, `old = 1e-2`, `g = old / factor`, `target = max(gmin, gshunt)`. Repeat:
//!    Newton with diagGmin `g` (first INITJCT, then INITFLOAT), limit `ITL2`.
//!    - success: stop if `g <= target`; save x and states; if it took `<= ITL2/4` iterations
//!      `factor = min(factor * sqrt(factor), 10)`; if `> 3*ITL2/4`: `factor = sqrt(factor)`;
//!      `old = g`; if `g < factor * target`: `factor = g / target`, `g = target`; else
//!      `g = g / factor`.
//!    - failure: give up if `factor < 1.00005`; else `factor = sqrt(sqrt(factor))`,
//!      `g = old / factor`, restore x and states.
//!    - no progress (the next `g` equals the last, factor rounded to 1): give up
//!      (an endless loop).
//!    - step bound: give up after `GMIN_MAX_STEPS` = 1000 Newton solves
//!      (counter `gmin_step_bound`, medium-length solves could crawl ~1e7 steps).
//!
//!    Then a final Newton with diagGmin = gshunt, INITFLOAT, limit `itl1`.
//! 3. **Source stepping** (unless `srcsteps = 0`): from x = 0, states 0; Newton at
//!    `srcfact = 0` (INITJCT, `ITL2`; FSSPEC-2: `itl1`);
//!    then `conv = 0`, `raise = 1e-3`; repeat with
//!    `srcfact = min(conv + raise, 1)` (INITFLOAT, `ITL2`):
//!    - success: `conv = srcfact`, save; stop at `conv >= 1`; `raise *= 1.5` if `<= ITL2/4`
//!      iterations, `raise *= 0.5` if `> 3*ITL2/4`;
//!    - failure: give up if `srcfact - conv < 1e-7`; else `raise /= 10`, restore.
//!    - step bound (was FSSPEC-1's unbounded loop): give up
//!      after `SRC0_MAX_STEPS` Newton solves of the ramp (counter `src_bound`); before, levels
//!      of medium length (`ITL2/4 < iterations <= 3*ITL2/4`) kept a raise of 1e-6 for ~1e6
//!      levels.
//! 4. **Disabled methods last**: if every enabled method failed, the
//!    ones `noopiter` / `gminsteps=0` disabled run in the order above (the options select a
//!    path, not a solution).
//! 5. **FSSPEC-1's gmin start, last** (was 2., and LTspice's start
//!    ran here since): the schedule of 2. from `old = 1e-2`, `factor = 10`, without
//!    the raise.
//! 6. **Pseudo-transient, last**: backward-Euler steps in pseudo
//!    time from x = 0, states 0, sources held at their values in the OP's phase (at t = 0,
//!    a PULSE does not see the pseudo time); first step `PTRAN_H0`, x`PTRAN_GROW` after
//!    a step within `PTRAN_FAST_ITERS` iterations (at most `PTRAN_HMAX`), /`PTRAN_CUT` and a
//!    retry from the last point after a failure (fails below `PTRAN_HMIN`); after
//!    `PTRAN_STEADY_N` steady steps (change within the Newton tolerances) of at least
//!    `PTRAN_STEADY_H`, the phase's OP Newton (INITFLOAT, `itl1`) from that point.
//!    Firing bound `PTRAN_MAX_STEPS` Newton solves (counter `ptran_bound`); stall exit
//!    (counter `ptran_stall`): fails when over `PTRAN_STALL_N` solves the pseudo time grew by less
//!    than `PTRAN_STALL_GROW` at steps below `PTRAN_STEADY_H`, or when `PTRAN_STALL_N` solves in
//!    a row at steps of at least `PTRAN_STEADY_H` set no new minimum of the largest change.
//!    Reorder retry (counter `ptran_reorder_retry`): when the OP
//!    Newton from the settled point fails, it runs once more from that point with a fresh LU
//!    order (`newton_reorder_retry`); if that fails too, the first attempt's end state is put
//!    back and the next method follows unchanged.
//! 7. **Source stepping from x = 0, last**: the ramp of
//!    3. (`conv = 0`, `raise = 1e-3`, same rules, INITFLOAT) from x = 0, states 0, without the
//!    sources-off solve (which only seeds the ramp and can fail where the ramp converges).
//!    Firing bound `SRC0_MAX_STEPS` Newton solves (counter `src0_bound`).
//! 8. **LTspice's source-step schedule, last**: 3. with
//!    LTspice's levels: the sources-off solve, then `raise = SRC_LT_FIRST`, after a converged
//!    level `raise = SRC_LT_STEP` (`*0.5` above `3*ITL2/4` iterations), failures as in 3.
//!    `.options itl6=N` sets the levels to `1/N` and `+10/N` (default
//!    `SRC_LT_N` = 33); `itl6=1` also disables 3. (as `srcsteps=0`; LTspice: no source stepping).
//!    Firing bound `SRC0_MAX_STEPS` Newton solves (counter `srclt_bound`).
//! 9. **LTspice's source scaling, last**: 3. (when
//!    enabled), 7. and 8. again with LTspice 17.2.4's scaling (`StepCx::src_lt`: voltage
//!    sources and controlled-source outputs scaled by `srcfact`, current sources not; 1.-8.
//!    scale every independent source and no controlled source), only when the plan has a
//!    current source, a B source or a linear controlled source. Each ramp keeps its firing
//!    bound; counter `src_lt_ops` (OPs it solved). `fs_srcscale=1` (study) uses LTspice's
//!    scaling in every method.
//! 10. **Pseudo-transient with node pseudo-capacitance, last**:
//!     as 6., with a capacitance `PTRAN_PCAP` from every voltage unknown whose
//!     diagonal slot and row are ITER (`engine::apply_pcap`) to ground in the pseudo-time
//!     steps only (backward Euler: `C/h` added to the unknown's diagonal and
//!     `(C/h) * x_prev` to its RHS row, `x_prev` the last accepted pseudo-time point;
//!     `engine::apply_pcap`, shared by all tiers). A node without capacitance has no pseudo-time
//!     dynamics, so 6. follows the static Newton map there and can cycle between branches of a
//!     piecewise-linear fold (test deck `op_pchan_latch`: LTspice 17.2.4's pseudo transient
//!     finds V(l) = -1.5347). The OP accepted is the OP Newton of the phase WITHOUT the
//!     pseudo-capacitance from the settled point (a true DC root); if it fails, the OP fails
//!     with this method's failure appended. Counter `ptran_pcap_ops`, NOTICE
//!     `core:op:ptran-pcap` (log and stderr). The OP last resort ([`last_resort`]) runs
//!     only after 10. failed too, and repeats 1.-10. in each round; its fallback restores the
//!     work of those rounds (10. included). 10. saves nothing itself (one save slot).
//!
//! An OP failure lists every method's failure (`direct Newton: Singular (column v); ...`).
//!
//! **OP envelope check** (`.options fs_openv`, default on; [`op_checked`]
//! for the OP of `.op`/`.tran`/`.ac`/`.noise`/`.tf`, not for `.dc` sweep points): when the
//! direct Newton's solution has a node voltage beyond `OP_ENV_FACTOR` times the node's G2
//! envelope (`100 *` the source scale, `1e5 *` on behavioral nodes) and the deck has no
//! `.nodeset`, gmin stepping (2.) runs as a second opinion (counter `op_env`). If it converges
//! with that node inside the limit, the circuit has (at least) two DC solutions and the direct
//! Newton picked the far one: the OP is declined, key `core:op:envelope`, naming both values
//! (LTspice's choice between such solutions follows its own OP path). If gmin stepping fails and
//! the point has a voltage no circuit has ([`beyond`]), source stepping (3.) runs once: its
//! point is taken when it has no such voltage (NOTICE `core:op:envelope`). Otherwise the direct
//! Newton is re-run from x = 0 and its solution kept.
//!
//! Every Newton here uses the DC coefficients (`ag = 0`) and `t = 0`.

use fs_dev::api::{Init, Phase, StepCx};

use crate::engine::Engine;
use crate::newton::{Cycle, NFail, newton};
use crate::options::ITL2;
use crate::plan::Plan;
use crate::sim::{OpPath, RunStats, SimError};

use fs_spec::op::{
    GMIN_FACTOR, GMIN_FACTOR_MIN, GMIN_LT_FACTOR, GMIN_LT_RAISE, GMIN_LT_RAISE_MAX, GMIN_LT_START,
    GMIN_START, PTRAN_CUT, PTRAN_FAST_ITERS, PTRAN_GROW, PTRAN_H0, PTRAN_HMAX, PTRAN_HMIN,
    PTRAN_PCAP, PTRAN_STALL_GROW, PTRAN_STALL_N, PTRAN_STEADY_H, PTRAN_STEADY_N, SRC_LT_FIRST,
    SRC_LT_N, SRC_LT_STEP, SRC_MIN_STEP, SRC_RAISE,
};

/// Dynamic gmin stepping: Newton solves (successes and failures) per run of the schedule before
/// it gives up as a failed OP method (not measured: the schedule needs ~10-15
/// steps from either start when every Newton converges, a few dozen with failures). Without it,
/// Newton solves of medium length (ITL2/4 < iterations <= 3 ITL2/4) keep any factor above 1, a
/// crawl of up to ~1e7 steps (the no-progress test only ends a factor that rounds to 1).
pub(crate) const GMIN_MAX_STEPS: u32 = 1000;

/// What dynamic gmin stepping does after a Newton solve (module docs, 2.).
#[derive(Debug, PartialEq)]
enum GminNext {
    Continue,
    Stalled,
    Bound,
}

/// The diagonal-gmin schedule of dynamic gmin stepping (module docs, 2.), apart from Newton.
struct GminSchedule {
    factor: f64,
    factor0: f64,
    old: f64,
    g: f64,
    target: f64,
    steps: u32,
}

impl GminSchedule {
    fn new(old0: f64, factor0: f64, target: f64) -> Self {
        GminSchedule {
            factor: factor0,
            factor0,
            old: old0,
            g: old0 / factor0,
            target,
            steps: 0,
        }
    }

    /// After a converged Newton at `g > target` that took `iters` iterations.
    fn success(&mut self, iters: u32) -> GminNext {
        self.steps += 1;
        if iters <= ITL2 / 4 {
            self.factor *= self.factor.sqrt();
            if self.factor > self.factor0 {
                self.factor = self.factor0;
            }
        }
        if iters > 3 * ITL2 / 4 {
            self.factor = self.factor.sqrt();
        }
        self.old = self.g;
        if self.g < self.factor * self.target {
            self.factor = self.g / self.target;
            self.g = self.target;
        } else {
            self.g /= self.factor;
        }
        if self.g.to_bits() == self.old.to_bits() {
            GminNext::Stalled
        } else if self.steps >= GMIN_MAX_STEPS {
            GminNext::Bound
        } else {
            GminNext::Continue
        }
    }

    /// Before any converged Newton: the first diagonal times `by` (LTspice's initial-diagonal
    /// raise, module docs 5.); the schedule then continues as if it had started there.
    fn raise(&mut self, by: f64) {
        self.steps += 1;
        self.g *= by;
        self.old = self.g * self.factor0;
    }

    /// After a failed Newton (non-fatal).
    fn failure(&mut self) -> GminNext {
        self.steps += 1;
        if self.factor < GMIN_FACTOR_MIN {
            return GminNext::Stalled;
        }
        self.factor = self.factor.sqrt().sqrt();
        self.g = self.old / self.factor;
        if self.steps >= GMIN_MAX_STEPS {
            GminNext::Bound
        } else {
            GminNext::Continue
        }
    }
}

fn fatal(f: NFail) -> Option<SimError> {
    match f {
        NFail::Mismatch => Some(SimError::Internal("check mismatch".into())),
        NFail::Unwritten(i) => Some(SimError::Internal(format!(
            "device instance {i} did not write a declared cell"
        ))),
        NFail::TooLarge(sz) => Some(SimError::LuTooLarge(sz)),
        _ => None,
    }
}

/// Run the OP sequence; on success the engine holds the solution and its states.
pub(crate) fn op<E: Engine>(
    e: &mut E,
    sc: &StepCx,
    phase: Phase,
    stats: &mut RunStats,
    cyc: &mut Cycle,
) -> Result<OpPath, SimError> {
    let o = e.plan().opts;
    let gshunt = o.gshunt;
    let it0 = stats.iterations;
    let res = op_inner(e, sc, phase, stats, cyc, o, gshunt);
    stats.op_iterations += stats.iterations - it0;
    res
}

/// Rounds of the OP last resort ([`last_resort`]) at most.
const LAST_RESORT_ROUNDS: u32 = 8;

/// Newton-iteration budget of the OP last resort, in multiples of the failed OP chain's own
/// iterations (`chain_its`; checked before each round, so at most one round more): the accepted
/// probe `devprobe/schmitt_opfreeze` needs 14 iterations = 0.005 of its chain (2707), so one
/// chain leaves a 190x margin and bounds a fallback to about twice the failed chain.
const LAST_RESORT_COST: u64 = 1;

/// The OP last resort: only after the whole OP
/// chain failed (`OpFailed`; not a decline, not a fatal error) and only in a deck with A-device
/// output decisions. Each round repeats the chain with every decision held at its value from the
/// previous round (its first value in the first round); a round whose OP converges with every
/// held decision equal to the rule's value at the final load is accepted (counters
/// `op_freeze_rounds`, `op_freeze_held`, and a NOTICE line). Otherwise the next round holds the
/// rule's values. The last resort stops (falls back) after `LAST_RESORT_ROUNDS` rounds, when a
/// round's held decision set repeats an earlier round's (a cycle: `FreezeTally::sig`), when its
/// Newton iterations reach `LAST_RESORT_COST` times `chain_its` (checked before each round), on
/// a fatal error, or on a round without decisions. A fallback puts back the statistics, the cycle
/// state, the device diagnostics and every engine run counter (`Engine::work_restore`: loads,
/// solves, LU counters, check trace) and returns the original failure: the run continues and
/// reports exactly as without the last resort.
#[cold]
#[inline(never)]
fn last_resort<E: Engine>(
    e: &mut E,
    sc: &StepCx,
    phase: Phase,
    stats: &mut RunStats,
    cyc: &mut Cycle,
    err: SimError,
    chain_its: u64,
) -> Result<OpPath, SimError> {
    use fs_dev::api::FreezeCmd;
    if !e.op_last_resort() {
        return Err(err);
    }
    if e.op_freeze(FreezeCmd::Start).seen == 0 {
        e.op_freeze(FreezeCmd::End);
        return Err(err);
    }
    let o = e.plan().opts;
    let gshunt = o.gshunt;
    let saved_stats = stats.clone();
    let saved_cyc = cyc.clone();
    let diag_key = |d: &fs_dev::api::Diagnostic| (format!("{:?}", d.inst), d.key, d.count);
    let mut d0 = Vec::new();
    e.diagnostics(&mut d0);
    e.diag_save();
    e.work_save();
    let budget = chain_its.max(1).saturating_mul(LAST_RESORT_COST);
    let start = stats.iterations;
    let mut sigs: Vec<u64> = Vec::new();
    for round in 1..=LAST_RESORT_ROUNDS {
        if stats.iterations - start >= budget {
            break;
        }
        let it0 = stats.iterations;
        e.op_freeze(FreezeCmd::On);
        let r = op_inner(e, sc, phase, stats, cyc, o, gshunt);
        e.op_freeze(FreezeCmd::Off);
        stats.op_iterations += stats.iterations - it0;
        let t = e.op_freeze(FreezeCmd::Check);
        if t.seen == 0 {
            break;
        }
        match r {
            Ok(p) if t.changed == 0 => {
                e.op_freeze(FreezeCmd::End);
                stats.guards.op_freeze_rounds += u64::from(round);
                stats.guards.op_freeze_held += t.held as u64;
                return Ok(p);
            }
            Ok(_) | Err(SimError::OpFailed { .. }) | Err(SimError::OpDeclined { .. }) => {}
            Err(_) => break,
        }
        // the next round would hold a decision set an earlier round held already: a cycle
        if sigs.contains(&t.sig) {
            break;
        }
        sigs.push(t.sig);
    }
    e.op_freeze(FreezeCmd::End);
    *stats = saved_stats;
    *cyc = saved_cyc;
    e.diag_restore();
    e.work_restore();
    let mut d1 = Vec::new();
    e.diagnostics(&mut d1);
    if !d0.iter().map(diag_key).eq(d1.iter().map(diag_key)) {
        debug_assert!(false, "OP last resort: device diagnostics not restored");
        stats.guards.op_freeze_drift += 1;
    }
    Err(err)
}

/// the very last step, after every method (and [`last_resort`]) failed: the methods once
/// more with G7 accepting node voltages at their attainable precision up to `G7_LOOSE_E_REL` of
/// the largest one (branch currents keep the usual limit). For a node held only by leakage next to
/// a resistance of milliohms: `1/RS + gmin` in one matrix cell loses `gmin`, so the voltage moves
/// by millivolts from iteration to iteration although every current is settled. LTspice 26 shows
/// the same scatter there. Skipped when no iterate was at G7's limit (`g7_void`); never silent
/// (`op_loose`: WARNING with the node and its uncertainty).
#[cold]
#[inline(never)]
pub(crate) fn op_loose<E: Engine>(
    e: &mut E,
    sc: &StepCx,
    phase: Phase,
    stats: &mut RunStats,
    cyc: &mut Cycle,
    err: SimError,
    void0: u64,
) -> Result<OpPath, SimError> {
    if !matches!(err, SimError::OpFailed { .. }) || stats.guards.g7_void == void0 {
        return Err(err);
    }
    e.g7_loose(true);
    let r = op(e, sc, phase, stats, cyc);
    e.g7_loose(false);
    r.map_err(|_| err)
}

/// Counts an accepted operating point with a node voltage that rounding decides, and
/// keeps the worst one for the WARNING. Only when an iterate of this point was beyond G7's limit
/// (`g7_void` counted since `void0`), so an ordinary point costs one comparison.
#[inline]
pub(crate) fn note_uncertain<E: Engine>(e: &mut E, stats: &mut RunStats, void0: u64) {
    if stats.guards.g7_void == void0 {
        return;
    }
    if let Some((u, v)) = e.g7_beyond() {
        let g = &mut stats.guards;
        g.op_loose += 1;
        if g.op_loose_worst.as_ref().is_none_or(|w| v > w.0) {
            let name = e.plan().unknown_names().get(u);
            g.op_loose_worst = Some((v, name.map_or_else(String::new, |n| n.to_string())));
        }
    }
}

/// The node with the largest voltage of the operating point `x` that no circuit has: above
/// `OP_BEYOND_V` and every source. A node that a behavioral source holds against ground is often a
/// number (1e9 for an open switch): `OP_BEYOND_NUMBER` there.
pub(crate) fn beyond(p: &Plan, x: &[f64]) -> Option<usize> {
    use fs_spec::guards::{OP_BEYOND_NUMBER, OP_BEYOND_V};
    let bound = fs_spec::fmax(OP_BEYOND_V, p.src_scale);
    let number = |u: usize| {
        let holds = |t: &[u32]| t.contains(&0) && t.contains(&(u as u32));
        (p.circuit.instances.iter())
            .any(|i| i.kind == fs_ir::InstKind::BehavioralV && holds(&i.terminals[..2]))
    };
    (1..x.len())
        .filter(|&u| p.venv0[u] > 0.0 && x[u].abs() > bound)
        .filter(|&u| x[u].abs() > OP_BEYOND_NUMBER || !number(u))
        .max_by(|&a, &b| x[a].abs().total_cmp(&x[b].abs()))
}

/// [`op`] with the OP envelope check (module doc): the OP of an analysis (not of a
/// `.dc` sweep point).
pub(crate) fn op_checked<E: Engine>(
    e: &mut E,
    sc: &StepCx,
    phase: Phase,
    stats: &mut RunStats,
    cyc: &mut Cycle,
) -> Result<OpPath, SimError> {
    let it0 = stats.iterations;
    let void0 = stats.guards.g7_void;
    let path = match op(e, sc, phase, stats, cyc) {
        Err(err @ SimError::OpFailed { .. }) => {
            let chain_its = stats.iterations - it0;
            match last_resort(e, sc, phase, stats, cyc, err, chain_its) {
                Err(err) => {
                    let path = op_loose(e, sc, phase, stats, cyc, err, void0)?;
                    note_uncertain(e, stats, void0);
                    return Ok(path);
                }
                r => r?,
            }
        }
        r => r?,
    };
    note_uncertain(e, stats, void0);
    let p = e.plan();
    if path != OpPath::Direct || !p.opts.openv || p.has_nodeset {
        return Ok(path);
    }
    let Some(hit) = envelope_hit(e.x(), &p.venv0) else {
        return Ok(path);
    };
    let o = p.opts;
    let gshunt = o.gshunt;
    let name = p
        .unknown_names()
        .get(hit.unknown)
        .map_or_else(|| format!("#{}", hit.unknown), |n| n.to_string());
    let far = beyond(p, e.x()).map(|u| (u, e.x()[u]));
    // the kept path restores these statistics, so its output (iteration counts included) is
    // that of fs_openv=0; only `op_env` records that the check ran
    let before = stats.clone();
    stats.guards.op_env += 1;
    let it0 = stats.iterations;
    let alt = gmin_stepping(e, sc, phase, stats, cyc, o.gmin, gshunt, o.itl1)?;
    stats.op_iterations += stats.iterations - it0;
    if alt.is_ok() {
        let v = e.x()[hit.unknown];
        if v.abs() <= hit.limit {
            return Err(SimError::OpDeclined {
                key: "core:op:envelope",
                reason: format!(
                    "the circuit has several DC solutions: the direct Newton converged to \
                     V({name}) = {:.6e} V, beyond {:.6e} V ({} times the source scale), gmin \
                     stepping to V({name}) = {:.6e} V; LTspice's choice between them follows \
                     its own OP path. Give .nodeset (or .ic) to select the intended state, or \
                     .options fs_openv=0 to accept the direct Newton's solution",
                    hit.value,
                    hit.limit,
                    fs_spec::guards::OP_ENV_FACTOR * fs_spec::guards::G2_ENV_FACTOR,
                    v
                ),
            });
        }
    } else if let Some((u, was)) = far {
        // No circuit has this voltage, so source stepping is asked too, and believed when
        // its point has none
        let (it0, void0) = (stats.iterations, stats.guards.g7_void);
        let r = source_stepping(e, sc, phase, stats, cyc, gshunt, &o, Ramp::Seeded)?;
        stats.op_iterations += stats.iterations - it0;
        if r.is_ok() && beyond(e.plan(), e.x()).is_none() {
            // (what was said about the point that is dropped)
            (stats.guards.op_loose, stats.guards.op_loose_worst) = (0, None);
            note_uncertain(e, stats, void0);
            stats.notes.push(format!(
                "NOTICE: core:op:envelope: the direct Newton converged to V({0}) = {was:.6e} V, \
                 which no circuit has; source stepping found V({0}) = {1:.6e} V, and this point \
                 is used. .options fs_openv=0 keeps the first one",
                e.plan().unknown_names()[u],
                e.x()[u]
            ));
            return Ok(OpPath::Source);
        }
    }
    // no second solution inside the envelope: the direct Newton's solution, recomputed
    let it0 = stats.iterations;
    e.zero();
    s3(e, sc, gshunt)?;
    let r = newton(e, sc, phase, Init::Jct, o.itl1, gshunt, stats, cyc);
    stats.op_iterations += stats.iterations - it0;
    match r {
        Ok(_) => {
            *stats = before;
            stats.guards.op_env += 1;
            Ok(path)
        }
        Err(f) => Err(fatal(f).unwrap_or_else(|| {
            SimError::Internal("OP envelope check: the direct Newton did not reconverge".into())
        })),
    }
}

/// An OP node voltage beyond its envelope limit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct EnvHit {
    pub unknown: usize,
    pub value: f64,
    pub limit: f64,
}

/// The voltage unknown (`venv0 > 0`, ground excluded) with the largest
/// `|x| / (OP_ENV_FACTOR * venv0)` above 1 (the first on ties).
pub(crate) fn envelope_hit(x: &[f64], venv0: &[f64]) -> Option<EnvHit> {
    let mut hit: Option<EnvHit> = None;
    for (u, (&v, &env)) in x.iter().zip(venv0).enumerate().skip(1) {
        if env <= 0.0 {
            continue;
        }
        let limit = fs_spec::guards::OP_ENV_FACTOR * env;
        if v.abs() > limit && hit.is_none_or(|h| v.abs() / limit > h.value.abs() / h.limit) {
            hit = Some(EnvHit {
                unknown: u,
                value: v,
                limit,
            });
        }
    }
    hit
}

fn op_inner<E: Engine>(
    e: &mut E,
    sc: &StepCx,
    phase: Phase,
    stats: &mut RunStats,
    cyc: &mut Cycle,
    o: crate::options::Opts,
    gshunt: f64,
) -> Result<OpPath, SimError> {
    // `fs_srcscale=1` (study): LTspice's source scaling in every method (op.rs 9.)
    let sc_lt;
    let sc = if o.srcscale == 1 {
        sc_lt = StepCx {
            src_lt: true,
            ..*sc
        };
        &sc_lt
    } else {
        sc
    };
    // every method's failure, in order (the OP failure message names them all, with the
    // singular unknown or failing instance where the LU or a device named one)
    let mut why: Vec<String> = Vec::new();
    // per failed method: its last attempt's device-test stall (`Cycle::dev_stall`)
    let mut stalls: Vec<u32> = Vec::new();
    // The direct Newton ended with only function tests of nonlinear sources failing
    let mut fn_stall = false;
    // methods 1-5 (skipped only by the diagnostics `Sim::set_op_ptran_only`/`_src0_only`)
    if !cyc.ptran_only && !cyc.src0_only {
        if !o.noopiter {
            e.zero();
            s3(e, sc, gshunt)?;
            match newton(e, sc, phase, Init::Jct, o.itl1_direct, gshunt, stats, cyc) {
                Ok(_) => return Ok(OpPath::Direct),
                Err(f) => {
                    if let Some(err) = fatal(f) {
                        return Err(err);
                    }
                    fn_stall = cyc.fn_stall;
                    stalls.push(cyc.dev_stall);
                    why.push(format!("direct Newton: {}", f.describe(e.plan())));
                }
            }
        }
        // 2. LTspice's gmin start: LTspice 17.2.4 runs its gmin
        // stepping (first diagonal 10 S, raised to 100 S ... while none converged) right after
        // the direct Newton (k_dir81: direct Newton fails, "initial diagonal Gmin" 100 S, Gmin
        // stepping succeeds); FSSPEC-1's start at 1e-3 S now runs last (5.).
        if o.gminsteps != 0 {
            match gmin_stepping_lt(e, sc, phase, stats, cyc, o.gmin, gshunt, o.itl1)? {
                Ok(()) => return Ok(OpPath::Gmin),
                Err(m) => {
                    stalls.push(cyc.dev_stall);
                    why.push(m);
                }
            }
        }
        if o.srcsteps != 0 {
            // `fs_srclt` (study): LTspice's fixed levels in place of the adaptive ramp
            let ramp = match o.srclt {
                0 => Ramp::Seeded,
                1 => Ramp::Lt,
                _ => Ramp::LtZero,
            };
            match source_stepping(e, sc, phase, stats, cyc, gshunt, &o, ramp)? {
                Ok(()) => return Ok(OpPath::Source),
                Err(m) => {
                    stalls.push(cyc.dev_stall);
                    why.push(m);
                }
            }
        }
        // 4. The options select a path, not a solution (LTspice gives the same results with and
        // without `noopiter`/`gminsteps=0`): when every enabled method failed, run the
        // disabled ones in the same order before giving up. Only reached where FSSPEC-1 used to
        // fail. (corpus decks with TI op-amp macromodels and
        // `.options noopiter gminsteps=0`, where our source stepping fails at srcfact = 0 and
        // LTspice's own source stepping succeeds).
        if o.noopiter {
            e.zero();
            s3(e, sc, gshunt)?;
            match newton(e, sc, phase, Init::Jct, o.itl1_direct, gshunt, stats, cyc) {
                Ok(_) => return Ok(OpPath::Direct),
                Err(f) => {
                    if let Some(err) = fatal(f) {
                        return Err(err);
                    }
                    stalls.push(cyc.dev_stall);
                    why.push(format!(
                        "direct Newton (disabled, run last): {}",
                        f.describe(e.plan())
                    ));
                }
            }
        }
        if o.gminsteps == 0 {
            match gmin_stepping_lt(e, sc, phase, stats, cyc, o.gmin, gshunt, o.itl1)? {
                Ok(()) => return Ok(OpPath::Gmin),
                Err(m) => {
                    stalls.push(cyc.dev_stall);
                    why.push(format!("{m} (disabled, run last)"));
                }
            }
        }
        // 5. FSSPEC-1's gmin start, last (was method 2, and LTspice's
        // start ran here): dynamic gmin stepping from 1e-3 S. Run last, so only OPs
        // that failed before are affected.
        match gmin_stepping(e, sc, phase, stats, cyc, o.gmin, gshunt, o.itl1)? {
            Ok(()) => return Ok(OpPath::Gmin),
            Err(m) => {
                stalls.push(cyc.dev_stall);
                why.push(format!("{m} (from {GMIN_START} S)"));
            }
        }
    }
    // 6. Pseudo-transient: LTspice's last OP method too ("Pseudo
    // Transient succeeded in finding the operating point at 268.441 ms"). Run last, so only
    // OPs that failed before are affected.
    // (skipped only by the diagnostic `Sim::set_op_src0_only`)
    if !cyc.src0_only {
        let maxiter = if o.itl4 > 100 { o.itl4 } else { 100 };
        let r = pseudo_transient(e, sc, phase, stats, cyc, gshunt, o.itl1, maxiter, 0.0);
        e.hold_sources(None);
        match r? {
            Ok(()) => return Ok(OpPath::PseudoTran),
            Err(m) => {
                stalls.push(cyc.dev_stall);
                why.push(m);
            }
        }
    }
    // 7. Source stepping from x = 0 without the sources-off solve
    // the ramp of 3. from x = 0, states 0. The sources-off solve only seeds
    // the ramp and can fail where the ramp converges (one corpus deck: the sources-off
    // solve hits its iteration limit, the ramp from x = 0 converges and all 120 OP values agree
    // with LTspice's). Run last, so only OPs that failed before are affected.
    if !cyc.ptran_only {
        // the pseudo transient may end in its transient setup
        e.s2(phase).map_err(SimError::Internal)?;
        match source_stepping(e, sc, phase, stats, cyc, gshunt, &o, Ramp::FromZero)? {
            Ok(()) => return Ok(OpPath::Source),
            Err(m) => {
                stalls.push(cyc.dev_stall);
                why.push(m);
            }
        }
        // 8. LTspice's source-step schedule: levels 1/33, then
        // +10/33 (LTspice's logs: 3.03 %, ..., 93.9 %); completes one more corpus deck
        // Run last, so only OPs that failed before are affected.
        match source_stepping(e, sc, phase, stats, cyc, gshunt, &o, Ramp::Lt)? {
            Ok(()) => return Ok(OpPath::Source),
            Err(m) => {
                stalls.push(cyc.dev_stall);
                why.push(m);
            }
        }
        // 9. LTspice's source scaling, last: 3., 7. and 8.
        // again with LTspice 17.2.4's scaling (voltage sources and controlled-source outputs
        // scaled, current sources not; `StepCx::src_lt`). As the default it made 6 corpus OPs
        // fail that FSSPEC-1's scaling solves (seen in the gate runs), so it
        // runs only where the scaling differs (current sources, B sources, linear E/F/G/H) and
        // only after every method failed: only OPs that fail without it can change.
        if !sc.src_lt && e.plan().src_lt_differs() {
            let cl = StepCx {
                src_lt: true,
                ..*sc
            };
            for (ramp, srcs) in [
                (Ramp::Seeded, o.srcsteps != 0),
                (Ramp::FromZero, true),
                (Ramp::Lt, true),
            ] {
                if !srcs {
                    continue;
                }
                e.s2(phase).map_err(SimError::Internal)?;
                match source_stepping(e, &cl, phase, stats, cyc, gshunt, &o, ramp)? {
                    Ok(()) => {
                        stats.src_lt_ops += 1;
                        return Ok(OpPath::Source);
                    }
                    Err(m) => {
                        stalls.push(cyc.dev_stall);
                        why.push(format!("{m} (LTspice's source scaling)"));
                    }
                }
            }
        }
    }
    // 10. Pseudo-transient with node pseudo-capacitance: 6. with a
    // capacitance `PTRAN_PCAP` from every voltage unknown to ground in its pseudo-time steps
    // (`Engine::pseudo_caps`). The OP accepted is the plain OP Newton of `phase` (no
    // pseudo-capacitance) from the settled point: a true DC root. Run last, so only OPs that
    // failed before are affected; counter `ptran_pcap_ops`, NOTICE `core:op:ptran-pcap`.
    // Skipped by both diagnostics (`Sim::set_op_ptran_only` runs 6. alone, as for 7.-9.).
    if !cyc.ptran_only && !cyc.src0_only && !why.is_empty() {
        let maxiter = if o.itl4 > 100 { o.itl4 } else { 100 };
        let r = pseudo_transient(
            e, sc, phase, stats, cyc, gshunt, o.itl1, maxiter, PTRAN_PCAP,
        );
        e.pseudo_caps(0.0, &[]);
        e.hold_sources(None);
        match r? {
            Ok(()) => {
                stats.ptran_pcap_ops += 1;
                return Ok(OpPath::PseudoTran);
            }
            Err(m) => {
                stalls.push(cyc.dev_stall);
                why.push(format!(
                    "{m} (pseudo transient with node pseudo-capacitance)"
                ));
            }
        }
    }
    // 10. may give up in its transient setup, where a source has its transient value and not
    // the `.dc` value; the steps after it (here, [`last_resort`], [`op_loose`]) solve `phase`
    e.s2(phase).map_err(SimError::Internal)?;
    // last: every method failed, and the direct Newton only
    // because a nonlinear source does not agree with its own function at the point the node
    // voltages settled at (a jump inside the node tolerance has no such point). That point is
    // accepted, never silently: `fn_unmet`, a WARNING naming the source.
    if fn_stall {
        e.zero();
        s3(e, sc, gshunt)?;
        cyc.fn_off = true;
        let r = newton(e, sc, phase, Init::Jct, o.itl1_direct, gshunt, stats, cyc);
        cyc.fn_off = false;
        match r {
            Ok(_) => return Ok(OpPath::Direct),
            Err(f) => {
                if let Some(err) = fatal(f) {
                    return Err(err);
                }
                why.push(format!(
                    "direct Newton without the sources' function tests: {}",
                    f.describe(e.plan())
                ));
            }
        }
    }
    if why.is_empty() {
        why.push("no OP method enabled".into());
    }
    let mut reason = why.join("; ");
    let coil = (e.plan().circuit.instances.iter())
        .filter(|i| i.kind == fs_ir::InstKind::Inductor && !i.flags.synthetic)
        .find(|i| reason.contains(&format!("Singular (column i({}))", i.name)));
    if let Some(i) = coil {
        reason = format!(
            "nothing limits the direct current of {}: it has no series resistance, in a loop of such coils or voltage sources; give it one (Rser=1m); {reason}",
            i.name
        );
    }
    if !stalls.is_empty() && stalls.iter().all(|&n| n > 0) {
        // every method ended the same way: the circuit equations converged, only device
        // convergence tests kept failing on changes above the attainable precision (G7 does not
        // waive them). Said loudly: LTspice may accept such a point (devprobe q_dc1).
        let n = stalls.iter().max().copied().unwrap_or(0);
        return Err(SimError::OpDeclined {
            key: "core:op:device-test-stall",
            reason: format!(
                "node voltages and currents converged, but device convergence tests kept failing \
                 for up to {n} iterations in a row on changes larger than the attainable \
                 precision (G7 waives only changes within it; LTspice may accept this point); \
                 {reason}"
            ),
        });
    }
    Err(SimError::OpFailed { reason })
}

/// LTspice's "OP point found by inspection" (inspect.rs): x = 0 and all
/// states 0 (switches OFF), the STEP stamps of t = 0 evaluated (source values), no Newton and
/// no load.
pub(crate) fn inspection<E: Engine>(
    e: &mut E,
    sc: &StepCx,
    gshunt: f64,
) -> Result<OpPath, SimError> {
    e.zero();
    s3(e, sc, gshunt)?;
    e.op_by_inspection();
    Ok(OpPath::Inspection)
}

fn s3<E: Engine>(e: &mut E, sc: &StepCx, gmin: f64) -> Result<(), SimError> {
    match e.s3(sc, gmin) {
        Ok(()) => Ok(()),
        Err(crate::engine::IterOut::Mismatch) => Err(SimError::Internal("check mismatch".into())),
        Err(crate::engine::IterOut::Unwritten(i)) => Err(SimError::Internal(format!(
            "device instance {i} did not write a declared STEP cell"
        ))),
        Err(_) => Err(SimError::OpFailed {
            reason: format!("non-finite STEP stamp (G1): {}", e.nonfinite_where()),
        }),
    }
}

#[allow(clippy::too_many_arguments)]
fn gmin_stepping<E: Engine>(
    e: &mut E,
    sc: &StepCx,
    phase: Phase,
    stats: &mut RunStats,
    cyc: &mut Cycle,
    gmin: f64,
    gshunt: f64,
    itl1: u32,
) -> Result<Result<(), String>, SimError> {
    gmin_stepping_from(
        e,
        sc,
        phase,
        stats,
        cyc,
        gmin,
        gshunt,
        itl1,
        GMIN_START,
        GMIN_FACTOR,
        false,
    )
}

/// LTspice's gmin start (module docs, 2.): first diagonal `GMIN_LT_START`, factor at most
/// `GMIN_LT_FACTOR`, the diagonal raised while none has converged.
#[allow(clippy::too_many_arguments)]
fn gmin_stepping_lt<E: Engine>(
    e: &mut E,
    sc: &StepCx,
    phase: Phase,
    stats: &mut RunStats,
    cyc: &mut Cycle,
    gmin: f64,
    gshunt: f64,
    itl1: u32,
) -> Result<Result<(), String>, SimError> {
    let r = gmin_stepping_from(
        e,
        sc,
        phase,
        stats,
        cyc,
        gmin,
        gshunt,
        itl1,
        GMIN_LT_START * GMIN_LT_FACTOR,
        GMIN_LT_FACTOR,
        true,
    )?;
    Ok(r.map_err(|m| format!("{m} (from {GMIN_LT_START} S)")))
}

/// Dynamic gmin stepping (module docs, 2.) from `old = old0` with the initial and largest
/// factor `factor0` (the first diagonal is `old0 / factor0`; FSSPEC-1: `GMIN_START`,
/// `GMIN_FACTOR`).
#[allow(clippy::too_many_arguments)]
fn gmin_stepping_from<E: Engine>(
    e: &mut E,
    sc: &StepCx,
    phase: Phase,
    stats: &mut RunStats,
    cyc: &mut Cycle,
    gmin: f64,
    gshunt: f64,
    itl1: u32,
    old0: f64,
    factor0: f64,
    raise: bool,
) -> Result<Result<(), String>, SimError> {
    e.zero();
    e.snapshot();
    let mut sch = GminSchedule::new(old0, factor0, fs_spec::fmax(gmin, gshunt));
    let mut mode = Init::Jct;
    loop {
        s3(e, sc, sch.g)?;
        let next = match newton(e, sc, phase, mode, ITL2, sch.g, stats, cyc) {
            Ok(iters) => {
                mode = Init::Float;
                if sch.g <= sch.target {
                    break;
                }
                e.snapshot();
                sch.success(iters)
            }
            Err(f) => {
                if let Some(err) = fatal(f) {
                    return Err(err);
                }
                if raise && mode == Init::Jct {
                    // LTspice's initial-diagonal raise (5.): no diagonal has converged yet
                    if sch.g >= GMIN_LT_RAISE_MAX {
                        return Ok(Err(format!(
                            "initial gmin {:e} failed: {}",
                            sch.g,
                            f.describe(e.plan())
                        )));
                    }
                    sch.raise(GMIN_LT_RAISE);
                    e.restore();
                    continue;
                }
                let next = sch.failure();
                if let GminNext::Stalled = next {
                    return Ok(Err(format!(
                        "gmin stepping stalled at {:e}: {}",
                        sch.g,
                        f.describe(e.plan())
                    )));
                }
                e.restore();
                next
            }
        };
        match next {
            GminNext::Continue => {}
            // no progress (factor rounded to 1 after repeated slow successes; a slowly
            // diverging fixed-point iteration "converges" relatively at each step): stalled,
            // not an endless loop (found on nj_rpar_gain2)
            GminNext::Stalled => {
                return Ok(Err(format!(
                    "gmin stepping stalled at {:e}: no progress",
                    sch.g
                )));
            }
            GminNext::Bound => {
                stats.gmin_step_bound += 1;
                return Ok(Err(format!(
                    "gmin stepping gave up after {GMIN_MAX_STEPS} steps at {:e} (step bound)",
                    sch.g
                )));
            }
        }
    }
    s3(e, sc, gshunt)?;
    match newton(e, sc, phase, Init::Float, itl1, gshunt, stats, cyc) {
        Ok(_) => Ok(Ok(())),
        Err(f) => match fatal(f) {
            Some(err) => Err(err),
            None => Ok(Err(format!(
                "final Newton after gmin stepping: {}",
                f.describe(e.plan())
            ))),
        },
    }
}

/// The source-stepping variants (module docs, 3., 7., 8.).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Ramp {
    /// 3.: the sources-off solve, then the adaptive ramp from `SRC_RAISE` (FSSPEC-1's loop).
    Seeded,
    /// 7.: the adaptive ramp from x = 0 without the sources-off solve, bounded.
    FromZero,
    /// 8.: the sources-off solve, then LTspice's levels (`SRC_LT_FIRST`, `SRC_LT_STEP`),
    /// bounded.
    Lt,
    /// Study (`fs_srclt=2`): LTspice's levels from x = 0 without the sources-off solve,
    /// bounded.
    LtZero,
}

#[allow(clippy::too_many_arguments)]
fn source_stepping<E: Engine>(
    e: &mut E,
    sc0: &StepCx,
    phase: Phase,
    stats: &mut RunStats,
    cyc: &mut Cycle,
    gshunt: f64,
    o: &crate::options::Opts,
    ramp: Ramp,
) -> Result<Result<(), String>, SimError> {
    let itl1 = o.itl1;
    e.zero();
    let mut sc = *sc0;
    sc.src_fact = 0.0;
    let seed = !matches!(ramp, Ramp::FromZero | Ramp::LtZero);
    let lt = matches!(ramp, Ramp::Lt | Ramp::LtZero);
    let what = match ramp {
        Ramp::Seeded => "source stepping",
        Ramp::FromZero => "source stepping from x = 0 (no sources-off solve)",
        Ramp::Lt => "source stepping (LTspice's levels)",
        Ramp::LtZero => "source stepping (LTspice's levels from x = 0)",
    };
    if lt {
        stats.srclt_runs += 1;
        stats.srclt_steps += 1;
    }
    // FSSPEC-2: the srcfact-0 solve is a cold start (x = 0,
    // INITJCT) like the direct Newton and gets its limit `itl1`; FSSPEC-1 keeps `ITL2`. The
    // iterates are the same, so only OPs that failed here before can change.
    let itl0 = if e.plan().spec == fs_spec::SpecVersion::Fs2 {
        itl1.max(ITL2)
    } else {
        ITL2
    };
    if seed {
        s3(e, &sc, gshunt)?;
        if let Err(f) = newton(e, &sc, phase, Init::Jct, itl0, gshunt, stats, cyc) {
            if let Some(err) = fatal(f) {
                return Err(err);
            }
            return Ok(Err(format!("{what} at 0: {}", f.describe(e.plan()))));
        }
    }
    e.snapshot();
    let mut conv = 0.0;
    // LTspice's levels: `itl6 = N` source steps, first level 1/N, then +10/N
    // (LTspice 17.2.4 probes N = 33 by default, the `SRC_LT_*` levels)
    let (lt_first, lt_step) = if o.itl6 == SRC_LT_N {
        (SRC_LT_FIRST, SRC_LT_STEP)
    } else {
        (1.0 / f64::from(o.itl6), 10.0 / f64::from(o.itl6))
    };
    let mut raise = if lt { lt_first } else { SRC_RAISE };
    // firing bound `SRC0_MAX_STEPS` Newton solves of the ramp (counters `src_bound` (3.),
    // `src0_bound` (7.), `srclt_bound` (8.)). The seeded ramp (3.) had FSSPEC-1's unbounded loop
    // until converged levels of ITL2/4 < iterations <= 3 ITL2/4 keep the
    // raise, so a ramp left at a raise of 1e-6 by early failures crawled ~1e6 levels (fuzz E
    // decks: minutes in the OP, no row written)
    let mut solves = 0u32;
    if ramp == Ramp::FromZero {
        stats.src0_runs += 1;
    }
    loop {
        if solves >= cyc.src0_max_steps {
            if ramp == Ramp::Seeded {
                stats.src_bound += 1;
            } else if lt {
                stats.srclt_bound += 1;
            } else {
                stats.src0_bound += 1;
            }
            return Ok(Err(format!(
                "{what} gave up after {solves} steps at {conv:e} (step bound)"
            )));
        }
        solves += 1;
        if ramp != Ramp::Seeded {
            if lt {
                stats.srclt_steps += 1;
            } else {
                stats.src0_steps += 1;
            }
        }
        let sf = fs_spec::fmin(conv + raise, 1.0);
        sc.src_fact = sf;
        s3(e, &sc, gshunt)?;
        match newton(e, &sc, phase, Init::Float, ITL2, gshunt, stats, cyc) {
            Ok(iters) => {
                conv = sf;
                e.snapshot();
                if conv >= 1.0 {
                    return Ok(Ok(()));
                }
                if lt {
                    raise = lt_step;
                } else if iters <= ITL2 / 4 {
                    raise *= 1.5;
                }
                if iters > 3 * ITL2 / 4 {
                    raise *= 0.5;
                }
            }
            Err(f) => {
                if let Some(err) = fatal(f) {
                    return Err(err);
                }
                if sf - conv < SRC_MIN_STEP {
                    return Ok(Err(format!(
                        "{what} stalled at {conv:e}: {}",
                        f.describe(e.plan())
                    )));
                }
                raise /= 10.0;
                e.restore();
            }
        }
    }
}

/// Pseudo-transient OP (module docs, 6.). Backward-Euler steps in pseudo time from x = 0 and
/// states 0 (as a `uic` transient) with the sources held at their values in `phase`; after
/// `PTRAN_STEADY_N` accepted steps in a row of at least `PTRAN_STEADY_H` whose change passes
/// the Newton tolerances, the OP Newton of `phase` (INITFLOAT, `itl1`) from the settled point.
/// The end point only seeds that Newton: the OP found is a converged OP of `phase`.
#[allow(clippy::too_many_arguments)]
fn pseudo_transient<E: Engine>(
    e: &mut E,
    sc_op: &StepCx,
    phase: Phase,
    stats: &mut RunStats,
    cyc: &mut Cycle,
    gshunt: f64,
    itl1: u32,
    maxiter: u32,
    pcap: f64,
) -> Result<Result<(), String>, SimError> {
    stats.ptran_runs += 1;
    e.hold_sources(Some(phase));
    // a fresh transient start as `uic` (groups keep their histories only for a transient that
    // follows its own transient OP)
    e.s2(Phase::DcOp).map_err(SimError::Internal)?;
    e.s2(Phase::Tran).map_err(SimError::Internal)?;
    let mut sc = StepCx {
        t: 0.0,
        h: 0.0,
        order: 1,
        ag: [0.0; 7],
        delta_old: [PTRAN_H0; 7],
        src_fact: 1.0,
        src_lt: false,
        ..*sc_op
    };
    e.zero();
    e.accept(&sc);
    e.lin_init(true);
    e.commit_point(&sc);
    if let Some(m) = e.take_mismatch() {
        return Err(SimError::Mismatch(m));
    }
    let p = e.plan();
    let (n, reltol, abstol, vntol) = (p.n_unk, p.opts.reltol, p.opts.abstol, p.opts.vntol);
    let branch: Vec<bool> = (0..n)
        .map(|i| p.unk_kind[i] == fs_ir::UnknownKind::Branch)
        .collect();
    let mut x_acc = e.x().to_vec();
    let (mut tau, mut h) = (0.0, PTRAN_H0);
    let mut first = true;
    let mut steady = 0u32;
    let mut solves = 0u32;
    // stall exit: pseudo time before each of the last `PTRAN_STALL_N` solves (ring), and
    // the solves in a row at steps >= `PTRAN_STEADY_H` since the last new minimum of `worst`
    let mut taus = vec![0.0f64; PTRAN_STALL_N as usize];
    let (mut big_run, mut big_min) = (0u32, f64::INFINITY);
    loop {
        for k in (1..7).rev() {
            sc.delta_old[k] = sc.delta_old[k - 1];
        }
        e.rotate();
        let iters = loop {
            if solves >= cyc.ptran_max_steps {
                stats.ptran_bound += 1;
                return Ok(Err(format!(
                    "pseudo transient gave up after {solves} steps at {tau:e} s (step bound)"
                )));
            }
            // (a) the pseudo time crawls at small steps
            let slot = (solves % PTRAN_STALL_N) as usize;
            if solves >= PTRAN_STALL_N && h < PTRAN_STEADY_H && tau < PTRAN_STALL_GROW * taus[slot]
            {
                stats.ptran_stall += 1;
                return Ok(Err(format!(
                    "pseudo transient stalled after {solves} steps at {tau:e} s (time grew less \
                     than {PTRAN_STALL_GROW}x over {PTRAN_STALL_N} steps)"
                )));
            }
            taus[slot] = tau;
            solves += 1;
            stats.ptran_steps += 1;
            sc.t = tau + h;
            sc.h = h;
            sc.delta_old[0] = h;
            sc.ag = crate::coeffs::coefficients(sc.method, 1, &sc.delta_old);
            if pcap != 0.0 {
                // 10.: BE pseudo-capacitance towards the last accepted point
                e.pseudo_caps(pcap / h, &x_acc);
            }
            let init = if first { Init::Tran } else { Init::Pred };
            let res = match e.s3(&sc, gshunt) {
                Ok(()) => newton(e, &sc, Phase::Tran, init, maxiter, gshunt, stats, cyc),
                Err(crate::engine::IterOut::Mismatch) => Err(NFail::Mismatch),
                Err(crate::engine::IterOut::Unwritten(i)) => Err(NFail::Unwritten(i)),
                Err(_) => Err(NFail::NonFinite),
            };
            if first {
                e.copy_state(1, 2);
                e.copy_state(1, 3);
            }
            match res {
                Ok(it) => break it,
                Err(f) => {
                    if let Some(err) = fatal(f) {
                        return Err(err);
                    }
                    // (b) a failed solve sets no new minimum
                    if h >= PTRAN_STEADY_H {
                        big_run += 1;
                        if big_run >= PTRAN_STALL_N {
                            stats.ptran_stall += 1;
                            return Ok(Err(stall_b(solves, tau)));
                        }
                    }
                    h /= PTRAN_CUT;
                    if h < PTRAN_HMIN {
                        return Ok(Err(format!(
                            "pseudo transient: step too small at {tau:e} s: {}",
                            f.describe(e.plan())
                        )));
                    }
                    // the retry starts from the last accepted point
                    e.set_x(&x_acc);
                    e.copy_state(1, 0);
                }
            }
        };
        e.accept(&sc);
        e.commit_point(&sc);
        if let Some(m) = e.take_mismatch() {
            return Err(SimError::Mismatch(m));
        }
        first = false;
        tau += h;
        let x = e.x();
        let calm = (1..n).all(|i| {
            let atol = if branch[i] { abstol } else { vntol };
            (x[i] - x_acc[i]).abs() <= reltol * fs_spec::fmax(x[i].abs(), x_acc[i].abs()) + atol
        });
        // the step's largest change in units of the Newton tolerance (stall exit (b) only; a
        // NaN change counts as infinite, never as a new minimum)
        let worst = (1..n).fold(0.0f64, |w, i| {
            let atol = if branch[i] { abstol } else { vntol };
            let tol = reltol * fs_spec::fmax(x[i].abs(), x_acc[i].abs()) + atol;
            let r = (x[i] - x_acc[i]).abs() / tol;
            if r.is_nan() {
                f64::INFINITY
            } else {
                fs_spec::fmax(w, r)
            }
        });
        x_acc.copy_from_slice(x);
        // (b) no progress towards steady state at large steps
        if h >= PTRAN_STEADY_H {
            if worst < big_min {
                (big_run, big_min) = (0, worst);
            } else {
                big_run += 1;
                if big_run >= PTRAN_STALL_N {
                    stats.ptran_stall += 1;
                    return Ok(Err(stall_b(solves, tau)));
                }
            }
        } else {
            (big_run, big_min) = (0, f64::INFINITY);
        }
        steady = if calm && h >= PTRAN_STEADY_H {
            steady + 1
        } else {
            0
        };
        if steady >= PTRAN_STEADY_N {
            break;
        }
        if iters <= PTRAN_FAST_ITERS {
            h = fs_spec::fmin(h * PTRAN_GROW, PTRAN_HMAX);
        }
    }
    // the OP Newton of `phase` from the settled point (sources released by the caller; held
    // at `phase`'s values they are the same)
    // (10.: without the pseudo-capacitance, so the OP accepted is a true DC root)
    e.pseudo_caps(0.0, &[]);
    match newton_reorder_retry(e, sc_op, phase, itl1, gshunt, stats, cyc)? {
        Ok(()) => {
            stats.ptran_time = tau;
            Ok(Ok(()))
        }
        Err(f) => Ok(Err(format!(
            "final Newton after pseudo transient (settled at {tau:e} s): {}",
            f.describe(e.plan())
        ))),
    }
}

/// The OP Newton of `phase` (INITFLOAT) from a settled point, repeated ONCE from that point
/// with a fresh LU order when it fails (counter
/// `ptran_reorder_retry`). The first attempt factors with the pivot order the steps before
/// left (the pseudo transient's BE matrix, with C/h terms that the OP matrix lacks); on an
/// ill-conditioned OP matrix that stale order can leave roundoff large enough to fail the
/// Newton (three corpus decks). The repeat starts from the saved
/// point (unknowns, states, every field an iteration writes: `Engine::point_save`, plus the
/// run's counters and the Newton's guard state in `Cycle`), so it is the first attempt with
/// a reorder at its first iteration. If it fails too, the first attempt's end state (engine,
/// counters, guard state) is put back and its failure returned: the later OP methods run
/// exactly as without the repeat. Fatal failures (check-mode mismatch, internal errors)
/// return at once. Usable by any method that ends in a Newton from a point a different
/// matrix produced.
#[allow(clippy::too_many_arguments)]
fn newton_reorder_retry<E: Engine>(
    e: &mut E,
    sc: &StepCx,
    phase: Phase,
    itl: u32,
    gshunt: f64,
    stats: &mut RunStats,
    cyc: &mut Cycle,
) -> Result<Result<(), NFail>, SimError> {
    e.point_save(0);
    let (stats0, cyc0) = (stats.clone(), cyc.clone());
    e.s2(phase).map_err(SimError::Internal)?;
    s3(e, sc, gshunt)?;
    #[cfg(test)]
    let t = fault::begin(e, cyc, stats);
    let r = newton(e, sc, phase, Init::Float, itl, gshunt, stats, cyc);
    #[cfg(test)]
    let r = fault::end(t, r, e, stats);
    let f = match r {
        Ok(_) => {
            #[cfg(test)]
            fault::out(e, stats);
            return Ok(Ok(()));
        }
        Err(f) => match fatal(f) {
            Some(err) => return Err(err),
            None => f,
        },
    };
    // the failed attempt's end state (put back if the repeat fails too)
    e.point_save(1);
    let stats1 = std::mem::replace(stats, stats0);
    let cyc1 = std::mem::replace(cyc, cyc0);
    e.point_restore(0);
    cyc.reorder_first = true;
    e.s2(phase).map_err(SimError::Internal)?;
    s3(e, sc, gshunt)?;
    #[cfg(test)]
    let t = fault::begin(e, cyc, stats);
    let r = newton(e, sc, phase, Init::Float, itl, gshunt, stats, cyc);
    #[cfg(test)]
    let r = fault::end(t, r, e, stats);
    cyc.reorder_first = false;
    match r {
        Ok(_) => {
            stats.ptran_reorder_retry += 1;
            #[cfg(test)]
            fault::out(e, stats);
            Ok(Ok(()))
        }
        Err(f2) => match fatal(f2) {
            Some(err) => Err(err),
            None => {
                e.point_restore(1);
                *stats = stats1;
                *cyc = cyc1;
                stats.ptran_reorder_retry += 1;
                #[cfg(test)]
                fault::out(e, stats);
                Ok(Err(f))
            }
        },
    }
}

/// Test-only fault injection into `newton_reorder_retry` (not in shipped builds):
/// `fail` forces that many of its Newton attempts to fail after they ran (their end state is
/// a real Newton end state), and every attempt plus the returned state is logged. Per thread
/// (a `Sim` runs its OP on the calling thread).
#[cfg(test)]
pub(crate) mod fault {
    use super::{Engine, NFail, RunStats};
    use crate::newton::Cycle;
    use std::cell::RefCell;

    /// One Newton attempt: unknowns and state 0 at its start and end, whether it started with
    /// a forced reorder, the run's counters around it, and whether it converged (before any
    /// forced failure).
    #[derive(Clone, Debug, Default)]
    pub(crate) struct Attempt {
        pub start_x: Vec<f64>,
        pub start_s0: Vec<f64>,
        pub reorder_first: bool,
        pub end_x: Vec<f64>,
        pub end_s0: Vec<f64>,
        pub stats_before: (u64, u64),
        pub stats_after: (u64, u64),
        pub converged: bool,
    }

    /// The log of one thread: forced failures left, attempts, and the state
    /// `newton_reorder_retry` returned with (unknowns, state 0, (iterations, reorders),
    /// `ptran_reorder_retry`).
    #[derive(Clone, Debug, Default)]
    pub(crate) struct Log {
        pub fail: u32,
        pub attempts: Vec<Attempt>,
        pub out: Option<Out>,
    }

    /// Unknowns, state 0, (iterations, reorders), `ptran_reorder_retry`.
    pub(crate) type Out = (Vec<f64>, Vec<f64>, (u64, u64), u64);

    thread_local! {
        pub(crate) static LOG: RefCell<Log> = RefCell::new(Log::default());
    }

    fn counters(stats: &RunStats) -> (u64, u64) {
        (stats.iterations, stats.reorders)
    }

    pub(crate) fn begin<E: Engine>(e: &E, cyc: &Cycle, stats: &RunStats) -> Attempt {
        Attempt {
            start_x: e.x().to_vec(),
            start_s0: e.state(0).to_vec(),
            reorder_first: cyc.reorder_first,
            stats_before: counters(stats),
            ..Attempt::default()
        }
    }

    pub(crate) fn end<E: Engine>(
        mut t: Attempt,
        r: Result<u32, NFail>,
        e: &E,
        stats: &RunStats,
    ) -> Result<u32, NFail> {
        t.end_x = e.x().to_vec();
        t.end_s0 = e.state(0).to_vec();
        t.stats_after = counters(stats);
        t.converged = r.is_ok();
        LOG.with(|l| {
            let mut l = l.borrow_mut();
            l.attempts.push(t);
            match r {
                Ok(_) if l.fail > 0 => {
                    l.fail -= 1;
                    Err(NFail::Limit)
                }
                r => r,
            }
        })
    }

    pub(crate) fn out<E: Engine>(e: &E, stats: &RunStats) {
        LOG.with(|l| {
            l.borrow_mut().out = Some((
                e.x().to_vec(),
                e.state(0).to_vec(),
                counters(stats),
                stats.ptran_reorder_retry,
            ))
        });
    }
}

/// The stall exit's (b) message.
fn stall_b(solves: u32, tau: f64) -> String {
    format!(
        "pseudo transient stalled after {solves} steps at {tau:e} s (no smaller change in \
         {PTRAN_STALL_N} steps at steps of at least {PTRAN_STEADY_H} s)"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn envelope_hit_picks_the_largest_ratio() {
        // venv0: ground, two nodes (100 V, behavioral 1e5 V), a branch current (0)
        let venv0 = [100.0, 100.0, 1e5, 0.0];
        let lim = fs_spec::guards::OP_ENV_FACTOR;
        // inside: at the limit, behavioral node far above the plain limit, currents ignored
        assert_eq!(envelope_hit(&[1e9, 1e3, 5e5, 1e9], &venv0), None);
        assert_eq!(envelope_hit(&[0.0, f64::NAN, 0.0, 0.0], &venv0), None);
        let h = envelope_hit(&[0.0, -2e3, 3e6, 0.0], &venv0).unwrap();
        assert_eq!((h.unknown, h.value, h.limit), (2, 3e6, lim * 1e5));
        let h = envelope_hit(&[0.0, -4e3, 3e6, 0.0], &venv0).unwrap();
        assert_eq!((h.unknown, h.value, h.limit), (1, -4e3, lim * 100.0));
    }

    /// Every Newton converges at once: the plain schedule reaches the target in ~10 steps.
    #[test]
    fn gmin_schedule_reaches_target() {
        let mut s = GminSchedule::new(GMIN_START, GMIN_FACTOR, 1e-12);
        let mut n = 0;
        while s.g > s.target {
            assert_eq!(s.success(3), GminNext::Continue);
            n += 1;
        }
        assert!(n <= 12, "{n} steps");
    }

    /// Medium iteration counts (between ITL2/4 and 3 ITL2/4) keep a small factor: a crawl
    /// that only the step bound ends.
    #[test]
    fn gmin_schedule_step_bound() {
        let mut s = GminSchedule::new(GMIN_START, GMIN_FACTOR, 1e-12);
        s.factor = 1.0 + 1e-6;
        let mut last = GminNext::Continue;
        let mut k = 0u32;
        while last == GminNext::Continue {
            last = s.success(ITL2 / 2);
            k += 1;
        }
        assert_eq!(last, GminNext::Bound);
        assert_eq!(k, GMIN_MAX_STEPS);
        // from g = 1e-3 at 1e-6 per step: still far from the target
        assert!(s.g > 0.99e-3, "crawled only to {}", s.g);
        // failures count too
        let mut s = GminSchedule::new(GMIN_START, GMIN_FACTOR, 1e-12);
        s.steps = GMIN_MAX_STEPS - 1;
        assert_eq!(s.failure(), GminNext::Bound);
    }

    /// `op_ptran_rcd` (tests/decks/core) with only the pseudo-transient OP and `fail` forced
    /// failures of the settled-point Newton (`fault`): the fault log and the run's stats.
    fn ptran_fault_run(
        tier: crate::ExecTier,
        fail: u32,
    ) -> (fault::Log, Result<RunStats, SimError>, RunStats) {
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
        fault::LOG.with(|l| {
            *l.borrow_mut() = fault::Log {
                fail,
                ..fault::Log::default()
            }
        });
        let mut sim = crate::Sim::new(&p).unwrap();
        sim.set_lu_tier(crate::LuTier::T1);
        sim.set_op_ptran_only(true);
        let mut w = fs_ir::output::Waveforms::default();
        let r = sim.run_tran(tier, &mut w);
        let st = sim.last_stats().cloned().expect("stats of the run");
        (
            fault::LOG.with(|l| std::mem::take(&mut *l.borrow_mut())),
            r,
            st,
        )
    }

    fn bits(v: &[f64]) -> Vec<u64> {
        v.iter().map(|x| x.to_bits()).collect()
    }

    /// retry, success path: one attempt, no forced reorder, nothing restored or counted.
    #[test]
    fn ptran_retry_success_path_is_one_attempt() {
        let (log, r, st) = ptran_fault_run(crate::ExecTier::T1, 0);
        r.unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(st.op_path, OpPath::PseudoTran);
        assert_eq!(log.attempts.len(), 1, "{log:?}");
        let a = &log.attempts[0];
        assert!(a.converged && !a.reorder_first);
        let (x, s0, c, n) = log.out.expect("returned state");
        assert_eq!(
            (bits(&x), bits(&s0), c, n),
            (bits(&a.end_x), bits(&a.end_s0), a.stats_after, 0)
        );
        assert_eq!(st.ptran_reorder_retry, 0);
    }

    /// retry, first attempt fails: exactly one repeat, from the restored point (unknowns,
    /// states, counters) with a reorder at its first iteration; its result is kept and counted.
    /// Check mode (T0/T1 lockstep) covers the restore of both tiers.
    #[test]
    fn ptran_retry_repeats_once_from_the_restored_point() {
        for tier in [crate::ExecTier::T1, crate::ExecTier::Check] {
            let (log, r, st) = ptran_fault_run(tier, 1);
            r.unwrap_or_else(|e| panic!("{tier:?}: {e}"));
            assert_eq!(st.op_path, OpPath::PseudoTran);
            assert_eq!(log.attempts.len(), 2, "{tier:?}: {log:?}");
            let (a0, a1) = (&log.attempts[0], &log.attempts[1]);
            assert!(a0.converged && !a0.reorder_first);
            assert!(a1.converged && a1.reorder_first);
            assert_eq!(bits(&a1.start_x), bits(&a0.start_x), "{tier:?}");
            assert_eq!(bits(&a1.start_s0), bits(&a0.start_s0), "{tier:?}");
            assert_eq!(
                a1.stats_before, a0.stats_before,
                "{tier:?}: counters put back"
            );
            assert!(
                a1.stats_after.1 > a1.stats_before.1,
                "{tier:?}: the repeat reorders: {a1:?}"
            );
            let (x, s0, c, n) = log.out.expect("returned state");
            assert_eq!(
                (bits(&x), bits(&s0), c, n),
                (bits(&a1.end_x), bits(&a1.end_s0), a1.stats_after, 1)
            );
            assert_eq!(st.ptran_reorder_retry, 1);
        }
    }

    /// retry, both attempts fail: no third attempt; the first attempt's end state
    /// (unknowns, states, counters) is put back, the repeat is counted, and the OP fails as it
    /// did without the repeat.
    #[test]
    fn ptran_retry_failed_twice_restores_the_first_end_state() {
        let (log, _r, st) = ptran_fault_run(crate::ExecTier::T1, 2);
        assert_eq!(log.attempts.len(), 2, "{log:?}");
        let a0 = &log.attempts[0];
        let (x, s0, c, n) = log.out.expect("returned state");
        assert_eq!(
            (bits(&x), bits(&s0), c, n),
            (bits(&a0.end_x), bits(&a0.end_s0), a0.stats_after, 1)
        );
        assert_ne!(st.op_path, OpPath::PseudoTran);
        assert_eq!(st.ptran_reorder_retry, 1);
    }
}

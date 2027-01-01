//! Transient analysis: the step controller with its guards. Shared code
//! it takes every numeric input from the engine, so all tiers step identically.
//! Comments `// 4.2 n` refer to the numbered steps of the design.
//!
//! Decisions fixed here where the design text is silent (FSSPEC-1 base rules, normative as part
//! of FSSPEC-2):
//! - The source step rules (`steprules`: SIN and PWL caps) bound h at step 9 like maxstep; the
//!   PULSE corner rule (step 9a) acts after the breakpoint restart and the step-10 drop, before
//!   the step-11 cut.
//! - Step 9 uses `span = bk[1] - bk[0]` and treats a non-positive span (degenerate table at the
//!   end of the run) as +inf.
//! - G3/G4 forced order 1 applies to whole steps (all attempts of the next N steps).
//! - G6 = LTspice's "Heightened Def Con": steps are
//!   never below `hmin(t) = max(G6_HMIN, G6_HMIN_REL * t)` (1e-18 s, LTspice's minimum step,
//!   and 1e-15 t); there is no other step floor in the step control
//!   (LTspice's LTE and Newton cuts go far below `1e-5*maxstep`). When step control asks for a
//!   step below `hmin(t)` (a Newton failure's `h/8`, or an LTE estimate while `h` is already
//!   `hmin(t)`), a Def Con raise: `h = min(G6_DEFCON_STEP = 1e-9 s,
//!   maxstep, device and source caps, distance to the next breakpoint)`, order 1, and the next
//!   converged point is accepted without the LTE test (like the first point of the run; an
//!   *uncontrolled* point), then the same `h` again under normal control. A Newton failure of
//!   the raise step cuts by 8 as usual and may raise again; raise `n > G6_ESCALATE_AFTER` (25)
//!   of one interval uses `G6_DEFCON_STEP * 2^(n - 25)` (same caps)
//!   The interval (from the first raise
//!   to the first point accepted by the normal rule) is logged LTspice-style. Bounds: more than
//!   `G6_MAX_RAISES` (50) raises in one interval ends the run with "Timestep too small" (LTspice:
//!   50 '+' then "Time step too small"); safety net (no bound on the number of
//!   uncontrolled points): uncontrolled simulated time 50 % of
//!   tstop (`G6_UNCONTROLLED_FRACTION`; a warning above 2 % of the simulated time), one
//!   interval at most 32 maxsteps, a *Def Con stall* (the last 1000 Def Con points advanced the
//!   time by less than 10 x 1e-5 maxstep), Newton iterations per
//!   analysis `max(G6_NW_MIN, G6_NW_PER_POINT x points)`; a crawl
//!   (more than 50,000 normally accepted points in a row below `floor` = max(2 delmin, 1e-5
//!   maxstep), rb's rescue threshold) ends it too, and so does a *noise crawl*:
//!   `G6_NOISE_WINDOWS` (8) windows in a row of `G6_CRAWL_POINTS` normally accepted points, each
//!   with a mean step below `1e-4 maxstep` and at least 5 % LTE rejections, when finishing at
//!   that mean step would take more than `G6_NOISE_PROJ_POINTS` (1e8) further points.
//!   `.options fs_crawl=0` turns both crawl bounds off. A *Newton-limited crawl*
//!   (`G6_CRAWL_NEWTON_FAILS` Newton failures below `floor`, or above it while a crawl is in
//!   progress, within one crawl) is rescued by a
//!   Def Con raise, as a Newton failure at the minimum step is
//!   (`.options fs_ncrawl=0` turns the rescue off).

use fs_dev::api::{Init, Phase, StepCx};
use fs_ir::Method;
use fs_ir::output::{RowFlags, RowSink};
use fs_spec::breakpoints::BreakTable;
use fs_spec::guards as gc;
use fs_spec::{almost_equal_ulps as aeu, defaults, fmax, fmin};

use crate::coeffs::{LteMemo, coefficients};
use crate::engine::{Engine, IterOut};
use crate::g16cut::{G16Act, G16Cut};
use crate::guards::Guards;
use crate::hooks::{AcceptHistory, FailHistory};
use crate::ndiag::Outcome;
use crate::newton::{Cycle, Lever, NFail, newton_v};
use crate::op::op_checked;
use crate::plan::Plan;
use crate::sim::{OpPath, RunStats, SimError};
use crate::spot::SpotSink;
use crate::steprules::StepRules;

/// An open Def Con interval (G6).
struct DefCon {
    start: f64,
    raises: u32,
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

/// G6 Def Con crawl: the WARNING is due when the count first reaches
/// `G6_DC_CRAWL_POINTS` in a run (`warned`: it was already given in this run).
fn crawl_warn_due(count: u32, warned: bool) -> bool {
    !warned && count >= gc::G6_DC_CRAWL_POINTS
}

/// The G6 crawl WARNING line (factual: it also fires on runs that finish correctly). The
/// fuzz harness matches the prefix `WARNING: G6 crawl`; keep it stable.
fn crawl_warning(count: u32, floor: f64, t: f64, h: f64, tstop: f64) -> String {
    format!(
        "WARNING: G6 crawl: {count} consecutive accepted points below the step floor {floor:.3e} s \
         at t = {t:.6e} s (step {h:.3e} s, tstop {tstop:.6e} s); the run may not finish in \
         reasonable time"
    )
}

/// G6 Def Con crawl: one more accepted point below the step floor (a normal point or
/// a Def Con point); updates `g6_crawl_dc_max` and gives the WARNING once.
#[allow(clippy::too_many_arguments)]
fn crawl_dc_count(
    crawl_dc: &mut u32,
    g: &mut crate::sim::GuardStats,
    dccrawl: bool,
    notice: Option<&dyn Fn(&str)>,
    floor: f64,
    t: f64,
    h: f64,
    tstop: f64,
) {
    *crawl_dc = crawl_dc.saturating_add(1);
    g.g6_crawl_dc_max = g.g6_crawl_dc_max.max(u64::from(*crawl_dc));
    if crawl_warn_due(*crawl_dc, g.g6_crawl_dc_t.is_some()) {
        g.g6_crawl_dc_t = Some(t);
        if dccrawl {
            g.g6_crawl_dc_warned = true;
            if let Some(say) = notice {
                say(&crawl_warning(*crawl_dc, floor, t, h, tstop));
            }
        }
    }
}

/// A part of a transient between two save points (transtate.rs); without one the whole run.
#[derive(Clone, Copy)]
pub(crate) struct Seg<'a> {
    /// Its start and end, and the end of the whole run.
    pub from: f64,
    pub to: f64,
    pub end: f64,
    /// Output starts here.
    pub tstart: f64,
    pub maxstep: f64,
    /// The state it goes on from (`None`: the operating point or `uic`).
    pub start: Option<&'a crate::transtate::Loaded>,
    /// The first and the last part of the output.
    pub first: bool,
    pub last: bool,
    /// Keep the state at its end.
    pub save: bool,
    /// It ends at a trigger (`.pop`).
    pub until: Option<crate::pop::Until>,
}

/// What goes in and out of a part of the run beside its rows.
#[derive(Default)]
pub(crate) struct Carry {
    /// The state kept at its end.
    pub state: Option<fs_ir::transtate::TranState>,
    /// `steady jump`: what the stop rule goes on with.
    pub go_on: Option<GoOn>,
    /// It ended for another one.
    pub hop: Option<Hop>,
    /// The state at the trigger.
    pub end: Option<Box<crate::transtate::Loaded>>,
    /// `.heat` with `steady`: the balances so far.
    pub heat: crate::heatround::Rounds,
    /// What it saw of the heated parts, from one save point to the next.
    pub watch: Option<crate::heat::Watch>,
    /// `.fra`, in: run without the step limit from the clock. Out: it has that limit.
    pub no_clock: bool,
    pub clocked: bool,
}

#[derive(Clone)]
pub(crate) enum GoOn {
    /// From a computed state, which is tested first: no rows until it has held.
    Test(Box<crate::steadyjump::Lead>),
    /// From where a jump began that did not hold.
    Back(Box<crate::steady::SteadyRun>),
}

pub(crate) enum Hop {
    /// To a computed state; the state here and the stop rule, to come back to.
    Jump {
        to: Box<crate::transtate::Loaded>,
        lead: Box<crate::steadyjump::Lead>,
        back: Box<crate::transtate::Loaded>,
        rule: Box<crate::steady::SteadyRun>,
    },
    Back,
    /// To the same state with other temperatures (heatround.rs).
    Heat(Box<crate::transtate::Loaded>),
}

/// Where the times of the cards count from.
fn whole_from(p: &Plan) -> f64 {
    p.circuit.tran_start.as_ref().map_or(0.0, |s| s.time)
}

/// The parts of the `.tran` of `p`: two when a state is kept before its end. A run that goes on
/// from a state counts its times from there.
pub(crate) fn segments(p: &Plan) -> Result<Vec<Seg<'static>>, SimError> {
    let ts = p.tran.ok_or(SimError::NoAnalysis("tran"))?;
    let t0 = whole_from(p);
    let end = t0 + ts.tstop;
    let save = p.circuit.tran_save.as_ref();
    if save.is_some_and(|s| s.then.is_some()) {
        return Err(state_err(
            "then= makes several runs of one deck, which this way of running it does not do: run \
             the deck by itself, or use fastspice.settle in Python"
                .into(),
        ));
    }
    // (at 0 it is the state the run starts from)
    let save = save.filter(|s| s.at != Some(0.0) || p.circuit.tran_start.is_none());
    let whole = Seg {
        from: t0,
        to: end,
        end,
        tstart: t0 + ts.tstart,
        maxstep: fs_spec::wave::lt_maxstep(Some(ts.tstop), ts.tmax, p.opts.maxstep),
        start: None,
        first: true,
        last: true,
        save: save.is_some(),
        until: None,
    };
    let Some(at) = save.and_then(|s| s.at).map(|at| t0 + at) else {
        return Ok(vec![whole]);
    };
    if ts.steady != fs_ir::SteadyStop::Off {
        return Err(state_err(
            "a state is kept at a given time or where the circuit has settled, not both".into(),
        ));
    }
    // (inside the run, and not NaN)
    let ends = aeu(at, end, 100);
    if !(at > t0 && (at < end || ends)) {
        return Err(state_err(format!(
            "the time {at} s of the state to be kept lies outside the run"
        )));
    }
    if ends {
        return Ok(vec![whole]);
    }
    let first = Seg {
        to: at,
        last: false,
        ..whole
    };
    let rest = Seg {
        from: at,
        first: false,
        save: false,
        ..whole
    };
    Ok(vec![first, rest])
}

/// Run `.tran` on an engine whose plan has a transient analysis.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run<E: Engine>(
    p: &Plan,
    seg: &Seg<'_>,
    carry: &mut Carry,
    e: &mut E,
    sink: &mut SpotSink<'_>,
    stats: &mut RunStats,
    diag: crate::sim::Diag,
    notice: Option<&dyn Fn(&str)>,
) -> Result<(), SimError> {
    let mut g1_cuts: Option<(u64, crate::sim::G1Cuts)> = None;
    stats.guards.g24_replay = sink.replayed();
    let mut kept: Option<Kept> = None;
    // the work of the parts before this one
    let work = (stats.loads, stats.solves, stats.lu_fallbacks);
    let mut r = run_inner(
        p,
        seg,
        carry,
        e,
        sink,
        stats,
        diag,
        notice,
        &mut g1_cuts,
        &mut kept,
    );
    // The run was complete before the checks of its settled result; what happened in them
    // is not part of it (a mismatch of the tiers is an error of the program anywhere)
    if let Some(k) = kept {
        *stats = *k.stats;
        match (&r, &mut stats.steady) {
            (Ok(()), _) | (Err(SimError::Mismatch(_)), _) | (_, None) => {}
            (Err(e), Some(s)) => s.checks.push(format!(
                "NOTICE: lt:tran:steady: a check whether the time step or the default inductor \
                 damping changes the settled result ended early ({e}); in doubt run again with \
                 half the maximum time step or with .options fs_lrpar=0 and compare"
            )),
        }
        if !matches!(r, Err(SimError::Mismatch(_))) {
            r = Ok(());
        }
        return r.and_then(|()| crate::sim::run_declined(stats));
    }
    // A step-failure stop names the G1 cuts since the last accepted point (message only)
    if let Err(SimError::TimestepTooSmall { g1, .. } | SimError::RescueBudget { g1, .. }) = &mut r {
        *g1 = g1_cuts.and_then(|(pts, c)| (pts == stats.points).then_some(c));
    }
    (stats.loads, stats.solves, stats.lu_fallbacks) = e.work();
    stats.loads += work.0;
    stats.solves += work.1;
    stats.lu_fallbacks += work.2;
    (stats.lu_branch_moved, stats.lu_branch_risk) = e.lu_branch();
    let mut found = Vec::new();
    e.diagnostics(&mut found);
    for d in found {
        // (one line for all parts of a run)
        match (stats.diagnostics.iter_mut()).find(|o| (o.inst, o.key) == (d.inst, d.key)) {
            Some(o) if seg.start.is_some() => o.count += d.count,
            _ => stats.diagnostics.push(d),
        }
    }
    // A device diagnostic that declines the run (after a complete analysis)
    let r = r.and_then(|()| crate::sim::run_declined(stats));
    // partial statistics of a failed run (`Sim::last_stats`): the failure time
    match &r {
        Err(SimError::TimestepTooSmall { t, .. })
        | Err(SimError::RescueBudget { t, .. })
        | Err(SimError::Diverged { t, .. }) => {
            stats.final_time = *t;
        }
        _ => {}
    }
    r
}

#[allow(clippy::too_many_arguments)]
fn run_inner<E: Engine>(
    p: &Plan,
    seg: &Seg<'_>,
    carry: &mut Carry,
    e: &mut E,
    sink: &mut SpotSink<'_>,
    stats: &mut RunStats,
    diag: crate::sim::Diag,
    notice: Option<&dyn Fn(&str)>,
    g1_cuts: &mut Option<(u64, crate::sim::G1Cuts)>,
    kept: &mut Option<Kept>,
) -> Result<(), SimError> {
    let mut notice = notice;
    let ts = p.tran.ok_or(SimError::NoAnalysis("tran"))?;
    let o = p.opts;
    let t0 = seg.from;
    let mut until = seg.until;
    let mut tstop = seg.to;
    let (failed0, iter0) = (stats.newton_failures, stats.iterations);
    // (an open Def Con interval ends with a part of the run)
    stats.guards.g6_gmin_boost = 0.0;
    let free0 = stats.guards.g6_uncontrolled_time;
    // The steps are this part of the usual ones (1 but for the check with half steps)
    let mut part = 1.0f64;
    // the iterations a check may take
    let mut check_end = u64::MAX;
    // 4.2 16 crossing cut: asked per converged point only on decks with an instance that can ask
    // (fixed per run, Tier-L M4)
    let xcut_on = o.xcut && e.xcut_possible();
    // 4.2 16 crossing-cut prediction (`.options fs_xpred`, predicted form):
    // after each accepted point a group whose crossing cut fired bounds the next step
    // (`Group::xpred_step`), so the candidate is not solved only to be cut
    // (only where some group can predict, fixed per run)
    let xpred_on = xcut_on && o.xpred && e.xpred_possible();
    // 4.2 16 driven-switch cut: only on decks where an A-device output controls a hard
    // switch (fixed per run)
    let xdrv_on = o.xdrv && e.xdrv_possible();
    // 4.2 16 B-source trip cut: only on decks with a B V=/I= or E/G VALUE= source
    // (fixed per run); a step at or below the smallest `tripdt` never cuts (asked per point
    // only of longer steps: the rule costs one comparison per point otherwise)
    let btrip_dt = e.btrip_mindt();
    let btrip_on = o.btrip && btrip_dt < f64::INFINITY;
    // armed until a driven-switch cut fires; re-armed when its flip is accepted
    let mut xd_armed = true;
    // free hard switches (4.2 13 no carry, `fs_xhard=2`; 4.2 16 cut, `fs_xhard=1`): only
    // on decks with a hard switch no A-device output controls (fixed per run; marks them)
    let xhard_on = o.xhard != 0 && e.xhard_possible();
    // armed until a free hard-switch cut fires; re-armed when its flip is accepted
    let mut xh_armed = true;

    // 4.2 1-3: the smaller of Tmax and `.options maxstep` (probes
    // step/pulse_tmax_opt, pulse_opt_tmax, pulse_opt_only), else tstop/1024
    let maxstep = seg.maxstep;
    let delmin = 1e-11 * maxstep;
    let minbreak = 10.0 * delmin;
    // 4.2 16 switch-crossing location (`.options fs_swloc`): only
    // with free hard switches and the no-carry latch (`fs_xhard=2`: a retry decides the
    // crossing from the accepted state, so the step that ends before it stays off). The jump
    // step past the located crossing is at most `maxstep * 10^-fs_swlocj` (`SlScale`).
    let swloc_on = o.swloc && xhard_on && o.xhard == 2;
    let swloc_hj = maxstep * SWLOC_JUMP_REL[usize::from(o.swlocj.clamp(1, 9)) - 1];
    stats.guards.sw_hj = if swloc_on { swloc_hj } else { 0.0 };
    // armed until a located retry fires; re-armed when a flip is accepted, or when the jump step
    // ended without one
    let mut sl_armed = true;
    // The locations since the last accepted flip (or since a stretch of `maxstep` past
    // the window without one), at most `sl_max`; of these, the ones from the current accepted
    // point `sl_at` (their retries all held the flip), and the last of them (step, fraction)
    let sl_max = swloc_loc_max(o.swlocj);
    let (mut sl_n, mut sl_k, mut sl_at) = (0u32, 0u32, None::<u64>);
    let (mut sl_last, mut sl_end) = ((0.0f64, 0.0f64), 0.0f64);
    // A bisected retry does not pend its crossing (the next step locates it again)
    let mut sl_bisect = false;
    // The end of the last located attempt that converged from a new accepted point, and
    // the Newton failures since the first location of this flip (`SWLOC_NF_MAX`)
    let (mut sl_to, mut sl_nf) = (0.0f64, 0u32);
    // This attempt is the step a location gave way to
    let mut sl_yield = false;
    // the located crossing time the next steps must cross with a jump step
    let mut sl_pending: Option<f64> = None;
    // this point's step was planned as the jump step across a located crossing
    let mut sl_jump: bool;
    // (`fs_swloc`): the crossing of the planned jump step (valid while `sl_jump`) and
    // the re-pends of this flip's crossing
    let (mut sl_tc, mut sl_rj) = (0.0f64, 0u32);
    // step fraction of the located crossing (set with a firing, read by its retry)
    let mut sl_frac = 1.0;
    // the firing retries to end before the crossing (else: the retry is the jump step)
    let mut sl_before = true;
    // one bit per accepted point of the last 64: a jump step across a located crossing
    let mut sl_hist: u64 = 0;
    // The end of the floor window of a located crossing (the crossing + `sl.hj`),
    // from its location on; the step-error tests do not cut a step there below `sl.hf`
    let mut sl_win: Option<f64> = None;
    // 4.2 16 behavioral jump location (`.options fs_bloc`): only with a comparison of a
    // behavioral source to locate. `bl_c0`: the decisions' crossing values at the accepted
    // point; `bl_br`: the bracket of the current jump (`BLOC_BRACKET_REL` of the step it was
    // first located in); `bl_n`: its locations; `bl_tc`: the crossing the next step ends just
    // past; `bl_end`: the end of the step it was first located in; `bl_hist`: one bit per
    // accepted point of the last 64, a step planned across a located jump.
    // `bl_gates`: with `fs_bloc=2` the input crossings of the gates too; `bl_cm`: the crossing
    // values one accepted point before `bl_c0`.
    let bl_gates: &[[u32; 2]] = if o.bloc == 2 { &p.dec_gate } else { &[] };
    let bl_rel = if o.bloc == 2 {
        crate::plan::BLOC_BRACKET_REL_GATES
    } else {
        BLOC_BRACKET_REL
    };
    let bloc_on = o.bloc > 0 && !(p.dec_loc.is_empty() && bl_gates.is_empty());
    let mut bl_c0 = vec![0.0f64; if bloc_on { p.n_decisions } else { 0 }];
    let mut bl_cm = bl_c0.clone();
    let mut rounds = Rounds::default();
    let (mut bl_br, mut bl_n, mut bl_end, mut bl_hist) = (0.0f64, 0u32, 0.0f64, 0u64);
    let mut bl_tc: Option<f64> = None;
    // Narrow smooth edges of behavioral sources, on the same path (`.options fs_bedge`;
    // off: only counted, for the warning). `edges`: those of the candidate; `bl_edge`: the
    // located place is one, its steps are at most `bl_cap`; `bl_b0`: the bracket of a jump
    let edge_on = e.edge_arm();
    let mut edges = Vec::new();
    let (mut bl_edge, mut bl_cap, mut bl_b0) = (false, f64::INFINITY, 0.0f64);
    // Retries of the first step for a jump or a flip in it (at most `BLOC_MAX`)
    let mut bl_first = 0u32;
    // G24: floor points accepted against a step-error test in a row up to the last
    // accepted point (at most `G24_MAX_RUN`: a floor attempt that a step-error test rejects
    // after that many is controlled as before, so the floor never crawls)
    let mut g24_run: u32 = 0;
    // G23: no step above this is tested (`g12_stop_step` grows with t; twice tstop covers the
    // rounding of the last point); negative with G23 off
    let g23_hmax = if o.g23 {
        g12_stop_step(2.0 * tstop)
    } else {
        -1.0
    };
    // G24 is armed only by a G23 reject (the solve was not resolved at a round-off-scale step)
    // and disarmed by the next normally accepted point (one without the G24 exemption) or Def
    // Con point: steps of runs without such a reject (LTspice's start and corner steps far
    // below the floor) are not touched
    let mut g24_armed = false;
    // the accepted-point count at the last G24 floor retry: one retry per accepted point (a
    // G23 reject before the next accepted point goes to the Def Con raise, so retries cannot
    // cycle without progress)
    let mut g24_retry_at: Option<u64> = None;
    // the step lengths of the current flip's location (set by its first location)
    let mut sl = SlScale::new(swloc_hj, f64::INFINITY);
    // `floor`: no longer a step limit (G6 / Def Con); it scales the
    // breakpoint-restart guard, the G2 retry, where G9 looks for Newton 2-cycles and the G6
    // crawl bound
    let floor = fmax(2.0 * delmin, 1e-5 * maxstep);
    let floor_eps = floor * 1.000001;
    // the breakpoint before the current one
    let mut bk_prev = f64::NEG_INFINITY;
    // G6: LTspice's minimum step, never below G6_HMIN_REL * t (guard: at t = 0.05 a step of
    // 1e-18 s does not advance t at all; 1e-15 * t is ~4.5 ulps of t)
    let hmin_at = |t: f64| fmax(gc::G6_HMIN, gc::G6_HMIN_REL * t);
    // a breakpoint closer than the minimum step cannot be landed on: it counts as reached
    // (steps 9 and 10; with G6 = Def Con)
    let bk_tol_at = |t: f64| fmax(minbreak, hmin_at(t));
    // PULSE corner rule tolerance (4.2 step 9a): LTspice's absolute 1e-12 s, never below minbreak
    let ptol = fmax(defaults::PULSE_CORNER_TOL.value, minbreak);
    // 4.2 9b: the step grid of a circuit whose matrix depends only on the step
    let dtq = DtQuant::new(p, maxstep, floor);
    let dtq = dtq.as_ref();
    // G6: simulated time the rescue may accept without error control in this analysis
    let uncontrolled_budget = gc::G6_UNCONTROLLED_FRACTION * (tstop - t0);
    // unchecked-step counters: denominators (reporting only)
    stats.unchecked.src_scale = p.src_scale;
    stats.unchecked.tstop = tstop;
    stats.unchecked.maxstep = maxstep;
    let method = o.method;
    let maxiter = if o.itl4 > 100 { o.itl4 } else { 100 };
    // diagnostic step control (`Sim::set_fast_diag`, NOT a spec; the `xtask fsref` reference
    // path): the LTE alone decides (bit 1), no source step rules (bit 2)
    let lte_only = diag.fast_diag & 1 != 0;
    let no_src_rules = diag.fast_diag & 2 != 0;
    // large-step node-voltage cuts spent on the point being attempted (`fs_vgrow`)
    let mut vg_cuts = 0u32;
    // consecutive accepted large steps whose node-voltage error was far below tolerance
    // (`fs_vgrow`'s quiet stretch)
    let mut vg_quiet = 0u32;
    // a cut fired and no quiet checked point was accepted since (the excursion stays armed)
    let mut vg_latch = false;
    let trtol = o.trtol;
    // the band-acceptance voltage guard (`Opts::band_vtol`) shares the history; only
    // where the band exists (not under `accept09`)
    let band_vtol = if o.accept09 { 0.0 } else { o.band_vtol };
    // its rejections at the point being attempted (`band_vn`; reset when `points` moves)
    let mut band_vlast = u64::MAX;
    let mut band_vn = 0u32;
    // G3 band vetoes at the point being attempted (`g3_vn`; reset when `points` moves)
    let mut g3_vlast = u64::MAX;
    let mut g3_vn = 0u32;
    // `fs_vgrow`'s node flags per `VLte` column (`vgrow_free`); no checked node: the check never
    // runs (and VLte is not kept for it)
    let vg_free = if o.vgrow > 0.0 {
        let (f, dl) = vgrow_free(p);
        stats.guards.vgrow_dlnodes += dl;
        f
    } else {
        Vec::new()
    };
    let vg_on = vg_free.iter().any(|&f| f & VG_FREE != 0);
    let mut vl = (band_vtol > 0.0 || vg_on).then(|| VLte::new(p));

    // 4.2 4
    let mut bt = BreakTable::new(tstop, minbreak, 256 + 16 * p.groups.len());
    let mut sc = StepCx {
        // diagnostic bit 8 (the `xtask fsref` reference path): the T-line wave LTE
        run: fs_dev::api::RunCx {
            wave_lte: diag.fast_diag & 8 != 0,
            tstop: seg.end,
            ..p.run
        },
        t: t0,
        h: 0.0,
        order: 1,
        method,
        ag: [0.0; 7],
        delta_old: [maxstep; 7],
        minbreak,
        src_fact: 1.0,
        src_lt: false,
    };
    // the devices' `max_step` counts below this only
    debug_assert!(sc.out_of_reach() > maxstep);
    // tstart > 0 is a breakpoint: LTspice restarts the step there (probe core/tstart) and the
    // first output row lies on it
    bt.start_at(t0);
    if seg.tstart > t0 {
        bt.set(t0, seg.tstart);
    }
    let mut out = OutCx {
        tstart: seg.tstart,
        delmin,
        minbreak,
        started: seg.tstart <= t0,
        g12_stop: o.g12_stop,
        sw_edge: false,
        steady: None,
        muted: false,
        xhbe: if xhard_on && o.xhbe && !p.inds.br.is_empty() {
            let sw = e.xhard_states();
            (!sw.is_empty()).then(|| {
                Box::new(Xhbe {
                    br: p.inds.br.clone(),
                    sw,
                    abstol: o.abstol,
                })
            })
        } else {
            None
        },
        bias: crate::bias::due(p, whole_from(p), t0),
        heat: crate::heat::Watch::new(p, carry.heat.rounds())?,
    };
    let mut cyc = Cycle::new(p.n_unk, p.n_decisions);
    cyc.g7_off = diag.g7_off;
    // (a saved state: no operating point has ordered the matrix)
    cyc.reorder_first = seg.start.is_some();
    cyc.ptran_only = diag.ptran_only;
    if let Some(n) = diag.ptran_max_steps {
        cyc.ptran_max_steps = cyc.ptran_max_steps.min(n);
    }
    cyc.src0_only = diag.src0_only;
    if let Some(n) = diag.src0_max_steps {
        cyc.src0_max_steps = cyc.src0_max_steps.min(n);
    }
    cyc.g9_off = diag.g9_off;
    cyc.g22_off = diag.g22_off;
    cyc.ncut_on = o.ncut;
    cyc.itl_w = o.itl_w;
    let mut storm = Storm::default();
    // fs_itlrej: a converged long full-limit attempt waits for its accept decision; holds the
    // point count before it (the outcome is "failed" when no point was accepted)
    let mut storm_pending: Option<u64> = None;

    // fs_itl: the last attempt was cut by the soft limit (its retry keeps the full limit)
    let mut last_cut = false;
    // fs_itlb: soft-limit cuts in a row ending at this attempt
    let mut cut_chain = 0u32;
    let mut g16c = G16Cut::new(o.g16cut);
    // the latched memories of the last accepted point, saved before a retry overwrites them
    let mut g16_latch: Vec<f64> = Vec::new();
    // fs_nfcap (study): the step ceiling after a Newton failure and the
    // accepted points it still holds for
    let mut nf_cap: Option<(f64, u32)> = None;
    // fs_nfcapw: accepted points at the last Newton failure
    let mut nf_last: Option<u64> = None;
    let mut guards = Guards::new(p);
    guards.set_g3_units(o.g3units);
    guards.set_g3_gear(method == Method::Gear);
    if diag.fs2_ablation & 32 != 0 {
        // diagnostics only (not a spec option): no G4 at all (no restart, no G5 event)
        guards.disable_g4();
    }
    // diagnostics only: bit 64 = G4 flips never restart at order 1 (G5 event
    // kept); bit 128 = G4 flips are no G5 event (restart kept)
    guards.g4_no_restart = diag.fs2_ablation & 64 != 0;
    let g4_no_event = diag.fs2_ablation & 128 != 0;
    // diagnostics only (`Sim::set_g4_extra`): bit 1 = the decisions of behavioral
    // sources (instances named B*/E*/G*) count as G5 events, bit 2 = they restart at order 1
    if diag.g4_extra != 0 {
        let behav: Vec<bool> = p
            .decision_names()
            .iter()
            .map(|n| {
                let last = n.rsplit('.').next().unwrap_or("");
                matches!(last.chars().next(), Some('b' | 'B' | 'e' | 'E' | 'g' | 'G'))
            })
            .collect();
        if diag.g4_extra & 1 != 0 {
            guards.ev_extra = behav.clone();
        }
        if diag.g4_extra & 2 != 0 {
            guards.rst_extra = behav;
        }
    }
    guards.set_g18_quiet(o.ghost_q);
    guards.set_valt_tol(o.reltol, o.vntol);
    guards.valt_on = !diag.stats_off;
    if !o.ghost_b {
        guards.clear_g18_sync();
    }
    if o.ghost_j {
        guards.set_g18_junctions(p, &mut stats.guards);
    }
    if o.g4_rate > 0 {
        guards.set_g4_rate(o.g4_rate, o.g4_probe);
        if !o.g4_probe_b {
            guards.set_g4_noprobe(&p.dec_behav);
        }
        guards.set_g4_knee(&p.dec_knee, !o.g4_probe_k);
    }
    // (output only): switch-fed capacitance-free node groups and their switches' decisions
    {
        let f = crate::swpeak::switch_fed_free(&p.circuit);
        if !f.switches.is_empty() {
            let dec: Vec<u32> = (0..p.dec_inst.len() as u32)
                .filter(|&d| f.switches.binary_search(&p.dec_inst[d as usize]).is_ok())
                .collect();
            guards.set_sw_decisions(dec);
            stats.guards.sw_free = f
                .nodes
                .iter()
                .map(|&(u, a)| (p.circuit.unknowns[u as usize].name.to_string(), a))
                .collect();
        }
    }
    // (output only): the on/off crossing decisions of the hard S/W switches (the
    // switch-spike notice of the output stage)
    {
        let dec: Vec<u32> = (0..p.dec_inst.len() as u32)
            .filter(|&d| {
                !p.g4_mask[d as usize]
                    && crate::swpeak::is_switch(
                        p.circuit.instances[p.dec_inst[d as usize] as usize].kind,
                    )
            })
            .collect();
        if !dec.is_empty() {
            // the switches whose closure is a capacitive spike, counted when the location is
            // off (the run-level notice of the output stage)
            if !swloc_on {
                let cap = crate::swpeak::switch_cap_loops(&p.circuit);
                let dc: Vec<u32> = dec
                    .iter()
                    .copied()
                    .filter(|&d| cap.binary_search(&p.dec_inst[d as usize]).is_ok())
                    .collect();
                if !dc.is_empty() {
                    guards.set_swc_decisions(dc);
                }
            }
            guards.set_swh_decisions(dec);
        }
    }
    let mut row = vec![0.0; p.saves.len()];
    // the last accepted solution is `hist.x_n` (pushed at the OP and at every accepted point)
    // FSSPEC-2 hooks, maintained in FSSPEC-1
    let mut hist = AcceptHistory::new(p.n_unk);
    let mut fails = FailHistory::default();
    // FSSPEC-2: S1 iteration-1 acceptance with COOL, S2 predictor, S3 ELTE
    let fs2 = p.spec == fs_spec::SpecVersion::Fs2;
    // S3 self-check: the aborting estimate of the last ELTE abort (until the next converged
    // attempt) and the end of an ELTE cool-off (accepted-point count)
    let mut elte_pending: Option<f64> = None;
    let mut elte_off_until: u64 = 0;

    // 4.2 5
    // when every OP method fails, LTspice logs "Trouble finding
    // operating point....skipping operating point for Transient analysis." and runs the
    // transient anyway. Its start state (public probes): the `.ic`
    // node values dropped, C `ic=` held, every other C/L at ~0 (a solved point of a tiny
    // implicit step from the zero state). Closest documented form: the `uic` start without the
    // `.ic` node values (5a, parity backlog: the t = 0 row and first step differ).
    let mut skipped = false;
    if let Some(st) = seg.start {
        load_state(e, st, &mut sc, o.gshunt, maxstep)?;
    } else if !ts.uic {
        e.s2(Phase::TranOp).map_err(SimError::Internal)?;
        let r = if crate::inspect::holds(&p.circuit, true) {
            crate::op::inspection(e, &sc, p.opts.gshunt)
        } else {
            op_checked(e, &sc, Phase::TranOp, stats, &mut cyc)
        };
        match r {
            Ok(path) => {
                stats.op_path = path;
                // G-OPPIN: read-only look at the OP solution
                stats.oppin = crate::oppin::detect(&p.circuit, e.x(), o.abstol);
                crate::bias::at_op(p, e.x(), stats);
                crate::heat::balance(p, e, &sc, Phase::TranOp, stats, None)?;
            }
            Err(err) if !p.circuit.heats.is_empty() => return Err(crate::heat::why(p, err, true)),
            Err(SimError::OpFailed { reason }) => {
                skipped = true;
                stats.op_skipped += 1;
                stats.op_skip_reason = Some(reason);
                // fresh group histories, as a `uic` start (a transient keeps them only after
                // its own transient OP)
                e.s2(Phase::DcOp).map_err(SimError::Internal)?;
                // and no output of the failed methods' last load
                e.forget_loads();
            }
            Err(err) => return Err(err),
        }
    }
    let start_uic = seg.start.is_none() && (ts.uic || skipped);
    // the devices' view of the transient (`RunCx::uic`): a skipped OP starts it as `uic` does
    // (BSIM4's `uic` initialization load at the t = 0 accept)
    sc.run.uic = start_uic;
    if start_uic {
        e.s2(Phase::Tran).map_err(SimError::Internal)?;
        let mut x_ic = vec![0.0; p.n_unk];
        if ts.uic {
            for h in &p.circuit.heats {
                h.cold.iter().for_each(|&n| x_ic[n as usize] = h.amb);
            }
            // A capacitor's Rser/Lser chain nodes follow its first terminal's `.ic`
            for &(u, v) in p.circuit.ic_implied.iter().chain(&p.circuit.ic) {
                if u != 0 {
                    x_ic[u as usize] = v;
                }
            }
        }
        // inductor `ic=` sets its branch current (device IC wins over .ic)
        for (k, &ic) in p.inds.ic.iter().enumerate() {
            if !ic.is_nan() {
                x_ic[p.inds.br[k] as usize] = ic;
            }
        }
        e.zero();
        e.set_x(&x_ic);
        stats.op_path = if skipped {
            OpPath::Skipped
        } else {
            OpPath::Uic
        };
    }
    // the OP point: accept -> commit -> max_step -> breakpoints; then S1 = S0 (below). The
    // linear C/L states are (re)initialized after `accept` (whose linear update would overwrite
    // the `uic` IC charges with C*v).
    // (a saved state holds what an accepted point leaves behind)
    if seg.start.is_none() {
        e.accept(&sc);
        e.lin_init(start_uic);
        e.commit_point(&sc);
    }
    let mut h_dev = e.max_step(&sc);
    let delay = e.longest_delay();
    if xpred_on {
        h_dev = fmin(h_dev, e.xpred_step(&sc));
    }
    // the transient's start counts as a breakpoint landing (sources start there)
    e.breakpoints(&sc, &mut bt, true);
    if !start_uic && seg.start.is_none() {
        // the transient phase: CONST cells may differ from the transient OP's (IC holds)
        e.s2(Phase::Tran).map_err(SimError::Internal)?;
    }
    if let Some(m) = e.take_mismatch() {
        return Err(SimError::Mismatch(m));
    }

    // 4.2 6-7
    let mut ord: u32 = 1;
    let mut delta_old = [maxstep; 7];
    if let Some(l) = seg.start {
        // (the excess phase of a transistor goes on from the slope at the save point)
        delta_old[0] = l.step;
    }
    // the step's LTE constants, built once per distinct input (order 2 for the order test)
    let (mut lte_memo, mut lte_memo2) = (LteMemo::default(), LteMemo::default());
    let mut h = fmin((tstop - t0) / 100.0, maxstep) / 10.0;
    // LTspice's first step after an explicit `uic` start (F2)
    // (after a save point too: a part that was changed there makes a jump, and the first step has no
    // error test)
    let uic_first = seg.start.is_some() || ts.uic && o.uic_first;
    let uic_h0 = fmin(
        defaults::FIRST_STEP_FACTOR.value * maxstep,
        defaults::FIRST_STEP_MAX.value,
    );
    // A `.ic`/`ic=` hold released by the first step (no `uic`): the first step may be
    // retried once at the `uic` start's step
    let mut ic_retry = !start_uic && seg.start.is_none() && o.uic_first && has_released_ic(p);
    let mut save_delta = (tstop - t0) / 50.0;
    // source step rules (SIN and PWL caps, PULSE corners)
    let mut rules = StepRules::new(p, floor);
    if carry.no_clock {
        rules.forget_clock();
    }
    carry.clocked = rules.clocked();
    let rules = rules;
    let src_cap = |t: f64| {
        if no_src_rules {
            f64::INFINITY
        } else {
            rules.cap(t)
        }
    };
    e.copy_state(0, 1);
    let mut firsttime = true;
    let mut t = t0;
    let mut defcon: Option<DefCon> = None;
    // fs_g6hold: further normally accepted points that keep the Def Con
    // gmin after its interval closed (0 unless `fs_g6hold` > 1)
    let mut g6_hold: u32 = 0;
    // G6 "Def Con stall": ring of the times of the last
    // G6_STALL_WINDOW Def Con points (allocated at the first one) and their count
    let mut stall_ring: Vec<f64> = Vec::new();
    let mut stall_n: usize = 0;
    let stall_min = gc::G6_STALL_FLOORS * gc::G6_STALL_FLOOR_REL * maxstep;
    // the next converged attempt is a Def Con point: accepted without the LTE test
    let mut defcon_free = false;
    // The current Def Con raise's gmin level is above `fs_g6gminlevel` (its point must
    // pass the G6 law check)
    let mut dc_above_cap = false;
    // G6 crawl bound: normally accepted points in a row with a step below `floor`
    let mut crawl: u32 = 0;
    // G6 Newton-limited crawl: Newton failures below the floor, or at any step while `crawl > 0`,
    // in the current crawl (`G6_CRAWL_NEWTON_FAILS`)
    let mut crawl_nf: u32 = 0;
    // the same for a crawl whose accepted points land on the floor or a little above it
    let mut crawl_af = FloorCrawl::default();
    // G6 Def Con crawl: below-floor normal points; the first normal point after a Def
    // Con point (`after_dc`) neither counts nor resets it
    let (mut crawl_dc, mut after_dc) = (0u32, false);
    // G24 crawl bound: normally accepted points in a row below `floor`, as `crawl` but
    // counted whether or not the G6 crawl guard is on; no G24 retry from `G24_CRAWL_POINTS` on
    let mut g24_crawl: u32 = 0;
    // G6 noise crawl: the current window of normally accepted points (start
    // time, points, LTE rejections at its start) and the slow windows in a row
    let (mut win_t0, mut win_pts, mut win_rej0, mut slow) = (t0, 0u32, stats.rejected_lte, 0u32);
    // statistics only: points of the window below G6_NOISE_MEAN_REL maxstep and the
    // median-rule slow windows in a row
    // median-rule slow windows in a row, and the start of the first of them (NOTICE)
    let (mut win_small, mut slow_med, mut med_t0) = (0u32, 0u32, t0);
    let mut points: u64 = 0;
    // G6 Newton-work bound: the iterations of this analysis start here (OP excluded)
    let it_an0 = stats.iterations;
    guards.set_bits(e.decisions());
    if seg.start.is_some_and(|l| !l.moved.is_empty()) {
        // coils that meet at a node do not fit together after a change of one of them
        guards.force_be = crate::pop::SETTLE;
    }
    // An operating point found by inspection loaded no source, so its decisions are not
    // known; the location in the first step needs them (a `uic` start has none: its t = 0 row
    // is no solution of the circuit)
    let bl_start = (bloc_on && seg.start.is_none() && matches!(stats.op_path, OpPath::Inspection))
        .then(|| e.start_decisions());
    hist.push(t0, e.x());
    guards.note_vmax(e.x());
    if let Some(v) = vl.as_mut() {
        v.push(t0, &hist);
    }
    // fs_ldreuse: the accepted-point count seen by the previous attempt
    let mut acc_seen = hist.count;
    // fs_rpred (study): the last converged-but-LTE/G5-rejected solution and its
    // step; `rej_h` is taken by the next attempt (set only by such a rejection)
    let mut x_rej = vec![0.0; if o.rpred != 0 { e.x().len() } else { 0 }];
    let mut rej_h: Option<f64> = None;
    // `.tran ... steady`: the stop rule sees every accepted point
    out.steady = crate::steady::SteadyRun::new(
        p, t0, tstop, seg.tstart, maxstep, minbreak, delay, &hist.x_n,
    )
    .map(Box::new);
    match carry.go_on.take() {
        Some(GoOn::Back(s)) => out.steady = Some(s),
        Some(GoOn::Test(l)) => {
            out.muted = true;
            if let Some(s) = &mut out.steady {
                s.lead = Some(Ok(l));
            }
        }
        None => {}
    }
    if seg.first {
        sink.begin("tran", &p.columns);
        sink.meta(&p.meta);
    }
    if seg.first && seg.tstart <= t0 {
        if start_uic {
            // LTspice writes no solution at t = 0 under `uic` (the .ic values appear from the
            // next row on): the zero vector with the V sources' values (probes q3 u*_uic,
            // an_op_tran_ic)
            e.output_uic_row(&mut row);
        } else {
            e.output(&mut row);
        }
        sink.row_flags(
            t0,
            &row,
            RowFlags {
                breakpoint: true,
                ..Default::default()
            },
        );
        stats.rows += 1;
    }

    if let Some(w) = &mut out.heat {
        match carry.watch.take() {
            Some(before) => *w = before,
            None => {
                w.cold = start_uic;
                w.point(p, t0, e.x(), true)?;
            }
        }
    }

    'outer: loop {
        // 4.2 8 (the accept work of the point at t was done before jumping here)
        if t > bt.first() {
            bt.clear_first();
        }
        if let Some(f) = (until.as_mut()).and_then(|u| u.passed(&hist.x_n, points == 0)) {
            let end = e.tran_between(t, delta_old[0], &hist.x_nm1, f);
            carry.end = Some(Box::new(end.map_err(state_err)?));
            break;
        }
        if let Some(s) = out.steady.as_deref_mut()
            && s.lead.is_some()
        {
            use crate::steadyjump::Ask;
            let state = |f| e.tran_between(t, delta_old[0], &hist.x_nm1, f);
            match s.ask(p, hist.t_nm1, state) {
                Ask::Nothing => {}
                Ask::Good => {
                    // the rows before the jump belong to another stretch of time
                    s.keep_from(t);
                    sink.restart();
                    stats.rows = 0;
                    (out.muted, out.started) = (false, true);
                }
                Ask::Back => {
                    carry.hop = Some(Hop::Back);
                    break;
                }
                Ask::Jump(to, lead) => {
                    let back = state(1.0).map_err(state_err)?;
                    if let Some(rule) = out.steady.take() {
                        let back = Box::new(back);
                        carry.hop = Some(Hop::Jump {
                            to,
                            lead,
                            back,
                            rule,
                        });
                    }
                    break;
                }
            }
        }
        if let (Some(s), Some(w)) = (&out.steady, &mut out.heat)
            && (s.stopped() || w.due(s.looking()))
        {
            let done = s.stopped();
            let mut to = e
                .tran_between(t, delta_old[0], &hist.x_nm1, 1.0)
                .map_err(state_err)?;
            if w.round(p, &mut carry.heat, &mut to.x, done)? && t < tstop {
                crate::transtate::renew(p, &mut to);
                carry.hop = Some(Hop::Heat(Box::new(to)));
                break;
            }
            if done {
                w.report(p, &carry.heat, &mut stats.notes);
                out.heat = None;
            }
        }
        if out.steady.as_ref().is_some_and(|s| s.stopped()) {
            if seg.save && kept.is_none() {
                carry.state = Some(e.tran_state(t, delta_old[0]).map_err(state_err)?);
            }
            // The run is complete; checks of its result may follow
            match next_check(p, e, &mut out, stats, kept, sink, t, &defcon) {
                Some((what, end)) => {
                    notice = None;
                    // a second check keeps the change of the first: it compares with its end
                    match what {
                        crate::steadycheck::What::HalfStep => part = 0.5,
                        crate::steadycheck::What::NoDamping => e.drop_damping(),
                    }
                    if end >= tstop {
                        // the final time is past the end of the check
                        tstop = end + maxstep;
                        bt.extend(tstop);
                    }
                    bt.set(t, end);
                    // a check costs what its periods cost in the run, twice that with half the
                    // steps: more than CHECK_WORK times it is another circuit
                    let per = (stats.iterations - iter0) as f64 / (t - t0);
                    check_end = stats.iterations + (CHECK_WORK * per * (end - t)) as u64;
                }
                None => break,
            }
        }
        if aeu(t, tstop, 100) || t >= tstop {
            break;
        }
        if stats.iterations > check_end {
            if let Some(s) = out.steady.as_deref_mut() {
                s.fail_check("it took too many steps");
            }
            break;
        }
        // 4.2 9 (devices' max_step bound and the source step rules apply with maxstep; the
        // SIN cap is a, the PWL cap)
        // step trace (diagnostics): what limited the planned step
        let mut lim: u8 = 0;
        for (k, cap) in [(1u8, maxstep), (2, h_dev), (3, src_cap(t))] {
            let cap = part * cap;
            if cap < h {
                lim = k;
            }
            h = fmin(h, cap);
        }
        // 4.2 16 `fs_bloc`: the crossing values of the accepted point; the step across a located
        // jump ends half a bracket past it
        if bloc_on {
            std::mem::swap(&mut bl_cm, &mut bl_c0);
            match &bl_start {
                Some((_, c)) if points == 0 => bl_c0.copy_from_slice(c),
                _ => bl_c0.copy_from_slice(e.dec_cross()),
            }
            if points > 1 && p.gate_delay > 0.0 && rounds.at(p, bl_gates, t, [&bl_cm, &bl_c0])? {
                h = fmax(fmin(h, p.gate_delay), hmin_at(t));
                lim = 8;
            }
        }
        if bloc_on || edge_on {
            if let Some(tc) = bl_tc {
                let cap = fmin(tc + 0.5 * bl_br - t, bl_cap);
                if cap < h {
                    h = fmax(cap, hmin_at(t));
                    lim = 8;
                }
            }
        }
        // at a breakpoint: within bktol(t) = max(minbreak, hmin(t)) of it counts (step 10
        // drops it as passed; was delmin: a point minbreak short of a corner
        // restarted nowhere); the step starts at a breakpoint (S2 does not extrapolate across it)
        let bk_tol = bk_tol_at(t);
        let from_bk = aeu(t, bt.first(), 100) || bt.first() - t <= bk_tol;
        // the restart not made shorter, for one retry after a Newton failure
        let mut bk_full = None;
        if from_bk {
            // A short step across a vertical PWL edge (in every mode); this step and the
            // next one at order 1, as at the two corners of a ramp: a trapezoidal second step
            // would keep the charging current of the jump in a capacitor straight across the
            // source and ring with it
            let edge = rules.edge_cap(t, bk_tol);
            if edge < f64::INFINITY {
                h = fmin(h, edge);
                guards.force_be = guards.force_be.max(2);
            }
            ord = 1;
            // the node-voltage LTE's history restarts at the breakpoint
            if let Some(v) = vl.as_mut() {
                v.reset();
                v.push(t, &hist);
            }
            let span = bt.second() - bt.first();
            let span = if span > 0.0 { span } else { f64::INFINITY };
            let restart = part * 0.1 * fmin(save_delta, span);
            if firsttime {
                h = fmin(h, restart) / 10.0;
                if uic_first {
                    // F2 under `uic` (`fs_uicfirst=0` opts out): the t = 0 state is no
                    // equilibrium, so the first step must resolve the fastest charging transient;
                    // LTspice's `min(1e-5*maxstep, 1e-9)`, never above FSSPEC-1's step
                    h = fmin(h, uic_h0);
                }
            } else {
                // LTspice: no enlargement after a breakpoint. The
                // restart is never below the floor: one from a tiny landing step starved the step
                // (wave 3: three decks ended with "Timestep too small"). The floor follows
                // tstop, and a ringing the corner starts can be faster, so it is at most
                // RESTART_GAP of the distance to the corners beside this one (never of a landing
                // step). After a step more than RESTART_LONG times the restart the error test is
                // blind (its divided difference spans that step too): the first step is shorter.
                // A Newton failure of the shorter step goes back to the restart of before, once.
                let full = fmin(h, fmax(restart, floor));
                let gap = fmin(span, t - bk_prev);
                let mut r = fmin(h, fmax(restart, fmin(floor, RESTART_GAP * gap)));
                if delta_old[0] > RESTART_LONG * r {
                    r /= RESTART_CUT;
                }
                r = fmin(full, fmax(r, hmin_at(t)));
                if r < h {
                    lim = 4;
                }
                h = r;
                bk_full = (h < full).then_some(full);
            }
            bk_prev = t;
            lim |= 16;
        }
        let forced_step = guards.force_be > 0;
        if forced_step {
            lim |= 32;
            ord = 1;
            guards.force_be -= 1;
        }
        // 4.2 9b: rounded down to the step grid; the PULSE corner and breakpoint
        // landings below stay exact
        if let Some(q) = dtq {
            h = q.round(h);
        }
        // 4.2 10
        while (bt.first() <= t + bk_tol || aeu(bt.first(), t, 100)) && bt.first() < tstop {
            bt.clear_first();
        }
        // 4.2 9a: PULSE corners; `split_from`: the step a remainder
        // was taken from (step 17: its rejection retries that step, without remainders)
        let mut split_from = None;
        let mut no_split = false;
        if rules.has_pulses() && !no_src_rules {
            let h0 = h;
            (h, split_from) = rules.pulse_limit(t, h, ptol, true);
            if h != h0 {
                lim = (lim & !15) | 5;
            }
        }
        // 4.2 11: land on the breakpoint with the remainder after full steps (LTspice; no
        // SPICE 1.9 split), saveDelta = the step that reaches it (also an exact landing, and a
        // step ending within the breakpoint tolerance short of it:
        // accumulated rounding of t must not leave a stale saveDelta for the restart)
        if t + h >= bt.first() - bk_tol_at(bt.first()) {
            save_delta = h;
            h = bt.first() - t;
            lim = (lim & !15) | 6;
        }
        sl_jump = false;
        let trace = diag.step_trace;
        let (rn0, rl0) = (stats.rejected_newton, stats.rejected_lte);
        // 4.2 12
        for k in (1..7).rev() {
            delta_old[k] = delta_old[k - 1];
        }
        delta_old[0] = h;
        e.rotate();
        let mut retry = false;
        // a free hard switch flipped in a rejected attempt of this point and the latch kept it
        let mut xh_latched = false;
        // G2 floor rule (4.9): a Newton failure cut the step since the last accepted point
        let mut nf_cut = false;
        // the retry of a G16 step cut starts from the accepted latched memories
        let mut no_latch = false;
        g16_latch.clear();
        // debug builds check the restore against the memories at the start of the point
        let latch_acc: Vec<f64> = if cfg!(debug_assertions) && g16c.min_loads != 0 {
            p.latch.iter().map(|&k| e.state(1)[k as usize]).collect()
        } else {
            Vec::new()
        };

        'attempt: loop {
            // 4.2 13: a retry starts from the latched memories
            // of the rejected attempt's last evaluation (a hysteresis switch keeps the state
            // the rejected attempt switched it to, as LTspice; probes tests/decks/sw_interrupt)
            if std::mem::take(&mut no_latch) {
                // empty: no rejected attempt of this point has carried a memory yet
                if !g16_latch.is_empty() {
                    e.latch_set(&g16_latch);
                }
                debug_assert!(
                    (p.latch.iter().zip(&latch_acc))
                        .all(|(&k, &x)| e.state(1)[k as usize].to_bits() == x.to_bits()),
                    "G16 step cut: the retry does not start from the accepted latched memories"
                );
            } else if retry && !p.latch.is_empty() {
                if g16c.min_loads != 0 && g16_latch.is_empty() {
                    let s1 = e.state(1);
                    g16_latch.extend(p.latch.iter().map(|&k| s1[k as usize]));
                }
                if xhard_on {
                    // (`fs_xhard=2`, default): a free hard
                    // switch's flip in a rejected attempt is not carried into the retry; the
                    // retry decides the crossing from the accepted state (LTspice homes in on
                    // the control crossing and closes at the threshold, probe xh_swspike).
                    // `fs_xhard=1`: the free hard-switch cut sees a flip the latch carries.
                    if o.xhard == 2 && e.xhard_unlatch() {
                        stats.guards.xhunlatch += 1;
                    } else if e.xhard_event() {
                        stats.guards.xhlatched += 1;
                        xh_latched = true;
                    }
                }
                e.latch_retry();
            }
            retry = true;
            // 4.2 16 (`fs_swloc`): the next attempt after a located switch crossing (the
            // retry that ends just before it, then the next point's step; or the retry of the
            // step it lies in) ends at most `sl.hj` past the crossing; the attempt that
            // reaches it runs at order 1 (the jump step).
            // A jump attempt the step control rejected (no Newton failure) re-pends its
            // crossing: the retry, if it still reaches the crossing, is again the order-1 jump
            // step, else it ends before it and the next point's step reaching it is. Under the
            // normal control the retry could end before the crossing and an order-2 step then
            // crossed the flip (the failure the jump step exists for). Bound:
            // SWLOC_REJUMP_MAX re-pends per located flip, then the normal control.
            if sl_jump && sl_pending.is_none() && !nf_cut && sl_rj < SWLOC_REJUMP_MAX {
                sl_rj += 1;
                stats.guards.swloc_rejumps += 1;
                sl_jump = false;
                sl_pending = Some(sl_tc);
            }
            if let Some(tc) = sl_pending {
                // (`fs_bloc=2`: a step cut short on the way there still ends `sl.hb` before it)
                let cap = if o.bloc == 2 && tc - t > 2.0 * sl.hb {
                    tc - t - sl.hb
                } else {
                    fmax(tc - t, 0.0) + sl.hj
                };
                if cap < h {
                    h = cap;
                    lim = (lim & !15) | 7;
                }
                if t + h >= tc {
                    sl_pending = None;
                    sl_jump = true;
                    sl_tc = tc;
                    ord = 1;
                    lim |= 32;
                    stats.guards.swloc_jumps += 1;
                }
            }
            // G6 safety net: Newton work per analysis, checked before every attempt
            let nw = stats.iterations - it_an0;
            if nw > gc::G6_NW_MIN && nw as f64 > gc::G6_NW_PER_POINT * points as f64 {
                return Err(SimError::RescueBudget {
                    t,
                    bound: "Newton work per analysis",
                    g1: None,
                });
            }
            t += h;
            delta_old[0] = h;
            sc.t = t;
            sc.h = h;
            sc.order = ord;
            sc.delta_old = delta_old;
            sc.ag = coefficients(method, ord, &delta_old);
            // 4.2 14
            // (`Tran` forms the charges of the operating point again, a saved state has its own)
            let init = if firsttime && seg.start.is_none() {
                Init::Tran
            } else {
                Init::Pred
            };
            // FSSPEC-2 levers of this attempt. S1 and S3 stay off at or below the step floor and
            // in an open G6 Def Con interval (where convergence is in doubt and the Def Con
            // point is accepted without LTE; was G6 rescue before) and within
            // COOL_POINTS accepted points of a Newton failure (COOL); S3 also within
            // COOL_POINTS points of an abort its own self-check found false.
            let mut lv = Lever::default();
            // fs_ldreuse: the previous attempt produced the last accepted point and ended at a
            // load at that point
            let reuse = o.ldreuse && cyc.at_x && hist.count >= 1 && hist.count != acc_seen;
            acc_seen = hist.count;
            let rp = rej_h.take();
            if fs2 && !firsttime {
                let ab = diag.fs2_ablation;
                let calm = defcon.is_none() && h > floor_eps;
                let cool = fails.cool(points) && ab & 16 == 0;
                stats.cool_skips += (cool && calm) as u64;
                lv.lda = calm && !cool && ab & 1 == 0;
                let elte_cool = points < elte_off_until;
                stats.elte_cool_skips += (calm && !cool && elte_cool) as u64;
                // G24: no early LTE abort at the floor step (the attempt is accepted there)
                let g24_at = g24_armed
                    && g24_run < gc::G24_MAX_RUN
                    && h <= g24_floor(o.g24, t) * (1.0 + 1e-9);
                lv.elte = (calm && !cool && !elte_cool && !g24_at && ab & 4 == 0).then(|| {
                    lte_memo.get(method, ord, &delta_old, trtol, o.reltol, o.abstol, o.chgtol)
                });
                // S2: linear prediction from the last two accepted points (from the third
                // point on; not on the first step after a breakpoint); S0 := S1
                if reuse {
                    // `.options fs_ldreuse=1` (default off, not a spec): after a
                    // point accepted by an S1 test (its last load was at x_n), guess = x_n in
                    // INITFLOAT (S0 := S1; LTspice's guess), also after a breakpoint: load 1 is
                    // at the same x as that last load and reuses its exact-skip records
                    e.copy_state(1, 0);
                    e.set_x(&hist.x_n);
                    lv.predicted = true;
                } else if let Some(hr) = rp.filter(|_| ab & 2 == 0) {
                    // `.options fs_rpred` (default off, not a spec): the retry of a
                    // converged attempt rejected by the LTE test or G5 starts from the rejected
                    // solution moved back to this attempt's time (also after a breakpoint: the
                    // interpolation stays within this step)
                    e.copy_state(1, 0);
                    e.set_x_with(&mut |x| {
                        retry_guess(o.rpred, &hist, &x_rej, h, hr, x);
                    });
                    lv.predicted = true;
                    stats.predictions += 1;
                } else if ab & 2 == 0 && (!from_bk || ab & 8 != 0) && hist.can_predict() {
                    e.copy_state(1, 0);
                    // the prediction written straight into x (no scratch vector)
                    e.set_x_with(&mut |x| {
                        hist.predict(t, x);
                    });
                    lv.predicted = true;
                    stats.predictions += 1;
                }
            }
            if let Some(p0) = storm_pending.take() {
                storm.record(stats.points == p0);
            }
            let it0 = stats.iterations;
            let forced = forced_step;
            cyc.on = h <= floor_eps;
            // fs_itl: the soft limit of this attempt (0 = the full limit)
            if !cyc.fn_tran {
                // From here on the attempts are the transient's own, not an OP method's
                cyc.fn_tran = true;
                cyc.fn_fails = 0;
            }
            cyc.itl = if o.itl == 0 {
                0
            } else if last_cut
                && o.itl_b > 0
                && cut_chain < crate::newton::ITLB_CHAIN
                && h > hmin_at(t) * 1.000001
                && defcon.is_none()
            {
                // fs_itlb: the retry after a single cut gets a soft limit at
                // itl_b * itl4 (same contraction exemption); after ITLB_CHAIN cuts in a row the
                // retry keeps the full limit (backstop a below)
                stats.guards.itl_backstop += 1;
                o.itl * o.itl_b
            } else if h <= hmin_at(t) * 1.000001 || defcon.is_some() || last_cut {
                // backstop: the retry after a cut, the last step before a Def Con raise and
                // every attempt inside an open Def Con interval (its points included) keep the
                // full limit
                stats.guards.itl_backstop += 1;
                0
            } else if o.itl_adapt && !storm.armed() {
                0
            } else if o.itl_adapt && storm.probe_due() {
                // armed: after the probe period of cuts, attempts run the full limit until one
                // runs past the soft limit (a probe: it feeds the window again)
                0
            } else {
                o.itl
            };
            cyc.itl_fired = false;
            cyc.elte = (diag.elte_probe && !firsttime && h > floor_eps).then(|| {
                lte_memo.get(method, ord, &delta_old, trtol, o.reltol, o.abstol, o.chgtol)
            });
            let res = match e.s3(&sc, o.gshunt) {
                Ok(()) => newton_v(
                    e,
                    &sc,
                    Phase::Tran,
                    init,
                    maxiter,
                    o.gshunt,
                    stats,
                    &mut cyc,
                    lv,
                ),
                Err(IterOut::Mismatch) => Err(NFail::Mismatch),
                Err(IterOut::Unwritten(i)) => Err(NFail::Unwritten(i)),
                Err(_) => {
                    stats.guards.g1 += 1;
                    Err(NFail::NonFinite)
                }
            };
            last_cut = cyc.itl_fired;
            cut_chain = if cyc.itl_fired { cut_chain + 1 } else { 0 };
            if o.itl_adapt && o.itl > 0 {
                // fs_itl=1 storm window: outcomes of the full-limit attempts that ran past the soft
                // limit (fail = ended at a limit)
                if cyc.itl_fired {
                    storm.cut();
                } else if cyc.itl == 0 && stats.iterations - it0 > o.itl as u64 {
                    if storm.armed() && storm.probe_due() {
                        stats.guards.itl_probes += 1;
                    }
                    let fail = matches!(res, Err(NFail::Limit));
                    if o.itl_rej && res.is_ok() {
                        storm_pending = Some(stats.points);
                    } else {
                        storm.record(fail);
                    }
                }
            }
            if firsttime {
                e.copy_state(1, 2);
                e.copy_state(1, 3);
            }
            if let Some(m) = e.take_mismatch() {
                return Err(SimError::Mismatch(m));
            }
            // converged and passed G1 on the LTE: Some(estimate)
            let mut converged = None;
            // a Def Con point's G2 firing under the floor rule: the step it asks for
            let mut floor_nf: Option<f64> = None;
            // G23: a rejected point goes straight to the Def Con raise (no cut to hmin first)
            let mut g23_raise = false;
            match res {
                Err(NFail::Elte(est)) => {
                    // FSSPEC-2 S3: an LTE rejection decided at iteration 2 (order kept; not a
                    // Newton failure, so no COOL)
                    nd_attempt(e, Outcome::Elte, stats.iterations - it0, h > delta_old[1]);
                    stats.elte_aborts += 1;
                    elte_pending = Some(est);
                    if diag.lte_trace {
                        stats.lte_trace.push(crate::sim::LteRec {
                            t,
                            h,
                            est,
                            kind: 3,
                            ord: ord as u8,
                            who: u32::MAX,
                        });
                    }
                    t -= h;
                    stats.rejected += 1;
                    stats.rejected_lte += 1;
                    // `floor >= 2 delmin`: step 17's G6 branch cannot apply; its corner rules do
                    // (an LTE rejection like any other)
                    h = retry_step(
                        &rules,
                        t,
                        fmax(est, floor),
                        ptol,
                        &mut split_from,
                        &mut no_split,
                        dtq,
                    );
                    // G24: the step-error retry is not below the round-off floor
                    if g24_armed && g24_run < gc::G24_MAX_RUN && !lte_only {
                        let hf = g24_floor(o.g24, t);
                        if h < hf {
                            stats.guards.g24_floors += 1;
                            h = hf;
                        }
                    }
                    continue;
                }
                Err(f) => {
                    if let Some(err) = fatal(f) {
                        return Err(err);
                    }
                    // What a G1 cut found, for a later step-failure stop's message (built
                    // only on a G1 failure, which already cost a load; the trajectory is unchanged)
                    let g1_last = match f {
                        NFail::NonFinite => {
                            Some(format!("non-finite value: {}", e.nonfinite_where()))
                        }
                        NFail::Eval(i) => {
                            let mut said = Vec::new();
                            e.diagnostics(&mut said);
                            let why = said.iter().find(|d| d.inst == i);
                            let why = why.map_or(String::new(), |d| format!(": {}", d.message));
                            Some(format!("device evaluation error: {}{why}", f.describe(p)))
                        }
                        _ => None,
                    };
                    if let Some(last) = g1_last {
                        let count = match g1_cuts {
                            Some((pts, c)) if *pts == stats.points => c.count + 1,
                            _ => 1,
                        };
                        *g1_cuts = Some((stats.points, crate::sim::G1Cuts { count, last }));
                    }
                    nd_attempt(e, Outcome::Fail, stats.iterations - it0, h > delta_old[1]);
                    stats.newton_failures += 1;
                    if fs2 && !fails.cool(points) {
                        stats.cool_periods += 1;
                    }
                    fails.record(points, t);
                }
                Ok(_) => 'ok: {
                    // 4.2 16: S5 accept work before LTE
                    e.accept(&sc);
                    // G2 on a Def Con point (4.9): it is accepted
                    // without the LTE test and widens the envelope like any accepted point, so a
                    // jump on it disarmed G2 for its node unseen. A firing rejects and retries as
                    // in the normal path (order 1, h/2, not below the floor); the retry is again
                    // the Def Con point (its BE value confirms or is inside the envelope). The
                    // first transient point stays exempt (4.9 G2: G2 on it moved 5 corpus decks
                    // to worse LTspice deviation bands).
                    if defcon_free {
                        let (g2_fire, _) = guards.g2(e.x(), &hist.x_n, &mut stats.guards);
                        if g2_fire {
                            let grew = h > delta_old[1];
                            nd_attempt(e, Outcome::RejectG2, stats.iterations - it0, grew);
                            t -= h;
                            stats.rejected += 1;
                            // G2 floor rule (4.9), as in the normal path: an order-1
                            // firing whose retry would repeat it exactly is handled as a
                            // Newton failure (cut by 8; at the minimum step the next raise)
                            let same = g2_retry_repeats(ord, h, floor);
                            ord = 1;
                            split_from = None;
                            if same {
                                stats.guards.g2_floor_dc += 1;
                                if o.g2floor {
                                    guards.g2_cancel_retry();
                                    floor_nf = Some(h / 8.0);
                                    break 'ok;
                                }
                            }
                            h = g2_retry_step(h, floor);
                            continue 'attempt;
                        }
                    }
                    // G6 law check: a Def Con point solved above `fs_g6gminlevel` whose
                    // heightened shunt current estimate breaks the device laws is rejected as a
                    // Newton failure (cut by 8; at the minimum step the next raise)
                    if defcon_free && dc_above_cap {
                        let vmax = e.defcon_gmin_vmax().0;
                        if g6_law_rejects(stats.guards.g6_gmin_boost, vmax) {
                            stats.guards.g6_law_rejects += 1;
                            nd_attempt(e, Outcome::Fail, stats.iterations - it0, false);
                            t -= h;
                            stats.rejected += 1;
                            stats.rejected_newton += 1;
                            ord = 1;
                            split_from = None;
                            floor_nf = Some(h / 8.0);
                            break 'ok;
                        }
                    }
                    // G23 (`.options fs_g23=0` off): a normal point at a round-off-scale step
                    // (h <= the G12 stop step, G12_STOP_HMIN_FACTOR * hmin(t)) whose solve one
                    // extended-precision refinement step moves beyond the node tolerance is not
                    // accepted: rejected as a Newton failure that goes straight to the Def Con
                    // raise (a smaller step only worsens the conditioning, ~1/h^2). The Def Con
                    // point itself is exempt, so each reject costs one raise (G6_MAX_RAISES)
                    // (`g23_hmax`: the largest stop step of the run, one compare per point)
                    if h <= g23_hmax && !defcon_free && h <= g12_stop_step(t) && {
                        stats.guards.g23_checks += 1;
                        e.solve_unresolved()
                    } {
                        stats.guards.g23_rejects += 1;
                        nd_attempt(e, Outcome::Fail, stats.iterations - it0, false);
                        t -= h;
                        stats.rejected += 1;
                        stats.rejected_newton += 1;
                        ord = 1;
                        split_from = None;
                        // G24: the reject arms the round-off floor; the
                        // retry runs at the floor step (not past the next breakpoint), where a
                        // step-error test cannot cut it again (at most `G24_MAX_RUN` such
                        // points in a row, and one retry per accepted point: a reject before
                        // the next accepted point goes to the Def Con raise as before).
                        // Crawl bound: no retry once `G24_CRAWL_POINTS` (a quarter of
                        // the G6 crawl budget) normal points in a row lie below the crawl
                        // floor; a floor whose points do not lift the step out of the
                        // round-off range only cycles (reject, floor points, LTE cuts back to
                        // a round-off-scale step, reject: 17-point cycles of 3.6e-13 s on
                        // one deck until the G6 crawl budget ended the run), so from there on
                        // the reject goes to the Def Con raise as with `fs_g24=0`
                        let g24_try = o.g24 > 0.0
                            && g24_run < gc::G24_MAX_RUN
                            && g24_retry_at != Some(points)
                            && sink.g24_on(points)
                            && !lte_only;
                        let g24_open = g24_crawl_open(g24_crawl);
                        if g24_try && !g24_open {
                            stats.guards.g24_crawl_stops += 1;
                        }
                        if g24_try && g24_open {
                            stats.guards.g24_crawl_max =
                                stats.guards.g24_crawl_max.max(u64::from(g24_crawl));
                            g24_retry_at = Some(points);
                            // A stop within `maxstep` of the retry replays the run
                            // with G24 off from here on
                            if kept.is_none() {
                                sink.retry(points, t, maxstep);
                            }
                            g24_armed = true;
                            stats.guards.g24_retries += 1;
                            let to_bk = bt.first() - t;
                            h = g24_floor(o.g24, t);
                            if to_bk > 0.0 && to_bk < h {
                                h = to_bk;
                            }
                            continue 'attempt;
                        }
                        floor_nf = Some(h / 8.0);
                        g23_raise = true;
                        break 'ok;
                    }
                    if defcon_free {
                        // G6: the Def Con point, accepted without the LTE test (uncontrolled)
                        nd_attempt(e, Outcome::Accept, stats.iterations - it0, false);
                        defcon_free = false;
                        after_dc = true;
                        g24_run = 0;
                        g24_armed = false;
                        stats.guards.g6_points += 1;
                        stats.guards.g6_uncontrolled += 1;
                        stats.guards.g6_uncontrolled_time += h;
                        // G6 Def Con crawl: a Def Con point below the floor is a crawl
                        // point too (G23 turns round-off-scale normal points into Def Con
                        // points; uncounted, a crawl lost its WARNING); one at or above the
                        // floor is bridged as before
                        if h < floor {
                            crawl_dc_count(
                                &mut crawl_dc,
                                &mut stats.guards,
                                o.dccrawl,
                                notice,
                                floor,
                                t,
                                h,
                                tstop,
                            );
                        }
                        if trace {
                            stats.step_trace.push(crate::sim::StepRec {
                                t,
                                h,
                                lim: lim | 64,
                                ord: ord as u8,
                                rej_newton: (stats.rejected_newton - rn0) as u32,
                                rej_lte: (stats.rejected_lte - rl0) as u32,
                                iters: (stats.iterations - it0) as u32,
                                est_ratio: f64::NAN,
                            });
                        }
                        // G6 detector (diagnostics only: the point is accepted
                        // either way): the LTE estimate the normal rule would have applied; an
                        // unchecked step it would not accept (`est <= 0.9 h`) may have damped
                        // resolved dynamics (LTspice holds such steps until the test passes)
                        let l = lte_memo
                            .get(method, ord, &delta_old, trtol, o.reltol, o.abstol, o.chgtol);
                        if let Some(est) = e.lte(&sc, &l) {
                            if est <= 0.9 * h {
                                stats.guards.g6_lte_fail += 1;
                                stats.guards.g6_lte_worst =
                                    fmax(stats.guards.g6_lte_worst, h / est);
                            }
                        }
                        // no bound on the number of Def Con points
                        // each one takes a raise, so one interval has at most
                        // G6_MAX_RAISES of them, and an interval closes only at a normally
                        // accepted point (LTspice has no count bound: gen_98, ~95k intervals)
                        // "Def Con stall": the last
                        // G6_STALL_WINDOW Def Con points advanced the time by less than
                        // G6_STALL_FLOORS floors (1e-5 maxstep); slot k % W holds the time of
                        // Def Con point k, so before it is overwritten it holds point k - W
                        // and the window is points k - W + 1 ..= k
                        let w = gc::G6_STALL_WINDOW;
                        if stall_ring.is_empty() {
                            stall_ring = vec![0.0; w];
                        }
                        let slot = stall_n % w;
                        let first = stall_ring[(stall_n + 1) % w];
                        stall_ring[slot] = t;
                        stall_n += 1;
                        let stalled = stall_n >= w && t - first < stall_min;
                        let start = defcon.as_ref().map_or(t, |d| d.start);
                        let bound = if stalled {
                            Some("Def Con stall")
                        } else if stats.guards.g6_uncontrolled_time - free0 > uncontrolled_budget {
                            Some("uncontrolled time per analysis")
                        } else if t - start > gc::G6_MAX_SPAN_MAXSTEPS * maxstep {
                            Some("Def Con interval length")
                        } else {
                            None
                        };
                        if let Some(bound) = bound {
                            return Err(SimError::RescueBudget { t, bound, g1: None });
                        }
                        // unchecked-step counters (reporting only): the Def Con point is
                        // accepted without the LTE test
                        stats.unchecked.note(h);
                        guards.cand_lte = f64::NAN; // Accepted without the LTE test
                        accept_point(
                            e,
                            &sc,
                            &mut guards,
                            &mut hist,
                            &mut h_dev,
                            xpred_on,
                            &mut bt,
                            sink,
                            &mut row,
                            stats,
                            &mut points,
                            false,
                            stats.iterations - it0,
                            &mut out,
                        )?;
                        if let Some(v) = vl.as_mut() {
                            v.push(t, &hist);
                        }
                        // LTspice: the same step again (thermal deck: 1e-9 three times, then
                        // doubling), order 1
                        ord = 1;
                        continue 'outer;
                    }
                    // (4.2 step 6): the first step is accepted without an LTE test; if a
                    // released hold moved the circuit in it, it is redone at the `uic` start's
                    // step, from which the LTE resolves the release
                    if firsttime
                        && std::mem::take(&mut ic_retry)
                        && h > uic_h0
                        && release_moved(p, e.x(), &hist.x_n, o.reltol, o.vntol)
                    {
                        nd_attempt(e, Outcome::RejectLte, stats.iterations - it0, false);
                        t -= h;
                        stats.rejected += 1;
                        stats.rejected_lte += 1;
                        h = uic_h0;
                        split_from = None;
                        no_latch = true;
                        continue 'attempt;
                    }
                    // (4.2 step 16): a jump of a behavioral source in the first step, which
                    // no rule below sees: the step is redone to end halfway to the crossing, and
                    // the steps after it locate the jump as any other. The flip of a free hard
                    // switch in it (`fs_swloc`) likewise.
                    let first_jump = if firsttime && !lte_only && bl_first < BLOC_MAX {
                        let bl = bloc_on.then(|| {
                            let (d, c) = (e.decisions(), e.dec_cross());
                            let last = match &bl_start {
                                Some((b, _)) if points == 0 => Some(&b[..]),
                                _ => None,
                            };
                            guards
                                .loc_jump(p, bl_gates, last, d, [&bl_cm, &bl_c0, c], 0.0)
                                // at the very end of the step there is nothing to cut; so is the
                                // comparison by which delay() tells the operating point from the run
                                .filter(|f| *f < 1.0)
                        });
                        // the `t = 0` row of a start without an operating point says nothing
                        // about a crossing; 1: no estimate, the step is halved
                        let sw = (swloc_on && !start_uic)
                            .then(|| e.xhard_cross(&hist.x_n, None))
                            .flatten();
                        let cut = |f: Option<f64>| f.map(|f| 0.5 * f * h).filter(|w| *w > floor);
                        match (cut(bl.flatten()), cut(sw)) {
                            (Some(b), Some(s)) if s < b => Some((s, true)),
                            (Some(b), _) => Some((b, false)),
                            (None, s) => s.map(|s| (s, true)),
                        }
                    } else {
                        None
                    };
                    if let Some((w, by_switch)) = first_jump {
                        bl_first += 1;
                        if by_switch {
                            stats.guards.swlocs += 1;
                        } else {
                            stats.guards.blocs += 1;
                        }
                        nd_attempt(e, Outcome::RejectLte, stats.iterations - it0, false);
                        t -= h;
                        stats.rejected += 1;
                        stats.rejected_lte += 1;
                        h = w;
                        split_from = None;
                        no_latch = true;
                        continue 'attempt;
                    }
                    if firsttime {
                        nd_attempt(e, Outcome::Accept, stats.iterations - it0, false);
                        firsttime = false;
                        guards.cand_lte = f64::NAN; // Accepted without the LTE test
                        accept_point(
                            e,
                            &sc,
                            &mut guards,
                            &mut hist,
                            &mut h_dev,
                            xpred_on,
                            &mut bt,
                            sink,
                            &mut row,
                            stats,
                            &mut points,
                            false,
                            stats.iterations - it0,
                            &mut out,
                        )?;
                        if let Some(v) = vl.as_mut() {
                            v.push(t, &hist);
                        }
                        continue 'outer;
                    }
                    let l =
                        lte_memo.get(method, ord, &delta_old, trtol, o.reltol, o.abstol, o.chgtol);
                    let est_l = e.lte(&sc, &l);
                    // G20: a state's divided difference at the roundoff floor was taken as
                    // zero in this test
                    stats.guards.lte_unresolved += u64::from(e.lte_unresolved());
                    match (est_l, e.lte_strict(&sc)) {
                        (Some(est), Some(strict)) => {
                            // S3 self-check: the retry after an abort converged with an
                            // estimate above twice the aborting one: a false abort
                            if let Some(pe) = elte_pending.take() {
                                if est > crate::hooks::ELTE_FALSE_FACTOR * pe {
                                    stats.elte_false += 1;
                                    elte_off_until = points + crate::hooks::COOL_POINTS;
                                }
                            }
                            if let Some(pe) = cyc.elte_est {
                                if let Some(d) = e.ndiag() {
                                    d.elte(pe, est, h);
                                }
                            }
                            converged = Some((part * est, part * strict, l))
                        }
                        _ => stats.guards.g1 += 1,
                    }
                }
            }
            if let Some(m) = e.take_mismatch() {
                return Err(SimError::Mismatch(m));
            }

            // the step the controller asks for next (None: accepted, continue 'outer)
            let want: f64;
            let mut newton_crawl = false;
            match converged {
                None if floor_nf.is_some() => want = floor_nf.unwrap_or(h),
                None => {
                    // 4.2 15: not converged (or G1): cut by 8, order 1
                    t -= h;
                    split_from = None;
                    stats.rejected += 1;
                    stats.rejected_newton += 1;
                    nf_cut = true;
                    // G6 Newton-limited crawl, on unless `.options
                    // fs_ncrawl=0` (diagnostic bit 16 forces
                    // it on). A failure counts below the floor and,
                    // while a crawl is in progress, above it too:
                    // a crawl whose regrowth fails just above the floor (accepted
                    // h/8..h/2 below it) never failed below it and ran into the crawl bound.
                    if o.ncrawl || diag.fast_diag & 16 != 0 {
                        if h < floor || crawl > 0 {
                            crawl_nf += 1;
                        }
                        newton_crawl = crawl_af.failed(t, h, floor, points)
                            || crawl_nf >= gc::G6_CRAWL_NEWTON_FAILS;
                    }
                    if o.nfcap > 0 {
                        let repeat = nf_last.is_some_and(|p0| points - p0 <= u64::from(o.nfcapw));
                        if o.nfcapw == 0 || repeat {
                            nf_cap = Some((o.nfcapf * h, o.nfcap));
                            // the ceiling suppresses the regrowth attempts that converged past
                            // itl4 and lost their point, the fs_itlrej evidence of a storm; the
                            // repeated failure counts in the storm window in their place
                            if o.itl_adapt && o.itl > 0 {
                                storm.evidence();
                            }
                        }
                        nf_last = Some(points);
                    }
                    // A stiff part can have no solution at the shorter first step (round-off
                    // of a large charge over the step; core/g7_island). Not past the next corner.
                    let full = bk_full.take().map(|w| fmin(w, bt.first() - t));
                    want = if let Some(w) = full.filter(|w| *w > h) {
                        w
                    } else if diag.fast_diag & 4 != 0 || (cyc.ncut_fired && cyc.ncut_on & 8 != 0) {
                        h / 2.0
                    } else {
                        h / 8.0
                    };
                    ord = 1;
                }
                Some((est, strict, l)) => 'arm: {
                    let mut newh = fmin(2.0 * h, fmin(est, strict));
                    // (statistics only): read at accept by `Guards::mos_region`
                    guards.cand_lte = fmin(est, strict) / h;
                    // guards on the candidate (G2, G3, G4), then G5
                    let (g2_fire, g2_event) = guards.g2(e.x(), &hist.x_n, &mut stats.guards);
                    let st = [e.state(0), e.state(1), e.state(2), e.state(3)];
                    // G3's hit is a band event (G5) at most `G3_VETO_MAX` times per accepted
                    // point; past it the band candidate may be accepted (where G3 then
                    // fires: order 1 next)
                    let g3 = guards.g3(st, &p.lte, &l, points, &mut stats.guards) && {
                        if g3_vlast != points {
                            g3_vlast = points;
                            g3_vn = 0;
                        }
                        g3_vn < gc::G3_VETO_MAX
                    };
                    let g4 = (guards.g4_flip(e.decisions())
                        || guards.extra_flip(e.decisions(), &guards.ev_extra))
                        && !g4_no_event;
                    let lte_pass = newh > 0.5 * h;
                    // device G5 events (smooth switch conductance moved a decade)
                    // asked only where `event` decides the acceptance
                    let band = !o.accept09 && lte_pass && newh <= 0.9 * h;
                    // G5 Newton-loads event (`.options fs_g5itl`
                    // G5): a band candidate whose Newton took more than itl4
                    // loads (a step across a regenerative transition such as a comparator's
                    // positive-feedback snap, which LTspice cuts both by its itl4 limit and by
                    // its 0.9 h rule) is rejected, independent of the device type. Not under the
                    // LTE-only diagnostic rule, not at the minimum step. Bound: the retry's step is
                    // the LTE's own (newh <= 0.9 h), so the band ends after a few firings as
                    // est/h grows.
                    // device estimates with the strict rule (4.2 16)
                    let strict_pass = strict > defaults::STRICT_ACCEPT.value * h;
                    // The G5 tests run only for a band candidate without a G2/G3/G4 event
                    // (the only place either can decide), so a candidate outside the band pays
                    // nothing for them. The device G5 calls are the same as before: none when the
                    // Newton-loads event holds, except the one of the decision count.
                    let event = g2_event
                        || g3
                        || g4
                        || (band && {
                            let g5itl = o.g5itl
                                && !lte_only
                                && stats.iterations - it0 > u64::from(o.itl4)
                                && h > hmin_at(t) * 1.000001;
                            // counted where it decides (no other event, strict test passed)
                            if g5itl && strict_pass && !e.g5_event(&sc) {
                                stats.guards.g5_itl += 1;
                            }
                            g5itl || e.g5_event(&sc)
                        });
                    // `.options fs_accept09=1`: LTspice's rule, newh > 0.9 h always
                    // (probes q6/q7: no LTE-limited LTspice point below 0.9; the lower
                    // ratios in the step-control measurements are retries after rejections)
                    let mut accept =
                        strict_pass && (newh > 0.9 * h || (!o.accept09 && lte_pass && !event));
                    // 4.2 16 band-acceptance voltage guard (`.options fs_bandv`)
                    // a point only fs's band accepts (LTspice rejects
                    // it) that moves a node by more than `band_move` of its scale (a regime
                    // change: a latch flipping) also needs the node-voltage LTE; the charge LTE
                    // misses a jump on a node with little capacitance. The estimate is computed
                    // only for such a band acceptance: bit-identical elsewhere. The retry takes
                    // `newh` (<= 0.9 h, the charge estimate), as LTspice's rejection does. Bound:
                    // at most `BAND_VETO_MAX` rejections per accepted point (a true jump's
                    // estimate shrinks with h, so an unbounded veto could collapse the step).
                    // The cheap tests come first; the per-point veto count is reset only where it
                    // is read (a non-firing deck pays nothing else per attempt).
                    let mut band_vrej = false;
                    if accept && newh <= 0.9 * h && band_vtol > 0.0 && !lte_only {
                        if band_vlast != points {
                            band_vlast = points;
                            band_vn = 0;
                        }
                        if band_vn < BAND_VETO_MAX {
                            let bt = BandTol {
                                k: band_vtol,
                                frac: o.band_move,
                                reltol: o.reltol,
                                vntol: o.vntol,
                            };
                            if vl.as_ref().is_some_and(|v| {
                                v.band_jump(
                                    &VShared {
                                        hist: &hist,
                                        vmax: &guards.vmax,
                                    },
                                    t,
                                    h,
                                    e.x(),
                                    ord,
                                    l.factor,
                                    &bt,
                                )
                            }) {
                                accept = false;
                                band_vrej = true;
                                band_vn += 1;
                                stats.guards.band_vrej += 1;
                            }
                        }
                    }
                    // A band candidate rejected for its G3 hit alone (no G2/G4 event) is
                    // a G3 veto: counted, and its hit states take a slot of their firing window
                    if g3 && band && strict_pass && !g2_event && !g4 && !lte_only {
                        guards.veto_g3(points, &mut stats.guards);
                        g3_vn += 1;
                    }
                    // (`fs_swloc`): in the floor window of a located crossing, a converged
                    // attempt at the floor step (`SlScale::hf`) is accepted
                    // although a step-error test (charge or strict LTE, G5 band, band voltage
                    // guard) rejected it. Across and right after the flip the estimates span the
                    // switch discontinuity or sit at the solution's noise level on stiff islands
                    // (a floating capacitor joined by the switch: the island's LU round-off grows
                    // as the step falls), so they do not fall with the step: the step crawled to
                    // 1e-18 s and G6 Def Con bridged the flip. The event cuts below and
                    // Newton failures still cut below the floor. Bound: the window is
                    // `sl.hj` past the crossing, at most 1/SWLOC_FLOOR_REL + its part before
                    // the crossing in floor steps, once per located flip.
                    if swloc_on
                        && !accept
                        && !lte_only
                        && h <= sl.hf * (1.0 + 1e-9)
                        && sl_win.is_some_and(|w| t - h < w)
                    {
                        accept = true;
                        stats.guards.swloc_ltex += 1;
                    }
                    // The step a location gave way to is accepted although a step-error
                    // test rejected it: every test accepted a step to the same end before the
                    // flip was located; the estimate from the short steps since then spans the
                    // discontinuity, and its cut leads back to the steps without a solution.
                    // Bound: this one attempt per flip.
                    if std::mem::take(&mut sl_yield) && !accept && !lte_only {
                        accept = true;
                        stats.guards.swloc_ltex += 1;
                    }
                    // G24 round-off step floor (`.options fs_g24`): a
                    // converged attempt at the floor step (`G24_FLOOR_FACTOR` times the G12 stop
                    // step) is accepted although a step-error test (charge or strict LTE, G5
                    // band, band voltage guard) rejected it. Below it the solve's round-off
                    // grows like 1/h^2 on stiff islands (capacitor nodes tied to the rest only
                    // through nH inductors), so an estimate that does not fall with the step (a
                    // current kink inside the step: est ~ 0.1 h at every h) only crawls the step
                    // into the ill-conditioned range, where G23 rejects every point and Def Con
                    // bridges the kink without error control (16744 raises, 0.6 % of the
                    // time). The charge error of such a point is the kink's current step times
                    // the floor step. Crossing cuts, the voltage-growth cut and Newton failures
                    // still cut below the floor. Bound: at most `G24_MAX_RUN` such points in a row
                    // (`g24_run`; an order-k estimate spans k + 1 steps, so a kink contaminates
                    // at most 3 estimates); after them a rejected floor attempt is retried below
                    // the floor as before.
                    let g24_ex = g24_armed
                        && g24_run < gc::G24_MAX_RUN
                        && !accept
                        && !lte_only
                        && h <= g24_floor(o.g24, t) * (1.0 + 1e-9);
                    if g24_ex {
                        accept = true;
                        stats.guards.g24_accepts += 1;
                        stats.guards.g24_time += h;
                    }
                    if lte_only {
                        // diagnostic: the LTE alone decides (error <= tolerance)
                        let est_min = fmin(est, strict);
                        accept = est_min >= h;
                        newh = fmin(2.0 * h, DIAG_SAFETY * est_min);
                    }
                    // 4.2 16 crossing cut (`.options fs_xcut`):
                    // an implicit A-device switched its output across a step longer than its
                    // crossing bracket (a crossing the 5.4 extrapolation did not predict): the
                    // point would place the transition up to a whole step late; retried as a
                    // Newton failure (h/8, order 1) until the step across it is within the
                    // bracket. Asked only of a point that would otherwise be accepted.
                    let mut xcut = xcut_on && !lte_only && accept && e.xcut_event(&sc);
                    // 4.2 16 driven-switch cut (`.options fs_xdrv`):
                    // an A-device output and a hard switch it controls both
                    // switched inside the candidate. A trapezoidal step across the switch's
                    // R*C << h leaves the whole charging current as companion history: the node
                    // rings undamped and the next switch-off integrates the ring into a jump
                    // (5 V). The trapezoidal candidate retries as a crossing cut (h/8,
                    // order 1, as LTspice's cut pattern there), counted `xcuts` and `xdcuts`.
                    // Once per flip: a cut disarms the rule
                    // until a point is accepted across which such a flip happened (the flip it
                    // was cut for, taken by the order-1 attempt or by a step that regrew to it).
                    // Repeated cuts towards one flip home in on its instant, where a
                    // self-resetting loop (a flop resetting the ramp that sets it) has no
                    // solution at small steps: Newton crawls to the minimum step (1088
                    // cuts, 629 Newton failures on a 20 us SAR-ADC deck; once per flip 241, 50).
                    // Bound: at most one cut per accepted flip point; an order-1 candidate never
                    // cuts.
                    if xdrv_on
                        && xd_armed
                        && ord >= 2
                        && !lte_only
                        && method != Method::Gear
                        && accept
                        && !xcut
                        && e.xdrv_event(&sc)
                    {
                        xcut = true;
                        xd_armed = false;
                        stats.guards.xdcuts += 1;
                    } else if xdrv_on && !xd_armed && accept && !xcut && e.xdrv_event(&sc) {
                        xd_armed = true;
                    }
                    // 4.2 16 B-source trip cut (`.options fs_btrip`)
                    // a B V=/I= or E/G VALUE= source whose value moved by
                    // more than its `tripdv` from the last accepted point in a step longer than
                    // its `tripdt` (LTspice 17.2.4 defaults 1 and 1 us): retried as a Newton
                    // failure (h/8, order 1), as LTspice's cut pattern (probes devprobe/btrip_*).
                    // In every step mode (an LTspice sampling rule, not an LTE estimate). Asked
                    // only of a point that would otherwise be accepted. Bound: a step <= tripdt
                    // never cuts, so at most ceil(log8(h / tripdt)) cuts per accepted point.
                    let btrip =
                        btrip_on && sc.h > btrip_dt && accept && !xcut && e.btrip_event(&sc);
                    if btrip {
                        xcut = true;
                    }
                    // 4.2 16 G16 step cut (`.options fs_g16cut=N`, not the default;
                    // `g16cut.rs`): a candidate across a discrete-state change whose Newton
                    // needed at least N loads retries at h/4, order 1, from the accepted state
                    // (no flip of a rejected attempt is carried). Bounds there; never below the
                    // G24 floor (`g16_floor`), so it cannot undo a G24 floor retry.
                    let mut g16_want = None;
                    let mut g16_bound = false;
                    if accept && !xcut && g16c.asks(stats.iterations - it0) {
                        let changed = guards.g16_changed(e.decisions());
                        let loads = stats.iterations - it0;
                        let lim = g16_floor(hmin_at(t - h), o.g24, t - h);
                        match g16c.act(t - h, h, loads, changed, points, lim) {
                            G16Act::Pass => {}
                            G16Act::Bound => g16_bound = true,
                            G16Act::Cut(w) => {
                                stats.guards.g16_cuts += 1;
                                g16_want = Some(w);
                                xcut = true;
                            }
                        }
                    }
                    // 4.2 16 free hard-switch cut (`.options fs_xhard=1`, not the default)
                    // a converged trapezoidal candidate holding a flip of a
                    // hard switch no A-device output controls that the step-13 latch carried out
                    // of a rejected attempt retries at h/8, order 1, once per flip with its own
                    // arming flag. The default (`fs_xhard=2`) does not carry such a flip (step
                    // 13 above), so this never fires there. Bound: at most one cut per accepted
                    // flip point; an order-1 candidate never cuts.
                    if xhard_on && o.xhard == 1 && !xcut {
                        if xh_armed
                            && ord >= 2
                            && !lte_only
                            && method != Method::Gear
                            && accept
                            && xh_latched
                        {
                            xcut = true;
                            xh_armed = false;
                            stats.guards.xhcuts += 1;
                        } else if !xh_armed && accept && xh_latched {
                            xh_armed = true;
                        }
                    }
                    // 4.2 16 switch-crossing location (`.options fs_swloc`)
                    // a converged candidate on which a free hard switch flipped and whose
                    // located crossing (`Engine::xhard_cross`, the control linear over the
                    // step) lies more than `sl.hj` before its end retries to end just before
                    // the crossing; the next step crosses it as the order-1 jump step. Without
                    // it the jump is integrated over the whole step at order 2 and the sample
                    // after it misses the switched peak (v 24.1 V of 33.4 V at maxstep).
                    // A curved control crosses before its chord (a rising sine), so the
                    // retry can still hold the flip: it is located again (`swloc_relocate`) for
                    // as long as it does, instead of being accepted as an ordinary step.
                    // Bound: from one accepted point at most 2 + log2(h / 2 `sl.hb`)
                    // locations (every one from the third on halves the step), `sl_max` per
                    // flip; held while more than SWLOC_RATE_K of the last 64 points were jump
                    // steps.
                    let mut swloc = false;
                    // the located flip lies in this step, taken as its jump step
                    let mut sl_taken = false;
                    if swloc_on
                        && (sl_armed || sl_pending.is_some())
                        && sl_n < sl_max
                        && accept
                        && !xcut
                        && !lte_only
                        && !sl_jump
                    {
                        let hp = hist.t_n - hist.t_nm1;
                        let prev = (hist.count >= 2 && hp > 0.0).then(|| (&hist.x_nm1[..], h / hp));
                        if let Some(f) = e.xhard_cross(&hist.x_n, prev) {
                            if sl_hist.count_ones() > SWLOC_RATE_K {
                                stats.guards.swloc_held += 1;
                            } else {
                                // an order-1 step that ends within `sl.hj` past the crossing
                                // and starts within 2 `sl.hb` before it is the jump step as
                                // taken (no retry). Otherwise: a crossing more than 2 `sl.hb`
                                // after the step start -> retry to end `sl.hb` before it
                                // (unless that is below hmin), then the jump step; else retry
                                // from the step start as the jump step.
                                let k = if sl_at == Some(points) { sl_k } else { 0 };
                                let (f, bisect) = swloc_relocate(k, h, f, sl_last);
                                let (fh, rh) = (f * h, (1.0 - f) * h);
                                // The flip's step lengths follow the step it is first
                                // located in
                                if sl_n == 0 {
                                    sl = SlScale::new(swloc_hj, h);
                                }
                                let before = fh > 2.0 * sl.hb && fh - sl.hb >= hmin_at(t - h);
                                // `fs_bloc=2`: the first retry goes 0.9 of the way, the next step
                                // locates the crossing again. The chord over the whole step misses it
                                // by a part that changes with the steps, which the end of a period
                                // then does not follow smoothly
                                let far = o.bloc == 2 && sl_n == 0 && before;
                                let (f, bisect) = if far { (0.9 * f, true) } else { (f, bisect) };
                                if rh > sl.hj || ord != 1 || fh > 2.0 * sl.hb {
                                    swloc = true;
                                    xcut = true;
                                    sl_armed = false;
                                    sl_frac = f;
                                    sl_before = before;
                                    sl_bisect = bisect && before;
                                    if k == 0 {
                                        sl_to = t;
                                    }
                                    if sl_n == 0 {
                                        (sl_rj, sl_nf) = (0, 0);
                                        stats.guards.swlocs += 1;
                                    } else {
                                        stats.guards.swloc_relocs += 1;
                                    }
                                    sl_n += 1;
                                    sl_k = k + 1;
                                    sl_at = Some(points);
                                    sl_last = (h, f);
                                } else {
                                    sl_taken = true;
                                }
                            }
                        }
                    }
                    // 4.2 16 behavioral jump location (`.options fs_bloc`): a candidate
                    // across which a comparison of a behavioral source switched the source is
                    // retried to end half a bracket before the crossing (its crossing value
                    // linear over the step); the next step crosses it with one bracket. A
                    // jump of an algebraic source is in no charge estimate: without the rule
                    // it takes effect at the end of whatever step it falls in, and a latch or
                    // switch behind it is late by up to that step. A crossing within a
                    // bracket of the start: the retry ends half a bracket past it. Bound:
                    // BLOC_MAX locations per jump (a curved control is located again), held
                    // while more than BLOC_RATE_K of the last 64 points were such steps, none
                    // for a step of at most 1.5 brackets.
                    let mut bloc = None;
                    // The same path takes a narrow smooth edge of a source (`fs_bedge`),
                    // the place its middle, the bracket at least its width: the retry ends where
                    // the edge starts, and an edge wider than the bracket gets BEDGE_STEPS steps.
                    // A retry that ends a little inside the edge (the control is curved) shows
                    // only its first part: start again, the width stays.
                    // Asked only without a jump: a candidate with both comes back here, cut
                    // before the jump.
                    edges.clear();
                    let br = if bl_n == 0 {
                        fmax(bl_rel * h, floor)
                    } else {
                        bl_br
                    };
                    if accept && !xcut && !lte_only && h > floor && h > 1.5 * br {
                        // (start, end) as fractions of the step; a jump has no width
                        let mut found = None;
                        if bloc_on {
                            let (d, c) = (e.decisions(), e.dec_cross());
                            let r = h / (hist.t_n - hist.t_nm1);
                            found = guards
                                .loc_jump(p, bl_gates, None, d, [&bl_cm, &bl_c0, c], r)
                                .map(|f| (f, f));
                        }
                        if edge_on && found.is_none() {
                            e.edges(h, &mut edges);
                            if o.bedge {
                                let all = edges.iter().map(|g| (g.from, g.to));
                                found =
                                    all.reduce(|a, b| if b.0 + b.1 < a.0 + a.1 { b } else { a });
                            }
                        }
                        if let Some((from, to)) = found {
                            if bl_n >= BLOC_MAX || bl_hist.count_ones() > BLOC_RATE_K {
                                stats.guards.bloc_held += 1;
                            } else {
                                if bl_n == 0 {
                                    (bl_b0, bl_end) = (br, t);
                                }
                                let mut w = (to - from) * h;
                                let mut mid = 0.5 * (from + to) * h;
                                if bl_edge && to > 1.0 - EDGE_AT_END && w < bl_br {
                                    w = bl_br;
                                    mid = from * h + 0.5 * w;
                                }
                                bl_edge = w > 0.0;
                                (bl_br, bl_cap) = if w > bl_b0 {
                                    (w, w / BEDGE_STEPS)
                                } else {
                                    (bl_b0, f64::INFINITY)
                                };
                                bl_n += 1;
                                stats.guards.blocs += 1;
                                bloc = Some(mid);
                                accept = false;
                                xcut = true;
                            }
                        }
                    }
                    // large-step node-voltage check (`.options fs_vgrow=K`, default
                    // VGROW_DEFAULT, 0 = off)
                    // a candidate the charge LTE accepted at a step of
                    // at least VGROW_MIN_REL x maxstep is retried at h/2 when (a) the node-voltage
                    // LTE (`VLte`, trtol multiplier K) of a checked node asks for a step below h
                    // and that node moved by more than `fs_vgrowj` x its tolerance at the
                    // circuit's voltage scale in this step (`VLte::scan`), and (b) it follows a
                    // quiet stretch: the last `fs_vgrowq` accepted points were large steps whose
                    // every checked node's estimate was >= `fs_vgrowm` x the step, or a cut
                    // already fired since the last quiet point (the excursion stays armed). The
                    // charge estimates see only the charge states: a node no charge state follows
                    // closely (an op-amp output leaving its rail after a quiet stretch) can move
                    // fast inside a step whose endpoint the charges find smooth, and the next
                    // maxstep steps then cross a short dip whole. (a) and (b) keep it off
                    // ordinary maxstep-limited stepping and off kinks (an earlier unconditional
                    // check changed 2820-deck LT point-count parity broadly). Bound:
                    // VGROW_MAX_CUTS cuts per point; the scan runs only on such steps (O(nodes)).
                    let scan =
                        if accept && !xcut && !lte_only && vg_on && h >= VGROW_MIN_REL * maxstep {
                            vl.as_ref().map_or(VScan::Unknown, |v| {
                                v.scan(
                                    &VShared {
                                        hist: &hist,
                                        vmax: &guards.vmax,
                                    },
                                    t,
                                    e.x(),
                                    ord,
                                    l.factor,
                                    o.reltol,
                                    o.vntol,
                                    o.vgrow,
                                    h,
                                    o.vgrowm,
                                    o.vgrowj,
                                    &vg_free,
                                )
                            })
                        } else {
                            VScan::Unknown
                        };
                    let armed = vg_latch || vg_quiet >= o.vgrowq;
                    // (c) no device event on the step: a candidate on which a device
                    // decision flipped (G4, held or not) or G3 fired ends at an event the normal
                    // control handles from the next step on (forced order 1, restart); cutting
                    // it only moves the points around the event (an external deck: FIND AT= a
                    // jump, the next step ran at h/100 order 1 anyway; gbar 0.016 -> 0.103).
                    let vgrow = scan == VScan::Below
                        && vg_cuts < VGROW_MAX_CUTS
                        && armed
                        && !(g3 || g4 || guards.g4_flips(e.decisions()).1);
                    if vgrow {
                        vg_cuts += 1;
                        vg_latch = true;
                        stats.guards.vgrows += 1;
                    } else if accept && !xcut {
                        // the point is accepted (`accept` is final below): a quiet large step
                        // extends the quiet stretch and ends an excursion; any other point ends
                        // the stretch (a small, unchecked step only outside an excursion)
                        match scan {
                            VScan::Quiet => {
                                vg_quiet = vg_quiet.saturating_add(1);
                                vg_latch = false;
                            }
                            VScan::Below | VScan::Active => vg_quiet = 0,
                            VScan::Unknown if !vg_latch => vg_quiet = 0,
                            VScan::Unknown => {}
                        }
                    }
                    if xcut || vgrow {
                        accept = false;
                    }
                    if g16_bound && accept {
                        g16c.bound_hit(points);
                        stats.guards.g16_cut_bound += 1;
                        stats.guards.g16_cut_bound_t.get_or_insert(t);
                    }
                    // (`fs_swloc`): an accepted point re-arms the location when a free hard
                    // switch flipped across it (a pending crossing is then passed) and records
                    // whether it was a jump step
                    if swloc_on && accept {
                        sl_hist = (sl_hist << 1) | u64::from(sl_jump);
                        let flip = e.xhard_event();
                        // The output smoothing (4.14) must not blend the samples
                        // on the two sides of a located flip, whatever step crossed it: the jump
                        // step, a short step after a location gave way, or a step the location
                        // took as the jump step (the point before it can be accepted before the
                        // flip is located)
                        out.sw_edge = flip && (sl_jump || ((sl_n > 0 || sl_taken) && h <= sl.hj));
                        if flip {
                            sl_armed = true;
                            sl_pending = None;
                            sl_n = 0;
                        } else if sl_n > 0 {
                            // The jump step ended without the flip (the chord of a
                            // convex control crosses early, or the control only touched its
                            // threshold): the flip still to come is located again
                            if sl_jump {
                                sl_armed = true;
                            }
                            if t > sl_end + maxstep {
                                sl_n = 0;
                                sl_armed = true;
                                sl_pending = None;
                            }
                        }
                    }
                    // `fs_bloc`: an accepted jump ends its location; so does a point past the
                    // step it was located in (the control turned back)
                    if (bloc_on || edge_on) && accept {
                        for g in &edges {
                            stats.guards.edge(g, t, h);
                        }
                        let past = |x: f64| t >= x - 0.25 * bl_br;
                        let crossed = bl_tc.is_some_and(|tc| past(tc + 0.5 * bl_br));
                        bl_hist = (bl_hist << 1) | u64::from(crossed);
                        if crossed {
                            bl_tc = None;
                        }
                        if bl_n > 0 {
                            let jump = bloc_on && {
                                let (d, c) = (e.decisions(), e.dec_cross());
                                guards
                                    .loc_jump(p, bl_gates, None, d, [&bl_cm, &bl_c0, c], 0.0)
                                    .is_some()
                            };
                            // the output smoothing (4.14) must not blend the rows on the two
                            // sides of the jump (as at a located switch flip), nor in an edge
                            out.sw_edge |= jump || bl_edge;
                            let over = bl_edge && crossed;
                            if over {
                                // order 1 after it, as after the flip of an `if` (G4)
                                guards.force_be = guards.force_be.max(1);
                            }
                            if jump || over || past(bl_end) {
                                (bl_n, bl_tc) = (0, None);
                                (bl_edge, bl_cap) = (false, f64::INFINITY);
                            }
                        }
                    }
                    // G5 is not in force under the LTE-only rule: its rejections are not G5's
                    if lte_pass
                        && strict_pass
                        && !accept
                        && !o.accept09
                        && !lte_only
                        && !xcut
                        && !band_vrej
                        && !vgrow
                    {
                        stats.guards.g5_blocked += 1;
                    }
                    let loads = stats.iterations - it0;
                    let grew = h > delta_old[1];
                    if diag.lte_trace && !g2_fire {
                        // diagnostics only: no decision reads these records
                        let em = fmin(est, strict);
                        let kind = if band_vrej {
                            Some(5)
                        } else if !accept {
                            Some(if lte_pass && strict_pass { 4 } else { 0 })
                        } else if em < 2.0 * h {
                            Some(1)
                        } else {
                            None
                        };
                        if let Some(kind) = kind {
                            let who = if strict < est {
                                u32::MAX - 1
                            } else {
                                e.lte_who(&sc, &l)
                            };
                            stats.lte_trace.push(crate::sim::LteRec {
                                t,
                                h,
                                est: em,
                                kind,
                                ord: ord as u8,
                                who,
                            });
                        }
                        if accept {
                            for i in guards.flipped(e.decisions()) {
                                stats.lte_trace.push(crate::sim::LteRec {
                                    t,
                                    h,
                                    est: f64::NAN,
                                    kind: 2,
                                    ord: ord as u8,
                                    who: i as u32,
                                });
                            }
                        }
                    }
                    if g2_fire {
                        nd_attempt(e, Outcome::RejectG2, loads, grew);
                        // G2: reject, retry once with order 1 and h/2 (not below the floor)
                        t -= h;
                        stats.rejected += 1;
                        split_from = None;
                        // G2 floor rule (4.9): an order-1 firing at or below the floor
                        // would be retried with the same step and order, i.e. repeated exactly,
                        // and the repeat confirms whatever it produced. When Newton failures cut
                        // the step down to it (convergence in doubt), the firing is handled as
                        // a Newton failure instead (cut by 8, order 1; at the minimum step a G6
                        // Def Con raise, bounded by G6_MAX_RAISES). A floor step reached
                        // without a Newton failure (breakpoints) keeps the confirming retry.
                        let same = g2_retry_repeats(ord, h, floor);
                        ord = 1;
                        stats.guards.g2_floor += u64::from(same);
                        if same && nf_cut {
                            stats.guards.g2_floor_nf += 1;
                            if o.g2floor {
                                guards.g2_cancel_retry();
                                want = h / 8.0;
                                break 'arm;
                            }
                        }
                        h = g2_retry_step(h, floor);
                        continue 'attempt;
                    }
                    // G18 trap ghost current (4.9): a
                    // trapezoidal candidate whose companion current of a charge state rings
                    // without charge behind it while a junction or ideal diode on one of the
                    // state's nodes crosses its knee (the ghost gets rectified into a real
                    // charge / edge-time error) is rejected and the step retried at order 1 with
                    // the same h (BE has no companion history: the ghost is gone). Not under Gear
                    // (no ghost).
                    if ord == 2
                        && o.ghost
                        && method != Method::Gear
                        && guards.g18(
                            [e.state(0), e.state(1), e.state(2), e.state(3)],
                            &p.lte,
                            &l,
                            points,
                            e.decisions(),
                            &mut stats.guards,
                        )
                    {
                        nd_attempt(e, Outcome::RejectG2, loads, grew);
                        t -= h;
                        stats.rejected += 1;
                        ord = 1;
                        split_from = None;
                        continue 'attempt;
                    }
                    // hidden Newton diagnostics; the Def Con point is counted
                    // where it is accepted
                    if accept {
                        nd_attempt(e, Outcome::Accept, loads, false);
                        if let Some(d) = e.ndiag() {
                            d.accept_ord[ord.min(2) as usize] += 1;
                            d.forced_be += forced as u64;
                        }
                    } else if lte_pass {
                        nd_attempt(e, Outcome::RejectG5, loads, grew);
                    } else {
                        nd_attempt(e, Outcome::RejectLte, loads, grew);
                    }
                    if accept && trace {
                        stats.step_trace.push(crate::sim::StepRec {
                            t,
                            h,
                            lim,
                            ord: ord as u8,
                            rej_newton: (stats.rejected_newton - rn0) as u32,
                            rej_lte: (stats.rejected_lte - rl0) as u32,
                            iters: loads as u32,
                            est_ratio: fmin(est, strict) / h,
                        });
                    }
                    if accept {
                        // the crawl counts, one branch per point
                        if h < floor {
                            // G24 crawl bound: the same count, any `fs_crawl`
                            g24_crawl = g24_crawl.saturating_add(1);
                            // G6 safety net: a crawl; Def Con points do not count
                            if o.crawl_guard {
                                crawl += 1;
                                if crawl > gc::G6_CRAWL_POINTS {
                                    return Err(SimError::RescueBudget {
                                        t,
                                        bound: "points in a row below the step floor",
                                        g1: None,
                                    });
                                }
                            } else {
                                crawl_nf = 0;
                            }
                            // G6 Def Con crawl: the crawl above restarts at every normal
                            // point at the raise step; this count bridges that one point. Warn
                            // only: finishing decks crawl as long as the ones
                            // that never end, so the count cannot stop a run; it says so once.
                            crawl_dc_count(
                                &mut crawl_dc,
                                &mut stats.guards,
                                o.dccrawl,
                                notice,
                                floor,
                                t,
                                h,
                                tstop,
                            );
                        } else {
                            g24_crawl = 0;
                            crawl = 0;
                            crawl_nf = 0;
                            crawl_af.accepted(h, floor);
                            if after_dc {
                                stats.guards.g6_crawl_dc_bridged += u64::from(crawl_dc > 0);
                            } else {
                                crawl_dc = 0;
                            }
                        }
                        after_dc = false;
                        // G6 noise crawl: a window is slow when its mean step is below
                        // G6_NOISE_MEAN_REL maxstep and LTE rejections were frequent in it
                        win_pts += 1;
                        if h < gc::G6_NOISE_MEAN_REL * maxstep {
                            win_small += 1;
                        }
                        if win_pts >= gc::G6_CRAWL_POINTS {
                            let n = f64::from(win_pts);
                            let rej = (stats.rejected_lte - win_rej0) as f64;
                            let span = t - win_t0;
                            // statistics only: the median rule (no effect on the run)
                            if 2 * win_small >= win_pts && rej >= gc::G6_NOISE_REJECT_FRAC * n {
                                if slow_med == 0 {
                                    med_t0 = win_t0;
                                }
                                slow_med += 1;
                                if slow_med >= gc::G6_NOISE_WINDOWS
                                    && stats.guards.g6_med_t.is_none()
                                {
                                    stats.guards.g6_med_t = Some(med_t0);
                                }
                                let proj = if span > 0.0 {
                                    fmin((tstop - t) * n / span, 1e18)
                                } else {
                                    1e18
                                };
                                stats.guards.g6_med_proj_points =
                                    stats.guards.g6_med_proj_points.max(proj as u64);
                            } else {
                                slow_med = 0;
                            }
                            stats.guards.g6_slow_windows_med =
                                stats.guards.g6_slow_windows_med.max(u64::from(slow_med));
                            win_small = 0;
                            if span < gc::G6_NOISE_MEAN_REL * maxstep * n
                                && rej >= gc::G6_NOISE_REJECT_FRAC * n
                            {
                                slow += 1;
                            } else {
                                slow = 0;
                            }
                            stats.guards.g6_slow_windows =
                                stats.guards.g6_slow_windows.max(u64::from(slow));
                            // Only a crawl whose finish is out of reach ends the run
                            // (`span <= 0`: no progress, projects to infinity)
                            if slow >= gc::G6_NOISE_WINDOWS
                                && o.crawl_guard
                                && (span <= 0.0
                                    || (tstop - t) * n > gc::G6_NOISE_PROJ_POINTS * span)
                            {
                                return Err(SimError::RescueBudget {
                                    t,
                                    bound: "LTE-limited crawl (mean step below 1e-4 maxstep \
                                            with frequent LTE rejections, over 1e8 points \
                                            projected to tstop)",
                                    g1: None,
                                });
                            }
                            (win_t0, win_pts, win_rej0) = (t, 0, stats.rejected_lte);
                        }
                        if ord == 1 && o.maxord > 1 {
                            ord = 2;
                            let l2 = lte_memo2
                                .get(method, 2, &delta_old, trtol, o.reltol, o.abstol, o.chgtol);
                            // the order-2 query: devices estimate at order 2 too (only
                            // the T-line wave LTE reads it, diagnostic bit 8 only)
                            let sc2 = StepCx { order: 2, ..sc };
                            match (e.lte(&sc2, &l2), e.lte_strict(&sc2)) {
                                (Some(est2), Some(s2)) => {
                                    let f = if lte_only { DIAG_SAFETY } else { 1.0 };
                                    newh = fmin(2.0 * h, part * f * fmin(est2, s2))
                                }
                                // G1 (4.9): a non-finite order-2
                                // estimate is never used: the point stays accepted (its order-1
                                // test passed); the next step keeps order 1 and the order-1 `newh`
                                _ => {
                                    stats.guards.g1 += 1;
                                    ord = 1;
                                }
                            }
                            if newh <= 1.05 * h {
                                ord = 1;
                            }
                        }
                        // (`fs_swloc`): in the floor window of a located crossing the
                        // next step is not below the floor step (the window closes at the first
                        // point past it); the Newton-failure ceiling below still applies
                        if let Some(w) = sl_win {
                            if t < w {
                                newh = fmax(newh, sl.hf);
                            } else {
                                sl_win = None;
                            }
                        }
                        // G24: the next step is not below the round-off floor (the
                        // Newton-failure ceiling below still applies). Not armed: `g24_run` is
                        // 0 already (only an exempt, i.e. armed, point counts it up)
                        debug_assert!(g24_armed || (g24_run == 0 && !g24_ex));
                        if g24_armed {
                            g24_run = if g24_ex { g24_run + 1 } else { 0 };
                            g24_armed = g24_ex;
                            if g24_armed && !lte_only {
                                let hf = g24_floor(o.g24, t);
                                if newh < hf {
                                    stats.guards.g24_floors += 1;
                                    newh = hf;
                                }
                            }
                        }
                        // fs_nfcap: the ceiling of the last Newton failure, for its points
                        if let Some((c, n)) = nf_cap {
                            stats.guards.nfcap_points += (newh > c) as u64;
                            newh = fmin(newh, c);
                            nf_cap = (n > 1).then_some((c, n - 1));
                        }
                        vg_cuts = 0;
                        // the next step is never below G6_HMIN (LTspice's minimum step)
                        h = fmax(newh, hmin_at(t));
                        // a point accepted by the normal rule ends a Def Con interval
                        let closed = defcon.take();
                        if let Some(d) = &closed {
                            stats.guards.log_rescue(d.start, t);
                        }
                        accept_point(
                            e,
                            &sc,
                            &mut guards,
                            &mut hist,
                            &mut h_dev,
                            xpred_on,
                            &mut bt,
                            sink,
                            &mut row,
                            stats,
                            &mut points,
                            true,
                            stats.iterations - it0,
                            &mut out,
                        )?;
                        if let Some(v) = vl.as_mut() {
                            v.push(t, &hist);
                        }
                        if let Some(m) = e.take_mismatch() {
                            return Err(SimError::Mismatch(m));
                        }
                        // G6 heightened gmin ends with the interval (after this point's output,
                        // which was solved with it); `fs_g6hold=K` keeps it for K - 1 further
                        // normally accepted (LTE-checked) points
                        if closed.is_some() {
                            g6_hold = o.g6_hold - 1;
                            if g6_hold == 0 {
                                e.defcon_gmin(o.gmin);
                                stats.guards.g6_gmin_boost = 0.0;
                            }
                        } else if g6_hold > 0 {
                            g6_hold -= 1;
                            if g6_hold == 0 {
                                e.defcon_gmin(o.gmin);
                                stats.guards.g6_gmin_boost = 0.0;
                            }
                        }
                        continue 'outer;
                    }
                    // reject
                    // modes 3 and 4: only after a G5 rejection (the rejected solution passed
                    // the LTE tests; after an LTE rejection it is no better anchor than S2)
                    if o.rpred != 0
                        && !xcut
                        && !vgrow
                        && (o.rpred <= 2 || (lte_pass && strict_pass))
                    {
                        x_rej.copy_from_slice(e.x());
                        rej_h = Some(h);
                    }
                    t -= h;
                    stats.rejected += 1;
                    if xcut {
                        stats.rejected_newton += 1;
                    } else {
                        stats.rejected_lte += 1;
                    }
                    // 4.2 16 limiting cut (`.options fs_limcut`): a
                    // rejected attempt whose Newton limited a VDMOS (`NonconClass::CutLimit`) in
                    // >= LIMCUT_ITERS iterations (turning on hard, the LTE estimate of it
                    // unreliable) and flipped no switch region retries as a Newton failure: h/8,
                    // order 1 (LTspice's cut at such points, probes
                    // tests/decks/devprobe/swcut_c01p and its variants). Other limiting and
                    // switch flips do not cut (gates; gen_22: cutting towards a self-controlled
                    // hysteretic switch reaches an instant with no solution at small steps)
                    let limcut = !lte_only
                        && !xcut
                        && !vgrow
                        && match o.limcut {
                            0 => false,
                            1 => cyc.cut_iters >= LIMCUT_ITERS && cyc.flip_iters == 0,
                            2 => cyc.lim_iters >= LIMCUT_ITERS && !cyc.lim_k1 && grew,
                            _ => cyc.lim_iters >= LIMCUT_ITERS,
                        };
                    // G21 frozen trapezoidal history (4.9):
                    // a trapezoidal LTE rejection (the charge estimate below the strict one and
                    // below 0.5 h) whose limiting charge state has a frozen history, q1 == q2
                    // bitwise, with a nonzero history current i1 (zero: a state at rest, whose
                    // next move is real). Its companion current then carries no charge (trap's
                    // current error mode: i flips sign every step), the trial charge jumps by a
                    // fraction and the estimate stops scaling with h: shrinking the step does
                    // not resolve it (a crawl to the minimum step). The step is retried at
                    // order 1 with the same h (BE has no companion current). Bound: one firing
                    // per accepted point (order 2 returns only at an accepted point). Same
                    // exclusion as G18: not under Gear.
                    let g21 = !limcut
                        && ord == 2
                        && o.g21
                        && method != Method::Gear
                        && !lte_pass
                        && est <= strict
                        && {
                            let who = e.lte_who(&sc, &l);
                            who & crate::engine::LTE_WHO_GROUP == 0 && {
                                let (q, i) = p.lte[who as usize];
                                let (q, i) = (q as usize, i as usize);
                                e.state(1)[q].to_bits() == e.state(2)[q].to_bits()
                                    && e.state(1)[i] != 0.0
                            }
                        };
                    // 4.2 17: a rejected remainder
                    // attempt retries the step it was taken from, without remainders at this
                    // point; any other rejected step's estimate passes the corner rule again
                    want = if swloc {
                        // End `sl.hb` before the located crossing, or retry the
                        // step as the jump step (the attempt start caps it to end at most
                        // `sl.hj` past the crossing and sets order 1)
                        split_from = None;
                        let fh = sl_frac * h;
                        sl_end = t + fh + sl.hj;
                        sl_win = Some(sl_end);
                        if sl_bisect {
                            sl_pending = None;
                            sl_armed = true;
                            fh
                        } else {
                            sl_pending = Some(t + fh);
                            if sl_before { fh - sl.hb } else { h }
                        }
                    } else if let Some(fh) = bloc {
                        // the order stays: the retry ends before the jump
                        split_from = None;
                        bl_tc = Some(t + fh);
                        let before = fh - 0.5 * bl_br;
                        if fh > bl_br || before > bl_cap {
                            before
                        } else {
                            fmin(fh + 0.5 * bl_br, bl_cap)
                        }
                    } else if let Some(w) = g16_want {
                        no_latch = true;
                        split_from = None;
                        ord = 1;
                        w
                    } else if xcut {
                        if btrip {
                            stats.guards.btrips += 1;
                        } else {
                            stats.guards.xcuts += 1;
                        }
                        split_from = None;
                        ord = 1;
                        h / 8.0
                    } else if limcut {
                        stats.guards.limcuts += 1;
                        split_from = None;
                        ord = 1;
                        h / 8.0
                    } else if vgrow {
                        split_from = None;
                        h / 2.0
                    } else if g21 {
                        stats.guards.g21 += 1;
                        split_from = None;
                        ord = 1;
                        h
                    } else if no_src_rules {
                        dtq.map_or(newh, |q| q.round(newh))
                    } else {
                        let w =
                            retry_step(&rules, t, newh, ptol, &mut split_from, &mut no_split, dtq);
                        // (`fs_swloc`): the step-error retry in the floor window of a
                        // located crossing is not below the floor step (see the acceptance above)
                        let w = if swloc_on && sl_win.is_some_and(|win| t < win) {
                            fmax(w, sl.hf)
                        } else {
                            w
                        };
                        // G24: nor below the round-off floor
                        if g24_armed
                            && g24_run < gc::G24_MAX_RUN
                            && !lte_only
                            && w < g24_floor(o.g24, t)
                        {
                            stats.guards.g24_floors += 1;
                            g24_floor(o.g24, t)
                        } else {
                            w
                        }
                    };
                }
            }
            // (`fs_swloc`): a switch that moves its own control (its flip pulls the control
            // back across the threshold) can have no solution on a short step across its flip,
            // only on one long enough for the rest of the circuit to carry it over. After
            // SWLOC_NF_MAX Newton failures around a located flip the location gives way: the
            // retry goes to the end of the located attempt that did converge, and the flip is
            // not located again. Bound: once per flip (`sl_n` = `sl_max` until it is accepted
            // or passed).
            if swloc_on && converged.is_none() {
                sl_yield = false;
            }
            if swloc_on && converged.is_none() && nf_cut && sl_n > 0 && sl_n < sl_max {
                sl_nf += 1;
                if sl_nf >= SWLOC_NF_MAX && sl_to > t + h {
                    stats.guards.swloc_yields += 1;
                    sl_n = sl_max;
                    (sl_pending, sl_win) = (None, None);
                    sl_end = sl_to;
                    nf_cap = None;
                    sl_yield = true;
                    h = sl_to - t;
                    continue;
                }
            }
            // below LTspice's minimum step: first try G6_HMIN itself, then a Def Con raise
            let hmin = hmin_at(t);
            if newton_crawl {
                // G6 Newton-limited crawl (G6_CRAWL_NEWTON_FAILS): rescued like a Newton
                // failure at the minimum step
                crawl_nf = 0;
                stats.guards.g6_ncrawl_raises += 1;
            } else if !g23_raise {
                if want >= hmin {
                    h = want;
                    continue;
                }
                if h > hmin * 1.000001 {
                    split_from = None;
                    h = hmin;
                    continue;
                }
            }
            split_from = None;
            // fs_nfcap: the raise leaves the failing step scale; a
            // ceiling from that failure (0.3 h with h near hmin) would pull the next normally
            // controlled step straight back below hmin, fail again and raise again: every raise
            // an uncontrolled point until the rescue budget ends the run
            nf_cap = None;
            // G6: Def Con raise
            let d = match defcon.as_mut() {
                Some(d) => d,
                None => {
                    stats.guards.g6_entries += 1;
                    defcon.insert(DefCon {
                        start: t,
                        raises: 0,
                    })
                }
            };
            d.raises += 1;
            stats.guards.g6_raises += 1;
            if d.raises > gc::G6_MAX_RAISES {
                return Err(SimError::TimestepTooSmall {
                    t,
                    h: want,
                    g1: None,
                });
            }
            // heightened gmin (LTspice probe q-dcsw: at n '+' the gmin across a switch is
            // gmin * 2^(n+1)); exact powers of two, kept until the interval closes
            // an unbounded level reaches Siemens and the accepted point solves a circuit
            // with shorted switches. Above `fs_g6gminlevel` (default G6_GMIN_MAX_LEVEL) a level
            // is used only when every boosted group estimates its shunt current
            // (`Group::defcon_gmin_vmax`); the Def Con point is then accepted only if
            // `boost * vmax <= G6_GMIN_LAW_I` (else rejected as a Newton failure: the next raise,
            // finally "Timestep too small"). Without an estimate the level is capped at
            // `fs_g6gminlevel` and raises above it only escalate the step.
            let level = if d.raises <= o.g6_gmin_max_level || e.defcon_gmin_vmax().1 {
                d.raises
            } else {
                stats.guards.g6_gmin_capped += 1;
                o.g6_gmin_max_level
            };
            dc_above_cap = level > o.g6_gmin_max_level;
            stats.guards.g6_gmin_level = stats.guards.g6_gmin_level.max(level);
            let boost = (0..=level).fold(1.0f64, |f, _| f * 2.0);
            e.defcon_gmin(o.gmin * boost);
            stats.guards.g6_gmin_boost = o.gmin * boost - o.gmin;
            // a raise during an fs_g6hold hold starts a new interval: the hold ends
            g6_hold = 0;
            ord = 1;
            defcon_free = true;
            // raise escalation: past G6_ESCALATE_AFTER raises in
            // one interval the raise step doubles per raise (exact powers of two; the caps
            // below still apply): an identical retry differs from the failed one only by gmin
            let esc = d.raises.saturating_sub(gc::G6_ESCALATE_AFTER);
            let raise = (0..esc).fold(gc::G6_DEFCON_STEP, |s, _| s * 2.0);
            h = fmin(raise, maxstep);
            h = fmin(h, h_dev);
            h = fmin(h, src_cap(t));
            // G6 breakpoint sliver: a breakpoint closer than G6_BK_SLIVER_REL * h counts
            // as reached at t, handled as a landing there (step 10 drops it; the next point is
            // the step from a breakpoint: order 1 (set above), the node-voltage LTE's history
            // restarts at t; the sources' corners within it are passed, step 9a's tolerance),
            // and the raise steps across it instead of retrying the failed sliver step
            let sliver = gc::G6_BK_SLIVER_REL * h;
            if bt.first() - t <= sliver && bt.first() > t + bk_tol_at(t) && bt.first() < tstop {
                while bt.first() - t <= sliver && bt.first() < tstop {
                    bt.clear_first();
                    stats.guards.g6_bk_cross += 1;
                }
                stats.guards.g6_bk_cross_first.get_or_insert(t);
                if let Some(v) = vl.as_mut() {
                    v.reset();
                    v.push(t, &hist);
                }
            }
            // A second raise out of a crawl before the same breakpoint: the step that ends
            // there was tried and does not converge (a source that is on until then), so this one
            // goes past it, as past the end of a window that posts none
            if newton_crawl
                && crawl_af.raised(bt.first())
                && bt.first() - t < h
                && bt.first() < tstop
            {
                bt.clear_first();
                stats.guards.g6_bk_cross += 1;
                stats.guards.g6_bk_cross_first.get_or_insert(t);
            }
            let to_bk = bt.first() - t;
            if to_bk > bk_tol_at(t) && to_bk < h {
                h = to_bk;
            }
            if h.is_nan() || h < hmin {
                h = hmin;
            }
        }
    }
    if let Some(d) = defcon.take() {
        stats.guards.log_rescue(d.start, t);
    }
    if let Some(k) = kept.as_mut() {
        k.stats.elte_probes = cyc.elte_probes;
        k.stats.lda_off = cyc.lda_off;
        k.update(p, &out, stats);
        return Ok(());
    }
    stats.elte_probes = cyc.elte_probes;
    stats.lda_off = cyc.lda_off;
    debug_assert_eq!(fails.failures, stats.newton_failures - failed0);
    stats.final_time = t;
    if carry.hop.is_some() {
        return Ok(());
    }
    if seg.save && carry.state.is_none() {
        // (a landing may miss the time by its last digits)
        let t = if aeu(t, seg.to, 100) { seg.to } else { t };
        carry.state = Some(e.tran_state(t, delta_old[0]).map_err(state_err)?);
    }
    if !seg.last {
        carry.watch = out.heat.take();
    }
    if let Some(w) = &out.heat {
        w.report(p, &carry.heat, &mut stats.notes);
    }
    stats.steady = (out.steady).map(|s| s.with_checks(p, &s.report(p, t)));
    if seg.last {
        sink.end();
    }
    Ok(())
}

/// A state that cannot be kept or does not fit.
pub(crate) fn state_err(reason: String) -> SimError {
    SimError::RunDeclined {
        key: "lt:tran:state",
        reason,
    }
}

/// Starts a part of the run from a saved state: the fresh engine sees the phases begin as after an
/// operating point, then the state, then one load at the saved solution. The load gives the currents
/// of the first row and the charges of nonlinear parts that were changed; everything else it writes
/// is put back.
#[cold]
#[inline(never)]
fn load_state<E: Engine>(
    e: &mut E,
    st: &crate::transtate::Loaded,
    sc: &mut StepCx,
    gshunt: f64,
    maxstep: f64,
) -> Result<(), SimError> {
    e.s2(Phase::TranOp).map_err(SimError::Internal)?;
    e.s2(Phase::Tran).map_err(SimError::Internal)?;
    sc.run.uic = false;
    e.tran_load(st).map_err(state_err)?;
    let at = *sc;
    sc.h = fmin(
        defaults::FIRST_STEP_FACTOR.value * maxstep,
        defaults::FIRST_STEP_MAX.value,
    );
    sc.delta_old[0] = sc.h;
    sc.ag = coefficients(sc.method, 1, &sc.delta_old);
    let ic = fs_dev::api::IterCx {
        step: sc,
        mode: fs_dev::api::Mode {
            phase: Phase::Tran,
            init: Init::Pred,
        },
        iter: 0,
        lin_check: false,
    };
    if e.s3(sc, gshunt).is_err() || e.load(&ic).is_err() {
        return Err(state_err(
            "a part has no finite current or charge at the saved voltages".into(),
        ));
    }
    e.tran_loaded(st);
    *sc = at;
    Ok(())
}

/// A Newton-limited crawl whose accepted points land on the step floor or a little above it
/// there the count of `G6_CRAWL_NEWTON_FAILS` starts again at every such point. Only a
/// failure with an accepted point since the one before counts: a crawl creeps on and fails at the
/// same step again and again. A step that fails many times at one point is another case (a switch
/// that chatters), which the count of the steps below the floor and `hmin` handle.
struct FloorCrawl {
    /// Failures counted, and those of them for a step at or above the floor. Steps far below it
    /// belong to the first count.
    n: u32,
    at: u32,
    /// The time of the first, the step and the accepted points at the last.
    from: f64,
    h: f64,
    points: u64,
    /// The breakpoint ahead of the last raise.
    bk: f64,
}

impl Default for FloorCrawl {
    fn default() -> Self {
        FloorCrawl {
            n: 0,
            at: 0,
            from: 0.0,
            h: 0.0,
            points: 0,
            bk: f64::NEG_INFINITY,
        }
    }
}

impl FloorCrawl {
    /// Steps this many floors long are no crawl.
    const NEAR: f64 = 8.0;

    /// Newton failed for the step `h` from `t`: a raise is due.
    fn failed(&mut self, t: f64, h: f64, floor: f64, points: u64) -> bool {
        if h >= Self::NEAR * floor {
            return false;
        }
        if self.n == 0 {
            (self.from, self.at) = (t, 0);
        }
        let on = u32::from(self.n == 0 || points > self.points);
        self.n += on;
        self.at += if h >= floor { on } else { 0 };
        (self.h, self.points) = (h, points);
        let full = self.at >= gc::G6_CRAWL_NEWTON_FAILS;
        // so many failures over a longer stretch: the run gets on
        if full && t - self.from > f64::from(self.n) * Self::NEAR * floor {
            self.n = 0;
            return false;
        }
        full
    }

    /// A point at or above the floor was accepted: a step longer than the failed one ends the crawl.
    fn accepted(&mut self, h: f64, floor: f64) {
        if h > self.h || h >= Self::NEAR * floor {
            self.n = 0;
        }
    }

    /// A raise out of a crawl with the breakpoint `bk` ahead: it was ahead at the last one too, and
    /// the run crept on in between.
    fn raised(&mut self, bk: f64) -> bool {
        let crept = 2 * self.n >= gc::G6_CRAWL_NEWTON_FAILS;
        self.n = 0;
        std::mem::replace(&mut self.bk, bk) == bk && crept
    }
}

/// The finished run while the checks of its settled result go on.
struct Kept {
    stats: Box<RunStats>,
    /// The report of the stop, without the checks.
    stop: crate::steady::SteadyReport,
}

impl Kept {
    /// What the checks found so far; `now`: the statistics with them.
    fn update(&mut self, p: &Plan, out: &OutCx, now: &RunStats) {
        if let Some(s) = &out.steady {
            let mut r = s.with_checks(p, &self.stop);
            r.check_points = now.points - self.stats.points;
            r.check_iterations = now.iterations - self.stats.iterations;
            self.stats.steady = Some(r);
        }
    }
}

/// Work of a check against that of as many periods of the run: twice for half the steps,
/// and room for the rejected steps after the change.
const CHECK_WORK: f64 = 8.0;

/// The settled run ended at `t`, or a check of it did: the next check and its end. Before
/// the first one the output is closed and the statistics of the run are put aside in `kept`, with
/// the Def Con interval `open` at the end.
#[cold]
#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn next_check<E: Engine>(
    p: &Plan,
    e: &mut E,
    out: &mut OutCx,
    stats: &mut RunStats,
    kept: &mut Option<Kept>,
    sink: &mut SpotSink<'_>,
    t: f64,
    open: &Option<DefCon>,
) -> Option<(crate::steadycheck::What, f64)> {
    let s = out.steady.as_deref_mut()?;
    let stop = s.report(p, t);
    let next = s.next_check(p);
    if let Some(k) = kept {
        k.update(p, out, stats);
    } else if next.is_some() {
        let mut k = Box::new(stats.clone());
        k.final_time = t;
        if let Some(d) = open {
            k.guards.log_rescue(d.start, t);
        }
        k.steady = Some(stop.clone());
        (k.loads, k.solves, k.lu_fallbacks) = e.work();
        (k.lu_branch_moved, k.lu_branch_risk) = e.lu_branch();
        e.diagnostics(&mut k.diagnostics);
        *kept = Some(Kept { stats: k, stop });
        sink.end();
        out.muted = true;
    }
    next
}

/// Node-voltage LTE: an error estimate for the
/// voltage unknowns themselves, so a node no charge state sees (an ideal-diode rectifier, a
/// resistive divider behind a switch) is still error-controlled. Per voltage unknown, the
/// divided difference of order `ord + 1` over the attempt and the last `ord + 1` accepted
/// points (the history restarts at every breakpoint), the integrator's error constant
/// `factor * (ord + 1)!` (BE 1, trapezoidal 1/2, Gear-2 4/3), tolerance
/// `vtrtol * (reltol * max(|v0|, |v1|, vmax) + vntol)` with `vmax` the unknown's largest |v| at
/// an accepted point so far (the signal's scale); the step estimate is the root of order
/// `ord + 1` of the smallest ratio `tol / (c |d|)`; +inf without enough history.
/// The band voltage-jump test's parameters (`Opts::band_vtol`, `Opts::band_move`).
struct BandTol {
    k: f64,
    frac: f64,
    reltol: f64,
    vntol: f64,
}

/// The band-acceptance voltage guard's rejections per accepted point (4.2 16): each
/// retries at `newh <= 0.9 h`, so the guard shrinks a step by at most 0.9^3 = 0.73 before the
/// band acceptance stands.
const BAND_VETO_MAX: u32 = 3;

/// What `VLte` reads besides its own state: the accepted solutions and the voltage
/// scale `Guards::vmax`, both kept per accepted point by `run_inner` anyway.
struct VShared<'a> {
    hist: &'a AcceptHistory,
    vmax: &'a [f64],
}

// cache-line (64 B) alignment; recovers an M4 wall-time loss from layout shifts (bit-identical).
#[repr(align(64))]
struct VLte {
    /// The voltage unknowns (`Plan::venv0 > 0`).
    idx: Vec<u32>,
    /// The times of the last three accepted points since the last `reset`, newest first; their
    /// values are the solution history's `x_n`, `x_nm1`, `x_nm2` (shared, not copied:
    /// every `AcceptHistory::push` is followed by a `push` here before any estimate).
    ts: [f64; 3],
    n: usize,
    /// `AcceptHistory::count` at the last `push`: the shared history matches only while equal
    /// (checked where the history is read; without a match there is no history).
    seen: u64,
}

impl VLte {
    fn new(p: &Plan) -> Self {
        let idx: Vec<u32> = (0..p.venv0.len())
            .filter(|&u| p.venv0[u] > 0.0)
            .map(|u| u as u32)
            .collect();
        Self::with_idx(idx)
    }

    fn with_idx(idx: Vec<u32>) -> Self {
        VLte {
            idx,
            ts: [0.0; 3],
            n: 0,
            seen: u64::MAX,
        }
    }

    fn reset(&mut self) {
        self.n = 0;
    }

    /// The solution `age` accepted points back (0 = the newest), from the shared history.
    fn slot<'a>(sh: &VShared<'a>, age: usize) -> &'a [f64] {
        match age {
            0 => &sh.hist.x_n,
            1 => &sh.hist.x_nm1,
            _ => &sh.hist.x_nm2,
        }
    }

    /// The history points available to an estimate: `n`, or 0 when the shared history moved
    /// without a `push` here (never in `run_inner`; a guard against a future call site).
    fn avail(&self, sh: &VShared) -> usize {
        let count = sh.hist.count;
        debug_assert!(
            self.n == 0 || self.seen == count,
            "VLte history out of step"
        );
        if self.seen == count { self.n } else { 0 }
    }

    /// Runs at every accepted point whenever the band guard is on (the default), right after
    /// `AcceptHistory::push` (or at a history restart), so it stays cheap: it records
    /// the time only; the values stay in the shared history and the scale (the largest |v| at
    /// an accepted point so far, the tolerance's reference as in the reference gate's error
    /// measures) is kept by the guards' pass over the point (`Guards::vmax`); bit-identical to
    /// own copies.
    #[inline]
    fn push(&mut self, t: f64, hs: &AcceptHistory) {
        self.ts = [t, self.ts[0], self.ts[1]];
        self.seen = hs.count;
        self.n = (self.n + 1).min(3);
    }

    /// Whether the attempt `x` moves some voltage unknown by more than `frac` of its scale
    /// (`max(|v0|, |v1|, vmax)`) plus `vntol` against the last accepted point: a regime change
    /// (a node leaving or reaching a rail inside one step), not a smooth signal's step. False
    /// without history.
    fn moved(&self, sh: &VShared, x: &[f64], frac: f64, vntol: f64) -> bool {
        if self.avail(sh) == 0 {
            return false;
        }
        let s0 = Self::slot(sh, 0);
        self.idx.iter().any(|&u| {
            let u = u as usize;
            let (v0, v1) = (x[u], s0[u]);
            let mag = fmax(fmax(v0.abs(), v1.abs()), sh.vmax[u]);
            (v0 - v1).abs() > frac * mag + vntol
        })
    }

    /// The band voltage-jump test (4.2 16) of a band acceptance ending at `t` after a
    /// step `h`: some node moved by more than `bt.frac` of its scale (any band step when
    /// `bt.frac` is 0) and the node-voltage LTE estimate with tolerance multiplier `bt.k` is
    /// `<= 0.5 h`. False without the history the estimate needs.
    #[allow(clippy::too_many_arguments)]
    fn band_jump(
        &self,
        sh: &VShared,
        t: f64,
        h: f64,
        x: &[f64],
        ord: u32,
        factor: f64,
        bt: &BandTol,
    ) -> bool {
        (bt.frac <= 0.0 || self.moved(sh, x, bt.frac, bt.vntol))
            && self.est(sh, t, x, ord, factor, bt.reltol, bt.vntol, bt.k) <= 0.5 * h
    }

    /// The step estimate of an attempt ending at `t` with solution `x`, order `ord` (1 or 2).
    #[allow(clippy::too_many_arguments)]
    fn est(
        &self,
        sh: &VShared,
        t: f64,
        x: &[f64],
        ord: u32,
        factor: f64,
        reltol: f64,
        vntol: f64,
        vtrtol: f64,
    ) -> f64 {
        let need = ord as usize + 1;
        if self.avail(sh) < need || vtrtol <= 0.0 {
            return f64::INFINITY;
        }
        let [t1, t2, t3] = self.ts;
        let (s0, s1, s2) = (Self::slot(sh, 0), Self::slot(sh, 1), Self::slot(sh, 2));
        // the error constant times (ord + 1)! (divided differences carry 1/(ord + 1)!)
        let c = if ord == 1 { 2.0 * factor } else { 6.0 * factor };
        let mut rmin = f64::INFINITY;
        for &u in &self.idx {
            let u = u as usize;
            let v0 = x[u];
            let (v1, v2) = (s0[u], s1[u]);
            let a = (v0 - v1) / (t - t1);
            let b = (v1 - v2) / (t1 - t2);
            let d = if ord == 1 {
                (a - b) / (t - t2)
            } else {
                let v3 = s2[u];
                let cc = (v2 - v3) / (t2 - t3);
                let ab = (a - b) / (t - t2);
                let bc = (b - cc) / (t1 - t3);
                (ab - bc) / (t - t3)
            };
            let mag = fmax(fmax(v0.abs(), v1.abs()), sh.vmax[u]);
            let tol = vtrtol * (reltol * mag + vntol);
            let den = c * d.abs();
            if den > 0.0 {
                rmin = fmin(rmin, tol / den);
            }
        }
        if !rmin.is_finite() {
            return f64::INFINITY;
        }
        if ord == 1 {
            rmin.sqrt()
        } else {
            fs_libm::cbrt(rmin)
        }
    }

    /// The large-step node-voltage check (`fs_vgrow`; M4 cost) without
    /// `est`'s per-node divisions and root: `Below` iff some voltage unknown's tolerance is below
    /// `h^(ord+1)` times its error term (its own root estimate is below `h`; the scan stops
    /// there), `Quiet` iff every unknown's estimate is at least `m x h`, else `Active`;
    /// `Unknown` without enough history. The time differences are inverted once per call. Same
    /// terms as `est` (divided differences as products with the reciprocals, so not
    /// bit-identical to `est`).
    #[allow(clippy::too_many_arguments)]
    fn scan(
        &self,
        sh: &VShared,
        t: f64,
        x: &[f64],
        ord: u32,
        factor: f64,
        reltol: f64,
        vntol: f64,
        vtrtol: f64,
        h: f64,
        m: f64,
        jump: f64,
        free: &[u8],
    ) -> VScan {
        let need = ord as usize + 1;
        if self.avail(sh) < need || vtrtol <= 0.0 {
            return VScan::Unknown;
        }
        let [t1, t2, t3] = self.ts;
        let (s0, s1, s2) = (Self::slot(sh, 0), Self::slot(sh, 1), Self::slot(sh, 2));
        let (c, hp, mp) = if ord == 1 {
            (2.0 * factor, h * h, m * m)
        } else {
            (6.0 * factor, h * h * h, m * m * m)
        };
        // the error term's factor and the tolerance's scale folded once: tol < hp c |d|; quiet:
        // tol >= (m h)^(ord+1) c |d|
        let k = hp * c;
        let kq = k * mp;
        let mut quiet = true;
        let (r1, r2, r3) = (1.0 / (t - t1), 1.0 / (t1 - t2), 1.0 / (t - t2));
        let (r4, r5, r6) = if ord == 1 {
            (0.0, 0.0, 0.0)
        } else {
            (1.0 / (t2 - t3), 1.0 / (t1 - t3), 1.0 / (t - t3))
        };
        // the largest step change of a node below its tolerance, and the circuit's voltage
        // scale (largest |v| of any voltage unknown so far): a node counts as below only when
        // the step moved it by more than `jump` x reltol x scale (an excursion, not a kink or a
        // node leaving 0 V)
        let mut dv_below = f64::NEG_INFINITY;
        let mut scale = 0.0f64;
        for (j, &u) in self.idx.iter().enumerate() {
            let u = u as usize;
            let v0 = x[u];
            let f = free[j];
            if f & VG_SCALE != 0 {
                scale = fmax(scale, fmax(v0.abs(), sh.vmax[u]));
            }
            if f & VG_FREE == 0 {
                continue;
            }
            let (v1, v2) = (s0[u], s1[u]);
            let a = (v0 - v1) * r1;
            let b = (v1 - v2) * r2;
            let d = if ord == 1 {
                (a - b) * r3
            } else {
                let cc = (v2 - s2[u]) * r4;
                ((a - b) * r3 - (b - cc) * r5) * r6
            };
            let mag = fmax(fmax(v0.abs(), v1.abs()), sh.vmax[u]);
            let tol = vtrtol * (reltol * mag + vntol);
            let e = d.abs();
            if tol < k * e {
                dv_below = fmax(dv_below, (v0 - v1).abs());
            }
            // NaN-safe: a non-finite term is never quiet
            quiet &= tol >= kq * e;
        }
        if dv_below > jump * vtrtol * (reltol * scale + vntol) {
            VScan::Below
        } else if quiet {
            VScan::Quiet
        } else {
            VScan::Active
        }
    }
}

/// `fs_vgrow`'s node flags, per [`VLte`] column (the voltage unknowns of `VLte::new`, same
/// order). `VG_FREE`: the node is checked, i.e. it is no terminal or internal unknown of an
/// instance with its own step control for its outputs (A-device: the slew state's strict
/// estimate; transmission line: delay breakpoints; machine: its state timing; switch: its
/// region flips and G5 conductance events). Their edges are timed by those rules and LTspice's
/// point counts on them match without the check (the large-step check cut A-device
/// output edges that LTspice crosses in maxstep steps; it also cut SW/CSW/VSWITCH output
/// edges, k1_e2e_sw, nm_model_dd, nfcap_defcon). Nor a terminal of a behavioural source whose
/// expression holds a `delay()` (a replay of recorded history; use_if_dl); the second
/// value counts the voltage unknowns only this rule takes out (`vgrow_dlnodes`).
/// `VG_SCALE`: the node sets the voltage scale of the jump test (a terminal of an independent
/// voltage source: the supply and signal levels; every voltage unknown when there is none).
fn vgrow_free(p: &Plan) -> (Vec<u8>, u64) {
    use crate::plan::Decl;
    use fs_ir::InstKind as K;
    let n = p.venv0.len();
    let stateful: Vec<fs_ir::InstId> = p
        .circuit
        .instances
        .iter()
        .enumerate()
        .filter(|(_, x)| {
            matches!(
                x.kind,
                K::LtADevice
                    | K::TLine
                    | K::LtMachine
                    | K::SxLogic
                    | K::SxDigital
                    | K::Ibis
                    | K::LtSwitch
                    | K::LtCSwitch
                    | K::PSwitch
                    | K::PCSwitch
            )
        })
        .map(|(i, _)| i as fs_ir::InstId)
        .collect();
    let mut owned = vec![false; n];
    let mut mark = |u: fs_ir::UnknownId| {
        if let Some(c) = owned.get_mut(u as usize) {
            *c = true;
        }
    };
    for &i in &stateful {
        if let Some(x) = p.circuit.instances.get(i as usize) {
            x.terminals.iter().for_each(|&u| mark(u));
        }
    }
    for g in &p.groups {
        for d in &g.log {
            if let Decl::Internal(i, _, _, u) = *d
                && stateful.binary_search(&i).is_ok()
            {
                mark(u);
            }
        }
    }
    // terminals of a behavioural source whose expression holds a delay(): the output replays
    // recorded history, so a jump it replays (use_if_dl: the history starts at the select edge)
    // was timed when it was recorded; LTspice crosses it in maxstep steps
    let mut dl = vec![false; n];
    let mut memo = Vec::new();
    for x in p.circuit.instances.iter() {
        let key = match x.kind {
            K::BehavioralV => "v",
            K::BehavioralI => "i",
            _ => continue,
        };
        let e = x.params.iter().find_map(|q| match q.value {
            fs_ir::Value::Expr(e) if q.key.eq_ignore_ascii_case(key) => Some(e),
            _ => None,
        });
        if e.is_some_and(|e| holds_delay(&p.circuit.exprs, e, &mut memo)) {
            for &u in &x.terminals {
                if let Some(c) = dl.get_mut(u as usize) {
                    *c = true;
                }
            }
        }
    }
    // the scale nodes: terminals of independent voltage sources (the supply and signal levels);
    // every voltage unknown when the circuit has none
    let mut src = vec![false; n];
    for x in p.circuit.instances.iter() {
        if matches!(x.kind, K::Vsource) {
            for &u in &x.terminals {
                if let Some(c) = src.get_mut(u as usize) {
                    *c = u != fs_ir::GROUND;
                }
            }
        }
    }
    let any_src = (0..n).any(|u| src[u] && p.venv0[u] > 0.0);
    // the voltage unknowns only the delay() rule takes out (`vgrow_dlnodes`)
    let n_dl = (0..n)
        .filter(|&u| p.venv0[u] > 0.0 && dl[u] && !owned[u])
        .count() as u64;
    let flags = (0..n)
        .filter(|&u| p.venv0[u] > 0.0)
        .map(|u| {
            let f = if owned[u] || dl[u] { 0 } else { VG_FREE };
            if src[u] || !any_src { f | VG_SCALE } else { f }
        })
        .collect();
    (flags, n_dl)
}

/// Does expression `e` hold a `delay()` anywhere ([`vgrow_free`])? Iterative over the pool DAG;
/// `memo` (per pool node: 0 unseen, 1 no, 2 yes, 3 open) is shared across calls, so all calls
/// together visit each pool node once.
fn holds_delay(pool: &fs_ir::ExprPool, e: fs_ir::ExprId, memo: &mut Vec<u8>) -> bool {
    use fs_ir::{ExprNode, Op};
    if memo.len() < pool.nodes.len() {
        memo.resize(pool.nodes.len(), 0);
    }
    let mut stack = vec![e as usize];
    while let Some(&i) = stack.last() {
        match memo.get(i).copied() {
            None => {
                stack.pop();
            }
            Some(1 | 2) => {
                stack.pop();
            }
            Some(0) => {
                memo[i] = 3;
                if let ExprNode::Op(op, a) = &pool.nodes[i] {
                    if *op == Op::Delay {
                        memo[i] = 2;
                        stack.pop();
                    } else {
                        stack.extend(a.iter().map(|&c| c as usize));
                    }
                } else {
                    memo[i] = 1;
                    stack.pop();
                }
            }
            _ => {
                // all children are done (an open child would be a cycle: not delay)
                let yes = match &pool.nodes[i] {
                    ExprNode::Op(_, a) => a.iter().any(|&c| memo.get(c as usize) == Some(&2)),
                    _ => false,
                };
                memo[i] = if yes { 2 } else { 1 };
                stack.pop();
            }
        }
    }
    memo.get(e as usize) == Some(&2)
}

/// [`vgrow_free`] flags: the node is checked / the node sets the voltage scale.
const VG_FREE: u8 = 1;
const VG_SCALE: u8 = 2;

/// [`VLte::scan`]'s verdict (`fs_vgrow`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum VScan {
    Unknown,
    Below,
    Active,
    Quiet,
}

/// LTE-only acceptance (`Sim::set_fast_diag` bit 1, the `xtask fsref` reference path): the
/// next step is this fraction of the LTE estimate (diagnostics only, NOT a spec). Frozen:
/// changing it changes every fsref reference (the store is keyed on the engine's source hash).
const DIAG_SAFETY: f64 = 0.9;

/// the restart after a breakpoint: its floor is at most this part of
/// the distance to the breakpoints beside it;
const RESTART_GAP: f64 = 0.1;
/// after a step more than this many times longer than the restart
const RESTART_LONG: f64 = 1e4;
/// the first step is the restart divided by this.
const RESTART_CUT: f64 = 8.0;

/// G2 (4.9): the retry step after a firing: order 1, `h/2`, not below the floor.
fn g2_retry_step(h: f64, floor: f64) -> f64 {
    if h / 2.0 >= floor {
        h / 2.0
    } else {
        fmin(h, floor)
    }
}

/// G6 law check: a Def Con point solved above `fs_g6gminlevel` is rejected when its
/// heightened shunt current estimate `boost * vmax` exceeds `G6_GMIN_LAW_I`.
fn g6_law_rejects(boost: f64, vmax: f64) -> bool {
    boost * vmax > gc::G6_GMIN_LAW_I
}

/// G2 floor rule (4.9): the G2 retry of an attempt at order `ord` and step `h` would
/// repeat it exactly (order 1 already, and the retry step is `h` itself: `h` at or below the
/// floor), so it can only confirm the fired value.
fn g2_retry_repeats(ord: u32, h: f64, floor: f64) -> bool {
    ord == 1 && g2_retry_step(h, floor) == h
}

/// `fs_itl=1` (the LT-compat default): the soft limit applies only while at
/// least `ITL_ARM` of the last `ITL_WIN` full-limit attempts that ran past it ended at a limit
/// (a Newton storm: long attempts fail anyway). While armed, one attempt runs the full limit
/// after `ITL_PROBE_EVERY` cuts; a probe that fails doubles that period (up to
/// `ITL_PROBE_MAX`), one that converges resets it. Firing bound: cuts only while armed, at most
/// `ITL_PROBE_MAX` between two full-limit probes. With `fs_itlrej` (default on)
/// a converged attempt's outcome is recorded at the next attempt: failed when its
/// point was not accepted.
/// `fs_limcut`: limited loads of a rejected attempt that make its retry a
/// Newton-failure cut (probes: 1-5 where LTspice cut, 0 where it did not).
const LIMCUT_ITERS: u32 = 1;
/// `fs_vgrow`: the check runs on
/// steps of at least this fraction of maxstep (0.25 and 0.125 left misses in the
/// grid-phase variants; steps below it are bounded well inside a dip's width), at most
/// `VGROW_MAX_CUTS` times per point (1 left 2 of 60 maxstep variants missing: the h/2 retry of a
/// maxstep candidate is itself still a large step).
const VGROW_MIN_REL: f64 = 0.5;
const VGROW_MAX_CUTS: u32 = 2;
/// `fs_swloc`: the jump step past a located switch crossing,
/// `maxstep * SWLOC_JUMP_REL[fs_swlocj - 1]` (literal decades: no `powi` in the step rules).
const SWLOC_JUMP_REL: [f64; 9] = [1e-1, 1e-2, 1e-3, 1e-4, 1e-5, 1e-6, 1e-7, 1e-8, 1e-9];
/// `fs_swloc`: the floor step in the window of a located crossing, as a fraction of the
/// jump step (`SlScale::hj`).
const SWLOC_FLOOR_REL: f64 = 1e-4;
/// `fs_swloc` (accuracy): the step before a located crossing ends this
/// fraction of the jump step (`SlScale::hj`) short of it. The order-1 jump step integrates its
/// whole length with the switched state, so the part before the crossing is an error of the
/// switched quantity (an inductor's current: `dV * margin / L` per flip; at a margin of
/// half the jump step a 614 kHz boost at maxstep 20 ns lost 0.3 % of its peak current and 1.2 % of
/// its ripple against the converged answer, base 0.04 %). Kept above the floor step so a
/// control that is not linear over the step still mostly crosses in the jump step.
const SWLOC_BEFORE_REL: f64 = 1e-2;
/// `fs_swloc`: re-pends of a located crossing after rejected jump attempts, per flip.
/// Sized so the re-pended jump steps can fall from `SlScale::hj` into the floor window
/// (1/SWLOC_FLOOR_REL = 1e4 ~ 2^13.3 below it) where a converged attempt is accepted. At 4 the
/// budget ran out on the way down and an order-2 step crossed the flip: one deck peaks 1.8 %
/// low (fix round, 16 and 64 identical, peaks within 0.03 % of converged).
const SWLOC_REJUMP_MAX: u32 = 16;
/// `fs_swloc`: a flip is not located while more than this many of the last 64 accepted points
/// were jump steps (a chattering switch keeps the previous behaviour).
const SWLOC_RATE_K: u32 = 16;
/// `fs_swloc`: Newton failures around a located flip after which its location gives way
/// to the step that converged across it. A failing jump step is normally cured by its first cut
/// (one failure), or by the second when the cut one ends short of the flip.
const SWLOC_NF_MAX: u32 = 3;
/// `fs_swloc`: the most locations per flip, twice the bound of one accepted point. From
/// one accepted point the third location and every later one halve the step, and a crossing
/// within `2 SlScale::hb` of the start is taken as the jump step, so there are at most
/// `2 + log2(maxstep / (2 hb)) = 2 + log2(10^(j + 2) / 2)` of them (`10/3 > log2(10)`).
fn swloc_loc_max(j: u8) -> u32 {
    2 * (2 + 10 * (u32::from(j.clamp(1, 9)) + 2) / 3)
}
/// `fs_swloc`: the step fraction to retry to, for location `k` (0-based) from the same
/// accepted point, of an attempt of length `h` whose control's chord crosses at the fraction
/// `f`; true when it is a bisection point rather than an estimate of the crossing. The first
/// location is the chord. The retry it asked for still held the flip: the second one crosses the
/// parabola through the accepted point and the ends of both attempts (`last` = the first one's
/// `(h, f)`; a fraction `f` puts the control at `(1 - f) / f` past the threshold, in units of
/// its distance from it at the accepted point). That missed too (several switches, a control
/// the flip itself moves): halve the step, at least.
fn swloc_relocate(k: u32, h: f64, f: f64, last: (f64, f64)) -> (f64, bool) {
    let (h1, f1) = last;
    // no estimate (`Group::xhard_cross`)
    if f >= 1.0 {
        return (0.5, true);
    }
    if k == 0 || f <= 0.0 {
        return (f, false);
    }
    if k > 1 {
        return if f > 0.5 { (0.5, true) } else { (f, false) };
    }
    if f1 <= 0.0 || h1 <= h {
        return (f, false);
    }
    // p(0) = -1, p(1) = (1 - f) / f, p(r) = (1 - f1) / f1 in units of h: p = -1 + a s + b s^2
    let r = h1 / h;
    let (a1, ar) = (1.0 / f, 1.0 / f1 / r);
    let b = (ar - a1) / (r - 1.0);
    let a = a1 - b;
    let d = a * a + 4.0 * b;
    // the smaller positive root, in the form without cancellation (a > 0)
    let s = 2.0 / (a + d.sqrt());
    if a > 0.0 && d >= 0.0 && s > 0.0 && s < 1.0 {
        (s, false)
    } else {
        (f, false)
    }
}
/// `fs_swloc`: the step lengths around one located flip. The jump step is at most the
/// run's `hj_max` and at most the step the flip was first located in: the order-1 jump step
/// integrates its whole length with the switched state, so a margin (or a step taken as the jump
/// step from its start) that is long against the steps in use moves the flip. With `maxstep`
/// alone as the scale, a boost with 100 ns gate edges at a 400 us maxstep (margin 0.4 us) took
/// every step across a flip from its start: 8 ns of a 4 us on-time lost, the mean current 0.36 %
/// low.
#[derive(Clone, Copy, Debug, PartialEq)]
struct SlScale {
    /// the jump step past the crossing
    hj: f64,
    /// the margin by which the step before the crossing ends short of it
    hb: f64,
    /// the floor step in the window of the crossing: the run's, at most the margin. Not
    /// scaled further down: on a stiff floating island the estimates do not fall with the step,
    /// and a floor of 1e-4 of a short located step let it crawl below 1e-15 s again
    hf: f64,
}

impl SlScale {
    fn new(hj_max: f64, h: f64) -> SlScale {
        let hj = fmin(hj_max, h);
        SlScale {
            hj,
            hb: hj * SWLOC_BEFORE_REL,
            hf: fmin(hj_max * SWLOC_FLOOR_REL, hj * SWLOC_BEFORE_REL),
        }
    }
}

/// `fs_bloc`: the step across a located jump of a behavioral source,
/// as a fraction of the step the jump was found in: the jump's time is then known to 1 % of the
/// step the control allowed (the margin `SWLOC_BEFORE_REL` of the switches).
const BLOC_BRACKET_REL: f64 = 1e-2;
/// Gates without `Td` that switch each other round and round without end (`fs_bloc=2`): each of
/// them does it after `Plan::gate_delay`, so the run would stand still.
#[derive(Default)]
struct Rounds {
    n: u32,
    last: f64,
    parts: Vec<fs_ir::InstId>,
}

impl Rounds {
    /// An accepted point with the crossing values `c` one point before and there: whether a gate
    /// is about to switch.
    fn at(
        &mut self,
        p: &Plan,
        gates: &[[u32; 2]],
        t: f64,
        c: [&[f64]; 2],
    ) -> Result<bool, SimError> {
        let mut any = false;
        for &[_, o] in gates {
            let i = p.dec_inst[o as usize];
            if c[0][o as usize] != c[1][o as usize] {
                any = true;
                if self.n >= ROUNDS_MAX / 2 && !self.parts.contains(&i) {
                    self.parts.push(i);
                }
            }
        }
        if any {
            let on = t - self.last <= 10.0 * p.gate_delay;
            (self.n, self.last) = (if on { self.n + 1 } else { 0 }, t);
            if !on {
                self.parts.clear();
            }
        }
        if self.n <= ROUNDS_MAX {
            return Ok(any);
        }
        let of = |i: &fs_ir::InstId| p.circuit.instances[*i as usize].name.to_string();
        let names: Vec<String> = self.parts.iter().take(8).map(of).collect();
        Err(SimError::RunDeclined {
            key: "lt:gates:circle",
            reason: format!(
                "gates without a delay switch each other without end at t = {t:.6e} s: {}. Give one \
                 of them a Td",
                names.join(", ")
            ),
        })
    }
}

/// Switchings in a row that are no more than the delay apart.
const ROUNDS_MAX: u32 = 100;
/// `fs_bloc`: locations per jump. The chord of a control with a constant slope hits at once, a
/// curved one is located again; the rest is taken as it is.
const BLOC_MAX: u32 = 4;
/// `fs_bloc`: a jump is not located while more than this many of the last 64 accepted points
/// were steps across located ones (a chattering comparator keeps the normal control).
const BLOC_RATE_K: u32 = 16;
/// `fs_bedge`: the steps across an edge wider than the bracket.
const BEDGE_STEPS: f64 = 3.0;
/// `fs_bedge`: an edge that ends this close to the end of the step (part of it) goes on after it.
const EDGE_AT_END: f64 = 0.01;

const ITL_WIN: u32 = 8;
const ITL_ARM: u32 = 6;
const ITL_PROBE_EVERY: u32 = 16;
const ITL_PROBE_MAX: u32 = 256;

#[derive(Default)]
struct Storm {
    /// The last `ITL_WIN` outcomes, newest in bit 0 (1 = failed at a limit).
    ring: u32,
    /// Outcomes recorded (saturates at `ITL_WIN`).
    n: u32,
    /// Cuts since the last recorded outcome.
    cuts: u32,
    /// The probe period (0 = `ITL_PROBE_EVERY`).
    every: u32,
}

impl Storm {
    fn armed(&self) -> bool {
        self.n >= ITL_WIN && (self.ring & ((1 << ITL_WIN) - 1)).count_ones() >= ITL_ARM
    }
    fn period(&self) -> u32 {
        self.every.max(ITL_PROBE_EVERY)
    }
    fn probe_due(&self) -> bool {
        self.cuts >= self.period()
    }
    fn cut(&mut self) {
        self.cuts += 1;
    }
    /// A failed outcome pushed into the window without touching the probe cadence (the repeated
    /// Newton failure that sets the `fs_nfcap` ceiling).
    fn evidence(&mut self) {
        self.ring = ((self.ring << 1) | 1) & ((1 << ITL_WIN) - 1);
        self.n = (self.n + 1).min(ITL_WIN);
    }
    fn record(&mut self, fail: bool) {
        if !fail {
            self.every = ITL_PROBE_EVERY;
        } else if self.probe_due() {
            self.every = (self.period() * 2).min(ITL_PROBE_MAX);
        }
        self.ring = ((self.ring << 1) | fail as u32) & ((1 << ITL_WIN) - 1);
        self.n = (self.n + 1).min(ITL_WIN);
        self.cuts = 0;
    }
}

/// Hidden Newton diagnostics: one attempt's outcome and loads.
/// The step after an LTE (or strict, or FSSPEC-2 S3 early) rejection at `t`
/// with estimate `newh`: a rejected step-9a remainder retries the
/// step it was taken from and takes no further remainder at this point; any other rejection's
/// estimate passes the PULSE corner rule again (landing and, unless reverted, remainder).
/// The estimate is first rounded down to the step grid when step 9b applies.
#[allow(clippy::too_many_arguments)]
fn retry_step(
    rules: &StepRules,
    t: f64,
    newh: f64,
    ptol: f64,
    split_from: &mut Option<f64>,
    no_split: &mut bool,
    dtq: Option<&DtQuant>,
) -> f64 {
    let newh = dtq.map_or(newh, |q| q.round(newh));
    if let Some(hs) = split_from.take() {
        *no_split = true;
        hs
    } else if rules.has_pulses() {
        let (h, from) = rules.pulse_limit(t, newh, ptol, !*no_split);
        *split_from = from;
        h
    } else {
        newh
    }
}

/// The step grid `maxstep * 2^(-k/4)`, k any
/// integer. Active only with `Opts::dt_quant` (`.options fs_dtq=1`; off by default: it gives up
/// LTspice's step sequence) and when the plan's transient matrix is a function of the step alone
/// (`Plan::step_matrix_dt_only`: linear circuits) with, under `fs_dtqmin`, a big enough LU
/// (`Plan::step_grid`): there the matrices of equal steps (and orders) are bitwise equal,
/// so the LU step cache reuses their factorizations. `round` only lowers a step (never above what
/// step control asked for) and never below `lo` (the floor): a step whose grid value would fall below it is kept.
pub(crate) struct DtQuant {
    /// `maxstep * 2^(-j/4)`, j = 0..3 (one IEEE product each: identical on every platform).
    base: [f64; 4],
    lo: f64,
}

impl DtQuant {
    /// 2^(-j/4), j = 0..3 (correctly rounded decimal literals; 2^(-1/2) is the std constant).
    const FRAC: [f64; 4] = [
        1.0,
        0.840_896_415_253_714_5,
        std::f64::consts::FRAC_1_SQRT_2,
        0.594_603_557_501_360_5,
    ];

    fn new(p: &Plan, maxstep: f64, lo: f64) -> Option<DtQuant> {
        let ok = maxstep.is_finite() && maxstep > 0.0 && p.step_grid();
        ok.then(|| DtQuant {
            base: Self::FRAC.map(|f| maxstep * f),
            lo,
        })
    }

    /// Grid value k: `base[k mod 4] * 2^-(k div 4)` (an exact power-of-two scale), None outside
    /// the normal exponent range.
    fn grid(&self, k: i32) -> Option<f64> {
        let (q, j) = (k.div_euclid(4), k.rem_euclid(4));
        if !(-1000..=1000).contains(&q) {
            return None;
        }
        let x = self.base[j as usize] * f64::from_bits(((1023 - q) as u64) << 52);
        x.is_normal().then_some(x)
    }

    /// The largest grid value `<= h`, or `h` itself if that is below `lo` or `h` is not a
    /// positive finite step. The index comes from a log2 estimate, then exact comparisons of
    /// grid values with `h` decide (the result does not depend on the platform's log2).
    pub(crate) fn round(&self, h: f64) -> f64 {
        if !(h.is_finite() && h > 0.0) {
            return h;
        }
        // binary exponent e of h/maxstep (exact, from the bits): grid(-4e) = maxstep*2^e <= h
        // is within 3 levels below the answer
        let r = h / self.base[0];
        if !r.is_normal() {
            return h;
        }
        let e = ((r.to_bits() >> 52) & 0x7ff) as i32 - 1023;
        let mut k = -4 * e;
        // bounded: the estimate is within one or two grid levels of the answer
        for _ in 0..8 {
            match self.grid(k) {
                Some(x) if x > h => k += 1,
                Some(_) => break,
                None => return h,
            }
        }
        for _ in 0..8 {
            match self.grid(k - 1) {
                Some(x) if x <= h => k -= 1,
                _ => break,
            }
        }
        match self.grid(k) {
            Some(x) if x <= h && x >= self.lo => x,
            _ => h,
        }
    }
}

fn nd_attempt<E: Engine>(e: &mut E, o: Outcome, loads: u64, grew: bool) {
    if let Some(d) = e.ndiag() {
        d.attempt(o, loads);
        if o != Outcome::Accept && grew {
            d.reject_after_growth += 1;
        }
    }
}

/// The transient OP held an initial condition that the first step releases: a `.ic` node,
/// a capacitor's or an inductor's `ic=`.
fn has_released_ic(p: &Plan) -> bool {
    p.circuit.ic.iter().any(|&(u, _)| u != 0)
        || p.caps.ic.iter().chain(&p.inds.ic).any(|v| !v.is_nan())
}

/// A node voltage or an inductor current of `x` differs from the operating point `x0` by
/// more than Newton's tolerance. A hold at the circuit's own operating point moves nothing.
fn release_moved(p: &Plan, x: &[f64], x0: &[f64], reltol: f64, vntol: f64) -> bool {
    let moved = |u: usize, tol: f64| {
        let (a, b) = (x[u], x0[u]);
        (a - b).abs() > reltol * fmax(a.abs(), b.abs()) + tol
    };
    (1..x.len()).any(|u| p.venv0[u] > 0.0 && moved(u, vntol))
        || p.inds.br.iter().any(|&u| moved(u as usize, vntol))
}

/// The accept work of an accepted point (4.2 step 8 except the breakpoint clearing): devices'
/// `accepted`, guard commits, breakpoints, output row.
#[allow(clippy::too_many_arguments)]
fn accept_point<E: Engine>(
    e: &mut E,
    sc: &StepCx,
    guards: &mut Guards,
    hist: &mut AcceptHistory,
    h_dev: &mut f64,
    xpred: bool,
    bt: &mut BreakTable,
    sink: &mut SpotSink<'_>,
    row: &mut [f64],
    stats: &mut RunStats,
    points: &mut u64,
    commit_guards: bool,
    loads: u64,
    out: &mut OutCx,
) -> Result<(), SimError> {
    // order: accept (before LTE) -> LTE -> commit -> max_step -> breakpoints -> (rotate at 4.2 12)
    e.commit_point(sc);
    *h_dev = e.max_step(sc);
    // 4.2 16 crossing-cut prediction (`.options fs_xpred`, predicted form): the next step
    // is bounded so a group whose crossing cut fired is predicted not to cut it again
    if xpred {
        *h_dev = fmin(*h_dev, e.xpred_step(sc));
    }
    // (stats only): the point was solved with a large heightened gmin
    if stats.guards.g6_gmin_boost > fs_spec::guards::G6_GMIN_HI_BOOST {
        stats.guards.g6_gmin_hi_points += 1;
    }
    // G6 law notice (stats only): the heightened shunt current estimate at this point
    if stats.guards.g6_gmin_boost > 0.0 {
        let i = stats.guards.g6_gmin_boost * e.defcon_gmin_vmax().0;
        if i > fs_spec::guards::G6_GMIN_LAW_I {
            let g = &mut stats.guards;
            if g.g6_law_points == 0 {
                g.g6_law_first_t = sc.t;
            }
            g.g6_law_points += 1;
            g.g6_law_worst = fs_spec::fmax(g.g6_law_worst, i);
        }
    }
    // (stats only): the accepted iterate carried an unresolved inaccurate solve
    if let Some(om) = stats.guards.g17_last.take() {
        stats.guards.g17_acc_points += 1;
        // a NaN backward error (non-finite residual) counts as unbounded
        let om = if om.is_nan() { f64::INFINITY } else { om };
        stats.guards.g17_acc_worst = fs_spec::fmax(stats.guards.g17_acc_worst, om);
    }
    if e.ndiag().is_some() {
        let bits = e.decisions().to_vec();
        if let Some(d) = e.ndiag() {
            d.bits(&bits);
        }
    }
    // G16 (warn only): against the previous point's bits, before commit_g4
    guards.g16(e.decisions(), sc.t, sc.h, loads, &mut stats.guards);
    // (statistics only): a MOSFET region change across the step, LTE-blind or not
    guards.mos_region(e.decisions(), &mut stats.guards);
    // One scan for (flip, any); a diagnostic `rst_extra` flip (empty by
    // default) counts as both
    let flips = {
        let (f, a) = guards.g4_flips(e.decisions());
        let x = guards.extra_flip(e.decisions(), &guards.rst_extra);
        (f || x, a || x)
    };
    if commit_guards {
        // same point index the candidate's G3 evaluation used
        guards.commit_g3(*points, &mut stats.guards);
    }
    *points += 1;
    stats.points += 1;
    // (output only): a switch state jump into a capacitance-free node group
    if guards.sw_flipped(e.decisions()) {
        stats.guards.sw_jump_count += 1;
        if stats.guards.sw_jumps.len() < fs_spec::guards::SW_JUMP_KEEP {
            stats.guards.sw_jumps.push(sc.t);
        }
    }
    // (output only): a hard S/W switch flip and the step that crossed it
    if guards.has_swh() {
        if guards.swc_flipped(e.decisions()) {
            stats.guards.sw_capflip_count += 1;
        }
        if let Some(r) = guards.swh_flipped(e.decisions(), sc.h) {
            stats.guards.sw_flip_count += 1;
            if stats.guards.sw_flips.len() < fs_spec::guards::SW_JUMP_KEEP {
                stats.guards.sw_flips.push([sc.t - sc.h, sc.t, r]);
            }
        }
    }
    guards.commit_g4_with(e.decisions(), flips, &mut stats.guards);
    let g12_before = stats.guards.g12_points;
    // round-off jump notice (warn only): a pending jump's return, then a new jump
    if guards.jump_pending() {
        guards.commit_jump_return(e.x(), &mut stats.guards);
    }
    if sc.h <= g12_stop_step(sc.t) {
        guards.commit_roundoff_jump(e.x(), &hist.x_n, sc.t, sc.h);
    }
    // (stats only): voltage alternation runs against the previous accepted point, in the
    // same pass
    // (only while the stats counters are read)
    let x_last = guards.valt_on.then_some(&hist.x_n[..]);
    let vmax = guards.commit_g2_g12_valt(e.x(), x_last, sc.t, sc.h, &mut stats.guards);
    stats.unchecked.node_abs_max = fmax(stats.unchecked.node_abs_max, vmax);
    // G12 stop: a G12 hit that jumped beyond its limit within
    // one round-off-scale step ends the run (before this point is output)
    if out.g12_stop && stats.guards.g12_points != g12_before && sc.h <= g12_stop_step(sc.t) {
        if let Some(hit) = guards.g12_stop(e.x(), &hist.x_n, sc.t, sc.h) {
            stats.guards.g12_stop = Some(hit);
            return Err(diverged(e.plan(), hit));
        }
    }
    // 4.2 16 (`.options fs_xhbe`, default on): a free hard
    // switch turned off at this point and a linear inductor's current changed by more than
    // half: the next step runs at order 1 (backward Euler is L-stable; the trapezoidal step
    // across the interruption rings the stiff L||Rpar mode, tau = 1 ps for the default Rpar,
    // for hundreds of points; LTspice collapses the step there, probe tests/decks/crawl/
    // island_crser.net). The inductor test runs only at such an off-flip. Bound: one order-1
    // step per accepted off-flip point.
    if let Some(xh) = out.xhbe.as_deref() {
        xhbe_rule(e, xh, &hist.x_n, guards, stats);
    }
    hist.push(sc.t, e.x());
    if !out.bias.is_empty() && !out.muted {
        crate::bias::at_time(&mut out.bias, sc.t, e.x(), stats);
    }
    // on a breakpoint: the step-9 test of 4.2 against the table this point was stepped with
    // (before the devices post new breakpoints)
    let t = sc.t;
    let bk_tol = fmax(out.minbreak, fmax(gc::G6_HMIN, gc::G6_HMIN_REL * t));
    let on_bk = aeu(t, bt.first(), 100) || bt.first() - t <= bk_tol;
    e.breakpoints(sc, bt, on_bk);
    let mut scale = t;
    if !out.started && (t >= out.tstart || out.tstart - t <= out.delmin) {
        out.started = true;
        // the landing point of the tstart breakpoint is reported exactly at tstart
        if (t - out.tstart).abs() <= out.delmin {
            scale = out.tstart;
        }
    }
    if let Some(s) = out.steady.as_deref_mut()
        && let crate::steady::Mark::Begin(a) =
            s.point(e.plan(), t, sc.order, on_bk || out.sw_edge, e.x(), bt)
    {
        // the kept window starts here, as a tstart would
        sink.restart();
        stats.rows = 0;
        out.started = true;
        scale = a;
    }
    if out.muted {
        out.sw_edge = false;
        return Ok(());
    }
    if let Some(w) = &mut out.heat {
        w.case(e.plan(), e.x(), &mut stats.notes);
        let begins = match &out.steady {
            Some(s) => s.begins() || w.opens(s.looking()),
            None => out.started && stats.rows == 0,
        };
        w.point(e.plan(), scale, e.x(), begins).inspect_err(|_| {
            w.report(
                e.plan(),
                &crate::heatround::Rounds::default(),
                &mut stats.notes,
            )
        })?;
    }
    sink.accepted(t);
    // taken on a breakpoint too: the flag must not reach a later (Def Con) point
    let flip = std::mem::take(&mut out.sw_edge);
    if out.started {
        e.output(row);
        let breakpoint = flip || on_bk;
        sink.row_flags(scale, row, RowFlags { breakpoint, flip });
        stats.rows += 1;
    }
    Ok(())
}

/// Output state of the transient (tstart handling, / fs-ir `output`).
struct OutCx {
    tstart: f64,
    delmin: f64,
    /// With the G6 minimum step: the breakpoint test tolerance of step 9 (row flags).
    minbreak: f64,
    /// Rows are being written (t reached tstart).
    started: bool,
    /// G12 stop in force (`.options fs_g12stop=0` turns it off).
    g12_stop: bool,
    /// order-1 step after an inductor-current interruption (`.options fs_xhbe`)
    /// `None` when the rule is off for the run (no free hard switch, no linear
    /// inductor, or `fs_xhbe=0`). Boxed out of line.
    xhbe: Option<Box<Xhbe>>,
    /// The step to the point being accepted crosses a located switch flip (`fs_swloc`):
    /// its row and the one before it are not smoothed. Taken by the output of the point.
    sw_edge: bool,
    /// `.tran ... steady`.
    steady: Option<Box<crate::steady::SteadyRun>>,
    /// The output is complete; a check of the settled result runs.
    muted: bool,
    /// `.savebias ... time=`.
    bias: Vec<crate::bias::Due>,
    /// `.heat`.
    heat: Option<crate::heat::Watch>,
}

/// rule data, fixed per run (`OutCx::xhbe`).
struct Xhbe {
    /// The linear inductors' branch unknowns.
    br: Vec<u32>,
    /// The on/off states of the free hard switches (`Engine::xhard_states`).
    sw: Vec<u32>,
    /// `abstol`: an inductor current at or below it is never "interrupted".
    abstol: f64,
}

/// At an accepted point where a free hard switch turned off and
/// a linear inductor's current was interrupted, the next step runs at order 1. Out of line
/// and cold: decks with the rule on pay one call per accepted point, the others nothing.
#[cold]
#[inline(never)]
fn xhbe_rule<E: Engine>(
    e: &mut E,
    xh: &Xhbe,
    x_n: &[f64],
    guards: &mut Guards,
    stats: &mut RunStats,
) {
    if e.xhard_opened(&xh.sw) && ind_interrupted(&xh.br, e.x(), x_n, xh.abstol) {
        guards.force_be = guards.force_be.max(1);
        stats.guards.xhbe += 1;
    }
}

/// (`.options fs_xhbe`): some linear inductor's branch current
/// changed by more than half of its magnitude at the last accepted point (`|i1 - i0| >
/// 0.5 |i0|`, `|i0| > abstol`). Asked only at an accepted point where a free hard switch
/// turned off.
fn ind_interrupted(br: &[u32], x: &[f64], x_n: &[f64], abstol: f64) -> bool {
    br.iter().any(|&b| {
        let (i1, i0) = (x[b as usize], x_n[b as usize]);
        i0.abs() > abstol && (i1 - i0).abs() > 0.5 * i0.abs()
    })
}

/// The G12 stop's error: the hit with its node name.
fn diverged(p: &Plan, hit: crate::sim::G12Hit) -> SimError {
    let node = p.unknown_names().get(hit.unknown as usize).map_or_else(
        || format!("unknown #{}", hit.unknown),
        |n| format!("V({n})"),
    );
    SimError::Diverged {
        t: hit.t,
        h: hit.h,
        node,
        value: hit.value,
        limit: hit.limit,
        step_limit: g12_stop_step(hit.t),
    }
}

/// G12 stop: the largest step at time `t` on which a jump beyond the G12 limit
/// stops the run, `G12_STOP_HMIN_FACTOR * hmin(t)`.
fn g12_stop_step(t: f64) -> f64 {
    gc::G12_STOP_HMIN_FACTOR * fmax(gc::G6_HMIN, gc::G6_HMIN_REL * t)
}

/// G24 crawl bound: a G23 reject may still be retried at the G24 floor
/// while fewer than `G24_CRAWL_POINTS` normal points in a row lie below the G6 crawl floor.
fn g24_crawl_open(crawl: u32) -> bool {
    crawl < gc::G24_CRAWL_POINTS
}

/// G24: the round-off step floor at time `t`, `factor` times the G12 stop step.
fn g24_floor(factor: f64, t: f64) -> f64 {
    factor * g12_stop_step(t)
}

/// The smallest step a G16 step cut (`.options fs_g16cut`) asks for at time `t`: the minimum
/// step, and with G24 on its round-off floor. Below that floor the solve may not be resolved: G23
/// would reject the cut step, G24 retry it at the floor, and the cut ask again.
fn g16_floor(hmin: f64, g24: f64, t: f64) -> f64 {
    fmax(hmin, g24_floor(g24, t))
}

#[cfg(test)]
mod storm_tests {
    use super::*;

    #[test]
    fn storm_arms_probes_and_disarms() {
        let mut s = Storm::default();
        // not armed before the window is full, even if every long attempt failed
        for _ in 0..ITL_WIN - 1 {
            s.record(true);
        }
        assert!(!s.armed());
        s.record(true);
        assert!(s.armed());
        // armed: a probe after ITL_PROBE_EVERY cuts; a recorded probe resets the count
        for _ in 0..ITL_PROBE_EVERY - 1 {
            s.cut();
        }
        assert!(!s.probe_due());
        s.cut();
        assert!(s.probe_due());
        s.record(false);
        assert!(!s.probe_due());
        // ITL_ARM of ITL_WIN still armed; one more converging long attempt disarms
        s.record(false);
        assert!(s.armed());
        s.record(false);
        assert!(!s.armed());
        // converging long attempts (Tier-1-like) never arm it
        let mut t = Storm::default();
        for i in 0..100 {
            t.record(i % 4 == 0);
        }
        assert!(!t.armed());
    }
}

#[cfg(test)]
mod storm_backoff_tests {
    use super::*;

    #[test]
    fn failing_probes_back_off_and_a_converging_one_resets() {
        let mut s = Storm::default();
        for _ in 0..ITL_WIN {
            s.record(true);
        }
        let mut period = ITL_PROBE_EVERY;
        for _ in 0..8 {
            for _ in 0..period {
                assert!(!s.probe_due());
                s.cut();
            }
            assert!(s.probe_due());
            s.record(true);
            period = (period * 2).min(ITL_PROBE_MAX);
            assert_eq!(s.period(), period);
        }
        assert_eq!(s.period(), ITL_PROBE_MAX);
        s.record(false);
        assert_eq!(s.period(), ITL_PROBE_EVERY);
    }
}

/// `.options fs_rpred` (study): the Newton guess of the retry with step `h` after
/// a converged attempt with step `h_rej` (solution `x_rej`) was rejected, both from the last
/// accepted point `t_n`. Modes 1, 4: linear interpolation between `x_n` and `x_rej`; modes 2,
/// 3: the quadratic through `x_{n-1}`, `x_n`, `x_rej` (linear with fewer than two accepted
/// points). Modes 3, 4 are used only after G5 rejections (decided at the rejection).
fn retry_guess(
    mode: u32,
    hist: &AcceptHistory,
    x_rej: &[f64],
    h: f64,
    h_rej: f64,
    out: &mut [f64],
) {
    let s = h;
    let d = hist.t_n - hist.t_nm1;
    if (mode == 2 || mode == 3) && hist.can_predict() && d > 0.0 {
        let w_m1 = s * (s - h_rej) / (d * (d + h_rej));
        let w_n = -(s + d) * (s - h_rej) / (d * h_rej);
        let w_r = (s + d) * s / ((d + h_rej) * h_rej);
        for (k, o) in out.iter_mut().enumerate() {
            *o = w_m1 * hist.x_nm1[k] + w_n * hist.x_n[k] + w_r * x_rej[k];
        }
    } else {
        let r = s / h_rej;
        for (k, o) in out.iter_mut().enumerate() {
            *o = hist.x_n[k] + r * (x_rej[k] - hist.x_n[k]);
        }
    }
}

#[cfg(test)]
mod rpred_tests {
    use super::*;

    #[test]
    fn retry_guess_interpolates() {
        // x(t) = 1 + 2t + 3t^2 at t_{n-1} = 1, t_n = 2, rejected attempt at 2 + 0.5
        let f = |t: f64| 1.0 + 2.0 * t + 3.0 * t * t;
        let mut hist = AcceptHistory::new(1);
        hist.push(1.0, &[f(1.0)]);
        hist.push(2.0, &[f(2.0)]);
        let mut out = [0.0];
        retry_guess(2, &hist, &[f(2.5)], 0.2, 0.5, &mut out);
        assert!((out[0] - f(2.2)).abs() < 1e-12);
        retry_guess(1, &hist, &[f(2.5)], 0.2, 0.5, &mut out);
        let lin = f(2.0) + 0.4 * (f(2.5) - f(2.0));
        assert!((out[0] - lin).abs() < 1e-12);
    }
}

#[cfg(test)]
mod vlte_tests {
    use super::{AcceptHistory, BandTol, VLte, VScan, VShared, fmax};

    /// A `VLte` with the solution history and the scale it shares, pushed together as
    /// `run_inner` does (`vmax` as `Guards::vmax` keeps it: every unknown is a voltage here).
    struct T {
        v: VLte,
        h: AcceptHistory,
        vmax: Vec<f64>,
    }

    impl T {
        fn push(&mut self, t: f64, x: &[f64]) {
            self.h.push(t, x);
            for (m, &a) in self.vmax.iter_mut().zip(x) {
                *m = fmax(*m, a.abs());
            }
            self.v.push(t, &self.h);
        }
        fn reset(&mut self) {
            self.v.reset();
        }
        fn sh(&self) -> VShared<'_> {
            VShared {
                hist: &self.h,
                vmax: &self.vmax,
            }
        }
        #[allow(clippy::too_many_arguments)]
        fn est(&self, t: f64, x: &[f64], ord: u32, f: f64, rl: f64, vn: f64, k: f64) -> f64 {
            self.v.est(&self.sh(), t, x, ord, f, rl, vn, k)
        }
        fn band_jump(&self, t: f64, h: f64, x: &[f64], ord: u32, f: f64, bt: &BandTol) -> bool {
            self.v.band_jump(&self.sh(), t, h, x, ord, f, bt)
        }
        #[allow(clippy::too_many_arguments)]
        fn scan(
            &self,
            t: f64,
            x: &[f64],
            ord: u32,
            f: f64,
            rl: f64,
            vn: f64,
            k: f64,
            h: f64,
            m: f64,
            jump: f64,
            free: &[u8],
        ) -> VScan {
            self.v
                .scan(&self.sh(), t, x, ord, f, rl, vn, k, h, m, jump, free)
        }
    }

    fn vl() -> T {
        T {
            v: VLte::with_idx(vec![0]),
            h: AcceptHistory::new(1),
            vmax: vec![0.0],
        }
    }

    #[test]
    fn reads_the_shared_history() {
        let mut t = vl();
        for i in 0..5 {
            t.push(i as f64, &[(i * i) as f64]);
            assert_eq!(t.v.avail(&t.sh()), (i + 1).min(3));
            for age in 0..t.v.n {
                let want = ((i - age) * (i - age)) as f64;
                assert_eq!(VLte::slot(&t.sh(), age), &[want][..]);
                assert_eq!(t.v.ts[age], (i - age) as f64);
            }
        }
        // a restart keeps the newest point only
        t.reset();
        t.v.push(4.0, &t.h);
        assert_eq!(t.v.avail(&t.sh()), 1);
    }

    /// The history moving without a `push` here leaves no history (release; debug asserts).
    #[cfg(not(debug_assertions))]
    #[test]
    fn out_of_step_history_is_no_history() {
        let mut t = vl();
        t.push(0.0, &[0.0]);
        t.push(1.0, &[1.0]);
        t.h.push(2.0, &[2.0]);
        assert_eq!(t.v.avail(&t.sh()), 0);
        assert_eq!(t.est(3.0, &[9.0], 1, 0.5, 1e-3, 1e-6, 1.0), f64::INFINITY);
    }

    #[test]
    fn needs_history_and_restarts() {
        let mut v = vl();
        v.push(0.0, &[0.0]);
        // order 1 needs two accepted points, order 2 three
        assert_eq!(v.est(1.0, &[1.0], 1, 0.5, 1e-3, 1e-6, 1.0), f64::INFINITY);
        v.push(1.0, &[1.0]);
        assert!(v.est(2.0, &[4.0], 1, 0.5, 1e-3, 1e-6, 1.0).is_finite());
        assert_eq!(
            v.est(2.0, &[4.0], 2, 1.0 / 12.0, 1e-3, 1e-6, 1.0),
            f64::INFINITY
        );
        v.reset();
        assert_eq!(v.est(2.0, &[4.0], 1, 0.5, 1e-3, 1e-6, 1.0), f64::INFINITY);
    }

    /// `scan(.., h, m)` (fs_vgrow, division-free) decides as `est(..)` against `h` and `m h`
    /// away from the boundaries (Below iff est < h, Quiet iff est >= m h), for both orders and
    /// several unknowns; Unknown without enough history or with trtol 0.
    #[test]
    fn scan_matches_est() {
        let mut v = T {
            v: VLte::with_idx(vec![0, 2]),
            h: AcceptHistory::new(3),
            vmax: vec![0.0; 3],
        };
        let (rt, vn) = (1e-3, 1e-6);
        v.push(0.0, &[0.3, 9.0, -1.0]);
        let s0 = v.scan(
            0.5,
            &[0.4, 9.0, -1.2],
            1,
            0.5,
            rt,
            vn,
            2.0,
            1e9,
            4.0,
            0.0,
            &[3, 3],
        );
        assert_eq!(s0, VScan::Unknown);
        v.push(0.5, &[0.4, 9.0, -1.2]);
        v.push(0.75, &[0.41, 9.0, -1.5]);
        let x = [0.2, 9.0, -1.1];
        for (ord, f) in [(1u32, 0.5), (2, 1.0 / 12.0)] {
            let e = v.est(1.0, &x, ord, f, rt, vn, 2.0);
            assert!(e.is_finite() && e > 0.0);
            for k in [0.1, 0.2, 0.3, 0.5, 0.9, 0.999, 1.001, 1.1, 2.0] {
                let want = if k > 1.0 {
                    VScan::Below
                } else if 4.0 * k < 1.0 {
                    VScan::Quiet
                } else {
                    VScan::Active
                };
                let got = v.scan(1.0, &x, ord, f, rt, vn, 2.0, k * e, 4.0, 0.0, &[3, 3]);
                assert_eq!(got, want, "{ord} {k}");
            }
        }
        // a node outside the checked set is never Below; a jump below J x scale is no
        // excursion (steps of 0.21 and 0.4 at scale 1.5: threshold J x 3e-3)
        let e0 = v.est(1.0, &x, 1, 0.5, rt, vn, 2.0);
        let sc =
            |jump: f64, fl: &[u8]| v.scan(1.0, &x, 1, 0.5, rt, vn, 2.0, 2.0 * e0, 4.0, jump, fl);
        assert_eq!(sc(0.0, &[3, 3]), VScan::Below);
        assert_eq!(sc(0.0, &[2, 2]), VScan::Quiet);
        assert_eq!(sc(1.0, &[3, 3]), VScan::Below);
        assert_eq!(sc(1e6, &[3, 3]), VScan::Active);
        let s1 = v.scan(1.0, &x, 1, 0.5, rt, vn, 0.0, 1e9, 4.0, 0.0, &[3, 3]);
        assert_eq!(s1, VScan::Unknown);
    }

    #[test]
    fn order1_estimate_of_a_parabola() {
        // v = t^2: second divided difference 1, BE error constant 1/2 * 2! = 1
        let mut v = vl();
        v.push(0.0, &[0.0]);
        v.push(1.0, &[1.0]);
        let (rl, vn) = (1e-3, 1e-6);
        let tol = rl * 4.0 + vn;
        let e = v.est(2.0, &[4.0], 1, 0.5, rl, vn, 1.0);
        assert!((e - tol.sqrt()).abs() <= 1e-15 * fmax(tol.sqrt(), 1.0));
        // a straight line has no order-1 error; a parabola none at order 2
        assert_eq!(v.est(2.0, &[2.0], 1, 0.5, rl, vn, 1.0), f64::INFINITY);
        v.push(2.0, &[4.0]);
        assert_eq!(
            v.est(3.0, &[9.0], 2, 1.0 / 12.0, rl, vn, 1.0),
            f64::INFINITY
        );
    }

    #[test]
    fn band_jump_judges_only_a_regime_change() {
        // shape: a node held at 7 V (a latched reference) drops to 0.4 mV inside one
        // band step: the default (k 3, frac 0.5) rejects it (estimate ~0.08 h)
        let bt = BandTol {
            k: 3.0,
            frac: 0.5,
            reltol: 1e-3,
            vntol: 1e-6,
        };
        let mut v = vl();
        v.push(0.0, &[7.0]);
        v.push(1.0, &[7.0]);
        assert!(v.band_jump(2.0, 1.0, &[4e-4], 1, 0.5, &bt));
        // the same jump at order 2 needs three points of history
        assert!(!v.band_jump(2.0, 1.0, &[4e-4], 2, 1.0 / 12.0, &bt));
        // a step that keeps the node (within half its scale) is never judged
        assert!(!v.band_jump(2.0, 1.0, &[6.0], 1, 0.5, &bt));
        // judged but smooth (a straight line continues): estimate infinite
        let mut r = vl();
        r.push(0.0, &[0.0]);
        r.push(1.0, &[3.0]);
        assert!(!r.band_jump(2.0, 1.0, &[6.0], 1, 0.5, &bt));
        // frac 0 judges every band step: the 6 V point is a 1 V kink, estimate ~0.2 h
        let all = BandTol { frac: 0.0, ..bt };
        assert!(v.band_jump(2.0, 1.0, &[6.0], 1, 0.5, &all));
    }

    #[test]
    fn tolerance_follows_the_signal_scale() {
        // a node that swung to 10 V earlier keeps a 10 V scale near 0 V
        let mut a = vl();
        let mut b = vl();
        for (v, v0) in [(&mut a, 10.0), (&mut b, 0.0)] {
            v.push(0.0, &[v0]);
            v.push(1.0, &[0.0]);
            v.push(2.0, &[0.001]);
        }
        let ea = a.est(3.0, &[0.0], 1, 0.5, 1e-3, 1e-6, 1.0);
        let eb = b.est(3.0, &[0.0], 1, 0.5, 1e-3, 1e-6, 1.0);
        assert!(ea > 10.0 * eb);
    }
}

#[cfg(test)]
mod dtq_tests {
    use super::DtQuant;

    fn q(maxstep: f64, lo: f64) -> DtQuant {
        DtQuant {
            base: DtQuant::FRAC.map(|f| maxstep * f),
            lo,
        }
    }

    /// The step grid (4.2 step 9b): the result is the largest grid value <= h (never above
    /// the step asked for, less than a factor 2^(1/4) below it), idempotent, maxstep itself on
    /// the grid, and a step whose grid value would fall below `lo` is kept.
    #[test]
    fn rounds_down_to_the_largest_grid_value() {
        for &ms in &[1e-9, 3.3e-7, 1e-3, 0.37] {
            let g = q(ms, 1e-5 * ms);
            assert_eq!(g.round(ms), ms);
            let mut h = 1.1e-5 * ms;
            while h < 40.0 * ms {
                let r = g.round(h);
                assert!(r <= h, "ms {ms} h {h} r {r}");
                assert!(
                    r * 1.189_207_115_002_721 > h,
                    "not the largest: ms {ms} h {h} r {r}"
                );
                assert_eq!(g.round(r), r, "idempotent");
                assert_eq!(g.round(f64::from_bits(r.to_bits() + 1)), r);
                assert!(g.round(f64::from_bits(r.to_bits() - 1)) < r);
                h *= 1.0371;
            }
            assert_eq!(g.round(0.5e-5 * ms), 0.5e-5 * ms, "below lo: kept");
            assert!(g.round(f64::NAN).is_nan());
            assert_eq!(g.round(0.0), 0.0);
        }
    }
}

#[cfg(test)]
mod g2_floor_tests {
    use super::{g2_retry_repeats, g2_retry_step};

    #[test]
    fn retry_repeats_only_at_order_1_at_or_below_the_floor() {
        let floor = 2e-12;
        // above twice the floor: the retry halves the step
        assert_eq!(g2_retry_step(1e-11, floor), 5e-12);
        assert!(!g2_retry_repeats(1, 1e-11, floor));
        // between the floor and twice the floor: the retry uses the floor (a different step)
        assert_eq!(g2_retry_step(3e-12, floor), floor);
        assert!(!g2_retry_repeats(1, 3e-12, floor));
        // at or below the floor: the retry is the same step
        assert!(g2_retry_repeats(1, floor, floor));
        assert!(g2_retry_repeats(1, 1e-18, floor));
        // order 2: the retry differs in order
        assert!(!g2_retry_repeats(2, 1e-18, floor));
    }
}

#[cfg(test)]
mod crawl_warn_tests {
    use super::{crawl_warn_due, crawl_warning};
    use fs_spec::guards::G6_DC_CRAWL_POINTS;

    #[test]
    fn due_once_at_the_bound() {
        assert_eq!(G6_DC_CRAWL_POINTS, 50_000);
        assert!(!crawl_warn_due(G6_DC_CRAWL_POINTS - 1, false));
        assert!(crawl_warn_due(G6_DC_CRAWL_POINTS, false));
        assert!(crawl_warn_due(u32::MAX, false));
        // once per run: never again after the first
        assert!(!crawl_warn_due(G6_DC_CRAWL_POINTS, true));
        assert!(!crawl_warn_due(u32::MAX, true));
    }

    #[test]
    fn warning_text_is_stable() {
        let w = crawl_warning(50_000, 1e-14, 2.5e-6, 3e-19, 1e-4);
        assert!(w.starts_with("WARNING: G6 crawl: 50000 consecutive accepted points"));
        assert!(w.contains("t = 2.500000e-6 s"));
        assert!(w.contains("tstop 1.000000e-4 s"));
        assert!(!w.to_lowercase().contains("wrong"));
    }
}

#[cfg(test)]
mod g16_floor_tests {
    use super::*;

    /// A G16 step cut never goes below the G24 floor: a floor step that still fires is a bound
    /// hit (accepted), not a cut into the range where G23 rejects and G24 retries at the floor.
    #[test]
    fn the_step_cut_stops_at_the_g24_floor() {
        for t in [0.0, 1e-6, 0.5] {
            let hmin = fmax(gc::G6_HMIN, gc::G6_HMIN_REL * t);
            let floor = g24_floor(gc::G24_FLOOR_FACTOR, t);
            let lim = g16_floor(hmin, gc::G24_FLOOR_FACTOR, t);
            assert_eq!(lim, floor);
            assert!(floor > g12_stop_step(t));
            let mut c = G16Cut::new(8);
            let mut h = 20.0 * floor;
            let act = loop {
                match c.act(t, h, 11, true, 0, lim) {
                    G16Act::Cut(w) => {
                        assert!(w >= floor, "{w:e} < {floor:e}");
                        h = w;
                    }
                    a => break a,
                }
            };
            assert_eq!(act, G16Act::Bound);
            // the G24 retry of the same point, at the floor, is not cut either
            assert_eq!(c.act(t, floor, 11, true, 0, lim), G16Act::Bound);
            // `fs_g24=0`: the minimum step is the bound, as without G24
            assert_eq!(g16_floor(hmin, 0.0, t), hmin);
        }
    }
}

#[cfg(test)]
mod swloc_tests {
    use super::{swloc_loc_max, swloc_relocate};

    /// Retries of a control `c` (below 0 at the accepted point 0) that hold the flip:
    /// the count and the length of the first retry that does not, or of the jump step.
    fn retries(c: impl Fn(f64) -> f64, h0: f64, hb: f64) -> (u32, f64) {
        let (mut h, mut last, mut k) = (h0, (0.0, 0.0), 0);
        loop {
            let f = -c(0.0) / (c(h) - c(0.0));
            let (f, bisect) = swloc_relocate(k, h, f, last);
            k += 1;
            last = (h, f);
            let fh = f * h;
            if fh <= 2.0 * hb {
                return (k, h);
            }
            h = if bisect { fh } else { fh - hb };
            if c(h) < 0.0 {
                return (k, h);
            }
        }
    }

    /// A linear control needs one location; a parabola two, and the second one is exact.
    #[test]
    fn curved_controls_are_located() {
        let (k, h) = retries(|x| x - 0.3, 1.0, 1e-3);
        assert!(k == 1 && (h - 0.299).abs() < 1e-12, "{k} {h}");
        // concave: crossing at 1 - sqrt(0.5)
        let (k, h) = retries(|x| 0.5 - (1.0 - x) * (1.0 - x), 1.0, 1e-3);
        let tc = 1.0 - 0.5f64.sqrt();
        assert!(k == 2 && (h - (tc - 1e-3)).abs() < 1e-12, "{k} {h}");
    }

    /// The bound of `swloc_loc_max` holds for controls no interpolation follows: a step at any
    /// place, however close to the accepted point.
    #[test]
    fn the_retries_are_bounded() {
        for (j, hb) in [(1u8, 1e-3), (2, 1e-4), (4, 1e-6), (9, 1e-11)] {
            for tc in [0.9, 0.51, 0.3, 1e-2, 1e-4, 1e-7, 1e-10, 1e-13] {
                for top in [1e-9, 1.0, 1e9] {
                    let (k, _) = retries(|x| if x < tc { -1.0 } else { top }, 1.0, hb);
                    assert!(2 * k <= swloc_loc_max(j), "j {j} tc {tc} top {top}: {k}");
                }
            }
        }
    }
}

#[cfg(test)]
mod g24_crawl_tests {
    use super::g24_crawl_open;
    use fs_spec::guards::{G6_CRAWL_POINTS, G24_CRAWL_POINTS};

    /// The G24 floor retries stop at a quarter of the G6 crawl budget, so a floor that
    /// only cycles (seen on one deck: one retry per 17-point cycle, every point below the
    /// crawl floor) hands over to the Def Con raise with three quarters of the budget left,
    /// where the unbounded retries (one per accepted point, 2935 of them) ran into the budget.
    #[test]
    fn retries_stop_at_a_quarter_of_the_crawl_budget() {
        assert_eq!(G24_CRAWL_POINTS, 12_500);
        assert_eq!(G24_CRAWL_POINTS * 4, G6_CRAWL_POINTS);
        assert!(g24_crawl_open(0));
        assert!(g24_crawl_open(G24_CRAWL_POINTS - 1));
        assert!(!g24_crawl_open(G24_CRAWL_POINTS));
        assert!(!g24_crawl_open(u32::MAX));
        // such a cycle: 17 points per retry, all below the crawl floor
        let (cycle, mut crawl, mut retries) = (17u32, 0u32, 0u32);
        while g24_crawl_open(crawl) {
            retries += 1;
            crawl += cycle;
        }
        assert_eq!(retries, 736);
        assert!(crawl < G6_CRAWL_POINTS / 2);
    }
}

#[cfg(test)]
mod g6_law_tests {
    use super::*;

    /// A Def Con point above `G6_GMIN_MAX_LEVEL` is accepted while its shunt current
    /// estimate stays at or below `G6_GMIN_LAW_I` and rejected above it.
    #[test]
    fn law_check_accepts_small_and_rejects_large_shunt_current() {
        let gmin = 1e-12;
        let level = gc::G6_GMIN_MAX_LEVEL + 1;
        let boost = gmin * (0..=level).fold(1.0f64, |f, _| f * 2.0) - gmin;
        // level 31: boost ~4.3e-3 S
        assert!(!g6_law_rejects(boost, 1.0), "4.3 mA must pass");
        assert!(!g6_law_rejects(boost, 0.0), "no voltage, no shunt current");
        assert!(g6_law_rejects(boost, 10.0), "43 mA must be rejected");
        assert!(
            !g6_law_rejects(1.0, gc::G6_GMIN_LAW_I),
            "the limit itself passes"
        );
        assert!(g6_law_rejects(1.0, gc::G6_GMIN_LAW_I * 1.000_001));
    }
}

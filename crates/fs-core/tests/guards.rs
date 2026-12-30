//! Guards on whole runs: G2 on an inductive kick (fires, confirms, bounded),
//! must-not-degrade high-Q LC (no firings), G6 Def Con across a window where Newton converges
//! at no step ending in it, its give-up rule and safety net. All in check mode (T0 == T1).

mod common;

use common::*;
use fs_core::{ExecTier, PlanOptions, RunStats, Sim, SimError, plan_with};
use fs_dev::api::{
    Class, Decisions, Decline, DeviceKind, EvalError, Group, IterCx, IterStatus, PlanCx, States,
    StepCx, Tier,
};
use fs_ir::output::Waveforms;
use fs_ir::{Circuit, InstId, InstKind};

fn run_reg(
    c: &Circuit,
    reg: &[&'static dyn DeviceKind],
) -> Result<(Waveforms, RunStats), SimError> {
    let p = plan_with(c, &PlanOptions::default(), reg).unwrap_or_else(|d| panic!("{d:?}"));
    let mut sim = Sim::new(&p)?;
    let mut w = Waveforms::default();
    let st = sim.run_tran(ExecTier::Check, &mut w)?;
    Ok((w, st))
}

#[test]
fn g2_inductive_kick_fires_confirms_and_is_bounded() {
    // 1 A through L = 1 mH, switched off in 1 ns: v = L di/dt ~ 1e6 V across 1 MEG
    let mut b = B::new();
    b.i(
        "i1",
        "0",
        "n1",
        TWave::Pulse([1.0, 0.0, 1e-6, 1e-9, 1e-9, 1.0, f64::INFINITY]),
    );
    b.ind("l1", "n1", "0", 1e-3);
    b.r("r1", "n1", "0", 1e6);
    b.tran(0.0, 3e-6, None, false);
    let c = b.build();
    let (w, st) = run_reg(&c, REG).unwrap_or_else(|e| panic!("{e}"));
    let g = &st.guards;
    let v = &w.data[col(&w, "V(n1)")];
    let vmax = v
        .iter()
        .fold(0.0f64, |m, x| if x.abs() > m { x.abs() } else { m });
    println!("kick: |v|max {vmax:.3e}; {g:?}; points {}", st.points);
    assert!(vmax > 1e4, "the kick is real and must be kept");
    assert!(g.g2_fired >= 1, "a jump past the envelope fires G2");
    assert!(g.g2_confirmed >= 1, "the BE retry confirms the excursion");
    assert!(g.g2_fired <= 8, "bounded per node");
}

#[test]
fn high_q_lc_does_not_degrade() {
    // series RLC driven at resonance, Q = 50: the capacitor voltage grows to ~50 V (> Venv = 10 V)
    let (l, c): (f64, f64) = (1e-3, 1e-6);
    let f0 = 1.0 / (2.0 * std::f64::consts::PI * (l * c).sqrt());
    let r = (l / c).sqrt() / 50.0;
    let mut b = B::new();
    b.v("v1", "in", "0", TWave::Sin(0.0, 1.0, f0));
    b.r("r1", "in", "a", r);
    b.ind("l1", "a", "b", l);
    b.cap("c1", "b", "0", c);
    b.tran(0.0, 10e-3, None, false);
    let ckt = b.build();
    let (w, st) = run_reg(&ckt, REG).unwrap_or_else(|e| panic!("{e}"));
    let v = &w.data[col(&w, "V(b)")];
    let vmax = v
        .iter()
        .fold(0.0f64, |m, x| if x.abs() > m { x.abs() } else { m });
    println!(
        "high-Q LC: |vC|max {vmax:.2}; {:?}; points {}",
        st.guards, st.points
    );
    assert!(
        vmax > 35.0 && vmax < 52.0,
        "resonant build-up to ~Q*V, got {vmax}"
    );
    assert_eq!(st.guards.g2_fired, 0);
    assert_eq!(st.guards.g3_fired, 0);
    assert_eq!(st.guards.g5_blocked, 0);
    assert_eq!(st.guards.g6_entries, 0);
    // unchecked-step counters (reporting only): nothing unchecked; the node maximum covers the
    // resonant build-up, ~50x the 1 V source scale
    let u = &st.unchecked;
    assert_eq!((u.points, u.time, u.step_max), (0, 0.0, 0.0), "{u:?}");
    assert_eq!(u.src_scale, 1.0);
    assert!(u.node_abs_max >= vmax, "{} vs {vmax}", u.node_abs_max);
}

/// A conductance to ground (marker kind Jfet) that reports NONCON (limiting) whenever an
/// attempted step ends inside a window `[ta + k*period, tb + k*period]` (k = 0 only without a
/// period) with a step larger than `hlim`, and (`lte_end > ta`) limits the step through
/// `Group::trunc` to `lte_lim` for points in `[ta, lte_end]`. With `hlim = 0`, Newton never
/// converges at a point inside a window: the step control cuts towards the window's start
/// until it falls below `G6_HMIN`, and only the Def Con step (1e-9 s or maxstep) jumps over it.
struct Window {
    ta: f64,
    tb: f64,
    period: f64,
    hlim: f64,
    lte_start: f64,
    lte_end: f64,
    lte_lim: f64,
    /// One more breakpoint (0: none), posted while `t` lies before it.
    bk2: f64,
}
struct WinGroup {
    cells: Vec<[u32; 1]>,
    w: &'static Window,
    /// `Group::defcon_gmin_vmax` (law check; 0: no shunt current)
    vmax: f64,
}
impl DeviceKind for &'static Window {
    fn key(&self) -> &'static str {
        "test:window"
    }
    fn handles(&self, ir: &Circuit, inst: InstId) -> bool {
        ir.instances[inst as usize].kind == InstKind::Jfet
    }
    fn plan(
        &self,
        insts: &[InstId],
        cx: &mut dyn PlanCx,
    ) -> Result<Option<Box<dyn Group>>, Decline> {
        let mut cells = Vec::new();
        for &i in insts {
            let a = cx.circuit().instances[i as usize].terminals[0];
            cells.push([cx.matrix(i, a, a, Class::Iter)]);
        }
        Ok(Some(Box::new(WinGroup {
            cells,
            w: self,
            vmax: 0.0,
        })))
    }
}
/// A window whose group reports `defcon_gmin_vmax = .1` (law check).
struct Shunted(&'static Window, f64);
impl DeviceKind for Shunted {
    fn key(&self) -> &'static str {
        "test:window-shunted"
    }
    fn handles(&self, ir: &Circuit, inst: InstId) -> bool {
        (&self.0).handles(ir, inst)
    }
    fn plan(
        &self,
        insts: &[InstId],
        cx: &mut dyn PlanCx,
    ) -> Result<Option<Box<dyn Group>>, Decline> {
        let mut cells = Vec::new();
        for &i in insts {
            let a = cx.circuit().instances[i as usize].terminals[0];
            cells.push([cx.matrix(i, a, a, Class::Iter)]);
        }
        Ok(Some(Box::new(WinGroup {
            cells,
            w: self.0,
            vmax: self.1,
        })))
    }
}
impl Window {
    fn inside(&self, t: f64) -> bool {
        let rel = t - self.ta;
        if rel <= 0.0 {
            return false;
        }
        let rel = if self.period > 0.0 {
            rel - (rel / self.period).floor() * self.period
        } else {
            rel
        };
        rel <= self.tb - self.ta
    }
}
impl Group for WinGroup {
    fn memory(&self) -> fs_dev::memory::Memory {
        fs_dev::memory::Memory::Refused("a part of the tests")
    }
    fn defcon_gmin_vmax(&self, _x: &[f64]) -> Option<f64> {
        Some(self.vmax)
    }
    fn eval_iter(
        &mut self,
        _tier: Tier,
        cx: &IterCx,
        _x: &[f64],
        _st: &mut States,
        out: &mut [f64],
        _dec: &mut Decisions,
    ) -> Result<IterStatus, EvalError> {
        for c in &self.cells {
            out[c[0] as usize] = 1e-3;
        }
        let s = cx.step;
        let bad = s.h > self.w.hlim && self.w.inside(s.t);
        Ok(IterStatus {
            noncon: bad as u32,
            ..IterStatus::default()
        })
    }
    /// The window starts are breakpoints: steps land on them, then every step ending inside
    /// the window fails.
    fn breakpoints(&mut self, cx: &StepCx, sink: &mut dyn FnMut(f64)) {
        let w = self.w;
        if w.bk2 > cx.t {
            sink(w.bk2);
        }
        let next = if cx.t < w.ta {
            w.ta
        } else if w.period > 0.0 {
            w.ta + ((cx.t - w.ta) / w.period).floor() * w.period + w.period
        } else {
            return;
        };
        sink(next);
    }
    fn trunc(&self, cx: &StepCx, _x: &[f64], _st: &States) -> f64 {
        if cx.t >= self.w.lte_start && cx.t <= self.w.lte_end {
            self.w.lte_lim
        } else {
            f64::INFINITY
        }
    }
}

fn window_circuit() -> Circuit {
    window_circuit_tran(0.1, None)
}

fn window_circuit_tran(tstop: f64, tmax: Option<f64>) -> Circuit {
    let mut b = B::new();
    b.v("v1", "in", "0", TWave::Sin(0.0, 1.0, 1.0 / tstop));
    b.r("r1", "in", "a", 1e3);
    b.cap("c1", "a", "0", 1e-6 * tstop / 0.1);
    b.r("r2", "a", "0", 1e3);
    b.tran(0.0, tstop, tmax, false);
    let mut c = b.build();
    let mut m = c.instances[3].clone();
    m.name = "x1".into();
    m.kind = InstKind::Jfet;
    m.params.clear();
    c.instances.push(m);
    c
}

// tstop 0.1: maxstep ~ 9.8e-5, Def Con step 1e-9.
/// A Newton window of 1e-10 s at 50 ms in which no step can end, in a region where the LTE
/// asks for 1e-12 s steps: the step control cuts towards the window start below G6_HMIN, one
/// Def Con step (1e-9 s, no LTE test) jumps over it.
static WIN_OK: Window = Window {
    ta: 0.05,
    tb: 0.05 + 1e-10,
    period: 0.0,
    hlim: 0.0,
    lte_start: 0.05 - 1e-11,
    lte_end: 0.05 + 2e-9,
    lte_lim: 1e-12,
    bk2: 0.0,
};
/// A window of 1e-7 s: longer than the Def Con step (1e-9 s), so the first G6_ESCALATE_AFTER
/// raises all fail; the escalated raises (1e-9 * 2^k) cross it at k = 7 (1.28e-7 s). The LTE
/// region ends with the window (as WIN_OK's ends just past its jump): an LTE that asks for
/// 1e-12 s steps after the crossing would end the run at the step-floor budget instead.
static WIN_LONG: Window = Window {
    ta: 0.05,
    tb: 0.05 + 1e-7,
    period: 0.0,
    hlim: 0.0,
    lte_start: 0.05 - 1e-11,
    lte_end: 0.05 + 1e-7,
    lte_lim: 1e-12,
    bk2: 0.0,
};
/// A window of 1e-3 s: longer than maxstep (~9.8e-5 s at tstop 0.1), which caps every raise
/// step, escalated or not: no step size rescues it, LTspice's 50 raises end the run.
static WIN_STUCK: Window = Window {
    ta: 0.05,
    tb: 0.05 + 1e-3,
    period: 0.0,
    hlim: 0.0,
    lte_start: 0.05 - 1e-11,
    lte_end: 0.05 + 1e-6,
    lte_lim: 1e-12,
    bk2: 0.0,
};
/// A Newton window that converges at steps <= 4e-16 (above G6_HMIN): plain step control
/// crosses it with small steps, no Def Con (LTspice has no larger floor).
static WIN_SMALL: Window = Window {
    ta: 0.05,
    tb: 0.05 + 4e-15,
    period: 0.0,
    hlim: 4e-16,
    lte_start: 0.05 - 1e-12,
    lte_end: 0.05 + 1e-12,
    lte_lim: 1e-15,
    bk2: 0.0,
};
/// tstop 1 us (maxstep 9.8e-10 < 1e-9: the Def Con step is maxstep): a 1e-11 s window every
/// 1.5 ns needs one Def Con point each (~0.98 ns of the 1.5 ns); 50 % of tstop of uncontrolled
/// time is spent after ~0.77 us.
static WIN_PERIODIC: Window = Window {
    ta: 1e-8,
    tb: 1e-8 + 1e-11,
    period: 1.5e-9,
    hlim: 0.0,
    lte_start: 0.0,
    lte_end: 0.0,
    lte_lim: 0.0,
    bk2: 0.0,
};
static REG_WIN_OK: &[&dyn DeviceKind] = &[&fs_dev::resistor::Resistor, &TVsrc, &TCap, &&WIN_OK];
static REG_WIN_LONG: &[&dyn DeviceKind] = &[&fs_dev::resistor::Resistor, &TVsrc, &TCap, &&WIN_LONG];
static REG_WIN_STUCK: &[&dyn DeviceKind] =
    &[&fs_dev::resistor::Resistor, &TVsrc, &TCap, &&WIN_STUCK];
static REG_WIN_SMALL: &[&dyn DeviceKind] =
    &[&fs_dev::resistor::Resistor, &TVsrc, &TCap, &&WIN_SMALL];
static REG_WIN_PERIODIC: &[&dyn DeviceKind] =
    &[&fs_dev::resistor::Resistor, &TVsrc, &TCap, &&WIN_PERIODIC];

/// G6 = LTspice's Def Con: the step control cuts towards the window
/// down to `G6_HMIN`, then one Def Con raise jumps 1e-9 s over the window; the point is
/// accepted without the LTE test and counted, and the interval is logged.
#[test]
fn g6_defcon_crosses_a_window() {
    let (w, st) = run_reg(&window_circuit(), REG_WIN_OK).unwrap_or_else(|e| panic!("{e}"));
    let g = &st.guards;
    println!(
        "defcon: {g:?}; points {} rejected {}",
        st.points, st.rejected
    );
    assert_eq!(g.g6_entries, 1);
    assert!(g.g6_points >= 1 && g.g6_raises >= 1);
    assert_eq!(g.g6_uncontrolled, g.g6_points);
    assert_eq!(g.defcon_all.len(), 1);
    let (from, to) = g.defcon_all[0];
    assert!(
        (0.05 - 1e-9..=0.05).contains(&from) && to > 0.05 + 1e-10,
        "interval {from:e}..{to:e}"
    );
    // the Def Con point: a step of exactly G6_DEFCON_STEP across the window
    let jump = w
        .scale
        .windows(2)
        .find(|p| p[0] <= 0.05 && p[1] > 0.05 + 1e-10)
        .map(|p| p[1] - p[0])
        .expect("a step over the window");
    assert!(
        (jump - fs_spec::guards::G6_DEFCON_STEP).abs() < 1e-16,
        "{jump:e}"
    );
    // no step below the minimum (G6_HMIN, at t = 0.05 G6_HMIN_REL * t)
    let hmin = w
        .scale
        .windows(2)
        .map(|p| p[1] - p[0])
        .fold(f64::INFINITY, fs_spec::fmin);
    assert!(hmin >= fs_spec::guards::G6_HMIN * (1.0 - 1e-6), "{hmin:e}");
    assert!(g.g6_raises >= 1);
    assert_eq!(*w.scale.last().unwrap(), 0.1);
}

/// Raise escalation (G6): a window longer than the Def Con step makes the first
/// G6_ESCALATE_AFTER raises fail; raise n > AFTER uses G6_DEFCON_STEP * 2^(n - AFTER), so the
/// first raise whose step exceeds the window crosses it, well before the 50-raise limit.
#[test]
fn g6_defcon_escalates_over_a_long_window() {
    use fs_spec::guards::{G6_DEFCON_STEP, G6_ESCALATE_AFTER, G6_MAX_RAISES};
    let w_len = WIN_LONG.tb - WIN_LONG.ta;
    let r = run_reg(&window_circuit(), REG_WIN_LONG);
    if let Err(e) = &r {
        panic!("expected the escalated raise to cross the window, got {e:?}");
    }
    let (w, st) = r.unwrap();
    let g = &st.guards;
    println!(
        "escalation: {g:?}; points {} rejected {}",
        st.points, st.rejected
    );
    // smallest k with G6_DEFCON_STEP * 2^k > window length (k = 7 here)
    let mut k = 0u32;
    let mut step = G6_DEFCON_STEP;
    while step <= w_len {
        step *= 2.0;
        k += 1;
    }
    assert!(k >= 1 && G6_ESCALATE_AFTER + k < G6_MAX_RAISES, "k {k}");
    assert_eq!(g.g6_entries, 1);
    assert_eq!(g.g6_raises, u64::from(G6_ESCALATE_AFTER + k));
    assert_eq!(g.defcon_all.len(), 1);
    let (from, to) = g.defcon_all[0];
    assert!(
        (0.05 - 1e-9..=0.05).contains(&from) && to > WIN_LONG.tb,
        "interval {from:e}..{to:e}"
    );
    // the crossing point: a step of G6_DEFCON_STEP * 2^k from the window start (up to the
    // rounding of t + h at t = 0.05)
    let jump = w
        .scale
        .windows(2)
        .find(|p| p[0] <= WIN_LONG.ta && p[1] > WIN_LONG.tb)
        .map(|p| p[1] - p[0])
        .expect("a step over the window");
    assert!(
        (jump - step).abs() <= 4.0 * f64::EPSILON * WIN_LONG.tb,
        "{jump:e} vs {step:e}"
    );
    assert_eq!(*w.scale.last().unwrap(), 0.1);
}

/// G6 law check, accept and reject side by side: WIN_LONG is crossed by raise
/// G6_ESCALATE_AFTER + 7 = 32, a gmin level above G6_GMIN_MAX_LEVEL (30), boost
/// gmin * (2^33 - 1) ~ 8.6e-3 S. With 1 V across the shunt (8.6 mA <= G6_GMIN_LAW_I) the Def Con
/// point is accepted (no law reject); with 10 V (86 mA) every point above the cap is rejected
/// and the interval ends at the 50-raise limit ("Timestep too small").
static SHUNT_1V: Shunted = Shunted(&WIN_LONG, 1.0);
static SHUNT_10V: Shunted = Shunted(&WIN_LONG, 10.0);
static REG_SHUNT_1V: &[&dyn DeviceKind] = &[&fs_dev::resistor::Resistor, &TVsrc, &TCap, &SHUNT_1V];
static REG_SHUNT_10V: &[&dyn DeviceKind] =
    &[&fs_dev::resistor::Resistor, &TVsrc, &TCap, &SHUNT_10V];
#[test]
fn g6_law_check_accepts_small_and_rejects_large_shunt_above_the_cap() {
    use fs_spec::guards::{G6_GMIN_MAX_LEVEL, G6_MAX_RAISES};
    let (_, st) = run_reg(&window_circuit(), REG_SHUNT_1V)
        .unwrap_or_else(|e| panic!("1 V: expected the level-32 point to be accepted, got {e:?}"));
    let g = &st.guards;
    assert!(g.g6_gmin_level > G6_GMIN_MAX_LEVEL, "{g:?}");
    assert_eq!(g.g6_law_rejects, 0, "{g:?}");
    assert_eq!(g.g6_gmin_capped, 0, "{g:?}");
    assert_eq!(g.g6_points, 1, "{g:?}");
    let p = plan_with(&window_circuit(), &PlanOptions::default(), REG_SHUNT_10V)
        .unwrap_or_else(|d| panic!("{d:?}"));
    let mut sim = Sim::new(&p).unwrap();
    let mut w = Waveforms::default();
    match sim.run_tran(ExecTier::Check, &mut w) {
        Err(SimError::TimestepTooSmall { .. }) => {}
        other => panic!("10 V: expected Timestep too small, got {other:?}"),
    }
    let g = &sim.last_stats().expect("partial statistics").guards;
    assert!(g.g6_law_rejects >= 1, "{g:?}");
    assert_eq!(g.g6_raises, u64::from(G6_MAX_RAISES) + 1, "{g:?}");
}

/// LTspice's give-up rule: more than 50 raises in one interval end the run with "Timestep too
/// small" (an external deck: 50 '+' then "Time step too small"). The window is longer than maxstep,
/// so no raise (escalated or not) can cross it.
#[test]
fn g6_defcon_gives_up_after_50_raises() {
    let c = window_circuit();
    let p =
        plan_with(&c, &PlanOptions::default(), REG_WIN_STUCK).unwrap_or_else(|d| panic!("{d:?}"));
    let mut sim = Sim::new(&p).unwrap();
    let mut w = Waveforms::default();
    match sim.run_tran(ExecTier::Check, &mut w) {
        Err(SimError::TimestepTooSmall { t, h, .. }) => {
            assert!((0.05 - 1e-6..=0.05).contains(&t), "{t}");
            // below the minimum step at t (max(G6_HMIN, G6_HMIN_REL * t))
            assert!(h < fs_spec::guards::G6_HMIN_REL * t, "{h:e}");
        }
        other => panic!("expected Timestep too small, got {other:?}"),
    }
    let st = sim.last_stats().expect("partial statistics");
    assert_eq!(st.guards.g6_entries, 1);
    assert_eq!(
        st.guards.g6_raises,
        u64::from(fs_spec::guards::G6_MAX_RAISES) + 1
    );
}

/// (G6, breakpoint sliver): a breakpoint at 50 us that lies a sliver
/// (1.95e-17 s, the rounding residue seen on an external deck) after the window start the step
/// landed on. Step 11 lands on the breakpoint with that sliver step, which ends inside the
/// window and fails at every size; minbreak (1e-18 s at tmax 1e-8) and the minimum step at t
/// (G6_HMIN) are below the sliver, so the breakpoint is not reached. A raise clamped to the
/// breakpoint would retry the failed sliver step until the 50-raise limit ends the run
/// ("Timestep too small"); with G6_BK_SLIVER_REL the raise counts the breakpoint as reached
/// and steps across it (one Def Con step of G6_DEFCON_STEP).
static WIN_SLIVER: Window = Window {
    ta: 5e-5 - 1.95e-17,
    tb: 5e-5,
    period: 0.0,
    hlim: 0.0,
    lte_start: 0.0,
    lte_end: 0.0,
    lte_lim: 0.0,
    bk2: 5e-5,
};
static REG_WIN_SLIVER: &[&dyn DeviceKind] =
    &[&fs_dev::resistor::Resistor, &TVsrc, &TCap, &&WIN_SLIVER];

#[test]
fn g6_raise_steps_across_a_breakpoint_sliver() {
    let c = window_circuit_tran(1e-4, Some(1e-8));
    let (w, st) = run_reg(&c, REG_WIN_SLIVER).unwrap_or_else(|e| panic!("{e}"));
    let g = &st.guards;
    println!(
        "sliver: {g:?}; points {} rejected {}",
        st.points, st.rejected
    );
    assert_eq!(g.g6_bk_cross, 1);
    let first = g.g6_bk_cross_first.expect("the t of the crossing");
    assert_eq!(first, WIN_SLIVER.ta);
    assert_eq!(g.g6_entries, 1);
    // one raise: the first raise crosses the window (no retry of the sliver step)
    assert_eq!(g.g6_raises, 1);
    // no point inside the window (ta, tb]: the step from ta is the Def Con step across it
    assert!(
        !w.scale
            .iter()
            .any(|&t| t > WIN_SLIVER.ta && t <= WIN_SLIVER.tb)
    );
    let jump = w
        .scale
        .windows(2)
        .find(|p| p[0] == WIN_SLIVER.ta)
        .map(|p| p[1] - p[0])
        .expect("a step from the window start");
    assert!(
        (jump - fs_spec::guards::G6_DEFCON_STEP).abs() < 1e-20,
        "{jump:e}"
    );
    assert_eq!(*w.scale.last().unwrap(), 1e-4);
}

/// A window that converges at steps above `G6_HMIN`: LTspice-like step control crosses it with
/// small steps (no step floor at `1e-5*maxstep`, no Def Con).
#[test]
fn small_steps_cross_a_window_without_defcon() {
    let (w, st) = run_reg(&window_circuit(), REG_WIN_SMALL).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(st.guards.g6_entries, 0, "{:?}", st.guards);
    let small = w
        .scale
        .windows(2)
        .filter(|p| p[1] > 0.05 && p[1] <= 0.05 + 4e-15)
        .count();
    assert!(small >= 10, "{small} points in the window");
    assert_eq!(*w.scale.last().unwrap(), 0.1);
}

/// Safety net (an earlier bound, kept): the simulated time accepted without error control
/// per analysis is at most `G6_UNCONTROLLED_FRACTION` of tstop; the run fails with the named
/// bound and keeps partial statistics.
#[test]
fn g6_defcon_uncontrolled_time_bound() {
    let c = window_circuit_tran(1e-6, None);
    let p = plan_with(&c, &PlanOptions::default(), REG_WIN_PERIODIC)
        .unwrap_or_else(|d| panic!("{d:?}"));
    let mut sim = Sim::new(&p).unwrap();
    let mut w = Waveforms::default();
    let r = sim.run_tran(ExecTier::Check, &mut w);
    let st = sim
        .last_stats()
        .expect("partial statistics of the failed run");
    println!("{r:?}; {:?}", st.guards);
    let lim = fs_spec::guards::G6_UNCONTROLLED_FRACTION * 1e-6;
    match r {
        Err(SimError::RescueBudget { t, bound, .. }) => {
            assert_eq!(bound, "uncontrolled time per analysis");
            assert!(t > 0.5e-6 && t < 1e-6, "{t}");
            assert_eq!(st.final_time, t);
        }
        other => panic!("expected the Def Con budget error, got {other:?}"),
    }
    // the bound is checked before the point that crosses it is accepted
    assert!(st.guards.g6_uncontrolled_time > lim);
    assert!(st.guards.g6_uncontrolled_time <= lim + 1e-9);
}

/// A 1e-11 s Newton window every 4 ns from 10 ns on (tstop 8 us, Def Con step 1e-9 s): one Def
/// Con point per period, 25 % of the time uncontrolled (below the 50 % bound), ~5 points per
/// period (1 % of the points is far below 1000).
static WIN_PERIODIC_POINTS: Window = Window {
    ta: 1e-8,
    tb: 1e-8 + 1e-11,
    period: 4e-9,
    hlim: 0.0,
    lte_start: 0.0,
    lte_end: 0.0,
    lte_lim: 0.0,
    bk2: 0.0,
};
static REG_WIN_PERIODIC_POINTS: &[&dyn DeviceKind] = &[
    &fs_dev::resistor::Resistor,
    &TVsrc,
    &TCap,
    &&WIN_PERIODIC_POINTS,
];

/// G6 has no bound on the number of Def Con points (was
/// `max(1000, 1 %)` per analysis): a run whose Def Con points recur
/// periodically completes past 1000 of them, with its uncontrolled time inside the time bound.
#[test]
fn g6_defcon_uncontrolled_points_unbounded() {
    let c = window_circuit_tran(8e-6, None);
    let p = plan_with(&c, &PlanOptions::default(), REG_WIN_PERIODIC_POINTS)
        .unwrap_or_else(|d| panic!("{d:?}"));
    let mut sim = Sim::new(&p).unwrap();
    let mut w = Waveforms::default();
    let r = sim.run_tran(ExecTier::Check, &mut w);
    let st = sim.last_stats().expect("statistics");
    println!("{r:?}; points {}; {:?}", st.points, st.guards);
    r.unwrap_or_else(|e| panic!("expected a completed run, got {e:?}"));
    assert!(
        st.guards.g6_uncontrolled > 1000,
        "{}",
        st.guards.g6_uncontrolled
    );
    assert!(
        st.guards.g6_uncontrolled_time < fs_spec::guards::G6_UNCONTROLLED_FRACTION * st.final_time
    );
}

/// From 1 us on every step longer than 1e-12 s fails Newton (tstop 10 us): about every 8th point
/// costs a failed attempt of `itl4` iterations (above the step floor, so no Def Con and no point
/// bound fires); the run would take ~2e7 points to tstop (865M iterations at itl4 = 300, 41 per
/// point, finishes: the bound is not meant for that; itl4 = 5000, ~620 per point, is still below
/// the bound like the LTspice-matching Def Con chatter decks of `e2e_defcon`, up to 1224 per
/// point). The test uses itl4 = 100000 (~12500 per point; the original runaway spent ~19000).
static WIN_NEWTON_WORK: Window = Window {
    ta: 1e-6,
    tb: 1e-5,
    period: 0.0,
    hlim: 1e-12,
    lte_start: 0.0,
    lte_end: 0.0,
    lte_lim: 0.0,
    bk2: 0.0,
};
static REG_WIN_NEWTON_WORK: &[&dyn DeviceKind] = &[
    &fs_dev::resistor::Resistor,
    &TVsrc,
    &TCap,
    &&WIN_NEWTON_WORK,
];

/// G6 safety net: more than `max(G6_NW_MIN, G6_NW_PER_POINT *
/// points)` Newton iterations in one transient analysis end the run with the named bound,
/// checked before every attempt (overshoot at most one attempt), with partial statistics.
#[test]
fn g6_newton_work_bound() {
    use fs_spec::guards::{G6_NW_MIN, G6_NW_PER_POINT};
    let mut c = window_circuit_tran(1e-5, None);
    let itl4 = 100_000u32;
    c.options.itl4 = Some(itl4);
    let p = plan_with(&c, &PlanOptions::default(), REG_WIN_NEWTON_WORK)
        .unwrap_or_else(|d| panic!("{d:?}"));
    let mut sim = Sim::new(&p).unwrap();
    let mut w = Waveforms::default();
    let r = sim.run_tran(ExecTier::T1, &mut w);
    let st = sim.last_stats().expect("partial statistics");
    let nw = st.iterations - st.op_iterations;
    println!(
        "{r:?}; points {} tran iterations {nw} newton failures {}; {:?}",
        st.points, st.newton_failures, st.guards
    );
    match r {
        Err(SimError::RescueBudget { t, bound, .. }) => {
            assert_eq!(bound, "Newton work per analysis");
            assert!(t > 1e-6 && t < 1e-5, "{t}");
            assert_eq!(st.final_time, t);
        }
        other => panic!("expected the Newton work bound, got {other:?}"),
    }
    // the bound at the firing attempt; overshoot at most that one attempt (`itl4` iterations)
    let bound = fs_spec::fmax(G6_NW_MIN as f64, G6_NW_PER_POINT * st.points as f64);
    assert!(
        nw as f64 > bound && nw as f64 <= bound + itl4 as f64,
        "{nw} vs bound {bound}"
    );
    assert_eq!(st.guards.g6_points, 0, "no Def Con on the way");
}

/// From 1 us to 2 us the LTE asks for 1e-20 s steps (below G6_HMIN): every normally controlled
/// attempt is rejected, so one Def Con interval never ends; each raise gains one Def Con step
/// (maxstep 1e-9 s), 32 maxsteps are reached after 33 raises (below the 50-raise give-up).
static WIN_LTE_SPAN: Window = Window {
    ta: 1.0,
    tb: 1.0 + 1e-10,
    period: 0.0,
    hlim: 0.0,
    lte_start: 1e-6,
    lte_end: 2e-6,
    lte_lim: 1e-20,
    bk2: 0.0,
};
static REG_WIN_LTE_SPAN: &[&dyn DeviceKind] =
    &[&fs_dev::resistor::Resistor, &TVsrc, &TCap, &&WIN_LTE_SPAN];

/// G6 safety net (test): one Def Con interval longer than
/// `G6_MAX_SPAN_MAXSTEPS` maxsteps ends the run with the named bound.
#[test]
fn g6_defcon_interval_length_bound() {
    let c = window_circuit_tran(1e-5, Some(1e-9));
    let p = plan_with(&c, &PlanOptions::default(), REG_WIN_LTE_SPAN)
        .unwrap_or_else(|d| panic!("{d:?}"));
    let mut sim = Sim::new(&p).unwrap();
    let mut w = Waveforms::default();
    let r = sim.run_tran(ExecTier::Check, &mut w);
    let st = sim.last_stats().expect("partial statistics");
    println!("{r:?}; points {}; {:?}", st.points, st.guards);
    let span = fs_spec::guards::G6_MAX_SPAN_MAXSTEPS * 1e-9;
    match r {
        Err(SimError::RescueBudget { t, bound, .. }) => {
            assert_eq!(bound, "Def Con interval length");
            // the interval starts at the first rejected point after 1 us; the bound fires at
            // the Def Con point that ends 32 maxsteps after it (up to round-off in t)
            assert!((t - (1e-6 + span)).abs() < 2e-9, "{t}");
        }
        other => panic!("expected the Def Con interval bound, got {other:?}"),
    }
    let n = fs_spec::guards::G6_MAX_SPAN_MAXSTEPS as u64;
    assert!(
        (n..=n + 1).contains(&st.guards.g6_points),
        "{:?}",
        st.guards
    );
    assert_eq!(st.guards.g6_entries, 1);
    assert!(st.guards.g6_raises <= u64::from(fs_spec::guards::G6_MAX_RAISES));
    assert_eq!(st.guards.g6_uncontrolled, st.guards.g6_points);
}

/// The G6 rescue must not grow the step without error control (the silent-wrong
/// class of the old rescue, which doubled `h` at order 1 after every unchecked point up to
/// maxstep and erased a ring on an external deck). A 6 ns LC ring (Q ~ 1e4, LTE-controlled at
/// ~0.12 T, tmax 10 ns) and, on a separate node, a Newton window at 10 T that no step can end
/// in: one Def Con raise jumps 1e-9 s over it. Exactly one point is accepted without the LTE
/// test, the G6 detector flags it (the LTE test would have rejected it), the steps after it
/// are LTE-controlled again (resolved: <= 0.2 T), and the ring keeps the amplitude one backward
/// Euler step of 1e-9 s leaves (|1/(1 + j w h)| = 0.69); doubling unchecked steps would leave
/// < 0.4 (BE^2). LTspice on the same deck (tests/decks/g6/ring6n-tm_sw2.net, its own trigger)
/// holds 1e-9 s for 7 steps and keeps 0.075 (G6, measured deviation).
static WIN_RING: Window = Window {
    ta: 6e-8,
    tb: 6e-8 + 1e-10,
    period: 0.0,
    hlim: 0.0,
    lte_start: 0.0,
    lte_end: 0.0,
    lte_lim: 0.0,
    bk2: 0.0,
};
/// The control: the same circuit, the window beyond tstop.
static WIN_RING_OFF: Window = Window {
    ta: 1.0,
    tb: 1.0 + 1e-10,
    period: 0.0,
    hlim: 0.0,
    lte_start: 0.0,
    lte_end: 0.0,
    lte_lim: 0.0,
    bk2: 0.0,
};
static REG_RING: &[&dyn DeviceKind] = &[
    &fs_dev::resistor::Resistor,
    &TVsrc,
    &TCap,
    &TInd,
    &&WIN_RING,
];
static REG_RING_OFF: &[&dyn DeviceKind] = &[
    &fs_dev::resistor::Resistor,
    &TVsrc,
    &TCap,
    &TInd,
    &&WIN_RING_OFF,
];

fn ring_window_circuit() -> Circuit {
    let t = 6e-9;
    let l = 1e-6;
    let c = t * t / (4.0 * std::f64::consts::PI * std::f64::consts::PI * l);
    let mut b = B::new();
    b.v(
        "v1",
        "in",
        "0",
        TWave::Pulse([0.0, 1.0, 0.0, 3e-11, 3e-11, 1.0, 2.0]),
    );
    b.r("r1", "in", "a", 0.10472);
    b.ind("l1", "a", "c", l);
    b.cap("c1", "c", "0", c);
    b.v("v2", "p", "0", TWave::Dc(1.0));
    b.r("r2", "p", "w", 1e3);
    let r3 = b.r("r3", "w", "0", 1e3);
    b.tran(0.0, 2.4e-7, Some(1e-8), false);
    let mut ckt = b.build();
    let mut m = ckt.instances[r3 as usize].clone();
    m.name = "x1".into();
    m.kind = InstKind::Jfet;
    m.params.clear();
    ckt.instances.push(m);
    ckt
}

/// Mean of the parabolically refined local maxima of |v - 1| with the peak in [lo, hi).
fn ring_env(t: &[f64], v: &[f64], lo: f64, hi: f64) -> f64 {
    let a: Vec<f64> = v.iter().map(|x| (x - 1.0).abs()).collect();
    let mut pk = Vec::new();
    for i in 1..t.len() - 1 {
        if t[i] >= lo && t[i] < hi && a[i] >= a[i - 1] && a[i] > a[i + 1] {
            let (x0, x1, x2) = (t[i - 1] - t[i], 0.0, t[i + 1] - t[i]);
            let (y0, y1, y2) = (a[i - 1], a[i], a[i + 1]);
            let d = (x0 - x1) * (x0 - x2) * (x1 - x2);
            let qa = (x2 * (y1 - y0) + x1 * (y0 - y2) + x0 * (y2 - y1)) / d;
            let qb = (x2 * x2 * (y0 - y1) + x1 * x1 * (y2 - y0) + x0 * x0 * (y1 - y2)) / d;
            let qc =
                (x1 * x2 * (x1 - x2) * y0 + x2 * x0 * (x2 - x0) * y1 + x0 * x1 * (x0 - x1) * y2)
                    / d;
            let p = if qa < 0.0 {
                qc - qb * qb / (4.0 * qa)
            } else {
                y1
            };
            pk.push(fs_spec::fmax(p, y1));
        }
    }
    assert!(pk.len() >= 2, "{} peaks in [{lo:e}, {hi:e})", pk.len());
    pk.iter().sum::<f64>() / pk.len() as f64
}

#[test]
fn g6_defcon_does_not_grow_unchecked_steps_on_a_ring() {
    let (period, ta) = (6e-9, 6e-8);
    let ckt = ring_window_circuit();
    let (w, st) = run_reg(&ckt, REG_RING).unwrap_or_else(|e| panic!("{e}"));
    let (wc, sc) = run_reg(&ckt, REG_RING_OFF).unwrap_or_else(|e| panic!("{e}"));
    let g = &st.guards;
    println!("ring: {g:?}; points {} (control {})", st.points, sc.points);
    assert_eq!(sc.guards.g6_entries, 0);
    assert_eq!((g.g6_entries, g.g6_points, g.g6_uncontrolled), (1, 1, 1));
    // the detector flags the unchecked 1e-9 s step (its estimate also carries the collapse
    // history of 1e-18 s steps, so h/est is a flag, not a damping measure)
    assert_eq!(g.g6_lte_fail, 1);
    // unchecked-step counters (reporting only): exactly the Def Con point
    let u = &st.unchecked;
    assert_eq!(
        (u.points, u.time),
        (g.g6_uncontrolled, g.g6_uncontrolled_time),
        "{u:?}"
    );
    assert_eq!(u.step_max, g.g6_uncontrolled_time);
    assert!(g.g6_lte_worst > 2.0, "{}", g.g6_lte_worst);
    // one step over the window, then LTE-controlled steps (the ring stays resolved)
    let s = &w.scale;
    let j = s
        .iter()
        .position(|&x| x > ta + 1e-10)
        .expect("past the window");
    assert!(
        (s[j] - s[j - 1] - fs_spec::guards::G6_DEFCON_STEP).abs() < 1e-16,
        "{:e}",
        s[j] - s[j - 1]
    );
    let hmax_after = s[j..]
        .windows(2)
        .take_while(|p| p[0] < ta + 5.0 * period)
        .map(|p| p[1] - p[0])
        .fold(0.0, fs_spec::fmax);
    assert!(hmax_after <= 0.2 * period, "{hmax_after:e}");
    // amplitude after vs before, relative to the control
    let env = |w: &Waveforms| {
        let v = &w.data[col(w, "V(c)")];
        ring_env(&w.scale, v, ta + 5.0 * period, ta + 8.0 * period)
            / ring_env(&w.scale, v, ta - 3.0 * period, ta)
    };
    let kept = env(&w) / env(&wc);
    let wh = 2.0 * std::f64::consts::PI * 1e-9 / period;
    let be1 = 1.0 / (1.0 + wh * wh).sqrt();
    println!("ring kept {kept:.4} (one BE step {be1:.4})");
    assert!(kept > 0.9 * be1 && kept < 1.05, "{kept}");
}

/// A device (marker kind Jfet) whose only stamp is a zero ITER conductance on its first
/// terminal: a node reached only through it is structurally present and numerically singular.
struct ZeroG;
struct ZeroGroup {
    cells: Vec<u32>,
}
impl DeviceKind for ZeroG {
    fn key(&self) -> &'static str {
        "test:zerog"
    }
    fn handles(&self, ir: &Circuit, inst: InstId) -> bool {
        ir.instances[inst as usize].kind == InstKind::Jfet
    }
    fn plan(
        &self,
        insts: &[InstId],
        cx: &mut dyn PlanCx,
    ) -> Result<Option<Box<dyn Group>>, Decline> {
        let mut cells = Vec::new();
        for &i in insts {
            let a = cx.circuit().instances[i as usize].terminals[0];
            cells.push(cx.matrix(i, a, a, Class::Iter));
        }
        Ok(Some(Box::new(ZeroGroup { cells })))
    }
}
impl Group for ZeroGroup {
    fn memory(&self) -> fs_dev::memory::Memory {
        fs_dev::memory::Memory::Refused("a part of the tests")
    }
    fn eval_iter(
        &mut self,
        _tier: Tier,
        _cx: &IterCx,
        _x: &[f64],
        _st: &mut States,
        out: &mut [f64],
        _dec: &mut Decisions,
    ) -> Result<IterStatus, EvalError> {
        for &c in &self.cells {
            out[c as usize] = 0.0;
        }
        Ok(IterStatus::default())
    }
}
static REG_ZERO: &[&dyn DeviceKind] = &[&fs_dev::resistor::Resistor, &TVsrc, &ZeroG];

/// Diagnostics: an OP failure names the LU's singular column (fs-core used to
/// drop it) for every method, and the failed run keeps its partial statistics.
#[test]
fn op_failure_names_the_singular_unknown() {
    let mut b = B::new();
    b.v("v1", "in", "0", TWave::Dc(1.0));
    b.r("r1", "in", "0", 1e3);
    b.r("r2", "in", "q", 1e3);
    b.r("r3", "q", "0", 1e3);
    let lonely = b.node("lonely");
    b.op();
    let mut c = b.build();
    // x1 from the isolated node "lonely" to ground: its only stamp is a zero conductance
    let mut m = c.instances[1].clone();
    m.name = "x1".into();
    m.kind = InstKind::Jfet;
    m.params.clear();
    m.terminals = vec![lonely, 0];
    c.instances.push(m);
    let p = plan_with(&c, &PlanOptions::default(), REG_ZERO).unwrap_or_else(|d| panic!("{d:?}"));
    let mut sim = Sim::new(&p).unwrap();
    let mut w = Waveforms::default();
    match sim.run_op(ExecTier::Check, &mut w) {
        Err(SimError::OpFailed { reason }) => {
            println!("{reason}");
            assert!(
                reason.starts_with("direct Newton: Singular (column lonely)"),
                "{reason}"
            );
            assert!(reason.contains("source stepping"), "{reason}");
        }
        other => panic!("expected an OP failure, got {other:?}"),
    }
    let st = sim.last_stats().expect("partial statistics");
    assert!(st.op_iterations > 0 && st.final_time == 0.0, "{st:?}");
}

// ------------------------------------------- G2 on Def Con points, G1

/// A current step of `amp` into terminal 0 for `t > tj` (marker kind Bjt), with no breakpoint:
/// across a resistor to ground the node jumps by `amp * R` inside whatever step crosses `tj`.
struct Jump {
    tj: f64,
    amp: f64,
}
struct JumpGroup {
    rhs: Vec<u32>,
    j: &'static Jump,
}
impl DeviceKind for &'static Jump {
    fn key(&self) -> &'static str {
        "test:jump"
    }
    fn handles(&self, ir: &Circuit, inst: InstId) -> bool {
        ir.instances[inst as usize].kind == InstKind::Bjt
    }
    fn plan(
        &self,
        insts: &[InstId],
        cx: &mut dyn PlanCx,
    ) -> Result<Option<Box<dyn Group>>, Decline> {
        let mut rhs = Vec::new();
        for &i in insts {
            let a = cx.circuit().instances[i as usize].terminals[0];
            rhs.push(cx.rhs(i, a, Class::Step));
        }
        Ok(Some(Box::new(JumpGroup { rhs, j: self })))
    }
}
impl Group for JumpGroup {
    fn memory(&self) -> fs_dev::memory::Memory {
        fs_dev::memory::Memory::Refused("a part of the tests")
    }
    fn eval_step(&mut self, cx: &StepCx, _st: &mut States, out: &mut [f64]) {
        let v = if cx.t > self.j.tj { self.j.amp } else { 0.0 };
        for &r in &self.rhs {
            out[r as usize] = v;
        }
    }
}

/// [`window_circuit`] (window marker `x1`) plus node `j`: 1 kOhm to ground and a [`Jump`] `xj`
/// of 1 A into it (a 1 kV jump; the node's initial G2 envelope is 10 V).
fn jump_circuit() -> Circuit {
    let mut b = B::new();
    b.v("v1", "in", "0", TWave::Sin(0.0, 1.0, 10.0));
    b.r("r1", "in", "a", 1e3);
    b.cap("c1", "a", "0", 1e-6);
    b.r("r2", "a", "0", 1e3);
    b.r("rj", "j", "0", 1e3);
    b.tran(0.0, 0.1, None, false);
    let mut c = b.build();
    for (k, name, kind) in [(3, "x1", InstKind::Jfet), (4, "xj", InstKind::Bjt)] {
        let mut m = c.instances[k].clone();
        m.name = name.into();
        m.kind = kind;
        m.params.clear();
        c.instances.push(m);
    }
    c
}

/// The jump at 0.05 + 3e-10 s: inside the Def Con step that crosses WIN_OK (from 0.05, 1e-9 s),
/// after the window, so no normally controlled point sees it first.
static JUMP_DEFCON: Jump = Jump {
    tj: 0.05 + 3e-10,
    amp: 1.0,
};
/// The jump right after t = 0: on the first transient point.
static JUMP_FIRST: Jump = Jump { tj: 0.0, amp: 1.0 };
static REG_WIN_JUMP: &[&dyn DeviceKind] = &[
    &fs_dev::resistor::Resistor,
    &TVsrc,
    &TCap,
    &&WIN_OK,
    &&JUMP_DEFCON,
];
static REG_JUMP_FIRST: &[&dyn DeviceKind] = &[
    &fs_dev::resistor::Resistor,
    &TVsrc,
    &TCap,
    &&WIN_RING_OFF,
    &&JUMP_FIRST,
];

/// G2 at every accept (G2/G6): a jump past the
/// envelope on a Def Con point fires G2 (the BE retry confirms it) instead of being accepted
/// unchecked while widening the envelope unseen. Before the fix: `g2_fired == 0` here.
#[test]
fn g2_checks_a_defcon_point() {
    let (w, st) = run_reg(&jump_circuit(), REG_WIN_JUMP).unwrap_or_else(|e| panic!("{e}"));
    let g = &st.guards;
    println!("defcon jump: {g:?}; points {}", st.points);
    assert!(
        g.g6_points >= 1 && g.g6_entries == 1,
        "a Def Con point crosses the window"
    );
    assert!(g.g2_fired >= 1, "the jump on the Def Con point fires G2");
    assert!(g.g2_confirmed >= 1, "its BE retry confirms the excursion");
    assert!(g.g2_fired <= 8);
    // the retried Def Con point still crosses the window; the jump is kept
    let v = &w.data[col(&w, "V(j)")];
    assert!(
        (v.last().unwrap().abs() - 1e3).abs() < 1e-6,
        "{}",
        v.last().unwrap()
    );
    assert_eq!(*w.scale.last().unwrap(), 0.1);
}

/// The first transient point stays exempt from G2 (G2, checking
/// it moved 5 corpus decks to worse LTspice deviation bands in the gates). A jump there is
/// accepted without a firing and widens the envelope.
#[test]
fn g2_exempts_the_first_point() {
    let (w, st) = run_reg(&jump_circuit(), REG_JUMP_FIRST).unwrap_or_else(|e| panic!("{e}"));
    let g = &st.guards;
    println!("first-point jump: {g:?}; points {}", st.points);
    assert_eq!(g.g6_entries, 0);
    assert_eq!(g.g2_fired, 0, "the first point is not checked");
    let v = &w.data[col(&w, "V(j)")];
    assert_eq!(v[0], 0.0, "the OP is before the jump");
    assert!((v[1].abs() - 1e3).abs() < 1e-6, "{}", v[1]);
}

/// A device whose strict estimate is +inf at order 1 and NaN at order 2 (marker kind Diode).
struct NanStrict;
struct NanStrictGroup;
impl DeviceKind for NanStrict {
    fn key(&self) -> &'static str {
        "test:nan-strict"
    }
    fn handles(&self, ir: &Circuit, inst: InstId) -> bool {
        ir.instances[inst as usize].kind == InstKind::Diode
    }
    fn plan(
        &self,
        _insts: &[InstId],
        _cx: &mut dyn PlanCx,
    ) -> Result<Option<Box<dyn Group>>, Decline> {
        Ok(Some(Box::new(NanStrictGroup)))
    }
}
impl Group for NanStrictGroup {
    fn memory(&self) -> fs_dev::memory::Memory {
        fs_dev::memory::Memory::Refused("a part of the tests")
    }
    fn trunc_strict(&self, cx: &StepCx, _x: &[f64], _st: &States) -> f64 {
        if cx.order >= 2 {
            f64::NAN
        } else {
            f64::INFINITY
        }
    }
}
static REG_NAN_STRICT: &[&dyn DeviceKind] =
    &[&fs_dev::resistor::Resistor, &TVsrc, &TCap, &NanStrict];

/// G1 on the order-2 estimate after an order-1 point (.9 G1)
/// the non-finite estimate is counted and never used; the run stays at
/// order 1 with the order-1 step. Before the fix the next attempt ran at order 2 and failed G1
/// (a Newton-type rejection, cut by 8) after every accepted point.
#[test]
fn g1_on_the_order2_estimate_keeps_order_1() {
    let mut b = B::new();
    b.v("v1", "in", "0", TWave::Sin(0.0, 1.0, 1e3));
    b.r("r1", "in", "a", 1e3);
    b.cap("c1", "a", "0", 1e-8);
    b.r("r2", "a", "0", 1e3);
    b.tran(0.0, 1e-3, None, false);
    let mut c = b.build();
    let mut m = c.instances[3].clone();
    m.name = "xn".into();
    m.kind = InstKind::Diode;
    m.params.clear();
    c.instances.push(m);
    let (_w, st) = run_reg(&c, REG_NAN_STRICT).unwrap_or_else(|e| panic!("{e}"));
    println!(
        "nan strict: g1 {} rejected {} newton {} points {}",
        st.guards.g1, st.rejected, st.rejected_newton, st.points
    );
    assert!(
        st.guards.g1 >= 1,
        "the order-2 estimate is non-finite and counted"
    );
    assert_eq!(st.rejected_newton, 0, "no attempt at order 2");
}

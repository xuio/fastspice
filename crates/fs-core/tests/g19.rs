//! G19 sticky refinement of transient solves: a transient Newton iteration
//! whose progress is decided by the roundoff of the linear solve, not by the device. The device
//! stamps the growth matrix of tests/g17.rs (`M`: unit diagonal, `-g` below it, ones in the
//! last column; threshold pivoting keeps the diagonal pivots and the LU grows by ~`g^(n-2)`)
//! plus, in the transient only, a weak quadratic term per node,
//!
//!   F(x) = M x + a (x - xt)^2 = M xt,
//!
//! linearized at the iterate as usual (the OP is linear; G17 refines it). The Jacobian changes
//! with every iterate, so the solve error does too: the iterates jitter around `xt` by more
//! than the node tolerance. Without G19 (`.options fs_g19=0`, bitwise the engine before G19)
//! the transient lives on G17's continuations (Newton continued from refined iterates, budget
//! `G17_CONT_MIN` per analysis) and, once that budget is spent, keeps unrefined iterates.
//! Measured (n = 7, g = 999, a = 1e-2, 1031 points): off 35300 Newton iterations,
//! max error 0.27 V (32 unresolved G17 firings); on 2073 iterations, error 1.1e-15, one
//! engagement (the first late failing iteration's trial correction exceeded the node
//! tolerance), every later transient solve refined once. Probe matrix of that job: n 7/8,
//! g 600/999, a 1e-4..1: G19 never worse; a = 1 lets the unrefined iteration fall into another
//! root of the quadratic system (error 6e2..1e3 off, 1e-13 on), not used here. All runs in
//! check mode (T0 == T1).

mod common;

use common::*;
use fs_core::{ExecTier, PlanOptions, RunStats, Sim, SimError, plan_with};
use fs_dev::api::{
    Class, Decisions, Decline, DeviceKind, EvalError, Group, IterCx, IterStatus, Phase, PlanCx,
    States, Tier,
};
use fs_ir::output::Waveforms;
use fs_ir::{Circuit, InstId, InstKind};

/// Device configuration: `n` nodes, growth factor `g` (`<= 999`: the diagonal pivot must pass
/// pivrel 1e-3), quadratic coefficient `a`, growth for `t < tg` only.
#[derive(Clone, Copy, Debug)]
struct Cfg {
    n: usize,
    g: f64,
    a: f64,
    tg: f64,
}

fn m(n: usize, g: f64, i: usize, j: usize) -> f64 {
    if j == n - 1 || i == j {
        1.0
    } else if j < i {
        -g
    } else {
        0.0
    }
}

/// The exact solution.
fn xt(i: usize) -> f64 {
    1.0 + (i % 7) as f64 / 7.0
}

/// Stamps the linearization of `M x + a (x - xt)^2 = M xt` on its terminals (marker kind
/// Jfet). The growth applies for `t < tg` only (after it: `M` with zeros below the diagonal).
struct Stall(Cfg);
struct StallGroup {
    cfg: Cfg,
    unk: Vec<usize>,
    /// (cell, i, j) for every structurally nonzero `M` entry.
    mat: Vec<(u32, usize, usize)>,
    rhs: Vec<u32>,
}
impl DeviceKind for Stall {
    fn key(&self) -> &'static str {
        "test:g19stall"
    }
    fn handles(&self, ir: &Circuit, inst: InstId) -> bool {
        ir.instances[inst as usize].kind == InstKind::Jfet
    }
    fn plan(
        &self,
        insts: &[InstId],
        cx: &mut dyn PlanCx,
    ) -> Result<Option<Box<dyn Group>>, Decline> {
        let k = insts[0];
        let t = cx.circuit().instances[k as usize].terminals.clone();
        let n = t.len();
        let (mut mat, mut rhs) = (Vec::new(), Vec::new());
        for i in 0..n {
            for j in 0..n {
                if m(n, self.0.g, i, j) != 0.0 {
                    mat.push((cx.matrix(k, t[i], t[j], Class::Iter), i, j));
                }
            }
            rhs.push(cx.rhs(k, t[i], Class::Iter));
        }
        Ok(Some(Box::new(StallGroup {
            cfg: self.0,
            unk: t.iter().map(|&u| u as usize).collect(),
            mat,
            rhs,
        })))
    }
}
impl Group for StallGroup {
    fn memory(&self) -> fs_dev::memory::Memory {
        fs_dev::memory::Memory::Refused("a part of the tests")
    }
    fn eval_iter(
        &mut self,
        _tier: Tier,
        cx: &IterCx,
        x: &[f64],
        _st: &mut States,
        out: &mut [f64],
        _dec: &mut Decisions,
    ) -> Result<IterStatus, EvalError> {
        let n = self.unk.len();
        let tran = cx.mode.phase == Phase::Tran;
        let g = if tran && cx.step.t >= self.cfg.tg {
            0.0
        } else {
            self.cfg.g
        };
        let a = if tran { self.cfg.a } else { 0.0 };
        for &(c, i, j) in &self.mat {
            // J = M + diag(2 a d)
            let d = x[self.unk[i]] - xt(i);
            out[c as usize] = m(n, g, i, j) + if i == j { 2.0 * a * d } else { 0.0 };
        }
        for (i, &c) in self.rhs.iter().enumerate() {
            // rhs = M xt + J x0 - F(x0) = M xt + 2 a d x0 - a d^2
            let x0 = x[self.unk[i]];
            let d = x0 - xt(i);
            let mut b = 0.0;
            for j in 0..n {
                b += m(n, g, i, j) * xt(j);
            }
            out[c as usize] = b + 2.0 * a * d * x0 - a * d * d;
        }
        Ok(IterStatus::default())
    }
}

/// Nodes n0..n{n-1}, each with 1 POhm to ground, and the stall device on them (as g17.rs).
fn circuit(n: usize, tstop: f64, g19: bool, stall: bool) -> Circuit {
    let mut b = B::new();
    for i in 0..n {
        b.r(&format!("r{i}"), &format!("n{i}"), "0", 1e15);
    }
    b.v("v1", "s", "0", TWave::Dc(1.0));
    b.r("rs", "s", "0", 1e3);
    b.tran(0.0, tstop, None, false);
    let mut c = b.build();
    let mut d = c.instances[0].clone();
    d.name = "x1".into();
    d.kind = InstKind::Jfet;
    d.params.clear();
    d.terminals = (0..n).map(|i| c.instances[i].terminals[0]).collect();
    c.instances.push(d);
    if !g19 {
        c.options.other.push(fs_ir::Param {
            key: "fs_g19".into(),
            value: fs_ir::Value::Num(0.0),
        });
    }
    if !stall {
        c.options.other.push(fs_ir::Param {
            key: "fs_g17stall".into(),
            value: fs_ir::Value::Num(0.0),
        });
    }
    c
}

fn run(cfg: Cfg, tstop: f64, g19: bool) -> Result<(Waveforms, RunStats), SimError> {
    run_with(cfg, tstop, g19, true)
}

/// `stall`: the G17 stall rule (`.options fs_g17stall`, default on).
fn run_with(
    cfg: Cfg,
    tstop: f64,
    g19: bool,
    stall: bool,
) -> Result<(Waveforms, RunStats), SimError> {
    let c = circuit(cfg.n, tstop, g19, stall);
    let dev: &'static Stall = Box::leak(Box::new(Stall(cfg)));
    let reg: &'static [&'static dyn DeviceKind] = Box::leak(Box::new([
        &fs_dev::resistor::Resistor as &dyn DeviceKind,
        &TVsrc,
        dev,
    ]));
    let p = plan_with(&c, &PlanOptions::default(), reg).unwrap_or_else(|d| panic!("{d:?}"));
    let mut sim = Sim::new(&p)?;
    let mut w = Waveforms::default();
    let st = sim.run_tran(ExecTier::Check, &mut w)?;
    Ok((w, st))
}

fn max_err(w: &Waveforms, n: usize) -> f64 {
    let mut err = 0.0f64;
    for i in 0..n {
        let c = col(w, &format!("V(n{i})"));
        for v in &w.data[c] {
            err = fs_spec::fmax(err, (v - xt(i)).abs());
        }
    }
    err
}

/// The configuration of the tests (see the header).
const STALL: Cfg = Cfg {
    n: 7,
    g: 999.0,
    a: 1e-2,
    tg: f64::INFINITY,
};

fn show(tag: &str, w: &Waveforms, st: &RunStats) -> f64 {
    let err = max_err(w, STALL.n);
    println!(
        "{tag}: {:?}; points {} iterations {} rejected_newton {} max |x - xt| {err:e}",
        st.guards, st.points, st.iterations, st.rejected_newton
    );
    err
}

#[test]
fn g19_off_the_solve_roundoff_decides_newton() {
    // red: without G19 the iteration count explodes and, after G17's continuation budget,
    // unrefined iterates are accepted. The G17 stall rule is off here too: it checks
    // every node-test-failed iteration from G17_STALL_ITER on and resolves this model without
    // G19 (next test), so with it on this run no longer shows the crawl G19 was built for
    let (w, st) = run_with(STALL, 1e-6, false, false).unwrap_or_else(|e| panic!("{e}"));
    let err = show("fs_g19=0 fs_g17stall=0", &w, &st);
    let g = &st.guards;
    assert_eq!(g.g19_trials + g.g19_engaged + g.g19_refines, 0);
    assert_eq!(g.g17_stall, 0);
    assert_eq!(g.g17_continued, fs_spec::guards::G17_CONT_MIN);
    assert!(g.g17_unresolved >= 1, "{g:?}");
    assert!(
        st.iterations > 10 * st.points,
        "{} iterations",
        st.iterations
    );
    assert!(err > 1e-2, "error {err:e}");
}

#[test]
fn g19_off_the_g17_stall_rule_resolves_the_model() {
    // the G17 stall rule (default on) alone, G19 off: the stalled iterations are G17
    // candidates, checked and refined, so the transient does not crawl and keeps no
    // unrefined iterate. Measured: 9263 iterations on 1031 points (G19: 2073;
    // neither: 35300), g17_stall 2054, error 1.8e-15
    let (w, st) = run(STALL, 1e-6, false).unwrap_or_else(|e| panic!("{e}"));
    let err = show("fs_g19=0 (stall rule on)", &w, &st);
    let g = &st.guards;
    assert_eq!(g.g19_trials + g.g19_engaged + g.g19_refines, 0);
    assert!(g.g17_stall > 0, "{g:?}");
    assert!(g.g17_continued < fs_spec::guards::G17_CONT_MIN, "{g:?}");
    assert_eq!(g.g17_unresolved, 0, "{g:?}");
    assert!(err < 1e-9, "error {err:e}");
    assert!(
        st.iterations < 10 * st.points,
        "{} iterations",
        st.iterations
    );
}

#[test]
fn g19_engages_and_converges() {
    let (w, st) = run(STALL, 1e-6, true).unwrap_or_else(|e| panic!("{e}"));
    let err = show("default", &w, &st);
    let g = &st.guards;
    assert!(err < 1e-9, "error {err:e}");
    // engaged once (the growth never ends), every later transient solve refined once
    assert_eq!((g.g19_engaged, g.g19_disengaged), (1, 0));
    assert!(g.g19_on && g.g19_trials >= 1);
    assert!(g.g19_refines >= st.points);
    assert!(
        st.iterations < 3 * st.points,
        "{} iterations",
        st.iterations
    );
    assert_eq!(g.g17_unresolved, 0);
}

#[test]
fn g19_disengages_when_the_roundoff_stops_mattering() {
    // the growth ends at tstop/2: the corrections fall within the node tolerance and the
    // analysis switches the refinement off after G19_QUIET of them
    let cfg = Cfg {
        tg: 0.5e-6,
        ..STALL
    };
    let (w, st) = run(cfg, 1e-6, true).unwrap_or_else(|e| panic!("{e}"));
    let err = show("growth until tstop/2", &w, &st);
    let g = &st.guards;
    assert!(err < 1e-9, "error {err:e}");
    assert_eq!((g.g19_engaged, g.g19_disengaged), (1, 1), "{g:?}");
    assert!(!g.g19_on);
    // refinement stopped: fewer refined solves than iterations
    assert!(g.g19_refines < st.iterations, "{g:?}");
}

#[test]
fn g19_silent_on_a_sound_circuit() {
    for (name, c) in circuits::all_tran() {
        let p =
            plan_with(&c, &PlanOptions::default(), REG).unwrap_or_else(|d| panic!("{name}: {d:?}"));
        let mut sim = Sim::new(&p).unwrap();
        let mut w = Waveforms::default();
        let st = sim
            .run_tran(ExecTier::Check, &mut w)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        let g = &st.guards;
        println!("{name}: g19 trials {}", g.g19_trials);
        assert_eq!((g.g19_engaged, g.g19_refines), (0, 0), "{name}");
    }
}

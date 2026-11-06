//! Source stepping from x = 0 without the sources-off solve (op.rs, 7.) through
//! the diagnostic `Sim::set_op_src0_only` (methods 1-6 skipped) on a synthetic deck
//! (`tests/decks/core/op_ptran_rcd.net`; no LTspice fixture).

use fs_core::{
    ExecTier, JitCache, LuTier, OpPath, Plan, PlanOptions, RunStats, Sim, SimError, plan,
};
use fs_ir::output::Waveforms;
use std::sync::Arc;

fn deck(name: &str) -> Plan {
    let p = fs_spec::manifest_dir!().join(format!("../../tests/decks/core/{name}.net"));
    let d = fs_front::load(&p, &fs_front::FrontOptions::default()).expect("deck loads");
    assert!(!d.has_errors(), "{name}: {}", d.render_diagnostics());
    let c = d
        .circuits
        .into_iter()
        .next()
        .map(std::sync::Arc::unwrap_or_clone)
        .expect("one circuit");
    plan(&c, &PlanOptions::default()).unwrap_or_else(|d| panic!("{d:?}"))
}

fn run(
    p: &Plan,
    tier: ExecTier,
    lu: LuTier,
    src0: bool,
    bound: Option<u32>,
) -> (Result<RunStats, SimError>, Waveforms, RunStats) {
    let mut sim = Sim::new(p).unwrap();
    sim.set_lu_tier(lu);
    sim.set_jit_cache(Arc::new(JitCache::default()));
    sim.set_op_src0_only(src0);
    if let Some(n) = bound {
        sim.set_op_src0_max_steps(n);
    }
    let mut w = Waveforms::default();
    let r = sim.run_tran(tier, &mut w);
    let st = sim.last_stats().cloned().expect("stats of the run");
    (r, w, st)
}

fn bits(w: &Waveforms) -> Vec<Vec<u64>> {
    w.data
        .iter()
        .map(|c| c.iter().map(|v| v.to_bits()).collect())
        .collect()
}

/// The ramp from x = 0 ends in a converged OP of the deck: it equals the direct-Newton OP
/// within the Newton tolerances, and T0 (check), T1 and T2 give it bitwise.
#[test]
fn src0_op_equals_direct_newton_in_all_tiers() {
    let p = deck("op_ptran_rcd");
    let (r, wd, sd) = run(&p, ExecTier::Check, LuTier::T1, false, None);
    r.unwrap_or_else(|e| panic!("direct: {e}"));
    assert_eq!(sd.op_path, OpPath::Direct);
    assert_eq!(sd.src0_runs, 0, "method 7 runs only after the others fail");

    let (r, wc, sc) = run(&p, ExecTier::Check, LuTier::T1, true, None);
    r.unwrap_or_else(|e| panic!("src0 check: {e}"));
    assert_eq!(sc.op_path, OpPath::Source);
    assert_eq!((sc.src0_runs, sc.src0_bound, sc.ptran_runs), (1, 0, 0));
    assert!(sc.src0_steps > 1, "{sc:?}");
    println!("src0: {} ramp steps", sc.src0_steps);

    // OP (row 0) against direct Newton: within reltol*|x| + vntol (abstol for currents);
    // the deck sets no options: SPICE defaults
    let (reltol, vntol, abstol) = (1e-3, 1e-6, 1e-12);
    let mut worst = 0.0f64;
    for (c, name) in wd.columns.iter().enumerate().skip(1) {
        let (a, b) = (wd.data[c][0], wc.data[c][0]);
        let atol = if name.starts_with("I(") {
            abstol
        } else {
            vntol
        };
        let tol = reltol * fs_spec::fmax(a.abs(), b.abs()) + atol;
        let d = (a - b).abs();
        worst = fs_spec::fmax(worst, d / tol);
        assert!(d <= tol, "{name}: direct {a} vs src0 {b} (tol {tol})");
    }
    println!("worst |direct - src0| / tol = {worst:.3e}");

    for (tier, lu) in [(ExecTier::T1, LuTier::T1), (ExecTier::T1, LuTier::T2)] {
        let (r, w, s) = run(&p, tier, lu, true, None);
        r.unwrap_or_else(|e| panic!("src0 {tier:?} {lu:?}: {e}"));
        assert_eq!(
            bits(&w),
            bits(&wc),
            "{tier:?} {lu:?}: waveforms differ from check"
        );
        assert_eq!(
            (s.src0_steps, s.op_iterations),
            (sc.src0_steps, sc.op_iterations),
            "{tier:?} {lu:?}: ramp counters differ from check"
        );
    }
}

/// The firing bound: a bound below the ramp steps the deck needs stops the method with an OP
/// failure, counted once in `src0_bound`, after exactly the bound's Newton solves.
#[test]
fn src0_step_bound_fires_and_is_counted() {
    let p = deck("op_ptran_rcd");
    let (r, _, s) = run(&p, ExecTier::Check, LuTier::T1, true, Some(2));
    // the OP fails (every enabled method stops); the transient skips it as LTspice does
    r.unwrap_or_else(|e| panic!("the transient runs after the skipped OP: {e}"));
    assert_eq!(s.op_path, OpPath::Skipped);
    assert_eq!(s.op_skipped, 1);
    let why = s.op_skip_reason.as_deref().unwrap_or_default();
    assert!(why.contains("step bound"), "{why}");
    assert_eq!((s.src0_runs, s.src0_bound, s.src0_steps), (1, 1, 2));
    // method 8 (LTspice's levels) follows and stops at the same bound
    assert_eq!((s.srclt_runs, s.srclt_bound), (1, 1));
    // the spec bound is not reached on this deck
    let (r, _, s) = run(&p, ExecTier::Check, LuTier::T1, true, None);
    r.unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(s.src0_bound, 0);
    assert!(s.src0_steps < u64::from(fs_spec::op::SRC0_MAX_STEPS));
}

/// The seeded source-stepping ramp (op.rs, 3.) has the
/// firing bound of the other ramps. `op_srcstep_itl1` (`noopiter gminsteps=0`) reaches its OP
/// by that ramp (srcfact-0 solve, then levels from 1e-3); with the bound at 1 Newton solve the
/// ramp stops after its first level, counted once in `src_bound`, and the OP comes from the
/// next method (the disabled direct Newton, run last). Before the ramp ignored the bound
/// and ended on `OpPath::Source`: converged levels of medium length kept a raise of 1e-6 for
/// ~1e6 levels on fuzz decks (no row written for minutes).
#[test]
fn seeded_ramp_step_bound_fires_and_is_counted() {
    let p = deck("op_srcstep_itl1");
    let (r, _, s) = run(&p, ExecTier::Check, LuTier::T1, false, None);
    r.unwrap_or_else(|e| panic!("unbounded: {e}"));
    assert_eq!(s.op_path, OpPath::Source, "the seeded ramp finds the OP");
    assert_eq!(s.src_bound, 0, "the spec bound is not reached on this deck");
    let (r, _, s) = run(&p, ExecTier::Check, LuTier::T1, false, Some(1));
    r.unwrap_or_else(|e| panic!("bound 1: {e}"));
    assert_eq!(s.op_path, OpPath::Direct, "the bound stops the seeded ramp");
    assert_eq!(s.src_bound, 1);
    assert_eq!((s.src0_runs, s.srclt_runs, s.ptran_runs), (0, 0, 0));
}

/// Method 8, LTspice's source-step levels (op.rs, 8.): with a bound that stops method 7's
/// adaptive ramp (16 solves on this deck) but not LTspice's five levels (1/33, 11/33, 21/33,
/// 31/33, 1), method 8 finds the OP: a converged OP equal to the direct Newton's within the
/// Newton tolerances, bitwise the same in T0 (check), T1 and T2.
#[test]
fn srclt_levels_find_the_op_in_all_tiers() {
    let p = deck("op_ptran_rcd");
    let (r, wd, _) = run(&p, ExecTier::Check, LuTier::T1, false, None);
    r.unwrap_or_else(|e| panic!("direct: {e}"));
    let (r, wc, sc) = run(&p, ExecTier::Check, LuTier::T1, true, Some(6));
    r.unwrap_or_else(|e| panic!("srclt check: {e}"));
    assert_eq!(sc.op_path, OpPath::Source);
    assert_eq!(
        (sc.src0_runs, sc.src0_bound),
        (1, 1),
        "method 7 stops at the bound"
    );
    // the sources-off solve and the five levels
    assert_eq!((sc.srclt_runs, sc.srclt_bound, sc.srclt_steps), (1, 0, 6));
    let (reltol, vntol, abstol) = (1e-3, 1e-6, 1e-12);
    for (c, name) in wd.columns.iter().enumerate().skip(1) {
        let (a, b) = (wd.data[c][0], wc.data[c][0]);
        let atol = if name.starts_with("I(") {
            abstol
        } else {
            vntol
        };
        let tol = reltol * fs_spec::fmax(a.abs(), b.abs()) + atol;
        assert!(
            (a - b).abs() <= tol,
            "{name}: direct {a} vs srclt {b} (tol {tol})"
        );
    }
    for (tier, lu) in [(ExecTier::T1, LuTier::T1), (ExecTier::T1, LuTier::T2)] {
        let (r, w, s) = run(&p, tier, lu, true, Some(6));
        r.unwrap_or_else(|e| panic!("srclt {tier:?} {lu:?}: {e}"));
        assert_eq!(
            bits(&w),
            bits(&wc),
            "{tier:?} {lu:?}: waveforms differ from check"
        );
        assert_eq!(
            (s.srclt_steps, s.op_iterations),
            (sc.srclt_steps, sc.op_iterations),
            "{tier:?} {lu:?}: level counters differ from check"
        );
    }
}

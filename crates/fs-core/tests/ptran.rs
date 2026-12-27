//! Pseudo-transient OP (op.rs, 6.) through the diagnostic
//! `Sim::set_op_ptran_only` (methods 1-5 skipped) on a synthetic deck
//! (`tests/decks/core/op_ptran_rcd.net`; no LTspice fixture).

use fs_core::{
    ExecTier, JitCache, LuTier, OpPath, Plan, PlanOptions, RunStats, Sim, SimError, plan,
};
use fs_ir::output::Waveforms;
use std::sync::Arc;

fn deck(name: &str) -> Plan {
    deck_in("core", name)
}

fn deck_in(dir: &str, name: &str) -> Plan {
    let p = fs_spec::manifest_dir!().join(format!("../../tests/decks/{dir}/{name}.net"));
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
    ptran: bool,
    bound: Option<u32>,
) -> (Result<RunStats, SimError>, Waveforms, RunStats) {
    let mut sim = Sim::new(p).unwrap();
    sim.set_lu_tier(lu);
    sim.set_jit_cache(Arc::new(JitCache::default()));
    sim.set_op_ptran_only(ptran);
    if let Some(n) = bound {
        sim.set_op_ptran_max_steps(n);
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

/// The pseudo-transient OP is a converged OP of the deck: it equals the direct-Newton OP
/// within the Newton tolerances, and T0 (check), T1 and T2 give it bitwise.
#[test]
fn ptran_op_equals_direct_newton_in_all_tiers() {
    let p = deck("op_ptran_rcd");
    let (r, wd, sd) = run(&p, ExecTier::Check, LuTier::T1, false, None);
    r.unwrap_or_else(|e| panic!("direct: {e}"));
    assert_eq!(sd.op_path, OpPath::Direct);
    assert_eq!(
        sd.ptran_runs, 0,
        "the pseudo transient runs only after the others fail"
    );

    let (r, wc, sc) = run(&p, ExecTier::Check, LuTier::T1, true, None);
    r.unwrap_or_else(|e| panic!("ptran check: {e}"));
    assert_eq!(sc.op_path, OpPath::PseudoTran);
    assert_eq!(sc.ptran_runs, 1);
    assert_eq!(sc.ptran_bound, 0);
    assert!(sc.ptran_steps > 0 && sc.ptran_time > 0.0, "{sc:?}");
    println!(
        "ptran: {} steps, settled at {:e} s",
        sc.ptran_steps, sc.ptran_time
    );

    // OP (row 0) against direct Newton: within reltol*|x| + vntol (abstol for currents)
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
        assert!(d <= tol, "{name}: direct {a} vs ptran {b} (tol {tol})");
    }
    println!("worst |direct - ptran| / tol = {worst:.3e}");

    for (tier, lu) in [(ExecTier::T1, LuTier::T1), (ExecTier::T1, LuTier::T2)] {
        let (r, w, s) = run(&p, tier, lu, true, None);
        r.unwrap_or_else(|e| panic!("ptran {tier:?} {lu:?}: {e}"));
        assert_eq!(
            bits(&w),
            bits(&wc),
            "{tier:?} {lu:?}: waveforms differ from check"
        );
        assert_eq!(
            (s.ptran_steps, s.ptran_time.to_bits(), s.op_iterations),
            (sc.ptran_steps, sc.ptran_time.to_bits(), sc.op_iterations),
            "{tier:?} {lu:?}: pseudo-transient counters differ from check"
        );
    }
}

/// The pseudo transient holds a time-dependent source at its OP value: with V1 a PULSE
/// whose t = 0 value is op_ptran_rcd's DC 5 V, the run (steps, settled time, OP row) is
/// bitwise the DC deck's. Before, the steps evaluated the PULSE at the pseudo time.
#[test]
fn ptran_holds_a_pulse_at_its_op_value() {
    let (pd, pp) = (deck("op_ptran_rcd"), deck("op_ptran_pulse"));
    for (tier, lu) in [(ExecTier::Check, LuTier::T1), (ExecTier::T1, LuTier::T1)] {
        let (r, wd, sd) = run(&pd, tier, lu, true, None);
        r.unwrap_or_else(|e| panic!("dc {tier:?}: {e}"));
        let (r, wp, sp) = run(&pp, tier, lu, true, None);
        r.unwrap_or_else(|e| panic!("pulse {tier:?}: {e}"));
        assert_eq!(sp.op_path, OpPath::PseudoTran);
        assert_eq!(
            (sp.ptran_steps, sp.ptran_time.to_bits(), sp.op_iterations),
            (sd.ptran_steps, sd.ptran_time.to_bits(), sd.op_iterations),
            "{tier:?}: pseudo-transient run differs from the DC deck's"
        );
        let row0 = |w: &Waveforms| w.data.iter().map(|c| c[0].to_bits()).collect::<Vec<_>>();
        assert_eq!(row0(&wp), row0(&wd), "{tier:?}: OP row differs");
    }
}

/// The pseudo transient holds the `time` of expressions at the OP time too: a B source
/// `if(time<1n,5,0)` (5 V at t = 0, 0 V after 1 ns) gives bitwise the run of the same B source
/// that is 5 V at every t >= 0. Before, the steps evaluated `time` at the pseudo time: the
/// steps settled at 0 V and the final OP Newton at t = 0 started from that point.
#[test]
fn ptran_holds_expression_time_at_the_op_time() {
    let (pd, pt) = (deck("op_ptran_bdc"), deck("op_ptran_btime"));
    for (tier, lu) in [(ExecTier::Check, LuTier::T1), (ExecTier::T1, LuTier::T1)] {
        let (r, wd, sd) = run(&pd, tier, lu, true, None);
        r.unwrap_or_else(|e| panic!("dc {tier:?}: {e}"));
        let (r, wt, st) = run(&pt, tier, lu, true, None);
        r.unwrap_or_else(|e| panic!("time {tier:?}: {e}"));
        assert_eq!(st.op_path, OpPath::PseudoTran);
        assert_eq!(
            (st.ptran_steps, st.ptran_time.to_bits(), st.op_iterations),
            (sd.ptran_steps, sd.ptran_time.to_bits(), sd.op_iterations),
            "{tier:?}: pseudo-transient run differs from the DC B source's"
        );
        let row0 = |w: &Waveforms| w.data.iter().map(|c| c[0].to_bits()).collect::<Vec<_>>();
        assert_eq!(row0(&wt), row0(&wd), "{tier:?}: OP row differs");
    }
}

/// The firing bound: a bound below the steps the deck needs stops the method with an OP
/// failure, counted once in `ptran_bound`, after exactly the bound's Newton solves.
#[test]
fn ptran_step_bound_fires_and_is_counted() {
    let p = deck("op_ptran_rcd");
    let (r, _, s) = run(&p, ExecTier::Check, LuTier::T1, true, Some(5));
    // every OP method failed (here: the only one run): the transient skips the OP
    r.unwrap_or_else(|e| panic!("the transient runs after the skipped OP: {e}"));
    assert_eq!((s.op_path, s.op_skipped), (OpPath::Skipped, 1));
    let e = s
        .op_skip_reason
        .as_deref()
        .expect("the bound stops the pseudo transient");
    assert!(e.contains("step bound"), "{e}");
    assert_eq!(s.ptran_runs, 1);
    assert_eq!(s.ptran_bound, 1);
    assert_eq!(s.ptran_steps, 5);
    // the spec bound is not reached on this deck
    let (r, _, s) = run(&p, ExecTier::Check, LuTier::T1, true, None);
    r.unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(s.ptran_bound, 0);
    assert!(s.ptran_steps < u64::from(fs_spec::op::PTRAN_MAX_STEPS));
}

/// The stall exit: on a deck without a DC operating point the pseudo transient never
/// settles; it ends as a failed method (counted once in `ptran_stall`) long before the step
/// bound, and accepts no point.
#[test]
fn ptran_stall_exit_fires_and_is_counted() {
    let p = deck("op_ptran_stall");
    let (r, _, s) = run(&p, ExecTier::Check, LuTier::T1, true, None);
    // every OP method failed (here: the only one run): the transient skips the OP
    r.unwrap_or_else(|e| panic!("the transient runs after the skipped OP: {e}"));
    assert_eq!((s.op_path, s.op_skipped), (OpPath::Skipped, 1));
    let e = s.op_skip_reason.as_deref().expect("no DC operating point");
    assert!(e.contains("stalled"), "{e}");
    assert_eq!(
        (s.ptran_runs, s.ptran_stall, s.ptran_bound),
        (1, 1, 0),
        "{e}"
    );
    assert!(
        s.ptran_steps < u64::from(fs_spec::op::PTRAN_MAX_STEPS),
        "{}",
        s.ptran_steps
    );
    assert_eq!(s.ptran_time, 0.0, "no OP found");
}

/// The transient after a skipped OP does not depend on how the OP methods failed
/// the pseudo transient stopped after 3, 4 or 5 steps leaves different last
/// iterates behind, the transient's rows (the t = 0 row's currents included) are the same bit
/// for bit. A B source's `I=` probe at t = 0 is a never-loaded lane's, 0 as at a `uic` start,
/// not the failed OP's last output. `op_skip_port` has the clamps in a subcircuit:
/// its port currents Ix(N:P) are read from the last load's matrix cells, which at the t = 0
/// row of a skipped-OP transient were the failed OP's last iterate's (an external deck's port
/// currents changed with an extra failed method, method 9).
#[test]
fn skipped_op_leaves_no_state_in_the_transient() {
    for name in ["op_skip_tran", "op_skip_port"] {
        let p = deck(name);
        for (tier, lu) in [(ExecTier::Check, LuTier::T1), (ExecTier::T1, LuTier::T1)] {
            let runs: Vec<_> = [3, 4, 5]
                .into_iter()
                .map(|n| {
                    let (r, w, s) = run(&p, tier, lu, true, Some(n));
                    r.unwrap_or_else(|e| panic!("{name} {tier:?} bound {n}: {e}"));
                    assert_eq!(s.op_path, OpPath::Skipped, "{name} {tier:?} bound {n}");
                    (n, w)
                })
                .collect();
            let (n0, w0) = &runs[0];
            let mut bs = 0;
            for (c, col) in w0.columns.iter().enumerate() {
                if col.to_ascii_uppercase().starts_with("I(B") {
                    bs += 1;
                    let v = w0.data[c][0];
                    assert_eq!(
                        v.to_bits(),
                        0.0f64.to_bits(),
                        "{name} {tier:?}: {col} at t = 0: {v:e}"
                    );
                }
            }
            // op_skip_port's B sources sit in the subcircuit (no I(B) column)
            if name == "op_skip_tran" {
                assert!(bs >= 1, "{name}: B source columns in {:?}", w0.columns);
            }
            if name == "op_skip_port" {
                let ports = w0
                    .columns
                    .iter()
                    .filter(|c| c.to_ascii_lowercase().starts_with("ix("));
                assert!(
                    ports.count() >= 8,
                    "{name}: port columns in {:?}",
                    w0.columns
                );
            }
            for (n, w) in &runs[1..] {
                assert_eq!(w.columns, w0.columns);
                for (c, col) in w.columns.iter().enumerate() {
                    let (a, b) = (&w0.data[c], &w.data[c]);
                    assert_eq!(a.len(), b.len(), "{name} {tier:?}: rows of {col}");
                    if let Some(k) = (0..a.len()).find(|&k| a[k].to_bits() != b[k].to_bits()) {
                        panic!(
                            "{name} {tier:?}: {col} row {k}: bound {n0} {:e} vs bound {n} {:e}",
                            a[k], b[k]
                        );
                    }
                }
            }
        }
    }
}

/// A transient whose OP was skipped is the `uic` start it claims to be (no `.ic`, no
/// `ic=` here), bit for bit in every row and column, whatever the failed methods left behind:
/// `op_skip_dev` hangs one device of each group with load results (states, stamps, switch
/// positions, B outputs) on the clamped node n, whose value at the failed OP's last iterate
/// changes with the pseudo-transient step bound (3, 4, 5). Red before the fix: the BSIM4
/// (level 14) run stopped with "Timestep too small" at t = 0 (no `uic` initialization load),
/// then its row 0 currents and `I(IS)` row 0 were the failed OP's last load's.
#[test]
fn skipped_op_starts_as_its_uic_twin() {
    let name = "op_skip_dev";
    let src = fs_spec::manifest_dir!().join(format!("../../tests/decks/core/{name}.net"));
    let text = std::fs::read_to_string(&src).expect("deck text");
    let tran = ".tran 0 5u 0 1n\n";
    assert_eq!(text.matches(tran).count(), 1, "{name}: one .tran line");
    let twin = std::env::temp_dir().join(format!("fs-ptran-{}-{name}_uic.net", std::process::id()));
    // the twin keeps FSSPEC-1's first step: LTspice's first step after an explicit `uic`
    // is not applied to a skipped-OP start, and this test compares
    // the start state, not the step rule
    std::fs::write(
        &twin,
        text.replace(tran, ".tran 0 5u 0 1n uic\n.options fs_uicfirst=0\n"),
    )
    .expect("twin deck");
    let load = |path: &std::path::Path| {
        let d = fs_front::load(path, &fs_front::FrontOptions::default()).expect("deck loads");
        assert!(!d.has_errors(), "{name}: {}", d.render_diagnostics());
        let c = d
            .circuits
            .into_iter()
            .next()
            .map(std::sync::Arc::unwrap_or_clone)
            .expect("one circuit");
        plan(&c, &PlanOptions::default()).unwrap_or_else(|d| panic!("{d:?}"))
    };
    let (p, pu) = (load(&src), load(&twin));
    let _ = std::fs::remove_file(&twin);
    for (tier, lu) in [(ExecTier::Check, LuTier::T1), (ExecTier::T1, LuTier::T1)] {
        let (r, wu, s) = run(&pu, tier, lu, false, None);
        r.unwrap_or_else(|e| panic!("{name} uic {tier:?}: {e}"));
        assert_eq!(s.op_path, OpPath::Uic, "{name} uic {tier:?}");
        for n in [3, 4, 5] {
            let (r, w, s) = run(&p, tier, lu, true, Some(n));
            r.unwrap_or_else(|e| panic!("{name} {tier:?} bound {n}: {e}"));
            assert_eq!(s.op_path, OpPath::Skipped, "{name} {tier:?} bound {n}");
            assert_eq!(w.columns, wu.columns);
            let mut bad = Vec::new();
            for (c, col) in w.columns.iter().enumerate() {
                let (a, b) = (&wu.data[c], &w.data[c]);
                assert_eq!(a.len(), b.len(), "{name} {tier:?} bound {n}: rows of {col}");
                if let Some(k) = (0..a.len()).find(|&k| a[k].to_bits() != b[k].to_bits()) {
                    bad.push(format!("{col} row {k}: uic {:e} vs {:e}", a[k], b[k]));
                }
            }
            assert!(bad.is_empty(), "{name} {tier:?} bound {n}: {bad:#?}");
        }
    }
}

/// Every OP method fails in a `.tran`: the transient skips the OP as LTspice does
/// ("Trouble finding operating point....skipping operating point for Transient analysis.") and
/// starts as under `uic` without the `.ic` node values: V(q) charges from 0 V through 1k into
/// 1n (the `.ic V(q)=2` dropped; LTspice probe skip_s1: 4.9663 at 5 us), C3 holds its `ic=3`
/// (LTspice: 4.9865). Before, the run ended with the OP failure. (fastspice's pseudo
/// transient finds this deck's OP where LTspice's fails: the methods are forced to fail here by
/// running only the pseudo transient with a 5-step bound.)
#[test]
fn tran_skips_a_failed_op() {
    let p = deck("op_skip_tran");
    for (tier, lu) in [(ExecTier::Check, LuTier::T1), (ExecTier::T1, LuTier::T1)] {
        let (r, w, s) = run(&p, tier, lu, true, Some(5));
        r.unwrap_or_else(|e| panic!("{tier:?}: the transient runs after the skipped OP: {e}"));
        assert_eq!((s.op_path, s.op_skipped), (OpPath::Skipped, 1), "{tier:?}");
        assert!(s.op_skip_reason.is_some(), "{tier:?}: the reason is kept");
        let col = |n: &str| {
            let k = w.columns.iter().position(|c| c.eq_ignore_ascii_case(n));
            &w.data[k.unwrap_or_else(|| panic!("column {n}"))]
        };
        let (q, sv) = (col("V(q)"), col("V(s)"));
        assert_eq!(q[0], 0.0, "{tier:?}: no .ic at the start");
        let end = |v: &[f64]| *v.last().expect("rows");
        // RC charge from 0 V / 3 V to 5 V, tau = 1 us, at 5 us
        // (exp(-5) = 0.006737946999085467)
        let (q_end, s_end) = (4.966310265004573, 4.986524106001829);
        assert!(
            (end(q) - q_end).abs() < 2e-3,
            "{tier:?}: V(q) {} vs {q_end}",
            end(q)
        );
        assert!(
            (end(sv) - s_end).abs() < 2e-3,
            "{tier:?}: V(s) {} vs {s_end}",
            end(sv)
        );
    }
}

/// The pseudo transient's points are trials of one operating point: they leave nothing in
/// Verilog-A variables (the latch stays 0, the peak detector holds the OP value).
#[test]
fn ptran_leaves_verilog_a_variables_alone() {
    let p = deck_in("va", "va_latch_op");
    for ptran in [false, true] {
        let (r, w, st) = run(&p, ExecTier::Check, LuTier::T1, ptran, None);
        r.unwrap_or_else(|e| panic!("ptran {ptran}: {e}"));
        assert_eq!(st.op_path == OpPath::PseudoTran, ptran);
        let col = |n: &str| {
            let k = w.columns.iter().position(|c| c.eq_ignore_ascii_case(n));
            &w.data[k.unwrap_or_else(|| panic!("no column {n}"))]
        };
        let (d, q, pk) = (col("V(d)"), col("V(q)"), col("V(p)"));
        assert!(q.iter().all(|&v| v == 0.0), "ptran {ptran}: latch set");
        let top = d.iter().fold(0.0, |a: f64, &v| fs_spec::fmax(a, v));
        assert!(
            (pk[pk.len() - 1] - top).abs() < 1e-9,
            "ptran {ptran}: {pk:?} {top}"
        );
    }
}

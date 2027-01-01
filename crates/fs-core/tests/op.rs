//! OP strategy rules on synthetic decks (`tests/decks/core/op_*.net`; no
//! LTspice fixtures). Every run is in check mode (T0 and T1 in lockstep, bitwise).

use fs_core::{ExecTier, OpPath, PlanOptions, RunStats, Sim, plan};
use fs_ir::output::FlaggedWaveforms;
use fs_spec::SpecVersion;

fn run(name: &str, spec: SpecVersion) -> RunStats {
    run_opts(name, spec, &[])
}

/// `run` with `.options` keys added to the deck's (`(key, value)`).
fn run_opts(name: &str, spec: SpecVersion, opts: &[(&str, f64)]) -> RunStats {
    let p = fs_spec::manifest_dir!().join(format!("../../tests/decks/core/{name}.net"));
    let d = fs_front::load(&p, &fs_front::FrontOptions::default()).expect("deck loads");
    assert!(!d.has_errors(), "{name}: {}", d.render_diagnostics());
    let mut c = d
        .circuits
        .into_iter()
        .next()
        .map(std::sync::Arc::unwrap_or_clone)
        .expect("one circuit");
    for &(k, v) in opts {
        c.options.other.push(fs_ir::Param {
            key: k.into(),
            value: fs_ir::Value::Num(v),
        });
    }
    let p = plan(
        &c,
        &PlanOptions {
            spec,
            ..Default::default()
        },
    )
    .unwrap_or_else(|d| panic!("{d:?}"));
    let mut sim = Sim::new(&p).unwrap();
    let mut w = FlaggedWaveforms::default();
    sim.run_tran(ExecTier::Check, &mut w)
        .unwrap_or_else(|e| panic!("{name} {spec:?}: {e}"))
}

/// FSSPEC-2: the srcfact-0 solve of source stepping is a cold start
/// and gets `itl1` (100), not ITL2 (50). The deck's srcfact-0 solve needs ~71 iterations:
/// FSSPEC-2 completes source stepping; FSSPEC-1 fails it at srcfact 0 after ITL2 and reaches
/// the OP only through the final fallback (direct Newton with `max(itl1, 50) - 1` = 99 for the
/// deck's `itl1=100`, the same iterates).
#[test]
fn srcfact0_cold_start_gets_itl1() {
    let s2 = run("op_srcstep_itl1", SpecVersion::Fs2);
    let s1 = run("op_srcstep_itl1", SpecVersion::Fs1);
    println!(
        "FSSPEC-2 {:?} {} its; FSSPEC-1 {:?} {} its",
        s2.op_path, s2.op_iterations, s1.op_path, s1.op_iterations
    );
    assert_eq!(s2.op_path, OpPath::Source);
    assert_eq!(s1.op_path, OpPath::Direct);
    // FSSPEC-1: ITL2 failed iterations at srcfact 0, then the fallback's direct Newton
    let cold = s1.op_iterations - 50;
    assert!(
        (51..=100).contains(&cold),
        "the srcfact-0 solve must need more than ITL2 and at most itl1 iterations: {cold}"
    );
    assert!(
        s2.op_iterations > cold,
        "FSSPEC-2 = srcfact-0 solve + stepping"
    );
}

/// `.options itl6=N` sets LTspice's source-step levels to
/// 1/N, then +10/N (LTspice 17.2.4 probes); `itl6=1` turns source
/// stepping off. op_itl6 steps first with LTspice's levels (`fs_srclt=1`) and converges at every
/// level: the sources-off solve plus 5 levels for N = 33 (1/33, 11/33, 21/33, 31/33, 1), plus
/// 2 for N = 8 (1/8, 1), plus 1 for N = 2 (1/2, then 1 since 1/2 + 10/2 > 1); with N = 1 the
/// direct Newton (run as a disabled method) solves the OP first.
#[test]
fn itl6_sets_the_source_step_count() {
    for (n, want_steps, want_path) in [
        (None, 6, OpPath::Source),
        (Some(33.0), 6, OpPath::Source),
        (Some(8.0), 3, OpPath::Source),
        (Some(2.0), 3, OpPath::Source),
        (Some(1.0), 0, OpPath::Direct),
    ] {
        let opts: Vec<(&str, f64)> = n.map(|v| ("itl6", v)).into_iter().collect();
        let s = run_opts("op_itl6", SpecVersion::Fs2, &opts);
        println!("itl6 {n:?}: {:?}, srclt_steps {}", s.op_path, s.srclt_steps);
        assert_eq!(s.op_path, want_path, "itl6 {n:?}");
        assert_eq!(s.srclt_steps, want_steps, "itl6 {n:?}");
    }
}

/// The OP's last method (op.rs 9.) repeats source stepping
/// with LTspice 17.2.4's source scaling (B outputs scaled by srcfact). op_srcscale_lt's B
/// source drives a breakdown junction that every method with FSSPEC-1's scaling fails on (the
/// B output stays at full scale, so its ramps are no homotopy; the OP fails without method 9);
/// LTspice's scaling ramps the drive and solves it. `fs_srcscale=1` takes that path at once.
#[test]
fn lt_source_scaling_is_the_last_op_method() {
    for spec in [SpecVersion::Fs1, SpecVersion::Fs2] {
        let s = run("op_srcscale_lt", spec);
        println!(
            "{spec:?}: {:?} {} its, src_lt_ops {}",
            s.op_path, s.op_iterations, s.src_lt_ops
        );
        assert_eq!(s.op_path, OpPath::Source, "{spec:?}");
        assert_eq!(s.src_lt_ops, 1, "{spec:?}: solved by method 9");
    }
}

/// With LTspice's source scaling (`fs_srcscale=1`, the OP's
/// method 9) source stepping scales a B current source's expression but not its `Rpar`
/// (elab lowers it into the expression as `+ V(p,n)/Rpar`). The bistable probes
/// srcstep_rpar{a,b,c} start at 1.5 V when the 1k stays at srcfact 0 and at 3 V when it is
/// scaled away, and the ramp ends on the branch at -1 V or 4 V: LTspice 17.2.4 gives -1 for
/// `Rpar=1k` and for a separate 1k resistor, 4 for a `V(x)/1k` term in the expression
#[test]
fn source_stepping_keeps_the_rpar_of_a_b_source() {
    let vx = |name: &str| {
        let p = fs_spec::manifest_dir!().join(format!("../../tests/decks/core/{name}.net"));
        let d = fs_front::load(&p, &fs_front::FrontOptions::default()).expect("deck loads");
        assert!(!d.has_errors(), "{name}: {}", d.render_diagnostics());
        let mut c = d
            .circuits
            .into_iter()
            .next()
            .map(std::sync::Arc::unwrap_or_clone)
            .expect("one circuit");
        // LTspice's source scaling in every method (study option, / op.rs 9.)
        c.options.other.push(fs_ir::Param {
            key: "fs_srcscale".into(),
            value: fs_ir::Value::Num(1.0),
        });
        let p = plan(&c, &PlanOptions::default()).unwrap_or_else(|d| panic!("{d:?}"));
        let mut sim = Sim::new(&p).unwrap();
        let mut w = fs_ir::output::Waveforms::default();
        let st = sim
            .run_op(ExecTier::Check, &mut w)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(st.op_path, OpPath::Source, "{name}");
        let c = w
            .columns
            .iter()
            .position(|c| c.eq_ignore_ascii_case("v(x)"))
            .expect("V(x)");
        w.data[c][0]
    };
    for (name, want) in [
        ("srcstep_rpara", -1.0),
        ("srcstep_rparb", -1.0),
        ("srcstep_rparc", 4.0),
    ] {
        let v = vx(name);
        println!("{name}: V(x) = {v}");
        assert!(
            (v - want).abs() < 1e-3,
            "{name}: V(x) = {v}, LTspice {want}"
        );
    }
}

/// LTspice's initial-diagonal gmin raise (-A): on op_gmin_raise the
/// stepping fails at its first diagonal (10 S) from x = 0; LTspice raises the diagonal x10 up
/// to 1e5 S and then steps down to the OP (probe gc_b). Without the raise every OP method fails
/// on this deck (checked by setting `GMIN_LT_RAISE_MAX` to 10: the skipped OP's transient then
/// fails at t = 0).
#[test]
fn gmin_stepping_raises_the_initial_diagonal() {
    let s = run("op_gmin_raise", SpecVersion::Fs2);
    assert_eq!(s.op_path, OpPath::Gmin, "{s:?}");
}

/// stage 2: a warm-started `.op` (`Sim::set_op_start`, the points of a
/// `.dc temp` level) continues Newton from the previous point's solution: no OP status line
/// (`OpPath::None`), never more iterations than the cold OP and fewer over the sweep (the
/// 31.6 -> 100 degC point takes as many), the same solution within the Newton
/// tolerance; check mode (T0 and T1 in lockstep) agrees. A vector of the wrong length is
/// ignored: the run is bitwise the cold one.
#[test]
fn warm_start_continues_from_the_previous_point() {
    let p = fs_spec::manifest_dir!().join("../../tests/decks/devprobe/rs4_dtdec.net");
    let d = fs_front::load(&p, &fs_front::FrontOptions::default()).expect("deck loads");
    assert!(!d.has_errors(), "{}", d.render_diagnostics());
    assert_eq!(d.circuits.len(), 5, "one circuit per temperature");
    let solve = |c: &fs_ir::Circuit, start: Option<fs_core::OpStart>| {
        let p = plan(c, &PlanOptions::default()).unwrap_or_else(|d| panic!("{d:?}"));
        let mut sim = Sim::new(&p).unwrap();
        sim.keep_op_solution();
        if let Some(x) = start {
            sim.set_op_start(x);
        }
        let mut w = fs_ir::output::Waveforms::default();
        let st = sim
            .run_op(ExecTier::Check, &mut w)
            .unwrap_or_else(|e| panic!("{e:?}"));
        (st, sim.op_solution().clone())
    };
    let (_, mut prev) = solve(&d.circuits[0], None);
    let (mut n_warm, mut n_cold) = (0, 0);
    assert!(!prev.0.is_empty());
    for c in &d.circuits[1..] {
        let (cold, xc) = solve(c, None);
        let (warm, xw) = solve(c, Some(prev.clone()));
        assert_eq!(warm.op_path, OpPath::None, "temp {}", c.temp);
        assert_ne!(cold.op_path, OpPath::None, "temp {}", c.temp);
        assert!(
            warm.op_iterations <= cold.op_iterations,
            "temp {}: warm {} cold {}",
            c.temp,
            warm.op_iterations,
            cold.op_iterations
        );
        (n_warm, n_cold) = (n_warm + warm.op_iterations, n_cold + cold.op_iterations);
        for (a, b) in xw.0.iter().zip(&xc.0) {
            assert!(
                (a - b).abs() <= 1e-6 * fs_spec::fmax(b.abs(), 1e-6),
                "temp {}: {a} {b}",
                c.temp
            );
        }
        let (bad, xb) = solve(c, Some((vec![0.5; prev.0.len() + 1], prev.1)));
        assert_eq!(bad.op_path, cold.op_path);
        assert_eq!(bad.op_iterations, cold.op_iterations);
        assert_eq!(
            xb.0.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
            xc.0.iter().map(|v| v.to_bits()).collect::<Vec<_>>()
        );
        prev = xw;
    }
    assert!(n_warm < n_cold, "warm {n_warm} cold {n_cold}");
}

/// (public pchan VDMOS latch probe p30): LTspice 17.2.4 finds the OP by source stepping,
/// V(l) = -1.5347 (with `srcsteps=0` by its pseudo transient). The deck's
/// solution jumps from the ideal diode's forward knee (V(l) = 1) to its reverse branch
/// (V(l) < -1) as the sources rise. fastspice: every method up to 9. fails (Newton cycles across
/// the fold; node L has no capacitance, so the plain pseudo transient cannot move it); op.rs 10.
/// (node pseudo-capacitance) finds it. Tolerance: LTspice's printed resolution (5e-5) plus the
/// Newton tolerance (reltol 1e-3 * |V| + vntol 1e-6) of either simulator's converged point.
#[test]
fn pchan_latch_op_converges_like_ltspice() {
    let p = fs_spec::manifest_dir!().join("../../tests/decks/core/op_pchan_latch.net");
    let d = fs_front::load(&p, &fs_front::FrontOptions::default()).expect("deck loads");
    assert!(!d.has_errors(), "{}", d.render_diagnostics());
    let c = d
        .circuits
        .into_iter()
        .next()
        .map(std::sync::Arc::unwrap_or_clone)
        .expect("one circuit");
    let p = plan(&c, &PlanOptions::default()).unwrap_or_else(|d| panic!("{d:?}"));
    let mut sim = Sim::new(&p).unwrap();
    let mut w = fs_ir::output::Waveforms::default();
    let st = sim
        .run_op(ExecTier::Check, &mut w)
        .unwrap_or_else(|e| panic!("op_pchan_latch: {e}"));
    let v = |n: &str| {
        let c = w
            .columns
            .iter()
            .position(|c| c.eq_ignore_ascii_case(n))
            .unwrap_or_else(|| panic!("{n}"));
        w.data[c][0]
    };
    let (vl, vq) = (v("v(l)"), v("v(q)"));
    println!("{:?}: V(l) = {vl}, V(q) = {vq}", st.op_path);
    assert_eq!(st.op_path, OpPath::PseudoTran, "{st:?}");
    assert_eq!(st.ptran_pcap_ops, 1, "{st:?}");
    let tol = |lt: f64| 5e-5 + 1e-3 * lt.abs() + 1e-6;
    assert!(
        (vl - -1.5347).abs() <= tol(-1.5347),
        "V(l) = {vl}, LTspice -1.5347"
    );
    assert!(
        (vq - -5.19e-5).abs() <= 5e-8 + 1e-3 * 5.19e-5 + 1e-6,
        "V(q) = {vq}, LTspice -5.19e-5"
    );
}

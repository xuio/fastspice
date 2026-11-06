//! Block LU path in the engine (M2): selection by
//! `PlanOptions::lu_block`, eligibility declines with a notice, results against the sparse LU.
//! Decks are generated into a temp dir (no LTspice fixtures; not part of the deck corpus).

use fs_core::{ExecTier, LuBlock, Plan, PlanOptions, Sim, plan};
use fs_ir::output::FlaggedWaveforms;

fn circuit(name: &str, text: &str) -> fs_ir::Circuit {
    let dir = std::env::temp_dir().join(format!("fs-lublk-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join(format!("{name}.net"));
    std::fs::write(&p, text).unwrap();
    let d = fs_front::load(&p, &fs_front::FrontOptions::default()).expect("deck loads");
    assert!(!d.has_errors(), "{name}: {}", d.render_diagnostics());
    d.circuits
        .into_iter()
        .next()
        .map(std::sync::Arc::unwrap_or_clone)
        .expect("one circuit")
}

fn plan_of(c: &fs_ir::Circuit, lu_block: LuBlock) -> Plan {
    plan(
        c,
        &PlanOptions {
            lu_block,
            ..Default::default()
        },
    )
    .unwrap_or_else(|d| panic!("{d:?}"))
}

fn tran(p: &Plan, tier: ExecTier) -> FlaggedWaveforms {
    let mut sim = Sim::new(p).unwrap();
    let mut w = FlaggedWaveforms::default();
    sim.run_tran(tier, &mut w).unwrap_or_else(|e| panic!("{e}"));
    w
}

/// A power-grid-like deck: resistor mesh with caps, V pads to ground, a floating 0 V short, an
/// inductor with Rser = 0 (no structural diagonal at DC), a current load and a diode.
fn grid_deck() -> String {
    let n = 6;
    let mut s = String::from("* block LU grid\n");
    for i in 0..n {
        for j in 0..n {
            if i + 1 < n {
                s += &format!(
                    "R{i}_{j}v n{i}_{j} n{}_{j} {}\n",
                    i + 1,
                    1.0 + 0.1 * j as f64
                );
            }
            if j + 1 < n {
                s += &format!(
                    "R{i}_{j}h n{i}_{j} n{i}_{} {}\n",
                    j + 1,
                    0.5 + 0.07 * i as f64
                );
            }
            s += &format!("C{i}_{j} n{i}_{j} 0 {}p\n", 1 + (i * j) % 5);
        }
    }
    s += "V1 n0_0 0 1.8\nV2 pad 0 PULSE(0 1.8 1n 0.2n 0.2n 3n 8n)\nRpad pad n5_5 0.2\n";
    s += "Vs n2_3 m 0\nRm m n3_3 0.3\n";
    s += "L1 n0_5 x 2n Rser=0\nRx x 0 50\n";
    s += "I1 n4_1 0 PULSE(0 10m 2n 1n 1n 2n 10n)\n";
    s += "D1 n3_0 0 dmod\n.model dmod D(Is=1e-14)\n";
    s += ".tran 0 20n\n.end\n";
    s
}

fn max_rel_diff(a: &FlaggedWaveforms, b: &FlaggedWaveforms) -> f64 {
    worst_rel_diff(a, b).0
}

/// Worst |a - interp(b)| / tol over a's time points: (value, time, column).
fn worst_rel_diff(a: &FlaggedWaveforms, b: &FlaggedWaveforms) -> (f64, f64, String) {
    worst_rel_diff_where(a, b, |_, _| true)
}

/// As `worst_rel_diff`, over the (column, time) points of `a` that `keep` accepts.
fn worst_rel_diff_where(
    a: &FlaggedWaveforms,
    b: &FlaggedWaveforms,
    keep: impl Fn(&str, f64) -> bool,
) -> (f64, f64, String) {
    assert_eq!(a.waves.columns, b.waves.columns);
    let (ta, tb) = (&a.waves.scale, &b.waves.scale);
    let mut worst = (0.0f64, 0.0f64, String::new());
    for (c, (ya, yb)) in a.waves.data.iter().zip(&b.waves.data).enumerate() {
        let m = ya.iter().fold(0.0f64, |m, v| fs_spec::fmax(m, v.abs()));
        let tol = 1e-3 * m
            + if a.waves.columns[c].starts_with("I(") {
                1e-12
            } else {
                1e-6
            };
        for (k, &t) in ta.iter().enumerate() {
            if !keep(&a.waves.columns[c], t) {
                continue;
            }
            // linear interpolation of b at t
            let j = tb.partition_point(|&x| x < t).min(tb.len() - 1);
            let yi = if j == 0 || tb[j] == t {
                yb[j]
            } else {
                let w = (t - tb[j - 1]) / (tb[j] - tb[j - 1]);
                yb[j - 1] + w * (yb[j] - yb[j - 1])
            };
            let e = (ya[k] - yi).abs() / tol;
            if e > worst.0 {
                worst = (e, t, a.waves.columns[c].clone());
            }
        }
    }
    worst
}

#[test]
fn forced_block_runs_grid_and_matches_sparse() {
    let c = circuit("grid", &grid_deck());
    let ps = plan_of(&c, LuBlock::Off);
    let pb = plan_of(&c, LuBlock::Force);
    assert!(!ps.lu_block() && ps.lu_notice().is_none());
    assert!(pb.lu_block(), "{:?}", pb.lu_notice());
    assert!(pb.lu_notice().unwrap().contains("block LU used"));
    let ws = tran(&ps, ExecTier::T1);
    // check mode: T0 and T1 in lockstep, bitwise (the block executor is the same in both)
    let wb = tran(&pb, ExecTier::Check);
    let wb1 = tran(&pb, ExecTier::T1);
    assert_eq!(wb.waves.scale, wb1.waves.scale);
    let r = max_rel_diff(&ws, &wb);
    println!(
        "grid: sparse {} points, block {} points, worst err/tol {r:.3e}, bitwise equal: {}",
        ws.waves.scale.len(),
        wb.waves.scale.len(),
        ws.waves.data == wb.waves.data
    );
    assert!(r <= 1.0, "block vs sparse outside LT tolerance: {r}");
}

#[test]
fn auto_keeps_sparse_within_g14() {
    let c = circuit("grid_auto", &grid_deck());
    let pa = plan_of(&c, LuBlock::Auto);
    assert!(!pa.lu_block() && pa.lu_notice().is_none());
    let ps = plan_of(&c, LuBlock::Off);
    assert_eq!(
        tran(&pa, ExecTier::T1).waves.data,
        tran(&ps, ExecTier::T1).waves.data
    );
}

/// Block LU selection: `Auto` is the default; an eligible circuit whose S1 program is
/// a loop program (over `fs_lumaxfma`) takes the block path with a notice naming the reason, and
/// its results stay within the LTspice tolerance of the loop tier; an ineligible looped circuit
/// keeps the loop tier silently (today's engine, bitwise).
#[test]
fn auto_takes_block_for_loop_programs() {
    assert_eq!(PlanOptions::default().lu_block, LuBlock::Auto);
    let deck = grid_deck().replace(".tran", ".options fs_lumaxfma=10\n.tran");
    let c = circuit("grid_loop", &deck);
    let pa = plan_of(&c, LuBlock::Auto);
    assert!(pa.lu_block(), "{:?}", pa.lu_notice());
    let n = pa.lu_notice().expect("a notice");
    assert!(
        n.contains("block LU used (sparse S1 program is a loop program")
            && n.contains("fs_lumaxfma=10"),
        "{n}"
    );
    let ps = plan_of(&c, LuBlock::Off);
    assert!(!ps.lu_block());
    let wa = tran(&pa, ExecTier::T1);
    assert_eq!(wa.waves.data, tran(&pa, ExecTier::Check).waves.data);
    let r = max_rel_diff(&tran(&ps, ExecTier::T1), &wa);
    assert!(r <= 1.0, "block vs loop tier outside LT tolerance: {r}");
    // ineligible (a VCVS): the loop tier, no notice, bitwise equal to Off
    let deck = deck.replace(".tran", "E1 e 0 n1_1 0 2\nRe e 0 1k\n.tran");
    let c = circuit("grid_loop_e", &deck);
    let pa = plan_of(&c, LuBlock::Auto);
    assert!(!pa.lu_block() && pa.lu_notice().is_none());
    assert_eq!(
        tran(&pa, ExecTier::T1).waves.data,
        tran(&plan_of(&c, LuBlock::Off), ExecTier::T1).waves.data
    );
}

#[test]
fn controlled_source_declines_loudly_and_runs_sparse() {
    let deck = "* vcvs\nV1 a 0 PULSE(0 1 1n 1n 1n 5n 20n)\nR1 a b 1k\nC1 b 0 1p\n\
                E1 c 0 b 0 2\nR2 c 0 1k\n.tran 0 20n\n.end\n";
    let c = circuit("vcvs", deck);
    let pb = plan_of(&c, LuBlock::Force);
    assert!(!pb.lu_block());
    let n = pb.lu_notice().expect("a notice");
    assert!(
        n.contains("core:matrix:block-declined") && n.contains("e1"),
        "{n}"
    );
    let ps = plan_of(&c, LuBlock::Off);
    assert_eq!(
        tran(&pb, ExecTier::T1).waves.data,
        tran(&ps, ExecTier::T1).waves.data
    );
}

#[test]
fn small_signal_analysis_declines() {
    let deck = "* ac\nV1 a 0 AC 1\nR1 a b 1k\nC1 b 0 1p\n.ac dec 5 1k 1g\n.end\n";
    let c = circuit("acdeck", deck);
    let pb = plan_of(&c, LuBlock::Force);
    assert!(!pb.lu_block());
    assert!(pb.lu_notice().unwrap().contains("complex LU"));
}

/// Step grid + factor cache, sparse and block LU: on a linear deck
/// (no diode: the matrix depends on the step only) the opt-in grid (`.options fs_dtq=1`)
/// changes the step sequence (default and `fs_dtq=0`: no grid, bitwise equal), T0/T1 lockstep
/// (check mode) stays bitwise equal with the cache, debug builds recompute every cache hit, and
/// the grid run is as accurate as the run without the grid against a fine-step reference
/// (metric below). On the nonlinear deck (diode) the gate stays closed: bitwise the same run
/// with and without the option.
#[test]
fn step_grid_and_factor_cache() {
    let lin = grid_deck().replace("D1 n3_0 0 dmod\n", "");
    let grid = |d: &str| d.replace(".tran", ".options fs_dtq=1\n.tran");
    let off = |d: &str| d.replace(".tran", ".options fs_dtq=0\n.tran");
    for lb in [LuBlock::Off, LuBlock::Force] {
        let p_on = plan_of(&circuit("lin_on", &grid(&lin)), lb);
        let p_off = plan_of(&circuit("lin_off", &lin), lb);
        let wz = tran(&plan_of(&circuit("lin_zero", &off(&lin)), lb), ExecTier::T1);
        let on = tran(&p_on, ExecTier::Check);
        let on1 = tran(&p_on, ExecTier::T1);
        let wo = tran(&p_off, ExecTier::T1);
        assert_eq!(on.waves.scale, on1.waves.scale, "{lb:?}");
        assert_eq!(on.waves.data, on1.waves.data, "{lb:?}");
        assert_eq!(
            wz.waves.scale, wo.waves.scale,
            "{lb:?}: fs_dtq=0 is the default"
        );
        assert_eq!(wz.waves.data, wo.waves.data, "{lb:?}");
        assert_ne!(
            on.waves.scale, wo.waves.scale,
            "{lb:?}: the step grid did not apply"
        );
        // Accuracy metric. Grid-on and grid-off are two different valid step
        // sequences, so comparing them directly (interpolating one at the other's points with
        // the 1e-3 relative tolerance) measures their combined truncation error, which on the
        // capacitor currents after the 0.2 ns pulse corners is ~100x tol for EACH run against a
        // fine-step reference (measured: all columns grid-on 171, grid-off 160; voltages
        // 0.48 vs 0.47). So both runs are judged against a fine-step reference without the grid
        // (maxstep 2p): (a) node voltages of both within the LT tolerance, (b) over all columns
        // the grid run's worst error is no more than 25 % (+1 tol) above the no-grid run's: the
        // grid must not cost accuracy relative to the step sequence it replaces.
        let fine = off(&lin).replace(".tran 0 20n", ".tran 0 20n 0 2p");
        let wf = tran(&plan_of(&circuit("lin_fine", &fine), lb), ExecTier::T1);
        let volts = |c: &str, _: f64| c.starts_with("V(");
        let (v_on, v_off) = (
            worst_rel_diff_where(&on, &wf, volts),
            worst_rel_diff_where(&wo, &wf, volts),
        );
        let (a_on, a_off) = (worst_rel_diff(&on, &wf), worst_rel_diff(&wo, &wf));
        println!(
            "{lb:?}: grid {} points, no grid {} points; vs fine ({} points) err/tol: \
             V grid {:.3e} no grid {:.3e}; all grid {:.3e} ({} at {:.4e}) no grid {:.3e}",
            on.waves.scale.len(),
            wo.waves.scale.len(),
            wf.waves.scale.len(),
            v_on.0,
            v_off.0,
            a_on.0,
            a_on.2,
            a_on.1,
            a_off.0
        );
        assert!(
            v_on.0 <= 1.0,
            "{lb:?}: grid voltages outside LT tolerance: {v_on:?}"
        );
        assert!(
            v_off.0 <= 1.0,
            "{lb:?}: no-grid voltages outside LT tolerance: {v_off:?}"
        );
        assert!(
            a_on.0 <= 1.25 * a_off.0 + 1.0,
            "{lb:?}: grid less accurate than no grid: {a_on:?} vs {a_off:?}"
        );
        let nl = grid_deck();
        let a = tran(&plan_of(&circuit("nl_on", &grid(&nl)), lb), ExecTier::T1);
        let b = tran(&plan_of(&circuit("nl_off", &nl), lb), ExecTier::T1);
        assert_eq!(
            a.waves.scale, b.waves.scale,
            "{lb:?}: nonlinear deck must not be gridded"
        );
        assert_eq!(a.waves.data, b.waves.data, "{lb:?}");
    }
}

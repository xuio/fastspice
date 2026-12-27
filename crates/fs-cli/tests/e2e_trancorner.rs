//! Transient and expression corner cases of 1.0.5, each against the closed form:
//! a `.ic` release without `uic`, the TIMER period, vertical PWL edges, integer powers at 0,
//! tables with a repeated x.

mod common;
use common::{interp, meas_lines, real, try_run_text};

/// Check mode (T0 = T1 = T2), then the default run.
fn run(name: &str, text: &str) -> common::Run {
    try_run_text(name, text, &["--mode", "check"]).unwrap_or_else(|e| panic!("check: {e}"));
    try_run_text(name, text, &[]).unwrap_or_else(|e| panic!("{e}"))
}

fn meas(r: &common::Run, key: &str) -> f64 {
    let m = meas_lines(r.log.lines());
    let hit = m.iter().find(|(k, _)| k.eq_ignore_ascii_case(key));
    hit.unwrap_or_else(|| panic!("no .meas {key}: {}", r.log)).1
}

fn near(a: f64, b: f64, tol: f64, what: &str) {
    assert!((a - b).abs() <= tol, "{what}: {a:e}, want {b:e} +- {tol:e}");
}

/// V(a) = 5 exp(-t / 1 ns) after the release, in a 1 ms run. Before: V(10n) = 0.374 V.
/// LTspice 17.2.4 has 2.02e-4 V at 10 ns, the exact value is 2.27e-4 V.
#[test]
fn ic_release_without_uic_is_resolved() {
    let deck = |hold: &str, c: &str| {
        format!(
            "* release\nC1 a 0 1p{c}\nR1 a 0 1k\n{hold}.tran 0 1m\n\
             .meas tran v10 FIND V(a) AT 10n\n.meas tran iv INTEG V(a)\n.end\n"
        )
    };
    for (n, hold, c) in [("ic", ".ic V(a)=5\n", ""), ("cic", "", " ic=5")] {
        let r = run(&format!("tcorner_{n}"), &deck(hold, c));
        near(meas(&r, "v10"), 2.27e-4, 5e-5, n);
        near(meas(&r, "iv"), 5e-9, 5e-10, n);
    }
}

/// An inductor's `ic=` is released the same way: I = 1 A exp(-t / 1 ns) in 1 kohm.
#[test]
fn inductor_ic_release_is_resolved() {
    let r = run(
        "tcorner_lic",
        "* release\nL1 a 0 1u ic=1m Rser=0\nR1 a 0 1k\n.tran 0 1m\n\
         .meas tran iv INTEG V(a)\n.end\n",
    );
    // the flux L*I = 1e-9 Vs
    near(meas(&r, "iv").abs(), 1e-9, 1e-10, "flux");
}

/// A hold at the circuit's own operating point changes nothing: the same time points.
#[test]
fn ic_at_the_operating_point_keeps_the_steps() {
    let deck = |ic: &str| {
        format!("* hold at OP\nV1 s 0 2\nR1 s a 1k\nR2 a 0 1k\nC1 a 0 1n\n{ic}.tran 0 1m\n.end\n")
    };
    let a = run("tcorner_op0", &deck(""));
    let b = run("tcorner_op1", &deck(".ic V(a)=1\n"));
    assert_eq!(a.plots[0].x(), b.plots[0].x());
}

/// A source with vertical edges into a capacitor (I) and across a resistor (V). Exact:
/// 5.25 V and 5.25e-6 Vs (before: 7.43; LTspice 17.2.4: 1254 V, it ramps from the point before).
#[test]
fn vertical_pwl_edge_has_the_exact_integral() {
    let w = "PWL(0 0 1m 0 1m 5 1.001m 5 1.0011m 0)";
    for uic in ["", " uic"] {
        let r = run(
            "tcorner_edge",
            &format!(
                "* vertical edge\nI1 0 a {w}\nC1 a 0 1u\nRa a 0 1g\nV2 b 0 {w}\nR2 b 0 1k\n\
                 .tran 0 10m 0{uic}\n.meas tran q FIND V(a) AT 10m\n.meas tran iv INTEG V(b)\n\
                 .end\n"
            ),
        );
        near(meas(&r, "q"), 5.25, 0.01, "V(a)");
        near(meas(&r, "iv"), 5.25e-6, 0.01e-6, "INTEG V(b)");
        // the point on the edge has the value before it
        let (t, v) = (r.plots[0].x(), real(&r.plots[0], "v(b)"));
        near(interp(t, v, 1e-3), 0.0, 0.0, "V(b) at the edge");
    }
}

/// Three points at one time, then a 1 us pulse in a 10 s run (exact 5.25e-6; before
/// 2.9e-3, LTspice 1.25), and a falling edge at the last point into an RC.
#[test]
fn three_points_at_one_time_and_a_last_edge() {
    let r = run(
        "tcorner_edge3",
        "* three points\nV1 b 0 PWL(0 0 1 0 1 2.5 1 5 1.000001 5 1.0000011 0)\nR1 b 0 1k\n\
         .tran 0 10 0\n.meas tran iv INTEG V(b)\n.end\n",
    );
    near(meas(&r, "iv"), 5.25e-6, 0.02e-6, "INTEG");
    let r = run(
        "tcorner_edge_rc",
        "* pulse from vertical edges\nV2 b 0 PWL(0 0 1m 0 1m 5 2m 5 2m 0)\nR3 b c 1k\nC3 c 0 1u\n\
         .tran 0 5m 0\n.meas tran iv INTEG V(b)\n.meas tran vc FIND V(c) AT 2m\n.end\n",
    );
    near(meas(&r, "iv"), 5e-3, 5e-6, "INTEG");
    near(
        meas(&r, "vc"),
        5.0 * (1.0 - 1.0 / std::f64::consts::E),
        5e-3,
        "V(c)",
    );
}

/// A capacitor straight across the source: the jump's charging current is one pulse of
/// C dV = 5 uC and does not ring on under the trapezoidal steps after it. The rows are smoothed
/// like LTspice's, which hides ringing at regular steps, so the current is integrated by .meas.
#[test]
fn vertical_edge_across_a_capacitor_does_not_ring() {
    let r = run(
        "tcorner_edge_c",
        "* C across the source\nV1 b 0 PWL(0 0 1m 0 1m 5 2m 5)\nC1 b 0 1u\nR1 b c 100\nD1 c 0 DX\n\
         .model DX D(Is=1e-14 Cjo=100p Tt=10n)\n.tran 0 3m 0 100n\n\
         .meas tran late RMS I(V1) FROM 1.000001m TO 1.1m\n\
         .meas tran pk MAX abs(I(V1)) FROM 1.0000001m TO 3m\n.end\n",
    );
    // (5 V - a diode) / 100 ohm
    near(meas(&r, "late"), 0.0425, 0.001, "RMS after the edge");
    // 100 ps after the edge the diode may still be uncharged: at most 5 V / 100 ohm
    let pk = meas(&r, "pk");
    assert!((0.04..=0.0501).contains(&pk), "peak after the edge: {pk}");
}

/// 100 periods of a free-running TIMER take 100 * (maxon + minoff) at the default step
/// (before: 8.195 us per period).
#[test]
fn timer_period_has_no_drift() {
    let r = run(
        "tcorner_timer",
        "* TIMER\nVg g 0 1\nA1 g 0 0 0 0 0 q 0 timer maxon=5u minoff=3u vtgo=.5 vhgo=.1 trise=10n\n\
         Rq q 0 1k\n.tran 0 1m 0\n.meas tran t2 FIND time WHEN V(q)=0.5 RISE=2\n\
         .meas tran t102 FIND time WHEN V(q)=0.5 RISE=102\n.end\n",
    );
    let per = (meas(&r, "t102") - meas(&r, "t2")) / 100.0;
    near(per, 8e-6, 0.005e-6, "period");
}

/// The operating point starts from 0 V, where these slopes were NaN and it failed.
#[test]
fn integer_powers_and_vertical_tables_solve_from_zero() {
    for (n, e, want) in [
        ("p0", "V(a)**0", 1.0),
        ("pm1", "V(b)*V(a)**-1", 1.5),
        ("pm2", "V(b)*V(a)**-2", 0.75),
        ("tab", "table(V(a),0,1,0,1,1,2,4,5)", 3.0),
    ] {
        let r = run(
            &format!("tcorner_{n}"),
            &format!(
                "* slope at 0\nVa sa 0 2\nRa sa a 1k\nVb sb 0 3\nRb sb b 1k\nB1 o 0 V={e}\n\
                 Ro o 0 1k\n.op\n.end\n"
            ),
        );
        near(real(&r.plots[0], "v(o)")[0], want, 1e-6, e);
    }
    // a base that stays at 0 in a transient (Vx: a nonzero source, so the OP is solved and not
    // found by inspection)
    let r = run(
        "tcorner_ptr",
        "* base 0\nVx x 0 1\nRx x 0 1k\nVa a 0 0\nRa a 0 1k\nB1 o 0 V=V(a)**0\nRo o 0 1k\n.tran 1m\n.end\n",
    );
    assert!(
        real(&r.plots[0], "v(o)")
            .iter()
            .all(|&v| (v - 1.0).abs() < 1e-9)
    );
}

//! End to end: lossless transmission line probes (`tests/decks/devprobe/tl_*.net`) through
//! `fastspice -b` against their LTspice 17.2.4 fixtures. Transient errors are
//! relative to the LTspice column's peak-to-peak span; the worst points sit on edges, where the
//! two engines' time grids (and LTspice's output smoothing of a kink between them) differ.

mod common;

use common::*;

/// LTspice's number of transient points (before the fixture thinning).
fn lt_points(name: &str) -> Option<usize> {
    let p = root().join(format!("tests/fixtures/ltspice/devprobe/{name}.json"));
    fs_spec::parse_test_input(p, |s| {
        let v: serde_json::Value = serde_json::from_str(s).ok()?;
        v["thinned_from"]
            .as_u64()
            .map(|n| n as usize)
            .or_else(|| v["rows"].as_array().map(|r| r.len()))
    })
}

/// Every listed column within `tol` of LTspice (relative to span + 1 nV); our point count
/// within `pts` (relative) of LTspice's. Also runs the T0/T1 lockstep check mode.
fn check(name: &str, cols: &[&str], tol: f64, pts: f64) {
    let (Some(lt), Some(run)) = (fixture(name), run_deck(name, &["--raw-double"])) else {
        eprintln!("skip {name}: decks not present");
        return;
    };
    let p = &run.plots[0];
    for c in cols {
        let (e, t) = tran_err(p, &lt, c, 1e-9);
        eprintln!("{name} {c}: {e:.2e} at {t:e}");
        assert!(e <= tol, "{name} {c}: {e:e} at {t:e} > {tol:e}");
    }
    let (ours, theirs) = (p.x().len(), lt_points(name).unwrap());
    eprintln!("{name}: points ours {ours} LTspice {theirs}");
    assert!(
        (ours as f64 - theirs as f64).abs() <= pts * theirs as f64,
        "{name}: {ours} points vs LTspice {theirs}"
    );
    run_deck(name, &["--mode", "check"]).expect("check mode");
}

#[test]
fn tl_matched_line_delays_the_edge() {
    check("tl_match", &["v(a)", "v(b)"], 1.5e-2, 0.06);
}

#[test]
fn tl_open_and_shorted_far_end() {
    check("tl_open", &["v(a)", "v(b)"], 2e-2, 0.06);
    check("tl_short", &["v(a)", "v(b)", "v(c)"], 1.5e-2, 0.06);
}

#[test]
fn tl_delay_vs_step_and_corners() {
    check("tl_tdodd", &["v(a)", "v(b)"], 3e-3, 0.06);
    // Td = 10 ps << edges: step capped at Td/2 like LTspice
    check("tl_tdfast", &["v(a)", "v(b)"], 1e-3, 0.02);
    // Td = 1 ns << maxstep: LTspice steps exactly Td/2 (20014 points)
    check("tl_tdsmall", &["v(a)", "v(b)"], 1e-6, 0.01);
    // Td = 100 ns >> maxstep: no cap
    check("tl_tdlong", &["v(a)", "v(b)"], 1.5e-2, 0.06);
}

#[test]
fn tl_cascade_and_subcircuit() {
    check("tl_cascade", &["v(a)", "v(b)", "v(c)", "v(d)"], 5e-3, 0.06);
    check("tl_optran", &["v(a)", "v(b)"], 2e-3, 0.06);
}

#[test]
fn tl_operating_point() {
    let (Some(lt), Some(run)) = (fixture("tl_op"), run_deck("tl_op", &["--raw-double"])) else {
        return;
    };
    // the line is a wire for the differential mode (V1 = V2, I1 = -I2), like SPICE3
    for c in ["v(a)", "v(m1)", "v(b)", "v(m2)"] {
        let j = lt.0.iter().position(|n| n == c).unwrap();
        let ours = real(&run.plots[0], c)[0];
        assert!(
            rel(ours, lt.1[0][j], 1e-12) < 1e-9,
            "{c}: {ours} vs {}",
            lt.1[0][j]
        );
    }
    run_deck("tl_op", &["--mode", "check"]).expect("check mode");
}

/// A lossless line that reflects everything, shorted at one end and open at the other. Its
/// wave is 2 V for ever. THE BOUND HERE IS THE SIZE OF A KNOWN FAULT, not a wanted value: the
/// history is read with a parabola through three points (LTspice's rule), and with steps that repeat
/// unevenly the wave grows, by up to 0.041 % per round trip (12 % in 500 delays, the worst of 67
/// patterns). LTspice 17.2.4 loses 35 % of it on the same deck. The test holds that it gets no
/// worse, that even steps short against the delay keep the wave, and that a loss of 0.1 % of Z0
/// stops the growth, as the guide says.
#[test]
fn a_resonant_line_grows_no_more_than_known() {
    let run = |steps: [f64; 3], loss: f64, max: &str| {
        let [rise, on, fall] = steps;
        let period = rise + on + fall;
        let r = try_run_text(
            "tl_resonant",
            &format!(
                "* resonant line\nV1 in 0 PULSE(0 1 0 0.3u 0.3u 0.4u)\nRs in x {loss}\n\
                 T1 x 0 out 0 Td=1u Z0=50\nR1 out 0 1T\n\
                 Vc c 0 PULSE(0 1 0 {rise}u {fall}u {on}u {period:.6}u)\nRc c 0 1k\n\
                 .tran 0 500u 0 {max}\n.options plotwinsize=0\n\
                 .meas tran early MAX abs(V(out)) FROM 2u TO 22u\n\
                 .meas tran late MAX abs(V(out)) FROM 480u TO 500u\n.end\n"
            ),
            &[],
        )
        .unwrap_or_else(|e| panic!("{e}"));
        let m = meas_lines(r.log.lines());
        let get = |n: &str| m.iter().find(|(k, _)| k == n).unwrap().1;
        (get("early"), get("late"))
    };
    let uneven = [[0.1651, 0.1242, 0.1145], [0.138, 0.057, 0.033]];
    for steps in uneven {
        let (early, late) = run(steps, 1e-9, "0.5u");
        assert!((early - 2.0).abs() < 0.05, "{steps:?}: {early}");
        assert!(late < 1.12 * early, "{steps:?}: {early} {late}");
        let (early, late) = run(steps, 0.05, "0.5u");
        assert!(late < early, "{steps:?} with a loss: {early} {late}");
    }
    let (early, late) = run([0.2; 3], 1e-9, "0.05u");
    assert!((late / early - 1.0).abs() < 1e-3, "{early} {late}");
}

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

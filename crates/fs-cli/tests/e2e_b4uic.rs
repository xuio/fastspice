//! BSIM4 under `uic`: `tests/decks/devprobe/b4_uic_inv` is a
//! BSIM4 inverter whose transient skips the OP. SPICE3 fills the BSIM4 state (IC voltages and the
//! charges at them) with one MODETRANOP | MODEUIC | MODEINITJCT load before the first step;
//! without it state1 was all zero, the first-step charge guard failed on every attempt and the
//! run ended with "timestep too small" at t = 0. Compared against LTspice 17.2.4's raw of the same
//! deck (fixture `b4_uic_inv.json`), in check mode (T0 = T1).
mod common;

use common::{fixture, interp, real, run_deck};

#[test]
fn bsim4_uic_first_step_vs_ltspice() {
    let (Some(run), Some((names, rows))) = (
        run_deck("b4_uic_inv", &["--mode", "check", "--raw-double"]),
        fixture("b4_uic_inv"),
    ) else {
        eprintln!("skip b4_uic_inv: deck or fixture not present");
        return;
    };
    assert!(
        rows.len() >= common::MIN_ROWS,
        "fixture rows {}",
        rows.len()
    );
    let p = &run.plots[0];
    let t = real(p, "time");
    assert!(
        *t.last().unwrap() >= 10e-9 * (1.0 - 1e-12),
        "run reached {:e}",
        t.last().unwrap()
    );
    // the PULSE edges (1 ns + k * 5 ns rise, 3.1 ns + k * 5 ns fall, 0.1 ns each) plus 150 ps of
    // switching are excluded: there a small time shift is a large value error
    let edges = [1.0e-9, 3.1e-9, 6.0e-9, 8.1e-9];
    // the t = 0+ charge-sharing jump is compared too: with the first step (the
    // default; `fs_uicfirst=0` gives 1e-13 s) ours is LTspice's 1e-16 s (1e-5 * maxstep)
    let skip = |x: f64| x <= 0.0 || edges.iter().any(|&e| x >= e && x <= e + 0.25e-9);
    let mut bad = Vec::new();
    for c in ["v(out)", "i(v1)", "id(m1)", "id(m2)"] {
        let j = names.iter().position(|n| n == c).expect("fixture column");
        let ys = real(p, c);
        let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
        for r in &rows {
            lo = fs_spec::fmin(lo, r[j]);
            hi = fs_spec::fmax(hi, r[j]);
        }
        let mut worst = (0.0f64, 0.0);
        for r in rows.iter().filter(|r| !skip(r[0])) {
            let e = (interp(p.x(), ys, r[0]) - r[j]).abs() / (hi - lo);
            if e > worst.0 || e.is_nan() {
                worst = (e, r[0]);
            }
        }
        eprintln!(
            "b4_uic_inv {c}: worst {:.2e} of span at {:e} s",
            worst.0, worst.1
        );
        // node voltage to 0.2 % of its span, currents to 5 % (as bsim4_tran_vs_ltspice)
        let bound = if c.starts_with('v') { 2e-3 } else { 5e-2 };
        if worst.0 > bound || worst.0.is_nan() {
            bad.push((c, worst));
        }
    }
    assert!(bad.is_empty(), "BSIM4 uic transient beyond bounds: {bad:?}");
}

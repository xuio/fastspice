//! Subcircuit port currents `Ix(U:p)` obey KCL: a pin connected to nothing
//! outside carries 0, and the port currents at a shared node sum with the outer branch
//! currents to 0, also at points the FSSPEC-2 S1 test accepted after iteration 1 (whose
//! verification load used to leave the nonlinear residual, ~reltol x device current, in the
//! columns). Deck `devprobe/port_float.net`; LTspice 17.2.4 fixture `devprobe/port_float.json`

mod common;
use common::{fixture, interp, real, run_deck};

fn max_abs(v: &[f64]) -> f64 {
    v.iter().fold(0.0, |m, x| fs_spec::fmax(m, x.abs()))
}

#[test]
fn floating_pin_carries_no_current() {
    let Some(run) = run_deck("port_float", &["--raw-double"]) else {
        eprintln!("skip: decks not present");
        return;
    };
    let p = &run.plots[0];
    // X1 VDMOS, X2 VDMOS, X3 diodes, X4 R + C, X5 MOS1: each pin p reaches only elements
    // inside; scale = the instance's current through its connected pin a
    for k in 1..=5 {
        let (fl, sc) = (
            max_abs(real(p, &format!("ix({k}:p)"))),
            max_abs(real(p, &format!("ix({k}:a)"))),
        );
        eprintln!("X{k}: max|Ix(p)| {fl:e}, max|Ix(a)| {sc:e}");
        // roundoff of the 2.2u companion conductance (the R + C instance: 2e-13 A at
        // 5e-3 A); the residual was 1.6e-5..1.5e-4 of the scale (base 5a0daa50)
        assert!(fl <= 1e-9 * sc, "X{k}: |Ix({k}:P)| {fl:e} vs scale {sc:e}");
    }
}

#[test]
fn port_currents_close_kcl_at_a_shared_node() {
    let Some(run) = run_deck("port_float", &["--raw-double"]) else {
        eprintln!("skip: decks not present");
        return;
    };
    let p = &run.plots[0];
    let iv = real(p, "i(v1)");
    let cols: Vec<&[f64]> = (1..=5).map(|k| real(p, &format!("ix({k}:a)"))).collect();
    let mut worst = 0.0f64;
    for (i, v) in iv.iter().enumerate() {
        let s = cols.iter().fold(*v, |a, c| a + c[i]);
        worst = fs_spec::fmax(worst, s.abs());
    }
    let sc = max_abs(iv);
    eprintln!("KCL at a: worst {worst:e}, max|I(V1)| {sc:e}");
    // was 1.1e-6 A at 0.2 A (X2's gate cells at the S1 verification load)
    assert!(worst <= 1e-9 * sc, "KCL at a {worst:e} vs {sc:e}");
}

#[test]
fn port_currents_match_ltspice() {
    let (Some(run), Some(lt)) = (
        run_deck("port_float", &["--raw-double"]),
        fixture("port_float"),
    ) else {
        eprintln!("skip: decks not present");
        return;
    };
    let p = &run.plots[0];
    let t = real(p, "time");
    let col = |n: &str| lt.0.iter().position(|c| c == n).expect(n);
    let lt_at = |j: usize, x: f64| {
        let ts: Vec<f64> = lt.1.iter().map(|r| r[0]).collect();
        let ys: Vec<f64> = lt.1.iter().map(|r| r[j]).collect();
        interp(&ts, &ys, x)
    };
    // the connected pins (smooth stretches; LTspice and ours step differently at the edges)
    for k in 1..=5 {
        let ours = real(p, &format!("ix({k}:a)"));
        let j = col(&format!("ix({k}:a)"));
        for x in [20e-6, 40e-6, 140e-6, 240e-6] {
            let (a, b) = (interp(t, ours, x), lt_at(j, x));
            let e = (a - b).abs() / b.abs();
            assert!(
                e < 1e-4,
                "Ix({k}:A) at {x:e}: ours {a:e} LTspice {b:e} rel {e:.2e}"
            );
        }
    }
    // the diode instance's floating pin: KCL in LTspice too (4e-12 A at 4e-2 A); the VDMOS
    // and MOS1 instances' floating pins are not KCL in LTspice (up to 9.6e-3 A, VDMOS)
    let sc = max_abs(real(p, "ix(3:a)"));
    let lt3 = max_abs(&lt.1.iter().map(|r| r[col("ix(3:p)")]).collect::<Vec<_>>());
    let ours3 = max_abs(real(p, "ix(3:p)"));
    assert!(lt3 <= 1e-9 * sc, "fixture: LTspice Ix(3:P) {lt3:e}");
    assert!(ours3 <= 1e-9 * sc, "Ix(3:P) {ours3:e} vs scale {sc:e}");
}

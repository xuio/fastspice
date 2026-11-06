//! Analytical step/decay responses (layer 3) and a diode rectifier. Error bounds are
//! LTE-consistent: with reltol 1e-3 and trtol 2 the local error per step is about
//! `trtol*reltol*|q|`, so global errors of a few 1e-3 of the signal scale are expected; the
//! bounds below are ~3x the measured errors (printed with `--nocapture`).

mod common;

use common::circuits::*;
use common::*;
use fs_core::{ExecTier, OpPath, PlanOptions, RunStats, Sim, plan_with};
use fs_ir::Circuit;
use fs_ir::output::Waveforms;

pub fn run(c: &Circuit, tier: ExecTier) -> (Waveforms, RunStats) {
    let p = plan_with(c, &PlanOptions::default(), REG).unwrap_or_else(|d| panic!("{d:?}"));
    let mut sim = Sim::new(&p).unwrap();
    let mut w = Waveforms::default();
    let st = sim.run_tran(tier, &mut w).unwrap_or_else(|e| panic!("{e}"));
    (w, st)
}

/// Worst error over the rows after t = 0: under `uic` the t = 0 row is LTspice's unsolved
/// report row (zeros), not the initial condition.
fn max_err(w: &Waveforms, col_name: &str, f: impl Fn(f64) -> f64) -> (f64, f64) {
    let c = col(w, col_name);
    let mut worst = fs_testkit::Worst::new();
    for (k, &t) in w.scale.iter().enumerate().skip(1) {
        worst.add((w.data[c][k] - f(t)).abs(), t);
    }
    worst.result(col_name, 10)
}

#[test]
fn rc_decay() {
    let (w, st) = run(&rc_uic(), ExecTier::T1);
    let tau = 1e-3;
    let (e, t) = max_err(&w, "V(n1)", |t| fs_libm::exp(-t / tau));
    println!("RC decay: max err {e:.3e} at t={t:.3e}; {st:?}");
    assert_eq!(st.op_path, OpPath::Uic);
    assert!(e < 1.5e-2, "RC error {e}");
    assert!(st.points > 20 && st.points < 2000);
}

#[test]
fn rl_decay() {
    let (w, st) = run(&rl_uic(), ExecTier::T1);
    let tau = 1e-3;
    let (e, t) = max_err(&w, "I(l1)", |t| 0.1 * fs_libm::exp(-t / tau));
    println!(
        "RL decay: max err {e:.3e} at t={t:.3e}; points {}",
        st.points
    );
    assert!(e < 1.5e-3, "RL error {e}");
    // node voltage: v = -R*i
    let (ev, _) = max_err(&w, "V(n1)", |t| {
        if t == 0.0 {
            0.0
        } else {
            -fs_libm::exp(-t / tau)
        }
    });
    assert!(ev < 1.5e-2, "RL voltage error {ev}");
}

#[test]
fn rlc_ring() {
    let (r, l, c): (f64, f64, f64) = (10.0, 1e-3, 1e-6);
    let a = r / (2.0 * l);
    let wd = (1.0 / (l * c) - a * a).sqrt();
    let f = |t: f64| fs_libm::exp(-a * t) * (fs_libm::cos(wd * t) + a / wd * fs_libm::sin(wd * t));
    let (w5, st5) = run(&rlc_uic_tol(Some(1e-5)), ExecTier::T1);
    let (e5, _) = max_err(&w5, "V(n1)", f);
    let (w, st) = run(&rlc_uic(), ExecTier::T1);
    let (e, t) = max_err(&w, "V(n1)", f);
    println!(
        "RLC ring: max err {e:.3e} at t={t:.3e}; points {} rejected {} iters {}; \
         reltol 1e-5: err {e5:.3e} points {}",
        st.points, st.rejected, st.iterations, st5.points
    );
    // trtol 2, reltol 1e-3, ~15 points per period: a few % (LTspice's defaults are loose)
    assert!(e < 0.1, "RLC error {e}");
    // the LTE controls the error: 100x tighter reltol, >= 15x smaller error (measured 27x)
    assert!(e5 < e / 15.0, "error {e5} at reltol 1e-5 vs {e}");
    // (> 4x: both runs share the LTE-limited growth from LTspice's 1e-9 s first step after
    // `uic`; measured 406 vs 83 points)
    assert!(st5.points > 4 * st.points);
    // no guard may fire on a plain damped LC (must-not-degrade class)
    assert_eq!(st.guards.g2_fired, 0);
    assert_eq!(st.guards.g3_fired, 0);
    assert_eq!(st.guards.g6_entries, 0);
}

#[test]
fn rc_pulse_response() {
    let (w, st) = run(&rc_pulse(), ExecTier::T1);
    let (tau, td, tr) = (1e-3, 1e-4, 1e-6);
    let f = |t: f64| {
        let s = t - td;
        if s <= 0.0 {
            0.0
        } else if s <= tr {
            (s - tau * (1.0 - fs_libm::exp(-s / tau))) / tr
        } else {
            1.0 - tau / tr * fs_libm::exp(-s / tau) * (fs_libm::exp(tr / tau) - 1.0)
        }
    };
    let (e, t) = max_err(&w, "V(out)", f);
    println!("RC pulse: max err {e:.3e} at t={t:.3e}; {st:?}");
    // the pulse is 0 at t = 0: LTspice's OP by inspection
    assert_eq!(st.op_path, OpPath::Inspection);
    assert!(e < 1.5e-2, "RC pulse error {e}");
    // the pulse corners are breakpoints: a point lands on td and td+tr
    for corner in [td, td + tr] {
        assert!(
            w.scale.iter().any(|&t| (t - corner).abs() <= 1e-15),
            "no point at breakpoint {corner}"
        );
    }
    // the source column follows the waveform at the corner
    let vin = col(&w, "V(in)");
    let k = w
        .scale
        .iter()
        .position(|&t| (t - (td + tr)).abs() <= 1e-15)
        .unwrap();
    assert!((w.data[vin][k] - 1.0).abs() < 1e-12);
}

#[test]
fn diode_rectifier() {
    let (w, st) = run(&rectifier(0.0), ExecTier::T1);
    let out = col(&w, "V(out)");
    let last: Vec<f64> = w
        .scale
        .iter()
        .zip(&w.data[out])
        .filter(|(t, _)| **t >= 9e-3)
        .map(|(_, v)| *v)
        .collect();
    let mx = last
        .iter()
        .fold(f64::MIN, |m, &v| if v > m { v } else { m });
    let mn = last
        .iter()
        .fold(f64::MAX, |m, &v| if v < m { v } else { m });
    println!(
        "rectifier: last-period max {mx:.4} min {mn:.4}; points {} rejected {} iters {} g4 {}",
        st.points, st.rejected, st.iterations, st.guards.g4_flips
    );
    // peak = 10 V minus one diode drop (~0.7 V at ~10 mA), ripple ~ V*T/(RC) ~ 0.9 V
    assert!(mx > 9.1 && mx < 9.45, "peak {mx}");
    assert!(mn > 8.0 && mn < mx - 0.5, "valley {mn}");
    assert!(w.data[out].iter().all(|v| *v < 10.0 && *v > -0.1));
    assert!(st.guards.g4_flips > 0, "diode region flips are decisions");
}

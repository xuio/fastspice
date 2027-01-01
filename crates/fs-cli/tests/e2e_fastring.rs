//! Ringing that is very fast against the run and starts at a corner of a source after a long quiet
//! time. The first step after the corner followed the stop time and its
//! error test was blind, so the peak was up to 20 % off at any `reltol`. Held here against
//! closed forms and an own solution.

mod common;

use common::*;
use std::f64::consts::PI;

fn run(name: &str, deck: &str) -> Run {
    try_run_text(name, deck, &["--raw-double", "--stats"]).unwrap_or_else(|e| panic!("{e}"))
}

/// Largest value of the series RLC (1 V, resonance `w0`, damping `z`) behind a ramp of length `tr`.
fn ramp_peak(w0: f64, z: f64, tr: f64) -> f64 {
    let wd = w0 * (1.0 - z * z).sqrt();
    // the response to a ramp of slope 1
    let y = |t: f64| {
        let t = fs_spec::fmax(t, 0.0);
        let (c, s) = (fs_libm::cos(wd * t), fs_libm::sin(wd * t));
        t - 2.0 * z / w0
            + fs_libm::exp(-z * w0 * t) * (2.0 * z / w0 * c + (2.0 * z * z - 1.0) / wd * s)
    };
    let end = tr + 4.0 * PI / w0;
    (0..=20_000)
        .map(|k| end * f64::from(k) / 20_000.0)
        .map(|t| (y(t) - y(t - tr)) / tr)
        .fold(0.0, fs_spec::fmax)
}

/// Period from tstop/1e8 to tstop/1e10, both kinds of corner and both methods, `reltol=1e-5`.
#[test]
fn rlc_behind_a_corner_after_a_quiet_time() {
    let (tstop, td, z0) = (1e-3, 4e-4, 20.0);
    let mut bad = Vec::new();
    for ratio in [1e8, 1e9, 1e10] {
        for (q, edge) in [(3.0, 0.2), (30.0, 0.7)] {
            for method in ["trap", "gear"] {
                for pulse in [false, true] {
                    let tp = tstop / ratio;
                    let (w0, tr) = (2.0 * PI / tp, edge * tp);
                    let src = if pulse {
                        format!("PULSE(0 1 {td:e} {tr:e} {tr:e} 1)")
                    } else {
                        format!("PWL(0 0 {td:e} 0 +{tr:e} 1)")
                    };
                    let deck = format!(
                        "* ringing\nV1 a 0 {src}\nR1 a b {}\nL1 b c {:e} Rser=0 Rpar=0\nC1 c 0 {:e}\n\
                         .options plotwinsize=0 reltol=1e-5 method={method}\n.save V(c)\n.tran {tstop:e}\n.end\n",
                        z0 / q,
                        z0 / w0,
                        1.0 / (z0 * w0),
                    );
                    let r = run("fastring", &deck);
                    let peak = real(&r.plots[0], "v(c)")
                        .iter()
                        .copied()
                        .fold(0.0, fs_spec::fmax);
                    let off = 100.0 * (peak / ramp_peak(w0, 0.5 / q, tr) - 1.0);
                    println!("tstop/{ratio:e} Q {q} {method} pulse {pulse}: {off:+.2} %");
                    if off.abs() > 1.0 {
                        bad.push(format!(
                            "tstop/{ratio:e} Q {q} {method} pulse {pulse}: {off:+.2} %"
                        ));
                    }
                }
            }
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

/// An ESD pulse (4 kV, 330 ohm / 150 pF and 206 ohm / 7.5 pF) on a supply input with a capacitor,
/// a coil and a clamp, 1 ms after the start: the port rings with 90 ps. The peaks are of an own
/// solution of the same differential equations (scripts/featval/finercheck.py `esd`, Radau, 1e-8).
#[test]
fn esd_pulse_after_a_quiet_time() {
    for (c1, ls, l2, c2, bv, peak) in [
        (
            "9.97e-08", "4.38e-09", "2.37e-08", "1.22e-09", 35.4, 126.258,
        ),
        ("5.54e-08", "2.24e-09", "1.79e-08", "2.2e-09", 35.9, 71.838),
    ] {
        let r = run(
            "esdring",
            &format!(
                "* esd\nV1 vs 0 24\nLcab vs vin 1u\nC1 vin 0 {c1} Lser={ls}\nL2 vin q {l2}\nD1 0 q tvs\n\
                 C2 q 0 {c2}\nR1 q 0 1k\n.model tvs D(BV={bv} RS=50m CJO=1n TT=5n)\n\
                 Vg g pl PWL(0 0 1m 0 +200p 4000)\nC3 pl 0 100p\nRa g a1 330\nCa a1 a2 150p\n\
                 La a2 vin 1.806u\nRb g b1 206.3\nCb b1 b2 7.525p\nLb b2 vin 155n\n\
                 .options plotwinsize=0 reltol=1e-5\n.save V(vin)\n.tran 1.0001m\n.end\n"
            ),
        );
        let v = real(&r.plots[0], "v(vin)")
            .iter()
            .copied()
            .fold(0.0, fs_spec::fmax);
        let off = 100.0 * (v / peak - 1.0);
        println!("esd {peak}: {v:.3}, {off:+.2} %");
        assert!(off.abs() < 0.7, "peak {v} V, exact {peak} V");
    }
}

/// The solver found the point after a corner without Def Con, which goes over it untested.
fn no_def_con(name: &str, r: &Run) {
    let g6 = r.stats.split("\"g6_raises\":").nth(1).expect("g6_raises");
    assert!(g6.trim_start().starts_with('0'), "{name}: {}", r.stderr);
    assert!(!r.stderr.contains("WARNING"), "{name}: {}", r.stderr);
}

/// Corners a tiny distance behind each other after a long quiet time, in front of a stiff island
/// (100 nF that hangs on 10 Meg and 1 nH), and `core/g7_island`, where the shorter first step has
/// no Newton solution: without the way back to the longer one Def Con went over the edge.
#[test]
fn corners_in_front_of_a_stiff_part() {
    for gap in ["1p", "10p", "1n"] {
        let r = run(
            "tinygap",
            &format!(
                "* corners\nV1 drv 0 PWL(0 0 400m 0 +{gap} 1 +{gap} 2 +{gap} 5)\nR1 drv x 10\nC1 x 0 10p\n\
                 Lb boot x 1n\nCb boot ph 100n\nRph ph 0 10meg\nB1 ph 0 I=1u*V(ph)+1m*V(ph)*V(ph)*V(ph)\n\
                 .options plotwinsize=0\n.tran 1\n.end\n"
            ),
        );
        no_def_con(gap, &r);
        let x = *real(&r.plots[0], "v(x)").last().unwrap();
        assert!((x - 5.0).abs() < 1e-3, "{gap}: V(x) = {x}");
    }
    if let Some(deck) = fs_spec::read_test_input(root().join("tests/decks/core/g7_island.net")) {
        no_def_con("g7_island", &run("g7_island", &deck));
    }
}

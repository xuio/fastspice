//! EXP sources with fewer than 6 coefficients through `fastspice -b`: the defaults scale with
//! the run's maxstep (`fs_spec::wave::exp_scale`, probes `tests/decks/devprobe/wave_exp_*`).
//! Every saved row of a V-source node must equal the waveform with LTspice's measured defaults
//! written out explicitly (6 coefficients); the waveform itself is checked bit-exactly against
//! the LTspice fixtures in fs-dev (`exp_vs_ltspice_bits`).

mod common;

use common::*;
use fs_spec::wave::Waveform;

/// `cols`: (column, coefficients with the defaults written out).
fn check(name: &str, cols: &[(&str, [f64; 6])]) {
    let Some(run) = run_deck(name, &[]) else {
        eprintln!("skip: decks not present");
        return;
    };
    let p = &run.plots[0];
    let ts = p.x();
    assert!(ts.len() > 50, "{name}: {} rows", ts.len());
    for (col, a) in cols {
        let w = Waveform::exp(a, 1.0).unwrap();
        let ys = real(p, col);
        let mut acc = fs_testkit::Worst::new();
        for (&t, &y) in ts.iter().zip(ys) {
            acc.add((w.value(t) - y).abs(), t);
        }
        let worst = acc.result(&format!("{name} {col}"), 50);
        // the MNA solution of a V-source node is the source value up to rounding
        assert!(
            worst.0 <= 1e-14,
            "{name} {col}: {:e} at t={:e}",
            worst.0,
            worst.1
        );
    }
}

#[test]
fn exp_defaults_follow_maxstep() {
    let u = |x: f64| x * 1e-6;
    // .tran 5u 1m: h = 1m/1024 * 1e-3
    let h = 9.765625e-10;
    check(
        "wave_exp_short",
        &[
            ("v(e2)", [0.0, 1.0, h, h, 2.0 * h, h]),
            ("v(e3)", [0.0, 1.0, u(100.0), h, u(100.0) + h, h]),
            ("v(e4)", [0.0, 1.0, u(100.0), u(50.0), u(100.0) + h, h]),
            ("v(e5)", [0.0, 1.0, u(100.0), u(50.0), u(400.0), h]),
            ("v(e1)", [1.0, -2.0, h, h, 2.0 * h, h]),
            ("v(eq3)", [0.0, 1.0, u(100.0), h, u(100.0) + h, h]),
            ("v(ez5)", [0.0, 1.0, u(100.0), u(50.0), u(100.0) + h, h]),
        ],
    );
    // Tmax = 1u, .options maxstep = 1u, min(Tmax, maxstep): h = 1e-9
    let h = 1e-9;
    for name in [
        "wave_exp_tmax",
        "wave_exp_opt",
        "wave_exp_both",
        "wave_exp_both2",
    ] {
        check(
            name,
            &[
                ("v(a)", [0.0, 1.0, h, h, 2.0 * h, h]),
                ("v(b)", [0.0, 1.0, u(100.0), h, u(100.0) + h, h]),
            ],
        );
    }
    // the 1e-7 cap
    let h = 1e-7;
    check(
        "wave_exp_cap",
        &[
            ("v(a)", [0.0, 1.0, h, h, 2.0 * h, h]),
            ("v(b)", [0.0, 1.0, 1024.0 * 1e-5, h, 1024.0 * 1e-5 + h, h]),
        ],
    );
}

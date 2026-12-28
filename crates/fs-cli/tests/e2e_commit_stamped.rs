//! regression (the stamped-word commit): an implicit
//! (`Td = 0`) SCHMITT whose switched B current discharges its own input capacitor,
//! `tests/decks/ltadev/commit_stamped/saw.net`.
//! At the upper trip point the stamped state switches the discharge on, and the converged
//! iterate ends a few pV back inside the hysteresis band. Committing the iterate's word kept the
//! old state under a solution stamped with the new one, at every point, until "Timestep too
//! small" at t = 0.2008 s. LTspice 17.2.4 latches the state and draws a sawtooth on `g`
//! (0.02 .. 0.98 V) with `T` switching once per tooth (fixture
//! `tests/fixtures/ltspice/ltadev/commit_stamped/saw.raw`).
//!
//! Pins: exit 0; the rising `v(t)` edges (crossing 0.5 V) match LTspice's in number and each
//! within [`TOL_EDGE`] s (period ~0.198 s); the `v(g)` swing matches within [`TOL_V`]; the
//! diagnostic `lt:adev:stamp-commit` is reported (the rule engaged).
//!
//! Two decks: `saw.net`, and `saw_nojac.net` with `NoJacob` on the B source (same circuit, same
//! stamps; LTspice's raw data is identical). Since the B source of `saw.net` must agree with
//! its own function at the accepted point, so the iterate that lands back inside the band is
//! repeated and the point is taken elsewhere: right edges, but the rule is not needed. The
//! `NoJacob` source is exempt from that test: there the rule engages.

mod common;
use std::path::PathBuf;

use fs_out::plot::Plot;
use fs_out::raw::read_raw;

/// Rising-edge time tolerance, s (period ~0.198 s; measured difference ~1e-6 .. 1e-4 s).
const TOL_EDGE: f64 = 1e-3;
/// Swing tolerance of `v(g)` min / max, V.
const TOL_V: f64 = 5e-3;

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

/// Rising crossings of `v` through `thr` (interpolated).
fn rising(t: &[f64], v: &[f64], thr: f64) -> Vec<f64> {
    (1..t.len())
        .filter(|&i| v[i - 1] < thr && v[i] >= thr)
        .map(|i| t[i - 1] + (t[i] - t[i - 1]) * (thr - v[i - 1]) / (v[i] - v[i - 1]))
        .collect()
}

/// Rising `v(t)` edges and the `v(g)` (min, max) after the first edge.
fn measure(p: &Plot) -> (Vec<f64>, f64, f64) {
    let t: Vec<f64> = common::real(p, "time").iter().map(|x| x.abs()).collect();
    let up = rising(&t, common::real(p, "v(t)"), 0.5);
    assert!(!up.is_empty(), "no rising v(t) edge");
    let g = common::real(p, "v(g)");
    let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
    for (i, &x) in g.iter().enumerate() {
        if t[i] >= up[0] {
            lo = fs_spec::fmin(lo, x);
            hi = fs_spec::fmax(hi, x);
        }
    }
    (up, lo, hi)
}

#[test]
fn implicit_schmitt_commits_its_stamped_state() {
    if let Some(run) = sawtooth("saw_nojac") {
        let key = "lt:adev:stamp-commit";
        assert!(
            run.log.contains(key) || run.stderr.contains(key),
            "diagnostic {key} not reported:\n{}",
            run.stderr
        );
    }
    sawtooth("saw");
}

/// Run `<deck>.net` and compare its edges and swing with LTspice's; None: the deck is missing.
fn sawtooth(deck: &str) -> Option<common::Run> {
    let src = root().join(format!("tests/decks/ltadev/commit_stamped/{deck}.net"));
    let text = fs_spec::read_test_input(&src)?;
    let run = common::try_run_text(&format!("commit_stamped_{deck}"), &text, &[])
        .unwrap_or_else(|e| panic!("{deck}.net must run to completion: {e}"));
    let fx = root().join("tests/fixtures/ltspice/ltadev/commit_stamped/saw.raw");
    let lt = read_raw(&std::fs::read(&fx).unwrap_or_else(|_| panic!("{}", fx.display())))
        .expect("LTspice raw");
    let (up, lo, hi) = measure(&run.plots[0]);
    let (up_lt, lo_lt, hi_lt) = measure(&lt.plots[0]);
    assert_eq!(
        up.len(),
        up_lt.len(),
        "rising edges {up:?}, LTspice {up_lt:?}"
    );
    for (a, b) in up.iter().zip(&up_lt) {
        assert!((a - b).abs() <= TOL_EDGE, "edge {a} s, LTspice {b} s");
    }
    assert!(
        (lo - lo_lt).abs() <= TOL_V && (hi - hi_lt).abs() <= TOL_V,
        "v(g) {lo:.4} .. {hi:.4} V, LTspice {lo_lt:.4} .. {hi_lt:.4} V"
    );
    Some(run)
}

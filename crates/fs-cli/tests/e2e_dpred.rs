//! regression: a Td = 0
//! DFLOP with a slewing stage whose D pin is the node of its own n6 (`_Q`) reads D at a rising
//! clock edge from n6 linearly extrapolated from the last two accepted points, and its first
//! transient step is bounded when n6 starts across the threshold from its target (uic).
//! Decks `tests/decks/ltadev/dpred/`:
//! - `p3_tie`: CLK and n6 ramp from 0 V together (uic) and cross 0.5 at 2.5 ns: LTspice toggles
//!   although n6 never reaches 0.5 at an accepted point (fs before: no toggle, q a phase off).
//! - `p5_midslew`: clock edges while n6 is mid-slew (Trise = Tfall = 50 ns): LTspice reads the
//!   voltage (a plain toggle rule would stick q low).
//! - `p8_schmitt_uic`: a SCHMITT oscillator clocks the flop, both outputs ramp from 0 V and tie
//!   at 2.5 ns (fs before: "Timestep too small" at 2.5 ns; with the law but no first-step
//!   bound the 19.5 ns first step jumped over the tie and q0 ran half a period off LTspice).
//!
//! Pins against LTspice 17.2.4 (fixtures `tests/fixtures/ltspice/ltadev/dpred/`,
//! p3, 12605 p5/p8): the same number of rising crossings of 0.5 of the Q output, each within
//! [`TOL_REL`] of LTspice's time plus the deck's absolute tolerance (p8: the first edge is
//! 0.55 ns early, the step placement before the tie; see the spec). Skips when a deck is absent.

mod common;
use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::Command;

use fs_out::plot::{Column, Plot};
use fs_out::raw::{RawFile, read_raw};

/// Edge-time tolerance relative to LTspice's edge time.
const TOL_REL: f64 = 1e-3;

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

fn run(name: &str) -> Option<RawFile> {
    let src = root().join(format!("tests/decks/ltadev/dpred/{name}.net"));
    if !fs_spec::test_input(&src) {
        return None;
    }
    let dir = std::env::temp_dir().join(format!("fs-e2e-dpred-{name}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    std::fs::copy(&src, &deck).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .output_timeout()
        .expect("spawn fastspice");
    assert!(
        out.status.success(),
        "{name}: exit {:?}: {}",
        out.status.code(),
        String::from_utf8_lossy(&out.stderr)
    );
    let raw = read_raw(&std::fs::read(deck.with_extension("raw")).expect("our raw"))
        .expect("our raw readable");
    std::fs::remove_dir_all(&dir).ok();
    Some(raw)
}

fn real<'a>(p: &'a Plot, col: &str) -> &'a [f64] {
    match p.column(col) {
        Some(Column::Real(v)) => v,
        _ => panic!("no real column {col}; have {:?}", p.names),
    }
}

/// Rising crossings of 0.5 of `col` (interpolated).
fn rising(raw: &RawFile, col: &str) -> Vec<f64> {
    let p = &raw.plots[0];
    let t: Vec<f64> = real(p, "time").iter().map(|x| x.abs()).collect();
    let v = real(p, col);
    (1..t.len())
        .filter(|&i| v[i - 1] < 0.5 && v[i] >= 0.5)
        .map(|i| t[i - 1] + (t[i] - t[i - 1]) * (0.5 - v[i - 1]) / (v[i] - v[i - 1]))
        .collect()
}

fn check(name: &str, col: &str, tol_abs: f64) {
    let Some(ours) = run(name) else {
        return;
    };
    let p = root().join(format!("tests/fixtures/ltspice/ltadev/dpred/{name}.raw"));
    let lt = read_raw(&std::fs::read(&p).unwrap_or_else(|_| panic!("{}", p.display())))
        .expect("LTspice raw");
    let (e, l) = (rising(&ours, col), rising(&lt, col));
    assert!(
        !l.is_empty(),
        "{name}: LTspice fixture has no rising {col} edge"
    );
    assert_eq!(
        e.len(),
        l.len(),
        "{name}: rising {col} edges {e:?}, LTspice {l:?}"
    );
    for (a, b) in e.iter().zip(&l) {
        assert!(
            (a - b).abs() <= tol_abs + TOL_REL * b,
            "{name}: {col} edge at {a:.5e} s, LTspice {b:.5e} s (all: {e:?} vs {l:?})"
        );
    }
}

#[test]
fn dpred_toggles_at_the_uic_tie_like_ltspice() {
    check("p3_tie", "v(q)", 0.1e-9);
}

#[test]
fn dpred_reads_the_voltage_mid_slew_like_ltspice() {
    check("p5_midslew", "v(q)", 0.1e-9);
}

#[test]
fn dpred_first_step_resolves_the_uic_tie_like_ltspice() {
    check("p8_schmitt_uic", "v(q0)", 1e-9);
}

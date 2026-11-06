//! G5 device events (.9 G5).

mod common;

use common::*;

/// Smooth-switch transition (deck g5_switch, public probe for a private smps
/// deck): an A-device with tripdt 17.5 ns drives a smooth-switch divider whose
/// output swings the gate of a smooth output switch into 301 ohm || 36 pF. LTspice accepts the
/// points of the switch transition only above 0.9 h (0.05-4 ns steps); with the 0.5 rule fs
/// crossed it in 17.5 ns steps and overshot the turn-on peak of v(vd) by 1.6 % (6.256 V vs
/// 6.1586 V). The G5 device event (a smooth switch's conductance moved more than a decade)
/// restores the 0.9 acceptance there.
#[test]
fn g5_smooth_switch_turn_on_peak() {
    let Some(run) = run_deck("g5_switch", &["--raw-double"]) else {
        eprintln!("skip: deck not present");
        return;
    };
    let p = &run.plots[0];
    let vd = real(p, "v(vd)");
    let fs_max = vd.iter().copied().fold(f64::NEG_INFINITY, fs_spec::fmax);
    let lt = fixture("g5_switch").expect("LTspice fixture g5_switch");
    let j = lt.0.iter().position(|n| n == "v(vd)").unwrap();
    let lt_max =
        lt.1.iter()
            .map(|r| r[j])
            .fold(f64::NEG_INFINITY, fs_spec::fmax);
    eprintln!("g5_switch v(vd) max: fs {fs_max} LTspice {lt_max}");
    assert!(
        (fs_max - lt_max).abs() < 3e-3 * lt_max,
        "v(vd) peak fs {fs_max} vs LTspice {lt_max}"
    );
}

//! Limiting cut (`.options fs_limcut`).

mod common;

use common::*;

/// Deck swcut_c01p (public probe for a private
/// deck): a Schmitt output ramps the controls of four smooth switches that swing
/// two VDMOS gates by 30 V. LTspice cuts the step by 8 where the gates start to move
/// (39.06 -> 4.88 ns at 377.86 ns), where the attempt's Newton limited the VDMOS, and lands on
/// the true v(d) turn-on peak (9.71074 V, 0.05 ns fine runs of LTspice and fastspice). The
/// limiting cut retries such a rejected attempt at h/8; without it fastspice retried at the LTE
/// estimate, kept its coarse step history and overshot to 9.7553 V (+0.46 %). The four switches
/// are smooth (Vh < 0), so the smooth-switch crossing cut (`fs_xcut`)
/// also resolves this edge by itself (9.71141 V with `fs_limcut=0` alone): the
/// contrast run turns both cuts off, so it shows the coarse-step overshoot that either cut fixes.
#[test]
fn limcut_switch_driven_gate_peak() {
    let peak = |args: &[&str]| {
        let run = run_deck("swcut_c01p", args)?;
        let vd = real(&run.plots[0], "v(d)");
        Some(vd.iter().copied().fold(f64::NEG_INFINITY, fs_spec::fmax))
    };
    let Some(on) = peak(&["--raw-double", "--option", "fs_limcut=1"]) else {
        eprintln!("skip: deck not present");
        return;
    };
    let off = peak(&[
        "--raw-double",
        "--option",
        "fs_limcut=0",
        "--option",
        "fs_xcut=0",
        // the band voltage-jump rejection (fs_bandv) also resolves this edge
        "--option",
        "fs_bandv=0",
    ])
    .unwrap();
    let truth = 9.71074;
    eprintln!("swcut_c01p v(d) max: cut {on}, no cut {off}, true {truth}");
    assert!(
        (on - truth).abs() < 5e-4 * truth,
        "v(d) peak {on} vs {truth}"
    );
    assert!(
        (off - truth).abs() > 2e-3 * truth,
        "fs_limcut=0 fs_xcut=0: v(d) peak {off} (expected the +0.46 % overshoot)"
    );
}

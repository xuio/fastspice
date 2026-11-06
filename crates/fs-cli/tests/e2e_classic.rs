//! BJT, JFET and MOSFET levels 2/3 end to end: `fastspice -b --mode check` (T0 and T1 in
//! lockstep, bitwise) on the transient probe decks, waveforms against LTspice 17.2.4.

mod common;

use common::*;

/// Worst error of each column relative to the LTspice column's span, skipping rows within
/// `guard` seconds of the given PWL/PULSE corners (LTspice's sampling of fast edges decides
/// there) and the first nanoseconds.
fn compare(name: &str, cols: &[(&str, f64)], corners: &[f64], guard: f64) {
    let (Some(run), Some(lt)) = (
        run_deck(name, &["--mode", "check", "--raw-double"]),
        fixture(name),
    ) else {
        eprintln!("skip {name}: deck or fixture not present");
        return;
    };
    let p = &run.plots[0];
    let mut fails = Vec::new();
    for &(col, bound) in cols {
        let j =
            lt.0.iter()
                .position(|n| n == col)
                .unwrap_or_else(|| panic!("{name}: fixture has no {col}"));
        let ys = real(p, col);
        let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
        for r in &lt.1 {
            lo = fs_spec::fmin(lo, r[j]);
            hi = fs_spec::fmax(hi, r[j]);
        }
        let mut acc = fs_testkit::Worst::new();
        for r in &lt.1 {
            if r[0] < 5e-9 || corners.iter().any(|c| (r[0] - c).abs() < guard) {
                continue;
            }
            acc.add(
                (interp(p.x(), ys, r[0]) - r[j]).abs() / (hi - lo + 1e-12),
                r[0],
            );
        }
        let worst = acc.result(&format!("{name} {col}"), MIN_ROWS);
        eprintln!(
            "{name} {col}: worst {:.3e} of span {:.3e} at t={:.4e} (bound {bound:e})",
            worst.0,
            hi - lo,
            worst.1
        );
        if worst.0 > bound {
            fails.push(format!("{col}: {:e} at {:e}", worst.0, worst.1));
        }
    }
    assert!(fails.is_empty(), "{name}: {fails:?}");
}

/// BJT: saturated switch (storage and fall times from TF/TR and the junction charges, RB/RC/RE),
/// small-signal amplifier with a pnp current-source load (XTF/VTF/ITF, substrate CJS/ISS),
/// excess phase (PTF).
#[test]
fn bjt_transient_through_cli() {
    let pulse = [
        1e-6, 1.02e-6, 4.02e-6, 4.04e-6, 9e-6, 9.02e-6, 12.02e-6, 12.04e-6,
    ];
    compare(
        "q_tran",
        &[
            ("v(c1)", 1e-2),
            ("v(c2)", 2e-3),
            ("v(c4)", 2e-3),
            ("v(b1)", 1e-2),
            ("ic(q1)", 1e-2),
            ("ib(q1)", 1e-2),
        ],
        &pulse,
        2e-9,
    );
}

/// JFET switch with gate charges and RD/RS, pjf source follower, MOS3 power switch with the
/// corpus-like model (default-TOX intrinsic charges), MOS3 and MOS2 CMOS inverters.
#[test]
fn jfet_mos23_transient_through_cli() {
    let corners = [
        1e-6, 1.05e-6, 4.05e-6, 4.1e-6, 9e-6, 9.05e-6, 12.05e-6, 12.1e-6, 2e-6, 2.1e-6, 4.1e-6,
        4.2e-6, 8e-6, 8.1e-6, 10.1e-6, 10.2e-6, 1.03e-6, 4.03e-6, 4.06e-6, 9.03e-6, 12.03e-6,
        12.06e-6, 1.005e-6, 4.005e-6, 4.01e-6, 9.005e-6, 12.005e-6, 12.01e-6,
    ];
    compare(
        "jm_tran",
        &[
            ("v(dj)", 5e-3),
            ("v(sj)", 2e-3),
            ("v(d3)", 2e-3),
            ("v(gg3)", 2e-3),
            ("v(o5)", 5e-3),
            ("v(o7)", 5e-3),
        ],
        &corners,
        2e-9,
    );
}

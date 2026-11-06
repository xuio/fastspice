//! The diode's first transient load (INITTRAN) limits against the accepted OP junction voltage
//! `tests/decks/devprobe/d_inittran_tt` holds a 25 A forward-biased diode
//! with a TT charge and a clamped `Q=` table capacitor on its node. Before the fix the first
//! transient step failed ("timestep too small" at t = 0); LTspice 17.2.4 keeps V(sw) at the
//! OP (-0.7914 V) for the whole run.
mod common;

use common::{real, run_deck};

#[test]
fn diode_inittran_limits_against_the_op_point() {
    let Some(run) = run_deck("d_inittran_tt", &[]) else {
        eprintln!("skip d_inittran_tt: deck not present");
        return;
    };
    let p = &run.plots[0];
    let v = real(p, "v(sw)");
    let t = real(p, "time");
    assert!(
        *t.last().unwrap() >= 699e-9,
        "run reached {:e}",
        t.last().unwrap()
    );
    // the LTspice value; the steady state holds to well below 1 mV
    for (k, &x) in v.iter().enumerate() {
        assert!(
            (x + 0.7914).abs() < 1e-3,
            "v(sw) at row {k} (t={:e}) = {x}",
            t[k]
        );
    }
}

/// The same rule near the threshold and without any reactive element.
/// `tests/decks/devprobe/d_inittran_loop` is a static shunt loop (10k-gain G source into a
/// two-sided clamped B source) with a diode at ~25 mA at the OP, just above vcrit's current
/// (`IS*exp(vcrit/vte) = vte/sqrt(2)`, ~18 mA), so limiting from a stale vd = 0 still fires.
/// Before the fix every transient attempt failed Newton (each retry is again INITTRAN against a
/// stale state0), the run advanced only by rescue raises and failed "rescue budget" at tstop;
/// LTspice 17.2.4 stays at the OP. Checked in the default tier, T0 (`--mode ref`)
/// and T0/T1 lockstep (`--mode check`).
#[test]
fn diode_inittran_static_clamped_loop_stays_at_the_op() {
    for args in [&[][..], &["--mode", "ref"][..], &["--mode", "check"][..]] {
        let Some(run) = run_deck("d_inittran_loop", args) else {
            eprintln!("skip d_inittran_loop: deck not present");
            return;
        };
        let p = &run.plots[0];
        let v = real(p, "v(reg)");
        let t = real(p, "time");
        assert!(
            *t.last().unwrap() >= 19.9e-9,
            "{args:?}: run reached {:e}",
            t.last().unwrap()
        );
        // no reactive element: every accepted point is the OP
        for (k, &x) in v.iter().enumerate() {
            assert!(
                (x - v[0]).abs() < 1e-9,
                "{args:?}: v(reg) at row {k} = {x} vs {}",
                v[0]
            );
        }
        assert!((v[0] - 2.5).abs() < 1e-2, "{args:?}: OP v(reg) = {}", v[0]);
    }
}

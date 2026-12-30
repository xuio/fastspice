//! End to end: `gain` without V() in a `.meas` of `.noise` and `.noise ... hb`, as
//! LTspice 17.2.4: the column wins over a `.param` and a `.func`, an earlier `.meas` over it. (WHEN fails there on all noise data.)

mod common;

use common::{meas_lines, try_run_text};

fn values(deck: &str) -> Vec<(String, f64)> {
    let r = try_run_text("noisegain", deck, &[]).unwrap_or_else(|e| panic!("{e}\n{deck}"));
    meas_lines(r.log.lines())
}

fn value(v: &[(String, f64)], name: &str) -> f64 {
    let hit = v.iter().find(|x| x.0 == name);
    hit.unwrap_or_else(|| panic!("no {name} in {v:?}")).1
}

const MEAS: &str = ".meas noise g_find FIND gain AT=1k\n.meas noise g_max MAX gain\n\
    .meas noise g_db FIND 20*log10(gain) AT=1k\n\
    .meas noise g_x FIND V(onoise)/gain AT=1k\n.meas noise g_in FIND V(inoise) AT=1k\n";

#[test]
fn gain_is_the_column() {
    // 0.5 at low frequencies, a pole at 1/(2 pi 500 ohm 10 nF) = 31.83 kHz
    let net = "V1 in 0 SIN(0 0 1k) AC 1\nR1 in out 1k\nR2 out 0 1k\nC1 out 0 10n\n";
    let pole = 1.0 / (std::f64::consts::TAU * 500.0 * 10e-9);
    for (run, more) in [
        (".noise V(out) V1 dec 50 100 1meg\n", ""),
        (".noise V(out) V1 dec 50 100 1meg\n", ".param gain=7\n"),
        (
            ".noise V(out) V1 dec 50 100 1meg\n",
            ".func gain(x) {x*11}\n",
        ),
        (".hb 1k\n.noise V(out) V1 dec 50 100 1meg hb\n", ""),
    ] {
        let v = values(&format!("* g\n{net}{more}{run}{MEAS}.end\n"));
        let at_1k = 0.5 / (1.0 + (1e3 / pole) * (1e3 / pole)).sqrt();
        for (name, want) in [
            ("g_find", at_1k),
            ("g_max", 0.5),
            ("g_db", 20.0 * fs_libm::log10(at_1k)),
            ("g_x", value(&v, "g_in")),
        ] {
            let got = value(&v, name);
            assert!(
                (got / want - 1.0).abs() < 1e-3,
                "{run}{more}{name}: {got} {want}"
            );
        }
    }
}

#[test]
fn a_measured_gain_wins_and_inoise_of_a_current_input() {
    let v = values(
        "* m\nI1 0 in AC 1\nR0 in 0 1k\n.noise V(in) I1 dec 10 1k 10k\n\
         .meas noise z FIND gain AT=1k\n.meas noise i FIND inoise AT=1k\n\
         .meas noise e FIND V(onoise) AT=1k\n.meas noise gain PARAM 3\n\
         .meas noise after FIND gain AT=1k\n.end\n",
    );
    assert!((value(&v, "after") - 3.0).abs() < 1e-9, "{v:?}");
    let ratio = value(&v, "e") / value(&v, "i");
    assert!((ratio / 1e3 - 1.0).abs() < 1e-3, "{v:?}");
}

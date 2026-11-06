//! G5 Newton-loads event (`.options fs_g5itl`;
//! 9 G5): a candidate step in the 0.5-0.9 h acceptance band whose Newton took more
//! than itl4 loads is rejected. Probe decks `tests/decks/devprobe/g5itl_schmitt{,2}.net`: an
//! emitter-coupled Schmitt comparator whose positive feedback snaps while a slow ramp crosses its
//! threshold. Without the rule fastspice accepts one maxstep-long step across the snap at an
//! LTE estimate of 0.5-0.9 h (the 0.5 h rule; LTspice needs 0.9 h and cuts at itl4 anyway): the
//! output edge is placed up to a whole step late and smeared over it. With it the edge time and
//! width are LTspice's (17.2.4 fixtures). Default off since `fs_bandv` alone
//! gives the same edge, so the rule is tested in isolation (`fs_bandv=0`).

mod common;

use common::*;

/// (50 % crossing time, 10-90 % width) of the output's rising edge.
fn edge(t: &[f64], y: &[f64]) -> (f64, f64) {
    let lo = y
        .iter()
        .copied()
        .fold(f64::INFINITY, |m, v| if v < m { v } else { m });
    let hi = y
        .iter()
        .copied()
        .fold(f64::NEG_INFINITY, |m, v| if v > m { v } else { m });
    let cross = |f: f64| {
        let lv = lo + f * (hi - lo);
        (1..t.len())
            .find(|&i| y[i - 1] < lv && y[i] >= lv)
            .map(|i| t[i - 1] + (lv - y[i - 1]) / (y[i] - y[i - 1]) * (t[i] - t[i - 1]))
            .expect("the output crosses the level")
    };
    (cross(0.5), cross(0.9) - cross(0.1))
}

fn fs_edge(run: &Run) -> (f64, f64) {
    let p = &run.plots[0];
    let t: Vec<f64> = real(p, "time").iter().map(|x| x.abs()).collect();
    edge(&t, real(p, "v(out)"))
}

fn lt_edge(lt: &(Vec<String>, Vec<Vec<f64>>)) -> (f64, f64) {
    let col = |n: &str| lt.0.iter().position(|c| c == n).expect("fixture column");
    let (it, iy) = (col("time"), col("v(out)"));
    let t: Vec<f64> = lt.1.iter().map(|r| r[it].abs()).collect();
    let y: Vec<f64> = lt.1.iter().map(|r| r[iy]).collect();
    edge(&t, &y)
}

fn check(name: &str) {
    // deck and fixture are committed: a missing one is a failure, never a vacuous pass
    let lt = fixture(name).expect("LTspice 17.2.4 fixture tests/fixtures/ltspice/devprobe");
    let run = |o: &[&str]| {
        let mut a = vec!["--raw-double"];
        for kv in o {
            a.extend(["--option", kv]);
        }
        run_deck(name, &a).expect("probe deck tests/decks/devprobe")
    };
    // default: fs_g5itl off since fs_bandv alone places the edge; the rule in
    // isolation (fs_bandv=0): on places it, off steps across the snap
    let (t_lt, w_lt) = lt_edge(&lt);
    let (t_def, w_def) = fs_edge(&run(&[]));
    let (t_on, w_on) = fs_edge(&run(&["fs_bandv=0", "fs_g5itl=1"]));
    let (t_off, w_off) = fs_edge(&run(&["fs_bandv=0", "fs_g5itl=0"]));
    eprintln!(
        "{name}: edge t50 / width LTspice {t_lt:.7e} / {w_lt:.3e}, default {t_def:.7e} / \
         {w_def:.3e}, g5itl only {t_on:.7e} / {w_on:.3e}, neither {t_off:.7e} / {w_off:.3e}"
    );
    let wmax = 2.0 * if w_lt > 1e-7 { w_lt } else { 1e-7 };
    for (what, t, w) in [("default", t_def, w_def), ("g5itl only", t_on, w_on)] {
        assert!(
            (t - t_lt).abs() < 1e-6,
            "{name} {what}: edge {t:e} vs LTspice {t_lt:e}"
        );
        assert!(w < wmax, "{name} {what}: width {w:e} vs LTspice {w_lt:e}");
    }
    assert!(
        w_off > 10.0 * w_on || (t_off - t_lt).abs() > 1e-5,
        "{name}: fs_g5itl=0 fs_bandv=0 should show the step across the snap ({t_off:e} / {w_off:e})"
    );
}

#[test]
fn g5itl_schmitt_edge_matches_ltspice() {
    check("g5itl_schmitt");
}

#[test]
fn g5itl_schmitt2_edge_matches_ltspice() {
    check("g5itl_schmitt2");
}

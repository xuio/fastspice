//! The one-shot timer TIMER end to
//! end on synthetic decks of our own. LTspice refuses a plain-text TIMER in a netlist,
//! so these decks have no LTspice fixtures: the
//! expectations are the closed forms of the TIMER law (Q high for maxon, low for minoff while go and
//! run are on; go low ends an on-phase at once; run low starts no new cycle) on stimuli whose
//! event times are known. Every deck also runs in check mode (T0 ≡ T1) under both specs.

mod common;
use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::Command;

use fs_out::plot::{Column, Plot};
use fs_out::raw::read_raw;

/// TIMER is on by default (spec 17); the decks run without any option.
const OPT: &str = "";
/// `fs_adev_timer=0` turns it off again.
const OFF: &str = ".options fs_adev_timer=0\n";

/// Run `fastspice -b [--mode m] [--spec s]` on the deck text; `(exit, stderr, plot)`.
fn run(name: &str, text: &str, mode: &str, spec: Option<&str>) -> (i32, String, Option<Plot>) {
    let dir: PathBuf = std::env::temp_dir().join(format!(
        "fs-e2e-timer-{name}-{mode}-{}-{}",
        spec.unwrap_or("default"),
        common::tmp_tag()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    std::fs::write(&deck, text).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .args(["--mode", mode])
        .args(spec.map(|s| ["--spec", s]).into_iter().flatten())
        .arg(&deck)
        .output_timeout()
        .expect("spawn fastspice");
    let plot = std::fs::read(deck.with_extension("raw"))
        .ok()
        .map(|b| read_raw(&b).expect("our raw readable").plots.remove(0));
    std::fs::remove_dir_all(&dir).ok();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stderr).into_owned(),
        plot,
    )
}

fn col<'a>(p: &'a Plot, c: &str) -> &'a [f64] {
    match p.column(c) {
        Some(Column::Real(v)) => v,
        _ => panic!("no column {c}: {:?}", p.names),
    }
}

/// Rising (`true`) and falling crossings of `c` through `mid`, linearly interpolated.
fn edges(p: &Plot, c: &str, mid: f64) -> Vec<(bool, f64)> {
    let (t, v) = (p.x(), col(p, c));
    let mut e = Vec::new();
    for i in 1..t.len() {
        let (a, b) = (v[i - 1] - mid, v[i] - mid);
        if (a < 0.0) != (b < 0.0) {
            e.push((b >= 0.0, t[i - 1] + (t[i] - t[i - 1]) * a / (a - b)));
        }
    }
    e
}

/// Check mode under both specs, then a run under the default spec.
fn checked(name: &str, text: &str) -> Plot {
    for spec in ["FSSPEC-1", "FSSPEC-2"] {
        let (code, err, _) = run(name, text, "check", Some(spec));
        assert_eq!(code, 0, "{name}: check mode ({spec}) failed: {err}");
    }
    let (code, err, plot) = run(name, text, "run", None);
    assert_eq!(code, 0, "{name}: {err}");
    plot.expect("raw")
}

/// Rising and falling edges of `v(q)` through 0.5 (Vlow 0, Vhigh 1).
fn q_edges(p: &Plot) -> (Vec<f64>, Vec<f64>) {
    let e = edges(p, "v(q)", 0.5);
    let up = e.iter().filter(|x| x.0).map(|x| x.1).collect();
    let dn = e.iter().filter(|x| !x.0).map(|x| x.1).collect();
    (up, dn)
}

fn near(a: f64, b: f64, tol: f64, what: &str) {
    assert!((a - b).abs() <= tol, "{what}: {a:e} vs {b:e}");
}

/// go rises at 1 us: on-phases of maxon every maxon + minoff; n6 is the complement.
#[test]
fn free_running() {
    let p = checked(
        "free",
        &format!(
            "* TIMER free running\nVg g 0 PWL(0 0 1u 0 1.001u 1)\n\
             A1 g 0 0 0 0 qb q 0 timer maxon=5u minoff=3u vtgo=.5 vhgo=.1 trise=10n\n\
             Rq q 0 1k\nRb qb 0 1k\n{OPT}.tran 0 60u\n.end\n"
        ),
    );
    let (up, dn) = q_edges(&p);
    assert!(up.len() >= 7 && dn.len() >= 7, "{up:?} {dn:?}");
    // go crosses Vtgo+Vhgo = 0.6 at 1.0006 us; the output edge mid-swing Trise/2 later
    near(up[0], 1.0006e-6 + 5e-9, 20e-9, "first on");
    for i in 0..6 {
        near(up[i + 1] - up[i], 8e-6, 8e-9, "period");
        near(dn[i] - up[i], 5e-6, 8e-9, "on time");
    }
    let b = edges(&p, "v(qb)", 0.5);
    assert!(
        b.iter().any(|x| !x.0 && (x.1 - up[0]).abs() < 20e-9),
        "{b:?}"
    );
    // spec 17.2: inside the on-phase n6 ramps from -1 to +1 over maxon; +1 in the minoff wait
    for (dt, want) in [(0.5e-6, -0.8), (2.5e-6, 0.0), (4.0e-6, 0.6), (6.5e-6, 1.0)] {
        near(at(&p, "v(qb)", up[1] + dt), want, 0.02, "n6 ramp");
    }
}

/// Td (spec 17.3): the inertial output delay of 5.2 on Q; the phase logic runs on the
/// undelayed Q, so both Q edges move by Td while period and on-time stay maxon + minoff / maxon.
#[test]
fn td_delays_q() {
    let deck = |td: &str| {
        format!(
            "* TIMER Td\nVg g 0 PWL(0 0 1u 0 1.001u 1)\n\
             A1 g 0 0 0 0 0 q 0 timer maxon=5u minoff=3u vtgo=.5 vhgo=.1 trise=10n{td}\n\
             Rq q 0 1k\n{OPT}.tran 0 40u\n.end\n"
        )
    };
    let (up0, dn0) = q_edges(&checked("td0", &deck("")));
    let (up, dn) = q_edges(&checked("td", &deck(" td=200n")));
    assert!(
        up.len() >= 4 && dn.len() >= 4 && up.len() == up0.len(),
        "{up:?} {up0:?}"
    );
    // go crosses 0.6 at 1.0006 us; Q follows Td later, the edge mid-swing Trise/2 after that
    near(up[0], 1.0006e-6 + 200e-9 + 5e-9, 20e-9, "first on");
    // 8 ns: the edge-measurement resolution of this file (the step points around a slewing edge)
    for i in 0..3 {
        near(up[i] - up0[i], 200e-9, 8e-9, "rise +Td");
        near(dn[i] - dn0[i], 200e-9, 8e-9, "fall +Td");
        near(up[i + 1] - up[i], 8e-6, 8e-9, "period");
        near(dn[i] - up[i], 5e-6, 8e-9, "on time");
    }
}

/// `ic` (spec 17.4) with go on at the OP: ic=0 (= none) starts the on-phase at the first point,
/// ic=1 starts with the minoff wait (chip P ic=0 / chip Q ic=1 probes p1/b*).
#[test]
fn ic_start() {
    for (ic, first) in [("", 0.0), (" ic=0", 0.0), (" ic=1", 3e-6)] {
        let p = checked(
            &format!("ic{}", ic.trim()),
            &format!(
                "* TIMER ic\nVg g 0 1\n\
                 A1 g 0 0 0 0 0 q 0 timer maxon=5u minoff=3u vtgo=.5 trise=10n{ic}\n\
                 Rq q 0 1k\n{OPT}.tran 0 20u\n.end\n"
            ),
        );
        let (up, dn) = q_edges(&p);
        near(up[0], first + 5e-9, 20e-9, &format!("first on{ic}"));
        near(dn[0] - up[0], 5e-6, 20e-9, &format!("on time{ic}"));
        near(up[1] - up[0], 8e-6, 20e-9, &format!("period{ic}"));
    }
}

/// `cout` (spec 17.3): the step stage's pin capacitor of section 6.3, Q charges through Rout
/// (1 kΩ, Cout 1 nF: tau 1 us) from the first point; with Trise it has no effect (6.2).
#[test]
fn cout_step_stage() {
    let deck = |extra: &str| {
        format!(
            "* TIMER cout\nVg g 0 1\n\
             A1 g 0 0 0 0 0 q 0 timer maxon=5u minoff=3u vtgo=.5 rout=1k{extra}\n\
             {OPT}.tran 0 12u 0 10n\n.end\n"
        )
    };
    let p = checked("cout", &deck(" cout=1n"));
    // e^-1, e^-2, e^-5 (std exp is disallowed)
    let (e1, e2, e5) = (
        0.367_879_441_171_442_3,
        0.135_335_283_236_612_7,
        0.006_737_947,
    );
    for (x, want) in [(1e-6, 1.0 - e1), (2e-6, 1.0 - e2)] {
        near(at(&p, "v(q)", x), want, 0.01, "Rout·Cout charge");
    }
    // the on-phase ends at maxon: Q discharges with the same tau
    near(at(&p, "v(q)", 6e-6), (1.0 - e5) * e1, 0.01, "discharge");
    let s = checked("coutslew", &deck(" cout=1n trise=10n"));
    let n = checked("noslew", &deck(" trise=10n"));
    for x in [5e-9, 1e-6, 5.005e-6, 6e-6] {
        near(
            at(&s, "v(q)", x),
            at(&n, "v(q)", x),
            1e-9,
            "Cout with Trise",
        );
    }
}

/// n3 (spec 17.2): a trip inside an on-phase ends it at once and starts the minoff wait; the
/// next on-phase (trip low again) runs the full maxon.
#[test]
fn n3_trip() {
    let p = checked(
        "trip",
        &format!(
            "* TIMER n3 trip\nVg g 0 1\nV3 t3 0 PWL(0 0 2u 0 2.001u 1 2.5u 1 2.501u 0)\n\
             A1 g 0 t3 0 0 0 q 0 timer maxon=5u minoff=3u vtgo=.5 trise=10n tripdt=1n\n\
             {OPT}.tran 0 14u\n.end\n"
        ),
    );
    let (up, dn) = q_edges(&p);
    // n3 crosses the trip level (1 uV) at 2.000000001 us; the output edge mid-swing Trise/2 later
    near(dn[0], 2.000000001e-6 + 5e-9, 5e-9, "trip ends the on-phase");
    near(up[1] - dn[0], 3e-6, 30e-9, "minoff wait after a trip");
    near(
        dn[1] - up[1],
        5e-6,
        20e-9,
        "full maxon after the trip clears",
    );
}

/// n3 trip level (spec 17.2): the sign of V(n3), not a 1 mV level. A slowly crawling n3
/// (0.5 mV/us, as chip R's 1 kOhm current-sense node near the trip) ends the on-phase at its 0 V
/// crossing (2 us; the 1 uV guard adds 2 ns), where a 1 mV level would wait until 4 us.
#[test]
fn n3_trip_level_slow() {
    let p = checked(
        "triplevel",
        &format!(
            "* TIMER n3 trip level\nVg g 0 1\nV3 t3 0 PWL(0 -1m 4u 1m)\n\
             A1 g 0 t3 0 0 0 q 0 timer maxon=8u minoff=3u vtgo=.5 trise=10n tripdt=1n\n\
             {OPT}.tran 0 6u\n.end\n"
        ),
    );
    let (_, dn) = q_edges(&p);
    // crossing at 2 us + 2 ns (1 uV at 0.5 mV/us); the output edge mid-swing Trise/2 later
    near(dn[0], 2.002e-6 + 5e-9, 5e-9, "n3 trips at its sign");
}

/// n3 blanking by minon (spec 17.2): with n3 tripped from the start of every on-phase,
/// a TIMER without `nobreak` holds Q for `minon` (period minon + minoff); with `nobreak` the
/// trip ends the phase at its first point (period about minoff).
#[test]
fn n3_minon_blanking() {
    let deck = |nb: &str| {
        format!(
            "* TIMER n3 blanked by minon\nVg g 0 1\nV3 t3 0 1\n\
             A1 g 0 t3 0 0 0 q 0 timer maxon=8u minoff=1u minon=200n vtgo=.5 trise=10n{nb}\n\
             {OPT}.tran 0 6u\n.end\n"
        )
    };
    let (_, dn) = q_edges(&checked("n3blank", &deck("")));
    near(dn[2] - dn[1], 1.2e-6, 20e-9, "minon + minoff");
    let (_, dn) = q_edges(&checked("n3noblank", &deck(" nobreak")));
    assert!(
        dn.len() < 3 || dn[2] - dn[1] < 1.1e-6,
        "nobreak: no blanking {dn:?}"
    );
}

/// n2 (spec 17.2): the wait is minoff / V(n2), read continuously: V(n2) 0.5 doubles it; a rise
/// to 1 once the elapsed wait exceeds minoff ends it at once.
#[test]
fn n2_wait() {
    let deck = |v2: &str| {
        format!(
            "* TIMER n2\nVg g 0 1\nV2 t2 0 {v2}\n\
             A1 g t2 0 0 0 0 q 0 timer maxon=5u minoff=3u vtgo=.5 trise=10n\n\
             {OPT}.tran 0 30u 0 20n\n.end\n"
        )
    };
    let p = checked("n2half", &deck(".5"));
    let (up, dn) = q_edges(&p);
    near(up[1] - dn[0], 6e-6, 30e-9, "minoff / 0.5");
    near(up[2] - up[1], 11e-6, 30e-9, "period");
    // the wait from 5 us: V(n2) steps 0.5 -> 1 at 9 us (elapsed 4 > 3): on at once
    let p = checked("n2step", &deck("PWL(0 .5 9u .5 9.001u 1)"));
    let (up, _) = q_edges(&p);
    near(up[1], 9e-6 + 5e-9, 50e-9, "n2 rise ends the wait");
}

/// n2 falling inside the wait (spec 17.2): the wait end tset + minoff / V(n2) moves later
/// at every point. V(n2) = 1 - 0.24 x (x = elapsed wait in us) meets x = 1 / V at x = 5/3 us,
/// where the end moves at 2/3 of the time's rate. Re-posting the moved end as a breakpoint at
/// every point left the superseded ends behind, and stepping through them shrank the step by
/// that rate at each pass (chip S crawled to the step floor); the wait ends at the crossing in a
/// bounded number of points.
#[test]
fn n2_falling_wait() {
    let p = checked(
        "n2fall",
        &format!(
            "* TIMER n2 falling inside the wait\nVg g 0 1\nV2 t2 0 PWL(0 1 5u 1 9u .04)\n\
             A1 g t2 0 0 0 0 q 0 timer maxon=5u minoff=1u vtgo=.5 trise=10n tripdt=1n\n\
             {OPT}.tran 0 14u 0 20n\n.end\n"
        ),
    );
    let (up, dn) = q_edges(&p);
    near(dn[0], 5e-6 + 5e-9, 30e-9, "first on-phase");
    near(
        up[1],
        5e-6 + 5e-6 / 3.0 + 5e-9,
        30e-9,
        "wait ends at the crossing",
    );
    let n = col(&p, "time").len();
    eprintln!("n2fall: {n} points");
    assert!(n < N2FALL_POINTS, "n2fall: {n} points");
}

/// Bound for `n2_falling_wait` (measured: see the commit; the crawl took the run to the step floor).
const N2FALL_POINTS: usize = 5000;

/// No maxon (spec 17.3): no limit up to the probed 20 ms; a longer on-phase declines the run;
/// n6 connected needs maxon.
#[test]
fn maxon_default() {
    let deck = |tstop: &str, n6: &str| {
        format!(
            "* TIMER no maxon\nVg g 0 1\nR3 t3 0 1k\n\
             A1 g 0 t3 0 0 {n6} q 0 timer minoff=3u vtgo=.5 trise=10n\n\
             Rq q 0 1k\n{OPT}.tran 0 {tstop} 0 100u\n.end\n"
        )
    };
    let p = checked("nomaxon", &deck("19m", "0"));
    let (up, dn) = q_edges(&p);
    assert!(up.len() == 1 && dn.is_empty(), "{up:?} {dn:?}");
    let (code, err, _) = run("nomaxonlong", &deck("25m", "0"), "run", None);
    assert_eq!(code, 3, "{err}");
    assert!(err.contains("lt:adev:TIMER:maxon_unmeasured"), "{err}");
    let (code, err, _) = run("nomaxonramp", &deck("1m", "qb"), "run", None);
    assert_ne!(code, 0, "{err}");
    assert!(err.contains("lt:adev:TIMER:maxon"), "{err}");
}

/// `c` at time `x`, linearly interpolated.
fn at(p: &Plot, c: &str, x: f64) -> f64 {
    let (t, v) = (p.x(), col(p, c));
    let i = t.partition_point(|&s| s <= x).clamp(1, t.len() - 1);
    v[i - 1] + (v[i] - v[i - 1]) * (x - t[i - 1]) / (t[i] - t[i - 1])
}

/// go falls at 20 us (inside an on-phase): Q low at once; go rises at 30 us: a new on-phase
/// with the full maxon at once. `nobreak` does not change this (spec 17.2, chip T probe nb*).
#[test]
fn go_stop_and_restart() {
    for nb in ["", " nobreak"] {
        go_stop_and_restart_with(nb);
    }
}

fn go_stop_and_restart_with(nb: &str) {
    let p = checked(
        &format!("go{}", nb.trim()),
        &format!(
            "* TIMER go\nVg g 0 PWL(0 1 20u 1 20.001u 0 30u 0 30.001u 1)\n\
             A1 g 0 0 0 0 0 q 0 timer maxon=5u minoff=3u vtgo=.5 trise=10n{nb}\n\
             Rq q 0 1k\n{OPT}.tran 0 50u\n.end\n"
        ),
    );
    let (up, dn) = q_edges(&p);
    // go high at the OP: on-phases from the first time point, 0, 8, 16 us; the one at 16 us is
    // cut at 20 us
    near(up[2], 16e-6, 30e-9, "third on");
    near(dn[2], 20.0005e-6, 30e-9, "cut by go");
    near(up[3], 30.0005e-6, 30e-9, "restart");
    near(dn[3] - up[3], 5e-6, 8e-9, "full maxon after restart");
}

/// minon (spec 17.2; chip U probe mn2): a go falling inside the first minon of an
/// on-phase holds Q until tset + minon; a go falling after it ends the phase at once; with
/// `nobreak` an n3 trip inside minon is not held (without it minon blanks n3: n3_minon_blanking).
#[test]
fn minon_hold() {
    // on-phases start at 0, 8, 16 us; go falls 0.3 us into the third one (minon 1 us: held to
    // 17 us), back at 30 us; then falls 1.5 us into the phase at 30 us (not held)
    let p = checked(
        "minon",
        &format!(
            "* TIMER minon\nVg g 0 PWL(0 1 16.3u 1 16.301u 0 30u 0 30.001u 1 31.5u 1 31.501u 0)\n\
             A1 g 0 0 0 0 0 q 0 timer maxon=5u minoff=3u vtgo=.5 trise=10n minon=1u\n\
             Rq q 0 1k\n{OPT}.tran 0 40u\n.end\n"
        ),
    );
    let (up, dn) = q_edges(&p);
    near(up[2], 16e-6, 30e-9, "third on");
    // left limit: the breakpoint at 17 us keeps Q, the stage slews in the step after it
    near(dn[2], 17e-6 + 25e-9, 25e-9, "held to tset + minon");
    near(up[3], 30.0005e-6, 30e-9, "restart");
    near(dn[3], 31.5005e-6 + 5e-9, 8e-9, "cut after minon at once");
    let p = checked(
        "minontrip",
        &format!(
            "* TIMER minon n3\nVg g 0 1\nV3 t3 0 PWL(0 0 0.3u 0 0.301u 1 0.5u 1 0.501u 0)\n\
             A1 g 0 t3 0 0 0 q 0 timer maxon=5u minoff=3u vtgo=.5 trise=10n minon=1u nobreak\n\
             {OPT}.tran 0 10u\n.end\n"
        ),
    );
    let (_, dn) = q_edges(&p);
    near(dn[0], 0.300001e-6 + 5e-9, 5e-9, "trip not held by minon");
}

/// run (n4, Vt .5) low from 10 to 25 us:the on-phase in progress at 10 us is kept, no new cycle
/// starts until run is back; then the cycle starts at once.
#[test]
fn run_gate() {
    for nb in ["", " nobreak"] {
        run_gate_with(nb);
    }
}

/// Spec 17.3: an absent Vtgo (n1) or Vt (n4) is (Vhigh+Vlow)/2: the deck without it
/// gives, bit for bit, the waveforms of the deck that writes that value (default levels and
/// Vhigh=2), in run and check mode.
#[test]
fn default_thresholds_are_the_level_midpoint() {
    for (name, pins, key, lv, mid) in [
        ("go", "g 0 0 0 0 0", "vtgo", "", ".5"),
        ("run", "0 0 0 g 0 0", "vt", "", ".5"),
        ("go2", "g 0 0 0 0 0", "vtgo", " vhigh=2", "1"),
        ("run2", "0 0 0 g 0 0", "vt", " vhigh=2", "1"),
    ] {
        let deck = |vt: &str| {
            format!(
                "* TIMER default {key}\nVg g 0 PWL(0 2 10u 2 10.4u 0 25u 0 25.4u 2)\n\
                 A1 {pins} q 0 timer maxon=5u minoff=3u trise=10n{lv}{vt}\n\
                 Rq q 0 1k\n{OPT}.tran 0 40u\n.end\n"
            )
        };
        let a = checked(&format!("dth{name}"), &deck(""));
        let b = checked(&format!("dth{name}x"), &deck(&format!(" {key}={mid}")));
        assert_eq!(a.names, b.names, "{name}");
        for n in &a.names {
            let (x, y) = (col(&a, &n.to_lowercase()), col(&b, &n.to_lowercase()));
            assert_eq!(x.len(), y.len(), "{name}: {n}");
            assert!(
                x.iter().zip(y).all(|(u, v)| u.to_bits() == v.to_bits()),
                "{name}: {n} differs from {key}={mid}"
            );
        }
        // the gate acts: the 8 us on-phase is cut (go) or skipped (run) by the low input
        let (up, _) = q_edges(&a);
        assert!(
            up.iter().all(|&t| !(t > 11e-6 && t < 25e-6)),
            "{name}: {up:?}"
        );
    }
}

fn run_gate_with(nb: &str) {
    let p = checked(
        &format!("run{}", nb.trim()),
        &format!(
            "* TIMER run\nVr r 0 PWL(0 1 10u 1 10.001u 0 25u 0 25.001u 1)\n\
             A1 0 0 0 r 0 0 q 0 timer maxon=5u minoff=3u vt=.5 trise=10n{nb}\n\
             Rq q 0 1k\n{OPT}.tran 0 40u\n.end\n"
        ),
    );
    let (up, dn) = q_edges(&p);
    // on at 0 and 8 us; the 8 us phase ends at 13 us although run fell at 10 us
    near(up[1], 8e-6, 30e-9, "second on");
    near(dn[1], 13e-6, 30e-9, "kept on-phase");
    near(up[2], 25.0005e-6, 30e-9, "run back");
    assert!(up.iter().all(|&t| !(t > 9e-6 && t < 25e-6)), "{up:?}");
}

/// invburst (spec 17.2): run on at `V(n4) <= Vt-Vh`, off at `>= Vt+Vh` (the mirror of
/// `run_gate`), with `burst=<its own name>` inside a subcircuit (accepted, no effect).
#[test]
fn invburst_run_gate() {
    let p = checked(
        "invburst",
        &format!(
            "* TIMER invburst\nVr r 0 PWL(0 1 10u 1 10.001u 0 25u 0 25.001u 1)\nX1 r q tm\n\
             .subckt tm r q\nA1 0 0 0 r 0 0 q 0 timer maxon=5u minoff=3u vt=.5 vh=10m \
             trise=10n invburst burst=A1\n.ends tm\nRq q 0 1k\n{OPT}.tran 0 40u\n.end\n"
        ),
    );
    let (up, dn) = q_edges(&p);
    // run (low) from 10.0005 us: on at that point and after each maxon + minoff
    near(up[0], 10.0005e-6, 30e-9, "first on");
    near(dn[0], 15.0005e-6, 30e-9, "first off");
    near(up[1], 18.0005e-6, 30e-9, "second on");
    near(dn[1], 23.0005e-6, 30e-9, "second off");
    // run off from 25.0005 us: the wait that ends at 26.0005 us starts no new cycle
    assert!(up.iter().all(|&t| t > 10e-6 && t < 25.001e-6), "{up:?}");
}

#[test]
fn refusals() {
    for (name, pins, extra, opt, key) in [
        ("off", "g 0 0 0 0 0", "", OFF, "lt:adev:TIMER"),
        ("burst", "g 0 0 0 0 0", " burst", OPT, "lt:adev:TIMER:burst"),
        (
            "burstother",
            "g 0 0 0 0 0",
            " burst=A2",
            OPT,
            "lt:adev:TIMER:burst",
        ),
        ("ic2", "g 0 0 0 0 0", " ic=2", OPT, "lt:adev:TIMER:ic"),
        (
            "invburstnorun",
            "g 0 0 0 0 0",
            " invburst",
            OPT,
            "lt:adev:TIMER:invburst",
        ),
        (
            "minon",
            "g 0 0 0 0 0",
            " minon=-1u",
            OPT,
            "lt:adev:TIMER:minon",
        ),
        ("pin5", "g 0 0 0 g 0", "", OPT, "lt:adev:TIMER:pin5"),
        (
            "vhigh",
            "g 0 0 0 0 qb",
            " vhigh=2",
            OPT,
            "lt:adev:TIMER:vhigh",
        ),
        (
            "nomaxon",
            "g 0 0 0 0 0",
            " maxon=0",
            OPT,
            "lt:adev:TIMER:maxon",
        ),
    ] {
        let (code, err, _) = run(
            name,
            &format!(
                "* TIMER refused\nVg g 0 1\n\
                 A1 {pins} q 0 timer minoff=1u vtgo=.5 maxon=1u{extra}\n\
                 Rq q 0 1k\n{opt}.tran 0 10u\n.end\n"
            ),
            "run",
            None,
        );
        assert_ne!(code, 0, "{name}: accepted");
        assert!(err.contains(key), "{name}: {err}");
    }
}

//! Boards that fail and once passed, or tests that were left out without a word (to).
//! The right values are closed forms.

use fs_libm::{exp, log, sin, sqrt};
use serde_json::Value as Json;
use std::f64::consts::PI;

#[allow(dead_code)] // the numbers of emission tests
mod emc_dir;
use emc_dir::{Dir, near, run};

fn row(j: &Json) -> &Json {
    &j["tests"][0]["rows"][0]
}

fn value(j: &Json) -> f64 {
    row(j)["reading"].as_f64().unwrap_or_else(|| panic!("{j}"))
}

/// Whether the board stands the only level of the only test. A dip of a DC supply is an estimate and says
/// neither, its row has the level that fails.
fn word(j: &Json) -> &str {
    match (row(j)["word"].as_str().unwrap(), &row(j)["fails_from"]) {
        ("ESTIMATE", Json::Null) => "PASS",
        ("ESTIMATE", _) => "FAIL",
        (w, _) => w,
    }
}

/// The capacitance of a node to the plane is there although the generator stands between the lines
/// 2 V rms at 200 kHz behind 50 ohm drive 5 kohm in series with 2 Mohm || 50 pF.
#[test]
fn strays_belong_to_every_test() {
    let deck = "* t\nV1 x 0 0\nR1 x y 5k\nR2 y 0 2meg\n.tran 1m\n.end\n";
    let plan = |board: &str| {
        format!(
            "deck = \"b.cir\"\n{board}[port.a]\nwires = [\"x\"]\noutside = [\"V1\"]\n[pass.drop]\nsignal = \"V(x,y)\"\npeak = 0.4\n[test.differential-mode]\nlevels = [2]\nfreq = [\"200k\"]\nimpedance = 50\nmethod = \"hb\"\ndwell = \"10m\"\n"
        )
    };
    let (g, b) = (0.5e-6, 2.0 * PI * 200e3 * 50e-12);
    let (re, im) = (g / (g * g + b * b), -b / (g * g + b * b));
    let peak = 2.0 * sqrt(2.0) * 5e3 / sqrt((5050.0 + re) * (5050.0 + re) + im * im);
    let (code, j) = run(
        "stray",
        deck,
        &plan("[board]\nplane = \"direct\"\nstrays = { y = \"50p\" }\n"),
    );
    assert_eq!((code, j["word"].as_str()), (7, Some("FAIL")), "{j}");
    near(value(&j), peak, 0.01 * peak, "with the stray");
    let (_, j) = run("stray0", deck, &plan(""));
    assert_eq!(j["word"], "PASS", "{j}");
    // strays need to know what the plane is
    let d = Dir::new("stray1", deck, &plan("[board]\nstrays = { y = \"50p\" }\n"));
    let (code, _, err) = d.emc("");
    assert!(code == 2 && err.contains("strays"), "{code} {err}");
}

/// The same for cards of the user that never name the plane: 1 mA into 1k || (1k + 1k), and
/// 1 nF from the middle to the plane. At the edge the whole 0.5 V is across R1, later 1/3 V.
#[test]
fn strays_with_own_cards() {
    let deck = "* t\nRx x 0 1k\nR1 x y 1k\nR2 y 0 1k\n.tran 0 20u 0 5n\n.end\n";
    let plan = "deck = \"b.cir\"\n[board]\nplane = \"direct\"\nstrays = { y = \"1n\" }\n[port.a]\nwires = [\"x\"]\noutside = []\nkind = \"signal\"\n[pass.drop]\nsignal = \"V(x,y)\"\npeak = 0.4\n[test.mine]\ntype = \"own\"\nlevels = [1]\nlength = \"10u\"\ncards = [\"Imine 0 x PULSE(0 {emc_level*1m} {emc_t0} 1n 1n 10u 1)\"]\n";
    let (code, j) = run("own", deck, plan);
    assert_eq!((code, j["word"].as_str()), (7, Some("FAIL")), "{j}");
    near(value(&j), 0.5, 0.01, "at the edge");
}

/// `after` counts from the end of the last edge. 5 V behind 1 us of RC come back in a
/// ramp of 0.5 us: 5 V / 0.5 us x 1 us x (1 - e^-0.5) = 3.93 V are missing at its end.
#[test]
fn a_dip_ends_with_its_edge() {
    let deck = "* t\nV1 x 0 5\nR1 x y 1k\nC1 y 0 1n\n.tran 0 20u 0 10n\n.end\n";
    let plan = |edges: &str| {
        format!(
            "deck = \"b.cir\"\n[port.a]\nwires = [\"x\"]\noutside = [\"V1\"]\n[pass.alive]\nsignal = \"V(y)\"\nmin = 4.5\nafter = \"0.5u\"\n[test.dc-dips]\nlevels = [100]\nduration = \"10u\"\n{edges}tail = \"15u\"\n"
        )
    };
    let late = |rise: f64| {
        let missing = 5.0 / rise * 1e-6 * (1.0 - exp(-rise / 1e-6));
        1e-6 * log(missing / 0.5) - 0.5e-6
    };
    for (edges, rise) in [("fall = \"0.5u\"\nrise = \"0.5u\"\n", 0.5e-6), ("", 2.5e-6)] {
        let (code, j) = run("late", deck, &plan(edges));
        assert_eq!((code, word(&j)), (8, "FAIL"), "{j}");
        near(value(&j) * 1e6, late(rise) * 1e6, 0.03, "us too late");
    }
}

/// Every phase is judged in its own time: 40 % of 20 V are missing for 0.5 ms around the
/// crest, and the mean goes over 0.705 ms.
#[test]
fn phases_do_not_share_a_window() {
    let deck = "* t\nV1 x 0 SINE(0 20 50)\nV2 y 0 SINE(0 20 50)\nR1 x 0 1k\nR2 y 0 1k\n.tran 0 1m 0 2u\n.end\n";
    let plan = |phases: &str| {
        format!(
            "deck = \"b.cir\"\n[port.a]\nwires = [\"x\"]\noutside = [\"V1\"]\nmains = 50\n[pass.same]\nsignal = \"V(x,y)\"\nshift = 5\n[test.dips]\nlevels = [40]\nduration = \"0.5m\"\nphases = {phases}\ntail = \"200u\"\n"
        )
    };
    let w = 2.0 * PI * 50.0;
    let mean = 8.0 * sin(w * 0.5025e-3) / w / 0.705e-3;
    let mut all = Vec::new();
    for phases in ["[90]", "[90, 180]", "[90, 180, 270]"] {
        let (code, j) = run("tail", deck, &plan(phases));
        assert_eq!(
            (code, j["word"].as_str()),
            (7, Some("FAIL")),
            "{phases}: {j}"
        );
        near(value(&j), mean, 0.02, phases);
        all.push(value(&j));
    }
    near(all[0], all[1], 1e-3, "a second phase");
}

/// What the plan cannot mean is an error of the plan, by name: nothing runs, nothing passes.
#[test]
fn refused_by_name() {
    let ac = |source: &str, test: &str| {
        (
            format!("* t\nV1 x 0 {source}\nR1 x 0 1k\n.param td=40m\n.tran 0 1m 0 5u\n.end\n"),
            format!(
                "deck = \"b.cir\"\n[port.a]\nwires = [\"x\"]\noutside = [\"V1\"]\nmains = 50\n[pass.p]\nsignal = \"V(x)\"\npeak = 100\n[test.t]\n{test}\n"
            ),
        )
    };
    let dip = "type = \"dips\"\nlevels = [50]\nduration = \"1m\"\nphases = [90]";
    let sine = "SINE(0 10 50)";
    for (source, test, why) in [
        // The source does not run yet when the test is over
        ("SINE(0 10 50 40m)", dip, "delay"),
        ("SINE(0 10 50 {td})", dip, "delay"),
        // A test that chooses nothing
        (
            sine,
            "type = \"dips\"\nports = []\nlevels = [50]\nduration = \"1m\"",
            "empty",
        ),
        (
            sine,
            "type = \"dips\"\npass = []\nlevels = [50]\nduration = \"1m\"",
            "empty",
        ),
        (
            sine,
            "type = \"radiated-rf\"\nwaves = []\nlevels = [3]",
            "waves",
        ),
        // An open wire loses everything
        (sine, "type = \"dips\"\nlevel = 3\nopen = true", "100 %"),
        (
            sine,
            "type = \"dips\"\nlevel = 1\nneeded = 60\nopen = true",
            "100 %",
        ),
    ] {
        let (deck, plan) = ac(source, test);
        let plan = plan.replace(
            "mains = 50",
            "mains = 50\ncable = { length = 1, board = 0.1 }",
        );
        let (code, out, err) = Dir::new("refused", &deck, &plan).emc("");
        assert_eq!(code, 2, "{test}: {out}{err}");
        assert!(err.contains(why), "{test}: {err}");
    }
    // row 1 is a loss of 100 %
    let (deck, plan) = ac(
        sine,
        "type = \"dips\"\nlevel = 1\nopen = true\nphases = [0]",
    );
    let (code, out, err) = Dir::new("open", &deck, &plan).emc("");
    assert_eq!(code, 0, "{out}{err}");
}

/// 1 V of the mains in series with a loop that picks up 1 V (2 pi 50 Hz x mu0 x 100 A/m x
/// sqrt 2 x 17.91 m2 of all turns): the field in one direction takes it away, in the other it is 2 V.
#[test]
fn a_field_has_two_directions() {
    let deck = "* t\nV1 a 0 SIN(0 1 50)\nR1 a out 1\nR2 out 0 1k\n.tran 0 20m\n.end\n";
    let plan = |more: &str| {
        format!(
            "deck = \"b.cir\"\n[port.p]\nwires = [\"out\"]\nkind = \"signal\"\n[pass.v]\nsignal = \"V(out)\"\npeak = 1.5\n[test.t]\ntype = \"magnetic-field\"\nfreq = 50\nlevels = [100]\nloops = [{{ part = \"R1\", area = 0.01791, turns = 1000 }}]\n{more}"
        )
    };
    let d = Dir::new("field", deck, &plan(""));
    let (code, out, err) = d.emc("--json");
    let j: Json = serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}: {out}{err}"));
    assert_eq!(code, 7, "{j}");
    near(value(&j), 2.0 * 1000.0 / 1001.0, 0.01, "both directions");
    let one = |p: &str, more: &str| {
        let d = Dir::new("field", deck, &plan(&format!("polarity = \"{p}\"\n{more}")));
        d.emc("").0
    };
    let mut two = [one("+", "phases = [0]\n"), one("-", "phases = [0]\n")];
    two.sort();
    assert_eq!(two, [0, 7]);
    // nobody sets the phase to the mains: each polarity meets the worst one
    assert_eq!([one("+", ""), one("-", "")], [7, 7]);
    // a test without a polarity says so
    let deck = "* t\nV1 x 0 10\nR1 x 0 1k\n.tran 0 1m\n.end\n";
    let plan = "deck = \"b.cir\"\n[port.a]\nwires = [\"x\"]\noutside = [\"V1\"]\n[pass.p]\nsignal = \"V(x)\"\npeak = 100\n[test.t]\ntype = \"dc-dips\"\nlevels = [50]\nduration = \"1m\"\npolarity = \"-\"\n";
    let (code, out, err) = Dir::new("field", deck, plan).emc("");
    assert!(code == 2 && err.contains("polarity"), "{code} {out}{err}");
}

/// Whatever the source of the mains is written as, the field meets its worst phase: 1 V and 1 V
/// are 2 V, also with a settle time that would leave them a quarter of a period apart.
#[test]
fn a_field_meets_every_kind_of_source() {
    let plan = "deck = \"b.cir\"\nsettle = \"5m\"\n[pass.v]\nsignal = \"V(out)\"\npeak = 1.65\n[test.t]\ntype = \"magnetic-field\"\nfreq = 50\nlevels = [100]\nloops = [{ part = \"R1\", area = 0.01791, turns = 1000 }]\n";
    let sub = "X1 a 0 mains\n.subckt mains p n\nV1 p n SIN(0 1 50)\n.ends";
    for (source, name) in [
        ("V1 a 0 TONE(50 v=1)", "V1 (50 Hz)"),
        ("V1 a 0 TONE(900 v=1u) TONE(50 v=1)", "V1 (50 Hz)"),
        ("V1 a 0 SIN(0 1 {f})\n.param f=50", "V1 (50 Hz)"),
        (sub, "(50 Hz)"),
        ("B1 a 0 V=sin(2*pi*50*time)", "B1 (its frequency"),
        (
            "V1 a 0 PWL(0 0 5m 1 15m -1 25m 1 35m -1 45m 1 55m -1 65m 1 75m -1 85m 1 95m -1 105m 1 115m -1 125m 1 135m -1 145m 1)",
            "V1 (its frequency",
        ),
    ] {
        let deck = format!("* t\n{source}\nR1 a out 1\nR2 out 0 1k\n.tran 0 5m\n.end\n");
        let (code, j) = run("sources", &deck, plan);
        assert_eq!(code, 7, "{source}: {j}");
        near(value(&j), 2.0 * 1000.0 / 1001.0, 0.02, source);
        assert!(j.to_string().contains(name), "{source}: {j}");
    }
    // the side line of a modulated tone is at 50 Hz
    let deck =
        "* t\nV1 a 0 TONE(1k v=1 am=0.5 fam=950)\nR1 a out 1\nR2 out 0 1k\n.tran 0 5m\n.end\n";
    let (_, j) = run("sources", deck, plan);
    assert!(j.to_string().contains("V1 (50 Hz)"), "{j}");
}

/// A supply that takes 50 ms to come up, tested after 1 ms: a warning names `settle`. None when it
/// is up, and none for a ripple.
#[test]
fn a_board_that_has_not_started() {
    let deck = "* t\nV1 x 0 PWL(0 0 50m 10)\nR1 x 0 1k\nR2 x y 1k\nR3 y 0 1k\n.tran 0 1m\n.end\n";
    let ripple = deck.replace("PWL(0 0 50m 10)", "SIN(5 1 900)");
    for (deck, settle, warned) in [
        (deck, "1m", true),
        (deck, "60m", false),
        (&ripple, "10m", false),
        (&ripple, "1m", false),
    ] {
        let plan = format!(
            "deck = \"b.cir\"\nsettle = \"{settle}\"\n[port.p]\nwires = [\"x\"]\noutside = \
             [\"V1\"]\n[pass.v]\nsignal = \"V(y)\"\nmax = 6\n[test.t]\ntype = \"dc-dips\"\nduration = \
             \"1m\"\nlevels = [100]\n"
        );
        let (_, j) = run("start", deck, &plan);
        let text = j.to_string();
        assert_eq!(text.contains("a longer settle"), warned, "{settle}: {j}");
        assert_eq!(text.contains("WARNING"), warned, "{settle}: {j}");
    }
}

/// A shunt of 100 us takes the output of a board on the mains away at the crest: 1 V of shift, whatever
/// the settle time. The mean without it is the one at the same time.
#[test]
fn a_shift_is_against_the_same_time() {
    let deck =
        "* t\nV1 line 0 SINE(0 1 50)\nR1 line out 1k\nR2 out 0 1meg\n.tran 0 20m 0 2u\n.end\n";
    let plan = |settle: &str, limit: &str| {
        format!(
            "deck = \"b.cir\"\nsettle = \"{settle}\"\n[port.ac]\nwires = [\"line\"]\nmains = 50\noutside = [\"V1\"]\n[pass.v]\nsignal = \"V(out)\"\n{limit}\n[test.own]\nlevels = [1]\nlength = \"100u\"\ntail = 0\ncards = [\"Vgate g 0 PULSE(0 {{emc_level}} {{emc_t0}} 1u 1u 100u)\", \"Bshunt out 0 I=V(g)*V(out)\"]\n"
        )
    };
    for settle in ["20m", "5m", "7m"] {
        let (code, j) = run("shift", deck, &plan(settle, "shift = 0.5"));
        assert_eq!(code, 7, "{settle}: {j}");
        near(value(&j), 1.0, 0.01, settle);
        // the board as it is moves by nothing
        let (code, j) = run("shift", deck, &plan(settle, "shift = 1.1"));
        assert_eq!(code, 0, "{settle}: {j}");
        // it leaves a window without any disturbance, at the crest only
        let (code, j) = run("shift", deck, &plan(settle, "max = 0.5"));
        assert!(![0, 7].contains(&code), "{settle}: {code} {j}");
        assert!(j.to_string().contains("fails without a disturbance"), "{j}");
    }
    // a loop that is not connected to the output, at four phases of the mains: no shift at all
    let deck = "* t\nV1 line 0 SINE(0 2 50)\nR1 line out 1k\nR2 out 0 1meg\nR3 lp 0 1k\nR4 lp 0 1k\n\
                .tran 0 20m\n.end\n";
    let plan = "deck = \"b.cir\"\nsettle = \"20m\"\n[board]\nplane = \"direct\"\n[port.ac]\nwires = \
                [\"line\"]\nmains = 50\noutside = []\n[pass.v]\nsignal = \"V(out)\"\nshift = 0.5\n\
                [test.t]\ntype = \"impulse-field\"\nlevels = [100]\ntail = \"4.9m\"\nloops = \
                [{ part = \"R3\", area = 1e-6 }]\n";
    let (code, j) = run("shift-loop", deck, plan);
    assert_eq!(code, 0, "{j}");
    assert!(value(&j) < 0.02, "{j}");
}

/// The plan of one port against the ground plane that is node 0 of the board.
fn at_plane(port: &str, pass: &str, test: &str) -> String {
    format!(
        "deck = \"b.cir\"\n[board]\nplane = \"direct\"\n[port.p]\nwires = [\"in\"]\n{port}\n[pass.v]\n{pass}\n[test.t]\n{test}\n"
    )
}

/// A return that is the ground plane takes no part of the disturbance: 1 kV behind 50 ohm
/// gives 500 V at 50 ohm (burst), behind 200 ohm 200 V (damped wave), 10 V rms behind 150 ohm half
/// of it at 150 ohm (RF). The same port described without a return says the same.
#[test]
fn a_return_on_the_plane_takes_nothing() {
    let deck = |r: f64| format!("* t\nV1 in 0 0\nR1 in 0 {r}\n.tran 0 1u\n.end\n");
    let pass = "signal = \"V(in)\"\npeak = 1";
    let rf = "type = \"conducted-rf\"\nlevels = [10]\nfreq = [\"1meg\"]\nmodulation = \"none\"";
    for (r, test, want, part) in [
        (
            50.0,
            "type = \"burst\"\nlevels = [1000]\npulses = 1\npolarity = \"+\"",
            500.0,
            0.1,
        ),
        (
            50.0,
            "type = \"damped-oscillation\"\nlevels = [1000]\nfreq = [\"100k\"]\npolarity = \"+\"",
            200.0,
            0.1,
        ),
        (150.0, rf, 5.0 * std::f64::consts::SQRT_2, 0.03),
    ] {
        let read = |port: &str| {
            let port = format!("outside = [\"V1\"]\n{port}");
            let (code, j) = run("ret", &deck(r), &at_plane(&port, pass, test));
            assert_eq!(code, 7, "{j}");
            value(&j)
        };
        let two = read("");
        near(two, want, part * want, test);
        near(two, read("return = \"plane\""), 0.02 * want, test);
    }
}

/// The common-mode test needs a supply that is isolated from the plane: a source to the
/// plane is refused, and what shorts the disturbance some other way is no pass.
#[test]
fn a_disturbance_that_does_not_arrive() {
    let test = "type = \"common-mode\"\nlevels = [10]\nfreq = [\"15k\"]\nprofile = false";
    let read = |part: &str, name: &str| {
        let deck = format!("* t\n{part}\nR1 in 0 150\n.tran 0 1m\n.end\n");
        let port = format!("return = \"plane\"\noutside = [\"{name}\"]");
        let pass = "signal = \"V(in)\"\npeak = 100";
        run("short", &deck, &at_plane(&port, pass, test)).1
    };
    let j = read("V1 in 0 0", "V1");
    assert!(
        j["word"] != "PASS" && j.to_string().contains("shorts the voltage"),
        "{j}"
    );
    let j = read("R9 in 0 1m", "R9");
    assert!(
        j["word"] == "INCOMPLETE" && j.to_string().contains("next to nothing"),
        "{j}"
    );
    // 10 V rms behind 150 ohm into 150 ohm || 1k: less than calibrated, but it arrives
    let j = read("R9 in 0 1k", "R9");
    let load = 150.0 * 1000.0 / 1150.0;
    let want = 10.0 * std::f64::consts::SQRT_2 * load / (load + 150.0);
    assert_eq!(j["word"], "PASS", "{j}");
    near(value(&j), want, 0.01 * want, "with 1k outside");
    assert!(j.to_string().contains("take a share"), "{j}");
}

/// The clamp drives the whole cable: a wire that ends in 1 Mohm beside one of 150 ohm stays
/// below the generator's own voltage U. U / 300 ohm go into the wires through 300 ohm each, 300 ohm
/// are at the far end of each (150 ohm for the cable) and U / 2 in series: 1/1000 of U flows into the
/// open wire, which has 300 / 1000 + 1 / 2 = 0.8 of U. With a current source for each wire it went to kilovolts.
#[test]
fn a_clamp_on_an_open_wire() {
    let deck = "* t\nR1 in 0 150\nR2 b 0 1meg\n.tran 0 1u\n.end\n";
    let plan = at_plane(
        "return = \"plane\"\noutside = []\nkind = \"signal\"",
        "signal = \"V(b)\"\npeak = 100",
        "type = \"conducted-rf\"\ncoupling = \"em-clamp\"\nlevels = [10]\nfreq = [\"1meg\"]\nmodulation = \"none\"",
    )
    .replace("[\"in\"]", "[\"in\", \"b\"]");
    let (_, j) = run("clamp", deck, &plan);
    let want = 10.0 * std::f64::consts::SQRT_2 * 0.8;
    near(value(&j), want, 0.01 * want, "the open wire");
}

/// The 150 ohm at the end of another cable are for the RF alone: 12 V behind 1k stay 12 V
/// there, with the resistor at DC they were 1.57 V.
#[test]
fn another_cable_keeps_its_voltage() {
    let deck = "* t\nR1 in 0 150\nV2 x 0 12\nR2 x out 1k\n.tran 0 1u\n.end\n";
    for test in ["conducted-rf", "common-mode"] {
        let plan = at_plane(
            "return = \"plane\"\noutside = []\nkind = \"signal\"\ncdn = \"cdn_m1\"\n[port.q]\nwires = [\"out\"]\nreturn = \"plane\"\noutside = []\nkind = \"signal\"",
            "signal = \"V(out)\"\npeak = 12.1",
            &format!(
                "type = \"{test}\"\nports = [\"p\"]\nlevels = [1]\nfreq = [\"150k\"]\nmodulation = \"none\""
            ),
        );
        let (code, j) = run("other", deck, &plan);
        assert_eq!(code, 0, "{j}");
        near(value(&j), 12.0, 0.01, test);
    }
}

/// The impedance of the differential-mode test is not in the way of the supply current.
/// 24 V and 1 A stay 24 V; 1 V rms at 100 kHz behind 10 ohm || j 100 ohm drives 24 ohm:
/// sqrt 2 x |j 10 / (1 + j 10)| x 24 / |24 + 9.901 + j 0.990| = 0.9958 V.
#[test]
fn the_supply_current_passes_the_coupling() {
    let deck = "* t\nV1 in 0 24\nR1 in 0 24\n.tran 0 1m\n.end\n";
    let plan = "deck = \"b.cir\"\n[port.p]\nwires = [\"in\"]\noutside = [\"V1\"]\n[pass.v]\nsignal = \"V(in)\"\npeak = 28\n[test.t]\ntype = \"differential-mode\"\nlevels = [1]\nfreq = [\"100k\"]\n";
    let (code, j) = run("series", deck, plan);
    assert_eq!(code, 0, "{j}");
    near(value(&j), 24.9958, 0.005, "the highest voltage");
}

/// 1 kHz modulates no tone of 500 Hz, and at 10 kHz the side lines overlap.
#[test]
fn modulation_of_low_tones() {
    let deck = "* t\nR1 in 0 150\n.tran 0 1m\n.end\n";
    let plan = |f: &str| {
        at_plane(
            "return = \"plane\"\noutside = []",
            "signal = \"V(in)\"\npeak = 100",
            &format!(
                "type = \"common-mode\"\nlevels = [1]\nfreq = [\"{f}\"]\nmodulation = \"am\"\nprofile = false"
            ),
        )
    };
    let (code, out, err) = Dir::new("am", deck, &plan("500")).emc("--list");
    assert!(code == 2 && err.contains("1 kHz"), "{code} {out}{err}");
    let (code, j) = run("am", deck, &plan("10k"));
    assert_eq!(code, 0, "{j}");
    assert!(
        j.to_string().contains("not checked by a run of its own"),
        "{j}"
    );
    // 1.8 times the level, half of it at 150 ohm
    let want = 1.8 * 0.5 * std::f64::consts::SQRT_2;
    near(value(&j), want, 0.01 * want, "the peak of the modulation");
}

/// Tests that act on the board need no port; the others say that one is missing.
#[test]
fn fields_need_no_port() {
    let deck = "* t\nI1 0 a SIN(0 1m 50meg)\nL1 a out 1n\nR2 out 0 1k\n.tran 0 1u\n.end\n";
    let plan = |tests: &str| {
        format!("deck = \"b.cir\"\n[pass.v]\nsignal = \"V(out)\"\npeak = 1.5\n{tests}")
    };
    let loops = "loops = [{ part = \"L1\", area = 1e-4 }]\n";
    let field = format!("[test.impulse-field]\nlevels = [100]\n{loops}");
    let sent = format!(
        "[test.radiated-emission]\nlimits = \"cispr32b-radiated\"\ndistance = 3\nperiod = \"20n\"\n{loops}"
    );
    let (_, j) = run("noport", deck, &plan(&(field + &sent)));
    let l = j["tests"].as_array().unwrap();
    assert_eq!(l.len(), 2, "{j}");
    for t in l {
        assert_eq!(t["port"], "board", "{j}");
        assert!(t["rows"][0]["reading"].is_f64(), "{j}");
    }
    let burst = Dir::new("noport", deck, &plan("[test.burst]\nlevels = [500]\n"));
    let (code, _, err) = burst.emc("");
    assert!(
        code == 2 && err.contains("there is no [port.NAME]; only"),
        "{err}"
    );
}

/// A board that is not back when the run ends is no pass. A latch takes the output away for good
/// after 0.1 ms without a supply, and 20 ms are allowed.
#[test]
fn a_board_that_never_comes_back() {
    let deck = "* t\nV1 x 0 10\nR1 x 0 1k\nB1 0 l I=if(V(x)<5,1,if(V(l)>0.5,1,0)) Rpar=1 Cpar=1u\n\
                .nodeset V(l)=0\nB2 y 0 V=if(V(l)>0.5,0,V(x)/2)\nR2 y 0 1k\n\
                B3 z 0 V=if(V(l)>0.5,if(time>2.05m,1,5),5)\nR3 z 0 1k\n\
                B4 0 w I=if(V(l)>0.5,1m,0) Rpar=1meg Cpar=1u\n.tran 0 1m\n.end\n";
    let plan = |limits: &str, more: &str| {
        format!(
            "deck = \"b.cir\"\n[port.a]\nwires = [\"x\"]\noutside = [\"V1\"]\n[pass.v]\n{limits}\n[test.t]\ntype = \"dc-dips\"\nduration = \"100u\"\nlevels = [100]\n{more}"
        )
    };
    let low = "signal = \"V(y)\"\nmin = 4\noutside_for = \"20m\"";
    for more in ["", "tail = \"30m\"\n"] {
        let (code, j) = run("latch", deck, &plan(low, more));
        assert_eq!((code, word(&j)), (8, "FAIL"), "{more}: {j}");
        assert!(value(&j) > 20e-3, "{j}");
    }
    // the same where the run of the plan ends before the time is used up or the limit is reached: the longer
    // one says it, and a power that never ends has no pass
    let late = "signal = \"V(z)\"\nmin = 4\noutside_for = \"0.5m\"";
    let heat = "signal = \"V(y)*V(y)/100\"\nenergy = \"1\"";
    let gone = "signal = \"(5-V(y))*2\"\nenergy = \"1\"";
    let rises = "signal = \"V(w)\"\nmax = 2.5";
    for (limits, want) in [
        (late, "FAIL"),
        (heat, "PASS"),
        (gone, "INCOMPLETE"),
        (rises, "FAIL"),
    ] {
        let (_, j) = run("late", deck, &plan(limits, ""));
        assert_eq!(word(&j), want, "{limits}: {j}");
    }
    // back in time and stays: 5 V behind 10 us of RC
    let rc = "* t\nV1 x 0 5\nR1 x y 1k\nC1 y 0 10n\n.tran 0 1m\n.end\n";
    let back = "signal = \"V(y)\"\nmin = 4\noutside_for = \"1m\"";
    let (_, j) = run("back", rc, &plan(back, ""));
    assert_eq!(word(&j), "PASS", "{j}");
}

/// What still moves when the run ends: the run goes on, and the word is about the longer one. A slow
/// rise to 10 V reads 0.97 V at the end of the plan's time, a latch-up takes 1 W for good; a rise that is
/// too slow for the longest run is INCOMPLETE.
#[test]
fn a_run_goes_on_until_the_board_rests() {
    let plan = |signal: &str, limit: &str| {
        format!(
            "deck = \"b.cir\"\n[port.p]\nwires = [\"x\"]\noutside = [\"V1\"]\n[pass.v]\nsignal = \"{signal}\"\n{limit}\n[test.t]\ntype = \"dc-dips\"\nduration = \"100u\"\nlevels = [100]\n"
        )
    };
    let rise = |c: &str| {
        format!(
            "* t\nV1 x 0 10\nR1 x 0 1k\nB1 0 q I=if(V(x)<5,100m,0)\nCq q 0 1u\nRq q 0 1meg\nE1 r 0 q 0 1\nRs r s 10k\nCs s 0 {c}\n.tran 0 1m\n.end\n"
        )
    };
    let (_, j) = run("rise", &rise("1u"), &plan("V(s)", "max = 1.5"));
    assert_eq!(word(&j), "FAIL", "{j}");
    let (_, j) = run("slow", &rise("100u"), &plan("V(s)", "max = 1.5"));
    assert_eq!(word(&j), "INCOMPLETE", "{j}");
    let why = j.to_string();
    assert!(
        why.contains("V(s) still moves towards its limit") && why.contains("tail"),
        "{why}"
    );
    let latch = "* t\nV1 x 0 10\nR1 x 0 1k\nB1 0 l I=if(V(x)<5,1,if(V(l)>0.5,1,0)) Rpar=1 Cpar=1u\n.nodeset V(l)=0\nB2 x 0 I=if(V(l)>0.5,0.1,0)\n.tran 0 1m\n.end\n";
    let power = "V(x)*V(l)*0.1";
    let (_, j) = run("heat", latch, &plan(power, "energy = \"10m\""));
    assert_eq!(word(&j), "FAIL", "{j}");
    let (_, j) = run("cool", latch, &plan(power, "energy = \"1\""));
    assert_eq!(word(&j), "INCOMPLETE", "{j}");
    assert!(j.to_string().contains("still takes 1 W"), "{j}");
}

/// A supply on one wire of the port that `outside` does not name holds that wire: what the other
/// wire takes is no answer for this one.
#[test]
fn a_wire_that_a_source_holds() {
    let deck = "* t\nV1 x 0 10\nV2 y m 5\nVm m 0 0\nR1 x 0 50\nR2 y 0 50\n.tran 0 1u\n.end\n";
    let plan = |outside: &str, test: &str| {
        format!(
            "deck = \"b.cir\"\n[board]\nplane = \"direct\"\n[port.p]\nwires = [\"x\", \"y\"]\noutside = [{outside}]\n[pass.v]\nsignal = \"V(y)\"\npeak = 5000\n[test.t]\n{test}\n"
        )
    };
    let burst = "type = \"burst\"\npulses = 1\nlevels = [1000]";
    let (_, j) = run("held", deck, &plan("\"V1\"", burst));
    assert_eq!(j["word"], "INCOMPLETE", "{j}");
    let why = j.to_string();
    assert!(
        why.contains("V2 and VM") && why.contains("outside"),
        "{why}"
    );
    let (_, j) = run("free", deck, &plan("\"V1\", \"V2\", \"Vm\"", burst));
    assert_eq!(j["word"], "PASS", "{j}");
    // a dip is on one wire only
    let dip = "type = \"dc-dips\"\nduration = \"1u\"\nlevels = [100]";
    let (_, j) = run("dip", deck, &plan("\"V1\"", dip));
    assert_eq!(word(&j), "PASS", "{j}");
}

/// The same on a board that floats over the plane: the supply of the second wire holds it against the
/// return, and every test said PASS. A second ground wire is a proper board and keeps its verdict.
#[test]
fn a_supply_that_outside_forgot_on_a_floating_board() {
    let plan = |wires: &str, outside: &str, out: &str, tests: &str| {
        format!(
            "deck = \"b.cir\"\nsettle = \"10u\"\n[board]\nplane = {{ C = \"100p\" }}\n[port.dcin]\nwires = [{wires}]\noutside = [{outside}]\n[pass.vout]\nsignal = \"V({out})\"\nmin = -1e5\nmax = 1e5\n{tests}"
        )
    };
    let burst = "[test.burst]\nlevels = [1000]\npulses = 1\ntail = \"10u\"\n";
    let all = format!(
        "{burst}[test.dosc]\ntype = \"damped-oscillation\"\nfreq = [\"1meg\"]\nlevels = [1000]\ntail = \"10u\"\n[test.crf]\ntype = \"conducted-rf\"\nlevels = [3]\nfreq = [\"1meg\"]\n[test.cm]\ntype = \"common-mode\"\nlevels = [10]\nfreq = [\"10k\"]\n[test.esd]\nlevels = [2000]\ncable_L = \"1u\"\ntail = \"10u\"\n"
    );
    let words = |j: &Json| -> Vec<(String, String)> {
        let of = |t: &Json, k: &str| t[k].as_str().unwrap().to_string();
        let l = j["tests"].as_array().unwrap().iter();
        l.map(|t| (of(t, "test"), of(t, "word"))).collect()
    };
    let deck = |second: &str| {
        format!(
            "* t\nV1 vin1 0 12\n{second}\nR1 vin1 out1 1k\nR2 out1 0 1k\nR3 vin2 out2 1k\nR4 out2 0 1k\n.tran 0 100u 0 1u\n.end\n"
        )
    };
    let two = plan("\"vin1\", \"vin2\"", "\"V1\"", "out2", &all);
    let says = "V2 on the board holds that line against the return 0";
    for (second, word) in [
        ("V2 vin2 0 5", "INCOMPLETE"),
        // behind a second ground wire too, whatever the order of the lines
        ("V2 vin2 m 5\nVm m 0 0", "INCOMPLETE"),
        ("V2 vin2 0 0", "PASS"),
        ("R9 vin2 0 1m", "PASS"),
        // a source with a resistance does not hold the line
        ("V2 vin2 0 5 Rser=50", "PASS"),
    ] {
        let (code, j) = run("floats", &deck(second), &two);
        let got = words(&j);
        assert_eq!(got.len(), 5, "{second}: {j}");
        assert!(got.iter().all(|t| t.1 == word), "{second}: {got:?} {j}");
        assert_eq!(
            code,
            if word == "PASS" { 0 } else { 8 },
            "{second}: {got:?}"
        );
        assert_eq!(j.to_string().contains(says), second == "V2 vin2 0 5", "{j}");
    }
    let (_, j) = run(
        "named",
        &deck("V2 vin2 0 5"),
        &two.replace("\"V1\"", "\"V1\", \"V2\""),
    );
    assert!(words(&j).iter().all(|t| t.1 == "PASS"), "{j}");
    // the only wire: the supply that is outside is not the one that holds it
    let held = "* t\nV1 vin_ext 0 12\nRext vin_ext vin 1\nVboard vin 0 12\nR1 vin out 1k\nR2 out 0 1k\n.tran 0 100u 0 1u\n.end\n";
    let one = plan("\"vin\"", "\"V1\", \"Rext\"", "out", burst);
    let (code, j) = run("board", held, &one);
    assert_eq!((code, words(&j)[0].1.as_str()), (8, "INCOMPLETE"), "{j}");
    assert!(j.to_string().contains("VBOARD on the board holds"), "{j}");
}

/// A resonance between two test frequencies is tested too, as a frequency of ours. Closed form of the
/// filter L1, C1 || R1 behind 1.414 V.
#[test]
fn a_resonance_between_two_frequencies() {
    let deck = "* t\nV1 x 0 0\nL1 x y 100u Rser=0\nC1 y out {1/(4*pi*pi*10500*10500*100u)}\nR1 out 0 0.4\n.tran 0 1m\n.end\n";
    let plan = |freq: &str| {
        format!(
            "deck = \"b.cir\"\n[port.a]\nwires = [\"x\"]\noutside = [\"V1\"]\n[pass.v]\nsignal = \"V(out)\"\npeak = 1.1\n[test.differential-mode]\nlevels = [1]\nimpedance = \"1m\"\nfreq = {freq}\nmethod = \"hb\"\ntail = \"20m\"\n"
        )
    };
    let sweep = "{ from = \"10k\", to = \"11k\", step = \"10%\" }";
    let (code, j) = run("peak", deck, &plan(sweep));
    assert_eq!((code, j["word"].as_str()), (7, Some("FAIL")), "{j}");
    near(
        value(&j),
        sqrt(2.0) * 0.99549 * 0.4 / 0.40099,
        0.002,
        "at the resonance",
    );
    let text = j.to_string();
    assert!(
        text.contains("10.5 kHz, our own") && text.contains("not those of the standard"),
        "{text}"
    );
    // the frequencies of the plan see it as it is
    let (_, j) = run("on", deck, &plan("[\"10k\", \"10.5k\", \"11k\"]"));
    assert!(!j.to_string().contains("Hz, our own"), "{j}");
    // an input filter with Q 10 between two of 10 %: 10 V and sqrt(2) V times the peak of the filter, 9.86 with
    // the 1 mohm of the source (10.01 without)
    let deck = "* t\nV1 x 0 10\nL1 x m 10u Rser=0\nC1 m 0 2.253363135266582e-05\nR1 m 0 6.661689822621645\n.tran 0 1m\n.end\n";
    let plan = "deck = \"b.cir\"\n[port.p]\nwires = [\"x\"]\noutside = [\"V1\"]\n[pass.v]\nsignal = \"V(m)\"\npeak = 22.45\n[test.t]\ntype = \"differential-mode\"\nimpedance = \"1m\"\nlevels = [1]\n";
    let (_, j) = run("q10", deck, plan);
    assert_eq!(j["word"], "FAIL", "{j}");
    near(value(&j), 23.947, 0.015, "Q 10");
}

/// The same with a Q far beyond the steps of 1 %, on a line against the plane.
#[test]
fn a_sharp_resonance_in_a_fine_sweep() {
    // 7 MHz between 6.97 and 7.04; the own calculation of the outside check: 4.92 V with Q 200
    let deck = "* t\nR1 x 0 150\nCc x m 1p\nL1 m 0 1e-06 Rser=0.21992895806034096\nC1 m 0 5.158626801537975e-10\n.tran 0 1u\n.end\n";
    let plan = |peak: f64| {
        format!(
            "deck = \"b.cir\"\n[board]\nplane = \"direct\"\n[port.p]\nwires = [\"x\"]\noutside = []\nreturn = \"plane\"\n[pass.v]\nsignal = \"V(m)\"\npeak = {peak}\n[test.conducted-rf]\nlevels = [10]\nfreq = {{ from = \"6meg\", to = \"8meg\", step = \"1%\" }}\n"
        )
    };
    let (_, j) = run("q200", deck, &plan(3.0));
    assert_eq!(j["word"], "FAIL", "{j}");
    near(value(&j), 4.92, 0.02, "Q 200");
    let sharp = deck.replace("Rser=0.21992895806034096", "Rser=0.0152");
    let (_, j) = run("q2900", &sharp, &plan(3.0));
    assert_eq!(j["word"], "FAIL", "{j}");
    assert!(value(&j) > 40.0, "{j}");
}

/// A filter that rings after a short dip: the second criterion asks for a longer run, and that one records
/// 10.89 V. What was recorded counts, though the first window looks calm.
#[test]
fn a_longer_run_that_records_too_much() {
    let deck =
        "* t\nV1 in 0 10\nR1 in p 5\nL1 p out 100u Rser=0\nC1 out 0 10n\n.tran 0 2u 0 1n\n.end\n";
    let plan = "deck = \"b.cir\"\n[port.supply]\nwires = [\"in\"]\noutside = [\"V1\"]\n[pass.overvoltage]\nsignal = \"V(out)\"\nmax = 10.5\n[pass.excursion]\nsignal = \"V(out)-10\"\npeak = 2\n[test.dc-dips]\nlevels = [100]\nduration = \"98n\"\nfall = \"2n\"\nrise = \"2n\"\ntail = \"1.25u\"\n";
    let (code, j) = run("rings", deck, plan);
    let rows = &j["tests"][0]["rows"];
    assert_eq!((code, word(&j)), (8, "FAIL"), "{j}");
    assert!(rows[1]["fails_from"].is_null(), "{j}");
}

/// The level of common-mode rises with the frequency here, so the output is largest at 7.5 kHz and not at
/// 5.3 kHz, where the filter is: sqrt(2) V / 2 x 0.5 = 0.354 V.
#[test]
fn a_resonance_under_a_level_that_rises() {
    let deck = "* t\nRt in 0 150\nR1 in p 396.238898\nL1 p out 10m Rser=0\nC1 out 0 45.031637174n\n.tran 0 1m\n.end\n";
    let plan = "deck = \"b.cir\"\n[board]\nplane = \"direct\"\n[port.cable]\nwires = [\"in\"]\nreturn = \"plane\"\noutside = []\n[pass.filter]\nsignal = \"V(out)\"\npeak = 0.32\n[test.common-mode]\nlevels = [1]\nfreq = [\"3k\", \"12k\"]\nmethod = \"hb\"\n";
    let (code, j) = run("profile", deck, plan);
    assert_eq!(code, 7, "{j}");
    near(value(&j), 0.3536, 0.004, "at the largest output");
}

/// An `EXP` with a period is a clock: the field meets each of its pulses at one phase, and the worst one
/// adds 11.17 mV to 10 mV before the divider.
#[test]
fn a_field_meets_a_repeating_exp() {
    let deck = "* t\nV1 a 0 EXP(0 10m 0 20u 500u 20u 20m)\nR1 a out 1k\nR2 out 0 1k\n.tran 0 20m 0 5u\n.end\n";
    let plan = "deck = \"b.cir\"\nsettle = \"20m\"\n[pass.sensor]\nsignal = \"V(out)\"\npeak = 0.008\n[test.magnetic-field]\nlevels = [100]\nfreq = 50\nloops = [{ part = \"R1\", area = 0.1, turns = 2 }]\n";
    let (code, j) = run("exp", deck, plan);
    assert_eq!(code, 7, "{j}");
    assert!((value(&j) - 0.01058).abs() < 1e-4, "{j}");
}

/// The power into a capacitor is largest between two test frequencies, where neither its voltage nor its
/// current is: a note says that nobody looked.
#[test]
fn a_product_between_two_frequencies() {
    let deck = "* t\nV1 in 0 0\nR1 in out 1k\nC1 out 0 15.915494309n\n.tran 0 1m\n.end\n";
    for (signal, noted) in [("V(out)*I(R1)", true), ("V(out)", false)] {
        let plan = format!(
            "deck = \"b.cir\"\n[port.a]\nwires = [\"in\"]\noutside = [\"V1\"]\n[pass.power]\nsignal = \"{signal}\"\npeak = 3\n[test.differential-mode]\nlevels = [1]\nfreq = [\"2k\", \"50k\"]\nmethod = \"hb\"\n"
        );
        let (code, j) = run("product", deck, &plan);
        assert_eq!(code, 0, "{j}");
        let notes = j["tests"][0]["notes"].to_string();
        assert_eq!(notes.contains("can be larger between"), noted, "{notes}");
    }
}

/// A field lasts longer than the run: a rectifier behind the loop charges its capacitor for a second, up to
/// 2.57 V, and passes 1 V after 0.34 s. A signal over its limit at every crest does not come back either.
#[test]
fn a_board_that_a_field_still_charges() {
    let deck = "* t\nR1 a 0 100\nR2 a 0 100k\nE1 b 0 a 0 100\nD1 b d DM\nR3 d out 100k\nC1 out 0 4u\nR4 out 0 500k\n.model DM D(IS=1e-12 RS=1)\n.tran 0 10m\n.end\n";
    let moves = "V(out) still moves towards its limit";
    let over = "V(b) is outside its limits as long as";
    for (pass, tail, want, why) in [
        ("V(out)\"\nmax = 1", "10m", 7, ""),
        ("V(out)\"\nmax = 3", "10m", 8, moves),
        ("V(out)\"\nmax = 20", "100m", 0, ""),
        ("V(b)\"\nmax = 5.42\noutside_for = \"10m\"", "10m", 8, over),
        ("V(b)\"\nmax = 5.6", "10m", 0, ""),
    ] {
        let plan = format!(
            "deck = \"b.cir\"\nsettle = \"10m\"\n[pass.output]\nsignal = \"{pass}\n[test.magnetic-field]\ntail = \"{tail}\"\nfreq = 50\nlevels = [100]\nloops = [{{ part = \"R1\", area = 0.02, turns = 50 }}]\n"
        );
        let (code, j) = run("charges", deck, &plan);
        assert_eq!(code, want, "{pass}: {j}");
        assert!(j.to_string().contains(why), "{pass}: {j}");
    }
}

/// The generator of a dip on a DC supply is not from the text of its standard: never PASS or FAIL. A dip of
/// one's own cards has a verdict, and the same reading.
#[test]
fn a_dc_dip_is_an_estimate() {
    let deck = "* t\nV1 x 0 10\nR1 x 0 1k\n.tran 0 1m\n.end\n";
    let plan = |peak: &str, test: &str| {
        format!(
            "deck = \"b.cir\"\npreset = \"61000-6-1\"\nleave_out = [\"burst\", \"conducted-rf\"]\n[board]\nplane = \"direct\"\n[port.a]\nwires = [\"x\"]\noutside = [\"V1\"]\n[pass.v]\nsignal = \"10-V(x)\"\npeak = {peak}\n[test.t]\nlevels = [40]\n{test}"
        )
    };
    let dip = "type = \"dc-dips\"\nduration = \"100u\"\n";
    let own = "type = \"own\"\nsplit = true\nlength = \"105u\"\ncards = [\"Vemc_g emc_g 0 PWL(0 0 {emc_t0} 0 +2.5u {emc_level/100} +100u {emc_level/100} +2.5u 0)\", \"Bemc_d x_emc x V=V(x_emc)*V(emc_g)\"]\n";
    for (peak, says, word) in [
        ("3", "over the limit by 0.0 dB or more", "FAIL"),
        ("5", "under the limit by 0.0 dB or more", "PASS"),
    ] {
        let d = Dir::new("dcdip", deck, &plan(peak, dip));
        let (code, text, err) = d.emc("");
        assert_eq!(code, 8, "{text}{err}");
        assert!(
            text.starts_with("a.toml: no test of 1 has a verdict, 1 ESTIMATE, "),
            "{text}"
        );
        assert!(text.contains(says), "{text}");
        assert!(!text.contains("PASS") && !text.contains("FAIL"), "{text}");
        let (_, j) = d.json();
        assert!(
            j.to_string()
                .contains("not compared with the text of IEC 61000-4-29"),
            "{j}"
        );
        let (_, o) = run("owndip", deck, &plan(peak, own));
        assert_eq!(row(&o)["word"], word, "{o}");
        near(value(&j), 4.0, 1e-3, "lost voltage");
        near(value(&o), value(&j), 1e-3, "own cards");
    }
}

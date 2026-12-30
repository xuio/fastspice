//! The radiated estimate of `fastspice emc`: the reading is the voltage or current of the run times
//! the factor of `fs_emi::radiate`, it never passes or fails, and it finds a bad ground pin.

use fs_emi::radiate::{self, Cplx, FarEnd, Known};
use fs_libm::log10;
use serde_json::Value as Json;

mod emc_dir;
use emc_dir::{Dir, at, near, run};

fn db(v: f64) -> f64 {
    20.0 * log10(v / 1e-6)
}

fn value(r: &Json, key: &str) -> f64 {
    r[key].as_f64().unwrap_or_else(|| panic!("{key}: {r}"))
}

const PORT: &str = "[port.usb]\nwires = [\"vbus\"]\noutside = [\"V1\"]\n";
const CABLE: &str = "cable = { length = 1, board = 0.1, height = 0.8, radius = \"1m\" }\n";
const TEST: &str = "[test.r]\ntype = \"radiated-emission\"\nlimits = \"cispr32b-radiated\"\ndistance = 3\nto = \"300meg\"\nperiod = \"20n\"\n";

/// 1 mV of 100 MHz behind 10 pF: it stands across the capacitance of the board of 0.1 m, whatever
/// the plan says about a plane near the board.
#[test]
fn a_known_voltage() {
    let deck = "* t\nV1 vbus 0 5\nR1 vbus 0 1k\nVn x 0 SINE(0 1.41421356m 100meg)\nRn x 0 1k\n.tran 5u\n.end\n";
    let plan = format!(
        "deck = \"b.cir\"\n[board]\nplane = {{ C = \"20p\" }}\nstrays = {{ x = \"10p\" }}\n{PORT}{CABLE}{TEST}"
    );
    let (code, j) = run("volt", deck, &plan);
    let t = &j["tests"][0];
    let cable = radiate::Cable {
        board: 0.1,
        length: 1.0,
        height: 0.8,
        drop: 0.0,
        radius: 1e-3,
        end: FarEnd::Open,
    };
    let known = Known::Voltage {
        zs: Cplx { re: 0.0, im: 0.0 },
    };
    let c = radiate::emission_curve(&cable, known, 3.0, 99e6, 101e6).unwrap();
    let r = &t["rows"][0];
    let own = cable.board_capacitance();
    assert!((1e-12..2e-12).contains(&own), "{own}");
    let want = db(1e-3 * 10e-12 / (10e-12 + own)) + c.at(100e6).unwrap();
    near(value(r, "reading"), want, 0.4, "field");
    assert_eq!(r["unit"], "dBuV/m", "{r}");
    near(value(r, "limit"), 40.0, 1e-9, "limit at 3 m");
    // 8: nothing has a verdict
    assert_eq!((code, r["word"].as_str()), (8, Some("ESTIMATE")), "{j}");
    let notes = t["notes"].to_string();
    for w in ["estimate, no verdict", "NOT included"] {
        assert!(notes.contains(w), "{w}: {notes}");
    }
    // without a source against the plane there is no estimate, and not a small one either
    let (_, j) = run(
        "still",
        deck,
        &plan.replace("strays = { x = \"10p\" }\n", ""),
    );
    let t = &j["tests"][0];
    assert_eq!(t["word"], "INCOMPLETE", "{t}");
    assert!(
        t["reason"]
            .as_str()
            .unwrap()
            .contains("no common-mode path"),
        "{t}"
    );
}

/// A clock returns through the ground pin of the connector: 20 nH of it lift the cable.
#[test]
fn a_long_ground_pin() {
    let deck = "* t\nV1 vbus cg 5\nC1 vbus cg 1u\nR1 vbus cg 1k\nLg cg 0 20n Rser=10m\nI1 0 cg PULSE(0 10m 0 1n 1n 9n 20n)\n.tran 5u\n.end\n";
    let port = PORT.replace("outside", "return = \"cg\"\noutside");
    let plan = format!(
        "deck = \"b.cir\"\n[board]\nplane = {{ C = \"20p\" }}\n{port}{CABLE}{TEST}[variant.short]\nLg = \"0.2n\"\n"
    );
    let (_, j) = run("pin", deck, &plan);
    let l = j["tests"].as_array().unwrap();
    let margin = |t: &Json| {
        assert_eq!(t["rows"][0]["word"], "ESTIMATE", "{t}");
        value(&t["rows"][0], "margin_db")
    };
    let (bad, good) = (margin(&l[0]), margin(&l[1]));
    assert!(bad < 0.0 && good > 10.0, "{bad} {good}: {j}");
    // 100 times less inductance
    near(good - bad, 40.0, 1.0, "difference");
}

/// 1 mA of 100 MHz in 1 cm2, and a loop that is too long for the upper part of the range.
#[test]
fn a_loop() {
    let deck = "* t\nV1 vbus 0 5\nR1 vbus 0 1k\nI1 a 0 SINE(0 1.41421356m 100meg)\nL1 a 0 1n\n.tran 5u\n.end\n";
    let plan = |area: &str| {
        format!(
            "deck = \"b.cir\"\n[board]\nplane = \"direct\"\n{PORT}{TEST}loops = [{{ part = \"L1\", area = {area} }}]\n"
        )
    };
    let (code, j) = run("loop", deck, &plan("1e-4"));
    let l = radiate::Loop {
        area: 1e-4,
        around: None,
    };
    let r = &j["tests"][0]["rows"][0];
    let want = db(1e-3) + 20.0 * log10(l.field(100e6, 3.0).unwrap());
    near(value(r, "reading"), want, 0.4, "field");
    assert_eq!((code, r["word"].as_str()), (8, Some("ESTIMATE")), "{j}");
    assert!(at(r, "frequency").ends_with("MHz"), "{r}");
    let (_, j) = run("long", deck, &plan("1e-2"));
    let rows = j["tests"][0]["rows"].to_string();
    assert!(rows.contains("a third of the wavelength"), "{rows}");
    assert_eq!(j["tests"][0]["word"], "INCOMPLETE", "{j}");
}

#[test]
fn problems_are_named() {
    let deck = "* t\nV1 vbus 0 5\nR1 vbus 0 1k\nL1 vbus a 1u\nR2 a 0 1k\nQ1 a a 0 N\n.model N NPN\n.tran 5u\n.end\n";
    let plan = format!("deck = \"b.cir\"\n[board]\nplane = {{ C = \"20p\" }}\n{PORT}{CABLE}{TEST}");
    let d = Dir::new("rbad", deck, &plan);
    let loops = |s: &str| format!("distance = 3\nloops = [{s}]\n");
    for (from, to, want) in [
        ("board = 0.1, ", "".to_string(), "board is missing"),
        ("distance = 3\n", "".into(), "distance is missing"),
        ("distance = 3\n", "distance = 20\n".into(), "none at 20 m"),
        (
            "limits = \"cispr32b-radiated\"\n",
            "".into(),
            "limits is missing",
        ),
        (
            "cispr32b-radiated",
            "cispr32b".into(),
            "is not for this test",
        ),
        (CABLE, "".into(), "nothing to radiate is given"),
        ("length = 1, ", "".into(), "length is missing"),
        ("length = 1,", "length = 9,".into(), "is not in 0.1 to 3 m"),
        (
            "radius = \"1m\"",
            "radius = \"1m\", end = \"down\"".into(),
            "end: need",
        ),
        ("length = 1,", "lenght = 1,".into(), "did you mean length"),
        (
            "distance = 3\n",
            loops("{ part = \"L1\" }"),
            "area is missing",
        ),
        (
            "distance = 3\n",
            loops("{ part = \"L9\", area = 1 }"),
            "no part L9",
        ),
        (
            "distance = 3\n",
            loops("{ part = \"Q1\", node = \"0\", area = 1 }"),
            "Q1 has 3 pins",
        ),
        (
            "distance = 3\n",
            loops("{ part = \"Q1\", area = 1 }"),
            "node = \"...\" is missing",
        ),
        (
            "distance = 3\n",
            loops("{ part = \"L1\", area = 1 }"),
            "a third of the wavelength",
        ),
    ] {
        assert!(plan.contains(from), "{from}");
        std::fs::write(d.0.join("a.toml"), plan.replacen(from, &to, 1)).unwrap();
        let (code, _, err) = d.emc("--list");
        assert!(code == 2 && err.contains(want), "{want}: {code} {err}");
    }
    let ghz = plan.replace("cispr32b-radiated", "cispr32b-radiated-ghz");
    std::fs::write(d.0.join("a.toml"), ghz).unwrap();
    let (code, j) = d.json();
    assert_eq!(
        (code, j["tests"][0]["word"].as_str()),
        (8, Some("NOT RUN")),
        "{j}"
    );
}

/// One cable table for the three tests that read it, with the same defaults: height 0.8 m and
/// radius 1 mm, and the notes say so.
#[test]
fn three_tests_read_one_cable() {
    let deck =
        "* t\nV1 vbus 0 5\nR1 vbus 0 1k\nVn x 0 SINE(0 1 100meg)\nRn x 0 1k\n.tran 1u\n.end\n";
    let plan = |cable: &str| {
        format!(
            "deck = \"b.cir\"\n[board]\nplane = {{ C = \"10p\" }}\nstrays = {{ x = \"0.1p\" }}\n[port.usb]\nwires = [\"vbus\"]\noutside = [\"V1\"]\n{cable}[pass.v]\nsignal = \"V(vbus)\"\nshift = 1\n[test.e]\ntype = \"radiated-emission\"\nlimits = \"cispr32b-radiated\"\ndistance = 3\nperiod = \"10n\"\nto = \"150meg\"\n[test.p]\ntype = \"disturbance-power\"\nlimits = \"cispr14-1-power\"\nperiod = \"10n\"\nto = \"150meg\"\n[test.r]\ntype = \"radiated-rf\"\nlevels = [3]\nfreq = [\"100meg\"]\nmodulation = \"none\"\n"
        )
    };
    let all = |name: &str, more: &str| {
        let cable = format!("cable = {{ length = 1, board = 0.1{more} }}\n");
        let (code, j) = run(name, deck, &plan(&cable));
        let t = j["tests"].as_array().unwrap().clone();
        assert_eq!(t.len(), 3, "{code} {j}");
        for t in &t {
            assert!(
                t["word"] != "NOT RUN" && !t["rows"][0]["reading"].is_null(),
                "{t}"
            );
        }
        t
    };
    let short = all("three", "");
    let full = all(
        "same",
        ", height = 0.8, radius = 1e-3, drop = 0, end = \"open\", pair = 100, screen = false",
    );
    for (a, b) in short.iter().zip(&full) {
        assert_eq!(a["rows"], b["rows"]);
        let said = |t: &Json| t["notes"].to_string().contains("is the default");
        assert!(said(a) && !said(b), "{a}");
    }
    // the same mistakes, whichever test is there
    let d = Dir::new("mistake", deck, "");
    for only in ["e", "p", "r"] {
        for (cable, want) in [
            (
                "{ length = 1, board = 0.1, lenght = 1 }",
                "unknown key lenght",
            ),
            (
                "{ length = 1, board = 0.1, end = \"up\" }",
                "cable.end: need",
            ),
            ("{ length = 1, board = 0.1, pair = 1 }", "10 to 1000 ohm"),
            (
                "{ length = 1, board = 0.1, screen = 1 }",
                "cable.screen: need",
            ),
            (
                "{ length = 1, board = 0.1, height = 1e-3 }",
                "more than twice the radius",
            ),
            ("{ length = -1, board = 0.1 }", "a length above 0 m"),
        ] {
            let text = plan(&format!("cable = {cable}\n"));
            std::fs::write(d.0.join("a.toml"), text).unwrap();
            let (code, _, err) = d.emc(&format!("--list --only {only}"));
            assert!(
                code == 2 && err.contains(want),
                "{only} {want}: {code} {err}"
            );
        }
    }
}

/// `loops` means the same to a field that acts and to one that is sent out: a loop of n turns
/// counts n times in both, and every key is known to both.
#[test]
fn loops_are_the_same_for_both_directions() {
    let deck = "* t\nV1 vbus 0 5\nR1 vbus 0 1k\nV2 a 0 SINE(0 50m 100meg)\nL1 a b 1n\nR2 b 0 50\n.tran 1u\n.end\n";
    let full = |turns: &str| {
        format!(
            "loops = [{{ part = \"L1\", node = \"b\", area = 1e-4, turns = {turns}, angle = 0, axis = \"x\", around = 0.04 }}]\n"
        )
    };
    let got = |name: &str, loops: &str| {
        let plan = format!(
            "deck = \"b.cir\"\n[board]\nplane = \"direct\"\n{PORT}[pass.v]\nsignal = \"V(b)\"\npeak = 100\n{TEST}{loops}[test.m]\ntype = \"impulse-field\"\nlevels = [1e5]\npolarity = \"+\"\n{loops}"
        );
        let (code, j) = run(name, deck, &plan);
        let t = j["tests"].as_array().unwrap();
        assert_eq!(t.len(), 2, "{code} {j}");
        let emitted = value(&t[0]["rows"][0], "reading");
        let picked = t[1]["rows"][0]["reading"].as_f64().unwrap();
        (emitted, picked, j)
    };
    let (e1, p1, j) = got("one", &full("1"));
    let (e2, p2, _) = got("two", &full("2"));
    let (e3, _, _) = got(
        "plain",
        "loops = [{ part = \"L1\", area = 1e-4, around = 0.04 }]\n",
    );
    // the wire of two turns is twice as long: a little more than 6 dB
    near(e2 - e1, 6.02, 0.1, "emission of two turns");
    near(e3, e1, 1e-9, "node, angle and axis change no emission");
    // the pulse, with the 50 mV of the board on top of it
    near(p2 / p1, 2.0, 0.1, "voltage in two turns");
    let t = j["tests"].to_string();
    assert!(t.contains("read in its worst direction"), "{t}");
    assert!(t.contains("around does not count here"), "{t}");
}

//! Boards and cables against the ground plane in the EMC plan: a deck whose node 0 is the
//! plane, and a cable given as one line without a return conductor.

#[allow(dead_code)] // the numbers of emission tests
mod emc_dir;

use emc_dir::Dir;
use serde_json::Value as Json;

/// The report of the tests `only`.
fn json(d: &Dir, only: &str) -> Json {
    let args = match only {
        "" => "--json --restart".to_string(),
        o => format!("--json --restart --only {o}"),
    };
    let (_, out, err) = d.emc(&args);
    serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}: {out}{err}"))
}

fn tests(j: &Json) -> &Vec<Json> {
    j["tests"].as_array().unwrap()
}

/// A supply input with a filter behind it. `G`: the ground of the board, `BOARD`: its way to the
/// plane.
const BOARD: &str = "* board\nV1 vin G 12\nC1 vin G 100n Rser=50m\nR1 vin out 100\nC2 out G 1n\n\
                     R2 out G 1k\nD1 G out dd\nBOARD.model dd D(IS=1e-14 RS=1 CJO=20p)\n\
                     .tran 0 20u\n.end\n";
const TESTS: &str = "[port.dcin]\nwires = [\"vin\"]\noutside = [\"V1\"]\n\
                     [test.rf]\ntype = \"conducted-rf\"\nlevels = [10]\nfreq = [\"1meg\", \"30meg\"]\n\
                     modulation = \"none\"\n\
                     [test.esd]\nlevels = [1000]\nat = [\"vin\"]\ncable_L = \"1u\"\n\
                     [test.burst]\nlevels = [500]\npulses = 1\n\
                     [test.surge]\nlevels = [500]\n\
                     [test.conducted-emission]\nlimits = \"cispr32b\"\nperiod = \"2u\"\nlength = \"800u\"\n";

/// The same board twice: its ground is node 0 and the plan has the plane; its ground is agnd and
/// the deck has the plane.
fn both_ways(only: &str, more: bool, rows: usize) {
    let pass = |v: &str| format!("[pass.out]\nsignal = \"{v}\"\npeak = 1000\n");
    let clock = |g: &str| format!("I1 out {g} PULSE(0 5m 0 50n 50n 1u 2u)\n");
    let old = BOARD.replace("BOARD", "").replace('G', "0");
    let new = BOARD
        .replace("BOARD", "Cb G 0 50p\nRb G 0 1g\nCs out 0 2p\n")
        .replace('G', "agnd");
    let head = "deck = \"b.cir\"\n[board]\nplane = { C = \"50p\" }\nstrays = { out = \"2p\" }\n";
    let a = format!("{head}{}{TESTS}", pass("V(out)"));
    let b = format!(
        "deck = \"b.cir\"\n[board]\nground = \"agnd\"\n{}{TESTS}",
        pass("V(out,agnd)")
    );
    let deck = |d: &str, g: &str| match more {
        true => d.replace("D1 ", &format!("{}D1 ", clock(g))),
        false => d.to_string(),
    };
    let x = json(&Dir::new("plane-a", &deck(&old, "0"), &a), only);
    let y = json(&Dir::new("plane-b", &deck(&new, "agnd"), &b), only);
    let mut n = 0;
    for (s, t) in tests(&x).iter().zip(tests(&y)) {
        let (r, q) = (s["rows"].as_array().unwrap(), t["rows"].as_array().unwrap());
        assert_eq!(r.len(), q.len(), "{s}\n{t}");
        for (r, q) in r.iter().zip(q) {
            let v = |r: &Json| r["reading"].as_f64().unwrap_or_else(|| panic!("{s}\n{t}"));
            eprintln!("{} {} {:e} {:e}", s["test"], r["criterion"], v(r), v(q));
            assert!((v(r) - v(q)).abs() <= 2e-3 * v(r).abs(), "{r}\n{q}");
            n += 1;
        }
    }
    assert!(n >= rows, "{x}");
}

#[test]
fn node_0_as_the_plane_changes_no_reading() {
    both_ways("rf,esd,burst,surge", false, 4);
}

#[test]
fn node_0_as_the_plane_changes_no_emission() {
    both_ways("conducted-emission", true, 2);
}

/// The way of a cable bundle to the plane, 150 ohm, as one line.
const JIG: &str = "* one line\nRz s 0 150\nR1 s a 1k\nC1 a 0 1p\n.tran 0 1u\n.end\n";

fn one_line(more: &str) -> String {
    format!(
        "deck = \"b.cir\"\n[board]\nground = \"a\"\n[port.cable]\nwires = [\"s\"]\nreturn = \"plane\"\n\
         outside = []\nkind = \"signal\"\ncdn = \"cdn_m1\"\n{more}[pass.v]\nsignal = \"V(s)\"\npeak = 1e5\n"
    )
}

#[test]
fn a_cable_as_one_line_gets_the_voltage_of_the_calibration() {
    let tests: String = ["cdn", "em-clamp", "current-clamp"]
        .map(|c| {
            format!(
                "[test.{c}]\ntype = \"conducted-rf\"\ncoupling = \"{c}\"\nlevels = [3]\n\
                 freq = [\"1meg\", \"30meg\"]\nmodulation = \"none\"\n"
            )
        })
        .concat();
    let j = json(&Dir::new("line", JIG, &(one_line("") + &tests)), "");
    // half the open-circuit voltage
    let want = 0.5 * 3.0 * std::f64::consts::SQRT_2;
    for t in self::tests(&j) {
        let got = t["rows"][0]["reading"]
            .as_f64()
            .unwrap_or_else(|| panic!("{t}"));
        assert!((got / want - 1.0).abs() < 0.03, "{got} {want} {t}");
    }
}

#[test]
fn every_kind_of_test_on_one_line() {
    let more = "cable = { length = 1, board = 0.16 }\n";
    let all = "[test.burst]\nlevels = [500]\npulses = 1\nfar = \"direct\"\n\
               [test.esd]\nlevels = [1000]\n[test.surge]\nlevels = [500]\n\
               [test.common-mode]\nlevels = [1]\nfreq = [\"10k\"]\n\
               [test.radiated-rf]\nlevels = [3]\nfreq = [\"100meg\"]\n\
               [test.radiated-emission]\nlimits = \"cispr32b-radiated\"\ndistance = 3\nperiod = \"1u\"\n\
               [test.disturbance-power]\nlimits = \"cispr14-1-power\"\nperiod = \"1u\"\n\
               [test.conducted-emission]\nlimits = \"cispr32b-telecom-current\"\nperiod = \"2u\"\n\
               [test.dc-dips]\nduration = [\"1m\"]\n";
    let d = Dir::new("kinds", JIG, &(one_line(more) + all));
    let (_, out, err) = d.emc("--list");
    assert!(err.is_empty(), "{err}");
    for k in ["burst", "esd", "surge", "common-mode", "radiated-rf"] {
        assert!(out.contains(&format!("{k} at cable")), "{k}: {out}");
    }
    for k in [
        "radiated-emission",
        "disturbance-power",
        "conducted-emission",
    ] {
        assert!(out.contains(&format!("{k} at cable")), "{k}: {out}");
    }
    assert!(out.contains("has no return but the ground plane"), "{out}");
    let j = json(&d, "burst,esd,surge,common-mode,radiated-rf");
    let done = tests(&j).iter().filter(|t| t["word"] != "NOT RUN");
    assert_eq!(done.clone().count(), 5, "{j}");
    for t in done {
        assert!(t["rows"][0]["reading"].is_f64(), "{t}");
    }
}

#[test]
fn problems_of_the_plane_in_the_deck() {
    // a node of the deck with the name of the word
    let p =
        one_line("").replace("[board]\nground = \"a\"\n", "") + "[test.burst]\nlevels = [500]\n";
    let deck = JIG
        .replace("s a 1k", "s plane 1k")
        .replace("a 0 1p", "plane 0 1p");
    let (code, _, err) = Dir::new("word", &deck, &p).emc("--list");
    assert!(code == 2 && err.contains("rename the node"), "{err}");
    let t = "[test.burst]\nlevels = [500]\n";
    let p = one_line("") + t;
    for (from, to, want) in [
        (
            "ground = \"a\"",
            "ground = \"0\"",
            "node 0 is the ground of the board when",
        ),
        ("ground = \"a\"", "ground = \"b\"", "the deck has no node b"),
        (
            "ground = \"a\"",
            "ground = \"a\"\nplane = \"direct\"",
            "take plane out",
        ),
        (
            "wires = [\"s\"]",
            "wires = [\"0\"]",
            "that is the ground plane here",
        ),
    ] {
        let d = Dir::new("wrong", JIG, &p.replace(from, to));
        let (code, _, err) = d.emc("--list");
        assert!(code == 2 && err.contains(want), "{want}: {err}");
    }
}

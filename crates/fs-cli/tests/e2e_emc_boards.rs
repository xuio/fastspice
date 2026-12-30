//! `fastspice emc --boards N`: every board has the margin of the whole normal test with its parts. The
//! emission of the first board is a formula, so each of its margins is checked against that.

use serde_json::Value as Json;

#[allow(dead_code)] // the numbers of emission tests
mod emc_dir;
use emc_dir::{Dir, near};

/// A pulsed current behind a CLC filter.
const FILTER: &str = "* pulsed current behind a filter\nV1 vin 0 24\nC1 vin 0 3.3u Rser=5m Lser=1n\n\
    L1 vin in 4.7u Rser=20m\nC2 in 0 10u Rser=5m Lser=1n\nR9 in 0 1meg\n\
    I1 in 0 PULSE(0 2 0.5u 20n 20n 0.98u 2.5u)\nI2 in 0 PWL(0 0.8 1n 0)\n.tran 0 300u\n.end\n";
const SUPPLY: &str = "deck = \"b.cir\"\n[board]\nplane = { C = \"1p\" }\n[port.dcin]\nwires = [\"vin\"]\n\
    outside = [\"V1\"]\n[test.supply]\ntype = \"conducted-emission\"\nlimits = \"cispr32b\"\nperiod = \"2.5u\"\n";
const TOLERANCE: &str = "[tolerance]\n\"C*\" = \"20%\"\nL1 = \"20%\"\nR9 = \"5%\"\n";

/// 1 / (1/a + 1/b) of complex numbers.
fn parallel(a: (f64, f64), b: (f64, f64)) -> (f64, f64) {
    let inv = |z: (f64, f64)| {
        let d = z.0 * z.0 + z.1 * z.1;
        (z.0 / d, -z.1 / d)
    };
    let (x, y) = (inv(a), inv(b));
    inv((x.0 + y.0, x.1 + y.1))
}

/// The smallest margin (dB) of the average reading: each harmonic of the trapezoid through C2 | L1 | C1 | the two
/// networks of 50 ohm || 50 uH in series, one of which is read.
fn margin(c1: f64, l1: f64, c2: f64) -> f64 {
    let pi = std::f64::consts::PI;
    let sinc = |x: f64| fs_libm::sin(x) / x;
    let size = |z: (f64, f64)| fs_libm::hypot(z.0, z.1);
    let (t, rise, on) = (2.5e-6, 20e-9, 0.98e-6);
    (1..75)
        .map(|n| {
            let f = f64::from(n) / t;
            let w = 2.0 * pi * f;
            let d = (on + rise) / t;
            let i = 4.0 * d * (sinc(w * 0.5 * d * t) * sinc(w * 0.5 * rise)).abs() / 2f64.sqrt();
            let net = parallel((50.0, 0.0), (0.0, w * 50e-6));
            let cap = |c: f64| (0.005, w * 1e-9 - 1.0 / (w * c));
            let out = parallel(cap(c1), (2.0 * net.0, 2.0 * net.1));
            let z2 = cap(c2);
            let all = (z2.0 + 0.02 + out.0, z2.1 + w * l1 + out.1);
            let db = 20.0 * fs_libm::log10(i * size(z2) / size(all) * size(out) / 2.0 / 1e-6);
            let limit = match f {
                f if f < 0.5e6 => {
                    56.0 - 10.0 * fs_libm::log10(f / 150e3) / fs_libm::log10(500.0 / 150.0)
                }
                f if f < 5e6 => 46.0,
                _ => 50.0,
            };
            limit - db
        })
        .fold(f64::INFINITY, fs_spec::fmin)
}

fn json(d: &Dir, args: &str) -> (i32, Json) {
    let (code, out, err) = d.emc(&format!("--json {args}"));
    let j = serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}: {out}{err}"));
    (code, j)
}

fn margins(j: &Json) -> Vec<f64> {
    let l = j["tests"][0]["margins"].as_array().unwrap();
    l.iter().map(|m| m[1].as_f64().unwrap()).collect()
}

#[test]
fn every_board_has_the_margin_of_the_formula() {
    let d = Dir::new("boards", FILTER, &format!("{SUPPLY}{TOLERANCE}"));
    let (_, j) = json(&d, "--boards 24 --jobs 4");
    let all = margins(&j);
    assert!(all.len() >= 23, "{j}");
    for m in j["tests"][0]["margins"].as_array().unwrap() {
        let set = j["runs"][m[0].as_u64().unwrap() as usize]["set"]
            .as_array()
            .unwrap();
        let of = |n: &str, v: f64| {
            let hit = set
                .iter()
                .find(|s| s[0].as_str().unwrap().eq_ignore_ascii_case(n));
            hit.map_or(v, |s| s[1].as_f64().unwrap())
        };
        let want = margin(of("c1", 3.3e-6), of("l1", 4.7e-6), of("c2", 10e-6));
        near(
            m[1].as_f64().unwrap(),
            want,
            0.05,
            &format!("board {}", m[0]),
        );
    }
    // 96.6 % of 20,000 boards by the formula
    let share = |k: &str| j[k].as_f64().unwrap();
    assert!(
        share("share_from") < 0.966 && 0.966 < share("share_to"),
        "{j}"
    );
    // C1 has the largest effect by the formula, the bleeder R9 none
    let with = j["tests"][0]["goes_with"].as_array().unwrap();
    assert!(
        with.iter()
            .any(|p| p[0] == "c1" && p[1].as_f64().unwrap() > 0.0),
        "{with:?}"
    );
    assert!(!with.iter().any(|p| p[0] == "r9"), "{with:?}");
    let (_, out, _) = d.emc("--boards 24");
    assert!(out.contains("c1 (smaller value: less margin)"), "{out}");
    // 0.05^(1/24)
    assert!(out.contains("88 % of all boards are no worse"), "{out}");
}

#[test]
fn boards_go_on_from_the_journal_and_one_can_be_looked_at() {
    let d = Dir::new("boards", FILTER, &format!("{SUPPLY}{TOLERANCE}"));
    let file = d.0.join("a.boards.jsonl");
    let (_, all) = json(&d, "--boards 4 --jobs 1");
    let one = std::fs::read_to_string(&file).unwrap();
    json(&d, "--boards 4 --jobs 4 --restart");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), one);
    // cut off in the middle of a line, as by Ctrl-C
    std::fs::write(&file, &one[..one.len() * 2 / 3]).unwrap();
    assert_eq!(json(&d, "--boards 4").1, all);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), one);
    // more boards: the first ones stay
    json(&d, "--boards 5");
    assert!(std::fs::read_to_string(&file).unwrap().starts_with(&one));
    let (_, j) = json(&d, "--board 3");
    let least = j["tests"][0]["rows"].as_array().unwrap().iter();
    let least = least
        .map(|r| r["margin_db"].as_f64().unwrap())
        .fold(f64::INFINITY, fs_spec::fmin);
    assert_eq!(least, margins(&all)[3]);
    let (code, _, err) = d.emc("--boards 4 --seed 2");
    assert_eq!(code, 2, "another seed is another study: {err}");
    // the tables change nothing in the normal test
    let plain = Dir::new("boards", FILTER, SUPPLY);
    assert_eq!(d.emc("").1, plain.emc("").1);
}

/// |V(vin)| in an ESD: 81.8 V with 100 nF, and the capacitor decides.
const ESD: &str = "* clamp\nV1 vin 0 24\nC1 vin 0 100n Lser=3n\nR1 vin 0 1k\n.tran 0 1m\n.end\n";
const HIT: &str = "deck = \"b.cir\"\n[board]\nplane = { C = \"100p\" }\nstrays = { vin = \"5p\" }\n[port.dcin]\n\
    wires = [\"vin\"]\noutside = [\"V1\"]\n[pass.p]\nsignal = \"V(vin)\"\npeak = 1000\n[test.t]\ntype = \"esd\"\n\
    cable_L = \"1u\"\nlevels = [4000]\n";

#[test]
fn an_immunity_test_gives_parts_of_its_limit() {
    let d = Dir::new(
        "boards",
        ESD,
        &format!("{HIT}[tolerance]\nC1 = \"50%\"\nR1 = \"1%\"\n\"stray vin\" = \"50%\"\n"),
    );
    let (code, j) = json(&d, "--boards 12 --jobs 4");
    let t = &j["tests"][0];
    assert_eq!(
        (code, t["unit"].as_str()),
        (0, Some("part of the limit")),
        "{j}"
    );
    let set = j["runs"][1]["set"].to_string();
    assert!(set.contains("stray vin") && !set.contains("emc_"), "{set}");
    let (_, one) = json(&d, "--board 7");
    let r = &one["tests"][0]["rows"][0];
    assert_eq!(r["reading"].as_f64().unwrap() / 1000.0, margins(&j)[7]);
    let (_, out, _) = d.emc("--boards 12");
    assert!(out.contains("% of the limit"), "{out}");
    // `max`: the way from the 24 V of the quiet board to the limit
    let d = Dir::new(
        "boards",
        ESD,
        &format!(
            "{}[tolerance]\nC1 = \"50%\"\n",
            HIT.replace("peak = 1000", "max = 100")
        ),
    );
    let (_, j) = json(&d, "--boards 6 --jobs 4");
    let (_, one) = json(&d, "--board 2");
    let r = &one["tests"][0]["rows"][0];
    let k = r["finer"]["run"].as_u64().or(r["run"].as_u64()).unwrap();
    let (_, out, err) = d.emc(&format!("--board 2 --run {k}"));
    let high = out
        .lines()
        .find_map(|l| l.trim().strip_prefix("pass.p.high: "));
    let high: f64 = high
        .unwrap_or_else(|| panic!("{out}{err}"))
        .parse()
        .unwrap();
    assert!(high > 40.0, "{high}");
    near(
        margins(&j)[2],
        (high - 24.0) / 76.0,
        1e-3,
        "the way to 100 V",
    );
}

#[test]
fn what_says_nothing_is_said() {
    // hardly any spread: no part is named, whatever its rank
    let d = Dir::new(
        "boards",
        FILTER,
        &format!("{SUPPLY}[tolerance]\nC1 = \"0.1%\"\n"),
    );
    let (code, out, err) = d.emc("--boards 8 --jobs 4");
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("hardly move it"), "{out}");
    // 8 good boards show no 90 %
    let plan = format!("{SUPPLY}[tolerance]\nC1 = \"0.1%\"\n[yield]\nmin = \"90%\"\n");
    let d = Dir::new("boards", FILTER, &plan);
    let (code, out, _) = d.emc("--boards 8 --jobs 4");
    assert_eq!(code, 7, "{out}");
    assert!(out.contains("[yield] min 90 %: not shown"), "{out}");
    // the board with the parts of the deck does not settle: no other one is looked at
    let slow = FILTER
        .replace("R9 in 0 1meg", "R9 in x 10k\nC9 x 0 1u")
        .replace("I2 in", "I2 x");
    let d = Dir::new("boards", &slow, &format!("{SUPPLY}{TOLERANCE}"));
    let (code, out, _) = d.emc("--boards 8");
    assert_eq!(code, 8, "{out}");
    assert!(out.contains("no board was looked at"), "{out}");
}

#[test]
fn wrong_uses_are_named() {
    let d = Dir::new("boards", FILTER, SUPPLY);
    for (args, says) in [
        ("--boards 5", "nothing varies"),
        ("--boards 5 --tune", "--boards goes with"),
        ("--boards 0", "a number from 1 on"),
        ("--seed 3", "--seed belongs to"),
    ] {
        let (code, _, err) = d.emc(args);
        assert_eq!(code, 2, "{args}: {err}");
        assert!(err.contains(says), "{args}: {err}");
    }
    let d = Dir::new(
        "boards",
        FILTER,
        &format!("{SUPPLY}[tolerance]\nC7 = \"5%\"\n"),
    );
    let (code, _, err) = d.emc("--boards 5");
    assert!(code == 2 && err.to_lowercase().contains("c7"), "{err}");
}

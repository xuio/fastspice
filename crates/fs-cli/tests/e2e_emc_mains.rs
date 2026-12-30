//! Harmonics, flicker and disturbance power of `fastspice emc`: readings known on paper, a board
//! with a planted fault and its cure, and plan errors.

use fs_libm::{log, log10, sqrt};
use serde_json::Value as Json;

mod emc_dir;
use emc_dir::{Dir, at, near, run};

const AC: &str = "[port.ac]\nwires = [\"l\"]\nreturn = \"n\"\noutside = [\"V1\"]\nmains = 50\n";

fn plan(more: &str) -> String {
    format!("deck = \"b.cir\"\n{AC}{more}")
}

fn row<'a>(t: &'a Json, criterion: &str) -> &'a Json {
    let l = t["rows"].as_array().unwrap();
    (l.iter().find(|r| r["criterion"] == criterion)).unwrap_or_else(|| panic!("{criterion}: {t}"))
}

fn value(r: &Json, key: &str) -> f64 {
    r[key].as_f64().unwrap_or_else(|| panic!("{key}: {r}"))
}

/// 1 A at 50 Hz in phase with 230 V and 1 A of the third harmonic: class D allows 3.4 mA per watt.
#[test]
fn a_known_third_harmonic() {
    let deck = "* t\nV1 l n SINE(0 325.269 50)\nRn n 0 1m\nI1 l n SINE(0 1.41421356 50)\nI3 l n SINE(0 1.41421356 150)\nI5 l n SINE(0 2m 250)\n.tran 60m\n.end\n";
    let (code, j) = run(
        "h3",
        deck,
        &plan("[test.h]\ntype = \"harmonics\"\nclass = \"D\"\n"),
    );
    let t = &j["tests"][0];
    assert_eq!(code, 7, "{j}");
    let l = t["rows"].as_array().unwrap();
    // the fifth is below 5 mA and does not count
    assert_eq!(l.len(), 1, "{t}");
    near(value(&l[0], "reading"), 1000.0, 2.0, "h3 in mA");
    near(value(&l[0], "limit"), 3.4 * 230.0, 2.0, "limit in mA");
    near(
        value(&l[0], "margin_db"),
        20.0 * log10(0.782),
        0.03,
        "margin",
    );
    // the same current in class A, and with too little power for any limit
    for (class, code, word) in [
        ("class = \"A\"", 0, "PASS"),
        ("class = \"D\"\npower = 70", 0, "PASS"),
    ] {
        let p = plan(&format!("[test.h]\ntype = \"harmonics\"\n{class}\n"));
        let (c, j) = run("h3a", deck, &p);
        assert_eq!((c, j["word"].as_str()), (code, Some(word)), "{j}");
    }
}

/// A rectifier of 200 W whose choke was bridged; the choke cures it.
#[test]
fn a_rectifier_without_its_choke() {
    let deck = "* t\nV1 l n SINE(0 325.269 50)\nRg n 0 1meg\nL1 l a 10u Rser=1\nD1 a p D\nD2 n p D\nD3 m a D\nD4 m n D\nC1 p m 150u\nR1 p m 450\n.model D D(Ron=0.05 Vfwd=0.8 Roff=1meg)\n.tran 400m\n.end\n";
    let p = plan("[test.h]\ntype = \"harmonics\"\nclass = \"D\"\n[variant.choke]\nL1 = \"60m\"\n");
    let (code, j) = run("rectifier", deck, &p);
    let l = j["tests"].as_array().unwrap();
    assert_eq!(code, 7, "{j}");
    assert_eq!(
        (&l[0]["word"], &l[1]["word"]),
        (&"FAIL".into(), &"PASS".into()),
        "{j}"
    );
    assert!(
        l[0]["rows"][0]["criterion"]
            .as_str()
            .unwrap()
            .starts_with("harmonic ")
    );
}

const LOAD: &str = "* t\nV1 l n SINE(0 325.269 50)\nRg n 0 1meg\nR2 l n 10k\nR1 l a 44.34\nS1 a n c 0 SW\nVc c 0 PULSE(1 0 0.2 1u 1u 1 2)\n.model SW SW(Ron=1m Roff=1meg Vt=0.5 Vh=0)\n.tran 400m\n.end\n";
const FLICKER: &str = "[test.f]\ntype = \"flicker\"\nnominal = 230\nstates = { on = [\"40m\", \"200m\"], off = [\"300m\", \"400m\"] }\nsequence = [[\"on\", 1.53846], [\"off\", 1.53846]]\n";

/// A resistor behind 0.4 + j 0.25 ohm that switches 39 times a minute: 0.895 % is Pst = 1.
#[test]
fn a_load_that_switches() {
    let p = plan(&format!("{FLICKER}[variant.small]\nR1 = \"90\"\n"));
    let (code, j) = run("flicker", LOAD, &p);
    let l = j["tests"].as_array().unwrap();
    let t = &l[0];
    let drop = 100.0 * (1.0 - 44.34 / sqrt(44.74 * 44.74 + 0.0625));
    near(value(row(t, "dc"), "reading"), drop, 0.004, "dc");
    near(value(row(t, "dmax"), "reading"), drop, 0.01, "dmax");
    near(value(row(t, "Pst"), "reading"), 1.0, 0.03, "Pst");
    // every ten minutes are the same
    let pst = value(row(t, "Pst"), "reading");
    near(value(row(t, "Plt"), "reading"), pst, 0.01, "Plt");
    assert_eq!(row(t, "Plt")["word"], "FAIL", "{t}");
    assert_eq!((code, l[1]["word"].as_str()), (7, Some("PASS")), "{j}");
    assert!(!t["notes"].to_string().contains("UNCONFIRMED"), "{t}");
}

/// What the run does not show gives no value.
#[test]
fn states_that_are_not_there() {
    for (from, to, why) in [
        (
            "[\"300m\", \"400m\"]",
            "[\"300m\", \"500m\"]",
            "the run at 0.4 s",
        ),
        (
            "[\"300m\", \"400m\"]",
            "[\"300m\", \"400m\"]\n#",
            "nominal is 120",
        ),
        (
            "[\"40m\", \"200m\"]",
            "[\"130m\", \"210m\"]",
            "still changes by",
        ),
    ] {
        let mut p = plan(FLICKER);
        if to.ends_with('#') {
            p = p.replace("nominal = 230", "nominal = 120");
        } else {
            p = p.replace(from, to);
        }
        let (code, j) = run("states", LOAD, &p);
        let t = &j["tests"][0];
        assert_eq!((code, t["word"].as_str()), (8, Some("INCOMPLETE")), "{j}");
        assert!(t["reason"].as_str().unwrap().contains(why), "{why}: {t}");
    }
}

/// 50 MHz over 1 pF to the plane into the matched cable.
#[test]
fn power_of_a_cable() {
    let deck = "* t\nV1 l n SINE(0 325.269 50)\nR1 l n 1k\nVn y n SINE(0 1.41421356 50meg)\nRn y x 50\nCn x n 1f\nRg n 0 1meg\n.tran 1u\n.end\n";
    let deck = &deck.replace("SINE(0 325.269 50)", "24");
    let p = "deck = \"b.cir\"\n[board]\nplane = { C = \"1p\" }\nstrays = { x = \"1p\" }\n[port.dc]\nwires = [\"l\"]\nreturn = \"n\"\noutside = [\"V1\"]\ncable = { height = 0.8, radius = \"5m\" }\n[test.p]\ntype = \"disturbance-power\"\nlimits = \"cispr14-1-power\"\nperiod = \"20n\"\nrows = 20\n[variant.quiet]\nCn = \"100n\"\n";
    let (code, j) = run("power", deck, p);
    let l = j["tests"].as_array().unwrap();
    let z = 60.0 * log(160.0 + sqrt(160.0 * 160.0 - 1.0));
    // 1 pF, 50 ohm and the cable in series
    let w = 2.0 * std::f64::consts::PI * 50e6 * 1e-12;
    let v = w * z / sqrt(1.0 + w * w * (z + 50.0) * (z + 50.0));
    let r = &l[0]["rows"][0];
    near(
        value(r, "reading"),
        10.0 * log10(v * v / z * 1e12),
        0.12,
        "power",
    );
    assert_eq!((code, r["unit"].as_str()), (7, Some("dBpW")), "{j}");
    assert_eq!(l[0]["verdict"], "coupling");
    assert_eq!(l[1]["word"], "PASS", "{j}");
    assert!(at(r, "frequency").ends_with("MHz"), "{r}");
    // the harmonic itself; beside it there is only what the run leaves as noise: a pure tone has no
    // other lines (fading the ends of the window gave it some of 30 dBpW)
    let beside = |r: &Json| at(r, "no harmonic of").to_string();
    let rows = l[0]["rows"].as_array().unwrap();
    assert_eq!(beside(r), "", "{r}");
    let noise: Vec<f64> = (rows.iter().filter(|r| beside(r) == "50 MHz"))
        .map(|r| value(r, "reading"))
        .collect();
    assert!(!noise.is_empty() && noise.iter().all(|x| *x < 0.0), "{j}");
}

#[test]
fn problems_are_named() {
    let d = Dir::new("mbad", LOAD, "");
    let h = "[test.h]\ntype = \"harmonics\"\nclass = \"A\"\n";
    let f = FLICKER;
    let c = "[board]\nplane = { C = \"1p\" }\n[test.p]\ntype = \"disturbance-power\"\nlimits = \"cispr14-1-power\"\nearth = \"none\"\n";
    for (test, from, to, want) in [
        (h, "class = \"A\"\n", "", "class is missing"),
        (h, "\"A\"", "\"E\"", "need A, B, C or D"),
        (
            h,
            "\"A\"",
            "\"A\"\npower = -1",
            "power: need a number above 0",
        ),
        (f, "nominal = 230\n", "", "nominal is missing"),
        (f, "[\"off\", 1", "[\"of\", 1", "no state of in states"),
        (
            f,
            "\"300m\", \"400m\"",
            "\"390m\", \"400m\"",
            "three mains periods",
        ),
        (
            f,
            "nominal",
            "switching = \"often\"\nnominal",
            "switching: need",
        ),
        (c, "", "", "cable is missing"),
        (c, "cispr14-1-power", "cispr32b", "is not for this test"),
    ] {
        let text = plan(&test.replacen(from, to, 1));
        std::fs::write(d.0.join("a.toml"), text).unwrap();
        let (code, _, err) = d.emc("--list");
        assert!(code == 2 && err.contains(want), "{want}: {code} {err}");
    }
    for (test, want) in [
        (h, "harmonics are read at a mains port"),
        (f, "flicker is read"),
    ] {
        std::fs::write(d.0.join("a.toml"), plan(test).replace("mains = 50\n", "")).unwrap();
        let (code, _, err) = d.emc("--list");
        assert!(code == 2 && err.contains(want), "{want}: {code} {err}");
    }
}

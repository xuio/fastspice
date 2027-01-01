//! Curves of the user in `radiated-emission`: 1 mA rms of 50 MHz (60 dBuA) through R1 = 50 ohm, and
//! the field of a short electric dipole in free space, worked out here from its formula. Every way to
//! write the same curve has to give the same reading. The limits are invented.

use fs_libm::{hypot, log10, pow, sin, sqrt};
use serde_json::Value as Json;
use std::f64::consts::PI;

#[allow(dead_code)] // the numbers of emission tests
mod emc_dir;
use emc_dir::{Dir, near};

const DECK: &str =
    "* t\nI1 0 a SINE(0 1.41421356m 50meg)\nR1 a 0 50\nL1 a b 1\nR2 b 0 1meg\n.tran 1u\n.end\n";

fn plan(curves: &str) -> String {
    format!(
        "deck = \"b.cir\"\n[test.f]\ntype = \"radiated-emission\"\ndistance = 3\nto = \"200meg\"\n\
         limits = [\"unit dBuV/m\", \"distance 3\", \"quasi-peak 30meg 200meg 60\"]\n\
         period = \"20n\"\ncurves = [{curves}]\n"
    )
}

fn db(x: f64) -> f64 {
    20.0 * log10(x)
}

/// Field (V/m) at 3 m beside a dipole of 1 cm with 1 A: eta k l / (4 pi r) |1 + 1/(j k r) - 1/(k r)^2|.
fn dipole(f: f64) -> f64 {
    let k = 2.0 * PI * f / 299_792_458.0;
    let x = 1.0 / (k * 3.0);
    376.730_313_668 * k * 0.01 / (4.0 * PI * 3.0) * hypot(1.0 - x * x, x)
}

/// 30 MHz to 1 GHz in steps of 4 %.
fn grid() -> Vec<f64> {
    let mut f = vec![30e6];
    while f[f.len() - 1] < 960e6 {
        f.push(f[f.len() - 1] * 1.04);
    }
    f.push(1e9);
    f
}

fn file(title: &str, y: impl Fn(f64) -> f64) -> String {
    let mut s = format!("Frequency [MHz];{title}\n");
    for f in grid() {
        s += &format!("{:?};{:?}\n", f / 1e6, y(f));
    }
    s
}

/// The port of the solver: 20 ohm and 30 nH, seen from 50 ohm. Reflection and the size of the
/// impedance beside 50 ohm.
fn port(f: f64) -> ((f64, f64), f64) {
    let (r, x) = (20.0, 2.0 * PI * f * 30e-9);
    let n = (r + 50.0) * (r + 50.0) + x * x;
    (((r * r - 2500.0 + x * x) / n, 100.0 * x / n), sqrt(n))
}

fn s1p() -> String {
    let mut s = String::from("# MHz S RI R 50\n");
    for f in grid() {
        let (g, _) = port(f);
        s += &format!("{:?} {:?} {:?}\n", f / 1e6, g.0, g.1);
    }
    s
}

/// Exit code and report with these files beside the plan.
fn go(name: &str, curves: &str, files: &[(&str, String)]) -> (i32, Json) {
    let d = Dir::new(name, DECK, &plan(curves));
    for (n, text) in files {
        std::fs::write(d.0.join(n), text).unwrap();
    }
    let (code, j) = d.json();
    let text = j.to_string();
    assert!(
        !text.contains("\"PASS\""),
        "an estimate has no verdict: {text}"
    );
    (code, j)
}

/// The quasi-peak reading of 50 MHz of the line whose name has `line` in it.
fn reading(j: &Json, line: &str) -> f64 {
    let rows = j["tests"][0]["rows"]
        .as_array()
        .unwrap_or_else(|| panic!("{j}"));
    let r = rows.iter().find(|r| {
        r["criterion"] == "quasi-peak" && r["reading"].is_number() && r.to_string().contains(line)
    });
    r.unwrap_or_else(|| panic!("{line}: {j}"))["reading"]
        .as_f64()
        .unwrap()
}

#[test]
fn the_same_field_in_every_form() {
    let want = 60.0 + db(dipole(50e6));
    // the wave of 1 W into 50 ohm, and the current in the port: 2 V+ / |Z + 50|
    let amps = |f: f64, wave: f64| 2.0 * wave / port(f).1;
    let peak = sqrt(2.0 * 50.0);
    let files = [
        ("a.csv", file("E [V/m]", dipole)),
        (
            "b.csv",
            file("E [dBuV/m]", |f| db(dipole(f) * 0.02) + 120.0),
        ),
        // r x E in mV, for 1 V over the 50 ohm; the phase in the last column is read past
        (
            "c.csv",
            file("rE;phase [deg]", |f| 3.0 * dipole(f) / 50.0 * 1e3)
                .replace('\n', ";12\n")
                .replacen(";12", "", 1),
        ),
        ("d.csv", file("Gain [dB(ohm/m)]", |f| db(dipole(f)))),
        ("e.csv", file("E [V/m]", |f| dipole(f) * amps(f, peak))),
        (
            "f.csv",
            file("E [V/m]", |f| dipole(f) * amps(f, peak) / sqrt(2.0)),
        ),
        ("g.csv", file("E [V/m]", |f| dipole(f) * amps(f, 1.0))),
        // the voltage at the port is the current times |20 ohm + j x|
        (
            "h.csv",
            file("E [V/m]", |f| {
                dipole(f) / 50.0 * amps(f, 1.0) * hypot(20.0, 2.0 * PI * f * 30e-9)
            }),
        ),
        ("p.s1p", s1p()),
    ];
    let i = "per = \"I(R1)\"";
    let v = "per = \"V(a,0)\"";
    let s = "s1p = \"p.s1p\"";
    let curves = [
        format!("{{ name = \"a\", {i}, file = \"a.csv\", excited = \"1 A\", accuracy = 4 }}"),
        format!("{{ name = \"b\", {i}, file = \"b.csv\", excited = \"20m A\" }}"),
        format!("{{ name = \"c\", {v}, file = \"c.csv\", excited = \"1 V\", unit = \"mV\" }}"),
        format!("{{ name = \"d\", {i}, file = \"d.csv\", unit = \"dB(ohm/m)\" }}"),
        format!(
            "{{ name = \"e\", {i}, file = \"e.csv\", {s}, excited = {{ power = \"1 W\", field = \"peak\" }} }}"
        ),
        format!(
            "{{ name = \"f\", {i}, file = \"f.csv\", {s}, excited = {{ power = \"1 W\", field = \"rms\" }} }}"
        ),
        format!("{{ name = \"g\", {i}, file = \"g.csv\", {s}, excited = {{ wave = \"1 V\" }} }}"),
        format!("{{ name = \"h\", {v}, file = \"h.csv\", {s}, excited = {{ wave = \"1 V\" }} }}"),
    ];
    for (c, n) in curves.iter().zip(["a", "b", "c", "d", "e", "f", "g", "h"]) {
        let (_, j) = go("curveforms", c, &files);
        near(reading(&j, "quasi-peak"), want, 0.05, n);
        let notes = j["tests"][0]["notes"].to_string();
        assert!(
            notes.contains("the highest field at 3 m over height, direction and polarisation"),
            "{notes}"
        );
        assert_eq!(notes.contains("+-4 dB"), n == "a", "{notes}");
    }
}

#[test]
fn the_largest_sum() {
    let files = [
        ("a.csv", file("E [V/m]", dipole)),
        ("b.csv", file("E [V/m]", |f| 0.5 * dipole(f))),
    ];
    let c = "{ name = \"one\", per = \"I(R1)\", file = \"a.csv\", excited = \"1 A\" }, \
             { name = \"two\", per = \"I(R1)\", file = \"b.csv\", excited = \"1 A\" }";
    let (_, j) = go("curvesum", c, &files);
    let one = 60.0 + db(dipole(50e6));
    near(reading(&j, "curve one"), one, 0.05, "one");
    near(reading(&j, "curve two"), one - db(2.0), 0.05, "two");
    near(
        reading(&j, "largest possible sum"),
        one + db(1.5),
        0.05,
        "sum",
    );
}

#[test]
fn a_hole_is_open() {
    let text = file("E [V/m]", dipole);
    let inside = |l: &&str| {
        let f: f64 = l.split(';').next().unwrap().parse().unwrap_or(0.0);
        !(60.0..160.0).contains(&f)
    };
    let text: Vec<&str> = text.lines().filter(inside).collect();
    let c = "{ name = \"one\", per = \"I(R1)\", file = \"a.csv\", excited = \"1 A\" }";
    let (_, j) = go("curvehole", c, &[("a.csv", text.join("\n") + "\n")]);
    let s = j.to_string();
    assert!(
        s.contains("curve one, accuracy not known has no value there"),
        "{s}"
    );
    near(
        reading(&j, "50"),
        60.0 + db(dipole(50e6)),
        0.05,
        "beside the hole",
    );
}

/// A made-up current, lines every 2 MHz, and the field that the dipole makes of it, both with noise:
/// the curve comes back within the 0.5 dB of the guide.
#[test]
fn two_scans() {
    let line = |f: f64| (f / 2e6 - (f / 2e6).round()).abs() < 1e-6;
    let level = |f: f64| 52.0 + 8.0 * sin(f / 7e6);
    let sum = |a: f64, b: f64| 10.0 * log10(pow(10.0, a / 10.0) + pow(10.0, b / 10.0));
    let scan = |title: &str, y: &dyn Fn(f64) -> f64| {
        let mut s = format!("Detector;Peak\nFrequency [MHz];Level [{title}]\n");
        for i in 0..=1800 {
            let f = 30e6 + 100e3 * f64::from(i);
            s += &format!("{:.1};{:?}\n", f / 1e6, y(f));
        }
        s
    };
    let current = |f: f64| if line(f) { level(f) } else { -20.0 };
    let field = |f: f64| current(f) + db(dipole(f));
    let files = [
        ("i.csv", scan("dBuA", &|f| sum(current(f), 30.0))),
        ("e.csv", scan("dBuV/m", &|f| sum(field(f), 10.0))),
        ("i0.csv", scan("dBuA", &|_| 30.0)),
        ("e0.csv", scan("dBuV/m", &|_| 10.0)),
    ];
    let want = 60.0 + db(dipole(50e6));
    for noise in [["", ""], [", noise = \"e0.csv\"", ", noise = \"i0.csv\""]] {
        let c = format!(
            "{{ name = \"cable\", per = \"I(R1)\", field = {{ file = \"e.csv\"{} }}, current = {{ file = \"i.csv\"{} }} }}",
            noise[0], noise[1]
        );
        let (_, j) = go("curvescans", &c, &files);
        near(reading(&j, "quasi-peak"), want, 0.5, "two scans");
        let rows = j["tests"][0]["rows"].to_string();
        assert!(!rows.contains("INCOMPLETE"), "{rows}");
    }
    // another detector is another thing
    let mut other = files.clone();
    other[0].1 = other[0].1.replace("Peak", "Average");
    let c = "{ name = \"cable\", per = \"I(R1)\", field = { file = \"e.csv\" }, current = { file = \"i.csv\" } }";
    let d = Dir::new("curvescans", DECK, &plan(c));
    for (n, text) in &other {
        std::fs::write(d.0.join(n), text).unwrap();
    }
    let (code, _, err) = d.emc("--list");
    assert!(code == 2 && err.contains("same detector"), "{code} {err}");
}

#[test]
fn what_the_files_do_not_say_is_asked_for() {
    let start = "name = \"x\", file = \"a.csv\"";
    for (curve, want) in [
        (
            format!("{{ {start}, per = \"I(R1)\" }}"),
            "excited: say what",
        ),
        (format!("{{ {start}, excited = \"1 A\" }}"), "per: need"),
        (
            format!("{{ {start}, per = \"I(R1)\", excited = \"1 V\" }}"),
            "excited: say what",
        ),
        (
            format!(
                "{{ {start}, per = \"I(R1)\", excited = {{ power = \"1 W\", field = \"peak\" }} }}"
            ),
            "s1p = ",
        ),
        (
            format!(
                "{{ {start}, per = \"I(R1)\", excited = {{ power = \"1 W\" }}, s1p = \"p.s1p\" }}"
            ),
            "field = ",
        ),
        (
            format!("{{ {start}, per = \"I(R1)\", excited = \"1 A\", distance = 10 }}"),
            "no curve is converted",
        ),
        (
            "{ name = \"x\", file = \"n.csv\", per = \"I(R1)\", excited = \"1 A\" }".into(),
            "unit = \"V/m\"",
        ),
        (
            format!("{{ {start}, per = \"I(R1)\", excited = \"1 A\", unit = \"dBuV\" }}"),
            "is not known",
        ),
        (
            format!("{{ {start}, per = \"I(R1)\", driven = \"1 A\" }}"),
            "number 1: ",
        ),
        (
            "{ name = \"x\", per = \"I(R1)\", excited = \"1 A\" }".into(),
            "need curves = ",
        ),
        (
            "{ name = \"x\", file = \"none.csv\", per = \"I(R1)\", excited = \"1 A\" }".into(),
            "none.csv",
        ),
    ] {
        let d = Dir::new("curveask", DECK, &plan(&curve));
        std::fs::write(d.0.join("a.csv"), file("E [V/m]", dipole)).unwrap();
        std::fs::write(d.0.join("n.csv"), file("E", dipole)).unwrap();
        std::fs::write(d.0.join("p.s1p"), s1p()).unwrap();
        let (code, out, err) = d.emc("--list");
        assert!(
            code == 2 && err.contains(want),
            "{curve}: {code} {out}{err}"
        );
    }
    // one part, one source
    let c = "{ name = \"x\", file = \"a.csv\", per = \"I(L1)\", excited = \"1 A\" }";
    let both = plan(c) + "loops = [{ part = \"L1\", area = 1e-4 }]\n";
    let d = Dir::new("curveask", DECK, &both);
    std::fs::write(d.0.join("a.csv"), file("E [V/m]", dipole)).unwrap();
    let (code, _, err) = d.emc("--list");
    assert!(code == 2 && err.contains("L1 drives a curve too"), "{err}");
}

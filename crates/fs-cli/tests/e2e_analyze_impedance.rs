//! `fastspice analyze impedance` end to end: closed forms, the same capacitor as R-L-C and as a
//! series and a shunt-through file, targets, peaks between the points, and the messages.

#![allow(clippy::disallowed_methods)] // closed forms in std f64 (test only)

mod common;
use fs_spec::OutputTimeout as _;
use serde_json::Value;
use std::path::PathBuf;
use std::process::Command;

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("fs-e2e-imp-{name}-{}", common::tmp_tag()));
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }
    fn file(&self, name: &str, text: &str) {
        std::fs::write(self.0.join(name), text).unwrap();
    }
    fn exec(&self, args: &[&str]) -> (i32, String, String) {
        let out = Command::new(fs_spec::bin_exe!("fastspice"))
            .args(args)
            .current_dir(&self.0)
            .output_timeout()
            .expect("spawn fastspice");
        (
            out.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    }
    /// Runs `analyze impedance ARGS` (split at blanks).
    fn run(&self, args: &str) -> (i32, String, String) {
        let mut v = vec!["analyze", "impedance"];
        v.extend(args.split_whitespace());
        self.exec(&v)
    }
    fn json(&self, args: &str) -> Value {
        let (code, out, err) = self.run(&format!("{args} --json"));
        assert_eq!(code, 0, "{args}: {err}");
        serde_json::from_str(&out).unwrap()
    }
    /// Simulates `deck` (check mode too when it has a file as an element); its stderr and log.
    fn sim(&self, name: &str, deck: &str, more: &[&str]) -> String {
        self.file(name, deck);
        let mut v = vec!["-b", name];
        v.extend(more);
        let (code, _, err) = self.exec(&v);
        assert_eq!(code, 0, "{err}\n{deck}");
        let log = std::fs::read(self.0.join(name).with_extension("log")).unwrap();
        err + &fs_out::log::decode_log(&log)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn imp(j: &Value, run: usize, k: usize) -> &Value {
    &j["runs"][run]["impedances"][k]
}
fn list(v: &Value) -> Vec<f64> {
    (v.as_array().unwrap().iter())
        .map(|x| x.as_f64().unwrap_or(f64::NAN))
        .collect()
}
#[track_caller]
fn near(a: f64, b: f64, rel: f64) {
    assert!((a - b).abs() <= rel * b.abs(), "{a} != {b}");
}
fn num(v: &Value) -> f64 {
    v.as_f64().unwrap_or_else(|| panic!("{v}"))
}

const TAU: f64 = std::f64::consts::TAU;

/// |Z| of R-L-C branches in parallel.
fn z(f: f64, parts: &[(f64, f64, f64)]) -> f64 {
    let w = TAU * f;
    let (mut g, mut b) = (0.0, 0.0);
    for (r, l, c) in parts {
        let x = w * l - 1.0 / (w * c);
        g += r / (r * r + x * x);
        b -= x / (r * r + x * x);
    }
    1.0 / g.hypot(b)
}
const TWO: [(f64, f64, f64); 2] = [(2e-3, 5e-9, 100e-6), (5e-3, 0.5e-9, 100e-9)];
// separate parts: LTspice gives a C with Lser= a parallel capacitance of its own
const CAPS: &str = "C1 vdd a1 100u\nL1 a1 b1 5n Rser=0\nR1 b1 0 2m\nC2 vdd a2 100n\nL2 a2 b2 0.5n Rser=0\nR2 b2 0 5m\n";

/// Frequency and height of the highest value between a and b.
fn top(a: f64, b: f64, parts: &[(f64, f64, f64)]) -> (f64, f64) {
    (0..=200_000)
        .map(|k| a * (b / a).powf(f64::from(k) / 2e5))
        .map(|f| (f, z(f, parts)))
        .fold((0.0, 0.0), |p, q| if q.1 > p.1 { q } else { p })
}

/// A run with a current source and one with a port: the closed form, peak, band and exit codes.
#[test]
fn two_capacitors_against_a_target() {
    let d = Dir::new("two");
    let sweep = ".ac dec 200 100k 100meg\n.end\n";
    d.sim(
        "i.cir",
        &format!("* i\nI1 0 vdd AC 1\n{CAPS}{sweep}"),
        &["--raw-double"],
    );
    d.sim(
        "r.cir",
        &format!("* r\nI1 vdd 0 AC 2\n{CAPS}{sweep}"),
        &["--raw-double"],
    );
    d.sim(
        "p.cir",
        &format!("* p\nV1 vdd 0 AC 1 Rser=50\n{CAPS}.net V1\n{sweep}"),
        &["--raw-double"],
    );
    let t = "--target 100k:60m,100meg:60m";
    let j = d.json(&format!("i.raw V(vdd)/I(I1) {t}"));
    let a = imp(&j, 0, 0);
    let f = list(&a["data"]["f_hz"]);
    for (f, m) in f.iter().zip(list(&a["data"]["ohm"])) {
        near(m, z(*f, &TWO), 1e-9);
    }
    let (fp, zp) = top(3e6, 20e6, &TWO);
    let p = &a["peaks"][0];
    near(num(&p["f"]), fp, 1e-3);
    near(num(&p["ohm"]), zp, 1e-3);
    near(num(&p["q"]), (5.5e-9f64 / 100e-9).sqrt() / 7e-3, 0.05);
    assert_eq!(a["verdict"], "fail");
    let band = (a["above"].as_array().unwrap().iter())
        .find(|b| num(&b["from"]) < fp && num(&b["to"]) > fp)
        .unwrap();
    for e in ["from", "to"] {
        near(z(num(&band[e]), &TWO), 60e-3, 1e-3);
    }
    // the margin is that of the peak, whose top the points miss by up to 5 %
    near(num(&a["margin"]["factor"]), 60e-3 / zp, 1e-3);
    near(num(&p["margin_db"]), 20.0 * (60e-3 / zp).log10(), 1e-3);
    assert_eq!(j["summary"]["all_ok"], false);

    // the other direction of the source, and the port of .net: the same numbers
    let r = d.json(&format!("r.raw V(vdd)/I(I1) {t}"));
    assert!(
        r["runs"][0]["notices"][0]
            .as_str()
            .unwrap()
            .contains("reversed")
    );
    let n = d.json(&format!("p.raw {t}"));
    assert_eq!(imp(&n, 0, 0)["name"], "Z11");
    for x in [&r, &n] {
        for (a, b) in list(&imp(x, 0, 0)["data"]["ohm"])
            .iter()
            .zip(list(&a["data"]["ohm"]))
        {
            near(*a, b, 1e-7);
        }
        near(num(&imp(x, 0, 0)["peaks"][0]["ohm"]), num(&p["ohm"]), 1e-6);
    }
    // the deck itself is simulated first; text, CSV and exit codes
    let (code, out, err) = d.run(&format!("i.cir V(vdd) {t} --fail"));
    assert_eq!(code, 9, "{err}");
    assert!(
        out.starts_with("V(vdd): FAIL\n") && out.contains("above the target: "),
        "{out}"
    );
    assert!(err.contains("source of 1 A"), "{err}");
    let (code, out, _) =
        d.run("p.raw --target vdd=1,ripple=90%,step=0.1 --from 1meg --to 20meg --fail");
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains("Z11: PASS")
            && out.contains("vdd x ripple / step = 1 V x 90 % / 0.1 A = 9 ohm, 1 MHz to 20 MHz"),
        "{out}"
    );
    let (_, out, _) = d.run(&format!("i.raw V(vdd)/I(I1) {t} --csv"));
    let mut l = out.lines();
    assert_eq!(
        l.next().unwrap(),
        "f_hz,V(vdd)/I(I1)_ohm,V(vdd)/I(I1)_deg,V(vdd)/I(I1)_target_ohm,V(vdd)/I(I1)_margin_db"
    );
    assert_eq!(l.count(), f.len());
}

/// Few points: the peak lies between two of them and the run must not pass; with more it fails.
#[test]
fn a_peak_between_two_points_is_not_passed() {
    let d = Dir::new("sparse");
    let deck = |n: u32| {
        format!(
            "* s\n.step param k list 1 2\nI1 0 vdd AC 1\n{CAPS}Rk vdd 0 {{1k*k}}\n.ac dec {n} 300k 100meg\n.end\n"
        )
    };
    d.sim("s.cir", &deck(8), &[]);
    let args = "V(vdd)/I(I1) --target 1meg:3,30meg:3";
    let j = d.json(&format!("s.raw {args}"));
    let (fp, zp) = top(3e6, 20e6, &TWO);
    assert!(zp > 3.0);
    for run in 0..2 {
        let a = imp(&j, run, 0);
        assert!(
            list(&a["data"]["ohm"])
                .iter()
                .zip(list(&a["data"]["f_hz"]))
                .all(|(z, f)| *z < 3.0 || !(1e6..=30e6).contains(&f))
        );
        assert_eq!(a["verdict"], "undecided");
        assert!(a["above"].as_array().unwrap().is_empty());
        near(num(&a["peaks"][0]["f"]), fp, 0.01);
        near(num(&a["peaks"][0]["ohm"]), zp, 0.1);
        assert!(a["open"][0].as_str().unwrap().contains("points per decade"));
    }
    let (code, out, _) = d.run(&format!("s.raw {args} --fail"));
    assert_eq!(code, 9);
    assert!(
        out.contains("UNDECIDED") && out.contains("(estimated, between two points)"),
        "{out}"
    );
    d.sim("s.cir", &deck(600), &[]);
    let j = d.json(&format!("s.raw {args} --steps 2"));
    assert_eq!(imp(&j, 0, 0)["verdict"], "fail");
    assert_eq!(j["runs"][0]["step"], 2);
}

/// An estimated peak passes only clearly below the target, and the margin is its own; a
/// fine sweep that shows the peak passes close to it.
#[test]
fn an_estimated_peak_near_the_target_stays_open() {
    let d = Dir::new("near");
    let deck = |n: u32| format!("* n\nI1 0 vdd AC 1\n{CAPS}.ac dec {n} 300k 100meg\n.end\n");
    d.sim("c.cir", &deck(8), &["--raw-double"]);
    d.sim("f.cir", &deck(2000), &["--raw-double"]);
    let at = |raw: &str, t: f64| {
        let j = d.json(&format!("{raw} V(vdd)/I(I1) --target 1meg:{t},30meg:{t}"));
        imp(&j, 0, 0).clone()
    };
    let (_, zp) = top(3e6, 20e6, &TWO);
    let a = at("c.raw", 5.0 * zp);
    assert_eq!(a["verdict"], "pass");
    let (m, p) = (&a["margin"], &a["peaks"][0]);
    let est = num(&p["ohm"]);
    near(est, zp, 0.02);
    assert_eq!(m["between_points"], true);
    assert_eq!((&m["f"], &m["ohm"]), (&p["f"], &p["ohm"]));
    let point = p["point"].as_array().map_or(0.0, |q| num(&q[1]));
    let unsure = 0.1 * (est - point);
    assert!(unsure > 0.03 * est, "{p}");
    let near_it = at("c.raw", est + 0.9 * unsure);
    assert_eq!(near_it["verdict"], "undecided");
    let why = near_it["open"][0].as_str().unwrap();
    assert!(why.contains("too close to the target"), "{why}");
    assert_eq!(at("c.raw", est + 1.1 * unsure)["verdict"], "pass");
    let (_, out, _) = d.run(&format!("c.raw V(vdd)/I(I1) --target {}", 5.0 * zp));
    let line = out.lines().find(|l| l.contains("smallest margin")).unwrap();
    assert!(line.ends_with("(estimated, between two points)"), "{line}");
    // enough points: right up to the peak
    assert_eq!(at("f.raw", 1.002 * zp)["verdict"], "pass");
    assert_eq!(at("f.raw", 0.998 * zp)["verdict"], "fail");
}

/// The files of one capacitor, measured in series and from the line to ground.
fn capacitor_files(d: &Dir) {
    let cap = |a: &str, b: &str| format!("C1 {a} x 1u\nL1 x y 0.4n Rser=0\nR1 y {b} 5m");
    let deck = |c: &str| {
        format!(
            "* file\nV1 a 0 AC 1 Rser=50\n{c}\nV2 b 0 Rser=50\n.net V1 V2\n.ac dec 40 10k 1g\n.end\n"
        )
    };
    d.sim("ser.cir", &deck(&cap("a", "b")), &["--snp"]);
    d.sim(
        "shu.cir",
        &deck(&format!("Rj a b 1n\n{}", cap("a", "0"))),
        &["--snp"],
    );
    for f in ["ser.s2p", "shu.s2p"] {
        common::drop_zero_hz(&d.0.join(f));
    }
}

#[test]
fn capacitor_as_values_and_as_files() {
    let d = Dir::new("cap");
    capacitor_files(&d);
    let one = [(5e-3, 0.4e-9, 1e-6)];
    // straight from the file
    for (file, how) in [("ser.s2p", "series"), ("shu.s2p", "shunt")] {
        let j = d.json(&format!("{file} {how}"));
        let a = &imp(&j, 0, 0)["data"];
        for (f, m) in list(&a["f_hz"]).iter().zip(list(&a["ohm"])) {
            near(m, z(*f, &one), 1e-4);
        }
        // the wrong word, and the ports instead of the part: said
        let other = if how == "series" { "shunt" } else { "series" };
        let (_, _, err) = d.run(&format!("{file} {other}"));
        assert!(
            err.contains(&format!(
                "WARNING: the file looks like a part measured in {how}"
            )),
            "{err}"
        );
        let (_, _, err) = d.run(file);
        assert!(err.contains(&format!("'{how}' is")), "{err}");
    }
    // in a deck, n parts in parallel, beside another capacitor
    let bench = |dut: &str| {
        format!(
            "* b\nI1 0 vdd AC 1\nC9 vdd x9 47u\nL9 x9 y9 3n Rser=0\nR9 y9 0 3m\n{dut}\n.ac dec 30 20k 500meg\n.end\n"
        )
    };
    let mut want = vec![(3e-3, 3e-9, 47e-6)];
    want.extend([one[0]; 3]);
    for (name, dut, fits) in [
        (
            "rlc.cir",
            "C1 vdd x 3u\nL1 x y {0.4n/3} Rser=0\nR1 y 0 {5m/3}",
            true,
        ),
        (
            "ser1.cir",
            ".snp CAP ser.s2p dc=open\nX1 vdd 0 CAP M=3",
            true,
        ),
        (
            "ser2.cir",
            ".snp CAP ser.s2p dc=open\n.param n=3\nX1 0 vdd CAP m={n}",
            true,
        ),
        (
            "shu1.cir",
            ".snp CAP shu.s2p dc=thru\nX1 vdd nc CAP M=3",
            true,
        ),
        (
            "shu3.cir",
            ".snp CAP shu.s2p dc=thru\nX1 vdd n1 CAP\nX2 vdd n2 CAP\nX3 vdd n3 CAP",
            true,
        ),
        (
            "bad1.cir",
            ".snp CAP ser.s2p dc=open\nX1 vdd vdd CAP",
            false,
        ),
        ("bad2.cir", ".snp CAP ser.s2p dc=open\nX1 vdd nc CAP", false),
        ("bad3.cir", ".snp CAP shu.s2p dc=thru\nX1 vdd 0 CAP", false),
    ] {
        d.sim(name, &bench(dut), &["--mode", "check"]);
        let log = d.sim(name, &bench(dut), &["--raw-double"]);
        assert_eq!(
            log.to_lowercase().contains("x1: the file is a part"),
            !fits,
            "{name}: {log}"
        );
        if fits {
            let raw = name.replace(".cir", ".raw");
            let j = d.json(&format!("{raw} V(vdd)/I(I1)"));
            let a = &imp(&j, 0, 0)["data"];
            for (f, m) in list(&a["f_hz"]).iter().zip(list(&a["ohm"])) {
                near(m, z(*f, &want), 3e-3);
            }
        }
    }
}

/// `M=n` is n equal blocks, for the noise too.
#[test]
fn parallel_blocks_have_the_noise_of_n_parts() {
    let d = Dir::new("noise");
    capacitor_files(&d);
    let deck = |dut: &str| {
        format!(
            "* n\nV1 s 0 DC 1 AC 1\nR1 s vdd 0.1\n.snp CAP ser.s2p dc=open\n{dut}\n.noise V(vdd) V1 dec 10 20k 500meg\n.end\n"
        )
    };
    let get = |name: &str, dut: &str| {
        d.sim(name, &deck(dut), &["--mode", "check"]);
        let r = common::try_run_text(
            "impn",
            &deck(dut).replace("ser.s2p", &d.0.join("ser.s2p").display().to_string()),
            &["--raw-double"],
        )
        .unwrap();
        common::real(&r.plots[0], "v(onoise)").to_vec()
    };
    let a = get("m.cir", "X1 vdd 0 CAP M=4");
    let b = get(
        "n.cir",
        "X1 vdd 0 CAP\nX2 vdd 0 CAP\nX3 vdd 0 CAP\nX4 vdd 0 CAP",
    );
    assert!(a.len() > 20);
    for (a, b) in a.iter().zip(&b) {
        near(*a, *b, 1e-9);
    }
}

/// `M=n` in `.tran`: the fitted model of n equal files.
#[test]
fn parallel_blocks_in_a_transient() {
    let d = Dir::new("tran");
    capacitor_files(&d);
    let file = d.0.join("ser.s2p").display().to_string();
    let run = |dut: &str| {
        let deck = format!(
            "* t\nV1 s 0 PWL(0 0 10n 1)\nR1 s vdd 0.5\n.snp CAP {file} dc=open\n{dut}\n.tran 0 3u 0 5n\n.end\n"
        );
        common::try_run_text("impt", &deck, &["--mode", "check"]).unwrap();
        let r = common::try_run_text("impt", &deck, &["--raw-double"]).unwrap();
        let p = &r.plots[0];
        let (t, v) = (common::real(p, "time"), common::real(p, "v(vdd)"));
        // on a common grid
        (1..60)
            .map(|k| f64::from(k) * 50e-9)
            .map(|x| {
                let i = t.partition_point(|t| *t < x).max(1);
                v[i - 1] + (v[i] - v[i - 1]) * (x - t[i - 1]) / (t[i] - t[i - 1])
            })
            .collect::<Vec<f64>>()
    };
    let a = run("X1 vdd 0 CAP M=3");
    let b = run("X1 vdd 0 CAP\nX2 vdd 0 CAP\nX3 vdd 0 CAP");
    for (k, (a, b)) in a.iter().zip(&b).enumerate() {
        assert!((a - b).abs() < 1e-5, "{k}: {a} {b}");
        // R (C1 M) after the first instants: 0.5 ohm x 3 uF
        let t = f64::from(k as u32 + 1) * 50e-9 - 5e-9;
        assert!((a - (1.0 - (-t / 1.505e-6).exp())).abs() < 0.03, "{k}: {a}");
    }
}

/// Two supply pins with their own targets, and the transfer impedance.
#[test]
fn several_ports_and_ranges() {
    let d = Dir::new("ports");
    d.sim(
        "n.cir",
        "* n\nV1 a 0 AC 1 Rser=1\nV2 b 0 Rser=1\nR1 a m 10m\nR2 b m 20m\nR3 m 0 5m\n.net V1 V2\n.ac dec 10 1k 1meg\n.end\n",
        &["--raw-double"],
    );
    let j = d.json(
        "n.raw Z11 Z22 z21 --target 16m --target Z22=1k:30m,1meg:20m --target Z21=1k:6m,10meg:6m",
    );
    let of = |k: usize| imp(&j, 0, k);
    for (k, want, verdict) in [
        (0, 15e-3, "pass"),
        (1, 25e-3, "fail"),
        (2, 5e-3, "undecided"),
    ] {
        near(list(&of(k)["data"]["ohm"])[3], want, 1e-9);
        assert_eq!(of(k)["verdict"], verdict);
        near(num(&of(k)["dc"]["ohm"]), want, 1e-9);
    }
    // the line from 30 to 20 mohm falls below 25 mohm where ln(30/25)/ln(30/20) of the way is gone
    let part = (30.0f64 / 25.0).ln() / 1.5f64.ln();
    near(
        num(&of(1)["above"][0]["from"]),
        1e3 * 1e3f64.powf(part),
        1e-9,
    );
    assert!(
        of(2)["open"][0]
            .as_str()
            .unwrap()
            .contains("the data only from 1 kHz to 1 MHz")
    );
    near(
        num(&of(0)["margin"]["db"]),
        20.0 * (16.0f64 / 15.0).log10(),
        1e-9,
    );
    for (args, code, says) in [
        ("n.raw Z33 --target 1", 2, "has 2 port(s)"),
        ("n.raw --target Z21=1", 2, "Z21 is not analysed"),
        ("n.raw V(q)/I(V1)", 2, "no trace V(q)"),
        ("nofile.raw", 4, "nofile.raw"),
        ("n.raw --target 1 --from 2meg --to 3meg --fail", 9, ""),
    ] {
        let (c, _, err) = d.run(args);
        assert_eq!(c, code, "{args}: {err}");
        assert!(err.contains(says), "{args}: {err}");
    }
    d.sim(
        "x.cir",
        "* x\nI1 0 a AC 1\nR1 a 0 1\n.ac dec 10 1k 1meg\n.end\n",
        &[],
    );
    let (c, _, err) = d.run("x.raw");
    assert!(c == 4 && err.contains("V(vdd)/I(I1)"), "{err}");
}

/// The study example: the optimizer meets the target, and the check of its best run agrees.
#[test]
fn capacitors_chosen_by_the_optimizer() {
    let d = Dir::new("opt");
    let from = common::root().join("docs/examples/opt");
    for f in ["pdn.cir", "pdn.toml"] {
        std::fs::copy(from.join(f), d.0.join(f)).unwrap();
    }
    let args = "V(chip)/I(I1) --target 10k:8m,20meg:8m,100meg:40m";
    let j = d.json(&format!("pdn.cir {args}"));
    assert_eq!(imp(&j, 0, 0)["verdict"], "fail", "the start design");
    let (code, out, err) = d.exec(&["opt", "pdn.toml", "--jobs", "2"]);
    assert_eq!(code, 0, "{out}{err}");
    let j = d.json(&format!("pdn.best.raw {args}"));
    let a = imp(&j, 0, 0);
    assert_eq!(a["verdict"], "pass", "{a}");
    assert!(num(&a["margin"]["factor"]) >= 1.0 / 0.9 - 1e-6);
}

#[test]
fn help() {
    let d = Dir::new("help");
    let (code, out, _) = d.run("--help");
    assert!(code == 0 && out.contains("supply network"), "{out}");
}

/// A file with a row at 0 Hz: between it and the first point the impedance is that of the part, not a
/// straight line from the resistance at 0 Hz.
#[test]
fn low_end_of_a_file() {
    let d = Dir::new("low");
    // 1 uF beside 1 kohm, one port
    let mut t = String::from("# HZ S RI R 50\n");
    let s = |g: f64, b: f64| {
        // (1 - 50 Y) / (1 + 50 Y)
        let (g, b) = (50.0 * g, 50.0 * b);
        let q = (1.0 + g) * (1.0 + g) + b * b;
        ((1.0 - g * g - b * b) / q, -2.0 * b / q)
    };
    let w = |f: f64| std::f64::consts::TAU * f * 1e-6;
    for f in std::iter::once(0.0).chain((1..=50).map(|k| 1e5 * f64::from(k))) {
        let (a, b) = s(1e-3, w(f));
        t += &format!("{f} {a:e} {b:e}\n");
    }
    std::fs::write(d.0.join("rc.s1p"), t).unwrap();
    let j = d.json("rc.s1p Z11 --target 10 --from 20k --to 1meg");
    let a = imp(&j, 0, 0);
    let (f, m) = (list(&a["data"]["f_hz"]), list(&a["data"]["ohm"]));
    assert!(f.iter().filter(|f| **f > 0.0 && **f < 1e5).count() == 60);
    for (f, m) in f.iter().zip(&m) {
        near(*m, 1.0 / 1e-3_f64.hypot(w(*f)), 1e-4);
    }
    // 8 ohm at 20 kHz; the straight line from 1 kohm is far above the target
    assert_eq!(a["verdict"], "pass");
}

/// to cases that passed in 1.1.0. Right values: see the unit tests of
/// `fs_sparam::impedance`.
#[test]
fn no_pass_at_steps_shorts_and_gaps() {
    let d = Dir::new("edges");
    d.sim(
        "ten.cir",
        "ten\nI1 0 a AC 1\nR1 a 0 10m\n.ac oct 4 1k 16k\n.end\n",
        &[],
    );
    let (code, out, err) = d.run("ten.raw V(a)/I(I1) --target 1k:5m,1k:20m,16k:20m --json --fail");
    assert_eq!(code, 9, "{err}");
    let j: Value = serde_json::from_str(&out).unwrap();
    let v = imp(&j, 0, 0);
    assert_eq!(v["verdict"], "fail");
    near(num(&v["margin"]["factor"]), 0.5, 1e-9);
    assert_eq!(v["above"][0]["from"], v["above"][0]["to"]);
    // S = (Z - 1)/(Z + 1): 0 and 8 ohm
    d.file(
        "zero.s1p",
        "# Hz S RI R 1\n1 -1 0\n4 0.7777777777777778 0\n",
    );
    let (code, out, _) = d.run("zero.s1p Z11 --target 1:.6,4:9.6 --json --fail");
    assert_eq!(code, 9);
    let j: Value = serde_json::from_str(&out).unwrap();
    let b = &imp(&j, 0, 0)["above"][0];
    near(num(&b["from"]), 1.519_493_85, 1e-8);
    near(num(&b["to"]), 2.924_950_59, 1e-8);
    near(num(&b["worst"]["factor"]), 0.9, 1e-9);
    d.file("open.s1p", "# Hz S RI R 1\n1000 1 0\n2000 0 0\n3000 0 0\n");
    let (code, out, _) = d.run("open.s1p Z11 --target 2 --from 1500 --to 3000 --json --fail");
    assert_eq!(code, 9);
    let j: Value = serde_json::from_str(&out).unwrap();
    let v = imp(&j, 0, 0);
    assert_eq!(v["verdict"], "undecided");
    let why = v["open"][0].as_str().unwrap();
    assert!(
        why.contains("Z is not known from 1.5 kHz to 2 kHz"),
        "{why}"
    );
    let (code, _, _) = d.run("open.s1p Z11 --target 2 --from 2k --to 3k --fail");
    assert_eq!(code, 0);
}

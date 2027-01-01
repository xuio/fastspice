//! `fastspice analyze sparam` end to end: values against closed forms, a differential pair,
//! de-embedding against --embed / --cascade, a file with a noise block, runs (own, stepped, and a
//! raw without the .net line), and a clear message for every wrong input.

#![allow(clippy::disallowed_methods)] // closed forms in std f64 (test only)

mod common;
use fs_spec::OutputTimeout as _;
use serde_json::Value;
use std::path::PathBuf;
use std::process::Command;

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("fs-e2e-sparam-{name}-{}", common::tmp_tag()));
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }
    fn file(&self, name: &str, text: &str) {
        std::fs::write(self.0.join(name), text).unwrap();
    }
    /// Runs `analyze sparam ARGS` (split at blanks) in the directory.
    fn run(&self, args: &str) -> (i32, String, String) {
        let out = Command::new(fs_spec::bin_exe!("fastspice"))
            .args(["analyze", "sparam"])
            .args(args.split_whitespace())
            .current_dir(&self.0)
            .output_timeout()
            .expect("spawn fastspice");
        (
            out.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    }
    fn json(&self, args: &str) -> Value {
        let (code, out, err) = self.run(&format!("{args} --json"));
        assert_eq!(code, 0, "{args}: {err}");
        serde_json::from_str(&out).unwrap()
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Value `k` of a column of the first run.
fn at(j: &Value, col: &str, k: usize) -> f64 {
    let v = &j["runs"][0]["data"][col][k];
    v.as_f64().unwrap_or_else(|| panic!("{col}[{k}] = {v}"))
}

#[track_caller]
fn close(a: f64, b: f64, tol: f64) {
    assert!((a - b).abs() <= tol, "{a} != {b}");
}

fn check<'a>(j: &'a Value, name: &str) -> &'a Value {
    (j["runs"][0]["checks"]["list"].as_array().unwrap().iter())
        .find(|c| c["name"] == name)
        .unwrap_or_else(|| panic!("no check {name}"))
}

/// An amplifier with textbook-like values, a noise block, and a potentially unstable first point.
const LNA: &str = "! amplifier\n# GHZ S MA R 50\n\
1 0.9 -30 6 150 0.1 60 0.8 -20\n2 0.3 -120 3 80 0.05 50 0.4 -60\n\
1 0.8 0.5 40 0.3\n2 1.0 0.4 90 0.2\n";

#[test]
fn quantities_of_an_amplifier() {
    let d = Dir::new("lna");
    d.file("lna.s2p", LNA);
    let j = d.json("lna.s2p --noise-circles 1.5");
    assert_eq!(j["kind"], "sparam");
    close(at(&j, "S21_db", 1), 20.0 * 3f64.log10(), 1e-12);
    close(at(&j, "S21_deg", 1), 80.0, 1e-12);
    close(at(&j, "RL1_db", 1), -20.0 * 0.3f64.log10(), 1e-12);
    close(at(&j, "VSWR2", 1), 1.4 / 0.6, 1e-12);
    // delay from the two phases, at the middle of the frequencies
    close(at(&j, "GD21_s", 0), (150.0 - 80.0) / 360.0 / 1e9, 1e-20);
    close(at(&j, "GD_f_hz", 0), 1.5e9, 0.0);
    assert_eq!(j["runs"][0]["range"]["GD21_s"]["f_max"], 1.5e9);
    assert!(j["runs"][0]["data"]["GD21_s"][1].is_null());
    // K and the maximum gain, written with real parts by hand
    let ph = |a: f64| a.to_radians();
    let (x, y) = (ph(-120.0 - 60.0), ph(80.0 + 50.0));
    let (re, im) = (
        0.12 * x.cos() - 0.15 * y.cos(),
        0.12 * x.sin() - 0.15 * y.sin(),
    );
    let k = (1.0 - 0.09 - 0.16 + re * re + im * im) / 0.3;
    close(at(&j, "K", 1), k, 1e-12);
    close(
        at(&j, "MAG_db", 1),
        10.0 * (60.0 * (k - (k * k - 1.0).sqrt())).log10(),
        1e-11,
    );
    // first point: mu < 1, so no MAG and Gmax = MSG
    assert!(at(&j, "mu1", 0) < 1.0 && j["runs"][0]["data"]["MAG_db"][0].is_null());
    close(at(&j, "Gmax_db", 0), 10.0 * 60f64.log10(), 1e-12);
    // matched source and load: the transducer gain is |S21|^2; the noise figure from the four
    // parameters
    close(at(&j, "GT_db", 1), at(&j, "S21_db", 1), 1e-12);
    let n = &j["runs"][0]["noise"];
    let ratio = |db: f64| 10f64.powf(db / 10.0);
    let g = ph(40.0);
    let o = (1.0 + 0.5 * g.cos()).powi(2) + (0.5 * g.sin()).powi(2);
    let f = ratio(0.8) + 4.0 * 0.3 * 0.25 / o;
    close(n["NF_db"][0].as_f64().unwrap(), 10.0 * f.log10(), 1e-12);
    close(n["Rn_ohm"][0].as_f64().unwrap(), 15.0, 1e-12);
    // with the source at the optimum the noise figure is the minimum; a point on the circle has
    // its value
    let m = d.json("lna.s2p --gs 0.5,40");
    close(
        m["runs"][0]["noise"]["NF_db"][0].as_f64().unwrap(),
        0.8,
        1e-12,
    );
    let c = |s: &str| n[format!("CN1.5dB_{s}")][0].as_f64().unwrap();
    let (re, im) = (c("re") + c("r"), c("im"));
    let (mag, deg) = (re.hypot(im), im.atan2(re).to_degrees());
    let m = d.json(&format!("lna.s2p --gs {mag:?},{deg:?}"));
    close(
        m["runs"][0]["noise"]["NF_db"][0].as_f64().unwrap(),
        1.5,
        1e-9,
    );
    // an amplifier is active: a file must be passive by default, exit 9 only with --fail
    let p = check(&j, "passivity");
    assert_eq!((&p["verdict"], &p["ok"]), (&"fail".into(), &false.into()));
    assert_eq!(d.run("lna.s2p --fail").0, 9);
    assert_eq!(d.run("lna.s2p --fail --require none").0, 0);
    // text: one point with all values, the noise parameters, nearest point named
    let (code, out, err) = d.run("lna.s2p --at 1.9g");
    assert_eq!(code, 0);
    for l in [
        "ports: 1 50, 2 50 ohm",
        "noise parameters: 2 points",
        "unconditionally stable (mu1 > 1) at 1 of 2 points",
        "checks at the points of the data (nothing between them):",
        "FAIL",
        "AT 2e9 Hz:",
        "noise AT 2e9 Hz:",
        "  NFmin_db=1e0",
    ] {
        assert!(out.contains(l), "{l}\n{out}");
    }
    assert!(err.contains("nearest point of the data is 2e9"), "{err}");
    // two points do not decide the causality indicator: neither PASS nor FAIL
    let c = out.lines().find(|l| l.contains("causality=")).unwrap();
    assert!(
        c.contains("not decided") && !c.contains("PASS") && !c.contains("FAIL"),
        "{c}"
    );
    // without noise data it says so
    d.file("pad.s2p", "# HZ S RI R 50\n1 0 0 0.5 0 0.5 0 0 0\n");
    let (_, out, err) = d.run("pad.s2p --noise-circles 1");
    assert!(out.contains("noise parameters: none"), "{out}");
    assert!(err.contains("no noise parameters"), "{err}");
}

#[test]
fn csv_has_every_frequency_once() {
    let d = Dir::new("csv");
    d.file(
        "a.s2p",
        &LNA.replace("2 1.0 0.4 90 0.2", "1.5 1.0 0.4 90 0.2"),
    );
    let (code, out, _) = d.run("a.s2p --csv");
    assert_eq!(code, 0);
    let rows: Vec<Vec<&str>> = out.lines().map(|l| l.split(',').collect()).collect();
    assert!(rows.iter().all(|r| r.len() == rows[0].len()));
    let f: Vec<&str> = rows.iter().map(|r| r[0]).collect();
    assert_eq!(f, ["f_hz", "1000000000.0", "1500000000.0", "2000000000.0"]);
    let col = |n: &str| rows[0].iter().position(|c| *c == n).unwrap();
    assert_eq!(
        (rows[2][col("S11_db")], rows[2][col("NFmin_db")]),
        ("", "1.0")
    );
    assert_eq!(rows[3][col("NFmin_db")], "");
}

/// Two uncoupled lossless 60 ohm lines 1-2 and 3-4, one of them longer: the modes in closed form.
#[test]
fn differential_pair() {
    let d = Dir::new("pair");
    let line = |z: f64, phi: f64, r: f64| {
        // S11, S21 of a line: denominator 2 cos + j (z/r + r/z) sin
        let (a, b) = (z / r, r / z);
        let (c, s) = (2.0 * phi.cos(), (a + b) * phi.sin());
        let m = c * c + s * s;
        let n = (a - b) * phi.sin();
        ((n * s / m, n * c / m), (2.0 * c / m, -2.0 * s / m))
    };
    let mut t = String::from("# HZ S RI R 50\n");
    for k in 1..=40 {
        let phi = 0.05 * k as f64;
        let (p, q) = (line(60.0, phi, 50.0), line(60.0, phi, 50.0));
        t += &format!("{k}");
        for i in 0..4 {
            for j in 0..4 {
                let v = match (i, j) {
                    _ if i / 2 != j / 2 => (0.0, 0.0),
                    _ if i == j => {
                        if i < 2 {
                            p.0
                        } else {
                            q.0
                        }
                    }
                    _ => {
                        if i < 2 {
                            p.1
                        } else {
                            q.1
                        }
                    }
                };
                t += &format!(" {:?} {:?}", v.0, v.1);
            }
            t += "\n";
        }
    }
    d.file("pair.s4p", &t);
    let j = d.json(
        "pair.s4p --mixed 1-3,2-4 --require passivity,reciprocity,symmetry --symmetry 1-2,3-4",
    );
    let z: Vec<f64> = (j["runs"][0]["ports"].as_array().unwrap().iter())
        .map(|p| p["z0"].as_f64().unwrap())
        .collect();
    assert_eq!(z, [100.0, 100.0, 25.0, 25.0]);
    let (r, t) = line(120.0, 0.5, 100.0);
    close(at(&j, "Sdd21_db", 9), 20.0 * t.0.hypot(t.1).log10(), 1e-12);
    close(at(&j, "Sdd21_deg", 9), t.1.atan2(t.0).to_degrees(), 1e-11);
    close(at(&j, "RLd1_db", 9), -20.0 * r.0.hypot(r.1).log10(), 1e-11);
    // equal lines: no mode conversion but rounding (an exact 0 has no dB)
    let conversion = &j["runs"][0]["data"]["Scd21_db"][9];
    assert!(
        conversion.as_f64().is_none_or(|x| x < -300.0),
        "{conversion}"
    );
    assert_eq!(j["summary"]["all_ok"], true);
    // the differential two-port alone, as a version 1 file for 100 ohm
    let (code, _, err) = d.run("pair.s4p --mixed 1-3,2-4 --ports d1,d2 --export diff.s2p --fail");
    assert_eq!((code, err.as_str()), (0, ""));
    let k = d.json("diff.s2p");
    assert_eq!(k["runs"][0]["ports"][0]["z0"], 100.0);
    close(at(&k, "S21_db", 9), at(&j, "Sdd21_db", 9), 0.0);
    // all modes need version 2, and come back with their names
    let (_, _, err) = d.run("pair.s4p --mixed 1-3,2-4 --export modes.s4p");
    assert!(err.contains("version 2"), "{err}");
    let m = d.json("modes.s4p");
    close(at(&m, "Sdd21_db", 9), at(&j, "Sdd21_db", 9), 0.0);
}

#[test]
fn deembedding_undoes_embedding_and_chains() {
    let d = Dir::new("deembed");
    d.file("dut.s2p", LNA);
    d.file(
        "cable.s2p",
        "# GHZ S RI R 60\n1 0.1 0.05 0.6 -0.5 0.6 -0.5 0.02 0.1\n2 0.05 -0.1 -0.2 -0.7 -0.2 -0.7 0.1 0\n",
    );
    let want = d.json("dut.s2p");
    let same = |args: &str| {
        let j = d.json(args);
        for c in ["S11_db", "S21_db", "S12_deg", "S22_db", "Gmax_db"] {
            for k in 0..2 {
                close(at(&j, c, k), at(&want, c, k), 1e-10);
            }
        }
        j
    };
    let (code, _, err) =
        d.run("dut.s2p --embed 1=cable.s2p --cascade cable.s2p:2-1 --renorm 50 --export meas.s2p");
    assert_eq!(code, 0, "{err}");
    assert!(
        err.contains("noise parameters belong to the original"),
        "{err}"
    );
    same("meas.s2p --deembed 1=cable.s2p --deembed 2=cable.s2p:1-2");
    // both cables as one coupled fixture file is the same as two files
    let (code, _, _) = d.run("meas.s2p --deembed 1=cable.s2p --export half.s2p");
    assert_eq!(code, 0);
    let j = same("half.s2p --deembed 2=cable.s2p:1-2");
    assert_eq!(j["runs"][0]["deembed"]["lost_points"], 0);
    // there and back with other impedances
    let (code, _, _) = d.run("dut.s2p --renorm 20,130 --export r.s2p");
    assert_eq!(code, 0);
    same("r.s2p --renorm 50");
    // a fixture that does not transmit: frequencies lost, exit 9 with --fail, no export
    d.file(
        "block.s2p",
        "# GHZ S RI R 50\n1 0 0 0 0 0 0 0 0\n2 0 0 0.5 0 0.5 0 0 0\n",
    );
    let (code, _, err) = d.run("dut.s2p --deembed 1=block.s2p --require none --fail");
    assert!(code == 9 && err.contains("1 frequencies are lost"), "{err}");
    let (code, _, err) = d.run("dut.s2p --deembed 1=block.s2p --export x.s2p");
    assert!(code == 2 && err.contains("not a finite number"), "{err}");
    assert!(!d.0.join("x.s2p").exists());
}

const FILTER: &str = "* two networks, stepped\n.param z=50\nV1 a 0 AC 1 Rser=50\nR1 a b 30\n\
C1 b 0 1n\nV2 b 0 Rser={z}\nV3 c 0 AC 1 Rser=50\nR3 c d 100\nV4 d 0 Rser=50\n\
.net V1 V2\n.net V3 V4\n.step param z list 50 75\n.ac dec 5 1k 100meg\n.end\n";

#[test]
fn own_runs_and_foreign_raws() {
    let d = Dir::new("runs");
    d.file("f.net", FILTER);
    // a deck is simulated first; two networks in two runs
    let j = d.json("f.net --no-ltspice-lib");
    let r = j["runs"].as_array().unwrap();
    assert_eq!(r.len(), 4);
    let id: Vec<(u64, &str, &str)> = (r.iter())
        .map(|r| {
            let s = |k: &str| r[k].as_str().unwrap();
            (r["step"].as_u64().unwrap(), s("network"), s("label"))
        })
        .collect();
    assert_eq!(id[0], (1, "v1", "z=50"));
    assert!(id.contains(&(2, "v3", "z=75")));
    // series 100 ohm in 50 ohm: S11 = S21 = 1/2; no Y trouble, symmetric and passive
    let j = d.json("f.raw:v3 --steps 2 --require passivity,symmetry,reciprocity");
    close(at(&j, "S21_db", 0), 20.0 * 0.5f64.log10(), 1e-12);
    close(at(&j, "Zin1_re_ohm", 0), 150.0, 1e-10);
    assert_eq!(j["summary"]["all_ok"], true);
    let (code, out, _) = d.run("f.raw --csv");
    assert!(code == 0 && out.starts_with("step,network,f_hz,S11_db,"));
    // a sub-network as fixture: the series 100 ohm taken off its own chain
    let (code, _, err) = d.run("f.raw:v3 --steps 1 --cascade f.raw:v3");
    assert!(
        code == 2 && err.contains("2 networks or .step runs"),
        "{err}"
    );
    // different impedances in the second step: the symmetry check is left out, or an error
    let (code, _, err) = d.run("f.raw:v1 --steps 2 --require symmetry");
    assert!(code == 2 && err.contains("renormalize"), "{err}");
    // without the .net line in the log (LTspice): --z0 is needed, then the same numbers
    let want = d.json("f.raw:v1 --steps 2");
    std::fs::remove_file(d.0.join("f.log")).unwrap();
    let (code, _, err) = d.run("f.raw:v1");
    assert!(code == 2 && err.contains("--z0"), "{err}");
    let j = d.json("f.raw:v1 --steps 2 --z0 50,75");
    assert_eq!(j["runs"][0]["data"], want["runs"][0]["data"]);
    assert_eq!(j["runs"][0]["ports"][1]["z0"], 75.0);
}

/// A run with `noise=1`: a matched 10 dB pad at the deck temperature T has F = 1 + 9 T/290, the
/// source at its optimum too, and a change of the reference impedance leaves NFmin.
#[test]
fn noise_of_a_run() {
    let d = Dir::new("noise");
    let k = 10f64.sqrt();
    let (r1, r2) = (50.0 * (k - 1.0) / (k + 1.0), 100.0 * k / (k * k - 1.0));
    d.file(
        "pad.net",
        &format!(
            "* pad\nV1 a 0 AC 1 Rser=50\nR1 a m {r1:?}\nR3 m 0 {r2:?}\nR2 m b {r1:?}\n\
             V2 b 0 Rser=50\n.net V1 V2 noise=1\n.ac lin 2 1meg 2meg\n.end\n"
        ),
    );
    let want = 10.0 * (1.0 + 9.0 * 300.15 / 290.0f64).log10();
    let j = d.json("pad.net --no-ltspice-lib --noise-circles 11");
    let n = |j: &Value, c: &str| j["runs"][0]["noise"][c][1].as_f64().unwrap();
    close(n(&j, "NF_db"), want, 1e-9);
    close(n(&j, "NFmin_db"), want, 1e-9);
    assert!(n(&j, "CN11dB_r") > 0.0);
    let q = d.json("pad.raw --renorm 75");
    close(n(&q, "NFmin_db"), want, 1e-9);
    assert!(n(&q, "NF_db") > want + 1e-3);
}

#[test]
fn wrong_input_is_explained() {
    let d = Dir::new("errors");
    d.file("a.s2p", LNA);
    d.file(
        "four.s4p",
        "# HZ S RI R 50\n1 0 0 0 0 0 0 0 0\n0 0 0 0 0 0 0 0\n0 0 0 0 0 0 0 0\n0 0 0 0 0 0 0 0\n",
    );
    d.file("other.s2p", "# HZ S RI R 50\n7 0 0 1 0 1 0 0 0\n");
    d.file("bad.s2p", "# HZ S RI R 50\n1 0 0 1 0 x 0 0 0\n");
    d.file(
        "rc.net",
        "* no ports\nV1 a 0 AC 1\nR1 a b 1k\nC1 b 0 1n\n.ac dec 5 1k 1meg\n.end\n",
    );
    for (args, code, says) in [
        ("none.s2p", 4, "none.s2p"),
        ("bad.s2p", 4, "line 2"),
        ("rc.net --no-ltspice-lib", 4, "no S-parameters in the run"),
        ("a.s2p --z0 50", 2, "--renorm"),
        (
            "a.s2p --renorm 50,50,50",
            2,
            "3 reference resistances for 2 ports",
        ),
        ("a.s2p --deembed 1=other.s2p", 2, "frequencies differ"),
        ("a.s2p --deembed 3=a.s2p", 2, "port 3"),
        ("a.s2p --deembed 1=four.s4p", 2, "4 ports"),
        ("four.s4p --cascade a.s2p", 2, "two-ports"),
        ("four.s4p --mixed 1-2", 2, "name every port once"),
        ("four.s4p --require symmetry", 2, "--symmetry 1-3,2-4"),
        ("four.s4p --ports 1,5", 2, "no port 5"),
        ("a.s2p --from 3g", 2, "no data between"),
        ("a.s2p --steps 2", 2, "1 run(s)"),
        ("a.s2p --export b.s3p", 2, ".s2p"),
        ("a.s2p --export a.s2p", 2, "overwritten"),
        ("a.s2p --signal x", 2, "unknown option"),
    ] {
        let (c, out, err) = d.run(args);
        assert!(
            c == code && err.contains(says) && out.is_empty(),
            "{args}: {c} {err}"
        );
    }
    assert_eq!(std::fs::read_to_string(d.0.join("a.s2p")).unwrap(), LNA);
}

/// Ideal lines (impedance, delay) in a row in 50 ohm as a two-port file, from the product of their
/// chain matrices.
fn row(lines: &[(f64, f64)], f: impl Iterator<Item = f64>) -> String {
    let mut out = String::from("# HZ S RI R 50\n");
    for f in f {
        // [[a, j b], [j c, d]] with b, c in units of 50 ohm: such a product keeps this form
        let (mut a, mut b, mut c, mut d) = (1.0, 0.0, 0.0, 1.0);
        for (z, t) in lines {
            let (s, x) = (std::f64::consts::TAU * f * t).sin_cos();
            let (p, q) = (z / 50.0 * s, 50.0 / z * s);
            (a, b, c, d) = (a * x - b * q, a * p + b * x, c * x + d * q, d * x - c * p);
        }
        let (re, im) = (a + d, b + c);
        let n = re * re + im * im;
        // x + j y over a + d + j (b + c)
        let over = |x: f64, y: f64| ((x * re + y * im) / n, (y * re - x * im) / n);
        let (s11, s21, s22) = (over(a - d, b - c), over(2.0, 0.0), over(d - a, b - c));
        out += &format!(
            "{f} {} {} {} {} {} {} {} {}\n",
            s11.0, s11.1, s21.0, s21.1, s21.0, s21.1, s22.0, s22.1
        );
    }
    out
}

fn steps(n: u32, step: f64) -> impl Iterator<Item = f64> {
    (1..=n).map(move |k| step * f64::from(k))
}

/// The reading at the time `t` (s).
fn ohm(j: &Value, t: f64) -> f64 {
    let d = &j["runs"][0]["tdr"]["data"];
    let k = (d["t_s"].as_array().unwrap().iter())
        .position(|x| x.as_f64().unwrap() >= t)
        .unwrap();
    d["ohm"][k].as_f64().unwrap()
}

/// 50, 60, 45, 50 ohm. By hand: the first jump reflects g1 = 10/110, so 60 ohm; the second one adds
/// (1 - g1^2) (-15/105): r = -0.050767, 45.169 ohm.
#[test]
fn impedance_along_lines() {
    let d = Dir::new("tdr");
    let lines = [(50.0, 1e-10), (60.0, 2e-10), (45.0, 3e-10), (50.0, 1e-10)];
    d.file("row.s2p", &row(&lines, steps(1000, 2e7)));
    for more in ["", ",rise=100p"] {
        let j = d.json(&format!("row.s2p --tdr 1,tol=5%,er=4{more}"));
        close(ohm(&j, 1e-10), 50.0, 0.05);
        close(ohm(&j, 4e-10), 60.0, 0.05);
        close(ohm(&j, 9e-10), 45.169, 0.05);
        let t = &j["runs"][0]["tdr"];
        let p = t["places"].as_array().unwrap();
        assert_eq!((p.len(), &t["ok"]), (2, &Value::Bool(false)), "{p:?}");
        // outside from 52.5 ohm on, a quarter of the way up: a little before the jump at 0.2 ns
        let from = p[0]["from_s"].as_f64().unwrap();
        assert!((1.6e-10..2e-10).contains(&from), "{from}");
        // half the speed of light, and half of the time there and back
        let end = |k: &str| t["data"][k].as_array().unwrap().last().unwrap().as_f64();
        let (s, m) = (end("t_s").unwrap(), end("distance_m").unwrap());
        close(m, 299_792_458.0 / 4.0 * s, 1e-9);
    }
    // seen from the other end the 45 ohm come first
    let j = d.json("row.s2p --tdr 2");
    close(ohm(&j, 5e-10), 45.0, 0.05);
    // within 25 % of 50 ohm; from 60 ohm nothing is off in the 60 ohm stretch
    let (code, out, _) = d.run("row.s2p --tdr 1,tol=25% --fail");
    assert!(
        code == 0 && out.contains("PASS: inside the tolerance"),
        "{out}"
    );
    let (code, out, _) = d.run("row.s2p --tdr 1,tol=5%,er=4 --fail --html t.html");
    assert!(
        code == 9 && out.contains("at 2 place(s)") && out.contains(" mm)"),
        "{out}"
    );
    let page = std::fs::read_to_string(d.0.join("t.html")).unwrap();
    assert!(page.contains("<svg") && page.contains("<polyline") && page.contains("at 2 place(s)"));
    for (args, says) in [
        ("row.s2p --tdr 3", "no port 3"),
        ("row.s2p --tdr 1,rise=10p", "shortest edge"),
        ("row.s2p --tdr 1,end=1u", "frequency steps"),
        ("row.s2p --tdr 1 --from 5g", "low frequencies"),
        ("row.s2p --tdr 1 --csv", "--json"),
    ] {
        let (code, _, err) = d.run(args);
        assert!(code == 2 && err.contains(says), "{args}: {err}");
    }
}

/// Poor data gives no PASS: the 60 ohm come after the last time that a file from 500 MHz on can tell.
/// The same line in a good file fails, and is a PASS with a wide tolerance.
#[test]
fn impedance_from_poor_data_is_no_pass() {
    let d = Dir::new("tdrpoor");
    let lines = [(50.0, 4e-10), (60.0, 2e-10), (50.0, 1e-10)];
    d.file("good.s2p", &row(&lines, steps(1000, 2e7)));
    d.file(
        "late.s2p",
        &row(&lines, steps(1000, 2e7).filter(|f| *f >= 5e8)),
    );
    for (args, want, says) in [
        ("good.s2p --tdr 1 --fail", 9, "FAIL: outside"),
        ("good.s2p --tdr 1,tol=25% --fail", 0, "PASS: inside"),
        ("late.s2p --tdr 1 --fail", 9, "UNDECIDED: nothing outside"),
        ("late.s2p --tdr 1", 0, "uncertainty at least +-"),
    ] {
        let (code, out, err) = d.run(args);
        assert!(
            code == want && out.contains(says),
            "{args}: {code} {out}{err}"
        );
    }
    let j = d.json("late.s2p --tdr 1");
    let t = &j["runs"][0]["tdr"];
    assert_eq!(
        (&t["verdict"], &t["ok"]),
        (&"UNDECIDED".into(), &Value::Bool(false))
    );
}

/// Two lines of a pair without coupling: the differential impedance is twice that of a line.
#[test]
fn impedance_along_a_pair() {
    let d = Dir::new("tdrpair");
    let two = row(
        &[(50.0, 1e-10), (55.0, 2e-10), (50.0, 1e-10)],
        steps(500, 2e7),
    );
    let mut four = String::from("# HZ S RI R 50\n");
    for l in two.lines().skip(1) {
        let x: Vec<&str> = l.split(' ').collect();
        let (r, t) = (format!("{} {}", x[1], x[2]), format!("{} {}", x[3], x[4]));
        // ports 1, 3 = one end, 2, 4 = the other
        four += &format!("{} {r} {t} 0 0 0 0\n{t} {r} 0 0 0 0\n", x[0]);
        four += &format!("0 0 0 0 {r} {t}\n0 0 0 0 {t} {r}\n");
    }
    d.file("pair.s4p", &four);
    let j = d.json("pair.s4p --mixed 1-3,2-4 --tdr d1,target=100,tol=5%");
    close(ohm(&j, 4e-10), 110.0, 0.1);
    assert_eq!(j["runs"][0]["tdr"]["places"].as_array().unwrap().len(), 1);
    // the target of a pair other than twice the reference
    let j = d.json("pair.s4p --mixed 1-3,2-4 --tdr d1,target=90");
    close(ohm(&j, 1e-10), 100.0, 0.1);
}

/// The help and the generic Python / browser entry list the kind.
#[test]
fn help() {
    let d = Dir::new("help");
    let (code, out, _) = d.run("--help");
    assert!(code == 0 && out.contains("--deembed") && out.contains("--noise-circles"));
}

/// `--names`: the ports of a file and an X line that runs as it is.
#[test]
fn names_of_the_ports() {
    let d = Dir::new("names");
    let rows: String = (1..6).map(|f| format!("{f} 0 0 1 0 1 0 0 0\n")).collect();
    let data = &format!("# GHz S RI R 75\n{rows}");
    d.file(
        "a.s2p",
        &format!("! Port[1] = VIN\n! Port[2] = U1 VDD\n{data}"),
    );
    let (code, out, err) = d.run("a.s2p --names");
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("    2  75        U1 VDD\n"), "{out}");
    assert!(
        out.contains("+ VIN=(p1,n1)\n+ \"U1 VDD\"=(p2,n2)\n"),
        "{out}"
    );
    let cards = &out[out.find(".snp PART").unwrap()..];
    d.file(
        "a.net",
        &format!("* t\nV1 p1 0 AC 1\nR1 n1 0 0.1\nR2 n2 0 0.1\nR3 p2 0 75\n{cards}.ac lin 3 1g 2g\n.end\n"),
    );
    let o = Command::new(fs_spec::bin_exe!("fastspice"))
        .args(["-b", "a.net"])
        .current_dir(&d.0)
        .output_timeout()
        .expect("spawn fastspice");
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    d.file("b.s2p", data);
    let (code, out, _) = d.run("b.s2p --names");
    assert!(code == 0 && out.contains("No names: its comments") && out.contains("+ 2=(p2,n2)"));
    assert_eq!(d.run("a.s2p --names --json").0, 2);
    assert_eq!(d.run("a.net --names").0, 2);
}

/// `--against`: a three-port with names, `z` ohm from each port to a common node.
fn star(names: [&str; 3], z: [f64; 3], f: &[f64]) -> String {
    let mut t = String::new();
    for (i, n) in names.iter().enumerate() {
        t += &format!("! Port[{}] = {n}\n", i + 1);
    }
    t += "# HZ S RI R 50\n";
    // node voltage for a wave into port j: the conductances 1/(50 + z) meet there
    let g = z.map(|z| 1.0 / (50.0 + z));
    let sum: f64 = g.iter().sum();
    for f in f {
        t += &format!("{f:?}");
        for i in 0..3 {
            for j in 0..3 {
                let own = if i == j { 1.0 - 100.0 * g[i] } else { 0.0 };
                t += &format!(" {:?} 0", own + 100.0 * g[i] * g[j] / sum);
            }
            t += "\n";
        }
    }
    t
}

#[test]
fn against_an_older_file() {
    let d = Dir::new("against");
    let f = [1e6, 2e6, 3e6, 4e6, 5e6, 6e6];
    d.file(
        "old.s3p",
        &star(["VIN", "VOUT", "U1 VDD"], [1.0, 2.0, 3.0], &f),
    );
    d.file(
        "turned.s3p",
        &star(["u1 vdd", "VIN", "VOUT"], [3.0, 1.0, 2.0], &f),
    );
    let j = d.json("turned.s3p --against old.s3p --fail");
    assert_eq!(
        (&j["same"], &j["paired_by"]),
        (&true.into(), &"name".into())
    );
    assert!(j["max_ds"].as_f64().unwrap() < 1e-15);
    let (_, out, _) = d.run("turned.s3p --against old.s3p");
    assert!(
        out.contains("3 port(s) have another number than in OLD"),
        "{out}"
    );

    // 10 mohm more at one port, at its place under the name of the new file
    d.file(
        "new.s3p",
        &star(["U1 VDD", "VIN", "VOUT"], [3.0, 1.0, 2.01], &f),
    );
    let j = d.json("new.s3p --against old.s3p");
    let top = &j["differences"][0];
    assert_eq!((&top["a"], &top["b"]), (&"VOUT".into(), &"VOUT".into()));
    let z = |k: &str| j["impedance"][0][k][0].as_f64().unwrap();
    close(z("z_new") - z("z_old"), 0.01, 1e-9);
    assert_eq!(d.run("new.s3p --against old.s3p --fail").0, 9);
    let (code, out, _) = d.run("new.s3p --against old.s3p --fail --limit diff=1e-2");
    assert!(
        code == 0 && out.starts_with("SAME within the limit"),
        "{out}"
    );
    let (_, out, _) = d.run("new.s3p --against old.s3p --csv");
    // one row per pair of ports
    assert_eq!(out.lines().count(), 7, "{out}");

    // a name that is there twice, a name that is gone; what is left is compared
    d.file("twice.s3p", &star(["VIN", "X", "x"], [1.0, 2.0, 3.0], &f));
    let j = d.json("twice.s3p --against old.s3p");
    assert_eq!(j["only_new"], serde_json::json!([2, 3]));
    assert_eq!(j["only_old"], serde_json::json!([2, 3]));
    assert!(j["max_ds"] == 0.0 && j["same"] == false);

    // without names by number, another reference and other points: the values are the same
    let bare = star(["a", "b", "c"], [1.0, 2.0, 3.0], &[1.5e6, 2.5e6, 4e6, 9e6]);
    d.file("bare.s3p", &bare.replace("! Port", "! "));
    assert_eq!(d.run("old.s3p --renorm 10 --export z10.s3p").0, 0);
    let j = d.json("bare.s3p --against z10.s3p");
    assert_eq!(
        (&j["paired_by"], &j["points"]),
        (&"number".into(), &3.into())
    );
    assert_eq!(j["interpolated"]["points"], 2);
    assert!(j["same"] == true && j["f_max"] == 4e6, "{j}");

    d.file("high.s3p", &star(["a", "b", "c"], [1.0; 3], &[1e9, 2e9]));
    for (args, says) in [
        ("high.s3p --against old.s3p", "no common frequencies"),
        (
            "old.s3p --against old.s3p --renorm 10",
            "--renorm does not go with --against",
        ),
        ("old.s3p --limit diff=1", "the limit of --against"),
    ] {
        let (code, _, err) = d.run(args);
        assert!(code == 2 && err.contains(says), "{args}: {err}");
    }
}

/// A part of `r`, `l`, `c` (0: none) in series or to ground, with six digits.
fn part(series: bool, [r, l, c]: [f64; 3], comment: &str) -> String {
    let mut t = format!("! {comment}\n# HZ S RI R 50\n");
    for k in 0..301 {
        let f = 1e5 * 10f64.powf(f64::from(k) / 75.0);
        let w = std::f64::consts::TAU * f;
        let x = w * l - if c > 0.0 { 1.0 / (w * c) } else { 0.0 };
        // series: S11 = z / (z + 100), to ground: S11 = -25 / (z + 25)
        let (a, sum) = if series {
            ((r, x), r + 100.0)
        } else {
            ((-25.0, 0.0), r + 25.0)
        };
        let d = sum * sum + x * x;
        let (re, im) = ((a.0 * sum + a.1 * x) / d, (a.1 * sum - a.0 * x) / d);
        let sign = if series { -1.0 } else { 1.0 };
        let (tr, ti) = (1.0 + sign * re, sign * im);
        t += &format!(
            "{f:.8e} {re:.5e} {im:.5e} {tr:.5e} {ti:.5e} {tr:.5e} {ti:.5e} {re:.5e} {im:.5e}\n"
        );
    }
    t
}

#[test]
fn table_of_part_files() {
    let d = Dir::new("parts");
    std::fs::create_dir(d.0.join("p")).unwrap();
    let c = [0.01, 0.4e-9, 1e-6];
    d.file("p/a.s2p", &part(false, c, "C = 1.0 uF, 0402"));
    d.file("p/b.s2p", &part(true, [0.2, 0.5e-9, 1e-10], "220pF"));
    d.file("p/c.s2p", &part(true, [0.1, 1e-6, 0.0], "coil 1uH"));
    d.file("p/d.s2p", &part(true, [47.0, 0.3e-9, 0.0], ""));
    // 0.4 nH and 10 mohm from the first point on: a large capacitor or a coil
    d.file("p/e.s2p", &part(false, [0.001, 0.4e-9, 0.0], ""));
    d.file("p/f.s2p", "# HZ S RI R 50\n1e6 0.1 x\n");
    d.file("p/readme.txt", "no S-parameters");
    let j = d.json("--parts p");
    let f = j["files"].as_array().unwrap();
    assert_eq!(f.len(), 6);
    let near = |i: usize, key: &str, want: f64, tol: f64| {
        let v = f[i][key].as_f64().unwrap();
        assert!((v / want - 1.0).abs() < tol, "{i} {key}: {v} {want}");
    };
    let kinds: Vec<&str> = f
        .iter()
        .map(|x| x["kind"].as_str().unwrap_or("?"))
        .collect();
    assert_eq!(
        kinds,
        ["capacitor", "capacitor", "coil", "resistor", "?", "?"]
    );
    assert_eq!(
        (&f[0]["measured"], &f[1]["measured"]),
        (&"shunt".into(), &"series".into())
    );
    for (i, [r, l, c]) in [(0, c), (1, [0.2, 0.5e-9, 1e-10])] {
        near(i, "value", c, 0.01);
        near(i, "esr", r, 0.05);
        near(i, "esl", l, 0.01);
        near(
            i,
            "f_res",
            1.0 / (std::f64::consts::TAU * (l * c).sqrt()),
            0.01,
        );
    }
    near(2, "value", 1e-6, 0.01);
    near(3, "value", 47.0, 0.01);
    // only b is far from its comment
    let out: Vec<bool> = f.iter().map(|x| x["stands_out"] == true).collect();
    assert_eq!(out, [false, true, false, false, false, false]);
    assert!(
        f[5]["problems"][0]
            .as_str()
            .unwrap()
            .starts_with("not read: line 2")
    );

    let (code, out, _) = d.run("--parts p --sort value --fail");
    assert!(
        code == 9 && out.contains("6 file(s), 4 with a value, 1 not read, 1 far"),
        "{out}"
    );
    assert!(
        out.lines().nth(1).unwrap().starts_with("* p/b.s2p"),
        "{out}"
    );
    let (code, out, _) = d.run("--parts p/a.s2p p/c.s2p --list");
    let want = "{ part = \"p/a.s2p dc=thru\", area = , cost = },\n{ part = \"p/c.s2p\", area = , cost = },\n";
    assert_eq!((code, &out[..]), (0, want));
    assert_eq!(d.run("--parts p --csv").1.lines().count(), 7);
    // told the wrong way, no capacitor of 1 uF comes out
    let j = d.json("--parts p/a.s2p --measured series");
    assert!(j["files"][0]["measured"] == "series" && j["files"][0]["value"] != 1e-6);
    for (args, says) in [
        ("--parts", "a folder or files"),
        ("--parts p --at 1g", "--at does not go with --parts"),
        ("--parts p --sort esr", "name or value"),
        ("p/a.s2p --list", "--list goes with --parts"),
    ] {
        let (code, _, err) = d.run(args);
        assert!(code == 2 && err.contains(says), "{args}: {err}");
    }
}

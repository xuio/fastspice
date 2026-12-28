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

/// The help and the generic Python / browser entry list the kind.
#[test]
fn help() {
    let d = Dir::new("help");
    let (code, out, _) = d.run("--help");
    assert!(code == 0 && out.contains("--deembed") && out.contains("--noise-circles"));
}

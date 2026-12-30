//! `fastspice analyze stats` end to end on two public sweeps:
//!
//! * `tests/decks/meas/tr3step.net` (nested `.step R x Cv`, 4 runs, measurements that FAIL in
//!   some or all steps): its LTspice 17.2.4 `.log` (fixture) as the source, then the deck
//!   itself simulated by fastspice. Checks the failure rules (a FROM / TO row with TO = 0 is a
//!   FAILed step, other exact zeros are reported suspects, `Measurement "allf" FAIL'ed` fails
//!   every run), the statistics against the table values, the sensitivity of p2 = R / 1k to R
//!   (slope 1e-3, normalised 1) and limits / `--fail`.
//! * an RC Monte Carlo (`mc()` on R and C, 25 runs): `.meas FIND V(out) AT 100u` against the
//!   trace metric `final(V(out))` of the raw, and the closed-form bounds 1 - exp(-T / (R C)) for
//!   R, C within +-10 %.
#![allow(clippy::disallowed_methods)] // closed forms from std, not from the code under test

mod common;
use fs_spec::OutputTimeout as _;
use serde_json::Value;
use std::path::PathBuf;
use std::process::Command;

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("fs-e2e-stats-{tag}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn analyze(args: &[&str]) -> (i32, String, String) {
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("analyze")
        .arg("stats")
        .args(args)
        .output_timeout()
        .expect("spawn fastspice analyze stats");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn json(args: &[&str]) -> (i32, Value, String) {
    let mut a = args.to_vec();
    a.push("--json");
    let (code, out, err) = analyze(&a);
    let j = serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}: {out}\n{err}"));
    (code, j, err)
}

fn quantity<'a>(j: &'a Value, name: &str) -> &'a Value {
    j["quantities"]
        .as_array()
        .unwrap()
        .iter()
        .find(|q| q["name"] == name)
        .unwrap_or_else(|| panic!("no quantity {name}"))
}

fn f(v: &Value) -> f64 {
    v.as_f64().unwrap_or_else(|| panic!("not a number: {v}"))
}

#[test]
fn tr3step_ltspice_log_and_fastspice_run() {
    let dir = tmp("tr3");
    let log = dir.join("tr3step.log");
    std::fs::copy(root().join("tests/fixtures/ltspice/meas/tr3step.log"), &log).unwrap();
    let l = log.to_str().unwrap();
    let (code, j, err) = json(&[l, "--limit", "f1:0.2:1"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(j["kind"], "stats");
    assert_eq!(j["summary"]["runs"], 4);
    assert_eq!(j["runs"][1]["label"], "r=20000 cv=5e-08");
    assert_eq!(j["runs"][1]["params"]["cv"], 5e-8);
    // f1 = 1, 0.326316, 1, 0.179219 (the table): run-order mean, limits [0.2, 1]
    let q = quantity(&j, "f1");
    assert_eq!(q["counts"]["valid"], 4);
    assert_eq!(f(&q["mean"]), (1.0 + 0.326316 + 1.0 + 0.179219) / 4.0);
    assert_eq!(q["min"]["step"], 4);
    assert_eq!(q["limits"]["pass"], 3);
    assert_eq!(q["limits"]["fail_lo"], 1);
    assert_eq!(q["limits"]["yield"], 0.75);
    assert_eq!(q["limits"]["worst"]["step"], 4);
    // t1 row 4 is `0  0.000315724  0`: the TARG never came, a FAILed step
    let t1 = quantity(&j, "t1");
    assert_eq!(t1["counts"]["failed"], 1);
    assert_eq!(t1["failed_runs"][0]["step"], 4);
    assert_eq!(j["runs"][3]["values"]["t1"], Value::Null);
    // w1 (WHEN) is 0 where it FAILed: kept, counted and reported; --zero-failed fails them
    let w1 = quantity(&j, "w1");
    assert_eq!(
        (
            w1["counts"]["zero_suspect"].as_u64(),
            w1["counts"]["valid"].as_u64()
        ),
        (Some(2), Some(4))
    );
    assert!(
        err.contains("w1: run(s) 2, 4 are exactly 0 in a stepped .log table"),
        "{err}"
    );
    // allf FAIL'ed in every step: no statistics, loud
    let allf = quantity(&j, "allf");
    assert_eq!(allf["counts"]["failed"], 4);
    assert_eq!(allf["mean"], Value::Null);
    assert!(
        err.contains("allf: 4 of 4 runs have no valid value (4 failed, 0 not finite)"),
        "{err}"
    );
    assert_eq!(j["summary"]["all_valid"], false);
    // p2 = R / 1k: slope (20 - 0.1) / (20000 - 100) = 1e-3 along R on both Cv lines, normalised
    // 1; no change along Cv
    let s = &quantity(&j, "p2")["sensitivity"];
    assert_eq!(s[0]["param"], "r");
    assert_eq!(s[0]["segments"], 2);
    assert!((f(&s[0]["slope_mean"]) - 1e-3).abs() < 1e-15, "{s}");
    assert!((f(&s[0]["rel_mean"]) - 1.0).abs() < 1e-12, "{s}");
    assert_eq!(s[1]["param"], "cv");
    assert_eq!(f(&s[1]["slope_mean"]), 0.0);

    // --zero-failed, --steps, --fail (a failed value: exit 9, the report still printed)
    let (code, j, _) = json(&[
        l,
        "--meas",
        "w1,f1",
        "--zero-failed",
        "--steps",
        "1,2",
        "--fail",
    ]);
    assert_eq!(code, 9);
    assert_eq!(j["summary"]["runs"], 2);
    assert_eq!(quantity(&j, "w1")["counts"]["failed"], 1);
    assert_eq!(quantity(&j, "f1")["counts"]["valid"], 2);
    let (code, _, _) = json(&[l, "--meas", "f1", "--fail"]);
    assert_eq!(code, 0, "all valid, no limits");
    let (code, _, _) = json(&[l, "--meas", "f1", "--limit", "f1:0.2:", "--fail"]);
    assert_eq!(code, 9, "run 4 below the limit");
    // text output
    let (code, out, _) = analyze(&[l, "--meas", "allf,f1"]);
    assert_eq!(code, 0);
    assert!(
        out.contains("allf: FAILED in run 1 (r=100 cv=5e-08): FAIL'ed (in every step)"),
        "{out}"
    );
    assert!(out.contains("sens(f1,r)="), "{out}");
    // usage / I/O errors
    assert_eq!(analyze(&[l, "--meas", "nope"]).0, 2);
    assert_eq!(analyze(&[l, "--limit", "zz:0:1"]).0, 2);
    assert_eq!(analyze(&[dir.join("none.log").to_str().unwrap()]).0, 4);

    // the deck itself, simulated by fastspice: the same failure pattern
    let deck = dir.join("tr3step.net");
    std::fs::copy(root().join("tests/decks/meas/tr3step.net"), &deck).unwrap();
    let (code, j2, err) = json(&[
        deck.to_str().unwrap(),
        "--meas",
        "f1,t1,allf",
        "--no-ltspice-lib",
    ]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(j2["summary"]["runs"], 4);
    assert_eq!(quantity(&j2, "t1")["failed_runs"][0]["step"], 4);
    assert_eq!(quantity(&j2, "allf")["counts"]["failed"], 4);
    let m2 = f(&quantity(&j2, "f1")["mean"]);
    assert!((m2 - f(&q["mean"])).abs() < 1e-5, "{m2}");
    std::fs::remove_dir_all(&dir).ok();
}

const MC: &str = "* stats e2e: RC Monte Carlo, R and C +-10 % (mc), tau 100u nominal\n\
V1 in 0 PULSE(0 1 0 1n 1n 1 2)\nR1 in out {mc(1k,0.1)}\nC1 out 0 {mc(100n,0.1)}\n\
.step param run 1 25 1\n.tran 0 100u 0 0.2u\n.meas TRAN vfin FIND V(out) AT 100u\n.end\n";

#[test]
#[allow(clippy::disallowed_methods)] // f64::exp of the closed-form bounds (test only)
fn monte_carlo_rc() {
    let dir = tmp("mc");
    let deck = dir.join("mc_rc.net");
    std::fs::write(&deck, MC).unwrap();
    let d = deck.to_str().unwrap();
    let (code, j, err) = json(&[
        d,
        "--meas",
        "vfin",
        "--signal",
        "V(out)",
        "--metric",
        "final,max",
        "--limit",
        "vfin:0.6:0.66",
        "--no-sens",
        "--no-ltspice-lib",
    ]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(j["summary"]["runs"], 25);
    assert_eq!(j["runs"][24]["label"], "run=25");
    let v = quantity(&j, "vfin");
    let fin = quantity(&j, "final(V(out))");
    assert_eq!(fin["unit"], "V");
    assert_eq!(
        (
            v["counts"]["valid"].as_u64(),
            fin["counts"]["valid"].as_u64()
        ),
        (Some(25), Some(25))
    );
    // closed form: V(100u) = 1 - exp(-100u / (R C)), R C in [0.81, 1.21] x 100u
    let (lo, hi) = (1.0 - (-1.0f64 / 1.21).exp(), 1.0 - (-1.0f64 / 0.81).exp());
    let mut pass = 0;
    for r in j["runs"].as_array().unwrap() {
        let (m, t) = (f(&r["values"]["vfin"]), f(&r["values"]["final(V(out))"]));
        assert!(m > lo - 1e-3 && m < hi + 1e-3, "{m} outside [{lo}, {hi}]");
        // the .log prints 6 digits; the trace metric is the raw's last point
        assert!((m - t).abs() <= 5e-6 * t.abs(), "meas {m} vs trace {t}");
        assert!(f(&r["values"]["max(V(out))"]) >= t - 1e-12);
        pass += usize::from((0.6..=0.66).contains(&m));
    }
    assert!(f(&v["sigma"]) > 0.0);
    let p: Vec<f64> = v["percentiles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| f(&x["value"]))
        .collect();
    assert!(p.windows(2).all(|w| w[0] <= w[1]), "{p:?}");
    assert_eq!(f(&v["median"]), p[3]);
    let counts: u64 = v["histogram"]["counts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c.as_u64().unwrap())
        .sum();
    assert_eq!(counts, 25);
    assert_eq!(v["histogram"]["counts"].as_array().unwrap().len(), 5);
    assert_eq!(v["limits"]["pass"].as_u64(), Some(pass as u64));
    assert_eq!(f(&v["limits"]["yield"]), pass as f64 / 25.0);
    assert!(v["limits"]["cpk"].is_number());
    assert_eq!(j["options"]["percentile_rule"], "linear_closest_ranks_r7");
    std::fs::remove_dir_all(&dir).ok();
}

/// The `.log` of an `.ac` shows every result as a complex number; the statistics are of
/// the number the measurement means. An RC low pass at w R C = x: |H| = 1 / sqrt(1 + x^2), phase
/// -atan(x); x = 1 and 2 (R = 1k, 2k at 1 kHz).
#[test]
fn ac_results_keep_their_kind() {
    let dir = tmp("acsort");
    let c = 1.0 / (2.0 * std::f64::consts::PI * 1e6);
    let want = |x: f64| {
        let (m, ph) = (1.0 / (1.0 + x * x).sqrt(), -x.atan().to_degrees());
        let db = 20.0 * m.log10();
        [
            ("g_db", db, "dB"),
            ("g_ph", ph, ""),
            ("g_mg", m, ""),
            ("pm", 180.0 + ph, ""),
            ("two", 2.0, ""),
            ("mx", m, ""),
            ("diff", db + 3.0, ""),
            ("own", db, ""),
            ("top", db, "dB"),
            ("sig", db, "dB"),
        ]
    };
    for fmt in ["bode", "polar", "cartesian"] {
        let deck = dir.join(format!("{fmt}.cir"));
        std::fs::write(
            &deck,
            format!(
                "* ac kinds\n.param R=1k\n.func lev(x) {{20*log10(x)}}\nV1 in 0 AC 1\n\
                 R1 in out {{R}}\nC1 out 0 {c:e}\n.step param R list 1k 2k\n\
                 .ac dec 20 1k 100k\n.meas ac g_db FIND db(V(out)) AT=1k\n\
                 .meas ac g_ph FIND ph(V(out)) AT=1k\n.meas ac g_mg FIND mag(V(out)) AT=1k\n\
                 .meas ac pm PARAM 180+g_ph\n.meas ac two PARAM 1+1\n\
                 .meas ac mx MAX mag(V(out))\n.meas ac diff PARAM g_db+3\n\
                 .meas ac own FIND lev(V(out)) AT=1k\n.meas ac top FIND max(db(V(out)),-60) AT=1k\n\
                 .meas ac sig FIND V(out) AT=1k\n\
                 .options meascplxfmt={fmt}\n.end\n"
            ),
        )
        .unwrap();
        let check = |j: &Value, sig_phase: bool| {
            let (a, b) = (want(1.0), want(2.0));
            for ((name, x, unit), (_, y, _)) in a.into_iter().zip(b) {
                let phase = sig_phase && name == "sig";
                let (x, y, unit) = if phase {
                    (-45.0, -2f64.atan().to_degrees(), "deg")
                } else {
                    (x, y, unit)
                };
                let q = quantity(j, name);
                let mid = 0.5 * (x + y);
                assert!(
                    (f(&q["mean"]) - mid).abs() < 1e-4 * mid.abs().max(1.0),
                    "{fmt} {name}: {} for {mid}",
                    q["mean"]
                );
                assert_eq!(q["unit"].as_str().unwrap_or(""), unit, "{fmt} {name}");
            }
        };
        let d = deck.to_str().unwrap();
        let (code, j, err) = json(&[d, "--no-ltspice-lib"]);
        assert_eq!(code, 0, "{err}");
        assert!(!err.contains("does not tell"), "{err}");
        check(&j, false);
        let (_, j, _) = json(&[d, "--complex", "phase", "--no-ltspice-lib"]);
        check(&j, true);
        // the .log alone does not tell what lev() is
        let log = deck.with_extension("log");
        let (code, j, err) = json(&[log.to_str().unwrap()]);
        assert_eq!(code, 0, "{err}");
        assert!(
            err.contains("own: the .log does not tell what lev() of the deck gives"),
            "{err}"
        );
        assert!(
            (f(&quantity(&j, "pm")["min"]["value"]) - (180.0 - 2f64.atan().to_degrees())).abs()
                < 1e-3
        );
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// The statistics of a transient's dB of a negative voltage.
#[test]
fn levels_of_negative_voltages() {
    let dir = tmp("negdb");
    let deck = dir.join("a.cir");
    let text = "* t\n.param A=1\nV1 a 0 {A}\nR1 a 0 1k\n.step param A list -0.1 -0.01 -1e-4\n\
                .tran 1m\n.meas tran hi FIND max(db(V(a)),-60) AT=0.5m\n.end\n";
    std::fs::write(&deck, text).unwrap();
    let (code, j, err) = json(&[deck.to_str().unwrap(), "--no-ltspice-lib"]);
    assert_eq!(code, 0, "{err}");
    let q = quantity(&j, "hi");
    assert!((f(&q["mean"]) + 40.0).abs() < 1e-4, "{}", q["mean"]);
    assert!((f(&q["max"]["value"]) + 20.0).abs() < 1e-4);
    std::fs::remove_dir_all(&dir).ok();
}

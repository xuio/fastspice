//! `fastspice analyze settle` end to end: an RC low-pass (tau = R * 100 nF) driven by a 10 kHz
//! square wave, stepped R = 1k / 10k. The cycle mean approaches 0.5 V as e^(-t/tau), so with
//! tol = 1e-3 of max |V(out)| (~0.5 V) the settle time is about tau * ln(0.5 / 0.5e-3) =
//! 6.9 tau: ~0.69 ms (1k) and ~6.9 ms (10k), the closed form the checks use (+-3 cycles).
//! Also: a deck as the source (simulated first), `--to` cutting the run before it settles
//! (loud notice, exit 9 with `--fail`), `--freq`, text output, and the usage / I/O exit codes.

mod common;
use fs_spec::OutputTimeout as _;
use std::path::{Path, PathBuf};
use std::process::Command;

const DECK: &str = "* analyze e2e: RC low-pass on a 10 kHz square wave\n.param R=10k\n\
V1 in 0 PULSE(0 1 0 1n 1n 50u 100u)\nR1 in out {R}\nC1 out 0 100n\n\
.step param R list 10k 1k\n.tran 0 10m 0 1u\n.end\n";

fn deck(dir: &Path) -> PathBuf {
    let d = dir.join("rc_settle.net");
    std::fs::write(&d, DECK).unwrap();
    d
}

fn sim(deck: &Path) -> PathBuf {
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(deck)
        .arg("--no-ltspice-lib")
        .output_timeout()
        .expect("spawn fastspice");
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    deck.with_extension("raw")
}

fn analyze(args: &[&str]) -> (i32, String, String) {
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("analyze")
        .args(args)
        .output_timeout()
        .expect("spawn fastspice analyze");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
#[allow(clippy::disallowed_methods)] // f64::ln of the closed form (test only)
fn settle_on_a_stepped_rc() {
    let dir = std::env::temp_dir().join(format!("fs-e2e-analyze-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let d = deck(&dir);
    let raw = sim(&d);
    let r = raw.to_str().unwrap();

    // JSON, period from the drive's crossings
    let (code, out, err) = analyze(&["settle", r, "V(out)", "--period-from", "V(in)", "--json"]);
    assert_eq!(code, 0, "{err}");
    let j: serde_json::Value = serde_json::from_str(&out).expect("valid JSON");
    assert_eq!(j["format"], "fastspice-analysis-1");
    assert_eq!(j["kind"], "settle");
    assert_eq!(j["options"]["period_from"], "V(in)");
    let runs = j["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 2);
    // .step list runs ascending: run 1 is R = 1k, run 2 is R = 10k
    assert_eq!(runs[0]["label"], "r=1000");
    assert_eq!(runs[1]["label"], "r=10000");
    for (run, tau) in [(&runs[0], 1e-4), (&runs[1], 1e-3)] {
        assert_eq!(run["settled"], true, "{run}");
        let period = run["cycles"]["period"].as_f64().unwrap();
        assert!((period - 100e-6).abs() < 1e-9, "period {period}");
        let s = &run["signals"][0];
        assert_eq!(s["name"], "V(out)");
        assert_eq!(s["unit"], "V");
        let ts = s["settle_time"].as_f64().unwrap();
        let pred = tau * (0.5f64 / (1e-3 * s["scale"].as_f64().unwrap())).ln();
        assert!(
            (ts - pred).abs() <= 3.0 * period,
            "tau {tau}: settle {ts} vs closed form {pred}"
        );
        let w = &s["window"];
        assert!(w["t0"].as_f64().unwrap() >= ts);
        assert!(w["cycles"].as_u64().unwrap() >= 5);
        let mean = s["last_cycle"]["mean"].as_f64().unwrap();
        assert!((mean - 0.5).abs() < 2e-3, "mean {mean}");
    }
    assert_eq!(j["summary"]["all_settled"], true);

    // cut at 3 ms: the 10k run has not settled -> loud notice; exit 9 only with --fail
    let args = [
        "settle",
        r,
        "V(out)",
        "--period-from",
        "V(in)",
        "--to",
        "3m",
    ];
    let (code, out, err) = analyze(&args);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains(".step r=10000"), "{out}");
    assert!(out.contains("settle_time(V(out)): NOT SETTLED"), "{out}");
    assert!(err.contains("run 2: not settled: V(out)"), "{err}");
    let (code, _, _) = analyze(&[&args[..], &["--fail"]].concat());
    assert_eq!(code, 9);
    // --steps 1 alone settles; --fail then exits 0
    let (code, out, err) = analyze(&[&args[..], &["--fail", "--steps", "1"]].concat());
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("settle_time(V(out))="), "{out}");

    // a given fundamental gives the same period and a settle time within a cycle of the
    // crossing-based one
    let (code, out, err) = analyze(&[
        "settle", r, "V(out)", "--freq", "10k", "--json", "--steps", "2",
    ]);
    assert_eq!(code, 0, "{err}");
    let j: serde_json::Value = serde_json::from_str(&out).unwrap();
    let ts = j["runs"][0]["settle_time"].as_f64().unwrap();
    let ts_x = runs[1]["settle_time"].as_f64().unwrap();
    assert!((ts - ts_x).abs() <= 100e-6 * 1.0001, "{ts} vs {ts_x}");

    // a deck as the source: simulated first, same result as its raw
    std::fs::remove_file(&raw).unwrap();
    let ds = d.to_str().unwrap();
    let (code, out2, err) = analyze(&[
        "settle",
        ds,
        "V(out)",
        "--period-from",
        "V(in)",
        "--json",
        "--no-ltspice-lib",
    ]);
    assert_eq!(code, 0, "{err}");
    assert!(raw.exists());
    let j2: serde_json::Value = serde_json::from_str(&out2).unwrap();
    assert_eq!(
        j2["runs"][1]["settle_time"].as_f64(),
        runs[1]["settle_time"].as_f64()
    );

    // usage and I/O errors
    let (code, _, err) = analyze(&["settle", r, "V(nope)"]);
    assert_eq!(code, 2);
    assert!(err.contains("no trace V(nope)"), "{err}");
    let missing = dir.join("missing.raw");
    let (code, _, _) = analyze(&["settle", missing.to_str().unwrap(), "V(out)"]);
    assert_eq!(code, 4);
    let (code, _, _) = analyze(&["fft", r, "V(out)"]);
    assert_eq!(code, 2);
    let (code, out, _) = analyze(&["--help"]);
    assert_eq!(code, 0);
    assert!(out.contains("settle"));
    // a signal with no crossings: the run fails without a settle time (exit 9 with --fail)
    let (code, out, err) = analyze(&[
        "settle",
        r,
        "V(out)",
        "--period-from",
        "V(in)",
        "--level",
        "5",
        "--json",
        "--fail",
    ]);
    assert_eq!(code, 9, "{err}");
    let j: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(j["runs"][0]["status"], "failed");
    assert!(j["runs"][0]["settle_time"].is_null());
    assert!(err.contains("no period"), "{err}");

    std::fs::remove_dir_all(&dir).ok();
}

/// `name=VALUE` of a `.meas` line in a log (fastspice or the LTspice fixture), plus its
/// `FROM a TO b` when given.
fn meas_of(log: &str, name: &str) -> (f64, Option<(f64, f64)>) {
    let l = log
        .lines()
        .find(|l| l.starts_with(&format!("{name}=")))
        .unwrap_or_else(|| panic!("no {name}= in\n{log}"));
    let w: Vec<&str> = l.split_whitespace().collect();
    let v = w[0][name.len() + 1..].parse().unwrap();
    let ft =
        (w.len() >= 5 && w[1] == "FROM").then(|| (w[2].parse().unwrap(), w[4].parse().unwrap()));
    (v, ft)
}

/// A `.log` (UTF-16LE as LTspice and fastspice write it, or UTF-8).
fn read_log(p: &Path) -> String {
    let b = std::fs::read(p).unwrap();
    if b.len() > 1 && b[1] == 0 {
        let u: Vec<u16> = b
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&u)
    } else {
        String::from_utf8_lossy(&b).into_owned()
    }
}

/// `fastspice analyze jitter` on two public oscillator decks (the guard decks ring_osc and
/// relax_osc, which carry `.meas per TRIG .. RISE=n TARG .. RISE=n+1`): the period between
/// the same two edges equals fastspice's own `.meas` (same raw, same interpolation) and the
/// LTspice 17.2.4 fixture (`.meas` printed to 4 digits; the guard's rtol), and the jitter of
/// these noiseless oscillators is small against the period.
#[test]
fn jitter_of_oscillator_decks_matches_trig_targ() {
    let dir = std::env::temp_dir().join(format!("fs-e2e-jitter-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    // (deck, signal, level, hyst, TRIG rise n, guard rtol)
    for (name, sig, level, hyst, rise, rtol) in [
        ("ring_osc", "V(c1)", "2.5", "0.25", 10usize, 0.01),
        ("relax_osc", "V(c)", "6", "0.2", 5, 0.02),
    ] {
        let src = fs_spec::manifest_dir!()
            .join("../../tests/decks/guards")
            .join(format!("{name}.net"));
        let d = dir.join(format!("{name}.net"));
        std::fs::copy(&src, &d).unwrap();
        let raw = sim(&d);
        let fs_log = read_log(&d.with_extension("log"));
        let (fs_per, _) = meas_of(&fs_log, "per");
        let (code, out, err) = analyze(&[
            "jitter",
            raw.to_str().unwrap(),
            sig,
            "--level",
            level,
            "--hyst",
            hyst,
            "--series",
            "--json",
        ]);
        assert_eq!(code, 0, "{name}: {err}");
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        let s = &v["runs"][0]["signals"][0];
        assert_eq!(s["status"], "ok", "{name}: {s}");
        let t: Vec<f64> = s["series"]["t"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x.as_f64().unwrap())
            .collect();
        // edges n and n+1 (1-based, as RISE=n counts from the start of the run)
        let p = t[rise] - t[rise - 1];
        assert!(
            (p - fs_per).abs() <= 1e-6 * fs_per,
            "{name}: period {p:e} vs fastspice .meas {fs_per:e}"
        );
        let (lt_per, ft) = meas_of(
            &read_log(
                &fs_spec::manifest_dir!()
                    .join("../../tests/fixtures/ltspice/guards")
                    .join(format!("{name}.log")),
            ),
            "per",
        );
        let (lt_from, lt_to) = ft.unwrap();
        assert!(
            (p - lt_per).abs() <= rtol * lt_per,
            "{name}: period {p:e} vs LTspice {lt_per:e}"
        );
        assert!(
            (t[rise - 1] - lt_from).abs() <= rtol * lt_from
                && (t[rise] - lt_to).abs() <= rtol * lt_to,
            "{name}: edges {:e} {:e} vs LTspice {lt_from:e} {lt_to:e}",
            t[rise - 1],
            t[rise]
        );
        // a noiseless oscillator after its start-up (--settle): period / TIE jitter well under
        // 1 % of the period (the start-up cycles from the .ic differ by several %)
        let (code, out, err) = analyze(&[
            "jitter",
            raw.to_str().unwrap(),
            sig,
            "--level",
            level,
            "--hyst",
            hyst,
            "--settle",
            "--json",
        ]);
        assert_eq!(code, 0, "{name}: {err}");
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        let s = &v["runs"][0]["signals"][0];
        assert_eq!(s["status"], "ok", "{name}: {s}");
        assert!(s["settle_time"].as_f64().unwrap() > 0.0, "{name}: {s}");
        let mean = s["period"]["mean"].as_f64().unwrap();
        assert!(
            (mean - lt_per).abs() <= rtol * lt_per,
            "{name}: mean period {mean:e}"
        );
        for (k, q) in [
            ("period", "jitter_rms"),
            ("period", "jitter_pkpk"),
            ("tie", "rms"),
            ("c2c", "rms"),
        ] {
            let j = s[k][q].as_f64().unwrap();
            assert!(j >= 0.0 && j < 0.01 * mean, "{name}: {k}.{q} = {j:e}");
        }
        let h: u64 = s["tie"]["histogram"]["counts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c.as_u64().unwrap())
            .sum();
        assert_eq!(h, s["edges"].as_u64().unwrap());
        // all edges of the run from the settle time on; that time is itself one of them
        let from = s["settle_time"].as_f64().unwrap();
        let near = |a: f64| (a - from).abs() <= 1e-9 * mean;
        assert!(t.iter().any(|t| near(*t)), "{name}: {from:e} is no edge");
        let after = t.iter().filter(|t| **t > from || near(**t)).count();
        assert_eq!(h as usize, after, "{name}: edges after settling");
        assert!(h >= 5, "{name}: {h} edges after settling");
        // text output: .meas-style lines
        let (code, txt, _) = analyze(&["jitter", raw.to_str().unwrap(), sig, "--level", level]);
        assert_eq!(code, 0);
        assert!(txt.contains(&format!("period_jitter_rms({sig})=")), "{txt}");
    }
    // usage and negative results: --data without --freq is a usage error; a level the signal
    // never reaches is a failed result (exit 9 with --fail, 0 without)
    let raw = dir.join("ring_osc.raw");
    let r = raw.to_str().unwrap();
    let (code, _, err) = analyze(&["jitter", r, "V(c1)", "--data"]);
    assert_eq!(code, 2, "{err}");
    let (code, _, err) = analyze(&["jitter", r, "V(c1)", "--level", "9", "--fail"]);
    assert_eq!(code, 9, "{err}");
    assert!(err.contains("too few edges"), "{err}");
    let (code, _, _) = analyze(&["jitter", r, "V(c1)", "--level", "9"]);
    assert_eq!(code, 0);
    std::fs::remove_dir_all(&dir).ok();
}

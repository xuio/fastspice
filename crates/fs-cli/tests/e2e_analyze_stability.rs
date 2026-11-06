//! `fastspice analyze stability` end to end: a two-pole loop (inverting gain A, poles at
//! f1 = 1 / (2 pi R1 C1) = 100 Hz and f2 = 100 kHz, ideal buffers) closed through a series
//! injection source, stepped A = 1000 / 100. The loop gain is T = -V(out)/V(fb) =
//! A / ((1 + jf/f1)(1 + jf/f2)); the AC solution of the linear deck is exact, so the crossover
//! and phase margin are checked against the closed form (bisection on |T| = 1): crossover to
//! 1e-3 relative, PM to 0.05 deg at 100 points / decade (log-f interpolation error).
//! Also: ratio and --negate, a deck as the source, text output, --fail, and the exit codes.

#![allow(clippy::disallowed_methods)] // closed form in std f64 (test only)

mod common;
use fs_spec::OutputTimeout as _;
use std::path::{Path, PathBuf};
use std::process::Command;

const DECK: &str = "* analyze stability e2e: two-pole loop, series injection\n.param A=1000\n\
E1 n1 0 0 fb {A}\nR1 n1 n2 1k\nC1 n2 0 {1/(2*pi*1k*100)}\nE2 n3 0 n2 0 1\nR2 n3 out 1k\n\
C2 out 0 {1/(2*pi*1k*100k)}\nVinj fb out 0 AC 1\n\
.step param A list 1000 100\n.ac dec 100 1 10meg\n.end\n";

fn deck(dir: &Path) -> PathBuf {
    let d = dir.join("loop2.net");
    std::fs::write(&d, DECK).unwrap();
    d
}

fn run(cmd: &[&str]) -> (i32, String, String) {
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .args(cmd)
        .output_timeout()
        .expect("spawn fastspice");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// Closed form: (crossover Hz, PM deg) of A / ((1 + jf/100)(1 + jf/100k)).
fn closed_form(a: f64) -> (f64, f64) {
    let mag = |f: f64| a / ((1.0 + (f / 100.0).powi(2)) * (1.0 + (f / 1e5).powi(2))).sqrt();
    let (mut lo, mut hi) = (1.0f64, 1e7f64);
    for _ in 0..200 {
        let m = (lo * hi).sqrt();
        if mag(m) > 1.0 { lo = m } else { hi = m }
    }
    let fc = (lo * hi).sqrt();
    let ph = -(fc / 100.0).atan() - (fc / 1e5).atan();
    (fc, 180.0 + ph.to_degrees())
}

#[test]
fn stability_on_a_stepped_two_pole_loop() {
    let dir = std::env::temp_dir().join(format!("fs-e2e-stab-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let d = deck(&dir);
    let dd = d.to_str().unwrap();
    // a deck as the source: simulated first
    let (code, out, err) = run(&[
        "analyze",
        "stability",
        dd,
        "-V(out)/V(fb)",
        "--json",
        "--no-ltspice-lib",
    ]);
    assert_eq!(code, 0, "{err}");
    let j: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(j["kind"], "stability");
    assert_eq!(j["options"]["trace"], "-V(out)/V(fb)");
    let runs = j["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 2);
    // runs in .step order (the list sorted: a=100, a=1000), labels from the .log
    let labels: Vec<&str> = runs.iter().map(|r| r["label"].as_str().unwrap()).collect();
    assert_eq!(labels, ["a=100", "a=1000"]);
    for (run, a) in runs.iter().zip([100.0, 1000.0]) {
        assert_eq!(run["status"], "ok", "{run}");
        let (fc, pm) = closed_form(a);
        let l = &run["loop"];
        let got_fc = l["crossover_freq"].as_f64().unwrap();
        let got_pm = l["phase_margin"].as_f64().unwrap();
        assert!(
            ((got_fc - fc) / fc).abs() < 1e-3,
            "A={a}: fc {got_fc} vs {fc}"
        );
        assert!((got_pm - pm).abs() < 0.05, "A={a}: PM {got_pm} vs {pm}");
        // two poles: the phase never reaches -180, no gain margin (null + notice)
        assert!(l["gain_margin"].is_null());
        assert!(run["notices"].to_string().contains("never reaches -180"));
        assert_eq!(run["pass"], true);
        assert!(run["closed_loop"]["bw_freq"].as_f64().unwrap() > 0.9 * fc);
    }
    let raw = dir.join("loop2.raw");
    let r = raw.to_str().unwrap();
    // the positive ratio: positive feedback at DC is flagged
    let (code, _, err) = run(&["analyze", "stability", r, "V(out)/V(fb)"]);
    assert_eq!(code, 0);
    assert!(err.contains("--negate"), "{err}");
    // --denom + --negate equals the shorthand; text output; --steps
    let (code, out, _) = run(&[
        "analyze",
        "stability",
        r,
        "--signal",
        "V(out)",
        "--denom",
        "V(fb)",
        "--negate",
        "--steps",
        "2",
    ]);
    assert_eq!(code, 0);
    assert!(out.contains("phase_margin(-V(out)/V(fb))="), "{out}");
    assert!(
        out.contains("gain_margin(-V(out)/V(fb)): not found"),
        "{out}"
    );
    // a threshold not met: exit 9 only with --fail
    let (code, _, _) = run(&["analyze", "stability", r, "-V(out)/V(fb)", "--min-pm", "80"]);
    assert_eq!(code, 0);
    let (code, _, _) = run(&[
        "analyze",
        "stability",
        r,
        "-V(out)/V(fb)",
        "--min-pm",
        "80",
        "--fail",
    ]);
    assert_eq!(code, 9);
    // usage / I/O
    let (code, _, err) = run(&["analyze", "stability", r, "V(nope)"]);
    assert_eq!(code, 2, "{err}");
    assert!(err.contains("no trace V(nope)"), "{err}");
    let missing = dir.join("missing.raw");
    let (code, _, _) = run(&["analyze", "stability", missing.to_str().unwrap(), "V(out)"]);
    assert_eq!(code, 4);
    let (code, out, _) = run(&["analyze", "stability", "--help"]);
    assert_eq!(code, 0);
    assert!(out.contains("--min-pm"));
    // a transient-only raw has no AC sweep: exit 4
    let tran = dir.join("tran.net");
    std::fs::write(&tran, "* tran\nV1 a 0 1\nR1 a 0 1k\n.tran 1u\n.end\n").unwrap();
    let (code, _, err) = run(&[
        "analyze",
        "stability",
        tran.to_str().unwrap(),
        "V(a)",
        "--no-ltspice-lib",
    ]);
    assert_eq!(code, 4, "{err}");
    assert!(err.contains("no AC sweep"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}

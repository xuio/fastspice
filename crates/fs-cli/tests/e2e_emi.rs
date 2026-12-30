//! `fastspice emi` end to end: simulate a stepped 1 MHz sine into 50 ohm with
//! `fastspice -b`, then run the receiver on the raw: the 1 mV peak run (57 dBuV, over the
//! 56 dBuV Class B QP limit) FAILs, the 0.1 mV step (37 dBuV) PASSes; JSON / CSV / text outputs,
//! `.step` labels from the log, `--fail-on-limit` exit codes, and the resolution notice: with
//! 20 ns steps (resolved to 25 MHz) the passing step is INCOMPLETE, never PASS.

mod common;
use fs_spec::OutputTimeout as _;
use std::path::{Path, PathBuf};
use std::process::Command;

fn sim(dir: &Path, maxstep: &str) -> PathBuf {
    let deck = dir.join(format!("emi_{maxstep}.net"));
    std::fs::write(
        &deck,
        format!(
            "* emi e2e: 1 MHz sine into 50 ohm\n.param A=1m\nV1 a 0 SIN(0 {{A}} 1Meg)\nR1 a 0 50\n\
             .step param A list 1m 0.1m\n.tran 0 1m 0 {maxstep}\n.end\n"
        ),
    )
    .unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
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

fn emi(args: &[&str]) -> (i32, String, String) {
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("emi")
        .args(args)
        .output_timeout()
        .expect("spawn fastspice emi");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn emi_receiver_on_a_stepped_raw() {
    let dir = std::env::temp_dir().join(format!("fs-e2e-emi-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let raw = sim(&dir, "10n");
    let r = raw.to_str().unwrap();

    // JSON: verdicts per step, rows, labels, resolution
    let (code, out, err) = emi(&[r, "V(a)", "--json"]);
    assert_eq!(code, 0, "{err}");
    let j: serde_json::Value = serde_json::from_str(&out).expect("valid JSON");
    assert_eq!(j["format"], "fastspice-emi-1");
    assert_eq!(j["verdict"], "FAIL");
    let runs = j["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 2);
    // .step list values run in ascending order (as LTspice): run 1 is 0.1 mV, run 2 is 1 mV
    assert_eq!(runs[0]["label"], "a=0.0001");
    assert_eq!(runs[1]["label"], "a=0.001");
    let l0 = &runs[1]["lines"][0];
    let l1 = &runs[0]["lines"][0];
    assert_eq!(
        (l0["name"].as_str(), l0["unit"].as_str()),
        (Some("V(a)"), Some("dBuV"))
    );
    assert_eq!(l0["verdict"], "FAIL");
    assert_eq!(l1["verdict"], "PASS", "{l1}");
    assert!(l1["notices"].as_array().unwrap().is_empty(), "{l1}");
    let res = l0["resolution"]["f_resolved"].as_f64().unwrap();
    assert!(res >= 49e6, "10 ns steps resolve 50 MHz: {res}");
    // the worst row: the 1 MHz line, re-tuned, about 57 dBuV on QP and AVG
    let row = l0["rows"]
        .as_array()
        .unwrap()
        .iter()
        .min_by(|a, b| {
            let m = |r: &serde_json::Value| r["qp_margin"].as_f64().unwrap();
            m(a).partial_cmp(&m(b)).unwrap()
        })
        .unwrap()
        .clone();
    let f = row["f"].as_f64().unwrap();
    assert!((f - 1e6).abs() <= 600.0, "worst row at {f}");
    for k in ["qp", "avg"] {
        let v = row[k].as_f64().unwrap();
        assert!((v - 56.99).abs() < 0.1, "{k} {v}");
    }
    assert_eq!(row["pass"], false);

    // --fail-on-limit: exit 7 on FAIL; the passing step alone exits 0
    assert_eq!(emi(&[r, "V(a)", "--fail-on-limit"]).0, 7);
    assert_eq!(emi(&[r, "V(a)", "--fail-on-limit", "--steps", "1"]).0, 0);

    // text and CSV
    let (code, out, _) = emi(&[r, "V(a)", "--steps", "2"]);
    assert_eq!(code, 0);
    assert!(
        out.contains("step 2 (a=0.001)  V(a)  [dBuV]  verdict FAIL"),
        "{out}"
    );
    assert!(out.contains("verdict: FAIL"), "{out}");
    let (code, out, _) = emi(&[r, "V(a)", "--csv"]);
    assert_eq!(code, 0);
    assert!(out.starts_with("step,label,line,f_hz,qp,"), "{out}");
    assert!(out.lines().count() > 2);

    // usage errors: missing trace, unknown option, missing raw
    assert_eq!(emi(&[r, "V(nope)"]).0, 2);
    assert_eq!(emi(&[r, "V(a)", "--bogus"]).0, 2);
    assert_eq!(
        emi(&[dir.join("missing.raw").to_str().unwrap(), "V(a)"]).0,
        4
    );
    let (code, out, _) = emi(&["--help"]);
    assert_eq!(code, 0);
    assert!(out.contains("--fail-on-limit"));

    // --jobs changes only the speed: the runs side by side (2 tasks), the pre-scan
    // split inside one measurement (--steps 1) and both at once give byte-identical output
    for base in [
        &[r, "V(a)", "--json", "--scan"][..],
        &[r, "V(a)", "--json", "--scan", "--steps", "1"],
    ] {
        let one = emi(&[base, &["--jobs", "1"]].concat());
        assert_eq!(one.0, 0, "{}", one.2);
        for j in ["2", "3", "8", "auto"] {
            let many = emi(&[base, &["-j", j]].concat());
            assert_eq!(many, one, "--jobs {j} differs from --jobs 1 ({base:?})");
        }
    }
    assert_eq!(emi(&[r, "V(a)", "--jobs", "0"]).0, 2);

    // 20 ns steps resolve only 25 MHz: the passing step is INCOMPLETE (exit 8), loudly
    let raw20 = sim(&dir, "20n");
    let r20 = raw20.to_str().unwrap();
    let (code, out, err) = emi(&[r20, "V(a)", "--steps", "1", "--fail-on-limit"]);
    assert_eq!(code, 8, "{out}\n{err}");
    assert!(err.contains("UNDERSAMPLED"), "{err}");
    assert!(err.contains("INCOMPLETE"), "{err}");
    assert!(out.contains("verdict: INCOMPLETE"), "{out}");
    assert!(!out.contains("verdict: PASS"), "{out}");
    // the default class has AVG limits: no avg_verdict field (leaves it unchanged)
    let (_, out, _) = emi(&[r, "V(a)", "--json"]);
    assert!(!out.contains("avg_verdict"), "{out}");
    std::fs::remove_dir_all(&dir).ok();
}

/// `--limits iec61000-6-3-lf` (IEC 61000-6-3:2026 Table 4 below 150 kHz, QP only) on a
/// stepped 30 kHz sine into 50 ohm over 40 ms: the auto bands scan band A only (200 Hz RBW), the
/// 1 V peak step (117 dBuV, over the ~113.1 dBuV QP limit at 30 kHz) FAILs, the 0.1 V step
/// (97 dBuV) PASSes on QP, the AVG verdict is N/A (no AVG limit, never PASS by absence); a
/// window shorter than 25 ms or AVG alone is INCOMPLETE.
#[test]
fn emi_iec61000_6_3_lf_band_a() {
    let dir = std::env::temp_dir().join(format!("fs-e2e-emi-lf-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join("emi_lf.net");
    std::fs::write(
        &deck,
        "* emi e2e: 30 kHz sine into 50 ohm\n.param A=1\nV1 a 0 SIN(0 {A} 30k)\nR1 a 0 50\n\
         .step param A list 1 0.1\n.tran 0 40m 0 1u\n.end\n",
    )
    .unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .arg("--no-ltspice-lib")
        .output_timeout()
        .expect("spawn fastspice");
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let raw = deck.with_extension("raw");
    let r = raw.to_str().unwrap();
    let lf = ["--limits", "iec61000-6-3-lf"];

    let (code, out, err) = emi(&[&[r, "V(a)", "--json"][..], &lf].concat());
    assert_eq!(code, 0, "{err}");
    let j: serde_json::Value = serde_json::from_str(&out).expect("valid JSON");
    assert_eq!(j["limits"], "iec61000-6-3-lf");
    assert_eq!(j["verdict"], "FAIL");
    let runs = j["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 2);
    for (run, want) in [(&runs[0], "PASS"), (&runs[1], "FAIL")] {
        let l = &run["lines"][0];
        assert_eq!(l["verdict"], want, "{l}");
        assert_eq!(l["avg_verdict"], "N/A", "{l}");
        assert_eq!(l["bands"], serde_json::json!(["A"]), "{l}");
        assert!(l["skipped"].as_array().unwrap().is_empty(), "{l}");
        for w in l["worst"].as_array().unwrap() {
            assert_eq!(w["det"], "QP", "no AVG worst margin: {l}");
        }
        let rows = l["rows"].as_array().unwrap();
        assert!(!rows.is_empty(), "{l}");
        for row in rows {
            assert!(row["avg"].is_f64(), "AVG still read: {row}");
            assert!(
                row["avg_limit"].is_null() && row["avg_margin"].is_null(),
                "{row}"
            );
            let f = row["f"].as_f64().unwrap();
            assert!((9e3..=150e3).contains(&f), "{row}");
        }
    }
    // the failing row: the 30 kHz tone, ~117 dBuV QP against the log-f interpolated limit
    let row = runs[1]["lines"][0]["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["pass"] == false)
        .unwrap()
        .clone();
    let f = row["f"].as_f64().unwrap();
    assert!((f - 30e3).abs() <= 100.0, "{row}");
    let qp = row["qp"].as_f64().unwrap();
    assert!((qp - 116.99).abs() < 0.2, "{row}");
    let lim = 120.5 - 10.5 * fs_libm::log10(f / 9e3) / fs_libm::log10(50e3 / 9e3);
    assert!(
        (row["qp_limit"].as_f64().unwrap() - lim).abs() < 1e-9,
        "{row}"
    );

    // text: band A, the N/A AVG verdict
    let (code, out, _) = emi(&[&[r, "V(a)", "--steps", "1"][..], &lf].concat());
    assert_eq!(code, 0);
    assert!(out.contains("IEC 61000-6-3:2026 9-150 kHz"), "{out}");
    assert!(out.contains("bands A"), "{out}");
    assert!(out.contains("AVG verdict: N/A"), "{out}");
    assert!(out.contains("verdict: PASS"), "{out}");

    // too short for band A (< 25 ms): skipped loudly, INCOMPLETE (exit 8), never PASS
    let (code, out, err) = emi(&[
        &[r, "V(a)", "--steps", "1", "--to", "10m", "--fail-on-limit"][..],
        &lf,
    ]
    .concat());
    assert_eq!(code, 8, "{out}\n{err}");
    assert!(
        out.contains("band A not scanned (window too short)"),
        "{out}"
    );
    assert!(out.contains("verdict: INCOMPLETE"), "{out}");
    // AVG alone is not judged by a QP-only class: INCOMPLETE
    let (code, out, err) = emi(&[
        &[r, "V(a)", "--steps", "1", "--det", "avg", "--fail-on-limit"][..],
        &lf,
    ]
    .concat());
    assert_eq!(code, 8, "{out}\n{err}");
    assert!(err.contains("needs band A and QP"), "{err}");
    std::fs::remove_dir_all(&dir).ok();
}

/// The limits that are data: another class on the same trace, and names that cannot be used here.
#[test]
fn emi_limits_from_tables() {
    let dir = std::env::temp_dir().join(format!("fs-e2e-emi-tab-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let raw = sim(&dir, "10n");
    let r = raw.to_str().unwrap();
    // class B of CISPR 11 is class B of CISPR 32
    let margins = |limits: &str| {
        let (code, out, err) = emi(&[r, "V(a)", "--limits", limits, "--json"]);
        assert_eq!(code, 0, "{err}");
        let j: serde_json::Value = serde_json::from_str(&out).unwrap();
        (j["runs"][0]["lines"][0]["rows"].clone(), err)
    };
    let (b, quiet) = margins("cispr32b");
    let (t, said) = margins("cispr11b");
    assert_eq!(b, t);
    assert!(
        !quiet.contains("UNCONFIRMED") && !said.contains("UNCONFIRMED"),
        "{said}"
    );
    for (limits, want) in [
        (
            "cispr32b-telecom-current",
            "they are in dBuA, and no trace is",
        ),
        ("cispr32b-radiated", "'fastspice emc'"),
        ("iec61000-6-4", "not in fastspice yet"),
        ("fcc", "cispr14-1-ports"),
    ] {
        let (code, _, err) = emi(&[r, "V(a)", "--limits", limits]);
        assert_eq!(code, 2, "{limits}");
        assert!(err.contains(want), "{limits}: {err}");
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// 9 to 150 kHz with the network of 50 ohm || (50 uH + 5 ohm) in the deck: 1 mA rms at 20 kHz and 2 mA at
/// 100 kHz are current times impedance (7.25 and 25.11 ohm) on the quasi-peak detector of band A. And in band B pulses
/// of 1 kHz read 0.6 dB less on the detector that meets the pulse table of CISPR 16-1-1 than on the one up to 1.1.0.
#[test]
fn emi_below_150_khz() {
    let dir = std::env::temp_dir().join(format!("fs-e2e-emi-a-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let raw = |name: &str, text: &str| {
        let deck = dir.join(name);
        std::fs::write(&deck, text).unwrap();
        let out = Command::new(fs_spec::bin_exe!("fastspice"))
            .args(["-b", "--no-ltspice-lib"])
            .arg(&deck)
            .output_timeout()
            .expect("spawn fastspice");
        assert_eq!(out.status.code(), Some(0));
        deck.with_extension("raw").to_str().unwrap().to_string()
    };
    let rows = |args: &[&str]| {
        let (code, out, err) = emi(args);
        assert_eq!(code, 0, "{err}");
        let j: serde_json::Value = serde_json::from_str(&out).unwrap();
        (
            j["verdict"].clone(),
            j["runs"][0]["lines"][0]["rows"].clone(),
        )
    };
    let r = raw(
        "lisn.net",
        "* lisn\nI1 0 a SINE(0 1.41421356m 20k)\nI2 0 a SINE(0 2.82842712m 100k)\nR1 a 0 50\nL1 a b 50u Rser=0\nR2 b 0 5\n.tran 0 40m 0 0.5u\n.end\n",
    );
    let (verdict, l) = rows(&[
        &r,
        "V(a)",
        "--limits",
        "iec61000-6-3",
        "--band",
        "A",
        "--period",
        "40m",
        "--json",
    ]);
    assert_eq!(verdict, "FAIL");
    let db = |v: f64| 20.0 * fs_libm::log10(v / 1e-6);
    for (f, want, limit) in [
        (20e3, db(7.25e-3), 115.61),
        (100e3, db(2.0 * 25.11e-3), 88.86),
    ] {
        let row = (l.as_array().unwrap().iter())
            .find(|r| (r["f"].as_f64().unwrap() / f - 1.0).abs() < 0.01)
            .unwrap_or_else(|| panic!("{f}: {l}"));
        assert!(
            (row["qp"].as_f64().unwrap() - want).abs() < 0.2,
            "{row} {want}"
        );
        assert!(
            (row["qp_limit"].as_f64().unwrap() - limit).abs() < 0.1,
            "{row}"
        );
    }
    let r = raw(
        "pulses.net",
        "* pulses\nV1 a 0 PULSE(0 1 500u 2u 2u 8u)\nR1 a 0 50\n.tran 0 1m 0 1u\n.end\n",
    );
    let top = |more: &[&str]| {
        let all = [
            &[
                &r, "V(a)", "--limits", "cispr32b", "--period", "1m", "--json",
            ][..],
            more,
        ]
        .concat();
        rows(&all).1[0]["qp"].as_f64().unwrap()
    };
    let (new, old) = (top(&[]), top(&["--qp-model", "exponential"]));
    assert_eq!(new, top(&["--qp-model", "diode"]));
    assert!((0.4..0.8).contains(&(old - new)), "{new} {old}");
    std::fs::remove_dir_all(&dir).ok();
}

/// A line of 290 uV (peak) = 46.24 dBuV at 1.73405 MHz against 46, in windows that end somewhere in its cycle
/// Joined to a ring the window read 45.6 to 46.2 dBuV, a PASS in most of them.
#[test]
fn emi_a_line_that_does_not_fit_the_window() {
    let dir = std::env::temp_dir().join(format!("fs_e2e_emi_fit_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join("line.net");
    std::fs::write(
        &deck,
        "* a line\nV1 a 0 SIN(0 290u 1734050)\nR1 a 0 50\n.tran 0 0.5604m 0 10n\n.end\n",
    )
    .unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .args(["-b", "--no-ltspice-lib"])
        .arg(&deck)
        .output_timeout()
        .expect("spawn fastspice");
    assert_eq!(out.status.code(), Some(0));
    let raw = deck.with_extension("raw");
    let raw = raw.to_str().unwrap();
    for to in ["560u", "560.1u", "560.2u", "560.3u", "560.4u"] {
        let args = [raw, "V(a)", "--limits", "cispr32b", "--to", to, "--json"];
        let (code, out, err) = emi(&args);
        let j: serde_json::Value =
            serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e} {err}"));
        assert_eq!(
            (code, &j["verdict"]),
            (0, &"FAIL".into()),
            "{to}: {out}{err}"
        );
        let lines = &j["runs"][0]["lines"][0];
        let worst = (lines["rows"].as_array().unwrap().iter())
            .map(|r| r["avg"].as_f64().unwrap())
            .fold(f64::NEG_INFINITY, fs_spec::fmax);
        assert!((worst - 46.24).abs() < 0.03, "{to}: {worst} {out}");
        // somebody says that the window is one period
        let (code, out, err) = emi(&[&args[..], &["--period", to]].concat());
        assert!(
            code == 0 && !out.contains("\"verdict\":\"PASS\""),
            "{to}: {out}{err}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Two lines 450 Hz apart, 261 and 235 uV (peak), in a window of 560 us around the weakest point of
/// their beat. Their average is 47 dBuV; the window reads about 10 dB less, a PASS against
/// 46 without a word.
#[test]
fn emi_a_part_of_a_slow_beat() {
    let dir = std::env::temp_dir().join(format!("fs_e2e_emi_beat_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join("beat.net");
    // weakest at 280 us
    let turn = 180.0 - 360.0 * 450.0 * 280e-6;
    std::fs::write(
        &deck,
        format!(
            "* a beat\nV1 a 0 SIN(0 261u 1734k)\nV2 b a SIN(0 235u 1734450 0 0 {turn})\nR1 b 0 50\n\
             .tran 0 4.45m 0 10n\n.end\n"
        ),
    )
    .unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .args(["-b", "--no-ltspice-lib"])
        .arg(&deck)
        .output_timeout()
        .expect("spawn fastspice");
    assert_eq!(out.status.code(), Some(0));
    let raw = deck.with_extension("raw");
    let run = |to: &str| {
        let args = [raw.to_str().unwrap(), "V(b)", "--limits", "cispr32b"];
        let (code, out, err) = emi(&[&args[..], &["--to", to, "--json"]].concat());
        assert_eq!(code, 0, "{out}{err}");
        let j: serde_json::Value = serde_json::from_str(&out).unwrap();
        (j["verdict"].as_str().unwrap().to_string(), err)
    };
    let (verdict, err) = run("560u");
    assert_eq!(verdict, "INCOMPLETE", "{err}");
    assert!(err.contains("changes slowly inside the window"), "{err}");
    // two beats
    let (verdict, err) = run("4.4444m");
    assert_eq!(verdict, "FAIL", "{err}");
    std::fs::remove_dir_all(&dir).ok();
}

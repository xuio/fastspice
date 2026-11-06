//! `fastspice analyze distortion | noise` end to end against LTspice 17.2.4:
//!
//! * distortion on the LTspice raws of the `.four` probes (`tests/fixtures/ltspice/meas/
//!   four_{b2,b3,g10,sq}.raw`) against the Fourier tables of their logs: every harmonic's
//!   amplitude within 5e-4 of the fundamental (the table prints 4 digits), phases within 0.01 deg
//!   (2 decimals), THD (orders 2..N) = LTspice's "Partial Harmonic Distortion" and THD+N (all
//!   bins but DC and the fundamental; the waveforms are noiseless) = its "Total Harmonic
//!   Distortion" within 2e-5 relative. Measured: amplitudes <= 3.3e-4,
//!   phases <= 0.005 deg, THD <= 6.6e-6, THD+N <= 6.6e-6. The `.four 1k 3 -1` block (N-Period
//!   5.30: not whole periods) is not comparable and skipped;
//! * distortion of fastspice's own run of `tests/decks/meas/four_l1.net` (a deck as the source)
//!   against fastspice's `.four` in its log (4 digits) and LTspice's THD (13.530423 % partial,
//!   13.614075 % total, `four_l1.log`) within the simulators' difference (1e-3 relative);
//! * noise of a `.noise` spectrum: `tests/decks/noise/nz_rc.net` simulated by fastspice, band RMS
//!   = LTspice's `.meas noise INTEG` (a1, a2 FROM 100 TO 30k, a3 of V(inoise)) within 2e-5;
//! * Welch band RMS of a two-sine transient (closed form, 1 %), two-tone IMD3 of a cubic
//!   (closed form, 0.05 dB), and the exit codes 2 / 4 / 9.
//!
//! Skips when the decks are not present (nix build without `tests/`).

#![allow(clippy::disallowed_methods)] // closed forms in std f64 (test only)

mod common;
use fs_spec::OutputTimeout as _;
use std::path::{Path, PathBuf};
use std::process::Command;

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

fn run(args: &[&str]) -> (i32, String, String) {
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .args(args)
        .output_timeout()
        .expect("spawn fastspice");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn json(args: &[&str]) -> serde_json::Value {
    let mut a = args.to_vec();
    a.push("--json");
    let (code, out, err) = run(&a);
    assert_eq!(code, 0, "fastspice {}: {err}", args.join(" "));
    serde_json::from_str(&out).unwrap()
}

/// One Fourier table of a `.four` log: N-Period, trace, (amplitude, phase deg) per order,
/// partial and total THD (fractions).
#[derive(Debug, Default)]
struct Four {
    nper: String,
    trace: String,
    h: Vec<(f64, f64)>,
    partial: f64,
    total: f64,
}

fn four_blocks(log: &str) -> Vec<Four> {
    let mut out: Vec<Four> = vec![];
    let mut nper = String::from("1");
    for l in log.lines().map(str::trim) {
        if let Some(n) = l.strip_prefix("N-Period=") {
            nper = n.to_string();
        } else if let Some(t) = l.strip_prefix("Fourier components of ") {
            out.push(Four {
                nper: nper.clone(),
                trace: t.trim().to_string(),
                ..Four::default()
            });
        } else if let Some(b) = out.last_mut() {
            // "31.527412%", a current's line also " PF=0.383884"
            let pct = |s: &str| {
                let v = s.split_whitespace().next().unwrap_or("");
                v.trim_end_matches('%').parse::<f64>().unwrap() / 100.0
            };
            if let Some(v) = l.strip_prefix("Partial Harmonic Distortion:") {
                b.partial = pct(v);
            } else if let Some(v) = l.strip_prefix("Total Harmonic Distortion:") {
                b.total = pct(v);
            } else {
                let w: Vec<&str> = l.split_whitespace().collect();
                if w.len() == 6 && w[0].parse::<usize>().is_ok() {
                    let ph = w[4].trim_end_matches('°').parse::<f64>();
                    if let (Ok(a), Ok(p)) = (w[2].parse::<f64>(), ph) {
                        b.h.push((a, p));
                    }
                }
            }
        }
    }
    out
}

fn rel(a: f64, b: f64) -> f64 {
    (a - b).abs() / b.abs()
}

/// Our harmonic table (fundamental first) vs a `.four` table: (max |dA| / A1, max phase
/// difference deg over the components above 1e-3 A1).
fn table_diff(s: &serde_json::Value, b: &Four) -> (f64, f64) {
    let mut comps = vec![&s["fundamental"]];
    comps.extend(s["harmonics"].as_array().unwrap());
    assert_eq!(comps.len(), b.h.len(), "{}", b.trace);
    let a1 = b.h[0].0;
    let (mut da, mut dp) = (0.0f64, 0.0f64);
    for (c, &(a, p)) in comps.iter().zip(&b.h) {
        da = da.max((c["amplitude"].as_f64().unwrap() - a).abs() / a1);
        if a > 1e-3 * a1 {
            let d = (c["phase"].as_f64().unwrap() - p + 180.0).rem_euclid(360.0) - 180.0;
            dp = dp.max(d.abs());
        }
    }
    (da, dp)
}

#[test]
fn distortion_matches_ltspice_four_on_its_raws() {
    let dir = root().join("tests/fixtures/ltspice/meas");
    let mut checked = 0;
    for name in ["four_b2", "four_b3", "four_g10", "four_sq"] {
        let Some(log) = fs_spec::read_test_input(dir.join(format!("{name}.log"))) else {
            return;
        };
        let raw = dir.join(format!("{name}.raw"));
        let raw = raw.to_str().unwrap();
        for b in four_blocks(&log) {
            let Ok(np) = b.nper.parse::<usize>() else {
                continue; // N-Period 5.30 (.four ... -1): not whole periods
            };
            let n = b.h.len().to_string();
            let np = np.to_string();
            let j = json(&[
                "analyze",
                "distortion",
                raw,
                &b.trace,
                "--freq",
                "1k",
                "--harmonics",
                &n,
                "--cycles",
                &np,
            ]);
            let s = &j["runs"][0]["signals"][0];
            let (da, dp) = table_diff(s, &b);
            let what = format!("{name} {} np {np} N {n}", b.trace);
            assert!(da <= 5e-4, "{what}: amplitude {da:e} of A1");
            assert!(dp <= 0.01, "{what}: phase {dp} deg");
            let thd = s["thd"].as_f64().unwrap();
            let thd_n = s["thd_n"].as_f64().unwrap();
            assert!(
                rel(thd, b.partial) <= 2e-5,
                "{what}: THD {thd} vs {}",
                b.partial
            );
            assert!(
                rel(thd_n, b.total) <= 2e-5,
                "{what}: THD+N {thd_n} vs {}",
                b.total
            );
            checked += 1;
        }
    }
    assert_eq!(checked, 8, "LTspice .four tables compared");
}

/// Copy of a public deck in a fresh temp dir.
fn deck_copy(rel_path: &str, tag: &str) -> Option<(PathBuf, PathBuf)> {
    let text = fs_spec::read_test_input(root().join(rel_path))?;
    let dir = std::env::temp_dir().join(format!("fs-e2e-dsp-{tag}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(Path::new(rel_path).file_name().unwrap());
    std::fs::write(&deck, text).unwrap();
    Some((dir, deck))
}

#[test]
fn distortion_of_a_simulated_deck_matches_four() {
    let Some((dir, deck)) = deck_copy("tests/decks/meas/four_l1.net", "l1") else {
        return;
    };
    let d = deck.to_str().unwrap();
    let j = json(&[
        "analyze",
        "distortion",
        d,
        "V(b)",
        "--freq",
        "1k",
        "--cycles",
        "1",
        "--harmonics",
        "4",
    ]);
    let s = &j["runs"][0]["signals"][0];
    // fastspice's own .four of the same run (4 printed digits)
    let log = fs_out::log::decode_log(&std::fs::read(deck.with_extension("log")).unwrap());
    let ours = four_blocks(&log);
    assert_eq!(ours.len(), 1, "{log}");
    let (da, dp) = table_diff(s, &ours[0]);
    assert!(da <= 5e-4 && dp <= 0.01, "vs fastspice .four: {da:e} {dp}");
    assert!(rel(s["thd"].as_f64().unwrap(), ours[0].partial) <= 2e-5);
    // LTspice four_l1.log: 13.530423 % partial, 13.614075 % total
    let (thd, thd_n) = (s["thd"].as_f64().unwrap(), s["thd_n"].as_f64().unwrap());
    assert!(rel(thd, 0.13530423) <= 1e-3, "THD {thd}");
    assert!(rel(thd_n, 0.13614075) <= 1e-3, "THD+N {thd_n}");
    // text output and --fail on a good result
    let (code, out, _) = run(&["analyze", "distortion", d, "V(b)", "--freq", "1k", "--fail"]);
    assert_eq!(code, 0);
    assert!(out.contains("thd"), "{out}");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn noise_band_integration_matches_ltspice_integ() {
    let Some((dir, deck)) = deck_copy("tests/decks/noise/nz_rc.net", "nz") else {
        return;
    };
    let (code, _, err) = run(&["-b", deck.to_str().unwrap()]);
    assert_eq!(code, 0, "{err}");
    let raw = deck.with_extension("raw");
    let raw = raw.to_str().unwrap();
    // LTspice .meas noise: a1 INTEG V(onoise), a2 ... FROM 100 TO 30k, a3 INTEG V(inoise)
    for (sig, band, lt) in [
        ("V(onoise)", None, 6.49278e-07),
        ("V(onoise)", Some("100,30k"), 6.26164e-07),
        ("V(inoise)", None, 1.28748e-05),
    ] {
        let mut a = vec!["analyze", "noise", raw, sig];
        if let Some(b) = band {
            a.extend(["--band", b]);
        }
        let j = json(&a);
        assert_eq!(j["options"]["input"], "noise_spectrum");
        let rms = j["runs"][0]["signals"][0]["bands"][0]["rms"]
            .as_f64()
            .unwrap();
        assert!(
            rel(rms, lt) <= 2e-5,
            "{sig} {band:?}: {rms:e} vs LTspice {lt:e}"
        );
    }
    // time limits on a spectrum: a per-signal error; --fail -> 9
    let (code, _, err) = run(&["analyze", "noise", raw, "V(onoise)", "--to", "1m", "--fail"]);
    assert_eq!(code, 9, "{err}");
    // distortion needs a transient: 4
    let (code, _, err) = run(&["analyze", "distortion", raw, "V(onoise)"]);
    assert_eq!(code, 4, "{err}");
    std::fs::remove_dir_all(&dir).ok();
}

const TWO_SINE: &str = "* analyze dsp e2e: two sines and a cubic\n\
B1 a 0 V=0.3*sin(2*pi*10k*time)+0.1*sin(2*pi*37k*time)\n\
B2 x 0 V=0.5*cos(2*pi*10k*time)+0.5*cos(2*pi*11k*time)\n\
B3 y 0 V=V(x)+0.1*V(x)**3\n\
R1 a 0 1k\nR2 x 0 1k\nR3 y 0 1k\n\
.tran 0 10m 0 0.2u\n.options plotwinsize=0\n.end\n";

/// The raw is piecewise linear between the engine's points (power factor (2 + cos wh) / 3 at
/// step h): with dtmax 1 us the 37 kHz band read -1.9 %, so the deck uses 0.2 us and
/// the 1 % bound is the Welch estimate's.
#[test]
fn welch_band_rms_and_two_tone_imd() {
    let dir = std::env::temp_dir().join(format!("fs-e2e-dsp-2s-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join("twosine.net");
    std::fs::write(&deck, TWO_SINE).unwrap();
    let d = deck.to_str().unwrap();
    let j = json(&[
        "analyze",
        "noise",
        d,
        "V(a)",
        "--fs",
        "1meg",
        "--band",
        "5k,15k",
        "--band",
        "30k,45k",
        "--no-ltspice-lib",
    ]);
    assert_eq!(j["options"]["input"], "transient");
    let b = &j["runs"][0]["signals"][0]["bands"];
    let r1 = b[0]["rms"].as_f64().unwrap();
    let r2 = b[1]["rms"].as_f64().unwrap();
    assert!(rel(r1, 0.3 / 2f64.sqrt()) <= 1e-2, "10k band {r1}");
    assert!(rel(r2, 0.1 / 2f64.sqrt()) <= 1e-2, "37k band {r2}");
    // x = a cos w1 t + a cos w2 t, y = x + k x^3: 2 f1 - f2 has 3/4 k a^3, each tone
    // a + 9/4 k a^3 (a = 0.5, k = 0.1)
    let raw = deck.with_extension("raw");
    let j = json(&[
        "analyze",
        "distortion",
        raw.to_str().unwrap(),
        "V(y)",
        "--tones",
        "10k,11k",
    ]);
    let s = &j["runs"][0]["signals"][0];
    let (a, k) = (0.5f64, 0.1f64);
    let want = 20.0 * (0.75 * k * a.powi(3) / (a + 2.25 * k * a.powi(3))).log10();
    let got = s["imd3_dbc"].as_f64().unwrap();
    assert!((got - want).abs() <= 0.05, "IMD3 {got} dBc vs {want}");
    // usage 2 (unknown trace, bad option), I/O 4 (missing raw), 9 (constant signal, --fail)
    let r = raw.to_str().unwrap();
    assert_eq!(run(&["analyze", "distortion", r, "V(nope)"]).0, 2);
    assert_eq!(
        run(&["analyze", "noise", r, "V(a)", "--segment", "1000"]).0,
        2
    );
    let missing = dir.join("missing.raw");
    assert_eq!(
        run(&["analyze", "noise", missing.to_str().unwrap(), "V(a)"]).0,
        4
    );
    let ok = run(&["analyze", "distortion", r, "V(a)", "--freq", "1k"]).0;
    assert_eq!(ok, 0);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn constant_signal_fails_with_9() {
    let dir = std::env::temp_dir().join(format!("fs-e2e-dsp-dc-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join("dc.net");
    std::fs::write(&deck, "* dc\nV1 a 0 1\nR1 a 0 1k\n.tran 0 1m\n.end\n").unwrap();
    let d = deck.to_str().unwrap();
    let (code, _, err) = run(&["analyze", "distortion", d, "V(a)", "--fail"]);
    assert_eq!(code, 9, "{err}");
    let (code, _, _) = run(&["analyze", "distortion", d, "V(a)"]);
    assert_eq!(code, 0);
    std::fs::remove_dir_all(&dir).ok();
}

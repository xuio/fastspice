//! `.options fs_meassmooth=0` gives `.meas` the values the solver computed, before the
//! modified-trap output smoothing. The `.raw` and the default results do not change.
//! The charge of a source current that rings from step to step. `.meas op`.
//! Decks `tests/decks/meas/meas_plain_{pd,cv}.net` and decks written here.

mod common;
use fs_spec::OutputTimeout as _;
use fs_spec::tempdir::TempDir;
use std::path::Path;
use std::process::Command;

struct Run {
    log: String,
    /// The `.raw` (or raw stream) without its `Date:` line.
    raw: Vec<u8>,
}

impl Run {
    fn meas(&self, name: &str) -> f64 {
        let head = format!("{name}: ");
        let line = self.log.lines().find(|l| l.starts_with(&head));
        let line = line.unwrap_or_else(|| panic!("no {name}:\n{}", self.log));
        let v = line.split_once('=').expect("a value").1;
        v.split_whitespace().next().unwrap().parse().unwrap()
    }
    /// The log lines from the first measurement on, without the elapsed time.
    fn results(&self) -> Vec<&str> {
        let l = self.log.lines();
        l.filter(|l| !l.contains("elapsed time") && !l.starts_with("Start Time"))
            .collect()
    }
}

fn run(dir: &Path, deck: &str, args: &[&str]) -> Run {
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .current_dir(dir)
        .arg("-b")
        .arg(deck)
        .args(args)
        .output_timeout()
        .expect("run fastspice");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{deck} {args:?}: {err}");
    let p = dir.join(deck);
    let raw = std::fs::read(p.with_extension("raw")).unwrap_or_default();
    let date: Vec<u8> = "Date:".encode_utf16().flat_map(u16::to_le_bytes).collect();
    let nl: Vec<u8> = "\n".encode_utf16().flat_map(u16::to_le_bytes).collect();
    let mut raw = raw;
    if let Some(a) = raw.windows(date.len()).position(|w| w == date) {
        let n = raw[a..].windows(2).position(|w| w == nl).unwrap();
        raw.drain(a..a + n);
    }
    Run {
        log: fs_out::log::decode_log(&std::fs::read(p.with_extension("log")).unwrap()),
        raw,
    }
}

fn deck_text(name: &str) -> String {
    let p = common::root().join(format!("tests/decks/meas/{name}.net"));
    std::fs::read_to_string(p).unwrap()
}

const OFF: [&str; 2] = ["--option", "fs_meassmooth=0"];

/// The average of a phase detector output against an integrator inside the circuit.
#[test]
fn average_of_a_fast_switching_signal() {
    let t = TempDir::new("fs-e2e-meassmooth-pd");
    let dir = t.path();
    std::fs::write(dir.join("d.net"), deck_text("meas_plain_pd")).unwrap();
    let def = run(dir, "d.net", &[]);
    let off = run(dir, "d.net", &OFF);
    let want = off.meas("pdd_circuit");
    let (e_def, e_off) = (def.meas("pdd_avg") - want, off.meas("pdd_avg") - want);
    assert!(e_off.abs() < 0.3e-3, "unsmoothed: {e_off} of {want}");
    assert!(e_def.abs() > 1e-3, "default: {e_def} of {want}");
    // the waveforms and the steps are the same run; only the log says so
    assert!(def.raw == off.raw && !def.raw.is_empty(), ".raw differs");
    let note = "fs_meassmooth = 0 (.meas on the unsmoothed values; the .raw is smoothed)";
    assert!(off.log.contains(note) && !def.log.contains("fs_meassmooth"));
    // an explicit default is the default
    let one = run(dir, "d.net", &["--option", "fs_meassmooth=1"]);
    assert_eq!(one.results(), def.results());
    // T0 and T1 in lockstep
    let check = run(dir, "d.net", &[OFF[0], OFF[1], "--mode", "check"]);
    assert_eq!(check.meas("pdd_avg"), off.meas("pdd_avg"));
}

/// The charge into C1 is `C1 * dV` = 1 uC whatever the step.
#[test]
fn charge_of_a_ringing_source_current() {
    let t = TempDir::new("fs-e2e-meassmooth-cv");
    let dir = t.path();
    let text = deck_text("meas_plain_cv");
    for ms in ["10u", "5u", "2u"] {
        std::fs::write(
            dir.join("d.net"),
            text.replace("ms=10u", &format!("ms={ms}")),
        )
        .unwrap();
        let q = run(dir, "d.net", &OFF).meas("q");
        assert!((q + 1e-6).abs() < 1e-10, "maxstep {ms}: {q}");
    }
}

/// The second row store follows the first through worker processes, the disk spill and the raw
/// stream: the same results.
#[test]
fn every_row_path_gives_the_same_results() {
    let t = TempDir::new("fs-e2e-meassmooth-paths");
    let dir = t.path();
    let text = "* stepped ringing\n.param l=1u\n.step param l list 1u 2u 4u\n\
V1 a 0 PULSE(0 1 0 1n 1n 5u 10u)\nL1 a b {l}\nR1 b c 1\nC1 c 0 1n\n\
.tran 0 200u 0 20n\n.options fs_meassmooth=0\n\
.meas tran q INTEG I(V1)\n.meas tran va AVG V(c)\n.end\n";
    std::fs::write(dir.join("d.net"), text).unwrap();
    let one = run(dir, "d.net", &["--jobs", "1"]);
    for args in [
        &["--jobs", "2"][..],
        &["--jobs", "1", "--rows-mem", "1"],
        &["--jobs", "2", "--rows-mem", "1"],
    ] {
        let r = run(dir, "d.net", args);
        assert_eq!(r.results(), one.results(), "{args:?}");
        assert!(r.raw == one.raw, "{args:?}: .raw");
    }
    let r = run(dir, "d.net", &["--raw-stream", "s.fsrs"]);
    assert_eq!(r.results(), one.results(), "raw stream");
    // the option acts here, and only on the results
    let def = run(dir, "d.net", &["--option", "fs_meassmooth=1"]);
    assert_ne!(def.results(), one.results());
    assert!(def.raw == one.raw);
}

/// Like LTspice 17.2.4, `.meas op x FIND V(out)` without AT fails with
/// LTspice's text; `PARAM` reads the operating point.
#[test]
fn meas_op_find_needs_a_point() {
    let t = TempDir::new("fs-e2e-meas-op");
    let dir = t.path();
    let text = "* op\nV1 in 0 3\nR1 in out 2k\nR2 out 0 1k\n.op\n\
.meas op x FIND V(out)\n.meas op p PARAM V(out)*2\n.end\n";
    std::fs::write(dir.join("d.net"), text).unwrap();
    let r = run(dir, "d.net", &[]);
    assert!(
        r.log.contains(
            ".meas op x find v(out)\n  Error: FIND can not be evaluated over an interval."
        ),
        "{}",
        r.log
    );
    assert!((r.meas("p") - 2.0).abs() < 1e-12, "{}", r.log);
}

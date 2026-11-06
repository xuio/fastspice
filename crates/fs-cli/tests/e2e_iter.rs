//! Newton-loop options (default off, not a spec): `.options fs_ldak=1` (the
//! FSSPEC-2 S1 residual test after every Newton iteration, not only the first: x_k is accepted
//! without a verifying solve, as LTspice's stop rule) and `.options fs_dvconv=1` (junction
//! convergence tests also in volt form). On a diode bridge rectifier with an RC load: both
//! options run, need fewer LU solves, and agree with the default within the tolerances; `=0`
//! is the default (log byte-identical). `.options fs_ldreuse=1` (Newton guess =
//! the last accepted point in INITFLOAT, LTspice's guess, instead of the S2 prediction; loads at
//! that point reuse exact-skip records) agrees within the same tolerances and passes check mode
//! (T0 never skips, so a wrongly reused record would be a mismatch).

mod common;
use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::Command;

const DECK: &str = "* iter: diode bridge, RC load, behavioral clamp
V1 a b SIN(0 20 1k)
R0 b 0 1Meg
D1 a p DX
D2 b p DX
D3 n a DX
D4 n b DX
C1 p n 47u
R1 p n 100
B1 c 0 V=tanh(V(p,n)/5)*3
R2 c 0 1k
.model DX D(Is=2n Rs=50m N=1.8 Cjo=20p Tt=5n)
.tran 0 5m 0 2u
.meas tran vmax max V(p,n)
.meas tran vavg avg V(p,n)
.meas tran cavg avg V(c)
.end
";

struct Run {
    log: String,
    meas: Vec<f64>,
    solves: u64,
}

fn run(tag: &str, opts: &[&str]) -> Run {
    run_mode(tag, opts, None)
}

fn run_mode(tag: &str, opts: &[&str], mode: Option<&str>) -> Run {
    let dir: PathBuf =
        std::env::temp_dir().join(format!("fs-e2e-iter-{tag}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join("bridge.net");
    std::fs::write(&deck, DECK).unwrap();
    let mut cmd = Command::new(fs_spec::bin_exe!("fastspice"));
    cmd.arg("-b").arg(&deck).args(["--no-raw", "--stats"]);
    if let Some(m) = mode {
        cmd.args(["--mode", m]);
    }
    for o in opts {
        cmd.args(["--option", o]);
    }
    let out = cmd.output_timeout().expect("spawn fastspice");
    assert!(
        out.status.success(),
        "{tag}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    // the log is UTF-16LE (as LTspice's); the elapsed-time and Start Time lines differ between runs
    let bytes = std::fs::read(deck.with_extension("log")).unwrap_or_default();
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    let log: String = String::from_utf16_lossy(&units)
        .trim_start_matches('\u{feff}')
        .lines()
        .filter(|l| !l.contains("elapsed time") && !l.starts_with("Start Time:"))
        .map(|l| format!("{}\n", l.trim_end()))
        .collect();
    let stats = std::fs::read_to_string(deck.with_extension("stats.json")).unwrap_or_default();
    std::fs::remove_dir_all(&dir).ok();
    let meas = ["vmax", "vavg", "cavg"]
        .iter()
        .map(|m| {
            log.lines()
                .find(|l| l.starts_with(&format!("{m}:")))
                .and_then(|l| l.split('=').nth(1))
                .and_then(|v| v.split_whitespace().next())
                .and_then(|v| v.parse().ok())
                .unwrap_or_else(|| panic!("{tag}: no {m} in log:\n{log}"))
        })
        .collect();
    let solves = stats
        .split("\"solves\":")
        .nth(1)
        .and_then(|s| s.trim_start().split([',', '}', '\n']).next())
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or_else(|| panic!("{tag}: no solves in stats"));
    Run { log, meas, solves }
}

#[test]
fn options_off_are_the_default() {
    let d = run("def", &[]);
    let z = run("zero", &["fs_ldak=0", "fs_dvconv=0", "fs_ldreuse=0"]);
    assert_eq!(d.meas, z.meas);
    assert_eq!(d.solves, z.solves);
    // same log text (apart from the elapsed time)
    assert_eq!(d.log, z.log);
}

#[test]
fn ldak_and_dvconv_agree_with_fewer_solves() {
    let d = run("def2", &[]);
    for (tag, o) in [
        ("ldak", &["fs_ldak=1"][..]),
        ("dvconv", &["fs_dvconv=1"][..]),
        ("both", &["fs_ldak=1", "fs_dvconv=1"][..]),
    ] {
        let r = run(tag, o);
        assert!(
            r.solves < d.solves,
            "{tag}: solves {} vs default {}",
            r.solves,
            d.solves
        );
        for (a, b) in r.meas.iter().zip(&d.meas) {
            assert!(
                (a - b).abs() <= 2e-3 * b.abs() + 1e-6,
                "{tag}: {:?} vs default {:?}",
                r.meas,
                d.meas
            );
        }
    }
}

#[test]
fn ldreuse_agrees_and_passes_check_mode() {
    let d = run("def3", &[]);
    for (tag, o) in [
        ("ldreuse", &["fs_ldreuse=1"][..]),
        ("ldreuse_ldak", &["fs_ldreuse=1", "fs_ldak=1"][..]),
    ] {
        let r = run(tag, o);
        for (a, b) in r.meas.iter().zip(&d.meas) {
            assert!(
                (a - b).abs() <= 2e-3 * b.abs() + 1e-6,
                "{tag}: {:?} vs default {:?}",
                r.meas,
                d.meas
            );
        }
        // T0 = T1 (= T2 with the jit feature) on every iterate, and the same result
        let c = run_mode(&format!("{tag}_check"), o, Some("check"));
        assert_eq!(c.meas, r.meas, "{tag}: check mode result");
    }
}

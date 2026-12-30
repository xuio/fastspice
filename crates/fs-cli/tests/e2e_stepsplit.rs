//! Split runs (fs-cli `stepsplit`): `--step-count`, one `--step-only i` process
//! per point, then `--step-merge` give the serial run's `.raw` and `.log` (and exit code),
//! including `.meas` that fail in some steps, an interval error `.meas`, and points that fail in
//! the middle. Normalised as e2e_jobs: the raw's `Date:` line, the log's time lines.

mod common;
use fs_spec::OutputTimeout as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn work(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("fs-e2e-split-{tag}-{}", common::tmp_tag()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn fastspice(deck: &Path, args: &[&str]) -> Output {
    Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(deck)
        .args(args)
        .output_timeout()
        .expect("run fastspice")
}

fn norm_raw(b: &[u8]) -> Vec<u8> {
    // the `Date:` line (UTF-16LE) is the only run-dependent part of the header
    let u: Vec<u16> = b
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    let text = String::from_utf16_lossy(&u);
    let start = text.find("Date:").expect("Date line");
    let end = start + text[start..].find('\n').unwrap();
    let mut out = b.to_vec();
    out.drain(2 * start..2 * end);
    out
}

fn norm_log(b: &[u8]) -> String {
    fs_out::log::decode_log(b)
        .lines()
        .filter(|l| !l.contains("elapsed time") && !l.starts_with("Start Time"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// (exit code, normalised .raw, normalised .log) of the deck's outputs in `dir`.
fn outputs(dir: &Path, code: Option<i32>) -> (Option<i32>, Option<Vec<u8>>, Option<String>) {
    let raw = std::fs::read(dir.join("d.raw")).ok().map(|b| norm_raw(&b));
    let log = std::fs::read(dir.join("d.log")).ok().map(|b| norm_log(&b));
    (code, raw, log)
}

fn serial_vs_split(tag: &str, text: &str, points: usize) {
    let dir = work(&format!("{tag}-serial"));
    let deck = dir.join("d.net");
    std::fs::write(&deck, text).unwrap();
    let serial = outputs(&dir, fastspice(&deck, &[]).status.code());
    std::fs::remove_dir_all(&dir).ok();

    let dir = work(&format!("{tag}-split"));
    let deck = dir.join("d.net");
    std::fs::write(&deck, text).unwrap();
    let c = fastspice(&deck, &["--step-count"]);
    assert_eq!(c.status.code(), Some(0), "{tag}: --step-count");
    let n: usize = String::from_utf8_lossy(&c.stdout).trim().parse().unwrap();
    assert_eq!(n, points, "{tag}: --step-count");
    // the points in reverse order: the merge must not depend on the order they finished in
    for i in (0..n).rev() {
        let o = fastspice(&deck, &["--step-only", &i.to_string()]);
        assert_eq!(
            o.status.code(),
            Some(0),
            "{tag}: --step-only {i}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        assert!(
            dir.join(format!("d.step-{i}.fspt")).is_file(),
            "{tag}: point file {i}"
        );
    }
    let bad = fastspice(&deck, &["--step-only", &n.to_string()]);
    assert_eq!(bad.status.code(), Some(2), "{tag}: out-of-range point");
    assert!(String::from_utf8_lossy(&bad.stderr).contains(&format!("has {n} .step points")));
    let m = fastspice(&deck, &["--step-merge"]);
    let split = outputs(&dir, m.status.code());
    assert_eq!(
        serial.0,
        split.0,
        "{tag}: exit code: {}",
        String::from_utf8_lossy(&m.stderr)
    );
    assert!(serial.1 == split.1, "{tag}: .raw differs");
    assert_eq!(serial.2, split.2, "{tag}: .log differs");
    // a missing point file fails the merge loudly
    std::fs::remove_file(dir.join("d.step-0.fspt")).unwrap();
    let m = fastspice(&deck, &["--step-merge"]);
    assert_ne!(m.status.code(), Some(0), "{tag}: merge without point 0");
    assert!(String::from_utf8_lossy(&m.stderr).contains("--step-merge"));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn split_runs_give_the_serial_outputs() {
    // lin sweep; t50 FAILs in the steps whose output never reaches 0.5; `bad` is an interval
    // error (FIND over FROM/TO)
    let rc = "* rc\nV1 in 0 PULSE(0 1 0 1n 1n 5u 10u)\nR1 in out {r}\nC1 out 0 1n\n\
              .step param r 100 6100 1000\n.tran 20u\n.meas tran vmax MAX V(out)\n\
              .meas tran t50 WHEN V(out)=0.5 RISE=1\n.meas tran bad FIND V(out) FROM 1u TO 2u\n.end\n";
    serial_vs_split("rc", rc, 7);
    // nested list x dec, .ac
    let ac = "* ac nested\nV1 in 0 AC 1\nR1 in out {r}\nC1 out 0 {c}\n.step param r list 1k 10k\n\
              .step dec param c 1n 100n 1\n.ac dec 10 1 1meg\n.meas ac g1k FIND mag(V(out)) AT 1k\n.end\n";
    serial_vs_split("ac", ac, 6);
    // points 3 and 5 fail (division by zero in the source): the run ends at point 3
    let fails = "* fails\nV1 a 0 1\nR1 a b 1k\nB1 b 0 I=V(b)*0.1m*(1/({k}-3))*(1/({k}-5))\n\
                 .step param k 0 7 1\n.tran 1u 10u\n.meas tran vb MAX V(b)\n.end\n";
    serial_vs_split("fails", fails, 8);
    // stepped .op
    let op = "* op\nV1 a 0 {v}\nR1 a b 1k\nD1 b 0 dmod\n.model dmod D(Is=1e-14)\n\
              .step param v list 0.1 1 5\n.op\n.end\n";
    serial_vs_split("op", op, 3);
}

/// A point's process elaborates that point alone, so an error in point 5 does not reach the
/// others; the count, that point and the merge report it as the plain run does.
#[test]
fn a_point_run_makes_its_own_circuit_only() {
    let dir = work("own");
    let deck = dir.join("d.net");
    let text = "* own\nV1 a 0 1\nR1 a b 1k\nC1 b 0 1n Rser={(4.5-k)**0.5}\n.step param k 0 7 1\n\
                .tran 1u\n.end\n";
    std::fs::write(&deck, text).unwrap();
    let plain = fastspice(&deck, &[]);
    let said = String::from_utf8_lossy(&plain.stderr);
    assert_ne!(plain.status.code(), Some(0));
    assert!(said.contains("negative base"), "{said}");
    for args in [
        &["--step-count"][..],
        &["--step-only", "5"],
        &["--step-merge"],
    ] {
        let o = fastspice(&deck, args);
        assert_eq!(o.status.code(), plain.status.code(), "{args:?}");
        assert_eq!(String::from_utf8_lossy(&o.stderr), said, "{args:?}");
    }
    let o = fastspice(&deck, &["--step-only", "2"]);
    let e = String::from_utf8_lossy(&o.stderr);
    assert_eq!(o.status.code(), Some(0), "{e}");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn unstepped_deck_does_not_split() {
    let dir = work("unstepped");
    let deck = dir.join("d.net");
    std::fs::write(&deck, "* r\nV1 a 0 1\nR1 a 0 1k\n.op\n.end\n").unwrap();
    let c = fastspice(&deck, &["--step-count"]);
    assert_eq!(String::from_utf8_lossy(&c.stdout).trim(), "1");
    let o = fastspice(&deck, &["--step-only", "0"]);
    assert_eq!(o.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&o.stderr).contains("no .step points"));
    let m = fastspice(&deck, &["--step-merge"]);
    assert_eq!(m.status.code(), Some(2));
    std::fs::remove_dir_all(&dir).ok();
}

//! OP envelope check (fs-core op.rs `op_checked`):
//! `fastspice -b` on the foldback-latch decks `tests/decks/core/op_latch*.net`. A direct Newton
//! OP beyond 10x the node's G2 envelope with a second solution inside it (gmin stepping) is
//! declined loudly (exit 3, `core:op:envelope`, both values named) for `.op` and for the OP of a
//! `.tran`; `fs_openv=0` restores the direct Newton's solution; when gmin stepping finds no
//! solution inside the envelope the direct Newton's solution is kept bit for bit (counter
//! `op_env` still counts the check). Skips when the decks are not present.

mod common;
use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::Command;

use fs_out::plot::Column;
use fs_out::raw::{RawFile, read_raw};

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

struct Out {
    code: Option<i32>,
    stderr: String,
    raw: Option<RawFile>,
    stats: serde_json::Value,
}

/// Run `fastspice -b DECK --stats ARGS` on a copy of `tests/decks/core/NAME.net`.
fn run(name: &str, args: &[&str]) -> Option<Out> {
    let src = root().join(format!("tests/decks/core/{name}.net"));
    if !fs_spec::test_input(&src) {
        return None;
    }
    let dir = std::env::temp_dir().join(format!("fs-e2e-openv-{name}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    std::fs::copy(&src, &deck).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .arg("--stats")
        .args(args)
        .output_timeout()
        .expect("spawn fastspice");
    let raw = std::fs::read(deck.with_extension("raw"))
        .ok()
        .map(|b| read_raw(&b).expect("our raw readable"));
    let stats = std::fs::read_to_string(deck.with_extension("stats.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(serde_json::Value::Null);
    std::fs::remove_dir_all(&dir).ok();
    Some(Out {
        code: out.status.code(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        raw,
        stats,
    })
}

/// The `op_env` counter anywhere in the stats JSON (None if absent).
fn op_env(v: &serde_json::Value) -> Option<u64> {
    match v {
        serde_json::Value::Object(m) => m
            .get("op_env")
            .and_then(|x| x.as_u64())
            .or_else(|| m.values().find_map(op_env)),
        serde_json::Value::Array(a) => a.iter().find_map(op_env),
        _ => None,
    }
}

/// All real columns of all plots, as bit patterns (the raw's data, not its header date).
fn data(raw: &RawFile) -> Vec<(String, Vec<u64>)> {
    raw.plots
        .iter()
        .flat_map(|p| p.names.iter().zip(&p.cols))
        .filter_map(|(n, c)| match c {
            Column::Real(v) => Some((n.clone(), v.iter().map(|x| x.to_bits()).collect())),
            Column::Complex(_) => None,
        })
        .collect()
}

#[test]
fn far_op_with_a_second_solution_inside_is_declined() {
    for name in ["op_latch", "op_latch_tr"] {
        let Some(o) = run(name, &[]) else {
            return;
        };
        assert_eq!(o.code, Some(3), "{name}: {}", o.stderr);
        assert!(
            o.stderr.contains("core:op:envelope"),
            "{name}: {}",
            o.stderr
        );
        // both solutions named: the direct Newton's latch value and gmin stepping's
        assert!(
            o.stderr.matches("V(out) = ").count() >= 2,
            "{name}: both values expected: {}",
            o.stderr
        );
        // the escape hatch: the direct Newton's (latched) solution, as before the check
        let o = run(name, &["--option", "fs_openv=0"]).unwrap();
        assert_eq!(o.code, Some(0), "{name} fs_openv=0: {}", o.stderr);
        assert_eq!(op_env(&o.stats).unwrap_or(0), 0, "{name} fs_openv=0");
    }
}

#[test]
fn far_op_without_a_second_solution_is_kept_bit_for_bit() {
    let Some(on) = run("op_latch_kept", &[]) else {
        return;
    };
    assert_eq!(on.code, Some(0), "{}", on.stderr);
    assert_eq!(op_env(&on.stats), Some(1), "the check ran once");
    let off = run("op_latch_kept", &["--option", "fs_openv=0"]).unwrap();
    assert_eq!(off.code, Some(0), "{}", off.stderr);
    let (a, b) = (on.raw.expect("raw"), off.raw.expect("raw fs_openv=0"));
    assert!(!data(&a).is_empty());
    assert_eq!(
        data(&a),
        data(&b),
        "kept OP must equal fs_openv=0 bit for bit"
    );
    // the run summary too: the second opinion's iterations are not counted (identity
    // checks compare stderr, which differed only in "iterations N (op N)")
    // (the run-summary line; the next line names the per-run temp dir)
    let summary = |e: &str| e.lines().next().unwrap_or_default().to_string();
    assert_eq!(
        summary(&on.stderr),
        summary(&off.stderr),
        "kept OP: same run summary as fs_openv=0"
    );
}

/// Runs a deck text; what it said on stderr and its log.
fn said(what: &str, deck: &str) -> (String, String) {
    let d = fs_spec::tempdir::TempDir::new("openv");
    std::fs::write(d.path().join("t.net"), format!("* {what}\n{deck}\n.end\n")).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .current_dir(d.path())
        .args(["-b", "t.net"])
        .output_timeout()
        .expect("spawn fastspice");
    let err = String::from_utf8_lossy(&out.stderr).into_owned();
    assert_eq!(out.status.code(), Some(0), "{what}: {err}");
    let log = std::fs::read(d.path().join("t.log")).unwrap();
    (err, fs_out::log::decode_log(&log))
}

const BEYOND: &str = "WARNING: core:op:beyond: ";

/// 1 mA times 1/gmin = 1 GV on a node without a load: one WARNING with the node and its
/// value, in every analysis that starts from an operating point, and one for a whole `.step`.
#[test]
fn a_voltage_no_circuit_has_is_named_once() {
    let deck = "V1 a 0 1\nR1 a 0 1k\nG1 0 out a 0 1m\nR2 out 0 {r}\n";
    for card in [
        ".op",
        ".tran 1m",
        ".ac dec 1 1 10",
        ".noise V(out) V1 dec 1 1 10",
    ] {
        let (err, log) = said(card, &format!("{deck}{card}\n.param r=1e12"));
        assert_eq!(err.matches(BEYOND).count(), 1, "{card}: {err}");
        assert!(err.contains("V(out) = 1.000e9 V"), "{card}: {err}");
        assert_eq!(log.matches(BEYOND).count(), 1, "{card}: {log}");
    }
    // 1 V, 1 GV and 10 GV
    let (err, log) = said(
        "step",
        &format!("{deck}.op\n.step param r list 1k 1e12 1e13"),
    );
    assert_eq!(err.matches(BEYOND).count(), 1, "{err}");
    assert!(err.contains("(2 of 3 points"), "{err}");
    assert_eq!(log.matches(BEYOND).count(), 1, "{log}");
}

/// Large values that are meant: a 200 kV line, a source of 2 MV itself, and a behavioral
/// source whose voltage is a number (1 GOhm).
#[test]
fn a_large_value_that_is_meant_gets_no_warning() {
    for source in ["V1 a 0 200k", "V1 a 0 2meg", "B1 a 0 V=if(time<1,1e9,2)"] {
        let (err, log) = said(source, &format!("{source}\nR1 a 0 10k\n.op"));
        assert!(
            !err.contains(BEYOND) && !log.contains(BEYOND),
            "{source}: {err}"
        );
    }
}

/// The direct Newton runs away to 2.75 GV, the second solution of V(x), and gmin stepping
/// finds nothing (between 0.5 and 1.5 mS on every node V(a) has no solution). Source stepping
/// finds the point by hand: V(x) = 1.6 V(in)^2 = 1.6 V and V(a) = 2/3 V.
#[test]
fn source_stepping_replaces_a_voltage_no_circuit_has() {
    let deck = "V1 in 0 1\nB1 x 0 I=1m*atan(V(x)-1.6*V(in)**2)*(1-V(x)/1e9)\nR1 x 0 1e12\n\
                R2 in a 1k\nR3 y a 2k\nB2 y 0 V=V(in)*if(V(a)<0.5*V(in),1,0)\n\
                .param n=1\n.meas op a PARAM V(a)";
    let (_, log) = said("kept", &format!("{deck}\n.op\n.options fs_openv=0"));
    assert!(log.contains(BEYOND), "the direct Newton's point: {log}");
    for card in [".op", ".ac dec 1 1 10", ".op\n.step param n list 1 2 3"] {
        let (err, log) = said(card, &format!("{deck}\n{card}"));
        assert!(!err.contains(BEYOND) && !log.contains(BEYOND), "{err}");
        assert_eq!(
            err.matches("NOTICE: core:op:envelope: ").count(),
            1,
            "{err}"
        );
        assert!(
            err.contains("source stepping found V(x) = 1.600000e0 V"),
            "{err}"
        );
        assert!(log.contains("Source stepping succeeded"), "{log}");
        assert!(
            card == ".ac dec 1 1 10" || log.contains("0.66666"),
            "V(a): {log}"
        );
    }
}

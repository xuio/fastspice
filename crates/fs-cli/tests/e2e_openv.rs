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

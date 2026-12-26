//! Switch-closure spike notices (synthetic decks `tests/decks/swspike/`: a bank of switched
//! coils on a shared ground return). Skips when the decks are not present.
//!
//! - `bank_default_names_spike`: 11 ideal switches close lanes whose diode junction charge
//!   (Cjo 2 pF) returns through the decoupling cap: the .meas peaks sit in picosecond spikes, so
//!   the default run (`fs_swloc=1`) names them in the loud `core:meas:switch-spike` NOTICE
//!   (stderr with `--notices summary` and the .log); no run-level `fs_swloc=0` notice.
//! - `bank_swloc_off_run_notice`: with `.options fs_swloc=0` the spike is smeared away (the
//!   per-.meas rule cannot see it); the run prints the run-level `core:tran:swloc-off` NOTICE
//!   exactly once (stderr with `--notices summary` and the .log).
//! - `bank_nocj_silent`: without junction charge the lane node reaches the return only through
//!   inductors: no spike, no notice in either mode.
//! - `bank_converged_silent`: at maxstep 3 ps the default run resolves the spikes: no
//!   per-.meas notice.

mod common;
use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::Command;

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

struct Run {
    code: i32,
    stderr: String,
    log: String,
}

fn run(name: &str, args: &[&str]) -> Option<Run> {
    let src = root().join(format!("tests/decks/swspike/{name}.net"));
    if !fs_spec::test_input(&src) {
        return None;
    }
    let dir = std::env::temp_dir().join(format!(
        "fs-e2e-swspike-{name}-{}-{}",
        args.len(),
        common::tmp_tag()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    std::fs::copy(&src, &deck).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .args(["--no-raw", "--notices", "summary"])
        .args(args)
        .output_timeout_at_least(fs_spec::testproc::DEFAULT_TIMEOUT_S)
        .expect("spawn fastspice");
    let log = std::fs::read(deck.with_extension("log"))
        .map(|b| fs_out::log::decode_log(&b))
        .unwrap_or_default();
    std::fs::remove_dir_all(&dir).ok();
    Some(Run {
        code: out.status.code().unwrap_or(-1),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        log,
    })
}

const SPIKE: &str = "core:meas:switch-spike";
const OFF: &str = "core:tran:swloc-off";

#[test]
fn bank_default_names_spike() {
    let Some(r) = run("bank", &[]) else { return };
    assert_eq!(r.code, 0, "{}", r.stderr);
    for (what, s) in [("stderr", &r.stderr), ("log", &r.log)] {
        assert!(s.contains(SPIKE), "{what} lacks {SPIKE}:\n{s}");
        assert!(
            s.contains("gb_on"),
            "{what}: spike notice names gb_on:\n{s}"
        );
        assert!(!s.contains(OFF), "{what}: {OFF} in the default mode:\n{s}");
    }
}

#[test]
fn bank_swloc_off_run_notice() {
    let Some(r) = run("bank", &["--option", "fs_swloc=0"]) else {
        return;
    };
    assert_eq!(r.code, 0, "{}", r.stderr);
    for (what, s) in [("stderr", &r.stderr), ("log", &r.log)] {
        assert_eq!(s.matches(OFF).count(), 1, "{what}: one {OFF} line:\n{s}");
        assert!(
            s.contains("the default (fs_swloc=1) resolves them"),
            "{what}:\n{s}"
        );
    }
}

#[test]
fn bank_nocj_silent() {
    for args in [&[][..], &["--option", "fs_swloc=0"][..]] {
        let Some(r) = run("bank_nocj", args) else {
            return;
        };
        assert_eq!(r.code, 0, "{}", r.stderr);
        for (what, s) in [("stderr", &r.stderr), ("log", &r.log)] {
            assert!(
                !s.contains(SPIKE) && !s.contains(OFF),
                "{what} {args:?}: no switch notice expected:\n{s}"
            );
        }
    }
}

#[test]
fn bank_converged_silent() {
    let Some(r) = run("bank", &["--option", "maxstep=3e-12"]) else {
        return;
    };
    assert_eq!(r.code, 0, "{}", r.stderr);
    for (what, s) in [("stderr", &r.stderr), ("log", &r.log)] {
        assert!(!s.contains(SPIKE) && !s.contains(OFF), "{what}:\n{s}");
    }
}

//! Test decks that fail in LTspice 17.2.4 too: the failure each recorded LTspice fixture
//! shows, so a re-capture that changes it (or a parity test that starts treating one of these
//! decks as an LTspice reference) is noticed. Reads the committed fixtures only; no engine run.
//! Not covered: `core/skip_retry` (no LTspice log exists).

use std::path::PathBuf;

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

/// The decoded LTspice log `tests/fixtures/ltspice/<rel>.log`; `None` when the workspace is
/// packaged without `tests/` (nix build).
fn lt_log(rel: &str) -> Option<String> {
    let p = root().join(format!("tests/fixtures/ltspice/{rel}.log"));
    let b = std::fs::read(&p).ok()?;
    Some(fs_out::log::decode_log(&b))
}

/// The capture record `tests/fixtures/ltspice/gen/<name>.lt.json`.
fn lt_json(name: &str) -> Option<serde_json::Value> {
    let p = root().join(format!("tests/fixtures/ltspice/gen/{name}.lt.json"));
    let s = std::fs::read_to_string(&p).ok()?;
    Some(serde_json::from_str(&s).unwrap())
}

/// gen decks LTspice does not finish within the capture budget (`timed_out`, no exit code, no
/// fatal error); `op_fail`: its `.op` failed Direct Newton and Gmin stepping first.
#[test]
fn gen_decks_time_out_in_ltspice() {
    for (name, op_fail) in [
        ("gen_25", false),
        ("gen_35", true),
        ("gen_36", false),
        ("gen_41", true),
        ("gen_58", false),
        ("gen_62", false),
    ] {
        let (Some(j), Some(log)) = (lt_json(name), lt_log(&format!("gen/{name}"))) else {
            eprintln!("skip {name}: fixtures not present");
            continue;
        };
        assert_eq!(j["timed_out"], true, "{name}");
        assert_eq!(j["error"], "timeout", "{name}");
        assert!(j["exit_code"].is_null(), "{name}");
        assert!(!log.contains("Fatal Error"), "{name}: {log}");
        let failed = log.contains("Direct Newton iteration failed to find .op point")
            && log.contains("Gmin stepping failed");
        assert_eq!(failed, op_fail, "{name}: {log}");
    }
}

/// gen decks LTspice aborts with "Time step too small" (exit 255), at the recorded time point
/// and node.
#[test]
fn gen_decks_abort_with_timestep_too_small_in_ltspice() {
    for (name, at) in [
        (
            "gen_37",
            "time = 0.00705963, timestep = 1.26097e-18: trouble with node \"b5\"",
        ),
        ("gen_71", "initial timepoint: trouble with node \"b2\""),
    ] {
        let (Some(j), Some(log)) = (lt_json(name), lt_log(&format!("gen/{name}"))) else {
            eprintln!("skip {name}: fixtures not present");
            continue;
        };
        assert_eq!(j["exit_code"], 255, "{name}");
        assert_eq!(j["timed_out"], false, "{name}");
        let want = format!("Fatal Error: Analysis:  Time step too small; {at}");
        assert!(
            j["error"].as_str().unwrap().contains(&want),
            "{name}: {}",
            j["error"]
        );
        assert!(log.contains(&want), "{name}: {log}");
    }
}

/// NoJacob decks (front/fe2/expr) that fail in LTspice: nj_isense aborts in the transient,
/// nj_rpar_after/before find no operating point (every homotopy fails).
#[test]
fn nojacob_decks_fail_in_ltspice() {
    let Some(log) = lt_log("front/fe2/expr/nj_isense") else {
        eprintln!("skip: fixtures not present");
        return;
    };
    assert!(log.contains(".OP point found by inspection."), "{log}");
    assert!(
        log.contains("Fatal Error: Analysis:  Time step too small; time = 0.000169812"),
        "{log}"
    );
    assert!(log.contains("trouble with node \"s\""), "{log}");
    for name in ["nj_rpar_after", "nj_rpar_before"] {
        let log = lt_log(&format!("front/fe2/expr/{name}")).unwrap();
        for line in [
            "Direct Newton iteration failed to find .op point.",
            "Source stepping failed",
            "Pseudo Transient failed in finding the operating point",
            "Fatal Error: Analysis Failed: Iteration limit reached",
        ] {
            assert!(log.contains(line), "{name}: no {line:?}: {log}");
        }
    }
}

/// devprobe/f6b_funcs: LTspice's `.op` fails Direct Newton, Gmin and source stepping and is
/// found only by pseudo transient (exit 0, an Operating Point plot).
#[test]
fn f6b_funcs_op_needs_pseudo_transient_in_ltspice() {
    let p = root().join("tests/fixtures/ltspice/devprobe/f6b_funcs.json");
    let Ok(s) = std::fs::read_to_string(&p) else {
        eprintln!("skip: fixture not present");
        return;
    };
    let v: serde_json::Value = serde_json::from_str(&s).unwrap();
    assert_eq!(v["returncode"], 0);
    assert_eq!(v["plot"], "Operating Point");
    let log: Vec<&str> = (v["log"].as_array().unwrap().iter())
        .map(|l| l.as_str().unwrap())
        .collect();
    let has = |pre: &str| log.iter().any(|l| l.starts_with(pre));
    assert!(has("Direct Newton iteration failed to find .op point."));
    assert!(has("Gmin stepping failed"));
    assert!(has("Source stepping failed"));
    assert!(has(
        "Pseudo Transient succeeded in finding the operating point"
    ));
}

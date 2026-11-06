//! Dot cards inside subcircuit bodies (decks `tests/decks/front/fe2/subdot/`,
//! LTspice 17.2.4 outputs in `tests/fixtures/ltspice/front/fe2/subdot/`). LTspice matches the
//! card word by its prefix and acts on `.tran`/`.meas` inside a subcircuit; it reports "Unknown
//! control card" for `.temp`/`.options`/`.step` there and runs on. Skips when the decks are not
//! present (nix build without `tests/`).

mod common;
use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::Command;

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

/// (exit code, stderr, log text) of `fastspice -b` on a copy of the deck.
fn run(name: &str) -> Option<(i32, String, String)> {
    let src = root().join(format!("tests/decks/front/fe2/subdot/{name}.net"));
    if !fs_spec::test_input(&src) {
        return None;
    }
    let dir = std::env::temp_dir().join(format!("fs-e2e-subdot-{name}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    std::fs::copy(&src, &deck).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .output_timeout()
        .expect("spawn fastspice");
    let log = std::fs::read(deck.with_extension("log"))
        .map(|b| fs_out::log::decode_log(&b))
        .unwrap_or_default();
    std::fs::remove_dir_all(&dir).ok();
    Some((
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stderr).into_owned(),
        log,
    ))
}

fn lt_log(name: &str) -> Option<String> {
    let p = root().join(format!(
        "tests/fixtures/ltspice/front/fe2/subdot/{name}.log"
    ));
    fs_spec::read_test_bytes(p).map(|b| fs_out::log::decode_log(&b))
}

/// The value of `.meas` result `name` (`name: AVG(i(v1))=<value> FROM ...`).
fn meas(log: &str, name: &str) -> Option<f64> {
    log.lines().find_map(|l| {
        let rest = l.trim().strip_prefix(name)?.strip_prefix(": ")?;
        rest.split('=')
            .nth(1)?
            .split_whitespace()
            .next()?
            .parse()
            .ok()
    })
}

/// `.parameter`/`.parameters` are `.param` (in a subcircuit and at the top level), and the
/// subcircuit's own value wins over the global one: `i1` as LTspice's log.
#[test]
fn parameter_aliases_match_ltspice() {
    for (name, want) in [
        ("sd_ref", -1e-3),
        ("sd_parameters", -5e-4),
        ("sd_parameter", -5e-4),
        ("sd_parameters_local", -5e-4),
        ("sd_top_parameters", -5e-4),
        ("sd_timedomain", -1e-3),
        ("sd_temp", -1e-3),
        ("sd_tempx", -1e-3),
        ("sd_opt", -1e-3),
        ("sd_step", -1e-3),
    ] {
        let Some((code, err, log)) = run(name) else {
            return;
        };
        assert_eq!(code, 0, "{name}: {err}");
        let ours = meas(&log, "i1").unwrap_or_else(|| panic!("{name}: no i1 in {log}"));
        assert!(
            (ours - want).abs() <= 1e-12,
            "{name}: i1 {ours:e}, want {want:e}"
        );
        if let Some(lt) = lt_log(name) {
            let l = meas(&lt, "i1").unwrap_or_else(|| panic!("{name}: no i1 in LTspice log"));
            assert!((l - want).abs() <= 1e-12, "{name}: LTspice i1 {l:e}");
        }
    }
    // the ignored cards are LTspice's "Unknown control card" (it runs on without them)
    for name in ["sd_temp", "sd_tempx", "sd_opt", "sd_step", "sd_foo"] {
        if let Some(lt) = lt_log(name) {
            assert!(lt.contains("Unknown control card"), "{name}: {lt}");
        }
    }
}

/// A duplicate `.parameters` of a global `.param` is LTspice's fatal "Duplicate definitions".
#[test]
fn duplicate_parameters_is_fatal() {
    let Some((code, err, _)) = run("sd_dup_parameters") else {
        return;
    };
    assert_ne!(code, 0);
    assert!(err.contains("lt:param:duplicate"), "{err}");
    if let Some(lt) = lt_log("sd_dup_parameters") {
        assert!(lt.contains("Duplicate definitions"), "{lt}");
    }
}

/// Cards LTspice acts on from inside a subcircuit (or reads by prefix as another card) are
/// declined, never ignored: `.tran` and `.meas` run (LTspice's log has `i1` resp. `i2`),
/// `.paramz`/`.funcx` define, `.endss`/`.endsx` close the subcircuit (LTspice's `i1` is that of
/// a second 1k at the top level), `.modelz` defines a model `z`. `.foo` (LTspice: unknown) is
/// declined as well: the card word alone does not tell an unknown card from a prefix match.
#[test]
fn acting_cards_in_subckt_decline() {
    for (name, lt_i1) in [
        ("sd_tran", Some(-1e-3)),
        ("sd_meas", Some(-1e-3)),
        ("sd_paramz", Some(-5e-4)),
        ("sd_funcx", Some(-5e-4)),
        ("sd_endss", Some(-2e-3)),
        ("sd_endsx", Some(-2e-3)),
        ("sd_modelz", None),
        ("sd_foo", Some(-1e-3)),
    ] {
        let Some((code, err, _)) = run(name) else {
            return;
        };
        assert_ne!(code, 0, "{name}");
        assert!(err.contains(":in-subckt"), "{name}: {err}");
        if let (Some(lt), Some(want)) = (lt_log(name), lt_i1) {
            let l = meas(&lt, "i1").unwrap_or_else(|| panic!("{name}: no i1 in LTspice log"));
            assert!((l - want).abs() <= 1e-12, "{name}: LTspice i1 {l:e}");
        }
    }
    if let Some(lt) = lt_log("sd_meas") {
        assert!(
            meas(&lt, "i2").is_some(),
            "LTspice runs the .meas inside the subcircuit"
        );
    }
}

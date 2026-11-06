//! G1 stop message: a non-finite STEP stamp stops the operating point with a message that
//! names the first non-finite target (its unknown; for a B voltage source the branch row
//! `i(b1)`) and the instance(s) stamping it. Probes `tests/decks/front/parity/ctx_*` /
//! `stp_div`, where LTspice 17.2.4 carries the inf/NaN into its outputs (fixtures
//! `tests/fixtures/ltspice/front/parity/`) and fastspice stops by design (two
//! evaluation contexts, X8, G1). Skips when the decks are not present.

use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::Command;

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

/// (exit code, stderr) of `fastspice -b` on a private copy of the parity deck `name`.
fn run(name: &str) -> Option<(i32, String)> {
    let src = root().join("tests/decks/front/parity");
    if !fs_spec::test_input(&src.join(format!("{name}.net"))) {
        return None;
    }
    let dir = std::env::temp_dir().join(format!("fs-e2e-g1w-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    std::fs::copy(src.join(format!("{name}.net")), &deck).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .output_timeout()
        .expect("spawn fastspice");
    std::fs::remove_dir_all(&dir).ok();
    Some((
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    ))
}

fn lt_log(name: &str) -> String {
    let b = std::fs::read(root().join(format!("tests/fixtures/ltspice/front/parity/{name}.log")))
        .unwrap_or_default();
    // LTspice logs are UTF-16LE
    let u: Vec<u16> = b
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    String::from_utf16_lossy(&u)
}

#[test]
fn g1_stop_names_node_and_element() {
    // (deck, LTspice's non-finite value in its log)
    for (name, lt) in [
        ("ctx_div0_op", "inf"),
        ("ctx_zdz_b", "nan"),
        ("ctx_exp1k_op", "inf"),
    ] {
        let Some((code, err)) = run(name) else { return };
        assert!(
            lt_log(name).contains(lt),
            "{name}: LTspice fixture no longer {lt}"
        );
        assert_ne!(code, 0, "{name}: {err}");
        assert!(err.contains("non-finite STEP stamp (G1)"), "{name}: {err}");
        assert!(
            err.contains("RHS row of 'i(b1)'"),
            "{name}: no unknown named: {err}"
        );
        assert!(
            err.contains("stamped by b1 (Step cell = "),
            "{name}: no element named: {err}"
        );
    }
    // .step: the first point (z = 0) stops; both B sources divide by z, the first one is named
    let Some((code, err)) = run("stp_div") else {
        return;
    };
    assert_ne!(code, 0, "stp_div: {err}");
    assert!(err.contains("non-finite STEP stamp (G1)"), "stp_div: {err}");
    assert!(
        err.contains("stamped by b1 (Step cell = inf)"),
        "stp_div: {err}"
    );
}

/// (exit code, stderr) of `fastspice -b` on the inline deck `text`.
fn run_text(tag: &str, text: &str) -> (i32, String) {
    let dir = std::env::temp_dir().join(format!("fs-e2e-g1w-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{tag}.net"));
    std::fs::write(&deck, text).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .output_timeout()
        .expect("spawn fastspice");
    std::fs::remove_dir_all(&dir).ok();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// G1 inside a transient only cuts the step; when the cuts end in a step-failure stop, the
/// stop message names the G1 cuts since the last accepted point and what the last one found:
/// a STEP stamp (a PWL value `1e400` parses to inf from 0.5 ms on) and the linear solve (a
/// `1e200` PWL step through an E gain of `1e200` overflows V(d)). Every retry past 0.5 ms fails
/// again, so the step shrinks to the floor and the run stops with "Timestep too small".
/// Expression results saturate at 1e200 (fs-expr prim.rs), so a B-source `exp()` overflow never
/// reaches G1 (it runs on at 1e200 with a G12 warning). Message text only; trajectory unchanged.
#[test]
fn g1_transient_stop_names_the_target() {
    for (tag, deck, want) in [
        (
            "tran_step",
            "* STEP stamp\nV1 b 0 PWL(0 0 0.5m 0 0.5m 1e400)\nR1 b 0 1k\n\
             .tran 0 1m\n.end\n",
            "non-finite value: RHS row of 'i(v1)' = inf, stamped by v1",
        ),
        (
            "tran_solve",
            "* linear solve\nV1 b 0 PWL(0 0 0.5m 0 0.5m 1e200)\nE1 d 0 b 0 1e200\n\
             R1 d 0 1k\n.tran 0 1m\n.end\n",
            "non-finite value: linear solve result of 'd' = inf",
        ),
    ] {
        let (code, err) = run_text(tag, deck);
        assert_ne!(code, 0, "{tag}: {err}");
        assert!(err.contains("Timestep too small"), "{tag}: {err}");
        assert!(
            err.contains("G1 cut the step ")
                && err.contains(" since the last accepted point, last: "),
            "{tag}: no G1 cause: {err}"
        );
        assert!(err.contains(want), "{tag}: target not named: {err}");
    }
}

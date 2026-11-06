//! Check mode (T0 ≡ T1) across a retried transient attempt: deck
//! `tests/decks/core/skip_retry.net` (fs-testgen seed 3000144, minimised) diverges, Newton fails
//! at the step floor and the attempt is retried at the same `(t, h)` after S0 := S1. The diode's
//! T1 exact-skip record then matched state0 (the recorded inputs) while state0 no longer held
//! the recorded outputs: the hit left vd/cd/gd/q/iq at S1 (check mode mismatch on s0, exit 5).
//! Both tiers end in the same "Timestep too small" (exit 1); only a mismatch fails the test (the
//! mechanism itself is covered by `fs-dev` `t0_equals_t1_per_kind_retry`).
mod common;

use fs_spec::OutputTimeout as _;
use std::process::Command;

use common::root;

#[test]
fn retried_attempt_passes_check_mode() {
    let name = "skip_retry";
    let dir = std::env::temp_dir().join(format!("fs-e2e-{name}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    std::fs::copy(root().join(format!("tests/decks/core/{name}.net")), &deck).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .args(["-b", "--no-raw", "--mode", "check"])
        .arg(&deck)
        .output_timeout()
        .expect("spawn fastspice");
    std::fs::remove_dir_all(&dir).ok();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.code() != Some(5) && !err.contains("check mode mismatch"),
        "{name}: {err}"
    );
}

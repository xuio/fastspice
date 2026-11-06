//! Runtime warning `lt:model:MOS2:warn:punch-through` (mos23 SPEC open item 1)
//! `fastspice -b` on `tests/decks/core/mos2_pt_{hit,none}.net` in run and check
//! mode. The warning names exactly the level-2 instances that reached the punch-through clamp
//! in strong inversion at a final point, once per instance; run and check mode (T0 ≡ T1) log
//! the same line. Skips when the decks are not present (nix build without `tests/`).

mod common;
use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::Command;

const KEY: &str = "lt:model:MOS2:warn:punch-through";

fn deck(name: &str) -> PathBuf {
    fs_spec::manifest_dir!().join(format!("../../tests/decks/core/{name}.net"))
}

/// `fastspice -b [--mode check]` on a copy of the deck: (exit code, its KEY device lines).
fn run(name: &str, check: bool) -> (i32, Vec<String>) {
    let dir = std::env::temp_dir().join(format!(
        "fs-e2e-mos2pt-{name}-{check}-{}",
        common::tmp_tag()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let d = dir.join(format!("{name}.net"));
    std::fs::copy(deck(name), &d).unwrap();
    let mut cmd = Command::new(fs_spec::bin_exe!("fastspice"));
    cmd.arg("-b");
    if check {
        cmd.args(["--mode", "check"]);
    }
    let out = cmd.arg(&d).output_timeout().expect("spawn fastspice");
    let log = fs_out::log::decode_log(&std::fs::read(d.with_extension("log")).unwrap_or_default());
    std::fs::remove_dir_all(&dir).ok();
    let lines = log
        .lines()
        .filter(|l| l.starts_with(&format!("device {KEY}:")))
        .map(str::to_owned)
        .collect();
    (out.status.code().unwrap_or(-1), lines)
}

#[test]
fn mos2_punch_through_warning() {
    if !fs_spec::test_input(&deck("mos2_pt_hit")) {
        eprintln!("skip: decks not present");
        return;
    }
    let (code, hit) = run("mos2_pt_hit", false);
    assert_eq!(code, 0);
    assert_eq!(hit.len(), 1, "{hit:?}");
    // once, for M1 only (M2 never clamps)
    assert!(
        hit[0].contains(": 1 (") && hit[0].ends_with(" on m1"),
        "{hit:?}"
    );
    let (code, none) = run("mos2_pt_none", false);
    assert_eq!(code, 0);
    assert!(none.is_empty(), "{none:?}");
    // check mode (T0 ≡ T1 per iteration): same outcome, same line
    let (code, hit_ck) = run("mos2_pt_hit", true);
    assert_eq!(code, 0);
    assert_eq!(hit_ck, hit);
    let (code, none_ck) = run("mos2_pt_none", true);
    assert_eq!(code, 0);
    assert!(none_ck.is_empty(), "{none_ck:?}");
}

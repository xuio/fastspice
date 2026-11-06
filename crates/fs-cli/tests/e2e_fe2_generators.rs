//! The fe2 probe-deck generators (`tests/decks/front/fe2/{ota,expr,sw}/make_*.py`) on a copy
//! of their folder: a run keeps every file already in the folder (hand-written decks
//! live next to the generated ones) and reproduces the committed generated decks byte for byte.
//! Needs `python3` (ci.sh needs it too).

use fs_spec::OutputTimeout as _;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

/// Regular files of `dir` (no subfolders) by name.
fn files(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut m = BTreeMap::new();
    for e in std::fs::read_dir(dir).unwrap() {
        let e = e.unwrap();
        if e.file_type().unwrap().is_file() {
            m.insert(
                e.file_name().to_string_lossy().into_owned(),
                std::fs::read(e.path()).unwrap(),
            );
        }
    }
    m
}

fn check(sub: &str) {
    let src = root().join("tests/decks/front/fe2").join(sub);
    let before = files(&src);
    let tmp = std::env::temp_dir().join(format!("fs-gen-{sub}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    for (name, bytes) in &before {
        std::fs::write(tmp.join(name), bytes).unwrap();
    }
    let script = format!("make_{sub}.py");
    let out = Command::new("python3")
        .arg(tmp.join(&script))
        .current_dir(&tmp)
        .output_timeout()
        .expect("python3 runs");
    assert!(
        out.status.success(),
        "{script}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let after = files(&tmp);
    let _ = std::fs::remove_dir_all(&tmp);
    let lost: Vec<_> = before.keys().filter(|k| !after.contains_key(*k)).collect();
    assert!(lost.is_empty(), "{script} deleted {lost:?}");
    let changed: Vec<_> = before
        .iter()
        .filter(|(k, v)| after.get(*k) != Some(*v))
        .map(|(k, _)| k)
        .collect();
    assert!(
        changed.is_empty(),
        "{script} output differs from the committed {changed:?}"
    );
    let new: Vec<_> = after.keys().filter(|k| !before.contains_key(*k)).collect();
    assert!(new.is_empty(), "{script} writes uncommitted {new:?}");
}

#[test]
fn ota_generator_keeps_hand_written_decks() {
    check("ota");
}

#[test]
fn expr_generator_keeps_other_files() {
    check("expr");
}

#[test]
fn sw_generator_keeps_other_files() {
    check("sw");
}

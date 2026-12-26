//! `fastspice --version` format: four lines, in this order and with these
//! prefixes, because `xtask fsref` (the `source` line), release/manifest.py (the first two lines)
//! and job logs parse it:
//!   fastspice <version> (<spec>)
//!   <arch>-<os>, fma <impl>
//!   source <32 hex | unknown>
//!   commit <12 hex [+dirty] | unknown>

mod common;
use fs_spec::OutputTimeout as _;
use std::process::Command;

fn is_hex(s: &str, n: usize) -> bool {
    s.len() == n && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

#[test]
fn version_prints_source_then_commit() {
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("--version")
        .output_timeout()
        .expect("spawn fastspice");
    assert!(out.status.success(), "--version exit {:?}", out.status);
    let text = String::from_utf8(out.stdout).expect("utf-8");
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 4, "--version lines: {text:?}");
    assert!(
        lines[0].starts_with("fastspice ") && lines[0].ends_with(')'),
        "{text:?}"
    );
    assert!(lines[1].contains(", fma "), "{text:?}");
    let src = lines[2]
        .strip_prefix("source ")
        .expect("third line `source <hash>`");
    assert!(src == "unknown" || is_hex(src, 32), "source {src:?}");
    let commit = lines[3]
        .strip_prefix("commit ")
        .expect("fourth line `commit <id>`");
    let hex = commit.strip_suffix("+dirty").unwrap_or(commit);
    assert!(commit == "unknown" || is_hex(hex, 12), "commit {commit:?}");
    // the printed value is the library constant, already in the printed form
    assert_eq!(commit, fs_cli::GIT_COMMIT);
    assert_eq!(
        fs_cli::gitcommit::parse_commit(commit).as_deref(),
        (commit != "unknown").then_some(commit)
    );
}

/// The `.raw` header `Command:` line and the `.log` program line name the product version
/// (this crate's version), not an engine crate's version.
#[test]
fn raw_and_log_name_the_product_version() {
    let dir = std::env::temp_dir().join(format!("fs-e2e-version-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join("ver.net");
    std::fs::write(&deck, "* version\nV1 a 0 1\nR1 a 0 1k\n.op\n.end\n").unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .output_timeout()
        .expect("spawn fastspice");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let raw = std::fs::read(deck.with_extension("raw")).unwrap();
    let log: String = std::fs::read(deck.with_extension("log"))
        .unwrap()
        .iter()
        .filter(|&&b| b != 0)
        .map(|&b| b as char)
        .collect();
    std::fs::remove_dir_all(&dir).ok();
    // Header and log are UTF-16LE text (ASCII here): drop the zero high bytes.
    let head: String = raw
        .iter()
        .take(4000)
        .filter(|&&b| b != 0)
        .map(|&b| b as char)
        .collect();
    let want = format!("Command: fastspice {} (", env!("CARGO_PKG_VERSION"));
    assert!(head.contains(&want), "raw header lacks {want:?}:\n{head}");
    let want = format!("fastspice {} (", env!("CARGO_PKG_VERSION"));
    assert!(log.contains(&want), "log lacks {want:?}:\n{log}");
}

//! `fastspice --version` format: four lines, in this order and with these
//! prefixes, because `xtask fsref` (the `source` line), release/manifest.py (the first two lines)
//! and job logs parse it:
//!   fastspice <version> (<spec>)
//!   <arch>-<os>, fma <impl>
//!   source <32 hex | unknown>
//!   commit <12 hex [+dirty] | unknown>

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

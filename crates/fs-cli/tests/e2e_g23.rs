//! G23: the round-off-scale-step solve check. The check reads the last
//! load's system and writes only scratch buffers, so on a deck where it runs but never rejects
//! the outputs are bit-identical with `.options fs_g23=0` (the check off).
//! G24: the round-off step floor keeps step-error cuts out of the
//! round-off-scale range; `.options fs_g24=0` restores the old path.

use fs_spec::OutputTimeout as _;
use std::path::{Path, PathBuf};
use std::process::Command;

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

/// `fastspice -b --stats` on a copy of `deck` with `.options <opts>` after the title line:
/// (exit code, raw bytes, stats.json).
fn run(deck: &Path, opts: &str) -> (i32, Vec<u8>, serde_json::Value) {
    let tag: String = opts.chars().filter(char::is_ascii_alphanumeric).collect();
    let dir = std::env::temp_dir().join(format!("fs-e2e-g23-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let text = std::fs::read_to_string(deck).unwrap();
    let (title, rest) = text.split_once('\n').unwrap();
    let copy = dir.join("d.net");
    std::fs::write(&copy, format!("{title}\n.options {opts}\n{rest}")).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&copy)
        .arg("--stats")
        .output_timeout()
        .expect("spawn fastspice");
    let raw = undated(&std::fs::read(copy.with_extension("raw")).unwrap_or_default());
    let stats = std::fs::read_to_string(copy.with_extension("stats.json")).expect("stats");
    std::fs::remove_dir_all(&dir).ok();
    (
        out.status.code().unwrap_or(-1),
        raw,
        serde_json::from_str(&stats).expect("stats json"),
    )
}

/// The raw file without its header's `Date:` line (UTF-16LE header, binary after `Binary:`).
fn undated(raw: &[u8]) -> Vec<u8> {
    let u: Vec<u16> = raw
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    let text = String::from_utf16_lossy(&u);
    let Some(i) = text.find("Binary:\n") else {
        return raw.to_vec();
    };
    let head: String = text[..i]
        .lines()
        .filter(|l| !l.starts_with("Date:"))
        .collect::<Vec<_>>()
        .join("\n");
    let mut out: Vec<u8> = head.encode_utf16().flat_map(u16::to_le_bytes).collect();
    out.extend_from_slice(&raw[2 * text[..i].encode_utf16().count()..]);
    out
}

#[test]
fn g23_check_without_reject_is_bit_identical() {
    // a 6 ns ringing switch deck that crawls at round-off-scale steps (hundreds of G23 checks,
    // all resolved)
    let deck = root().join("tests/decks/g6/ring6n_sw.net");
    if !fs_spec::test_input(&deck) {
        return;
    }
    // G24 off: its floor keeps these steps out of the G23 range
    let (c1, raw1, s1) = run(&deck, "fs_g23=1 fs_g24=0");
    let (c0, raw0, s0) = run(&deck, "fs_g23=0 fs_g24=0");
    assert_eq!((c1, c0), (0, 0));
    let checks = s1["g23_checks"].as_u64().unwrap_or(0);
    assert!(checks > 100, "the check runs: {checks}");
    assert_eq!(s1["g23_rejects"].as_u64(), Some(0));
    assert_eq!(s0["g23_checks"].as_u64().unwrap_or(0), 0, "off: no check");
    assert!(!raw1.is_empty());
    assert!(raw1 == raw0, "outputs differ with the check on");
    assert_eq!(s1["points"], s0["points"]);
}

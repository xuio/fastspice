//! The DC floating-node check (`fs-core` plan.rs `dc_groups`) follows
//! fastspice's own EXTOSC stamp: without Icharge/Idischarge, n2 is a Thevenin source behind
//! 100 ohm to com, so a node that reaches n2 through a resistor is
//! not floating. LTspice refuses a plain-text EXTOSC, so the EXTOSC deck has no
//! LTspice fixture; the LT evidence is an external deck with chip F (LTspice 17.2.4
//! prints no floating line). A real floating island with a current source keeps
//! LTspice's ERROR line (probe `core/float_r_isrc`).

mod common;
use fs_spec::OutputTimeout as _;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Run `fastspice -b` on a copy of `tests/decks/<rel>.net`; `(exit, stderr + .log text)`.
fn run(rel: &str) -> (i32, String) {
    let src = fs_spec::manifest_dir!().join(format!("../../tests/decks/{rel}.net"));
    let name = Path::new(rel)
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let dir: PathBuf =
        std::env::temp_dir().join(format!("fs-e2e-floatx-{name}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    std::fs::copy(&src, &deck).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .output_timeout()
        .expect("spawn fastspice");
    let mut text = String::from_utf8_lossy(&out.stderr).into_owned();
    text.push_str(&String::from_utf8_lossy(&out.stdout));
    if let Ok(b) = std::fs::read(deck.with_extension("log")) {
        // the .log is UTF-16LE as LTspice's
        let u: Vec<u16> = b
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        text.push_str(&String::from_utf16_lossy(&u));
    }
    std::fs::remove_dir_all(&dir).ok();
    (out.status.code().unwrap_or(-1), text)
}

fn floating_lines(text: &str) -> Vec<&str> {
    text.lines().filter(|l| l.contains("is floating")).collect()
}

#[test]
fn extosc_n2_through_resistor_is_not_floating() {
    let (rc, text) = run("devprobe/float_extosc_n2r");
    assert_eq!(rc, 0, "{text}");
    let bad: Vec<&str> = floating_lines(&text)
        .into_iter()
        .filter(|l| l.contains("Node A ") || l.contains("Node N2 ") || l.contains("current source"))
        .collect();
    assert!(bad.is_empty(), "false floating line(s): {bad:?}\n{text}");
}

#[test]
fn real_floating_island_with_current_source_keeps_error_line() {
    let (rc, text) = run("core/float_r_isrc");
    assert_eq!(rc, 0, "{text}");
    assert!(
        text.contains("ERROR: Node Y is floating and connected to current source I1"),
        "{text}"
    );
}

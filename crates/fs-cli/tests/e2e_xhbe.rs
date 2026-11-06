//! order-1 step after an inductor-current interruption (`.options fs_xhbe`)
//! where it fires, and that a deck whose switch opening
//! interrupts no inductor current stays bit-identical.
mod common;
use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::Command;

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

/// `fastspice -b --stats --raw-double --mode <mode> [--option o]...` on the deck `rel` in a fresh
/// directory: (stats `xhbe`, raw data bytes after the header).
fn run(rel: &str, mode: &str, opts: &[&str]) -> (u64, Vec<u8>) {
    let name = std::path::Path::new(rel)
        .file_stem()
        .unwrap()
        .to_str()
        .unwrap();
    let dir = std::env::temp_dir().join(format!(
        "fs-e2e-xhbe-{name}-{mode}-{}-{}",
        if opts.is_empty() {
            "def".to_string()
        } else {
            opts.join("-").replace('=', "")
        },
        common::tmp_tag()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    std::fs::copy(root().join(rel), &deck).unwrap();
    let mut cmd = Command::new(fs_spec::bin_exe!("fastspice"));
    cmd.args(["-b", "--stats", "--raw-double", "--mode", mode]);
    for o in opts {
        cmd.args(["--option", o]);
    }
    let out = cmd.arg(&deck).output_timeout().expect("spawn fastspice");
    assert!(
        out.status.success(),
        "{name} {mode}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stats: serde_json::Value = std::fs::read_to_string(deck.with_extension("stats.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(serde_json::Value::Null);
    let raw = std::fs::read(deck.with_extension("raw")).unwrap_or_default();
    std::fs::remove_dir_all(&dir).ok();
    // the header (ASCII or UTF-16LE) ends at "Binary:"
    let u16: Vec<u8> = "Binary:".bytes().flat_map(|b| [b, 0]).collect();
    let data = raw
        .windows(7)
        .position(|w| w == b"Binary:")
        .or_else(|| raw.windows(u16.len()).position(|w| w == u16.as_slice()))
        .map(|i| raw[i..].to_vec())
        .unwrap_or_default();
    (stats["xhbe"].as_u64().unwrap_or(u64::MAX), data)
}

/// island_crser: the switch opening interrupts LCH's current (default Rpar, tau 1 ps); the rule
/// fires once (in run and check mode alike), and `fs_xhbe=0` turns it off.
#[test]
fn xhbe_fires_once_at_the_island_opening() {
    let deck = "tests/decks/crawl/island_crser.net";
    // fs_swloc=0: the switch-crossing location (default) crosses the opening in a
    // floor-sized order-1 jump step, over which the current changes by less than half (the
    // steps after it resolve the 1 ps mode): the rule does not fire there
    let (n, _) = run(deck, "run", &[]);
    assert_eq!(n, 0, "xhbe on island_crser with the located opening");
    let (n, on) = run(deck, "run", &["fs_swloc=0"]);
    assert_eq!(n, 1, "xhbe on island_crser");
    let (n, _) = run(deck, "check", &["fs_swloc=0"]);
    assert_eq!(n, 1, "xhbe on island_crser in check mode");
    let (n, off) = run(deck, "run", &["fs_swloc=0", "fs_xhbe=0"]);
    assert_eq!(n, 0, "xhbe with fs_xhbe=0");
    assert_ne!(on, off, "the order-1 step changes the trajectory");
}

/// sc_nodz: free hard switches open with inductors on the deck, but no inductor current changes
/// by more than half at an opening point: the rule never fires and the output is bit-identical
/// to `fs_xhbe=0`.
#[test]
fn xhbe_not_firing_deck_is_bit_identical() {
    let deck = "tests/decks/sw_interrupt/sc_nodz.net";
    let (n, on) = run(deck, "run", &[]);
    assert_eq!(n, 0, "xhbe on sc_nodz");
    let (n, off) = run(deck, "run", &["fs_xhbe=0"]);
    assert_eq!(n, 0);
    assert!(!on.is_empty());
    assert!(on == off, "sc_nodz output differs with fs_xhbe=0");
}

//! Result-neutral loud notices:
//! - `g2_unguarded_warns` (G2): a jump accepted after the node's G2 firing
//!   bound is spent is reported in the log, on stderr and as `g2_unguarded` in stats.json.
//! - `blend_alternation_counted`: a sustained alternation that the output
//!   blend cancels is counted in stats.json only, with no WARNING (on the
//!   public decks it mostly marks ordinary capacitive trap ringing).
//! - `roundoff_spike_warns` / `roundoff_kick_is_quiet` (G12):
//!   a node jump beyond its initial G2 envelope within a round-off-scale step that returns
//!   within a few points is reported (log, stderr, `g12_jump`); a lasting ideal kick is not.
//! - `roundoff_spike_keeps_pulse_under_g2_floor_rule` (G2):
//!   the G2 floor rule leaves a floor step reached through breakpoints alone (real pulse kept).
//! - `ordinary_deck_is_quiet`: no notice on an ordinary RC deck (counters 0).

mod common;
use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::Command;

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

struct Run {
    code: i32,
    stderr: String,
    log: String,
    stats: String,
}

fn run(rel: &str) -> Run {
    run_with(rel, &[])
}

fn run_with(rel: &str, args: &[&str]) -> Run {
    let src = root().join(rel);
    assert!(src.exists(), "missing test deck {}", src.display());
    let name = src.file_stem().unwrap().to_string_lossy().into_owned();
    let dir = std::env::temp_dir().join(format!("fs-e2e-notice-{name}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    // roundoff_spike: an edge of 0.1 fs gets several steps since and is no jump any more; one
    // of 1e-18 s is a single step (the smallest there is)
    let text = std::fs::read_to_string(&src).unwrap();
    let text = text.replace("100n 0.1f 0.1f 0.1f", "100n 0.001f 0.001f 0.001f");
    std::fs::write(&deck, text).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .arg("--stats")
        .args(args)
        .output_timeout()
        .expect("spawn fastspice");
    let log = std::fs::read(deck.with_extension("log")).unwrap_or_default();
    let log = String::from_utf16_lossy(
        &log.chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect::<Vec<_>>(),
    );
    let stats = std::fs::read_to_string(deck.with_extension("stats.json")).unwrap_or_default();
    std::fs::remove_dir_all(&dir).ok();
    Run {
        code: out.status.code().unwrap_or(-1),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        log,
        stats,
    }
}

/// The integer counter `key` of a stats.json text.
fn counter(stats: &str, key: &str) -> Option<u64> {
    let at = stats.find(&format!("\"{key}\":"))? + key.len() + 3;
    let s = stats[at..].trim_start();
    s[..s.find(|c: char| !c.is_ascii_digit())?].parse().ok()
}

const G2_W: &str = "WARNING: unguarded voltage jump";
const BLEND_W: &str = "point-to-point alternation";
const JUMP_W: &str = "within one round-off-scale step";

#[test]
fn roundoff_spike_warns() {
    let r = run("tests/decks/notice/roundoff_spike.net");
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert!(
        r.stderr.contains(JUMP_W) && r.stderr.contains("V(n)"),
        "{}",
        r.stderr
    );
    assert_eq!(r.log.matches(JUMP_W).count(), 1, "{}", r.log);
    assert!(
        counter(&r.stats, "g12_jump").is_some_and(|n| n > 0),
        "{}",
        r.stats
    );
    assert!(!r.stderr.contains(G2_W), "{}", r.stderr);
}

/// G2 floor rule (G2): the pulse edges force order-1 steps
/// below the G2 retry floor, so G2's retry repeats the fired attempt (`g2_floor`), but no Newton
/// failure cut the step there: the confirming retry stays and the real 1e5 V pulse is kept (as
/// in LTspice 17.2.4, V(n) = 1e5 at two points). The plain prototype that handled
/// every such firing as a Newton failure stepped over the pulse (g12_jump 0, LTspice wavecmp
/// PASS -> WARN).
#[test]
fn roundoff_spike_keeps_pulse_under_g2_floor_rule() {
    let r = run_with(
        "tests/decks/notice/roundoff_spike.net",
        &["--option", "fs_g2floor=1"],
    );
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert!(
        counter(&r.stats, "g2_floor").is_some_and(|n| n > 0),
        "{}",
        r.stats
    );
    assert_eq!(counter(&r.stats, "g2_floor_nf"), Some(0), "{}", r.stats);
    assert_eq!(counter(&r.stats, "g2_floor_dc"), Some(0), "{}", r.stats);
    assert!(
        counter(&r.stats, "g12_jump").is_some_and(|n| n > 0),
        "{}",
        r.stats
    );
}

#[test]
fn roundoff_kick_is_quiet() {
    let r = run("tests/decks/notice/roundoff_kick.net");
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert!(
        !r.stderr.contains(JUMP_W) && !r.log.contains(JUMP_W),
        "{}",
        r.log
    );
    assert_eq!(counter(&r.stats, "g12_jump"), Some(0), "{}", r.stats);
}

#[test]
fn g2_unguarded_warns() {
    let r = run("tests/decks/notice/g2_unguarded.net");
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert!(
        r.stderr.contains(G2_W) && r.stderr.contains("V(n)"),
        "{}",
        r.stderr
    );
    assert_eq!(r.log.matches(G2_W).count(), 1, "{}", r.log);
    assert!(
        counter(&r.stats, "g2_unguarded").is_some_and(|n| n > 0),
        "{}",
        r.stats
    );
    assert!(!r.stderr.contains(BLEND_W), "{}", r.stderr);
}

#[test]
fn blend_alternation_counted() {
    let r = run("tests/decks/notice/blend_ring.net");
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert!(!r.stderr.contains(BLEND_W), "{}", r.stderr);
    assert!(!r.log.contains(BLEND_W), "{}", r.log);
    assert!(
        counter(&r.stats, "blend_alt_sustained").is_some_and(|n| n > 0),
        "{}",
        r.stats
    );
    assert!(!r.stderr.contains(G2_W), "{}", r.stderr);
}

/// The probe's stiff buffer node V(ctl) alternates point to point in
/// the solver (not only in the blended rows); counted in stats.json, never a WARNING (the
/// sweep found the same signature on decision chatter and ordinary trap ringing). With the edge of
/// the `tanh` located the node does not ring, so the counter is tested without that.
#[test]
fn voltage_alternation_counted() {
    let r = run_with(
        "tests/decks/notice/blend_ring.net",
        &["--option", "fs_bedge=0"],
    );
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert!(
        counter(&r.stats, "valt_sustained").is_some_and(|n| n > 0),
        "{}",
        r.stats
    );
    assert!(
        counter(&r.stats, "valt_run_max")
            .is_some_and(|n| n >= u64::from(fs_spec::guards::VALT_RUN)),
        "{}",
        r.stats
    );
    assert!(!r.stderr.contains("alternation"), "{}", r.stderr);
    assert!(!r.log.contains("alternation"), "{}", r.log);
}

#[test]
fn ordinary_deck_is_quiet() {
    let r = run("tests/decks/core/rc_corner.net");
    assert_eq!(r.code, 0, "{}", r.stderr);
    for w in [G2_W, BLEND_W, JUMP_W] {
        assert!(!r.stderr.contains(w) && !r.log.contains(w), "{}", r.log);
    }
    for k in [
        "g2_unguarded",
        "blend_alt_sustained",
        "g12_jump",
        "valt_sustained",
    ] {
        assert_eq!(counter(&r.stats, k), Some(0), "{k}: {}", r.stats);
    }
}

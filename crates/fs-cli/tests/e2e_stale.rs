//! Outputs of a failed run: a run that fails or is
//! declined leaves none of an earlier run's `.log`/`.raw`/`.stats.json` behind (a reader would
//! take the old complete-looking file for this run's): serial, parallel points, a declined
//! deck, `--stats` (the failed run's own `.stats.json` is written) and a multi-machine batch
//! (`--hosts`, a fake ssh host). A deck whose name is one of its outputs (`d.log`) is refused
//! before any file is touched (more cases in e2e_outclash.rs). Decks are written here
//! (self-contained).
mod common;
use fs_spec::OutputTimeout as _;
use fs_spec::tempdir::TempDir;
use std::path::Path;
use std::process::Command;

/// Fails in the OP of step 3 (exit 1).
const FAILS: &str = "* fails in the op of step 3\n\
V1 a 0 1\n\
R1 a b 1k\n\
B1 b 0 I=V(b)*0.1m*(1/({k}-2))\n\
.step param k 0 4 1\n\
.tran 1u 10u\n\
.end\n";

/// Declined (exit 3): a load current source in `.noise`.
const DECLINED: &str = "* declined\nV1 b 0 1 AC 1\nR1 b a 1k\nI1 a 0 1m load\n\
.noise V(a) V1 dec 2 1k 1Meg\n.end\n";

const OLD: &[u8] = b"an old complete-looking output";

fn plant(dir: &Path, stem: &str) {
    for ext in ["log", "raw", "stats.json"] {
        std::fs::write(dir.join(format!("{stem}.{ext}")), OLD).unwrap();
    }
}

fn run(dir: &Path, deck: &str, args: &[&str]) -> (Option<i32>, String) {
    let o = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(dir.join(deck))
        .args(args)
        .output_timeout()
        .expect("run fastspice");
    (
        o.status.code(),
        String::from_utf8_lossy(&o.stderr).into_owned(),
    )
}

fn old_left(dir: &Path, stem: &str) -> Vec<String> {
    ["log", "raw", "stats.json"]
        .iter()
        .map(|e| format!("{stem}.{e}"))
        .filter(|n| std::fs::read(dir.join(n)).is_ok_and(|b| b == OLD))
        .collect()
}

#[test]
fn a_failed_or_declined_run_leaves_no_old_output() {
    for (tag, text, args, code) in [
        ("fail", FAILS, &[][..], 1),
        ("fail-jobs3", FAILS, &["--jobs", "3"][..], 1),
        ("fail-noraw", FAILS, &["--no-raw"][..], 1),
        ("fail-stats", FAILS, &["--stats"][..], 1),
        ("declined", DECLINED, &[][..], 3),
        ("declined-stats", DECLINED, &["--stats"][..], 3),
    ] {
        let t = TempDir::new(&format!("fs-e2e-stale-{tag}"));
        let dir = t.path();
        std::fs::write(dir.join("d.net"), text).unwrap();
        plant(dir, "d");
        let (c, err) = run(dir, "d.net", args);
        assert_eq!(c, Some(code), "{tag}: {err}");
        let left = old_left(dir, "d");
        // only outputs this run does not write stay (`--no-raw`: the .raw, no `--stats`:
        // the .stats.json), as after a successful run
        let mut keep: Vec<&str> = Vec::new();
        if args.contains(&"--no-raw") {
            keep.push("d.raw");
        }
        if !args.contains(&"--stats") {
            keep.push("d.stats.json");
        }
        assert_eq!(left, keep, "{tag}: old outputs left: {left:?}; {err}");
        // the run's own failure `.log`: its `Fatal Error:` line, never finished-looking
        let log = std::fs::read(dir.join("d.log")).map(|b| fs_out::log::decode_log(&b));
        assert!(
            log.as_ref()
                .is_ok_and(|l| l.contains("Fatal Error:") && !l.contains("elapsed time")),
            "{tag}: the failure .log: {log:?}"
        );
        if args.contains(&"--stats") && code == 1 {
            // the failed run's own stats (with its `failed` object) replace the old file
            let s = std::fs::read_to_string(dir.join("d.stats.json")).unwrap();
            assert!(s.contains("\"failed\""), "{tag}: {s}");
        }
    }
}

#[test]
fn a_failed_deck_of_a_hosts_batch_leaves_no_old_output() {
    let t = TempDir::new("fs-e2e-stale-hosts");
    let dir = t.path();
    std::fs::write(dir.join("d.net"), FAILS).unwrap();
    plant(dir, "d");
    let fs = fs_spec::bin_exe!("fastspice").display().to_string();
    let cache = dir.join("cache");
    let host = format!("ssh://hostA?jobs=1&cache={}&bin={fs}", cache.display());
    let ssh = fs_spec::bin_exe!("fs-test-ssh").display().to_string();
    let (c, err) = run(dir, "d.net", &["--hosts", &host, "--ssh-cmd", &ssh]);
    assert_eq!(c, Some(1), "{err}");
    assert_eq!(old_left(dir, "d"), ["d.stats.json"], "{err}");
    assert!(!dir.join("d.raw").exists(), "{err}");
    // the worker's failure `.log` is installed as a local run's
    let log = std::fs::read(dir.join("d.log")).map(|b| fs_out::log::decode_log(&b));
    assert!(
        log.as_ref()
            .is_ok_and(|l| l.contains("Fatal Error:") && !l.contains("elapsed time")),
        "the failure .log: {log:?}; {err}"
    );
}

/// A deck named like its own `.log` is a usage error: neither removed first nor written
/// over at the end; its bytes are unchanged and no other output is written.
#[test]
fn a_deck_named_like_its_log_is_refused_and_unchanged() {
    let t = TempDir::new("fs-e2e-stale-decklog");
    let dir = t.path();
    let text = "* deck named d.log\nV1 a 0 1\nR1 a 0 1k\n.op\n.end\n";
    std::fs::write(dir.join("d.log"), text).unwrap();
    let (c, err) = run(dir, "d.log", &[]);
    assert_eq!(c, Some(2), "{err}");
    assert!(err.contains("is the input deck"), "{err}");
    assert_eq!(std::fs::read_to_string(dir.join("d.log")).unwrap(), text);
    assert!(!dir.join("d.raw").exists(), "{err}");
}

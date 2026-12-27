//! No output of a run may be its input deck. Every output target (`.log`, `.raw`,
//! `.stats.json`, `--raw-stream`, an FRA raw name, `--jobs-report`) is checked against the
//! input decks before any file is removed, opened or truncated: the same name, a relative
//! path through `..`, a symlink, a hard link and another letter case on a case-insensitive
//! file system. A collision is a usage error (exit 2) naming both paths and the deck's bytes
//! are unchanged. `--raw-stream -` and a FIFO target still work. Decks are written here.
mod common;
use fs_spec::OutputTimeout as _;
use fs_spec::tempdir::TempDir;
use std::path::Path;
use std::process::Command;

const DECK: &str = "* outclash\nV1 a 0 PULSE(0 1 0 1u 1u 5u 10u)\nR1 a b 1k\nC1 b 0 1n\n\
.tran 20u\n.meas tran vmax MAX V(b)\n.end\n";

fn run(dir: &Path, args: &[&str]) -> (Option<i32>, String) {
    let o = Command::new(fs_spec::bin_exe!("fastspice"))
        .current_dir(dir)
        .arg("-b")
        .args(args)
        .output_timeout()
        .expect("run fastspice");
    (
        o.status.code(),
        String::from_utf8_lossy(&o.stderr).into_owned(),
    )
}

/// `args` run in `dir` is refused with exit 2 naming the deck, and `deck` keeps its bytes.
fn refused(dir: &Path, deck: &str, args: &[&str]) {
    let before = std::fs::read(dir.join(deck)).unwrap();
    let (c, err) = run(dir, args);
    assert_eq!(c, Some(2), "{args:?}: {err}");
    assert!(err.contains("is the input deck"), "{args:?}: {err}");
    assert_eq!(
        std::fs::read(dir.join(deck)).unwrap(),
        before,
        "{args:?}: the deck changed; {err}"
    );
}

#[test]
fn deck_named_like_its_raw_or_log() {
    let t = TempDir::new("fs-e2e-outclash-name");
    let dir = t.path();
    std::fs::write(dir.join("d.raw"), DECK).unwrap();
    std::fs::write(dir.join("e.log"), DECK).unwrap();
    refused(dir, "d.raw", &["d.raw"]);
    refused(dir, "e.log", &["e.log"]);
    // the stale outputs are not removed either
    assert!(!dir.join("d.log").exists());
    // without the colliding output the deck runs and stays as it was
    let (c, err) = run(dir, &["d.raw", "--no-raw"]);
    assert_eq!(c, Some(0), "{err}");
    assert_eq!(std::fs::read_to_string(dir.join("d.raw")).unwrap(), DECK);
    assert!(dir.join("d.log").exists());
}

#[test]
fn raw_stream_target_is_the_deck() {
    let t = TempDir::new("fs-e2e-outclash-stream");
    let dir = t.path();
    std::fs::create_dir(dir.join("sub")).unwrap();
    std::fs::write(dir.join("clash.net"), DECK).unwrap();
    refused(
        dir,
        "clash.net",
        &["clash.net", "--raw-stream", "clash.net"],
    );
    refused(
        dir,
        "clash.net",
        &["clash.net", "--raw-stream", "sub/../clash.net"],
    );
    let abs = dir.join("clash.net").display().to_string();
    refused(dir, "clash.net", &["clash.net", "--raw-stream", &abs]);
}

#[test]
fn jobs_report_is_a_deck() {
    let t = TempDir::new("fs-e2e-outclash-report");
    let dir = t.path();
    std::fs::write(dir.join("a.net"), DECK).unwrap();
    std::fs::write(dir.join("b.net"), DECK).unwrap();
    refused(dir, "b.net", &["a.net", "b.net", "--jobs-report", "b.net"]);
    refused(dir, "a.net", &["a.net", "--jobs-report", "./a.net"]);
}

/// `--bin` of `analyze stft` (a deck is simulated first) and `fft` is not the file they read.
#[test]
fn bin_output_is_the_input() {
    let t = TempDir::new("fs-e2e-outclash-bin");
    let dir = t.path();
    std::fs::write(dir.join("a.net"), DECK).unwrap();
    let (c, err) = run(dir, &["a.net"]);
    assert_eq!(c, Some(0), "{err}");
    let keep = |f: &str| std::fs::read(dir.join(f)).unwrap();
    let (deck, raw) = (keep("a.net"), keep("a.raw"));
    for (cmd, input) in [
        (vec!["analyze", "stft", "a.net", "V(b)"], "a.net"),
        (vec!["analyze", "stft", "a.raw", "V(b)"], "a.raw"),
        (vec!["fft", "a.raw", "V(b)"], "a.raw"),
    ] {
        let o = Command::new(fs_spec::bin_exe!("fastspice"))
            .current_dir(dir)
            .args(&cmd)
            .args(["--bin", &format!("./{input}")])
            .output_timeout()
            .expect("run fastspice");
        let err = String::from_utf8_lossy(&o.stderr);
        assert_eq!(o.status.code(), Some(2), "{cmd:?}: {err}");
        assert!(err.contains("is the input"), "{cmd:?}: {err}");
        assert!(keep("a.net") == deck, "{cmd:?}: the deck changed");
        assert!(keep("a.raw") == raw, "{cmd:?}: the raw changed");
    }
}

#[test]
fn hard_link_to_the_deck() {
    let t = TempDir::new("fs-e2e-outclash-hard");
    let dir = t.path();
    std::fs::write(dir.join("h.net"), DECK).unwrap();
    std::fs::hard_link(dir.join("h.net"), dir.join("h.raw")).unwrap();
    refused(dir, "h.net", &["h.net"]);
    // another deck's output that is a hard link to a deck of the same batch
    std::fs::write(dir.join("g.net"), DECK).unwrap();
    std::fs::remove_file(dir.join("h.raw")).unwrap();
    std::fs::hard_link(dir.join("g.net"), dir.join("h.log")).unwrap();
    refused(dir, "g.net", &["g.net", "h.net"]);
}

#[cfg(unix)]
#[test]
fn symlinks_to_the_deck() {
    let t = TempDir::new("fs-e2e-outclash-sym");
    let dir = t.path();
    std::fs::write(dir.join("s.net"), DECK).unwrap();
    std::os::unix::fs::symlink("s.net", dir.join("s.stats.json")).unwrap();
    refused(dir, "s.net", &["s.net", "--stats"]);
    std::fs::remove_file(dir.join("s.stats.json")).unwrap();
    // an FRA raw name (the deck is not loaded yet: any file of that name)
    std::os::unix::fs::symlink("s.net", dir.join("s.fra_x1.raw")).unwrap();
    refused(dir, "s.net", &["s.net"]);
    std::fs::remove_file(dir.join("s.fra_x1.raw")).unwrap();
    // the deck given through a symlink, its output the real file
    std::fs::write(dir.join("real.raw"), DECK).unwrap();
    std::os::unix::fs::symlink("real.raw", dir.join("link.net")).unwrap();
    std::os::unix::fs::symlink("real.raw", dir.join("link.raw")).unwrap();
    refused(dir, "real.raw", &["link.net"]);
}

/// On a case-insensitive file system `k.raw` is the deck `k.RAW`: refused; on a case-sensitive
/// one it is another file: the run writes it and the deck stays.
#[test]
fn letter_case() {
    let t = TempDir::new("fs-e2e-outclash-case");
    let dir = t.path();
    std::fs::write(dir.join("k.RAW"), DECK).unwrap();
    if dir.join("k.raw").exists() {
        refused(dir, "k.RAW", &["k.RAW"]);
    } else {
        let (c, err) = run(dir, &["k.RAW"]);
        assert_eq!(c, Some(0), "{err}");
        assert_eq!(std::fs::read_to_string(dir.join("k.RAW")).unwrap(), DECK);
        assert!(dir.join("k.raw").exists());
    }
}

/// `--raw-stream` to a FIFO still works (the check never opens the target).
#[cfg(unix)]
#[test]
fn raw_stream_to_a_fifo() {
    let t = TempDir::new("fs-e2e-outclash-fifo");
    let dir = t.path();
    std::fs::write(dir.join("f.net"), DECK).unwrap();
    let fifo = dir.join("f.fifo");
    let ok = Command::new("mkfifo").arg(&fifo).output_timeout().unwrap();
    assert!(ok.status.success());
    let reader = {
        let fifo = fifo.clone();
        std::thread::spawn(move || std::fs::read(fifo).unwrap())
    };
    let (c, err) = run(dir, &["f.net", "--raw-stream", "f.fifo"]);
    assert_eq!(c, Some(0), "{err}");
    let bytes = reader.join().unwrap();
    assert!(
        bytes.starts_with(b"FSRS"),
        "{:?}",
        &bytes[..bytes.len().min(16)]
    );
}

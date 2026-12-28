//! The FRA raws of an earlier run in a batch (one folder listing per batch, not one per
//! deck). For every `--jobs`: each deck's stale
//! `<deck>.fra_<dev>.raw` go, also of a deck that no longer has `.fra` or is declined;
//! a file of that name that is no FRA raw stays; a deck whose stem looks like another's FRA raw
//! (`a.net`, `a.fra_x.net`) keeps its new files. A worker with names from before the run
//! (files appeared since) removes none of the new files, and a link to the deck under an FRA
//! raw name is refused with the deck unchanged. Decks are written here.
mod common;
use fs_spec::OutputTimeout as _;
use fs_spec::tempdir::TempDir;
use std::path::Path;
use std::process::{Command, Output, Stdio};

const FRA: &str = "* loop gain of an integrator chain\n\
E1 n1 0 0 B 100\nR1 n1 n2 1k\nC1 n2 0 159.155n\nE3 A 0 0 n2 1\n\
@1 A B fstart=4k fend=16k oct=1 pp0=10m tsettle=0.1m\n.fra\n.end\n";
const PLAIN: &str = "* rc\nV1 a 0 1\nR1 a b 1k\nC1 b 0 1n\n.tran 1u 10u\n.end\n";
/// Declined (exit 3): a load current source in `.noise`.
const DECLINED: &str = "* declined\nV1 b 0 1 AC 1\nR1 b a 1k\nI1 a 0 1m load\n\
.noise V(a) V1 dec 2 1k 1Meg\n.end\n";
const OLD_FRA: &[u8] = b"Title: old\nPlotname: Frequency Response Analysis\nFlags: complex\n";
const FOREIGN: &[u8] = b"Title: not ours\nPlotname: Transient Analysis\n";

fn put(dir: &Path, files: &[(&str, &[u8])]) {
    for (n, b) in files {
        std::fs::write(dir.join(n), b).unwrap();
    }
}

fn raws(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| n.contains(".fra_") && n.ends_with(".raw"))
        .collect();
    v.sort();
    v
}

fn is_new(p: &Path) -> bool {
    std::fs::read(p).is_ok_and(|b| b != OLD_FRA && b != FOREIGN && !b.is_empty())
}

#[test]
fn a_batch_clears_each_decks_stale_fra_raws() {
    for jobs in ["1", "4"] {
        let t = TempDir::new(&format!("fs-e2e-batch-fra-{jobs}"));
        let dir = t.path();
        put(
            dir,
            &[
                ("a.net", PLAIN.as_bytes()),
                ("a.fra_x.net", FRA.as_bytes()),
                ("b.net", FRA.as_bytes()),
                ("c.net", DECLINED.as_bytes()),
                ("d.net", PLAIN.as_bytes()),
                ("a.fra_1.raw", OLD_FRA),
                ("a.fra_mine.raw", FOREIGN),
                ("a.fra_x.fra_1.raw", OLD_FRA),
                ("a.fra_x.fra_9.raw", OLD_FRA),
                ("b.fra_1.raw", OLD_FRA),
                ("b.fra_old.raw", OLD_FRA),
                ("c.fra_1.raw", OLD_FRA),
                ("other.fra_1.raw", OLD_FRA),
            ],
        );
        // `a` last: it must not take the new raw of `a.fra_x` for a stale one of its own
        let o = Command::new(fs_spec::bin_exe!("fastspice"))
            .current_dir(dir)
            .args(["-b", "a.fra_x.net", "b.net", "c.net", "d.net", "a.net"])
            .args(["--no-raw", "--jobs", jobs])
            .output_timeout()
            .expect("run fastspice");
        let err = String::from_utf8_lossy(&o.stderr);
        assert_eq!(o.status.code(), Some(3), "--jobs {jobs}: {err}");
        assert_eq!(
            raws(dir),
            [
                "a.fra_mine.raw",
                "a.fra_x.fra_1.raw",
                "b.fra_1.raw",
                "other.fra_1.raw"
            ],
            "--jobs {jobs}: {err}"
        );
        assert!(is_new(&dir.join("a.fra_x.fra_1.raw")), "--jobs {jobs}");
        assert!(is_new(&dir.join("b.fra_1.raw")), "--jobs {jobs}");
        for (n, b) in [("a.fra_mine.raw", FOREIGN), ("other.fra_1.raw", OLD_FRA)] {
            assert_eq!(std::fs::read(dir.join(n)).unwrap(), b, "--jobs {jobs}: {n}");
        }
    }
}

/// A worker of a batch with the names its parent found (`old`).
fn worker(dir: &Path, deck: &str, old: &str) -> Output {
    let mut c = Command::new(fs_spec::bin_exe!("fastspice"))
        .current_dir(dir)
        .args(["-b", "--no-raw", "--jobs-worker", "--jobs-fra-old", old])
        .arg(deck)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn fastspice");
    // the admission answer; the pipe stays open until the worker ends
    let mut stdin = c.stdin.take().unwrap();
    std::io::Write::write_all(&mut stdin, b"go\n").unwrap();
    let start = std::time::Instant::now();
    while c.try_wait().expect("worker").is_none() {
        if start.elapsed() > fs_spec::testproc::timeout_limit() {
            c.kill().ok();
            panic!("the worker does not end");
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    drop(stdin);
    c.wait_with_output().expect("worker")
}

#[test]
fn files_that_appear_after_the_listing() {
    let t = TempDir::new("fs-e2e-batch-fra-late");
    let dir = t.path();
    put(
        dir,
        &[
            ("b.net", FRA.as_bytes()),
            ("b.fra_1.raw", OLD_FRA),
            ("b.fra_2.raw", OLD_FRA),
            ("b.fra_late.raw", OLD_FRA),
        ],
    );
    let o = worker(dir, "b.net", "fra_1.raw/fra_2.raw/fra_gone.raw");
    let err = String::from_utf8_lossy(&o.stderr);
    assert_eq!(o.status.code(), Some(0), "{err}");
    assert_eq!(raws(dir), ["b.fra_1.raw", "b.fra_late.raw"], "{err}");
    assert!(is_new(&dir.join("b.fra_1.raw")));
    // a name list from anywhere else is refused
    for args in [
        &["-b", "b.net", "--jobs-fra-old", "none"][..],
        &["-b", "b.net", "--jobs-worker", "--jobs-fra-old", "../x"][..],
    ] {
        let o = Command::new(fs_spec::bin_exe!("fastspice"))
            .current_dir(dir)
            .args(args)
            .output_timeout()
            .unwrap();
        assert_eq!(o.status.code(), Some(2), "{args:?}");
    }
}

/// The run would write its FRA raw through the link, over the deck.
#[cfg(unix)]
#[test]
fn a_late_link_to_the_deck_is_refused() {
    let t = TempDir::new("fs-e2e-batch-fra-link");
    let dir = t.path();
    put(dir, &[("b.net", FRA.as_bytes())]);
    for hard in [false, true] {
        let link = dir.join("b.fra_1.raw");
        if hard {
            std::fs::hard_link(dir.join("b.net"), &link).unwrap();
        } else {
            std::os::unix::fs::symlink("b.net", &link).unwrap();
        }
        let o = worker(dir, "b.net", "none");
        let err = String::from_utf8_lossy(&o.stderr);
        assert_eq!(o.status.code(), Some(2), "{err}");
        assert!(err.contains("is the input deck"), "{err}");
        assert_eq!(std::fs::read(dir.join("b.net")).unwrap(), FRA.as_bytes());
        std::fs::remove_file(&link).unwrap();
    }
}

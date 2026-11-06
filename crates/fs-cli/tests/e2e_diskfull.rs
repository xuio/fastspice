//! Disk-full safety a write error while the run writes its `.raw` (the live hub
//! writer), its rows spill or its outputs makes the run fail loudly (exit 4, the error on
//! stderr) without a hang or a panic, and never leaves a `.raw` that looks complete (a partial
//! one is removed or keeps `No. Points: incomplete`).
//!
//! Fault: the file size limit (`ulimit -f`, RLIMIT_FSIZE) with SIGXFSZ ignored, so every write
//! past the limit fails with EFBIG, as a full disk fails with ENOSPC (same error path: a
//! `write` returning an error). Unix only; no RAM disk or root needed.
#![cfg(unix)]

mod common;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// File size limit in 512-byte blocks (1 MiB): far below the raw (~1M rows) and the spill.
const LIMIT_BLOCKS: &str = "2048";

fn deck(meas: bool) -> String {
    format!(
        "* disk-full safety\n\
         V1 in 0 SIN(0 1 1k)\n\
         R1 in a 1k\n\
         C1 a 0 1u\n\
         R2 a b 1k\n\
         C2 b 0 1u\n\
         .tran 0 1 0 1u\n\
         {}\
         .end\n",
        if meas {
            ".meas tran vmax MAX V(b)\n"
        } else {
            ""
        }
    )
}

struct Run {
    code: Option<i32>,
    stderr: String,
    dir: PathBuf,
}

/// Runs fastspice on `deck` under the file size limit; panics if it does not end in 120 s.
fn run_limited(tag: &str, deck_text: &str, args: &[&str]) -> Run {
    let dir = std::env::temp_dir().join(format!("fs-e2e-diskfull-{tag}-{}", common::tmp_tag()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let net = dir.join("d.net");
    std::fs::write(&net, deck_text).unwrap();
    let err = dir.join("stderr.txt");
    let mut child = Command::new("/bin/sh")
        .arg("-c")
        .arg(format!(
            "ulimit -f {LIMIT_BLOCKS} && trap '' XFSZ && exec \"$0\" \"$@\" 2>\"{}\"",
            err.display()
        ))
        .arg(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&net)
        .args(args)
        .stdout(Stdio::null())
        .spawn()
        .expect("spawn sh");
    let t0 = Instant::now();
    let st = loop {
        if let Some(st) = child.try_wait().expect("try_wait") {
            break st;
        }
        if t0.elapsed() > Duration::from_secs(120) {
            let _ = child.kill();
            let _ = child.wait();
            panic!("{tag}: fastspice hung after a write error (killed after 120 s)");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let stderr = std::fs::read_to_string(&err).unwrap_or_default();
    Run {
        code: st.code(),
        stderr,
        dir,
    }
}

/// The `.raw` is absent, or its header says `incomplete`.
fn raw_not_complete(dir: &Path) -> Result<(), String> {
    let Ok(b) = std::fs::read(dir.join("d.raw")) else {
        return Ok(());
    };
    let head: Vec<u16> = b
        .chunks_exact(2)
        .take(4096)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    let text = String::from_utf16_lossy(&head);
    let pts = text
        .lines()
        .find(|l| l.starts_with("No. Points:"))
        .unwrap_or("");
    if pts.contains("incomplete") || pts.is_empty() && !text.contains("Binary:") {
        Ok(())
    } else {
        Err(format!("a .raw that looks complete was left: {pts:?}"))
    }
}

fn check(tag: &str, r: &Run, what: &str) {
    assert_eq!(
        r.code,
        Some(4),
        "{tag}: want exit 4 (I/O error), stderr: {}",
        r.stderr
    );
    assert!(
        r.stderr.contains(what),
        "{tag}: stderr does not name the failed write ({what:?}): {}",
        r.stderr
    );
    assert!(!r.stderr.contains("panicked"), "{tag}: panic: {}", r.stderr);
    if let Err(e) = raw_not_complete(&r.dir) {
        panic!("{tag}: {e}");
    }
}

#[test]
fn raw_write_error_fails_the_run() {
    // the live raw writer (no rows kept): the raw passes the limit
    let r = run_limited("raw", &deck(false), &[]);
    check("raw", &r, "raw");
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[test]
fn rows_spill_write_error_fails_the_run() {
    // rows kept (`.meas`) and spilled past 1 MiB; no raw: only the spill passes the limit
    let r = run_limited("spill", &deck(true), &["--no-raw", "--rows-mem", "1"]);
    check("spill", &r, "spill");
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[test]
fn tap_spill_write_error_fails_the_run() {
    // A streamed run (raw to stdout, no file limit) keeps its rows for `.meas`
    // in the tap's own store (bound: `TAP_KEEP_MEM`, or a smaller `--rows-mem`, here 1 MiB);
    // past it they spill to the same scratch file, which passes the limit: the run fails
    // loudly (exit 4) like any other spill
    let r = run_limited(
        "tap",
        &deck(true),
        &["--raw-stream", "-", "--rows-mem", "1"],
    );
    check("tap", &r, "spill");
    let _ = std::fs::remove_dir_all(&r.dir);
}

#[test]
fn kept_rows_raw_write_error_fails_the_run() {
    // rows kept and spilled, raw written too: whichever write fails first fails the run
    let r = run_limited("both", &deck(true), &["--rows-mem", "1"]);
    check("both", &r, "");
    let _ = std::fs::remove_dir_all(&r.dir);
}

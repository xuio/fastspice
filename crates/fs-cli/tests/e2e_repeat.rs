//! Repeat-run determinism: running
//! the same deck again, serially or with `--jobs N`, writes the same stderr (with `--stats`),
//! `.raw` and `.log`. The deck makes the default LU tier (`FASTSPICE_LU=auto`) start a
//! background T2 compile, whose attach iteration depends on wall-clock timing: the
//! `lu_t2_iterations` counter of stats.json varies from run to run, nothing else may
//! (the `--stats` summary line used to print it as `t2 N/M`). Normalised: the raw's
//! `Date:` line, the log's elapsed and start time lines, the work directory in stderr.

mod common;
use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::Command;

#[derive(Debug, PartialEq)]
struct Out {
    code: Option<i32>,
    stderr: String,
    raw: Vec<u8>,
    log: String,
    /// `lu_jit_compiles` of stats.json (not compared: timing-dependent telemetry)
    compiles: u64,
}

/// A diode-RC ladder: enough Newton iterations (~80k) for the Auto cost model to compile.
fn ladder(sections: usize, step: bool) -> String {
    let mut s = String::from("* diode-RC ladder\nV1 n0 0 SIN(0 2 100k)\n");
    for k in 0..sections {
        s += &format!(
            "R{k} n{k} n{} {{r}}\nC{k} n{} 0 1n\nD{k} n{} 0 DX\n",
            k + 1,
            k + 1,
            k + 1
        );
    }
    s += ".model DX D(Is=1e-14 Rs=5 Cjo=2p)\n.param r=1k\n";
    if step {
        s += ".step param r list 1k 1.2k\n";
    }
    s + ".tran 0 10m\n.end\n"
}

fn run(tag: &str, deck: &str, args: &[&str]) -> Out {
    let dir: PathBuf =
        std::env::temp_dir().join(format!("fs-e2e-repeat-{tag}-{}", common::tmp_tag()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("lad.net");
    std::fs::write(&p, deck).unwrap();
    let o = Command::new(fs_spec::bin_exe!("fastspice"))
        .env_remove("FASTSPICE_LU")
        .arg("-b")
        .arg(&p)
        .arg("--stats")
        .args(args)
        .output_timeout()
        .expect("run fastspice");
    let stderr = String::from_utf8_lossy(&o.stderr).replace(&*dir.to_string_lossy(), "<dir>");
    let raw_b = std::fs::read(dir.join("lad.raw")).unwrap_or_default();
    // the raw's UTF-16 header: drop its `Date:` line (wall clock), keep every other byte
    let date: Vec<u8> = "Date:".encode_utf16().flat_map(u16::to_le_bytes).collect();
    let nl: Vec<u8> = "\n".encode_utf16().flat_map(u16::to_le_bytes).collect();
    let mut raw = raw_b.clone();
    if let Some(i) = raw_b.windows(date.len()).position(|w| w == date.as_slice())
        && let Some(j) = raw_b[i..].chunks_exact(2).position(|c| c == nl.as_slice())
    {
        raw.drain(i..i + 2 * j + 2);
    }
    let log = std::fs::read(dir.join("lad.log"))
        .map(|b| {
            fs_out::log::decode_log(&b)
                .lines()
                .filter(|l| !l.contains("elapsed time") && !l.starts_with("Start Time"))
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default();
    let stats = std::fs::read_to_string(dir.join("lad.stats.json")).unwrap_or_default();
    let compiles = stats
        .split("\"lu_jit_compiles\": ")
        .skip(1)
        .filter_map(|s| {
            s.split(|c: char| !c.is_ascii_digit())
                .next()?
                .parse::<u64>()
                .ok()
        })
        .sum();
    std::fs::remove_dir_all(&dir).ok();
    Out {
        code: o.status.code(),
        stderr,
        raw,
        log,
        compiles,
    }
}

fn same(a: &Out, b: &Out, what: &str) {
    assert_eq!(a.code, b.code, "{what}: exit code\n{}", b.stderr);
    assert_eq!(a.stderr, b.stderr, "{what}: stderr");
    assert!(a.raw == b.raw, "{what}: raw differs");
    assert_eq!(a.log, b.log, "{what}: log");
}

/// A failing run's `--stats` stderr line is deterministic too. gen_35 stops at a
/// G12 jump after Auto attached T2 at a timing-dependent iteration; before the fix the line
/// printed `lu_t2_iterations` (191..716 over 8 check-mode runs of one binary).
#[test]
fn repeated_failing_runs_write_identical_stderr() {
    let deck = std::fs::read_to_string(common::root().join("tests/decks/gen/gen_35.net")).unwrap();
    let args = ["--mode", "check", "--raw-double"];
    let first = run("f0", &deck, &args);
    assert_eq!(first.code, Some(1), "{}", first.stderr);
    assert!(first.stderr.contains("failed at time"), "{}", first.stderr);
    assert!(first.stderr.contains("(G12 stop)"), "{}", first.stderr);
    for k in 1..6 {
        let again = run(&format!("f{k}"), &deck, &args);
        same(&first, &again, &format!("failing run {k}"));
    }
}

#[test]
fn repeated_runs_write_identical_stderr_raw_and_log() {
    let deck = ladder(30, false);
    let first = run("s0", &deck, &[]);
    assert_eq!(first.code, Some(0), "{}", first.stderr);
    assert!(first.stderr.contains("lu auto"), "{}", first.stderr);
    assert!(first.raw.len() > 1000);
    let mut compiled = first.compiles;
    for k in 1..3 {
        let again = run(&format!("s{k}"), &deck, &[]);
        compiled += again.compiles;
        same(&first, &again, &format!("serial run {k}"));
    }
    // otherwise the test would not exercise the timing-dependent background compile
    assert!(
        compiled > 0,
        "Auto never compiled: the deck no longer tests T2 attach timing"
    );
}

#[test]
fn repeated_stepped_runs_identical_for_every_thread_count() {
    let deck = ladder(30, true);
    let first = run("p0", &deck, &["--jobs", "1"]);
    assert_eq!(first.code, Some(0), "{}", first.stderr);
    for (k, jobs) in ["1", "2", "2"].iter().enumerate() {
        let again = run(&format!("p{}", k + 1), &deck, &["--jobs", jobs]);
        same(
            &first,
            &again,
            &format!("stepped run {} --jobs {jobs}", k + 1),
        );
    }
}

//! A run that fails after it started writes its
//! `.log` as LTspice 17.2.4 `-b` does (the lines so far, then the `Fatal Error:` line), and a
//! declined or unparsable deck writes LTspice's short rejection `.log`; neither has the `Total
//! elapsed time` line of a finished run. Compared with the LTspice fixtures of the same decks.

mod common;
use fs_spec::OutputTimeout as _;
use std::path::{Path, PathBuf};
use std::process::Output;

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

/// Runs `fastspice -b` on a copy of `tests/decks/<rel>` (its `.tran` line replaced by `tran`
/// when given) in a fresh temp dir; the run's output and its `.log` (decoded; empty if none).
/// `None` only when the workspace has no `tests/` tree (a missing deck panics).
fn run(rel: &str, args: &[&str], tran: Option<&str>) -> Option<(Output, String)> {
    let src = root().join("tests/decks").join(rel);
    let text = fs_spec::read_test_input(&src)?;
    let name = src.file_stem().unwrap().to_string_lossy().into_owned();
    let dir = std::env::temp_dir().join(format!("fs-e2e-faillog-{name}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    let text = match tran {
        None => text,
        Some(tr) => {
            let lines: Vec<String> = text
                .lines()
                .map(|l| match l.to_ascii_lowercase().starts_with(".tran") {
                    true => format!(".tran {tr}"),
                    false => l.to_string(),
                })
                .collect();
            lines.join("\n") + "\n"
        }
    };
    std::fs::write(&deck, text).unwrap();
    let out = std::process::Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .arg("--no-raw")
        .args(args)
        .output_timeout()
        .expect("spawn fastspice");
    let log = read_log(&deck.with_extension("log"));
    std::fs::remove_dir_all(&dir).ok();
    Some((out, log))
}

fn read_log(p: &Path) -> String {
    fs_out::log::decode_log(&std::fs::read(p).unwrap_or_default())
}

/// The LTspice 17.2.4 log fixture `tests/fixtures/ltspice/<rel>.log`.
fn lt_log(rel: &str) -> String {
    let p = root().join(format!("tests/fixtures/ltspice/{rel}.log"));
    assert!(p.exists(), "missing LTspice fixture {}", p.display());
    read_log(&p)
}

/// gen_22 without Rpar and with tstop = 1 s fails "Time step too small" (the crawl bound,
/// e2e_crawl); LTspice fails the deck the same way (fixture gen/gen_22.log, t = 0.000735526).
/// The `.log` has LTspice's header lines, the OP line and the failure line in
/// LTspice's wording, ends with a blank line, and has no `Total elapsed time` line.
#[test]
fn failed_run_writes_lt_format_log() {
    let Some((out, log)) = run(
        "gen/gen_22.net",
        &["--no-lrpar", "--option", "fs_ghost=0", "--stats"],
        Some("0 1 0 4.8828125u"),
    ) else {
        return;
    };
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{err}");
    // `--stats` prints the failing step's counters too
    let line = err
        .lines()
        .find(|l| l.contains(": failed at time "))
        .unwrap_or_else(|| panic!("{err}"));
    assert!(line.starts_with("fastspice: step "), "{line}");
    assert!(!line.contains("no counters"), "{line}");
    let lt = lt_log("gen/gen_22");
    let fs: Vec<&str> = log.lines().collect();
    let ltl: Vec<&str> = lt.lines().collect();
    assert!(fs.len() > 9, "short failure log:\n{log}");
    assert!(fs[0].starts_with("fastspice "), "{log}");
    assert!(fs[2].starts_with("Start Time: "), "{log}");
    // Circuit, solver, threads, tnom, temp, method: as LTspice
    assert_eq!(fs[1], ltl[1]);
    assert_eq!(fs[3..8], ltl[3..8]);
    // the OP line, as LTspice's
    assert_eq!(fs[8], ltl[8], "{log}");
    // LTspice's line; fastspice's crawl bound (G6 rescue budget) has no timestep to print
    let tts = "Fatal Error: Analysis:  Time step too small; time = ";
    assert!(lt.contains(tts), "fixture changed: {lt}");
    assert_eq!(fs.len(), 11, "{log}");
    let last = fs[9];
    assert!(last.starts_with(tts), "{log}");
    assert!(
        last.contains("(G6 rescue budget: LTE-limited crawl"),
        "{log}"
    );
    // the failure time of the .log is stderr's (6 digits)
    let t: f64 = last[tts.len()..]
        .split_whitespace()
        .next()
        .unwrap()
        .parse()
        .unwrap();
    let t_err: f64 = err
        .split("at t=")
        .nth(1)
        .and_then(|s| s.split_whitespace().next())
        .and_then(|s| s.parse().ok())
        .unwrap_or_else(|| panic!("no failure time: {err}"));
    assert!((t - t_err).abs() <= 1e-5 * t_err, "{t} vs {t_err}");
    assert!(log.ends_with("\n\n"), "{log:?}");
    assert!(!lt.contains("Total elapsed time") && !log.contains("Total elapsed time"));
}

/// A deck that does not parse (`r1` without nodes) exits 3 and writes LTspice's rejection
/// `.log` (fixture front/fe/dl_node_sp.log: program, `Circuit:`, `Start Time:`, `Fatal Error:`).
#[test]
fn declined_deck_writes_short_log() {
    let Some((out, log)) = run("front/fe/dl_node_sp.net", &[], None) else {
        return;
    };
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(3), "{err}");
    let lt = lt_log("front/fe/dl_node_sp");
    let fs: Vec<&str> = log.lines().collect();
    let ltl: Vec<&str> = lt.lines().collect();
    assert_eq!(fs.len(), 5, "{log:?}");
    assert!(fs[0].starts_with("fastspice "), "{log}");
    // the title is cut at its ` $ ` comment, as LTspice cuts it
    assert_eq!(ltl[1], "Circuit: *");
    assert_eq!(fs[1], ltl[1]);
    assert!(fs[2].starts_with("Start Time: ") && ltl[2].starts_with("Start Time: "));
    // one space after `Fatal Error:` as LTspice writes it here (the wording after it
    // is fastspice's own: `<key> at <file>:<line>: <message>`)
    for l in [fs[3], ltl[3]] {
        let rest = l
            .strip_prefix("Fatal Error: ")
            .unwrap_or_else(|| panic!("{l:?}"));
        assert!(!rest.starts_with(' '), "{l:?}");
    }
    assert!(fs[4].is_empty(), "{log:?}");
    assert!(!log.contains("Total elapsed time"));
}

/// A successful run's `.log` still ends with `Total elapsed time` (the default path).
#[test]
fn finished_run_log_unchanged_in_shape() {
    let Some((out, log)) = run("gen/gen_22.net", &[], None) else {
        return;
    };
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!log.contains("Fatal Error"), "{log}");
    assert!(log.contains("Total elapsed time: "), "{log}");
}

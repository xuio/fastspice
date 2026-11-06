//! `--jobs N`: every output of a `.step` deck (`.raw`, `.log`,
//! `.meas`, `stats.json`, stderr, exit code) is that of `--jobs 1` for every N, including a run
//! whose points fail in the middle, and a multi-deck batch with a failing deck. Decks are
//! written here (self-contained). Normalised: the raw's `Date:` line, the log's elapsed time and
//! start time lines, `wall_s` in stats.json, the work directory in stderr.

mod common;
use fs_spec::OutputTimeout as _;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, PartialEq)]
struct Out {
    code: Option<i32>,
    stderr: String,
    files: Vec<(String, String)>,
}

fn work(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("fs-e2e-jobs-{tag}-{}", common::tmp_tag()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// The raw's text header without its `Date:` line, then the binary part as hex length + hash.
fn norm_raw(b: &[u8]) -> String {
    let u: Vec<u16> = b
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    let text = String::from_utf16_lossy(&u);
    let cut = text.find("Binary:\n").map_or(text.len(), |i| i + 8);
    let head: Vec<&str> = text[..cut]
        .lines()
        .filter(|l| !l.starts_with("Date:"))
        .collect();
    // the data part: byte-exact (as bytes, after the header's UTF-16 bytes)
    let data = &b[(2 * text[..cut].encode_utf16().count()).min(b.len())..];
    format!(
        "{}\n<{} data bytes {:?}>",
        head.join("\n"),
        data.len(),
        data
    )
}

fn norm_log(b: &[u8], dir: &Path) -> String {
    // a failure `.log` names the deck: its directory differs per run
    common::norm_dir(&fs_out::log::decode_log(b), dir)
        .lines()
        .filter(|l| !l.contains("elapsed time") && !l.starts_with("Start Time"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn norm_stats(s: &str) -> String {
    match s.find("\"wall_s\": ") {
        Some(i) => {
            let rest = &s[i..];
            let end = rest.find([',', '}']).unwrap_or(rest.len());
            format!("{}{}", &s[..i], &rest[end..])
        }
        None => s.to_string(),
    }
}

/// Run `fastspice -b <decks> --stats <args>` on fresh copies of `decks` (name, text) in a
/// work directory; collect the exit code, stderr and every output file, normalised.
fn run(tag: &str, decks: &[(&str, &str)], args: &[&str]) -> Out {
    let dir = work(tag);
    let paths: Vec<PathBuf> = decks
        .iter()
        .map(|(n, t)| {
            let p = dir.join(format!("{n}.net"));
            std::fs::write(&p, t).unwrap();
            p
        })
        .collect();
    let o = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .args(&paths)
        .arg("--stats")
        .args(args)
        .output_timeout()
        .expect("run fastspice");
    let stderr = common::norm_dir(&String::from_utf8_lossy(&o.stderr), &dir);
    let mut files = vec![];
    for (n, _) in decks {
        for ext in ["raw", "log", "stats.json"] {
            let p = dir.join(format!("{n}.{ext}"));
            let Ok(b) = std::fs::read(&p) else { continue };
            let v = match ext {
                "raw" => norm_raw(&b),
                "log" => norm_log(&b, &dir),
                _ => norm_stats(&String::from_utf8_lossy(&b)),
            };
            files.push((format!("{n}.{ext}"), v));
        }
    }
    std::fs::remove_dir_all(&dir).ok();
    Out {
        code: o.status.code(),
        stderr,
        files,
    }
}

fn same(a: &Out, b: &Out, what: &str) {
    assert_eq!(
        a.code, b.code,
        "{what}: exit code\n{}\n{}",
        a.stderr, b.stderr
    );
    assert_eq!(a.stderr, b.stderr, "{what}: stderr");
    assert_eq!(a.files.len(), b.files.len(), "{what}: output files");
    for ((na, va), (nb, vb)) in a.files.iter().zip(&b.files) {
        assert_eq!(na, nb, "{what}");
        assert!(va == vb, "{what}: {na} differs");
    }
}

const RC: &str = "* rc step with .meas\n\
V1 in 0 PULSE(0 1 0 1n 1n 5u 10u)\n\
R1 in out {r}\n\
C1 out 0 1n\n\
.step param r 100 4000 100\n\
.tran 20u\n\
.meas tran vmax MAX V(out)\n\
.meas tran t50 WHEN V(out)=0.5 RISE=1\n\
.end\n";

/// Points 17 and 30 fail (an expression error in the OP): the run ends at point 17 as in the
/// serial loop.
const FAILS: &str = "* failing points in the middle\n\
V1 a 0 1\n\
R1 a b 1k\n\
B1 b 0 I=V(b)*0.1m*(1/({k}-17))*(1/({k}-30))\n\
.step param k 0 39 1\n\
.tran 1u 10u\n\
.meas tran vb MAX V(b)\n\
.end\n";

const AC: &str = "* ac step\n\
V1 in 0 AC 1\n\
R1 in out 1k\n\
C1 out 0 {c}\n\
.step dec param c 1p 1u 20\n\
.ac dec 20 1 1g\n\
.meas ac g1k FIND mag(V(out)) AT 1k\n\
.end\n";

const DC: &str = "* dc step: a diode curve per temperature\n\
V1 a 0 0\n\
R1 a b 100\n\
D1 b 0 dmod\n\
.model dmod D(Is=1e-14 N=1.05)\n\
.step temp -40 125 5\n\
.dc V1 0 2 0.01\n\
.meas dc ib FIND I(R1) AT 1.5\n\
.end\n";

const OP: &str = "* op step\n\
V1 a 0 {v}\n\
R1 a b 1k\n\
D1 b 0 dmod\n\
.model dmod D(Is=1e-14)\n\
.step param v list 0.1 0.5 1 2 5 10\n\
.op\n\
.end\n";

const NOISE: &str = "* noise step\n\
V1 in 0 AC 1\n\
R1 in out {r}\n\
R2 out 0 10k\n\
C1 out 0 1n\n\
.step param r 1k 20k 1k\n\
.noise V(out) V1 dec 10 10 1meg\n\
.end\n";

#[test]
fn step_outputs_identical_for_every_thread_count() {
    for (name, text) in [
        ("rc", RC),
        ("ac", AC),
        ("dc", DC),
        ("op", OP),
        ("noise", NOISE),
    ] {
        let one = run(&format!("{name}1"), &[(name, text)], &["--jobs", "1"]);
        assert_eq!(one.code, Some(0), "{name}: {}", one.stderr);
        assert!(one.files.len() == 3, "{name}: {:?}", one.files.len());
        // the points run on worker processes (rows sent back over the pipe)
        for n in ["2", "3", "7", "8", "auto"] {
            let par = run(&format!("{name}{n}"), &[(name, text)], &["--jobs", n]);
            same(&one, &par, &format!("{name} --jobs {n}"));
        }
        // rows spilled by the workers and by the parent (`--rows-mem`)
        let one = run(&format!("{name}m1"), &[(name, text)], &["--rows-mem", "1"]);
        let par = run(
            &format!("{name}m4"),
            &[(name, text)],
            &["--jobs", "4", "--rows-mem", "1"],
        );
        same(&one, &par, &format!("{name} --jobs 4 --rows-mem 1"));
    }
}

/// `--jobs-report` of one `.step` deck proves where its points ran: on worker processes for
/// `--jobs N > 1` (every point's result from a worker, none in-process), the serial loop for
/// `--jobs 1`.
#[test]
fn step_report_shows_the_point_workers() {
    let num = |r: &str, k: &str| -> usize {
        let i = r
            .find(&format!("\"{k}\":"))
            .unwrap_or_else(|| panic!("{k}: {r}"))
            + k.len()
            + 3;
        r[i..]
            .split([',', '}'])
            .next()
            .and_then(|v| v.parse().ok())
            .unwrap_or_else(|| panic!("{k}: {r}"))
    };
    for n in ["1", "3"] {
        let dir = work(&format!("rep{n}"));
        let p = dir.join("rc.net");
        std::fs::write(&p, RC).unwrap();
        let report = dir.join("r.jsonl");
        let o = Command::new(fs_spec::bin_exe!("fastspice"))
            .arg("-b")
            .arg(&p)
            .args(["--jobs", n, "--jobs-report"])
            .arg(&report)
            .output_timeout()
            .unwrap();
        assert_eq!(
            o.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&o.stderr)
        );
        let r = std::fs::read_to_string(&report).unwrap();
        assert_eq!(r.lines().count(), 1, "{r}");
        let steps = num(&r, "steps");
        assert!(steps > 3, "{r}");
        if n == "1" {
            assert!(
                r.contains("\"threads\":1,") && r.contains("\"step_workers\":null"),
                "{r}"
            );
        } else {
            assert_eq!(num(&r, "threads"), 3, "{r}");
            // the deck has a `.step` card: all three spawned while the parent loaded it
            assert_eq!(num(&r, "prestarted"), 3, "{r}");
            let started = num(&r, "started");
            assert!((1..=3).contains(&started), "{r}");
            assert_eq!(num(&r, "on_workers"), steps, "{r}");
            assert_eq!(num(&r, "in_process"), 0, "{r}");
            assert_eq!(num(&r, "lost"), 0, "{r}");
        }
        std::fs::remove_dir_all(&dir).ok();
    }
}

#[test]
fn failing_point_in_the_middle_is_the_serial_failure() {
    let one = run("fail1", &[("fails", FAILS)], &[]);
    assert_eq!(one.code, Some(1), "{}", one.stderr);
    let stats = &one
        .files
        .iter()
        .find(|(n, _)| n == "fails.stats.json")
        .unwrap()
        .1;
    assert!(stats.contains("\"failed\": {\"step\": 17,"), "{stats}");
    for n in ["2", "4", "8", "40"] {
        let par = run(&format!("fail{n}"), &[("fails", FAILS)], &["--jobs", n]);
        same(&one, &par, &format!("fails --jobs {n}"));
    }
}

/// A `.step` deck that declines: the prestarted point workers load it too, while the parent
/// does; only the parent reports the decline, so stderr is that of `--jobs 1` however many
/// workers got that far (the count of repeated blocks varied run to run on an x86-64 Linux host).
#[test]
fn declined_step_deck_reports_once() {
    const SRC: &str = "* .step of a source\nV1 a 0 1\nR1 a 0 1k\n.step V1 list 0 1 2\n.op\n.end\n";
    const SEED: &str =
        "* seed option\n.options seed=7\nV1 a 0 1\nR1 a 0 1k\n.step param run 1 50 1\n.op\n.end\n";
    for (name, text, key) in [
        ("src", SRC, "lt:step:source"),
        ("seed", SEED, "lt:option:seed"),
    ] {
        let one = run(&format!("decl{name}1"), &[(name, text)], &["--jobs", "1"]);
        assert_eq!(one.code, Some(3), "{name}: {}", one.stderr);
        assert_eq!(one.stderr.matches(key).count(), 1, "{name}: {}", one.stderr);
        for n in ["4", "auto"] {
            let par = run(&format!("decl{name}{n}"), &[(name, text)], &["--jobs", n]);
            same(&one, &par, &format!("declined {name} --jobs {n}"));
        }
        // the race itself is timing-dependent (it showed on a loaded host); the contract that
        // removes it is deterministic: a point worker that cannot load the deck prints nothing
        let dir = work(&format!("decl{name}w"));
        let deck = dir.join(format!("{name}.net"));
        std::fs::write(&deck, text).unwrap();
        let w = Command::new(fs_spec::bin_exe!("fastspice"))
            .arg("--jobs-step-worker")
            .arg(&deck)
            .stdin(std::process::Stdio::null())
            .output_timeout()
            .expect("run a point worker");
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(w.status.code(), Some(3), "{name}: worker exit code");
        assert!(
            w.stderr.is_empty() && w.stdout.is_empty(),
            "{name}: worker output {:?} {:?}",
            String::from_utf8_lossy(&w.stdout),
            String::from_utf8_lossy(&w.stderr)
        );
    }
}

#[test]
fn many_small_points_and_a_tiny_memory_budget() {
    let many = "* 600 tiny points\nV1 a 0 {v}\nR1 a b 1k\nR2 b 0 {v*10}\n\
                .step param v 1 600 1\n.op\n.end\n";
    let one = run("many1", &[("many", many)], &[]);
    assert_eq!(one.code, Some(0), "{}", one.stderr);
    let par = run("many8", &[("many", many)], &["-j", "8"]);
    same(&one, &par, "many -j 8");
    // a 1 MiB budget is smaller than one point: the points run one at a time (a note says so)
    let small = run(
        "manymem",
        &[("many", many)],
        &["-j", "8", "--jobs-mem", "1"],
    );
    assert!(
        small
            .stderr
            .contains("--jobs 8: at most 1 step(s) at a time"),
        "{}",
        small.stderr
    );
    assert_eq!(small.files, one.files);
}

#[test]
fn several_decks_identical_for_every_thread_count() {
    let decks = [("rc", RC), ("fails", FAILS), ("ac", AC), ("op", OP)];
    let one = run("decks1", &decks, &[]);
    // every deck runs; the exit code is the first failing deck's
    assert_eq!(one.code, Some(1), "{}", one.stderr);
    assert!(one.stderr.contains("<dir>/fails.net: "), "{}", one.stderr);
    for d in ["rc", "ac", "op"] {
        assert!(
            one.files.iter().any(|(n, _)| *n == format!("{d}.raw")),
            "{d}"
        );
    }
    // several decks run on worker processes (fs-cli pool): auto/max are this machine's profile
    for n in ["2", "4", "8", "auto", "max"] {
        let par = run(&format!("decks{n}"), &decks, &["--jobs", n]);
        same(&one, &par, &format!("decks --jobs {n}"));
    }
    // a budget below every deck's estimate: one deck at a time, same outputs
    let small = run("decksmem", &decks, &["--jobs", "4", "--jobs-mem", "1"]);
    same(&one, &small, "decks --jobs 4 --jobs-mem 1");
}

/// decks that fail before they simulate (missing file: I/O, declined construct,
/// failing simulation) do not stop the batch on worker processes; the exit code is the first
/// failing deck's in deck order; `--jobs-report` has one line per deck with its exit code.
#[test]
fn failing_decks_in_a_process_batch() {
    let declined = "* declined\nV1 a 0 1\nR1 a 0 1k\n.wat_is_this\n.op\n.end\n";
    let decks = [("op", OP), ("bad", declined), ("fails", FAILS), ("rc", RC)];
    let one = run("faildecks1", &decks, &[]);
    assert_eq!(one.code, Some(3), "{}", one.stderr);
    for n in ["2", "8"] {
        let par = run(&format!("faildecks{n}"), &decks, &["--jobs", n]);
        same(&one, &par, &format!("failing decks --jobs {n}"));
    }
    // a missing deck among existing ones: exit code 4 (the first failure), the others ran
    let dir = work("missing");
    let ok = dir.join("ok.net");
    std::fs::write(&ok, OP).unwrap();
    let missing = dir.join("missing.net");
    let report = dir.join("r.jsonl");
    let o = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .args([&missing, &ok])
        .args(["--jobs", "2", "--jobs-report"])
        .arg(&report)
        .output_timeout()
        .unwrap();
    assert_eq!(
        o.status.code(),
        Some(4),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert!(dir.join("ok.raw").exists());
    let r = std::fs::read_to_string(&report).unwrap();
    let lines: Vec<&str> = r.lines().collect();
    assert_eq!(lines.len(), 3, "{r}");
    assert!(lines[0].contains("\"workers\":2"), "{r}");
    assert!(
        lines[1].contains("\"i\":0") && lines[1].contains("\"code\":4"),
        "{r}"
    );
    assert!(
        lines[2].contains("\"i\":1") && lines[2].contains("\"code\":0"),
        "{r}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn clashing_outputs_are_refused() {
    let dir = work("clash");
    let p = dir.join("x.net");
    std::fs::write(&p, OP).unwrap();
    let q: &Path = &dir.join("x.cir");
    std::fs::write(q, OP).unwrap();
    for args in [vec![&p, &p], vec![&p, &q.to_path_buf()]] {
        let o = Command::new(fs_spec::bin_exe!("fastspice"))
            .arg("-b")
            .args(&args)
            .output_timeout()
            .unwrap();
        assert_eq!(o.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&o.stderr).contains("write the same outputs"));
    }
    assert!(!dir.join("x.raw").exists());
    std::fs::remove_dir_all(&dir).ok();
}

/// A `.step` run whose parent is killed mid-point (an e2e or job-queue timeout, SIGKILL) leaves no point
/// worker behind: each worker sees the end of its input while its point runs and exits,
/// so the parent's stderr (which the workers inherit) closes at once. Before, the workers
/// finished their points (unbounded) and a reader of that stderr (xtask e2e) waited for them.
#[cfg(unix)]
#[test]
fn killed_parent_leaves_no_step_workers() {
    use std::io::Read as _;
    use std::time::{Duration, Instant};
    let dir = work("orphan");
    let p = dir.join("long.net");
    // points far longer than the test: only a kill can end them
    std::fs::write(
        &p,
        "* long step points\nV1 in 0 SIN(0 1 1k)\nR1 in out {r}\nC1 out 0 1u\n\
         .step param r 1k 2k 1k\n.tran 0 1000 0 10n\n.end\n",
    )
    .unwrap();
    let mut parent = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&p)
        .args(["--jobs", "2"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let pid = parent.id().to_string();
    let ps = || {
        let o = Command::new("ps")
            .args(["-A", "-o", "pid=,ppid=,stat=,args="])
            .output_timeout()
            .unwrap();
        String::from_utf8_lossy(&o.stdout).into_owned()
    };
    // the workers of this parent (by parent pid), once they run
    let t0 = Instant::now();
    let workers: Vec<String> = loop {
        let w: Vec<String> = ps()
            .lines()
            .filter_map(|l| {
                let f: Vec<&str> = l.split_whitespace().collect();
                (f.len() > 3 && f[1] == pid && l.contains("--jobs-step-worker"))
                    .then(|| f[0].to_string())
            })
            .collect();
        // the deadline of this spawn: the parent never ends on its own (points far too long)
        let ended = parent.try_wait().unwrap();
        if w.len() == 2 || ended.is_some() || t0.elapsed() > Duration::from_secs(60) {
            break w;
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    if workers.len() != 2 {
        let _ = parent.kill();
    }
    assert_eq!(workers.len(), 2, "point workers never started: {}", ps());
    std::thread::sleep(Duration::from_secs(2)); // well into their points
    let mut err = parent.stderr.take().unwrap();
    parent.kill().unwrap();
    parent.wait().unwrap();
    // the stderr pipe closes only when no worker holds it any more
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = err.read_to_end(&mut b);
        let _ = tx.send(());
    });
    let closed = rx.recv_timeout(Duration::from_secs(20)).is_ok();
    let alive = |pid: &str| {
        ps().lines().any(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            f.len() > 2 && f[0] == pid && !f[2].starts_with('Z')
        })
    };
    let t1 = Instant::now();
    while workers.iter().any(|w| alive(w)) && t1.elapsed() < Duration::from_secs(20) {
        std::thread::sleep(Duration::from_millis(100));
    }
    let left: Vec<&String> = workers.iter().filter(|w| alive(w)).collect();
    for w in &left {
        let _ = Command::new("kill")
            .args(["-KILL", w.as_str()])
            .output_timeout();
    }
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        left.is_empty(),
        "orphaned point workers still running: {left:?}"
    );
    assert!(
        closed,
        "the killed parent's stderr stayed open (held by its workers)"
    );
}

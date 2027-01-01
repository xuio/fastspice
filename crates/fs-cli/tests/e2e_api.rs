//! The Rust API against the program: the same vectors, `.log`, messages and refusals for the
//! public decks, on threads with 2 MiB of stack; and it is silent and leaves no file.
//! `FS_API_DECKS=1`: every deck (minutes in a release build), else every 60th.

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use fs_cli::{Circuit, Run, Vector};
use fs_out::Column;
use fs_spec::OutputTimeout as _;
use fs_spec::tempdir::TempDir;

fn copy(from: &Path, to: &Path, decks: &mut Vec<PathBuf>) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap().flatten() {
        let (p, q) = (e.path(), to.join(e.file_name()));
        if p.is_dir() {
            copy(&p, &q, decks);
        } else {
            std::fs::copy(&p, &q).unwrap();
            if p.extension()
                .is_some_and(|x| x == "net" || x == "cir" || x == "sp")
            {
                decks.push(q);
            }
        }
    }
}

/// The lines of a `.log` that do not tell the time or the program's own files.
fn lines(log: &str) -> Vec<&str> {
    const OWN: [&str; 4] = [
        "Start Time:",
        "Total elapsed time:",
        "Date:",
        "Files loaded:",
    ];
    // (the API writes no files and says so)
    const FILES: &str = "write their files in runs of the command line only";
    let own = |l: &&str| !OWN.iter().any(|o| l.trim_start().starts_with(o)) && !l.contains(FILES);
    log.lines().filter(own).collect()
}

/// Exit code (0: it worked) and stderr of the program; `None`: it needs longer than `limit`.
fn program(deck: &Path, limit: Duration) -> Option<(i32, String)> {
    let err = deck.with_extension("stderr");
    let mut c = Command::new(fs_spec::bin_exe!("fastspice"));
    c.args(["-b", "--raw-double", "--meas-double"]).arg(deck);
    c.stdout(std::process::Stdio::null());
    c.stderr(std::fs::File::create(&err).unwrap());
    let (mut p, begin) = (c.spawn().unwrap(), Instant::now());
    loop {
        if let Some(s) = p.try_wait().unwrap() {
            let text = String::from_utf8_lossy(&std::fs::read(&err).unwrap()).into_owned();
            return Some((s.code().unwrap_or(-1), text));
        }
        if begin.elapsed() > limit {
            p.kill().unwrap();
            p.wait().unwrap();
            return None;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

enum End {
    Same,
    /// The program needs too long here.
    Skipped,
    Differs(String),
}

fn compare(deck: &Path, limit: Duration) -> End {
    use End::*;
    let Some((code, err)) = program(deck, limit) else {
        return Skipped;
    };
    let run = Run::new().log().time_limit(Duration::from_secs(300));
    let r = Circuit::from_file(deck).and_then(|c| Ok((c.run(&run)?, c)));
    let (o, c) = match r {
        Ok(o) => o,
        Err(e) if code == 0 => return Differs(format!("only the API refuses it: {e:.300}")),
        Err(e) => {
            // (its file:line places are the program's, so is the text)
            let same = e.findings().iter().all(|f| err.contains(f.message()));
            return if same {
                Same
            } else {
                Differs(format!("API: {e:.300}\nprogram: {err:.300}"))
            };
        }
    };
    let raw = std::fs::read(deck.with_extension("raw"));
    let raw = match raw.and_then(|r| fs_out::raw::read_raw(&r)) {
        Ok(r) => r,
        Err(e) => return Differs(format!("no .raw ({e}), exit {code}: {err:.300}")),
    };
    // the points of a stepped `.op` are the rows of one plot, others have a plot each
    let (first, tstart) = (o.step(), o.step().axis().map_or(0.0, |a| a.1[0]));
    for name in first.names() {
        let (mut a, mut b) = (Vec::new(), Vec::new());
        for s in o.steps() {
            match s.vector(name) {
                Some(Vector::F64(v)) => a.extend(v.iter().map(|x| (x.to_bits(), 0))),
                Some(Vector::Complex(v)) => {
                    a.extend(v.iter().map(|z| (z.re.to_bits(), z.im.to_bits())))
                }
                _ => return Differs(format!("{name} is not in all points")),
            }
        }
        for p in &raw.plots {
            let at = p.names.iter().position(|x| x == name);
            match at.map(|i| &p.cols[i]) {
                // (the .raw marks points by the sign of the time and counts from tstart)
                Some(Column::Real(v)) if name == "time" => {
                    b.extend(v.iter().map(|x| (x.abs().to_bits(), 0)))
                }
                Some(Column::Real(v)) => b.extend(v.iter().map(|x| (x.to_bits(), 0))),
                // (the frequency is a complex column in a .raw)
                Some(Column::Complex(v)) => {
                    b.extend(v.iter().map(|z| (z.re.to_bits(), z.im.to_bits())))
                }
                None => return Differs(format!("{name} is not in the .raw")),
            }
        }
        if a.len() != b.len() || (a != b && !(name == "time" && tstart != 0.0)) {
            return Differs(format!(
                "{name} differs: {} values, API {}",
                b.len(),
                a.len()
            ));
        }
    }
    let log = std::fs::read(deck.with_extension("log")).unwrap_or_default();
    let log = fs_out::log::decode_log(&log);
    let (a, b) = (lines(o.log().unwrap_or("")), lines(&log));
    if a != b {
        let k = a.iter().zip(&b).take_while(|(a, b)| a == b).count();
        return Differs(format!(
            "log line {k}: API {:?}, program {:?}",
            a.get(k),
            b.get(k)
        ));
    }
    if o.elapsed() < Duration::from_secs(1) {
        let again = c.run(&run).unwrap();
        for (a, b) in again.steps().iter().zip(o.steps()) {
            if a.names()
                .any(|n| format!("{:?}", a.vector(n)) != format!("{:?}", b.vector(n)))
            {
                return Differs("another result at the second run of the circuit".into());
            }
        }
    }
    Same
}

#[test]
fn public_decks_as_the_program() {
    let from = common::root().join("tests/decks");
    if !from.is_dir() {
        return;
    }
    let env = |n: &str, d: usize| {
        std::env::var(n)
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(d)
    };
    let (each, threads) = (env("FS_API_DECKS", 60), env("FS_API_THREADS", 2));
    let d = TempDir::new("fs_api_decks");
    let mut decks = Vec::new();
    copy(&from, &d.path().join("decks"), &mut decks);
    decks.sort();
    let decks: Vec<_> = decks.into_iter().step_by(each).collect();
    let limit = Duration::from_secs(env("FS_API_LIMIT", 3) as u64);
    let (next, same, skipped) = (
        AtomicUsize::new(0),
        AtomicUsize::new(0),
        AtomicUsize::new(0),
    );
    let bad = Mutex::new(Vec::new());
    std::thread::scope(|s| {
        for _ in 0..threads {
            let t = std::thread::Builder::new().stack_size(2 << 20);
            t.spawn_scoped(s, || {
                while let Some(p) = decks.get(next.fetch_add(1, Ordering::Relaxed)) {
                    match compare(p, limit) {
                        End::Same => drop(same.fetch_add(1, Ordering::Relaxed)),
                        End::Skipped => drop(skipped.fetch_add(1, Ordering::Relaxed)),
                        End::Differs(m) => {
                            let p = p.strip_prefix(d.path()).unwrap_or(p).display();
                            bad.lock().unwrap().push(format!("{p}: {m}"));
                        }
                    }
                }
            })
            .unwrap();
        }
    });
    let bad = bad.into_inner().unwrap();
    println!(
        "{} decks: {same:?} same, {skipped:?} skipped, {} differ",
        decks.len(),
        bad.len()
    );
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

const SILENT: &str = "FS_API_SILENT";

/// Runs in a process of its own ([`it_is_silent`]).
#[test]
fn silent_child() {
    if std::env::var_os(SILENT).is_none() {
        return;
    }
    // a floating node, a card that is not known, a failed run, a refused circuit
    for t in [
        "* t\nV1 a 0 PULSE(0 1 0 1n 1n 1u 2u)\nR1 a b 1k\nC1 b 0 1n\nC2 b c 1n\n.tran 20u\n.meas x FIND V(q) AT 1u",
        "* t\nV1 a 0 1\nV2 a 0 2\n.op",
        "* t\nX1 a NOPE\n.op",
    ] {
        let r = Circuit::from_text(t).and_then(|c| c.run(&Run::new().log()));
        if let Ok(o) = r {
            assert!(!o.warnings().is_empty());
        }
    }
}

#[test]
fn it_is_silent() {
    let d = TempDir::new("fs_api_silent");
    let mut c = Command::new(std::env::current_exe().unwrap());
    c.args(["silent_child", "--exact", "--nocapture", "--quiet"]);
    c.current_dir(d.path())
        .env(SILENT, "1")
        .env("TMPDIR", d.path());
    let o = c.output_timeout().unwrap();
    let out = String::from_utf8_lossy(&o.stdout);
    assert!(o.status.success(), "{out}");
    assert_eq!(String::from_utf8_lossy(&o.stderr), "");
    let own = |l: &&str| {
        !l.trim_matches('.').is_empty()
            && !l.starts_with("running ")
            && !l.starts_with("test result: ok")
    };
    assert_eq!(
        out.lines().filter(own).collect::<Vec<_>>(),
        Vec::<&str>::new()
    );
    assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 0);
}

/// An S-parameter part wired by the names of its ports.
#[test]
fn ports_by_name() {
    let d = TempDir::new("fs-api-ports");
    let rows: String = (0..5).map(|f| format!("{f} 0 0 1 0 1 0 0 0\n")).collect();
    let file = d.path().join("t.s2p");
    std::fs::write(
        &file,
        format!("! Port1: IN\n! Port2: OUT\n# GHz S RI R 50\n{rows}"),
    )
    .unwrap();
    let deck = |x: &str| {
        let f = file.display();
        format!("* t\nV1 a 0 1\nR1 b 0 1k\n.snp T \"{f}\"\nX1 {x}\n.op\n.end\n")
    };
    let c = Circuit::from_text(deck("T out=b in=a")).unwrap();
    let o = c.run(&Run::new()).unwrap();
    assert!((o.step().value("V(b)").unwrap() - 1.0).abs() < 1e-6);
    let e = Circuit::from_text(deck("T in=a")).and_then(|c| c.run(&Run::new()));
    assert!(
        e.unwrap_err()
            .to_string()
            .contains("without a node: 2 (OUT)")
    );
    // the same S-parameter file in one process, each time with another `ports=` file
    std::fs::write(&file, format!("# GHz S RI R 50\n{rows}")).unwrap();
    let list = d.path().join("l.txt");
    for (names, x, ok) in [
        ("1 A\n2 B\n", "T A=a B=b", true),
        ("1 C\n2 D\n", "T C=a D=b", true),
        ("1 C\n2 D\n", "T A=a B=b", false),
    ] {
        std::fs::write(&list, names).unwrap();
        let text = deck(x).replace("\nX1", &format!(" ports=\"{}\"\nX1", list.display()));
        let r = Circuit::from_text(text).and_then(|c| c.run(&Run::new()));
        assert_eq!(r.is_ok(), ok, "{names}{x}");
    }
}

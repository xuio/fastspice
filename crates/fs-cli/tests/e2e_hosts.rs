//! `--hosts`: a batch on worker hosts (`local` and fake ssh
//! hosts: `fs-test-ssh` runs the remote command on this machine without a shell, so this test
//! also runs on Windows) writes the outputs, stderr and exit code of the local `--jobs 1` batch,
//! with cold and warm blob caches, a deck with includes, a missing deck, an unreachable host and
//! a host lost in the middle. Normalised as tests/e2e_jobs.rs.

mod common;
use fs_spec::OutputTimeout as _;
use fs_spec::tempdir::TempDir;
use std::path::PathBuf;
use std::process::Command;

#[derive(Debug, PartialEq)]
struct Out {
    code: Option<i32>,
    stderr: String,
    files: Vec<(String, String)>,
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

fn norm_log(b: &[u8], dir: &std::path::Path) -> String {
    // a failure `.log` names the deck: its directory differs per run
    common::norm_dir(&fs_out::log::decode_log(b), dir)
        .lines()
        .filter(|l| !l.contains("elapsed time") && !l.starts_with("Start Time"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn norm_stats(s: &str) -> String {
    common::norm_walls(s)
}

/// Run `fastspice -b <decks> --stats <args>` on fresh copies of `decks` (name, text) in a
/// work directory; collect the exit code, stderr and every output file, normalised.
fn work(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("fs-e2e-hosts-{tag}-{}", common::tmp_tag()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// The batch of `decks` (written to a fresh directory with `inc.lib`) with `args`; host warnings
/// (`fastspice: --hosts ...`) are returned apart from the deck stderr.
fn run(tag: &str, decks: &[(&str, &str)], args: &[String]) -> (Out, String) {
    run_retry(tag, decks, args, "60")
}

/// [`run`]; a dropped host is tried again every `retry` seconds.
fn run_retry(tag: &str, decks: &[(&str, &str)], args: &[String], retry: &str) -> (Out, String) {
    let dir = work(tag);
    std::fs::create_dir_all(dir.join("models")).unwrap();
    std::fs::write(dir.join("models").join("inc.lib"), INC).unwrap();
    let paths: Vec<PathBuf> = decks
        .iter()
        .map(|(n, t)| {
            let p = dir.join(format!("{n}.net"));
            if !t.is_empty() {
                std::fs::write(&p, t).unwrap();
            }
            p
        })
        .collect();
    let o = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .args(&paths)
        .arg("--stats")
        .args(args)
        .env("FASTSPICE_HOSTS_RETRY", retry)
        .output_timeout()
        .expect("run fastspice");
    let all = common::norm_dir(&String::from_utf8_lossy(&o.stderr), &dir);
    let (warn, stderr): (Vec<&str>, Vec<&str>) = all
        .split_inclusive('\n')
        .partition(|l| l.starts_with("fastspice: --hosts ") || l.starts_with("fs-test-ssh: "));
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
    // no staged leftovers next to the decks
    let stray: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains(".fsb-"))
        .collect();
    assert!(stray.is_empty(), "{tag}: staged files left: {stray:?}");
    std::fs::remove_dir_all(&dir).ok();
    (
        Out {
            code: o.status.code(),
            stderr: stderr.concat(),
            files,
        },
        warn.concat(),
    )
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

const INC: &str = "* included model\n.model DX D(Is=2e-14 Rs=5)\n";

const WITH_INC: &str = "* deck with a library include (backslash and case as on Windows)\n\
.lib MODELS\\INC.LIB\n\
V1 a 0 SIN(0 1 1k)\n\
R1 a b 1k\n\
D1 b 0 DX\n\
.tran 2m\n\
.meas tran vb MAX V(b)\n\
.end\n";

const OP: &str = "* op\nV1 a 0 1\nR1 a b 1k\nR2 b 0 2k\n.op\n.end\n";

const FAILS: &str = "* declined\nV1 a 0 1\nR1 a 0 1k\n.wat_is_this\n.op\n.end\n";

const RC: &str = "* rc step with .meas\n\
V1 in 0 PULSE(0 1 0 1n 1n 5u 10u)\n\
R1 in out {r}\n\
C1 out 0 1n\n\
.step param r 100 4000 300\n\
.tran 20u\n\
.meas tran vmax MAX V(out)\n\
.end\n";

fn hosts(tag: &str, list: &[&str]) -> (TempDir, Vec<String>) {
    let fs = fs_spec::bin_exe!("fastspice").display().to_string();
    // removed when the caller's guard drops (a cleanup() that re-derived the name from a
    // fresh tmp_tag never matched, so every run left its caches behind)
    let caches = TempDir::new(&format!("fs-e2e-hosts-cache-{tag}"));
    let h: Vec<String> = list
        .iter()
        .enumerate()
        .map(|(i, h)| {
            let c = caches.path().join(format!("c{i}"));
            let c = c.to_string_lossy();
            if *h == "local" {
                format!("local?jobs=2&cache={c}")
            } else {
                format!("ssh://{h}?jobs=2&cache={c}&bin={fs}")
            }
        })
        .collect();
    let args = vec![
        "--hosts".into(),
        h.join(","),
        "--ssh-cmd".into(),
        fs_spec::bin_exe!("fs-test-ssh").display().to_string(),
    ];
    (caches, args)
}

#[test]
fn hosts_batch_is_the_local_batch() {
    let decks = [
        ("inc", WITH_INC),
        ("rc", RC),
        ("bad", FAILS),
        ("op", OP),
        ("missing", ""),
    ];
    let (one, w) = run("one", &decks, &[]);
    assert!(w.is_empty());
    assert_eq!(one.code, Some(3), "{}", one.stderr);
    assert!(
        one.files.iter().any(|(n, _)| n == "inc.raw"),
        "{}",
        one.stderr
    );
    let (_caches, h) = hosts("ok", &["local", "u@hostA", "hostB"]);
    // cold caches, then warm ones (no blob sent again)
    for round in ["cold", "warm"] {
        let (par, w) = run(&format!("ok-{round}"), &decks, &h);
        // only the per-host speed and end lines; no summary either: every host worked
        let (start, end, rest) = speed_lines(&w);
        assert!(rest.is_empty(), "{round}: {w}");
        assert_eq!(start.len(), end.len(), "{round}: {w}");
        same(&one, &par, &format!("--hosts {round}"));
        // Each host that took part is named at the start with its slots and speed and
        // at the end with its decks (those whose result came from it: all but `missing`)
        let decks_of = |l: &str| -> usize {
            let n = l.split(": ").nth(2).and_then(|s| s.split(' ').next());
            n.and_then(|n| n.parse().ok()).unwrap_or(usize::MAX)
        };
        assert_eq!(end.iter().map(|l| decks_of(l)).sum::<usize>(), 4, "{w}");
        for e in &end {
            let name = e.split(": ").nth(1).unwrap().trim_start_matches("--hosts ");
            assert!(
                start
                    .iter()
                    .any(|s| s.starts_with(&format!("fastspice: --hosts {name}: 2 slot(s), "))),
                "{round}: {w}"
            );
            assert!(e.contains(" s wall summed, ") && e.contains("(2 slot(s), speed "));
        }
    }
}

/// The run times of a batch stay in the folder of the model cache, 20 bytes per deck; a
/// damaged file, or `off`, changes nothing.
#[test]
fn run_times_are_remembered() {
    let decks = [("inc", WITH_INC), ("rc", RC), ("op", OP), ("bad", FAILS)];
    let (one, _) = run("times-one", &decks, &[]);
    let (_caches, h) = hosts("times", &["local", "hostA"]);
    let dir = TempDir::new("fs-e2e-hosts-times");
    let file = dir.path().join("runtimes");
    let batch = |folder: &str| {
        let mut args = h.clone();
        args.extend(["--model-cache".into(), folder.into()]);
        same(&one, &run("times", &decks, &args).0, folder);
    };
    batch("off");
    assert!(!file.exists());
    for before in ["none", "good", "damaged"] {
        if before == "damaged" {
            std::fs::write(&file, "text").unwrap();
        }
        batch(&dir.path().display().to_string());
        // the three decks that ran, found again by their contents: every run has a new folder
        assert_eq!(std::fs::read(&file).unwrap().len(), 8 + 3 * 20, "{before}");
    }
}

/// The per-host start lines (`<n> slot(s), speed <s> ...`), the per-host end lines
/// (`<n> deck(s), <s> s wall summed, ...`) and the other lines of host output `w`.
fn speed_lines(w: &str) -> (Vec<&str>, Vec<&str>, Vec<&str>) {
    let (mut start, mut end, mut rest) = (vec![], vec![], vec![]);
    for l in w.lines() {
        let tail = l
            .strip_prefix("fastspice: --hosts ")
            .and_then(|t| t.split_once(": "))
            .map_or("", |(_, t)| t);
        if tail.contains(" slot(s), speed ") && tail.contains(" s per slot)") {
            start.push(l);
        } else if tail.contains(" deck(s), ") && tail.contains(" s wall summed, ") {
            end.push(l);
        } else {
            rest.push(l);
        }
    }
    (start, end, rest)
}

#[test]
fn unreachable_and_lost_hosts() {
    let decks = [("inc", WITH_INC), ("rc", RC), ("op", OP), ("bad", FAILS)];
    let (one, _) = run("one2", &decks, &[]);
    // a dead host is dropped, a host lost after its first RUN is reconnected (and lost again),
    // its units requeued: same outputs
    let (_caches, h) = hosts("lost", &["deadhost", "drop1@x"]);
    let (par, w) = run("lost", &decks, &h);
    same(&one, &par, "--hosts with a dead and a lost host");
    assert!(
        w.contains("deadhost") && w.contains("drop1@x: connection lost")
            || w.contains("drop1@x: the worker ended"),
        "{w}"
    );
    // no host at all reachable: every deck fails with exit code 4
    let (_caches, h) = hosts("none", &["deadA", "deadB"]);
    let (none, w) = run("none", &decks, &h);
    assert_eq!(none.code, Some(4), "{}\n{w}", none.stderr);
    assert!(
        none.stderr.contains("no worker host left"),
        "{}",
        none.stderr
    );
}

/// A machine that was dropped after three failures gets decks again when it is back; one
/// that then does not even answer holds nothing up. The other machine takes 0.06 s per deck.
#[test]
fn a_dropped_machine_comes_back() {
    let names: Vec<String> = (0..100).map(|i| format!("d{i}")).collect();
    let decks: Vec<(&str, &str)> = names.iter().map(|n| (n.as_str(), OP)).collect();
    let (one, _) = run("back1", &decks, &[]);
    let case = |tag: &str, host: &str| {
        let (_caches, h) = hosts(tag, &[host, "slow"]);
        let t = std::time::Instant::now();
        let (par, w) = run_retry(tag, &decks, &h, "1");
        same(&one, &par, host);
        assert!(t.elapsed().as_secs() < 60, "{:?} {w}", t.elapsed());
        let first = w.find("under way there are done again; reconnecting");
        let out = w.find("dropped after 3 failures");
        assert!(first.is_some() && first < out, "{w}");
        (w.find("is back and takes decks again"), out, w)
    };
    std::thread::scope(|s| {
        s.spawn(|| {
            let (back, _, w) = case("stuck", "stuck2@x");
            assert!(back.is_none(), "{w}");
        });
        let (back, out, w) = case("back", "back2@x");
        assert!(back > out, "{w}");
        let end = w
            .lines()
            .find(|l| l.contains("back2@x: ") && l.contains(" deck(s), "));
        let n = end.and_then(|l| l.split(": ").nth(2)?.split(' ').next()?.parse::<u32>().ok());
        assert!(n > Some(2), "{w}");
    });
}

/// A machine whose line goes silent holds the end of a batch for some seconds only.
#[test]
fn a_silent_machine_does_not_hold_the_end() {
    let decks = [("inc", WITH_INC), ("rc", RC), ("op", OP)];
    let (one, _) = run("one3", &decks, &[]);
    let (_caches, h) = hosts("mute", &["mute"]);
    let t = std::time::Instant::now();
    let (par, w) = run("mute", &decks, &h);
    same(&one, &par, "--hosts with a host that goes silent");
    assert!(t.elapsed().as_secs() < 60, "{:?} {w}", t.elapsed());
}

/// The `fastspice: --hosts summary:` lines of host output `w`.
fn summary_lines(w: &str) -> Vec<&str> {
    w.lines()
        .filter(|l| l.starts_with("fastspice: --hosts summary: "))
        .collect()
}

/// `local` runs every deck while the only remote host is unreachable (refused at once,
/// or a connect that hangs past the batch's end): the batch ends as the local one (same outputs
/// and exit code), but each such host is warned about by name and the summary lists it as
/// having done no work. A run where every host works prints no summary.
#[test]
fn hosts_that_did_no_work_are_named() {
    let decks = [("inc", WITH_INC), ("rc", RC), ("op", OP), ("bad", FAILS)];
    let (one, w) = run("one3", &decks, &[]);
    assert!(w.is_empty(), "{w}");
    for remote in ["deadC", "hangC"] {
        let (_caches, h) = hosts(remote, &["local", remote]);
        let t0 = std::time::Instant::now();
        let (par, w) = run(&format!("idle-{remote}"), &decks, &h);
        same(&one, &par, &format!("--hosts local + unreachable {remote}"));
        assert_eq!(par.code, one.code, "{}", par.stderr);
        // the hanging connect (120 s in fs-test-ssh) is stopped, not waited for
        assert!(t0.elapsed().as_secs() < 60, "{remote}: {:?}", t0.elapsed());
        let warned = w
            .lines()
            .any(|l| l.starts_with(&format!("fastspice: --hosts {remote}: ")));
        assert!(warned, "{remote}: no warning naming the host:\n{w}");
        let s = summary_lines(&w);
        assert_eq!(s.len(), 1, "{remote}:\n{w}");
        assert!(
            s[0].contains("1 host(s) did no work: ")
                && s[0].contains(&format!("{remote} ("))
                && !s[0].contains("local ("),
            "{remote}: {}",
            s[0]
        );
    }
}

#[test]
fn hosts_usage_errors() {
    let o = Command::new(fs_spec::bin_exe!("fastspice"))
        .args(["-b", "x.net", "--hosts", "local", "--jobs", "2"])
        .output_timeout()
        .unwrap();
    assert_eq!(o.status.code(), Some(2));
    let o = Command::new(fs_spec::bin_exe!("fastspice"))
        .args(["-b", "x.net", "--hosts", "ssh://-oProxyCommand=x"])
        .output_timeout()
        .unwrap();
    assert_eq!(o.status.code(), Some(2));
}

/// Pids and command lines (`ps`) of the live processes whose arguments contain `needle`.
#[cfg(unix)]
fn procs_with(needle: &str) -> Vec<(String, String)> {
    let o = Command::new("ps")
        .args(["-A", "-ww", "-o", "pid=", "-o", "args="])
        .output_timeout()
        .expect("ps");
    String::from_utf8_lossy(&o.stdout)
        .lines()
        .filter(|l| l.contains(needle))
        .filter_map(|l| {
            let (pid, args) = l.trim_start().split_once(' ')?;
            Some((pid.to_string(), args.trim().to_string()))
        })
        .collect()
}

/// Entries of every worker's `runs/` directory under `caches`.
#[cfg(unix)]
fn run_dirs(caches: &std::path::Path) -> Vec<String> {
    let mut out = vec![];
    for c in std::fs::read_dir(caches).into_iter().flatten().flatten() {
        for e in std::fs::read_dir(c.path().join("runs"))
            .into_iter()
            .flatten()
            .flatten()
        {
            out.push(e.path().display().to_string());
        }
    }
    out
}

/// G5 ("cancel (Ctrl-C)"): SIGINT to the coordinator in the middle of a
/// `--hosts` batch on ssh workers. Its pipes close, so each worker sees the end of its stdin,
/// kills its deck processes and removes its run directories: afterwards no process names the
/// worker caches and every `runs/` directory is empty. The coordinator ends by SIGINT (the
/// shell's 130; a handler, if one is ever added, must exit 130 = `JobError::Cancelled`).
/// Unix only: there is no SIGINT to send to another process on Windows.
#[cfg(unix)]
#[test]
fn ctrl_c_on_ssh_hosts_leaves_no_processes_or_run_dirs() {
    let (caches, h) = hosts("ctrlc", &["u@hostA", "hostB"]);
    ctrl_c_case("ctrlc", &h, caches.path(), None);
}

/// G5 tcp half: the same Ctrl-C case on two `tcp://` workers (mode B, `auth=none`) served
/// in-process by [`fs_cli::tcp::serve_listener`] on 127.0.0.1 only. The worker sees its socket
/// close instead of its stdin end; its deck processes are children of this test process.
#[cfg(unix)]
#[test]
fn ctrl_c_on_tcp_hosts_leaves_no_processes_or_run_dirs() {
    use fs_cli::remote::WorkerConfig;
    use fs_cli::tcp::{ListenAuth, ListenCfg, serve_listener};
    let caches = TempDir::new("fs-e2e-hosts-cache-ctrlc-tcp");
    // test-time TLS identities (worker and coordinator), never the user's tls dir
    let (tls_w, tls_c) = (caches.path().join("tls-w"), caches.path().join("tls-c"));
    for d in [&tls_w, &tls_c] {
        std::fs::create_dir_all(d).unwrap();
    }
    let me = std::sync::Arc::new(fs_cli::tls::load_or_create(&tls_w).expect("worker identity"));
    let h: Vec<String> = (0..2)
        .map(|i| {
            let l = std::net::TcpListener::bind("127.0.0.1:0").expect("bind 127.0.0.1:0");
            let addr = l.local_addr().unwrap().to_string();
            let cfg = ListenCfg {
                addr: addr.clone(),
                auth: ListenAuth::NoAuth,
                worker: WorkerConfig {
                    cache: caches.path().join(format!("c{i}")),
                    slots: 2,
                    heavy_cap: 1,
                    mem: 4 << 30,
                    exe: fs_spec::bin_exe!("fastspice"),
                    cache_max: fs_cli::remote::DEFAULT_CACHE_MAX,
                    qos: fs_cli::qos::Class::Default,
                },
            };
            // serves until the test process ends
            let me = std::sync::Arc::clone(&me);
            let _ = std::thread::spawn(move || serve_listener(l, &cfg, me));
            format!("tcp://{addr}?auth=none&jobs=2")
        })
        .collect();
    let h = ["--hosts".into(), h.join(",")];
    ctrl_c_case("ctrlc-tcp", &h, caches.path(), Some(&tls_c));
}

/// A listening worker with two coordinators: Ctrl-C of one ends its decks and leaves the other
/// alone; a killed listener takes the decks of the rest along.
#[cfg(unix)]
#[test]
fn coordinators_of_one_listener_end_apart() {
    use std::io::BufRead as _;
    use std::process::{Child, Stdio};
    use std::time::{Duration, Instant};
    let t = TempDir::new("fs-e2e-hosts-listener");
    let exe = || {
        let mut c = Command::new(fs_spec::bin_exe!("fastspice"));
        c.env(fs_cli::tls::DIR_ENV, t.path().join("tls"));
        c.stdin(Stdio::null()).stdout(Stdio::null());
        c
    };
    let cache = t.path().join("cache");
    let mut listener = exe()
        .args(["worker", "--listen", "127.0.0.1:0", "--no-auth"])
        .args(["--jobs", "4", "--cache"])
        .arg(&cache)
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = std::io::BufReader::new(listener.stderr.take().unwrap()).lines();
    let addr = lines
        .find_map(|l| {
            let l = l.unwrap();
            let (_, a) = l.split_once("listening on ")?;
            Some(a.split(' ').next()?.to_string())
        })
        .expect("listening");
    std::thread::spawn(move || lines.for_each(drop));
    let batch = |name: &str, n: usize, tran: &str| -> Child {
        let mut c = exe();
        c.arg("-b");
        for i in 0..n {
            let p = t.path().join(format!("{name}{i}.net"));
            let rc = "V1 in 0 PULSE(0 1 0 1n 1n 5u 10u)\nR1 in out 1k\nC1 out 0 1n";
            std::fs::write(&p, format!("* {name}\n{rc}\n.tran 0 {tran} 0 5n\n.end\n")).unwrap();
            c.arg(p);
        }
        c.args(["--hosts", &format!("tcp://{addr}?auth=none")]);
        c.stderr(Stdio::null()).spawn().unwrap()
    };
    let needle = cache.display().to_string();
    let decks = || {
        let p = procs_with(&needle);
        p.iter().filter(|(_, a)| a.contains("run.spec")).count()
    };
    let until = |what: &str, ok: &dyn Fn() -> bool| {
        let t0 = Instant::now();
        while !ok() {
            assert!(t0.elapsed() < Duration::from_secs(60), "{what}");
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    let mut slow = batch("slow", 2, "50m");
    until("the decks of the first run", &|| decks() == 2);
    let mut other = batch("other", 2, "1m");
    let folder = |x: &str| {
        let d = std::fs::read_dir(&cache).into_iter().flatten().flatten();
        let share = d.filter(|e| e.file_name().to_string_lossy().starts_with("share-1"));
        let files = share.flat_map(|d| std::fs::read_dir(d.path()).into_iter().flatten());
        let has = |p: &std::path::Path| p.extension().is_some_and(|e| e == x);
        files.flatten().filter(|e| has(&e.path())).count()
    };
    until("two workers know each other", &|| folder("now") == 2);
    let int = ["-INT", &slow.id().to_string()];
    let int = Command::new("kill").args(int).output_timeout().unwrap();
    assert!(int.status.success());
    slow.wait().unwrap();
    assert!(other.wait().unwrap().success(), "the other batch");
    for i in 0..2 {
        assert!(t.path().join(format!("other{i}.raw")).exists());
        assert!(!t.path().join(format!("slow{i}.raw")).exists());
    }
    until("both workers ended", &|| {
        decks() == 0 && folder("lock") == 0
    });
    let mut last = batch("last", 2, "50m");
    until("the decks of the last run", &|| decks() == 2);
    listener.kill().unwrap();
    listener.wait().unwrap();
    until("a killed listener leaves nothing", &|| {
        procs_with(&needle).is_empty()
    });
    let _ = last.kill();
    let _ = last.wait();
}

/// SIGINT to a `-b` coordinator on the workers `h` (whose caches lie under `caches`) while
/// decks run; asserts the three G5 properties. `tls` is the coordinator's TLS dir (tcp hosts).
#[cfg(unix)]
fn ctrl_c_case(tag: &str, h: &[String], caches: &std::path::Path, tls: Option<&std::path::Path>) {
    use std::os::unix::process::ExitStatusExt as _;
    use std::process::Stdio;
    use std::time::{Duration, Instant};
    // long enough to be cancelled while running (1e7 steps), bounded if the cancel is lost
    const SLOW: &str = "* slow RC\n\
V1 in 0 PULSE(0 1 0 1n 1n 5u 10u)\n\
R1 in out 1k\n\
C1 out 0 1n\n\
.tran 0 50m 0 5n\n\
.end\n";
    let dir = work(tag);
    let decks: Vec<PathBuf> = (0..4)
        .map(|i| {
            let p = dir.join(format!("slow{i}.net"));
            std::fs::write(&p, SLOW).unwrap();
            p
        })
        .collect();
    let needle = caches.display().to_string();
    let stderr = dir.join("coordinator.stderr");
    let mut coord = Command::new(fs_spec::bin_exe!("fastspice"));
    if let Some(t) = tls {
        coord.env(fs_cli::tls::DIR_ENV, t);
    }
    let mut coord = coord
        .arg("-b")
        .args(&decks)
        .args(h)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(std::fs::File::create(&stderr).unwrap())
        .spawn()
        .expect("spawn fastspice");
    // wait until deck processes run on the workers (their run.spec lies in a worker cache)
    let t0 = Instant::now();
    let running = || {
        procs_with(&needle)
            .iter()
            .filter(|(_, a)| a.contains("run.spec"))
            .count()
    };
    while running() < 2 {
        if t0.elapsed() > Duration::from_secs(60) || coord.try_wait().unwrap().is_some() {
            let _ = coord.kill();
            let _ = coord.wait();
            panic!(
                "no deck processes started on the workers: {}",
                std::fs::read_to_string(&stderr).unwrap_or_default()
            );
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!run_dirs(caches).is_empty(), "no run dirs while decks run");
    let pid = coord.id().to_string();
    assert!(
        Command::new("kill")
            .args(["-INT", &pid])
            .output_timeout()
            .unwrap()
            .status
            .success()
    );
    // the coordinator ends at once (bounded; killed on a failure so nothing is left running)
    let t1 = Instant::now();
    let status = loop {
        if let Some(s) = coord.try_wait().unwrap() {
            break s;
        }
        if t1.elapsed() > Duration::from_secs(30) {
            let _ = coord.kill();
            let _ = coord.wait();
            panic!("the coordinator did not end within 30 s of SIGINT");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    assert!(
        status.signal() == Some(2) || status.code() == Some(130),
        "coordinator status after SIGINT: {status:?}"
    );
    // the workers see their stdin end, kill their decks and remove their run dirs
    let t2 = Instant::now();
    let (left, dirs) = loop {
        let (left, dirs) = (procs_with(&needle), run_dirs(caches));
        if left.is_empty() && dirs.is_empty() || t2.elapsed() > Duration::from_secs(30) {
            break (left, dirs);
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    // never leave a spinning process on the test machine, even when failing
    for (pid, _) in &left {
        let _ = Command::new("kill").args(["-KILL", pid]).output_timeout();
    }
    assert!(left.is_empty(), "orphan processes after Ctrl-C: {left:?}");
    assert!(
        dirs.is_empty(),
        "worker run dirs left after Ctrl-C: {dirs:?}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

//! `--hosts` of `fastspice tol` and `opt`: the runs of a study on worker hosts (fake ssh hosts, as
//! in tests/e2e_hosts.rs). Report, journal and exit code are those of `--jobs 1`, also when a
//! host is lost, comes back or a worker is killed; nothing is left behind after Ctrl-C.

mod common;
use fs_spec::OutputTimeout as _;
use fs_spec::tempdir::TempDir;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// A study with a file of every kind next to its deck: include, library, sound, S parameters, and
/// a library that only an alternative names.
const DECK: &str = "* all files
Vs in 0 PULSE(0 1 1u 1n 1n 5u 10u)
.lib parts.lib
.inc \"load.inc\"
X1 in y box
D1 y k dm
Rk k 0 10k
V7 w 0 wavefile=x.wav
Rw w y 100k
.snp AMP \"amp.s2p\" active=1
X2 y out AMP
Rout out 0 50
.tran 0 5u
.meas tran vmax max V(y)
.meas tran t1 when V(y)=0.7
.meas tran vout max V(out)
.end
";
const STUDY: &str = "deck = \"a.cir\"
runs = 24
seed = 5
[tolerance]
\"R*\" = \"5%\"
\"D1(IS)\" = \"50%\"
[condition]
temp = [0, 70]
[goal]
vmax = { min = 0.72 }
[alternative.D1]
low = { model = \"low\", file = \"other.lib\" }
[alternative.Rk]
bigger = { value = \"11k\" }
";
const TOL: &str = "tol a.toml --no-ltspice-lib --starts 1";

struct Case {
    dir: TempDir,
    caches: TempDir,
}

fn wav() -> Vec<u8> {
    let mut w = b"RIFF\x28\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0".to_vec();
    w.extend([0xe8, 3, 0, 0, 0xd0, 7, 0, 0, 2, 0, 16, 0]);
    w.extend(b"data\x04\0\0\0\0\0\xff\x7f");
    w
}

const FILES: [(&str, &str); 4] = [
    ("load.inc", "Rload y 0 1Meg\n"),
    (
        "parts.lib",
        ".model dm D(IS=1e-14 CJO=10p)\n.subckt box a b\nR1 a b 1k\nC1 b 0 1n\n.ends\n",
    ),
    ("other.lib", ".model low D(IS=1e-9)\n"),
    (
        "amp.s2p",
        "# HZ S RI R 50\n0 0.1 0 2 0 0 0 0.1 0\n5e7 0.1 0 2 0 0 0 0.1 0\n1e9 0.1 0 2 0 0 0 0.1 0\n\
         2e9 0.1 0 2 0 0 0 0.1 0\n4e9 0.1 0 2 0 0 0 0.1 0\n",
    ),
];

impl Case {
    fn new(tag: &str) -> Case {
        let dir = TempDir::new(&format!("fs-e2e-study-{tag}"));
        let put = |n: &str, b: &[u8]| std::fs::write(dir.path().join(n), b).unwrap();
        put("a.cir", DECK.as_bytes());
        put("a.toml", STUDY.as_bytes());
        put("x.wav", &wav());
        for (n, t) in FILES {
            put(n, t.as_bytes());
        }
        let examples = fs_spec::manifest_dir!().join("../../docs/examples");
        for (d, n) in [("opt", "adjust"), ("emc", "sensor")] {
            for e in ["cir", "toml"] {
                let n = format!("{n}.{e}");
                std::fs::copy(examples.join(d).join(&n), dir.path().join(&n)).unwrap();
            }
        }
        let caches = TempDir::new(&format!("fs-e2e-study-cache-{tag}"));
        Case { dir, caches }
    }

    /// The options for these hosts: `local`, or a target of the fake ssh with its options.
    fn hosts(&self, list: &[&str]) -> Vec<String> {
        let fs = fs_spec::bin_exe!("fastspice").display().to_string();
        let one = |(i, h): (usize, &&str)| {
            let c = self.caches.path().join(format!("c{i}"));
            let (h, more) = h.split_once('?').unwrap_or((h, "jobs=2"));
            let at = match h {
                "local" => format!("local?cache={}", c.display()),
                _ => format!("ssh://{h}?bin={fs}&cache={}", c.display()),
            };
            format!("{at}&{more}")
        };
        let h: Vec<String> = list.iter().enumerate().map(one).collect();
        let ssh = fs_spec::bin_exe!("fs-test-ssh").display().to_string();
        ["--hosts", &h.join(","), "--ssh-cmd", &ssh]
            .map(String::from)
            .to_vec()
    }

    fn command(&self, args: &str, more: &[String]) -> Command {
        let mut c = Command::new(fs_spec::bin_exe!("fastspice"));
        c.args(args.split_whitespace())
            .args(more)
            .current_dir(self.dir.path())
            .stdin(Stdio::null());
        c
    }

    /// Exit code, stdout, stderr.
    fn run(&self, args: &str, more: &[String]) -> (i32, String, String) {
        let o = self.command(args, more).output_timeout().unwrap();
        let s = |b: Vec<u8>| String::from_utf8(b).unwrap();
        (o.status.code().unwrap_or(-1), s(o.stdout), s(o.stderr))
    }

    fn get(&self, name: &str) -> String {
        std::fs::read_to_string(self.dir.path().join(name)).unwrap_or_default()
    }

    /// `args` with `--jobs 1`: code, report, journal.
    fn alone(&self, args: &str, journal: &str) -> (i32, String, String) {
        let (code, out, err) = self.run(&format!("{args} --restart --jobs 1"), &[]);
        assert!(code == 0 || code == 7, "{out}{err}");
        (code, out, self.get(journal))
    }

    fn same(&self, want: &(i32, String, String), args: &str, journal: &str, h: &[&str]) -> String {
        let (code, out, err) = self.run(&format!("{args} --restart"), &self.hosts(h));
        assert_eq!((code, &out), (want.0, &want.1), "{h:?}: {err}");
        assert!(self.get(journal) == want.2, "{h:?}: another journal\n{err}");
        err
    }
}

/// How many runs a host did, by its line at the end.
fn runs(err: &str, host: &str) -> u64 {
    let l = err
        .lines()
        .find(|l| l.contains(host) && l.contains(" run(s), "));
    let n = l.and_then(|l| l.split(" run(s)").next()?.rsplit(' ').next());
    n.map_or(0, |n| n.parse().unwrap())
}

#[test]
fn tol_on_two_machines_is_the_local_one() {
    let c = Case::new("tol");
    let want = c.alone(TOL, "a.runs.jsonl");
    assert!(want.1.contains("D1=low"), "{}", want.1);
    let lists: [&[&str]; 3] = [&["hostA", "u@hostB"], &["local", "hostB"], &["hostA?mem=1"]];
    for h in lists {
        let err = c.same(&want, TOL, "a.runs.jsonl", h);
        let all = want.2.lines().count() as u64 - 1;
        let done: u64 = (h.iter())
            .map(|h| runs(&err, h.split('?').next().unwrap()))
            .sum();
        assert!(done >= all / 2, "{done} of {all}: {err}");
        assert!(h.len() < 2 || runs(&err, "hostB") > 0, "{err}");
    }
    // what only this machine has was sent, byte for byte
    let mut sent = vec![];
    let mut dirs = vec![c.caches.path().join("c1")];
    while let Some(d) = dirs.pop() {
        for e in std::fs::read_dir(d).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                dirs.push(p);
            } else {
                sent.push(std::fs::read(p).unwrap());
            }
        }
    }
    let files = FILES.map(|f| (f.0, f.1.as_bytes().to_vec()));
    for (n, b) in files.into_iter().chain([("x.wav", wav())]) {
        assert!(sent.contains(&b), "{n}");
    }
}

#[test]
fn opt_on_two_machines_is_the_local_one() {
    let c = Case::new("opt");
    let args = "opt adjust.toml --no-ltspice-lib --seed 3";
    let want = c.alone(args, "adjust.runs.jsonl");
    let check = c.get("adjust.tol.runs.jsonl");
    assert!(!check.is_empty());
    let err = c.same(&want, args, "adjust.runs.jsonl", &["hostA", "hostB"]);
    assert!(runs(&err, "hostA") > 0 && runs(&err, "hostB") > 0, "{err}");
    assert!(c.get("adjust.tol.runs.jsonl") == check, "{err}");
}

/// Places with real parts: the other machine gets the files of every choice.
#[test]
fn chosen_parts_on_two_machines_are_the_local_ones() {
    let c = Case::new("parts");
    let deck = DECK.replace("X1 in y box", "X1 in y box\nX5 y 0 cap\nX6 out 0 cap");
    let put = |n: &str, t: &str| std::fs::write(c.dir.path().join(n), t).unwrap();
    put("a.cir", &deck.replace(".tran", ".lib caps.lib\n.tran"));
    put(
        "caps.lib",
        ".subckt cap a b params: c=1n\nC1 a b {c}\n.ends\n",
    );
    put("more.lib", ".subckt rc a b\nC1 a 1 1n\nR1 1 b 100\n.ends\n");
    put(
        "a.toml",
        "deck = \"a.cir\"\nruns = 10\n[parts]\nc = [\"cap\", \"cap c=3n\", \"cap c=10n\", \"open\", \
         { part = \"rc\", file = \"more.lib\" }, \"cap c=200p\"]\n[param]\nX5 = { parts = \"c\" }\n\
         X6 = { parts = \"c\", start = \"open\" }\n[goal]\nvmax = \"minimize\"\nvout = { min = -1 }\n\
         [tolerance]\nRk = \"5%\"\n[optimize]\nmax_designs = 25\n",
    );
    let args = "opt a.toml --no-ltspice-lib";
    let want = c.alone(args, "a.runs.jsonl");
    let check = c.get("a.tol.runs.jsonl");
    assert!(want.1.contains("X5") && !check.is_empty(), "{}", want.1);
    let err = c.same(&want, args, "a.runs.jsonl", &["hostA", "hostB"]);
    assert!(runs(&err, "hostA") > 0 && runs(&err, "hostB") > 0, "{err}");
    assert!(c.get("a.tol.runs.jsonl") == check, "{err}");
}

/// An `.ac` study with an S-parameter file goes the short way on other machines too.
#[test]
fn the_short_way_on_two_machines() {
    let c = Case::new("short");
    let mut deck = String::from("* a\n.snp AMP \"amp.s2p\"\nV1 in 0 AC 1\nXA in n0 AMP\n");
    for i in 0..9 {
        deck += &format!("R{i} n{i} n{} 10\nCf{i} n{i} 0 10p\n", i + 1);
    }
    deck += "C1 n9 0 1n\n.ac dec 20 1meg 1g\n.save V(n9) V(n5)\n.meas ac v find mag(V(n9)) at 10meg\n\
             .meas ac u find mag(V(n5)) at 10meg\n.end\n";
    let put = |deck: &str| std::fs::write(c.dir.path().join("a.cir"), deck).unwrap();
    std::fs::write(
        c.dir.path().join("a.toml"),
        "deck = \"a.cir\"\n[param]\nC1 = { min = \"10p\", max = \"10n\" }\n[goal]\nv = \"minimize\"\n\
         u = { min = 0.001 }\n[optimize]\nmax_designs = 60\n",
    )
    .unwrap();
    let args = "opt a.toml --no-ltspice-lib";
    put(&deck.replace(".end\n", ".options fs_acshort=0\n.end\n"));
    let whole = c.alone(args, "a.runs.jsonl");
    put(&deck);
    let want = c.alone(args, "a.runs.jsonl");
    // (some last digits differ, so the short way was gone)
    let values = |j: &str| -> Vec<String> { j.lines().skip(1).map(String::from).collect() };
    assert_eq!(want.1, whole.1);
    assert_ne!(values(&want.2), values(&whole.2));
    let err = c.same(&want, args, "a.runs.jsonl", &["hostA", "hostB"]);
    assert!(runs(&err, "hostA") > 0 && runs(&err, "hostB") > 0, "{err}");
}

#[test]
fn a_lost_machine_changes_nothing() {
    let c = Case::new("lost");
    let want = c.alone(TOL, "a.runs.jsonl");
    let same = |h: &[&str]| c.same(&want, TOL, "a.runs.jsonl", h);
    // the only one: it has to come back
    let err = same(&["drop9@x"]);
    assert!(
        err.contains("drop9@x") && err.contains("reconnecting"),
        "{err}"
    );
    let err = same(&["gone9@y", "hostB", "dead"]);
    assert!(err.contains("gone9@y") && runs(&err, "hostB") > 0, "{err}");

    // one that goes silent at the end holds it for some seconds only
    let t = std::time::Instant::now();
    let err = same(&["mute", "hostB"]);
    assert!(
        runs(&err, "mute") > 0 && t.elapsed().as_secs() < 60,
        "{err}"
    );

    // none is left: the study ends, and goes on from its journal
    let (code, _, err) = c.run(&format!("{TOL} --restart"), &c.hosts(&["gone9@z"]));
    assert!(
        code == 4 && err.contains("no worker host left"),
        "{code} {err}"
    );
    let part = c.get("a.runs.jsonl");
    assert!(part.len() < want.2.len() && want.2.starts_with(&part));
    let (code, _, err) = c.run(TOL, &c.hosts(&["hostA"]));
    assert_eq!(code, want.0, "{err}");
    assert!(c.get("a.runs.jsonl") == want.2);
}

/// A machine that was dropped after three failures is tried again. The other one takes 0.06 s
/// for a run, so there is work left when it is back; the end does not wait for the next try.
#[test]
fn a_dropped_machine_comes_back() {
    let study = |tag: &str, hosts: &[&str], every: &str| {
        let c = Case::new(tag);
        let want = c.alone(TOL, "a.runs.jsonl");
        let t = Instant::now();
        let mut p = c.command(&format!("{TOL} --restart"), &c.hosts(hosts));
        let o = p.env("FASTSPICE_HOSTS_RETRY", every).output_timeout();
        let o = o.unwrap();
        let err = String::from_utf8(o.stderr).unwrap();
        assert_eq!(o.status.code(), Some(want.0), "{err}");
        assert_eq!(String::from_utf8(o.stdout).unwrap(), want.1, "{err}");
        assert!(c.get("a.runs.jsonl") == want.2, "{err}");
        (err, t.elapsed())
    };
    std::thread::scope(|s| {
        s.spawn(|| {
            let (err, took) = study("out", &["dead", "slow?jobs=1"], "600");
            assert!(err.contains("dropped after 3 failures"), "{err}");
            assert!(took < Duration::from_secs(120), "{took:?} {err}");
        });
        s.spawn(|| {
            // the next try gets no answer at all
            let (err, took) = study("stuck", &["stuck2@x", "slow?jobs=1"], "1");
            assert!(err.contains("dropped after 3 failures"), "{err}");
            assert!(took < Duration::from_secs(60), "{took:?} {err}");
        });
        let (err, _) = study("back", &["back2@x", "slow?jobs=1"], "1");
        assert!(
            err.contains("run(s) under way there are done again"),
            "{err}"
        );
        let at = |what: &str| err.find(what).unwrap_or_else(|| panic!("no {what}: {err}"));
        assert!(at("dropped after 3 failures") < at("is back"), "{err}");
        assert!(runs(&err, "back2@x") > 1, "{err}");
        // each run of the study once
        let all = Case::new("count")
            .alone(TOL, "a.runs.jsonl")
            .2
            .lines()
            .count() as u64
            - 1;
        assert_eq!(runs(&err, "back2@x") + runs(&err, "slow"), all, "{err}");
    });
}

/// A machine that cannot store what a run needs says nothing about the circuit: its runs are done
/// on another one, and without one the study ends with exit code 4 and no result in the journal.
#[cfg(unix)]
#[test]
fn a_machine_that_cannot_store_the_files() {
    use std::os::unix::fs::PermissionsExt as _;
    let c = Case::new("full");
    let want = c.alone(TOL, "a.runs.jsonl");
    let folder = c.caches.path().join("c0").join("runs");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o555)).unwrap();
    if std::fs::create_dir(folder.join("x")).is_ok() {
        eprintln!("skipped: this user (root) may write everywhere");
        return;
    }
    let (code, _, err) = c.run(&format!("{TOL} --restart"), &c.hosts(&["full"]));
    let says = "cannot prepare the run directory";
    assert!(code == 4 && err.contains("--hosts full: "), "{code} {err}");
    assert!(
        err.lines()
            .any(|l| l.contains("--hosts: ") && l.contains(says)),
        "{err}"
    );
    let part = c.get("a.runs.jsonl");
    assert!(
        part.lines().count() == 1 && want.2.starts_with(&part),
        "{part}"
    );
    // the same command with a second machine goes on
    let (code, out, err) = c.run(TOL, &c.hosts(&["full", "hostB"]));
    assert_eq!((code, &out), (want.0, &want.1), "{err}");
    assert!(c.get("a.runs.jsonl") == want.2, "{err}");
    assert!(
        runs(&err, "hostB") > 0 && runs(&err, "--hosts full") == 0,
        "{err}"
    );
}

#[test]
fn refused_before_the_first_run() {
    let c = Case::new("refused");
    let no = |args: &str, h: &[String], want: &[&str]| {
        let (code, out, err) = c.run(args, h);
        assert!(
            code == 2 && want.iter().all(|w| err.contains(w)),
            "{code} {out}{err}"
        );
        assert!(c.get("a.runs.jsonl").lines().count() < 2, "{err}");
    };
    let old = c.hosts(&["old@x", "hostB"]);
    no(TOL, &old, &["old@x", "different build", "0.9.0"]);
    no("opt adjust.toml", &old, &["old@x", "different build"]);
    let one = c.hosts(&["hostA"]);
    no(&format!("{TOL} --jobs 2"), &one, &["--jobs"]);
    no("opt adjust.toml --jobs 2", &one, &["--jobs"]);
    no("emc sensor.toml", &one, &["does not take --hosts"]);
    let deck = DECK.replace(".end\n", ".wave o.wav 16 8k V(y)\n.end\n");
    std::fs::write(c.dir.path().join("a.cir"), deck).unwrap();
    no(TOL, &one, &[".wave"]);
}

/// Processes whose arguments name `what`.
#[cfg(unix)]
fn with(what: &str) -> Vec<String> {
    let mut ps = Command::new("ps");
    ps.args(["-A", "-ww", "-o", "pid=", "-o", "args="]);
    let o = ps.output_timeout().expect("ps");
    let all = String::from_utf8_lossy(&o.stdout).into_owned();
    let of = all
        .lines()
        .filter(|l| l.contains(what) && !l.contains("fs-test-ssh"));
    of.map(|l| l.trim_start().to_string()).collect()
}

#[cfg(unix)]
fn until(what: &str, mut f: impl FnMut() -> bool) {
    let t = Instant::now();
    while !f() {
        assert!(t.elapsed() < Duration::from_secs(60), "{what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[cfg(unix)]
fn end_of(p: &mut std::process::Child) -> std::process::ExitStatus {
    let t = Instant::now();
    loop {
        if let Some(end) = p.try_wait().unwrap() {
            return end;
        }
        if t.elapsed() > Duration::from_secs(300) {
            let _ = p.kill();
            let _ = p.wait();
            panic!("the coordinator does not end");
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[cfg(unix)]
#[allow(unsafe_code)]
#[test]
fn a_killed_worker_and_ctrl_c() {
    use std::os::unix::process::{CommandExt as _, ExitStatusExt as _};
    unsafe extern "C" {
        fn signal(signum: i32, handler: usize) -> usize;
    }
    let c = Case::new("kill");
    let n = if cfg!(debug_assertions) { 200 } else { 700 };
    let args = format!("{TOL} --only mc --runs {n}");
    let want = c.alone(&args, "a.runs.jsonl");
    let lines = || c.get("a.runs.jsonl").lines().count();
    let start = |args: &str| {
        // the journal of the run before is no sign of this one
        std::fs::remove_file(c.dir.path().join("a.runs.jsonl")).unwrap();
        let mut p = c.command(args, &c.hosts(&["hostA", "hostB"]));
        // SAFETY: `signal` may be called between fork and exec, and no memory is involved: a test
        // started with `&` in a script ignores Ctrl-C, and a new process would inherit that
        unsafe {
            p.pre_exec(|| {
                signal(2, 0);
                Ok(())
            })
        };
        let err = std::fs::File::create(c.dir.path().join("err")).unwrap();
        p.stdout(Stdio::null()).stderr(err).spawn().unwrap()
    };
    let kill = |sig: &str, pid: &str| {
        let k = Command::new("kill").args([sig, pid]).output_timeout();
        assert!(k.unwrap().status.success());
    };

    // a worker is killed on one of the machines
    let mut p = start(&args);
    until("no runs", || lines() > 30);
    let there = c.caches.path().join("c0").display().to_string();
    let workers = with(&there);
    let w = workers
        .iter()
        .find(|l| l.contains("run.spec"))
        .expect("a worker");
    kill("-9", w.split(' ').next().unwrap());
    let end = end_of(&mut p);
    assert_eq!(end.code(), Some(want.0), "{}", c.get("err"));
    assert!(c.get("a.runs.jsonl") == want.2, "a killed worker");

    // Ctrl-C of the coordinator: nothing is left on either side
    let mut p = start(&args);
    until("no runs", || lines() > 30);
    kill("-INT", &p.id().to_string());
    let end = end_of(&mut p);
    assert!(end.signal() == Some(2) || end.code() == Some(130), "{end}");
    let all = c.caches.path().display().to_string();
    until("a process is left", || with(&all).is_empty());
    for h in ["c0", "c1"] {
        let runs: Vec<PathBuf> = std::fs::read_dir(c.caches.path().join(h).join("runs"))
            .map(|d| d.flatten().map(|e| e.path()).collect())
            .unwrap_or_default();
        assert!(runs.is_empty(), "{runs:?}");
    }
    let part = c.get("a.runs.jsonl");
    assert!(part.len() < want.2.len() && want.2.starts_with(&part));
    c.run(&args, &c.hosts(&["hostA", "hostB"]));
    assert!(c.get("a.runs.jsonl") == want.2, "after Ctrl-C");
}

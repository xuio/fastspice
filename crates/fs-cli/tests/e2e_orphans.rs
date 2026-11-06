//! G1 (real-host run): a `--hosts` worker that dies by SIGKILL leaves no deck
//! process running and, at the next worker start on its cache, no run directory. Unix only
//! (SIGKILL of another process); the mechanism (stdin end in the deck process, a pid lock file
//! in the cache) is the same on Windows.
#![cfg(unix)]

use fs_spec::OutputTimeout as _;
use fs_spec::tempdir::TempDir;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// `(pid, args)` of every process whose command line contains `needle`.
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

fn kill(sig: &str, pid: &str) {
    let _ = Command::new("kill").args([sig, pid]).output_timeout();
}

fn entries(d: &Path) -> Vec<String> {
    std::fs::read_dir(d)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect()
}

#[test]
fn a_killed_worker_leaves_no_deck_processes_or_run_dirs() {
    // long enough to outlive the test (1e7 steps); killed within about a second
    const SLOW: &str = "* slow RC\n\
V1 in 0 PULSE(0 1 0 1n 1n 5u 10u)\n\
R1 in out 1k\n\
C1 out 0 1n\n\
.tran 0 50m 0 5n\n\
.end\n";
    let dir = TempDir::new("fs-e2e-orphans");
    let cache = dir.path().join("cache");
    let decks: Vec<_> = (0..2)
        .map(|i| {
            let p = dir.path().join(format!("slow{i}.net"));
            std::fs::write(&p, SLOW).unwrap();
            p
        })
        .collect();
    let host = format!("local?jobs=2&cache={}", cache.display());
    let needle = cache.display().to_string();
    let stderr = dir.path().join("coordinator.stderr");
    let mut coord = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .args(&decks)
        .args(["--hosts", &host])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(std::fs::File::create(&stderr).unwrap())
        .spawn()
        .expect("spawn fastspice");
    let decks_running = || -> Vec<String> {
        procs_with(&needle)
            .into_iter()
            .filter(|(_, a)| a.contains("run.spec"))
            .map(|(p, _)| p)
            .collect()
    };
    let t0 = Instant::now();
    while decks_running().len() < 2 {
        if t0.elapsed() > Duration::from_secs(60) || coord.try_wait().unwrap().is_some() {
            let _ = coord.kill();
            let _ = coord.wait();
            panic!(
                "no deck processes started on the worker: {}",
                std::fs::read_to_string(&stderr).unwrap_or_default()
            );
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let workers: Vec<String> = procs_with(&needle)
        .into_iter()
        .filter(|(_, a)| !a.contains("run.spec") && a.contains(" worker "))
        .map(|(p, _)| p)
        .collect();
    assert_eq!(workers.len(), 1, "one worker: {workers:?}");
    let orphans = decks_running();
    // the worker dies first (no BYE, no end of its stdin), then the coordinator, so it cannot
    // requeue the decks on a new worker
    kill("-KILL", &workers[0]);
    let _ = coord.kill();
    let _ = coord.wait();
    let t1 = Instant::now();
    let left = loop {
        let left: Vec<_> = procs_with(&needle)
            .into_iter()
            .filter(|(p, _)| orphans.contains(p))
            .collect();
        if left.is_empty() || t1.elapsed() > Duration::from_secs(3) {
            break left;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    for (p, _) in &left {
        kill("-KILL", p);
    }
    assert!(
        left.is_empty(),
        "deck processes of the killed worker still run 3 s later: {left:?}"
    );
    assert!(
        !entries(&cache.join("runs")).is_empty(),
        "the killed worker left no run dir (the second half would test nothing)"
    );
    // the next worker on this cache removes the dead worker's run dirs at start
    let quick = dir.path().join("quick.net");
    std::fs::write(&quick, "* quick\nV1 a 0 1\nR1 a 0 1k\n.op\n.end\n").unwrap();
    let o = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&quick)
        .args(["--hosts", &host])
        .output_timeout()
        .expect("second batch");
    assert!(
        o.status.success(),
        "second batch: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    let runs = entries(&cache.join("runs"));
    assert!(
        runs.is_empty(),
        "run dirs left after the next worker: {runs:?}"
    );
    let pids = entries(&cache.join("pids"));
    assert!(pids.is_empty(), "pid lock files left: {pids:?}");
}

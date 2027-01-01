//! Worker processes for a batch of decks (`fastspice -b a.net b.net ... --jobs N|auto|max`)
//!
//! Each deck runs in its own process (this executable with the hidden `--jobs-worker` flag and
//! the batch's options): the run is the serial run of that deck, so its outputs are those of
//! `--jobs 1` by construction. Processes instead of threads because N threads in one process
//! ran 5-25 % slower than N processes on an M4 Pro (cause open).
//!
//! The parent schedules; it never simulates. Its rules:
//! - at most `workers` children on a CPU (parsing or simulating); a child waiting for admission
//!   gives its CPU slot back, and at most `2 * workers` children are alive;
//! - admission: after loading, a child asks for its deck's working-memory estimate
//!   (`fs-admit <bytes>` on its stdout, the same estimate as a thread of the batch would lease)
//!   and simulates once the parent answers `go`. The parent admits when the bytes fit next to
//!   the children admitted before, or when no child holds any ([`par::MemBudget`]'s rule: the
//!   budget limits parallelism, it never refuses a deck). A child whose program grew asks
//!   again with the larger estimate (its old bytes are released first, no hold-and-wait);
//! - heavy decks (estimate >= [`HEAVY_BYTES`]: memory-bandwidth bound, e.g. BSIM3 SRAM) are
//!   capped at `heavy_cap` at a time; the other slots run the small decks (M4 Pro: the big BSIM
//!   decks gained 2.6x at 6 and only 2.9x at 8 processes while each run took 2.3-2.7x longer);
//! - waiting children are admitted in deck order; a later one passes an earlier one only when
//!   the earlier cannot be admitted (so small decks fill what a heavy or large deck cannot use).
//!
//! Every deck runs; its stderr is printed in deck order once it finished (the same bytes as
//! in the serial batch); the exit code is the first failing deck's (in deck order). A child
//! that dies without an exit code (a signal) fails its deck with exit code 70 and a message.
//!
//! [`par::MemBudget`]: crate::par::MemBudget

use std::collections::BTreeSet;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::time::Instant;

/// The hidden flag that makes `fastspice` a worker of a batch (one deck, admission over
/// stdin/stdout).
pub const WORKER_FLAG: &str = "--jobs-worker";

/// Working-memory estimate (`engine::work_bytes`) from which a deck counts as heavy. The
/// estimate is ~2.3x the measured working set (calibration, engine.rs): sram_bsim3
/// ~139 MiB estimated (59 MiB measured), ro_bsim3_x10 ~57 MiB (17 MiB), small decks ~16 MiB.
pub const HEAVY_BYTES: u64 = 64 << 20;

/// The `--jobs` value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobsSpec {
    /// Exactly N (threads for the `.step` points of one deck, processes for several decks).
    N(usize),
    /// The latency profile of this machine ([`profile`]).
    Auto,
    /// Every CPU the process may use (E cores, SMT siblings): most throughput, each deck slower.
    Max,
}

impl JobsSpec {
    pub fn parse(v: &str, max: usize) -> Option<JobsSpec> {
        match v {
            "auto" => Some(JobsSpec::Auto),
            "max" => Some(JobsSpec::Max),
            _ => match v.parse::<usize>() {
                Ok(n) if (1..=max).contains(&n) => Some(JobsSpec::N(n)),
                _ => None,
            },
        }
    }
}

/// CPU topology as far as the profile needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Topo {
    /// Logical CPUs this process may use.
    pub logical: usize,
    /// Physical cores among them (SMT siblings counted once).
    pub physical: usize,
    /// Cores of a hybrid Apple CPU without its efficiency cores, else `physical`.
    pub perf: usize,
    /// Last-level-cache domains among the usable CPUs (1 when unknown).
    pub llc_domains: usize,
    /// Where the numbers came from (for `--jobs-report`).
    pub source: &'static str,
}

/// Workers and heavy-deck cap chosen for a `--jobs` value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    pub workers: usize,
    pub heavy_cap: usize,
    pub topo: Option<Topo>,
}

/// The profile for `spec`:
/// - `auto`: one worker per performance core (Apple M: all but the E cores; these add on an M4
///   Pro +15 % small / +3-4 % big-deck throughput at +28-40 % per-deck latency, on an M6
///   +44-47 % at +36-39 %, so only in `max`), one per physical core elsewhere (SMT siblings:
///   +14-32 % throughput, each run 1.6-1.8x slower); heavy decks at most 3/4 of the workers;
/// - `max`: every usable logical CPU, heavy decks capped as in `auto`;
/// - `N`: N workers, no heavy cap (an explicit N overrides the profile).
pub fn profile(spec: JobsSpec) -> Profile {
    match spec {
        JobsSpec::N(n) => Profile {
            workers: n,
            heavy_cap: n,
            topo: None,
        },
        JobsSpec::Auto | JobsSpec::Max => profile_for(spec, detect()),
    }
}

/// [`profile`] for a known topology.
pub fn profile_for(spec: JobsSpec, t: Topo) -> Profile {
    let auto = t.perf.max(1);
    let workers = match spec {
        JobsSpec::N(n) => n,
        JobsSpec::Auto => auto,
        JobsSpec::Max => t.logical.max(auto),
    };
    let heavy_cap = if matches!(spec, JobsSpec::N(_)) {
        workers
    } else {
        (auto * 3 / 4).max(1)
    };
    Profile {
        workers,
        heavy_cap,
        topo: Some(t),
    }
}

/// Environment variables that bound the CPUs of the allocation this process runs in (a batch
/// scheduler's slot count): `FASTSPICE_CPUS` (fastspice's own), `FSQ_SLOTS` (a job
/// queue's). The smallest positive whole value wins; other values are ignored.
pub const CPU_LIMIT_VARS: [&str; 2] = ["FASTSPICE_CPUS", "FSQ_SLOTS"];

/// The allocation bound from [`CPU_LIMIT_VARS`] (`get` reads one variable).
pub fn env_cpu_limit(get: impl Fn(&str) -> Option<String>) -> Option<(usize, &'static str)> {
    CPU_LIMIT_VARS
        .iter()
        .filter_map(|&k| {
            let n = get(k)?.trim().parse::<usize>().ok().filter(|&n| n > 0)?;
            Some((n, k))
        })
        .min_by_key(|&(n, _)| n)
}

/// `t` within an allocation of `n` CPUs: no count above `n` (one worker per allocated CPU at
/// most, whatever the machine has).
pub fn limit_topo(t: Topo, n: usize, source: &'static str) -> Topo {
    let n = n.max(1);
    if t.logical <= n {
        return t;
    }
    Topo {
        logical: n,
        physical: t.physical.min(n),
        perf: t.perf.min(n),
        llc_domains: t.llc_domains.min(n),
        source,
    }
}

/// This machine's topology within the process's allocation: the CPUs it may use (Linux:
/// affinity mask and cgroup v2 quota of its own cgroup and every ancestor), bounded by
/// [`CPU_LIMIT_VARS`] (never fails: falls back to `available_parallelism`).
pub fn detect() -> Topo {
    let t = detect_machine();
    match env_cpu_limit(|k| std::env::var(k).ok()) {
        Some((n, k)) => limit_topo(t, n, k),
        None => t,
    }
}

fn detect_machine() -> Topo {
    let fallback = || {
        let n = std::thread::available_parallelism().map_or(1, |n| n.get());
        Topo {
            logical: n,
            physical: n,
            perf: n,
            llc_domains: 1,
            source: "available_parallelism",
        }
    };
    #[cfg(target_os = "macos")]
    if let Some(t) = detect_macos() {
        return t;
    }
    #[cfg(target_os = "linux")]
    if let Some(t) = detect_linux() {
        return t;
    }
    fallback()
}

#[cfg(target_os = "macos")]
fn detect_macos() -> Option<Topo> {
    let out = Command::new("/usr/sbin/sysctl")
        .arg("hw")
        .stderr(Stdio::null())
        .output()
        .ok()?;
    macos_topo(&String::from_utf8_lossy(&out.stdout))
}

/// The topology in the text of `sysctl hw` (`key: value` lines). An Apple chip has two or three
/// groups of cores (`hw.perflevelN`, fastest first) with Apple's names: every group but
/// "Efficiency" counts as performance cores (M4 Pro: Performance 8, Efficiency 4; M6: Super 2,
/// Performance 4, Efficiency 6). Without names only the first group counts; an Intel Mac has no
/// groups.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn macos_topo(text: &str) -> Option<Topo> {
    let get = |k: &str| {
        let mut l = text.lines().filter_map(|l| l.split_once(':'));
        l.find(|(a, _)| a.trim() == k).map(|(_, v)| v.trim())
    };
    let num = |k: &str| get(k)?.parse::<usize>().ok().filter(|&v| v > 0);
    let logical = num("hw.logicalcpu")?;
    let physical = num("hw.physicalcpu").unwrap_or(logical);
    let levels = num("hw.nperflevels").filter(|&n| n > 1).unwrap_or(0);
    let name = |l: usize| get(&format!("hw.perflevel{l}.name"));
    let named = (0..levels).any(|l| name(l).is_some());
    let perf = (0..levels)
        .filter(|&l| name(l).map_or(l == 0 && !named, |n| n != "Efficiency"))
        .filter_map(|l| num(&format!("hw.perflevel{l}.physicalcpu")))
        .sum::<usize>();
    let hybrid = perf > 0;
    Some(Topo {
        logical,
        physical,
        perf: if hybrid { perf } else { physical }.min(physical),
        llc_domains: 1,
        source: if hybrid {
            "sysctl perflevels"
        } else {
            "sysctl"
        },
    })
}

/// A Linux CPU list (`0-3,8,10-11`).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_cpu_list(s: &str) -> Option<BTreeSet<usize>> {
    let mut set = BTreeSet::new();
    for part in s.trim().split(',').filter(|p| !p.is_empty()) {
        match part.split_once('-') {
            Some((a, b)) => {
                let (a, b) = (a.trim().parse().ok()?, b.trim().parse::<usize>().ok()?);
                if b < a || b - a > 1 << 16 {
                    return None;
                }
                set.extend(a..=b);
            }
            None => {
                set.insert(part.trim().parse().ok()?);
            }
        }
    }
    (!set.is_empty()).then_some(set)
}

#[cfg(target_os = "linux")]
fn detect_linux() -> Option<Topo> {
    let read = |p: &str| std::fs::read_to_string(p).ok();
    let status = read("/proc/self/status")?;
    let allowed = status
        .lines()
        .find_map(|l| l.strip_prefix("Cpus_allowed_list:"))
        .and_then(parse_cpu_list)?;
    let mut cores = BTreeSet::new();
    let mut llcs = BTreeSet::new();
    for &c in &allowed {
        let base = format!("/sys/devices/system/cpu/cpu{c}");
        let sib = read(&format!("{base}/topology/core_cpus_list"))
            .or_else(|| read(&format!("{base}/topology/thread_siblings_list")))
            .and_then(|s| parse_cpu_list(&s))
            .map_or(c, |s| s.first().copied().unwrap_or(c));
        cores.insert(sib);
        if let Some(l) = read(&format!("{base}/cache/index3/shared_cpu_list"))
            .and_then(|s| parse_cpu_list(&s))
            .and_then(|s| s.first().copied())
        {
            llcs.insert(l);
        }
    }
    let mut logical = allowed.len();
    let mut physical = cores.len();
    // a cgroup v2 CPU quota (`cpu.max`: `<quota> <period>` or `max <period>`) bounds both: the
    // smallest one of the process's own cgroup and its ancestors (a systemd scope or a
    // container below a limited slice)
    let cg = read("/proc/self/cgroup").and_then(|s| {
        s.lines()
            .find_map(|l| l.strip_prefix("0::").map(|p| p.trim().to_string()))
    });
    if let Some(q) = cgroup_quota(cg.as_deref().unwrap_or("/"), |p| {
        read(&format!("/sys/fs/cgroup{p}/cpu.max"))
    }) {
        logical = logical.min(q.max(1));
        physical = physical.min(q.max(1));
    }
    Some(Topo {
        logical,
        physical,
        perf: physical,
        llc_domains: llcs.len().max(1),
        source: "sysfs",
    })
}

/// The smallest cgroup v2 CPU quota (whole CPUs, rounded up) of cgroup `path` and its
/// ancestors; `read` gives a cgroup's `cpu.max` (`path` relative to the cgroup root, `""` for
/// the root).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn cgroup_quota(path: &str, read: impl Fn(&str) -> Option<String>) -> Option<usize> {
    let quota = |s: String| {
        let mut it = s.split_whitespace();
        let q = it.next()?.parse::<u64>().ok()?;
        let p = it.next()?.parse::<u64>().ok()?;
        (q > 0 && p > 0).then(|| usize::try_from(q.div_ceil(p)).unwrap_or(usize::MAX))
    };
    let mut p = path.trim_end_matches('/').to_string();
    let mut best: Option<usize> = None;
    loop {
        if let Some(q) = read(&p).and_then(quota) {
            best = Some(best.map_or(q, |b| b.min(q)));
        }
        match p.rfind('/') {
            Some(i) => p.truncate(i),
            None => break,
        }
    }
    best
}

/// A worker's view of its parent: ask for admission of `bytes` and wait for the answer. A
/// parent that went away ends the worker (nobody would read its outputs' report).
pub fn worker_admit(bytes: u64) {
    let mut out = std::io::stdout().lock();
    if writeln!(out, "fs-admit {bytes}")
        .and_then(|()| out.flush())
        .is_err()
    {
        std::process::exit(70);
    }
    drop(out);
    let mut line = String::new();
    match std::io::stdin().lock().read_line(&mut line) {
        Ok(n) if n > 0 && line.trim() == "go" => {}
        _ => std::process::exit(70),
    }
}

/// A batch for [`run`].
#[derive(Debug)]
pub struct Batch<'a> {
    pub decks: &'a [PathBuf],
    /// The batch's options for the workers (no decks, no `--jobs`/`--jobs-mem`).
    pub args: &'a [String],
    pub profile: &'a Profile,
    /// `--jobs-mem` in bytes.
    pub mem: u64,
    /// The worker executable (this one).
    pub exe: &'a Path,
    /// `--jobs-report FILE`: one JSON line per deck (times, estimate, exit code).
    pub report: Option<&'a Path>,
    /// The FRA raw names the batch found at its start (`Opts::fra_old`).
    pub fra_old: Option<&'a crate::fralist::FraListing>,
}

/// A finished worker: exit status, stderr, stray stdout lines.
type Finished = (std::io::Result<ExitStatus>, Vec<u8>, Vec<u8>);

enum Ev {
    Ask(usize, u64),
    Done(usize, std::io::Result<ExitStatus>, Vec<u8>, Vec<u8>),
}

#[derive(Debug, PartialEq)]
enum State {
    Loading,
    Waiting(u64),
    Running,
}

struct Live {
    stdin: Option<ChildStdin>,
    state: State,
    held: u64,
    heavy: bool,
    on_cpu: bool,
}

#[derive(Default, Clone)]
struct Times {
    spawn: f64,
    admit: Option<f64>,
    end: f64,
    bytes: u64,
    heavy: bool,
}

/// Run the batch on worker processes; the exit code of the batch. `Err` only when not a single
/// worker could be started (the caller then runs the batch in-process).
pub fn run(b: &Batch<'_>) -> Result<i32, std::io::Error> {
    let n = b.decks.len();
    let workers = b.profile.workers.max(1);
    let heavy_cap = b.profile.heavy_cap.clamp(1, workers);
    let t0 = Instant::now();
    let (tx, rx) = mpsc::channel::<Ev>();
    let mut live: Vec<Option<Live>> = (0..n).map(|_| None).collect();
    let mut done: Vec<Option<Finished>> = (0..n).map(|_| None).collect();
    let mut times = vec![Times::default(); n];
    let (mut next, mut alive, mut on_cpu, mut heavy_used, mut mem_used) = (0, 0, 0, 0, 0u64);
    let mut at = 0;
    let mut code = 0;
    let mut report = b
        .report
        .and_then(|p| std::fs::File::create(p).ok().map(std::io::BufWriter::new));
    if let Some(r) = report.as_mut() {
        let t = b.profile.topo.as_ref();
        let _ = writeln!(
            r,
            "{{\"workers\":{workers},\"heavy_cap\":{heavy_cap},\"heavy_bytes\":{HEAVY_BYTES},\
             \"mem\":{},\"logical\":{},\"physical\":{},\"perf\":{},\"llc_domains\":{},\
             \"source\":\"{}\"}}",
            b.mem,
            t.map_or(0, |t| t.logical),
            t.map_or(0, |t| t.physical),
            t.map_or(0, |t| t.perf),
            t.map_or(0, |t| t.llc_domains),
            t.map_or("--jobs N", |t| t.source),
        );
    }
    loop {
        // admit waiting children in deck order (a later one passes only an earlier one that
        // cannot be admitted)
        for i in at..n {
            let Some(l) = live[i].as_mut() else { continue };
            let State::Waiting(bytes) = l.state else {
                continue;
            };
            let heavy = bytes >= HEAVY_BYTES && heavy_cap < workers;
            let fits = mem_used == 0 || mem_used.saturating_add(bytes) <= b.mem;
            let heavy_ok = !heavy || l.heavy || heavy_used < heavy_cap;
            let cpu_ok = l.on_cpu || on_cpu < workers;
            if !(fits && heavy_ok && cpu_ok) {
                continue;
            }
            if !l.on_cpu {
                l.on_cpu = true;
                on_cpu += 1;
            }
            if heavy && !l.heavy {
                l.heavy = true;
                heavy_used += 1;
            }
            mem_used = mem_used.saturating_add(bytes);
            l.held = bytes;
            l.state = State::Running;
            times[i].admit.get_or_insert(t0.elapsed().as_secs_f64());
            times[i].bytes = times[i].bytes.max(bytes);
            times[i].heavy |= l.heavy;
            // a child that died meanwhile reports through its Done event
            if let Some(s) = l.stdin.as_mut() {
                let _ = s.write_all(b"go\n").and_then(|()| s.flush());
            }
        }
        // start children while CPU slots are free
        while next < n && on_cpu < workers && alive < 2 * workers {
            let i = next;
            match spawn(b, i, &tx) {
                Ok(stdin) => {
                    live[i] = Some(Live {
                        stdin: Some(stdin),
                        state: State::Loading,
                        held: 0,
                        heavy: false,
                        on_cpu: true,
                    });
                    times[i].spawn = t0.elapsed().as_secs_f64();
                    next += 1;
                    alive += 1;
                    on_cpu += 1;
                }
                Err(e) if alive == 0 => {
                    if i == 0 {
                        return Err(e);
                    }
                    // nothing alive to wait for: the deck fails (loud, exit code 4)
                    let msg = format!(
                        "fastspice: {}: cannot start a worker process: {e}\n",
                        b.decks[i].display()
                    );
                    done[i] = Some((Ok(exit_code_status(4)), msg.into_bytes(), vec![]));
                    next += 1;
                }
                // retried when a child ends
                Err(_) => break,
            }
        }
        // consume finished decks in deck order
        while let Some((st, err, out)) = done.get_mut(at).and_then(Option::take) {
            let mut e = std::io::stderr().lock();
            let _ = e.write_all(&err);
            if !out.is_empty() {
                let _ = std::io::stdout().lock().write_all(&out);
            }
            let c = match &st {
                Ok(s) if s.success() => 0,
                Ok(s) => match s.code() {
                    Some(c) => c,
                    None => {
                        let _ = writeln!(
                            e,
                            "fastspice: {}: internal error (please report with the deck): \
                             worker process ended without an exit code ({s})",
                            b.decks[at].display()
                        );
                        70
                    }
                },
                Err(x) => {
                    let _ = writeln!(
                        e,
                        "fastspice: {}: internal error (please report with the deck): \
                         lost the worker process: {x}",
                        b.decks[at].display()
                    );
                    70
                }
            };
            if code == 0 {
                code = c;
            }
            if let Some(r) = report.as_mut() {
                let t = &times[at];
                let _ = writeln!(
                    r,
                    "{{\"i\":{at},\"deck\":{:?},\"spawn\":{:.6},\"admit\":{},\"end\":{:.6},\
                     \"bytes\":{},\"heavy\":{},\"code\":{c}}}",
                    b.decks[at].display().to_string(),
                    t.spawn,
                    t.admit.map_or("null".into(), |a| format!("{a:.6}")),
                    t.end,
                    t.bytes,
                    t.heavy,
                );
            }
            at += 1;
        }
        if at >= n {
            break;
        }
        if alive == 0 && next >= n {
            // every deck was consumed or failed to start; nothing left to wait for
            break;
        }
        let Ok(ev) = rx.recv() else { break };
        match ev {
            Ev::Ask(i, bytes) => {
                if let Some(l) = live[i].as_mut() {
                    // a new estimate replaces the held one (released first: no hold-and-wait);
                    // a waiting child gives its CPU slot back
                    mem_used = mem_used.saturating_sub(l.held);
                    l.held = 0;
                    l.state = State::Waiting(bytes);
                    if l.on_cpu {
                        l.on_cpu = false;
                        on_cpu -= 1;
                    }
                }
            }
            Ev::Done(i, st, err, out) => {
                if let Some(l) = live[i].take() {
                    mem_used = mem_used.saturating_sub(l.held);
                    if l.heavy {
                        heavy_used -= 1;
                    }
                    if l.on_cpu {
                        on_cpu -= 1;
                    }
                    alive -= 1;
                }
                times[i].end = t0.elapsed().as_secs_f64();
                done[i] = Some((st, err, out));
            }
        }
    }
    Ok(code)
}

#[cfg(unix)]
fn exit_code_status(c: i32) -> ExitStatus {
    use std::os::unix::process::ExitStatusExt;
    ExitStatus::from_raw(c << 8)
}

#[cfg(windows)]
fn exit_code_status(c: i32) -> ExitStatus {
    use std::os::windows::process::ExitStatusExt;
    ExitStatus::from_raw(c as u32)
}

#[cfg(not(any(unix, windows)))]
fn exit_code_status(_: i32) -> ExitStatus {
    unreachable!("worker processes need std::process")
}

/// Start the worker of deck `i`; a thread per child forwards its admission requests and, once
/// its stdout closed, its stderr and exit status.
fn spawn(b: &Batch<'_>, i: usize, tx: &mpsc::Sender<Ev>) -> std::io::Result<ChildStdin> {
    let mut cmd = Command::new(b.exe);
    cmd.args(b.args).arg(WORKER_FLAG);
    if let Some(v) = b.fra_old.and_then(|l| l.to_arg(&b.decks[i])) {
        cmd.arg(crate::fralist::FRA_OLD_FLAG).arg(v);
    }
    let mut child = cmd
        .arg(&b.decks[i])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let (Some(stdin), Some(stdout), Some(mut stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(std::io::Error::other("worker pipes missing"));
    };
    let tx = tx.clone();
    let reader = std::thread::Builder::new()
        .name(format!("fastspice-worker-{i}"))
        .spawn(move || {
            let err_thread = std::thread::spawn(move || {
                let mut v = Vec::new();
                let _ = stderr.read_to_end(&mut v);
                v
            });
            let mut stray = Vec::new();
            let mut r = BufReader::new(stdout);
            let mut line = String::new();
            loop {
                line.clear();
                match r.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
                match line
                    .strip_prefix("fs-admit ")
                    .and_then(|v| v.trim().parse::<u64>().ok())
                {
                    Some(bytes) => {
                        let _ = tx.send(Ev::Ask(i, bytes));
                    }
                    None => stray.extend_from_slice(line.as_bytes()),
                }
            }
            let err = err_thread.join().unwrap_or_default();
            let st = child.wait();
            let _ = tx.send(Ev::Done(i, st, err, stray));
        });
    match reader {
        Ok(_) => Ok(stdin),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn topo(logical: usize, physical: usize, perf: usize) -> Topo {
        Topo {
            logical,
            physical,
            perf,
            llc_domains: 1,
            source: "test",
        }
    }

    #[test]
    fn profiles() {
        // M4 Pro 8P + 4E
        let m4 = topo(12, 12, 8);
        let a = profile_for(JobsSpec::Auto, m4.clone());
        assert_eq!((a.workers, a.heavy_cap), (8, 6));
        let m = profile_for(JobsSpec::Max, m4.clone());
        assert_eq!((m.workers, m.heavy_cap), (12, 6));
        let n = profile_for(JobsSpec::N(3), m4);
        assert_eq!((n.workers, n.heavy_cap), (3, 3));
        // x86 with SMT: 16 cores, 32 threads
        let x = topo(32, 16, 16);
        assert_eq!(profile_for(JobsSpec::Auto, x.clone()).workers, 16);
        assert_eq!(profile_for(JobsSpec::Max, x).workers, 32);
        // one core
        let one = profile_for(JobsSpec::Auto, topo(1, 1, 1));
        assert_eq!((one.workers, one.heavy_cap), (1, 1));
        // the machine running the test: at least one worker
        assert!(profile(JobsSpec::Auto).workers >= 1);
    }

    #[test]
    fn macos_core_groups() {
        // (logical, physical, perf, workers of auto, heavy decks at once)
        let t = |text: &str| {
            let t = macos_topo(text).unwrap();
            let p = profile_for(JobsSpec::Auto, t.clone());
            (t.logical, t.physical, t.perf, p.workers, p.heavy_cap)
        };
        let m4_pro = "hw.perflevel0.physicalcpu: 8\nhw.perflevel0.name: Performance\n\
                      hw.perflevel1.physicalcpu: 4\nhw.perflevel1.name: Efficiency\n\
                      hw.physicalcpu: 12\nhw.logicalcpu: 12\nhw.nperflevels: 2\n";
        assert_eq!(t(m4_pro), (12, 12, 8, 8, 6));
        let m6 = "hw.perflevel0.physicalcpu: 2\nhw.perflevel0.name: Super\n\
                  hw.perflevel1.physicalcpu: 4\nhw.perflevel1.name: Performance\n\
                  hw.perflevel2.physicalcpu: 6\nhw.perflevel2.name: Efficiency\n\
                  hw.physicalcpu: 12\nhw.logicalcpu: 12\nhw.nperflevels: 3\n";
        assert_eq!(t(m6), (12, 12, 6, 6, 4));
        // no efficiency cores: all count
        let all = "hw.physicalcpu: 18\nhw.logicalcpu: 18\nhw.nperflevels: 2\n\
                   hw.perflevel0.physicalcpu: 6\nhw.perflevel0.name: Super\n\
                   hw.perflevel1.physicalcpu: 12\nhw.perflevel1.name: Performance\n";
        assert_eq!(t(all), (18, 18, 18, 18, 13));
        // Intel: no groups, two threads per core
        let intel = "hw.physicalcpu: 8\nhw.logicalcpu: 16\n";
        assert_eq!(t(intel), (16, 8, 8, 8, 6));
        // groups without names: the first one
        let lines = m4_pro.lines().filter(|l| !l.contains("name"));
        let unnamed = lines.collect::<Vec<_>>().join("\n");
        assert_eq!(t(&unnamed), (12, 12, 8, 8, 6));
        // nothing left: all physical cores
        assert_eq!(t(&m4_pro.replace("Performance", "Efficiency")).2, 12);
        assert_eq!(macos_topo("hw.model: x\n"), None);
    }

    #[test]
    fn jobs_values() {
        assert_eq!(JobsSpec::parse("auto", 8), Some(JobsSpec::Auto));
        assert_eq!(JobsSpec::parse("max", 8), Some(JobsSpec::Max));
        assert_eq!(JobsSpec::parse("8", 8), Some(JobsSpec::N(8)));
        for bad in ["0", "9", "two", "", "-1", "Auto"] {
            assert_eq!(JobsSpec::parse(bad, 8), None, "{bad}");
        }
    }

    #[test]
    fn allocation_limits() {
        // 48 cores, an 8-slot batch job
        let env = |k: &str| (k == "FSQ_SLOTS").then(|| "8".to_string());
        assert_eq!(env_cpu_limit(env), Some((8, "FSQ_SLOTS")));
        let t = limit_topo(topo(96, 48, 48), 8, "FSQ_SLOTS");
        assert_eq!((t.logical, t.physical, t.perf), (8, 8, 8));
        assert_eq!(profile_for(JobsSpec::Auto, t.clone()).workers, 8);
        assert_eq!(profile_for(JobsSpec::Max, t).workers, 8);
        // M4 Pro in a 6-slot allocation: 6 P cores at most; a larger allocation changes nothing
        let t = limit_topo(topo(12, 12, 8), 6, "FSQ_SLOTS");
        assert_eq!((t.logical, t.perf), (6, 6));
        assert_eq!(limit_topo(topo(12, 12, 8), 12, "x"), topo(12, 12, 8));
        // the smallest valid value wins; junk, 0 and unset are ignored
        let env = |k: &str| match k {
            "FASTSPICE_CPUS" => Some("4".to_string()),
            _ => Some("8".to_string()),
        };
        assert_eq!(env_cpu_limit(env), Some((4, "FASTSPICE_CPUS")));
        for junk in ["0", "-2", "x", ""] {
            assert_eq!(env_cpu_limit(|_| Some(junk.to_string())), None, "{junk}");
        }
        assert_eq!(env_cpu_limit(|_| None), None);
    }

    #[test]
    fn cgroup_quotas() {
        // a 16-CPU systemd scope below an unlimited slice; the root has no cpu.max
        let read = |p: &str| match p {
            "/batch.slice/run-x.scope" => Some("1600000 100000\n".to_string()),
            "/batch.slice" => Some("max 100000\n".to_string()),
            _ => None,
        };
        assert_eq!(cgroup_quota("/batch.slice/run-x.scope", read), Some(16));
        // the smaller ancestor wins; 2.5 CPUs round up
        let read = |p: &str| match p {
            "/a/b" => Some("800000 100000".to_string()),
            "/a" => Some("250000 100000".to_string()),
            _ => None,
        };
        assert_eq!(cgroup_quota("/a/b/", read), Some(3));
        // a container's own root (cgroup namespace)
        let read = |p: &str| p.is_empty().then(|| "400000 100000".to_string());
        assert_eq!(cgroup_quota("/", read), Some(4));
        assert_eq!(cgroup_quota("/x", |_| None), None);
    }

    #[test]
    fn cpu_lists() {
        let s = |v: &[usize]| v.iter().copied().collect::<BTreeSet<_>>();
        assert_eq!(
            parse_cpu_list("0-3,8,10-11\n"),
            Some(s(&[0, 1, 2, 3, 8, 10, 11]))
        );
        assert_eq!(parse_cpu_list("5"), Some(s(&[5])));
        for bad in ["", "3-1", "a", "1-"] {
            assert_eq!(parse_cpu_list(bad), None, "{bad}");
        }
    }
}

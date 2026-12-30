//! `fastspice worker`: a worker host of a multi-machine batch.
//!
//! The coordinator (fs-cli `dist`) starts `fastspice worker` on each host (over ssh, or as a
//! local process) and speaks the framed protocol of [`crate::wire`] on its stdin/stdout; the
//! worker's stdout carries protocol frames only. The worker never simulates in its own process:
//! each `RUN` (a [`Bundle`]) becomes a deck process (this executable with the batch's options,
//! [`pool::WORKER_FLAG`] and [`bundle::RUN_FLAG`]) that replays the coordinator's file table
//! from the blob cache, so its stderr and outputs are the bytes of a local run.
//!
//! Frames (coordinator -> worker / worker -> coordinator):
//! - `HELLO {proto}` -> `R_HELLO {proto, version, spec, source hash, arch-os, slots, mem, cache}`;
//! - `PROBE` -> `R_PROBED {seconds}`: a built-in deck through the same deck-process path, once
//!   per slot at the same time, the mean seconds (one slot's speed on the loaded host, for the
//!   coordinator's scheduling);
//! - `BLOB` (bulk: meta = sha256, tail = content) stores a blob (verified while streaming,
//!   temporary file + rename, so concurrent workers on one cache never see a partial blob); a
//!   hash mismatch answers `R_FAIL {message}`;
//! - `RUN {unit, bundle}`: blobs missing -> `R_MISSING {unit, shas}` (the coordinator sends them
//!   and repeats the `RUN`); else the deck runs, then `R_DONE {unit, kind, code, stderr, stdout,
//!   note, wall, nfiles}` and `nfiles` x `R_FILE` (bulk: meta = unit + extension, tail = the
//!   file) under one lock of stdout. `kind` 0: exit `code`; 1: no exit code (`note` says why);
//!   2: host failure (the coordinator runs the deck elsewhere);
//! - `CANCEL {unit}` kills that deck process (`Child::kill`: TerminateProcess on Windows, no
//!   signals needed); no reply;
//! - `BYE` or the end of stdin (the coordinator or its ssh went away) kills every deck process,
//!   removes this worker's run directories and ends.
//!
//! Admission: at most `slots` deck processes on a CPU; a deck process asks for its memory
//! estimate (`fs-admit <bytes>`, [`pool::worker_admit`]) and runs once it fits next to the
//! admitted ones (or none holds any), heavy decks capped as in [`pool`]; a waiting process gives
//! its CPU slot back and at most `2 * slots` are alive (the rules of [`pool::run`]). When other
//! batches use this machine and cache, the memory is shared, and `R_PROBED`, `R_DONE` and `R_PONG`
//! end with the runs this one may have now ([`crate::share`]); the coordinator sends that many.
//!
//! Cache layout (default [`default_cache`]): `blobs/<hex[..2]>/<hex>`, `runs/<pid>-<unit>/`
//! (a deck process's output directory and `run.spec`; at start, those of workers that ended
//! (their `pids/<pid>.lock` is free) and those older than a day are removed), `pids/<pid>.lock`
//! (locked while that worker serves), `kept/` (`.raw` files of `--remote-raw keep`). Blobs no `RUN` used for
//! [`BLOB_MAX_AGE`] are removed at start (a `RUN` marks its blobs by mtime). Plain files and
//! renames only: no links,
//! no shell, the same on Windows.

use std::collections::{HashMap, HashSet};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::bundle::{self, Bundle, RawMode};
use crate::pool;
use crate::share::Share;
use crate::wire::{self, Dec, Enc};

/// A worker host's configuration (`fastspice worker [--cache DIR] [--jobs N] [--jobs-mem MIB]`).
#[derive(Debug, Clone)]
pub struct WorkerConfig {
    pub cache: PathBuf,
    pub slots: usize,
    pub heavy_cap: usize,
    /// Working-memory budget in bytes.
    pub mem: u64,
    /// The deck-process executable (this one).
    pub exe: PathBuf,
    /// The blob cache cap in bytes (`--cache-max GIB`, default [`DEFAULT_CACHE_MAX`]).
    pub cache_max: u64,
    /// The scheduling class of the worker and its deck processes (`--qos`, [`crate::qos`]).
    pub qos: crate::qos::Class,
}

impl WorkerConfig {
    /// The command of a worker process with these settings; a number of runs that was asked for
    /// holds for all such processes together, as the memory does ([`crate::share`]).
    pub fn command(&self) -> Command {
        use pool::JobsSpec::{Auto, Max};
        let mut c = Command::new(&self.exe);
        let same = [(Auto, "auto"), (Max, "max")].into_iter().find(|&(s, _)| {
            let p = pool::profile(s);
            (p.workers, p.heavy_cap) == (self.slots, self.heavy_cap)
        });
        let n = self.slots.to_string();
        let jobs = same.map_or(n.as_str(), |(_, name)| name);
        if same.is_none() {
            c.env(crate::share::MOST, &n);
        }
        c.arg("worker").arg("--cache").arg(&self.cache);
        c.args(["--jobs", jobs, "--qos", self.qos.name()]);
        c.args(["--jobs-mem", &(self.mem >> 20).max(1).to_string()]);
        let gib = self.cache_max as f64 / (1u64 << 30) as f64;
        c.args(["--cache-max", &gib.to_string()]);
        c
    }
}

/// The default cache directory: `%LOCALAPPDATA%\fastspice\cache` on Windows,
/// `~/Library/Caches/fastspice` on macOS, else `$XDG_CACHE_HOME/fastspice` or
/// `~/.cache/fastspice`.
pub fn default_cache() -> Option<PathBuf> {
    let env = |k: &str| {
        std::env::var_os(k)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    if cfg!(windows) {
        return env("LOCALAPPDATA").map(|d| d.join("fastspice").join("cache"));
    }
    if cfg!(target_os = "macos") {
        return env("HOME").map(|h| h.join("Library/Caches/fastspice"));
    }
    env("XDG_CACHE_HOME")
        .map(|d| d.join("fastspice"))
        .or_else(|| env("HOME").map(|h| h.join(".cache/fastspice")))
}

/// The cache path of a blob.
pub fn blob_path(cache: &Path, sha: &[u8; 32]) -> PathBuf {
    let h = wire::hex(sha);
    cache.join("blobs").join(&h[..2]).join(h)
}

/// The built-in speed-probe deck (nonlinear transient: a diode-RC ladder, ~0.1-0.5 s).
pub(crate) const PROBE_DECK: &str = "\
* fastspice worker speed probe
V1 in 0 SIN(0 2 10k)
R0 in n0 100
D0 n0 0 DP
.model DP D(Is=1e-14 Cjo=2p)
.subckt st a b
R1 a b 200
C1 b 0 1n
D1 b 0 DP
.ends
X1 n0 n1 st
X2 n1 n2 st
X3 n2 n3 st
X4 n3 n4 st
X5 n4 n5 st
X6 n5 n6 st
X7 n6 n7 st
X8 n7 n8 st
.tran 0 20m 0 100n
.end
";

#[derive(Default)]
struct Sched {
    on_cpu: usize,
    alive: usize,
    /// Decks among them whose estimate is not known yet.
    loading: usize,
    heavy_used: usize,
    mem_used: u64,
}

#[derive(Default)]
struct RunCtl {
    child: Option<Arc<Mutex<Child>>>,
    cancelled: bool,
    /// The input of a study's worker.
    lines: Option<ChildStdin>,
}

/// What starts a study's worker, next to its bundle: bytes of one run, its first lines.
type Talk = (u64, Vec<u8>);

struct Shared {
    cfg: WorkerConfig,
    share: Share,
    out: Mutex<Box<dyn Write + Send>>,
    sched: Mutex<Sched>,
    cv: Condvar,
    runs: Mutex<HashMap<u64, RunCtl>>,
    tmp_seq: AtomicU64,
    /// G4: the blobs eviction keeps.
    pinned: Mutex<Pins>,
    /// The blob cache's size in bytes as of the last scan plus the blobs stored since.
    cache_bytes: AtomicU64,
}

/// G4: the blobs of running units (with their count of units) and the blobs received for a
/// `RUN` that has not started yet.
#[derive(Default)]
struct Pins {
    running: HashMap<[u8; 32], usize>,
    received: HashSet<[u8; 32]>,
}

impl Pins {
    fn hex(&self) -> HashSet<String> {
        self.running
            .keys()
            .chain(&self.received)
            .map(|s| wire::hex(s))
            .collect()
    }
}

/// A deck process's admission state (as seen by its run thread).
struct Slot {
    on_cpu: bool,
    held: u64,
    heavy: bool,
    /// No estimate yet.
    loading: bool,
}

impl Shared {
    fn send(&self, kind: u8, payload: &[u8]) -> io::Result<()> {
        let mut o = self.out.lock().unwrap_or_else(|e| e.into_inner());
        wire::write_frame(&mut *o, kind, payload)?;
        o.flush()
    }

    fn start(&self) -> Slot {
        let mut s = self.sched.lock().unwrap_or_else(|e| e.into_inner());
        let n = self.cfg.slots.max(1);
        while !(s.on_cpu < n && s.alive < 2 * n) {
            s = self.cv.wait(s).unwrap_or_else(|e| e.into_inner());
        }
        s.on_cpu += 1;
        s.alive += 1;
        s.loading += 1;
        self.tell(&s);
        Slot {
            on_cpu: true,
            held: 0,
            heavy: false,
            loading: true,
        }
    }

    /// `fs-admit bytes`: the old estimate released first, the CPU slot given back while waiting.
    fn admit(&self, slot: &mut Slot, bytes: u64) {
        self.take(slot, bytes, true);
    }

    /// Room for `bytes`; without `wait` maybe not.
    fn take(&self, slot: &mut Slot, bytes: u64, wait: bool) -> bool {
        let mut s = self.sched.lock().unwrap_or_else(|e| e.into_inner());
        let n = self.cfg.slots.max(1);
        let cap = self.cfg.heavy_cap.clamp(1, n);
        s.mem_used = s.mem_used.saturating_sub(slot.held);
        slot.held = 0;
        if slot.on_cpu {
            slot.on_cpu = false;
            s.on_cpu -= 1;
        }
        self.cv.notify_all();
        let heavy = bytes >= pool::HEAVY_BYTES && cap < n;
        loop {
            let mem = self.share.memory(self.cfg.mem);
            let fits = s.mem_used == 0 || s.mem_used.saturating_add(bytes) <= mem;
            let heavy_ok = !heavy || slot.heavy || s.heavy_used < cap;
            if fits && heavy_ok && s.on_cpu < n {
                break;
            }
            if !wait {
                return false;
            }
            // not for ever: another batch may have ended
            let w = self.cv.wait_timeout(s, Duration::from_secs(1));
            s = w.unwrap_or_else(|e| e.into_inner()).0;
        }
        s.on_cpu += 1;
        slot.on_cpu = true;
        if heavy && !slot.heavy {
            slot.heavy = true;
            s.heavy_used += 1;
        }
        s.mem_used = s.mem_used.saturating_add(bytes);
        slot.held = bytes;
        s.loading -= usize::from(std::mem::take(&mut slot.loading));
        self.tell(&s);
        true
    }

    fn end(&self, slot: Slot) {
        let mut s = self.sched.lock().unwrap_or_else(|e| e.into_inner());
        s.mem_used = s.mem_used.saturating_sub(slot.held);
        if slot.on_cpu {
            s.on_cpu -= 1;
        }
        if slot.heavy {
            s.heavy_used -= 1;
        }
        s.alive -= 1;
        s.loading -= usize::from(slot.loading);
        self.tell(&s);
        self.cv.notify_all();
    }

    /// The runs and their memory for the other batches ([`crate::share`]).
    fn tell(&self, s: &Sched) {
        let unknown = s.loading as u64 * pool::HEAVY_BYTES;
        self.share.set(s.alive, s.mem_used.saturating_add(unknown));
    }

    fn pong(&self) -> io::Result<()> {
        let mut e = Enc::default();
        self.places(&mut e);
        self.send(wire::R_PONG, &e.0)
    }

    /// Appends the present places to an answer.
    fn places(&self, e: &mut Enc) {
        let (runs, others) = self.share.places();
        e.u32(runs as u32).u32(others as u32);
    }

    fn cancelled(&self, unit: u64) -> bool {
        let r = self.runs.lock().unwrap_or_else(|e| e.into_inner());
        r.get(&unit).is_none_or(|c| c.cancelled)
    }
}

/// How a deck process ended.
enum End {
    Code(i32),
    /// No exit code (killed): the reason.
    NoCode(String),
    /// The host's problem (could not prepare or start it): the reason.
    Host(String),
    /// No room for a study's worker now.
    Full,
}

/// What a deck process left behind.
struct Ran {
    end: End,
    stderr: Vec<u8>,
    stdout: Vec<u8>,
    wall: f64,
}

/// Run one deck process (`args`, the admission protocol answered) in `dir`; `unit` registers
/// the child for `CANCEL` (`None`: the probe). With `talk` it is a study's worker: its input
/// stays open for `LINE`, its lines are sent on.
fn run_child(
    sh: &Shared,
    args: &[String],
    dir: &Path,
    unit: Option<u64>,
    talk: Option<&Talk>,
) -> Ran {
    let t0 = Instant::now();
    let mut slot = sh.start();
    let fail = |sh: &Shared, slot, end: End| {
        sh.end(slot);
        Ran {
            end,
            stderr: vec![],
            stdout: vec![],
            wall: 0.0,
        }
    };
    if unit.is_some_and(|u| sh.cancelled(u)) {
        return fail(sh, slot, End::NoCode("cancelled".into()));
    }
    if talk.is_some_and(|t| !sh.take(&mut slot, t.0, false)) {
        return fail(sh, slot, End::Full);
    }
    let mut cmd = Command::new(&sh.cfg.exe);
    if sh.cfg.qos != crate::qos::Class::Default {
        cmd.env(crate::qos::ENV, sh.cfg.qos.name());
    }
    let child = cmd
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let mut child = match child {
        Ok(c) => c,
        Err(e) => {
            return fail(
                sh,
                slot,
                End::Host(format!("cannot start a deck process: {e}")),
            );
        }
    };
    let (Some(stdin), Some(stdout), Some(mut stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        let _ = child.kill();
        let _ = child.wait();
        return fail(sh, slot, End::Host("deck process pipes missing".into()));
    };
    let child = Arc::new(Mutex::new(child));
    let mut stdin = Some(stdin);
    if let Some(u) = unit {
        let mut r = sh.runs.lock().unwrap_or_else(|e| e.into_inner());
        match r.get_mut(&u) {
            Some(c) if !c.cancelled => {
                c.child = Some(child.clone());
                if let (Some(t), Some(mut i)) = (talk, stdin.take_if(|_| talk.is_some())) {
                    // one that ended already ends its stdout too
                    let _ = i.write_all(&t.1);
                    c.lines = Some(i);
                }
            }
            _ => {
                let _ = child.lock().unwrap_or_else(|e| e.into_inner()).kill();
            }
        }
    }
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
        if let (Some(u), Some(_)) = (unit, talk) {
            let mut e = Enc::default();
            sh.places(e.u64(u).str(&line));
            // the coordinator is gone: `serve` ends the child
            let _ = sh.send(wire::R_LINE, &e.0);
            continue;
        }
        match line
            .strip_prefix("fs-admit ")
            .and_then(|v| v.trim().parse::<u64>().ok())
        {
            Some(bytes) => {
                sh.admit(&mut slot, bytes);
                // the size of a deck is known: other batches may make a difference now
                if unit.is_some() && sh.share.places().1 > 0 {
                    let _ = sh.pong();
                }
                // a process that died meanwhile ends its stdout: the loop sees EOF
                let _ = (stdin.as_mut()).map(|i| i.write_all(b"go\n").and_then(|()| i.flush()));
            }
            None => stray.extend_from_slice(line.as_bytes()),
        }
    }
    // closes the pipe before the wait (WebAssembly has no processes: its type has no Drop)
    #[cfg_attr(target_family = "wasm", allow(clippy::drop_non_drop))]
    drop(stdin);
    let stderr = err_thread.join().unwrap_or_default();
    let st = child.lock().unwrap_or_else(|e| e.into_inner()).wait();
    sh.end(slot);
    let end = match st {
        Ok(s) => match s.code() {
            Some(c) => End::Code(c),
            None => End::NoCode(format!("deck process ended without an exit code ({s})")),
        },
        Err(e) => End::NoCode(format!("lost the deck process: {e}")),
    };
    Ran {
        end,
        stderr,
        stdout: stray,
        wall: t0.elapsed().as_secs_f64(),
    }
}

/// Serve the protocol on `input`/`output` until `BYE` or the end of `input`.
pub fn serve(
    input: impl Read,
    output: impl Write + Send + 'static,
    cfg: WorkerConfig,
) -> io::Result<()> {
    std::fs::create_dir_all(cfg.cache.join("blobs"))?;
    std::fs::create_dir_all(cfg.cache.join("runs"))?;
    std::fs::create_dir_all(cfg.cache.join("pids"))?;
    remove_dead_runs(&cfg.cache.join("runs"), &cfg.cache.join("pids"));
    let _alive = PidLock::hold(&cfg.cache.join("pids"));
    remove_stale(&cfg.cache.join("runs"), Duration::from_secs(24 * 3600));
    evict_blobs(&cfg.cache.join("blobs"), BLOB_MAX_AGE);
    let size = evict_to_cap(&cfg.cache.join("blobs"), cfg.cache_max, &HashSet::new());
    let sh = Arc::new(Shared {
        share: Share::join(Some(&cfg.cache), cfg.slots),
        cfg,
        out: Mutex::new(Box::new(output)),
        sched: Mutex::new(Sched::default()),
        cv: Condvar::new(),
        runs: Mutex::new(HashMap::new()),
        tmp_seq: AtomicU64::new(0),
        pinned: Mutex::new(Pins::default()),
        cache_bytes: AtomicU64::new(size),
    });
    let mut input = BufReader::with_capacity(1 << 16, input);
    let mut threads = Vec::new();
    let r = loop {
        let (kind, len) = match wire::read_head(&mut input) {
            Ok(Some(h)) => h,
            Ok(None) => break Ok(()),
            Err(e) => break Err(e),
        };
        let step = match kind {
            wire::BLOB => recv_blob(&sh, &mut input, len),
            wire::BYE => {
                let _ = wire::skip(&mut input, len);
                break Ok(());
            }
            _ => match wire::read_payload(&mut input, len) {
                Ok(p) => handle(&sh, kind, &p, &mut threads),
                Err(e) => Err(e),
            },
        };
        if let Err(e) = step {
            break Err(e);
        }
    };
    // the coordinator is gone or done: every deck process ends
    {
        let mut runs = sh.runs.lock().unwrap_or_else(|e| e.into_inner());
        for c in runs.values_mut() {
            c.cancelled = true;
            if let Some(ch) = &c.child {
                let _ = ch.lock().unwrap_or_else(|e| e.into_inner()).kill();
            }
        }
    }
    sh.cv.notify_all();
    for t in threads {
        let _ = t.join();
    }
    r
}

fn handle(
    sh: &Arc<Shared>,
    kind: u8,
    p: &[u8],
    threads: &mut Vec<std::thread::JoinHandle<()>>,
) -> io::Result<()> {
    let mut d = Dec(p);
    match kind {
        wire::HELLO => {
            let c = &sh.cfg;
            let mut e = Enc::default();
            e.str(wire::PROTO)
                .str(env!("CARGO_PKG_VERSION"))
                .str(fs_spec::SpecVersion::LATEST.name())
                .str(crate::SOURCE_HASH)
                .str(&format!(
                    "{}-{}",
                    std::env::consts::ARCH,
                    std::env::consts::OS
                ))
                .u32(c.slots as u32)
                .u64(c.mem)
                .str(&c.cache.to_string_lossy());
            sh.send(wire::R_HELLO, &e.0)
        }
        wire::PROBE => {
            let secs = probe(sh).unwrap_or(-1.0);
            let mut e = Enc::default();
            sh.places(e.f64(secs));
            sh.send(wire::R_PROBED, &e.0)
        }
        wire::CANCEL => {
            let unit = d.u64()?;
            let mut runs = sh.runs.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(c) = runs.get_mut(&unit) {
                c.cancelled = true;
                if let Some(ch) = &c.child {
                    let _ = ch.lock().unwrap_or_else(|e| e.into_inner()).kill();
                }
            }
            drop(runs);
            sh.cv.notify_all();
            Ok(())
        }
        wire::LINE => {
            let unit = d.u64()?;
            let mut runs = sh.runs.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(i) = runs.get_mut(&unit).and_then(|c| c.lines.as_mut()) {
                // one that ended says so with its `R_DONE`
                let _ = i.write_all(d.0);
            }
            Ok(())
        }
        wire::RUN | wire::TALK => {
            let unit = d.u64()?;
            let b = Bundle::decode(&mut d)?;
            let talk = match kind {
                wire::TALK => Some((d.u64()?, d.bytes()?)),
                _ => None,
            };
            let cache = &sh.cfg.cache;
            let missing: Vec<[u8; 32]> = b
                .blobs()
                .into_iter()
                .filter(|(s, n)| {
                    let p = blob_path(cache, s);
                    match std::fs::metadata(&p) {
                        Ok(m) if m.len() == *n => {
                            touch_blob(&p, &m);
                            false
                        }
                        _ => true,
                    }
                })
                .map(|(s, _)| s)
                .collect();
            if !missing.is_empty() {
                let mut e = Enc::default();
                e.u64(unit).u32(missing.len() as u32);
                for s in &missing {
                    e.sha(s);
                }
                return sh.send(wire::R_MISSING, &e.0);
            }
            {
                let mut p = sh.pinned.lock().unwrap_or_else(|e| e.into_inner());
                for (s, _) in b.blobs() {
                    p.received.remove(&s);
                    *p.running.entry(s).or_insert(0) += 1;
                }
            }
            (sh.runs.lock().unwrap_or_else(|e| e.into_inner())).insert(unit, RunCtl::default());
            let sh = sh.clone();
            threads.retain(|t| !t.is_finished());
            threads.push(std::thread::spawn(move || {
                if let Err(e) = run_unit(&sh, unit, &b, talk.as_ref()) {
                    // stdout is gone (the coordinator): nothing can be reported any more
                    eprintln!("fastspice worker: unit {unit}: {e}");
                    std::process::exit(bundle::HOST_FAIL);
                }
            }));
            Ok(())
        }
        wire::PING => {
            // also ends the claim of a batch that starts and gets no deck
            sh.tell(&sh.sched.lock().unwrap_or_else(|e| e.into_inner()));
            sh.pong()
        }
        k => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("unexpected frame kind {k}"),
        )),
    }
}

fn recv_blob(sh: &Shared, r: &mut impl Read, len: u64) -> io::Result<()> {
    let (meta, bulk) = wire::read_bulk_meta(r, len)?;
    let sha = Dec(&meta).sha()?;
    let dest = blob_path(&sh.cfg.cache, &sha);
    let dir = dest.parent().expect("blob dir");
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(
        ".tmp-{}-{}",
        std::process::id(),
        sh.tmp_seq.fetch_add(1, Ordering::Relaxed)
    ));
    let got = {
        let mut f = io::BufWriter::new(std::fs::File::create(&tmp)?);
        let got = wire::copy_hashed(r, &mut f, bulk)?;
        f.flush()?;
        got
    };
    if got != sha {
        let _ = std::fs::remove_file(&tmp);
        let mut e = Enc::default();
        e.str(&format!(
            "blob {} arrived with hash {}",
            wire::hex(&sha),
            wire::hex(&got)
        ));
        return sh.send(wire::R_FAIL, &e.0);
    }
    // another worker on this cache may have stored it meanwhile: same content either way
    if std::fs::rename(&tmp, &dest).is_err() {
        let _ = std::fs::remove_file(&tmp);
        if !dest.is_file() {
            return Err(io::Error::other(format!(
                "cannot store blob {}",
                dest.display()
            )));
        }
    }
    sh.pinned
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .received
        .insert(sha);
    // G4: over the cap, the oldest unpinned blobs go, down to 90 % of the cap (a full cache
    // is not rescanned for every blob)
    let cap = sh.cfg.cache_max;
    if sh.cache_bytes.fetch_add(bulk, Ordering::Relaxed) + bulk > cap {
        let keep = sh.pinned.lock().unwrap_or_else(|e| e.into_inner()).hex();
        let left = evict_to_cap(&sh.cfg.cache.join("blobs"), cap - cap / 10, &keep);
        sh.cache_bytes.store(left, Ordering::Relaxed);
    }
    Ok(())
}

fn run_unit(sh: &Shared, unit: u64, b: &Bundle, talk: Option<&Talk>) -> io::Result<()> {
    let dir = sh
        .cfg
        .cache
        .join("runs")
        .join(format!("{}-{unit}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let prepared = std::fs::create_dir_all(&dir).and_then(|()| {
        let spec = b.run_spec(&dir, |s| blob_path(&sh.cfg.cache, s));
        std::fs::write(dir.join("run.spec"), spec.to_bytes())
    });
    let ran = match prepared {
        Ok(()) => {
            let mut args = b.args.clone();
            args.push(match talk {
                Some(_) => crate::study::RUN_WORKER_FLAG.into(),
                None => pool::WORKER_FLAG.into(),
            });
            args.push(bundle::RUN_FLAG.into());
            args.push(dir.join("run.spec").to_string_lossy().into_owned());
            args.push(b.deck.clone());
            let mut ran = run_child(sh, &args, &dir, Some(unit), talk);
            // a blob evicted by another worker on this cache meanwhile: not the deck's error
            let gone = || {
                b.blobs()
                    .iter()
                    .any(|(s, _)| !blob_path(&sh.cfg.cache, s).is_file())
            };
            if !matches!(ran.end, End::Code(0)) && gone() {
                ran.end =
                    End::Host("an input blob was removed from the cache during the run".into());
            }
            ran
        }
        Err(e) => Ran {
            end: End::Host(format!("cannot prepare the run directory: {e}")),
            stderr: vec![],
            stdout: vec![],
            wall: 0.0,
        },
    };
    let cancelled = sh
        .runs
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&unit)
        .is_none_or(|c| c.cancelled);
    let r = if cancelled {
        Ok(())
    } else {
        reply(sh, unit, b, &dir, &ran)
    };
    let _ = std::fs::remove_dir_all(&dir);
    let mut p = sh.pinned.lock().unwrap_or_else(|e| e.into_inner());
    for (s, _) in b.blobs() {
        if let Some(n) = p.running.get_mut(&s) {
            *n -= 1;
            if *n == 0 {
                p.running.remove(&s);
            }
        }
    }
    r
}

fn reply(sh: &Shared, unit: u64, b: &Bundle, dir: &Path, ran: &Ran) -> io::Result<()> {
    let (mut kind, mut code, mut note) = match &ran.end {
        End::Code(c) if *c == bundle::HOST_FAIL => (
            2u8,
            *c,
            "the deck process reported a host failure".to_string(),
        ),
        End::Code(c) => (0, *c, String::new()),
        End::NoCode(e) => (1, -1, e.clone()),
        End::Host(e) => (2, -1, e.clone()),
        End::Full => (3, -1, String::new()),
    };
    let mut files: Vec<(String, std::fs::File, u64)> = Vec::new();
    if kind == 0 {
        // every output the run wrote, the FRA raws included; all of them open before
        // `R_DONE` goes out, so an unreadable one is a host failure, not a deck result
        // without that output (G3)
        match open_outputs(dir, b.raw) {
            Ok((open, raw)) => {
                files = open;
                if let Some(p) = raw.filter(|_| b.raw == RawMode::Keep) {
                    keep_raw(sh, unit, b, &p);
                }
            }
            Err(e) => (kind, code, note) = (2, -1, e),
        }
    }
    let mut e = Enc::default();
    e.u64(unit)
        .u8(kind)
        .i64(i64::from(code))
        .bytes(&ran.stderr)
        .bytes(&ran.stdout)
        .str(&note)
        .f64(ran.wall)
        .u32(files.len() as u32);
    sh.places(&mut e);
    let mut o = sh.out.lock().unwrap_or_else(|e| e.into_inner());
    wire::write_frame(&mut *o, wire::R_DONE, &e.0)?;
    for (ext, f, len) in &mut files {
        let mut m = Enc::default();
        m.u64(unit).str(ext);
        wire::write_bulk_head(&mut *o, wire::R_FILE, &m.0, *len)?;
        // the deck process has ended: the file no longer changes. A read error (EIO) or a
        // short file here ends the link (`Err`): the coordinator requeues the host's units,
        // a host failure as well
        let n = io::copy(&mut (&mut *f).take(*len), &mut *o)?;
        if n != *len {
            return Err(io::Error::other(format!(
                "output .{ext} shrank while sending"
            )));
        }
    }
    o.flush()
}

/// One opened output of a finished run: its name, the open file and its length.
type OpenOutput = (String, std::fs::File, u64);

/// The outputs `deck.<ext>` in a finished run's `dir`, opened, with their lengths; the `.raw`
/// is only listed (second value) unless `raw` is [`RawMode::Fetch`]. An output that is listed
/// but cannot be opened or measured (permission, EIO) is the worker host's failure (G3): the
/// message names it.
fn open_outputs(dir: &Path, raw: RawMode) -> Result<(Vec<OpenOutput>, Option<PathBuf>), String> {
    let mut files = Vec::new();
    let mut kept = None;
    for (ext, p) in bundle::outputs_in(dir, "deck") {
        if ext == "raw" && raw != RawMode::Fetch {
            kept = Some(p);
            continue;
        }
        let opened = std::fs::File::open(&p).and_then(|f| Ok((f.metadata()?.len(), f)));
        match opened {
            Ok((len, f)) => files.push((ext, f, len)),
            Err(e) => return Err(format!("cannot read the output {}: {e}", p.display())),
        }
    }
    Ok((files, kept))
}

/// G3: the exit code a worker host's deck process reports for a run in the output directory
/// `out_dir` that ended with the deck result `code` (not an I/O error, not a replay miss).
/// Output write failures that do not become an I/O error exit (the `.log` of a failed or
/// declined run is written warn-only, as in a local run) leave no `.log`; a missing `.log` with
/// an output directory that `probe` cannot write to (ENOSPC, EIO, EACCES, ...) is the host's
/// failure ([`bundle::HOST_FAIL`]: the deck runs elsewhere), never this deck's result. A
/// missing `.log` in a writable directory keeps `code` (a run that writes no `.log` locally
/// either). The error comes back for the deck process's stderr.
pub fn deck_result_code(
    code: i32,
    out_dir: &Path,
    probe: impl FnOnce(&Path) -> io::Result<()>,
) -> (i32, Option<io::Error>) {
    if out_dir.join("deck.log").is_file() {
        return (code, None);
    }
    match probe(out_dir) {
        Ok(()) => (code, None),
        Err(e) => (bundle::HOST_FAIL, Some(e)),
    }
}

/// Write, sync and remove a small file in `dir` (the [`deck_result_code`] probe): a full or
/// failing disk or a read-only directory answers with its error.
pub fn probe_writable(dir: &Path) -> io::Result<()> {
    let p = dir.join("probe.tmp");
    let r = std::fs::File::create(&p).and_then(|mut f| {
        f.write_all(&[0u8; 4096])?;
        f.sync_all()
    });
    let _ = std::fs::remove_file(&p);
    r
}

/// `--remote-raw keep`: the raw under `kept/<stem>-<unit>.raw` (the stem of the deck as given).
fn keep_raw(sh: &Shared, unit: u64, b: &Bundle, p: &Path) {
    let kept = sh.cfg.cache.join("kept");
    let stem: String = b
        .deck
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("deck")
        .split('.')
        .next()
        .unwrap_or("deck")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if std::fs::create_dir_all(&kept).is_ok() {
        let _ = std::fs::rename(p, kept.join(format!("{stem}-{unit}.raw")));
    }
}

/// Seconds of the built-in probe deck through the deck-process path, run once per slot at the
/// same time (the mean: one slot's speed on a loaded host); `None` if one failed.
fn probe(sh: &Shared) -> Option<f64> {
    let n = sh.cfg.slots.max(1);
    let walls: Vec<Option<f64>> = std::thread::scope(|s| {
        let runs: Vec<_> = (0..n).map(|k| s.spawn(move || probe_one(sh, k))).collect();
        runs.into_iter().map(|r| r.join().ok().flatten()).collect()
    });
    let walls: Option<Vec<f64>> = walls.into_iter().collect();
    walls.map(|w| w.iter().sum::<f64>() / w.len() as f64)
}

fn probe_one(sh: &Shared, k: usize) -> Option<f64> {
    let dir = sh
        .cfg
        .cache
        .join("runs")
        .join(format!("{}-probe{k}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).ok()?;
    std::fs::write(dir.join("probe.net"), PROBE_DECK).ok()?;
    let args: Vec<String> = ["-b", "--no-raw", pool::WORKER_FLAG, "probe.net"]
        .map(String::from)
        .to_vec();
    let ran = run_child(sh, &args, &dir, None, None);
    let _ = std::fs::remove_dir_all(&dir);
    match ran.end {
        End::Code(0) => Some(ran.wall),
        _ => None,
    }
}

/// Blobs no `RUN` used for this long are removed when a worker starts (the cache had no
/// eviction). A `RUN` marks the blobs it uses (mtime, at most once a day per blob).
pub const BLOB_MAX_AGE: Duration = Duration::from_secs(30 * 24 * 3600);

/// Mark a cached blob as used now, if its mark is older than a day (best effort: a blob that
/// cannot be marked is only evicted earlier and sent again when needed).
fn touch_blob(p: &Path, m: &std::fs::Metadata) {
    let day = Duration::from_secs(24 * 3600);
    let old = m
        .modified()
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_none_or(|el| el > day);
    if old && let Ok(f) = std::fs::File::options().write(true).open(p) {
        let _ = f.set_modified(std::time::SystemTime::now());
    }
}

/// The default blob cache cap of `fastspice worker --cache-max GIB` (Q4): 10 GiB.
pub const DEFAULT_CACHE_MAX: u64 = 10 << 30;

/// `--cache-max GIB`: a number >= 0 of GiB (fractions allowed) in bytes; `None`: not one.
pub fn parse_cache_max(v: &str) -> Option<u64> {
    let g: f64 = v.trim().parse().ok()?;
    (g.is_finite() && (0.0..=f64::from(1u32 << 20)).contains(&g))
        .then(|| (g * f64::from(1u32 << 30)) as u64)
}

/// G4 (Q4, `--cache-max`): remove blobs in `blobs/<xx>/`, the oldest mark first (mtime, then
/// name), until the blobs left total at most `target` bytes; a blob named in `keep` (hex: the
/// pinned ones of this worker's running and pending units) is never removed. Returns the bytes
/// left. Temporary files (`.tmp-*`: a blob arriving) are neither counted nor removed here.
///
/// limits, by design: "oldest" is the use mark of [`touch_blob`], refreshed at most once
/// a day, so blobs used within one day are ordered by name, not by last use; the cache can
/// stay above the cap while the pinned blobs alone exceed it (one deck's inputs are never
/// split); workers sharing one cache directory do not see each other's pins, so one may remove
/// a blob another is about to use: that deck process ends as a host failure and the
/// coordinator resends the blob and runs the deck again (as for [`evict_blobs`]). The other
/// parts are not the cache's and stay documented limits: admission can keep a big deck behind
/// small ones, and `dist` compares duplicate runs only if both finish before the batch ends
/// (raws > 16 MiB only if their header fits in 16 MiB, `dist::same_masked`).
fn evict_to_cap(blobs: &Path, target: u64, keep: &HashSet<String>) -> u64 {
    let mut all: Vec<(std::time::SystemTime, String, u64, PathBuf)> = Vec::new();
    for sub in std::fs::read_dir(blobs).into_iter().flatten().flatten() {
        for e in std::fs::read_dir(sub.path())
            .into_iter()
            .flatten()
            .flatten()
        {
            let (Ok(name), Ok(m)) = (e.file_name().into_string(), e.metadata()) else {
                continue;
            };
            if name.starts_with(".tmp-") || !m.is_file() {
                continue;
            }
            let t = m.modified().unwrap_or(std::time::UNIX_EPOCH);
            all.push((t, name, m.len(), e.path()));
        }
    }
    let mut total: u64 = all.iter().map(|x| x.2).sum();
    all.sort();
    for (_, name, len, p) in all {
        if total <= target {
            break;
        }
        if !keep.contains(&name) && std::fs::remove_file(&p).is_ok() {
            total -= len;
        }
    }
    total
}

/// Remove blobs (and left-over temporary files) in `blobs/<xx>/` not marked for `age`. A blob
/// removed while another worker on the same cache is about to use it fails that deck process
/// as a host failure: the coordinator runs the deck again, after `R_MISSING` resent it.
fn evict_blobs(blobs: &Path, age: Duration) {
    let Ok(rd) = std::fs::read_dir(blobs) else {
        return;
    };
    for sub in rd.flatten() {
        let Ok(files) = std::fs::read_dir(sub.path()) else {
            continue;
        };
        for e in files.flatten() {
            let old = e
                .metadata()
                .ok()
                .filter(|m| m.is_file())
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|el| el > age);
            if old {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
}

/// Remove entries of `dir` not modified for `age` (run directories of workers that died).
/// `pids/<pid>.lock`, locked by the worker process `pid` while it serves: the OS releases the
/// lock when the process ends however it ends (SIGKILL included), so a later worker can tell a
/// dead worker's `runs/<pid>-<unit>/` from a live one without trusting a reusable pid.
struct PidLock {
    path: PathBuf,
    _file: std::fs::File,
}

impl PidLock {
    /// `None` when the lock cannot be taken (another session of this process holds it, or
    /// the cache is not writable): the run dirs then wait for the age rule.
    fn hold(pids: &Path) -> Option<PidLock> {
        let path = pids.join(format!("{}.lock", std::process::id()));
        let f = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .ok()?;
        f.try_lock().ok()?;
        Some(PidLock { path, _file: f })
    }
}

impl Drop for PidLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Remove the run directories (and lock files) of workers that provably ended: their
/// `pids/<pid>.lock` exists and nobody holds it. Held under that lock, so a new worker that
/// got the same pid waits for the removal before it starts its own runs. Run dirs without a
/// lock file (a worker before this rule) are left to [`remove_stale`].
fn remove_dead_runs(runs: &Path, pids: &Path) {
    let me = std::process::id();
    let mut dirs: HashMap<u32, Vec<PathBuf>> = HashMap::new();
    for e in std::fs::read_dir(runs).into_iter().flatten().flatten() {
        let name = e.file_name();
        let pid = name
            .to_str()
            .and_then(|n| n.split_once('-'))
            .filter(|(_, u)| u.parse::<u64>().is_ok())
            .and_then(|(p, _)| p.parse::<u32>().ok());
        if let Some(pid) = pid.filter(|&p| p != me) {
            dirs.entry(pid).or_default().push(e.path());
        }
    }
    for e in std::fs::read_dir(pids).into_iter().flatten().flatten() {
        let name = e.file_name();
        let Some(pid) = name
            .to_str()
            .and_then(|n| n.strip_suffix(".lock"))
            .and_then(|p| p.parse::<u32>().ok())
            .filter(|&p| p != me)
        else {
            continue;
        };
        let Ok(f) = std::fs::OpenOptions::new().write(true).open(e.path()) else {
            continue;
        };
        if f.try_lock().is_err() {
            continue;
        }
        for d in dirs.remove(&pid).unwrap_or_default() {
            let _ = std::fs::remove_dir_all(d);
        }
        let _ = std::fs::remove_file(e.path());
    }
}

fn remove_stale(dir: &Path, age: Duration) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let old = e
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|el| el > age);
        if old {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_layout() {
        let p = blob_path(Path::new("c"), &[0xab; 32]);
        let h = wire::hex(&[0xab; 32]);
        assert_eq!(p, Path::new("c").join("blobs").join("ab").join(h));
        assert!(default_cache().is_some() || std::env::var_os("HOME").is_none());
    }

    fn g3_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("fs-g3-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// G3: a deck result with its `.log` present, or missing in a writable directory, stays
    /// the deck's result.
    #[test]
    fn g3_deck_result_kept() {
        let d = g3_dir("kept");
        assert_eq!(deck_result_code(1, &d, probe_writable).0, 1);
        std::fs::write(d.join("deck.log"), b"x").unwrap();
        let r = deck_result_code(1, &d, |_| Err(io::Error::other("not probed")));
        assert_eq!((r.0, r.1.is_none()), (1, true));
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// G3 ENOSPC: injected everywhere; a real full device (`/dev/full`) on Linux.
    #[test]
    fn g3_enospc_is_host_failure() {
        let d = g3_dir("enospc");
        let r = deck_result_code(1, &d, |_| Err(io::Error::from_raw_os_error(28)));
        assert_eq!(r.0, bundle::HOST_FAIL);
        assert_eq!(r.1.unwrap().raw_os_error(), Some(28));
        #[cfg(target_os = "linux")]
        {
            std::os::unix::fs::symlink("/dev/full", d.join("probe.tmp")).unwrap();
            let r = deck_result_code(0, &d, probe_writable);
            assert_eq!(r.0, bundle::HOST_FAIL);
            assert_eq!(
                r.1.unwrap().raw_os_error(),
                Some(28),
                "ENOSPC from /dev/full"
            );
        }
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// G3 EIO (injected: no portable way to make a disk fail).
    #[test]
    fn g3_eio_is_host_failure() {
        let d = g3_dir("eio");
        let r = deck_result_code(3, &d, |_| Err(io::Error::from_raw_os_error(5)));
        assert_eq!(r.0, bundle::HOST_FAIL);
        assert_eq!(r.1.unwrap().raw_os_error(), Some(5));
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// G3 permission, real: a read-only output directory (the probe cannot write) and an
    /// unreadable output (the worker cannot ship it) are host failures. Skipped as root.
    #[cfg(unix)]
    #[test]
    fn g3_permission_is_host_failure() {
        use std::os::unix::fs::PermissionsExt;
        let d = g3_dir("perm");
        let mode = |p: &Path, m: u32| {
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(m)).unwrap()
        };
        let log = d.join("deck.log");
        std::fs::write(&log, b"x").unwrap();
        mode(&log, 0o000);
        let root = std::fs::File::open(&log).is_ok();
        if !root {
            let e = open_outputs(&d, RawMode::Fetch).unwrap_err();
            assert!(e.contains("cannot read the output"), "{e}");
        }
        std::fs::remove_file(&log).unwrap();
        mode(&d, 0o555);
        if !root {
            let r = deck_result_code(1, &d, probe_writable);
            assert_eq!(r.0, bundle::HOST_FAIL);
            assert_eq!(r.1.unwrap().kind(), io::ErrorKind::PermissionDenied);
        }
        mode(&d, 0o755);
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// G4: over the cap the oldest unpinned blob goes first; a pinned (live) blob and a
    /// temporary file stay, however old.
    #[test]
    fn g4_cache_cap_oldest_first_never_pinned() {
        let c = g3_dir("cap");
        let day = Duration::from_secs(24 * 3600);
        let now = std::time::SystemTime::now();
        let p: Vec<PathBuf> = (1..=3u8).map(|i| blob_path(&c, &[i; 32])).collect();
        for (i, b) in p.iter().enumerate() {
            std::fs::create_dir_all(b.parent().unwrap()).unwrap();
            std::fs::write(b, [0u8; 100]).unwrap();
            let f = std::fs::File::options().write(true).open(b).unwrap();
            // blob 1 the oldest, blob 3 the newest
            f.set_modified(now - day * (3 - i as u32)).unwrap();
        }
        let tmp = p[0].parent().unwrap().join(".tmp-1-0");
        std::fs::write(&tmp, [0u8; 100]).unwrap();
        let mut pins = Pins::default();
        pins.running.insert([1; 32], 1);
        let keep = pins.hex();
        assert_eq!(
            evict_to_cap(&c.join("blobs"), 300, &keep),
            300,
            "at the cap: nothing"
        );
        assert_eq!(evict_to_cap(&c.join("blobs"), 200, &keep), 200);
        assert!(p[0].is_file(), "the pinned blob stays although oldest");
        assert!(!p[1].is_file(), "the oldest unpinned blob goes");
        assert!(p[2].is_file() && tmp.is_file());
        // everything unpinned goes when the pins alone exceed the cap
        pins.running.clear();
        pins.received.insert([1; 32]);
        assert_eq!(evict_to_cap(&c.join("blobs"), 0, &pins.hex()), 100);
        assert!(p[0].is_file() && !p[2].is_file());
        std::fs::remove_dir_all(&c).unwrap();
    }

    #[test]
    fn g4_cache_max_parse() {
        assert_eq!(DEFAULT_CACHE_MAX, 10 * 1024 * 1024 * 1024);
        assert_eq!(parse_cache_max("10"), Some(DEFAULT_CACHE_MAX));
        assert_eq!(parse_cache_max("0.5"), Some(1 << 29));
        assert_eq!(parse_cache_max("0"), Some(0));
        for bad in ["-1", "x", "", "inf", "NaN", "2000000"] {
            assert_eq!(parse_cache_max(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn blob_eviction() {
        let c = std::env::temp_dir().join(format!("fs-remote-evict-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&c);
        let (old, used, fresh) = (
            blob_path(&c, &[1; 32]),
            blob_path(&c, &[2; 32]),
            blob_path(&c, &[3; 32]),
        );
        let past = std::time::SystemTime::now() - 2 * BLOB_MAX_AGE;
        for p in [&old, &used, &fresh] {
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, b"x").unwrap();
        }
        for p in [&old, &used] {
            let f = std::fs::File::options().write(true).open(p).unwrap();
            f.set_modified(past).unwrap();
        }
        touch_blob(&used, &std::fs::metadata(&used).unwrap());
        evict_blobs(&c.join("blobs"), BLOB_MAX_AGE);
        assert!(!old.exists() && used.exists() && fresh.exists());
        std::fs::remove_dir_all(&c).unwrap();
    }

    #[test]
    fn admission_rules() {
        let sh = Shared {
            share: Share::join(None, 2),
            cfg: WorkerConfig {
                cache: PathBuf::new(),
                slots: 2,
                heavy_cap: 2,
                cache_max: DEFAULT_CACHE_MAX,
                qos: crate::qos::Class::Default,
                mem: 100,
                exe: PathBuf::new(),
            },
            out: Mutex::new(Box::new(io::sink())),
            sched: Mutex::new(Sched::default()),
            cv: Condvar::new(),
            runs: Mutex::new(HashMap::new()),
            tmp_seq: AtomicU64::new(0),
            pinned: Mutex::new(Pins::default()),
            cache_bytes: AtomicU64::new(0),
        };
        let mut a = sh.start();
        // a deck larger than the whole budget still runs when nothing else holds memory
        sh.admit(&mut a, 500);
        let mut b = sh.start();
        {
            let s = sh.sched.lock().unwrap();
            assert_eq!((s.on_cpu, s.alive, s.mem_used), (2, 2, 500));
        }
        // b waits for a's memory: run admission on a thread, release a
        let sh = Arc::new(sh);
        let t = {
            let sh = sh.clone();
            std::thread::spawn(move || {
                sh.admit(&mut b, 60);
                b
            })
        };
        std::thread::sleep(Duration::from_millis(50));
        assert!(!t.is_finished());
        sh.end(a);
        let b = t.join().unwrap();
        assert_eq!(sh.sched.lock().unwrap().mem_used, 60);
        sh.end(b);
        let s = sh.sched.lock().unwrap();
        assert_eq!((s.on_cpu, s.alive, s.mem_used), (0, 0, 0));
    }
}

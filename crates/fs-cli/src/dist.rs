//! The coordinator of a multi-machine batch (`fastspice -b a.net b.net ... --hosts H,...`)
//!
//! Each host runs `fastspice worker` (fs-cli `remote`): `local` as a child process of this one,
//! `ssh://[user@]host[:port]` through `ssh` (argv, no local shell). The coordinator plans each
//! deck's [`Bundle`] (the loader's file-system answers, inputs as content-addressed blobs),
//! sends units to hosts with free slots and writes the returned outputs next to the decks. It
//! never simulates, except a deck it cannot plan (missing deck, unreadable include, non-UTF-8
//! path) or one every host failed on: that deck runs in this process, so its error is the one
//! of a local run.
//!
//! Rules:
//! - handshake: every host must speak [`wire::PROTO`] and report this build's version, spec and
//!   source hash (a different engine could give different bytes): else the batch stops with a
//!   usage error naming the host; a host that cannot be reached is dropped with a warning;
//! - speed: a probe deck per host (`PROBE`), run once per slot at the same time (the speed of
//!   one slot of a fully loaded host: SMT, shared caches, other load), speed = 1 / mean seconds;
//!   a host's capacity is `slots x speed`; the finished runs then correct it, so a host that
//!   gets other load loses its rank within a few runs ([`learned_speeds`]);
//! - order: decks by work (the `estimates` of a library caller, else the seconds remembered from
//!   earlier batches ([`crate::runtimes`]), else the cost: deck bytes + include bytes / 8)
//!   largest first; free slots are filled fastest host first; a host with at least half the
//!   fastest host's speed takes the front of the queue, a slower one the back (the long decks go
//!   to fast hosts); at most `slots` units per host in flight; with known seconds the ready hosts
//!   wait a little for one that is still starting, so the first host that answers does not get
//!   all the long decks ([`start_wait`]);
//! - other batches on a host: its worker says how many runs this batch may have now
//!   ([`crate::share`]), and no more than that are sent;
//! - finish rule: a host leaves a deck to the faster hosts (> 1.25x, one of them may
//!   run it) when they would finish it sooner: their slots, free once their running units are
//!   done (the units' work less what the elapsed time did at the host's learned speed), take
//!   the queue front first, each deck the slot that ends it first; the deck is left when that
//!   end comes before `work / speed` on this host. So a slow host with many slots does not
//!   take the long decks of the batch's end; the fastest host that may run a deck never leaves
//!   it ([`take_deck`]);
//! - duplicates: once the queue is empty, a free slot re-runs the oldest unit of a host that is
//!   not much faster (speed <= 1.25x this one); the first result wins, the second must match it
//!   ([`bundle::masked`]: dates, elapsed times, `wall_s`, the T2-attach timing counters of
//!   stats.json and the program line's OS word blanked), a mismatch fails the deck (exit 70, also in `--jobs-report`; both outputs kept:
//!   `<deck>.<host>.<ext>`);
//! - failures: a host failure of a unit (`R_DONE` kind 2) requeues it on another host; a lost
//!   host (connection ended) requeues its units and is reconnected after a pause, and dropped
//!   after [`MAX_HOST_FAILURES`] in a row, so nothing waits for it; the coordinator tries it again
//!   beside the others ([`pause`]) and gives it decks when it is back; no host left: the remaining decks fail with exit code 4;
//! - output: every deck's stderr in deck order (the bytes of a local run), exit code of the
//!   first failing deck, as `--jobs` (fs-cli `pool`). Host warnings go to stderr at once.

use std::any::Any;
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::io::{self, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::Scope;
use std::time::{Duration, Instant};

use crate::bundle::{self, Bundle, OUTPUT_EXTS, RawMode};
use crate::pool::HEAVY_BYTES;
use crate::runtimes::{self, RunTimes};
use crate::share::{Places, Share};
use crate::transport::Conn;
use crate::wire::{self, Dec, Enc};

/// Connection failures without a finished run between them after which a host is dropped.
pub const MAX_HOST_FAILURES: u32 = 3;

/// The pause before a lost host is tried again, after `failed` such failures: 1 and 2 s, then it
/// is dropped and tried after 10, 20, 40 and every 60 s (`FASTSPICE_HOSTS_RETRY`: always after so
/// many seconds, for tests).
pub(crate) fn pause(failed: u32) -> Duration {
    let Some(tries) = failed.checked_sub(MAX_HOST_FAILURES) else {
        return Duration::from_millis(500 << failed);
    };
    let own = std::env::var("FASTSPICE_HOSTS_RETRY").ok();
    let own = own.and_then(|s| s.parse().ok());
    Duration::from_secs(own.unwrap_or((10 << tries.min(3)).min(60)))
}

/// What is said once about a lost host: `why`, the `busy` runs it had, what happens next.
pub(crate) fn lost(why: &str, busy: usize, what: &str, failed: u32) -> String {
    let again = match busy {
        0 => String::new(),
        n => format!("; {n} {what}(s) under way there are done again"),
    };
    if failed < MAX_HOST_FAILURES {
        return format!("{why}{again}; reconnecting");
    }
    format!(
        "{why}{again}; dropped after {failed} failures, tried again after 10, 20 and 40 s, then \
         every minute"
    )
}

/// The longest [`start_wait`], seconds (the `ssh` connect timeout), and its share of the time the
/// ready hosts would need for all decks.
const START_WAIT: (f64, f64) = (15.0, 0.02);

/// Host failures of one deck after which it runs in this process (its own error, if any).
const MAX_UNIT_HOST_FAILURES: usize = 3;

/// How a host's worker is started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Via {
    /// This executable as a child process.
    Local,
    /// `ssh [-p port] [-i identity] -- target <command>`.
    Ssh {
        target: String,
        port: Option<u16>,
        identity: Option<String>,
    },
    /// A listening worker (`tcp://host[:port]`):
    /// `fp` pins its certificate key (mode A), `no_auth` is `auth=none` (mode B).
    Tcp {
        addr: String,
        fp: Option<String>,
        no_auth: bool,
    },
}

/// One `--hosts` entry: `local[?...]` or `ssh://[user@]host[:port][?...]` with parameters
/// `jobs=N`, `mem=MIB`, `bin=PATH` (remote `fastspice`), `cache=DIR`, `identity=FILE`,
/// `os=windows` (quote the remote command for cmd.exe), `qos=utility|background` (lower
/// priority of the decks there), or `tcp://host[:port]` (default port
/// 47800) with `fp=sha256:HEX` (the worker's `fastspice id`) or `auth=none`, and `jobs=N`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostSpec {
    pub via: Via,
    pub jobs: Option<usize>,
    pub mem: Option<u64>,
    pub bin: String,
    pub cache: Option<String>,
    pub windows: bool,
    /// `qos=default|utility|background`: the deck processes' priority there ([`crate::qos`]).
    pub qos: Option<crate::qos::Class>,
}

impl HostSpec {
    /// A short name for messages.
    pub fn name(&self) -> String {
        match &self.via {
            Via::Local => "local".into(),
            Via::Tcp { addr, .. } => addr.clone(),
            Via::Ssh { target, port, .. } => match port {
                Some(p) => format!("{target}:{p}"),
                None => target.clone(),
            },
        }
    }
}

/// Parse a `--hosts` list (comma-separated) or a hosts file's lines (`#` comments).
pub fn parse_hosts(s: &str) -> Result<Vec<HostSpec>, String> {
    let mut v = Vec::new();
    for item in s.split([',', '\n']) {
        let item = item.split('#').next().unwrap_or("").trim();
        if item.is_empty() {
            continue;
        }
        v.push(parse_host(item)?);
    }
    if v.is_empty() {
        return Err("--hosts: no host given".into());
    }
    Ok(v)
}

fn parse_host(item: &str) -> Result<HostSpec, String> {
    let (base, query) = item.split_once('?').unwrap_or((item, ""));
    let via = if base == "local" {
        Via::Local
    } else if let Some(rest) = base.strip_prefix("tcp://") {
        Via::Tcp {
            addr: tcp_addr(item, rest)?,
            fp: None,
            no_auth: false,
        }
    } else {
        let rest = base.strip_prefix("ssh://").unwrap_or(base);
        if rest.is_empty() || rest.starts_with('-') || rest.contains(['/', ' ']) {
            return Err(format!(
                "--hosts: bad host {item:?} (local or ssh://[user@]host[:port])"
            ));
        }
        let (target, port) = match rest.rsplit_once(':') {
            Some((t, p)) if !t.ends_with(']') || t.starts_with('[') => {
                let p: u16 = p
                    .parse()
                    .map_err(|_| format!("--hosts: bad port in {item:?}"))?;
                (t.trim_matches(['[', ']']).to_string(), Some(p))
            }
            _ => (rest.to_string(), None),
        };
        Via::Ssh {
            target,
            port,
            identity: None,
        }
    };
    let mut h = HostSpec {
        via,
        jobs: None,
        mem: None,
        bin: "fastspice".into(),
        cache: None,
        windows: false,
        qos: None,
    };
    for kv in query.split('&').filter(|s| !s.is_empty()) {
        let (k, val) = kv
            .split_once('=')
            .ok_or_else(|| format!("--hosts: {item:?}: parameter {kv:?} needs KEY=VALUE"))?;
        let num = |what: &str| -> Result<u64, String> {
            val.parse::<u64>()
                .ok()
                .filter(|n| *n >= 1)
                .ok_or_else(|| format!("--hosts: {item:?}: {what} needs a whole number >= 1"))
        };
        match k {
            "jobs" => h.jobs = Some(num("jobs")? as usize),
            "mem" => h.mem = Some(num("mem")?),
            "bin" => h.bin = val.to_string(),
            "cache" => h.cache = Some(val.to_string()),
            "os" => {
                h.windows = match val.to_ascii_lowercase().as_str() {
                    "windows" => true,
                    "posix" | "linux" | "macos" | "unix" => false,
                    _ => {
                        return Err(format!(
                            "--hosts: {item:?}: os needs windows or posix (linux, macos, unix)"
                        ));
                    }
                }
            }
            "qos" => {
                h.qos = Some(crate::qos::Class::parse(val).ok_or_else(|| {
                    format!("--hosts: {item:?}: qos needs default, utility or background")
                })?)
            }
            "identity" => match &mut h.via {
                Via::Ssh { identity, .. } => *identity = Some(val.to_string()),
                _ => return Err(format!("--hosts: {item:?}: identity is for ssh hosts")),
            },
            "fp" => match &mut h.via {
                Via::Tcp { fp, .. } => {
                    *fp = Some(
                        crate::tcp::parse_fp(val).map_err(|e| format!("--hosts: {item:?}: {e}"))?,
                    )
                }
                _ => return Err(format!("--hosts: {item:?}: fp is for tcp hosts")),
            },
            "auth" => match (&mut h.via, val) {
                (Via::Tcp { no_auth, .. }, "none") => *no_auth = true,
                (Via::Tcp { no_auth, .. }, "pinned") => *no_auth = false,
                (Via::Tcp { .. }, _) => {
                    return Err(format!("--hosts: {item:?}: auth needs none or pinned"));
                }
                _ => return Err(format!("--hosts: {item:?}: auth is for tcp hosts")),
            },
            _ => return Err(format!("--hosts: {item:?}: unknown parameter {k:?}")),
        }
    }
    if let Via::Tcp { fp, no_auth, .. } = &h.via {
        if h.mem.is_some()
            || h.cache.is_some()
            || h.windows
            || h.bin != "fastspice"
            || h.qos.is_some()
        {
            return Err(format!(
                "--hosts: {item:?}: mem, bin, cache, os and qos are set on the listening worker \
                 itself"
            ));
        }
        match (fp, no_auth) {
            (None, false) => {
                return Err(format!(
                    "--hosts: {item:?}: a tcp host needs fp=sha256:... (run `fastspice id` on \
                     the worker) or auth=none"
                ));
            }
            (Some(_), true) => {
                return Err(format!(
                    "--hosts: {item:?}: fp= and auth=none contradict each other"
                ));
            }
            _ => {}
        }
    }
    Ok(h)
}

/// `host[:port]` or `[v6][:port]` of a `tcp://` entry; the port defaults to 47800.
fn tcp_addr(item: &str, rest: &str) -> Result<String, String> {
    let bad = || format!("--hosts: bad host {item:?} (tcp://host[:port], IPv6 as [addr])");
    if rest.is_empty() || rest.starts_with('-') || rest.contains(['/', ' ', '@']) {
        return Err(bad());
    }
    let port = |p: Option<&str>| -> Result<u16, String> {
        match p {
            None => Ok(crate::tcp::DEFAULT_PORT),
            Some(p) => p.parse().map_err(|_| bad()),
        }
    };
    if let Some(v6) = rest.strip_prefix('[') {
        let (a, tail) = v6.split_once(']').ok_or_else(bad)?;
        let p = match tail {
            "" => None,
            t => Some(t.strip_prefix(':').ok_or_else(bad)?),
        };
        return Ok(format!("[{a}]:{}", port(p)?));
    }
    let (hst, p) = match rest.split_once(':') {
        Some((hst, p)) => (hst, Some(p)),
        None => (rest, None),
    };
    if hst.is_empty() {
        return Err(bad());
    }
    Ok(format!("{hst}:{}", port(p)?))
}

/// The worker's arguments after the executable.
fn worker_args(h: &HostSpec) -> Vec<String> {
    let mut a = vec!["worker".to_string()];
    if let Some(j) = h.jobs {
        a.extend(["--jobs".into(), j.to_string()]);
    }
    if let Some(m) = h.mem {
        a.extend(["--jobs-mem".into(), m.to_string()]);
    }
    if let Some(c) = &h.cache {
        a.extend(["--cache".into(), c.clone()]);
    }
    if let Some(q) = h.qos {
        a.extend(["--qos".into(), q.name().into()]);
    }
    a
}

/// The remote command line for `ssh` (one string: ssh hands it to the remote shell). POSIX:
/// every word single-quoted; Windows (OpenSSH runs `cmd.exe /c`): every word double-quoted and
/// the whole line wrapped in one more pair (cmd strips the outermost quotes).
pub fn remote_command(h: &HostSpec) -> Result<String, String> {
    let mut words = vec![h.bin.clone()];
    words.extend(worker_args(h));
    if h.windows {
        if let Some(w) = words.iter().find(|w| w.contains(['"', '%', '\n'])) {
            return Err(format!(
                "--hosts {}: {w:?}: \", % and newlines cannot be passed to cmd.exe",
                h.name()
            ));
        }
        let q: Vec<String> = words.iter().map(|w| format!("\"{w}\"")).collect();
        Ok(format!("\"{}\"", q.join(" ")))
    } else {
        let q: Vec<String> = words
            .iter()
            .map(|w| format!("'{}'", w.replace('\'', "'\\''")))
            .collect();
        Ok(q.join(" "))
    }
}

/// The command that starts the worker of `h`; `ssh` is the ssh program and its own leading
/// arguments (`--ssh-cmd`).
pub fn worker_command(h: &HostSpec, ssh: &[String], exe: &Path) -> Result<Command, String> {
    match &h.via {
        Via::Tcp { .. } => Err(format!(
            "--hosts {}: a tcp host has no worker command",
            h.name()
        )),
        Via::Local => {
            let mut c = Command::new(exe);
            c.args(worker_args(h));
            Ok(c)
        }
        Via::Ssh {
            target,
            port,
            identity,
        } => {
            let (prog, pre) = ssh.split_first().ok_or("--ssh-cmd: empty")?;
            let mut c = Command::new(prog);
            c.args(pre);
            for o in [
                "BatchMode=yes",
                "ServerAliveInterval=15",
                "ServerAliveCountMax=4",
                "ConnectTimeout=15",
            ] {
                c.args(["-o", o]);
            }
            if let Some(p) = port {
                c.args(["-p", &p.to_string()]);
            }
            if let Some(i) = identity {
                c.args(["-i", i, "-o", "IdentitiesOnly=yes"]);
            }
            c.arg("--").arg(target).arg(remote_command(h)?);
            Ok(c)
        }
    }
}

/// A multi-machine batch.
pub struct Dist<'a> {
    pub decks: &'a [PathBuf],
    /// The texts of decks that are in no file, by the place in `decks`; empty: there are none.
    pub texts: &'a [Option<std::sync::Arc<[u8]>>],
    /// The deck processes' options (as given; no decks, `--jobs*` or `--hosts*`).
    pub args: &'a [String],
    pub lib_dirs: &'a [PathBuf],
    /// `--dialect` among `args` (the coordinator resolves the include structure with it).
    pub dialect: Option<fs_front::library::Dialect>,
    pub raw: RawMode,
    pub hosts: Vec<HostSpec>,
    pub ssh: Vec<String>,
    /// This executable (the `local` worker).
    pub exe: &'a Path,
    pub report: Option<&'a Path>,
    /// Runs deck `i` in this process: its stderr (incl. the done or error line) and exit code.
    pub local: &'a (dyn Fn(usize) -> (Vec<u8>, i32) + Sync),
    /// `None` (the CLI): outputs are installed next to the decks and stderr is printed in deck
    /// order. `Some` (the Python API): every deck's result goes to the sink as it arrives.
    pub sink: Option<&'a dyn Sink>,
    /// Expected seconds per deck (`None` entries or no list: unknown): decks with an estimate
    /// are queued first, longest first; the rest by byte cost as before.
    pub estimates: Option<&'a [Option<f64>]>,
    /// `Some`: a `local` host runs its decks on threads of this process ([`InProcess`]) instead
    /// of a worker process of `exe`.
    pub in_process: Option<InProcess<'a>>,
}

/// How a library caller without the program runs the decks of its `local` host.
#[derive(Clone, Copy)]
pub struct InProcess<'a> {
    /// Slots of a host without `jobs=N`.
    pub slots: usize,
    /// Stack of a run's thread.
    pub stack: usize,
    /// Runs one deck (must not panic); a set flag ends the run early. It tells the estimate of
    /// the deck's working memory (bytes).
    pub run: &'a RunHere<'a>,
}

/// [`InProcess::run`].
pub type RunHere<'a> = dyn Fn(Local<'_>, &AtomicBool, &dyn Fn(u64)) -> LocalRun + Sync + 'a;

/// What an [`InProcess`] host runs.
#[derive(Debug, Clone, Copy)]
pub enum Local<'a> {
    Probe(&'a Path),
    /// Deck `i` as unit `unit` (a deck may run twice: the outputs' names must differ).
    Deck {
        i: usize,
        unit: u64,
    },
}

/// A finished run of an [`InProcess`] host.
pub struct LocalRun {
    pub code: i32,
    pub stderr: Vec<u8>,
    pub files: Vec<(String, PathBuf)>,
    /// The caller's result, handed to its [`Sink`] ([`DeckResult::own`]).
    pub own: Box<dyn Any + Send>,
}

/// A finished deck as handed to a [`Sink`].
#[derive(Debug)]
pub struct DeckResult {
    /// The host's name ([`HostSpec::name`]), [`IN_PROCESS`], or empty (no host left).
    pub host: String,
    /// 0: `code` is the exit code; 1: no exit code (`note` says why).
    pub kind: u8,
    pub code: i64,
    pub stderr: Vec<u8>,
    pub note: String,
    pub wall: f64,
    /// The returned outputs (extension, staged path); the sink owns and removes them.
    pub files: Vec<(String, PathBuf)>,
    /// [`LocalRun::own`] of a run on an [`InProcess`] host.
    pub own: Option<Box<dyn Any + Send>>,
}

/// The host name of a deck that ran in this process ([`Dist::local`]).
pub const IN_PROCESS: &str = "this process";

/// Receives a library caller's results ([`Dist::sink`]); called on the coordinator's thread.
pub trait Sink: Sync {
    /// Deck `deck` was sent to `host` (again for a retry or a duplicate).
    fn started(&self, deck: usize, host: &str);
    /// The deck's result (once per deck).
    fn done(&self, deck: usize, r: DeckResult);
    /// Polled about every [`SINK_POLL`]: true stops the batch (running units are killed).
    fn cancelled(&self) -> bool;
    /// A host was probed: its slots and speed (1 / probe seconds per slot).
    fn probed(&self, _host: &str, _slots: usize, _speed: f64) {}
    /// The end-of-batch per-host summary, once, before [`run`] returns.
    fn summary(&self, _hosts: &[HostSummary]) {}
}

/// How often a [`Sink`] is asked whether the batch is cancelled.
pub const SINK_POLL: Duration = Duration::from_millis(50);

/// Hand a fresh result to the sink (files and stderr move there).
fn deliver(d: &Dist<'_>, i: usize, r: &mut Done, host: &str) {
    if let Some(s) = d.sink {
        s.done(
            i,
            DeckResult {
                host: host.to_string(),
                kind: r.kind,
                code: r.code,
                stderr: std::mem::take(&mut r.stderr),
                note: r.note.clone(),
                wall: r.wall,
                files: std::mem::take(&mut r.files),
                own: r.own.take(),
            },
        );
    }
}

/// A host's handshake answer.
#[derive(Debug, Clone)]
pub(crate) struct Info {
    proto: String,
    version: String,
    spec: String,
    source: String,
    platform: String,
    pub(crate) slots: usize,
}

impl Info {
    pub(crate) fn read(d: &mut Dec<'_>) -> io::Result<Info> {
        Ok(Info {
            proto: d.str()?,
            version: d.str()?,
            spec: d.str()?,
            source: d.str()?,
            platform: d.str()?,
            slots: d.u32()? as usize,
        })
    }

    /// Why this worker cannot be used: its results could be other ones.
    pub(crate) fn other_build(&self, host: &HostSpec) -> Option<String> {
        let mine = (
            wire::PROTO,
            env!("CARGO_PKG_VERSION"),
            fs_spec::SpecVersion::LATEST.name(),
            crate::SOURCE_HASH,
        );
        let theirs = (
            self.proto.as_str(),
            self.version.as_str(),
            self.spec.as_str(),
            self.source.as_str(),
        );
        (theirs != mine || mine.3 == "unknown").then(|| {
            format!(
                "--hosts {}: the worker ({}) is a different build ({} {} {} source {}, here {} \
                 {} {} source {}): install this build there",
                host.name(),
                self.platform,
                theirs.0,
                theirs.1,
                theirs.2,
                theirs.3,
                mine.0,
                mine.1,
                mine.2,
                mine.3
            )
        })
    }
}

/// A finished unit as reported (outputs staged next to the deck).
#[derive(Debug)]
struct Done {
    kind: u8,
    code: i64,
    stderr: Vec<u8>,
    stdout: Vec<u8>,
    note: String,
    wall: f64,
    files: Vec<(String, PathBuf)>,
    own: Option<Box<dyn Any + Send>>,
}

enum Ev {
    Hello(usize, u32, Info),
    Places(usize, u32, Places),
    Probed(usize, u32, f64),
    Missing(usize, u32, u64, Vec<[u8; 32]>),
    Done(usize, u32, u64, Done),
    Fail(usize, u32, String),
    Lost(usize, u32, String),
    /// TLS refusal (wrong fingerprint, coordinator not allowed, mode mismatch): a usage error,
    /// never retried or downgraded.
    Refused(usize, u32, String),
    Reconnect(usize),
}

pub(crate) enum Out {
    Frame(u8, Vec<u8>),
    Blob([u8; 32], bundle::Source, u64),
}

#[derive(PartialEq)]
enum HState {
    Hello,
    Probe,
    Ready,
    /// Waiting for a reconnect.
    Down,
    Dropped,
}

/// A connection's kill or wait hook ([`Conn`]).
type Hook = Box<dyn FnMut() + Send>;

struct Host {
    spec: HostSpec,
    state: HState,
    epoch: u32,
    tx: Option<mpsc::Sender<Out>>,
    /// The worker connection's stop and reap hooks (its pipes are with the threads).
    stop: Option<(Hook, Hook)>,
    /// An [`InProcess`] host (it has no `tx`).
    here: Option<Arc<Here>>,
    slots: usize,
    /// 1 / probe seconds.
    speed: f64,
    /// The runs it may have now, at most `slots`: fewer while other batches run there.
    places: usize,
    /// The line about other batches was printed.
    told: bool,
    /// Work and seconds of its last `2 x slots` finished units ([`learned_speeds`]).
    runs: VecDeque<(f64, f64)>,
    inflight: usize,
    sent: HashSet<[u8; 32]>,
    failures: u32,
    /// Decks whose result came from this host (the end-of-run summary names hosts
    /// with none).
    decks: usize,
    /// Summed wall seconds of those decks (the end-of-batch per-host summary).
    wall: f64,
    /// The last connection error of this host, for that summary.
    err: Option<String>,
    /// When the current connection was started.
    since: Option<Instant>,
}

/// What the threads of an [`InProcess`] host share.
struct Here {
    /// Ends its runs early.
    halt: AtomicBool,
    share: Share,
    /// Its runs and the bytes they need.
    now: Mutex<(usize, u64)>,
}

impl Here {
    /// Tells the other batches ([`crate::share`]) about a change; the runs it may have then.
    fn change(&self, f: impl FnOnce(&mut (usize, u64))) -> Places {
        let mut now = crate::tcp::lock(&self.now);
        f(&mut now);
        self.share.set(now.0, now.1);
        self.share.places()
    }
}

/// What a batch says once when it may have only `n` of `all` runs.
pub(crate) fn fewer(n: usize, all: usize, others: usize) -> String {
    format!("{n} of {all} runs for now, other batches there: {others}")
}

/// Refuses what a `local` host on threads of this process cannot do.
pub fn check_threads(hosts: &[HostSpec]) -> Result<(), String> {
    for s in hosts.iter().filter(|s| s.via == Via::Local) {
        let set = [
            ("qos", s.qos.is_some()),
            ("mem", s.mem.is_some()),
            ("cache", s.cache.is_some()),
        ];
        if let Some((k, _)) = set.iter().find(|(_, on)| *on) {
            return Err(format!(
                "a local host with {k}= needs exe= (the fastspice executable of this build)"
            ));
        }
    }
    Ok(())
}

impl Host {
    /// It may still get decks. One that was dropped and is tried again does not count until it is
    /// ready, so nothing waits for it.
    fn alive(&self) -> bool {
        match self.state {
            HState::Dropped => false,
            HState::Hello | HState::Probe => self.failures < MAX_HOST_FAILURES,
            HState::Down | HState::Ready => true,
        }
    }

    fn set_places(&mut self, (runs, others): Places) {
        self.places = runs.clamp(1, self.slots);
        // before that the decks are not known yet
        let ready = self.state == HState::Ready;
        if ready && self.places < self.slots && !std::mem::replace(&mut self.told, true) {
            warn(self, &fewer(self.places, self.slots, others));
        }
    }
}

struct Attempt {
    deck: usize,
    host: usize,
    start: Instant,
    missing_rounds: u32,
}

/// The staging names of units: unit -> deck path (outputs are staged next to it).
type Staging = Arc<Mutex<HashMap<u64, PathBuf>>>;

/// A hidden name next to `deck` for the output `ext` of its unit `unit`.
pub fn staged_name(deck: &Path, unit: u64, ext: &str) -> PathBuf {
    let stem = deck
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    deck.with_file_name(format!(".{stem}.fsb-{}-{unit}.{ext}", std::process::id()))
}

/// Run the batch on the hosts; the batch's exit code.
pub fn run(d: &Dist<'_>) -> i32 {
    let (tx, rx) = mpsc::channel::<Ev>();
    let code = std::thread::scope(|s| coordinate(d, s, tx, &rx));
    // units of an in-process host that ended after the batch did
    for ev in rx.try_iter() {
        if let Ev::Done(_, _, _, r) = ev {
            remove_files(&r.files);
        }
    }
    code
}

fn coordinate<'s>(
    d: &'s Dist<'_>,
    s: &'s Scope<'s, '_>,
    tx: mpsc::Sender<Ev>,
    rx: &mpsc::Receiver<Ev>,
) -> i32 {
    let n = d.decks.len();
    let mut bundles: Vec<Option<Bundle>> = Vec::with_capacity(n);
    let mut cost: Vec<u64> = Vec::with_capacity(n);
    let mut local_q: Vec<usize> = Vec::new();
    let args = crate::model_cache::for_hosts(d.args).0;
    for (i, deck) in d.decks.iter().enumerate() {
        let fo = fs_front::FrontOptions {
            lib_dirs: d.lib_dirs.to_vec(),
            dialect: d.dialect,
            swaps: fs_front::Swaps {
                text: d.texts.get(i).cloned().flatten(),
                ..Default::default()
            },
            ..Default::default()
        };
        match bundle::plan_with(deck, &args, &fo, d.raw) {
            Ok(b) if !b.writes => {
                let c = b
                    .files
                    .iter()
                    .map(|f| {
                        if f.opened == b.deck {
                            f.size
                        } else {
                            f.size / 8
                        }
                    })
                    .sum();
                cost.push(c);
                bundles.push(Some(b));
            }
            _ => {
                cost.push(0);
                bundles.push(None);
                local_q.push(i);
            }
        }
    }
    let mut times = RunTimes::new(d.args);
    let keys: Vec<Option<runtimes::Key>> = (bundles.iter())
        .map(|b| b.as_ref().map(runtimes::Key::of))
        .collect();
    let remembered = match d.estimates {
        None => times.of(&keys),
        Some(_) => vec![],
    };
    let work = deck_work(&cost, d.estimates.or(Some(&remembered)));
    let mut queue: Vec<usize> = (0..n).filter(|&i| bundles[i].is_some()).collect();
    match d.estimates {
        None => queue.sort_by(|&a, &b| work[b].total_cmp(&work[a]).then(a.cmp(&b))),
        Some(est) => {
            let e = |i: usize| est.get(i).copied().flatten().filter(|x| x.is_finite());
            queue.sort_by(|&a, &b| {
                match (e(a), e(b)) {
                    (Some(x), Some(y)) => y.total_cmp(&x),
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    (None, None) => cost[b].cmp(&cost[a]),
                }
                .then(a.cmp(&b))
            });
        }
    }
    let mut queue: VecDeque<usize> = queue.into();
    let known = d
        .estimates
        .unwrap_or(&remembered)
        .iter()
        .any(Option::is_some);
    let expected: f64 = if known { work.iter().sum() } else { 0.0 };
    let mut first_ready: Option<Instant> = None;
    let mut looked = Instant::now();
    let staging: Staging = Arc::new(Mutex::new(HashMap::new()));
    let mut hosts: Vec<Host> = d
        .hosts
        .iter()
        .map(|s| Host {
            spec: s.clone(),
            state: HState::Down,
            epoch: 0,
            tx: None,
            stop: None,
            here: None,
            slots: 1,
            speed: 0.0,
            places: 1,
            told: false,
            runs: VecDeque::new(),
            inflight: 0,
            sent: HashSet::new(),
            failures: 0,
            decks: 0,
            wall: 0.0,
            err: None,
            since: None,
        })
        .collect();
    for (h, host) in hosts.iter_mut().enumerate() {
        if let Err(e) = connect(host, h, d, s, &tx, &staging) {
            warn(host, &e);
            host.err = Some(e);
            host.state = HState::Dropped;
        }
    }
    let mut local_pending: VecDeque<usize> = local_q.into();
    let mut recheck = false;

    let mut results: Vec<Option<(Done, String)>> = (0..n).map(|_| None).collect();
    let mut running: Vec<Vec<u64>> = vec![Vec::new(); n];
    let mut failed_on: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); n];
    let mut attempts: HashMap<u64, Attempt> = HashMap::new();
    let mut next_unit: u64 = 1;
    let mut at = 0;
    let mut code = 0;
    let mut stop: Option<i32> = None;
    // `--jobs-report` rows, written at the end: a duplicate that differs (exit 70) may arrive
    // after its deck was printed (the report said 0 while the batch exited 70)
    let mut report: Vec<Option<ReportRow>> = (0..n).map(|_| None).collect();
    // decks whose duplicate run differed (possibly before the deck's turn to be printed)
    let mut differed = vec![false; n];

    loop {
        // print finished decks in deck order
        while at < n {
            let Some((r, host)) = results[at].as_ref() else {
                break;
            };
            let c = match d.sink {
                None => print_result(&d.decks[at], r),
                Some(_) if r.kind == 0 => i32::try_from(r.code).unwrap_or(70),
                Some(_) => 70,
            };
            if code == 0 {
                code = c;
            }
            report[at] = Some(ReportRow {
                host: host.clone(),
                wall: r.wall,
                code: if differed[at] { 70 } else { c },
            });
            at += 1;
        }
        if at >= n || stop.is_some() {
            break;
        }
        // decks that cannot run remotely: in this process, one at a time (the loop blocks
        // meanwhile; such decks are errors that end at load time)
        if let Some(i) = local_pending.pop_front() {
            if let Some(s) = d.sink {
                s.started(i, IN_PROCESS);
            }
            let (err, c) = (d.local)(i);
            let mut r = Done {
                kind: 0,
                code: i64::from(c),
                stderr: err,
                stdout: vec![],
                note: String::new(),
                wall: 0.0,
                files: vec![],
                own: None,
            };
            deliver(d, i, &mut r, IN_PROCESS);
            results[i] = Some((r, IN_PROCESS.into()));
            continue;
        }
        // queued decks no remaining host may take (each failed there or was dropped): here
        // (with no host left at all they fail below instead)
        let any_host = hosts.iter().any(Host::alive);
        if std::mem::take(&mut recheck) && any_host {
            let before = local_pending.len();
            queue.retain(|&i| {
                let ok = (0..hosts.len()).any(|h| hosts[h].alive() && !failed_on[i].contains(&h));
                if !ok {
                    local_pending.push_back(i);
                }
                ok
            });
            if local_pending.len() > before {
                continue;
            }
        }
        // fill free slots
        let mut alive: Vec<usize> = (0..hosts.len())
            .filter(|&h| hosts[h].state == HState::Ready)
            .collect();
        let open: Vec<(usize, f64, f64)> = attempts
            .values()
            .map(|a| (a.host, work[a.deck], a.start.elapsed().as_secs_f64()))
            .collect();
        let (speeds, known) = learned_speeds(hosts.iter().map(|h| (h.speed, &h.runs)), &open);
        let starting = hosts
            .iter()
            .any(|h| h.alive() && matches!(h.state, HState::Hello | HState::Probe));
        if !alive.is_empty() {
            let since = first_ready.get_or_insert_with(Instant::now).elapsed();
            // remembered seconds are those at probe speed 1
            let speed = |h: usize| d.estimates.map_or(hosts[h].speed, |_| 1.0);
            let slots = (alive.iter()).map(|&h| hosts[h].places as f64 * speed(h));
            if starting && expected > 0.0 && since.as_secs_f64() < start_wait(expected, slots.sum())
            {
                alive.clear();
            }
        }
        // fastest first: a fast host's free slots take the decks before a slow one is asked
        alive.sort_by(|&a, &b| speeds[b].total_cmp(&speeds[a]).then(a.cmp(&b)));
        let caps: Vec<Option<Cap>> = hosts
            .iter()
            .zip(&speeds)
            .map(|(x, &speed)| {
                (x.state == HState::Ready).then_some(Cap {
                    speed,
                    slots: x.places,
                })
            })
            .collect();
        for &h in &alive {
            while hosts[h].inflight < hosts[h].places {
                let rest = running_work(
                    attempts.values().map(|a| {
                        (
                            a.host,
                            work[a.deck],
                            a.start.elapsed().as_secs_f64(),
                            speeds[a.host],
                        )
                    }),
                    known,
                );
                let ok = |i: usize, g: usize| !failed_on[i].contains(&g) && results[i].is_none();
                let pick = match take_deck(&mut queue, &work, &caps, h, &rest, ok) {
                    Take::Deck(i) => Some(i),
                    Take::Left => None,
                    Take::Nothing => {
                        pick_duplicate(&attempts, &running, &results, &failed_on, &speeds, h)
                    }
                };
                let Some(i) = pick else { break };
                let unit = next_unit;
                next_unit += 1;
                staging
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(unit, d.decks[i].clone());
                attempts.insert(
                    unit,
                    Attempt {
                        deck: i,
                        host: h,
                        start: Instant::now(),
                        missing_rounds: 0,
                    },
                );
                running[i].push(unit);
                hosts[h].inflight += 1;
                if let Some(s) = d.sink {
                    s.started(i, &hosts[h].spec.name());
                }
                match (&hosts[h].here, d.in_process) {
                    (Some(here), Some(p)) => {
                        run_here(s, p, h, hosts[h].epoch, i, unit, here.clone(), tx.clone())
                    }
                    _ => send_run(&hosts[h], unit, bundles[i].as_ref().expect("planned")),
                }
            }
        }
        // nothing can make progress any more: the remaining decks fail
        let any_host = hosts.iter().any(Host::alive);
        if !any_host {
            for i in at..n {
                if results[i].is_none() && running[i].is_empty() {
                    let mut r = Done {
                        kind: 0,
                        code: 4,
                        stderr: format!(
                            "fastspice: {}: no worker host left to run the deck\n",
                            d.decks[i].display()
                        )
                        .into_bytes(),
                        stdout: vec![],
                        note: String::new(),
                        wall: 0.0,
                        files: vec![],
                        own: None,
                    };
                    deliver(d, i, &mut r, "");
                    results[i] = Some((r, String::new()));
                }
            }
            continue;
        }
        let ev = match d.sink {
            None => match rx.recv() {
                Ok(ev) => ev,
                Err(_) => break,
            },
            Some(s) => match rx.recv_timeout(SINK_POLL) {
                Ok(ev) => ev,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if s.cancelled() {
                        stop = Some(130);
                    }
                    // as the answers to `PING` do for a worker
                    if looked.elapsed() >= wire::PING_EVERY {
                        looked = Instant::now();
                        for x in &mut hosts {
                            if let Some(p) = x.here.as_ref().map(|y| y.share.places()) {
                                x.set_places(p);
                            }
                        }
                    }
                    continue;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            },
        };
        match ev {
            Ev::Hello(h, g, info) if g == hosts[h].epoch => {
                if let Some(m) = info.other_build(&hosts[h].spec) {
                    if !hosts[h].alive() {
                        give_up(&mut hosts[h], m);
                        continue;
                    }
                    eprintln!("fastspice: {m}");
                    stop = Some(2);
                    continue;
                }
                hosts[h].slots = info
                    .slots
                    .max(1)
                    .min(hosts[h].spec.jobs.unwrap_or(usize::MAX));
                hosts[h].places = hosts[h].slots;
                hosts[h].state = HState::Probe;
            }
            Ev::Places(h, g, p) if g == hosts[h].epoch => hosts[h].set_places(p),
            Ev::Probed(h, g, secs) if g == hosts[h].epoch => {
                if secs > 0.0 {
                    if !hosts[h].alive() {
                        warn(&hosts[h], "is back and takes decks again");
                    }
                    hosts[h].speed = 1.0 / secs;
                    hosts[h].runs.clear();
                    hosts[h].state = HState::Ready;
                    // What the split works with, once per (re)connection
                    let x = &hosts[h];
                    eprintln!("{}", probe_line(&x.spec.name(), x.slots, x.speed));
                    if let Some(s) = d.sink {
                        s.probed(&x.spec.name(), x.slots, x.speed);
                    }
                } else {
                    recheck = true;
                    lose(
                        &mut hosts,
                        h,
                        "the probe deck failed there",
                        &mut attempts,
                        &mut running,
                        &mut queue,
                        &results,
                        &tx,
                    );
                }
            }
            Ev::Missing(h, g, unit, shas) if g == hosts[h].epoch => {
                let Some(a) = attempts.get_mut(&unit) else {
                    continue;
                };
                a.missing_rounds += 1;
                let b = bundles[a.deck].as_ref().expect("planned");
                if a.missing_rounds > 2 {
                    // the blobs were sent and are still missing: the host cannot store them, or
                    // an input changed since planning
                    let deck = a.deck;
                    recheck = true;
                    host_failure(
                        unit,
                        &format!("{}: inputs cannot be stored there", d.decks[deck].display()),
                        &mut hosts,
                        &mut attempts,
                        &mut running,
                        &mut failed_on,
                        &mut queue,
                        &results,
                        &mut local_pending,
                    );
                    continue;
                }
                let host = &mut hosts[h];
                for s in shas {
                    // a blob already sent for another unit arrives before this RUN (frames are
                    // in order); one that was sent and is still missing goes once more
                    let first = host.sent.insert(s);
                    if (first || a.missing_rounds > 1)
                        && let Some(f) = b.files.iter().find(|f| f.sha == s)
                        && let Some(t) = &host.tx
                    {
                        let _ = t.send(Out::Blob(s, b.source(f), f.size));
                    }
                }
                send_run(host, unit, b);
            }
            Ev::Done(h, g, unit, r) if g == hosts[h].epoch => {
                let Some(a) = attempts.get(&unit) else {
                    remove_files(&r.files);
                    continue;
                };
                let i = a.deck;
                if r.kind == 2 {
                    let msg = format!(
                        "{}: {}{}",
                        d.decks[i].display(),
                        r.note,
                        String::from_utf8_lossy(&r.stderr)
                            .lines()
                            .last()
                            .map(|l| format!(" ({l})"))
                            .unwrap_or_default()
                    );
                    remove_files(&r.files);
                    recheck = true;
                    host_failure(
                        unit,
                        &msg,
                        &mut hosts,
                        &mut attempts,
                        &mut running,
                        &mut failed_on,
                        &mut queue,
                        &results,
                        &mut local_pending,
                    );
                    continue;
                }
                let ah = a.host;
                hosts[ah].failures = 0;
                let seen = (work[i], a.start.elapsed().as_secs_f64());
                hosts[ah].runs.push_back(seen);
                if hosts[ah].runs.len() > 2 * hosts[ah].slots {
                    hosts[ah].runs.pop_front();
                }
                attempts.remove(&unit);
                running[i].retain(|&u| u != unit);
                hosts[ah].inflight -= 1;
                staging
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&unit);
                let name = hosts[h].spec.name();
                match &results[i] {
                    None => {
                        hosts[h].wall += r.wall;
                        if let (0, 0, Some(k)) = (r.kind, r.code, keys[i]) {
                            times.add(k, r.wall * hosts[h].speed);
                        }
                        let mut r = r;
                        if d.sink.is_some() {
                            deliver(d, i, &mut r, &name);
                        } else {
                            r.files = install(&d.decks[i], r.files);
                        }
                        results[i] = Some((r, name));
                        hosts[h].decks += 1;
                    }
                    // the sink took the first result's outputs: nothing to compare with
                    Some(_) if d.sink.is_some() => remove_files(&r.files),
                    Some((first, first_host)) => {
                        if let Some(what) = differs(&d.decks[i], first, &r) {
                            eprintln!(
                                "fastspice: {}: internal error (please report with the deck): \
                                 hosts {first_host} and {name} gave different results ({what}); \
                                 {name}'s outputs kept as {}",
                                d.decks[i].display(),
                                d.decks[i]
                                    .with_extension(format!("{}.*", tag(&name)))
                                    .display()
                            );
                            keep_as(&d.decks[i], &name, r.files);
                            differed[i] = true;
                            if let Some(row) = report[i].as_mut() {
                                row.code = 70;
                            }
                            if code == 0 {
                                code = 70;
                            }
                        } else {
                            remove_files(&r.files);
                        }
                    }
                }
            }
            Ev::Fail(h, g, msg) if g == hosts[h].epoch => {
                if hosts[h].alive() {
                    warn(&hosts[h], &msg);
                }
                hosts[h].err = Some(msg);
            }
            Ev::Refused(h, g, msg) if g == hosts[h].epoch => {
                if !hosts[h].alive() {
                    give_up(&mut hosts[h], msg);
                    continue;
                }
                eprintln!("fastspice: --hosts {}: {msg}", hosts[h].spec.name());
                hosts[h].err = Some(msg);
                hosts[h].state = HState::Dropped;
                stop = Some(2);
            }
            // (`tx`: not one that was given up already)
            Ev::Lost(h, g, why) if g == hosts[h].epoch && hosts[h].tx.is_some() => {
                recheck = true;
                lose(
                    &mut hosts,
                    h,
                    &why,
                    &mut attempts,
                    &mut running,
                    &mut queue,
                    &results,
                    &tx,
                );
            }
            Ev::Reconnect(h) => {
                if matches!(hosts[h].state, HState::Down | HState::Dropped)
                    && let Err(e) = connect(&mut hosts[h], h, d, s, &tx, &staging)
                {
                    warn(&hosts[h], &e);
                    hosts[h].err = Some(e);
                    hosts[h].state = HState::Dropped;
                    recheck = true;
                }
            }
            // an event of an earlier connection
            _ => {}
        }
    }
    times.save();
    // a stopped batch (TLS refusal, interrupt) already said why it ended
    if stop.is_none() {
        no_work_summary(&mut hosts, rx);
    }
    // Per host, the decks whose results count and their summed wall time
    let summary = host_summary(&hosts);
    for s in &summary {
        eprintln!("{}", summary_line(s));
    }
    if let Some(s) = d.sink {
        s.summary(&summary);
    }
    // done: every worker ends (running duplicates are killed by the worker on BYE)
    for h in &mut hosts {
        if let Some(t) = h.tx.take() {
            let _ = t.send(Out::Frame(wire::BYE, vec![]));
        }
        if let Some(x) = h.here.take() {
            x.halt.store(true, Ordering::Relaxed);
        }
    }
    for h in &mut hosts {
        match h.stop.take() {
            // a connection that never answered (past CONNECT_GRACE) runs nothing: stopped, not
            // waited for (a hanging connect would hold the batch's end until its timeout)
            // a host that answered ends on BYE as before (a kill mid-probe made its
            // worker print "Broken pipe" into the batch's stderr)
            Some((mut kill, _)) if h.state == HState::Hello || !h.alive() => kill(),
            Some((_, mut wait)) => wait(),
            None => {}
        }
    }
    // staged files of units that never finished
    for (unit, deck) in staging.lock().unwrap_or_else(|e| e.into_inner()).drain() {
        for ext in OUTPUT_EXTS.iter().chain([&bundle::PY_RESULT_EXT]) {
            let _ = std::fs::remove_file(staged_name(&deck, unit, ext));
        }
        // the FRA raws' names depend on the deck: the staged ones of this unit
        let staged = staged_name(&deck, unit, "");
        if let (Some(dir), Some(stem)) = (staged.parent(), staged.file_name()) {
            let stem = stem.to_string_lossy();
            for (_, p) in bundle::fra_outputs_in(dir, stem.trim_end_matches('.')) {
                let _ = std::fs::remove_file(p);
            }
        }
    }
    if let Some(p) = d.report
        && let Ok(f) = std::fs::File::create(p)
    {
        let _ = write_report(&mut io::BufWriter::new(f), d.decks, &report);
    }
    stop.unwrap_or(code)
}

/// One deck's `--jobs-report` line: the host whose result counts, its wall time, the deck's
/// exit code (70 when a duplicate run differed).
struct ReportRow {
    host: String,
    wall: f64,
    code: i32,
}

/// The `--jobs-report` lines `{i, deck, host, wall, code}` of the decks that finished.
fn write_report(
    w: &mut impl Write,
    decks: &[PathBuf],
    rows: &[Option<ReportRow>],
) -> io::Result<()> {
    for (i, r) in rows.iter().enumerate() {
        if let Some(r) = r {
            writeln!(
                w,
                "{{\"i\":{i},\"deck\":{:?},\"host\":{:?},\"wall\":{:.6},\"code\":{}}}",
                decks[i].display().to_string(),
                r.host,
                r.wall,
                r.code
            )?;
        }
    }
    w.flush()
}

/// The batch can end (every deck done elsewhere, e.g. on `local`) while a host is still
/// connecting, or before its connection error was read, so nothing ever said that it did no
/// work. Here, once per host: errors that arrived but were not handled are warned about; a host
/// that never got ready is named; and one line lists every host that ran no deck because it was
/// unreachable, dropped or never ready (a host that answered but only found no deck left is not
/// a problem and is not listed). A host whose connection is younger than [`CONNECT_GRACE`] gets
/// the rest of it to answer or fail, so a fast batch does not report healthy hosts that were
/// still starting (a 0.3 s batch named `local` and a fake ssh host).
/// How long a host may take to answer `HELLO` before the end-of-batch summary calls it
/// unreachable.
const CONNECT_GRACE: Duration = Duration::from_secs(5);

fn no_work_summary(hosts: &mut [Host], rx: &mpsc::Receiver<Ev>) {
    let pending = |hosts: &[Host]| {
        hosts
            .iter()
            .filter(|h| h.state == HState::Hello && h.err.is_none())
            .filter_map(|h| h.since.map(|t| t + CONNECT_GRACE))
            .max()
    };
    loop {
        let ev = match rx.try_recv() {
            Ok(ev) => ev,
            Err(_) => match pending(hosts).and_then(|t| t.checked_duration_since(Instant::now())) {
                Some(left) => match rx.recv_timeout(left) {
                    Ok(ev) => ev,
                    Err(_) => break,
                },
                None => break,
            },
        };
        match ev {
            // it answered: reachable, only late
            Ev::Hello(h, g, _) if g == hosts[h].epoch => hosts[h].state = HState::Probe,
            Ev::Fail(h, g, why) | Ev::Lost(h, g, why) | Ev::Refused(h, g, why)
                if g == hosts[h].epoch && hosts[h].state != HState::Dropped =>
            {
                if hosts[h].alive() {
                    warn(&hosts[h], &why);
                }
                hosts[h].err = Some(why);
                hosts[h].state = HState::Dropped;
            }
            _ => {}
        }
    }
    let mut idle = Vec::new();
    for h in hosts.iter_mut() {
        if h.decks > 0 || matches!(h.state, HState::Ready | HState::Probe) {
            continue;
        }
        let why = match (&h.state, h.err.take()) {
            (HState::Dropped, Some(e)) => e,
            (HState::Dropped, None) => "dropped".to_string(),
            // its error was warned about when it came
            (_, Some(e)) => format!("not ready when the batch ended; last error: {e}"),
            (_, None) => {
                let w = format!(
                    "no answer {} s after connecting; it did no work",
                    CONNECT_GRACE.as_secs()
                );
                warn(h, &w);
                w
            }
        };
        idle.push(format!("{} ({why})", h.spec.name()));
    }
    if !idle.is_empty() {
        eprintln!(
            "fastspice: --hosts summary: {} host(s) did no work: {}",
            idle.len(),
            idle.join("; ")
        );
    }
}

/// One host's line of the end-of-batch summary: the decks whose results came from it,
/// their summed wall seconds, and that sum per slot (about the host's busy time).
#[derive(Debug, Clone, PartialEq)]
pub struct HostSummary {
    pub host: String,
    pub slots: usize,
    /// 1 / probe seconds per slot (0: never probed).
    pub speed: f64,
    pub decks: usize,
    pub wall: f64,
}

impl HostSummary {
    /// Summed wall seconds per slot.
    pub fn per_slot(&self) -> f64 {
        self.wall / self.slots.max(1) as f64
    }
}

/// The summary rows: every host that was probed or ran a deck, in `--hosts` order.
fn host_summary(hosts: &[Host]) -> Vec<HostSummary> {
    hosts
        .iter()
        .filter(|h| h.speed > 0.0 || h.decks > 0)
        .map(|h| HostSummary {
            host: h.spec.name(),
            slots: h.slots,
            speed: h.speed,
            decks: h.decks,
            wall: h.wall,
        })
        .collect()
}

/// The start line of a probed host: its slots and speed (the split's inputs).
fn probe_line(name: &str, slots: usize, speed: f64) -> String {
    format!(
        "fastspice: --hosts {name}: {slots} slot(s), speed {speed:.3} (probe deck {:.3} s per \
         slot)",
        1.0 / speed
    )
}

/// The end line of a host.
fn summary_line(s: &HostSummary) -> String {
    format!(
        "fastspice: --hosts {}: {} deck(s), {:.3} s wall summed, {:.3} s per slot ({} slot(s), \
         speed {:.3})",
        s.host,
        s.decks,
        s.wall,
        s.per_slot(),
        s.slots,
        s.speed
    )
}

fn warn(h: &Host, msg: &str) {
    eprintln!("fastspice: --hosts {}: {msg}", h.spec.name());
}

/// The front (fast host) or back (slow host) deck of the queue that `ok` accepts.
/// A ready host as the dispatch rule sees it (`None`: not ready).
#[derive(Debug, Clone, Copy)]
struct Cap {
    speed: f64,
    slots: usize,
}

#[derive(Debug, PartialEq)]
enum Take {
    Deck(usize),
    /// Decks this host may run are queued, but each is left to a faster host (finish rule).
    Left,
    /// No queued deck this host may run.
    Nothing,
}

/// Seconds the ready hosts (`slots` together) leave their slots free while another host is still
/// starting. The queue starts with the long decks, and that host may be the faster one. `secs`:
/// the expected seconds of all decks, 0 when unknown (then a wait has nothing to gain). A host
/// that turns out slow, or never answers, costs the batch about this share of its time.
fn start_wait(secs: f64, slots: f64) -> f64 {
    fs_spec::fmin(START_WAIT.0, START_WAIT.1 * secs / slots)
}

/// The deck for a free slot of host `h` (module doc "order" and "finish rule"). `work`: each
/// deck's work; `running`: (host, work still to do) of each running unit (same unit);
/// `ok(i, g)`: host `g` may run deck `i`.
fn take_deck(
    q: &mut VecDeque<usize>,
    work: &[f64],
    caps: &[Option<Cap>],
    h: usize,
    running: &[(usize, f64)],
    ok: impl Fn(usize, usize) -> bool,
) -> Take {
    let Some(me) = caps[h] else {
        return Take::Nothing;
    };
    let max_speed = caps
        .iter()
        .flatten()
        .fold(0.0f64, |m, c| fs_spec::fmax(m, c.speed));
    let faster = |c: &Option<Cap>| c.is_some_and(|c| c.speed > 1.25 * me.speed);
    // when the faster hosts alone would finish each queued deck: their slots (free at the end
    // of their running unit) take the queue front first, each deck the slot that ends it first
    let mut slots: Vec<(f64, f64)> = Vec::new(); // (free at, speed)
    for (g, c) in caps.iter().enumerate() {
        if let Some(c) = c.filter(|_| faster(c)) {
            let busy: Vec<f64> = running
                .iter()
                .filter(|r| r.0 == g)
                .map(|r| r.1 / c.speed)
                .collect();
            let idle = c.slots.saturating_sub(busy.len());
            slots.extend(busy.into_iter().map(|t| (t, c.speed)));
            slots.extend(std::iter::repeat_n((0.0, c.speed), idle));
        }
    }
    let mut ends: Vec<f64> = Vec::with_capacity(q.len());
    for &i in q.iter() {
        let best = slots
            .iter_mut()
            .min_by(|a, b| (a.0 + work[i] / a.1).total_cmp(&(b.0 + work[i] / b.1)));
        ends.push(match best {
            Some(s) => {
                s.0 += work[i] / s.1;
                s.0
            }
            None => f64::INFINITY,
        });
    }
    let leave = |p: usize, i: usize| {
        work[i] / me.speed > ends[p]
            && caps
                .iter()
                .enumerate()
                .any(|(g, c)| g != h && faster(c) && ok(i, g))
    };
    let mut any = false;
    let mut pick = |p: usize, i: usize| {
        if !ok(i, h) {
            return false;
        }
        any = true;
        !leave(p, i)
    };
    let pos = if me.speed >= 0.5 * max_speed {
        q.iter().enumerate().position(|(p, &i)| pick(p, i))
    } else {
        q.iter().enumerate().rposition(|(p, &i)| pick(p, i))
    };
    match pos {
        Some(p) => Take::Deck(q.remove(p).expect("in range")),
        None if any => Take::Left,
        None => Take::Nothing,
    }
}

/// Each deck's work for the dispatch rule: its estimate (seconds) where given, else its byte
/// cost, scaled to seconds by the decks that have both (so both kinds add up).
fn deck_work(cost: &[u64], est: Option<&[Option<f64>]>) -> Vec<f64> {
    let e = |i: usize| {
        est.and_then(|e| e.get(i).copied().flatten())
            .filter(|x| x.is_finite() && *x > 0.0)
    };
    let (mut se, mut sc) = (0.0, 0.0);
    for (i, &c) in cost.iter().enumerate() {
        if let Some(x) = e(i) {
            se += x;
            sc += c as f64;
        }
    }
    let scale = if se > 0.0 && sc > 0.0 { se / sc } else { 1.0 };
    (0..cost.len())
        .map(|i| e(i).unwrap_or(cost[i] as f64 * scale))
        .collect()
}

/// How many finished units a host's probe counts as in [`learned_speeds`], and how far a host's
/// own units must be off before they replace it.
const PROBE_RUNS: f64 = 4.0;
const PROBE_BAND: f64 = 1.3;

/// Each host's speed (work per second of one slot) and whether any unit has finished yet; before
/// that it is the probe's (1 / seconds), good for ratios only. `hosts`: probe speed and the last
/// finished units (work, seconds); `open`: (host, work, seconds so far) of the running units.
///
/// The finished units of all hosts give the seconds per work at probe speed 1. A host's speed is
/// then its probe's times expected / real seconds of its own units, the probe standing for
/// [`PROBE_RUNS`] units of mean work; within [`PROBE_BAND`] the probe's speed stays (work is only
/// an estimate, so small differences are mostly the decks'). A running unit that is already later
/// than expected counts with its time so far: a host that stalls loses its speed before its units
/// end.
fn learned_speeds<'a>(
    hosts: impl Iterator<Item = (f64, &'a VecDeque<(f64, f64)>)> + Clone,
    open: &[(usize, f64, f64)],
) -> (Vec<f64>, bool) {
    let (mut work, mut secs, mut n) = (0.0, 0.0, 0.0);
    for (probe, runs) in hosts.clone() {
        for &(w, t) in runs {
            work += w;
            secs += t * probe;
            n += 1.0;
        }
    }
    let per_work = secs / work;
    if !(per_work.is_finite() && per_work > 0.0) {
        return (hosts.map(|(probe, _)| probe).collect(), false);
    }
    let speeds = hosts.enumerate().map(|(h, (probe, runs))| {
        if probe <= 0.0 {
            return 0.0;
        }
        let expected = |w: f64| w * per_work / probe;
        let prior = expected(PROBE_RUNS * work / n);
        let late = open.iter().filter(|u| u.0 == h && u.2 > expected(u.1));
        let (e, t) = runs
            .iter()
            .copied()
            .chain(late.map(|u| (u.1, u.2)))
            .fold((prior, prior), |(e, t), (w, s)| (e + expected(w), t + s));
        let off = e / t;
        let stays = off < PROBE_BAND && off * PROBE_BAND > 1.0;
        probe / per_work * if stays { 1.0 } else { off }
    });
    (speeds.collect(), true)
}

/// The work the running units still have to do: a unit's work less what its host did in the
/// time it has run (`known`: at its [`learned_speeds`]); all of it before any unit finished.
/// `units`: (host, work, seconds run, host speed) -> (host, work left).
fn running_work(
    units: impl Iterator<Item = (usize, f64, f64, f64)>,
    known: bool,
) -> Vec<(usize, f64)> {
    units
        .map(|(h, w, secs, speed)| {
            let done = if known { secs * speed } else { 0.0 };
            (h, fs_spec::fmax(w - done, 0.0))
        })
        .collect()
}

/// A unit worth running a second time on host `h` (the queue is empty): the oldest running on
/// another host whose speed is at most 1.25x this one's, not yet duplicated.
fn pick_duplicate(
    attempts: &HashMap<u64, Attempt>,
    running: &[Vec<u64>],
    results: &[Option<(Done, String)>],
    failed_on: &[BTreeSet<usize>],
    speeds: &[f64],
    h: usize,
) -> Option<usize> {
    attempts
        .values()
        .filter(|a| {
            a.host != h
                && running[a.deck].len() == 1
                && results[a.deck].is_none()
                && !failed_on[a.deck].contains(&h)
                && speeds[a.host] <= 1.25 * speeds[h]
        })
        .min_by_key(|a| (a.start, a.deck))
        .map(|a| a.deck)
}

fn send_run(h: &Host, unit: u64, b: &Bundle) {
    let mut e = Enc::default();
    e.u64(unit);
    b.encode(&mut e);
    if let Some(t) = &h.tx {
        let _ = t.send(Out::Frame(wire::RUN, e.0));
    }
}

/// A unit failed for its host's reasons: it runs elsewhere (or here once every host failed it).
#[allow(clippy::too_many_arguments)]
fn host_failure(
    unit: u64,
    msg: &str,
    hosts: &mut [Host],
    attempts: &mut HashMap<u64, Attempt>,
    running: &mut [Vec<u64>],
    failed_on: &mut [BTreeSet<usize>],
    queue: &mut VecDeque<usize>,
    results: &[Option<(Done, String)>],
    local: &mut VecDeque<usize>,
) {
    let Some(a) = attempts.remove(&unit) else {
        return;
    };
    let (i, h) = (a.deck, a.host);
    hosts[h].inflight -= 1;
    running[i].retain(|&u| u != unit);
    failed_on[i].insert(h);
    warn(
        &hosts[h],
        &format!("host failure: {msg}; the deck runs elsewhere"),
    );
    if results[i].is_some() || !running[i].is_empty() {
        return;
    }
    let usable = (0..hosts.len()).any(|x| hosts[x].alive() && !failed_on[i].contains(&x));
    if usable && failed_on[i].len() < MAX_UNIT_HOST_FAILURES {
        queue.push_front(i);
    } else {
        local.push_back(i);
    }
}

/// A dropped host that came back as one that cannot be used: the others go on without it.
fn give_up(host: &mut Host, why: String) {
    warn(host, &format!("{why}; not tried again"));
    host.err = Some(why);
    host.tx = None;
    if let Some((mut kill, _)) = host.stop.take() {
        kill();
    }
    host.state = HState::Dropped;
}

/// Host `h`'s connection ended: its units are requeued, it is tried again after a [`pause`].
#[allow(clippy::too_many_arguments)]
fn lose(
    hosts: &mut [Host],
    h: usize,
    why: &str,
    attempts: &mut HashMap<u64, Attempt>,
    running: &mut [Vec<u64>],
    queue: &mut VecDeque<usize>,
    results: &[Option<(Done, String)>],
    tx: &mpsc::Sender<Ev>,
) {
    let lost: Vec<u64> = attempts
        .iter()
        .filter(|(_, a)| a.host == h)
        .map(|(&u, _)| u)
        .collect();
    let mut again = 0;
    for u in lost {
        let a = attempts.remove(&u).expect("listed");
        running[a.deck].retain(|&x| x != u);
        if results[a.deck].is_none() && running[a.deck].is_empty() {
            queue.push_front(a.deck);
            again += 1;
        }
    }
    let host = &mut hosts[h];
    let was_out = !host.alive();
    host.err = Some(why.to_string());
    host.inflight = 0;
    host.tx = None;
    host.sent.clear();
    if let Some((mut kill, _)) = host.stop.take() {
        kill();
    }
    host.failures += 1;
    host.state = if host.failures < MAX_HOST_FAILURES {
        HState::Down
    } else {
        HState::Dropped
    };
    // a try that failed is not told
    if !was_out {
        warn(host, &self::lost(why, again, "deck", host.failures));
    }
    let tx = tx.clone();
    let pause = pause(host.failures);
    std::thread::spawn(move || {
        std::thread::sleep(pause);
        let _ = tx.send(Ev::Reconnect(h));
    });
}

/// The mean seconds of the probe deck, run once per slot of an [`InProcess`] host at the same
/// time (as `remote`'s); `None` if one failed.
fn probe_here(p: InProcess<'_>, slots: usize, halt: &AtomicBool) -> Option<f64> {
    let dir = fs_spec::tempdir::TempDir::new("fastspice-probe");
    let deck = dir.path().join("probe.net");
    std::fs::write(&deck, crate::remote::PROBE_DECK).ok()?;
    let one = || {
        let t = Instant::now();
        let r = (p.run)(Local::Probe(&deck), halt, &|_| {});
        (r.code == 0).then(|| t.elapsed().as_secs_f64())
    };
    std::thread::scope(|s| {
        let runs: Vec<_> = (0..slots)
            .map(|_| {
                std::thread::Builder::new()
                    .stack_size(p.stack)
                    .spawn_scoped(s, one)
            })
            .collect();
        let secs: Option<Vec<f64>> = runs
            .into_iter()
            .map(|r| r.ok()?.join().ok().flatten())
            .collect();
        secs.map(|v| v.iter().sum::<f64>() / slots as f64)
    })
}

/// Run deck `i` as unit `unit` on a thread for the [`InProcess`] host `h`; it ends as a worker's
/// unit does, with [`Ev::Done`].
#[allow(clippy::too_many_arguments)]
fn run_here<'s>(
    s: &'s Scope<'s, '_>,
    p: InProcess<'s>,
    h: usize,
    epoch: u32,
    i: usize,
    unit: u64,
    here: Arc<Here>,
    tx: mpsc::Sender<Ev>,
) {
    let done = |kind, note| Done {
        kind,
        code: 0,
        stderr: vec![],
        stdout: vec![],
        note,
        wall: 0.0,
        files: vec![],
        own: None,
    };
    let back = tx.clone();
    // as a large deck until it tells its size
    here.change(|n| *n = (n.0 + 1, n.1 + HEAVY_BYTES));
    let over = here.clone();
    let spawned = std::thread::Builder::new()
        .name(format!("fastspice-{unit}"))
        .stack_size(p.stack)
        .spawn_scoped(s, move || {
            let t = Instant::now();
            let held = std::cell::Cell::new(HEAVY_BYTES);
            let tell = |k: usize, bytes: u64| {
                let old = held.replace(bytes);
                let now = here.change(|n| *n = (n.0 - k, n.1 - old + bytes));
                let _ = tx.send(Ev::Places(h, epoch, now));
            };
            let r = (p.run)(Local::Deck { i, unit }, &here.halt, &|bytes| tell(0, bytes));
            tell(1, 0);
            let r = Done {
                code: i64::from(r.code),
                stderr: r.stderr,
                wall: t.elapsed().as_secs_f64(),
                files: r.files,
                own: Some(r.own),
                ..done(0, String::new())
            };
            let _ = tx.send(Ev::Done(h, epoch, unit, r));
        });
    if let Err(e) = spawned {
        over.change(|n| *n = (n.0 - 1, n.1 - HEAVY_BYTES));
        let e = format!("cannot start a thread: {e}");
        let _ = back.send(Ev::Done(h, epoch, unit, done(2, e)));
    }
}

/// How the listening worker at `addr` is to be met; `first`: with the warning about none.
pub(crate) fn client_auth(
    addr: &str,
    fp: Option<&String>,
    no_auth: bool,
    first: bool,
) -> Result<crate::tls::ClientAuth, String> {
    if no_auth {
        if first {
            eprintln!("{}", crate::tcp::no_auth_warning(addr));
        }
        return Ok(crate::tls::ClientAuth::NoAuth);
    }
    let me = crate::tls::local().map_err(|e| format!("TLS identity: {e}"))?;
    let fp = fp.cloned().ok_or("a pinned tcp host needs fp=")?;
    Ok(crate::tls::ClientAuth::Pinned { fp, me })
}

/// Start host `h`'s worker and its reader and writer threads; `HELLO` and `PROBE` are sent.
fn connect<'s>(
    host: &mut Host,
    h: usize,
    d: &'s Dist<'_>,
    s: &'s Scope<'s, '_>,
    tx: &mpsc::Sender<Ev>,
    staging: &Staging,
) -> Result<(), String> {
    type Stop = Box<dyn FnMut() + Send>;
    host.since = Some(Instant::now());
    if let (Via::Local, Some(p)) = (&host.spec.via, d.in_process) {
        host.epoch += 1;
        host.slots = host.spec.jobs.unwrap_or(p.slots).max(1);
        host.places = host.slots;
        host.inflight = 0;
        host.state = HState::Probe;
        let here = Arc::new(Here {
            halt: AtomicBool::new(false),
            share: Share::join(crate::remote::default_cache().as_deref(), host.slots),
            now: Mutex::default(),
        });
        host.here = Some(here.clone());
        let (epoch, slots, tx) = (host.epoch, host.slots, tx.clone());
        s.spawn(move || {
            let secs = probe_here(p, slots, &here.halt).unwrap_or(-1.0);
            let _ = tx.send(Ev::Places(h, epoch, here.share.places()));
            let _ = tx.send(Ev::Probed(h, epoch, secs));
        });
        return Ok(());
    }
    let (otx, orx) = mpsc::channel::<Out>();
    let tx = tx.clone();
    let rtx = tx.clone();
    let staging = staging.clone();
    let read = move |stdout: Box<dyn Read + Send>, epoch: u32| {
        let why = match reader(stdout, h, epoch, &tx, &staging) {
            Ok(()) => "the worker ended".to_string(),
            Err(e) => format!("connection lost ({e})"),
        };
        let _ = tx.send(Ev::Lost(h, epoch, why));
    };
    let (kill, wait): (Stop, Stop) = if let Via::Tcp {
        addr, fp, no_auth, ..
    } = &host.spec.via
    {
        let auth = client_auth(addr, fp.as_ref(), *no_auth, host.epoch == 0)?;
        host.epoch += 1;
        let epoch = host.epoch;
        // connect off the event loop; a kill before the socket exists closes it on arrival
        let t = crate::transport::Tcp {
            addr: addr.clone(),
            auth,
        };
        let slot: Arc<Mutex<Option<Stop>>> = Arc::new(Mutex::new(None));
        let killed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (s2, k2) = (Arc::clone(&slot), Arc::clone(&killed));
        std::thread::spawn(move || {
            use crate::transport::Transport;
            let c = match t.start() {
                Ok(c) => c,
                Err(e) => {
                    // a TLS refusal stops the batch; a failed connect is a host failure,
                    // retried with backoff by Lost
                    if let Some(m) = crate::tls::refusal(&e) {
                        let _ = rtx.send(Ev::Refused(h, epoch, m));
                        return;
                    }
                    return read(Box::new(FailRead(e)), epoch);
                }
            };
            let Conn { to, from, kill, .. } = c;
            {
                let mut g = s2.lock().unwrap_or_else(|e| e.into_inner());
                let mut kill = kill;
                if k2.load(std::sync::atomic::Ordering::SeqCst) {
                    kill();
                    return;
                }
                *g = Some(kill);
            }
            std::thread::spawn(move || writer(to, orx));
            read(from, epoch);
        });
        (
            Box::new(move || {
                killed.store(true, std::sync::atomic::Ordering::SeqCst);
                if let Some(k) = slot.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
                    k();
                }
            }),
            Box::new(|| {}),
        )
    } else {
        let mut cmd = worker_command(&host.spec, &d.ssh, d.exe)?;
        if let (Via::Local, Some(f)) = (&host.spec.via, crate::model_cache::for_hosts(d.args).1) {
            cmd.env(crate::model_cache::VAR, f);
        }
        let Conn {
            to: stdin,
            from: stdout,
            kill,
            wait,
        } = Conn::spawn(cmd).map_err(|e| format!("cannot start the worker: {e}"))?;
        host.epoch += 1;
        let epoch = host.epoch;
        std::thread::spawn(move || writer(stdin, orx));
        std::thread::spawn(move || read(stdout, epoch));
        (kill, wait)
    };
    let mut e = Enc::default();
    e.str(wire::PROTO);
    let _ = otx.send(Out::Frame(wire::HELLO, e.0));
    let _ = otx.send(Out::Frame(wire::PROBE, vec![]));
    host.tx = Some(otx);
    host.stop = Some((kill, wait));
    host.state = HState::Hello;
    host.inflight = 0;
    host.sent.clear();
    Ok(())
}

/// A reader whose first read fails with a connect error (so it reports as a lost link).
struct FailRead(io::Error);

impl Read for FailRead {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        let e = std::mem::replace(&mut self.0, io::Error::other("closed"));
        Err(io::Error::new(e.kind(), format!("cannot connect: {e}")))
    }
}

pub(crate) fn writer(stdin: Box<dyn Write + Send>, rx: mpsc::Receiver<Out>) {
    let mut w = io::BufWriter::with_capacity(1 << 16, stdin);
    let send = |w: &mut io::BufWriter<Box<dyn Write + Send>>, m: Out| -> io::Result<()> {
        match m {
            Out::Frame(k, p) => wire::write_frame(w, k, &p),
            Out::Blob(sha, from, size) => {
                let mut m = Enc::default();
                m.sha(&sha);
                wire::write_bulk_head(w, wire::BLOB, &m.0, size)?;
                // the frame length is fixed: a file that shrank since planning is padded (the
                // worker's hash check refuses it)
                let got = match from {
                    bundle::Source::Text(t) => io::copy(&mut &t[..], w)?,
                    bundle::Source::File(path) => match std::fs::File::open(&path) {
                        Ok(f) => io::copy(&mut f.take(size), w)?,
                        Err(_) => 0,
                    },
                };
                io::copy(&mut io::repeat(0).take(size - got), w)?;
                Ok(())
            }
        }
    };
    // what is queued goes out in one write; the end of the channel closes the worker's stdin
    loop {
        // fsbatch-2 heartbeat: an idle link carries a PING every PING_EVERY
        let m = match rx.recv_timeout(wire::PING_EVERY) {
            Ok(m) => m,
            Err(mpsc::RecvTimeoutError::Timeout) => Out::Frame(wire::PING, vec![]),
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        };
        let mut r = send(&mut w, m);
        while r.is_ok() {
            match rx.try_recv() {
                Ok(m) => r = send(&mut w, m),
                Err(_) => break,
            }
        }
        if r.and_then(|()| w.flush()).is_err() {
            break;
        }
    }
}

/// The end of an answer: the runs this batch may have there now.
pub(crate) fn places(d: &mut Dec<'_>) -> io::Result<Places> {
    Ok((d.u32()? as usize, d.u32()? as usize))
}

fn reader(
    stdout: impl Read,
    h: usize,
    epoch: u32,
    tx: &mpsc::Sender<Ev>,
    staging: &Staging,
) -> io::Result<()> {
    let mut r = BufReader::with_capacity(1 << 16, stdout);
    loop {
        let Some((kind, len)) = wire::read_head(&mut r)? else {
            return Ok(());
        };
        if kind == wire::R_FILE {
            return Err(io::Error::other("R_FILE without R_DONE"));
        }
        let p = wire::read_payload(&mut r, len)?;
        let mut d = Dec(&p);
        let ev = match kind {
            wire::R_PONG => Ev::Places(h, epoch, places(&mut d)?),
            wire::R_HELLO => Ev::Hello(h, epoch, Info::read(&mut d)?),
            wire::R_PROBED => {
                let secs = d.f64()?;
                let _ = tx.send(Ev::Places(h, epoch, places(&mut d)?));
                Ev::Probed(h, epoch, secs)
            }
            wire::R_MISSING => {
                let unit = d.u64()?;
                let k = d.u32()? as usize;
                if k > d.rest() / 32 {
                    return Err(io::Error::other("R_MISSING count"));
                }
                let shas = (0..k).map(|_| d.sha()).collect::<io::Result<Vec<_>>>()?;
                Ev::Missing(h, epoch, unit, shas)
            }
            wire::R_FAIL => Ev::Fail(h, epoch, d.str()?),
            wire::R_DONE => {
                let unit = d.u64()?;
                let mut done = Done {
                    kind: d.u8()?,
                    code: d.i64()?,
                    stderr: d.bytes()?,
                    stdout: d.bytes()?,
                    note: d.str()?,
                    wall: d.f64()?,
                    files: vec![],
                    own: None,
                };
                let nfiles = d.u32()?;
                let _ = tx.send(Ev::Places(h, epoch, places(&mut d)?));
                let deck = staging
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&unit)
                    .cloned();
                for _ in 0..nfiles {
                    let Some((k, len)) = wire::read_head(&mut r)? else {
                        return Err(io::ErrorKind::UnexpectedEof.into());
                    };
                    if k != wire::R_FILE {
                        return Err(io::Error::other("R_DONE without its R_FILE frames"));
                    }
                    let (meta, bulk) = wire::read_bulk_meta(&mut r, len)?;
                    let mut m = Dec(&meta);
                    let (u, ext) = (m.u64()?, m.str()?);
                    let ok = u == unit && bundle::is_output_ext(&ext);
                    match (&deck, ok) {
                        (Some(deck), true) => {
                            let dest = staged_name(deck, unit, &ext);
                            let w = std::fs::File::create(&dest).and_then(|f| {
                                let mut f = io::BufWriter::new(f);
                                let n = io::copy(&mut (&mut r).take(bulk), &mut f)?;
                                f.flush()?;
                                if n == bulk {
                                    Ok(())
                                } else {
                                    Err(io::ErrorKind::UnexpectedEof.into())
                                }
                            });
                            if let Err(e) = w {
                                let _ = std::fs::remove_file(&dest);
                                remove_files(&done.files);
                                return Err(e);
                            }
                            done.files.push((ext, dest));
                        }
                        // a unit nobody waits for, or a name outside the output set
                        _ => wire::skip(&mut r, bulk)?,
                    }
                }
                Ev::Done(h, epoch, unit, done)
            }
            k => return Err(io::Error::other(format!("unexpected frame kind {k}"))),
        };
        if tx.send(ev).is_err() {
            return Ok(());
        }
    }
}

fn remove_files(f: &[(String, PathBuf)]) {
    for (_, p) in f {
        let _ = std::fs::remove_file(p);
    }
}

/// Move the staged outputs to `<deck>.<ext>`; the installed list (for later comparisons).
fn install(deck: &Path, files: Vec<(String, PathBuf)>) -> Vec<(String, PathBuf)> {
    files
        .into_iter()
        .map(|(ext, p)| {
            let dest = deck.with_extension(&ext);
            // Windows: rename does not replace an existing file in every case
            if std::fs::rename(&p, &dest).is_err() {
                let _ = std::fs::remove_file(&dest);
                let _ = std::fs::rename(&p, &dest);
            }
            (ext, dest)
        })
        .collect()
}

fn tag(host: &str) -> String {
    host.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn keep_as(deck: &Path, host: &str, files: Vec<(String, PathBuf)>) {
    for (ext, p) in files {
        let _ = std::fs::rename(&p, deck.with_extension(format!("{}.{ext}", tag(host))));
    }
}

/// `None` if `b` is the result of `a` (exit, stderr, stdout, masked outputs), else what differs.
fn differs(deck: &Path, a: &Done, b: &Done) -> Option<String> {
    if (a.kind, a.code) != (b.kind, b.code) {
        return Some(format!("exit {} vs {}", a.code, b.code));
    }
    if a.stderr != b.stderr {
        return Some("stderr".into());
    }
    if a.stdout != b.stdout {
        return Some("stdout".into());
    }
    let exts = |f: &[(String, PathBuf)]| f.iter().map(|x| x.0.clone()).collect::<BTreeSet<_>>();
    if exts(&a.files) != exts(&b.files) {
        return Some("output set".into());
    }
    for (ext, pb) in &b.files {
        let pa = deck.with_extension(ext);
        match same_masked(ext, &pa, pb) {
            Ok(true) => {}
            Ok(false) => return Some(format!(".{ext}")),
            Err(e) => return Some(format!(".{ext}: {e}")),
        }
    }
    None
}

/// Whether two output files are equal after [`bundle::masked`], streaming (a raw of several GB
/// or a long log never sits in memory): a `log` line by line without the masked lines, a `raw`
/// header the same way and then its binary part as bytes, `stats.json` (small) masked in
/// memory, any other output as bytes (a log over 16 MiB was compared unmasked before).
fn same_masked(ext: &str, a: &Path, b: &Path) -> io::Result<bool> {
    let ext = bundle::ext_kind(ext);
    let mut fa = BufReader::new(std::fs::File::open(a)?);
    let mut fb = BufReader::new(std::fs::File::open(b)?);
    match ext {
        "raw" | "log" => {
            let (mut la, mut lb) = (Vec::new(), Vec::new());
            loop {
                let ta = kept_u16_line(&mut fa, ext, &mut la)?;
                kept_u16_line(&mut fb, ext, &mut lb)?;
                if bundle::os_free_line(ext, &la) != bundle::os_free_line(ext, &lb) {
                    return Ok(false);
                }
                if la.is_empty() {
                    return Ok(true);
                }
                if ext == "raw" && (ta.starts_with("Binary:") || ta.starts_with("Values:")) {
                    return stream_eq(&[], &mut fa, &[], &mut fb);
                }
            }
        }
        "stats.json" => {
            let (mut ba, mut bb) = (Vec::new(), Vec::new());
            fa.read_to_end(&mut ba)?;
            fb.read_to_end(&mut bb)?;
            Ok(bundle::masked(ext, &ba) == bundle::masked(ext, &bb))
        }
        _ => stream_eq(&[], &mut fa, &[], &mut fb),
    }
}

/// The next UTF-16LE line of `r` that [`bundle::masked_line`] keeps, into `out` (with its
/// newline; empty at the end of the file); returns its text.
fn kept_u16_line(r: &mut impl Read, ext: &str, out: &mut Vec<u8>) -> io::Result<String> {
    loop {
        out.clear();
        let mut u = [0u8; 2];
        loop {
            let n = read_full(r, &mut u)?;
            out.extend_from_slice(&u[..n]);
            if n < 2 || u == [b'\n', 0] {
                break;
            }
        }
        let t = bundle::u16_text(out);
        if out.is_empty() || !bundle::masked_line(ext, &t) {
            return Ok(t);
        }
    }
}

fn stream_eq(pa: &[u8], a: &mut impl Read, pb: &[u8], b: &mut impl Read) -> io::Result<bool> {
    let mut ca = pa.chain(a);
    let mut cb = pb.chain(b);
    let mut ba = vec![0u8; 1 << 16];
    let mut bb = vec![0u8; 1 << 16];
    loop {
        let na = read_full(&mut ca, &mut ba)?;
        let nb = read_full(&mut cb, &mut bb)?;
        if na != nb || ba[..na] != bb[..nb] {
            return Ok(false);
        }
        if na == 0 {
            return Ok(true);
        }
    }
}

fn read_full(r: &mut impl Read, buf: &mut [u8]) -> io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match r.read(&mut buf[n..])? {
            0 => break,
            k => n += k,
        }
    }
    Ok(n)
}

/// Print a deck's result as the serial batch would; its exit code.
fn print_result(deck: &Path, r: &Done) -> i32 {
    let mut e = io::stderr().lock();
    let _ = e.write_all(&r.stderr);
    if !r.stdout.is_empty() {
        let _ = io::stdout().lock().write_all(&r.stdout);
    }
    match r.kind {
        0 => i32::try_from(r.code).unwrap_or(70),
        _ => {
            let _ = writeln!(
                e,
                "fastspice: {}: internal error (please report with the deck): {}",
                deck.display(),
                r.note
            );
            70
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tcp_hosts_syntax() {
        let fp = format!("sha256:{}", "0f".repeat(32));
        let h = parse_hosts(
            &format!("tcp://box?fp={fp}&jobs=3, tcp://10.0.0.2:9?auth=none, tcp://[::1]")
                .replace("tcp://[::1]", "tcp://[::1]?auth=none"),
        )
        .unwrap();
        assert_eq!(
            h[0].via,
            Via::Tcp {
                addr: "box:47800".into(),
                fp: Some(fp.clone()),
                no_auth: false
            }
        );
        assert_eq!(h[0].jobs, Some(3));
        assert_eq!(
            h[1].via,
            Via::Tcp {
                addr: "10.0.0.2:9".into(),
                fp: None,
                no_auth: true
            }
        );
        assert_eq!(h[2].name(), "[::1]:47800");
        for bad in [
            "tcp://box",
            "tcp://box?fp=sha256:12",
            &format!("tcp://box?fp={fp}&auth=none"),
            "tcp://box?auth=none&bin=/x",
            "tcp://box?auth=none&identity=k",
            "tcp://u@box?auth=none",
            "tcp://box:x?auth=none",
            "tcp://::1?auth=none",
            "tcp://?auth=none",
            "ssh://box?fp=sha256:00",
        ] {
            assert!(parse_hosts(bad).is_err(), "{bad}");
        }
        assert!(worker_command(&h[0], &["ssh".into()], Path::new("x")).is_err());
    }

    #[test]
    fn a_dropped_host_is_tried_again() {
        let secs: Vec<f32> = (1..8).map(|n| pause(n).as_secs_f32()).collect();
        assert_eq!(secs, [1.0, 2.0, 10.0, 20.0, 40.0, 60.0, 60.0]);
        assert_eq!(pause(u32::MAX).as_secs(), 60);
        assert_eq!(lost("gone", 0, "deck", 2), "gone; reconnecting");
        let m = lost("gone", 4, "run", 3);
        assert!(m.starts_with("gone; 4 run(s) under way there are done again; dropped after 3"));
    }

    #[test]
    fn hosts_syntax() {
        let h = parse_hosts("local?jobs=2, ssh://me@box:2222?bin=/opt/fs&mem=4096,b2 # x").unwrap();
        assert_eq!(h.len(), 3);
        assert_eq!((h[0].via.clone(), h[0].jobs), (Via::Local, Some(2)));
        assert_eq!(
            h[1].via,
            Via::Ssh {
                target: "me@box".into(),
                port: Some(2222),
                identity: None
            }
        );
        assert_eq!((h[1].bin.as_str(), h[1].mem), ("/opt/fs", Some(4096)));
        assert_eq!(h[2].name(), "b2");
        // f: the deck priority of a host, passed to its worker
        let q = parse_host("ssh://box?qos=Background&jobs=2").unwrap();
        assert_eq!(q.qos, Some(crate::qos::Class::Background));
        assert_eq!(
            remote_command(&q).unwrap(),
            "'fastspice' 'worker' '--jobs' '2' '--qos' 'background'"
        );
        for bad in ["h?qos=low", "tcp://10.0.0.2?auth=none&qos=utility"] {
            assert!(parse_hosts(bad).is_err(), "{bad}");
        }
        for bad in [
            "",
            "ssh://",
            "-oProxyCommand=x",
            "local?jobs=0",
            "a?zz=1",
            "a:x",
            "local?identity=k",
            "h?os=win",
        ] {
            assert!(parse_hosts(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn remote_commands() {
        let mut h = parse_host("ssh://u@h?bin=/a b/fast'spice&cache=/c&jobs=3").unwrap();
        assert_eq!(
            remote_command(&h).unwrap(),
            "'/a b/fast'\\''spice' 'worker' '--jobs' '3' '--cache' '/c'"
        );
        h.windows = true;
        h.bin = r"C:\Program Files\fastspice\fastspice.exe".into();
        h.cache = Some(r"D:\fs cache".into());
        assert_eq!(
            remote_command(&h).unwrap(),
            r#"""C:\Program Files\fastspice\fastspice.exe" "worker" "--jobs" "3" "--cache" "D:\fs cache"""#
        );
        h.cache = Some("%TEMP%".into());
        assert!(remote_command(&h).is_err());
        let c = worker_command(&h, &["ssh".into()], Path::new("x")).unwrap_err();
        assert!(c.contains("cmd.exe"));
    }

    #[test]
    fn queue_ends() {
        let fast = Some(Cap {
            speed: 1.0,
            slots: 1,
        });
        let slow = Some(Cap {
            speed: 0.4,
            slots: 1,
        });
        let caps = [fast, slow];
        let work = [1.0; 6];
        let mut q: VecDeque<usize> = [5, 1, 3, 2].into();
        // plenty of work left: no deck is left to the fast host
        let busy = [(0, 100.0), (1, 100.0)];
        assert_eq!(
            take_deck(&mut q, &work, &caps, 0, &busy, |_, _| true),
            Take::Deck(5)
        );
        assert_eq!(
            take_deck(&mut q, &work, &caps, 1, &busy, |_, _| true),
            Take::Deck(2)
        );
        let ok = |i: usize, _: usize| i != 1;
        assert_eq!(take_deck(&mut q, &work, &caps, 0, &busy, ok), Take::Deck(3));
        assert_eq!(take_deck(&mut q, &work, &caps, 0, &busy, ok), Take::Nothing);
        assert_eq!(q, VecDeque::from([1]));
        // the last deck: the slow host (1 / 0.4 = 2.5 s) leaves it to the fast one (which alone
        // needs 1 / 1 = 1 s for the work left) ...
        assert_eq!(
            take_deck(&mut q, &work, &caps, 1, &[], |_, _| true),
            Take::Left
        );
        // ... unless the fast host may not run it
        assert_eq!(
            take_deck(&mut q, &work, &caps, 1, &[], |_, g| g != 0),
            Take::Deck(1)
        );
        // a host not ready takes nothing
        let mut q: VecDeque<usize> = [0].into();
        assert_eq!(
            take_deck(&mut q, &work, &[fast, None], 1, &[], |_, _| true),
            Take::Nothing
        );
    }

    #[test]
    fn work_scales_byte_costs_to_estimates() {
        assert_eq!(deck_work(&[10, 20], None), vec![10.0, 20.0]);
        // deck 0: 4 s for 10 bytes -> 0.4 s per byte for deck 1's 20 bytes
        let est = [Some(4.0), None, Some(f64::NAN)];
        assert_eq!(deck_work(&[10, 20, 5], Some(&est)), vec![4.0, 8.0, 2.0]);
        // before a unit finished nothing is known; then 1 s at speed 2 did 2 of the 4
        let left = |t, known| running_work([(0, 4.0, t, 2.0)].into_iter(), known);
        assert_eq!(left(1.0, false), [(0, 4.0)]);
        assert_eq!(left(1.0, true), [(0, 2.0)]);
        assert_eq!(left(9.0, true), [(0, 0.0)]);
    }

    #[test]
    fn speeds_are_learned_from_finished_and_late_units() {
        let none = VecDeque::new();
        let of = |a: &VecDeque<(f64, f64)>, open: &[(usize, f64, f64)]| {
            learned_speeds([(2.0, a), (1.0, &none)].into_iter(), open)
        };
        // nothing finished: the probe
        assert_eq!(of(&none, &[(0, 1.0, 99.0)]), (vec![2.0, 1.0], false));
        // as the probe said (5 s per work at probe speed 1): 0.4 and 0.2 work per second
        let as_probed: VecDeque<_> = [(1.0, 2.5), (2.0, 5.0)].into();
        let (v, known) = of(&as_probed, &[(0, 1.0, 2.0)]);
        assert!(known && (v[0] - 0.4).abs() < 1e-12 && (v[1] - 0.2).abs() < 1e-12);
        // a unit of host 0 already 10 times later than expected counts now
        let (v, _) = of(&as_probed, &[(0, 1.0, 25.0)]);
        assert!(v[0] < 0.3 && (v[1] - 0.2).abs() < 1e-12, "{v:?}");
    }

    /// A fake host: `speed` as probed, `slots`, its real speed becomes `load.1 * speed` at
    /// `load.0`, and it is ready at `ready`.
    #[derive(Clone, Copy)]
    struct Fake {
        speed: f64,
        slots: usize,
        load: (f64, f64),
        ready: f64,
    }

    fn fake(speed: f64, slots: usize) -> Fake {
        Fake {
            speed,
            slots,
            load: (f64::INFINITY, 1.0),
            ready: 0.0,
        }
    }

    /// The rule of a [`simulate`]d batch: `Old` knows the probe speeds only and does not wait for
    /// a host that is still starting; `NoFinish` also has no finish rule.
    #[derive(Clone, Copy, PartialEq)]
    enum Rule {
        Now,
        Old,
        NoFinish,
    }

    /// A batch on fake hosts with the coordinator's fill loop ([`learned_speeds`],
    /// [`start_wait`], [`take_deck`], duplicates at the end); a deck of work `w` takes
    /// `w / speed` seconds. Returns the makespan and each deck's host.
    fn simulate(hosts: &[Fake], work: &[f64], rule: Rule) -> (f64, Vec<usize>) {
        let end = |h: usize, t: f64, w: f64| {
            let f = hosts[h];
            let (at, by) = f.load;
            let first = fs_spec::fmax(at - t, 0.0) * f.speed;
            if w <= first {
                t + w / f.speed
            } else {
                fs_spec::fmax(at, t) + (w - first) / (f.speed * by)
            }
        };
        let mut q: Vec<usize> = (0..work.len()).collect();
        q.sort_by(|&a, &b| work[b].total_cmp(&work[a]).then(a.cmp(&b)));
        let mut q: VecDeque<usize> = q.into();
        let mut on = vec![usize::MAX; work.len()];
        // (end, start, host, deck), in starting order
        let mut run: Vec<(f64, f64, usize, usize)> = Vec::new();
        let mut runs: Vec<VecDeque<(f64, f64)>> = vec![VecDeque::new(); hosts.len()];
        let mut now = 0.0f64;
        while on.contains(&usize::MAX) {
            let open: Vec<_> = run.iter().map(|r| (r.2, work[r.3], now - r.1)).collect();
            let (mut speeds, known) =
                learned_speeds(hosts.iter().zip(&runs).map(|(h, r)| (h.speed, r)), &open);
            if rule != Rule::Now && known {
                // the same unit (work per second), the probe's ratios
                let k = speeds[0] / hosts[0].speed;
                speeds = hosts.iter().map(|h| h.speed * k).collect();
            }
            let up = |h: usize| hosts[h].ready <= now;
            let caps: Vec<Option<Cap>> = (0..hosts.len())
                .map(|h| {
                    up(h).then_some(Cap {
                        speed: speeds[h],
                        slots: hosts[h].slots,
                    })
                })
                .collect();
            let slots = caps.iter().flatten().map(|c| c.slots as f64).sum();
            let until = start_wait(work.iter().sum(), slots);
            let wait = rule == Rule::Now && caps.iter().any(Option::is_none) && now < until;
            let mut order: Vec<usize> = (0..hosts.len()).filter(|&h| up(h) && !wait).collect();
            order.sort_by(|&a, &b| speeds[b].total_cmp(&speeds[a]));
            for &h in &order {
                while run.iter().filter(|r| r.2 == h).count() < hosts[h].slots {
                    let rest = running_work(
                        run.iter().map(|r| (r.2, work[r.3], now - r.1, speeds[r.2])),
                        known,
                    );
                    let ok = |_: usize, g: usize| rule != Rule::NoFinish || g == h;
                    let i = match take_deck(&mut q, work, &caps, h, &rest, ok) {
                        Take::Deck(i) => i,
                        Take::Left => break,
                        Take::Nothing => {
                            let twice = |i| run.iter().filter(|r| r.3 == i).count() > 1;
                            let slow = |g: usize| speeds[g] <= 1.25 * speeds[h];
                            match run.iter().find(|r| r.2 != h && slow(r.2) && !twice(r.3)) {
                                Some(r) => r.3,
                                None => break,
                            }
                        }
                    };
                    run.push((end(h, now, work[i]), now, h, i));
                }
            }
            let first = (0..run.len()).min_by(|&a, &b| run[a].0.total_cmp(&run[b].0));
            let next = hosts.iter().map(|h| h.ready).filter(|&t| t > now);
            let next = next.fold(if wait { until } else { f64::INFINITY }, fs_spec::fmin);
            let Some(k) = first.filter(|&k| run[k].0 <= next) else {
                now = next;
                continue;
            };
            let (end, start, h, i) = run.remove(k);
            now = end;
            runs[h].push_back((work[i], end - start));
            if runs[h].len() > 2 * hosts[h].slots {
                runs[h].pop_front();
            }
            if on[i] == usize::MAX {
                on[i] = h;
                // its copy runs on; it only holds a slot
            }
            run.retain(|r| on[r.3] == usize::MAX || r.0 > now);
        }
        (now, on)
    }

    /// `n` decks of work 1 to 20.
    fn mixed(n: u64) -> Vec<f64> {
        (0..n)
            .map(|i| (i * 37 % n) as f64 / n as f64)
            .map(|x| 1.0 + 19.0 * x * x)
            .collect()
    }

    #[test]
    fn a_fast_host_that_gets_other_load_loses_its_long_decks() {
        let slow = fake(0.62, 8);
        let loaded = Fake {
            load: (20.0, 0.1),
            ..fake(1.0, 10)
        };
        let work = mixed(120);
        let (old, _) = simulate(&[loaded, slow], &work, Rule::Old);
        let (new, _) = simulate(&[loaded, slow], &work, Rule::Now);
        assert!(new < 0.7 * old, "{new} vs {old}");
        // without the load both rules are equally good
        let (old, _) = simulate(&[fake(1.0, 10), slow], &work, Rule::Old);
        let (new, _) = simulate(&[fake(1.0, 10), slow], &work, Rule::Now);
        assert!(new < 1.03 * old, "{new} vs {old}");
    }

    #[test]
    fn the_first_host_that_answers_does_not_get_the_long_decks() {
        let late = Fake {
            ready: 0.3,
            ..fake(1.0, 10)
        };
        let work = mixed(30);
        let (old, _) = simulate(&[late, fake(0.62, 8)], &work, Rule::Old);
        let (new, on) = simulate(&[late, fake(0.62, 8)], &work, Rule::Now);
        assert!(new < 0.85 * old, "{new} vs {old}");
        let mut by: Vec<usize> = (0..work.len()).collect();
        by.sort_by(|&a, &b| work[b].total_cmp(&work[a]));
        assert!(by[..8].iter().all(|&i| on[i] == 0), "{on:?}");
        // a slow host with a probe that is 3 times too good, late or never there: about 2 %
        let slow = |ready| Fake {
            load: (0.0, 1.0 / 3.0),
            ready,
            ..fake(0.9, 12)
        };
        for ready in [0.3, 2.0, 1e9] {
            let hosts = [fake(1.0, 10), slow(ready)];
            let (old, _) = simulate(&hosts, &work, Rule::Old);
            let (new, _) = simulate(&hosts, &work, Rule::Now);
            assert!(new < 1.04 * old, "{ready}: {new} vs {old}");
        }
        // bounded, and no wait without estimates
        assert_eq!(start_wait(0.0, 8.0), 0.0);
        assert_eq!(start_wait(1e9, 8.0), 15.0);
    }

    #[test]
    fn throughput_follows_speed_times_slots() {
        // A fast host with 10 slots and one 2.8x slower per slot with 15
        // slots; 89 decks of mixed length
        let hosts = [fake(1.0, 10), fake(1.0 / 2.8, 15)];
        let work: Vec<f64> = (0..89u64)
            .map(|i| 1.0 + ((i * 37 % 89) * (i * 37 % 89)) as f64 / 100.0)
            .collect();
        let total: f64 = work.iter().sum();
        let capacity: f64 = hosts.iter().map(|h| h.speed * h.slots as f64).sum();
        let longest = work.iter().copied().fold(0.0, fs_spec::fmax);
        let bound = fs_spec::fmax(total / capacity, longest / hosts[0].speed);
        let (old, _) = simulate(&hosts, &work, Rule::NoFinish);
        let (new, on) = simulate(&hosts, &work, Rule::Now);
        // the bound (work divisible at will) is out of reach with whole decks: 183.8 vs 156.2
        // (the rule before: 238.8)
        assert!(new <= 1.2 * bound, "makespan {new} vs lower bound {bound}");
        assert!(
            new < 0.9 * old,
            "makespan {new} vs {old} without the finish rule"
        );
        // the slow host's share of the work stays near its share of the capacity (34.8 %)
        let slow: f64 = (0..work.len())
            .filter(|&i| on[i] == 1)
            .map(|i| work[i])
            .sum();
        let share = slow / total;
        assert!(share < 0.40, "slow host share {share}");
        // the ten longest decks ran on the fast host
        let mut by: Vec<usize> = (0..work.len()).collect();
        by.sort_by(|&a, &b| work[b].total_cmp(&work[a]));
        assert!(by[..10].iter().all(|&i| on[i] == 0));
        // equal hosts: nothing is ever left (both behave as before)
        let same = [fake(1.0, 4), fake(1.0, 4)];
        let of = |r| simulate(&same, &work, r);
        assert_eq!(of(Rule::Now), of(Rule::NoFinish));
        // one host: the finish rule never holds a deck back
        let (one, _) = simulate(&[fake(0.5, 3)], &work, Rule::Now);
        assert!(one > 0.0);
    }

    #[test]
    fn masked_compare_streams() {
        let d = std::env::temp_dir().join(format!("fs-dist-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let u = |s: &str| -> Vec<u8> { s.encode_utf16().flat_map(|c| c.to_le_bytes()).collect() };
        let raw = |date: &str, tail: u8| {
            let mut v = u(&format!("Title: x\nDate: {date}\nBinary:\n"));
            v.extend(std::iter::repeat_n(tail, 1000));
            v
        };
        let (a, b) = (d.join("a.raw"), d.join("b.raw"));
        std::fs::write(&a, raw("Mon", 1)).unwrap();
        std::fs::write(&b, raw("Tuesday", 1)).unwrap();
        assert!(same_masked("raw", &a, &b).unwrap());
        std::fs::write(&b, raw("Tuesday", 2)).unwrap();
        assert!(!same_masked("raw", &a, &b).unwrap());
        let (a, b) = (d.join("a.log"), d.join("b.log"));
        std::fs::write(&a, u("x\nTotal elapsed time: 0.1 seconds.\n")).unwrap();
        std::fs::write(&b, u("x\nTotal elapsed time: 12.5 seconds.\n")).unwrap();
        assert!(same_masked("log", &a, &b).unwrap());
        // a long log: the masked line at the end, a difference after it
        let long = |t: &str, tail: &str| {
            u(&format!(
                "{}Total elapsed time: {t} seconds.\n{tail}",
                "x=1\n".repeat(50_000)
            ))
        };
        std::fs::write(&a, long("0.1", "")).unwrap();
        std::fs::write(&b, long("12.5", "")).unwrap();
        assert!(same_masked("log", &a, &b).unwrap());
        std::fs::write(&b, long("12.5", "y\n")).unwrap();
        assert!(!same_masked("log", &a, &b).unwrap());
        // other outputs are bytes
        assert!(!same_masked("meas", &a, &b).unwrap());
        std::fs::remove_dir_all(&d).ok();
    }

    /// Hosts on different OSes write the same results with different program lines; only
    /// the OS word is masked (a version skew still differs), streamed and in memory alike.
    #[test]
    fn masked_compare_ignores_the_program_line_os() {
        let d = std::env::temp_dir().join(format!("fs-dist-os-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let u = |s: &str| -> Vec<u8> { s.encode_utf16().flat_map(|c| c.to_le_bytes()).collect() };
        let log = |prog: &str| u(&format!("{prog}\r\nx\nTotal elapsed time: 0.1 seconds.\n"));
        let (a, b) = (d.join("a.log"), d.join("b.log"));
        let mac = log("fastspice 1.0.2 (FSSPEC-2) for MacOS");
        std::fs::write(&a, &mac).unwrap();
        for (other, same) in [
            ("fastspice 1.0.2 (FSSPEC-2) for Linux", true),
            ("fastspice 1.0.2 (FSSPEC-2) for Windows", true),
            ("fastspice 1.0.1 (FSSPEC-2) for Linux", false),
            ("fastspice 1.0.2 (FSSPEC-2) for Plan9", false),
        ] {
            std::fs::write(&b, log(other)).unwrap();
            assert_eq!(same_masked("log", &a, &b).unwrap(), same, "{other}");
            let eq = bundle::masked("log", &mac) == bundle::masked("log", &log(other));
            assert_eq!(eq, same, "{other}");
        }
        // LTspice's program line, and only in a log
        let lt = u("LTspice 17.2.4 for MacOS\n");
        assert_eq!(
            bundle::os_free_line("log", &lt),
            bundle::os_free_line("log", &u("LTspice 17.2.4 for Linux\n"))
        );
        assert_eq!(&*bundle::os_free_line("raw", &lt), &lt[..]);
        std::fs::remove_dir_all(&d).ok();
    }

    /// The report records a deck whose duplicate run differed with the batch's exit 70.
    #[test]
    fn jobs_report_records_a_differing_duplicate() {
        let decks = [PathBuf::from("a.net"), PathBuf::from("b.net")];
        let row = |code| {
            Some(ReportRow {
                host: "h".into(),
                wall: 1.0,
                code,
            })
        };
        let mut w = Vec::new();
        write_report(&mut w, &decks, &[row(0), row(70)]).unwrap();
        let s = String::from_utf8(w).unwrap();
        assert!(s.lines().next().unwrap().ends_with("\"code\":0}"), "{s}");
        assert!(s.lines().nth(1).unwrap().ends_with("\"code\":70}"), "{s}");
    }
}

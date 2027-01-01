//! The runs of studies on several machines (`--hosts`, `hosts=` in Python).
//!
//! The machines are those of a batch ([`crate::dist`]): the same entries, the same worker
//! (`fastspice worker`), the same check that it is this build. The coordinator starts workers of
//! the study there (`TALK`: the deck with its files once, as a [`Bundle`]) and sends each of them
//! one run after the other, as lines of text (the [`super`] module's). It gives the next run to
//! the machine that was fastest until now and has a free place; no worker asks for one, and no
//! run is started twice. A run whose machine is lost, or whose worker crashed there, is done on
//! another one. A run gives the same numbers everywhere, so nothing of this shows in a result.
//!
//! `local` without the program runs on threads of this process.
//!
//! Connecting and sending files are here and in [`crate::dist`]: the batch connects beside its
//! event loop and answers it with events, here a thread per machine waits for its connection;
//! one function for both would be longer than the two.

use std::collections::{HashMap, HashSet};
use std::io::{self, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::{End, RunResult, Study, StudyError, Worker, internal, over, start_thread, swap_args};
use crate::bundle::{self, Bundle, RawMode};
use crate::cli::{Comp, Opt, opt};
use crate::dist::{self, HostSpec, Info, MAX_HOST_FAILURES, Out, Via};
use crate::job::{JobError, Opts, mode_name};
use crate::share::{Places, Share};
use crate::tcp::lock;
use crate::transport::{Conn, END_GRACE, Tcp, Transport};
use crate::wire::{self, Dec, Enc};

/// The options of the commands that take several machines.
pub const OPTS: &[Opt] = &[
    opt(
        "--hosts",
        "HOST,...",
        Comp::Free,
        "Do the runs on these machines, the results are the same: local, ssh://[USER@]HOST or \
         tcp://HOST, as for 'fastspice batch'. Not with --jobs: give jobs=N per host.",
    ),
    opt(
        "--hosts-file",
        "FILE",
        Comp::File,
        "Read the host entries from FILE, one per line, # comments.",
    ),
    opt(
        "--ssh-cmd",
        "CMD",
        Comp::Free,
        "The ssh program and its options (split at blanks; default: ssh).",
    ),
];

/// The program and options of `--ssh-cmd`.
pub fn ssh_command(cmd: Option<&str>) -> Vec<String> {
    let c = cmd.unwrap_or("ssh").split_whitespace();
    c.map(String::from).collect()
}

/// Runs at once on a machine that has not said its number yet.
const UNKNOWN: usize = 64;

/// The machines of one or several studies; the connections end with it.
#[derive(Debug)]
pub struct Hosts(Arc<Inner>);

struct Inner {
    /// The options of the runs, as for a deck of a batch.
    args: Vec<String>,
    ssh: Vec<String>,
    /// The program for `local`; `None`: threads.
    exe: Option<PathBuf>,
    all: Mutex<All>,
    /// Something in `all` changed.
    change: Condvar,
    next: AtomicU64,
}

#[derive(Default)]
struct All {
    hosts: Vec<Host>,
    closed: bool,
    /// Ends every study.
    error: Option<StudyError>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Starting,
    Ready,
    Dropped,
}

struct Host {
    spec: HostSpec,
    state: State,
    slots: usize,
    /// What the other batches there leave ([`crate::share`]).
    places: usize,
    /// What its memory allows.
    fits: usize,
    /// The line about other batches was printed.
    told: bool,
    /// Runs under way.
    busy: usize,
    /// Workers without a run: study, unit, worker.
    idle: Vec<(u64, u64, Worker)>,
    link: Option<mpsc::Sender<Out>>,
    kill: Option<Box<dyn FnMut() + Send>>,
    thread: Option<JoinHandle<()>>,
    units: HashMap<u64, Unit>,
    /// Kind and note of the `R_DONE` of units that ended by themselves.
    ended: HashMap<u64, (u8, String)>,
    sent: HashSet<[u8; 32]>,
    /// Finished runs and their seconds.
    runs: (u64, f64),
    /// Its runs are on threads of this process.
    here: Option<Share>,
    /// Working memory of a run.
    bytes: u64,
}

/// A worker there.
struct Unit {
    answers: mpsc::Sender<Vec<u8>>,
    /// The `TALK` that starts it, and how often it was asked for files.
    talk: Talk,
    asked: u32,
    job: Arc<Job>,
}

/// A study's part of a `TALK`.
struct Job {
    bundle: Bundle,
    /// Working memory of a run.
    bytes: u64,
}

/// A study with [`Hosts`].
pub(super) struct There {
    hosts: Arc<Hosts>,
    id: u64,
    job: Arc<Job>,
}

impl std::fmt::Debug for Inner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Hosts").finish_non_exhaustive()
    }
}

fn warn(host: &HostSpec, m: &str) {
    eprintln!("fastspice: --hosts {}: {m}", host.name());
}

/// The options for a study with these [`Opts`] of a caller without a command line.
pub fn engine_args(o: &Opts) -> Vec<String> {
    let spec = o.spec.name();
    let mut a = [
        "--mode",
        mode_name(o.mode),
        "--spec",
        spec,
        "--no-ltspice-lib",
    ]
    .map(String::from)
    .to_vec();
    for l in &o.lib_dirs {
        a.extend(["--lib".into(), l.to_string_lossy().into_owned()]);
    }
    a
}

impl Host {
    fn new(spec: HostSpec) -> Host {
        Host {
            spec,
            state: State::Starting,
            slots: 1,
            places: 1,
            fits: 1,
            told: false,
            busy: 0,
            idle: Vec::new(),
            link: None,
            kill: None,
            thread: None,
            units: HashMap::new(),
            ended: HashMap::new(),
            sent: HashSet::new(),
            runs: (0, 0.0),
            here: None,
            bytes: 0,
        }
    }

    fn ready(&mut self, slots: usize) {
        self.slots = slots.max(1).min(self.spec.jobs.unwrap_or(usize::MAX));
        (self.places, self.fits) = (self.slots, self.slots);
        self.state = State::Ready;
    }

    /// Runs it may have now.
    fn room(&self) -> usize {
        self.places.min(self.fits).max(1)
    }

    /// Mean seconds of its runs; 0 before the first one, so every machine is tried.
    fn mean(&self) -> f64 {
        self.runs.1 / self.runs.0.max(1) as f64
    }

    fn set_places(&mut self, (runs, others): Places) {
        self.places = runs.clamp(1, self.slots);
        if self.places < self.slots && !std::mem::replace(&mut self.told, true) {
            warn(&self.spec, &dist::fewer(self.places, self.slots, others));
        }
    }

    /// Takes out the idle workers that are too many, after a change.
    fn surplus(&mut self) -> Vec<Worker> {
        let keep = self.room().saturating_sub(self.busy);
        let n = self.idle.len().saturating_sub(keep);
        if let Some(s) = &self.here {
            let runs = self.busy + self.idle.len() - n;
            s.set(runs, runs as u64 * self.bytes);
        }
        self.idle.drain(..n).map(|w| w.2).collect()
    }

    /// Its connection is gone, and with it all its workers.
    fn forget(&mut self) {
        (self.link, self.kill) = (None, None);
        self.units.clear();
        self.idle.clear();
        self.sent.clear();
    }

    fn send(&self, m: Out) {
        if let Some(l) = &self.link {
            // a broken connection is seen by its reader
            let _ = l.send(m);
        }
    }
}

impl Hosts {
    /// Starts to connect to `specs`. `args`: the options of the runs, as for a deck of a batch;
    /// `exe`: the program for `local`, without it threads of this process.
    pub fn open(
        specs: Vec<HostSpec>,
        ssh: Vec<String>,
        exe: Option<PathBuf>,
        args: Vec<String>,
    ) -> Result<Arc<Hosts>, String> {
        if exe.is_none() {
            dist::check_threads(&specs)?;
        }
        let inner = Arc::new(Inner {
            args,
            ssh,
            exe,
            all: Mutex::default(),
            change: Condvar::new(),
            next: AtomicU64::new(0),
        });
        let mut all = lock(&inner.all);
        for (i, spec) in specs.into_iter().enumerate() {
            let mut h = Host::new(spec);
            if h.spec.via == Via::Local && inner.exe.is_none() {
                h.ready(crate::pool::profile(crate::pool::JobsSpec::Auto).workers);
                let cache = crate::remote::default_cache();
                h.here = Some(Share::join(cache.as_deref(), h.slots));
            } else {
                let inner = inner.clone();
                h.thread = Some(std::thread::spawn(move || inner.serve(i)));
            }
            all.hosts.push(h);
        }
        drop(all);
        Ok(Arc::new(Hosts(inner)))
    }

    /// Runs that may be under way together.
    pub(super) fn lanes(&self) -> usize {
        let all = lock(&self.0.all);
        let of = |h: &Host| match h.state {
            State::Ready => h.slots,
            // (one that was dropped may come back)
            _ => h.spec.jobs.unwrap_or(UNKNOWN),
        };
        all.hosts.iter().map(of).sum()
    }

    /// Why no run can be done any more.
    pub(super) fn error(&self) -> Option<StudyError> {
        lock(&self.0.all).error.clone()
    }
}

impl Drop for Hosts {
    fn drop(&mut self) {
        let mut wait = Vec::new();
        {
            let mut all = lock(&self.0.all);
            all.closed = true;
            // a machine that waits for its next try ends at once
            self.0.change.notify_all();
            for h in &mut all.hosts {
                if h.runs.0 > 0 {
                    warn(
                        &h.spec,
                        &format!("{} run(s), {:.3} s each", h.runs.0, h.mean()),
                    );
                }
                h.send(Out::Frame(wire::BYE, vec![]));
                match (&h.spec.via, h.state, &mut h.kill) {
                    // its worker process ends on `BYE`
                    (Via::Local | Via::Ssh { .. }, State::Ready, kill) => {
                        wait.extend(h.thread.take().map(|t| (t, kill.take())));
                    }
                    (_, _, Some(kill)) => kill(),
                    _ => {}
                }
                h.forget();
            }
        }
        let end = Instant::now() + END_GRACE;
        for (t, kill) in wait {
            while !t.is_finished() && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(2));
            }
            if let Some(mut kill) = kill.filter(|_| !t.is_finished()) {
                kill();
            }
            let _ = t.join();
        }
    }
}

/// Where a run goes.
enum Place {
    /// The machine, and a worker of the study that waits there.
    At(usize, Option<(u64, Worker)>),
    Stopped,
    /// It failed on every machine there is.
    Nowhere,
}

impl Inner {
    /// Waits for a free place for a run of `t` on a machine that is not in `not`.
    fn place(&self, t: &There, not: &[usize], stop: &dyn Fn() -> bool) -> Place {
        let mut all = lock(&self.all);
        loop {
            if stop() || all.error.is_some() {
                return Place::Stopped;
            }
            let (mut best, mut any): (Option<(f64, usize)>, bool) = (None, false);
            for (i, h) in all.hosts.iter_mut().enumerate() {
                if h.state == State::Dropped || not.contains(&i) {
                    continue;
                }
                any = true;
                if let Some(p) = h.here.as_ref().map(Share::places) {
                    h.set_places(p);
                }
                let free = h.state == State::Ready && h.busy < h.room();
                if free && best.is_none_or(|b| h.mean() < b.0) {
                    best = Some((h.mean(), i));
                }
            }
            if let Some((_, i)) = best {
                let h = &mut all.hosts[i];
                h.busy += 1;
                h.bytes = t.job.bytes;
                let own = h.idle.iter().position(|w| w.0 == t.id);
                let own = own.map(|k| h.idle.remove(k)).map(|w| (w.1, w.2));
                let extra = h.surplus();
                drop(all);
                stop_all(extra);
                return Place::At(i, own);
            }
            if !any {
                if !not.is_empty() {
                    return Place::Nowhere;
                }
                let m = "--hosts: no worker host left to run the study".to_string();
                all.error = Some(JobError::Io(m).into());
                return Place::Stopped;
            }
            let w = self.change.wait_timeout(all, Duration::from_millis(50));
            all = w.unwrap_or_else(|e| e.into_inner()).0;
        }
    }

    /// A run on `i` ended, after `secs` if it has a result; its worker waits for another one.
    fn done(&self, i: usize, secs: Option<f64>, worker: Option<(u64, u64, Worker)>) {
        let mut all = lock(&self.all);
        let h = &mut all.hosts[i];
        h.busy -= 1;
        if let Some(s) = secs {
            h.runs = (h.runs.0 + 1, h.runs.1 + s);
        }
        h.idle.extend(worker);
        let extra = h.surplus();
        drop(all);
        self.change.notify_all();
        stop_all(extra);
    }

    /// Why the worker `unit` of the machine `i` ended; `None`: its connection was lost.
    fn why(&self, i: usize, unit: u64) -> Option<(u8, String)> {
        let mut all = lock(&self.all);
        let h = &mut all.hosts[i];
        let end = h.ended.remove(&unit);
        match &end {
            None if h.here.is_some() => return Some((1, String::new())),
            // as many as there are without it, until the next look at the machine
            Some((3, _)) => h.fits = (h.busy + h.idle.len()).saturating_sub(1).max(1),
            Some((2, m)) => warn(
                &h.spec,
                &format!("host failure: {m}; the run goes elsewhere"),
            ),
            _ => {}
        }
        end
    }

    /// A new worker for the study `t` on `i`.
    fn start(self: &Arc<Self>, i: usize, t: &There, s: &Study) -> (u64, Result<Worker, String>) {
        let unit = self.next.fetch_add(1, Ordering::Relaxed);
        let (answers, from) = mpsc::channel();
        let talk = Arc::new(Mutex::new(Vec::new()));
        let link = {
            let mut all = lock(&self.all);
            let h = &mut all.hosts[i];
            if h.here.is_some() {
                drop(all);
                let opts = s.o.opts.clone();
                return (unit, start_thread(s.deck.clone(), opts, None, None, None));
            }
            if h.link.is_some() {
                let (talk, job) = (talk.clone(), t.job.clone());
                let u = Unit {
                    answers,
                    talk,
                    asked: 0,
                    job,
                };
                h.units.insert(unit, u);
            }
            h.link.clone()
        };
        let inner = self.clone();
        let c = crate::steppool::Conn {
            to: Box::new(To {
                link,
                unit,
                first: Some((t.job.clone(), talk)),
                text: Vec::new(),
            }),
            from: Box::new(From {
                from,
                rest: Vec::new(),
            }),
            kill: Box::new(move || {
                let mut all = lock(&inner.all);
                let h = &mut all.hosts[i];
                if h.units.remove(&unit).is_some() {
                    let mut e = Enc::default();
                    e.u64(unit);
                    h.send(Out::Frame(wire::CANCEL, e.0));
                }
            }),
            wait: Box::new(|| {}),
        };
        (unit, over(c))
    }

    /// Keeps the connection to the machine `i`. After [`MAX_HOST_FAILURES`] without a finished run
    /// it is dropped, so nothing waits for it, and tried again until the study ends
    /// ([`dist::pause`]).
    fn serve(self: Arc<Self>, i: usize) {
        let (mut first, mut failed) = (true, 0);
        loop {
            let before = lock(&self.all).hosts[i].runs.0;
            let r = self.link(i, std::mem::take(&mut first));
            let mut all = lock(&self.all);
            if all.closed {
                return;
            }
            let h = &mut all.hosts[i];
            failed = if h.runs.0 > before { 1 } else { failed + 1 };
            let busy = h.busy;
            h.forget();
            let out = h.state == State::Dropped;
            let over = r.is_err();
            h.state = if over || failed >= MAX_HOST_FAILURES {
                State::Dropped
            } else {
                State::Starting
            };
            match r {
                // it came back as another build: the others go on without it
                Err(m) if out => warn(&h.spec, &format!("{m}; not tried again")),
                Err(m) => all.error = Some(StudyError::Input(vec![m])),
                // said once
                Ok(_) if out => {}
                Ok(why) => warn(&h.spec, &dist::lost(&why, busy, "run", failed)),
            }
            self.change.notify_all();
            if over {
                return;
            }
            let pause = dist::pause(failed);
            let wait = self.change.wait_timeout_while(all, pause, |a| !a.closed);
            if wait.unwrap_or_else(|e| e.into_inner()).0.closed {
                return;
            }
        }
    }

    /// One connection, until it ends: why it did, or (`Err`) why this machine cannot be used.
    fn link(&self, i: usize, first: bool) -> Result<String, String> {
        let spec = lock(&self.all).hosts[i].spec.clone();
        let c = if let Via::Tcp { addr, fp, no_auth } = &spec.via {
            let auth = dist::client_auth(addr, fp.as_ref(), *no_auth, first)?;
            let addr = addr.clone();
            Tcp { addr, auth }.start()
        } else {
            let exe = self.exe.as_deref().unwrap_or(Path::new("fastspice"));
            let mut cmd = dist::worker_command(&spec, &self.ssh, exe)?;
            let folder = crate::model_cache::for_hosts(&self.args).1;
            if let Some(f) = folder.filter(|_| spec.via == Via::Local) {
                cmd.env(crate::model_cache::VAR, f);
            }
            Conn::spawn(cmd)
        };
        let mut c = match c {
            Ok(c) => c,
            Err(e) => {
                let no = crate::tls::refusal(&e);
                let no = no.map(|m| format!("--hosts {}: {m}", spec.name()));
                return no.map_or(Ok(format!("cannot connect: {e}")), Err);
            }
        };
        let (tx, rx) = mpsc::channel();
        {
            let mut all = lock(&self.all);
            if all.closed {
                (c.kill)();
                return Ok(String::new());
            }
            let h = &mut all.hosts[i];
            let mut e = Enc::default();
            e.str(wire::PROTO);
            (h.link, h.kill) = (Some(tx), Some(c.kill));
            h.send(Out::Frame(wire::HELLO, e.0));
            h.send(Out::Frame(wire::PING, vec![]));
        }
        std::thread::spawn(move || dist::writer(c.to, rx));
        let mut from = BufReader::with_capacity(1 << 16, c.from);
        let end = loop {
            let frame = wire::read_head(&mut from).and_then(|h| {
                h.map(|(k, n)| Ok((k, wire::read_payload(&mut from, n)?)))
                    .transpose()
            });
            let r = match frame {
                Ok(Some((kind, p))) => self.frame(i, kind, &mut Dec(&p)),
                Ok(None) => break Ok("the worker ended".to_string()),
                Err(e) => Err(e),
            };
            self.change.notify_all();
            match r {
                Ok(None) => {}
                Ok(Some(no)) => break Err(no),
                Err(e) => break Ok(format!("connection lost ({e})")),
            }
        };
        let kill = {
            let mut all = lock(&self.all);
            // at the end of the study it ends by itself
            let kill = all.hosts[i].kill.take();
            kill.filter(|_| !all.closed)
        };
        if let Some(mut kill) = kill {
            kill();
        }
        (c.wait)();
        end
    }

    /// An answer of the machine `i`; `Some`: why it cannot be used.
    fn frame(&self, i: usize, kind: u8, d: &mut Dec<'_>) -> io::Result<Option<String>> {
        let mut all = lock(&self.all);
        let h = &mut all.hosts[i];
        match kind {
            wire::R_HELLO => {
                let info = Info::read(d)?;
                if let Some(m) = info.other_build(&h.spec) {
                    return Ok(Some(m));
                }
                let back = h.state == State::Dropped;
                h.ready(info.slots);
                if back {
                    warn(&h.spec, "is back and takes runs again");
                }
            }
            wire::R_PONG => {
                h.fits = h.slots;
                h.set_places(dist::places(d)?);
            }
            wire::R_LINE => {
                let (unit, line) = (d.u64()?, d.bytes()?);
                if let Some(u) = h.units.get(&unit) {
                    let _ = u.answers.send(line);
                }
                h.set_places(dist::places(d)?);
            }
            wire::R_MISSING => {
                let (unit, n) = (d.u64()?, d.u32()?);
                let Some(u) = h.units.get_mut(&unit) else {
                    return Ok(None);
                };
                u.asked += 1;
                if u.asked > 2 {
                    let m = "the study's files cannot be stored there, or one changed";
                    h.units.remove(&unit);
                    h.ended.insert(unit, (2, m.into()));
                    return Ok(None);
                }
                let (again, job, talk) = (u.asked > 1, u.job.clone(), lock(&u.talk).clone());
                for _ in 0..n {
                    let sha = d.sha()?;
                    let file = job.bundle.files.iter().find(|f| f.sha == sha);
                    if let Some(f) = file.filter(|_| h.sent.insert(sha) || again) {
                        h.send(Out::Blob(sha, job.bundle.source(f), f.size));
                    }
                }
                h.send(Out::Frame(wire::TALK, talk));
            }
            wire::R_DONE => {
                let (unit, kind, _) = (d.u64()?, d.u8()?, d.i64()?);
                let (stderr, _, note) = (d.bytes()?, d.bytes()?, d.str()?);
                if h.units.remove(&unit).is_some() {
                    eprint!("{}", String::from_utf8_lossy(&stderr));
                    h.ended.insert(unit, (kind, note));
                }
            }
            // (a try that failed is not told)
            wire::R_FAIL if h.state == State::Dropped => {}
            wire::R_FAIL => warn(&h.spec, &d.str()?),
            k => return Err(io::Error::other(format!("unexpected frame kind {k}"))),
        }
        Ok(None)
    }
}

fn stop_all(workers: Vec<Worker>) {
    for mut w in workers {
        (w.kill)();
    }
}

impl There {
    /// The study of `deck`; `bytes`: working memory of a run.
    pub(super) fn new(
        hosts: &Arc<Hosts>,
        deck: &Path,
        o: &Opts,
        bytes: u64,
    ) -> Result<There, StudyError> {
        let no = |m: String| StudyError::Input(vec![m]);
        let args = [
            crate::model_cache::for_hosts(&hosts.0.args).0,
            swap_args(&o.swaps),
        ]
        .concat();
        let fo = fs_front::FrontOptions {
            lib_dirs: o.lib_dirs.clone(),
            dialect: o.dialect,
            swaps: o.swaps.clone(),
            ..Default::default()
        };
        let bundle = bundle::plan_with(deck, &args, &fo, RawMode::Drop)
            .map_err(|e| no(format!("--hosts: {e}")))?;
        if bundle.writes {
            let m = "--hosts: the deck writes a file of its own (.savebias, .wave)";
            return Err(no(m.into()));
        }
        Ok(There {
            hosts: hosts.clone(),
            id: hosts.0.next.fetch_add(1, Ordering::Relaxed),
            job: Arc::new(Job { bundle, bytes }),
        })
    }

    /// One run of `s`, wherever there is a place. `None`: stopped ([`Hosts::error`]).
    pub(super) fn run(
        &self,
        s: &Study,
        index: u64,
        line: &str,
        stop: &dyn Fn() -> bool,
    ) -> Option<RunResult> {
        let inner = &self.hosts.0;
        let (mut not, mut why, mut faulty) = (Vec::new(), String::new(), false);
        loop {
            let (i, ready) = match inner.place(self, &not, stop) {
                Place::At(i, w) => (i, w),
                Place::Stopped => return None,
                Place::Nowhere if faulty => {
                    // no result of the circuit: nothing for the journal
                    let e = JobError::Io(format!("--hosts: {why}"));
                    lock(&inner.all).error.get_or_insert(e.into());
                    return None;
                }
                Place::Nowhere => return Some(internal(index, why)),
            };
            let t = Instant::now();
            let (unit, w) = ready.map_or_else(|| inner.start(i, self, s), |(u, w)| (u, Ok(w)));
            let end = match w {
                Ok(mut w) => (super::exchange(&mut w, index, line.into(), stop), Some(w)),
                Err(m) => (End::Gone(m), None),
            };
            match end {
                (End::Answer(r), w) => {
                    let secs = t.elapsed().as_secs_f64();
                    inner.done(i, Some(secs), w.map(|w| (self.id, unit, w)));
                    return Some(r);
                }
                (End::Stopped, _) => {
                    inner.done(i, None, None);
                    return None;
                }
                (End::Gone(m), _) => {
                    match inner.why(i, unit) {
                        // the machine was lost, or has no room now: nothing of the run's
                        None | Some((3, _)) => {}
                        Some((k, note)) => {
                            not.push(i);
                            faulty |= k == 2;
                            why = if k == 2 { note } else { m };
                        }
                    }
                    inner.done(i, None, None);
                }
            }
        }
    }
}

impl Drop for There {
    fn drop(&mut self) {
        let mut own = Vec::new();
        for h in &mut lock(&self.hosts.0.all).hosts {
            own.extend(h.idle.extract_if(.., |w| w.0 == self.id).map(|w| w.2));
        }
        stop_all(own);
    }
}

/// The `TALK` of a worker, kept for a machine that asks for files.
type Talk = Arc<Mutex<Vec<u8>>>;

/// The input of a worker there: what was written goes out with every flush.
struct To {
    link: Option<mpsc::Sender<Out>>,
    unit: u64,
    /// The first text starts it.
    first: Option<(Arc<Job>, Talk)>,
    text: Vec<u8>,
}

impl Write for To {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.text.extend_from_slice(b);
        Ok(b.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        let text = std::mem::take(&mut self.text);
        let mut e = Enc::default();
        e.u64(self.unit);
        let kind = if let Some((job, talk)) = self.first.take() {
            job.bundle.encode(&mut e);
            e.u64(job.bytes).bytes(&text);
            lock(&talk).clone_from(&e.0);
            wire::TALK
        } else {
            e.0.extend(text);
            wire::LINE
        };
        let sent = self.link.as_ref().map(|l| l.send(Out::Frame(kind, e.0)));
        match sent {
            Some(Ok(())) => Ok(()),
            _ => Err(io::ErrorKind::BrokenPipe.into()),
        }
    }
}

/// Its answers.
struct From {
    from: mpsc::Receiver<Vec<u8>>,
    rest: Vec<u8>,
}

impl Read for From {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        if self.rest.is_empty() {
            // the end of the channel is the end of the worker
            self.rest = self.from.recv().unwrap_or_default();
        }
        let n = self.rest.len().min(b.len());
        b[..n].copy_from_slice(&self.rest[..n]);
        self.rest.drain(..n);
        Ok(n)
    }
}

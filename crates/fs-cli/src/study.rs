//! Many runs of one deck with changed values: the layer under tolerance analysis,
//! the optimizer and every other loop over a circuit.
//!
//! A run is the deck plus a list of overrides ([`fs_front::vary`]); it gives the values of the
//! deck's `.meas` cards in f64 and a status. Runs do not depend on each other, on their order or
//! on the number of jobs, and a run that fails does not stop the others.
//!
//! The runs are done by workers that live as long as the [`Study`]: each has the deck parsed once
//! and keeps its code caches. A worker is a thread of this process, or a process
//! (`fastspice <options> --jobs-run-worker deck`) when the study gets a [`Transport`]; both take
//! the same request line and give the same answer line:
//! - `run <i> <point|-> <max steps> {<slot> <operations>}`,
//! - `fs-run <i> <status> <reason> <steps> <applied...> <points...> <notices...>`,
//!
//! fields separated by tabs, numbers as the bits of the f64. A process that ends without its
//! answer fails its run with [`Status::Internal`]; the next run gets a new one.

use std::io::{BufRead, BufReader, Write};
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use fs_front::vary::{Applied, Catalog, Op, Override, Resolved, Slot};
use fs_out::AnalysisKind;
use fs_out::meas::MeasSpec;
use fs_out::meas::eval::{FailReason, Num, Stop};
use fs_out::meas::expr::Node;
use fs_out::meas::parse::parse_meas;
use fs_out::plot::C64;
use fs_out::post::MeasPrecision;

use crate::engine;
use crate::job::{self, Control, JobError, JobRequest, Opts, StepLimit};
use crate::par::{self, MemBudget};
use crate::steppool::Transport;

/// The hidden flag that makes `fastspice` a run worker of one deck.
pub const RUN_WORKER_FLAG: &str = "--jobs-run-worker";
/// Its options for other parts on the board (`PART=MODEL`), and for their model files.
pub const SWAP_FLAG: &str = "--jobs-swap";
pub const SWAP_FILE_FLAG: &str = "--jobs-swap-file";
/// ... and for the values the goals name themselves ([`fs_front::Swaps::values`]).
pub const VALUE_FLAG: &str = "--jobs-value";

/// The options that give a worker process the parts `s`.
pub fn swap_args(s: &fs_front::Swaps) -> Vec<String> {
    let parts =
        (s.parts.iter()).flat_map(|p| [SWAP_FLAG.into(), format!("{}={}", p.elem, p.model)]);
    let files = (s.files.iter()).flat_map(|f| [SWAP_FILE_FLAG.into(), f.to_string_lossy().into()]);
    let values = (s.values.iter()).flat_map(|v| [VALUE_FLAG.into(), v.clone()]);
    parts.chain(files).chain(values).collect()
}

/// One run: the deck with these values.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RunSpec {
    /// The caller's number of the run, given back in [`RunResult`].
    pub index: u64,
    pub overrides: Vec<Override>,
    /// Only this `.step` point of the deck (from 0); `None`: all of them.
    pub point: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Status {
    /// It ran, and every goal is met.
    Ok,
    /// A goal is missed.
    Limit,
    /// The `.meas` of a goal has no value.
    Missing,
    /// The simulation failed (no operating point, time step too small, ...).
    Failed,
    /// It reached [`StudyOptions::max_steps`].
    Stopped,
    /// A crash or a lost worker: a fault of the program, not a property of the circuit.
    Internal,
}

impl Status {
    const ALL: [Status; 6] = [
        Status::Ok,
        Status::Limit,
        Status::Missing,
        Status::Failed,
        Status::Stopped,
        Status::Internal,
    ];
    pub fn name(self) -> &'static str {
        match self {
            Status::Ok => "ok",
            Status::Limit => "limit",
            Status::Missing => "missing",
            Status::Failed => "failed",
            Status::Stopped => "stopped",
            Status::Internal => "internal",
        }
    }
    /// The status with this [`Status::name`].
    pub fn parse(s: &str) -> Option<Status> {
        Status::ALL.into_iter().find(|x| x.name() == s)
    }
}

/// The result of a `.meas` card, or why it has none.
pub type Value = Result<Num, String>;

/// The `.meas` values of one `.step` point, in card order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PointValues {
    /// Swept names and values (empty without `.step`).
    pub step: Vec<(String, f64)>,
    pub values: Vec<(String, Value)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RunResult {
    pub index: u64,
    pub status: Status,
    /// Why the status is not `Ok`.
    pub reason: String,
    /// What the overrides became: typed into the deck, these numbers give the same run.
    pub applied: Vec<Applied>,
    pub points: Vec<PointValues>,
    /// Accepted steps (rows of other analyses) plus Newton iterations.
    pub steps: u64,
    /// The run's notices and warnings (guards, device limits), as `run` reports them.
    pub notices: Vec<String>,
}

/// The real number a goal reads from a complex value (`.ac`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Part {
    /// 20 log10 of the magnitude, as the `.log` shows it. A [`Study`] reads the real part of a
    /// card that gives dB itself ([`reads_db`]).
    #[default]
    Db,
    Mag,
    /// Degrees.
    Phase,
    Re,
    Im,
}

impl Part {
    /// A real value is itself.
    pub fn of(self, v: Num) -> f64 {
        let z = match v {
            Num::R(x) => return x,
            Num::C(z) => z,
        };
        match self {
            Part::Db => 20.0 * fs_libm::log10(fs_libm::hypot(z.re, z.im)),
            Part::Mag => fs_libm::hypot(z.re, z.im),
            Part::Phase => fs_libm::atan2(z.im, z.re) * (180.0 / std::f64::consts::PI),
            Part::Re => z.re,
            Part::Im => z.im,
        }
    }
}

/// A required range of a `.meas` value, at every `.step` point.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Goal {
    pub name: String,
    pub part: Part,
    pub min: Option<f64>,
    pub max: Option<f64>,
}

#[derive(Clone, Debug)]
pub struct StudyOptions {
    pub opts: Opts,
    /// Runs at the same time; 0 and 1: one.
    pub jobs: usize,
    /// Memory limit of the runs together, bytes ([`MemBudget`]); `None`: no limit.
    pub mem: Option<u64>,
    /// Ends a run after this many accepted steps plus Newton iterations: reproducible, unlike a
    /// time limit.
    pub max_steps: Option<u64>,
    pub goals: Vec<Goal>,
}

impl StudyOptions {
    pub fn new(opts: Opts) -> StudyOptions {
        StudyOptions {
            opts,
            jobs: 1,
            mem: None,
            max_steps: None,
            goals: Vec::new(),
        }
    }
}

/// Why a batch did not run.
#[derive(Clone, Debug)]
pub enum StudyError {
    /// Wrong names, values or goals: nothing ran.
    Input(Vec<String>),
    Job(JobError),
}

impl StudyError {
    pub fn message(&self) -> String {
        match self {
            StudyError::Input(m) => m.join("\n"),
            StudyError::Job(e) => e.message(),
        }
    }
    pub fn exit_code(&self) -> i32 {
        match self {
            StudyError::Input(_) => 2,
            StudyError::Job(e) => e.exit_code(),
        }
    }
}

impl From<JobError> for StudyError {
    fn from(e: JobError) -> Self {
        StudyError::Job(e)
    }
}

/// The result of the card is in dB because its expression makes it so (`FIND db(V(out))`, or
/// `PARAM g1-g2` of two such cards). The engine keeps such a value as a complex number with the
/// dB in the real part, so a goal reads that part and does not take the dB of it again.
pub fn reads_db(card: &MeasSpec, cards: &[MeasSpec]) -> bool {
    fn db(n: &Node, cards: &[MeasSpec], depth: usize) -> bool {
        match n {
            Node::Call(f, a) => match f.to_ascii_lowercase().as_str() {
                "db" => true,
                "min" | "max" => a.iter().any(|n| db(n, cards, depth)),
                _ => false,
            },
            Node::Un(_, a) => db(a, cards, depth),
            Node::Bin("+" | "-" | "*" | "/", a, b) | Node::Tern(_, a, b) => {
                db(a, cards, depth) || db(b, cards, depth)
            }
            // the result of another card; a circle of names ends at the depth
            Node::Name(s) => (cards.iter().find(|c| c.name.eq_ignore_ascii_case(s)))
                .is_some_and(|c| depth > 0 && of(c, cards, depth - 1)),
            Node::Num(_) | Node::Probe(_) | Node::Bin(..) => false,
        }
    }
    fn of(card: &MeasSpec, cards: &[MeasSpec], depth: usize) -> bool {
        (card.expr.as_deref())
            .and_then(|e| fs_out::meas::expr::parse(e).ok())
            .is_some_and(|n| db(&n, cards, depth))
    }
    of(card, cards, cards.len().min(50))
}

/// A deck opened for many runs.
pub struct Study {
    deck: PathBuf,
    o: StudyOptions,
    catalog: Catalog,
    /// The `.meas` cards that give dB ([`reads_db`]), lower case.
    in_db: Vec<String>,
    /// `.step` points of the deck as written.
    points: usize,
    procs: Option<Box<dyn Transport + Send>>,
    idle: Mutex<Vec<Worker>>,
    /// Working memory of one run, bytes.
    each: AtomicU64,
}

impl Study {
    /// Reads the deck and checks that it can run as written. `procs`: the workers are processes
    /// (else threads).
    pub fn open(
        deck: &Path,
        mut o: StudyOptions,
        procs: Option<Box<dyn Transport + Send>>,
    ) -> Result<Study, StudyError> {
        // differences of small effects would drown in float32
        o.opts.meas_precision = Some(MeasPrecision::Double);
        o.opts = job::with_spill_dir(deck, &o.opts);
        engine::diag_env().map_err(JobError::Usage)?;
        let mut src = job::open_source(deck, &o.opts)?;
        let (d, _) = job::source_run(&mut src, &Resolved::default(), None, &o.opts)?;
        if src.is_random() {
            return Err(StudyError::Input(vec![
                "the deck uses mc(), flat() or gauss(): a study changes the values itself, so \
                 every run would have the same random numbers; use plain values"
                    .into(),
            ]));
        }
        let cards: Vec<MeasSpec> = (d.circuits[0].meas.iter())
            .filter_map(|c| parse_meas(&c.text, AnalysisKind::Tran).ok())
            .collect();
        let mut missing = Vec::new();
        for g in &mut o.goals {
            match cards.iter().find(|c| c.name.eq_ignore_ascii_case(&g.name)) {
                Some(c) if g.part == Part::Db && reads_db(c, &cards) => g.part = Part::Re,
                Some(_) => {}
                None => missing.push(format!("{}: no .meas of this deck has that name", g.name)),
            }
        }
        if !missing.is_empty() {
            return Err(StudyError::Input(missing));
        }
        let each = match o.mem {
            Some(_) => engine::work_bytes(&d.circuits[0], o.opts.spec).bytes(),
            None => 0,
        };
        Ok(Study {
            deck: deck.to_path_buf(),
            catalog: src.catalog(),
            in_db: (cards.iter().filter(|c| reads_db(c, &cards)))
                .map(|c| c.name.to_lowercase())
                .collect(),
            points: d.circuits.len(),
            o,
            procs,
            idle: Mutex::new(Vec::new()),
            each: AtomicU64::new(each),
        })
    }

    /// The part to take of the value of the `.meas` `name` when a goal asks for `part`: a card
    /// that gives dB itself has them in the real part.
    pub fn part_to_read(&self, name: &str, part: Part) -> Part {
        if part == Part::Db && self.in_db.contains(&name.to_lowercase()) {
            Part::Re
        } else {
            part
        }
    }

    /// The engine options of the runs.
    pub fn opts(&self) -> &Opts {
        &self.o.opts
    }

    /// The names and values of the deck.
    pub fn catalog(&self) -> &Catalog {
        &self.catalog
    }

    /// The numbers the values `names` have when `set` is applied (lower-case name -> number), at
    /// the first `.step` point. Names in the form of [`Slot`]'s text.
    pub fn values_at(
        &self,
        set: &[Override],
        names: &[String],
    ) -> Result<std::collections::HashMap<String, f64>, StudyError> {
        let mut all = set.to_vec();
        // adding 0 changes nothing but tells the value
        all.extend(names.iter().map(|n| Override {
            target: n.clone(),
            op: Op::Add(0.0),
        }));
        let set = (self.catalog.resolve(&all)).map_err(|e| StudyError::Input(e.0))?;
        let mut src = job::open_source(&self.deck, &self.o.opts)?;
        let (_, applied) = src.run(&set, Some(0));
        Ok((applied.into_iter())
            .map(|a| (a.slot.to_string().to_lowercase(), a.value))
            .collect())
    }

    /// Does the runs and hands their results to `sink` in the order of `specs`; `Break` ends the
    /// batch. All names are checked first: if one is wrong, nothing runs. `cancel` stops the
    /// batch (the runs that were not handed over are lost).
    pub fn run_batch(
        &self,
        specs: &[RunSpec],
        cancel: Option<&AtomicBool>,
        mut sink: impl FnMut(RunResult) -> ControlFlow<()>,
    ) -> Result<(), StudyError> {
        let sets = self.check(specs)?;
        let budget = MemBudget::new(self.o.mem.unwrap_or(u64::MAX));
        let stopped = || cancel.is_some_and(|c| c.load(Ordering::Relaxed));
        let mut cancelled = false;
        par::ordered(
            specs.len(),
            self.o.jobs.max(1),
            &budget,
            &self.each,
            |i, stop| {
                let line = request(specs[i].index, specs[i].point, self.o.max_steps, &sets[i]);
                let stop = || stop.is_some_and(|c| c.load(Ordering::Relaxed)) || stopped();
                self.on_worker(specs[i].index, line, &stop)
            },
            Option::is_none,
            |_, r| match r {
                Some(mut r) => {
                    judge(&self.o.goals, &mut r);
                    sink(r)
                }
                None => {
                    cancelled = true;
                    ControlFlow::Break(())
                }
            },
        );
        if cancelled {
            return Err(JobError::Cancelled.into());
        }
        Ok(())
    }

    /// The overrides of every run, checked against the deck.
    fn check(&self, specs: &[RunSpec]) -> Result<Vec<Resolved>, StudyError> {
        let mut errors = Vec::new();
        let mut sets = Vec::with_capacity(specs.len());
        for s in specs {
            if let Some(p) = s.point.filter(|p| *p >= self.points) {
                errors.push(format!(
                    "run {}: there is no .step point {p} (the deck has {}, counted from 0)",
                    s.index, self.points
                ));
            }
            match self.catalog.resolve(&s.overrides) {
                Ok(r) => sets.push(r),
                Err(e) => errors.extend(e.0),
            }
        }
        if !errors.is_empty() {
            // the same wrong name in 1,000 runs is one error
            let mut seen = std::collections::HashSet::new();
            errors.retain(|e| seen.insert(e.clone()));
            return Err(StudyError::Input(errors));
        }
        Ok(sets)
    }

    /// The deck with the values and parts of a run typed in ([`fs_front::typed`]); `note` is a
    /// comment below its title.
    pub fn typed(&self, spec: &RunSpec, note: &str) -> Result<Vec<u8>, StudyError> {
        let set = self.check(std::slice::from_ref(spec))?.swap_remove(0);
        let o = &self.o.opts;
        let fo = fs_front::FrontOptions {
            lib_dirs: o.lib_dirs.clone(),
            dialect: o.dialect,
            swaps: o.swaps.clone(),
            ..Default::default()
        };
        fs_front::typed::deck(&self.deck, &fo, &set, &self.catalog, note)
            .map_err(|e| StudyError::Input(e.0))
    }

    /// One run with its files, in this thread: the `.raw` and `.log` that `fastspice -b` writes
    /// for the deck with the values typed in, except that `.meas` is computed in f64. The result
    /// is that of [`Study::run_batch`]. Earlier files there go first; a run that fails leaves
    /// none.
    pub fn full(
        &self,
        spec: &RunSpec,
        raw: Option<&Path>,
        log: Option<&Path>,
        cancel: Option<&AtomicBool>,
    ) -> Result<RunResult, StudyError> {
        let set = self.check(std::slice::from_ref(spec))?.swap_remove(0);
        let outs: Vec<(String, PathBuf)> = [("raw", raw), ("log", log)]
            .into_iter()
            .filter_map(|(n, p)| Some((n.to_string(), p?.to_path_buf())))
            .collect();
        job::check_paths(&self.deck, &outs)?;
        job::check_inputs(&[&self.deck], &self.o.opts, &outs)?;
        if let Some(p) = raw {
            job::clear_raw(&self.deck, p, None)?;
        }
        let io = |p: &Path, e: std::io::Error| JobError::Io(format!("{}: {e}", p.display()));
        if let Some(p) = log {
            match std::fs::remove_file(p) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(io(p, e).into()),
                _ => {}
            }
        }
        let req = JobRequest {
            log: log.is_some(),
            raw: raw.map(Path::to_path_buf),
            ..JobRequest::default()
        };
        let mut w = Runner::open(&self.deck, self.o.opts.clone());
        let max = self.o.max_steps;
        let (mut r, text) = w.run(spec.index, spec.point, max, &set, cancel, &req);
        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) && r.status == Status::Failed {
            return Err(JobError::Cancelled.into());
        }
        if let (Some(p), Some(t)) = (log, text) {
            std::fs::write(p, t).map_err(|e| io(p, e))?;
        }
        judge(&self.o.goals, &mut r);
        Ok(r)
    }

    /// One run on an idle or a new worker. `None`: stopped.
    fn on_worker(&self, index: u64, line: String, stop: &dyn Fn() -> bool) -> Option<RunResult> {
        if stop() {
            return None;
        }
        let idle = self.idle.lock().unwrap_or_else(|e| e.into_inner()).pop();
        let mut w = match idle.map_or_else(|| self.start(), Ok) {
            Ok(w) => w,
            Err(m) => return Some(internal(index, format!("no worker can be started: {m}"))),
        };
        if let Err(m) = (w.send)(line) {
            (w.kill)();
            return Some(internal(index, m));
        }
        loop {
            match w.rx.recv_timeout(Duration::from_millis(20)) {
                Ok(l) => match RunResult::from_line(&l) {
                    Some(r) if r.index == index => {
                        self.idle.lock().unwrap_or_else(|e| e.into_inner()).push(w);
                        return Some(r);
                    }
                    _ => {
                        (w.kill)();
                        return Some(internal(index, format!("bad answer of a worker: {l:.200}")));
                    }
                },
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if stop() {
                        (w.kill)();
                        return None;
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    (w.kill)();
                    let m = "the worker ended without a result (crashed or killed)";
                    return Some(internal(index, m.into()));
                }
            }
        }
    }

    fn start(&self) -> Result<Worker, String> {
        match &self.procs {
            Some(t) => start_process(&**t),
            None => start_thread(self.deck.clone(), self.o.opts.clone()),
        }
    }
}

/// Why a `.meas` has no value, in words.
fn stop_text(s: &Stop) -> String {
    match s {
        Stop::Error(m) => m.clone(),
        Stop::Fail(r) => match r {
            FailReason::NoCrossing => "the condition is never met".into(),
            FailReason::CountNotReached => "the condition is met less often than asked for".into(),
            FailReason::OutOfRange => "the point is outside the simulated range".into(),
            FailReason::Interval => "FIND cannot be evaluated over an interval".into(),
            FailReason::Dependent(n) => format!("the measurement {n} it uses has no value"),
            FailReason::Syntax(m) => m.clone(),
            FailReason::NoVector(n) => format!("{n} is not in the results"),
        },
    }
}

/// Sets the status of a finished run from the goals.
fn judge(goals: &[Goal], r: &mut RunResult) {
    if r.status != Status::Ok {
        return;
    }
    let mut missed: Option<String> = None;
    for p in &r.points {
        let at = if p.step.is_empty() {
            String::new()
        } else {
            let s: Vec<String> = p.step.iter().map(|(n, v)| format!("{n}={v}")).collect();
            format!(" at {}", s.join(" "))
        };
        for g in goals {
            let v = p
                .values
                .iter()
                .find(|(n, _)| n.eq_ignore_ascii_case(&g.name));
            let v = match v.map(|(_, v)| v.as_ref().map(|v| g.part.of(*v))) {
                Some(Ok(v)) if !v.is_nan() => v,
                other => {
                    let why = match other {
                        Some(Err(m)) => m.as_str(),
                        _ => "no value",
                    };
                    // worse than a missed limit
                    r.status = Status::Missing;
                    r.reason = format!("{}{at}: {why}", g.name);
                    return;
                }
            };
            let out = match (g.min, g.max) {
                (Some(m), _) if v < m => format!("below {m}"),
                (_, Some(m)) if v > m => format!("above {m}"),
                _ => continue,
            };
            missed.get_or_insert_with(|| format!("{} = {v}{at}: {out}", g.name));
        }
    }
    if let Some(m) = missed {
        r.status = Status::Limit;
        r.reason = m;
    }
}

fn internal(index: u64, reason: String) -> RunResult {
    RunResult {
        index,
        status: Status::Internal,
        reason,
        applied: Vec::new(),
        points: Vec::new(),
        steps: 0,
        notices: Vec::new(),
    }
}

// ---------------------------------------------------------------------------------------------
// workers

/// A worker as the study sees it.
struct Worker {
    send: Box<dyn FnMut(String) -> Result<(), String> + Send>,
    /// Its answers; closed when it ended.
    rx: mpsc::Receiver<String>,
    /// Stops it, also in the middle of a run.
    kill: Box<dyn FnMut() + Send>,
}

fn start_thread(deck: PathBuf, o: Opts) -> Result<Worker, String> {
    let (tx, requests) = mpsc::channel::<String>();
    let (answers, rx) = mpsc::channel::<String>();
    let stop = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&stop);
    std::thread::Builder::new()
        .name("fastspice-run".into())
        .stack_size(par::STACK)
        .spawn(move || {
            let mut r = Runner::open(&deck, o);
            // the sender is dropped with the study
            for line in requests {
                if answers.send(r.answer(&line, Some(&flag))).is_err() {
                    break;
                }
            }
        })
        .map_err(|e| e.to_string())?;
    Ok(Worker {
        send: Box::new(move |l| tx.send(l).map_err(|_| "the run thread ended".to_string())),
        rx,
        kill: Box::new(move || stop.store(true, Ordering::Relaxed)),
    })
}

fn start_process(t: &dyn Transport) -> Result<Worker, String> {
    // one start at a time (`steppool`: pipes must not leak into another worker)
    static START: Mutex<()> = Mutex::new(());
    let c = {
        let _g = START.lock().unwrap_or_else(|e| e.into_inner());
        t.start().map_err(|e| e.to_string())?
    };
    let (answers, rx) = mpsc::channel::<String>();
    let from = c.from;
    std::thread::Builder::new()
        .name("fastspice-run-reader".into())
        .spawn(move || {
            for line in BufReader::new(from).lines() {
                let Ok(line) = line else { return };
                if line.starts_with(ANSWER) {
                    if answers.send(line).is_err() {
                        return;
                    }
                } else {
                    println!("{line}");
                }
            }
        })
        .map_err(|e| e.to_string())?;
    let mut to = c.to;
    Ok(Worker {
        send: Box::new(move |mut l| {
            l.push('\n');
            (to.write_all(l.as_bytes()).and_then(|()| to.flush()))
                .map_err(|e| format!("the worker is gone: {e}"))
        }),
        rx,
        kill: c.kill,
    })
}

impl Drop for Study {
    fn drop(&mut self) {
        for mut w in self
            .idle
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain(..)
        {
            // idle: a thread ends with its channel, a process has nothing to finish
            (w.kill)();
        }
    }
}

/// `--jobs-run-worker deck`: answers the requests on stdin until it ends.
pub fn worker_main(deck: &Path, o: &Opts) -> i32 {
    let mut r = Runner::open(deck, o.clone());
    let lines = crate::steppool::parent_watch();
    for line in lines.iter() {
        let Ok(line) = line else { return 70 };
        if !lines.start_point() {
            return 70;
        }
        let a = r.answer(&line, None);
        let mut out = std::io::stdout().lock();
        if writeln!(out, "{a}").and_then(|()| out.flush()).is_err() {
            return 70;
        }
        lines.end_point();
    }
    0
}

/// The deck and the code caches of one worker.
struct Runner {
    deck: PathBuf,
    o: Opts,
    src: Result<fs_front::Source, JobError>,
    caches: engine::Caches,
}

impl Runner {
    fn open(deck: &Path, mut o: Opts) -> Runner {
        o.meas_precision = Some(MeasPrecision::Double);
        let o = job::with_spill_dir(deck, &o);
        Runner {
            src: job::open_source(deck, &o),
            deck: deck.to_path_buf(),
            o,
            caches: engine::Caches::default(),
        }
    }

    fn answer(&mut self, line: &str, stop: Option<&AtomicBool>) -> String {
        match parse_request(line) {
            Some((index, point, max, set)) => {
                let req = JobRequest::default();
                self.run(index, point, max, &set, stop, &req).0
            }
            None => internal(0, format!("bad request of a run: {line:.200}")),
        }
        .to_line()
    }

    fn run(
        &mut self,
        index: u64,
        point: Option<usize>,
        max: Option<u64>,
        set: &Resolved,
        stop: Option<&AtomicBool>,
        req: &JobRequest,
    ) -> (RunResult, Option<String>) {
        let mut log = None;
        let limit = StepLimit::new(max.unwrap_or(u64::MAX));
        let ctl = Control {
            deadline: None,
            cancel: stop,
            limit: Some(&limit),
        };
        let mut applied = Vec::new();
        let r = match &mut self.src {
            Err(e) => Err(e.clone()),
            Ok(src) => job::source_run(src, set, point, &self.o).and_then(|(d, a)| {
                applied = a;
                if let Some(p) = &req.raw {
                    job::check_fra_targets(&self.deck, p, &d.circuits[0])?;
                }
                job::run_deck(
                    &self.deck,
                    &d,
                    &self.o,
                    req,
                    ctl,
                    &self.caches,
                    Vec::new(),
                    true,
                    Instant::now(),
                )
            }),
        };
        let mut out = RunResult {
            applied,
            steps: limit.used(),
            ..internal(index, String::new())
        };
        match r {
            Ok(j) => {
                log = j.log;
                out.status = Status::Ok;
                out.notices = j.notices.into_iter().map(|n| n.message).collect();
                out.points = (j.steps.into_iter())
                    .map(|s| PointValues {
                        step: s.values,
                        values: (s.meas.into_iter())
                            .map(|m| (m.name, m.value.map_err(|e| stop_text(&e))))
                            .collect(),
                    })
                    .collect();
            }
            Err(_) if limit.exceeded() => {
                out.status = Status::Stopped;
                // the step that passed the limit was not done
                out.steps = max.unwrap_or(out.steps);
                out.reason = format!("stopped after {} steps (max_steps)", out.steps);
            }
            Err(e) => {
                out.status = match e {
                    JobError::Internal(_) => Status::Internal,
                    _ => Status::Failed,
                };
                out.reason = e.message();
                if let JobError::Failed(f) = e {
                    out.notices = f.notices.into_iter().map(|n| n.message).collect();
                }
            }
        }
        (out, log)
    }
}

// ---------------------------------------------------------------------------------------------
// lines

const ANSWER: &str = "fs-run\t";

/// Tab-separated fields; a tab, line end or backslash in a text is escaped.
#[derive(Default)]
struct Line(String);

impl Line {
    fn text(&mut self, s: &str) -> &mut Self {
        if !self.0.is_empty() {
            self.0.push('\t');
        }
        for c in s.chars() {
            match c {
                '\\' => self.0.push_str("\\\\"),
                '\t' => self.0.push_str("\\t"),
                '\n' => self.0.push_str("\\n"),
                '\r' => self.0.push_str("\\r"),
                c => self.0.push(c),
            }
        }
        self
    }
    fn int(&mut self, n: u64) -> &mut Self {
        self.text(&n.to_string())
    }
    fn num(&mut self, v: f64) -> &mut Self {
        self.text(&format!("{:x}", v.to_bits()))
    }
    fn slot(&mut self, s: &Slot) -> &mut Self {
        let (k, n, p) = match s {
            Slot::Param(n) => ("p", n.as_str(), ""),
            Slot::Temp => ("t", "", ""),
            Slot::Main(n) => ("v", n.as_str(), ""),
            Slot::Inst(n, p) => ("i", n.as_str(), p.as_str()),
            Slot::Copy(n, p) => ("c", n.as_str(), p.as_str()),
            Slot::Model(n, p) => ("m", n.as_str(), p.as_str()),
        };
        self.text(k).text(n).text(p)
    }
}

struct Fields<'a>(std::str::Split<'a, char>);

impl Fields<'_> {
    fn text(&mut self) -> Option<String> {
        let mut out = String::new();
        let mut it = self.0.next()?.chars();
        while let Some(c) = it.next() {
            out.push(match c {
                '\\' => match it.next()? {
                    't' => '\t',
                    'n' => '\n',
                    'r' => '\r',
                    c => c,
                },
                c => c,
            });
        }
        Some(out)
    }
    fn int(&mut self) -> Option<u64> {
        self.0.next()?.parse().ok()
    }
    fn num(&mut self) -> Option<f64> {
        let b = u64::from_str_radix(self.0.next()?, 16).ok()?;
        Some(f64::from_bits(b))
    }
    fn slot(&mut self) -> Option<Slot> {
        let (k, n, p) = (self.text()?, self.text()?, self.text()?);
        Some(match k.as_str() {
            "p" => Slot::Param(n),
            "t" => Slot::Temp,
            "v" => Slot::Main(n),
            "i" => Slot::Inst(n, p),
            "c" => Slot::Copy(n, p),
            "m" => Slot::Model(n, p),
            _ => return None,
        })
    }
    /// A count and that many items.
    fn list<T>(&mut self, mut item: impl FnMut(&mut Self) -> Option<T>) -> Option<Vec<T>> {
        (0..self.int()?).map(|_| item(self)).collect()
    }
}

fn request(index: u64, point: Option<usize>, max: Option<u64>, set: &Resolved) -> String {
    let mut l = Line::default();
    l.text("run").int(index);
    l.text(&point.map_or("-".into(), |p| p.to_string()));
    l.text(&max.map_or("-".into(), |m| m.to_string()));
    l.int(set.slots().len() as u64);
    for (slot, ops) in set.slots() {
        l.slot(slot).int(ops.len() as u64);
        for op in ops {
            let (k, v) = match op {
                Op::Set(v) => ("=", v),
                Op::Scale(v) => ("*", v),
                Op::Add(v) => ("+", v),
            };
            l.text(k).num(*v);
        }
    }
    l.0
}

type Request = (u64, Option<usize>, Option<u64>, Resolved);

fn parse_request(line: &str) -> Option<Request> {
    let mut f = Fields(line.split('\t'));
    if f.text()? != "run" {
        return None;
    }
    let index = f.int()?;
    let mut opt = || match f.text()?.as_str() {
        "-" => Some(None),
        n => n.parse::<u64>().ok().map(Some),
    };
    let (point, max) = (opt()?, opt()?);
    let point = match point {
        Some(p) => Some(usize::try_from(p).ok()?),
        None => None,
    };
    let mut set = Resolved::default();
    let slots = f.list(|f| {
        let slot = f.slot()?;
        let ops = f.list(|f| {
            let k = f.text()?;
            let v = f.num()?;
            Some(match k.as_str() {
                "=" => Op::Set(v),
                "*" => Op::Scale(v),
                "+" => Op::Add(v),
                _ => return None,
            })
        })?;
        Some((slot, ops))
    })?;
    for (slot, ops) in slots {
        set.push(slot, ops);
    }
    Some((index, point, max, set))
}

impl RunResult {
    fn to_line(&self) -> String {
        let mut l = Line::default();
        l.text(ANSWER.trim_end()).int(self.index);
        l.text(self.status.name())
            .text(&self.reason)
            .int(self.steps);
        l.int(self.applied.len() as u64);
        for a in &self.applied {
            l.slot(&a.slot).num(a.value);
        }
        l.int(self.points.len() as u64);
        for p in &self.points {
            l.int(p.step.len() as u64);
            for (n, v) in &p.step {
                l.text(n).num(*v);
            }
            l.int(p.values.len() as u64);
            for (n, v) in &p.values {
                l.text(n);
                match v {
                    Ok(Num::R(x)) => l.text("r").num(*x),
                    Ok(Num::C(z)) => l.text("c").num(z.re).num(z.im),
                    Err(m) => l.text("-").text(m),
                };
            }
        }
        l.int(self.notices.len() as u64);
        for n in &self.notices {
            l.text(n);
        }
        l.0
    }

    fn from_line(line: &str) -> Option<RunResult> {
        let mut f = Fields(line.split('\t'));
        if f.text()? != ANSWER.trim_end() {
            return None;
        }
        Some(RunResult {
            index: f.int()?,
            status: Status::parse(&f.text()?)?,
            reason: f.text()?,
            steps: f.int()?,
            applied: f.list(|f| {
                Some(Applied {
                    slot: f.slot()?,
                    value: f.num()?,
                })
            })?,
            points: f.list(|f| {
                Some(PointValues {
                    step: f.list(|f| Some((f.text()?, f.num()?)))?,
                    values: f.list(|f| {
                        let n = f.text()?;
                        let v = match f.text()?.as_str() {
                            "r" => Ok(Num::R(f.num()?)),
                            "c" => Ok(Num::C(C64 {
                                re: f.num()?,
                                im: f.num()?,
                            })),
                            _ => Err(f.text()?),
                        };
                        Some((n, v))
                    })?,
                })
            })?,
            notices: f.list(Fields::text)?,
        })
    }
}

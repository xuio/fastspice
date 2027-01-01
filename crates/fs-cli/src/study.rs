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
//! - without a model cache, in both directions before these lines: `model ...`, a fitted model of an S-parameter
//!   file or line that the other side may not have (as in [`crate::steppool`]): no process fits again what another
//!   one has fitted. A damaged one costs a fit, never a result,
//!
//! fields separated by tabs, numbers as the bits of the f64. A process that ends without its
//! answer fails its run with [`Status::Internal`]; the next run gets a new one.

use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader, Write};
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use fs_front::FrontOptions;
use fs_front::typed::rewire::at_home;
use fs_front::vary::{Applied, Catalog, Op, Override, Resolved, Slot};
use fs_ir::transtate::{TranSave, TranState};
use fs_ir::{Analysis, Circuit, FuncDef};
use fs_out::AnalysisKind;
use fs_out::meas::MeasSpec;
use fs_out::meas::eval::{FailReason, Num, Stop};
use fs_out::meas::parse::parse_meas;
use fs_out::plot::C64;
use fs_out::post::MeasPrecision;
use fs_sparam::stored;
use fs_spec::stack::until;

use crate::engine;
use crate::job::{self, Control, JobError, JobRequest, Opts, StepLimit, VecData, VectorSel};
use crate::meas_sort::{Card, Sort, sort_of};
use crate::par::{self, MemBudget};
use crate::points::Points;
use crate::steppool::{Conn, Transport, model_from, model_line};

pub mod hosts;
pub mod many;

use hosts::{Hosts, There};

/// The hidden flag that makes `fastspice` a run worker of one deck.
pub const RUN_WORKER_FLAG: &str = "--jobs-run-worker";
/// Its options for other parts on the board (`PART=MODEL`), and for their model files.
pub const SWAP_FLAG: &str = "--jobs-swap";
pub const SWAP_FILE_FLAG: &str = "--jobs-swap-file";
/// A place whose part is chosen per run, then its choices, one flag for each.
pub const PLACE_FLAG: &str = "--jobs-place";
pub const PLACE_PART_FLAG: &str = "--jobs-place-part";
/// ... and for the values the goals name themselves ([`fs_front::Swaps::values`]).
pub const VALUE_FLAG: &str = "--jobs-value";

/// The options that give a worker process the parts `s`.
pub fn swap_args(s: &fs_front::Swaps) -> Vec<String> {
    let parts =
        (s.parts.iter()).flat_map(|p| [SWAP_FLAG.into(), format!("{}={}", p.elem, p.model)]);
    let files = (s.files.iter()).flat_map(|f| [SWAP_FILE_FLAG.into(), f.to_string_lossy().into()]);
    let values = (s.values.iter()).flat_map(|v| [VALUE_FLAG.into(), v.clone()]);
    let places = s.places.iter().flat_map(|p| {
        let part = |c: &String| [PLACE_PART_FLAG.into(), c.clone()];
        let all: Vec<String> = p.choices.iter().flat_map(part).collect();
        [vec![PLACE_FLAG.into(), p.elem.clone()], all].concat()
    });
    parts.chain(files).chain(values).chain(places).collect()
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
    /// card that gives a number itself ([`reads_real`]).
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

    /// [`Part::of`] when it is a number that can be judged ([`fs_analysis::stats::usable`]).
    pub fn usable(self, v: Num) -> Option<f64> {
        use fs_analysis::stats::usable;
        let there = match v {
            Num::R(x) => usable(x),
            Num::C(z) => usable(z.re) && usable(z.im),
        };
        Some(self.of(v)).filter(|x| there && usable(*x))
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

/// Gives a column of a run by its name.
pub type Columns<'a> = &'a dyn Fn(&str) -> Option<Vec<f64>>;

/// Gives a column of a `.hb` run by its name: one complex value (re, im) per line.
pub type Lines<'a> = &'a dyn Fn(&str) -> Option<Vec<(f64, f64)>>;

/// Reads the waveforms of a run where it was made; what it gives is added to the run's values
/// ([`PointValues::values`]). Only for runs on threads.
pub trait WaveReader: Send + Sync + std::fmt::Debug {
    /// The columns it needs, as `V(out)`, `I(R1)`.
    fn columns(&self) -> Vec<String>;
    /// `set`: the values of the run. `col` gives a column by its name in [`WaveReader::columns`],
    /// `None`: the run has none. `settled`: a `.tran ... steady` that stopped by itself.
    fn read(
        &self,
        set: &[Applied],
        t: &[f64],
        col: Columns<'_>,
        settled: bool,
    ) -> Vec<(String, Value)>;
    /// What more there is to say about a `.tran ... steady` that did not stop by itself; `ahead`:
    /// [`job::StepResult::ahead`].
    fn unsettled(
        &self,
        _: &[Applied],
        _ahead: &[(String, fs_spec::steady::Ahead)],
        _t: &[f64],
        _: Columns<'_>,
    ) -> Vec<(String, Value)> {
        Vec::new()
    }
    /// The deck has `.hb` in place of `.tran`: [`WaveReader::read_lines`] is called.
    fn lines(&self) -> bool {
        false
    }
    /// The same from the spectrum of a `.hb` run; `f`: the frequencies, from 0 Hz.
    fn read_lines(&self, _: &[Applied], _f: &[f64], _: Lines<'_>) -> Vec<(String, Value)> {
        Vec::new()
    }
}

/// How a run of an `.ac` study is done ([`engine::Short`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    /// The whole circuit, as `fastspice -b` does it: every result that is reported.
    Whole,
    /// With what the runs have in common: for the search.
    Short,
    /// The result of [`Way::Whole`], and a check that the short way gives the same. Else the run has
    /// the notice [`SHORT_OFF`].
    Both,
}

/// [`Way::Both`] found a difference: the study has to go [`Way::Whole`].
pub const SHORT_OFF: &str = "fs:study:short_off";
/// What the user is told then.
pub const SHORT_WARNING: &str = "the short calculation of the .ac runs did not agree with the whole \
     circuit, so every run solves the whole circuit";
/// Runs from which it pays to look for the common part.
const SHORT_FROM: usize = 50;

/// `o` for a study after [`SHORT_OFF`]; the option is in the header of its journal.
pub fn whole_only(o: &Opts) -> Opts {
    let mut o = o.clone();
    o.options.push((engine::AC_SHORT.into(), -1.0));
    o
}

/// Whether the parts that change are looked at one by one (`true`: [`Way::Both`]), and their names.
type Ask = Option<(bool, Vec<String>)>;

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
    /// The same for single runs, by their number.
    pub most: Arc<BTreeMap<u64, u64>>,
    /// Ends a run after this time. Runs on threads only; which runs it ends depends on the
    /// machine and on what else runs there.
    pub time_limit: Option<Duration>,
    pub goals: Vec<Goal>,
    pub reader: Option<Arc<dyn WaveReader>>,
    /// Runs on threads only: the time all runs have in common is simulated once.
    pub settled: Option<Settled>,
    /// The runs are done there, as many at the same time as these machines allow.
    pub hosts: Option<Arc<Hosts>>,
}

impl StudyOptions {
    pub fn new(opts: Opts) -> StudyOptions {
        StudyOptions {
            opts,
            jobs: 1,
            mem: None,
            max_steps: None,
            most: Arc::default(),
            time_limit: None,
            goals: Vec::new(),
            reader: None,
            settled: None,
            hosts: None,
        }
    }

    /// The most steps of the run `index`.
    pub(crate) fn steps_of(&self, index: u64) -> Option<u64> {
        let l = self.most.get(&index).copied();
        self.max_steps.into_iter().chain(l).min()
    }
}

/// Results of a study on several machines that may wait for an earlier run: a machine that went
/// silent holds its runs for up to [`crate::wire::DEAD_AFTER`], and the others go on meanwhile.
const AHEAD: usize = 4096;

/// Two states agree within this part of a value, or this many V or A, the accuracy of a run
/// (default reltol and vntol): another gain in the matrix rounds the last digits in another way,
/// and that moves the time steps of a converter (measured: 3e-5).
const SAME: (f64, f64) = (1e-3, 1e-6);

type Cell = Arc<Mutex<Option<Option<Arc<TranState>>>>>;

/// Runs of one circuit that differ only from the time `at` on: the state there is found
/// once for each set of the other values, by the run that needs it first, and all start from it.
/// It is used only when nothing of what differs is there before `at`: the state with it switched
/// off and the one with it at its largest must agree in every unknown ([`SAME`]). Else, and when the time before
/// cannot be run alone, every run is a whole one.
#[derive(Clone, Debug)]
pub struct Settled {
    at: f64,
    /// Parameters that act from `at` on only: name, value that switches it off, largest value.
    acts: Vec<(String, f64, f64)>,
    states: Arc<Mutex<HashMap<String, Cell>>>,
}

impl Settled {
    pub fn new(at: f64, acts: Vec<(String, f64, f64)>) -> Settled {
        Settled {
            at,
            acts,
            states: Arc::default(),
        }
    }

    fn acts(&self, s: &Slot) -> Option<&(String, f64, f64)> {
        self.acts
            .iter()
            .find(|a| matches!(s, Slot::Param(n) if *n == a.0))
    }

    /// The place of the state that the run `set` starts from.
    fn cell(&self, set: &Resolved) -> Cell {
        let other = set.slots().iter().filter(|s| self.acts(&s.0).is_none());
        let key = format!("{:?}", other.collect::<Vec<_>>());
        let mut all = self.states.lock().unwrap_or_else(|e| e.into_inner());
        Arc::clone(all.entry(key).or_default())
    }

    /// `set` with everything that acts later switched off, or at its largest.
    fn before(&self, set: &Resolved, largest: bool) -> Resolved {
        let mut r = Resolved::default();
        for (s, ops) in set.slots() {
            let ops = match self.acts(s) {
                Some(a) => vec![Op::Set(if largest { a.2 } else { a.1 })],
                None => ops.clone(),
            };
            r.push(s.clone(), ops);
        }
        r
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

/// The result of the card is a number and no complex signal: `mag()`, `ph()`, a time, a constant,
/// `PARAM` of those, or a level (`FIND db(V(out))`, `if(c,db(V(a)),db(V(b)))`, a `.func` of the
/// deck around it). The engine may keep such a value as a complex number with the value in the
/// real part, so a goal reads that part and takes no dB of it. The same rule as in `analyze stats`.
pub fn reads_real(card: &MeasSpec, cards: &[MeasSpec], funcs: &[FuncDef]) -> bool {
    let all: Vec<Card> = cards.iter().map(Card::of).collect();
    sort_of(&Card::of(card), &all, funcs) != Sort::Signal
}

/// A deck opened for many runs.
pub struct Study {
    deck: PathBuf,
    o: StudyOptions,
    catalog: Catalog,
    /// The `.meas` cards that give a number ([`reads_real`]), lower case.
    numbers: Vec<String>,
    /// `.step` points of the deck as written.
    points: usize,
    procs: Option<Box<dyn Transport + Send>>,
    there: Option<There>,
    idle: Mutex<Vec<Worker>>,
    /// Working memory of one run, bytes.
    each: AtomicU64,
    /// Unknowns of the circuit.
    pub unknowns: usize,
    /// Its S-parameter files.
    pub snps: Vec<fs_ir::SnpBlock>,
    /// The runs may go [`Way::Short`]: an `.ac` that nothing forbids it.
    ac: bool,
    /// The elements that change in it; empty: every run is [`Way::Whole`].
    changing: Vec<String>,
}

impl Study {
    /// [`Study::open`] of a deck that a command made from the one that `user` reads: an error names
    /// the line there.
    pub fn open_made(
        deck: &Path,
        o: StudyOptions,
        user: &FrontOptions,
    ) -> Result<Study, StudyError> {
        let made = o.opts.swaps.text.clone().unwrap_or_default();
        Study::open(deck, o, None).map_err(|mut e| {
            if let StudyError::Job(JobError::Declined(found)) = &mut e {
                for f in found {
                    f.text = at_home(&f.text, deck, user, &made);
                    f.loc = f.loc.take().map(|l| at_home(&l, deck, user, &made));
                }
            }
            e
        })
    }

    /// Reads the deck and checks that it can run as written. `procs`: the workers are processes
    /// (else threads).
    pub fn open(
        deck: &Path,
        mut o: StudyOptions,
        procs: Option<Box<dyn Transport + Send>>,
    ) -> Result<Study, StudyError> {
        if o.reader.is_some() {
            if procs.is_some() || o.hosts.is_some() {
                return Err(StudyError::Input(vec![
                    "internal: waveforms are read on threads only".into(),
                ]));
            }
            o.opts.raw_double = true;
        }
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
        let funcs = &d.circuits[0].funcs;
        let mut missing = Vec::new();
        for g in &mut o.goals {
            match cards.iter().find(|c| c.name.eq_ignore_ascii_case(&g.name)) {
                Some(c) if g.part == Part::Db && reads_real(c, &cards, funcs) => g.part = Part::Re,
                Some(_) => {}
                None => missing.push(format!("{}: no .meas of this deck has that name", g.name)),
            }
        }
        if !missing.is_empty() {
            return Err(StudyError::Input(missing));
        }
        let each = match o.mem {
            _ if o.mem.is_some() || o.hosts.is_some() => {
                engine::work_bytes(&d.circuits[0], o.opts.spec, &engine::Caches::default()).bytes()
            }
            _ => 0,
        };
        let there = (o.hosts.as_ref()).map(|h| There::new(h, deck, &o.opts, each));
        Ok(Study {
            deck: deck.to_path_buf(),
            catalog: src.catalog(),
            numbers: (cards.iter().filter(|c| reads_real(c, &cards, funcs)))
                .map(|c| c.name.to_lowercase())
                .collect(),
            points: d.circuits.len(),
            unknowns: d.circuits[0].unknowns.len(),
            snps: d.circuits[0].snps.clone(),
            ac: matches!(d.circuits[0].analyses[..], [Analysis::Ac { hb: false, .. }])
                && !d.circuits[0].snps.is_empty()
                && !(d.circuits[0].options.other.iter()).any(|p| {
                    p.key == engine::AC_SHORT && !matches!(p.value, fs_ir::Value::Num(x) if x > 0.0)
                }),
            changing: Vec::new(),
            o,
            procs,
            there: there.transpose()?,
            idle: Mutex::new(Vec::new()),
            each: AtomicU64::new(each),
        })
    }

    /// The part to take of the value of the `.meas` `name` when a goal asks for `part`: a card
    /// that gives a number itself has it in the real part.
    pub fn part_to_read(&self, name: &str, part: Part) -> Part {
        if part == Part::Db && self.numbers.contains(&name.to_lowercase()) {
            Part::Re
        } else {
            part
        }
    }

    /// About `runs` runs will change what `set` names, and nothing else: the list of changing parts,
    /// before the first run ([`Way`]).
    pub fn shorten(&mut self, set: &[Override], runs: usize) -> Result<(), StudyError> {
        if self.ac && runs >= SHORT_FROM {
            let set = self
                .catalog
                .resolve(set)
                .map_err(|e| StudyError::Input(e.0))?;
            let mut names: Vec<String> = (set.slots().iter())
                .filter_map(|(s, _)| match s {
                    Slot::Main(n) | Slot::Part(n) | Slot::Inst(n, _) | Slot::Copy(n, _) => {
                        Some(n.clone())
                    }
                    Slot::Param(_) | Slot::Temp | Slot::Model(..) => None,
                })
                .collect();
            names.sort_unstable();
            names.dedup();
            self.changing = names;
        }
        Ok(())
    }

    /// One run as a study with these values does it on the short way.
    pub fn short_again(&mut self, set: &[Override]) -> Result<RunResult, StudyError> {
        self.shorten(set, SHORT_FROM)?;
        let spec = RunSpec {
            overrides: set.to_vec(),
            ..RunSpec::default()
        };
        let mut out = internal(0, String::new());
        self.run_batch_by(
            &[spec],
            |_| Way::Short,
            None,
            |r| {
                out = r;
                ControlFlow::Break(())
            },
        )?;
        Ok(out)
    }

    /// Runs may differ from [`Way::Whole`] in the last digits.
    pub fn is_short(&self) -> bool {
        !self.changing.is_empty()
    }

    fn ask(&self, way: Way) -> Ask {
        (way != Way::Whole && self.is_short()).then(|| (way == Way::Both, self.changing.clone()))
    }

    /// The working memory of one run, bytes (0 without [`StudyOptions::mem`]).
    pub fn work_bytes(&self) -> u64 {
        self.each.load(Ordering::SeqCst)
    }

    /// The engine options of the runs.
    pub fn opts(&self) -> &Opts {
        &self.o.opts
    }

    /// `.step` points of the deck as written (1 without `.step`).
    pub fn points(&self) -> usize {
        self.points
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
        sink: impl FnMut(RunResult) -> ControlFlow<()>,
    ) -> Result<(), StudyError> {
        self.run_batch_by(specs, |_| Way::Whole, cancel, sink)
    }

    /// [`Study::run_batch`], each run the way `way` says (by its place in `specs`).
    pub fn run_batch_by(
        &self,
        specs: &[RunSpec],
        way: impl Fn(usize) -> Way + Sync,
        cancel: Option<&AtomicBool>,
        mut sink: impl FnMut(RunResult) -> ControlFlow<()>,
    ) -> Result<(), StudyError> {
        let sets = self.check(specs)?;
        // elsewhere each machine looks after its own memory
        let (jobs, mem) = match &self.o.hosts {
            Some(h) => (h.lanes(), None),
            None => (self.o.jobs.max(1), self.o.mem),
        };
        let mut window = jobs.saturating_mul(par::WINDOW_PER_THREAD);
        if self.o.hosts.is_some() {
            window = window.max(AHEAD);
        }
        let budget = MemBudget::new(mem.unwrap_or(u64::MAX));
        let stopped = || cancel.is_some_and(|c| c.load(Ordering::Relaxed));
        let mut cancelled = false;
        par::ordered_each(
            specs.len(),
            (jobs, window),
            &budget,
            |_| &self.each,
            |i, stop| {
                let line = request(
                    specs[i].index,
                    specs[i].point,
                    self.o.steps_of(specs[i].index),
                    &sets[i],
                    &self.ask(way(i)),
                );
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
            let lost = self.o.hosts.as_ref().and_then(|h| h.error());
            return Err(lost.unwrap_or(JobError::Cancelled.into()));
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
        w.reader.clone_from(&self.o.reader);
        w.time_limit = self.o.time_limit;
        w.settled.clone_from(&self.o.settled);
        let max = self.o.steps_of(spec.index);
        w.shorten(&self.ask(Way::Both));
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

    /// The time axis and the columns `names` of one run (those it has), in this thread.
    pub fn waves(&self, spec: &RunSpec, names: &[String]) -> Result<Waves, StudyError> {
        Ok(self.waves_said(spec, names)?.0)
    }

    /// [`Study::waves`] and the notices of the run.
    pub fn waves_said(
        &self,
        spec: &RunSpec,
        names: &[String],
    ) -> Result<(Waves, Vec<String>), StudyError> {
        let set = self.check(std::slice::from_ref(spec))?.swap_remove(0);
        let mut w = Runner::open(&self.deck, self.o.opts.clone());
        let keep = Arc::new(Keep(names.to_vec(), Mutex::default()));
        w.reader = Some(keep.clone());
        let req = JobRequest::default();
        let (r, _) = w.run(spec.index, spec.point, self.o.max_steps, &set, None, &req);
        if r.status != Status::Ok {
            return Err(StudyError::Input(vec![r.reason]));
        }
        let got = std::mem::take(&mut *keep.1.lock().unwrap_or_else(|e| e.into_inner()));
        Ok((got, r.notices))
    }

    /// One run on an idle or a new worker. `None`: stopped.
    fn on_worker(&self, index: u64, line: String, stop: &dyn Fn() -> bool) -> Option<RunResult> {
        if stop() {
            return None;
        }
        if let Some(t) = &self.there {
            return t.run(self, index, &line, stop);
        }
        let idle = self.idle.lock().unwrap_or_else(|e| e.into_inner()).pop();
        let mut w = match idle.map_or_else(|| self.start(), Ok) {
            Ok(w) => w,
            Err(m) => return Some(internal(index, format!("no worker can be started: {m}"))),
        };
        match exchange(&mut w, index, line, stop) {
            End::Answer(r) => {
                self.idle.lock().unwrap_or_else(|e| e.into_inner()).push(w);
                Some(r)
            }
            End::Stopped => None,
            End::Gone(m) => Some(internal(index, m)),
        }
    }

    fn start(&self) -> Result<Worker, String> {
        match &self.procs {
            Some(t) => start_process(&**t),
            None => start_thread(
                self.deck.clone(),
                self.o.opts.clone(),
                self.o.reader.clone(),
                self.o.time_limit,
                self.o.settled.clone(),
            ),
        }
    }
}

/// Time and named columns of a run.
pub type Waves = (Vec<f64>, Vec<(String, Vec<f64>)>);

/// Keeps the columns it reads ([`Study::waves`]).
#[derive(Debug)]
struct Keep(Vec<String>, Mutex<Waves>);

impl WaveReader for Keep {
    fn columns(&self) -> Vec<String> {
        self.0.clone()
    }
    fn read(&self, _: &[Applied], t: &[f64], col: Columns<'_>, _: bool) -> Vec<(String, Value)> {
        let cols = (self.0.iter())
            .filter_map(|n| Some((n.clone(), col(n)?)))
            .collect();
        *self.1.lock().unwrap_or_else(|e| e.into_inner()) = (t.to_vec(), cols);
        Vec::new()
    }
}

/// Why a `.meas` has no value, in words.
pub(crate) fn stop_text(s: &Stop) -> String {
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
            // a MAX or MIN over no usable point is -inf or +inf: inside a one-sided limit, but
            // no value
            let v = match v.map(|(_, v)| v.as_ref().map(|v| g.part.usable(*v))) {
                Some(Ok(Some(v))) => v,
                other => {
                    let why = match other {
                        Some(Err(m)) => m.as_str(),
                        Some(Ok(_)) => "no finite value",
                        None => "no value",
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

/// How a request to a worker ended.
enum End {
    Answer(RunResult),
    /// `stop` said so; the worker was stopped.
    Stopped,
    /// The worker is gone, and why.
    Gone(String),
}

/// Sends `line`, the run `index`, and waits for its answer.
fn exchange(w: &mut Worker, index: u64, line: String, stop: &dyn Fn() -> bool) -> End {
    let end = match (w.send)(line) {
        Ok(()) => loop {
            match w.rx.recv_timeout(Duration::from_millis(20)) {
                Ok(l) => match RunResult::from_line(&l) {
                    Some(r) if r.index == index => return End::Answer(r),
                    _ => break End::Gone(format!("bad answer of a worker: {l:.200}")),
                },
                Err(mpsc::RecvTimeoutError::Timeout) if stop() => break End::Stopped,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    let m = "the worker ended without a result (crashed or killed)";
                    break End::Gone(m.into());
                }
            }
        },
        Err(m) => End::Gone(m),
    };
    (w.kill)();
    end
}

/// The browser build has no thread to spare: the run is done where it is asked for. It cannot be
/// stopped in the middle; the page ends the whole engine instead.
#[cfg(target_family = "wasm")]
fn start_thread(
    deck: PathBuf,
    o: Opts,
    reader: Option<Arc<dyn WaveReader>>,
    time_limit: Option<Duration>,
    settled: Option<Settled>,
) -> Result<Worker, String> {
    let (answers, rx) = mpsc::channel::<String>();
    let mut r = Runner::open(&deck, o);
    r.reader = reader;
    r.time_limit = time_limit;
    r.settled = settled;
    Ok(Worker {
        send: Box::new(move |l| {
            (answers.send(r.answer(&l, None))).map_err(|_| "the study ended".to_string())
        }),
        rx,
        kill: Box::new(|| {}),
    })
}

#[cfg(not(target_family = "wasm"))]
fn start_thread(
    deck: PathBuf,
    o: Opts,
    reader: Option<Arc<dyn WaveReader>>,
    time_limit: Option<Duration>,
    settled: Option<Settled>,
) -> Result<Worker, String> {
    let (tx, requests) = mpsc::channel::<String>();
    let (answers, rx) = mpsc::channel::<String>();
    let stop = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&stop);
    std::thread::Builder::new()
        .name("fastspice-run".into())
        .stack_size(par::STACK)
        .spawn(move || {
            let mut r = Runner::open(&deck, o);
            r.reader = reader;
            r.time_limit = time_limit;
            r.settled = settled;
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
    over(c)
}

/// The worker at the other end of `c`.
fn over(c: Conn) -> Result<Worker, String> {
    let (answers, rx) = mpsc::channel::<String>();
    let from = c.from;
    std::thread::Builder::new()
        .name("fastspice-run-reader".into())
        .spawn(move || {
            for line in BufReader::new(from).lines() {
                let Ok(line) = line else { return };
                if let Some(m) = line.strip_prefix(MODEL) {
                    if let Some(h) = model_from(m) {
                        stored::take_over(h);
                    }
                } else if line.starts_with(ANSWER) {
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
    // so many of the models known here it has
    let mut models = 0;
    Ok(Worker {
        send: Box::new(move |mut l| {
            l.push('\n');
            let new = stored::handed(models);
            models += new.len();
            (new.iter())
                .try_for_each(|h| to.write_all(model_line(h).as_bytes()))
                .and_then(|()| to.write_all(l.as_bytes()))
                .and_then(|()| to.flush())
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
    if !stored::has_disk() {
        stored::hand_over();
    }
    for line in lines.iter() {
        let Ok(line) = line else { return 70 };
        if let Some(m) = line.strip_prefix(MODEL) {
            if let Some(h) = model_from(m) {
                stored::take_over(h);
            }
            continue;
        }
        let known = stored::handed_count();
        if !lines.start_point() {
            return 70;
        }
        let a = r.answer(&line, None);
        let mut out = std::io::stdout().lock();
        let models = stored::handed(known);
        let sent = (models.iter()).try_for_each(|h| out.write_all(model_line(h).as_bytes()));
        if sent.is_err() {
            return 70;
        }
        if writeln!(out, "{a}").and_then(|()| out.flush()).is_err() {
            return 70;
        }
        lines.end_point();
        if engine::phases_on() {
            engine::phase_line(format_args!(
                "fastspice: phases run worker {}: fits {}",
                std::process::id(),
                stored::made()
            ));
        }
    }
    0
}

/// The deck and the code caches of one worker.
struct Runner {
    deck: PathBuf,
    o: Opts,
    src: Result<fs_front::Source, JobError>,
    caches: engine::Caches,
    reader: Option<Arc<dyn WaveReader>>,
    time_limit: Option<Duration>,
    settled: Option<Settled>,
    /// The short way of the last list of changing elements.
    short: Option<(Vec<String>, Option<Arc<engine::Short>>)>,
}

/// The longest step of the `.tran` of `c`.
fn ceiling(c: &Circuit) -> f64 {
    match c.analyses[..] {
        [Analysis::Tran { tstop, tmax, .. }, ..] => {
            fs_spec::wave::lt_maxstep(Some(tstop), tmax, c.options.maxstep)
        }
        _ => f64::INFINITY,
    }
}

/// Its `.tran` lasts `f(tstop)` with steps up to `step`.
fn lasts(c: &mut Circuit, step: f64, f: impl Fn(f64) -> f64) {
    if let Some(Analysis::Tran { tstop, tmax, .. }) = c.analyses.first_mut() {
        (*tstop, *tmax) = (f(*tstop), Some(step));
    }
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
            reader: None,
            time_limit: None,
            settled: None,
            short: None,
        }
    }

    /// The next run goes the way `ask`. What the runs share comes from the deck as written and the
    /// list of names, never from a run: so it is the same in every worker and after a restart.
    fn shorten(&mut self, ask: &Ask) {
        self.caches.short = None;
        let (Some((both, names)), Ok(src)) = (ask, &mut self.src) else {
            return;
        };
        if self.short.as_ref().is_none_or(|s| s.0 != *names) {
            let d = job::source_run(src, &Resolved::default(), Some(0), &self.o).ok();
            let s = d.and_then(|(d, _)| {
                engine::short(d.circuits.first()?, names, self.o.spec, &self.caches)
            });
            self.short = Some((names.clone(), s));
        }
        self.caches.short = self.short.as_ref().and_then(|s| s.1.clone());
        if let Some(s) = &self.caches.short {
            s.both.store(*both, Ordering::Relaxed);
            s.off.store(false, Ordering::Relaxed);
        }
    }

    /// The state the run `set` can start from ([`Settled`]). `None`: it has to be a whole one.
    fn state(&mut self, set: &Resolved, stop: Option<&AtomicBool>) -> Option<Arc<TranState>> {
        let all = self.settled.clone()?;
        let cell = all.cell(set);
        // the others that need the same state wait here for it
        let mut cell = cell.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(known) = &*cell {
            return known.clone();
        }
        let mut found =
            [false, true].map(|largest| self.settle(&all.before(set, largest), all.at, stop));
        let quiet = found[0].take();
        if stop.is_some_and(|s| s.load(Ordering::Relaxed)) {
            return None;
        }
        let near =
            |a: f64, b: f64| (a - b).abs() <= SAME.0 * fs_spec::fmax(a.abs(), b.abs()) + SAME.1;
        let agree = |a: &TranState, b: &TranState| {
            let mut all = a.unknowns.iter().zip(&b.unknowns);
            a.unknowns.len() == b.unknowns.len() && all.all(|(a, b)| near(a.1, b.1))
        };
        let same = quiet.filter(|q| found[1].as_ref().is_some_and(|l| agree(q, l)));
        cell.insert(same).clone()
    }

    fn settle(
        &mut self,
        set: &Resolved,
        at: f64,
        stop: Option<&AtomicBool>,
    ) -> Option<Arc<TranState>> {
        let src = self.src.as_mut().ok()?;
        let end = self.time_limit.map(|d| Instant::now() + d);
        let (mut d, _) = until(end, || job::source_run(src, set, None, &self.o)).ok()?;
        let c = Arc::make_mut(&mut d.circuits[0]);
        if c.tran_start.is_some() || c.tran_save.is_some() {
            return None;
        }
        let step = ceiling(c);
        lasts(c, step, |_| at);
        c.meas.clear();
        c.tran_save = Some(TranSave::default());
        let ctl = Control {
            deadline: end,
            cancel: stop,
            limit: None,
            noise: None,
        };
        let out = job::run_deck(
            &self.deck,
            &Points::whole(d, &self.o),
            &self.o,
            &JobRequest::default(),
            ctl,
            &self.caches,
            Vec::new(),
            true,
            Instant::now(),
        );
        out.ok()?.steps.first_mut()?.state.take()
    }

    fn answer(&mut self, line: &str, stop: Option<&AtomicBool>) -> String {
        match parse_request(line) {
            Some((index, point, max, set, ask)) => {
                self.shorten(&ask);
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
        let mut req = req.clone();
        if let Some(r) = &self.reader {
            let axis = if r.lines() { "frequency" } else { "time" };
            let axis = std::iter::once(axis.to_string());
            req.vectors = VectorSel::Names(axis.chain(r.columns()).collect());
        }
        let req = &req;
        let from = self.state(set, stop);
        let limit = StepLimit::new(max.unwrap_or(u64::MAX));
        let ctl = Control {
            deadline: self.time_limit.map(|d| Instant::now() + d),
            cancel: stop,
            limit: Some(&limit),
            noise: None,
        };
        let mut applied = Vec::new();
        let read = |src: &mut _| {
            until(ctl.deadline, || {
                job::source_run_in(src, set, point, &self.o, ctl)
            })
        };
        let r = match &mut self.src {
            Err(e) => Err(e.clone()),
            Ok(src) => read(src).and_then(|(mut d, a)| {
                applied = a;
                if let Some(s) = from {
                    let c = Arc::make_mut(&mut d.circuits[0]);
                    let step = ceiling(c);
                    lasts(c, step, |stop| stop - s.time);
                    c.tran_start = Some(s);
                }
                if let Some(p) = &req.raw {
                    job::check_fra_targets(&self.deck, p, &d.circuits[0])?;
                }
                job::run_deck(
                    &self.deck,
                    &Points::whole(d, &self.o),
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
                if let Some(s) = &self.caches.short
                    && s.off.load(Ordering::Relaxed)
                {
                    out.notices.push(SHORT_OFF.into());
                }
                out.points = (j.steps.into_iter())
                    .map(|mut s| PointValues {
                        values: (std::mem::take(&mut s.meas).into_iter())
                            .map(|m| (m.name, m.value.map_err(|e| stop_text(&e))))
                            .chain(
                                (self.reader.iter())
                                    .flat_map(|r| read_waves(&**r, &out.applied, &s)),
                            )
                            .collect(),
                        step: s.values,
                    })
                    .collect();
            }
            Err(_) if limit.exceeded() => {
                out.status = Status::Stopped;
                // the step that passed the limit was not done
                out.steps = max.unwrap_or(out.steps);
                out.reason = format!("stopped after {} steps (max_steps)", out.steps);
            }
            Err(JobError::Timeout(_)) if self.time_limit.is_some() => {
                out.status = Status::Stopped;
                let s = self.time_limit.map_or(0.0, |d| d.as_secs_f64());
                out.reason = format!("stopped after {s} s (time_limit)");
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

/// What `r` reads from the vectors of a finished point.
fn read_waves(r: &dyn WaveReader, set: &[Applied], s: &job::StepResult) -> Vec<(String, Value)> {
    if r.lines() {
        let col = |n: &str| match &s.vectors.iter().find(|v| v.0 == n)?.1 {
            VecData::Complex(v) => Some(v.clone()),
            VecData::F64(v) => Some(v.iter().map(|&x| (x, 0.0)).collect()),
            VecData::F32(v) => Some(v.iter().map(|&x| (f64::from(x), 0.0)).collect()),
        };
        let f: Vec<f64> = (col("frequency").unwrap_or_default().iter())
            .map(|z| z.0)
            .collect();
        return r.read_lines(set, &f, &col);
    }
    let col = |n: &str| {
        let v = s.vectors.iter().find(|v| v.0 == n)?;
        match &v.1 {
            VecData::F64(v) => Some(v.clone()),
            VecData::F32(v) => Some(v.iter().map(|&x| f64::from(x)).collect()),
            VecData::Complex(_) => None,
        }
    };
    let t = col("time").unwrap_or_default();
    let mut v = r.read(set, &t, &col, s.period.is_some());
    if !s.ahead.is_empty() {
        v.extend(r.unsettled(set, &s.ahead, &t, &col));
    }
    v
}

// ---------------------------------------------------------------------------------------------
// lines

const ANSWER: &str = "fs-run\t";
const MODEL: &str = "model ";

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
            Slot::Part(n) => ("x", n.as_str(), ""),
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
            "x" => Slot::Part(n),
            _ => return None,
        })
    }
    /// A count and that many items.
    fn list<T>(&mut self, mut item: impl FnMut(&mut Self) -> Option<T>) -> Option<Vec<T>> {
        (0..self.int()?).map(|_| item(self)).collect()
    }
}

fn request(
    index: u64,
    point: Option<usize>,
    max: Option<u64>,
    set: &Resolved,
    ask: &Ask,
) -> String {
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
    if let Some((both, names)) = ask {
        l.int(u64::from(*both)).int(names.len() as u64);
        names.iter().for_each(|n| _ = l.text(n));
    }
    l.0
}

type Request = (u64, Option<usize>, Option<u64>, Resolved, Ask);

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
    // (a line without this part is a whole run)
    let ask = match f.int() {
        Some(both) => Some((both == 1, f.list(Fields::text)?)),
        None => None,
    };
    Some((index, point, max, set, ask))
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

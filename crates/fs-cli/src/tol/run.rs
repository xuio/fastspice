//! The runs of a tolerance study and what they say.
//!
//! In this order, each group of runs at once: the nominal circuit at every condition; every
//! quantity at its two limits and four noise runs (error budget); the boards; the worst-case
//! search; the ends of the ranges; the freeze test. The list depends on the study file and on earlier results only, so
//! the journal has the same bytes for every number of jobs, and a restart takes its runs from
//! there and goes on.

use std::collections::{HashMap, HashSet};
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use fs_analysis::draw;
use fs_analysis::stats;
use fs_analysis::tol::budget::{self, Budget, Limits};
use fs_analysis::tol::interval::{Verdict, boards_needed, clopper_pearson, verdict};
use fs_analysis::tol::worst::{self, Axis, Grid, Point, Search, Seen};
use fs_front::vary::{Op, Override};

use crate::job;
use crate::study::{self, RunResult, RunSpec, Status, Study, StudyError, StudyOptions};
use crate::study_file::{Part, StudyFile, Want, exit};
use crate::study_journal::{Entry, Header, Journal};
use crate::tol::alt::{Alternative, Variant};
use crate::tol::{Config, Plan};

/// Runs with every part moved a little, for the numerical noise: pairs that move all parts by the
/// same amounts up and down, so that the effect of the parts cancels.
const NOISE_RUNS: usize = 4;
/// How far, as a part of the tolerance.
const NOISE_STEP: f64 = 1e-6;
/// Boards of the freeze test, at most.
const FREEZE_BOARDS: u64 = 300;

/// Halvings between the last good and the first bad value of a range.
const EDGE_STEPS: usize = 10;

/// `kind` of a run in the journal.
pub mod kind {
    pub const NOMINAL: &str = "nominal";
    pub const BUDGET: &str = "budget";
    pub const NOISE: &str = "noise";
    pub const BOARD: &str = "mc";
    pub const WORST: &str = "worst";
    pub const FREEZE: &str = "freeze";
    pub const EDGE: &str = "edge";
}

/// One part of the study instead of all.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Only {
    Budget,
    Worst,
    Boards,
}

impl Only {
    pub const NAMES: [(&'static str, Only); 3] = [
        ("budget", Only::Budget),
        ("worst", Only::Worst),
        ("mc", Only::Boards),
    ];
}

/// What the caller may change about a study file.
#[derive(Clone, Debug)]
pub struct Options {
    pub only: Option<Only>,
    pub runs: Option<u64>,
    pub seed: Option<u64>,
    /// Quantities of the freeze test (0: none), those with the largest effects.
    pub freeze: usize,
    /// Starts of the worst-case search.
    pub starts: usize,
    pub journal: Option<PathBuf>,
    /// Start an existing journal over.
    pub restart: bool,
    /// Values every run gets instead of those of the deck: the design the optimizer found.
    pub base: Vec<(String, f64)>,
}

/// The study in the header of a journal, with [`Options::base`].
const OF_DESIGN: &str = "opt-tol";

impl Default for Options {
    fn default() -> Options {
        Options {
            only: None,
            runs: None,
            seed: None,
            freeze: 0,
            starts: worst::STARTS,
            journal: None,
            restart: false,
            base: Vec::new(),
        }
    }
}

/// Why a study gave no report.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    pub code: i32,
    pub message: String,
}

impl Failure {
    pub fn new(code: i32, message: impl std::fmt::Display) -> Failure {
        Failure {
            code,
            message: message.to_string(),
        }
    }
}

impl From<StudyError> for Failure {
    fn from(e: StudyError) -> Failure {
        Failure::new(e.exit_code(), e.message())
    }
}

impl From<crate::study_journal::JournalError> for Failure {
    fn from(e: crate::study_journal::JournalError) -> Failure {
        Failure::new(e.exit_code(), e)
    }
}

impl From<crate::study_file::Problems> for Failure {
    fn from(e: crate::study_file::Problems) -> Failure {
        Failure::new(exit::USAGE, e)
    }
}

/// A result the study follows.
#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    pub name: String,
    pub part: Part,
    /// Where the value has it ([`Study::part_to_read`]).
    pub read: Part,
    pub min: Option<f64>,
    pub max: Option<f64>,
}

impl Target {
    /// How far inside the limits `v` is; negative outside. `None` without limits.
    pub fn margin(&self, v: f64) -> Option<f64> {
        match (self.min.map(|m| v - m), self.max.map(|m| m - v)) {
            (Some(a), Some(b)) => Some(if a < b { a } else { b }),
            (a, b) => a.or(b),
        }
    }
    /// The sides the worst case is searched on: `true` = the largest value.
    fn sides(&self) -> Vec<bool> {
        match (self.min, self.max) {
            (Some(_), None) => vec![false],
            (None, Some(_)) => vec![true],
            _ => vec![false, true],
        }
    }
}

/// The worst value found of one result on one side.
#[derive(Clone, Debug, PartialEq)]
pub struct WorstFound {
    /// The largest value (else the smallest).
    pub largest: bool,
    /// What the signs of the error budget alone give, at the case of the search.
    pub corner: Option<f64>,
    pub value: f64,
    pub run: usize,
    pub case: usize,
}

/// One result at one case (operating condition and `.step` point).
#[derive(Clone, Debug, PartialEq)]
pub struct Case {
    pub nominal: Option<f64>,
    pub budget: Option<Budget>,
    /// Statistics over the boards.
    pub stats: Option<stats::QuantityStats>,
    /// Per tested quantity: the part of the variance that goes when it stays at nominal.
    pub frozen: Vec<Option<f64>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TargetReport {
    pub target: Target,
    pub cases: Vec<Case>,
    /// The case the text shows: where the limits are closest.
    pub shown: usize,
    pub worst: Vec<WorstFound>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Yield {
    pub good: u64,
    pub boards: u64,
    pub interval: (f64, f64),
    pub required: Option<(f64, Verdict)>,
    /// Good boards per condition.
    pub per_condition: Vec<u64>,
    /// Boards by their worst status, as (status, count).
    pub bad: Vec<(Status, u64)>,
}

/// A board that is not good, with its first bad run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BadBoard {
    pub board: u64,
    pub run: usize,
}

/// Where a range of `[condition]` stops working, by halving between the value of the deck
/// and a failing end.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RangeEdge {
    pub quantity: usize,
    pub condition: usize,
    /// Last good and first bad value, and their runs.
    pub good: (f64, usize),
    pub bad: (f64, usize),
    /// The run whose other values both have; `None`: they are nominal.
    pub others: Option<usize>,
}

#[derive(Clone, Debug)]
pub struct Report {
    pub name: String,
    pub seed: u64,
    pub boards_asked: u64,
    pub plan: Plan,
    /// Every run in the order made; [`Entry::run`] is its number.
    pub runs: Vec<Entry>,
    /// Runs taken from an earlier start.
    pub taken: usize,
    /// Names of the cases; one empty name without conditions and `.step`.
    pub cases: Vec<String>,
    pub targets: Vec<TargetReport>,
    pub yield_: Option<Yield>,
    pub bad_boards: Vec<BadBoard>,
    /// Quantities of the freeze test, and the good boards with each at nominal; of how many.
    pub frozen: Vec<(usize, u64)>,
    pub frozen_boards: (u64, u64),
    /// With a range in `[condition]`: the run closest to nominal that is not good.
    pub nearest_fail: Option<usize>,
    /// Where the ranges stop working.
    pub edges: Vec<RangeEdge>,
    /// Runs of the worst-case search.
    pub searched: usize,
    pub notices: Vec<String>,
    /// What was asked for is met; `None`: nothing was asked. The deck's own parts count.
    pub met: Option<bool>,
    /// Other parts on the same boards.
    pub alternatives: Vec<Alternative>,
}

impl Report {
    pub fn exit_code(&self) -> i32 {
        match self.met {
            Some(false) => exit::MISSED,
            _ => exit::MET,
        }
    }
}

/// A run the study wants.
struct Wanted {
    kind: &'static str,
    board: Option<u64>,
    condition: usize,
    dev: Vec<f64>,
}

struct Driver<'a> {
    study: &'a Study,
    plan: &'a Plan,
    /// The parts on the board, if not those of the deck.
    alternative: Option<&'a str>,
    journal: &'a mut Option<Journal>,
    /// Number of the first run.
    first: usize,
    cancel: Option<&'a AtomicBool>,
    runs: Vec<Entry>,
    /// Deviations of every run.
    dev: Vec<Vec<f64>>,
    taken: usize,
}

/// A finished run as the journal keeps it.
pub fn entry(kind: &str, board: Option<u64>, condition: Option<u64>, r: RunResult) -> Entry {
    Entry {
        run: r.index,
        kind: kind.into(),
        board,
        condition,
        alternative: None,
        set: (r.applied.into_iter())
            .map(|a| (a.slot.to_string(), a.value))
            .collect(),
        status: r.status.name().into(),
        reason: r.reason,
        points: (r.points.into_iter())
            .map(|p| crate::study_journal::Point {
                step: p.step,
                values: p.values,
            })
            .collect(),
        notices: r.notices,
    }
}

impl Driver<'_> {
    /// Does the runs, or takes them from the journal; their numbers, in order.
    fn run(&mut self, want: Vec<Wanted>) -> Result<std::ops::Range<usize>, Failure> {
        let first = self.runs.len();
        let number = self.first + first;
        let mut known = 0;
        if let Some(j) = self.journal {
            while known < want.len() {
                let Some(e) = j.next_recorded() else { break };
                let w = &want[known];
                j.same(&e, w.kind, w.board)?;
                self.runs.push(e);
                known += 1;
            }
        }
        self.taken += known;
        let specs: Vec<RunSpec> = (want[known..].iter().enumerate())
            .map(|(i, w)| RunSpec {
                index: (number + known + i) as u64,
                overrides: self.plan.overrides(w.condition, &w.dev),
                point: None,
            })
            .collect();
        let mut failed: Option<Failure> = None;
        let (runs, journal, alt) = (&mut self.runs, &mut self.journal, self.alternative);
        let done = self.study.run_batch(&specs, self.cancel, |r| {
            let w = &want[r.index as usize - number];
            if r.status == Status::Internal {
                let m = format!("run {}: internal error: {}", r.index, r.reason);
                failed = Some(Failure::new(exit::INTERNAL, m));
                return ControlFlow::Break(());
            }
            let mut e = entry(w.kind, w.board, Some(w.condition as u64), r);
            e.alternative = alt.map(str::to_string);
            if let Some(Err(e)) = journal.as_mut().map(|j| j.append(&e)) {
                failed = Some(e.into());
                return ControlFlow::Break(());
            }
            runs.push(e);
            ControlFlow::Continue(())
        });
        if let Some(f) = failed {
            return Err(f);
        }
        done?;
        self.dev.extend(want.into_iter().map(|w| w.dev));
        Ok(first..self.runs.len())
    }
}

/// The value a target reads at a `.step` point of a run; `None` if there is no finite number.
pub fn value(e: &Entry, t: &Target, point: usize) -> Option<f64> {
    let v = (e.points.get(point)?.values.iter()).find(|(n, _)| n.eq_ignore_ascii_case(&t.name))?;
    t.read.usable(*v.1.as_ref().ok()?)
}

pub fn status(e: &Entry) -> Status {
    Status::parse(&e.status).unwrap_or(Status::Internal)
}

/// The study's own list of what can go wrong, worst first.
const BAD: [Status; 4] = [
    Status::Failed,
    Status::Stopped,
    Status::Missing,
    Status::Limit,
];

/// The header of the journal: everything that decides the list of runs.
pub fn header(
    f: &StudyFile,
    file_bytes: &[u8],
    c: &Config,
    so: &StudyOptions,
    o: &Options,
) -> Result<Header, Failure> {
    let mut h = Header::new("tol");
    let name = if f.name.is_empty() { "study" } else { &f.name };
    h.file(name, file_bytes);
    let mut all = so.opts.clone();
    all.swaps.files = c.files();
    parts(f, &mut all.swaps)?;
    h.deck_inputs(&f.dir, &f.deck_path(), &all)
        .map_err(|e| Failure::new(exit::IO, e))?;
    h.option("seed", o.seed.unwrap_or(f.seed));
    h.option("runs", o.runs.unwrap_or(c.runs));
    let only = Only::NAMES.iter().find(|n| Some(n.1) == o.only);
    h.option("only", only.map_or("all", |n| n.0));
    h.option("freeze", o.freeze);
    h.option("starts", o.starts);
    h.engine_options(&so.opts);
    if !o.base.is_empty() {
        h.study = OF_DESIGN.into();
        let all: Vec<String> = (o.base.iter())
            .map(|(n, v)| format!("{n}={}", crate::tol::report::exact(*v)))
            .collect();
        h.option("design", all.join(" "));
    }
    Ok(h)
}

/// The goals the run layer judges.
fn goals(f: &StudyFile) -> Vec<study::Goal> {
    (f.goals.iter())
        .filter_map(|g| match g.want {
            Want::Limits { min, max } => Some(study::Goal {
                name: g.name.clone(),
                part: g.part,
                min,
                max,
            }),
            // the optimizer's
            Want::Minimize | Want::Maximize => None,
        })
        .collect()
}

/// Opens the deck of a study file.
pub fn open(
    f: &StudyFile,
    mut so: StudyOptions,
    procs: Option<Box<dyn crate::steppool::Transport + Send>>,
) -> Result<Study, Failure> {
    so.goals = goals(f);
    so.opts.swaps.values = f.values();
    so.max_steps = f.max_steps.or(so.max_steps);
    Ok(Study::open(&f.deck_path(), so, procs)?)
}

/// Puts the lists of `[parts]` on their places. The browser build reads no study files.
fn parts(f: &StudyFile, s: &mut fs_front::Swaps) -> Result<(), Failure> {
    #[cfg(not(target_family = "wasm"))]
    crate::opt::parts::Parts::read(f)?.into_swaps(s);
    #[cfg(target_family = "wasm")]
    let _ = (f, s);
    Ok(())
}

/// Puts the parts of the variant `v` on the board, and the lists of the places whose part the
/// optimizer chose ([`Options::base`]).
fn swap(f: &StudyFile, v: Option<&Variant>, s: &mut fs_front::Swaps) -> Result<(), Failure> {
    let text = s.text.take();
    *s = v.map(|v| v.swaps.clone()).unwrap_or_default();
    s.text = text;
    parts(f, s)
}

/// The circuit of a run of the journal, and the run.
fn again(
    f: &StudyFile,
    c: &Config,
    mut so: StudyOptions,
    old: &Entry,
) -> Result<(Study, RunSpec), Failure> {
    let name = old.alternative.as_deref().unwrap_or("");
    let v = c.variants.iter().find(|v| v.name == name);
    swap(f, v, &mut so.opts.swaps)?;
    let study = open(f, so, None)?;
    let spec = RunSpec {
        index: old.run,
        // the values as they were typed in
        overrides: (old.set.iter())
            .map(|(n, v)| Override {
                target: n.clone(),
                op: Op::Set(*v),
            })
            .collect(),
        point: None,
    };
    Ok((study, spec))
}

/// What the second line of a written deck says.
const TYPED: &str = "typed in by fastspice tol";

/// Writes the deck with the values of a run typed in, next to the deck of the study (its cards
/// name files from there), and gives its path. The new deck is run once first: it must give the
/// results of the journal, bit for bit.
pub fn write_deck(
    f: &StudyFile,
    c: &Config,
    so: StudyOptions,
    old: &Entry,
    stem: &str,
) -> Result<PathBuf, Failure> {
    let deck = f.deck_path();
    let path = deck.with_file_name(format!("{stem}.run{}.cir", old.run));
    let io = |p: &Path, e: std::io::Error| Failure::new(exit::IO, format!("{}: {e}", p.display()));
    let (study, spec) = again(f, c, so.clone(), old)?;
    let out = [("deck".to_string(), path.clone())];
    job::check_paths(&deck, &out)
        .and_then(|()| job::check_inputs(&[&deck], study.opts(), &out))
        .map_err(|e| Failure::new(e.exit_code(), e.message()))?;
    if path.exists() {
        let there = std::fs::read(&path).map_err(|e| io(&path, e))?;
        let (text, _) = fs_front::source::decode(&there);
        if !text.lines().nth(1).is_some_and(|l| l.contains(TYPED)) {
            return Err(Failure::new(
                exit::USAGE,
                format!("{} is there already and is not from --deck", path.display()),
            ));
        }
    }
    let of = (old.alternative.as_ref()).map_or(String::new(), |a| format!(" ({a})"));
    let note = format!("run {}{of} of {}: values {TYPED}", old.run, f.name);
    let bytes = study.typed(&spec, &note).map_err(|e| {
        let m = e.message();
        Failure::new(e.exit_code(), format!("run {} as a deck:\n{m}", old.run))
    })?;
    let try_out = deck.with_file_name(format!("{stem}.run{}.{}.tmp", old.run, std::process::id()));
    std::fs::write(&try_out, bytes).map_err(|e| io(&try_out, e))?;
    let same = same_results(f, so, old, &study, &try_out);
    if let Ok(true) = same {
        std::fs::rename(&try_out, &path).map_err(|e| io(&path, e))?;
        return Ok(path);
    }
    std::fs::remove_file(&try_out).ok();
    let why = match same {
        Err(e) => format!(":\n{}", e.message),
        Ok(_) => String::new(),
    };
    Err(Failure::new(
        exit::INTERNAL,
        format!(
            "the deck with the values of run {} does not give the results of that run, so it is \
             not written{why}",
            old.run
        ),
    ))
}

/// The deck at `typed` has the parts of `study` and gives the results of the run `old`.
fn same_results(
    f: &StudyFile,
    mut so: StudyOptions,
    old: &Entry,
    study: &Study,
    typed: &Path,
) -> Result<bool, Failure> {
    so.goals = goals(f);
    so.opts.swaps.values = f.values();
    so.max_steps = f.max_steps.or(so.max_steps);
    let new = Study::open(typed, so, None)?;
    let parts =
        |s: &Study| -> Vec<String> { s.catalog().elems.iter().map(|e| e.name.clone()).collect() };
    if parts(study) != parts(&new) {
        return Ok(false);
    }
    let r = new.full(&RunSpec::default(), None, None, None)?;
    let r = entry(&old.kind, old.board, old.condition, r);
    let same = Entry {
        status: r.status,
        points: r.points,
        ..old.clone()
    };
    Ok(same.to_line() == old.to_line())
}

/// Does a run of the study again with full output: `raw`, and a `.log` next to it. The results
/// must be the same bits.
pub fn repeat(
    f: &StudyFile,
    c: &Config,
    so: StudyOptions,
    old: &Entry,
    raw: &Path,
) -> Result<Entry, Failure> {
    let (study, spec) = again(f, c, so, old)?;
    let log = raw.with_extension("log");
    let r = study.full(&spec, Some(raw), Some(&log), None)?;
    let mut new = entry(&old.kind, old.board, old.condition, r);
    new.alternative.clone_from(&old.alternative);
    // an override that changed nothing is not repeated, so only the results count
    new.set.clone_from(&old.set);
    if new.to_line() != old.to_line() {
        return Err(Failure::new(
            exit::INTERNAL,
            format!("run {} differs from its first time", old.run),
        ));
    }
    Ok(new)
}

/// Makes the worker processes for a board with other parts.
pub type Workers<'a> =
    &'a dyn Fn(&fs_front::Swaps) -> Option<Box<dyn crate::steppool::Transport + Send>>;

/// One way to fill the board, ready to run.
pub struct Board {
    /// Of the alternative; empty: the parts of the deck.
    name: String,
    study: Study,
    config: Config,
    plan: Plan,
}

/// Reads the tables and opens the deck of every board: whatever is wrong with the names and
/// limits is found here, before anything runs.
pub fn boards(
    f: &StudyFile,
    c: &Config,
    so: &StudyOptions,
    workers: Option<Workers<'_>>,
    o: &Options,
) -> Result<Vec<Board>, Failure> {
    if c.required.is_some() && goals(f).is_empty() {
        return Err(Failure::new(
            exit::USAGE,
            format!("{}: [yield] needs a [goal] with limits", f.name),
        ));
    }
    let mut boards = Vec::new();
    for v in &c.variants {
        let of = |e: Failure| match v.name.as_str() {
            "" => e,
            n => Failure::new(e.code, format!("{n}: {}", e.message)),
        };
        let mut so = so.clone();
        swap(f, Some(v), &mut so.opts.swaps)?;
        // nor may the journal be a file the deck reads
        if let Some(p) = &o.journal {
            job::check_journal(&f.deck_path(), &so.opts, p)
                .map_err(|e| Failure::new(e.exit_code(), e.message()))?;
        }
        let parts = fs_front::Swaps {
            values: f.values(),
            text: None,
            ..so.opts.swaps.clone()
        };
        let study = open(f, so, workers.and_then(|w| w(&parts))).map_err(of)?;
        let config = c.of(v);
        let plan = Plan::new(f, &config, &study, &o.base, &v.values).map_err(|e| of(e.into()))?;
        boards.push(Board {
            name: v.name.clone(),
            study,
            config,
            plan,
        });
    }
    Ok(boards)
}

/// Does the whole study. `file_bytes`: the study file as read, for the journal. `workers`:
/// processes for the runs, else threads.
pub fn run(
    f: &StudyFile,
    file_bytes: &[u8],
    so: StudyOptions,
    workers: Option<Workers<'_>>,
    o: &Options,
    cancel: Option<&AtomicBool>,
) -> Result<Report, Failure> {
    let c = Config::read(f)?;
    let head = match &o.journal {
        Some(_) => Some(header(f, file_bytes, &c, &so, o)?),
        None => None,
    };
    let boards = boards(f, &c, &so, workers, o)?;
    // only now: a file with errors leaves no journal behind
    let mut journal = match (&o.journal, &head) {
        (Some(p), Some(h)) => Some(Journal::open(p, h, o.restart)?),
        _ => None,
    };
    let mut own: Option<Report> = None;
    let mut first = 0;
    for b in &boards {
        let (name, study, c, plan) = (b.name.as_str(), &b.study, &b.config, &b.plan);
        let d = Driver {
            study,
            plan,
            alternative: Some(name).filter(|n| !n.is_empty()),
            journal: &mut journal,
            first,
            cancel,
            runs: Vec::new(),
            dev: Vec::new(),
            taken: 0,
        };
        match &mut own {
            None => {
                let r = one(f, c, d, o)?;
                first += r.runs.len();
                own = Some(r);
            }
            Some(own) => {
                // what the deck's parts lose with an exact part says nothing about this one
                let o = Options {
                    freeze: 0,
                    ..o.clone()
                };
                let r = match one(f, c, d, &o) {
                    Ok(r) => Ok(r),
                    Err(e) if e.code == exit::NO_RESULT => Err(e.message),
                    Err(e) => return Err(e),
                };
                first += r.as_ref().map_or(plan.conditions.len(), |r| r.runs.len());
                let a = Alternative::new(own, name, r);
                if let Ok(r) = &a.report {
                    let new = r.notices.iter().filter(|n| !own.notices.contains(n));
                    let new: Vec<String> = new.map(|n| format!("{name}: {n}")).collect();
                    own.notices.extend(new);
                }
                own.alternatives.push(a);
            }
        }
    }
    own.ok_or_else(|| Failure::new(exit::INTERNAL, "a study without a board"))
}

/// The study of one board.
fn one(f: &StudyFile, c: &Config, mut d: Driver<'_>, o: &Options) -> Result<Report, Failure> {
    let plan = d.plan;
    let seed = o.seed.unwrap_or(f.seed);
    let boards = o.runs.unwrap_or(c.runs);
    let goals = goals(f);
    let q = plan.model.quantities.len();
    let conds = plan.conditions.len();
    let zero = vec![0.0; q];
    let mut notices = plan.notices.clone();

    // the nominal circuit
    let want = |kind, board, condition, dev| Wanted {
        kind,
        board,
        condition,
        dev,
    };
    d.run(
        (0..conds)
            .map(|c| want(kind::NOMINAL, None, c, zero.clone()))
            .collect(),
    )?;
    for (e, (_, label)) in d.runs.iter().zip(&plan.conditions) {
        if !matches!(status(e), Status::Ok | Status::Limit) {
            let at = if label.is_empty() { "" } else { " at " };
            return Err(Failure::new(
                exit::NO_RESULT,
                format!(
                    "the circuit with its nominal values gives no result{at}{label}: {}",
                    e.reason
                ),
            ));
        }
    }
    let mut missed = d.runs.iter().zip(&plan.conditions);
    if let Some((e, (_, label))) = missed.find(|(e, _)| status(e) == Status::Limit) {
        let n = 1 + missed.filter(|(e, _)| status(e) == Status::Limit).count();
        let at = match conds {
            1 => String::new(),
            c => format!(" at {n} of {c} conditions (first {label})"),
        };
        notices.push(format!(
            "already the nominal circuit misses a limit{at}: {}",
            e.reason
        ));
    }
    let points = d.runs[0].points.len();
    let cases = case_names(plan, &d.runs[0]);
    let targets = targets(d.study, &goals, &d.runs[0]);
    if targets.is_empty() {
        return Err(Failure::new(
            exit::USAGE,
            format!(
                "{}: the deck has no .meas, so there is nothing to study",
                f.name
            ),
        ));
    }

    let do_budget = o.only != Some(Only::Boards);
    let do_boards = matches!(o.only, None | Some(Only::Boards));
    let do_worst = matches!(o.only, None | Some(Only::Worst));

    // budget, noise and boards do not depend on each other: one batch
    let mut batch = Vec::new();
    if do_budget {
        for c in 0..conds {
            for i in 0..q {
                for l in [-1, 1] {
                    let mut v = zero.clone();
                    v[i] = plan.model.quantities[i].level(l);
                    batch.push(want(kind::BUDGET, None, c, v));
                }
            }
            for k in 0..NOISE_RUNS {
                let (pair, back) = (k / 2, if k % 2 == 0 { 1.0 } else { -1.0 });
                let v = (plan.model.quantities.iter())
                    .map(|q| {
                        let u = draw::uniform("fs-noise-1", &[&seed, &pair, &q.name]);
                        let (lo, hi) = (q.level(-1).abs(), q.level(1).abs());
                        let step = NOISE_STEP * if lo > hi { lo } else { hi };
                        back * if u < 0.5 { -step } else { step }
                    })
                    .collect();
                batch.push(want(kind::NOISE, None, c, v));
            }
        }
    }
    let per_budget = 2 * q + NOISE_RUNS;
    // the draws cost nothing, and the shares of the budget use them also without board runs
    let drawn: Vec<Vec<f64>> = (1..=boards)
        .map(|b| {
            let mut v = plan.model.board(seed, b);
            for (x, _) in v.iter_mut().zip(&plan.ranges).filter(|(_, r)| **r) {
                *x = 0.0;
            }
            v
        })
        .collect();
    let first_board = batch.len();
    if do_boards {
        for (b, v) in drawn.iter().enumerate() {
            for c in 0..conds {
                batch.push(want(kind::BOARD, Some(b as u64 + 1), c, v.clone()));
            }
        }
    }
    let base = d.run(batch)?.start;
    let budget_run = |c: usize, k: usize| base + c * per_budget + k;
    let board_run = |b: usize, c: usize| base + first_board + b * conds + c;

    // what they say, per target and case
    let mut reports = Vec::new();
    for t in &targets {
        let mut list = Vec::new();
        for k in 0..conds * points {
            let (c, p) = (k / points, k % points);
            let at = |run: usize| value(&d.runs[run], t, p);
            let nominal = at(c);
            let results: Vec<Option<f64>> = (0..drawn.len())
                .map(|b| if do_boards { at(board_run(b, c)) } else { None })
                .collect();
            let budget = nominal.filter(|_| do_budget).map(|nominal| {
                let limits: Vec<Limits> = (plan.model.quantities.iter().enumerate())
                    .map(|(i, q)| Limits {
                        lo: q.lo,
                        hi: q.hi,
                        at_lo: at(budget_run(c, 2 * i)),
                        at_hi: at(budget_run(c, 2 * i + 1)),
                    })
                    .collect();
                // the mean of a pair differs from nominal by the noise alone; scaled to the noise
                // of the difference of two runs
                let noise: Vec<Option<f64>> = (0..NOISE_RUNS / 2)
                    .map(|k| {
                        let one = |s: usize| at(budget_run(c, 2 * q + 2 * k + s));
                        let e = 0.5 * (one(0)? - nominal) + 0.5 * (one(1)? - nominal);
                        Some(nominal + e * (2.0f64 / 1.5).sqrt())
                    })
                    .collect();
                budget::budget(&budget::Input {
                    nominal,
                    limits: &limits,
                    noise: &noise,
                    boards: &drawn,
                    results: &results,
                })
            });
            list.push(Case {
                nominal,
                budget,
                stats: do_boards.then(|| statistics(t, &results)).flatten(),
                frozen: Vec::new(),
            });
        }
        reports.push(TargetReport {
            target: t.clone(),
            cases: list,
            shown: 0,
            worst: Vec::new(),
        });
    }

    let mut searched = 0;
    if do_worst {
        searched = search(
            &mut d,
            &mut reports,
            points,
            seed,
            o.starts,
            base,
            per_budget,
            &mut notices,
        )?;
    }
    let edges = if do_budget && plan.ranges.iter().any(|r| *r) {
        let ends = |c: usize, i: usize, k: usize| budget_run(c, 2 * i + k);
        find_edges(&mut d, &ends)?
    } else {
        Vec::new()
    };
    let unfrozen = d.runs.len();
    for r in &mut reports {
        r.shown = shown(r, &d.runs, points);
        if do_worst {
            worst_of_all(r, &d.runs, points, &cases, &mut notices);
        }
    }

    // a point the search could not judge may be the worst of all
    for r in reports.iter().filter(|_| do_worst) {
        let mut none = (d.runs[..unfrozen].iter()).filter(|e| {
            e.kind != kind::BOARD && (0..points).any(|p| value(e, &r.target, p).is_none())
        });
        if let Some(e) = none.next() {
            let n = 1 + none.count();
            let why = if e.reason.is_empty() {
                "no value"
            } else {
                &e.reason
            };
            notices.push(format!(
                "{}: {n} runs at limits of the tolerances have no value, so the worst value \
                 found leaves them out (first: run {}: {why})",
                r.target.name, e.run
            ));
        }
    }

    let good = |b: usize| (0..conds).all(|c| status(&d.runs[board_run(b, c)]) == Status::Ok);
    let mut bad_boards = Vec::new();
    let yield_ = do_boards.then(|| {
        let n = drawn.len();
        let mut bad: Vec<(Status, u64)> = BAD.iter().map(|s| (*s, 0)).collect();
        for b in 0..n {
            let of = |s: Status| (0..conds).find(|c| status(&d.runs[board_run(b, *c)]) == s);
            for x in &mut bad {
                if let Some(c) = of(x.0) {
                    x.1 += 1;
                    bad_boards.push(BadBoard {
                        board: b as u64 + 1,
                        run: board_run(b, c),
                    });
                    break;
                }
            }
        }
        bad.retain(|x| x.1 > 0);
        let k = (0..n).filter(|b| good(*b)).count() as u64;
        Yield {
            good: k,
            boards: n as u64,
            interval: clopper_pearson(k, n as u64),
            required: c.required.map(|r| (r, verdict(k, n as u64, r))),
            per_condition: (0..conds)
                .map(|c| {
                    let ok = |b: &usize| status(&d.runs[board_run(*b, c)]) == Status::Ok;
                    (0..n).filter(ok).count() as u64
                })
                .collect(),
            bad,
        }
    });
    let n = drawn.len().min(FREEZE_BOARDS as usize);
    let frozen_boards = (
        (0..n).filter(|b| do_boards && good(*b)).count() as u64,
        n as u64,
    );

    // the same boards with one quantity at nominal
    let mut frozen = Vec::new();
    if do_boards && do_budget && o.freeze > 0 {
        let test = largest_effects(&reports, &plan.ranges, o.freeze);
        let mut batch = Vec::new();
        for &i in &test {
            for (b, v) in drawn.iter().take(n).enumerate() {
                let mut v = v.clone();
                v[i] = 0.0;
                for c in 0..conds {
                    batch.push(want(kind::FREEZE, Some(b as u64 + 1), c, v.clone()));
                }
            }
        }
        let base = d.run(batch)?.start;
        let run = |k: usize, b: usize, c: usize| base + (k * n + b) * conds + c;
        for (k, &i) in test.iter().enumerate() {
            let ok = |b: &usize| (0..conds).all(|c| status(&d.runs[run(k, *b, c)]) == Status::Ok);
            frozen.push((i, (0..n).filter(ok).count() as u64));
            for r in &mut reports {
                for (j, case) in r.cases.iter_mut().enumerate() {
                    let (c, p) = (j / points, j % points);
                    let of = |f: &dyn Fn(usize) -> usize| -> Vec<Option<f64>> {
                        (0..n).map(|b| value(&d.runs[f(b)], &r.target, p)).collect()
                    };
                    let (all, one) = (of(&|b| board_run(b, c)), of(&|b| run(k, b, c)));
                    case.frozen.push(budget::frozen(&all, &one));
                }
            }
        }
    }

    for r in &reports {
        let b = r.cases[r.shown].budget.as_ref();
        if let Some(e) = b.filter(|b| b.incomplete()).and_then(|b| b.explained) {
            let hint = if e < 0.0 {
                "no percentages are given; measure a quantity that is not the dB of a value near \
                 zero"
            } else {
                "the ranking is incomplete"
            };
            let more = if o.freeze == 0 {
                "; --freeze 5 shows what each part does together with the others"
            } else {
                ""
            };
            notices.push(format!(
                "{}: the parts act together, {hint}{more}",
                r.target.name
            ));
        }
    }
    let nearest_fail = (plan.ranges.iter().any(|r| *r))
        .then(|| nearest_fail(plan, &d.runs[..unfrozen], &d.dev, &|_| true))
        .flatten();
    let met = match (&yield_, c.required) {
        (Some(y), Some(_)) => y.required.map(|r| r.1 == Verdict::Met),
        // the yield was asked for, but not simulated
        (None, Some(_)) => None,
        _ if goals.is_empty() => None,
        _ => Some(d.runs[..unfrozen].iter().all(|e| status(e) == Status::Ok)),
    };
    if let (Some(y), Some(r)) = (&yield_, c.required)
        && y.required.is_some_and(|x| x.1 == Verdict::Undecided)
        && let Some(n) = boards_needed(r)
    {
        notices.push(format!(
            "the yield is not decided with {} boards; without a single bad board it takes {n}",
            y.boards
        ));
    }
    let mut warned = crate::study_warnings::Warnings::default();
    for e in &d.runs {
        warned.add(e.run, None, &e.notices);
    }
    notices.extend(warned.summary());
    Ok(Report {
        name: f.name.clone(),
        seed,
        boards_asked: boards,
        taken: d.taken,
        runs: d.runs,
        cases,
        targets: reports,
        yield_,
        bad_boards,
        frozen,
        frozen_boards,
        nearest_fail,
        edges,
        searched,
        notices,
        met,
        plan: plan.clone(),
        alternatives: Vec::new(),
    })
}

/// The goals with limits; without any, every `.meas` of the deck.
fn targets(study: &Study, goals: &[study::Goal], nominal: &Entry) -> Vec<Target> {
    if goals.is_empty() {
        let first = nominal.points.first();
        return (first.into_iter().flat_map(|p| &p.values))
            .map(|(n, _)| Target {
                name: n.clone(),
                part: Part::default(),
                read: study.part_to_read(n, Part::default()),
                min: None,
                max: None,
            })
            .collect();
    }
    (goals.iter())
        .map(|g| Target {
            name: g.name.clone(),
            part: g.part,
            read: study.part_to_read(&g.name, g.part),
            min: g.min,
            max: g.max,
        })
        .collect()
}

fn case_names(plan: &Plan, nominal: &Entry) -> Vec<String> {
    (plan.conditions.iter())
        .flat_map(|(_, label)| {
            nominal.points.iter().map(move |p| {
                let step = p.step.iter().map(|(n, v)| format!("{n}={v}"));
                let all: Vec<String> = (std::iter::once(label.clone()).chain(step))
                    .filter(|s| !s.is_empty())
                    .collect();
                all.join(" ")
            })
        })
        .collect()
}

fn statistics(t: &Target, results: &[Option<f64>]) -> Option<stats::QuantityStats> {
    let input = stats::StatsInput {
        source: String::new(),
        runs: (1..=results.len())
            .map(|step| stats::StatsRun { step, label: None })
            .collect(),
        quantities: vec![stats::Quantity {
            name: t.name.clone(),
            unit: String::new(),
            origin: stats::Origin::Meas,
            values: (results.iter())
                .map(|v| v.map_or_else(|| stats::Value::Failed(String::new()), stats::Value::Num))
                .collect(),
            zero_suspect: Vec::new(),
        }],
    };
    let limits = (t.min.is_some() || t.max.is_some()).then(|| stats::Limit {
        name: t.name.clone(),
        lo: t.min,
        hi: t.max,
    });
    let o = stats::StatsOptions {
        limits: limits.into_iter().collect(),
        sens: false,
        ..Default::default()
    };
    stats::analyze(&input, &o).ok()?.quantities.pop()
}

/// The quantities with the largest effect at a limit, over all targets (each measured against
/// the largest effect on that target). A range of `[condition]` is none of them: every board has
/// it at nominal already.
fn largest_effects(reports: &[TargetReport], ranges: &[bool], n: usize) -> Vec<usize> {
    let mut score: Vec<f64> = Vec::new();
    for r in reports {
        for b in r.cases.iter().filter_map(|c| c.budget.as_ref()) {
            let e: Vec<f64> = (b.lines.iter())
                .map(|l| {
                    (l.at_lo.into_iter().chain(l.at_hi))
                        .map(f64::abs)
                        .fold(0.0, |a, x| if x > a { x } else { a })
                })
                .collect();
            let top = e.iter().fold(0.0, |a, x| if *x > a { *x } else { a });
            score.resize(e.len(), 0.0);
            for (s, x) in score.iter_mut().zip(&e).filter(|_| top > 0.0) {
                if x / top > *s {
                    *s = x / top;
                }
            }
        }
    }
    let mut ix: Vec<usize> = (0..score.len())
        .filter(|i| score[*i] > 0.0 && !ranges[*i])
        .collect();
    ix.sort_by(|&a, &b| score[b].total_cmp(&score[a]).then(a.cmp(&b)));
    ix.truncate(n);
    ix
}

/// The worst-case searches of all targets, side by side; the number of their runs.
#[allow(clippy::too_many_arguments)]
fn search(
    d: &mut Driver<'_>,
    reports: &mut [TargetReport],
    points: usize,
    seed: u64,
    starts: usize,
    base: usize,
    per_budget: usize,
    notices: &mut Vec<String>,
) -> Result<usize, Failure> {
    let plan = d.plan;
    let conds = plan.conditions.len();
    let quantities = &plan.model.quantities;
    let n = quantities.len();
    // points that already ran: nominal and every quantity alone
    let mut known: HashMap<(usize, Point), usize> = HashMap::new();
    for c in 0..conds {
        known.insert((c, vec![0; n]), c);
        for (i, q) in quantities.iter().enumerate() {
            for (k, l) in [-1i8, 1].into_iter().enumerate() {
                if q.level(l) != 0.0 {
                    let mut p = vec![0; n];
                    p[i] = l;
                    known.insert((c, p), base + c * per_budget + 2 * i + k);
                }
            }
        }
    }
    let before = d.runs.len();
    let ask = |d: &mut Driver<'_>, need: Vec<(usize, Point)>, known: &mut HashMap<_, _>| {
        let mut set = HashSet::new();
        let new: Vec<(usize, Point)> = (need.into_iter())
            .filter(|k| !known.contains_key(k) && set.insert(k.clone()))
            .collect();
        let want = (new.iter())
            .map(|(c, p)| Wanted {
                kind: kind::WORST,
                board: None,
                condition: *c,
                dev: (quantities.iter().zip(p))
                    .map(|(q, l)| q.level(*l))
                    .collect(),
            })
            .collect();
        let runs = d.run(want)?;
        known.extend(new.into_iter().zip(runs));
        Ok::<(), Failure>(())
    };

    struct Job {
        target: usize,
        largest: bool,
        /// Case with the worst value so far.
        case: usize,
        corner: Option<f64>,
        search: Option<Search>,
    }
    // the points that every condition runs, as far as they are few enough
    let bare: Vec<Axis> = (quantities.iter())
        .map(|q| Axis {
            name: q.name.clone(),
            lo: q.lo != 0.0,
            hi: q.hi != 0.0,
            at_lo: None,
            at_hi: None,
            idle: false,
        })
        .collect();
    let grid = match starts {
        0 | 1 => Grid::TooMany,
        _ => worst::grid(&bare, conds),
    };
    let axes = |r: &TargetReport, case: usize, all: bool| -> Option<(Vec<Axis>, f64, f64)> {
        let c = &r.cases[case];
        let (b, nominal) = (c.budget.as_ref()?, c.nominal?);
        let axes = (bare.iter().zip(&b.lines))
            .map(|(a, l)| Axis {
                at_lo: l.at_lo.map(|e| nominal + e),
                at_hi: l.at_hi.map(|e| nominal + e),
                idle: l.below_noise && !all,
                ..a.clone()
            })
            .collect();
        Some((axes, nominal, b.noise))
    };
    let mut jobs = Vec::new();
    let mut corners: Vec<Vec<Option<(usize, Point)>>> = Vec::new();
    for (t, r) in reports.iter().enumerate() {
        for largest in r.target.sides() {
            jobs.push(Job {
                target: t,
                largest,
                case: 0,
                corner: None,
                search: None,
            });
            corners.push(
                (0..r.cases.len())
                    .map(|k| {
                        let (axes, nominal, _) = axes(r, k, false)?;
                        let p = worst::sign_corner(&axes, nominal, largest);
                        Some((k / points, p))
                    })
                    .collect(),
            );
        }
    }
    let mut first: Vec<(usize, Point)> = corners.iter().flatten().flatten().cloned().collect();
    if let Grid::Levels(all) | Grid::Corners(all) = &grid {
        first.extend((0..conds).flat_map(|c| all.iter().map(move |x| (c, x.clone()))));
    }
    ask(d, first, &mut known)?;
    let bad = |largest: bool, v: f64| if largest { v } else { -v };
    for (j, at) in jobs.iter_mut().zip(&corners) {
        let r = &reports[j.target];
        // the worst value of every case over all points it ran
        let mut worst = vec![f64::NEG_INFINITY; r.cases.len()];
        for ((c, _), run) in &known {
            for p in 0..points {
                let v = value(&d.runs[*run], &r.target, p).map(|v| bad(j.largest, v));
                let w = &mut worst[c * points + p];
                if let Some(v) = v.filter(|v| *v > *w) {
                    *w = v;
                }
            }
        }
        let mut top = f64::NEG_INFINITY;
        for (k, w) in worst.iter().enumerate() {
            if *w > top {
                (top, j.case) = (*w, k);
            }
        }
        j.corner = (at[j.case].as_ref())
            .and_then(|key| known.get(key))
            .and_then(|run| value(&d.runs[*run], &r.target, j.case % points));
        if !matches!(grid, Grid::Levels(_)) {
            let all = matches!(grid, Grid::Corners(_));
            j.search = axes(r, j.case, all).map(|(a, nominal, noise)| {
                Search::new(&a, nominal, j.largest, noise, seed, starts)
            });
        }
    }
    let climb = |d: &mut Driver<'_>, jobs: &mut [Job], known: &mut HashMap<_, _>| loop {
        let mut need = Vec::new();
        for j in jobs.iter_mut() {
            let (c, p) = (j.case / points, j.case % points);
            let t = &reports[j.target].target;
            let Some(s) = &mut j.search else { continue };
            let more = s.step(&|x| match known.get(&(c, x.to_vec())) {
                None => Seen::Unknown,
                Some(run) => value(&d.runs[*run], t, p).map_or(Seen::NoValue, Seen::Value),
            });
            need.extend(more.into_iter().map(|x| (c, x)));
        }
        if need.is_empty() {
            return Ok::<(), Failure>(());
        }
        ask(d, need, known)?;
    };
    // the worst point of a job at its condition
    let found = |d: &Driver<'_>, j: &Job, known: &HashMap<(usize, Point), usize>| {
        let (c, p) = (j.case / points, j.case % points);
        let t = &reports[j.target].target;
        let mut best: Option<(f64, usize, &Point)> = None;
        for ((kc, x), run) in known {
            let v = value(&d.runs[*run], t, p).filter(|_| *kc == c);
            let Some(v) = v.map(|v| bad(j.largest, v)) else {
                continue;
            };
            // the map has no order: the lowest run of equal ones
            if best.is_none_or(|b| v > b.0 || (v == b.0 && *run < b.1)) {
                best = Some((v, *run, x));
            }
        }
        best.map(|b| b.2.clone())
    };
    climb(d, &mut jobs, &mut known)?;
    // what changes nothing at nominal may do so there
    let mut idle: Vec<usize> = Vec::new();
    if matches!(grid, Grid::TooMany) {
        for j in &mut jobs {
            let r = &reports[j.target];
            let lines = r.cases[j.case].budget.iter().flat_map(|b| &b.lines);
            let quiet: Vec<usize> = (lines.enumerate())
                .filter(|(_, l)| l.below_noise)
                .map(|(i, _)| i)
                .collect();
            j.search = match (found(d, j, &known), axes(r, j.case, true)) {
                (Some(at), Some((a, _, noise))) if starts > 1 && !quiet.is_empty() => {
                    Some(Search::near(&a, at, j.largest, noise))
                }
                _ => None,
            };
            idle.extend(quiet);
        }
        climb(d, &mut jobs, &mut known)?;
    }
    // the worst point of each search at the other conditions too
    let mut need = Vec::new();
    for j in &jobs {
        if let Some(x) = found(d, j, &known) {
            need.extend((0..conds).map(|c| (c, x.clone())));
        }
    }
    ask(d, need, &mut known)?;
    let one = "at the one with the worst value so far, the others only at the corner of the error \
               budget and at the worst point found";
    match grid {
        Grid::Levels(_) => {}
        Grid::Corners(all) => {
            if conds > 1 {
                notices.push(format!(
                    "worst case: all {} corners ran at every condition; nominal values between \
                     the limits were tried only at the condition with the worst corner",
                    all.len()
                ));
            }
        }
        Grid::TooMany => {
            idle.sort_unstable();
            idle.dedup();
            let mut left = Vec::new();
            if conds > 1 {
                left.push(format!("of the {conds} conditions the search ran {one}"));
            }
            if !idle.is_empty() {
                let names: Vec<&str> = (idle.iter().take(5))
                    .map(|i| quantities[*i].name.as_str())
                    .collect();
                let more = match idle.len() {
                    n if n > 5 => format!(" and {} more", n - 5),
                    _ => String::new(),
                };
                let tried = match starts {
                    0 | 1 => "stayed at nominal",
                    _ => "were tried only at the worst point found",
                };
                left.push(format!(
                    "parts without an effect of their own {tried}: {}{more}",
                    names.join(", ")
                ));
            }
            let left = left.iter().fold(String::new(), |s, l| format!("{s}; {l}"));
            notices.push(format!(
                "worst case: not all corners of the {n} tolerances ran, so a worse one may be \
                 left{left}"
            ));
        }
    }
    for j in &jobs {
        reports[j.target].worst.push(WorstFound {
            largest: j.largest,
            corner: j.corner,
            value: f64::NAN,
            run: 0,
            case: j.case,
        });
    }
    Ok(d.runs.len() - before)
}

/// The case to show: where a run comes closest to a limit or passes it; without limits, where
/// the results spread most.
fn shown(r: &TargetReport, runs: &[Entry], points: usize) -> usize {
    let mut best = (f64::INFINITY, 0);
    for k in 0..r.cases.len() {
        let (mut lo, mut hi, mut margin) = (f64::INFINITY, f64::NEG_INFINITY, f64::INFINITY);
        for e in runs
            .iter()
            .filter(|e| e.condition == Some((k / points) as u64))
        {
            let Some(v) = value(e, &r.target, k % points) else {
                continue;
            };
            if v < lo {
                lo = v;
            }
            if v > hi {
                hi = v;
            }
            if let Some(m) = r.target.margin(v).filter(|m| *m < margin) {
                margin = m;
            }
        }
        let score = if margin.is_finite() { margin } else { lo - hi };
        if score < best.0 {
            best = (score, k);
        }
    }
    best.1
}

/// Fills in the worst value over all runs of the study: a random board may be worse than what
/// the search found, and then that is said.
fn worst_of_all(
    r: &mut TargetReport,
    runs: &[Entry],
    points: usize,
    cases: &[String],
    notices: &mut Vec<String>,
) {
    for w in &mut r.worst {
        let bad = |v: f64| if w.largest { v } else { -v };
        let mut found = None;
        let mut board = None;
        for (i, e) in runs.iter().enumerate() {
            let c = e.condition.unwrap_or(0) as usize;
            for p in 0..points {
                let Some(v) = value(e, &r.target, p) else {
                    continue;
                };
                let slot = if e.kind == kind::BOARD {
                    &mut board
                } else {
                    &mut found
                };
                if slot.is_none_or(|(b, ..): (f64, usize, usize)| bad(v) > bad(b)) {
                    *slot = Some((v, i, c * points + p));
                }
            }
        }
        if let (Some(b), Some(f)) = (board, found)
            && bad(b.0) > bad(f.0)
        {
            notices.push(format!(
                "{}: board {} is worse ({}) than what the search found ({})",
                r.target.name,
                runs[b.1].board.unwrap_or(0),
                super::report::short(b.0),
                super::report::short(f.0),
            ));
            found = Some(b);
        }
        if let Some((v, run, case)) = found.or(board) {
            debug_assert!(case < cases.len());
            (w.value, w.run, w.case) = (v, run, case);
        }
    }
    r.worst.retain(|w| !w.value.is_nan());
}

/// For every range of `[condition]` with a failing end: the last good and the first bad value,
/// with everything else at nominal. If both ends of all ranges are good alone, the same for the
/// failing run closest to nominal that moves a range, with its other values.
/// `ends(condition, quantity, 0 | 1)`: the run with the quantity alone at its lower / upper limit.
fn find_edges(
    d: &mut Driver<'_>,
    ends: &dyn Fn(usize, usize, usize) -> usize,
) -> Result<Vec<RangeEdge>, Failure> {
    struct Job {
        q: usize,
        c: usize,
        rest: Vec<f64>,
        others: Option<usize>,
        /// Deviation and run.
        good: (f64, usize),
        bad: (f64, usize),
    }
    let plan = d.plan;
    let ok = |d: &Driver<'_>, run: usize| status(&d.runs[run]) == Status::Ok;
    let ranges: Vec<usize> = (0..plan.ranges.len()).filter(|i| plan.ranges[*i]).collect();
    let nominal = vec![0.0; plan.ranges.len()];
    let mut jobs = Vec::new();
    for &q in &ranges {
        for (k, l) in [-1i8, 1].into_iter().enumerate() {
            for c in 0..plan.conditions.len() {
                let (x, run) = (plan.model.quantities[q].level(l), ends(c, q, k));
                if x != 0.0 && ok(d, c) && !ok(d, run) {
                    jobs.push(Job {
                        q,
                        c,
                        rest: nominal.clone(),
                        others: None,
                        good: (0.0, c),
                        bad: (x, run),
                    });
                }
            }
        }
    }
    let wanted = |c: usize, rest: &[f64], q: usize, x: f64| {
        let mut dev = rest.to_vec();
        dev[q] = x;
        Wanted {
            kind: kind::EDGE,
            board: None,
            condition: c,
            dev,
        }
    };
    if jobs.is_empty() {
        let moved: Vec<bool> = (d.dev.iter())
            .map(|v| ranges.iter().any(|q| v[*q] != 0.0))
            .collect();
        let near = nearest_fail(plan, &d.runs, &d.dev, &|i| moved[i]);
        if let Some(i) = near.filter(|i| ok(d, d.runs[*i].condition.unwrap_or(0) as usize)) {
            let (c, rest) = (d.runs[i].condition.unwrap_or(0) as usize, d.dev[i].clone());
            let of: Vec<usize> = (ranges.iter().copied())
                .filter(|q| rest[*q] != 0.0)
                .collect();
            let back = d.run(of.iter().map(|&q| wanted(c, &rest, q, 0.0)).collect())?;
            for (q, run) in of.into_iter().zip(back) {
                if ok(d, run) {
                    jobs.push(Job {
                        q,
                        c,
                        rest: rest.clone(),
                        others: Some(i),
                        good: (0.0, run),
                        bad: (rest[q], i),
                    });
                }
            }
        }
    }
    for _ in 0..EDGE_STEPS {
        // of several conditions only those that may fail closest to nominal go on
        let first = |j: &Job| {
            let same = jobs
                .iter()
                .filter(|o| o.q == j.q && (o.bad.0 > 0.0) == (j.bad.0 > 0.0));
            same.map(|o| o.bad.0.abs())
                .fold(f64::INFINITY, |a, x| if x < a { x } else { a })
        };
        let keep: Vec<bool> = jobs.iter().map(|j| j.good.0.abs() < first(j)).collect();
        let mut keep = keep.into_iter();
        jobs.retain(|_| keep.next().unwrap_or(true));
        let mid: Vec<f64> = jobs.iter().map(|j| 0.5 * (j.good.0 + j.bad.0)).collect();
        let want = (jobs.iter().zip(&mid)).map(|(j, x)| wanted(j.c, &j.rest, j.q, *x));
        let runs = d.run(want.collect())?;
        for ((j, x), run) in jobs.iter_mut().zip(mid).zip(runs) {
            if ok(d, run) {
                j.good = (x, run);
            } else {
                j.bad = (x, run);
            }
        }
    }
    let mut out: Vec<RangeEdge> = Vec::new();
    for j in jobs {
        let e = RangeEdge {
            quantity: j.q,
            condition: j.c,
            good: (plan.range_value(j.q, j.good.0), j.good.1),
            bad: (plan.range_value(j.q, j.bad.0), j.bad.1),
            others: j.others,
        };
        // one per end: the condition that fails first
        let at = plan.range_value(j.q, 0.0);
        let same =
            |o: &&mut RangeEdge| o.quantity == e.quantity && (o.bad.0 > at) == (e.bad.0 > at);
        match out.iter_mut().find(same) {
            Some(o) if (e.bad.0 - at).abs() < (o.bad.0 - at).abs() => *o = e,
            Some(_) => {}
            None => out.push(e),
        }
    }
    Ok(out)
}

/// The run that is not good and closest to nominal (each deviation measured by its limit).
fn nearest_fail(
    plan: &Plan,
    runs: &[Entry],
    dev: &[Vec<f64>],
    of: &dyn Fn(usize) -> bool,
) -> Option<usize> {
    let mut best: Option<(f64, usize)> = None;
    for (i, (e, v)) in runs.iter().zip(dev).enumerate() {
        if status(e) == Status::Ok || !of(i) {
            continue;
        }
        let mut s = 0.0;
        for (x, q) in v.iter().zip(&plan.model.quantities) {
            let l = if *x < 0.0 { q.lo } else { q.hi };
            if l != 0.0 {
                s += (x / l) * (x / l);
            }
        }
        if best.is_none_or(|b| s < b.0) {
            best = Some((s, i));
        }
    }
    best.map(|b| b.1)
}

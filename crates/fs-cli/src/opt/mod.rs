//! `fastspice opt NAME.toml`: finds the parameter values of a deck that meet the limits
//! of the study file and make one value as small or large as possible.
//!
//! The search itself is `fs_analysis::opt`; this module runs its designs through the run layer
//! ([`crate::study`]), keeps the journal and makes the report. A design is run at every
//! combination of `[condition]` and at every `.step` point of the deck, and each goal takes its
//! worst value over them. Every run is in the journal `NAME.runs.jsonl` in the order of the
//! search, which does not depend on the number of jobs. The same command again takes the finished
//! runs from it and goes on.

pub mod input;
pub mod parts;
mod report;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use fs_analysis::opt::{Method, Neighbour, Options, Reached, Score, Search, Slopes, Stop, Want};
use fs_front::vary::{Op, Override, Resolved};
use fs_out::meas::eval::Num;

use crate::cli::{Comp, Help, Pos, Section, flag, opt as copt, usage_error};
use crate::dist::HostSpec;
use crate::engine;
use crate::job::{self, JobError, Opts};
use crate::pool::JobsSpec;
use crate::study::hosts::{self, Hosts};
use crate::study::{
    Goal, RunResult, RunSpec, SHORT_OFF, SHORT_WARNING, Status, Study, StudyError, StudyOptions,
    Value, Way, whole_only,
};
use crate::study_file::{Data, Problems, StudyFile, exit};
use crate::study_journal::{self as journal, Entry, Header, Journal, JournalError, Point};
use crate::tol::Config;
use crate::tol::run::{self as tol, Failure, Report};
use input::Input;
use parts::Parts;

/// What to do.
#[derive(Clone)]
pub struct Request {
    pub file: StudyFile,
    /// The study file on disk: the journal and the outputs of the best design go next to it.
    /// `None`: nothing is written.
    pub path: Option<PathBuf>,
    pub opts: Opts,
    pub jobs: usize,
    pub mem: Option<u64>,
    /// Overrides `[optimize] max_designs`.
    pub max_designs: Option<usize>,
    /// Start over whatever the journal holds.
    pub restart: bool,
    /// Where the runs are done, instead of `jobs` here.
    pub hosts: Option<Arc<Hosts>>,
}

/// A problem that ends the study, with its exit code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    pub code: i32,
    pub message: String,
}

impl Error {
    fn new(code: i32, message: impl Into<String>) -> Error {
        Error {
            code,
            message: message.into(),
        }
    }
}

impl From<JobError> for Error {
    fn from(e: JobError) -> Error {
        Error::new(e.exit_code(), e.message())
    }
}

impl From<StudyError> for Error {
    fn from(e: StudyError) -> Error {
        Error::new(e.exit_code(), e.message())
    }
}

impl From<Failure> for Error {
    fn from(e: Failure) -> Error {
        Error::new(e.code, e.message)
    }
}

impl From<JournalError> for Error {
    fn from(e: JournalError) -> Error {
        Error::new(e.exit_code(), e.to_string())
    }
}

/// One finished design.
#[derive(Clone, Debug)]
pub struct Done {
    pub values: Vec<f64>,
    pub score: Score,
    /// Per goal.
    pub reached: Vec<Reached>,
    /// Per goal: where the worst value was found (`temp=85 V1=4.5`), empty with one condition.
    pub at: Vec<String>,
}

/// A finished study.
pub struct Outcome {
    pub name: String,
    pub deck: String,
    pub seed: u64,
    pub method: Method,
    pub slopes: Slopes,
    pub input: Input,
    /// Why the search ended; `None` = cancelled.
    pub stop: Option<Stop>,
    /// In the order of their numbers (number 1 first).
    pub designs: Vec<Done>,
    /// Designs of the search itself, without the final check.
    pub searched: usize,
    pub runs: usize,
    /// Runs taken from the journal.
    pub from_journal: usize,
    pub repeats: usize,
    /// Designs of `[parts]` that got no run: over the limit of a total, and no better in a total
    /// than one that meets all limits.
    pub not_run: [usize; 2],
    /// Number of the best design.
    pub best: Option<usize>,
    /// The best design as the search saw it, if its values now come from another run.
    pub searched_best: Option<Done>,
    /// Parameters of the best design at an end of their range: (index, upper end).
    pub edges: Vec<(usize, bool)>,
    pub neighbours: Option<Vec<Neighbour>>,
    /// Reasons of designs without a result, most frequent first.
    pub failures: Vec<(String, usize)>,
    /// Outputs of the repeated best design.
    pub files: Vec<PathBuf>,
    pub warnings: Vec<String>,
    /// The tolerance study of the best design, if the study file asks for it.
    pub tolerance: Option<Tolerance>,
}

/// What became of the tolerance check.
#[derive(Clone, Debug)]
pub enum Tolerance {
    Done(Box<Report>),
    /// Not run, and why.
    NotRun(String),
    Failed(Failure),
}

impl Outcome {
    pub fn best(&self) -> Option<&Done> {
        self.best.map(|n| &self.designs[n - 1])
    }

    /// A study that chooses parts, and no design meets all limits: the least bad one is no answer.
    pub fn none_meets(&self) -> bool {
        !self.input.places.places.is_empty() && self.best().is_some_and(|b| b.score.class == 1)
    }

    /// The designs beside the best one that the report rests on: of its neighbours the first that
    /// misses a limit, else the closest; without a design that meets all limits the best one and the
    /// closest to each limit.
    fn decide(&self) -> BTreeSet<usize> {
        let Some(best) = self.best() else {
            return BTreeSet::new();
        };
        if self.none_meets() {
            let margin = |i: usize, g: usize| {
                let m = self.designs[i].reached[g].margin;
                m.unwrap_or(f64::NEG_INFINITY)
            };
            let all = 0..self.designs.len();
            let closest = |g| (all.clone()).max_by(|a, b| margin(*a, g).total_cmp(&margin(*b, g)));
            let goals = (0..best.reached.len()).filter_map(closest);
            return goals.chain(self.best.map(|n| n - 1)).collect();
        }
        let near = || self.neighbours.iter().flatten();
        let missed = near().find(|n| n.score.class > best.score.class);
        (missed.or_else(|| near().min_by_key(|n| n.score)).iter())
            .map(|n| n.design - 1)
            .collect()
    }

    /// Design `i` (from 0) gets the values of `runs` of the whole circuit. [`SHORT_OFF`] if they do
    /// not agree with those of the search.
    fn take_whole(&mut self, i: usize, runs: &[Ran]) -> Result<(), Error> {
        let (new, ..) = judge(&self.input, self.designs[i].values.clone(), runs);
        if new.score.class != self.designs[i].score.class || runs.iter().any(|r| r.off) {
            return Err(Error::new(exit::INTERNAL, SHORT_OFF));
        }
        let old = std::mem::replace(&mut self.designs[i], new);
        if self.best == Some(i + 1) {
            self.searched_best = Some(old);
        }
        Ok(())
    }

    /// Nothing better exists: every combination was run, or its totals rule it out.
    pub fn proven(&self) -> bool {
        !self.input.places.places.is_empty()
            && self.stop == Some(Stop::AllCombinations)
            && self.designs.iter().all(|d| d.score.class < 2)
    }

    pub fn exit_code(&self) -> i32 {
        match (self.stop, self.best().map(|b| b.score.class)) {
            (None, _) => exit::CANCELLED,
            (_, Some(0)) => match &self.tolerance {
                Some(Tolerance::Done(r)) => r.exit_code(),
                Some(Tolerance::Failed(f)) => f.code,
                _ => exit::MET,
            },
            (_, Some(1)) => exit::MISSED,
            _ => exit::NO_RESULT,
        }
    }

    /// The report as text.
    pub fn text(&self) -> String {
        report::text(self)
    }

    /// The report as one JSON document.
    pub fn json(&self) -> String {
        report::json(self)
    }
}

/// The engine options with the values the goals name themselves and the parts of `[parts]`.
fn opts(r: &Request) -> Opts {
    let mut o = r.opts.clone();
    o.swaps.values = r.file.values();
    // what is wrong with the lists is reported where they are read for the search
    if let Ok(p) = Parts::read(&r.file) {
        p.into_swaps(&mut o.swaps);
    }
    o
}

/// The deck and the study for it.
fn look(r: &Request, deck: &Path) -> Result<(fs_front::Source, Input), Error> {
    let usage = |p: Problems| Error::new(exit::USAGE, p.to_string());
    let places = Parts::read(&r.file).map_err(usage)?;
    let o = &opts(r);
    let mut src = job::open_source(deck, o)?;
    let first = job::source_run(&mut src, &Resolved::default(), None, o);
    let (d, _) = first.map_err(|e| match e {
        // what is wrong with a place is wrong in the study file, not in the deck
        JobError::Declined(f) if f.iter().any(|x| x.key.starts_with("fs:swap")) => {
            let all: Vec<_> = f.into_iter().map(|x| x.message).collect();
            Error::new(exit::USAGE, format!("{}: {}", r.file.name, all.join("\n")))
        }
        e => e.into(),
    })?;
    let c = &d.circuits[0];
    let cards = input::Cards {
        meas: c.meas.iter().map(|m| m.text.clone()).collect(),
        funcs: c.funcs.clone(),
    };
    let input = input::read(&r.file, &mut src, &cards, places).map_err(usage)?;
    Ok((src, input))
}

/// The journal header: everything that decides the runs.
fn header(r: &Request, input: &Input, max: usize) -> Result<Header, Error> {
    let mut h = Header::new("opt");
    if let Some(p) = &r.path {
        h.file(&r.file.name, &read_study(p)?);
    }
    h.deck_inputs(&r.file.dir, &r.file.deck_path(), &opts(r))
        .map_err(|m| Error::new(exit::IO, m))?;
    h.option("seed", r.file.seed);
    h.option("max_designs", max);
    h.option("method", input::method_name(input.method));
    h.option("mode", format!("{:?}", r.opts.mode).to_lowercase());
    h.engine_options(&r.opts);
    Ok(h)
}

/// The study file as it is, for the headers of the journals.
fn read_study(p: &Path) -> Result<Vec<u8>, Error> {
    std::fs::read(p).map_err(|e| Error::new(exit::IO, format!("{}: {e}", p.display())))
}

/// The values of one run, from the run layer or from the journal.
struct Ran {
    ok: bool,
    /// [`SHORT_OFF`].
    off: bool,
    reason: String,
    points: Vec<Point>,
}

fn entry(r: RunResult, run: u64, kind: &str, design: usize, condition: Option<u64>) -> Entry {
    Entry {
        run,
        kind: kind.into(),
        board: Some(design as u64),
        condition,
        alternative: None,
        set: (r.applied.iter())
            .map(|a| (a.slot.to_string(), a.value))
            .collect(),
        status: r.status.name().into(),
        reason: r.reason,
        points: (r.points.into_iter())
            .map(|p| Point {
                step: p.step,
                values: p.values,
            })
            .collect(),
        notices: r.notices,
    }
}

fn ran(e: &Entry) -> Ran {
    Ran {
        // a missed limit or a missing value is judged here, over all conditions
        ok: !["failed", "stopped"].contains(&e.status.as_str()),
        off: e.notices.iter().any(|n| n == SHORT_OFF),
        reason: e.reason.clone(),
        points: e.points.clone(),
    }
}

fn pairs(p: &[(String, f64)]) -> String {
    (p.iter().map(|(n, v)| format!("{n}={}", report::value(*v))))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Judge a design from its runs, one per operating condition. The second value: the measured
/// values of all conditions. The third one: why it has no result.
fn judge(
    input: &Input,
    values: Vec<f64>,
    runs: &[Ran],
) -> (Done, Vec<Option<f64>>, Option<String>) {
    let goals = input.goals.goals();
    let totals: Vec<_> = (input.sums.iter())
        .map(|s| Some(s.total(&values)))
        .collect();
    let mut rows: Vec<Vec<Option<f64>>> = vec![];
    let mut places: Vec<String> = vec![];
    let mut why: Option<String> = None;
    for (r, c) in runs.iter().zip(&input.conditions) {
        if !r.ok {
            rows.push([&vec![None; input.parts.len()][..], &totals].concat());
            places.push(pairs(c));
            why.get_or_insert_with(|| r.reason.clone());
            continue;
        }
        for p in &r.points {
            let row = goals.iter().zip(&input.parts).map(|(g, part)| {
                let v: Option<&Value> = (p.values.iter())
                    .find(|(n, _)| n.eq_ignore_ascii_case(&g.name))
                    .map(|(_, v)| v);
                let x = v
                    .and_then(|v| v.as_ref().ok())
                    .and_then(|v| part.usable(*v));
                if x.is_none() {
                    why.get_or_insert_with(|| {
                        let m = match v {
                            Some(Err(m)) => m.as_str(),
                            _ => "no finite value",
                        };
                        format!(".meas {}: {m}", g.name)
                    });
                }
                x
            });
            rows.push(row.chain(totals.iter().copied()).collect());
            places.push([pairs(c), pairs(&p.step)].join(" ").trim().to_string());
        }
    }
    let (score, reached) = input.goals.judge(&rows);
    let at = (reached.iter().enumerate())
        .map(|(i, r)| match r.value {
            Some(_) if rows.len() > 1 && i < input.parts.len() => places[r.condition].clone(),
            _ => String::new(),
        })
        .collect();
    let d = Done {
        values,
        score,
        reached,
        at,
    };
    (d, rows.concat(), why)
}

/// Same values, bit for bit; a missing value equals a missing value.
fn same_values(a: &[Point], b: &[Point]) -> bool {
    let bits = |v: &Value| match v {
        Ok(Num::R(x)) => Some((x.to_bits(), None)),
        Ok(Num::C(z)) => Some((z.re.to_bits(), Some(z.im.to_bits()))),
        Err(_) => None,
    };
    a.len() == b.len()
        && a.iter().zip(b).all(|(p, q)| {
            p.values.len() == q.values.len()
                && (p.values.iter().zip(&q.values))
                    .all(|((n, x), (m, y))| n == m && bits(x) == bits(y))
        })
}

/// The deck opened for the runs of a study.
fn open(r: &Request, input: &Input, deck: &Path) -> Result<Study, Error> {
    let goals = input.goals.goals().iter().zip(&input.parts);
    let goals = goals.map(|(g, part)| {
        let (min, max) = match g.want {
            Want::Limits { min, max, .. } => (min, max),
            _ => (None, None),
        };
        Goal {
            name: g.name.clone(),
            part: *part,
            min,
            max,
        }
    });
    let o = StudyOptions {
        jobs: r.jobs,
        mem: r.mem,
        max_steps: r.file.max_steps,
        goals: goals.collect(),
        hosts: r.hosts.clone(),
        ..StudyOptions::new(opts(r))
    };
    Ok(Study::open(deck, o, None)?)
}

/// One run again, with `.raw` and `.log` when `raw` is given.
fn again(
    study: &Study,
    set: Vec<Override>,
    raw: Option<&Path>,
    cancel: Option<&AtomicBool>,
) -> Result<RunResult, Error> {
    let spec = RunSpec {
        index: 0,
        overrides: set,
        point: None,
    };
    let log = raw.map(|p| p.with_extension("log"));
    Ok(study.full(&spec, raw, log.as_deref(), cancel)?)
}

/// `dir/NAME.TAG.raw`, with several conditions `dir/NAME.TAG.1.raw`, ...
fn raw_name(study: &Path, tag: &str, condition: usize, conditions: usize) -> PathBuf {
    study.with_extension(if conditions > 1 {
        format!("{tag}.{}.raw", condition + 1)
    } else {
        format!("{tag}.raw")
    })
}

fn overrides(set: &[(String, f64)]) -> Vec<Override> {
    (set.iter())
        .map(|(t, v)| Override {
            target: t.clone(),
            op: Op::Set(*v),
        })
        .collect()
}

/// The values of a design at one condition.
fn plan(input: &Input, values: &[f64], condition: usize) -> Vec<Override> {
    let names = input.space.params().iter().map(|p| p.name.clone());
    let mut set: Vec<(String, f64)> = names.zip(values.iter().copied()).collect();
    set.extend(input.conditions[condition].iter().cloned());
    overrides(&set)
}

/// No `.raw` or `.log` of the designs `what` may be the deck or a file it reads. Checked
/// for all conditions before the first is written.
fn check_waveforms(
    r: &Request,
    deck: &Path,
    what: &str,
    conditions: usize,
) -> Result<(), JobError> {
    let Some(p) = &r.path else {
        return Ok(());
    };
    let outs: Vec<_> = (0..conditions)
        .map(|c| raw_name(p, what, c, conditions))
        .flat_map(|raw| [("log", raw.with_extension("log")), ("raw", raw)])
        .map(|(n, p)| (n.to_string(), p))
        .collect();
    job::check_paths(deck, &outs)?;
    job::check_inputs(&[deck], &opts(r), &outs)
}

/// Runs the study. `cancel` ends it with the best design so far; `progress` is told after every
/// batch.
pub fn optimize(
    r: &Request,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(&str),
) -> Result<Outcome, Error> {
    let mut whole = Request {
        opts: whole_only(&r.opts),
        ..r.clone()
    };
    // a study that gave the short way up goes on without it
    let gave_up = match &r.path {
        Some(p) if !r.restart => journal::has_option(&journal::path_for(p), engine::AC_SHORT, "-1"),
        _ => false,
    };
    if !gave_up {
        match optimize_by(r, cancel, progress) {
            Err(e) if e.message == SHORT_OFF => whole.restart = true,
            x => return x,
        }
    }
    let mut out = optimize_by(&whole, cancel, progress)?;
    out.warnings.push(SHORT_WARNING.into());
    Ok(out)
}

fn optimize_by(
    r: &Request,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(&str),
) -> Result<Outcome, Error> {
    let deck = r.file.deck_path();
    let (mut src, mut input) = look(r, &deck)?;
    (input.places.check(r, &mut src)).map_err(|p| Error::new(exit::USAGE, p.to_string()))?;
    if let Some(m) = r.max_designs {
        input.max_designs = Some(m);
    }
    let n = input.space.params().len();
    let max = (input.max_designs).unwrap_or_else(|| match input.places.places.is_empty() {
        true => fs_analysis::opt::default_designs(n),
        false => 300 * n,
    });
    check_waveforms(r, &deck, "best", input.conditions.len())?;
    let mut study = open(r, &input, &deck)?;
    let start: Vec<f64> = (input.space.params().iter())
        .map(|p| p.start_value())
        .collect();
    study.shorten(&plan(&input, &start, 0), max * input.conditions.len())?;
    if let Some(p) = &r.path {
        job::check_journal(&deck, &opts(r), &journal::path_for(p))?;
    }
    // what is wrong with the tolerance tables is said before the search
    if checks_tolerance(&r.file) {
        prepare_tolerance(r, &input)?;
    } else if r.file.table("yield").is_some() || r.file.table("alternative").is_some() {
        input.warnings.push(
            "[yield] and [alternative] belong to a tolerance check: without [tolerance] or \
             [group] there is none"
                .into(),
        );
    }
    let mut book = match &r.path {
        Some(p) => Some(Journal::open(
            &journal::path_for(p),
            &header(r, &input, max)?,
            r.restart,
        )?),
        None => None,
    };

    let mut search = Search::with_sums(
        input.space.clone(),
        Options {
            method: input.method,
            seed: r.file.seed,
            max_designs: Some(max),
        },
        &input.goals,
        input.sums.clone(),
    );
    let conditions = input.conditions.len();
    let mut designs: Vec<Done> = vec![];
    let mut warned = crate::study_warnings::Warnings::default();
    let mut reasons: BTreeMap<String, (usize, String, usize)> = BTreeMap::new();
    let (mut runs, mut from_journal) = (0u64, 0);
    // the runs of the best design, to compare its repetition with
    let mut best_runs: (usize, Vec<Vec<Point>>) = (0, vec![]);
    let mut second = None;
    let mut cancelled = false;
    loop {
        let batch = search.next_batch();
        if batch.is_empty() {
            break;
        }
        let kind = if search.stop().is_some() {
            "check"
        } else {
            "search"
        };
        let first = runs;
        let of = |run: u64| {
            let i = (run - first) as usize;
            let c = (conditions > 1).then_some((i % conditions) as u64);
            (&batch[i / conditions], i % conditions, c)
        };
        let total = batch.len() * conditions;
        let mut got: Vec<Ran> = Vec::with_capacity(total);
        if let Some(b) = &mut book {
            while got.len() < total
                && let Some(e) = b.next_recorded()
            {
                let (d, c, condition) = of(runs);
                b.same(&e, kind, Some(d.number as u64))?;
                if e.condition != condition || !planned(&plan(&input, &d.values, c), &e) {
                    return Err(Error::new(
                        exit::USAGE,
                        format!(
                            "run {} of the journal has other values than this study; --restart \
                             starts over",
                            e.run
                        ),
                    ));
                }
                warned.add(e.run, e.board, &e.notices);
                got.push(ran(&e));
                runs += 1;
                from_journal += 1;
            }
        }
        let specs: Vec<RunSpec> = (runs..first + total as u64)
            .map(|run| {
                let (d, c, _) = of(run);
                RunSpec {
                    index: run,
                    overrides: plan(&input, &d.values, c),
                    point: None,
                }
            })
            .collect();
        let mut fatal: Option<Error> = None;
        // the search goes the short way, checked by the start design, by the first one that is
        // another one, and by the best one below
        let other = |d: &&fs_analysis::opt::Design| d.values != start;
        second = second.or(batch.iter().find(other).map(|d| d.number));
        let how = |i: usize| match Some(of(specs[i].index).0.number) {
            n if n == Some(1) || n == second => Way::Both,
            _ => Way::Short,
        };
        let done = study.run_batch_by(&specs, how, Some(cancel), |x| {
            let run = x.index;
            if x.status == Status::Internal {
                let m = format!("run {run}: {}", x.reason);
                fatal = Some(Error::new(exit::INTERNAL, m));
                return ControlFlow::Break(());
            }
            let (d, _, condition) = of(run);
            let e = entry(x, run, kind, d.number, condition);
            if let Some(Err(e)) = book.as_mut().map(|b| b.append(&e)) {
                fatal = Some(e.into());
                return ControlFlow::Break(());
            }
            warned.add(e.run, e.board, &e.notices);
            got.push(ran(&e));
            runs += 1;
            ControlFlow::Continue(())
        });
        if let Some(e) = fatal {
            return Err(e);
        }
        match done {
            Ok(()) => {}
            Err(StudyError::Job(JobError::Cancelled)) => {
                cancelled = true;
                break;
            }
            Err(e) => return Err(e.into()),
        }
        if got.iter().any(|r| r.off) {
            return Err(Error::new(exit::INTERNAL, SHORT_OFF));
        }
        let mut scores = vec![];
        for (d, r) in batch.iter().zip(got.chunks(conditions)) {
            let (x, measured, why) = judge(&input, d.values.clone(), r);
            if let Some(m) = why {
                // the same reason at another time or value is the same reason
                let key = m.replace(|c: char| c.is_ascii_digit(), "");
                let n = reasons.len();
                reasons.entry(key).or_insert((n, m, 0)).2 += 1;
            }
            scores.push((x.score, measured));
            designs.push(x);
        }
        search.tell(scores);
        if let Some((b, s)) = search.best() {
            let at = batch.iter().position(|d| d.number == b.number);
            if let Some(i) = at.filter(|_| b.number != best_runs.0) {
                let r = &mut got[i * conditions..(i + 1) * conditions];
                let p = r.iter_mut().map(|r| std::mem::take(&mut r.points));
                best_runs = (b.number, p.collect());
            }
            progress(&report::progress(&input, designs.len(), runs, b.number, s));
        }
    }

    let best = search.best().map(|b| b.0.number);
    let mut out = Outcome {
        name: r.file.name.clone(),
        deck: r.file.deck.clone(),
        seed: r.file.seed,
        method: input.method,
        slopes: search.slopes(),
        stop: search.stop().filter(|_| !cancelled),
        searched: search.designs().0.min(designs.len()),
        runs: runs as usize,
        from_journal,
        repeats: search.repeats(),
        not_run: search.skipped(),
        best,
        searched_best: None,
        edges: search.at_edge(),
        neighbours: search.neighbours().map(<[_]>::to_vec),
        failures: vec![],
        files: vec![],
        warnings: std::mem::take(&mut input.warnings),
        tolerance: None,
        designs,
        input,
    };
    let mut f: Vec<_> = reasons.into_values().collect();
    f.sort_by_key(|(first, _, n)| (std::cmp::Reverse(*n), *first));
    out.failures = f.into_iter().map(|(_, m, n)| (m, n)).collect();

    let shown = out.best().is_some_and(|b| b.score.class < 2) && !out.none_meets();
    if let Some(b) = best.filter(|_| shown) {
        let of = warned.of(b as u64).iter();
        out.warnings
            .extend(of.map(|w| format!("the best design: {w}")));
    }
    out.warnings.extend(warned.summary());

    // the best design again as a run of its own, with its outputs
    if let Some(b) = out.best().filter(|_| shown && !cancelled) {
        let (mut files, mut stopped) = (vec![], false);
        let mut whole = vec![];
        for (c, old) in best_runs.1.iter().enumerate() {
            let raw = (r.path.as_deref()).map(|p| raw_name(p, "best", c, conditions));
            let set = plan(&out.input, &b.values, c);
            let new = match again(&study, set, raw.as_deref(), Some(cancel)) {
                Ok(x) => entry(x, 0, "check", best_runs.0, None),
                Err(e) if e.code == exit::CANCELLED => {
                    stopped = true;
                    break;
                }
                Err(e) => return Err(e),
            };
            if study.is_short() {
                whole.push(ran(&new));
            } else if !same_values(old, &new.points) {
                return Err(Error::new(
                    exit::INTERNAL,
                    format!(
                        "design {} gives other values when it is run again; please report this",
                        best_runs.0
                    ),
                ));
            }
            files.extend(raw);
        }
        // what is reported of it comes from the whole circuit
        if whole.len() == conditions {
            out.take_whole(best_runs.0 - 1, &whole)?;
        }
        out.files = files;
        if stopped {
            out.stop = None;
        }
    }
    // and so does what the report says beside it
    let also = match study.is_short() && out.stop.is_some() {
        true => out.decide(),
        false => BTreeSet::new(),
    };
    for i in also {
        let run = |c| {
            again(
                &study,
                plan(&out.input, &out.designs[i].values, c),
                None,
                None,
            )
        };
        let runs = (0..conditions).map(|c| Ok(ran(&entry(run(c)?, 0, "check", i + 1, None))));
        let runs = runs.collect::<Result<Vec<_>, Error>>()?;
        out.take_whole(i, &runs)?;
    }
    if checks_tolerance(&r.file) {
        progress(&format!(
            "{}; tolerance check of the best design",
            headline(out.best)
        ));
        out.tolerance = Some(tolerance(r, &mut out, cancel));
    }
    Ok(out)
}

fn headline(best: Option<usize>) -> String {
    best.map_or("search finished".into(), |b| format!("best design {b}"))
}

/// The study file asks for the tolerance check.
fn checks_tolerance(f: &StudyFile) -> bool {
    f.table("tolerance").is_some() || f.table("group").is_some()
}

/// `dir/buck.toml` -> `dir/buck.tol.runs.jsonl`: the runs of the tolerance check.
pub fn tolerance_journal(study: &Path) -> PathBuf {
    study.with_extension("tol.runs.jsonl")
}

fn tolerance_options(r: &Request, base: Vec<(String, f64)>) -> (StudyOptions, tol::Options) {
    let so = StudyOptions {
        jobs: r.jobs,
        mem: r.mem,
        hosts: r.hosts.clone(),
        ..StudyOptions::new(r.opts.clone())
    };
    let o = tol::Options {
        journal: r.path.as_deref().map(tolerance_journal),
        restart: r.restart,
        base,
        ..tol::Options::default()
    };
    (so, o)
}

/// The study file for the header of the tolerance journal.
fn study_bytes(r: &Request) -> Result<Vec<u8>, Error> {
    r.path.as_deref().map_or(Ok(vec![]), read_study)
}

/// Finds wrong tables, names and limits, and a file in the place of the journal, before the
/// search. The start design stands for the best one.
fn prepare_tolerance(r: &Request, input: &Input) -> Result<(), Error> {
    let params = input.space.params().iter();
    let base = params.map(|p| (p.name.clone(), p.start_value())).collect();
    let (so, o) = tolerance_options(r, base);
    let c = Config::read(&r.file).map_err(Failure::from)?;
    chosen_later(&r.file, &c, &input.places)?;
    tol::boards(&r.file, &c, &so, None, &o)?;
    if let Some(p) = &o.journal {
        journal::belongs(p, &tol::header(&r.file, &study_bytes(r)?, &c, &so, &o)?)?;
    }
    Ok(())
}

/// The part on a place is known after the search only: no table of the tolerance check may name
/// it or something inside it.
fn chosen_later(f: &StudyFile, c: &Config, places: &Parts) -> Result<(), Error> {
    let other = match f.table("alternative").map(|e| &e.value.data) {
        Some(Data::Table(t)) => &t.0[..],
        _ => &[],
    };
    let other = other.iter().map(|e| ("alternative", e.line, &e.key));
    let mut p = Problems::new(&f.name);
    for (table, line, name) in c.names().into_iter().chain(other) {
        if let Some(x) = places.holds(name) {
            let m = format!("[{table}] {name}: the search chooses the part on {x}");
            p.at(line, m);
        }
    }
    (p.check()).map_err(|p| Error::new(exit::USAGE, p.to_string()))
}

/// The tolerance study with the values of the best design as nominal values. It reports and
/// nothing else: no result of it goes back into the search, which has ended.
fn tolerance(r: &Request, out: &mut Outcome, cancel: &AtomicBool) -> Tolerance {
    let best = match (out.stop, out.best()) {
        (None, _) => return Tolerance::NotRun("the search was stopped".into()),
        (_, Some(b)) if b.score.class == 0 => b,
        (_, Some(b)) if b.score.class == 1 => {
            return Tolerance::NotRun("the best design already misses a limit".into());
        }
        _ => return Tolerance::NotRun("no design gave a result".into()),
    };
    let names = out.input.space.params().iter().map(|p| p.name.clone());
    let base = names.zip(best.values.iter().copied()).collect();
    let (so, mut o) = tolerance_options(r, base);
    let done = study_bytes(r).map_err(|e| Failure::new(e.code, e.message));
    let done = done.and_then(|bytes| {
        if let Some(p) = &o.journal {
            // runs of an earlier best design (or of files that cannot be watched) are of no use
            let c = Config::read(&r.file)?;
            let head = tol::header(&r.file, &bytes, &c, &so, &o)?;
            o.restart |= journal::belongs(p, &head)? == Some(false);
        }
        tol::run(&r.file, &bytes, so, None, &o, Some(cancel))
    });
    match done {
        Ok(x) => Tolerance::Done(Box::new(x)),
        Err(e) if e.code == exit::CANCELLED => {
            out.stop = None;
            Tolerance::NotRun("stopped by Ctrl-C".into())
        }
        Err(e) => Tolerance::Failed(e),
    }
}

/// `--tol-run K`: run K of the tolerance check again, with its outputs.
fn repeat_tolerance(r: &Request, run: u64, out: &mut String) -> Result<i32, Error> {
    let Some(path) = &r.path else {
        return Err(Error::new(exit::USAGE, "no study file"));
    };
    let c = Config::read(&r.file).map_err(Failure::from)?;
    // any design: it is among the options of the header, which are not compared here
    let (so, o) = tolerance_options(r, vec![(String::new(), 0.0)]);
    let book = tolerance_journal(path);
    let head = tol::header(&r.file, &read_study(path)?, &c, &so, &o)?;
    let runs = journal::read_for(&book, &head)?;
    let Some(old) = usize::try_from(run).ok().and_then(|k| runs.get(k)) else {
        let m = format!(
            "there is no run {run}: {} has {} (from 0)",
            book.display(),
            runs.len()
        );
        return Err(Error::new(exit::USAGE, m));
    };
    let raw = path.with_extension(format!("tol.run{run}.raw"));
    let new = tol::repeat(&r.file, &c, so, old, &raw)?;
    crate::tol::cmd::print(&new, out);
    let _ = writeln!(out, "  waveforms: {}", raw.display());
    Ok(exit::MET)
}

/// The recorded run has the values of the plan. Names in the journal are those of the deck, so
/// only the numbers are compared, in any order.
fn planned(set: &[Override], e: &Entry) -> bool {
    let sorted = |v: Vec<f64>| {
        let mut v: Vec<u64> = v
            .into_iter()
            .map(|v| (fs_front::num::round15(v, false) + 0.0).to_bits())
            .collect();
        v.sort_unstable();
        v
    };
    let want = set.iter().map(|o| match o.op {
        Op::Set(v) | Op::Scale(v) | Op::Add(v) => v,
    });
    // a deck that does not start gives no list
    e.set.is_empty() || sorted(want.collect()) == sorted(e.set.iter().map(|(_, v)| *v).collect())
}

/// `--run K`: design K of the journal again, with its outputs.
fn repeat(r: &Request, design: u64, out: &mut String) -> Result<i32, Error> {
    let Some(path) = &r.path else {
        return Err(Error::new(exit::USAGE, "no study file"));
    };
    let deck = r.file.deck_path();
    let book = journal::path_for(path);
    let (_, input) = look(r, &deck)?;
    if !book.exists() {
        return Err(Error::new(
            exit::USAGE,
            format!("{}: not there; run the study first", book.display()),
        ));
    }
    check_waveforms(r, &deck, &format!("run{design}"), input.conditions.len())?;
    let mut runs = journal::read_for(&book, &header(r, &input, 0)?)?;
    runs.retain(|e| e.board == Some(design));
    if runs.is_empty() {
        return Err(Error::new(
            exit::USAGE,
            format!("the journal has no design {design}"),
        ));
    }
    let mut study = open(r, &input, &deck)?;
    for e in &runs {
        let c = e.condition.unwrap_or(0) as usize;
        let raw = raw_name(path, &format!("run{design}"), c, input.conditions.len());
        let _ = writeln!(out, "design {design}, run {}: {}", e.run, pairs(&e.set));
        let as_old = |x| entry(x, e.run, &e.kind, design as usize, e.condition);
        let same = |x: &Entry| x.status == e.status && same_values(&e.points, &x.points);
        let x = as_old(again(&study, overrides(&e.set), Some(&raw), None)?);
        if !same(&x) && !same(&as_old(study.short_again(&overrides(&e.set))?)) {
            return Err(Error::new(
                exit::INTERNAL,
                format!("run {}: the values differ from the journal", e.run),
            ));
        }
        if !ran(&x).ok {
            // no waveforms: the reason is what there is to see
            let _ = writeln!(out, "  {} as in the search: {}", x.status, x.reason);
            continue;
        }
        for (name, v) in e.points.iter().flat_map(|p| &p.values) {
            let v = match v {
                Ok(Num::R(x)) => report::value(*x),
                Ok(Num::C(z)) => format!("({}, {})", report::value(z.re), report::value(z.im)),
                Err(m) => format!("no value: {m}"),
            };
            let _ = writeln!(out, "  {name}  {v}");
        }
        let _ = writeln!(out, "  waveforms: {}", raw.display());
    }
    Ok(exit::MET)
}

// ---------------------------------------------------------------------------------------------
// command line

/// Largest `--jobs N`.
const MAX_JOBS: usize = 1024;

/// `fastspice opt --help`.
pub static HELP: Help = Help {
    name: "opt",
    summary: "Find part values that meet limits (optimizer)",
    usage: &["opt STUDY.toml [OPTIONS]"],
    about: "Changes the values named in [param] of the study file until the .meas results meet \
            the limits in [goal], and makes one of them as small or large as possible if asked \
            to. The deck stays as it is.\n\n\
            All runs are kept in STUDY.runs.jsonl. The same command again goes on where it was \
            stopped. The best design is run once more with its waveforms in STUDY.best.raw. \
            With a [tolerance] or [group] table it then goes through the tolerance study of \
            'fastspice tol' (runs in STUDY.tol.runs.jsonl). \
            The user guide describes the study file.",
    positionals: &[Pos {
        name: "study",
        comp: Comp::Glob("*.toml"),
        rest: false,
    }],
    sections: &[
        Section {
            title: "Options",
            opts: &[
                copt(
                    "--max-designs",
                    "N",
                    Comp::Free,
                    "Try at most N designs (default: max_designs of the study file, else 200 per \
                 parameter and at least 400; 300 per parameter with [parts]).",
                ),
                copt(
                    "-j, --jobs",
                    "N",
                    Comp::Free,
                    "Runs at the same time: a number, auto (default: the performance cores) or \
                 max. It changes no result.",
                ),
                copt(
                    "--seed",
                    "N",
                    Comp::Free,
                    "Seed of the random numbers (default: seed of the study file, else 1).",
                ),
                flag(
                    "--restart",
                    "Start over; the runs of an earlier start are dropped.",
                ),
                copt(
                    "--run",
                    "K",
                    Comp::Free,
                    "Run design K of the finished study again and write its waveforms to \
                 STUDY.runK.raw.",
                ),
                copt(
                    "--tol-run",
                    "K",
                    Comp::Free,
                    "Run number K of the tolerance check again and write its waveforms to \
                 STUDY.tol.runK.raw.",
                ),
                flag(
                    "--json",
                    "Print the report as JSON (format fastspice-opt-1).",
                ),
                copt(
                    "--lib",
                    "DIR",
                    Comp::Dir,
                    "Search DIR for .lib and .include files.",
                )
                .multi(),
                flag(
                    "--no-ltspice-lib",
                    "Do not search the library folders of an installed LTspice.",
                ),
                flag("-h, --help", "Show this help."),
            ],
        },
        Section {
            title: "Several machines",
            opts: hosts::OPTS,
        },
    ],
    examples: &[
        ("opt buck.toml", "run the study of buck.toml"),
        (
            "opt buck.toml --max-designs 1000 --json",
            "search longer, JSON",
        ),
        (
            "opt buck.toml --run 212",
            "design 212 again, with waveforms",
        ),
    ],
    exit_codes: &[
        ("0", "all limits are met"),
        ("1", "no design gave a result"),
        ("2", "wrong study file, names or options: nothing ran"),
        ("3", "unsupported construct in the deck"),
        ("4", "I/O error"),
        (
            "7",
            "finished, a limit is missed by the best design or in its tolerance check",
        ),
        ("70", "internal error, or a repeated run differs"),
        ("130", "stopped by Ctrl-C; the same command goes on"),
    ],
    hidden: false,
    extends: None,
};

struct Args {
    study: PathBuf,
    max_designs: Option<usize>,
    jobs: Option<JobsSpec>,
    hosts: Vec<HostSpec>,
    ssh: Option<String>,
    seed: Option<u64>,
    restart: bool,
    run: Option<u64>,
    tol_run: Option<u64>,
    json: bool,
    libs: Vec<PathBuf>,
    ltspice_lib: bool,
}

fn parse(args: &[String]) -> Result<Option<Args>, String> {
    let mut a = Args {
        study: PathBuf::new(),
        max_designs: None,
        jobs: None,
        hosts: vec![],
        ssh: None,
        seed: None,
        restart: false,
        run: None,
        tol_run: None,
        json: false,
        libs: vec![],
        ltspice_lib: true,
    };
    let mut study = None;
    let mut it = args.iter();
    while let Some(x) = it.next() {
        // `--jobs=4` as `--jobs 4`
        let (name, inline) = match x.split_once('=') {
            Some((n, v)) if n.starts_with("--") => (n, Some(v.to_string())),
            _ => (x.as_str(), None),
        };
        let mut value = || {
            (inline.clone().or_else(|| it.next().cloned()))
                .ok_or_else(|| format!("{name} needs a value"))
        };
        fn whole(name: &str, v: &str, least: u64) -> Result<u64, String> {
            (v.parse().ok().filter(|n| *n >= least))
                .ok_or_else(|| format!("{name} {v}: need a whole number from {least} on"))
        }
        match name {
            "-h" | "--help" => return Ok(None),
            "--max-designs" => a.max_designs = Some(whole(name, &value()?, 1)? as usize),
            "-j" | "--jobs" => {
                let v = value()?;
                let n = JobsSpec::parse(&v, MAX_JOBS)
                    .ok_or_else(|| format!("{name} {v}: a number from 1 on, auto or max"))?;
                a.jobs = Some(n);
            }
            "--hosts" => a.hosts.extend(crate::dist::parse_hosts(&value()?)?),
            "--hosts-file" => {
                let f = value()?;
                let t = std::fs::read_to_string(&f).map_err(|e| format!("{name} {f}: {e}"))?;
                a.hosts.extend(crate::dist::parse_hosts(&t)?);
            }
            "--ssh-cmd" => a.ssh = Some(value()?),
            "--seed" => a.seed = Some(whole(name, &value()?, 0)?),
            "--run" => a.run = Some(whole(name, &value()?, 1)?),
            "--tol-run" => a.tol_run = Some(whole(name, &value()?, 0)?),
            "--lib" => a.libs.push(PathBuf::from(value()?)),
            "--restart" => a.restart = true,
            "--json" => a.json = true,
            "--no-ltspice-lib" => a.ltspice_lib = false,
            s if s.starts_with('-') => {
                return Err(crate::cli::unknown_option(s, HELP.flags()));
            }
            s if study.is_none() => study = Some(PathBuf::from(s)),
            s => return Err(format!("unexpected argument '{s}': give one study file")),
        }
    }
    if a.run.is_some() && a.tol_run.is_some() {
        return Err("give --run or --tol-run, not both".into());
    }
    if a.jobs.is_some() && !a.hosts.is_empty() {
        return Err("--hosts: --jobs is per host (jobs=N in the host entry)".into());
    }
    a.study = study.ok_or("no study file given")?;
    if a.study
        .extension()
        .is_none_or(|e| !e.eq_ignore_ascii_case("toml"))
    {
        return Err(format!(
            "{}: need a study file NAME.toml, not a deck; `fastspice help opt` shows how to \
             start",
            a.study.display()
        ));
    }
    Ok(Some(a))
}

/// `fastspice opt ARGS` (the arguments after `opt`).
pub fn main(args: &[String]) -> i32 {
    let a = match parse(args) {
        Ok(Some(a)) => a,
        Ok(None) => {
            print!("{}", HELP.render(crate::cli::help_width()));
            return 0;
        }
        Err(m) => {
            crate::cli::eprint(&usage_error("opt", &m));
            return exit::USAGE;
        }
    };
    let cancel = crate::interrupt::install();
    let (mut out, mut code) = (String::new(), exit::MET);
    let mut shown = false;
    let terminal = std::io::IsTerminal::is_terminal(&std::io::stderr());
    let mut progress = |s: &str| {
        if terminal {
            eprint!("\r\x1b[K{s}");
            shown = true;
        }
    };
    let r = run(&a, cancel, &mut progress, &mut out, &mut code);
    if shown {
        eprint!("\r\x1b[K");
    }
    print!("{out}");
    if let Err(e) = r {
        for l in e.message.lines() {
            eprintln!("fastspice opt: {l}");
        }
        return e.code;
    }
    code
}

fn run(
    a: &Args,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(&str),
    out: &mut String,
    code: &mut i32,
) -> Result<(), Error> {
    let mut file =
        StudyFile::read(&a.study).map_err(|e| Error::new(e.exit_code(), e.to_string()))?;
    if let Some(s) = a.seed {
        file.seed = s;
    }
    let mut fo = fs_front::FrontOptions {
        lib_dirs: a.libs.clone(),
        ..Default::default()
    };
    if a.ltspice_lib {
        fo = fo.with_ltspice_install();
    }
    let mut r = Request {
        file,
        path: Some(a.study.clone()),
        opts: Opts {
            lib_dirs: fo.lib_dirs,
            ..Opts::default()
        },
        jobs: crate::pool::profile(a.jobs.unwrap_or(JobsSpec::Auto)).workers,
        mem: Some(job::DEFAULT_JOBS_MEM),
        max_designs: a.max_designs,
        restart: a.restart,
        hosts: None,
    };
    if let Some(k) = a.run {
        *code = repeat(&r, k, out)?;
        return Ok(());
    }
    if let Some(k) = a.tol_run {
        *code = repeat_tolerance(&r, k, out)?;
        return Ok(());
    }
    if !a.hosts.is_empty() {
        let ssh = hosts::ssh_command(a.ssh.as_deref());
        let exe = std::env::current_exe().ok();
        let h = Hosts::open(a.hosts.clone(), ssh, exe, hosts::engine_args(&r.opts));
        r.hosts = Some(h.map_err(|m| Error::new(exit::USAGE, m))?);
    }
    let o = optimize(&r, cancel, progress)?;
    if a.json {
        out.push_str(&o.json());
        out.push('\n');
        for w in &o.warnings {
            eprintln!("fastspice opt: warning: {w}");
        }
    } else {
        out.push_str(&o.text());
    }
    *code = if cancel.load(Ordering::Relaxed) && o.stop.is_none() {
        exit::CANCELLED
    } else {
        o.exit_code()
    };
    Ok(())
}

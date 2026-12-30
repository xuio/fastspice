//! `fastspice level DECK`: the level of a parameter at which a `.meas` result crosses a limit
//! such as the RF level that shifts a voltage by 50 mV or the 1 dB compression point.
//!
//! All levels of the list run, then plain halving ([`Halving`], the search of `fastspice emc`)
//! between the first level that crosses and the good one before it. No level is chosen from the
//! size of a result, and none is interpolated: the answer is the first level that crosses and the
//! last one before it. Every `.step` point of the deck has a search of its own. The runs are those
//! of a [`Study`] and do not depend on each other, so the number of jobs changes nothing.

use std::fmt::Write as _;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};

use fs_analysis::json::{self, Obj};
use fs_front::vary::{Op, Override};
use fs_out::meas::eval::Num;

use crate::cli::{Comp, DECK_GLOB, Help, Pos, Section, flag, opt};
use crate::halving::{Halving, Near};
use crate::steppool;
use crate::study::{Goal, Part, RUN_WORKER_FLAG, RunResult, RunSpec, Status, Study, StudyOptions};
use crate::study_file::{exit, number_text};
use crate::tol::cmd::EngineParser;
use crate::tol::report::short;
use crate::tol::run::Failure;

pub static HELP: Help = Help {
    name: "level",
    summary: "Find the level at which a .meas result crosses a limit",
    usage: &["level DECK --param P --levels LIST --meas M --drop X [OPTIONS]"],
    about: "Runs the deck at every level of the list and then halves the range between the first \
            level at which the result crosses the limit and the level before it. The answer is \
            that level and the last one before it; both have run. Made for .hb with the level of \
            a source as the parameter (user guide 4.8); any analysis works.\n\n\
            The parameter is a .param of the deck (or an element such as V1) that no .step sweeps. \
            Every other .step point of the deck gets its own answer. The options of 'fastspice run' \
            for libraries, dialect, --mode, --option and --jobs are accepted too.",
    positionals: &[Pos {
        name: "deck",
        comp: Comp::Glob(DECK_GLOB),
        rest: false,
    }],
    sections: &[
        Section {
            title: "Search",
            opts: &[
                opt(
                    "--param",
                    "NAME",
                    Comp::Free,
                    "The parameter that is the level.",
                ),
                opt(
                    "--levels",
                    "LIST",
                    Comp::Free,
                    "Levels to run, in the order of the search: values and ranges FROM:TO:STEP \
                     with commas between them, such as -40:10:5 or 10m,100m,1. A falling list \
                     searches downwards.",
                ),
                opt("--meas", "NAME", Comp::Free, "The .meas of the deck."),
                opt(
                    "--above",
                    "X",
                    Comp::Free,
                    "Crossed when the result is X or more.",
                ),
                opt(
                    "--below",
                    "X",
                    Comp::Free,
                    "Crossed when the result is X or less.",
                ),
                opt(
                    "--drop",
                    "X",
                    Comp::Free,
                    "Crossed when the result is X or more below its value at the first level: \
                     --drop 1 on a gain in dB is the 1 dB compression point.",
                ),
                opt(
                    "--rise",
                    "X",
                    Comp::Free,
                    "The same, above the value at the first level.",
                ),
                opt(
                    "--change",
                    "X",
                    Comp::Free,
                    "The same, in either direction.",
                ),
                opt(
                    "--tol",
                    "T|P%",
                    Comp::Free,
                    "How close the two levels of the answer are: a difference, or percent of the \
                     level. Default: 1 % if all levels are above 0, else 1/1000 of the range of \
                     the list.",
                ),
                opt(
                    "--read",
                    "PART",
                    Comp::Values(&["db", "mag", "phase", "re", "im"]),
                    "What to read from a complex result (FIND V(out) AT=1Meg).",
                ),
            ],
        },
        Section {
            title: "Output",
            opts: &[
                flag("--json", "Print every level that ran, as JSON."),
                flag("-h, --help", "Show this help."),
            ],
        },
    ],
    examples: &[
        (
            "level amp.cir --param pin --levels -30:10:5 --meas gain --drop 1",
            "1 dB compression point",
        ),
        (
            "level rf.cir --param lvl --levels 10m,100m,1 --meas dc --change 50m",
            "the level that shifts a DC voltage by 50 mV",
        ),
    ],
    exit_codes: &[
        ("0", "a level was found for every .step point"),
        ("1", "the deck gives no result"),
        ("2", "usage error"),
        ("3", "unsupported construct or invalid deck"),
        ("4", "I/O error"),
        (
            "7",
            "finished, and a .step point has no such level in the list",
        ),
        ("70", "internal error"),
    ],
    hidden: false,
    extends: None,
};

/// What counts as crossed.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Limit {
    Above(f64),
    Below(f64),
    /// Against the value at the first level.
    Drop(f64),
    Rise(f64),
    Change(f64),
}

impl Limit {
    fn crossed(self, v: f64, first: f64) -> bool {
        match self {
            Limit::Above(x) => v >= x,
            Limit::Below(x) => v <= x,
            Limit::Drop(x) => first - v >= x,
            Limit::Rise(x) => v - first >= x,
            Limit::Change(x) => (v - first).abs() >= x,
        }
    }

    /// The change against the first level that it asks for.
    fn change(self) -> Option<f64> {
        match self {
            Limit::Above(_) | Limit::Below(_) => None,
            Limit::Drop(x) | Limit::Rise(x) | Limit::Change(x) => Some(x),
        }
    }

    /// `gain is 1 or more below its value at pin = -30`.
    fn text(self, meas: &str, first: &str) -> String {
        match self {
            Limit::Above(x) => format!("{meas} is {} or more", short(x)),
            Limit::Below(x) => format!("{meas} is {} or less", short(x)),
            Limit::Drop(x) => format!("{meas} is {} or more below its value at {first}", short(x)),
            Limit::Rise(x) => format!("{meas} is {} or more above its value at {first}", short(x)),
            Limit::Change(x) => format!("{meas} is {} or more off its value at {first}", short(x)),
        }
    }
}

#[derive(Debug)]
struct Args {
    deck: PathBuf,
    param: String,
    levels: Vec<f64>,
    meas: String,
    limit: Limit,
    near: Near,
    read: Option<Part>,
    json: bool,
    /// What this command does not know.
    engine: Vec<String>,
}

/// `-40:10:5` and values, in one direction.
fn levels(text: &str) -> Result<Vec<f64>, String> {
    const MOST: usize = 10_000;
    let number = |s: &str| number_text(s).ok_or_else(|| format!("--levels: '{s}' is no number"));
    let mut v: Vec<f64> = Vec::new();
    for item in text.split(',') {
        match item.split(':').collect::<Vec<_>>()[..] {
            [one] => v.push(number(one)?),
            [from, to, step] => {
                let (from, to, step) = (number(from)?, number(to)?, number(step)?.abs());
                let n = ((to - from).abs() / step + 1e-9).floor();
                if step == 0.0 || n > MOST as f64 {
                    return Err(format!("--levels {item}: the step is too small"));
                }
                let step = if to < from { -step } else { step };
                v.extend((0..=n as usize).map(|k| {
                    // -30 + 3 * 0.1 is written -29.7
                    let x = from + k as f64 * step;
                    format!("{x:.12e}").parse().unwrap_or(x)
                }));
                if v.last().is_none_or(|l| (l - to).abs() > 1e-9 * step.abs()) {
                    v.push(to);
                }
            }
            _ => {
                return Err(format!("--levels '{item}': write a value or FROM:TO:STEP"));
            }
        }
    }
    if v.len() < 2 {
        return Err("--levels: at least two levels are needed".into());
    }
    if v.len() > MOST {
        return Err("--levels: too many levels".into());
    }
    let up = v[1] > v[0];
    if v.windows(2).any(|w| w[0] == w[1] || (w[1] > w[0]) != up) {
        return Err("--levels: the levels must all rise or all fall".into());
    }
    Ok(v)
}

fn parse(args: &[String]) -> Result<Option<Args>, String> {
    let (mut deck, mut param, mut meas) = (None, None, None);
    let (mut list, mut limit, mut tol, mut read) = (None, None, None, None);
    let (mut json, mut engine) = (false, Vec::new());
    let mut it = args.iter();
    while let Some(s) = it.next() {
        let mut value = || {
            (it.next().cloned())
                .filter(|v| !v.is_empty())
                .ok_or_else(|| format!("{s} needs a value"))
        };
        match s.as_str() {
            "-h" | "--help" => return Ok(None),
            "--param" => param = Some(value()?),
            "--meas" => meas = Some(value()?),
            "--levels" => list = Some(levels(&value()?)?),
            "--tol" => tol = Some(value()?),
            "--json" => json = true,
            "--above" | "--below" | "--drop" | "--rise" | "--change" => {
                let v = value()?;
                let x = number_text(&v).ok_or_else(|| format!("{s} '{v}' is no number"))?;
                if limit.is_some() {
                    return Err("give one of --above, --below, --drop, --rise and --change".into());
                }
                let new = match s.as_str() {
                    "--above" => Limit::Above(x),
                    "--below" => Limit::Below(x),
                    "--drop" => Limit::Drop(x),
                    "--rise" => Limit::Rise(x),
                    _ => Limit::Change(x),
                };
                if new.change().is_some_and(|x| x <= 0.0) {
                    return Err(format!("{s} {v}: must be above 0"));
                }
                limit = Some(new);
            }
            "--read" => {
                read = Some(match value()?.as_str() {
                    "db" => Part::Db,
                    "mag" => Part::Mag,
                    "phase" => Part::Phase,
                    "re" => Part::Re,
                    "im" => Part::Im,
                    v => return Err(format!("--read {v}: need db, mag, phase, re or im")),
                });
            }
            s if deck.is_none() && !s.starts_with('-') && is_deck(s) => deck = Some(s.into()),
            s => engine.push(s.into()),
        }
    }
    let need = |what: &str| format!("give {what}");
    let levels: Vec<f64> = list.ok_or_else(|| need("the levels to run: --levels -40:10:5"))?;
    let span = (levels[levels.len() - 1] - levels[0]).abs();
    let positive = levels.iter().all(|l| *l > 0.0);
    let near = match tol {
        None if positive => Near::Ratio(1.01),
        None => Near::Gap(span / 1000.0),
        Some(t) => {
            let bad = || format!("--tol {t}: need a number above 0, or percent such as 1%");
            match t.strip_suffix('%') {
                Some(_) if !positive => {
                    return Err(format!("--tol {t}: percent needs levels above 0"));
                }
                Some(p) => {
                    Near::Ratio(1.0 + number_text(p).filter(|p| *p > 0.0).ok_or_else(bad)? / 100.0)
                }
                None => Near::Gap(number_text(&t).filter(|t| *t > 0.0).ok_or_else(bad)?),
            }
        }
    };
    Ok(Some(Args {
        deck: deck.ok_or_else(|| need("the deck"))?,
        param: param.ok_or_else(|| need("the parameter that is the level: --param NAME"))?,
        levels,
        meas: meas.ok_or_else(|| need("the result to look at: --meas NAME"))?,
        limit: limit
            .ok_or_else(|| need("the limit: --above, --below, --drop, --rise or --change"))?,
        near,
        read,
        json,
        engine,
    }))
}

/// The value of an engine option is no deck.
fn is_deck(s: &str) -> bool {
    (Path::new(s).extension()).is_some_and(|e| {
        ["cir", "net", "sp", "spi", "ckt", "asc"]
            .iter()
            .any(|x| e.eq_ignore_ascii_case(x))
    })
}

/// One level that ran.
#[derive(Clone, Debug)]
struct Row {
    level: f64,
    /// The result, or why there is none.
    value: Result<f64, String>,
    warnings: Vec<String>,
}

/// What the search of a `.step` point ended with; indices into [`Search::rows`].
#[derive(Clone, Copy, Debug, PartialEq)]
enum End {
    /// The first level that crosses and the last one before it.
    Found { good: usize, bad: usize },
    /// The first level of the list crosses already.
    AtFirst,
    /// No level of the list crosses.
    Never,
    /// Without a result where one is needed: at the first level, or at all before the crossing.
    NoResult,
}

/// The search at one `.step` point of the deck.
#[derive(Clone, Debug)]
struct Search {
    step: Vec<(String, f64)>,
    /// First the list, then the halvings as they ran.
    rows: Vec<Row>,
    list: usize,
    end: End,
    notes: Vec<String>,
}

/// Digits of the levels between those of the list.
const DIGITS: usize = 6;
/// Largest part of the wanted change that the result may move between the first two levels.
const SMALL: f64 = 0.25;

impl Search {
    /// The value at the first level.
    fn first(&self) -> Option<f64> {
        self.rows.first()?.value.as_ref().ok().copied()
    }

    fn crossed(&self, limit: Limit, k: usize) -> Option<bool> {
        let first = match limit.change() {
            Some(_) => self.first()?,
            None => 0.0,
        };
        let v = self.rows[k].value.as_ref().ok()?;
        Some(limit.crossed(*v, first))
    }

    /// Looks at the list; the halving that follows.
    fn after_list(&mut self, limit: Limit, near: Near, name: &str) -> Option<Halving> {
        self.list = self.rows.len();
        let state: Vec<Option<bool>> = (0..self.list).map(|k| self.crossed(limit, k)).collect();
        let at = |k: usize| format!("{name} = {}", short(self.rows[k].level));
        let mut notes = Vec::new();
        let bad = state.iter().position(|s| *s == Some(true));
        let good = (state[..bad.unwrap_or(0)].iter()).rposition(|s| *s == Some(false));
        self.end = match (bad, good) {
            _ if limit.change().is_some() && self.first().is_none() => End::NoResult,
            (Some(0), _) => End::AtFirst,
            (Some(bad), Some(good)) => End::Found { good, bad },
            (Some(_), None) => End::NoResult,
            (None, _) if state.iter().all(Option::is_none) => End::NoResult,
            (None, _) => End::Never,
        };
        // the change counts from the first level: it has to be a small one
        if let (Some(want), Some(a), Some(Ok(b))) = (
            limit.change(),
            self.first(),
            self.rows.get(1).map(|r| &r.value),
        ) && (b - a).abs() > SMALL * want
        {
            notes.push(format!(
                "WARNING: the result moves by {} between the first two levels, so its value at {} may \
                 not be that of a small signal: add a level further out, or one between the two",
                short(b - a),
                at(0)
            ));
        }
        for (k, r) in self.rows.iter().enumerate() {
            if let Err(why) = &r.value {
                notes.push(format!("WARNING: no result at {}: {why}", at(k)));
            }
        }
        if let End::Found { bad, .. } = self.end
            && let Some(k) = (bad..self.list).find(|k| state[*k] == Some(false))
        {
            notes.push(format!(
                "NOTICE: the result comes back over the limit at {}; the answer is the first crossing",
                at(k)
            ));
        }
        self.notes.extend(notes);
        match self.end {
            End::Found { good, bad } => Some(Halving::new(
                self.rows[good].level,
                self.rows[bad].level,
                near,
                DIGITS,
            )),
            _ => None,
        }
    }

    /// Takes the result of a halving, the last row.
    fn take(&mut self, h: &mut Halving, limit: Limit, name: &str) {
        let k = self.rows.len() - 1;
        let state = self.crossed(limit, k);
        h.take(self.rows[k].level, state);
        if let End::Found { good, bad } = &mut self.end {
            match state {
                Some(true) => *bad = k,
                Some(false) => *good = k,
                None => self.notes.push(format!(
                    "WARNING: the search ended early at {name} = {}: {}",
                    short(self.rows[k].level),
                    self.rows[k].value.as_ref().err().map_or("", String::as_str)
                )),
            }
        }
    }

    /// `f=1000 temp=27`, empty without `.step`.
    fn label(&self) -> String {
        let one = |(n, v): &(String, f64)| format!("{n}={}", short(*v));
        self.step.iter().map(one).collect::<Vec<_>>().join(" ")
    }
}

/// The result `name` of a run.
fn read(r: &RunResult, name: &str, part: Option<Part>) -> Result<f64, String> {
    if r.status != Status::Ok {
        return Err(r.reason.clone());
    }
    let v = (r.points.first())
        .and_then(|p| p.values.iter().find(|v| v.0.eq_ignore_ascii_case(name)))
        .ok_or("no value")?;
    let v = match (v.1.as_ref().map_err(Clone::clone)?, part) {
        (Num::R(x), _) => *x,
        (z, Some(p)) => p.of(*z),
        // the line at 0 Hz
        (Num::C(z), None) if z.im == 0.0 => z.re,
        (Num::C(_), None) => {
            return Err(format!(
                "{name} is complex: say what to read, such as --read mag"
            ));
        }
    };
    if v.is_nan() {
        return Err("it has no value (NaN)".into());
    }
    Ok(v)
}

/// A run: the `.step` values it names, and its row.
type Ran = (Vec<(String, f64)>, Row);

/// The searches of all `.step` points.
fn search(study: &Study, a: &Args) -> Result<Vec<Search>, Failure> {
    let points = study.points();
    let part = a.read.map(|p| study.part_to_read(&a.meas, p));
    let mut index = 0;
    // the runs `(point, level)`; their rows, in this order
    let mut run = |want: &[(usize, f64)]| -> Result<Vec<Ran>, Failure> {
        let specs: Vec<RunSpec> = (want.iter())
            .map(|&(point, level)| {
                index += 1;
                RunSpec {
                    index,
                    overrides: vec![Override {
                        target: a.param.clone(),
                        op: Op::Set(level),
                    }],
                    point: (points > 1).then_some(point),
                }
            })
            .collect();
        let mut rows = Vec::with_capacity(want.len());
        let mut broken = None;
        study.run_batch(&specs, None, |r| {
            if r.status == Status::Internal {
                broken = Some(Failure::new(exit::INTERNAL, &r.reason));
                return ControlFlow::Break(());
            }
            let step = (r.points.first()).map_or(Vec::new(), |p| p.step.clone());
            let warnings = (r.notices.iter())
                .filter(|n| n.starts_with("WARNING: "))
                .cloned()
                .collect();
            rows.push((
                step,
                Row {
                    level: want[rows.len()].1,
                    value: read(&r, &a.meas, part),
                    warnings,
                },
            ));
            ControlFlow::Continue(())
        })?;
        broken.map_or(Ok(rows), Err)
    };
    let all: Vec<(usize, f64)> = (0..points)
        .flat_map(|p| a.levels.iter().map(move |l| (p, *l)))
        .collect();
    let mut rows = run(&all)?.into_iter();
    let mut out: Vec<Search> = Vec::with_capacity(points);
    let mut open: Vec<(usize, Halving)> = Vec::new();
    for p in 0..points {
        let (steps, rows): (Vec<_>, Vec<Row>) = rows.by_ref().take(a.levels.len()).unzip();
        let mut s = Search {
            // a run that failed does not tell it
            step: (steps.into_iter())
                .find(|s| !s.is_empty())
                .unwrap_or_default(),
            rows,
            list: 0,
            end: End::Never,
            notes: Vec::new(),
        };
        if let Some(h) = s.after_list(a.limit, a.near, &a.param) {
            open.push((p, h));
        }
        out.push(s);
    }
    // one level of every search per round
    loop {
        let mut next = Vec::new();
        open.retain_mut(|(p, h)| match h.next_level() {
            Some(l) => {
                next.push((*p, l));
                true
            }
            None => {
                if let (End::Found { .. }, false) = (out[*p].end, h.done()) {
                    let gap = (h.good - h.bad).abs();
                    out[*p].notes.push(format!(
                        "NOTICE: the two levels are {} apart, more than asked for",
                        short(gap)
                    ));
                }
                false
            }
        });
        if next.is_empty() {
            return Ok(out);
        }
        for ((_, row), (p, h)) in run(&next)?.into_iter().zip(&mut open) {
            out[*p].rows.push(row);
            out[*p].take(h, a.limit, &a.param);
        }
    }
}

fn value_text(v: &Result<f64, String>) -> String {
    v.as_ref().map_or("no result".into(), |v| level_text(*v))
}

/// Six digits: neighbouring levels must not look alike.
fn level_text(v: f64) -> String {
    fs_out::fmt::g6(v)
}

/// The report.
fn text(a: &Args, all: &[Search]) -> String {
    let mut o = String::new();
    let name = &a.param;
    let first = format!("{name} = {}", level_text(a.levels[0]));
    let _ = writeln!(
        o,
        "{}: the first {name} at which {}",
        a.deck.display(),
        a.limit.text(&a.meas, &first)
    );
    for s in all {
        let label = s.label();
        let _ = writeln!(o);
        if !label.is_empty() {
            let _ = writeln!(o, ".step {label}");
        }
        // the levels in the order of the list
        let mut order: Vec<usize> = (0..s.rows.len()).collect();
        let up = a.levels[1] > a.levels[0];
        order.sort_by(|&x, &y| {
            let by = s.rows[x].level.total_cmp(&s.rows[y].level);
            if up { by } else { by.reverse() }
        });
        let _ = writeln!(o, "{name:>14} {:>14}", a.meas);
        for k in order {
            let r = &s.rows[k];
            let mark = match (s.crossed(a.limit, k), r.warnings.is_empty()) {
                (Some(true), true) => "  crossed",
                (Some(true), false) => "  crossed, with a WARNING",
                (_, false) => "  with a WARNING",
                _ => "",
            };
            let v = value_text(&r.value);
            let _ = writeln!(o, "{:>14} {v:>14}{mark}", level_text(r.level));
        }
        let at = |k: usize| {
            format!(
                "{name} = {} ({} {})",
                level_text(s.rows[k].level),
                a.meas,
                value_text(&s.rows[k].value)
            )
        };
        let last = s.list - 1;
        let _ = match s.end {
            End::Found { good, bad } => writeln!(
                o,
                "Result: {}; the last level before it: {}",
                at(bad),
                at(good)
            ),
            End::AtFirst => writeln!(
                o,
                "No result: the first level crosses the limit already: {}. Begin the list further out.",
                at(0)
            ),
            End::Never => writeln!(
                o,
                "No result: no level of the list crosses the limit; the last one: {}",
                at(last)
            ),
            End::NoResult => writeln!(
                o,
                "No result: the levels before a crossing have no value to compare with"
            ),
        };
        for n in &s.notes {
            let _ = writeln!(o, "{n}");
        }
        // the warnings of the runs that make the answer; the others are counted
        let own: Vec<usize> = match s.end {
            End::Found { good, bad } if a.limit.change().is_some() && good != 0 => {
                vec![0, good, bad]
            }
            End::Found { good, bad } => vec![good, bad],
            _ => vec![],
        };
        for &k in &own {
            for w in &s.rows[k].warnings {
                let _ = writeln!(o, "{w} (at {name} = {})", level_text(s.rows[k].level));
            }
        }
        let others = (0..s.rows.len())
            .filter(|k| !own.contains(k) && !s.rows[*k].warnings.is_empty())
            .count();
        if others > 0 {
            let _ = writeln!(
                o,
                "NOTICE: {others} other level{} a WARNING (--json has the texts)",
                if others == 1 { " has" } else { "s have" }
            );
        }
    }
    o
}

fn json(a: &Args, all: &[Search]) -> String {
    let one = |s: &Search| {
        let (result, good, bad) = match s.end {
            End::Found { good, bad } => ("found", Some(good), Some(bad)),
            End::AtFirst => ("at_first", None, None),
            End::Never => ("never", None, None),
            End::NoResult => ("no_result", None, None),
        };
        let level = |k: Option<usize>| k.map(|k| s.rows[k].level);
        let value = |k: Option<usize>| k.and_then(|k| s.rows[k].value.clone().ok());
        let step = (s.step.iter()).fold(Obj::new(), |o, (n, v)| o.num(n, *v));
        let runs = s.rows.iter().enumerate().map(|(k, r)| {
            let texts = json::arr(r.warnings.iter().map(|w| json::str(w)));
            Obj::new()
                .num("level", r.level)
                .opt("value", r.value.clone().ok())
                .opt_str("error", r.value.as_ref().err().map(String::as_str))
                .raw(
                    "crossed",
                    match s.crossed(a.limit, k) {
                        Some(b) => b.to_string(),
                        None => "null".into(),
                    },
                )
                .raw("warnings", texts)
                .finish()
        });
        Obj::new()
            .raw("step", step.finish())
            .str("result", result)
            .opt("level", level(bad))
            .opt("value", value(bad))
            .opt("before", level(good))
            .opt("before_value", value(good))
            .raw("notes", json::arr(s.notes.iter().map(|n| json::str(n))))
            .raw("runs", json::arr(runs))
            .finish()
    };
    let (kind, limit) = match a.limit {
        Limit::Above(x) => ("above", x),
        Limit::Below(x) => ("below", x),
        Limit::Drop(x) => ("drop", x),
        Limit::Rise(x) => ("rise", x),
        Limit::Change(x) => ("change", x),
    };
    Obj::new()
        .str("deck", &a.deck.display().to_string())
        .str("param", &a.param)
        .str("meas", &a.meas)
        .str("limit", kind)
        .num("limit_value", limit)
        .raw("points", json::arr(all.iter().map(one)))
        .finish()
}

/// The command. `engine` reads the options this command does not know; `exe`: the program to
/// start as a worker process, `None`: runs on threads.
pub fn main(
    args: &[String],
    engine: EngineParser<'_>,
    exe: Option<PathBuf>,
    out: &mut String,
    err: &mut String,
) -> i32 {
    let a = match parse(args) {
        Ok(Some(a)) => a,
        Ok(None) => {
            out.push_str(&HELP.render(crate::cli::help_width()));
            return 0;
        }
        Err(m) => {
            err.push_str(&crate::cli::usage_error("level", &m));
            return exit::USAGE;
        }
    };
    match work(&a, engine, exe, out) {
        Ok(code) => code,
        Err(f) => {
            let _ = writeln!(err, "fastspice level: {}", f.message);
            f.code
        }
    }
}

fn work(
    a: &Args,
    engine: EngineParser<'_>,
    exe: Option<PathBuf>,
    out: &mut String,
) -> Result<i32, Failure> {
    let e = engine(&a.engine, &a.deck)?;
    let mut so = StudyOptions::new(e.opts);
    so.jobs = e.jobs.max(1);
    so.mem = Some(e.mem);
    // the name is checked before anything runs
    so.goals = vec![Goal {
        name: a.meas.clone(),
        ..Goal::default()
    }];
    let procs = exe.filter(|_| e.jobs > 1).map(|exe| {
        Box::new(steppool::Local {
            exe,
            args: e.pass.clone(),
            flag: RUN_WORKER_FLAG,
            deck: a.deck.clone(),
        }) as Box<dyn steppool::Transport + Send>
    });
    let study = Study::open(&a.deck, so, procs)?;
    let c = study.catalog();
    if c.swept
        .iter()
        .any(|s| s.to_string().eq_ignore_ascii_case(&a.param))
    {
        return Err(Failure::new(
            exit::USAGE,
            format!(
                "{} is swept by the deck: make it a plain .param {}=..., its levels come from \
                 --levels",
                a.param, a.param
            ),
        ));
    }
    let all = search(&study, a).map_err(|f| match f {
        f if f.code == exit::USAGE => Failure::new(f.code, format!("--param: {}", f.message)),
        f => f,
    })?;
    if a.json {
        let _ = writeln!(out, "{}", json(a, &all));
    } else {
        out.push_str(&text(a, &all));
    }
    let nothing = |s: &Search| s.rows.iter().all(|r| r.value.is_err());
    Ok(if all.iter().all(nothing) {
        exit::NO_RESULT
    } else if all.iter().all(|s| matches!(s.end, End::Found { .. })) {
        exit::MET
    } else {
        exit::MISSED
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(s: &str) -> Vec<String> {
        s.split_whitespace().map(String::from).collect()
    }

    const ALL: &str = "a.cir --param p --levels -30:0:10 --meas g --drop 1";

    #[test]
    fn options() {
        let a = parse(&args(&format!("{ALL} --read re --json -j 4")))
            .unwrap()
            .unwrap();
        assert_eq!(a.levels, [-30.0, -20.0, -10.0, 0.0]);
        assert_eq!((a.limit, a.near), (Limit::Drop(1.0), Near::Gap(0.03)));
        assert_eq!((a.read, a.json), (Some(Part::Re), true));
        assert_eq!(a.engine, args("-j 4"));
        let near = |s: &str| {
            let t = format!("a.cir --param p --levels 10m,1 --meas g --above 1 {s}");
            parse(&args(&t)).unwrap().unwrap().near
        };
        assert_eq!(near(""), Near::Ratio(1.01));
        assert_eq!(near("--tol 5%"), Near::Ratio(1.05));
        assert_eq!(near("--tol 2m"), Near::Gap(0.002));
        for (bad, why) in [
            ("a.cir", "--levels"),
            ("a.cir --levels 1,2", "--param"),
            ("a.cir --levels 1,2 --param p", "--meas"),
            ("a.cir --levels 1,2 --param p --meas m", "the limit"),
            ("--levels 1,2 --param p --meas m --above 1", "the deck"),
            ("a.cir --levels 1", "at least two"),
            ("a.cir --levels 1,2,2", "all rise or all fall"),
            ("a.cir --levels 1,x", "no number"),
            ("a.cir --levels 1:2", "FROM:TO:STEP"),
            ("a.cir --levels 1:2:0", "too small"),
            ("a.cir --above 1 --below 2", "give one of"),
            ("a.cir --drop 0", "above 0"),
            ("a.cir --read x", "need db"),
        ] {
            let e = parse(&args(bad)).unwrap_err();
            assert!(e.contains(why), "{bad}: {e}");
        }
        assert!(parse(&args(&format!("{ALL} --tol 1%"))).is_err());
        assert!(parse(&args("--help")).unwrap().is_none());
    }

    #[test]
    fn lists() {
        assert_eq!(levels("0:0.3:0.1").unwrap(), [0.0, 0.1, 0.2, 0.3]);
        assert_eq!(levels("5:0:2").unwrap(), [5.0, 3.0, 1.0, 0.0]);
        assert_eq!(levels("1m,10m,1:3:1").unwrap(), [1e-3, 1e-2, 1.0, 2.0, 3.0]);
    }

    /// Every flag of the help is one of this command.
    #[test]
    fn every_listed_flag_is_accepted() {
        for f in HELP.flags() {
            let v = match f {
                "-h" | "--help" | "--json" => "",
                "--read" => " db",
                "--levels" => " 1,2",
                _ => " 3",
            };
            let base = "a.cir --param p --levels 1,2 --meas g";
            let limit = match f {
                "--above" | "--below" | "--drop" | "--rise" | "--change" => "",
                _ => " --above 1",
            };
            let p = parse(&args(&format!("{base}{limit} {f}{v}"))).unwrap();
            assert!(p.is_none_or(|p| p.engine.is_empty()), "{f}");
        }
    }
}

//! The result of a plan: one structure for the text, the JSON (`fastspice-emc-1`) and the HTML
//! page ([`super::html`]).
//!
//! Words: PASS, FAIL, INCOMPLETE (a run that was needed gave no result), ESTIMATE (never PASS or
//! FAIL), NOT RUN. An estimate and an incomplete test never count as passed.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use fs_analysis::json::{self, Obj};
use fs_libm::log10;

use super::judge::{self, Judged};
use super::measured::Compared;
use super::preset::LeftOut;
use super::run::{Broken, CLOSE, Check, Done, Prepared, Run, groups, pass_value, value};
use super::tests::{Group, OwnReader, Reader, Verdict};
use super::tone::Way;
use crate::study::Status;
use crate::study_file::exit;
use crate::study_journal::Entry;
use crate::tol::report::short;
use crate::tune::Tune;

/// From good to bad.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Word {
    NotRun,
    Estimate,
    Pass,
    Incomplete,
    Fail,
}

impl Word {
    pub fn name(self) -> &'static str {
        match self {
            Word::NotRun => "NOT RUN",
            Word::Estimate => "ESTIMATE",
            Word::Pass => "PASS",
            Word::Incomplete => "INCOMPLETE",
            Word::Fail => "FAIL",
        }
    }
}

/// How the margin is known.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    /// Within the 5 % of the search.
    Equal,
    /// Nothing failed: at least this.
    AtLeast,
    /// It fails at this level, and the good one below is further away: this or worse.
    AtMost,
}

impl Side {
    pub fn text(self) -> &'static str {
        match self {
            Side::Equal => "",
            Side::AtLeast => ">= ",
            Side::AtMost => "<= ",
        }
    }
    fn json(self) -> &'static str {
        match self {
            Side::Equal => "=",
            Side::AtLeast => ">=",
            Side::AtMost => "<=",
        }
    }
}

/// One criterion of a test (immunity), or one reading (emission, estimate).
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub criterion: String,
    pub word: Word,
    pub reason: String,
    pub passes_to: Option<f64>,
    pub fails_from: Option<f64>,
    /// No good level above a bad one.
    pub monotonic: bool,
    /// What was compared in the run that decides.
    pub what: String,
    pub reading: Option<f64>,
    pub limit: Option<f64>,
    pub unit: String,
    pub margin_db: Option<f64>,
    pub side: Side,
    /// (what, value): the case that decides.
    pub at: Vec<(String, String)>,
    pub run: Option<u64>,
    /// What could still turn a pass, much later; empty: nothing.
    pub later: String,
    /// A peak near its limit was looked at again.
    pub finer: Option<super::finer::Note>,
}

impl Row {
    pub fn new(criterion: &str) -> Row {
        Row {
            criterion: criterion.into(),
            word: Word::NotRun,
            reason: String::new(),
            passes_to: None,
            fails_from: None,
            monotonic: true,
            what: String::new(),
            reading: None,
            limit: None,
            unit: String::new(),
            margin_db: None,
            side: Side::Equal,
            at: Vec::new(),
            run: None,
            later: String::new(),
            finer: None,
        }
    }

    /// A reading against its limit, both in dB: `margin = limit - reading`.
    pub fn in_db(criterion: &str, reading: f64, limit: f64, unit: &str) -> Row {
        let margin = limit - reading;
        Row {
            // a reading that is no number is no pass
            word: match margin.partial_cmp(&0.0) {
                None => Word::Incomplete,
                Some(std::cmp::Ordering::Less) => Word::Fail,
                Some(_) => Word::Pass,
            },
            reading: Some(reading),
            limit: Some(limit),
            unit: unit.into(),
            margin_db: Some(margin),
            ..Row::new(criterion)
        }
    }
}

/// What a part at the port had to take.
#[derive(Clone, Debug, PartialEq)]
pub struct Stress {
    pub part: String,
    /// A.
    pub peak: f64,
    /// J.
    pub energy: Option<f64>,
    pub run: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TestReport {
    pub test: String,
    pub kind: String,
    pub port: String,
    pub variant: Option<String>,
    pub group: Option<Group>,
    pub verdict: Option<Verdict>,
    pub standard: String,
    pub unit: String,
    pub needed: Option<f64>,
    pub word: Word,
    pub reason: String,
    /// NOT RUN because the user left it out.
    pub chosen: bool,
    pub rows: Vec<Row>,
    /// The row that decides.
    pub worst: Option<usize>,
    pub stress: Vec<Stress>,
    pub notes: Vec<String>,
    pub runs: Vec<u64>,
    /// For emission with a variant: what it changes.
    pub changes: Changes,
}

/// The highest reading of a range with a variant and without it.
#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    /// Quasi-peak or average.
    pub what: &'static str,
    /// Hz.
    pub from: f64,
    pub to: f64,
    pub unit: &'static str,
    /// (Hz, dB), the board as it is.
    pub base: (f64, f64),
    /// (Hz, dB), with the variant.
    pub with: (f64, f64),
    /// The smaller of the two margins, dB.
    pub margin: f64,
    /// What the time steps and what is not settled may do to the difference, dB.
    pub within: f64,
}

impl Change {
    /// Variant minus base in dB.
    pub fn db(&self) -> f64 {
        self.with.1 - self.base.1
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Changes {
    pub list: Vec<Change>,
    /// Ranges that the two runs do not cover alike.
    pub left: usize,
}

/// A range counts for the table when one of its two readings is this close to its limit (dB).
pub const NEAR: f64 = 20.0;

impl TestReport {
    pub fn is_emission(&self) -> bool {
        self.group == Some(Group::Emission)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Report {
    pub plan: String,
    pub deck: String,
    pub tests: Vec<TestReport>,
    pub broken: Option<Broken>,
    /// What a preset asks for and the plan does not do.
    pub left_out: Vec<LeftOut>,
    pub not_covered: Vec<String>,
    pub notices: Vec<String>,
    /// What could be looked at next; says nothing about the result.
    pub hints: Vec<String>,
    pub total: usize,
    pub taken: usize,
    /// With `--tune`: how far it went.
    pub tune: Option<Tune>,
    /// Measurements of the laboratory; no verdict comes from them.
    pub measured: Vec<Compared>,
}

fn quiet(b: &Broken) -> &'static str {
    match b.fails {
        true => "the board fails without a disturbance",
        false => "a run without a disturbance gives no result",
    }
}

/// `v` with its unit; `0` has no prefix.
pub fn eng(v: f64, unit: &str) -> String {
    match v {
        0.0 => format!("0 {unit}").trim_end().into(),
        // a level stays as it is written in a standard
        v if v.abs() >= 1.0 && v.abs() < 1e5 => format!("{} {unit}", short(v)).trim_end().into(),
        v => {
            let s = fs_emi::analyze::eng_fmt(v, unit);
            // nothing worth a digit has no sign
            s.strip_prefix("-0 ")
                .map_or(s.trim_end().into(), |r| format!("0 {r}"))
        }
    }
}

/// `v` dB with a sign.
pub fn db(v: f64) -> String {
    // no "-0.0"
    let r = (v * 10.0).round() / 10.0 + 0.0;
    format!("{r:+.1} dB")
}

/// Between the run and the reason in a row without a result.
const NOTHING: &str = " gives no result: ";

type Judging<'a> = (&'a Run, &'a Entry, Result<Judged, String>);

/// The case of a run in words.
type At<'a> = &'a dyn Fn(&Run) -> Vec<(String, String)>;

/// Up to which level every case is known to be good. A search runs the cases that fail at its
/// lowest failing level only, and with `find = "each"` those of another criterion: a level at which
/// a case did not run says nothing about it, unless it is good at a higher one.
fn proven(runs: &[Judging<'_>]) -> f64 {
    let bits = |v: f64| v.to_bits();
    let mut cases: BTreeMap<_, (f64, Vec<f64>)> = BTreeMap::new();
    for (r, _, j) in runs.iter().filter(|r| r.0.level > 0.0) {
        let c = (
            r.unit,
            r.phase,
            r.turn,
            r.condition,
            bits(r.sign),
            r.freq.map(bits),
        );
        let c = cases.entry(c).or_insert((f64::INFINITY, Vec::new()));
        match j {
            Ok(j) if j.ok => c.1.push(r.level),
            Ok(_) => c.0 = fs_spec::fmin(c.0, r.level),
            Err(_) => {}
        }
    }
    let good = |(bad, ok): &(f64, Vec<f64>)| {
        (ok.iter().copied())
            .filter(|l| l < bad)
            .fold(0.0, fs_spec::fmax)
    };
    cases.values().map(good).fold(f64::INFINITY, fs_spec::fmin)
}

/// The row of one criterion from all its runs.
fn criterion(at: At<'_>, name: &str, runs: &[Judging<'_>], needed: f64) -> Row {
    let mut row = Row::new(name);
    let share = |j: &Judged| match j.limit > 0.0 {
        true => j.value / j.limit,
        false => j.value,
    };
    let worst = |level: f64, ok: bool| {
        (runs.iter())
            .filter(|r| r.0.level == level)
            .filter_map(|r| Some((r, r.2.as_ref().ok()?)))
            .filter(|(_, j)| j.ok == ok)
            // the first of equal ones
            .reduce(|a, b| if share(b.1) > share(a.1) { b } else { a })
    };
    let bad = |r: &&Judging<'_>| r.2.as_ref().is_ok_and(|j| !j.ok);
    let fails = (runs.iter().filter(bad))
        .map(|r| r.0.level)
        .min_by(f64::total_cmp);
    let good =
        |l: f64| (runs.iter().filter(|r| r.0.level == l)).all(|r| r.2.as_ref().is_ok_and(|j| j.ok));
    let top = proven(runs);
    let below = |l: f64| l > 0.0 && l <= top && fails.is_none_or(|f| l < f);
    row.passes_to = (runs.iter().map(|r| r.0.level))
        .filter(|&l| below(l) && good(l))
        .max_by(f64::total_cmp);
    row.fails_from = fails;
    let same = |a: &Run, b: &Run| {
        (a.unit, a.phase, a.turn, a.condition) == (b.unit, b.phase, b.turn, b.condition)
            && a.sign == b.sign
            && a.freq == b.freq
    };
    row.monotonic = !runs.iter().filter(bad).any(|b| {
        (runs.iter())
            .any(|g| g.2.as_ref().is_ok_and(|j| j.ok) && g.0.level > b.0.level && same(g.0, b.0))
    });
    let ratio = |l: f64| 20.0 * log10(l / needed);
    let shown = match fails {
        Some(f) => {
            row.word = if f <= needed { Word::Fail } else { Word::Pass };
            if f > 0.0 {
                row.margin_db = Some(ratio(f));
                row.side = match row.passes_to {
                    Some(g) if f <= g * CLOSE => Side::Equal,
                    _ => Side::AtMost,
                };
            } else {
                row.reason = "fails without a disturbance".into();
            }
            worst(f, false)
        }
        None => {
            row.word = Word::Pass;
            if let Some(g) = row.passes_to {
                row.margin_db = Some(ratio(g));
                row.side = Side::AtLeast;
            }
            row.passes_to.and_then(|g| worst(g, true))
        }
    };
    // a missing result up to the needed level leaves the question open
    let open = (runs.iter())
        .filter(|r| r.0.level <= needed)
        .find_map(|r| Some((r.1.run, r.2.as_ref().err()?)));
    if row.word == Word::Pass
        && let Some((n, m)) = open
    {
        row.word = Word::Incomplete;
        row.reason = format!("run {n} gives no result: {m}");
        row.margin_db = None;
    }
    if row.word == Word::Pass && row.passes_to.is_none_or(|g| g < needed) {
        row.word = Word::Incomplete;
        row.reason = "the needed level did not run".into();
        row.margin_db = None;
    }
    // a level without a result is not a good one: the board may fail below what was found
    let unknown = fails.and_then(|f| {
        let lo = row.passes_to.unwrap_or(0.0);
        (runs.iter())
            .filter(|r| r.0.level > lo && r.0.level <= f)
            .find_map(|r| Some((r.0.level, r.1.run, r.2.as_ref().err()?)))
    });
    if row.reason.is_empty()
        && let Some((l, n, m)) = unknown
    {
        row.reason = format!(
            "run {n} (level {}) gives no result: {m}; the lowest failing level may be lower",
            short(l)
        );
    }
    if let Some((r, j)) = shown {
        row.what = j.what.into();
        row.reading = Some(j.value);
        row.limit = Some(j.limit);
        row.unit = j.unit.into();
        row.run = Some(r.1.run);
        row.at = at(r.0);
        if let Some(t) = j.at {
            row.at.push(("time".into(), eng(t, "s")));
        }
    }
    // of all runs that the pass rests on the one with most to go
    let later: Vec<_> = (runs.iter())
        .filter(|r| row.word == Word::Pass && row.passes_to.is_some_and(|g| r.0.level <= g))
        .filter_map(|r| Some((r.1.run, r.2.as_ref().ok()?.later.as_ref()?)))
        .collect();
    let most = (later.iter()).reduce(|a, b| if b.1.go > a.1.go { b } else { a });
    if let Some((n, l)) = most {
        let more = match later.len() {
            1 => String::new(),
            k => format!(" and {} more", k - 1),
        };
        row.later = format!("run {n}{more}: {}", l.text);
    }
    row
}

/// What the row of a sampled signal says besides its error.
fn sampled(
    p: &Prepared,
    d: &Done,
    pass: &super::judge::Pass,
    row: &Row,
) -> Option<(String, String)> {
    pass.sample?;
    let (run, _) = d.results.number_of(row.run?)?;
    let u = &p.units[run.unit];
    let Reader::Tone(tone) = &u.setup.reader else {
        return None;
    };
    let own = d
        .results
        .entry(&run.reference())
        .and_then(|e| pass_value(e, pass, "alias"));
    let clock = tone.clock.filter(|_| u.way == Some(Way::Steady));
    let off = (row.reading?, row.limit?);
    let text = super::sample::text(pass, run.freq?, clock, off, own.unwrap_or(0.0))?;
    Some(("sample".into(), text))
}

/// The row that decides among those `of` takes; the first of equal ones.
fn worst(rows: &[Row], of: impl Fn(&Row) -> bool) -> Option<usize> {
    (0..rows.len()).filter(|i| of(&rows[*i])).reduce(|a, b| {
        let (x, y) = (&rows[a], &rows[b]);
        let m = |r: &Row| r.margin_db.unwrap_or(f64::NEG_INFINITY);
        match y.word.cmp(&x.word).then(m(x).total_cmp(&m(y))) {
            std::cmp::Ordering::Greater => b,
            _ => a,
        }
    })
}

impl Report {
    pub fn new(p: &Prepared, d: &Done) -> Report {
        let mut tests: Vec<TestReport> = Vec::new();
        let mut warnings = Vec::new();
        let ended = d.tune.as_ref().is_some_and(|t| t.fail.is_some());
        for g in groups(p) {
            let u = &p.units[g[0]];
            if d.tune.is_some() && u.variant.is_some() {
                continue;
            }
            let (t, port) = (&p.plan.tests[u.test], &p.plan.ports[u.port]);
            let runs: Vec<(&Run, &Entry)> = d.results.of(&g);
            let mut r = TestReport {
                test: t.name.clone(),
                kind: t.kind.clone(),
                port: port.name.clone(),
                variant: u.variant.map(|v| p.plan.variants[v].name.clone()),
                group: Some(u.info.group),
                verdict: Some(u.info.verdict),
                standard: u.info.standard.into(),
                unit: u.info.unit.into(),
                needed: u.needed,
                word: Word::NotRun,
                reason: String::new(),
                chosen: false,
                rows: Vec::new(),
                worst: None,
                stress: Vec::new(),
                notes: Vec::new(),
                runs: runs.iter().map(|r| r.1.run).collect(),
                changes: Changes::default(),
            };
            for n in g.iter().flat_map(|&i| &p.units[i].setup.notes) {
                if !r.notes.contains(n) {
                    r.notes.push(n.clone());
                }
            }
            if let Some(b) = &d.broken {
                r.reason = quiet(b).into();
                tests.push(r);
                continue;
            }
            match &u.setup.reader {
                Reader::Pass | Reader::Tone(_) => {
                    let needed = u.needed.unwrap_or(0.0);
                    for pass in &u.passes {
                        let judged: Vec<Judging<'_>> = (runs.iter())
                            .map(|x| (x.0, x.1, p.judged(pass, x.0, &d.results)))
                            .collect();
                        let mut row = criterion(&|r| p.at(r), &pass.name, &judged, needed);
                        // an estimate has no verdict
                        if u.info.verdict == Verdict::Estimate && row.margin_db.is_some() {
                            row.word = Word::Estimate;
                        }
                        // how the number was found
                        let by = (runs.iter())
                            .find(|x| Some(x.1.run) == row.run && x.0.level > 0.0)
                            .and_then(|x| super::tone::Outcome(x.1).by(pass));
                        row.at.extend(by.map(|b| ("by".into(), b)));
                        row.at.extend(sampled(p, d, pass, &row));
                        let level = row.passes_to.or(row.fails_from).unwrap_or(0.0);
                        let on: Vec<&Run> = (runs.iter().map(|x| x.0))
                            .filter(|r| r.level <= level || r.level <= needed)
                            .collect();
                        // (the reason of a row without a result says it)
                        if row.word != Word::Incomplete {
                            row.finer = p.looked(pass, row.run, &on, &d.results);
                        }
                        r.rows.push(row);
                    }
                    contradicted(p, d, &g, &mut r.rows);
                    let passes = |r: &Row| matches!(r.word, Word::Pass | Word::Estimate);
                    for row in r.rows.iter_mut().filter(|r| !passes(r)) {
                        row.later.clear();
                    }
                    warnings.extend(starting(p, d, &runs));
                    for c in &d.checks {
                        checked(p, d, &g, c, &mut r.notes, &mut warnings);
                    }
                    if u.variant.is_some() && u.way.is_some() {
                        r.notes.push(
                            "a second method checks the board without a variant only: this result \
                             has none"
                                .into(),
                        );
                    }
                    r.notes.extend(accepted(p, d, &runs));
                    r.stress = stress(&runs);
                }
                Reader::Own(_) => {
                    for (run, e) in &runs {
                        let Reader::Own(own) = &p.units[run.unit].setup.reader else {
                            continue;
                        };
                        r.rows
                            .extend(readings(p.at(run), &**own, e, u.info.verdict));
                    }
                    if matches!(&u.setup.reader, Reader::Own(own) if own.worst_only()) {
                        let all = std::mem::take(&mut r.rows);
                        for (i, x) in all.iter().enumerate() {
                            // a run without a result has no quantity
                            let same = |y: &Row| y.criterion == x.criterion;
                            if x.criterion == "-" || worst(&all, same) == Some(i) {
                                r.rows.push(x.clone());
                            }
                        }
                    }
                    if u.variant.is_some()
                        && let Some(base) = groups(p).into_iter().find(|b| {
                            let b = &p.units[b[0]];
                            b.variant.is_none() && (b.test, b.port) == (u.test, u.port)
                        })
                    {
                        // the same set-ups in the same order
                        let base = d.results.of(&base);
                        for ((run, with), (_, base)) in runs.iter().zip(&base) {
                            if let Reader::Own(own) = &p.units[run.unit].setup.reader {
                                let c = own.changes(&numbers(base), &numbers(with));
                                r.changes.list.extend(c.list);
                                r.changes.left += c.left;
                            }
                        }
                    }
                }
            }
            if ended {
                // of the others only a part of the runs was done: nothing is said about them
                r.rows.retain(|x| x.word == Word::Fail);
                r.stress.clear();
                for x in &mut r.rows {
                    x.passes_to = None;
                    if x.fails_from.is_some() {
                        x.side = Side::AtMost;
                    }
                }
                if r.rows.is_empty() {
                    r.reason = "not finished: the test ended at the first FAIL".into();
                    r.notes.clear();
                    tests.push(r);
                    continue;
                }
            }
            r.worst = worst(&r.rows, |_| true);
            if let Some(w) = r.worst {
                r.word = r.rows[w].word;
                r.reason.clone_from(&r.rows[w].reason);
            } else {
                r.word = Word::Incomplete;
                r.reason = "no reading".into();
            }
            tests.push(r);
        }
        let mut not_covered = Vec::new();
        for s in &p.skipped {
            let (t, port) = (&p.plan.tests[s.test], &p.plan.ports[s.port]);
            let kind = super::tests::find(&t.kind).map(|k| k.info());
            not_covered.push(format!("{} at port {}: {}", t.name, port.name, s.reason));
            tests.push(TestReport {
                test: t.name.clone(),
                kind: t.kind.clone(),
                port: port.name.clone(),
                variant: None,
                group: kind.map(|k| k.group),
                verdict: kind.map(|k| k.verdict),
                standard: kind.map_or("", |k| k.standard).into(),
                unit: kind.map_or("", |k| k.unit).into(),
                needed: t.needed,
                word: Word::NotRun,
                reason: s.reason.clone(),
                chosen: s.chosen,
                rows: Vec::new(),
                worst: None,
                stress: Vec::new(),
                notes: Vec::new(),
                runs: Vec::new(),
                changes: Changes::default(),
            });
        }
        for x in &p.plan.ports {
            if !tests.iter().any(|t| t.port == x.name) {
                not_covered.push(format!("port {}: the plan has no test for it", x.name));
            }
        }
        if tests.iter().any(|t| t.group == Some(Group::Immunity)) {
            not_covered.push(
                "damage: a part beyond its rating survives in the simulation (no damage model); \
                 compare the peak values with the data sheets"
                    .into(),
            );
        }
        Report {
            plan: p.plan.name.clone(),
            deck: p.plan.deck.clone(),
            tests,
            broken: d.broken.clone(),
            left_out: p.plan.left_out.clone(),
            not_covered,
            notices: [
                p.notices.clone(),
                warnings,
                d.notices.clone(),
                run_notices(d),
            ]
            .concat(),
            hints: super::ideal::hint(p).into_iter().collect(),
            total: d.results.runs.len(),
            taken: d.taken,
            tune: d.tune.clone(),
            measured: Vec::new(),
        }
    }

    fn own(&self) -> impl Iterator<Item = &TestReport> {
        self.tests.iter().filter(|t| t.variant.is_none())
    }

    /// Tests of the deck as it is with this word.
    pub fn count(&self, w: Word) -> usize {
        self.own().filter(|t| t.word == w).count()
    }

    /// How many tests of a preset are left out.
    fn missing(&self) -> usize {
        self.left_out.iter().filter(|l| l.counts).count()
    }

    /// The word of the plan: variants do not count.
    pub fn word(&self) -> &'static str {
        let open = self.own().any(|t| t.word == Word::NotRun && !t.chosen) || self.missing() > 0;
        if let Some(b) = &self.broken {
            return if b.fails { "FAIL" } else { "INCOMPLETE" };
        }
        if self.count(Word::Fail) > 0 {
            "FAIL"
        } else if self.count(Word::Incomplete) > 0 || open {
            "INCOMPLETE"
        } else if self.count(Word::Pass) > 0 {
            "PASS"
        } else {
            "NONE"
        }
    }

    pub fn exit_code(&self) -> i32 {
        match self.word() {
            _ if self.broken.as_ref().is_some_and(|b| b.fails) => exit::NO_RESULT,
            "PASS" => exit::MET,
            "FAIL" => exit::MISSED,
            _ => INCOMPLETE,
        }
    }

    /// `2 of 14 tests FAILED, 1 ESTIMATE, 1 INCOMPLETE`.
    pub fn headline(&self) -> String {
        if let Some(b) = &self.broken {
            return format!("{}: {}, {}", self.plan, self.word(), quiet(b));
        }
        let n = self.own().count();
        let of = |w: Word, text: &str| match self.count(w) {
            0 => None,
            k => Some(format!("{k} {text}")),
        };
        let mut v = vec![match (self.count(Word::Fail), self.count(Word::Pass)) {
            (0, 0) => format!("no test of {n} has a verdict"),
            (0, k) if k == n => format!("all {n} tests PASS"),
            (0, k) => format!("{k} of {n} tests PASS"),
            (k, _) => format!("{k} of {n} tests FAILED"),
        }];
        if self.count(Word::Fail) > 0 {
            v.extend(of(Word::Pass, "PASS"));
        }
        v.extend(of(Word::Estimate, "ESTIMATE"));
        v.extend(of(Word::Incomplete, "INCOMPLETE"));
        v.extend(of(Word::NotRun, "NOT RUN"));
        if self.missing() > 0 {
            v.push(format!("{} of the preset LEFT OUT", self.missing()));
        }
        // said in the first line too: a PASS must not look like the whole standard
        let rest = self.left_out.len() - self.missing();
        if rest > 0 {
            v.push(format!("{rest} of the preset not judged"));
        }
        v.extend(self.tune.as_ref().map(Tune::headline));
        format!("{}: {}", self.plan, v.join(", "))
    }

    pub fn text(&self) -> String {
        let mut o = format!("{}\n", self.headline());
        if let Some(b) = &self.broken {
            let _ = writeln!(o, "\n{}", b.text);
        }
        let variants = self.tests.iter().any(|t| t.variant.is_some());
        let mut marks = Vec::new();
        let whys = self.whys();
        let tables = match self.broken {
            Some(_) => Vec::new(),
            None => self.tables(),
        };
        for (emission, tests) in tables {
            let titles = heads(emission);
            let mut table = vec![titles.iter().map(|h| h.to_lowercase()).collect()];
            for t in tests.iter().map(|i| &self.tests[*i]) {
                let name = match &t.variant {
                    Some(v) => format!("{} + {v}", t.test),
                    None => t.test.clone(),
                };
                for c in lines(t, &whys) {
                    table.push([vec![t.port.clone(), name.clone()], c].concat());
                }
                for r in t.rows.iter().filter(|r| !r.monotonic) {
                    marks.push(format!(
                        "{} at port {}, {}: not monotonic, a level above a failing one passes",
                        t.test, t.port, r.criterion
                    ));
                }
            }
            o.push('\n');
            o.push_str(&columns(&table));
        }
        if variants {
            o.push_str("\nVariants do not count in the first line.\n");
        }
        let changes = self.change_lines();
        if !changes.is_empty() && self.broken.is_none() {
            let heads = CHANGE_HEADS.iter().map(|h| h.to_lowercase()).collect();
            let _ = writeln!(o, "\n{CHANGES}:");
            o.push_str(&columns(&[vec![heads], changes].concat()));
            if let Some(l) = self.changes_left() {
                let _ = writeln!(o, "{l}");
            }
        }
        let mut list = |title: &str, l: &[String]| {
            if !l.is_empty() {
                let _ = writeln!(o, "\n{title}");
                for x in l {
                    let _ = writeln!(o, "  {x}");
                }
            }
        };
        if self.broken.is_none() {
            list("Why there is no result:", &Report::why_lines(&whys));
        }
        let mut peaks = Vec::new();
        for t in &self.tests {
            for s in &t.stress {
                let e = s
                    .energy
                    .map_or(String::new(), |e| format!(", {}", eng(e, "J")));
                let v = t
                    .variant
                    .as_ref()
                    .map_or(String::new(), |v| format!(" + {v}"));
                peaks.push(format!(
                    "{}{v} at {}: {} {}{e} (run {})",
                    t.test,
                    t.port,
                    s.part.to_uppercase(),
                    eng(s.peak, "A"),
                    s.run
                ));
            }
        }
        list("Peak current and energy of the parts at the port:", &peaks);
        list("Not monotonic:", &marks);
        list("Asked by the preset, not in the plan:", &self.left_out());
        list("NOT covered:", &self.not_covered);
        let mut notes: Vec<String> = Vec::new();
        for t in &self.tests {
            for n in &t.notes {
                let n = format!("{}: {n}", t.test);
                if !notes.contains(&n) {
                    notes.push(n);
                }
            }
        }
        list("Notes:", &notes);
        if let Some(t) = self.tune.as_ref().filter(|_| self.broken.is_none()) {
            list("--tune:", &t.notes());
        }
        list("NOTICES:", &self.notices);
        list("Hints:", &self.hints);
        let taken = match self.taken {
            0 => String::new(),
            n => format!(", {n} of them from the journal"),
        };
        for m in &self.measured {
            let _ = write!(o, "\n{}", m.text);
        }
        let _ = writeln!(o, "\n{} runs{taken}", self.total);
        o
    }

    /// What the variants change in the emission, a line for every range that counts ([`NEAR`]).
    pub fn change_lines(&self) -> Vec<Vec<String>> {
        let at = |x: (f64, f64), unit: &str| format!("{:.1} {unit} at {}", x.1, eng(x.0, "Hz"));
        let mut out = Vec::new();
        for t in &self.tests {
            for c in t.changes.list.iter().filter(|c| c.margin < NEAR) {
                let mut change = db(c.db());
                if c.within >= 0.1 {
                    let _ = write!(change, ", within {:.1} dB", c.within);
                }
                out.push(vec![
                    t.port.clone(),
                    format!("{} + {}", t.test, t.variant.as_deref().unwrap_or("")),
                    c.what.into(),
                    format!("{} to {}", eng(c.from, "Hz"), eng(c.to, "Hz")),
                    at(c.base, c.unit),
                    at(c.with, c.unit),
                    change,
                ]);
            }
        }
        out
    }

    /// The ranges without a line because the two runs do not cover them alike.
    pub fn changes_left(&self) -> Option<String> {
        let n: usize = self.tests.iter().map(|t| t.changes.left).sum();
        (n > 0).then(|| {
            format!("{n} ranges are left out: the runs do not read the same frequencies there")
        })
    }

    /// The reasons that more than one criterion has for giving no result, and how many have them.
    pub fn whys(&self) -> Vec<(String, usize)> {
        let mut v: Vec<(String, usize)> = Vec::new();
        for r in self.tests.iter().flat_map(|t| &t.rows) {
            let Some((_, why)) = r.reason.split_once(NOTHING) else {
                continue;
            };
            match v.iter_mut().find(|x| x.0 == why) {
                Some(x) => x.1 += 1,
                None => v.push((why.into(), 1)),
            }
        }
        v.retain(|x| x.1 > 1);
        v
    }

    /// [`Report::whys`] as a list with the numbers used in the tables.
    pub fn why_lines(whys: &[(String, usize)]) -> Vec<String> {
        (whys.iter().enumerate())
            .map(|(i, (why, n))| format!("({}) {n} criteria: {why}", i + 1))
            .collect()
    }

    /// The tables of the text and of the page: immunity, then emission (true), each with the
    /// indices of its tests; one without tests is left out.
    pub fn tables(&self) -> Vec<(bool, Vec<usize>)> {
        let of = |e: bool| -> Vec<usize> {
            (self.tests.iter().enumerate())
                .filter(|(_, t)| t.is_emission() == e)
                .map(|(i, _)| i)
                .collect()
        };
        (vec![(false, of(false)), (true, of(true))].into_iter())
            .filter(|t| !t.1.is_empty())
            .collect()
    }

    /// The lines of [`Report::left_out`], those that count first.
    pub fn left_out(&self) -> Vec<String> {
        let of = |counts: bool| self.left_out.iter().filter(move |l| l.counts == counts);
        let small = of(false).map(|l| format!("(does not count) {}", l.text()));
        of(true).map(LeftOut::text).chain(small).collect()
    }

    pub fn json(&self) -> String {
        let strs = |l: &[String]| json::arr(l.iter().map(|s| json::str(s)));
        let counts = Obj::new()
            .int("pass", self.count(Word::Pass))
            .int("fail", self.count(Word::Fail))
            .int("estimate", self.count(Word::Estimate))
            .int("incomplete", self.count(Word::Incomplete))
            .int("not_run", self.count(Word::NotRun))
            .finish();
        let row = |r: &Row| {
            let o = Obj::new()
                .str("criterion", &r.criterion)
                .str("word", r.word.name())
                .str("reason", &r.reason)
                .opt("passes_to", r.passes_to)
                .opt("fails_from", r.fails_from)
                .bool("monotonic", r.monotonic)
                .str("what", &r.what)
                .opt("reading", r.reading)
                .opt("limit", r.limit)
                .str("unit", &r.unit)
                .opt("margin_db", r.margin_db)
                .str("margin_side", r.side.json())
                .raw(
                    "at",
                    json::arr(
                        r.at.iter()
                            .map(|(k, v)| format!("[{},{}]", json::str(k), json::str(v))),
                    ),
                )
                .raw("run", r.run.map_or("null".into(), |n| n.to_string()))
                .str("later", &r.later);
            match &r.finer {
                None => o,
                Some(f) => o.raw("finer", f.json()),
            }
            .finish()
        };
        let stress = |s: &Stress| {
            Obj::new()
                .str("part", &s.part)
                .num("peak", s.peak)
                .opt("energy", s.energy)
                .raw("run", s.run.to_string())
                .finish()
        };
        let left = |l: &LeftOut| {
            let c = l.criterion.map(String::from);
            Obj::new()
                .str("preset", l.preset)
                .str("type", l.kind)
                .str("place", l.place)
                .str("what", &l.what)
                .opt_str("criterion", c.as_deref())
                .str("when", l.when)
                .str("reason", &l.reason)
                .bool("counts", l.counts)
                .finish()
        };
        let change = |c: &Change| {
            Obj::new()
                .str("quantity", c.what)
                .num("from", c.from)
                .num("to", c.to)
                .str("unit", c.unit)
                .num("base", c.base.1)
                .num("base_at", c.base.0)
                .num("variant", c.with.1)
                .num("variant_at", c.with.0)
                .num("change_db", c.db())
                .num("within_db", c.within)
                .num("margin_db", c.margin)
                .finish()
        };
        let test = |t: &TestReport| {
            Obj::new()
                .str("test", &t.test)
                .str("type", &t.kind)
                .str("port", &t.port)
                .opt_str("variant", t.variant.as_deref())
                .opt_str("group", t.group.map(group_name))
                .opt_str("verdict", t.verdict.map(Verdict::name))
                .str("standard", &t.standard)
                .str("word", t.word.name())
                .str("reason", &t.reason)
                .str("unit", &t.unit)
                .opt("needed", t.needed)
                .raw("rows", json::arr(t.rows.iter().map(row)))
                .raw("worst", t.worst.map_or("null".into(), |n| n.to_string()))
                .raw("stress", json::arr(t.stress.iter().map(stress)))
                .raw("notes", strs(&t.notes))
                .raw("changes", json::arr(t.changes.list.iter().map(change)))
                .raw("runs", json::arr(t.runs.iter().map(u64::to_string)))
                .finish()
        };
        let o = Obj::new()
            .str("format", "fastspice-emc-1")
            .str("version", fs_out::PRODUCT_VERSION)
            .str("plan", &self.plan)
            .str("deck", &self.deck)
            .str("word", self.word())
            .opt_str("broken", self.broken.as_ref().map(|b| b.text.as_str()))
            .raw("counts", counts)
            .raw("tests", json::arr(self.tests.iter().map(test)))
            .raw("left_out", json::arr(self.left_out.iter().map(left)))
            .raw("not_covered", strs(&self.not_covered))
            .raw("notices", strs(&self.notices));
        let o = match &self.tune {
            None => o,
            Some(t) => o.raw("tune", t.json()),
        };
        // a plan without a hint or a measurement keeps its bytes
        let o = match &self.hints[..] {
            [] => o,
            l => o.raw("hints", strs(l)),
        };
        match &self.measured[..] {
            [] => o,
            l => o.raw("measured", json::arr(l.iter().map(|m| m.json.clone()))),
        }
        .finish()
    }
}

/// Title and column heads of the table of [`Report::change_lines`].
pub const CHANGES: &str = "Variant minus base: the highest reading of each range, where one of the \
                           two is less than 20 dB below its limit";
pub const CHANGE_HEADS: [&str; 7] = [
    "Port", "Test", "Quantity", "Range", "Base", "Variant", "Change",
];

/// Nothing failed, but something has no result (as `emi`).
pub const INCOMPLETE: i32 = 8;

/// The column heads: levels for an immunity test, a reading against its limit for emission.
pub fn heads(emission: bool) -> &'static [&'static str] {
    if emission {
        &[
            "Port", "Test", "Quantity", "Word", "Reading", "Limit", "Margin", "At",
        ]
    } else {
        &[
            "Port",
            "Test",
            "Criterion",
            "Word",
            "Passes to",
            "Fails from",
            "Needed",
            "Margin",
            "At",
        ]
    }
}

pub fn group_name(g: Group) -> &'static str {
    match g {
        Group::Emission => "emission",
        Group::Immunity => "immunity",
    }
}

/// The lines of a test under [`heads`], from the third column on.
pub fn lines(t: &TestReport, whys: &[(String, usize)]) -> Vec<Vec<String>> {
    if !t.rows.is_empty() {
        return t.rows.iter().map(|r| cells(t, r, whys)).collect();
    }
    let mut l = vec!["-".to_string(); heads(t.is_emission()).len() - 2];
    l[1] = t.word.name().into();
    if let Some(last) = l.last_mut() {
        last.clone_from(&t.reason);
    }
    vec![l]
}

/// The cells of a row from the third column on.
fn cells(t: &TestReport, r: &Row, whys: &[(String, usize)]) -> Vec<String> {
    let level = |v: Option<f64>| v.map_or("-".into(), |v| eng(v, &t.unit));
    let emission = t.is_emission();
    let mut at: Vec<String> = (r.at.iter())
        // it has its own column
        .filter(|(k, _)| !(emission && k == "reading"))
        .map(|(k, v)| match k.as_str() {
            "set-up" | "time" | "frequency" | "sample" => v.clone(),
            "by" => format!("by {v}"),
            _ => format!("{k} {v}"),
        })
        .collect();
    if let (Some(v), Some(l), false) = (r.reading, r.limit, emission) {
        at.push(format!(
            "{} {} (allowed {})",
            r.what,
            eng(v, &r.unit),
            eng(l, &r.unit)
        ));
    }
    at.extend(r.run.map(|n| format!("run {n}")));
    at.extend(r.finer.iter().map(|f| f.text.clone()));
    if !r.later.is_empty() {
        at.push(format!("but {}", r.later));
    }
    if !r.reason.is_empty() {
        // a long reason that many criteria share has a number
        let short = r.reason.split_once(NOTHING).and_then(|(run, why)| {
            let i = whys.iter().position(|w| w.0 == why)?;
            Some(format!(
                "{run}{} ({})",
                NOTHING.trim_end_matches(": "),
                i + 1
            ))
        });
        at.push(short.unwrap_or_else(|| r.reason.clone()));
    }
    let mut out = vec![r.criterion.clone(), r.word.name().into()];
    if emission {
        let v = |v: Option<f64>| match v {
            None => "-".into(),
            Some(v) if r.unit.starts_with("dB") => format!("{v:.1} {}", r.unit),
            Some(v) => format!("{} {}", short(v), r.unit).trim_end().into(),
        };
        out.extend([v(r.reading), v(r.limit)]);
    } else {
        out.extend([level(r.passes_to), level(r.fails_from), level(t.needed)]);
    }
    let margin = match (r.margin_db, r.word) {
        (None, _) => "-".into(),
        (Some(m), Word::Estimate) => {
            let fails = (r.fails_from.zip(t.needed)).is_some_and(|(f, n)| f <= n);
            let side = if m < 0.0 || fails { "over" } else { "under" };
            // the level at which it starts to fail is not known closer
            let more = match r.side {
                Side::Equal => "",
                Side::AtMost if side == "under" => " or less",
                _ => " or more",
            };
            format!("{side} the limit by {:.1} dB{more}", m.abs())
        }
        (Some(m), _) => format!("{}{}", r.side.text(), db(m)),
    };
    out.extend([margin, at.join(", ")]);
    out
}

pub fn columns(rows: &[Vec<String>]) -> String {
    let n = rows.iter().map(Vec::len).max().unwrap_or(0);
    let width = |i: usize| {
        (rows.iter().filter_map(|r| r.get(i)))
            .map(|c| c.chars().count())
            .max()
    };
    let w: Vec<usize> = (0..n).map(|i| width(i).unwrap_or(0)).collect();
    let mut o = String::new();
    for r in rows {
        let line: Vec<String> = (r.iter().zip(&w))
            .map(|(c, w)| format!("{c:<w$}"))
            .collect();
        o.push_str(line.join("  ").trim_end());
        o.push('\n');
    }
    o
}

/// The numbers of a run with their names.
fn numbers(e: &Entry) -> Vec<(String, f64)> {
    (e.points.iter().flat_map(|p| &p.values))
        .filter_map(|(n, v)| Some((n.clone(), v.as_ref().ok()?.re())))
        .collect()
}

/// The rows of a run that reads itself.
pub fn readings(
    case: Vec<(String, String)>,
    own: &dyn OwnReader,
    e: &Entry,
    verdict: Verdict,
) -> Vec<Row> {
    let error = match value(e, "error") {
        Some(Err(m)) => Some(m.clone()),
        _ if e.status != Status::Ok.name() => Some(e.reason.clone()),
        _ => None,
    };
    let mut rows = match error {
        Some(m) => vec![Row {
            word: Word::Incomplete,
            reason: format!("run {} gives no result: {m}", e.run),
            ..Row::new("-")
        }],
        None => own.rows(&numbers(e)),
    };
    for r in &mut rows {
        r.run = Some(e.run);
        r.at.splice(0..0, case.clone());
        // whatever the reader says: an estimate has no verdict
        if verdict == Verdict::Estimate && r.word != Word::Incomplete {
            r.word = Word::Estimate;
        }
    }
    rows
}

/// Two ways may differ by this much without a WARNING.
const APART: f64 = 0.05;

/// What the user has to know about runs that count although something in their circuit was not
/// settled or not exact.
fn accepted(p: &Prepared, d: &Done, runs: &[(&Run, &Entry)]) -> Vec<String> {
    let first = |l: &[u64]| match l {
        [n] => format!("run {n}"),
        l => format!("{} runs, first {}", l.len(), l[0]),
    };
    let mut out = Vec::new();
    let mut late: Vec<(u64, Option<String>)> = Vec::new();
    let mut slow: Vec<(u64, String)> = Vec::new();
    let mut coarse: Vec<(u64, &str)> = Vec::new();
    for (r, e) in runs.iter().filter(|x| x.0.level > 0.0) {
        let Some(n) = super::tone::doubt(&e.notices) else {
            continue;
        };
        let good = |pass| p.sure(pass, r, e, &r.reference(), &d.results).is_ok();
        if !p.units[r.unit].passes.iter().any(good) {
            continue;
        }
        if super::tone::endless(n) {
            late.push((e.run, super::tone::Outcome(e).own()));
            slow.extend(super::tone::Outcome(e).slow().map(|s| (e.run, s)));
        } else {
            coarse.push((e.run, n));
        }
    }
    let numbers: Vec<u64> = late.iter().map(|x| x.0).collect();
    if !numbers.is_empty() {
        let own = late.iter().find_map(|x| x.1.as_ref());
        out.push(format!(
            "the run went to its end without a steady state of the whole circuit ({}); how far what \
             the criteria read can still move does not change the verdict (a part that takes over \
             100 times as long as the run would not show){}",
            first(&numbers),
            own.map_or(String::new(), |o| format!(
                ", in the coupling network of the test {o}"
            ))
        ));
    }
    if let Some((_, s)) = slow.first() {
        let numbers: Vec<u64> = slow.iter().map(|x| x.0).collect();
        out.push(format!("no criterion reads it ({}): {s}", first(&numbers)));
    }
    let numbers: Vec<u64> = coarse.iter().map(|x| x.0).collect();
    if let Some((_, n)) = coarse.first() {
        out.push(format!(
            "more harmonics would change something in the circuit, but fewer change what the \
             criteria read by less than {:.0} %, so the result counts ({}): {n}",
            100.0 * super::tone::SAME,
            first(&numbers)
        ));
    }
    out
}

/// A test that began before the board had started.
fn starting(p: &Prepared, d: &Done, runs: &[(&Run, &Entry)]) -> Option<String> {
    let (r, _) = runs.first().filter(|r| p.units[r.0.unit].way.is_none())?;
    let (u, quiet) = (&p.units[r.unit], r.reference());
    let e = d.results.entry(&quiet)?;
    let text = u.passes.iter().find_map(|pass| {
        let get = |k: &str| pass_value(e, pass, k).ok_or_else(String::new);
        // at least one period in each of the three parts
        let time = get("rest.time").ok()?;
        judge::starting(pass, &get).filter(|_| time > 3.0 * p.slowest)
    })?;
    Some(format!(
        "WARNING: {}: {text} still moves on without the disturbance (run {}), as if the board had not started \
         when the test began {} into the run; a longer settle gives it the time",
        u.kind,
        e.run,
        eng(u.made.starts.first().copied().unwrap_or(0.0), "s")
    ))
}

/// A criterion that the board meets by the first method and breaks by the second is open from there on: nothing
/// says here which of the two is right. That holds for a second method that is in doubt itself, too.
/// It passes up to the highest level that it stands by both, and only when that is the needed one or more
fn contradicted(p: &Prepared, d: &Done, units: &[usize], rows: &mut [Row]) {
    /// A check with its first and its second run.
    type Pair<'a> = (&'a Check, (&'a (Run, Entry), &'a (Run, Entry)));
    let all = &d.results;
    let runs = |c: &Check| all.number_of(c.first).zip(all.number_of(c.second));
    let checks: Vec<Pair<'_>> = (d.checks.iter())
        .filter_map(|c| Some((c, runs(c)?)))
        .filter(|(_, (a, b))| units.contains(&a.0.unit) && b.1.status == Status::Ok.name())
        .collect();
    let Some(u) = units.first().map(|&i| &p.units[i]) else {
        return;
    };
    for pass in &u.passes {
        let Some(row) = rows.iter_mut().find(|r| r.criterion == pass.name) else {
            continue;
        };
        let second = |(_, (a, b)): &Pair<'_>| p.reads(pass, &b.0, &a.0.reference(), all).ok();
        let broken = (checks.iter())
            .filter(|(_, (a, _))| p.judged(pass, &a.0, all).is_ok_and(|j| j.ok))
            .filter_map(|x| Some((x, second(x).filter(|j| !j.ok)?)))
            .min_by(|x, y| x.0.1.0.0.level.total_cmp(&y.0.1.0.0.level));
        let Some(((c, (a, b)), j)) = broken else {
            continue;
        };
        let level = a.0.level;
        // both stand this one, by the same way of the second
        let both = (checks.iter())
            .filter(|x| x.0.way == c.way && x.1.0.0.level < level)
            .filter(|x| second(x).is_some_and(|j| j.ok))
            .map(|x| x.1.0.0.level)
            .max_by(f64::total_cmp);
        row.passes_to = row.passes_to.zip(both).map(|(a, b)| fs_spec::fmin(a, b));
        let needed = u.needed.unwrap_or(0.0);
        let stands = row.passes_to.filter(|&l| l >= needed && needed > 0.0);
        if row.fails_from.is_none_or(|f| f > level) {
            row.margin_db = stands.map(|l| 20.0 * log10(l / needed));
            row.side = Side::AtLeast;
        }
        if row.word != Word::Pass {
            continue;
        }
        let doubt = match p.sure(pass, &b.0, &b.1, &a.0.reference(), all) {
            Ok(()) => String::new(),
            Err(_) => " (in doubt itself)".into(),
        };
        if stands.is_none() {
            row.word = Word::Incomplete;
        }
        row.reason = format!(
            "the second method breaks the limit{}: {} {} (allowed {}) in run {} ({}){doubt}; run {} passes",
            match level > needed {
                true => format!(" at {}", eng(level, u.info.unit)),
                false => String::new(),
            },
            j.what,
            eng(j.value, j.unit),
            eng(j.limit, j.unit),
            b.1.run,
            c.way.name(),
            a.1.run,
        );
    }
}

/// What the second method says about a run of the test `units`: a note, and a warning when the
/// two are apart.
fn checked(
    p: &Prepared,
    d: &Done,
    units: &[usize],
    c: &Check,
    notes: &mut Vec<String>,
    warnings: &mut Vec<String>,
) {
    let (Some(a), Some(b)) = (d.results.number_of(c.first), d.results.number_of(c.second)) else {
        return;
    };
    let u = &p.units[a.0.unit];
    if !units.contains(&a.0.unit) {
        return;
    }
    let level = eng(a.0.level, u.info.unit);
    let at: Vec<String> = p.at(&a.0).into_iter().map(|x| x.1).collect();
    let place = format!("{} at {level}, {}", u.kind, at.join(", "));
    let way = c.way.name();
    let quiet = d.results.entry(&a.0.reference());
    // a result that more harmonics do not change is one, whatever a small line of it does
    let before = c.before.and_then(|n| d.results.number_of(n));
    let same = before.is_some_and(|x| {
        super::tone::about_order(&b.1.notices) && p.agree(a.0.unit, &x.1, &b.1, quiet)
    });
    let doubt = (u.passes.iter())
        .find_map(|pass| p.sure(pass, &b.0, &b.1, &a.0.reference(), &d.results).err())
        .filter(|_| !same);
    if b.1.status != Status::Ok.name() || doubt.is_some() {
        warnings.push(format!(
            "WARNING: {place}: not checked by a second method: {way} (run {}) gives no result: {}",
            b.1.run,
            doubt.as_ref().unwrap_or(&b.1.reason)
        ));
        return;
    }
    let (mut same, mut apart): (Option<f64>, bool) = (None, false);
    for pass in &u.passes {
        let one = |e: &Entry, k: &str| pass_value(e, pass, k);
        let pairs = (quiet.and_then(|e| one(e, "mean")))
            .and_then(|q| super::tone::pairs(pass, &|k| one(&a.1, k), &|k| one(&b.1, k), q));
        let Some(pairs) = pairs else {
            apart = true;
            warnings.push(format!(
                "WARNING: {place}: {} is not checked by a second method: {way} (run {}) does not \
                 give it",
                pass.name, b.1.run
            ));
            continue;
        };
        for x in pairs {
            let off = x.apart();
            if off <= APART {
                same = Some(same.map_or(off, |s| fs_spec::fmax(s, off)));
                continue;
            }
            apart = true;
            // the held peak of the modulation is on the safe side as long as it says more
            let safe = c.way == Way::HbAm && x.first_is_worse();
            let text = format!(
                "{place}: {} of {} moves by {} (run {}), by {} with {way} (run {}), {:.0} % apart",
                x.what,
                x.pass,
                eng(x.first, x.unit),
                a.1.run,
                eng(x.second, x.unit),
                b.1.run,
                100.0 * off
            );
            if safe {
                notes.push(format!(
                    "{text}: the board smooths the modulation, so the result is on the safe side"
                ));
            } else {
                warnings.push(format!("WARNING: {text}"));
            }
        }
    }
    if let Some(s) = same {
        notes.push(format!(
            "{place}: checked with {way} (run {}), at most {} % apart",
            b.1.run,
            short((1000.0 * s).ceil() / 10.0)
        ));
    } else if !apart {
        notes.push(format!(
            "{place}: checked with {way} (run {}): by both ways nothing moves by more than 1 % of \
             what is allowed",
            b.1.run
        ));
    }
}

/// The largest values of every part over the runs.
fn stress(runs: &[(&Run, &Entry)]) -> Vec<Stress> {
    let mut v: Vec<Stress> = Vec::new();
    for (_, e) in runs.iter().filter(|r| r.0.level > 0.0) {
        for (n, x) in e.points.iter().flat_map(|p| &p.values) {
            let (Some(n), Ok(x)) = (n.strip_prefix("stress."), x) else {
                continue;
            };
            let Some((part, what)) = n.rsplit_once('.') else {
                continue;
            };
            let i = v.iter().position(|s| s.part == part).unwrap_or_else(|| {
                v.push(Stress {
                    part: part.into(),
                    peak: -1.0,
                    energy: None,
                    run: 0,
                });
                v.len() - 1
            });
            let (s, x) = (&mut v[i], x.re());
            if what == "peak" && x > s.peak {
                s.peak = x;
                s.run = e.run;
            } else if what == "energy" && s.energy.is_none_or(|e| x > e) {
                s.energy = Some(x);
            }
        }
    }
    v
}

/// The notices of the runs, each once with the number of runs.
fn run_notices(d: &Done) -> Vec<String> {
    let mut v: Vec<(String, usize, u64)> = Vec::new();
    for (r, e) in &d.results.runs {
        // another run took its place, with its own notices
        if d.results.replaced.contains(&e.run) {
            continue;
        }
        let mut seen: Vec<&String> = Vec::new();
        for n in &e.notices {
            // a board that rests has no period; the reader checks that it does not move
            let rests = r.level == 0.0 && n.contains("lt:tran:steady");
            // a criterion that needs such a column has no result and says so
            let columns = n.contains("are not available yet and written as NaN");
            if rests || columns || n.starts_with("Steady state:") {
                continue;
            }
            if seen.contains(&n) {
                continue;
            }
            seen.push(n);
            match v.iter_mut().find(|x| x.0 == *n) {
                Some(x) => x.1 += 1,
                None => v.push((n.clone(), 1, e.run)),
            }
        }
    }
    let more = v.len().saturating_sub(20);
    let mut out: Vec<String> = (v.into_iter().take(20))
        .map(|(m, n, first)| match n {
            1 => format!("run {first}: {m}"),
            n => format!("{n} runs, first {first}: {m}"),
        })
        .collect();
    if more > 0 {
        out.push(format!("{more} more kinds of notices are in the journal"));
    }
    out
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::study_journal::Point;
    use fs_out::meas::eval::Num;

    /// Reads one number, `level`, against 40 dBuV.
    #[derive(Debug)]
    struct Fake;

    impl OwnReader for Fake {
        fn signals(&self) -> Vec<String> {
            vec!["V(x)".into()]
        }
        fn read(&self, _: &[f64], _: &[Vec<f64>]) -> Result<Vec<(String, f64)>, String> {
            Ok(Vec::new())
        }
        fn rows(&self, v: &[(String, f64)]) -> Vec<Row> {
            vec![Row::in_db("quasi-peak", v[0].1, 40.0, "dBuV")]
        }
    }

    fn entry(name: &str, v: Result<f64, &str>) -> Entry {
        let v = v.map(Num::R).map_err(String::from);
        Entry {
            run: 3,
            status: "ok".into(),
            points: vec![Point {
                values: vec![(name.into(), v)],
                ..Point::default()
            }],
            ..Entry::default()
        }
    }

    fn read(e: &Entry, v: Verdict) -> Row {
        readings(vec![("set-up".into(), "a".into())], &Fake, e, v).remove(0)
    }

    fn test(word: Word, verdict: Verdict, rows: Vec<Row>) -> TestReport {
        TestReport {
            test: "t".into(),
            kind: "k".into(),
            port: "p".into(),
            variant: None,
            group: Some(Group::Emission),
            verdict: Some(verdict),
            standard: String::new(),
            unit: String::new(),
            needed: None,
            word,
            reason: String::new(),
            chosen: false,
            rows,
            worst: None,
            stress: Vec::new(),
            notes: Vec::new(),
            runs: vec![3],
            changes: Changes::default(),
        }
    }

    fn report(tests: Vec<TestReport>) -> Report {
        Report {
            plan: "a.toml".into(),
            deck: "a.cir".into(),
            tests,
            broken: None,
            left_out: Vec::new(),
            not_covered: Vec::new(),
            notices: Vec::new(),
            hints: Vec::new(),
            total: 1,
            taken: 0,
            tune: None,
            measured: Vec::new(),
        }
    }

    #[test]
    fn an_estimate_never_passes_or_fails() {
        for (v, margin) in [
            (51.4, "over the limit by 11.4 dB"),
            (31.4, "under the limit by 8.6 dB"),
        ] {
            let r = read(&entry("level", Ok(v)), Verdict::Estimate);
            assert_eq!((r.word, r.run), (Word::Estimate, Some(3)));
            let r = report(vec![test(r.word, Verdict::Estimate, vec![r])]);
            assert_eq!((r.word(), r.exit_code()), ("NONE", INCOMPLETE));
            assert_eq!(
                r.headline(),
                "a.toml: no test of 1 has a verdict, 1 ESTIMATE"
            );
            let t = r.text();
            assert!(
                t.contains(margin) && !t.contains("PASS") && !t.contains("FAIL"),
                "{t}"
            );
            let head = t.lines().find(|l| l.starts_with("port")).unwrap();
            assert!(head.contains("reading") && head.contains("limit"), "{t}");
            assert!(
                !head.contains("passes to") && !head.contains("needed"),
                "{t}"
            );
            assert!(!r.json().contains("\"PASS\"") && !r.json().contains("\"FAIL\""));
        }
        // the same reading in a test with a verdict
        assert_eq!(
            read(&entry("level", Ok(51.4)), Verdict::Circuit).word,
            Word::Fail
        );
        assert_eq!(
            read(&entry("level", Ok(40.0)), Verdict::Circuit).word,
            Word::Pass
        );
    }

    #[test]
    fn a_reading_that_is_missing_is_incomplete() {
        let mut stopped = entry("level", Ok(1.0));
        stopped.status = "stopped".into();
        stopped.reason = "too slow".into();
        for (e, why) in [
            (entry("error", Err("not settled")), "not settled"),
            (stopped, "too slow"),
            (entry("level", Ok(f64::NAN)), ""),
        ] {
            for v in [Verdict::Circuit, Verdict::Estimate] {
                let r = read(&e, v);
                assert!(
                    r.word == Word::Incomplete && r.reason.contains(why),
                    "{r:?}"
                );
            }
        }
    }

    #[test]
    fn the_words_of_a_plan() {
        let t = |w| test(w, Verdict::Circuit, Vec::new());
        let of = |l: &[Word]| report(l.iter().map(|w| t(*w)).collect());
        use Word::*;
        for (l, word, code, head) in [
            (&[Pass, Pass][..], "PASS", 0, "all 2 tests PASS"),
            (&[Pass, Fail], "FAIL", 7, "1 of 2 tests FAILED, 1 PASS"),
            (
                &[Incomplete, Fail],
                "FAIL",
                7,
                "1 of 2 tests FAILED, 1 INCOMPLETE",
            ),
            (
                &[Pass, Incomplete],
                "INCOMPLETE",
                8,
                "1 of 2 tests PASS, 1 INCOMPLETE",
            ),
            (
                &[Pass, NotRun],
                "INCOMPLETE",
                8,
                "1 of 2 tests PASS, 1 NOT RUN",
            ),
            (
                &[Pass, Estimate],
                "PASS",
                0,
                "1 of 2 tests PASS, 1 ESTIMATE",
            ),
        ] {
            let r = of(l);
            assert_eq!((r.word(), r.exit_code()), (word, code));
            assert_eq!(r.headline(), format!("a.toml: {head}"));
        }
        // what a preset asks for and nobody did
        for (counts, word, head) in [
            (
                true,
                "INCOMPLETE",
                "all 1 tests PASS, 1 of the preset LEFT OUT",
            ),
            (
                false,
                "PASS",
                "all 1 tests PASS, 1 of the preset not judged",
            ),
        ] {
            let mut r = of(&[Pass]);
            r.left_out = vec![LeftOut {
                preset: "p",
                kind: "surge",
                place: "AC supply",
                what: "1 kV".into(),
                criterion: Some('B'),
                when: "",
                reason: "why".into(),
                counts,
            }];
            assert_eq!((r.word(), r.headline()), (word, format!("a.toml: {head}")));
            assert!(
                r.text()
                    .contains("p, AC supply: surge 1 kV, criterion B: why")
            );
        }
        // a variant changes nothing
        let mut r = of(&[Pass, Fail]);
        r.tests[1].variant = Some("v".into());
        assert_eq!((r.word(), r.exit_code()), ("PASS", 0));
        for (fails, word, code) in [(true, "FAIL", 1), (false, "INCOMPLETE", 8)] {
            let mut r = of(&[NotRun]);
            r.broken = Some(Broken {
                fails,
                text: String::new(),
            });
            assert_eq!((r.word(), r.exit_code()), (word, code));
        }
    }

    /// A criterion at (level, reading), limit 10; no reading: no result.
    fn row(l: &[(f64, Option<f64>)]) -> Row {
        let runs: Vec<(Run, Entry, Result<Judged, String>)> = (l.iter().enumerate())
            .map(|(i, &(level, v))| {
                let r = Run {
                    unit: 0,
                    level,
                    sign: 1.0,
                    phase: None,
                    turn: None,
                    freq: None,
                    condition: 0,
                    order: None,
                    long: 0,
                };
                let e = Entry {
                    run: i as u64,
                    ..Entry::default()
                };
                let j = v.map(|value| Judged {
                    ok: value <= 10.0,
                    what: "high",
                    value,
                    limit: 10.0,
                    unit: "V",
                    at: None,
                    later: None,
                });
                (r, e, j.ok_or("no".into()))
            })
            .collect();
        let runs: Vec<Judging<'_>> = runs.iter().map(|r| (&r.0, &r.1, r.2.clone())).collect();
        criterion(&|_| Vec::new(), "c", &runs, 100.0)
    }

    #[test]
    fn a_level_counts_for_the_cases_that_ran_there() {
        let run = |level: f64, sign: f64, value: f64| {
            let r = Run {
                unit: 0,
                level,
                sign,
                phase: None,
                turn: None,
                freq: None,
                condition: 0,
                order: None,
                long: 0,
            };
            let j = Judged {
                ok: value <= 10.0,
                what: "high",
                value,
                limit: 10.0,
                unit: "V",
                at: None,
                later: None,
            };
            (r, Entry::default(), Ok(j))
        };
        // the search of another criterion went down with polarity + only
        let runs = [
            run(100.0, 1.0, 20.0),
            run(100.0, -1.0, 30.0),
            run(20.0, 1.0, 1.0),
            run(20.0, -1.0, 2.0),
            run(60.0, 1.0, 3.0),
        ];
        let mut l: Vec<Judging<'_>> = runs.iter().map(|r| (&r.0, &r.1, r.2.clone())).collect();
        let r = criterion(&|_| Vec::new(), "c", &l, 100.0);
        assert_eq!((r.passes_to, r.fails_from), (Some(20.0), Some(100.0)));
        // and with both it is a good one
        let more = run(60.0, -1.0, 9.0);
        l.push((&more.0, &more.1, more.2.clone()));
        let r = criterion(&|_| Vec::new(), "c", &l, 100.0);
        assert_eq!((r.passes_to, r.fails_from), (Some(60.0), Some(100.0)));
    }

    #[test]
    fn numbers_with_units() {
        assert_eq!(
            (eng(0.0, ""), eng(2000.0, "V")),
            ("0".into(), "2000 V".into())
        );
        assert!(eng(-1e-20, "J").starts_with("0 "), "{}", eng(-1e-20, "J"));
        assert_eq!((db(-0.01), db(6.02)), ("+0.0 dB".into(), "+6.0 dB".into()));
    }

    #[test]
    fn margins() {
        let g = Some(1.0);
        let b = Some(99.0);
        // nothing failed: at least
        let r = row(&[(0.0, g), (100.0, g), (200.0, g)]);
        assert_eq!(
            (r.word, r.side, r.passes_to),
            (Word::Pass, Side::AtLeast, Some(200.0))
        );
        assert!((r.margin_db.unwrap() - 6.0206).abs() < 1e-3);
        // it fails at the needed level: at most
        let r = row(&[(0.0, g), (50.0, g), (100.0, b)]);
        assert_eq!((r.word, r.side, r.run), (Word::Fail, Side::AtMost, Some(2)));
        assert_eq!((r.margin_db, r.passes_to), (Some(0.0), Some(50.0)));
        // found by a search
        let r = row(&[(0.0, g), (100.0, g), (198.0, g), (200.0, b)]);
        assert_eq!(
            (r.word, r.side, r.fails_from),
            (Word::Pass, Side::Equal, Some(200.0))
        );
        // good above bad
        let r = row(&[(0.0, g), (50.0, b), (100.0, g)]);
        assert_eq!(
            (r.word, r.monotonic, r.passes_to),
            (Word::Fail, false, None)
        );
        // no result up to the needed level, no needed level
        for l in [
            &[(0.0, g), (50.0, None), (100.0, g)][..],
            &[(0.0, g), (100.0, None)],
            &[(0.0, g), (50.0, g)],
        ] {
            let r = row(l);
            assert_eq!((r.word, r.margin_db), (Word::Incomplete, None), "{l:?}");
        }
        // below a failing level it is named, not taken as good; not when a good one lies above it
        let r = row(&[(0.0, g), (50.0, None), (100.0, b)]);
        assert_eq!(
            (r.word, r.side, r.passes_to),
            (Word::Fail, Side::AtMost, None)
        );
        assert!(
            r.reason.contains("run 1 (level 50) gives no result"),
            "{r:?}"
        );
        assert!(r.reason.ends_with("may be lower"), "{r:?}");
        let r = row(&[(0.0, g), (50.0, None), (98.0, g), (100.0, b)]);
        assert_eq!((r.word, r.reason.as_str()), (Word::Fail, ""));
        // above it, it does not matter; a failure counts anyway
        assert_eq!(row(&[(0.0, g), (100.0, g), (200.0, None)]).word, Word::Pass);
        assert_eq!(row(&[(0.0, g), (50.0, None), (100.0, b)]).word, Word::Fail);
    }
}

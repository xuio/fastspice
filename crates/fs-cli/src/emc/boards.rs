//! `--boards N`: how far the parts' tolerances move the margins of a plan.
//!
//! Plain Monte Carlo: N boards, all parts drawn at once, their number and values fixed before anything runs,
//! and the whole normal test for each. No run is left out, added or chosen by the results. What goes with the
//! margin is read from the boards that ran anyway.

use std::ops::ControlFlow;

use std::sync::atomic::AtomicU64;

use fs_analysis::draw::inverse_normal;
use fs_analysis::json::{self, Obj};
use fs_analysis::tol::interval::clopper_pearson;
use fs_out::meas::eval::Num;

use super::plan::Plan;
use super::report::{Report, TestReport, Word};
use super::run::{self, Options, Prepared, Results};
use super::tests::Reader;
use crate::par::{self, MemBudget};
use crate::study::{Study, StudyOptions, Value};
use crate::study_file::{Problems, exit};
use crate::study_journal::{Entry, Journal, Point};
use crate::tol::run::Failure;
use crate::tol::{Config, Drawn};

/// The draws without `--seed`.
pub const SEED: u64 = 1;
/// Tests whose boards differ by less name no part: decibels, or parts of the limit.
const SPREAD: [f64; 2] = [0.5, 0.05];
/// The chance that a part without an effect is named, for all parts together.
const CHANCE: f64 = 0.05;
/// How a stray of the plan is called in `[tolerance]`.
const STRAY: &str = "stray ";
/// In the journal instead of a test, for a board that does not work without a disturbance.
const BOARD: &str = "board";

/// The boards of a plan.
pub struct Boards {
    plan: Plan,
    drawn: Drawn,
    seed: u64,
    pub required: Option<f64>,
}

impl Boards {
    pub fn new(plan: Plan, so: &StudyOptions, seed: u64) -> Result<Boards, Failure> {
        let mut p = Problems::new(&plan.name);
        let c = Config::tables(&plan.tolerances, &mut p);
        let own: Vec<(String, f64)> = (plan.strays.iter())
            .map(|(n, c)| (format!("{STRAY}{n}"), *c))
            .collect();
        p.check()?;
        let study = Study::open(&plan.deck_path(), so.clone(), None)?;
        let drawn = Drawn::new(&plan.name, &c, &study, &own)?;
        Ok(Boards {
            plan,
            drawn,
            seed,
            required: c.required,
        })
    }

    /// The plan with the parts of the board `k`; 0: those of the deck.
    pub fn plan(&self, k: u64) -> Plan {
        let mut p = self.plan.clone();
        for (n, v) in self.drawn.values(self.seed, k) {
            let stray = n.strip_prefix(STRAY);
            match p.strays.iter_mut().find(|s| Some(&*s.0) == stray) {
                Some(s) => s.1 = v,
                None => p.base.push((n, v)),
            }
        }
        p
    }

    /// The whole normal test of the board `k`, without what does not count for its verdict.
    fn test(&self, k: u64, so: &StudyOptions, o: &Options) -> Result<Entry, Failure> {
        let mut plan = self.plan(k);
        plan.variants.clear();
        for t in &mut plan.tests {
            t.search = false;
        }
        let mut p = Prepared::new(plan, so, o)?;
        p.only_needed();
        let set = self.drawn.values(self.seed, k);
        let all = run::run(&p, so, None, None)?;
        let r = Report::new(&p, &all);
        let values = match &r.broken {
            Some(b) => vec![(format!("{BOARD}: {}", r.word()), Err(b.text.clone()))],
            None => (r.tests.iter())
                .filter(|t| t.word != Word::NotRun)
                .map(|t| result(t, &p, &all.results))
                .collect(),
        };
        Ok(Entry {
            run: k,
            kind: "board".into(),
            board: Some(k),
            set,
            status: r.word().into(),
            points: vec![Point {
                step: Vec::new(),
                values,
            }],
            ..Entry::default()
        })
    }

    /// All boards up to `n`, those of the journal first.
    pub fn run(
        &self,
        n: u64,
        so: &StudyOptions,
        o: &Options,
        mut journal: Option<Journal>,
    ) -> Result<Spread, Failure> {
        let mut one = so.clone();
        one.jobs = 1;
        let recorded = std::iter::from_fn(|| journal.as_mut()?.next_recorded());
        let mut all: Vec<Entry> = recorded.collect();
        let taken = all.len();
        let from = std::time::Instant::now();
        let mut add = |e: Entry, all: &mut Vec<Entry>| -> Result<(), Failure> {
            journal.as_mut().map_or(Ok(()), |j| j.append(&e))?;
            all.push(e);
            Ok(())
        };
        if all.is_empty() {
            add(self.test(0, so, o)?, &mut all)?;
            let s = from.elapsed().as_secs_f64();
            eprintln!(
                "emc: {n} boards, each as long as the board of the deck: {s:.1} s (all jobs on one board)"
            );
        }
        let broken = (all[0].points[0].values.iter()).any(|v| v.0.starts_with("board: "));
        // nothing says how far a margin moves that is not known
        let left = if all[0].status == "INCOMPLETE" || broken {
            0
        } else {
            (n + 1).saturating_sub(all.len() as u64)
        };
        let (first, mut end) = (all.len() as u64, Ok(()));
        par::ordered(
            left as usize,
            so.jobs.max(1),
            &MemBudget::new(so.mem.unwrap_or(u64::MAX)),
            &AtomicU64::new(0),
            |i, _| self.test(first + i as u64, &one, o),
            Result::is_err,
            |_, r| match r.and_then(|e| add(e, &mut all)) {
                Ok(()) => ControlFlow::Continue(()),
                Err(e) => {
                    end = Err(e);
                    ControlFlow::Break(())
                }
            },
        );
        end?;
        all.truncate(n as usize + 1);
        let parts = (0..=n).map(|k| self.drawn.board(self.seed, k)).collect();
        Ok(Spread::new(self, all, (self.drawn.names(), parts), taken))
    }
}

/// `supply/dcin: PASS margin_db at 400 kHz` with the smallest margin; of an immunity test `part`, the largest
/// part of a limit.
fn result(t: &TestReport, p: &Prepared, all: &Results) -> (String, Value) {
    let name = format!("{}/{}: {}", t.test, t.port, t.word.name());
    if t.word == Word::Incomplete {
        return (name, Err(t.reason.clone()));
    }
    let db = t.is_emission();
    let rows = t.rows.iter().filter_map(|r| {
        let v = match db {
            true => -r.margin_db?,
            false => r.reading? / r.limit.filter(|l| *l > 0.0)?,
        };
        let at = r.at.iter().find(|a| db && a.0 == "frequency");
        Some((v, at.map_or(&r.criterion, |a| &a.1)))
    });
    // `min` and `max` of a pulse run: the way from the quiet board to the limit. A tone has several runs for
    // one level, and which one counts is no matter of the single run
    let ways = p.runs.iter().flat_map(|r| {
        let (test, port) = (&p.plan.tests, &p.plan.ports);
        let own = Some(&p.units[r.unit])
            .filter(|u| matches!(u.setup.reader, Reader::Pass))
            .filter(|u| t.test == test[u.test].name && t.port == port[u.port].name);
        let all = move |c| p.ways(c, r, all).into_iter().map(move |w| (w.0, &c.name));
        own.into_iter().flat_map(|u| &u.passes).flat_map(all)
    });
    let most = rows
        .chain(ways)
        .reduce(|a, b| if b.0 > a.0 { b } else { a });
    // a time that is over a limit of 0 has no part of it
    match most.filter(|m| db || m.0 >= 1.0 || t.word != Word::Fail) {
        Some((v, by)) if db => (format!("{name} margin_db at {by}"), Ok(Num::R(-v))),
        Some((v, by)) => (format!("{name} part at {by}"), Ok(Num::R(v))),
        None => (name, Err("no number: its limit is 0".into())),
    }
}

/// One test over all boards.
#[derive(Default)]
pub struct Line {
    pub test: String,
    pub db: bool,
    /// Boards that PASS, FAIL and are INCOMPLETE.
    pub count: [u64; 3],
    /// Of all boards, with 95 % confidence.
    pub share: (f64, f64),
    /// By board, those with a number; the first is that of the deck.
    pub margins: Vec<(u64, f64)>,
    /// What decided on how many boards, most first.
    pub by: Vec<(String, usize)>,
    /// (part, rank correlation), largest first; `None`: too little spread to say.
    pub parts: Option<Vec<(String, f64)>>,
    pub why: String,
}

pub struct Spread {
    pub name: String,
    pub boards: u64,
    pub taken: usize,
    pub lines: Vec<Line>,
    pub all: Vec<Entry>,
    pub seed: u64,
    pub required: Option<f64>,
    /// What has to be said with every result.
    pub notes: Vec<&'static str>,
}

/// Ranks from 0; equal values share theirs.
fn ranks(v: &[f64]) -> Vec<f64> {
    let below = |x: f64| v.iter().filter(|y| **y < x).count() as f64;
    let same = |x: f64| v.iter().filter(|y| **y == x).count() as f64;
    let rank = |x: &f64| below(*x) + 0.5 * (same(*x) - 1.0);
    v.iter().map(rank).collect()
}

/// Spearman's rank correlation.
fn rho(x: &[f64], y: &[f64]) -> f64 {
    let (x, y, m) = (ranks(x), ranks(y), 0.5 * (x.len() as f64 - 1.0));
    let s = |a: &[f64], b: &[f64]| a.iter().zip(b).map(|(a, b)| (a - m) * (b - m)).sum::<f64>();
    let d = (s(&x, &x) * s(&y, &y)).sqrt();
    if d > 0.0 { s(&x, &y) / d } else { 0.0 }
}

impl Spread {
    fn new(
        b: &Boards,
        all: Vec<Entry>,
        (names, parts): (Vec<String>, Vec<Vec<f64>>),
        taken: usize,
    ) -> Spread {
        let tests = all[0].points[0].values.iter();
        let tests = tests.map(|v| v.0.split(": ").next().unwrap_or(""));
        let lines = tests.map(|t| line(t, &all, (&names, &parts))).collect();
        Spread {
            name: b.plan.name.clone(),
            boards: all.len() as u64 - 1,
            taken,
            lines,
            all,
            seed: b.seed,
            required: b.required,
            notes: (b.plan.tests.iter().any(|t| t.kind == "touch-current"))
                .then_some(super::tests::touch::STRAY)
                .into_iter()
                .collect(),
        }
    }

    /// Boards with this word, without that of the deck.
    fn count(&self, word: &str) -> u64 {
        self.all[1..].iter().filter(|e| e.status == word).count() as u64
    }

    fn share(&self) -> (f64, f64) {
        share(self.count("PASS"), self.count("INCOMPLETE"), self.boards)
    }

    /// As for `tol`: every board counts, or with `[yield]` the lower end of the share.
    pub fn exit_code(&self) -> i32 {
        let (fail, pass) = (self.count("FAIL"), self.count("PASS"));
        match self.required {
            _ if self.boards == 0 => super::report::INCOMPLETE,
            Some(r) if self.share().0 >= r => exit::MET,
            None if pass == self.boards => exit::MET,
            None if fail == 0 => super::report::INCOMPLETE,
            _ => exit::MISSED,
        }
    }

    pub fn text(&self) -> String {
        let pc = |x: f64| format!("{:.0} %", 100.0 * x);
        let n = self.boards;
        let of = |k: [u64; 3], s: (f64, f64)| {
            let more = [(k[1], "FAIL"), (k[2], "INCOMPLETE")]
                .iter()
                .filter(|x| x.0 > 0)
                .map(|(k, w)| format!(", {k} {w}"))
                .collect::<String>();
            format!(
                "PASS {} of {n} boards{more}: {} to {} of all boards (95 % confidence)",
                k[0],
                pc(s.0),
                pc(s.1)
            )
        };
        if n == 0 {
            let why = self.lines.iter().map(|l| &*l.why).find(|w| !w.is_empty());
            let (name, word, why) = (&self.name, &self.all[0].status, why.unwrap_or("-"));
            return format!(
                "{name}: {word} with the parts of the deck, so no board was looked at: {why}\n"
            );
        }
        let k = ["PASS", "FAIL", "INCOMPLETE"].map(|w| self.count(w));
        let mut o = format!("{}: {}\n", self.name, of(k, self.share()));
        if let Some(r) = self.required {
            let not = if self.share().0 >= r { "" } else { "not " };
            o += &format!("[yield] min {}: {not}shown\n", pc(r));
        }
        for l in &self.lines {
            let v = |x: f64| match l.db {
                true => format!("{x:+.1} dB"),
                false => format!("{:.0} % of the limit", -100.0 * x),
            };
            o += &format!("\n{}  {}\n", l.test, of(l.count, l.share));
            let mut m: Vec<(u64, f64)> = l.margins.iter().copied().filter(|m| m.0 > 0).collect();
            m.sort_by(|a, b| a.1.total_cmp(&b.1));
            if let Some(w) = m.first() {
                let none = match n as usize - m.len() {
                    0 => String::new(),
                    k => format!("; {k} without a number"),
                };
                o += &format!(
                    "  margin      deck {}, median {}, worst found {} (board {}); {} of all boards are no worse than that{none}\n",
                    (l.margins.iter().find(|m| m.0 == 0)).map_or("-".into(), |d| v(d.1)),
                    v(m[(m.len() - 1) / 2].1),
                    v(w.1),
                    w.0,
                    // with 95 % confidence
                    pc(fs_libm::pow(0.05, 1.0 / m.len() as f64))
                );
            }
            if !l.by.is_empty() {
                let by = l.by.iter().take(4).map(|(b, n)| format!("{b} on {n}"));
                let by: Vec<String> = by.collect();
                o += &format!("  decided by  {} boards\n", by.join(", "));
            }
            let with = match &l.parts {
                None if m.is_empty() => "nothing can be said without a number".into(),
                None => "the tolerances hardly move it".into(),
                Some(p) if p.is_empty() => format!("no part can be told apart with {n} boards"),
                Some(p) => (p.iter())
                    .map(|(n, r)| (n, if *r > 0.0 { "smaller" } else { "larger" }))
                    .map(|(n, way)| format!("{n} ({way} value: less margin)"))
                    .collect::<Vec<_>>()
                    .join(", "),
            };
            o += &format!("  goes with   {with}\n");
            if !l.why.is_empty() {
                o += &format!("  no result   {}\n", l.why);
            }
        }
        for n in &self.notes {
            o += &format!("\nNote: {n}\n");
        }
        o + &format!(
            "\n{n} boards of seed {}, {} from the journal. --board K tests one of them with its report\n",
            self.seed, self.taken
        )
    }

    pub fn json(&self) -> String {
        let line =
            |l: &Line| {
                let pair = |k: &str, v: String| format!("[{},{v}]", json::str(k));
                Obj::new()
                    .str("test", &l.test)
                    .str("unit", if l.db { "dB" } else { "part of the limit" })
                    .int("pass", l.count[0] as usize)
                    .int("fail", l.count[1] as usize)
                    .int("incomplete", l.count[2] as usize)
                    .num("share_from", l.share.0)
                    .num("share_to", l.share.1)
                    .raw(
                        "margins",
                        json::arr(l.margins.iter().map(|(k, v)| {
                            format!("[{k},{}]", json::num(if l.db { *v } else { -v }))
                        })),
                    )
                    .raw(
                        "decided_by",
                        json::arr(l.by.iter().map(|(b, n)| pair(b, n.to_string()))),
                    )
                    .raw(
                        "goes_with",
                        (l.parts.as_ref()).map_or("null".into(), |p| {
                            json::arr(p.iter().map(|(n, r)| pair(n, json::num(*r))))
                        }),
                    )
                    .finish()
            };
        let o = Obj::new()
            .str("format", "fastspice-emc-boards-1")
            .str("version", fs_out::PRODUCT_VERSION)
            .str("plan", &self.name)
            .int("boards", self.boards as usize)
            .raw("seed", self.seed.to_string())
            .num("share_from", self.share().0)
            .num("share_to", self.share().1)
            .raw("tests", json::arr(self.lines.iter().map(line)))
            .raw("runs", json::arr(self.all.iter().map(Entry::to_line)));
        match &self.notes[..] {
            [] => o,
            l => o.raw("notes", json::arr(l.iter().map(|n| json::str(n)))),
        }
        .finish()
    }
}

/// What the boards say about all of them: one without a result is bad for the lower end and good for the upper.
fn share(good: u64, open: u64, n: u64) -> (f64, f64) {
    let most = clopper_pearson(good + open, n).1;
    (clopper_pearson(good, n).0, most)
}

fn line(test: &str, all: &[Entry], (names, parts): (&[String], &[Vec<f64>])) -> Line {
    let mut l = Line {
        test: test.into(),
        ..Line::default()
    };
    for e in all {
        // a board that fails by itself fails every test
        let of =
            |v: &&(String, Value)| [test, BOARD].contains(&v.0.split(": ").next().unwrap_or(""));
        let Some((key, v)) = e.points[0].values.iter().find(of) else {
            continue;
        };
        let mut words = key[key.find(": ").map_or(0, |i| i + 2)..].splitn(3, ' ');
        let i = match words.next() {
            Some("PASS") => 0,
            Some("FAIL") => 1,
            _ => 2,
        };
        l.count[i] += u64::from(e.run > 0);
        match v {
            Ok(v) => {
                l.db = words.next() == Some("margin_db");
                l.margins.push((e.run, if l.db { v.re() } else { -v.re() }));
                let by = words.next().unwrap_or("").trim_start_matches("at ");
                match l.by.iter_mut().find(|b| b.0 == by) {
                    _ if e.run == 0 => {}
                    Some(b) => b.1 += 1,
                    None => l.by.push((by.into(), 1)),
                }
            }
            Err(m) if l.why.is_empty() && (i == 2 || key.starts_with(BOARD)) => {
                l.why = format!("board {}: {m}", e.run);
            }
            Err(_) => {}
        }
    }
    l.by.sort_by_key(|b| std::cmp::Reverse(b.1));
    l.share = share(l.count[0], l.count[2], l.count.iter().sum());
    let m: Vec<(u64, f64)> = l.margins.iter().copied().filter(|m| m.0 > 0).collect();
    let y: Vec<f64> = m.iter().map(|m| m.1).collect();
    let (lo, hi) = y.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |s, y| {
        (fs_spec::fmin(s.0, *y), fs_spec::fmax(s.1, *y))
    });
    if hi - lo >= SPREAD[usize::from(!l.db)] {
        let least =
            inverse_normal(1.0 - 0.5 * CHANCE / names.len() as f64) / (y.len() as f64 - 1.0).sqrt();
        let x = |i: usize| -> Vec<f64> { m.iter().map(|m| parts[m.0 as usize][i]).collect() };
        let mut p: Vec<(String, f64)> = (names.iter().enumerate())
            .map(|(i, n)| (n.clone(), rho(&x(i), &y)))
            .filter(|p| p.1.abs() > least)
            .collect();
        p.sort_by(|a, b| b.1.abs().total_cmp(&a.1.abs()));
        l.parts = Some(p);
    }
    l
}

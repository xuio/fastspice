//! The runs of a plan.
//!
//! In this order: every circuit without a disturbance, for the deck as it is and for every
//! variant; then every level, polarity, phase, frequency and condition; then the search of the
//! lowest failing level. The first two parts are known before anything runs, so a run has its
//! number from the plan alone. Runs of different circuits go side by side ([`many`]); the journal
//! has the same bytes for every number of jobs, and a restart takes its runs from there.
//!
//! **Search** (`find = "lowest"`): plain halving between the lowest level at which something
//! fails and the highest good one below it, down to 5 %. It follows all cases (polarity, phase,
//! condition, ...) that fail at the lowest failing level; one that turns out good is dropped. A
//! level at which a run gave no result is not a good one: the search goes below it, and the row
//! names it. The searches of a plan go in rounds, one level of every search per round.
//! `find = "each"` is one such search per criterion; a run that two of them need is done once.

use std::collections::BTreeMap;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64};

use fs_analysis::criteria::Window;
use fs_emi::analyze::eng_fmt;
use fs_front::typed::rewire::{Part, Rewire, Top, rewire, top};
use fs_front::vary::{Applied, Op, Override, Slot};
use fs_front::{FrontOptions, Source};
use fs_out::meas::eval::Num;

use super::deck::{self, LONGEST, Made};
use super::finer;
use super::judge::{self, End, Judged, MISSING, NO_COLUMN, Pass, Signal, Until};
use super::peaks;
use super::plan::{Plan, Plane, Port, Test, Variant};
use super::progress;
use super::report::{Report, Word};
use super::tests::curves::files;
use super::tests::emission::own_file;
use super::tests::{self, Ctx, Group, Info, OwnReader, Reader, Refuse, Setup};
use super::tone::{self, AM_ORDERS, Arriving, ORDERS, ToneWaves, Way, param};
use crate::halving::{Halving, Near};
use crate::job;
use crate::study::many::{self, Share};
use crate::study::{
    Columns, RunSpec, Settled, Status, Study, StudyError, StudyOptions, Value, WaveReader, Waves,
};
use crate::study_file::{Data, exit};
use crate::study_journal::{Entry, Header, Journal, Point};
use crate::tol::run::{Failure, entry};
use crate::tune::{self, Tune};

/// The search ends when the levels are this close.
pub const CLOSE: f64 = 1.05;
/// Digits of its levels.
const DIGITS: usize = 3;

#[derive(Clone, Debug, Default)]
pub struct Options {
    /// Tests by name or type; empty: all.
    pub only: Vec<String>,
    pub port: Option<String>,
    pub journal: Option<PathBuf>,
    pub restart: bool,
    /// Say on stderr how far it is, while it takes long.
    pub progress: bool,
}

/// One circuit of the plan.
#[derive(Clone, Debug)]
pub struct Unit {
    /// Index into [`Plan::variants`]; `None`: the deck as it is.
    pub variant: Option<usize>,
    pub test: usize,
    pub port: usize,
    pub setup: Setup,
    pub info: &'static Info,
    pub made: Made,
    /// `kind` in the journal.
    pub kind: String,
    pub passes: Vec<Pass>,
    parts: Vec<AtPort>,
    pub levels: Vec<f64>,
    pub needed: Option<f64>,
    /// How a tone is computed; `None`: a pulse in `.tran`.
    pub way: Option<Way>,
    /// Why a tone is not computed by `.hb`; empty: it is, or the plan wants it so.
    pub why: String,
    /// It repeats or checks single runs of this unit, and has no runs of its own in the plan.
    pub of: Option<usize>,
    /// Working memory of one run, bytes; known once the deck was opened.
    bytes: u64,
    /// Unknowns of its circuit; known once the deck was opened.
    unknowns: usize,
    /// Why the disturbance does not reach a line ([`deck::blocked`]).
    blocked: Option<String>,
}

impl Unit {
    /// The place in [`Setup::turns`] for this frequency; a set-up without frequencies has one at most.
    fn turn(&self, freq: Option<f64>) -> Option<usize> {
        let t = &self.setup.turns;
        match self.setup.freqs.is_empty() {
            true => (!t.is_empty()).then_some(0),
            false => t.iter().position(|t| Some(t.freq) == freq),
        }
    }
    /// The start of the disturbance in a run (s).
    pub fn start(&self, r: &Run) -> f64 {
        match (r.turn, self.turn(r.freq)) {
            (Some(k), Some(t)) => self.made.turns[t][k],
            _ => self.made.starts[r.phase.unwrap_or(0)],
        }
    }
    /// The windows of [`Setup::turns`], in which the run without a disturbance is read, too: the board
    /// is not the same at every phase of its mains. In front of the names of the numbers.
    fn windows(&self) -> Vec<(String, f64)> {
        (self.made.turns.iter().enumerate())
            .flat_map(|(t, v)| (v.iter().enumerate()).map(move |(k, &s)| (window(t, k), s)))
            .collect()
    }
    /// The one of them that belongs to `r`.
    pub(super) fn window(&self, r: &Run) -> String {
        match (r.turn, self.turn(r.freq)) {
            (Some(k), Some(t)) if self.way.is_none() => window(t, k),
            _ => String::new(),
        }
    }
}

/// How often this run was made longer.
pub(super) fn long(u: &Unit, e: &Entry) -> u8 {
    let v = e
        .set
        .iter()
        .find(|s| s.0 == "emc_more")
        .map_or(0.0, |s| s.1);
    (1..=LONGEST)
        .rev()
        .find(|k| v > 0.999 * deck::more(u.made.grows, *k))
        .unwrap_or(0)
}

/// In front of the numbers that are read in the time of a run made longer `long` times.
pub(super) fn length(long: u8) -> String {
    match long {
        0 => String::new(),
        k => format!("long{k}."),
    }
}

/// Of the place `t` in [`Setup::turns`] and the phase `k`.
fn window(t: usize, k: usize) -> String {
    format!("at.{t}.{k}.")
}

/// A part of the board with two pins at the port.
#[derive(Clone, Debug, PartialEq)]
struct AtPort {
    name: String,
    nodes: [String; 2],
    /// Its current as a probe, into the first node.
    current: String,
}

/// A test that has no runs, and why.
#[derive(Clone, Debug, PartialEq)]
pub struct Skipped {
    pub test: usize,
    pub port: usize,
    pub reason: String,
    /// The user left it out; else it is not available.
    pub chosen: bool,
}

/// One run.
#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    pub unit: usize,
    /// 0: without disturbance.
    pub level: f64,
    pub sign: f64,
    pub phase: Option<usize>,
    /// Place in the phases of the [`tests::turn::Turn`] of `freq`.
    pub turn: Option<usize>,
    pub freq: Option<f64>,
    pub condition: usize,
    /// Harmonics of a `.hb` that is repeated because the first one warned.
    pub order: Option<u32>,
    /// How often the run was made longer because the board did not rest at its end ([`deck::more`]).
    pub long: u8,
}

impl Run {
    /// The same case at another level.
    fn case(&self) -> Run {
        Run {
            level: 0.0,
            ..self.clone()
        }
    }
    /// The run without disturbance it is compared with.
    pub fn reference(&self) -> Run {
        Run {
            sign: 1.0,
            turn: None,
            freq: None,
            order: None,
            long: 0,
            ..self.case()
        }
    }
}

/// A plan with its decks made: what will run is known.
#[derive(Clone, Debug)]
pub struct Prepared {
    pub plan: Plan,
    pub units: Vec<Unit>,
    pub skipped: Vec<Skipped>,
    /// First [`Prepared::references`] runs without disturbance, then the rest of the plan.
    pub runs: Vec<Run>,
    pub references: usize,
    pub conditions: Vec<Vec<(String, f64)>>,
    /// The longest period on the board (s).
    pub slowest: f64,
    /// Said before any result.
    pub notices: Vec<String>,
    /// [`Options::progress`].
    pub progress: bool,
}

/// Runs at the same time and their memory, as the user allows it.
pub fn share<'a>(so: &StudyOptions, cancel: Option<&'a AtomicBool>) -> Share<'a> {
    Share {
        jobs: so.jobs,
        mem: so.mem,
        cancel,
    }
}

/// The front end's options for the user's deck.
pub(super) fn front(o: &StudyOptions) -> FrontOptions {
    FrontOptions {
        lib_dirs: o.opts.lib_dirs.clone(),
        dialect: o.opts.dialect,
        swaps: o.opts.swaps.clone(),
        ..FrontOptions::default()
    }
}

impl Prepared {
    /// Reads the deck, makes every deck of the plan and checks that it loads.
    pub fn new(plan: Plan, so: &StudyOptions, o: &Options) -> Result<Prepared, Failure> {
        let path = plan.deck_path();
        let usage = |m: String| Failure::new(exit::USAGE, format!("{}: {m}", plan.name));
        if so.opts.swaps.text.is_none() && !path.exists() {
            return Err(Failure::new(
                exit::IO,
                format!("deck not found: {}", path.display()),
            ));
        }
        let fo = front(so);
        let board = top(&path, &fo).map_err(|e| {
            // the engine's own message has the places and the exit code
            match job::load_run(&path, &so.opts) {
                Err(j) => Failure::new(j.exit_code(), j.message()),
                Ok(_) => usage(format!("{}: {e}", plan.deck)),
            }
        })?;
        let mut errors: Vec<String> = Vec::new();
        if let Err(m) = deck::check_deck(&board) {
            errors.push(m);
        }
        if let Err(m) = deck::check_ground(&board, &plan.ground) {
            errors.push(m);
        }
        for p in &plan.ports {
            if let Err(m) = deck::check_port(&board, p, plan.plane) {
                errors.push(format!("[port.{}]: {m}", p.name));
            }
        }
        if let Some(p) = &o.port
            && !plan.ports.iter().any(|x| x.name == *p)
        {
            let all: Vec<&str> = plan.ports.iter().map(|x| &*x.name).collect();
            let all = all.join(", ");
            errors.push(format!("--port {p}: the plan has no such port, only {all}"));
        }
        let hit = |n: &String| plan.tests.iter().any(|t| t.name == *n || t.kind == *n);
        for n in o.only.iter().filter(|n| !hit(n)) {
            errors.push(format!("--only {n}: the plan has no such test"));
        }
        if !errors.is_empty() {
            return Err(usage(errors.join("\n")));
        }
        // what is wrong with the board itself, its first run says
        let (clocks, fine) = Source::open(&path, &fo)
            .map(|mut s| {
                let c = s.circuit(0).0;
                (
                    tests::turn::board(&c),
                    [c.options.reltol, c.options.maxstep],
                )
            })
            .map_err(|e| usage(format!("{}: {e}", path.display())))?;
        let slowest = tests::turn::slowest(&clocks, plan.ports.iter().filter_map(|p| p.mains));
        let mut units = Vec::new();
        let mut skipped = Vec::new();
        let own = std::iter::once(None).chain((0..plan.variants.len()).map(Some));
        for variant in own {
            for (it, t) in plan.tests.iter().enumerate() {
                let before = (units.len(), skipped.len(), errors.len());
                for (ip, p) in plan.ports.iter().enumerate() {
                    if t.ports.as_ref().is_some_and(|l| !l.contains(&p.name)) {
                        continue;
                    }
                    let mut skip = |reason: String, chosen: bool| {
                        if variant.is_none() {
                            skipped.push(Skipped {
                                test: it,
                                port: ip,
                                reason,
                                chosen,
                            });
                        }
                    };
                    let left =
                        !o.only.is_empty() && !o.only.iter().any(|n| *n == t.name || *n == t.kind);
                    if left || o.port.as_ref().is_some_and(|n| *n != p.name) {
                        skip("left out by --only or --port".into(), true);
                        continue;
                    }
                    let Some(kind) = tests::find(&t.kind) else {
                        skip("this kind of test is not available yet".into(), false);
                        continue;
                    };
                    if p.alone() && tests::BETWEEN.contains(&t.kind.as_str()) {
                        skip(
                            format!(
                                "a voltage between the wires and their return, and [port.{}] has no \
                                 return but the ground plane",
                                p.name
                            ),
                            false,
                        );
                        continue;
                    }
                    let ctx = Ctx {
                        plan: &plan,
                        port: p,
                        test: t,
                        top: &board,
                        clocks: &clocks,
                    };
                    let place = match variant {
                        Some(v) => format!(
                            "[variant.{}], test {} at port {}",
                            plan.variants[v].name, t.name, p.name
                        ),
                        None => format!("test {} at port {}", t.name, p.name),
                    };
                    // what a preset cannot fill in is no error of the plan: NOT RUN, and why
                    let asked = t.asked.is_some();
                    let there = |u: &Unit| (u.variant, u.test, u.port) == (None, it, ip);
                    if asked && variant.is_some() && !units.iter().any(there) {
                        continue;
                    }
                    let setups = match kind.setups(&ctx) {
                        Ok(s) => s,
                        Err(Refuse::Plan(m)) if asked => {
                            skip(m, false);
                            continue;
                        }
                        Err(Refuse::NotYet(m)) => {
                            skip(m, false);
                            continue;
                        }
                        Err(Refuse::Plan(m)) => {
                            errors.push(format!("{place}: {m}"));
                            continue;
                        }
                    };
                    let sampled = plan.pass_of(t).into_iter().find(|p| p.sample.is_some());
                    if let (Some(x), true) = (
                        sampled,
                        setups.iter().any(|s| matches!(s.reader, Reader::Pass)),
                    ) {
                        skip(
                            format!(
                                "[pass.{}] sample: whether a sample hits a pulse is chance; name the \
                                 criteria of this test in pass = [...]",
                                x.name
                            ),
                            false,
                        );
                        continue;
                    }
                    let (levels, needed) = match levels(kind, p, t) {
                        Ok(l) => l,
                        Err(m) => {
                            errors.push(format!("{place}: {m}"));
                            continue;
                        }
                    };
                    let first = units.len();
                    for mut s in setups {
                        if let Reader::Tone(tone) = s.reader.clone() {
                            let way = Some((Way::Hb, true));
                            let v = variant.map(|v| &plan.variants[v]);
                            // what is wrong with the deck is said below
                            if let Ok(made) =
                                deck::make((&plan, &board), (p, t), (&s, way), v, &path, &fo)
                            {
                                let mut opts = so.opts.clone();
                                opts.swaps.text = Some(made.text.into());
                                let own = v.map_or(Vec::new(), |v| v.values.clone());
                                let values = [plan.base.clone(), own].concat();
                                let all: Vec<_> = (plan.combinations().into_iter())
                                    .map(|c| [values.clone(), c].concat())
                                    .collect();
                                let passes = plan.pass_of(t);
                                let passes: Vec<&Pass> = passes.iter().collect();
                                super::sample::add(&mut s, &tone, &passes);
                                peaks::add(&mut s, &tone, &passes, &all, (&path, &opts));
                            }
                        }
                        tests::turn::step(&ctx, &mut s);
                        if let Some(w) = &t.signs {
                            if s.signs.is_empty() {
                                errors.push(format!(
                                    "{place}: polarity: this test has none; leave the key out"
                                ));
                                continue;
                            }
                            s.signs.clone_from(w);
                        }
                        if let (Some(w), true) = (&t.phases, s.turns.is_empty()) {
                            s.phases.clone_from(w);
                        }
                        s.notes.extend(t.asked.clone());
                        let v = variant.map(|v| &plan.variants[v]);
                        let name = match s.name.as_str() {
                            "" => format!("{}/{}", t.name, p.name),
                            n => format!("{}/{}/{n}", t.name, p.name),
                        };
                        let mut unit = |s: &Setup, way, rests, name| {
                            let mut made =
                                deck::make((&plan, &board), (p, t), (s, way), v, &path, &fo)?;
                            let tol = tests::touch::RELTOL;
                            if t.kind == "touch-current" && fine[0].is_none_or(|v| v > tol) {
                                // below the title: the first setting in a deck counts
                                let at = made.text.iter().position(|c| *c == b'\n');
                                let at = at.map_or(0, |k| k + 1);
                                let card = format!(".options reltol={tol:e}\n");
                                made.text.splice(at..at, card.into_bytes());
                            }
                            let mut s = s.clone();
                            Ok(Unit {
                                parts: parts_of((&board, p), v, &made, (&path, &fo), &mut s.notes),
                                variant,
                                test: it,
                                port: ip,
                                info: kind.info(),
                                kind: name,
                                passes: match s.reader {
                                    Reader::Pass | Reader::Tone(_) => plan.pass_of(t),
                                    Reader::Own(_) => Vec::new(),
                                },
                                levels: levels.clone(),
                                needed,
                                way: way.map(|w: (Way, bool)| w.0),
                                why: rests,
                                of: None,
                                bytes: 0,
                                unknowns: 0,
                                blocked: blocked(kind.info(), (&plan, p), &s, &made, (&path, &fo)),
                                made,
                                setup: s,
                            })
                        };
                        let new = match s.reader.clone() {
                            Reader::Tone(tone) => {
                                tone_units(&tone, &mut s, &name, &mut unit, |u| {
                                    trial(u, &plan, so, &path)
                                })
                            }
                            _ => (unit(&s, None, String::new(), name).map(|u| vec![u]))
                                .map_err(Refuse::Plan),
                        };
                        match new {
                            Ok(new) => {
                                let main = units.len();
                                units.extend(new.into_iter().enumerate().map(|(i, mut u)| {
                                    u.of = (i > 0).then_some(main);
                                    u
                                }));
                            }
                            Err(Refuse::Plan(m)) if asked && variant.is_none() => {
                                units.truncate(first);
                                skip(m, false);
                                break;
                            }
                            Err(Refuse::NotYet(m)) if variant.is_none() => {
                                units.truncate(first);
                                skip(m, false);
                                break;
                            }
                            Err(Refuse::Plan(m) | Refuse::NotYet(m)) => {
                                errors.push(format!("{place}: {m}"));
                            }
                        }
                    }
                }
                // whatever the reason, a test of the plan is never left out without a word
                if variant.is_none() && before == (units.len(), skipped.len(), errors.len()) {
                    skipped.push(Skipped {
                        test: it,
                        port: 0,
                        reason: "the plan gives it no port and no circuit to run".into(),
                        chosen: false,
                    });
                }
            }
        }
        if !errors.is_empty() {
            errors.dedup();
            return Err(usage(errors.join("\n")));
        }
        units.extend(finer::units(&units, so, fine));
        let conditions = plan.combinations();
        let (mut quiet, mut rest) = (Vec::new(), Vec::new());
        for (i, u) in units.iter().enumerate().filter(|u| u.1.of.is_none()) {
            grid(i, u, conditions.len(), &mut quiet, &mut rest);
        }
        let references = quiet.len();
        quiet.extend(rest);
        let mut me = Prepared {
            plan,
            units,
            skipped,
            runs: quiet,
            references,
            conditions,
            slowest,
            notices: deck::notices(&board),
            progress: o.progress,
        };
        for (n, _) in &me.plan.presets {
            let note = fs_emi::standards::product::find(n).map_or("", |p| p.note);
            if !note.is_empty() {
                me.notices.push(format!("preset {n}: {note}"));
            }
        }
        if !o.only.is_empty() || o.port.is_some() {
            // a part of the plan is the user's choice
            me.plan.left_out.iter_mut().for_each(|l| l.counts = false);
        }
        me.open_all(so)?;
        Ok(me)
    }

    /// Leaves out the levels above the one the board has to stand.
    pub fn only_needed(&mut self) {
        let units = &self.units;
        (self.runs).retain(|r| units[r.unit].needed.is_none_or(|n| r.level <= n));
    }

    /// Opens every deck once: what is wrong with it is found before anything runs.
    fn open_all(&mut self, so: &StudyOptions) -> Result<(), Failure> {
        let me = &*self;
        let share = share(so, None);
        // (the units of finer runs come last, and are like their first ones)
        let n = (me.units.iter().position(Unit::is_finer)).unwrap_or(me.units.len());
        let opened = many::each(n, share, |i| me.open_one(i, so))?;
        let mut seen: Vec<String> = Vec::new();
        for (u, (bytes, unknowns, bare)) in self.units.iter_mut().zip(opened) {
            (u.bytes, u.unknowns) = (bytes, unknowns);
            for m in bare {
                if !seen.contains(&m) {
                    seen.push(m);
                }
            }
        }
        for i in n..self.units.len() {
            let first = &self.units[self.units[i].of.unwrap_or(i)];
            let like = (first.bytes, first.unknowns);
            (self.units[i].bytes, self.units[i].unknowns) = like;
        }
        if !seen.is_empty() {
            self.notices.push(format!(
                "diode model without a series resistance (RS): {}. It clamps better than a real part",
                seen.join(", ")
            ));
        }
        Ok(())
    }

    /// The working memory of a run of a unit, and the diode models of the board without RS.
    fn open_one(&self, i: usize, so: &StudyOptions) -> Result<(u64, usize, Vec<String>), Failure> {
        let u = &self.units[i];
        let s = self.study(i, so)?;
        let cat = s.catalog();
        for r in self.runs.iter().filter(|r| r.unit == i) {
            (cat.resolve(&self.overrides(r)))
                .map_err(|e| Failure::new(exit::USAGE, format!("{}: {e}", self.plan.name)))?;
        }
        if u.variant.is_some() || u.info.group != Group::Immunity {
            return Ok((s.work_bytes(), s.unknowns, Vec::new()));
        }
        let zero = |v: &fs_front::vary::Nominal| matches!(v, fs_front::vary::Nominal::Num(0.0));
        let bare = (cat.elems.iter())
            .filter(|e| e.name.starts_with('d'))
            .filter_map(|e| Some(&cat.models[e.model?]))
            .filter(|m| !m.params.iter().any(|(k, v)| k == "rs" && !zero(v)))
            .map(|m| m.name.clone())
            .collect();
        Ok((s.work_bytes(), s.unknowns, bare))
    }

    /// The study of the deck of a unit.
    pub fn study(&self, unit: usize, so: &StudyOptions) -> Result<Study, Failure> {
        self.study_saving(unit, so, &[])
    }

    /// The same with only the columns `save`, also those inside a subcircuit, which a run does not
    /// write by itself. Empty: as in [`Prepared::study`].
    pub fn study_saving(
        &self,
        unit: usize,
        so: &StudyOptions,
        save: &[String],
    ) -> Result<Study, Failure> {
        let mut u = self.units[unit].clone();
        if !save.is_empty() {
            // the first line is the title
            let at = u.made.text.iter().position(|c| *c == b'\n');
            let at = at.map_or(u.made.text.len(), |k| k + 1);
            let line = format!(".save {}\n", save.join(" "));
            u.made.text.splice(at..at, line.into_bytes());
        }
        let u = &u;
        open(u, &self.plan, so, &self.plan.deck_path()).map_err(|e| {
            Failure::new(
                e.exit_code(),
                format!("the deck of {}: {}", self.place(u), e.message()),
            )
        })
    }

    /// The same with the deck changed once more: `r` without an analysis, which stays.
    pub fn study_with(&self, unit: usize, so: &StudyOptions, r: &Rewire) -> Result<Study, Failure> {
        let mut u = self.units[unit].clone();
        let path = self.plan.deck_path();
        let mut opts = front(so);
        opts.swaps.text = Some(u.made.text.clone().into());
        let deck = |e: fs_front::vary::VaryError| Failure::new(exit::USAGE, e.to_string());
        let mut r = r.clone();
        let tran = top(&path, &opts).map_err(deck)?.tran;
        r.add.extend(tran.map(|t| format!(".tran {t}")));
        u.made.text = rewire(&path, &opts, &r, "one part more").map_err(deck)?;
        let bad = |e: StudyError| Failure::new(e.exit_code(), e.message());
        open(&u, &self.plan, so, &path).map_err(bad)
    }

    fn place(&self, u: &Unit) -> String {
        match u.variant {
            Some(v) => format!("{} with variant {}", u.kind, self.plan.variants[v].name),
            None => u.kind.clone(),
        }
    }

    /// The values of a run.
    pub fn overrides(&self, r: &Run) -> Vec<Override> {
        let u = &self.units[r.unit];
        let mut v: Vec<(String, f64)> = self.plan.base.clone();
        if let Some(i) = u.variant {
            v.extend(self.plan.variants[i].values.iter().cloned());
        }
        v.extend(self.conditions[r.condition].iter().cloned());
        v.push(("emc_level".into(), r.level));
        v.push(("emc_sign".into(), r.sign));
        v.push(("emc_t0".into(), u.start(r)));
        if !u.setup.freqs.is_empty() {
            let f = r.freq.unwrap_or(u.setup.freqs[0]);
            v.push(("emc_freq".into(), f));
        }
        if r.long > 0 {
            v.push(("emc_more".into(), deck::more(u.made.grows, r.long)));
        }
        if u.way.is_some_and(Way::is_hb) {
            v.push(("emc_order".into(), f64::from(r.order.unwrap_or(ORDERS[0]))));
        }
        // (the board without the tone runs as long as at the lowest frequency)
        if let (Some(Way::Steady), Reader::Tone(t), Some(f)) = (
            u.way,
            &u.setup.reader,
            r.freq.or(u.setup.freqs.first().copied()),
        ) && let Some(most) = t.most(f, u.unknowns)
            && most < u.made.stop - u.made.starts[0]
        {
            v.push(("emc_most".into(), most));
        }
        (v.into_iter())
            .map(|(target, v)| Override {
                target,
                op: Op::Set(v),
            })
            .collect()
    }

    /// The case of a run in words: (what, value).
    pub fn at(&self, r: &Run) -> Vec<(String, String)> {
        let u = &self.units[r.unit];
        let mut v = Vec::new();
        if !u.setup.name.is_empty() {
            v.push(("set-up".to_string(), u.setup.name.clone()));
        }
        if u.setup.signs.len() > 1 && r.level > 0.0 {
            let s = if r.sign < 0.0 { "-" } else { "+" };
            v.push(("polarity".into(), s.into()));
        }
        if let Some(p) = r.phase {
            v.push(("phase".into(), format!("{} deg", u.setup.phases[p])));
        }
        if let (Some(k), Some(t)) = (r.turn, u.turn(r.freq)) {
            let deg = crate::tol::report::short(u.setup.turns[t].phases[k]);
            v.push(("phase".into(), format!("{deg} deg")));
        }
        if let Some(f) = r.freq {
            let own = if u.setup.added.contains(&f) {
                ", our own"
            } else {
                ""
            };
            v.push(("frequency".into(), eng_fmt(f, "Hz") + own));
        }
        for (n, x) in &self.conditions[r.condition] {
            v.push((n.clone(), crate::tol::report::short(*x)));
        }
        v
    }

    /// A run in words: `conducted-rf/dcin at 10 V, 150 kHz`.
    pub fn words(&self, r: &Run) -> String {
        let u = &self.units[r.unit];
        let mut v = Vec::new();
        if r.level > 0.0 {
            v.push(super::report::eng(r.level, u.info.unit));
        }
        v.extend(self.at(r).into_iter().map(|x| match x.0.as_str() {
            "set-up" | "frequency" => x.1,
            k => format!("{k} {}", x.1),
        }));
        match v.is_empty() {
            true => self.place(u),
            false => format!("{} at {}", self.place(u), v.join(", ")),
        }
    }

    /// One run judged by the criterion `p`. `Err`: it says nothing, with the reason.
    pub fn judged(&self, p: &Pass, r: &Run, all: &Results) -> Result<Judged, String> {
        let e = all.entry(r).ok_or("it did not run")?;
        if e.status != Status::Ok.name() {
            return Err(e.reason.clone());
        }
        let u = &self.units[r.unit];
        let quiet = r.reference();
        // the same time without the disturbance
        let at = u.window(r);
        // a pass needs a disturbance that arrives; what fails fails without it
        let arrived = |j: Judged| {
            if let (true, true, Some(m)) = (j.ok, r.level > 0.0, &u.blocked) {
                return Err(m.clone());
            }
            if j.ok
                && r.level > 0.0
                && let Some(a) = &u.setup.arrives
            {
                let of =
                    |r: &Run, at: &str, k: &str| all.number(r, &format!("{at}arrives.{k}")).ok();
                a.check(r.level, &|k| of(r, "", k), &|k| of(&quiet, &at, k))?;
            }
            Ok(j)
        };
        if u.way.is_none() {
            let j = self.pulse(p, r, (e, &at), all).map_err(|x| x.0)?;
            return arrived(self.close(p, r, all, j)?);
        }
        self.sure(p, r, e, &quiet, all)?;
        let mut j = self.reads(p, r, &quiet, all).and_then(arrived)?;
        if let (true, Reader::Tone(t)) = (j.ok, &u.setup.reader) {
            j.later = tone::Outcome(e).later(t);
        }
        Ok(j)
    }

    /// [`Prepared::judged`] from the waves of the run and of the board without the disturbance beside
    /// them. For both: the values, the time and the columns. `open`: why the run did not settle.
    pub fn judged_waves(
        &self,
        p: &Pass,
        r: &Run,
        [(set, t, col), quiet]: [(&[Override], &[f64], Columns<'_>); 2],
        open: Option<&String>,
    ) -> Result<Judged, String> {
        let reader = reader(&self.units[r.unit]);
        let value = |o: &Override| match o.op {
            Op::Set(value) => Some(Applied {
                slot: Slot::Param(o.target.clone()),
                value,
            }),
            _ => None,
        };
        let mut all = Results::default();
        for (n, r, (set, t, col)) in [(0, r.reference(), quiet), (1, r.clone(), (set, t, col))] {
            let set: Vec<Applied> = set.iter().filter_map(value).collect();
            let open = open.filter(|_| r.level > 0.0);
            let mut values = reader.read(&set, t, col, false);
            if open.is_some() {
                values.extend(reader.unsettled(&set, &[], t, col));
            }
            let e = Entry {
                run: n,
                kind: String::new(),
                board: None,
                condition: None,
                alternative: None,
                set: (set.iter())
                    .map(|a| (a.slot.to_string(), a.value))
                    .collect(),
                status: Status::Ok.name().into(),
                reason: String::new(),
                points: vec![Point {
                    step: Vec::new(),
                    values,
                }],
                notices: open.into_iter().cloned().collect(),
            };
            all.push(r, e);
        }
        self.judged(p, r, &all)
    }

    /// [`Prepared::judged`] of a run with a pulse. `at`: [`Unit::window`]. `Err`: the reason, and whether a
    /// longer run says more.
    fn pulse(
        &self,
        p: &Pass,
        r: &Run,
        (e, at): (&Entry, &str),
        all: &Results,
    ) -> Result<Judged, (String, bool)> {
        let u = &self.units[r.unit];
        let quiet = r.reference();
        let get = |r: &Run, at: &str, k: &str| self.finest(all, r, at, p, k);
        let of = |a: &str, b: &str| {
            judge::judge(p, &|k| get(r, a, k), &|k| get(&quiet, b, k)).map_err(|m| (m, false))
        };
        let own = matches!(u.setup.reader, Reader::Own(_));
        // the board alone has to stand every window that a disturbance is compared with
        if r.level <= 0.0 || own {
            let mut j = of("", at)?;
            for (at, _) in u.windows().iter().filter(|_| !own) {
                let next = of(at, at)?;
                if j.ok && !next.ok {
                    j = next;
                }
            }
            return Ok(j);
        }
        // a run that ends too early is no pass; both have to be long enough
        let longest = (all.entry(&quiet)).map_or(0, |q| long(u, q).min(long(u, e)));
        // what any of them recorded counts, also when the board looked calm at the end of a shorter one
        let read = |k: u8| of(&length(k), &format!("{}{at}", length(k)));
        if let Some(bad) = (0..=longest).filter_map(|k| read(k).ok()).find(|j| !j.ok) {
            return Ok(bad);
        }
        let mut why = String::new();
        for k in 0..=longest {
            let own = length(k);
            let at = format!("{own}{at}");
            let j = of(&own, &at)?;
            match judge::end(p, u.setup.lasts, &|k| get(r, &own, k), &|k| {
                get(&quiet, &at, k)
            }) {
                End::Rests => return Ok(j),
                End::Moves(m) => why = m,
                End::Never(m) => return Err((m, false)),
            }
        }
        Err((why, true))
    }

    /// The board does not rest at the end of this run, and a longer one would say more.
    fn moves(&self, r: &Run, all: &Results) -> bool {
        let u = &self.units[r.unit];
        let e = all.entry(r).filter(|e| e.status == Status::Ok.name());
        let (Some(e), true) = (e, r.level > 0.0 && u.way.is_none()) else {
            return false;
        };
        let at = u.window(r);
        (u.passes.iter()).any(|p| self.pulse(p, r, (e, &at), all).is_err_and(|x| x.1))
    }

    /// What a run with a tone reads against `p`, whether it can be trusted or not. `quiet`: the board
    /// without the disturbance.
    pub fn reads(&self, p: &Pass, r: &Run, quiet: &Run, all: &Results) -> Result<Judged, String> {
        let get = |r: &Run, k: &str| all.number(r, &format!("pass.{}.{k}", p.name));
        // a number that is missing is no smaller error
        let off = match p.sample.filter(|_| r.level > 0.0) {
            Some(_) => {
                get(r, "alias")?;
                let q = get(quiet, "mean")?;
                let off = super::sample::error(p, &|k| get(r, k).ok(), q);
                Some(q + off.ok_or(judge::MISSING)?)
            }
            None => None,
        };
        // over the modulation the mean that is farthest from the quiet board counts
        let far = |k: &str| match (k, get(r, "mean_low"), get(r, "mean_high")) {
            ("mean", ..) if off.is_some() => off.ok_or(judge::MISSING.into()),
            ("mean", Ok(a), Ok(b)) => Ok(tone::farther(a, b, get(quiet, "mean")?)),
            _ => get(r, k),
        };
        judge::judge(p, &far, &|k| get(quiet, k))
    }

    /// Whether the numbers of a run with a tone can be trusted for `p`; `Err`: why not. `quiet`:
    /// the board without the disturbance.
    pub fn sure(
        &self,
        p: &Pass,
        r: &Run,
        e: &Entry,
        quiet: &Run,
        all: &Results,
    ) -> Result<(), String> {
        let Some(n) = tone::doubt(&e.notices).filter(|_| r.level > 0.0) else {
            return Ok(());
        };
        if !tone::endless(n) {
            return match all.agreed.contains_key(&e.run) {
                true => Ok(()),
                false => Err(n.into()),
            };
        }
        let passes = self.reads(p, r, quiet, all).is_ok_and(|j| j.ok);
        let more = match &self.units[r.unit].setup.reader {
            Reader::Tone(t) => t.remedy(),
            _ => String::new(),
        };
        let quiet = all.number(quiet, &format!("pass.{}.mean", p.name))?;
        tone::settled(
            p,
            &tone::Outcome(e),
            &|k| pass_value(e, p, k),
            quiet,
            passes,
            &more,
        )
    }

    /// Whether two runs of a unit give the same numbers for every criterion ([`tone::SAME`]).
    pub fn agree(&self, unit: usize, a: &Entry, b: &Entry, quiet: Option<&Entry>) -> bool {
        self.units[unit].passes.iter().all(|p| {
            let q = quiet.and_then(|e| pass_value(e, p, "mean"));
            q.is_some_and(|q| {
                let l = tone::pairs(p, &|k| pass_value(a, p, k), &|k| pass_value(b, p, k), q);
                l.is_some_and(|l| l.iter().all(|x| x.apart() <= tone::SAME))
            })
        })
    }

    /// A run of the board as it is: a variant does not count for the verdict.
    fn own(&self, r: &Run) -> bool {
        self.units[r.unit].variant.is_none()
    }

    /// Whether a limit that breaks in this run makes its test FAIL.
    fn can_fail(&self, r: &Run) -> bool {
        let u = &self.units[r.unit];
        let level = u.levels.is_empty() || u.needed.is_some_and(|n| r.level <= n);
        level && self.own(r) && u.info.verdict != tests::Verdict::Estimate
    }

    /// The largest part of a limit that the run took, 1 is the limit, and whether one is broken; with a tone
    /// also when the numbers are in doubt. `None`: it says nothing.
    fn part(&self, r: &Run, all: &Results) -> Option<(f64, bool)> {
        let u = &self.units[r.unit];
        let parts: Vec<(f64, bool)> = match &u.setup.reader {
            Reader::Own(own) => {
                let e = all.entry(r)?;
                (super::report::readings(Vec::new(), &**own, e, u.info.verdict).iter())
                    .filter_map(|x| {
                        Some((
                            fs_libm::pow(10.0, -x.margin_db? / 20.0),
                            x.word == Word::Fail,
                        ))
                    })
                    .collect()
            }
            _ => (u.passes.iter())
                .filter_map(|p| match &u.setup.reader {
                    Reader::Tone(_) => self.reads(p, r, &r.reference(), all).ok(),
                    _ => self.judged(p, r, all).ok(),
                })
                .map(|j| match j.limit > 0.0 {
                    true => (j.value / j.limit, !j.ok),
                    false => (if j.ok { 0.0 } else { f64::INFINITY }, !j.ok),
                })
                .collect(),
        };
        let broken = parts.iter().any(|x| x.1);
        let most = parts.into_iter().map(|x| x.0).reduce(fs_spec::fmax)?;
        Some((most, broken))
    }

    /// The unit that repeats or checks runs of `unit` in this way.
    pub fn other(&self, unit: usize, way: Way) -> Option<usize> {
        (self.units.iter()).position(|u| u.of == Some(unit) && u.way == Some(way))
    }
}

/// Takes the numbers of a unit from the waves of a run.
fn reader(u: &Unit) -> Arc<dyn WaveReader> {
    match &u.setup.reader {
        Reader::Own(r) => Arc::new(OwnWaves(r.clone())),
        Reader::Pass => Arc::new(PassWaves {
            passes: u.passes.clone(),
            parts: u.parts.clone(),
            start: u.made.starts[0],
            length: u.setup.length,
            tail: u.made.tail,
            grows: u.made.grows,
            asked: u.made.asked,
            windows: u.windows(),
            lasts: u.setup.freqs.first().copied().filter(|_| u.setup.lasts),
            arrives: Arriving::new(u.setup.arrives.as_ref()),
        }),
        Reader::Tone(t) => Arc::new(ToneWaves {
            passes: u.passes.clone(),
            parts: (u.parts.iter())
                .filter_map(|p| PassWaves::stress(p).map(|(i, w)| (p.name.clone(), i, w)))
                .collect(),
            way: u.way.unwrap_or(Way::Steady),
            dwell: t.dwell,
            am: t.am,
            clock: t.clock,
            arrives: Arriving::new(u.setup.arrives.as_ref()),
        }),
    }
}

/// Opens the deck of a unit with the reader it needs.
fn open(u: &Unit, plan: &Plan, so: &StudyOptions, path: &Path) -> Result<Study, StudyError> {
    let mut o = so.clone();
    o.opts.swaps.text = Some(u.made.text.clone().into());
    // every signal is a difference against a ground that swings by the whole disturbance
    o.opts.smooth_all = plan.plane == Some(Plane::Deck);
    // a spectrum needs the area of every spike; a peak in time is better off with the smoothing,
    // which hides that the current of a capacitor alternates after a step of the voltage
    o.opts.unsmoothed = matches!(u.setup.reader, Reader::Own(_));
    o.max_steps = plan.max_steps.or(o.max_steps);
    if u.is_finer() {
        // it is in the deck
        o.opts
            .options
            .retain(|x| x.0 != "reltol" && x.0 != "maxstep");
    }
    // more than a time can hold is no limit
    let limit = |t: f64| std::time::Duration::try_from_secs_f64(t).ok();
    o.time_limit = plan.time_limit.and_then(limit).or(o.time_limit);
    o.reader = Some(reader(u));
    if let (true, Reader::Pass, [turn, ..]) = (u.setup.clocked, &u.setup.reader, &u.setup.turns[..])
    {
        // a little before the first disturbance, as rows are read from there on
        let all = u.made.starts.iter().chain(u.made.turns.iter().flatten());
        let t0 = all.copied().fold(f64::INFINITY, fs_spec::fmin) - 0.01 * turn.every;
        let level = (u.levels.iter().copied().chain(u.needed)).fold(0.0, fs_spec::fmax);
        let acts = [
            ("emc_level", 0.0, level),
            ("emc_sign", 1.0, 1.0),
            ("emc_t0", u.made.starts[0], u.made.starts[0]),
            ("emc_more", 0.0, 0.0),
        ];
        let acts = acts.map(|(n, off, largest)| (n.to_string(), off, largest));
        o.settled = Some(Settled::new(t0, acts.to_vec()));
    }
    Study::open_made(path, o, &front(so))
}

/// A unit from a set-up, its way (and whether the board rests), the reason and its name.
type NewUnit<'a> =
    &'a mut dyn FnMut(&Setup, Option<(Way, bool)>, String, String) -> Result<Unit, String>;

/// The units of a tone: first the one that does the runs of the plan, then those that repeat or
/// check single runs of it in another way.
fn tone_units(
    tone: &tone::Tone,
    s: &mut Setup,
    name: &str,
    unit: NewUnit<'_>,
    trial: impl Fn(&Unit) -> Result<(), String>,
) -> Result<Vec<Unit>, Refuse> {
    let steady = |unit: NewUnit<'_>, s: &Setup, rests, why, name: String| {
        unit(s, Some((Way::Steady, rests)), why, name).map_err(Refuse::Plan)
    };
    if tone.want == Some(Way::Steady) {
        let why = String::new();
        return Ok(vec![steady(unit, s, false, why, name.into())?]);
    }
    let hb = unit(s, Some((Way::Hb, true)), String::new(), name.into()).map_err(Refuse::Plan)?;
    if let Err(why) = trial(&hb) {
        if tone.want == Some(Way::Hb) {
            return Err(Refuse::Plan(format!("method = \"hb\": {why}")));
        }
        if tone.all {
            return Err(Refuse::NotYet(format!(
                "{why}, and .tran at the {} frequencies of the standard, up to {}, would take days: \
                 name the frequencies, freq = [\"1meg\", \"30meg\"]",
                s.freqs.len(),
                eng_fmt(s.freqs.last().copied().unwrap_or(0.0), "Hz")
            )));
        }
        s.notes.push(format!(
            "computed by .tran ... steady: {why}; there is no second method that checks it"
        ));
        return Ok(vec![steady(unit, s, false, why, name.into())?]);
    }
    let mut v = vec![hb];
    v.push(steady(
        unit,
        s,
        true,
        String::new(),
        format!("{name}/tran"),
    )?);
    if tone.am {
        let n = format!("{name}/modulation");
        v.push(unit(s, Some((Way::HbAm, true)), String::new(), n).map_err(Refuse::Plan)?);
    }
    Ok(v)
}

/// Whether `.hb` takes the circuit and gives the signals of the criteria: one run without the
/// disturbance.
fn trial(u: &Unit, plan: &Plan, so: &StudyOptions, path: &Path) -> Result<(), String> {
    let study = open(u, plan, so, path).map_err(|e| tone::why_not(&e.message()))?;
    let set = |target: &str, v: f64| Override {
        target: target.into(),
        op: Op::Set(v),
    };
    let mut overrides = vec![
        set("emc_level", 0.0),
        set("emc_freq", u.setup.freqs[0]),
        set("emc_order", f64::from(ORDERS[0])),
    ];
    overrides.extend(plan.base.iter().map(|(n, v)| set(n, *v)));
    if let Some(v) = u.variant {
        overrides.extend(plan.variants[v].values.iter().map(|(n, v)| set(n, *v)));
    }
    let spec = RunSpec {
        index: 0,
        overrides,
        point: None,
    };
    let r = (study.full(&spec, None, None, None)).map_err(|e| e.message())?;
    if r.status != Status::Ok {
        return Err(tone::why_not(&r.reason));
    }
    let values = r.points.iter().flat_map(|p| &p.values);
    for (_, v) in values.filter(|v| v.0.starts_with("pass.")) {
        match v {
            // a name that does not exist is found by the first run
            Err(m) if !m.ends_with(NO_COLUMN) => return Err(tone::why_not(m)),
            _ => {}
        }
    }
    Ok(())
}

/// The levels of a test, and the one the board has to stand.
fn levels(
    kind: &dyn tests::TestType,
    port: &Port,
    t: &Test,
) -> Result<(Vec<f64>, Option<f64>), String> {
    let table = kind.levels_of(port, t);
    let (mut v, mut needed) = (t.levels.clone(), t.needed);
    if let Some(n) = t.level {
        let Some(l) = table.iter().find(|l| l.0 == n) else {
            let all: Vec<String> = table.iter().map(|l| l.0.to_string()).collect();
            return Err(match all.is_empty() {
                true => "level: this test has no numbered levels; give levels".into(),
                false => format!("level {n}: there are {}", all.join(", ")),
            });
        };
        // the lower ones too: a board can fail at a low level and stand a high one
        v = table.iter().filter(|l| l.0 <= n).map(|l| l.1).collect();
        v.sort_by(f64::total_cmp);
        needed = needed.or(Some(l.1));
        if let Some(n) = needed.filter(|n| !v.contains(n)) {
            v.push(n);
            v.sort_by(f64::total_cmp);
        }
    }
    if kind.info().group == Group::Immunity && v.is_empty() {
        return Err("levels = [...] or level = N is missing".into());
    }
    if kind.info().group == Group::Emission && !v.is_empty() {
        return Err("an emission test has no levels".into());
    }
    let most = v.last().copied();
    Ok((v, needed.or(most)))
}

/// The runs of one unit.
fn grid(i: usize, u: &Unit, conditions: usize, quiet: &mut Vec<Run>, rest: &mut Vec<Run>) {
    let some = |n: usize| -> Vec<Option<usize>> {
        match n {
            0 => vec![None],
            n => (0..n).map(Some).collect(),
        }
    };
    let phases = some(u.setup.phases.len());
    let freqs = some(u.setup.freqs.len());
    let signs = if u.setup.signs.is_empty() {
        vec![1.0]
    } else {
        u.setup.signs.clone()
    };
    let run = |level, sign, phase, (freq, turn): (Option<usize>, _), condition| Run {
        unit: i,
        level,
        sign,
        phase,
        turn,
        freq: freq.map(|f| u.setup.freqs[f]),
        condition,
        order: None,
        long: 0,
    };
    for condition in 0..conditions {
        for &phase in &phases {
            if u.levels.is_empty() {
                rest.extend(
                    freqs
                        .iter()
                        .map(|&f| run(0.0, 1.0, phase, (f, None), condition)),
                );
                continue;
            }
            quiet.push(run(0.0, 1.0, phase, (None, None), condition));
            for &f in &freqs {
                let turns = u.turn(f.map(|f| u.setup.freqs[f]));
                let turns = some(turns.map_or(0, |t| u.setup.turns[t].phases.len()));
                for &l in &u.levels {
                    for &t in &turns {
                        let one = |&s| run(l, s, phase, (f, t), condition);
                        rest.extend(signs.iter().map(one));
                    }
                }
            }
        }
    }
}

/// The parts of the board at a port whose current and power are reported.
fn parts_at(top: &Top, port: &Port) -> Vec<AtPort> {
    let outside = |n: &str| {
        let mut l = port.outside.iter().flatten();
        l.any(|o| o.eq_ignore_ascii_case(n))
    };
    let current = |p: &Part| match (p.name.strip_prefix('x'), &p.ports[..]) {
        // a protection diode is often a subcircuit
        (Some(n), [first, _]) => Some(format!("Ix({n}:{first})")),
        (Some(_), _) => None,
        _ => (p.name.starts_with(['r', 'c', 'l', 'd'])).then(|| format!("I({})", p.name)),
    };
    (top.parts.iter())
        .filter(|p| at_port(p, port) && !outside(&p.name) && !ours(&p.name))
        .filter_map(|p| {
            let [a, b] = &p.nodes[..] else { return None };
            Some(AtPort {
                name: p.name.clone(),
                nodes: [a.clone(), b.clone()],
                current: current(p)?,
            })
        })
        .collect()
}

fn at_port(p: &Part, port: &Port) -> bool {
    let on = |n: &String| port.wires.iter().any(|w| w.eq_ignore_ascii_case(n));
    p.nodes.iter().any(on)
}

/// A part of a test network.
pub fn ours(name: &str) -> bool {
    name.get(1..).is_some_and(|n| n.starts_with("emc_"))
}

/// [`parts_at`] with what the variant adds and takes out, read from the deck it made. A part it
/// adds at the port that cannot be reported is named in `notes`.
fn parts_of(
    (board, port): (&Top, &Port),
    variant: Option<&Variant>,
    made: &Made,
    (path, fo): (&Path, &FrontOptions),
    notes: &mut Vec<String>,
) -> Vec<AtPort> {
    if variant.is_none_or(|v| v.add.is_empty() && v.remove.is_empty()) {
        return parts_at(board, port);
    }
    let mut fo = fo.clone();
    fo.swaps.text = Some(made.text.clone().into());
    // a deck with an error is reported when it is opened
    let Ok(new) = top(path, &fo) else {
        return parts_at(board, port);
    };
    let parts = parts_at(&new, port);
    let old = |p: &Part| board.parts.iter().any(|b| b.name == p.name);
    let left = (new.parts.iter())
        .filter(|p| at_port(p, port) && !ours(&p.name) && !old(p))
        .filter(|p| !parts.iter().any(|x| x.name == p.name));
    notes.extend(left.map(|p| {
        format!(
            "{} of the variant is at the port, but its peak current and energy are not listed \
             (only for R, C, L, D and subcircuits with two pins)",
            p.name.to_uppercase()
        )
    }));
    parts
}

/// [`deck::blocked`] for a test that acts on the lines of a port.
fn blocked(
    info: &Info,
    (plan, port): (&Plan, &Port),
    setup: &Setup,
    made: &Made,
    (path, fo): (&Path, &FrontOptions),
) -> Option<String> {
    // the cards of a user can act anywhere
    let lines = setup.split || !setup.into.is_empty();
    if info.group != Group::Immunity || !lines || info.name == "own" {
        return None;
    }
    let mut fo = fo.clone();
    fo.swaps.text = Some(made.text.clone().into());
    // a deck with an error is reported when it is opened
    let c = Source::open(path, &fo).ok()?.circuit(0).0;
    deck::blocked(
        &c,
        (port, plan.plane),
        setup,
        port.outside.as_deref().unwrap_or(&[]),
    )
}

/// The start of the disturbance in this run.
fn start(set: &[Applied], first: f64) -> f64 {
    (set.iter().find(|a| a.slot.to_string() == "emc_t0")).map_or(first, |a| a.value)
}

/// Reads the criteria of the plan and the stress of the parts at the port.
#[derive(Debug)]
struct PassWaves {
    passes: Vec<Pass>,
    parts: Vec<AtPort>,
    start: f64,
    length: f64,
    tail: f64,
    /// [`Made::grows`].
    grows: f64,
    /// [`Made::asked`].
    asked: f64,
    /// Where the run without a disturbance is read besides: [`Unit::windows`].
    windows: Vec<(String, f64)>,
    /// The frequency of a disturbance that lasts to the end of the run, if the run does not name it.
    lasts: Option<f64>,
    arrives: Arriving,
}

impl PassWaves {
    fn stress(part: &AtPort) -> Option<(Signal, Signal)> {
        let ([a, b], i) = (&part.nodes, &part.current);
        let p = Signal::parse(&format!("V({a},{b})*{i}")).ok()?;
        Some((Signal::parse(i).ok()?, p))
    }

    /// The criteria, and whether the disturbance arrives, from `start` on; in a run that was made `long`er
    /// for every length. `freq`: of a disturbance that lasts.
    fn from(
        &self,
        (start, freq): (f64, Option<f64>),
        long: u8,
        t: &[f64],
        col: Columns<'_>,
    ) -> Vec<(String, Value)> {
        let (w, until) = self.window(start);
        let mut out: Vec<(String, Value)> = Vec::new();
        for k in 0..=long {
            let end = w.end + self.tail + deck::more(self.grows, k);
            let mean = if k == 0 { w.end + self.asked } else { end };
            // three times whole periods of what lasts, as many as there are
            let rest = freq.map_or(w.end, |f| {
                end - 3.0 * ((end - start) * f / 3.0 + 1e-6).floor() / f
            });
            let v = self.passes.iter().flat_map(|p| {
                let v = judge::read(p, t, w, Until { end, mean, rest }, col);
                v.into_iter().chain(finer::extremes(p, t, (w, end), col))
            });
            out.extend(v.map(|(n, x)| (length(k) + &n, x)));
        }
        let (from, to) = (
            t.partition_point(|t| *t < start),
            t.partition_point(|t| *t <= until),
        );
        out.extend(self.arrives.values(&|s| {
            let y = s.values(t.len(), col).ok()?;
            let y = y.get(from..to)?;
            let (low, high) = (y.iter()).fold((f64::INFINITY, f64::NEG_INFINITY), |s, &y| {
                (fs_spec::fmin(s.0, y), fs_spec::fmax(s.1, y))
            });
            let way = y.windows(2).map(|w| (w[1] - w[0]).abs()).sum();
            Some((high - low, way))
        }));
        out
    }

    /// The time of the disturbance, and until when a run counts.
    fn window(&self, start: f64) -> (Window, f64) {
        let end = start + self.length;
        (Window { start, end }, end + self.tail)
    }
}

impl WaveReader for PassWaves {
    fn columns(&self) -> Vec<String> {
        let own = self.passes.iter().flat_map(|p| p.signal.columns());
        let parts = (self.parts.iter())
            .filter_map(PassWaves::stress)
            .flat_map(|s| s.1.columns());
        let mut v: Vec<String> = own.chain(parts).chain(self.arrives.columns()).collect();
        v.sort();
        v.dedup();
        v
    }

    fn read(&self, set: &[Applied], t: &[f64], col: Columns<'_>, _: bool) -> Vec<(String, Value)> {
        let start = start(set, self.start);
        let all = param(set, "emc_more").unwrap_or(0.0);
        let long = (1..=LONGEST)
            .rev()
            .find(|k| all > 0.999 * deck::more(self.grows, *k));
        let long = long.unwrap_or(0);
        let freq = self.lasts.map(|f| param(set, "emc_freq").unwrap_or(f));
        let mut out = self.from((start, freq), long, t, col);
        if param(set, "emc_level").is_none_or(|l| l <= 0.0) {
            for (at, start) in &self.windows {
                let v = self.from((*start, freq), long, t, col);
                // the length first, then the window
                out.extend(v.into_iter().map(|(n, x)| match n.split_once(".pass.") {
                    Some((l, k)) if l.starts_with("long") => (format!("{l}.{at}pass.{k}"), x),
                    _ => (format!("{at}{n}"), x),
                }));
            }
        }
        let (w, until) = self.window(start);
        for (part, (i, p)) in (self.parts.iter()).filter_map(|p| Some((p, PassWaves::stress(p)?))) {
            // a part whose current is not recorded is left out
            let (Ok(i), Ok(p)) = (i.values(t.len(), col), p.values(t.len(), col)) else {
                continue;
            };
            let Some((peak, energy)) = judge::stress(t, &i, &p, w, until) else {
                continue;
            };
            let mut put = |k: &str, v: f64| {
                out.push((format!("stress.{}.{k}", part.name), Ok(Num::R(v))));
            };
            put("peak", peak);
            // what a coil or a capacitor takes it gives back
            if part.name.starts_with(['r', 'd', 'x']) {
                put("energy", energy);
            }
        }
        out
    }
}

#[derive(Debug)]
struct OwnWaves(Arc<dyn OwnReader>);

impl WaveReader for OwnWaves {
    fn columns(&self) -> Vec<String> {
        (self.0.signals().iter())
            .filter_map(|s| Signal::parse(s).ok())
            .flat_map(|s| s.columns())
            .collect()
    }

    fn read(&self, _: &[Applied], t: &[f64], col: Columns<'_>, _: bool) -> Vec<(String, Value)> {
        let y: Result<Vec<Vec<f64>>, String> = (self.0.signals().iter())
            .map(|s| Signal::parse(s)?.values(t.len(), col))
            .collect();
        match y.and_then(|y| self.0.read(t, &y)) {
            Ok(v) => v.into_iter().map(|(n, x)| (n, Ok(Num::R(x)))).collect(),
            Err(m) => vec![("error".into(), Err(m))],
        }
    }
}

/// Every run that was done, in order.
#[derive(Clone, Debug, Default)]
pub struct Results {
    pub runs: Vec<(Run, Entry)>,
    /// Key of a run -> its place.
    index: BTreeMap<String, usize>,
    /// Numbers of runs that were in doubt and have been repeated in another way.
    pub replaced: Vec<u64>,
    /// A `.hb` with a WARNING that the run with fewer harmonics, given by its number, agrees with
    /// in all criteria ([`Prepared::agree`]).
    pub agreed: BTreeMap<u64, u64>,
    /// Runs with a peak near its limit, by number, and their finer repeats.
    pub finer: BTreeMap<u64, finer::Second>,
}

/// The levels are compared by their bits.
fn key(r: &Run) -> String {
    let b = |v: f64| v.to_bits();
    format!(
        "{} {} {} {:?} {:?} {:?} {}",
        r.unit,
        b(r.level),
        b(r.sign),
        r.phase,
        r.turn,
        r.freq.map(b),
        r.condition
    ) + &r.order.map_or(String::new(), |o| format!(" {o}"))
        + &(1..=r.long).map(|_| " longer").collect::<String>()
}

impl Results {
    fn push(&mut self, r: Run, e: Entry) {
        self.index.insert(key(&r), self.runs.len());
        self.runs.push((r, e));
    }
    /// The run at place `i` counts for `r` from now on.
    fn instead(&mut self, r: &Run, i: usize) {
        if let Some(old) = self.index.insert(key(r), i) {
            self.replaced.push(self.runs[old].1.run);
        }
    }
    /// The runs of the plan and of the searches that belong to `units`, each with the result that
    /// counts for it.
    pub fn of(&self, units: &[usize]) -> Vec<(&Run, &Entry)> {
        (self.runs.iter())
            .filter(|r| units.contains(&r.0.unit) && r.0.order.is_none() && r.0.long == 0)
            .map(|r| (&r.0, self.entry(&r.0).unwrap_or(&r.1)))
            .collect()
    }
    /// The run with the number `n`.
    pub fn number_of(&self, n: u64) -> Option<&(Run, Entry)> {
        self.runs.iter().find(|r| r.1.run == n)
    }
    pub fn entry(&self, r: &Run) -> Option<&Entry> {
        self.index.get(&key(r)).map(|&i| &self.runs[i].1)
    }
    pub(super) fn number(&self, r: &Run, name: &str) -> Result<f64, String> {
        let e = self
            .entry(r)
            .ok_or("the run it is compared with is missing")?;
        match value(e, name) {
            Some(Ok(v)) => Ok(v.re()),
            Some(Err(m)) => Err(m.clone()),
            None => Err(MISSING.into()),
        }
    }
}

/// A value of a run by its name.
pub fn value<'a>(e: &'a Entry, name: &str) -> Option<&'a Value> {
    let p = e.points.first()?;
    p.values.iter().find(|v| v.0 == name).map(|v| &v.1)
}

/// A number of a run for the criterion `p`.
pub fn pass_value(e: &Entry, p: &Pass, k: &str) -> Option<f64> {
    match value(e, &format!("pass.{}.{k}", p.name)) {
        Some(Ok(v)) => Some(v.re()),
        _ => None,
    }
}

/// The board without a disturbance is not as it has to be, so that nothing else ran.
#[derive(Clone, Debug, PartialEq)]
pub struct Broken {
    /// It breaks a criterion; else a run gave no result.
    pub fails: bool,
    pub text: String,
}

/// What the runs gave.
#[derive(Clone, Debug, Default)]
pub struct Done {
    pub results: Results,
    /// Runs taken from an earlier start.
    pub taken: usize,
    pub broken: Option<Broken>,
    pub notices: Vec<String>,
    pub checks: Vec<Check>,
    /// With `--tune`: how far the list went.
    pub tune: Option<Tune>,
}

/// A run of the plan computed in a second way.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Check {
    /// Numbers of the two runs.
    pub first: u64,
    pub second: u64,
    /// The same as `second` with fewer harmonics, when both warn.
    pub before: Option<u64>,
    pub way: Way,
}

/// What a journal belongs to.
pub fn header(
    p: &Prepared,
    file: &[u8],
    so: &StudyOptions,
    o: &Options,
) -> Result<Header, Failure> {
    let mut h = Header::new("emc");
    h.file(&p.plan.name, file);
    h.deck_inputs(&p.plan.dir, &p.plan.deck_path(), &so.opts)
        .map_err(|e| Failure::new(exit::IO, e))?;
    for f in p.plan.variants.iter().flat_map(|v| &v.files) {
        // one that is not found is an error of the deck later
        if let Ok(b) = std::fs::read(f) {
            let name = f.file_name().unwrap_or_default().to_string_lossy();
            h.file(&format!("variant {name}"), &b);
        }
    }
    for t in &p.plan.tests {
        let mut names = Vec::new();
        if let Some(Data::Text(s)) = t.keys.get("limits").map(|n| &n.data) {
            names.extend(own_file(&p.plan.dir, s).map(|_| s.trim()));
        }
        if let Some(n) = t.keys.get("curves") {
            files(n, &mut names);
        }
        for s in names {
            if let Ok(b) = std::fs::read(p.plan.dir.join(s)) {
                h.file(s, &b);
            }
        }
    }
    h.engine_options(&so.opts);
    if !o.only.is_empty() {
        h.option("only", o.only.join(","));
    }
    if let Some(p) = &o.port {
        h.option("port", p);
    }
    if let (None, Some(m)) = (p.plan.max_steps, so.max_steps) {
        h.option("max_steps", m);
    }
    Ok(h)
}

struct Driver<'a> {
    p: &'a Prepared,
    so: &'a StudyOptions,
    journal: Option<Journal>,
    cancel: Option<&'a AtomicBool>,
    done: Done,
}

impl Driver<'_> {
    /// The runs after which the board does not rest again, longer, with the quiet ones they belong to.
    fn run_longer(&mut self, runs: &[Run]) -> Result<(), Failure> {
        for long in 1..=LONGEST {
            let p = self.p;
            let late: Vec<&Run> = (runs.iter())
                .filter(|r| p.moves(r, &self.done.results))
                .collect();
            let mut again: Vec<Run> = Vec::new();
            for r in late
                .iter()
                .map(|r| r.reference())
                .chain(late.iter().map(|r| (*r).clone()))
            {
                let is_long = |e: &Entry| self::long(&p.units[r.unit], e) >= long;
                let there = self.done.results.entry(&r).is_some_and(is_long);
                if !there && !again.contains(&r) {
                    again.push(r);
                }
            }
            if again.is_empty() {
                return Ok(());
            }
            let first = self.done.results.runs.len();
            let next: Vec<Run> = (again.iter()).map(|r| Run { long, ..r.clone() }).collect();
            self.run(&next)?;
            for (i, r) in again.iter().enumerate() {
                // it has all numbers of the shorter one; one that failed takes nothing away
                if self.done.results.runs[first + i].1.status == Status::Ok.name() {
                    self.done.results.instead(r, first + i);
                }
            }
        }
        Ok(())
    }

    /// Those of `runs` whose peak is near its limit once more, finer.
    fn run_finer(&mut self, runs: &[Run]) -> Result<(), Failure> {
        let (p, all) = (self.p, &self.done.results);
        let (first, next): (Vec<u64>, Vec<Run>) = (runs.iter())
            .filter_map(|r| Some((all.entry(r)?.run, p.second_look(r, all)?)))
            .unzip();
        let at = all.runs.len();
        self.run(&next)?;
        let all = &mut self.done.results;
        let new = all.runs[at..].iter().map(|x| p.second(&x.1));
        all.finer.extend(first.into_iter().zip(new));
        Ok(())
    }

    /// Does the runs; one whose board does not rest at its end again and longer, one whose peak is near its
    /// limit again and finer, a tone whose result is in
    /// doubt again with more harmonics, then by `.tran`.
    fn run_sure(&mut self, runs: &[Run]) -> Result<(), Failure> {
        self.run(runs)?;
        self.sure(runs)
    }

    /// What `runs`, which are done, need besides.
    fn sure(&mut self, runs: &[Run]) -> Result<(), Failure> {
        self.run_longer(runs)?;
        self.run_finer(runs)?;
        for step in 1..=ORDERS.len() {
            let again: Vec<(Run, Run)> = (runs.iter())
                .filter(|r| r.level > 0.0 && self.p.units[r.unit].way == Some(Way::Hb))
                .filter_map(|r| {
                    let e = self.done.results.entry(r)?;
                    if self.done.results.agreed.contains_key(&e.run) {
                        return None;
                    }
                    // (a run that is `.tran` by now is the last way)
                    let u = &self.p.units[r.unit];
                    if e.kind != u.kind {
                        return None;
                    }
                    let failed = e.status != Status::Ok.name();
                    let order = ORDERS
                        .get(step)
                        .filter(|&&o| !tone::too_much(o, u.unknowns));
                    let next = match order {
                        // no solution: more harmonics do not help
                        Some(&o) if !failed => tone::coarse(&e.notices).then(|| Run {
                            order: Some(o),
                            ..r.clone()
                        }),
                        Some(_) => None,
                        None => (failed || tone::doubt(&e.notices).is_some())
                            .then(|| self.p.other(r.unit, Way::Steady))
                            .flatten()
                            .map(|unit| Run { unit, ..r.clone() }),
                    };
                    Some((r.clone(), next?))
                })
                .collect();
            let first = self.done.results.runs.len();
            let next: Vec<Run> = again.iter().map(|x| x.1.clone()).collect();
            self.run(&next)?;
            for (i, (r, by)) in again.iter().enumerate() {
                let all = &mut self.done.results;
                let old = all.entry(r).cloned();
                all.instead(r, first + i);
                // what no criterion reads need not be right
                let (Some(old), new) = (old, &all.runs[first + i].1) else {
                    continue;
                };
                if by.unit == r.unit
                    && new.status == Status::Ok.name()
                    && tone::about_order(&new.notices)
                    && self.p.agree(r.unit, &old, new, all.entry(&r.reference()))
                {
                    let n = new.run;
                    all.agreed.insert(n, old.run);
                }
            }
        }
        Ok(())
    }

    /// The worst case of every tone at every port in the other ways there are.
    fn check(&mut self) -> Result<(), Failure> {
        let report = Report::new(self.p, &self.done);
        let mut todo: Vec<(u64, Run, Way)> = Vec::new();
        let mut before: BTreeMap<u64, u64> = BTreeMap::new();
        for t in report.tests.iter().filter(|t| t.variant.is_none()) {
            let Some(n) = t.worst.and_then(|w| t.rows[w].run) else {
                continue;
            };
            let Some((run, _)) = self.done.results.number_of(n) else {
                continue;
            };
            // a run that is `.tran` already because .hb gave no result has no second method
            let slow = run.freq.is_some_and(|f| f <= tone::AM_LOWEST);
            for way in [Way::Steady, Way::HbAm] {
                if way == Way::HbAm && slow {
                    continue;
                }
                if let Some(unit) = self.p.other(run.unit, way) {
                    let order = None;
                    todo.push((
                        n,
                        Run {
                            unit,
                            order,
                            ..run.clone()
                        },
                        way,
                    ));
                }
            }
        }
        // a limit broken by the second way only at more than the needed level: the levels below, down to one that
        // the board stands by both
        while !todo.is_empty() {
            let from = self.done.checks.len();
            self.check_all(todo, &mut before)?;
            todo = (self.done.checks[from..].iter())
                .filter_map(|c| self.below(c))
                .collect();
        }
        Ok(())
    }

    /// The next lower level that ran, not below the needed one, for the second way of `c` when it breaks a limit.
    fn below(&self, c: &Check) -> Option<(u64, Run, Way)> {
        let (p, all) = (self.p, &self.done.results);
        let (a, b) = (all.number_of(c.first)?, all.number_of(c.second)?);
        let u = &p.units[a.0.unit];
        let quiet = a.0.reference();
        let breaks = |x: &Pass| p.reads(x, &b.0, &quiet, all).is_ok_and(|j| !j.ok);
        let needed = u.needed.unwrap_or(0.0);
        if b.1.status != Status::Ok.name() || !u.passes.iter().any(breaks) {
            return None;
        }
        let case = |r: &Run| Run {
            level: 0.0,
            order: None,
            ..r.clone()
        };
        let (run, e) = (all.of(&[a.0.unit]).into_iter())
            .filter(|(r, _)| case(r) == case(&a.0))
            .filter(|(r, _)| r.level > 0.0 && r.level >= needed && r.level < a.0.level)
            .max_by(|x, y| x.0.level.total_cmp(&y.0.level))?;
        let next = Run {
            level: run.level,
            order: None,
            ..b.0.clone()
        };
        Some((e.run, next, c.way))
    }

    /// Does the runs `todo` of the second ways, with more harmonics where they warn.
    fn check_all(
        &mut self,
        mut todo: Vec<(u64, Run, Way)>,
        before: &mut BTreeMap<u64, u64>,
    ) -> Result<(), Failure> {
        for step in 0..AM_ORDERS.len() {
            let first = self.done.results.runs.len();
            let runs: Vec<Run> = todo.iter().map(|x| x.1.clone()).collect();
            self.run(&runs)?;
            for (i, (n, mut run, way)) in std::mem::take(&mut todo).into_iter().enumerate() {
                let e = &self.done.results.runs[first + i].1;
                let next = AM_ORDERS.get(step + 1).filter(|_| {
                    way == Way::HbAm && e.status == Status::Ok.name() && tone::coarse(&e.notices)
                });
                if let Some(&o) = next {
                    self.done.results.replaced.push(e.run);
                    before.insert(n, e.run);
                    run.order = Some(o);
                    todo.push((n, run, way));
                    continue;
                }
                let second = e.run;
                self.done.checks.push(Check {
                    first: n,
                    second,
                    before: before.get(&n).copied().filter(|_| way == Way::HbAm),
                    way,
                });
            }
        }
        Ok(())
    }

    /// Does the runs, side by side whatever circuit they belong to.
    fn run(&mut self, runs: &[Run]) -> Result<(), Failure> {
        let first = match self.done.tune {
            None => self.done.results.runs.len(),
            // the numbers after the plan stay after it when runs are left out
            Some(_) => self.p.runs.len() + self.done.results.runs.len() - self.planned_runs(),
        };
        let numbers: Vec<usize> = (first..first + runs.len()).collect();
        self.numbered(runs, &numbers, false).map(|_| ())
    }

    /// The same with their numbers. `ends`: nothing after the first run that breaks a limit and can make its
    /// test FAIL counts; its number.
    fn numbered(
        &mut self,
        runs: &[Run],
        numbers: &[usize],
        ends: bool,
    ) -> Result<Option<u64>, Failure> {
        let mut from = 0;
        while let Some(r) = runs.get(from) {
            let Some(e) = self.journal.as_mut().and_then(Journal::next_recorded) else {
                break;
            };
            let j = self.journal.as_ref().expect("it gave a run");
            j.same(&e, &self.p.units[r.unit].kind, None)?;
            self.done.results.push(r.clone(), e);
            self.done.taken += 1;
            from += 1;
        }
        let (runs, numbers) = (&runs[from..], &numbers[from..]);
        let Some(last) = numbers.iter().max() else {
            return Ok(None);
        };
        let p = self.p;
        let ks = numbers.iter().map(|k| *k as u64);
        let so = &finer::limited(p, self.so, ks.zip(runs), &|r| {
            let l = &self.done.results.runs;
            l.iter().rfind(|x| x.0 == *r).map(|x| x.1.clone())
        });
        let specs: Vec<(usize, RunSpec)> = (runs.iter().zip(numbers))
            .map(|(r, k)| {
                let spec = RunSpec {
                    index: *k as u64,
                    overrides: p.overrides(r),
                    point: None,
                };
                (r.unit, spec)
            })
            .collect();
        let bytes: Vec<AtomicU64> = p.units.iter().map(|u| AtomicU64::new(u.bytes)).collect();
        let mut failed: Option<Failure> = None;
        let mut end = None;
        let (results, journal) = (&mut self.done.results, &mut self.journal);
        let name = |i: usize| (runs.get(i)).map(|r| (numbers[i], p.words(r)));
        // the results come in the order of `specs`
        let mut order = runs.iter();
        let result = progress::shown("emc", p.progress, last + 1, &name, |ended| {
            many::run(
                &specs,
                &bytes,
                share(so, self.cancel),
                |unit| p.study(unit, so),
                |r| {
                    if r.status == Status::Internal {
                        let m = format!("run {}: internal error: {}", r.index, r.reason);
                        failed = Some(Failure::new(exit::INTERNAL, m));
                        return ControlFlow::Break(());
                    }
                    let run = order.next().expect("a result for every run");
                    let u = &p.units[run.unit];
                    let steps = r.steps;
                    let mut e = entry(&u.kind, None, Some(run.condition as u64), r);
                    finer::count(u, &mut e, steps);
                    e.alternative = u.variant.map(|v| p.plan.variants[v].name.clone());
                    if let Some(Err(e)) = journal.as_mut().map(|j| j.append(&e)) {
                        failed = Some(e.into());
                        return ControlFlow::Break(());
                    }
                    let k = e.run;
                    results.push(run.clone(), e);
                    if ends && p.can_fail(run) && p.part(run, results).is_some_and(|x| x.1) {
                        end = Some(k);
                        return ControlFlow::Break(());
                    }
                    ended();
                    ControlFlow::Continue(())
                },
            )
        });
        failed.map_or(result.map(|()| end), Err)
    }

    /// The runs `list` of the plan, in this order.
    fn planned(&mut self, list: &[usize], ends: bool) -> Result<Option<u64>, Failure> {
        let runs: Vec<Run> = list.iter().map(|&i| self.p.runs[i].clone()).collect();
        self.numbered(&runs, list, ends)
    }

    /// How many runs of the plan are done.
    fn planned_runs(&self) -> usize {
        let all = self.done.results.runs.iter();
        all.filter(|r| r.1.run < self.p.runs.len() as u64).count()
    }

    /// The runs `list` of the plan in this order, up to the first FAIL. True: there is none.
    fn list(&mut self, mut list: &[usize]) -> Result<bool, Failure> {
        let p = self.p;
        let mut fail = None;
        while let Some(k) = self.planned(list, true)? {
            let r = &p.runs[k as usize];
            let own = matches!(p.units[r.unit].setup.reader, Reader::Own(_));
            if !own && self.fails(r, None) == Some(true) {
                self.run_finer(std::slice::from_ref(r))?;
            }
            if !own && self.fails(r, None) != Some(true) {
                // in doubt: what repeats it says whether this is a FAIL
                self.sure(std::slice::from_ref(r))?;
            }
            if own || self.fails(r, None) == Some(true) {
                fail = Some(k);
                break;
            }
            let at = list.iter().position(|&i| i as u64 == k);
            list = &list[at.map_or(list.len(), |i| i + 1)..];
        }
        let done = self.planned_runs();
        if let Some(t) = &mut self.done.tune {
            (t.fail, t.done) = (fail, done);
        }
        if fail.is_none() {
            // from here on as without --tune, so that the report is the same: the order of the plan, and what
            // repeats a run comes after it
            let mut all = std::mem::take(&mut self.done.results).runs;
            all.retain(|r| r.1.run < p.runs.len() as u64);
            all.sort_by_key(|r| r.1.run);
            (all.into_iter()).for_each(|(r, e)| self.done.results.push(r, e));
        }
        Ok(fail.is_none())
    }

    /// Whether a criterion (the one named, or any) fails in this run; `None`: it says nothing.
    fn fails(&self, r: &Run, only: Option<&str>) -> Option<bool> {
        let mut unknown = false;
        let all = self.p.units[r.unit].passes.iter();
        for p in all.filter(|p| only.is_none_or(|n| p.name == n)) {
            match self.p.judged(p, r, &self.done.results) {
                Ok(j) if !j.ok => return Some(true),
                Ok(_) => {}
                Err(_) => unknown = true,
            }
        }
        (!unknown).then_some(false)
    }

    /// The board without a disturbance. One that fails says more than one without a result.
    fn quiet(&mut self) -> Result<(), Failure> {
        let p = self.p;
        let own = |i: &usize| self.done.tune.is_none() || p.own(&p.runs[*i]);
        let list: Vec<usize> = (0..p.references).filter(own).collect();
        self.planned(&list, false)?;
        let mut open: Option<Broken> = None;
        for r in p.runs[..p.references]
            .iter()
            .filter(|r| p.units[r.unit].variant.is_none())
        {
            let u = &p.units[r.unit];
            let n = self.done.results.entry(r).map_or(0, |e| e.run);
            for pass in &u.passes {
                match p.judged(pass, r, &self.done.results) {
                    Ok(j) if j.ok => {}
                    Ok(j) => {
                        self.done.broken = Some(Broken {
                            fails: true,
                            text: format!(
                                "the board fails without a disturbance, in the set-up {} (run {n}): \
                                 it breaks [pass.{}] ({} {}, allowed {})",
                                u.kind,
                                pass.name,
                                j.what,
                                eng_fmt(j.value, j.unit),
                                eng_fmt(j.limit, j.unit)
                            ),
                        });
                        return Ok(());
                    }
                    Err(m) if m.ends_with(NO_COLUMN) => {
                        return Err(Failure::new(
                            exit::USAGE,
                            format!(
                                "{}: [pass.{}]: {m}: no such node or part, or the deck does not \
                                 save it",
                                p.plan.name, pass.name
                            ),
                        ));
                    }
                    Err(m) if open.is_none() => {
                        open = Some(Broken {
                            fails: false,
                            text: format!(
                                "the run without a disturbance gives no result for [pass.{}], in the \
                                 set-up {} (run {n}): {m}",
                                pass.name, u.kind
                            ),
                        });
                    }
                    Err(_) => {}
                }
            }
        }
        self.done.broken = open;
        Ok(())
    }

    /// The search of the test of `units`, for one criterion or all, if anything fails there.
    fn search(&self, units: Vec<usize>, only: Option<String>) -> Option<Search> {
        let mut runs: Vec<(&Run, Option<bool>)> = Vec::new();
        for (r, _) in self.done.results.of(&units) {
            if r.level > 0.0 {
                runs.push((r, self.fails(r, only.as_deref())));
            }
        }
        let hi = (runs.iter().filter(|r| r.1 == Some(true)))
            .map(|r| r.0.level)
            .min_by(f64::total_cmp)?;
        let cases = (runs.iter())
            .filter(|r| r.0.level == hi && r.1 != Some(false))
            .map(|r| r.0.case())
            .collect();
        let good = |l: f64| runs.iter().all(|r| r.0.level != l || r.1 == Some(false));
        let lo = (runs.iter().map(|r| r.0.level))
            .filter(|l| *l < hi && good(*l))
            .fold(0.0, fs_spec::fmax);
        Some(Search {
            units,
            only,
            cases,
            // 0: no good level below
            levels: Halving::new(lo, hi, Near::Ratio(CLOSE), DIGITS),
        })
    }

    /// All searches of the plan, one level of each per round.
    fn searches(&mut self) -> Result<(), Failure> {
        let p = self.p;
        let mut open: Vec<Search> = (groups(p).into_iter())
            .filter(|g| p.plan.tests[p.units[g[0]].test].search)
            .flat_map(|g| {
                let mut only = vec![None];
                if p.plan.tests[p.units[g[0]].test].each {
                    only.clear();
                    for x in g.iter().flat_map(|&u| &p.units[u].passes) {
                        if !only.contains(&Some(x.name.clone())) {
                            only.push(Some(x.name.clone()));
                        }
                    }
                }
                only.into_iter().map(move |o| (g.clone(), o))
            })
            .filter_map(|(g, only)| self.search(g, only))
            .collect();
        loop {
            // the searches that go on, and their runs
            let next: Vec<Vec<Run>> = open.iter_mut().map(Search::next).collect();
            let mut runs = next.iter();
            open.retain(|_| runs.next().is_some_and(|r| !r.is_empty()));
            if open.is_empty() {
                return Ok(());
            }
            let next: Vec<Vec<Run>> = next.into_iter().filter(|r| !r.is_empty()).collect();
            // two criteria may ask for the same run
            let mut todo: Vec<Run> = Vec::new();
            for r in next.iter().flatten() {
                if self.done.results.entry(r).is_none() && !todo.contains(r) {
                    todo.push(r.clone());
                }
            }
            self.run_sure(&todo)?;
            for (s, runs) in open.iter_mut().zip(&next) {
                let state: Vec<Option<bool>> =
                    (runs.iter().map(|r| self.fails(r, s.only.as_deref()))).collect();
                if !s.take(runs[0].level, &state) {
                    self.done.notices.push(format!(
                        "{}: the search of the lowest failing level{} ended at {}: that run gives \
                         no result",
                        p.place(&p.units[s.units[0]]),
                        (s.only.as_ref()).map_or(String::new(), |n| format!(" of {n}")),
                        runs[0].level
                    ));
                }
            }
        }
    }
}

/// The search of the lowest failing level of one test at one port.
struct Search {
    units: Vec<usize>,
    /// The criterion it is for; `None`: whatever fails first.
    only: Option<String>,
    /// Those that fail at the lowest failing level, and those without a result there: they may fail
    /// even lower.
    cases: Vec<Run>,
    levels: Halving,
}

impl Search {
    /// The runs of the next level; none: the search is over.
    fn next(&mut self) -> Vec<Run> {
        let Some(level) = self.levels.next_level() else {
            return Vec::new();
        };
        (self.cases.iter())
            .map(|c| Run { level, ..c.clone() })
            .collect()
    }

    /// What the cases did at `level`. False: nothing fails and a run has no result, which ends
    /// the search.
    fn take(&mut self, level: f64, state: &[Option<bool>]) -> bool {
        let bad = if state.contains(&Some(true)) {
            let mut s = state.iter();
            self.cases.retain(|_| s.next() != Some(&Some(false)));
            Some(true)
        } else if state.contains(&None) {
            None
        } else {
            Some(false)
        };
        self.levels.take(level, bad);
        bad.is_some()
    }
}

/// Does the runs of the plan.
pub fn run(
    p: &Prepared,
    so: &StudyOptions,
    journal: Option<Journal>,
    cancel: Option<&AtomicBool>,
) -> Result<Done, Failure> {
    let mut d = Driver {
        p,
        so,
        journal,
        cancel,
        done: Done::default(),
    };
    d.quiet()?;
    if d.done.broken.is_none() {
        d.run_sure(&p.runs[p.references..])?;
        d.searches()?;
        d.check()?;
        if d.journal.as_ref().is_some_and(|j| j.recorded() > 0) {
            let m = "the journal has more runs than this plan; --restart starts over";
            return Err(Failure::new(exit::IO, m));
        }
    }
    Ok(d.done)
}

/// `--tune`: the runs the verdict rests on, in the order of their margins in the runs `last` of an earlier
/// test, up to the first FAIL. What compares or repeats runs comes at the end, as always.
pub fn tuned(
    p: &Prepared,
    so: &StudyOptions,
    last: &[Entry],
    cancel: Option<&AtomicBool>,
) -> Result<Done, Failure> {
    let own: Vec<usize> = (0..p.runs.len()).filter(|&i| p.own(&p.runs[i])).collect();
    let names: Vec<&str> = p.plan.variants.iter().map(|v| &*v.name).collect();
    let old = earlier(p, last);
    let parts: Vec<_> = (own.iter().filter(|&&i| i >= p.references))
        .map(|&i| {
            (
                i,
                p.can_fail(&p.runs[i]),
                p.part(&p.runs[i], &old).map(|x| x.0),
            )
        })
        .collect();
    let tune = Tune {
        of: own.len(),
        left_out: match names.is_empty() {
            true => String::new(),
            false => format!("[variant.{}]", names.join("], [variant.")),
        },
        sorted: parts.iter().any(|x| x.2.is_some()),
        ..Tune::default()
    };
    let mut d = Driver {
        p,
        so,
        journal: None,
        cancel,
        done: Done {
            tune: Some(tune),
            ..Done::default()
        },
    };
    d.quiet()?;
    if d.done.broken.is_none() && d.list(&tune::sort(parts))? {
        let rest: Vec<Run> = (own.iter().filter(|&&i| i >= p.references))
            .map(|&i| p.runs[i].clone())
            .collect();
        d.sure(&rest)?;
        d.searches()?;
        d.check()?;
    }
    Ok(d.done)
}

/// The runs of this plan with what the runs `last` of the same numbers and tests gave.
fn earlier(p: &Prepared, last: &[Entry]) -> Results {
    let mut all = Results::default();
    for (i, r) in p.runs.iter().enumerate() {
        if let Some(e) = tune::find(last, i, &p.units[r.unit].kind) {
            all.push(r.clone(), e.clone());
        }
    }
    all
}

/// The units of each test at each port, per variant, in the order of the plan.
pub fn groups(p: &Prepared) -> Vec<Vec<usize>> {
    let of = |u: &Unit| (u.variant, u.test, u.port);
    let mut v: Vec<Vec<usize>> = Vec::new();
    for (i, u) in p.units.iter().enumerate().filter(|u| u.1.of.is_none()) {
        match v.last_mut() {
            Some(l) if of(&p.units[l[0]]) == of(u) => l.push(i),
            _ => v.push(vec![i]),
        }
    }
    v
}

/// The run number `k`: from the plan, or from the search as the journal has it.
pub fn find(p: &Prepared, k: u64, recorded: &[Entry]) -> Result<Run, Failure> {
    let i = usize::try_from(k).unwrap_or(usize::MAX);
    if let Some(r) = p.runs.get(i) {
        return Ok(r.clone());
    }
    let none = || {
        let m = format!(
            "there is no run {k}: the plan has {} (from 0), and a search adds more once it ran",
            p.runs.len()
        );
        Failure::new(exit::USAGE, m)
    };
    let e = recorded.iter().find(|e| e.run == k).ok_or_else(none)?;
    let get = |n: &str| e.set.iter().find(|s| s.0 == n).map(|s| s.1);
    let unit = (p.units.iter())
        .position(|u| {
            let v = u.variant.map(|v| &p.plan.variants[v].name);
            u.kind == e.kind && v == e.alternative.as_ref()
        })
        .ok_or_else(none)?;
    let u = &p.units[unit];
    let near = |x: f64, y: f64| (x - y).abs() <= 1e-12 * y.abs();
    let level = get("emc_level").ok_or_else(none)?;
    let turn = u.turn(get("emc_freq")).filter(|_| level > 0.0);
    Ok(Run {
        unit,
        level,
        sign: get("emc_sign").unwrap_or(1.0),
        phase: (!u.setup.phases.is_empty())
            .then(|| get("emc_t0"))
            .flatten()
            .and_then(|t| u.made.starts.iter().position(|s| near(t, *s))),
        turn: turn.and_then(|t| {
            let t0 = get("emc_t0")?;
            u.made.turns[t].iter().position(|s| near(t0, *s))
        }),
        freq: get("emc_freq"),
        condition: e.condition.unwrap_or(0) as usize,
        order: get("emc_order")
            .map(|o| o as u32)
            .filter(|o| *o != ORDERS[0]),
        long: long(u, e),
    })
}

/// Repeats a run with its files; the values must be those of `old`.
pub fn repeat(
    p: &Prepared,
    so: &StudyOptions,
    (k, r): (u64, &Run),
    raw: &Path,
    old: Option<&Entry>,
) -> Result<Entry, Failure> {
    let study = p.study(r.unit, so)?;
    let spec = RunSpec {
        index: k,
        overrides: p.overrides(r),
        point: None,
    };
    let log = raw.with_extension("log");
    let got = study.full(&spec, Some(raw), Some(&log), None)?;
    let steps = got.steps;
    let mut e = entry(&p.units[r.unit].kind, None, Some(r.condition as u64), got);
    finer::count(&p.units[r.unit], &mut e, steps);
    e.alternative = (p.units[r.unit].variant).map(|v| p.plan.variants[v].name.clone());
    if old.is_some_and(|o| o.to_line() != e.to_line()) {
        return Err(Failure::new(
            exit::INTERNAL,
            format!("run {k} differs from its first time"),
        ));
    }
    Ok(e)
}

/// The deck of a run with its level typed in.
pub fn typed(p: &Prepared, so: &StudyOptions, k: u64, r: &Run) -> Result<Vec<u8>, Failure> {
    let spec = RunSpec {
        index: k,
        overrides: p.overrides(r),
        point: None,
    };
    let note = format!("run {k} of {}: made by fastspice emc --deck", p.plan.name);
    (p.study(r.unit, so)?.typed(&spec, &note)).map_err(|e| {
        Failure::new(
            e.exit_code(),
            format!("run {k} as a deck:\n{}", e.message()),
        )
    })
}

/// The waves of a run for a test that reads itself.
pub struct Read {
    pub t: Vec<f64>,
    /// [`OwnReader::signals`].
    pub y: Vec<Vec<f64>>,
    pub cols: Vec<(String, Vec<f64>)>,
}

/// The run with the values `set`: what `reader` needs, and the columns `more`.
pub fn read_run(
    study: &Study,
    reader: &dyn OwnReader,
    set: Vec<Override>,
    more: &[String],
) -> Result<Read, String> {
    let names = columns(reader, more)?;
    let spec = RunSpec {
        index: 0,
        overrides: set,
        point: None,
    };
    let (t, cols) = study.waves(&spec, &names).map_err(|e| e.message())?;
    let col = |n: &str| cols.iter().find(|c| c.0 == n).map(|c| c.1.clone());
    let y = (reader.signals().iter())
        .map(|s| Signal::parse(s)?.values(t.len(), &col))
        .collect::<Result<_, _>>()?;
    Ok(Read { t, y, cols })
}

/// The columns that `reader` needs, and `more`.
pub fn columns(reader: &dyn OwnReader, more: &[String]) -> Result<Vec<String>, String> {
    let mut names = more.to_vec();
    for s in reader.signals() {
        names.extend(Signal::parse(&s)?.columns());
    }
    names.sort();
    names.dedup();
    Ok(names)
}

/// The signals `names` of a run.
pub fn waves(p: &Prepared, so: &StudyOptions, r: &Run, names: &[String]) -> Result<Waves, Failure> {
    let spec = RunSpec {
        index: 0,
        overrides: p.overrides(r),
        point: None,
    };
    Ok(p.study(r.unit, so)?.waves(&spec, names)?)
}

#[cfg(test)]
mod test {
    use super::*;

    /// 100 good, 1000 bad for both signs; at 550 the one fails and the other gives no result: that
    /// one can fail at 150 all the same, so both go on.
    #[test]
    fn a_case_without_a_result_stays_in_the_search() {
        let case = |sign: f64| Run {
            unit: 0,
            level: 0.0,
            sign,
            phase: None,
            turn: None,
            freq: None,
            condition: 0,
            order: None,
            long: 0,
        };
        let mut s = Search {
            units: vec![0],
            only: None,
            cases: vec![case(1.0), case(-1.0)],
            levels: Halving::new(100.0, 1000.0, Near::Ratio(CLOSE), DIGITS),
        };
        let level = s.next()[0].level;
        assert!(s.take(level, &[None, Some(true)]));
        assert_eq!((s.levels.bad, s.cases.len()), (550.0, 2));
        let level = s.next()[0].level;
        assert!(s.take(level, &[Some(true), Some(false)]));
        assert_eq!(
            (s.levels.bad, s.cases.len(), s.cases[0].sign),
            (325.0, 1, 1.0)
        );
        let level = s.next()[0].level;
        assert!(!s.take(level, &[None]));
        assert!(s.next().is_empty());
    }

    /// Counted work ends a `.tran` on a large board that never rests, with `method = "tran"` and
    /// for the board without the tone too; not when the plan gives the time.
    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn work_bounds_every_run_with_a_tone() {
        let dir = std::env::temp_dir().join(format!("fs-emc-work-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut deck = "* large\nVs s 0 1\nRs s x 50\nR1 x l0 1k\n".to_string();
        for i in 0..1000 {
            deck += &format!("Rl{i} l{i} l{} 1k\nCl{i} l{i} 0 1p\n", i + 1);
        }
        std::fs::write(
            dir.join("b.cir"),
            deck + "Re l1000 0 1k\n.tran 0 20u\n.end\n",
        )
        .unwrap();
        let of = |keys: &str| {
            let plan = format!(
                "deck = \"b.cir\"\n[board]\nplane = \"direct\"\n[port.line]\nwires = [\"x\"]\n\
                 outside = [\"Vs\", \"Rs\"]\nkind = \"signal\"\ncdn = \"cdn_af2\"\n[pass.a]\n\
                 signal = \"V(l1)\"\nshift = 0.1\n[test.conducted-rf]\nfreq = [\"15meg\", \"60meg\"]\n\
                 method = \"tran\"\nlevels = [10]\n{keys}"
            );
            let plan = Plan::parse(&plan, "a.toml", &dir).unwrap();
            let so = StudyOptions::new(crate::job::Opts::default());
            let p = Prepared::new(plan, &so, &Options::default()).unwrap();
            let most = |r: &Run| {
                let v = p.overrides(r);
                let v = v.iter().find(|o| o.target == "emc_most");
                v.map(|o| match o.op {
                    Op::Set(v) => v * r.freq.unwrap_or(15e6),
                    _ => f64::NAN,
                })
            };
            let all = p.runs.iter().map(|r| (r.level > 0.0, most(r)));
            all.collect::<Vec<_>>()
        };
        for (keys, budget) in [("", 1.0), ("budget = 4\n", 4.0)] {
            let l = of(keys);
            assert!(l.len() == 3 && l.iter().any(|x| !x.0), "{l:?}");
            for (_, periods) in l {
                // 5e7 / (200 steps times some 1010 unknowns)
                let n = periods.unwrap() / budget;
                assert!((230.0..250.0).contains(&n), "{n}");
            }
        }
        assert!(of("tail = \"100u\"\n").iter().all(|x| x.1.is_none()));
        std::fs::remove_dir_all(&dir).ok();
    }
}

//! The second look at a pulse run whose peak is near its limit.
//!
//! A peak in time reads up to some 10 % too low (single ones far more) at the accuracy of the deck;
//! at [`RELTOL`] the peaks measured were within 2 % of runs at 1e-6, and of ESD boards within 0.4 % of their
//! equations, which takes a first step that is small enough too ([`crate::emcnet::Net::fine_step`]). A run whose judged peak lies in [`NEAR`] is done
//! once more with it, in a unit and with a number of its own, and its peaks count instead. Times
//! outside a window that may last, shifts and energies were right before: they stay those of the first run.

use std::sync::Arc;

use fs_analysis::criteria::{Criterion, Window};
use fs_analysis::json::Obj;
use fs_out::meas::eval::Num;

use super::judge::{Get, Judged, Pass};
use super::report::eng;
use super::run::{Prepared, Results, Run, Unit, length, long, value};
use super::tests::{Group, Reader};
use crate::pulses::num;
use crate::study::{Columns, StudyOptions, Value};
use crate::study_journal::Entry;

/// The accuracy of the finer run.
pub const RELTOL: f64 = 1e-5;
/// Parts of the way to the limit from which and up to which a run is repeated. Read too low by more than
/// half was no peak of the test boards but one that the first run missed; too high at most by 9 %.
const NEAR: (f64, f64) = (0.5, 1.1);
/// From here on a pass needs the finer run.
const SURE: f64 = 0.9;
/// The finer run ends after so many times the steps of the first one: some boards ring for ever.
const STEPS: u64 = 10;

/// What came out of the second look at a run.
#[derive(Clone, Debug, PartialEq)]
pub struct Second {
    /// The number of the finer run.
    pub run: u64,
    /// Why it says nothing; empty: its peaks count.
    pub why: String,
}

/// The same for a row of the report.
#[derive(Clone, Debug, PartialEq)]
pub struct Note {
    pub run: u64,
    /// The first reading.
    pub before: f64,
    pub text: String,
    pub why: String,
}

impl Note {
    pub fn json(&self) -> String {
        (Obj::new().raw("run", self.run.to_string()))
            .num("before", self.before)
            .str("reason", &self.why)
            .finish()
    }
}

/// `min` or `max` without a time that is free: the extreme decides.
fn window(c: &Criterion) -> bool {
    (c.min.is_some() || c.max.is_some()) && c.outside_for == 0.0 && c.after.is_none()
}

/// The numbers of a criterion that the finer run gives.
fn mine(p: &Pass, k: &str) -> bool {
    match k {
        "peak" | "peak_at" => p.limits.peak.is_some(),
        "outside" | "outside_at" | "high" | "low" => window(&p.limits),
        _ => false,
    }
}

/// The highest and the lowest value from the start of the disturbance to `end`, for a criterion that
/// they decide.
pub fn extremes(
    p: &Pass,
    t: &[f64],
    (w, end): (Window, f64),
    col: Columns<'_>,
) -> Vec<(String, Value)> {
    let y = (p.signal.values(t.len(), col).ok()).filter(|_| window(&p.limits));
    let (a, b) = (
        t.partition_point(|t| *t < w.start),
        t.partition_point(|t| *t <= end),
    );
    let Some(y) = y.as_ref().and_then(|y| y.get(a..b)?.split_first()) else {
        return Vec::new();
    };
    let of = |f: fn(f64, f64) -> f64| y.1.iter().fold(*y.0, |s, v| f(s, *v));
    [("high", of(fs_spec::fmax)), ("low", of(fs_spec::fmin))]
        .map(|(k, v)| (format!("pass.{}.{k}", p.name), Ok(Num::R(v))))
        .to_vec()
}

/// The parts of the way to a limit that a peak took; for `min` and `max` from where the board is by itself,
/// with the name of the reading.
fn parts(p: &Pass, get: Get<'_>, quiet: Get<'_>) -> Vec<(f64, &'static str)> {
    let c = &p.limits;
    let way = |k: &'static str, limit: Option<f64>| {
        let (v, q) = (get(k).ok()?, quiet(k).ok()?);
        Some(((v - q) / (limit? - q), k)).filter(|x| x.0.is_finite())
    };
    let peak = c.peak.filter(|l| *l > 0.0).zip(get("peak").ok());
    (peak.map(|(l, v)| (v / l, "peak")).into_iter())
        .chain(way("high", c.max))
        .chain(way("low", c.min))
        .collect()
}

impl Unit {
    /// It repeats pulse runs of another unit, finer.
    pub fn is_finer(&self) -> bool {
        self.of.is_some() && self.way.is_none()
    }

    /// The unit that does this for the unit `i`, which this one is. `tol`, `step`: the reltol and the largest
    /// step that were asked for.
    fn finer(&self, i: usize, tol: Option<f64>, step: Option<f64>) -> Option<Unit> {
        let pulse = self.way.is_none() && matches!(self.setup.reader, Reader::Pass);
        let any = |p: &Pass| p.limits.peak.is_some() || window(&p.limits);
        if !pulse || self.info.group != Group::Immunity || !self.passes.iter().any(any) {
            return None;
        }
        let least = |a: f64, b: Option<f64>| b.map_or(a, |b| fs_spec::fmin(a, b));
        let reltol = least(RELTOL, tol);
        let max = self.setup.fine_step.map(|s| least(s, step));
        // the run is that fine already
        if tol == Some(reltol) && max.is_none_or(|m| step == Some(m)) {
            return None;
        }
        let max = max
            .or(step)
            .map_or(String::new(), |m| format!(" maxstep={}", num(m)));
        let mut u = self.clone();
        u.of = Some(i);
        u.kind.push_str("/finer");
        // the first line is the title, and the first setting in a deck counts
        let text = &mut u.made.text;
        let at = (text.iter().position(|c| *c == b'\n')).map_or(text.len(), |k| k + 1);
        text.splice(
            at..at,
            format!(".options reltol={reltol}{max}\n").into_bytes(),
        );
        Some(u)
    }
}

/// The units for the finer runs of `units`. `deck`: its reltol and maxstep.
pub fn units(units: &[Unit], so: &StudyOptions, deck: [Option<f64>; 2]) -> Vec<Unit> {
    let typed = |k: &str| (so.opts.options.iter().rev().find(|o| o.0 == k)).map(|o| o.1);
    let (tol, step) = (typed("reltol").or(deck[0]), typed("maxstep").or(deck[1]));
    (units.iter().enumerate().filter(|u| u.1.of.is_none()))
        .filter_map(|(i, u)| u.finer(i, tol, step))
        .collect()
}

/// The number of steps of a pulse run, for the journal: [`limited`] needs it.
pub fn count(u: &Unit, e: &mut Entry, steps: u64) {
    let pulse = u.way.is_none() && matches!(u.setup.reader, Reader::Pass);
    if let (true, Some(p)) = (pulse, e.points.first_mut()) {
        p.values.push(("steps".into(), Ok(Num::R(steps as f64))));
    }
}

/// The options with the most steps of the finer ones among `runs`, by their numbers. `done`: gives the first
/// run of one.
pub fn limited<'a>(
    p: &Prepared,
    so: &StudyOptions,
    runs: impl Iterator<Item = (u64, &'a Run)>,
    done: &dyn Fn(&Run) -> Option<Entry>,
) -> StudyOptions {
    let most = runs.filter_map(|(k, r)| {
        let u = Some(&p.units[r.unit]).filter(|u| u.is_finer())?;
        let e = done(&Run {
            unit: u.of?,
            ..r.clone()
        })?;
        let Some(Ok(n)) = value(&e, "steps") else {
            return None;
        };
        // so many steps it needs for its largest step alone, each with some iterations
        let own = u.setup.fine_step.map_or(0.0, |s| {
            (u.made.stop + super::deck::more(u.made.grows, r.long)) / s
        });
        Some((k, STEPS * (n.re() as u64 + own as u64)))
    });
    StudyOptions {
        most: Arc::new(most.collect()),
        ..so.clone()
    }
}

impl Prepared {
    /// A number of the run `r` for `p`, from its finer repeat where that one counts.
    pub fn finest(
        &self,
        all: &Results,
        r: &Run,
        at: &str,
        p: &Pass,
        k: &str,
    ) -> Result<f64, String> {
        let name = format!("{at}pass.{}.{k}", p.name);
        let second = all.entry(r).and_then(|e| all.finer.get(&e.run));
        match second.filter(|s| s.why.is_empty() && mine(p, k)) {
            Some(s) => {
                let e = all.number_of(s.run).map(|x| &x.1);
                match e.and_then(|e| value(e, &name)) {
                    Some(Ok(v)) => Ok(v.re()),
                    _ => Err(super::judge::MISSING.into()),
                }
            }
            None => all.number(r, &name),
        }
    }

    /// [`parts`] of a run, or of its finer repeat where that one counts.
    pub fn ways(&self, p: &Pass, r: &Run, all: &Results) -> Vec<(f64, &'static str)> {
        let u = &self.units[r.unit];
        let Some(own) = all.entry(r).map(|e| length(long(u, e))) else {
            return Vec::new();
        };
        let get = |r: &Run, at: &str, k: &str| self.finest(all, r, at, p, k);
        let (quiet, at) = (r.reference(), format!("{own}{}", u.window(r)));
        parts(p, &|k| get(r, &own, k), &|k| get(&quiet, &at, k))
    }

    /// The finer repeat of a run whose peak is near its limit, if there is to be one.
    pub fn second_look(&self, r: &Run, all: &Results) -> Option<Run> {
        let unit = (self.units.iter()).position(|u| u.is_finer() && u.of == Some(r.unit))?;
        let e = all
            .entry(r)
            .filter(|e| r.level > 0.0 && !all.finer.contains_key(&e.run))?;
        let near = |p: &Pass| {
            let l = self.ways(p, r, all);
            let near = l.iter().any(|x| x.0 >= NEAR.0 && x.0 <= NEAR.1);
            near && self.judged(p, r, all).is_ok()
        };
        (self.units[r.unit].passes.iter().any(near)).then(|| Run {
            unit,
            long: long(&self.units[r.unit], e),
            ..r.clone()
        })
    }

    /// What the finer run with the entry `e` is worth.
    pub fn second(&self, e: &Entry) -> Second {
        let mut all = e.points.iter().flat_map(|p| &p.values);
        let lost = all.find_map(|(n, v)| v.as_ref().err().filter(|_| n.ends_with(".error")));
        Second {
            run: e.run,
            why: lost.unwrap_or(&e.reason).clone(),
        }
    }

    /// A pass that is close to its limit and could not be looked at again says nothing.
    pub fn close(&self, p: &Pass, r: &Run, all: &Results, j: Judged) -> Result<Judged, String> {
        let second = all.entry(r).and_then(|e| all.finer.get(&e.run));
        let Some(s) = second.filter(|s| j.ok && !s.why.is_empty()) else {
            return Ok(j);
        };
        match self.ways(p, r, all).iter().any(|x| x.0 >= SURE) {
            true => Err(format!(
                "{} is within {:.0} % of its limit, where a peak can be read too low, and the finer run {} \
                 did not check it: {}",
                p.signal.text,
                100.0 * (1.0 - SURE),
                s.run,
                s.why
            )),
            false => Ok(j),
        }
    }

    /// What the report says at the row of `p` about the second look at the run number `shown`, or at another
    /// one of `runs`, on which its pass rests, that could not be had.
    pub fn looked(
        &self,
        p: &Pass,
        shown: Option<u64>,
        runs: &[&Run],
        all: &Results,
    ) -> Option<Note> {
        let note = |r: &&Run| {
            let e = all.entry(r)?;
            let s = all.finer.get(&e.run)?;
            let l = self.ways(p, r, all);
            let (part, k) = (l.into_iter()).reduce(|a, b| if b.0 > a.0 { b } else { a })?;
            let own = length(long(&self.units[r.unit], e));
            let before = all.number(r, &format!("{own}pass.{}.{k}", p.name)).ok()?;
            let of = |v: f64| eng(v, p.signal.unit());
            let text = match (s.why.is_empty(), k) {
                (false, _) if part < NEAR.0 => return None,
                (false, _) => format!("run {} not checked finer: {}", e.run, s.why),
                (_, "peak") => format!("run again finer as run {}: {} before", s.run, of(before)),
                _ => format!(
                    "run again finer as run {}: {k}est {}, {} before",
                    s.run,
                    of(self.finest(all, r, &own, p, k).ok()?),
                    of(before)
                ),
            };
            let (run, why) = (s.run, s.why.clone());
            Some((
                e.run,
                Note {
                    run,
                    before,
                    text,
                    why,
                },
            ))
        };
        let mut l: Vec<(u64, Note)> = runs.iter().filter_map(note).collect();
        let own = l.iter().position(|n| Some(n.0) == shown);
        let i = own.or_else(|| l.iter().position(|n| !n.1.why.is_empty()))?;
        Some(l.swap_remove(i).1)
    }
}

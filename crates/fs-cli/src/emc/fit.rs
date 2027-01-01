//! `[fit]`: a few unknown values of the board from a measurement, and what the data fix of them.
//!
//! Every point of the search is a whole run of the deck with other values ([`fs_analysis::fit`]). A
//! quarter of the lines stays out of it and shows whether the values carry over.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::time::Instant;

use fs_analysis::fit::{self, Line, Word};
use fs_analysis::json::{self, Obj};
use fs_emi::analyze::eng_fmt;
use fs_front::vary::{Op, Override};
use fs_libm::{log10, pow};

use super::explain::target;
use super::measured::{Lab, Level, Pair};
use super::report::{columns, db, eng};
use super::run::{Prepared, Run, read_run, share};
use super::tests::OwnReader;
use crate::study::{Study, StudyOptions, many};
use crate::study_file::{Data, Entry, Problems, exit, number};
use crate::tol::run::Failure;

/// More values are never told apart.
const VALUES: usize = 4;
/// Lines above the noise for each value: with fewer, one of eight values called fixed was wrong.
const LINES: usize = 6;
/// Runs for each value: usual, and at most.
const RUNS: [usize; 2] = [30, 100];

/// Stands with the values.
const CONDITION: &str = "These ranges hold only if the deck has every part that matters for these \
     lines; a missing part can hide in them (--check-parts, --explain PORT@FREQ).";

/// `NAME = [from, to]`.
#[derive(Clone, Debug, PartialEq)]
pub struct Unknown {
    pub name: String,
    pub from: f64,
    pub to: f64,
}

impl Unknown {
    fn at(&self, u: f64) -> f64 {
        self.from * pow(self.to / self.from, u)
    }
}

/// The table of the plan.
pub fn from_plan(e: &Entry, p: &mut Problems) -> Vec<Unknown> {
    let Data::Table(t) = &e.value.data else {
        p.at(e.line, "fit: need a table [fit]");
        return Vec::new();
    };
    let mut out = Vec::new();
    for x in &t.0 {
        let ends = match &x.value.data {
            Data::List(l) => l.iter().map(number).collect::<Option<Vec<f64>>>(),
            _ => None,
        };
        match ends.as_deref() {
            Some([a, b]) if *a > 0.0 && b > a => out.push(Unknown {
                name: x.key.clone(),
                from: *a,
                to: *b,
            }),
            _ => {
                let need = "need the lowest and the highest value, as [\"0.3n\", \"10n\"]";
                p.at(x.line, format!("[fit] {}: {need}", x.key));
            }
        }
    }
    if t.0.is_empty() || t.0.len() > VALUES {
        p.at(e.line, format!("[fit]: name 1 to {VALUES} values"));
    }
    out
}

/// What a fit needs, known before the runs of the plan.
pub struct Ready {
    /// Index of its measurement.
    pub lab: usize,
    study: Study,
    /// The values as the deck has them.
    targets: Vec<String>,
}

/// `None`: the plan has no `[fit]`, or its test was not asked for.
pub fn ready(p: &Prepared, so: &StudyOptions, labs: &[Lab]) -> Result<Option<Ready>, Failure> {
    let usage = |m: String| Failure::new(exit::USAGE, format!("[fit]: {m}"));
    let unknown = &p.plan.fit;
    if unknown.is_empty() || (!labs.is_empty() && labs.iter().all(|l| l.unit.is_none())) {
        return Ok(None);
    }
    let [(lab, unit)] = (labs.iter().enumerate())
        .filter_map(|(i, l)| Some((i, l.unit?)))
        .collect::<Vec<_>>()[..]
    else {
        let m = "it needs one measurement, as --measured scan.csv or [measured.NAME]";
        return Err(usage(m.into()));
    };
    if p.units[unit].info.name != "conducted-emission" {
        let m = "only with conducted-emission: the radiated estimate is not exact enough";
        return Err(usage(m.into()));
    }
    let study = p.study(unit, so)?;
    let targets: Vec<String> = unknown.iter().map(|x| target(p, &x.name)).collect();
    for (i, x) in unknown.iter().enumerate() {
        if targets[..i].contains(&targets[i]) {
            return Err(usage(format!("{} is there twice", x.name)));
        }
        (study.catalog().resolve(&[set(&targets[i], x.from)]))
            .map_err(|e| usage(format!("{}: {e}", x.name)))?;
    }
    Ok(Some(Ready {
        lab,
        study,
        targets,
    }))
}

fn set(target: &str, v: f64) -> Override {
    Override {
        target: target.into(),
        op: Op::Set(v),
    }
}

/// What the measurement says of the values.
#[derive(Clone, Debug, PartialEq)]
pub struct Fitted {
    pub text: String,
    pub json: String,
}

/// Every fourth third-octave stays out of the fit.
fn kept_out(f: f64) -> bool {
    ((10.0 * log10(f)).round() as i64).rem_euclid(4) == 2
}

impl Fitted {
    pub fn none(why: String) -> Fitted {
        Fitted {
            text: format!("Fit: no values are given: {why}\n"),
            json: Obj::new().str("no_values", &why).finish(),
        }
    }
}

/// Fits the values to `lab` with the case `run`. `say` gets what is said before the runs.
pub fn work(
    (p, so): (&Prepared, &StudyOptions),
    lab: &Lab,
    (run, reader): (&Run, &dyn OwnReader),
    r: &Ready,
    say: &mut dyn FnMut(&str),
) -> Result<Fitted, String> {
    let unknown = &p.plan.fit;
    let levels = |values: &[f64]| -> Result<(Vec<Level>, f64), String> {
        let mut all = p.overrides(run);
        all.extend(r.targets.iter().zip(values).map(|(t, v)| set(t, *v)));
        let w = read_run(&r.study, reader, all, &[])?;
        let (sim, rate, _) = lab.side(reader.levels(&w.t, &w.y)?);
        Ok((sim, rate))
    };
    let lines = |sim: &[Level], ratio: f64| -> BTreeMap<u32, Pair> {
        let l = lab.pairs(sim, ratio).into_iter();
        l.filter_map(|p| Some((p.k? as u32, p))).collect()
    };
    // the deck as it is gives the clock and the lines
    let start = Instant::now();
    let (sim, rate) = levels(&[])?;
    let seconds = start.elapsed().as_secs_f64();
    let ratio = lab.ratio(&sim, rate)?;
    let ratio = ratio.ok_or("it needs single lines of the clock, not third-octaves")?;
    let base = lines(&sim, ratio);
    let n = unknown.len();
    let clear = |out: bool| {
        base.values()
            .filter(|p| !p.noise && kept_out(p.f) == out)
            .count()
    };
    let (some, more) = (clear(false), clear(true));
    if some < LINES * n || more == 0 {
        return Err(format!(
            "{n} values need {} lines above the noise of the measurement and some more to check them; \
             there are {some} and {more}. Name fewer values",
            LINES * n
        ));
    }
    let [usual, most] = RUNS.map(|r| r * n);
    let first = fit::STARTS * n;
    let rounds = usual - first + first.div_ceil(so.jobs.max(1));
    say(&format!(
        "fit of {n} values: about {usual} runs, at most {most}; about {:.0} s (the first run took \
         {seconds:.1} s)",
        (rounds as f64 * seconds).ceil()
    ));
    let line = |p: &Pair| Line {
        db: p.measured,
        most: p.noise,
        used: !kept_out(p.f),
    };
    let data: Vec<Line> = base.values().map(line).collect();
    let deck: Vec<f64> = base.values().map(|p| p.simulated).collect();
    let one = |u: &[f64]| -> Option<Vec<f64>> {
        let values: Vec<f64> = unknown.iter().zip(u).map(|(x, u)| x.at(*u)).collect();
        let l = lines(&levels(&values).ok()?.0, ratio);
        base.keys().map(|k| Some(l.get(k)?.simulated)).collect()
    };
    let mut runs = |points: &[Vec<f64>]| {
        many::each(points.len(), share(so, None), |i| {
            Ok::<_, String>(one(&points[i]))
        })
        .unwrap_or_default()
    };
    let a = fit::fit(&data, &deck, n, most, &mut runs)?;
    let f: Vec<f64> = base.values().map(|p| p.f).collect();
    Ok(told(p, &a, &f))
}

/// Why the deck cannot explain the measurement, and where.
fn unexplained(a: &fit::Answer, f: &[f64]) -> String {
    let [near, more] = a.near();
    let mut l: Vec<(usize, f64)> = a.left.concat();
    l.sort_by(|a, b| b.1.abs().total_cmp(&a.1.abs()));
    let worst: Vec<String> = (l.iter().take(3))
        .map(|x| format!("{} ({})", eng_fmt(f[x.0], "Hz"), db(x.1)))
        .collect();
    format!(
        "the deck cannot explain the measurement. Only {near} of {} lines fit within {} dB, and {more} of \
         {} kept out of the fit; half of all differ by more than {:.1} dB. Worst: {}. A part is \
         probably missing in the deck: see --check-parts, and --explain PORT@FREQ for the way of the \
         noise there",
        a.left[0].len(),
        fit::NEAR,
        a.left[1].len(),
        l.get(l.len() / 2).map_or(0.0, |x| x.1.abs()),
        worst.join(", ")
    )
}

/// `f`: the frequencies of the lines.
fn told(p: &Prepared, a: &fit::Answer, f: &[f64]) -> Fitted {
    let mut o = format!(
        "Fit: {} runs. rms of the differences {:.1} dB before and {:.1} dB after, in the \
         lines kept out of the fit {:.1} and {:.1} dB\n",
        a.runs, a.before.0, a.after.0, a.before.1, a.after.1
    );
    let why = if a.stopped {
        Some("the runs were used up before the ranges were known; name fewer values".into())
    } else if !a.explains() {
        Some(unexplained(a, f))
    } else if !a.carries() {
        Some(
            "the lines kept out of the fit got better by less than half as much as those used, so \
             the values may suit only the lines used: too few lines for so many values, or a part \
             is missing in the deck"
                .into(),
        )
    } else {
        None
    };
    let (mut rows, mut all, mut copy) = (Vec::new(), Vec::new(), [String::new(), String::new()]);
    for (i, x) in p.plan.fit.iter().enumerate().filter(|_| why.is_none()) {
        let (v, word) = (x.at(a.best[i]), a.word(i));
        let (lo, hi) = (x.at(a.ranges[i].0), x.at(a.ranges[i].1));
        let (name, range) = match word {
            Word::Fixed => ("FIXED", format!("{} to {}", eng(lo, ""), eng(hi, ""))),
            Word::Below => ("ONLY A LIMIT", format!("below {}", eng(hi, ""))),
            Word::Above => ("ONLY A LIMIT", format!("above {}", eng(lo, ""))),
            Word::NotFixed => ("NOT FIXED", "every value fits as well".into()),
        };
        let fixed = word == Word::Fixed;
        let value = if fixed { eng(v, "") } else { "-".into() };
        rows.push(vec![x.name.clone(), value, name.into(), range]);
        let end = |is: Word, v: f64| (fixed || word == is).then_some(v);
        let j = Obj::new().str("name", &x.name).str("word", name);
        let j = j
            .opt("value", end(Word::Fixed, v))
            .opt("from", end(Word::Above, lo));
        all.push(j.opt("to", end(Word::Below, hi)).finish());
        if fixed {
            let stray = x.name.get(..6).filter(|s| s.eq_ignore_ascii_case("stray "));
            let (at, name) = stray.map_or((1, &*x.name), |_| (0, &x.name[6..]));
            let _ = writeln!(copy[at], "\"{name}\" = {v:.3e}");
        }
    }
    match &why {
        Some(w) => _ = writeln!(o, "No values are given: {w}"),
        None => {
            o += &columns(&rows);
            let _ = writeln!(o, "{CONDITION}");
        }
    }
    for (head, l) in ["[board.strays]", "[variant.fit]"].iter().zip(&copy) {
        if !l.is_empty() {
            let _ = write!(o, "To copy into the plan:\n{head}\n{l}");
        }
    }
    let json = Obj::new()
        .int("runs", a.runs)
        .int("lines", a.left[0].len())
        .num("before_db", a.before.0)
        .num("after_db", a.after.0)
        .num("kept_out_before_db", a.before.1)
        .num("kept_out_after_db", a.after.1)
        .opt_str("no_values", why.as_deref())
        .opt_str("condition", why.is_none().then_some(CONDITION))
        .raw("values", json::arr(all))
        .finish();
    Fitted { text: o, json }
}

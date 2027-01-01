//! `[alternative.PART]`: another type or value for a part of the board, on the same boards.
//!
//! Every alternative is a study of its own circuit: its names, its model parameters and its
//! tolerances are those of the exchanged part. The draws hang on the names, so board 17 has the
//! same resistors in all of them, and the differences are taken board by board.

use std::path::{Path, PathBuf};

use fs_analysis::tol::interval::{self, MeanDifference};
use fs_front::{Swap, Swaps};

use super::{Config, Line, dist, line, text};
use crate::study::Status;
use crate::study_file::{Data, Entry, Problems, StudyFile, fields, named, need_number};
use crate::tol::run::{Report, kind, status, value};

/// Combinations of alternatives at most; more are a mistake, or a job for the optimizer.
const MOST: usize = 64;

/// One way to fill the board.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Variant {
    /// `D1=BAT54 C2=X7R`; empty: the parts of the deck.
    pub name: String,
    pub swaps: Swaps,
    /// Part (or `.param`) and its other value.
    pub values: Vec<(String, f64)>,
    /// Tolerances of the exchanged parts.
    pub(super) lines: Vec<Line>,
}

/// One entry of an `[alternative.PART]` table.
fn choice(part: &str, e: &Entry, c: &Config, dir: &Path, p: &mut Problems) -> Option<Variant> {
    let what = format!("[alternative.{part}] {}", e.key);
    let keys = ["model", "file", "value", "tol", "dist", "tolerance"];
    let before = p.list.len();
    let Some(t) = fields(&what, &e.value, &keys, p) else {
        p.at(
            e.line,
            format!("{what}: need {{ model = \"NAME\" }} or {{ value = \"100n\" }}"),
        );
        return None;
    };
    let get = |k: &str| t.0.iter().find(|x| x.key == k);
    let mut v = Variant {
        name: format!("{part}={}", e.key),
        ..Variant::default()
    };
    match (get("model"), get("value")) {
        (Some(m), None) => {
            if text(m).is_empty() {
                p.at(m.line, format!("{what} model: need a name in quotes"));
            }
            v.swaps.parts.push(Swap {
                elem: part.into(),
                model: text(m).into(),
            });
            if get("tol").is_some() {
                p.at(
                    e.line,
                    format!("{what}: tol belongs to a value; write tolerance = {{ \"{part}(IS)\" = \"50%\" }}"),
                );
            }
        }
        (None, Some(x)) => {
            let x = need_number(x, &format!("{what} value"), p)?;
            v.values.push((part.into(), x));
            if get("file").is_some() {
                p.at(e.line, format!("{what}: a file needs a model from it"));
            }
        }
        _ => p.at(e.line, format!("{what}: give model or value (one of them)")),
    }
    if let Some(f) = get("file") {
        if text(f).is_empty() {
            p.at(f.line, format!("{what} file: need a name in quotes"));
        }
        v.swaps.files.push(model_file(dir, text(f)));
    }
    let default = match get("dist") {
        Some(d) => dist(d, &format!("{what} dist"), p)?,
        None => c.dist,
    };
    if let Some(t) = get("tol") {
        let one = Entry {
            key: part.into(),
            ..t.clone()
        };
        v.lines.extend(line(&one, default, p));
    }
    if let Some(t) = get("tolerance") {
        for l in named(t, p) {
            v.lines.extend(line(l, default, p));
        }
    }
    (p.list.len() == before).then_some(v)
}

/// The model file `name` of a study in the folder `dir`: next to the study file, found as a `.lib`
/// card finds it; else the name as it is, and the search goes on as for the deck's own `.lib` cards.
/// A file that was found gets its full path: a relative one would be looked up from the folder of
/// the deck once more.
pub(crate) fn model_file(dir: &Path, name: &str) -> PathBuf {
    match fs_front::library::resolve_ci(dir, name) {
        Some(p) => std::path::absolute(&p).unwrap_or(p),
        None => name.into(),
    }
}

/// The variants of a study: the deck's own parts first.
pub(super) fn variants(f: &StudyFile, c: &Config, p: &mut Problems) -> Vec<Variant> {
    let own = vec![Variant::default()];
    let Some(e) = f.table("alternative") else {
        return own;
    };
    let mut combine = false;
    let mut parts: Vec<Vec<Variant>> = Vec::new();
    for x in named(e, p) {
        match &x.value.data {
            Data::Bool(b) if x.key == "combine" => combine = *b,
            Data::Table(t) if !t.0.is_empty() => {
                let part = x.key.trim();
                // the messages of a part name it, not the whole table
                parts.push(
                    named(x, p)
                        .iter()
                        .filter_map(|a| choice(part, a, c, &f.dir, p))
                        .collect(),
                );
            }
            _ => p.at(
                x.line,
                format!(
                    "[alternative] {}: need a table [alternative.{0}] with a line such as \
                     \"BAT54\" = {{ model = \"BAT54\", file = \"bat54.lib\" }}",
                    x.key
                ),
            ),
        }
    }
    if !combine {
        return own.into_iter().chain(parts.into_iter().flatten()).collect();
    }
    let n: usize = parts.iter().map(|p| p.len() + 1).product();
    if n > MOST {
        p.at(
            e.line,
            format!("[alternative] combine: {n} combinations, at most {MOST} are run"),
        );
        return own;
    }
    parts.iter().fold(own, |all, part| {
        (all.iter())
            .flat_map(|a| {
                std::iter::once(a.clone()).chain(part.iter().map(move |b| {
                    let mut v = a.clone();
                    let sep = if v.name.is_empty() { "" } else { " " };
                    v.name = format!("{}{sep}{}", v.name, b.name);
                    v.swaps.parts.extend(b.swaps.parts.iter().cloned());
                    for f in &b.swaps.files {
                        if !v.swaps.files.contains(f) {
                            v.swaps.files.push(f.clone());
                        }
                    }
                    v.values.extend(b.values.iter().cloned());
                    v.lines.extend(b.lines.iter().cloned());
                    v
                }))
            })
            .collect()
    })
}

impl Config {
    /// The tables for the board `v`. A `[tolerance]` line of an exchanged part's model
    /// (`"D1(IS)"`) belongs to the deck's own part; a line of the alternative replaces the line of
    /// the same name.
    pub(super) fn of(&self, v: &Variant) -> Config {
        let mut c = self.clone();
        c.lines.retain(|l| {
            let of_part = |s: &Swap| {
                let n = l.pattern.split('(').next().unwrap_or("").trim();
                l.pattern.contains('(') && n.eq_ignore_ascii_case(&s.elem)
            };
            let again = |x: &Line| x.pattern.eq_ignore_ascii_case(&l.pattern);
            !v.swaps.parts.iter().any(of_part) && !v.lines.iter().any(again)
        });
        c.lines.extend(v.lines.iter().cloned());
        c
    }

    /// Every model file of the alternatives.
    pub fn files(&self) -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = Vec::new();
        for f in self.variants.iter().flat_map(|v| &v.swaps.files) {
            if !out.contains(f) {
                out.push(f.clone());
            }
        }
        out
    }
}

/// An alternative and how it compares with the deck's own parts.
#[derive(Clone, Debug)]
pub struct Alternative {
    pub name: String,
    /// Its own study; `Err`: with nominal values it gives no result.
    pub report: Result<Box<Report>, String>,
    /// Boards that are good only with it, and only with the deck's parts.
    pub only: Option<(u64, u64)>,
    /// Per result of the study, at the case the deck's report shows: this one minus the deck's.
    pub difference: Vec<Option<MeanDifference>>,
}

impl Alternative {
    pub(super) fn new(own: &Report, name: &str, report: Result<Report, String>) -> Alternative {
        let mut a = Alternative {
            name: name.into(),
            report: Err(String::new()),
            only: None,
            difference: Vec::new(),
        };
        match report {
            Err(m) => a.report = Err(m),
            Ok(r) => {
                if own.yield_.is_some() {
                    let good = |r: &Report| -> Vec<bool> {
                        let conds = r.plan.conditions.len();
                        let runs: Vec<_> =
                            (r.runs.iter()).filter(|e| e.kind == kind::BOARD).collect();
                        (runs.chunks(conds))
                            .map(|c| c.iter().all(|e| status(e) == Status::Ok))
                            .collect()
                    };
                    let (x, y) = (good(&r), good(own));
                    let count = |f: &dyn Fn(bool, bool) -> bool| {
                        x.iter().zip(&y).filter(|(a, b)| f(**a, **b)).count() as u64
                    };
                    a.only = Some((count(&|a, b| a && !b), count(&|a, b| b && !a)));
                }
                a.difference = (own.targets.iter())
                    .map(|t| {
                        let points = own.cases.len() / own.plan.conditions.len();
                        let (c, p) = ((t.shown / points) as u64, t.shown % points);
                        let of = |r: &Report| -> Vec<Option<f64>> {
                            (r.runs.iter())
                                .filter(|e| e.kind == kind::BOARD && e.condition == Some(c))
                                .map(|e| value(e, &t.target, p))
                                .collect()
                        };
                        let d: Vec<f64> = (of(&r).into_iter().zip(of(own)))
                            .filter_map(|(a, b)| Some(a? - b?))
                            .collect();
                        interval::mean_difference(&d)
                    })
                    .collect();
                a.report = Ok(Box::new(r));
            }
        }
        a
    }

    /// Whether its yield is better than that of the deck's parts.
    pub fn better(&self) -> Option<std::cmp::Ordering> {
        let (a, b) = self.only?;
        interval::better(a, b)
    }
}

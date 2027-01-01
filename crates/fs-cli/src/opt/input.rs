//! What the optimizer reads from a study file and checks against the deck before anything runs.

use fs_analysis::opt::{Goals, Kind, Method, Param, Series, Space, Sum, Want};
use fs_front::Source;
use fs_front::vary::{Catalog, Nominal, Op, Override, Slot};
use fs_out::AnalysisKind;
use fs_out::meas::parse::{MeasSpec, parse_meas};

use super::parts::Parts;
use crate::study::{Part, reads_real};
use crate::study_file::{self as file, Data, Entry, Problems, Span, StudyFile};

/// The study as the driver needs it.
pub struct Input {
    pub space: Space,
    /// Per parameter: where its start value comes from.
    pub starts: Vec<Start>,
    /// The measured ones, then the totals.
    pub goals: Goals,
    /// How each measured goal reads a complex value.
    pub parts: Vec<Part>,
    /// The places with a list of real parts, and the totals over them.
    pub places: Parts,
    pub sums: Vec<Sum>,
    pub method: Method,
    pub max_designs: Option<usize>,
    /// Every combination of the operating conditions, at least one (empty).
    pub conditions: Vec<Vec<(String, f64)>>,
    pub warnings: Vec<String>,
}

/// The cards of the deck that goals need.
pub struct Cards {
    /// Texts of the `.meas` cards.
    pub meas: Vec<String>,
    pub funcs: Vec<fs_ir::FuncDef>,
}

/// Where the start value of a parameter comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Start {
    /// `start` in the study file.
    Study,
    /// The value the deck has.
    Deck,
    /// The first part of a list, which does not have the deck's.
    First,
    /// The middle of the range, and why it is not the deck's value.
    Middle(String),
}

pub fn method_name(m: Method) -> &'static str {
    match m {
        Method::Auto => "auto",
        Method::Simplex => "simplex",
        Method::Cma => "cma",
        Method::Random => "random",
    }
}

/// Reads `[optimize]`, `[param]`, `[goal]` and `[condition]` of `f` for the deck `src` with the
/// cards `of`. `places`: its `[parts]`.
pub fn read(f: &StudyFile, src: &mut Source, of: &Cards, places: Parts) -> Result<Input, Problems> {
    let cat = &src.catalog();
    let mut p = Problems::new(&f.name);
    let (method, max_designs) = options(f, &mut p);
    let chosen = !places.places.is_empty();
    if chosen && method != Method::Auto {
        let m = "[optimize] method: a study with [parts] has its own search; leave method out";
        p.at(f.table("optimize").map_or(0, |e| e.line), m);
    }
    let cards: Vec<MeasSpec> = (of.meas.iter())
        .filter_map(|m| parse_meas(m, AnalysisKind::Tran).ok())
        .collect();

    // names: each parameter and condition is one value of the deck, and each value has one name
    let mut slots: Vec<(Slot, String)> = vec![];
    let mut name = |table: &str, name: &str, line: usize, p: &mut Problems| -> Option<Nominal> {
        let what = format!("[{table}] {name}");
        if name.contains('*') {
            p.at(
                line,
                format!(
                    "{what}: name one value; for parts that get the same value write {{X}} at \
                     each of them in the deck and give X as the parameter"
                ),
            );
            return None;
        }
        let held = places.holds(name);
        if let Some(x) = held.filter(|_| table != "param" || places.place(name).is_none()) {
            let m =
                format!("{what}: the search chooses the part on {x}, so nothing of it is fixed");
            p.at(line, m);
            return None;
        }
        let a = match cat.assign(&[name]) {
            Ok(a) => a,
            Err(e) => {
                e.0.iter()
                    .for_each(|m| p.at(line, format!("[{table}] {m}")));
                return None;
            }
        };
        let mut nominal = None;
        for a in a {
            if let Nominal::Fixed(m) = &a.nominal {
                p.at(line, format!("{what}: {m}"));
                return None;
            }
            if let Some((_, other)) = slots.iter().find(|(s, _)| *s == a.slot) {
                p.at(
                    line,
                    format!("{what}: this is the same value of the deck as {other}"),
                );
                return None;
            }
            slots.push((a.slot, what.clone()));
            nominal = Some(a.nominal);
        }
        nominal
    };

    let mut params = vec![];
    // per parameter: the deck's value, when the study file gives no start
    let mut open = vec![];
    // per place: its number among the parameters, and where its start comes from
    let mut first = vec![];
    match f.table("param") {
        None => p.at(0, "[param] is missing: what may the optimizer change?"),
        Some(t) => {
            let list = file::named(t, &mut p);
            if list.is_empty() {
                p.at(t.line, "[param] is empty: what may the optimizer change?");
            }
            for e in list {
                let known = name("param", e.key.trim(), e.line, &mut p);
                if let Some(x) = places.place(&e.key) {
                    let own = match known {
                        Some(Nominal::Num(k)) => Some(k as usize),
                        _ => None,
                    };
                    let from = match (x.start, own) {
                        (Some(_), _) => Start::Study,
                        (None, Some(_)) => Start::Deck,
                        (None, None) => Start::First,
                    };
                    first.push((params.len(), from));
                    let start = x.start.or(own).unwrap_or(0);
                    match Param::choice(&x.name, x.list.len(), start) {
                        Ok(x) => params.push(x),
                        Err(m) => p.at(e.line, m),
                    }
                    open.push(None);
                    continue;
                }
                if let Some((x, start)) = param(e, &mut p)
                    && let Some(v) = known
                {
                    if chosen && x.levels().is_none() {
                        let m = "next to places with [parts] give a series, values or integer";
                        p.at(e.line, format!("[param] {}: {m}", x.name));
                    }
                    params.push(x);
                    open.push((!start).then_some(v));
                }
            }
        }
    }
    for c in &f.conditions {
        name("condition", &c.target, c.line, &mut p);
        if let Span::Range(..) = c.span {
            p.at(
                c.line,
                format!(
                    "[condition] {}: the optimizer needs a list of values such as [4.5, 5.5]",
                    c.target
                ),
            );
        }
    }

    let mut warnings = vec![];
    for (slot, _) in &slots {
        // the constants win over a parameter inside .meas, as in LTspice
        if let Slot::Param(n) = slot
            && ["e", "k", "pi", "q", "time", "freq", "frequency"].contains(&n.as_str())
            && let Some(c) = cards.iter().find(|c| mentions(&c.line, n))
        {
            warnings.push(format!(
                "inside .meas {} the name {n} is a built-in value, not your parameter; rename the \
                 parameter",
                c.name
            ));
        }
    }

    let mut goals = vec![];
    let mut parts = vec![];
    for g in &f.goals {
        let name = &g.name;
        let Some(card) = cards.iter().find(|c| c.name.eq_ignore_ascii_case(name)) else {
            let all = cards.iter().map(|c| c.name.as_str());
            let hint = match crate::cli::suggest(name, all.clone()) {
                Some(s) => format!("did you mean {s}?"),
                None if cards.is_empty() => "the deck has no .meas".to_string(),
                None => format!("known are {}", all.collect::<Vec<_>>().join(", ")),
            };
            p.at(
                g.line,
                format!("[goal] {name}: no .meas of the deck has this name; {hint}"),
            );
            continue;
        };
        goals.push(wanted(g));
        parts.push(match g.part {
            file::Part::Db if reads_real(card, &cards, &of.funcs) => Part::Re,
            file::Part::Db => Part::Db,
            file::Part::Mag => Part::Mag,
            file::Part::Phase => Part::Phase,
            file::Part::Re => Part::Re,
            file::Part::Im => Part::Im,
        });
    }
    p.check()?;
    goals.extend(f.totals.iter().map(wanted));
    let goals = Goals::new(&goals).map_err(|m| {
        // `goal NAME: ...` belongs to the line of NAME
        let of = |g: &&file::Goal| m.starts_with(&format!("goal {}:", g.name));
        p.at(
            f.goals
                .iter()
                .chain(&f.totals)
                .find(of)
                .map_or(0, |g| g.line),
            &m,
        );
        p.clone()
    })?;
    let mut starts = deck_starts(f, src, cat, &mut params, &open);
    for (i, from) in first {
        starts[i] = from;
    }
    let sums = places.sums(f, &params);
    let space = Space::new(params).map_err(|m| {
        p.at(0, m);
        p.clone()
    })?;
    Ok(Input {
        space,
        starts,
        goals,
        parts,
        places,
        sums,
        method,
        max_designs,
        conditions: f.combinations(),
        warnings,
    })
}

fn wanted(g: &file::Goal) -> (String, Want) {
    let want = match g.want {
        file::Want::Limits { min, max } => Want::Limits {
            min,
            max,
            scale: g.scale,
        },
        file::Want::Minimize => Want::Minimize,
        file::Want::Maximize => Want::Maximize,
    };
    (g.name.clone(), want)
}

fn options(f: &StudyFile, p: &mut Problems) -> (Method, Option<usize>) {
    let (mut method, mut max) = (Method::Auto, None);
    let Some(e) = f.table("optimize") else {
        return (method, max);
    };
    let Some(t) = file::fields("[optimize]", &e.value, &["method", "max_designs"], p) else {
        p.at(e.line, "optimize: need a table: [optimize]");
        return (method, max);
    };
    for o in &t.0 {
        if o.key == "max_designs" {
            max = file::whole(o, 1, p).map(|v| v as usize);
        } else if o.key == "method" {
            let all = [Method::Auto, Method::Simplex, Method::Cma, Method::Random];
            let s = match &o.value.data {
                Data::Text(s) => s.trim().to_ascii_lowercase(),
                _ => String::new(),
            };
            match all.into_iter().find(|m| method_name(*m) == s) {
                Some(m) => method = m,
                None => p.at(
                    o.line,
                    "[optimize] method: need \"auto\", \"simplex\", \"cma\" or \"random\"",
                ),
            }
        }
    }
    (method, max)
}

/// Starts the parameters without a `start` (`open`: their values in the deck) at the deck's value
/// where that is one number inside the range.
fn deck_starts(
    f: &StudyFile,
    src: &mut Source,
    cat: &Catalog,
    params: &mut [Param],
    open: &[Option<Nominal>],
) -> Vec<Start> {
    let names: Vec<String> = params.iter().map(|p| p.name.clone()).collect();
    let numbers: Vec<bool> = (open.iter())
        .map(|o| matches!(o, Some(Nominal::Num(_))))
        .collect();
    // what the study changes: every parameter to its ends, every condition to its values
    let ends = |p: &Param| (p.name.clone(), vec![p.value(0.0), p.value(1.0)]);
    let mut moves: Vec<(String, Vec<f64>)> = params.iter().map(ends).collect();
    for c in &f.conditions {
        if let Span::List(v) = &c.span {
            moves.push((c.target.clone(), v.clone()));
        }
    }
    let why = moves_with(src, cat, &names, &numbers, &moves);
    (params.iter_mut().zip(open).zip(why))
        .map(|((p, o), why)| match (o, why) {
            (None, _) => Start::Study,
            (Some(_), Some(w)) => Start::Middle(format!("its value in the deck {w}")),
            (Some(Nominal::Num(v)), None) if p.start_at(*v) => Start::Deck,
            (Some(Nominal::Num(v)), None) => Start::Middle(format!(
                "the deck's value {} is outside the range",
                super::report::value(*v)
            )),
            (Some(_), None) => Start::Middle("the deck gives no value".into()),
        })
        .collect()
}

/// For each of the values `names` (only where `asked`): what it depends on (`changes with
/// ...`), found by moving one thing at a time and reading what the deck then gives.
fn moves_with(
    src: &mut Source,
    cat: &Catalog,
    names: &[String],
    asked: &[bool],
    moves: &[(String, Vec<f64>)],
) -> Vec<Option<String>> {
    let mut why = vec![None; names.len()];
    if !asked.contains(&true) {
        return why;
    }
    let slot = |n: &String| Some(cat.assign(&[n]).ok()?.first()?.slot.clone());
    let slots: Vec<Option<Slot>> = names.iter().map(slot).collect();
    let last = src.points().len() - 1;
    // adding 0 changes nothing but tells the value
    let mut read = |set: Option<(&str, f64)>, point: usize| -> Option<Vec<Option<u64>>> {
        let ask = (names.iter().zip(asked))
            .filter(|(n, a)| **a && set.is_none_or(|s| s.0 != n.as_str()))
            .map(|(n, _)| (n.as_str(), Op::Add(0.0)));
        let all: Vec<Override> = (set.map(|(n, v)| (n, Op::Set(v))).into_iter().chain(ask))
            .map(|(n, op)| Override {
                target: n.to_string(),
                op,
            })
            .collect();
        // a name that cannot be changed is reported before the first run
        let set = cat.resolve(&all).ok()?;
        let (_, applied) = src.run(&set, Some(point));
        let of = |s: &Option<Slot>| {
            let a = applied.iter().find(|a| Some(&a.slot) == s.as_ref())?;
            Some(a.value.to_bits())
        };
        Some(slots.iter().map(of).collect())
    };
    let Some(base) = read(None, 0) else {
        return why;
    };
    let mut compare = |got: Option<Vec<Option<u64>>>, but: Option<&str>, reason: String| {
        for (i, v) in got.into_iter().flatten().enumerate() {
            if asked[i] && but != Some(names[i].as_str()) && v != base[i] && why[i].is_none() {
                why[i] = Some(reason.clone());
            }
        }
    };
    for (n, values) in moves {
        for v in values {
            compare(read(Some((n, *v)), 0), Some(n), format!("depends on {n}"));
        }
    }
    // the second point, the last one and some between them
    let mut points: Vec<usize> = (1..=16)
        .map(|k| k * last / 16)
        .chain([last.min(1)])
        .collect();
    points.sort_unstable();
    points.dedup();
    for k in points.into_iter().filter(|k| *k > 0) {
        compare(read(None, k), None, "changes with .step".into());
    }
    why
}

/// The parameter of a line, and whether the line gives its start.
fn param(e: &Entry, p: &mut Problems) -> Option<(Param, bool)> {
    const KEYS: [&str; 7] = ["min", "max", "start", "series", "integer", "log", "values"];
    let name = e.key.trim();
    let before = p.list.len();
    let forms = "need { min = ..., max = ... } or { values = [...] }";
    let Some(t) = file::fields(name, &e.value, &KEYS, p) else {
        p.at(e.line, format!("[param] {name}: {forms}"));
        return None;
    };
    let mut number = |k: &str| {
        let f = t.0.iter().find(|f| f.key == k)?;
        file::need_number(f, &format!("[param] {name} {k}"), p)
    };
    let (min, max, start) = (number("min"), number("max"), number("start"));
    let mut switch = |k: &str| -> Option<bool> {
        let f = t.0.iter().find(|f| f.key == k)?;
        match f.value.data {
            Data::Bool(b) => Some(b),
            _ => {
                p.at(f.line, format!("[param] {name} {k}: need true or false"));
                None
            }
        }
    };
    let (integer, log) = (switch("integer").unwrap_or(false), switch("log"));
    let series = t.get("series").and_then(|n| {
        let s = match &n.data {
            Data::Text(s) => Series::parse(s.trim()),
            _ => None,
        };
        if s.is_none() {
            p.at(
                n.line,
                format!("[param] {name} series: need one of {}", Series::NAMES),
            );
        }
        s
    });
    let list = t.get("values");
    if usize::from(integer) + usize::from(series.is_some()) + usize::from(log.is_some()) > 1 {
        p.at(
            e.line,
            format!("[param] {name}: give only one of series, integer and log"),
        );
    }
    if let Some(n) = list {
        if min.is_some() || max.is_some() || integer || series.is_some() || log.is_some() {
            p.at(
                n.line,
                format!("[param] {name}: values stands alone, only start may be added"),
            );
        }
    } else if p.list.len() == before && (min.is_none() || max.is_none()) {
        p.at(e.line, format!("[param] {name}: {forms}"));
    }
    if p.list.len() > before {
        return None;
    }
    let made = match list {
        Some(n) => {
            let v: Option<Vec<f64>> = match &n.data {
                Data::List(l) => l.iter().map(file::number).collect(),
                _ => None,
            };
            match v {
                Some(v) => Param::list(name, &v, start),
                None => Err(format!("{name}: values needs a list of numbers")),
            }
        }
        None => {
            let kind = match series {
                Some(s) => Kind::Series(s),
                None if integer => Kind::Integer,
                None => Kind::Continuous { log },
            };
            // both are given, see above
            Param::range(name, min?, max?, start, kind)
        }
    };
    (made.map_err(|m| p.at(e.line, format!("[param] {m}"))).ok()).map(|x| (x, start.is_some()))
}

/// `word` stands in the text of a card as a name of its own.
fn mentions(card: &str, word: &str) -> bool {
    (card.split(|c: char| !(c.is_alphanumeric() || c == '_'))).any(|w| w.eq_ignore_ascii_case(word))
}

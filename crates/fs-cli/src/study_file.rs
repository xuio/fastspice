//! The study file `NAME.toml` next to a deck: one format for the tolerance study and
//! the optimizer, so one file serves both.
//!
//! This module reads what both share: `deck`, `seed`, `max_steps`, `[goal]` and `[condition]`.
//! The other tables stay plain data ([`StudyFile::table`]) and are read by the study they belong
//! to. A TOML text and a Python dict become the same plain data ([`Node`]) first, so both take
//! one way through the checks. All problems are collected and carry their line.

use std::path::{Path, PathBuf};

use crate::cli;

/// The exit codes of every study.
pub mod exit {
    /// Finished, and what was asked for is met.
    pub const MET: i32 = 0;
    /// The nominal run failed, or no run gave a result.
    pub const NO_RESULT: i32 = 1;
    /// Wrong study file, names or options: nothing ran.
    pub const USAGE: i32 = 2;
    /// A file cannot be read or written.
    pub const IO: i32 = 4;
    /// Finished, and the requirement is missed (as a failed limit of `analyze emi`).
    pub const MISSED: i32 = 7;
    /// A crash, a lost worker, or a repeated run that differs from the journal.
    pub const INTERNAL: i32 = 70;
    /// Ctrl-C; the journal is valid and the same command goes on from there.
    pub const CANCELLED: i32 = 130;
}

/// One value of the file with the line it starts in (0: not from a file).
#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub line: usize,
    pub data: Data,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Data {
    Int(i64),
    Num(f64),
    Text(String),
    Bool(bool),
    List(Vec<Node>),
    Table(Table),
}

/// Keys in the order of the file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Table(pub Vec<Entry>);

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub key: String,
    pub line: usize,
    pub value: Node,
}

impl Table {
    pub fn get(&self, key: &str) -> Option<&Node> {
        self.0.iter().find(|e| e.key == key).map(|e| &e.value)
    }
}

impl Data {
    /// What it is, for messages.
    pub fn kind(&self) -> &'static str {
        match self {
            Data::Int(_) | Data::Num(_) => "a number",
            Data::Text(_) => "a text",
            Data::Bool(_) => "true/false",
            Data::List(_) => "a list",
            Data::Table(_) => "a table",
        }
    }
}

/// The problems of a study file, one line each: `filter.toml:12: ...`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Problems {
    file: String,
    pub list: Vec<String>,
}

impl Problems {
    pub fn new(file: &str) -> Problems {
        Problems {
            file: file.into(),
            list: Vec::new(),
        }
    }

    pub fn at(&mut self, line: usize, message: impl std::fmt::Display) {
        let m = match (self.file.as_str(), line) {
            ("", _) => message.to_string(),
            (f, 0) => format!("{f}: {message}"),
            (f, n) => format!("{f}:{n}: {message}"),
        };
        self.list.push(m);
    }

    /// `Err` with everything found so far, if anything was.
    pub fn check(&self) -> Result<(), Problems> {
        if self.list.is_empty() {
            Ok(())
        } else {
            Err(self.clone())
        }
    }
}

impl std::fmt::Display for Problems {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.list.join("\n"))
    }
}

impl std::error::Error for Problems {}

pub use crate::study::Part;

const PARTS: [(&str, Part); 5] = [
    ("db", Part::Db),
    ("mag", Part::Mag),
    ("phase", Part::Phase),
    ("re", Part::Re),
    ("im", Part::Im),
];

/// What a goal asks of its value.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Want {
    /// At least one side is given.
    Limits {
        min: Option<f64>,
        max: Option<f64>,
    },
    /// The objective of the optimizer; a tolerance study takes no notice of it.
    Minimize,
    Maximize,
}

/// One line of `[goal]`: a `.meas` of the deck and what it must be.
#[derive(Clone, Debug, PartialEq)]
pub struct Goal {
    /// As written; `.meas` names are compared without case.
    pub name: String,
    pub part: Part,
    pub want: Want,
    /// The size of a violation that counts as 1 (optimizer).
    pub scale: Option<f64>,
    pub line: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Span {
    /// Every value is run.
    List(Vec<f64>),
    /// From, to: only for the question where a circuit fails.
    Range(f64, f64),
}

/// One line of `[condition]`: a quantity of the deck and the values it must work at.
#[derive(Clone, Debug, PartialEq)]
pub struct Condition {
    /// A name as in `[tolerance]` and `[param]` (`temp`, `V1`, a `.param`).
    pub target: String,
    pub span: Span,
    pub line: usize,
}

/// A study file as far as both studies share it.
#[derive(Clone, Debug)]
pub struct StudyFile {
    /// Name for messages; empty when the data comes from Python.
    pub name: String,
    /// `deck` as written.
    pub deck: String,
    /// Where relative names start.
    pub dir: PathBuf,
    /// Drives every random number of the study.
    pub seed: u64,
    /// Ends a run after this many steps plus Newton iterations.
    pub max_steps: Option<u64>,
    /// In the order of the file.
    pub goals: Vec<Goal>,
    /// The goals [`TOTALS`], which the optimizer adds up over the parts it chooses.
    pub totals: Vec<Goal>,
    pub conditions: Vec<Condition>,
    pub rest: Table,
}

/// The keys both studies share.
const SHARED: [&str; 5] = ["deck", "seed", "max_steps", "goal", "condition"];
/// Goals that need no `.meas`: sums over the parts of a design ([`crate::opt`]).
const TOTALS: [&str; 3] = ["total.area", "total.cost", "total.count"];
/// The keys of one study. The other one passes over them.
const OWN: [&str; 9] = [
    "runs",
    "dist",
    "tolerance",
    "group",
    "yield",
    "alternative",
    "optimize",
    "param",
    "parts",
];

/// Seed without a `seed` line. It is always printed.
pub const DEFAULT_SEED: u64 = 1;

impl StudyFile {
    /// Reads a TOML study file.
    #[cfg(not(target_family = "wasm"))]
    pub fn read(path: &Path) -> Result<StudyFile, ReadError> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| ReadError::Io(format!("{}: {e}", path.display())))?;
        let name = path.file_name().unwrap_or(path.as_os_str());
        let dir = path.parent().unwrap_or(Path::new(""));
        StudyFile::parse(&text, &name.to_string_lossy(), dir).map_err(ReadError::Content)
    }

    #[cfg(not(target_family = "wasm"))]
    pub fn parse(text: &str, name: &str, dir: &Path) -> Result<StudyFile, Problems> {
        StudyFile::from_table(from_toml(text, name)?, name, dir)
    }

    /// From plain data, with the names and rules of the file.
    pub fn from_table(t: Table, name: &str, dir: &Path) -> Result<StudyFile, Problems> {
        let mut p = Problems::new(name);
        let mut f = StudyFile {
            name: name.into(),
            deck: String::new(),
            dir: dir.to_path_buf(),
            seed: DEFAULT_SEED,
            max_steps: None,
            goals: Vec::new(),
            totals: Vec::new(),
            conditions: Vec::new(),
            rest: Table::default(),
        };
        if t.get("deck").is_none() {
            p.at(0, "`deck = \"NAME.cir\"` is missing");
        }
        for e in t.0 {
            match e.key.as_str() {
                "deck" => match e.value.data {
                    Data::Text(s) if !s.trim().is_empty() => f.deck = s,
                    _ => p.at(e.line, "deck: write the file name in quotes"),
                },
                "seed" => f.seed = whole(&e, 0, &mut p).unwrap_or(DEFAULT_SEED),
                "max_steps" => f.max_steps = whole(&e, 1, &mut p),
                "goal" => {
                    let total = |g: &Goal| TOTALS.contains(&g.name.as_str());
                    (f.totals, f.goals) = goals(&e, &mut p).into_iter().partition(total);
                }
                "condition" => f.conditions = conditions(&e, &mut p),
                k if OWN.contains(&k) => f.rest.0.push(e),
                "matrix" => p.at(
                    e.line,
                    "[matrix] is not available yet; [group] describes parts that match",
                ),
                k => p.at(e.line, unknown(k, SHARED.into_iter().chain(OWN))),
            }
        }
        p.check()?;
        Ok(f)
    }

    /// The goals that are a value of the operating point, as `V(out)`, not the name of a `.meas`
    /// ([`fs_front::Swaps::values`]).
    pub fn values(&self) -> Vec<String> {
        (self.goals.iter())
            .map(|g| &g.name)
            .filter(|n| is_value(n))
            .cloned()
            .collect()
    }

    /// The deck's path.
    pub fn deck_path(&self) -> PathBuf {
        self.dir.join(&self.deck)
    }

    /// A key that belongs to one study only (`tolerance`, `param`, ...).
    pub fn table(&self, key: &str) -> Option<&Entry> {
        self.rest.0.iter().find(|e| e.key == key)
    }

    /// Every combination of the condition lists, the last line changing fastest; one empty
    /// combination without conditions. Ranges take no part.
    pub fn combinations(&self) -> Vec<Vec<(String, f64)>> {
        let mut out = vec![Vec::new()];
        for c in &self.conditions {
            if let Span::List(v) = &c.span {
                out = (out.iter())
                    .flat_map(|o| {
                        v.iter().map(move |x| {
                            let mut o = o.clone();
                            o.push((c.target.clone(), *x));
                            o
                        })
                    })
                    .collect();
            }
        }
        out
    }
}

/// Why a study file cannot be used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReadError {
    Io(String),
    Content(Problems),
}

impl ReadError {
    pub fn exit_code(&self) -> i32 {
        match self {
            ReadError::Io(_) => exit::IO,
            ReadError::Content(_) => exit::USAGE,
        }
    }
}

impl std::fmt::Display for ReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ReadError::Io(m) => f.write_str(m),
            ReadError::Content(p) => p.fmt(f),
        }
    }
}

/// `unknown key ...` with the closest known one.
pub fn unknown<'a>(key: &str, known: impl IntoIterator<Item = &'a str> + Clone) -> String {
    match cli::suggest(key, known.clone()) {
        Some(s) => format!("unknown key {key}; did you mean {s}?"),
        None => {
            let all: Vec<&str> = known.into_iter().collect();
            format!("unknown key {key}; known are {}", all.join(", "))
        }
    }
}

/// A number as written in a deck: `4.7n`, `1k5`, `-2m`, `1e-3`. Up to 15 digits it is the double
/// closest to the decimal number, so `20u` is 2e-5.
pub fn number_text(s: &str) -> Option<f64> {
    let s = s.trim();
    if !s.contains(|c: char| c.is_ascii_digit()) {
        return None;
    }
    let v = match s.parse::<f64>() {
        Ok(v) => v,
        Err(_) => fs_front::num::round15(fs_front::num::signed_value(s)?, false),
    };
    v.is_finite().then_some(v)
}

/// A finite number, plain or as a deck text.
pub fn number(n: &Node) -> Option<f64> {
    match &n.data {
        Data::Int(i) => Some(*i as f64),
        Data::Num(v) if v.is_finite() => Some(*v),
        Data::Text(s) => number_text(s),
        _ => None,
    }
}

/// [`number`], or a problem and `None`.
pub fn need_number(e: &Entry, what: &str, p: &mut Problems) -> Option<f64> {
    let v = number(&e.value);
    if v.is_none() {
        p.at(
            e.line,
            format!("{what}: need a number such as 0.5 or \"4.7n\""),
        );
    }
    v
}

/// A whole number from `least` on, or a problem and `None`.
pub fn whole(e: &Entry, least: u64, p: &mut Problems) -> Option<u64> {
    let v = match e.value.data {
        Data::Int(i) => u64::try_from(i).ok().filter(|v| *v >= least),
        _ => None,
    };
    if v.is_none() {
        p.at(
            e.line,
            format!("{}: need a whole number from {least} on", e.key),
        );
    }
    v
}

/// The entries of a table whose keys are names, each name once (names have no case).
pub fn named<'a>(e: &'a Entry, p: &mut Problems) -> &'a [Entry] {
    let Data::Table(t) = &e.value.data else {
        p.at(e.line, format!("{}: need a table: [{}]", e.key, e.key));
        return &[];
    };
    for (i, a) in t.0.iter().enumerate() {
        let same = |b: &&Entry| b.key.trim().eq_ignore_ascii_case(a.key.trim());
        if let Some(b) = t.0[..i].iter().find(same) {
            p.at(
                a.line,
                format!(
                    "[{}] {}: given twice (also in line {})",
                    e.key, a.key, b.line
                ),
            );
        }
    }
    &t.0
}

/// A table with fixed keys: reports the unknown ones. `name`: the line's name, for messages.
/// `None`: not a table (nothing is reported).
pub fn fields<'a>(name: &str, n: &'a Node, known: &[&str], p: &mut Problems) -> Option<&'a Table> {
    let Data::Table(t) = &n.data else {
        return None;
    };
    for e in &t.0 {
        if known.contains(&e.key.as_str()) {
            continue;
        }
        // TOML reads  x1.r3 = "1%"  as the key r3 of a table x1
        let dotted = !name.contains('*') && cli::suggest(&e.key, known.iter().copied()).is_none();
        let hint = if dotted {
            format!(
                "; a name with a dot needs quotes: \"{name}.{}\" = ...",
                e.key
            )
        } else {
            String::new()
        };
        p.at(
            e.line,
            format!("{name}: {}{hint}", unknown(&e.key, known.iter().copied())),
        );
    }
    Some(t)
}

/// `V(out)`, `I(R1)`, `V(a,b)`: one word and one pair of parentheses.
fn is_value(name: &str) -> bool {
    let inner = name
        .split_once('(')
        .filter(|(w, _)| !w.is_empty() && w.chars().all(|c| c.is_ascii_alphanumeric()))
        .and_then(|(_, r)| r.strip_suffix(')'));
    inner.is_some_and(|i| !i.trim().is_empty() && !i.contains(['(', ')', '"']))
}

fn goals(e: &Entry, p: &mut Problems) -> Vec<Goal> {
    const KEYS: [&str; 4] = ["min", "max", "part", "scale"];
    let mut out: Vec<Goal> = Vec::new();
    let mut objective: Option<&str> = None;
    // `total.area = ...` is the key `area` of a table `total`, which may also be a .meas
    let mut all = Vec::new();
    for g in named(e, p) {
        match &g.value.data {
            Data::Table(t) if g.key == "total" && t.0.iter().any(|x| of_total(&x.key)) => {
                all.extend(t.0.iter().map(|x| Entry {
                    key: format!("total.{}", x.key),
                    ..x.clone()
                }));
            }
            _ => all.push(g.clone()),
        }
    }
    for g in &all {
        let mut goal = Goal {
            name: g.key.trim().to_string(),
            part: Part::Db,
            want: Want::Minimize,
            scale: None,
            line: g.line,
        };
        if let Data::Text(s) = &g.value.data {
            goal.want = match s.trim() {
                "minimize" => Want::Minimize,
                "maximize" => Want::Maximize,
                _ => {
                    p.at(g.line, format!("[goal] {}: {}", g.key, GOAL_FORMS));
                    continue;
                }
            };
            match objective {
                Some(o) => p.at(
                    g.line,
                    format!(
                        "[goal] {}: only one goal can be minimized or maximized, and {o} is; \
                         give this one a limit",
                        g.key
                    ),
                ),
                None => objective = Some(&g.key),
            }
            out.push(goal);
            continue;
        }
        let before = p.list.len();
        let Some(t) = fields(&g.key, &g.value, &KEYS, p) else {
            p.at(g.line, format!("[goal] {}: {}", g.key, GOAL_FORMS));
            continue;
        };
        let (mut min, mut max) = (None, None);
        for f in &t.0 {
            let what = format!("[goal] {} {}", g.key, f.key);
            match f.key.as_str() {
                "min" => min = need_number(f, &what, p),
                "max" => max = need_number(f, &what, p),
                "scale" => {
                    goal.scale = need_number(f, &what, p);
                    if goal.scale.is_some_and(|s| s <= 0.0) {
                        p.at(f.line, format!("{what}: must be above 0"));
                    }
                }
                "part" => {
                    let s = match &f.value.data {
                        Data::Text(s) => s.trim().to_ascii_lowercase(),
                        _ => String::new(),
                    };
                    match PARTS.iter().find(|(n, _)| *n == s) {
                        Some((_, v)) => goal.part = *v,
                        None => p.at(
                            f.line,
                            format!("{what}: need \"db\", \"mag\", \"phase\", \"re\" or \"im\""),
                        ),
                    }
                }
                _ => {}
            }
        }
        if p.list.len() > before {
            continue;
        }
        match (min, max) {
            (None, None) => p.at(g.line, format!("[goal] {}: {}", g.key, GOAL_FORMS)),
            (Some(a), Some(b)) if a > b => {
                p.at(
                    g.line,
                    format!("[goal] {}: min {a} is above max {b}", g.key),
                );
            }
            _ => {
                goal.want = Want::Limits { min, max };
                out.push(goal);
            }
        }
    }
    out
}

fn of_total(key: &str) -> bool {
    TOTALS.iter().any(|t| t.strip_prefix("total.") == Some(key))
}

const GOAL_FORMS: &str =
    "need { min = ... }, { max = ... }, { min = ..., max = ... }, \"minimize\" or \"maximize\"";

/// The table `[condition]`.
pub fn conditions(e: &Entry, p: &mut Problems) -> Vec<Condition> {
    let mut out = Vec::new();
    for c in named(e, p) {
        let what = format!("[condition] {}", c.key);
        let forms = "need a list such as [-40, 25, 85], or { min = ..., max = ... }";
        let span = match &c.value.data {
            Data::List(l) => {
                let v: Option<Vec<f64>> = l.iter().map(number).collect();
                match v {
                    None => {
                        p.at(
                            c.line,
                            format!("{what}: the list has something else than numbers"),
                        );
                        continue;
                    }
                    Some(v) if v.is_empty() => {
                        p.at(c.line, format!("{what}: the list is empty"));
                        continue;
                    }
                    Some(v) => {
                        if let Some(i) = (1..v.len()).find(|&i| v[..i].contains(&v[i])) {
                            p.at(c.line, format!("{what}: {} is in the list twice", v[i]));
                        }
                        Span::List(v)
                    }
                }
            }
            Data::Table(_) => {
                let before = p.list.len();
                let Some(t) = fields(&c.key, &c.value, &["min", "max"], p) else {
                    continue;
                };
                let mut side = |k: &str| {
                    let f = t.0.iter().find(|f| f.key == k)?;
                    need_number(f, &format!("{what} {k}"), p)
                };
                match (side("min"), side("max")) {
                    (Some(a), Some(b)) if a < b => Span::Range(a, b),
                    (Some(a), Some(b)) => {
                        p.at(c.line, format!("{what}: min {a} is not below max {b}"));
                        continue;
                    }
                    _ => {
                        if p.list.len() == before {
                            p.at(c.line, format!("{what}: {forms}"));
                        }
                        continue;
                    }
                }
            }
            _ => match number(&c.value) {
                Some(v) => Span::List(vec![v]),
                None => {
                    p.at(c.line, format!("{what}: {forms}"));
                    continue;
                }
            },
        };
        out.push(Condition {
            target: c.key.trim().to_string(),
            span,
            line: c.line,
        });
    }
    out
}

/// A JSON object as plain data, its names in the order of the text; `null` is a name that is not
/// there. The browser build has no TOML parser and takes its files in this form.
pub fn from_json(text: &str, name: &str) -> Result<Table, Problems> {
    use serde::de::{Deserialize, Deserializer, Error, MapAccess, SeqAccess, Visitor};

    struct Json(Option<Data>);

    impl<'de> Deserialize<'de> for Json {
        fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Json, D::Error> {
            d.deserialize_any(Plain).map(Json)
        }
    }

    struct Plain;

    impl<'de> Visitor<'de> for Plain {
        type Value = Option<Data>;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a JSON value")
        }
        fn visit_unit<E>(self) -> Result<Option<Data>, E> {
            Ok(None)
        }
        fn visit_bool<E>(self, v: bool) -> Result<Option<Data>, E> {
            Ok(Some(Data::Bool(v)))
        }
        fn visit_i64<E>(self, v: i64) -> Result<Option<Data>, E> {
            Ok(Some(Data::Int(v)))
        }
        fn visit_u64<E>(self, v: u64) -> Result<Option<Data>, E> {
            Ok(Some(
                i64::try_from(v).map_or(Data::Num(v as f64), Data::Int),
            ))
        }
        fn visit_f64<E>(self, v: f64) -> Result<Option<Data>, E> {
            Ok(Some(Data::Num(v)))
        }
        fn visit_str<E>(self, v: &str) -> Result<Option<Data>, E> {
            Ok(Some(Data::Text(v.into())))
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut a: A) -> Result<Option<Data>, A::Error> {
            let mut l = Vec::new();
            while let Some(Json(v)) = a.next_element()? {
                let data = v.ok_or_else(|| A::Error::custom("null in a list"))?;
                l.push(Node { line: 0, data });
            }
            Ok(Some(Data::List(l)))
        }
        fn visit_map<A: MapAccess<'de>>(self, mut a: A) -> Result<Option<Data>, A::Error> {
            let mut t = Table::default();
            while let Some((key, Json(v))) = a.next_entry::<String, Json>()? {
                if t.get(&key).is_some() {
                    return Err(A::Error::custom(format!("{key} is there twice")));
                }
                t.0.extend(v.map(|data| Entry {
                    key,
                    line: 0,
                    value: Node { line: 0, data },
                }));
            }
            Ok(Some(Data::Table(t)))
        }
    }

    let mut p = Problems::new(name);
    match serde_json::from_str::<Json>(text.strip_prefix('\u{feff}').unwrap_or(text)) {
        Ok(Json(Some(Data::Table(t)))) => return Ok(t),
        Ok(_) => p.at(0, "need a JSON object { ... }"),
        // its text ends with the place
        Err(e) => p.at(0, e),
    }
    p.check()?;
    Ok(Table::default())
}

/// A TOML text as plain data.
#[cfg(not(target_family = "wasm"))]
pub fn from_toml(text: &str, name: &str) -> Result<Table, Problems> {
    use toml::de::{DeTable, DeValue};

    struct Lines(Vec<usize>);
    impl Lines {
        fn at(&self, byte: usize) -> usize {
            self.0.partition_point(|&s| s <= byte)
        }
    }

    fn table(t: &DeTable<'_>, l: &Lines, p: &mut Problems) -> Table {
        // the parser sorts by name
        let mut v: Vec<_> = t.iter().collect();
        v.sort_by_key(|(k, _)| k.span().start);
        let entries = v.into_iter().map(|(k, v)| Entry {
            key: k.get_ref().to_string(),
            line: l.at(k.span().start),
            value: node(v, l, p),
        });
        Table(entries.collect())
    }

    fn node(v: &toml::Spanned<DeValue<'_>>, l: &Lines, p: &mut Problems) -> Node {
        let line = l.at(v.span().start);
        let data = match v.get_ref() {
            DeValue::String(s) => Data::Text(s.to_string()),
            DeValue::Boolean(b) => Data::Bool(*b),
            DeValue::Integer(i) => match i64::from_str_radix(i.as_str(), i.radix()) {
                Ok(i) => Data::Int(i),
                Err(_) => {
                    p.at(line, format!("{i}: this whole number is too large"));
                    Data::Int(0)
                }
            },
            // a text that is no number (nan, inf) is reported where the number is needed
            DeValue::Float(f) => Data::Num(f.as_str().parse().unwrap_or(f64::NAN)),
            DeValue::Datetime(d) => Data::Text(d.to_string()),
            DeValue::Array(a) => Data::List(a.iter().map(|v| node(v, l, p)).collect()),
            DeValue::Table(t) => Data::Table(table(t, l, p)),
        };
        Node { line, data }
    }

    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let starts = std::iter::once(0).chain(text.match_indices('\n').map(|(i, _)| i + 1));
    let lines = Lines(starts.collect());
    let mut p = Problems::new(name);
    let t = match DeTable::parse(text) {
        Ok(t) => table(t.get_ref(), &lines, &mut p),
        Err(e) => {
            let line = e.span().map_or(0, |s| lines.at(s.start));
            // the parser explains over several lines
            p.at(line, e.message().trim().replace('\n', "; "));
            Table::default()
        }
    };
    p.check()?;
    Ok(t)
}

#[cfg(all(test, not(target_family = "wasm")))]
mod tests {
    use super::*;

    fn parse(s: &str) -> Result<StudyFile, Problems> {
        StudyFile::parse(s, "a.toml", Path::new("dir"))
    }

    #[test]
    fn json_is_the_same_plain_data() {
        fn text(d: &Data) -> String {
            match d {
                Data::Table(t) => {
                    let all =
                        t.0.iter()
                            .map(|e| format!("{}={}", e.key, text(&e.value.data)));
                    format!("{{{}}}", all.collect::<Vec<_>>().join(";"))
                }
                Data::List(l) => {
                    let all = l.iter().map(|n| text(&n.data));
                    format!("[{}]", all.collect::<Vec<_>>().join(","))
                }
                d => format!("{d:?}"),
            }
        }
        let a = from_toml(
            "z = 1\na = [\"x\", 2.5, true]\n[t.b]\nk = \"1k\"\n[t.a]\nn = -3\n",
            "",
        );
        let b = from_json(
            r#"{"z": 1, "a": ["x", 2.5, true], "none": null, "t": {"b": {"k": "1k"}, "a": {"n": -3}}}"#,
            "",
        );
        assert_eq!(
            text(&Data::Table(a.unwrap())),
            text(&Data::Table(b.unwrap()))
        );
        for (bad, why) in [
            ("[1]", "need a JSON object"),
            ("{\"a\": 1, \"a\": 2}", "a is there twice"),
            ("{\"a\": [null]}", "null in a list"),
            ("{\"a\": }", "line 1 column 7"),
        ] {
            let e = from_json(bad, "p.json").unwrap_err().to_string();
            assert!(e.starts_with("p.json") && e.contains(why), "{e}");
        }
    }

    #[test]
    fn one_file_for_both_studies() {
        let f = parse(
            r#"deck = "buck.cir"
seed = 7
max_steps = 100_000

[tolerance]
"R*" = "1%"
"x1.r3" = { tol = "5%" }

[param]
Rcomp = { min = "1k", max = "100k" }

[goal]
zz    = { min = 9.5, max = "10.5" }
noise = { max = "20u" }
gain  = { min = -3, part = "phase", scale = 2 }
loss  = "minimize"

[condition]
temp = [-40, 25, 85]
V1   = ["4.5", 5.5]
Vx   = { min = 3, max = 6 }
"#,
        )
        .unwrap();
        assert_eq!((f.seed, f.max_steps), (7, Some(100_000)));
        assert_eq!(f.deck_path(), Path::new("dir").join("buck.cir"));
        let g: Vec<_> = (f.goals.iter())
            .map(|g| (g.name.as_str(), g.want, g.part, g.scale, g.line))
            .collect();
        let lim = |min, max| Want::Limits { min, max };
        assert_eq!(
            g,
            [
                ("zz", lim(Some(9.5), Some(10.5)), Part::Db, None, 13),
                ("noise", lim(None, Some(2e-5)), Part::Db, None, 14),
                ("gain", lim(Some(-3.0), None), Part::Phase, Some(2.0), 15),
                ("loss", Want::Minimize, Part::Db, None, 16),
            ]
        );
        assert_eq!(f.conditions[2].span, Span::Range(3.0, 6.0));
        let c: Vec<Vec<f64>> = (f.combinations().iter())
            .map(|c| c.iter().map(|x| x.1).collect())
            .collect();
        assert_eq!(c.len(), 6);
        assert_eq!(c[1], [-40.0, 5.5]);
        assert_eq!(c[2], [25.0, 4.5]);
        // the tables of one study are kept as they are, in order
        let Data::Table(t) = &f.table("tolerance").unwrap().value.data else {
            panic!()
        };
        assert_eq!(t.0[0].key, "R*");
        assert_eq!((t.0[1].key.as_str(), t.0[1].line), ("x1.r3", 7));
        assert!(f.table("group").is_none());
    }

    #[test]
    fn numbers_as_in_a_deck() {
        for (s, v) in [
            ("20u", Some(2e-5)),
            ("4.7n", Some(4.7e-9)),
            ("-2m", Some(-2e-3)),
            ("1k5", Some(1500.0)),
            ("2.2Meg", Some(2.2e6)),
            (" 1e-3 ", Some(1e-3)),
            ("0.1000000000000000055", Some(0.1)),
            ("inf", None),
            ("nan", None),
            ("1 k", None),
            ("k", None),
            ("", None),
            ("1e999", None),
        ] {
            assert_eq!(number_text(s), v, "{s}");
        }
    }

    /// Every wrong line is reported at once, with its number.
    #[test]
    fn problems_name_the_line() {
        for (text, want) in [
            (
                "seed = 1",
                &["a.toml: `deck = \"NAME.cir\"` is missing"][..],
            ),
            (
                "deck = \"a\"\nseed = -1\nmax_steps = 0\ngaol = 1\n",
                &[
                    "a.toml:2: seed: need a whole number from 0 on",
                    "a.toml:3: max_steps: need a whole number from 1 on",
                    "a.toml:4: unknown key gaol; did you mean goal?",
                ],
            ),
            (
                "deck = \"a\"\n[goal]\na = 3\nb = { min = 2, max = 1 }\nc = {}\n\
                 d = { mim = 1 }\ne = { min = \"x\" }\nf = { min = nan }\n\
                 g = { max = 1, part = \"abs\" }\nh = { max = 1, scale = 0 }\nA = { min = 1 }\n",
                &[
                    "a.toml:11: [goal] A: given twice (also in line 3)",
                    "a.toml:3: [goal] a: need { min",
                    "a.toml:4: [goal] b: min 2 is above max 1",
                    "a.toml:5: [goal] c: need { min",
                    "a.toml:6: d: unknown key mim; did you mean min?",
                    "a.toml:7: [goal] e min: need a number",
                    "a.toml:8: [goal] f min: need a number",
                    "a.toml:9: [goal] g part: need \"db\"",
                    "a.toml:10: [goal] h scale: must be above 0",
                ],
            ),
            (
                "deck = \"a\"\n[goal]\na = \"minimize\"\nb = \"maximize\"\n",
                &["a.toml:4: [goal] b: only one goal can be minimized or maximized, and a is"],
            ),
            (
                "deck = \"a\"\n[condition]\na = []\nb = [1, 1]\nc = [1, true]\n\
                 d = { min = 1 }\ne = { min = 2, max = 1 }\nx1.r3 = [1]\n",
                &[
                    "a.toml:3: [condition] a: the list is empty",
                    "a.toml:4: [condition] b: 1 is in the list twice",
                    "a.toml:5: [condition] c: the list has something else",
                    "a.toml:6: [condition] d: need a list",
                    "a.toml:7: [condition] e: min 2 is not below max 1",
                    "a.toml:8: x1: unknown key r3; known are min, max; a name with a dot needs \
                     quotes: \"x1.r3\" = ...",
                ],
            ),
            ("deck = \"a\"\nseed = = 2\n", &["a.toml:2: "]),
            ("deck = \"a\"\ndeck = \"b\"\n", &["a.toml:2: "]),
            (
                "deck = \"a\"\nseed = 99999999999999999999\n",
                &["a.toml:2: 99999999999999999999: this whole number is too large"],
            ),
        ] {
            let e = parse(text).unwrap_err();
            assert_eq!(e.list.len(), want.len(), "{e}");
            for (got, want) in e.list.iter().zip(want) {
                assert!(got.starts_with(want), "{got}\n{want}");
            }
        }
    }
}

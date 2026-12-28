//! The tolerance study `fastspice tol NAME.toml`: how the limits of the parts reach
//! the results of a circuit. Error budget, yield and worst case of one deck, from one file.
//!
//! - this module: the tables `[tolerance]`, `[group]`, `[yield]` and what they mean for the deck;
//! - [`alt`]: the table `[alternative]`, other parts on the same boards;
//! - [`run`]: which runs are made, in which order, with journal and restart;
//! - [`report`]: one structure, printed as text or JSON;
//! - [`cmd`]: the command line.
//!
//! The arithmetic is in `fs_analysis::tol`, the runs are [`crate::study`].

pub mod alt;
pub mod cmd;
pub mod report;
pub mod run;

use fs_analysis::opt::Series;
use fs_analysis::tol::dist::{Dist, Model, Quantity, group_limits, nearest};
use fs_front::vary::{Assigned, Catalog, Nominal, Op, Override, Slot};

use crate::study::Study;
use crate::study_file::{
    Data, Entry, Node, Problems, Span, StudyFile, fields, named, number_text, whole,
};

/// Boards without a `runs` line.
pub const DEFAULT_RUNS: u64 = 1000;

/// A tolerance as written: a fraction of the value, or an amount in its unit.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Amount {
    v: f64,
    relative: bool,
}

/// One line of `[tolerance]`.
#[derive(Clone, Debug, PartialEq)]
struct Line {
    pattern: String,
    line: usize,
    lo: f64,
    hi: f64,
    relative: bool,
    dist: Dist,
    series: Option<Series>,
}

/// One `[group.NAME]`.
#[derive(Clone, Debug, PartialEq)]
struct Group {
    name: String,
    line: usize,
    parts: Vec<String>,
    tol: f64,
    ratio: f64,
    dist: Dist,
}

/// The tables of a tolerance study.
#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub runs: u64,
    /// The yield that must be shown, 0 to 1.
    pub required: Option<f64>,
    /// The boards to compare; the first has the parts of the deck.
    pub variants: Vec<alt::Variant>,
    dist: Dist,
    lines: Vec<Line>,
    groups: Vec<Group>,
}

/// `"1%"` or a plain number.
fn amount(n: &Node) -> Option<Amount> {
    if let Data::Text(s) = &n.data
        && let Some(p) = s.trim().strip_suffix('%')
    {
        // the double nearest to the decimal fraction
        let v = fs_front::num::round15(number_text(p)? / 100.0, false);
        return Some(Amount { v, relative: true });
    }
    Some(Amount {
        v: crate::study_file::number(n)?,
        relative: false,
    })
}

fn need_amount(e: &Entry, what: &str, p: &mut Problems) -> Option<Amount> {
    let a = amount(&e.value).filter(|a| a.v >= 0.0);
    if a.is_none() {
        p.at(
            e.line,
            format!("{what}: need \"1%\", or an amount of 0 or more such as \"2m\""),
        );
    }
    a
}

/// A percentage; anything else is a problem.
fn percent(e: &Entry, what: &str, p: &mut Problems) -> Option<f64> {
    let a = amount(&e.value).filter(|a| a.relative && a.v >= 0.0);
    if a.is_none() {
        p.at(e.line, format!("{what}: need a percentage such as \"1%\""));
    }
    a.map(|a| a.v)
}

fn text(e: &Entry) -> &str {
    match &e.value.data {
        Data::Text(s) => s.trim(),
        _ => "",
    }
}

fn dist(e: &Entry, what: &str, p: &mut Problems) -> Option<Dist> {
    match text(e).to_ascii_lowercase().as_str() {
        "uniform" => Some(Dist::Uniform),
        "normal" => Some(Dist::Normal { sigma: None }),
        "corner" => Some(Dist::Corner),
        _ => {
            p.at(
                e.line,
                format!("{what}: need \"uniform\", \"normal\" or \"corner\""),
            );
            None
        }
    }
}

impl Config {
    /// Reads the tables; all problems at once.
    pub fn read(f: &StudyFile) -> Result<Config, Problems> {
        let mut p = Problems::new(&f.name);
        let mut c = Config {
            runs: DEFAULT_RUNS,
            required: None,
            variants: Vec::new(),
            dist: Dist::default(),
            lines: Vec::new(),
            groups: Vec::new(),
        };
        if let Some(e) = f.table("runs") {
            c.runs = whole(e, 2, &mut p).unwrap_or(DEFAULT_RUNS);
        }
        let default = match f.table("dist") {
            Some(e) => dist(e, "dist", &mut p).unwrap_or_default(),
            None => Dist::default(),
        };
        c.dist = default;
        if let Some(e) = f.table("yield") {
            let known = fields("[yield]", &e.value, &["min"], &mut p);
            match known.and_then(|t| t.0.iter().find(|x| x.key == "min")) {
                Some(m) => {
                    let v = match amount(&m.value) {
                        Some(a) if a.v > 0.0 && a.v < 1.0 => Some(a.v),
                        _ => None,
                    };
                    if v.is_none() {
                        p.at(
                            m.line,
                            "[yield] min: need a share between 0 and 1 such as 0.99 or \"99%\" \
                             (no number of boards can show 100 %)",
                        );
                    }
                    c.required = v;
                }
                None => p.at(e.line, "[yield]: need min = 0.99"),
            }
        }
        if let Some(e) = f.table("tolerance") {
            for t in named(e, &mut p) {
                c.lines.extend(line(t, default, &mut p));
            }
        }
        if let Some(e) = f.table("group") {
            for g in named(e, &mut p) {
                c.groups.extend(group(g, default, &mut p));
            }
        }
        c.variants = alt::variants(f, &c, &mut p);
        if c.lines.is_empty() && c.groups.is_empty() && p.list.is_empty() {
            p.at(
                0,
                "nothing varies: write a [tolerance] table, e.g. \"R*\" = \"1%\"",
            );
        }
        p.check()?;
        Ok(c)
    }
}

fn line(e: &Entry, default: Dist, p: &mut Problems) -> Option<Line> {
    let what = format!("[tolerance] {}", e.key);
    let mut l = Line {
        pattern: e.key.trim().to_string(),
        line: e.line,
        lo: 0.0,
        hi: 0.0,
        relative: true,
        dist: default,
        series: None,
    };
    let Data::Table(_) = &e.value.data else {
        let a = need_amount(e, &what, p)?;
        (l.lo, l.hi, l.relative) = (-a.v, a.v, a.relative);
        return Some(l);
    };
    let keys = ["tol", "plus", "minus", "dist", "sigma", "series"];
    let before = p.list.len();
    let t = fields(&e.key, &e.value, &keys, p)?;
    let get = |k: &str| t.0.iter().find(|x| x.key == k);
    let mut side = |k: &str| get(k).and_then(|x| need_amount(x, &format!("{what} {k}"), p));
    let (tol, plus, minus, sigma) = (side("tol"), side("plus"), side("minus"), side("sigma"));
    if let Some(d) = get("dist") {
        l.dist = dist(d, &format!("{what} dist"), p).unwrap_or_default();
    }
    if let Some(s) = get("series") {
        l.series = Series::parse(text(s));
        if l.series.is_none() {
            p.at(
                s.line,
                format!("{what} series: need one of {}", Series::NAMES),
            );
        }
    }
    if p.list.len() > before {
        return None;
    }
    let mut problem = |m: &str| {
        p.at(e.line, format!("{what}: {m}"));
        None
    };
    if tol.is_some() && (plus.is_some() || minus.is_some()) {
        return problem("give tol, or plus and minus, not both");
    }
    let (plus, minus) = match tol {
        Some(t) => (Some(t), Some(t)),
        None => (plus, minus),
    };
    if plus.is_none() && minus.is_none() && l.series.is_none() {
        return problem("need tol = \"1%\", or plus and minus");
    }
    let all: Vec<Amount> = [plus, minus, sigma].into_iter().flatten().collect();
    // 0 has no unit
    let mut kinds = all.iter().filter(|a| a.v != 0.0).map(|a| a.relative);
    l.relative = kinds.next().unwrap_or(true);
    if kinds.any(|k| k != l.relative) {
        return problem("percentages and amounts cannot be mixed in one line");
    }
    (l.hi, l.lo) = (plus.map_or(0.0, |a| a.v), -minus.map_or(0.0, |a| a.v));
    if let Some(s) = sigma {
        if !matches!(l.dist, Dist::Normal { .. }) {
            return problem("sigma belongs to dist = \"normal\"");
        }
        if s.v == 0.0 {
            return problem("sigma must be above 0");
        }
        l.dist = Dist::Normal { sigma: Some(s.v) };
    }
    Some(l)
}

fn group(e: &Entry, default: Dist, p: &mut Problems) -> Option<Group> {
    let what = format!("[group.{}]", e.key);
    let before = p.list.len();
    let Some(t) = fields(&what, &e.value, &["parts", "tol", "ratio", "dist"], p) else {
        p.at(
            e.line,
            format!("{what}: need a table with parts, tol and ratio"),
        );
        return None;
    };
    let get = |k: &str| t.0.iter().find(|x| x.key == k);
    let mut parts = Vec::new();
    if let Some(Data::List(l)) = get("parts").map(|x| &x.value.data) {
        for n in l {
            match &n.data {
                Data::Text(s) if !s.trim().is_empty() => parts.push(s.trim().to_string()),
                _ => p.at(e.line, format!("{what} parts: need names in quotes")),
            }
        }
    }
    if parts.is_empty() {
        p.at(e.line, format!("{what}: need parts = [\"R1\", \"R2\"]"));
    }
    let mut need = |k: &str| match get(k) {
        Some(x) => percent(x, &format!("{what} {k}"), p),
        None => {
            p.at(e.line, format!("{what}: {k} = \"...%\" is missing"));
            None
        }
    };
    let (tol, ratio) = (need("tol"), need("ratio"));
    let d = match get("dist") {
        Some(d) => dist(d, &format!("{what} dist"), p),
        None => Some(default),
    };
    let (tol, ratio, dist) = (tol?, ratio?, d?);
    if let Err(m) = group_limits(tol, ratio) {
        p.at(e.line, format!("{what}: {m}"));
    }
    (p.list.len() == before).then(|| Group {
        name: e.key.trim().to_string(),
        line: e.line,
        parts,
        tol,
        ratio,
        dist,
    })
}

/// A study file applied to its deck: every name is found, every limit makes sense.
#[derive(Clone, Debug)]
pub struct Plan {
    pub model: Model,
    /// Per quantity: a range of `[condition]`. It is searched, but no board draws it.
    pub ranges: Vec<bool>,
    /// Values every run gets: nominal values moved to a preferred number.
    fixed: Vec<Override>,
    /// Every operating condition with the values it sets, and its name (`temp=-40 v1=4.5`).
    pub conditions: Vec<(Vec<Override>, String)>,
    pub notices: Vec<String>,
}

fn set(target: String, v: f64) -> Override {
    Override {
        target,
        op: Op::Set(v),
    }
}

impl Plan {
    /// `base`: values every run gets instead of those of the deck (a design of the optimizer).
    /// `values`: other values for parts, by an alternative.
    pub fn new(
        f: &StudyFile,
        c: &Config,
        study: &Study,
        base: &[(String, f64)],
        values: &[(String, f64)],
    ) -> Result<Plan, Problems> {
        let cat = study.catalog();
        let mut p = Problems::new(&f.name);
        let mut plan = Plan {
            model: Model::default(),
            ranges: Vec::new(),
            fixed: Vec::new(),
            conditions: Vec::new(),
            notices: Vec::new(),
        };
        let new = other_values(f, cat, values, &mut p);
        let mut all = Vec::new();
        for (name, v) in base {
            // the optimizer has checked the names
            let slots = cat.assign(&[name]).unwrap_or_default();
            all.extend(slots.into_iter().map(|a| (a.slot, *v)));
        }
        all.retain(|(s, _)| !new.iter().any(|(n, _)| n == s));
        all.extend(new);
        plan.parts(c, study, &all, &mut p);
        plan.ranges = vec![false; plan.model.quantities.len()];
        plan.condition_lists(f, cat, &mut p);
        p.check()?;
        if plan.model.quantities.is_empty() {
            p.at(0, "nothing varies: every tolerance is 0");
        }
        p.check()?;
        Ok(plan)
    }

    /// `[tolerance]` and `[group]`, the parts in the order of the deck.
    fn parts(&mut self, c: &Config, study: &Study, values: &[(Slot, f64)], p: &mut Problems) {
        let cat = study.catalog();
        (self.fixed).extend(values.iter().map(|(s, v)| set(s.to_string(), *v)));
        let mut patterns: Vec<&str> = c.lines.iter().map(|l| l.pattern.as_str()).collect();
        // pattern -> group
        let mut of: Vec<Option<usize>> = vec![None; patterns.len()];
        for (g, x) in c.groups.iter().enumerate() {
            for n in &x.parts {
                patterns.push(n);
                of.push(Some(g));
            }
        }
        let mut assigned = match cat.assign(&patterns) {
            Ok(a) => a,
            Err(e) => {
                e.0.iter().for_each(|m| p.at(0, m));
                return;
            }
        };
        // a part may get its value from one of the values changed here (`R1 a b {Rx}`)
        if !values.is_empty() {
            let given = |a: &Assigned| values.iter().find(|(s, _)| *s == a.slot).map(|v| v.1);
            let names: Vec<String> = (assigned.iter())
                .filter(|a| given(a).is_none() && matches!(a.nominal, Nominal::Num(_)))
                .map(|a| a.slot.to_string())
                .collect();
            let now = match study.values_at(&self.fixed, &names) {
                Ok(v) => v,
                Err(e) => {
                    p.at(0, e.message());
                    return;
                }
            };
            for a in &mut assigned {
                let read = || now.get(&a.slot.to_string().to_lowercase()).copied();
                if let Some(v) = given(a).or_else(read) {
                    a.nominal = Nominal::Num(v);
                }
            }
        }
        let mut members: Vec<Vec<String>> = vec![Vec::new(); c.groups.len()];
        for a in &assigned {
            let name = a.slot.to_string();
            match of[a.pattern] {
                Some(g) => {
                    let x = &c.groups[g];
                    if let Err(m) = usable(a, -x.tol, x.tol, true) {
                        p.at(x.line, format!("[group.{}] {name}: {m}", x.name));
                    }
                    members[g].push(name);
                }
                None => self.part(&c.lines[a.pattern], a, name, p),
            }
        }
        for (g, parts) in c.groups.iter().zip(&members) {
            if parts.len() < 2 {
                p.at(
                    g.line,
                    format!("[group.{}]: a group needs two parts or more", g.name),
                );
            } else if let Err(m) = self.model.group(&g.name, parts, g.tol, g.ratio, g.dist) {
                p.at(g.line, format!("[group.{}]: {m}", g.name));
            }
        }
        if !patterns.iter().any(|s| s.contains('.')) {
            for (i, s) in patterns.iter().enumerate().filter(|(_, s)| s.contains('*')) {
                let inside = cat.inside(s);
                if inside > 0 {
                    let n = assigned.iter().filter(|a| a.pattern == i).count();
                    self.notices.push(format!(
                        "{s}: {n} parts vary; {inside} inside subcircuits do not (name them as \
                         \"x1.{s}\" if they are parts of the board)"
                    ));
                }
            }
        }
    }

    fn part(&mut self, l: &Line, a: &Assigned, name: String, p: &mut Problems) {
        let none = l.lo == 0.0 && l.hi == 0.0;
        if none && l.series.is_none() {
            return; // "0" takes a part out
        }
        if let Err(m) = usable(a, l.lo, l.hi, l.relative) {
            // a wildcard passes over what has no number of its own only if the line says so
            p.at(l.line, format!("[tolerance] {name}: {m}"));
            return;
        }
        if let (Some(s), Nominal::Num(v)) = (l.series, &a.nominal) {
            let to = nearest(&s.decade(), *v);
            if to != *v {
                self.notices
                    .push(format!("{name}: nominal {v} becomes {to} ({s:?})"));
                self.fixed.push(set(name.clone(), to));
            }
        }
        if !none {
            let q = Quantity {
                name: name.clone(),
                lo: l.lo,
                hi: l.hi,
                dist: l.dist,
            };
            self.model.part(&name, !l.relative, q);
        }
    }

    fn condition_lists(&mut self, f: &StudyFile, cat: &Catalog, p: &mut Problems) {
        let mut lists: Vec<(String, &[f64])> = Vec::new();
        for c in &f.conditions {
            if c.target.contains('*') {
                p.at(
                    c.line,
                    format!("[condition] {}: name one quantity", c.target),
                );
                continue;
            }
            let a = match cat.assign(&[&c.target]) {
                Ok(a) => a,
                Err(e) => {
                    let list = e.0.iter();
                    list.for_each(|m| p.at(c.line, format!("[condition] {m}")));
                    continue;
                }
            };
            for a in &a {
                let name = a.slot.to_string();
                if let Nominal::Fixed(m) = &a.nominal {
                    p.at(c.line, format!("[condition] {name}: {m}"));
                    continue;
                }
                match (&c.span, &a.nominal) {
                    (Span::List(v), _) => lists.push((name, v)),
                    (Span::Range(lo, hi), Nominal::Num(v)) if lo <= v && v <= hi => {
                        let q = Quantity {
                            name: name.clone(),
                            lo: lo - v,
                            hi: hi - v,
                            dist: Dist::Uniform,
                        };
                        self.model.part(&name, true, q);
                        self.ranges.push(true);
                    }
                    (Span::Range(..), Nominal::Num(v)) => p.at(
                        c.line,
                        format!("[condition] {name}: the deck's value {v} is outside the range"),
                    ),
                    (Span::Range(..), _) => p.at(
                        c.line,
                        format!("[condition] {name}: a range needs a value in the deck"),
                    ),
                }
            }
        }
        self.conditions = vec![(Vec::new(), String::new())];
        for (name, v) in &lists {
            self.conditions = (self.conditions.iter())
                .flat_map(|(o, label)| {
                    v.iter().map(move |x| {
                        let mut o = o.clone();
                        o.push(set(name.clone(), *x));
                        let sep = if label.is_empty() { "" } else { " " };
                        (o, format!("{label}{sep}{name}={x}"))
                    })
                })
                .collect();
        }
    }

    /// The overrides of one run. At nominal and without a condition there are none: the run is
    /// the deck as written.
    pub fn overrides(&self, condition: usize, dev: &[f64]) -> Vec<Override> {
        // in this order for one name: the condition's value, then its tolerance
        let mut o = self.fixed.clone();
        o.extend(self.conditions[condition].0.iter().cloned());
        o.extend(self.model.changes(dev).into_iter().map(|(t, c)| {
            use fs_analysis::tol::dist::Change;
            Override {
                target: t.to_string(),
                op: match c {
                    Change::Scale(k) => Op::Scale(k),
                    Change::Add(d) => Op::Add(d),
                },
            }
        }));
        o
    }
}

/// The places of an alternative's values.
fn other_values(
    f: &StudyFile,
    cat: &Catalog,
    values: &[(String, f64)],
    p: &mut Problems,
) -> Vec<(Slot, f64)> {
    let mut out = Vec::new();
    for (name, v) in values {
        let what = format!("[alternative.{name}]");
        match cat.assign(&[name]) {
            Err(e) => e.0.iter().for_each(|m| p.at(0, format!("{what}: {m}"))),
            Ok(_) if name.contains('*') => p.at(0, format!("{what}: name one part")),
            Ok(a) => {
                for a in a {
                    if let Nominal::Fixed(m) = &a.nominal {
                        p.at(0, format!("{what}: {m}"));
                    }
                    out.push((a.slot, *v));
                }
            }
        }
        if (f.conditions.iter()).any(|c| c.target.trim().eq_ignore_ascii_case(name)) {
            p.at(0, format!("{what}: [condition] sets this value"));
        }
    }
    out
}

/// Can this value have these limits?
fn usable(a: &Assigned, lo: f64, hi: f64, relative: bool) -> Result<(), String> {
    let v = match &a.nominal {
        Nominal::Num(v) => *v,
        Nominal::Unset => return Err("the deck gives no value, so it has no tolerance".into()),
        Nominal::Fixed(m) => return Err(m.clone()),
    };
    if relative && v == 0.0 {
        return Err("the value is 0, a percentage of it is 0 too; give an amount".into());
    }
    if relative && lo <= -1.0 {
        return Err("a tolerance of -100 % or more reaches 0 or turns the sign".into());
    }
    let (x, y) = if relative {
        (v * (1.0 + lo), v * (1.0 + hi))
    } else {
        (v + lo, v + hi)
    };
    if let Slot::Main(n) = &a.slot {
        let kind = n.rsplit('.').next().and_then(|s| s.bytes().next());
        match kind {
            Some(b'k') if x.abs() >= 1.0 || y.abs() >= 1.0 => {
                return Err("the coupling reaches 1 within its tolerance".into());
            }
            Some(b'r' | b'c' | b'l')
                if v != 0.0 && (x == 0.0 || y == 0.0 || (x < 0.0) != (y < 0.0)) =>
            {
                return Err("the value reaches 0 or turns its sign within the tolerance".into());
            }
            _ => {}
        }
    }
    Ok(())
}

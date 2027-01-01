//! The plan file of `fastspice emc`: the ports of a board, the tests, what must not happen, and
//! the changes to try. Read like the file of `tol` and `opt` ([`crate::study_file`]).

use std::path::{Path, PathBuf};

use fs_analysis::criteria::Criterion;

use super::deck::{REF, same};
use super::filter::Wish;
use super::fit::{self, Unknown};
use super::judge::{Pass, Signal};
use super::measured::{self, Measured};
use super::preset::{self, LeftOut};
use super::sample::Sample;
use super::tests::{self, touch::Limit};
use crate::study_file::{
    Condition, Data, Entry, Node, Problems, Span, Table, conditions, fields, named, need_number,
    number, number_text, unknown, whole,
};

/// What ties the board to the ground plane of the test.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Plane {
    /// Node 0 is the plane.
    Direct,
    /// This capacitance.
    C(f64),
    /// Node 0 of the deck is the plane, the board's own ground is [`Plan::ground`], and what ties
    /// the two is in the deck.
    Deck,
}

impl Plane {
    /// Node 0 of the deck is the plane.
    pub fn is_node_0(self) -> bool {
        matches!(self, Plane::Direct | Plane::Deck)
    }
}

/// `[port.NAME]`.
#[derive(Clone, Debug, PartialEq)]
pub struct Port {
    pub name: String,
    /// Nodes of the deck.
    pub wires: Vec<String>,
    pub ret: String,
    /// The parts that are not on the board. `None`: not said.
    pub outside: Option<Vec<String>>,
    /// `supply`, `signal` or `telecom`.
    pub kind: String,
    /// Mains frequency of an AC supply port.
    pub mains: Option<f64>,
    /// Keys that only some tests need (`cable`, `cdn`, `line`).
    pub keys: Table,
    pub line: usize,
}

impl Port {
    /// Stands for the board in a plan without ports.
    fn board() -> Port {
        Port {
            name: "board".into(),
            wires: Vec::new(),
            ret: "0".into(),
            outside: Some(Vec::new()),
            kind: "signal".into(),
            mains: None,
            keys: Table::default(),
            line: 0,
        }
    }

    /// The wires have no return conductor: a cable given as one line over the ground plane.
    pub fn alone(&self) -> bool {
        self.ret == REF
    }

    /// The conductors of the port: the wires, then the return if there is one.
    pub fn lines(&self) -> impl Iterator<Item = &String> {
        self.wires
            .iter()
            .chain((!self.alone()).then_some(&self.ret))
    }

    /// One of [`Port::keys`].
    pub fn key(&self, k: &str) -> Option<&Node> {
        self.keys.0.iter().find(|e| e.key == k).map(|e| &e.value)
    }
}

/// `[test.NAME]`.
#[derive(Clone, Debug, PartialEq)]
pub struct Test {
    pub name: String,
    /// Of [`tests::find`].
    pub kind: String,
    /// `None`: every port.
    pub ports: Option<Vec<String>>,
    /// Rising, above 0; empty for a test without levels.
    pub levels: Vec<f64>,
    /// `level = N` of the standard.
    pub level: Option<u64>,
    /// What the board has to stand; else the largest level.
    pub needed: Option<f64>,
    /// `find = "lowest"` or `"each"`.
    pub search: bool,
    /// `find = "each"`: the lowest failing level of every criterion.
    pub each: bool,
    pub signs: Option<Vec<f64>>,
    pub phases: Option<Vec<f64>>,
    /// Names of the criteria; `None`: all.
    pub pass: Option<Vec<String>>,
    /// Time after the disturbance.
    pub tail: Option<f64>,
    /// The keys of its kind.
    pub keys: Table,
    /// A test of a preset, and what the standard asks for.
    pub asked: Option<String>,
    pub line: usize,
}

/// `[variant.NAME]`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Variant {
    pub name: String,
    pub add: Vec<String>,
    pub remove: Vec<String>,
    pub values: Vec<(String, f64)>,
    pub models: Vec<(String, String)>,
    pub files: Vec<PathBuf>,
}

#[derive(Clone, Debug)]
pub struct Plan {
    /// For messages and the report.
    pub name: String,
    pub dir: PathBuf,
    pub deck: String,
    /// Time before the disturbance; else the stop time of the deck's `.tran`.
    pub settle: Option<f64>,
    pub max_step: Option<f64>,
    pub max_steps: Option<u64>,
    /// Longest time for one run, s of the clock on the wall.
    pub time_limit: Option<f64>,
    pub plane: Option<Plane>,
    /// The node of the board's ground: 0 except with [`Plane::Deck`].
    pub ground: String,
    /// Stray capacitances from nodes of the board to the plane.
    pub strays: Vec<(String, f64)>,
    pub ports: Vec<Port>,
    pub pass: Vec<Pass>,
    /// Those with `touch`: only `touch-current` reads them, and it reads no others.
    pub touch: Vec<Limit>,
    pub tests: Vec<Test>,
    pub variants: Vec<Variant>,
    pub conditions: Vec<Condition>,
    /// `[filter.PORT]`, for `--filter`.
    pub filters: Vec<Wish>,
    /// The presets by name and standard.
    pub presets: Vec<(&'static str, &'static str)>,
    /// What they ask for and no test does.
    pub left_out: Vec<LeftOut>,
    /// Measurements beside the simulation; they change no run.
    pub measured: Vec<Measured>,
    /// `[fit]`: values to be found from a measurement.
    pub fit: Vec<Unknown>,
    /// The tables of `tol` for `--boards`; they change no other run.
    pub tolerances: Table,
    /// The values of a board that are not those of the deck.
    pub base: Vec<(String, f64)>,
}

const KEYS: [&str; 20] = [
    "deck",
    "preset",
    "leave_out",
    "settle",
    "max_step",
    "max_steps",
    "time_limit",
    "board",
    "port",
    "pass",
    "test",
    "variant",
    "condition",
    "filter",
    "measured",
    "fit",
    "tolerance",
    "group",
    "dist",
    "yield",
];
const TEST_KEYS: [&str; 10] = [
    "type", "ports", "levels", "level", "needed", "find", "polarity", "phases", "pass", "tail",
];

/// A text, or a problem.
pub fn text(e: &Entry, what: &str, p: &mut Problems) -> Option<String> {
    match &e.value.data {
        Data::Text(s) if !s.trim().is_empty() => Some(s.trim().into()),
        _ => {
            p.at(e.line, format!("{what}: need a text in quotes"));
            None
        }
    }
}

/// A list of texts; one text is a list of one.
pub fn texts(e: &Entry, what: &str, p: &mut Problems) -> Vec<String> {
    let one = |d: &Data| match d {
        Data::Text(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
        _ => None,
    };
    let v = match &e.value.data {
        Data::List(l) => l.iter().map(|n| one(&n.data)).collect(),
        d => one(d).map(|s| vec![s]),
    };
    v.unwrap_or_else(|| {
        p.at(
            e.line,
            format!("{what}: need a list of texts such as [\"a\", \"b\"]"),
        );
        Vec::new()
    })
}

/// [`texts`] that choose something: an empty list would choose nothing, and that without a word.
fn chosen(e: &Entry, what: &str, p: &mut Problems) -> Vec<String> {
    if matches!(&e.value.data, Data::List(l) if l.is_empty()) {
        p.at(
            e.line,
            format!("{what}: the list is empty; name at least one, or leave the key out for all"),
        );
    }
    texts(e, what, p)
}

/// A list of numbers; one number is a list of one.
pub fn numbers(e: &Entry, what: &str, p: &mut Problems) -> Vec<f64> {
    let v: Option<Vec<f64>> = match &e.value.data {
        Data::List(l) => l.iter().map(number).collect(),
        _ => number(&e.value).map(|v| vec![v]),
    };
    v.filter(|v| !v.is_empty()).unwrap_or_else(|| {
        p.at(
            e.line,
            format!("{what}: need numbers such as [500, \"1k\"]"),
        );
        Vec::new()
    })
}

/// A number above 0 (`zero`: or 0).
pub fn positive(e: &Entry, what: &str, zero: bool, p: &mut Problems) -> Option<f64> {
    let v = need_number(e, what, p)?;
    if v < 0.0 || (v == 0.0 && !zero) {
        p.at(e.line, format!("{what}: must be above 0"));
        return None;
    }
    Some(v)
}

impl Plan {
    #[cfg(not(target_family = "wasm"))]
    pub fn parse(text: &str, name: &str, dir: &Path) -> Result<Plan, Problems> {
        Plan::from_table(crate::study_file::from_toml(text, name)?, name, dir)
    }

    pub fn from_table(t: Table, name: &str, dir: &Path) -> Result<Plan, Problems> {
        let mut p = Problems::new(name);
        let mut f = Plan {
            name: name.into(),
            dir: dir.into(),
            deck: String::new(),
            settle: None,
            max_step: None,
            max_steps: None,
            time_limit: None,
            plane: None,
            ground: "0".into(),
            strays: Vec::new(),
            ports: Vec::new(),
            pass: Vec::new(),
            touch: Vec::new(),
            tests: Vec::new(),
            variants: Vec::new(),
            conditions: Vec::new(),
            filters: Vec::new(),
            presets: Vec::new(),
            left_out: Vec::new(),
            measured: Vec::new(),
            fit: Vec::new(),
            tolerances: Table::default(),
            base: Vec::new(),
        };
        let (mut presets, mut leave_out) = (Vec::new(), Vec::new());
        if t.get("deck").is_none() {
            p.at(0, "`deck = \"NAME.cir\"` is missing");
        }
        for e in &t.0 {
            match e.key.as_str() {
                "deck" => f.deck = text(e, "deck", &mut p).unwrap_or_default(),
                "settle" => f.settle = positive(e, "settle", false, &mut p),
                "max_step" => f.max_step = positive(e, "max_step", false, &mut p),
                "max_steps" => f.max_steps = whole(e, 1, &mut p),
                "time_limit" => f.time_limit = positive(e, "time_limit", false, &mut p),
                "board" => board(e, &mut f, &mut p),
                "port" => f.ports = ports(e, &mut p),
                "pass" => (f.pass, f.touch) = passes(e, &mut p),
                "test" => f.tests = test_list(e, &mut p),
                "variant" => f.variants = variants(e, dir, &mut p),
                "condition" => f.conditions = conditions(e, &mut p),
                "filter" => f.filters = filters(e, &mut p),
                "measured" => f.measured = measured::from_plan(e, dir, &mut p),
                "fit" => f.fit = fit::from_plan(e, &mut p),
                "preset" => {
                    for n in texts(e, "preset", &mut p) {
                        match preset::known(&n) {
                            Ok(x) => presets.push(x),
                            Err(m) => p.at(e.line, format!("preset {m}")),
                        }
                    }
                }
                "leave_out" => {
                    leave_out = texts(e, "leave_out", &mut p);
                    for n in &leave_out {
                        if let Err(m) = tests::known(n) {
                            p.at(e.line, format!("leave_out: {m}"));
                        }
                    }
                }
                "tolerance" | "group" | "dist" | "yield" => f.tolerances.0.push(e.clone()),
                k => p.at(e.line, unknown(k, KEYS)),
            }
        }
        if !f.tolerances.0.is_empty() {
            crate::tol::Config::tables(&f.tolerances, &mut p);
        }
        for x in &mut f.ports {
            let zero = same(&x.ret, "0");
            if x.ret.is_empty() {
                x.ret.clone_from(&f.ground);
            } else if x.ret == "plane" || (zero && f.plane == Some(Plane::Deck)) {
                x.ret = REF.into();
            }
            if x.wires.iter().any(|w| same(w, &x.ret)) {
                p.at(
                    x.line,
                    format!("[port.{}] wires: a node is given twice", x.name),
                );
            }
        }
        if presets.is_empty() && !leave_out.is_empty() {
            p.at(0, "leave_out: there is no preset it takes something out of");
        }
        // fields and the coupling plane act on the board: a plan of these alone needs no port
        if f.ports.is_empty() && !f.tests.is_empty() && presets.is_empty() {
            let own = |t: &Test| match t.kind.as_str() {
                "magnetic-field" | "impulse-field" | "esd-plane" => true,
                "radiated-emission" => t
                    .keys
                    .0
                    .iter()
                    .any(|e| e.key == "loops" || e.key == "curves"),
                _ => false,
            };
            if f.tests.iter().all(|t| own(t) && t.ports.is_none()) {
                f.ports.push(Port::board());
            }
        }
        let mut added = Vec::new();
        for x in &presets {
            let (tests, left) = preset::expand(x, &f, &leave_out);
            added.extend(tests);
            f.left_out.extend(left);
            f.presets.push((x.name, x.standard));
        }
        f.tests.extend(added);
        f.check(&mut p);
        p.check()?;
        Ok(f)
    }

    /// What one table says of another.
    fn check(&self, p: &mut Problems) {
        if self.ports.is_empty() {
            p.at(
                0,
                "there is no [port.NAME]; only a plan whose tests all act on the board itself \
                 (magnetic-field, impulse-field, esd-plane, radiated-emission with loops or curves) needs none",
            );
        }
        for w in &self.filters {
            if !self.ports.iter().any(|x| x.name == w.port) {
                let m = format!("[filter.{}]: there is no port with this name", w.port);
                p.at(0, m);
            }
        }
        if self.tests.is_empty() && self.presets.is_empty() {
            p.at(0, "there is no [test.NAME]");
        }
        for c in &self.conditions {
            if matches!(c.span, Span::Range(..)) {
                p.at(
                    c.line,
                    format!("[condition] {}: need a list of values", c.target),
                );
            }
        }
        for t in &self.tests {
            for n in t.ports.iter().flatten() {
                if !self.ports.iter().any(|x| x.name == *n) {
                    let all = self.ports.iter().map(|x| x.name.as_str());
                    p.at(
                        t.line,
                        format!(
                            "[test.{}] ports: {}",
                            t.name,
                            unknown(n, all).replace("key", "port")
                        ),
                    );
                }
            }
            // a line with touch is no criterion of another test, and the other way round
            let names: Vec<&str> = match t.kind.as_str() {
                "touch-current" => self.touch.iter().map(|x| x.name.as_str()).collect(),
                _ => self.pass.iter().map(|x| x.name.as_str()).collect(),
            };
            for n in t.pass.iter().flatten() {
                if !names.contains(&n.as_str()) {
                    let all = names.iter().copied();
                    p.at(
                        t.line,
                        format!(
                            "[test.{}] pass: {}",
                            t.name,
                            unknown(n, all).replace("key", "criterion")
                        ),
                    );
                }
            }
            let needs =
                tests::find(&t.kind).is_some_and(|k| k.info().group == tests::Group::Immunity);
            if needs && self.pass.is_empty() {
                p.at(
                    t.line,
                    format!(
                        "[test.{}]: nothing says what must not happen to the board; add a \
                         [pass.NAME] with a signal and a limit",
                        t.name
                    ),
                );
            }
        }
    }

    pub fn deck_path(&self) -> PathBuf {
        self.dir.join(&self.deck)
    }

    /// Every combination of the conditions; one empty one without any.
    pub fn combinations(&self) -> Vec<Vec<(String, f64)>> {
        let mut out = vec![Vec::new()];
        for c in &self.conditions {
            if let Span::List(v) = &c.span {
                let with = |o: &Vec<(String, f64)>, x: f64| {
                    let mut o = o.clone();
                    o.push((c.target.clone(), x));
                    o
                };
                out = (out.iter())
                    .flat_map(|o| v.iter().map(move |x| with(o, *x)))
                    .collect();
            }
        }
        out
    }

    /// The criteria of a test.
    pub fn pass_of(&self, t: &Test) -> Vec<Pass> {
        (self.pass.iter())
            .filter(|x| t.pass.as_ref().is_none_or(|l| l.contains(&x.name)))
            .cloned()
            .collect()
    }
}

fn board(e: &Entry, f: &mut Plan, p: &mut Problems) {
    let Some(t) = fields("[board]", &e.value, &["plane", "ground", "strays"], p) else {
        p.at(e.line, "board: need a table [board]");
        return;
    };
    f.plane = plane(t, p);
    if let Some(x) = t.0.iter().find(|x| x.key == "ground") {
        f.ground = text(x, "[board] ground", p).unwrap_or_default();
        if same(&f.ground, "0") {
            p.at(
                x.line,
                "[board] ground: node 0 is the ground of the board when this key is not there; it \
                 names another node when node 0 of the deck is the ground plane",
            );
        }
        if t.get("plane").is_some() {
            p.at(
                x.line,
                "[board] ground: node 0 of the deck is the ground plane then, and what ties the board \
                 to it is in the deck: take plane out",
            );
        }
        f.plane = Some(Plane::Deck);
    }
    if let Some(s) = t.0.iter().find(|x| x.key == "strays") {
        for x in named(s, p) {
            let c = positive(x, &format!("[board] strays {}", x.key), false, p);
            f.strays.extend(c.map(|c| (x.key.trim().to_string(), c)));
        }
    }
}

fn plane(t: &Table, p: &mut Problems) -> Option<Plane> {
    let forms = "[board] plane: need \"direct\" (board ground is the test ground plane) or \
                 { C = \"20p\" } (the capacitance between them)";
    let x = t.0.iter().find(|x| x.key == "plane")?;
    match &x.value.data {
        Data::Text(s) if s.trim() == "direct" => Some(Plane::Direct),
        Data::Table(_) => {
            let t = fields("[board] plane", &x.value, &["C"], p)?;
            let c = t.0.iter().find(|x| x.key == "C");
            if c.is_none() {
                p.at(x.line, forms);
            }
            positive(c?, "[board] plane C", false, p).map(Plane::C)
        }
        _ => {
            p.at(x.line, forms);
            None
        }
    }
}

/// The tables `[KIND.NAME]`.
pub fn tables<'a>(e: &'a Entry, p: &mut Problems) -> Vec<(&'a Entry, &'a Table)> {
    let mut v = Vec::new();
    for x in named(e, p) {
        match &x.value.data {
            Data::Table(t) if !x.key.contains(['/', '\t']) => v.push((x, t)),
            Data::Table(_) => p.at(x.line, format!("[{}.{}]: no / in a name", e.key, x.key)),
            _ => p.at(x.line, format!("{}: need a table [{0}.{}]", e.key, x.key)),
        }
    }
    v
}

fn ports(e: &Entry, p: &mut Problems) -> Vec<Port> {
    let mut out = Vec::new();
    for (x, t) in tables(e, p) {
        let what = |k: &str| format!("[port.{}] {k}", x.key);
        let mut o = Port {
            name: x.key.clone(),
            wires: Vec::new(),
            // filled in when the whole plan is read
            ret: String::new(),
            outside: None,
            kind: "supply".into(),
            mains: None,
            keys: Table::default(),
            line: x.line,
        };
        for f in &t.0 {
            let w = what(&f.key);
            match f.key.as_str() {
                "wires" => o.wires = texts(f, &w, p),
                "return" => o.ret = text(f, &w, p).unwrap_or_default(),
                "outside" => {
                    let none = matches!(&f.value.data, Data::List(l) if l.is_empty());
                    o.outside = Some(if none { Vec::new() } else { texts(f, &w, p) });
                }
                "mains" => o.mains = positive(f, &w, false, p),
                "kind" => {
                    let k = text(f, &w, p).unwrap_or_default();
                    match k.as_str() {
                        "supply" | "signal" | "telecom" => o.kind = k,
                        _ => p.at(f.line, format!("{w}: need supply, signal or telecom")),
                    }
                }
                "cable" | "cdn" | "line" => o.keys.0.push(f.clone()),
                k => p.at(
                    f.line,
                    format!(
                        "[port.{}]: {}",
                        x.key,
                        unknown(
                            k,
                            [
                                "wires", "return", "outside", "kind", "mains", "cable", "cdn",
                                "line",
                            ]
                        )
                    ),
                ),
            }
        }
        if t.get("wires").is_none() {
            p.at(
                x.line,
                format!("{}: name the nodes, as [\"vin\"]", what("wires")),
            );
        }
        let mut seen: Vec<String> = o.wires.iter().map(|w| w.to_lowercase()).collect();
        seen.sort();
        if seen.windows(2).any(|w| w[0] == w[1]) {
            p.at(x.line, format!("{}: a node is given twice", what("wires")));
        }
        out.push(o);
    }
    out
}

fn passes(e: &Entry, p: &mut Problems) -> (Vec<Pass>, Vec<Limit>) {
    const KEYS: [&str; 9] = [
        "signal",
        "min",
        "max",
        "outside_for",
        "after",
        "shift",
        "peak",
        "energy",
        "sample",
    ];
    let (mut out, mut touch) = (Vec::new(), Vec::new());
    for (x, t) in tables(e, p) {
        if t.get("touch").is_some() {
            touch.extend(Limit::new(x, t, p));
            continue;
        }
        let name = format!("[pass.{}]", x.key);
        let before = p.list.len();
        fields(&name, &x.value, &KEYS, p);
        let signal = match t.0.iter().find(|f| f.key == "signal") {
            Some(f) => text(f, &format!("{name} signal"), p).and_then(|s| {
                let r = Signal::parse(&s);
                if let Err(m) = &r {
                    p.at(f.line, format!("{name} signal {s}: {m}"));
                }
                r.ok()
            }),
            None => {
                p.at(x.line, format!("{name}: signal = \"V(out)\" is missing"));
                None
            }
        };
        let sampled = t.0.iter().find(|f| f.key == "sample");
        let sample = sampled.and_then(|f| Sample::new(f, &name, p));
        let mut num = |k: &str| {
            let f = t.0.iter().find(|f| f.key == k)?;
            let what = format!("{name} {k}");
            match k {
                "min" | "max" => need_number(f, &what, p),
                "shift" => Sample::limit(f, &what, sample, p),
                "outside_for" | "after" => positive(f, &what, true, p),
                _ => positive(f, &what, false, p),
            }
        };
        let v = KEYS.map(|k| {
            if matches!(k, "signal" | "sample") {
                None
            } else {
                num(k)
            }
        });
        let [_, min, max, outside_for, after, shift, peak, energy, _] = v;
        let limits = Criterion {
            min,
            max,
            outside_for: outside_for.unwrap_or(0.0),
            after,
            shift,
            peak,
            energy,
        };
        let only = Criterion {
            shift,
            ..Criterion::default()
        };
        if sampled.is_some() && (shift.is_none() || limits != only) {
            p.at(
                x.line,
                format!("{name}: sample goes with shift alone; the other limits need a table of their own"),
            );
        }
        if p.list.len() > before {
            continue;
        }
        match (signal, limits.check()) {
            (_, Err(m)) => p.at(x.line, format!("{name}: {m}")),
            (Some(signal), Ok(())) => out.push(Pass {
                name: x.key.clone(),
                signal,
                limits,
                sample,
            }),
            (None, Ok(())) => {}
        }
    }
    (out, touch)
}

fn test_list(e: &Entry, p: &mut Problems) -> Vec<Test> {
    let mut out = Vec::new();
    for (x, t) in tables(e, p) {
        let what = |k: &str| format!("[test.{}] {k}", x.key);
        let kind = match t.0.iter().find(|f| f.key == "type") {
            Some(f) => text(f, &what("type"), p).unwrap_or_default(),
            // the name of the table does when it is one
            None => x.key.clone(),
        };
        if let Err(m) = tests::known(&kind) {
            p.at(x.line, format!("[test.{}] type: {m}", x.key));
            continue;
        }
        let own: &[&str] = tests::find(&kind).map_or(&[], |k| k.info().keys);
        // the keys of a test that is not there yet are not known
        if tests::find(&kind).is_some() {
            let all: Vec<&str> = TEST_KEYS.into_iter().chain(own.iter().copied()).collect();
            fields(&format!("[test.{}]", x.key), &x.value, &all, p);
        }
        let mut o = Test {
            name: x.key.clone(),
            kind,
            ports: None,
            levels: Vec::new(),
            level: None,
            needed: None,
            search: false,
            each: false,
            signs: None,
            phases: None,
            pass: None,
            tail: None,
            keys: Table::default(),
            asked: None,
            line: x.line,
        };
        for f in &t.0 {
            let w = what(&f.key);
            match f.key.as_str() {
                "ports" => {
                    o.ports = Some(chosen(f, &w, p)).filter(|v| *v != ["*"]);
                }
                "levels" => {
                    o.levels = numbers(f, &w, p);
                    if o.levels.iter().any(|v| *v <= 0.0) {
                        p.at(f.line, format!("{w}: a level is above 0; see polarity"));
                    }
                    o.levels.sort_by(f64::total_cmp);
                    o.levels.dedup();
                }
                "level" => o.level = whole(f, 1, p),
                "needed" => o.needed = positive(f, &w, false, p),
                "tail" => o.tail = positive(f, &w, true, p),
                "find" => match text(f, &w, p).as_deref() {
                    Some("lowest") => o.search = true,
                    Some("each") => (o.search, o.each) = (true, true),
                    Some(_) => p.at(f.line, format!("{w}: need \"lowest\" or \"each\"")),
                    None => {}
                },
                "polarity" => {
                    o.signs = match text(f, &w, p).as_deref() {
                        Some("+") => Some(vec![1.0]),
                        Some("-") => Some(vec![-1.0]),
                        Some("both") => Some(vec![1.0, -1.0]),
                        _ => {
                            p.at(f.line, format!("{w}: need \"+\", \"-\" or \"both\""));
                            None
                        }
                    }
                }
                "phases" => o.phases = Some(numbers(f, &w, p)),
                "pass" => o.pass = Some(chosen(f, &w, p)),
                "type" => {}
                _ => o.keys.0.push(f.clone()),
            }
        }
        if o.level.is_some() && !o.levels.is_empty() {
            p.at(x.line, format!("{}: give level or levels", what("level")));
        }
        // the needed level is always run: a margin without it would be a guess
        if let Some(n) = o.needed
            && !o.levels.is_empty()
            && !o.levels.contains(&n)
        {
            o.levels.push(n);
            o.levels.sort_by(f64::total_cmp);
        }
        out.push(o);
    }
    out
}

fn variants(e: &Entry, dir: &Path, p: &mut Problems) -> Vec<Variant> {
    let mut out = Vec::new();
    for (x, t) in tables(e, p) {
        let mut o = Variant {
            name: x.key.clone(),
            ..Variant::default()
        };
        for f in &t.0 {
            let w = format!("[variant.{}] {}", x.key, f.key);
            match (f.key.as_str(), &f.value.data) {
                ("add", _) => o.add = texts(f, &w, p),
                ("remove", _) => o.remove = texts(f, &w, p),
                (part, Data::Int(_) | Data::Num(_)) => {
                    if let Some(v) = need_number(f, &w, p) {
                        o.values.push((part.into(), v));
                    }
                }
                (part, Data::Text(s)) => match number_text(s) {
                    Some(v) => o.values.push((part.into(), v)),
                    None => o.models.push((part.into(), s.trim().into())),
                },
                (part, Data::Table(_)) => {
                    let t = fields(&w, &f.value, &["model", "file"], p);
                    let get = |k: &str| t.and_then(|t| t.0.iter().find(|x| x.key == k));
                    let Some(m) = get("model").and_then(|m| text(m, &w, p)) else {
                        p.at(f.line, format!("{w}: need {{ model = \"NAME\" }}"));
                        continue;
                    };
                    o.models.push((part.into(), m));
                    if let Some(n) = get("file").and_then(|m| text(m, &w, p)) {
                        let there = fs_front::library::resolve_ci(dir, &n);
                        o.files
                            .push(there.map_or(n.into(), |p| std::path::absolute(&p).unwrap_or(p)));
                    }
                }
                _ => p.at(
                    f.line,
                    format!("{w}: need a value as \"10u\", or a model name"),
                ),
            }
        }
        if t.0.is_empty() {
            p.at(x.line, format!("[variant.{}]: it changes nothing", x.key));
        }
        out.push(o);
    }
    out
}

fn filters(e: &Entry, p: &mut Problems) -> Vec<Wish> {
    let mut out = Vec::new();
    for (x, t) in tables(e, p) {
        let mut o = Wish::new(&x.key);
        for f in &t.0 {
            let w = format!("[filter.{}] {}", x.key, f.key);
            match f.key.as_str() {
                "margin" => o.margin = positive(f, &w, true, p).unwrap_or(o.margin),
                "vin_min" => o.vin_min = positive(f, &w, false, p),
                "l_max" => o.most.l_max = positive(f, &w, false, p).unwrap_or(o.most.l_max),
                "x_max" => o.most.x_max = positive(f, &w, false, p).unwrap_or(o.most.x_max),
                "y" => {
                    let t = fields(&w, &f.value, &["max", "to"], p);
                    let get = |k: &str| t.and_then(|t| t.0.iter().find(|x| x.key == k));
                    let max = get("max").and_then(|m| positive(m, &w, false, p));
                    let to = get("to").and_then(|m| text(m, &w, p));
                    match max.zip(to) {
                        Some(y) => (o.most.y, o.y_to) = y,
                        None => p.at(
                            f.line,
                            format!("{w}: need {{ max = \"2.2n\", to = \"plane\" }}"),
                        ),
                    }
                }
                k => {
                    let why = unknown(k, ["margin", "y", "vin_min", "l_max", "x_max"]);
                    p.at(f.line, format!("[filter.{}]: {why}", x.key));
                }
            }
        }
        out.push(o);
    }
    out
}

#[cfg(all(test, not(target_family = "wasm")))]
mod test {
    use super::*;

    fn parse(s: &str) -> Result<Plan, String> {
        Plan::parse(s, "p.toml", Path::new("d")).map_err(|e| e.to_string())
    }

    const GOOD: &str = r#"deck = "b.cir"
[board]
plane = { C = "20p" }
[port.dcin]
wires = ["vin"]
outside = ["V1"]
[pass.reset]
signal = "V(nrst)"
min = 2.4
outside_for = "100n"
[test.burst]
ports = "*"
levels = [500, "1k"]
needed = 2000
find = "lowest"
polarity = "both"
[variant.tvs]
add = ["D9 vin 0 SMBJ24A"]
C4 = "10u"
D1 = "BAT54"
[condition]
temp = [-40, 85]
"#;

    #[test]
    fn a_plan() {
        let p = parse(GOOD).unwrap();
        assert_eq!(p.plane, Some(Plane::C(20e-12)));
        assert_eq!(p.tests[0].levels, [500.0, 1000.0, 2000.0]);
        assert!(p.tests[0].search && p.tests[0].ports.is_none());
        assert_eq!(p.pass[0].limits.outside_for, 100e-9);
        let v = &p.variants[0];
        assert_eq!(v.values, [("C4".to_string(), 10e-6)]);
        assert_eq!(v.models, [("D1".to_string(), "BAT54".to_string())]);
        assert_eq!(p.combinations().len(), 2);
    }

    #[test]
    fn a_preset() {
        let with = |s: &str| parse(&GOOD.replacen("deck = ", &format!("{s}\ndeck = "), 1)).unwrap();
        let line = |p: &Plan, has: &str| {
            let l = p.left_out.iter().find(|l| l.text().contains(has));
            l.unwrap_or_else(|| panic!("{has}: {:#?}", p.left_out))
                .clone()
        };
        // one DC supply port with a burst up to 2 kV of its own
        let p = with("preset = \"61000-6-1\"");
        let names: Vec<&str> = p.tests.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["burst", "61000-6-1 conducted-rf-dc"]);
        assert_eq!(p.tests[1].levels, [0.75, 1.5, 3.0]);
        assert!(p.tests[1].asked.as_ref().unwrap().contains("criterion A"));
        assert!(!line(&p, "AC supply: the plan has no such port").counts);
        assert!(line(&p, "enclosure: esd 4 kV contact, 8 kV air, criterion B").counts);
        assert!(line(&p, "DC supply: surge").counts);
        assert!(!p.left_out.iter().any(|l| l.kind == "burst"));
        // the plan's own test is too weak for industry only
        let weak = GOOD.replace("needed = 2000", "needed = 1000").replace(
            "deck = ",
            "preset = [\"IEC 61000-6-1\", \"61326-1\"]\ndeck = ",
        );
        let p = parse(&weak).unwrap();
        let l = line(&p, "burst 2 kV");
        assert!(l.counts && l.preset == "61326-1", "{l:?}");
        assert!(
            l.reason
                .contains("needs 1000 V only at port dcin, the preset 2000 V"),
            "{l:?}"
        );
        assert_eq!(p.left_out.iter().filter(|l| l.kind == "burst").count(), 1);
        // the user's word
        let p = with("preset = \"61000-6-1\"\nleave_out = [\"surge\", \"conducted-rf\"]");
        assert!(p.tests.len() == 1 && !line(&p, "DC supply: surge").counts);
        // without a test of its own the preset gives the burst
        let at = GOOD.find("[test.burst]").unwrap();
        let bare = format!("preset = \"cispr35\"\n{}", &GOOD[..at]);
        let p = parse(&bare).unwrap();
        let t = p.tests.iter().find(|t| t.kind == "burst").unwrap();
        assert_eq!(
            (t.name.as_str(), t.needed),
            ("cispr35 burst-dc", Some(500.0))
        );
        // three standards have 5 kHz only: the preset runs it, and a burst of 100 kHz, the default of the
        // plan's own test, is not theirs
        for name in ["cispr35", "cispr14-2", "301489-1"] {
            let p = parse(&bare.replace("cispr35", name)).unwrap();
            let t = p.tests.iter().find(|t| t.kind == "burst").unwrap();
            assert_eq!(crate::emc::tests::burst::rate(t).ok(), Some(5e3), "{name}");
            let l = line(
                &with(&format!("preset = \"{name}\"")),
                "burst 0.5 kV, 5 kHz",
            );
            assert!(
                l.counts
                    && l.reason
                        .contains("[test.burst] has 100 kHz only at port dcin, the preset 5 kHz"),
                "{l:?}"
            );
            // one with 5 kHz is, also beside one with 100 kHz and a higher level
            let own = "[test.five]\ntype = \"burst\"\nrate = \"5k\"\nlevels = [500]\n[test.burst]";
            let p = with(&format!("preset = \"{name}\"")).left_out.len();
            let both = GOOD.replacen("deck = ", &format!("preset = \"{name}\"\ndeck = "), 1);
            let both = parse(&both.replace("[test.burst]", own)).unwrap();
            assert!(!both.left_out.iter().any(|l| l.kind == "burst"), "{name}");
            assert_eq!(both.left_out.len() + 1, p);
        }
        let p = parse(&bare.replace("cispr35", "61000-6-1")).unwrap();
        let t = p.tests.iter().find(|t| t.kind == "burst").unwrap();
        assert_eq!(crate::emc::tests::burst::rate(t).ok(), Some(100e3));
    }

    /// A test of the plan that looks at less than the row of the preset does not stand for it.
    #[test]
    fn a_test_narrower_than_the_preset() {
        let at = GOOD.find("[test.burst]").unwrap();
        // the row of this kind that is left out and counts, with its reason
        let left = |mains: &str, test: &str| {
            let plan = GOOD[..at].replace(
                "outside = [\"V1\"]",
                &format!("outside = [\"V1\"]\n{mains}"),
            );
            let p = parse(&format!(
                "preset = \"61000-6-1\"\n{plan}[test.t]\ntype = {test}\n"
            ))
            .unwrap();
            let l = p
                .left_out
                .iter()
                .find(|l| l.counts && l.kind == p.tests[0].kind);
            l.map(|l| l.reason.clone())
        };
        let burst = "\"burst\"\nlevels = [500]";
        let rf = "\"conducted-rf\"\nlevels = [3]";
        let field = "\"magnetic-field\"\nlevels = [3]\nloops = [{ part = \"R1\", area = \"1m\" }]";
        for (test, more, want) in [
            (
                burst,
                "polarity = \"+\"",
                "has one polarity only at port dcin, the preset both",
            ),
            (
                burst,
                "pulses = 10",
                "has 10 pulses only at port dcin, the preset 75",
            ),
            (
                rf,
                "freq = [\"27meg\"]",
                "has 27 MHz only at port dcin, the preset 150 kHz to 80 MHz in 1 %",
            ),
            (
                rf,
                "freq = { from = \"1meg\" }",
                "has 1 MHz to 80 MHz in steps up to 1 % only",
            ),
            (
                rf,
                "freq = { to = \"30meg\" }",
                "has 150 kHz to 30 MHz in steps up to 1 % only",
            ),
            (
                rf,
                "freq = [\"150k\", \"80meg\"]",
                "in steps up to 53233.33 % only",
            ),
            (
                rf,
                "modulation = \"none\"",
                "has no modulation only at port dcin, the preset 80 % AM",
            ),
            (
                field,
                "freq = 50",
                "has 50 Hz only at port dcin, the preset 50 Hz and 60 Hz",
            ),
        ] {
            let got = left("", &format!("{test}\n{more}")).unwrap_or_else(|| panic!("{more}"));
            assert!(got.contains(want), "{more}: {got}");
        }
        // all of it, or more
        for (mains, test, more) in [
            ("", burst, ""),
            ("", burst, "polarity = \"both\"\npulses = 75\nrate = \"5k\""),
            ("", rf, ""),
            (
                "",
                rf,
                "freq = { from = \"100k\", to = \"100meg\", step = \"0.5%\" }\nmodulation = \"am\"",
            ),
            ("", field, ""),
            ("", field, "freq = [50, 60, 400]"),
            ("mains = 50", field, "freq = 50"),
        ] {
            assert_eq!(left(mains, &format!("{test}\n{more}")), None, "{more}");
        }
    }

    #[test]
    fn what_is_wrong_is_said() {
        for (from, to, want) in [
            ("[test.burst]", "[test.brust]", "did you mean burst"),
            ("ports = \"*\"", "ports = [\"usb\"]", "unknown port usb"),
            ("levels = ", "lvels = ", "did you mean levels"),
            ("min = 2.4", "mean = 2.4", "p.toml:9: [pass.reset]"),
            ("min = 2.4", "", "no limit: give min"),
            ("V(nrst)", "nrst", "not a voltage"),
            ("[500,", "[-500,", "see polarity"),
            ("\"both\"", "\"x\"", "polarity: need"),
            (
                "[test.burst]",
                "[test.a]\ntype=\"4-34\"\n[test.burst]",
                "not supported",
            ),
            (
                "deck = ",
                "preset = \"61000-6-4\"\ndeck = ",
                "not in fastspice yet",
            ),
            (
                "deck = ",
                "leave_out = [\"dips\"]\ndeck = ",
                "there is no preset",
            ),
            ("{ C = \"20p\" }", "5", "\"direct\""),
        ] {
            assert!(GOOD.contains(from), "{from}");
            let e = parse(&GOOD.replacen(from, to, 1)).expect_err(to);
            assert!(e.contains(want), "{to}: {e}");
        }
    }
}

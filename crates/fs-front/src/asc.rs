//! LTspice schematics (`.asc`): the netlist LTspice's own netlister writes for a sheet
//! The rules were found by comparing sheets with the netlists LTspice wrote for
//! them; this module only turns text into text, its caller finds the files ([`Shelf`]).
//!
//! What decides a node's name, a part's line and their order:
//! - Points are joined by wires, by a pin or a label anywhere on a wire, and by lying on the
//!   same spot. Two wires that cross without an end on the crossing are not joined.
//! - A label names its net; `0` wins over any other, else the label furthest down (then furthest
//!   right), and the net's other labels are renamed on the whole sheet.
//! - The nets without a label are numbered `N001`... in the order of their first wire, the wires
//!   sorted by the row, then the column of their lower right end. A net of pins without a wire is
//!   `P001`...; a pin alone is `NC_01`..., and a number missing in the pin order of an X part
//!   `MP_02`, counted together.
//! - Parts are written in the order of the file, texts after them, libraries last.
//! - A symbol without a prefix stands for a sheet of its own (a block), written once as a
//!   `.subckt` whose pins are the labels with the names of the symbol's pins.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;

use crate::Severity;

pub mod basic;

/// A file as the netlister sees it: its path and its text.
pub struct Page {
    pub path: String,
    pub text: String,
}

/// Where symbols and the sheets of blocks come from.
pub trait Shelf {
    /// The symbol `name` (folders separated by `/`) for the sheet `from`.
    fn symbol(&mut self, name: &str, from: &str) -> Option<Page>;
    /// The sheet of the block whose symbol was found at `symbol`, used on the sheet `from`.
    fn sheet(&mut self, name: &str, symbol: &str, from: &str) -> Option<Page>;
    /// The folders searched, for the message about a missing symbol.
    fn searched(&self) -> String;
}

pub struct Message {
    pub severity: Severity,
    pub key: &'static str,
    /// Line of the main sheet.
    pub line: u32,
    pub text: String,
}

/// The netlist of a sheet.
#[derive(Default)]
pub struct Netlist {
    /// One card or comment per line, `\n` line ends, the title first.
    pub text: String,
    /// For each line of `text` the line of the sheet it was made from (1-based).
    pub lines: Vec<u32>,
    pub messages: Vec<Message>,
}

impl Netlist {
    pub fn failed(&self) -> bool {
        (self.messages.iter()).any(|m| m.severity >= Severity::Unsupported)
    }

    fn put(&mut self, line: u32, text: &str) {
        self.text.push_str(text);
        self.text.push('\n');
        self.lines.push(line);
    }
}

/// `text` is an LTspice schematic, not a netlist: `Version N` and then `SHEET`.
pub fn is_sheet(text: &str) -> bool {
    let mut l = text.lines().map(str::trim).filter(|l| !l.is_empty());
    let version = l.next().and_then(|l| l.strip_prefix("Version "));
    version.is_some_and(|v| v.trim().starts_with(|c: char| c.is_ascii_digit()))
        && l.next().is_some_and(|l| l.starts_with("SHEET "))
}

type Pt = (i64, i64);

struct Part {
    line: u32,
    symbol: String,
    at: Pt,
    turn: String,
    attrs: Vec<(String, String)>,
}

#[derive(Default)]
struct Sheet {
    wires: Vec<(Pt, Pt)>,
    /// (place, name, line)
    labels: Vec<(Pt, String, u32)>,
    parts: Vec<Part>,
    /// (`!...` or `;...`, line)
    texts: Vec<(String, u32)>,
    /// (the end away from the bus, line)
    taps: Vec<(Pt, u32)>,
}

#[derive(Default)]
struct Symbol {
    /// (place, name, number in the SPICE order)
    pins: Vec<(Pt, String, u32)>,
    attrs: Vec<(String, String)>,
    path: String,
}

/// Attributes that end up in the netlist or decide how it is written.
const USED: [&str; 9] = [
    "InstName",
    "Prefix",
    "Value",
    "Value2",
    "SpiceModel",
    "SpiceLine",
    "SpiceLine2",
    "ModelFile",
    "Def_Sub",
];
/// Attributes LTspice does not write into a netlist.
const UNUSED: [&str; 6] = ["Description", "Type", "User1", "User2", "User3", "User4"];
/// Drawing only.
const DRAWN: [&str; 7] = [
    "WINDOW",
    "LINE",
    "RECTANGLE",
    "CIRCLE",
    "ARC",
    "DATAFLAG",
    "IOPIN",
];

/// Directives LTspice keeps from the sheet of a block, and those it drops.
const IN_BLOCK: [&str; 14] = [
    ".param",
    ".params",
    ".model",
    ".func",
    ".lib",
    ".inc",
    ".include",
    ".ic",
    ".nodeset",
    ".global",
    ".subckt",
    ".ends",
    ".machine",
    ".endmachine",
];
const NOT_IN_BLOCK: [&str; 18] = [
    ".tran",
    ".ac",
    ".dc",
    ".op",
    ".noise",
    ".tf",
    ".net",
    ".four",
    ".step",
    ".temp",
    ".meas",
    ".measure",
    ".options",
    ".option",
    ".save",
    ".wave",
    ".loadbias",
    ".ferret",
];

fn attr<'a>(a: &'a [(String, String)], key: &str) -> Option<&'a str> {
    (a.iter().rev())
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v.as_str())
}

/// The first `n` words of `s` and the rest, whose own spaces stay.
fn words(s: &str, n: usize) -> Option<(Vec<&str>, &str)> {
    let mut rest = s;
    let mut v = Vec::with_capacity(n);
    for _ in 0..n {
        rest = rest.trim_start();
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        if end == 0 {
            return None;
        }
        v.push(&rest[..end]);
        rest = &rest[end..];
    }
    Some((v, rest.strip_prefix(' ').unwrap_or(rest)))
}

fn ints<const N: usize>(s: &str) -> Option<([i64; N], &str)> {
    let (w, rest) = words(s, N)?;
    let mut v = [0; N];
    for (v, w) in v.iter_mut().zip(w) {
        // far inside the range where products of differences fit
        *v = w.parse().ok().filter(|x: &i64| x.abs() < 1 << 30)?;
    }
    Some((v, rest))
}

/// A symbol's point on the sheet.
fn place((x, y): Pt, turn: &str, at: Pt) -> Option<Pt> {
    let (x, y) = match turn {
        "R0" => (x, y),
        "R90" => (-y, x),
        "R180" => (-x, -y),
        "R270" => (y, -x),
        "M0" => (-x, y),
        "M90" => (y, x),
        "M180" => (x, -y),
        "M270" => (-y, -x),
        _ => return None,
    };
    Some((x + at.0, y + at.1))
}

fn read_sheet(text: &str, mut say: impl FnMut(Severity, &'static str, u32, String)) -> Sheet {
    let mut s = Sheet::default();
    for (i, l) in text.lines().enumerate() {
        let n = i as u32 + 1;
        let l = l.trim_end();
        let (word, rest) = l.split_once(char::is_whitespace).unwrap_or((l, ""));
        let ok = match word {
            "" | "SHEET" => true,
            "Version" => {
                if !rest.starts_with('4') {
                    let m = format!("schematic of version {rest}; only version 4 is known");
                    say(Severity::Warning, "asc:version", n, m);
                }
                true
            }
            "WIRE" => ints::<4>(rest)
                .map(|([a, b, c, d], _)| s.wires.push(((a, b), (c, d))))
                .is_some(),
            "FLAG" => match ints::<2>(rest).zip(words(rest, 3)) {
                Some((([x, y], all), (w, _))) => {
                    if w[2] != all.trim() {
                        let m = format!("label {:?} is read as {}", all.trim(), w[2]);
                        say(Severity::Warning, "asc:label", n, m);
                    }
                    s.labels.push(((x, y), w[2].to_string(), n));
                    true
                }
                None => false,
            },
            "SYMBOL" => read_part(rest, n).map(|p| s.parts.push(p)).is_some(),
            "SYMATTR" => match (words(rest, 1), s.parts.last_mut()) {
                (Some((k, v)), Some(p)) => {
                    let k = k[0];
                    let known = |a: &[&str]| a.iter().any(|a| a.eq_ignore_ascii_case(k));
                    if !known(&USED) && !known(&UNUSED) {
                        let m = format!("attribute {k} is not known and has no effect");
                        say(Severity::Warning, "asc:attribute", n, m);
                    }
                    p.attrs.push((k.to_string(), v.to_string()));
                    true
                }
                _ => false,
            },
            "TEXT" => match ints::<2>(rest).and_then(|(_, r)| words(r, 2)) {
                Some((_, t)) => {
                    let mark = if t.starts_with(['!', ';']) { "" } else { ";" };
                    s.texts.push((format!("{mark}{t}"), n));
                    true
                }
                None => false,
            },
            "BUSTAP" => ints::<4>(rest)
                .map(|([x, y, ..], _)| s.taps.push(((x, y), n)))
                .is_some(),
            w if DRAWN.contains(&w) => true,
            w => {
                let m = format!("{w} is not a known line of a schematic");
                say(Severity::Error, "asc:keyword", n, m);
                true
            }
        };
        if !ok {
            say(
                Severity::Error,
                "asc:syntax",
                n,
                format!("cannot read {l:?}"),
            );
        }
    }
    s
}

/// `NAME X Y TURN`; the name may contain spaces.
fn read_part(rest: &str, line: u32) -> Option<Part> {
    let mut w = rest.rsplitn(4, char::is_whitespace);
    let turn = w.next()?.to_string();
    let y = w.next()?.parse().ok()?;
    let x = w.next()?.parse().ok()?;
    let symbol = w.next()?.trim().replace('\\', "/");
    let symbol = (symbol.split('/').filter(|p| !p.is_empty()))
        .collect::<Vec<_>>()
        .join("/");
    place((0, 0), &turn, (0, 0))?;
    (!symbol.is_empty()).then_some(Part {
        line,
        symbol,
        at: (x, y),
        turn,
        attrs: Vec::new(),
    })
}

fn read_symbol(page: &Page) -> Result<Symbol, String> {
    let mut s = Symbol {
        path: page.path.clone(),
        ..Symbol::default()
    };
    let mut order: Vec<Option<u32>> = Vec::new();
    for (i, l) in page.text.lines().enumerate() {
        let l = l.trim_end();
        let (word, rest) = l.split_once(char::is_whitespace).unwrap_or((l, ""));
        let bad = || format!("{}:{}: cannot read {l:?}", page.path, i + 1);
        match word {
            "PIN" => {
                let ([x, y], _) = ints::<2>(rest).ok_or_else(bad)?;
                s.pins.push(((x, y), String::new(), 0));
                order.push(None);
            }
            "PINATTR" => {
                let (k, v) = words(rest, 1).ok_or_else(bad)?;
                let (p, o) = s.pins.last_mut().zip(order.last_mut()).ok_or_else(bad)?;
                match k[0] {
                    "PinName" => p.1 = v.trim().to_string(),
                    "SpiceOrder" => *o = Some(v.trim().parse().map_err(|_| bad())?),
                    _ => {}
                }
            }
            "SYMATTR" => {
                let (k, v) = words(rest, 1).ok_or_else(bad)?;
                s.attrs.push((k[0].to_string(), v.to_string()));
            }
            _ => {}
        }
    }
    for (p, o) in s.pins.iter_mut().zip(order) {
        p.2 = o.ok_or_else(|| format!("{}: pin {:?} has no SpiceOrder", page.path, p.1))?;
        if p.2 == 0 || p.2 > 4096 {
            return Err(format!("{}: pin {:?}: SpiceOrder {}", page.path, p.1, p.2));
        }
    }
    s.pins.sort_by_key(|p| p.2);
    Ok(s)
}

/// Joined points.
#[derive(Default)]
struct Joined {
    ids: HashMap<Pt, usize>,
    up: Vec<usize>,
}

impl Joined {
    fn id(&mut self, p: Pt) -> usize {
        *self.ids.entry(p).or_insert_with(|| {
            self.up.push(self.up.len());
            self.up.len() - 1
        })
    }

    fn root(&self, mut i: usize) -> usize {
        while self.up[i] != i {
            i = self.up[i];
        }
        i
    }

    fn net(&mut self, p: Pt) -> usize {
        let i = self.id(p);
        self.root(i)
    }

    fn join(&mut self, a: Pt, b: Pt) {
        let (a, b) = (self.net(a), self.net(b));
        self.up[a.max(b)] = a.min(b);
    }

    /// Joins every point that lies on a wire with that wire.
    fn touch(&mut self, wires: &[(Pt, Pt)]) {
        let mut col: HashMap<i64, Vec<i64>> = HashMap::new();
        let mut row: HashMap<i64, Vec<i64>> = HashMap::new();
        let mut all: Vec<Pt> = self.ids.keys().copied().collect();
        all.sort_unstable();
        for &(x, y) in &all {
            col.entry(x).or_default().push(y);
            row.entry(y).or_default().push(x);
        }
        for &(a, b) in wires {
            let span = |p: i64, q: i64| p.min(q)..=p.max(q);
            if a.0 == b.0 {
                for &y in col[&a.0].iter().filter(|y| span(a.1, b.1).contains(y)) {
                    self.join(a, (a.0, y));
                }
            } else if a.1 == b.1 {
                for &x in row[&a.1].iter().filter(|x| span(a.0, b.0).contains(x)) {
                    self.join(a, (x, a.1));
                }
            } else {
                for &p in &all {
                    let on = (p.0 - a.0) * (b.1 - a.1) == (p.1 - a.1) * (b.0 - a.0);
                    if on && span(a.0, b.0).contains(&p.0) && span(a.1, b.1).contains(&p.1) {
                        self.join(a, p);
                    }
                }
            }
        }
    }
}

/// Names that became another name on this sheet; compared without case.
#[derive(Default)]
struct Renamed {
    names: HashMap<String, String>,
    spelled: HashMap<String, String>,
}

impl Renamed {
    fn now(&self, name: &str) -> String {
        let mut n = name;
        while let Some(m) = self.names.get(&n.to_lowercase()) {
            n = m;
        }
        self.spelled
            .get(&n.to_lowercase())
            .map_or(n, |m| m)
            .to_string()
    }

    /// Every spelling of both names becomes `to`.
    fn rename(&mut self, from: &str, to: &str) {
        let (from, to) = (self.now(from), self.now(to));
        self.spelled.insert(to.to_lowercase(), to.clone());
        if !from.eq_ignore_ascii_case(&to) {
            self.names.insert(from.to_lowercase(), to);
        }
    }
}

/// LTspice's order of library names: numbers by value, before letters.
fn natural(s: &str) -> Vec<(bool, usize, String)> {
    let mut v: Vec<(bool, usize, String)> = Vec::new();
    let mut digits = false;
    for c in s.to_lowercase().chars() {
        if c.is_ascii_digit() && digits {
            if let Some(l) = v.last_mut() {
                l.2.push(c);
            }
        } else {
            v.push((!c.is_ascii_digit(), 0, c.to_string()));
        }
        digits = c.is_ascii_digit();
    }
    for e in v.iter_mut().filter(|e| !e.0) {
        e.2 = e.2.trim_start_matches('0').to_string();
        e.1 = e.2.len();
    }
    v
}

fn is_file(s: &str) -> bool {
    let ext = s.trim().rsplit_once('.').map(|(_, e)| e.to_lowercase());
    ext.is_some_and(|e| ["lib", "sub", "mod", "cir", "txt", "inc"].contains(&e.as_str()))
}

/// The members of `C17[1:4]`: `C17[1]` ... `C17[4]`; of `D[3:0]` from 3 down.
fn members(name: &str) -> Option<Vec<String>> {
    let (base, r) = name.strip_suffix(']')?.rsplit_once('[')?;
    let (a, b) = r.split_once(':')?;
    let (a, b): (u32, u32) = (a.parse().ok()?, b.parse().ok()?);
    let one = |i: u32| format!("{base}[{i}]");
    match a <= b {
        _ if a.abs_diff(b) >= 10_000 => None,
        true => Some((a..=b).map(one).collect()),
        false => Some((b..=a).rev().map(one).collect()),
    }
}

/// The wires of a bus: `D[0:3]` or `x,y`.
fn wires_of(label: &str) -> Option<Vec<String>> {
    match label.contains(',') {
        true => Some(label.split(',').map(str::to_string).collect()),
        false => members(label),
    }
}

/// `10u`, `1uF`: LTspice writes the micro sign.
fn micro(v: &str) -> Option<String> {
    let end = v.find(|c: char| !c.is_ascii_digit() && c != '.')?;
    let (digits, unit) = v.split_at(end);
    let tail = unit.strip_prefix(['u', 'U'])?;
    let plain = !digits.is_empty() && tail.chars().all(|c| c.is_ascii_alphabetic());
    plain.then(|| format!("{digits}\u{b5}{tail}"))
}

/// Names for nets without a label; LTspice skips one that the user gave to a label.
#[derive(Default)]
struct Auto {
    /// The user's labels in small letters.
    mine: HashSet<String>,
    used: HashSet<String>,
    /// How many of `N`, of `P`, and of `NC_` and `MP_` together.
    count: [u32; 3],
}

impl Auto {
    fn next(&mut self, kind: &str) -> String {
        loop {
            let i = ["N", "P"].iter().position(|k| *k == kind).unwrap_or(2);
            self.count[i] += 1;
            let k = self.count[i];
            let n = match i {
                2 => format!("{kind}{k:02}"),
                _ => format!("{kind}{k:03}"),
            };
            if i == 2 || !self.mine.contains(&n.to_lowercase()) {
                self.used.insert(n.clone());
                return n;
            }
        }
    }

    /// The name of the net on a pin for copy `k` of a part; a pin with nothing on it gets a new one
    /// each time, and so does a copy for which a bus has no wire.
    fn pin(
        &mut self,
        net: usize,
        k: usize,
        name: &mut HashMap<usize, String>,
        ren: &Renamed,
    ) -> String {
        let n = name.entry(net).or_insert_with(|| self.next("P"));
        match wires_of(&ren.now(n)) {
            None => n.clone(),
            Some(w) => w.get(k).cloned().unwrap_or_else(|| self.next("NC_")),
        }
    }
}

/// The line of one part.
struct Card {
    line: u32,
    name: String,
    /// The fourth node is the substrate of a transistor.
    substrate: bool,
    nodes: Vec<String>,
    text: String,
}

/// Model lines LTspice adds for each kind of part that is on the sheet.
pub(crate) const STANDARD: [(char, &[&str], &str); 4] = [
    ('D', &["D D"], "standard.dio"),
    ('Q', &["NPN NPN", "PNP PNP"], "standard.bjt"),
    ('J', &["NJF NJF", "PJF PJF"], "standard.jft"),
    ('M', &["NMOS NMOS", "PMOS PMOS"], "standard.mos"),
];

struct Writer<'a> {
    shelf: &'a mut dyn Shelf,
    out: Netlist,
    symbols: HashMap<(String, String), Option<std::rc::Rc<Symbol>>>,
    kinds: HashSet<char>,
    libs: Vec<String>,
    /// Blocks by lower-case name: the file and the cards of the `.subckt`.
    blocks: BTreeMap<String, (String, Cards)>,
    /// Blocks in the order of their first use.
    order: Vec<String>,
    /// The sheets being read, outermost first.
    open: Vec<String>,
}

/// The netlist of the sheet `page`; `title` is its first line.
pub fn netlist(page: &Page, title: &str, shelf: &mut dyn Shelf) -> Netlist {
    let mut w = Writer {
        shelf,
        out: Netlist::default(),
        symbols: HashMap::new(),
        kinds: HashSet::new(),
        libs: Vec::new(),
        blocks: BTreeMap::new(),
        order: Vec::new(),
        open: vec![page.path.clone()],
    };
    let (parts, texts) = w.sheet(page, None, &[]);
    let title: String = title
        .chars()
        .map(|c| if c < ' ' { ' ' } else { c })
        .collect();
    w.out.put(1, &title);
    for (l, t) in &parts {
        w.out.put(*l, t);
    }
    if !w.order.is_empty() {
        w.out.put(1, "");
        w.out.put(1, "* block symbol definitions");
    }
    for (l, t) in w.order.iter().flat_map(|b| &w.blocks[b].1) {
        w.out.put(*l, t);
    }
    for (kind, models, lib) in STANDARD {
        if w.kinds.contains(&kind) {
            for m in models {
                w.out.put(1, &format!(".model {m}"));
            }
            w.out.put(1, &format!(".lib {lib}"));
        }
    }
    for (l, t) in &texts {
        w.out.put(*l, t);
    }
    w.libs.sort_by_cached_key(|l| natural(l));
    w.libs.dedup_by_key(|l| l.to_lowercase());
    for l in &w.libs {
        let quote = if l.contains(char::is_whitespace) {
            "\""
        } else {
            ""
        };
        w.out.put(1, &format!(".lib {quote}{l}{quote}"));
    }
    w.out.put(1, ".backanno");
    w.out.put(1, ".end");
    w.out
}

type Cards = Vec<(u32, String)>;

impl Writer<'_> {
    /// `line` of the main sheet; `inner` names the place on a block's sheet.
    fn say(&mut self, severity: Severity, key: &'static str, line: u32, inner: &str, text: &str) {
        self.out.messages.push(Message {
            severity,
            key,
            line,
            text: format!("{inner}{text}"),
        });
    }

    fn symbol(
        &mut self,
        p: &Part,
        from: &str,
        at: u32,
        inner: &str,
    ) -> Option<std::rc::Rc<Symbol>> {
        let key = (p.symbol.to_lowercase(), from.to_string());
        if let Some(s) = self.symbols.get(&key) {
            return s.clone();
        }
        let part = attr(&p.attrs, "InstName").unwrap_or("without a name");
        let found = match (self.shelf.symbol(&p.symbol, from), basic::basic(&p.symbol)) {
            (Some(page), _) => read_symbol(&page).map_err(|m| ("asc:symbol", m)),
            (None, Some((prefix, model, pins))) => {
                let m = format!(
                    "symbol {}.asy not found (part {part}): its built-in pins are used",
                    p.symbol
                );
                self.say(Severity::Notice, "asc:symbol:basic", at, inner, &m);
                let own = |k: &str, v: &str| (k.to_string(), v.to_string());
                Ok(Symbol {
                    pins: (pins.iter().zip(1..))
                        .map(|(&q, n)| (q, n.to_string(), n))
                        .collect(),
                    attrs: vec![own("Prefix", prefix), own("Value", model)],
                    path: String::new(),
                })
            }
            (None, None) => Err((
                "asc:symbol:missing",
                format!(
                    "symbol {}.asy not found (part {part}): put the file beside the schematic or give \
                     its folder with --lib DIR; searched {}",
                    p.symbol,
                    self.shelf.searched()
                ),
            )),
        };
        let s = match found {
            Ok(s) => Some(std::rc::Rc::new(s)),
            Err((key, m)) => {
                self.say(Severity::Error, key, at, inner, &m);
                None
            }
        };
        self.symbols.insert(key, s.clone());
        s
    }

    /// The part cards and the text cards of a sheet. `block`: the line of the main sheet that uses
    /// this sheet; `ports`: labels that are the block's pins and keep their names.
    fn sheet(&mut self, page: &Page, block: Option<u32>, ports: &[String]) -> (Cards, Cards) {
        let mut said = Vec::new();
        let s = read_sheet(&page.text, |sev, key, l, m| said.push((sev, key, l, m)));
        let at = |l: u32| block.unwrap_or(l);
        let inner = |l: u32| match block {
            Some(_) => format!("{}:{l}: ", page.path),
            None => String::new(),
        };
        for (sev, key, l, m) in said {
            self.say(sev, key, at(l), &inner(l), &m);
        }

        // points and nets
        let mut nets = Joined::default();
        for &(a, b) in &s.wires {
            nets.join(a, b);
        }
        let mut parts: Vec<(&Part, std::rc::Rc<Symbol>, Vec<Pt>)> = Vec::new();
        for p in &s.parts {
            if let Some(sym) = self.symbol(p, &page.path, at(p.line), &inner(p.line)) {
                let pins: Vec<Pt> = (sym.pins.iter())
                    .filter_map(|q| place(q.0, &p.turn, p.at))
                    .collect();
                for &q in &pins {
                    nets.id(q);
                }
                parts.push((p, sym, pins));
            }
        }
        // without a symbol its pins are missing, and labels and pins look unconnected
        let whole = parts.len() == s.parts.len();
        for &(p, ..) in &s.labels {
            nets.id(p);
        }
        nets.touch(&s.wires);

        // names
        let mut wires: Vec<(Pt, Pt)> = (s.wires.iter())
            .map(|&(a, b)| ((a.1, a.0), (b.1, b.0)))
            .map(|(a, b)| (a.max(b), a.min(b)))
            .collect();
        wires.sort_unstable();
        let mut name: HashMap<usize, String> = HashMap::new();
        let mut ren = Renamed::default();
        let mut labels: Vec<&(Pt, String, u32)> = s.labels.iter().collect();
        labels.sort_by_key(|l| (l.0.1, l.0.0));
        let port = |n: &str| ports.iter().any(|p| p.eq_ignore_ascii_case(n));
        for (p, new, n) in labels {
            let net = nets.net(*p);
            // by what the names stand for by now: 0 stays 0 along a chain of labels
            let old = name.get(&net).cloned();
            let (a, b) = (
                old.as_deref().map_or(String::new(), |o| ren.now(o)),
                ren.now(new),
            );
            if let Some(old) = old.as_deref()
                && !a.eq_ignore_ascii_case(&b)
                && !(a.eq_ignore_ascii_case(old) && b.eq_ignore_ascii_case(new))
            {
                let m = format!(
                    "labels {old} and {new} are joined here, and one of them to another label \
                     elsewhere: one net; LTspice's netlist keeps them apart"
                );
                self.say(Severity::Warning, "asc:label", at(*n), &inner(*n), &m);
            }
            match old {
                None => {
                    name.insert(net, new.clone());
                }
                Some(old) if old.eq_ignore_ascii_case(new) => {}
                Some(_) if a.eq_ignore_ascii_case(&b) => {}
                Some(old) if port(&a) && port(&b) => {
                    let m = format!("{}: pins {old} and {new} are joined", page.path);
                    self.say(Severity::Error, "asc:block:pin", block.unwrap_or(1), "", &m);
                }
                Some(old) if port(&a) || (a == "0" && !port(&b)) => ren.rename(new, &old),
                Some(old) => {
                    ren.rename(&old, new);
                    name.insert(net, new.clone());
                }
            }
        }
        let mut used: HashSet<usize> = HashSet::new();
        for &(a, _) in &s.wires {
            used.insert(nets.net(a));
        }
        for &q in parts.iter().flat_map(|p| &p.2) {
            used.insert(nets.net(q));
        }
        for (p, l, n) in &s.labels {
            if whole && !used.contains(&nets.net(*p)) {
                let m = format!("label {l} touches no wire and no pin");
                self.say(Severity::Warning, "asc:label:loose", at(*n), &inner(*n), &m);
            }
        }
        let labelled: HashSet<usize> = name.keys().copied().collect();
        for (p, n) in &s.taps {
            if !labelled.contains(&nets.net(*p)) {
                let m = "bus tap without a label: as in LTspice its wire is not joined to the bus";
                self.say(Severity::Warning, "asc:bus", at(*n), &inner(*n), m);
            }
        }
        let mut auto = Auto {
            mine: s.labels.iter().map(|l| l.1.to_lowercase()).collect(),
            ..Auto::default()
        };
        for (a, _) in wires {
            name.entry(nets.net((a.1, a.0)))
                .or_insert_with(|| auto.next("N"));
        }
        let mut apart: HashSet<usize> = HashSet::new();
        for (p, l, n) in &s.labels {
            let net = nets.net(*p);
            if l.contains(',') && l.split(',').any(|w| w.is_empty() || members(w).is_some()) {
                let m = format!("label {l}: a bus of buses is not supported; name each wire");
                self.say(Severity::Unsupported, "asc:bus", at(*n), &inner(*n), &m);
            }
            let Some(num) = l.to_lowercase().strip_prefix("nc_").map(str::to_string) else {
                continue;
            };
            let number = l.starts_with("NC_") && num.bytes().all(|b| b.is_ascii_digit());
            if number && !num.is_empty() && name[&net] == *l {
                let m = format!("label {l}: as in LTspice every pin on it stays open; rename it");
                self.say(Severity::Warning, "asc:label", at(*n), &inner(*n), &m);
                apart.insert(net);
            } else {
                let m =
                    format!("label {l}: names with NC_ are LTspice's own for open pins; rename it");
                self.say(Severity::Unsupported, "asc:label", at(*n), &inner(*n), &m);
            }
        }
        let mut pins_of: HashMap<usize, u32> = HashMap::new();
        for &q in parts.iter().flat_map(|p| &p.2) {
            *pins_of.entry(nets.net(q)).or_default() += 1;
        }

        // a pin with nothing on it
        let alone = |net: usize, name: &HashMap<usize, String>| {
            apart.contains(&net) || (pins_of[&net] == 1 && !name.contains_key(&net))
        };

        // part lines; nodes are renamed at the end, when all jumpers are known
        let mut cards: Vec<Card> = Vec::new();
        let mut names: HashSet<String> = HashSet::new();
        // a node 0 that no label asked for
        let mut ground = false;
        for (p, sym, pins) in &parts {
            let get = |k: &str| {
                let own = attr(&p.attrs, k);
                own.or_else(|| attr(&sym.attrs, k)).unwrap_or("")
            };
            let own_prefix = attr(&p.attrs, "Prefix").filter(|v| !v.is_empty() && *v != "\"\"");
            let prefix = own_prefix
                .or(attr(&sym.attrs, "Prefix"))
                .unwrap_or("")
                .trim();
            let kind = prefix
                .chars()
                .next()
                .map_or(' ', |c| c.to_ascii_uppercase());
            let inst = get("InstName").trim();
            let (l, i) = (at(p.line), inner(p.line));
            if prefix.is_empty() && pins.is_empty() {
                continue; // a picture
            }
            // a chip without a name is the line `X ...`
            if inst.is_empty() && kind != 'X' || inst.contains(char::is_whitespace) {
                let m = format!("part {} has no usable name ({inst:?})", p.symbol);
                self.say(Severity::Error, "asc:name", l, &i, &m);
                continue;
            }
            let numbers = || sym.pins.iter().map(|q| q.2);
            if !matches!(kind, 'X' | 'A') && !numbers().eq(1..=sym.pins.len() as u32) {
                let m = format!(
                    "{inst}: the SpiceOrder numbers of symbol {} have a gap",
                    p.symbol
                );
                self.say(Severity::Unsupported, "asc:symbol", l, &i, &m);
                continue;
            }
            // by the pin, as several can have one name
            let idle: Vec<bool> = (pins.iter().map(|&q| alone(nets.net(q), &name))).collect();
            let open: Vec<&str> = (idle.iter().zip(&sym.pins))
                .filter(|(idle, _)| **idle)
                .map(|(_, s)| s.1.as_str())
                .collect();
            if whole && !open.is_empty() {
                // chips have pins that stay open by design
                let chip = matches!(kind, 'X' | 'A' | ' ');
                let sev = if chip {
                    Severity::Note
                } else {
                    Severity::Warning
                };
                let m = format!("{inst}: nothing is connected to pin {}", open.join(", "));
                self.say(sev, "asc:pin:open", l, &i, &m);
            }
            let plain = |k: &str| match get(k).trim_end() {
                "\"\"" => String::new(),
                v => v.to_string(),
            };
            let mut text: Vec<String> =
                ["SpiceModel", "Value", "Value2", "SpiceLine", "SpiceLine2"]
                    .map(plain)
                    .to_vec();
            // the value LTspice's symbol file would give
            if sym.path.is_empty() && attr(&p.attrs, "Value").is_none() && "RCLVIBT".contains(kind)
            {
                let m = format!(
                    "{inst} has no value, and symbol {}.asy was not found",
                    p.symbol
                );
                self.say(Severity::Error, "asc:value", l, &i, &m);
            }
            let all = text.concat();
            let short = sym.pins.len() == 2
                && ((prefix == "J" && all.is_empty()) || (kind == 'R' && all.trim() == "0"));
            if matches!(kind, 'R' | 'C' | 'L')
                && let Some(v) = micro(&text[1])
            {
                text[1] = v;
            }
            let file = plain("ModelFile");
            if !file.trim().is_empty() {
                self.libs.push(file.trim().to_string());
            }
            if kind == 'X' && is_file(&text[0]) {
                self.libs.push(text[0].trim().to_string());
                text[0].clear();
                if !text[2].is_empty() {
                    text[1] = std::mem::take(&mut text[2]);
                }
            }
            if prefix.is_empty() {
                let Some(b) = self.block(p, sym, page, l, &i) else {
                    continue;
                };
                if !text[0].is_empty() {
                    let m = format!("{inst}: SpiceModel has no effect on a block");
                    self.say(Severity::Warning, "asc:block", l, &i, &m);
                    text[0].clear();
                }
                if text.iter().any(|t| !t.is_empty()) {
                    text.insert(0, "params:".into());
                }
                text.insert(0, b);
            }
            let full = match if prefix.is_empty() { 'X' } else { kind } {
                'X' => format!("X{inst}"),
                c if inst.starts_with([c, c.to_ascii_lowercase()]) => inst.to_string(),
                c => format!("{c}\u{a7}{inst}"),
            };
            text.retain(|t| !t.is_empty());
            let text = text.join(" ");
            let copies = members(&full).unwrap_or_else(|| vec![full.clone()]);
            for &q in pins.iter().filter(|_| whole) {
                let wires = name.get(&nets.net(q)).and_then(|n| wires_of(&ren.now(n)));
                if let Some(w) = wires.filter(|w| w.len() != copies.len()) {
                    let (n, w) = (copies.len(), w.len());
                    let m = match n < w {
                        true => {
                            format!("{inst}: {n} of {w} wires of a bus are used, as in LTspice")
                        }
                        false => format!(
                            "{inst}: {n} parts on a bus of {w} wires; as in LTspice the others stay open"
                        ),
                    };
                    self.say(Severity::Warning, "asc:bus", l, &i, &m);
                }
            }
            for (k, one) in copies.iter().enumerate() {
                let mut nodes: Vec<String> = Vec::new();
                let mut node = |q: Pt, auto: &mut Auto| {
                    let net = nets.net(q);
                    match alone(net, &name) {
                        true => auto.next("NC_"),
                        false => auto.pin(net, k, &mut name, &ren),
                    }
                };
                for ((&q, idle), (_, _, num)) in pins.iter().zip(&idle).zip(&sym.pins) {
                    if kind != 'A' {
                        while nodes.len() + 1 < *num as usize {
                            nodes.push(auto.next("MP_"));
                        }
                        nodes.push(node(q, &mut auto));
                        continue;
                    }
                    // eight nodes, the open ones at ground
                    nodes.resize(8, "0".to_string());
                    ground = true;
                    match nodes.get_mut(*num as usize - 1) {
                        Some(_) if *idle => {}
                        Some(n) => *n = node(q, &mut auto),
                        None => {
                            let m = format!("{inst}: pin number {num} of a part with 8 pins");
                            self.say(Severity::Error, "asc:symbol", l, &i, &m);
                        }
                    }
                }
                match (kind, nodes.len()) {
                    // the bulk is the source, asked for once more
                    ('M', 3) => nodes.push(node(pins[2], &mut auto)),
                    ('Q', 3) => {
                        nodes.push("0".into());
                        ground = true;
                    }
                    _ => {}
                }
                if short {
                    let (a, b) = (ren.now(&nodes[0]), ren.now(&nodes[1]));
                    let made = |n: &str| auto.used.contains(n);
                    // 0, then the pin of a block, then a label
                    let first = match (a == "0", b == "0") {
                        (false, false) if port(&a) != port(&b) => port(&a),
                        (false, false) => made(&b) && !made(&a),
                        (zero, _) => zero,
                    };
                    if first {
                        ren.rename(&b, &a);
                    } else {
                        ren.rename(&a, &b);
                    }
                    continue;
                }
                self.kinds.insert(kind);
                if !names.insert(one.to_lowercase()) {
                    let m = format!("there are two parts {one}; rename one");
                    self.say(Severity::Error, "asc:name", l, &i, &m);
                }
                cards.push(Card {
                    line: l,
                    name: one.clone(),
                    substrate: kind == 'Q' && pins.len() == 4,
                    nodes,
                    text: text.clone(),
                });
            }
        }

        // a label that looks like a name given to another net would join the two silently
        let taken: HashSet<String> = auto.used.iter().map(|a| a.to_lowercase()).collect();
        for (p, l, n) in &s.labels {
            if taken.contains(&l.to_lowercase()) && !apart.contains(&nets.net(*p)) {
                let m = format!("label {l} is also the automatic name of an open pin; rename it");
                self.say(Severity::Error, "asc:label", at(*n), &inner(*n), &m);
            }
        }
        for p in ports {
            let have = |n: &String| labelled.iter().any(|r| name[r].eq_ignore_ascii_case(n));
            if ren.now(p).eq_ignore_ascii_case(p) && have(p) {
                continue;
            }
            let l = block.unwrap_or(1);
            let m = if s.labels.iter().any(|l| l.1.eq_ignore_ascii_case(p)) {
                format!("{}: pin {p} is joined to another label", page.path)
            } else {
                format!("{}: no label {p} for the pin {p} of the symbol", page.path)
            };
            self.say(Severity::Error, "asc:block:pin", l, "", &m);
        }
        let port = ren.now("0");
        if port != "0" {
            let places = s
                .labels
                .iter()
                .filter(|l| l.1 == "0")
                .map(|l| nets.net(l.0));
            let alone = !ground && places.collect::<HashSet<_>>().len() == 1;
            let (sev, more) = match alone {
                true => (Severity::Warning, "as in LTspice it is no ground there"),
                false => (Severity::Unsupported, "not supported beside other grounds"),
            };
            let m = format!("{}: pin {port} is joined to ground; {more}", page.path);
            self.say(sev, "asc:block:pin", block.unwrap_or(1), "", &m);
        }
        let mut parts = Vec::new();
        for c in cards {
            let mut t = c.name;
            for (k, n) in c.nodes.iter().enumerate() {
                let n = ren.now(n);
                // the substrate of a transistor is in brackets unless it is ground
                let _ = match k == 3 && c.substrate && n != "0" {
                    true => write!(t, " [{n}]"),
                    false => write!(t, " {n}"),
                };
            }
            if !c.text.is_empty() {
                let _ = write!(t, " {}", c.text);
            }
            parts.push((c.line, t));
        }
        let mut texts = Vec::new();
        for (t, n) in &s.texts {
            match t.strip_prefix('!') {
                Some(t) if block.is_none() => {
                    texts.extend(directive_lines(t).map(|c| (at(*n), c)));
                }
                Some(t) => {
                    // what only a main sheet can ask for is dropped
                    let mut keep = true;
                    for c in directive_lines(t) {
                        let word = c.split_whitespace().next().unwrap_or("").to_lowercase();
                        keep = match word.as_str() {
                            w if w.starts_with('+') => keep,
                            w if w.starts_with(['*', ';']) => false,
                            w if !w.starts_with('.') || IN_BLOCK.contains(&w) => true,
                            w if NOT_IN_BLOCK.contains(&w) => {
                                let m = format!("{w} on the sheet of a block has no effect");
                                // an analysis there is for looking at the block alone
                                let sev = match w {
                                    ".tran" | ".ac" | ".dc" | ".op" | ".noise" | ".tf" => {
                                        Severity::Note
                                    }
                                    _ => Severity::Warning,
                                };
                                self.say(sev, "asc:block", at(*n), &inner(*n), &m);
                                false
                            }
                            w => {
                                let m = format!(
                                    "{w} on the sheet of a block is not supported; put it on the \
                                     main sheet"
                                );
                                self.say(
                                    Severity::Unsupported,
                                    "asc:block",
                                    at(*n),
                                    &inner(*n),
                                    &m,
                                );
                                false
                            }
                        };
                        if keep {
                            texts.push((at(*n), c));
                        }
                    }
                }
                None if block.is_none() => texts.push((at(*n), format!("* {}", &t[1..]))),
                None => {}
            }
        }
        (parts, texts)
    }

    /// The sheet behind the block symbol `name`, `None` if it is written already; else why not.
    fn block_sheet(
        &mut self,
        name: &str,
        sym: &Symbol,
        page: &Page,
    ) -> Result<Option<Page>, (Severity, &'static str, String)> {
        // what LTspice makes of these is not known
        let odd = ["SpiceModel", "ModelFile"];
        if let Some(k) = odd
            .iter()
            .find(|k| attr(&sym.attrs, k).is_some_and(|v| !v.is_empty()))
        {
            let m = format!("{k} in the symbol of the block {name} is not supported");
            return Err((Severity::Unsupported, "asc:block", m));
        }
        if let Some(q) = sym.pins.iter().find(|q| wires_of(&q.1).is_some()) {
            let m = format!("pin {} of the block {name} is a bus: not supported", q.1);
            return Err((Severity::Unsupported, "asc:bus", m));
        }
        let Some(sub) = self.shelf.sheet(name, &sym.path, &page.path) else {
            let m = format!(
                "symbol {name} has no Prefix, so it stands for a sheet, but there is no {name}.asc \
                 beside the schematic or the symbol"
            );
            return Err((Severity::Error, "asc:block:missing", m));
        };
        if self.open.contains(&sub.path) || self.open.len() > 64 {
            let m = format!("sheet {} contains itself", sub.path);
            return Err((Severity::Error, "asc:block:recursive", m));
        }
        match self.blocks.get(&name.to_lowercase()) {
            None => Ok(Some(sub)),
            Some((path, _)) if *path == sub.path => Ok(None),
            Some((path, _)) => {
                let m = format!("two sheets for the block {name}: {path} and {}", sub.path);
                Err((Severity::Error, "asc:block", m))
            }
        }
    }

    /// Writes the `.subckt` of a block when it is not there yet; its name.
    fn block(
        &mut self,
        p: &Part,
        sym: &Symbol,
        page: &Page,
        line: u32,
        inner: &str,
    ) -> Option<String> {
        let file = p.symbol.rsplit('/').next().unwrap_or(&p.symbol);
        // one word for the netlist (LTspice 26 writes none for a name with a space)
        let name = file.replace(|c: char| c.is_whitespace() || "=';".contains(c), "\u{a7}");
        let sub = match self.block_sheet(file, sym, page) {
            Ok(Some(s)) => s,
            Ok(None) => return Some(name),
            Err((sev, key, m)) => {
                self.say(sev, key, line, inner, &m);
                return None;
            }
        };
        let pins: Vec<String> = sym.pins.iter().map(|q| q.1.clone()).collect();
        let key = file.to_lowercase();
        (self.blocks).insert(key.clone(), (sub.path.clone(), Vec::new()));
        self.order.push(key.clone());
        self.open.push(sub.path.clone());
        let (parts, texts) = self.sheet(&sub, Some(line), &pins);
        self.open.pop();
        let mut cards = vec![(line, format!(".subckt {name} {}", pins.join(" ")))];
        cards.extend(parts);
        cards.extend(texts);
        cards.push((line, format!(".ends {name}")));
        cards.push((line, String::new()));
        self.blocks.insert(key, (sub.path, cards));
        Some(name)
    }
}

/// The lines of a directive without the empty ones: `\n` starts a new one, `\\` is a backslash.
fn directive_lines(t: &str) -> impl Iterator<Item = String> {
    let (mut v, mut line) = (Vec::new(), String::new());
    let mut it = t.chars().peekable();
    while let Some(c) = it.next() {
        match (c, it.peek()) {
            ('\\', Some('n')) => {
                it.next();
                v.push(std::mem::take(&mut line));
            }
            ('\\', Some('\\')) => {
                it.next();
                line.push('\\');
            }
            _ => line.push(c),
        }
    }
    v.push(line);
    v.into_iter()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
}

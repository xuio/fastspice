//! Value overrides of a run: the names a user varies, the catalogue of what a deck
//! offers, and the check of a list of overrides against it before anything runs.
//!
//! An override acts while the circuit is elaborated ([`crate::elab`], `vary`): the text of the
//! value is replaced by the new number printed with 15 digits and then read as any other text.
//! So a run is the deck with that number typed in, bit for bit, and everything derived from the
//! value follows by itself.

use std::collections::{BTreeMap, HashMap};

/// What an override does to the value the run has without it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Op {
    Set(f64),
    /// Factor on the run's own value.
    Scale(f64),
    /// Absolute change of the run's own value.
    Add(f64),
}

impl Op {
    fn apply(self, before: f64) -> f64 {
        match self {
            Op::Set(v) => v,
            Op::Scale(f) => before * f,
            Op::Add(d) => before + d,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Override {
    /// The name as the user writes it (`R1`, `x1.r3`, `M1(W)`, `Q1(BF)`, `R*`, `temp`).
    pub target: String,
    pub op: Op,
}

/// One value of the deck. Names are lower case, elements and models with their full path.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Slot {
    /// A global `.param`.
    Param(String),
    /// The circuit temperature.
    Temp,
    /// The main value of an element: R, C, L, coupling of K, DC value of V and I.
    Main(String),
    /// `key=value` on an element card.
    Inst(String, String),
    /// A parameter of the element's model, for this element only (it gets a copy of the model).
    Copy(String, String),
    /// A parameter of a model, for all elements that use it.
    Model(String, String),
    /// The part on a place, as its number in the list ([`crate::Place`]).
    Part(String),
}

impl std::fmt::Display for Slot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Slot::Param(n) | Slot::Main(n) | Slot::Part(n) => f.write_str(n),
            Slot::Temp => f.write_str("temp"),
            Slot::Inst(n, k) | Slot::Copy(n, k) | Slot::Model(n, k) => write!(f, "{n}({k})"),
        }
    }
}

/// What the deck gives for a value.
#[derive(Clone, Debug, PartialEq)]
pub enum Nominal {
    Num(f64),
    /// Nothing: the value can be set, but a factor or an amount has nothing to act on.
    Unset,
    /// It cannot be varied, with the reason.
    Fixed(String),
}

/// An element of the flattened deck.
#[derive(Clone, Debug, Default)]
pub struct Elem {
    pub name: String,
    /// The main value; `None`: this kind of element has none.
    pub main: Option<Nominal>,
    /// The parameters on the card.
    pub keys: Vec<(String, Nominal)>,
    /// Parameters that may be set although the card does not give them.
    pub settable: Vec<String>,
    /// Index into [`Catalog::models`] (transistors, diodes, switches).
    pub model: Option<usize>,
}

/// A model as used in the deck.
#[derive(Clone, Debug)]
pub struct ModelInfo {
    pub name: String,
    pub params: Vec<(String, Nominal)>,
}

/// Every value of a deck that has a name: made by elaborating the deck once without overrides.
#[derive(Clone, Debug, Default)]
pub struct Catalog {
    pub params: Vec<(String, f64)>,
    pub temp: f64,
    pub elems: Vec<Elem>,
    pub models: Vec<ModelInfo>,
    /// What `.step`, a `.temp` list or `.dc` of the deck already sweeps.
    pub swept: Vec<Slot>,
    /// The places of the run and the number of the deck's own part, if the list has it.
    pub places: Vec<(String, Option<usize>)>,
    elem_ix: HashMap<String, usize>,
    /// Lower-case model name -> all models of that name (one per device family).
    model_ix: HashMap<String, Vec<usize>>,
}

/// One value an override pattern reached ([`Catalog::assign`]).
#[derive(Clone, Debug)]
pub struct Assigned {
    pub slot: Slot,
    /// Index of the pattern that applies to it.
    pub pattern: usize,
    pub nominal: Nominal,
}

/// Overrides checked against a [`Catalog`], ready for the elaborator.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Resolved {
    slots: Vec<(Slot, Vec<Op>)>,
    ix: HashMap<Slot, usize>,
    /// Element -> its `Inst` and `Copy` slots; model -> its `Model` slots.
    of_elem: HashMap<String, Vec<usize>>,
    of_model: HashMap<String, Vec<usize>>,
}

/// What an override did in a run. `value` is the 15-digit number: typed into the deck it gives
/// the same run.
#[derive(Clone, Debug, PartialEq)]
pub struct Applied {
    pub slot: Slot,
    pub value: f64,
}

/// All problems of a list of overrides, one line each.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VaryError(pub Vec<String>);

impl std::fmt::Display for VaryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0.join("\n"))
    }
}

impl std::error::Error for VaryError {}

/// `v` with 15 significant digits, as a user would type it (`4.7e-9`).
pub(crate) fn text15(v: f64) -> String {
    let s = format!("{v:.14e}");
    let (m, e) = s.split_once('e').expect("exponent");
    let m = m.trim_end_matches('0').trim_end_matches('.');
    match (m, e) {
        ("0" | "-0", _) => "0".to_string(),
        (m, "0") => m.to_string(),
        (m, e) => format!("{m}e{e}"),
    }
}

/// `ops` in order on the value `before`, as the text to read instead of it.
pub(crate) fn new_text(ops: &[Op], before: f64) -> Result<String, String> {
    let v = ops.iter().fold(before, |v, o| o.apply(v));
    if v.is_finite() {
        Ok(text15(v))
    } else {
        Err(format!("the new value is {v}"))
    }
}

/// `name` matches the lower-case pattern `pat`: `*` stands for any characters except the dot.
pub fn glob(pat: &str, name: &str) -> bool {
    let (p, n) = (pat.as_bytes(), name.as_bytes());
    let (mut i, mut j) = (0, 0);
    // position after the last `*`, and the place in `name` it was tried for
    let mut back: Option<(usize, usize)> = None;
    while j < n.len() {
        if i < p.len() && p[i] == b'*' {
            i += 1;
            back = Some((i, j));
        } else if i < p.len() && p[i] == n[j] {
            i += 1;
            j += 1;
        } else {
            match back {
                Some((bi, bj)) if n[bj] != b'.' => {
                    back = Some((bi, bj + 1));
                    (i, j) = (bi, bj + 1);
                }
                _ => return false,
            }
        }
    }
    p[i..].iter().all(|&c| c == b'*')
}

/// `m1(w)` -> (`m1`, Some(`w`)); a model name may hold dots.
fn split_name(target: &str) -> Result<(String, Option<String>), String> {
    let t = target.trim().to_lowercase();
    let (name, key) = match t.split_once('(') {
        None => (t.as_str(), None),
        Some((n, k)) => match k.strip_suffix(')') {
            Some(k) => (n.trim_end(), Some(k.trim())),
            None => return Err("the closing parenthesis is missing".into()),
        },
    };
    let bad = |s: &str| s.is_empty() || s.contains(['(', ')', '=', '{', '}', ' ', '\t', ',']);
    if bad(name) || key.is_some_and(bad) {
        return Err("not a name; write R1, x1.r3, M1(W), 2N2222(BF), a .param or temp".into());
    }
    if key.is_some_and(|k| k.contains('*')) {
        return Err("a * is allowed in the name only, not in the parentheses".into());
    }
    Ok((name.to_string(), key.map(str::to_string)))
}

/// Edit distance, for suggestions.
fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut diag = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let sub = diag + usize::from(ca != *cb);
            diag = row[j + 1];
            row[j + 1] = sub.min(diag + 1).min(row[j] + 1);
        }
    }
    row[b.len()]
}

/// `; did you mean a, b or c?` for the names close to `name`, or nothing.
fn near<'a>(name: &str, all: impl Iterator<Item = &'a str>) -> String {
    let limit = (name.chars().count() / 3).clamp(1, 3);
    // the same name in another place (`r3` for `x1.r3`) is as close as a typing error
    let last = |s: &str| s.rsplit('.').next().unwrap_or(s).to_string();
    let mut hits: Vec<(usize, &str)> = all
        .filter_map(|n| {
            let d = if last(n) == last(name) {
                1
            } else {
                distance(name, n)
            };
            (d <= limit).then_some((d, n))
        })
        .collect();
    hits.sort_unstable();
    hits.dedup();
    let hits: Vec<&str> = hits.into_iter().take(4).map(|x| x.1).collect();
    if hits.is_empty() {
        String::new()
    } else {
        format!("; did you mean {}?", hits.join(", "))
    }
}

fn find<'a>(keys: &'a [(String, Nominal)], key: &str) -> Option<&'a Nominal> {
    keys.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

/// Is `key` another way to write the main value of this element?
pub(crate) fn is_main_key(elem: &str, key: &str) -> bool {
    let name = elem.rsplit('.').next().unwrap_or(elem);
    matches!(
        (name.as_bytes().first(), key),
        (Some(b'r'), "r") | (Some(b'c'), "c") | (Some(b'l'), "l") | (Some(b'v' | b'i'), "dc")
    )
}

impl Catalog {
    /// Fills the name tables (after the elaborator filled the lists).
    pub(crate) fn index(&mut self) {
        self.elem_ix = (self.elems.iter().enumerate())
            .map(|(i, e)| (e.name.clone(), i))
            .collect();
        self.model_ix.clear();
        for (i, m) in self.models.iter().enumerate() {
            self.model_ix.entry(m.name.clone()).or_default().push(i);
        }
    }

    /// The value `key` of element `e` (`None`: the main value). `wild`: the name is a pattern,
    /// so elements without such a value are passed over (`Ok(None)`).
    fn elem_slot(
        &self,
        e: &Elem,
        key: Option<&str>,
        wild: bool,
    ) -> Result<Option<(Slot, Nominal)>, String> {
        let name = e.name.clone();
        let key = key.filter(|k| e.main.is_none() || !is_main_key(&name, k));
        let Some(key) = key else {
            return match &e.main {
                Some(v) => Ok(Some((Slot::Main(name), v.clone()))),
                None if wild => Ok(None),
                None => Err(format!(
                    "{name} has no single main value; name a parameter, as in {name}(...), or \
                     put the value into a .param"
                )),
            };
        };
        if let Some(v) = find(&e.keys, key) {
            return Ok(Some((Slot::Inst(name, key.into()), v.clone())));
        }
        let model = e.model.map(|m| &self.models[m]);
        if let Some(v) = model.and_then(|m| find(&m.params, key)) {
            return Ok(Some((Slot::Copy(name, key.into()), v.clone())));
        }
        if e.settable.iter().any(|k| k == key) {
            return Ok(Some((Slot::Inst(name, key.into()), Nominal::Unset)));
        }
        if wild {
            return Ok(None);
        }
        let known = (e.keys.iter())
            .chain(model.into_iter().flat_map(|m| &m.params))
            .map(|(k, _)| k.as_str())
            .chain(e.settable.iter().map(String::as_str));
        Err(match model {
            Some(m) => format!(
                "neither {name} nor its model {} gives {key}{}; write it on the card or on the \
                 .model line first, then it can be varied",
                m.name,
                near(key, known)
            ),
            None => format!("{name} has no parameter {key}{}", near(key, known)),
        })
    }

    /// The values `target` means. `Err`: none, or two meanings.
    fn lookup(&self, target: &str) -> Result<Vec<(Slot, Nominal)>, String> {
        let (name, key) = split_name(target)?;
        let wild = name.contains('*');
        let key = key.as_deref();
        if key.is_none()
            && let Some((_, own)) = self.places.iter().find(|p| p.0 == name)
        {
            let own = own.map_or(Nominal::Unset, |k| Nominal::Num(k as f64));
            return Ok(vec![(Slot::Part(name), own)]);
        }
        let mut out = Vec::new();
        let mut kinds: Vec<String> = Vec::new();
        let mut why = None;
        // elements
        let elems: Vec<&Elem> = if wild {
            self.elems.iter().filter(|e| glob(&name, &e.name)).collect()
        } else {
            self.elem_ix
                .get(&name)
                .map(|&i| &self.elems[i])
                .into_iter()
                .collect()
        };
        for e in elems {
            match self.elem_slot(e, key, wild) {
                Ok(s) => out.extend(s),
                Err(m) => why = Some(m),
            }
        }
        if !out.is_empty() || why.is_some() {
            kinds.push(format!("the part {name}"));
        }
        // a pattern means parts; a .param or a model is named exactly
        if wild {
        } else if let Some(key) = key {
            let models = self.model_ix.get(&name).map_or(&[][..], Vec::as_slice);
            if models.len() > 1 {
                return Err(format!(
                    "two models of different device types are called {name}; rename one of them"
                ));
            }
            for m in models.iter().map(|&i| &self.models[i]) {
                match find(&m.params, key) {
                    Some(v) => {
                        out.push((Slot::Model(m.name.clone(), key.into()), v.clone()));
                        kinds.push(format!("the model {name}"));
                    }
                    None => {
                        why = Some(format!(
                            "the model {name} does not give {key}{}; write it on the .model line \
                             first, then it can be varied",
                            near(key, m.params.iter().map(|(k, _)| k.as_str()))
                        ));
                        kinds.push(format!("the model {name}"));
                    }
                }
            }
        } else {
            if let Some((_, v)) = self.params.iter().find(|(n, _)| *n == name) {
                out.push((Slot::Param(name.clone()), Nominal::Num(*v)));
                kinds.push(format!("the .param {name}"));
            }
            if name == "temp" {
                out.push((Slot::Temp, Nominal::Num(self.temp)));
                kinds.push("the circuit temperature".into());
            }
        }
        if kinds.len() > 1 {
            return Err(format!(
                "the name has two meanings: {}; rename one of them",
                kinds.join(" and ")
            ));
        }
        if let Some(w) = why {
            return Err(w);
        }
        if out.is_empty() {
            let names = (self.elems.iter().map(|e| e.name.as_str()))
                .chain(self.models.iter().map(|m| m.name.as_str()))
                .chain(self.params.iter().map(|(n, _)| n.as_str()))
                .chain(["temp"]);
            return Err(match (wild, key) {
                (true, Some(k)) => format!("no part fits that gives {k}"),
                (true, None) => {
                    let inside = self.inside(&name);
                    let more = if inside > 0 {
                        format!(
                            " at this level ({inside} inside subcircuits: a * does not cross a \
                             dot, write x1.{name})"
                        )
                    } else {
                        String::new()
                    };
                    format!("no part with a value fits{more}")
                }
                (false, Some(_)) => format!(
                    "no part and no model used in this deck has that name{}",
                    near(&name, names)
                ),
                (false, None) => format!(
                    "no part and no .param of this deck has that name{}",
                    near(&name, names)
                ),
            });
        }
        Ok(out)
    }

    /// How many parts inside subcircuits a pattern without a path would fit (they are not
    /// varied: `*` does not cross a dot).
    pub fn inside(&self, pattern: &str) -> usize {
        let pat = pattern.trim().to_lowercase();
        if pat.contains('.') {
            return 0;
        }
        (self.elems.iter())
            .filter(|e| e.main.is_some())
            .filter(|e| (e.name.rsplit_once('.')).is_some_and(|(_, last)| glob(&pat, last)))
            .count()
    }

    /// The values the patterns reach, each with the pattern that applies: an exact name beats a
    /// wildcard, between wildcards the one with more fixed characters wins, a tie is an error.
    /// In the order of the deck (parameters, temperature, elements, models).
    pub fn assign(&self, patterns: &[&str]) -> Result<Vec<Assigned>, VaryError> {
        struct Best {
            pattern: usize,
            /// (exact, fixed characters)
            rank: (bool, usize),
            tie: Option<usize>,
            nominal: Nominal,
        }
        let mut errors = Vec::new();
        let mut best: HashMap<Slot, Best> = HashMap::new();
        for (i, p) in patterns.iter().enumerate() {
            let hits = match self.lookup(p) {
                Ok(h) => h,
                Err(m) => {
                    errors.push(format!("{}: {m}", p.trim()));
                    continue;
                }
            };
            let fixed = p.trim().chars().filter(|c| *c != '*').count();
            let rank = (!p.contains('*'), fixed);
            for (slot, nominal) in hits {
                let new = Best {
                    pattern: i,
                    rank,
                    tie: None,
                    nominal,
                };
                match best.entry(slot) {
                    std::collections::hash_map::Entry::Vacant(v) => {
                        v.insert(new);
                    }
                    std::collections::hash_map::Entry::Occupied(mut o) => {
                        let b = o.get_mut();
                        match rank.cmp(&b.rank) {
                            std::cmp::Ordering::Greater => *b = new,
                            std::cmp::Ordering::Equal => b.tie = b.tie.or(Some(i)),
                            std::cmp::Ordering::Less => {}
                        }
                    }
                }
            }
        }
        // one line per pair of patterns, however many parts they share
        let mut ties: BTreeMap<(usize, usize), Vec<String>> = BTreeMap::new();
        for (slot, b) in &best {
            if let Some(t) = b.tie {
                ties.entry((b.pattern, t))
                    .or_default()
                    .push(slot.to_string());
            }
            if self.swept.contains(slot) {
                errors.push(format!(
                    "{}: {slot} is already swept by the deck (.step, .temp or .dc)",
                    patterns[b.pattern].trim()
                ));
            }
        }
        for ((a, b), mut parts) in ties {
            parts.sort_unstable();
            errors.push(format!(
                "{} and {} fit {} equally well; name it exactly",
                patterns[a].trim(),
                patterns[b].trim(),
                parts[0]
            ));
        }
        if !errors.is_empty() {
            errors.sort_unstable();
            return Err(VaryError(errors));
        }
        let mut out: Vec<Assigned> = best
            .into_iter()
            .map(|(slot, b)| Assigned {
                slot,
                pattern: b.pattern,
                nominal: b.nominal,
            })
            .collect();
        out.sort_by_cached_key(|a| self.position(&a.slot));
        Ok(out)
    }

    fn position(&self, s: &Slot) -> (u8, usize, String) {
        let elem = |n: &String| self.elem_ix.get(n).copied().unwrap_or(usize::MAX);
        match s {
            Slot::Param(n) => (
                0,
                self.params.iter().position(|(p, _)| p == n).unwrap_or(0),
                String::new(),
            ),
            Slot::Temp => (1, 0, String::new()),
            Slot::Main(n) => (2, elem(n), String::new()),
            // a part without a subcircuit has no entry in the list of elements
            Slot::Part(n) => (2, elem(n), n.clone()),
            Slot::Inst(n, k) | Slot::Copy(n, k) => (2, elem(n), k.clone()),
            Slot::Model(n, k) => (3, self.model_ix.get(n).map_or(0, |v| v[0]), k.clone()),
        }
    }

    /// Checks a run's overrides. Several overrides of the same name act in the order given.
    pub fn resolve(&self, ovs: &[Override]) -> Result<Resolved, VaryError> {
        let mut pats: Vec<&str> = Vec::new();
        let mut ops: Vec<Vec<Op>> = Vec::new();
        let mut at: HashMap<String, usize> = HashMap::new();
        for o in ovs {
            let i = *at.entry(o.target.trim().to_lowercase()).or_insert_with(|| {
                pats.push(&o.target);
                ops.push(Vec::new());
                pats.len() - 1
            });
            ops[i].push(o.op);
        }
        let mut errors = Vec::new();
        let mut r = Resolved::default();
        for a in self.assign(&pats)? {
            let ops = &ops[a.pattern];
            // what the first operation reads, if it reads anything
            let finite = ops.iter().all(|o| {
                let (Op::Set(v) | Op::Scale(v) | Op::Add(v)) = o;
                v.is_finite()
            });
            let problem = match (&ops[0], &a.nominal) {
                (_, Nominal::Fixed(m)) => Some(m.clone()),
                _ if !finite => Some("the number is not finite".into()),
                (Op::Scale(_) | Op::Add(_), Nominal::Unset) => Some(format!(
                    "the deck does not give {}, so it can be set, but not changed by a factor or \
                     an amount",
                    a.slot
                )),
                (Op::Scale(_), Nominal::Num(0.0)) => Some(format!(
                    "{} is 0 in the deck, a factor or a percentage does nothing; give an \
                     absolute change",
                    a.slot
                )),
                _ => None,
            };
            match problem {
                Some(m) => errors.push(format!("{}: {m}", pats[a.pattern].trim())),
                None => r.push(a.slot, ops.clone()),
            }
        }
        if errors.is_empty() {
            Ok(r)
        } else {
            Err(VaryError(errors))
        }
    }
}

impl Resolved {
    /// Adds a slot (also the entry point of a worker process, which gets checked slots).
    pub fn push(&mut self, slot: Slot, ops: Vec<Op>) {
        let i = self.slots.len();
        match &slot {
            Slot::Inst(n, _) | Slot::Copy(n, _) => {
                self.of_elem.entry(n.clone()).or_default().push(i);
            }
            Slot::Model(n, _) => self.of_model.entry(n.clone()).or_default().push(i),
            Slot::Param(_) | Slot::Temp | Slot::Main(_) | Slot::Part(_) => {}
        }
        self.ix.insert(slot.clone(), i);
        self.slots.push((slot, ops));
    }

    pub fn slots(&self) -> &[(Slot, Vec<Op>)] {
        &self.slots
    }

    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    pub(crate) fn find(&self, slot: &Slot) -> Option<usize> {
        self.ix.get(slot).copied()
    }

    pub(crate) fn of_elem(&self, name: &str) -> &[usize] {
        self.of_elem.get(name).map_or(&[], Vec::as_slice)
    }

    pub(crate) fn of_model(&self, name: &str) -> &[usize] {
        self.of_model.get(name).map_or(&[], Vec::as_slice)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_star_does_not_cross_a_dot() {
        for (p, n, want) in [
            ("r*", "r1", true),
            ("r*", "r", true),
            ("r*", "x1.r1", false),
            ("x1.r*", "x1.r12", true),
            ("x*.r*", "x1.r12", true),
            ("x*.r*", "x1.x2.r12", false),
            ("r*a", "rba1a", true),
            ("r*a", "rba1", false),
            ("*", "c1", true),
            ("*", "x1.c1", false),
            ("r1", "r10", false),
        ] {
            assert_eq!(glob(p, n), want, "{p} {n}");
        }
    }

    #[test]
    fn fifteen_digits() {
        for (v, s) in [
            (4.7e-9, "4.7e-9"),
            (1000.0, "1e3"),
            (-0.0, "0"),
            (1.0 / 3.0, "3.33333333333333e-1"),
            (-2.5, "-2.5"),
        ] {
            assert_eq!(text15(v), s);
        }
        // a second rounding changes nothing
        let t = text15(0.1 + 0.2);
        assert_eq!(text15(t.parse().unwrap()), t);
    }
}

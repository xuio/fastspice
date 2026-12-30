//! Reading the keys of a test, and what several kinds share.

use super::{Arrives, Ctx, Refuse};
use crate::emc::deck::{REF, RET, outer};
use crate::emc::plan::{Plane, Test};
use crate::study_file::{Data, Entry, Node, Problems, Table, fields, number, number_text};

/// The own keys of `[test.NAME]`.
pub(super) struct Keys<'a>(pub &'a Test);

type Got<T> = Result<Option<T>, Refuse>;

fn wrong(k: &str, need: &str) -> Refuse {
    Refuse::Plan(format!("{k}: need {need}"))
}

impl<'a> Keys<'a> {
    pub fn get(&self, k: &str) -> Option<&'a Entry> {
        self.0.keys.0.iter().find(|e| e.key == k)
    }

    /// A number for which `ok` holds; `need` says which ones do.
    pub fn num(&self, k: &str, ok: impl Fn(f64) -> bool, need: &str) -> Got<f64> {
        let one = |e: &Entry| number(&e.value).filter(|v| ok(*v));
        (self.get(k).map(|e| one(e).ok_or(wrong(k, need)))).transpose()
    }

    /// A list of numbers, or one.
    pub fn nums(&self, k: &str, ok: impl Fn(f64) -> bool, need: &str) -> Got<Vec<f64>> {
        let all = |e: &Entry| -> Option<Vec<f64>> {
            let v = match &e.value.data {
                Data::List(l) => l.iter().map(number).collect::<Option<Vec<f64>>>()?,
                _ => vec![number(&e.value)?],
            };
            (!v.is_empty() && v.iter().all(|v| ok(*v))).then_some(v)
        };
        (self.get(k).map(|e| all(e).ok_or(wrong(k, need)))).transpose()
    }

    /// A list of texts, or one.
    pub fn texts(&self, k: &str) -> Got<Vec<String>> {
        let one = |d: &Data| match d {
            Data::Text(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
            _ => None,
        };
        let all = |e: &Entry| {
            let v: Option<Vec<String>> = match &e.value.data {
                Data::List(l) => l.iter().map(|n| one(&n.data)).collect(),
                d => one(d).map(|s| vec![s]),
            };
            v.filter(|v| !v.is_empty())
        };
        let need = "a text or a list of texts such as [\"a\", \"b\"]";
        (self.get(k).map(|e| all(e).ok_or(wrong(k, need)))).transpose()
    }

    /// Texts out of `known`, each once.
    pub fn words(&self, k: &str, known: &[&'static str]) -> Got<Vec<&'static str>> {
        let Some(v) = self.texts(k)? else {
            return Ok(None);
        };
        let mut out = Vec::new();
        for w in v {
            let Some(w) = known.iter().find(|x| **x == w) else {
                let all: Vec<String> = known.iter().map(|x| format!("\"{x}\"")).collect();
                return Err(wrong(k, &format!("{}, not \"{w}\"", all.join(" or "))));
            };
            if !out.contains(w) {
                out.push(*w);
            }
        }
        Ok(Some(out))
    }

    /// `true` or `false`; missing: `false`.
    pub fn flag(&self, k: &str) -> Result<bool, Refuse> {
        match self.get(k).map(|e| &e.value.data) {
            None => Ok(false),
            Some(Data::Bool(b)) => Ok(*b),
            Some(_) => Err(wrong(k, "true or false")),
        }
    }

    /// What ties something to the ground plane, written as `[board] plane`.
    pub fn tie(&self, k: &str) -> Got<Plane> {
        let Some(e) = self.get(k) else {
            return Ok(None);
        };
        let c = match &e.value.data {
            Data::Text(s) if s.trim() == "direct" => return Ok(Some(Plane::Direct)),
            Data::Table(t) if t.0.len() == 1 => t.get("C").and_then(number),
            _ => None,
        };
        match c.filter(|c| *c > 0.0) {
            Some(c) => Ok(Some(Plane::C(c))),
            None => Err(wrong(k, "\"direct\" or { C = \"100p\" }")),
        }
    }
}

/// A table of the plan with numbers, read by name.
pub(super) struct Numbers<'a> {
    pub what: String,
    pub table: &'a Table,
}

impl<'a> Numbers<'a> {
    pub fn new(what: String, n: &'a Node, known: &[&str]) -> Result<Numbers<'a>, Refuse> {
        let mut p = Problems::new("");
        let t = fields(&what, n, known, &mut p);
        p.check().map_err(|p| Refuse::Plan(p.to_string()))?;
        let table = t.ok_or_else(|| {
            Refuse::Plan(format!(
                "{what}: need {{ {} = ... }}",
                known.join(" = ..., ")
            ))
        })?;
        Ok(Numbers { what, table })
    }
    pub fn get(&self, k: &str) -> Result<Option<f64>, Refuse> {
        let need = || Refuse::Plan(format!("{}.{k}: need a number", self.what));
        let v = self.table.get(k).map(|n| number(n).ok_or_else(need));
        v.transpose()
    }
    pub fn need(&self, k: &str, why: &str) -> Result<f64, Refuse> {
        let none = || Refuse::Plan(format!("{}.{k} is missing: {why}", self.what));
        self.get(k)?.ok_or_else(none)
    }
}

/// A line that passes a coupling network: its node on the board and its outer one.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Line {
    pub board: String,
    pub far: String,
}

/// The wires of the port, and its return unless that is protective earth (`earth`) or there is none.
pub(super) fn lines(c: &Ctx<'_>, earth: bool) -> Vec<Line> {
    let wire = |w: &String| Line {
        board: w.clone(),
        far: outer(w),
    };
    let ret = Line {
        board: c.port.ret.clone(),
        far: RET.into(),
    };
    let own = (!earth && !c.port.alone()).then_some(ret);
    c.port.wires.iter().map(wire).chain(own).collect()
}

/// The lines a generator drives against the ground plane, all together. One that lies on that plane
/// with nothing in between is none of them: through its capacitor the generator would work into a
/// short, and next to nothing would arrive on the others. It passes the network as a wire.
pub(super) fn driven(
    c: &Ctx<'_>,
    all: Vec<Line>,
    cards: &mut Vec<String>,
    notes: &mut Vec<String>,
) -> Result<Vec<Line>, Refuse> {
    let (on, off): (Vec<Line>, Vec<Line>) = all.into_iter().partition(|l| on_plane(c, &l.board));
    if off.is_empty() {
        return Err(Refuse::Plan(format!(
            "every line of port {} lies on the ground plane itself: there is nothing to drive \
             against it",
            c.port.name
        )));
    }
    for (k, l) in on.iter().enumerate() {
        cards.push(format!("Remc_plane_line{k} {} {} 1m", l.far, l.board));
        notes.push(format!(
            "no disturbance on {}: it is the ground plane itself; the other lines get all of it",
            l.board
        ));
    }
    Ok(off)
}

/// The same lines with a 0 V source in front of the board, for a generator with a resistance of
/// `r` ohm that is calibrated into the same resistance, with an amplitude of `peak` for a level of 1.
/// `outside`: the generator and the parts outside meet at the far end of the lines, with no network
/// between them.
pub(super) fn watched(
    lines: Vec<Line>,
    (peak, r): (f64, f64),
    outside: bool,
    cards: &mut Vec<String>,
) -> (Vec<Line>, Arrives) {
    let mut a = Arrives {
        nodes: Vec::new(),
        amps: Vec::new(),
        volts: 0.5 * peak,
        ampere: 0.5 * peak / r,
    };
    let lines = (lines.into_iter().enumerate())
        .map(|(k, l)| {
            let node = match outside {
                true => l.far.clone(),
                false => format!("emc_in{k}"),
            };
            cards.push(format!("Vemc_in{k} {node} {} 0", l.board));
            a.nodes.push(node.clone());
            a.amps.push(format!("Vemc_in{k}"));
            Line { board: node, ..l }
        })
        .collect();
    (lines, a)
}

/// The nodes `eut1.. ae1..` of a network with these lines.
pub(super) fn sides(lines: &[Line]) -> Vec<String> {
    let eut = lines.iter().map(|l| l.board.clone());
    eut.chain(lines.iter().map(|l| l.far.clone())).collect()
}

/// Where the device at the other end of the cable stands on something: its ground, or every wire when
/// the cable has no return.
pub(super) fn far_ends(c: &Ctx<'_>) -> Vec<String> {
    match c.port.alone() {
        true => c.port.wires.iter().map(|w| outer(w)).collect(),
        false => vec![RET.into()],
    }
}

pub(super) fn is_ground(node: &str) -> bool {
    node == "0" || node.eq_ignore_ascii_case("gnd")
}

pub(super) fn same(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b) || (is_ground(a) && is_ground(b))
}

/// `node` is the test ground plane itself: a disturbance between the two does nothing.
pub(super) fn on_plane(c: &Ctx<'_>, node: &str) -> bool {
    node == REF || (is_ground(node) && c.plan.plane.is_some_and(Plane::is_node_0))
}

/// The deck has this node.
pub(super) fn check_node(c: &Ctx<'_>, key: &str, node: &str) -> Result<(), Refuse> {
    let mut all = c.top.parts.iter().flat_map(|p| &p.nodes);
    match all.any(|n| same(n, node)) {
        true => Ok(()),
        false => Err(Refuse::Plan(format!(
            "{key}: the deck has no node {node} at the top level"
        ))),
    }
}

/// The test acts on the board and not on a port: it runs at the first port it names.
pub(super) fn first_port(c: &Ctx<'_>) -> bool {
    let of = |n: &String| c.test.ports.as_ref().is_none_or(|l| l.contains(n));
    (c.plan.ports.iter())
        .find(|p| of(&p.name))
        .is_some_and(|p| p.name == c.port.name)
}

/// ... and says so when there are others.
pub(super) fn once(c: &Ctx<'_>, what: &str) -> Vec<String> {
    match c.plan.ports.len() {
        1 => Vec::new(),
        _ => vec![format!(
            "{what}, not on a port: it ran once, listed at port {}",
            c.port.name
        )],
    }
}

/// Only supply ports are tested this way.
pub(super) fn supply_only(c: &Ctx<'_>, what: &str) -> Result<(), Refuse> {
    match c.port.kind.as_str() {
        "supply" => Ok(()),
        k => Err(Refuse::NotYet(format!(
            "{what} on a {k} port is not available: only supply ports have a coupling network"
        ))),
    }
}

/// Numbers of a sine source `SINE(offset amplitude freq delay damping phase)`; `None`: no sine,
/// or not written with plain numbers.
fn sine(card: &str) -> Option<(f64, f64, f64)> {
    let l = card.to_lowercase();
    let at = (l.match_indices("sin")).find(|(i, _)| {
        let before = l[..*i].chars().next_back();
        let after = l[i + 3..].trim_start_matches('e').trim_start();
        before.is_some_and(|c| c.is_whitespace()) && after.starts_with('(')
    })?;
    let inner = l[at.0..].split_once('(')?.1.split(')').next()?;
    let v: Vec<Option<f64>> = (inner.split(|c: char| c.is_whitespace() || c == ','))
        .filter(|w| !w.is_empty())
        .map(number_text)
        .collect();
    let or0 = |i: usize| v.get(i).copied().unwrap_or(Some(0.0));
    Some((*v.get(2)?.as_ref()?, or0(3)?, or0(5)?))
}

/// A `SINE(...)` whose fourth value, the delay, is there and is no plain number.
fn delay_word(card: &str) -> bool {
    let l = card.to_lowercase();
    (l.match_indices("sin").filter_map(|(i, _)| {
        let inner = (l[i + 3..].trim_start_matches('e').trim_start()).strip_prefix('(')?;
        // an expression in braces is one value
        let mut depth = 0;
        let mut words = vec![String::new()];
        for c in inner.chars() {
            match c {
                '{' => depth += 1,
                '}' => depth -= 1,
                ')' if depth == 0 => break,
                c if depth == 0 && (c.is_whitespace() || c == ',') => {
                    words.push(String::new());
                    continue;
                }
                _ => {}
            }
            words.last_mut()?.push(c);
        }
        words.retain(|w| !w.is_empty());
        words.get(3).map(|w| number_text(w).is_none())
    }))
    .any(|bad| bad)
}

/// The mains frequency of an AC port. The runner counts phases from time 0, as a sine source
/// without delay and phase does; a deck whose mains does not start like that is refused, one in
/// which it cannot be seen gets a note.
pub(super) fn mains(c: &Ctx<'_>, notes: &mut Vec<String>) -> Result<Option<f64>, Refuse> {
    let Some(f) = c.port.mains else {
        return Ok(None);
    };
    let out = |n: &str| {
        let mut l = c.port.outside.iter().flatten();
        l.any(|o| o.eq_ignore_ascii_case(n))
    };
    let all: Vec<(&str, (f64, f64, f64))> = (c.top.parts.iter())
        .filter(|p| p.name.starts_with('v') && out(&p.name))
        .filter_map(|p| Some((p.name.as_str(), sine(&p.text)?)))
        .collect();
    let of = |s: &(f64, f64, f64)| {
        let turns = s.2 / 360.0;
        (turns - turns.round()).abs() < 1e-3
    };
    let near = |x: f64| (x - f).abs() <= 1e-3 * f;
    // before its delay a source stands still: a test at a phase in that time disturbs nothing
    if let Some((n, s)) = all
        .iter()
        .find(|s| near(s.1.0) && s.1.1.abs() * s.1.0 >= 1e-3)
    {
        return Err(Refuse::Plan(format!(
            "[port.{}] mains: the source {n} starts only after a delay of {} s, and the phases of a \
             test count from time 0; write it without delay, as SINE(0 325 {f})",
            c.port.name, s.1
        )));
    }
    let unread = (c.top.parts.iter())
        .filter(|p| p.name.starts_with('v') && out(&p.name))
        .find(|p| sine(&p.text).is_none() && delay_word(&p.text));
    if let Some(p) = unread {
        return Err(Refuse::Plan(format!(
            "[port.{}] mains: the delay of the source {} cannot be read; the phases of a test count \
             from time 0, so write it without delay, as SINE(0 325 {f})",
            c.port.name, p.name
        )));
    }
    match all.iter().find(|s| near(s.1.0) && of(&s.1)) {
        Some((n, _)) => notes.push(format!(
            "phases count from the zero crossing of {n}, upwards"
        )),
        None if all.iter().any(|s| near(s.1.0)) => {
            return Err(Refuse::Plan(format!(
                "[port.{}] mains: no source outside the board starts at time 0 with phase 0, and \
                 the phases of a test count from there; write one as SINE(0 325 {f})",
                c.port.name
            )));
        }
        None if !all.is_empty() => {
            return Err(Refuse::Plan(format!(
                "[port.{}] mains = {f}, but the source {} has {} Hz",
                c.port.name, all[0].0, all[0].1.0
            )));
        }
        None => notes.push(format!(
            "no sine source is seen among the outside parts: the phases hold if the mains is a \
             sine of {f} Hz that starts at time 0 with phase 0"
        )),
    }
    Ok(Some(f))
}

/// The phases of a test on an AC port, `table` from `fs_emi::standards`.
pub(super) fn phases(
    c: &Ctx<'_>,
    table: &[f64],
    notes: &mut Vec<String>,
) -> Result<Vec<f64>, Refuse> {
    if mains(c, notes)?.is_none() {
        return Ok(Vec::new());
    }
    Ok(table.to_vec())
}

/// Cards that tie `node` to the test ground plane.
pub(super) fn tie_cards(node: &str, name: &str, tie: Plane, cards: &mut Vec<String>) {
    match tie {
        Plane::Direct | Plane::Deck => cards.push(format!("Vemc_{name} {node} {REF} 0")),
        Plane::C(v) => {
            cards.push(format!("Cemc_{name} {node} {REF} {v:e}"));
            cards.push(format!("Remc_{name} {node} {REF} 1g"));
        }
    }
}

#[cfg(test)]
mod test {
    use super::*;

    #[test]
    fn sine_cards() {
        assert_eq!(
            sine("V1 l n SINE(0 325 50 0 0 90) Rser=0.1"),
            Some((50.0, 0.0, 90.0))
        );
        assert_eq!(sine("V1 l n sin ( 0, 325, 60 )"), Some((60.0, 0.0, 0.0)));
        assert_eq!(sine("Vsin a 0 5"), None);
        assert_eq!(sine("V1 l n SINE(0 {va} {f})"), None);
        assert!(delay_word("V1 l n SINE(0 325 50 {a + b})"));
        assert!(!delay_word("V1 l n SINE(0 {va * 2} 50 0)"));
        assert!(!delay_word("V1 l n SINE(0 325 {f})"));
    }
}

//! `preset = "61000-6-1"` in a plan: the tests a product standard asks for
//! ([`fs_emi::standards::product`]) at the ports of the plan.
//!
//! A row whose level says everything becomes a test. The other rows need the user (where a
//! discharge goes, which coupling, which limits): they are listed as left out until the plan has
//! a test of that kind. A test of the plan always wins over the preset's. As long as something is
//! left out the plan does not pass, unless the user takes it out with `leave_out`.

use fs_emi::standards::product::{ALL, Asked, Place, Product, find};

use super::plan::{Plan, Port, Test};
use super::report::eng;
use super::tests;
use crate::study_file::{Data, Entry, Node, Table};

/// Kinds of tests that need nothing but a level.
const BY_LEVEL: [&str; 2] = ["burst", "conducted-rf"];

/// Something a preset asks for that no test of the plan does.
#[derive(Clone, Debug, PartialEq)]
pub struct LeftOut {
    pub preset: &'static str,
    /// The kind of test; empty: all at this place.
    pub kind: &'static str,
    pub place: &'static str,
    pub what: String,
    pub criterion: Option<char>,
    /// When the standard asks for it at all.
    pub when: &'static str,
    pub reason: String,
    /// The plan cannot pass without it.
    pub counts: bool,
}

impl LeftOut {
    pub fn text(&self) -> String {
        let mut o = format!("{}, {}", self.preset, self.place);
        if !self.kind.is_empty() {
            o += &format!(": {} {}", self.kind, self.what);
        }
        if let Some(c) = self.criterion {
            o += &format!(", criterion {c}");
        }
        if !self.when.is_empty() {
            o += &format!(" (for {})", self.when);
        }
        format!("{o}: {}", self.reason)
    }
}

/// The preset `name`, or why there is none.
pub fn known(name: &str) -> Result<&'static Product, String> {
    find(name).ok_or_else(|| {
        let all: Vec<&str> = ALL.iter().map(|p| p.name).collect();
        let why = match name.ends_with("6-4") {
            true => "the numbers of IEC 61000-6-4 are not in fastspice yet",
            false => "there is no such preset",
        };
        format!("{name}: {why}; there are {}", all.join(", "))
    })
}

fn at(place: Place, p: &Port) -> bool {
    match place {
        Place::Enclosure => true,
        Place::Ac => p.kind == "supply" && p.mains.is_some(),
        Place::Dc => p.kind == "supply" && p.mains.is_none(),
        Place::Signal => p.kind != "supply",
    }
}

fn of(t: &Test, p: &Port) -> bool {
    t.ports.as_ref().is_none_or(|l| l.contains(&p.name))
}

/// The level the board has to stand in a test of the plan.
fn needed(t: &Test, p: &Port) -> Option<f64> {
    let table = tests::find(&t.kind).map_or(Vec::new(), |k| k.levels_of(p, t));
    let level = |n| table.iter().find(|l| l.0 == n).map(|l| l.1);
    (t.needed)
        .or(t.levels.last().copied())
        .or(t.level.and_then(level))
}

/// What a test of the plan has and what the row of the preset has instead, when the test looks at
/// less: a PASS of it is none for the standard.
fn narrower(a: &Asked, t: &Test, plan: &Plan) -> Option<(String, String)> {
    let one_sign = || {
        let one = t.signs.as_ref().is_some_and(|s| s.len() == 1);
        one.then(|| ("one polarity".into(), "both".into()))
    };
    match a.kind {
        "burst" => tests::burst::narrower(t, a.rate).or_else(one_sign),
        "conducted-rf" => tests::rf::narrower(t),
        "magnetic-field" => {
            let mains = plan.ports.iter().find(|p| of(t, p)).and_then(|p| p.mains);
            tests::hfield::narrower(t, mains)
        }
        _ => None,
    }
}

/// `rate` as if it were in the plan.
fn rate_key(rate: f64) -> Entry {
    Entry {
        key: "rate".into(),
        line: 0,
        value: Node {
            line: 0,
            data: Data::Num(rate),
        },
    }
}

/// What the criterion letter allows, and what the plan does with it.
fn note(p: &Product, a: &Asked) -> String {
    let c = match a.criterion {
        Some('A') => "A: the device works on during the test",
        Some('B') => {
            "B: the device may be disturbed and comes back by itself; the criteria of the plan \
             hold as they are written, `after` allows it"
        }
        Some('C') => {
            "C: the device may need the user afterwards; the criteria of the plan hold as they \
             are written"
        }
        _ => "none",
    };
    let when = match a.when {
        "" => String::new(),
        w => format!(" for {w}"),
    };
    format!("{} asks for {}{when}, criterion {c}", p.name, a.what)
}

/// The tests of the preset `p` for `plan`, and what is left out.
pub fn expand(p: &'static Product, plan: &Plan, leave_out: &[String]) -> (Vec<Test>, Vec<LeftOut>) {
    let (mut add, mut left) = (Vec::new(), Vec::new());
    for place in Place::ALL {
        let ports: Vec<&Port> = plan.ports.iter().filter(|x| at(place, x)).collect();
        let asks = || p.asks.iter().filter(|a| a.place == place);
        let mut out = |a: Option<&Asked>, reason: String, counts: bool| {
            left.push(LeftOut {
                preset: p.name,
                kind: a.map_or("", |a| a.kind),
                place: place.name(),
                what: a.map_or(String::new(), |a| a.what.into()),
                criterion: a.and_then(|a| a.criterion),
                when: a.map_or("", |a| a.when),
                reason,
                counts,
            });
        };
        if ports.is_empty() {
            if asks().next().is_some() {
                out(None, "the plan has no such port".into(), false);
            }
            continue;
        }
        for a in asks() {
            if leave_out.iter().any(|k| k == a.kind) {
                out(Some(a), "leave_out of the plan".into(), false);
                continue;
            }
            let own: Vec<&Test> = plan.tests.iter().filter(|t| t.kind == a.kind).collect();
            let mut open: Vec<String> = Vec::new();
            let mut said: Vec<&str> = Vec::new();
            for port in &ports {
                let here: Vec<&&Test> = own.iter().filter(|t| of(t, port)).collect();
                let Some(best) = (here.iter()).max_by(|x, y| {
                    let n = |t: &Test| needed(t, port).unwrap_or(0.0);
                    let r = |t: &Test| narrower(a, t, plan).is_none();
                    r(x).cmp(&r(y)).then(n(x).total_cmp(&n(y)))
                }) else {
                    open.push(port.name.clone());
                    continue;
                };
                // one line for a test, however many ports it has
                if said.contains(&best.name.as_str()) {
                    continue;
                }
                if let Some((has, asks)) = narrower(a, best, plan) {
                    said.push(&best.name);
                    let m = format!(
                        "[test.{}] has {has} only at port {}, the preset {asks}",
                        best.name, port.name
                    );
                    out(Some(a), m, true);
                    continue;
                }
                match (a.needed, needed(best, port)) {
                    (Some(n), Some(l)) if l >= n => {}
                    (Some(n), Some(l)) => {
                        said.push(&best.name);
                        let unit = tests::find(&best.kind).map_or("", |k| k.info().unit);
                        let m = format!(
                            "[test.{}] needs {} only at port {}, the preset {}",
                            best.name,
                            eng(l, unit),
                            port.name,
                            eng(n, unit)
                        );
                        out(Some(a), m, true);
                    }
                    _ => {
                        said.push(&best.name);
                        let m = format!(
                            "the plan has [test.{}]; whether it covers this is not compared",
                            best.name
                        );
                        out(Some(a), m, false);
                    }
                }
            }
            // the enclosure is no port: one test of this kind anywhere is the user's choice
            if open.is_empty() || (place == Place::Enclosure && !own.is_empty()) {
                continue;
            }
            match a.needed.filter(|_| BY_LEVEL.contains(&a.kind)) {
                Some(n) if place != Place::Enclosure => {
                    let short = match place {
                        Place::Ac => "ac",
                        Place::Dc => "dc",
                        _ => "signal",
                    };
                    add.push(Test {
                        name: format!("{} {}-{short}", p.name, a.kind),
                        kind: a.kind.into(),
                        ports: Some(open),
                        // the lower ones too: a board can fail at a low level and stand a high one
                        levels: vec![0.25 * n, 0.5 * n, n],
                        level: None,
                        needed: Some(n),
                        search: false,
                        each: false,
                        signs: None,
                        phases: None,
                        pass: None,
                        tail: None,
                        keys: Table(a.rate.map(rate_key).into_iter().collect()),
                        asked: Some(note(p, a)),
                        line: 0,
                    });
                }
                _ => {
                    let m = match place {
                        Place::Enclosure => {
                            "no port stands for it; write it as [test.NAME] where it matters"
                        }
                        _ => "the level alone does not say it; write it as [test.NAME]",
                    };
                    out(Some(a), m.into(), true);
                }
            }
        }
    }
    (add, left)
}

#[cfg(test)]
mod test {
    use super::*;

    /// A generated test has its name from preset, kind and place.
    #[test]
    fn generated_names_are_unique() {
        for p in ALL {
            let mut seen = Vec::new();
            for a in p.asks.iter().filter(|a| BY_LEVEL.contains(&a.kind)) {
                assert!(a.place != Place::Enclosure, "{a:?}");
                let k = (a.kind, a.place);
                assert!(!seen.contains(&k), "{}: {k:?}", p.name);
                seen.push(k);
            }
        }
    }

    /// Rows for ports that only some devices have stand beside the common ones.
    #[test]
    fn special_rows_are_named() {
        for (p, kind, what) in [
            ("61000-6-3", "radiated-emission", "magnetic field"),
            ("cispr35", "surge", "shield"),
            ("cispr14-2", "surge", "shield"),
            ("301489-1", "surge", "10/700 us"),
        ] {
            let mut rows = find(p).unwrap().asks.iter().filter(|a| a.kind == kind);
            assert!(rows.any(|a| a.what.contains(what)), "{p}");
        }
        let note = find("61326-1").unwrap().note;
        assert!(note.contains("connected directly to the mains"), "{note}");
    }

    /// Every kind is one a plan can name.
    #[test]
    fn kinds_are_known() {
        for a in ALL.iter().flat_map(|p| p.asks) {
            assert!(tests::known(a.kind).is_ok(), "{}", a.kind);
        }
        assert!(
            known("61000-6-4")
                .unwrap_err()
                .contains("not in fastspice yet")
        );
        assert!(known("x").unwrap_err().contains("there are 61000-6-1, "));
    }
}

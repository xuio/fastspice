//! Touch current, IEC 60990: the board at a mains of its own, a measuring network from every part that
//! can be touched to the earth of the supply, both polarities, earth and neutral closed and open.
//! The limits are those of the plan (`[pass.NAME] touch = ...`): the standard has none.

use std::sync::Arc;

use fs_emi::standards::iec60990 as std60990;
use fs_libm::{log10, sqrt};

use super::keys::Keys;
use super::settled;
use super::{Ctx, Group, Info, OwnReader, Reader, Refuse, Setup, TestType, Verdict, place};
use crate::emc::deck::{RET, outer, same};
use crate::emc::plan::{positive, text};
use crate::emc::report::{Row, Word};
use crate::emcnet;
use crate::study_file::{Data, Entry, Node, Problems, Table, fields};
use crate::tol::report::short;

pub struct Touch;

static INFO: Info = Info {
    name: "touch-current",
    group: Group::Emission,
    verdict: Verdict::Circuit,
    unit: "",
    standard: std60990::STANDARD,
    summary: "current through a person who touches the board at the mains, against your limit",
    keys: &["voltage", "tolerance", "neutral", "earth", "at"],
};

/// Said with every result.
pub const STRAY: &str = "stray capacitance counts only where the deck has it: without the capacitance \
     between the windings of the transformer the touch current is too LOW";

/// The word in the plan and the network.
const NETS: [(&str, &str); 3] = [
    ("perception", "touch_perception"),
    ("let-go", "touch_letgo"),
    ("unweighted", "touch_unweighted"),
];
/// The earth of the supply.
const EARTH: &str = "emc_earth";
/// Mains periods that are read, and points in each.
const PERIODS: f64 = 3.0;
const POINTS: f64 = 800.0;
/// What changes by less than this part of the smallest limit is at rest.
const STILL: f64 = 1e-3;
/// The rms of narrow spikes was 1.1 % off with the default of 1e-3, 0.05 % with this.
pub const RELTOL: f64 = 1e-4;
/// The margin of next to no current (dB).
const MOST: f64 = 100.0;

/// `[pass.NAME]` with `touch`.
#[derive(Clone, Debug, PartialEq)]
pub struct Limit {
    pub name: String,
    /// Place in [`NETS`].
    net: usize,
    /// A.
    peak: Option<f64>,
    rms: Option<f64>,
}

impl Limit {
    pub fn new(x: &Entry, t: &Table, p: &mut Problems) -> Option<Limit> {
        let name = format!("[pass.{}]", x.key);
        let before = p.list.len();
        fields(&name, &x.value, &["touch", "peak", "rms"], p);
        let get = |k: &str| t.0.iter().find(|f| f.key == k);
        let word = text(get("touch")?, &format!("{name} touch"), p)?;
        let net = NETS.iter().position(|n| n.0 == word);
        if net.is_none() {
            p.at(
                x.line,
                format!("{name} touch: need \"perception\", \"let-go\" or \"unweighted\""),
            );
        }
        let mut num = |k: &str| positive(get(k)?, &format!("{name} {k}"), false, p);
        let (peak, rms) = (num("peak"), num("rms"));
        if p.list.len() == before && peak.is_none() && rms.is_none() {
            p.at(
                x.line,
                format!(
                    "{name}: no limit: give peak or rms in A, from the standard of the product"
                ),
            );
        }
        (p.list.len() == before).then_some(Limit {
            name: x.key.clone(),
            net: net?,
            peak,
            rms,
        })
    }

    /// What is read, its name and the limit.
    fn all(&self) -> impl Iterator<Item = (&'static str, f64)> {
        [("peak", self.peak), ("rms", self.rms)]
            .into_iter()
            .filter_map(|(k, l)| Some((k, l?)))
    }
}

/// One text, not a list.
fn one(k: &Keys<'_>, key: &str, why: &str) -> Result<String, Refuse> {
    match k.texts(key)?.as_deref() {
        Some([s]) => Ok(s.clone()),
        Some(_) => Err(Refuse::Plan(format!("{key}: need one name"))),
        None => Err(Refuse::Plan(format!("{key} is missing: {why}"))),
    }
}

/// `at = ["0", ["out", "0"]]`: a part against the earth of the supply, or two parts.
fn parts(k: &Keys<'_>) -> Result<Vec<(String, Option<String>)>, Refuse> {
    let name = |n: &Node| match &n.data {
        Data::Text(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
        _ => None,
    };
    let item = |n: &Node| match &n.data {
        Data::List(l) if l.len() == 2 => Some((name(&l[0])?, Some(name(&l[1])?))),
        _ => Some((name(n)?, None)),
    };
    let e = k.get("at").ok_or(Refuse::Plan(
        "at is missing: the nodes that can be touched, as [\"0\", \"out\"]; [\"out\", \"0\"] inside the \
         list is a hand on each of two"
            .into(),
    ))?;
    let all: Option<Vec<_>> = match &e.value.data {
        Data::List(l) => l.iter().map(item).collect(),
        _ => item(&e.value).map(|x| vec![x]),
    };
    (all.filter(|l| !l.is_empty())).ok_or(Refuse::Plan(
        "at: need a list of nodes, or pairs of nodes, as [\"0\", [\"out\", \"0\"]]".into(),
    ))
}

impl TestType for Touch {
    fn info(&self) -> &'static Info {
        &INFO
    }

    fn setups(&self, c: &Ctx<'_>) -> Result<Vec<Setup>, Refuse> {
        let bad = |m: String| Err(Refuse::Plan(m));
        let k = Keys(c.test);
        let limits: Vec<Limit> = (c.plan.touch.iter())
            .filter(|l| c.test.pass.as_ref().is_none_or(|p| p.contains(&l.name)))
            .cloned()
            .collect();
        if limits.is_empty() {
            return bad(
                "there is no [pass.NAME] with touch = \"perception\" and a limit. IEC 60990 has the \
                 networks, not the limits: take yours from the standard of the product, such as IEC \
                 62368-1, IEC 60335-1 or IEC 61558-1"
                    .into(),
            );
        }
        let Some(mains) = c.port.mains else {
            return bad(format!(
                "touch current is read at a mains port: give [port.{}] mains = 50",
                c.port.name
            ));
        };
        let volts = (k.nums("voltage", |v| v > 0.0, "volts rms above 0")?).ok_or(Refuse::Plan(
            "voltage is missing: the rated voltage in V rms, for a range both ends".into(),
        ))?;
        let off = (k.nums("tolerance", |v| v > -100.0, "numbers in %")?).ok_or(Refuse::Plan(
            "tolerance is missing: how far the mains is off its rated voltage in %, as the standard of \
             the product says; 0 for none"
                .into(),
        ))?;
        let neutral = one(&k, "neutral", "which wire of the port is the neutral")?;
        let earth = one(&k, "earth", "the node at the protective earth, or \"none\"")?;
        let earth = Some(earth).filter(|e| e != "none");
        let is_earth = |n: &str| earth.as_ref().is_some_and(|e| same(e, n));
        if !c.port.lines().any(|w| same(w, &neutral)) {
            return bad(format!("neutral: {neutral} is no wire of the port"));
        }
        if is_earth(&neutral) {
            return bad(format!("earth and neutral are both {neutral}"));
        }
        let live: Vec<&String> = (c.port.wires.iter())
            .filter(|w| !same(w, &neutral) && !is_earth(w))
            .collect();
        let line = match live[..] {
            [l] => l,
            [] => return bad("the port has no wire beside the neutral and the earth".into()),
            _ => {
                return Err(Refuse::NotYet(
                    "touch current is for one phase and a neutral; the port has more wires".into(),
                ));
            }
        };
        let parts = parts(&k)?;
        let touched = parts.iter().flat_map(|p| [Some(&p.0), p.1.as_ref()]);
        for n in touched.flatten().chain(&earth) {
            if !(c.top.parts.iter()).any(|p| p.nodes.iter().any(|x| same(x, n))) {
                return bad(format!("the deck has no node {n} at the top level"));
            }
            if same(n, line) || same(n, &neutral) {
                return bad(format!("{n} is a wire of the mains, not a part to touch"));
            }
        }
        if (parts.iter()).any(|p| p.1.as_ref().is_some_and(|b| same(&p.0, b))) {
            return bad("at: a node is twice in one pair".into());
        }

        let volts: Vec<f64> = (volts.iter())
            .flat_map(|v| off.iter().map(move |o| v * (1.0 + o / 100.0)))
            .collect();
        let all: Vec<String> = volts.iter().map(|v| format!("{} V", short(*v))).collect();
        let mut notes = vec![
            STRAY.to_string(),
            format!(
                "run at {} and at no other voltage; the worst case can be at the lowest one",
                all.join(", ")
            ),
            "the mains is a source of the test without impedance, its neutral at the earth of the supply; \
             the parts in outside are cut off, so their impedance is not in the result"
                .into(),
            "1 Gohm from node 0 and every open wire to the earth of the supply: up to 1 uA per kV".into(),
            "the limit is yours; what is read is the settled state, not switching on".into(),
        ];
        if earth.is_some() {
            notes.push(
                "an open earth and an open neutral are fault conditions (6.2.2), the exchanged wires are \
                 normal operation"
                    .into(),
            );
        }
        if !c.plan.strays.is_empty() {
            notes.push(
                "[board] strays go to the ground plane of the EMC tests, which is not there: they are no \
                 way to earth here"
                    .into(),
            );
        }
        // what hangs on the outer side has no other way to the rest of the circuit
        let mut always = vec![format!("Remc_zero 0 {EARTH} 1g")];
        let sides = c.port.wires.iter().map(|w| outer(w));
        for (i, n) in sides.chain([RET.into()]).enumerate() {
            always.push(format!("Remc_out{i} {n} {EARTH} 1g"));
        }
        let states: &[(&str, bool, bool)] = match earth {
            Some(_) => &[
                ("earth closed", false, false),
                ("earth open", true, false),
                ("neutral open", false, true),
            ],
            None => &[("no earth", false, false)],
        };
        let ohm = |open: bool| if open { "1g" } else { "1m" };
        let mut out = Vec::new();
        for (a, b) in &parts {
            for (i, (word, net)) in NETS.iter().enumerate() {
                let limits: Vec<Limit> = limits.iter().filter(|l| l.net == i).cloned().collect();
                if limits.is_empty() {
                    continue;
                }
                let to = b.as_deref().unwrap_or(EARTH);
                for v in &volts {
                    for (swap, hot, cold) in [
                        ("", line, &neutral),
                        (", L and N exchanged", &neutral, line),
                    ] {
                        for &(state, no_earth, no_neutral) in states {
                            let mut cards = always.clone();
                            let amp = v * std::f64::consts::SQRT_2;
                            cards.push(format!(
                                "Vemc_mains emc_hot {EARTH} SIN(0 {amp:e} {mains:e})"
                            ));
                            cards.push(format!("Remc_hot emc_hot {hot} 1m"));
                            cards.push(format!("Remc_n {EARTH} {cold} {}", ohm(no_neutral)));
                            if let Some(e) = &earth {
                                cards.push(format!("Remc_pe {e} {EARTH} {}", ohm(no_earth)));
                            }
                            let net = emcnet::find(net).expect("in the catalogue");
                            let nodes = [a.clone(), to.into(), "emc_rx".into()];
                            place(net, "touch", &nodes, "", &mut cards, &mut notes);
                            out.push(Setup {
                                name: format!(
                                    "{a} to {}, {word}, {state}{swap}, {} V",
                                    b.as_deref().unwrap_or("earth"),
                                    short(*v)
                                ),
                                cards,
                                split: true,
                                split_return: true,
                                length: PERIODS / mains,
                                max_step: Some(1.0 / (POINTS * mains)),
                                reader: Reader::Own(Arc::new(Read {
                                    signal: format!("V(emc_rx,{to})/{}", std60990::BODY_RB),
                                    limits: limits.clone(),
                                    mains,
                                })),
                                notes: notes.clone(),
                                ..Setup::default()
                            });
                        }
                    }
                }
            }
        }
        Ok(out)
    }
}

#[derive(Clone, Debug)]
struct Read {
    signal: String,
    limits: Vec<Limit>,
    mains: f64,
}

impl OwnReader for Read {
    fn signals(&self) -> Vec<String> {
        vec![self.signal.clone()]
    }

    fn worst_only(&self) -> bool {
        true
    }

    fn read(&self, t: &[f64], y: &[Vec<f64>]) -> Result<Vec<(String, f64)>, String> {
        let least = (self.limits.iter().flat_map(Limit::all).map(|l| l.1)).fold(1.0, fs_spec::fmin);
        let name = ["the touch current".to_string()];
        let s = settled::find_to(STILL * least, t, &name, y, Some(1.0 / self.mains))?;
        // not what came before `settle`, which may still be a little off
        let last = t.last().copied().unwrap_or(0.0) - PERIODS / self.mains;
        let from = fs_spec::fmax(s.from, last) - 1e-6 / self.mains;
        let (mut peak, mut square, mut n) = (0.0, 0.0, 0.0);
        for m in s.cycles.metrics(t, &y[0]).iter().filter(|m| m.t0 >= from) {
            peak = fs_spec::fmax(peak, fs_spec::fmax(m.max.abs(), m.min.abs()));
            (square, n) = (square + m.rms * m.rms, n + 1.0);
        }
        let rms = sqrt(square / n);
        if !(peak.is_finite() && rms.is_finite() && rms > 0.0) {
            return Err("no touch current can be read".into());
        }
        let v = [("peak", peak), ("rms", rms), ("drift", s.drift)];
        Ok(v.map(|(n, x)| (n.to_string(), x)).to_vec())
    }

    fn rows(&self, values: &[(String, f64)]) -> Vec<Row> {
        let get = |n: &str| values.iter().find(|v| v.0 == n).map(|v| v.1);
        let mut out = Vec::new();
        for l in &self.limits {
            for (kind, limit) in l.all() {
                let other = if kind == "peak" { "rms" } else { "peak" };
                let (Some(x), Some(o)) = (get(kind), get(other)) else {
                    continue;
                };
                let mut r = Row::new(&format!("{} {kind}", l.name));
                r.word = if x <= limit { Word::Pass } else { Word::Fail };
                r.reading = Some(1e3 * x);
                r.limit = Some(1e3 * limit);
                r.unit = "mA".into();
                r.margin_db = Some(fs_spec::fmin(20.0 * log10(limit / x), MOST));
                r.at.push(("also".into(), format!("{:.4} mA {other}", 1e3 * o)));
                settled::doubt(&mut r, get("drift").unwrap_or(0.0), 0.0);
                out.push(r);
            }
        }
        out
    }
}

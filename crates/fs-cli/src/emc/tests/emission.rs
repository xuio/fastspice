//! Conducted emission: the disturbance the board drives into its lines, read with a receiver
//! ([`super::scan`]) and held against the limits the plan names.
//!
//! The limits decide the set-up: they belong to a V-network, a delta network, an asymmetric
//! network, a current probe, a voltage probe or a CDNE ([`With`]).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use fs_emi::LimitClass;
use fs_emi::limits::{self, With};
use fs_emi::standards::cispr16_1_2 as std16;

use super::scan::{Line, ROWS, Scan, bands, needs};
use super::{Ctx, Group, Info, Reader, Refuse, Setup, TestType, Verdict, place};
use crate::emc::deck::{REF, RET, outer};
use crate::emc::plan::{Port, texts};
use crate::emcnet::{self, cm};
use crate::emi;
use crate::study_file::{Data, Entry, Problems, number, number_text};

pub struct Emission;

static INFO: Info = Info {
    name: "conducted-emission",
    group: Group::Emission,
    verdict: Verdict::Circuit,
    unit: "",
    standard: "CISPR 16-2-1",
    summary: "disturbance on the lines of a port, quasi-peak and average against 'limits'",
    keys: &[
        "limits", "period", "every", "length", "to", "rows", "earth", "category",
    ],
};

/// The keys of a test, with messages that name them.
pub struct Keys<'a>(pub &'a Ctx<'a>);

impl<'a> Keys<'a> {
    pub fn get(&self, k: &str) -> Option<&'a Entry> {
        self.0.test.keys.0.iter().find(|e| e.key == k)
    }
    /// A number above 0.
    pub fn number(&self, k: &str) -> Result<Option<f64>, Refuse> {
        let Some(e) = self.get(k) else {
            return Ok(None);
        };
        (number(&e.value).filter(|v| *v > 0.0 && v.is_finite()))
            .map(Some)
            .ok_or_else(|| Refuse::Plan(format!("{k}: need a number above 0")))
    }
    pub fn text(&self, k: &str) -> Result<Option<&'a str>, Refuse> {
        match self.get(k).map(|e| &e.value.data) {
            None => Ok(None),
            Some(Data::Text(s)) if !s.trim().is_empty() => Ok(Some(s.trim())),
            Some(_) => Err(Refuse::Plan(format!("{k}: need a text in quotes"))),
        }
    }
    pub fn rows(&self) -> Result<usize, Refuse> {
        match self.number("rows")? {
            None => Ok(ROWS),
            Some(n) if n.fract() == 0.0 && n <= 100.0 => Ok(n as usize),
            Some(_) => Err(Refuse::Plan(
                "rows: need a whole number from 1 to 100".into(),
            )),
        }
    }
    /// Seconds after which the disturbance repeats: the key, or the mains.
    pub fn period(&self) -> Result<Option<f64>, Refuse> {
        let own = self.number("period")?;
        if let (Some(p), Some(f)) = (own, self.0.port.mains) {
            let n = p * f;
            if n < 1.0 - 1e-9 || (n - n.round()).abs() > 1e-6 * n {
                return Err(Refuse::Plan(format!(
                    "period: the port has mains = {f}, so it has to be whole periods of the mains"
                )));
            }
        }
        Ok(own.or(self.0.port.mains.map(|f| 1.0 / f)))
    }
    /// Limits of the user: the rows themselves, or a file; `None`: `limits` has another name.
    fn own(&self, fits: impl Fn(With) -> bool) -> Result<Option<LimitClass>, Refuse> {
        let Some(e) = self.get("limits") else {
            return Ok(None);
        };
        let own = match &e.value.data {
            Data::List(_) => {
                let mut p = Problems::new("");
                let rows = texts(e, "limits", &mut p);
                p.check().map_err(|p| Refuse::Plan(p.to_string()))?;
                let name = format!("limits of [test.{}]", self.0.test.name);
                limits::own(&name, rows.iter().map(String::as_str), number_text, true)
            }
            Data::Text(s) => match own_file(&self.0.plan.dir, s) {
                Some(f) => emi::own_limits(&f, true),
                None => return Ok(None),
            },
            _ => return Ok(None),
        };
        let own = own.map_err(Refuse::Plan)?;
        match fits(own.with()) {
            true => Ok(Some(own)),
            false => Err(Refuse::Plan(format!(
                "{}: limits in {} are not for this test",
                own.id(),
                own.unit()
            ))),
        }
    }
    /// Limits of a test that is not conducted emission.
    pub fn table(&self, with: With) -> Result<LimitClass, Refuse> {
        if let Some(l) = self.own(|w| w == with)? {
            return Ok(l);
        }
        let mut all: Vec<&str> = (limits::all().filter(|t| t.with == with))
            .map(|t| t.id)
            .collect();
        // one entry per distance
        all.dedup();
        let name = self.text("limits")?.ok_or(Refuse::Plan(format!(
            "limits is missing: what the readings are held against, as \"{}\"",
            all[0]
        )))?;
        match limits::find(name) {
            Some(t) if t.with == with => Ok(LimitClass::Table(t)),
            _ => Err(match limits::missing(name) {
                Some(m) => Refuse::NotYet(m.into()),
                None => Refuse::Plan(format!(
                    "limits: {name} is not for this test; there are {}",
                    all.join(", ")
                )),
            }),
        }
    }
    /// The limits by their name.
    pub fn limits(&self) -> Result<LimitClass, Refuse> {
        if let Some(l) = self.own(|w| !matches!(w, With::Clamp | With::Antenna))? {
            return Ok(l);
        }
        let name = self.text("limits")?.ok_or(Refuse::Plan(
            "limits is missing: what the readings are held against, as \"cispr32b\"".into(),
        ))?;
        if let Some(l) = LimitClass::parse(name) {
            return Ok(l);
        }
        if let Some(m) = limits::missing(name) {
            return Err(Refuse::NotYet(m.into()));
        }
        if let Some(t) = limits::find(name) {
            let test = match t.with {
                With::Clamp => "disturbance-power",
                _ => "radiated-emission",
            };
            return Err(Refuse::Plan(format!(
                "limits {name}: they are for a test of the type {test}"
            )));
        }
        let all: Vec<&str> = ["cispr32a", "cispr32b", "iec61000-6-3-lf"]
            .into_iter()
            .chain((limits::all().map(|t| t.id)).filter(|n| LimitClass::parse(n).is_some()))
            .collect();
        Err(Refuse::Plan(
            match crate::cli::suggest(name, all.iter().copied()) {
                Some(s) => format!("limits: unknown {name}; did you mean {s}?"),
                None => format!("limits: unknown {name}; there are {}", all.join(", ")),
            },
        ))
    }
}

/// The file that `limits` of a plan in `dir` names; no built-in name has a dot.
pub fn own_file(dir: &Path, limits: &str) -> Option<PathBuf> {
    limits.contains('.').then(|| dir.join(limits.trim()))
}

fn ground(n: &str) -> bool {
    n == "0" || n.eq_ignore_ascii_case("gnd")
}

/// The return of the port is the ground plane itself, so it is no line of its own.
pub fn return_is_plane(c: &Ctx<'_>) -> bool {
    super::keys::on_plane(c, &c.port.ret)
}

/// The lines of the port: board side, outer side.
pub fn lines(c: &Ctx<'_>) -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = (c.port.wires.iter())
        .map(|w| (w.clone(), outer(w)))
        .collect();
    if !return_is_plane(c) {
        v.push((c.port.ret.clone(), RET.into()));
    }
    v
}

/// A 0 V source in every line on the board side, for its current: the nodes behind them and the
/// currents (out of the network into the board).
pub fn ammeters(lines: &[(String, String)], cards: &mut Vec<String>) -> (Vec<String>, Vec<String>) {
    let node = |k: usize| format!("emc_e{k}");
    for (k, l) in lines.iter().enumerate() {
        cards.push(format!("Vemc_a{} {} {} 0", k + 1, node(k + 1), l.0));
    }
    (1..=lines.len())
        .map(|k| (node(k), format!("I(Vemc_a{k})")))
        .unzip()
}

/// The protective earth of a mains port goes straight to the ground plane.
pub fn earth(c: &Ctx<'_>, k: &Keys<'_>, cards: &mut Vec<String>) -> Result<(), Refuse> {
    let node = match k.text("earth")? {
        Some("none") => return Ok(()),
        Some(n) => n,
        None if c.port.mains.is_some() => {
            return Err(Refuse::Plan(
                "earth is missing: the node of the board that the protective earth is connected \
                 to, or \"none\" for equipment without one. It decides the common mode"
                    .into(),
            ));
        }
        None => return Ok(()),
    };
    let there = |x: &String| x.eq_ignore_ascii_case(node) || (ground(x) && ground(node));
    if !c.top.parts.iter().any(|p| p.nodes.iter().any(there)) {
        return Err(Refuse::Plan(format!("earth: the deck has no node {node}")));
    }
    if c.port.lines().any(there) {
        return Err(Refuse::Plan(format!(
            "earth: {node} is a line of the port, not the protective earth"
        )));
    }
    if !super::keys::on_plane(c, node) {
        cards.push(format!("Remc_earth {node} {REF} 1m"));
    }
    Ok(())
}

/// Whether the kind of the port goes with the network.
fn kind(port: &Port, with: With, name: &str) -> Result<(), Refuse> {
    let supply = port.kind == "supply";
    let (ok, need) = match with {
        With::Lisn | With::Delta => (supply, "supply"),
        With::Aan | With::CurrentProbe => (!supply, "signal or telecom"),
        _ => (true, ""),
    };
    if ok {
        return Ok(());
    }
    Err(Refuse::Plan(format!(
        "limits {name} are for a {need} port, and [port.{}] has kind = \"{}\"",
        port.name, port.kind
    )))
}

/// The key `every`, with the `length` that holds the event.
fn every(k: &Keys<'_>) -> Result<Option<(f64, f64)>, Refuse> {
    let Some(t) = k.number("every")? else {
        return Ok(None);
    };
    let no = |why: &str| Err(Refuse::Plan(format!("every: {why}")));
    if k.0.port.mains.is_some() {
        return no(
            "not for a port with mains yet: between two events the mains goes on, with its own \
                   pulses. Simulate the whole time and give it as period",
        );
    }
    match k.number("length")? {
        None => no(
            "give length too: the last part of the run, which holds the event once, a rest \
                    before it and a longer one after it",
        ),
        Some(l) if t <= l => no("not longer than length: then the run holds all of it, use period"),
        Some(l) => Ok(Some((t, l))),
    }
}

impl TestType for Emission {
    fn info(&self) -> &'static Info {
        &INFO
    }

    fn setups(&self, c: &Ctx<'_>) -> Result<Vec<Setup>, Refuse> {
        let k = Keys(c);
        let limits = k.limits()?;
        let with = limits.with();
        kind(c.port, with, limits.id())?;
        let period = k.period()?;
        let every = every(&k)?;
        let top = k.number("to")?.unwrap_or(f64::INFINITY);
        if bands(limits, top).is_empty() {
            return Err(Refuse::Plan(
                "to: there is no limit up to this frequency".into(),
            ));
        }
        if k.get("category").is_some() && with != With::Aan {
            return Err(Refuse::Plan(
                "category: only for limits with an asymmetric network".into(),
            ));
        }
        let (mut cards, mut notes) = (Vec::new(), Vec::new());
        let rx = |k: usize| format!("V(emc_rx{k},{REF})");
        let all = lines(c);
        let n = all.len();
        // board side, outer side
        let side = |eut: Vec<String>, far: &[(String, String)], rx: usize| -> Vec<String> {
            (eut.into_iter())
                .chain(far.iter().map(|l| l.1.clone()))
                .chain([REF.to_string()])
                .chain((1..=rx).map(|k| format!("emc_rx{k}")))
                .collect()
        };
        let none = |what: String| Refuse::NotYet(format!("{what} is not available yet"));
        let mut pair = None;
        let mut probes: Vec<(String, Vec<String>)> = Vec::new();
        let mut split_return = !return_is_plane(c);
        let mut split = true;
        let settled;
        let read: Vec<Line>;
        match with {
            With::Lisn => {
                let net = emcnet::find(&format!("lisn_50u_{n}"))
                    .ok_or_else(|| none(format!("a V-network for {n} lines")))?;
                let (eut, i) = ammeters(&all, &mut cards);
                settled = i;
                place(net, "lisn", &side(eut, &all, n), "", &mut cards, &mut notes);
                read = (all.iter().enumerate())
                    .map(|(i, l)| Line::new(&l.0, rx(i + 1)))
                    .collect();
                pair = (n == 2).then_some((0, 1));
                if !split_return {
                    notes.push(
                        "the return is the ground plane: only the other lines are measured".into(),
                    );
                }
                if c.port.mains.is_some() && split_return {
                    cards.push(format!("Remc_neutral {RET} {REF} 1m"));
                    notes.push(format!(
                        "the return {} is the neutral: it is earthed behind the network",
                        c.port.ret
                    ));
                }
            }
            With::Delta => {
                if n != 2 {
                    return Err(Refuse::Plan(format!(
                        "limits {}: the delta network needs one wire and a return that is not the \
                         ground plane; this port has {n} lines",
                        limits.id()
                    )));
                }
                let net = emcnet::find("lisn_delta").ok_or_else(|| none("lisn_delta".into()))?;
                let (eut, i) = ammeters(&all, &mut cards);
                settled = i;
                place(
                    net,
                    "delta",
                    &side(eut, &all, 2),
                    "",
                    &mut cards,
                    &mut notes,
                );
                read = vec![
                    Line::new("common mode", rx(1)),
                    Line::new("differential mode", rx(2)),
                ];
            }
            With::Aan => {
                let cat = match k.number("category")? {
                    Some(v) if [3.0, 5.0, 6.0].contains(&v) => v,
                    Some(_) => return Err(Refuse::Plan("category: need 3, 5 or 6".into())),
                    None => {
                        return Err(Refuse::Plan(
                            "category is missing: the cable is of category 3, 5 or 6. It decides \
                             how much of the signal becomes common mode"
                                .into(),
                        ));
                    }
                };
                // the pairs only: a cable with a return or a screen is measured with the probe
                let pairs = &all[..c.port.wires.len()];
                let name = format!("aan_{}_cat{cat}", pairs.len());
                let net = emcnet::find(&name).ok_or_else(|| {
                    Refuse::NotYet(format!(
                        "the asymmetric network is for 1, 2 or 4 balanced pairs, not for {} wires; \
                         limits for the current (\"...-telecom-current\") take any cable",
                        pairs.len()
                    ))
                })?;
                let (eut, i) = ammeters(pairs, &mut cards);
                settled = i;
                place(net, "aan", &side(eut, pairs, 1), "", &mut cards, &mut notes);
                if split_return {
                    cards.push(format!("Remc_far {RET} {REF} 1m"));
                    notes.push(
                        "the return is not a wire of the cable: the ground of the other device is \
                         tied to the ground plane"
                            .into(),
                    );
                }
                read = vec![Line::new("common mode", rx(1))];
            }
            With::CurrentProbe | With::Cdne => {
                if !split_return && !c.port.alone() {
                    return Err(Refuse::Plan(format!(
                        "limits {}: the board is tied to the ground plane (plane = \"direct\"), so \
                         its cable has no common mode; give plane = {{ C = \"20p\" }}",
                        limits.id()
                    )));
                }
                let (ohm, open): (f64, &'static [&'static str]) = match with {
                    With::Cdne => (std16::CDNE_ZCM, &[]),
                    _ => (std16::PROBE_ZCM_OWN, &["PROBE_ZCM_OWN"]),
                };
                let net = cm::resistor(n, ohm, std16::STANDARD, open);
                let (eut, i) = ammeters(&all, &mut cards);
                settled = i;
                place(
                    &net,
                    "cable",
                    &side(eut, &all, 1),
                    "",
                    &mut cards,
                    &mut notes,
                );
                read = vec![Line::new(
                    "common mode",
                    match with {
                        With::Cdne => rx(1),
                        _ => format!("{}/{ohm}", rx(1)),
                    },
                )];
                notes.push(
                    "the common mode of all lines together; the other device floats behind a \
                     common-mode choke"
                        .into(),
                );
            }
            With::VoltageProbe => {
                (split, split_return) = (false, false);
                let ohm = std16::VPROBE_R;
                // 10 nF: 0.02 dB at 150 kHz, and settled after some 10 us
                let probe = |w: &String| {
                    vec![
                        format!("Cemc_probe1 {w} emc_rx1 10n"),
                        format!("Remc_probe1 emc_rx1 {REF} {ohm}"),
                    ]
                };
                let wires = &c.port.wires;
                cards = probe(&wires[0]);
                // one probe that goes from wire to wire: all at once would be N of them in parallel
                // for what the wires have in common
                if wires.len() > 1 {
                    probes = wires.iter().map(|w| (w.clone(), probe(w))).collect();
                    notes.push("one probe, one wire after the other".into());
                }
                read = vec![Line::new(&wires[0], rx(1))];
                settled = vec![rx(1)];
            }
            With::Clamp | With::Antenna => {
                return Err(Refuse::Plan(format!(
                    "limits {}: not for this test",
                    limits.id()
                )));
            }
        }
        earth(c, &k, &mut cards)?;
        let homes = |id: &str| matches!(id, "cispr32b" | "cispr11b") || id.starts_with("cispr14-1");
        if c.port.mains.is_some() && homes(limits.id()) && limits.range().0 > 149e3 {
            notes.push(
                "limits below 150 kHz: IEC 61000-6-3:2026 has them from 9 kHz on, for products \
                 without an emission standard of their own (a test with limits = \"iec61000-6-3\")"
                    .into(),
            );
        }
        let (long, step) = needs(limits, top, period);
        let what = (limits.own()).map_or("quasi-peak and average, ", |_| "");
        notes.push(format!(
            "limits: {}; {what}the highest readings of all lines",
            limits.label()
        ));
        let mut whole = Setup {
            cards,
            split,
            split_return,
            plane: true,
            length: k.number("length")?.unwrap_or(long),
            max_step: Some(step),
            notes,
            ..Setup::default()
        };
        let rows = k.rows()?;
        if let Some((t, _)) = every {
            whole.notes.push(fs_emi::rare::note(t));
        }
        let scan = |lines: Vec<Line>, settled: Vec<String>| {
            Reader::Own(Arc::new(Scan {
                lines,
                pair,
                settled,
                period,
                every,
                limits,
                shift: 0.0,
                unit: limits.unit(),
                top,
                curves: 0,
                rows,
                ranges: !c.plan.variants.is_empty(),
            }))
        };
        if probes.is_empty() {
            return Ok(vec![Setup {
                reader: scan(read, settled),
                ..whole
            }]);
        }
        // the cards of the first probe stand in front of the others
        let first = probes[0].1.len();
        Ok((probes.into_iter())
            .map(|(w, probe)| Setup {
                name: format!("probe at {w}"),
                cards: [&probe[..], &whole.cards[first..]].concat(),
                reader: scan(vec![Line::new(&w, rx(1))], settled.clone()),
                ..whole.clone()
            })
            .collect())
    }
}

/// Every class has a limit at the lowest frequency of its range.
#[cfg(test)]
#[test]
fn limits_start_where_they_say() {
    for t in limits::all() {
        if let Some(c) = LimitClass::parse(t.id) {
            assert!(fs_emi::limit_at(c, c.range().0).is_some(), "{}", t.id);
            assert!(!bands(c, f64::INFINITY).is_empty(), "{}", t.id);
        }
    }
}

//! The linear network of an emission run and the sources in it, for [`super::explain`].
//!
//! Every part that is not linear leaves the circuit; what it did in the recorded run is put back as
//! sources ([`fs_analysis::noisepath`]): at the end that moves more its recorded voltage, at the
//! others its recorded currents. A part that is linear in this run (a diode that always conducts)
//! stays as a conductance and a capacitance. What a source does alone is one small `.ac` run.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use fs_analysis::noisepath::{self, Edge, Phasor, Window};
use fs_analysis::noisewhen::{Curve, Drive};
use fs_ir::{
    Circuit, GROUND, InstFlags, InstKind, Instance, Param, Source, Unknown, UnknownKind, Value,
};
use fs_libm::atan2;
use fs_spec::SpecVersion;

use super::deck::ideal;
use super::peaks::{Form, small};
use crate::engine::Caches;

/// Ties a node to ground that only a removed part held at a voltage (ohm).
const LEAK: f64 = 1e12;
/// In series with a recorded voltage: beside a coil it would be a short for DC (ohm).
const TIE: f64 = 1e-6;
/// Voltages of a run are this close (part of their value): below it a voltage across a part that
/// always conducts says nothing.
const DIGITS: f64 = 1e-5;
/// More parts than this are not opened one by one.
const MOST_PARTS: usize = 300;

/// A pin of a part, with the column of the current into it and its sign.
struct Pin {
    node: usize,
    column: String,
    sign: f64,
}

/// A part that is not linear, or a source that changes with time.
struct Active {
    inst: usize,
    pins: Vec<Pin>,
}

/// A circuit and what has to be recorded of it.
pub struct Circuitry {
    c: Circuit,
    /// Of every unknown, as in the results.
    names: Vec<String>,
    active: Vec<Active>,
}

/// The parts that stay; the rest is replaced by its recorded currents.
pub(crate) fn linear(k: InstKind) -> bool {
    use InstKind as K;
    matches!(
        k,
        K::Resistor
            | K::Capacitor
            | K::CapRser
            | K::Inductor
            | K::Mutual
            | K::Vsource
            | K::BehavioralV
            | K::Vcvs
            | K::Vccs
            | K::Cccs
            | K::Ccvs
            | K::Laplace
            | K::TLine
            | K::Ltra
            | K::LossyLine
            | K::SParam
    )
}

/// The voltage between its first two terminals is given, not a result.
pub(super) fn stiff(x: &Instance) -> bool {
    ideal(x.kind) || (x.kind == InstKind::Laplace && x.branch.is_some())
}

/// The two pins the main current of a transistor or a part with two pins goes through.
fn main_pins(k: InstKind, pins: usize) -> Option<[usize; 2]> {
    use InstKind as K;
    match k {
        K::Mos1
        | K::Mos2
        | K::Mos3
        | K::Bsim3
        | K::Bsim4
        | K::Vdmos
        | K::Jfet
        | K::Igbt
        | K::Bjt => Some([0, 2]),
        _ => (pins == 2).then_some([0, 1]),
    }
}

/// `X1` for `x1.m3`: the part of the deck it is inside of.
pub(super) fn outer(name: &str) -> Option<&str> {
    name.split_once('.').map(|x| x.0)
}

/// The name as people write it: `Rsn` for `rsn`.
pub fn title(name: &str) -> String {
    let (first, rest) = name.split_at_checked(1).unwrap_or((name, ""));
    first.to_ascii_uppercase() + rest
}

impl Circuitry {
    pub fn new(c: Circuit) -> Circuitry {
        let names = fs_core::node_names(&c);
        let mut active = Vec::new();
        for (inst, (x, pins)) in (c.instances.iter())
            .zip(fs_core::terminal_currents(&c))
            .enumerate()
        {
            let still = x.source.as_ref().is_some_and(|s| s.wave.is_none());
            let varies = matches!(x.kind, InstKind::Vsource | InstKind::Isource) && !still;
            if (linear(x.kind) && !varies && x.kind != InstKind::BehavioralV) || still {
                continue;
            }
            let pins = (pins.into_iter())
                .map(|(t, column)| {
                    let (column, sign) = column.unwrap_or((String::new(), 1.0));
                    let node = x.terminals[t] as usize;
                    Pin { node, column, sign }
                })
                .collect();
            active.push(Active { inst, pins });
        }
        Circuitry { c, names, active }
    }

    /// The columns a run has to give for [`Network::new`].
    pub fn columns(&self) -> Vec<String> {
        let pins = || self.active.iter().flat_map(|a| &a.pins);
        let volts = (pins().map(|p| p.node)).map(|n| self.volt(n));
        let mut v: Vec<String> = volts.chain(pins().map(|p| p.column.clone())).collect();
        v.retain(|n| !n.is_empty() && n != "V(0)");
        v.sort();
        v.dedup();
        v
    }

    fn volt(&self, node: usize) -> String {
        format!("V({})", self.names[node])
    }

    /// For every node one of the nodes tied to it by given voltages; those tied to ground: 0.
    fn tied(&self) -> Vec<usize> {
        let mut to: Vec<usize> = (0..self.c.unknowns.len()).collect();
        for x in self.c.instances.iter().filter(|x| stiff(x)) {
            let [a, b] = [0, 1].map(|k| to[x.terminals[k] as usize]);
            let (low, high) = (a.min(b), a.max(b));
            to.iter_mut().filter(|t| **t == high).for_each(|t| *t = low);
        }
        to
    }
}

/// What makes noise.
#[derive(Clone, Debug)]
pub struct Noise {
    /// "switch node sw (S1, D1)", "current of S1", "inside X1", "source V2".
    pub name: String,
    /// Every element that stands for it, with its size in this run.
    drive: Vec<(usize, Phasor)>,
    /// What each of them does over the last two periods; empty: what a fit leaves.
    curves: Vec<Curve>,
    /// Where it enters: also ground, for a current that comes back there.
    pub nodes: Vec<usize>,
    /// The parts it stands for (places in the circuit).
    pub parts: Vec<usize>,
    /// A node held at diodes only, or the current of one.
    pub diodes: bool,
}

/// The parts on the way of a source, and those that hold it back.
pub type Ways = (Vec<usize>, Vec<usize>);

/// How a linear part is taken out of the network.
#[derive(Clone, Copy, Debug)]
enum Open {
    /// By a break at its first terminal.
    Break,
    /// This value becomes 0.
    Zero(&'static str),
    /// The conductance at this place and the capacitance after it, of a part that is linear in this run.
    Both(usize),
    /// Not at all: a source of 0 V, a supply.
    Never,
}

/// A linear part from one node to another.
#[derive(Clone, Copy, Debug)]
struct Part {
    inst: usize,
    ends: [usize; 2],
    open: Open,
}

/// One part more in the network ([`Network::with_more`]).
#[derive(Clone, Copy, Debug)]
pub enum More {
    Nothing,
    /// A capacitance (F) between two nodes.
    Across([usize; 2], f64),
    /// An inductance (H) in series with the part at this place in the circuit.
    InSeries(usize, f64),
}

/// The network with its sources.
pub struct Network {
    c: Circuit,
    names: Vec<String>,
    pub noise: Vec<Noise>,
    parts: Vec<Part>,
    /// Line of the current into the pins of every part that is not linear: (place, node, size).
    pins: Vec<(usize, usize, f64)>,
    tied: Vec<usize>,
    /// What is read, at this frequency.
    forms: Vec<Form>,
    f: f64,
    spec: SpecVersion,
    caches: Caches,
    /// Parts that report no current: what they do is missing in the sum.
    pub unseen: Vec<String>,
}

fn value(key: &str, v: f64) -> Param {
    Param {
        key: key.into(),
        value: Value::Num(v),
    }
}

pub(crate) fn element(name: &str, kind: InstKind, nodes: &[usize], v: f64) -> Instance {
    Instance {
        name: name.into(),
        kind,
        terminals: nodes.iter().map(|n| *n as u32).collect(),
        branch: None,
        model: None,
        params: vec![value("value", v)],
        controls: Vec::new(),
        source: None,
        laplace: None,
        m: 1.0,
        temp: None,
        flags: InstFlags::default(),
        loc: None,
    }
}

/// A part of our own at the end of the list.
pub(super) fn add(c: &mut Circuit, kind: InstKind, nodes: &[usize], v: f64) {
    let name = format!("emc_n{}", c.instances.len());
    c.instances.push(element(&name, kind, nodes, v));
}

/// A source without a value: only `.ac` drives it.
fn source(kind: InstKind, k: usize, nodes: &[usize]) -> Instance {
    let mut x = element(&format!("emc_n{k}"), kind, nodes, 0.0);
    x.params.clear();
    x.source = quiet();
    x
}

pub(super) fn quiet() -> Option<Source> {
    Some(Source {
        dc: Some(0.0),
        ac: None,
        wave: None,
    })
}

pub(super) fn unknown(c: &mut Circuit, kind: UnknownKind) -> usize {
    let name = format!("emc_n{}", c.unknowns.len()).as_str().into();
    c.unknowns.push(Unknown { name, kind });
    c.unknowns.len() - 1
}

/// The line at `f` and the curve of every recorded column.
struct Recorded<'a> {
    w: &'a Window<'a>,
    f: f64,
    cols: HashMap<String, &'a [f64]>,
    zero: Vec<f64>,
}

impl Recorded<'_> {
    fn curve(&self, name: &str) -> Result<&[f64], String> {
        (self.cols.get(&name.to_ascii_lowercase()).copied())
            .filter(|y| y.len() == self.zero.len() && y.iter().all(|y| y.is_finite()))
            .ok_or_else(|| format!("{name} is not recorded"))
    }
    fn volt(&self, b: &Circuitry, node: usize) -> Result<&[f64], String> {
        match node {
            0 => Ok(&self.zero),
            n => self.curve(&b.volt(n)),
        }
    }
    /// `None`: this part does not report it.
    fn current(&self, p: &Pin) -> Option<Vec<f64>> {
        let y = self.curve(&p.column).ok()?;
        Some(y.iter().map(|y| y * p.sign).collect())
    }
    fn line(&self, y: &[f64]) -> Phasor {
        self.w.line(y, self.f)
    }
}

/// The parts between two nodes that stay as they are.
fn linear_parts(c: &Circuit) -> Vec<Part> {
    use InstKind as K;
    let of = |i: usize, k: usize| c.instances[i].terminals[k] as usize;
    let mut all = Vec::new();
    for (inst, x) in c.instances.iter().enumerate().filter(|x| linear(x.1.kind)) {
        let at = |k: usize| of(inst, k);
        let mut add = |ends: [usize; 2], open: Open| all.push(Part { inst, ends, open });
        let value = Open::Zero("value");
        match x.kind {
            K::Vsource | K::BehavioralV => add([at(0), at(1)], Open::Never),
            K::Resistor | K::Capacitor | K::CapRser | K::Inductor => {
                add([at(0), at(1)], Open::Break);
            }
            K::Mutual => {
                for w in x.controls.windows(2) {
                    let ends = [w[0], w[1]].map(|i| of(i as usize, 0));
                    add(ends, Open::Zero("k"));
                }
            }
            K::Vcvs | K::Vccs => add([at(2), at(0)], value),
            K::Cccs | K::Ccvs => add([of(x.controls[0] as usize, 0), at(0)], value),
            K::TLine | K::Ltra | K::SParam => {
                for k in (2..x.terminals.len()).step_by(2) {
                    add([at(0), at(k)], Open::Break);
                }
            }
            K::LossyLine => {
                let n = x.terminals.len() / 2;
                (0..n - 1).for_each(|k| add([at(k), at(n + k)], Open::Break));
            }
            _ => {}
        }
    }
    all
}

impl Network {
    /// `cols`: the columns of [`Circuitry::columns`] over the time of `w`.
    pub fn new(
        b: Circuitry,
        w: &Window<'_>,
        f: f64,
        cols: &[(String, Vec<f64>)],
        (forms, spec): (Vec<Form>, SpecVersion),
    ) -> Result<Network, String> {
        let rec = Recorded {
            w,
            f,
            cols: (cols.iter())
                .map(|(n, y)| (n.to_ascii_lowercase(), &y[..]))
                .collect(),
            zero: vec![0.0; cols.first().map_or(0, |c| c.1.len())],
        };
        let tied = b.tied();
        let omega = 2.0 * std::f64::consts::PI * f;
        // what goes into a part: (part, pin, current as recorded)
        let mut flow: Vec<(usize, &Pin, Phasor, Curve)> = Vec::new();
        let (mut pins, mut fits) = (Vec::new(), Vec::new());
        // held nodes, by what they are tied to
        let mut held: BTreeMap<usize, usize> = BTreeMap::new();
        let mut switching: Vec<&Active> = Vec::new();
        let (mut volts, mut unseen) = (Vec::new(), Vec::new());
        for a in &b.active {
            let x = &b.c.instances[a.inst];
            let currents: Vec<Vec<f64>> = (a.pins.iter())
                .map(|p| {
                    rec.current(p).unwrap_or_else(|| {
                        unseen.push(title(&x.name));
                        rec.zero.clone()
                    })
                })
                .collect();
            let mut lines: Vec<Phasor> = currents.iter().map(|i| rec.line(i)).collect();
            (a.pins.iter().zip(&lines)).for_each(|(p, i)| pins.push((a.inst, p.node, i.size())));
            if stiff(x) {
                let [p, n] = [0, 1].map(|k| rec.volt(&b, x.terminals[k] as usize));
                let v: Vec<f64> = p?.iter().zip(n?).map(|(a, b)| a - b).collect();
                volts.push((a.inst, rec.line(&v), w.curve(&v)));
                continue;
            }
            let curve = |p: &Pin| rec.curve(&p.column).map_or(Vec::new(), |i| w.curve(i));
            let mut curves: Vec<Curve> = a.pins.iter().map(curve).collect();
            if x.kind != InstKind::Isource {
                let main = main_pins(x.kind, a.pins.len());
                let fit = match main {
                    None => None,
                    Some([p, q]) => {
                        let [vp, vq] = [p, q].map(|k| rec.volt(&b, a.pins[k].node));
                        let (vp, vq) = (vp?, vq?);
                        let across: Vec<f64> = vp.iter().zip(vq).map(|(a, b)| a - b).collect();
                        let mut fit = w.fit(&across, &currents[p]);
                        let mut v = rec.line(&across);
                        // v = r i: when what is left is but the last digits of the two voltages
                        let back = w.fit(&currents[p], &across);
                        let level = vp.iter().fold(0.0, |m, v| fs_spec::fmax(m, v.abs()));
                        let left = back.rest * w.swing(&across) * w.swing(&across);
                        if !fit.linear() && back.g > 0.0 && left <= DIGITS * DIGITS * level * level
                        {
                            v = lines[p].scaled(back.g);
                            (fit.g, fit.c, fit.rest) = (1.0 / back.g, 0.0, 0.0);
                        }
                        fit.linear().then_some((fit, [p, q], v))
                    }
                };
                if let Some((fit, [p, q], v)) = fit {
                    // what the fit leaves stays a source, and so does the current of a gate
                    let i = v.times(Phasor::new(fit.g, omega * fit.c));
                    lines[p] = lines[p].minus(i);
                    lines[q] = lines[q].plus(i);
                    curves.iter_mut().for_each(Vec::clear);
                    fits.push((a.inst, [p, q].map(|k| a.pins[k].node), fit));
                } else {
                    let ends = main.map_or((0..a.pins.len()).collect(), |m| m.to_vec());
                    let mut most: Option<(usize, f64)> = None;
                    for node in ends.into_iter().map(|k| a.pins[k].node) {
                        let s = w.swing(rec.volt(&b, node)?);
                        if tied[node] != 0 && s > most.map_or(0.0, |m| m.1) {
                            most = Some((node, s));
                        }
                    }
                    if let Some((node, _)) = most {
                        held.entry(tied[node]).or_insert(node);
                    }
                    switching.push(a);
                }
            }
            for ((p, i), c) in a.pins.iter().zip(&lines).zip(curves) {
                flow.push((a.inst, p, i.scaled(p.sign), c));
            }
        }
        // with the parts that hold them
        let by = |root: usize| {
            let there = |a: &&&Active| a.pins.iter().any(|p| tied[p.node] == root);
            switching.iter().filter(there).map(|a| a.inst).collect()
        };
        let held = (held.into_iter())
            .map(|(root, node)| (root, (node, by(root))))
            .collect();
        let mut c = b.c.clone();
        // nothing but the network
        c.ic.clear();
        c.nodeset.clear();
        c.ic_implied.clear();
        c.ports.clear();
        c.pins.clear();
        c.out_order.clear();
        let mut parts = linear_parts(&c);
        for x in &mut c.instances {
            if x.kind == InstKind::BehavioralV {
                x.kind = InstKind::Vsource;
                x.params.clear();
            }
            if x.kind == InstKind::Vsource {
                x.source = quiet();
            }
            let coils = |i: &u32| b.c.instances[*i as usize].kind == InstKind::FluxInductor;
            if !linear(x.kind) || (x.kind == InstKind::Mutual && x.controls.iter().any(coils)) {
                // the place stays: other parts are known by theirs
                let ends = [0, 1].map(|k| x.terminals.get(k).map_or(0, |t| *t as usize));
                *x = element(&x.name, InstKind::Resistor, &ends, LEAK);
            }
        }
        for (inst, ends, fit) in &fits {
            let open = Open::Both(c.instances.len());
            let (inst, ends) = (*inst, *ends);
            parts.push(Part { inst, ends, open });
            add(&mut c, InstKind::Vccs, &[ends, ends].concat(), fit.g);
            add(&mut c, InstKind::Capacitor, &ends, fit.c);
        }
        unseen.dedup();
        let mut n = Network {
            unseen,
            parts,
            names: b.names.clone(),
            noise: Vec::new(),
            pins,
            tied,
            forms,
            f,
            spec,
            caches: Caches::default(),
            c,
        };
        n.sources(&rec, &b, &held, flow, volts)?;
        Ok(n)
    }

    /// Puts the recorded voltages and currents in and names them.
    fn sources(
        &mut self,
        rec: &Recorded<'_>,
        b: &Circuitry,
        held: &BTreeMap<usize, (usize, Vec<usize>)>,
        flow: Vec<(usize, &Pin, Phasor, Curve)>,
        volts: Vec<(usize, Phasor, Curve)>,
    ) -> Result<(), String> {
        let part = |i: &usize| &b.c.instances[*i];
        let diode = |i: &usize| matches!(part(i).kind, InstKind::Diode | InstKind::IdealDiode);
        let c = &mut self.c;
        let mut all: Vec<Noise> = Vec::new();
        for (node, parts) in held.values() {
            let v = rec.line(rec.volt(b, *node)?);
            let to = unknown(c, UnknownKind::Node);
            let mut s = source(InstKind::Vsource, c.instances.len(), &[to, 0]);
            s.branch = Some(unknown(c, UnknownKind::Branch) as u32);
            c.instances.push(s);
            let drive = vec![(c.instances.len() - 1, v)];
            add(c, InstKind::Resistor, &[to, *node], TIE);
            let mut who: Vec<String> = (parts.iter())
                .map(|i| title(outer(&part(i).name).unwrap_or(&part(i).name)))
                .collect();
            who.dedup();
            let who = who.join(", ");
            all.push(Noise {
                name: match b.names[*node].contains([':', '.']) {
                    true => format!("inside {who}"),
                    false => format!("node {} ({who})", b.names[*node]),
                },
                drive,
                curves: vec![rec.w.curve(rec.volt(b, *node)?)],
                nodes: vec![*node],
                parts: parts.clone(),
                diodes: parts.iter().all(diode),
            });
        }
        let mut one = |what: &str, i: usize, drive: Vec<_>, curve, nodes| {
            let name = &part(&i).name;
            all.push(Noise {
                name: match outer(name) {
                    Some(o) => format!("inside {}", title(o)),
                    None => format!("{what} {}", title(name)),
                },
                curves: vec![curve; drive.len()],
                drive,
                nodes,
                parts: vec![i],
                diodes: diode(&i),
            });
        };
        let mut seen = BTreeSet::from([0]);
        for (i, &Pin { node, sign, .. }, current, curve) in flow {
            if seen.insert(node) {
                add(c, InstKind::Resistor, &[node, 0], LEAK);
            }
            if held.contains_key(&self.tied[node]) || current.size() == 0.0 {
                continue;
            }
            let mut drive = Vec::new();
            if node != 0 {
                let ends = if sign > 0.0 { [node, 0] } else { [0, node] };
                let s = source(InstKind::Isource, c.instances.len(), &ends);
                c.instances.push(s);
                drive.push((c.instances.len() - 1, current));
            }
            let what = match part(&i).kind {
                InstKind::Isource => "source",
                _ => "current of",
            };
            one(what, i, drive, curve, vec![node]);
        }
        for (i, v, curve) in volts {
            let ends = part(&i).terminals[..2].iter().map(|n| *n as usize);
            let ends = ends.filter(|n| *n != 0).collect();
            one("source", i, vec![(i, v)], curve, ends);
        }
        // one name, one source
        for s in all {
            match self.noise.iter_mut().find(|n| n.name == s.name) {
                Some(n) => {
                    n.drive.extend(s.drive);
                    n.curves.extend(s.curves);
                    n.nodes.extend(s.nodes);
                    n.parts.extend(s.parts);
                    n.diodes &= s.diodes;
                }
                None => self.noise.push(s),
            }
        }
        Ok(())
    }

    /// The part `k` and its name in the circuit; `None`: a source or a supply, which a way goes
    /// through unseen.
    pub fn name(&self, k: usize) -> Option<&str> {
        let p = &self.parts[k];
        let seen = !matches!(p.open, Open::Never);
        seen.then(|| &*self.c.instances[p.inst].name)
    }

    /// The signals when only `drive` acts, in `c`.
    fn solve(&self, c: &Circuit, drive: &[(usize, Phasor)]) -> Result<Vec<Phasor>, String> {
        let mut c = c.clone();
        for (i, p) in drive {
            if let Some(s) = &mut c.instances[*i].source {
                let turn = atan2(p.im, p.re) * 180.0 / std::f64::consts::PI;
                s.ac = Some((p.size(), turn));
            }
        }
        let rows = small(&c, &self.forms, &[self.f], self.spec, &self.caches)?;
        Ok(rows[0].iter().map(|z| Phasor::new(z.0, z.1)).collect())
    }

    /// Impedances of the two lines of the port against the plane at `freqs`, every source off: of the
    /// board, with nothing connected, or of the network of the measurement. `rest`: the parts that
    /// switch are open, but not a diode in the wire. Else their nodes are held, which at low frequencies shorts a transformer.
    pub fn port(
        &self,
        board: bool,
        freqs: &[f64],
        rest: bool,
    ) -> Result<Vec<[[Phasor; 2]; 2]>, String> {
        let mut c = self.c.clone();
        let plane = (self.names.iter().position(|n| n == "emc_ref")).ok_or("no ground plane")?;
        let mut ends = Vec::new();
        for k in 0..c.instances.len() {
            // the ammeters are what connects the two sides: the far end of each goes nowhere
            if matches!(&*c.instances[k].name, "vemc_a1" | "vemc_a2") {
                let nowhere = unknown(&mut c, UnknownKind::Node);
                let x = &mut c.instances[k];
                ends.push(x.terminals[usize::from(board)] as usize);
                x.terminals[usize::from(!board)] = nowhere as u32;
                add(&mut c, InstKind::Resistor, &[nowhere, 0], LEAK);
            }
            let x = &mut c.instances[k];
            if rest && x.name.starts_with("emc_n") && x.params == [value("value", TIE)] {
                x.params = vec![value("value", LEAK)];
            }
        }
        let &[a, b] = &ends[..] else {
            return Err("the port has not two lines".into());
        };
        // a switching diode from the wire into the board, against wrong polarity, has the rest behind it
        let diodes = self
            .noise
            .iter()
            .filter(|n| rest && n.diodes)
            .flat_map(|n| &n.parts);
        for k in diodes.filter(|k| !self.parts.iter().any(|p| p.inst == **k)) {
            if c.instances[*k].terminals[0] as usize == a {
                c.instances[*k].params = vec![value("value", TIE)];
            }
        }
        let v = |n: usize, k: f64| (n != 0).then(|| (format!("V({})", self.names[n]), k));
        let forms =
            [a, b].map(|n| Form::from_iter([v(n, 1.0), v(plane, -1.0)].into_iter().flatten()));
        let mut all = vec![[[Phasor::default(); 2]; 2]; freqs.len()];
        for (into, node) in [a, b].into_iter().enumerate() {
            let mut c = c.clone();
            let mut s = source(InstKind::Isource, c.instances.len(), &[plane, node]);
            s.source.iter_mut().for_each(|s| s.ac = Some((1.0, 0.0)));
            c.instances.push(s);
            let rows = small(&c, &forms, freqs, self.spec, &self.caches)?;
            for (z, row) in all.iter_mut().zip(rows) {
                (0..2).for_each(|k| z[k][into] = Phasor::new(row[k].0, row[k].1));
            }
        }
        Ok(all)
    }

    /// What `s` does alone.
    pub fn alone(&self, s: &Noise) -> Result<Vec<Phasor>, String> {
        self.solve(&self.c, &s.drive)
    }

    /// Every element of `s` with a curve, and what it does to the first signal.
    pub fn drives(&self, s: &Noise) -> Result<Vec<(Drive, Phasor)>, String> {
        let own = s.drive.iter().zip(&s.curves).filter(|x| !x.1.is_empty());
        own.map(|(d, c)| {
            let weight = self.solve(&self.c, &[(d.0, Phasor::new(1.0, 0.0))])?[0];
            Ok(((c.clone(), weight), weight.times(d.1)))
        })
        .collect()
    }

    /// The signals with all sources together and one part more, for [`super::ideal`].
    pub fn with_more(&self, more: More) -> Result<Vec<Phasor>, String> {
        let mut c = self.c.clone();
        match more {
            More::Nothing => {}
            More::Across(ends, farad) => add(&mut c, InstKind::Capacitor, &ends, farad),
            More::InSeries(inst, henry) => {
                let to = unknown(&mut c, UnknownKind::Node);
                let end = &mut c.instances[inst].terminals[0];
                let from = std::mem::replace(end, to as u32) as usize;
                add(&mut c, InstKind::Inductor, &[from, to], henry);
                let branch = unknown(&mut c, UnknownKind::Branch) as u32;
                c.instances.iter_mut().last().expect("added").branch = Some(branch);
            }
        }
        let all: Vec<_> = self.noise.iter().flat_map(|n| n.drive.clone()).collect();
        self.solve(&c, &all)
    }

    /// For each of `noise`: the parts on its way to the first signal, and those without which it would
    /// be at least `back` times as strong there. With every size alone; `None`: too many parts.
    pub fn ways(&self, noise: &[(&Noise, f64)], back: f64) -> Result<Option<Vec<Ways>>, String> {
        if self.parts.len() > MOST_PARTS || noise.is_empty() {
            return Ok(noise.is_empty().then(Vec::new));
        }
        let open = (0..self.parts.len()).map(|k| self.open(k, noise));
        let open: Vec<Vec<f64>> = open.collect::<Result<_, _>>()?;
        let to = self.forms[0].first().map_or("", |f| &f.0);
        let to = to.get(2..to.len().max(3) - 1).unwrap_or("");
        let to = self.names.iter().position(|n| n.eq_ignore_ascii_case(to));
        let of = |(at, (s, _)): (usize, &(&Noise, f64))| {
            // the voltage source `s` itself is no way
            let own = |p: &Part| s.drive.iter().any(|d| d.0 == p.inst);
            let edge = |(p, o): (&Part, &Vec<f64>)| Edge {
                ends: p.ends,
                open: if own(p) { 1.0 } else { o[at] },
            };
            let edges: Vec<Edge> = self.parts.iter().zip(&open).map(edge).collect();
            let way = to.and_then(|to| noisepath::way(&edges, &s.nodes, to));
            let mut held: Vec<usize> = (0..open.len()).filter(|k| open[*k][at] >= back).collect();
            held.sort_by(|a, b| open[*b][at].total_cmp(&open[*a][at]));
            (way.unwrap_or_default(), held)
        };
        Ok(Some(noise.iter().enumerate().map(of).collect()))
    }

    /// Size of what each of `noise` does with part `k` open, over its size alone.
    fn open(&self, k: usize, noise: &[(&Noise, f64)]) -> Result<Vec<f64>, String> {
        let p = &self.parts[k];
        let mut c = self.c.clone();
        match p.open {
            Open::Never => return Ok(vec![0.0; noise.len()]),
            Open::Zero(key) => {
                let x = &mut c.instances[p.inst];
                x.params.retain(|p| *p.key != *key);
                x.params.push(value(key, 0.0));
            }
            Open::Both(k) => (c.instances[k..k + 2].iter_mut())
                .for_each(|x| x.params = vec![value("value", 0.0)]),
            Open::Break => {
                let to = unknown(&mut c, UnknownKind::Node);
                let end = &mut c.instances[p.inst].terminals[0];
                let from = std::mem::replace(end, to as u32) as usize;
                add(&mut c, InstKind::Resistor, &[from, to], LEAK);
            }
        }
        (noise.iter())
            .map(|(s, alone)| Ok(self.solve(&c, &s.drive)?[0].size() / alone))
            .collect()
    }

    /// The linear parts up to two parts away from `nodes`.
    fn around(&self, nodes: &[usize]) -> Vec<usize> {
        let at = |n: usize| self.tied[n];
        let ends: Vec<[usize; 2]> = self.parts.iter().map(|p| p.ends.map(at)).collect();
        let from: Vec<usize> = nodes.iter().map(|n| at(*n)).collect();
        noisepath::near(&ends, &from, GROUND as usize, 2)
    }

    /// The linear parts close to those that switch.
    pub fn close(&self) -> Vec<usize> {
        self.around(&self.pins.iter().map(|p| p.1).collect::<Vec<_>>())
    }

    /// Whether noise of `s` may go through the diodes that hold `d`: its current close to them is not
    /// small beside theirs.
    pub fn behind(&self, d: &Noise, s: &Noise) -> bool {
        let of = |s: &Noise, at: &dyn Fn(usize) -> bool| -> (Vec<usize>, f64) {
            let pins = self
                .pins
                .iter()
                .filter(|p| s.parts.contains(&p.0) && at(p.1));
            let (nodes, sizes): (Vec<usize>, Vec<f64>) = pins.map(|p| (p.1, p.2)).unzip();
            (nodes, sizes.into_iter().fold(0.0, fs_spec::fmax))
        };
        let (mut close, theirs) = of(d, &|_| true);
        let near = self.around(&close);
        close.extend(near.iter().flat_map(|k| self.parts[*k].ends));
        close.iter_mut().for_each(|n| *n = self.tied[*n]);
        let at = |n: usize| self.tied[n] != 0 && close.contains(&self.tied[n]);
        noisepath::matters(of(s, &at).1, theirs)
    }
}

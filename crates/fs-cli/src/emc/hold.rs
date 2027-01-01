//! A failing immunity run beside the same board without the disturbance, and parts of it that are
//! held back, for [`super::cause`].
//!
//! * The twin: the circuit at level 0 is put next to the failing one. Both take the same time steps,
//!   so what differs is the disturbance.
//! * A part held back answers only in proportion. Its shadow is the same part at the voltages of the
//!   twin plus a small share `e` of what they change on the board; twin + (shadow - twin) / `e` is what
//!   flows on the board in its place. A diode keeps its capacitance and does not start to conduct, a
//!   comparator does not trip. No list of kinds of parts is needed; a subcircuit is held as a whole.
//! * That says something only of a part that rests in the twin ([`steady`]): one that switches by
//!   itself has no single answer in proportion.

use super::network::{add, element, linear, outer, quiet, stiff, title, unknown};
use crate::engine::{self, Mode};
use fs_ir::output::Waveforms;
use fs_ir::{Circuit, ExprNode, InstKind, Instance, Leaf, SaveItem, UnknownKind, Value};
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::Arc;

/// The voltages of a shadow differ from those of the twin by at most this (V)...
pub const SMALL: f64 = 3e-4;
/// ...and by this in the run that checks it: a part that rests close to a threshold answers differently.
pub const CHECK: f64 = 3e-3;
/// Another part reads its current, or it that of another.
pub const TIED: &str = "current read by another part";
/// Its outputs may be voltages that nothing in the circuit tells.
pub const OTHER: &str = "state machine or Verilog-A";
/// Names of the twin begin with it.
const TWIN: &str = "emc_q_";

/// A part of the board: one element, or a subcircuit with all that is in it.
#[derive(Clone, Debug)]
pub struct Part {
    pub name: String,
    insts: Vec<usize>,
    /// Nodes it shares with others and draws current from, each with the outputs that count from it:
    /// what flows out of those comes back here.
    pins: Vec<(u32, Vec<u32>)>,
    /// Nodes whose voltage it gives, each with the node this voltage counts from.
    outs: Vec<(u32, u32)>,
    /// Nodes it only reads.
    reads: Vec<u32>,
    /// Nodes and branches that only it has.
    inside: Vec<u32>,
    /// Why it cannot be held back.
    pub cannot: Option<&'static str>,
}

impl Part {
    /// Every node its answer depends on.
    pub fn inputs(&self) -> Vec<u32> {
        let from = self
            .outs
            .iter()
            .map(|o| o.1)
            .chain(self.pins.iter().map(|p| p.0));
        let all: BTreeSet<u32> = from.chain(self.reads.iter().copied()).collect();
        all.into_iter().filter(|n| *n != 0).collect()
    }
}

/// Results with their factors.
type Sum = Vec<(SaveItem, f64)>;

/// What of a part is looked at.
pub struct Look<T> {
    /// `None`: an output, its value is a voltage.
    pub pin: Option<u32>,
    pub board: T,
    pub twin: T,
    /// What it would be in proportion; only of a part with a shadow that is not held.
    pub linear: Option<T>,
}

impl<T> Look<T> {
    fn map<U>(&self, f: impl Fn(&T) -> U) -> Look<U> {
        Look {
            pin: self.pin,
            board: f(&self.board),
            twin: f(&self.twin),
            linear: self.linear.as_ref().map(&f),
        }
    }
}

/// A run with a twin.
pub struct Got {
    pub t: Vec<f64>,
    /// Newton iterations.
    pub steps: u64,
    /// Why a `.tran ... steady` did not stop by itself.
    pub open: Option<String>,
    cols: HashMap<String, Vec<f64>>,
    names: Vec<String>,
    /// Column of the board -> the same of the twin.
    twin: HashMap<String, String>,
    looks: Vec<Vec<Look<Sum>>>,
    share: Vec<Option<f64>>,
}

/// The failing circuit with its twin.
pub struct Twin {
    c: Circuit,
    /// Unknown `n` of the board is `n + nodes` in the twin, its part `i` is `i + insts`.
    nodes: u32,
    insts: u32,
    pub parts: Vec<Part>,
}

fn exprs(v: &mut Value, f: &mut dyn FnMut(&mut u32)) {
    match v {
        Value::Expr(e) => f(e),
        Value::List(l) => l.iter_mut().for_each(|v| exprs(v, f)),
        _ => {}
    }
}

/// `f` gets the number of every expression of a part.
fn all_exprs(x: &mut Instance, f: &mut dyn FnMut(&mut u32)) {
    x.params.iter_mut().for_each(|p| exprs(&mut p.value, f));
    x.laplace.iter_mut().for_each(|l| f(&mut l.input));
}

/// What the expressions of a part read.
pub(crate) fn leaves(c: &Circuit, x: &Instance) -> Vec<Leaf> {
    let (mut open, mut out) = (Vec::new(), Vec::new());
    all_exprs(&mut x.clone(), &mut |e| open.push(*e));
    let mut seen = BTreeSet::new();
    while let Some(e) = open.pop() {
        match c.exprs.get(e) {
            _ if !seen.insert(e) => {}
            ExprNode::Leaf(l) => out.push(*l),
            ExprNode::Op(_, a) => open.extend(a.iter()),
            ExprNode::Const(_) => {}
        }
    }
    out
}

/// Whether it can answer out of proportion.
fn bends(c: &Circuit, x: &Instance) -> bool {
    use InstKind as K;
    let has = |key: &str| x.params.iter().any(|p| &*p.key == key);
    match x.kind {
        K::Isource => has("load"),
        K::Inductor => has("hc"),
        K::BehavioralV | K::BehavioralI | K::BehavioralR => {
            let reads =
                |l: &Leaf| matches!(l, Leaf::V(_) | Leaf::Branch(_) | Leaf::DeviceCurrent(_));
            leaves(c, x).iter().any(reads)
        }
        k => !linear(k),
    }
}

/// Puts a copy of the parts `of` with their expressions `nodes` into `c`; `node` and `inst` give the new
/// numbers.
fn copy(
    c: &mut Circuit,
    (of, nodes): (Vec<Instance>, &[ExprNode]),
    tag: &str,
    node: &dyn Fn(u32) -> u32,
    inst: &dyn Fn(u32) -> u32,
) -> Vec<Instance> {
    let first = c.exprs.nodes.len() as u32;
    c.exprs.nodes.extend(nodes.iter().map(|n| match n {
        ExprNode::Leaf(Leaf::V(n)) => ExprNode::Leaf(Leaf::V(node(*n))),
        ExprNode::Leaf(Leaf::Branch(n)) => ExprNode::Leaf(Leaf::Branch(node(*n))),
        ExprNode::Leaf(Leaf::DeviceCurrent(i)) => ExprNode::Leaf(Leaf::DeviceCurrent(inst(*i))),
        ExprNode::Op(o, a) => ExprNode::Op(*o, a.iter().map(|a| a + first).collect()),
        n => n.clone(),
    }));
    let one = |mut x: Instance| {
        x.name = format!("{tag}{}", x.name).as_str().into();
        x.terminals.iter_mut().for_each(|n| *n = node(*n));
        x.branch = x.branch.map(node);
        x.controls.iter_mut().for_each(|i| *i = inst(*i));
        all_exprs(&mut x, &mut |e| *e += first);
        x
    };
    of.into_iter().map(one).collect()
}

/// A controlled source or an ammeter: the parts with a branch.
fn branched(c: &mut Circuit, kind: InstKind, nodes: &[u32], v: f64) {
    let nodes: Vec<usize> = nodes.iter().map(|n| *n as usize).collect();
    let mut x = element(&format!("emc_n{}", c.instances.len()), kind, &nodes, v);
    x.branch = Some(unknown(c, UnknownKind::Branch) as u32);
    if kind == InstKind::Vsource {
        x.params.clear();
        x.source = quiet();
    }
    c.instances.push(x);
}

/// Two voltages in series: `to` against `from` = a (V(p) - V(q)) + b (V(r) - V(s)).
fn series(c: &mut Circuit, [to, from]: [u32; 2], [a, b]: [f64; 2], [p, q, r, s]: [u32; 4]) {
    let mid = unknown(c, UnknownKind::Node) as u32;
    branched(c, InstKind::Vcvs, &[to, mid, p, q], a);
    branched(c, InstKind::Vcvs, &[mid, from, r, s], b);
}

/// A new node between `node` and the terminals of `insts` at it, with an ammeter: the current into them.
fn meter(c: &mut Circuit, insts: &[usize], node: u32) -> u32 {
    let own = unknown(c, UnknownKind::Node) as u32;
    for &i in insts {
        let t = &mut c.instances[i].terminals;
        t.iter_mut().filter(|n| **n == node).for_each(|n| *n = own);
    }
    branched(c, InstKind::Vsource, &[node, own], 0.0);
    c.instances.len() as u32 - 1
}

impl Twin {
    /// `run`: the failing circuit, `still`: the same at level 0.
    pub fn new(run: Circuit, still: &Circuit) -> Result<Twin, String> {
        let same = |a: &Instance, b: &Instance| a.name == b.name && a.terminals == b.terminals;
        if run.instances.len() != still.instances.len()
            || run.unknowns != still.unknowns
            || run.models != still.models
            || !(run.instances.iter().zip(&still.instances)).all(|(a, b)| same(a, b))
        {
            return Err("the board is another one without the disturbance".into());
        }
        let parts = parts(&run);
        // (ground is one)
        let (nodes, insts) = (run.unknowns.len() as u32 - 1, run.instances.len() as u32);
        let mut c = run;
        // the order and the ports of the results are those of the deck
        c.out_order.clear();
        c.ports.clear();
        c.pins.clear();
        for u in still.unknowns.iter().skip(1) {
            let mut u = u.clone();
            u.name = format!("{TWIN}{}", u.name).as_str().into();
            c.unknowns.push(u);
        }
        let node = |n: u32| if n == 0 { 0 } else { n + nodes };
        let of = (still.instances.clone(), &still.exprs.nodes[..]);
        let twin = copy(&mut c, of, TWIN, &node, &|i| i + insts);
        c.instances.extend(twin);
        let twin = |l: &[(u32, f64)]| l.iter().map(|(n, v)| (node(*n), *v)).collect::<Vec<_>>();
        c.ic.extend(twin(&still.ic));
        c.nodeset.extend(twin(&still.nodeset));
        c.ic_implied.extend(twin(&still.ic_implied));
        // the answer of a shadow is a small difference
        let o = &mut c.options;
        o.reltol = Some(o.reltol.map_or(1e-4, |v| fs_spec::fmin(v, 1e-4)));
        o.vntol = Some(o.vntol.map_or(1e-9, |v| fs_spec::fmin(v, 1e-9)));
        o.abstol = Some(o.abstol.map_or(1e-15, |v| fs_spec::fmin(v, 1e-15)));
        Ok(Twin {
            c,
            nodes,
            insts,
            parts,
        })
    }

    pub fn node(&self, n: u32) -> String {
        fs_core::node_names(&self.c).swap_remove(n as usize)
    }

    /// Every pin of the board with a current: part, its name, node, column of the results, sign.
    pub fn pins(&self) -> Vec<(u32, String, u32, String, f64)> {
        let all = fs_core::terminal_currents(&self.c).into_iter();
        (all.zip(&self.c.instances).zip(0..self.insts))
            .flat_map(|((pins, x), i)| {
                pins.into_iter().filter_map(move |(t, column)| {
                    let (column, sign) = column?;
                    Some((i, x.name.to_string(), x.terminals[t], column, sign))
                })
            })
            .collect()
    }

    fn up(&self, n: u32) -> u32 {
        if n == 0 { 0 } else { n + self.nodes }
    }

    /// Part `p` with its shadow in `c`; `held`: only the shadow is left of it. What to look at.
    fn shadow(&self, c: &mut Circuit, p: &Part, e: Option<f64>, held: bool) -> Vec<Look<Sum>> {
        let twin: Vec<usize> = p.insts.iter().map(|i| i + self.insts as usize).collect();
        let mut own: BTreeMap<u32, u32> = BTreeMap::new();
        let mut insts = p.insts.clone();
        if let Some(e) = e {
            for n in p.inputs() {
                let to = unknown(c, UnknownKind::Node) as u32;
                own.insert(n, to);
                series(c, [to, 0], [e, 1.0 - e], [n, 0, self.up(n), 0]);
            }
            // a part that is held keeps what only it has
            let inside = if held { &[][..] } else { &p.inside };
            for n in p.outs.iter().map(|o| o.0).chain(inside.iter().copied()) {
                let kind = c.unknowns[n as usize].kind;
                own.insert(n, unknown(c, kind) as u32);
            }
            let first = c.instances.len() as u32;
            let at = |i: u32| p.insts.iter().position(|k| *k == i as usize);
            let inst = |i: u32| match at(i) {
                Some(k) if !held => first + k as u32,
                _ => i,
            };
            let node = |n: u32| own.get(&n).copied().unwrap_or(n);
            let of: Vec<Instance> = insts.iter().map(|i| c.instances[*i].clone()).collect();
            let nodes = c.exprs.nodes.clone();
            let tag = if held { "" } else { "emc_s_" };
            let shadow = copy(c, (of, &nodes), tag, &node, &inst);
            if held {
                (insts.iter().zip(shadow)).for_each(|(i, x)| c.instances[*i] = x);
            } else {
                insts = (first as usize..first as usize + insts.len()).collect();
                c.instances.extend(shadow);
            }
        }
        let own = |n: u32| own.get(&n).copied().unwrap_or(0);
        let mut looks = Vec::new();
        for (n, outs) in &p.pins {
            let mut all = |insts: &[usize], at: &dyn Fn(u32) -> u32| -> Vec<u32> {
                (std::iter::once(n).chain(outs))
                    .map(|n| meter(c, insts, at(*n)))
                    .collect()
            };
            let q = all(&twin, &|n| self.up(n));
            let s = e.map(|_| all(&insts, &own));
            let b = (!held).then(|| all(&p.insts, &|n| n));
            if let (true, Some(s), Some(e)) = (held, &s, e) {
                let all =
                    (q.iter().map(|q| (*q, 1.0 - 1.0 / e))).chain(s.iter().map(|s| (*s, 1.0 / e)));
                for (from, g) in all {
                    add(c, InstKind::Cccs, &[*n as usize, 0], g);
                    c.instances.last_mut().expect("just added").controls = vec![from];
                }
            }
            let sum = |v: &Vec<u32>| v.iter().map(|i| (SaveItem::I(*i), 1.0)).collect::<Sum>();
            looks.push(Look {
                pin: Some(*n),
                board: b.as_ref().map(sum).unwrap_or_default(),
                twin: sum(&q),
                linear: s.as_ref().map(sum),
            });
        }
        for &(n, m) in &p.outs {
            let [un, um] = [self.up(n), self.up(m)];
            if let (true, Some(e)) = (held, e) {
                series(
                    c,
                    [n, m],
                    [1.0 - 1.0 / e, 1.0 / e],
                    [un, um, own(n), own(m)],
                );
            }
            let pair = |n: u32, m: u32| vec![(SaveItem::V(n), 1.0), (SaveItem::V(m), -1.0)];
            looks.push(Look {
                pin: None,
                board: pair(n, m),
                twin: pair(un, um),
                linear: e.map(|_| pair(own(n), own(m))),
            });
        }
        looks
    }

    /// What `column` of a deck is, as something to save.
    pub fn save(&self, column: &str) -> Option<SaveItem> {
        let (kind, name) = column.strip_suffix(')')?.split_once('(')?;
        let is = |n: &str| n.eq_ignore_ascii_case(name);
        Some(match kind.eq_ignore_ascii_case("v") {
            true => SaveItem::V(fs_core::node_names(&self.c).iter().position(|n| is(n))? as u32),
            false => SaveItem::I(self.c.instances.iter().position(|x| is(&x.name))? as u32),
        })
    }

    /// A run. `share[k]`: the share of the change that the shadow of part `k` gets; `None`: it has none.
    /// `held[k]`: the part answers in proportion on the board too. `more`: columns of the board, those of
    /// the twin come with them. `most`: Newton iterations.
    pub fn run(
        &self,
        (share, held): (&[Option<f64>], &[bool]),
        more: &[SaveItem],
        (mode, spec, caches): (Mode, fs_spec::SpecVersion, &engine::Caches),
        most: u64,
    ) -> Result<Got, String> {
        let mut c = self.c.clone();
        let mut saves = BTreeSet::new();
        for item in more {
            match *item {
                SaveItem::I(i) => {
                    let own = |(k, p): (usize, &Part)| held[k] && p.insts.contains(&(i as usize));
                    if self.parts.iter().enumerate().any(own) {
                        return Err("the current of a part that is held back is judged".into());
                    }
                    c.saves.extend([i, i + self.insts].map(SaveItem::I));
                }
                SaveItem::V(n) => saves.extend([n, self.up(n)]),
                _ => {}
            }
        }
        let mut looks = Vec::new();
        for (k, p) in self.parts.iter().enumerate() {
            looks.push(self.shadow(&mut c, p, share[k], held[k]));
            saves.extend(p.inputs().iter().flat_map(|n| [*n, self.up(*n)]));
        }
        for l in looks.iter().flatten() {
            for (item, _) in l
                .board
                .iter()
                .chain(&l.twin)
                .chain(l.linear.iter().flatten())
            {
                match item {
                    SaveItem::V(n) => drop(saves.insert(*n)),
                    i => c.saves.push(i.clone()),
                }
            }
        }
        saves.remove(&0);
        c.saves.extend(saves.into_iter().map(SaveItem::V));
        let names: Vec<String> = (fs_core::node_names(&c).iter())
            .map(|n| format!("v({n})").to_ascii_lowercase())
            .collect();
        let (n, i) = (self.nodes as usize, self.insts as usize);
        let volts = (1..=n).map(|k| (names[k].clone(), names[k + n].clone()));
        let pins = fs_core::terminal_currents(&c);
        let amps = (pins[..i].iter().flatten()).zip(pins[i..].iter().flatten());
        let lower = |x: &(usize, Option<(String, f64)>)| Some(x.1.as_ref()?.0.to_ascii_lowercase());
        let amps = amps.filter_map(|(a, b)| Some((lower(a)?, lower(b)?)));
        let twin = volts.chain(amps).collect();
        struct Late;
        let (steps, mut sink) = (Cell::new(0), Waveforms::default());
        let count = || {
            steps.set(steps.get() + 1);
            if steps.get() > most {
                resume_unwind(Box::new(Late));
            }
        };
        let c = Arc::new(c);
        let run = || engine::run_tran(&c, mode, spec, false, &mut sink, Some(&count), caches);
        let end = match catch_unwind(AssertUnwindSafe(run)) {
            Ok(r) => r.map_err(|e| crate::job::core_err(e).message())?,
            Err(p) if p.is::<Late>() => return Err(format!("not done after {most} iterations")),
            Err(p) => resume_unwind(p),
        };
        let mut lines = end.steady.into_iter().flat_map(|s| s.1);
        Ok(Got {
            open: lines.find(|l| super::tone::endless(l)),
            t: sink.scale.iter().map(|t| t.abs()).collect(),
            steps: steps.get(),
            cols: (sink.columns.iter().map(|c| c.to_ascii_lowercase()))
                .zip(sink.data)
                .collect(),
            names,
            twin,
            looks,
            share: share.to_vec(),
        })
    }
}

/// The parts of the board that can answer out of proportion.
fn parts(c: &Circuit) -> Vec<Part> {
    let mut groups: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    let mut order: Vec<&str> = Vec::new();
    // who is at a node or a branch, and whose current is read by whom
    let mut at: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); c.unknowns.len()];
    let mut currents: Vec<(usize, usize)> = Vec::new();
    for (i, x) in c.instances.iter().enumerate() {
        let name = outer(&x.name).unwrap_or(&x.name);
        if bends(c, x) && !order.contains(&name) && !super::run::ours(name) {
            order.push(name);
        }
        groups.entry(name).or_default().push(i);
        (x.terminals.iter().chain(&x.branch)).for_each(|n| {
            at[*n as usize].insert(i);
        });
        currents.extend(x.controls.iter().map(|k| (i, *k as usize)));
        for l in leaves(c, x) {
            match l {
                Leaf::V(n) | Leaf::Branch(n) => {
                    at[n as usize].insert(i);
                }
                Leaf::DeviceCurrent(k) => currents.push((i, k as usize)),
                _ => {}
            }
        }
    }
    let part = |name: &str| {
        let insts = groups[name].clone();
        let shared = |n: u32| at[n as usize].iter().any(|i| !insts.contains(i));
        let mine = |i: usize| insts.contains(&i);
        let xs = || insts.iter().map(|i| &c.instances[*i]);
        let drawn: BTreeSet<u32> = xs().flat_map(|x| x.terminals.iter().copied()).collect();
        let branches: BTreeSet<u32> = xs().filter_map(|x| x.branch).collect();
        let mut tied = branches.iter().any(|b| shared(*b));
        let mut reads = BTreeSet::new();
        let other = xs().any(|x| {
            matches!(
                x.kind,
                InstKind::LtMachine | InstKind::SxLogic | InstKind::SxDigital | InstKind::Va
            )
        });
        for l in xs().flat_map(|x| leaves(c, x)) {
            match l {
                Leaf::V(n) if !drawn.contains(&n) => {
                    reads.insert(n);
                }
                Leaf::Branch(b) => tied |= !branches.contains(&b),
                _ => {}
            }
        }
        tied |= currents.iter().any(|(a, b)| mine(*a) != mine(*b));
        // ideal voltages inside: nodes of one lump keep their distance
        let mut lump: BTreeMap<u32, u32> = drawn.iter().map(|n| (*n, *n)).collect();
        for x in xs().filter(|x| stiff(x)) {
            let [a, b] = [0, 1].map(|k| lump[&x.terminals[k]]);
            (lump.values_mut().filter(|v| **v == a.max(b))).for_each(|v| *v = a.min(b));
        }
        let mut pins: Vec<(u32, Vec<u32>)> = Vec::new();
        let mut outs = Vec::new();
        // the node a lump counts from: ground, else its first shared one
        let mut from: BTreeMap<u32, u32> = BTreeMap::from([(0, 0)]);
        for n in drawn.iter().copied().filter(|n| *n != 0 && shared(*n)) {
            if let Some(m) = from.get(&lump[&n]) {
                outs.push((n, *m));
                pins.iter_mut()
                    .filter(|p| p.0 == *m)
                    .for_each(|p| p.1.push(n));
            } else {
                from.insert(lump[&n], n);
                pins.push((n, Vec::new()));
            }
        }
        let inside = drawn
            .iter()
            .filter(|n| **n != 0 && !shared(**n))
            .chain(&branches);
        Part {
            name: title(name),
            inside: inside.copied().collect(),
            insts,
            pins,
            outs,
            reads: reads.into_iter().collect(),
            cannot: other.then_some(OTHER).or(tied.then_some(TIED)),
        }
    };
    order.into_iter().map(part).collect()
}

impl Got {
    /// A column of the board and of the twin.
    pub fn column(&self, name: &str) -> Option<[&[f64]; 2]> {
        let name = name.to_ascii_lowercase();
        Some([self.cols.get(&name)?, self.cols.get(self.twin.get(&name)?)?])
    }

    /// Voltage of node `n` of the board, here and in the twin.
    pub fn node(&self, n: u32) -> Option<[&[f64]; 2]> {
        self.column(&self.names[n as usize])
    }

    /// The currents and outputs of part `k`.
    pub fn looks(&self, k: usize) -> Vec<Look<Vec<f64>>> {
        let sum = |s: &Sum| {
            let mut y = vec![0.0; self.t.len()];
            for (item, g) in s {
                let c = match item {
                    SaveItem::I(i) => self.cols.get(&format!("i(emc_n{i})")),
                    // (ground is no column)
                    SaveItem::V(n) => self.cols.get(&self.names[*n as usize]),
                    _ => None,
                };
                (y.iter_mut().zip(c.into_iter().flatten())).for_each(|(y, c)| *y += g * c);
            }
            y
        };
        let one = |l: &Look<Sum>| {
            let held = l.board.is_empty();
            let mut l = l.map(sum);
            if let (Some(s), Some(e)) = (&mut l.linear, self.share[k]) {
                (s.iter_mut().zip(&l.twin)).for_each(|(s, q)| *s = q + (*s - q) / e);
            }
            if held {
                l.board = l.linear.take().unwrap_or_default();
            }
            l
        };
        self.looks[k].iter().map(one).collect()
    }

    /// Largest change of a voltage that `p` sees, from time `from` on.
    pub fn change(&self, p: &Part, from: f64) -> f64 {
        let first = self.t.partition_point(|t| *t < from);
        (p.inputs().iter().filter_map(|n| self.node(*n)))
            .flat_map(|[b, q]| {
                b[first..]
                    .iter()
                    .zip(&q[first..])
                    .map(|(b, q)| (b - q).abs())
            })
            .fold(0.0, fs_spec::fmax)
    }
}

/// Parts of the change in the failing run, and of its own swing, up to which a rest does not count.
const REST: (f64, f64) = (1e-4, 5e-3);

/// Whether a part rests in the twin over `t`, or only follows in proportion: its currents and outputs
/// are a sum of the voltages `v` at it and their slopes. Its own conductance must not be negative: then
/// the sum is that of the circuit around it (a load line), and the part switches.
/// `change`: largest change of each of `looks` in the failing run.
pub fn steady(t: &[f64], v: &[(u32, Vec<f64>)], looks: &[(Option<u32>, Vec<f64>, f64)]) -> bool {
    let n = t.len();
    if n < 3 {
        return false;
    }
    let w: Vec<f64> = (0..n)
        .map(|i| 0.5 * (t[(i + 1).min(n - 1)] - t[i.max(1) - 1]))
        .collect();
    let dot = |a: &[f64], b: &[f64]| (0..n).map(|i| w[i] * a[i] * b[i]).sum::<f64>();
    let one = vec![1.0; n];
    let centred = |y: &[f64]| {
        let m = dot(y, &one) / dot(&one, &one);
        y.iter().map(|y| y - m).collect::<Vec<f64>>()
    };
    let slope = |y: &[f64]| {
        let d = |i: usize| {
            let (a, b) = (i.max(1) - 1, (i + 1).min(n - 1));
            (y[b] - y[a]) / fs_spec::fmax(t[b] - t[a], f64::MIN_POSITIVE)
        };
        (0..n).map(d).collect::<Vec<f64>>()
    };
    let swing = |y: &[f64]| {
        let (a, b) = y.iter().fold((0.0, 0.0), |s, y| {
            (fs_spec::fmin(s.0, *y), fs_spec::fmax(s.1, *y))
        });
        b - a
    };
    // orthogonal set, by Gram-Schmidt; the pin's own voltage comes last, so its factor is its own
    let fit = |y: &[f64], pin: Option<u32>| {
        let own = v.iter().position(|(n, _)| Some(*n) == pin);
        let others = (0..v.len()).filter(|k| Some(*k) != own);
        let mut set: Vec<Vec<f64>> = others.map(|k| centred(&v[k].1)).collect();
        set.extend(v.iter().map(|v| centred(&slope(&v.1))));
        set.extend(own.map(|k| centred(&v[k].1)));
        let (mut rest, mut last, count) = (centred(y), 0.0, set.len());
        let mut basis: Vec<Vec<f64>> = Vec::new();
        for (k, mut x) in set.into_iter().enumerate() {
            let size = dot(&x, &x);
            for _ in 0..2 {
                for b in &basis {
                    let f = dot(&x, b);
                    x.iter_mut().zip(b).for_each(|(x, b)| *x -= f * b);
                }
            }
            let left = dot(&x, &x);
            if left <= 1e-18 * size || left == 0.0 {
                continue;
            }
            let s = fs_spec::exprop::sqrt(left);
            x.iter_mut().for_each(|x| *x /= s);
            let f = dot(&rest, &x);
            rest.iter_mut().zip(&x).for_each(|(r, x)| *r -= f * x);
            if own.is_some() && k + 1 == count {
                last = f / s;
            }
            basis.push(x);
        }
        let own = own.map_or(0.0, |k| -last * swing(&centred(&v[k].1)));
        (rest, own)
    };
    let size = |y: &[f64]| fs_spec::exprop::sqrt(dot(y, y) / dot(&one, &one));
    looks.iter().all(|(pin, y, change)| {
        let ac = centred(y);
        let round = y.iter().fold(0.0, |s, y| fs_spec::fmax(s, 1e-9 * y.abs()));
        if swing(&ac) <= REST.0 * change + round {
            return true;
        }
        let (rest, negative) = fit(y, *pin);
        size(&rest) <= fs_spec::fmax(REST.0 * change, REST.1 * size(&ac))
            && negative <= REST.0 * change + 1e-3 * swing(&ac)
    })
}

// (the program for browsers refuses this, and has no folder for the decks)
#[cfg(all(test, not(target_family = "wasm")))]
mod test {
    use super::*;
    use crate::emc::peaks::Board;
    use fs_front::vary::{Op, Override};

    fn twin(deck: &str, level: f64) -> Result<Twin, String> {
        let id = format!("{:?}", std::thread::current().id());
        let id: String = id.chars().filter(char::is_ascii_digit).collect();
        let path = format!("fs_hold_{}_{id}.cir", std::process::id());
        let path = std::env::temp_dir().join(path);
        let text = format!("* t\n.param emc_level=1\n{deck}\n.end\n");
        std::fs::write(&path, text).map_err(|e| e.to_string())?;
        let opts = crate::job::Opts::default();
        let b = Board::open(&path, &opts);
        let _ = std::fs::remove_file(&path);
        let mut b = b?;
        let mut at = |v: f64| {
            b.with(&[Override {
                target: "emc_level".into(),
                op: Op::Set(v),
            }])
        };
        let still = at(0.0)?;
        Twin::new(at(level)?, &still)
    }

    /// The columns `names` of the board, `held` back or not, with shadows of all parts.
    fn run(t: &Twin, held: &[&str], names: &[&str], small: f64) -> Got {
        let more: Vec<SaveItem> = names.iter().filter_map(|n| t.save(n)).collect();
        let how = (
            Mode::Run,
            fs_spec::SpecVersion::LATEST,
            &engine::Caches::default(),
        );
        let held: Vec<bool> = t.parts.iter().map(|p| held.contains(&&*p.name)).collect();
        let none = (vec![None; held.len()], vec![false; held.len()]);
        let free = t.run((&none.0, &none.1), &more, how, u64::MAX).unwrap();
        let share = |p: &Part| {
            let c = free.change(p, 0.0);
            (c > 0.0).then(|| fs_spec::fmin(small / c, 0.1))
        };
        let share: Vec<Option<f64>> = t.parts.iter().map(share).collect();
        t.run((&share, &held), &more, how, 20 * free.steps).unwrap()
    }

    fn most(y: &[f64]) -> f64 {
        y.iter().fold(0.0, |s, y| fs_spec::fmax(s, y.abs()))
    }

    /// Largest change of a column by the disturbance.
    fn moved(g: &Got, name: &str) -> f64 {
        let [b, q] = g.column(name).unwrap();
        most(&b.iter().zip(q).map(|(b, q)| b - q).collect::<Vec<f64>>())
    }

    /// Kinds of parts with a bias: diode, transistors, an amplifier as a subcircuit with a pole and a
    /// limit, a source with a floating output.
    const PARTS: &str = "
Vcc cc 0 5
Vn in 0 PULSE(0 {emc_level} 1u 10n 10n 200n)
Rd cc d 1k
D1 d 0 dd
Cd in d 100p
.model dd D(Is=1e-14 Cjo=10p Tt=5n)
Rc cc c 1k
Rb d b 10k
Cb in b 100p
Q1 c b 0 qq
.model qq NPN(Bf=100 Cje=5p Cjc=2p Tf=1n)
Rm cc m 2k
M1 m c 0 0 mm
.model mm VDMOS(Vto=1 Kp=1m Cgs=20p Cgdmax=10p Cgdmin=2p)
X1 m d o amp
Ro o 0 1k
.subckt amp p n out
R1 p i 10k
C1 i n 1p
B1 x 0 V=2.5+2*tanh(V(i,n))
R2 x y 1k
C2 y 0 20p
E1 out 0 y 0 1
.ends
B2 g s V=V(o)*V(o)/5
Rg g 0 1k
Rs s 0 1k
.tran 0 2u 0 2n";

    /// Kinds that look linear and are not: a load, a table, a polynomial, a core with hysteresis, a coil
    /// and a capacitor with a formula.
    const HIDDEN: &str = "
Vn in 0 PULSE(0 {emc_level} 1u 10n 10n 200n)
Rb in a 1k
Vb b 0 2
Ra b a 1k
Il a 0 1m load
E1 e 0 TABLE {V(a)} = (0,0) (1,2) (5,3)
Re e f 1k
Rf f 0 1k
G1 g 0 POLY(1) a 0 0 1m 1m
Rg g 0 1k
Rl a l 100
L1 l 0 Flux=1u*tanh(x)
Rm a m 100
L2 m 0 Flux=1u*tanh(x)
Rc a c 100
C1 c 0 Q=1n*tanh(x)
.tran 0 2u 0 2n";

    #[test]
    fn a_small_disturbance_is_answered_as_by_the_part_itself() {
        let columns = ["V(d)", "V(b)", "V(c)", "V(m)", "V(o)", "V(g)", "V(s)"];
        small(PARTS, &["D1", "Q1", "M1", "B2", "X1"], &columns);
        let columns = ["V(a)", "V(f)", "V(g)", "V(l)", "V(m)", "V(c)"];
        small(HIDDEN, &["Il", "E1", "G1", "L1", "L2", "C1"], &columns);
    }

    fn small(deck: &str, names: &[&str], columns: &[&str]) {
        let t = twin(deck, 1e-3).unwrap();
        let parts: Vec<&str> = t.parts.iter().map(|p| &*p.name).collect();
        assert_eq!(parts, names);
        let free = run(&t, &[], columns, SMALL);
        for (k, part) in names.iter().enumerate() {
            for l in free.looks(k) {
                let line = l.linear.unwrap();
                let off: Vec<f64> = l.board.iter().zip(&line).map(|(b, l)| b - l).collect();
                let all: Vec<f64> = l.board.iter().zip(&l.twin).map(|(b, q)| b - q).collect();
                let name = (*part, l.pin);
                // (what flows out of a floating source comes back: nothing is left at its other pin)
                assert!(most(&all) > 1e-9 || name == ("B2", Some(8)), "{name:?}");
                assert!(
                    most(&off) < 0.02 * most(&all) + 1e-12,
                    "{name:?} {} {}",
                    most(&off),
                    most(&all)
                );
            }
        }
        for held in names.iter().map(|n| vec![*n]).chain([names.to_vec()]) {
            let got = run(&t, &held, columns, SMALL);
            for &c in columns {
                let (a, b) = (moved(&free, c), moved(&got, c));
                assert!(
                    a > 1e-6 && (a - b).abs() < 0.02 * a,
                    "{held:?} {c}: {a} {b}"
                );
            }
        }
    }

    /// A clamp with a capacitance, a comparator with a floating output that works on another node, and a
    /// source that reads a current.
    const LARGE: &str = "
Vn in 0 PULSE(0 {emc_level} 1u 10n 10n 200n)
R1 in a 1k
Ca a 0 10p
D1 a k dd
Vk k 0 3.3
.model dd D(Is=1e-14 Cjo=0)
Vref ref 0 2
Bc g s V=if(V(a)>V(ref),10,0)
Rg g 0 1k
Rs s 0 3k
B3 z 0 V=1k*I(R1)*V(a)
Rz z 0 1k
.tran 0 2u 0 2n";

    #[test]
    fn what_is_held_back_does_not_react() {
        let t = twin(LARGE, 50.0).unwrap();
        let tied: Vec<_> = (t.parts.iter())
            .map(|p| (&*p.name, p.cannot.is_some()))
            .collect();
        assert_eq!(tied, [("D1", false), ("Bc", false), ("B3", true)]);
        let top = |g: &Got, name: &str| most(g.column(name).unwrap()[0]);
        let c = ["V(a)", "V(g)", "V(s)"];
        let near = |got: [f64; 3], want: [f64; 3]| {
            for (g, w) in got.iter().zip(want) {
                assert!((g - w).abs() < 0.01 * w + 1e-3, "{got:?} for {want:?}");
            }
        };
        let held = |held: &[&str]| {
            // the same with the larger share, by which a run is checked
            let all = [SMALL, CHECK].map(|v| run(&t, held, &c, v));
            let [a, b] = all.map(|g| c.map(|c| top(&g, c)));
            near(a, b);
            a
        };
        // the source of 10 V is divided 1 : 3
        let free = held(&[]);
        assert!(free[0] > 3.9 && free[0] < 4.5, "{free:?}");
        near(free, [free[0], 2.5, 7.5]);
        // as if the diode was not there; the comparator still answers
        near(held(&["D1"]), [50.0, 2.5, 7.5]);
        near(held(&["Bc"]), [free[0], 0.0, 0.0]);
        near(held(&["D1", "Bc"]), [50.0, 0.0, 0.0]);
    }

    #[test]
    fn what_a_twin_cannot_do_is_said() {
        let t = twin(LARGE, 50.0).unwrap();
        let how = (
            Mode::Run,
            fs_spec::SpecVersion::LATEST,
            &engine::Caches::default(),
        );
        let ask = |share, held: [bool; 3], name: &str, most| {
            let e = t.run((&[share; 3], &held), &[t.save(name).unwrap()], how, most);
            e.err().unwrap()
        };
        let no = [false; 3];
        assert_eq!(ask(None, no, "V(a)", 100), "not done after 100 iterations");
        assert!(t.save("V(q)").is_none());
        let own = ask(Some(1e-5), [true, false, false], "I(D1)", 100);
        assert_eq!(own, "the current of a part that is held back is judged");
        let other = "V1 a 0 1\nD1 a 0 dd\n.model dd D(Is={if(emc_level>0,1f,2f)})\n.tran 1u";
        let e = twin(other, 1.0).err().unwrap();
        assert_eq!(e, "the board is another one without the disturbance");
    }

    #[test]
    fn a_part_that_switches_by_itself_is_not_steady() {
        let t: Vec<f64> = (0..4000).map(|i| f64::from(i) * 1e-9).collect();
        let wave = |f: &dyn Fn(f64) -> f64| t.iter().map(|t| f(*t)).collect::<Vec<f64>>();
        let turn = |t: f64| 2.0 * std::f64::consts::PI * 1e6 * t;
        let v = wave(&|t| 5.0 + fs_libm::sin(turn(t)));
        let is = |i: Vec<f64>, change: f64| steady(&t, &[(1, v.clone())], &[(Some(1), i, change)]);
        // a conductance with a capacitance; a rectifier; a source that rests
        assert!(is(
            wave(&|t| 1e-3 * fs_libm::sin(turn(t)) + 2e-3 * fs_libm::cos(turn(t))),
            1e-2
        ));
        assert!(!is(
            wave(&|t| 1e-3 * fs_spec::fmax(fs_libm::sin(turn(t)), 0.0)),
            1e-2
        ));
        assert!(is(wave(&|_| 1e-3), 1e-2));
        // the current of a load behind a switch: in proportion, but to the circuit around it
        assert!(!is(wave(&|t| -1e-3 * fs_libm::sin(turn(t))), 1e-2));
        // what it does by itself is nothing beside the change
        assert!(is(
            wave(&|t| 1e-3 * fs_spec::fmax(fs_libm::sin(turn(t)), 0.0)),
            1e2
        ));
    }
}

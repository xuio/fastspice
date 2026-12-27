//! Which variable slots carry a value from one evaluation into the next.
//!
//! A Verilog-A variable keeps its value between evaluations (LRM 2.4). For most models no slot
//! needs that: every read follows an assignment of the same evaluation. A slot matters only if
//! the analog block can read it before assigning it and also assigns it somewhere (peak
//! detector, latch, counter, `@(initial_step)` constants). [`analyze`] finds these slots for
//! one instance; the glue then starts every trial evaluation from their values at the last
//! accepted point, and instances without such a slot do no extra work.
//!
//! The analysis walks the structured IR once: definite assignment per slot, with the control
//! that parameters decide folded (`if (rs > 0) x = ..; .. if (rs > 0) .. x ..` does not make
//! `x` a kept slot). It errs on the safe side: a slot can be reported although the block never
//! really reads the old value (assignment and use under the same solution-dependent
//! condition), which costs time but does not change a result.

use std::collections::BTreeMap;

use crate::interp::{Instance, bin, un};
use crate::ir::{BinF, Env, Module, Node, Op, VarId};

/// The kept slots of one instance.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Keep {
    /// Values (and `ddt` parts) kept from the last accepted point.
    pub vals: Vec<VarId>,
    /// Derivative slots read before assignment: the derivative of a kept value with respect to
    /// the present unknowns is 0.
    pub derivs: Vec<VarId>,
}

/// Slot facts at a program point: definitely assigned in this evaluation, known constant.
type Fact = (bool, Option<f64>);

struct Walk<'a> {
    inst: &'a Instance,
    temperature: f64,
    vals: Vec<Option<f64>>,
    slot: Vec<Fact>,
    /// (slot, previous fact) of every change, for undo and branch merges
    log: Vec<(u32, Fact)>,
    read: Vec<bool>,
    stored: Vec<bool>,
}

/// Find the kept slots of `inst` (its parameters are resolved).
pub(crate) fn analyze(m: &Module, inst: &Instance, temperature: f64) -> Keep {
    let mut w = Walk {
        inst,
        temperature,
        vals: vec![None; m.eval.n_vals()],
        slot: vec![(false, None); m.vars.len()],
        log: Vec::new(),
        read: vec![false; m.vars.len()],
        stored: vec![false; m.vars.len()],
    };
    w.block(&m.eval.body);
    let mut k = Keep::default();
    for (i, v) in m.vars.iter().enumerate() {
        if w.read[i] && w.stored[i] {
            let id = VarId(i as u32);
            if v.deriv_of.is_some() {
                k.derivs.push(id);
            } else {
                k.vals.push(id);
            }
        }
    }
    k
}

fn same(a: Option<f64>, b: Option<f64>) -> Option<f64> {
    match (a, b) {
        (Some(x), Some(y)) if x.to_bits() == y.to_bits() => Some(x),
        _ => None,
    }
}

fn stores(nodes: &[Node], out: &mut Vec<u32>) {
    for n in nodes {
        match n {
            Node::Inst(i) => {
                if let Op::Store(x, _) = &i.op {
                    out.push(x.0);
                }
            }
            Node::If { then, els, .. } => {
                stores(then, out);
                stores(els, out);
            }
            Node::Loop { pre, body, .. } => {
                stores(pre, out);
                stores(body, out);
            }
        }
    }
}

impl Walk<'_> {
    fn set(&mut self, s: u32, f: Fact) {
        self.log.push((s, self.slot[s as usize]));
        self.slot[s as usize] = f;
    }

    /// The slots changed since `mark` with their facts at `mark`.
    fn entry(&self, mark: usize) -> BTreeMap<u32, Fact> {
        let mut e = BTreeMap::new();
        for &(s, f) in &self.log[mark..] {
            e.entry(s).or_insert(f);
        }
        e
    }

    fn undo(&mut self, mark: usize) {
        while self.log.len() > mark {
            let (s, f) = self.log.pop().expect("log entry");
            self.slot[s as usize] = f;
        }
    }

    fn block(&mut self, nodes: &[Node]) {
        for n in nodes {
            match n {
                Node::Inst(i) => {
                    let v = self.op(&i.op);
                    if let Some(d) = i.dst {
                        self.vals[d.0 as usize] = v;
                    }
                }
                Node::If { cond, then, els } => match self.vals[cond.0 as usize] {
                    Some(c) if c != 0.0 => self.block(then),
                    Some(_) => self.block(els),
                    None => self.either(then, els),
                },
                Node::Loop { pre, cond, body } => self.looped(pre, cond.0 as usize, body),
            }
        }
    }

    fn either(&mut self, then: &[Node], els: &[Node]) {
        let mark = self.log.len();
        self.block(then);
        let mut after: BTreeMap<u32, Fact> = self
            .entry(mark)
            .into_keys()
            .map(|s| (s, self.slot[s as usize]))
            .collect();
        self.undo(mark);
        self.block(els);
        for (s, f) in self.entry(mark) {
            after.entry(s).or_insert(f);
        }
        for (s, a) in after {
            let b = self.slot[s as usize];
            self.set(s, (a.0 && b.0, same(a.1, b.1)));
        }
    }

    fn looped(&mut self, pre: &[Node], cond: usize, body: &[Node]) {
        // the first test, with the facts at the loop's entry
        self.block(pre);
        let first = self.vals[cond];
        if first == Some(0.0) {
            return;
        }
        // any later pass: what the loop assigns is no longer a known constant
        let mut changed = Vec::new();
        stores(pre, &mut changed);
        stores(body, &mut changed);
        self.forget(&changed);
        self.block(pre);
        let mark = self.log.len();
        self.block(body);
        if first.is_none() {
            // the body may not run at all: its assignments are not certain
            for (s, f) in self.entry(mark) {
                self.set(s, (f.0, None));
            }
        }
        self.forget(&changed);
        self.block(pre);
    }

    fn forget(&mut self, slots: &[u32]) {
        for &s in slots {
            let (asg, c) = self.slot[s as usize];
            if c.is_some() {
                self.set(s, (asg, None));
            }
        }
    }

    /// The value of an operation if parameters alone decide it.
    fn op(&mut self, op: &Op) -> Option<f64> {
        let v = |x: &crate::ir::Val| self.vals[x.0 as usize];
        match op {
            Op::ConstR(x) => Some(*x),
            Op::ConstI(x) => Some(*x as f64),
            Op::ConstS(x) => Some(*x as f64),
            Op::Param(p) => Some(self.inst.params[*p as usize]),
            Op::ParamGiven(p) => Some(self.inst.given[*p as usize] as u8 as f64),
            Op::PortConnected(p) => Some(self.inst.port_connected[*p as usize] as u8 as f64),
            Op::Env(Env::Temperature) => Some(self.temperature),
            Op::Env(Env::Mfactor) => Some(1.0),
            Op::Un(f, a) => v(a).map(|a| un(*f, a)),
            Op::Bin(f, a, b) => {
                let (a, b) = (v(a)?, v(b)?);
                match f {
                    BinF::EqS | BinF::NeS => {
                        let s = &self.inst.strings;
                        let eq = s[a as usize] == s[b as usize];
                        Some((eq == (*f == BinF::EqS)) as u8 as f64)
                    }
                    _ => bin(*f, a, b).ok(),
                }
            }
            Op::Select(c, a, b) => match v(c) {
                Some(c) => v(if c != 0.0 { a } else { b }),
                None => same(v(a), v(b)),
            },
            Op::Load(x) => {
                let i = x.0 as usize;
                self.read[i] |= !self.slot[i].0;
                self.slot[i].1
            }
            Op::Store(x, a) => {
                let c = v(a);
                self.stored[x.0 as usize] = true;
                self.set(x.0, (true, c));
                None
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests;

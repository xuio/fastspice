//! `.hb` decks: expressions with a memory or the explicit time become expressions without, plus
//! linear elements that `.hb` takes exactly, one phasor per line (fs-core hb/mod.rs).
//!
//! - `ddt(y)`: a B source holds a node at `y`, a capacitor `C` ([`DDT_C`]) leads from it into a
//!   0 V source; the current of that source is `C dy/dt`.
//! - `idt(y)`, `sdt(y)`: a B source holds an inductor `L` ([`IDT_L`]) at `y`; its current `i` has
//!   `L di/dt = y`. At 0 Hz the
//!   inductor forces the mean of `y` to 0, as any settled state must have it; `i` then follows
//!   from the circuit around it. Where nothing depends on it the matrix is singular: refused
//!   (fs-core), because the mean would be that of the start. An initial value has no say in a
//!   settled state; a reset argument stays as it is and is refused.
//! - `delay(y, T)` with a constant `T`: a matched line without loss (1 ohm, `T`) behind a B source at
//!   `y`; the far end is `y(t - T)`.
//! - `sin(a*time + r)`, `cos(...)` with a constant `a` and an `r` without the explicit time:
//!   `sin(a t) cos(r) + cos(a t) sin(r)`, where `sin(a t)` and `cos(a t)` are SINE sources of
//!   the frequency `a / 2 pi`. The time enters nowhere else, so the expression repeats with
//!   that frequency. Any other use of `time` stays and is refused.
//!
//! These elements run all the time. In `.tran` a call in an arm of `if` stands still while the arm is
//! not selected (`ExprPool::held_calls`): such an `idt` or `delay` stays and is refused (fs-core), such
//! a `ddt` runs on, with a NOTICE: its value while the arm is selected is that of the derivative.
//!
//! A condition of constants and `temp` is the same during the whole run. It is decided first
//! ([`Elab::hb_arms`]), with the value that the run gives it: the other arm does not exist, so a
//! call in it neither runs nor is refused. The third operand of `delay` is never evaluated and
//! goes the same way.
//!
//! The elements carry the name of the element whose expression they come from (`b1#ddt1`) and are
//! synthetic: they are not saved.

use std::collections::HashMap as Map;
use std::f64::consts::PI;

use fs_ir::{
    Analysis, Circuit, ExprId, ExprNode, InstKind, Leaf, Op, Param, Source, SrcLoc, Value, Wave,
    WaveKind,
};

use super::Elab;
use crate::Severity;
use fs_expr::prim::{self, truth};

/// The capacitor of `ddt` and the inductor of `idt`: at 1 kHz to 1 GHz `wC` and `1 / wL` are of the
/// size of a circuit's conductances (1 F would be 1e9 S there and cost the matrix 7 digits); a
/// power of two, so that taking it out again is exact.
const DDT_C: f64 = 1.0 / (1u64 << 30) as f64;
const IDT_L: f64 = 1.0 / (1u64 << 20) as f64;

/// What the pass knows about the expressions it has seen.
#[derive(Default)]
struct Seen {
    /// Circuit temperature.
    temp: f64,
    /// Values of the expressions that are the same during the whole run, and the expressions
    /// with the arms that are taken ([`Elab::hb_arms`]).
    fixed: Map<ExprId, Option<f64>>,
    taken: Map<ExprId, ExprId>,
    /// Old expression to new one.
    new: Map<ExprId, ExprId>,
    /// (reads the explicit time, reads the own voltage of a charge or flux)
    leaves: Map<ExprId, (bool, bool)>,
    /// The sources `sin(a t)` and `cos(a t)` by `a`.
    waves: Map<(u64, bool), ExprId>,
    /// Elements made so far per owner and role.
    count: Map<(String, &'static str), usize>,
    /// `e = a * time + r` ([`Elab::hb_affine`]).
    affine: Map<ExprId, Option<(f64, ExprId)>>,
    /// Calls of the present expression that `.tran` stops at times.
    held: Vec<ExprId>,
    /// The last element with a NOTICE about its `ddt`.
    told: String,
}

impl Elab<'_> {
    /// Rewrites every expression of a `.hb` deck (module docs).
    pub(super) fn hb_memory(&mut self, c: &Circuit) {
        if !(c.analyses.iter()).any(|a| matches!(a, Analysis::Hb { .. })) {
            return;
        }
        // no element card is open: nothing may match the last card's port terminals
        self.term_pending.clear();
        self.term_seq = 0;
        let mut seen = Seen {
            temp: c.temp,
            ..Seen::default()
        };
        for k in 0..self.insts.len() {
            // (`x` is the state of a `.machine`)
            if self.insts[k].kind == InstKind::LtMachine {
                continue;
            }
            let owner = self.insts[k].name.to_string();
            let loc = self.insts[k].loc.unwrap_or(SrcLoc { file: 0, line: 0 });
            for j in 0..self.insts[k].params.len() {
                if let Value::Expr(e) = self.insts[k].params[j].value {
                    let e = self.hb_expr(e, &owner, loc, &mut seen);
                    self.insts[k].params[j].value = Value::Expr(e);
                }
            }
            if let Some(e) = self.insts[k].laplace.as_ref().map(|l| l.input) {
                let e = self.hb_expr(e, &owner, loc, &mut seen);
                if let Some(l) = &mut self.insts[k].laplace {
                    l.input = e;
                }
            }
        }
    }

    /// `root` without what no state of the run evaluates (module docs); its other nodes stay as
    /// they are.
    fn hb_arms(&mut self, root: ExprId, s: &mut Seen) -> ExprId {
        let mut todo = vec![(root, false)];
        while let Some((e, ready)) = todo.pop() {
            if s.taken.contains_key(&e) {
                continue;
            }
            let ExprNode::Op(op, args) = self.pool.pool.get(e) else {
                s.taken.insert(e, e);
                continue;
            };
            let (op, mut args) = (*op, args.clone());
            match op {
                Op::If => {
                    if let Some(c) = self.hb_fixed(args[0], s) {
                        let arm = args[if truth(c) { 1 } else { 2 }];
                        match s.taken.get(&arm) {
                            Some(&to) => {
                                s.taken.insert(e, to);
                            }
                            None => todo.extend([(e, true), (arm, false)]),
                        }
                        continue;
                    }
                }
                Op::Delay => args.truncate(2),
                _ => {}
            }
            if !ready {
                todo.push((e, true));
                todo.extend(args.iter().map(|&a| (a, false)));
                continue;
            }
            let mut new: Vec<ExprId> = args.iter().map(|a| s.taken[a]).collect();
            // an exponent that becomes a number would be another power than the one that runs
            if op == Op::Pow && new.len() == 2 && !self.is_const(args[1]) && self.is_const(new[1]) {
                new[1] = args[1];
            }
            let same = matches!(self.pool.pool.get(e), ExprNode::Op(_, old) if *old == new);
            let to = if same { e } else { self.pool.op(op, new, true) };
            s.taken.insert(e, to);
        }
        s.taken[&root]
    }

    fn is_const(&self, e: ExprId) -> bool {
        matches!(self.pool.pool.get(e), ExprNode::Const(_))
    }

    /// The value of `root` during the whole run, by the rules of the run; `None`: it can change.
    fn hb_fixed(&self, root: ExprId, s: &mut Seen) -> Option<f64> {
        let mut todo = vec![(root, false)];
        while let Some((e, ready)) = todo.pop() {
            if s.fixed.contains_key(&e) {
                continue;
            }
            let v = match self.pool.pool.get(e) {
                ExprNode::Const(v) => Some(*v),
                ExprNode::Leaf(Leaf::Temp) => Some(s.temp),
                ExprNode::Leaf(_) => None,
                ExprNode::Op(_, a) if !ready => {
                    todo.push((e, true));
                    todo.extend(a.iter().map(|&a| (a, false)));
                    continue;
                }
                ExprNode::Op(op, a) => {
                    let v: Option<Vec<f64>> = a.iter().map(|a| s.fixed[a]).collect();
                    v.and_then(|v| match op {
                        Op::Ddt | Op::Sdt | Op::Delay | Op::Hold => None,
                        Op::Table if v.len() < 3 || v.len() % 2 == 0 => None,
                        Op::Table => Some(prim::table(v[0], &v[1..], &mut Vec::new()).0),
                        // the power that keeps the sign: only with a number as the exponent, not with
                        // `temp`, whatever its value is
                        Op::Pow if v.len() == 2 && v[1].trunc() == v[1] && self.is_const(a[1]) => {
                            prim::fold(*op, &v)
                        }
                        _ => (prim::arity(*op) == Some(v.len())).then(|| prim::eval(*op, &v)),
                    })
                }
            };
            s.fixed.insert(e, v);
        }
        s.fixed[&root]
    }

    fn hb_expr(&mut self, root: ExprId, owner: &str, loc: SrcLoc, s: &mut Seen) -> ExprId {
        let root = self.hb_arms(root, s);
        s.held = self.pool.pool.held_calls(root);
        if s.held.is_empty() {
            return self.hb_rewrite(root, owner, loc, s);
        }
        // the same call can run all the time in another expression
        let others = std::mem::take(&mut s.new);
        let e = self.hb_rewrite(root, owner, loc, s);
        s.new = others;
        s.held.clear();
        e
    }

    fn hb_rewrite(&mut self, root: ExprId, owner: &str, loc: SrcLoc, s: &mut Seen) -> ExprId {
        // operands first, without recursion: an expression can be deep
        let mut todo = vec![(root, false)];
        while let Some((e, ready)) = todo.pop() {
            if s.new.contains_key(&e) {
                continue;
            }
            let (op, args) = match self.pool.pool.get(e) {
                ExprNode::Op(op, args) => (*op, args.clone()),
                _ => {
                    s.new.insert(e, e);
                    continue;
                }
            };
            if !ready {
                todo.push((e, true));
                todo.extend(args.iter().map(|&a| (a, false)));
                continue;
            }
            let args: Vec<ExprId> = args.iter().map(|a| s.new[a]).collect();
            let to = match op {
                Op::Ddt | Op::Sdt | Op::Delay => {
                    let held = s.held.contains(&e);
                    self.hb_call(op, &args, held, owner, loc, s)
                }
                Op::Sin | Op::Cos => self.hb_wave(op, args[0], owner, loc, s),
                _ => None,
            };
            let to = to.unwrap_or_else(|| self.pool.op(op, args, true));
            s.new.insert(e, to);
        }
        s.new[&root]
    }

    /// The current of an auxiliary element times a constant.
    fn hb_scaled(&mut self, name: String, by: f64, loc: SrcLoc) -> ExprId {
        let i = self.hb_current(name, loc);
        let by = self.pool.konst(by);
        self.pool.op(Op::Mul, vec![i, by], true)
    }

    /// A stateful call as elements; `None`: it stays (and is refused by name).
    fn hb_call(
        &mut self,
        op: Op,
        args: &[ExprId],
        held: bool,
        owner: &str,
        loc: SrcLoc,
        s: &mut Seen,
    ) -> Option<ExprId> {
        let y = args[0];
        if args.iter().any(|&a| self.reads(a, s).1) {
            return None;
        }
        let num = |v: f64| Value::Num(v);
        match op {
            Op::Ddt => {
                if self.pool.get_const(y).is_some() {
                    return Some(self.pool.konst(0.0));
                }
                let other =
                    |&e: &ExprId| !matches!(self.pool.pool.get(e), ExprNode::Op(Op::Ddt, _));
                if held && s.held.iter().any(other) {
                    // refused for the other one
                    return None;
                }
                if held && s.told != owner {
                    s.told = owner.to_string();
                    self.diags.push(
                        Severity::Notice,
                        "fs:hb:ddt-in-if",
                        Some(loc),
                        format!(
                            ".hb: {owner}: ddt() in an arm of if() runs on while the arm is not \
                             selected; .tran holds its argument there, so its first value after \
                             the change is another one"
                        ),
                    );
                }
                let name = s.name(owner, "ddt");
                let a = self.hb_follow(&name, y, loc)?;
                let b = self.internal(&format!("{name}b"));
                let c = [("value", num(DDT_C))];
                self.hb_push(
                    format!("{name}c"),
                    InstKind::Capacitor,
                    &[a, b],
                    &c,
                    None,
                    loc,
                )?;
                let zero = Source {
                    dc: Some(0.0),
                    ac: None,
                    wave: None,
                };
                let v = format!("{name}i");
                self.hb_push(v.clone(), InstKind::Vsource, &[b, 0], &[], Some(zero), loc)?;
                Some(self.hb_scaled(v, 1.0 / DDT_C, loc))
            }
            Op::Sdt => {
                if held {
                    return None;
                }
                let reset = args.get(2).map(|&r| self.pool.get_const(r));
                if !matches!(reset, None | Some(Some(0.0))) || self.pool.get_const(y).is_some() {
                    return None;
                }
                let name = s.name(owner, "idt");
                let a = self.hb_follow(&name, y, loc)?;
                let l = [
                    ("value", num(IDT_L)),
                    ("rser", num(0.0)),
                    ("rpar", num(0.0)),
                ];
                // (`.hb` names it among the initial conditions it ignores)
                let ic = (args.get(1).map(|&a| self.pool.get_const(a))).filter(|v| *v != Some(0.0));
                let l: Vec<_> = (l.into_iter())
                    .chain(ic.map(|v| ("ic", num(v.unwrap_or(1.0)))))
                    .collect();
                let i = format!("{name}i");
                self.hb_push(i.clone(), InstKind::Inductor, &[a, 0], &l, None, loc)?;
                Some(self.hb_scaled(i, IDT_L, loc))
            }
            _ => {
                let td = self.pool.get_const(args[1]).filter(|t| t.is_finite())?;
                if td == 0.0 || self.pool.get_const(y).is_some() {
                    return Some(y);
                }
                if td < 0.0 || held {
                    return None;
                }
                let name = s.name(owner, "delay");
                let a = self.hb_follow(&name, y, loc)?;
                let b = self.internal(&format!("{name}b"));
                let t = [("z0", num(1.0)), ("td", num(td))];
                self.hb_push(
                    format!("{name}t"),
                    InstKind::TLine,
                    &[a, 0, b, 0],
                    &t,
                    None,
                    loc,
                )?;
                // (a controlled source as the 1 ohm: it has no noise)
                let g = [("value", num(1.0))];
                self.hb_push(
                    format!("{name}g"),
                    InstKind::Vccs,
                    &[b, 0, b, 0],
                    &g,
                    None,
                    loc,
                )?;
                Some(self.pool.leaf(Leaf::V(b)))
            }
        }
    }

    /// `sin` or `cos` of `e` where the explicit time enters as `a * time` only.
    fn hb_wave(
        &mut self,
        op: Op,
        e: ExprId,
        owner: &str,
        loc: SrcLoc,
        s: &mut Seen,
    ) -> Option<ExprId> {
        if !self.reads(e, s).0 {
            return None;
        }
        let (a, r) = self.hb_affine(e, s)?;
        if !a.is_finite() {
            return None;
        }
        if a == 0.0 {
            return Some(self.pool.op(op, vec![r], true));
        }
        let sin = self.hb_tone(a, false, owner, loc, s)?;
        let cos = self.hb_tone(a, true, owner, loc, s)?;
        let (sr, cr) = (
            self.pool.op(Op::Sin, vec![r], true),
            self.pool.op(Op::Cos, vec![r], true),
        );
        let (p, q, sum) = match op {
            Op::Sin => ((sin, cr), (cos, sr), Op::Add),
            _ => ((cos, cr), (sin, sr), Op::Sub),
        };
        let p = self.pool.op(Op::Mul, vec![p.0, p.1], true);
        let q = self.pool.op(Op::Mul, vec![q.0, q.1], true);
        Some(self.pool.op(sum, vec![p, q], true))
    }

    /// `e = a * time + r`, `r` without the explicit time.
    fn hb_affine(&mut self, e: ExprId, s: &mut Seen) -> Option<(f64, ExprId)> {
        if let Some(&known) = s.affine.get(&e) {
            return known;
        }
        let r = self.hb_affine_of(e, s);
        s.affine.insert(e, r);
        r
    }

    fn hb_affine_of(&mut self, e: ExprId, s: &mut Seen) -> Option<(f64, ExprId)> {
        if !self.reads(e, s).0 {
            return Some((0.0, e));
        }
        let (op, x) = match self.pool.pool.get(e) {
            ExprNode::Leaf(Leaf::Time) => return Some((1.0, self.pool.konst(0.0))),
            ExprNode::Op(op, x) => (*op, x.clone()),
            _ => return None,
        };
        let part = match op {
            Op::Neg => {
                let (a, r) = self.hb_affine(x[0], s)?;
                (-a, self.pool.op(Op::Neg, vec![r], true))
            }
            Op::Add | Op::Sub => {
                let (a, r) = self.hb_affine(x[0], s)?;
                let (b, q) = self.hb_affine(x[1], s)?;
                let b = if op == Op::Add { b } else { -b };
                (a + b, self.pool.op(op, vec![r, q], true))
            }
            Op::Mul => {
                let (k, y) = match (self.pool.get_const(x[0]), self.pool.get_const(x[1])) {
                    (Some(_), _) => (x[0], x[1]),
                    (_, Some(_)) => (x[1], x[0]),
                    _ => return None,
                };
                let (a, r) = self.hb_affine(y, s)?;
                (
                    a * self.pool.get_const(k)?,
                    self.pool.op(op, vec![k, r], true),
                )
            }
            Op::Div => {
                let k = self.pool.get_const(x[1])?;
                let (a, r) = self.hb_affine(x[0], s)?;
                (a / k, self.pool.op(op, vec![r, x[1]], true))
            }
            _ => return None,
        };
        Some(part)
    }

    /// The node of a source `sin(a t)` or `cos(a t)`.
    fn hb_tone(
        &mut self,
        a: f64,
        cos: bool,
        owner: &str,
        loc: SrcLoc,
        s: &mut Seen,
    ) -> Option<ExprId> {
        if let Some(&e) = s.waves.get(&(a.to_bits(), cos)) {
            return Some(e);
        }
        let name = s.name(owner, "time");
        let n = self.internal(&name);
        let amp = if cos { 1.0 } else { a.signum() };
        let phase = if cos { 90.0 } else { 0.0 };
        let wave = Wave {
            kind: WaveKind::Sin,
            args: vec![0.0, amp, a.abs() / (2.0 * PI), 0.0, 0.0, phase],
            ncycles: None,
            pwl: Vec::new(),
            pwl_repeat: None,
            samples: None,
        };
        let v = Source {
            dc: None,
            ac: None,
            wave: Some(wave),
        };
        self.hb_push(name, InstKind::Vsource, &[n, 0], &[], Some(v), loc)?;
        let e = self.pool.leaf(Leaf::V(n));
        s.waves.insert((a.to_bits(), cos), e);
        Some(e)
    }

    /// Which special leaves `e` has.
    fn reads(&self, root: ExprId, s: &mut Seen) -> (bool, bool) {
        let mut todo = vec![(root, false)];
        while let Some((e, ready)) = todo.pop() {
            if s.leaves.contains_key(&e) {
                continue;
            }
            let v = match self.pool.pool.get(e) {
                ExprNode::Leaf(l) => (*l == Leaf::Time, *l == Leaf::X),
                ExprNode::Const(_) => (false, false),
                ExprNode::Op(_, a) if ready => (a.iter()).fold((false, false), |v, a| {
                    let w = s.leaves[a];
                    (v.0 || w.0, v.1 || w.1)
                }),
                ExprNode::Op(_, a) => {
                    todo.push((e, true));
                    todo.extend(a.iter().map(|&a| (a, false)));
                    continue;
                }
            };
            s.leaves.insert(e, v);
        }
        s.leaves[&root]
    }

    /// A node held at `y`.
    fn hb_follow(&mut self, name: &str, y: ExprId, loc: SrcLoc) -> Option<u32> {
        let n = self.internal(name);
        let v = [("v", Value::Expr(y))];
        self.hb_push(name.into(), InstKind::BehavioralV, &[n, 0], &v, None, loc)?;
        Some(n)
    }

    /// The current of a new element with a branch.
    fn hb_current(&mut self, name: String, loc: SrcLoc) -> ExprId {
        let k = self.currents.len() as u32;
        self.current_ix.insert((name.clone(), None), k);
        self.currents.push((name, None, loc));
        self.pool.leaf(Leaf::DeviceCurrent(k))
    }

    fn hb_push(
        &mut self,
        name: String,
        kind: InstKind,
        nodes: &[u32],
        params: &[(&str, Value)],
        source: Option<Source>,
        loc: SrcLoc,
    ) -> Option<()> {
        let mut i = self.inst(name, kind, nodes.to_vec(), loc);
        i.flags.synthetic = true;
        i.params = (params.iter())
            .map(|(k, v)| Param {
                key: (*k).into(),
                value: v.clone(),
            })
            .collect();
        i.source = source;
        match self.push(i) {
            Ok(_) => Some(()),
            Err(e) => {
                self.diags.push(e.sev, e.key, Some(loc), e.msg);
                None
            }
        }
    }
}

impl Seen {
    fn name(&mut self, owner: &str, role: &'static str) -> String {
        let n = self.count.entry((owner.to_string(), role)).or_insert(0);
        *n += 1;
        format!("{owner}#{role}{n}")
    }
}

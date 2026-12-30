//! Canonical form of an instance's expressions (shared structure for T0 and T1).
//!
//! A [`Canon`] is the reachable sub-DAG of the IR pool for a list of roots, renumbered in
//! **canonical order**: depth-first post-order from the roots in order, operands left to right,
//! each DAG node visited once. Leaves become *variables* (controlling unknowns that carry a
//! tangent: `V(u)` with u != ground, `I(branch)`, `x`), *parameters* (inputs without tangent:
//! `time`, `temp`, `V(0)`) or *constant slots* (one slot per use, so the shape does not depend on
//! coincidences of constant values). Variables and parameters are numbered by first appearance.
//!
//! **Controlling-unknown order** (stamp fold) = variable order.
//!
//! The shape key encodes everything except constant values and the identity of variables, so all
//! instances with equal keys share one T1 program.
//!
//! **Stateful calls** (`ddt`, `sdt`/`idt`, `delay`/`absdelay`; accepted only by
//! [`Canon::with_state`]) are rewritten into ordinary ops over their operands and per-lane
//! *state parameters* ([`CNode::SPar`], inputs without tangent like `time`, numbered after the
//! leaf parameters) that the owning device sets before each step from its states (LTspice
//! 17.2.4 rules, probes `tests/decks/front/fe2/sdt/`):
//!
//! | call | value | state parameters |
//! |---|---|---|
//! | `ddt(x)` | `(x - X) * r` | `X` (x at the previous point), `r` (`1/h`; 0 in the OP) |
//! | `idt(x[, ic[, rst]])` | `rst ? ic : w*ic + (Y + hh*(x + X))` | `w` (1 in the OP, else 0), `Y`, `hh` (`h/2`, 0 in the OP and on the first step), `X` |
//! | `hold(x)` (internal, the condition of an `if` that reads a device terminal current) | `w*x + X` | `w` (1 in the OP, else 0), `X` (x at the previous accepted point) |
//! | `delay(x, td[, tmax])` | `w*x + c` (constant `td`), `(w*td > 0)*x + c` (variable `td`: 0 in the OP for `td <= 0`) | `w` (1 in the OP, else 0), `c` (the history at `t - td`) |
//!
//! `rst` is an ordinary `if` (a decision). Each call also appends the values its state update
//! reads as extra roots ([`Call::roots`]) after the caller's roots; [`Canon::live_calls`] tells
//! from the decision bits which calls LTspice's lazy `if` evaluated.

use std::collections::HashMap;

use fs_ir::{ExprId, ExprNode, ExprPool, Leaf, Op};
use fs_spec::{fmax, fmin};

use crate::prim;

/// A construct the expression compiler does not support (a decline with a feature key).
#[derive(Clone, Debug, PartialEq)]
pub struct Unsupported {
    pub key: String,
    pub message: String,
}

impl Unsupported {
    fn new(key: impl Into<String>, message: impl Into<String>) -> Self {
        Unsupported {
            key: key.into(),
            message: message.into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum CNode {
    Var(u16),
    Par(u16),
    Const(u32),
    Op(Op, Vec<u32>),
    /// `a ** n` with `n` a constant integer written in the expression (operand 1 is a Const
    /// node): sign-correct power (probe f6c_clamp). The flag is `n <= 0`: the tangent's factor
    /// `n * a**(n-1)` can be non-finite and is guarded. It is part of the shape, so
    /// programs with `n >= 1` carry no guard.
    PowInt(u32, u32, bool),
    /// State parameter `k` of a stateful call (module docs): parameter number
    /// `pars.len() + k`, no tangent, never flagged.
    SPar(u16),
    /// Small-signal canon only ([`Canon::for_ac`]): the value of a stateful call (node
    /// `value`, the state rewrite at the state parameters given) carried as *pseudo-variable*
    /// `var` (`>= vars.len()`): its tangent is the unit vector of `var`, so the tangents of
    /// the roots w.r.t. the pseudo-variables are the partial derivatives by the call values.
    Pseudo {
        var: u16,
        value: u32,
    },
}

/// First provisional pseudo-variable number ([`Canon::for_ac`]; above any real variable).
const PSEUDO_BASE: u16 = 0x8000;

/// Kind of a stateful call (module docs).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CallKind {
    /// `ddt(x)`: 2 state parameters `[X, r]`.
    Ddt,
    /// `sdt`/`idt(x[, ic[, rst]])`: 4 state parameters `[w, Y, hh, X]`.
    Idt,
    /// `delay`/`absdelay(x, td[, tmax])`: 2 state parameters `[w, c]`.
    Delay,
    /// `hold(x)` (internal op): 2 state parameters `[w, X]`.
    Hold,
}

impl CallKind {
    /// State parameters per call.
    pub fn n_spars(self) -> usize {
        match self {
            CallKind::Ddt | CallKind::Delay | CallKind::Hold => 2,
            CallKind::Idt => 4,
        }
    }
}

/// One stateful call of a canonical form.
#[derive(Clone, Debug, PartialEq)]
pub struct Call {
    pub kind: CallKind,
    /// Canonical node of the call's value (its liveness is the call's).
    pub node: u32,
    /// First state parameter (index among the state parameters).
    pub spar: u16,
    /// Root indices (into [`Canon::roots`]) of what the state update reads: `ddt` `[x, x]`,
    /// `idt` `[x, value]`, `delay` `[x, td]`.
    pub roots: [u32; 2],
    /// `delay`: the constant slot of `td` when `td` is a constant (its history can be pruned).
    pub td_slot: Option<u32>,
    /// [`Canon::for_ac`]: the pseudo-variable carrying the call's value (None otherwise).
    pub pseudo: Option<u16>,
}

/// One decision: node, which predicate of the node (Limit has 2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Decision {
    pub node: u32,
    pub which: u8,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Canon {
    pub nodes: Vec<CNode>,
    /// Derivative support per node: sorted variable indices whose tangent is not structurally
    /// zero.
    pub deps: Vec<Vec<u16>>,
    pub roots: Vec<u32>,
    pub vars: Vec<Leaf>,
    pub pars: Vec<Leaf>,
    /// Constant values per slot.
    pub consts: Vec<f64>,
    pub decisions: Vec<Decision>,
    /// Stateful calls in canonical order (empty unless built by [`Canon::with_state`]).
    pub calls: Vec<Call>,
    /// State parameters (after the leaf parameters).
    pub n_spars: usize,
    /// The caller's roots (`roots[..n_main]`); the calls' update roots follow.
    pub n_main: usize,
    /// Decision index of each `if` node (`u32::MAX` for other nodes).
    pub if_dec: Vec<u32>,
    /// Pseudo-variables ([`Canon::for_ac`]; 0 otherwise): variables `vars.len()..n_vars()`.
    pub n_pseudo: usize,
}

struct Builder<'a> {
    pool: &'a ExprPool,
    c: Canon,
    memo: HashMap<ExprId, u32>,
    var_ix: HashMap<Leaf, u16>,
    par_ix: HashMap<Leaf, u16>,
    /// Stateful calls allowed ([`Canon::with_state`]).
    state: bool,
    /// Call values as pseudo-variables ([`Canon::for_ac`]).
    ac: bool,
    /// Update roots of the calls, appended after the caller's roots.
    extra: Vec<u32>,
    /// The pseudo-variable of the call being built (provisional number, see `pseudo`).
    cur_pseudo: Option<u16>,
}

fn union(a: &[u16], b: &[u16]) -> Vec<u16> {
    let mut v: Vec<u16> = a.iter().chain(b).copied().collect();
    v.sort_unstable();
    v.dedup();
    v
}

impl Builder<'_> {
    fn push(&mut self, n: CNode, deps: Vec<u16>) -> u32 {
        self.c.nodes.push(n);
        self.c.deps.push(deps);
        self.c.if_dec.push(u32::MAX);
        (self.c.nodes.len() - 1) as u32
    }

    fn node(&mut self, id: ExprId) -> Result<u32, Unsupported> {
        if let Some(&k) = self.memo.get(&id) {
            return Ok(k);
        }
        let k = match self.pool.get(id) {
            ExprNode::Const(v) => {
                // per use: not memoized
                let s = self.c.consts.len() as u32;
                self.c.consts.push(*v);
                return Ok(self.push(CNode::Const(s), Vec::new()));
            }
            ExprNode::Leaf(leaf) => self.leaf(*leaf)?,
            ExprNode::Op(op, args) => self.op(*op, args)?,
        };
        self.memo.insert(id, k);
        Ok(k)
    }

    fn leaf(&mut self, leaf: Leaf) -> Result<u32, Unsupported> {
        let is_var = match leaf {
            Leaf::V(0) | Leaf::Time | Leaf::Temp => false,
            Leaf::V(_) | Leaf::Branch(_) | Leaf::X => true,
            Leaf::DeviceCurrent(_) => {
                return Err(Unsupported::new(
                    "lt:bfunc:i(device)",
                    "current of an element without a branch unknown in a run-time expression",
                ));
            }
            Leaf::S => {
                return Err(Unsupported::new(
                    "lt:bfunc:s",
                    "Laplace variable outside a Laplace element",
                ));
            }
        };
        if is_var {
            let n = self.var_ix.len();
            let ix = *self.var_ix.entry(leaf).or_insert(n as u16);
            if ix as usize == self.c.vars.len() {
                self.c.vars.push(leaf);
            }
            Ok(self.push(CNode::Var(ix), vec![ix]))
        } else {
            let n = self.par_ix.len();
            let ix = *self.par_ix.entry(leaf).or_insert(n as u16);
            if ix as usize == self.c.pars.len() {
                self.c.pars.push(leaf);
            }
            Ok(self.push(CNode::Par(ix), Vec::new()))
        }
    }

    fn op(&mut self, op: Op, args: &[ExprId]) -> Result<u32, Unsupported> {
        match op {
            Op::Ddt | Op::Sdt | Op::Delay if self.state => return self.call(op, args),
            Op::Ddt | Op::Sdt | Op::Delay => {
                return Err(Unsupported::new(
                    format!("lt:bfunc:{}", format!("{op:?}").to_lowercase()),
                    "stateful expression function outside a behavioral source",
                ));
            }
            // without states (other devices) and in the small-signal canon: `x` itself (the
            // operating point's value, which is also the OP form of the state rewrite)
            Op::Hold if self.state && !self.ac => return self.call(op, args),
            Op::Hold if args.len() == 1 => return self.node(args[0]),
            _ => {}
        }
        let ok = match prim::arity(op) {
            Some(n) => args.len() == n,
            None => args.len() >= 3 && args.len() % 2 == 1,
        };
        if !ok {
            return Err(Unsupported::new(
                "lt:expr:arity",
                format!("{op:?} with {} operands", args.len()),
            ));
        }
        // integer-constant exponent: sign-correct power
        if op == Op::Pow {
            if let ExprNode::Const(n) = self.pool.get(args[1]) {
                if n.is_finite() && n.trunc() == *n {
                    let a = self.node(args[0])?;
                    let b = self.node(args[1])?;
                    let deps = self.c.deps[a as usize].clone();
                    return Ok(self.push(CNode::PowInt(a, b, *n < 1.0), deps));
                }
            }
        }
        let mut ks = Vec::with_capacity(args.len());
        for &a in args {
            ks.push(self.node(a)?);
        }
        self.op_node(op, ks)
    }

    /// Push `op` over canonical operands `ks`: tangent support and decisions.
    fn op_node(&mut self, op: Op, ks: Vec<u32>) -> Result<u32, Unsupported> {
        let deps = if prim::zero_derivative(op) {
            Vec::new()
        } else if op == Op::Table {
            if ks[1..].iter().any(|&k| !self.c.deps[k as usize].is_empty()) {
                return Err(Unsupported::new(
                    "lt:bfunc:table:dynamic-points",
                    "table() points depending on unknowns",
                ));
            }
            self.c.deps[ks[0] as usize].clone()
        } else {
            ks.iter()
                .fold(Vec::new(), |acc, &k| union(&acc, &self.c.deps[k as usize]))
        };
        let me = self.push(CNode::Op(op, ks), deps);
        let n_dec = match op {
            Op::If | Op::U | Op::Stp | Op::Buf | Op::Inv => 1,
            Op::Eq | Op::Ne | Op::Lt | Op::Le | Op::Gt | Op::Ge => 1,
            Op::Limit => 2,
            _ => 0,
        };
        if op == Op::If {
            self.c.if_dec[me as usize] = self.c.decisions.len() as u32;
        }
        for which in 0..n_dec {
            self.c.decisions.push(Decision { node: me, which });
        }
        Ok(me)
    }

    fn spar(&mut self) -> u32 {
        let k = self.c.n_spars as u16;
        self.c.n_spars += 1;
        self.push(CNode::SPar(k), Vec::new())
    }

    /// Rewrite a stateful call (module docs). Operand counts: `ddt` 1, `sdt` 1..=3, `delay`
    /// 2..=3 (the third, LTspice's maximum delay, does not change results: probes
    /// `dl_tmax`, `dlz_tmaxs`, `dlh_tmax`; it is not evaluated).
    fn call(&mut self, op: Op, args: &[ExprId]) -> Result<u32, Unsupported> {
        let (kind, ok) = match op {
            Op::Ddt => (CallKind::Ddt, args.len() == 1),
            Op::Sdt => (CallKind::Idt, (1..=3).contains(&args.len())),
            Op::Hold => (CallKind::Hold, args.len() == 1),
            _ => (CallKind::Delay, (2..=3).contains(&args.len())),
        };
        if !ok {
            return Err(Unsupported::new(
                "lt:expr:arity",
                format!("{op:?} with {} operands", args.len()),
            ));
        }
        let x = self.node(args[0])?;
        let spar = self.c.n_spars as u16;
        let (node, roots, td_slot) = match kind {
            CallKind::Ddt => {
                // (x - X) * r
                let xp = self.spar();
                let r = self.spar();
                let d = self.op_node(Op::Sub, vec![x, xp])?;
                let v = self.op_node(Op::Mul, vec![d, r])?;
                (self.pseudo(v), [x, x], None)
            }
            CallKind::Idt => {
                let ic = match args.get(1) {
                    Some(&a) => self.node(a)?,
                    None => self.node_const(0.0),
                };
                let rst = match args.get(2) {
                    Some(&a) => Some(self.node(a)?),
                    None => None,
                };
                // w*ic + (Y + hh*(x + X))
                let w = self.spar();
                let y = self.spar();
                let hh = self.spar();
                let xp = self.spar();
                let s = self.op_node(Op::Add, vec![x, xp])?;
                let inc = self.op_node(Op::Mul, vec![hh, s])?;
                let acc = self.op_node(Op::Add, vec![y, inc])?;
                let wic = self.op_node(Op::Mul, vec![w, ic])?;
                let v = self.op_node(Op::Add, vec![wic, acc])?;
                // the integrator (not the reset arm) is the small-signal call
                let mut v = self.pseudo(v);
                if let Some(rst) = rst {
                    v = self.op_node(Op::If, vec![rst, ic, v])?;
                }
                (v, [x, v], None)
            }
            CallKind::Hold => {
                // w*x + X: x in the OP (w = 1, X = 0), X in the transient (w = 0; the front end
                // passes a truth value 0/1 as x, so 0*x is exactly 0)
                let w = self.spar();
                let xp = self.spar();
                let wx = self.op_node(Op::Mul, vec![w, x])?;
                let v = self.op_node(Op::Add, vec![wx, xp])?;
                (v, [x, x], None)
            }
            CallKind::Delay => {
                let td = self.node(args[1])?;
                let td_slot = match self.c.nodes[td as usize] {
                    CNode::Const(s) => {
                        let v = self.c.consts[s as usize];
                        // LTspice: "A constant delay must be specified as positive definite."
                        // (fatal; probes dl_zero, dl_neg)
                        if !(v > 0.0 && v.is_finite()) {
                            return Err(Unsupported::new(
                                "lt:bfunc:delay:td-nonpositive",
                                format!("delay() with the constant delay {v}"),
                            ));
                        }
                        Some(s)
                    }
                    _ => None,
                };
                let w = self.spar();
                let c = self.spar();
                let wx = if td_slot.is_some() {
                    // constant td > 0: w*x + c
                    self.op_node(Op::Mul, vec![w, x])?
                } else {
                    // variable td: (w*td > 0)*x + c. In the OP (w = 1) the value is x for
                    // td > 0 and 0 for td <= 0 (LTspice, probes q3 d1_*: dlz_zerov, dlz_negv
                    // write 0 at t = 0); in the transient (w = 0) the decision is constantly
                    // false (no G4 flips from it) and the value is c.
                    let wtd = self.op_node(Op::Mul, vec![w, td])?;
                    let zero = self.node_const(0.0);
                    let g = self.op_node(Op::Gt, vec![wtd, zero])?;
                    self.op_node(Op::Mul, vec![g, x])?
                };
                let v = self.op_node(Op::Add, vec![wx, c])?;
                (self.pseudo(v), [x, td], td_slot)
            }
        };
        let first = self.extra.len() as u32;
        self.extra.push(roots[0]);
        self.extra.push(roots[1]);
        self.c.calls.push(Call {
            kind,
            node,
            spar,
            // provisional: positions among the extra roots, made absolute at the end
            roots: [first, first + 1],
            td_slot,
            pseudo: self.cur_pseudo.take(),
        });
        Ok(node)
    }

    /// [`Canon::for_ac`]: wrap a call's value node `v` into a fresh pseudo-variable (numbered
    /// provisionally from [`PSEUDO_BASE`], renumbered after the real variables by `build`).
    /// Without `ac`: `v` itself.
    fn pseudo(&mut self, v: u32) -> u32 {
        if !self.ac {
            return v;
        }
        let var = PSEUDO_BASE + self.c.n_pseudo as u16;
        self.c.n_pseudo += 1;
        self.cur_pseudo = Some(var);
        self.push(CNode::Pseudo { var, value: v }, vec![var])
    }

    /// A constant slot created by the canonicalizer (an omitted `ic` is 0).
    fn node_const(&mut self, v: f64) -> u32 {
        let s = self.c.consts.len() as u32;
        self.c.consts.push(v);
        self.push(CNode::Const(s), Vec::new())
    }
}

impl Canon {
    /// Canonicalize the expressions `roots` of `pool`. Stateful calls are declined
    /// (`lt:bfunc:ddt|sdt|delay`): only behavioral sources give them states.
    pub fn new(pool: &ExprPool, roots: &[ExprId]) -> Result<Canon, Unsupported> {
        Canon::build(pool, roots, false, false)
    }

    /// [`Canon::new`] accepting stateful calls (module docs): the caller provides their state
    /// parameters and updates their states.
    pub fn with_state(pool: &ExprPool, roots: &[ExprId]) -> Result<Canon, Unsupported> {
        Canon::build(pool, roots, true, false)
    }

    /// Small-signal linearisation canon of a behavioral source's expressions:
    /// [`Canon::with_state`] with every stateful call's value wrapped into a
    /// [`CNode::Pseudo`] variable (`Call::pseudo`; for `idt` the integrator, inside the reset
    /// `if`). Evaluated (T0 only) at the operating point with the OP state parameters, the
    /// tangents of the roots w.r.t. the real and the pseudo-variables are the partial
    /// derivatives that the small-signal chain rule combines with each call's transfer
    /// function (`jw`, `1/(jw)`, `exp(-jw td)`). Never compiled to T1.
    pub fn for_ac(pool: &ExprPool, roots: &[ExprId]) -> Result<Canon, Unsupported> {
        Canon::build(pool, roots, true, true)
    }

    fn build(
        pool: &ExprPool,
        roots: &[ExprId],
        state: bool,
        ac: bool,
    ) -> Result<Canon, Unsupported> {
        let mut b = Builder {
            pool,
            c: Canon {
                nodes: Vec::new(),
                deps: Vec::new(),
                roots: Vec::new(),
                vars: Vec::new(),
                pars: Vec::new(),
                consts: Vec::new(),
                decisions: Vec::new(),
                calls: Vec::new(),
                n_spars: 0,
                n_main: roots.len(),
                if_dec: Vec::new(),
                n_pseudo: 0,
            },
            memo: HashMap::new(),
            var_ix: HashMap::new(),
            par_ix: HashMap::new(),
            state,
            ac,
            extra: Vec::new(),
            cur_pseudo: None,
        };
        for &r in roots {
            if r as usize >= pool.nodes.len() {
                return Err(Unsupported::new("lt:expr:invalid", "root out of range"));
            }
            let k = b.node(r)?;
            b.c.roots.push(k);
        }
        let n = b.c.roots.len() as u32;
        b.c.roots.extend_from_slice(&b.extra);
        for call in &mut b.c.calls {
            call.roots = [call.roots[0] + n, call.roots[1] + n];
        }
        if b.c.n_pseudo > 0 {
            // pseudo-variables after the real ones (order-preserving: deps stay sorted)
            let nv = b.c.vars.len();
            if nv + b.c.n_pseudo > PSEUDO_BASE as usize {
                return Err(Unsupported::new(
                    "lt:bfunc:ac:size",
                    "too many variables for the small-signal linearisation",
                ));
            }
            let map = |v: u16| {
                if v >= PSEUDO_BASE {
                    v - PSEUDO_BASE + nv as u16
                } else {
                    v
                }
            };
            for d in &mut b.c.deps {
                d.iter_mut().for_each(|v| *v = map(*v));
            }
            for node in &mut b.c.nodes {
                if let CNode::Pseudo { var, .. } = node {
                    *var = map(*var);
                }
            }
            for call in &mut b.c.calls {
                call.pseudo = call.pseudo.map(map);
            }
        }
        Ok(b.c)
    }

    /// All parameters: the leaf parameters, then the state parameters.
    pub fn n_pars(&self) -> usize {
        self.pars.len() + self.n_spars
    }

    /// Liveness of the stateful calls under LTspice's lazy `if` (only the selected arm is
    /// evaluated; probes `use_if`, `use_if_per`, `use_if_ddt`, `use_if_dl`, `dlh_if`), from the
    /// decision bits of an evaluation: `live[k]` for call `k`. One shared function for every
    /// tier (both produce the same bits). `scratch` is resized to the node count.
    pub fn live_calls(&self, bits: &[bool], scratch: &mut Vec<bool>, live: &mut [bool]) {
        scratch.clear();
        scratch.resize(self.nodes.len(), false);
        for &r in &self.roots[..self.n_main] {
            scratch[r as usize] = true;
        }
        for i in (0..self.nodes.len()).rev() {
            if !scratch[i] {
                continue;
            }
            match &self.nodes[i] {
                CNode::Op(Op::If, a) => {
                    scratch[a[0] as usize] = true;
                    let sel = if bits[self.if_dec[i] as usize] {
                        a[1]
                    } else {
                        a[2]
                    };
                    scratch[sel as usize] = true;
                }
                CNode::Op(_, a) => {
                    for &x in a {
                        scratch[x as usize] = true;
                    }
                }
                CNode::PowInt(a, b, _) => {
                    scratch[*a as usize] = true;
                    scratch[*b as usize] = true;
                }
                CNode::Pseudo { value, .. } => scratch[*value as usize] = true,
                CNode::Var(_) | CNode::Par(_) | CNode::Const(_) | CNode::SPar(_) => {}
            }
        }
        for (o, c) in live.iter_mut().zip(&self.calls) {
            *o = scratch[c.node as usize];
        }
    }

    /// Structure key: equal keys ⇒ one shared T1 program (constants and variable identities
    /// excluded; parameter kinds included).
    pub fn shape_key(&self) -> Vec<u64> {
        let mut k = Vec::with_capacity(self.nodes.len() * 3 + 8);
        k.push(self.vars.len() as u64);
        for p in &self.pars {
            k.push(match p {
                Leaf::Time => 1,
                Leaf::Temp => 2,
                _ => 3,
            });
        }
        k.push(u64::MAX);
        for n in &self.nodes {
            match n {
                CNode::Var(i) => k.extend([1, *i as u64]),
                CNode::Par(i) => k.extend([2, *i as u64]),
                CNode::Const(s) => k.extend([3, *s as u64]),
                CNode::PowInt(a, b, guard) => {
                    k.extend([if *guard { 9 } else { 4 }, *a as u64, *b as u64])
                }
                CNode::Op(op, args) => {
                    k.extend([5, op_code(*op), args.len() as u64]);
                    k.extend(args.iter().map(|&a| a as u64));
                }
                CNode::SPar(i) => k.extend([6, *i as u64]),
                CNode::Pseudo { var, value } => k.extend([7, *var as u64, *value as u64]),
            }
        }
        k.push(u64::MAX);
        k.extend(self.roots.iter().map(|&r| r as u64));
        if !self.calls.is_empty() {
            k.extend([u64::MAX, self.n_main as u64, self.n_spars as u64]);
            for c in &self.calls {
                k.extend([
                    c.kind as u64,
                    c.node as u64,
                    c.spar as u64,
                    c.roots[0] as u64,
                    c.roots[1] as u64,
                    c.td_slot.map_or(u64::MAX, |s| s as u64),
                ]);
            }
        }
        k
    }

    /// 64-bit FNV-1a hash of [`Canon::shape_key`] (group keys; collisions only merge
    /// planning groups, which then compare full keys).
    pub fn shape_hash(&self) -> u64 {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for w in self.shape_key() {
            for byte in w.to_le_bytes() {
                h ^= byte as u64;
                h = h.wrapping_mul(0x0100_0000_01b3);
            }
        }
        h
    }

    /// Variables with a tangent: the real ones (`vars`), then the pseudo-variables.
    pub fn n_vars(&self) -> usize {
        self.vars.len() + self.n_pseudo
    }

    /// Per decision: `true` when its flip can change the expression's value only through the
    /// decision of an `if` (G4, condition-only decisions): a truth-valued decision
    /// node (comparison, `buf`, `inv`, `u`, `stp`) that is no root and whose every use is the
    /// condition of an `if` or an operand of a logic operator (`!`, `&`, `|`, `^`) whose own
    /// uses all qualify. Such a flip with the `if` decisions unchanged leaves the value as it
    /// was; a flip that changes a branch flips that `if`'s decision too.
    pub fn condition_only(&self) -> Vec<bool> {
        let n = self.nodes.len();
        let mut cond = vec![true; n];
        // held conditions: the nodes of each `hold` rewrite `w*x + X`, and its update roots
        // (which are no use of `x` by the expression)
        let mut held = vec![false; n];
        let mut hold_root = vec![false; self.roots.len()];
        for c in self.calls.iter().filter(|c| c.kind == CallKind::Hold) {
            held[c.node as usize] = true;
            if let CNode::Op(Op::Add, a) = &self.nodes[c.node as usize] {
                held[a[0] as usize] = true;
            }
            for &r in &c.roots {
                hold_root[r as usize] = true;
            }
        }
        for (k, &r) in self.roots.iter().enumerate() {
            if !hold_root[k] {
                cond[r as usize] = false;
            }
        }
        // operands precede their users: in reverse order every use of node `i` is seen before
        // `i`'s own operands are marked
        for i in (0..n).rev() {
            match &self.nodes[i] {
                CNode::Op(op, args) => {
                    for (q, &a) in args.iter().enumerate() {
                        let ok = match op {
                            Op::If => q == 0,
                            Op::Not | Op::And | Op::Or | Op::Xor => cond[i],
                            // a held condition (`if` condition through its state rewrite
                            // `w*x + X`): its comparisons decide nothing within a step
                            Op::Mul | Op::Add if held[i] => cond[i],
                            _ => false,
                        };
                        if !ok {
                            cond[a as usize] = false;
                        }
                    }
                }
                CNode::PowInt(a, b, _) => {
                    cond[*a as usize] = false;
                    cond[*b as usize] = false;
                }
                CNode::Pseudo { value, .. } => cond[*value as usize] = false,
                CNode::Var(_) | CNode::Par(_) | CNode::Const(_) | CNode::SPar(_) => {}
            }
        }
        self.decisions
            .iter()
            .map(|d| {
                let CNode::Op(op, _) = &self.nodes[d.node as usize] else {
                    return false;
                };
                cond[d.node as usize]
                    && matches!(
                        op,
                        Op::Eq
                            | Op::Ne
                            | Op::Lt
                            | Op::Le
                            | Op::Gt
                            | Op::Ge
                            | Op::Buf
                            | Op::Inv
                            | Op::U
                            | Op::Stp
                    )
            })
            .collect()
    }

    /// Per decision: a flip at which the expression can jump and whose crossing value is a
    /// continuous control: a comparison, `u`, `stp`, `buf` or `inv`, or an `if` whose condition
    /// is no truth value itself (`if(V(a), ..)`). The `if` over a comparison is none (its
    /// crossing value jumps with the comparison, which stands for it), nor are the kinks of
    /// `limit`, `min`, `max` and `abs`, nor a comparison that only makes such a kink
    /// (`if(x>0, k*x, 0)`, [`Canon::kinks`]), nor what a `hold` decides
    /// (`fs_bloc`).
    pub fn locatable(&self) -> Vec<bool> {
        let truth = |n: u32| {
            matches!(
                &self.nodes[n as usize],
                CNode::Op(
                    Op::Eq
                        | Op::Ne
                        | Op::Lt
                        | Op::Le
                        | Op::Gt
                        | Op::Ge
                        | Op::Buf
                        | Op::Inv
                        | Op::U
                        | Op::Stp
                        | Op::Not
                        | Op::And
                        | Op::Or
                        | Op::Xor,
                    _
                )
            )
        };
        // held conditions (`hold`): their value changes when a point is accepted, not where a
        // control crosses; `held` = the call and the condition behind it
        let mut held = vec![false; self.nodes.len()];
        for c in self.calls.iter().filter(|c| c.kind == CallKind::Hold) {
            held[c.node as usize] = true;
            for &r in &c.roots {
                held[self.roots[r as usize] as usize] = true;
            }
        }
        // users follow their operands
        for i in (0..self.nodes.len()).rev() {
            if let CNode::Op(Op::Not | Op::And | Op::Or | Op::Xor, a) = &self.nodes[i] {
                if held[i] {
                    a.iter().for_each(|&x| held[x as usize] = true);
                }
            }
        }
        let kink = self.kinks();
        self.decisions
            .iter()
            .map(|d| match &self.nodes[d.node as usize] {
                _ if held[d.node as usize] || kink[d.node as usize] => false,
                CNode::Op(Op::If, a) => !truth(a[0]) && !held[a[0] as usize],
                CNode::Op(
                    Op::Lt | Op::Le | Op::Gt | Op::Ge | Op::Buf | Op::Inv | Op::U | Op::Stp,
                    a,
                ) => !a.iter().any(|&x| truth(x)),
                _ => false,
            })
            .collect()
    }

    /// The expression has a function with a steep part between two flat ones (`limit`, `uramp`,
    /// `min`, `max`, `tanh`, `atan`, `table`), so its value can pass an edge that no comparison
    /// shows. False with a stateful function (`ddt`, `idt`, `delay`,
    /// ..): its value depends on the step, not on the inputs alone.
    pub fn steep(&self) -> bool {
        self.calls.is_empty()
            && self.nodes.iter().any(|n| {
                let CNode::Op(op, _) = n else { return false };
                matches!(
                    op,
                    Op::Limit | Op::Uramp | Op::Min | Op::Max | Op::Tanh | Op::Atan | Op::Table
                )
            })
    }

    /// Per node: a comparison (`<`, `<=`, `>`, `>=`) at whose crossing the expression does not
    /// jump: every use of it is the condition of an `if` whose two branches are the same
    /// where the two sides are equal, as in `if(x>0, k*x, 0)`, which is `k*max(x,0)`. None in an
    /// expression with a `ddt`, whose value can jump at a kink.
    fn kinks(&self) -> Vec<bool> {
        let n = self.nodes.len();
        if self.calls.iter().any(|c| c.kind == CallKind::Ddt) {
            return vec![false; n];
        }
        let (mut used, mut jump) = (vec![false; n], vec![false; n]);
        self.roots.iter().for_each(|&r| jump[r as usize] = true);
        for node in &self.nodes {
            let args: &[u32] = match node {
                CNode::Op(Op::If, a) => {
                    let c = a[0] as usize;
                    used[c] = true;
                    jump[c] = jump[c] || !self.kink(a);
                    &a[1..]
                }
                CNode::Op(_, a) => a,
                CNode::PowInt(a, b, _) => &[*a, *b],
                CNode::Pseudo { value, .. } => &[*value],
                CNode::Var(_) | CNode::Par(_) | CNode::Const(_) | CNode::SPar(_) => &[],
            };
            args.iter().for_each(|&x| jump[x as usize] = true);
        }
        used.iter().zip(jump).map(|(&u, j)| u && !j).collect()
    }

    /// The `if` with the operands `a` has a comparison as its condition, and its branches are the
    /// same where the two sides of that are equal. They are compared with one side replaced by
    /// the other, at fixed values of the leaves, and must be rational in the leaves (`+ - * /`,
    /// integer powers): two different ones differ there. Anything else counts as a jump.
    fn kink(&self, a: &[u32]) -> bool {
        let CNode::Op(Op::Lt | Op::Le | Op::Gt | Op::Ge, side) = &self.nodes[a[0] as usize] else {
            return false;
        };
        let same = |from: u32, to: u32| {
            !matches!(self.nodes[from as usize], CNode::Const(_))
                && (0..KINK_PROBES).all(|p| {
                    let mut left = KINK_NODES;
                    let Some((to, _)) = self.rational(to, p, None, &mut left) else {
                        return false;
                    };
                    let mut v = |b| self.rational(b, p, Some((from, to)), &mut left);
                    // equal to rounding: `mx`, `my` bound the terms the values are made of
                    matches!((v(a[1]), v(a[2])), (Some((x, mx)), Some((y, my)))
                        if (x - y).abs() <= 16.0 * f64::EPSILON * (mx + my))
                })
        };
        same(side[0], side[1]) || same(side[1], side[0])
    }

    /// Value of node `n` and the sum of the magnitudes of its terms, at probe `p` of the leaves
    /// and with the value `sub.1` for every node equal to `sub.0`; None: not rational, or more
    /// than `left` nodes.
    fn rational(
        &self,
        n: u32,
        p: u32,
        sub: Option<(u32, f64)>,
        left: &mut u32,
    ) -> Option<(f64, f64)> {
        *left = left.checked_sub(1)?;
        if let Some((from, to)) = sub {
            if self.same_node(n, from, left) {
                return Some((to, to.abs()));
            }
        }
        // distinct values in 1..2 without a simple relation to each other
        let leaf = |k: usize| {
            let x = (k as f64 + 1.0) * (0.618_033_988_749_894_9 + 0.137_035_999 * f64::from(p));
            let v = 1.0 + (x - x.floor());
            Some((v, v))
        };
        match &self.nodes[n as usize] {
            CNode::Var(k) => leaf(*k as usize),
            CNode::Par(k) => leaf(self.vars.len() + *k as usize),
            CNode::SPar(k) => leaf(self.vars.len() + self.pars.len() + *k as usize),
            CNode::Const(s) => {
                let v = self.consts[*s as usize];
                Some((v, v.abs()))
            }
            CNode::PowInt(a, b, _) => {
                let ((a, ma), (b, _)) = (
                    self.rational(*a, p, sub, left)?,
                    self.rational(*b, p, sub, left)?,
                );
                let v = prim::pow_int(a, b);
                Some((v, fmax(v.abs(), prim::pow_int(ma, b)) * fmax(b.abs(), 1.0)))
            }
            CNode::Pseudo { .. } => None,
            CNode::Op(Op::Neg, a) => self.rational(a[0], p, sub, left).map(|(v, m)| (-v, m)),
            CNode::Op(op @ (Op::Add | Op::Sub | Op::Mul | Op::Div), a) => {
                let ((x, mx), (y, my)) = (
                    self.rational(a[0], p, sub, left)?,
                    self.rational(a[1], p, sub, left)?,
                );
                let v = prim::eval(*op, &[x, y]);
                let m = match op {
                    Op::Add | Op::Sub => mx + my,
                    Op::Mul => mx * my,
                    _ => (mx / y.abs()) * (my / y.abs()),
                };
                (v.is_finite() && m.is_finite()).then_some((v, m))
            }
            CNode::Op(..) => None,
        }
    }

    /// The same expression (constants by value: a slot per use).
    fn same_node(&self, a: u32, b: u32, left: &mut u32) -> bool {
        if a == b || *left == 0 {
            return a == b;
        }
        *left -= 1;
        match (&self.nodes[a as usize], &self.nodes[b as usize]) {
            (CNode::Const(x), CNode::Const(y)) => {
                self.consts[*x as usize] == self.consts[*y as usize]
            }
            (CNode::Op(p, x), CNode::Op(q, y)) => {
                p == q
                    && x.len() == y.len()
                    && x.iter().zip(y).all(|(&x, &y)| self.same_node(x, y, left))
            }
            (CNode::PowInt(a, b, _), CNode::PowInt(x, y, _)) => {
                self.same_node(*a, *x, left) && self.same_node(*b, *y, left)
            }
            (x, y) => x == y,
        }
    }

    pub fn has_dep(&self, node: u32, var: usize) -> bool {
        self.deps[node as usize]
            .binary_search(&(var as u16))
            .is_ok()
    }
}

/// Probe points of [`Canon::kink`], and the nodes it looks at for each at most (a larger `if`
/// counts as a jump).
const KINK_PROBES: u32 = 3;
const KINK_NODES: u32 = 1000;

fn op_code(op: Op) -> u64 {
    // stable within a build; only used for equality of shapes
    op as u64
}

/// Decision bit and crossing value of decision `which` of `op` at operand values `a`
/// `if` → (c > 0.5, c - 0.5); `u`/`stp` → (x > 0, x); `buf` → (x > 0.5, x - 0.5);
/// `inv` → (x <= 0.5, x - 0.5); comparisons → (result, a - b); `limit` 0 → (x > lo, x - lo),
/// 1 → (max(x, lo) < hi, x - hi).
pub fn decide(op: Op, which: u8, a: &[f64]) -> (bool, f64) {
    match op {
        Op::If => (a[0] > 0.5, a[0] - 0.5),
        Op::U | Op::Stp => (a[0] > 0.0, a[0]),
        Op::Buf => (a[0] > 0.5, a[0] - 0.5),
        Op::Inv => (a[0] <= 0.5, a[0] - 0.5),
        Op::Eq | Op::Ne | Op::Lt | Op::Le | Op::Gt | Op::Ge => {
            (prim::eval(op, a) != 0.0, a[0] - a[1])
        }
        Op::Limit => {
            let lo = fmin(a[1], a[2]);
            if which == 0 {
                (a[0] > lo, a[0] - lo)
            } else {
                let hi = fmax(a[1], a[2]);
                (fmax(a[0], lo) < hi, a[0] - hi)
            }
        }
        _ => unreachable!("{op:?} has no decision"),
    }
}

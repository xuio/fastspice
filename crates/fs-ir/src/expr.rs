//! Expression DAG with LTspice semantics. One pool per circuit, topologically
//! ordered (operands before users), hash-consed (constants compared by bits).
//!
//! Semantics source of truth: the reference converter's expression evaluator
//! (validated against LTspice 17.2.4). Truth is `x > 0.5` everywhere. New ops are appended.

use serde::{Deserialize, Serialize};

use crate::{InstId, UnknownId};

pub type ExprId = u32;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Leaf {
    /// Node voltage (V(a,b) is lowered to Sub(V(a), V(b))).
    V(UnknownId),
    /// Branch current unknown (I(V1), I(L1), I(E1), ...).
    Branch(UnknownId),
    /// Current of an element without a branch unknown (I(R1), I(D1), ...); the compiler resolves
    /// it through the device.
    DeviceCurrent(InstId),
    Time,
    Temp,
    /// Laplace variable.
    S,
    /// The `x` of `Q=f(x)` / `Flux=f(x)`; in the expressions of an `LtMachine` its `state`.
    X,
}

/// Operators and functions. Arity in brackets; "bool" = 1.0/0.0 result.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Op {
    // arithmetic
    Neg,
    Add,
    Sub,
    Mul,
    Div,
    /// `**` and `pow()`: C pow (negative base with fractional exponent = NaN).
    Pow,
    // comparisons (bool)
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    // logic on truth (x > 0.5) (bool)
    Not,
    And,
    Or,
    /// `^` is XOR in LTspice.
    Xor,
    /// `if(c,a,b)` and `c ? a : b` [3]: c > 0.5 selects a.
    If,
    // functions
    Abs,
    /// sqrt(x<0) = 0 at param level (run-time rule: probe F6).
    Sqrt,
    Exp,
    /// `ln`/`log`.
    Ln,
    Log10,
    Sin,
    Cos,
    Tan,
    Asin,
    Acos,
    Atan,
    Atan2,
    Sinh,
    Cosh,
    Tanh,
    Asinh,
    Acosh,
    Atanh,
    Hypot,
    Min,
    Max,
    /// limit(x, a, b): clamp with bounds in either order [3].
    Limit,
    /// table(x, x1, y1, ...): piecewise linear, clamped, points sorted [odd >= 3].
    Table,
    /// |x|**y.
    Pwr,
    /// sgn(x)*|x|**y.
    Pwrs,
    Sgn,
    /// x > 0 ? 1 : 0 (0 at x = 0).
    U,
    /// max(x, 0).
    Uramp,
    /// Truncation.
    Int,
    Floor,
    Ceil,
    /// sgn(x)*floor(|x|+0.5).
    Round,
    /// x > 0.5.
    Buf,
    /// x <= 0.5.
    Inv,
    /// PSpice STP(x): x > 0 ? 1 : 0 (semantics to confirm in LTspice).
    Stp,
    Uplim,
    Dnlim,
    // stateful (time-domain operators; the compiler gives them state)
    Ddt,
    /// sdt/idt: time integral.
    Sdt,
    /// delay(x, td).
    Delay,
    /// Internal (not in the netlist language): `hold(x)` = `x` at the previous accepted
    /// point in a transient, `x` itself elsewhere. The front end wraps the condition of an
    /// `if` that reads a device terminal current (expression items).
    Hold,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ExprNode {
    Const(f64),
    Leaf(Leaf),
    Op(Op, Vec<ExprId>),
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ExprPool {
    pub nodes: Vec<ExprNode>,
}

impl ExprPool {
    pub fn get(&self, id: ExprId) -> &ExprNode {
        &self.nodes[id as usize]
    }

    /// Append a node (no hash-consing here; the front end owns interning).
    pub fn push(&mut self, n: ExprNode) -> ExprId {
        self.nodes.push(n);
        (self.nodes.len() - 1) as ExprId
    }

    /// The calls with a memory that `root` evaluates in some states only: a way to them leads
    /// through one arm of an `if`, and no other way is there in every state (a call that stands in
    /// both arms always runs). LTspice's `if` is lazy: such a call stands still while its arm is not
    /// selected. The third operand of `delay` is never evaluated.
    ///
    /// Every condition counts as one that can change. One that is the same during the whole run is
    /// decided before (fs-front, `Elab::hb_arms`); taking both of its arms as running would call a
    /// call always running that never runs.
    pub fn held_calls(&self, root: ExprId) -> Vec<ExprId> {
        use std::collections::{BTreeMap, BTreeSet};
        let call = |op: &Op| matches!(op, Op::Ddt | Op::Sdt | Op::Delay | Op::Hold);
        let args = |e: ExprId| -> &[ExprId] {
            match self.get(e) {
                ExprNode::Op(Op::Delay, a) => &a[..a.len().min(2)],
                ExprNode::Op(_, a) => a,
                _ => &[],
            }
        };
        // per node: the calls that some state and that every state runs
        type Calls = BTreeSet<ExprId>;
        let mut of: BTreeMap<ExprId, (Calls, Calls)> = BTreeMap::new();
        let mut todo = vec![(root, false)];
        while let Some((e, ready)) = todo.pop() {
            if of.contains_key(&e) {
                continue;
            }
            if !ready {
                todo.push((e, true));
                todo.extend(args(e).iter().map(|&a| (a, false)));
                continue;
            }
            let of_args: Vec<_> = args(e).iter().map(|a| &of[a]).collect();
            let mut some: Calls = of_args.iter().flat_map(|a| a.0.iter().copied()).collect();
            let mut every: Calls = match (self.get(e), &of_args[..]) {
                (ExprNode::Op(Op::If, _), [c, a, b]) => {
                    c.1.union(&(&a.1 & &b.1)).copied().collect()
                }
                _ => of_args.iter().flat_map(|a| a.1.iter().copied()).collect(),
            };
            if matches!(self.get(e), ExprNode::Op(op, _) if call(op)) {
                some.insert(e);
                every.insert(e);
            }
            of.insert(e, (some, every));
        }
        let (some, every) = &of[&root];
        some.difference(every).copied().collect()
    }

    /// Operands precede users; leaf indices in range.
    pub fn validate(&self, n_unknowns: u32, n_instances: u32) -> Result<(), String> {
        for (i, n) in self.nodes.iter().enumerate() {
            match n {
                ExprNode::Op(_, args) => {
                    if args.iter().any(|&a| a as usize >= i) {
                        return Err(format!("expr {i}: operand not before user"));
                    }
                }
                ExprNode::Leaf(Leaf::V(u) | Leaf::Branch(u)) if *u >= n_unknowns => {
                    return Err(format!("expr {i}: unknown out of range"));
                }
                ExprNode::Leaf(Leaf::DeviceCurrent(d)) if *d >= n_instances => {
                    return Err(format!("expr {i}: instance out of range"));
                }
                _ => {}
            }
        }
        Ok(())
    }
}

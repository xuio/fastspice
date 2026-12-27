//! G-OPPIN detector (read-only: counters and a NOTICE line, fs-cli job.rs).
//!
//! At a transient OP with `.ic` constraints, a one-sided behavioural current clamp
//! (`I = limit(x, 0, Imax)`, also behind `if` branches) that conducts a tiny current, at most
//! [`G_OPPIN_I`], holds its node against a nA-level push (an error-amplifier integrator at its
//! clamp in a corpus deck: gm +50 nA into ~1 GOhm, the clamp sinks 59 nA). That OP is a true DC
//! equilibrium, but LTspice 17.2.4 started such a deck from a non-equilibrium state with the
//! integrator at its other clamp (accepted as an LTspice-side deviation), so the two
//! trajectories can differ from t = 0. The detector names the clamps; it never changes a value.
//!
//! Evaluation: the B source's expression tree at the OP solution `x` (time 0, the circuit
//! temperature) with LTspice's run-time function rules ([`fs_expr::prim::eval`]); an expression
//! that reads a device current, a table or a stateful operator other than `ddt` (0 at the OP),
//! `delay`/`hold` (their argument at the OP) is skipped.

use fs_ir::{Circuit, ExprId, ExprNode, InstKind, Leaf, Op, Value};

/// Largest clamp current that counts as "held by a tiny net current" (A).
pub const G_OPPIN_I: f64 = 1e-6;

/// One engaged clamp: instance index and its OP current (A, with the multiplier `m`).
pub type OppinHit = (u32, f64);

/// The engaged one-sided current clamps at the OP solution `x` (empty without `.ic`). A clamp
/// current at or below `abstol` (A) is not counted: Newton's current test cannot tell it from 0
/// (a corpus deck: a second clamp at its 0 bound conducted < 0.5 pA, roundoff).
pub fn detect(c: &Circuit, x: &[f64], abstol: f64) -> Vec<OppinHit> {
    let mut hits = Vec::new();
    if c.ic.is_empty() {
        return hits;
    }
    for (k, inst) in c.instances.iter().enumerate() {
        if inst.kind != InstKind::BehavioralI {
            continue;
        }
        let Some(root) = inst.params.iter().find_map(|p| match p.value {
            Value::Expr(e) if p.key == "i" => Some(e),
            _ => None,
        }) else {
            continue;
        };
        let mut ev = Eval {
            c,
            x,
            memo: Default::default(),
        };
        let Some(lim) = ev.output_limit(root, 0) else {
            continue;
        };
        let (Some(i), Some(a), Some(b)) =
            (ev.val(root), ev.limit_bound(lim, 1), ev.limit_bound(lim, 2))
        else {
            continue;
        };
        // one-sided: one bound exactly 0, the other not
        let other = if a == 0.0 {
            b
        } else if b == 0.0 {
            a
        } else {
            continue;
        };
        let i_out = i * inst.m;
        if other != 0.0 && i_out.abs() > abstol && i.abs() < other.abs() && i_out.abs() <= G_OPPIN_I
        {
            hits.push((k as u32, i_out));
        }
    }
    hits
}

struct Eval<'a> {
    c: &'a Circuit,
    x: &'a [f64],
    memo: std::collections::HashMap<ExprId, Option<f64>>,
}

impl Eval<'_> {
    /// The `limit()` node that produces the value of `id`: `id` itself, or the taken branch of an
    /// `if` (at most 16 levels).
    fn output_limit(&mut self, id: ExprId, depth: u32) -> Option<ExprId> {
        if depth > 16 || id as usize >= self.c.exprs.nodes.len() {
            return None;
        }
        match self.c.exprs.get(id) {
            ExprNode::Op(Op::Limit, a) if a.len() == 3 => Some(id),
            ExprNode::Op(Op::If, a) if a.len() == 3 => {
                let (cond, t, f) = (a[0], a[1], a[2]);
                let taken = if fs_expr::prim::truth(self.val(cond)?) {
                    t
                } else {
                    f
                };
                self.output_limit(taken, depth + 1)
            }
            _ => None,
        }
    }

    fn limit_bound(&mut self, lim: ExprId, k: usize) -> Option<f64> {
        match self.c.exprs.get(lim) {
            ExprNode::Op(Op::Limit, a) => self.val(a[k]),
            _ => None,
        }
    }

    /// The value of `id` at the OP (None: not evaluable here).
    fn val(&mut self, id: ExprId) -> Option<f64> {
        if let Some(v) = self.memo.get(&id) {
            return *v;
        }
        // operands precede users in the pool: an operand id below its user's bounds the
        // recursion depth by the pool size; refuse anything else
        let v = match self.c.exprs.nodes.get(id as usize)? {
            ExprNode::Const(v) => Some(*v),
            ExprNode::Leaf(l) => match *l {
                Leaf::V(u) | Leaf::Branch(u) => self.x.get(u as usize).copied(),
                Leaf::Time => Some(0.0),
                Leaf::Temp => Some(self.c.temp),
                Leaf::DeviceCurrent(_) | Leaf::S | Leaf::X => None,
            },
            ExprNode::Op(op, args) => {
                let (op, args) = (*op, args.clone());
                if args.iter().any(|&a| a >= id) {
                    None
                } else {
                    let mut a = Vec::with_capacity(args.len());
                    for &arg in &args {
                        a.push(self.val(arg));
                    }
                    let a: Option<Vec<f64>> = a.into_iter().collect();
                    a.and_then(|a| match op {
                        Op::Ddt => Some(0.0),
                        Op::Delay | Op::Hold => a.first().copied(),
                        Op::Sdt | Op::Table => None,
                        _ => (fs_expr::prim::arity(op) == Some(a.len()))
                            .then(|| fs_expr::prim::eval(op, &a)),
                    })
                }
            }
        };
        self.memo.insert(id, v);
        v
    }
}

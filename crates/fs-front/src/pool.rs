//! Hash-consing expression pool with exact constant folding.
//!
//! - Constants are interned by bit pattern, leaves and ops structurally.
//! - An op whose operands are all constants is folded, with the parameter semantics
//!   (`fs_spec::exprop`) in parameter context and with LTspice's B-source constant folding
//!   (`fs_expr::prim::fold`: run-time function rules, IEEE arithmetic without the ±1e200
//!   saturation) in run-time context, as LTspice does (probes `tests/decks/front/parity/ctx_*`,
//!   `mix_*`). A non-finite folded constant in run-time context raises the error flag where the
//!   run time reads it (G1). Stateful ops (`ddt sdt delay`) are never folded; `uplim`/`dnlim`
//!   fold in run-time context only (LTspice cannot resolve them in a parameter; probes
//!   `tests/decks/front/fe2/expr/ul_brace`, `ul_param`).
//! - `if`/ternary with a constant condition folds to the selected arm (equal to the run time's
//!   lazy-flag semantics); no other short-circuit folding (it would drop error flags).
//! - Run-time context only: LTspice's pre-run rewrites (`x/x` → 1, constant factors of `*`/`/`
//!   chains and terms of `+` chains combined, `/c` → `*(1/c)`; [`Pool::rewrite`]).

use fs_ir::fx::FxHashMap as HashMap;

use fs_ir::{ExprId, ExprNode, ExprPool, Leaf, Op};
use fs_spec::exprop;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Key {
    C(u64),
    L(Leaf),
    O(Op, Vec<ExprId>),
}

#[derive(Clone, Debug, Default)]
pub struct Pool {
    pub pool: ExprPool,
    map: HashMap<Key, ExprId>,
    /// How deep each expression is, for [`fs_spec::stack`]: `.func` calls make one deeper than its
    /// text was.
    levels: Vec<u32>,
}

/// Fold `op` on constant operands with the semantics of the context ("two evaluation
/// contexts"): parameter context `fs_spec::exprop::eval`, run-time (behavioural) context
/// `fs_expr::prim::fold`. None if the op is never folded.
pub fn fold(op: Op, a: &[f64], runtime: bool) -> Option<f64> {
    if runtime {
        fs_expr::prim::fold(op, a)
    } else {
        exprop::eval(op, a)
    }
}

impl Pool {
    fn intern(&mut self, n: ExprNode) -> ExprId {
        // the key takes the node's operand list (no copy on a hit, the common case); a miss
        // rebuilds the node from the key (`from_bits(to_bits(v))` is the identity)
        let k = match n {
            ExprNode::Const(v) => Key::C(v.to_bits()),
            ExprNode::Leaf(l) => Key::L(l),
            ExprNode::Op(o, a) => Key::O(o, a),
        };
        if let Some(&id) = self.map.get(&k) {
            return id;
        }
        let n = match &k {
            Key::C(b) => ExprNode::Const(f64::from_bits(*b)),
            Key::L(l) => ExprNode::Leaf(*l),
            Key::O(o, a) => ExprNode::Op(*o, a.clone()),
        };
        let levels = match &n {
            ExprNode::Op(_, a) => {
                let of = |i: &ExprId| self.levels.get(*i as usize).copied().unwrap_or(0);
                1 + a.iter().map(of).max().unwrap_or(0)
            }
            _ => 0,
        };
        fs_spec::stack::check(levels as usize);
        let id = self.pool.push(n);
        self.levels.push(levels);
        self.map.insert(k, id);
        id
    }

    pub fn konst(&mut self, v: f64) -> ExprId {
        self.intern(ExprNode::Const(v))
    }

    pub fn leaf(&mut self, l: Leaf) -> ExprId {
        self.intern(ExprNode::Leaf(l))
    }

    pub fn get_const(&self, id: ExprId) -> Option<f64> {
        match self.pool.get(id) {
            ExprNode::Const(v) => Some(*v),
            _ => None,
        }
    }

    /// Build `op(args)`, folding where exact (module docs).
    pub fn op(&mut self, op: Op, args: Vec<ExprId>, runtime: bool) -> ExprId {
        if op == Op::If {
            if let Some(c) = self.get_const(args[0]) {
                return if exprop::truth(c) { args[1] } else { args[2] };
            }
        }
        let consts: Option<Vec<f64>> = args.iter().map(|&a| self.get_const(a)).collect();
        if let Some(cs) = consts {
            if let Some(v) = fold(op, &cs, runtime) {
                return self.konst(v);
            }
        }
        if runtime && let Some(id) = self.rewrite(op, &args) {
            return id;
        }
        self.intern(ExprNode::Op(op, args))
    }

    /// `id` = `op` over one constant and one non-constant operand: (non-constant, constant,
    /// position of the constant).
    fn with_const(&self, id: ExprId, op: Op) -> Option<(ExprId, f64, usize)> {
        match self.pool.get(id) {
            ExprNode::Op(o, a) if *o == op && a.len() == 2 => {
                match (self.get_const(a[0]), self.get_const(a[1])) {
                    (None, Some(c)) => Some((a[0], c, 1)),
                    (Some(c), None) => Some((a[1], c, 0)),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// Structural equality up to the operand order of `+` and `*` (hash-consing makes equal
    /// sub-trees one id).
    fn equiv(&self, a: ExprId, b: ExprId) -> bool {
        if a == b {
            return true;
        }
        match (self.pool.get(a), self.pool.get(b)) {
            (ExprNode::Op(oa, xa), ExprNode::Op(ob, xb)) if oa == ob && xa.len() == xb.len() => {
                let same = xa.iter().zip(xb).all(|(&p, &q)| self.equiv(p, q));
                same || (matches!(oa, Op::Add | Op::Mul)
                    && xa.len() == 2
                    && self.equiv(xa[0], xb[1])
                    && self.equiv(xa[1], xb[0]))
            }
            _ => false,
        }
    }

    /// LTspice's pre-run rewrites of a B-source (run-time context) op whose operands are not all
    /// constant (probes q1/q1b, bit-level):
    /// - `x + 0`, `0 + x`, `x * 1`, `1 * x` → `x`;
    /// - `x / y` with `y` equal to `x` up to the operand order of `+`/`*` → 1; `(1/x)*x` and
    ///   `x*(1/x)` → 1 (not: `x*x/x`, `-x/x`, different nodes at equal voltages);
    /// - constant factors of a left-associative `*`/`/` chain combine: `(E op1 c1) op2 c2` and
    ///   `(c1*E) op2 c2` → `E*K`, `K` folded in IEEE from `c1` (`1/c1` for `/`) then `K*c2` or
    ///   `K/c2`; a single `E / c` → `E * (1/c)` (`c != 0`); another factor in between or
    ///   parentheses block it (`x*3*y*7`, `3*(x*7)` stay);
    /// - constant terms of a pure `+` chain combine: `(E + c1) + c2`, `(c1 + E) + c2` → `E + K`
    ///   (`-` blocks it).
    ///
    /// Not reproduced (only observable through NaN results LTspice writes, which are errors
    /// here, G1): `x*0` → 0, `x-x` → 0.
    fn rewrite(&mut self, op: Op, args: &[ExprId]) -> Option<ExprId> {
        let c = |p: &Pool, k: usize| args.get(k).and_then(|&a| p.get_const(a));
        match op {
            // `0 - x` is unary minus (it saturates like one: q1b `0-S` = -1e200)
            Op::Sub if args.len() == 2 && c(self, 0) == Some(0.0) => {
                Some(self.op(Op::Neg, vec![args[1]], true))
            }
            // `x - 0` → x (value-neutral; `V(z,0)` is `V(z)`: rt_simplify s29 `V(z,0)/V(z)` = 1)
            Op::Sub if args.len() == 2 && c(self, 1) == Some(0.0) => Some(args[0]),
            // `pow(x, 1)`, `x**1` → x (q1b: pow(2e200, 1) = 2e200, not saturated)
            Op::Pow if args.len() == 2 && c(self, 1) == Some(1.0) => Some(args[0]),
            Op::Add if args.len() == 2 => {
                if c(self, 1) == Some(0.0) {
                    return Some(args[0]);
                }
                if c(self, 0) == Some(0.0) {
                    return Some(args[1]);
                }
                if let Some(c2) = c(self, 1)
                    && let Some((e, c1, _)) = self.with_const(args[0], Op::Add)
                {
                    let k = self.konst(c1 + c2);
                    return Some(self.op(Op::Add, vec![e, k], true));
                }
                None
            }
            Op::Mul if args.len() == 2 => {
                if c(self, 1) == Some(1.0) {
                    return Some(args[0]);
                }
                if c(self, 0) == Some(1.0) {
                    return Some(args[1]);
                }
                // (1/x)*x, x*(1/x)
                let recip = |p: &Pool, r: ExprId, o: ExprId| match p.pool.get(r) {
                    ExprNode::Op(Op::Div, d) => p.get_const(d[0]) == Some(1.0) && p.equiv(d[1], o),
                    _ => false,
                };
                if recip(self, args[0], args[1]) || recip(self, args[1], args[0]) {
                    return Some(self.konst(1.0));
                }
                let c2 = c(self, 1)?;
                self.combine(args[0], |k| k * c2)
            }
            Op::Div if args.len() == 2 => {
                if self.equiv(args[0], args[1]) {
                    return Some(self.konst(1.0));
                }
                let c2 = c(self, 1)?;
                if let Some(id) = self.combine(args[0], |k| k / c2) {
                    return Some(id);
                }
                if c2 != 0.0 {
                    let k = self.konst(1.0 / c2);
                    return Some(self.intern(ExprNode::Op(Op::Mul, vec![args[0], k])));
                }
                None
            }
            _ => None,
        }
    }

    /// `l op2 c2` with `l` = `E*c1`, `c1*E` or `E/c1` (after the rewrites `E/c1` is `E*(1/c1)`):
    /// `E * f(c1)`, `f` applying `op2 c2` to the folded factor.
    fn combine(&mut self, l: ExprId, f: impl Fn(f64) -> f64) -> Option<ExprId> {
        let (e, c1, _) = self.with_const(l, Op::Mul)?;
        let k = self.konst(f(c1));
        Some(self.intern(ExprNode::Op(Op::Mul, vec![e, k])))
    }

    /// Rebuild the pool keeping only nodes reachable from `roots`, re-interned in the original
    /// (topological) order with leaves mapped by `leaf_map`. Returns the id map (old -> new).
    pub fn compact(
        &self,
        roots: &[ExprId],
        mut leaf_map: impl FnMut(Leaf) -> Leaf,
    ) -> (Pool, Vec<Option<ExprId>>) {
        let n = self.pool.nodes.len();
        let mut live = vec![false; n];
        let mut stack: Vec<ExprId> = roots.to_vec();
        while let Some(id) = stack.pop() {
            if live[id as usize] {
                continue;
            }
            live[id as usize] = true;
            if let ExprNode::Op(_, a) = self.pool.get(id) {
                stack.extend(a.iter().copied());
            }
        }
        let mut out = Pool::default();
        let mut map: Vec<Option<ExprId>> = vec![None; n];
        for (i, node) in self.pool.nodes.iter().enumerate() {
            if !live[i] {
                continue;
            }
            let nn = match node {
                ExprNode::Const(v) => ExprNode::Const(*v),
                ExprNode::Leaf(l) => ExprNode::Leaf(leaf_map(*l)),
                ExprNode::Op(o, a) => ExprNode::Op(
                    *o,
                    a.iter()
                        .map(|&k| map[k as usize].expect("operand before user"))
                        .collect(),
                ),
            };
            map[i] = Some(out.intern(nn));
        }
        (out, map)
    }
}

#[cfg(test)]
#[allow(clippy::excessive_precision, clippy::approx_constant)] // LTspice raw doubles
mod tests {
    use super::*;

    #[test]
    fn hash_consing_and_folding() {
        let mut p = Pool::default();
        let a = p.konst(2.0);
        let b = p.konst(3.0);
        assert_eq!(p.konst(2.0), a);
        let s = p.op(Op::Add, vec![a, b], false);
        assert_eq!(p.get_const(s), Some(5.0));
        let t = p.leaf(Leaf::Time);
        let m1 = p.op(Op::Mul, vec![t, a], true);
        let m2 = p.op(Op::Mul, vec![t, a], true);
        assert_eq!(m1, m2);
        // if with constant condition selects the arm
        let one = p.konst(1.0);
        assert_eq!(p.op(Op::If, vec![one, t, a], true), t);
        // both contexts fold 1/0 to inf (LTspice: B1 V=1/0 is inf, probe ctx_div0_b)
        let z = p.konst(0.0);
        let d = p.op(Op::Div, vec![one, z], true);
        assert_eq!(p.get_const(d), Some(f64::INFINITY));
        let d2 = p.op(Op::Div, vec![one, z], false);
        assert_eq!(p.get_const(d2), Some(f64::INFINITY));
        // ln(1e-30): run-time continuation vs IEEE log (probes ctx_ln30_b / ctx_ln30_p)
        let tiny = p.konst(1e-30);
        let lr = p.op(Op::Ln, vec![tiny], true);
        let lp = p.op(Op::Ln, vec![tiny], false);
        assert_eq!(p.get_const(lr), Some(-55.754899356836816));
        assert_eq!(p.get_const(lp), Some(fs_libm::log(1e-30)));
        // run-time rewrites (LTspice q1/q1b): x/x -> 1 (also commuted), (1/x)*x -> 1,
        // +0 / *1 dropped, constant factors and terms combined, /c -> *(1/c)
        let va = p.leaf(Leaf::V(1));
        let vb = p.leaf(Leaf::V(2));
        let r = p.op(Op::Div, vec![va, va], true);
        assert_eq!(p.get_const(r), Some(1.0));
        let r = p.op(Op::Div, vec![va, va], false);
        assert_eq!(p.get_const(r), None);
        let ab = p.op(Op::Add, vec![va, vb], true);
        let ba = p.op(Op::Add, vec![vb, va], true);
        let r = p.op(Op::Div, vec![ab, ba], true);
        assert_eq!(p.get_const(r), Some(1.0));
        let inv = p.op(Op::Div, vec![one, va], true);
        let r = p.op(Op::Mul, vec![inv, va], true);
        assert_eq!(p.get_const(r), Some(1.0));
        let r = p.op(Op::Mul, vec![va, inv], true);
        assert_eq!(p.get_const(r), Some(1.0));
        let neg = p.op(Op::Neg, vec![va], true);
        let r = p.op(Op::Div, vec![neg, va], true);
        assert_eq!(p.get_const(r), None);
        assert_eq!(p.op(Op::Add, vec![va, z], true), va);
        assert_eq!(p.op(Op::Mul, vec![one, va], true), va);
        let three = p.konst(3.0);
        let seven = p.konst(7.0);
        let d3 = p.op(Op::Div, vec![va, three], true);
        let r3 = p.konst(1.0 / 3.0);
        assert_eq!(*p.pool.get(d3), ExprNode::Op(Op::Mul, vec![va, r3]));
        let d37 = p.op(Op::Mul, vec![d3, seven], true);
        let k = p.konst(1.0 / 3.0 * 7.0);
        assert_eq!(*p.pool.get(d37), ExprNode::Op(Op::Mul, vec![va, k]));
        let m3 = p.op(Op::Mul, vec![three, va], true);
        let m37 = p.op(Op::Mul, vec![m3, seven], true);
        let k21 = p.konst(21.0);
        assert_eq!(*p.pool.get(m37), ExprNode::Op(Op::Mul, vec![va, k21]));
        let x7 = p.op(Op::Mul, vec![va, seven], true);
        let paren = p.op(Op::Mul, vec![three, x7], true);
        assert_eq!(*p.pool.get(paren), ExprNode::Op(Op::Mul, vec![three, x7]));
        let x3 = p.op(Op::Mul, vec![va, three], true);
        let x3y = p.op(Op::Mul, vec![x3, vb], true);
        let blocked = p.op(Op::Mul, vec![x3y, seven], true);
        assert_eq!(
            *p.pool.get(blocked),
            ExprNode::Op(Op::Mul, vec![x3y, seven])
        );
        let (c01, c02) = (p.konst(0.1), p.konst(0.2));
        let s1 = p.op(Op::Add, vec![va, c01], true);
        let s2 = p.op(Op::Add, vec![s1, c02], true);
        let k3 = p.konst(0.1 + 0.2);
        assert_eq!(*p.pool.get(s2), ExprNode::Op(Op::Add, vec![va, k3]));
        let d1 = p.op(Op::Sub, vec![va, c01], true);
        let d2 = p.op(Op::Sub, vec![d1, c02], true);
        assert_eq!(*p.pool.get(d2), ExprNode::Op(Op::Sub, vec![d1, c02]));
        // exp(500) is not capped at 1e200 when folded (probe ctx_exp500_b)
        let five = p.konst(500.0);
        let e = p.op(Op::Exp, vec![five], true);
        assert_eq!(p.get_const(e), Some(fs_libm::exp(500.0)));
    }
}

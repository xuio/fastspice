//! Breakpoints of B sources whose expression has corners at known times.
//!
//! A table of the time is a waveform like PWL, and `if(time>a & time<b, ...)` or `u(time-a)` one
//! like PULSE: without breakpoints at its corners the steps are chosen from the circuit's response
//! alone, and a pulse shorter than the present step is passed without a trace. LTspice 17.2.4
//! posts none (probe: a 3 us table pulse in a 10 ms run is lost, the same pulse as a PWL source is
//! exact); fastspice posts them, so all forms give the same waveform. Only arguments linear in
//! `time` with constant coefficients count: the corners of any other argument are not known in
//! advance.

use std::collections::{BTreeMap, BTreeSet};

use fs_ir::{ExprId, ExprNode, ExprPool, Leaf, Op};

/// `(a, b)` of a node equal to `a*time + b` with constant `a`, `b`.
type Linear = Option<(f64, f64)>;

/// The value of node `i` at `time`, by the operations that make it linear in the time.
fn value(pool: &ExprPool, i: ExprId, time: f64) -> f64 {
    node(pool, i, time, &mut BTreeMap::new())
}

/// [`value`]; `known`: the nodes done, a shared one is computed once.
fn node(pool: &ExprPool, i: ExprId, time: f64, known: &mut BTreeMap<ExprId, f64>) -> f64 {
    if let Some(v) = known.get(&i) {
        return *v;
    }
    let v = match pool.get(i) {
        ExprNode::Const(c) => *c,
        ExprNode::Leaf(Leaf::Time) => time,
        ExprNode::Leaf(_) => f64::NAN,
        ExprNode::Op(op, args) => {
            let mut x = |k: usize| (args.get(k)).map_or(f64::NAN, |a| node(pool, *a, time, known));
            match op {
                Op::Neg => -x(0),
                Op::Add => x(0) + x(1),
                Op::Sub => x(0) - x(1),
                Op::Mul => x(0) * x(1),
                Op::Div => x(0) / x(1),
                _ => f64::NAN,
            }
        }
    };
    known.insert(i, v);
    v
}

/// The last time at which `side` still has its value of before the jump at about `t`. As at a
/// vertical PWL edge the step that lands there integrates the value before the jump, and
/// the short step after it carries the jump. `t` itself when rounding hides the place.
fn before(side: &dyn Fn(f64) -> f64, t: f64) -> f64 {
    const NEAR: usize = 8;
    let mut lo = t;
    for _ in 0..NEAR {
        lo = lo.next_down();
    }
    let old = side(lo);
    let mut last = lo;
    for _ in 0..2 * NEAR {
        let next = last.next_up();
        if side(next) != old {
            return last;
        }
        last = next;
    }
    t
}

/// The times at which `root` has a corner that is known in advance, ascending, without repeats,
/// only finite times > 0: a table whose argument is `a*time + b` reaches one of its points; the
/// sides of a comparison, of `min`, `max` or `limit`, linear in the time, meet; the argument of
/// `u`, `stp`, `sgn`, `uramp` or `abs` goes through 0. The pool is topologically ordered.
pub(crate) fn corners(pool: &ExprPool, root: ExprId) -> Vec<f64> {
    let mut seen = BTreeSet::from([root]);
    let mut stack = vec![root];
    while let Some(i) = stack.pop() {
        if let ExprNode::Op(_, args) = pool.get(i) {
            stack.extend(args.iter().filter(|&&a| seen.insert(a)));
        }
    }
    let mut lin: BTreeMap<ExprId, Linear> = BTreeMap::new();
    let mut out = Vec::new();
    // ascending ids: operands come before their users
    for &i in &seen {
        let of =
            |k: usize, args: &[ExprId]| args.get(k).and_then(|a| lin.get(a).copied().flatten());
        let l = match pool.get(i) {
            ExprNode::Const(c) => Some((0.0, *c)),
            ExprNode::Leaf(Leaf::Time) => Some((1.0, 0.0)),
            ExprNode::Leaf(_) => None,
            ExprNode::Op(op, args) => {
                if *op == Op::Table {
                    if let Some((a, b)) = of(0, args).filter(|&(a, _)| a != 0.0) {
                        for k in (1..args.len()).step_by(2) {
                            if let Some((0.0, x)) = of(k, args) {
                                out.push((x - b) / a);
                            }
                        }
                    }
                }
                // where the difference of two operands goes through 0
                let meet = |j: usize, k: usize| {
                    let ((a, b), (c, d)) = (of(j, args)?, of(k, args)?);
                    (a != c).then(|| (d - b) / (a - c))
                };
                let zero = || of(0, args).filter(|l| l.0 != 0.0).map(|(a, b)| -b / a);
                let at = |k: usize, t: f64| value(pool, args[k], t);
                match op {
                    Op::Lt | Op::Le | Op::Gt | Op::Ge => {
                        let side = |t: f64| {
                            let (x, y) = (at(0, t), at(1, t));
                            f64::from(u8::from(match op {
                                Op::Lt => x < y,
                                Op::Le => x <= y,
                                Op::Gt => x > y,
                                _ => x >= y,
                            }))
                        };
                        out.extend(meet(0, 1).map(|t| before(&side, t)));
                    }
                    Op::U | Op::Stp => {
                        let side = |t: f64| f64::from(u8::from(at(0, t) > 0.0));
                        out.extend(zero().map(|t| before(&side, t)));
                    }
                    Op::Sgn => {
                        let side = |t: f64| match at(0, t) {
                            x if x > 0.0 => 1.0,
                            x if x < 0.0 => -1.0,
                            _ => 0.0,
                        };
                        out.extend(zero().map(|t| before(&side, t)));
                    }
                    Op::Uramp | Op::Abs => out.extend(zero()),
                    Op::Min | Op::Max => out.extend(meet(0, 1)),
                    Op::Limit => out.extend([1, 2].into_iter().filter_map(|k| meet(0, k))),
                    _ => {}
                }
                match (op, of(0, args), of(1, args)) {
                    (Op::Neg, Some((a, b)), _) => Some((-a, -b)),
                    (Op::Add, Some((a, b)), Some((c, d))) => Some((a + c, b + d)),
                    (Op::Sub, Some((a, b)), Some((c, d))) => Some((a - c, b - d)),
                    (Op::Mul, Some((0.0, k)), Some((a, b)))
                    | (Op::Mul, Some((a, b)), Some((0.0, k))) => Some((a * k, b * k)),
                    (Op::Div, Some((a, b)), Some((0.0, k))) => Some((a / k, b / k)),
                    _ => None,
                }
            }
        };
        lin.insert(i, l);
    }
    out.retain(|t| t.is_finite() && *t > 0.0);
    out.sort_by(f64::total_cmp);
    out.dedup();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(p: &mut ExprPool, arg: ExprId, pts: &[(f64, f64)]) -> ExprId {
        let mut a = vec![arg];
        for &(x, y) in pts {
            a.push(p.push(ExprNode::Const(x)));
            a.push(p.push(ExprNode::Const(y)));
        }
        p.push(ExprNode::Op(Op::Table, a))
    }

    #[test]
    fn corners_of_linear_time_arguments() {
        let pts = [(1.0, 0.0), (2.0, 5.0), (4.0, 5.0)];
        let mut p = ExprPool::default();
        let t = p.push(ExprNode::Leaf(Leaf::Time));
        let plain = table(&mut p, t, &pts);
        assert_eq!(corners(&p, plain), [1.0, 2.0, 4.0]);
        // 3 - 2*time: falling argument; the point at a negative time is dropped
        let two = p.push(ExprNode::Const(2.0));
        let three = p.push(ExprNode::Const(3.0));
        let m = p.push(ExprNode::Op(Op::Mul, vec![two, t]));
        let s = p.push(ExprNode::Op(Op::Sub, vec![three, m]));
        let fall = table(&mut p, s, &pts);
        assert_eq!(corners(&p, fall), [0.5, 1.0]);
        // two tables in one expression, equal times once
        let sum = p.push(ExprNode::Op(Op::Add, vec![plain, fall]));
        assert_eq!(corners(&p, sum), [0.5, 1.0, 2.0, 4.0]);
    }

    #[test]
    fn corners_only_of_linear_time_arguments() {
        let pts = [(1.0, 0.0), (2.0, 5.0)];
        let mut p = ExprPool::default();
        let t = p.push(ExprNode::Leaf(Leaf::Time));
        let v = p.push(ExprNode::Leaf(Leaf::V(0)));
        let of_v = table(&mut p, v, &pts);
        assert!(corners(&p, of_v).is_empty());
        let sq = p.push(ExprNode::Op(Op::Mul, vec![t, t]));
        let of_sq = table(&mut p, sq, &pts);
        assert!(corners(&p, of_sq).is_empty());
        let c = p.push(ExprNode::Const(1.5));
        let of_c = table(&mut p, c, &pts);
        assert!(corners(&p, of_c).is_empty());
        assert!(corners(&p, t).is_empty());
        // comparisons with something that is not linear in the time, or that never meet
        for (x, y) in [(v, t), (sq, c), (c, c), (t, t)] {
            let e = p.push(ExprNode::Op(Op::Lt, vec![x, y]));
            assert!(corners(&p, e).is_empty());
        }
        // shared operands: 60 times doubled
        let mut x = t;
        for _ in 0..60 {
            x = p.push(ExprNode::Op(Op::Add, vec![x, x]));
        }
        let e = p.push(ExprNode::Op(Op::Gt, vec![x, c]));
        assert_eq!(corners(&p, e).len(), 1);
    }

    /// A jump is posted at the last time that has the value of before it.
    #[test]
    fn corners_of_comparisons() {
        let mut p = ExprPool::default();
        let t = p.push(ExprNode::Leaf(Leaf::Time));
        let a = p.push(ExprNode::Const(3e-3));
        let mut one = |op, x: Vec<ExprId>| {
            let e = p.push(ExprNode::Op(op, x));
            (e, corners(&p, e))
        };
        let (at, below) = (3e-3, 3e-3f64.next_down());
        assert_eq!(one(Op::Gt, vec![t, a]).1, [at]);
        assert_eq!(one(Op::Le, vec![t, a]).1, [at]);
        assert_eq!(one(Op::Ge, vec![t, a]).1, [below]);
        assert_eq!(one(Op::Lt, vec![t, a]).1, [below]);
        // the sides the other way round
        assert_eq!(one(Op::Gt, vec![a, t]).1, [below]);
        assert_eq!(one(Op::Le, vec![a, t]).1, [below]);
        let rise = one(Op::Sub, vec![t, a]).0;
        let fall = one(Op::Sub, vec![a, t]).0;
        assert_eq!(one(Op::U, vec![rise]).1, [at]);
        assert_eq!(one(Op::U, vec![fall]).1, [below]);
        assert_eq!(one(Op::Sgn, vec![rise]).1, [below]);
        assert_eq!(one(Op::Uramp, vec![rise]).1, [at]);
        assert_eq!(one(Op::Abs, vec![fall]).1, [at]);
        assert_eq!(one(Op::Min, vec![t, a]).1, [at]);
        let k = one(Op::Add, vec![a, a]).0;
        assert_eq!(one(Op::Limit, vec![t, a, k]).1, [at, 3e-3 + 3e-3]);
    }

    /// The place of the jump is that of the expression as it is computed, not of its closed form.
    #[test]
    fn the_jump_of_a_scaled_time() {
        let mut p = ExprPool::default();
        let t = p.push(ExprNode::Leaf(Leaf::Time));
        for (k, b) in [(1e6, 3000.0), (0.1, 3e-4), (1.0 / 3.0, 1e-3), (7.0, 0.021)] {
            let k = p.push(ExprNode::Const(k));
            let b = p.push(ExprNode::Const(b));
            let m = p.push(ExprNode::Op(Op::Mul, vec![k, t]));
            let e = p.push(ExprNode::Op(Op::Ge, vec![m, b]));
            let c = corners(&p, e)[0];
            assert!(value(&p, m, c) < value(&p, b, c));
            assert!(value(&p, m, c.next_up()) >= value(&p, b, c));
        }
    }
}

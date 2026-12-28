//! Breakpoints of `table(time, ...)` in B sources.
//!
//! A table of the time is a waveform like PWL: without breakpoints at its points the steps are
//! chosen from the circuit's response alone, and a pulse shorter than the present step is passed
//! without a trace. LTspice 17.2.4 posts none (probe: a 3 us table pulse in a 10 ms run is lost,
//! the same pulse as a PWL source is exact); fastspice posts them, so both forms give the same
//! waveform. Only tables whose argument is linear in `time` with constant coefficients count:
//! the corners of any other argument are not known in advance.

use std::collections::{BTreeMap, BTreeSet};

use fs_ir::{ExprId, ExprNode, ExprPool, Leaf, Op};

/// `(a, b)` of a node equal to `a*time + b` with constant `a`, `b`.
type Linear = Option<(f64, f64)>;

/// The times at which a table of `root` with an argument `a*time + b` reaches one of its points,
/// ascending, without repeats, only finite times > 0. The pool is topologically ordered.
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
    fn no_corners_without_a_linear_time_argument() {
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
    }
}

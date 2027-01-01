use fs_ir::{ExprNode, ExprPool, InstKind, Leaf, Op, Param, Value};

use super::{linear_form, realize};
use crate::api::Class;
use crate::devtest::{circuit, inst};
use crate::testkit::{Target, default_run, plan_all};

#[test]
fn realization() {
    // 1/(1 + 1e-4 s): tau = 1e-4, alpha_0 = 1, beta'_0 = 1, d = 0
    let r = realize(&[1.0], &[1.0, 1e-4]).unwrap();
    assert_eq!(
        (r.tau, r.alpha.clone(), r.beta.clone(), r.d),
        (1e-4, vec![1.0], vec![1.0], 0.0)
    );
    // (1 + 2e-4 s)/(1 + 5e-5 s): d = 4, beta'_0 = 1 - 4
    let r = realize(&[1.0, 2e-4], &[1.0, 5e-5]).unwrap();
    assert_eq!(r.d, 4.0);
    assert_eq!(r.beta, vec![-3.0]);
    // second order: monic in p with alpha_0 = 1; DC gain beta'_0/alpha_0 + d = H(0)
    let wn2 = 3.94784176e+09;
    let r = realize(&[wn2], &[wn2, 37699.1118, 1.0]).unwrap();
    assert!((r.alpha[0] - 1.0).abs() < 1e-15);
    assert!((r.alpha[1] - 2.0 * 0.3).abs() < 1e-8, "{}", r.alpha[1]);
    assert!((r.beta[0] / r.alpha[0] + r.d - 1.0).abs() < 1e-15);
    // pure gain
    let r = realize(&[3.0], &[2.0]).unwrap();
    assert_eq!((r.alpha.len(), r.d), (0, 1.5));
    // pole at s = 0 (LTspice: "The Laplacian is singular at DC.")
    assert_eq!(realize(&[1.0], &[0.0, 1.0]).unwrap_err(), "singular at DC");
    assert!(realize(&[1.0, 1.0, 1.0], &[1.0, 1.0]).is_err());
}

#[test]
fn linear_forms() {
    let mut p = ExprPool::default();
    let a = p.push(ExprNode::Leaf(Leaf::V(1)));
    let b = p.push(ExprNode::Leaf(Leaf::V(2)));
    let br = p.push(ExprNode::Leaf(Leaf::Branch(3)));
    let s = p.push(ExprNode::Op(Op::Sub, vec![a, b]));
    let k = p.push(ExprNode::Const(2.0));
    let m = p.push(ExprNode::Op(Op::Mul, vec![k, br]));
    let e = p.push(ExprNode::Op(Op::Add, vec![s, m]));
    let a2 = p.push(ExprNode::Leaf(Leaf::V(1)));
    let e2 = p.push(ExprNode::Op(Op::Add, vec![e, a2]));
    assert_eq!(
        linear_form(&p, e2),
        Some(vec![(1, 2.0), (2, -1.0), (3, 2.0)])
    );
    let ab = p.push(ExprNode::Op(Op::Mul, vec![a, b]));
    assert_eq!(linear_form(&p, ab), None);
    let c = p.push(ExprNode::Op(Op::Add, vec![a, k]));
    assert_eq!(linear_form(&p, c), None, "a constant offset is not linear");
}

/// Stamp structure of a first-order E (linear input: everything CONST, one state with a
/// capacitance tau to ground) and of a G with an expression input (ITER).
#[test]
fn stamps() {
    let mut c = circuit(3, 1);
    let x1 = c.exprs.push(ExprNode::Leaf(Leaf::V(1)));
    let x2 = c.exprs.push(ExprNode::Leaf(Leaf::V(2)));
    let sub = c.exprs.push(ExprNode::Op(Op::Sub, vec![x1, x2]));
    let mul = c.exprs.push(ExprNode::Op(Op::Mul, vec![x1, x2]));
    let mut e = inst("e1", InstKind::Laplace, &[3, 0, 1, 2]);
    e.branch = Some(4);
    e.laplace = Some(fs_ir::Laplace {
        input: sub,
        num: vec![2.0],
        den: vec![1.0, 1e-4],
        h: None,
    });
    e.params.push(Param {
        key: "output".into(),
        value: Value::Str("v".into()),
    });
    let mut g = inst("g1", InstKind::Laplace, &[0, 3]);
    g.laplace = Some(fs_ir::Laplace {
        input: mul,
        num: vec![1.0, 2e-4],
        den: vec![1.0, 5e-5],
        h: None,
    });
    g.params.push(Param {
        key: "output".into(),
        value: Value::Str("i".into()),
    });
    c.instances = vec![e, g];
    let (plan, groups) = plan_all(c, default_run()).unwrap();
    assert_eq!(plan.internals.len(), 2);
    assert_eq!(plan.caps.len(), 2);
    assert_eq!(plan.caps[0].3, 1e-4);
    let w0 = 5; // first internal unknown
    let mut out = vec![f64::NAN; plan.n_cells(Class::Const)];
    groups[0].eval_const(&mut out);
    let get = |inst: u32, t: Target| -> Vec<f64> {
        plan.cells
            .iter()
            .filter(|c| c.inst == inst && c.target == t && c.class == Class::Const)
            .map(|c| out[c.id as usize])
            .collect()
    };
    assert_eq!(get(0, Target::Matrix(w0, w0)), vec![1.0]);
    assert_eq!(get(0, Target::Matrix(w0, 1)), vec![-1.0]);
    assert_eq!(get(0, Target::Matrix(w0, 2)), vec![1.0]);
    assert_eq!(get(0, Target::Matrix(4, w0)), vec![-2.0]);
    // the G with an expression input has ITER cells on its state row and on its outputs
    let iter: Vec<_> = plan
        .cells
        .iter()
        .filter(|c| c.inst == 1 && c.class == Class::Iter)
        .collect();
    // state row: 2 vars + rhs; feedthrough on n (p is ground): 2 vars + rhs
    assert_eq!(iter.len(), 6);
}

/// A pole in the right half plane is found from the denominator alone; poles on the
/// imaginary axis and high-Q or high-order stable filters are not reported.
#[test]
fn right_half_plane_poles() {
    // ascending product of (c0 + c1 s + ..) factors
    let mul = |f: &[&[f64]]| {
        f.iter().fold(vec![1.0], |a, b| {
            let mut r = vec![0.0; a.len() + b.len() - 1];
            for (i, x) in a.iter().enumerate() {
                for (j, y) in b.iter().enumerate() {
                    r[i + j] += x * y;
                }
            }
            r
        })
    };
    let rhp = |f: &[&[f64]]| super::unstable(&realize(&[1.0], &mul(f)).unwrap());
    // stable: real poles over ten decades, a high-Q pair, both signs of the whole polynomial
    assert!(!rhp(&[&[1.0]]));
    assert!(!rhp(&[&[1.0, 1e-6]]));
    assert!(!rhp(&[&[-1.0, -1e-6]]));
    assert!(!rhp(&[
        &[1.0, 1.0],
        &[1.0, 1e-3],
        &[1.0, 1e-6],
        &[1.0, 1e-10]
    ]));
    assert!(!rhp(&[&[1.0, 1e-9, 1e-6]]));
    let sec: Vec<[f64; 3]> = (1..=8)
        .map(|k| [1.0, 1e-4 * k as f64, 1e-6 / k as f64])
        .collect();
    let sec: Vec<&[f64]> = sec.iter().map(|s| &s[..]).collect();
    assert!(!rhp(&sec), "order 16");
    // on the imaginary axis: not reported
    assert!(!rhp(&[&[1.0, 0.0, 1e-6]]));
    assert!(!rhp(&[&[1.0, 0.0, 1e-6], &[1.0, 0.0, 4e-6]]));
    assert!(!rhp(&[&[1.0, 0.0, 1e-6], &[1.0, 1e-3]]));
    // right half plane: a real pole (alone, slow beside fast ones), a pair, and a pair that
    // leaves every coefficient positive (s^3 + s^2 + 2 s + 8 = (s + 2)(s^2 - s + 4))
    assert!(rhp(&[&[1.0, -1e-6]]));
    assert!(rhp(&[
        &[1.0, -1.0],
        &[1.0, 1e-9],
        &[1.0, 1e-9],
        &[1.0, 1e-9]
    ]));
    assert!(rhp(&[&[1.0, -1e-9, 1e-6]]));
    assert!(super::unstable(
        &realize(&[1.0], &[8.0, 2.0, 1.0, 1.0]).unwrap()
    ));
    // no first-column entry to divide by: s^4 + s^3 + 2 s^2 + 2 s + 3, s^3 + 1, s^4 + 1
    assert!(super::unstable(
        &realize(&[1.0], &[3.0, 2.0, 2.0, 1.0, 1.0]).unwrap()
    ));
    assert!(super::unstable(
        &realize(&[1.0], &[1.0, 0.0, 0.0, 1.0]).unwrap()
    ));
    assert!(super::unstable(
        &realize(&[1.0], &[1.0, 0.0, 0.0, 0.0, 1.0]).unwrap()
    ));
}

/// The sum of first-order terms: the weights are positive, `1/sqrt(s)` is met, and a function that is
/// none is not, also where it has no value at one frequency only.
#[test]
fn sums_of_first_order_terms() {
    use super::hexpr::eval;
    use super::polesum::pole_sum;
    use fs_ir::{HBin, HExpr, HFn};
    let b = |o, x, y| HExpr::Bin(o, Box::new(x), Box::new(y));
    let one = || HExpr::K(1.0);
    let root = || HExpr::Fn(HFn::Sqrt, Box::new(HExpr::S));
    let half = b(HBin::Div, one(), root());
    let sum = pole_sum(&half).unwrap();
    assert!(sum.g >= 0.0 && sum.terms.iter().all(|t| t.0 > 0.0 && t.1 > 0.0));
    assert!(
        sum.worst.0 < 2e-4 && sum.terms.len() < 60,
        "{:?}",
        sum.worst
    );
    // NaN at 1 Hz alone: 0/0 there
    let w = 2.0 * core::f64::consts::PI;
    let gap = b(HBin::Add, b(HBin::Mul, HExpr::S, HExpr::S), HExpr::K(w * w));
    let hole = b(HBin::Mul, half, b(HBin::Div, gap.clone(), gap));
    assert!(eval(&hole, (0.0, w)).0.is_nan() && eval(&hole, (0.0, 2.0 * w)).0.is_finite());
    assert!(pole_sum(&hole).is_err_and(|s| s.worst.0.is_nan()));
    assert!(pole_sum(&root()).is_err());
}

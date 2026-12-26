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

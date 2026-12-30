use fs_ir::{ExprId, ExprNode, ExprPool, Leaf, Op};

use crate::prim::{self, BIG};
use crate::testgen::{Rng, gen_expr, par_value, value};
use crate::{Canon, EvalOut, Program, T0, Vm};

fn describe(o: &EvalOut) -> String {
    format!(
        "values {:?} flags {:?} tans {:?} bits {:?} cross {:?}",
        o.values.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
        o.flags,
        o.tans.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
        o.bits,
        o.cross.iter().map(|v| v.to_bits()).collect::<Vec<_>>()
    )
}

/// T0 ≡ T1 bitwise on random expressions over the full op set incl. domain edges.
#[test]
fn t0_equals_t1_random() {
    let mut r = Rng::new(0x5eed_e001);
    let mut checked = 0usize;
    let mut flagged = 0usize;
    let mut decisions = 0usize;
    // NaN payloads where two NaNs meet are compiler-dependent (see `EvalOut::bit_eq_nan`)
    let mut nan_payload = 0usize;
    for case in 0..3000 {
        let mut pool = ExprPool::default();
        let mut leaves = Vec::new();
        let n_roots = 1 + r.below(2);
        let roots: Vec<ExprId> = (0..n_roots)
            .map(|_| {
                let depth = 2 + r.below(5) as u32;
                gen_expr(&mut r, &mut pool, &mut leaves, depth)
            })
            .collect();
        pool.validate(100, 100).unwrap();
        let c = Canon::new(&pool, &roots).expect("supported");
        let p = Program::compile(&c);
        // up to 9 lanes: NEON pairs and odd tails of the array cores
        let lanes = 1 + r.below(9);
        let mut vm = Vm::new(&p, lanes);
        let mut t0 = T0::new(&c);
        let mut inputs = Vec::new();
        for lane in 0..lanes {
            let vars: Vec<f64> = (0..c.n_vars()).map(|_| value(&mut r)).collect();
            let (t, temp) = (value(&mut r), 27.0);
            let pars: Vec<f64> = c.pars.iter().map(|&l| par_value(l, t, temp)).collect();
            for (j, &v) in vars.iter().enumerate() {
                vm.set_var(j, lane, v);
            }
            for (j, &v) in pars.iter().enumerate() {
                vm.set_par(&p, j, lane, v);
            }
            for (s, &v) in c.consts.iter().enumerate() {
                vm.set_const(&p, s, lane, v);
            }
            inputs.push((vars, pars));
        }
        vm.run(&p, lanes);
        // the column decision kernel gives `Vm::decision`'s values per slot
        let (mut cb, mut cc) = (vec![false; lanes], vec![0.0; lanes]);
        // and the per-slot decision kernels of `dec_plan`
        let plan = vm.dec_plan(&p);
        assert!(plan.fits(&p, &vm));
        for k in 0..p.n_decisions() {
            vm.decision_cols(&p, k, lanes, &mut cb, &mut cc);
            // the lane loop of `decision_lanes_each` (lanes in reverse: `put` gets the lane)
            let order: Vec<u32> = (0..lanes as u32).rev().collect();
            let mut each = vec![(false, 0.0); lanes];
            vm.decision_lanes_each(&p, &plan, k, &order, |l, b, c| each[l as usize] = (b, c));
            for s in 0..lanes {
                let (b, x) = vm.decision(&p, k, s);
                let (pb, px) = vm.decide_at(&p, &plan, k, s);
                // slot s holds lane lanes-1-s in `order`
                let (eb, ex) = each[lanes - 1 - s];
                assert!(
                    eb == b && ex.to_bits() == x.to_bits(),
                    "case {case} decision {k} slot {s}: each ({eb}, {ex}) != ({b}, {x})"
                );
                assert!(
                    pb == b && px.to_bits() == x.to_bits(),
                    "case {case} decision {k} slot {s}: plan ({pb}, {px}) != ({b}, {x})"
                );
                assert!(
                    cb[s] == b && cc[s].to_bits() == x.to_bits(),
                    "case {case} decision {k} slot {s}: cols ({}, {}) != ({b}, {x})",
                    cb[s],
                    cc[s]
                );
            }
        }
        for (lane, (vars, pars)) in inputs.iter().enumerate() {
            let mut a = EvalOut::default();
            t0.eval(&c, vars, pars, &mut a);
            let mut b = EvalOut::default();
            vm.read(&p, lane, &mut b);
            nan_payload += (!a.bit_eq(&b)) as usize;
            assert!(
                a.bit_eq_nan(&b),
                "case {case} lane {lane}: T0 != T1\nT0 {}\nT1 {}\npool {:?}\nroots {roots:?} vars {vars:?} pars {pars:?}",
                describe(&a),
                describe(&b),
                pool.nodes
            );
            checked += 1;
            flagged += a.flags.iter().filter(|&&f| f).count();
            decisions += a.bits.len();
        }
    }
    eprintln!("checked {checked}, NaN-payload-only differences {nan_payload}");
    assert!(checked > 5000, "{checked}");
    // the generator must actually reach the error and decision paths
    assert!(flagged > 50, "flagged {flagged}");
    assert!(decisions > 1000, "decisions {decisions}");
}

/// T0 ≡ T1 bitwise for `uplim`/`dnlim` (not in the random op set: T2 leaves them to the VM):
/// random operands incl. z = 0, z < 0, nested in other random expressions; both branches.
#[test]
fn t0_equals_t1_uplim_dnlim() {
    let mut r = Rng::new(0x5eed_e0f1);
    let (mut checked, mut beyond) = (0usize, 0usize);
    for case in 0..1500 {
        let mut pool = ExprPool::default();
        let mut leaves = Vec::new();
        let op = if r.below(2) == 0 {
            Op::Uplim
        } else {
            Op::Dnlim
        };
        let args: Vec<ExprId> = (0..3)
            .map(|k| {
                if k > 0 && r.below(3) == 0 {
                    pool.push(ExprNode::Const(match r.below(4) {
                        0 => 0.0,
                        1 => -0.5,
                        _ => value(&mut r),
                    }))
                } else {
                    gen_expr(&mut r, &mut pool, &mut leaves, 2)
                }
            })
            .collect();
        let mut root = pool.push(ExprNode::Op(op, args.clone()));
        if r.below(2) == 0 {
            let other = gen_expr(&mut r, &mut pool, &mut leaves, 2);
            root = pool.push(ExprNode::Op(Op::Mul, vec![root, other]));
        }
        let c = Canon::new(&pool, &[root]).expect("supported");
        let p = Program::compile(&c);
        let mut vm = Vm::new(&p, 1);
        let mut t0 = T0::new(&c);
        let vars: Vec<f64> = (0..c.n_vars()).map(|_| value(&mut r)).collect();
        let t = value(&mut r);
        let pars: Vec<f64> = c.pars.iter().map(|&l| par_value(l, t, 27.0)).collect();
        for (j, &v) in vars.iter().enumerate() {
            vm.set_var(j, 0, v);
        }
        for (j, &v) in pars.iter().enumerate() {
            vm.set_par(&p, j, 0, v);
        }
        for (s, &v) in c.consts.iter().enumerate() {
            vm.set_const(&p, s, 0, v);
        }
        vm.run(&p, 1);
        let mut a = EvalOut::default();
        t0.eval(&c, &vars, &pars, &mut a);
        let mut b = EvalOut::default();
        vm.read(&p, 0, &mut b);
        assert!(
            a.bit_eq_nan(&b),
            "case {case}: T0 != T1\nT0 {}\nT1 {}\npool {:?}",
            describe(&a),
            describe(&b),
            pool.nodes
        );
        checked += 1;
        // the operands (same variable order: they are visited first) decide the branch
        let ca = Canon::new(&pool, &args).expect("supported");
        if ca.n_vars() <= vars.len() {
            let pa: Vec<f64> = ca.pars.iter().map(|&l| par_value(l, t, 27.0)).collect();
            let mut o = EvalOut::default();
            T0::new(&ca).eval(&ca, &vars[..ca.n_vars()], &pa, &mut o);
            let (x, q, z) = (o.values[0], o.values[1], o.values[2]);
            beyond += if op == Op::Uplim {
                x > q - z
            } else {
                x < q + z
            } as usize;
        }
    }
    assert!(checked == 1500 && beyond > 300, "{checked} {beyond}");
}

/// Instances with equal shapes share one program; lanes with different constants and variable
/// bindings evaluate like T0 on each instance.
#[test]
fn shape_sharing() {
    let mut pool = ExprPool::default();
    let v1 = pool.push(ExprNode::Leaf(Leaf::V(1)));
    let v2 = pool.push(ExprNode::Leaf(Leaf::V(2)));
    let c1 = pool.push(ExprNode::Const(2.0));
    let c2 = pool.push(ExprNode::Const(0.5));
    let e1 = pool.push(ExprNode::Op(Op::Mul, vec![v1, c1]));
    let e1 = pool.push(ExprNode::Op(Op::If, vec![v2, e1, c2]));
    let c3 = pool.push(ExprNode::Const(-3.0));
    let c4 = pool.push(ExprNode::Const(7.0));
    let e2 = pool.push(ExprNode::Op(Op::Mul, vec![v2, c3]));
    let e2 = pool.push(ExprNode::Op(Op::If, vec![v1, e2, c4]));
    let ca = Canon::new(&pool, &[e1]).unwrap();
    let cb = Canon::new(&pool, &[e2]).unwrap();
    assert_eq!(ca.shape_key(), cb.shape_key());
    assert_eq!(ca.vars, vec![Leaf::V(2), Leaf::V(1)]);
    assert_eq!(cb.vars, vec![Leaf::V(1), Leaf::V(2)]);
    let p = Program::compile(&ca);
    let mut vm = Vm::new(&p, 2);
    for (lane, c) in [&ca, &cb].iter().enumerate() {
        vm.set_var(0, lane, 0.75);
        vm.set_var(1, lane, -1.25);
        for (s, &v) in c.consts.iter().enumerate() {
            vm.set_const(&p, s, lane, v);
        }
    }
    vm.run(&p, 2);
    for (lane, c) in [&ca, &cb].iter().enumerate() {
        let mut a = EvalOut::default();
        T0::new(c).eval(c, &[0.75, -1.25], &[], &mut a);
        let mut b = EvalOut::default();
        vm.read(&p, lane, &mut b);
        assert!(a.bit_eq(&b));
    }
    let mut a = EvalOut::default();
    T0::new(&ca).eval(&ca, &[0.75, -1.25], &[], &mut a);
    assert_eq!(a.values, vec![-2.5]);
    assert_eq!(a.tans, vec![0.0, 2.0]);
}

fn single(op: Op, n: usize) -> (ExprPool, ExprId) {
    let mut pool = ExprPool::default();
    let args: Vec<ExprId> = (0..n)
        .map(|k| pool.push(ExprNode::Leaf(Leaf::V(k as u32 + 1))))
        .collect();
    let e = pool.push(ExprNode::Op(op, args));
    (pool, e)
}

/// Tangents against central differences at smooth interior points.
#[test]
fn derivatives_match_finite_differences() {
    let cases: &[(Op, &[f64])] = &[
        (Op::Add, &[1.3, -0.7]),
        (Op::Sub, &[1.3, -0.7]),
        (Op::Mul, &[1.3, -0.7]),
        (Op::Div, &[1.3, -0.7]),
        (Op::Pow, &[1.3, 0.7]),
        (Op::Pwr, &[-1.3, 0.7]),
        (Op::Pwrs, &[-1.3, 0.7]),
        (Op::Sqrt, &[1.7]),
        (Op::Exp, &[0.3]),
        (Op::Ln, &[0.3]),
        (Op::Log10, &[0.3]),
        (Op::Sin, &[0.3]),
        (Op::Cos, &[0.3]),
        (Op::Tan, &[0.3]),
        (Op::Asin, &[0.3]),
        (Op::Acos, &[0.3]),
        (Op::Atan, &[0.3]),
        (Op::Atan2, &[0.3, -0.8]),
        (Op::Sinh, &[0.3]),
        (Op::Cosh, &[0.3]),
        (Op::Tanh, &[0.3]),
        (Op::Asinh, &[0.3]),
        (Op::Acosh, &[1.3]),
        (Op::Atanh, &[0.3]),
        (Op::Hypot, &[0.3, -0.8]),
        (Op::Abs, &[-0.3]),
        (Op::Min, &[0.3, 0.4]),
        (Op::Max, &[0.3, 0.4]),
        (Op::Limit, &[0.3, 1.0, -1.0]),
        (Op::Limit, &[3.0, 1.0, -1.0]),
        (Op::Limit, &[-3.0, 1.0, -1.0]),
        (Op::If, &[0.7, 2.0, 3.0]),
        (Op::Uramp, &[0.3]),
        (Op::Uplim, &[0.8, 1.0, 0.5]),
        (Op::Uplim, &[0.3, 1.0, 0.5]),
        (Op::Uplim, &[1.8, 1.0, -0.5]),
        (Op::Dnlim, &[-0.8, -1.0, 0.5]),
        (Op::Dnlim, &[0.3, -1.0, 0.5]),
    ];
    for &(op, x) in cases {
        let (pool, e) = single(op, x.len());
        let c = Canon::new(&pool, &[e]).unwrap();
        let mut t0 = T0::new(&c);
        let mut o = EvalOut::default();
        t0.eval(&c, x, &[], &mut o);
        for j in 0..x.len() {
            let h = 1e-6;
            let mut xp = x.to_vec();
            let mut xm = x.to_vec();
            xp[j] += h;
            xm[j] -= h;
            let mut op_ = EvalOut::default();
            let mut om = EvalOut::default();
            t0.eval(&c, &xp, &[], &mut op_);
            t0.eval(&c, &xm, &[], &mut om);
            let fd = (op_.values[0] - om.values[0]) / (2.0 * h);
            let an = o.tans[j];
            let err = (fd - an).abs();
            assert!(
                err <= 1e-6 * (1.0 + an.abs()),
                "{op:?} d/dx{j} at {x:?}: analytic {an} fd {fd}"
            );
        }
    }
    // table slope (LTspice's segment rule: the left segment at an interior breakpoint)
    let mut pool = ExprPool::default();
    let x = pool.push(ExprNode::Leaf(Leaf::V(1)));
    let pts: Vec<ExprId> = [-1.0, -10.0, 0.5, 2.0, 1.0, 10.0]
        .iter()
        .map(|&v| pool.push(ExprNode::Const(v)))
        .collect();
    let mut args = vec![x];
    args.extend(pts);
    let e = pool.push(ExprNode::Op(Op::Table, args));
    let c = Canon::new(&pool, &[e]).unwrap();
    let mut o = EvalOut::default();
    let mut t0 = T0::new(&c);
    for (xv, val, slope) in [
        (-2.0, -10.0, 0.0),
        (-1.0, -10.0, 8.0),
        (0.5, 2.0, 8.0),
        (0.75, 6.0, 16.0),
        (1.0, 10.0, 16.0),
        (5.0, 10.0, 0.0),
    ] {
        t0.eval(&c, &[xv], &[], &mut o);
        assert_eq!(o.values[0], val, "table at {xv}");
        assert_eq!(o.tans[0], slope, "table slope at {xv}");
    }
}

/// LTspice semantics spot checks (probes F6).
#[test]
fn semantics() {
    let e = |op: Op, a: &[f64]| prim::eval(op, a);
    assert_eq!(e(Op::If, &[0.5, 1.0, 2.0]), 2.0);
    assert_eq!(e(Op::If, &[0.51, 1.0, 2.0]), 1.0);
    assert_eq!(e(Op::Xor, &[1.0, 0.0]), 1.0);
    assert_eq!(e(Op::Xor, &[0.6, 0.7]), 0.0);
    assert_eq!(e(Op::And, &[0.6, 0.4]), 0.0);
    assert_eq!(e(Op::Not, &[0.4]), 1.0);
    assert_eq!(e(Op::U, &[0.0]), 0.0);
    assert_eq!(e(Op::Round, &[-2.5]), -3.0);
    assert_eq!(e(Op::Round, &[2.4]), 2.0);
    assert_eq!(e(Op::Int, &[-2.7]), -2.0);
    assert_eq!(e(Op::Limit, &[5.0, 3.0, -1.0]), 3.0);
    assert_eq!(e(Op::Limit, &[-5.0, 3.0, -1.0]), -1.0);
    assert_eq!(e(Op::Pwr, &[-4.0, 0.5]), 2.0);
    assert_eq!(e(Op::Pwrs, &[-4.0, 0.5]), -2.0);
    assert_eq!(e(Op::Buf, &[0.5]), 0.0);
    assert_eq!(e(Op::Inv, &[0.5]), 1.0);
    // run-time domain rules (F6)
    assert_eq!(e(Op::Div, &[1.0, 0.0]), BIG);
    assert_eq!(e(Op::Div, &[-3.0, 0.0]), -BIG);
    assert_eq!(e(Op::Div, &[0.0, 0.0]), 0.0);
    assert_eq!(e(Op::Sqrt, &[-1.0]), 0.0);
    assert_eq!(e(Op::Pow, &[-1.0, 0.5]), 0.0);
    assert_eq!(e(Op::Pow, &[-2.0, 2.0]), 0.0);
    assert_eq!(prim::pow_int(-2.0, 3.0), -8.0);
    assert_eq!(e(Op::Pow, &[0.0, -1.0]), BIG);
    assert_eq!(e(Op::Exp, &[1000.0]), BIG);
    assert_eq!(e(Op::Asin, &[2.0]), std::f64::consts::FRAC_PI_2);
    assert_eq!(e(Op::Acos, &[-2.0]), std::f64::consts::PI);
    assert_eq!(e(Op::Acosh, &[0.0]), 0.0);
    assert_eq!(e(Op::Ln, &[0.0]), prim::ln_eps() - 1.0);
    assert_eq!(e(Op::Mul, &[1e200, 1e200]), BIG);
    // per-op saturation at |r| > 1e200 (strict) for * / neg and functions; + - never
    // (probes q1/q1b)
    assert_eq!(e(Op::Mul, &[1e200, 1e3]), BIG);
    assert_eq!(e(Op::Mul, &[1e200, 1.0]), 1e200);
    assert_eq!(e(Op::Div, &[1.0, 1e-300]), BIG);
    assert_eq!(e(Op::Div, &[1.0, -0.0]), BIG);
    assert_eq!(e(Op::Div, &[-0.0, 0.0]).to_bits(), 0.0f64.to_bits());
    assert_eq!(e(Op::Add, &[1e200, 1e200]), 2e200);
    assert_eq!(e(Op::Sub, &[-1e200, 1e200]), -2e200);
    assert_eq!(e(Op::Neg, &[2e200]), -BIG);
    assert_eq!(e(Op::Abs, &[-2e200]), BIG);
    assert_eq!(e(Op::Max, &[2e200, 0.0]), BIG);
    assert_eq!(e(Op::If, &[1.0, 2e200, 0.0]), 2e200);
    assert_eq!(
        e(Op::Mul, &[f64::from_bits(1e200f64.to_bits() + 1), 1.0]),
        BIG
    );
    assert_eq!(prim::clamp_output(1e203), BIG);
}

/// A clamp or a saturating function can pass an edge that no comparison shows; a smooth
/// function without two flat parts and a comparison are none.
#[test]
fn steep_functions() {
    let steep = |op: Op, n: usize| {
        let mut pool = ExprPool::default();
        let x = pool.push(ExprNode::Leaf(Leaf::V(1)));
        let c = pool.push(ExprNode::Const(1.0));
        let args = [vec![x], vec![c; n - 1]].concat();
        let e = pool.push(ExprNode::Op(op, args));
        Canon::new(&pool, &[e]).unwrap().steep()
    };
    for (op, n) in [
        (Op::Limit, 3),
        (Op::Uramp, 1),
        (Op::Min, 2),
        (Op::Max, 2),
        (Op::Tanh, 1),
        (Op::Atan, 1),
        (Op::Table, 5),
    ] {
        assert!(steep(op, n), "{op:?}");
    }
    for (op, n) in [(Op::Add, 2), (Op::Sin, 1), (Op::Exp, 1), (Op::Gt, 2)] {
        assert!(!steep(op, n), "{op:?}");
    }
}

/// Unsupported constructs decline with a key.
#[test]
fn declines() {
    let mut pool = ExprPool::default();
    let x = pool.push(ExprNode::Leaf(Leaf::V(1)));
    let d = pool.push(ExprNode::Op(Op::Ddt, vec![x]));
    assert_eq!(Canon::new(&pool, &[d]).unwrap_err().key, "lt:bfunc:ddt");
    let i = pool.push(ExprNode::Leaf(Leaf::DeviceCurrent(3)));
    assert_eq!(
        Canon::new(&pool, &[i]).unwrap_err().key,
        "lt:bfunc:i(device)"
    );
    let bad = pool.push(ExprNode::Op(Op::Add, vec![x]));
    assert_eq!(Canon::new(&pool, &[bad]).unwrap_err().key, "lt:expr:arity");
    let t = pool.push(ExprNode::Op(Op::Table, vec![x, x, x]));
    assert_eq!(
        Canon::new(&pool, &[t]).unwrap_err().key,
        "lt:bfunc:table:dynamic-points"
    );
}

/// Fixture f6b_funcs (LTspice 17.2.4): B-source values over x = -2..1000, compared with our
/// run-time semantics where LTspice's node value is the exact function value (rows where the
/// .op converged by gmin stepping carry solver noise, hence the relative tolerance).
#[test]
fn ltspice_f6b_fixture() {
    let Some(fx) = crate::tests::fixture("f6b_funcs") else {
        return;
    };
    let names: Vec<String> = fx["names"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    let col = |n: &str| names.iter().position(|x| x == n).unwrap();
    let rows = fx["rows"].as_array().unwrap();
    // (B index, function of x, abs floor). Simplification cases (x/x) and atanh are excluded.
    type F = fn(f64) -> f64;
    let cases: &[(usize, F)] = &[
        (1, |x| prim::div(1.0, x)),
        (2, |x| prim::div(2.0, x)),
        (5, |x| prim::div(-3.0, x)),
        (7, prim::ln),
        (8, prim::log10),
        (9, prim::ln),
        (10, |x| prim::eval(Op::Exp, &[x])),
        (11, |x| prim::eval(Op::Exp, &[-x])),
        (12, |x| prim::eval(Op::Sqrt, &[x])),
        (13, |x| prim::pow(x, 0.5)),
        (14, |x| prim::pow(-x, 1.5)),
        (15, |x| prim::pow(x, 0.5)),
        (16, |x| prim::pow_int(x, -1.0)),
        (17, |x| prim::pow(10.0, x)),
        (19, |x| prim::eval(Op::Asin, &[x])),
        (20, |x| prim::eval(Op::Acos, &[x])),
        (21, |x| prim::eval(Op::Acosh, &[x])),
        (23, |x| prim::eval(Op::Sinh, &[x])),
        (24, |x| prim::eval(Op::Cosh, &[x])),
        (25, |x| prim::eval(Op::Mul, &[x, 1e200])),
        (27, |x| prim::eval(Op::Atan2, &[x, 0.0])),
        (28, |x| prim::div(1.0, x - 1.0)),
        (30, |x| prim::eval(Op::Tanh, &[x])),
        (31, |x| prim::eval(Op::Pwr, &[x, -1.0])),
        (32, |x| prim::eval(Op::Pwrs, &[x, -0.5])),
        (33, |x| prim::pow_int(x, 2.0)),
        (35, |x| prim::pow_int(-x, 3.0)),
    ];
    let mut n = 0;
    for row in rows {
        let row: Vec<f64> = row
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_f64().unwrap())
            .collect();
        let x = row[col("v(x)")];
        for &(k, f) in cases {
            let lt = row[col(&format!("v(b{k})"))];
            let ours = prim::clamp_output(f(x));
            // conditioning: a few ulps of x amplified by |f'(x)·x| (LTspice's libm and its
            // node value of x are not ours)
            let h = 1e-9 * fs_spec::fmax(x.abs(), 1e-300);
            let fp = prim::clamp_output(f(x + h));
            let fm = prim::clamp_output(f(x - h));
            let cond = if fp.is_finite() && fm.is_finite() {
                ((fp - fm) / (2.0 * h)).abs() * x.abs() * 1e-15
            } else {
                0.0
            };
            let cond = if cond.is_finite() { cond } else { 0.0 };
            let tol = 1e-12 * lt.abs() + 1e-15 + cond;
            assert!(
                (ours - lt).abs() <= tol,
                "B{k} at x={x}: ours {ours:e} LTspice {lt:e}"
            );
            n += 1;
        }
    }
    assert!(n > 500);
}

/// Reads tests/fixtures/ltspice/devprobe/<name>.json. `None` only when the whole fixture tree
/// is absent (packaged source builds); a missing file inside an existing tree fails.
pub(crate) fn fixture(name: &str) -> Option<serde_json::Value> {
    let root = fs_spec::manifest_dir!().join("../../tests/fixtures");
    if !root.exists() {
        return None;
    }
    let p = root.join(format!("ltspice/devprobe/{name}.json"));
    let s = std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
    Some(serde_json::from_str(&s).unwrap())
}

/// Random doubles for the op-level tests: generator values (edges incl. ±inf, NaN) and raw bit
/// patterns.
fn any_value(r: &mut Rng) -> f64 {
    if r.below(4) == 0 {
        f64::from_bits(r.next_u64())
    } else {
        value(r)
    }
}

/// The run-time saturation change of 2026-10-09 (probes q1/q1b) applied to a
/// `prim_ref` result: `+`/`-` plain IEEE; `*`, `/`, unary `-` and the functions that can exceed
/// 1e200 saturate at `|r| > 1e200` (`prim::cap`); everything else unchanged.
fn saturation_2026_10_09(op: Op, a: &[f64], old: f64) -> f64 {
    match op {
        Op::Add => a[0] + a[1],
        Op::Sub => a[0] - a[1],
        Op::Neg
        | Op::Mul
        | Op::Div
        | Op::Abs
        | Op::Min
        | Op::Max
        | Op::Limit
        | Op::Uplim
        | Op::Dnlim
        | Op::Uramp
        | Op::Floor
        | Op::Ceil
        | Op::Exp
        | Op::Ln
        | Op::Log10
        | Op::Tan
        | Op::Sinh
        | Op::Cosh
        | Op::Atanh
        | Op::Acosh
        | Op::Pow
        | Op::Pwr
        | Op::Pwrs
        | Op::Hypot => prim::cap(old),
        _ => old,
    }
}

/// The core/post split of `prim` (fs-libm core over arrays in T1) changes no result: every value
/// op against the pre-split implementation (`prim_ref`, verbatim), run-time and
/// fold modes, on random and edge operands (incl. ±0, ±inf, NaN payloads).
#[test]
fn prim_split_is_result_preserving() {
    use crate::prim_ref as old;
    let mut r = Rng::new(0x5eed_e002);
    let mut n = 0usize;
    for _ in 0..200_000 {
        let op = crate::testgen::ALL_OPS[r.below(crate::testgen::ALL_OPS.len())];
        let Some(ar) = prim::arity(op) else { continue };
        let a: Vec<f64> = (0..ar).map(|_| any_value(&mut r)).collect();
        let new = prim::eval(op, &a);
        let ref_ = saturation_2026_10_09(op, &a, old::old_eval_mode(op, &a, true));
        assert_eq!(
            new.to_bits(),
            ref_.to_bits(),
            "{op:?} {a:?}: {new} vs {ref_}"
        );
        let integer_pow = op == Op::Pow && a[1].is_finite() && a[1].trunc() == a[1];
        if !integer_pow {
            let f = prim::fold(op, &a).unwrap();
            let fr = old::old_eval_mode(op, &a, false);
            assert_eq!(f.to_bits(), fr.to_bits(), "fold {op:?} {a:?}: {f} vs {fr}");
        }
        let (x, y) = (a[0], any_value(&mut r));
        assert_eq!(
            prim::ln(x).to_bits(),
            prim::cap(old::old_eval_mode(Op::Ln, &[x], true)).to_bits()
        );
        assert_eq!(
            prim::log10(x).to_bits(),
            prim::cap(old::old_eval_mode(Op::Log10, &[x], true)).to_bits()
        );
        assert_eq!(
            prim::pow(x, y).to_bits(),
            prim::cap(old::old_pow(x, y)).to_bits()
        );
        assert_eq!(
            prim::pow_int(x, y).to_bits(),
            prim::cap(old::old_pow_int(x, y)).to_bits()
        );
        n += 1;
    }
    assert!(n > 150_000);
}

/// fs-libm array cores equal the scalar cores per element (odd lengths: NEON pairs + tail), and
/// `eval == post(core(pre(...)))` for every core op.
#[test]
fn array_cores_equal_scalar() {
    use crate::prim::{H1, core1, core1_array, core2, core2_array, h1, h1_array};
    let mut r = Rng::new(0x5eed_e003);
    let ops1: Vec<Op> = crate::testgen::ALL_OPS
        .iter()
        .copied()
        .filter(|&o| prim::is_core1(o))
        .collect();
    let ops2: Vec<Op> = crate::testgen::ALL_OPS
        .iter()
        .copied()
        .filter(|&o| prim::is_core2(o))
        .collect();
    assert_eq!(ops1.len(), 15);
    assert_eq!(ops2.len(), 5);
    for _ in 0..2000 {
        let len = 1 + r.below(9);
        let x: Vec<f64> = (0..len).map(|_| any_value(&mut r)).collect();
        let y: Vec<f64> = (0..len).map(|_| any_value(&mut r)).collect();
        let mut out = vec![0.0; len];
        for &op in &ops1 {
            core1_array(op, &mut out, &x);
            for i in 0..len {
                assert_eq!(
                    out[i].to_bits(),
                    core1(op, x[i]).to_bits(),
                    "{op:?} {}",
                    x[i]
                );
                let e = prim::eval(op, &[x[i]]);
                assert_eq!(e.to_bits(), prim::post1(op, x[i], out[i]).to_bits());
            }
        }
        for &op in &ops2 {
            let px: Vec<f64> = x.iter().map(|&v| prim::pre2(op, v)).collect();
            core2_array(op, &mut out, &px, &y);
            for i in 0..len {
                assert_eq!(out[i].to_bits(), core2(op, px[i], y[i]).to_bits(), "{op:?}");
                let e = prim::eval(op, &[x[i], y[i]]);
                assert_eq!(e.to_bits(), prim::post2(op, x[i], out[i]).to_bits());
            }
        }
        for op in [H1::Log, H1::Exp, H1::Sin, H1::Cos, H1::Sinh, H1::Cosh] {
            assert!(h1_array(op, &mut out, &x));
            for i in 0..len {
                assert_eq!(out[i].to_bits(), h1(op, x[i]).to_bits(), "{op:?}");
            }
        }
        for op in [H1::Neg, H1::Sgn, H1::Abs, H1::Sqrt] {
            assert!(!h1_array(op, &mut out, &x));
        }
    }
}

/// Preparing constant table points once is exact: `table(x, pts) == table_prepared(x,
/// prep(pts))`, and the binary search of non-decreasing tables equals LTspice's linear scan,
/// for points with equal x values, NaN/inf points, and x at, between and outside the points
/// (value and slope bits).
#[test]
fn table_prep_is_exact() {
    let mut r = Rng::new(0x5eed_e004);
    let mut prepared = Vec::new();
    let mut scratch = Vec::new();
    let (mut ties, mut monos) = (0, 0);
    for _ in 0..20_000 {
        let np = 1 + r.below(6);
        let mut pts = Vec::with_capacity(2 * np);
        for k in 0..np {
            let px = if k > 0 && r.below(3) == 0 {
                ties += 1;
                pts[2 * r.below(k)]
            } else {
                any_value(&mut r)
            };
            pts.push(px);
            pts.push(any_value(&mut r));
        }
        // every other table sorted by x (stable), so both search paths are exercised
        if r.below(2) == 0 {
            let mut pairs: Vec<(f64, f64)> = pts.chunks_exact(2).map(|c| (c[0], c[1])).collect();
            pairs.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
            pts = pairs.iter().flat_map(|&(a, b)| [a, b]).collect();
        }
        let mono = prim::table_prep(&pts, &mut prepared);
        monos += mono as usize;
        let mut xs: Vec<f64> = pts.iter().step_by(2).copied().collect();
        for _ in 0..4 {
            xs.push(any_value(&mut r));
        }
        let px = xs.clone();
        for w in px.windows(2) {
            xs.push(0.5 * w[0] + 0.5 * w[1]);
        }
        for &x in &xs {
            let (v, s) = prim::table(x, &pts, &mut scratch);
            let (v2, s2) = prim::table_prepared(x, &prepared, mono);
            let (v3, s3) = prim::table_prepared(x, &prepared, false);
            assert_eq!(
                (v.to_bits(), s.to_bits()),
                (v2.to_bits(), s2.to_bits()),
                "{pts:?} {x}"
            );
            assert_eq!(
                (v.to_bits(), s.to_bits()),
                (v3.to_bits(), s3.to_bits()),
                "binary search vs scan: {pts:?} {x}"
            );
        }
    }
    assert!(ties > 1000 && monos > 5000, "{ties} {monos}");
}

/// LTspice's table rule on the exact-point probe `tests/decks/front/fe2/expr/ts_edge` (.op,
/// values from the double raw): first `x < x_1`, then `x > x_n`, then the first written
/// segment with `x <= x_{i+1}`.
#[test]
fn table_ltspice_edges() {
    let mut s = Vec::new();
    let t = |x: f64, p: &[f64], s: &mut Vec<(f64, f64)>| prim::table(x, p, s).0;
    let desc = [2.0, 1.5, 1.0, 1.0, 0.0, 0.0];
    assert_eq!(t(2.0, &desc, &mut s), 0.0); // e1
    assert_eq!(t(0.0, &desc, &mut s), 1.5); // e2
    assert_eq!(t(1.0, &desc, &mut s), 1.5);
    assert_eq!(t(0.0, &[0.0, 0.0, 0.0, 1.0, 1.0, 2.0], &mut s), 0.0); // e3
    assert_eq!(t(1.0, &[0.0, 0.0, 1.0, 1.0, 1.0, 2.0], &mut s), 1.0); // e4
    assert_eq!(
        t(1.0, &[0.0, 0.0, 1.0, 1.0, 1.0, 2.0, 2.0, 3.0], &mut s),
        1.0
    ); // e5
    let un = [0.0, 0.0, 2.0, 1.0, 1.0, 3.0, 3.0, 5.0];
    assert_eq!(t(2.0, &un, &mut s), 1.0); // e6
    assert_eq!(t(1.5, &un, &mut s), 0.75); // e7
    assert_eq!(t(2.5, &un, &mut s), 4.5); // e8
    assert_eq!(
        t(1.0, &[3.0, 0.0, 0.0, 1.0, 2.0, 2.0, 1.0, 3.0], &mut s),
        0.0
    ); // e9
    assert_eq!(t(0.5, &[1.0, 5.0], &mut s), 5.0); // e10
    assert_eq!(
        t(1.0, &[0.0, 0.0, 1.0, 2.0, 1.0, 4.0, 2.0, 6.0], &mut s),
        2.0
    ); // e11
    assert_eq!(t(0.5, &[0.0, 0.0, 0.0, 1.0, 1.0, 2.0], &mut s), 1.5); // e12
    assert_eq!(t(-1.0, &[0.0, 0.0, 1.0, 1.0], &mut s), 0.0); // e15
    assert_eq!(t(0.0, &[0.0, -0.5, 1.0, 1.0], &mut s), -0.5); // e16
}

/// `uplim`/`dnlim` at hand-checked points (the full LTspice sweeps are the e2e tests): the exp
/// branch is one fma, C1 at the knee, folding uses the same formula.
#[test]
fn uplim_dnlim_values() {
    let up = |x: f64, p: f64, z: f64| prim::eval(Op::Uplim, &[x, p, z]);
    let dn = |x: f64, p: f64, z: f64| prim::eval(Op::Dnlim, &[x, p, z]);
    assert_eq!(up(0.3, 1.0, 0.5), 0.3);
    assert_eq!(up(3.0, 1.0, 0.0), 1.0);
    assert_eq!(dn(-3.0, 0.0, 0.0), 0.0);
    let x = 0.8150485759702004;
    assert_eq!(
        up(x, 1.0, 0.2),
        fs_libm::fma(-0.2, fs_libm::exp((0.8 - x) / 0.2), 1.0)
    );
    let k = 0.5;
    let (a, b) = (up(k, 1.0, 0.5), up(k + 1e-9, 1.0, 0.5));
    assert!((b - a - 1e-9).abs() < 1e-15);
    assert_eq!(
        prim::fold(Op::Uplim, &[0.9, 1.0, 0.5]),
        Some(up(0.9, 1.0, 0.5))
    );
    // LTspice ul_brace: B V=uplim(0.9,1,0.5) and V=dnlim(-0.9,-1,0.5)
    assert_eq!(up(0.9, 1.0, 0.5), 0.7753355179413892);
    assert_eq!(dn(-0.9, -1.0, 0.5), -0.7753355179413892);
}

/// T1 with a per-shape constant table ≡ T0 per instance: several instances of one shape with
/// uniform and varying constant slots (incl. constant-point tables), evaluated on random
/// compacted lane lists (subsets in any order), repeatedly on one VM.
#[test]
fn t1_consts_lane_lists_random() {
    use crate::testgen::{lane_consts, random_case};
    let mut r = Rng::new(0x5eed_e005);
    let (mut checked, mut varying, mut ctabs) = (0usize, 0usize, 0usize);
    let mut nan_payload = 0usize;
    for case in 0..1500 {
        let (pool, roots) = random_case(&mut r);
        let c = Canon::new(&pool, &roots).expect("supported");
        let p = Program::compile(&c);
        let nl = 1 + r.below(9);
        let lc = lane_consts(&mut r, &c.consts, nl);
        let canons: Vec<Canon> = lc
            .iter()
            .map(|k| {
                let mut ci = c.clone();
                ci.consts.clone_from(k);
                ci
            })
            .collect();
        let refs: Vec<&[f64]> = lc.iter().map(|v| v.as_slice()).collect();
        let consts = crate::Consts::new(&p, &refs);
        varying += consts.n_varying();
        ctabs += p.const_tables().len();
        let mut vm = Vm::with_consts(&p, nl, &consts);
        let mut t0 = T0::new(&c);
        for _round in 0..3 {
            // a random subset of lanes in random order
            let mut lanes: Vec<u32> = (0..nl as u32).filter(|_| r.below(3) != 0).collect();
            for i in (1..lanes.len()).rev() {
                lanes.swap(i, r.below(i + 1));
            }
            let mut inputs = Vec::new();
            for slot in 0..lanes.len() {
                let vars: Vec<f64> = (0..c.n_vars()).map(|_| value(&mut r)).collect();
                let t = value(&mut r);
                let pars: Vec<f64> = c.pars.iter().map(|&l| par_value(l, t, 27.0)).collect();
                for (j, &v) in vars.iter().enumerate() {
                    vm.var_col(j)[slot] = v;
                }
                for (j, &v) in pars.iter().enumerate() {
                    vm.par_col(&p, j)[slot] = v;
                }
                inputs.push((vars, pars));
            }
            vm.run_lanes(&p, &consts, &lanes);
            for (slot, &l) in lanes.iter().enumerate() {
                let (vars, pars) = &inputs[slot];
                let ci = &canons[l as usize];
                let mut a = EvalOut::default();
                t0.eval(ci, vars, pars, &mut a);
                let mut b = EvalOut::default();
                vm.read(&p, slot, &mut b);
                nan_payload += (!a.bit_eq(&b)) as usize;
                assert!(
                    a.bit_eq_nan(&b),
                    "case {case} lane {l}: T0 != T1\nT0 {}\nT1 {}",
                    describe(&a),
                    describe(&b)
                );
                checked += 1;
            }
        }
    }
    eprintln!("checked {checked}, NaN-payload-only differences {nan_payload}");
    assert!(checked > 10_000, "{checked}");
    assert!(varying > 500, "{varying}");
    assert!(ctabs > 20, "{ctabs}");
}

/// The cache key is bitwise: equal shapes give equal keys, different shapes different keys.
#[test]
fn program_key() {
    let mut r = Rng::new(0x5eed_e006);
    let mut keys = std::collections::HashMap::new();
    for _ in 0..500 {
        let (pool, roots) = crate::testgen::random_case(&mut r);
        let c = Canon::new(&pool, &roots).unwrap();
        let p = Program::compile(&c);
        let p2 = Program::compile(&c);
        assert_eq!(p.key(), p2.key());
        if let Some(q) = keys.insert(p.key(), p.clone()) {
            assert_eq!(q, p, "equal keys, different programs");
        }
    }
    assert!(keys.len() > 300);
}

// ------------------------------------------------------------------ stateful calls

/// Stateful calls (canon module docs): T0 ≡ T1 bitwise on random expressions with random state
/// parameters per lane (values, flags, tangents, decision bits and crossings, and the calls'
/// extra roots).
#[test]
fn stateful_t0_equals_t1_random() {
    let mut r = Rng::new(0x5eed_5d70);
    let (mut checked, mut calls, mut nan_payload) = (0usize, 0usize, 0usize);
    for case in 0..2000 {
        let (pool, root) = crate::testgen::random_state_case(&mut r);
        let c = match Canon::with_state(&pool, &[root]) {
            Ok(c) => c,
            Err(e) => panic!("case {case}: {e:?}"),
        };
        assert!(!c.calls.is_empty());
        assert_eq!(c.roots.len(), 1 + 2 * c.calls.len());
        calls += c.calls.len();
        let p = Program::compile(&c);
        let lanes = 1 + r.below(7);
        let mut vm = Vm::new(&p, lanes);
        let mut t0 = T0::new(&c);
        let mut inputs = Vec::new();
        for lane in 0..lanes {
            let vars: Vec<f64> = (0..c.n_vars()).map(|_| value(&mut r)).collect();
            let t = value(&mut r);
            let mut pars: Vec<f64> = c.pars.iter().map(|&l| par_value(l, t, 27.0)).collect();
            for _ in 0..c.n_spars {
                pars.push(if r.below(4) == 0 {
                    value(&mut r)
                } else {
                    (r.unit() - 0.5) * 4.0
                });
            }
            assert_eq!(pars.len(), c.n_pars());
            for (j, &v) in vars.iter().enumerate() {
                vm.set_var(j, lane, v);
            }
            for (j, &v) in pars.iter().enumerate() {
                vm.set_par(&p, j, lane, v);
            }
            for (s, &v) in c.consts.iter().enumerate() {
                vm.set_const(&p, s, lane, v);
            }
            inputs.push((vars, pars));
        }
        vm.run(&p, lanes);
        // the column decision kernel gives `Vm::decision`'s values per slot
        let (mut cb, mut cc) = (vec![false; lanes], vec![0.0; lanes]);
        // and the per-slot decision kernels of `dec_plan`
        let plan = vm.dec_plan(&p);
        assert!(plan.fits(&p, &vm));
        for k in 0..p.n_decisions() {
            vm.decision_cols(&p, k, lanes, &mut cb, &mut cc);
            // the lane loop of `decision_lanes_each` (lanes in reverse: `put` gets the lane)
            let order: Vec<u32> = (0..lanes as u32).rev().collect();
            let mut each = vec![(false, 0.0); lanes];
            vm.decision_lanes_each(&p, &plan, k, &order, |l, b, c| each[l as usize] = (b, c));
            for s in 0..lanes {
                let (b, x) = vm.decision(&p, k, s);
                let (pb, px) = vm.decide_at(&p, &plan, k, s);
                // slot s holds lane lanes-1-s in `order`
                let (eb, ex) = each[lanes - 1 - s];
                assert!(
                    eb == b && ex.to_bits() == x.to_bits(),
                    "case {case} decision {k} slot {s}: each ({eb}, {ex}) != ({b}, {x})"
                );
                assert!(
                    pb == b && px.to_bits() == x.to_bits(),
                    "case {case} decision {k} slot {s}: plan ({pb}, {px}) != ({b}, {x})"
                );
                assert!(
                    cb[s] == b && cc[s].to_bits() == x.to_bits(),
                    "case {case} decision {k} slot {s}: cols ({}, {}) != ({b}, {x})",
                    cb[s],
                    cc[s]
                );
            }
        }
        for (lane, (vars, pars)) in inputs.iter().enumerate() {
            let mut a = EvalOut::default();
            t0.eval(&c, vars, pars, &mut a);
            let mut b = EvalOut::default();
            vm.read(&p, lane, &mut b);
            nan_payload += (!a.bit_eq(&b)) as usize;
            assert!(
                a.bit_eq_nan(&b),
                "case {case} lane {lane}: T0 != T1\nT0 {}\nT1 {}\npool {:?}",
                describe(&a),
                describe(&b),
                pool.nodes
            );
            checked += 1;
        }
    }
    eprintln!("checked {checked} lanes, {calls} calls, NaN-payload-only {nan_payload}");
    assert!(checked > 6000 && calls > 3000, "{checked} {calls}");
}

/// [`Canon::live_calls`] equals a recursive walk of LTspice's lazy `if` (only the selected arm
/// is evaluated) from the caller's roots, on random cases and random decision bits.
#[test]
fn stateful_liveness() {
    use crate::canon::CNode;
    fn walk(c: &Canon, bits: &[bool], n: u32, seen: &mut [bool]) {
        if seen[n as usize] {
            return;
        }
        seen[n as usize] = true;
        match &c.nodes[n as usize] {
            CNode::Op(Op::If, a) => {
                walk(c, bits, a[0], seen);
                let k = c
                    .decisions
                    .iter()
                    .position(|d| d.node == n)
                    .expect("if decision");
                walk(c, bits, if bits[k] { a[1] } else { a[2] }, seen);
            }
            CNode::Op(_, a) => a.iter().for_each(|&x| walk(c, bits, x, seen)),
            CNode::PowInt(a, b, _) => {
                walk(c, bits, *a, seen);
                walk(c, bits, *b, seen);
            }
            _ => {}
        }
    }
    let mut r = Rng::new(0x5eed_5d71);
    let (mut dead, mut alive) = (0, 0);
    let mut scratch = Vec::new();
    for _ in 0..3000 {
        let (pool, root) = crate::testgen::random_state_case(&mut r);
        let c = Canon::with_state(&pool, &[root]).unwrap();
        let bits: Vec<bool> = (0..c.decisions.len()).map(|_| r.below(2) == 0).collect();
        let mut live = vec![false; c.calls.len()];
        c.live_calls(&bits, &mut scratch, &mut live);
        let mut seen = vec![false; c.nodes.len()];
        walk(&c, &bits, c.roots[0], &mut seen);
        for (k, call) in c.calls.iter().enumerate() {
            assert_eq!(live[k], seen[call.node as usize]);
            if live[k] {
                alive += 1;
            } else {
                dead += 1;
            }
        }
    }
    assert!(dead > 300 && alive > 3000, "{dead} {alive}");
}

/// The rewritten forms (canon module docs) on explicit values: value, tangent, extra roots.
#[test]
fn stateful_rewrite_values() {
    let eval = |pool: &ExprPool, root: ExprId, vars: &[f64], spars: &[f64]| {
        let c = Canon::with_state(pool, &[root]).unwrap();
        let mut pars: Vec<f64> = c.pars.iter().map(|&l| par_value(l, 0.0, 27.0)).collect();
        pars.extend_from_slice(spars);
        assert_eq!(pars.len(), c.n_pars());
        let mut o = EvalOut::default();
        T0::new(&c).eval(&c, vars, &pars, &mut o);
        (c, o)
    };
    let mut pool = ExprPool::default();
    let x = pool.push(ExprNode::Leaf(Leaf::V(1)));
    // ddt(x) = (x - X) * r, d/dx = r; extra roots [x, x]
    let d = pool.push(ExprNode::Op(Op::Ddt, vec![x]));
    let (c, o) = eval(&pool, d, &[3.0], &[1.0, 10.0]);
    assert_eq!(c.calls[0].kind, crate::CallKind::Ddt);
    assert_eq!((o.values[0], o.tans[0]), (20.0, 10.0));
    assert_eq!(&o.values[1..], &[3.0, 3.0]);
    // OP form: r = 0
    assert_eq!(eval(&pool, d, &[3.0], &[0.0, 0.0]).1.values[0], 0.0);
    // idt(x, ic) = w*ic + (Y + hh*(x + X)); extra roots [x, value]
    let ic = pool.push(ExprNode::Const(0.25));
    let i2 = pool.push(ExprNode::Op(Op::Sdt, vec![x, ic]));
    let (_, o) = eval(&pool, i2, &[2.0], &[0.0, 1.0, 0.5, 4.0]);
    assert_eq!((o.values[0], o.tans[0]), (1.0 + 0.5 * 6.0, 0.5));
    assert_eq!(&o.values[1..], &[2.0, 4.0]);
    let (_, o) = eval(&pool, i2, &[2.0], &[1.0, 0.0, 0.0, 0.0]);
    assert_eq!(o.values[0], 0.25, "OP: ic");
    // idt(x, ic, rst): ic while rst > 0.5 (a decision)
    let rst = pool.push(ExprNode::Leaf(Leaf::V(2)));
    let i3 = pool.push(ExprNode::Op(Op::Sdt, vec![x, ic, rst]));
    let (c, o) = eval(&pool, i3, &[2.0, 0.7], &[0.0, 1.0, 0.5, 4.0]);
    assert_eq!(o.values[0], 0.25);
    assert_eq!(c.decisions.len(), 1);
    assert!(o.bits[0]);
    let (_, o) = eval(&pool, i3, &[2.0, 0.3], &[0.0, 1.0, 0.5, 4.0]);
    assert_eq!(o.values[0], 4.0);
    // delay(x, td) = w*x + c; extra roots [x, td]; constant td slot recorded
    let td = pool.push(ExprNode::Const(1e-6));
    let dl = pool.push(ExprNode::Op(Op::Delay, vec![x, td]));
    let (c, o) = eval(&pool, dl, &[2.0], &[0.0, 7.0]);
    assert_eq!((o.values[0], o.tans[0]), (7.0, 0.0));
    assert_eq!(&o.values[1..], &[2.0, 1e-6]);
    assert!(c.calls[0].td_slot.is_some());
    assert_eq!(
        eval(&pool, dl, &[2.0], &[1.0, 0.0]).1.values[0],
        2.0,
        "OP: x"
    );
    // the third operand (LTspice's maximum delay) is not evaluated
    let big = pool.push(ExprNode::Const(1e-3));
    let dl3 = pool.push(ExprNode::Op(Op::Delay, vec![x, td, big]));
    let (c, _) = eval(&pool, dl3, &[2.0], &[0.0, 7.0]);
    assert_eq!(c.consts.len(), 1);
}

/// Declines: stateful calls outside behavioral sources, wrong operand counts, a constant
/// delay that is not positive (LTspice: fatal "A constant delay must be specified as positive
/// definite", probes dl_zero, dl_neg).
#[test]
fn stateful_declines() {
    let mut pool = ExprPool::default();
    let x = pool.push(ExprNode::Leaf(Leaf::V(1)));
    for (op, key) in [
        (Op::Ddt, "lt:bfunc:ddt"),
        (Op::Sdt, "lt:bfunc:sdt"),
        (Op::Delay, "lt:bfunc:delay"),
    ] {
        let n = pool.push(ExprNode::Op(op, vec![x, x]));
        assert_eq!(Canon::new(&pool, &[n]).unwrap_err().key, key);
    }
    let bad = [
        ExprNode::Op(Op::Ddt, vec![x, x]),
        ExprNode::Op(Op::Sdt, vec![]),
        ExprNode::Op(Op::Sdt, vec![x, x, x, x]),
        ExprNode::Op(Op::Delay, vec![x]),
        ExprNode::Op(Op::Delay, vec![x, x, x, x]),
    ];
    for n in bad {
        let id = pool.push(n);
        assert_eq!(
            Canon::with_state(&pool, &[id]).unwrap_err().key,
            "lt:expr:arity"
        );
    }
    for td in [0.0, -1e-6, f64::NAN] {
        let c = pool.push(ExprNode::Const(td));
        let n = pool.push(ExprNode::Op(Op::Delay, vec![x, c]));
        assert_eq!(
            Canon::with_state(&pool, &[n]).unwrap_err().key,
            "lt:bfunc:delay:td-nonpositive"
        );
    }
}

/// Slot-major execution (small lane counts: scalar ops per slot) ≡ instruction-major lane loops
/// (array cores) bitwise, on random expressions over the full op set incl. domain edges: every
/// lane of a lane-major run is re-run slot-major in a VM of 1..=SLOT_MAJOR_MAX slots, in a
/// random slot.
#[test]
fn t1_slot_major_equals_lane_loops() {
    use crate::t1::SLOT_MAJOR_MAX;
    let mut r = Rng::new(0x5eed_e5c1);
    let (mut checked, mut nan_payload, mut flagged) = (0usize, 0usize, 0usize);
    let mut fused = 0usize;
    for case in 0..2000 {
        let mut pool = ExprPool::default();
        let mut leaves = Vec::new();
        let n_roots = 1 + r.below(2);
        let roots: Vec<ExprId> = (0..n_roots)
            .map(|_| {
                let depth = 2 + r.below(5) as u32;
                gen_expr(&mut r, &mut pool, &mut leaves, depth)
            })
            .collect();
        let c = Canon::new(&pool, &roots).expect("supported");
        let p = Program::compile(&c);
        let lanes = SLOT_MAJOR_MAX + 1 + r.below(5);
        let mut vm = Vm::new(&p, lanes);
        let small = 1 + r.below(SLOT_MAJOR_MAX);
        let mut one = Vm::new(&p, small);
        fused += one.n_fused();
        let mut inputs = Vec::new();
        for lane in 0..lanes {
            let vars: Vec<f64> = (0..c.n_vars()).map(|_| value(&mut r)).collect();
            let t = value(&mut r);
            let pars: Vec<f64> = c.pars.iter().map(|&l| par_value(l, t, 27.0)).collect();
            for (j, &v) in vars.iter().enumerate() {
                vm.set_var(j, lane, v);
            }
            for (j, &v) in pars.iter().enumerate() {
                vm.set_par(&p, j, lane, v);
            }
            for (s, &v) in c.consts.iter().enumerate() {
                vm.set_const(&p, s, lane, v);
            }
            inputs.push((vars, pars));
        }
        vm.run(&p, lanes);
        for (lane, (vars, pars)) in inputs.iter().enumerate() {
            // the other slots keep earlier lanes' inputs (slots are independent)
            let slot = r.below(small);
            for (j, &v) in vars.iter().enumerate() {
                one.set_var(j, slot, v);
            }
            for (j, &v) in pars.iter().enumerate() {
                one.set_par(&p, j, slot, v);
            }
            for (s, &v) in c.consts.iter().enumerate() {
                one.set_const(&p, s, slot, v);
            }
            one.run(&p, small);
            let (mut a, mut b) = (EvalOut::default(), EvalOut::default());
            vm.read(&p, lane, &mut a);
            one.read(&p, slot, &mut b);
            nan_payload += (!a.bit_eq(&b)) as usize;
            assert!(
                a.bit_eq_nan(&b),
                "case {case} lane {lane}: lanes != slot-major\nlanes {}\nslot-major {}\npool {:?}",
                describe(&a),
                describe(&b),
                pool.nodes
            );
            checked += 1;
            flagged += a.flags.iter().filter(|&&f| f).count();
        }
    }
    eprintln!("checked {checked}, NaN-payload-only differences {nan_payload}");
    assert!(checked > 5000, "{checked}");
    assert!(flagged > 50, "flagged {flagged}");
    assert!(fused > 500, "fused {fused}");
}

/// `Canon::condition_only` (G4): comparisons that reach the value only through an
/// `if` condition (also through logic operators) are condition-only; a comparison in a branch,
/// a root comparison and one shared with an arithmetic use are not; `if` decisions never are.
#[test]
fn condition_only_decisions() {
    let mut pool = ExprPool::default();
    let v: Vec<ExprId> = (1..=4)
        .map(|k| pool.push(ExprNode::Leaf(Leaf::V(k))))
        .collect();
    let c = |pool: &mut ExprPool, x: f64| pool.push(ExprNode::Const(x));
    let (h, t, one, two) = (
        c(&mut pool, 0.5),
        c(&mut pool, 3.81),
        c(&mut pool, 1.0),
        c(&mut pool, 2.0),
    );
    let a = pool.push(ExprNode::Op(Op::Gt, vec![v[0], h])); // cond (through &, |)
    let b = pool.push(ExprNode::Op(Op::Lt, vec![v[1], t])); // cond (through &, |)
    let d = pool.push(ExprNode::Op(Op::Gt, vec![v[2], one])); // cond (through |, !)
    let nd = pool.push(ExprNode::Op(Op::Not, vec![d]));
    let ab = pool.push(ExprNode::Op(Op::And, vec![a, b]));
    let cond = pool.push(ExprNode::Op(Op::Or, vec![ab, nd]));
    let br = pool.push(ExprNode::Op(Op::Gt, vec![v[1], one])); // branch value: not cond
    let m = pool.push(ExprNode::Op(Op::Mul, vec![v[0], two]));
    let e1 = pool.push(ExprNode::Op(Op::If, vec![cond, m, br]));
    // shared: v4 > 2 is an `if` condition and a factor
    let s = pool.push(ExprNode::Op(Op::Gt, vec![v[3], two]));
    let f = pool.push(ExprNode::Op(Op::Mul, vec![s, two]));
    let e2 = pool.push(ExprNode::Op(Op::If, vec![s, f, one]));
    let root_cmp = pool.push(ExprNode::Op(Op::Ge, vec![v[2], two])); // a root: not cond
    let canon = Canon::new(&pool, &[e1, e2, root_cmp]).unwrap();
    let co = canon.condition_only();
    assert_eq!(co.len(), canon.decisions.len());
    let mut got: Vec<(Op, Leaf, bool)> = Vec::new();
    for (k, dd) in canon.decisions.iter().enumerate() {
        let crate::canon::CNode::Op(op, args) = &canon.nodes[dd.node as usize] else {
            unreachable!()
        };
        let leaf = match &canon.nodes[args[0] as usize] {
            crate::canon::CNode::Var(i) => canon.vars[*i as usize],
            _ => Leaf::V(0),
        };
        got.push((*op, leaf, co[k]));
    }
    let flag = |op: Op, l: u32| {
        got.iter()
            .find(|g| g.0 == op && g.1 == Leaf::V(l))
            .map(|g| g.2)
    };
    assert_eq!(flag(Op::Gt, 1), Some(true));
    assert_eq!(flag(Op::Lt, 2), Some(true));
    assert_eq!(flag(Op::Gt, 3), Some(true));
    assert_eq!(flag(Op::Gt, 2), Some(false));
    assert_eq!(flag(Op::Gt, 4), Some(false));
    assert_eq!(flag(Op::Ge, 3), Some(false));
    assert!(got.iter().filter(|g| g.0 == Op::If).all(|g| !g.2));
    assert_eq!(got.iter().filter(|g| g.2).count(), 3);
}

/// `Canon::locatable` (`fs_bloc`): comparisons of values are located, the
/// `if` over one is not (nor one over a comparison of comparisons), an `if` over a value is;
/// the kinks of `limit`, `min` and `max` never are.
#[test]
fn locatable_decisions() {
    let mut pool = ExprPool::default();
    let v: Vec<ExprId> = (1..=3)
        .map(|k| pool.push(ExprNode::Leaf(Leaf::V(k))))
        .collect();
    let one = pool.push(ExprNode::Const(1.0));
    let two = pool.push(ExprNode::Const(2.0));
    let cmp = pool.push(ExprNode::Op(Op::Gt, vec![v[0], v[1]]));
    let e1 = pool.push(ExprNode::Op(Op::If, vec![cmp, one, two]));
    let e2 = pool.push(ExprNode::Op(Op::If, vec![v[2], one, two]));
    let e3 = pool.push(ExprNode::Op(Op::Limit, vec![v[0], one, two]));
    let e4 = pool.push(ExprNode::Op(Op::Max, vec![v[0], v[2]]));
    let step = pool.push(ExprNode::Op(Op::U, vec![v[1]]));
    // a comparison of a truth value: its crossing value jumps
    let e5 = pool.push(ExprNode::Op(Op::Lt, vec![cmp, v[2]]));
    let canon = Canon::new(&pool, &[e1, e2, e3, e4, step, e5]).unwrap();
    let loc = canon.locatable();
    assert_eq!(loc.len(), canon.decisions.len());
    let mut got: Vec<Op> = Vec::new();
    for (d, &l) in canon.decisions.iter().zip(&loc) {
        let crate::canon::CNode::Op(op, _) = &canon.nodes[d.node as usize] else {
            unreachable!()
        };
        if l {
            got.push(*op);
        }
    }
    // the comparison, the `if` over V(3) and `u`
    assert_eq!(got.len(), 3, "{got:?}");
    for op in [Op::Gt, Op::If, Op::U] {
        assert!(got.contains(&op), "{got:?}");
    }
}

/// A comparison whose `if` is continuous at the crossing (a kink, as `max` makes one) is
/// not located; one that jumps, however little, and one the test cannot decide are.
#[test]
fn kinks_are_not_located() {
    let mut p = ExprPool::default();
    let x = p.push(ExprNode::Leaf(Leaf::V(1)));
    let y = p.push(ExprNode::Leaf(Leaf::V(2)));
    let z = p.push(ExprNode::Leaf(Leaf::V(3)));
    let mut c = |v: f64| p.push(ExprNode::Const(v));
    let (zero, one, k, a, b) = (c(0.0), c(1.0), c(3.7e-3), c(0.7), c(2.1));
    let (three, three2, near) = (c(3.0), c(3.0), c(2.1000001));
    let mut op = |o: Op, a: &[ExprId]| p.push(ExprNode::Op(o, a.to_vec()));
    let kx = op(Op::Mul, &[k, x]);
    let pos = op(Op::Gt, &[x, zero]);
    let neg = op(Op::Lt, &[zero, x]);
    let kinked = op(Op::If, &[pos, kx, zero]);
    let mirrored = op(Op::If, &[neg, kx, zero]);
    // two nodes: x-y > 0 against k*(x-y), the difference written twice; and x >= y
    let (d1, d2) = (op(Op::Sub, &[x, y]), op(Op::Sub, &[x, y]));
    let kd = op(Op::Mul, &[k, d2]);
    let dpos = op(Op::Gt, &[d1, zero]);
    let diff = op(Op::If, &[dpos, kd, zero]);
    let ge = op(Op::Ge, &[x, y]);
    let (xz, yz) = (op(Op::Mul, &[x, z]), op(Op::Mul, &[y, z]));
    let larger = op(Op::If, &[ge, xz, yz]);
    // 3*x - 2.1 is 0 at x = 0.7 only to rounding
    let above = op(Op::Gt, &[x, a]);
    let x3 = op(Op::Mul, &[three, x]);
    let line = op(Op::Sub, &[x3, b]);
    let rounded = op(Op::If, &[above, line, zero]);
    let y3 = op(Op::Mul, &[three2, x]);
    let off = op(Op::Sub, &[y3, near]);
    let small_jump = op(Op::If, &[above, off, zero]);
    let jump = op(Op::If, &[pos, one, zero]);
    let gated = op(Op::If, &[pos, y, zero]);
    let inner = op(Op::If, &[above, kx, zero]);
    let nested = op(Op::If, &[pos, inner, zero]);
    let product = op(Op::Mul, &[pos, kx]);
    let en = op(Op::Gt, &[y, one]);
    let both = op(Op::And, &[pos, en]);
    let logic = op(Op::If, &[both, kx, zero]);
    let slope = op(Op::Ddt, &[kinked]);
    let two = op(Op::Add, &[kinked, jump]);
    let twice = op(Op::Add, &[kinked, mirrored]);
    let located = |root: ExprId| {
        let c = Canon::with_state(&p, &[root]).unwrap();
        c.locatable().into_iter().filter(|&l| l).count()
    };
    for (what, root) in [
        ("k*x", kinked),
        ("0 < x", mirrored),
        ("k*(x-y)", diff),
        ("x*z or y*z", larger),
        ("3*x-2.1", rounded),
        ("two kinks", twice),
    ] {
        assert_eq!(located(root), 0, "{what}");
    }
    for (what, root, n) in [
        ("1 or 0", jump, 1),
        ("jump of 1e-7", small_jump, 1),
        ("y or 0", gated, 1),
        ("branch with a jump", nested, 2),
        ("comparison as a factor", product, 1),
        ("part of a condition", logic, 2),
        ("ddt of a kink", slope, 1),
        ("one comparison, a kink and a jump", two, 1),
        ("a comparison alone", pos, 1),
    ] {
        assert_eq!(located(root), n, "{what}");
    }
}

/// `hold(x)` (held conditions): with states a call `w*x + X`
/// (value `X` in the transient, `x` in the OP form, extra roots `[x, x]`); without states and
/// in the small-signal canon `x` itself. A comparison that reaches the value only through a
/// held `if` condition is condition-only, also with the hold's update roots among the roots.
#[test]
fn hold_rewrite_and_condition_only() {
    let mut pool = ExprPool::default();
    let x = pool.push(ExprNode::Leaf(Leaf::V(1)));
    let y = pool.push(ExprNode::Leaf(Leaf::V(2)));
    let h = pool.push(ExprNode::Const(0.5));
    let gt = pool.push(ExprNode::Op(Op::Gt, vec![x, h]));
    let hd = pool.push(ExprNode::Op(Op::Hold, vec![gt]));
    let one = pool.push(ExprNode::Const(1.0));
    let e = pool.push(ExprNode::Op(Op::If, vec![hd, y, one]));
    let c = Canon::with_state(&pool, &[e]).unwrap();
    assert_eq!(c.calls.len(), 1);
    assert_eq!(c.calls[0].kind, crate::CallKind::Hold);
    assert_eq!(c.n_spars, 2);
    let co = c.condition_only();
    for (k, d) in c.decisions.iter().enumerate() {
        let crate::canon::CNode::Op(op, _) = &c.nodes[d.node as usize] else {
            unreachable!()
        };
        assert_eq!(co[k], *op == Op::Gt, "{op:?}");
    }
    // the held condition changes when a point is accepted: nothing to locate (`fs_bloc`)
    assert!(c.locatable().iter().all(|&l| !l));
    let eval = |vars: &[f64], spars: &[f64]| {
        let mut pars: Vec<f64> = c.pars.iter().map(|&l| par_value(l, 0.0, 27.0)).collect();
        pars.extend_from_slice(spars);
        let mut o = EvalOut::default();
        T0::new(&c).eval(&c, vars, &pars, &mut o);
        o
    };
    // transient: [w, X] = [0, 1]: the held condition selects y although x <= 0.5 now
    let o = eval(&[0.2, 7.0], &[0.0, 1.0]);
    assert_eq!(o.values[0], 7.0);
    assert_eq!(
        &o.values[1..],
        &[0.0, 0.0],
        "update roots: the condition at this point"
    );
    let o = eval(&[0.9, 7.0], &[0.0, 0.0]);
    assert_eq!(o.values[0], 1.0);
    // OP form [1, 0]: implicit
    assert_eq!(eval(&[0.9, 7.0], &[1.0, 0.0]).values[0], 7.0);
    assert_eq!(eval(&[0.2, 7.0], &[1.0, 0.0]).values[0], 1.0);
    // no states / small-signal canon: hold(x) = x, no calls
    for c2 in [
        Canon::new(&pool, &[e]).unwrap(),
        Canon::for_ac(&pool, &[e]).unwrap(),
    ] {
        assert!(c2.calls.is_empty());
        assert_eq!(c2.n_spars, 0);
    }
}

/// `atanh` follows LTspice 17.2.4's law, the logarithm for
/// `|x| <= x_c = 1 - e^-15`, else `sign(x) * (|x| - x_c) / ((1 - x_c) (1 + x_c))`. The values are
/// LTspice's `.meas param atanh(x0)` (fixtures `tests/fixtures/ltspice/front/atanh/atanh_a.log`
/// and `atanh_c.log` at the switch point; 12 digits) and the AC
/// slope of `B=atanh(V(x))` (`atanh_b`). The run-time
/// value (T0, T1), the parameter evaluator and the slope agree; T0 and T1 bitwise.
#[test]
fn atanh_follows_the_ltspice_law() {
    let d = fs_libm::exp(-15.0);
    let lt: &[(f64, f64)] = &[
        // atanh_c: both sides of x_c (x_c itself takes the logarithm)
        (1.0 - d, 7.84657351385),
        (1.0 - d * 1.000001, 7.84657301373),
        (1.0 - d * 0.999999, 4.99941434888e-07),
        (0.9999997, 0.00964739563734),
        (0.9999996, 7.71247413518),
        (-1.0 + d * 0.999999, -4.99941434888e-07),
        (-(1.0 - d), -7.84657351385),
        (-1.0 + d * 1.000001, -7.84657301373),
        (-1e100, -1.63450893638e106),
        (-1e10, -1.63450893622e16),
        (-1000.0, -1632874427.95),
        (-2.0, -1634509.43638),
        (-1.1, -163451.393638),
        (-1.001, -1635.00893646),
        (-1.000001, -2.13450901272),
        (-1.000000001, -0.501634585547),
        (-1.0, -0.500000076476),
        (-0.999999, -7.25432861925),
        (-0.5, -0.549306144334),
        (0.9, 1.47221948958),
        (0.999, 3.80020116725),
        (0.999999, 7.25432861925),
        (0.999999999, 0.498365567585),
        (0.999999999999, 0.499998442003),
        (1.0, 0.500000076476),
        (1.000000000001, 0.50000171113),
        (1.000000001, 0.501634585547),
        (1.000001, 2.13450901272),
        (1.01, 16345.5893639),
        (2.0, 1634509.43638),
        (10.0, 14710580.9274),
        (1e4, 16343454855.4),
    ];
    let (pool, e) = single(Op::Atanh, 1);
    let c = Canon::new(&pool, &[e]).unwrap();
    let p = Program::compile(&c);
    let mut vm = Vm::new(&p, 1);
    let mut t0 = T0::new(&c);
    for &(x, want) in lt {
        let par = fs_spec::exprop::eval(Op::Atanh, &[x]).unwrap();
        assert!(
            (par - want).abs() <= 2e-10 * want.abs(),
            "param atanh({x:e}) = {par:e}, LTspice {want:e}"
        );
        let mut a = EvalOut::default();
        t0.eval(&c, &[x], &[], &mut a);
        assert_eq!(a.values[0].to_bits(), par.to_bits(), "B atanh({x:e})");
        vm.set_var(0, 0, x);
        vm.run(&p, 1);
        let mut b = EvalOut::default();
        vm.read(&p, 0, &mut b);
        assert!(a.bit_eq(&b), "T0 != T1 at {x:e}");
        let slope = if x.abs() > fs_spec::exprop::ATANH_XC {
            fs_spec::exprop::ATANH_K
        } else {
            1.0 / (1.0 - x * x)
        };
        assert_eq!(a.tans[0], slope, "slope at {x:e}");
    }
    // LTspice's AC slope beyond the switch point (atanh_b, every |x| >= 1 - 1e-9 step)
    assert!((fs_spec::exprop::ATANH_K - 1634508.93638).abs() <= 2e-10 * 1634508.93638);
}

/// Pwr/pwrs tangents at an operand of exactly 0: the exact slope where it is finite
/// (pwrs(x,1) = x: 1; B > 1: 0; pwr(x,1) = |x|: 0), 0 for B < 1 (infinite slope, LTspice 17.2.4
/// gives 0 too); the exponent tangent is 0. T0 and T1 agree bitwise.
#[test]
fn pwr_pwrs_slope_at_zero() {
    let cases: &[(Op, f64, f64)] = &[
        (Op::Pwrs, 1.0, 1.0),
        (Op::Pwrs, 0.5, 0.0),
        (Op::Pwrs, 2.0, 0.0),
        (Op::Pwrs, 0.0, 0.0),
        (Op::Pwrs, -1.0, 0.0),
        (Op::Pwr, 1.0, 0.0),
        (Op::Pwr, 0.5, 0.0),
        (Op::Pwr, 2.0, 0.0),
    ];
    for &op in &[Op::Pwr, Op::Pwrs] {
        let (pool, e) = single(op, 2);
        let c = Canon::new(&pool, &[e]).unwrap();
        let p = Program::compile(&c);
        let mut vm = Vm::new(&p, 1);
        let mut t0 = T0::new(&c);
        for &(o, b, want) in cases.iter().filter(|q| q.0 == op) {
            for x in [0.0, -0.0] {
                let mut a = EvalOut::default();
                t0.eval(&c, &[x, b], &[], &mut a);
                vm.set_var(0, 0, x);
                vm.set_var(0, 1, b);
                vm.run(&p, 1);
                let mut r = EvalOut::default();
                vm.read(&p, 0, &mut r);
                assert!(a.bit_eq(&r), "T0 != T1 {o:?}({x},{b}): {a:?} {r:?}");
                assert_eq!(a.tans[0], want, "d/dx {o:?}({x},{b})");
                assert_eq!(a.tans[1], 0.0, "d/dB {o:?}({x},{b})");
            }
        }
    }
    // composition with a constant exponent: pwrs(tanh(pwrs(x,1)),1) = tanh(x), slope 1 at 0
    let mut pool = ExprPool::default();
    let x = pool.push(ExprNode::Leaf(Leaf::V(1)));
    let one = pool.push(ExprNode::Const(1.0));
    let i = pool.push(ExprNode::Op(Op::Pwrs, vec![x, one]));
    let t = pool.push(ExprNode::Op(Op::Tanh, vec![i]));
    let e = pool.push(ExprNode::Op(Op::Pwrs, vec![t, one]));
    let c = Canon::new(&pool, &[e]).unwrap();
    let p = Program::compile(&c);
    let mut vm = Vm::new(&p, 1);
    let mut a = EvalOut::default();
    T0::new(&c).eval(&c, &[0.0], &[], &mut a);
    for (s, &k) in c.consts.iter().enumerate() {
        vm.set_const(&p, s, 0, k);
    }
    vm.set_var(0, 0, 0.0);
    vm.run(&p, 1);
    let mut r = EvalOut::default();
    vm.read(&p, 0, &mut r);
    assert!(a.bit_eq(&r), "T0 != T1 composite: {a:?} {r:?}");
    assert_eq!(a.tans[0], 1.0);
}

/// The tangent of `x**n` (constant integer n) and of a table with a repeated first x is
/// finite at the singular point, bitwise the same in T0 and T1; `n >= 1` programs are as before.
#[test]
fn int_power_and_vertical_table_slopes_are_finite() {
    let check = |pool: &ExprPool, e: ExprId, vars: &[f64], want: &[f64]| {
        let c = Canon::new(pool, &[e]).unwrap();
        let p = Program::compile(&c);
        let mut vm = Vm::new(&p, 1);
        let mut a = EvalOut::default();
        T0::new(&c).eval(&c, vars, &[], &mut a);
        for (s, &k) in c.consts.iter().enumerate() {
            vm.set_const(&p, s, 0, k);
        }
        for (j, &x) in vars.iter().enumerate() {
            vm.set_var(0, j, x);
        }
        vm.run(&p, 1);
        let mut r = EvalOut::default();
        vm.read(&p, 0, &mut r);
        assert!(a.bit_eq(&r), "T0 != T1 at {vars:?}: {a:?} {r:?}");
        assert_eq!(a.tans, want, "tangents at {vars:?}");
        p.code().len()
    };
    let pow = |n: f64| {
        let mut pool = ExprPool::default();
        let x = pool.push(ExprNode::Leaf(Leaf::V(1)));
        let k = pool.push(ExprNode::Const(n));
        let e = pool.push(ExprNode::Op(Op::Pow, vec![x, k]));
        (pool, e)
    };
    let mut len = [0; 2];
    for (n, x, want) in [
        (0.0, 0.0, 0.0),
        (0.0, 3.0, 0.0),
        (0.0, 5e-324, 0.0), // pow(x, -1) overflows
        (-1.0, 0.0, 0.0),
        (-1.0, -0.0, 0.0),
        (-1.0, 2.0, -0.25),
        (-2.0, 0.0, 0.0),
        (-3.0, -1.0, -3.0),
        (1.0, 0.0, 1.0),
        (2.0, 0.0, 0.0),
        (3.0, 2.0, 12.0),
    ] {
        let (pool, e) = pow(n);
        len[(n < 1.0) as usize] = check(&pool, e, &[x], &[want]);
    }
    assert!(len[0] < len[1], "the guard is in n <= 0 programs only");
    // V(b) * V(a)**-1 at 0, 0
    let (mut pool, e) = pow(-1.0);
    let b = pool.push(ExprNode::Leaf(Leaf::V(2)));
    let e = pool.push(ExprNode::Op(Op::Mul, vec![e, b]));
    let c = Canon::new(&pool, &[e]).unwrap();
    let mut a = EvalOut::default();
    T0::new(&c).eval(&c, &[0.0, 0.0], &[], &mut a);
    assert!(a.tans.iter().all(|t| t.is_finite()), "{a:?}");
    // tables: (x, points, slope)
    for (x, pts, want) in [
        (0.0, vec![0.0, 1.0, 0.0, 1.0, 1.0, 2.0], 0.0), // 0/0
        (0.0, vec![0.0, 0.0, 0.0, 1.0], 0.0),           // 1/0
        (0.0, vec![0.0, 0.0, 0.0, 1.0, 1.0, 3.0], 0.0),
        (0.5, vec![0.0, 0.0, 0.0, 1.0, 1.0, 3.0], 2.0),
        (1.0, vec![0.0, 0.0, 1.0, 2.0, 1.0, 4.0, 2.0, 5.0], 2.0), // interior: left segment
        (0.0, vec![0.0, 0.0, 1.0, 2.0], 2.0),
    ] {
        let mut pool = ExprPool::default();
        let mut args = vec![pool.push(ExprNode::Leaf(Leaf::V(1)))];
        args.extend(pts.iter().map(|&k| pool.push(ExprNode::Const(k))));
        let e = pool.push(ExprNode::Op(Op::Table, args));
        check(&pool, e, &[x], &[want]);
    }
}

/// notice detector: fires only for a base of exactly 0, 0 < exponent < 1 (sqrt) and a
/// nonzero base tangent; never changes the evaluation.
#[test]
fn zero_power_slope_detector() {
    // pwrs(tanh(pwrs(x*k, a)), b) with x = V1, k = V2, a = V3, b = 2
    let mut pool = ExprPool::default();
    let x = pool.push(ExprNode::Leaf(Leaf::V(1)));
    let k = pool.push(ExprNode::Leaf(Leaf::V(2)));
    let a = pool.push(ExprNode::Leaf(Leaf::V(3)));
    let two = pool.push(ExprNode::Const(2.0));
    let xk = pool.push(ExprNode::Op(Op::Mul, vec![x, k]));
    let i = pool.push(ExprNode::Op(Op::Pwrs, vec![xk, a]));
    let t = pool.push(ExprNode::Op(Op::Tanh, vec![i]));
    let e = pool.push(ExprNode::Op(Op::Pwrs, vec![t, two]));
    let c = Canon::new(&pool, &[e]).unwrap();
    let mut t0 = T0::new(&c);
    let mut o = EvalOut::default();
    let cases: &[([f64; 3], bool)] = &[
        ([0.0, 1.0, 0.5], true),    // the shape
        ([-0.0, 1.0, 0.5], true),   // signed zero is zero
        ([1e-12, 1.0, 0.5], false), // off zero: exact rules
        ([0.0, 1.0, 1.0], false),   // exponent 1: finite slope
        ([0.0, 1.0, 1.5], false),   // exponent > 1: slope 0 is exact
        ([0.0, 0.0, 0.5], false),   // base tangent (k, x) = (0, 0)
    ];
    for &(v, want) in cases {
        t0.eval(&c, &v, &[], &mut o);
        let before = o.clone();
        let hit = t0.zero_power_slope(&c);
        assert_eq!(hit, want.then_some(Op::Pwrs), "{v:?}");
        t0.eval(&c, &v, &[], &mut o);
        assert!(before.bit_eq(&o), "detector changed the evaluation");
    }
    // sqrt alone at 0
    let (pool, e) = single(Op::Sqrt, 1);
    let c = Canon::new(&pool, &[e]).unwrap();
    let mut t0 = T0::new(&c);
    t0.eval(&c, &[0.0], &[], &mut o);
    assert_eq!(t0.zero_power_slope(&c), Some(Op::Sqrt));
    t0.eval(&c, &[4.0], &[], &mut o);
    assert_eq!(t0.zero_power_slope(&c), None);
}

/// test builder: a tiny expression pool with V(1).. as variables.
struct Eb(ExprPool);

impl Eb {
    fn v(&mut self, k: u32) -> ExprId {
        self.0.push(ExprNode::Leaf(Leaf::V(k)))
    }
    fn k(&mut self, c: f64) -> ExprId {
        self.0.push(ExprNode::Const(c))
    }
    fn op(&mut self, op: Op, a: &[ExprId]) -> ExprId {
        self.0.push(ExprNode::Op(op, a.to_vec()))
    }
    /// pwrs(tanh(pwrs(x*k, a)), 1/a): the flux-inductor shape (slope k at x = 0)
    fn flux(&mut self, x: ExprId, k: f64, a: f64) -> ExprId {
        let kk = self.k(k);
        let xk = self.op(Op::Mul, &[x, kk]);
        let ae = self.k(a);
        let i = self.op(Op::Pwrs, &[xk, ae]);
        let t = self.op(Op::Tanh, &[i]);
        let b = self.k(1.0 / a);
        self.op(Op::Pwrs, &[t, b])
    }
}

/// `T0::singular_slopes` of root `e` at `vars`: outcome and tangents; checks that the
/// evaluation output and T0's state equal a plain `eval` and that a repeat is bitwise equal.
fn sing(pool: &ExprPool, e: ExprId, vars: &[f64]) -> (crate::Singular, Vec<f64>) {
    let c = Canon::new(pool, &[e]).unwrap();
    let mut t0 = T0::new(&c);
    let (mut o, mut o2) = (EvalOut::default(), EvalOut::default());
    let mut tans = vec![0.0; c.n_vars()];
    let r = t0.singular_slopes(&c, vars, &[], &mut o, &mut tans);
    t0.eval(&c, vars, &[], &mut o2);
    assert!(o.bit_eq(&o2), "singular_slopes left a different evaluation");
    let mut tans2 = vec![0.0; c.n_vars()];
    let r2 = t0.singular_slopes(&c, vars, &[], &mut o2, &mut tans2);
    assert_eq!(r, r2);
    assert!(
        tans.iter()
            .zip(&tans2)
            .all(|(a, b)| a.to_bits() == b.to_bits())
    );
    if r != crate::Singular::Resolved {
        // the rule tangents are kept
        assert!(
            tans.iter()
                .zip(&o.tans)
                .all(|(a, b)| a.to_bits() == b.to_bits())
        );
    }
    (r, tans)
}

/// Composed slopes through a singular power root resolve to the analytic limit.
#[test]
fn singular_slopes_accept_analytic() {
    use crate::Singular;
    let close = |got: f64, want: f64| (got - want).abs() <= 2e-6 * want.abs();
    // flux shape, several exponents and scales (slope k)
    for &(k, a) in &[
        (1.0, 0.5),
        (1e3, 0.5),
        (1e-3, 0.5),
        (1.0, 0.25),
        (1e6, 0.3),
        (2.0, 0.9),
    ] {
        let mut b = Eb(ExprPool::default());
        let x = b.v(1);
        let e = b.flux(x, k, a);
        let (r, t) = sing(&b.0, e, &[0.0]);
        assert_eq!(r, Singular::Resolved, "k {k} a {a}");
        assert!(close(t[0], k), "k {k} a {a}: {}", t[0]);
        // off zero the rules are exact and nothing is probed
        let (r, _) = sing(&b.0, e, &[1e-3 / k]);
        assert_eq!(r, Singular::None);
    }
    // pwrs(pwrs(x - y, 0.5), 2) + 3 y at x = y = 5: slopes (1, -1 + 3); base off-zero vars
    let mut b = Eb(ExprPool::default());
    let (x, y) = (b.v(1), b.v(2));
    let d = b.op(Op::Sub, &[x, y]);
    let h = b.k(0.5);
    let two = b.k(2.0);
    let i = b.op(Op::Pwrs, &[d, h]);
    let s = b.op(Op::Pwrs, &[i, two]);
    let three = b.k(3.0);
    let y3 = b.op(Op::Mul, &[three, y]);
    let e = b.op(Op::Add, &[s, y3]);
    let (r, t) = sing(&b.0, e, &[5.0, 5.0]);
    assert_eq!(r, Singular::Resolved);
    assert!(close(t[0], 1.0) && close(t[1], 2.0), "{t:?}");
    // pwrs(sin(pwrs(x, 1/3)), 3): slope 1, error ~ h^(2/3)
    let mut b = Eb(ExprPool::default());
    let x = b.v(1);
    let third = b.k(1.0 / 3.0);
    let p = b.op(Op::Pwrs, &[x, third]);
    let sn = b.op(Op::Sin, &[p]);
    let three = b.k(3.0);
    let e = b.op(Op::Pwrs, &[sn, three]);
    let (r, t) = sing(&b.0, e, &[0.0]);
    assert_eq!(r, Singular::Resolved);
    assert!(close(t[0], 1.0), "{t:?}");
    // 1 + flux shape (value offset 1, error ~ h): slope 1 within the resolution floor
    let mut b = Eb(ExprPool::default());
    let x = b.v(1);
    let f = b.flux(x, 1.0, 0.5);
    let one = b.k(1.0);
    let e = b.op(Op::Add, &[one, f]);
    let (r, t) = sing(&b.0, e, &[0.0]);
    assert_eq!(r, Singular::Resolved);
    assert!(close(t[0], 1.0), "{t:?}");
    // x * ln(|x|): ln's floor at EPS (LTspice law) makes the implemented function's slope at
    // 0 ln(EPS), the same as the rule tangent of x * ln(|x|) without a power root
    let mut b = Eb(ExprPool::default());
    let x = b.v(1);
    let h = b.k(0.5);
    let two = b.k(2.0);
    let i = b.op(Op::Pwrs, &[x, h]);
    let s = b.op(Op::Pwrs, &[i, two]);
    let ax = b.op(Op::Abs, &[x]);
    let l = b.op(Op::Ln, &[ax]);
    let e = b.op(Op::Mul, &[s, l]);
    let (r, t) = sing(&b.0, e, &[0.0]);
    let e2 = b.op(Op::Mul, &[x, l]);
    let c2 = Canon::new(&b.0, &[e2]).unwrap();
    let mut o = EvalOut::default();
    T0::new(&c2).eval(&c2, &[0.0], &[], &mut o);
    assert_eq!(r, Singular::Resolved);
    assert!(
        close(t[0], o.tans[0]) && o.tans[0] < -50.0,
        "{t:?} {:?}",
        o.tans
    );
}

/// Every fallback keeps the rule tangents (slope 0 through the singular root).
#[test]
fn singular_slopes_fallbacks() {
    use crate::Singular;
    let unres = |b: &Eb, e: ExprId, v: &[f64], what: &str| {
        let (r, t) = sing(&b.0, e, v);
        assert_eq!(r, Singular::Unresolved, "{what}: {t:?}");
    };
    // the infinite slope itself: pwrs(x, 0.5) (divergent quotients)
    let mut b = Eb(ExprPool::default());
    let x = b.v(1);
    let h = b.k(0.5);
    let e = b.op(Op::Pwrs, &[x, h]);
    unres(&b, e, &[0.0], "divergent");
    // one-sided domain: pwrs(x**0.5, 2) (= x for x >= 0; ** is 0 for a negative base)
    let mut b = Eb(ExprPool::default());
    let x = b.v(1);
    let h = b.k(0.5);
    let two = b.k(2.0);
    let p = b.op(Op::Pow, &[x, h]);
    let e = b.op(Op::Pwrs, &[p, two]);
    unres(&b, e, &[0.0], "one-sided domain");
    // kink: pwr(pwr(x, 0.5), 2) = |x| (sides +1 / -1)
    let mut b = Eb(ExprPool::default());
    let x = b.v(1);
    let h = b.k(0.5);
    let two = b.k(2.0);
    let i = b.op(Op::Pwr, &[x, h]);
    let e = b.op(Op::Pwr, &[i, two]);
    unres(&b, e, &[0.0], "kink");
    // slow convergence: flux shape with a = 0.05 (error ~ h^0.1, contraction 16^-0.1 > 1/2)
    let mut b = Eb(ExprPool::default());
    let x = b.v(1);
    let e = b.flux(x, 1.0, 0.05);
    unres(&b, e, &[0.0], "slow");
    // logarithmic divergence: pwrs(pwrs(x, 0.5), 2) * ln(|x| * 1e60) ~ x ln|x| (ln's floor
    // at EPS lies below every probe step: the quotients grow by ln(16) per step)
    let mut b = Eb(ExprPool::default());
    let x = b.v(1);
    let h = b.k(0.5);
    let two = b.k(2.0);
    let i = b.op(Op::Pwrs, &[x, h]);
    let s = b.op(Op::Pwrs, &[i, two]);
    let ax = b.op(Op::Abs, &[x]);
    let big = b.k(1e60);
    let at = b.op(Op::Mul, &[ax, big]);
    let l = b.op(Op::Ln, &[at]);
    let e = b.op(Op::Mul, &[s, l]);
    unres(&b, e, &[0.0], "log divergence");
    // floor before convergence: 1 + pwrs(sin(pwrs(x, 1/3)), 3) (error ~ h^(2/3) needs
    // h ~ 1e-9, where the change of f is below 2^-30 * 1)
    let mut b = Eb(ExprPool::default());
    let x = b.v(1);
    let third = b.k(1.0 / 3.0);
    let p = b.op(Op::Pwrs, &[x, third]);
    let sn = b.op(Op::Sin, &[p]);
    let three = b.k(3.0);
    let c3 = b.op(Op::Pwrs, &[sn, three]);
    let one = b.k(1.0);
    let e = b.op(Op::Add, &[one, c3]);
    unres(&b, e, &[0.0], "offset floor");
    // cancellation floor: 1e6 + flux shape (the value change drops below 2^-30 * 1e6 first)
    let mut b = Eb(ExprPool::default());
    let x = b.v(1);
    let f = b.flux(x, 1.0, 0.5);
    let big = b.k(1e6);
    let e = b.op(Op::Add, &[big, f]);
    unres(&b, e, &[0.0], "cancellation floor");
    // all-or-nothing: x resolvable, y divergent -> both directions keep the rule tangents
    let mut b = Eb(ExprPool::default());
    let (x, y) = (b.v(1), b.v(2));
    let f = b.flux(x, 1.0, 0.5);
    let h = b.k(0.5);
    let g = b.op(Op::Pwrs, &[y, h]);
    let e = b.op(Op::Add, &[f, g]);
    unres(&b, e, &[0.0, 0.0], "all-or-nothing");
}

/// cross-platform identity: the resolved slopes are fixed bits (T0 with fs_libm and
/// exact power-of-2 steps; the suite runs this on arm64 and x86-64).
#[test]
fn singular_slopes_bits() {
    let mut got = Vec::new();
    for &(k, a) in &[(1e3, 0.5), (1.0, 0.25), (1e6, 0.3)] {
        let mut b = Eb(ExprPool::default());
        let x = b.v(1);
        let e = b.flux(x, k, a);
        let (r, t) = sing(&b.0, e, &[0.0]);
        assert_eq!(r, crate::Singular::Resolved);
        got.push(t[0].to_bits());
    }
    let mut b = Eb(ExprPool::default());
    let x = b.v(1);
    let third = b.k(1.0 / 3.0);
    let p = b.op(Op::Pwrs, &[x, third]);
    let sn = b.op(Op::Sin, &[p]);
    let three = b.k(3.0);
    let e = b.op(Op::Pwrs, &[sn, three]);
    let (r, t) = sing(&b.0, e, &[0.0]);
    assert_eq!(r, crate::Singular::Resolved);
    got.push(t[0].to_bits());
    let want: [u64; 4] = [
        4652007308755856042,
        4607182415936706493,
        4696837146131759732,
        4607182418531581968,
    ];
    assert_eq!(
        got,
        want,
        "{:?}",
        got.iter().map(|&b| f64::from_bits(b)).collect::<Vec<_>>()
    );
}

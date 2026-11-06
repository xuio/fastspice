//! Unit tests of the `.machine` group: evaluation order (probes m06,
//! m07, m11, m12, m29), explicit outputs (m04, m08, m24), OP outputs (m05, m22), step control
//! (m01, m13*, m14, m20*), rejected-step isolation, the chatter guard, G1, T0 = T1.

use fs_ir::{Circuit, ExprId, ExprNode, InstKind, Leaf, Op, Param, Value};

use super::*;
use crate::api::{Phase, PhaseCx, States, Tier};
use crate::devtest::{Rng, Sim, circuit, inst, step_cx};
use crate::testkit::default_run;

fn push(c: &mut Circuit, n: ExprNode) -> ExprId {
    c.exprs.push(n)
}

fn v(c: &mut Circuit, u: u32) -> ExprId {
    push(c, ExprNode::Leaf(Leaf::V(u)))
}

fn k(c: &mut Circuit, x: f64) -> ExprId {
    push(c, ExprNode::Const(x))
}

fn op(c: &mut Circuit, o: Op, a: &[ExprId]) -> ExprId {
    push(c, ExprNode::Op(o, a.to_vec()))
}

/// `V(u) > th`.
fn gt(c: &mut Circuit, u: u32, th: f64) -> ExprId {
    let a = v(c, u);
    let b = k(c, th);
    op(c, Op::Gt, &[a, b])
}

fn state(c: &mut Circuit) -> ExprId {
    push(c, ExprNode::Leaf(Leaf::X))
}

/// A machine with states `values`, rules `(from, to, cond)` (from -1 = `*`), outputs `(node,
/// expr)` to ground.
fn machine(
    c: &mut Circuit,
    tripdt: Option<f64>,
    values: &[f64],
    rules: &[(i32, u32, ExprId)],
    outs: &[(u32, ExprId)],
) {
    let terms: Vec<u32> = outs.iter().flat_map(|&(n, _)| [n, 0]).collect();
    let mut i = inst(
        &format!("@machine{}", c.instances.len() + 1),
        InstKind::LtMachine,
        &terms,
    );
    if let Some(t) = tripdt {
        i.params.push(Param {
            key: "tripdt".into(),
            value: Value::Num(t),
        });
    }
    for (j, &x) in values.iter().enumerate() {
        i.params.push(Param {
            key: "state".into(),
            value: Value::List(vec![Value::Str(format!("s{j}")), Value::Num(x)]),
        });
    }
    for &(f, t, e) in rules {
        i.params.push(Param {
            key: "rule".into(),
            value: Value::List(vec![
                Value::Num(f64::from(f)),
                Value::Num(f64::from(t)),
                Value::Expr(e),
            ]),
        });
    }
    for &(_, e) in outs {
        i.params.push(Param {
            key: "output".into(),
            value: Value::Expr(e),
        });
    }
    c.instances.push(i);
}

/// The test harness: one group, the core's state rotation and phase sequence.
struct H {
    sim: Sim,
    step: Vec<f64>,
}

impl H {
    fn new(c: &Circuit, tier: Tier) -> H {
        let sim = Sim::new(c, tier);
        let n = sim.plan.n_cells(Class::Step);
        H {
            sim,
            step: vec![f64::NAN; n],
        }
    }

    fn phase(&mut self, phase: Phase) {
        for g in &mut self.sim.groups {
            g.begin_phase(&PhaseCx {
                phase,
                tier: Tier::Ref,
                run: default_run(),
            });
        }
    }

    fn with<R>(
        &mut self,
        f: impl FnOnce(&mut Box<dyn Group>, &mut States, &mut Vec<f64>) -> R,
    ) -> R {
        let (s0, rest) = self.sim.s.split_first_mut().unwrap();
        let mut st = States {
            s0,
            hist: [&rest[0], &rest[1], &rest[2]],
        };
        f(&mut self.sim.groups[0], &mut st, &mut self.step)
    }

    /// STEP cells (bits) for the step after the committed point.
    fn eval_step(&mut self, t: f64, h: f64) -> Vec<f64> {
        let cx = step_cx(t, h);
        self.step.iter_mut().for_each(|x| *x = f64::NAN);
        self.with(|g, st, out| g.eval_step(&cx, st, out));
        self.step[1..].to_vec()
    }

    fn accept(&mut self, t: f64, h: f64, x: &[f64]) {
        let mut cx = step_cx(t, h);
        if h == 0.0 {
            cx.ag = [0.0; 7];
        }
        self.with(|g, st, _| g.accept(&cx, x, st));
    }

    /// accept + commit + max_step; then rotate (the point is final).
    fn point(&mut self, t: f64, h: f64, x: &[f64]) -> (f64, f64) {
        self.accept(t, h, x);
        let cx = step_cx(t, h);
        let (tr, ms) = self.with(|g, st, _| {
            let tr = g.trunc(&cx, x, st);
            g.commit(&cx);
            (tr, g.max_step(&cx, x, st))
        });
        self.sim.rotate();
        (tr, ms)
    }

    fn idx(&self) -> f64 {
        self.sim.s[1][S_IDX]
    }
}

/// One machine on node 1 (input) with outputs on nodes 2.. .
fn base(rules: &[(i32, u32, f64)], values: &[f64]) -> Circuit {
    let mut c = circuit(3, 0);
    let rs: Vec<(i32, u32, ExprId)> = rules
        .iter()
        .map(|&(f, t, th)| (f, t, gt(&mut c, 1, th)))
        .collect();
    let s = state(&mut c);
    machine(&mut c, None, values, &rs, &[(2, s)]);
    c
}

#[test]
fn explicit_outputs_and_op() {
    // probes m04 (initial state = first listed, the t = 0 evaluation fires), m05/m22 (OP
    // outputs 0), m08/m24 (outputs use the new state and the solution of the same point)
    let mut c = circuit(3, 0);
    let r = gt(&mut c, 1, 0.5);
    let s = state(&mut c);
    let vin = v(&mut c, 1);
    let prod = op(&mut c, Op::Mul, &[s, vin]);
    machine(
        &mut c,
        None,
        &[5.0, 7.0],
        &[(0, 1, r)],
        &[(2, s), (3, prod)],
    );
    let mut h = H::new(&c, Tier::Ref);
    h.phase(Phase::TranOp);
    // the OP: hist holds garbage, outputs are 0 anyway
    h.sim.s[1].iter_mut().for_each(|x| *x = 3.0);
    assert!(h.eval_step(0.0, 0.0).iter().all(|&x| x == 0.0));
    // the call after the OP: V(n1) = 0.7 fires s0 -> s1
    let x = [0.0, 0.7, 0.0, 0.0];
    let (_, ms) = h.point(0.0, 0.0, &x);
    assert_eq!(h.idx(), 1.0);
    assert_eq!(ms, TRES_ABS, "first step bounded after a t = 0 transition");
    h.phase(Phase::Tran);
    let i = h.eval_step(1e-9, 1e-9);
    assert_eq!(i, vec![7.0 * OUT_SCALE, 7.0 * 0.7 * OUT_SCALE]);
    // the next point: no rule from s1, outputs follow the new solution one point late
    let x = [0.0, 0.2, 7.0, 4.9];
    h.point(1e-9, 1e-9, &x);
    assert_eq!(
        h.eval_step(2e-9, 1e-9),
        vec![7.0 * OUT_SCALE, 7.0 * 0.2 * OUT_SCALE]
    );
}

#[test]
fn evaluation_order() {
    // (rules, expected state after one point with V(n1) = 0.75); rules (from, to, threshold)
    type Rules = &'static [(i32, u32, f64)];
    let cases: &[(Rules, f64)] = &[
        (&[(0, 1, 0.5), (0, 2, 0.5)], 1.0), // m06 o1: first rule of the state wins
        (&[(0, 2, 0.5), (0, 1, 0.5)], 2.0), // m06 o2
        (&[(0, 1, 0.5), (-1, 2, 0.5)], 2.0), // m06 o3: `*` rules first
        (&[(-1, 2, 0.5), (0, 1, 0.5)], 2.0), // m06 o4
        (&[(-1, 1, 0.5), (-1, 2, 0.5)], 1.0), // m12: first `*` rule wins
        (&[(-1, 2, 0.5), (-1, 1, 0.5)], 2.0), // m12
        (&[(0, 1, 0.9), (0, 2, 0.5)], 2.0), // a false rule is skipped
        (&[(1, 2, 0.5)], 0.0),              // rules of other states do not apply
    ];
    for (rules, want) in cases {
        let c = base(rules, &[0.0, 1.0, 2.0]);
        let mut h = H::new(&c, Tier::Ref);
        h.phase(Phase::TranOp);
        h.point(0.0, 0.0, &[0.0, 0.0, 0.0, 0.0]);
        h.phase(Phase::Tran);
        h.point(1e-6, 1e-6, &[0.0, 0.75, 0.0, 0.0]);
        assert_eq!(h.idx(), *want, "{rules:?}");
    }
}

#[test]
fn self_transition_blocks() {
    // m11: `* s1` true in s1 keeps s1 although `s1 s2` is true; m29: an explicit `s1 s1` too
    for rules in [
        &[(-1, 1, 0.5), (1, 2, 0.7)][..],
        &[(0, 1, 0.5), (1, 1, 0.6), (1, 2, 0.7)][..],
    ] {
        let c = base(rules, &[0.0, 1.0, 2.0]);
        let mut h = H::new(&c, Tier::Ref);
        h.phase(Phase::TranOp);
        h.point(0.0, 0.0, &[0.0; 4]);
        h.phase(Phase::Tran);
        let mut t = 0.0;
        for vin in [0.55, 0.8, 0.9, 0.95] {
            t += 1e-6;
            let (tr, ms) = h.point(t, 1e-12, &[0.0, vin, 0.0, 0.0]);
            assert_eq!(h.idx(), 1.0, "{rules:?} at {vin}");
            if vin > 0.6 {
                // no state change: no step control
                assert_eq!((tr, ms), (f64::INFINITY, f64::INFINITY));
            }
        }
    }
}

#[test]
fn one_transition_per_point() {
    // m07: a chain with one condition advances one state per accepted point
    let c = base(
        &[(0, 1, 0.5), (1, 2, 0.5), (2, 3, 0.5)],
        &[0.0, 1.0, 2.0, 3.0],
    );
    let mut h = H::new(&c, Tier::Ref);
    h.phase(Phase::TranOp);
    h.point(0.0, 0.0, &[0.0; 4]);
    h.phase(Phase::Tran);
    for (k, want) in [1.0, 2.0, 3.0, 3.0].iter().enumerate() {
        h.point(1e-6 * (k + 1) as f64, 1e-12, &[0.0, 1.0, 0.0, 0.0]);
        assert_eq!(h.idx(), *want);
    }
}

#[test]
fn rejected_steps_never_commit() {
    let c = base(&[(0, 1, 0.5)], &[0.0, 1.0]);
    let mut h = H::new(&c, Tier::Ref);
    h.phase(Phase::TranOp);
    h.point(0.0, 0.0, &[0.0; 4]);
    h.phase(Phase::Tran);
    h.point(1e-6, 1e-6, &[0.0, 0.1, 0.0, 0.0]);
    let committed = h.sim.s[1].clone();
    // a converged attempt that fires the rule, then is rejected (s0 discarded, no rotation)
    h.accept(2e-6, 1e-6, &[0.0, 0.9, 0.0, 0.0]);
    assert_eq!(h.sim.s[0][S_IDX], 1.0);
    assert_eq!(h.sim.s[1], committed, "the attempt wrote only s0");
    // the retry with a smaller step sees the committed state again
    let (tr, ms) = h.point(1.5e-6, 0.5e-6, &[0.0, 0.3, 0.0, 0.0]);
    assert_eq!(h.idx(), 0.0);
    assert_eq!((tr, ms), (f64::INFINITY, f64::INFINITY));
    assert_eq!(h.eval_step(2e-6, 1e-6), vec![0.0]);
}

#[test]
fn step_control() {
    // m01/m20: a transition with h > tres rejects with h/8, tres = 1e-12 + 1e-9 t; the next
    // step after it is bounded by tres. m13a/b/c: tripdt replaces the default when larger.
    for (tripdt, t, h_big, tres) in [
        (None, 1e-3, 1e-9, 1e-12 + 1e-9 * 1e-3),
        (None, 0.5, 1e-9, 1e-12 + 1e-9 * 0.5),
        (Some(1e-6), 1e-3, 2e-6, 1e-6),
        (Some(1e-13), 1e-3, 1e-9, 1e-12 + 1e-9 * 1e-3), // m13d: below the default
    ] {
        let mut c = circuit(3, 0);
        let r = gt(&mut c, 1, 0.5);
        let back = {
            let a = v(&mut c, 1);
            let b = k(&mut c, 0.3);
            op(&mut c, Op::Lt, &[a, b])
        };
        let s = state(&mut c);
        machine(
            &mut c,
            tripdt,
            &[0.0, 1.0],
            &[(0, 1, r), (1, 0, back)],
            &[(2, s)],
        );
        let mut h = H::new(&c, Tier::Ref);
        h.phase(Phase::TranOp);
        h.point(0.0, 0.0, &[0.0, 0.4, 0.0, 0.0]);
        h.phase(Phase::Tran);
        // candidate with a transition and a large step: rejected with h/8
        h.accept(t, h_big, &[0.0, 0.6, 0.0, 0.0]);
        let cx = step_cx(t, h_big);
        let tr = h.with(|g, st, _| g.trunc(&cx, &[0.0, 0.6, 0.0, 0.0], st));
        assert_eq!(tr, h_big / CUT, "{tripdt:?} {t}");
        // the same transition with h <= tres is accepted; the next step is bounded by tres
        let (tr, ms) = h.point(t, tres, &[0.0, 0.6, 0.0, 0.0]);
        assert_eq!(tr, f64::INFINITY);
        assert_eq!(ms, tres);
        // no transition: no bounds
        let (tr, ms) = h.point(t + tres, tres, &[0.0, 0.6, 0.0, 0.0]);
        assert_eq!((tr, ms), (f64::INFINITY, f64::INFINITY));
    }
}

#[test]
fn chatter_guard() {
    // a machine toggling at every point (LTspice crawls forever: m07 draft): after a window of
    // 64 points with more than 32 transitions the step bounds are suspended for a window
    let mut c = circuit(3, 0);
    let a = gt(&mut c, 1, 0.5);
    let b = gt(&mut c, 1, 0.5);
    let s = state(&mut c);
    machine(
        &mut c,
        None,
        &[0.0, 1.0],
        &[(0, 1, a), (1, 0, b)],
        &[(2, s)],
    );
    let mut h = H::new(&c, Tier::Ref);
    h.phase(Phase::TranOp);
    h.point(0.0, 0.0, &[0.0; 4]);
    h.phase(Phase::Tran);
    let x = [0.0, 1.0, 0.0, 0.0];
    let mut t = 0.0;
    for n in 1..=3 * CHATTER_WINDOW {
        t += 1e-12;
        let (tr, ms) = h.point(t, 1e-6, &x);
        let window = (n - 1) / CHATTER_WINDOW; // the window this point belongs to
        if window == 0 && n < CHATTER_WINDOW {
            assert_eq!(tr, 1e-6 / CUT, "point {n}");
            assert!(ms < 1e-9);
        } else if n > CHATTER_WINDOW {
            assert_eq!((tr, ms), (f64::INFINITY, f64::INFINITY), "point {n}");
        }
    }
    let mut d = Vec::new();
    h.sim.groups[0].diagnostics(&mut |x| d.push((x.key, x.count)));
    assert_eq!(d, vec![("lt:machine:chatter", 3)]);
}

#[test]
fn evaluation_error_is_g1() {
    // `.output (n2) 1/V(n1)` with a non-finite input (a run-time 1/0 saturates to 1e200, so the
    // flag path is driven with NaN): NaN current (G1 at S3) and trunc NaN (G1 at the LTE)
    let mut c = circuit(3, 0);
    let one = k(&mut c, 1.0);
    let vin = v(&mut c, 1);
    let e = op(&mut c, Op::Div, &[one, vin]);
    machine(&mut c, None, &[0.0], &[], &[(2, e)]);
    let mut h = H::new(&c, Tier::Ref);
    h.phase(Phase::TranOp);
    h.point(0.0, 0.0, &[0.0, 2.0, 0.0, 0.0]);
    h.phase(Phase::Tran);
    assert_eq!(h.eval_step(1e-6, 1e-6), vec![0.5 * OUT_SCALE]);
    let (tr, _) = h.point(1e-6, 1e-6, &[0.0, f64::NAN, 0.0, 0.0]);
    assert!(tr.is_nan());
    assert!(h.eval_step(2e-6, 1e-6)[0].is_nan());
}

#[test]
fn t0_equals_t1() {
    // one scalar code path (declared shared): every tier gives the same bits
    let mut c = circuit(4, 1);
    let r1 = gt(&mut c, 1, 0.5);
    let r2 = gt(&mut c, 3, 0.2);
    let r3 = {
        let a = v(&mut c, 1);
        let b = k(&mut c, 0.3);
        op(&mut c, Op::Lt, &[a, b])
    };
    let s = state(&mut c);
    let br = push(&mut c, ExprNode::Leaf(Leaf::Branch(5)));
    let vin = v(&mut c, 1);
    let tm = push(&mut c, ExprNode::Leaf(Leaf::Time));
    let o2 = op(&mut c, Op::If, &[r2, vin, br]);
    let o3 = op(&mut c, Op::Mul, &[s, tm]);
    machine(
        &mut c,
        None,
        &[0.0, 1.5, -2.0],
        &[(0, 1, r1), (1, 2, r2), (-1, 0, r3)],
        &[(2, s), (4, o2), (3, o3)],
    );
    let mut h0 = H::new(&c, Tier::Ref);
    let mut h1 = H::new(&c, Tier::Fast);
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    for h in [&mut h0, &mut h1] {
        h.phase(Phase::TranOp);
    }
    let mut t = 0.0;
    for n in 0..400 {
        let x: Vec<f64> = (0..6).map(|_| rng.next() * 1.2 - 0.1).collect();
        let dt = if n == 0 {
            0.0
        } else {
            1e-9 * (1.0 + rng.next())
        };
        t += dt;
        let a = h0.point(t, dt, &x);
        let b = h1.point(t, dt, &x);
        assert_eq!(
            (a.0.to_bits(), a.1.to_bits()),
            (b.0.to_bits(), b.1.to_bits())
        );
        if n == 0 {
            for h in [&mut h0, &mut h1] {
                h.phase(Phase::Tran);
            }
        }
        let i0: Vec<u64> = h0.eval_step(t, dt).iter().map(|v| v.to_bits()).collect();
        let i1: Vec<u64> = h1.eval_step(t, dt).iter().map(|v| v.to_bits()).collect();
        assert_eq!(i0, i1);
        let s0: Vec<u64> = h0.sim.s[1].iter().map(|v| v.to_bits()).collect();
        let s1: Vec<u64> = h1.sim.s[1].iter().map(|v| v.to_bits()).collect();
        assert_eq!(s0, s1);
    }
}

#[test]
fn prog_t1_equals_t0_interpreter() {
    // the machine runs its expressions on the T1 VM: values and flags must be the T0 bits,
    // including raised flags (non-finite inputs), division by ~0, sqrt/pow of negatives, exp
    // overflow, `state`, `time`, branch currents and constants
    let mut c = circuit(4, 1);
    let r1 = gt(&mut c, 1, 0.5);
    let a = v(&mut c, 1);
    let b = v(&mut c, 3);
    let half = k(&mut c, 0.5);
    let d = op(&mut c, Op::Sub, &[b, half]);
    let q = op(&mut c, Op::Div, &[a, d]);
    let sq = op(&mut c, Op::Sqrt, &[d]);
    let big = k(&mut c, 800.0);
    let e0 = op(&mut c, Op::Mul, &[a, big]);
    let ex = op(&mut c, Op::Exp, &[e0]);
    let pw = op(&mut c, Op::Pow, &[d, half]);
    let s = state(&mut c);
    let br = push(&mut c, ExprNode::Leaf(Leaf::Branch(5)));
    let tm = push(&mut c, ExprNode::Leaf(Leaf::Time));
    let sel = op(&mut c, Op::If, &[r1, q, br]);
    let st = op(&mut c, Op::Mul, &[s, tm]);
    let roots = [r1, q, sq, ex, pw, sel, st];
    let mut p = Prog::new(&c, 0, &roots, 3).expect("prog");
    let canon = Canon::new(&c.exprs, &roots).expect("canon");
    let mut t0 = fs_expr::T0::new(&canon);
    let (mut o0, mut o1) = (EvalOut::default(), EvalOut::default());
    let mut rng = Rng(0x2545_f491_4f6c_dd1d);
    let mut flagged = 0;
    for n in 0..2000 {
        let mut x: Vec<f64> = (0..6).map(|_| rng.next() * 2.0 - 0.5).collect();
        // non-finite inputs raise the flags (fs-expr clamps the finite overflow cases)
        if n % 7 == 3 {
            x[1] = f64::INFINITY;
        }
        if n % 11 == 5 {
            x[3] = f64::NAN;
        }
        let (sv, t, temp) = ((n % 3) as f64, 1e-6 * rng.next(), 27.0);
        p.eval(&x, sv, t, temp, &mut o1);
        let vars: Vec<f64> = (p.vars.iter())
            .map(|s| match s {
                Src::U(u) => x[*u as usize],
                Src::State => sv,
            })
            .collect();
        let pars: Vec<f64> = (p.pars.iter())
            .map(|q| match q {
                Par::Time => t,
                Par::Temp => temp,
                Par::Zero => 0.0,
            })
            .collect();
        t0.eval(&canon, &vars, &pars, &mut o0);
        let bits = |o: &EvalOut| -> Vec<(u64, bool)> {
            (o.values.iter().zip(&o.flags))
                .map(|(v, f)| (v.to_bits(), *f))
                .collect()
        };
        assert_eq!(bits(&o0), bits(&o1), "point {n}");
        flagged += o0.flags.iter().filter(|f| **f).count();
    }
    assert!(flagged > 0, "no raised flag exercised");
}

#[test]
fn plan_and_declines() {
    let c = base(&[(0, 1, 0.5)], &[0.0, 1.0]);
    let h = H::new(&c, Tier::Ref);
    // two STEP RHS cells per output (ground -> discard), NSLOT + outputs states, no decisions
    assert_eq!(h.sim.plan.n_cells(Class::Step), 2);
    assert_eq!(h.sim.plan.n_states, NSLOT + 1);
    assert_eq!(h.sim.plan.n_decisions, 0);
    // `state` without states, an unknown parameter
    let mut c = circuit(3, 0);
    let s = state(&mut c);
    machine(&mut c, None, &[], &[], &[(2, s)]);
    let e = crate::testkit::plan_all(c, default_run()).err().unwrap();
    assert_eq!(e.key, "lt:machine:state:none");
    let mut c = base(&[(0, 1, 0.5)], &[0.0, 1.0]);
    c.instances[0].params.push(Param {
        key: "foo".into(),
        value: Value::Num(1.0),
    });
    let e = crate::testkit::plan_all(c, default_run()).err().unwrap();
    assert_eq!(e.key, "lt:machine:foo");
}

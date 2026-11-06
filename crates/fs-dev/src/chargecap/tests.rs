use fs_ir::{Circuit, InstKind, Op};

use super::testutil::*;
use crate::api::{Init, Phase, Tier};

/// Q= capacitors of several shapes (two sharing one), a ternary with a decision, a charge
/// depending on another node voltage and on time, a ground-first terminal and m=2.
fn qcircuit() -> Circuit {
    let mut c = circuit(4, &[]);
    let p = &mut c.exprs;
    let mut b = B(p);
    let e0 = b.poly(1e-9, 0.2e-9);
    let e1 = b.poly(2e-9, -0.1e-9);
    let e2 = b.tanh(1e-9, 1.0);
    let e3 = b.table(&[-2.0, -3e-9, 0.0, 0.0, 1.0, 1e-9, 3.0, 5e-9]);
    // if(x > 1, 2n*x, 1n*x + 1n) * (1 + V(1)) + 1n*time*1e5
    let (x1, x2, x3) = (b.x(), b.x(), b.x());
    let one = b.k(1.0);
    let cnd = b.op(Op::Gt, &[x1, one]);
    let k2 = b.k(2e-9);
    let a1 = b.op(Op::Mul, &[k2, x2]);
    let k1 = b.k(1e-9);
    let m1 = b.op(Op::Mul, &[k1, x3]);
    let k1b = b.k(1e-9);
    let a2 = b.op(Op::Add, &[m1, k1b]);
    let ite = b.op(Op::If, &[cnd, a1, a2]);
    let v1 = b.v(1);
    let one2 = b.k(1.0);
    let s = b.op(Op::Add, &[one2, v1]);
    let pr = b.op(Op::Mul, &[ite, s]);
    let tm = b.time();
    let k1c = b.k(1e-9);
    let k5 = b.k(1e5);
    let tt = b.op(Op::Mul, &[k1c, tm]);
    let tt = b.op(Op::Mul, &[tt, k5]);
    let e4 = b.op(Op::Add, &[pr, tt]);
    let e5 = b.poly(1e-9, 0.0);
    let mut c5 = inst("c5", InstKind::ChargeCap, &[0, 2], "q", e5);
    c5.m = 2.0;
    c.instances = vec![
        inst("c0", InstKind::ChargeCap, &[1, 0], "q", e0),
        inst("c1", InstKind::ChargeCap, &[2, 1], "q", e1),
        inst("c2", InstKind::ChargeCap, &[3, 0], "q", e2),
        inst("c3", InstKind::ChargeCap, &[2, 3], "q", e3),
        inst("c4", InstKind::ChargeCap, &[4, 0], "q", e4),
        c5,
    ];
    c.validate().unwrap();
    c
}

fn bits(v: &[f64]) -> Vec<u64> {
    v.iter().map(|x| x.to_bits()).collect()
}

/// T0 and T1 (with exact skipping) produce identical stamps, decisions and states over the
/// transient OP, the initial accept and transient steps in all Newton modes.
#[test]
fn t0_equals_t1_chargecap() {
    let c = qcircuit();
    let mut a = Sim::new(&c, Tier::Ref);
    let mut b = Sim::new(&c, Tier::Fast);
    assert_eq!(a.plan.cells, b.plan.cells);
    assert_eq!(a.plan.charges.len(), 6);
    assert!(a.plan.n_decisions >= 1);
    let n = a.plan.n_unknowns();
    let mut r = Rng(0x9e37_79b9_7f4a_7c15);
    let mut x = vec![0.0; n];
    // transient OP
    for sim in [&mut a, &mut b] {
        sim.phase(Phase::TranOp, false);
    }
    let s0 = step_cx(0.0, 1e-9, 1);
    for it in 0..4u32 {
        for v in x.iter_mut().skip(1) {
            *v = (r.next() - 0.4) * 5.0;
        }
        let init = if it == 0 { Init::Jct } else { Init::Float };
        let cx = icx(&s0, Phase::TranOp, init, it + 1);
        let (oa, ob) = (a.iter(&cx, &x).unwrap(), b.iter(&cx, &x).unwrap());
        assert!(
            oa.0[1..].iter().all(|&v| v == 0.0),
            "open circuit in the OP"
        );
        assert_eq!(
            (bits(&oa.0), &oa.1, bits(&oa.2)),
            (bits(&ob.0), &ob.1, bits(&ob.2))
        );
    }
    let ic = init_cx();
    a.accept(&ic, &x);
    b.accept(&ic, &x);
    assert_eq!(bits(&a.s[0]), bits(&b.s[0]));
    for sim in [&mut a, &mut b] {
        sim.phase(Phase::Tran, false);
        sim.rotate();
    }
    let mut t = 0.0;
    let mut skips = 0;
    for stepno in 0..60 {
        let h = 1e-8 * (1.0 + r.next());
        t += h;
        let scx = step_cx(t, h, if stepno < 2 { 1 } else { 2 });
        for iter in 0..8u32 {
            let init = match iter {
                0 => Init::Pred,
                _ => Init::Float,
            };
            if iter < 3 || r.next() < 0.4 {
                for v in x.iter_mut().skip(1) {
                    *v = (r.next() - 0.4) * 5.0;
                }
            } else {
                skips += 1;
            }
            let cx = icx(&scx, Phase::Tran, init, iter + 1);
            let oa = a.iter(&cx, &x).unwrap();
            let ob = b.iter(&cx, &x).unwrap();
            assert_eq!(
                (bits(&oa.0), &oa.1, bits(&oa.2), &oa.3),
                (bits(&ob.0), &ob.1, bits(&ob.2), &ob.3),
                "step {stepno} iter {iter}"
            );
            assert_eq!(bits(&a.s[0]), bits(&b.s[0]));
        }
        a.rotate();
        b.rotate();
    }
    assert!(skips > 40);
}

/// The ITER stamps are the exact linearization: the device current from the states at a
/// perturbed iterate matches `ieq + sum g_c x_c` to first order, column by column.
#[test]
fn jacobian_matches_finite_difference() {
    let c = qcircuit();
    let mut s = Sim::new(&c, Tier::Ref);
    let n = s.plan.n_unknowns();
    let x0: Vec<f64> = (0..n).map(|k| [0.0, 0.7, -0.4, 1.3, 1.6][k]).collect();
    let ic = init_cx();
    s.accept(&ic, &[0.0; 5]);
    s.rotate();
    let scx = step_cx(1e-7, 1e-8, 1);
    let cx = icx(&scx, Phase::Tran, Init::Float, 2);
    let konst = s.consts();
    let (out, ..) = s.iter(&cx, &x0).unwrap();
    let (amat, rhs) = s.assemble(&konst, &out);
    // currents into each node from all caps at x0 (from the states): KCL residual
    // f(x) = rhs - A x must vanish at the linearization point, and the change of the true
    // device currents for a small dx must equal -A dx.
    let kcl = |s: &mut Sim, x: &[f64]| -> Vec<f64> {
        s.iter(&cx, x).unwrap();
        // current of every cap from its states
        let mut f = vec![0.0; n];
        for (k, inst) in c.instances.iter().enumerate() {
            let (_, _, iq) = *s.plan.charges.iter().find(|q| q.0 == k as u32).unwrap();
            let i = s.s[0][iq as usize];
            f[inst.terminals[0] as usize] -= i;
            f[inst.terminals[1] as usize] += i;
        }
        f
    };
    let f0 = kcl(&mut s, &x0);
    for row in 1..n {
        let mut ax = 0.0;
        for col in 1..n {
            ax += amat[row][col] * x0[col];
        }
        // linear model: A x - rhs = -(currents into row) at the linearization point
        assert!(
            (rhs[row] - ax - f0[row]).abs() <= 1e-9 * (f0[row].abs() + 1e-6),
            "row {row}: {} vs {}",
            rhs[row] - ax,
            f0[row]
        );
    }
    for col in 1..n {
        let dx = 1e-6;
        let mut x1 = x0.clone();
        x1[col] += dx;
        let f1 = kcl(&mut s, &x1);
        for row in 1..n {
            let fd = (f1[row] - f0[row]) / dx;
            let jac = -amat[row][col];
            assert!(
                (fd - jac).abs() <= 1e-4 * (jac.abs() + 1e-3),
                "d f[{row}]/d x[{col}]: fd {fd:e} vs stamp {jac:e}"
            );
        }
    }
}

/// After the transient OP: q = m*f(x) at the OP point, current 0; `.op`: open circuit.
#[test]
fn initial_charge_and_op() {
    let c = qcircuit();
    let mut s = Sim::new(&c, Tier::Fast);
    s.phase(Phase::DcOp, false);
    let x = [0.0, 0.5, 1.5, -0.25, 2.0];
    let scx = step_cx(0.0, 1e-9, 1);
    let (out, ..) = s.iter(&icx(&scx, Phase::DcOp, Init::Jct, 1), &x).unwrap();
    assert!(out[1..].iter().all(|&v| v == 0.0));
    s.accept(&init_cx(), &x);
    let ch = |k: usize| *s.plan.charges.iter().find(|q| q.0 == k as u32).unwrap();
    let q = |k: usize| s.s[0][ch(k).1 as usize];
    let i = |k: usize| s.s[0][ch(k).2 as usize];
    let v0 = x[1];
    assert_eq!(q(0), 1e-9 * v0 + 0.2e-9 * fs_libm::pow(v0, 2.0));
    assert_eq!(q(2), 1e-9 * fs_libm::tanh(-0.25));
    // c3: table at x = V(2) - V(3) = 1.75: segment (1, 1n)-(3, 5n)
    assert!((q(3) - (1e-9 + 0.75 * 2e-9)).abs() < 1e-24);
    // c5 (m = 2) between ground and node 2: x = -1.5
    assert_eq!(q(5), 2.0 * (1e-9 * -1.5 + 0.0 * fs_libm::pow(-1.5, 2.0)));
    for k in 0..6 {
        assert_eq!(i(k), 0.0);
    }
}

/// A non-finite charge is an evaluation error (G1), at the initial point and in a step.
#[test]
fn non_finite_charge_is_eval_error() {
    let mut c = circuit(1, &[]);
    let mut b = B(&mut c.exprs);
    // if(x > 1, 1e300*x, 1n*x): the conductance ag0*1e300 overflows for x > 1 (values
    // saturate at 1e200 under the run-time rules, so the stamp is where it becomes non-finite)
    let (x1, x2, x3) = (b.x(), b.x(), b.x());
    let one = b.k(1.0);
    let cnd = b.op(Op::Gt, &[x1, one]);
    let (kb, ks) = (b.k(1e300), b.k(1e-9));
    let big = b.op(Op::Mul, &[kb, x2]);
    let small = b.op(Op::Mul, &[ks, x3]);
    let e = b.op(Op::If, &[cnd, big, small]);
    c.instances = vec![inst("c0", InstKind::ChargeCap, &[1, 0], "q", e)];
    for tier in [Tier::Ref, Tier::Fast] {
        let mut s = Sim::new(&c, tier);
        s.accept(&init_cx(), &[0.0, 0.0]);
        s.rotate();
        let scx = step_cx(1e-9, 1e-9, 1);
        let cx = icx(&scx, Phase::Tran, Init::Float, 2);
        assert!(s.iter(&cx, &[0.0, 0.5]).is_ok());
        assert!(s.iter(&cx, &[0.0, 2.0]).is_err());
        // a NaN charge at the initial point (e.g. a NaN OP solution) fails the first step
        let mut s = Sim::new(&c, tier);
        s.accept(&init_cx(), &[0.0, f64::NAN]);
        assert!(s.iter(&cx, &[0.0, 0.5]).is_err(), "initial charge error");
    }
}

/// Decline set: unknown parameters (LTspice: `tc1` is an error, probe cq_tc), temp=, m <= 0.
#[test]
fn decline_set() {
    let mut c = circuit(1, &[]);
    let e = B(&mut c.exprs).poly(1e-9, 0.0);
    let mut i0 = inst("c0", InstKind::ChargeCap, &[1, 0], "q", e);
    i0.params.push(num("tc1", 0.1));
    c.instances = vec![i0];
    let err = crate::testkit::plan_all(c.clone(), crate::testkit::default_run())
        .err()
        .unwrap();
    assert_eq!(err.key, "lt:elem:C:q:tc1");
    c.instances[0].params.pop();
    c.instances[0].params.push(num("ic", 2.0));
    assert!(crate::testkit::plan_all(c.clone(), crate::testkit::default_run()).is_ok());
    c.instances[0].temp = Some(50.0);
    let err = crate::testkit::plan_all(c.clone(), crate::testkit::default_run())
        .err()
        .unwrap();
    assert_eq!(err.key, "lt:elem:C:q:temp");
    c.instances[0].temp = None;
    c.instances[0].m = 0.0;
    let err = crate::testkit::plan_all(c, crate::testkit::default_run())
        .err()
        .unwrap();
    assert_eq!(err.key, "lt:elem:C:q:m");
}

/// FSSPEC-2 consistency: true at the linearization point, false far away.
#[test]
fn consistency_hook() {
    let c = qcircuit();
    let mut s = Sim::new(&c, Tier::Fast);
    s.accept(&init_cx(), &[0.0; 5]);
    s.rotate();
    let scx = step_cx(1e-7, 1e-8, 1);
    let cx = icx(&scx, Phase::Tran, Init::Float, 2);
    let x = [0.0, 0.7, -0.4, 1.3, 1.6];
    s.iter(&cx, &x).unwrap();
    assert_eq!(s.consistency(&cx, &x), vec![Some(true); s.groups.len()]);
    let y = [0.0, 2.7, -3.4, 0.3, -1.6];
    assert!(s.consistency(&cx, &y).contains(&Some(false)));
}

/// Probe cq_op: in the operating point a Q= capacitor is an open circuit (LTspice V(b) = 0.5,
/// I(C1) = 0 for a 1k/1k divider).
#[test]
fn ltspice_cq_op_open_circuit() {
    let Some(fx) = fixture("cq_op") else {
        return;
    };
    assert_eq!(col(&fx, "v(b)", 0), 0.5);
    assert_eq!(col(&fx, "i(c1)", 0), 0.0);
}

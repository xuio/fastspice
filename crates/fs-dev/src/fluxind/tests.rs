use fs_ir::{Circuit, InstKind, Op};

use crate::api::{Init, Phase, Tier};
use crate::chargecap::testutil::*;
use crate::testkit::{default_run, plan_all};

/// Unknowns: ground, n1..n3, branches 4..7 (l0..l3).
fn fcircuit() -> Circuit {
    let mut c = circuit(3, &["l0", "l1", "l2", "l3"]);
    let mut b = B(&mut c.exprs);
    let e0 = b.tanh(1e-6, 2.0);
    let e1 = b.tanh(2e-6, 1.0);
    // if(x > 0.5, 1u*x*V(3), 0.5u*x + 0.25u) + 1n*time
    let (x1, x2, x3) = (b.x(), b.x(), b.x());
    let half = b.k(0.5);
    let cnd = b.op(Op::Gt, &[x1, half]);
    let k = b.k(1e-6);
    let v3 = b.v(3);
    let a1 = b.op(Op::Mul, &[k, x2]);
    let a1 = b.op(Op::Mul, &[a1, v3]);
    let k2 = b.k(0.5e-6);
    let m2 = b.op(Op::Mul, &[k2, x3]);
    let k3 = b.k(0.25e-6);
    let a2 = b.op(Op::Add, &[m2, k3]);
    let ite = b.op(Op::If, &[cnd, a1, a2]);
    let tm = b.time();
    let kt = b.k(1e-9);
    let tt = b.op(Op::Mul, &[kt, tm]);
    let e2 = b.op(Op::Add, &[ite, tt]);
    let e3 = b.table(&[-3.0, -2e-6, 0.0, 0.0, 1.0, 1e-6, 4.0, 1.5e-6]);
    let mut l0 = inst("l0", InstKind::FluxInductor, &[1, 0], "flux", e0);
    l0.branch = Some(4);
    let mut l1 = inst("l1", InstKind::FluxInductor, &[2, 1], "flux", e1);
    l1.branch = Some(5);
    l1.params.push(num("rser", 0.2));
    l1.m = 2.0;
    let mut l2 = inst("l2", InstKind::FluxInductor, &[3, 0], "flux", e2);
    l2.branch = Some(6);
    l2.params.push(num("ic", 0.3));
    let mut l3 = inst("l3", InstKind::FluxInductor, &[2, 3], "flux", e3);
    l3.branch = Some(7);
    c.instances = vec![l0, l1, l2, l3];
    c.validate().unwrap();
    c
}

fn bits(v: &[f64]) -> Vec<u64> {
    v.iter().map(|x| x.to_bits()).collect()
}

#[test]
fn t0_equals_t1_fluxind() {
    let c = fcircuit();
    let mut a = Sim::new(&c, Tier::Ref);
    let mut b = Sim::new(&c, Tier::Fast);
    assert_eq!(a.plan.cells, b.plan.cells);
    assert_eq!(a.plan.charges.len(), 4);
    let n = a.plan.n_unknowns();
    let mut r = Rng(0x0123_4567_89ab_cdef);
    let mut x = vec![0.0; n];
    for sim in [&mut a, &mut b] {
        sim.phase(Phase::TranOp, false);
    }
    assert_eq!(bits(&a.consts()), bits(&b.consts()));
    let s0 = step_cx(0.0, 1e-9, 1);
    for it in 0..3u32 {
        for v in x.iter_mut().skip(1) {
            *v = (r.next() - 0.4) * 4.0;
        }
        let cx = icx(&s0, Phase::TranOp, Init::Float, it + 1);
        let (oa, ob) = (a.iter(&cx, &x).unwrap(), b.iter(&cx, &x).unwrap());
        assert!(oa.0[1..].iter().all(|&v| v == 0.0));
        assert_eq!((bits(&oa.0), &oa.1), (bits(&ob.0), &ob.1));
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
            let init = if iter == 0 { Init::Pred } else { Init::Float };
            if iter < 3 || r.next() < 0.4 {
                for v in x.iter_mut().skip(1) {
                    *v = (r.next() - 0.4) * 4.0;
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

/// Branch rows: `A x - rhs` = `v(a) - v(c) - (Rser/m) i - v_L` at the linearization point, and
/// its finite-difference derivatives equal the stamps.
#[test]
fn jacobian_matches_finite_difference() {
    let c = fcircuit();
    let mut s = Sim::new(&c, Tier::Ref);
    let n = s.plan.n_unknowns();
    s.accept(&init_cx(), &vec![0.0; n]);
    s.rotate();
    let scx = step_cx(1e-7, 1e-8, 2);
    let cx = icx(&scx, Phase::Tran, Init::Float, 2);
    let konst = s.consts();
    let x0 = [0.0, 0.3, -0.7, 0.9, 0.8, -1.1, 0.6, 2.2];
    let (out, ..) = s.iter(&cx, &x0).unwrap();
    let (amat, rhs) = s.assemble(&konst, &out);
    let resid = |s: &mut Sim, x: &[f64]| -> Vec<f64> {
        s.iter(&cx, x).unwrap();
        c.instances
            .iter()
            .enumerate()
            .map(|(k, inst)| {
                let (_, _, vs) = *s.plan.charges.iter().find(|q| q.0 == k as u32).unwrap();
                let br = inst.branch.unwrap() as usize;
                let rser = crate::params::num(&inst.params, "rser").unwrap_or(0.0) / inst.m;
                x[inst.terminals[0] as usize]
                    - x[inst.terminals[1] as usize]
                    - rser * x[br]
                    - s.s[0][vs as usize]
            })
            .collect()
    };
    let r0 = resid(&mut s, &x0);
    for (k, inst) in c.instances.iter().enumerate() {
        let br = inst.branch.unwrap() as usize;
        let ax: f64 = (1..n).map(|j| amat[br][j] * x0[j]).sum();
        assert!(
            (ax - rhs[br] - r0[k]).abs() <= 1e-9 * (r0[k].abs() + 1e-6),
            "{}: {} vs {}",
            inst.name,
            ax - rhs[br],
            r0[k]
        );
    }
    for col in 1..n {
        let dx = 1e-7;
        let mut x1 = x0;
        x1[col] += dx;
        let r1 = resid(&mut s, &x1);
        for (k, inst) in c.instances.iter().enumerate() {
            let br = inst.branch.unwrap() as usize;
            let fd = (r1[k] - r0[k]) / dx;
            let jac = amat[br][col];
            assert!(
                (fd - jac).abs() <= 1e-4 * (jac.abs() + 1e-2),
                "{} d/dx[{col}]: fd {fd:e} vs stamp {jac:e}",
                inst.name
            );
        }
    }
}

/// One Flux= inductor `L b 0 ...` with the given params, fed from `vsrc` through `r`: the
/// branch current from the CONST stamps of `phase` (the ITER cells are 0 in the OP phases).
fn op_current(params: &[(&str, f64)], m: f64, phase: Phase, uic: bool, vsrc: f64, r: f64) -> f64 {
    let mut c = circuit(1, &["l1"]);
    let e = B(&mut c.exprs).tanh(1e-6, 2.0);
    let mut l = inst("l1", InstKind::FluxInductor, &[1, 0], "flux", e);
    l.branch = Some(2);
    l.m = m;
    for (k, v) in params {
        l.params.push(num(k, *v));
    }
    c.instances = vec![l];
    let mut s = Sim::new(&c, Tier::Ref);
    s.phase(phase, uic);
    let konst = s.consts();
    let (a, rhs) = s.assemble(&konst, &vec![0.0; s.plan.n_cells(crate::api::Class::Iter)]);
    // KCL at node 1: (v - vsrc)/r + i = 0 ; branch row: a[2][1] v + a[2][2] i = rhs[2]
    let mut a2 = a.clone();
    let mut r2 = rhs.clone();
    a2[1][1] += 1.0 / r;
    r2[1] += vsrc / r;
    solve(&a2, &r2)[2]
}

/// Probes lf_op / lf_mr (`.op`): no default Rser; Rser/m with m.
#[test]
fn ltspice_lf_op_rser() {
    let (Some(op), Some(mr)) = (fixture("lf_op"), fixture("lf_mr")) else {
        return;
    };
    let cases = [
        (
            op_current(&[], 1.0, Phase::DcOp, false, 1.0, 1.0),
            col(&op, "i(l1)", 0),
        ),
        (
            op_current(&[("rser", 0.0)], 1.0, Phase::DcOp, false, 1.0, 1.0),
            col(&op, "i(l2)", 0),
        ),
        (
            op_current(&[("rser", 0.5)], 1.0, Phase::DcOp, false, 1.0, 1.0),
            col(&op, "i(l3)", 0),
        ),
        (
            op_current(&[("rser", 0.5)], 2.0, Phase::DcOp, false, 1.0, 1.0),
            col(&mr, "i(l1)", 0),
        ),
    ];
    for (k, (ours, lt)) in cases.iter().enumerate() {
        assert!(
            (ours - lt).abs() <= 1e-14,
            "case {k}: {ours} vs LTspice {lt}"
        );
    }
}

/// Probe lf_ic2: the transient-OP hold of `ic=` (1e5 Ohm branch term), four cases.
#[test]
fn ltspice_lf_ic2_hold() {
    let Some(fx) = fixture("lf_ic2") else {
        return;
    };
    let cases = [
        (
            op_current(&[("ic", 1.0)], 1.0, Phase::TranOp, false, 0.0, 10.0),
            "i(l1)",
        ),
        (
            op_current(&[("ic", 1.0)], 1.0, Phase::TranOp, false, 0.0, 1.0),
            "i(l2)",
        ),
        (
            op_current(&[("ic", 2.0)], 1.0, Phase::TranOp, false, 0.0, 1.0),
            "i(l3)",
        ),
        (
            op_current(
                &[("ic", 0.5), ("rser", 0.1)],
                1.0,
                Phase::TranOp,
                false,
                1.0,
                1.0,
            ),
            "i(l4)",
        ),
    ];
    for (ours, name) in cases {
        let lt = col(&fx, name, 0);
        assert!(
            (ours - lt).abs() <= 1e-13 * lt.abs(),
            "{name}: {ours} vs LTspice {lt}"
        );
    }
    // no hold with uic (probe lf_icu: ic= ignored) and none outside the transient OP
    assert_eq!(
        op_current(&[("ic", 1.0)], 1.0, Phase::TranOp, true, 1.0, 1.0),
        1.0
    );
    assert_eq!(
        op_current(&[("ic", 1.0)], 1.0, Phase::DcOp, false, 1.0, 1.0),
        1.0
    );
}

/// K between a Flux= inductor and anything: declined (LTspice fatal error, probe lf_k).
#[test]
fn k_with_flux_declined() {
    let mut c = circuit(2, &["l1", "l2"]);
    let e = B(&mut c.exprs).tanh(1e-6, 2.0);
    let mut l1 = inst("l1", InstKind::FluxInductor, &[1, 0], "flux", e);
    l1.branch = Some(3);
    let mut l2 = inst("l2", InstKind::Inductor, &[2, 0], "value", e);
    l2.params = vec![num("value", 1e-6)];
    l2.branch = Some(4);
    let mut k = inst("k1", InstKind::Mutual, &[], "k", e);
    k.params = vec![num("k", 0.9)];
    k.controls = vec![0, 1];
    c.instances = vec![l1, l2, k];
    let err = plan_all(c, default_run()).err().unwrap();
    assert_eq!(err.key, "lt:elem:K:flux");
}

#[test]
fn decline_set() {
    let mut c = circuit(1, &["l1"]);
    let e = B(&mut c.exprs).tanh(1e-6, 2.0);
    let mut l = inst("l1", InstKind::FluxInductor, &[1, 0], "flux", e);
    l.branch = Some(2);
    l.params.push(num("tc1", 0.01));
    c.instances = vec![l];
    assert_eq!(
        plan_all(c.clone(), default_run()).err().unwrap().key,
        "lt:elem:L:flux:tc1"
    );
    c.instances[0].params.pop();
    c.instances[0].temp = Some(50.0);
    assert_eq!(
        plan_all(c, default_run()).err().unwrap().key,
        "lt:elem:L:flux:temp"
    );
}

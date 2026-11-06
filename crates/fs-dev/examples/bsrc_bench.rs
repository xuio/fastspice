//! Behavioral-source evaluation benchmark: `lanes` B sources
//! `V=5*tanh(V(r_i)/5)` (the mixed.net shape) or a longer expression (`long`), evaluated with
//! `eval_iter` on the fast tier while a fraction `frac` of the controlling voltages change per
//! iteration (exact skipping keeps the rest). Prints ns per evaluation; run under
//! `/usr/bin/time -l` with two `reps` values for cycles. T2: `FS_EXPR_JIT=off|sync|background` (default: tiered)
//! (needs `--features jit`).
//!
//!     cargo run --release -p fs-dev --features jit --example bsrc_bench -- [reps] [lanes] [frac] [short|long]

use std::time::Instant;

use fs_dev::api::{Decisions, Init, IterCx, Mode, Phase, PhaseCx, States, StepCx, Tier};
use fs_dev::testkit::{default_run, plan_all};
use fs_ir::{
    Circuit, ExprId, ExprNode, InstFlags, InstKind, Instance, Leaf, Method, Op, Param, Unknown,
    UnknownKind, Value,
};

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let reps: usize = a.get(1).map_or(200_000, |s| s.parse().unwrap());
    let lanes: u32 = a.get(2).map_or(120, |s| s.parse().unwrap());
    let frac: f64 = a.get(3).map_or(0.6, |s| s.parse().unwrap());
    let long = a.get(4).is_some_and(|s| s == "long");
    let mut c = Circuit {
        temp: 27.0,
        ..Default::default()
    };
    c.unknowns.push(Unknown {
        name: "0".into(),
        kind: UnknownKind::Ground,
    });
    for k in 0..lanes {
        c.unknowns.push(Unknown {
            name: format!("r{k}").into(),
            kind: UnknownKind::Node,
        });
        c.unknowns.push(Unknown {
            name: format!("b{k}").into(),
            kind: UnknownKind::Node,
        });
    }
    for k in 0..lanes {
        c.unknowns.push(Unknown {
            name: format!("i(b{k})").into(),
            kind: UnknownKind::Branch,
        });
    }
    for k in 0..lanes {
        let p = &mut c.exprs;
        let r = p.push(ExprNode::Leaf(Leaf::V(1 + 2 * k)));
        let five = p.push(ExprNode::Const(5.0));
        let d = p.push(ExprNode::Op(Op::Div, vec![r, five]));
        let th = p.push(ExprNode::Op(Op::Tanh, vec![d]));
        let five2 = p.push(ExprNode::Const(5.0));
        let mut e: ExprId = p.push(ExprNode::Op(Op::Mul, vec![five2, th]));
        if long {
            // + 0.1*V(r)*V(r) - limit(V(r), -1, 1) + if(V(r) > 0.5, exp(-V(r)), 0.25)
            let k1 = p.push(ExprNode::Const(0.1));
            let q = p.push(ExprNode::Op(Op::Mul, vec![k1, r]));
            let q = p.push(ExprNode::Op(Op::Mul, vec![q, r]));
            e = p.push(ExprNode::Op(Op::Add, vec![e, q]));
            let (m1, p1) = (p.push(ExprNode::Const(-1.0)), p.push(ExprNode::Const(1.0)));
            let l = p.push(ExprNode::Op(Op::Limit, vec![r, m1, p1]));
            e = p.push(ExprNode::Op(Op::Sub, vec![e, l]));
            let h = p.push(ExprNode::Const(0.5));
            let cnd = p.push(ExprNode::Op(Op::Gt, vec![r, h]));
            let nr = p.push(ExprNode::Op(Op::Neg, vec![r]));
            let ex = p.push(ExprNode::Op(Op::Exp, vec![nr]));
            let q4 = p.push(ExprNode::Const(0.25));
            let i = p.push(ExprNode::Op(Op::If, vec![cnd, ex, q4]));
            e = p.push(ExprNode::Op(Op::Add, vec![e, i]));
        }
        c.instances.push(Instance {
            name: format!("b{k}").into(),
            kind: InstKind::BehavioralV,
            terminals: vec![2 + 2 * k, 0],
            branch: Some(1 + 2 * lanes + k),
            model: None,
            params: vec![Param {
                key: "v".into(),
                value: Value::Expr(e),
            }],
            controls: Vec::new(),
            source: None,
            laplace: None,
            m: 1.0,
            temp: None,
            flags: InstFlags::default(),
            loc: None,
        });
    }
    c.validate().unwrap();
    let nu = c.unknowns.len();
    let (plan, mut groups) = plan_all(c, default_run()).unwrap();
    for g in &mut groups {
        g.begin_phase(&PhaseCx {
            phase: Phase::Tran,
            tier: Tier::Fast,
            run: default_run(),
        });
    }
    let step = StepCx {
        run: default_run(),
        t: 1e-6,
        h: 1e-7,
        order: 2,
        method: Method::Trap,
        ag: [2e7, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        delta_old: [1e-7; 7],
        minbreak: 1e-12,
        src_fact: 1.0,
        src_lt: false,
    };
    let cx = IterCx {
        step: &step,
        mode: Mode {
            phase: Phase::Tran,
            init: Init::Float,
        },
        iter: 2,
        lin_check: false,
    };
    let mut out = vec![0.0; plan.n_cells(fs_dev::api::Class::Iter)];
    let nd = plan.n_decisions as usize;
    let (mut bits, mut cross) = (vec![false; nd], vec![0.0; nd]);
    let mut s0: Vec<f64> = vec![0.0; plan.n_states as usize];
    let h: Vec<f64> = vec![0.0; plan.n_states as usize];
    let mut x = vec![0.0; nu];
    let mut seed = 0x1234_5678_9abc_def1u64;
    let mut rnd = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 11) as f64 / (1u64 << 53) as f64
    };
    // precomputed x sequence (no RNG in the timed loop)
    let nseq = 64;
    let mut seq = Vec::with_capacity(nseq);
    for k in 0..lanes as usize {
        x[1 + 2 * k] = 3.0 * rnd() - 1.0;
    }
    for _ in 0..nseq {
        for k in 0..lanes as usize {
            if rnd() < frac {
                x[1 + 2 * k] += 0.01 * (rnd() - 0.5);
            }
        }
        seq.push(x.clone());
    }
    let mut run = |n: usize| {
        let t = Instant::now();
        for r in 0..n {
            let xs = &seq[r % nseq];
            let mut st = States {
                s0: &mut s0,
                hist: [&h, &h, &h],
            };
            let mut dec = Decisions {
                bits: &mut bits,
                cross: &mut cross,
            };
            for g in &mut groups {
                g.eval_iter(Tier::Fast, &cx, xs, &mut st, &mut out, &mut dec)
                    .unwrap();
            }
        }
        t.elapsed().as_nanos() as f64 / n as f64
    };
    run(reps / 10 + 1);
    let ns = run(reps);
    print!(
        "lanes {lanes} frac {frac} {}: {ns:.1} ns/eval, {:.2} ns/lane",
        if long { "long" } else { "short" },
        ns / lanes as f64
    );
    #[cfg(feature = "jit")]
    {
        let cache = plan
            .caches
            .expr
            .clone()
            .and_then(|a| a.downcast::<fs_exprjit::Cache>().ok());
        let (_, _, _, n, cns) = cache.map_or((0, 0, 0, 0, 0), |c| c.stats());
        if n > 0 {
            print!(
                ", T2 compiles {n} ({:.3} ms each)",
                cns as f64 / n as f64 / 1e6
            );
        }
    }
    println!();
}

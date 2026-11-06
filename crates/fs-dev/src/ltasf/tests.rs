//! Unit tests of the analog special-function A-devices: spec functions, T0 = T1 bits, rejected
//! steps never commit, refusal keys, the implicit-flip guard.

use fs_ir::{Circuit, InstKind, Instance, Param, Value};

use super::common::{FlipGuard, HoldCounters};
use super::modulator::MoCfg;
use super::samplehold::{EdgeLatch, ShCfg};
use super::varistor::VaLaw;
use crate::api::{Decisions, Init, IterCx, Mode, Phase, States, StepCx, Tier};
use crate::devtest::{Rng, Sim, circuit, inst, num, run_iter, step_cx};
use crate::testkit::{MockPlan, default_run};

fn adev(name: &str, t: [u32; 8], ty: &str, params: &[(&str, f64)]) -> Instance {
    let mut i = inst(name, InstKind::LtADevice, &t);
    i.params.push(Param {
        key: "type".into(),
        value: Value::Str(ty.into()),
    });
    for (k, v) in params {
        i.params.push(num(k, *v));
    }
    i
}

fn with_table(mut i: Instance, t: &[f64]) -> Instance {
    i.params.push(Param {
        key: "table".into(),
        value: Value::List(t.iter().map(|v| Value::Num(*v)).collect()),
    });
    i
}

fn law(g: f64, rf: f64, vt: f64, tab: &[(f64, f64)]) -> VaLaw {
    VaLaw {
        gc: 1.0,
        goff: 0.0,
        g,
        rf,
        vt,
        tab: tab.to_vec(),
    }
}

#[test]
fn varistor_breakdown_law() {
    // G|u + Ref| (probe va_ctl), |u| < Vt gives 0 and the boundary uses the law (va_vt)
    let l = law(2.0, -0.5, 1.5, &[]);
    assert_eq!(l.vbr(-3.0), (7.0, -2.0));
    assert_eq!(l.vbr(0.0).0, 0.0);
    assert_eq!(l.vbr(1.4999999).0, 0.0);
    assert_eq!(l.vbr(1.5).0, 2.0);
    assert_eq!(l.vbr(-1.5).0, 4.0);
    let l = law(-1.0, 0.0, 0.0, &[]);
    assert_eq!(l.vbr(4.0).0, -4.0);
    // table on -u, constant beyond the ends, left segment at a repeated x (va_out A15)
    let l = law(
        1.0,
        0.0,
        0.0,
        &[(-2.0, 1.0), (0.0, 0.0), (0.0, 2.0), (2.0, 3.0)],
    );
    assert_eq!(l.vbr(0.0).0, 0.0);
    assert_eq!(l.vbr(-0.25).0, 2.125);
    assert_eq!(l.vbr(0.25).0, 0.125);
    assert_eq!(l.vbr(-10.0).0, 3.0);
    assert_eq!(l.vbr(10.0).0, 1.0);
    // current: sharp knees, symmetric; a negative Vbr takes the upper branch first
    let l = law(1.0, 0.0, 0.0, &[]);
    assert_eq!(l.current(6.0, 5.0).0, 1.0);
    assert_eq!(l.current(-6.0, 5.0).0, -1.0);
    assert_eq!(l.current(4.9, 5.0).0, 0.0);
    assert_eq!(l.current(-2.0, -2.0).0, 0.0);
    assert_eq!(l.current(-2.5, -2.0).0, -4.5);
    assert_eq!(l.current(-1.5, -2.0).0, 0.5);
}

#[test]
fn samplehold_edge_latch() {
    // spec 14.3: one rise per attempt passes through unchanged
    let mut l = EdgeLatch::default();
    let seq = [false, true, true, false, false];
    for (k, &f) in seq.iter().enumerate() {
        assert_eq!(l.step(k as u32 + 1, f), f);
    }
    assert!(!l.on);
    // a rise already true at the first load counts: true, false, true latches
    for (k, (f, want)) in [
        (true, true),
        (false, false),
        (true, true),
        (false, true),
        (false, true),
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(l.step(k as u32 + 1, f), want, "load {}", k + 1);
    }
    assert!(l.on);
    // the next attempt (iter <= 1) resets the latch
    assert!(!l.step(1, false));
    assert!(!l.on);
    // false, true, false, true: the second rise latches
    for (k, f) in [true, false, true].into_iter().enumerate() {
        assert_eq!(l.step(k as u32 + 2, f), f);
    }
    assert!(l.on && l.step(5, false));
    // iter 0 (a restarted attempt) resets too
    assert!(l.step(0, true) && !l.on);
}

#[test]
fn samplehold_transition() {
    let cfg = ShCfg {
        level: false,
        rf: 0.5,
        ic: 0.0,
        tau: 1e-6,
        vhigh: 10.0,
        vlow: -10.0,
        go: 1e-3,
        gc: 1.0,
        cout: 0.0,
    };
    // edge: rising samples, high-high decays
    assert_eq!(cfg.next(2.0, false, true, 1.25, 1e-8), (1.25, true));
    let (h, f) = cfg.next(2.0, true, true, 1.25, 1e-8);
    assert!(!f && h == 2.0 * fs_libm::exp(-1e-8 / 1e-6));
    // level: track, first hold point keeps the value, then decays
    let lv = ShCfg { level: true, ..cfg };
    assert_eq!(lv.next(2.0, true, true, 1.5, 1e-8), (1.5, true));
    assert_eq!(lv.next(2.0, true, false, 1.5, 1e-8), (2.0, false));
    assert!(lv.next(2.0, false, false, 1.5, 1e-8).0 < 2.0);
    // clamp: upper tested first
    assert_eq!(cfg.clamp(11.0), (1.0, 1.0));
    assert_eq!(cfg.clamp(-12.0), (-2.0, 1.0));
    assert_eq!(cfg.clamp(3.0), (0.0, 0.0));
}

#[test]
fn modulator_outputs() {
    let c = MoCfg {
        space: 1e6,
        mark: 3e6,
        vhigh: 1.0,
        vlow: 0.0,
        rf: 0.5,
        go: 1.0,
    };
    assert_eq!(c.freq(0.5), 2e6);
    let (v, _, _) = c.outputs(true, 0.0, 2.0);
    assert_eq!(v, [0.5, 1.5]);
    let (v, d, _) = c.outputs(false, 1.0, 2.0);
    assert_eq!((v, d), ([0.0, 0.0], [0.0, 0.0]));
}

#[test]
fn flip_guard_holds_two_cycles() {
    let mut g = FlipGuard::default();
    let mut c = HoldCounters::default();
    assert_eq!(g.step(1, 1, &mut c), (1, false));
    assert_eq!(g.step(2, 1, &mut c), (1, false));
    assert_eq!(g.step(3, 0, &mut c), (0, true));
    // 1 0 1 0 ...: frozen at iteration 4 on the previous word
    let (w, nc) = g.step(4, 1, &mut c);
    assert!(nc);
    let (w2, _) = g.step(5, 0, &mut c);
    assert_eq!(c.holds, 1);
    assert_eq!(w, w2, "held word kept");
}

/// A deck-like test circuit with every kind, the inputs on nodes 1..6 (random), outputs on 7..12.
fn all_kinds() -> Circuit {
    let mut c = circuit(14, 0);
    c.instances = vec![
        adev(
            "a1",
            [1, 2, 0, 0, 0, 0, 7, 0],
            "varistor",
            &[("rclamp", 2.0), ("roff", 1e3)],
        ),
        with_table(
            adev("a2", [1, 0, 13, 13, 13, 13, 8, 13], "varistor", &[]),
            &[-1.0, 0.5, 1.0, 2.0],
        ),
        adev(
            "a3",
            [1, 2, 3, 0, 0, 0, 9, 0],
            "samplehold",
            &[("tau", 1e-6), ("vhigh", 2.0)],
        ),
        adev(
            "a4",
            [1, 0, 0, 4, 0, 0, 10, 0],
            "samplehold",
            &[("cout", 1e-9), ("ic", 0.3)],
        ),
        adev(
            "a5",
            [5, 6, 3, 0, 0, 11, 12, 0],
            "modulator",
            &[("space", 1e6), ("mark", 3e6), ("vlow", 0.0)],
        ),
        with_table(
            adev("a6", [1, 3, 4, 0, 0, 0, 14, 0], "dac5", &[("ref", 0.6)]),
            &[1e3, 2e3, 3e3],
        ),
    ];
    c.validate().unwrap();
    c
}

/// FSSPEC-2 S1 rules: a passing `lin_check` load of the kinds with a rule
/// matches the previous load's linearization at x1 (`s1_oracle`); tiny steps pass, large fail.
#[test]
fn s1_oracle_rules() {
    use crate::devlanes::testutil::s1_oracle;
    for ty in ["samplehold", "varistor", "dac5", "modulator"] {
        let mut c = all_kinds();
        c.instances.retain(|i| {
            i.params
                .iter()
                .any(|p| p.key == "type" && p.value == Value::Str(ty.into()))
        });
        assert!(!c.instances.is_empty());
        let tiny = s1_oracle(&c, default_run(), 0x5a1, 200, 3.0, 1e-7, 2.0);
        let large = s1_oracle(&c, default_run(), 0x5a2, 200, 3.0, 1.0, 2.0);
        eprintln!("{ty} S1 oracle: tiny {tiny:?} large {large:?}");
        assert!(tiny.0 > tiny.1, "{ty}: tiny steps mostly pass");
        assert!(large.1 > 0, "{ty}: large steps fail");
    }
}

fn accept_commit(sim: &mut Sim, scx: &StepCx, x: &[f64]) {
    let (s0, rest) = sim.s.split_first_mut().unwrap();
    let mut st = States {
        s0,
        hist: [&rest[0], &rest[1], &rest[2]],
    };
    for g in &mut sim.groups {
        g.accept(scx, x, &mut st);
        g.commit(scx);
    }
}

#[test]
fn t0_equals_t1_and_rejected_steps_never_commit() {
    let c = all_kinds();
    let mut a = Sim::new(&c, Tier::Ref);
    let mut b = Sim::new(&c, Tier::Fast);
    assert_eq!(a.plan.cells, b.plan.cells);
    assert_eq!(a.consts(), b.consts());
    let n = a.plan.n_unknowns();
    let mut r = Rng(0x2545_f491_4f6c_dd1d);
    let rand_x = |r: &mut Rng| {
        let mut x = vec![0.0; n];
        for v in x.iter_mut().skip(1) {
            *v = (r.next() - 0.3) * 3.0;
        }
        x
    };
    // OP
    let op_cx = step_cx(0.0, 1e-9);
    let x = rand_x(&mut r);
    for iter in 1..4u32 {
        let cx = IterCx {
            step: &op_cx,
            mode: Mode {
                phase: Phase::TranOp,
                init: if iter == 1 { Init::Jct } else { Init::Float },
            },
            iter,
            lin_check: false,
        };
        assert_eq!(
            run_iter(&mut a, Tier::Ref, &cx, &x),
            run_iter(&mut b, Tier::Fast, &cx, &x)
        );
    }
    accept_commit(&mut a, &op_cx, &x);
    accept_commit(&mut b, &op_cx, &x);
    a.rotate();
    b.rotate();
    let mut t = 0.0;
    for stepno in 0..80 {
        let h = 1e-8 * (0.5 + r.next());
        // a rejected attempt first: its trial states must not leak into the next attempt
        let committed = a.s[1].clone();
        let bad = step_cx(t + 3.0 * h, 3.0 * h);
        let xb = rand_x(&mut r);
        for iter in 1..4u32 {
            let cx = IterCx {
                step: &bad,
                mode: Mode {
                    phase: Phase::Tran,
                    init: if iter == 1 { Init::Pred } else { Init::Float },
                },
                iter,
                lin_check: false,
            };
            assert_eq!(
                run_iter(&mut a, Tier::Ref, &cx, &xb),
                run_iter(&mut b, Tier::Fast, &cx, &xb)
            );
        }
        assert_eq!(
            a.s[1], committed,
            "a rejected attempt changed the committed state"
        );
        t += h;
        let scx = step_cx(t, h);
        let x = rand_x(&mut r);
        let mut last = None;
        for iter in 1..5u32 {
            let cx = IterCx {
                step: &scx,
                mode: Mode {
                    phase: Phase::Tran,
                    init: if iter == 1 { Init::Pred } else { Init::Float },
                },
                iter,
                lin_check: false,
            };
            let oa = run_iter(&mut a, Tier::Ref, &cx, &x);
            let ob = run_iter(&mut b, Tier::Fast, &cx, &x);
            assert_eq!(oa, ob, "step {stepno} iter {iter}");
            last = Some(oa.3);
        }
        // the trial states of the good attempt are what a fresh attempt from the committed
        // state gives: re-running the attempt reproduces them (no leak from the rejected one)
        let mut c2 = Sim::new(&c, Tier::Ref);
        c2.s = a.s.clone();
        c2.s[0] = vec![f64::NAN; c2.s[0].len()];
        let mut again = None;
        for iter in 1..5u32 {
            let cx = IterCx {
                step: &scx,
                mode: Mode {
                    phase: Phase::Tran,
                    init: if iter == 1 { Init::Pred } else { Init::Float },
                },
                iter,
                lin_check: false,
            };
            again = Some(run_iter(&mut c2, Tier::Ref, &cx, &x).3);
        }
        assert_eq!(
            last, again,
            "step {stepno}: trial state depends on more than hist[0]"
        );
        accept_commit(&mut a, &scx, &x);
        accept_commit(&mut b, &scx, &x);
        assert_eq!(a.s[0], b.s[0]);
        a.rotate();
        b.rotate();
    }
    // max_step after an accepted point: the modulator's 0.2/(2 pi |f|) bound, same bits
    let scx = step_cx(t, 1e-8);
    let x = rand_x(&mut r);
    let ma: Vec<u64> = max_steps(&a, &scx, &x);
    let mb: Vec<u64> = max_steps(&b, &scx, &x);
    assert_eq!(ma, mb);
}

fn max_steps(sim: &Sim, scx: &StepCx, x: &[f64]) -> Vec<u64> {
    let mut s0 = sim.s[0].clone();
    let st = States {
        s0: &mut s0,
        hist: [&sim.s[1], &sim.s[2], &sim.s[3]],
    };
    sim.groups
        .iter()
        .map(|g| g.max_step(scx, x, &st).to_bits())
        .collect()
}

#[test]
fn modulator_step_bound_and_phase() {
    // FM on node 1 at 0.5 V: f = 2 MHz; enabled (n3 tied): bound 0.2/(2 pi f) after a point
    let mut c = circuit(3, 0);
    c.instances = vec![adev(
        "a1",
        [1, 0, 0, 0, 0, 2, 3, 0],
        "modulator",
        &[("space", 1e6), ("mark", 3e6)],
    )];
    let mut s = Sim::new(&c, Tier::Ref);
    let x = vec![0.0, 0.5, 0.0, 0.0];
    let op_cx = step_cx(0.0, 1e-9);
    let cx = IterCx {
        step: &op_cx,
        mode: Mode {
            phase: Phase::TranOp,
            init: Init::Jct,
        },
        iter: 1,
        lin_check: false,
    };
    run_iter(&mut s, Tier::Ref, &cx, &x);
    accept_commit(&mut s, &op_cx, &x);
    let lim = f64::from_bits(max_steps(&s, &op_cx, &x)[0]);
    assert_eq!(lim, 0.2 / (2.0 * std::f64::consts::PI * 2e6));
    s.rotate();
    // first point keeps the phase (probe mo_phase), the second advances by 2 pi h f
    let mut t = 0.0;
    for k in 0..2 {
        let h = 1e-8;
        t += h;
        let scx = step_cx(t, h);
        let cx = IterCx {
            step: &scx,
            mode: Mode {
                phase: Phase::Tran,
                init: Init::Pred,
            },
            iter: 1,
            lin_check: false,
        };
        run_iter(&mut s, Tier::Ref, &cx, &x);
        accept_commit(&mut s, &scx, &x);
        let phi = s.s[0][0];
        if k == 0 {
            assert_eq!(phi, 0.0);
        } else {
            assert_eq!(phi, 2.0 * std::f64::consts::PI * h * 2e6);
        }
        s.rotate();
    }
}

fn plan_err(c: Circuit) -> String {
    let mut m = MockPlan::new(c.clone(), default_run());
    let kinds = crate::registry();
    let k = kinds.iter().find(|k| k.handles(&c, 0)).unwrap();
    match k.plan(&[0], &mut m) {
        Ok(_) => "accepted".into(),
        Err(e) => e.key,
    }
}

#[test]
fn refusal_keys() {
    let one = |i: Instance| {
        let mut c = circuit(6, 0);
        c.instances = vec![i];
        plan_err(c)
    };
    let t = [1, 2, 3, 0, 0, 0, 4, 0];
    let cases: Vec<(Instance, &str)> = vec![
        (
            adev("a", t, "varistor", &[("foo", 1.0)]),
            "lt:adev:VARISTOR:param:foo",
        ),
        (
            adev("a", t, "varistor", &[("rclamp", -1.0)]),
            "lt:adev:VARISTOR:value:rclamp",
        ),
        (
            adev("a", t, "varistor", &[("roff", -1.0)]),
            "lt:adev:VARISTOR:value:roff",
        ),
        (
            with_table(adev("a", t, "varistor", &[]), &[0.0, 3.0]),
            "lt:adev:VARISTOR:table",
        ),
        (
            with_table(adev("a", t, "varistor", &[]), &[0.0, 3.0, 1.0]),
            "lt:adev:VARISTOR:table",
        ),
        (
            with_table(adev("a", t, "varistor", &[]), &[2.0, 1.0, 0.0, 0.0]),
            "lt:adev:VARISTOR:table-order",
        ),
        (
            adev("a", [1, 2, 0, 0, 0, 5, 4, 0], "varistor", &[]),
            "lt:adev:VARISTOR:pin6",
        ),
        (
            adev("a", [1, 2, 3, 3, 0, 0, 4, 0], "samplehold", &[]),
            "lt:adev:SAMPLEHOLD:clk-sh",
        ),
        (
            adev("a", [1, 2, 0, 0, 0, 0, 4, 0], "samplehold", &[]),
            "lt:adev:SAMPLEHOLD:noclock",
        ),
        (
            adev("a", [1, 2, 3, 0, 5, 0, 4, 0], "samplehold", &[]),
            "lt:adev:SAMPLEHOLD:pin5",
        ),
        (
            adev("a", [1, 2, 3, 0, 0, 5, 4, 0], "samplehold", &[]),
            "lt:adev:SAMPLEHOLD:pin6",
        ),
        (
            adev("a", [1, 2, 3, 0, 0, 0, 0, 0], "samplehold", &[]),
            "lt:adev:SAMPLEHOLD:pin7",
        ),
        (
            adev("a", t, "samplehold", &[("td", 1e-9)]),
            "lt:adev:SAMPLEHOLD:param:td",
        ),
        (
            adev("a", t, "samplehold", &[("tau", -1.0)]),
            "lt:adev:SAMPLEHOLD:value:tau",
        ),
        (
            adev("a", t, "samplehold", &[("vhigh", -20.0)]),
            "lt:adev:SAMPLEHOLD:value:vhigh",
        ),
        (
            adev("a", t, "modulator", &[("space", 1.0)]),
            "lt:adev:MODULATOR:mark",
        ),
        (
            adev("a", t, "modulator", &[("mark", 1.0)]),
            "lt:adev:MODULATOR:space",
        ),
        (
            adev(
                "a",
                t,
                "modulator",
                &[("mark", 1.0), ("space", 0.0), ("trise", 1e-8)],
            ),
            "lt:adev:MODULATOR:param:trise",
        ),
        (
            adev(
                "a",
                [1, 2, 3, 5, 0, 0, 4, 0],
                "modulator",
                &[("mark", 1.0), ("space", 0.0)],
            ),
            "lt:adev:MODULATOR:pin4",
        ),
        (
            with_table(adev("a", t, "dac5", &[("td", 1e-9)]), &[1.0]),
            "lt:adev:DAC5:param:td",
        ),
        (
            with_table(adev("a", t, "dac5", &[]), &[1.0, 0.0]),
            "lt:adev:DAC5:value:table",
        ),
        (
            with_table(adev("a", [1, 2, 3, 0, 0, 5, 4, 0], "dac5", &[]), &[1.0]),
            "lt:adev:DAC5:pin6",
        ),
    ];
    for (i, key) in cases {
        let name = format!("{:?}", i.params);
        assert_eq!(one(i), key, "{name}");
    }
    // expressions are refused as values
    let mut i = adev("a", t, "varistor", &[]);
    i.params.push(Param {
        key: "rclamp".into(),
        value: Value::Str("x".into()),
    });
    assert_eq!(one(i), "lt:adev:VARISTOR:value:rclamp");
}

#[test]
fn kinds_registered_before_ltadev() {
    let keys: Vec<&str> = crate::registry().iter().map(|k| k.key()).collect();
    let adev = keys.iter().position(|k| *k == "lt:adev").unwrap();
    for k in [
        "lt:adev:VARISTOR",
        "lt:adev:SAMPLEHOLD",
        "lt:adev:MODULATOR",
        "lt:adev:DAC5",
    ] {
        let p = keys.iter().position(|x| x == &k).unwrap_or(usize::MAX);
        assert!(p < adev, "{k} must precede lt:adev");
    }
}

#[test]
fn decisions_written() {
    // every declared decision is written by eval_iter (no stale bits)
    let c = all_kinds();
    let mut s = Sim::new(&c, Tier::Ref);
    let n = s.plan.n_unknowns();
    let x = vec![0.7; n];
    let scx = step_cx(1e-8, 1e-8);
    for v in s.cross.iter_mut() {
        *v = f64::NAN;
    }
    let cx = IterCx {
        step: &scx,
        mode: Mode {
            phase: Phase::Tran,
            init: Init::Pred,
        },
        iter: 1,
        lin_check: false,
    };
    let (out, bits, cross) = (&mut s.out, &mut s.bits, &mut s.cross);
    let (s0, rest) = s.s.split_first_mut().unwrap();
    let mut st = States {
        s0,
        hist: [&rest[0], &rest[1], &rest[2]],
    };
    for g in &mut s.groups {
        let mut d = Decisions {
            bits: &mut *bits,
            cross: &mut *cross,
        };
        g.eval_iter(Tier::Ref, &cx, &x, &mut st, out, &mut d)
            .unwrap();
    }
    assert!(cross.iter().all(|v| !v.is_nan()), "{cross:?}");
}

/// Spec 14.3: the S/H clamp's current-prediction test passes a knee crossing
/// within the node tolerance (volt form) and still fails one beyond it.
#[test]
fn samplehold_clamp_knee_volt_form() {
    use super::samplehold::clamp_convfail;
    let tol = (1e-3, 1e-12, 1e-6);
    let (rail, g) = (131072.0, 1.0);
    // 2-cycle seen on a 2^17 V rail: 4.1e-9 V inside (clamp off), then 1.17e-5 V past it
    let inside = (rail - 4.1e-9, 0.0, 0.0);
    let past = rail + 1.17e-5;
    assert!(!clamp_convfail(inside, (past, (past - rail) * g, g), tol));
    // (the current form alone failed it: miss 1.17e-5 A against reltol·1.17e-5 + abstol)
    // a crossing far beyond the node tolerance still fails (10 V rail, 0.1 V past)
    let inside10 = (10.0 - 1e-3, 0.0, 0.0);
    assert!(clamp_convfail(inside10, (10.1, 0.1 * g, g), tol));
    // on one side the law is linear: exact prediction passes
    assert!(!clamp_convfail((10.2, 0.2, g), (10.3, 0.3, g), tol));
    // non-finite fails
    assert!(clamp_convfail(inside, (f64::NAN, f64::NAN, g), tol));
}

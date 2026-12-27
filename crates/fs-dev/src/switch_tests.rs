//! Unit tests of the SW kind's `Ilimit`/`Vser`/`Von`/`Voff`/`level=2` extensions
//! The LTspice comparisons of the static laws (`.dc` sweeps of
//! `tests/decks/front/fe2/sw/`) are in `crates/fs-cli/tests/e2e_fe2_sw.rs` (raw reader).

use fs_ir::{Circuit, InstKind};

use super::*;
use crate::api::{Class, Init, IterCx, Mode, Phase, Tier};
use crate::devtest::{Rng, Sim, circuit, inst, model, run_iter, step_cx};
use crate::testkit::Target;

/// One switch per model, switch k on nodes (4k+1, 4k+2) controlled by (4k+3, 4k+4).
fn sw_circuit(models: &[&[(&str, f64)]]) -> Circuit {
    let mut c = circuit(4 * models.len() as u32, 0);
    for (k, m) in models.iter().enumerate() {
        c.models.push(model(&format!("m{k}"), "sw", m));
        let b = 4 * k as u32;
        let mut s = inst(
            &format!("s{k}"),
            InstKind::LtSwitch,
            &[b + 1, b + 2, b + 3, b + 4],
        );
        s.model = Some(k as u32);
        c.instances.push(s);
    }
    c.validate().unwrap();
    c
}

const HARD_IL: &[(&str, f64)] = &[
    ("ron", 10.0),
    ("roff", 100.0),
    ("vt", 0.5),
    ("ilimit", 12e-3),
];
const HYST_IL_VS: &[(&str, f64)] = &[
    ("ron", 10.0),
    ("roff", 1e3),
    ("vt", 0.5),
    ("vh", 0.1),
    ("ilimit", 50e-3),
    ("vser", 0.3),
];
const SM_IL_VS: &[(&str, f64)] = &[
    ("ron", 1.0),
    ("roff", 20.0),
    ("vt", 0.5),
    ("vh", -0.2),
    ("ilimit", 12e-3),
    ("vser", 0.3),
];
const SM_INV: &[(&str, f64)] = &[("ron", 10.0), ("roff", 1e3), ("von", 0.3), ("voff", 0.7)];
const L2: &[(&str, f64)] = &[
    ("level", 2.0),
    ("ron", 10.0),
    ("roff", 1e6),
    ("vt", 0.5),
    ("vh", -0.2),
];
const L2_OW: &[(&str, f64)] = &[
    ("level", 2.0),
    ("ron", 1.0),
    ("roff", 1e6),
    ("vt", 0.5),
    ("vh", 0.2),
    ("ilimit", 50e-3),
    ("oneway", 1.0),
];
const L2_EPS: &[(&str, f64)] = &[
    ("level", 2.0),
    ("ron", 1.0),
    ("roff", 1e6),
    ("vt", 0.5),
    ("vh", -0.1),
    ("ilimit", 20e-3),
    ("epsilon", 0.2),
    ("vser", 0.3),
];
const PLAIN_H: &[(&str, f64)] = &[("ron", 1.0), ("roff", 1e6), ("vt", 0.5), ("vh", 0.2)];
const PLAIN_S: &[(&str, f64)] = &[("ron", 1.0), ("roff", 1e6), ("vt", 0.5), ("vh", -0.2)];

const ALL: &[&[(&str, f64)]] = &[
    HARD_IL, HYST_IL_VS, SM_IL_VS, SM_INV, L2, L2_OW, L2_EPS, PLAIN_H, PLAIN_S,
];

fn cx<'a>(scx: &'a crate::api::StepCx, phase: Phase, init: Init, iter: u32) -> IterCx<'a> {
    IterCx {
        step: scx,
        mode: Mode { phase, init },
        iter,
        lin_check: false,
    }
}

/// `sum_j A[p][j] x[j] - rhs[p]`: the current the switch's stamp draws out of node p at x.
fn stamp_current(sim: &Sim, inst: u32, p: u32, x: &[f64]) -> f64 {
    let mut acc = 0.0;
    for c in sim
        .plan
        .cells
        .iter()
        .filter(|c| c.inst == inst && c.class == Class::Iter)
    {
        let v = sim.out[c.id as usize];
        match c.target {
            Target::Matrix(r, col) if r == p => acc += v * x[col as usize],
            Target::Rhs(r) if r == p => acc -= v,
            _ => {}
        }
    }
    acc
}

/// Law current n1 -> n2 of every switch at x through `Group::currents` (`I(S) = -i`).
fn law_currents(sim: &mut Sim, x: &[f64]) -> Vec<f64> {
    let (s0, rest) = sim.s.split_first_mut().unwrap();
    let st = States {
        s0,
        hist: [&rest[0], &rest[1], &rest[2]],
    };
    let mut out = vec![0.0; sim.plan.circuit.instances.len()];
    sim.groups[0].currents(x, &st, &mut out);
    out.iter().map(|v| -v).collect()
}

/// The stamp reproduces the law at the evaluation point, and its matrix entries are the law's
/// partial derivatives (central differences, away from kinks).
#[test]
fn stamp_is_the_law_and_its_jacobian() {
    let c = sw_circuit(ALL);
    let n = c.unknowns.len();
    let mut sim = Sim::new(&c, Tier::Ref);
    let scx = step_cx(1e-6, 1e-7);
    let mut r = Rng(0x5eed_0001_2345_6789);
    let mut checked = 0;
    for _ in 0..400 {
        let mut x = vec![0.0; n];
        for (k, v) in x.iter_mut().enumerate().skip(1) {
            *v = match (k - 1) % 4 {
                0 => (r.next() - 0.5) * 3.0,
                1 => (r.next() - 0.5) * 0.4,
                2 => r.next() * 1.4 - 0.2,
                _ => 0.0,
            };
        }
        run_iter(
            &mut sim,
            Tier::Ref,
            &cx(&scx, Phase::DcOp, Init::Float, 1),
            &x,
        );
        let bits0 = sim.bits.clone();
        let i0 = law_currents(&mut sim, &x);
        for (k, &ik) in i0.iter().enumerate() {
            let p = 4 * k as u32 + 1;
            let ist = stamp_current(&sim, k as u32, p, &x);
            assert!(
                (ist - ik).abs() <= 1e-13 * ik.abs() + 1e-18,
                "switch {k}: stamp {ist:e} law {ik:e}"
            );
        }
        // derivatives w.r.t. V(n1) and V(cp)
        let h = 1e-7;
        for j in [0u32, 2] {
            let mut xp = x.clone();
            let mut xm = x.clone();
            for k in 0..ALL.len() {
                let u = (4 * k as u32 + 1 + j) as usize;
                xp[u] += h;
                xm[u] -= h;
            }
            let save = sim.out.clone();
            run_iter(
                &mut sim,
                Tier::Ref,
                &cx(&scx, Phase::DcOp, Init::Float, 1),
                &xp,
            );
            let (bp, ip) = (sim.bits.clone(), law_currents(&mut sim, &xp));
            run_iter(
                &mut sim,
                Tier::Ref,
                &cx(&scx, Phase::DcOp, Init::Float, 1),
                &xm,
            );
            let (bm, im) = (sim.bits.clone(), law_currents(&mut sim, &xm));
            sim.out = save;
            if bp != bits0 || bm != bits0 {
                continue; // a kink or a state change inside the difference interval
            }
            for (k, (&ipk, &imk)) in ip.iter().zip(&im).enumerate() {
                let p = 4 * k as u32 + 1;
                let col = p + j;
                let a = sim
                    .plan
                    .cells
                    .iter()
                    .find(|c| c.inst == k as u32 && c.target == Target::Matrix(p, col))
                    .map(|c| sim.out[c.id as usize])
                    .unwrap_or(0.0);
                let fd = (ipk - imk) / (2.0 * h);
                assert!(
                    (a - fd).abs()
                        <= 1e-6 * fs_spec::fmax(a.abs(), fd.abs())
                            + 1e-14 * (ipk.abs() + imk.abs()) / h
                            + 1e-15,
                    "switch {k} d/dx{j}: stamp {a:e} difference {fd:e} at {:?}",
                    &x[p as usize..p as usize + 4]
                );
                checked += 1;
            }
        }
    }
    assert!(checked > 2000, "{checked}");
}

/// T0 and T1 (with exact skipping) give identical stamps, decisions, states and statuses.
#[test]
fn t0_equals_t1_extended() {
    let c = sw_circuit(ALL);
    let mut a = Sim::new(&c, Tier::Ref);
    let mut b = Sim::new(&c, Tier::Fast);
    assert_eq!(a.plan.cells, b.plan.cells);
    let n = c.unknowns.len();
    let mut r = Rng(0x0dd5_eed5_1234_8765);
    let mut t = 0.0;
    let mut skips = 0;
    for stepno in 0..80 {
        let h = 1e-7 * (1.0 + r.next());
        t += h;
        let scx = step_cx(t, h);
        let mut x = vec![0.0; n];
        for iter in 0..8u32 {
            let init = match (stepno, iter) {
                (0, 0) => Init::Jct,
                (0, 1) => Init::Fix,
                (_, 0) => Init::Pred,
                _ => Init::Float,
            };
            if iter < 3 || r.next() < 0.4 {
                for (k, v) in x.iter_mut().enumerate().skip(1) {
                    *v = match (k - 1) % 4 {
                        0 => (r.next() - 0.5) * 2.0,
                        1 => (r.next() - 0.5) * 0.2,
                        2 => r.next() * 1.2 - 0.1,
                        _ => 0.0,
                    };
                }
            } else {
                skips += 1;
            }
            let phase = if stepno < 2 {
                Phase::TranOp
            } else {
                Phase::Tran
            };
            let mut icx = cx(&scx, phase, init, iter + 1);
            // FSSPEC-2 S1 loads: the in-load lin_fail must agree across tiers too
            icx.lin_check = init == Init::Float && r.next() < 0.5;
            let oa = run_iter(&mut a, Tier::Ref, &icx, &x);
            let ob = run_iter(&mut b, Tier::Fast, &icx, &x);
            assert_eq!(oa, ob, "step {stepno} iter {iter} {init:?}");
        }
        a.rotate();
        b.rotate();
    }
    assert!(skips > 50);
}

/// A FLOAT iteration whose limit region (or one-way side) differs from the previous iterate's
/// reports NONCON; the same point again converges.
#[test]
fn region_flip_is_noncon() {
    let c = sw_circuit(&[HARD_IL, SM_IL_VS, L2_OW]);
    let n = c.unknowns.len();
    let mut sim = Sim::new(&c, Tier::Ref);
    let scx = step_cx(1e-6, 1e-7);
    // all on (control 1 V), small branch voltage: unclamped, conducting (L2_OW: v' < 0)
    let mut x = vec![0.0; n];
    for k in 0..3 {
        x[4 * k + 3] = 1.0;
    }
    // 5 mA; SM_IL_VS: v' = 0.05 on its blocking side (2.5 mA); L2_OW: u = 0.05
    x[1] = -0.05;
    x[5] = -0.25;
    x[9] = -0.05;
    let st = |sim: &mut Sim, x: &[f64]| {
        let o = run_iter(sim, Tier::Ref, &cx(&scx, Phase::Tran, Init::Float, 2), x);
        o.4[0].noncon
    };
    st(&mut sim, &x);
    assert_eq!(st(&mut sim, &x), 0);
    // large reverse voltage: HARD_IL and SM_IL_VS clamp (|v'| / R > 12 mA)
    for k in 0..2 {
        x[4 * k + 1] = -2.0;
    }
    // L2_OW: forward voltage blocks
    x[9] = 0.5;
    assert_eq!(st(&mut sim, &x), 3);
    assert_eq!(st(&mut sim, &x), 0);
    // a non-FLOAT iteration never reports NONCON
    x[1] = -0.05;
    let o = run_iter(
        &mut sim,
        Tier::Ref,
        &cx(&scx, Phase::Tran, Init::Pred, 1),
        &x,
    );
    assert_eq!(o.4[0].noncon, 0);
}

/// The evaluation writes only `s0`: two evaluations from the same accepted history at
/// different iterates leave no trace in the group (a rejected step commits nothing).
#[test]
fn rejected_attempt_leaves_no_state() {
    let c = sw_circuit(ALL);
    let n = c.unknowns.len();
    let scx = step_cx(1e-6, 1e-7);
    let mut x1 = vec![0.0; n];
    let mut x2 = vec![0.0; n];
    let mut r = Rng(42);
    for k in 1..n {
        x1[k] = r.next() * 2.0 - 1.0;
        x2[k] = r.next() * 2.0 - 1.0;
    }
    let icx = cx(&scx, Phase::Tran, Init::Pred, 1);
    let mut a = Sim::new(&c, Tier::Fast);
    let hist = a.s.clone();
    run_iter(&mut a, Tier::Fast, &icx, &x1);
    // reject: restore s0 from the accepted point, retry at x2
    a.s = hist.clone();
    let oa = run_iter(&mut a, Tier::Fast, &icx, &x2);
    let mut b = Sim::new(&c, Tier::Fast);
    b.s = hist;
    let ob = run_iter(&mut b, Tier::Fast, &icx, &x2);
    assert_eq!(oa, ob);
}

/// Measured LTspice values (operating points of the probes, `.dc` rows) reproduced by the spec
/// functions.
#[test]
fn spot_values_vs_ltspice() {
    let gmin = 1e-12;
    // l2_c S1 at Vc = 1, V = 1: I(S1) = -0.0247973003255431
    let l = Level2::new(0.5, -0.2, 10.0, 1e6, None, 0.0, 0.0, false);
    let i = l.current(1.0, 1.0).0 + gmin;
    assert!((i - 0.024_797_300_325_543_1).abs() <= 1e-15, "{i:e}");
    // l2_eps_v S4 (epsilon 0.25, Ilimit 12m) at V = -1: 0.0113589879814968 + gmin
    let l = Level2::new(0.5, -0.2, 10.0, 1e6, Some(12e-3), 0.0, 0.25, false);
    let i = -l.current(-1.0, 1.0).0 + gmin;
    assert!((i - 0.011_358_987_981_496_8).abs() <= 1e-15, "{i:e}");
    // level-2 defaults (l2_def_c S1, Vc = 0.5, V = 1 mV): g = 1/sqrt(1m * 10Meg) = 0.01
    let l = Level2::new(0.5, -0.2, 1e-3, 1e7, None, 0.0, 0.0, false);
    assert!((l.g(0.5).0 - 0.01).abs() < 1e-16);
    // sw_vser_0p1 (hard, on, Ron 10, Vser 0.3): (0.1 + 0.3)/10
    let (i, ..) = l1_current(0.1, 0.0, 0.1, 0.3, f64::INFINITY, 0.0);
    assert!((i - 0.04).abs() < 1e-15);
    // swx_vs_il_v001: Vser 0.3, Ilimit 12m, V = -0.25: 5 mA
    let (i, ..) = l1_current(0.1, 0.0, -0.25, 0.3, 12e-3, 0.0);
    assert!((i - 0.005).abs() < 1e-15);
}

/// Level-2 epsilon knee: value and slope continuous at u = eps, zero slope at u = 0.
#[test]
fn level2_epsilon_knee_is_c1() {
    for &il in &[10.0, 12e-3, 1e-4] {
        let l = Level2::new(0.5, -0.2, 10.0, 1e6, Some(il), 0.3, 0.25, false);
        let v_at = |u: f64| -u - 0.3;
        let (a, da, ..) = l.current(v_at(0.25 * (1.0 - 1e-12)), 1.0);
        let (b, db, ..) = l.current(v_at(0.25 * (1.0 + 1e-12)), 1.0);
        assert!((a - b).abs() <= 1e-9 * a.abs(), "{il}: {a:e} {b:e}");
        assert!((da - db).abs() <= 1e-9 * da.abs(), "{il}: {da:e} {db:e}");
        let (_, d0, ..) = l.current(v_at(1e-15), 1.0);
        assert!(d0.abs() < 1e-12);
    }
}

fn resolve_key(p: &[(&str, f64)]) -> Result<(), String> {
    let mp: Vec<fs_ir::Param> = p.iter().map(|(k, v)| crate::devtest::num(k, *v)).collect();
    resolve(&mp, 1e-12, 0).map(|_| ()).map_err(|d| d.key)
}

/// Declines with precise keys; what is implemented resolves.
#[test]
fn decline_keys() {
    for (p, k) in [
        (&[("level", 3.0)][..], "lt:model:SW:level"),
        (&[("level", 1.5), ("vh", -1.0)][..], "lt:model:SW:level"),
        (&[("lser", 1e-6)][..], "lt:model:SW:lser"),
        (&[("epsilon", 0.1)][..], "lt:model:SW:epsilon"),
        (&[("oneway", 1.0)][..], "lt:model:SW:oneway"),
        (&[("rload", 50.0)][..], "lt:model:SW:rload"),
        (
            &[("level", 2.0), ("vh", -1.0), ("von", 1.0)][..],
            "lt:model:SW:von",
        ),
        (&[("level", 2.0)][..], "lt:model:SW:level2-vh"),
        (&[("von", 1.0), ("vser", 0.3)][..], "lt:model:SW:von:vser"),
        (
            &[("level", 2.0), ("vh", -1.0), ("oneway", 2.0)][..],
            "lt:model:SW:oneway:value",
        ),
    ] {
        assert_eq!(resolve_key(p), Err(k.to_string()), "{p:?}");
    }
    for p in [
        &[
            ("ilimit", 1.0),
            ("vser", 0.3),
            ("vh", -0.1),
            ("noiseless", 1.0),
        ][..],
        &[
            ("level", 2.0),
            ("vh", 0.2),
            ("epsilon", 0.1),
            ("oneway", 1.0),
            ("noiseless", 1.0),
        ][..],
        &[("von", 0.3), ("voff", 0.7), ("ilimit", 1e-3)][..],
        // level 2 ignores Lser (l2_lser_v); at level 1 the front end makes it an inductor
        &[("level", 2.0), ("vh", -1.0), ("lser", 1e-6)][..],
        &[
            ("level", 2.0),
            ("vh", -0.2),
            ("ilimit", -1.0),
            ("vser", -0.3),
        ][..],
    ] {
        assert_eq!(resolve_key(p), Ok(()), "{p:?}");
    }
}

/// `Group::xhard_cross` (`.options fs_swloc`): the step fraction at which the control,
/// linear between the accepted solution and the candidate, reaches the threshold of the flip
/// (`Vt + Vh` on, `Vt - Vh` off); 0 for a control already past it; none without a flip.
#[test]
fn xhard_cross_locates_the_threshold() {
    let c = sw_circuit(&[PLAIN_H]);
    let n = c.unknowns.len();
    let mut sim = Sim::new(&c, Tier::Fast);
    assert!(sim.groups[0].xhard_mark(&[]));
    let mut ids = Vec::new();
    sim.groups[0].xhard_states(&mut |s| ids.push(s as usize));
    assert_eq!(ids.len(), 1);
    let s = ids[0];
    let mut cross = |was: f64, now: f64, c0: f64, c1: f64, cm: Option<f64>| {
        sim.s[0][s] = now;
        sim.s[1][s] = was;
        let (mut xn, mut x) = (vec![0.0; n], vec![0.0; n]);
        (xn[3], x[3]) = (c0, c1);
        let (s0, rest) = sim.s.split_first_mut().unwrap();
        let st = States {
            s0,
            hist: [&rest[0], &rest[1], &rest[2]],
        };
        let mut xm = vec![0.0; n];
        xm[3] = cm.unwrap_or(0.0);
        sim.groups[0].xhard_cross(&st, &xn, &x, cm.map(|_| (&xm[..], 2.0)))
    };
    // turning on at Vt + Vh = 0.7: 0.3 -> 0.9
    let f = cross(0.0, 1.0, 0.3, 0.9, None).unwrap();
    assert!((f - 2.0 / 3.0).abs() < 1e-12, "{f}");
    // turning off at Vt - Vh = 0.3: 0.9 -> 0.1
    let f = cross(1.0, 0.0, 0.9, 0.1, None).unwrap();
    assert!((f - 0.75).abs() < 1e-12, "{f}");
    // a control already past the threshold at the accepted point: the step start
    assert_eq!(cross(0.0, 1.0, 0.8, 0.9, None), Some(0.0));
    // The flip pulled the control back (0.6 -> 0.2, never past 0.7): continued from the
    // points before, 0.5 -> 0.6 over half this step, it crosses at the half; without them, or
    // when it does not get there, there is no estimate
    let f = cross(0.0, 1.0, 0.6, 0.2, Some(0.5)).unwrap();
    assert!((f - 0.5).abs() < 1e-12, "{f}");
    assert_eq!(cross(0.0, 1.0, 0.6, 0.2, None), Some(1.0));
    assert_eq!(cross(0.0, 1.0, 0.6, 0.65, Some(0.58)), Some(1.0));
    // no flip: nothing to locate
    assert_eq!(cross(1.0, 1.0, 0.3, 0.9, None), None);
}

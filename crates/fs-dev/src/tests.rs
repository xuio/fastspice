use fs_ir::{
    Circuit, ExprNode, ExprPool, InstFlags, InstKind, Instance, Leaf, Method, Model, Op, Param,
    Unknown, UnknownKind, Value,
};
use fs_spec::wave::Waveform;

use crate::api::{
    Class, Decisions, Group, Init, IterCx, IterStatus, Mode, Phase, PhaseCx, States, StepCx, Tier,
};
use crate::diode::{DiodeParams, junction};
use crate::testkit::{MockPlan, default_run, plan_all};

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }
}

fn num(k: &str, v: f64) -> Param {
    Param {
        key: k.into(),
        value: Value::Num(v),
    }
}

fn inst(name: &str, kind: InstKind, t: &[u32]) -> Instance {
    Instance {
        name: name.into(),
        kind,
        terminals: t.to_vec(),
        branch: None,
        model: None,
        params: Vec::new(),
        controls: Vec::new(),
        source: None,
        laplace: None,
        m: 1.0,
        temp: None,
        flags: InstFlags::default(),
        loc: None,
    }
}

fn model(name: &str, ty: &str, p: &[(&str, f64)]) -> Model {
    Model {
        name: name.into(),
        type_name: ty.into(),
        params: p.iter().map(|(k, v)| num(k, *v)).collect(),
        loc: None,
    }
}

/// Mixed nonlinear circuit: B sources of several shapes (two sharing one), a time-only B,
/// diodes (with Rs, charge, breakdown), switches (hysteresis, sharp, smooth).
fn mixed_circuit() -> Circuit {
    let mut c = Circuit {
        temp: 27.0,
        ..Default::default()
    };
    c.unknowns.push(Unknown {
        name: "0".into(),
        kind: UnknownKind::Ground,
    });
    for k in 1..=6 {
        c.unknowns.push(Unknown {
            name: format!("n{k}").into(),
            kind: UnknownKind::Node,
        });
    }
    for k in 0..3 {
        c.unknowns.push(Unknown {
            name: format!("i(b{k})").into(),
            kind: UnknownKind::Branch,
        });
    }
    let p = &mut c.exprs;
    let v = |p: &mut ExprPool, u| p.push(ExprNode::Leaf(Leaf::V(u)));
    let k = |p: &mut ExprPool, x| p.push(ExprNode::Const(x));
    let op = |p: &mut ExprPool, o, a: Vec<u32>| p.push(ExprNode::Op(o, a));
    // e1 = if(V1 > V2, V3*2, sqrt(V4)); e2 = same shape on other nodes/constants
    let shape = |p: &mut ExprPool, a, b, cc, d, kk: f64| {
        let (va, vb, vc, vd) = (v(p, a), v(p, b), v(p, cc), v(p, d));
        let g = op(p, Op::Gt, vec![va, vb]);
        let kc = k(p, kk);
        let m = op(p, Op::Mul, vec![vc, kc]);
        let s = op(p, Op::Sqrt, vec![vd]);
        op(p, Op::If, vec![g, m, s])
    };
    let e1 = shape(p, 1, 2, 3, 4, 2.0);
    let e2 = shape(p, 5, 1, 2, 6, -0.5);
    // e3 = table(V2, ...) * exp(V1)
    let v2 = v(p, 2);
    let mut targs = vec![v2];
    for x in [-1.0, -2.0, 0.0, 0.5, 1.0, 3.0] {
        targs.push(k(p, x));
    }
    let t = op(p, Op::Table, targs);
    let v1 = v(p, 1);
    let ex = op(p, Op::Exp, vec![v1]);
    let e3 = op(p, Op::Mul, vec![t, ex]);
    // e4 = limit(V3, -1, 1) * V4 + I(b0)
    let v3 = v(p, 3);
    let (m1, p1) = (k(p, -1.0), k(p, 1.0));
    let l = op(p, Op::Limit, vec![v3, m1, p1]);
    let v4 = v(p, 4);
    let ml = op(p, Op::Mul, vec![l, v4]);
    let br = p.push(ExprNode::Leaf(Leaf::Branch(7)));
    let e4 = op(p, Op::Add, vec![ml, br]);
    // e5 (R=) = 1 + abs(V1)
    let one = k(p, 1.0);
    let v1b = v(p, 1);
    let ab = op(p, Op::Abs, vec![v1b]);
    let e5 = op(p, Op::Add, vec![one, ab]);
    // e6 = sin(time * 1e3) (STEP class)
    let tm = p.push(ExprNode::Leaf(Leaf::Time));
    let kk = k(p, 1e3);
    let tt = op(p, Op::Mul, vec![tm, kk]);
    let e6 = op(p, Op::Sin, vec![tt]);
    let ex = |e| Param {
        key: "v".into(),
        value: Value::Expr(e),
    };
    let mut b0 = inst("b0", InstKind::BehavioralV, &[5, 0]);
    b0.branch = Some(7);
    b0.params.push(ex(e1));
    let mut b1 = inst("b1", InstKind::BehavioralV, &[6, 1]);
    b1.branch = Some(8);
    b1.params.push(ex(e2));
    let mut b2 = inst("b2", InstKind::BehavioralI, &[3, 0]);
    b2.params.push(Param {
        key: "i".into(),
        value: Value::Expr(e3),
    });
    let mut b3 = inst("b3", InstKind::BehavioralI, &[4, 2]);
    b3.params.push(Param {
        key: "i".into(),
        value: Value::Expr(e4),
    });
    let mut b4 = inst("b4", InstKind::BehavioralR, &[2, 3]);
    b4.params.push(Param {
        key: "r".into(),
        value: Value::Expr(e5),
    });
    let mut b5 = inst("b5", InstKind::BehavioralV, &[4, 0]);
    b5.branch = Some(9);
    b5.params.push(ex(e6));
    c.models.push(model(
        "dq",
        "d",
        &[
            ("is", 1e-14),
            ("rs", 2.0),
            ("cjo", 10e-12),
            ("tt", 5e-9),
            ("bv", 5.0),
        ],
    ));
    c.models
        .push(model("dp", "d", &[("is", 1e-12), ("n", 1.5)]));
    c.models.push(model(
        "sh",
        "sw",
        &[("ron", 1.0), ("roff", 1e6), ("vt", 0.5), ("vh", 0.2)],
    ));
    c.models.push(model(
        "ss",
        "sw",
        &[("ron", 1.0), ("roff", 1e6), ("vt", 0.5), ("vh", -0.2)],
    ));
    c.models.push(model("sd", "sw", &[]));
    let mut d0 = inst("d0", InstKind::Diode, &[1, 2]);
    d0.model = Some(0);
    let mut d1 = inst("d1", InstKind::Diode, &[3, 0]);
    d1.model = Some(1);
    let mut s0 = inst("s0", InstKind::LtSwitch, &[1, 4, 2, 0]);
    s0.model = Some(2);
    let mut s1 = inst("s1", InstKind::LtSwitch, &[5, 6, 3, 1]);
    s1.model = Some(3);
    let mut s2 = inst("s2", InstKind::LtSwitch, &[2, 0, 6, 0]);
    s2.model = Some(4);
    c.instances = vec![b0, b1, b2, b3, b4, b5, d0, d1, s0, s1, s2];
    c.validate().unwrap();
    c
}

struct Sim {
    plan: MockPlan,
    groups: Vec<Box<dyn Group>>,
    s: Vec<Vec<f64>>,
    /// ITER cells and decisions persist between iterations, as in the core (T1 kernels leave
    /// them untouched on an exact-skip hit).
    out: Vec<f64>,
    bits: Vec<bool>,
    cross: Vec<f64>,
}

impl Sim {
    fn new(c: &Circuit, tier: Tier) -> Sim {
        let (plan, mut groups) = plan_all(c.clone(), default_run()).unwrap();
        for g in &mut groups {
            g.begin_phase(&PhaseCx {
                phase: Phase::Tran,
                tier,
                run: default_run(),
            });
        }
        let n = plan.n_states as usize;
        let (n_iter, nd) = (plan.n_cells(Class::Iter), plan.n_decisions as usize);
        Sim {
            plan,
            groups,
            s: vec![vec![0.0; n]; 4],
            out: vec![f64::NAN; n_iter],
            bits: vec![false; nd],
            cross: vec![0.0; nd],
        }
    }
}

fn step_cx(t: f64, h: f64) -> StepCx {
    let mut ag = [0.0; 7];
    ag[0] = 2.0 / h;
    ag[1] = 1.0;
    let mut d = [0.0; 7];
    d[0] = h;
    d[1] = 0.8 * h;
    d[2] = 1.1 * h;
    StepCx {
        run: default_run(),
        t,
        h,
        order: 2,
        method: Method::Trap,
        ag,
        delta_old: d,
        minbreak: 1e-12,
        src_fact: 1.0,
        src_lt: false,
    }
}

type IterOut = (Vec<u64>, Vec<bool>, Vec<u64>, Vec<u64>, Vec<IterStatus>);

fn run_iter(sim: &mut Sim, tier: Tier, cx: &IterCx, x: &[f64]) -> IterOut {
    let (out, bits, cross) = (&mut sim.out, &mut sim.bits, &mut sim.cross);
    let (s0, rest) = sim.s.split_first_mut().unwrap();
    let mut st = States {
        s0,
        hist: [&rest[0], &rest[1], &rest[2]],
    };
    let mut status = Vec::new();
    for g in &mut sim.groups {
        let mut dec = Decisions {
            bits: &mut *bits,
            cross: &mut *cross,
        };
        status.push(g.eval_iter(tier, cx, x, &mut st, out, &mut dec).unwrap());
    }
    (
        out[1..].iter().map(|v| v.to_bits()).collect(),
        bits.clone(),
        cross.iter().map(|v| v.to_bits()).collect(),
        st.s0.iter().map(|v| v.to_bits()).collect(),
        status,
    )
}

fn run_step(sim: &mut Sim, cx: &StepCx) -> Vec<u64> {
    let n = sim.plan.n_cells(Class::Step);
    let mut out = vec![f64::NAN; n];
    let (s0, rest) = sim.s.split_first_mut().unwrap();
    let mut st = States {
        s0,
        hist: [&rest[0], &rest[1], &rest[2]],
    };
    for g in &mut sim.groups {
        g.eval_step(cx, &mut st, &mut out);
    }
    out[1..].iter().map(|v| v.to_bits()).collect()
}

/// T0 and T1 (with exact skipping) produce identical stamps, decisions, states and statuses
/// for B sources, diodes and switches over steps and Newton modes.
#[test]
fn t0_equals_t1_per_kind() {
    t0_equals_t1_mixed(false, false);
}

/// The same under FSSPEC-2's iteration pattern: iteration 1 of a step is a FLOAT load at the
/// predicted iterate (S2), which here is often the previous step's last iterate unchanged (a
/// steady lane: its voltages are a fixed point while its state0 currents still hold the
/// previous step's charge currents), and FLOAT loads may be S1 lin_check loads. Regression for
/// the diode skip record that keyed on vd only (stale CONVFAIL; check mode on gen_100646).
#[test]
fn t0_equals_t1_per_kind_fsspec2() {
    t0_equals_t1_mixed(true, false);
}

/// The same with retried attempts: every other step is attempted twice under the same step
/// key, the core's S0 := S1 between them (`tran.rs`), with the same iterates. The retry's loads
/// find state0 holding the recorded inputs of the first attempt's loads, not their outputs: an
/// exact-skip hit must write the recorded states (regression: diode and switch left state0 at
/// S1; T0/T1 mismatch in check mode on fs-testgen seed 3000144).
#[test]
fn t0_equals_t1_per_kind_retry() {
    t0_equals_t1_mixed(true, true);
}

/// Diode device bypass: T0 == T1 lane by lane with bypassed
/// lanes (the devlanes harness moves every node by <= 1e-6 V in a quarter of the repeated
/// iterates, inside the bypass tolerance).
#[test]
fn diode_t0_equals_t1_bypass() {
    let mut c = mixed_circuit();
    c.instances.retain(|i| i.kind == InstKind::Diode);
    let run = crate::api::RunCx {
        bypass_diode: 0.01,
        ..crate::devlanes::testutil::run_of(&c)
    };
    // groups below BYPASS_MIN_LANES never bypass; copies of the diodes fill one up
    let (_, b) = crate::devlanes::testutil::t0_equals_t1_n(&c, run, 0xd10d, 10, 0.9);
    assert_eq!(b, 0, "a group below BYPASS_MIN_LANES bypassed");
    let base = c.instances.clone();
    c.instances = (0..fs_spec::guards::BYPASS_MIN_LANES)
        .flat_map(|r| {
            base.iter().map(move |i| {
                let mut j = i.clone();
                j.name = format!("{}_{r}", i.name).into();
                j
            })
        })
        .collect();
    let (mut total, mut bypassed) = (0, 0);
    for (k, &vr) in [0.9, 3.0].iter().enumerate() {
        let (n, b) = crate::devlanes::testutil::t0_equals_t1_n(&c, run, 0xd10d + k as u64, 60, vr);
        total += n;
        bypassed += b;
    }
    eprintln!("diode T0 = T1 with bypass over {total} evaluations, {bypassed} bypassed lane loads");
    assert!(total > 0 && bypassed > 0, "the bypass path did not run");
}

fn t0_equals_t1_mixed(fs2: bool, retry: bool) {
    let c = mixed_circuit();
    let mut a = Sim::new(&c, Tier::Ref);
    let mut b = Sim::new(&c, Tier::Fast);
    assert_eq!(a.plan.cells, b.plan.cells);
    let n = a.plan.n_unknowns();
    assert!(n > 10, "diode Rs adds an internal node");
    let mut r = Rng(0x1234_5678_9abc_def1);
    let mut t = 0.0;
    let mut skips = 0;
    let mut x = vec![0.0; n];
    for stepno in 0..60 {
        let h = 1e-7 * (1.0 + r.next());
        t += h;
        let scx = step_cx(t, h);
        if !fs2 || stepno == 0 {
            x = vec![0.0; n];
        }
        let (x_start, r_start) = (x.clone(), r.0);
        let attempts = if retry && stepno % 2 == 1 { 2 } else { 1 };
        for attempt in 0..attempts {
            if attempt > 0 {
                // retry at the same step key: S0 := S1, the same prediction and iterates
                for sim in [&mut a, &mut b] {
                    sim.s[0] = sim.s[1].clone();
                }
                x = x_start.clone();
                r = Rng(r_start);
            }
            assert_eq!(
                run_step(&mut a, &scx),
                run_step(&mut b, &scx),
                "step {stepno}"
            );
            // a retried attempt failed after its first load (as Newton's first solve can)
            let iters = if attempt + 1 < attempts { 1 } else { 8u32 };
            for iter in 0..iters {
                let init = match (stepno, iter) {
                    (0, 0) => Init::Jct,
                    (0, 1) => Init::Fix,
                    (_, 0) if !fs2 => Init::Pred,
                    _ => Init::Float,
                };
                // new random iterate on some iterations, repeated otherwise (exercises skipping;
                // under fs2 also across the step boundary)
                let fresh = if fs2 && stepno > 0 {
                    iter == 3
                } else {
                    iter < 3
                };
                if fresh || r.next() < 0.4 {
                    for (k, v) in x.iter_mut().enumerate().skip(1) {
                        *v = match k % 3 {
                            0 => (r.next() - 0.5) * 12.0,
                            1 => 0.6 + 0.2 * r.next(),
                            _ => (r.next() - 0.3) * 2.0,
                        };
                    }
                } else {
                    skips += 1;
                }
                let cx = IterCx {
                    step: &scx,
                    mode: Mode {
                        phase: Phase::Tran,
                        init,
                    },
                    iter: iter + 1,
                    lin_check: fs2 && init == Init::Float && r.next() < 0.5,
                };
                let oa = run_iter(&mut a, Tier::Ref, &cx, &x);
                let ob = run_iter(&mut b, Tier::Fast, &cx, &x);
                assert_eq!(
                    oa, ob,
                    "step {stepno} attempt {attempt} iter {iter} {init:?}"
                );
            }
        }
        // accept: rotate states
        for sim in [&mut a, &mut b] {
            let s0 = sim.s[0].clone();
            sim.s.rotate_right(1);
            sim.s[1] = s0.clone();
            sim.s[0] = s0;
        }
    }
    assert!(skips > 50);
}

// ------------------------------------------------------------------ LTspice fixtures

fn fixture(name: &str) -> Option<serde_json::Value> {
    let root = fs_spec::manifest_dir!().join("../../tests/fixtures");
    if !root.exists() {
        return None;
    }
    let p = root.join(format!("ltspice/devprobe/{name}.json"));
    let s = std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
    Some(serde_json::from_str(&s).unwrap())
}

fn table(fx: &serde_json::Value) -> (Vec<String>, Vec<Vec<f64>>) {
    let names = fx["names"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    let rows = fx["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            r.as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_f64().unwrap())
                .collect()
        })
        .collect();
    (names, rows)
}

/// IS(T) of a diode without a drop: up to N = 0.1 the law of N = 1 from -55 to 200 C, above
/// it and at TNOM the law as it is written, and the drop follows N everywhere.
#[test]
fn a_small_n_keeps_is_small_at_every_temperature() {
    let at = |n: f64, t: f64| diode_params_at(&[("is", 1e-15), ("n", n)], t, 1.0, 1e-12);
    for t in [-55.0, -20.0, 27.0, 40.0, 85.0, 125.0, 200.0] {
        let one = at(1.0, t);
        for n in [0.1, 0.03, 0.01, 0.001] {
            let p = at(n, t);
            assert_eq!(p.csat, one.csat, "N={n} {t} C");
            assert_eq!(p.vte, n * one.vte, "N={n} {t} C");
        }
    }
    // (T/TNOM)^(XTI/N) e^((T/TNOM - 1) EG/(N vt)), from the constants
    let (r, vt) = (313.15f64 / 300.15, 8.617342e-5 * 313.15);
    let is = 1e-15 * fs_libm::exp(((r - 1.0) * 1.11 / vt + 3.0 * fs_libm::log(r)) / 0.11);
    assert!((at(0.11, 40.0).csat / is - 1.0).abs() < 1e-6);
    assert_eq!(at(0.001, 27.0).csat, 1e-15);
    // N = 0.3 at 125 C is the law as it is written, N = 0.11 is refused
    let mut c = mixed_circuit();
    c.instances = vec![inst("dx", InstKind::Diode, &[1, 0])];
    c.instances[0].model = Some(0);
    for (n, t, stop) in [
        (0.3, 125.0, false),
        (0.11, 40.0, false),
        (0.11, 85.0, true),
        (0.1, 200.0, false),
    ] {
        c.models = vec![model("dx", "d", &[("is", 1e-15), ("n", n)])];
        assert_eq!(
            crate::diode::floods(&c, 0, t, 27.0).is_some(),
            stop,
            "N={n} {t} C"
        );
    }
    assert!((at(0.3, 125.0).csat / 33.0156 - 1.0).abs() < 1e-3);
}

/// Resolved diode constants for a model, an instance `area` and the run's `gmin`.
fn diode_params_at(models: &[(&str, f64)], temp: f64, area: f64, gmin: f64) -> DiodeParams {
    let mut c = mixed_circuit();
    c.models = vec![model("dx", "d", models)];
    let mut d = inst("dx", InstKind::Diode, &[1, 0]);
    d.model = Some(0);
    if area != 1.0 {
        d.params.push(num("area", area));
    }
    c.instances = vec![d];
    crate::diode::resolve(&c, 0, temp, 27.0, gmin).unwrap()
}

/// Instance `n=k` (series stack): junction current incl. gmin, conductance, charge and
/// capacitance equal the single diode's at `V/k` (conductance and capacitance divided by k),
/// Rs times k; n=1 is the plain diode bitwise; non-positive n declines.
#[test]
fn diode_instance_n_is_a_series_stack() {
    let m = [
        ("is", 1e-14),
        ("rs", 2.0),
        ("cjo", 1e-11),
        ("tt", 5e-9),
        ("bv", 5.0),
        ("ibv", 1e-3),
        ("ikf", 1e-2),
    ];
    let with_n = |n: Option<f64>| {
        let mut c = mixed_circuit();
        c.models = vec![model("dx", "d", &m)];
        let mut d = inst("dx", InstKind::Diode, &[1, 0]);
        d.model = Some(0);
        d.params.push(num("area", 2.0));
        if let Some(n) = n {
            d.params.push(num("n", n));
        }
        c.instances = vec![d];
        crate::diode::resolve(&c, 0, 60.0, 27.0, 1e-12)
    };
    let p1 = with_n(None).unwrap();
    assert_eq!(with_n(Some(1.0)).unwrap(), p1);
    for v in [0.0, -1e300, f64::NAN, f64::INFINITY] {
        assert!(with_n(Some(v)).is_err(), "n={v}");
    }
    let (k1, gmin) = (crate::diode::ChargeConsts::new(&p1), 1e-12);
    for k in [0.5, 2.0, 2.6, 7.0] {
        let pk = with_n(Some(k)).unwrap();
        let kk = crate::diode::ChargeConsts::new(&pk);
        assert_eq!(pk.gs, 1.0 / k);
        assert!(rel(1.0 / pk.gspr, k / p1.gspr) < 1e-15);
        for i in -400..=300 {
            let v = i as f64 * 0.01 * k;
            let (c1, g1) = junction(&p1, v / k);
            let (ck, gk) = junction(&pk, v);
            let (q1, cap1) = crate::diode::charge_c(&p1, &k1, v / k, c1, g1);
            let (qk, capk) = crate::diode::charge_c(&pk, &kk, v, ck, gk);
            let e = [
                rel(ck + gmin * pk.gs * v, c1 + gmin * (v / k)),
                rel(gk + gmin * pk.gs, (g1 + gmin) / k),
                rel(qk, q1),
                rel(capk, cap1 / k),
            ];
            assert!(e.iter().all(|e| *e < 1e-9), "k={k} v={v}: {e:?}");
        }
    }
}

fn rel(a: f64, b: f64) -> f64 {
    (a - b).abs() / (b.abs() + 1e-30)
}

/// Diode current with series resistance at terminal voltage v (scalar Newton on vd).
fn diode_with_rs(p: &DiodeParams, v: f64, gmin: f64) -> f64 {
    if p.gspr == 0.0 {
        return junction(p, v).0 + gmin * v;
    }
    let mut vd = if v > 0.7 { 0.7 } else { v };
    for _ in 0..200 {
        let (cd, gd) = junction(p, vd);
        let f = (v - vd) * p.gspr - (cd + gmin * vd);
        let df = -p.gspr - (gd + gmin);
        let step = f / df;
        vd -= if step.abs() > 0.1 {
            0.1 * step.signum()
        } else {
            step
        };
        if step.abs() < 1e-15 {
            break;
        }
    }
    junction(p, vd).0 + gmin * vd
}

/// Max relative error of our junction model against LTspice's DC sweep, per diode.
type DcCase<'a> = (&'a str, &'a [(&'a str, f64)], f64);
/// (column, model parameters, area, tolerance)
type DcCaseAt<'a> = (&'a str, &'a [(&'a str, f64)], f64, f64);

fn check_dc(name: &str, temp: f64, cases: &[DcCase]) {
    check_dc_at(
        name,
        temp,
        1e-12,
        &cases
            .iter()
            .map(|&(c, m, t)| (c, m, 1.0, t))
            .collect::<Vec<_>>(),
    )
}

/// [`check_dc`] with the run's `gmin` and a per-case instance area.
fn check_dc_at(name: &str, temp: f64, gmin: f64, cases: &[DcCaseAt]) {
    let Some(fx) = fixture(name) else { return };
    let (names, rows) = table(&fx);
    // the swept voltage: LTspice's sweep column `v1` holds |V1| on a sweep from negative
    // values (dcap_*), so read the node
    let jv = names.iter().position(|n| n == "v(a)").unwrap_or(0);
    for &(col, m, area, tol) in cases {
        let p = diode_params_at(m, temp, area, gmin);
        let j = names.iter().position(|n| n == col).unwrap();
        let mut worst = fs_testkit::Worst::new();
        for row in &rows {
            let v = row[jv];
            let lt = row[j];
            let ours = diode_with_rs(&p, v, gmin);
            // 1e-14 A floor: LTspice's reverse current of the Rs (and area) diodes differs by up to
            // ~8e-15 A at reverse bias (open item: gmin placement with Rs/area)
            let err = fs_testkit::over_floor((ours - lt).abs(), 1e-14) / (lt.abs() + 1e-14);
            worst.add(err, (v, ours, lt));
        }
        let (e, (v, ours, lt)) = worst.result(&format!("{name} {col}"), 5);
        assert!(
            e <= tol,
            "{name} {col}: rel err {e:e} at v={v} ours {ours:e} LTspice {lt:e}"
        );
    }
}

#[test]
fn diode_dc_vs_ltspice() {
    check_dc(
        "d_dc",
        27.0,
        &[
            ("i(d1)", &[], 1e-6),
            (
                "i(d2)",
                &[("is", 2e-14), ("n", 1.1), ("bv", 5.0), ("ibv", 1e-3)],
                1e-6,
            ),
            (
                "i(d3)",
                &[
                    ("is", 1e-12),
                    ("n", 1.8),
                    ("rs", 0.5),
                    ("bv", 30.0),
                    ("ibv", 10e-6),
                ],
                1e-6,
            ),
        ],
    );
    check_dc_at(
        "d_dc",
        27.0,
        1e-12,
        &[(
            "i(d4)",
            &[
                ("is", 5e-15),
                ("n", 1.0),
                ("bv", 2.5),
                ("ibv", 100e-6),
                ("rs", 0.1),
            ],
            // area = 2: ~0.3 % off near breakdown at pA level (open item: area scaling)
            2.0,
            1e-2,
        )],
    );
}

/// Breakdown with the IBV default (LTspice's 1e-10 A, not SPICE3's 1e-3):
/// deck `d_ibv` forces 1n..5m A of reverse current; our terminal voltage at LTspice's device
/// current must match its node voltage (the old default was Vt*ln(1e7) = 0.417 V low). Tolerance
/// 10 uV: at 1 nA the area-10 diode is 2.6 uV off (the open gmin-with-area item of `d_dc`).
#[test]
fn diode_ibv_default_vs_ltspice() {
    let Some(fx) = fixture("d_ibv") else { return };
    let (names, rows) = table(&fx);
    let col = |n: &str| names.iter().position(|c| c == n).unwrap();
    // (node, device current column, model parameters, area)
    type Case<'a> = (&'a str, &'a str, &'a [(&'a str, f64)], f64);
    let cases: [Case; 6] = [
        ("v(a)", "i(da)", &[("bv", 5.0)], 1.0),
        ("v(b)", "i(db)", &[("bv", 5.0), ("ibv", 1e-3)], 1.0),
        ("v(c)", "i(dc)", &[("bv", 5.0), ("ibv", 1e-10)], 1.0),
        ("v(d)", "i(dd)", &[("bv", 5.0)], 10.0),
        ("v(e)", "i(de)", &[("bv", 5.0), ("nbv", 2.0)], 1.0),
        (
            "v(h)",
            "i(dh)",
            &[("is", 1e-9), ("n", 2.0), ("bv", 12.0), ("rs", 1.0)],
            1.0,
        ),
    ];
    let gmin = 1e-12;
    for (vn, inm, m, area) in cases {
        let p = diode_params_at(m, 27.0, area, gmin);
        let (jv, ji) = (col(vn), col(inm));
        let mut worst = fs_testkit::Worst::new();
        for row in &rows {
            let (v_lt, i_lt) = (-row[jv], row[ji]);
            // the current is monotone in the terminal voltage: bisect for ours(v) = i_lt
            let (mut lo, mut hi) = (-20.0, 0.0);
            for _ in 0..200 {
                let mid = 0.5 * (lo + hi);
                if diode_with_rs(&p, mid, gmin) < i_lt {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            worst.add((0.5 * (lo + hi) - v_lt).abs(), i_lt);
        }
        let (dv, i) = worst.result(&format!("d_ibv {vn}"), 5);
        assert!(dv <= 1e-5, "d_ibv {vn}: worst |dv| {dv:e} V at i {i:e} A");
    }
}

/// LTspice's junction conductance cap: beyond `gd = area/gmin` the
/// forward and breakdown exponentials continue linearly (decks `dcap_fwd`, `dcap_gmin`: -8..3 V,
/// up to 3e13 A).
#[test]
fn diode_conductance_cap_vs_ltspice() {
    for (name, gmin) in [("dcap_fwd", 1e-12), ("dcap_gmin", 1e-10)] {
        check_dc_at(
            name,
            27.0,
            gmin,
            &[
                ("i(d1)", &[], 1.0, 1e-6),
                ("i(d2)", &[("is", 1e-15), ("n", 0.1)], 1.0, 1e-6),
                ("i(d3)", &[("is", 1e-15)], 10.0, 1e-6),
                (
                    "i(d4)",
                    &[("is", 1e-15), ("bv", 5.0), ("ibv", 1e-3)],
                    1.0,
                    1e-6,
                ),
            ],
        );
    }
}

#[test]
fn diode_dc_temperature_vs_ltspice() {
    check_dc(
        "d_dc_temp",
        85.0,
        &[
            (
                "i(d1)",
                &[("is", 2e-14), ("n", 1.1), ("bv", 5.0), ("ibv", 1e-3)],
                1e-6,
            ),
            (
                "i(d2)",
                &[
                    ("is", 1e-13),
                    ("n", 1.3),
                    ("eg", 0.69),
                    ("xti", 2.0),
                    ("bv", 40.0),
                    ("ibv", 1e-6),
                    ("tnom", 50.0),
                ],
                1e-6,
            ),
        ],
    );
}

/// LTspice's raw holds modified-trap smoothed rows; fixtures keep (k-1, k, k+1) triples.
fn smoothed(f: &dyn Fn(f64) -> f64, t: [f64; 3]) -> f64 {
    let (y0, y1, y2) = (f(t[0]), f(t[1]), f(t[2]));
    let dx = t[2] - t[0];
    let w = if dx > 0.0 { (t[1] - t[0]) / dx } else { 0.5 };
    0.5 * (y1 + y0 + (y2 - y0) * w)
}

fn check_wave(name: &str, cols: &[(&str, Waveform)], tol: f64) {
    let Some(fx) = fixture(name) else { return };
    assert_eq!(
        fx["triples"].as_bool(),
        Some(true),
        "{name}: fixture without triples"
    );
    let (names, rows) = table(&fx);
    for (col, w) in cols {
        let j = names.iter().position(|n| n == col).unwrap();
        let mut n = 0;
        for tr in rows.chunks_exact(3) {
            let ts = [tr[0][0], tr[1][0], tr[2][0]];
            // LTspice does not smooth every row (e.g. breakpoint rows): accept either
            let ours = smoothed(&|t| w.value(t), ts);
            let raw = w.value(ts[1]);
            let lt = tr[1][j];
            assert!(
                (ours - lt).abs() <= tol || (raw - lt).abs() <= tol,
                "{name} {col} at t={}: ours {ours} LTspice {lt}",
                ts[1]
            );
            n += 1;
        }
        assert!(n > 50);
    }
}

#[test]
fn waves_vs_ltspice() {
    let p = |a: &[f64]| Waveform::pulse(a, None).unwrap();
    check_wave(
        "wave_pulse",
        &[
            ("v(p1)", p(&[0.0, 1.0, 100e-6, 10e-6, 20e-6])),
            ("v(p2)", p(&[0.0, 1.0, 100e-6, 10e-6, 20e-6, 50e-6])),
            ("v(p3)", p(&[0.0, 1.0, 100e-6, 10e-6, 20e-6, 50e-6, 300e-6])),
            ("v(p4)", p(&[0.0, 1.0, 100e-6, 0.0, 0.0, 50e-6, 300e-6])),
            (
                "v(p5)",
                p(&[0.0, 1.0, 100e-6, 10e-6, 20e-6, 50e-6, 300e-6, 2.0]),
            ),
            ("v(p6)", p(&[1.0, -1.0, 0.0, 10e-6, 10e-6, 100e-6, 250e-6])),
            (
                "v(p7)",
                p(&[-1.0, 2.0, -50e-6, 10e-6, 30e-6, 40e-6, 200e-6]),
            ),
            ("v(p8)", p(&[0.0, 1.0, 100e-6, 0.0, 0.0])),
            ("v(p9)", p(&[0.0, 1.0, 100e-6, 10e-6, 20e-6, 0.0, 300e-6])),
            ("v(p10)", p(&[0.0, 1.0, 100e-6, 10e-6, 20e-6, 50e-6, 0.0])),
        ],
        1e-9,
    );
    check_wave(
        "wave_pulse_tr0",
        &[
            ("v(p1)", p(&[0.0, 1.0, 100e-6, 0.0, 0.0, 20e-6, 300e-6])),
            ("v(p2)", p(&[0.0, 1.0, 100e-6, 0.0, 0.0, 50e-6, 1e-3])),
            ("v(p3)", p(&[0.0, 1.0, 100e-6, 0.0, 20e-6, 50e-6, 300e-6])),
            ("v(p5)", p(&[0.0, 1.0, 100e-6, 0.0, 0.0, 200e-6, 300e-6])),
            ("v(p6)", p(&[0.0, 1.0, 100e-6, 0.0, 0.0, 0.0, 300e-6])),
            ("v(p7)", p(&[0.0, 1.0, 100e-6, 0.0, 0.0, 5e-6])),
            ("v(p8)", p(&[0.0, 2.0, 100e-6, 0.0, 0.0, 1.0])),
        ],
        1e-9,
    );
    let s = |a: &[f64]| Waveform::sin(a, None).unwrap();
    check_wave(
        "wave_sin",
        &[
            ("v(s1)", s(&[0.0, 1.0])),
            ("v(s2)", s(&[0.5, 1.0, 2e3])),
            ("v(s3)", s(&[0.5, 1.0, 2e3, 100e-6])),
            ("v(s4)", s(&[0.5, 1.0, 2e3, 100e-6, 1e3])),
            ("v(s5)", s(&[0.5, 1.0, 2e3, 100e-6, 1e3, 30.0])),
            ("v(s6)", s(&[0.5, 1.0, 2e3, 100e-6, 1e3, 30.0, 3.0])),
            ("v(s7)", s(&[0.5, 1.0, 2e3, 100e-6, -1e3, 30.0])),
            ("v(s8)", s(&[0.0, 2.0, 3e3, 0.0, 0.0, 0.0, 2.0])),
        ],
        1e-9,
    );
    let e = |a: &[f64]| Waveform::exp(a, 9.765625e-10).unwrap();
    check_wave(
        "wave_exp",
        &[
            ("v(e5)", e(&[0.0, 1.0, 100e-6, 50e-6, 400e-6, 100e-6])),
            ("v(e6)", e(&[1.0, -2.0, 0.0, 20e-6, 300e-6, 80e-6])),
        ],
        1e-9,
    );
    let w = |a: &[(f64, f64)]| Waveform::pwl(a).unwrap();
    check_wave(
        "wave_pwl",
        &[
            (
                "v(w1)",
                w(&[(0.0, 0.0), (100e-6, 1.0), (200e-6, 1.0), (300e-6, -1.0)]),
            ),
            ("v(w2)", w(&[(50e-6, 0.5), (100e-6, 1.0), (400e-6, -2.0)])),
        ],
        1e-9,
    );
    // startup: DC sources ramp over 20 us, PULSE untouched
    check_wave(
        "src_startup",
        &[
            ("v(a)", fs_spec::wave::startup_ramp(3.0, 20e-6)),
            ("v(b)", p(&[0.0, 1.0, 10e-6, 1e-6, 1e-6, 5e-6, 20e-6])),
        ],
        1e-9,
    );
}

/// Fixture rows of V-source columns against the waveform (the node voltage of a V source is the
/// source value; no smoothing on these rows), bit for bit. LTspice's libm `exp` (macOS) is not
/// correctly rounded: e.g. exp(-1.8103636247674777) is 0.502 ulp off (fs-libm rounds
/// correctly), so a row may differ by an ulp of the swing; such rows are counted and must stay
/// rare. `tstart` = the `.tran` tstart (the raw stores `time - tstart`). Returns (rows, libm rows).
fn check_wave_bits(name: &str, cols: &[(&str, Waveform)], tstart: f64) -> (usize, usize) {
    let Some(fx) = fixture(name) else {
        return (0, 0);
    };
    let (names, rows) = table(&fx);
    let (mut n, mut libm) = (0, 0);
    for (col, w) in cols {
        let j = names
            .iter()
            .position(|n| n == col)
            .unwrap_or_else(|| panic!("{name}: no {col}"));
        let swing = match w {
            Waveform::Exp(e) => fs_spec::fmax(e.v1.abs(), e.v2.abs()),
            _ => 1.0,
        };
        let mut bad = Vec::new();
        for r in &rows {
            let (ours, lt) = (w.value(r[0] + tstart), r[j]);
            if ours.to_bits() != lt.to_bits() {
                if (ours - lt).abs() <= 2.0 * f64::EPSILON * swing {
                    libm += 1;
                } else {
                    bad.push((r[0], ours, lt));
                }
            }
            n += 1;
        }
        assert!(
            bad.is_empty(),
            "{name} {col}: {} of {} rows differ, first (t, ours, LTspice) {:?}",
            bad.len(),
            rows.len(),
            &bad[..bad.len().min(3)]
        );
    }
    (n, libm)
}

/// EXP defaults and evaluation against LTspice, bit-exact (probes `wave_exp_*`). Coefficients
/// are written as LTspice's netlist parser reads them (`100u` = 100 * 1e-6, fs_front::num).
#[test]
fn exp_vs_ltspice_bits() {
    use fs_spec::wave::{exp_scale, lt_maxstep};
    let u = |x: f64| x * 1e-6;
    let tran = |tstop: f64, tmax: Option<f64>, opt: Option<f64>| {
        exp_scale(lt_maxstep(Some(tstop), tmax, opt))
    };
    // .tran 5u 1m: h = (1m / 1024) * 1e-3 = 9.765625e-10
    let h = tran(1e-3, None, None);
    assert_eq!(h, 9.765625e-10);
    let e = |a: &[f64], h: f64| Waveform::exp(a, h).unwrap();
    let mut n = (0, 0);
    let add = |n: &mut (usize, usize), r: (usize, usize)| {
        n.0 += r.0;
        n.1 += r.1;
    };
    add(
        &mut n,
        check_wave_bits(
            "wave_exp",
            &[
                ("v(e1)", e(&[0.0, 1.0], h)),
                ("v(e2)", e(&[0.0, 1.0, u(100.0)], h)),
                ("v(e3)", e(&[0.0, 1.0, u(100.0), u(50.0)], h)),
                ("v(e4)", e(&[0.0, 1.0, u(100.0), u(50.0), u(400.0)], h)),
                (
                    "v(e5)",
                    e(&[0.0, 1.0, u(100.0), u(50.0), u(400.0), u(100.0)], h),
                ),
                ("v(e6)", e(&[1.0, -2.0, 0.0, u(20.0), u(300.0), u(80.0)], h)),
            ],
            0.0,
        ),
    );
    add(
        &mut n,
        check_wave_bits(
            "wave_exp_short",
            &[
                ("v(e2)", e(&[0.0, 1.0], h)),
                ("v(e3)", e(&[0.0, 1.0, u(100.0)], h)),
                ("v(e4)", e(&[0.0, 1.0, u(100.0), u(50.0)], h)),
                ("v(e5)", e(&[0.0, 1.0, u(100.0), u(50.0), u(400.0)], h)),
                (
                    "v(e6)",
                    e(&[0.0, 1.0, u(100.0), u(50.0), u(400.0), u(100.0)], h),
                ),
                ("v(e1)", e(&[1.0, -2.0], h)),
                ("v(e7)", e(&[2.0, -1.0, u(100.0), u(50.0)], h)),
                ("v(eq1)", e(&[0.0, 1.0, 0.0], h)),
                ("v(eq2)", e(&[0.0, 1.0, 0.0, u(50.0)], h)),
                ("v(eq3)", e(&[0.0, 1.0, u(100.0), 0.0], h)),
                (
                    "v(ez3)",
                    e(&[0.0, 1.0, u(100.0), u(50.0), u(400.0), 0.0], h),
                ),
                ("v(ez5)", e(&[0.0, 1.0, u(100.0), u(50.0), 0.0], h)),
                (
                    "v(en1)",
                    e(&[0.0, 1.0, -u(100.0), u(50.0), u(400.0), u(100.0)], h),
                ),
                ("v(en3)", e(&[0.0, 1.0, -u(100.0)], h)),
            ],
            0.0,
        ),
    );
    let o = |td1: f64, td2: f64| e(&[0.0, 1.0, td1, u(50.0), td2, u(100.0)], h);
    add(
        &mut n,
        check_wave_bits(
            "wave_exp_ord",
            &[
                ("v(oa)", o(u(100.0), -u(400.0))),
                ("v(ob)", o(u(400.0), u(100.0))),
                ("v(oc)", o(u(400.0), 0.0)),
                ("v(od)", o(u(100.0), -u(50.0))),
                ("v(oe)", o(0.0, -u(50.0))),
                ("v(of)", o(-u(100.0), -u(50.0))),
                ("v(og)", o(-u(50.0), -u(100.0))),
                ("v(oh)", o(-u(100.0), u(200.0))),
                ("v(oj)", o(u(400.0), 1e-12)),
                ("v(ok)", o(0.0, 0.0)),
                ("v(ol)", o(u(300.0), u(200.0))),
                ("v(or)", e(&[0.0, 1.0, 0.0, 0.0], h)),
                (
                    "v(os)",
                    e(&[2.0, -1.0, u(100.0), u(50.0), u(300.0), 0.0], h),
                ),
            ],
            0.0,
        ),
    );
    add(
        &mut n,
        check_wave_bits(
            "wave_exp_neg",
            &[(
                "v(e)",
                e(&[0.0, 1.0, u(100.0), u(50.0), u(400.0), -u(100.0)], h),
            )],
            0.0,
        ),
    );
    // the scale follows Tmax (1u * 1e-3 = 1e-9 exactly), the 1e-7 cap, .options maxstep and
    // the smaller of Tmax and .options maxstep
    for (fx, h) in [
        ("wave_exp_tmax", tran(1e-3, Some(u(1.0)), None)),
        ("wave_exp_opt", tran(1e-3, None, Some(1e-6))),
        ("wave_exp_both", tran(1e-3, Some(u(10.0)), Some(1e-6))),
        (
            "wave_exp_both2",
            tran(1e-3, Some(u(1.0)), Some(10.0 * 1e-6)),
        ),
    ] {
        assert_eq!(h, 1e-9);
        let mut cols = vec![
            ("v(a)", e(&[0.0, 1.0], h)),
            ("v(b)", e(&[0.0, 1.0, u(100.0)], h)),
        ];
        if fx == "wave_exp_tmax" {
            cols.push(("v(c)", e(&[1.0, -2.0, u(100.0), u(50.0)], h)));
        }
        add(&mut n, check_wave_bits(fx, &cols, 0.0));
    }
    let h = tran(1024.0 * 1e-4, None, None);
    assert_eq!(h, 1e-7);
    let m = |x: f64| x * 1e-5;
    add(
        &mut n,
        check_wave_bits(
            "wave_exp_cap",
            &[
                ("v(a)", e(&[0.0, 1.0], h)),
                ("v(b)", e(&[0.0, 1.0, m(1024.0)], h)),
                ("v(c)", e(&[1.0, -2.0, m(1024.0), m(512.0)], h)),
            ],
            0.0,
        ),
    );
    // .op only (one row, no time column): the values at t = 0 (scale = the 1e-7 cap)
    if let Some(fx) = fixture("wave_exp_oponly") {
        let h = exp_scale(lt_maxstep(None, None, None));
        let (names, rows) = table(&fx);
        for (col, w) in [
            ("v(a)", e(&[0.0, 1.0, -u(100.0)], h)),
            ("v(b)", e(&[0.0, 1.0, -u(100.0), u(50.0)], h)),
            ("v(c)", e(&[0.0, 1.0, -u(100.0), u(50.0), -u(50.0)], h)),
            ("v(d)", e(&[1.0, 2.0], h)),
        ] {
            let j = names.iter().position(|n| n == col).unwrap();
            assert_eq!(w.value(0.0).to_bits(), rows[0][j].to_bits(), "oponly {col}");
        }
    }
    // fixtures present: > 10k rows, at most 1 in 2000 off by LTspice's libm exp
    assert!(n.0 == 0 || n.0 > 10_000, "{n:?} (rows, libm rows)");
    assert!(n.1 * 2000 <= n.0, "{n:?} (rows, libm rows)");
}

/// LTspice SW: hysteresis, sharp and smooth transitions, defaults, gmin in parallel.
#[test]
fn switch_vs_ltspice() {
    let Some(fx) = fixture("sw_tran") else { return };
    let (names, rows) = table(&fx);
    let col = |n: &str| names.iter().position(|x| x == n).unwrap();
    let gmin = 1e-12;
    // (current column, control column, ron, roff, vt, vh)
    let cases = [
        ("i(r1)", "v(c)", 1.0, 1e6, 0.5, 0.2),
        ("i(r2)", "v(c)", 2.0, 10e3, 0.4, 0.0),
        ("i(r3)", "v(c)", 1.0, 1e6, 0.5, -0.2),
        ("i(r4)", "v(c)", 1.0, 1.0 / gmin, 0.0, 0.0),
        ("i(r5)", "v(d)", 1.0, 1.0 / gmin, 0.0, 0.0),
    ];
    for (ic, cc, ron, roff, vt, vh) in cases {
        let (ji, jc) = (col(ic), col(cc));
        let mut prev = false;
        let mut checked = 0;
        for tr in rows.chunks_exact(3) {
            // state per row (hysteresis carried along the time-ordered rows)
            let mut cur = [0.0; 3];
            let mut states = [false; 3];
            for (q, row) in tr.iter().enumerate() {
                let vc = row[jc];
                let g = if vh < 0.0 {
                    crate::switch::smooth(vc, vt, vh, ron, roff).0
                } else {
                    let on = crate::switch::next_state(vc, vt, vh, prev);
                    prev = on;
                    states[q] = on;
                    if on { 1.0 / ron } else { 1.0 / roff }
                } + gmin;
                cur[q] = 1.0 / (1.0 / g + 1.0);
            }
            if vh >= 0.0 && !(states[0] == states[1] && states[1] == states[2]) {
                continue; // the smoothed row straddles a switching event
            }
            let ts = [tr[0][0], tr[1][0], tr[2][0]];
            let w = (ts[1] - ts[0]) / (ts[2] - ts[0]);
            let ours = 0.5 * (cur[1] + cur[0] + (cur[2] - cur[0]) * w);
            let lt = tr[1][ji];
            // smooth switch: cubic smoothstep in ln R matches to ~1e-4 in s (open item)
            let rel = if vh < 0.0 { 2e-3 } else { 1e-6 };
            assert!(
                (ours - lt).abs() <= rel * lt.abs() + 1e-15,
                "{ic} at t={} vc={}: ours {ours:e} LTspice {lt:e}",
                ts[1],
                tr[1][jc]
            );
            checked += 1;
        }
        assert!(checked > 100, "{ic}: {checked}");
    }
}

/// Capacitor IC hold (TranOp only), inductor current hold, K, sources.
#[test]
fn linear_kinds() {
    let mut c = mixed_circuit();
    c.instances.clear();
    let mut c1 = inst("c1", InstKind::Capacitor, &[1, 2]);
    c1.params = vec![num("value", 1e-6), num("ic", 2.0)];
    let mut l1 = inst("l1", InstKind::Inductor, &[3, 0]);
    l1.branch = Some(7);
    l1.params = vec![num("value", 1e-3), num("ic", 0.5)];
    let mut l2 = inst("l2", InstKind::Inductor, &[4, 0]);
    l2.branch = Some(8);
    l2.params = vec![num("value", 4e-3)];
    let mut k = inst("k1", InstKind::Mutual, &[]);
    k.params = vec![num("value", 0.5)];
    k.controls = vec![1, 2];
    let mut v = inst("v1", InstKind::Vsource, &[5, 0]);
    v.branch = Some(9);
    v.source = Some(fs_ir::Source {
        dc: Some(3.0),
        ac: None,
        wave: Some(fs_ir::Wave {
            kind: fs_ir::WaveKind::Pulse,
            args: vec![0.0, 1.0, 1e-6, 1e-6, 1e-6],
            ncycles: None,
            pwl: vec![],
            pwl_repeat: None,
            samples: None,
        }),
    });
    c.instances = vec![c1, l1, l2, k, v];
    let (plan, mut groups) = plan_all(c, default_run()).unwrap();
    assert_eq!(plan.caps, vec![(0, 1, 2, 1e-6, true)]);
    assert_eq!(plan.cap_ics, vec![(0, 2.0)]);
    assert_eq!(plan.ind_ics, vec![(1, 0.5)]);
    assert_eq!(plan.mutuals.len(), 1);
    assert_eq!(plan.mutuals[0].3, 0.5 * (1e-3f64 * 4e-3).sqrt());
    let nc = plan.n_cells(Class::Const);
    let cell_of = |inst: u32, t: crate::testkit::Target| {
        plan.cells
            .iter()
            .find(|c| c.inst == inst && c.target == t)
            .unwrap()
            .id as usize
    };
    use crate::testkit::Target::*;
    for (phase, hold) in [
        (Phase::TranOp, true),
        (Phase::Tran, false),
        (Phase::DcOp, false),
    ] {
        let mut out = vec![f64::NAN; nc];
        for g in &mut groups {
            g.begin_phase(&PhaseCx {
                phase,
                tier: Tier::Ref,
                run: default_run(),
            });
            g.eval_const(&mut out);
        }
        let g11 = out[cell_of(0, Matrix(1, 1))];
        let r1 = out[cell_of(0, Rhs(1))];
        let lbb = out[cell_of(1, Matrix(7, 7))];
        let lrhs = out[cell_of(1, Rhs(7))];
        if hold {
            assert_eq!((g11, r1, lbb, lrhs), (1000.0, 2000.0, 1.0, 0.5));
        } else {
            // L1 is coupled by K: LTspice's default Rser is 0 there
            assert_eq!((g11, r1, lbb, lrhs), (0.0, 0.0, -0.0, 0.0));
        }
        // source value rule: DC OP uses the DC value, transient the waveform
        let ns = plan.n_cells(Class::Step);
        let mut so = vec![f64::NAN; ns];
        let mut s0 = vec![];
        let mut st = States {
            s0: &mut s0,
            hist: [&[], &[], &[]],
        };
        for g in &mut groups {
            g.eval_step(&step_cx(0.0, 1e-9), &mut st, &mut so);
        }
        let vb = so[1];
        assert_eq!(vb, if phase == Phase::DcOp { 3.0 } else { 0.0 });
    }
}

#[test]
fn registry_is_complete() {
    let kinds: Vec<&str> = crate::registry().iter().map(|k| k.key()).collect();
    for k in [
        "lt:elem:R",
        "lt:elem:C",
        "lt:elem:L",
        "lt:elem:K",
        "lt:elem:V",
        "lt:elem:I",
        "lt:elem:E",
        "lt:elem:G",
        "lt:elem:F",
        "lt:elem:H",
        "lt:elem:B:V",
        "lt:elem:B:I",
        "lt:elem:B:R",
        "lt:model:D",
        "lt:model:SW",
        "lt:model:MOS1",
        "lt:model:VDMOS",
        "lt:elem:C:q",
        "lt:elem:L:flux",
    ] {
        assert!(kinds.contains(&k), "{k}");
    }
}

/// The noise contract's constants are the diode model's.
#[test]
fn noise_constants_match_the_diode_model() {
    use crate::api::noise;
    assert_eq!(noise::BOLTZ.to_bits(), crate::diode::BOLTZ.to_bits());
    assert_eq!(noise::CHARGE.to_bits(), crate::diode::CHARGE.to_bits());
    assert_eq!(noise::CTOK.to_bits(), crate::diode::CTOK.to_bits());
}

/// Diode IKF (backlog C12): the alias IK, scaling by area, not by temperature; 0 is off; a
/// negative IKF or one not above IS*area declines loudly.
#[test]
fn diode_ikf_resolve() {
    let p = diode_params_at(&[("is", 1e-14), ("ikf", 1e-3)], 27.0, 3.0, 1e-12);
    assert_eq!(p.ikf, 3e-3);
    let q = diode_params_at(&[("is", 1e-14), ("ik", 1e-3)], 100.0, 1.0, 1e-12);
    assert_eq!(q.ikf, 1e-3);
    assert_eq!(diode_params_at(&[("ikf", 0.0)], 27.0, 1.0, 1e-12).ikf, 0.0);
    for bad in [-1e-3, 1e-15] {
        let mut c = mixed_circuit();
        c.models = vec![model("dx", "d", &[("is", 1e-14), ("ikf", bad)])];
        let mut d = inst("dx", InstKind::Diode, &[1, 0]);
        d.model = Some(0);
        c.instances = vec![d];
        let e = crate::diode::resolve(&c, 0, 27.0, 27.0, 1e-12).unwrap_err();
        assert_eq!(e.key, "lt:model:D:param:ikf:value", "ikf {bad}");
    }
}

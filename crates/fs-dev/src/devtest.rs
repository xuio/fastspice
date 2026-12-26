//! Test helpers for the device kinds: LTspice probe fixtures, small IR builders, and a
//! T0-vs-T1 lockstep driver over `plan_all` (the pattern of `tests.rs`).

use fs_ir::{
    Circuit, InstFlags, InstKind, Instance, Method, Model, Param, Unknown, UnknownKind, Value,
};

use crate::api::{
    Class, Decisions, Group, IterCx, IterStatus, Phase, PhaseCx, States, StepCx, Tier,
};
use crate::testkit::{MockPlan, default_run, plan_all};

/// `(names, rows)` of `tests/fixtures/ltspice/devprobe/<name>.json`; `None` when the fixtures
/// are not packaged (nix build without `tests/`).
pub fn fixture(name: &str) -> Option<(Vec<String>, Vec<Vec<f64>>)> {
    let root = fs_spec::manifest_dir!().join("../../tests/fixtures");
    if !root.exists() {
        return None;
    }
    let p = root.join(format!("ltspice/devprobe/{name}.json"));
    let s = std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
    let fx: serde_json::Value = serde_json::from_str(&s).unwrap();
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
    Some((names, rows))
}

pub fn col(names: &[String], n: &str) -> usize {
    names
        .iter()
        .position(|x| x == n)
        .unwrap_or_else(|| panic!("no column {n}"))
}

pub fn num(k: &str, v: f64) -> Param {
    Param {
        key: k.into(),
        value: Value::Num(v),
    }
}

pub fn inst(name: &str, kind: InstKind, t: &[u32]) -> Instance {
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

pub fn model(name: &str, ty: &str, p: &[(&str, f64)]) -> Model {
    Model {
        name: name.into(),
        type_name: ty.into(),
        params: p.iter().map(|(k, v)| num(k, *v)).collect(),
        loc: None,
    }
}

/// Ground, `nodes` netlist nodes `n1..`, then `branches` branch unknowns `i(b0)..`.
pub fn circuit(nodes: u32, branches: u32) -> Circuit {
    let mut c = Circuit {
        temp: 27.0,
        ..Default::default()
    };
    c.unknowns.push(Unknown {
        name: "0".into(),
        kind: UnknownKind::Ground,
    });
    for k in 1..=nodes {
        c.unknowns.push(Unknown {
            name: format!("n{k}").into(),
            kind: UnknownKind::Node,
        });
    }
    for k in 0..branches {
        c.unknowns.push(Unknown {
            name: format!("i(b{k})").into(),
            kind: UnknownKind::Branch,
        });
    }
    c
}

pub struct Sim {
    pub plan: MockPlan,
    pub groups: Vec<Box<dyn Group>>,
    pub s: Vec<Vec<f64>>,
    /// ITER cells and decisions persist between iterations, as in the core (T1 kernels leave
    /// them untouched on an exact-skip hit).
    pub out: Vec<f64>,
    pub bits: Vec<bool>,
    pub cross: Vec<f64>,
}

impl Sim {
    pub fn new(c: &Circuit, tier: Tier) -> Sim {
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

    pub fn consts(&self) -> Vec<u64> {
        let mut out = vec![f64::NAN; self.plan.n_cells(Class::Const)];
        for g in &self.groups {
            g.eval_const(&mut out);
        }
        out[1..].iter().map(|v| v.to_bits()).collect()
    }

    pub fn rotate(&mut self) {
        let s0 = self.s[0].clone();
        self.s.rotate_right(1);
        self.s[1] = s0.clone();
        self.s[0] = s0;
    }
}

pub fn step_cx(t: f64, h: f64) -> StepCx {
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

pub type IterOut = (Vec<u64>, Vec<bool>, Vec<u64>, Vec<u64>, Vec<IterStatus>);

pub fn run_iter(sim: &mut Sim, tier: Tier, cx: &IterCx, x: &[f64]) -> IterOut {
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

pub struct Rng(pub u64);
impl Rng {
    pub fn next(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// T0 and T1 (with exact skipping) produce identical stamps, decisions, states and statuses
/// for ideal diodes, VSWITCH/ISWITCH/CSW switches and Laplace sources (expression input).
#[test]
fn k1_t0_equals_t1() {
    use crate::api::{Init, Mode};
    use fs_ir::{ExprNode, Leaf, Op};
    let mut c = circuit(6, 2);
    c.models = vec![
        model(
            "di",
            "d",
            &[
                ("ron", 0.2),
                ("roff", 1e4),
                ("vfwd", 0.6),
                ("epsilon", 0.3),
                ("ilimit", 3.0),
                ("vrev", 4.0),
                ("revepsilon", 0.4),
                ("revilimit", 2.0),
            ],
        ),
        model("dj", "d", &[("ron", 0.01), ("vfwd", 0.7)]),
        model(
            "ps",
            "vswitch",
            &[("von", 0.8), ("voff", 0.2), ("roff", 1e6)],
        ),
        model("pi", "iswitch", &[("ion", 0.0), ("ioff", 1.0)]),
        model("cw", "csw", &[("it", 0.5), ("ih", 0.2)]),
        model("pz", "vswitch", &[("von", 0.5), ("voff", 0.5)]),
    ];
    let mut d0 = inst("d0", InstKind::IdealDiode, &[1, 2]);
    d0.model = Some(0);
    let mut d1 = inst("d1", InstKind::IdealDiode, &[3, 0]);
    d1.model = Some(1);
    d1.m = 2.0;
    let mut s0 = inst("s0", InstKind::PSwitch, &[1, 4, 2, 0]);
    s0.model = Some(2);
    let mut s1 = inst("s1", InstKind::PSwitch, &[5, 0, 3, 1]);
    s1.model = Some(5);
    let mut w0 = inst("w0", InstKind::PCSwitch, &[2, 3]);
    w0.model = Some(3);
    w0.controls = vec![7];
    let mut w1 = inst("w1", InstKind::LtCSwitch, &[4, 6]);
    w1.model = Some(4);
    w1.controls = vec![7];
    let v1 = c.exprs.push(ExprNode::Leaf(Leaf::V(1)));
    let v5 = c.exprs.push(ExprNode::Leaf(Leaf::V(5)));
    let th = c.exprs.push(ExprNode::Op(Op::Tanh, vec![v1]));
    let inp = c.exprs.push(ExprNode::Op(Op::Mul, vec![th, v5]));
    let mut l0 = inst("l0", InstKind::Laplace, &[6, 0]);
    l0.laplace = Some(fs_ir::Laplace {
        input: inp,
        num: vec![1.0, 2e-6],
        den: vec![1.0, 3e-6, 1e-12],
        h: None,
    });
    l0.params.push(num("output", 0.0));
    l0.params[0].value = Value::Str("i".into());
    // a voltage source as the W control branch (unknown 7)
    let mut vs = inst("vs", InstKind::Vsource, &[5, 6]);
    vs.branch = Some(7);
    vs.source = Some(fs_ir::Source {
        dc: Some(0.0),
        ac: None,
        wave: None,
    });
    c.instances = vec![d0, d1, s0, s1, w0, w1, l0, vs];
    c.validate().unwrap();
    let mut a = Sim::new(&c, Tier::Ref);
    let mut b = Sim::new(&c, Tier::Fast);
    assert_eq!(a.plan.cells, b.plan.cells);
    assert_eq!(a.consts(), b.consts());
    let n = a.plan.n_unknowns();
    let mut r = Rng(0x9e37_79b9_7f4a_7c15);
    let mut t = 0.0;
    let mut skips = 0;
    for stepno in 0..60 {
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
                    *v = match k % 3 {
                        0 => (r.next() - 0.5) * 12.0,
                        1 => 0.4 + 0.6 * r.next(),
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
                // FSSPEC-2 S1 load checks in FLOAT iterations: the reported `lin_fail` (in
                // the compared statuses) must agree across tiers too
                lin_check: init == Init::Float && r.next() < 0.5,
            };
            let oa = run_iter(&mut a, Tier::Ref, &cx, &x);
            let ob = run_iter(&mut b, Tier::Fast, &cx, &x);
            assert_eq!(oa, ob, "step {stepno} iter {iter} {init:?}");
        }
        a.rotate();
        b.rotate();
    }
    assert!(skips > 50);
}

#[test]
fn k1_kinds_registered() {
    let kinds: Vec<&str> = crate::registry().iter().map(|k| k.key()).collect();
    for k in [
        "lt:model:D:ideal",
        "lt:model:VSWITCH",
        "lt:model:ISWITCH",
        "lt:model:CSW",
        "lt:elem:laplace",
    ] {
        assert!(kinds.contains(&k), "{k}");
    }
}

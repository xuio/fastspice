//! Per-kind device kernel cost: plans `n` instances of one kind with the test
//! planner, then times `eval_iter` in transient FLOAT iterations on a fresh random iterate per
//! iteration (no exact-skip hits: the raw kernel cost) and on a repeated iterate (all hits), for
//! T0 and T1, and checks that both tiers produce identical cells. Cycles assume `--ghz` (the build
//! host's M4 Pro P-core: 4.5). Run on the build host with FS_SLOTS=1:
//!
//! ```text
//! cargo run --release -p fs-dev --example dev_bench -- [diode|diodebv|switch|mos1|mos1tox|vdmos|all] [n] [iters]
//! ```

use std::time::Instant;

use fs_dev::api::{
    Class, Decisions, Group, Init, IterCx, Mode, Phase, PhaseCx, States, StepCx, Tier,
};
use fs_dev::testkit::{MockPlan, default_run, plan_all};
use fs_ir::{
    Circuit, InstFlags, InstKind, Instance, Method, Model, Param, Unknown, UnknownKind, Value,
};

fn num(k: &str, v: f64) -> Param {
    Param {
        key: k.into(),
        value: Value::Num(v),
    }
}

fn inst(name: String, kind: InstKind, t: &[u32], model: u32) -> Instance {
    Instance {
        name: name.into(),
        kind,
        terminals: t.to_vec(),
        branch: None,
        model: Some(model),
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

fn circuit(kind: &str, n: u32) -> Circuit {
    let mut c = Circuit {
        temp: 27.0,
        ..Default::default()
    };
    c.unknowns.push(Unknown {
        name: "0".into(),
        kind: UnknownKind::Ground,
    });
    let nodes = 4 * n;
    for k in 1..=nodes {
        c.unknowns.push(Unknown {
            name: format!("n{k}").into(),
            kind: UnknownKind::Node,
        });
    }
    let model = |name: &str, ty: &str, p: &[(&str, f64)]| Model {
        name: name.into(),
        type_name: ty.into(),
        params: p.iter().map(|(k, v)| num(k, *v)).collect(),
        loc: None,
    };
    match kind {
        "diode" => c.models.push(model(
            "dx",
            "d",
            &[("is", 1e-14), ("n", 1.2), ("cjo", 5e-12), ("rs", 0.1)],
        )),
        "diodebv" => c.models.push(model(
            "dx",
            "d",
            &[
                ("is", 1e-14),
                ("n", 1.2),
                ("cjo", 5e-12),
                ("m", 0.33),
                ("tt", 4e-9),
                ("bv", 3.3),
                ("rs", 0.1),
            ],
        )),
        "mos1tox" => c.models.push(model(
            "nm",
            "nmos",
            &[
                ("level", 1.0),
                ("tox", 20e-9),
                ("nsub", 1e16),
                ("uo", 500.0),
                ("lambda", 0.01),
                ("cbd", 1e-12),
                ("cbs", 1e-12),
                ("rd", 1.0),
                ("rs", 1.0),
            ],
        )),
        "vdmos" => c.models.push(model(
            "vx",
            "vdmos",
            &[
                ("vto", 2.5),
                ("kp", 5.0),
                ("lambda", 0.01),
                ("rd", 0.01),
                ("rs", 0.01),
                ("rg", 3.0),
                ("cgdmax", 1e-9),
                ("cgdmin", 1e-10),
                ("cgs", 1e-9),
                ("cjo", 1e-9),
                ("is", 1e-12),
                ("bv", 40.0),
                ("ksubthres", 0.1),
            ],
        )),
        "switch" => c.models.push(model(
            "sw1",
            "sw",
            &[("ron", 0.05), ("roff", 1e7), ("vt", 0.5), ("vh", 0.1)],
        )),
        _ => c.models.push(model(
            "nm",
            "nmos",
            &[
                ("vto", 1.0),
                ("kp", 2e-5),
                ("cbd", 1e-12),
                ("cbs", 1e-12),
                ("rd", 1.0),
                ("rs", 1.0),
                ("lambda", 0.02),
            ],
        )),
    }
    for k in 0..n {
        let b = 4 * k + 1;
        let i = match kind {
            "diode" | "diodebv" => inst(format!("d{k}"), InstKind::Diode, &[b, b + 1], 0),
            "vdmos" => inst(format!("m{k}"), InstKind::Vdmos, &[b, b + 3, b + 2], 0),
            "switch" => inst(
                format!("s{k}"),
                InstKind::LtSwitch,
                &[b, b + 1, b + 2, 0],
                0,
            ),
            _ => inst(format!("m{k}"), InstKind::Mos1, &[b, b + 3, b + 2, 0], 0),
        };
        c.instances.push(i);
    }
    c
}

struct Sim {
    plan: MockPlan,
    groups: Vec<Box<dyn Group>>,
    s: Vec<Vec<f64>>,
    out: Vec<f64>,
    bits: Vec<bool>,
    cross: Vec<f64>,
}

impl Sim {
    fn new(c: &Circuit, tier: Tier) -> Sim {
        let (plan, mut groups) = plan_all(c.clone(), default_run()).expect("plan");
        for g in &mut groups {
            g.begin_phase(&PhaseCx {
                phase: Phase::Tran,
                tier,
                run: default_run(),
            });
        }
        let ns = plan.n_states as usize;
        let (ni, nd) = (plan.n_cells(Class::Iter), plan.n_decisions as usize);
        Sim {
            plan,
            groups,
            s: vec![vec![0.0; ns]; 4],
            out: vec![0.0; ni],
            bits: vec![false; nd],
            cross: vec![0.0; nd],
        }
    }

    fn iter(&mut self, tier: Tier, cx: &IterCx, x: &[f64]) -> u32 {
        let (s0, rest) = self.s.split_first_mut().expect("states");
        let mut st = States {
            s0,
            hist: [&rest[0], &rest[1], &rest[2]],
        };
        let mut dec = Decisions {
            bits: &mut self.bits,
            cross: &mut self.cross,
        };
        let mut nc = 0;
        for g in &mut self.groups {
            match g.eval_iter(tier, cx, x, &mut st, &mut self.out, &mut dec) {
                Ok(s) => nc += s.noncon,
                Err(e) => panic!("eval error {e:?}"),
            }
        }
        nc
    }
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }
}

fn step_cx(h: f64) -> StepCx {
    let mut ag = [0.0; 7];
    ag[0] = 2.0 / h;
    ag[1] = 1.0;
    let mut d = [0.0; 7];
    d[0] = h;
    d[1] = h;
    d[2] = h;
    StepCx {
        run: default_run(),
        t: 1e-6,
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

fn bench(kind: &str, n: u32, iters: usize, ghz: f64) {
    let c = circuit(kind, n);
    let mut a = Sim::new(&c, Tier::Ref);
    let mut b = Sim::new(&c, Tier::Fast);
    let nu = a.plan.n_unknowns();
    let sc = step_cx(1e-8);
    let cx = |init| IterCx {
        step: &sc,
        mode: Mode {
            phase: Phase::Tran,
            init,
        },
        iter: 2,
        lin_check: false,
    };
    // a set of Newton-like iterates: a base point (half the junctions near the knee, half in
    // reverse) plus small per-iterate perturbations (limiting rarely fires, as in converging
    // Newton iterations)
    let mut r = Rng(0x2545_f491_4f6c_dd1d);
    let base: Vec<f64> = (0..nu)
        .map(|k| {
            if k == 0 || k % 4 == 2 || k % 4 == 3 {
                // ground, diode cathodes and MOS sources stay near 0
                0.0
            } else if k % 4 == 0 {
                // MOS gates
                2.0 + r.next()
            } else if r.next() < 0.5 {
                0.55 + 0.2 * r.next()
            } else {
                -5.0 * r.next()
            }
        })
        .collect();
    let xs: Vec<Vec<f64>> = (0..64)
        .map(|_| {
            let mut x = base.clone();
            for v in x.iter_mut().skip(1) {
                *v += 1e-3 * (r.next() - 0.5);
            }
            x
        })
        .collect();
    // warm up + bitwise check (persistent cells, as in the core)
    for (k, x) in xs.iter().enumerate() {
        let init = if k == 0 { Init::Pred } else { Init::Float };
        a.iter(Tier::Ref, &cx(init), x);
        b.iter(Tier::Fast, &cx(init), x);
        let eq = a
            .out
            .iter()
            .zip(&b.out)
            .all(|(p, q)| p.to_bits() == q.to_bits())
            && a.s[0]
                .iter()
                .zip(&b.s[0])
                .all(|(p, q)| p.to_bits() == q.to_bits())
            && a.bits == b.bits;
        assert!(eq, "{kind}: T0 != T1 at iterate {k}");
    }
    let run = |sim: &mut Sim, tier: Tier, same: bool| -> f64 {
        let t0 = Instant::now();
        let mut acc = 0u32;
        for k in 0..iters {
            let x = &xs[if same { 0 } else { k % xs.len() }];
            acc = acc.wrapping_add(sim.iter(tier, &cx(Init::Float), x));
        }
        std::hint::black_box(acc);
        t0.elapsed().as_secs_f64() * ghz * 1e9 / (iters as f64 * n as f64)
    };
    let t0 = if std::env::var_os("T1ONLY").is_some() {
        0.0
    } else {
        run(&mut a, Tier::Ref, false)
    };
    let t1 = run(&mut b, Tier::Fast, false);
    let t1h = run(&mut b, Tier::Fast, true);
    println!(
        "{kind:>7} n={n}: T0 {t0:.1}  T1 {t1:.1}  T1 all-hit {t1h:.1}  cycles/instance/iteration"
    );
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let kind = a.first().map_or("all", |s| s.as_str()).to_string();
    let n: u32 = a.get(1).and_then(|s| s.parse().ok()).unwrap_or(128);
    let iters: usize = a.get(2).and_then(|s| s.parse().ok()).unwrap_or(20_000);
    let ghz: f64 = std::env::var("GHZ")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(4.5);
    let kinds: Vec<&str> = if kind == "all" {
        vec!["diode", "diodebv", "switch", "mos1", "mos1tox", "vdmos"]
    } else {
        vec![kind.as_str()]
    };
    for k in kinds {
        bench(k, n, iters, ghz);
    }
}

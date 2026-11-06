//! VDMOS device tests: DC against the LTspice probe fixtures (through the real stamps, with a
//! small Newton loop over the internal nodes), T0 == T1 bitwise, declines, pchan mirror,
//! Cgd charge function.

use fs_ir::{
    Circuit, InstFlags, InstKind, Instance, Method, Model, Param, Unknown, UnknownKind, Value,
};

use crate::api::{
    Class, Decisions, Group, Init, IterCx, IterStatus, Mode, Phase, PhaseCx, States, StepCx, Tier,
};
use crate::testkit::{MockPlan, Target, default_run, plan_all};

fn num(k: &str, v: f64) -> Param {
    Param {
        key: k.into(),
        value: Value::Num(v),
    }
}

/// VDMOS model card from numeric `key=value` pairs (flags such as `pchan` as `("pchan", 1.0)`,
/// the front end's form of a bare flag).
fn model(p: &[(&str, f64)]) -> Model {
    Model {
        name: "mx".into(),
        type_name: "vdmos".into(),
        params: p.iter().map(|(k, v)| num(k, *v)).collect(),
        loc: None,
    }
}

/// Circuit with nodes 1..=n and one VDMOS per (terminals, model).
fn circuit(n: u32, devs: &[(&[u32], Model)]) -> Circuit {
    let mut c = Circuit {
        temp: 27.0,
        ..Default::default()
    };
    c.unknowns.push(Unknown {
        name: "0".into(),
        kind: UnknownKind::Ground,
    });
    for k in 1..=n {
        c.unknowns.push(Unknown {
            name: format!("n{k}").into(),
            kind: UnknownKind::Node,
        });
    }
    for (k, (t, m)) in devs.iter().enumerate() {
        let mut m = m.clone();
        m.name = format!("m{k}");
        c.models.push(m);
        c.instances.push(Instance {
            name: format!("m{k}").into(),
            kind: InstKind::Vdmos,
            terminals: t.to_vec(),
            branch: None,
            model: Some(k as u32),
            params: Vec::new(),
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
    c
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

struct Sim {
    plan: MockPlan,
    groups: Vec<Box<dyn Group>>,
    s: Vec<Vec<f64>>,
    /// ITER cells and decisions persist between iterations as in the core (T1 leaves them
    /// untouched on an exact-skip hit).
    out: Vec<f64>,
    bits: Vec<bool>,
    cross: Vec<f64>,
}

impl Sim {
    fn new(c: &Circuit, phase: Phase, tier: Tier) -> Sim {
        Sim::with_run(c, phase, tier, default_run())
    }

    fn with_run(c: &Circuit, phase: Phase, tier: Tier, run: crate::api::RunCx) -> Sim {
        let (plan, mut groups) = plan_all(c.clone(), run).unwrap();
        for g in &mut groups {
            g.begin_phase(&PhaseCx { phase, tier, run });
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

    fn consts(&mut self) -> Vec<f64> {
        let mut out = vec![f64::NAN; self.plan.n_cells(Class::Const)];
        for g in &self.groups {
            g.eval_const(&mut out);
        }
        out
    }

    /// (ITER cells, decision bits, crossings, state0, statuses)
    fn iter(&mut self, tier: Tier, cx: &IterCx, x: &[f64]) -> IterOut {
        let (out, bits, cross) = (&mut self.out, &mut self.bits, &mut self.cross);
        let (s0, rest) = self.s.split_first_mut().unwrap();
        let mut st = States {
            s0,
            hist: [&rest[0], &rest[1], &rest[2]],
        };
        let mut status = Vec::new();
        for g in &mut self.groups {
            let mut dec = Decisions {
                bits: &mut *bits,
                cross: &mut *cross,
            };
            status.push(g.eval_iter(tier, cx, x, &mut st, out, &mut dec).unwrap());
        }
        // cell 0 is the discard cell (ground contributions): its content is meaningless
        let mut o = out.clone();
        o[0] = 0.0;
        (o, bits.clone(), cross.clone(), st.s0.to_vec(), status)
    }

    fn rotate(&mut self) {
        let s0 = self.s[0].clone();
        self.s.rotate_right(1);
        self.s[1] = s0.clone();
        self.s[0] = s0;
    }
}

type IterOut = (Vec<f64>, Vec<bool>, Vec<f64>, Vec<f64>, Vec<IterStatus>);

/// Dense (A, rhs) over all unknowns from the CONST and ITER cell arrays.
fn assemble(plan: &MockPlan, cst: &[f64], it: &[f64]) -> (Vec<Vec<f64>>, Vec<f64>) {
    let n = plan.n_unknowns();
    let mut a = vec![vec![0.0; n]; n];
    let mut r = vec![0.0; n];
    for c in &plan.cells {
        let v = match c.class {
            Class::Const => cst[c.id as usize],
            Class::Iter => it[c.id as usize],
            Class::Step => 0.0,
        };
        match c.target {
            Target::Matrix(i, j) => a[i as usize][j as usize] += v,
            Target::Rhs(i) => r[i as usize] += v,
        }
    }
    (a, r)
}

/// Gaussian elimination with partial pivoting (small dense systems).
#[allow(clippy::needless_range_loop)]
fn solve(mut a: Vec<Vec<f64>>, mut b: Vec<f64>) -> Vec<f64> {
    let n = b.len();
    for k in 0..n {
        let p = (k..n)
            .max_by(|&i, &j| a[i][k].abs().partial_cmp(&a[j][k].abs()).unwrap())
            .unwrap();
        a.swap(k, p);
        b.swap(k, p);
        for i in k + 1..n {
            let f = a[i][k] / a[k][k];
            for j in k..n {
                a[i][j] -= f * a[k][j];
            }
            b[i] -= f * b[k];
        }
    }
    let mut x = vec![0.0; n];
    for k in (0..n).rev() {
        let mut s = b[k];
        for j in k + 1..n {
            s -= a[k][j] * x[j];
        }
        x[k] = s / a[k][k];
    }
    x
}

/// DC solution of one VDMOS (terminals D=1, G=2, S=0) at fixed (vd, vg): Newton over the
/// internal nodes with the device's own limiting and modes; returns the drain current.
fn dc_drain_current(m: &Model, vd: f64, vg: f64) -> f64 {
    dc_drain_current_at(m, vd, vg, 27.0)
}

fn dc_drain_current_at(m: &Model, vd: f64, vg: f64, temp: f64) -> f64 {
    let c = circuit(2, &[(&[1, 2, 0], m.clone())]);
    let mut run = default_run();
    run.temp = temp;
    let mut sim = Sim::with_run(&c, Phase::DcOp, Tier::Ref, run);
    let cst = sim.consts();
    let n = sim.plan.n_unknowns();
    let next = c.unknowns.len();
    let mut x = vec![0.0; n];
    x[1] = vd;
    x[2] = vg;
    let scx = step_cx(0.0, 1e-9);
    for k in 0..500u32 {
        let init = match k {
            0 => Init::Jct,
            1 => Init::Fix,
            _ => Init::Float,
        };
        let cx = IterCx {
            step: &scx,
            mode: Mode {
                phase: Phase::DcOp,
                init,
            },
            iter: k + 1,
            lin_check: false,
        };
        let (it, _, _, _, status) = sim.iter(Tier::Ref, &cx, &x);
        let (a, r) = assemble(&sim.plan, &cst, &it);
        let mut dx = 0.0f64;
        let xmax = x.iter().fold(0.0f64, |m, v| fs_spec::fmax(m, v.abs()));
        if n > next {
            let ai: Vec<Vec<f64>> = (next..n).map(|i| a[i][next..n].to_vec()).collect();
            let bi: Vec<f64> = (next..n)
                .map(|i| r[i] - (0..next).map(|j| a[i][j] * x[j]).sum::<f64>())
                .collect();
            let xi = solve(ai, bi);
            for (k, v) in xi.into_iter().enumerate() {
                dx = fs_spec::fmax(dx, (v - x[next + k]).abs());
                x[next + k] = v;
            }
        }
        let noncon: u32 = status.iter().map(|s| s.noncon).sum();
        if k >= 2 && noncon == 0 && dx <= 1e-14 * (1.0 + xmax) {
            // current into the device at D from the final linearization (exact at x)
            let (it, ..) = sim.iter(Tier::Ref, &cx, &x);
            let (a, r) = assemble(&sim.plan, &cst, &it);
            return (0..n).map(|j| a[1][j] * x[j]).sum::<f64>() - r[1];
        }
    }
    panic!("DC Newton did not converge at vd={vd} vg={vg}");
}

fn fixture(name: &str) -> Option<(Vec<String>, Vec<Vec<f64>>)> {
    let p =
        fs_spec::manifest_dir!().join(format!("../../tests/fixtures/ltspice/devprobe/{name}.json"));
    fs_spec::parse_test_input(&p, |s| {
        let v: serde_json::Value = serde_json::from_str(s).ok()?;
        let names = v["names"]
            .as_array()?
            .iter()
            .map(|n| n.as_str().unwrap().to_string())
            .collect();
        let rows = v["rows"]
            .as_array()?
            .iter()
            .map(|r| {
                r.as_array()
                    .unwrap()
                    .iter()
                    .map(|x| x.as_f64().unwrap())
                    .collect()
            })
            .collect();
        Some((names, rows))
    })
}

/// Compare `i(vm<k>)` of a DC fixture with our DC drain current. LTspice's internal nodes
/// converge only to vntol = 1e-12 V (the probes' setting), so the absolute floor is
/// `1e-12 V * (sum of the internal-node conductances) + 1e-14 A`.
fn check_dc(
    name: &str,
    gate: Option<&str>,
    ammeter: &str,
    cases: &[(usize, &[(&str, f64)])],
    stride: usize,
) {
    let Some((names, rows)) = fixture(name) else {
        eprintln!("skip: fixture {name} not present");
        return;
    };
    let col = |n: &str| names.iter().position(|c| c == n).unwrap();
    let jd = col("v(d)");
    let jg = gate.map(col);
    for &(k, m) in cases {
        let md = model(m);
        let g = |key: &str| {
            m.iter()
                .find(|(n, _)| *n == key)
                .map_or(0.0, |(_, r)| 1.0 / r)
        };
        let floor = 1e-12 * (g("rd") + g("rs") + g("rb")) + 1e-14;
        let j = col(&format!("i({ammeter}{k})"));
        let mut acc = fs_testkit::Worst::new();
        let mut n = 0;
        for row in rows.iter().step_by(stride) {
            let lt = row[j];
            if lt.abs() > 1e9 {
                continue; // LTspice's linear continuation of breakdown (not modelled)
            }
            let (vd, vg) = (row[jd], jg.map_or(0.0, |j| row[j]));
            let ours = dc_drain_current(&md, vd, vg);
            let err =
                fs_testkit::over_floor((ours - lt).abs(), floor) / fs_spec::fmax(lt.abs(), 1e-300);
            acc.add(err, (vd, vg, ours, lt));
            n += 1;
        }
        let (e, (vd, vg, ours, lt)) = acc.result(&format!("{name} i({ammeter}{k})"), 5);
        let worst = (e, vd, vg, ours, lt);
        eprintln!(
            "{name} i({ammeter}{k}): {n} points, worst rel err {:e} (beyond the {floor:e} A floor)",
            worst.0
        );
        assert!(
            worst.0 <= 1e-8,
            "{name} i({ammeter}{k}): rel err {:e} at vd={} vg={}: ours {:e} LTspice {:e}",
            worst.0,
            worst.1,
            worst.2,
            worst.3,
            worst.4
        );
    }
}

#[test]
fn dc_output_family_vs_ltspice() {
    check_dc(
        "vd_dc_out",
        Some("v(g)"),
        "vm",
        &[
            (1, &[("vto", 2.0), ("kp", 5.0)]),
            (
                2,
                &[
                    ("vto", 1.5),
                    ("kp", 3.0),
                    ("lambda", 0.02),
                    ("mtriode", 2.0),
                ],
            ),
            (
                3,
                &[
                    ("vto", 2.5),
                    ("kp", 8.0),
                    ("ksubthres", 0.2),
                    ("lambda", 0.01),
                ],
            ),
            (
                4,
                &[
                    ("vto", 2.0),
                    ("kp", 10.0),
                    ("rd", 0.2),
                    ("rs", 0.05),
                    ("rg", 3.0),
                    ("lambda", 0.005),
                    ("rds", 100.0),
                ],
            ),
            (5, &[]),
            (6, &[("vto", 1.0), ("kp", 2.0), ("phi", 0.8), ("rs", 0.5)]),
        ],
        1,
    );
}

#[test]
fn dc_body_diode_vs_ltspice() {
    check_dc(
        "vd_dc_body",
        None,
        "vm",
        &[
            (1, &[("vto", 2.0), ("kp", 5.0)]),
            (
                2,
                &[
                    ("vto", 2.0),
                    ("kp", 5.0),
                    ("is", 1e-12),
                    ("n", 1.3),
                    ("rb", 0.05),
                    ("bv", 40.0),
                    ("ibv", 1e-3),
                    ("nbv", 2.0),
                ],
            ),
            (
                3,
                &[
                    ("vto", 2.0),
                    ("kp", 5.0),
                    ("is", 5e-13),
                    ("n", 1.1),
                    ("rb", 0.5),
                    ("bv", 30.0),
                    ("rd", 0.3),
                    ("rs", 0.2),
                ],
            ),
            (
                4,
                &[
                    ("vto", 2.0),
                    ("kp", 5.0),
                    ("is", 2e-14),
                    ("rds", 10e3),
                    ("bv", 20.0),
                    ("ibv", 10e-6),
                ],
            ),
            (
                5,
                &[
                    ("vto", 2.0),
                    ("kp", 5.0),
                    ("is", 1e-13),
                    ("n", 1.2),
                    ("rd", 2.0),
                    ("rs", 1.0),
                ],
            ),
        ],
        1,
    );
}

/// pchan mirrors nchan exactly below breakdown: I_p(-v) == -I_n(v) bitwise (typ = -1 flips
/// signs only; beyond BV LTspice's pchan breakdown term has the other sign).
#[test]
fn pchan_mirrors_nchan_bitwise() {
    let base: &[(&str, f64)] = &[
        ("kp", 4.0),
        ("lambda", 0.02),
        ("mtriode", 1.5),
        ("ksubthres", 0.1),
        ("rd", 0.1),
        ("rs", 0.05),
        ("rb", 0.2),
        ("is", 1e-12),
        ("bv", 15.0),
    ];
    let mut n = base.to_vec();
    n.push(("vto", 2.2));
    let mut p = base.to_vec();
    p.push(("vto", -2.2));
    p.push(("pchan", 1.0));
    let (mn, mp) = (model(&n), model(&p));
    for (vd, vg) in [(5.0, 3.0), (0.3, 6.0), (-0.7, 0.0), (-0.4, 4.0)] {
        let a = dc_drain_current(&mn, vd, vg);
        let b = dc_drain_current(&mp, -vd, -vg);
        assert_eq!(
            a.to_bits(),
            (-b).to_bits(),
            "vd={vd} vg={vg}: {a:e} vs {b:e}"
        );
    }
}

fn plan_err(devs: &[(&[u32], Model)]) -> Option<String> {
    plan_all(circuit(3, devs), default_run())
        .err()
        .map(|d| d.key)
}

#[test]
fn declines_and_accepts() {
    // unknown parameter, oneway (no LTspice probe yet), temperature coefficient
    for k in ["foo", "tcv"] {
        assert_eq!(
            plan_err(&[(&[1, 2, 0], model(&[(k, 1.0)]))]),
            Some(format!("lt:model:VDMOS:param:{k}"))
        );
    }
    // subthres alone runs (measured width, subthres.rs); negative, or at the cutoff edge with
    // lambda and mtriode != 1 (not probed): loud declines
    assert_eq!(plan_err(&[(&[1, 2, 0], model(&[("subthres", 1.0)]))]), None);
    assert_eq!(
        plan_err(&[(&[1, 2, 0], model(&[("subthres", -1.0)]))]),
        Some("lt:model:VDMOS:value".to_string())
    );
    assert_eq!(
        plan_err(&[(
            &[1, 2, 0],
            model(&[("subthres", 3.76e-6), ("lambda", 0.002), ("mtriode", 0.25)])
        )]),
        Some("lt:model:VDMOS:param:subthres".to_string())
    );
    // metadata and flags are accepted, also as strings
    let mut m = model(&[
        ("vds", 30.0),
        ("ron", 0.05),
        ("qg", 1e-8),
        ("nchan", 1.0),
        ("oneway", 1.0),
    ]);
    m.params.push(Param {
        key: "mfg".into(),
        value: Value::Str("Acme".into()),
    });
    assert_eq!(plan_err(&[(&[1, 2, 0], m)]), None);
    // non-numeric numeric parameter
    let mut m = model(&[]);
    m.params.push(Param {
        key: "kp".into(),
        value: Value::Str("x".into()),
    });
    assert_eq!(
        plan_err(&[(&[1, 2, 0], m)]),
        Some("lt:model:VDMOS:param:kp:nonnumeric".into())
    );
    // 4th node: equal to the source is fine, different is LTspice's fatal error
    assert_eq!(plan_err(&[(&[1, 2, 3, 3], model(&[]))]), None);
    assert_eq!(
        plan_err(&[(&[1, 2, 0, 3], model(&[]))]),
        Some("lt:model:VDMOS:bulk".into())
    );
    // temperature other than tnom is supported (probe vd_dc_temp)
    assert_eq!(plan_err(&[(&[1, 2, 0], model(&[("tnom", 50.0)]))]), None);
    // theta >= 0 runs (probes decl4/vd_theta_*)
    assert_eq!(plan_err(&[(&[1, 2, 0], model(&[("theta", 0.2)]))]), None);
    // invalid values
    for (k, v) in [
        ("rd", -1.0),
        ("rds", 0.0),
        ("mtriode", 0.0),
        ("w", 0.0),
        ("l", -1e-4),
        ("theta", -0.1),
    ] {
        assert_eq!(
            plan_err(&[(&[1, 2, 0], model(&[(k, v)]))]),
            Some("lt:model:VDMOS:value".into()),
            "{k}={v}"
        );
    }
}

/// parameters: Is/N <= 0 switch the body junction off, subthres with ksubthres is
/// accepted, NBV <= 0 declines only with BV, a negative temperature-scaled resistance declines.
#[test]
fn coverage_parameter_rules() {
    for p in [
        &[("is", 0.0)][..],
        &[("is", -1e-14)],
        &[("n", 0.0)],
        &[("is", 0.0), ("bv", 5.0), ("nbv", 0.0)],
        &[("nbv", 0.0)],
        &[("subthres", 1e-3), ("ksubthres", 0.1)],
        &[
            ("w", 2e-4),
            ("l", 3e-5),
            ("vt0", 1.5),
            ("bex", -1.2),
            ("vtotc", -2e-3),
        ],
        &[
            ("rd", 0.1),
            ("trd1", 1e-3),
            ("trd2", 1e-6),
            ("rs", 0.1),
            ("trs1", 1e-3),
        ],
    ] {
        assert_eq!(plan_err(&[(&[1, 2, 0], model(p))]), None, "{p:?}");
    }
    assert_eq!(
        plan_err(&[(&[1, 2, 0], model(&[("bv", 5.0), ("nbv", 0.0)]))]),
        Some("lt:model:VDMOS:value".into())
    );
    let mut run = default_run();
    run.temp = 127.0;
    assert_eq!(
        plan_all(
            circuit(3, &[(&[1, 2, 0], model(&[("rd", 1.0), ("trd1", -0.02)]))]),
            run
        )
        .err()
        .map(|d| d.key),
        Some("lt:model:VDMOS:value".into())
    );
}

/// Is <= 0 or N <= 0: no junction current in forward bias or breakdown, only gmin; the same
/// model with Is > 0 conducts (probes vd_is0_dc, vd_isneg_dc, vd_n0_dc). The channel is kept
/// off in both modes (Vto = 2): gate tied to the source for vd >= 0 and to the drain for
/// vd < 0 (inverse mode would otherwise conduct through the channel with vgd = -vd).
#[test]
fn junction_off_carries_only_gmin() {
    let base = [("vto", 2.0), ("kp", 5.0), ("bv", 5.0)];
    let with = |extra: &[(&str, f64)]| {
        let mut p = base.to_vec();
        p.extend_from_slice(extra);
        model(&p)
    };
    for off in [&[("is", 0.0)][..], &[("is", -1e-12)], &[("n", 0.0)]] {
        let m = with(off);
        for vd in [-50.0, -1.0, 0.7, 10.0, 50.0] {
            let i = dc_drain_current(&m, vd, fs_spec::fmin(vd, 0.0));
            assert!(i.abs() <= 1e-9 * vd.abs(), "{off:?} vd={vd}: {i:e}");
        }
    }
    let on = with(&[("is", 1e-14)]);
    assert!(dc_drain_current(&on, -1.0, -1.0).abs() > 1e-3);
    assert!(dc_drain_current(&on, 10.0, 0.0).abs() > 1e-3);
}

/// W/L scale Kp only, `vt0` is `vto` (last given wins), `bex = -1.5` is the default Kp law
/// (probes vd_px2_dc, vd_px2_temp). Channel currents are compared with the gate-off current
/// (junction leakage + gmin, which W/L do not scale) subtracted.
#[test]
fn geometry_alias_and_bex() {
    let rel = |a: f64, b: f64| (a - b).abs() / b.abs();
    let a = model(&[("vto", 2.0), ("kp", 3.0)]);
    let b = model(&[("vto", 2.0), ("kp", 1.0), ("w", 3e-4), ("l", 1e-4)]);
    let c = model(&[("vt0", 2.0), ("kp", 1.0), ("w", 3.0)]);
    let d = model(&[("vto", 1.0), ("vt0", 2.0), ("kp", 3e4)]);
    let channel =
        |m: &Model, vd: f64, vg: f64| dc_drain_current(m, vd, vg) - dc_drain_current(m, vd, 0.0);
    for (vd, vg) in [(1.0, 4.0), (10.0, 3.0), (0.1, 5.0)] {
        let ia = channel(&a, vd, vg);
        assert!(rel(channel(&b, vd, vg), ia) < 1e-12, "W/L at {vd},{vg}");
        assert!(
            rel(channel(&c, vd, vg), 1e4 * ia) < 1e-12,
            "W default L at {vd},{vg}"
        );
        let ic = dc_drain_current(&c, vd, vg);
        assert_eq!(dc_drain_current(&d, vd, vg).to_bits(), ic.to_bits());
    }
    let e = model(&[("vto", 2.0), ("kp", 3.0), ("bex", -1.5)]);
    for t in [-40.0, 85.0] {
        let (ia, ie) = (
            dc_drain_current_at(&a, 10.0, 4.0, t),
            dc_drain_current_at(&e, 10.0, 4.0, t),
        );
        assert!(rel(ie, ia) < 1e-12, "bex at {t}");
    }
}

/// 3- and 4-node (bulk = source) forms plan identically.
#[test]
fn four_node_equals_three_node() {
    let m = model(&[("vto", 2.0), ("rd", 0.1), ("rs", 0.05), ("rb", 0.2)]);
    let (a, _) = plan_all(circuit(3, &[(&[1, 2, 3], m.clone())]), default_run()).unwrap();
    let (b, _) = plan_all(circuit(3, &[(&[1, 2, 3, 3], m)]), default_run()).unwrap();
    assert_eq!(a.cells, b.cells);
    assert_eq!(a.internals, b.internals);
}

/// `iexponent` (with the thermal network it belongs to) is accepted and changes nothing
/// on a 3- or 4-node instance: LTspice 17.2.4 gives bitwise equal results for .5, 2 and 4
/// (devprobe/vdmos_iexp_tran), so the plan and the DC drain current equal the same device
/// without it.
#[test]
fn iexponent_is_result_neutral() {
    let base = [
        ("vto", 2.0),
        ("kp", 50.0),
        ("rd", 1e-3),
        ("rs", 1e-3),
        ("rthetaja", 50.0),
        ("imult", 10.0),
        ("r1", 0.01),
        ("c1", 1e-6),
    ];
    let m0 = model(&base);
    for e in [0.5, 2.0, 4.0] {
        let mut p = base.to_vec();
        p.push(("iexponent", e));
        let m = model(&p);
        assert_eq!(plan_err(&[(&[1, 2, 0], m.clone())]), None);
        for nodes in [&[1u32, 2, 3][..], &[1, 2, 3, 3]] {
            let (a, _) = plan_all(circuit(3, &[(nodes, m0.clone())]), default_run()).unwrap();
            let (b, _) = plan_all(circuit(3, &[(nodes, m.clone())]), default_run()).unwrap();
            assert_eq!(a.cells, b.cells);
            assert_eq!(a.internals, b.internals);
        }
        assert_eq!(
            dc_drain_current(&m0, 5.0, 3.2).to_bits(),
            dc_drain_current(&m, 5.0, 3.2).to_bits()
        );
    }
    // numeric only, like the other thermal-network parameters
    let mut m = model(&base);
    m.params.push(Param {
        key: "iexponent".into(),
        value: Value::Str("x".into()),
    });
    assert!(plan_err(&[(&[1, 2, 0], m)]).is_some_and(|k| k.ends_with(":nonnumeric")));
}

#[test]
fn cgd_charge_function() {
    let c = circuit(
        3,
        &[(
            &[1, 2, 0],
            model(&[("cgdmax", 2e-9), ("cgdmin", 5e-11), ("a", 0.5)]),
        )],
    );
    let p = super::resolve(&c, 0, 27.0, 27.0, 1e-12).unwrap();
    // limits
    let (_, cp) = super::cgd_charge(&p, 200.0);
    let (_, cn) = super::cgd_charge(&p, -1e9);
    assert!((cp - 2e-9).abs() < 1e-20, "{cp}");
    assert!((cn - 5e-11).abs() < 1e-15, "{cn}");
    // q(0) = 0, continuity of C at 0, dq/dv = C
    assert_eq!(super::cgd_charge(&p, 0.0).0, 0.0);
    let (c0, c1) = (
        super::cgd_charge(&p, -1e-12).1,
        super::cgd_charge(&p, 1e-12).1,
    );
    assert!((c0 - c1).abs() < 1e-20);
    for v in [-30.0, -3.0, -0.2, 0.1, 1.0, 7.0, 40.0] {
        let h = 1e-5;
        let num = (super::cgd_charge(&p, v + h).0 - super::cgd_charge(&p, v - h).0) / (2.0 * h);
        let (_, c) = super::cgd_charge(&p, v);
        assert!((num - c).abs() <= 1e-7 * c, "v={v}: {num:e} vs {c:e}");
    }
    // the channel's softplus has the same derivative as its gm
    let c = circuit(
        3,
        &[(&[1, 2, 0], model(&[("vto", 2.0), ("ksubthres", 0.2)]))],
    );
    let p = super::resolve(&c, 0, 27.0, 27.0, 1e-12).unwrap();
    for (vgs, vds) in [(1.0, 3.0), (2.1, 0.05), (3.0, 0.5), (4.0, 5.0)] {
        let h = 1e-6;
        let ch = super::channel(&p, vgs, vds);
        let gm = (super::channel(&p, vgs + h, vds).cdrain
            - super::channel(&p, vgs - h, vds).cdrain)
            / (2.0 * h);
        let gds = (super::channel(&p, vgs, vds + h).cdrain
            - super::channel(&p, vgs, vds - h).cdrain)
            / (2.0 * h);
        assert!((gm - ch.gm).abs() <= 1e-6 * ch.gm.abs() + 1e-15);
        assert!((gds - ch.gds).abs() <= 1e-6 * ch.gds.abs() + 1e-15);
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

/// T0 and T1 (with exact skipping) produce identical stamps, decisions, states and statuses
/// over steps and Newton modes, for VDMOS variants (internal nodes, charges, pchan, ksubthres).
#[test]
fn t0_equals_t1_vdmos() {
    let caps: &[(&str, f64)] = &[
        ("vto", 2.0),
        ("kp", 6.0),
        ("cgs", 1e-9),
        ("cgdmax", 2e-9),
        ("cgdmin", 5e-11),
        ("a", 0.5),
        ("cjo", 3e-10),
        ("tt", 2e-8),
        ("is", 1e-12),
        ("rb", 0.1),
        ("bv", 30.0),
    ];
    let full: &[(&str, f64)] = &[
        ("vto", 1.5),
        ("kp", 3.0),
        ("lambda", 0.02),
        ("mtriode", 2.0),
        ("ksubthres", 0.1),
        ("rd", 0.1),
        ("rs", 0.05),
        ("rg", 2.0),
        ("rds", 1e4),
        ("cgdmax", 1e-9),
        ("cgdmin", 2e-11),
        ("a", 2.0),
        ("cjo", 1e-10),
    ];
    let mut pch = caps.to_vec();
    pch[0] = ("vto", -2.0);
    pch.push(("pchan", 1.0));
    let c = circuit(
        5,
        &[
            (&[1, 2, 0], model(caps)),
            (&[3, 4, 5], model(full)),
            (&[5, 2, 1, 1], model(&pch)),
            (&[4, 3, 0], model(&[])),
        ],
    );
    let mut a = Sim::new(&c, Phase::Tran, Tier::Ref);
    let mut b = Sim::new(&c, Phase::Tran, Tier::Fast);
    assert_eq!(a.plan.cells, b.plan.cells);
    assert_eq!(a.consts(), b.consts());
    let n = a.plan.n_unknowns();
    assert_eq!(
        n,
        6 + 5,
        "internal nodes: b' (dev 0), d' g' s' (dev 1), b' (dev 2)"
    );
    let mut r = Rng(0x9e37_79b9_7f4a_7c15);
    let mut t = 0.0;
    let mut skips = 0;
    for stepno in 0..60 {
        let h = 1e-8 * (1.0 + r.next());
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
                        0 => (r.next() - 0.5) * 30.0,
                        1 => 1.0 + 4.0 * r.next(),
                        _ => (r.next() - 0.6) * 2.0,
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
                lin_check: false,
            };
            let bits = |o: IterOut| {
                (
                    o.0.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
                    o.1,
                    o.2.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
                    o.3.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
                    o.4,
                )
            };
            let oa = bits(a.iter(Tier::Ref, &cx, &x));
            let ob = bits(b.iter(Tier::Fast, &cx, &x));
            assert_eq!(oa, ob, "step {stepno} iter {iter} {init:?}");
            assert!(oa.0.iter().all(|v| f64::from_bits(*v).is_finite()));
        }
        a.rotate();
        b.rotate();
    }
    assert!(skips > 50);
}

/// pchan mirror, `oneway` (no inverse-mode channel), metadata: LTspice probe vd_dc_pchan
/// (pchan gates at -4 V, nchan gates at +4 V).
#[test]
fn dc_pchan_oneway_meta_vs_ltspice() {
    let Some((names, rows)) = fixture("vd_dc_pchan") else {
        eprintln!("skip: fixture vd_dc_pchan not present");
        return;
    };
    let col = |n: &str| names.iter().position(|c| c == n).unwrap();
    let jd = col("v(d)");
    let base: &[(&str, f64)] = &[
        ("kp", 5.0),
        ("lambda", 0.01),
        ("is", 1e-12),
        ("rb", 0.1),
        ("bv", 2.5),
        ("rd", 0.1),
        ("rs", 0.05),
    ];
    let with = |extra: &[(&str, f64)]| {
        let mut v = base.to_vec();
        v.extend_from_slice(extra);
        model(&v)
    };
    let meta: &[(&str, f64)] = &[("vds", 30.0), ("ron", 0.05), ("qg", 1e-8)];
    let cases = [
        (1, -4.0, with(&[("pchan", 1.0), ("vto", -2.0)])),
        (
            2,
            -4.0,
            with(&[("pchan", 1.0), ("vto", -2.0), ("oneway", 1.0)]),
        ),
        (
            3,
            -4.0,
            with(&[&[("vto", -2.0), ("pchan", 1.0)], meta].concat()),
        ),
        (4, 4.0, with(&[("vto", 2.0)])),
        (
            5,
            4.0,
            with(&[&[("vto", 2.0), ("oneway", 1.0)], meta].concat()),
        ),
    ];
    // internal nodes d', s', b': 10 + 20 + 10 S
    let floor = 1e-12 * 40.0 + 1e-14;
    for (k, vg, m) in cases {
        let j = col(&format!("i(vm{k})"));
        let mut acc = fs_testkit::Worst::new();
        for row in &rows {
            let (vd, lt) = (row[jd], row[j]);
            let ours = dc_drain_current(&m, vd, vg);
            let err =
                fs_testkit::over_floor((ours - lt).abs(), floor) / fs_spec::fmax(lt.abs(), 1e-300);
            acc.add(err, (vd, ours, lt));
        }
        let (e, (vd, ours, lt)) = acc.result(&format!("vd_dc_pchan i(vm{k})"), 5);
        let worst = (e, vd, ours, lt);
        eprintln!("vd_dc_pchan i(vm{k}): worst rel err {:e}", worst.0);
        assert!(
            worst.0 <= 1e-8,
            "i(vm{k}): rel err {:e} at vd={}: ours {:e} LTspice {:e}",
            worst.0,
            worst.1,
            worst.2,
            worst.3
        );
    }
}

/// Temperature laws at 85 °C (Tnom 27 and 50): LTspice probe vd_dc_temp.
#[test]
fn dc_temperature_vs_ltspice() {
    let Some((names, rows)) = fixture("vd_dc_temp") else {
        eprintln!("skip: fixture vd_dc_temp not present");
        return;
    };
    let col = |n: &str| names.iter().position(|c| c == n).unwrap();
    let jd = col("v(d)");
    let ma: &[(&str, f64)] = &[("vto", 2.0), ("kp", 5.0)];
    let mb: &[(&str, f64)] = &[
        ("vto", 2.0),
        ("kp", 5.0),
        ("lambda", 0.01),
        ("is", 1e-12),
        ("n", 1.2),
        ("eg", 0.9),
        ("xti", 2.0),
        ("rd", 0.2),
        ("rs", 0.1),
        ("rb", 0.1),
        ("bv", 30.0),
        ("ksubthres", 0.1),
    ];
    let mc: &[(&str, f64)] = &[("vto", 2.0), ("kp", 5.0), ("tnom", 50.0), ("is", 1e-13)];
    let md: &[(&str, f64)] = &[
        ("vto", 1.5),
        ("kp", 8.0),
        ("rd", 0.5),
        ("rs", 0.2),
        ("is", 1e-14),
        ("cjo", 1e-9),
        ("vj", 0.7),
        ("m", 0.4),
    ];
    // (column, model, gate, internal-node conductance)
    type Case<'a> = (usize, &'a [(&'a str, f64)], f64, f64);
    let cases: [Case; 8] = [
        (1, ma, 4.0, 0.0),
        (2, mb, 4.0, 25.0),
        (3, mc, 4.0, 0.0),
        (4, md, 4.0, 7.0),
        (5, ma, 2.5, 0.0),
        (6, mb, 2.5, 25.0),
        (7, mc, 2.5, 0.0),
        (8, md, 2.5, 7.0),
    ];
    for (k, m, vg, gi) in cases {
        let md = model(m);
        let floor = 1e-12 * gi + 1e-14;
        let j = col(&format!("i(vm{k})"));
        let mut acc = fs_testkit::Worst::new();
        for row in &rows {
            let (vd, lt) = (row[jd], row[j]);
            let ours = dc_drain_current_at(&md, vd, vg, 85.0);
            let err =
                fs_testkit::over_floor((ours - lt).abs(), floor) / fs_spec::fmax(lt.abs(), 1e-300);
            acc.add(err, (vd, ours, lt));
        }
        let (e, (vd, ours, lt)) = acc.result(&format!("vd_dc_temp i(vm{k})"), 5);
        let worst = (e, vd, ours, lt);
        eprintln!("vd_dc_temp i(vm{k}): worst rel err {:e}", worst.0);
        assert!(
            worst.0 <= 1e-8,
            "i(vm{k}): rel err {:e} at vd={}: ours {:e} LTspice {:e}",
            worst.0,
            worst.1,
            worst.2,
            worst.3
        );
    }
}

/// Transfer characteristics incl. subthreshold (ksubthres 0.05 .. 0.5), depletion Vto < 0:
/// LTspice probe vd_dc_vgs (Vgs -2..6 V at Vds 0.1 and 5.1 V).
#[test]
fn dc_transfer_vs_ltspice() {
    check_dc(
        "vd_dc_vgs",
        Some("v(g)"),
        "vm",
        &[
            (1, &[("vto", 2.0), ("kp", 5.0)]),
            (
                2,
                &[
                    ("vto", 2.5),
                    ("kp", 8.0),
                    ("ksubthres", 0.2),
                    ("lambda", 0.01),
                ],
            ),
            (
                3,
                &[
                    ("vto", 1.2),
                    ("kp", 20.0),
                    ("ksubthres", 0.05),
                    ("mtriode", 1.5),
                ],
            ),
            (4, &[("vto", -1.0), ("kp", 1.0), ("lambda", 0.05)]),
            (
                5,
                &[
                    ("vto", 3.0),
                    ("kp", 50.0),
                    ("ksubthres", 0.5),
                    ("rs", 0.01),
                    ("rd", 0.02),
                ],
            ),
        ],
        1,
    );
}

/// 4-node form with bulk = source equals the 3-node form: LTspice probe vd_dc_4node.
#[test]
fn dc_four_node_vs_ltspice() {
    let m: &[(&str, f64)] = &[
        ("vto", 2.0),
        ("kp", 5.0),
        ("is", 1e-12),
        ("n", 1.2),
        ("rb", 0.2),
        ("rd", 0.1),
        ("rs", 0.05),
    ];
    check_dc("vd_dc_4node", Some("v(g)"), "vmd", &[(1, m), (2, m)], 1);
    if let Some((names, rows)) = fixture("vd_dc_4node") {
        let (a, b) = (
            names.iter().position(|c| c == "i(vmd1)").unwrap(),
            names.iter().position(|c| c == "i(vmd2)").unwrap(),
        );
        // LTspice: identical up to its Newton noise
        for r in &rows {
            assert!(
                (r[a] - r[b]).abs() <= 1e-9 * r[b].abs() + 4e-11,
                "{} vs {}",
                r[a],
                r[b]
            );
        }
    }
}

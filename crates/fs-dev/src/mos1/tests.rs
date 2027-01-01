//! Mos1 against LTspice 17.2.4 fixtures (tests/fixtures/ltspice/devprobe/m1_*.json) and T0 ≡ T1.

use fs_ir::{
    Circuit, InstFlags, InstKind, Instance, Method, Model, Param, Unknown, UnknownKind, Value,
};

use super::*;
use crate::api::{Class, Decisions, Init, IterCx, Mode, Phase, PhaseCx, States, StepCx, Tier};
use crate::testkit::{MockPlan, Target, default_run, plan_all};

fn num(k: &str, v: f64) -> Param {
    Param {
        key: k.into(),
        value: Value::Num(v),
    }
}

/// One MOSFET on nodes d=1 g=2 s=3 b=4.
fn circuit(ty: &str, mp: &[(&str, f64)], ip: &[(&str, f64)], m: f64, temp: f64) -> Circuit {
    let mut c = Circuit {
        temp,
        ..Default::default()
    };
    for (n, k) in [
        ("0", UnknownKind::Ground),
        ("d", UnknownKind::Node),
        ("g", UnknownKind::Node),
        ("s", UnknownKind::Node),
        ("b", UnknownKind::Node),
    ] {
        c.unknowns.push(Unknown {
            name: n.into(),
            kind: k,
        });
    }
    c.models.push(Model {
        name: "m".into(),
        type_name: ty.into(),
        params: mp.iter().map(|(k, v)| num(k, *v)).collect(),
        loc: None,
    });
    c.instances.push(Instance {
        name: "m1".into(),
        kind: InstKind::Mos1,
        terminals: vec![1, 2, 3, 4],
        branch: None,
        model: Some(0),
        params: ip.iter().map(|(k, v)| num(k, *v)).collect(),
        controls: vec![],
        source: None,
        laplace: None,
        m,
        temp: None,
        flags: InstFlags::default(),
        loc: None,
    });
    c
}

fn run_at(temp: f64) -> crate::api::RunCx {
    let mut r = default_run();
    r.temp = temp;
    r.reltol = 1e-9;
    // 1e-15: at vds ~ 3e-16 V the limited vds rounds to 0 (vgs - vgd), so tighter abstols
    // fail the device convergence test at the fixed point
    r.abstol = 1e-15;
    r
}

fn dc_step() -> StepCx {
    StepCx {
        run: default_run(),
        t: 0.0,
        h: 0.0,
        order: 1,
        method: Method::Trap,
        ag: [0.0; 7],
        delta_old: [0.0; 7],
        minbreak: 0.0,
        src_fact: 1.0,
        src_lt: false,
    }
}

/// Small dense solve (partial pivoting).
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

/// DC terminal currents (into d, g, s, b) of the planned device with its terminal voltages
/// fixed: Newton over the internal nodes through the real group stamps (Jct, Fix, Float).
fn dc_point(plan: &MockPlan, group: &mut Box<dyn Group>, v: [f64; 4]) -> [f64; 4] {
    dc_point_jac(plan, group, v).0
}

/// [`dc_point`] plus the dense Jacobian (all unknowns) of the converged load.
fn dc_point_jac(
    plan: &MockPlan,
    group: &mut Box<dyn Group>,
    v: [f64; 4],
) -> ([f64; 4], Vec<Vec<f64>>) {
    let n = plan.n_unknowns();
    let mut x = vec![0.0; n];
    x[1..5].copy_from_slice(&v);
    let mut s: Vec<Vec<f64>> = vec![vec![0.0; plan.n_states as usize]; 4];
    let mut cst = vec![0.0; plan.n_cells(Class::Const)];
    group.eval_const(&mut cst);
    let step = dc_step();
    let nd = plan.n_decisions as usize;
    let (mut bits, mut cross) = (vec![false; nd], vec![0.0; nd]);
    let mut a = vec![vec![0.0; n]; n];
    let mut rhs = vec![0.0; n];
    for k in 0..400 {
        let init = match k {
            0 => Init::Jct,
            1 => Init::Fix,
            _ => Init::Float,
        };
        let cx = IterCx {
            step: &step,
            mode: Mode {
                phase: Phase::DcOp,
                init,
            },
            iter: k + 1,
            lin_check: false,
        };
        let mut it = vec![0.0; plan.n_cells(Class::Iter)];
        let (s0, rest) = s.split_first_mut().unwrap();
        let mut st = States {
            s0,
            hist: [&rest[0], &rest[1], &rest[2]],
        };
        let status = group
            .eval_iter(
                Tier::Ref,
                &cx,
                &x,
                &mut st,
                &mut it,
                &mut Decisions {
                    bits: &mut bits,
                    cross: &mut cross,
                },
            )
            .unwrap();
        for r in a.iter_mut() {
            r.iter_mut().for_each(|v| *v = 0.0);
        }
        rhs.iter_mut().for_each(|v| *v = 0.0);
        for c in &plan.cells {
            let val = match c.class {
                Class::Const => cst[c.id as usize],
                Class::Iter => it[c.id as usize],
                Class::Step => 0.0,
            };
            match c.target {
                Target::Matrix(r, cc) => a[r as usize][cc as usize] += val,
                Target::Rhs(r) => rhs[r as usize] += val,
            }
        }
        let internal: Vec<usize> = (5..n).collect();
        let mut dx = 0.0f64;
        if !internal.is_empty() {
            let ai: Vec<Vec<f64>> = internal
                .iter()
                .map(|&r| internal.iter().map(|&c| a[r][c]).collect())
                .collect();
            let bi: Vec<f64> = internal
                .iter()
                .map(|&r| rhs[r] - (1..5).map(|c| a[r][c] * x[c]).sum::<f64>())
                .collect();
            let xi = solve(ai, bi);
            for (k, &r) in internal.iter().enumerate() {
                dx = fs_spec::fmax(dx, (xi[k] - x[r]).abs());
                x[r] = xi[k];
            }
        }
        if k >= 3 && status.noncon == 0 && status.convfail == 0 && dx < 1e-13 {
            let mut out = [0.0; 4];
            for (t, o) in out.iter_mut().enumerate() {
                let r = t + 1;
                *o = (0..n).map(|c| a[r][c] * x[c]).sum::<f64>() - rhs[r];
            }
            return (out, a);
        }
    }
    panic!("dc_point did not converge at {v:?}");
}

fn fixture(name: &str) -> Option<(Vec<String>, Vec<Vec<f64>>)> {
    let root = fs_spec::manifest_dir!().join("../../tests/fixtures");
    let p = root.join(format!("ltspice/devprobe/{name}.json"));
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

/// Terminal voltages (d, g, s, b) from a fixture row (given a column getter).
type Bias<'a> = &'a dyn Fn(&dyn Fn(&str) -> f64) -> [f64; 4];

struct Case<'a> {
    col: &'a str,
    ty: &'a str,
    mp: &'a [(&'a str, f64)],
    ip: &'a [(&'a str, f64)],
    m: f64,
    /// Terminal voltages (d, g, s, b) from a fixture row.
    v: Bias<'a>,
    /// Which terminal current the column holds (0 d, 1 g, 2 s, 3 b).
    term: usize,
    tol: f64,
}

/// Worst relative error (floor 1e-15 A) of the column over the fixture's rows.
fn check(name: &str, temp: f64, cases: &[Case]) {
    let Some((names, rows)) = fixture(name) else {
        eprintln!("skip {name}: fixture not present");
        return;
    };
    for c in cases {
        let ckt = circuit(c.ty, c.mp, c.ip, c.m, temp);
        let run = run_at(temp);
        let p = resolve(&ckt, 0, temp, 27.0).unwrap();
        let planned = if p.oxide_cap == 0.0 {
            let (plan, mut groups) = plan_all(ckt, run).unwrap();
            let mut g = groups.remove(0);
            g.begin_phase(&PhaseCx {
                phase: Phase::DcOp,
                tier: Tier::Ref,
                run,
            });
            Some((plan, g))
        } else {
            None
        };
        let mut planned = planned;
        let j = names
            .iter()
            .position(|n| n == c.col)
            .unwrap_or_else(|| panic!("{name}: no column {}", c.col));
        let colmax = rows
            .iter()
            .map(|r| r[j].abs())
            .filter(|v| *v <= 1e9)
            .fold(0.0, fs_spec::fmax);
        let floor = 1e-15 * fs_spec::fmax(1.0, colmax);
        let mut acc = fs_testkit::Worst::new();
        for (k, row) in rows.iter().enumerate() {
            if row[j].abs() > 1e9 {
                // LTspice continues junction exponentials linearly at huge currents (open item)
                continue;
            }
            let get = |n: &str| row[names.iter().position(|x| x == n).unwrap()];
            let v = (c.v)(&get);
            let ours = match &mut planned {
                Some((plan, g)) => dc_point(plan, g, v)[c.term],
                None => {
                    // no internal nodes: the scalar model directly (type frame)
                    let t = p.typ;
                    let (vgs, vds, vbs) = (t * (v[1] - v[2]), t * (v[0] - v[2]), t * (v[3] - v[2]));
                    let (id, cbd) = dc_currents(&p, 1e-12, vgs, vds, vbs);
                    match c.term {
                        0 => t * id,
                        3 => {
                            let (cbs, _) = junction(p.source_sat, p.vt, 1e-12 * p.m, vbs);
                            t * (cbd + cbs)
                        }
                        _ => unreachable!(),
                    }
                }
            };
            let lt = row[j];
            let e = fs_testkit::over_floor((ours - lt).abs(), floor) / (lt.abs() + 1e-30);
            acc.add(e, (k, ours, lt));
        }
        let (e, (k, ours, lt)) = acc.result(&format!("{name} {}", c.col), 3);
        let worst = (e, k, ours, lt);
        eprintln!(
            "{name} {}: worst rel err {:.3e} at row {} (ours {:e}, LTspice {:e})",
            c.col, worst.0, worst.1, worst.2, worst.3
        );
        assert!(
            worst.0 <= c.tol,
            "{name} {}: rel err {:e} at row {} ours {:e} LTspice {:e}",
            c.col,
            worst.0,
            worst.1,
            worst.2,
            worst.3
        );
    }
}

const MA: &[(&str, f64)] = &[("level", 1.0), ("vto", 0.8), ("kp", 50e-6)];
const MB: &[(&str, f64)] = &[("vto", 0.6), ("kp", 80e-6), ("lambda", 0.05)];
const MC: &[(&str, f64)] = &[
    ("level", 1.0),
    ("vto", 0.7),
    ("kp", 60e-6),
    ("gamma", 0.5),
    ("phi", 0.7),
    ("lambda", 0.02),
];
const MD: &[(&str, f64)] = &[
    ("level", 1.0),
    ("vto", 0.7),
    ("kp", 60e-6),
    ("rd", 20.0),
    ("rs", 10.0),
    ("lambda", 0.03),
];
const PA: &[(&str, f64)] = &[
    ("level", 1.0),
    ("vto", -0.9),
    ("kp", 25e-6),
    ("gamma", 0.4),
    ("lambda", 0.04),
];
const ME: &[(&str, f64)] = &[
    ("level", 1.0),
    ("tox", 20e-9),
    ("nsub", 1e16),
    ("uo", 500.0),
    ("lambda", 0.01),
];
const MF: &[(&str, f64)] = &[
    ("level", 1.0),
    ("tox", 30e-9),
    ("nsub", 3e15),
    ("nss", 1e10),
    ("tpg", -1.0),
    ("ld", 0.2e-6),
];
const LW: &[(&str, f64)] = &[("l", 2e-6), ("w", 20e-6)];

#[test]
fn mos1_id_vds_vs_ltspice() {
    let gnd = |g: &dyn Fn(&str) -> f64| [g("v(d)"), g("v(g)"), 0.0, 0.0];
    let body = |g: &dyn Fn(&str) -> f64| [g("v(d)"), g("v(g)"), 0.0, g("v(b)")];
    let pm = |g: &dyn Fn(&str) -> f64| [g("v(dn)"), g("v(gn)"), 0.0, g("v(bn)")];
    let t = 1e-9;
    check(
        "m1_dc_vds",
        27.0,
        &[
            Case {
                col: "id(m1)",
                ty: "nmos",
                mp: MA,
                ip: LW,
                m: 1.0,
                v: &gnd,
                term: 0,
                tol: t,
            },
            Case {
                col: "id(m2)",
                ty: "nmos",
                mp: MB,
                ip: &[("l", 1e-6), ("w", 10e-6)],
                m: 1.0,
                v: &gnd,
                term: 0,
                tol: t,
            },
            Case {
                col: "id(m3)",
                ty: "nmos",
                mp: MC,
                ip: LW,
                m: 1.0,
                v: &body,
                term: 0,
                tol: t,
            },
            Case {
                col: "id(m4)",
                ty: "nmos",
                mp: MD,
                ip: LW,
                m: 1.0,
                v: &gnd,
                term: 0,
                tol: 1e-8,
            },
            Case {
                col: "id(m5)",
                ty: "pmos",
                mp: PA,
                ip: LW,
                m: 1.0,
                v: &pm,
                term: 0,
                tol: t,
            },
            Case {
                col: "ib(m3)",
                ty: "nmos",
                mp: MC,
                ip: LW,
                m: 1.0,
                v: &body,
                term: 3,
                tol: t,
            },
            Case {
                col: "id(m6)",
                ty: "nmos",
                mp: ME,
                ip: &[],
                m: 1.0,
                v: &body,
                term: 0,
                tol: t,
            },
            Case {
                col: "id(m7)",
                ty: "nmos",
                mp: MF,
                ip: &[("l", 3e-6), ("w", 30e-6)],
                m: 1.0,
                v: &body,
                term: 0,
                tol: t,
            },
        ],
    );
}

#[test]
fn mos1_id_vgs_vs_ltspice() {
    let gnd = |g: &dyn Fn(&str) -> f64| [g("v(d)"), g("v(g)"), 0.0, 0.0];
    let rev = |g: &dyn Fn(&str) -> f64| [g("v(dn)"), g("v(g)"), 0.0, 0.0];
    let body = |g: &dyn Fn(&str) -> f64| [g("v(d)"), g("v(g)"), 0.0, g("v(b)")];
    let revb = |g: &dyn Fn(&str) -> f64| [g("v(dn)"), g("v(g)"), 0.0, g("v(b)")];
    let md: &[(&str, f64)] = &[
        ("level", 1.0),
        ("vto", 0.7),
        ("kp", 60e-6),
        ("rd", 20.0),
        ("rs", 10.0),
        ("lambda", 0.03),
        ("gamma", 0.3),
    ];
    let t = 1e-9;
    check(
        "m1_dc_vgs",
        27.0,
        &[
            Case {
                col: "id(m1)",
                ty: "nmos",
                mp: MA,
                ip: LW,
                m: 1.0,
                v: &gnd,
                term: 0,
                tol: t,
            },
            Case {
                col: "id(m2)",
                ty: "nmos",
                mp: MA,
                ip: LW,
                m: 1.0,
                v: &rev,
                term: 0,
                tol: t,
            },
            Case {
                col: "id(m3)",
                ty: "nmos",
                mp: MC,
                ip: LW,
                m: 1.0,
                v: &body,
                term: 0,
                tol: t,
            },
            Case {
                col: "id(m4)",
                ty: "nmos",
                mp: MC,
                ip: LW,
                m: 1.0,
                v: &revb,
                term: 0,
                tol: t,
            },
            Case {
                col: "id(m5)",
                ty: "nmos",
                mp: md,
                ip: LW,
                m: 1.0,
                v: &body,
                term: 0,
                tol: 1e-8,
            },
        ],
    );
}

#[test]
fn mos1_junctions_vs_ltspice() {
    let v = |g: &dyn Fn(&str) -> f64| [g("v(d)"), g("v(g)"), g("v(s)"), g("v(b)")];
    let ja: &[(&str, f64)] = &[("level", 1.0), ("vto", 0.8), ("kp", 50e-6), ("is", 1e-9)];
    let jb: &[(&str, f64)] = &[
        ("level", 1.0),
        ("vto", 0.8),
        ("kp", 50e-6),
        ("js", 1e-3),
        ("rsh", 50.0),
    ];
    let jc: &[(&str, f64)] = &[
        ("level", 1.0),
        ("vto", 0.8),
        ("kp", 50e-6),
        ("js", 1e-3),
        ("is", 1e-12),
        ("rd", 5.0),
        ("rs", 7.0),
    ];
    let ipb: &[(&str, f64)] = &[
        ("l", 2e-6),
        ("w", 20e-6),
        ("ad", 40e-12),
        ("as", 60e-12),
        ("nrd", 2.0),
        ("nrs", 3.0),
    ];
    let ipc: &[(&str, f64)] = &[("l", 2e-6), ("w", 20e-6), ("ad", 40e-12), ("as", 60e-12)];
    let t = 1e-9;
    check(
        "m1_jct",
        27.0,
        &[
            Case {
                col: "ib(m1)",
                ty: "nmos",
                mp: ja,
                ip: LW,
                m: 1.0,
                v: &v,
                term: 3,
                tol: t,
            },
            Case {
                col: "id(m1)",
                ty: "nmos",
                mp: ja,
                ip: LW,
                m: 1.0,
                v: &v,
                term: 0,
                tol: t,
            },
            Case {
                col: "ib(m2)",
                ty: "nmos",
                mp: jb,
                ip: ipb,
                m: 1.0,
                v: &v,
                term: 3,
                tol: t,
            },
            Case {
                col: "ib(m3)",
                ty: "nmos",
                mp: ja,
                ip: LW,
                m: 3.0,
                v: &v,
                term: 3,
                tol: t,
            },
            Case {
                col: "ib(m4)",
                ty: "nmos",
                mp: jc,
                ip: ipc,
                m: 1.0,
                v: &v,
                term: 3,
                tol: 1e-8,
            },
            Case {
                col: "is(m4)",
                ty: "nmos",
                mp: jc,
                ip: ipc,
                m: 1.0,
                v: &v,
                term: 2,
                tol: 1e-8,
            },
        ],
    );
}

#[test]
fn mos1_temperature_vs_ltspice() {
    let gnd = |g: &dyn Fn(&str) -> f64| [g("v(d)"), g("v(g)"), 0.0, 0.0];
    let body = |g: &dyn Fn(&str) -> f64| [g("v(d)"), g("v(g)"), 0.0, g("v(b)")];
    let mj: &[(&str, f64)] = &[
        ("level", 1.0),
        ("vto", 0.8),
        ("kp", 50e-6),
        ("is", 1e-9),
        ("tnom", 50.0),
    ];
    let t = 1e-9;
    check(
        "m1_temp",
        85.0,
        &[
            Case {
                col: "id(m1)",
                ty: "nmos",
                mp: MA,
                ip: LW,
                m: 1.0,
                v: &gnd,
                term: 0,
                tol: t,
            },
            Case {
                col: "id(m2)",
                ty: "nmos",
                mp: MC,
                ip: LW,
                m: 1.0,
                v: &body,
                term: 0,
                tol: t,
            },
            Case {
                col: "id(m3)",
                ty: "nmos",
                mp: ME,
                ip: LW,
                m: 1.0,
                v: &body,
                term: 0,
                tol: t,
            },
            Case {
                col: "id(m4)",
                ty: "nmos",
                mp: mj,
                ip: LW,
                m: 1.0,
                v: &body,
                term: 0,
                tol: t,
            },
            Case {
                col: "ib(m4)",
                ty: "nmos",
                mp: mj,
                ip: LW,
                m: 1.0,
                v: &body,
                term: 3,
                tol: t,
            },
        ],
    );
}

/// Instance `temp=0` at `.temp 85` (m1_temp M5).
#[test]
fn mos1_instance_temp_vs_ltspice() {
    let Some((names, rows)) = fixture("m1_temp") else {
        return;
    };
    let mut ckt = circuit("nmos", MC, LW, 1.0, 85.0);
    ckt.instances[0].temp = Some(0.0);
    let p = resolve(&ckt, 0, 85.0, 27.0).unwrap();
    let j = names.iter().position(|n| n == "id(m5)").unwrap();
    let mut acc = fs_testkit::Worst::new();
    for row in &rows {
        let g = |n: &str| row[names.iter().position(|x| x == n).unwrap()];
        let (id, _) = dc_currents(&p, 1e-12, g("v(g)"), g("v(d)"), g("v(b)"));
        // 1e-17 A absolute floor: rows at vds ~ 3e-16 V are LTspice sweep roundoff
        let e = fs_testkit::over_floor((id - row[j]).abs(), 1e-17) / (row[j].abs() + 1e-30);
        acc.add(e, ());
    }
    let worst = acc.result("m1_temp id(m5)", 3).0;
    eprintln!("m1_temp id(m5) (temp=0): worst rel err {worst:.3e}");
    assert!(worst < 1e-9, "{worst}");
}

// ------------------------------------------------------------------ T0 == T1

fn rng(s: &mut u64) -> f64 {
    *s ^= *s << 13;
    *s ^= *s >> 7;
    *s ^= *s << 17;
    (*s >> 11) as f64 / (1u64 << 53) as f64
}

/// T0 and T1 (exact skipping) produce identical stamps, decisions, states and statuses over
/// random iterates, Newton modes and transient steps (junction charges, Rd/Rs, pmos, reverse).
#[test]
fn mos1_t0_equals_t1() {
    t0_equals_t1(0.0, false);
}

/// [`mos1_t0_equals_t1`] with device bypass on (`RunCx::bypass`): iterates
/// that move within the bypass tolerance take the bypass in both tiers alike.
#[test]
fn mos1_t0_equals_t1_bypass() {
    t0_equals_t1(1.0, true);
}

/// A MOS1 group below `BYPASS_MIN_LANES` never bypasses.
#[test]
fn mos1_small_group_never_bypasses() {
    t0_equals_t1(1.0, false);
}

/// `fill`: copies of the devices fill the group up to `BYPASS_MIN_LANES` lanes.
fn t0_equals_t1(kappa: f64, fill: bool) {
    let mut c = circuit(
        "nmos",
        &[
            ("vto", 0.8),
            ("kp", 60e-6),
            ("gamma", 0.4),
            ("lambda", 0.03),
            ("rd", 5.0),
            ("rs", 3.0),
            ("cbd", 1e-12),
            ("cbs", 1.2e-12),
            ("cj", 1e-4),
            ("cjsw", 1e-10),
            ("mjsw", 0.33),
            ("is", 1e-12),
        ],
        &[("l", 2e-6), ("w", 20e-6), ("pd", 1e-4), ("ps", 1e-4)],
        2.0,
        27.0,
    );
    // second device: pmos without resistances sharing the nodes in another order
    c.models.push(Model {
        name: "p".into(),
        type_name: "pmos".into(),
        params: [
            ("vto", -0.7),
            ("kp", 25e-6),
            ("lambda", 0.05),
            ("cbd", 2e-12),
        ]
        .iter()
        .map(|(k, v)| num(k, *v))
        .collect(),
        loc: None,
    });
    let mut i2 = c.instances[0].clone();
    i2.name = "m2".into();
    i2.model = Some(1);
    i2.terminals = vec![3, 2, 1, 4];
    i2.params = vec![];
    i2.m = 1.0;
    c.instances.push(i2.clone());
    // third and fourth devices: intrinsic (TOX) charges, nmos with Rs and pmos, bulk on
    // a driven node (vbs of both signs)
    for (k, (ty, card)) in [
        (
            "nmos",
            &[
                ("vto", 0.7),
                ("kp", 80e-6),
                ("tox", 20e-9),
                ("phi", 0.65),
                ("rs", 2.0),
            ][..],
        ),
        ("pmos", &[("vto", -0.6), ("tox", 30e-9), ("ld", 0.2e-6)][..]),
    ]
    .into_iter()
    .enumerate()
    {
        c.models.push(Model {
            name: format!("t{k}"),
            type_name: ty.into(),
            params: card.iter().map(|(k, v)| num(k, *v)).collect(),
            loc: None,
        });
        let mut i3 = i2.clone();
        i3.name = format!("m{}", 3 + k).into();
        i3.model = Some(c.models.len() as u32 - 1);
        i3.terminals = if k == 0 {
            vec![1, 2, 4, 3]
        } else {
            vec![4, 3, 1, 2]
        };
        i3.params = vec![num("l", 2e-6), num("w", 30e-6)];
        c.instances.push(i3);
    }
    // level 17: the gate-drain charge
    c.models.push(Model {
        name: "l17".into(),
        type_name: "pmos".into(),
        params: L17
            .iter()
            .chain(&[("vto", -0.7), ("kp", 2e-3), ("rd", 2.0), ("cbd", 1e-12)])
            .map(|(k, v)| num(k, *v))
            .collect(),
        loc: None,
    });
    let mut i5 = i2.clone();
    i5.name = "m5".into();
    i5.model = Some(c.models.len() as u32 - 1);
    c.instances.push(i5);
    if fill {
        let base = c.instances.clone();
        let mut k = 0;
        while c.instances.len() < fs_spec::guards::BYPASS_MIN_LANES {
            let mut i = base[k % base.len()].clone();
            i.name = format!("mc{k}").into();
            c.instances.push(i);
            k += 1;
        }
    }
    let mut run = default_run();
    run.bypass_mos1 = kappa;
    let (pa, mut ga) = plan_all(c.clone(), run).unwrap();
    let (pb, mut gb) = plan_all(c, run).unwrap();
    assert_eq!(pa.cells, pb.cells);
    let n = pa.n_unknowns();
    let ns = pa.n_states as usize;
    let mut sa = vec![vec![0.0; ns]; 4];
    let mut sb = vec![vec![0.0; ns]; 4];
    // ITER cells and decisions persist between iterations as in the core (T1 leaves them
    // untouched on an exact-skip hit)
    let nd0 = pa.n_decisions as usize;
    let mut bufs = [
        (
            vec![f64::NAN; pa.n_cells(Class::Iter)],
            vec![false; nd0],
            vec![0.0; nd0],
        ),
        (
            vec![f64::NAN; pb.n_cells(Class::Iter)],
            vec![false; nd0],
            vec![0.0; nd0],
        ),
    ];
    for (gs, tier) in [(&mut ga, Tier::Ref), (&mut gb, Tier::Fast)] {
        for g in gs.iter_mut() {
            g.begin_phase(&PhaseCx {
                phase: Phase::Tran,
                tier,
                run,
            });
        }
    }
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut x = vec![0.0; n];
    let mut skips = 0;
    let mut t = 0.0;
    for stepno in 0..50 {
        let h = 1e-8 * (1.0 + rng(&mut seed));
        t += h;
        let mut ag = [0.0; 7];
        ag[0] = 2.0 / h;
        ag[1] = 1.0;
        let mut dold = [0.0; 7];
        dold[0] = h;
        dold[1] = 0.9 * h;
        dold[2] = 1.2 * h;
        let step = StepCx {
            run,
            t,
            h,
            order: 2,
            method: Method::Trap,
            ag,
            delta_old: dold,
            minbreak: 1e-15,
            src_fact: 1.0,
            src_lt: false,
        };
        for iter in 0..8u32 {
            let init = match (stepno, iter) {
                (0, 0) => Init::Jct,
                (0, 1) => Init::Fix,
                (_, 0) => Init::Pred,
                _ => Init::Float,
            };
            if iter < 3 || rng(&mut seed) < 0.4 {
                for v in x.iter_mut().skip(1) {
                    *v = (rng(&mut seed) - 0.4) * 6.0;
                }
            } else if kappa > 0.0 && rng(&mut seed) < 0.5 {
                // a move within the bypass tolerance (most lanes), or just above it
                let r = if rng(&mut seed) < 0.8 { 1e-8 } else { 3e-3 };
                for v in x.iter_mut().skip(1) {
                    *v += r * (rng(&mut seed) - 0.5) * v.abs();
                }
            } else {
                skips += 1;
            }
            let cx = IterCx {
                step: &step,
                mode: Mode {
                    phase: Phase::Tran,
                    init,
                },
                iter: iter + 1,
                lin_check: false,
            };
            let mut outs = Vec::new();
            let [ba, bb] = &mut bufs;
            for (gs, ss, tier, buf) in [
                (&mut ga, &mut sa, Tier::Ref, ba),
                (&mut gb, &mut sb, Tier::Fast, bb),
            ] {
                let (it, bits, cross) = (&mut buf.0, &mut buf.1, &mut buf.2);
                let (s0, rest) = ss.split_first_mut().unwrap();
                let mut st = States {
                    s0,
                    hist: [&rest[0], &rest[1], &rest[2]],
                };
                let mut stat = Vec::new();
                for g in gs.iter_mut() {
                    stat.push(
                        g.eval_iter(
                            tier,
                            &cx,
                            &x,
                            &mut st,
                            it,
                            &mut Decisions {
                                bits: &mut *bits,
                                cross: &mut *cross,
                            },
                        )
                        .unwrap(),
                    );
                }
                outs.push((
                    it[1..].iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
                    bits.clone(),
                    cross.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
                    st.s0.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
                    stat,
                ));
            }
            assert_eq!(outs[0], outs[1], "step {stepno} iter {iter} {init:?}");
        }
        for ss in [&mut sa, &mut sb] {
            let s0 = ss[0].clone();
            ss.rotate_right(1);
            ss[1] = s0.clone();
            ss[0] = s0;
        }
    }
    assert!(skips > 15, "{skips}");
    if kappa > 0.0 {
        let count = |gs: &Vec<Box<dyn Group>>| {
            let mut n = [0u64; 2];
            for g in gs.iter() {
                g.diagnostics(&mut |d| match d.key {
                    "fs:bypass:MOS1:bypassed" => n[0] += d.count,
                    "fs:bypass:MOS1:evaluated" => n[1] += d.count,
                    _ => {}
                });
            }
            n
        };
        let (na, nb) = (count(&ga), count(&gb));
        if !fill {
            assert_eq!(
                na[0] + nb[0],
                0,
                "a group below BYPASS_MIN_LANES bypassed: {na:?} {nb:?}"
            );
            return;
        }
        assert!(na[0] > 20 && na[1] > 20, "{na:?}");
        assert!(nb[0] <= na[0] && nb[0] > 0, "{na:?} {nb:?}");
    }
}

/// LTspice NRD/NRS default 0 (deviation 8): RSH without NRD/NRS adds no drain/source resistance;
/// explicit squares do (probe, LTspice 17.2.4: Id(M2) = Id(M1) with RSH 80 alone, Id(M3) lower
/// with nrd = nrs = 1). An explicit RD/RS still wins over RSH.
#[test]
fn mos1_rsh_needs_squares() {
    let mp: &[(&str, f64)] = &[("vto", 0.5), ("kp", 70e-6), ("rsh", 80.0)];
    let g = |ip: &[(&str, f64)], mp: &[(&str, f64)]| {
        let p = resolve(&circuit("nmos", mp, ip, 1.0, 27.0), 0, 27.0, 27.0).unwrap();
        (p.gdrain, p.gsource)
    };
    assert_eq!(g(LW, mp), (0.0, 0.0));
    let sq: &[(&str, f64)] = &[("l", 2e-6), ("w", 20e-6), ("nrd", 1.0), ("nrs", 2.0)];
    assert_eq!(g(sq, mp), (1.0 / 80.0, 1.0 / 160.0));
    let rd: &[(&str, f64)] = &[("vto", 0.5), ("kp", 70e-6), ("rsh", 80.0), ("rd", 5.0)];
    assert_eq!(g(LW, rd), (1.0 / 5.0, 0.0));
}

/// RDS (LTspice probes m1_rds): `M/RDS` between d' and s', none for RDS = 0,
/// negative honoured, no temperature dependence.
#[test]
fn mos1_rds_conductance() {
    let g = |rds: Option<f64>, m: f64, t: f64| {
        let mut mp = vec![("vto", 0.8), ("kp", 50e-6)];
        if let Some(r) = rds {
            mp.push(("rds", r));
        }
        resolve(&circuit("nmos", &mp, LW, m, t), 0, t, 27.0)
            .unwrap()
            .grds
    };
    assert_eq!(g(None, 1.0, 27.0), 0.0);
    assert_eq!(g(Some(0.0), 1.0, 27.0), 0.0);
    assert_eq!(g(Some(1e3), 1.0, 27.0), 1e-3);
    assert_eq!(g(Some(1e3), 2.0, 27.0), 2e-3);
    assert_eq!(g(Some(-1e3), 1.0, 27.0), -1e-3);
    assert_eq!(g(Some(1e3), 1.0, 100.0), 1e-3);
}

/// Gate-drain values of the level 17 tests.
const L17: &[(&str, f64)] = &[
    ("level", 17.0),
    ("cgdmax", 1.5e-9),
    ("cgdmin", 40e-12),
    ("xg1cgd", 0.1),
    ("xg2cgd", 0.45),
    ("vtcgd", 1.2),
];

/// Level 17: charge from VTCGD and capacitance at `v` against a numerical integral of the published
/// formula (Gauss, 20000 intervals, Python).
#[test]
fn mos17_gate_drain_charge() {
    let p = resolve(&circuit("nmos", L17, &[], 1.0, 27.0), 0, 27.0, 27.0).unwrap();
    let gd = p.gd.unwrap();
    for (v, q, c) in [
        (-60.0, -6.668727488987795e-09, 5.5267293884876436e-11),
        (-25.0, -4.475213712775642e-09, 7.575833922631268e-11),
        (-10.0, -3.0763485740116664e-09, 1.2424041731117408e-10),
        (-3.0, -1.877208562215662e-09, 2.5742392866606425e-10),
        (0.0, -7.76973571742352e-10, 5.351118972032632e-10),
        (1.2, 0.0, 7.7e-10),
        (2.0, 6.829348646181275e-10, 9.339742093410631e-10),
        (10.0, 1.0799309234484628e-08, 1.3927087908945241e-09),
        (20.0, 2.5084084163652475e-08, 1.4500470072726675e-09),
    ] {
        let (gq, gc) = gd.charge(v);
        assert!((gq - q).abs() <= 1e-12 * q.abs(), "{v}: {gq} {q}");
        assert!((gc - c).abs() <= 1e-13 * c, "{v}: {gc} {c}");
    }
    // the node charges: g and d' only, their sum 0; pinned to the capacitance matrix
    let (q, c) = intrinsic_charges(&p, 1.0, 3.0, 13.0, 0.5, -12.5);
    assert_eq!(q[G] + q[DP], 0.0);
    assert_eq!((q[SP], q[B]), (0.0, 0.0));
    assert!(c.iter().all(|r| r.iter().sum::<f64>() == 0.0));
}

/// Level 17: values are absolute (no W/L), M scales them, RD follows TC1RD and TC2RD; words of the
/// geometry are refused.
#[test]
fn mos17_values_and_declines() {
    let mut mp = L17.to_vec();
    mp.extend([
        ("kp", 12.0),
        ("cgso", 6e-10),
        ("cj", 3e-10),
        ("rd", 0.05),
        ("tc1rd", 0.008),
        ("tc2rd", 2e-5),
    ]);
    let p = resolve(&circuit("nmos", &mp, &[], 2.0, 27.0), 0, 27.0, 27.0).unwrap();
    assert_eq!((p.beta, p.cgso, p.gdrain), (24.0, 12e-10, 2.0 / 0.05));
    assert!((p.cbd - 6e-10).abs() < 1e-22 && (p.cbs - 6e-10).abs() < 1e-22);
    assert_eq!(p.gd.unwrap().cmax, 3e-9);
    let p = resolve(&circuit("nmos", &mp, &[], 1.0, 127.0), 0, 127.0, 27.0).unwrap();
    // 0.05 (1 + 0.8 + 0.2)
    assert!((1.0 / p.gdrain - 0.1).abs() < 1e-14);
    let key = |mp: &[(&str, f64)], ip: &[(&str, f64)]| {
        let c = circuit("nmos", mp, ip, 1.0, 27.0);
        plan_all(c, default_run()).err().unwrap().key
    };
    assert_eq!(key(L17, &[("w", 1e-3)]), "lt:inst:MOS17:w");
    assert_eq!(
        key(&[("level", 17.0), ("tox", 1e-7)], &[]),
        "lt:model:MOS17:param:tox"
    );
    assert_eq!(
        key(&[("level", 17.0), ("cgdmin", -1e-12)], &[]),
        "lt:model:MOS17:value:cgdmin"
    );
    assert_eq!(
        key(&[("level", 1.0), ("cgdmax", 1e-9)], &[]),
        "lt:model:MOS1:param:cgdmax"
    );
}

#[test]
fn mos1_declines() {
    let c = circuit("nmos", &[("vto", 1.0), ("wat", 1.0)], &[], 1.0, 27.0);
    let e = plan_all(c, default_run()).err().unwrap();
    assert_eq!(e.key, "lt:model:MOS1:param:wat");
    let c = circuit("nmos", &[("vto", 1.0)], &[("bogus", 1.0)], 1.0, 27.0);
    let e = plan_all(c, default_run()).err().unwrap();
    assert_eq!(e.key, "lt:inst:MOS1:bogus");
}

/// Small-signal conductances at the OP against LTspice's AC analysis at 1 Hz (m1_ac; the real
/// parts are the DC Jacobian): gm (saturation, triode, reverse mode, cutoff), gds, gmbs and the
/// bulk junction conductances, through the group's real stamps. The model card without TOX and
/// overlaps (they only add imaginary parts; vto and kp are given, so DC is unchanged).
#[test]
fn mos1_small_signal_vs_ltspice() {
    let root = fs_spec::manifest_dir!().join("../../tests/fixtures");
    let Ok(text) = std::fs::read_to_string(root.join("ltspice/devprobe/m1_ac.json")) else {
        return;
    };
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    let names: Vec<&str> = v["names"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n.as_str().unwrap())
        .collect();
    // AC fixture rows hold [re, im] pairs; row 0 is 1 Hz
    let re = |c: &str| {
        let j = names.iter().position(|n| *n == c).unwrap();
        v["rows"][0][j][0].as_f64().unwrap()
    };
    let mt: &[(&str, f64)] = &[
        ("level", 1.0),
        ("vto", 0.8),
        ("kp", 60e-6),
        ("gamma", 0.4),
        ("phi", 0.65),
        ("lambda", 0.03),
        ("cj", 2e-4),
        ("cjsw", 1e-9),
        ("mj", 0.45),
        ("mjsw", 0.3),
        ("pb", 0.75),
    ];
    let ip: &[(&str, f64)] = &[
        ("l", 2e-6),
        ("w", 50e-6),
        ("ad", 100e-12),
        ("as", 100e-12),
        ("pd", 60e-6),
        ("ps", 60e-6),
    ];
    // (d, g, s, b) bias, ac terminal (0 d, 1 g, 3 b), measured source currents per terminal
    type AcCase<'a> = ([f64; 4], usize, &'a [(&'a str, usize)]);
    let cases: &[AcCase] = &[
        ([4.0, 2.0, 0.0, -1.0], 1, &[("i(vd1)", 0)]),
        ([0.3, 2.5, 0.0, -1.0], 1, &[("i(vd2)", 0)]),
        ([3.0, 2.0, 0.0, -1.0], 0, &[("i(vd3)", 0)]),
        ([-0.4, 1.8, 0.0, -1.0], 1, &[("i(vd4)", 0)]),
        ([2.0, 0.2, 0.0, -1.0], 1, &[("i(vd5)", 0)]),
        ([2.0, 2.0, 0.0, -1.0], 3, &[("i(vd6)", 0), ("i(vb6)", 3)]),
    ];
    let run = run_at(27.0);
    let mut worst = fs_testkit::Worst::new();
    for (bias, ac, meas) in cases {
        let ckt = circuit("nmos", mt, ip, 1.0, 27.0);
        let (plan, mut groups) = plan_all(ckt, run).unwrap();
        let mut g = groups.remove(0);
        g.begin_phase(&PhaseCx {
            phase: Phase::DcOp,
            tier: Tier::Ref,
            run,
        });
        let (_, a) = dc_point_jac(&plan, &mut g, *bias);
        for &(col, term) in *meas {
            // LTspice's source current flows into its + terminal: minus the device current
            let mut ours = -a[term + 1][ac + 1];
            if term == 0 && *ac == 0 {
                // LTspice's AC matrix omits the drain-source gmin it applies in DC
                ours += run.gmin;
            }
            let lt = re(col);
            let e = (ours - lt).abs() / (lt.abs() + 1e-15);
            eprintln!("m1_ac {col}: ours {ours:e} LTspice {lt:e} rel {e:.2e}");
            worst.add(e, col);
        }
    }
    let worst = worst.result("m1_ac", 1).0;
    assert!(worst < 1e-9, "{worst:e}");
}

// ------------------------------------------------------------------ intrinsic charges (TOX)

/// AC fixture: (names, rows of (re, im) per column).
type AcFixture = (Vec<String>, Vec<Vec<(f64, f64)>>);

fn fixture_ac(name: &str) -> Option<AcFixture> {
    let root = fs_spec::manifest_dir!().join("../../tests/fixtures");
    let p = root.join(format!("ltspice/devprobe/{name}.json"));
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
                    .map(|x| (x[0].as_f64().unwrap(), x[1].as_f64().unwrap()))
                    .collect()
            })
            .collect();
        Some((names, rows))
    })
}

/// LTspice's small-signal intrinsic capacitance matrix `C[t][j] = dQ_t/dV_j` over terminals
/// (d, g, s, b) (no Rd/Rs) from [`intrinsic`], with LTspice's AC convention for the vbs column
/// ([`Intrinsic::d_vbs_ac`]).
#[allow(clippy::needless_range_loop)]
fn lt_cap_matrix(p: &Mos1Params, v: [f64; 4]) -> [[f64; 4]; 4] {
    let t = p.typ;
    let (vd, vg, vs, vb) = (t * v[0], t * v[1], t * v[2], t * v[3]);
    let (vgs, vds, vbs) = (vg - vs, vd - vs, vb - vs);
    let fwd = vds >= 0.0;
    let ic = if fwd {
        intrinsic(p.tphi, vgs, vds, vbs)
    } else {
        intrinsic(p.tphi, vgs - vds, -vds, vbs - vds)
    };
    let (xd, xs) = if fwd { (0, 2) } else { (2, 0) };
    let mut c = [[0.0f64; 4]; 4];
    for (row, k) in [(1, 0), (3, 1), (xd, 2)] {
        c[row][1] = ic.d[k][0];
        c[row][xd] = ic.d[k][1];
        c[row][3] = ic.d_vbs_ac[k];
        c[row][xs] = -(c[row][1] + c[row][xd] + c[row][3]);
    }
    for col in 0..4 {
        c[xs][col] = -(c[1][col] + c[3][col] + c[xd][col]);
    }
    for r in c.iter_mut() {
        for x in r.iter_mut() {
            *x *= p.oxide_cap;
        }
    }
    c
}

/// One instance of an AC capacitance probe: model card, instance parameters, `.temp`,
/// instance `temp=`, bias (d, g, s, b) from the stepped value, AC terminal (0 d, 1 g, 2 s, 3 b).
#[derive(Clone, Copy)]
struct CvCase<'a> {
    inst: &'a str,
    ty: &'a str,
    mp: &'a [(&'a str, f64)],
    ip: &'a [(&'a str, f64)],
    m: f64,
    temp: f64,
    itemp: Option<f64>,
    bias: &'a dyn Fn(f64) -> [f64; 4],
    ac: usize,
}

/// Worst |ours - LTspice| / (Cox·W·Leff·M) over the imaginary parts (w = 1e6) of the four
/// terminal currents of every case and step row.
fn check_cv(name: &str, cases: &[CvCase]) -> Option<f64> {
    let (names, rows) = fixture_ac(name)?;
    let w = 1e6;
    let mut worst = 0.0f64;
    for c in cases {
        let mut ckt = circuit(c.ty, c.mp, c.ip, c.m, c.temp);
        ckt.instances[0].temp = c.itemp;
        let p = resolve(&ckt, 0, c.temp, 27.0).unwrap();
        let mut acc = fs_testkit::Worst::new();
        for row in &rows {
            let sv = row[0].0;
            let v = (c.bias)(sv);
            // the stepped value is LTspice's printed step (its own accumulation may differ in
            // the last bits): skip rows sitting on the accumulation boundary vgb = VFB, where
            // the region choice is decided by rounding (m1_cv4 m9 at vg = -1.0000000000000009)
            if (p.typ * (v[1] - v[3]) - QM_VFB).abs() < 1e-9 {
                continue;
            }
            let cm = lt_cap_matrix(&p, v);
            for (t, tn) in ["d", "g", "s", "b"].iter().enumerate() {
                let col = format!("i{tn}({})", c.inst);
                let j = names.iter().position(|n| *n == col).unwrap();
                let meas = row[j].1 / w;
                let e = (meas - cm[t][c.ac]).abs() / p.oxide_cap;
                acc.add(e, (sv, t));
            }
        }
        let (e, (sv, t)) = acc.result(&format!("{name} {}", c.inst), 4);
        let wc = (e, sv, t);
        eprintln!(
            "{name} {}: worst {:.2e} of Cox at step {} terminal {}",
            c.inst, wc.0, wc.1, wc.2
        );
        worst = fs_testkit::nan_max(worst, wc.0);
    }
    Some(worst)
}

const MT: &[(&str, f64)] = &[
    ("level", 1.0),
    ("vto", 1.0),
    ("kp", 50e-6),
    ("gamma", 0.5),
    ("phi", 0.7),
    ("tox", 20e-9),
];
const L10: &[(&str, f64)] = &[("l", 10e-6), ("w", 10e-6)];

fn bias_g05(g: f64) -> [f64; 4] {
    [0.5, g, 0.0, 0.0]
}

fn cv(inst: &'static str, mp: &'static [(&'static str, f64)], ac: usize) -> CvCase<'static> {
    CvCase {
        inst,
        ty: "nmos",
        mp,
        ip: L10,
        m: 1.0,
        temp: 27.0,
        itemp: None,
        bias: &bias_g05,
        ac,
    }
}

/// The intrinsic capacitances (all four rows, AC on every terminal) against LTspice's AC
/// analysis on the C-V probes m1_cv .. m1_cv6 and m1_alpha: gate-voltage sweeps (accumulation,
/// depletion, triode, saturation), drain sweeps through reverse mode, vbs from -2 to +1 V,
/// PHI 0.3 .. 1.2, VTO/GAMMA/KP/UO/NSUB/TOX/LD/W/L/M variants, pmos, `.temp 85`, TNOM 50 and
/// instance `temp=0`.
#[test]
fn mos1_intrinsic_caps_vs_ltspice() {
    let mut worst = 0.0f64;
    let mut seen = 0usize;
    let mut run = |name: &str, cases: &[CvCase]| {
        if let Some(w) = check_cv(name, cases) {
            worst = fs_testkit::nan_max(worst, w);
            seen += 1;
        }
    };
    let b3 = |g: f64| [3.0, g, 0.0, 0.0];
    run(
        "m1_cv",
        &[
            cv("ma", MT, 1),
            CvCase {
                bias: &b3,
                ..cv("mb", MT, 1)
            },
            cv("mc", MT, 0),
            CvCase {
                bias: &b3,
                ..cv("md", MT, 0)
            },
        ],
    );
    const M2: &[(&str, f64)] = &[
        ("vto", 2.0),
        ("kp", 50e-6),
        ("gamma", 0.5),
        ("phi", 0.7),
        ("tox", 20e-9),
    ];
    const M3: &[(&str, f64)] = &[
        ("vto", 1.0),
        ("kp", 50e-6),
        ("gamma", 0.0),
        ("phi", 0.7),
        ("tox", 20e-9),
    ];
    const M4: &[(&str, f64)] = &[
        ("vto", 1.0),
        ("kp", 50e-6),
        ("gamma", 0.5),
        ("phi", 0.4),
        ("tox", 20e-9),
    ];
    run(
        "m1_cv2",
        &[
            cv("mt", MT, 1),
            cv("mu", M2, 1),
            cv("mv", M3, 1),
            cv("mw", M4, 1),
        ],
    );
    const MX: &[(&str, f64)] = &[
        ("vto", 1.0),
        ("kp", 50e-6),
        ("gamma", 0.5),
        ("phi", 0.7),
        ("tox", 40e-9),
    ];
    const MN: &[(&str, f64)] = &[
        ("vto", 1.0),
        ("kp", 50e-6),
        ("gamma", 0.5),
        ("phi", 0.7),
        ("tox", 20e-9),
        ("nsub", 1e16),
    ];
    const ML: &[(&str, f64)] = &[
        ("vto", 1.0),
        ("kp", 50e-6),
        ("gamma", 0.5),
        ("phi", 0.7),
        ("tox", 20e-9),
        ("ld", 1e-6),
    ];
    const MK: &[(&str, f64)] = &[
        ("vto", 1.0),
        ("kp", 200e-6),
        ("gamma", 0.5),
        ("phi", 0.7),
        ("tox", 20e-9),
        ("uo", 300.0),
    ];
    let vbm1 = |g: f64| [0.5, g, 0.0, -1.0];
    run(
        "m1_cv3",
        &[
            cv("m1", MT, 1),
            cv("m2", MX, 1),
            cv("m3", MN, 1),
            CvCase {
                bias: &vbm1,
                ..cv("m4", MT, 1)
            },
            CvCase {
                ip: &[("l", 20e-6), ("w", 5e-6)],
                ..cv("m5", MT, 1)
            },
            cv("m6", ML, 1),
            cv("m7", MK, 1),
        ],
    );
    // m1_alpha: saturation (vg 2, vd 5) on a PHI x VBS grid, one AC point
    let cards: Vec<Vec<(&str, f64)>> = [0.3, 0.5, 0.7, 0.9, 1.2]
        .iter()
        .map(|&ph| vec![("vto", 1.0), ("kp", 50e-6), ("phi", ph), ("tox", 20e-9)])
        .collect();
    let names: Vec<String> = (1..=20).map(|k| format!("m{k}")).collect();
    type BiasFn = Box<dyn Fn(f64) -> [f64; 4]>;
    let biases: Vec<BiasFn> = (0..20)
        .map(|k| {
            let vb = [0.0, -0.5, -1.0, -2.0][k % 4];
            Box::new(move |_: f64| [5.0, 2.0, 0.0, vb]) as BiasFn
        })
        .collect();
    let alpha: Vec<CvCase> = (0..20)
        .map(|k| CvCase {
            inst: &names[k],
            mp: &cards[k / 4],
            bias: &*biases[k],
            ..cv("", MT, 1)
        })
        .collect();
    run("m1_alpha", &alpha);
    // m1_cv4: vbs > 0 (clamped Vpb), reverse mode with AC on every terminal, pmos, M, vds = 0
    const PT: &[(&str, f64)] = &[
        ("vto", -1.0),
        ("kp", 50e-6),
        ("gamma", 0.5),
        ("phi", 0.7),
        ("tox", 20e-9),
    ];
    let b1 = |g: f64| [0.5, g, 0.0, 0.3];
    let b2 = |g: f64| [0.5, g, 0.0, 0.6];
    let b3c = |g: f64| [0.5, g, 0.0, 1.0];
    let b4 = |g: f64| [3.0, g, 0.0, 0.3];
    let r05 = |g: f64| [-0.5, g, 0.0, 0.0];
    let r3 = |g: f64| [-3.0, g, 0.0, 0.0];
    let f0 = |g: f64| [0.0, g, 0.0, 0.0];
    let pm = |g: f64| [-0.5, -g, 0.0, 0.0];
    run(
        "m1_cv4",
        &[
            CvCase {
                bias: &b1,
                ..cv("m1", MT, 1)
            },
            CvCase {
                bias: &b2,
                ..cv("m2", MT, 1)
            },
            CvCase {
                bias: &b3c,
                ..cv("m3", MT, 1)
            },
            CvCase {
                bias: &b4,
                ..cv("m4", MT, 1)
            },
            CvCase {
                bias: &r05,
                ..cv("m5", MT, 1)
            },
            CvCase {
                bias: &r05,
                ..cv("m6", MT, 0)
            },
            CvCase {
                bias: &r05,
                ..cv("m7", MT, 2)
            },
            CvCase {
                bias: &r05,
                ..cv("m8", MT, 3)
            },
            CvCase {
                bias: &r3,
                ..cv("m9", MT, 1)
            },
            cv("m10", MT, 2),
            cv("m11", MT, 3),
            CvCase {
                ty: "pmos",
                bias: &pm,
                ..cv("m12", PT, 1)
            },
            CvCase {
                ty: "pmos",
                bias: &pm,
                ..cv("m13", PT, 0)
            },
            CvCase {
                m: 3.0,
                ..cv("m14", MT, 1)
            },
            CvCase {
                bias: &f0,
                ..cv("m15", MT, 1)
            },
            CvCase {
                bias: &f0,
                ..cv("m16", MT, 0)
            },
        ],
    );
    // m1_cv5: stepped vd (-3 .. 3) at vg 2 (AC on d, g, s, b), vg 0.5, and vbs +0.3
    let d2 = |d: f64| [d, 2.0, 0.0, 0.0];
    let d05 = |d: f64| [d, 0.5, 0.0, 0.0];
    let d2b = |d: f64| [d, 2.0, 0.0, 0.3];
    run(
        "m1_cv5",
        &[
            CvCase {
                bias: &d2,
                ..cv("m1", MT, 1)
            },
            CvCase {
                bias: &d2,
                ..cv("m2", MT, 0)
            },
            CvCase {
                bias: &d2,
                ..cv("m3", MT, 2)
            },
            CvCase {
                bias: &d2,
                ..cv("m4", MT, 3)
            },
            CvCase {
                bias: &d05,
                ..cv("m5", MT, 1)
            },
            CvCase {
                bias: &d05,
                ..cv("m6", MT, 0)
            },
            CvCase {
                bias: &d2b,
                ..cv("m7", MT, 1)
            },
            CvCase {
                bias: &d2b,
                ..cv("m8", MT, 0)
            },
        ],
    );
    // m1_cv6: .temp 85 (PHI(T)), PHI from NSUB, TNOM 50, instance temp 0, vbs -1
    const MNN: &[(&str, f64)] = &[("vto", 1.0), ("kp", 50e-6), ("tox", 20e-9), ("nsub", 1e16)];
    const MM: &[(&str, f64)] = &[
        ("vto", 1.0),
        ("kp", 50e-6),
        ("gamma", 0.5),
        ("phi", 0.7),
        ("tox", 20e-9),
        ("tnom", 50.0),
    ];
    let t85 = |c: CvCase<'static>| CvCase { temp: 85.0, ..c };
    run(
        "m1_cv6",
        &[
            t85(cv("m1", MT, 1)),
            t85(cv("m2", MNN, 1)),
            t85(cv("m3", MM, 1)),
            t85(CvCase {
                itemp: Some(0.0),
                ..cv("m4", MT, 1)
            }),
            CvCase {
                temp: 85.0,
                bias: &vbm1,
                ..cv("m5", MT, 1)
            },
        ],
    );
    eprintln!("intrinsic capacitances: {seen} fixtures, worst {worst:.2e} of Cox");
    // the six committed m1_cv* fixtures: a missing one is a failure, not a smaller test
    fs_testkit::require_compared("mos1 intrinsic caps", "fixtures", seen, 6);
    assert!(worst < 1e-12, "{worst:e}");
}

/// `Intrinsic::d` is the derivative of `Intrinsic::q` (central differences, stencils across a
/// region boundary skipped) in every region, both vbs signs, several PHI; the AC vbs
/// derivative equals the transient one for vbs <= 0.
#[test]
#[allow(clippy::needless_range_loop)]
fn mos1_intrinsic_derivatives() {
    let mut seed = 0x1234_5678_9abc_def1u64;
    let mut n = 0;
    let h = 1e-6;
    for _ in 0..20000 {
        let phi = 0.3 + rng(&mut seed);
        let v0 = [
            (rng(&mut seed) - 0.4) * 6.0,
            rng(&mut seed) * 4.0,
            (rng(&mut seed) - 0.7) * 3.0,
        ];
        let ic = intrinsic(phi, v0[0], v0[1], v0[2]);
        for k in 0..3 {
            if v0[2] <= 0.0 {
                assert_eq!(ic.d_vbs_ac[k].to_bits(), ic.d[k][2].to_bits());
            }
        }
        let mut fd = [[0.0; 3]; 3];
        let mut smooth = true;
        for j in 0..3 {
            let (mut vp, mut vm) = (v0, v0);
            vp[j] += h;
            vm[j] -= h;
            let a = intrinsic(phi, vp[0], vp[1], vp[2]);
            let b = intrinsic(phi, vm[0], vm[1], vm[2]);
            for k in 0..3 {
                fd[k][j] = (a.q[k] - b.q[k]) / (2.0 * h);
                for jj in 0..3 {
                    smooth &= (a.d[k][jj] - b.d[k][jj]).abs() < 1e-3;
                }
            }
        }
        if !smooth {
            continue;
        }
        n += 1;
        for k in 0..3 {
            for j in 0..3 {
                let e = (fd[k][j] - ic.d[k][j]).abs();
                assert!(
                    e < 1e-7,
                    "phi {phi} v {v0:?} d[{k}][{j}] {} fd {}",
                    ic.d[k][j],
                    fd[k][j]
                );
            }
        }
    }
    assert!(n > 15000, "{n}");
}

//! Test utilities for the vector-first kinds (BJT, JFET, MOS2/3): LTspice probe decks parsed by
//! fs-front, single-device DC solves through the planned group's stamps, fixture access and the
//! T0 ≡ T1 lockstep check over random iterates.

use fs_ir::{Circuit, GROUND, InstId, Instance, Method, Unknown, UnknownKind};

use crate::api::{
    Class, Decisions, Group, Init, IterCx, Mode, Phase, PhaseCx, RunCx, States, StepCx, Tier,
};
use crate::testkit::{MockPlan, Target, default_run, plan_all};

pub fn root() -> std::path::PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

/// Fixture `tests/fixtures/ltspice/devprobe/<name>.json`: (lower-case column names, rows).
/// Complex (AC) rows are flattened as (re, im) pairs per column.
pub fn fixture(name: &str) -> Option<(Vec<String>, Vec<Vec<f64>>)> {
    let p = root().join(format!("tests/fixtures/ltspice/devprobe/{name}.json"));
    fs_spec::parse_test_input(&p, |s| {
        let v: serde_json::Value = serde_json::from_str(s).ok()?;
        let names = v["names"]
            .as_array()?
            .iter()
            .map(|n| n.as_str().unwrap().to_lowercase())
            .collect();
        let rows = v["rows"]
            .as_array()?
            .iter()
            .map(|r| {
                let mut out = Vec::new();
                for x in r.as_array().unwrap() {
                    match x {
                        serde_json::Value::Array(a) => {
                            out.push(a[0].as_f64().unwrap());
                            out.push(a[1].as_f64().unwrap());
                        }
                        _ => out.push(x.as_f64().unwrap()),
                    }
                }
                out
            })
            .collect();
        Some((names, rows))
    })
}

/// The first elaborated circuit of probe deck `tests/decks/devprobe/<name>.net`.
pub fn deck(name: &str) -> Option<Circuit> {
    let p = root().join(format!("tests/decks/devprobe/{name}.net"));
    // only the elaborated devices are needed: drop `.ac` cards (owns their parsing)
    let text = fs_spec::read_test_input(&p)?;
    let kept: String = text
        .lines()
        .filter(|l| !l.trim_start().to_ascii_lowercase().starts_with(".ac"))
        .map(|l| format!("{l}\n"))
        .collect();
    // one directory per call: parallel tests load the same deck (a shared file raced: a test
    // read another's half-written copy); removed after loading
    let dir = fs_spec::tempdir::TempDir::new("fs-dev-deck");
    let p = dir.path().join(format!("{name}.net"));
    std::fs::write(&p, kept).unwrap();
    let d = fs_front::load(&p, &fs_front::FrontOptions::default()).expect("deck loads");
    assert!(!d.has_errors(), "{name}: {}", d.render_diagnostics());
    d.circuits
        .into_iter()
        .next()
        .map(std::sync::Arc::unwrap_or_clone)
}

/// A circuit holding only instance `i` of `c` (with its model), its terminals on fresh nodes
/// 1..=n (ground terminals stay ground). Returns the circuit and the original terminal node
/// names (lower case; "0" for ground).
pub fn single(c: &Circuit, i: InstId) -> (Circuit, Vec<String>) {
    let inst = &c.instances[i as usize];
    let mut s = Circuit {
        temp: c.temp,
        options: c.options.clone(),
        ..Default::default()
    };
    s.unknowns.push(Unknown {
        name: "0".into(),
        kind: UnknownKind::Ground,
    });
    let mut names = Vec::new();
    let mut terms = Vec::new();
    for (k, &t) in inst.terminals.iter().enumerate() {
        names.push(if t == GROUND {
            "0".to_string()
        } else {
            c.unknowns[t as usize].name.to_lowercase()
        });
        if t == GROUND {
            terms.push(GROUND);
        } else {
            s.unknowns.push(Unknown {
                name: format!("t{k}").into(),
                kind: UnknownKind::Node,
            });
            terms.push((s.unknowns.len() - 1) as u32);
        }
    }
    let mut ni: Instance = inst.clone();
    ni.terminals = terms;
    if let Some(m) = inst.model {
        s.models.push(c.models[m as usize].clone());
        ni.model = Some(0);
    }
    s.instances.push(ni);
    (s, names)
}

/// Run constants for a probe circuit: temperature, tnom and tolerances of the deck.
pub fn run_of(c: &Circuit) -> RunCx {
    let mut r = default_run();
    r.temp = c.temp;
    r.tnom = c.options.tnom.unwrap_or(27.0);
    r.reltol = c.options.reltol.unwrap_or(1e-3);
    r.abstol = c.options.abstol.unwrap_or(1e-12);
    r.gmin = c.options.gmin.unwrap_or(1e-12);
    r
}

pub fn dc_step(run: RunCx) -> StepCx {
    StepCx {
        run,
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
pub fn solve(mut a: Vec<Vec<f64>>, mut b: Vec<f64>) -> Vec<f64> {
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

/// One planned single device.
pub struct Dev {
    pub plan: MockPlan,
    pub group: Box<dyn Group>,
    pub run: RunCx,
    pub n_ir: usize,
}

pub fn plan_single(c: Circuit, run: RunCx, phase: Phase) -> Dev {
    let n_ir = c.unknowns.len();
    let (plan, mut groups) = plan_all(c, run).unwrap_or_else(|d| panic!("decline {d:?}"));
    let mut group = groups.remove(0);
    group.begin_phase(&PhaseCx {
        phase,
        tier: Tier::Ref,
        run,
    });
    Dev {
        plan,
        group,
        run,
        n_ir,
    }
}

/// Dense matrix and RHS of the planned cells.
pub fn assemble(plan: &MockPlan, cst: &[f64], it: &[f64]) -> (Vec<Vec<f64>>, Vec<f64>) {
    let n = plan.n_unknowns();
    let mut a = vec![vec![0.0; n]; n];
    let mut rhs = vec![0.0; n];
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
    (a, rhs)
}

/// A solved DC point: (x, s0, dense Jacobian).
pub type DcSol = (Vec<f64>, Vec<f64>, Vec<Vec<f64>>);

/// DC operating point of the device with its terminal voltages fixed (`v[k]` for IR unknown
/// k+1): Newton over the internal nodes through the group's stamps (Jct, Fix, then Float until
/// no limiting, no convergence failure and |dx| < 1e-13). Returns (x, s0, dense Jacobian).
pub fn dc_point(dev: &mut Dev, v: &[f64]) -> Option<DcSol> {
    dc_point_warm(dev, v, None)
}

/// [`dc_point`] continued from a previous solution `(x, s0)` (as a DC sweep does: FLOAT from
/// the previous point's internal nodes and states).
pub fn dc_point_warm(
    dev: &mut Dev,
    v: &[f64],
    warm: Option<&(Vec<f64>, Vec<f64>)>,
) -> Option<DcSol> {
    let plan = &dev.plan;
    let n = plan.n_unknowns();
    let mut x = vec![0.0; n];
    let ns = plan.n_states as usize;
    let mut s: Vec<Vec<f64>> = vec![vec![0.0; ns]; 4];
    if let Some((wx, ws)) = warm {
        x.copy_from_slice(wx);
        s[0].copy_from_slice(ws);
    }
    x[1..dev.n_ir].copy_from_slice(&v[..dev.n_ir - 1]);
    let mut cst = vec![0.0; plan.n_cells(Class::Const)];
    dev.group.eval_const(&mut cst);
    let step = dc_step(dev.run);
    let nd = plan.n_decisions as usize;
    let (mut bits, mut cross) = (vec![false; nd], vec![0.0; nd]);
    let k0 = if warm.is_some() { 2 } else { 0 };
    for k in k0..600 {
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
        let status = dev
            .group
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
            .ok()?;
        let (a, rhs) = assemble(plan, &cst, &it);
        if a.iter().flatten().chain(rhs.iter()).any(|v| !v.is_finite()) {
            return None;
        }
        let internal: Vec<usize> = (dev.n_ir..n).collect();
        let mut dx = 0.0f64;
        if !internal.is_empty() {
            let ai: Vec<Vec<f64>> = internal
                .iter()
                .map(|&r| internal.iter().map(|&c| a[r][c]).collect())
                .collect();
            let bi: Vec<f64> = internal
                .iter()
                .map(|&r| rhs[r] - (1..dev.n_ir).map(|c| a[r][c] * x[c]).sum::<f64>())
                .collect();
            let xi = solve(ai, bi);
            for (kk, &r) in internal.iter().enumerate() {
                dx = fs_spec::fmax(dx, (xi[kk] - x[r]).abs());
                x[r] = xi[kk];
            }
        }
        // without internal unknowns x is fixed: a device whose convergence test flips on
        // rounding (huge gds at vds ~ 1e-16) is converged once limiting stops
        let cf_ok = status.convfail == 0 || (internal.is_empty() && k >= 8);
        if k > 590 && std::env::var_os("FS_DEV_DEBUG").is_some() {
            eprintln!(
                "    k={k} noncon={} convfail={} dx={dx:e} x={:?}",
                status.noncon,
                status.convfail,
                &x[dev.n_ir..]
            );
        }
        if k >= 3 && status.noncon == 0 && cf_ok && dx < 1e-13 {
            // one more evaluation at the converged x so the states belong to it
            let cx = IterCx {
                step: &step,
                mode: Mode {
                    phase: Phase::DcOp,
                    init: Init::Float,
                },
                iter: k + 2,
                lin_check: false,
            };
            let mut it = vec![0.0; plan.n_cells(Class::Iter)];
            let (s0, rest) = s.split_first_mut().unwrap();
            let mut st = States {
                s0,
                hist: [&rest[0], &rest[1], &rest[2]],
            };
            dev.group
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
                .ok()?;
            let (a, _) = assemble(plan, &cst, &it);
            return Some((x, s.swap_remove(0), a));
        }
    }
    None
}

/// The group's current probes with their values at a solved point.
pub fn probe_values(dev: &Dev, x: &[f64], s0: &[f64]) -> Vec<(String, f64)> {
    let mut names = Vec::new();
    dev.group
        .current_probes(&mut |_, n| names.push(n.to_lowercase()));
    let mut out = vec![0.0; names.len()];
    let z = vec![0.0; s0.len()];
    let st = States {
        s0: &mut s0.to_vec(),
        hist: [&z, &z, &z],
    };
    dev.group.currents(x, &st, &mut out);
    names.into_iter().zip(out).collect()
}

/// The capacitance matrix dQ/dx (all unknowns) of the device at a solved DC point `(x, s0)`:
/// one transient-phase evaluation with backward Euler and `ag0 = 1e12` (history = the DC
/// states), minus the DC Jacobian, divided by ag0.
pub fn cap_matrix(dev: &mut Dev, x: &[f64], s0: &[f64], a_dc: &[Vec<f64>]) -> Vec<Vec<f64>> {
    let plan = &dev.plan;
    let ag0 = 1e12;
    let mut step = dc_step(dev.run);
    step.h = 1.0 / ag0;
    step.ag[0] = ag0;
    step.ag[1] = -ag0;
    step.delta_old = [step.h; 7];
    dev.group.begin_phase(&PhaseCx {
        phase: Phase::Tran,
        tier: Tier::Ref,
        run: dev.run,
    });
    let mut cst = vec![0.0; plan.n_cells(Class::Const)];
    dev.group.eval_const(&mut cst);
    let nd = plan.n_decisions as usize;
    let (mut bits, mut cross) = (vec![false; nd], vec![0.0; nd]);
    let mut s0v = s0.to_vec();
    let h = s0.to_vec();
    let mut st = States {
        s0: &mut s0v,
        hist: [&h, &h, &h],
    };
    let mut it = vec![0.0; plan.n_cells(Class::Iter)];
    let cx = IterCx {
        step: &step,
        mode: Mode {
            phase: Phase::Tran,
            init: Init::Float,
        },
        iter: 1,
        lin_check: false,
    };
    dev.group
        .eval_iter(
            Tier::Ref,
            &cx,
            x,
            &mut st,
            &mut it,
            &mut Decisions {
                bits: &mut bits,
                cross: &mut cross,
            },
        )
        .expect("transient evaluation");
    dev.group.begin_phase(&PhaseCx {
        phase: Phase::DcOp,
        tier: Tier::Ref,
        run: dev.run,
    });
    let (a, _) = assemble(plan, &cst, &it);
    a.iter()
        .zip(a_dc)
        .map(|(r, d)| r.iter().zip(d).map(|(t, g)| (t - g) / ag0).collect())
        .collect()
}

/// Small-signal terminal admittance column: the currents into the IR terminals 1..n_ir for a
/// unit AC voltage on terminal `drive` (others AC-grounded), internal nodes eliminated, at
/// angular frequency `w`, from `Y = G + jwC`. Returns (re, im) per terminal unknown 1..n_ir.
pub fn ac_column(
    g: &[Vec<f64>],
    c: &[Vec<f64>],
    n_ir: usize,
    drive: usize,
    w: f64,
) -> Vec<(f64, f64)> {
    let n = g.len();
    let internal: Vec<usize> = (n_ir..n).collect();
    let m = internal.len();
    // solve Y_ii v_i = -Y_i,drive (complex, as a real 2m system)
    let mut a = vec![vec![0.0; 2 * m]; 2 * m];
    let mut b = vec![0.0; 2 * m];
    for (r, &ri) in internal.iter().enumerate() {
        for (k, &ci) in internal.iter().enumerate() {
            a[r][k] = g[ri][ci];
            a[r][m + k] = -w * c[ri][ci];
            a[m + r][k] = w * c[ri][ci];
            a[m + r][m + k] = g[ri][ci];
        }
        b[r] = -g[ri][drive];
        b[m + r] = -w * c[ri][drive];
    }
    let vi = if m > 0 { solve(a, b) } else { Vec::new() };
    (1..n_ir)
        .map(|t| {
            let mut re = g[t][drive];
            let mut im = w * c[t][drive];
            for (k, &ci) in internal.iter().enumerate() {
                let (vr, vim) = (vi[k], vi[m + k]);
                re += g[t][ci] * vr - w * c[t][ci] * vim;
                im += g[t][ci] * vim + w * c[t][ci] * vr;
            }
            (re, im)
        })
        .collect()
}

/// Every instance of `kind` in probe deck `name` alone with its terminals at the fixture row's node voltages:
/// terminal currents against LTspice's `<prefix>(<inst>)` columns (`prefixes`, e.g. ic ib ie is). Rows where
/// LTspice reports more than `imax` (its junction continuation at huge currents) are
/// skipped. Returns the worst relative error (floor `floor` A) per device.
pub fn dc_check(
    name: &str,
    kind: fs_ir::InstKind,
    prefixes: &[&str],
    imax: f64,
    floor: f64,
    only: &[&str],
) -> Vec<(String, Worst)> {
    let (Some(c), Some((names, rows))) = (deck(name), fixture(name)) else {
        eprintln!("skip {name}: deck or fixture not present");
        return Vec::new();
    };
    let run = run_of(&c);
    let col = |n: &str| names.iter().position(|x| x == n);
    let mut res = Vec::new();
    for (i, inst) in c.instances.iter().enumerate() {
        if inst.kind != kind || (!only.is_empty() && !only.contains(&inst.name.as_str())) {
            continue;
        }
        let (sc, tnames) = single(&c, i as u32);
        let mut dev = plan_single(sc, run, Phase::DcOp);
        let iname = inst.name.to_lowercase();
        let mut worst = Worst::default();
        let mut prev: Option<(Vec<f64>, Vec<f64>)> = None;
        for (r, row) in rows.iter().enumerate() {
            let v: Vec<f64> = tnames
                .iter()
                .filter(|t| *t != "0")
                .map(|t| row[col(&format!("v({t})")).unwrap()])
                .collect();
            let lt: Vec<(String, f64)> = prefixes
                .iter()
                .filter_map(|p| col(&format!("{p}({iname})")).map(|j| (p.to_string(), row[j])))
                .collect();
            if lt.iter().any(|(_, x)| x.abs() > imax) {
                continue;
            }
            // The point continued from the previous row (as LTspice's sweep) and a cold start:
            // with avalanche multiplication and RB several DC solutions exist near BVcbo
            // (q_bv2 q3), and the sweep history decides which one LTspice reports; every
            // LTspice point is a solution of the model (checked from LTspice's own internal
            // node voltages), so the closer candidate is compared.
            let cands = [
                dc_point_warm(&mut dev, &v, prev.as_ref()),
                dc_point(&mut dev, &v),
            ];
            type Cand = (f64, Vec<(String, f64)>, (Vec<f64>, Vec<f64>));
            let mut best: Option<Cand> = None;
            for (x, s0, _) in cands.into_iter().flatten() {
                let pv = probe_values(&dev, &x, &s0);
                let mut e = 0.0f64;
                for (pn, val) in &pv {
                    if let Some((_, l)) = lt.iter().find(|(n, _)| n == pn) {
                        e = fs_spec::fmax(e, (val - l).abs() / (l.abs() + floor));
                    }
                }
                if best.as_ref().is_none_or(|b| e < b.0) {
                    best = Some((e, pv, (x, s0)));
                }
            }
            let Some((_, pv, sol)) = best else {
                if worst.fails < 3 {
                    eprintln!("{name} {iname}: no DC solution at row {r} v={v:?} lt={lt:?}");
                }
                worst.fails += 1;
                prev = None;
                continue;
            };
            prev = Some(sol);
            for (pn, val) in pv {
                if let Some((_, l)) = lt.iter().find(|(n, _)| *n == pn) {
                    if std::env::var_os("FS_DEV_VERBOSE").is_some()
                        && (val - *l).abs() > 1e-6 * l.abs() + floor
                    {
                        eprintln!("  {iname} row {r} {pn} v={v:?} ours {val:e} LTspice {l:e}");
                    }
                    worst.add(val, *l, floor, || format!("row {r} {pn} v={v:?}"));
                }
            }
        }
        eprintln!(
            "{name} {iname}: worst {:.3e} {} (fails {})",
            worst.err, worst.what, worst.fails
        );
        res.push((iname, worst));
    }
    res
}

/// Assert the worst errors of [`dc_check`] and that every point solved.
pub fn assert_worst(res: &[(String, Worst)], tol: f64) {
    for (n, w) in res {
        assert!(w.err <= tol, "{n}: {:e} > {tol:e}: {}", w.err, w.what);
        assert_eq!(w.fails, 0, "{n}: points without a DC solution");
    }
}

/// Deterministic xorshift generator for random tests.
pub struct Rng(pub u64);

impl Rng {
    pub fn uniform(&mut self) -> f64 {
        let mut s = self.0;
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        self.0 = s;
        (s >> 11) as f64 / (1u64 << 53) as f64
    }
    /// Uniform in [a, b).
    pub fn range(&mut self, a: f64, b: f64) -> f64 {
        a + (b - a) * self.uniform()
    }
}

/// T0 ≡ T1 lockstep: plan `c` twice, drive both groups through the same sequence of random
/// iterates (DC OP Jct/Fix/Float, transient OP, transient steps with Pred/Float, trap and Gear
/// orders 1..2) and compare every ITER cell, state and decision bitwise after each evaluation.
/// `vrange` bounds the random node voltages. Exact skipping is exercised by repeating iterates.
/// Returns the number of compared evaluations.
pub fn t0_equals_t1(c: &Circuit, run: RunCx, seed: u64, steps: usize, vrange: f64) -> usize {
    t0_equals_t1_n(c, run, seed, steps, vrange).0
}

/// [`t0_equals_t1`] with device bypass: when
/// `run.bypass_bjt` or `run.bypass_diode` > 0
/// a quarter of the repeated iterates move every node by at most 1e-6 V (inside the bypass
/// tolerance), so lanes bypass with nonzero voltage changes. Returns (evaluations compared,
/// bypassed lane loads of T1).
pub fn t0_equals_t1_n(
    c: &Circuit,
    run: RunCx,
    seed: u64,
    steps: usize,
    vrange: f64,
) -> (usize, u64) {
    let run = RunCx { s1_lanes: 2, ..run };
    let byp = run.bypass_bjt > 0.0 || run.bypass_diode > 0.0;
    let (plan, mut g0) = plan_all(c.clone(), run).unwrap();
    let c_inst_name = |i: InstId| c.instances[i as usize].name.clone();
    let (_, mut g1) = plan_all(c.clone(), run).unwrap();
    assert_eq!(g0.len(), g1.len());
    let n = plan.n_unknowns();
    let ns = plan.n_states as usize;
    let ni = plan.n_cells(Class::Iter);
    let nd = plan.n_decisions as usize;
    let mut rng = Rng(seed | 1);
    // state histories: [s0, s1, s2, s3] per tier
    let mut s_a: Vec<Vec<f64>> = vec![vec![0.0; ns]; 4];
    let mut s_b: Vec<Vec<f64>> = vec![vec![0.0; ns]; 4];
    let mut compared = 0;
    let mut out_b = vec![f64::NAN; ni];
    let (mut bits_b, mut cross_b) = (vec![false; nd], vec![0.0; nd]);
    let phases = [Phase::DcOp, Phase::TranOp, Phase::Tran];
    let mut x = vec![0.0; n];
    for &phase in &phases {
        for g in g0.iter_mut().chain(g1.iter_mut()) {
            g.begin_phase(&PhaseCx {
                phase,
                tier: Tier::Ref,
                run,
            });
        }
        let nsteps = if phase == Phase::Tran { steps } else { 1 };
        let mut delta_old = [1e-6; 7];
        for stp in 0..nsteps {
            let (method, order) = match stp % 4 {
                0 => (Method::Trap, 1),
                1 | 2 => (Method::Trap, 2),
                _ => (Method::Gear, 2),
            };
            let h = rng.range(1e-9, 1e-6);
            delta_old.rotate_right(1);
            delta_old[0] = h;
            let mut ag = [0.0; 7];
            if phase == Phase::Tran {
                match (method, order) {
                    (Method::Gear, _) => {
                        ag[0] = 1.5 / h;
                        ag[1] = -2.0 / h;
                        ag[2] = 0.5 / h;
                    }
                    (_, 1) => {
                        ag[0] = 1.0 / h;
                        ag[1] = -1.0 / h;
                    }
                    _ => {
                        ag[0] = 2.0 / h;
                        ag[1] = 1.0;
                    }
                }
            }
            let step = StepCx {
                run,
                t: stp as f64 * 1e-6,
                h,
                order,
                method,
                ag,
                delta_old,
                minbreak: 0.0,
                src_fact: 1.0,
                src_lt: false,
            };
            let inits: Vec<Init> = match phase {
                Phase::Tran if stp == 0 => vec![Init::Tran, Init::Float, Init::Float, Init::Float],
                Phase::Tran => vec![
                    Init::Pred,
                    Init::Float,
                    Init::Float,
                    Init::Float,
                    Init::Float,
                ],
                _ => vec![Init::Jct, Init::Fix, Init::Float, Init::Float, Init::Float],
            };
            for (k, &init) in inits.iter().enumerate() {
                // a fresh random iterate, or the same one again (exact-skip path), or a small
                // perturbation of one node
                let r = rng.uniform();
                if k == 0 || r < 0.5 {
                    for v in x.iter_mut().skip(1) {
                        *v = rng.range(-vrange, vrange);
                    }
                } else if r < 0.75 {
                    let j = 1 + (rng.uniform() * (n - 1) as f64) as usize;
                    x[j.min(n - 1)] += rng.range(-0.05, 0.05);
                } else if byp && r < 0.9 {
                    for v in x.iter_mut().skip(1) {
                        *v += rng.range(-1e-6, 1e-6);
                    }
                }
                // FSSPEC-2 S1 loads too (kinds with `Kernel::LIN_CHECK`; deterministic pattern,
                // the random sequence is unchanged)
                let lin_check = phase == Phase::Tran && init == Init::Float && (stp + k) % 3 == 0;
                let cx = IterCx {
                    step: &step,
                    mode: Mode { phase, init },
                    iter: k as u32 + 1,
                    lin_check,
                };
                let mut out_a = vec![f64::NAN; ni];
                // T1 keeps its cell array between iterations (exact-skip hits write nothing)
                let (mut bits_a, mut cross_a) = (vec![false; nd], vec![0.0; nd]);
                let mut res_a = Vec::new();
                let mut res_b = Vec::new();
                {
                    let (s0, rest) = s_a.split_first_mut().unwrap();
                    let mut st = States {
                        s0,
                        hist: [&rest[0], &rest[1], &rest[2]],
                    };
                    for g in g0.iter_mut() {
                        res_a.push(g.eval_iter(
                            Tier::Ref,
                            &cx,
                            &x,
                            &mut st,
                            &mut out_a,
                            &mut Decisions {
                                bits: &mut bits_a,
                                cross: &mut cross_a,
                            },
                        ));
                    }
                }
                {
                    let (s0, rest) = s_b.split_first_mut().unwrap();
                    let mut st = States {
                        s0,
                        hist: [&rest[0], &rest[1], &rest[2]],
                    };
                    for g in g1.iter_mut() {
                        res_b.push(g.eval_iter(
                            Tier::Fast,
                            &cx,
                            &x,
                            &mut st,
                            &mut out_b,
                            &mut Decisions {
                                bits: &mut bits_b,
                                cross: &mut cross_b,
                            },
                        ));
                    }
                }
                assert_eq!(res_a, res_b, "status differs ({phase:?} {init:?})");
                if res_a.iter().any(|r| r.is_err()) {
                    // an error ends the attempt: restart from zero states
                    for s in s_a.iter_mut().chain(s_b.iter_mut()) {
                        s.iter_mut().for_each(|v| *v = 0.0);
                    }
                    continue;
                }
                for k2 in 1..ni {
                    assert_eq!(
                        out_a[k2].to_bits(),
                        out_b[k2].to_bits(),
                        "cell {k2}: {} vs {} ({phase:?} {init:?}) {:?} x={x:?}",
                        out_a[k2],
                        out_b[k2],
                        plan.cells
                            .iter()
                            .find(|c| c.class == Class::Iter && c.id as usize == k2)
                            .map(|c| (c.inst, c.target, c_inst_name(c.inst))),
                    );
                }
                for k2 in 0..ns {
                    assert_eq!(
                        s_a[0][k2].to_bits(),
                        s_b[0][k2].to_bits(),
                        "state {k2}: {} vs {} ({phase:?} {init:?})",
                        s_a[0][k2],
                        s_b[0][k2]
                    );
                }
                assert_eq!(bits_a, bits_b);
                let (mut ca, mut cb) = (Vec::new(), Vec::new());
                for g in g0.iter() {
                    g.convfail_insts(&mut |i| ca.push(i));
                }
                for g in g1.iter() {
                    g.convfail_insts(&mut |i| cb.push(i));
                }
                assert_eq!(ca, cb, "convfail instances differ");
                for k2 in 0..nd {
                    assert_eq!(cross_a[k2].to_bits(), cross_b[k2].to_bits());
                }
                compared += 1;
            }
            // accept: rotate the state histories
            for s in [&mut s_a, &mut s_b] {
                s.rotate_right(1);
                let s0 = s[1].clone();
                s[0] = s0;
            }
        }
    }
    let mut bypassed = 0;
    for g in &g1 {
        g.diagnostics(&mut |d| {
            if d.key.starts_with("fs:bypass:") && d.key.ends_with(":bypassed") {
                bypassed += d.count;
            }
        });
    }
    (compared, bypassed)
}

/// Worst relative error tracker for fixture comparisons.
#[derive(Default, Debug)]
pub struct Worst {
    pub err: f64,
    pub what: String,
    /// Points without a DC solution.
    pub fails: usize,
}

impl Worst {
    pub fn add(&mut self, ours: f64, lt: f64, floor: f64, what: impl FnOnce() -> String) {
        let e = fs_testkit::over_floor((ours - lt).abs(), floor) / (lt.abs() + 1e-300);
        if !e.is_finite() {
            // NaN/Inf is a failure that no later finite error may hide: pin +inf (sticky)
            if self.err != f64::INFINITY {
                self.err = f64::INFINITY;
                self.what = format!("{} NON-FINITE ours {ours:e} LTspice {lt:e}", what());
            }
            return;
        }
        if e > self.err {
            self.err = e;
            self.what = format!("{} ours {ours:e} LTspice {lt:e}", what());
        }
    }
}

/// Kernel timing (ignored tests, run on a quiet host with one core): ns per instance
/// evaluation of the planned group of `c` in the transient phase (charges integrated), for T0,
/// T1 with every lane changing (no exact-skip hit) and T1 with unchanged inputs (all hits).
/// Returns (t0, t1_nohit, t1_allhit) in ns per instance evaluation.
pub fn bench_group(c: &Circuit, run: RunCx, iters: usize) -> (f64, f64, f64) {
    let (plan, mut groups) = plan_all(c.clone(), run).unwrap();
    let n_inst = c.instances.len().max(1);
    let n = plan.n_unknowns();
    let ns = plan.n_states as usize;
    let ni = plan.n_cells(Class::Iter);
    let nd = plan.n_decisions as usize;
    let mut s: Vec<Vec<f64>> = vec![vec![0.0; ns]; 4];
    let mut out = vec![0.0; ni];
    let (mut bits, mut cross) = (vec![false; nd], vec![0.0; nd]);
    let h = 1e-8;
    let step = StepCx {
        run,
        t: 1e-6,
        h,
        order: 2,
        method: Method::Trap,
        ag: [2.0 / h, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        delta_old: [h; 7],
        minbreak: 0.0,
        src_fact: 1.0,
        src_lt: false,
    };
    for g in groups.iter_mut() {
        g.begin_phase(&PhaseCx {
            phase: Phase::Tran,
            tier: Tier::Ref,
            run,
        });
    }
    let mut rng = Rng(0xbe9c);
    // near-converged Newton iterates: one operating point, perturbed by 1e-6 V per iteration
    // (limiting rarely fires, as in the iterations that dominate a transient)
    let base: Vec<f64> = (0..n)
        .map(|k| if k == 0 { 0.0 } else { rng.range(-0.2, 0.9) })
        .collect();
    let xs: Vec<Vec<f64>> = (0..64)
        .map(|_| {
            base.iter()
                .map(|v| {
                    if *v == 0.0 {
                        0.0
                    } else {
                        v + rng.range(-1e-6, 1e-6)
                    }
                })
                .collect()
        })
        .collect();
    let mut time = |tier: Tier, vary: bool| -> f64 {
        let t0 = std::time::Instant::now();
        for it in 0..iters {
            let x = &xs[if vary { it % 64 } else { 0 }];
            let cx = IterCx {
                step: &step,
                mode: Mode {
                    phase: Phase::Tran,
                    init: Init::Float,
                },
                iter: it as u32 + 2,
                lin_check: false,
            };
            let (s0, rest) = s.split_first_mut().unwrap();
            let mut st = States {
                s0,
                hist: [&rest[0], &rest[1], &rest[2]],
            };
            for g in groups.iter_mut() {
                let _ = g.eval_iter(
                    tier,
                    &cx,
                    x,
                    &mut st,
                    &mut out,
                    &mut Decisions {
                        bits: &mut bits,
                        cross: &mut cross,
                    },
                );
            }
        }
        t0.elapsed().as_secs_f64() * 1e9 / (iters * n_inst) as f64
    };
    let t0 = time(Tier::Ref, true);
    let t1 = time(Tier::Fast, true);
    // all-hit: converge to a fixed point of the state first, then repeat the same inputs
    for _ in 0..50 {
        time(Tier::Fast, false);
    }
    let t1h = time(Tier::Fast, false);
    (t0, t1, t1h)
}

/// FSSPEC-2 S1 oracle for kinds that check inside the load
/// (`Group::lin_check`): per trial a transient FLOAT load at a random x0 (repeated so limiting
/// settles; trials whose x0 does not settle are skipped), then the `lin_check` load at x1 = x0 + a random step of up to `dv` per node. When
/// that load passes (no NONCON, CONVFAIL or lin_fail), the device currents at x1
/// (`A1 x1 - b1`) must match the x0 load's linearization (`A0 x1 - b0`) per row within
/// `slack * (reltol * (|A1 x1| + |b1| + |A0 x1| + |b0|) + 8 abstol)` (the row sums bound the
/// stamped currents), at reltol 1e-3, abstol 1e-12. Returns (passes, failures); panics on an
/// oracle violation.
pub fn s1_oracle(
    c: &Circuit,
    run: RunCx,
    seed: u64,
    trials: usize,
    vrange: f64,
    dv: f64,
    slack: f64,
) -> (usize, usize) {
    // LTspice's default tolerances (the probe decks set reltol=1e-9 abstol=1e-15, under which
    // even tiny steps fail the rule)
    let run = RunCx {
        s1_lanes: 2,
        reltol: 1e-3,
        abstol: 1e-12,
        ..run
    };
    let (plan, mut g) = plan_all(c.clone(), run).unwrap();
    // the other groups must be linear (their stamps are the same in both loads)
    assert!(
        g.iter().any(|g| g.lin_check()),
        "no group with the in-load S1 rule"
    );
    let n = plan.n_unknowns();
    let ns = plan.n_states as usize;
    let ni = plan.n_cells(Class::Iter);
    let nd = plan.n_decisions as usize;
    let cst = vec![0.0; plan.n_cells(Class::Const)];
    let mut rng = Rng(seed | 1);
    let (mut pass, mut fail) = (0, 0);
    let mut why_all = [0usize; 3];
    for gr in g.iter_mut() {
        gr.begin_phase(&PhaseCx {
            phase: Phase::Tran,
            tier: Tier::Ref,
            run,
        });
    }
    for trial in 0..trials {
        let h = rng.range(1e-9, 1e-6);
        let (method, order, ag) = if trial % 2 == 0 {
            (
                Method::Trap,
                1,
                [1.0 / h, -1.0 / h, 0.0, 0.0, 0.0, 0.0, 0.0],
            )
        } else {
            (
                Method::Gear,
                2,
                [1.5 / h, -2.0 / h, 0.5 / h, 0.0, 0.0, 0.0, 0.0],
            )
        };
        let step = StepCx {
            run,
            t: 1e-6,
            h,
            order,
            method,
            ag,
            delta_old: [h; 7],
            minbreak: 0.0,
            src_fact: 1.0,
            src_lt: false,
        };
        // random history (charges), shared by both loads
        let mut s: Vec<Vec<f64>> = vec![vec![0.0; ns]; 4];
        let mut x0 = vec![0.0; n];
        for v in x0.iter_mut().skip(1) {
            *v = rng.range(-vrange, vrange);
        }
        let mut x1 = x0.clone();
        for v in x1.iter_mut().skip(1) {
            *v += dv * rng.range(-1.0, 1.0);
        }
        let mut load = |x: &[f64], lin_check: bool, s: &mut Vec<Vec<f64>>| {
            let cx = IterCx {
                step: &step,
                mode: Mode {
                    phase: Phase::Tran,
                    init: Init::Float,
                },
                iter: 2,
                lin_check,
            };
            let mut out = vec![0.0; ni];
            let (mut bits, mut cross) = (vec![false; nd], vec![0.0; nd]);
            let (s0, rest) = s.split_first_mut().unwrap();
            let mut st = States {
                s0,
                hist: [&rest[0], &rest[1], &rest[2]],
            };
            let mut ok = true;
            let mut why = [0u32; 3];
            for gr in g.iter_mut() {
                match gr.eval_iter(
                    Tier::Ref,
                    &cx,
                    x,
                    &mut st,
                    &mut out,
                    &mut Decisions {
                        bits: &mut bits,
                        cross: &mut cross,
                    },
                ) {
                    Ok(r) => {
                        ok &= r.noncon == 0 && r.convfail == 0 && r.lin_fail == 0;
                        why[0] += r.noncon;
                        why[1] += r.convfail;
                        why[2] += r.lin_fail;
                    }
                    Err(_) => return None,
                }
            }
            Some((out, ok, why))
        };
        let mut settled = None;
        for _ in 0..4 {
            settled = load(&x0, false, &mut s);
        }
        // only a settled x0 (no limiting, no CONVFAIL in its last load): an S1 test follows
        // a converging iteration 1
        let Some((out0, true, _)) = settled else {
            continue;
        };
        let Some((out1, ok, w)) = load(&x1, true, &mut s) else {
            continue;
        };
        if !ok {
            fail += 1;
            for k in 0..3 {
                why_all[k] += (w[k] > 0) as usize;
            }
            continue;
        }
        pass += 1;
        let (a0, b0) = assemble(&plan, &cst, &out0);
        let (a1, b1) = assemble(&plan, &cst, &out1);
        for r in 1..n {
            let (mut f0, mut f1, mut m) = (-b0[r], -b1[r], b0[r].abs() + b1[r].abs());
            for k in 1..n {
                f0 += a0[r][k] * x1[k];
                f1 += a1[r][k] * x1[k];
                m += (a0[r][k] * x1[k]).abs() + (a1[r][k] * x1[k]).abs();
            }
            let tol = slack * (run.reltol * m + 8.0 * run.abstol);
            assert!(
                (f1 - f0).abs() <= tol,
                "S1 oracle: row {r}: current {f1:e} vs linearization {f0:e} (tol {tol:e}), \
                 trial {trial} x0={x0:?} x1={x1:?}"
            );
        }
    }
    eprintln!(
        "s1_oracle dv {dv:e}: pass {pass} fail {fail} (noncon/convfail/lin_fail {why_all:?})"
    );
    (pass, fail)
}

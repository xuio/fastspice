//! Bsim3 against LTspice 17.2.4 fixtures (tests/fixtures/ltspice/devprobe/bsim3_*.json, decks
//! tests/decks/devprobe/bsim3_*.net with synthetic cards) and T0 ≡ T1.

use std::collections::HashMap;

use fs_ir::{
    Circuit, InstFlags, InstKind, Instance, Method, Model, Param, Unknown, UnknownKind, Value,
};

use super::*;
use crate::api::{Decisions, Init, IterCx, Mode, Phase, PhaseCx, RunCx, States, StepCx, Tier};
use crate::testkit::{MockPlan, Target, default_run, plan_all};

fn num(k: &str, v: f64) -> Param {
    Param {
        key: k.into(),
        value: Value::Num(v),
    }
}

/// SPICE number with scale suffix.
fn spice_num(s: &str) -> Option<f64> {
    let s = s.to_ascii_lowercase();
    let end = s
        .find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-' || c == '+' || c == 'e'))
        .unwrap_or(s.len());
    // 'e' may start a suffix only when not followed by a digit/sign (no BSIM3 suffix starts with e)
    let (m, suf) = s.split_at(end);
    let v: f64 = m.parse().ok()?;
    if suf.contains('.') {
        return None; // version strings like 3.3.0
    }
    let k = if suf.starts_with("meg") {
        1e6
    } else {
        match suf.chars().next() {
            Some('f') => 1e-15,
            Some('p') => 1e-12,
            Some('n') => 1e-9,
            Some('u') => 1e-6,
            Some('m') => 1e-3,
            Some('k') => 1e3,
            Some('g') => 1e9,
            Some('t') => 1e12,
            _ => 1.0,
        }
    };
    Some(v * k)
}

fn kv(tokens: &[&str]) -> Vec<(String, f64)> {
    tokens
        .iter()
        .filter_map(|t| t.split_once('='))
        .filter_map(|(k, v)| Some((k.to_ascii_lowercase(), spice_num(v)?)))
        .collect()
}

/// Models and MOSFET instances of a probe deck: name → (type, params); (name, nodes, model,
/// params).
/// Instance name, nodes (d, g, s, b), model, parameters.
type InstRec = (String, [String; 4], String, Vec<(String, f64)>);
/// Test device: (probe deck, model, instance parameters, terminals).
type Dev<'a> = (&'a str, &'a str, &'a [(&'a str, f64)], [u32; 4]);

struct Deck {
    models: HashMap<String, (String, Vec<(String, f64)>)>,
    insts: Vec<InstRec>,
    /// DC values of grounded voltage sources (node → V), for nodes the fixture does not save.
    vdc: HashMap<String, f64>,
}

fn deck(name: &str) -> Deck {
    let p = fs_spec::manifest_dir!().join(format!("../../tests/decks/devprobe/{name}.net"));
    let text = std::fs::read_to_string(p).unwrap();
    let mut d = Deck {
        models: HashMap::new(),
        insts: vec![],
        vdc: HashMap::new(),
    };
    for line in text.lines() {
        let t: Vec<&str> = line.split_whitespace().collect();
        if t.is_empty() {
            continue;
        }
        let first = t[0].to_ascii_lowercase();
        if first == ".model" {
            d.models.insert(
                t[1].to_ascii_lowercase(),
                (t[2].to_ascii_lowercase(), kv(&t[3..])),
            );
        } else if first.starts_with('v') && t.len() >= 4 && t[2] == "0" {
            if let Some(v) = spice_num(t[3]) {
                d.vdc.insert(t[1].to_ascii_lowercase(), v);
            }
        } else if first.starts_with('m') && t.len() >= 6 {
            d.insts.push((
                first,
                [t[1].into(), t[2].into(), t[3].into(), t[4].into()],
                t[5].to_ascii_lowercase(),
                kv(&t[6..]),
            ));
        }
    }
    d
}

/// One BSIM3 instance on nodes d=1 g=2 s=3 b=4.
fn circuit1(ty: &str, mp: &[(String, f64)], ip: &[(String, f64)], temp: f64) -> Circuit {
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
    let m = ip
        .iter()
        .find(|(k, _)| k == "m")
        .map(|x| x.1)
        .unwrap_or(1.0);
    c.instances.push(Instance {
        name: "m1".into(),
        kind: InstKind::Bsim3,
        terminals: vec![1, 2, 3, 4],
        branch: None,
        model: Some(0),
        params: ip
            .iter()
            .filter(|(k, _)| k != "m")
            .map(|(k, v)| num(k, *v))
            .collect(),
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

fn run_at(temp: f64) -> RunCx {
    let mut r = default_run();
    r.temp = temp;
    r.reltol = 1e-9;
    r.abstol = 1e-15;
    r
}

fn step(ag0: f64) -> StepCx {
    let mut ag = [0.0; 7];
    ag[0] = ag0;
    StepCx {
        run: default_run(),
        t: 1e-9,
        h: 1e-9,
        order: 1,
        method: Method::Trap,
        ag,
        delta_old: [1e-9; 7],
        minbreak: 0.0,
        src_fact: 1.0,
        src_lt: false,
    }
}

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

/// Terminal currents (into d, g, s, b) and the dense matrix of the converged load at fixed
/// terminal voltages: Newton over the internal nodes through the group stamps. `phase`/`ag0`:
/// DcOp, or Tran with ag0 (the charge part of the matrix is then `ag0 * C`, at fixed history).
fn point(
    plan: &MockPlan,
    group: &mut Box<dyn Group>,
    v: [f64; 4],
    phase: Phase,
    ag0: f64,
) -> ([f64; 4], Vec<Vec<f64>>) {
    let r = point_full(plan, group, v, phase, ag0);
    (r.0, r.1)
}

/// Converged load: terminal currents, dense matrix, x, states s0, CONST and ITER cells.
type Full = (
    [f64; 4],
    Vec<Vec<f64>>,
    Vec<f64>,
    Vec<f64>,
    Vec<f64>,
    Vec<f64>,
);

fn point_full(
    plan: &MockPlan,
    group: &mut Box<dyn Group>,
    v: [f64; 4],
    phase: Phase,
    ag0: f64,
) -> Full {
    let n = plan.n_unknowns();
    let mut x = vec![0.0; n];
    x[1..5].copy_from_slice(&v);
    let mut s: Vec<Vec<f64>> = vec![vec![0.0; plan.n_states as usize]; 4];
    let mut cst = vec![0.0; plan.n_cells(Class::Const)];
    group.begin_phase(&PhaseCx {
        phase,
        tier: Tier::Ref,
        run: plan.run,
    });
    group.eval_const(&mut cst);
    let st_ = step(ag0);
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
            step: &st_,
            mode: Mode { phase, init },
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
        // keep the charge history equal to the current charges (C = dQ/dV at a fixed point)
        let s0c = st.s0.to_vec();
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
        s[1] = s0c.clone();
        s[2] = s0c;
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
            return (out, a, x, s[0].clone(), cst, it);
        }
    }
    panic!("point did not converge at {v:?}");
}

fn fixture(name: &str) -> Option<serde_json::Value> {
    let p =
        fs_spec::manifest_dir!().join(format!("../../tests/fixtures/ltspice/devprobe/{name}.json"));
    fs_spec::parse_test_input(p, |s| serde_json::from_str(s).ok())
}

fn col(names: &[String], n: &str) -> usize {
    names
        .iter()
        .position(|x| x == n)
        .unwrap_or_else(|| panic!("column {n}"))
}

/// Planned single instance `inst` of deck `d`.
fn plan_inst(d: &Deck, inst: &str, temp: f64) -> (MockPlan, Box<dyn Group>) {
    try_plan_inst(d, inst, temp).unwrap()
}

fn try_plan_inst(
    d: &Deck,
    inst: &str,
    temp: f64,
) -> Result<(MockPlan, Box<dyn Group>), crate::api::Decline> {
    let (_, _, model, ip) = d.insts.iter().find(|x| x.0 == inst).unwrap();
    let (ty, mp) = &d.models[model];
    let c = circuit1(ty, mp, ip, temp);
    let (p, mut g) = plan_all(c, run_at(temp))?;
    Ok((p, g.remove(0)))
}

/// Node voltage of a deck node name from a fixture row (`0` = ground).
fn node_v(d: &Deck, names: &[String], row: &[f64], node: &str) -> f64 {
    // nodes without a saved column are held by their (unswept) source in the probe decks
    match names.iter().position(|x| *x == format!("v({node})")) {
        Some(c) if node != "0" => row[c],
        _ => d.vdc.get(node).copied().unwrap_or(0.0),
    }
}

/// Worst error of Id/Ib vs LTspice over a DC fixture, relative to max(|I|, floor).
fn dc_check(name: &str, temps: &[f64], floor: f64) -> Vec<(String, f64, f64)> {
    let fx = fixture(name).unwrap_or_else(|| panic!("{name}: committed fixture missing"));
    let d = deck(name);
    let names: Vec<String> = fx["names"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n.as_str().unwrap().into())
        .collect();
    let rows: Vec<Vec<f64>> = fx["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            r.as_array()
                .unwrap()
                .iter()
                .map(|x| x.as_f64().unwrap())
                .collect()
        })
        .collect();
    // stepped temperature: rows split into equal blocks per temperature
    let per = rows.len() / temps.len();
    let mut res = vec![];
    for (inst, nodes, _, _) in &d.insts {
        for t in ["id", "ib"] {
            let cn = format!("{t}({inst})");
            if !names.contains(&cn) {
                continue;
            }
            let ci = col(&names, &cn);
            let mut acc = fs_testkit::Worst::new();
            for (ti, &temp) in temps.iter().enumerate() {
                let (plan, mut g) = match try_plan_inst(&d, inst, temp) {
                    Ok(x) => x,
                    Err(e) => {
                        eprintln!("{name}: {inst} declines {}", e.key);
                        continue;
                    }
                };
                for row in &rows[ti * per..(ti + 1) * per] {
                    let v = [0, 1, 2, 3].map(|k| node_v(&d, &names, row, &nodes[k]));
                    let (i, _) = point(&plan, &mut g, v, Phase::DcOp, 0.0);
                    let ours = if t == "id" { i[0] } else { i[3] };
                    let lt = row[ci];
                    let err = (ours - lt).abs() / fs_spec::fmax(lt.abs(), floor);
                    acc.add(err, row[0]);
                }
            }
            if acc.count() == 0 {
                // every temperature declined for this instance (printed above)
                continue;
            }
            let (e, at) = acc.result(&format!("{name} {cn}"), 1);
            res.push((cn, e, at));
        }
    }
    for r in &res {
        eprintln!("{name}: {} worst rel {:.3e} at sweep {:.3}", r.0, r.1, r.2);
    }
    res
}

#[test]
fn bsim3_dc_vs_ltspice() {
    let mut worst = 0.0f64;
    for (name, temps) in [
        ("bsim3_dc_vgs", &[27.0][..]),
        ("bsim3_dc_vds", &[27.0][..]),
        ("bsim3_dc_p", &[27.0][..]),
        ("bsim3_inst", &[27.0][..]),
        ("bsim3_jct", &[27.0, 85.0][..]),
        ("bsim3_temp", &[-40.0, 85.0][..]),
        ("bsim3_params", &[27.0][..]),
        // bsim3_keys with tight Newton tolerances: at LTspice's defaults the rd/rs rows stop up
        // to 2.1e-4 from LTspice's converged answer (probe bsim3_keys_tight)
        ("bsim3_keys_tight", &[60.0][..]),
        ("bsim3_jssw", &[27.0][..]),
    ] {
        let res = dc_check(name, temps, 1e-9);
        // the fixtures are committed: an empty comparison is a failure, not a pass
        fs_testkit::require_compared(name, "columns", res.len(), 1);
        for (_, e, _) in res {
            worst = fs_testkit::nan_max(worst, e);
        }
    }
    eprintln!("bsim3 DC worst {worst:.3e}");
    assert!(worst < 1e-6, "{worst}");
}

/// Capacitance matrix (rows/cols d, g, s, b) at a bias: (transient matrix at ag0 minus the one
/// at ag0 = 0) / ag0 (the charge part of the stamp is `ag0 * dQ/dV`); ag0 = 1e9 keeps the
/// difference far above the rounding of large junction conductances.
fn cap_matrix(plan: &MockPlan, g: &mut Box<dyn Group>, v: [f64; 4]) -> [[f64; 4]; 4] {
    const AG0: f64 = 1e9;
    let (_, at) = point(plan, g, v, Phase::Tran, AG0);
    let (_, ad) = point(plan, g, v, Phase::Tran, 0.0);
    let mut c = [[0.0; 4]; 4];
    for r in 0..4 {
        for k in 0..4 {
            c[r][k] = (at[r + 1][k + 1] - ad[r + 1][k + 1]) / AG0;
        }
    }
    c
}

/// C-V fixtures: Im(I)/w of Id, Ig, Ib with AC on g, d or b, against our capacitance matrix.
/// Returns the worst error relative to `Cox·Weff_cv·Leff_cv` of the instance.
fn cv_check(name: &str, vb: f64) -> f64 {
    let fx = fixture(name).unwrap_or_else(|| panic!("{name}: committed fixture missing"));
    let d = deck(name);
    let names: Vec<String> = fx["names"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n.as_str().unwrap().into())
        .collect();
    let rows = fx["rows"].as_array().unwrap();
    let w = 1.0e6;
    let mut worst_all = 0.0f64;
    for (k, (inst, _, _, _)) in d.insts.iter().enumerate() {
        let vd = if (k / 3) % 2 == 0 { 0.1 } else { 2.0 };
        let ac = k % 3; // g, d, b
        let (plan, mut g) = plan_inst(&d, inst, 27.0);
        let scale = params::resolve(&plan.circuit, 0, 27.0, 27.0)
            .unwrap()
            .core
            .cox_wl;
        let mut acc = fs_testkit::Worst::new();
        for row in rows {
            let row = row.as_array().unwrap();
            let vg = row[0][0].as_f64().unwrap();
            let c = cap_matrix(&plan, &mut g, [vd, vg, 0.0, vb]);
            let colx = [1usize, 0, 3][ac];
            for (t, r) in [("id", 0usize), ("ig", 1), ("ib", 3)] {
                let ci = col(&names, &format!("{t}({inst})"));
                let lt = row[ci][1].as_f64().unwrap() / w;
                // LTspice's AC solve carries rounding noise of ~1e-11 of the real part (random
                // sign, measured): normalize by CoxWL plus 1e-4 of |Re|/w
                let re_w = row[ci][0].as_f64().unwrap().abs() / w;
                let err = (c[r][colx] - lt).abs() / (scale + 1e-4 * re_w);
                if std::env::var("B3DBG").is_ok_and(|s| s == format!("{name}:{inst}")) {
                    let re = row[ci][0].as_f64().unwrap();
                    eprintln!(
                        "  vg {vg:.2} {t}: ours {:.10e} lt {lt:.10e} re {re:.6e} diff {:.3e}",
                        c[r][colx],
                        c[r][colx] - lt
                    );
                }
                acc.add(err, (vg, t));
            }
        }
        let (e, (vg, t)) = acc.result(&format!("{name} {inst}"), 3);
        let worst = (e, vg, t);
        eprintln!(
            "{name}: {inst} (vd {vd}, ac {}) worst {:.3e} of CoxWL at vg {:.2} ({})",
            ["g", "d", "b"][ac],
            worst.0,
            worst.1,
            worst.2
        );
        worst_all = fs_testkit::nan_max(worst_all, worst.0);
    }
    worst_all
}

#[test]
fn bsim3_caps_vs_ltspice() {
    let mut worst = 0.0f64;
    for (name, vb) in [
        ("bsim3_cv2", -0.5),
        ("bsim3_cv3", -0.5),
        ("bsim3_cv01", -0.5),
        ("bsim3_cvb", 0.3),
    ] {
        worst = fs_testkit::nan_max(worst, cv_check(name, vb));
    }
    eprintln!("bsim3 C-V worst {worst:.3e}");
    assert!(worst < 1e-5, "{worst}");
}

fn rng(s: &mut u64) -> f64 {
    *s ^= *s << 13;
    *s ^= *s >> 7;
    *s ^= *s << 17;
    (*s >> 11) as f64 / (1u64 << 53) as f64
}

/// Circuit with BSIM3 instances on 5 nodes (+ ground) taken from the probe decks' synthetic
/// cards: (deck, model, instance params, terminals).
fn multi(devs: &[Dev], temp: f64) -> Circuit {
    let mut c = Circuit {
        temp,
        ..Default::default()
    };
    c.unknowns.push(Unknown {
        name: "0".into(),
        kind: UnknownKind::Ground,
    });
    for k in 1..=5 {
        c.unknowns.push(Unknown {
            name: format!("n{k}").into(),
            kind: UnknownKind::Node,
        });
    }
    for (k, (dk, model, ip, t)) in devs.iter().enumerate() {
        let d = deck(dk);
        let (ty, mp) = &d.models[*model];
        c.models.push(Model {
            name: format!("{model}{k}"),
            type_name: ty.clone(),
            params: mp.iter().map(|(k, v)| num(k, *v)).collect(),
            loc: None,
        });
        c.instances.push(Instance {
            name: format!("m{k}").into(),
            kind: InstKind::Bsim3,
            terminals: t.to_vec(),
            branch: None,
            model: Some(k as u32),
            params: ip
                .iter()
                .filter(|(k, _)| *k != "m")
                .map(|(k, v)| num(k, *v))
                .collect(),
            controls: vec![],
            source: None,
            laplace: None,
            m: ip
                .iter()
                .find(|(k, _)| *k == "m")
                .map(|x| x.1)
                .unwrap_or(1.0),
            temp: None,
            flags: InstFlags::default(),
            loc: None,
        });
    }
    c
}

/// T0 and T1 (lane pairs, exact skipping) produce identical stamps, decisions, states and
/// statuses over random iterates in all regions (accumulation to strong inversion, reverse
/// mode, forward body bias, junction breakdown of the ijth continuation), Newton modes and
/// transient steps, for every capMod, partition, mobMod, nmos/pmos, internal nodes and M.
#[test]
fn bsim3_t0_equals_t1() {
    t0_equals_t1(0.0, false, false, true, 0.0);
}

/// [`bsim3_t0_equals_t1`] with device bypass on (`RunCx::bypass`): iterates
/// that move within the bypass tolerance take the bypass in both tiers alike.
#[test]
fn bsim3_t0_equals_t1_bypass() {
    t0_equals_t1(1.0, false, false, true, 0.0);
    t0_equals_t1(1.0, false, true, true, 0.0);
}

/// LAT-1 latent lanes: latent loads, wakes, refreshes in new step generations and
/// retried attempts, and the sampled shadow checks run identically in both tiers (T0 finishes
/// at the record, T1 the same until the lean refresh), from iteration 1 and from iteration 2.
#[test]
fn bsim3_t0_equals_t1_latent() {
    let kappa = fs_spec::guards::LTC_BSIM3_BYPASS_KAPPA;
    t0_equals_t1(kappa, true, true, true, 1.0);
    t0_equals_t1(kappa, false, true, true, 1.0);
    t0_equals_t1(kappa, true, false, true, 1.0);
    t0_equals_t1(1.0, true, true, true, 0.01);
}

/// Retried transient attempts at the same step key (the rule): the core
/// resets state0 to state1 before every attempt (S0 := S1), so an exact-skip hit or a bypass
/// repeat in the retry must rewrite the states its record holds. With the LT-compat BSIM3
/// bypass kappa and without bypass.
#[test]
fn bsim3_t0_equals_t1_retry() {
    t0_equals_t1(0.0, true, false, true, 0.0);
    t0_equals_t1(
        fs_spec::guards::LTC_BSIM3_BYPASS_KAPPA,
        true,
        false,
        true,
        0.0,
    );
    // records of earlier attempts and steps from iteration 1
    t0_equals_t1(
        fs_spec::guards::LTC_BSIM3_BYPASS_KAPPA,
        true,
        true,
        true,
        0.0,
    );
}

/// [`bsim3_t0_equals_t1`] and the bypass/retry variants on the double-double exp/log
/// (`.options fs_fastexp=0`): the restore path stays under the tier test.
#[test]
fn bsim3_t0_equals_t1_exactexp() {
    t0_equals_t1(0.0, false, false, false, 0.0);
    t0_equals_t1(
        fs_spec::guards::LTC_BSIM3_BYPASS_KAPPA,
        true,
        true,
        false,
        0.0,
    );
}

/// The device list repeated three times (48 lanes: same-constant classes of 3 lanes,
/// planned quadruples, class quadruples and every remainder size of the x86-64 `L4` plan), with
/// and without bypass (which breaks planned groups at random).
#[test]
fn bsim3_t0_equals_t1_wide() {
    t0_equals_t1_n(0.0, false, false, true, 0.0, 3);
    t0_equals_t1_n(1.0, false, true, true, 0.0, 3);
}

fn t0_equals_t1(kappa: f64, retry: bool, iter1: bool, fastexp: bool, lat: f64) {
    t0_equals_t1_n(kappa, retry, iter1, fastexp, lat, 1);
}

fn t0_equals_t1_n(kappa: f64, retry: bool, iter1: bool, fastexp: bool, lat: f64, rep: usize) {
    let geo: &[(&str, f64)] = &[
        ("w", 20e-6),
        ("l", 1e-6),
        ("as", 4e-11),
        ("ad", 5e-11),
        ("ps", 3e-5),
        ("pd", 3e-5),
    ];
    let devs: Vec<Dev> = vec![
        (
            "bsim3_dc_vgs",
            "pw",
            &[("w", 1e-3), ("l", 1e-6), ("ps", 2.1e-3), ("pd", 2.1e-3)],
            [1, 2, 3, 3],
        ),
        ("bsim3_dc_vgs", "pw", geo, [4, 2, 3, 5]),
        (
            "bsim3_dc_vgs",
            "pw",
            &[("w", 50e-6), ("l", 0.4e-6), ("m", 3.0)],
            [3, 5, 1, 2],
        ),
        ("bsim3_dc_p", "pp", geo, [1, 4, 5, 2]),
        (
            "bsim3_dc_p",
            "pp",
            &[("w", 30e-6), ("l", 0.5e-6)],
            [2, 3, 4, 1],
        ),
        (
            "bsim3_dc_vgs",
            "ft",
            &[("w", 20e-6), ("l", 0.5e-6), ("nrd", 2.0)],
            [5, 1, 2, 4],
        ),
        (
            "bsim3_dc_vgs",
            "ft",
            &[("w", 8e-6), ("l", 0.3e-6)],
            [2, 4, 1, 3],
        ),
        (
            "bsim3_dc_vgs",
            "m2",
            &[("w", 5e-6), ("l", 0.25e-6)],
            [1, 3, 4, 5],
        ),
        (
            "bsim3_dc_vgs",
            "m2",
            &[("w", 7e-6), ("l", 0.35e-6)],
            [4, 1, 2, 3],
        ),
        (
            "bsim3_dc_vgs",
            "m3",
            &[("w", 2e-6), ("l", 0.18e-6)],
            [3, 1, 5, 4],
        ),
        (
            "bsim3_dc_vgs",
            "m3",
            &[("w", 3e-6), ("l", 0.2e-6)],
            [5, 2, 4, 1],
        ),
        ("bsim3_dc_vgs", "m3", geo, [1, 5, 3, 2]),
        (
            "bsim3_dc_vgs",
            "c0",
            &[("w", 10e-6), ("l", 2e-6)],
            [2, 5, 3, 4],
        ),
        (
            "bsim3_dc_vgs",
            "c0",
            &[("w", 12e-6), ("l", 1e-6)],
            [4, 3, 5, 1],
        ),
        (
            "bsim3_cv01",
            "c0h",
            &[("w", 10e-6), ("l", 2e-6)],
            [1, 2, 4, 5],
        ),
        (
            "bsim3_cv01",
            "c0f",
            &[("w", 10e-6), ("l", 2e-6)],
            [3, 4, 2, 1],
        ),
        (
            "bsim3_dc_vgs",
            "bn",
            &[("w", 3e-6), ("l", 0.6e-6)],
            [5, 4, 3, 2],
        ),
        ("bsim3_jct", "jn", geo, [2, 1, 3, 5]),
        (
            "bsim3_jct",
            "jn",
            &[
                ("w", 10e-6),
                ("l", 1e-6),
                ("as", 2e-11),
                ("ad", 3e-11),
                ("ps", 4e-6),
                ("pd", 6e-6),
            ],
            [3, 2, 1, 4],
        ),
        (
            "bsim3_inst",
            "dr",
            &[("w", 10e-6), ("l", 1e-6), ("nrd", 2.0), ("nrs", 3.0)],
            [4, 5, 1, 3],
        ),
    ];
    let devs: Vec<Dev> = devs
        .iter()
        .cycle()
        .take(devs.len() * rep)
        .copied()
        .collect();
    for temp in [27.0, 85.0] {
        let c = multi(&devs, temp);
        let mut run = default_run();
        run.temp = temp;
        run.bypass = kappa;
        run.bypass_bsim3 = kappa;
        run.bypass_iter1 = iter1;
        run.fastexp = fastexp;
        run.latent_bsim3 = lat;
        let (pa, mut ga) = plan_all(c.clone(), run).unwrap();
        let (pb, mut gb) = plan_all(c, run).unwrap();
        assert_eq!(pa.cells, pb.cells);
        let n = pa.n_unknowns();
        let ns = pa.n_states as usize;
        let mut sa = vec![vec![0.0; ns]; 4];
        let mut sb = vec![vec![0.0; ns]; 4];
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
        let mut seed = 0x9e37_79b9_7f4a_7c15u64 ^ temp.to_bits();
        let mut x = vec![0.0; n];
        let mut skips = 0;
        let mut t = 0.0;
        for (phase, nsteps) in [(Phase::DcOp, 1), (Phase::TranOp, 1), (Phase::Tran, 60)] {
            for (gs, tier) in [(&mut ga, Tier::Ref), (&mut gb, Tier::Fast)] {
                for g in gs.iter_mut() {
                    g.begin_phase(&PhaseCx { phase, tier, run });
                }
            }
            for stepno in 0..nsteps {
                let h = 1e-8 * (1.0 + rng(&mut seed));
                t += h;
                let mut ag = [0.0; 7];
                let gear = phase == Phase::Tran && stepno % 7 == 3;
                if phase == Phase::Tran {
                    if gear {
                        ag[0] = 1.5 / h;
                        ag[1] = -2.0 / h;
                        ag[2] = 0.5 / h;
                    } else {
                        ag[0] = 2.0 / h;
                        ag[1] = 1.0;
                    }
                }
                let mut dold = [0.0; 7];
                dold[0] = h;
                dold[1] = 0.9 * h;
                dold[2] = 1.2 * h;
                let step = StepCx {
                    run,
                    t,
                    h,
                    order: 2,
                    method: if gear { Method::Gear } else { Method::Trap },
                    ag,
                    delta_old: dold,
                    minbreak: 1e-15,
                    src_fact: 1.0,
                    src_lt: false,
                };
                // a retried attempt (S0 := S1, the same start iterate and random draws) after an
                // attempt that failed at its fourth load
                let attempts = if retry && phase == Phase::Tran && stepno % 3 == 1 {
                    2
                } else {
                    1
                };
                let (x_start, seed_start) = (x.clone(), seed);
                for attempt in 0..attempts {
                    if attempt > 0 {
                        for ss in [&mut sa, &mut sb] {
                            ss[0] = ss[1].clone();
                        }
                        x = x_start.clone();
                        seed = seed_start;
                    }
                    let iters = if attempt + 1 < attempts { 4 } else { 10u32 };
                    for iter in 0..iters {
                        // `iter1`: iteration 1 of a transient attempt in FLOAT at a guess near
                        // the last iterate (FSSPEC-2's predictor), where a record of an earlier
                        // attempt or step may be bypassed
                        let float1 = iter1 && phase == Phase::Tran && iter == 0;
                        let init = match (phase, stepno, iter) {
                            _ if float1 => Init::Float,
                            (Phase::Tran, _, 0) => Init::Pred,
                            (_, _, 0) => Init::Jct,
                            (_, _, 1) => Init::Fix,
                            _ => Init::Float,
                        };
                        if (iter < 3 && !float1) || rng(&mut seed) < 0.4 {
                            for v in x.iter_mut().skip(1) {
                                *v = (rng(&mut seed) - 0.4) * 8.0;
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
                            mode: Mode { phase, init },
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
                        assert_eq!(
                            outs[0], outs[1],
                            "T {temp} {phase:?} step {stepno} iter {iter}"
                        );
                    }
                }
                // the converged attempt's accept (LAT-1 stage 2: latent lanes' charges move to
                // the accepted point)
                if phase == Phase::Tran {
                    for (gs, ss) in [(&mut ga, &mut sa), (&mut gb, &mut sb)] {
                        let (s0, rest) = ss.split_first_mut().unwrap();
                        let mut st = States {
                            s0,
                            hist: [&rest[0], &rest[1], &rest[2]],
                        };
                        for g in gs.iter_mut() {
                            g.accept(&step, &x, &mut st);
                        }
                    }
                    let bits = |v: &Vec<f64>| v.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
                    assert_eq!(bits(&sa[0]), bits(&sb[0]), "accept: T {temp} step {stepno}");
                }
                for ss in [&mut sa, &mut sb] {
                    let s0 = ss[0].clone();
                    ss.rotate_right(1);
                    ss[1] = s0.clone();
                    ss[0] = s0;
                }
            }
        }
        assert!(skips > 50, "{skips}");
        if kappa > 0.0 {
            let count = |gs: &mut Vec<Box<dyn Group>>| {
                let mut n = [0u64; 3];
                for g in gs.iter() {
                    g.diagnostics(&mut |d| match d.key {
                        "fs:bypass:BSIM3:bypassed" => n[0] += d.count,
                        "fs:bypass:BSIM3:evaluated" => n[1] += d.count,
                        "fs:bypass:BSIM3:aged" => n[2] += d.count,
                        _ => {}
                    });
                }
                n
            };
            let (na, nb) = (count(&mut ga), count(&mut gb));
            assert!(na[0] > 50 && na[1] > 50, "{na:?}");
            // T1 exact skips evaluate nothing: its evaluations are at most T0's
            assert!(
                nb[0] <= na[0] && nb[1] <= na[1] && nb[0] > 0,
                "{na:?} {nb:?}"
            );
            // records of earlier steps are used only with `bypass_iter1`, and then they are
            assert_eq!(na[2] > 0, iter1, "{na:?}");
            assert_eq!(nb[2] > 0, iter1, "{nb:?}");
        }
        // LAT-1: the latent counts are the same in both tiers (latent lanes exist only in
        // transient FLOAT loads, where T1 does no exact skipping)
        let lcount = |gs: &mut Vec<Box<dyn Group>>| {
            let mut n = [0u64; 6];
            for g in gs.iter() {
                g.diagnostics(&mut |d| {
                    let k = [
                        "fs:latent:BSIM3:loads",
                        "fs:latent:BSIM3:wakes",
                        "fs:latent:BSIM3:refreshes",
                        "fs:latent:BSIM3:samples",
                        "fs:latent:BSIM3:masked",
                        "fs:latent:BSIM3:tripped",
                    ]
                    .iter()
                    .position(|k| *k == d.key);
                    if let Some(k) = k {
                        n[k] += d.count;
                    }
                });
            }
            n
        };
        let (la, lb) = (lcount(&mut ga), lcount(&mut gb));
        assert_eq!(la, lb);
        if lat > 0.0 {
            assert!(la[0] > 50 && la[1] > 0 && la[3] > 0, "{la:?}");
            // a latent lane spans steps only when iteration 1 may bypass: without `bypass_iter1`
            // iteration 1 is a PRED load, which wakes every latent lane
            assert_eq!(la[2] > 0, iter1, "{la:?}");
            assert_eq!(la[5], 0, "{la:?}");
        } else {
            assert_eq!(la, [0; 6]);
        }
    }
}

/// The capacitance matrix of the stamp is the derivative of the stored charges (central
/// differences of the kernel's charges, all capMods, random biases incl. reverse mode).
#[test]
fn bsim3_charge_derivatives() {
    let mut seed = 0x1234_5678_9abc_def1u64;
    let mut worst = 0.0f64;
    let (mut total, mut bad, mut bad_rev) = (0u64, 0u64, 0u64);
    for (dk, model) in [
        ("bsim3_dc_vgs", "pw"),
        ("bsim3_dc_vgs", "ft"),
        ("bsim3_dc_vgs", "m2"),
        ("bsim3_dc_vgs", "m3"),
        ("bsim3_dc_vgs", "c0"),
        ("bsim3_cv01", "c0h"),
        ("bsim3_cv01", "c0f"),
        ("bsim3_dc_p", "pp"),
    ] {
        let d = deck(dk);
        let (ty, mp) = &d.models[model];
        let ip = vec![("w".to_string(), 10e-6), ("l".to_string(), 1e-6)];
        let c = circuit1(ty, mp, &ip, 27.0);
        let p = params::resolve(&c, 0, 27.0, 27.0).unwrap();
        // node charges (d, g, s, b) of the full model incl. overlap and junctions, type frame
        let q = |v: [f64; 4]| -> [f64; 4] {
            let (vgs, vds, vbs) = (v[1] - v[2], v[0] - v[2], v[3] - v[2]);
            let o = kernel(&p, 1e-12, true, vgs, vds, vbs);
            let qgb = p.cgbo * (vgs - vbs);
            let (mut qg, mut qb, mut qd) = (o.qgate, o.qbulk, o.qdrn);
            if o.mode > 0.0 {
                qg += o.qgdo + o.qgso + qgb;
                qb -= qgb;
                qd -= o.qgdo;
            } else {
                qg += o.qgdo + o.qgso + qgb;
                qb -= qgb;
                let qs = qd - o.qgso;
                qd = -(qg + qb + qs);
            }
            let qdn = qd - o.qbd;
            let qbn = qb + o.qbd + o.qbs;
            [qdn, qg, -(qdn + qg + qbn), qbn]
        };
        let scale = p.core.cox_wl;
        let (b0, w0) = (bad, worst);
        worst = 0.0;
        for _ in 0..3000 {
            let v = [
                (rng(&mut seed) - 0.3) * 6.0,
                (rng(&mut seed) - 0.3) * 6.0,
                (rng(&mut seed) - 0.5) * 2.0,
                (rng(&mut seed) - 0.7) * 3.0,
            ];
            let circ = circuit1(ty, mp, &ip, 27.0);
            let (plan, mut g) = plan_all(circ, run_at(27.0)).unwrap();
            let cm = cap_matrix(&plan, &mut g.remove(0), v);
            // capMod 3 (BSIM3v3.3 VgDP): the bulk-derivative terms of the model code's
            // capacitances are not the charge derivatives (LTspice's AC agrees, bsim3_cv3); they
            // enter the d/s/b columns (mode exchange), so only the gate column is exact there
            for k in 0..4 {
                if p.flags.capmod == 3 && k != 1 {
                    continue;
                }
                let hh = 1e-6;
                let mut vp = v;
                let mut vm = v;
                vp[k] += hh;
                vm[k] -= hh;
                // real frame: Q = typ * Qt(typ * v): FD of Qt(typ * v) times typ
                let sg = p.typ;
                let (qp, qm) = (q(vp.map(|x| sg * x)), q(vm.map(|x| sg * x)));
                for r in 0..4 {
                    let fd = (qp[r] - qm[r]) / (2.0 * hh) * sg;
                    let e = (cm[r][k] - fd).abs() / scale;
                    worst = fs_testkit::nan_max(worst, e);
                    total += 1;
                    if e >= 3e-4 {
                        bad += 1;
                        if v[3] - v[2] <= 0.0 && v[3] - v[0] <= 0.0 {
                            bad_rev += 1;
                            if std::env::var("B3DBG").is_ok() {
                                eprintln!("{model} {v:?} C[{r}][{k}] {} fd {fd}", cm[r][k]);
                            }
                        }
                    }
                }
            }
        }
        eprintln!("  {model}: {} entries > 3e-4, worst {worst:.3e}", bad - b0);
        worst = fs_testkit::nan_max(worst, w0);
    }
    // BSIM3's capacitances are not exact charge derivatives everywhere under forward body bias
    // (inherited from the model code; LTspice's AC capacitances agree with ours, bsim3_cvb):
    // require exactness (1e-4 of CoxWL) at reverse-biased junctions and report the rest
    eprintln!(
        "bsim3 dQ/dV worst {worst:.3e} of CoxWL; {bad}/{total} entries > 3e-4 ({bad_rev} with both junctions reverse biased)"
    );
    assert_eq!(bad_rev, 0);
    assert!(bad * 50 < total, "{bad}/{total}");
}

/// AC matrices (rows/cols d, g, s, b) through `Group::ac_load` at the DC OP of `v`: G and C.
fn ac_matrices(plan: &MockPlan, g: &mut Box<dyn Group>, v: [f64; 4]) -> [[[f64; 4]; 4]; 2] {
    let (_, _, x, s0, mut cst, mut it) = point_full(plan, g, v, Phase::DcOp, 0.0);
    let ns = s0.len();
    let mut s0 = s0;
    let h = vec![0.0; ns];
    let mut st = States {
        s0: &mut s0,
        hist: [&h, &h, &h],
    };
    let mut step = vec![0.0; plan.n_cells(Class::Step)];
    let mut cc = [
        vec![0.0; cst.len()],
        vec![0.0; step.len()],
        vec![0.0; it.len()],
    ];
    let mut zr = [
        vec![0.0; cst.len()],
        vec![0.0; step.len()],
        vec![0.0; it.len()],
    ];
    let mut zi = [
        vec![0.0; cst.len()],
        vec![0.0; step.len()],
        vec![0.0; it.len()],
    ];
    {
        let [c0, c1, c2] = &mut cc;
        let [r0, r1, r2] = &mut zr;
        let [i0, i1, i2] = &mut zi;
        let mut ac = crate::api::AcStamp {
            g: [&mut cst, &mut step, &mut it],
            c: [c0, c1, c2],
            src_re: [r0, r1, r2],
            src_im: [i0, i1, i2],
        };
        assert_eq!(g.ac_support(), crate::api::AcSupport::Static);
        g.ac_load(
            &crate::api::AcCx {
                run: plan.run,
                tier: Tier::Ref,
            },
            &x,
            &mut st,
            &mut ac,
        )
        .unwrap();
    }
    let mut out = [[[0.0; 4]; 4]; 2];
    let n = plan.n_unknowns();
    let mut gm = vec![vec![0.0; n]; n];
    let mut cm = vec![vec![0.0; n]; n];
    for c in &plan.cells {
        let k = crate::api::class_index(c.class);
        let (gv, cv) = match k {
            0 => (cst[c.id as usize], cc[0][c.id as usize]),
            1 => (step[c.id as usize], cc[1][c.id as usize]),
            _ => (it[c.id as usize], cc[2][c.id as usize]),
        };
        if let Target::Matrix(r, q) = c.target {
            gm[r as usize][q as usize] += gv;
            cm[r as usize][q as usize] += cv;
        }
    }
    assert_eq!(n, 5, "AC test without internal nodes");
    for r in 0..4 {
        for k in 0..4 {
            out[0][r][k] = gm[r + 1][k + 1];
            out[1][r][k] = cm[r + 1][k + 1];
        }
    }
    out
}

/// `.ac` through the AC contract (`ac_load`) against LTspice's complex currents of the C-V
/// probes: real parts (G incl. gmin) and imaginary parts (w*C).
#[test]
fn bsim3_ac_load_vs_ltspice() {
    let w = 1.0e6;
    let mut worst = [0.0f64; 2];
    for (name, vb) in [
        ("bsim3_cv2", -0.5),
        ("bsim3_cv3", -0.5),
        ("bsim3_cv01", -0.5),
        ("bsim3_cvb", 0.3),
    ] {
        let Some(fx) = fixture(name) else {
            continue;
        };
        let d = deck(name);
        let names: Vec<String> = fx["names"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| n.as_str().unwrap().into())
            .collect();
        let rows = fx["rows"].as_array().unwrap();
        for (k, (inst, _, _, _)) in d.insts.iter().enumerate() {
            let vd = if (k / 3) % 2 == 0 { 0.1 } else { 2.0 };
            let colx = [1usize, 0, 3][k % 3];
            let (plan, mut g) = plan_inst(&d, inst, 27.0);
            let scale = params::resolve(&plan.circuit, 0, 27.0, 27.0)
                .unwrap()
                .core
                .cox_wl;
            for row in rows.iter().step_by(5) {
                let row = row.as_array().unwrap();
                let vg = row[0][0].as_f64().unwrap();
                let [gm, cm] = ac_matrices(&plan, &mut g, [vd, vg, 0.0, vb]);
                for (t, r) in [("id", 0usize), ("ig", 1), ("ib", 3)] {
                    let ci = col(&names, &format!("{t}({inst})"));
                    let (re, im) = (row[ci][0].as_f64().unwrap(), row[ci][1].as_f64().unwrap());
                    let eg = (gm[r][colx] - re).abs() / fs_spec::fmax(re.abs(), 1e-12);
                    let ec = (cm[r][colx] - im / w).abs() / (scale + 1e-4 * re.abs() / w);
                    // LTspice's own Newton tolerance on the OP (default reltol) bounds G
                    worst[0] = fs_testkit::nan_max(worst[0], eg);
                    worst[1] = fs_testkit::nan_max(worst[1], ec);
                }
            }
        }
    }
    eprintln!(
        "bsim3 ac_load: G worst rel {:.3e}, C worst {:.3e} of CoxWL",
        worst[0], worst[1]
    );
    assert!(worst[0] < 1e-6 && worst[1] < 1e-5, "{worst:?}");
}

/// Parameter handling (probe bsim3_params): VERSION=3.3.0 and TOXM are implemented and match
/// LTspice (in `bsim3_dc_vs_ltspice`); NQS, capMod 4, mobMod 4, xpart < 0 and acnqsMod decline
/// with their keys (LTspice runs them, FSSPEC-1 is stricter). m8's lmlt/xl/xw are keys LTspice
/// ignores: planned, and in `bsim3_dc_vs_ltspice`.
#[test]
fn bsim3_declines() {
    let d = deck("bsim3_params");
    for (inst, key) in [
        ("m2", "lt:model:BSIM3:nqsmod"),
        ("m3", "lt:model:BSIM3:capmod"),
        ("m4", "lt:model:BSIM3:mobmod"),
        ("m5", "lt:model:BSIM3:xpart"),
        ("m6", "lt:model:BSIM3:acnqsmod"),
    ] {
        let e = try_plan_inst(&d, inst, 27.0)
            .err()
            .unwrap_or_else(|| panic!("{inst} planned"));
        assert_eq!(e.key, key);
    }
    for inst in ["m1", "m7", "m8"] {
        assert!(try_plan_inst(&d, inst, 27.0).is_ok());
    }
}

/// Resolve one nmos instance (W=10u L=1u, `ip` more) of a base card plus `extra` at 60 °C.
fn resolve_keys(extra: &[&str], ip: &[&str]) -> Result<params::B3Inst, crate::api::Decline> {
    let mut mp = kv(&[
        "tox=1e-8",
        "vth0=0.5",
        "u0=0.04",
        "js=1e-5",
        "pb=0.8",
        "cjsw=1e-9",
    ]);
    mp.extend(kv(extra));
    let mut ipv = kv(&["w=10u", "l=1u", "ps=24u", "pd=24u"]);
    ipv.extend(kv(ip));
    let c = circuit1("nmos", &mp, &ipv, 60.0);
    params::resolve(&c, 0, 60.0, 27.0)
}

/// The aliases LTspice resolves (probe bsim3_alias: bit-equal runs)
/// give the same resolved instance as their targets, change it against the base card, and the
/// later of alias and target wins.
#[test]
fn bsim3_aliases() {
    let r = |e: &[&str]| resolve_keys(e, &[]).unwrap();
    let base = r(&[]);
    for (a, b) in [
        (&["tref=50"][..], &["tnom=50"][..]),
        (&["vtho=0.9"], &["vth0=0.9"]),
        (&["lvtho=0.1"], &["lvth0=0.1"]),
        (&["wvtho=0.1"], &["wvth0=0.1"]),
        (&["pvtho=0.1"], &["pvth0=0.1"]),
        (&["ld=0.1u"], &["lint=0.1u"]),
        (&["wd=0.1u"], &["wint=0.1u"]),
        (&["n=1.5"], &["nj=1.5"]),
        (&["php=0.4"], &["pbsw=0.4"]),
        (&["tnom=50", "tref=80"], &["tnom=80"]),
        (&["tref=80", "tnom=50"], &["tnom=50"]),
        (&["vtho=0.9", "vth0=0.7"], &["vth0=0.7"]),
        (&["nj=1.2", "n=1.5"], &["nj=1.5"]),
    ] {
        let (x, y) = (r(a), r(b));
        assert_eq!(x, y, "{a:?} vs {b:?}");
        assert_ne!(x, base, "{a:?} has no effect");
    }
}

/// Model RD/RS are series resistances of RD/M ohms (probes bsim3_alias, bsim3_rdrs:
/// bit-equal to an external resistor), RSH*NRD (NRS) takes precedence when positive, and
/// RD/RS <= 0 add none.
#[test]
fn bsim3_rd_rs() {
    let p = resolve_keys(&["rd=300", "rs=200"], &["m=2"]).unwrap();
    assert_eq!(
        (p.gdrain, p.gsource),
        (2.0 * (1.0 / 300.0), 2.0 * (1.0 / 200.0))
    );
    let p = resolve_keys(&["rd=500", "rs=100", "rsh=10"], &["nrd=5"]).unwrap();
    assert_eq!((p.gdrain, p.gsource), (1.0 / 50.0, 1.0 / 100.0));
    let p = resolve_keys(&["rd=0", "rs=-5"], &[]).unwrap();
    assert_eq!((p.gdrain, p.gsource), (0.0, 0.0));
}

/// Keys LTspice ignores (`params::IGNORED`; "Ignoring BSIM parameter" or "Unrecognized
/// parameter ... ignored") resolve as the base card and are counted for the once-per-model
/// diagnostic; noise keys are accepted without effect and not counted; keys LTspice uses but
/// fastspice does not implement and unprobed keys decline (`tt` and `dtoxcv`: see the tests).
#[test]
fn bsim3_ignored_keys() {
    let base = resolve_keys(&[], &[]).unwrap();
    assert_eq!(base.ignored, 0);
    for k in params::IGNORED {
        let kv = format!("{k}=1");
        let p = resolve_keys(&[&kv], &[]).unwrap();
        assert_eq!(p.ignored, 1, "{k}");
        assert_eq!(params::B3Inst { ignored: 0, ..p }, base, "{k}");
    }
    let p = resolve_keys(
        &["binflag=1", "php=0.4", "cta=1e-3", "tref=50", "acm=2"],
        &[],
    );
    assert_eq!(p.unwrap().ignored, 3);
    let p = resolve_keys(&["lintnoi=1e-7", "nlev=2", "gdsnoi=2"], &[]).unwrap();
    assert_eq!(p, base);
    for k in ["bogus", "ltt", "lphp2"] {
        let kv = format!("{k}=1e-9");
        let e = resolve_keys(&[&kv], &[]).expect_err(k);
        assert_eq!(e.key, format!("lt:model:BSIM3:param:{k}"));
    }
}

/// `dtoxcv` declines on capMod 1 and 2 (LTspice's small non-reciprocal
/// charge change is not modelled), is the capMod 3 charge-centroid oxide `toxp = tox - dtoxcv`
/// (`toxp <= 0` declines) and has no effect on capMod 0; `tt` is stored, `tt < 0` declines; with
/// both absent or 0 the instance is the base card.
#[test]
fn bsim3_tt_dtoxcv_keys() {
    for cm in ["capmod=1", "capmod=2"] {
        let e = resolve_keys(&[cm, "dtoxcv=1e-9"], &[]).expect_err(cm);
        assert_eq!(e.key, "lt:model:BSIM3:param:dtoxcv");
        assert!(resolve_keys(&[cm, "dtoxcv=0"], &[]).is_ok(), "{cm}");
    }
    let base3 = resolve_keys(&["capmod=3"], &[]).unwrap();
    assert_eq!(
        resolve_keys(&["capmod=3", "dtoxcv=0", "tt=0"], &[]).unwrap(),
        base3
    );
    let p = resolve_keys(&["capmod=3", "dtoxcv=5e-9"], &[]).unwrap();
    assert_eq!(p.core.toxp, 5e-9);
    assert_eq!(p.core.coxp, 3.453133e-11 / 5e-9);
    assert_eq!(p.core.cox, base3.core.cox);
    assert!(p.dtoxcv3 && !base3.dtoxcv3);
    let e = resolve_keys(&["capmod=3", "dtoxcv=1e-8"], &[]).expect_err("toxp 0");
    assert_eq!(e.key, "lt:model:BSIM3:value:dtoxcv");
    let base0 = resolve_keys(&["capmod=0"], &[]).unwrap();
    // capMod 0: only the capMod 3 fields differ (the C-V of capMod 0 never reads them)
    let mut p = resolve_keys(&["capmod=0", "dtoxcv=5e-9"], &[]).unwrap();
    (p.core.coxp, p.core.toxp) = (base0.core.coxp, base0.core.toxp);
    assert_eq!(p, base0);
    assert_eq!(resolve_keys(&["tt=1e-7"], &[]).unwrap().core.tt, 1e-7);
    let e = resolve_keys(&["tt=-1e-9"], &[]).expect_err("tt < 0");
    assert_eq!(e.key, "lt:model:BSIM3:value:tt");
}

/// Cost per instance evaluation (`cargo test --release bsim3_bench -- --ignored --nocapture`,
/// one core): 64 instances of the corpus-style capMod-2 card in a transient FLOAT iteration with
/// every instance's inputs changed (no skipping), T0 and T1.
#[test]
#[ignore]
fn bsim3_bench() {
    let geo: &[(&str, f64)] = &[("w", 1e-3), ("l", 1e-6), ("ps", 2.1e-3), ("pd", 2.1e-3)];
    let devs: Vec<Dev> = (0..64)
        .map(|k| {
            (
                "bsim3_dc_vgs",
                "pw",
                geo,
                [
                    1 + (k % 5) as u32,
                    1 + ((k + 1) % 5) as u32,
                    1 + ((k + 2) % 5) as u32,
                    1 + ((k + 2) % 5) as u32,
                ],
            )
        })
        .collect();
    let c = multi(&devs, 27.0);
    let run = default_run();
    for tier in [Tier::Ref, Tier::Fast] {
        let (p, mut gs) = plan_all(c.clone(), run).unwrap();
        let ns = p.n_states as usize;
        let mut s = vec![vec![0.0; ns]; 4];
        let mut it = vec![0.0; p.n_cells(Class::Iter)];
        let nd = p.n_decisions as usize;
        let (mut bits, mut cross) = (vec![false; nd], vec![0.0; nd]);
        for g in gs.iter_mut() {
            g.begin_phase(&PhaseCx {
                phase: Phase::Tran,
                tier,
                run,
            });
        }
        let mut ag = [0.0; 7];
        ag[0] = 2e9;
        ag[1] = 1.0;
        let step = StepCx {
            run,
            t: 1e-9,
            h: 1e-9,
            order: 2,
            method: Method::Trap,
            ag,
            delta_old: [1e-9; 7],
            minbreak: 0.0,
            src_fact: 1.0,
            src_lt: false,
        };
        let n = p.n_unknowns();
        let mut x = vec![0.0; n];
        let mut seed = 5u64;
        let reps = 4000;
        let mut evals = 0u64;
        let t0 = std::time::Instant::now();
        for r in 0..reps {
            for v in x.iter_mut().skip(1) {
                *v = (rng(&mut seed) - 0.3) * 4.0;
            }
            let cx = IterCx {
                step: &step,
                mode: Mode {
                    phase: Phase::Tran,
                    init: if r == 0 { Init::Jct } else { Init::Float },
                },
                iter: 2,
                lin_check: false,
            };
            let (s0, rest) = s.split_first_mut().unwrap();
            let mut st = States {
                s0,
                hist: [&rest[0], &rest[1], &rest[2]],
            };
            for g in gs.iter_mut() {
                let _ = g
                    .eval_iter(
                        tier,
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
            }
            evals += devs.len() as u64;
        }
        let dt = t0.elapsed().as_secs_f64();
        eprintln!(
            "bsim3 {tier:?}: {:.1} ns per instance evaluation",
            dt / evals as f64 * 1e9
        );
    }
}

/// Charges and DC current are continuous across the mode change (vds = 0) for every capMod
/// and partition (node charges in the real frame at vds = -e and +e).
#[test]
fn bsim3_mode_change_continuity() {
    for (dk, model) in [
        ("bsim3_dc_vgs", "pw"),
        ("bsim3_dc_vgs", "ft"),
        ("bsim3_dc_vgs", "m2"),
        ("bsim3_dc_vgs", "m3"),
        ("bsim3_dc_vgs", "c0"),
        ("bsim3_cv01", "c0h"),
        ("bsim3_cv01", "c0f"),
    ] {
        let d = deck(dk);
        let (ty, mp) = &d.models[model];
        let ip = vec![("w".to_string(), 10e-6), ("l".to_string(), 1e-6)];
        let c = circuit1(ty, mp, &ip, 27.0);
        let p = params::resolve(&c, 0, 27.0, 27.0).unwrap();
        let q = |vgs: f64, vds: f64, vbs: f64| -> [f64; 4] {
            let o = kernel(&p, 1e-12, true, vgs, vds, vbs);
            let qgb = p.cgbo * (vgs - vbs);
            let (mut qg, mut qb, mut qd) = (o.qgate, o.qbulk, o.qdrn);
            qg += o.qgdo + o.qgso + qgb;
            qb -= qgb;
            if o.mode > 0.0 {
                qd -= o.qgdo;
            } else {
                let qs = qd - o.qgso;
                qd = -(qg + qb + qs);
            }
            [qd - o.qbd, qg, -(qd + qg + qb + o.qbs), qb + o.qbd + o.qbs]
        };
        let scale = p.core.cox_wl;
        let mut worst = 0.0f64;
        for k in 0..80 {
            let vgs = -1.0 + 0.0625 * k as f64;
            for vbs in [0.0, -1.0] {
                let e = 1e-9;
                let (a, b) = (q(vgs, -e, vbs), q(vgs, e, vbs));
                for r in 0..4 {
                    worst = fs_testkit::nan_max(worst, (a[r] - b[r]).abs() / scale);
                }
            }
        }
        eprintln!("{model}: charge jump across vds = 0: {worst:.3e} of CoxWL");
        assert!(worst < 1e-6, "{model}: {worst}");
    }
}

/// Third quadrant with bulk tied to source (power MOSFETs during dead time): the mode frame has
/// forward body bias; the stamp's capacitances against central differences of the charges.
#[test]
#[ignore]
fn bsim3_third_quadrant_caps() {
    for model in ["pw", "ft", "m3", "c0"] {
        let d = deck("bsim3_dc_vgs");
        let (ty, mp) = &d.models[model];
        let ip = vec![("w".to_string(), 10e-6), ("l".to_string(), 1e-6)];
        let circ = circuit1(ty, mp, &ip, 27.0);
        let p = params::resolve(&circ, 0, 27.0, 27.0).unwrap();
        let scale = p.core.cox_wl;
        let q = |v: [f64; 4]| -> [f64; 4] {
            let (vgs, vds, vbs) = (v[1] - v[2], v[0] - v[2], v[3] - v[2]);
            let o = kernel(&p, 1e-12, true, vgs, vds, vbs);
            let qgb = p.cgbo * (vgs - vbs);
            let (mut qg, mut qb, mut qd) = (o.qgate, o.qbulk, o.qdrn);
            qg += o.qgdo + o.qgso + qgb;
            qb -= qgb;
            if o.mode > 0.0 {
                qd -= o.qgdo;
            } else {
                let qs = qd - o.qgso;
                qd = -(qg + qb + qs);
            }
            let qdn = qd - o.qbd;
            let qbn = qb + o.qbd + o.qbs;
            [qdn, qg, -(qdn + qg + qbn), qbn]
        };
        let mut acc = fs_testkit::Worst::new();
        for vd in [-0.2, -0.5, -0.8, -1.2] {
            for k in 0..9 {
                let vg = -1.0 + 0.5 * k as f64;
                let v = [vd, vg, 0.0, 0.0];
                let (plan, mut g) = plan_all(circuit1(ty, mp, &ip, 27.0), run_at(27.0)).unwrap();
                let cm = cap_matrix(&plan, &mut g.remove(0), v);
                for c in 0..4 {
                    let h = 1e-6;
                    let (mut vp, mut vm) = (v, v);
                    vp[c] += h;
                    vm[c] -= h;
                    let (a, b) = (q(vp), q(vm));
                    for r in 0..4 {
                        let fd = (a[r] - b[r]) / (2.0 * h);
                        let e = (cm[r][c] - fd).abs() / scale;
                        acc.add(e, (v, r, c));
                    }
                }
            }
        }
        let (e, (v, r, c)) = acc.result(&format!("{model} dQ/dV"), 16);
        let worst = (e, v, r, c);
        eprintln!(
            "{model}: worst {:.3e} of CoxWL at {:?} C[{}][{}]",
            worst.0, worst.1, worst.2, worst.3
        );
    }
}

/// The DC stamp is the exact Jacobian of the terminal currents (central differences of the
/// converged load's currents, all cards, random biases incl. reverse mode and forward body bias).
#[test]
fn bsim3_dc_jacobian() {
    let mut seed = 0x5eed_u64;
    for (dk, model) in [
        ("bsim3_dc_vgs", "pw"),
        ("bsim3_dc_vgs", "ft"),
        ("bsim3_dc_vgs", "m2"),
        ("bsim3_dc_vgs", "m3"),
        ("bsim3_dc_vgs", "df"),
        ("bsim3_dc_vgs", "bn"),
        ("bsim3_dc_p", "pp"),
        ("bsim3_jct", "jn"),
    ] {
        let d = deck(dk);
        let (ty, mp) = &d.models[model];
        let ip = vec![("w".to_string(), 10e-6), ("l".to_string(), 1e-6)];
        let (plan, mut g) = plan_all(circuit1(ty, mp, &ip, 27.0), run_at(27.0)).unwrap();
        let mut g = g.remove(0);
        let mut acc = fs_testkit::Worst::new();
        for _ in 0..400 {
            let v = [
                (rng(&mut seed) - 0.4) * 5.0,
                (rng(&mut seed) - 0.3) * 5.0,
                0.0,
                (rng(&mut seed) - 0.7) * 2.0,
            ];
            let (i0, a) = point(&plan, &mut g, v, Phase::DcOp, 0.0);
            for c in 0..4 {
                let hh = 1e-6;
                let (mut vp, mut vm) = (v, v);
                vp[c] += hh;
                vm[c] -= hh;
                let (ip_, _) = point(&plan, &mut g, vp, Phase::DcOp, 0.0);
                let (im_, _) = point(&plan, &mut g, vm, Phase::DcOp, 0.0);
                for r in 0..4 {
                    let fd = (ip_[r] - im_[r]) / (2.0 * hh);
                    let scale = fs_spec::fmax(
                        a[r + 1]
                            .iter()
                            .fold(0.0f64, |m, x| fs_spec::fmax(m, x.abs())),
                        1e-9,
                    );
                    let e = (a[r + 1][c + 1] - fd).abs() / scale;
                    acc.add(e, (v, r, c));
                }
            }
            let _ = i0;
        }
        let (e, (v, r, c)) = acc.result(&format!("{model} DC Jacobian"), 16);
        let worst = (e, v, r, c);
        eprintln!(
            "{model}: DC Jacobian worst {:.3e} (rel. to the row's largest entry) at {:?} [{}][{}]",
            worst.0, worst.1, worst.2, worst.3
        );
        assert!(worst.0 < 1e-3, "{model}");
    }
}

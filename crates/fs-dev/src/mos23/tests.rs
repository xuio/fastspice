//! MOS2/MOS3 against LTspice 17.2.4 fixtures (tests/fixtures/ltspice/devprobe/m{2,3}_*.json)
//! and T0 ≡ T1.

use fs_ir::{GROUND, InstKind};

use super::*;
use crate::devlanes::testutil::{
    Worst, ac_column, assert_worst, cap_matrix, dc_check, dc_point, deck, fixture, plan_single,
    run_of, s1_oracle, single, t0_equals_t1,
};

const PROBES: &[&str] = &["id"];

/// Id–Vds families (reverse mode, body bias, pmos, RD/RS, defaults, the corpus-like power
/// device with KP = 100, VMAX/THETA/ETA/KAPPA, NSUB/XJ/LD/WD/DELTA/NFS) for level 3.
#[test]
fn mos3_dc_vs_ltspice() {
    let res = dc_check("m3_dc", InstKind::Mos3, PROBES, 1e3, 1e-13, &[]);
    assert_worst(&res, 1e-7);
}

/// The same families for level 2 (LAMBDA, UCRIT/UEXP, NEFF, NFS, XJ).
#[test]
fn mos2_dc_vs_ltspice() {
    let res = dc_check(
        "m2_dc",
        InstKind::Mos2,
        PROBES,
        1e3,
        1e-13,
        &["m1", "m2", "m5", "m6", "m7"],
    );
    assert_worst(&res, 1e-7);
}

/// Small-signal capacitances (AC on g, d, s, b) against `G + jwC` at 1 Hz and 1 MHz: the
/// intrinsic charge model (TOX given or the 0.1 µm default), overlap and junction caps.
fn cv_check(name: &str, kind: InstKind) {
    let (Some(c), Some((names, rows))) = (deck(name), fixture(name)) else {
        eprintln!("skip {name}: deck or fixture not present");
        return;
    };
    let run = run_of(&c);
    let col = |n: &str| names.iter().position(|x| x == n);
    let mut worst = Worst::default();
    let mut n = 0;
    for (i, inst) in c.instances.iter().enumerate() {
        if inst.kind != kind {
            continue;
        }
        let level = if kind == InstKind::Mos2 { 2 } else { 3 };
        if resolve(&c, i as u32, level, run.temp, run.tnom).is_err() {
            continue;
        }
        let name_l = inst.name.to_lowercase();
        let tag = &name_l[1..];
        let driven = format!("{}{}", &tag[tag.len() - 1..], tag);
        let (sc, tnames) = single(&c, i as u32);
        let n_ir = sc.unknowns.len();
        let mut dev = plan_single(sc, run, Phase::DcOp);
        let bias = |node: &str| -> f64 {
            c.instances
                .iter()
                .find(|s| {
                    s.kind == InstKind::Vsource
                        && s.terminals[1] == GROUND
                        && c.unknowns[s.terminals[0] as usize]
                            .name
                            .eq_ignore_ascii_case(node)
                })
                .and_then(|s| s.source.as_ref().and_then(|src| src.dc))
                .unwrap_or(0.0)
        };
        let nz: Vec<&String> = tnames.iter().filter(|t| *t != "0").collect();
        let v: Vec<f64> = nz.iter().map(|t| bias(t)).collect();
        let (x, s0, g) = dc_point(&mut dev, &v).expect("DC solution");
        // core-owned overlap capacitances: add them to the charge matrix like the core does
        let mut cm = cap_matrix(&mut dev, &x, &s0, &g);
        for &(_, a, b, cap, _) in &dev.plan.caps {
            let (a, b) = (a as usize, b as usize);
            cm[a][a] += cap;
            cm[b][b] += cap;
            cm[a][b] -= cap;
            cm[b][a] -= cap;
        }
        let drive = 1 + nz.iter().position(|t| **t == driven).unwrap();
        // terminal unknowns 1..=4 are d g s b; LTspice reports Id, Ig, Is, Ib
        for (row, f) in [(0usize, 1.0), (1, 1e6)] {
            let w = 2.0 * std::f64::consts::PI * f;
            let y = ac_column(&g, &cm, n_ir, drive, w);
            for (k, tn) in ["id", "ig", "is", "ib"].iter().enumerate() {
                let Some(j) = col(&format!("{tn}({name_l})")) else {
                    continue;
                };
                let (lr, li) = (rows[row][2 * j], rows[row][2 * j + 1]);
                let mag = (lr * lr + li * li).sqrt();
                let floor = 1e-13 * w + 1e-15 + 1e-9 * mag;
                // LTspice's AC matrix omits the drain-source gmin (mos1): real parts
                // of the d/s rows may differ by M*gmin
                let gfloor = if f == 1.0 { 1.5e-12 } else { 0.0 };
                worst.add(y[k].0, lr, floor + gfloor, || {
                    format!("{name_l} f={f} {tn} re")
                });
                worst.add(y[k].1, li, floor, || format!("{name_l} f={f} {tn} im"));
                n += 1;
            }
        }
    }
    eprintln!("{name}: {n} values, worst {:.3e} {}", worst.err, worst.what);
    assert!(n > 50);
    assert!(worst.err < 1e-6, "{}", worst.what);
}

#[test]
fn mos3_cv_vs_ltspice() {
    cv_check("m3_cv", InstKind::Mos3);
}

#[test]
fn mos2_cv_vs_ltspice() {
    cv_check("m2_cv", InstKind::Mos2);
}

/// FSSPEC-2 S1 rule: a passing `lin_check` load matches the previous load's
/// linearization at x1 (`s1_oracle`); tiny steps pass, large ones fail.
#[test]
fn mos23_s1_oracle() {
    let (mut p, mut f) = ((0, 0), (0, 0));
    for (k, (name, kind)) in [
        ("m3_dc", InstKind::Mos3),
        ("m2_dc", InstKind::Mos2),
        ("m3_cv", InstKind::Mos3),
    ]
    .iter()
    .enumerate()
    {
        let Some(c) = deck(name) else {
            continue;
        };
        let level = if *kind == InstKind::Mos2 { 2 } else { 3 };
        // one device per circuit: a trial passes only if every instance passes
        for i in 0..c.instances.len().min(6) {
            if c.instances[i].kind != *kind || resolve(&c, i as u32, level, 27.0, 27.0).is_err() {
                continue;
            }
            let mut only = c.clone();
            only.instances = vec![c.instances[i].clone()];
            let run = run_of(&c);
            for (j, dv) in [1e-7, 1e-4, 0.5].into_iter().enumerate() {
                let seed = 0x5a + (k * 64 + i * 3 + j) as u64;
                let r = s1_oracle(&only, run, seed, 40, 1.5, dv, 2.0);
                if j == 0 {
                    p = (p.0 + r.0, p.1 + r.1);
                } else if j == 2 {
                    f = (f.0 + r.0, f.1 + r.1);
                }
            }
        }
    }
    eprintln!("mos23 S1 oracle: tiny steps pass/fail {p:?}, large {f:?}");
    assert!(p.0 > p.1, "tiny steps mostly pass");
    assert!(f.1 > 0, "large steps fail");
}

/// T0 ≡ T1 at random iterates through all modes and phases.
#[test]
fn mos23_t0_equals_t1() {
    let mut total = 0;
    for (k, (name, kind)) in [
        ("m3_dc", InstKind::Mos3),
        ("m2_dc", InstKind::Mos2),
        ("m3_cv", InstKind::Mos3),
    ]
    .iter()
    .enumerate()
    {
        let Some(c) = deck(name) else {
            continue;
        };
        let mut only = c.clone();
        let level = if *kind == InstKind::Mos2 { 2 } else { 3 };
        let ok: Vec<bool> = (0..c.instances.len())
            .map(|i| {
                c.instances[i].kind == *kind && resolve(&c, i as u32, level, 27.0, 27.0).is_ok()
            })
            .collect();
        let mut k2 = 0;
        only.instances.retain(|_| {
            k2 += 1;
            ok[k2 - 1]
        });
        only.instances.truncate(24);
        let run = run_of(&c);
        for vr in [1.0, 5.0] {
            total += t0_equals_t1(&only, run, 0x3053 + k as u64, 30, vr);
        }
    }
    eprintln!("mos23 T0 = T1 over {total} evaluations");
    assert!(total > 100);
}

/// Parameter isolation (one level-2/3 feature at a time): NSUB, XJ, PHI, NFS, DELTA, LD/WD, VMAX.
#[test]
fn mos23_isolation_vs_ltspice() {
    let r2 = dc_check(
        "m23_var",
        InstKind::Mos2,
        PROBES,
        1e3,
        1e-13,
        &["m1", "m4", "m5"],
    );
    let r3 = dc_check("m23_var", InstKind::Mos3, PROBES, 1e3, 1e-13, &[]);
    assert_worst(&r2, 1e-7);
    assert_worst(&r3, 1e-7);
}

/// Kernel timing on the quiet host: `cargo test --release -p fs-dev mos23_kernel_timing --
/// --ignored --nocapture` (one core).
#[test]
#[ignore]
fn mos23_kernel_timing() {
    let Some(c) = deck("m3_dc") else {
        return;
    };
    let mut only = c.clone();
    only.instances.retain(|i| i.kind == InstKind::Mos3);
    // 64 instances: replicate the deck's devices
    let base = only.instances.clone();
    while only.instances.len() < 64 {
        only.instances.extend(base.iter().cloned());
    }
    only.instances.truncate(64);
    let run = run_of(&c);
    let (t0, t1, t1h) = crate::devlanes::testutil::bench_group(&only, run, 20000);
    eprintln!(
        "mos23 kernel: T0 {t0:.1} ns/eval, T1 no-hit {t1:.1} ns/eval, T1 all-hit {t1h:.1} ns/eval"
    );
}

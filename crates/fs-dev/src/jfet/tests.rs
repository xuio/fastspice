//! JFET against LTspice 17.2.4 fixtures (tests/fixtures/ltspice/devprobe/j_*.json) and T0 ≡ T1.

use fs_ir::{GROUND, InstKind};

use super::*;
use crate::devlanes::testutil::{
    Rng, Worst, ac_column, assert_worst, cap_matrix, dc_check, dc_point, deck, fixture,
    plan_single, run_of, s1_oracle, single, t0_equals_t1,
};

const PROBES: &[&str] = &["id", "ig", "is"];

/// Id–Vds families at gate steps (incl. forward gate): defaults, BETA/VTO/LAMBDA, B, RD/RS with
/// area, pjf, IS/N, ISR/NR. (J7/J8 with ALPHA/VK decline)
#[test]
fn jfet_dc_vs_ltspice() {
    let res = dc_check(
        "j_dc",
        InstKind::Jfet,
        PROBES,
        0.5,
        1e-14,
        &["j1", "j2", "j3", "j4", "j5", "j6"],
    );
    assert_worst(&res, 1e-7);
}

/// `.temp 85`: VTOTC, BETATCE, XTI, IS/N, ISR/NR, TNOM, instance temp.
#[test]
fn jfet_temp_vs_ltspice() {
    let res = dc_check(
        "j_temp",
        InstKind::Jfet,
        PROBES,
        0.5,
        1e-14,
        &["j1", "j2", "j4", "j6"],
    );
    assert_worst(&res, 1e-7);
}

/// j_ac: the small-signal admittance (AC on G or D) against `G + jwC`: CGS/CGD with PB, FC, M,
/// RD/RS, gate diode and recombination, pjf, B.
#[test]
fn jfet_ac_vs_ltspice() {
    let (Some(c), Some((names, rows))) = (deck("j_ac"), fixture("j_ac")) else {
        eprintln!("skip j_ac: deck or fixture not present");
        return;
    };
    let run = run_of(&c);
    let col = |n: &str| names.iter().position(|x| x == n);
    let mut worst = Worst::default();
    let mut n = 0;
    for (i, inst) in c.instances.iter().enumerate() {
        if inst.kind != InstKind::Jfet {
            continue;
        }
        let name = inst.name.to_lowercase();
        if name.starts_with("jc") {
            // ALPHA/VK: G here is the DC one; LTspice's AC matrix differs (e2e_ltcards)
            continue;
        }
        let tag = &name[1..];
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
        let cm = cap_matrix(&mut dev, &x, &s0, &g);
        let drive = 1 + nz.iter().position(|t| **t == driven).unwrap();
        let term_names: Vec<&str> = tnames
            .iter()
            .enumerate()
            .filter(|(_, t)| *t != "0")
            .map(|(k, _)| ["id", "ig", "is"][k])
            .collect();
        for (row, f) in [(0usize, 1.0), (1, 1e6)] {
            let w = 2.0 * std::f64::consts::PI * f;
            let y = ac_column(&g, &cm, n_ir, drive, w);
            for (k, tn) in term_names.iter().enumerate() {
                let Some(j) = col(&format!("{tn}({name})")) else {
                    continue;
                };
                let (lr, li) = (rows[row][2 * j], rows[row][2 * j + 1]);
                let mag = (lr * lr + li * li).sqrt();
                if mag > 1e3 {
                    continue;
                }
                let floor = 1e-13 * w + 1e-15 + 1e-9 * mag;
                worst.add(y[k].0, lr, floor, || format!("{name} f={f} {tn} re"));
                worst.add(y[k].1, li, floor, || format!("{name} f={f} {tn} im"));
                n += 1;
            }
        }
    }
    eprintln!("j_ac: {n} values, worst {:.3e} {}", worst.err, worst.what);
    assert!(n > 20);
    assert!(worst.err < 1e-6, "{}", worst.what);
}

/// The lane fetlim equals the scalar spec function bit for bit.
#[test]
fn fetlim_lanes_match_spec() {
    let mut r = Rng(0xfe71);
    for _ in 0..50000 {
        let v: [f64; 6] = core::array::from_fn(|_| r.range(-12.0, 12.0));
        let (a0, l0) = fs_spec::limit::fetlim(v[0], v[1], v[2]);
        let (a1, l1) = fs_spec::limit::fetlim(v[3], v[4], v[5]);
        let (w, m) = fetlim(
            F2::new(v[0], v[3]),
            F2::new(v[1], v[4]),
            F2::new(v[2], v[5]),
        );
        assert_eq!((w.get(0).to_bits(), m.get(0)), (a0.to_bits(), l0));
        assert_eq!((w.get(1).to_bits(), m.get(1)), (a1.to_bits(), l1));
        let (s, k) = fetlim(v[0], v[1], v[2]);
        assert_eq!((s.to_bits(), k), (a0.to_bits(), l0));
    }
}

/// T0 ≡ T1 on the probe decks' JFETs at random iterates through all modes and phases.
#[test]
fn jfet_t0_equals_t1() {
    let mut total = 0;
    for (k, name) in ["j_dc", "j_temp", "j_ac"].iter().enumerate() {
        let Some(c) = deck(name) else {
            continue;
        };
        let mut only = c.clone();
        only.instances
            .retain(|i| i.kind == InstKind::Jfet && only_supported(&c, i));
        let run = run_of(&c);
        for vr in [1.5, 6.0] {
            total += t0_equals_t1(&only, run, 0x1f37 + k as u64, 40, vr);
        }
    }
    eprintln!("jfet T0 = T1 over {total} evaluations");
    assert!(total > 100);
}

/// FSSPEC-2 S1 rule: a passing `lin_check` load matches the previous load's
/// linearization at x1 (`s1_oracle`); tiny steps pass, large ones fail.
#[test]
fn jfet_s1_oracle() {
    let (mut p, mut f) = ((0, 0), (0, 0));
    for (k, name) in ["j_dc", "j_temp", "j_ac"].iter().enumerate() {
        let Some(c) = deck(name) else {
            continue;
        };
        let mut only = c.clone();
        only.instances
            .retain(|i| i.kind == InstKind::Jfet && only_supported(&c, i));
        let run = run_of(&c);
        for (j, dv) in [1e-7, 1e-4, 0.5].into_iter().enumerate() {
            let r = s1_oracle(&only, run, 0x71 + (k * 3 + j) as u64, 60, 3.0, dv, 2.0);
            if j == 0 {
                p = (p.0 + r.0, p.1 + r.1);
            } else if j == 2 {
                f = (f.0 + r.0, f.1 + r.1);
            }
        }
    }
    eprintln!("jfet S1 oracle: tiny steps pass/fail {p:?}, large {f:?}");
    assert!(p.0 > p.1, "tiny steps mostly pass");
    assert!(f.1 > 0, "large steps fail");
}

fn only_supported(c: &fs_ir::Circuit, i: &fs_ir::Instance) -> bool {
    let m = &c.models[i.model.unwrap() as usize];
    let isr = m.params.iter().any(|p| p.key == "isr");
    !(m.params.iter().any(|p| p.key == "alpha" || p.key == "vk") || (isr && c.temp != 27.0))
}

/// Kernel timing on the quiet host: `cargo test --release -p fs-dev jfet_kernel_timing --
/// --ignored --nocapture` (one core).
#[test]
#[ignore]
fn jfet_kernel_timing() {
    let Some(c) = deck("j_dc") else {
        return;
    };
    let mut only = c.clone();
    only.instances
        .retain(|i| i.kind == InstKind::Jfet && only_supported(&c, i));
    // 64 instances: replicate the deck's devices
    let base = only.instances.clone();
    while only.instances.len() < 64 {
        only.instances.extend(base.iter().cloned());
    }
    only.instances.truncate(64);
    let run = run_of(&c);
    let (t0, t1, t1h) = crate::devlanes::testutil::bench_group(&only, run, 20000);
    eprintln!(
        "jfet kernel: T0 {t0:.1} ns/eval, T1 no-hit {t1:.1} ns/eval, T1 all-hit {t1h:.1} ns/eval"
    );
}

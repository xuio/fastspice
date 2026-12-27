//! BJT against LTspice 17.2.4 fixtures (tests/fixtures/ltspice/devprobe/q_*.json) and T0 ≡ T1.

use fs_ir::{GROUND, InstKind};

use super::*;
use crate::devlanes::testutil::{
    Worst, ac_column, assert_worst, cap_matrix, dc_point, deck, fixture, plan_single, run_of,
    s1_oracle, single, t0_equals_t1, t0_equals_t1_n,
};

fn dc_check(name: &str, imax: f64, floor: f64, only: &[&str]) -> Vec<(String, Worst)> {
    crate::devlanes::testutil::dc_check(
        name,
        InstKind::Bjt,
        &["ic", "ib", "ie", "is"],
        imax,
        floor,
        only,
    )
}

/// Gummel plots and output curves: defaults, the full DC set (NK, ISE/ISC, VAF/VAR, IKF/IKR),
/// RB/RBM/IRB, RE, RC, area, pnp, substrate junction (ISS/NS).
#[test]
fn bjt_dc_vs_ltspice() {
    // floor: LTspice's own Newton tolerance on internal nodes (abstol 1e-15 A, reltol 1e-9)
    for name in ["q_dc1", "q_dc2"] {
        let res = dc_check(name, 0.5, 1e-14, &[]);
        assert_worst(&res, 2e-8);
    }
}

/// `.temp 85`: XTB, XTI, EG, TNOM, instance temp, resistor/IKF/VAF/VAR temperature
/// coefficients, ISS with NS.
#[test]
fn bjt_temp_vs_ltspice() {
    let res = dc_check("q_temp", 0.5, 1e-14, &[]);
    assert_worst(&res, 2e-8);
}

/// LTspice's breakdown extensions: BVcbo/NBVcbo avalanche multiplication, BVbe/IBVbe/NBVbe.
#[test]
fn bjt_breakdown_vs_ltspice() {
    let res = dc_check("q_bv", 0.5, 1e-14, &[]);
    assert_worst(&res, 2e-8);
    let res = dc_check("q_bv2", 0.5, 1e-14, &[]);
    assert_worst(&res, 2e-8);
}

/// LTspice's junction conductance cap (rule 7): forward and
/// reverse transport, substrate and BVbe exponentials continue linearly with slope 1/gmin, with
/// area, m, IKF/VAF, ISE/ISC leakage and pnp (q_jcap: -10..3 V, up to 1e13 A; q_jcap_g: gmin
/// 1e-10).
#[test]
fn bjt_conductance_cap_vs_ltspice() {
    for name in ["q_jcap", "q_jcap_g"] {
        // ie = -(ic + ib + is) is left out: at 1e29 A of ISC leakage it is a rounding residue
        let res = crate::devlanes::testutil::dc_check(
            name,
            InstKind::Bjt,
            &["ic", "ib", "is"],
            f64::INFINITY,
            // absolute floor 10 nA: LTspice's current columns lose terms below its rounding
            // beside a 4e12 A breakdown current (ic = 0 there instead of gmin*vbc, up to 1.3e-9
            // A at gmin 1e-10)
            1e-8,
            &[],
        );
        assert!(!res.is_empty(), "{name}: no BJT compared");
        // 1e-5: q2's uncapped ISE base current reaches 4e21 A at vbe = 3 V, and LTspice's
        // Newton stops within reltol of that current (its vbe is ~6e-6 V off the source value)
        assert_worst(&res, 1e-5);
    }
}

/// The junction gmin is not scaled by m (rule 12): gmin 1e-9 with
/// IS = 1e-16, so the reverse currents are gmin-only; m = 1, 2, 3, area = 2 and a substrate
/// junction (ISS) against LTspice (q_gmin_m). With m-scaled gmin the m = 2 reverse currents are
/// 2x LTspice's.
#[test]
fn bjt_gmin_not_scaled_by_m_vs_ltspice() {
    let res = crate::devlanes::testutil::dc_check(
        "q_gmin_m",
        InstKind::Bjt,
        &["ic", "ib", "is"],
        f64::INFINITY,
        1e-15,
        &[],
    );
    assert_eq!(res.len(), 7, "q_gmin_m: BJTs compared");
    assert_worst(&res, 1e-6);
}

/// q_ac: the small-signal admittance (LTspice `.ac` at 1 Hz and 1 MHz with a unit source on B,
/// C or S) against `G + jwC` from our DC Jacobian and charge Jacobian (internal nodes
/// eliminated): junction and diffusion charges (TF with XTF/VTF/ITF, TR), FC, XCJC split
/// across RB, substrate (vertical, lateral, SUBS), pnp. Excess phase (c1) is AC-only behaviour
/// of the AC analysis and is skipped here.
fn ac_check(deck_name: &str) {
    let (Some(c), Some((names, rows))) = (deck(deck_name), fixture(deck_name)) else {
        eprintln!("skip {deck_name}: deck or fixture not present");
        return;
    };
    let run = run_of(&c);
    let col = |n: &str| names.iter().position(|x| x == n);
    let mut worst = Worst::default();
    for (i, inst) in c.instances.iter().enumerate() {
        if inst.kind != InstKind::Bjt {
            continue;
        }
        let name = inst.name.to_lowercase();
        if name.starts_with("qc1") {
            continue;
        }
        let tag = &name[1..];
        let driven = format!("{}{}", &tag[tag.len() - 1..], tag);
        let (sc, tnames) = single(&c, i as u32);
        let n_ir = sc.unknowns.len();
        let mut dev = plan_single(sc, run, Phase::DcOp);
        // DC bias: every source's DC value (fixture rows hold AC values only)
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
        // terminal probes in LTspice's naming
        let term_names: Vec<&str> = tnames
            .iter()
            .enumerate()
            .filter(|(_, t)| *t != "0")
            .map(|(k, _)| ["ic", "ib", "ie", "is"][k])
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
                    // LTspice continues junction exponentials at huge currents
                    continue;
                }
                let floor = 1e-13 * w + 1e-15;
                worst.add(y[k].0, lr, floor + 1e-9 * mag, || {
                    format!("{name} f={f} {tn} re")
                });
                worst.add(y[k].1, li, floor + 1e-9 * mag, || {
                    format!("{name} f={f} {tn} im")
                });
            }
        }
    }
    eprintln!("{deck_name}: worst {:.3e} {}", worst.err, worst.what);
    assert!(worst.err < 1e-6, "{}", worst.what);
}

#[test]
fn bjt_ac_vs_ltspice() {
    ac_check("q_ac");
}

/// Quasi-saturation small signal: the epi charges (QCO) through Kbci/Kbcx, RCO/GAMMA/VO with
/// RC/RB, pnp.
#[test]
fn bjt_quasi_ac_vs_ltspice() {
    ac_check("q_qac");
}

/// Quasi-saturation (RCO, GAMMA, VO, QCO with RC): output curves at several base voltages.
#[test]
fn bjt_quasi_vs_ltspice() {
    let res = dc_check("q_quasi", 0.5, 1e-14, &[]);
    assert_worst(&res, 1e-7);
}

/// T0 ≡ T1 on every probe deck's BJTs at random iterates through all modes and phases.
#[test]
fn bjt_t0_equals_t1() {
    let mut total = 0;
    for (k, name) in ["q_dc1", "q_temp", "q_bv2", "q_ac", "q_quasi", "q_jcap"]
        .iter()
        .enumerate()
    {
        let Some(c) = deck(name) else {
            continue;
        };
        let mut only = c.clone();
        only.instances.retain(|i| i.kind == InstKind::Bjt);
        let run = run_of(&c);
        // q_jcap: iterates up to 12 V reach the forward, substrate and BVbe knees
        let vrs: &[f64] = if *name == "q_jcap" {
            &[3.0, 12.0]
        } else {
            &[0.9, 3.0]
        };
        for &vr in vrs {
            total += t0_equals_t1(&only, run, 0x5eed + k as u64, 40, vr);
        }
    }
    eprintln!("bjt T0 = T1 over {total} evaluations");
}

/// The rare charge terms (quasi-saturation, a grading coefficient with |1 - M| < 1e-3)
/// are decided once per device (`BjtP::qrare`), so the kernel of an ordinary model tests one
/// flag per evaluation and nothing per junction.
#[test]
fn rare_charge_terms_are_decided_per_device() {
    let q = |xme: f64, xmc: f64, xms: f64, hqs: f64| {
        let p = BjtP::<f64> {
            xme,
            xmc,
            xms,
            hqs,
            ..BjtP::default()
        };
        p.derive().qrare
    };
    assert_eq!(q(0.33, 0.33, 0.0, 0.0), 0.0);
    // M = 0.999 and M clearly above 1 keep the direct form
    assert_eq!(q(0.999, 1.5, 0.5, 0.0), 0.0);
    for m in [0.9995, 1.0, 1.0005] {
        assert_eq!(q(m, 0.33, 0.0, 0.0), 1.0, "MJE={m}");
        assert_eq!(q(0.33, m, 0.0, 0.0), 1.0, "MJC={m}");
        assert_eq!(q(0.33, 0.33, m, 0.0), 1.0, "MJS={m}");
    }
    assert_eq!(q(0.33, 0.33, 0.0, 1.0), 1.0);
}

/// T0 ≡ T1 with near-one grading coefficients in some lanes and ordinary models (and
/// quasi-saturation, q_quasi) in the others: the flag of one lane must not change its neighbour.
#[test]
fn bjt_t0_equals_t1_near_one_grading() {
    for (k, name) in ["q_ac", "q_temp", "q_quasi"].iter().enumerate() {
        let Some(c) = deck(name) else {
            continue;
        };
        let mut only = c.clone();
        only.instances.retain(|i| i.kind == InstKind::Bjt);
        let mut near = only.clone();
        for m in &mut near.models {
            m.params
                .retain(|p| !["mjc", "mc", "mje", "me", "mjs", "ms"].contains(&&*p.key));
            for (key, v) in [("mje", 1.0), ("mjc", 0.9995), ("mjs", 1.0)] {
                m.params.push(fs_ir::Param {
                    key: key.into(),
                    value: fs_ir::Value::Num(v),
                });
            }
        }
        // every deck device next to its near-one twin
        let nm = only.models.len() as fs_ir::ModelId;
        only.models.extend(near.models);
        let twins = std::mem::take(&mut only.instances);
        only.instances = twins
            .into_iter()
            .flat_map(|i| {
                let mut j = i.clone();
                j.name = format!("{}_near", i.name).into();
                j.model = j.model.map(|m| m + nm);
                [i, j]
            })
            .collect();
        let n = t0_equals_t1(&only, run_of(&c), 0x1732 + k as u64, 40, 0.9);
        assert!(n > 0, "{name}");
    }
}

/// Device bypass: T0 and T1 bypass the same lanes with the same
/// bits (record cells, first-order charges, terminal currents), and the bypass path runs.
#[test]
fn bjt_t0_equals_t1_bypass() {
    let (mut total, mut bypassed) = (0, 0);
    for (k, name) in ["q_dc1", "q_temp", "q_bv2", "q_ac", "q_quasi", "q_jcap"]
        .iter()
        .enumerate()
    {
        let Some(c) = deck(name) else {
            continue;
        };
        let mut only = c.clone();
        only.instances.retain(|i| i.kind == InstKind::Bjt);
        let run = crate::api::RunCx {
            bypass_bjt: 0.01,
            ..run_of(&c)
        };
        // groups below BYPASS_MIN_LANES never bypass; copies of the deck's BJTs fill one up
        let base = only.instances.clone();
        if base.len() < fs_spec::guards::BYPASS_MIN_LANES {
            let (_, b) = t0_equals_t1_n(&only, run, 0xb1a5 + k as u64, 10, 0.9);
            assert_eq!(b, 0, "{name}: a group below BYPASS_MIN_LANES bypassed");
        }
        only.instances = (0..fs_spec::guards::BYPASS_MIN_LANES)
            .flat_map(|r| {
                base.iter().map(move |i| {
                    let mut j = i.clone();
                    j.name = format!("{}_{r}", i.name).into();
                    j
                })
            })
            .collect();
        for &vr in &[0.9, 3.0] {
            let (n, b) = t0_equals_t1_n(&only, run, 0xb1a5 + k as u64, 40, vr);
            total += n;
            bypassed += b;
        }
    }
    eprintln!("bjt T0 = T1 with bypass over {total} evaluations, {bypassed} bypassed lane loads");
    assert!(total == 0 || bypassed > 0, "the bypass path did not run");
}

/// FSSPEC-2 S1 rule: a passing `lin_check` load matches the previous load's
/// linearization at x1 (`s1_oracle`); tiny steps pass, large ones fail.
#[test]
fn bjt_s1_oracle() {
    let (mut p, mut f) = ((0, 0), (0, 0));
    for (k, name) in ["q_dc1", "q_temp", "q_bv2", "q_quasi", "q_jcap"]
        .iter()
        .enumerate()
    {
        let Some(c) = deck(name) else {
            continue;
        };
        let mut only = c.clone();
        only.instances.retain(|i| i.kind == InstKind::Bjt);
        let run = run_of(&c);
        for (j, dv) in [1e-7, 1e-4, 0.3].into_iter().enumerate() {
            let r = s1_oracle(&only, run, 0x51 + (k * 3 + j) as u64, 60, 0.9, dv, 2.0);
            if j == 0 {
                p = (p.0 + r.0, p.1 + r.1);
            } else if j == 2 {
                f = (f.0 + r.0, f.1 + r.1);
            }
        }
    }
    eprintln!("bjt S1 oracle: tiny steps pass/fail {p:?}, large {f:?}");
    assert!(p.0 > p.1, "tiny steps mostly pass");
    assert!(f.1 > 0, "large steps fail");
}

/// Kernel timing on the quiet host: `cargo test --release -p fs-dev bjt_kernel_timing --
/// --ignored --nocapture` (one core).
#[test]
#[ignore]
fn bjt_kernel_timing() {
    let Some(c) = deck("q_dc1") else {
        return;
    };
    let mut only = c.clone();
    only.instances.retain(|i| i.kind == InstKind::Bjt);
    // 64 instances: replicate the deck's devices
    let base = only.instances.clone();
    while only.instances.len() < 64 {
        only.instances.extend(base.iter().cloned());
    }
    only.instances.truncate(64);
    let run = run_of(&c);
    let (t0, t1, t1h) = crate::devlanes::testutil::bench_group(&only, run, 20000);
    eprintln!(
        "bjt kernel: T0 {t0:.1} ns/eval, T1 no-hit {t1:.1} ns/eval, T1 all-hit {t1h:.1} ns/eval"
    );
}

/// MJ near 1: the depletion charge per unit VJ*cz,
/// (1 - (1 - V/VJ)^(1 - M)) / (1 - M), against an independent evaluation (Taylor series of
/// -expm1(x)/e in x = (1 - M) * L, L = ln(1 - V/VJ), terms summed smallest first); `grading_q`
/// for |1 - M| < 1e-3 (M = 1 its exact limit -L), the kernel's direct form at M = 0.999, and
/// both forms agree at the switch |1 - M| = 1e-3.
#[test]
fn grading_near_one_vs_series() {
    let series = |e: f64, l: f64| {
        let x = e * l;
        let mut terms = vec![1.0f64];
        for k in 1..40 {
            let t = terms[k - 1] * x / (k as f64 + 1.0);
            terms.push(t);
        }
        -l * terms.iter().rev().sum::<f64>()
    };
    // the kernel's direct form below FC*VJ: (1 - arg * arg^-M) / (1 - M)
    let direct = |m: f64, r: f64| {
        let arg = 1.0 - r;
        (1.0 - arg * fs_libm::exp(-m * fs_libm::log(arg))) / (1.0 - m)
    };
    // V/VJ from deep reverse bias to FC = 0.9999 (BJT limit)
    let ratios = [
        -1e3, -100.0, -10.0, -1.0, -0.1, -1e-3, 1e-3, 0.3, 0.5, 0.9, 0.99, 0.9999,
    ];
    let mut worst = 0.0f64;
    for &m in &[0.9995, 1.0, 1.0005, 1.001, 0.9991] {
        let omj = 1.0 - m;
        assert!(near_one(omj), "M={m}");
        for &r in &ratios {
            let l = fs_libm::log1p(-r);
            let (got, want) = (grading_q(omj, l), series(omj, l));
            let rel = ((got - want) / want).abs();
            worst = fs_spec::fmax(worst, rel);
            assert!(rel < 1e-14, "M={m} V/VJ={r}: {got} vs {want} (rel {rel:e})");
        }
    }
    // M = 0.999 keeps the direct form (1 - M rounds above 1e-3): accurate to the cancellation
    // of 1 - exp(x), a few ulp of 1 relative to |x| (the same as for every ordinary M)
    assert!(!near_one(1.0 - 0.999));
    for &r in &ratios {
        let l = fs_libm::log1p(-r);
        let (got, want) = (direct(0.999, r), series(1.0 - 0.999, l));
        let tol =
            1e-12 * want.abs() + 1e-15 * fs_spec::fmin(1.0 / (1e-3 * l.abs()), 1e9) * want.abs();
        assert!(
            (got - want).abs() < tol,
            "M=0.999 V/VJ={r}: {got} vs {want}"
        );
    }
    // continuity at the switch: just inside (grading_q) vs just outside (direct form)
    let inside = 1.0 - (1e-3 - 1e-15);
    let outside = 1.0 - (1e-3 + 1e-15);
    assert!(near_one(1.0 - inside) && !near_one(1.0 - outside));
    for &r in &ratios {
        let (a, b) = (
            grading_q(1.0 - inside, fs_libm::log1p(-r)),
            direct(outside, r),
        );
        let rel = ((a - b) / b).abs();
        assert!(rel < 1e-9, "switch V/VJ={r}: {a} vs {b} (rel {rel:e})");
    }
    // M = 1 is the logarithmic law exactly
    assert_eq!(grading_q(0.0, fs_libm::log1p(-0.5)), -fs_libm::log1p(-0.5));
    eprintln!("grading_near_one_vs_series: worst rel {worst:e}");
}

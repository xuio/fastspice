//! VDMOS end to end through `fastspice -b`:
//! - `.op` deck vd_op_grid: 92 devices at points of the LTspice DC probes vd_dc_out and
//!   vd_dc_body (same circuits), compared with those fixtures' rows;
//! - gate-charge transient vd_tran_gate: against its LTspice fixture,
//!   and always against charge conservation at the current-driven gate (Cgs + Cgd(vgd) charge
//!   model, 1 GΩ leak).

mod common;

use common::*;

const OUT_MODELS: usize = 6;
const OUT_PTS: [(f64, f64); 10] = [
    (0.0, 5.0),
    (1.0, -0.3),
    (2.5, 10.0),
    (3.0, 0.5),
    (3.0, -0.5),
    (4.0, 2.0),
    (5.0, 0.1),
    (6.0, 7.5),
    (6.0, -0.2),
    (4.5, 1.3),
];
const BODY_MODELS: usize = 5;
const BODY_PTS: [f64; 7] = [-0.9, -0.6, 10.0, 19.9, 35.0, 41.0, 44.0];
/// Sum of the internal-node conductances per model (LTspice converges internal nodes only to
/// vntol = 1e-12 V; see crates/fs-dev/src/vdmos/tests.rs).
const OUT_G: [f64; OUT_MODELS] = [0.0, 0.0, 0.0, 1.0 / 0.2 + 1.0 / 0.05, 0.0, 1.0 / 0.5];
const BODY_G: [f64; BODY_MODELS] = [0.0, 20.0, 2.0 + 1.0 / 0.3 + 5.0, 0.0, 0.5 + 1.0];

fn row(rows: &[Vec<f64>], f: impl Fn(&[f64]) -> bool) -> &[f64] {
    rows.iter()
        .find(|r| f(r))
        .unwrap_or_else(|| panic!("no fixture row"))
}

#[test]
fn vdmos_op_grid_vs_ltspice_dc() {
    let (Some(run), Some(out), Some(body)) = (
        run_deck("vd_op_grid", &["--raw-double"]),
        fixture("vd_dc_out"),
        fixture("vd_dc_body"),
    ) else {
        eprintln!("skip: decks/fixtures not present");
        return;
    };
    let p = &run.plots[0];
    let col = |names: &[String], n: &str| names.iter().position(|c| c == n).unwrap();
    let (jd, jg) = (col(&out.0, "v(d)"), col(&out.0, "v(g)"));
    let mut acc = fs_testkit::Worst::new();
    let mut check = |name: String, lt: f64, g: f64| {
        let ours = real(p, &name)[0];
        let floor = 1e-12 * g + 1e-14;
        let e = fs_testkit::over_floor((ours - lt).abs(), floor) / fs_spec::fmax(lt.abs(), 1e-300);
        assert!(
            e <= 1e-6,
            "{name}: ours {ours:e} LTspice {lt:e} (rel {e:e})"
        );
        acc.add(e, name);
    };
    for (k, &(vg, vd)) in OUT_PTS.iter().enumerate() {
        let r = row(&out.1, |r| {
            (r[jd] - vd).abs() < 1e-9 && (r[jg] - vg).abs() < 1e-9
        });
        for j in 1..=OUT_MODELS {
            let lt = r[col(&out.0, &format!("i(vm{j})"))];
            check(format!("i(vm{}_{j})", k + 1), lt, OUT_G[j - 1]);
        }
    }
    let jb = col(&body.0, "v(d)");
    for (k, &vd) in BODY_PTS.iter().enumerate() {
        let r = row(&body.1, |r| (r[jb] - vd).abs() < 1e-9);
        for j in 1..=BODY_MODELS {
            let lt = r[col(&body.0, &format!("i(vm{j})"))];
            if lt.abs() > 1e4 {
                continue; // not in the deck (LTspice's linear breakdown continuation)
            }
            check(format!("i(vn{}_{j})", k + 1), lt, BODY_G[j - 1]);
        }
    }
    let n = acc.count();
    let worst = acc.result("vd_op_grid", 90);
    eprintln!(
        "vd_op_grid: {n} device currents, worst rel err {:e} ({})",
        worst.0, worst.1
    );
}

/// Cgd charge (the device's spec function, written out): q(v) = ∫0^v Cgd.
fn qgd(v: f64, cmax: f64, cmin: f64, a: f64) -> f64 {
    let s = (cmax - cmin) / (1.0 + std::f64::consts::FRAC_PI_2);
    let y = cmax - s;
    let x = a * v;
    if v > 0.0 {
        let lncosh = x - std::f64::consts::LN_2 + fs_libm::log1p(fs_libm::exp(-2.0 * x));
        s / a * lncosh + y * v
    } else {
        s * (v * fs_libm::atan(x) - fs_libm::log1p(x * x) / (2.0 * a)) + y * v
    }
}

#[test]
fn vdmos_gate_charge_tran() {
    let Some(run) = run_deck("vd_tran_gate", &["--raw-double"]) else {
        eprintln!("skip: deck not present");
        return;
    };
    let p = &run.plots[0];
    let t = p.x();
    let (vg, vd) = (real(p, "v(ga)"), real(p, "v(da)"));
    // charge into the gate: I1 ramp to 1 mA over 10 ns, minus the 1 GΩ leak (trapezoid)
    let iin = |t: f64| if t < 10e-9 { 1e-3 * t / 10e-9 } else { 1e-3 };
    let q0 = 1e-9 * vg[0] + qgd(vg[0] - vd[0], 2e-9, 50e-12, 0.5);
    let (mut qin, mut acc) = (0.0, fs_testkit::Worst::new());
    for k in 1..t.len() {
        let h = t[k] - t[k - 1];
        qin += 0.5 * h * (iin(t[k]) + iin(t[k - 1])) - 0.5 * h * (vg[k] + vg[k - 1]) / 1e9;
        let q = 1e-9 * vg[k] + qgd(vg[k] - vd[k], 2e-9, 50e-12, 0.5) - q0;
        acc.add((q - qin).abs() / 60e-9, t[k]);
    }
    let worst = acc.result("vd_tran_gate", 10);
    eprintln!(
        "vd_tran_gate: gate charge conservation worst {:e} of 60 nC at t={:e}; v(ga) end {} V, \
         v(da) end {} V",
        worst.0,
        worst.1,
        vg[vg.len() - 1],
        vd[vd.len() - 1]
    );
    // the PWL ramp's kink is a breakpoint, so trapezoid charge is exact up to Newton tolerance
    // and the output smoothing
    assert!(worst.0 < 1e-3, "{worst:?}");
    // the device turned on and the drain fell (Miller plateau passed)
    assert!(vg[vg.len() - 1] > 8.0 && vd[vd.len() - 1] < 1.0);
    if let Some(lt) = fixture("vd_tran_gate") {
        // (column, floor, bound): gate voltages to 1e-4 of their span, drain voltages to 1e-3
        // (fast Miller edges), the Cgd current of the pulsed drain to 2e-3 (its edges are
        // resolved by the time steps)
        for (col, floor, bound) in [
            ("v(ga)", 1e-3, 1e-4),
            ("v(da)", 1e-3, 1e-3),
            ("v(gb)", 1e-3, 1e-4),
            ("v(db)", 1e-3, 1e-3),
            ("v(dc)", 1e-3, 1e-3),
            ("i(vgc)", 1e-6, 2e-3),
        ] {
            let (e, at) = tran_err(p, &lt, col, floor);
            eprintln!("vd_tran_gate {col}: worst {e:e} of span at t={at:e}");
            assert!(e < bound, "{col}: {e:e} at {at:e}");
        }
    } else {
        eprintln!("vd_tran_gate: LTspice fixture pending");
    }
}

/// `.op` deck vd_op (saturation, linear, pchan, body diode forward, 4-node form, subthreshold,
/// series resistances) against its LTspice fixture: every node voltage and source current.
#[test]
fn vdmos_op_vs_ltspice() {
    let (Some(run), Some(lt)) = (run_deck("vd_op", &["--raw-double"]), fixture("vd_op")) else {
        eprintln!("skip: deck/fixture not present");
        return;
    };
    let p = &run.plots[0];
    let mut acc = fs_testkit::Worst::new();
    for (j, name) in lt.0.iter().enumerate() {
        if !(name.starts_with("v(") || name.starts_with("i(v")) || p.column(name).is_none() {
            continue; // device currents (Id(M1), ...) are not saved by default
        }
        let (ours, want) = (real(p, name)[0], lt.1[0][j]);
        let e = rel(ours, want, 1e-9);
        eprintln!("vd_op {name}: ours {ours:e} LTspice {want:e} rel {e:e}");
        acc.add(e, name.clone());
    }
    let n = acc.count();
    let worst = acc.result("vd_op", 15);
    eprintln!(
        "vd_op: {n} values, worst rel err {:e} ({})",
        worst.0, worst.1
    );
    // LTspice's .op runs at the default reltol = 1e-3
    assert!(worst.0 < 1e-5, "{worst:?}");
}

/// INITJCT linearization per channel type (sec. 3): latch detectors read
/// whether each VDMOS conducts at its INITJCT point (V(l) clamps at +-1.01) or not (V(l) ends in
/// the middle, |V(l)| < 1e-3). LTspice 17.2.4: channel at threshold for both types (blocks 6, 8
/// off; ksubthres blocks 9-12 bracket the overdrive), body diode conducting for nchan (blocks 3,
/// 4, 7), not for pchan (1, 2, 5, 8). Deck/fixture vd_initjct.
#[test]
fn vdmos_initjct_guess_vs_ltspice() {
    let (Some(run), Some(lt)) = (
        run_deck("vd_initjct", &["--raw-double"]),
        fixture("vd_initjct"),
    ) else {
        eprintln!("skip: deck/fixture not present");
        return;
    };
    let p = &run.plots[0];
    for k in 1..=12 {
        let name = format!("v(l{k})");
        let j =
            lt.0.iter()
                .position(|n| *n == name)
                .expect("fixture column");
        let (ours, want) = (real(p, &name)[0], lt.1[0][j]);
        eprintln!("vd_initjct {name}: ours {ours:e} LTspice {want:e}");
        // the latch output is < 1e-3 (middle) or +-1.01 (clamped): an absolute band far below
        // that gap and above LTspice's float32 raw resolution
        assert!(
            (ours - want).abs() < 1e-5,
            "{name}: ours {ours:e} LTspice {want:e}"
        );
    }
}

/// Body diode conductance cap (`crate::diode::JCap` with
/// `gmax = m/gmin`): forward and breakdown continue linearly, nchan and pchan (the pchan
/// breakdown term with LTspice's sign), -25..25 V up to 2.5e13 A (deck/fixture vd_dcap).
#[test]
fn vdmos_body_conductance_cap_vs_ltspice() {
    let (Some(run), Some(lt)) = (run_deck("vd_dcap", &["--raw-double"]), fixture("vd_dcap")) else {
        eprintln!("skip: decks/fixtures not present");
        return;
    };
    let p = &run.plots[0];
    let col = |n: &str| lt.0.iter().position(|c| c == n).unwrap();
    let vd = real(p, "v(d)");
    assert_eq!(vd.len(), lt.1.len(), "sweep points");
    let jd = col("v(d)");
    let mut acc = fs_testkit::Worst::new();
    for k in 1..=4 {
        let name = format!("i(vm{k})");
        let ours = real(p, &name);
        let j = col(&name);
        // M4: Rb = 0.05 on an internal node (vntol floor as in vdmos_op_grid_vs_ltspice_dc)
        let floor = if k == 4 { 1e-12 * 20.0 } else { 0.0 } + 1e-14;
        for (i, r) in lt.1.iter().enumerate() {
            assert!((vd[i] - r[jd]).abs() < 1e-9, "sweep point {i}");
            let e = fs_testkit::over_floor((ours[i] - r[j]).abs(), floor)
                / fs_spec::fmax(r[j].abs(), 1e-300);
            assert!(
                e <= 1e-6,
                "{name} at {}: ours {:e} LTspice {:e} (rel {e:e})",
                r[jd],
                ours[i],
                r[j]
            );
            acc.add(e, format!("{name} at {}", r[jd]));
        }
    }
    let worst = acc.result("vd_dcap", 4 * MIN_ROWS);
    eprintln!("vd_dcap: worst rel err {:e} ({})", worst.0, worst.1);
}

/// Cgs vs W/L (deck vd_wcap): every device is off while its gate ramps at
/// 1 V/ns, so `I(VGk) = -C * 1e9`. LTspice multiplies Cgs by a given W (in metres: W=90u leaves
/// 9e-5 of it, W=1 all of it); without W, Cgs is as written (W's 100u default scales Kp only);
/// L and Cgdmax/Cgdmin do not scale. Before this rule fastspice kept Cgs unscaled, which put
/// the full gate charge of the analog-switch models (W=90u, Cgs=230p) onto their outputs.
#[test]
fn vdmos_cgs_scales_with_w() {
    let Some(run) = run_deck("vd_wcap", &["--raw-double"]) else {
        eprintln!("skip: deck not present");
        return;
    };
    let p = &run.plots[0];
    let t = p.x();
    // (gate source, expected Cgs in F): MN, MW (W=90u L=59u), MW1M, MW1, ML (L only), MW m=2
    for (col, c) in [
        ("i(vg1)", 200e-12),
        ("i(vg2)", 200e-12 * 90e-6),
        ("i(vg3)", 200e-12 * 1e-3),
        ("i(vg4)", 200e-12),
        ("i(vg5)", 200e-12),
        ("i(vg7)", 2.0 * 200e-12 * 90e-6),
    ] {
        let i = real(p, col);
        for x in [20e-9, 25e-9, 30e-9] {
            let got = interp(t, i, x);
            assert!(
                rel(got, -c * 1e9, 1e-9 * c * 1e9) < 1e-3,
                "{col} at {x:e}: {got:e}, want {:e}",
                -c * 1e9
            );
        }
    }
    if let Some(lt) = fixture("vd_wcap") {
        for k in 1..=7 {
            let col = format!("i(vg{k})");
            let (e, at) = tran_err(p, &lt, &col, 1e-9);
            eprintln!("vd_wcap {col}: worst {e:e} of span at t={at:e}");
            assert!(e < 2e-3, "{col}: {e:e} at {at:e}");
        }
    } else {
        eprintln!("vd_wcap: LTspice fixture pending");
    }
}

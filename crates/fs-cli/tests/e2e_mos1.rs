//! MOSFET level 1 end to end: `fastspice -b` on the LTspice probe decks (stepped `.op`).

mod common;

use common::*;

/// m1_op: common-source stage with Rs degeneration and a pmos load, gate bias stepped over
/// cutoff, saturation and triode; every node voltage and source current against LTspice.
#[test]
fn mos1_stepped_op_through_cli() {
    let (Some(run), Some(lt)) = (run_deck("m1_op", &["--raw-double"]), fixture("m1_op")) else {
        eprintln!("skip: decks not present");
        return;
    };
    // the raw holds one operating point per .step point (one plot, or one plot per step)
    let mut pts = Vec::new();
    for p in &run.plots {
        for r in 0..p.npoints() {
            pts.push((p, r));
        }
    }
    assert_eq!(pts.len(), lt.1.len(), "one operating point per .step point");
    let mut acc = fs_testkit::Worst::new();
    for (k, &(p, r)) in pts.iter().enumerate() {
        for col in ["v(d)", "v(s)", "i(vdd)", "i(vg)", "i(vpg)"] {
            let Some(j) = lt.0.iter().position(|n| n == col) else {
                continue;
            };
            let Some(fs_out::plot::Column::Real(v)) = p.column(col) else {
                continue;
            };
            let e = rel(v[r], lt.1[k][j], 1e-12);
            eprintln!(
                "step {k} {col}: ours {:e} LTspice {:e} rel {e:.2e}",
                v[r], lt.1[k][j]
            );
            acc.add(e, (k, col));
        }
    }
    // columns missing on either side are skipped above: at least one value per step must remain
    let (worst, at) = acc.result("m1 .step OP", pts.len());
    assert!(worst < 2e-6, "worst {worst:e} at {at:?}");
}

/// m1_rds: the RDS drain-source shunt with RD, with RS, on-channel, M = 2, pmos and RSH
/// without NRD. A resistive deck: every drain-source current and `Id`/`Is` at the last point
/// against LTspice.
#[test]
fn mos1_rds_through_cli() {
    let (Some(run), Some(lt)) = (run_deck("m1_rds", &["--raw-double"]), fixture("m1_rds")) else {
        eprintln!("skip: decks not present");
        return;
    };
    let p = &run.plots[0];
    let r = p.npoints() - 1;
    let lr = lt.1.last().unwrap();
    let mut acc = fs_testkit::Worst::new();
    for col in [
        "i(vd1)", "i(vd2)", "i(vd3)", "i(vd4)", "i(vd5)", "i(vd6)", "id(m1)", "id(m2)", "id(m4)",
        "is(m1)",
    ] {
        let Some(j) = lt.0.iter().position(|n| n == col) else {
            continue;
        };
        let Some(fs_out::plot::Column::Real(v)) = p.column(col) else {
            continue;
        };
        let e = rel(v[r], lr[j], 1e-12);
        eprintln!("{col}: ours {:e} LTspice {:e} rel {e:.2e}", v[r], lr[j]);
        acc.add(e, col);
    }
    let (worst, at) = acc.result("m1_rds", 6);
    assert!(worst < 2e-6, "worst {worst:e} at {at:?}");
    // `.meas ... find Id(M1)` / `Is(M1)`: device terminal-current probes of a flat deck
    let lt_log = fixture_log("m1_rds").expect("LTspice log in the fixture");
    let lt_meas = meas_lines(lt_log.iter().map(String::as_str));
    let ours = meas_lines(run.log.lines());
    let mut n = 0;
    for name in ["m1", "m2", "m4", "s1"] {
        let lt = lt_meas
            .iter()
            .find(|(m, _)| m == name)
            .expect("LTspice .meas")
            .1;
        let Some(&(_, v)) = ours.iter().find(|(m, _)| m == name) else {
            panic!(
                ".meas {name}: no fastspice result (LTspice {lt:e})\n{}",
                run.log
            );
        };
        let e = rel(v, lt, 1e-12);
        assert!(
            e < 1e-5,
            ".meas {name}: ours {v:e} LTspice {lt:e} rel {e:.2e}"
        );
        n += 1;
    }
    assert_eq!(n, 4);
}

/// Interpolated time where `ys` crosses `level` after `t0` (rising or falling).
fn crossing(xs: &[f64], ys: &[f64], t0: f64, level: f64, rising: bool) -> Option<f64> {
    (1..xs.len()).find_map(|k| {
        let (a, b) = (ys[k - 1], ys[k]);
        let hit = if rising {
            a <= level && b > level
        } else {
            a >= level && b < level
        };
        (xs[k] > t0 && hit).then(|| xs[k - 1] + (level - a) * (xs[k] - xs[k - 1]) / (b - a))
    })
}

/// m1_inv: CMOS inverter transient (overlap + junction charges) in check mode (T0 and T1 in
/// lockstep, bitwise) against LTspice: logic levels, 10/50/90 % edge times of both edges
/// (within 0.6 ns on 3 ns edges: LTspice samples a 5 V edge with 2-3 points, so its linear
/// interpolation is uncertain at that level; 0.5 ns until 's PULSE corner rules,
/// which move our points after the 1 us corner: 50 % fall 0.52 ns off) and the settled
/// waveform between the edges.
#[test]
fn mos1_inverter_transient_through_cli() {
    let (Some(run), Some(lt)) = (
        run_deck("m1_inv", &["--mode", "check", "--raw-double"]),
        fixture("m1_inv"),
    ) else {
        eprintln!("skip: decks not present");
        return;
    };
    let p = &run.plots[0];
    let (t, out) = (p.x(), real(p, "v(out)"));
    let j = lt.0.iter().position(|n| n == "v(out)").unwrap();
    let lt_t: Vec<f64> = lt.1.iter().map(|r| r[0]).collect();
    let lt_v: Vec<f64> = lt.1.iter().map(|r| r[j]).collect();
    for (x, lo, hi) in [
        (0.9e-6, 4.99, 5.01),
        (3.5e-6, -0.01, 0.01),
        (7.5e-6, 4.99, 5.01),
    ] {
        let v = interp(t, out, x);
        assert!(v > lo && v < hi, "v(out) at {x:e} = {v}");
        let w = interp(&lt_t, &lt_v, x);
        assert!(
            (v - w).abs() < 1e-4,
            "settled v(out) at {x:e}: {v} vs LTspice {w}"
        );
    }
    for (t0, rising) in [(1e-6, false), (4e-6, true)] {
        for level in [0.5, 2.5, 4.5] {
            let ours = crossing(t, out, t0, level, rising).unwrap();
            let theirs = crossing(&lt_t, &lt_v, t0, level, rising).unwrap();
            eprintln!(
                "m1_inv {} {level} V: ours {ours:e} LTspice {theirs:e} (diff {:.3e} s)",
                if rising { "rise" } else { "fall" },
                ours - theirs
            );
            assert!((ours - theirs).abs() < 0.6e-9, "{ours:e} vs {theirs:e}");
        }
    }
}

/// m1_tran: intrinsic (TOX) gate charges in a transient, check mode (T0 and T1 in lockstep,
/// bitwise) against LTspice. M1: current-driven gate with a resistive drain load (the Miller
/// plateau: v(g) is the integral of the gate charge); M2: drain ramp from -0.3 V (reverse mode
/// with vbs' > 0) to 8 V at a gate ramp, so i(vg2) is the intrinsic + overlap transcapacitance
/// current. Rows within 30 ns of a PWL corner (the current steps there, sampling decides) and
/// the first nanosecond (LTspice's first steps are 1e-13 s, FSSPEC-1's are not, 4.2 F2) are
/// skipped. Bounds relative to the LTspice column's span.
#[test]
fn mos1_gate_charge_transient_through_cli() {
    let (Some(run), Some(lt)) = (
        run_deck("m1_tran", &["--mode", "check", "--raw-double"]),
        fixture("m1_tran"),
    ) else {
        eprintln!("skip: decks not present");
        return;
    };
    let p = &run.plots[0];
    let corners = [2e-6, 5e-6, 6e-6, 10e-6];
    for (col, bound) in [
        ("v(g)", 2e-4),
        ("v(d)", 2e-4),
        ("i(vg2)", 1e-3),
        ("i(vd2)", 1e-4),
    ] {
        let j = lt.0.iter().position(|n| n == col).unwrap();
        let ys = real(p, col);
        let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
        for r in &lt.1 {
            lo = fs_spec::fmin(lo, r[j]);
            hi = fs_spec::fmax(hi, r[j]);
        }
        let mut acc = fs_testkit::Worst::new();
        for r in &lt.1 {
            if r[0] < 1e-9 || corners.iter().any(|c| (r[0] - c).abs() < 30e-9) {
                continue;
            }
            acc.add((interp(p.x(), ys, r[0]) - r[j]).abs() / (hi - lo), r[0]);
        }
        let worst = acc.result(&format!("m1_tran {col}"), MIN_ROWS);
        eprintln!(
            "m1_tran {col}: worst {:.2e} of span at {:e} s",
            worst.0, worst.1
        );
        assert!(worst.0 < bound, "{col}: {:e} at {:e}", worst.0, worst.1);
    }
}

/// m1_ring: the drain charge of the intrinsic model is identically 0 in saturation, so plain
/// trapezoidal integration would leave its current ringing undamped after the gate falls
/// through triode into saturation (it did: ±4e-5 A on a 10k drain). A peak detector on the
/// drain makes any such ringing a slowly varying v(c): LTspice ends at 1.638 V, plain trap at
/// 2.164 V, FSSPEC-1 (a charge flat over the previous step drops its trap history current,
/// deviation 7) at 1.628 V.
#[test]
fn mos1_drain_charge_ringing_through_cli() {
    let (Some(run), Some(lt)) = (
        run_deck("m1_ring", &["--mode", "check", "--raw-double"]),
        fixture("m1_ring"),
    ) else {
        eprintln!("skip: decks not present");
        return;
    };
    let p = &run.plots[0];
    let jc = lt.0.iter().position(|n| n == "v(c)").unwrap();
    let ours = real(p, "v(c)");
    let lt_t: Vec<f64> = lt.1.iter().map(|r| r[0]).collect();
    let lt_c: Vec<f64> = lt.1.iter().map(|r| r[jc]).collect();
    for t in [100e-6, 200e-6, 300e-6, 400e-6, 500e-6] {
        let (a, b) = (interp(p.x(), ours, t), interp(&lt_t, &lt_c, t));
        eprintln!("m1_ring v(c) at {t:e}: ours {a} LTspice {b}");
        assert!((a - b).abs() < 0.02, "v(c) at {t:e}: {a} vs {b}");
    }
}

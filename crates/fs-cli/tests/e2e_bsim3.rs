//! BSIM3 end to end: `fastspice -b` on the LTspice probe deck bsim3_tran (synthetic cards).

mod common;

use common::*;

/// bsim3_tran in check mode (T0 and T1 in lockstep, bitwise) against LTspice: current-driven
/// gate charging with resistive drain loads (Miller plateaus) of a capMod-2 power-MOSFET-like
/// card (m1) and a default capMod-3 card (m2), and a CMOS inverter (capMod 2 pmos, capMod 3
/// nmos, junction capacitances). Rows within 4 ns of a PULSE corner and the first ns are
/// skipped; bounds relative to the LTspice column's span.
///
/// The deck runs at a 0.05 ns maxstep (was 1 ns): at 1 ns the LTspice reference itself was
/// 8.35e-3 of span off LTspice's own converged (0.05 ns) v(d1) at 427 ns, four times the bound,
/// so the test compared the two simulators' coarse-step discretization errors, not the device
/// model. The coarse-step behaviour stays covered by
/// Tier 1 and the gates.
#[test]
fn bsim3_gate_charge_transient_through_cli() {
    let (Some(run), Some(lt)) = (
        run_deck("bsim3_tran", &["--mode", "check", "--raw-double"]),
        fixture("bsim3_tran"),
    ) else {
        eprintln!("skip: decks not present");
        return;
    };
    let p = &run.plots[0];
    let mut corners = vec![];
    for k in 0..4 {
        let t0 = 10e-9 + k as f64 * 1e-6;
        corners.extend([t0, t0 + 5e-9, t0 + 405e-9, t0 + 410e-9]);
        let t1 = 20e-9 + k as f64 * 250e-9;
        corners.extend([t1, t1 + 2e-9, t1 + 102e-9, t1 + 104e-9]);
    }
    let mut worst_all = 0.0f64;
    for (col, bound) in [
        ("v(g1)", 2e-3),
        ("v(d1)", 2e-3),
        ("v(g2)", 2e-3),
        ("v(d2)", 2e-3),
        ("v(out)", 2e-2),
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
            if r[0] < 1e-9 || corners.iter().any(|c| (r[0] - c).abs() < 4e-9) {
                continue;
            }
            acc.add((interp(p.x(), ys, r[0]) - r[j]).abs() / (hi - lo), r[0]);
        }
        let worst = acc.result(&format!("bsim3_tran {col}"), MIN_ROWS);
        eprintln!(
            "bsim3_tran {col}: worst {:.2e} of span at {:e} s",
            worst.0, worst.1
        );
        worst_all = fs_testkit::nan_max(worst_all, worst.0 / bound);
        assert!(worst.0 < bound, "{col}: {:e} at {:e}", worst.0, worst.1);
    }
    eprintln!("points: ours {}, LTspice {}", p.x().len(), lt.1.len());
}

/// The LT-compat BSIM3 bypass right after the operating point (lever C's
/// OP-restore check): bsim3_byp_op (.op then .tran, 1 ps edges at t = 0, so the first steps are
/// femtoseconds and a bypassed lane's capacitive current `ag0 C (v - v_rec)` is large). The
/// default (bypass on, check mode: T0 == T1) against `fs_bypass=0`: the OP row bit for bit;
/// every column, incl. the terminal-current probes Id/Ig/Ib/Is, within 1e-4 of its span on the
/// leading rows both runs put at the same times; and in both runs over the first 40 rows the
/// gate probe obeys KCL at g1, `Ig(M1) = I(IG1) - V(g1)/RG1`, within 1e-4 of I(IG1)'s step.
/// Before the fix the probes of a bypassed lane reported the finish's currents at the record's
/// inputs: Ig(M1) 0.99 mA instead of 1.70 mA at t = 1 ps.
#[test]
fn bsim3_bypass_after_op_through_cli() {
    let (Some(on), Some(off)) = (
        run_deck("bsim3_byp_op", &["--mode", "check", "--raw-double"]),
        run_deck("bsim3_byp_op", &["--raw-double", "--option", "fs_bypass=0"]),
    ) else {
        eprintln!("skip: decks not present");
        return;
    };
    let tran = |r: &Run| r.plots.iter().position(|p| p.axis.is_some()).unwrap();
    let (a, b) = (&on.plots[tran(&on)], &off.plots[tran(&off)]);
    assert_eq!(a.names, b.names);
    let same = a.x().iter().zip(b.x()).take_while(|(x, y)| x == y).count();
    assert!(
        same >= 5,
        "the first steps take the same times ({same} rows)"
    );
    let mut probes = 0;
    for n in a.names.iter().skip(1) {
        let (ya, yb) = (real(a, &n.to_lowercase()), real(b, &n.to_lowercase()));
        assert_eq!(ya[0].to_bits(), yb[0].to_bits(), "OP row: {n}");
        let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
        for &y in yb {
            lo = fs_spec::fmin(lo, y);
            hi = fs_spec::fmax(hi, y);
        }
        let span = fs_spec::fmax(hi - lo, 1e-12);
        for r in 0..same {
            let e = (ya[r] - yb[r]).abs() / span;
            assert!(e <= 1e-4, "{n}: {e:e} of span at row {r}");
        }
        probes += n.starts_with('I') as usize;
    }
    assert!(
        probes >= 16,
        "terminal-current probes in the raw: {:?}",
        a.names
    );
    // KCL at g1: IG1 = PULSE(0.3m 2m 0 1p 1p 400n 1u) into g1, RG1 = 10k to ground
    for p in [a, b] {
        let (ig, vg) = (real(p, "ig(m1)"), real(p, "v(g1)"));
        for (r, &t) in p.x().iter().enumerate().take(40) {
            let src = 0.3e-3 + 1.7e-3 * fs_spec::fmin(t / 1e-12, 1.0);
            let e = (ig[r] - (src - vg[r] / 10e3)).abs() / 1.7e-3;
            assert!(e <= 1e-4, "KCL at g1: {e:e} of the step at t = {t:e}");
        }
    }
}

/// bsim3_keys, level 49 cards with the keys LTspice aliases (tref,
/// vtho, ld, wd, n, php), implements (rd, rs) or ignores (HSPICE ACM/temperature/binning keys,
/// noise keys), runs in check mode (T0 = T1) and every Id matches LTspice; the ignored keys are
/// reported once per model in the log (k11: 14 keys, k12: 26; one line naming m11 and m12).
/// The deck is bsim3_keys with tight Newton tolerances: at
/// LTspice's defaults its rd/rs rows (m8, m9: internal nodes) stop up to 2.1e-4 away from its own
/// converged answer, and fastspice matches the converged one.
#[test]
fn bsim3_keys_through_cli() {
    let (Some(run), Some(lt)) = (
        run_deck("bsim3_keys_tight", &["--mode", "check", "--raw-double"]),
        fixture("bsim3_keys_tight"),
    ) else {
        eprintln!("skip: decks not present");
        return;
    };
    let p = &run.plots[0];
    let mut cols = 0;
    for (j, name) in lt.0.iter().enumerate() {
        if !name.starts_with("id(") {
            continue;
        }
        let ours = real(p, name);
        assert_eq!(ours.len(), lt.1.len(), "{name}: rows");
        let mut worst = 0.0f64;
        for (r, row) in lt.1.iter().enumerate() {
            worst = fs_testkit::nan_max(worst, rel(ours[r], row[j], 1e-9));
        }
        eprintln!("bsim3_keys {name}: worst rel {worst:.2e}");
        assert!(worst < 1e-6, "{name}: {worst:e}");
        cols += 1;
    }
    assert_eq!(cols, 13, "Id columns compared");
    let line = run
        .log
        .lines()
        .find(|l| l.contains("lt:model:BSIM3:warn:ignored"))
        .unwrap_or_else(|| panic!("no ignored-keys notice in the log:\n{}", run.log));
    assert!(line.contains("ignored: 40 ("), "{line}");
    assert!(line.trim_end().ends_with(" on m11, m12"), "{line}");
}

/// res_model: `R n1 n2 <RES model> value` (used by the power-MOSFET subcircuits next to their
/// BSIM3 cards): model R multiplier, model TC1/TC2 against the model TNOM, times the instance
/// tc factor; every current against LTspice at `.temp 100`.
#[test]
fn res_model_through_cli() {
    let (Some(run), Some(lt)) = (
        run_deck("res_model", &["--raw-double"]),
        fixture("res_model"),
    ) else {
        eprintln!("skip: decks not present");
        return;
    };
    let p = &run.plots[0];
    for (j, name) in lt.0.iter().enumerate() {
        if !name.starts_with("i(r") {
            continue;
        }
        let ours = real(p, name)[0];
        let e = rel(ours, lt.1[0][j], 1e-15);
        eprintln!(
            "res_model {name}: ours {ours:e} LTspice {:e} rel {e:.2e}",
            lt.1[0][j]
        );
        assert!(e < 1e-12, "{name}");
    }
}

/// bsim3_ac_tied: AC terminal currents of BSIM3 instances with tied terminals
/// (ours only, no LTspice). m1 (s=b, RD/RS) equals m2 (the same circuit with the
/// tie through a 0 V source) in Id, Ig, Is, Ib, and its four currents sum to 0; m3 (s=b without
/// RS: a row sum cannot split Is and Ib, the device's own row does) gives
/// numbers for all four that sum to 0; m4 (d=g, s=b=0, RD/RS) equals m5 (the ties through 0 V
/// sources) in Id, Ig, Is, Ib. T0 and T1 bitwise (check mode).
#[test]
fn bsim3_ac_tied_terminals() {
    let Some(run) = run_deck("bsim3_ac_tied", &["--mode", "check", "--raw-double"]) else {
        eprintln!("skip: deck not present");
        return;
    };
    let p = &run.plots[0];
    let z = |col: &str| match p.column(col) {
        Some(fs_out::plot::Column::Complex(v)) => (v[0].re, v[0].im),
        _ => panic!("no complex column {col}; have {:?}", p.names),
    };
    let close = |a: (f64, f64), b: (f64, f64), what: &str| {
        let e = fs_libm::hypot(a.0 - b.0, a.1 - b.1);
        let s = fs_spec::fmax(fs_libm::hypot(b.0, b.1), 1e-15);
        eprintln!("{what}: {a:?} vs {b:?} rel {:.2e}", e / s);
        assert!(e <= 1e-9 * s, "{what}: {a:?} vs {b:?}");
    };
    for t in ["id", "ig", "is", "ib"] {
        close(
            z(&format!("{t}(m1)")),
            z(&format!("{t}(m2)")),
            &format!("{t} m1/m2"),
        );
    }
    for m in ["m1", "m3"] {
        let sum = ["id", "ig", "is", "ib"].iter().fold((0.0, 0.0), |a, t| {
            let v = z(&format!("{t}({m})"));
            assert!(v.0.is_finite() && v.1.is_finite(), "{t}({m}) {v:?}");
            (a.0 + v.0, a.1 + v.1)
        });
        let scale = fs_libm::hypot(z(&format!("id({m})")).0, z(&format!("id({m})")).1);
        assert!(
            fs_libm::hypot(sum.0, sum.1) <= 1e-9 * scale,
            "KCL {m}: {sum:?} (|Id| {scale:e})"
        );
    }
    for t in ["id", "ig", "is", "ib"] {
        close(
            z(&format!("{t}(m4)")),
            z(&format!("{t}(m5)")),
            &format!("{t} m4/m5"),
        );
    }
}

/// An LTspice `.ac` probe fixture: lower-case column names and, per `.step` point, the (re, im)
/// of every column (real columns with im 0).
type AcFixture = (Vec<String>, Vec<Vec<(f64, f64)>>);

fn ac_fixture(name: &str) -> Option<AcFixture> {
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
                r.as_array()
                    .unwrap()
                    .iter()
                    .map(|x| match x {
                        serde_json::Value::Array(z) => {
                            (z[0].as_f64().unwrap(), z[1].as_f64().unwrap())
                        }
                        x => (x.as_f64().unwrap(), 0.0),
                    })
                    .collect()
            })
            .collect();
        Some((names, rows))
    })
}

/// The bsim3_cap<capmod> probes: five copies of one card (`ref`, `tt` = 1e-7,
/// `dcv` dtoxcv = 5e-9, `tox` = 1.5e-8, `dcvn` dtoxcv = -3e-9), each with AC 1 on one terminal per
/// copy (`i(v<x>_<variant><t>)`: terminal x's current with the AC source on terminal t), at
/// Vd -0.6, 0.5 and 1.5 V (forward and reverse drain junction), 1 MHz. Worst error per variant over
/// the steps: |ours - LTspice| relative to the largest |I| of that variant's 16 entries at that
/// step. `edit` may drop copies from the deck; the listed variants must all be compared.
fn b3cap_errs(name: &str, variants: &[&str], edit: impl FnOnce(String) -> String) -> Vec<f64> {
    let (Some(run), Some(lt)) = (
        run_deck_with(name, &["--mode", "check", "--raw-double"], edit),
        ac_fixture(name),
    ) else {
        eprintln!("skip: decks not present");
        return vec![0.0; variants.len()];
    };
    // one plot per step, or one plot with one point per step
    let at = |k: usize| match run.plots.len() {
        1 => (&run.plots[0], k),
        _ => (&run.plots[k], 0),
    };
    assert!(
        run.plots.len() == lt.1.len() || run.plots[0].x().len() == lt.1.len(),
        "{name}: steps"
    );
    // the result-neutral capMod 3 dtoxcv notice: on b3cap3 (models q2, q4), nowhere else
    let notes = run
        .log
        .lines()
        .filter(|l| l.contains("lt:model:BSIM3:warn:dtoxcv"))
        .count();
    if name == "bsim3_cap3" {
        assert!(
            notes >= 1,
            "{name}: no dtoxcv notice in the log:\n{}",
            run.log
        );
    } else {
        assert_eq!(notes, 0, "{name}: dtoxcv notice:\n{}", run.log);
    }
    let mut worst = vec![0.0f64; variants.len()];
    for (k, row) in lt.1.iter().enumerate() {
        let (p, ix) = at(k);
        for (vi, var) in variants.iter().enumerate() {
            let cols: Vec<(String, (f64, f64))> = ["g", "d", "s", "b"]
                .iter()
                .flat_map(|t| {
                    ["g", "d", "s", "b"]
                        .iter()
                        .map(move |x| format!("i(v{x}_{var}{t})"))
                })
                .map(|c| {
                    let j = lt.0.iter().position(|n| *n == c);
                    let j = j.unwrap_or_else(|| panic!("{name}: fixture has no {c}"));
                    (c, row[j])
                })
                .collect();
            let scale = cols.iter().fold(0.0f64, |a, (_, z)| {
                fs_spec::fmax(a, fs_libm::hypot(z.0, z.1))
            });
            assert!(scale > 0.0, "{name} {var} step {k}: empty");
            for (c, z) in &cols {
                let o = match p.column(c) {
                    Some(fs_out::plot::Column::Complex(v)) => v[ix],
                    _ => panic!("{name}: no complex column {c}"),
                };
                let e = fs_libm::hypot(o.re - z.0, o.im - z.1) / scale;
                if e > 1e-6 {
                    eprintln!("  {name} step {k} {c}: ours {o:?} LTspice {z:?} ({e:.2e})");
                }
                worst[vi] = fs_testkit::nan_max(worst[vi], e);
            }
        }
    }
    eprintln!("{name}: worst per variant {variants:?} = {worst:?}");
    worst
}

/// The deck without the dtoxcv copies (`_dcv` / `_dcvn` sources and instances).
fn drop_dtoxcv(t: String) -> String {
    t.lines()
        .filter(|l| {
            let first = l.split_whitespace().next().unwrap_or("").to_lowercase();
            !first.contains("_dcv")
        })
        .map(|l| format!("{l}\n"))
        .collect()
}

/// LTspice's junction transit time `tt` (diffusion charge tt*I, its
/// capacitance tt*g incl. gmin) on capMod 0..3, and `dtoxcv` on capMod 0 (no effect) and capMod 3
/// (the charge-centroid oxide toxp = tox - dtoxcv), against LTspice 17.2.4.
#[test]
fn bsim3_tt_dtoxcv_caps_through_cli() {
    let all = ["ref", "tt", "dcv", "tox", "dcvn"];
    for name in ["bsim3_cap0", "bsim3_cap3"] {
        let w = b3cap_errs(name, &all, |t| t);
        for (v, e) in all.iter().zip(&w) {
            assert!(*e < B3CAP_TOL, "{name} {v}: {e:e}");
        }
    }
    for name in ["bsim3_cap1", "bsim3_cap2"] {
        let some = ["ref", "tt", "tox"];
        let w = b3cap_errs(name, &some, drop_dtoxcv);
        for (v, e) in some.iter().zip(&w) {
            assert!(*e < B3CAP_TOL, "{name} {v}: {e:e}");
        }
    }
}

/// Bound of [`b3cap_errs`] (LTspice's .op Newton tolerance on the operating point).
const B3CAP_TOL: f64 = 1e-5;

/// Dtoxcv on capMod 1 and 2 changes LTspice's charges by a small non-reciprocal amount
/// fastspice does not model (accept-candidate, main): a loud decline, never a silent run.
#[test]
fn bsim3_dtoxcv_capmod12_declines() {
    for name in ["bsim3_cap1", "bsim3_cap2"] {
        let Some(r) = try_run_deck_with(name, &[], |t| t) else {
            eprintln!("skip: deck not present");
            return;
        };
        let e = r
            .err()
            .unwrap_or_else(|| panic!("{name}: dtoxcv on capMod 1/2 ran"));
        assert!(e.contains("lt:model:BSIM3:param:dtoxcv"), "{name}: {e}");
    }
}

/// `tt` in a transient (drain junction driven forward and back through 1 kohm, PULSE
/// corners at 10, 11, 51 and 52 ns; m1 with tt = 1e-7, m0 without) against LTspice 17.2.4 at its
/// time points (plotwinsize=0), check mode. Rows within 4 ns of a corner are skipped (as in
/// `bsim3_gate_charge_transient_through_cli`: there the two simulators' step placement
/// dominates); the tt effect itself, v(d1) - v(d), relative to its own span.
#[test]
fn bsim3_tt_transient_through_cli() {
    let (Some(run), Some(lt)) = (
        run_deck("bsim3_tt_tran", &["--mode", "check", "--raw-double"]),
        fixture("bsim3_tt_tran"),
    ) else {
        eprintln!("skip: decks not present");
        return;
    };
    let p = &run.plots[0];
    let corners = [10e-9, 11e-9, 51e-9, 52e-9];
    let jc = |c: &str| lt.0.iter().position(|n| n == c).unwrap();
    // the tt effect: LTspice's v(d1) - v(d) (up to 52 mV) against ours, relative to its span
    let (jd, jd1) = (jc("v(d)"), jc("v(d1)"));
    let (yd, yd1) = (real(p, "v(d)"), real(p, "v(d1)"));
    let dlt: Vec<f64> = lt.1.iter().map(|r| r[jd1] - r[jd]).collect();
    let span = dlt.iter().fold(0.0f64, |a, d| fs_spec::fmax(a, d.abs()));
    assert!(span > 0.01, "tt has no effect in the fixture ({span:e} V)");
    let mut acc = fs_testkit::Worst::new();
    for (r, d) in lt.1.iter().zip(&dlt) {
        if corners.iter().any(|c| (r[0] - c).abs() < 4e-9) {
            continue;
        }
        let ours = interp(p.x(), yd1, r[0]) - interp(p.x(), yd, r[0]);
        acc.add((ours - d).abs() / span, r[0]);
    }
    let (e, t) = acc.result("tt effect v(d1)-v(d)", MIN_ROWS);
    eprintln!("tt effect v(d1)-v(d): {e:.3e} of {span:.3e} V at {t:e}");
    let mut fails = vec![];
    if e >= B3TT_EFFECT_TOL {
        fails.push(format!("tt effect: {e:e} at {t:e}"));
    }
    for col in ["v(d)", "v(d1)", "id(m0)", "id(m1)", "ib(m0)", "ib(m1)"] {
        let j = jc(col);
        let ys = real(p, col);
        let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
        for r in &lt.1 {
            lo = fs_spec::fmin(lo, r[j]);
            hi = fs_spec::fmax(hi, r[j]);
        }
        let mut acc = fs_testkit::Worst::new();
        for r in &lt.1 {
            if corners.iter().any(|c| (r[0] - c).abs() < 4e-9) {
                continue;
            }
            acc.add((interp(p.x(), ys, r[0]) - r[j]).abs() / (hi - lo), r[0]);
        }
        let (e, t) = acc.result(col, MIN_ROWS);
        eprintln!("{col}: {e:.3e} of span at {t:e}");
        if e >= B3TT_TOL {
            fails.push(format!("{col}: {e:e} of span at {t:e}"));
        }
    }
    assert!(fails.is_empty(), "{fails:?}");
}

/// Bounds of [`bsim3_tt_transient_through_cli`] (relative to the span).
const B3TT_TOL: f64 = 2e-3;
const B3TT_EFFECT_TOL: f64 = 2e-2;

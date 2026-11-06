//! The relaxation oscillator EXTOSC
//! end to end on synthetic decks of our own. LTspice refuses a plain-text EXTOSC in a netlist,
//! so these decks have no LTspice
//! fixtures: the expectations are the closed forms of the EXTOSC law (ramp between Vtcap ± Vhcap,
//! charge current `m·Ic`, net discharge `Ic·duty/(1-duty)`, n7 high while charging) on stimuli
//! whose event times are known in closed form. Every deck also runs in check mode (T0 ≡ T1).

mod common;
use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::Command;

use fs_out::plot::{Column, Plot};
use fs_out::raw::read_raw;

/// Run `fastspice -b [--mode m] [--spec s]` on the deck text; `(exit, stderr, plot)`.
fn run(name: &str, text: &str, mode: &str, spec: Option<&str>) -> (i32, String, Option<Plot>) {
    let dir: PathBuf = std::env::temp_dir().join(format!(
        "fs-e2e-extosc-{name}-{mode}-{}-{}",
        spec.unwrap_or("default"),
        common::tmp_tag()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    std::fs::write(&deck, text).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .args(["--mode", mode])
        .args(spec.map(|s| ["--spec", s]).into_iter().flatten())
        .arg(&deck)
        .output_timeout()
        .expect("spawn fastspice");
    let plot = std::fs::read(deck.with_extension("raw"))
        .ok()
        .map(|b| read_raw(&b).expect("our raw readable").plots.remove(0));
    std::fs::remove_dir_all(&dir).ok();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stderr).into_owned(),
        plot,
    )
}

fn col<'a>(p: &'a Plot, c: &str) -> &'a [f64] {
    match p.column(c) {
        Some(Column::Real(v)) => v,
        _ => panic!("no column {c}: {:?}", p.names),
    }
}

/// Rising (`true`) and falling crossings of `c` through `mid`, linearly interpolated.
fn edges(p: &Plot, c: &str, mid: f64) -> Vec<(bool, f64)> {
    let (t, v) = (p.x(), col(p, c));
    let mut e = Vec::new();
    for i in 1..t.len() {
        let (a, b) = (v[i - 1] - mid, v[i] - mid);
        if (a < 0.0) != (b < 0.0) {
            e.push((b >= 0.0, t[i - 1] + (t[i] - t[i - 1]) * a / (a - b)));
        }
    }
    e
}

/// Check mode under both specs, then a run under the default spec.
fn checked(name: &str, text: &str) -> Plot {
    for spec in ["FSSPEC-1", "FSSPEC-2"] {
        let (code, err, _) = run(name, text, "check", Some(spec));
        assert_eq!(code, 0, "{name}: check mode ({spec}) failed: {err}");
    }
    let (code, err, plot) = run(name, text, "run", None);
    assert_eq!(code, 0, "{name}: {err}");
    plot.expect("raw")
}

/// Rising clock edges after `t0`: their periods (each within `rel` of `want`) and the ramp's
/// extremes after `t0`.
fn periods(p: &Plot, t0: f64, want: f64, rel: f64) -> (f64, f64) {
    let r: Vec<f64> = edges(p, "v(clk)", 0.5)
        .into_iter()
        .filter(|&(up, t)| up && t > t0)
        .map(|(_, t)| t)
        .collect();
    assert!(r.len() >= 3, "too few clock edges: {r:?}");
    for w in r.windows(2) {
        let d = w[1] - w[0];
        assert!(
            ((d - want) / want).abs() <= rel,
            "period {d:e}, closed form {want:e} (edges {r:?})"
        );
    }
    let (t, v) = (p.x(), col(p, "v(ct)"));
    let sel = || (0..t.len()).filter(|&i| t[i] > t0).map(|i| v[i]);
    (
        sel().fold(f64::INFINITY, |a, b| if b < a { b } else { a }),
        sel().fold(f64::NEG_INFINITY, |a, b| if b > a { b } else { a }),
    )
}

/// EXTOSC is on by default (spec 16); the decks run without any option.
const OPT: &str = "";
/// `fs_adev_extosc=0` turns it off again.
const OFF: &str = ".options fs_adev_extosc=0\n";

/// Icharge = 7u into 150p between 0.29 and 1.21 V, duty .5: charge and discharge 19.714 us each
/// (the chip A constants; LTspice 39.529 us with its ~70 ns current flips).
#[test]
fn icharge_free_running() {
    let p = checked(
        "ich",
        &format!(
            "* EXTOSC icharge\nC1 ct 0 150p\n\
             A1 ct 0 0 0 0 clkb clk 0 extosc duty=.5 icharge=7u vtcap=.75 vhcap=.46 trise=10n\n\
             Rk clk 0 1k\nRb clkb 0 1k\n{OPT}.tran 0 300u\n.end\n"
        ),
    );
    let t = 2.0 * 150e-12 * 0.92 / 7e-6;
    let (lo, hi) = periods(&p, 30e-6, t, 5e-4);
    assert!(
        (lo - 0.29).abs() < 1e-3 && (hi - 1.21).abs() < 1e-3,
        "{lo} {hi}"
    );
    // the OP leaves the floating ramp node at 0 (spec 16.4), charging: the clock is high at once
    // (no hold) and falls at the first upper turn C·Vhi/Ic
    let e = edges(&p, "v(clk)", 0.5);
    let first = e.iter().find(|x| !x.0).expect("a falling clock edge").1;
    let want = 150e-12 * 1.21 / 7e-6;
    assert!((first - want).abs() < 1e-3 * want, "{first:e} vs {want:e}");
    // n6 is the complement
    let b = edges(&p, "v(clkb)", 0.5);
    assert!(
        b.iter().any(|x| x.0 && (x.1 - first).abs() < 50e-9),
        "{b:?}"
    );
}

/// (spec 16.6), fastspice behaviour only (LTspice refuses a plain EXTOSC): `ic=0`,
/// `burst=...` and a table with n3 tied leave the deck as without them (bit-identical vectors);
/// `Idischarge` alone gives the charge current `Idischarge·(1-duty)/duty`, so the law period
/// `C·(Vhi-Vlo)/(Ic·duty)` of Icharge = 7u at duty .8 from Idischarge = 28u.
#[test]
fn accepted_keys() {
    let deck = |name: &str, keys: &str| {
        checked(
            name,
            &format!(
                "* EXTOSC accepted keys\nC1 ct 0 150p\n\
                 A1 ct 0 0 0 0 0 clk 0 extosc duty=.8 vtcap=.75 vhcap=.46{keys}\n\
                 Rk clk 0 1k\n{OPT}.tran 0 200u\n.end\n"
            ),
        )
    };
    let base = deck("acc0", " icharge=7u");
    let t = 150e-12 * 0.92 / (7e-6 * 0.8);
    periods(&base, 30e-6, t, 5e-4);
    for (name, keys) in [
        ("acc_ic0", " icharge=7u ic=0"),
        ("acc_burst", " icharge=7u burst=X1"),
        ("acc_tn3", " icharge=7u tbl(0,2,1,3)"),
    ] {
        let p = deck(name, keys);
        for c in ["v(ct)", "v(clk)"] {
            assert_eq!(col(&p, c), col(&base, c), "{name}: {c}");
        }
        assert_eq!(p.x(), base.x(), "{name}: time axis");
    }
    // ic=1 with the oscillator disabled at the OP (n4 low until 50 us, the `startup` carriers'
    // form): no effect; enabled at the OP likewise (below); without an OP (uic) it
    // declines the run (`refusals`)
    let run = |name: &str, ic: &str| {
        checked(
            name,
            &format!(
                "* EXTOSC ic=1 held at the OP\nC1 ct 0 150p\nVr r 0 PWL(0 0 50u 0 50.1u 1)\n\
                 A1 ct 0 0 r 0 0 clk 0 extosc duty=.8 vtcap=.75 vhcap=.46 icharge=7u vt=.5{ic}\n\
                 Rk clk 0 1k\n{OPT}.tran 0 200u\n.end\n"
            ),
        )
    };
    let (r0, r1) = (run("acc_run", ""), run("acc_ic1", " ic=1"));
    assert_eq!(r1.x(), r0.x(), "ic=1: time axis");
    for c in ["v(ct)", "v(clk)"] {
        assert_eq!(col(&r1, c), col(&r0, c), "ic=1: {c}");
    }
    periods(&r1, 80e-6, t, 5e-4);
    // (spec 16.6, LT 17.2.4): ic=1 with the oscillator enabled at the OP (n4
    // high from t = 0) runs and equals ic=0 bit for bit
    let run_en = |name: &str, ic: &str| {
        checked(
            name,
            &format!(
                "* EXTOSC ic=1 enabled at the OP\nC1 ct 0 150p\nVr r 0 1\n\
                 A1 ct 0 0 r 0 0 clk 0 extosc duty=.8 vtcap=.75 vhcap=.46 icharge=7u vt=.5{ic}\n\
                 Rk clk 0 1k\n{OPT}.tran 0 200u\n.end\n"
            ),
        )
    };
    let (e0, e1) = (run_en("acc_en", ""), run_en("acc_en_ic1", " ic=1"));
    assert_eq!(e1.x(), e0.x(), "ic=1 enabled: time axis");
    for c in ["v(ct)", "v(clk)"] {
        assert_eq!(col(&e1, c), col(&e0, c), "ic=1 enabled: {c}");
    }
    periods(&e1, 30e-6, t, 5e-4);
    let p = deck("acc_idis", " idischarge=28u");
    let (lo, hi) = periods(&p, 30e-6, t, 5e-4);
    assert!(
        (lo - 0.29).abs() < 1e-3 && (hi - 1.21).abs() < 1e-3,
        "{lo} {hi}"
    );
}

/// No Icharge: the charge current is the current out of n2, a 1.285 V source behind 100 ohm
/// into 22k (chip B constants: C 137p, 0..1 V, duty .95): `T = C·dV/(Ic·duty)`.
#[test]
fn vextres_current() {
    let p = checked(
        "ext",
        &format!(
            "* EXTOSC vextres\nC1 ct 0 137p\nR1 rt 0 22k\n\
             A1 ct rt 0 0 0 0 clk 0 extosc tripdt=1n vextres=1.285 vtcap=.5 vhcap=.5 duty=.95\n\
             Rk clk 0 1k\n{OPT}.tran 0 40u\n.end\n"
        ),
    );
    let ic = 1.285 / 22.1e3;
    let t = 137e-12 / (ic * 0.95);
    let (lo, hi) = periods(&p, 5e-6, t, 5e-4);
    assert!(lo.abs() < 1e-3 && (hi - 1.0).abs() < 1e-3, "{lo} {hi}");
}

/// Without Vtcap, Vhcap and duty (spec 16.6 defaults): the ramp turns at
/// 1.7 / 1.0 V with duty 0.9. Chip C constants (C 1.3n, RT 16.9k, default Vextres): LTspice 17.2.4
/// turns at 1.6999/0.9985 V, tc 9177.7 ns, td 1024.3 ns, tc/(tc+td) 0.8996; the closed
/// form gives tc 9154 ns (LTspice's own ~70 ns current flips make its period +0.3 %, as).
/// Before, the instance was declined `lt:adev:EXTOSC:vtcap`.
#[test]
fn defaults_trip_and_duty() {
    let p = checked(
        "def",
        &format!(
            "* EXTOSC defaults\nC1 ct 0 1.3n\nR1 rt 0 16.9k\n\
             A1 ct rt 0 0 0 0 clk 0 extosc tripdt=10n nobreak\n\
             Rk clk 0 1k\n{OPT}.tran 0 120u\n.end\n"
        ),
    );
    let ic = 1.69 / 17.0e3;
    let tc = 1.3e-9 * 0.7 / ic;
    let (lo, hi) = periods(&p, 30e-6, tc / 0.9, 5e-4);
    assert!(
        (lo - 1.0).abs() < 2e-3 && (hi - 1.7).abs() < 2e-3,
        "{lo} {hi}"
    );
    // n7 is high while charging: high time over period = duty
    let e: Vec<(bool, f64)> = edges(&p, "v(clk)", 0.5)
        .into_iter()
        .filter(|x| x.1 > 30e-6)
        .collect();
    let i = e.iter().position(|x| x.0).expect("a rising edge");
    let (r0, f0, r1) = (e[i].1, e[i + 1].1, e[i + 2].1);
    let duty = (f0 - r0) / (r1 - r0);
    assert!((duty - 0.9).abs() < 1e-3, "duty {duty}");
    // only one of Vtcap/Vhcap given stays refused
    let (code, err, _) = run(
        "def1",
        &format!(
            "* EXTOSC vtcap alone\nC1 ct 0 1.3n\nR1 rt 0 16.9k\n\
             A1 ct rt 0 0 0 0 clk 0 extosc vtcap=1\nRk clk 0 1k\n{OPT}.tran 0 20u\n.end\n"
        ),
        "run",
        None,
    );
    assert_ne!(code, 0, "{err}");
    assert!(err.contains("lt:adev:EXTOSC:vhcap"), "{err}");
}

/// A current source pushing current INTO n2 charges with its magnitude (spec 16.2; LTspice on the
/// Chip D demo: 10.204 uA into n2, 10p, 0..1 V, duty .98 -> period 1.000 us; before
/// fastspice clamped the n2 current at 0 and the ramp never moved).
#[test]
fn n2_current_source() {
    let p = checked(
        "isrc",
        &format!(
            "* EXTOSC n2 current source\nC1 ct 0 10p\nI1 0 rt 10.204u\n\
             A1 ct rt 0 0 0 0 clk 0 extosc tripdt=1n vextres=1 vtcap=.5 vhcap=.5 duty=.98\n\
             Rk clk 0 1k\n{OPT}.tran 0 10u\n.end\n"
        ),
    );
    let t = 10e-12 / (10.204e-6 * 0.98);
    let (lo, hi) = periods(&p, 2e-6, t, 5e-4);
    assert!(lo.abs() < 2e-3 && (hi - 1.0).abs() < 2e-3, "{lo} {hi}");
}

/// A table multiplier on n3 (chip E tbl(.75,.14,2,1) at V(n3) = 1: m = 0.312) and the linear
/// multiplier without a table (m = V(n3) = 0.5).
#[test]
fn multiplier() {
    for (name, n3, tbl, m) in [
        ("tbl", "1", " tbl(.75,.14,2,1)", 0.14 + 0.25 * 0.86 / 1.25),
        ("lin", "0.5", "", 0.5),
    ] {
        let p = checked(
            name,
            &format!(
                "* EXTOSC multiplier\nC1 ct 0 100p\nV3 m 0 {n3}\n\
                 A1 ct 0 m 0 0 0 clk 0 extosc icharge=10u vtcap=.5 vhcap=.5 duty=.5{tbl}\n\
                 Rk clk 0 1k\n{OPT}.tran 0 400u\n.end\n"
            ),
        );
        let t = 2.0 * 100e-12 / (10e-6 * m);
        periods(&p, 50e-6, t, 5e-4);
    }
}

/// The run input n4 (Vt .5): low from 100 us to 150 us stops the ramp at once (clock low, n1
/// sinks `(V1-Vlo)·Id/(Vhi-Vlo)`, so it decays towards Vlo with tau = C·span/Id), high again
/// restarts with a charge phase from about Vlo, clocking at once (spec 16.4).
#[test]
fn run_stop_and_restart() {
    let p = checked(
        "run",
        &format!(
            "* EXTOSC run pin\nC1 ct 0 100p\nVr r 0 PWL(0 1 100u 1 100.01u 0 150u 0 150.01u 1)\n\
             A1 ct 0 0 r 0 0 clk 0 extosc icharge=10u vtcap=1 vhcap=.5 duty=.5 vt=.5 vh=10m\n\
             Rk clk 0 1k\n{OPT}.tran 0 200u\n.end\n"
        ),
    );
    let (t, v, c) = (p.x(), col(&p, "v(ct)"), col(&p, "v(clk)"));
    let at = |tq: f64| {
        (0..t.len())
            .min_by(|&a, &b| (t[a] - tq).abs().total_cmp(&(t[b] - tq).abs()))
            .unwrap()
    };
    // stopped: clock low, ramp at Vlo (tau = 100p·1/10u = 10 us, 50 us in: e^-5 of the swing)
    let i = at(149e-6);
    assert!(
        c[i] < 0.01 && (v[i] - 0.5).abs() < 0.01,
        "{} {}",
        c[i],
        v[i]
    );
    // restart (spec 16.4: a run enable clocks at once): clock high (charging) right after
    // 150 us, the first turn (Vhi-Vlo)·C/Ic = 10 us later
    let e: Vec<_> = edges(&p, "v(clk)", 0.5)
        .into_iter()
        .filter(|x| x.1 > 150e-6)
        .collect();
    assert!(e[0].0 && e[0].1 < 150.1e-6, "{e:?}");
    assert!(
        !e[1].0 && (e[1].1 - (150.01e-6 + 10e-6)).abs() < 0.2e-6,
        "{e:?}"
    );
}

/// Spec 16.4: an absent Vt (run, n4) or Vtgo (go, n5) is (Vhigh+Vlow)/2: the deck
/// without it gives, bit for bit, the waveforms of the deck that writes that value (default
/// levels and Vhigh=2), in run and check mode; the input still stops the clock.
#[test]
fn default_thresholds_are_the_level_midpoint() {
    for (name, pins, key, lv, mid) in [
        ("run", "ct 0 0 r 0 0", "vt", "", ".5"),
        ("go", "ct 0 0 0 r 0", "vtgo", "", ".5"),
        ("run2", "ct 0 0 r 0 0", "vt", " vhigh=2", "1"),
        ("go2", "ct 0 0 0 r 0", "vtgo", " vhigh=2", "1"),
    ] {
        let deck = |vt: &str| {
            format!(
                "* EXTOSC default {key}\nC1 ct 0 100p\nVr r 0 PWL(0 2 100u 2 100.4u 0 150u 0 150.4u 2)\n\
                 A1 {pins} clk 0 extosc icharge=10u vtcap=1 vhcap=.5 duty=.5{lv}{vt}\n\
                 Rk clk 0 1k\n{OPT}.tran 0 200u\n.end\n"
            )
        };
        let a = checked(&format!("dth{name}"), &deck(""));
        let b = checked(&format!("dth{name}x"), &deck(&format!(" {key}={mid}")));
        assert_eq!(a.names, b.names, "{name}");
        for n in &a.names {
            let (x, y) = (col(&a, &n.to_lowercase()), col(&b, &n.to_lowercase()));
            assert_eq!(x.len(), y.len(), "{name}: {n}");
            assert!(
                x.iter().zip(y).all(|(u, v)| u.to_bits() == v.to_bits()),
                "{name}: {n} differs from {key}={mid}"
            );
        }
        // stopped while the input is low: no clock edge from 101 us to 150 us
        let e = edges(&a, "v(clk)", 0.5);
        assert!(e.iter().any(|x| x.1 < 100e-6), "{name}: {e:?}");
        assert!(
            e.iter().all(|x| !(x.1 > 101e-6 && x.1 < 150e-6)),
            "{name}: {e:?}"
        );
    }
}

/// A clock that discharges its own ramp: n6 (no Trise) closes a 10-ohm switch across the timing
/// capacitor. Its outputs follow the committed state (spec 16.3): decided at the trial
/// point, a step across Vhi had no consistent iterate and died with "Timestep too small" at
/// 28 us. Period: the charge time C·(Vhi-Vlo)/Ic plus a switch discharge of a few ns.
#[test]
fn self_discharge_through_own_clock() {
    let p = checked(
        "selfdis",
        &format!(
            "* EXTOSC discharged by its own n6\nC1 ct 0 150p\n\
             A1 ct 0 0 0 0 clkb clk 0 extosc duty=.5 icharge=7u vtcap=.75 vhcap=.46\n\
             Rk clk 0 1k\nRb clkb 0 1k\nS1 ct 0 clkb 0 SWM\n\
             .model SWM SW(Ron=10 Roff=1G Vt=.5)\n{OPT}.tran 0 300u\n.end\n"
        ),
    );
    let t = 150e-12 * 0.92 / 7e-6;
    let (lo, hi) = periods(&p, 30e-6, t, 0.02);
    assert!(
        lo > 0.2 && lo < 0.3 && (hi - 1.21).abs() < 1e-2,
        "{lo} {hi}"
    );
}

/// Turned off by its option, and with unmeasured keys, EXTOSC is refused with its own key.
#[test]
fn refusals() {
    for (name, extra, opt, key) in [
        ("off", "", OFF, "lt:adev:EXTOSC"),
        // Ic=1 runs at an OP; without one (uic, below) it is unmeasured
        ("ic", " ic=1", OPT, "lt:adev:EXTOSC:ic"),
        (
            "idis",
            " idischarge=1u",
            OPT,
            "lt:adev:EXTOSC:idischarge-icharge",
        ),
        ("burst", " freqmult=2", OPT, "lt:adev:EXTOSC:freqmult"),
        ("noich", "", OPT, "lt:adev:EXTOSC:n2"),
    ] {
        let ich = if name == "noich" { "" } else { " icharge=1u" };
        let (code, err, _) = run(
            name,
            &format!(
                "* EXTOSC refused\nC1 ct 0 1n\n\
                 A1 ct 0 0 0 0 0 clk 0 extosc vtcap=.5 vhcap=.5 duty=.5{ich}{extra}\n\
                 Rk clk 0 1k\n{opt}.tran 0 10u{uic}\n.end\n",
                uic = if name == "ic" { " uic" } else { "" }
            ),
            "run",
            None,
        );
        assert_ne!(code, 0, "{name}: accepted");
        assert!(err.contains(key), "{name}: {err}");
    }
}

/// `Ref` (spec 16.6): accepted and ignored where every connected threshold input has its
/// own value (n4/n5 at com, or n4 with `vt`); n4 connected without `vt` is refused with
/// `lt:adev:EXTOSC:ref-default` (whether LTspice reads Ref as that default is unmeasured).
#[test]
fn ref_rules() {
    for (name, n4, extra, refused) in [
        ("ref_nc", "0", "", false),
        ("ref_vt", "run", " vt=.5", false),
        ("ref_novt", "run", "", true),
    ] {
        let (code, err, _) = run(
            name,
            &format!(
                "* EXTOSC ref\nC1 ct 0 1n\nVr run 0 1\n\
                 A1 ct 0 0 {n4} 0 0 clk 0 extosc vtcap=.5 vhcap=.5 duty=.5 icharge=1u ref=1{extra}\n\
                 Rk clk 0 1k\n{OPT}.tran 0 10u\n.end\n"
            ),
            "run",
            None,
        );
        if refused {
            assert_ne!(code, 0, "{name}: accepted");
            assert!(err.contains("lt:adev:EXTOSC:ref-default"), "{name}: {err}");
        } else {
            assert_eq!(code, 0, "{name}: {err}");
        }
    }
}

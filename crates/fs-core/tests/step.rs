//! Step-control parity with LTspice: the probe decks
//! `tests/decks/step/*.net` against LTspice 17.2.4's accepted time points
//! (`tests/fixtures/ltspice/step/<deck>.json`, every point saved, `run_probes.py`). Every run is
//! in check mode (T0 and T1 in lockstep) and compared bitwise with a T1 run.

use std::path::PathBuf;

use fs_core::{ExecTier, PlanOptions, Sim, plan};
use fs_ir::output::FlaggedWaveforms;
use serde_json::Value;

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

/// Our accepted times (check mode == T1, bitwise) and LTspice's.
fn times(dir: &str, name: &str) -> (Vec<f64>, Vec<f64>) {
    let p = root().join(format!("tests/decks/{dir}/{name}.net"));
    let d = fs_front::load(&p, &fs_front::FrontOptions::default()).expect("deck loads");
    assert!(!d.has_errors(), "{name}: {}", d.render_diagnostics());
    let c = d
        .circuits
        .into_iter()
        .next()
        .map(std::sync::Arc::unwrap_or_clone)
        .expect("one circuit");
    let pl = plan(&c, &PlanOptions::default()).unwrap_or_else(|d| panic!("{d:?}"));
    let mut runs = Vec::new();
    for tier in [ExecTier::Check, ExecTier::T1] {
        let mut sim = Sim::new(&pl).unwrap();
        let mut w = FlaggedWaveforms::default();
        sim.run_tran(tier, &mut w)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        runs.push(w.waves.scale);
    }
    let bits = |v: &[f64]| v.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
    assert_eq!(bits(&runs[0]), bits(&runs[1]), "{name}: check vs T1");
    let f = root().join(format!("tests/fixtures/ltspice/step/{name}.json"));
    let v: Value = serde_json::from_str(&std::fs::read_to_string(&f).unwrap()).unwrap();
    let lt = v["times"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_f64().unwrap())
        .collect();
    (runs.pop().unwrap(), lt)
}

fn steps(t: &[f64]) -> Vec<f64> {
    t.windows(2).map(|w| w[1] - w[0]).collect()
}

fn rel(a: f64, b: f64) -> f64 {
    (a - b).abs() / fs_spec::fmax(a.abs(), b.abs())
}

/// F2 (measured, not adopted): LTspice's first two steps are
/// min(1e-5*maxstep, 1e-9), then doubling; the fixtures keep that fact checked.
#[test]
fn ltspice_first_steps() {
    for (name, maxstep) in [
        ("dc_r", 1.0 / 1024.0),
        ("dc_rc", 0.01 / 1024.0),
        ("sin_r_tmax_big", 1e-3),
    ] {
        let (_, lt) = times("step", name);
        let h = steps(&lt);
        let h0 = if 1e-5 * maxstep < 1e-9 {
            1e-5 * maxstep
        } else {
            1e-9
        };
        assert!(
            rel(h[0], h0) < 1e-6 && rel(h[1], h0) < 1e-6 && rel(h[2], 2.0 * h0) < 1e-6,
            "{name}"
        );
    }
}

/// F1: maxstep without Tmax is tstop/1024 (tstart and tstep do not enter).
#[test]
fn default_maxstep_is_tstop_over_1024() {
    for (name, tstop) in [
        ("dc_r", 1.0),
        ("dc_r_tstart", 1.0),
        ("dc_r_tstep", 1.0),
        ("dc_r_tstop3", 3.0),
    ] {
        let (ours, lt) = times("step", name);
        let hmax = |t: &[f64]| {
            steps(t)
                .into_iter()
                .fold(0.0, |m: f64, h| if h > m { h } else { m })
        };
        assert!(rel(hmax(&lt), tstop / 1024.0) < 1e-9, "{name}: LTspice");
        assert!(rel(hmax(&ours), tstop / 1024.0) < 1e-9, "{name}: ours");
        // our first steps are larger than LTspice's (F2 not adopted)
        assert!(
            rel(ours.len() as f64, lt.len() as f64) < 0.02,
            "{name}: {} vs {}",
            ours.len(),
            lt.len()
        );
    }
}

/// Fraction of LTspice's points with one of ours within 1e-3 of the local LTspice step (point
/// positions; `run_probes.py cmp` "near").
fn near(lt: &[f64], ours: &[f64]) -> f64 {
    let mut hit = 0usize;
    for (i, &x) in lt.iter().enumerate() {
        let mut hl = f64::INFINITY;
        if i > 0 {
            hl = fs_spec::fmin(hl, x - lt[i - 1]);
        }
        if i + 1 < lt.len() {
            hl = fs_spec::fmin(hl, lt[i + 1] - x);
        }
        let k = ours.partition_point(|&t| t < x);
        let mut d = f64::INFINITY;
        for j in [k.wrapping_sub(1), k] {
            if j < ours.len() {
                d = fs_spec::fmin(d, (ours[j] - x).abs());
            }
        }
        if d <= 1e-3 * hl {
            hit += 1;
        }
    }
    hit as f64 / lt.len() as f64
}

/// PWL corners: LTspice's full step then
/// the remainder (no SPICE 1.9 split), the restart `0.1*min(saveDelta, span)` without
/// enlargement and the cap `0.03*T_last`: point counts within 1 % and positions (LTspice's
/// points matched by ours) at least 90 % on the resistive decks.
#[test]
fn pwl_points_match_ltspice() {
    for name in [
        "pwl_r",
        "pwl_rc",
        "pwl_r_dense",
        "pwl_rc_dense",
        "pwl_seg",
        "pwl_flat",
        "pwl_late",
        "pwl_2src",
        "pwl_dense2",
    ] {
        let (ours, lt) = times("step", name);
        let r = ours.len() as f64 / lt.len() as f64;
        assert!(
            (r - 1.0).abs() < 0.01,
            "{name}: {} vs {}",
            ours.len(),
            lt.len()
        );
        // the RC deck's LTE-limited steps keep the first-step offset (F2 not adopted)
        if name != "pwl_rc_dense" {
            let n = near(&lt, &ours);
            assert!(n >= 0.9, "{name}: positions {n}");
        }
    }
}

/// SIN step cap: LTspice's point count within 1.5 % (fitted rule); no cap for
/// a B-source sine or a zero frequency.
#[test]
fn sin_point_counts_match_ltspice() {
    for name in [
        "sin_r",
        "sin_r_10k",
        "sin_r_2src",
        "sin_r_amp0",
        "sin_r_freq0",
        "sin_r_ncyc",
        "sin_r_phase",
        "sin_r_td",
        "sin_r_theta",
        "sin_r_tmax_big",
        "sin_r_tmax_small",
        "sin_r_tstart",
        "sin_rc",
        "isin_r",
        "bsin_r",
    ] {
        let (ours, lt) = times("step", name);
        let r = ours.len() as f64 / lt.len() as f64;
        assert!(
            (r - 1.0).abs() < 0.015,
            "{name}: {} vs {}",
            ours.len(),
            lt.len()
        );
    }
}

/// The voltage-doubler guard deck: LTspice's point count (was 0.24x before the SIN cap).
#[test]
fn doubler_point_count() {
    let (ours, lt) = times("guards", "doubler");
    let r = ours.len() as f64 / lt.len() as f64;
    assert!((r - 1.0).abs() < 0.02, "{} vs {}", ours.len(), lt.len());
}

/// PULSE corner rule: point counts within 6 % of
/// LTspice's on every PULSE probe (were 0.31-0.96: pulse_tmax 0.307, pulse_r_fast 0.606).
/// The remaining gap on the 1 ns edges is LTspice's tiny-remainder chains (a 1e-17 s landing,
/// then doubling) where our float sums land differently.
#[test]
fn pulse_point_counts_near_ltspice() {
    for name in [
        "pulse_r",
        "pulse_rc",
        "pulse_r_tr0",
        "pulse_r_fast",
        "pulse_rc_fast",
        "pulse_asym",
        "pulse_td",
        "pulse_2src",
        "pulse_ncyc",
        "pulse_rlc",
        "pulse_slow",
        "pulse_tmax",
        "pulse_tmax_opt",
        "pulse_opt_tmax",
        "pulse_opt_only",
    ] {
        let (ours, lt) = times("step", name);
        let r = ours.len() as f64 / lt.len() as f64;
        assert!(
            (r - 1.0).abs() < 0.06,
            "{name}: {} vs {}",
            ours.len(),
            lt.len()
        );
    }
    // with Tmax 1u LTspice's first step (1e-5*Tmax = 1e-11) is ours too: every point agrees
    let (ours, lt) = times("step", "pulse_tmax");
    assert_eq!(ours.len(), lt.len());
    assert!(near(&lt, &ours) > 0.99);
}

/// maxstep = min(Tmax, .options maxstep), each when given
/// (Tmax won): the largest step is 0.2u in LTspice and ours on all three decks.
#[test]
fn maxstep_is_the_smaller_of_tmax_and_option() {
    for name in ["pulse_tmax_opt", "pulse_opt_tmax", "pulse_opt_only"] {
        let (ours, lt) = times("step", name);
        let hmax = |t: &[f64]| {
            steps(t)
                .into_iter()
                .fold(0.0, |m: f64, h| if h > m { h } else { m })
        };
        assert!(rel(hmax(&lt), 0.2e-6) < 1e-6, "{name}: LTspice");
        assert!(rel(hmax(&ours), 0.2e-6) < 1e-6, "{name}: ours");
    }
}

/// Slewing A-device with one shunt: from 10 ns before the rising edge and from the
/// falling edge's first corner, 70 ns each (PULSE corner rule, breakpoint restart, doubling,
/// maxstep, the slew and its ringing), every LTspice point has one of ours (the evidence that
/// the step rules, not the A-device, set this sequence). With both shunts LTspice limits the
/// steps further (`adev_slew_shunt2`, test below).
#[test]
fn slewing_one_shunt_points_match_ltspice_at_edges() {
    let (ours, lt) = times("step", "adev_slew_shunt1");
    let r = ours.len() as f64 / lt.len() as f64;
    assert!((r - 1.0).abs() < 0.01, "{} vs {}", ours.len(), lt.len());
    for (lo, hi) in [(0.99e-6, 1.07e-6), (10.001e-6 * (1.0 - 1e-12), 10.07e-6)] {
        let win = |t: &[f64]| {
            t.iter()
                .copied()
                .filter(|&x| x >= lo && x <= hi)
                .collect::<Vec<_>>()
        };
        let (o, l) = (win(&ours), win(&lt));
        assert_eq!(o.len(), l.len(), "[{lo:e}, {hi:e}]");
        assert!(near(&l, &o) > 0.99, "[{lo:e}, {hi:e}]");
    }
}

/// Slewing A-device with both shunts: LTspice
/// controls the slew capacitor's LTE with its own tolerances and the strict 0.9 acceptance, and
/// keeps the integration order across the target flip. From the input's first corner (1 us; the
/// points before it differ by the unadopted first step F2) to tstop every
/// LTspice point has one of ours and the counts agree: slow and 1 ns input edges, Rout 10 and
/// 300, trtol 1 and 4, Ref 0.15, Rhigh != Rlow with Tfall != Trise (both edges), Vlow != 0, q and
/// qn driven, and the deck `adev_slew_shunt2` (both edges, 20 us).
#[test]
fn slewing_both_shunts_points_match_ltspice_after_first_corner() {
    for name in [
        "adev_slew_shunt2",
        "adev_slew2_slow",
        "adev_slew2_trtol1",
        "adev_slew2_fast_r300",
        "adev_slew2_fast_trtol4",
        "adev_slew2_fast_ref",
        "adev_slew2_asym",
        "adev_slew2_vlow",
        "adev_slew2_inv",
    ] {
        let (ours, lt) = times("step", name);
        let win = |t: &[f64]| {
            t.iter()
                .copied()
                .filter(|&x| x >= 0.99e-6)
                .collect::<Vec<_>>()
        };
        let (o, l) = (win(&ours), win(&lt));
        assert_eq!(o.len(), l.len(), "{name}: points from 0.99 us");
        assert_eq!(near(&l, &o), 1.0, "{name}");
    }
}

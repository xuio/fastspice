use super::*;

const TWO_PI: f64 = 2.0 * std::f64::consts::PI;

fn grid(n: usize, tend: f64) -> Vec<f64> {
    (0..n).map(|k| tend * k as f64 / (n - 1) as f64).collect()
}

fn wave(names: &[&str], t: &[f64], f: &[&dyn Fn(f64) -> f64]) -> Wave {
    Wave {
        t: t.to_vec(),
        names: names.iter().map(|s| s.to_string()).collect(),
        cols: f
            .iter()
            .map(|g| t.iter().map(|&s| g(s)).collect())
            .collect(),
        compressed: false,
    }
}

/// Square wave of period `p`, duty `d`, 0 V / 5 V, with finite edges (1 % of the period).
fn square(t: f64, p: f64, d: f64) -> f64 {
    let ph = (t / p).fract();
    let e = 0.01;
    if ph < e {
        5.0 * ph / e
    } else if ph < d {
        5.0
    } else if ph < d + e {
        5.0 * (1.0 - (ph - d) / e)
    } else {
        0.0
    }
}

#[test]
fn mean_and_acrms_are_exact_for_a_sine() {
    let t = grid(100_001, 1e-3);
    let x: Vec<f64> = t.iter().map(|&s| 2.0 + (TWO_PI * 10e3 * s).sin()).collect();
    let f = features(&t, &x, 0.0, 1e-3);
    assert!((f.mean - 2.0).abs() < 1e-6, "{}", f.mean);
    assert!((f.acrms - 0.5f64.sqrt()).abs() < 1e-6, "{}", f.acrms);
    assert!((f.pp() - 2.0).abs() < 1e-6);
    let p = f.period.expect("periodic");
    assert!((p - 1e-4).abs() / 1e-4 < 1e-6, "{p}");
    assert!((f.duty.expect("duty") - 0.5).abs() < 1e-4);
}

#[test]
fn period_and_duty_of_a_square_wave_are_grid_independent() {
    // a coarse and a fine grid give the same period and duty to well below the tolerances
    for n in [20_001, 200_001] {
        let t = grid(n, 1e-3);
        let x: Vec<f64> = t.iter().map(|&s| square(s, 1e-5, 0.3)).collect();
        let f = features(&t, &x, 0.0, 1e-3);
        let p = f.period.expect("periodic");
        assert!((p - 1e-5).abs() / 1e-5 < 1e-4, "n {n}: {p}");
        // the mid-level duty of a trapezoid with 1 % edges = 0.3
        assert!(
            (f.duty.expect("duty") - 0.3).abs() < 2e-3,
            "n {n}: {:?}",
            f.duty
        );
    }
}

#[test]
fn phase_drift_is_not_an_error_but_frequency_is() {
    // two oscillations of the same frequency, one shifted by half a period: pointwise they
    // differ by the full amplitude, every feature agrees
    let t = grid(200_001, 1e-3);
    let r = wave(&["v(osc)"], &t, &[&|s| (TWO_PI * 1e5 * s).sin()]);
    let w = wave(&["v(osc)"], &t, &[&|s| (TWO_PI * 1e5 * s + 3.0).sin()]);
    let d = deck_error(&r, &w, Class::S).expect("ok");
    assert!(d.e < 0.1, "{}", d.json());
    let dc = deck_error(&r, &w, Class::C).expect("ok");
    assert!(dc.e > 10.0, "pointwise judges a C deck: {}", dc.json());
    assert_eq!(dc.worst, Some(Measure::Nrms));
    // 0.5 % frequency error: 5x the period tolerance
    let w2 = wave(&["v(osc)"], &t, &[&|s| (TWO_PI * 1.005e5 * s).sin()]);
    let d2 = deck_error(&r, &w2, Class::S).expect("ok");
    assert_eq!(d2.worst, Some(Measure::Period));
    assert!((d2.e - 5.0).abs() < 0.1, "{}", d2.json());
}

#[test]
fn lost_oscillation_is_a_full_error() {
    let t = grid(50_001, 1e-3);
    let r = wave(&["v(osc)"], &t, &[&|s| (TWO_PI * 1e5 * s).sin()]);
    let w = wave(&["v(osc)"], &t, &[&|_| 0.0]);
    let d = deck_error(&r, &w, Class::X).expect("ok");
    // X: 10x the tolerance, and still far beyond it
    assert!(d.e > 10.0, "{}", d.json());
}

#[test]
fn ripple_and_mean_of_a_regulator_output() {
    // 5 V with a 20 mV triangle ripple; the run's ripple is 10 % larger and its mean 1 mV off
    let t = grid(100_001, 1e-3);
    let tri = |s: f64| {
        let ph = (s / 1e-5).fract();
        let up = if ph < 0.5 { ph } else { 1.0 - ph };
        0.02 * (2.0 * up - 0.5)
    };
    let r = wave(&["v(out)"], &t, &[&|s| 5.0 + tri(s)]);
    let w = wave(&["v(out)"], &t, &[&|s| 5.001 + 1.1 * tri(s)]);
    let d = deck_error(&r, &w, Class::S).expect("ok");
    let get = |m| {
        d.per
            .iter()
            .find(|(k, _)| *k == m)
            .map(|(_, a)| a.max)
            .expect("m")
    };
    // mean: 1 mV / scale; scale = max(span 20 mV, 5 mV, 1 mV) = 20 mV -> 0.05 = 50 tol
    assert!((get(Measure::Mean) - 50.0).abs() < 1.0, "{}", d.json());
    // ripple: 10 % = 10 tol
    assert!((get(Measure::Ripple) - 10.0).abs() < 0.2, "{}", d.json());
}

#[test]
fn step_response_overshoot_and_settling() {
    let t = grid(100_001, 1e-3);
    // second-order step: zeta 0.3 (overshoot ~37 %)
    let step = |z: f64| {
        move |s: f64| {
            let wn = TWO_PI * 1e4;
            let q = (1.0f64 - z * z).sqrt();
            1.0 - (-z * wn * s).exp() / q * (wn * q * s + q.atan2(z)).sin()
        }
    };
    let x: Vec<f64> = t.iter().map(|&s| step(0.3)(s)).collect();
    let (o, s) = step_features(&t, &x, 0.0, 1e-3).expect("step");
    let exact = (-0.3 * std::f64::consts::PI / (1.0f64 - 0.09).sqrt()).exp();
    assert!((o - exact).abs() < 1e-3, "{o} vs {exact}");
    assert!(s > 0.0 && s < 1e-3);
    // a slightly different damping is seen as overshoot / settling error, no periodic measure
    let r = wave(&["v(o)"], &t, &[&step(0.3)]);
    let w = wave(&["v(o)"], &t, &[&step(0.31)]);
    let d = deck_error(&r, &w, Class::C).expect("ok");
    assert!(d.per.iter().any(|(m, _)| *m == Measure::Overshoot));
    assert!(!d.per.iter().any(|(m, _)| *m == Measure::Period));
    assert!(d.e > 1.0, "{}", d.json());
}

#[test]
fn identical_runs_score_zero_and_early_stop_is_infinite() {
    let t = grid(10_001, 1e-3);
    let r = wave(
        &["v(a)", "i(r1)"],
        &t,
        &[&|s| s * 1e3, &|s| 1e-3 * (TWO_PI * 1e4 * s).cos()],
    );
    let d = deck_error(&r, &r, Class::C).expect("ok");
    assert_eq!(d.signals, 2);
    assert!(d.e < 1e-9, "{}", d.json());
    let mut short = r.clone();
    short.t.truncate(5_000);
    for c in &mut short.cols {
        c.truncate(5_000);
    }
    let d = deck_error(&r, &short, Class::C).expect("ok");
    assert!(d.e.is_infinite());
    assert!(d.json().contains("1e999"));
}

/// An AC raw of a one-pole low-pass (`v(out)`) with gain factor `k` and extra phase `ph` (deg).
fn ac_raw(k: f64, ph: f64) -> Vec<u8> {
    use fs_out::{AnalysisKind, C64, Column, raw};
    let f: Vec<f64> = (0..61).map(|i| 10f64.powf(1.0 + 0.1 * i as f64)).collect();
    let h = |fr: f64| {
        let (re, im) = (1.0, fr / 1e4);
        let d = re * re + im * im;
        let (a, b) = (k * re / d, -k * im / d);
        let (s, c) = ph.to_radians().sin_cos();
        C64 {
            re: a * c - b * s,
            im: a * s + b * c,
        }
    };
    let cols = vec![
        Column::Complex(f.iter().map(|&x| C64 { re: x, im: 0.0 }).collect()),
        Column::Complex(f.iter().map(|&x| h(x)).collect()),
    ];
    let vars = vec![
        ("frequency".to_string(), "frequency".to_string()),
        ("V(out)".to_string(), "voltage".to_string()),
    ];
    let hd = raw::RawHeader::for_kind(AnalysisKind::Ac, "t", "d", vars);
    let mut out = Vec::new();
    raw::write_raw(&mut out, &hd, &cols).expect("write");
    out
}

#[test]
fn ac_gain_and_phase_errors() {
    let r = ac_raw(1.0, 0.0);
    let d = sweep_error(&r, &r).expect("ok");
    assert_eq!(d.signals, 1);
    assert!(d.e < 1e-6, "{}", d.json());
    // +0.5 dB everywhere: 5x the gain tolerance; 2 degrees: 2x the phase tolerance
    let w = ac_raw(10f64.powf(0.5 / 20.0), 2.0);
    let d = sweep_error(&r, &w).expect("ok");
    assert_eq!(d.worst, Some(Measure::Gain));
    assert!((d.e - 5.0).abs() < 0.05, "{}", d.json());
    let ph = d
        .per
        .iter()
        .find(|(m, _)| *m == Measure::Phase)
        .expect("phase")
        .1;
    assert!((ph.max - 2.0).abs() < 1e-3, "{ph:?}");
    // a transient-only raw is not a sweep
    assert!(sweep_error(&r, &[]).is_err());
    // a selection without the signal compares nothing
    let none = vec!["v(nothere)".to_string()];
    assert_eq!(sweep_error_sel(&r, &w, Some(&none)).expect("ok").signals, 0);
}

#[test]
fn signals_are_matched_by_name_not_position() {
    let t = grid(10_001, 1e-3);
    let r = wave(
        &["v(a)", "v(b)"],
        &t,
        &[&|s| s * 1e3, &|s| (TWO_PI * 1e4 * s).sin()],
    );
    let w = wave(
        &["v(b)", "v(a)"],
        &t,
        &[&|s| (TWO_PI * 1e4 * s).sin(), &|s| s * 1e3],
    );
    let d = deck_error(&r, &w, Class::C).expect("ok");
    assert_eq!(d.signals, 2);
    assert!(d.e < 1e-9, "{}", d.json());
    // a signal only one side has is not compared
    let w1 = wave(&["v(c)", "v(a)"], &t, &[&|s| s, &|s| s * 1e3]);
    assert_eq!(deck_error(&r, &w1, Class::C).expect("ok").signals, 1);
}

fn has(d: &DeckErr, m: Measure) -> Option<f64> {
    d.per.iter().find(|(k, _)| *k == m).map(|(_, a)| a.max)
}

#[test]
fn irregular_edges_have_no_period() {
    // data-dependent edges (high on units 0, 2, 3 of every 6: cycles of 2 and 4 units): no
    // single period, so no period / duty measure, although the run's edges differ
    let t = grid(200_001, 1e-3);
    let edges = |s: f64, shift: f64| {
        let u = ((s / 1e-5) + shift).floor() as i64;
        if [0, 2, 3].contains(&u.rem_euclid(6)) {
            5.0
        } else {
            0.0
        }
    };
    let r = wave(&["v(d)"], &t, &[&|s| edges(s, 0.0)]);
    let w = wave(&["v(d)"], &t, &[&|s| edges(s, 0.5)]);
    let fr = features(&r.t, &r.cols[0], 5e-4, 1e-3);
    assert!(fr.spread > PERIOD_SPREAD_MAX, "{fr:?}");
    let d = deck_error(&r, &w, Class::S).expect("ok");
    assert_eq!(has(&d, Measure::Period), None, "{}", d.json());
    assert_eq!(has(&d, Measure::Duty), None, "{}", d.json());
}

#[test]
fn small_ripple_on_a_level_has_no_period() {
    // start-up 0 -> 5 V, then 1 % ripple: the ripple's period is not judged (ripple / AC RMS
    // are); the same at 20 % is an oscillation and is judged
    let t = grid(100_001, 1e-3);
    let sig = |a: f64| move |s: f64| 5.0 * (1.0 - (-s / 5e-5).exp()) + a * (TWO_PI * 1e5 * s).sin();
    for (a, judged) in [(0.025, false), (0.5, true)] {
        let f = sig(a);
        let r = wave(&["v(out)"], &t, &[&f]);
        let w = wave(&["v(out)"], &t, &[&|s| f(s) + 1e-4]);
        let d = deck_error(&r, &w, Class::S).expect("ok");
        assert_eq!(
            has(&d, Measure::Period).is_some(),
            judged,
            "{a}: {}",
            d.json()
        );
    }
}

#[test]
fn an_irregular_run_against_a_regular_reference_is_a_period_error() {
    // reference: clean square wave; run: every third pulse skipped (pulse skipping): the mean
    // period is 1.5x, an error of 0.5; a run at a quarter of the frequency is capped at 1
    let t = grid(200_001, 1e-3);
    let p = 1e-5;
    let r = wave(&["v(sw)"], &t, &[&|s| square(s, p, 0.5)]);
    let skip = |s: f64| {
        if ((s / p).floor() as i64).rem_euclid(3) == 2 {
            0.0
        } else {
            square(s, p, 0.5)
        }
    };
    let w = wave(&["v(sw)"], &t, &[&skip]);
    let tol = Measure::Period.tol();
    let d = deck_error(&r, &w, Class::S).expect("ok");
    let e = has(&d, Measure::Period).expect("judged");
    assert!((e * tol - 0.5).abs() < 0.02, "{}", d.json());
    let w4 = wave(&["v(sw)"], &t, &[&|s| square(s, 4.0 * p, 0.5)]);
    let d4 = deck_error(&r, &w4, Class::S).expect("ok");
    assert_eq!(has(&d4, Measure::Period), Some(1.0 / tol), "{}", d4.json());
}

/// A raw of `kind` with the given (name, column) pairs (an AC raw's first pair is the axis).
fn sweep_raw(kind: fs_out::AnalysisKind, cols: Vec<(&str, fs_out::Column)>) -> Vec<u8> {
    use fs_out::raw;
    let vars = cols
        .iter()
        .map(|(n, _)| {
            let ty = if n.starts_with('I') {
                "device_current"
            } else if *n == "frequency" {
                "frequency"
            } else {
                "voltage"
            };
            (n.to_string(), ty.to_string())
        })
        .collect();
    let hd = raw::RawHeader::for_kind(kind, "t", "d", vars);
    let cols: Vec<fs_out::Column> = cols.into_iter().map(|c| c.1).collect();
    let mut out = Vec::new();
    raw::write_raw(&mut out, &hd, &cols).expect("write");
    out
}

/// An AC raw: `I(b2)` at magnitude `i` (a zero current's rounding residue when tiny), `V(out)`
/// a flat 1 V, over 11 points.
fn ac_residue_raw(i: f64) -> Vec<u8> {
    use fs_out::{AnalysisKind, C64, Column};
    let c = |re: f64| C64 { re, im: 0.0 };
    sweep_raw(
        AnalysisKind::Ac,
        vec![
            (
                "frequency",
                Column::Complex((0..11).map(|k| c(1e3 * (k + 1) as f64)).collect()),
            ),
            ("V(out)", Column::Complex(vec![c(1.0); 11])),
            ("I(b2)", Column::Complex(vec![c(i); 11])),
        ],
    )
}

#[test]
fn default_opts_keep_the_strict_rules() {
    let (r, w) = (ac_residue_raw(-6.4e-20), ac_residue_raw(-1.17e-19));
    let a = sweep_error_common(&r, &w).expect("ok");
    let b = sweep_error_common_opts(&r, &w, &SweepOpts::default()).expect("ok");
    assert_eq!((a.0, a.1, a.2), (b.0.clone(), b.1, b.2));
    assert_eq!(b.3, SweepNote::default());
    // the strict rule judges the residue ratio: 5.2 dB, a FAIL
    assert!(b.0.e > 1.0, "{}", b.0.json());
}

#[test]
fn ac_floor_skips_two_residues_but_not_a_real_difference() {
    let opts = SweepOpts {
        ac_floor: true,
        ..SweepOpts::default()
    };
    let r = ac_residue_raw(-6.4e-20);
    let (d, _, _, n) = sweep_error_common_opts(&r, &ac_residue_raw(-1.17e-19), &opts).expect("ok");
    assert_eq!(n.ac_floored, 11);
    assert!(d.e < 1e-9, "{}", d.json());
    // the run's current is above the floor (1 pA) while LTspice's is a residue: compared, FAIL
    let (d, _, _, n) = sweep_error_common_opts(&r, &ac_residue_raw(1e-9), &opts).expect("ok");
    assert_eq!(n.ac_floored, 0);
    assert!(d.e > 1.0, "{}", d.json());
    // a 1 nA current with a 1 dB error is above the floor: still judged
    let (d, _, _, n) = sweep_error_common_opts(
        &ac_residue_raw(1e-9),
        &ac_residue_raw(1e-9 * 10f64.powf(1.0 / 20.0)),
        &opts,
    )
    .expect("ok");
    assert_eq!(n.ac_floored, 0);
    assert!((d.e - 10.0).abs() < 0.01, "{}", d.json());
}

/// An OP raw: `V(a)` = `a`, `V(s)` = `s`.
fn op_raw(a: f64, s: f64) -> Vec<u8> {
    use fs_out::{AnalysisKind, Column};
    sweep_raw(
        AnalysisKind::Op,
        vec![
            ("V(a)", Column::Real(vec![a])),
            ("V(s)", Column::Real(vec![s])),
        ],
    )
}

#[test]
fn nonfinite_lt_points_are_skipped_and_counted_only_on_request() {
    let (r, w) = (op_raw(1.0, f64::NAN), op_raw(1.0, 1.0));
    // strict: LTspice's NaN is an infinite error
    let (d, _, _, n) = sweep_error_common_opts(&r, &w, &SweepOpts::default()).expect("ok");
    assert!(d.e.is_infinite(), "{}", d.json());
    assert_eq!(n.lt_nonfinite, 0);
    let opts = SweepOpts {
        skip_nonfinite_lt: true,
        ..SweepOpts::default()
    };
    let (d, _, _, n) = sweep_error_common_opts(&r, &w, &opts).expect("ok");
    assert_eq!(n.lt_nonfinite, 1);
    assert!(d.e < 1e-9, "{}", d.json());
    // a non-finite run value against a finite LTspice value stays an error
    let (d, _, _, n) =
        sweep_error_common_opts(&op_raw(1.0, 1.0), &op_raw(1.0, f64::NAN), &opts).expect("ok");
    assert_eq!(n.lt_nonfinite, 0);
    assert!(d.e.is_nan() || d.e > 1.0, "{}", d.json());
}

#[test]
fn exclude_and_only_select_signals() {
    let (r, w) = (op_raw(1.0, 1.0), op_raw(1.0, 2.0));
    let ex = SweepOpts {
        exclude: vec!["v(s)".into()],
        ..SweepOpts::default()
    };
    let (d, ..) = sweep_error_common_opts(&r, &w, &ex).expect("ok");
    assert_eq!(d.signals, 1);
    assert!(d.e < 1e-9, "{}", d.json());
    let only = SweepOpts {
        only: Some(vec!["v(s)".into()]),
        ..SweepOpts::default()
    };
    let (d, ..) = sweep_error_common_opts(&r, &w, &only).expect("ok");
    assert_eq!(d.signals, 1);
    assert!(d.e > 1.0, "{}", d.json());
}

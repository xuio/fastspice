//! Synthetic reference vectors with closed-form answers (no LTspice equivalent exists for
//! settle detection; see "Verification rules" in lib.rs).

use crate::cycles::{Cycles, PeriodOptions, PeriodSource, metrics, rising_crossings};
use crate::input::{Run, RunSet, Signal};
use crate::settle::{SettleOptions, analyze};

const PI2: f64 = 2.0 * std::f64::consts::PI;

#[allow(clippy::disallowed_methods)] // test vectors only: std sin/exp are fine here
fn sin(x: f64) -> f64 {
    x.sin()
}
#[allow(clippy::disallowed_methods)]
fn exp(x: f64) -> f64 {
    x.exp()
}

/// A slightly irregular time grid (as a variable-step simulator writes), n points over [0, t1].
fn grid(t1: f64, n: usize) -> Vec<f64> {
    let mut x: Vec<f64> = (0..n)
        .map(|i| {
            let u = i as f64 / (n - 1) as f64;
            // a deterministic jitter of up to 30 % of a step, keeping the ends
            let j = if i == 0 || i == n - 1 {
                0.0
            } else {
                0.3 * sin(i as f64 * 1.7) / (n - 1) as f64
            };
            (u + j) * t1
        })
        .collect();
    x[n - 1] = t1;
    x
}

fn run(x: Vec<f64>, sigs: Vec<(&str, Vec<f64>)>) -> RunSet {
    RunSet {
        source: "synthetic".into(),
        runs: vec![Run {
            step: 1,
            label: None,
            x,
            signals: sigs
                .into_iter()
                .map(|(n, y)| Signal {
                    name: n.into(),
                    unit: "V".into(),
                    y,
                })
                .collect(),
        }],
    }
}

#[test]
fn metrics_are_exact_for_piecewise_linear() {
    // a triangle 0 -> 1 -> 0 over [0, 2]: mean 1/2, rms 1/sqrt(3), max 1, min 0
    let x = [0.0, 1.0, 2.0];
    let y = [0.0, 1.0, 0.0];
    let m = metrics(&x, &y, 0.0, 2.0);
    assert!((m.mean - 0.5).abs() < 1e-15);
    assert!((m.rms - (1.0f64 / 3.0).sqrt()).abs() < 1e-15);
    assert_eq!((m.max, m.min), (1.0, 0.0));
    // a sub-window with interpolated ends [0.5, 1.5]: values 0.5 -> 1 -> 0.5, mean 0.75
    let m = metrics(&x, &y, 0.5, 1.5);
    assert!((m.mean - 0.75).abs() < 1e-15);
    assert_eq!((m.max, m.min), (1.0, 0.5));
}

#[test]
fn crossings_period_of_a_sine_on_an_irregular_grid() {
    let f = 66e3;
    let x = grid(40.0 / f, 40 * 200);
    let y: Vec<f64> = x.iter().map(|&t| 2.0 + 3.0 * sin(PI2 * f * t)).collect();
    let c = Cycles::estimate(
        &x,
        &y,
        &PeriodOptions {
            source: PeriodSource::Crossings {
                level: None,
                hyst: None,
            },
            from: None,
            to: None,
        },
    )
    .unwrap();
    // 200 points per period: linear interpolation of the crossing is good to ~1e-5 T
    assert!(((c.period * f) - 1.0).abs() < 1e-4, "period {}", c.period);
    assert!(c.spread < 1e-3 && !c.irregular());
    assert!((c.level.unwrap() - 2.0).abs() < 1e-3);
    // rising crossings at k / f, k = 1..=39 (t = 0 is not armed, t = 40 / f is the record end
    // where y sits on the level): 38 whole cycles
    assert_eq!(c.len(), 38);
    // a constant amplitude sine is settled from the first whole cycle
    let rep = analyze(
        &run(x, vec![("V(a)", y)]),
        &SettleOptions {
            signals: vec!["v(a)".into()],
            ..Default::default()
        },
    );
    let s = &rep.runs[0].signals[0];
    assert!(s.settled, "{:?}", rep.notices());
    assert_eq!(s.settle_time, Some(c.bounds[0]));
    assert_eq!(s.window.unwrap().n_cycles, 38);
    assert!(
        rep.notices()
            .iter()
            .any(|n| n.contains("settled from the first whole cycle"))
    );
}

/// Exponential approach y = D (1 - exp(-t / tau)) with the fundamental given: every metric is
/// monotone, the cycle minimum (the value at the cycle start) deviates most from the final
/// cycle's, so the settle cycle is the first k with D (e^(-t_k/tau) - e^(-t_L/tau)) <= tol * s,
/// s = y(t_end). Closed form, checked to the cycle.
#[test]
fn exponential_settle_time_matches_closed_form() {
    let (f, tau, d, tol) = (10e3, 1e-3, 5.0, 1e-3);
    let t_end = 12e-3;
    let x = grid(t_end, 120_000);
    let y: Vec<f64> = x.iter().map(|&t| d * (1.0 - exp(-t / tau))).collect();
    let rep = analyze(
        &run(x, vec![("V(out)", y)]),
        &SettleOptions {
            signals: vec!["V(out)".into()],
            period: PeriodSource::Freq(f),
            tol,
            ..Default::default()
        },
    );
    let r = &rep.runs[0];
    let c = r.cycles.as_ref().unwrap();
    let n = c.len();
    assert_eq!(n, 120);
    let s = d * (1.0 - exp(-t_end / tau));
    let t_l = c.bounds[n - 1];
    let pred = (0..n)
        .find(|&k| d * (exp(-c.bounds[k] / tau) - exp(-t_l / tau)) <= tol * s)
        .unwrap();
    // the prediction sits away from a tie (the test would be fragile otherwise)
    let margin = (d * (exp(-c.bounds[pred] / tau) - exp(-t_l / tau)) - tol * s).abs() / (tol * s);
    assert!(margin > 1e-3, "near-tie {margin}");
    let sig = &r.signals[0];
    assert!(sig.settled, "{:?}", rep.notices());
    assert_eq!(sig.settle_time, Some(c.bounds[pred]));
    // and about tau * ln(D / (tol * s)) = 6.9 ms
    assert!((sig.settle_time.unwrap() - 6.9e-3).abs() < 0.2e-3);
}

/// A slow part (300 cycles) below the tolerance per cycle and over the record, but not to its end:
/// settled by the criterion, with a notice; without the slow part no notice.
#[test]
fn a_slow_part_of_a_settled_signal_is_a_notice() {
    for (b, want) in [(0.0, false), (5e-3, true)] {
        let x = grid(60.0, 3000);
        let y = (x.iter())
            .map(|&t| 1.0 + 0.1 * sin(PI2 * t) + b * exp(-t / 300.0))
            .collect();
        let set = run(x, vec![("V(a)", y)]);
        let o = SettleOptions {
            signals: vec!["V(a)".into()],
            period: PeriodSource::Freq(1.0),
            ..Default::default()
        };
        let rep = analyze(&set, &o);
        assert!(rep.runs[0].signals[0].settled, "{:?}", rep.notices());
        let has = (rep.notices().iter()).any(|n| n.contains("still drifts"));
        assert_eq!(has, want, "{:?}", rep.notices());
    }
}

/// A slow drift whose single cycle-to-cycle steps (0.04 %) all pass tol = 0.1 % but which
/// keeps drifting: the band rule must call it not settled.
#[test]
fn slow_drift_is_not_settled() {
    let f = 1e3;
    let x = grid(50.0 / f, 50 * 100);
    let y: Vec<f64> = x.iter().map(|&t| sin(PI2 * f * t) + 4e-4 * f * t).collect();
    let rep = analyze(
        &run(x, vec![("V(a)", y)]),
        &SettleOptions {
            signals: vec!["V(a)".into()],
            period: PeriodSource::Freq(f),
            ..Default::default()
        },
    );
    let s = &rep.runs[0].signals[0];
    assert!(!s.settled && s.settle_time.is_none() && s.window.is_none());
    assert!(s.settled_cycles < 5, "{}", s.settled_cycles);
    assert!(s.worst.is_some());
    assert!(!rep.all_settled());
    let j = rep.json();
    assert!(j.contains("\"settled\":false"), "{j}");
    assert!(
        rep.notices()
            .iter()
            .any(|n| n.starts_with("not settled: V(a)"))
    );
    assert!(rep.meas_lines().contains("NOT SETTLED"));
}

#[test]
fn too_few_cycles_and_no_crossings_are_loud() {
    // 3.5 periods of a sine: crossings at 1, 2, 3 ms, 2 whole cycles, fewer than --cycles 5
    let f = 1e3;
    let x = grid(3.5 / f, 700);
    let y: Vec<f64> = x.iter().map(|&t| sin(PI2 * f * t)).collect();
    let rep = analyze(
        &run(x.clone(), vec![("V(a)", y)]),
        &SettleOptions {
            signals: vec!["V(a)".into()],
            ..Default::default()
        },
    );
    assert!(!rep.all_settled());
    assert!(
        rep.notices()
            .iter()
            .any(|n| n.contains("only 2 whole cycle(s)")),
        "{:?}",
        rep.notices()
    );
    // a monotone ramp has no crossing: the run fails, with no settle time
    let ramp = x.clone();
    let rep = analyze(
        &run(x, vec![("V(r)", ramp)]),
        &SettleOptions {
            signals: vec!["V(r)".into()],
            ..Default::default()
        },
    );
    let r = &rep.runs[0];
    assert!(r.error.as_ref().unwrap().contains("no period"));
    assert!(!r.settled() && r.settle_time().is_none());
    assert!(rep.json().contains("\"status\":\"failed\""));
    assert_eq!(rep.notices().len(), 1, "{:?}", rep.notices());
}

#[test]
fn non_finite_and_missing_signals_fail_without_a_verdict() {
    let f = 1e3;
    let x = grid(10.0 / f, 1000);
    let mut y: Vec<f64> = x.iter().map(|&t| sin(PI2 * f * t)).collect();
    let good = y.clone();
    y[500] = f64::NAN;
    let rep = analyze(
        &run(x, vec![("V(a)", good), ("V(b)", y)]),
        &SettleOptions {
            signals: vec!["V(a)".into(), "V(b)".into(), "V(c)".into()],
            ..Default::default()
        },
    );
    let r = &rep.runs[0];
    assert!(r.signals[0].settled);
    assert!(r.signals[1].error.as_ref().unwrap().contains("not finite"));
    assert!(
        r.signals[2]
            .error
            .as_ref()
            .unwrap()
            .contains("not in the run")
    );
    assert!(!r.settled() && r.settle_time().is_none());
    // NaN scale is written null, never a number
    assert!(rep.json().contains("\"scale\":null"));
}

#[test]
fn ringing_through_the_level_is_irregular() {
    // a 10 kHz square-ish wave with a decaying 300 kHz ring after each rising edge, crossing
    // the mid level a second time: the intervals alternate, spread >> 5 %
    let f = 10e3;
    let x = grid(30.0 / f, 30 * 400);
    let y: Vec<f64> = x
        .iter()
        .map(|&t| {
            let ph = (t * f).fract();
            let base = if ph < 0.5 { 1.0 } else { 0.0 };
            let ring = if ph < 0.5 {
                0.9 * exp(-ph * 20.0) * sin(PI2 * 30.0 * ph)
            } else {
                0.0
            };
            base - ring
        })
        .collect();
    let c = Cycles::estimate(
        &x,
        &y,
        &PeriodOptions {
            source: PeriodSource::Crossings {
                level: None,
                hyst: Some(0.0),
            },
            from: None,
            to: None,
        },
    )
    .unwrap();
    assert!(c.irregular(), "spread {}", c.spread);
    // with enough hysteresis the ring no longer re-arms the trigger
    let c = Cycles::estimate(
        &x,
        &y,
        &PeriodOptions {
            source: PeriodSource::Crossings {
                level: Some(0.5),
                hyst: Some(0.45),
            },
            from: None,
            to: None,
        },
    )
    .unwrap();
    assert!(!c.irregular(), "spread {}", c.spread);
    assert!((c.period * f - 1.0).abs() < 1e-3);
    // settle on the irregular cycles: a failed run (no verdict, no period line), never a
    // settle time judged on cycles that are not one period long
    let rep = analyze(
        &run(x.clone(), vec![("V(d)", y.clone())]),
        &SettleOptions {
            signals: vec!["V(d)".into()],
            period: PeriodSource::Crossings {
                level: None,
                hyst: Some(0.0),
            },
            ..Default::default()
        },
    );
    let r = &rep.runs[0];
    assert!(r.error.as_deref().unwrap().starts_with("irregular period"));
    assert!(!r.settled() && r.settle_time().is_none() && !rep.all_settled());
    assert!(r.cycles.as_ref().unwrap().irregular());
    assert!(
        rep.notices()
            .iter()
            .any(|n| n.starts_with("not settled: irregular period"))
    );
    let text = rep.meas_lines();
    assert!(!text.contains("period="), "{text}");
    assert!(rep.json().contains("\"irregular\":true"));
    // the same signal with the fundamental given is judged: a verdict per cycle, no failure
    // (whether it meets tol depends on how the jittered grid samples the edges and the ring)
    let rep = analyze(
        &run(x, vec![("V(d)", y)]),
        &SettleOptions {
            signals: vec!["V(d)".into()],
            period: PeriodSource::Freq(f),
            ..Default::default()
        },
    );
    let r = &rep.runs[0];
    assert!(
        r.error.is_none() && r.signals[0].error.is_none(),
        "{:?}",
        rep.notices()
    );
    assert!(!r.cycles.as_ref().unwrap().irregular() && r.signals[0].last.is_some());
}

#[test]
fn whole_cycle_window_api() {
    let c = Cycles::from_freq(0.0, 10.0, 1.0).unwrap();
    assert_eq!(c.len(), 10);
    let w = c.window(None, None, None).unwrap();
    assert_eq!((w.t0, w.t1, w.n_cycles), (0.0, 10.0, 10));
    // the latest whole cycles inside [2.5, 9.2]: boundaries 3..9 -> 6 cycles
    let w = c.window(Some(2.5), Some(9.2), None).unwrap();
    assert_eq!((w.t0, w.t1, w.n_cycles), (3.0, 9.0, 6));
    let w = c.window(Some(2.5), None, Some(4)).unwrap();
    assert_eq!((w.t0, w.t1, w.n_cycles), (6.0, 10.0, 4));
    assert!(w.starts_before(7.0) && !w.starts_before(6.0));
    assert!(c.window(Some(4.1), Some(4.9), None).is_none());
    // a window shorter than one period, an inverted window, a bad frequency
    assert!(Cycles::from_freq(0.0, 0.5, 1.0).is_err());
    assert!(Cycles::from_freq(0.0, 1.0, 0.0).is_err());
    let x = [0.0, 1.0];
    let o = PeriodOptions {
        source: PeriodSource::Freq(1.0),
        from: Some(0.8),
        to: Some(0.2),
    };
    assert!(Cycles::estimate(&x, &[], &o).is_err());
    // non-monotone time is rejected
    let o = PeriodOptions {
        source: PeriodSource::Freq(1.0),
        from: None,
        to: None,
    };
    assert!(Cycles::estimate(&[0.0, 2.0, 1.0], &[], &o).is_err());
}

#[test]
fn crossing_trigger_needs_rearming() {
    // noise around the level after a crossing must not retrigger without going below level-hyst
    let x = [0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0];
    let y = [-1.0, 1.0, 0.4, 0.6, 0.45, -1.0, 1.0, -1.0];
    let c = rising_crossings(&x, &y, 0.0, 7.0, 0.5, 0.2);
    assert_eq!(c, vec![0.75, 5.75]);
}

#[test]
fn options_are_validated() {
    let ok = SettleOptions {
        signals: vec!["V(a)".into()],
        ..Default::default()
    };
    assert!(ok.validate().is_ok());
    for bad in [
        SettleOptions {
            signals: vec![],
            ..ok.clone()
        },
        SettleOptions {
            tol: 0.0,
            ..ok.clone()
        },
        SettleOptions {
            tol: f64::NAN,
            ..ok.clone()
        },
        SettleOptions {
            min_cycles: 1,
            ..ok.clone()
        },
        SettleOptions {
            window_cycles: Some(0),
            ..ok.clone()
        },
        SettleOptions {
            from: Some(2.0),
            to: Some(1.0),
            ..ok.clone()
        },
    ] {
        assert!(bad.validate().is_err(), "{bad:?}");
    }
}

#[test]
fn json_is_valid_and_stable() {
    let f = 1e3;
    let x = grid(20.0 / f, 2000);
    let y: Vec<f64> = x.iter().map(|&t| sin(PI2 * f * t)).collect();
    let rep = analyze(
        &run(x, vec![("V(a)", y)]),
        &SettleOptions {
            signals: vec!["V(a)".into()],
            ..Default::default()
        },
    );
    let j = rep.json();
    let v: serde_json::Value = serde_json::from_str(&j).unwrap();
    assert_eq!(v["format"], "fastspice-analysis-1");
    assert_eq!(v["kind"], "settle");
    assert_eq!(v["runs"][0]["signals"][0]["settled"], true);
    assert_eq!(v["summary"]["all_settled"], true);
    assert!(v["runs"][0]["cycles"]["period"].as_f64().unwrap() > 0.0);
    // deterministic: the same input gives the same bytes
    assert_eq!(j, rep.json());
}

/// A clock of period `a` up to `change`, then `b`, as crossing times. The last half of the
/// window by time decides whether it is regular, and no window reaches over the change.
#[test]
fn a_clock_that_changes_is_judged_by_time() {
    use crate::cycles::{Cycles, IRREGULAR_SPREAD};
    let run = |rises: &[f64], end: f64| {
        // -1 halfway between two rises, a straight line through 0 at each
        let (mut x, mut y) = (vec![0.0], vec![-1.0]);
        for (i, t) in rises.iter().enumerate() {
            let next = rises.get(i + 1).copied().unwrap_or(end + (end - t));
            let d = 0.2 * fs_spec::fmin(next - t, if i > 0 { t - rises[i - 1] } else { *t });
            x.extend([t - d, t + d]);
            y.extend([-1.0, 1.0]);
        }
        while *x.last().unwrap() > end {
            x.pop();
            y.pop();
        }
        if *x.last().unwrap() < end {
            x.push(end);
            y.push(-1.0);
        }
        Cycles::from_crossings(&x, &y, 0.0, end, Some(0.0), None).unwrap()
    };
    // the finding: 10 ms up to 71 ms, then 1 ms up to 81 ms, in a run of 82 ms
    let mut t: Vec<f64> = (0..8).map(|i| 1e-3 + 10e-3 * i as f64).collect();
    t.extend((1..=10).map(|i| 71e-3 + 1e-3 * i as f64));
    let c = run(&t, 82e-3);
    assert!(
        c.irregular() && (c.spread - 9.0).abs() < 1e-6,
        "{}",
        c.spread
    );
    let u = |k: usize, i: usize| crate::draw::uniform("clocks", &[&k, &i]);
    let (mut good, mut bad) = (0, 0);
    for k in 0..60 {
        let a = 1.0 + 9.0 * u(k, 0);
        let b = a * if k % 2 == 0 {
            0.15 + 0.7 * u(k, 1)
        } else {
            1.2 + 3.0 * u(k, 1)
        };
        let (change, end) = (100.0 * (0.1 + 0.8 * u(k, 2)), 100.0);
        let mut t = vec![0.7 * a];
        while t[t.len() - 1] < change {
            t.push(t[t.len() - 1] + a);
        }
        let at = t[t.len() - 1];
        while t[t.len() - 1] + b < end - 0.3 * b {
            t.push(t[t.len() - 1] + b);
        }
        let c = run(&t, end);
        let mixed = at > 50.0 && t[t.len() - 1] > at;
        assert_eq!(c.irregular(), mixed, "{k}: {a} {b} {at} {}", c.spread);
        if mixed {
            bad += 1;
            continue;
        }
        good += 1;
        let w = c.window(None, None, None).unwrap();
        let mean = (w.t1 - w.t0) / w.n_cycles as f64;
        assert!(
            (mean - c.period).abs() < IRREGULAR_SPREAD * c.period,
            "{k}: {mean} {}",
            c.period
        );
        if t[t.len() - 1] > at {
            assert!(
                (w.t0 - at).abs() < 1e-9 && (c.period - b).abs() < 1e-9,
                "{k}: {w:?}"
            );
        }
    }
    assert!(good > 15 && bad > 15, "{good} {bad}");
}

//! Reference vectors of the `stats` analysis: hand-computable sets with exact expected values
//! (dyadic results compared bit for bit; the others to 4 ulp, stated per check).

use super::*;
use crate::input::{Run, RunSet, Signal};

fn runs(n: usize) -> Vec<StatsRun> {
    (1..=n).map(|step| StatsRun { step, label: None }).collect()
}

fn q(name: &str, v: Vec<Value>) -> Quantity {
    Quantity {
        name: name.into(),
        unit: "V".into(),
        origin: Origin::Meas,
        values: v,
        zero_suspect: vec![],
    }
}

fn nums(v: &[f64]) -> Vec<Value> {
    v.iter().map(|&x| Value::Num(x)).collect()
}

fn input(qs: Vec<Quantity>) -> StatsInput {
    let n = qs[0].values.len();
    StatsInput {
        source: "t.log".into(),
        runs: runs(n),
        quantities: qs,
    }
}

/// |a - b| <= 4 ulp of b.
fn close(a: f64, b: f64) -> bool {
    (a - b).abs() <= 4.0 * f64::EPSILON * b.abs()
}

/// The classic set {2, 4, 4, 4, 5, 5, 7, 9} in the run order 4 2 9 4 5 4 7 5: mean 5, sum of
/// squared deviations 32, sample sigma sqrt(32 / 7); limits [3, 8]: 6 pass, 1 below (2), 1
/// above (9), yield 0.75; Cpu = 3 / (3 sigma), Cpl = 2 / (3 sigma) = Cpk, Cp = 5 / (6 sigma);
/// worst margin -1 for both 2 (run 2) and 9 (run 3): the first, run 2.
#[test]
fn classic_set_mean_sigma_percentiles_limits() {
    let inp = input(vec![q(
        "v",
        nums(&[4.0, 2.0, 9.0, 4.0, 5.0, 4.0, 7.0, 5.0]),
    )]);
    let o = StatsOptions {
        percentiles: vec![0.0, 5.0, 25.0, 50.0, 75.0, 100.0],
        limits: vec![Limit {
            name: "V".into(),
            lo: Some(3.0),
            hi: Some(8.0),
        }],
        ..StatsOptions::default()
    };
    o.validate().unwrap();
    let r = analyze(&inp, &o).unwrap();
    let s = &r.quantities[0];
    assert_eq!((s.runs, s.valid, s.failed, s.non_finite), (8, 8, 0, 0));
    assert_eq!(s.mean, Some(5.0));
    let sigma = (32.0f64 / 7.0).sqrt();
    assert_eq!(s.sigma, Some(sigma));
    assert_eq!(s.min, Some(At { value: 2.0, run: 1 }));
    assert_eq!(s.max, Some(At { value: 9.0, run: 2 }));
    // R-7 on sorted 2 4 4 4 5 5 7 9: h = 7 p / 100
    let p: Vec<f64> = s.percentiles.iter().map(|x| x.1.unwrap()).collect();
    assert_eq!(p[0], 2.0); // h = 0
    assert!(close(p[1], 2.7), "{}", p[1]); // h = 0.35: 2 + 0.35 * 2
    assert_eq!(p[2], 4.0); // h = 1.75 inside the tie 4 4 4
    assert_eq!(p[3], 4.5); // h = 3.5: (4 + 5) / 2
    assert_eq!(p[4], 5.5); // h = 5.25: 5 + 0.25 * 2
    assert_eq!(p[5], 9.0); // h = 7
    // default bins ceil(sqrt(8)) = 3 over [2, 9]: {2 4 4 4} {5 5} {7 9}
    let h = s.histogram.as_ref().unwrap();
    assert_eq!(h.counts, vec![4, 2, 2]);
    assert_eq!((h.edges[0], h.edges[3]), (2.0, 9.0));
    let l = s.limits.as_ref().unwrap();
    assert_eq!((l.pass, l.fail_lo, l.fail_hi), (6, 1, 1));
    assert_eq!((l.yield_all, l.yield_valid), (0.75, Some(0.75)));
    assert_eq!(l.cpu, Some(3.0 / (3.0 * sigma)));
    assert_eq!(l.cpl, Some(2.0 / (3.0 * sigma)));
    assert_eq!(l.cpk, l.cpl);
    assert_eq!(l.cp, Some(5.0 / (6.0 * sigma)));
    assert_eq!(l.worst, Some((At { value: 2.0, run: 1 }, -1.0)));
    assert!(r.negative() && r.all_valid() && r.all_pass() == Some(false));
    // 7 bins of width 1: each value in the bin of the largest edge <= it, 9 in the closed last
    let o7 = StatsOptions {
        bins: Some(7),
        ..StatsOptions::default()
    };
    let r7 = analyze(&inp, &o7).unwrap();
    let h7 = r7.quantities[0].histogram.as_ref().unwrap();
    assert_eq!(h7.edges, vec![2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0]);
    assert_eq!(h7.counts, vec![1, 0, 3, 2, 0, 1, 1]);
    assert!(!r7.negative(), "no limits, all valid");
}

/// Failed, missing and NaN runs are counted, listed and never used: {1, FAIL, NaN, 3, missing}
/// gives 2 valid runs, mean 2, sigma sqrt(2); with [0, 2.5] one pass of 5 runs (yield 0.2)
/// and of 2 valid (0.5).
#[test]
fn failed_and_nan_runs_are_counted_loudly() {
    let inp = input(vec![q(
        "m",
        vec![
            Value::Num(1.0),
            Value::Failed("FAIL'ed".into()),
            Value::Num(f64::NAN),
            Value::Num(3.0),
            Value::Failed("missing".into()),
        ],
    )]);
    let o = StatsOptions {
        limits: vec![Limit {
            name: "m".into(),
            lo: Some(0.0),
            hi: Some(2.5),
        }],
        ..StatsOptions::default()
    };
    let r = analyze(&inp, &o).unwrap();
    let s = &r.quantities[0];
    assert_eq!((s.runs, s.valid, s.failed, s.non_finite), (5, 2, 2, 1));
    let steps: Vec<usize> = s.failed_runs.iter().map(|f| f.0 + 1).collect();
    assert_eq!(steps, vec![2, 3, 5]);
    assert_eq!(s.failed_runs[1].1, "not finite (NaN)");
    assert_eq!((s.mean, s.sigma), (Some(2.0), Some(2.0f64.sqrt())));
    let l = s.limits.as_ref().unwrap();
    assert_eq!(
        (l.pass, l.fail_hi, l.yield_all, l.yield_valid),
        (1, 1, 0.2, Some(0.5))
    );
    let n = r.notices().join("\n");
    assert!(
        n.contains("m: 3 of 5 runs have no valid value (2 failed, 1 not finite)"),
        "{n}"
    );
    assert!(
        n.contains("run 2: FAIL'ed; run 3: not finite (NaN); run 5: missing"),
        "{n}"
    );
    assert!(
        n.contains("yield counts the 3 run(s) without a valid value as fails"),
        "{n}"
    );
    assert!(r.negative() && !r.all_valid());
    let j: serde_json::Value = serde_json::from_str(&r.json()).unwrap();
    assert_eq!(j["kind"], "stats");
    assert_eq!(j["runs"][2]["values"]["m"], serde_json::Value::Null);
    assert_eq!(j["runs"][2]["status"], "failed");
    assert_eq!(j["runs"][3]["values"]["m"], 3.0);
    assert_eq!(j["quantities"][0]["counts"]["non_finite"], 1);
    assert_eq!(j["quantities"][0]["limits"]["yield"], 0.2);
    assert_eq!(j["quantities"][0]["limits"]["invalid"], 3);
    assert_eq!(j["summary"]["invalid_values"], 3);
    let t = r.meas_lines();
    assert!(t.contains("m: FAILED in run 2: FAIL'ed"), "{t}");
    assert!(t.contains("mean(m)=2e0"), "{t}");
}

/// One valid run: no sigma, no Cpk, one bin. No valid run: no statistics, `null`s and a
/// notice. All equal: sigma 0, no Cp / Cpk (never an infinite Cpk).
#[test]
fn degenerate_sets() {
    let one = analyze(
        &input(vec![q(
            "a",
            vec![Value::Num(7.0), Value::Failed("FAIL'ed".into())],
        )]),
        &StatsOptions {
            limits: vec![Limit {
                name: "a".into(),
                lo: Some(0.0),
                hi: None,
            }],
            ..StatsOptions::default()
        },
    )
    .unwrap();
    let s = &one.quantities[0];
    assert_eq!((s.mean, s.sigma), (Some(7.0), None));
    assert_eq!(s.percentiles[3].1, Some(7.0));
    assert_eq!(s.histogram.as_ref().unwrap().counts, vec![1]);
    assert_eq!(s.limits.as_ref().unwrap().cpk, None);
    assert!(s.notices.iter().any(|n| n.contains("no sigma")));

    let none = analyze(
        &input(vec![q("b", vec![Value::Failed("FAIL'ed".into()); 3])]),
        &StatsOptions::default(),
    )
    .unwrap();
    let s = &none.quantities[0];
    assert_eq!((s.valid, s.mean, s.min), (0, None, None));
    assert!(s.notices.iter().any(|n| n == "no valid run: no statistics"));
    let j: serde_json::Value = serde_json::from_str(&none.json()).unwrap();
    assert_eq!(j["quantities"][0]["mean"], serde_json::Value::Null);
    assert_eq!(
        j["quantities"][0]["percentiles"][0]["value"],
        serde_json::Value::Null
    );

    let flat = analyze(
        &input(vec![q("c", nums(&[3.0, 3.0, 3.0]))]),
        &StatsOptions {
            limits: vec![Limit {
                name: "c".into(),
                lo: Some(1.0),
                hi: Some(4.0),
            }],
            ..StatsOptions::default()
        },
    )
    .unwrap();
    let s = &flat.quantities[0];
    assert_eq!(s.sigma, Some(0.0));
    let l = s.limits.as_ref().unwrap();
    assert_eq!((l.cp, l.cpk, l.yield_all), (None, None, 1.0));
    assert!(s.notices.iter().any(|n| n.contains("sigma is 0")));
    let h = s.histogram.as_ref().unwrap();
    assert_eq!(
        (h.edges.clone(), h.counts.clone()),
        (vec![3.0, 3.0], vec![3])
    );
}

fn labelled(labels: &[&str], qs: Vec<Quantity>) -> StatsInput {
    StatsInput {
        source: "t.log".into(),
        runs: labels
            .iter()
            .enumerate()
            .map(|(i, l)| StatsRun {
                step: i + 1,
                label: Some((*l).into()),
            })
            .collect(),
        quantities: qs,
    }
}

/// Q = r * c on the 2 x 2 grid r = {1, 2} x c = {10, 20} (nested .step order): along r the
/// slopes are c = 10 and 20 (mean 15), along c they are r = 1 and 2 (mean 1.5); the
/// normalised sensitivity of a product is exactly 1. A failed run skips its two pairs.
#[test]
fn sensitivity_by_finite_differences() {
    let labels = ["r=1 c=10", "r=2 c=10", "r=1 c=20", "r=2 c=20"];
    let r = analyze(
        &labelled(&labels, vec![q("q", nums(&[10.0, 20.0, 20.0, 40.0]))]),
        &StatsOptions::default(),
    )
    .unwrap();
    let s = &r.quantities[0].sens;
    assert_eq!(s.len(), 2);
    assert_eq!(s[0].param, "r");
    assert_eq!((s[0].segments, s[0].skipped), (2, 0));
    assert_eq!(
        (s[0].slope_mean, s[0].slope_min, s[0].slope_max),
        (Some(15.0), Some(10.0), Some(20.0))
    );
    assert_eq!(
        (s[0].rel_mean, s[0].rel_min, s[0].rel_max),
        (Some(1.0), Some(1.0), Some(1.0))
    );
    assert_eq!(s[1].param, "c");
    assert_eq!(s[1].slope_mean, Some(1.5));
    assert_eq!(s[1].rel_mean, Some(1.0));
    // run 4 failed: one pair left along each parameter, one skipped
    let r = analyze(
        &labelled(
            &labels,
            vec![q(
                "q",
                vec![
                    Value::Num(10.0),
                    Value::Num(20.0),
                    Value::Num(20.0),
                    Value::Failed("FAIL'ed".into()),
                ],
            )],
        ),
        &StatsOptions::default(),
    )
    .unwrap();
    let s = &r.quantities[0].sens;
    assert_eq!(
        (s[0].segments, s[0].skipped, s[0].slope_mean),
        (1, 1, Some(10.0))
    );
    assert_eq!(
        (s[1].segments, s[1].skipped, s[1].slope_mean),
        (1, 1, Some(1.0))
    );
    // a 3-point line out of order, Q = r^2 at r = 4 1 2: slopes 3 (1..2) and 6 (2..4)
    let r = analyze(
        &labelled(
            &["r=4", "r=1", "r=2"],
            vec![q("q", nums(&[16.0, 1.0, 4.0]))],
        ),
        &StatsOptions::default(),
    )
    .unwrap();
    let s = &r.quantities[0].sens[0];
    assert_eq!(
        (s.segments, s.slope_mean, s.slope_min, s.slope_max),
        (2, Some(4.5), Some(3.0), Some(6.0))
    );
    // unlabelled runs: no sensitivity, said so
    let r = analyze(
        &input(vec![q("q", nums(&[1.0, 2.0]))]),
        &StatsOptions::default(),
    )
    .unwrap();
    assert!(r.quantities[0].sens.is_empty());
    assert!(
        r.notices[0].starts_with("no sensitivity: no .step labels"),
        "{:?}",
        r.notices
    );
}

#[test]
fn step_labels_parse() {
    assert_eq!(
        step_params("R=100 cv=5e-08"),
        Some(vec![("r".into(), 100.0), ("cv".into(), 5e-8)])
    );
    assert_eq!(step_params("run=3"), Some(vec![("run".into(), 3.0)]));
    assert_eq!(step_params("x=1k"), None);
    assert_eq!(step_params(""), None);
    assert_eq!(step_params("a=1 b"), None);
}

#[test]
fn bins_and_percentile_rule() {
    assert_eq!(
        [1, 2, 4, 5, 9, 10, 2500, 2501, 100_000].map(default_bins),
        [1, 2, 2, 3, 3, 4, 50, 50, 50]
    );
    // ties: 1 1 1 3, p50 h = 1.5 between two 1s
    assert_eq!(percentile(&[1.0, 1.0, 1.0, 3.0], 50.0), 1.0);
    assert_eq!(percentile(&[1.0, 1.0, 1.0, 3.0], 100.0), 3.0);
    assert_eq!(percentile(&[1.0, 1.0, 1.0, 3.0], 75.0), 1.5); // h = 2.25: 1 + 0.25 * 2
    assert_eq!(percentile(&[5.0], 37.0), 5.0);
}

/// Trace metrics of the triangle 0 -> 2 -> 0 over [0, 2]: max 2, min 0, pp 2, mean 1, RMS
/// sqrt(4/3), final 0; over [0.5, 1.5]: min 1, mean 1.5. A NaN sample in the window gives NaN
/// (counted as non-finite), a missing trace a failed value.
#[test]
fn trace_metrics() {
    let run = |step, y: Vec<f64>| Run {
        step,
        label: None,
        x: vec![0.0, 1.0, 2.0],
        signals: vec![Signal {
            name: "V(out)".into(),
            unit: "V".into(),
            y,
        }],
    };
    let set = RunSet {
        source: "t.raw".into(),
        runs: vec![
            run(1, vec![0.0, 2.0, 0.0]),
            run(2, vec![0.0, f64::NAN, 0.0]),
        ],
    };
    let vals = |m: usize, f, t| trace_quantity(&set, "v(out)", m, f, t);
    let all: Vec<Value> = (0..6)
        .map(|m| vals(m, None, None).values[0].clone())
        .collect();
    assert_eq!(all, nums(&[2.0, 0.0, 2.0, 1.0, (4.0f64 / 3.0).sqrt(), 0.0]));
    let q = vals(3, Some(0.5), Some(1.5));
    assert_eq!(q.name, "mean(V(out))");
    assert_eq!(q.unit, "V");
    assert_eq!(q.values[0], Value::Num(1.5));
    assert!(matches!(q.values[1], Value::Num(x) if x.is_nan()));
    assert_eq!(vals(1, Some(0.5), Some(1.5)).values[0], Value::Num(1.0));
    assert!(matches!(
        &trace_quantity(&set, "V(x)", 0, None, None).values[0],
        Value::Failed(m) if m == "no trace V(x)"
    ));
    assert!(matches!(
        &vals(0, Some(5.0), None).values[0],
        Value::Failed(m) if m.starts_with("empty window")
    ));
}

#[test]
fn options_and_input_errors() {
    let bad = [
        StatsOptions {
            percentiles: vec![101.0],
            ..StatsOptions::default()
        },
        StatsOptions {
            bins: Some(0),
            ..StatsOptions::default()
        },
        StatsOptions {
            signals: vec!["V(a)".into()],
            ..StatsOptions::default()
        },
        StatsOptions {
            metrics: vec![0],
            ..StatsOptions::default()
        },
        StatsOptions {
            limits: vec![Limit {
                name: "a".into(),
                lo: Some(2.0),
                hi: Some(1.0),
            }],
            ..StatsOptions::default()
        },
        StatsOptions {
            limits: vec![Limit {
                name: "a".into(),
                lo: None,
                hi: None,
            }],
            ..StatsOptions::default()
        },
        StatsOptions {
            complex: "re".into(),
            ..StatsOptions::default()
        },
    ];
    for o in bad {
        assert!(o.validate().is_err(), "{o:?}");
    }
    let inp = input(vec![q("a", nums(&[1.0]))]);
    let o = StatsOptions {
        limits: vec![Limit {
            name: "zz".into(),
            lo: Some(0.0),
            hi: None,
        }],
        ..StatsOptions::default()
    };
    assert!(
        analyze(&inp, &o)
            .unwrap_err()
            .starts_with("--limit zz: no such quantity")
    );
}

/// Exact zeros of a stepped .log table are kept as values but counted and reported.
#[test]
fn zero_suspects_are_reported() {
    let mut qz = q("z", nums(&[0.0, 1.0]));
    qz.zero_suspect = vec![0];
    let r = analyze(&input(vec![qz]), &StatsOptions::default()).unwrap();
    assert_eq!(r.quantities[0].zero_suspect, 1);
    assert_eq!(r.quantities[0].valid, 2);
    let n = r.notices();
    assert!(
        n.iter()
            .any(|n| n.starts_with("z: run(s) 1 are exactly 0 in a stepped .log table")),
        "{n:?}"
    );
}

/// Equal results have sigma 0 and that value as their mean, bit for bit, and no index:
/// 0.1 three times has the sum 0.30000000000000004. So has a spread of a few last bits.
#[test]
fn equal_results_have_no_capability_index() {
    let u = |k: usize, i: usize| crate::draw::uniform("equal", &[&k, &i]);
    for k in 0..60usize {
        let v = match k {
            0 => 0.1,
            _ => (2.0 * u(k, 0) - 1.0) * fs_libm::pow(10.0, 20.0 * u(k, 1) - 10.0),
        };
        let n = if k == 0 {
            3
        } else {
            2 + (400.0 * u(k, 2)) as usize
        };
        let mut x = vec![v; n];
        let bits = k % 3 == 2;
        if bits {
            x[n / 2] = f64::from_bits(v.to_bits() + 2);
        }
        let o = StatsOptions {
            limits: vec![Limit {
                name: "v".into(),
                lo: Some(v - v.abs()),
                hi: Some(v),
            }],
            ..Default::default()
        };
        let r = analyze(&input(vec![q("v", nums(&x))]), &o).unwrap();
        let s = &r.quantities[0];
        if !bits {
            assert_eq!((s.mean, s.sigma), (Some(v), Some(0.0)), "{k}");
        }
        let l = s.limits.as_ref().unwrap();
        assert_eq!((l.cp, l.cpk, l.cpu, l.cpl), (None, None, None, None), "{k}");
        assert!(
            s.notices.iter().any(|n| n.contains("no Cp")),
            "{k}: {:?}",
            s.notices
        );
    }
}

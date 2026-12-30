use super::*;

const EPS: f64 = 1e-12;

fn rectangular(per_minute: f64, d: f64) -> Sequence {
    let time = 60.0 / per_minute;
    Sequence {
        states: vec![
            State::steady("high", 1.0 + 0.5 * d),
            State::steady("low", 1.0 - 0.5 * d),
        ],
        steps: vec![(0, time), (1, time)],
        repeat: true,
    }
}

/// Pst of the test table by another method (continuous-time
/// filters on the exact spectral lines, no time steps), same order as the table.
const REFERENCE: [[f64; 7]; 2] = [
    [
        0.99982, 0.99978, 1.00020, 0.99966, 0.99938, 0.99879, 0.99964,
    ],
    [
        0.99934, 0.99975, 0.99976, 0.99513, 0.99982, 1.00046, 0.99935,
    ],
];

#[test]
fn meets_the_test_table_and_the_direct_computation() {
    // the lamp at the other mains frequency: only the low-pass is another one
    let [a, b] = s415::LAMPS;
    let at = |l: s415::Lamp, m: s415::Lamp| s415::Lamp {
        mains: m.mains,
        low_pass: m.low_pass,
        ..l
    };
    let lamps = [
        (a, Some(0)),
        (at(a, b), None),
        (at(b, a), None),
        (b, Some(1)),
    ];
    for ((lamp, own), row) in lamps.iter().zip(&s415::TEST) {
        for (i, &(n, d)) in row.iter().enumerate() {
            let r = analyze(&rectangular(n, d), lamp, Observe::Short).unwrap();
            let p = r.pst[0];
            eprintln!(
                "{} at {} Hz, {n} changes/min {:.3} %: Pst {p:.5}",
                lamp.name,
                lamp.mains,
                100.0 * d
            );
            assert!((p - 1.0).abs() <= s415::TEST_TOL, "{n}: {p}");
            if let Some(l) = own {
                let want: f64 = REFERENCE[*l][i];
                assert!((p - want).abs() <= 0.003, "{n}: {p}, not {want}");
            }
            assert_eq!(r.plt, None);
        }
    }
}

/// Ten levels at uneven times, against the same direct computation.
#[test]
fn irregular_sequence_meets_the_direct_computation() {
    let levels = [0.99, 0.985, 0.99, 1.0, 0.992, 0.975, 0.99, 1.0];
    let times = [5.0, 0.3, 11.7, 0.5, 13.5, 0.2, 12.8, 16.0];
    let seq = Sequence {
        states: levels.iter().map(|&u| State::steady("s", u)).collect(),
        steps: times.iter().copied().enumerate().collect(),
        repeat: true,
    };
    let r = analyze(&seq, lamp(50.0).unwrap(), Observe::Short).unwrap();
    eprintln!("irregular: {:.5}", r.pst[0]);
    assert!((r.pst[0] - 0.900_89).abs() < 0.003, "{}", r.pst[0]);
}

#[test]
fn proportional_to_the_change_and_steady_over_two_hours() {
    let l = lamp(50.0).unwrap();
    let one = analyze(&rectangular(39.0, 0.894e-2), l, Observe::Long).unwrap();
    assert_eq!(one.pst.len(), 12);
    for p in &one.pst {
        assert!((p - one.pst[0]).abs() < 2e-3, "{:?}", one.pst);
    }
    assert!((one.plt.unwrap() - one.pst[0]).abs() < 2e-3);
    let two = analyze(&rectangular(39.0, 2.0 * 0.894e-2), l, Observe::Short).unwrap();
    assert!((two.pst[0] / one.pst[0] - 2.0).abs() < 2e-3);
    // a voltage that stands still does not flicker
    let quiet = Sequence {
        states: vec![State::steady("on", 0.98)],
        steps: vec![(0, 1.0)],
        repeat: true,
    };
    let q = analyze(&quiet, l, Observe::Short).unwrap();
    // (what is left is the lamp's own 100 Hz ripple behind the filters)
    assert!(q.pst[0] < 0.01, "{}", q.pst[0]);
    assert_eq!(
        (q.changes.dc, q.changes.dmax, q.changes.over),
        (0.0, 0.0, 0.0)
    );
    // one single step in ten minutes counts little, but is a voltage change
    let once = Sequence {
        states: vec![State::steady("off", 1.0), State::steady("on", 0.98)],
        steps: vec![(0, 100.0), (1, 1.0)],
        repeat: false,
    };
    let o = analyze(&once, l, Observe::Short).unwrap();
    assert!((o.changes.dc - 0.02).abs() < EPS && o.pst[0] < 0.5, "{o:?}");
}

#[test]
fn cubic_mean() {
    assert!((plt(&[1.0; 12]) - 1.0).abs() < EPS);
    let mut one = [0.0; 12];
    one[3] = 1.2;
    assert!((plt(&one) - 1.2 / fs_libm::cbrt(12.0)).abs() < EPS);
}

/// Motor start: 7 % down, back to 3 % within 0.2 s, on for 5 s, off for 5 s.
#[test]
fn voltage_changes() {
    let seq = Sequence {
        states: vec![
            State::steady("off", 1.0),
            State {
                name: "on".into(),
                shape: vec![(0.0, 0.93), (0.2, 0.97)],
            },
        ],
        steps: vec![(0, 5.0), (1, 5.0)],
        repeat: true,
    };
    let r = analyze(&seq, lamp(50.0).unwrap(), Observe::Short).unwrap();
    let c = r.changes;
    assert!(c.steady);
    // the end of the ramp is within the band of the steady state: a little above 3 %
    assert!((c.dc - 0.03).abs() < 1e-4, "{c:?}");
    // the first half period: mean square of 0.93 to 0.932
    assert!((c.dmax - 0.069).abs() < 1e-4, "{c:?}");
    // above 3.3 % for 0.2 x 3.7 / 4 = 0.185 s, in half periods
    assert!((c.over - 0.185).abs() <= 0.0051, "{c:?}");
    let v = judge(&r, Switching::Any);
    let of = |n: &str| v.iter().find(|l| l.name == n).unwrap();
    assert!(of("dc").ok() && !of("dmax").ok() && of("d(t) > 3.3 %").ok());
    let dmax = |s| judge(&r, s).iter().find(|l| l.name == "dmax").unwrap().ok();
    assert!(!dmax(Switching::Manual) && dmax(Switching::Attended));
}

/// Switched on once: 5 % for 0.1 s, then 2 %. Before that the voltage is the nominal one, so the
/// whole inrush counts, with or without a state "off" in front.
#[test]
fn the_first_inrush_counts() {
    let on = State {
        name: "on".into(),
        shape: vec![(0.0, 0.95), (0.1, 0.95), (0.1, 0.98)],
    };
    for off in [false, true] {
        let mut steps = vec![(0, 5.0)];
        if off {
            steps.insert(0, (1, 5.0));
        }
        let s = Sequence {
            states: vec![on.clone(), State::steady("off", 1.0)],
            steps,
            repeat: false,
        };
        let c = analyze(&s, lamp(50.0).unwrap(), Observe::Short)
            .unwrap()
            .changes;
        assert!((c.dc - 0.02).abs() < 1e-3, "{off}: {c:?}");
        assert!((c.dmax - 0.05).abs() < 1e-3, "{off}: {c:?}");
        assert!((c.over - 0.1).abs() < 0.011, "{off}: {c:?}");
    }
}

#[test]
fn a_voltage_that_is_never_steady_reads_its_whole_range() {
    let r = analyze(
        &rectangular(600.0, 0.05),
        lamp(60.0).unwrap(),
        Observe::Short,
    )
    .unwrap();
    assert!(!r.changes.steady && !r.notes.is_empty());
    assert!((r.changes.dmax - 0.05).abs() < 1e-9);
    // 600 changes a minute: 0.1 s at a time, not the ten minutes
    assert!((r.changes.over - 0.1).abs() < 0.011, "{:?}", r.changes);
    assert!(judge(&r, Switching::Any).iter().all(|l| l.name != "dc"));
}

#[test]
fn slow_drift_is_no_change() {
    // 1 % in 100 s: neighbouring steady states differ by the band only
    let u: Vec<f64> = (0..10_000).map(|i| 1.0 - 1e-6 * i as f64).collect();
    let c = changes(&u, 100.0);
    assert!(c.steady && c.dc < 0.0045 && c.dmax < 0.0045, "{c:?}");
}

#[test]
fn half_period_voltage_of_a_waveform() {
    // 230 V, from 50 ms on 225 V; uneven steps
    let (mut t, mut v) = (vec![], vec![]);
    let mut x: f64 = 0.0;
    while x < 0.1 {
        let a = if x < 0.05 { 230.0 } else { 225.0 };
        t.push(x);
        v.push(a * sqrt(2.0) * sin(100.0 * PI * x));
        x += if v.len() % 3 == 0 { 7e-6 } else { 11e-6 };
    }
    let u = half_cycle_rms(&t, &v, 50.0, 230.0, 0.02).unwrap();
    assert_eq!(u.len(), 14);
    for (i, w) in u.chunks_exact(2).enumerate() {
        assert!((w[0].0 - 0.01 * i as f64).abs() < EPS && (w[1].0 - w[0].0 - 0.01).abs() < EPS);
        let want = if i < 3 { 1.0 } else { 225.0 / 230.0 };
        assert!(
            (w[0].1 - want).abs() < 2e-6 && w[0].1 == w[1].1,
            "{i} {w:?}"
        );
    }
    assert!(half_cycle_rms(&t, &v, 50.0, 230.0, 0.095).is_err());
    assert!(half_cycle_rms(&t, &v[1..], 50.0, 230.0, 0.0).is_err());
    assert!(half_cycle_rms(&[0.0, 1.0], &[0.0, f64::NAN], 50.0, 230.0, 0.0).is_err());
}

#[test]
fn wrong_input_is_refused() {
    let l = lamp(50.0).unwrap();
    assert!(lamp(16.7).is_err());
    let good = rectangular(1.0, 0.01);
    let bad = |f: &dyn Fn(&mut Sequence)| {
        let mut s = good.clone();
        f(&mut s);
        analyze(&s, l, Observe::Short).unwrap_err()
    };
    bad(&|s| s.steps.clear());
    bad(&|s| s.steps[0].0 = 7);
    bad(&|s| s.steps[0].1 = 0.0);
    bad(&|s| s.states[1].shape[0].1 = f64::NAN);
    bad(&|s| s.states[1].shape[0].1 = 230.0);
    bad(&|s| s.states[1].shape.push((-1.0, 1.0)));
    let e = bad(&|s| s.steps.iter_mut().for_each(|x| x.1 = 1e-6));
    assert!(e.contains("too fine"), "{e}");
    let e = bad(&|s| s.states.iter_mut().for_each(|x| x.shape[0].1 = 0.0));
    assert!(e.contains("no voltage"), "{e}");
}

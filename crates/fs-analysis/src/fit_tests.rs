//! Closed forms: `v` volts behind a resistor, into a capacitor with a coil in series. 60 lines.

use fs_libm::log10;

use crate::fit::{Answer, Line, Word, fit};

const LINES: usize = 60;

/// `u` = (volts 0.1 to 10, corner 0.1 to 10 MHz), then what else is there; dB.
fn levels(u: &[f64], coil: f64) -> Vec<f64> {
    let of = |u: f64| fs_libm::pow(10.0, 2.0 * u - 1.0);
    (1..=LINES)
        .map(|k| {
            let f = 0.4 * k as f64;
            let r = f / of(u[1]);
            // the coil takes over above its resonance
            let x = (1.0 - coil * f * f) / r;
            let part = x * x / (1.0 + x * x);
            20.0 * log10(of(u[0]) / k as f64) + 10.0 * log10(part + 1e-9)
        })
        .collect()
}

/// A measurement with a ripple of 0.5 dB and noise below `floor`.
fn lab(y: &[f64], floor: f64) -> Vec<Line> {
    let one = |(k, y): (usize, &f64)| {
        let db = y + 0.5 * f64::from((k * 7919 % 13) as u32) / 6.0 - 0.5;
        Line {
            db: fs_spec::fmax(db, floor),
            most: db < floor,
            used: k % 4 != 2,
        }
    };
    y.iter().enumerate().map(one).collect()
}

fn run(lines: &[Line], n: usize, most: usize, sim: impl Fn(&[f64]) -> Vec<f64>) -> Answer {
    let mut runs = |p: &[Vec<f64>]| p.iter().map(|u| Some(sim(u))).collect();
    fit(lines, &sim(&[0.5; 4]), n, most, &mut runs).unwrap()
}

/// `x` is inside range `i`, and the range is narrower than `wide`.
fn holds(a: &Answer, i: usize, x: f64, wide: f64) {
    let (lo, hi) = a.ranges[i];
    assert!(lo <= x && x <= hi && hi - lo < wide, "{i}: {x} in {a:?}");
}

#[test]
fn known_values_come_back() {
    let hidden = [0.8, 0.3];
    let lines = lab(&levels(&hidden, 0.0), -300.0);
    let a = run(&lines, 2, 200, |u| levels(u, 0.0));
    assert!(a.explains() && a.carries() && !a.stopped, "{a:?}");
    assert!(a.after.0 < 0.5 && a.after.1 < 0.5 && a.before.0 > 3.0);
    assert!(a.runs < 100, "{}", a.runs);
    // both only together above the corner, each by itself through the lines below it
    let sum = a.best[0] + a.best[1];
    assert!((sum - 1.1).abs() < 0.02, "{a:?}");

    // one value, 40 dB over its range: +-1.5 dB and what is left are +-0.04
    let one = |u: &[f64]| levels(&[u[0], 0.3], 0.0);
    let a = run(&lines, 1, 100, one);
    assert_eq!(a.word(0), Word::Fixed);
    holds(&a, 0, 0.8, 0.12);
    assert!(a.ranges[0].1 - a.ranges[0].0 > 0.06, "{a:?}");
}

#[test]
fn what_the_data_do_not_fix() {
    // the third value does nothing; of the first and the fourth only the sum counts
    let sim = |u: &[f64]| levels(&[0.5 * (u[0] + u[3]), u[1]], 0.0);
    let lines = lab(&sim(&[0.9, 0.6, 0.2, 0.5]), -300.0);
    let a = run(&lines, 4, 400, sim);
    assert_eq!(a.word(2), Word::NotFixed);
    assert!(
        a.word(0) != Word::Fixed && a.word(3) != Word::Fixed,
        "{a:?}"
    );

    // only noise: the level is below it, so the volts have an upper end
    let quiet = levels(&[0.2, 0.5], 0.0);
    let a = run(&lab(&quiet, 0.0), 1, 100, |u| levels(&[u[0], 0.5], 0.0));
    assert_eq!(a.word(0), Word::Below, "{a:?}");
    assert!(a.ranges[0].1 > 0.2 && a.ranges[0].1 < 0.7);
}

#[test]
fn what_makes_an_answer_worthless() {
    // the board has a coil in the way that the deck does not have
    let lines = lab(&levels(&[0.8, 0.3], 0.01), -300.0);
    let a = run(&lines, 2, 200, |u| levels(u, 0.0));
    assert!(!a.explains(), "{a:?}");

    // the lines kept out go another way than the others
    let mut lines = lab(&levels(&[0.8, 0.3], 0.0), -300.0);
    let own = levels(&[0.5, 0.5], 0.0);
    (lines.iter_mut().zip(&own).filter(|l| !l.0.used)).for_each(|(l, y)| l.db = *y);
    let a = run(&lines, 2, 200, |u| levels(u, 0.0));
    assert!(!a.carries(), "{a:?}");

    // The lines kept out were nearer from the start; both fit in the end, or only one does
    let of = |before, after| Answer {
        before,
        after,
        ..a.clone()
    };
    assert!(of((7.95, 3.88), (0.26, 0.39)).carries());
    assert!(of((0.641, 0.546), (0.210, 0.333)).carries());
    assert!(!of((7.95, 3.88), (0.26, 2.9)).carries());
    assert!(!of((7.95, 0.3), (0.26, 0.4)).carries());

    // one foreign line changes little
    let mut lines = lab(&levels(&[0.8, 0.3], 0.0), -300.0);
    lines[20].db += 30.0;
    let a = run(&lines, 1, 100, |u| levels(&[u[0], 0.3], 0.0));
    assert!(a.explains() && a.word(0) == Word::Fixed);
    holds(&a, 0, 0.8, 0.2);

    // the runs are used up, and no run has a reading
    assert!(run(&lines, 2, 20, |u| levels(u, 0.0)).stopped);
    let mut none = |p: &[Vec<f64>]| vec![None; p.len()];
    assert!(fit(&lines, &own, 2, 200, &mut none).is_err());
    let mut broken = |p: &[Vec<f64>]| vec![Some(vec![f64::NAN; LINES]); p.len()];
    assert!(fit(&lines, &own, 2, 200, &mut broken).is_err());
}

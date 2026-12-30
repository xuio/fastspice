#![allow(clippy::disallowed_methods)] // closed forms in std f64 (test only)

use super::*;
use std::f64::consts::TAU;

fn c(re: f64, im: f64) -> C64 {
    C64::new(re, im)
}
/// Points at `n` per decade from `a` to `b`.
fn grid(a: f64, b: f64, n: f64) -> Vec<f64> {
    let m = ((b / a).log10() * n).round() as usize;
    (0..=m)
        .map(|k| a * (b / a).powf(k as f64 / m as f64))
        .collect()
}
/// R + sL + 1/(sC).
fn rlc(f: f64, r: f64, l: f64, cap: f64) -> C64 {
    let w = TAU * f;
    c(r, w * l - 1.0 / (w * cap))
}
fn par(a: C64, b: C64) -> C64 {
    div(ONE, add(div(ONE, a), div(ONE, b)))
}
/// 100 uF with 5 nH and 2 mohm, 100 nF with 0.5 nH and 5 mohm in parallel.
fn two_caps(f: f64) -> C64 {
    par(rlc(f, 2e-3, 5e-9, 100e-6), rlc(f, 5e-3, 0.5e-9, 100e-9))
}
/// Frequency and height of the highest |Z| between a and b, by brute force.
fn peak_of(z: impl Fn(f64) -> C64, a: f64, b: f64) -> (f64, f64) {
    (grid(a, b, 200_000.0).into_iter())
        .map(|f| (f, abs(z(f))))
        .fold((0.0, 0.0), |p, q| if q.1 > p.1 { q } else { p })
}
fn near(a: f64, b: f64, rel: f64) {
    assert!((a - b).abs() <= rel * b.abs(), "{a} != {b}");
}
fn run(f: &[f64], z: impl Fn(f64) -> C64, t: Option<&Target>) -> Report {
    let v: Vec<C64> = f.iter().map(|f| z(*f)).collect();
    examine(f, &v, Seen::Port, &[], &[], t.map(|t| (t, (None, None)))).unwrap()
}

#[test]
fn peak_and_band_of_two_capacitors() {
    let (fp, zp) = peak_of(two_caps, 3e6, 20e6);
    // the band above 60 mohm by bisection
    let edge = |mut lo: f64, mut hi: f64| {
        let side = abs(two_caps(lo)) > 60e-3;
        for _ in 0..100 {
            let m = (lo * hi).sqrt();
            if (abs(two_caps(m)) > 60e-3) == side {
                lo = m;
            } else {
                hi = m;
            }
        }
        lo
    };
    let (e1, e2) = (edge(1e6, fp), edge(fp, 20e6));
    let t = Target::flat(60e-3).unwrap();
    let r = run(&grid(1e5, 1e8, 500.0), two_caps, Some(&t));
    let k = r.check.as_ref().unwrap();
    assert_eq!(k.verdict, Verdict::Fail);
    let band = (k.bands.iter())
        .find(|b| b.from < fp && b.to > fp)
        .expect("a band at the peak");
    near(band.from, e1, 1e-4);
    near(band.to, e2, 1e-4);
    near(band.worst.z, zp, 0.01);
    let p = &r.peaks[0];
    near(p.top().0, fp, 1e-3);
    near(p.top().1, zp, 1e-4);
    // Q = sqrt(L/C)/(R1 + R2) of the loop, near enough for these values
    let q = (5.5e-9f64 / 100e-9).sqrt() / 7e-3;
    near(p.q.unwrap(), q, 0.05);
}

#[test]
fn a_peak_between_two_points_is_found() {
    let (fp, zp) = peak_of(two_caps, 3e6, 20e6);
    for (a, n) in [(1e5, 10.0), (1.1e5, 10.0), (1.2e5, 20.0), (1e5, 5.0)] {
        let f = grid(a, 1e8, n);
        let seen = (f.iter().map(|f| abs(two_caps(*f))).enumerate())
            .filter(|(k, _)| f[*k] > 2e6 && f[*k] < 20e6)
            .fold(0.0, |m: f64, x| m.max(x.1));
        // a target between what the points show and the peak
        let t = Target::flat((seen * zp).sqrt()).unwrap();
        let v: Vec<C64> = f.iter().map(|f| two_caps(*f)).collect();
        let r = examine(
            &f,
            &v,
            Seen::Port,
            &[],
            &[],
            Some((&t, (Some(2e6), Some(20e6)))),
        )
        .unwrap();
        assert!(seen < 0.9 * zp, "this grid shows the peak");
        assert_eq!(r.check.unwrap().verdict, Verdict::Undecided, "{n} from {a}");
        let p = &r.peaks[0];
        assert!(p.between.is_some());
        near(p.top().0, fp, 0.01);
        near(p.top().1, zp, 0.1);
    }
}

#[test]
fn a_whole_resonance_in_one_interval() {
    // 1 uF beside a small series circuit at 10.7 MHz: capacitive on both sides
    let z = |f: f64| {
        par(
            rlc(f, 1e-3, 0.0, 1e-6),
            rlc(
                f,
                1e-3,
                1.0 / (TAU * 10.7e6 * TAU * 10.7e6 * 0.2e-6),
                0.2e-6,
            ),
        )
    };
    let f = [3e6, 5e6, 8e6, 15e6, 25e6, 50e6];
    let (fp, zp) = peak_of(z, 8e6, 15e6);
    let r = run(&f, z, Some(&Target::flat(0.07).unwrap()));
    assert!(zp > 0.07 && f.iter().all(|f| abs(z(*f)) < 0.07));
    assert_eq!(r.check.as_ref().unwrap().verdict, Verdict::Undecided);
    near(r.peaks[0].top().0, fp, 0.02);
    // without the outer points there is no estimate, but the proof
    let r = run(&[8e6, 15e6], z, Some(&Target::flat(0.07).unwrap()));
    assert_eq!(r.hidden, [(8e6, 15e6)]);
    assert_eq!(r.check.unwrap().verdict, Verdict::Undecided);
    // and a plain capacitor with losses has none
    let r = run(&[8e6, 15e6], |f| rlc(f, 5e-3, 0.0, 1e-6), None);
    assert!(r.hidden.is_empty() && r.peaks.is_empty());
    // A resistance with a tank (10 ohm at 11 MHz, Q 14.5) between two points; the resistance alone
    // is empty, also with some inductance
    let t = Target::flat(1.0).unwrap();
    let tank = |f| add(c(0.5, 0.0), tank(f, 10.0, 1e-8, 20.9e-9));
    let r = run(&[1e6, 1e8], tank, Some(&t));
    assert_eq!(r.check.unwrap().verdict, Verdict::Undecided);
    for l in [0.0, 1e-9] {
        let r = run(&[1e6, 1e8], |f| rlc(f, 0.5, l, 1.0), Some(&t));
        assert_eq!(r.check.unwrap().verdict, Verdict::Pass);
    }
}

#[test]
fn target_forms_and_edges() {
    let t = Target::from_design(0.9, 0.03, 10.0).unwrap();
    near(t.at(1e6), 2.7e-3, 1e-15);
    let t = Target::new(vec![(1e4, 1e-2), (1e6, 1e-2), (1e8, 1.0)]).unwrap();
    near(t.at(1e7), 0.1, 1e-12);
    assert_eq!((t.at(1e4), t.at(1e6), t.at(1e8)), (1e-2, 1e-2, 1.0));
    assert_eq!(t.range(), Some((1e4, 1e8)));
    // a step: the smaller value holds at the step itself
    let s = Target::new(vec![(1e3, 1.0), (1e5, 1.0), (1e5, 2.0), (1e6, 2.0)]).unwrap();
    assert_eq!((s.at(1e5), s.right(1e5), s.at(2e5)), (1.0, 2.0, 2.0));
    for bad in [
        vec![],
        vec![(1.0, 0.0)],
        vec![(2.0, 1.0), (1.0, 1.0)],
        vec![(1.0, 1.0), (1.0, 2.0)],
        vec![(1.0, 1.0), (2.0, 1.0), (2.0, 2.0), (2.0, 3.0)],
        vec![(1.0, f64::NAN), (2.0, 1.0)],
    ] {
        assert!(Target::new(bad).is_err());
    }
    assert!(Target::from_design(1.0, 3.0, 1.0).is_err());

    let f = [1e3, 1e4, 1e5, 1e6];
    let r = |z: f64, t: &Target| run(&f, |_| c(z, 0.0), Some(t)).check.unwrap();
    // exactly on the target passes, both sides of a step count
    assert_eq!(r(1.0, &s).verdict, Verdict::Pass);
    let x = r(1.5, &s);
    assert_eq!(x.verdict, Verdict::Fail);
    assert_eq!((x.bands[0].from, x.bands[0].to), (1e3, 1e5));
    // a corner of the target between two points: the line of |Z| counts there
    let dip = Target::new(vec![(1e3, 9.0), (3e4, 1.0), (1e6, 9.0)]).unwrap();
    let x = r(1.1, &dip);
    assert_eq!((x.verdict, x.margin.unwrap().f), (Verdict::Fail, 3e4));
    assert!(x.bands[0].from > 1e4 && x.bands[0].to < 1e5);
    // a target beyond the data does not pass
    let long = Target::new(vec![(1e3, 9.0), (1e7, 9.0)]).unwrap();
    let x = r(1.0, &long);
    assert_eq!(
        (x.verdict, x.covered),
        (Verdict::Undecided, Some((1e3, 1e6)))
    );
    let far = Target::new(vec![(1e7, 9.0), (1e8, 9.0)]).unwrap();
    let x = r(1.0, &far);
    assert_eq!((x.verdict, x.covered), (Verdict::Undecided, None));
}

#[test]
fn missing_and_infinite_values() {
    let t = Target::flat(2.0).unwrap();
    let f = [0.0, 1e3, 2e3, 3e3];
    let x = |z: [C64; 4]| examine(&f, &z, Seen::Port, &[], &[], Some((&t, (None, None)))).unwrap();
    let one = c(1.0, 0.0);
    let r = x([one, NAN, one, one]);
    let k = r.check.unwrap();
    assert_eq!((k.verdict, k.undefined), (Verdict::Undecided, 1));
    assert_eq!(r.dc, AtDc::Row(1.0));
    let r = x([NAN, one, one, one]);
    assert_eq!(r.dc, AtDc::Row(f64::INFINITY));
    let k = x([one, one, c(f64::INFINITY, 0.0), one]).check.unwrap();
    assert_eq!(k.verdict, Verdict::Fail);
    let k = x([c(0.0, 0.0), one, one, one]).check.unwrap();
    assert_eq!((k.verdict, k.margin.unwrap().z), (Verdict::Pass, 1.0));
    // the crossing from the row at 0 Hz is linear
    let k = x([c(4.0, 0.0), one, one, one]).check.unwrap();
    assert!((k.bands[0].to - 2e3 / 3.0).abs() < 1e-9);
}

/// The same capacitor measured in series and in shunt.
#[test]
fn part_in_a_two_port() {
    let r = 50.0;
    let f = grid(1e5, 3e9, 20.0);
    let z: Vec<C64> = f.iter().map(|f| rlc(*f, 5e-3, 0.4e-9, 100e-9)).collect();
    let mut series = Vec::new();
    let mut shunt = Vec::new();
    for z in &z {
        // from the definitions: V1 = V2 + Z I (series), V1 = V2 = Z (I1 + I2) (shunt)
        let d = add(*z, c(2.0 * r, 0.0));
        let (a, t) = (div(*z, d), div(c(2.0 * r, 0.0), d));
        series.extend([a, t, t, a]);
        let d = add(scale(*z, 2.0), c(r, 0.0));
        let (a, t) = (div(c(-r, 0.0), d), div(scale(*z, 2.0), d));
        shunt.extend([a, t, t, a]);
    }
    for (s, kind) in [(series, PartKind::Series), (shunt, PartKind::Shunt)] {
        let p = NPort::new(f.clone(), vec![r, r], s).unwrap();
        assert_eq!(part_kind(&p), Some(kind));
        for p in [p.clone(), p.renormalize(&[50.0, 75.0]).unwrap()] {
            assert_eq!(part_kind(&p), Some(kind));
            for (a, b) in part_z(&p, kind).unwrap().iter().zip(&z) {
                assert!(abs(sub(*a, *b)) < 1e-9 * abs(*b) + 1e-12);
            }
        }
    }
    // a pi of three resistors is neither
    let s = vec![c(0.3, 0.0), c(0.3, 0.0), c(0.3, 0.0), c(0.3, 0.0)];
    assert_eq!(
        part_kind(&NPort::new(vec![1e6], vec![r, r], s).unwrap()),
        None
    );
}

/// No false alarm on a grid that resolves the network, and the noise of a file is no resonance.
#[test]
fn quiet_on_good_data() {
    let f = grid(1e4, 1e9, 60.0);
    let r = run(&f, two_caps, Some(&Target::flat(1e3).unwrap()));
    assert_eq!(r.check.unwrap().verdict, Verdict::Pass);
    assert_eq!(r.peaks.len(), 1, "{:?}", r.peaks);
    let mut g = crate::tests::Rnd(7);
    let mut x = || g.u();
    let v: Vec<C64> = (f.iter())
        .map(|f| mul(two_caps(*f), c(1.0 + 0.01 * x(), 0.01 * x())))
        .collect();
    let r = examine(&f, &v, Seen::Port, &vec![0.01; f.len()], &[], None).unwrap();
    assert!(r.hidden.is_empty(), "{:?}", r.hidden);
}

#[test]
fn a_step_of_the_target_at_an_end_of_the_range() {
    // 10 mohm everywhere, 5 mohm allowed below 1 kHz: at 1 kHz the smaller limit holds
    let f = grid(1e3, 16e3, 10.0);
    let hi = f[f.len() - 1];
    let flat = |_: f64| c(0.01, 0.0);
    let up = Target::new(vec![(1e3, 5e-3), (1e3, 20e-3), (hi, 20e-3)]).unwrap();
    let down = Target::new(vec![(1e3, 20e-3), (hi, 20e-3), (hi, 5e-3)]).unwrap();
    for (t, at) in [(&up, 1e3), (&down, hi)] {
        let k = run(&f, flat, Some(t)).check.unwrap();
        assert_eq!(k.verdict, Verdict::Fail);
        let m = k.margin.unwrap();
        assert_eq!((m.f, m.target), (at, 5e-3));
        near(m.factor(), 0.5, 1e-12);
        assert_eq!(k.bands.len(), 1);
        assert_eq!((k.bands[0].from, k.bands[0].to), (at, at));
    }
    // frequencies of a sweep are computed: rounding must not move a point off the step
    for (from, first) in [(1e3 * (1.0 + 1e-13), 1e3), (1e3, 1e3 * (1.0 + 1e-13))] {
        let f = [first, 4e3, 16e3];
        let z = [c(0.01, 0.0); 3];
        let t = Target::new(vec![(100.0, 5e-3), (1e3, 5e-3), (1e3, 0.02), (1e5, 0.02)]).unwrap();
        let ends = (Some(from), Some(16e3));
        let k = examine(&f, &z, Seen::Port, &[], &[], Some((&t, ends)));
        assert_eq!(k.unwrap().check.unwrap().verdict, Verdict::Fail);
    }
    // the point alone
    let k = examine(
        &[1e3, 2e3],
        &[c(0.01, 0.0); 2],
        Seen::Port,
        &[],
        &[],
        Some((&up, (Some(1e3), Some(1e3)))),
    );
    assert_eq!(k.unwrap().check.unwrap().verdict, Verdict::Fail);
}

#[test]
fn a_band_beside_an_exact_zero() {
    // |Z| = 8 (f - 1)/3 against T = 0.6 f^2 between 1 and 4 Hz: above where
    // 1.8 f^2 - 8 f + 8 < 0, the smallest T/|Z| = 0.225 f^2/(f - 1) at f = 2: 0.9
    let t = Target::new(vec![(1.0, 0.6), (4.0, 9.6)]).unwrap();
    let k = examine(
        &[1.0, 4.0],
        &[c(0.0, 0.0), c(8.0, 0.0)],
        Seen::Port,
        &[],
        &[],
        Some((&t, (None, None))),
    )
    .unwrap()
    .check
    .unwrap();
    assert_eq!((k.verdict, k.bands.len()), (Verdict::Fail, 1));
    let m = k.margin.unwrap();
    near(m.factor(), 0.9, 1e-12);
    near(m.f, 2.0, 1e-6);
    let root = 6.4f64.sqrt();
    near(k.bands[0].from, (8.0 - root) / 3.6, 1e-12);
    near(k.bands[0].to, (8.0 + root) / 3.6, 1e-12);
}

#[test]
fn a_part_of_the_range_without_a_value() {
    // Open at 1 kHz: nothing is known up to the next point
    let t = Target::flat(2.0).unwrap();
    let look = |z: [f64; 4], from: f64, to: f64| {
        let f = [1e3, 2e3, 3e3, 4e3];
        let z = z.map(|x| c(x, 0.0));
        let r = examine(
            &f,
            &z,
            Seen::Port,
            &[],
            &[],
            Some((&t, (Some(from), Some(to)))),
        );
        let k = r.unwrap().check.unwrap();
        (k.verdict, k.gaps, k.undefined)
    };
    let nan = f64::NAN;
    use Verdict::*;
    let x = look([nan, 1.0, 1.0, 1.0], 1500.0, 3000.0);
    assert_eq!(x, (Undecided, vec![(1500.0, 2000.0)], 0));
    let x = look([1.0, 1.0, 1.0, nan], 1500.0, 3200.0);
    assert_eq!(x, (Undecided, vec![(3000.0, 3200.0)], 0));
    let x = look([nan, 1.0, 1.0, 1.0], 1500.0, 1500.0);
    assert_eq!(x, (Undecided, vec![(1500.0, 1500.0)], 0));
    let x = look([1.0, nan, 1.0, 1.0], 1000.0, 4000.0);
    assert_eq!(x, (Undecided, vec![(1000.0, 3000.0)], 1));
    // the gap ends where the range starts
    let x = look([nan, 1.0, 1.0, 1.0], 2000.0, 3000.0);
    assert_eq!(x, (Pass, vec![], 0));
    // a value above the target beside a gap is a failure all the same
    let x = look([nan, 3.0, 1.0, 1.0], 1500.0, 3000.0);
    assert_eq!(x.0, Fail);
}

#[test]
fn a_resonance_beside_an_exact_zero() {
    // 1 uH in series with 1 uH || C: Z = 0 where the series resonance is, the pole below it
    let z = |f: f64| {
        let w = TAU * f;
        let y = w * 1e-6 - 1.0 / (w * 1e-6);
        c(0.0, w * 1e-6 - 1.0 / y)
    };
    let f0 = 2f64.sqrt() / (TAU * 1e-6); // w L = 1/(w C - 1/(w L)): w^2 = 2/(L C)
    let f = [0.5 * f0, f0];
    let v = [z(f[0]), c(0.0, 0.0)];
    assert!(v[0].im > 0.0 && abs(z(f0)) < 1e-9);
    let t = Target::flat(1e3).unwrap();
    let k = examine(&f, &v, Seen::Port, &[], &[], Some((&t, (None, None)))).unwrap();
    assert_eq!(k.hidden, vec![(f[0], f[1])]);
    assert_eq!(k.check.unwrap().verdict, Verdict::Undecided);
    // a short that turns inductive hides nothing
    let k = examine(
        &[1e3, 2e3],
        &[c(0.0, 0.0), c(0.1, 1.0)],
        Seen::Port,
        &[],
        &[],
        Some((&t, (None, None))),
    );
    assert_eq!(k.unwrap().check.unwrap().verdict, Verdict::Pass);
}

/// Random curves and targets with zeros, open points, steps and points at 0 Hz against the
/// definition of the lines, evaluated on a fine grid.
#[test]
fn random_lines_against_a_fine_grid() {
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut rnd = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 11) as f64 / (1u64 << 53) as f64
    };
    let at = |p: (f64, f64), q: (f64, f64), x: f64| {
        if p.0 > 0.0 && p.1 > 0.0 && q.1 > 0.0 {
            p.1 * (x / p.0).powf((q.1 / p.1).ln() / (q.0 / p.0).ln())
        } else {
            p.1 + (q.1 - p.1) * (x - p.0) / (q.0 - p.0)
        }
    };
    let mut seen = [0; 3];
    for case in 0..400 {
        let mut axis = |n: usize| {
            let mut x = if rnd() < 0.3 { 0.0 } else { 1.0 };
            let mut v = Vec::new();
            for _ in 0..n {
                v.push(x);
                x += 0.3 + 4.0 * rnd();
            }
            v
        };
        let f = axis(5);
        let tf = axis(4);
        let m: Vec<f64> = (0..5)
            .map(|_| match rnd() {
                r if r < 0.25 => 0.0,
                r if r < 0.3 => f64::NAN,
                _ => (3.0 * (rnd() - 0.7)).exp(),
            })
            .collect();
        let mut tp: Vec<(f64, f64)> = tf
            .iter()
            .map(|x| (*x, (3.0 * (rnd() - 0.4)).exp()))
            .collect();
        if rnd() < 0.5 {
            let k = (rnd() * 4.0) as usize;
            tp.insert(k + 1, (tp[k].0, (3.0 * (rnd() - 0.4)).exp()));
        }
        let lo = f[0].max(tp[0].0);
        let hi = f[4].min(tp[tp.len() - 1].0);
        let t = Target::new(tp.clone()).unwrap();
        let (least, bands) = compare(&f, &m, &t, lo, hi);
        let gaps = gaps(&f, &m, lo, hi);
        // every limit that holds at x (two at a step) and every value
        let ratio = |x: f64| -> Option<f64> {
            let z = match f.iter().position(|v| *v == x) {
                Some(k) => m[k],
                None => {
                    let k = f.iter().position(|v| *v > x).unwrap();
                    at((f[k - 1], m[k - 1]), (f[k], m[k]), x)
                }
            };
            let mut l = f64::INFINITY;
            for w in tp.windows(2) {
                if w[0].0 <= x && x <= w[1].0 {
                    l = l.min(if w[0].0 == w[1].0 {
                        w[0].1.min(w[1].1)
                    } else {
                        at(w[0], w[1], x)
                    });
                }
            }
            (!z.is_nan()).then_some(z / l)
        };
        let mut xs: Vec<f64> = (0..=4000)
            .map(|i| (lo + (hi - lo) * f64::from(i) / 4000.0).min(hi))
            .collect();
        xs.extend(f.iter().chain(&tf).filter(|x| **x >= lo && **x <= hi));
        let mut worst = None;
        for x in xs {
            let r = ratio(x);
            // a gap ends at a row, which has a value, or at an end of the range, which has none
            let within = gaps.iter().any(|g| x > g.0 && x < g.1);
            let touches = gaps.iter().any(|g| x >= g.0 && x <= g.1);
            if r.is_none() {
                assert!(touches, "case {case} at {x}: no value and no gap");
            } else {
                assert!(
                    !within || f.contains(&x),
                    "case {case} at {x}: value in a gap"
                );
            }
            let Some(r) = r else { continue };
            worst = Some(r.max(worst.unwrap_or(0.0)));
            let inside = bands.iter().any(|b| b.from <= x && x <= b.to);
            if (r - 1.0).abs() > 1e-9 {
                assert_eq!(inside, r > 1.0, "case {case} at {x}: {r} {bands:?}");
            }
        }
        let got = least.map(|l| l.z / l.target);
        match (worst, got) {
            (None, None) => {}
            // the grid can miss the very top
            (Some(w), Some(g)) => assert!(
                g >= w * (1.0 - 1e-9) && g <= w * (1.0 + 1e-3) + 1e-12,
                "case {case}: {g} {w}"
            ),
            x => panic!("case {case}: {x:?}"),
        }
        assert!(bands.windows(2).all(|w| w[0].to <= w[1].from));
        seen[0] += usize::from(!bands.is_empty());
        seen[1] += usize::from(bands.is_empty());
        seen[2] += usize::from(!gaps.is_empty());
    }
    assert!(seen.iter().all(|n| *n > 30), "{seen:?}");
}

/// A parallel tank.
fn tank(f: f64, r: f64, l: f64, cap: f64) -> C64 {
    let y = c(1.0 / r, TAU * f * cap - 1.0 / (TAU * f * l));
    div(c(1.0, 0.0), y)
}

/// Every row is below 1.85 ohm, the two tanks reach 10.4 ohm in neighbouring intervals.
#[test]
fn two_resonances_side_by_side() {
    let z = |f: f64| {
        let t = add(tank(f, 10.0, 44e-9, 400e-9), tank(f, 10.0, 39e-9, 355e-9));
        add(t, c(0.05, 0.0))
    };
    let target = Target::flat(5.0).unwrap();
    let f = grid(1e5, 1e7, 10.0);
    assert!(f.iter().all(|f| abs(z(*f)) < 1.85));
    let r = run(&f, z, Some(&target));
    assert_eq!(r.check.unwrap().verdict, Verdict::Undecided);
    assert_eq!(r.peaks.len(), 2, "{:?}", r.peaks);
    let mut tops: Vec<(f64, f64)> = r.peaks.iter().map(Peak::top).collect();
    tops.sort_by(|a, b| a.0.total_cmp(&b.0));
    for (top, (a, b)) in tops.iter().zip([(1e6, 1.25e6), (1.27e6, 1.5e6)]) {
        let (fp, zp) = peak_of(z, a, b);
        near(top.0, fp, 1e-3);
        near(top.1, zp, 1e-3);
    }
    let r = run(&grid(1e5, 1e7, 300.0), z, Some(&target));
    assert_eq!(r.check.unwrap().verdict, Verdict::Fail);
}

/// An open lossy line, `5 coth(0.02 + j pi f/100 MHz)`, 250.03 ohm at every 100 MHz. No model
/// with a few poles describes 10 points per decade: no invented height, and no PASS.
#[test]
fn a_line_with_many_resonances() {
    let z = |f: f64| {
        let (sin, cos) = fs_libm::sincos(TAU * f / 1e8);
        // coth(a + jb) = (sinh 2a - j sin 2b)/(cosh 2a - cos 2b)
        let (sh, ch) = (
            0.5 * (fs_libm::exp(0.04) - fs_libm::exp(-0.04)),
            0.5 * (fs_libm::exp(0.04) + fs_libm::exp(-0.04)),
        );
        c(5.0 * sh / (ch - cos), -5.0 * sin / (ch - cos))
    };
    let most = 5.0 * (fs_libm::exp(0.04) + 1.0) / (fs_libm::exp(0.04) - 1.0);
    let target = Target::flat(300.0).unwrap();
    let r = run(&grid(1e7, 1e9, 10.0), z, Some(&target));
    assert_eq!(r.check.as_ref().unwrap().verdict, Verdict::Undecided);
    assert!(!r.hidden.is_empty());
    let high = |r: &Report| r.peaks.iter().map(|p| p.top().1).fold(0.0, f64::max);
    assert!(high(&r) < 1.01 * most, "{:?}", r.peaks);
    for p in &r.peaks {
        let n = p.top().0 / 1e8;
        assert!((n - n.round()).abs() < 0.01 * n, "{p:?}");
    }
    // resolved: the height, and a PASS
    let r = run(&grid(1e7, 9e8, 1000.0), z, Some(&target));
    assert_eq!(
        r.check.as_ref().unwrap().verdict,
        Verdict::Pass,
        "{:?}",
        r.hidden
    );
    near(high(&r), most, 0.01);
}

/// Random supply networks (regulator, up to 4 kinds of capacitors, planes) against a sweep that
/// resolves them: never PASS where the true curve is above the target, and PASS where it is 25 %
/// below on a grid of 20 points per decade.
#[test]
fn random_networks_against_a_fine_sweep() {
    let mut g = crate::tests::Rnd(11);
    let mut passed = 0;
    let mut hard = 0;
    for case in 0..60 {
        let mut log = |a: f64, b: f64| a * fs_libm::pow(b / a, 0.5 + 0.5 * g.u());
        let vrm = (log(1e-4, 1e-2), log(1e-9, 1e-6));
        let mut parts: Vec<[f64; 3]> = (0..1 + case % 4)
            .map(|_| [log(1e-3, 0.3), log(1e-10, 1e-8), log(1e-8, 1e-3)])
            .collect();
        parts.push([log(1e-3, 0.1), log(1e-12, 1e-10), log(1e-10, 1e-7)]);
        let z = |f: f64| {
            let start = c(vrm.0, TAU * f * vrm.1);
            (parts.iter()).fold(start, |z, p| par(z, rlc(f, p[0], p[1], p[2])))
        };
        // points at the resonances too, so nothing is between them
        let fine: Vec<f64> = grid(1e4, 1e8, 3000.0);
        let most = fine.iter().map(|f| abs(z(*f))).fold(0.0, f64::max);
        let f = grid(1e4, 1e8, 20.0);
        let seen = f.iter().map(|f| abs(z(*f))).fold(0.0, f64::max);
        let verdict = |t: f64| {
            run(&f, z, Some(&Target::flat(t).unwrap()))
                .check
                .unwrap()
                .verdict
        };
        assert_ne!(verdict(0.98 * most), Verdict::Pass, "case {case}");
        hard += usize::from(seen < 0.98 * most);
        passed += usize::from(verdict(1.25 * most) == Verdict::Pass);
    }
    assert!(hard > 10, "{hard} networks with a peak between the points");
    assert!(passed >= 58, "{passed} of 60");
}

/// F/Q is the width at 1/sqrt(2) of the height of the curve, whatever is in series.
#[test]
fn width_of_a_peak() {
    // R + (30 mohm + 100 nH) beside 1 uF; the crossings from a scan of the closed form
    let z = |r: f64| {
        move |f: f64| {
            add(
                c(r, 0.0),
                par(c(0.03, TAU * f * 1e-7), rlc(f, 0.0, 0.0, 1e-6)),
            )
        }
    };
    let width = |r: f64| {
        let z = z(r);
        let (fp, zp) = peak_of(z, 3e5, 8e5);
        let level = zp / std::f64::consts::SQRT_2;
        let find = |mut a: f64, mut b: f64| {
            for _ in 0..80 {
                let m = 0.5 * (a + b);
                if abs(z(m)) > level {
                    a = m;
                } else {
                    b = m;
                }
            }
            b
        };
        fp / (find(fp, 1.2 * fp) - find(fp, fp / 1.2))
    };
    near(width(2.5), 8.373, 1e-3);
    for r in [0.0, 1.0, 2.5, 5.0] {
        for n in [10.0, 40.0, 300.0, 2000.0] {
            let got = run(&grid(1e5, 3e6, n), z(r), None).peaks[0].q.unwrap();
            near(got, width(r), if n < 1000.0 { 0.02 } else { 0.005 });
        }
    }
    // 10 ohm in series: 13.33 ohm at the top, never below 9.43 ohm
    for n in [10.0, 300.0] {
        assert_eq!(run(&grid(1e5, 3e6, n), z(10.0), None).peaks[0].q, None);
    }
}

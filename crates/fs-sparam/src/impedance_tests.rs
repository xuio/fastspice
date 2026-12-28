#![allow(clippy::disallowed_methods)] // closed forms in std f64 (test only)

use super::*;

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

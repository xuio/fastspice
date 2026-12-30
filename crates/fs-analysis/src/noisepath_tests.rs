use super::*;

/// A trapezoid of period 1 us from its corners, with extra points at uneven places and a drift.
fn trapezoid(periods: usize, drift: f64) -> (Vec<f64>, Vec<f64>) {
    let corners = [(0.0, 0.0), (20e-9, 10.0), (300e-9, 10.0), (320e-9, 0.0)];
    let mut t = Vec::new();
    let mut y = Vec::new();
    for k in 0..periods {
        let start = k as f64 * 1e-6;
        let mut points = corners.to_vec();
        for m in 1..7 {
            points.push((20e-9 + 11e-9 * f64::from(m * m % 23), 10.0));
            points.push((320e-9 + 97e-9 * f64::from(m), 0.0));
        }
        points.sort_by(|a, b| a.0.total_cmp(&b.0));
        for (dt, v) in points {
            t.push(start + dt);
            y.push(v + drift * (start + dt));
        }
    }
    t.push(periods as f64 * 1e-6);
    y.push(drift * periods as f64 * 1e-6);
    (t, y)
}

/// The Fourier series of the trapezoid from the book: 2 A d sinc(n d) sinc(n tr / T), its middle at 160 ns.
fn series(n: f64) -> Phasor {
    let sinc = |x: f64| sin(PI * x) / (PI * x);
    let size = 2.0 * 10.0 * 0.3 * sinc(n * 0.3) * sinc(n * 0.02);
    let turn = -2.0 * PI * n * 0.16;
    Phasor::new(size * cos(turn), size * sin(turn))
}

#[test]
fn a_line_is_the_one_of_the_fourier_series() {
    let (t, y) = trapezoid(14, 0.0);
    let w = Window::last(&t, 1e-6, 10).unwrap();
    for n in [1.0, 2.0, 7.0, 24.0] {
        let (got, want) = (w.line(&y, n * 1e6), series(n));
        assert!(
            got.minus(want).size() < 1e-9 * 10.0,
            "{n}: {got:?} {want:?}"
        );
    }
}

#[test]
fn a_slow_drift_does_not_leak_into_a_line() {
    // 1 V in 10 periods; a plain window reads 2 / (2 pi n) = 45 mV of it per period at n = 7
    let (t, y) = trapezoid(12, 1e5);
    let w = Window::last(&t, 1e-6, 10).unwrap();
    let off = w.line(&y, 7e6).minus(series(7.0)).size();
    assert!(off < 1e-5, "{off}");
}

#[test]
fn a_window_needs_its_periods() {
    let (t, _) = trapezoid(5, 0.0);
    assert!(Window::last(&t, 1e-6, 5).is_some());
    assert!(Window::last(&t, 1e-6, 6).is_none());
    assert!(Window::last(&t, 1e-6, 1).is_none() && Window::last(&[], 1e-6, 2).is_none());
}

/// Uneven points over 4 periods of 1 us.
fn uneven() -> Vec<f64> {
    let mut t: Vec<f64> = (0..8000)
        .map(|k| 0.5e-9 * f64::from(k) + 0.2e-9 * sin(f64::from(k)))
        .collect();
    t[0] = 0.0;
    t.push(4e-6);
    t
}

#[test]
fn swing_is_the_rms_without_the_mean() {
    let t = uneven();
    let y: Vec<f64> = t.iter().map(|t| 24.0 + 3.0 * sin(2e6 * PI * t)).collect();
    let w = Window::last(&t, 1e-6, 3).unwrap();
    assert!((w.swing(&y) - 3.0 / sqrt(2.0)).abs() < 1e-4);
}

#[test]
fn a_part_that_always_conducts_is_linear_and_a_rectifier_is_not() {
    let t = uneven();
    let w = Window::last(&t, 1e-6, 3).unwrap();
    let phase = |t: f64| 2e6 * PI * t;
    let v: Vec<f64> = (t.iter())
        .map(|t| 0.7 + 0.01 * sin(phase(*t)) + 0.004 * cos(3.0 * phase(*t)))
        .collect();
    // 5 S and 100 nF, by hand
    let i: Vec<f64> = (t.iter().zip(&v))
        .map(|(t, v)| {
            let dv = 2e6 * PI * (0.01 * cos(phase(*t)) - 0.012 * sin(3.0 * phase(*t)));
            5.0 * (v - 0.7) + 1e-7 * dv + 0.4
        })
        .collect();
    let f = w.fit(&v, &i);
    assert!(
        (f.g - 5.0).abs() < 1e-3 && (f.c - 1e-7).abs() < 1e-11,
        "{f:?}"
    );
    assert!(f.linear());
    let half: Vec<f64> = t.iter().map(|t| fmax(sin(phase(*t)), 0.0)).collect();
    let full: Vec<f64> = t.iter().map(|t| sin(phase(*t))).collect();
    // half a sine: g = 1/2 explains (1/8) of (1/4 - 1/pi^2)
    let f = w.fit(&full, &half);
    let rest = 1.0 - 0.125 / (0.25 - 1.0 / (PI * PI));
    assert!((f.rest - rest).abs() < 1e-3 && !f.linear(), "{f:?} {rest}");
    // no current at all: no part
    let f = w.fit(&full, &vec![0.3; t.len()]);
    assert!(f.linear() && f.g == 0.0 && f.c == 0.0);
    // a switch between 24 V and a load of 50 ohm: the line of the load, and no part of the board
    let of = |k: f64| -> Vec<f64> { full.iter().map(|v| 0.3 + k * v).collect() };
    let f = w.fit(&full, &of(-0.02));
    assert!(f.rest < 1e-9 && !f.linear(), "{f:?}");
    assert!(w.fit(&full, &of(0.02)).linear());
}

#[test]
fn shares_add_up_and_one_source_can_cancel_another() {
    // 3 and -1 make 2; the third stands across
    let alone = [
        Phasor::new(3.0, 0.0),
        Phasor::new(-1.0, 0.0),
        Phasor::new(0.0, 0.2),
    ];
    let s = split(&alone, Phasor::new(2.0, 0.2));
    assert!(s.holds() && s.error_db < 1e-12);
    assert!((s.shares.iter().map(|x| x.share).sum::<f64>() - 1.0).abs() < 1e-12);
    assert!(s.shares[1].share < 0.0 && s.shares[1].without_db > 3.0);
    // without the first: abs(-1 + 0.2j) against abs(2 + 0.2j)
    let want = 10.0 * log10(1.04 / 4.04);
    assert!((s.shares[0].without_db - want).abs() < 1e-9);
}

#[test]
fn a_sum_that_misses_the_line_does_not_hold() {
    let line = Phasor::new(0.0, 1.0);
    let limit = fs_libm::pow(10.0, LIMIT_DB / 20.0) - 1.0;
    let at = |e: f64| split(&[Phasor::new(e, 1.0)], line);
    assert!(at(limit * 0.999).holds() && !at(limit * 1.001).holds());
    // the same size with another phase is another line
    assert!(!split(&[Phasor::new(1.0, 0.0)], line).holds());
    assert!(!split(&[Phasor::default()], line).holds());
    assert!(!split(&[], line).holds());
    assert!(!split(&[line], Phasor::default()).holds());
    assert!(!split(&[Phasor::new(f64::NAN, 0.0)], line).holds());
}

#[test]
fn a_silent_source_behind_a_diode_is_found() {
    let uv = |db: f64| fs_libm::pow(10.0, db / 20.0);
    // bridge rectifier with a pulsed load, 200 kHz (dBuV): switching the load off really takes 17 dB away
    let load = passed_on(&[uv(82.9), uv(81.4)], &[uv(58.3), 0.0], uv(69.5));
    assert_eq!(load, Some(1));
    // flyback, 1 MHz: the switch shows, so the output diode does not hide it
    assert_eq!(passed_on(&[uv(70.4)], &[uv(68.2)], uv(56.7)), None);
    // the diodes do nothing at this line
    assert_eq!(passed_on(&[uv(30.0)], &[0.0], uv(60.0)), None);
    assert!(matters(0.123, 1.0) && !matters(0.122, 1.0));
}

#[test]
fn the_way_takes_the_parts_that_matter() {
    // 1 -coil- 2 -coil- 3 -ammeter- 4, a capacitor from 2 to ground, a resistor of no use beside the coils
    let e = |a, b, open| Edge { ends: [a, b], open };
    let edges = [
        e(1, 2, 0.02),
        e(2, 0, 80.0),
        e(1, 3, 0.999),
        e(3, 2, 0.05),
        e(4, 3, 0.0),
    ];
    assert_eq!(way(&edges, &[1], 4), Some(vec![0, 3, 4]));
    // opened, the capacitor lets more through: it is on no way
    assert_eq!(way(&edges, &[1], 0), None);
    assert_eq!(way(&edges, &[4], 4), None);
    assert_eq!(way(&[], &[1], 4), None);
}

#[test]
fn near_does_not_go_through_ground() {
    // snubber 1-2-0, coil 1-3, load 3-0, far part 4-0 and 3-5
    let ends = [[1, 2], [2, 0], [1, 3], [3, 0], [4, 0], [3, 5], [5, 6]];
    assert_eq!(near(&ends, &[1, 0], 0, 2), vec![0, 2, 1, 3, 5]);
    assert_eq!(near(&ends, &[1], 0, 1), vec![0, 2]);
}

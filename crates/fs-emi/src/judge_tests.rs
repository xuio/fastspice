//! Boards over a limit that once passed (to). The right values are closed forms.

use crate::analyze::{Measurement, Options, Verdict, measure};
use crate::judge::{Found, Judge};
use crate::limits::{FinalRow, LimitClass, dbu_of_peak};
use crate::rx::{BAND_A, BAND_B, BAND_C, Band, Receiver, Record, periodic_record};
use std::f64::consts::{PI, SQRT_2};

/// Peak of a sine of `db` dBuV (rms).
fn peak(db: f64) -> f64 {
    SQRT_2 * 1e-6 * fs_libm::pow(10.0, db / 20.0)
}

/// Tones (Hz, dBuV) from 0 to `t` s, `n` even steps.
fn tones(list: &[(f64, f64)], t: f64, n: usize) -> (Vec<f64>, Vec<f64>) {
    let x: Vec<f64> = (0..=n).map(|i| i as f64 * t / n as f64).collect();
    let y = (x.iter())
        .map(|t| {
            (list.iter())
                .map(|(f, db)| peak(*db) * fs_libm::sin(2.0 * PI * f * t))
                .sum()
        })
        .collect();
    (x, y)
}

fn whole() -> Options {
    Options {
        periods: Some(1),
        ..Options::default()
    }
}

fn of(x: &[f64], y: &[f64], o: &Options) -> Measurement {
    measure(x, y, x[0], x[x.len() - 1], o, true)
}

fn average(x: &[f64], y: &[f64], f: f64) -> f64 {
    let t = x[x.len() - 1];
    let mut rx = Receiver::new(
        &periodic_record(x, y, 0.0, t, BAND_B.fmax(), 1 << 21),
        BAND_B,
    );
    dbu_of_peak(rx.as_mut().unwrap().read(f, false).av)
}

fn smaller(a: f64, b: f64) -> f64 {
    if a < b { a } else { b }
}

/// A tone above half the rate of the receiver's record must not reach a reading. The
/// record of 1 ms has 131072 points; images of 1 MHz lie 1 MHz beside every multiple of
/// 131.072 MHz.
#[test]
fn a_tone_above_the_band_stays_there() {
    let n = 1 << 20;
    for f in [
        130.072e6, 132.072e6, 261.144e6, 263.144e6, 392.216e6, 394.216e6,
    ] {
        let (x, both) = tones(&[(1e6, 60.0), (f, 60.0)], 1e-3, n);
        let a = average(&x, &both, 1e6);
        assert!((a - 60.0).abs() < 0.01, "{f}: {a}");
        let (x, high) = tones(&[(f, 60.0)], 1e-3, n);
        let a = average(&x, &high, 1e6);
        assert!(a < -30.0, "{f} alone: {a}");
    }
    let (x, y) = tones(&[(1e6, 60.0), (130.072e6, 60.0)], 1e-3, 1 << 19);
    let m = of(&x, &y, &Options::default());
    assert_eq!(m.verdict, Some(Verdict::Fail), "{:?}", m.notices);
    let worst = m.rows.iter().map(|r| r.row.margin()).fold(0.0, smaller);
    assert!((worst + 14.0).abs() < 0.05, "{worst}");
}

/// The same with uneven steps: the means are exact for straight lines whatever the spacing.
#[test]
fn uneven_steps_do_not_fold() {
    let n = 1 << 19;
    let x: Vec<f64> = (0..=n)
        .map(|i| (i as f64 + if i % 3 == 1 { 0.3 } else { 0.0 }) * 1e-3 / n as f64)
        .collect();
    let y = |f: f64| -> Vec<f64> {
        (x.iter())
            .map(|t| peak(60.0) * fs_libm::sin(2.0 * PI * f * t))
            .collect()
    };
    let a = average(&x, &y(1e6), 1e6);
    assert!((a - 60.0).abs() < 0.01, "{a}");
    // uneven sampling itself leaves a little of a tone this close to the point rate
    let a = average(&x, &y(130.072e6), 1e6);
    assert!(a < 0.0, "{a}");
}

/// 63 dBuV at 500 kHz, where the average limit of class A steps from 66 down to 60: 3 dB over it
/// The points of the scan beside it are at 496.5 and 501 kHz.
#[test]
fn a_line_on_a_limit_step() {
    let (x, y) = tones(&[(500e3, 63.0)], 1e-3, 1 << 17);
    for o in [Options::default(), whole()] {
        let o = Options {
            limits: Some(LimitClass::Cispr32A),
            ..o
        };
        let m = of(&x, &y, &o);
        assert_eq!(m.verdict, Some(Verdict::Fail));
        let worst = m.rows.iter().map(|r| r.row.margin()).fold(9.0, smaller);
        assert!((worst + 3.0).abs() < 0.02, "{worst}");
    }
}

/// 10 us of 1.5 MHz at 90 dBuV, once per millisecond. The Gaussian filter is positive in time, so
/// the average is that of the burst: 90 + 20 log10(0.01) = 50 dBuV, 4 dB over the limit, wherever
/// the burst lies in the period.
#[test]
fn a_burst_reads_the_same_everywhere() {
    let n = 1 << 17;
    let burst = |at: f64| -> (Vec<f64>, Vec<f64>) {
        let (x, _) = tones(&[], 1e-3, n);
        let y = (x.iter())
            .map(|t| {
                if (at..at + 10e-6).contains(t) {
                    peak(90.0) * fs_libm::sin(2.0 * PI * 1.5e6 * (t - at))
                } else {
                    0.0
                }
            })
            .collect();
        (x, y)
    };
    for at in [0.0, 5e-6, 500e-6, 985e-6] {
        let (x, y) = burst(at);
        let a = average(&x, &y, 1.5e6);
        assert!((a - 50.0).abs() < 0.02, "{at}: {a}");
        assert_eq!(of(&x, &y, &whole()).verdict, Some(Verdict::Fail), "{at}");
    }
    // nobody says that the window is one period
    let (x, y) = burst(5e-6);
    let m = of(&x, &y, &Options::default());
    assert_eq!(m.verdict, Some(Verdict::Incomplete), "{:?}", m.rows);
    let said = |w: &str| m.notices.iter().any(|n| n.contains(w));
    assert!(said("faded") && said("--period"), "{:?}", m.notices);
    let (x, y) = burst(500e-6);
    let m = of(&x, &y, &Options::default());
    assert_eq!(m.verdict, Some(Verdict::Fail));
}

/// 29.5 MHz in steps of 16 ns: the straight lines take 40 log10(sinc(0.472)) = -6.91 dB.
#[test]
fn a_tone_near_the_end_of_the_resolved_range() {
    let n = 64000;
    let f = 29.5e6;
    let at = |db: f64| tones(&[(f, db)], 1.024e-3, n);
    let (x, y) = at(51.0);
    let a = average(&x, &y, f);
    assert!((a - 51.0).abs() < 0.01, "{a}");
    assert_eq!(of(&x, &y, &whole()).verdict, Some(Verdict::Fail));
    // 10 dB below the limit: the integration of the run may have taken more
    let (x, y) = at(40.0);
    let m = of(&x, &y, &whole());
    assert_eq!(m.verdict, Some(Verdict::Incomplete));
    assert!(
        m.notices.iter().any(|n| n.contains("maxstep=")),
        "{:?}",
        m.notices
    );
    // far below it nothing is open
    let (x, y) = at(20.0);
    let m = of(&x, &y, &whole());
    assert_eq!(m.verdict, Some(Verdict::Pass), "{:?}", m.notices);
    // uneven steps cannot be given back: 51 dBuV reads 44, which is no pass
    let mut x = at(51.0).0;
    for t in x[1..n].iter_mut().step_by(2) {
        *t += 0.8e-9;
    }
    let y: Vec<f64> = (x.iter())
        .map(|t| peak(51.0) * fs_libm::sin(2.0 * PI * f * t))
        .collect();
    let m = of(&x, &y, &whole());
    assert_ne!(m.verdict, Some(Verdict::Pass));
}

/// The one line over the limit (46.3 against 46 dBuV) lies between two points of the
/// scan, where it reads 1.2 dB less than the twelve of 45.8 dBuV on them. How many rows are shown
/// does not matter.
#[test]
fn rows_do_not_decide() {
    let mut list = vec![(1.0025e6, 46.3)];
    // points of the scan: 150 kHz + k x 4.5 kHz
    list.extend((0..12).map(|k| (1.5e6 + 90e3 * f64::from(k), 45.8)));
    let (x, y) = tones(&list, 2e-3, 1 << 18);
    for rows in [1, 2, 6, 7, 20] {
        let m = of(&x, &y, &Options { rows, ..whole() });
        assert_eq!(m.verdict, Some(Verdict::Fail), "{rows}");
        assert!(m.rows.len() <= rows);
        assert!(m.rows.iter().any(|r| !r.row.pass), "{rows}: {:?}", m.rows);
    }
    // without it all pass
    let (x, y) = tones(&list[1..], 2e-3, 1 << 18);
    let m = of(&x, &y, &whole());
    assert_eq!(m.verdict, Some(Verdict::Pass), "{:?}", m.notices);
}

/// A step above half the bandwidth has holes; so have bands that do not touch.
#[test]
fn holes_in_the_scan() {
    let (x, y) = tones(&[(1e6, 20.0)], 1e-3, 1 << 17);
    let with = |step| {
        let o = Options { step, ..whole() };
        of(&x, &y, &o)
    };
    assert_eq!(with(None).verdict, Some(Verdict::Pass));
    assert_eq!(with(Some(4.5e3)).verdict, Some(Verdict::Pass));
    for step in [5e3, 30e6] {
        let m = with(Some(step));
        assert_eq!(m.verdict, Some(Verdict::Incomplete), "{step}");
        assert!(m.notices.iter().any(|n| n.contains("scan step")));
    }
    // band B is missing between A and C
    let n = 1 << 22;
    let (x, y) = tones(&[(1e6, 20.0)], 25e-3, n);
    let o = Options {
        bands: Some(vec![BAND_A, BAND_C]),
        max_record: 1 << 24,
        limits: LimitClass::parse("iec61000-6-3"),
        ..whole()
    };
    assert_eq!(of(&x, &y, &o).verdict, Some(Verdict::Incomplete));
}

/// One detector says nothing about the limit of the other, except a quasi-peak below the
/// average limit: 46.5 dBuV at 1 MHz are over the average limit of 46, 45 are not.
#[test]
fn one_detector_alone() {
    let verdict = |db: f64, qp: bool, av: bool| {
        let (x, y) = tones(&[(1e6, db)], 1e-3, 1 << 17);
        let mut o = whole();
        (o.det.qp, o.det.av) = (qp, av);
        of(&x, &y, &o).verdict.unwrap()
    };
    assert_eq!(verdict(46.5, true, true), Verdict::Fail);
    assert_eq!(verdict(46.5, true, false), Verdict::Incomplete);
    assert_eq!(verdict(45.0, true, false), Verdict::Pass);
    assert_eq!(verdict(45.0, false, true), Verdict::Incomplete);
    assert_eq!(verdict(46.5, false, true), Verdict::Fail);
}

/// A trace with a value that is no number does not pass.
#[test]
fn a_value_that_is_none() {
    let (x, mut y) = tones(&[(1e6, 20.0)], 1e-3, 1 << 17);
    y[5000] = f64::NAN;
    let m = of(&x, &y, &whole());
    assert_eq!(m.verdict, Some(Verdict::Incomplete));
    assert!(m.notices.iter().any(|n| n.contains("no number")));
}

/// A band of its own around `f` with the detectors of `b`: a short record.
fn around(b: Band, f: f64) -> Band {
    Band {
        f0: f - 8.0 * b.rbw,
        f1: f + 8.0 * b.rbw,
        ..b
    }
}

/// The input `y(t)` over `t` s, for a receiver of band `b`.
fn window(y: &dyn Fn(f64) -> f64, t: f64, b: &Band) -> Record {
    let n = (6.0 * b.f1 * t).ceil();
    let x: Vec<f64> = (0..=n as usize).map(|i| i as f64 * t / n).collect();
    let y: Vec<f64> = x.iter().map(|x| y(*x)).collect();
    periodic_record(&x, &y, 0.0, t, b.fmax(), 1 << 21)
}

/// The average at `f` when the ends of the window are joined.
fn ring_average(y: &dyn Fn(f64) -> f64, t: f64, (b, f): (Band, f64)) -> f64 {
    let b = around(b, f);
    let mut rx = Receiver::new(&window(y, t, &b), b).unwrap();
    dbu_of_peak(rx.read(f, false).av)
}

/// `y(t)` over `t` s around `f` against an average limit of `limit` dBuV; `periods` as somebody
/// says. The quasi-peak has no part in it.
fn against(
    y: &dyn Fn(f64) -> f64,
    t: f64,
    (b, f): (Band, f64),
    limit: f64,
    periods: Option<usize>,
) -> Found {
    let b = around(b, f);
    let ring = window(y, t, &b);
    let mut rx = match periods {
        Some(n) => Receiver::new(&ring, b).unwrap().repeats(ring, n),
        None => {
            let faded = ring.faded();
            Receiver::new(&faded, b).unwrap().alone(&faded)
        }
    };
    let judge = Judge {
        // 46 dBuV from 0.5 to 5 MHz, 50 up to 30 MHz
        limits: LimitClass::Cispr32B,
        qp: false,
        av: true,
        add: &|f| Some(if f < 5e6 { 46.0 } else { 50.0 } - limit),
        low: &|_| 0.0,
        range: (b.f0, b.f1),
        threads: 1,
    };
    assert!(b.f0 > 0.5e6 && (b.f1 < 5e6 || b.f0 > 5e6));
    judge.search(&mut rx, &[])
}

/// A steady line in a window that it does not fit reads what it is: 46.24 dBuV against 46,
/// the window swept over a whole cycle of the line at 5, 7 and 20 / RBW, with the bandwidths of all
/// bands. In the ring a jump by half a cycle leaves |erf(pi t / sqrt(4 ln 2))| of the line, t in
/// 1 / RBW from the joint: 2 sqrt(4 ln 2) / pi^1.5 = 0.598 / RBW of the window are missing, 1.1 dB
/// at 5 / RBW.
#[test]
fn a_line_that_does_not_fit_the_window() {
    // the limits are between 0.15 and 30 MHz: the narrow and the wide filter are moved there
    for (b, f, lengths) in [
        (BAND_B, 1.73405e6, &[5.0, 7.0, 20.0][..]),
        (BAND_A, 0.61e6, &[5.0]),
        (BAND_C, 25.03e6, &[5.0]),
    ] {
        for &length in lengths {
            for k in 0..8 {
                // whole cycles of the line and k eighths
                let t = ((length / b.rbw * f).ceil() + f64::from(k) / 8.0) / f;
                let y = |x: f64| peak(46.24) * fs_libm::sin(2.0 * PI * f * x);
                let at = format!("band {} {length} / RBW, {k} / 8", b.id);
                let found = against(&y, t, (b, f), 46.0, None);
                let w = found.worst.unwrap();
                let av = |w: FinalRow| w.av.unwrap() - if f < 5e6 { 0.0 } else { 4.0 };
                assert!((av(w) - 46.24).abs() < 0.02, "{at}: {w:?}");
                assert!(!w.pass, "{at}: {w:?}");
                // somebody says that 5 periods fit: not true, and the line is steady
                let found = against(&y, t, (b, f), 46.0, Some(5));
                let w = found.worst.unwrap();
                assert!((av(w) - 46.24).abs() < 0.05, "{at}: {w:?}");
                assert!(!w.pass, "{at}: {w:?}");
                // one period: it could be true, but it is no pass
                let found = against(&y, t, (b, f), 46.0, Some(1));
                assert!(found.fails() || found.open.is_some(), "{at}: {found:?}");
                // the same line 1 dB lower is a pass, whatever is said
                for said in [None, Some(1), Some(5)] {
                    let found = against(&y, t, (b, f), 47.24, said);
                    assert!(!found.fails() && found.open.is_none(), "{at}: {found:?}");
                }
            }
            let t = ((length / b.rbw * f).ceil() + 0.5) / f;
            let y = |x: f64| peak(46.24) * fs_libm::sin(2.0 * PI * f * x);
            let ring = 46.24 - ring_average(&y, t, (b, f));
            let want = -20.0 * fs_libm::log10(1.0 - 0.598_064 * b.rbw.recip() / t);
            assert!((ring - want).abs() < 0.01, "{length}: {ring} {want}");
        }
    }
}

/// Two steady lines closer than the bandwidth: their average is the mean of
/// |1 + a e^jx|, less the filter. Where the window holds two of their beats, no window lets them
/// pass 0.3 dB over the limit.
#[test]
fn two_lines_that_beat() {
    let (b, f) = (BAND_B, 1.73405e6);
    for (length, apart, a) in [
        (5.0, 0.5, 1.0),
        (5.0, 0.7, 0.4),
        (7.0, 0.4, 1.0),
        (7.0, 0.55, 0.4),
        (20.0, 0.15, 1.0),
        (20.0, 0.4, 0.4),
    ] {
        let (n, half) = (4096, 0.5 * apart * b.rbw);
        let mean = (0..n)
            .map(|i| {
                let (s, c) = fs_libm::sincos(2.0 * PI * f64::from(i) / f64::from(n));
                fs_libm::hypot(1.0 + a * c, a * s)
            })
            .sum::<f64>()
            / f64::from(n);
        // both lines are half their distance beside the middle: 0.5^((2 half / RBW)^2)
        let mean = mean * fs_libm::exp(-std::f64::consts::LN_2 * apart * apart);
        for k in 0..12 {
            let t = (length / b.rbw * f + f64::from(k) * 0.23) / f;
            let turn = 0.9 * f64::from(k);
            let y = |x: f64| {
                peak(46.3) / mean
                    * (fs_libm::sin(2.0 * PI * (f - half) * x)
                        + a * fs_libm::sin(2.0 * PI * (f + half) * x + turn))
            };
            for said in [None, Some(5)] {
                let found = against(&y, t, (b, f), 46.0, said);
                let at = format!("{length} {apart} {a} {k} {said:?}");
                assert!(found.fails() || found.open.is_some(), "{at}: {found:?}");
                // 3 dB below the limit is no fail, wherever the window begins
                let found = against(&y, t, (b, f), 49.3, said);
                assert!(!found.fails(), "{at}: {found:?}");
            }
        }
    }
}

/// What really repeats is read by the ring, and nothing is in doubt: half of a period on,
/// in one part anywhere, 0.3 dB below the limit: one period and three of them.
#[test]
fn a_burst_that_repeats_is_no_doubt() {
    let (b, f) = (BAND_B, 1.73405e6);
    for periods in [1, 3] {
        let period = 20.0 / b.rbw / f64::from(periods);
        for k in 0..8 {
            let from = f64::from(k) / 8.0;
            let y = |x: f64| {
                let at = x / period - from;
                let at = at - at.floor();
                if at < 0.5 {
                    peak(46.0 - 0.3 + 6.0206) * fs_libm::sin(2.0 * PI * f * at * period)
                } else {
                    0.0
                }
            };
            let t = period * f64::from(periods);
            let found = against(&y, t, (b, f), 46.0, Some(periods as usize));
            let at = format!("{periods} periods, from {from}: {found:?}");
            assert!(!found.fails() && found.open.is_none(), "{at}");
            let av = found.worst.unwrap().av.unwrap();
            if periods == 1 {
                // the on time is 10 / RBW long: the filter only smooths its ends
                assert!((av - 45.7).abs() < 0.1, "{at}");
            }
        }
    }
}

/// What to multiply `y` with to have an average of `db` dBuV at `f` over `t` s, a multiple of all that
/// repeats in it.
fn scaled(y: &dyn Fn(f64) -> f64, t: f64, (b, f): (Band, f64), db: f64) -> f64 {
    let b = around(b, f);
    let rec = window(y, t, &b).faded();
    let av = Receiver::new(&rec, b)
        .unwrap()
        .alone(&rec)
        .read(f, false)
        .av;
    peak(db) / av
}

/// Two lines so close that the window shows a part of their beat only: 46.3 dBuV are never a
/// pass without a word, whatever part it is; up to 5 windows it is no pass at all. The same with a
/// third line, whose fast beat swings the envelope many times, and with a burst that repeats fast.
#[test]
fn a_part_of_a_slow_beat() {
    let (b, f) = (BAND_B, 1.73405e6);
    let line = |f: f64, x: f64| fs_libm::sin(2.0 * PI * f * x);
    let mut hidden = 0;
    for length in [5.0, 7.0, 20.0] {
        let t = length / b.rbw;
        for (beats, a) in [
            (0.8, 0.9),
            (0.5, 0.5),
            (0.25, 1.0),
            (0.21, 0.3),
            (0.1, 0.8),
            (0.055, 0.4),
        ] {
            let slow = beats / t;
            let two = |x: f64| line(f, x) + a * line(f + slow, x);
            // repeats 8 times in a window of 20 / RBW, not at all in the shorter ones
            let fast = 0.4 * b.rbw;
            let three = |x: f64| two(x) + 0.7 * line(f - fast, x);
            let burst = |x: f64| {
                let at = x * fast - (x * fast).floor();
                let on = if at < 0.5 {
                    1.0 - fs_libm::cos(4.0 * PI * at)
                } else {
                    0.0
                };
                on * two(x)
            };
            let all: [(&str, &dyn Fn(f64) -> f64); 3] =
                [("two", &two), ("three", &three), ("burst", &burst)];
            for (name, y) in all {
                if name != "two" && length < 20.0 {
                    continue;
                }
                let long = ((4.0 / slow) * fast).round() / fast;
                let size = scaled(y, long, (b, f), 46.3);
                for k in 0..6 {
                    let from = f64::from(k) / 6.0 / slow;
                    let found = against(&|x| size * y(x + from), t, (b, f), 46.0, None);
                    let at = format!("{name} {length} {beats} {a} {k}: {found:?}");
                    let doubt = found.fails() || found.open.is_some() || found.slow.is_some();
                    assert!(doubt || (beats < 0.2 && found.hint.is_some()), "{at}");
                    hidden += usize::from(!found.fails() && found.open.is_none());
                }
            }
        }
    }
    // without the look for slow beats these were passes
    assert!(hidden > 40, "{hidden}");
}

/// What is steady is in no doubt, 0.3 dB below the limit: a line at any place of the filter
/// beside others, a beat and a burst that repeat inside the window.
#[test]
fn nothing_slow_is_no_doubt() {
    let (b, f) = (BAND_B, 1.73405e6);
    let line = |f: f64, x: f64| fs_libm::sin(2.0 * PI * f * x);
    for length in [5.0, 7.0, 20.0, 45.0] {
        let t = length / b.rbw;
        // harmonics of a converter, the next ones 30 dB higher
        let comb = |x: f64| line(f, x) + 30.0 * (line(f - 100e3, x) + line(f + 100e3, x));
        for (name, y) in [
            ("line", &line as &dyn Fn(f64, f64) -> f64),
            ("comb", &|_, x| comb(x)),
        ] {
            let y = |x: f64| y(f, x);
            let size = scaled(&y, 40.0 / b.rbw, (b, f), 45.7);
            let found = against(&|x| size * y(x), t, (b, f), 46.0, None);
            let at = format!("{name} {length}: {found:?}");
            assert!(!found.fails() && found.open.is_none(), "{at}");
            assert!(found.slow.is_none() && found.hint.is_none(), "{at}");
        }
    }
    for (length, times) in [(20.0, 3.3), (20.0, 5.7), (45.0, 9.1), (45.0, 15.3)] {
        let t = length / b.rbw;
        let rate = times / t;
        let beat = |x: f64| line(f, x) + 0.6 * line(f + rate, x);
        let burst = |x: f64| {
            let at = x * rate - (x * rate).floor();
            let on = if at < 0.4 {
                1.0 - fs_libm::cos(5.0 * PI * at)
            } else {
                0.0
            };
            on * line(f, x)
        };
        for (name, y) in [("beat", &beat as &dyn Fn(f64) -> f64), ("burst", &burst)] {
            // 1.5 dB below: a part of the window that holds no whole number of them reads more
            let size = scaled(y, 40.0 / rate, (b, f), 44.5);
            let found = against(&|x| size * y(x), t, (b, f), 46.0, None);
            let at = format!("{name} {length} {times}: {found:?}");
            assert!(!found.fails() && found.slow.is_none(), "{at}");
            // a window with 3.3 bursts reads 1.4 dB more than all of them: that a part of the
            // repetition is missing is said then, and stands before the notice
            assert!(found.hint.is_none() || found.open.is_some(), "{at}");
        }
    }
}

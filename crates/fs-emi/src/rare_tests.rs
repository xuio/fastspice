//! An event that comes less often than the window is long, against the pulse response of CISPR
//! 16-1-1, against closed forms, and against the same signal over the whole time.

use crate::detect_tests::{AREAS, PULSES};
use crate::limits::dbu_of_peak;
use crate::rare::{Unrest, shortest, unrest};
use crate::rx::*;
use std::f64::consts::{E, PI};

fn db(x: f64) -> f64 {
    20.0 * fs_libm::log10(x)
}

/// The receiver on `window` s of the signal `y`, which comes every `every` s.
fn receiver(b: &Band, window: f64, every: f64, y: impl Fn(f64) -> f64) -> Option<Receiver> {
    let fc = 5.0 * b.rbw;
    let b = Band {
        f0: fc,
        f1: fc,
        ..*b
    };
    let n = 1 << 14;
    let rec = Record {
        sig: (0..n).map(|i| y(i as f64 / n as f64 * window)).collect(),
        period: window,
        gain: 1.0,
    };
    Receiver::new(&rec.faded(), b)?.every(every)
}

/// ONE pulse in a short window and nothing else, every 1 / rate, down to a single one: the table of
/// the standard.
#[test]
fn one_pulse_reads_as_the_table_says() {
    for (i, (b, at, rows)) in PULSES.iter().enumerate() {
        let window = 1.2 * shortest(b);
        let read = |every: f64| {
            let width = window / (1 << 14) as f64;
            let pulse = |t: f64| f64::from((t / width).round() == 8192.0) * AREAS[i] / width;
            let mut rx = receiver(b, window, every, pulse).unwrap();
            dbu_of_peak(rx.read(5.0 * b.rbw, true).qp)
        };
        // the reference rate is too fast for a short window in band A
        let r0 = if 1.0 / at > window {
            read(1.0 / at)
        } else {
            66.0
        };
        assert!((r0 - 66.0).abs() < 1.5, "band {}: {r0}", b.id);
        for &(rate, want, tol) in rows.iter().filter(|r| r.0 * window < 1.0) {
            let x = read(if rate > 0.0 { 1.0 / rate } else { 1e3 }) - r0;
            assert!((x - want).abs() < tol, "band {} {rate} Hz: {x}", b.id);
        }
    }
}

/// A tone that is on for `on` s every T: the average is its share of the time while the needle
/// cannot follow, and e^-1 on / tm (the highest indication of two lags after one short pulse) when
/// it comes once.
#[test]
fn a_gated_tone_in_closed_form() {
    let (b, on) = (BAND_B, 1e-3);
    let fc = 5.0 * b.rbw;
    let tone = |t: f64| f64::from((1e-3..1e-3 + on).contains(&t)) * fs_libm::sin(2.0 * PI * fc * t);
    let av = |every: f64| {
        let mut rx = receiver(&b, 4e-3, every, tone).unwrap();
        db(rx.read(fc, false).av)
    };
    assert!((av(5e-3) - db(on / 5e-3)).abs() < 0.05, "{}", av(5e-3));
    assert!((av(20e-3) - db(on / 20e-3)).abs() < 0.05, "{}", av(20e-3));
    assert!((av(1e3) - db(on / b.tm / E)).abs() < 0.05, "{}", av(1e3));
}

/// The rest goes on as one level: the same readings as from the whole time T, which the receiver
/// takes as one period, with a rest that is steady and one that is made of two lines.
#[test]
fn the_rest_goes_on_as_in_the_long_window() {
    let b = BAND_B;
    let fc = 5.0 * b.rbw;
    let sin = |f: f64, t: f64| fs_libm::sin(2.0 * PI * f * t);
    let every = 24e-3;
    for beat in [0.0, 0.05] {
        let y = |t: f64| {
            let on = if (1e-3..1.5e-3).contains(&t) {
                1.0
            } else {
                0.1
            };
            on * sin(fc, t) + beat * sin(fc + 5e3, t)
        };
        let short = receiver(&b, 4e-3, every, y).unwrap().read(fc, true);
        let n = 1 << 16;
        let long = Record {
            sig: (0..n).map(|i| y(i as f64 / n as f64 * every)).collect(),
            period: every,
            gain: 1.0,
        };
        let band = Band {
            f0: fc,
            f1: fc,
            ..b
        };
        let mut long = Receiver::new(&long, band).unwrap().with_qp(QpModel::Diode);
        let long = long.read(fc, true);
        let (q, a) = (db(short.qp / long.qp), db(short.av / long.av));
        assert!(q.abs() < 0.1 && a.abs() < 0.1, "beat {beat}: {q} {a}");
    }
}

/// The two checks, and the ends of the window that no detector reads.
#[test]
fn a_window_without_a_rest() {
    let fc = 5.0 * BAND_B.rbw;
    let find = |of: &dyn Fn(f64) -> f64| {
        let tone = |t: f64| of(t) * fs_libm::sin(2.0 * PI * fc * t);
        let mut rx = receiver(&BAND_B, 4e-3, 0.1, tone).unwrap();
        // the limit: 0.02
        unrest(&mut rx, &[fc], &|_| Some(dbu_of_peak(0.02))).map(|x| x.1)
    };
    let on = |a: f64, b: f64, t: f64| f64::from((a..b).contains(&t));
    assert_eq!(find(&|t| 0.1 + on(1e-3, 2e-3, t)), None);
    assert_eq!(find(&|t| on(1e-3, 2e-3, t)), None);
    // no way back; begins inside
    assert_eq!(find(&|t| 0.1 + on(1e-3, 1.0, t)), Some(Unrest::Start));
    assert_eq!(find(&|t| on(0.0, 1e-3, t)), Some(Unrest::Start));
    let slow = |t: f64| 0.1 + on(1e-3, 1.0, t) * fs_libm::exp(-(t - 1e-3) / 1e-3);
    assert_eq!(find(&slow), Some(Unrest::End));
    assert_eq!(find(&|t| on(3.92e-3, 1.0, t)), Some(Unrest::Outside));
    // far below the limit nothing of this matters
    assert_eq!(find(&|t| 1e-4 * on(1e-3, 1.0, t)), None);
}

/// Too short a window, and one that is not shorter than the time between the events.
#[test]
fn refused_windows() {
    let w = shortest(&BAND_B);
    assert!((w - 1.267e-3).abs() < 1e-5, "{w}");
    assert!(receiver(&BAND_B, 0.99 * w, 1.0, |_| 1.0).is_none());
    assert!(receiver(&BAND_B, w, 1.0, |_| 1.0).is_some());
    assert!(receiver(&BAND_B, 2e-3, 2e-3, |_| 1.0).is_none());
}

/// The same bits on every machine and in the browser (D34): a fingerprint (FNV-1a).
#[test]
fn same_bits_everywhere() {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for (b, every) in [(BAND_A, 0.7), (BAND_B, 0.03), (BAND_C, 5.0)] {
        let window = 1.5 * shortest(&b);
        let fc = 5.0 * b.rbw;
        let y = |t: f64| {
            let on = if (0.3..0.5).contains(&(t / window)) {
                1.0
            } else {
                0.1
            };
            on * fs_libm::sin(2.0 * PI * fc * t)
        };
        let mut rx = receiver(&b, window, every, y).unwrap();
        let (r, m, x) = (
            rx.read(fc, true),
            rx.range(fc).unwrap(),
            rx.rest(fc).unwrap(),
        );
        for v in [
            r.qp,
            r.av,
            r.reach,
            m.slow[0],
            x.start,
            x.halves[1],
            x.outside,
        ] {
            for b in v.to_bits().to_le_bytes() {
                hash = (hash ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
            }
        }
    }
    assert_eq!(hash, 0x7ef8_34fc_c46a_d824, "{hash:#018x}");
}

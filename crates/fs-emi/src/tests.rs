//! Ports of web/playground/src/viewer/emc.test.ts (same cases and tolerances) plus the
//! resolution check and verdict.

use crate::analyze::{Options, UNEVEN, Verdict, droop, measure, resolution, step_for};
use crate::limits::{FinalRow, LimitClass, Retuned, dbu_of_peak, final_table, limit_at};
use crate::rx::{BAND_B, Band, Receiver, Record, receiver_at, scan_freqs};
use std::f64::consts::{PI, SQRT_2};

const B: LimitClass = LimitClass::Cispr32B;
const A: LimitClass = LimitClass::Cispr32A;

fn near(a: f64, b: f64, tol: f64, what: &str) {
    assert!((a - b).abs() <= tol, "{what}: {a:.4} vs {b} (tol {tol})");
}

fn sin(x: f64) -> f64 {
    fs_libm::sin(x)
}

#[test]
fn limits_class_b_and_a() {
    let l = limit_at(B, 150e3).unwrap();
    assert_eq!((l.qp, l.avg), (66.0, Some(56.0)));
    let f499 = limit_at(B, 499e3).unwrap();
    near(
        f499.qp,
        56.0 + 10.0 * (1.0 - fs_libm::log10(499.0 / 150.0) / fs_libm::log10(500.0 / 150.0)),
        1e-9,
        "B QP 499k",
    );
    near(f499.qp, 56.0, 0.02, "B QP 499k ~56");
    near(f499.avg.unwrap(), 46.0, 0.02, "B AVG 499k ~46");
    near(
        limit_at(B, 274e3).unwrap().qp,
        61.0,
        0.05,
        "B QP log mid-point",
    );
    for (f, q, a) in [
        (500e3, 56.0, 46.0),
        (5e6, 56.0, 46.0),
        (5.01e6, 60.0, 50.0),
        (30e6, 60.0, 50.0),
    ] {
        let l = limit_at(B, f).unwrap();
        assert_eq!((l.qp, l.avg), (q, Some(a)), "B {f}");
    }
    assert!(limit_at(B, 149e3).is_none());
    assert!(limit_at(B, 30.1e6).is_none());
    for (f, q, a) in [
        (150e3, 79.0, 66.0),
        (499e3, 79.0, 66.0),
        (500e3, 73.0, 60.0),
        (30e6, 73.0, 60.0),
    ] {
        let l = limit_at(A, f).unwrap();
        assert_eq!((l.qp, l.avg), (q, Some(a)), "A {f}");
    }
    near(dbu_of_peak(SQRT_2 * 1e-3), 60.0, 1e-9, "1 mV RMS = 60 dBuV");
}

/// IEC 61000-6-3:2026 Table 4 below 150 kHz (QP only): the table points, the lower limit
/// at the 50 kHz break, linear-in-log-f values in between (reference values computed
/// independently), no AVG limit anywhere, nothing outside 9-150 kHz.
#[test]
fn limits_iec61000_6_3_lf() {
    let c = LimitClass::Iec61000_6_3Lf;
    assert_eq!(LimitClass::parse("IEC61000-6-3-LF"), Some(c));
    assert_eq!(c.id(), "iec61000-6-3-lf");
    assert_eq!(c.range(), (9e3, 150e3));
    assert!(!c.has_avg() && A.has_avg() && B.has_avg());
    let qp = |f: f64| limit_at(c, f).unwrap().qp;
    // table points (exact)
    assert_eq!(qp(9e3), 120.5);
    assert_eq!(qp(50e3), 104.0, "break: the lower limit applies");
    assert_eq!(qp(150e3), 80.0);
    near(qp(49_999.999), 110.0, 1e-6, "9-50 kHz segment end");
    near(qp(50_000.001), 104.0, 1e-6, "50-150 kHz segment start");
    // in between: L1 + (L2 - L1) log10(f / f1) / log10(f2 / f1)
    for (f, l) in [
        (20e3, 115.61060269654205),
        (30e3, 113.12787145222141),
        ((9e3f64 * 50e3).sqrt(), 115.25),
        ((50e3f64 * 150e3).sqrt(), 92.0),
        (100e3, 88.85768591428503),
    ] {
        near(qp(f), l, 1e-9, &format!("LF QP {f}"));
    }
    for f in [9e3, 20e3, 50e3, 100e3, 150e3] {
        assert_eq!(limit_at(c, f).unwrap().avg, None, "no AVG limit at {f}");
    }
    assert!(limit_at(c, 8.99e3).is_none());
    assert!(limit_at(c, 150.01e3).is_none());
    // the CISPR 32 classes start at 150 kHz: no overlap below
    assert!(limit_at(B, 100e3).is_none());
}

/// A final-table row of a class without AVG limits: AVG reading kept, no AVG limit or
/// margin, pass decided on QP alone (a huge AVG reading cannot fail it, a missing AVG limit
/// cannot pass a QP excess).
#[test]
fn final_table_without_avg_limit() {
    let c = LimitClass::Iec61000_6_3Lf;
    let f = [20e3, 30e3, 40e3, 100e3, 120e3];
    let qp = [90.0, 118.0, 90.0, 70.0, 60.0]; // 30 kHz over its ~113.1 dBuV limit
    let av = [200.0; 5];
    let t = final_table(&f, Some(&qp), Some(&av), c, 2, None);
    assert_eq!(t.len(), 2, "{t:?}");
    let r30 = t.iter().find(|r| r.f == 30e3).unwrap();
    assert!(!r30.pass);
    assert_eq!(
        (r30.av, r30.av_limit, r30.av_margin),
        (Some(200.0), None, None)
    );
    let ok = t.iter().find(|r| r.f != 30e3).unwrap();
    assert!(ok.pass, "{ok:?}");
    // AVG alone has nothing to compare with: no rows
    assert!(final_table(&f, None, Some(&av), c, 3, None).is_empty());
}

fn one(fc: f64) -> Band {
    Band {
        f0: fc,
        f1: fc,
        ..BAND_B
    }
}

/// One period T of a signal, sampled so that fc + 2.5 RBW is below Nyquist.
fn record(t: f64, fc: f64, f: impl Fn(f64) -> f64) -> Vec<f64> {
    let mut n = 256usize;
    while (n as f64) < t * 2.2 * (fc + 2.5 * BAND_B.rbw) {
        n <<= 1;
    }
    (0..n).map(|i| f((i as f64 * t) / n as f64)).collect()
}

fn scan(sig: &[f64], t: f64, b: Band, qp: bool) -> crate::rx::Scan {
    let rec = Record {
        sig: sig.to_vec(),
        period: t,
        gain: 1.0,
    };
    let mut rx = Receiver::new(&rec, b).unwrap();
    receiver_at(&mut rx, &scan_freqs(&b), qp)
}

#[test]
fn cw_sine_reads_its_rms_level_on_all_detectors() {
    let t = 1e-3;
    for fc in [150e3, 1e6, 10e6] {
        let a = 0.01; // 10 mV peak = 77 dBuV
        let s = record(t, fc, |x| a * sin(2.0 * PI * fc * x + 0.3));
        let r = scan(&s, t, one(fc), true);
        for (k, v) in [("pk", r.pk[0]), ("qp", r.qp[0]), ("av", r.av[0])] {
            near(
                dbu_of_peak(v),
                dbu_of_peak(a),
                0.05,
                &format!("CW {fc} {k}"),
            );
        }
        // 4.5 kHz (RBW/2) off tune: the Gaussian 9 kHz filter is 6 dB down
        let off = scan(&s, t, one(fc + 4.5e3), false);
        near(
            dbu_of_peak(off.pk[0]),
            dbu_of_peak(a) - 6.02,
            0.05,
            &format!("CW {fc} at RBW/2 off"),
        );
        assert!(off.qp.is_empty());
    }
}

/// QP reading (dBuV) of impulses of area `area` (Vs) repeating at `rate` Hz, tuned to fc.
fn pulse_qp(rate: f64, area: f64) -> f64 {
    let fc = 200e3;
    let t = 1.0 / rate;
    let mut s = record(t, fc, |_| 0.0);
    s[0] = area / (t / s.len() as f64);
    dbu_of_peak(scan(&s, t, one(fc), true).qp[0])
}

#[test]
fn qp_pulse_response_follows_cispr_16_1_1_band_b() {
    // absolute: 0.316 uVs at 100 Hz reads like a 66 dBuV sine, tolerance +-1.5 dB (CISPR 16-1-1)
    let r = pulse_qp(100.0, 0.316e-6);
    near(r, 66.0, 1.5, "0.316 uVs at 100 Hz");
    // relative pulse weighting, CISPR table (tolerance): 1000 Hz +4.5 (+-1), 20 Hz -6.5 (+-1);
    // 10 Hz and 2 Hz are pinned to the web model's measured -11.9 / -23.1 (+-0.3; CISPR -10 +-1.5
    // and -20.5 +-2: 0.4 / 0.6 dB beyond).
    near(pulse_qp(1000.0, 0.316e-6) - r, 4.5, 1.0, "1000 Hz");
    near(pulse_qp(20.0, 0.316e-6) - r, -6.5, 1.0, "20 Hz");
    near(pulse_qp(10.0, 0.316e-6) - r, -11.9, 0.3, "10 Hz");
    near(pulse_qp(2.0, 0.316e-6) - r, -23.1, 0.3, "2 Hz");
}

#[test]
fn final_table_lists_worst_local_peaks() {
    let mut f = vec![];
    let mut x = 100e3;
    while x <= 30e6 {
        f.push(x);
        x += 50e3;
    }
    let mut qp = vec![30.0; f.len()];
    let mut av = vec![20.0; f.len()];
    let at = |x: f64| f.iter().position(|y| (y - x).abs() < 1.0).unwrap();
    qp[at(100e3)] = 100.0; // below 150 kHz: no limit, never listed (the TS test used 120e3, off the grid: a no-op there)
    qp[at(1e6)] = 60.0; // plateau of 2 points, QP limit 56 -> -4
    qp[at(1.05e6)] = 60.0;
    av[at(1e6)] = 40.0;
    av[at(1.05e6)] = 40.0;
    qp[at(3e6)] = 50.0; // QP margin 6, AVG 48 vs 46 -> -2
    av[at(3e6)] = 48.0;
    qp[at(10e6)] = 55.0; // QP limit 60 -> 5
    av[at(10e6)] = 41.0; // AVG limit 50 -> 9
    let t2 = final_table(&f, Some(&qp), Some(&av), B, 2, None);
    let fp: Vec<(f64, bool)> = t2.iter().map(|r| (r.f, r.pass)).collect();
    assert_eq!(fp, vec![(1e6, false), (3e6, false)]);
    near(t2[0].qp_margin.unwrap(), -4.0, 1e-9, "1 MHz QP margin");
    near(t2[1].av_margin.unwrap(), -2.0, 1e-9, "3 MHz AVG margin");
    near(t2[1].qp_margin.unwrap(), 6.0, 1e-9, "3 MHz QP margin");
    let t3 = final_table(&f, Some(&qp), Some(&av), B, 3, None);
    assert_eq!(
        t3.iter().map(|r| r.f).collect::<Vec<_>>(),
        vec![1e6, 3e6, 10e6]
    );
    assert!(t3[2].pass);
    near(t3[2].qp_margin.unwrap(), 5.0, 1e-9, "10 MHz QP margin");
    let ta = final_table(&f, None, Some(&av), B, 1, None);
    assert_eq!(ta[0].f, 3e6);
    assert_eq!(ta[0].qp, None);
    assert!(final_table(&f, None, None, B, 6, None).is_empty());
}

#[test]
fn midway_line_is_retuned_to_its_true_level() {
    let t = 4e-3; // 250 Hz line spacing
    let ft = 999e3 + 2.25e3; // midway between the scan points 999 and 1003.5 kHz
    let a = 0.01; // 77 dBuV
    let b = Band {
        f0: 990e3,
        f1: 1008e3,
        ..BAND_B
    };
    let s = record(t, b.f1, |x| a * sin(2.0 * PI * ft * x + 0.3));
    let sc = scan(&s, t, b, true);
    let db = |v: &[f64]| v.iter().map(|&x| dbu_of_peak(x)).collect::<Vec<f64>>();
    let (pk, qp, av) = (db(&sc.pk), db(&sc.qp), db(&sc.av));
    let mx = |v: &[f64]| {
        v.iter()
            .fold(f64::NEG_INFINITY, |m, &x| if x > m { x } else { m })
    };
    // pre-scan: scalloping loss |H| = 2^-0.25 = -1.505 dB on all three detectors
    for (k, v) in [("pk", &pk), ("qp", &qp), ("av", &av)] {
        near(mx(v), dbu_of_peak(a) - 1.505, 0.05, &format!("scan {k}"));
    }
    let plain = final_table(&sc.freq, Some(&qp), Some(&av), B, 6, None);
    assert_eq!(plain.len(), 1);
    near(
        plain[0].qp.unwrap(),
        dbu_of_peak(a) - 1.505,
        0.05,
        "table without re-tune",
    );
    let rec = Record {
        sig: s.clone(),
        period: t,
        gain: 1.0,
    };
    let mut rx = Receiver::new(&rec, b).unwrap();
    let mut retune = |f: f64| {
        let r = rx.peak_search(f, true);
        Some(Retuned {
            f: r.freq,
            qp: Some(dbu_of_peak(r.qp)),
            av: Some(dbu_of_peak(r.av)),
        })
    };
    let rows: Vec<FinalRow> = final_table(&sc.freq, Some(&qp), Some(&av), B, 6, Some(&mut retune));
    assert_eq!(rows.len(), 1);
    let r = rows[0];
    assert!(
        (r.f - ft).abs()
            <= if 1.0 / t < BAND_B.step / 8.0 {
                1.0 / t
            } else {
                BAND_B.step / 8.0
            },
        "re-tuned f {}",
        r.f
    );
    near(r.qp.unwrap(), dbu_of_peak(a), 0.1, "re-tuned QP");
    near(r.av.unwrap(), dbu_of_peak(a), 0.1, "re-tuned AVG");
    let mut rx2 = Receiver::new(&rec, b).unwrap();
    near(
        dbu_of_peak(rx2.peak_search(plain[0].f, false).pk),
        dbu_of_peak(a),
        0.1,
        "re-tuned PEAK",
    );
    let l = limit_at(B, r.f).unwrap();
    near(
        r.qp_margin.unwrap(),
        l.qp - r.qp.unwrap(),
        1e-12,
        "margin from the re-tuned reading",
    );
    assert!(!r.pass);
    near(
        plain[0].qp_margin.unwrap() - r.qp_margin.unwrap(),
        1.505,
        0.1,
        "pre-scan optimistic",
    );
    let edge = rx2.peak_search(b.f1, false).freq;
    assert!(edge >= b.f0 && edge <= b.f1);
}

/// A 1 ms window of a 1 MHz sine of `amp` V peak plus a 20 MHz sine, sampled every `h` seconds.
fn trace(h: f64, amp: f64) -> (Vec<f64>, Vec<f64>) {
    let n = (1e-3 / h).round() as usize;
    let x: Vec<f64> = (0..=n).map(|i| i as f64 * h).collect();
    let y = x
        .iter()
        .map(|&t| amp * sin(2.0 * PI * 1e6 * t) + 1e-4 * sin(2.0 * PI * 20e6 * t))
        .collect();
    (x, y)
}

/// The straight lines leave sinc^2(f h) of a tone and the integration 1 - (w h)^2 / 6 of that. The
/// bound is never below, and up to 1/8 of a period (the largest step `emc` takes) at most 6 % above.
#[test]
fn what_the_time_step_takes() {
    for i in 1..=30 {
        let x = 0.01 * f64::from(i);
        let (a, w) = (PI * x, 2.0 * PI * x);
        let left = (sin(a) / a) * (sin(a) / a) * (1.0 - w * w / 6.0);
        let lost = -20.0 * fs_libm::log10(left);
        let most = droop(30e6, x / 30e6, 1.0);
        assert!(most >= lost, "{x}: {most} {lost}");
        assert!(x > 0.125 || most <= 1.06 * lost, "{x}: {most} {lost}");
    }
    // and the step that is asked for keeps it
    for db in [0.1, 0.5, 1.0, 3.0, 6.0, 12.0, 30.0] {
        let got = droop(30e6, step_for(30e6, db), UNEVEN);
        assert!(got < db && got > 0.8 * db, "{db}: {got}");
    }
}

#[test]
fn resolution_check_and_verdict() {
    // 10 ns steps resolve 50 MHz -> band B is resolved, PASS for a small signal
    let o = Options::default();
    let (x, y) = trace(10e-9, 1e-3); // 57 dBuV at 1 MHz: over the 56 dBuV QP limit
    let r = resolution(&x, 0.0, 1e-3, 30e6);
    near(r.f_resolved, 50e6, 1.0, "f_resolved 10 ns");
    assert_eq!(r.coarse_fraction, 0.0);
    let m = measure(&x, &y, 0.0, 1e-3, &o, true);
    assert_eq!(m.verdict, Some(Verdict::Fail), "{:?}", m.rows);
    let (x, y) = trace(10e-9, 1e-4); // 37 dBuV: passes
    let m = measure(&x, &y, 0.0, 1e-3, &o, true);
    assert_eq!(m.verdict, Some(Verdict::Pass), "{:?}", m.notices);
    assert!(m.notices.is_empty(), "{:?}", m.notices);
    // 20 ns steps resolve only 25 MHz: the same passing signal is INCOMPLETE, with a notice
    let (x, y) = trace(20e-9, 1e-4);
    let m = measure(&x, &y, 0.0, 1e-3, &o, true);
    near(m.resolution.f_resolved, 25e6, 1.0, "f_resolved 20 ns");
    assert!(m.resolution.coarse_fraction > 0.99);
    assert_eq!(m.verdict, Some(Verdict::Incomplete));
    assert!(
        m.notices.iter().any(|n| n.starts_with("UNDERSAMPLED")),
        "{:?}",
        m.notices
    );
    assert!(
        m.notices.iter().any(|n| n.starts_with("INCOMPLETE")),
        "{:?}",
        m.notices
    );
    // rows above 25 MHz are flagged unresolved
    assert!(m.rows.iter().all(|r| r.resolved == (r.row.f <= 25e6)));
    // a failing signal stays FAIL even when undersampled
    let (x, y) = trace(20e-9, 1e-3);
    assert_eq!(
        measure(&x, &y, 0.0, 1e-3, &o, true).verdict,
        Some(Verdict::Fail)
    );
    // without limits (CM / DM): no verdict, still the resolution notice
    let m = measure(&x, &y, 0.0, 1e-3, &o, false);
    assert_eq!(m.verdict, None);
    assert!(m.rows.is_empty());
    assert!(m.notices.iter().any(|n| n.starts_with("UNDERSAMPLED")));
    // a window shorter than 5 / RBW cannot be measured: INCOMPLETE, never PASS
    let (x, y) = trace(10e-9, 1e-4);
    let m = measure(&x, &y, 0.0, 0.4e-3, &o, true);
    assert_eq!(m.verdict, Some(Verdict::Incomplete));
}

/// A `t` s window of a 30 kHz sine of `amp` V peak, sampled every 1 us.
fn trace_lf(t: f64, amp: f64) -> (Vec<f64>, Vec<f64>) {
    let n = (t / 1e-6).round() as usize;
    let x: Vec<f64> = (0..=n).map(|i| i as f64 * 1e-6).collect();
    let y = x.iter().map(|&s| amp * sin(2.0 * PI * 30e3 * s)).collect();
    (x, y)
}

/// The 9-150 kHz class scans band A only (auto bands), judges QP alone (no AVG worst
/// margin, no AVG limit in the rows) and is INCOMPLETE when band A cannot be scanned or only AVG
/// was measured.
#[test]
fn iec61000_6_3_lf_measure_band_a() {
    let o = Options {
        limits: Some(LimitClass::Iec61000_6_3Lf),
        ..Options::default()
    };
    // 1 V peak = 117 dBuV at 30 kHz, over the ~113.1 dBuV QP limit
    let (x, y) = trace_lf(40e-3, 1.0);
    let m = measure(&x, &y, 0.0, 40e-3, &o, true);
    assert_eq!(m.scans.len(), 1);
    assert_eq!(m.scans[0].band.id, 'A');
    assert_eq!(m.scans[0].band.rbw, 200.0);
    assert_eq!(m.verdict, Some(Verdict::Fail), "{:?}", m.rows);
    let worst = m.rows.iter().find(|r| !r.row.pass).unwrap().row;
    near(worst.f, 30e3, 100.0, "failing row at the tone");
    near(worst.qp.unwrap(), 117.0, 0.2, "QP of the tone");
    assert!(
        m.rows
            .iter()
            .all(|r| r.row.av_limit.is_none() && r.row.av_margin.is_none())
    );
    assert!(m.worst.iter().all(|w| w.det == "QP"), "{:?}", m.worst);
    // 0.1 V peak = 97 dBuV: PASS on QP
    let (x, y) = trace_lf(40e-3, 0.1);
    let m = measure(&x, &y, 0.0, 40e-3, &o, true);
    assert_eq!(m.verdict, Some(Verdict::Pass), "{:?}", m.notices);
    // AVG only: nothing judged against a limit, INCOMPLETE (never PASS by absence)
    let av_only = Options {
        det: crate::analyze::Detectors {
            pk: false,
            qp: false,
            av: true,
        },
        ..o.clone()
    };
    let m = measure(&x, &y, 0.0, 40e-3, &av_only, true);
    assert_eq!(m.verdict, Some(Verdict::Incomplete));
    assert!(m.rows.is_empty() && m.worst.is_empty());
    assert!(
        m.notices.iter().any(|n| n.contains("needs band A and QP")),
        "{:?}",
        m.notices
    );
    // a window shorter than 5 / 200 Hz = 25 ms: band A skipped with a notice, INCOMPLETE
    let (x, y) = trace_lf(10e-3, 0.1);
    let m = measure(&x, &y, 0.0, 10e-3, &o, true);
    assert!(m.scans.is_empty());
    assert_eq!(m.skipped.len(), 1);
    assert_eq!(m.verdict, Some(Verdict::Incomplete));
    assert!(
        m.notices.iter().any(|n| n.starts_with("band A")),
        "{:?}",
        m.notices
    );
}

/// The lane-parallel QP bisection gives exactly the serial bisection's (lo, hi) bits
/// per lane, for random, bursty, constant, spiky and all-zero envelopes.
#[test]
fn qp_lane_bisection_is_bit_identical_to_serial() {
    use crate::rx::{BAND_A, QP_LANES, qp_bisect, qp_bisect_lanes};
    let mut s: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut rnd = || {
        s = s
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (s >> 11) as f64 / (1u64 << 53) as f64
    };
    for &mm in &[64usize, 128, 512, 4096] {
        let envs: Vec<Vec<f64>> = (0..QP_LANES)
            .map(|kind| {
                (0..mm)
                    .map(|i| match kind % 6 {
                        0 => rnd(),
                        1 => {
                            if rnd() < 0.05 {
                                1e-3 * rnd()
                            } else {
                                0.0
                            }
                        }
                        2 => 0.25,
                        3 => {
                            if i == mm / 3 {
                                2.0
                            } else {
                                1e-9
                            }
                        }
                        4 => 0.0,
                        _ => (1.0 + fs_libm::sin(i as f64 * 0.1)) * 1e-4,
                    })
                    .collect()
            })
            .collect();
        let mut il = vec![0.0; mm * QP_LANES];
        for m in 0..mm {
            for l in 0..QP_LANES {
                il[m * QP_LANES + l] = envs[l][m];
            }
        }
        for b in [BAND_A, BAND_B] {
            for period in [1e-3, 2e-2] {
                let h = period / mm as f64;
                let tau = 1.0 / (1.0 / b.tc + 1.0 / b.td);
                let kc = tau / b.tc;
                let ec = fs_libm::exp(-h / tau);
                let ed = fs_libm::exp(-h / b.td);
                let mut hi0 = [0.0; QP_LANES];
                for l in 0..QP_LANES {
                    hi0[l] = envs[l]
                        .iter()
                        .fold(0.0f64, |a, &e| if e > a { e } else { a });
                }
                let (lo, hi) = qp_bisect_lanes(&il, kc, ec, ed, hi0);
                for l in 0..QP_LANES {
                    let (a0, a1) = qp_bisect(&envs[l], kc, ec, ed, hi0[l]);
                    assert_eq!(
                        (lo[l].to_bits(), hi[l].to_bits()),
                        (a0.to_bits(), a1.to_bits()),
                        "mm {mm} lane {l} band {} period {period}",
                        b.id
                    );
                }
            }
        }
    }
}

/// Batched and threaded scans read exactly what single reads give, for 1, 3 and 8
/// threads and a list length that is not a multiple of the lanes.
#[test]
fn threaded_scan_is_bit_identical_to_single_reads() {
    let t = 1e-3;
    let sig = record(t, 30e6, |tt| {
        0.3 * sin(2.0 * PI * 1.2e6 * tt) + if (tt * 2e5).fract() < 0.1 { 0.5 } else { 0.0 }
    });
    let rec = Record {
        period: t,
        gain: 1.0,
        sig,
    };
    let mut rx = Receiver::new(&rec, BAND_B).unwrap();
    let freqs: Vec<f64> = scan_freqs(&BAND_B).into_iter().take(203).collect();
    let single: Vec<_> = freqs.iter().map(|&f| rx.read(f, true)).collect();
    for threads in [1, 3, 8] {
        let many = rx.read_many(&freqs, true, threads);
        assert_eq!(many.len(), single.len());
        for (a, b) in many.iter().zip(&single) {
            for (x, y) in [(a.freq, b.freq), (a.pk, b.pk), (a.av, b.av), (a.qp, b.qp)] {
                assert_eq!(x.to_bits(), y.to_bits(), "threads {threads} f {}", a.freq);
            }
        }
    }
}

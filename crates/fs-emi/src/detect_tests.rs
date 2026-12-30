//! The detectors against the pulse response of CISPR 16-1-1 in every band and
//! against closed forms.

use crate::detect::{Averages, DiodeQp};
use crate::limits::dbu_of_peak;
use crate::rx::*;
use std::f64::consts::{LN_2, PI};

fn db(x: f64) -> f64 {
    20.0 * fs_libm::log10(x)
}

/// CISPR 16-1-1:2019, 5.2.1, Table 5: the pulse area (Vs) that reads like a sine of 66 dBuV at the
/// reference rate (+-1.5 dB), bands A to D; both as open-circuit voltages of the same source.
pub const AREAS: [f64; 4] = [13.5e-6, 0.316e-6, 0.044e-6, 0.044e-6];
/// The reference rate, and the reading at other rates (Hz; 0: one single pulse) relative to it,
/// with tolerance (dB).
type Pulses = (Band, f64, &'static [(f64, f64, f64)]);
pub const PULSES: [Pulses; 4] = [
    (
        BAND_A,
        25.0,
        &[
            (100.0, 4.0, 1.0),
            (60.0, 3.0, 1.0),
            (10.0, -4.0, 1.0),
            (5.0, -7.5, 1.5),
            (2.0, -13.0, 2.0),
            (1.0, -17.0, 2.0),
            (0.0, -19.0, 2.0),
        ],
    ),
    (
        BAND_B,
        100.0,
        &[
            (1000.0, 4.5, 1.0),
            (20.0, -6.5, 1.0),
            (10.0, -10.0, 1.5),
            (2.0, -20.5, 2.0),
            (1.0, -22.5, 2.0),
            (0.0, -23.5, 2.0),
        ],
    ),
    (BAND_C, 100.0, CD),
    (BAND_D, 100.0, CD),
];
const CD: &[(f64, f64, f64)] = &[
    (1000.0, 8.0, 1.0),
    (20.0, -9.0, 1.0),
    (10.0, -14.0, 1.5),
    (2.0, -26.0, 2.0),
    (1.0, -28.5, 2.0),
    (0.0, -31.5, 2.0),
];

/// Impulse bandwidth of the Gaussian filter / its 6 dB bandwidth.
fn impulse() -> f64 {
    0.5 * (PI / LN_2).sqrt()
}

/// The receiver on impulses of `area` at `rate`: tuned low, where a long record is small (the
/// response depends on bandwidth and detector only).
fn receiver(b: &Band, area: f64, rate: f64, model: QpModel) -> Receiver {
    let fc = 5.0 * b.rbw;
    let b = Band {
        f0: fc,
        f1: fc,
        ..*b
    };
    // whole pulses, at least 5 / RBW
    let need = (rate * 5.0 / b.rbw).ceil();
    let pulses = if need > 1.0 { need } else { 1.0 };
    let period = pulses / rate;
    let n = crate::fft::next_pow2(period * 2.2 * b.fmax(), 256, 1 << 23);
    let mut sig = vec![0.0; n];
    let k = pulses as usize;
    for p in 0..k {
        sig[p * n / k] = area / (period / n as f64);
    }
    let rec = Record {
        sig,
        period,
        gain: 1.0,
    };
    Receiver::new(&rec, b).unwrap().with_qp(model)
}

fn qp(b: &Band, area: f64, rate: f64) -> f64 {
    let mut rx = receiver(b, area, rate, QpModel::Diode);
    dbu_of_peak(rx.read(5.0 * b.rbw, true).qp)
}

/// One single pulse: its envelope behind the Gaussian filter in closed form, in a period of six
/// discharge times (the capacitor keeps e^-6 of it).
fn single(b: &Band, area: f64) -> f64 {
    let (mm, period) = (1usize << 22, 6.0 * b.td);
    let ga = LN_2 / (0.25 * b.rbw * b.rbw);
    let env: Vec<f64> = (0..mm)
        .map(|i| {
            let t = (i as f64 / mm as f64 - 0.1) * period;
            2.0 * area * (PI / ga).sqrt() * fs_libm::exp(-PI * PI * t * t / ga)
        })
        .collect();
    let top = 2.0 * area * (PI / ga).sqrt();
    let q = DiodeQp::new(mm, period, b);
    dbu_of_peak(q.read(&env, top, &mut vec![0.0; mm], &mut vec![0.0; mm]))
}

/// A window too long for the filter is refused, not read with half a filter.
#[test]
fn window_too_long_for_the_filter() {
    let b = Band {
        f0: 600e3,
        f1: 600e3,
        ..BAND_C
    };
    let rec = Record {
        sig: vec![0.0; 1 << 22],
        period: 1.8,
        gain: 1.0,
    };
    assert!(Receiver::new(&rec, b).is_none());
}

/// Every row of one band.
fn check(id: char) {
    let i = (id as u8 - b'A') as usize;
    let ((b, at, rows), area) = (PULSES[i], AREAS[i]);
    assert_eq!(b.id, id);
    let r0 = qp(&b, area, at);
    let mut out = vec![];
    let mut bad = (r0 - 66.0).abs() > 1.5;
    for &(rate, want, tol) in rows {
        let r = if rate > 0.0 {
            qp(&b, area, rate)
        } else {
            single(&b, area)
        };
        let x = r - r0;
        bad |= (x - want).abs() > tol;
        out.push(format!("{rate} Hz {x:.1} ({want} +-{tol})"));
    }
    println!("band {id}: {r0:.2} dBuV at {at} Hz; {}", out.join(", "));
    assert!(!bad, "band {id}: {r0:.2} dBuV; {out:?}");
}

#[test]
fn quasi_peak_pulse_response_band_a() {
    check('A');
}
#[test]
fn quasi_peak_pulse_response_band_b() {
    check('B');
}
#[test]
fn quasi_peak_pulse_response_band_c() {
    check('C');
}
#[test]
fn quasi_peak_pulse_response_band_d() {
    check('D');
}

/// Definition of the charge time constant: a sine switched on is at 1 - 1/e of its final value
/// after tc. And a steady envelope reads itself.
#[test]
fn diode_time_constant_and_steady_reading() {
    for b in [BAND_A, BAND_B, BAND_C] {
        let mm = 8192;
        let q = DiodeQp::new(mm, 2.0 * b.tc, &b);
        let v = q.course(&vec![1.0; mm]);
        let x = v[mm / 2 - 1] / q.steady();
        assert!((x - 0.632_120_558).abs() < 1e-3, "band {}: {x}", b.id);
        let env = vec![0.37; mm];
        let r = q.read(&env, 0.37, &mut vec![0.0; mm], &mut vec![0.0; mm]);
        assert!((r / 0.37 - 1.0).abs() < 1e-6, "band {}: {r}", b.id);
    }
}

/// Threads and lanes give the bits of single reads with this model too, and the readings of the
/// other detectors do not depend on it.
#[test]
fn diode_scan_is_the_same_in_blocks() {
    let mut rx = receiver(&BAND_B, 1e-6, 1000.0, QpModel::Diode);
    let mut old = receiver(&BAND_B, 1e-6, 1000.0, QpModel::Exponential);
    let freqs: Vec<f64> = (0..150).map(|i| 30e3 + 200.0 * i as f64).collect();
    let many = rx.read_many(&freqs, true, 3);
    for (f, m) in freqs.iter().zip(&many) {
        assert_eq!(*m, rx.read(*f, true));
        let o = old.read(*f, true);
        assert_eq!((o.pk, o.av), (m.pk, m.av));
        assert!(o.qp != m.qp);
    }
}

/// Averages of pulses: the plain average is 2 x area x rate. RMS-average: sqrt(rate) above the
/// corner, rate below, joined at the corner.
#[test]
fn averages_of_pulse_trains() {
    let area = 1e-6;
    for (b, corner) in [(BAND_A, 10.0), (BAND_B, 10.0), (BAND_C, 100.0)] {
        // energy of one pulse through the filter: integral of the envelope squared
        let s2 = LN_2 / (0.25 * b.rbw * b.rbw);
        let energy = 4.0 * area * area * (PI / (2.0 * s2)).sqrt();
        for x in [2.0, 1.0, 0.5] {
            let rate = corner * x;
            let mut rx = receiver(&b, area, rate, QpModel::Diode);
            let a = rx.read_averages(5.0 * b.rbw);
            // the meter follows slow pulses a little: compare the mean, allow its ripple
            let e = db(a.cav / (2.0 * area * rate));
            assert!(
                (-0.05..1.0).contains(&e),
                "band {} {rate} Hz: cav {e} dB",
                b.id
            );
            let want = if x >= 1.0 {
                (energy * rate).sqrt()
            } else {
                rate / corner * (energy * corner).sqrt()
            };
            let e = db(a.rav / want);
            assert!(
                (-0.1..1.0).contains(&e),
                "band {} {rate} Hz: rav {e} dB",
                b.id
            );
        }
    }
}

/// A tone reads its amplitude on both, also in band E; a tone that is on for one time constant of
/// the meter reads 0.353 of it (closed form of the critically damped meter).
#[test]
fn averages_of_tones() {
    let mm = 1 << 14;
    for b in [BAND_A, BAND_B, BAND_C, BAND_D, BAND_E] {
        let a = Averages::read(&vec![0.2; mm], 1e-3, &b);
        assert!((a.cav / 0.2 - 1.0).abs() < 1e-9 && (a.rav / 0.2 - 1.0).abs() < 1e-9);
        // period of 20 time constants
        let tm = b.tm;
        let period = 20.0 * tm;
        let on = mm / 20;
        let mut env = vec![0.0; mm];
        env[..on].fill(1.0);
        let c = Averages::read(&env, period, &b).cav;
        let x = std::f64::consts::E / (std::f64::consts::E - 1.0);
        let e1 = fs_libm::exp(-(x - 1.0));
        let e0 = fs_libm::exp(-x);
        let want = x * e1 - (1.0 + x) * e0;
        assert!((want - 0.353).abs() < 1e-3);
        if b.id != 'A' && b.id != 'B' || tm == 160e-3 {
            assert!((c - want).abs() < 2e-3, "band {}: {c} vs {want}", b.id);
        }
    }
}

/// Band E: 1 MHz impulse bandwidth: the peak of an impulse is 2 x area x 1 MHz. No quasi-peak.
#[test]
fn band_e_has_the_impulse_bandwidth_and_no_quasi_peak() {
    assert!((BAND_E.rbw * impulse() / 1e6 - 1.0).abs() < 1e-12);
    assert!(!BAND_E.has_qp() && [BAND_A, BAND_B, BAND_C, BAND_D].iter().all(Band::has_qp));
    assert_eq!(Band::by_id('E'), None, "`emi --band E` stays refused");
    let area = 1e-9;
    let mut rx = receiver(&BAND_E, area, 1e5, QpModel::Diode);
    let r = rx.read(5.0 * BAND_E.rbw, true);
    assert!(r.qp.is_nan());
    assert!(rx.read_many(&[5.0 * BAND_E.rbw], true, 1)[0].qp.is_nan());
    assert!(db(r.pk / (2.0 * area * 1e6)).abs() < 0.05, "{}", r.pk);
    // a measurement that asks for it says so
    let x: Vec<f64> = (0..=200_000).map(|i| i as f64 * 5e-11).collect();
    let y: Vec<f64> = x
        .iter()
        .map(|t| 1e-3 * fs_libm::sin(2.0 * PI * 1.7e9 * t))
        .collect();
    let o = crate::Options {
        bands: Some(vec![Band { f1: 2e9, ..BAND_E }]),
        limits: None,
        ..Default::default()
    };
    let m = crate::measure(&x, &y, 0.0, 1e-5, &o, false);
    assert!(
        m.notices.iter().any(|n| n.contains("no quasi-peak")),
        "{:?}",
        m.notices
    );
    let av = m.scans[0].av.as_ref().unwrap();
    let top = av
        .iter()
        .fold(f64::NEG_INFINITY, |a, &v| if v > a { v } else { a });
    assert!((top - dbu_of_peak(1e-3)).abs() < 0.3, "{top}");
}

/// The same bits on every machine and in the browser (D34): a fingerprint (FNV-1a) of readings of
/// every new detector and of the radiated estimate.
#[test]
fn same_bits_everywhere() {
    use crate::radiate::{Cable, FarEnd, Loop, Site};
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    let mut put = |x: f64| {
        for b in x.to_bits().to_le_bytes() {
            hash = (hash ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
        }
    };
    for (b, rate) in [(BAND_A, 7.0), (BAND_B, 330.0), (BAND_C, 1000.0)] {
        let mut rx = receiver(&b, 1e-6, rate, QpModel::Diode);
        for k in 0..5 {
            let f = (5.0 + 0.1 * k as f64) * b.rbw;
            put(rx.read(f, true).qp);
            let a = rx.read_averages(f);
            put(a.cav);
            put(a.rav);
        }
    }
    for (f, drop, end) in [
        (41e6, 0.0, FarEnd::Open),
        (233e6, 0.8, FarEnd::Ground(50.0)),
        (977e6, 0.3, FarEnd::Open),
    ] {
        let k = Cable {
            board: 0.12,
            length: 1.3,
            height: 0.8,
            drop,
            radius: 1.5e-3,
            end,
        };
        let a = k.solve(f, Site::GroundPlane).unwrap();
        put(a.z.re);
        put(a.z.im);
        put(a.field(3.0));
        put(a.worst_pickup().0);
        let l = Loop {
            area: 1e-4,
            around: None,
        };
        put(l.field(f, 3.0).unwrap());
    }
    assert_eq!(hash, 0xa3ae_2a51_5f60_4929, "{hash:#018x}");
}

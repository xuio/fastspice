//! `distortion` against closed-form reference vectors (synthetic sines with known harmonics,
//! spurs, white noise, quantisation, two tones) and its failure paths. The LTspice `.four`
//! comparison on LTspice raws is in fs-cli (`analyze` tests: it needs the raw reader).

use super::*;
use crate::input::{Run, RunSet, Signal};
use std::f64::consts::PI;

fn set(x: Vec<f64>, y: Vec<f64>) -> RunSet {
    RunSet {
        source: "synthetic".into(),
        runs: vec![Run {
            step: 1,
            label: None,
            x,
            signals: vec![Signal {
                name: "V(out)".into(),
                unit: "V".into(),
                y,
            }],
        }],
    }
}

/// `n` uniform samples over [0, t_end] (both ends) of `f(t)`.
fn sampled(n: usize, t_end: f64, f: impl Fn(f64) -> f64) -> RunSet {
    let x: Vec<f64> = (0..=n).map(|i| t_end * i as f64 / n as f64).collect();
    let y = x.iter().map(|&t| f(t)).collect();
    set(x, y)
}

fn opts() -> DistortionOptions {
    DistortionOptions {
        signals: vec!["V(out)".into()],
        ..Default::default()
    }
}

fn one(rep: &DistortionReport) -> &SignalDistortion {
    &rep.runs[0].signals[0]
}

fn sinc2(x: f64) -> f64 {
    if x == 0.0 {
        1.0
    } else {
        let s = fs_libm::sin(x) / x;
        s * s
    }
}

/// Deterministic uniform noise in [-0.5, 0.5) (variance 1/12).
struct Lcg(u64);
impl Lcg {
    fn next(&mut self) -> f64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 11) as f64 / (1u64 << 53) as f64 - 0.5
    }
}

#[test]
fn harmonics_thd_and_phases_match_the_closed_form() {
    // 1 kHz, A1 = 1, A2 = 0.01, A3 = 1e-3 (phases 0.3, -1, 0.7 rad), 10 cycles of 400 samples:
    // the piecewise-linear waveform's harmonic k is A_k sinc^2(pi k f h) (h the raw step)
    let (f, h) = (1e3, 1e-3 / 400.0);
    let amps = [(1, 1.0, 0.3), (2, 0.01, -1.0), (3, 1e-3, 0.7)];
    let rs = sampled(4000, 10e-3, |t| {
        0.25 + amps
            .iter()
            .map(|&(k, a, p)| a * fs_libm::sin(2.0 * PI * k as f64 * f * t + p))
            .sum::<f64>()
    });
    for (o, periods) in [
        (
            DistortionOptions {
                freq: Some(1e3),
                ..opts()
            },
            10,
        ),
        // detected from the crossings: the whole cycles between the first and last crossing
        (opts(), 9),
    ] {
        let rep = analyze(&rs, &o);
        let s = one(&rep);
        assert!(s.error.is_none(), "{:?}", rep.notices());
        assert!(s.coherent && s.periods == periods, "{s:?}");
        assert!((s.dc.unwrap() - 0.25).abs() < 1e-9, "dc {:?}", s.dc);
        let fu = s.fundamental.as_ref().unwrap();
        assert!((fu.freq - 1e3).abs() < 1e-6, "{}", fu.freq);
        let want = |k: usize, a: f64| a * sinc2(PI * k as f64 * f * h);
        // tolerance: 1e-6 relative (resampling aliases of the piecewise-linear corners)
        assert!(
            (fu.amplitude / want(1, 1.0) - 1.0).abs() < 1e-6,
            "{}",
            fu.amplitude
        );
        let h2 = &s.harmonics[0];
        let h3 = &s.harmonics[1];
        assert!(
            (h2.amplitude / want(2, 0.01) - 1.0).abs() < 1e-5,
            "{}",
            h2.amplitude
        );
        assert!(
            (h3.amplitude / want(3, 1e-3) - 1.0).abs() < 1e-4,
            "{}",
            h3.amplitude
        );
        // .four phase convention: A sin(wt + p) = A cos(wt - (90 deg - p))
        for (c, p) in [(fu, 0.3), (h2, -1.0), (h3, 0.7)] {
            let want = 90.0 - p * 180.0 / PI;
            assert!(
                (c.phase.unwrap() - want).abs() < 1e-3,
                "{}: {:?} vs {want}",
                c.label,
                c.phase
            );
        }
        let (w2, w3) = (want(2, 0.01), want(3, 1e-3));
        let thd = (w2 * w2 + w3 * w3).sqrt() / want(1, 1.0);
        assert!(
            (s.thd.unwrap() / thd - 1.0).abs() < 1e-5,
            "thd {:?} vs {thd}",
            s.thd
        );
        // no noise: THD+N is the harmonics plus the tiny aliasing floor; SNR very high
        assert!((s.thd_n.unwrap() / s.thd.unwrap() - 1.0).abs() < 1e-3);
        assert!(s.snr.unwrap() > 100.0, "snr {:?}", s.snr);
        assert_eq!(s.harmonics.len(), 8);
    }
}

#[test]
fn snr_and_sinad_of_white_noise() {
    // A = 1 sine (64 cycles in 8192 samples) plus uniform noise of rms 1e-3: SNR = 10 log10(0.5 /
    // 1e-6) = 56.99 dB; the resample grid hits the raw samples, so the noise power is the
    // sample variance minus the few bins in the DC / fundamental / harmonic lobes
    let n = 8192;
    let sd = 1e-3;
    let mut g = Lcg(42);
    let noise: Vec<f64> = (0..=n).map(|_| g.next() * sd * 12f64.sqrt()).collect();
    let t_end = 64e-3;
    let x: Vec<f64> = (0..=n).map(|i| t_end * i as f64 / n as f64).collect();
    let y = x
        .iter()
        .zip(&noise)
        .map(|(&t, &e)| fs_libm::sin(2.0 * PI * 1e3 * t) + e)
        .collect();
    let rep = analyze(
        &set(x, y),
        &DistortionOptions {
            freq: Some(1e3),
            points: Some(n),
            ..opts()
        },
    );
    let s = one(&rep);
    let want = 10.0 * fs_libm::log10(0.5 / (sd * sd));
    // tolerance 0.2 dB: the noise power of 8192 samples scatters by sqrt(2/8192) = 1.6 % (0.07 dB)
    assert!(
        (s.snr.unwrap() - want).abs() < 0.2,
        "snr {:?} vs {want}",
        s.snr
    );
    assert!((s.sinad.unwrap() - want).abs() < 0.2, "sinad {:?}", s.sinad);
    let enob = (s.sinad.unwrap() - 1.76) / 6.02;
    assert_eq!(s.enob, Some(enob));
}

#[test]
fn enob_of_an_ideal_quantiser() {
    // a full-scale sine through an ideal 10-bit quantiser (127 cycles in 8192 samples, so the
    // quantisation error spreads over the band): SINAD = 6.02 * 10 + 1.76 dB, ENOB = 10 +- 0.1
    let n = 8192;
    let bits = 10;
    let q = 2.0 / (1u64 << bits) as f64;
    let t_end = 127e-3;
    let x: Vec<f64> = (0..=n).map(|i| t_end * i as f64 / n as f64).collect();
    let y = x
        .iter()
        .map(|&t| {
            let v = 0.999_999 * fs_libm::sin(2.0 * PI * 1e3 * t + 0.1);
            ((v / q).floor() + 0.5) * q
        })
        .collect();
    let rep = analyze(
        &set(x, y),
        &DistortionOptions {
            freq: Some(1e3),
            points: Some(n),
            ..opts()
        },
    );
    let s = one(&rep);
    assert!(
        (s.enob.unwrap() - bits as f64).abs() < 0.1,
        "enob {:?}",
        s.enob
    );
}

#[test]
fn sfdr_finds_the_largest_spur() {
    // 1 kHz sine, a 1e-3 spur at 3.7 kHz (non-harmonic) and 1e-4 at H2: SFDR = 60 dB at 3.7 kHz
    let rs = sampled(20000, 10e-3, |t| {
        fs_libm::sin(2.0 * PI * 1e3 * t)
            + 1e-3 * fs_libm::sin(2.0 * PI * 3.7e3 * t)
            + 1e-4 * fs_libm::sin(2.0 * PI * 2e3 * t)
    });
    let s0 = analyze(
        &rs,
        &DistortionOptions {
            freq: Some(1e3),
            ..opts()
        },
    );
    let s = one(&s0);
    assert!((s.sfdr.unwrap() - 60.0).abs() < 0.01, "sfdr {:?}", s.sfdr);
    assert!(
        (s.spur_freq.unwrap() - 3.7e3).abs() < 1e-6,
        "{:?}",
        s.spur_freq
    );
    // the spur is noise for SNR and SINAD, not a harmonic for THD
    assert!((s.thd.unwrap() - 1e-4).abs() < 1e-7, "thd {:?}", s.thd);
    assert!((s.snr.unwrap() - 60.0).abs() < 0.01, "snr {:?}", s.snr);
    let sinad = 10.0 * fs_libm::log10(1.0 / (1e-6 + 1e-8));
    assert!(
        (s.sinad.unwrap() - sinad).abs() < 0.01,
        "sinad {:?}",
        s.sinad
    );
    // a band below the spur leaves only H2 in SFDR
    let rep = analyze(
        &rs,
        &DistortionOptions {
            freq: Some(1e3),
            band: Some((0.0, 3e3)),
            ..opts()
        },
    );
    let s = one(&rep);
    assert!((s.sfdr.unwrap() - 80.0).abs() < 0.01, "sfdr {:?}", s.sfdr);
}

#[test]
fn windows_agree_with_rect() {
    let rs = sampled(64000, 16e-3, |t| {
        fs_libm::sin(2.0 * PI * 1e3 * t) + 0.02 * fs_libm::sin(2.0 * PI * 3e3 * t)
    });
    for w in [Win::Hann, Win::Hamming, Win::Blackman] {
        let rep = analyze(
            &rs,
            &DistortionOptions {
                freq: Some(1e3),
                window: Some(w),
                ..opts()
            },
        );
        let s = one(&rep);
        assert!(
            (s.thd.unwrap() / 0.02 - 1.0).abs() < 1e-3,
            "{w:?}: {:?}",
            s.thd
        );
        assert!(s.fundamental.as_ref().unwrap().phase.is_none());
    }
}

#[test]
fn two_tone_imd_products() {
    // f1 = 1 kHz, f2 = 1.1 kHz (0.5 V each), f2 - f1 at 2e-3, 2 f1 - f2 at 1e-3: IMD2 = -47.96
    // dBc, IMD3 = -53.98 dBc; the common base period is 10 ms
    let rs = sampled(40000, 20e-3, |t| {
        0.5 * fs_libm::sin(2.0 * PI * 1e3 * t)
            + 0.5 * fs_libm::sin(2.0 * PI * 1.1e3 * t)
            + 2e-3 * fs_libm::sin(2.0 * PI * 100.0 * t)
            + 1e-3 * fs_libm::sin(2.0 * PI * 900.0 * t)
    });
    let rep = analyze(
        &rs,
        &DistortionOptions {
            tones: Some((1.1e3, 1e3)),
            ..opts()
        },
    );
    let s = one(&rep);
    assert!(s.error.is_none(), "{:?}", rep.notices());
    assert!(s.coherent && s.periods == 2, "{s:?}");
    let d2 = 20.0 * fs_libm::log10(2e-3 / 0.5);
    let d3 = 20.0 * fs_libm::log10(1e-3 / 0.5);
    assert!((s.imd2.unwrap() - d2).abs() < 0.01, "{:?}", s.imd2);
    assert!((s.imd3.unwrap() - d3).abs() < 0.01, "{:?}", s.imd3);
    let imd = ((4e-6 + 1e-6) / (2.0 * 0.25f64)).sqrt();
    assert!(
        (s.imd.unwrap() / imd - 1.0).abs() < 1e-3,
        "{:?} vs {imd}",
        s.imd
    );
    assert_eq!(s.products.len(), 6);
    assert!(rep.json().contains("\"mode\":\"two-tone\""));
    // tones without a whole common period in the window: Blackman over the whole window, loud
    let rep = analyze(
        &rs,
        &DistortionOptions {
            tones: Some((1e3, 1.300_000_13e3)),
            ..opts()
        },
    );
    let s = one(&rep);
    assert!(!s.coherent);
    assert_eq!(s.window, Some(Win::Blackman));
    assert!(
        rep.notices()
            .iter()
            .any(|n| n.contains("no whole common period"))
    );
}

#[test]
fn common_base_of_two_tones() {
    assert_eq!(
        common_base(1e3, 1.1e3).map(|(_, p, q)| (p, q)),
        Some((10, 11))
    );
    let (fb, p, q) = common_base(66e3, 1e3).unwrap();
    assert_eq!((p, q), (66, 1));
    assert!((fb - 1e3).abs() < 1e-9);
    assert!(common_base(1.0, PI).is_none());
}

#[test]
fn failure_paths_are_loud_and_null() {
    // a constant signal: no fundamental
    let rs = sampled(1000, 1e-3, |_| 1.0);
    let rep = analyze(&rs, &opts());
    let s = one(&rep);
    assert!(s.thd.is_none() && s.error.as_deref().unwrap().starts_with("no fundamental"));
    assert!(!rep.all_ok());
    assert!(rep.json().contains("\"thd\":null"));
    assert!(rep.meas_lines().contains("FAILED: no fundamental"));
    // a given fundamental on a constant: zero fundamental, null THD
    let rep = analyze(
        &rs,
        &DistortionOptions {
            freq: Some(10e3),
            ..opts()
        },
    );
    assert!(one(&rep).thd.is_none(), "{:?}", one(&rep));
    assert!(
        rep.notices()
            .iter()
            .any(|n| n.contains("no fundamental: its RMS is at or below"))
    );
    // The shared FUNDAMENTAL_FLOOR (1e-6 x RMS, as in `power`): a 1e-8 ripple on 1 V
    // DC is unresolved (the old 1e-9 floor computed a THD of rounding noise); 1e-5 is kept
    let thd_of = |a: f64| {
        let rs = sampled(1000, 1e-3, |t| 1.0 + a * fs_libm::sin(2.0 * PI * 10e3 * t));
        let rep = analyze(
            &rs,
            &DistortionOptions {
                freq: Some(10e3),
                ..opts()
            },
        );
        one(&rep).thd
    };
    assert!(thd_of(1e-8).is_none());
    assert!(thd_of(1e-5).is_some());
    // shorter than one period
    let rs = sampled(1000, 1e-3, |t| fs_libm::sin(2.0 * PI * 1e3 * t));
    let rep = analyze(
        &rs,
        &DistortionOptions {
            freq: Some(1e3),
            to: Some(0.5e-3),
            ..opts()
        },
    );
    assert!(
        one(&rep)
            .error
            .as_deref()
            .unwrap()
            .contains("shorter than the period")
    );
    // empty window
    let rep = analyze(
        &rs,
        &DistortionOptions {
            from: Some(2e-3),
            ..opts()
        },
    );
    assert!(
        rep.runs[0]
            .error
            .as_deref()
            .unwrap()
            .contains("empty window")
    );
    assert!(rep.json().contains("\"status\":\"failed\""));
    // NaN
    let mut rs = sampled(1000, 4e-3, |t| fs_libm::sin(2.0 * PI * 1e3 * t));
    rs.runs[0].signals[0].y[10] = f64::NAN;
    let rep = analyze(&rs, &opts());
    assert!(one(&rep).error.as_deref().unwrap().contains("not finite"));
    assert!(one(&rep).thd.is_none());
    // a missing signal
    let rep = analyze(
        &rs,
        &DistortionOptions {
            signals: vec!["V(x)".into()],
            ..opts()
        },
    );
    assert!(
        one(&rep)
            .error
            .as_deref()
            .unwrap()
            .contains("not in the run")
    );
}

#[test]
fn start_up_transient_in_the_window_is_flagged() {
    // a sine whose amplitude settles as 1 - e^(-t / 1 ms) over 10 ms: all cycles -> notice;
    // from 8 ms on (e^-8 = 3.4e-4 < 1e-3) -> quiet
    let rs = sampled(20000, 10e-3, |t| {
        (1.0 - fs_libm::exp(-t / 1e-3)) * fs_libm::sin(2.0 * PI * 1e3 * t)
    });
    let o = DistortionOptions {
        freq: Some(1e3),
        ..opts()
    };
    let rep = analyze(&rs, &o);
    assert!(
        rep.notices()
            .iter()
            .any(|n| n.contains("start-up transient")),
        "{:?}",
        rep.notices()
    );
    let rep = analyze(
        &rs,
        &DistortionOptions {
            from: Some(8e-3),
            ..o
        },
    );
    assert!(
        !rep.notices()
            .iter()
            .any(|n| n.contains("start-up transient")),
        "{:?}",
        rep.notices()
    );
}

#[test]
fn validate_rejects_bad_options() {
    for o in [
        DistortionOptions::default(),
        DistortionOptions {
            harmonics: 1,
            ..opts()
        },
        DistortionOptions {
            freq: Some(-1.0),
            ..opts()
        },
        DistortionOptions {
            tones: Some((1e3, 1e3)),
            ..opts()
        },
        DistortionOptions {
            tones: Some((1e3, 2e3)),
            freq: Some(1e3),
            ..opts()
        },
        DistortionOptions {
            points: Some(1000),
            ..opts()
        },
        DistortionOptions {
            cycles: Some(0),
            ..opts()
        },
        DistortionOptions {
            band: Some((5.0, 1.0)),
            ..opts()
        },
    ] {
        assert!(o.validate().is_err(), "{o:?}");
    }
    assert!(opts().validate().is_ok());
}

/// Sin + 0.1 sin(2 w t + phi): H2 is 0.1 for every phase, or it is not given. With 64
/// points over 16 periods it sits at half the sample rate, where one number per point cannot tell
/// size and phase apart.
#[test]
fn a_harmonic_at_half_the_sample_rate_is_not_a_number() {
    for k in 0..24 {
        let phi = 2.0 * PI * crate::draw::uniform("nyquist", &[&k]);
        let phi = if k == 0 { PI / 2.0 } else { phi };
        let r = sampled(16000, 16e-3, |t| {
            let w = 2.0 * PI * 1e3 * t;
            fs_libm::sin(w) + 0.1 * fs_libm::sin(2.0 * w + phi)
        });
        for (points, window) in [(64, Win::Rect), (128, Win::Rect), (128, Win::Hann)] {
            let o = DistortionOptions {
                freq: Some(1e3),
                harmonics: 2,
                points: Some(points),
                window: Some(window),
                ..opts()
            };
            let rep = analyze(&r, &o);
            let s = one(&rep);
            if points == 64 {
                assert!(
                    s.harmonics.is_empty() && s.thd.is_none(),
                    "{k}: {:?}",
                    s.harmonics
                );
                let n = rep.notices().join(" ");
                assert!(
                    n.contains("at or above the Nyquist") && n.contains("no THD"),
                    "{n}"
                );
            } else {
                assert!(
                    (s.harmonics[0].amplitude - 0.1).abs() < 2e-4,
                    "{k} {window:?}"
                );
                assert!((s.thd.unwrap() - 0.1).abs() < 2e-4, "{k} {window:?}");
            }
        }
    }
}

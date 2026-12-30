//! `noise` against closed-form references (white noise of known variance, a sine of known
//! power, the integral of a linear density) and LTspice's `.meas NOISE INTEG` on LTspice's own
//! `.noise` spectrum (tests/fixtures/ltspice/noise/nz_rc.json), plus the failure paths.

use super::*;
use crate::input::{Run, RunSet, Signal};
use std::f64::consts::PI;

fn set(x: Vec<f64>, ys: Vec<(&str, Vec<f64>)>) -> RunSet {
    RunSet {
        source: "synthetic".into(),
        runs: vec![Run {
            step: 1,
            label: None,
            x,
            signals: ys
                .into_iter()
                .map(|(n, y)| Signal {
                    name: n.into(),
                    unit: "V".into(),
                    y,
                })
                .collect(),
        }],
    }
}

fn opts() -> NoiseOptions {
    NoiseOptions {
        signals: vec!["V(out)".into()],
        ..Default::default()
    }
}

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

/// White noise of rms `sd` at `fs` (uniform grid, `n` points) plus a DC offset.
fn white(n: usize, fs: f64, sd: f64, seed: u64) -> RunSet {
    let mut g = Lcg(seed);
    let x: Vec<f64> = (0..n).map(|i| i as f64 / fs).collect();
    let y = (0..n).map(|_| 0.7 + g.next() * sd * 12f64.sqrt()).collect();
    set(x, vec![("V(out)", y)])
}

#[test]
fn white_noise_level_and_band_power() {
    // 2^18 samples at 1 MHz, rms 1 mV: PSD = 2 sd^2 / fs = 2e-12 V^2/Hz, total power sd^2,
    // the band [125k, 250k] a quarter of it. Default segment 65536 -> 7 segments x 32768
    // bins: the quarter band scatters by ~1/sqrt(7 * 8192 / 1.5) = 0.5 %; tolerance 3 %.
    let (fs, sd) = (1e6, 1e-3);
    let rs = white(1 << 18, fs, sd, 7);
    let o = NoiseOptions {
        bands: vec![(0.0, fs / 2.0), (125e3, 250e3)],
        ..opts()
    };
    let rep = analyze(&rs, &o);
    assert!(rep.all_ok(), "{:?}", rep.notices());
    let s = &rep.runs[0].signals[0];
    let w = s.welch.as_ref().unwrap();
    assert!((w.fs / fs - 1.0).abs() < 1e-12, "{}", w.fs);
    assert_eq!((w.segment, w.segments), (1 << 16, 7));
    let mean_psd = w.psd[1..w.psd.len() - 1].iter().sum::<f64>() / (w.psd.len() - 2) as f64;
    assert!((mean_psd / 2e-12 - 1.0).abs() < 0.03, "psd {mean_psd}");
    let p_all = s.bands[0].power.unwrap();
    let p_q = s.bands[1].power.unwrap();
    assert!((p_all / (sd * sd) - 1.0).abs() < 0.03, "{p_all}");
    assert!((p_q / (sd * sd / 4.0) - 1.0).abs() < 0.03, "{p_q}");
    assert!((s.bands[0].rms.unwrap() / sd - 1.0).abs() < 0.02);
    let d = s.bands[1].density.unwrap();
    assert!((d / 2e-12f64.sqrt() - 1.0).abs() < 0.03, "{d}");
    // every window gives the same level (power normalisation)
    for win in [Win::Rect, Win::Hamming, Win::Blackman] {
        let rep = analyze(
            &rs,
            &NoiseOptions {
                window: win,
                ..o.clone()
            },
        );
        let p = rep.runs[0].signals[0].bands[0].power.unwrap();
        assert!((p / (sd * sd) - 1.0).abs() < 0.03, "{win:?}: {p}");
    }
}

#[test]
fn sine_power_lands_in_its_band() {
    // A = 0.1 at 12.345 kHz (off-bin), fs = 1 MHz: band power A^2 / 2 within 1 % (Hann lobe
    // inside the band), nothing outside it
    let fs = 1e6;
    let x: Vec<f64> = (0..1 << 16).map(|i| i as f64 / fs).collect();
    let y = x
        .iter()
        .map(|&t| 0.1 * fs_libm::sin(2.0 * PI * 12.345e3 * t))
        .collect();
    let rep = analyze(
        &set(x, vec![("V(out)", y)]),
        &NoiseOptions {
            bands: vec![(10e3, 15e3), (50e3, 100e3)],
            ..opts()
        },
    );
    let s = &rep.runs[0].signals[0];
    let p = s.bands[0].power.unwrap();
    assert!((p / 5e-3 - 1.0).abs() < 0.01, "{p}");
    assert!(s.bands[1].power.unwrap() < 1e-9 * 5e-3, "{:?}", s.bands[1]);
}

#[test]
fn integral_of_a_linear_density() {
    // y = 1 + t on [0, 2]: int y^2 = ((3)^3 - 1) / 3 = 26 / 3; [0.5, 1.5]: (2.5^3 - 1.5^3) / 3
    let x = [0.0, 1.0, 2.0];
    let y = [1.0, 2.0, 3.0];
    assert!((integral_sq(&x, &y, 0.0, 2.0) - 26.0 / 3.0).abs() < 1e-14);
    let want = (2.5f64 * 2.5 * 2.5 - 1.5 * 1.5 * 1.5) / 3.0;
    assert!((integral_sq(&x, &y, 0.5, 1.5) - want).abs() < 1e-14);
}

/// LTspice 17.2.4's own `.noise` spectrum of tests/decks/noise/nz_rc.net and its `.meas NOISE
/// INTEG` results: a1 = INTEG V(onoise) over the sweep, a2 FROM 100 TO 30k, a3 INTEG
/// V(inoise). The band integration reproduces LTspice's 6 printed digits (tolerance 5e-6
/// relative, half a unit in the 6th digit).
#[test]
fn matches_ltspice_noise_integ_on_its_own_spectrum() {
    let path = fs_spec::manifest_dir!().join("../../tests/fixtures/ltspice/noise/nz_rc.json");
    let j: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let names: Vec<String> = j["names"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    let rows = j["rows"].as_array().unwrap();
    let col = |n: &str| {
        let i = names.iter().position(|c| c == n).unwrap();
        rows.iter()
            .map(|r| r[i].as_f64().unwrap())
            .collect::<Vec<f64>>()
    };
    let rs = set(
        col("frequency"),
        vec![
            ("V(onoise)", col("v(onoise)")),
            ("V(inoise)", col("v(inoise)")),
        ],
    );
    let o = NoiseOptions {
        signals: vec!["V(onoise)".into(), "V(inoise)".into()],
        spectrum: true,
        ..Default::default()
    };
    let rep = analyze(&rs, &o);
    assert!(rep.all_ok(), "{:?}", rep.notices());
    let close = |v: f64, lt: f64| (v / lt - 1.0).abs() < 5e-6;
    let a1 = rep.runs[0].signals[0].bands[0].rms.unwrap();
    let a3 = rep.runs[0].signals[1].bands[0].rms.unwrap();
    assert!(close(a1, 6.49278e-07), "a1 {a1}");
    assert!(close(a3, 1.28748e-05), "a3 {a3}");
    let rep = analyze(
        &rs,
        &NoiseOptions {
            bands: vec![(100.0, 30e3)],
            ..o.clone()
        },
    );
    let a2 = rep.runs[0].signals[0].bands[0].rms.unwrap();
    assert!(close(a2, 6.26164e-07), "a2 {a2}");
    // a band reaching past the sweep is clipped, loudly (LTspice a11 FROM 1 TO 2Meg FAILs)
    let rep = analyze(
        &rs,
        &NoiseOptions {
            bands: vec![(1.0, 2e6), (2e6, 3e6)],
            ..o
        },
    );
    let b = &rep.runs[0].signals[0].bands;
    assert!(close(b[0].rms.unwrap(), 6.49278e-07));
    assert_eq!(b[0].used, Some((10.0, 1e6)));
    assert!(b[1].rms.is_none());
    let n = rep.notices();
    assert!(
        n.iter().any(|m| m.contains("clipped to the spectrum")),
        "{n:?}"
    );
    assert!(
        n.iter().any(|m| m.contains("outside the spectrum")),
        "{n:?}"
    );
    assert!(!rep.all_ok());
}

#[test]
fn failure_paths_are_loud_and_null() {
    // too short for Welch
    let rs = white(40, 1e6, 1e-3, 1);
    let rep = analyze(&rs, &opts());
    let s = &rep.runs[0].signals[0];
    assert!(
        s.error.as_deref().unwrap().starts_with("too short"),
        "{s:?}"
    );
    assert!(s.bands.is_empty() && !rep.all_ok());
    assert!(rep.json().contains("\"welch\":null"));
    // a segment longer than the record
    let rs = white(1000, 1e6, 1e-3, 1);
    let rep = analyze(
        &rs,
        &NoiseOptions {
            segment: Some(4096),
            ..opts()
        },
    );
    assert!(
        rep.runs[0].signals[0]
            .error
            .as_deref()
            .unwrap()
            .contains("longer than the record")
    );
    // a band narrower than a bin, a band above Nyquist
    let rs = white(4096, 1e6, 1e-3, 1);
    let rep = analyze(
        &rs,
        &NoiseOptions {
            bands: vec![(1000.0, 1001.0), (600e3, 700e3)],
            ..opts()
        },
    );
    let b = &rep.runs[0].signals[0].bands;
    assert!(b[0].power.is_none() && b[1].power.is_none(), "{b:?}");
    assert!(rep.meas_lines().contains(": null"));
    assert_eq!(
        rep.notices()
            .iter()
            .filter(|n| n.contains("holds less than one bin"))
            .count(),
        2
    );
    // NaN
    let mut rs = white(4096, 1e6, 1e-3, 1);
    rs.runs[0].signals[0].y[7] = f64::NAN;
    let rep = analyze(&rs, &opts());
    assert!(
        rep.runs[0].signals[0]
            .error
            .as_deref()
            .unwrap()
            .contains("not finite")
    );
    // empty window
    let rs = white(4096, 1e6, 1e-3, 1);
    let rep = analyze(
        &rs,
        &NoiseOptions {
            from: Some(1.0),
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
    // time limits on a spectrum
    let rep = analyze(
        &rs,
        &NoiseOptions {
            spectrum: true,
            to: Some(1e-3),
            ..opts()
        },
    );
    assert!(
        rep.runs[0]
            .error
            .as_deref()
            .unwrap()
            .contains("time limits")
    );
}

#[test]
fn coarse_raw_steps_are_flagged() {
    // a raw with one 50 us gap in a 1 us grid: the resampled PSD is low-passed there
    let mut x: Vec<f64> = (0..2000).map(|i| i as f64 * 1e-6).collect();
    x.push(2049e-6);
    x.extend((2050..4000).map(|i| i as f64 * 1e-6));
    let y = x
        .iter()
        .map(|&t| fs_libm::sin(2.0 * PI * 1e4 * t))
        .collect();
    let rep = analyze(
        &set(x, vec![("V(out)", y)]),
        &NoiseOptions {
            fs: Some(1e6),
            ..opts()
        },
    );
    assert!(
        rep.notices()
            .iter()
            .any(|n| n.contains("attenuates the PSD")),
        "{:?}",
        rep.notices()
    );
}

#[test]
fn validate_rejects_bad_options() {
    for o in [
        NoiseOptions::default(),
        NoiseOptions {
            fs: Some(0.0),
            ..opts()
        },
        NoiseOptions {
            segment: Some(1000),
            ..opts()
        },
        NoiseOptions {
            bands: vec![(2.0, 1.0)],
            ..opts()
        },
    ] {
        assert!(o.validate().is_err(), "{o:?}");
    }
    assert!(opts().validate().is_ok());
}

/// The density of white noise is 2 sd^2 / fs in every band, however few bins it has and
/// wherever its ends are; the power is that times the width. The spread of a band of n bins is
/// about 1 / sqrt(n segments / 1.5) (Hann, half overlap): the limit is five times that.
#[test]
fn a_band_of_few_bins_has_the_density_of_the_noise() {
    let (fs, sd, seg) = (1024.0, 0.3, 64usize);
    let rs = white(1 << 17, fs, sd, 11);
    let df = fs / seg as f64; // 16 Hz, Nyquist 512 Hz
    let s0 = 2.0 * sd * sd / fs;
    let mut g = Lcg(5);
    let mut bands = vec![
        (df, 2.0 * df),
        (10.0 * df, 20.0 * df),
        (31.0 * df, 32.0 * df),
        (0.0, 512.0),
    ];
    for _ in 0..200 {
        let a = 2.0 * df + (g.next() + 0.5) * 300.0;
        bands.push((a, a + df * (1.0 + (g.next() + 0.5) * 8.0)));
    }
    let o = NoiseOptions {
        bands: bands.clone(),
        segment: Some(seg),
        fs: Some(fs),
        ..opts()
    };
    let rep = analyze(&rs, &o);
    let s = &rep.runs[0].signals[0];
    let w = s.welch.as_ref().unwrap();
    for ((lo, hi), b) in bands.iter().zip(&s.bands) {
        let bins = (hi - lo) / df;
        let mut tol = 5.0 / (bins * w.segments as f64 / 1.5).sqrt();
        if *lo < 1.5 * df {
            // detrending empties X_0, of which Hann puts 1/4 of 3/2 into bin 1: 1/6 of bin 1 and
            // 2/3 of the DC cell (half a bin) are missing
            let half_dc = (1.0 / 3.0) * if *lo == 0.0 { 1.0 } else { 0.0 };
            tol += (1.0 / 6.0 + half_dc) / bins;
        }
        let p = b.power.unwrap() / (s0 * (hi - lo));
        assert!((p - 1.0).abs() < tol, "[{lo}, {hi}] Hz: {p}, limit {tol}");
        let d = b.density.unwrap() / s0.sqrt();
        assert!((d - 1.0).abs() < tol, "[{lo}, {hi}] Hz: {d}");
    }
    // bands that touch add up
    let two = |a: f64, m: f64, b: f64| {
        let part = |lo, hi| welch_band(w, lo, hi).1.unwrap();
        let all = part(a, b);
        assert!((part(a, m) + part(m, b) - all).abs() < 1e-12 * all);
    };
    for _ in 0..50 {
        let (x, y) = (g.next() + 0.5, g.next() + 0.5);
        two(x * 100.0, 200.0 + y * 100.0, 400.0 + x * 112.0);
    }
    // the bin at Nyquist has the density of the others (it said half of it)
    let nyq = w.psd[seg / 2] / s0;
    assert!(
        (nyq - 1.0).abs() < 5.0 / (w.segments as f64 / 3.0).sqrt(),
        "{nyq}"
    );
    // the whole spectrum but DC holds the variance, less what the detrending takes
    let rep = analyze(&rs, &NoiseOptions { bands: vec![], ..o });
    let p = rep.runs[0].signals[0].bands[0].power.unwrap() / (sd * sd);
    assert!((p - 1.0).abs() < 0.03, "{p}");
}

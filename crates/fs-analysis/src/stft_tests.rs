//! Closed-form reference vectors for `stft` (LTspice has no STFT): stationary sine vs fs-dsp
//! `spectrum` (bit-identical frames), linear chirp (instantaneous frequency per frame), tone
//! step at a known time, and the failure paths.

use super::*;
use crate::input::{Run, Signal};
use fs_libm::sin;
use std::f64::consts::PI;

fn set(x: Vec<f64>, y: Vec<f64>) -> RunSet {
    RunSet {
        source: "t.raw".into(),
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

fn opts() -> StftOptions {
    StftOptions {
        signals: vec!["V(out)".into()],
        ..StftOptions::default()
    }
}

/// Uniform samples of f over [0, t_end], n points.
fn sampled(n: usize, t_end: f64, f: impl Fn(f64) -> f64) -> (Vec<f64>, Vec<f64>) {
    let x: Vec<f64> = (0..n).map(|i| t_end * i as f64 / (n - 1) as f64).collect();
    let y = x.iter().map(|&t| f(t)).collect();
    (x, y)
}

#[test]
fn frames_are_bit_identical_to_fs_dsp_spectrum() {
    // irregular time steps: frames must match the whole-array spectrum bit for bit
    let x: Vec<f64> = (0..5000)
        .map(|i| {
            let i = i as f64;
            1e-3 * (i + 0.3 * sin(i * 0.7)) / 5000.0
        })
        .collect();
    let y: Vec<f64> = x.iter().map(|&t| sin(2.0 * PI * 37e3 * t) + 0.1).collect();
    let (lo, hi) = (x[0], x[x.len() - 1]);
    let s = set(x.clone(), y.clone());
    let mut o = opts();
    o.points = Some(256);
    o.frame = Some(1e-4);
    o.overlap = 0.25;
    let r = analyze(&s, &o).unwrap();
    let p = r.plan.clone().unwrap();
    assert_eq!((p.k0, p.k1), (0, 128));
    let sig = &r.runs[0].signals[0];
    assert!(r.runs[0].starts.len() > 10);
    for (j, &t0) in r.runs[0].starts.iter().enumerate() {
        let sp = spectrum(&x, &y, 256, Window::Hann, t0, t0 + 1e-4);
        for k in 0..=128 {
            assert_eq!(sig.db[j * 129 + k].to_bits(), db(sp.mag[k]).to_bits());
        }
    }
    // one frame over the whole window: `fastspice fft --points 256 --db` of the run
    o.frame = Some(hi - lo);
    let r = analyze(&s, &o).unwrap();
    let sp = spectrum(&x, &y, 256, Window::Hann, lo, hi);
    assert_eq!(r.runs[0].starts.len(), 1);
    let got: Vec<u64> = r.runs[0].signals[0]
        .db
        .iter()
        .map(|v| v.to_bits())
        .collect();
    let want: Vec<u64> = sp.mag.iter().map(|&m| db(m).to_bits()).collect();
    assert_eq!(got, want);
}

#[test]
fn stationary_sine_same_peak_as_whole_fft() {
    // 1 V sine on bin 40 of a 1 ms / 1024-point frame: every frame peaks at 0 dB (Hann,
    // bin-centred) like the FFT of (almost) the whole run; tolerance 0.02 dB (linear interpolation of
    // 100+ samples per period)
    let (frame, n) = (1e-3, 1024usize);
    let df = (n - 1) as f64 / (n as f64 * frame);
    let f = 40.0 * df;
    let (x, y) = sampled(200_001, 20e-3, |t| sin(2.0 * PI * f * t));
    let s = set(x.clone(), y.clone());
    let mut o = opts();
    o.frame = Some(frame);
    o.points = Some(n);
    let r = analyze(&s, &o).unwrap();
    let sig = &r.runs[0].signals[0];
    assert_eq!(r.runs[0].starts.len(), 39);
    // `fastspice fft` over [0, tw] with f on its bin 780 (tw = 780 (nw - 1) / (nw f) < 20 ms)
    let nw = 1usize << 18;
    let tw = 780.0 * (nw - 1) as f64 / (nw as f64 * f);
    let whole = spectrum(&x, &y, nw, Window::Hann, 0.0, tw);
    let wpk = whole
        .mag
        .iter()
        .copied()
        .fold(0.0, |a, b| if b > a { b } else { a });
    for (pf, pd) in sig.peak_f.iter().zip(&sig.peak_db) {
        assert!((pf.unwrap() - f).abs() < 1e-6 * f, "{pf:?}");
        assert!(pd.unwrap().abs() < 0.02, "{pd:?}");
        assert!(
            (pd.unwrap() - db(wpk)).abs() < 0.03,
            "{pd:?} vs {}",
            db(wpk)
        );
    }
}

#[test]
fn chirp_tracks_the_instantaneous_frequency() {
    // f(t) = f0 + k t, 1 kHz to 5 kHz over 1 s; the peak of each frame within one bin of
    // f(frame centre) (bin quantisation df / 2; the sweep over the frame is symmetric)
    let (f0, k) = (1e3, 4e3);
    let (x, y) = sampled(100_001, 1.0, |t| sin(2.0 * PI * (f0 * t + 0.5 * k * t * t)));
    let mut o = opts();
    o.frame = Some(0.05);
    o.points = Some(4096);
    o.fmin = Some(500.0);
    o.fmax = Some(6e3);
    let r = analyze(&set(x, y), &o).unwrap();
    let p = r.plan.clone().unwrap();
    let run = &r.runs[0];
    assert_eq!(run.starts.len(), 39);
    let mut worst = 0.0f64;
    for (j, t0) in run.starts.iter().enumerate() {
        let tc = t0 + 0.025;
        let e = (run.signals[0].peak_f[j].unwrap() - (f0 + k * tc)).abs();
        if e / p.df > worst {
            worst = e / p.df;
        }
    }
    assert!(worst <= 1.0, "worst {worst} bins (df {})", p.df);
}

#[test]
fn tone_step_at_a_known_time() {
    // tone A (1 V, bin 20) before ts = 10.3 ms, tone B (0.5 V, bin 70) after: frames wholly
    // before peak at A with 0 dB, wholly after at B with -6.02 dB (0.03 dB), and A's bin is
    // below -80 dB after the step
    let (frame, n) = (2e-3, 512usize);
    let df = (n - 1) as f64 / (n as f64 * frame);
    let (fa, fb, ts) = (20.0 * df, 70.0 * df, 10.3e-3);
    let (x, y) = sampled(40_001, 20e-3, |t| {
        if t < ts {
            sin(2.0 * PI * fa * t)
        } else {
            0.5 * sin(2.0 * PI * fb * t)
        }
    });
    let mut o = opts();
    o.frame = Some(frame);
    o.points = Some(n);
    let r = analyze(&set(x, y), &o).unwrap();
    let run = &r.runs[0];
    let sig = &run.signals[0];
    let bins = r.plan.as_ref().unwrap().bins();
    let (mut before, mut after) = (0, 0);
    for (j, &t0) in run.starts.iter().enumerate() {
        let (pf, pd) = (sig.peak_f[j].unwrap(), sig.peak_db[j].unwrap());
        if t0 + frame < ts {
            before += 1;
            assert!(
                (pf - fa).abs() < 1e-6 * fa && pd.abs() < 0.03,
                "{j}: {pf} {pd}"
            );
        } else if t0 > ts {
            after += 1;
            assert!((pf - fb).abs() < 1e-6 * fb, "{j}: {pf}");
            assert!((pd - db(0.5)).abs() < 0.03, "{j}: {pd}");
            assert!(
                sig.db[j * bins + 20] < -80.0,
                "{j}: {}",
                sig.db[j * bins + 20]
            );
        }
    }
    assert_eq!((before, after), (9, 8));
}

#[test]
fn failure_paths_are_loud_and_null() {
    let (x, y) = sampled(1001, 1e-3, |t| t);
    // frame longer than the run
    let mut o = opts();
    o.frame = Some(2e-3);
    let r = analyze(&set(x.clone(), y.clone()), &o).unwrap();
    assert!(
        r.runs[0]
            .error
            .as_deref()
            .unwrap()
            .contains("longer than the window")
    );
    assert!(r.any_failed() && !r.notices().is_empty());
    let j: serde_json::Value = serde_json::from_str(&r.json(false)).unwrap();
    assert!(j["runs"][0]["frames"].is_null() && j["runs"][0]["t"].is_null());
    // too few points
    let r = analyze(&set(vec![0.0, 1.0, 2.0], vec![0.0; 3]), &opts()).unwrap();
    assert!(
        r.runs[0]
            .error
            .as_deref()
            .unwrap()
            .contains("too few points")
    );
    assert!(r.plan.is_none() && r.any_failed());
    // empty window
    let mut o = opts();
    o.from = Some(5e-3);
    let r = analyze(&set(x.clone(), y.clone()), &o).unwrap();
    assert!(r.runs[0].error.as_deref().unwrap().contains("empty window"));
    // NaN in the window: the signal is null, the run still reports its frames
    let mut yn = y.clone();
    yn[500] = f64::NAN;
    let r = analyze(&set(x.clone(), yn), &opts()).unwrap();
    let s = &r.runs[0].signals[0];
    assert!(s.error.as_deref().unwrap().contains("non-finite") && s.db.is_empty());
    let j: serde_json::Value = serde_json::from_str(&r.json(false)).unwrap();
    assert!(j["runs"][0]["signals"][0]["db"].is_null());
    assert_eq!(j["runs"][0]["signals"][0]["status"], "failed");
    assert!(r.notices().iter().any(|n| n.contains("non-finite")));
    // NaN outside the window is fine
    let mut yn = y.clone();
    yn[900] = f64::NAN;
    let mut o = opts();
    o.to = Some(0.5e-3);
    let r = analyze(&set(x.clone(), yn), &o).unwrap();
    assert!(!r.any_failed());
    // no bin in the frequency range
    let mut o = opts();
    o.fmin = Some(1e12);
    assert!(matches!(
        analyze(&set(x.clone(), y.clone()), &o),
        Err(StftError::NoBins(_))
    ));
    // option checks
    for bad in [
        StftOptions {
            overlap: 1.0,
            ..opts()
        },
        StftOptions {
            points: Some(1000),
            ..opts()
        },
        StftOptions {
            frame: Some(-1.0),
            ..opts()
        },
        StftOptions {
            fmin: Some(2.0),
            fmax: Some(1.0),
            ..opts()
        },
        StftOptions {
            max_cells: 0,
            ..opts()
        },
        StftOptions::default(),
    ] {
        assert!(bad.validate().is_err(), "{bad:?}");
    }
    assert!(opts().validate().is_ok());
}

#[test]
fn size_guard_refuses_or_decimates_loudly() {
    let (x, y) = sampled(100_001, 1.0, |t| sin(2.0 * PI * 1e3 * t));
    let s = set(x, y);
    let mut o = opts();
    o.frame = Some(0.01);
    o.points = Some(1024);
    o.hop = Some(1e-4);
    o.max_cells = 100_000;
    // 9901 frames x 513 bins > 100000
    match analyze(&s, &o) {
        Err(StftError::TooLarge(m)) => assert!(m.contains("--max-cells 100000"), "{m}"),
        other => panic!("{other:?}"),
    }
    o.decimate = true;
    let r = analyze(&s, &o).unwrap();
    let p = r.plan.clone().unwrap();
    assert!(p.cells <= 100_000 && p.decimation > 1, "{p:?}");
    // the smallest factor: one less does not fit
    let frames_less = frames(1.0, 0.01, 1e-4 * (p.decimation - 1) as f64);
    assert!(frames_less * 513 > 100_000);
    assert_eq!(p.cells, r.runs[0].starts.len() * 513);
    assert!(r.notices().iter().any(|n| n.contains("DECIMATED")));
    // too large even with one frame
    o.max_cells = 100;
    assert!(matches!(analyze(&s, &o), Err(StftError::TooLarge(_))));
}

#[test]
fn defaults_and_json_and_bin_agree() {
    let (x, y) = sampled(10_001, 1e-2, |t| sin(2.0 * PI * 3e3 * t));
    let mut o = opts();
    o.fmax = Some(10e3);
    let r = analyze(&set(x, y), &o).unwrap();
    let p = r.plan.clone().unwrap();
    // default frame = window / 16, N = pow2 >= the stored points of a frame (626 -> 1024),
    // hop = frame / 2
    assert_eq!(p.points, 1024);
    assert!((p.frame - 1e-2 / 16.0).abs() < 1e-18 && (p.hop - p.frame / 2.0).abs() < 1e-18);
    assert_eq!(r.runs[0].starts.len(), 31);
    let sig = &r.runs[0].signals[0];
    let j: serde_json::Value = serde_json::from_str(&r.json(false)).unwrap();
    assert_eq!(j["kind"], "stft");
    assert_eq!(j["format"], crate::FORMAT);
    let grid = j["runs"][0]["signals"][0]["db"].as_array().unwrap();
    assert_eq!(grid.len(), r.runs[0].starts.len());
    assert_eq!(grid[0].as_array().unwrap().len(), p.bins());
    assert_eq!(grid[1][3].as_f64().unwrap(), sig.db[p.bins() + 3]);
    let jb: serde_json::Value = serde_json::from_str(&r.json(true)).unwrap();
    assert!(jb["runs"][0]["signals"][0]["db"].is_null());
    assert_eq!(jb["runs"][0]["signals"][0]["offset"], 0);
    assert_eq!(jb["options"]["bin"], "f32le");
    let b = r.bin();
    assert_eq!(b.len(), p.cells * 4);
    let i = 4 * (p.bins() + 3);
    let v = f32::from_le_bytes(b[i..i + 4].try_into().unwrap());
    assert_eq!(v, sig.db[p.bins() + 3] as f32);
    assert!(r.meas_lines().contains("stft(V(out)): 31 frames x "));
}

#[test]
#[ignore = "timing: cargo test -p fs-analysis --release stft_timing -- --ignored --nocapture"]
fn stft_timing_1m_points() {
    let (x, y) = sampled(1_000_001, 1.0, |t| {
        sin(2.0 * PI * (1e3 * t + 0.5 * 4e4 * t * t))
    });
    let s = set(x, y);
    for (frame, overlap) in [(1e-3, 0.5), (4e-3, 0.75)] {
        let mut o = opts();
        o.frame = Some(frame);
        o.overlap = overlap;
        let t0 = std::time::Instant::now();
        let r = analyze(&s, &o).unwrap();
        let t1 = t0.elapsed();
        let j = r.json(false);
        let t2 = t0.elapsed();
        let b = r.bin();
        let t3 = t0.elapsed();
        let p = r.plan.unwrap();
        println!(
            "stft timing: 1M points, frame {frame:e} N {} overlap {overlap}: {} frames x {} \
             bins = {} cells; analyze {:.3} s, json {:.3} s ({} MB), bin {:.3} s ({} MB)",
            p.points,
            r.runs[0].starts.len(),
            p.bins(),
            p.cells,
            t1.as_secs_f64(),
            (t2 - t1).as_secs_f64(),
            j.len() >> 20,
            (t3 - t2).as_secs_f64(),
            b.len() >> 20
        );
    }
}

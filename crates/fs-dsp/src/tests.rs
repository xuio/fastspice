use crate::fft::{FftPlan, fft_in_place, fft_reference, plan};
use crate::spectrum::{Window, rfft, spectrum, window};
use std::f64::consts::PI;

fn lcg(seed: u64) -> impl FnMut() -> f64 {
    let mut s = seed;
    move || {
        s = s
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (s >> 11) as f64 / (1u64 << 53) as f64 - 0.5
    }
}

/// The planned FFT gives exactly the reference loop's bits, for every size up to 2^16 and
/// inputs with zeros, huge / tiny magnitudes and signed zeros.
#[test]
fn planned_fft_is_bit_identical_to_reference() {
    let mut r = lcg(7);
    for p in 0..=16 {
        let n = 1usize << p;
        for kind in 0..3 {
            let re0: Vec<f64> = (0..n)
                .map(|i| match kind {
                    0 => r(),
                    1 => {
                        if i % 3 == 0 {
                            -0.0
                        } else {
                            r() * 1e200
                        }
                    }
                    _ => {
                        if i < n / 2 {
                            r() * 1e-300
                        } else {
                            0.0
                        }
                    }
                })
                .collect();
            let im0: Vec<f64> = (0..n).map(|_| if kind == 2 { 0.0 } else { r() }).collect();
            let (mut a, mut b) = (re0.clone(), im0.clone());
            fft_reference(&mut a, &mut b);
            let (mut c, mut d) = (re0.clone(), im0.clone());
            fft_in_place(&mut c, &mut d);
            let (mut e, mut f) = (re0, im0);
            FftPlan::new(n).forward(&mut e, &mut f);
            for i in 0..n {
                assert_eq!(a[i].to_bits(), c[i].to_bits(), "re n {n} kind {kind} i {i}");
                assert_eq!(b[i].to_bits(), d[i].to_bits(), "im n {n} kind {kind} i {i}");
                assert_eq!(a[i].to_bits(), e[i].to_bits());
                assert_eq!(b[i].to_bits(), f[i].to_bits());
            }
        }
    }
}

/// The plan cache returns the same plan for a size, and plans from several threads agree.
#[test]
fn plan_cache_is_shared_and_thread_safe() {
    let a = plan(1024);
    let b = plan(1024);
    assert!(std::sync::Arc::ptr_eq(&a, &b));
    let outs: Vec<Vec<u64>> = std::thread::scope(|s| {
        let hs: Vec<_> = (0..4)
            .map(|_| {
                s.spawn(move || {
                    let mut out = vec![];
                    for p in [5usize, 9, 12, 9, 5, 13, 3, 11, 10, 12] {
                        let n = 1 << p;
                        let mut re: Vec<f64> = (0..n).map(|i| i as f64).collect();
                        let mut im = vec![0.0; n];
                        fft_in_place(&mut re, &mut im);
                        out.extend(re.iter().chain(&im).map(|v| v.to_bits()));
                    }
                    out
                })
            })
            .collect();
        hs.into_iter().map(|h| h.join().unwrap()).collect()
    });
    assert!(outs.windows(2).all(|w| w[0] == w[1]));
}

/// The real FFT matches the complex FFT of the same real sequence to rounding.
#[test]
fn rfft_matches_complex_fft() {
    let mut r = lcg(11);
    for p in 1..=14 {
        let n = 1usize << p;
        let x: Vec<f64> = (0..n).map(|_| r()).collect();
        let (re, im) = rfft(&x);
        let (mut cr, mut ci) = (x.clone(), vec![0.0; n]);
        fft_in_place(&mut cr, &mut ci);
        // the reference FFT's twiddle recurrence drifts ~ n eps over a stage: tolerance ~ n
        let scale = n as f64;
        for k in 0..=n / 2 {
            assert!((re[k] - cr[k]).abs() < 1e-14 * scale, "n {n} k {k} re");
            assert!((im[k] - ci[k]).abs() < 1e-14 * scale, "n {n} k {k} im");
        }
    }
}

/// A sine of amplitude A on a bin reads A (rect window) and A within the window's scalloping
/// for the others; DC reads the mean.
#[test]
fn spectrum_reads_sine_amplitude() {
    let n = 4096;
    let t1 = 1e-3;
    let x: Vec<f64> = (0..n).map(|i| t1 * i as f64 / (n - 1) as f64).collect();
    let dt = t1 / (n - 1) as f64;
    let f = 50.0 / (n as f64 * dt);
    let y: Vec<f64> = x
        .iter()
        .map(|&t| 0.25 + 1.5 * fs_libm::sin(2.0 * PI * f * t))
        .collect();
    let s = spectrum(&x, &y, n, Window::Rect, 0.0, t1);
    assert!((s.mag[50] - 1.5).abs() < 1e-9, "rect {}", s.mag[50]);
    assert!((s.mag[0] - 0.25).abs() < 1e-9, "dc {}", s.mag[0]);
    for w in [Window::Hann, Window::Hamming, Window::Blackman] {
        let s = spectrum(&x, &y, n, w, 0.0, t1);
        assert!((s.mag[50] - 1.5).abs() < 2e-3, "{w:?} {}", s.mag[50]);
    }
    assert!((s.df - f / 50.0).abs() < 1e-9 * s.df);
    assert_eq!(Window::parse("Hann"), Some(Window::Hann));
    assert_eq!(window(Window::Hann, 8).w.len(), 8);
}

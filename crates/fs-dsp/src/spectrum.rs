//! Uniform resampling, windows, the real-input FFT and one-sided amplitude spectra.

use crate::cache::Lru;
use crate::fft::plan;
use std::f64::consts::PI;
use std::sync::Arc;

/// Linear resampling of (x, y) (ascending x) to `n` evenly spaced points over [x0, x1]
/// (point i at x0 + i (x1 - x0) / (n - 1)); outside the data the end values are held.
pub fn resample(x: &[f64], y: &[f64], n: usize, x0: f64, x1: f64) -> Vec<f64> {
    let mut out = vec![0.0; n];
    resample_into(x, y, x0, x1, &mut out);
    out
}

/// [`resample`] into `out` (n = out.len()).
pub fn resample_into(x: &[f64], y: &[f64], x0: f64, x1: f64, out: &mut [f64]) {
    let n = out.len();
    if x.is_empty() {
        out.fill(0.0);
        return;
    }
    let dt = if n > 1 {
        (x1 - x0) / (n - 1) as f64
    } else {
        0.0
    };
    let last = x.len() - 1;
    let mut j = 0usize;
    for (i, o) in out.iter_mut().enumerate() {
        let t = x0 + i as f64 * dt;
        while j + 1 < last && x[j + 1] < t {
            j += 1;
        }
        let k = (j + 1).min(last);
        let (xa, xb) = (x[j], x[k]);
        let f = if xb > xa {
            let r = (t - xa) / (xb - xa);
            r.clamp(0.0, 1.0)
        } else {
            0.0
        };
        *o = y[j] + f * (y[k] - y[j]);
    }
}

/// Analysis windows (symmetric, over n points: w(0) = w(n - 1)).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Window {
    Rect,
    Hann,
    Hamming,
    Blackman,
}

impl Window {
    /// All windows, in the web view's order.
    pub const ALL: [Window; 4] = [
        Window::Rect,
        Window::Hann,
        Window::Hamming,
        Window::Blackman,
    ];

    /// The window by its name (`rect`, `hann`, `hamming`, `blackman`; case-insensitive).
    pub fn parse(s: &str) -> Option<Window> {
        Window::ALL
            .into_iter()
            .find(|w| w.name().eq_ignore_ascii_case(s.trim()))
    }

    /// Its name (as [`Window::parse`] accepts).
    pub fn name(self) -> &'static str {
        match self {
            Window::Rect => "rect",
            Window::Hann => "hann",
            Window::Hamming => "hamming",
            Window::Blackman => "blackman",
        }
    }

    /// Coefficient i of n (k = 2 pi / (n - 1)): hann 0.5 - 0.5 cos(k i), hamming
    /// 0.54 - 0.46 cos(k i), blackman 0.42 - 0.5 cos(k i) + 0.08 cos(2 k i), rect 1.
    pub fn coeff(self, i: usize, n: usize) -> f64 {
        let k = if n > 1 {
            (2.0 * PI) / (n - 1) as f64
        } else {
            0.0
        };
        let a = k * i as f64;
        match self {
            Window::Rect => 1.0,
            Window::Hann => 0.5 - 0.5 * fs_libm::cos(a),
            Window::Hamming => 0.54 - 0.46 * fs_libm::cos(a),
            Window::Blackman => 0.42 - 0.5 * fs_libm::cos(a) + 0.08 * fs_libm::cos(2.0 * a),
        }
    }
}

/// Window coefficients and their sum.
#[derive(Debug)]
pub struct WindowTable {
    pub w: Box<[f64]>,
    pub sum: f64,
}

static WINDOWS: Lru<(Window, usize), WindowTable> = Lru::new();

/// The cached coefficients of `kind` over n points.
pub fn window(kind: Window, n: usize) -> Arc<WindowTable> {
    WINDOWS.get_or_insert((kind, n), || {
        let w: Box<[f64]> = (0..n).map(|i| kind.coeff(i, n)).collect();
        let sum = w.iter().sum();
        WindowTable { w, sum }
    })
}

/// e^(-j 2 pi k / n) for k = 0..n/2 (the real-FFT split twiddles).
struct RealTwiddles {
    c: Box<[f64]>,
    s: Box<[f64]>,
}

static REAL_TW: Lru<usize, RealTwiddles> = Lru::new();

fn real_twiddles(n: usize) -> Arc<RealTwiddles> {
    REAL_TW.get_or_insert(n, || {
        let (c, s): (Vec<f64>, Vec<f64>) = (0..=n / 2)
            .map(|k| {
                let (s, c) = fs_libm::sincos((2.0 * PI * k as f64) / n as f64);
                (c, -s)
            })
            .unzip();
        RealTwiddles {
            c: c.into_boxed_slice(),
            s: s.into_boxed_slice(),
        }
    })
}

/// FFT of the real sequence `x` (power-of-two length n >= 2): bins k = 0..=n/2 as (re, im),
/// computed with one complex FFT of length n/2 (even / odd samples as re / im) and the split
/// step X_k = E_k + e^(-j 2 pi k / n) O_k.
pub fn rfft(x: &[f64]) -> (Vec<f64>, Vec<f64>) {
    let n = x.len();
    assert!(
        n >= 2 && n.is_power_of_two(),
        "real FFT length must be a power of two >= 2"
    );
    let h = n / 2;
    let mut zr: Vec<f64> = x.iter().step_by(2).copied().collect();
    let mut zi: Vec<f64> = x.iter().skip(1).step_by(2).copied().collect();
    plan(h).forward(&mut zr, &mut zi);
    let tw = real_twiddles(n);
    let mut re = vec![0.0; h + 1];
    let mut im = vec![0.0; h + 1];
    for k in 0..=h {
        let a = k % h;
        let b = (h - k) % h;
        let (ar, ai) = (zr[a], zi[a]);
        let (br, bi) = (zr[b], -zi[b]); // conj(Z[h - k])
        // E = (A + B) / 2, O = (A - B) / (2j)
        let (er, ei) = (0.5 * (ar + br), 0.5 * (ai + bi));
        let (or, oi) = (0.5 * (ai - bi), -0.5 * (ar - br));
        let (c, s) = (tw.c[k], tw.s[k]);
        re[k] = er + (or * c - oi * s);
        im[k] = ei + (or * s + oi * c);
    }
    (re, im)
}

/// One-sided amplitude spectrum: `mag[k]` is the peak amplitude of a sine at bin k (DC and
/// Nyquist not doubled), normalised by the window's coherent gain.
#[derive(Clone, Debug, PartialEq)]
pub struct Spectrum {
    /// Bin spacing (Hz): 1 / (n dt), dt = (x1 - x0) / (n - 1).
    pub df: f64,
    /// Bins 0..=n/2.
    pub mag: Vec<f64>,
}

/// Spectrum of y(x) over [x0, x1]: resampled to n points (power of two >= 2), windowed,
/// real FFT, |X_k| / sum(w) (x2 except DC and Nyquist). The web view's FFT definition.
pub fn spectrum(x: &[f64], y: &[f64], n: usize, kind: Window, x0: f64, x1: f64) -> Spectrum {
    let mut r = resample(x, y, n, x0, x1);
    let w = window(kind, n);
    for (v, c) in r.iter_mut().zip(w.w.iter()) {
        *v *= c;
    }
    let (re, im) = rfft(&r);
    let half = n / 2;
    let mag = (0..=half)
        .map(|k| {
            let a = fs_libm::hypot(re[k], im[k]) / w.sum;
            if k == 0 || k == half { a } else { 2.0 * a }
        })
        .collect();
    let dt = (x1 - x0) / (n - 1) as f64;
    Spectrum {
        df: 1.0 / (n as f64 * dt),
        mag,
    }
}

/// 20 log10(max(a, 1e-300)) (dB of an amplitude ratio).
pub fn db(a: f64) -> f64 {
    20.0 * fs_libm::log10(if a > 1e-300 { a } else { 1e-300 })
}

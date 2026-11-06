//! Spectral helpers shared by the `distortion` and `noise` analyses, on top of fs-dsp (windows,
//! real FFT): the one-sided mean-square per bin of a windowed block, normalised so that a sine
//! of amplitude A puts A^2 / 2 into its lobe and white noise of variance s^2 puts s^2 into the
//! whole spectrum, whatever the window (division by the window's power sum, not its coherent
//! gain).

use fs_dsp::Window;

/// One-sided bins of a block.
#[derive(Debug, Clone)]
pub(crate) struct Bins {
    /// Mean-square contribution of bin k (k = 0..=n/2): c_k |X_k|^2 / (n S2), c_k = 2 except at
    /// DC and Nyquist, S2 = sum w_i^2. Their sum is sum (w_i y_i)^2 / S2 (the mean square for
    /// the rectangular window, Parseval).
    pub p: Vec<f64>,
    /// The complex bins X_k (for the phase), unnormalised.
    pub re: Vec<f64>,
    pub im: Vec<f64>,
    /// sum w_i (the coherent gain times n).
    pub wsum: f64,
}

/// The bins of `y` (power-of-two length >= 2) under window `kind`.
pub(crate) fn bins(y: &[f64], kind: Window) -> Bins {
    let n = y.len();
    let w = fs_dsp::window(kind, n);
    let s2: f64 = w.w.iter().map(|c| c * c).sum();
    let yw: Vec<f64> = y.iter().zip(w.w.iter()).map(|(v, c)| v * c).collect();
    let (re, im) = fs_dsp::rfft(&yw);
    let half = n / 2;
    let scale = 1.0 / (n as f64 * s2);
    let p = (0..=half)
        .map(|k| {
            let m2 = re[k] * re[k] + im[k] * im[k];
            let c = if k == 0 || k == half { 1.0 } else { 2.0 };
            c * m2 * scale
        })
        .collect();
    Bins {
        p,
        re,
        im,
        wsum: w.sum,
    }
}

/// Half-width in bins of a window's main lobe for a component exactly on a bin (rect: the bin
/// alone; hann / hamming: +-2, blackman: +-3), the bins a component's power is summed over.
pub(crate) fn lobe(kind: Window) -> usize {
    match kind {
        Window::Rect => 0,
        Window::Hann | Window::Hamming => 2,
        Window::Blackman => 3,
    }
}

/// 10 log10(r) (dB of a power ratio); None when r is not positive and finite.
pub(crate) fn db10(r: f64) -> Option<f64> {
    (r.is_finite() && r > 0.0).then(|| 10.0 * fs_libm::log10(r))
}

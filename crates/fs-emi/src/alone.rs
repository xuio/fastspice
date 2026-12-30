//! The IF envelope of a window without the joint of its ends.
//!
//! The receiver takes a window as one period of a repeating signal. A line that does not fit into
//! it a whole number of times then jumps in phase where the end meets the start, and the filter
//! answers with a hole of about 1 / RBW: the average of a steady line reads up to 1.0 dB too low in
//! a window of 5 / RBW, 0.26 dB in one of 20 / RBW.
//!
//! Here nothing comes before or after the window. Its lines are those of the window and as much
//! silence (twice the period), and the mean of the envelope is divided by that of the window
//! itself. This is
//!
//! * exact for a steady line, whatever the length of the window: the envelope is the amplitude
//!   times the filtered window, and a filter does not change the mean of that;
//! * the same as the ring for all that does not reach the ends;
//! * never below the ring without a taper: that adds the two sides of the joint before it takes the
//!   size, this one after it.

use crate::fft::fft_in_place;
use crate::record::{larger, sinc};
use crate::rx::{Band, Lines};
use std::f64::consts::PI;

/// A joint is not seen any more this many 1 / RBW away from it: 1/2 erfc(pi x / sqrt(4 ln 2)) of
/// the jump is left, 4e-4.
pub const END: f64 = 1.25;
/// The envelope is divided by the filtered window where that is at least this.
const INSIDE: f64 = 0.3;
/// The parts of a window start and end on so many points.
const PARTS: usize = 128;

/// The lines of one window and as much silence.
pub(crate) struct Alone {
    pub(crate) lines: Lines,
    /// Mean of the window over its length and the silence.
    gain: f64,
    /// What a steady line of amplitude 1 reads over the time, where it is at least [`INSIDE`].
    first: usize,
    shape: Vec<f64>,
}

/// The averages the parts of a window have.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Span {
    /// Of the whole window.
    pub mean: f64,
    /// Lowest value of the envelope.
    pub least: f64,
    /// Highest mean over a part of at least half the window. A signal that repeats after up to half
    /// the window has a part that holds whole periods of it, so its average is not above this.
    pub most: f64,
}

impl Alone {
    /// `sig`: the window of `period` seconds, its ends faded over `fade` seconds (0: not).
    pub(crate) fn new(sig: &[f64], period: f64, fade: f64, b: &Band) -> Option<Alone> {
        let mut re = sig.to_vec();
        re.resize(2 * sig.len(), 0.0);
        let lines = Lines::new(re, 2.0 * period, b)?;
        // the window is a box of period - fade, smoothed with half a sine wave of length `fade`
        let flat = period - fade;
        let window = |f: f64| {
            let x = 2.0 * f * fade;
            let d = 1.0 - x * x;
            let ends = if d.abs() < 1e-6 {
                0.25 * PI
            } else {
                fs_libm::cos(0.5 * PI * x) / d
            };
            flat * sinc(f * flat) * ends
        };
        let mm = lines.mm;
        // its lines through the filter, tuned to 0; conjugated: the forward FFT is the inverse one
        let (mut re, mut im) = (vec![0.0; mm], vec![0.0; mm]);
        for (k, o) in (-(mm as i64) / 2..mm as i64 / 2).zip(0..) {
            let f = k as f64 * 0.5 / period;
            let v = lines.filter(f);
            if v > 0.0 {
                let (sin, cos) = fs_libm::sincos(PI * f * period);
                let v = v * window(f) / (2.0 * period);
                (re[o], im[o]) = (v * cos, v * sin);
            }
        }
        fft_in_place(&mut re, &mut im);
        let all: Vec<f64> = (re.iter().zip(&im).take(mm / 2 + 1))
            .map(|(a, b)| fs_libm::hypot(*a, *b))
            .collect();
        let first = all.iter().position(|v| *v >= INSIDE)?;
        let last = all.iter().rposition(|v| *v >= INSIDE)?;
        Some(Alone {
            gain: flat / (2.0 * period),
            shape: all[first..=last].to_vec(),
            first,
            lines,
        })
    }

    /// The average at `fc`; `s`: working memory of `lines.mm` values each.
    pub(crate) fn average(&self, fc: f64, s: &mut [Vec<f64>; 3]) -> f64 {
        let [ar, ai, env] = s;
        let (_, sum) = self.lines.envelope(fc, |_| true, ar, ai, env);
        sum / self.lines.mm as f64 / self.gain
    }

    /// The averages of the parts at `fc`.
    pub(crate) fn span(&self, fc: f64, s: &mut [Vec<f64>; 3]) -> Span {
        let mean = self.average(fc, s);
        let env = &s[2][self.first..];
        let n = self.shape.len();
        let mut least = f64::INFINITY;
        let mut sums = Vec::with_capacity(n + 1);
        let mut sum = 0.0;
        sums.push(0.0);
        for (e, g) in env.iter().zip(&self.shape) {
            let v = e / g;
            if v < least {
                least = v;
            }
            sum += v;
            sums.push(sum);
        }
        let parts = PARTS.min(n);
        let at = |i: usize| i * n / parts;
        let mut most = mean;
        for i in 0..=parts / 2 {
            for j in i + parts.div_ceil(2)..=parts {
                let (a, b) = (at(i), at(j));
                most = larger(most, (sums[b] - sums[a]) / (b - a) as f64);
            }
        }
        Span { mean, least, most }
    }
}

//! One period of the receiver input.
//!
//! The stored points of a run are joined by straight lines. Taking that curve at the points of a
//! coarser grid would fold everything above half the new rate into the bands, so each
//! value of the grid is a weighted mean of the curve instead: the integral of the curve times a
//! B-spline, exact for straight lines whatever the spacing of the points. In the frequency domain
//! the mean is a factor sinc^ORDER, which the spectrum is divided by again; what still folds into
//! the band is below 5e-6 of the line it comes from. (Schoenberg's cardinal B-splines; the way
//! from uneven points to an FFT is the gridding of a non-uniform FFT, Dutt and Rokhlin 1993.)

use crate::fft::{fft_in_place, next_pow2};
use std::f64::consts::PI;

/// Order of the B-spline: it spans this many steps of the grid. Even.
const ORDER: usize = 10;
/// Gauss-Legendre points and weights on [-1, 1]: exact to degree 11, a spline times a straight
/// line has degree ORDER.
const GAUSS: [(f64, f64); 6] = [
    (-0.932_469_514_203_152, 0.171_324_492_379_170_4),
    (-0.661_209_386_466_264_5, 0.360_761_573_048_138_6),
    (-0.238_619_186_083_196_9, 0.467_913_934_572_691),
    (0.238_619_186_083_196_9, 0.467_913_934_572_691),
    (0.661_209_386_466_264_5, 0.360_761_573_048_138_6),
    (0.932_469_514_203_152, 0.171_324_492_379_170_4),
];
/// The ends of a window that is not known to be a whole period are faded over this time (s) and
/// at most this part of the window.
const FADE: f64 = 50e-6;
const FADE_PART: f64 = 0.05;
/// Steps that differ by less than this part of them count as equal.
const EVEN: f64 = 1e-3;

/// One period of the receiver input.
#[derive(Clone, Debug)]
pub struct Record {
    pub sig: Vec<f64>,
    pub period: f64,
    /// Mean of the end taper (AVG is divided by it).
    pub gain: f64,
}

pub(crate) fn larger(a: f64, b: f64) -> f64 {
    if b > a { b } else { a }
}

/// The largest step of the points `x` (ascending) between `lo` and `hi`; every step that overlaps
/// the window counts.
pub fn max_step(x: &[f64], lo: f64, hi: f64) -> f64 {
    steps(x, lo, hi).fold(0.0, larger)
}

/// The step when all of them are equal.
pub fn even_step(x: &[f64], lo: f64, hi: f64) -> Option<f64> {
    let max = max_step(x, lo, hi);
    let min = steps(x, lo, hi).fold(f64::INFINITY, |m, h| if h < m { h } else { m });
    (max > 0.0 && max - min <= EVEN * max).then_some(max)
}

fn steps(x: &[f64], lo: f64, hi: f64) -> impl Iterator<Item = f64> + '_ {
    x.windows(2)
        .filter(move |w| w[1] > lo && w[0] < hi)
        .map(|w| w[1] - w[0])
}

/// sin(pi x) / (pi x).
pub(crate) fn sinc(x: f64) -> f64 {
    let a = PI * x;
    if a.abs() < 1e-8 {
        1.0
    } else {
        fs_libm::sin(a) / a
    }
}

/// The ORDER splines that are not zero in a cell, at `w` (0 to 1) of it.
fn splines(w: f64) -> [f64; ORDER] {
    let mut b = [0.0; ORDER];
    b[0] = 1.0;
    for d in 1..ORDER {
        let mut left = 0.0;
        for (r, v) in b.iter_mut().enumerate().take(d) {
            let t = *v / d as f64;
            *v = left + ((r + 1) as f64 - w) * t;
            left = (w + (d - r - 1) as f64) * t;
        }
        b[d] = left;
    }
    b
}

/// The means of a curve of straight lines on a ring of `s.len()` cells.
struct Means {
    s: Vec<f64>,
    /// Integral of every spline over a whole cell, and of the spline times (w - 1/2).
    whole: [(f64, f64); ORDER],
}

impl Means {
    fn new(m: usize) -> Means {
        let mut whole = [(0.0, 0.0); ORDER];
        for (x, g) in GAUSS {
            let b = splines(0.5 + 0.5 * x);
            for r in 0..ORDER {
                whole[r].0 += 0.5 * g * b[r];
                whole[r].1 += 0.25 * g * x * b[r];
            }
        }
        Means {
            s: vec![0.0; m],
            whole,
        }
    }

    fn add(&mut self, cell: usize, v: impl Fn(usize) -> f64) {
        let m = self.s.len();
        // the first spline of the cell began ORDER - 1 cells before; its middle is its place
        let first = cell + m + 1 - ORDER / 2;
        for r in 0..ORDER {
            self.s[(first + r) % m] += v(r);
        }
    }

    /// The straight line from (u0, y0) to (u1, y1), u in cells, 0 <= u0 <= u1 <= cells.
    fn line(&mut self, (u0, y0): (f64, f64), (u1, y1): (f64, f64)) {
        // a step in no time has no integral
        if u1 <= u0 {
            return;
        }
        let slope = (y1 - y0) / (u1 - u0);
        let last = self.s.len() - 1;
        let mut a = u0;
        while a < u1 {
            let cell = (a.floor() as usize).min(last);
            let end = (cell + 1) as f64;
            let b = if end < u1 { end } else { u1 };
            let at = |u: f64| y0 + slope * (u - u0);
            if a == cell as f64 && b == end {
                let (y, whole) = (at(a + 0.5), self.whole);
                self.add(cell, |r| y * whole[r].0 + slope * whole[r].1);
            } else {
                let (mid, half) = (0.5 * (a + b), 0.5 * (b - a));
                let mut v = [0.0; ORDER];
                for (x, g) in GAUSS {
                    let u = mid + half * x;
                    let f = g * half * at(u);
                    for (v, b) in v.iter_mut().zip(splines(u - cell as f64)) {
                        *v += f * b;
                    }
                }
                self.add(cell, |r| v[r]);
            }
            if b >= u1 {
                break;
            }
            a = b;
        }
    }
}

/// The curve between its points; outside them the end values hold.
fn value(x: &[f64], y: &[f64], t: f64) -> f64 {
    let i = x.partition_point(|&a| a < t);
    if i == 0 {
        return y[0];
    }
    if i == x.len() {
        return y[i - 1];
    }
    let (a, b) = (x[i - 1], x[i]);
    y[i - 1] + (y[i] - y[i - 1]) * ((t - a) / (b - a))
}

/// y(x) over [x0, x1] as one period of a repeating signal, the straight line through its end
/// points removed: values at a rate above 2.2 x fmax (a power of two of them, at most `max_n`)
/// that hold the lines of the curve up to half that rate and nothing from above it.
///
/// Even steps `h` are samples: the straight lines between them take sinc^2(f h) from a tone,
/// which is given back up to 1 / (2 h).
pub fn periodic_record(x: &[f64], y: &[f64], x0: f64, x1: f64, fmax: f64, max_n: usize) -> Record {
    let period = x1 - x0;
    let n = next_pow2((period * fmax * 2.2).ceil(), 256, max_n);
    let empty = Record {
        sig: vec![0.0; n],
        period,
        gain: 1.0,
    };
    if x.is_empty() {
        return empty;
    }
    let m = 2 * n;
    let cells = m as f64 / period;
    let (a, b) = (value(x, y, x0), value(x, y, x1));
    let at = |t: f64, y: f64| {
        let u = (t - x0) * cells;
        let u = if t >= x1 || u > m as f64 { m as f64 } else { u };
        (u, y - (a + (b - a) * (u / m as f64)))
    };
    let mut means = Means::new(m);
    let mut from = at(x0, a);
    let first = x.partition_point(|&t| t <= x0);
    for (&t, &v) in x[first..].iter().zip(&y[first..]) {
        if t >= x1 {
            break;
        }
        let to = at(t, v);
        means.line(from, to);
        from = to;
    }
    means.line(from, at(x1, b));

    let (sr, si) = fs_dsp::spectrum::rfft(&means.s);
    let even = even_step(x, x0, x1);
    let mut re = vec![0.0; n];
    let mut im = vec![0.0; n];
    for k in 0..n / 2 {
        let mut g = 1.0 / (m as f64 * fs_libm::pow(sinc(k as f64 / m as f64), ORDER as f64));
        if let Some(h) = even {
            let fh = k as f64 / period * h;
            if fh < 0.5 {
                let s = sinc(fh);
                g /= s * s;
            }
        }
        // conjugated, so that the forward FFT is the inverse one
        (re[k], im[k]) = (sr[k] * g, -si[k] * g);
        if k > 0 {
            (re[n - k], im[n - k]) = (re[k], -im[k]);
        }
    }
    fft_in_place(&mut re, &mut im);
    Record { sig: re, ..empty }
}

impl Record {
    /// How long either end of a window of `period` seconds is faded (s).
    pub fn fade(period: f64) -> f64 {
        if FADE_PART * period < FADE {
            FADE_PART * period
        } else {
            FADE
        }
    }

    /// The record with both ends faded (raised cosine): the ends of a window that is no whole
    /// period do not fit together, and the joint would read as a pulse per window. What lies in
    /// the faded parts reads too low.
    pub fn faded(&self) -> Record {
        let n = self.sig.len();
        let m = {
            let v = ((Record::fade(self.period) / self.period) * n as f64).round();
            if v > 1.0 { v as usize } else { 1 }
        };
        let mut sum = 0.0;
        let sig = (self.sig.iter().enumerate())
            .map(|(i, s)| {
                let e = i.min(n - i);
                let w = if e >= m {
                    1.0
                } else {
                    0.5 - 0.5 * fs_libm::cos((PI * e as f64) / m as f64)
                };
                sum += w;
                s * w
            })
            .collect();
        Record {
            sig,
            period: self.period,
            gain: sum / n as f64,
        }
    }
}

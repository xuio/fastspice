//! How high the average of a line can be when what the window shows is a part of a slow beat
//!
//! Two lines closer than 1 / window look like one line whose size changes a little. How much a
//! window shows of the beat depends on its phase, so the length of the window says nothing about the
//! error; the change of the envelope does. The power (envelope squared) of lines with one slow
//! beat is A + D cos(phase), exactly. A window that holds the part c < 1 of the beat sees it change
//! by D (1 - cos(pi c)) or more, least with an end of the beat in its middle, and its lowest value
//! is not below A - D. So with the change R and the lowest value P
//!
//!   power at any time <= P + D (1 + cos(phase)),  D = R / (1 - cos(pi c)),
//!
//! and the average is at most the mean of the root of that. Shorter beats give less, so one length
//! of the beat has to be assumed: [`DOUBT`] and [`HINT`].
//!
//! What repeats fast (a burst, a beat with a line further away) is taken out first: the power is
//! averaged over its repetition, which leaves a slow beat in place. The ratio of mean and rms of
//! the envelope stays that of the window.
//!
//! A beat much longer than the window leaves the envelope flat; nothing in the window can show it.

use crate::record::{larger, sinc};
use std::f64::consts::PI;
use std::ops::Range;

/// OUR CHOICE, from no standard: a slow beat of up to this many windows that could bring the average
/// over the limit makes the verdict INCOMPLETE.
pub const DOUBT: f64 = 5.0;
/// OUR CHOICE, from no standard: a slow beat of up to this many windows that could bring the average
/// over the limit is worth a NOTICE.
pub const HINT: f64 = 20.0;

/// The ends of the window are not looked at: so many 1 / RBW from the end of a fade the filter has
/// 3e-5 of the jump left.
const EDGE: f64 = 1.5;
/// So often through the middle: more than one whole beat.
const SWINGS: usize = 3;
/// Repetitions that are taken out one after the other.
const ROUNDS: usize = 3;
/// At least this part of what is looked at is left when a repetition is averaged.
const LEFT: f64 = 0.25;
/// Values compared for one length of a repetition.
const PAIRS: usize = 1024;

/// The part of the envelope over one window that knows nothing of its ends; `fade`: length of the
/// fade at each end (s).
pub(crate) fn inner(mm: usize, period: f64, fade: f64, rbw: f64) -> Range<usize> {
    let end = ((EDGE / rbw + 0.5 * fade) / period * mm as f64).ceil() as usize;
    // the shortest window, 5 / RBW, leaves a third
    end.min(mm / 2 - 1)..mm + 1 - end.min(mm / 2 - 1)
}

/// Lowest and highest value.
fn ends(v: impl Iterator<Item = f64>) -> (f64, f64) {
    v.fold((f64::INFINITY, 0.0), |(lo, hi), x| {
        (if x < lo { x } else { lo }, if x > hi { x } else { hi })
    })
}

/// D for a power that changes by `r` within `c` of a beat.
fn depth(r: f64, c: f64) -> f64 {
    r / (1.0 - fs_libm::cos(PI * c))
}

/// Never below [`highest`] with [`HINT`], from one look at `env`, the [`inner`] part of a window of
/// `mm` values.
pub(crate) fn reach(env: &[f64], mm: usize) -> f64 {
    let (lo, hi) = ends(env.iter().map(|e| e * e));
    let c = LEFT * (env.len() - 1) as f64 / mm as f64 / HINT;
    // 1.1: `taken` of `highest` is above 0.95
    (lo + 1.1 * depth(hi - lo, c)).sqrt()
}

/// How often `x` goes through its middle, by at least an eighth of its range.
fn swings(x: &[f64]) -> usize {
    let (lo, hi) = ends(x.iter().copied());
    let (mid, dead) = (0.5 * (lo + hi), 0.125 * (hi - lo));
    let mut side = 0;
    let mut n = 0;
    for v in x {
        let now = if *v > mid + dead {
            1
        } else if *v < mid - dead {
            -1
        } else {
            continue;
        };
        n += usize::from(side != 0 && now != side);
        side = now;
    }
    n
}

/// After how many values `x` repeats: the first shift that fits as well as the best one, made
/// exact with its multiples.
fn repetition(x: &[f64]) -> Option<f64> {
    let n = x.len();
    let last = ((1.0 - LEFT) * n as f64) as usize;
    let d: Vec<f64> = (1..=last)
        .map(|l| {
            let step = (n - l).div_ceil(PAIRS);
            let pairs = (0..n - l).step_by(step);
            let m = pairs.len() as f64;
            pairs
                .map(|i| (x[i + l] - x[i]) * (x[i + l] - x[i]))
                .sum::<f64>()
                / m
        })
        .collect();
    let low: Vec<usize> = (1..d.len().max(1) - 1)
        .filter(|&i| d[i] <= d[i - 1] && d[i] < d[i + 1])
        .collect();
    let best = ends(low.iter().map(|&i| d[i])).0;
    let good = best + 0.01 * ends(d.iter().copied()).1;
    let first = *low.iter().find(|&&i| d[i] <= good)?;
    // d[i] is that of the shift i + 1; the lowest point of the parabola through three values
    let exact = |i: usize| {
        let (a, b, c) = (d[i - 1], d[i], d[i + 1]);
        (i + 1) as f64 + 0.5 * (a - c) / (a - 2.0 * b + c)
    };
    let mut p = exact(first);
    for m in 2.. {
        let at = f64::from(m) * p;
        let Some(&i) = low.iter().find(|&&i| ((i + 1) as f64 - at).abs() <= 1.0) else {
            break;
        };
        p = exact(i) / f64::from(m);
    }
    Some(p)
}

/// The means of `x` over every stretch of `p` values (`p` >= 1, at least 4 values).
fn means(x: &[f64], p: f64) -> Vec<f64> {
    let n = x.len();
    // the integral up to every value, of cubics through four values
    let at = |i: usize, k: usize| match (i + k).checked_sub(1) {
        None => 2.0 * x[0] - x[1],
        Some(j) if j < n => x[j],
        Some(_) => 2.0 * x[n - 1] - x[n - 2],
    };
    let mut sums = Vec::with_capacity(n);
    let mut sum = 0.0;
    sums.push(sum);
    for i in 0..n - 1 {
        sum += (13.0 * (at(i, 1) + at(i, 2)) - at(i, 0) - at(i, 3)) / 24.0;
        sums.push(sum);
    }
    let count = (n as f64 - 1.0 - p) as usize + 1;
    (0..count)
        .map(|k| {
            let to = k as f64 + p;
            let i = (to as usize).min(n - 2);
            let u = to - i as f64;
            let w = 1.0 - u;
            let s = sums[i] * (1.0 + 2.0 * u) * w * w
                + x[i] * u * w * w
                + sums[i + 1] * u * u * (3.0 - 2.0 * u)
                - x[i + 1] * u * u * w;
            (s - sums[k]) / p
        })
        .collect()
}

/// The highest average that a slow beat of up to `beats` windows allows, `env` being the [`inner`]
/// part of a window of `mm` values. More than one beat inside is no slow beat: then this is the
/// mean of `env`.
pub(crate) fn highest<const N: usize>(env: &[f64], mm: usize, beats: [f64; N]) -> [f64; N] {
    let n = env.len() as f64;
    let mean = env.iter().sum::<f64>() / n;
    let mut x: Vec<f64> = env.iter().map(|e| e * e).collect();
    let power = x.iter().sum::<f64>() / n;
    if !(power > 0.0 && env.len() > 3) {
        return [mean; N];
    }
    let form = mean / power.sqrt();
    let left = (LEFT * n) as usize + 4;
    let mut over = Vec::new();
    for _ in 0..ROUNDS {
        if swings(&x) < SWINGS {
            break;
        }
        let Some(p) = repetition(&x).filter(|p| x.len() as f64 - p >= left as f64) else {
            break;
        };
        // twice, where there is room: an error of the length then counts squared
        for _ in 0..2 {
            if x.len() as f64 - p >= left as f64 {
                x = means(&x, p);
                over.push(p);
            }
        }
    }
    if swings(&x) >= SWINGS {
        return [mean; N];
    }
    let (lo, hi) = ends(x.iter().copied());
    beats.map(|beat| {
        let of = |values: f64| values / mm as f64 / beat;
        // what the means took of the beat
        let taken: f64 = over.iter().map(|p| sinc(of(*p))).product();
        let d = depth(hi - lo, of((x.len() - 1) as f64)) / taken;
        const PHASES: u32 = 256;
        let sum: f64 = (0..PHASES)
            .map(|i| {
                let phase = 2.0 * PI * f64::from(i) / f64::from(PHASES);
                (lo + d * (1.0 + fs_libm::cos(phase))).sqrt()
            })
            .sum();
        larger(mean, form * sum / f64::from(PHASES))
    })
}

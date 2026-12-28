//! The error budget: what each quantity alone does to a result, and how much of the spread of
//! the boards that explains.
//!
//! The runs are the nominal circuit and each quantity at its two limits. The step is the limit
//! and not a small number: a time-step controlled simulation answers a tiny change with noise,
//! and the limit is what the user asks about. From the three points a quantity gets the curve
//! `g(d) = b d + c d^2`; its share is the variance of `g` over the draws of the study's own
//! boards. How well the sum of all curves meets the simulated boards is reported with it: if the
//! parts act together, no list of single parts is complete, and the number says so.

/// Effects below this many times the numerical noise are not ranked.
pub const NOISE_FACTOR: f64 = 3.0;

/// Below this the ranking is called incomplete.
pub const EXPLAINED_MIN: f64 = 0.9;

/// The runs of the budget for one result at one condition. A run without a value is `None`.
#[derive(Clone, Debug)]
pub struct Input<'a> {
    pub nominal: f64,
    /// Per quantity: its limits (deviations) and the result there.
    pub limits: &'a [Limits],
    /// Results with every part moved by a millionth of its tolerance.
    pub noise: &'a [Option<f64>],
    /// Deviations of every board, and its result (`None`: failed, or not simulated).
    pub boards: &'a [Vec<f64>],
    pub results: &'a [Option<f64>],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Limits {
    pub lo: f64,
    pub hi: f64,
    pub at_lo: Option<f64>,
    pub at_hi: Option<f64>,
}

/// One quantity's line of the budget.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Line {
    /// Change of the result at the lower and the upper limit.
    pub at_lo: Option<f64>,
    pub at_hi: Option<f64>,
    /// Variance of the result from this quantity alone.
    pub variance: f64,
    /// Its part of the sum over all quantities. `None`: not ranked, or no ranking makes sense.
    pub share: Option<f64>,
    /// Both effects are within the numerical noise.
    pub below_noise: bool,
    /// Both limits move the result to the same side: the extreme may lie between them.
    pub same_side: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Budget {
    /// The largest change by the noise runs.
    pub noise: f64,
    /// In the order of the quantities.
    pub lines: Vec<Line>,
    /// 1 - variance(board - sum of curves) / variance(board). `None`: fewer than two boards with
    /// a result, or they do not differ.
    pub explained: Option<f64>,
    /// Boards behind `explained`.
    pub boards: usize,
}

impl Budget {
    /// The ranked quantities, largest share first; equal ones in their own order.
    pub fn ranking(&self) -> Vec<usize> {
        let mut ix: Vec<usize> = (0..self.lines.len())
            .filter(|&i| !self.lines[i].below_noise)
            .collect();
        ix.sort_by(|&a, &b| {
            self.lines[b]
                .variance
                .total_cmp(&self.lines[a].variance)
                .then(a.cmp(&b))
        });
        ix
    }

    /// The parts act together, so the list is incomplete.
    pub fn incomplete(&self) -> bool {
        self.explained.is_some_and(|e| e < EXPLAINED_MIN)
    }
}

/// `b` and `c` of `g(d) = b d + c d^2` through the origin and the results at the limits. With one
/// limit missing or at nominal the curve is a line.
fn curve(l: &Limits, nominal: f64) -> (f64, f64) {
    let slope = |d: f64, y: Option<f64>| y.filter(|_| d != 0.0).map(|y| (y - nominal) / d);
    match (slope(l.lo, l.at_lo), slope(l.hi, l.at_hi)) {
        // slope(d) = b + c d
        (Some(a), Some(b)) => {
            let c = (b - a) / (l.hi - l.lo);
            (b - c * l.hi, c)
        }
        (Some(b), None) | (None, Some(b)) => (b, 0.0),
        (None, None) => (0.0, 0.0),
    }
}

/// Variance of a sample (0 for fewer than two values); two passes, sums in order.
pub fn variance(v: impl Iterator<Item = f64> + Clone) -> f64 {
    let (mut n, mut s) = (0usize, 0.0);
    for x in v.clone() {
        n += 1;
        s += x;
    }
    if n < 2 {
        return 0.0;
    }
    let m = s / n as f64;
    let (mut q, mut r) = (0.0, 0.0);
    for x in v {
        let d = x - m;
        q += d * d;
        // what rounding of the mean left over
        r += d;
    }
    (q - r * r / n as f64) / (n - 1) as f64
}

pub fn budget(i: &Input<'_>) -> Budget {
    let mut noise = 0.0;
    for v in i.noise.iter().flatten() {
        let d = (v - i.nominal).abs();
        if d > noise {
            noise = d;
        }
    }
    let curves: Vec<(f64, f64)> = i.limits.iter().map(|l| curve(l, i.nominal)).collect();
    let g = |q: usize, d: f64| (curves[q].0 + curves[q].1 * d) * d;
    let mut lines: Vec<Line> = (i.limits.iter().enumerate())
        .map(|(q, l)| {
            let lo = l.at_lo.map(|y| y - i.nominal);
            let hi = l.at_hi.map(|y| y - i.nominal);
            let clear =
                |e: Option<f64>| e.is_some_and(|e| e != 0.0 && e.abs() >= NOISE_FACTOR * noise);
            // a limit without a result is no small effect
            let below = !clear(lo) && !clear(hi) && lo.is_some() && hi.is_some();
            Line {
                at_lo: lo,
                at_hi: hi,
                variance: if below {
                    0.0
                } else {
                    variance(i.boards.iter().map(|b| g(q, b[q])))
                },
                share: None,
                below_noise: below,
                same_side: clear(lo)
                    && clear(hi)
                    && matches!((lo, hi), (Some(a), Some(b)) if (a > 0.0) == (b > 0.0)),
            }
        })
        .collect();
    // simulated boards against the sum of the curves
    let known: Vec<(f64, f64)> = (i.boards.iter().zip(i.results))
        .filter_map(|(b, y)| {
            let y = (*y)?;
            let s = (0..lines.len())
                .filter(|&q| !lines[q].below_noise)
                .fold(0.0, |s, q| s + g(q, b[q]));
            Some((y, y - i.nominal - s))
        })
        .collect();
    let all = variance(known.iter().map(|k| k.0));
    let explained = (all > 0.0).then(|| 1.0 - variance(known.iter().map(|k| k.1)) / all);
    let sum = lines.iter().fold(0.0, |s, l| s + l.variance);
    // worse than no explanation at all: percentages would only mislead
    if sum > 0.0 && explained.is_none_or(|e| e >= 0.0) {
        for l in lines.iter_mut().filter(|l| !l.below_noise) {
            l.share = Some(l.variance / sum);
        }
    }
    Budget {
        noise,
        lines,
        explained,
        boards: known.len(),
    }
}

/// What the boards gain when one quantity stays at nominal: the drop of the variance as a part
/// of it, over the boards that have both results. The sum over all quantities may exceed 1 when
/// parts act together.
pub fn frozen(results: &[Option<f64>], frozen: &[Option<f64>]) -> Option<f64> {
    let both: Vec<(f64, f64)> = (results.iter().zip(frozen))
        .filter_map(|(a, b)| Some(((*a)?, (*b)?)))
        .collect();
    let all = variance(both.iter().map(|x| x.0));
    (all > 0.0).then(|| 1.0 - variance(both.iter().map(|x| x.1)) / all)
}

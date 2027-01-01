//! Quality checks of S-parameter data: passivity, reciprocity, causality indicator.

use crate::dense::{abs, add, conj, finite, largest_singular_value, mul, sub};
use crate::rational::noise_level;
use crate::{C64, NPort};

/// Limits of the checks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Limits {
    /// Allowed excess of the largest singular value over 1. A lossless network written with 5
    /// digits exceeds 1 by about 1e-5 from rounding alone.
    pub passivity: f64,
    /// Allowed `|Sij - Sji|`.
    pub reciprocity: f64,
    /// Causality share (%) from which the verdict is PASS, and from which it is WARN.
    pub causality_pass: f64,
    pub causality_warn: f64,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            passivity: 1e-5,
            reciprocity: 1e-5,
            causality_pass: 80.0,
            causality_warn: 50.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Pass,
    Warn,
    Fail,
    /// The data does not allow a statement (no usable points, or a grid that is too coarse).
    Undecided,
}

/// Result of a check per frequency.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PerFrequency {
    /// The worst value; NaN if there was no finite point.
    pub value: f64,
    /// Index of the worst frequency.
    pub worst: Option<usize>,
    /// Index of the first frequency above the limit.
    pub first: Option<usize>,
    /// Number of frequencies above the limit.
    pub count: usize,
    pub verdict: Verdict,
}

/// Result of the causality indicator.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Causality {
    /// Share of clockwise rotation of the worst decided entry, %; NaN if none was decided.
    pub value: f64,
    /// Row and column (0-based) of that entry.
    pub worst: Option<(usize, usize)>,
    /// Entries whose rotation the frequency grid (or the noise) does not resolve. If there are
    /// any, there is no verdict.
    pub undecided: usize,
    /// Entries nowhere above [`QUIET`]: they do not count.
    pub quiet: usize,
    pub verdict: Verdict,
}

/// An entry of S up to this size does not matter, as with the default limits of the other checks.
pub const QUIET: f64 = 1e-5;

/// The published 0-100 % metrics (Y. Shlepnev, "S-Parameter Quality Metrics", Simberian, July
/// 2014, slides 14 and 15), for comparison with other tools. Levels there: passivity and
/// reciprocity good >= 99.9, acceptable >= 99, inconclusive >= 80; causality 80 / 50 / 20.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Published {
    /// `100/N max(N - sum w, 0)`, `w = 0` for `sigma_max < 1.00001`, else `(sigma_max - 1.00001)/0.1`.
    pub passivity: f64,
    /// The same with the mean of `|Sij - Sji|` and the limit 1e-6. The slides do not say over how
    /// many entries they average; here it is all `n^2`.
    pub reciprocity: f64,
    /// [`Causality::value`].
    pub causality: f64,
}

/// All checks of one data set.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Report {
    /// Largest singular value of S(f), minus 1. Active networks exceed 0 by nature.
    pub passivity: PerFrequency,
    /// Largest `|Sij - Sji|`. A statement about the network, not a fault: amplifiers and
    /// ferrite parts are not reciprocal.
    pub reciprocity: PerFrequency,
    pub causality: Causality,
    pub published: Published,
}

pub(crate) fn per_frequency(values: &[f64], limit: f64) -> PerFrequency {
    let mut r = PerFrequency {
        value: f64::NAN,
        worst: None,
        first: None,
        count: 0,
        verdict: Verdict::Undecided,
    };
    for (k, v) in values.iter().enumerate() {
        if v.is_nan() {
            continue;
        }
        if r.worst.is_none() || *v > r.value {
            (r.value, r.worst) = (*v, Some(k));
        }
        if *v > limit {
            r.first = r.first.or(Some(k));
            r.count += 1;
        }
    }
    if r.worst.is_some() {
        r.verdict = if r.count > 0 {
            Verdict::Fail
        } else {
            Verdict::Pass
        };
    }
    r
}

/// Clockwise share of the rotation of the curve `h` in the complex plane, in % (V. Dmitriev-
/// Zdorov's observation, described in Shlepnev's slides): with the steps `v_k = h_(k+1) - h_k`,
/// `r_k = -Im(conj(v_k) v_(k+1))` is positive for a clockwise turn, and the share is
/// `sum of positive r / sum |r|`. The response of a causal network turns mostly clockwise; this is
/// an indicator, not a proof. 100 for a curve that does not turn.
///
/// A turn of 90 degrees or more per step (`Re(conj(v_k) v_(k+1)) <= 0`) cannot be told from a turn
/// the other way. `None` if such steps carry more than a quarter of the weight `|v_k| |v_(k+1)|`,
/// if a value is not finite, or with fewer than three points. Steps below 1e-12 of the largest
/// value are rounding and count as none.
pub fn clockwise_share(h: &[C64]) -> Option<f64> {
    if h.len() < 3 || !h.iter().all(|x| finite(*x)) {
        return None;
    }
    let mut top = 0.0;
    for x in h {
        let a = abs(*x);
        if a > top {
            top = a;
        }
    }
    let (mut cw, mut all, mut wide, mut weight) = (0.0, 0.0, 0.0, 0.0);
    let mut last: Option<C64> = None;
    for w in h.windows(2) {
        let v = sub(w[1], w[0]);
        if abs(v) <= 1e-12 * top {
            continue;
        }
        if let Some(u) = last {
            let x = mul(conj(u), v);
            let r = -x.im;
            if r > 0.0 {
                cw += r;
            }
            all += r.abs();
            let p = abs(u) * abs(v);
            weight += p;
            if x.re <= 0.0 {
                wide += p;
            }
        }
        last = Some(v);
    }
    if wide > 0.25 * weight {
        return None;
    }
    Some(if all > 0.0 { 100.0 * cw / all } else { 100.0 })
}

fn square(z: C64) -> f64 {
    z.re * z.re + z.im * z.im
}

/// [`clockwise_share`] of an entry of S whose noise decides nothing. A share below `limit`
/// counts only if the noise of the data does not explain it. Else the steps over 2, 4, 8, ... points
/// are looked at: they grow, the noise does not. That ends where steps turn by 90 degrees or more. `None`: not
/// decided.
///
/// What noise explains: with the deviation `s` of the real and of the imaginary part, `r_k` of the
/// steps `u`, `v` has the deviation `s sqrt(|u|^2 + |v|^2 + |u + v|^2 - 6 s^2)` (the last term: the noise in
/// the measured steps); the mean negative part of a normal value around 0 is 0.4 of its deviation.
fn share_above_noise(f: &[f64], h: &[C64], limit: f64) -> Option<f64> {
    let first = clockwise_share(h)?;
    let noise = noise_level(f, h);
    if first >= limit || noise == 0.0 {
        return Some(first);
    }
    let mut m = 1;
    while 2 * m < h.len() {
        let (mut cw, mut all, mut wide, mut weight, mut fake) = (0.0, 0.0, 0.0, 0.0, 0.0);
        for w in h.windows(2 * m + 1) {
            let (u, v) = (sub(w[m], w[0]), sub(w[2 * m], w[m]));
            let x = mul(conj(u), v);
            if x.im < 0.0 {
                cw -= x.im;
            }
            all += x.im.abs();
            let p = abs(u) * abs(v);
            weight += p;
            if x.re <= 0.0 {
                wide += p;
            }
            let var = square(u) + square(v) + square(add(u, v)) - 6.0 * noise * noise;
            if var > 0.0 {
                fake += 0.4 * noise * var.sqrt();
            }
        }
        if !(wide <= 0.25 * weight && all > 0.0) {
            return None;
        }
        let share = 100.0 * cw / all;
        if share >= limit || share + 100.0 * fake / all < limit {
            return Some(share);
        }
        m *= 2;
    }
    None
}

fn causality(p: &NPort, lim: &Limits) -> Causality {
    let (n, points) = (p.n(), p.f().len());
    let mut r = Causality {
        value: f64::NAN,
        worst: None,
        undecided: 0,
        quiet: 0,
        verdict: Verdict::Undecided,
    };
    let mut h = Vec::with_capacity(points);
    for i in 0..n {
        for j in 0..n {
            h.clear();
            h.extend((0..points).map(|k| p.at(k)[i * n + j]));
            if h.iter().all(|x| abs(*x) <= QUIET) {
                r.quiet += 1;
                continue;
            }
            match share_above_noise(p.f(), &h, lim.causality_pass) {
                Some(v) => {
                    if r.worst.is_none() || v < r.value {
                        (r.value, r.worst) = (v, Some((i, j)));
                    }
                }
                None => r.undecided += 1,
            }
        }
    }
    if r.worst.is_some() {
        r.verdict = if r.value >= lim.causality_pass {
            Verdict::Pass
        } else if r.value >= lim.causality_warn {
            Verdict::Warn
        } else {
            Verdict::Fail
        };
        // The others say nothing about an entry the grid does not resolve (a constant one is
        // 100 % and passed for it), and may turn by more than half a turn per step themselves.
        if r.undecided > 0 {
            r.verdict = Verdict::Undecided;
        }
    }
    r
}

/// Runs all checks. Frequencies with NaN are skipped.
pub fn check(p: &NPort, lim: &Limits) -> Report {
    let (n, points) = (p.n(), p.f().len());
    let mut sigma = Vec::with_capacity(points);
    let mut recip = Vec::with_capacity(points);
    let (mut wp, mut wr, mut used) = (0.0, 0.0, 0usize);
    for k in 0..points {
        let s = p.at(k);
        if !s.iter().all(|x| finite(*x)) {
            sigma.push(f64::NAN);
            recip.push(f64::NAN);
            continue;
        }
        let sv = largest_singular_value(n, s);
        let (mut worst, mut sum) = (0.0, 0.0);
        for i in 0..n {
            for j in 0..n {
                let d = abs(sub(s[i * n + j], s[j * n + i]));
                sum += d;
                if d > worst {
                    worst = d;
                }
            }
        }
        sigma.push(sv - 1.0);
        recip.push(worst);
        used += 1;
        if sv >= 1.00001 {
            wp += (sv - 1.00001) / 0.1;
        }
        let mean = sum / (n * n) as f64;
        if mean >= 1e-6 {
            wr += (mean - 1e-6) / 0.1;
        }
    }
    let share = |w: f64| {
        let x = 100.0 * (used as f64 - w) / used as f64;
        if x < 0.0 { 0.0 } else { x }
    };
    let causality = causality(p, lim);
    Report {
        passivity: per_frequency(&sigma, lim.passivity),
        reciprocity: per_frequency(&recip, lim.reciprocity),
        causality,
        published: Published {
            passivity: share(wp),
            reciprocity: share(wr),
            causality: causality.value,
        },
    }
}

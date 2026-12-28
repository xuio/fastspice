//! How sure a yield is: the exact interval of Clopper and Pearson (Biometrika 26, 1934) for a
//! share counted in independent boards, and how many boards a statement needs.

/// Two-sided confidence of every interval here.
pub const CONFIDENCE: f64 = 0.95;

/// P(X <= k) for X binomial (n, p), 0 < p < 1 and k < n.
fn at_most(k: u64, n: u64, p: f64) -> f64 {
    // ln C(n, k)
    let m = if k < n - k { k } else { n - k };
    let mut ln_c = 0.0;
    for i in 1..=m {
        ln_c += fs_libm::log((n - m + i) as f64 / i as f64);
    }
    let q_over_p = (1.0 - p) / p;
    let mut term =
        fs_libm::exp(ln_c + k as f64 * fs_libm::log(p) + (n - k) as f64 * fs_libm::log1p(-p));
    // downwards from k; below the mean the terms fall fast
    let mut sum = 0.0;
    for i in (0..=k).rev() {
        sum += term;
        if term < sum * 1e-18 {
            break;
        }
        term *= i as f64 / (n - i + 1) as f64 * q_over_p;
    }
    sum
}

/// Upper end for `k` of `n`: the share at which so few would be seen with probability
/// `(1 - CONFIDENCE) / 2`.
fn upper(k: u64, n: u64) -> f64 {
    if k == n {
        return 1.0;
    }
    let a = 0.5 * (1.0 - CONFIDENCE);
    let (mut lo, mut hi) = (k as f64 / n as f64, 1.0);
    // the sum falls with p; ends when no double is left between the two
    loop {
        let p = 0.5 * (lo + hi);
        if p <= lo || p >= hi {
            return hi;
        }
        if at_most(k, n, p) > a {
            lo = p;
        } else {
            hi = p;
        }
    }
}

/// The interval of a share when `k` of `n` boards were counted. All of them does not mean 100 %:
/// 1,000 of 1,000 gives 99.63 to 100 %.
pub fn clopper_pearson(k: u64, n: u64) -> (f64, f64) {
    if n == 0 {
        return (0.0, 1.0);
    }
    (1.0 - upper(n - k, n), upper(k, n))
}

/// The fewest boards that show a yield of at least `y` when every one of them is good: from here
/// on the lower end of [`clopper_pearson`] reaches `y`. `None`: no number can show it.
pub fn boards_needed(y: f64) -> Option<u64> {
    if y <= 0.0 {
        return Some(1);
    }
    if y >= 1.0 {
        return None;
    }
    // lower end for n of n: a^(1/n)
    let a = 0.5 * (1.0 - CONFIDENCE);
    let n = (fs_libm::log(a) / fs_libm::log(y)).ceil();
    Some(if n < 1.0 { 1 } else { n as u64 })
}

/// What the boards say about a required yield.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Met,
    Missed,
    /// The interval holds the requirement: more boards could decide it.
    Undecided,
}

pub fn verdict(k: u64, n: u64, required: f64) -> Verdict {
    let (lo, hi) = clopper_pearson(k, n);
    if lo >= required {
        Verdict::Met
    } else if hi < required {
        Verdict::Missed
    } else {
        Verdict::Undecided
    }
}

/// Student's t for the two-sided [`CONFIDENCE`]: the expansion in 1/f around the normal quantile
/// (Abramowitz and Stegun 26.7.5); within 0.2 % from 5 degrees of freedom on.
fn student(f: f64) -> f64 {
    let x = crate::draw::inverse_normal(0.5 * (1.0 + CONFIDENCE));
    let y = x * x;
    let g1 = x * (y + 1.0) / 4.0;
    let g2 = x * ((5.0 * y + 16.0) * y + 3.0) / 96.0;
    let g3 = x * (((3.0 * y + 19.0) * y + 17.0) * y - 15.0) / 384.0;
    let g4 = x * ((((79.0 * y + 776.0) * y + 1482.0) * y - 1920.0) * y - 945.0) / 92160.0;
    x + (g1 + (g2 + (g3 + g4 / f) / f) / f) / f
}

/// The mean of differences between two versions of the same boards.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MeanDifference {
    pub boards: usize,
    pub mean: f64,
    /// Where the mean over all boards lies; `None` with fewer than 6 of them.
    pub interval: Option<(f64, f64)>,
}

/// `None` without a pair.
pub fn mean_difference(d: &[f64]) -> Option<MeanDifference> {
    let n = d.len() as f64;
    if d.is_empty() {
        return None;
    }
    let mean = d.iter().sum::<f64>() / n;
    let interval = (d.len() >= 6).then(|| {
        let v = d.iter().map(|x| (x - mean) * (x - mean)).sum::<f64>() / (n - 1.0);
        let h = student(n - 1.0) * (v / n).sqrt();
        (mean - h, mean + h)
    });
    Some(MeanDifference {
        boards: d.len(),
        mean,
        interval,
    })
}

/// Which of two versions of the same boards has the better yield: `only_a` boards are good in the
/// first only, `only_b` in the second only. `None`: not decided. By chance each of these boards
/// falls to either side with 1/2, so the interval of their share must leave 1/2 out (the exact
/// form of McNemar's test, Psychometrika 12, 1947).
pub fn better(only_a: u64, only_b: u64) -> Option<std::cmp::Ordering> {
    let (lo, hi) = clopper_pearson(only_a, only_a + only_b);
    if lo > 0.5 {
        Some(std::cmp::Ordering::Greater)
    } else if hi < 0.5 {
        Some(std::cmp::Ordering::Less)
    } else {
        None
    }
}

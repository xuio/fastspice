//! Least squares of levels in dB against a few unknown values, and what the data fix of them.
//!
//! The values go from 0 to 1 over their ranges. From a spread of starts the two best descend
//! (Levenberg, Marquardt; the slopes are kept up to date by every run, Broyden 1965). Then every
//! value is moved away from the best one while the others are fitted again, until the levels fit
//! worse by [`WORSE`]: all that fits as well is its range.
//!
//! That rule is no statistics. What is left after a fit is not noise but the parts nobody named, so
//! the usual limits (F test) were wrong in up to a third of drawn cases.

use std::collections::BTreeMap;

use fs_spec::{fmax, fmin};

/// A difference above this counts less (Huber 1964), dB.
const FAR: f64 = 6.0;
/// A range holds all that fits within this of the best rms, dB.
pub const WORSE: f64 = 1.5;
/// Three quarters of the lines have to fit within this, dB; else the deck cannot explain them.
pub const NEAR: f64 = 2.5;
/// Starts for each value.
pub const STARTS: usize = 8;

/// One level of the measurement.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Line {
    pub db: f64,
    /// Only the noise is known: the level is not higher.
    pub most: bool,
    /// `false`: kept out of the fit, to check it.
    pub used: bool,
}

/// What the data say of a value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Word {
    Fixed,
    Below,
    Above,
    NotFixed,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Answer {
    pub best: Vec<f64>,
    /// What fits as well, for each value.
    pub ranges: Vec<(f64, f64)>,
    /// Rms of the lines used and of those kept out, at the start and at the best values.
    pub before: (f64, f64),
    pub after: (f64, f64),
    /// Number and difference of every line that says something, at the best values: of those used
    /// and of those kept out.
    pub left: [Vec<(usize, f64)>; 2],
    pub runs: usize,
    /// The runs were used up: the ranges are too narrow.
    pub stopped: bool,
}

impl Answer {
    /// Lines that fit within [`NEAR`].
    pub fn near(&self) -> [usize; 2] {
        [0, 1].map(|i| self.left[i].iter().filter(|x| x.1.abs() <= NEAR).count())
    }

    /// Enough lines fit. A deck without a part that matters leaves large differences, and its best
    /// values are far off with a narrow range.
    pub fn explains(&self) -> bool {
        let [a, b] = self.near();
        4 * (a + b) >= 3 * (self.left[0].len() + self.left[1].len())
    }

    /// The lines kept out got better by at least half as much as those used, in dB or as a part
    /// of what they were off before (they may have been nearer from the start).
    pub fn carries(&self) -> bool {
        let ([a, b], [c, d]) = ([self.before.0, self.after.0], [self.before.1, self.after.1]);
        c - d >= 0.5 * (a - b) || (c - d) * a >= 0.5 * (a - b) * c
    }

    pub fn word(&self, i: usize) -> Word {
        let (lo, hi) = self.ranges[i];
        match (lo <= 1e-3, hi >= 1.0 - 1e-3) {
            (true, true) => Word::NotFixed,
            (true, false) => Word::Below,
            (false, true) => Word::Above,
            _ => Word::Fixed,
        }
    }
}

/// Measured minus simulated for the lines used, or for those kept out; a line that says nothing is
/// left out.
fn far<'a>(lines: &'a [Line], y: &'a [f64], used: bool) -> impl Iterator<Item = (usize, f64)> + 'a {
    (lines.iter().zip(y).enumerate()).filter_map(move |(i, (l, y))| {
        let d = l.db - y;
        (l.used == used && (!l.most || d < 0.0)).then_some((i, d))
    })
}

fn rms(lines: &[Line], y: &[f64], used: bool) -> f64 {
    let (n, s) = far(lines, y, used).fold((0.0, 0.0), |(n, s), x| (n + 1.0, s + x.1 * x.1));
    (s / fmax(n, 1.0)).sqrt()
}

/// Sum of the squares, with less weight for what is far off.
fn cost(lines: &[Line], y: &[f64]) -> f64 {
    let one = |d: f64| match d.abs() <= FAR {
        true => d * d,
        false => FAR * (2.0 * d.abs() - FAR),
    };
    far(lines, y, true).map(|x| one(x.1)).sum()
}

/// Levels for each of several points; `None`: a run without a reading.
pub type Runs<'a> = dyn FnMut(&[Vec<f64>]) -> Vec<Option<Vec<f64>>> + 'a;

struct Fit<'a> {
    lines: &'a [Line],
    runs: &'a mut Runs<'a>,
    log: BTreeMap<Vec<i32>, Option<Vec<f64>>>,
    /// Slope of every line, for each value.
    slopes: Vec<Vec<f64>>,
    most: usize,
}

fn key(u: &[f64]) -> Vec<i32> {
    u.iter().map(|x| (x * 1e6).round() as i32).collect()
}

fn unit(x: f64) -> f64 {
    fmin(fmax(x, 0.0), 1.0)
}

/// Solves `a x = b` for a small symmetric matrix with a diagonal above 0.
fn solve(mut a: Vec<Vec<f64>>, mut b: Vec<f64>) -> Vec<f64> {
    let n = b.len();
    for i in 0..n {
        for k in i + 1..n {
            let m = a[k][i] / a[i][i];
            let row = a[i].clone();
            for (x, y) in a[k].iter_mut().zip(&row).skip(i) {
                *x -= m * y;
            }
            b[k] -= m * b[i];
        }
    }
    for i in (0..n).rev() {
        let s: f64 = (i + 1..n).map(|j| a[i][j] * b[j]).sum();
        b[i] = (b[i] - s) / a[i][i];
    }
    b
}

/// Point `i` (from 1) of a spread over `n` values (Halton 1960).
fn spread(i: usize, n: usize) -> Vec<f64> {
    let of = |base: usize| {
        let (mut k, mut f, mut x) = (i, 1.0, 0.0);
        while k > 0 {
            f /= base as f64;
            x += f * (k % base) as f64;
            k /= base;
        }
        x
    };
    [2, 3, 5, 7].into_iter().take(n).map(of).collect()
}

impl Fit<'_> {
    fn ask(&mut self, points: &[Vec<f64>]) {
        let mut new: Vec<Vec<f64>> = Vec::new();
        for u in points {
            let room = self.log.len() + new.len() < self.most;
            if room && !self.log.contains_key(&key(u)) && !new.iter().any(|v| key(v) == key(u)) {
                new.push(u.clone());
            }
        }
        let got = (self.runs)(&new);
        for (u, y) in new.iter().zip(got) {
            let y = y.filter(|y| y.iter().all(|v| v.is_finite()));
            self.log.insert(key(u), y);
        }
    }

    fn levels(&mut self, u: &[f64]) -> Option<Vec<f64>> {
        self.ask(&[u.to_vec()]);
        self.log.get(&key(u))?.clone()
    }

    fn cost(&mut self, u: &[f64]) -> f64 {
        (self.levels(u)).map_or(f64::INFINITY, |y| cost(self.lines, &y))
    }

    /// The slopes at `u`, from one run for each value.
    fn slope(&mut self, u: &[f64]) {
        let h = |j: usize| if u[j] < 0.5 { 0.04 } else { -0.04 };
        let moved = |j: usize| {
            let mut v = u.to_vec();
            v[j] += h(j);
            v
        };
        let points: Vec<Vec<f64>> = (0..u.len()).map(moved).collect();
        self.ask(&points);
        let y = self.levels(u);
        for (j, p) in points.iter().enumerate() {
            if let Some((a, b)) = y.as_ref().zip(self.levels(p)) {
                self.slopes[j] = a.iter().zip(&b).map(|(a, b)| (b - a) / h(j)).collect();
            }
        }
    }

    /// Corrects the slopes by what the run at `v` shows.
    fn learn(&mut self, u: &[f64], v: &[f64]) {
        let d: Vec<f64> = v.iter().zip(u).map(|(v, u)| v - u).collect();
        let n: f64 = d.iter().map(|d| d * d).sum();
        if n < 1e-8 {
            return;
        }
        if let Some((a, b)) = self.levels(u).zip(self.levels(v)) {
            for i in 0..a.len() {
                let said: f64 = (0..d.len()).map(|j| self.slopes[j][i] * d[j]).sum();
                let miss = (b[i] - a[i] - said) / n;
                (0..d.len()).for_each(|j| self.slopes[j][i] += miss * d[j]);
            }
        }
    }

    /// The step of least squares from the levels `y` at `u`; the value `held` stays.
    fn step(&self, u: &[f64], y: &[f64], held: Option<usize>, damp: f64) -> Vec<f64> {
        let free: Vec<usize> = (0..u.len()).filter(|j| Some(*j) != held).collect();
        let n = free.len();
        let (mut a, mut b) = (vec![vec![0.0; n]; n], vec![0.0; n]);
        for (i, d) in far(self.lines, y, true) {
            let w = if d.abs() <= FAR { 1.0 } else { FAR / d.abs() };
            for (r, j) in free.iter().enumerate() {
                let s = w * self.slopes[*j][i];
                b[r] += s * d;
                for (c, k) in free.iter().enumerate() {
                    a[r][c] += s * self.slopes[*k][i];
                }
            }
        }
        for (r, row) in a.iter_mut().enumerate() {
            row[r] += damp * row[r] + 1e-3;
        }
        let mut v = u.to_vec();
        for (j, d) in free.iter().zip(solve(a, b)) {
            v[*j] = unit(v[*j] + fmin(fmax(d, -0.3), 0.3));
        }
        v
    }

    fn descend(&mut self, mut u: Vec<f64>) -> (Vec<f64>, f64) {
        self.slope(&u);
        let (mut c, mut damp, mut fresh) = (self.cost(&u), 1e-2, true);
        for _ in 0..12 {
            let Some(y) = self.levels(&u) else {
                break;
            };
            let v = self.step(&u, &y, None, damp);
            let t = self.cost(&v);
            self.learn(&u, &v);
            let gain = if t < c { (c - t) / c } else { 0.0 };
            if t < c {
                (u, c, damp) = (v, t, damp / 5.0);
            } else {
                damp *= 6.0;
            }
            if gain < 1e-2 {
                if fresh && (gain > 0.0 || damp > 1.0) {
                    break;
                }
                if !fresh {
                    self.slope(&u);
                    fresh = true;
                    continue;
                }
            }
            fresh = false;
        }
        (u, c)
    }

    /// Moves value `j` from `u` to one side until nothing fits within `limit`.
    fn side(&mut self, u: &[f64], j: usize, end: f64, limit: f64) {
        let (mut good, mut bad, mut wide) = (u.to_vec(), None::<f64>, 0.04);
        for _ in 0..9 {
            if good[j] == end || bad.is_some_and(|b| (b - good[j]).abs() < 0.03) {
                break;
            }
            let x = match bad {
                Some(b) => 0.5 * (good[j] + b),
                None => unit(good[j] + if end > 0.5 { wide } else { -wide }),
            };
            let Some(y) = self.levels(&good) else {
                break;
            };
            // the others follow as the slopes say, then as the run says
            let dx = x - good[j];
            let y: Vec<f64> = (y.iter().zip(&self.slopes[j]))
                .map(|(y, s)| y + s * dx)
                .collect();
            let mut v = self.step(&good, &y, Some(j), 1e-3);
            v[j] = x;
            let mut t = self.cost(&v);
            self.learn(&good, &v);
            for _ in 0..2 {
                let Some(y) = self.levels(&v).filter(|_| t > limit) else {
                    break;
                };
                let w = self.step(&v, &y, Some(j), 1e-3);
                let s = self.cost(&w);
                self.learn(&v, &w);
                if s >= t {
                    break;
                }
                (v, t) = (w, s);
            }
            if t <= limit {
                (good, wide) = (v, 2.0 * wide);
            } else {
                bad = Some(x);
            }
        }
    }

    /// The best point of all runs, and the ends of those within `limit` for each value.
    fn within(&self, limit: f64, n: usize) -> (Vec<f64>, Vec<(f64, f64)>) {
        let (mut best, mut least) = (vec![0.5; n], f64::INFINITY);
        let mut ends = vec![(1.0, 0.0); n];
        for (k, y) in &self.log {
            let c = y.as_ref().map_or(f64::INFINITY, |y| cost(self.lines, y));
            let u: Vec<f64> = k.iter().map(|x| f64::from(*x) * 1e-6).collect();
            if c <= limit {
                for (e, x) in ends.iter_mut().zip(&u) {
                    *e = (fmin(e.0, *x), fmax(e.1, *x));
                }
            }
            if c < least {
                (best, least) = (u, c);
            }
        }
        (best, ends)
    }
}

/// Fits `n` values, 1 to 4, with at most `most` runs. `deck`: the levels of the deck as it is.
pub fn fit<'a>(
    lines: &'a [Line],
    deck: &[f64],
    n: usize,
    most: usize,
    runs: &'a mut Runs<'a>,
) -> Result<Answer, String> {
    let mut f = Fit {
        lines,
        runs,
        log: BTreeMap::new(),
        slopes: vec![vec![0.0; lines.len()]; n],
        most,
    };
    let mut points = vec![vec![0.5; n]];
    points.extend((1..=STARTS * n).map(|i| spread(i, n)));
    f.ask(&points);
    let mut all: Vec<(f64, Vec<f64>)> = points.into_iter().map(|u| (f.cost(&u), u)).collect();
    all.sort_by(|a, b| a.0.total_cmp(&b.0));
    let ends = all.into_iter().take(2).map(|x| f.descend(x.1));
    let (mut at, mut c) = (ends.min_by(|a, b| a.1.total_cmp(&b.1)))
        .filter(|x| x.1.is_finite())
        .ok_or("none of the first runs has a reading")?;
    let (mut last, mut ranges) = (Vec::new(), Vec::new());
    // a better point found on the way starts again
    for _ in 0..4 {
        let y = f.levels(&at).unwrap_or_default();
        let count = fmax(far(lines, &y, true).count() as f64, 1.0);
        let rms = (c / count).sqrt() + WORSE;
        let limit = rms * rms * count;
        f.slope(&at);
        let slopes = f.slopes.clone();
        for (j, end) in (0..n).flat_map(|j| [(j, 0.0), (j, 1.0)]) {
            f.slopes.clone_from(&slopes);
            f.side(&at, j, end, limit);
        }
        (last, ranges) = f.within(limit, n);
        if f.cost(&last) >= 0.98 * c {
            break;
        }
        (at, c) = f.descend(last.clone());
    }
    let y = f.levels(&last).unwrap_or_default();
    let both = |y: &[f64]| (rms(lines, y, true), rms(lines, y, false));
    Ok(Answer {
        before: both(deck),
        after: both(&y),
        left: [true, false].map(|used| far(lines, &y, used).collect()),
        best: last,
        ranges,
        runs: f.log.len(),
        stopped: f.log.len() >= most,
    })
}

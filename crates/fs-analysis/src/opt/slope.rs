//! Steps along slopes, for searches with limits only. A straight line forecasts each goal at each
//! operating condition (the worst over the conditions has a kink, each one alone does not). The
//! slopes are differences of whole runs, then follow every run by the rank-one rule of
//! C. G. Broyden, Math. Comp. 19 (1965) 577-593. The next design has the smallest forecast violation
//! in a box around the best one (moving box: R. E. Griffith, R. A. Stewart, Management Science 7
//! (1961) 379-392; limits by multipliers: M. R. Hestenes, J. Optim. Theory Appl. 4 (1969) 303-320).
//! Only a run decides which design is better. Where the lines do not hold, `over` hands the search
//! to the other methods.

use super::simplex::clip;
use super::{Context, Goals, Score, Want};
use fs_spec::{fmax, fmin};
use std::collections::BTreeSet;

/// The first move of each parameter, as a part of its range. Far above the noise of a measurement
/// by its time steps; on a grid at least one step.
const MOVE: f64 = 0.02;
/// Times the slopes are measured again.
const AGAIN: usize = 6;
/// Designs in a row that are not better, before the slopes are measured again.
const MISSES: usize = 3;

enum State {
    /// The start and one move per parameter are out.
    First,
    /// The moves around the best design are out.
    Moves,
    /// One design from the forecast is out.
    Step,
}

pub(super) struct Slope {
    state: State,
    goals: Goals,
    asked: Vec<Vec<f64>>,
    /// The bits of the values of all designs asked for.
    seen: BTreeSet<Vec<u64>>,
    /// The best design, its values (condition by condition, goal by goal) and score.
    x: Vec<f64>,
    f: Vec<f64>,
    score: Score,
    /// Slopes: a row per value, a column per parameter.
    j: Vec<Vec<f64>>,
    /// How wrong the last forecasts of each value were.
    wrong: Vec<f64>,
    /// Half the width of the box.
    size: f64,
    misses: usize,
    again: usize,
    /// The slopes were just measured, no run with values since.
    fresh: bool,
    /// Nothing more to gain here.
    pub over: bool,
}

fn key(c: &Context, x: &[f64]) -> Vec<u64> {
    c.space.values(x).iter().map(|v| v.to_bits()).collect()
}

fn largest(v: impl Iterator<Item = f64>) -> f64 {
    v.fold(0.0, |a, b| if b.abs() > a { b.abs() } else { a })
}

fn dot(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).map(|(a, b)| a * b).sum()
}

/// One design per parameter, moved up, or down at the upper end.
fn moves(c: &Context, x: &[f64]) -> Vec<Vec<f64>> {
    (c.space.params().iter().enumerate())
        .map(|(i, p)| {
            let s = fmax(MOVE, p.grid_step());
            let mut y = x.to_vec();
            y[i] = p.snap(clip(if x[i] + s <= 1.0 { x[i] + s } else { x[i] - s }));
            y
        })
        .collect()
}

/// The step `d` between `lo` and `hi` with `v + a d <= 0`, or with the smallest sum of squares of
/// what is above 0: penalty and multipliers, one coordinate after the other.
fn solve(v: &[f64], a: &[Vec<f64>], lo: &[f64], hi: &[f64]) -> Vec<f64> {
    const WEIGHT: f64 = 100.0;
    // keeps the step short where the limits leave it open
    const SHORT: f64 = 1e-6;
    let mut d = vec![0.0; lo.len()];
    let mut mult = vec![0.0; v.len()];
    for _ in 0..12 {
        let mut r: Vec<f64> = v.iter().zip(a).map(|(v, a)| v + dot(a, &d)).collect();
        for _ in 0..30 {
            let mut moved = 0.0;
            for j in 0..d.len() {
                let mut dj = 0.0;
                for _ in 0..3 {
                    let (mut g, mut h) = (SHORT * (d[j] + dj), SHORT);
                    for ((r, a), m) in r.iter().zip(a).zip(&mult) {
                        let t = r + a[j] * dj + m / WEIGHT;
                        if t > 0.0 {
                            g += WEIGHT * (a[j] * t);
                            h += WEIGHT * (a[j] * a[j]);
                        }
                    }
                    let next = fmin(fmax(d[j] + dj - g / h, lo[j]), hi[j]) - d[j];
                    let done = (next - dj).abs() < 1e-9;
                    dj = next;
                    if done {
                        break;
                    }
                }
                d[j] += dj;
                for (r, a) in r.iter_mut().zip(a) {
                    *r += a[j] * dj;
                }
                moved = largest([moved, dj].into_iter());
            }
            if moved < 1e-6 {
                break;
            }
        }
        for (m, r) in mult.iter_mut().zip(&r) {
            *m = (*m + WEIGHT * r).clamp(0.0, 1e3);
        }
    }
    d
}

impl Slope {
    pub fn new(c: &Context, start: &[f64], goals: Goals) -> Slope {
        let x = c.space.snap(start);
        let mut asked = vec![x.clone()];
        asked.extend(moves(c, &x));
        Slope {
            state: State::First,
            goals,
            seen: asked.iter().map(|x| key(c, x)).collect(),
            asked,
            x,
            f: vec![],
            score: Score::NONE,
            j: vec![],
            wrong: vec![],
            size: 0.2,
            misses: 0,
            again: 0,
            fresh: true,
            over: false,
        }
    }

    pub fn ask(&self) -> Vec<Vec<f64>> {
        self.asked.clone()
    }

    /// The scores of the asked points and their values; a missing value ends the method, unless
    /// it is that of a single step.
    pub fn tell(&mut self, c: &Context, scores: &[Score], values: &[&[Option<f64>]]) {
        let all: Vec<Option<Vec<f64>>> = (values.iter())
            .map(|r| r.iter().map(|v| v.filter(|v| v.is_finite())).collect())
            .collect();
        match self.state {
            State::Step => return self.step(c, scores[0], all.into_iter().next().flatten()),
            State::First => {
                let Some(f) = all[0].clone() else {
                    self.over = true;
                    return;
                };
                (self.f, self.score) = (f, scores[0]);
                self.wrong = vec![0.0; self.f.len()];
                self.slopes(&self.asked.clone()[1..], &scores[1..], &all[1..]);
                self.over = self.over || self.flat();
            }
            State::Moves => self.slopes(&self.asked.clone(), scores, &all),
        }
        if !self.over {
            self.next(c);
        }
    }

    /// Slopes from the moves around `x`; the best of the moves is the new `x` if it is better.
    fn slopes(&mut self, points: &[Vec<f64>], scores: &[Score], values: &[Option<Vec<f64>>]) {
        let m = self.f.len();
        let mut j = vec![vec![0.0; points.len()]; m];
        for (i, (y, v)) in points.iter().zip(values).enumerate() {
            let Some(v) = v.as_ref().filter(|v| v.len() == m) else {
                self.over = true;
                return;
            };
            for (k, j) in j.iter_mut().enumerate() {
                j[i] = (v[k] - self.f[k]) / (y[i] - self.x[i]);
            }
        }
        self.j = j;
        self.fresh = true;
        let best = (0..points.len()).min_by_key(|i| (scores[*i], *i));
        if let Some(b) = best.filter(|b| scores[*b] < self.score)
            && let Some(v) = &values[b]
        {
            (self.x, self.f, self.score) = (points[b].clone(), v.clone(), scores[b]);
        }
    }

    /// A missed goal that no parameter moves: no line leads out of there.
    fn flat(&self) -> bool {
        let n = self.goals.goals().len();
        (0..n).any(|g| {
            let mut rows = (0..self.f.len()).skip(g).step_by(n);
            rows.clone()
                .any(|k| self.goals.goals()[g].cost(self.f[k]) > 0.0)
                && rows.all(|k| self.j[k].iter().all(|s| *s == 0.0))
        })
    }

    /// The forecast values at `y`.
    fn forecast(&self, y: &[f64]) -> Vec<f64> {
        let d: Vec<f64> = y.iter().zip(&self.x).map(|(y, x)| y - x).collect();
        let at = self.f.iter().zip(&self.j).map(|(f, j)| f + dot(j, &d));
        at.collect()
    }

    /// The rank of forecast values, by the rule for real ones.
    fn rank(&self, f: &[f64]) -> Score {
        let rows: Vec<Vec<Option<f64>>> = (f.chunks(self.goals.goals().len()))
            .map(|r| r.iter().map(|v| Some(*v)).collect())
            .collect();
        self.goals.judge(&rows).0
    }

    /// Ask for the best forecast in the box, or for new slopes, or end.
    fn next(&mut self, c: &Context) {
        let goals = self.goals.goals();
        let (mut v, mut a) = (vec![], vec![]);
        for (k, (f, j)) in self.f.iter().zip(&self.j).enumerate() {
            let g = &goals[k % goals.len()];
            let Want::Limits { min, max, .. } = g.want else {
                continue;
            };
            // aim inside by as much as the last forecast was wrong; into the middle half of a range
            let inside = if min.is_some() && max.is_some() {
                0.5
            } else {
                (self.wrong[k] / g.scale).clamp(1e-4, 0.5)
            };
            if let Some(max) = max {
                v.push((f - max) / g.scale + inside);
                a.push(j.iter().map(|s| s / g.scale).collect());
            }
            if let Some(min) = min {
                v.push((min - f) / g.scale + inside);
                a.push(j.iter().map(|s| -s / g.scale).collect::<Vec<f64>>());
            }
        }
        let lo: Vec<f64> = self.x.iter().map(|x| fmax(-self.size, -x)).collect();
        let hi: Vec<f64> = self.x.iter().map(|x| fmin(self.size, 1.0 - x)).collect();
        let d = solve(&v, &a, &lo, &hi);
        let y: Vec<f64> = self.x.iter().zip(&d).map(|(x, d)| clip(x + d)).collect();
        let y = self.walk(c, c.space.snap(&y));
        let y = y.filter(|y| {
            largest(y.iter().zip(&self.x).map(|(y, x)| y - x)) >= 1e-4
                && self.rank(&self.forecast(y)) < self.score
        });
        if let Some(y) = y {
            self.seen.insert(key(c, &y));
            self.asked = vec![y];
            self.state = State::Step;
        } else {
            self.measure(c, 0.05);
        }
    }

    /// Measure the slopes again around the best design, or end.
    fn measure(&mut self, c: &Context, size: f64) {
        if self.fresh || self.again >= AGAIN {
            self.over = true;
            return;
        }
        self.again += 1;
        self.misses = 0;
        self.size = fmax(self.size, size);
        self.wrong.fill(0.0);
        self.asked = moves(c, &self.x);
        self.seen.extend(self.asked.iter().map(|x| key(c, x)));
        self.state = State::Moves;
    }

    /// From `y` over the grid to the best forecast that is no known design, by steps of one or
    /// two parameters inside the box.
    fn walk(&self, c: &Context, y: Vec<f64>) -> Option<Vec<f64>> {
        let grid: Vec<f64> = c.space.params().iter().map(|p| p.grid_step()).collect();
        let new = |y: &[f64]| !self.seen.contains(&key(c, y));
        if grid.iter().all(|g| *g == 0.0) {
            return new(&y).then_some(y);
        }
        let step = |y: &[f64], i: usize, up: f64| -> Option<Vec<f64>> {
            let mut z = y.to_vec();
            z[i] += up * grid[i];
            let inside = (-1e-9..=1.0 + 1e-9).contains(&z[i])
                && (z[i] - self.x[i]).abs() <= fmax(self.size, grid[i]) + 1e-9;
            z[i] = c.space.params()[i].snap(clip(z[i]));
            (grid[i] > 0.0 && inside).then_some(z)
        };
        let mut best: Option<(Score, Vec<f64>)> = None;
        let mut at = (self.rank(&self.forecast(&y)), y);
        for _ in 0..60 {
            let mut near = vec![];
            for i in 0..grid.len() {
                for z in [-1.0, 1.0].iter().filter_map(|u| step(&at.1, i, *u)) {
                    for k in 0..i {
                        near.extend([-1.0, 1.0].iter().filter_map(|u| step(&z, k, *u)));
                    }
                    near.push(z);
                }
            }
            let mut near: Vec<_> = (near.into_iter())
                .map(|z| (self.rank(&self.forecast(&z)), z))
                .collect();
            near.sort_by_key(|z| z.0);
            for z in std::iter::once(&at).chain(&near) {
                if best.as_ref().is_none_or(|b| z.0 < b.0) && new(&z.1) {
                    best = Some(z.clone());
                }
            }
            match near.into_iter().next() {
                Some(z) if z.0 < at.0 => at = z,
                _ => break,
            }
        }
        best.map(|b| b.1)
    }

    /// The run of a forecast design.
    fn step(&mut self, c: &Context, score: Score, values: Option<Vec<f64>>) {
        let y = std::mem::take(&mut self.asked).swap_remove(0);
        let d: Vec<f64> = y.iter().zip(&self.x).map(|(y, x)| y - x).collect();
        let far = largest(d.iter().copied());
        let Some(v) = values.filter(|v| v.len() == self.f.len()) else {
            self.size = 0.25 * far;
            self.misses += 1;
            self.over = self.misses > MISSES;
            if !self.over {
                self.next(c);
            }
            return;
        };
        let forecast = self.forecast(&y);
        let dd = dot(&d, &d);
        for (k, j) in self.j.iter_mut().enumerate() {
            let e = v[k] - forecast[k];
            self.wrong[k] = fmax(0.3 * self.wrong[k], e.abs());
            for (j, d) in j.iter_mut().zip(&d) {
                *j += e * d / dd;
            }
        }
        self.fresh = false;
        if score < self.score {
            // how much of the forecast came true
            let hoped = self.rank(&forecast);
            let gain = self.score.key - score.key;
            let share = |part: f64, key: f64| part * (self.score.key - key);
            if hoped.class == score.class && gain >= share(0.75, hoped.key) {
                if far > 0.8 * self.size {
                    self.size = fmin(2.0 * self.size, 0.5);
                }
            } else if gain < share(0.25, if hoped.class == 1 { hoped.key } else { 0.0 }) {
                self.size = fmax(0.5 * far, 1e-3);
            }
            (self.x, self.f, self.score) = (y, v, score);
            self.misses = 0;
        } else {
            self.misses += 1;
            let grid = || c.space.params().iter().map(|p| p.grid_step());
            self.size = if grid().all(|g| g > 0.0) {
                fmax(0.5 * far, largest(grid()))
            } else {
                fmax(0.4 * far, 1e-4)
            };
            if self.misses >= MISSES {
                return self.measure(c, MOVE);
            }
        }
        self.next(c);
    }
}

//! Nelder-Mead simplex search with restarts (J. A. Nelder, R. Mead, "A simplex method for
//! function minimization", Computer Journal 7 (1965) 308-313): reflection 1, expansion 2,
//! contraction 1/2, shrink 1/2. All four candidates of a step are asked for at once, so the
//! path is that of the usual one-at-a-time form.

use super::{Context, Score};

/// Cut to the unit interval.
pub(super) fn clip(x: f64) -> f64 {
    x.clamp(0.0, 1.0)
}

enum State {
    /// Start a descent at the next `ask`.
    Begin,
    /// The n+1 first points are out.
    First,
    /// Sorted, a step is due.
    Ready,
    /// The four candidates are out.
    Candidates,
    /// The n points moved towards the best one are next, or out.
    Shrink,
}

pub(super) struct Simplex {
    state: State,
    /// Corners, best first when `Ready`.
    points: Vec<(Vec<f64>, Score)>,
    asked: Vec<Vec<f64>>,
    start: Vec<f64>,
    steps: usize,
    /// Finished descents.
    pub descents: u64,
}

impl Simplex {
    pub fn new(start: Vec<f64>) -> Simplex {
        Simplex {
            state: State::Begin,
            points: vec![],
            asked: vec![],
            start,
            steps: 0,
            descents: 0,
        }
    }

    fn first(&self, c: &Context) -> Vec<Vec<f64>> {
        let n = self.start.len();
        let r = self.descents;
        // restarts: best point with step 0.1, random point, best with 0.2, random, ...
        let (x0, size) = match r {
            0 => (self.start.clone(), 0.2),
            r if r % 2 == 1 => (c.best.to_vec(), if r % 4 == 1 { 0.1 } else { 0.2 }),
            _ => ((0..n).map(|i| c.uniform(r, 0, i)).collect(), 0.2),
        };
        let x0 = c.space.snap(&x0);
        let mut pts = vec![x0.clone()];
        for (i, p) in c.space.params().iter().enumerate() {
            let grid = p.grid_step();
            let mut s = if size > grid { size } else { grid };
            if r > 0 && c.uniform(r, i + 1, i) < 0.5 {
                s = -s;
            }
            let mut y = x0.clone();
            if !(0.0..=1.0).contains(&(y[i] + s)) {
                s = -s;
            }
            y[i] = clip(y[i] + s);
            pts.push(y);
        }
        pts
    }

    /// The four candidates on the line through the worst corner and the centre of the others.
    fn candidates(&self) -> Vec<Vec<f64>> {
        let n = self.start.len();
        let centre: Vec<f64> = (0..n)
            .map(|i| self.points[..n].iter().map(|p| p.0[i]).sum::<f64>() / n as f64)
            .collect();
        let worst = &self.points[n].0;
        [1.0, 2.0, 0.5, -0.5]
            .iter()
            .map(|t| {
                centre
                    .iter()
                    .zip(worst)
                    .map(|(c, w)| clip(c + t * (c - w)))
                    .collect()
            })
            .collect()
    }

    pub fn ask(&mut self, c: &Context) -> Vec<Vec<f64>> {
        match self.state {
            State::Begin => {
                self.state = State::First;
                self.steps = 0;
                self.asked = self.first(c);
            }
            State::Shrink => {}
            _ => {
                self.state = State::Candidates;
                self.asked = self.candidates();
            }
        }
        self.asked.clone()
    }

    /// The scores of the asked points.
    pub fn tell(&mut self, c: &Context, scores: &[Score]) {
        let n = self.start.len();
        let new = std::mem::take(&mut self.asked)
            .into_iter()
            .zip(scores.iter().copied());
        match self.state {
            State::First => self.points = new.collect(),
            State::Shrink => {
                self.points.truncate(1);
                self.points.extend(new);
            }
            _ => {
                let four: Vec<_> = new.collect();
                let (r, e, o, i) = (four[0].1, four[1].1, four[2].1, four[3].1);
                let f = |k: usize| self.points[k].1;
                let take = if r < f(0) {
                    Some(usize::from(e < r))
                } else if r < f(n - 1) {
                    Some(0)
                } else if r < f(n) {
                    (o <= r).then_some(2)
                } else {
                    (i < f(n)).then_some(3)
                };
                let Some(k) = take else {
                    let best = &self.points[0].0;
                    self.asked = self.points[1..]
                        .iter()
                        .map(|p| {
                            best.iter()
                                .zip(&p.0)
                                .map(|(b, x)| b + 0.5 * (x - b))
                                .collect()
                        })
                        .collect();
                    self.state = State::Shrink;
                    return;
                };
                self.points[n] = four[k].clone();
            }
        }
        // stable: of equal corners the older one stays in front
        self.points.sort_by_key(|p| p.1);
        self.steps += 1;
        let cells = |x: &[f64]| -> Vec<usize> {
            let p = c.space.params();
            p.iter().zip(x).map(|(p, x)| p.cell(*x)).collect()
        };
        let one = cells(&self.points[0].0);
        self.state = State::Ready;
        if self.steps > 60 * n || self.points.iter().all(|p| cells(&p.0) == one) {
            self.state = State::Begin;
            self.descents += 1;
        }
    }
}

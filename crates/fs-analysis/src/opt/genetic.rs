//! Genetic search over lists without an order, in its textbook form: tournaments of two choose
//! the parents, a child takes each value from one of them, a few values change at random, and the
//! worst member goes. It sees scores only. When a population brings nothing better any more, every
//! single change of its best design is tried, and a new population begins. The search is over when
//! that one ends without a better design.
//!
//! One entry point: [`Genetic::ask`] and [`Genetic::tell`], as the other methods.

use super::{Context, Score, TAG};
use crate::draw;

const BATCH: usize = 8;
/// Draws for one batch at most, when children are ruled out or members already.
const TRIES: usize = 2000;
/// Batches of known designs in a row that end a population.
const DULL: usize = 100;

enum Stage {
    /// Fill the population.
    New,
    Breed,
    /// Every single change of the best member.
    Check,
}

pub(super) struct Genetic {
    stage: Stage,
    /// Number of the population, from 0.
    population: usize,
    /// Number of the last draw.
    draws: u64,
    members: Vec<(Score, Vec<usize>)>,
    asked: Vec<Vec<usize>>,
    /// The best score of this population, and the number of designs when it was found.
    own: (Score, usize),
    /// The best score before this population.
    before: Score,
    /// Designs at the last batch, and batches since without a new one.
    dull: (usize, usize),
    pub over: bool,
}

impl Genetic {
    pub fn new() -> Genetic {
        Genetic {
            stage: Stage::New,
            population: 0,
            draws: 0,
            members: vec![],
            asked: vec![],
            own: (Score::NONE, 0),
            before: Score::NONE,
            dull: (0, 0),
            over: false,
        }
    }

    /// A whole number from 0 to `m` - 1.
    fn below(&mut self, c: &Context, m: usize) -> usize {
        self.draws += 1;
        let u = draw::uniform(TAG, &[&c.seed, &"list", &self.draws]);
        ((u * m as f64) as usize).min(m - 1)
    }

    fn top(&self) -> usize {
        (0..self.members.len())
            .min_by_key(|&i| self.members[i].0)
            .unwrap_or(0)
    }

    fn worst(&self) -> usize {
        (0..self.members.len())
            .max_by_key(|&i| self.members[i].0)
            .unwrap_or(0)
    }

    pub fn ask(&mut self, c: &Context) -> Vec<Vec<f64>> {
        let n = c.space.params().len();
        if let Stage::Breed = self.stage {
            self.dull = match self.dull {
                (runs, k) if runs == c.runs => (runs, k + 1),
                _ => (c.runs, 0),
            };
            self.asked = self.children(c);
            let still = c.runs - self.own.1 >= (50 * n).max(100) || self.dull.1 >= DULL;
            if still || self.asked.is_empty() {
                self.stage = Stage::Check;
            }
        }
        match self.stage {
            Stage::New => self.asked = self.first(c),
            Stage::Breed => {}
            Stage::Check => {
                let (best, x) = &self.members[self.top()];
                self.asked = c.space.changes(x);
                (self.asked).retain(|y| !c.sums.skip(&c.space.values_at(y), *best));
            }
        }
        self.asked.iter().map(|x| c.space.point(x)).collect()
    }

    /// The members of a new population: the start design in the first one, else random ones, all
    /// of them moved inside the limits on sums.
    fn first(&mut self, c: &Context) -> Vec<Vec<usize>> {
        let m: Vec<usize> = c.space.grid();
        let mut out = vec![];
        let start = c.space.levels_of(&c.space.start());
        for k in 0..(2 * m.len()).clamp(20, 40) {
            let mut x: Vec<usize> = if self.population == 0 && k == 0 {
                // it is run as it is, also outside the limits
                out.push(start.clone());
                start.clone()
            } else {
                m.iter().map(|&m| self.below(c, m)).collect()
            };
            for _ in 0..100 * m.len() {
                let ways = c.sums.ways_in(&c.space.values_at(&x));
                if ways.is_empty() {
                    break;
                }
                let (i, level) = ways[self.below(c, ways.len())];
                x[i] = level;
            }
            if !out.contains(&x) {
                out.push(x);
            }
        }
        out
    }

    fn children(&mut self, c: &Context) -> Vec<Vec<usize>> {
        let m = c.space.grid();
        let (n, size) = (m.len(), self.members.len());
        let worst = self.members[self.worst()].0;
        let mut out = vec![];
        for _ in 0..TRIES {
            if out.len() == BATCH {
                break;
            }
            let mut parent = || {
                let (a, b) = (self.below(c, size), self.below(c, size));
                if self.members[a].0 < self.members[b].0 {
                    a
                } else {
                    b
                }
            };
            let pair = [parent(), parent()];
            let mut x = vec![0; n];
            for (i, v) in x.iter_mut().enumerate() {
                let from = pair[self.below(c, 2)];
                *v = self.members[from].1[i];
            }
            for (v, &m) in x.iter_mut().zip(&m) {
                if self.below(c, n) == 0 {
                    *v = self.below(c, m);
                }
            }
            if self.below(c, 4) == 0 {
                let (i, j) = (self.below(c, n), self.below(c, n));
                // lists of another length have other parts
                if m[i] == m[j] {
                    x.swap(i, j);
                }
            }
            if !self.members.iter().any(|(_, y)| *y == x)
                && !c.sums.skip(&c.space.values_at(&x), worst)
            {
                out.push(x);
            }
        }
        out
    }

    pub fn tell(&mut self, c: &Context, scores: &[Score]) {
        let told = scores.iter().copied().zip(std::mem::take(&mut self.asked));
        match self.stage {
            Stage::New => {
                self.members = told.collect();
                self.own = (Score::NONE, c.runs);
                self.dull = (c.runs, 0);
                self.stage = Stage::Breed;
            }
            Stage::Breed => {
                for (s, x) in told {
                    let w = self.worst();
                    if s < self.members[w].0 {
                        self.members[w] = (s, x);
                    }
                }
            }
            Stage::Check => {
                let best = self.members[self.top()].0;
                if let Some(new) = told.min_by_key(|t| t.0).filter(|t| t.0 < best) {
                    self.members.push(new);
                } else {
                    self.over =
                        self.population > 0 && best >= self.before && self.before.class == 0;
                    self.before = self.before.min(best);
                    self.population += 1;
                    self.stage = Stage::New;
                    return;
                }
            }
        }
        let best = self.members[self.top()].0;
        if best < self.own.0 {
            self.own = (best, c.runs);
        }
    }
}

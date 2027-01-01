//! Search for the parameter values that meet given limits and make one value as small or large
//! as possible (`fastspice opt`). Pure code without files, threads or a clock: [`Search::next_batch`]
//! gives a batch of designs to simulate, [`Search::tell`] takes their scores. The sequence of
//! designs depends only on the parameters, the options and the scores, never on how many run at
//! the same time, and is the same on every platform. A finished run list replayed in order puts
//! the search back into the same state.
//!
//! * [`space`]: parameters, preferred-number grids, the unit box of all points.
//! * [`score`]: goals and the ranking (limits first, then the objective).
//! * `slope`, `simplex`, `cma`, `genetic`: the methods. Draws come from [`crate::draw`].

mod cma;
mod genetic;
pub mod score;
mod simplex;
mod slope;
pub mod space;
#[cfg(test)]
mod tests;

pub use score::{Goal, Goals, Reached, Score, Sum, Want};
pub use space::{Kind, Param, Series, Space};

use crate::draw;
use cma::Cma;
use genetic::Genetic;
use score::Sums;
use simplex::Simplex;
use slope::Slope;
use std::collections::BTreeMap;

/// Whether [`Method::Auto`] starts with steps along slopes when there are only limits. The one
/// place that decides it.
const SLOPES_FIRST: bool = true;

const TAG: &str = "fs-opt-1";
/// Designs per batch of the full list and of the random search. A constant: a batch size taken
/// from the number of processors would change the path.
const LIST_BATCH: usize = 32;
const RANDOM_BATCH: usize = 8;
/// Consecutive batches of known designs only that end the search.
const IDLE: usize = 300;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    /// Every combination if they fit into the limit; else, with limits only, steps along
    /// slopes as long as they help; else simplex, from 6 parameters on followed by CMA-ES. With
    /// a [`Param::choice`] a genetic search.
    Auto,
    Simplex,
    Cma,
    Random,
}

#[derive(Clone, Debug)]
pub struct Options {
    pub method: Method,
    pub seed: u64,
    /// Largest number of designs of the search; `None` = [`default_designs`].
    pub max_designs: Option<usize>,
}

/// The default limit for `n` parameters.
pub fn default_designs(n: usize) -> usize {
    (200 * n).max(400)
}

/// One set of parameter values to simulate.
#[derive(Clone, Debug, PartialEq)]
pub struct Design {
    /// 1, 2, ... in the order of the search; number 1 is the start design.
    pub number: usize,
    /// In the order of the parameters.
    pub values: Vec<f64>,
}

/// Why the search ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    /// Every combination was run.
    AllCombinations,
    /// Limits only: a design meets them all.
    LimitsMet,
    /// All limits are met and the last so many designs brought no better one.
    NoBetter(usize),
    /// The limit of designs was reached.
    MaxDesigns,
    /// The method only repeats known designs.
    NoProgress,
    /// No design has a value for every goal, and at least half of those tried were random
    /// points of the whole range.
    NoResult,
}

/// How far a search went along slopes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slopes {
    /// Another method from the first design on.
    No,
    All,
    /// Up to this design, then the other methods.
    Until(usize),
}

/// A design one step away from the best one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Neighbour {
    /// Index of the parameter that was changed.
    pub param: usize,
    pub up: bool,
    pub design: usize,
    pub score: Score,
}

struct Record {
    x: Vec<f64>,
    values: Vec<f64>,
    score: Option<Score>,
    /// The measured values, condition by condition, each in the order of the goals.
    measured: Vec<Option<f64>>,
}

/// What a method sees when it asks for points.
struct Context<'a> {
    space: &'a Space,
    seed: u64,
    /// Number of the batch, over the whole search: makes every draw a different one.
    batch: u64,
    /// The best point so far.
    best: &'a [f64],
    /// Number of designs so far.
    runs: usize,
    sums: &'a Sums,
}

impl Context<'_> {
    fn uniform(&self, restart: u64, candidate: usize, param: usize) -> f64 {
        draw::uniform(
            TAG,
            &[&self.seed, &restart, &self.batch, &candidate, &param],
        )
    }

    fn random_points(&self, count: usize) -> Vec<Vec<f64>> {
        let n = self.space.params().len();
        (0..count)
            .map(|k| (0..n).map(|i| self.uniform(0, k, i)).collect())
            .collect()
    }
}

enum Engine {
    Slope(Box<Slope>),
    Simplex(Simplex),
    /// Simplex that hands over to CMA-ES after one descent or this many points.
    Both(Simplex, usize),
    Cma(Box<Cma>),
    Random(Option<Vec<f64>>),
    Genetic(Genetic),
}

impl Engine {
    fn new(method: Method, start: Vec<f64>, c: &Context) -> Engine {
        let n = start.len();
        match method {
            Method::Auto if c.space.params().iter().any(Param::is_choice) => {
                Engine::Genetic(Genetic::new())
            }
            Method::Auto if n <= 5 => Engine::Simplex(Simplex::new(start)),
            Method::Auto => Engine::Both(Simplex::new(start), 20 * (n + 1)),
            Method::Simplex => Engine::Simplex(Simplex::new(start)),
            Method::Cma => Engine::Cma(Box::new(Cma::new(c, start, 0.2))),
            Method::Random => Engine::Random(Some(start)),
        }
    }

    fn ask(&mut self, c: &Context) -> Vec<Vec<f64>> {
        if let Engine::Both(s, left) = self
            && (s.descents > 0 || *left == 0)
        {
            *self = Engine::Cma(Box::new(Cma::new(c, c.best.to_vec(), 0.1)));
        }
        match self {
            Engine::Slope(s) => s.ask(),
            Engine::Simplex(s) => s.ask(c),
            Engine::Both(s, left) => {
                let pts = s.ask(c);
                *left = left.saturating_sub(pts.len());
                pts
            }
            Engine::Cma(m) => m.ask(c),
            Engine::Random(start) => {
                let mut pts: Vec<Vec<f64>> = start.take().into_iter().collect();
                pts.extend(c.random_points(RANDOM_BATCH - pts.len()));
                pts
            }
            Engine::Genetic(g) => g.ask(c),
        }
    }

    fn tell(&mut self, c: &Context, scores: &[Score], measured: &[&[Option<f64>]]) {
        match self {
            Engine::Slope(s) => s.tell(c, scores, measured),
            Engine::Simplex(s) | Engine::Both(s, _) => s.tell(c, scores),
            Engine::Cma(m) => m.tell(scores),
            Engine::Random(_) => {}
            Engine::Genetic(g) => g.tell(c, scores),
        }
    }
}

enum Phase {
    Method(Engine),
    /// Random points of the whole box, while nothing gives a value to steer by.
    Explore,
    /// The rest of the full list, last one first.
    List(Vec<Vec<f64>>),
    /// The neighbours of the best design, in this round (1, 2, ...).
    Check(usize),
    Done,
}

/// A running search.
pub struct Search {
    space: Space,
    options: Options,
    /// No objective: stop after the first batch with a design that meets all limits.
    limits_only: bool,
    max: usize,
    sums: Sums,
    phase: Phase,
    slopes: Slopes,
    batch: u64,
    records: Vec<Record>,
    /// Bits of the values -> record.
    known: BTreeMap<Vec<u64>, usize>,
    /// Records of the points of the current batch.
    slots: Vec<usize>,
    /// First record of the current batch.
    first_new: usize,
    /// (parameter, up) of the points of a `Check` batch.
    steps: Vec<(usize, bool)>,
    /// The batch was cut at the limit of designs.
    cut: bool,
    best: Option<usize>,
    random: usize,
    repeats: usize,
    idle: usize,
    stop: Option<Stop>,
    searched: usize,
    neighbours: Option<Vec<Neighbour>>,
}

impl Search {
    pub fn new(space: Space, options: Options, goals: &Goals) -> Search {
        Search::with_sums(space, options, goals, vec![])
    }

    /// A search with goals that are known without a run. A design that misses a limit of one of
    /// them, or cannot be better than one that meets all limits, is not asked for. The start
    /// design always is.
    pub fn with_sums(space: Space, options: Options, goals: &Goals, sums: Vec<Sum>) -> Search {
        let sums = Sums::new(sums, goals);
        let choices = space.params().iter().any(Param::is_choice);
        let max = options
            .max_designs
            .unwrap_or_else(|| default_designs(space.params().len()));
        let list = options.method == Method::Auto && space.combinations().is_some_and(|c| c <= max);
        let limits_only = goals.limits_only();
        let slopes =
            SLOPES_FIRST && options.method == Method::Auto && limits_only && !list && !choices;
        let phase = if list {
            let mut all = space.all();
            // the first design that meets all limits is then the best one
            let price = |x: &Vec<f64>| sums.objective(&space.values(x)).unwrap_or(0.0);
            all[1..].sort_by(|a, b| price(a).total_cmp(&price(b)));
            all.reverse();
            Phase::List(all)
        } else {
            let start = space.start();
            let c = Context {
                space: &space,
                seed: options.seed,
                batch: 0,
                best: &start,
                runs: 0,
                sums: &sums,
            };
            Phase::Method(if slopes {
                Engine::Slope(Box::new(Slope::new(&c, &start, goals.clone())))
            } else {
                Engine::new(options.method, start.clone(), &c)
            })
        };
        Search {
            space,
            options,
            limits_only,
            max,
            sums,
            phase,
            slopes: if slopes { Slopes::All } else { Slopes::No },
            batch: 0,
            records: vec![],
            known: BTreeMap::new(),
            slots: vec![],
            first_new: 0,
            steps: vec![],
            cut: false,
            best: None,
            random: 0,
            repeats: 0,
            idle: 0,
            stop: None,
            searched: 0,
            neighbours: None,
        }
    }

    /// The next designs to simulate; empty when the search is finished. Every design is asked
    /// for once only.
    pub fn next_batch(&mut self) -> Vec<Design> {
        loop {
            debug_assert!(self.records.iter().all(|r| r.score.is_some()));
            if self.stop.is_none() && self.records.len() >= self.max {
                self.end(Stop::MaxDesigns);
            }
            let start = self.space.start();
            let best = self.best.map_or(&start, |b| &self.records[b].x);
            let c = Context {
                space: &self.space,
                seed: self.options.seed,
                batch: self.batch,
                best,
                runs: self.records.len(),
                sums: &self.sums,
            };
            let than = self.best.map_or(Score::NONE, |b| self.score(b));
            self.steps.clear();
            let points = match &mut self.phase {
                Phase::Done => return vec![],
                Phase::Method(e) => {
                    if matches!(e, Engine::Slope(s) if s.over) {
                        *e = Engine::new(self.options.method, best.clone(), &c);
                        self.slopes = Slopes::Until(self.records.len());
                    }
                    e.ask(&c)
                }
                Phase::Explore => c.random_points((best.len() + 1).max(RANDOM_BATCH)),
                Phase::List(rest) => {
                    let mut part = vec![];
                    while part.len() < LIST_BATCH
                        && let Some(x) = rest.pop()
                    {
                        let first = self.records.is_empty() && part.is_empty();
                        if first || !self.sums.skip(&self.space.values(&x), than) {
                            part.push(x);
                        }
                    }
                    part
                }
                Phase::Check(_) => (self.space.neighbours(best).into_iter())
                    .filter(|(.., x)| !self.sums.skip(&self.space.values(x), than))
                    .map(|(i, up, x)| {
                        self.steps.push((i, up));
                        x
                    })
                    .collect(),
            };
            self.batch += 1;
            self.enter(points);
            if self.records.len() > self.first_new {
                self.idle = 0;
                return (self.first_new..self.records.len())
                    .map(|i| Design {
                        number: i + 1,
                        values: self.records[i].values.clone(),
                    })
                    .collect();
            }
            self.idle += 1;
            self.settle();
            if self.stop.is_none() && self.idle >= IDLE {
                self.end(Stop::NoProgress);
            }
        }
    }

    /// Look the points up, add the unknown ones up to the limit of designs.
    fn enter(&mut self, points: Vec<Vec<f64>>) {
        self.slots.clear();
        self.first_new = self.records.len();
        self.cut = false;
        for x in points {
            let values = self.space.values(&x);
            let key: Vec<u64> = values.iter().map(|v| v.to_bits()).collect();
            if let Some(i) = self.known.get(&key) {
                self.slots.push(*i);
                self.repeats += 1;
                continue;
            }
            let i = self.records.len();
            if self.stop.is_none() && i >= self.max {
                self.cut = true;
                return;
            }
            self.known.insert(key, i);
            self.slots.push(i);
            self.records.push(Record {
                x,
                values,
                score: None,
                measured: vec![],
            });
        }
    }

    /// The scores of the designs [`Search::next_batch`] gave, in their order, each with its
    /// measured values: condition by condition, in the order of the goals.
    ///
    /// # Panics
    /// When the number of scores is not the number of designs.
    pub fn tell(&mut self, scores: Vec<(Score, Vec<Option<f64>>)>) {
        let told = scores.len();
        let new = &mut self.records[self.first_new..];
        assert_eq!(new.len(), told, "one score per design");
        for (r, (s, m)) in new.iter_mut().zip(scores) {
            (r.score, r.measured) = (Some(s), m);
        }
        if let Phase::Explore = self.phase {
            self.random += told;
        } else if let Phase::Method(Engine::Random(_)) = self.phase {
            // the first design is the start point
            self.random += told - usize::from(self.first_new == 0);
        }
        self.settle();
    }

    fn score(&self, i: usize) -> Score {
        // set by `tell` before any use
        self.records[i].score.unwrap_or(Score::NONE)
    }

    /// Take a complete batch in: best design, method, stop rules.
    fn settle(&mut self) {
        let before = self.best;
        for i in self.first_new..self.records.len() {
            if self.best.is_none_or(|b| self.score(i) < self.score(b)) {
                self.best = Some(i);
            }
        }
        let Some(best) = self.best else { return };
        if let Phase::Check(round) = self.phase {
            return self.settle_check(round, before != self.best);
        }
        if !self.cut && matches!(self.phase, Phase::Method(_)) {
            let scores: Vec<Score> = self.slots.iter().map(|i| self.score(*i)).collect();
            let measured = self.slots.iter().map(|i| &self.records[*i].measured[..]);
            let measured: Vec<_> = measured.collect();
            let c = Context {
                space: &self.space,
                seed: self.options.seed,
                batch: self.batch,
                best: &self.records[best].x,
                runs: self.records.len(),
                sums: &self.sums,
            };
            if let Phase::Method(e) = &mut self.phase {
                e.tell(&c, &scores, &measured);
            }
        }
        let (n, count) = (self.space.params().len(), self.records.len());
        let class = self.score(best).class;
        if self.limits_only && class == 0 {
            return self.end(Stop::LimitsMet);
        }
        if let Phase::List(rest) = &self.phase {
            if rest.is_empty() {
                self.end(Stop::AllCombinations);
            }
            return;
        }
        if let Phase::Method(Engine::Genetic(g)) = &self.phase {
            if class == 2 && count >= 5 * (n + 1) {
                self.end(Stop::NoResult);
            } else if g.over {
                self.end(Stop::NoBetter(count - (best + 1)));
            }
            return;
        }
        let window = (50 * n).max(100);
        if class == 0 && count - (best + 1) >= window {
            return self.end(Stop::NoBetter(window));
        }
        if class == 2 {
            // nothing to steer by, or enough of it: look at the whole range
            let enough = count >= 5 * (n + 1);
            let flat = (0..count).all(|i| self.score(i) == self.score(best));
            if enough && 2 * self.random >= count {
                return self.end(Stop::NoResult);
            }
            let found = before != self.best;
            if enough || flat || (matches!(self.phase, Phase::Explore) && !found) {
                self.phase = Phase::Explore;
                if self.slopes == Slopes::All {
                    self.slopes = Slopes::Until(count);
                }
                return;
            }
        }
        if let Phase::Explore = self.phase {
            let start = self.records[best].x.clone();
            let c = Context {
                space: &self.space,
                seed: self.options.seed,
                batch: self.batch,
                best: &start,
                runs: count,
                sums: &self.sums,
            };
            self.phase = Phase::Method(Engine::new(self.options.method, start.clone(), &c));
        }
    }

    /// End the search; the neighbours of the best design come next, if it has a result.
    fn end(&mut self, why: Stop) {
        self.stop = Some(why);
        self.searched = self.records.len();
        self.phase = match self.best {
            Some(b) if self.score(b).class < 2 => Phase::Check(1),
            _ => Phase::Done,
        };
    }

    fn settle_check(&mut self, round: usize, better: bool) {
        self.phase = Phase::Done;
        if better {
            // a neighbour is better: it is the result, and its own neighbours are checked
            let n = self.space.params().len();
            if round <= n && self.records.len() + self.space.steps() <= self.max {
                self.phase = Phase::Check(round + 1);
            }
            return;
        }
        self.neighbours = Some(
            (self.steps.iter().zip(&self.slots))
                .map(|(&(param, up), &i)| Neighbour {
                    param,
                    up,
                    design: i + 1,
                    score: self.score(i),
                })
                .collect(),
        );
    }

    pub fn space(&self) -> &Space {
        &self.space
    }

    /// Why the search ended; `None` while it runs.
    pub fn stop(&self) -> Option<Stop> {
        self.stop
    }

    /// How far the search went along slopes.
    pub fn slopes(&self) -> Slopes {
        self.slopes
    }

    /// The best design so far and its score.
    pub fn best(&self) -> Option<(Design, Score)> {
        let i = self.best?;
        let d = Design {
            number: i + 1,
            values: self.records[i].values.clone(),
        };
        Some((d, self.score(i)))
    }

    /// Parameters of the best design at the end of their range: (index, at the upper end).
    pub fn at_edge(&self) -> Vec<(usize, bool)> {
        let Some(b) = self.best else { return vec![] };
        (self.space.params().iter().zip(&self.records[b].x))
            .enumerate()
            .filter_map(|(i, (p, x))| match p.at_edge(*x) {
                0 => None,
                e => Some((i, e > 0)),
            })
            .collect()
    }

    /// The final check: every neighbour of the best design. `None` before the end, without a
    /// result, or when a neighbour was better and the limit of designs left no room to check
    /// that one too.
    pub fn neighbours(&self) -> Option<&[Neighbour]> {
        self.neighbours.as_deref()
    }

    /// Number of designs: of the search, and with those of the final check.
    pub fn designs(&self) -> (usize, usize) {
        let all = self.records.len();
        (
            if self.stop.is_some() {
                self.searched
            } else {
                all
            },
            all,
        )
    }

    /// Designs that were not asked for: over the limit of a sum, and no better than one that
    /// meets all limits.
    pub fn skipped(&self) -> [usize; 2] {
        self.sums.skipped.each_ref().map(std::cell::Cell::get)
    }

    /// Points answered from earlier designs.
    pub fn repeats(&self) -> usize {
        self.repeats
    }
}

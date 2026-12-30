//! The worst-case search: which corner, or point between corners, of the tolerance box gives the
//! largest or smallest result.
//!
//! Every quantity is at its lower limit, at nominal or at its upper limit (-1, 0, 1). The old
//! method takes the signs of the error budget and runs that one corner; it is right only while
//! every part pulls the same way wherever the others are. So the search goes on from there:
//! 1. few quantities (`3^n <= FULL`): all combinations, nothing is left open on these levels;
//! 2. `2^n <= FULL`: all corners, then neighbour passes from the best [`STARTS`] of them;
//! 3. else neighbour passes from the sign corner and from corners drawn with the seed.
//!
//! With several operating conditions the caller first asks [`grid`] for the points that every
//! condition runs: a condition that looks harmless at the corner of the budget may have the worst
//! value at another one. Only where these are too many ([`FULL_ALL`]) a quantity without
//! an effect alone stays at nominal ([`Axis::idle`]), and then the caller says so.
//!
//! A neighbour pass tries each quantity alone on its other levels, then all improving moves
//! together; the better of that and the best single move is the next point, until nothing gains
//! more than the numerical noise. An extreme between the levels is not seen: the result is the
//! worst value *found*.
//!
//! [`Search::step`] asks for points and gets results through a lookup, so searches for several
//! goals share their runs and a restart from recorded runs takes the same way.

use std::collections::HashSet;

use crate::draw;

/// Up to this many combinations are run completely.
pub const FULL: u64 = 256;

/// Up to this many combinations and corners times operating conditions are run completely.
pub const FULL_ALL: u64 = 2048;

/// Points the neighbour passes start from.
pub const STARTS: usize = 8;

/// Tag of the drawn corners: `fs-worst-1|seed|start|name`.
pub const TAG: &str = "fs-worst-1";

/// One level (-1, 0, 1) per quantity.
pub type Point = Vec<i8>;

/// A quantity as the search sees it.
#[derive(Clone, Debug)]
pub struct Axis {
    pub name: String,
    /// It has a lower and an upper limit away from nominal.
    pub lo: bool,
    pub hi: bool,
    /// Results (budget) at the lower and at the upper limit.
    pub at_lo: Option<f64>,
    pub at_hi: Option<f64>,
    /// Stays at nominal: its effect is below the numerical noise.
    pub idle: bool,
}

impl Axis {
    fn levels(&self) -> Vec<i8> {
        let mut l = Vec::with_capacity(3);
        if self.lo && !self.idle {
            l.push(-1);
        }
        l.push(0);
        if self.hi && !self.idle {
            l.push(1);
        }
        l
    }
    /// The limits only (nominal where there is none).
    fn ends(&self) -> Vec<i8> {
        let l = self.levels();
        if l.len() == 1 {
            return l;
        }
        // a one-sided tolerance ends at nominal
        vec![l[0], l[l.len() - 1]]
    }
}

/// What is known about a point.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Seen {
    Unknown,
    /// It ran and has no value (failed, or the measurement has none).
    NoValue,
    Value(f64),
}

/// The corner the signs of the budget point to.
pub fn sign_corner(axes: &[Axis], nominal: f64, maximize: bool) -> Point {
    (axes.iter())
        .map(|a| {
            if a.idle {
                return 0;
            }
            // of the levels alone: the end with the better result
            let s = if maximize { 1.0 } else { -1.0 };
            let v = |have: bool, y: Option<f64>| match (have, y) {
                (true, Some(y)) if !y.is_nan() => s * y,
                _ => f64::NEG_INFINITY,
            };
            let (lo, hi) = (v(a.lo, a.at_lo), v(a.hi, a.at_hi));
            match (a.lo, a.hi) {
                (true, true) if hi >= lo => 1,
                (true, true) => -1,
                (false, true) if hi > s * nominal => 1,
                (true, false) if lo > s * nominal => -1,
                _ => 0,
            }
        })
        .collect()
}

#[derive(Debug)]
enum State {
    Start,
    Pass,
    /// All improving moves together, and the best single one with its badness.
    Both(Point, Point, f64),
    Done,
}

#[derive(Debug)]
struct Descent {
    at: Point,
    /// Badness there: larger is worse for the circuit.
    v: f64,
    state: State,
}

/// The search for one result and one side.
#[derive(Debug)]
pub struct Search {
    /// 1: the largest result is the worst, -1: the smallest.
    sign: f64,
    noise: f64,
    levels: Vec<Vec<i8>>,
    /// Points of the first step that are run completely.
    all: Vec<Point>,
    /// `all` holds every combination of the levels.
    complete: bool,
    descents: Vec<Descent>,
}

/// Every combination, the last quantity changing fastest.
fn combinations(levels: &[Vec<i8>]) -> Vec<Point> {
    let mut out: Vec<Point> = vec![Vec::with_capacity(levels.len())];
    for l in levels {
        out = (out.iter())
            .flat_map(|p| {
                l.iter().map(move |x| {
                    let mut p = p.clone();
                    p.push(*x);
                    p
                })
            })
            .collect();
    }
    out
}

/// The product of the list lengths, if it is at most [`FULL`].
fn fits(levels: &[Vec<i8>]) -> bool {
    (levels.iter())
        .try_fold(1u64, |n, l| {
            let n = n * l.len() as u64;
            (n <= FULL).then_some(n)
        })
        .is_some()
}

/// The points every one of `conditions` operating conditions runs.
#[derive(Clone, Debug, PartialEq)]
pub enum Grid {
    /// Every combination of the levels: nothing is left to search.
    Levels(Vec<Point>),
    /// Every corner; the search goes on from the worst.
    Corners(Vec<Point>),
    /// Too many: the search picks its points.
    TooMany,
}

/// The points to run at every condition. All quantities take part, idle or not: a part that
/// changes nothing at nominal may do so at a corner.
pub fn grid(axes: &[Axis], conditions: usize) -> Grid {
    let axes: Vec<Axis> = (axes.iter().cloned())
        .map(|a| Axis { idle: false, ..a })
        .collect();
    let few = |l: &[Vec<i8>]| {
        let n = l.iter().fold(1u64, |n, l| n.saturating_mul(l.len() as u64));
        n <= FULL && n.saturating_mul(conditions as u64) <= FULL_ALL
    };
    let levels: Vec<Vec<i8>> = axes.iter().map(Axis::levels).collect();
    if few(&levels) {
        return Grid::Levels(combinations(&levels));
    }
    let ends: Vec<Vec<i8>> = axes.iter().map(Axis::ends).collect();
    if few(&ends) {
        return Grid::Corners(combinations(&ends));
    }
    Grid::TooMany
}

impl Search {
    /// `starts`: points the passes start from ([`STARTS`]). 1: only the sign corner, and no
    /// combinations are run completely.
    pub fn new(
        axes: &[Axis],
        nominal: f64,
        maximize: bool,
        noise: f64,
        seed: u64,
        starts: usize,
    ) -> Search {
        let levels: Vec<Vec<i8>> = axes.iter().map(Axis::levels).collect();
        let ends: Vec<Vec<i8>> = axes.iter().map(Axis::ends).collect();
        let starts = starts.max(1);
        let complete = starts > 1 && fits(&levels);
        let all = if complete {
            combinations(&levels)
        } else if starts > 1 && fits(&ends) {
            combinations(&ends)
        } else {
            Vec::new()
        };
        let mut s = Search {
            sign: if maximize { 1.0 } else { -1.0 },
            noise,
            levels,
            all,
            complete,
            descents: Vec::new(),
        };
        if s.all.is_empty() {
            s.start(sign_corner(axes, nominal, maximize));
            for k in 1..starts {
                let p = (axes.iter().zip(&ends))
                    .map(|(a, e)| {
                        let u = draw::uniform(TAG, &[&seed, &k, &a.name]);
                        if u < 0.5 { e[0] } else { e[e.len() - 1] }
                    })
                    .collect();
                s.start(p);
            }
        } else if !complete {
            // filled from the best corners once they are known
            s.descents.reserve(starts);
        }
        s
    }

    /// Neighbour passes from the one point `at`, with every quantity whether idle or not.
    pub fn near(axes: &[Axis], at: Point, maximize: bool, noise: f64) -> Search {
        let all = axes.iter().cloned().map(|a| Axis { idle: false, ..a });
        let mut s = Search {
            sign: if maximize { 1.0 } else { -1.0 },
            noise,
            levels: all.map(|a| a.levels()).collect(),
            all: Vec::new(),
            complete: false,
            descents: Vec::new(),
        };
        s.start(at);
        s
    }

    fn start(&mut self, at: Point) {
        self.descents.push(Descent {
            at,
            v: f64::NEG_INFINITY,
            state: State::Start,
        });
    }

    /// The points whose results are needed next, each once; empty: finished.
    pub fn step(&mut self, seen: &dyn Fn(&[i8]) -> Seen) -> Vec<Point> {
        let mut need = Need::default();
        let sign = self.sign;
        // no value is never the worst value; the failed run is reported as such
        let bad = |p: &[i8]| match seen(p) {
            Seen::Unknown => None,
            Seen::Value(v) if !v.is_nan() => Some(sign * v),
            _ => Some(f64::NEG_INFINITY),
        };
        if !self.all.is_empty() {
            let v: Vec<Option<f64>> = self.all.iter().map(|p| bad(p)).collect();
            for (p, v) in self.all.iter().zip(&v) {
                if v.is_none() {
                    need.add(p);
                }
            }
            if !need.list.is_empty() {
                return need.list;
            }
            let all = std::mem::take(&mut self.all);
            if !self.complete {
                let mut ix: Vec<usize> = (0..all.len()).collect();
                let key = |i: usize| v[i].unwrap_or(f64::NEG_INFINITY);
                ix.sort_by(|&a, &b| key(b).total_cmp(&key(a)).then(a.cmp(&b)));
                let n = self.descents.capacity();
                for &i in ix.iter().take(n) {
                    self.start(all[i].clone());
                }
            }
        }
        for d in &mut self.descents {
            d.advance(&self.levels, self.noise, &bad, &mut need);
        }
        need.list
    }
}

#[derive(Default)]
struct Need {
    list: Vec<Point>,
    set: HashSet<Point>,
}

impl Need {
    fn add(&mut self, p: &[i8]) {
        if self.set.insert(p.to_vec()) {
            self.list.push(p.to_vec());
        }
    }
}

impl Descent {
    /// Goes on until a result is missing (then it is in `need`) or nothing improves.
    fn advance(
        &mut self,
        levels: &[Vec<i8>],
        noise: f64,
        bad: &dyn Fn(&[i8]) -> Option<f64>,
        need: &mut Need,
    ) {
        loop {
            match &self.state {
                State::Start => {
                    let Some(v) = bad(&self.at) else {
                        need.add(&self.at);
                        return;
                    };
                    self.v = v;
                    self.state = State::Pass;
                }
                State::Pass => {
                    let mut together = self.at.clone();
                    let mut single: Option<(Point, f64)> = None;
                    let mut missing = false;
                    for (i, l) in levels.iter().enumerate() {
                        let mut best = self.v;
                        for &x in l.iter().filter(|x| **x != self.at[i]) {
                            let mut p = self.at.clone();
                            p[i] = x;
                            match bad(&p) {
                                None => {
                                    need.add(&p);
                                    missing = true;
                                }
                                Some(v) if v > best => {
                                    best = v;
                                    together[i] = x;
                                    if single.as_ref().is_none_or(|s| v > s.1) {
                                        single = Some((p, v));
                                    }
                                }
                                Some(_) => {}
                            }
                        }
                    }
                    if missing {
                        return;
                    }
                    self.state = match single {
                        Some((p, v)) => State::Both(together, p, v),
                        None => State::Done,
                    };
                }
                State::Both(together, single, v1) => {
                    let Some(v) = bad(together) else {
                        need.add(together);
                        return;
                    };
                    let (p, v) = if v > *v1 {
                        (together, v)
                    } else {
                        (single, *v1)
                    };
                    if v > self.v + noise {
                        (self.at, self.v) = (p.clone(), v);
                        self.state = State::Pass;
                    } else {
                        self.state = State::Done;
                    }
                }
                State::Done => return,
            }
        }
    }
}

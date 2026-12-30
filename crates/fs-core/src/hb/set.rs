//! The frequency set of `.hb`: index vectors over the tones, one set for every
//! unknown. Truncation as in ADS' public manual (order per tone, maximum mixing order).
//!
//! **One index per frequency.** Tones that are multiples of each other (1 kHz and 2 kHz) give the
//! same frequency under many index vectors: `2 f1` is `f2`, and `f2 - 2 f1` is 0 Hz. Such relations
//! `d`, `sum d_i f_i = 0`, form a lattice, and index vectors that differ by one of them are one
//! line. The set divides the lattice out ([`FreqSet::map`]): what is left are independent axes, one
//! alone if all tones have a common frequency.
//!
//! This is the textbook statement that tones with a common period make one periodic waveform,
//! with that period and its harmonics: 1 kHz with 2 kHz is a waveform of 1 ms. What counts as a
//! relation depends on the tones alone; how far relations are looked for depends on the largest
//! index that occurs (one beyond it joins nothing that is there), and never ends before
//! [`LEAST`]. Neither the number of lines nor the cost has a say, and a relation that was found is
//! never dropped: a card whose common period needs too many samples is refused. On the internal
//! axes everything is as on the axes of independent tones: the full product grid, one transform per
//! axis, and samples per axis from the largest index on it and `oversample`. Without a relation the
//! internal axes are the tones.
//!
//! **What is exact and what has a tolerance.** Exact, whole numbers: the relations, the map to the
//! internal axes and every index on them. Two lines have the same frequency exactly if they have the
//! same index vector, a line is at 0 Hz exactly if its vector is 0, and a product of any order that
//! falls on a line of the set is in that line, because the time samples put it there. Nothing
//! compares frequencies for that. A tolerance is allowed in three places only:
//! 1. whether a combination of the TONES is 0 Hz ([`super::relations`]: all relations together, some
//!    rounding steps per tone; not to be told = refused). The set asks once, and a source asks the
//!    same judge where one of its harmonics lies beyond the relations looked for
//!    ([`FreqSet::row`]);
//! 2. which line a frequency from outside means ([`FreqSet::find`]);
//! 3. whether a swept frequency cancels a line ([`FreqSet::zero`]).
//!
//! The frequency of a line is that of its first name, rounded once; its other names and
//! its index give the same within the rounding of the tones.

use super::relations::{self, Relations, Verdict, dot, each};
use std::collections::BTreeMap;

/// A frequency from outside (a source's, `1 / Tperiod`) is a line of the set within this share of
/// itself: what 10 digits of a period can say.
const GIVEN: f64 = 1e-9;
/// `f + shift` of a swept `f` is 0 Hz below this share of `f`: a point of a logarithmic sweep is a
/// power, good to some ten rounding steps.
const CANCELS: f64 = 128.0 * f64::EPSILON;
/// Index vectors looked at for relations; larger cards are refused ([`FreqSet::too_large`]).
const MAX_SEARCH: usize = 1 << 24;
/// Relations with indices up to this are always looked for, whatever the orders are (less with four
/// tones and more, whose box would have over [`LEAST_BOX`] vectors): 1 kHz and 13 kHz are one
/// waveform at any order.
const LEAST: i64 = 64;
const LEAST_BOX: f64 = 524_288.0;
/// Largest index on an axis with the orders of the card: beyond, no grid is allowed anyway.
const MAX_INDEX: i64 = 1 << 24;

/// Why there is no set.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum NoSet {
    /// About how many samples the common period of the tones needs, too many to begin.
    TooLarge(f64),
    /// This combination of the tones is 0 Hz or not: their digits do not tell.
    Unclear(Vec<i64>),
}

/// The lines on which harmonics fall ([`FreqSet::row`]).
pub(crate) struct Row {
    /// `(n, line, its negative)`.
    pub on: Vec<(i64, usize, bool)>,
    /// `(n, line)` of which the digits of the tones do not tell whether they are one frequency.
    pub unclear: Vec<(i64, usize)>,
}

/// One frequency.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Line {
    /// On the internal axes.
    pub k: Vec<i32>,
    /// Above 0, exactly 0 for 0 Hz.
    pub f: f64,
    /// The index vectors over the deck's tones with this frequency (not its negative), as far as
    /// they are in the set; the lowest mixing order first.
    pub names: Vec<Vec<i32>>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct FreqSet {
    /// As in the deck.
    pub tones: Vec<f64>,
    pub order: Vec<u32>,
    pub maxorder: u32,
    /// `lines[0]` is 0 Hz; the others in order of (mixing order, index vector) of their first name.
    pub lines: Vec<Line>,
    /// `[tone][axis]`: the tone as an index vector on the internal axes.
    pub map: Vec<Vec<i32>>,
    /// Frequency and largest index per internal axis.
    pub base: Vec<f64>,
    pub reach: Vec<u32>,
    /// Samples per internal axis (powers of two).
    pub grid: Vec<usize>,
    relations: Relations,
    /// Lines by `k`.
    at: BTreeMap<Vec<i32>, usize>,
}

/// Is `k` in the set? (`k` or `-k`, not both, is stored.)
fn wanted(k: &[i32], order: &[u32], maxorder: u32) -> bool {
    let sum: u32 = k.iter().map(|v| v.unsigned_abs()).sum();
    let tones = k.iter().filter(|v| **v != 0).count();
    k.iter().zip(order).all(|(v, o)| v.unsigned_abs() <= *o) && (tones <= 1 || sum <= maxorder)
}

fn rank(k: &[i32]) -> u32 {
    k.iter().map(|v| v.unsigned_abs()).sum()
}

pub(super) fn minus(k: &[i32]) -> Vec<i32> {
    k.iter().map(|v| -v).collect()
}

/// By index sum, `k` before `-k`; none twice.
pub(super) fn sort_names(v: &mut Vec<Vec<i32>>) {
    v.sort_by_cached_key(|k| {
        let first = k.iter().find(|v| **v != 0).is_none_or(|v| *v > 0);
        let up = if first { k.clone() } else { minus(k) };
        (rank(k), std::cmp::Reverse(up), !first)
    });
    v.dedup();
}

/// The internal axes of the tones.
#[derive(Clone)]
struct Axes {
    /// `[tone][axis]`.
    map: Vec<Vec<i32>>,
    base: Vec<f64>,
    relations: Relations,
}

/// `top`: how far relations are looked for, the largest index per tone.
fn axes(tones: &[f64], top: &[i64]) -> Result<Axes, NoSet> {
    let (relations, mut m) = relations::find(tones, top).map_err(NoSet::Unclear)?;
    let na = m.first().map_or(0, Vec::len);
    if na == tones.len() {
        return Ok(Axes {
            map: (0..na)
                .map(|i| (0..na).map(|j| i32::from(i == j)).collect())
                .collect(),
            base: tones.to_vec(),
            relations,
        });
    }
    // of the many bases of the same axes one with small numbers: a column plus or minus another
    // one while that makes the tones' own indices smaller (a property of the tones alone)
    let size = |m: &[Vec<i64>]| -> i64 { m.iter().flatten().map(|m| m.abs()).sum() };
    let mut best = size(&m);
    loop {
        let mut next = None;
        for a in 0..na {
            for b in (0..na).filter(|&b| b != a) {
                for s in [1, -1] {
                    let mut t = m.clone();
                    t.iter_mut().for_each(|t| t[a] += s * t[b]);
                    let z = size(&t);
                    if z < best {
                        (best, next) = (z, Some(t));
                    }
                }
            }
        }
        match next {
            Some(t) => m = t,
            None => break,
        }
    }
    // (two samples per period of the fastest tone)
    let large = |m: &[Vec<i64>]| {
        let largest = m.iter().flatten().fold(0, |a, m| a.max(m.abs()));
        NoSet::TooLarge(2.0 * largest as f64)
    };
    // it must be the tones again, in numbers that an index can hold: what is found is equal, so
    // there is no way back to axes on which it is not
    let same = |base: &[f64]| {
        m.iter().zip(tones).all(|(m, &t)| {
            let f = dot(m.iter().map(|&m| m as f64), base);
            let all: f64 = m.iter().zip(base).map(|(&m, b)| (m as f64 * b).abs()).sum();
            (f - t).abs() <= 1e-11 * all
        })
    };
    // (from the smallest tones if the small axes get lost beside the large ones)
    let base = solve(&m, tones).filter(|b| same(b));
    let Some(mut base) = base.or_else(|| solve_small(&m, tones).filter(|b| same(b))) else {
        return Err(large(&m));
    };
    for c in 0..na {
        if base[c] < 0.0 {
            base[c] = -base[c];
            m.iter_mut().for_each(|m| m[c] = -m[c]);
        }
    }
    if base.contains(&0.0) || m.iter().flatten().any(|m| m.abs() > MAX_INDEX) {
        return Err(large(&m));
    }
    let map = (m.iter())
        .map(|m| m.iter().map(|&v| v as i32).collect())
        .collect();
    Ok(Axes {
        map,
        base,
        relations,
    })
}

/// `m x = t` from as many of the equations as there are unknowns (elimination with row pivots;
/// the others agree by construction).
fn solve(m: &[Vec<i64>], t: &[f64]) -> Option<Vec<f64>> {
    let na = m.first()?.len();
    let mut a = equations(m, t);
    for c in 0..na {
        let p = (c..a.len()).max_by(|&x, &y| a[x][c].abs().total_cmp(&a[y][c].abs()))?;
        a.swap(c, p);
        if a[c][c] == 0.0 {
            return None;
        }
        eliminate(&mut a, c, c);
    }
    Some((0..na).map(|c| a[c][na] / a[c][c]).collect())
}

fn equations(m: &[Vec<i64>], t: &[f64]) -> Vec<Vec<f64>> {
    (m.iter().zip(t))
        .map(|(m, &t)| m.iter().map(|&v| v as f64).chain([t]).collect())
        .collect()
}

/// Takes unknown `c` out of every equation but `row`.
fn eliminate(a: &mut [Vec<f64>], row: usize, c: usize) {
    let from = a[row].clone();
    for (_, r) in a.iter_mut().enumerate().filter(|(i, _)| *i != row) {
        let q = r[c] / from[c];
        r.iter_mut().zip(&from).for_each(|(r, v)| *r -= q * v);
    }
}

/// [`solve`] from the smallest tones on: an unknown far below the others keeps its digits.
fn solve_small(m: &[Vec<i64>], t: &[f64]) -> Option<Vec<f64>> {
    let na = m.first()?.len();
    let mut a = equations(m, t);
    a.sort_by(|a, b| a[na].total_cmp(&b[na]));
    let mut row_of: Vec<Option<usize>> = vec![None; na];
    for row in 0..a.len() {
        let c = (0..na)
            .filter(|&c| row_of[c].is_none())
            .max_by(|&x, &y| a[row][x].abs().total_cmp(&a[row][y].abs()));
        // (the coefficients are small whole numbers: what follows from those before is 0 but for
        // rounding)
        if let Some(c) = c.filter(|&c| a[row][c].abs() > 1e-6) {
            eliminate(&mut a, row, c);
            row_of[c] = Some(row);
        }
    }
    (row_of.iter().enumerate())
        .map(|(c, row)| row.map(|r| a[r][na] / a[r][c]))
        .collect()
}

impl FreqSet {
    /// `oversample`: samples per tone >= oversample * (2 order + 1), rounded up to a power of two.
    pub fn new(
        tones: &[f64],
        order: &[u32],
        maxorder: u32,
        oversample: &[u32],
    ) -> Result<FreqSet, NoSet> {
        // (every set made from this one takes over the axes)
        let axes = axes(tones, &search(order, oversample))?;
        let reach = (axes.map.iter().zip(order))
            .flat_map(|(m, &o)| m.iter().map(move |m| i64::from(m.abs()) * i64::from(o)))
            .fold(0, i64::max);
        if reach > MAX_INDEX {
            return Err(NoSet::TooLarge(2.0 * reach as f64));
        }
        Ok(FreqSet::build(
            tones,
            axes,
            order,
            maxorder,
            &|_, axis, reach| u64::from(per_axis(axis, oversample)) * (2 * u64::from(reach) + 1),
        ))
    }

    /// At most one tone: its harmonics up to `top`, on the fewest samples.
    pub fn one(tone: Option<(f64, u32)>) -> FreqSet {
        let (f, top): (Vec<f64>, Vec<u32>) = tone.into_iter().unzip();
        let axes = Axes {
            map: f.iter().map(|_| vec![1]).collect(),
            base: f.clone(),
            relations: Relations::none(&f),
        };
        let max = top.first().copied().unwrap_or(0);
        FreqSet::build(&f, axes, &top, max, &|_, _, reach| 2 * u64::from(reach) + 1)
    }

    /// Is the card too large to look for the relations of its tones? The number of index vectors.
    pub fn too_large(order: &[u32], oversample: &[u32]) -> Option<f64> {
        let all: f64 = (search(order, oversample).iter())
            .map(|&t| 2.0 * t as f64 + 1.0)
            .product();
        let longest = (search(order, oversample).iter()).fold(0, |a, &t| a.max(t));
        let looked = all / (2.0 * longest as f64 + 1.0);
        (looked > MAX_SEARCH as f64).then_some(looked)
    }

    /// Another truncation on the same axes. `oversample` per tone.
    pub fn resized(&self, order: &[u32], maxorder: u32, oversample: &[u32]) -> FreqSet {
        FreqSet::build(
            &self.tones,
            self.axes(),
            order,
            maxorder,
            &|_, axis, reach| u64::from(per_axis(axis, oversample)) * (2 * u64::from(reach) + 1),
        )
    }

    /// Another truncation on the samples of this one, or on more where it needs them.
    pub fn wider(&self, order: &[u32], maxorder: u32) -> FreqSet {
        FreqSet::build(&self.tones, self.axes(), order, maxorder, &|a, _, reach| {
            (self.grid[a] as u64).max(2 * u64::from(reach) + 1)
        })
    }

    /// The same lines on other samples (powers of two above twice [`FreqSet::reach`]).
    pub fn on_grid(&self, grid: Vec<usize>) -> FreqSet {
        assert!((grid.iter().zip(&self.reach)).all(|(&g, &r)| g > 2 * r as usize));
        FreqSet {
            grid,
            ..self.clone()
        }
    }

    fn axes(&self) -> Axes {
        Axes {
            map: self.map.clone(),
            base: self.base.clone(),
            relations: self.relations.clone(),
        }
    }

    /// `samples`: the least number for an axis (its number, its indices per tone, its reach).
    fn build(
        tones: &[f64],
        axes: Axes,
        order: &[u32],
        maxorder: u32,
        samples: &dyn Fn(usize, &[i32], u32) -> u64,
    ) -> FreqSet {
        let na = axes.base.len();
        let mut names: Vec<Vec<i32>> = Vec::new();
        let top: Vec<i64> = order.iter().map(|&o| i64::from(o)).collect();
        each(&top, &mut |k| {
            let k: Vec<i32> = k.iter().map(|&v| v as i32).collect();
            if wanted(&k, order, maxorder) {
                names.push(k);
            }
            true
        });
        names.sort_by(|a, b| rank(a).cmp(&rank(b)).then_with(|| b.cmp(a)));
        let mut set = FreqSet {
            tones: tones.to_vec(),
            order: order.to_vec(),
            maxorder,
            lines: vec![Line {
                k: vec![0; na],
                f: 0.0,
                names: Vec::new(),
            }],
            map: axes.map,
            base: axes.base,
            reach: vec![0; na],
            grid: Vec::new(),
            relations: axes.relations,
            at: BTreeMap::new(),
        };
        // one of `k` and `-k` per frequency, the one above 0 Hz, by its first name
        let mut seen = std::collections::BTreeSet::from([vec![0; na]]);
        for name in &names {
            let k = set.internal(name);
            let back = minus(&k);
            if seen.contains(&k) || seen.contains(&back) {
                continue;
            }
            let f = dot(name.iter().map(|&k| f64::from(k)), tones);
            for (r, k) in set.reach.iter_mut().zip(&k) {
                *r = (*r).max(k.unsigned_abs());
            }
            seen.insert(k.clone());
            let (k, f, name) = if f < 0.0 {
                (back, -f, minus(name))
            } else {
                (k, f, name.clone())
            };
            let names = vec![name];
            set.lines.push(Line { k, f, names });
        }
        let first = |l: &Line| l.names[0].clone();
        set.lines[1..].sort_by(|a, b| {
            let (a, b) = (first(a), first(b));
            rank(&a).cmp(&rank(&b)).then_with(|| b.cmp(&a))
        });
        set.at = (set.lines.iter().enumerate())
            .map(|(l, line)| (line.k.clone(), l))
            .collect();
        for name in names {
            // (the negative of a line has the negative names)
            if let Some(&l) = set.at.get(&set.internal(&name))
                && !set.lines[l].names.contains(&name)
            {
                set.lines[l].names.push(name);
            }
        }
        set.grid = (0..na)
            .map(|a| {
                let axis: Vec<i32> = set.map.iter().map(|m| m[a]).collect();
                samples(a, &axis, set.reach[a])
                    .min(1 << 30)
                    .next_power_of_two() as usize
            })
            .collect();
        set
    }

    /// A number per tone from the samples and the reach of its axes: the smallest.
    pub fn per_tone(&self, of: impl Fn(usize, u32) -> u32) -> Vec<u32> {
        (self.map.iter())
            .map(|m| {
                (m.iter().zip(self.grid.iter().zip(&self.reach)))
                    .filter(|(m, _)| **m != 0)
                    .map(|(_, (&g, &r))| of(g, r))
                    .min()
                    .unwrap_or(1)
            })
            .collect()
    }

    /// Any index vector over the deck's tones on the internal axes. One too large for an index is
    /// the largest one, which no set has.
    pub fn internal(&self, name: &[i32]) -> Vec<i32> {
        const TOP: i64 = i32::MAX as i64;
        (0..self.base.len())
            .map(|a| {
                let k = (name.iter().zip(&self.map)).map(|(&k, m)| i64::from(k) * i64::from(m[a]));
                k.sum::<i64>().clamp(-TOP, TOP) as i32
            })
            .collect()
    }

    /// Every index vector of the card up to the index sum `limit`, `k` before `-k`. The list and its
    /// order depend on `order=` and `maxorder=` alone: with a `.step` over a tone every run has
    /// the same one, whichever of them are one frequency there.
    pub fn all_names(&self, limit: u32) -> Vec<Vec<i32>> {
        let mut v: Vec<Vec<i32>> = (self.lines.iter())
            .flat_map(|l| &l.names)
            .filter(|k| rank(k) <= limit)
            .flat_map(|k| [k.clone(), minus(k)])
            .collect();
        sort_names(&mut v);
        v
    }

    /// The line at the internal index `k`; `true`: it is the line's negative.
    pub fn index(&self, k: &[i32]) -> Option<(usize, bool)> {
        (self.at.get(k).map(|&l| (l, false))).or_else(|| self.at.get(&minus(k)).map(|&l| (l, true)))
    }

    /// The line at any index vector over the deck's tones: also one above the orders, if its
    /// frequency is in the set.
    pub fn named(&self, name: &[i32]) -> Option<(usize, bool)> {
        self.index(&self.internal(name))
    }

    pub fn samples(&self) -> usize {
        (self.grid.iter()).fold(1, |a: usize, &g| a.saturating_mul(g))
    }

    /// The line of a frequency that comes from outside (sources): the nearest one, if it is
    /// near and no other one is.
    pub fn find(&self, f: f64) -> Option<usize> {
        let away = |l: usize| (self.lines[l].f - f).abs();
        let near = (0..self.lines.len()).min_by(|&a, &b| away(a).total_cmp(&away(b)))?;
        let next = (0..self.lines.len())
            .filter(|&l| l != near)
            .fold(f64::INFINITY, |m, l| fs_spec::fmin(m, away(l)));
        if next == 0.0 {
            // several lines with this very number: the tone among them, no product beside it
            let tone = |l: &Line| l.names.iter().any(|k| rank(k) == 1);
            let mut tones =
                (0..self.lines.len()).filter(|&l| away(l) == 0.0 && tone(&self.lines[l]));
            let one = tones.next();
            return one.filter(|_| tones.next().is_none());
        }
        (away(near) <= GIVEN * f.abs() && away(near) <= 1e-3 * next).then_some(near)
    }

    /// Several lines are as good as the nearest one for `f`: [`FreqSet::find`] has none.
    pub fn several(&self, f: f64) -> bool {
        (self.lines.iter()).any(|l| (l.f - f).abs() <= GIVEN * f.abs()) && self.find(f).is_none()
    }

    /// The lines at `c + n s` (index vectors over the deck's tones) with a whole number `n` in
    /// `range`, each `n` once. On the internal axes that is exact; a harmonic beyond the relations
    /// that were looked for (the 999th of 1 kHz on a tone at 999 kHz) is asked of the tones by the
    /// same rule.
    pub fn row(&self, c: &[i32], s: &[i32], range: std::ops::RangeInclusive<i64>) -> Row {
        let (ic, is) = (self.internal(c), self.internal(s));
        let fs = dot(s.iter().map(|&k| f64::from(k)), &self.tones);
        let mut on: BTreeMap<i64, (bool, usize, bool)> = BTreeMap::new();
        let mut unclear = Vec::new();
        for (l, line) in self.lines.iter().enumerate() {
            for back in [false, true] {
                let sign = if back { -1 } else { 1 };
                let gap = |a: usize| i64::from(sign * line.k[a]) - i64::from(ic[a]);
                // the first axis on which `s` moves gives `n`, the others must agree
                let first = (0..is.len()).find(|&a| is[a] != 0);
                let n = first.map_or(0, |a| gap(a) / i64::from(is[a]));
                if (0..is.len()).all(|a| gap(a) == n * i64::from(is[a])) {
                    if range.contains(&n) {
                        on.entry(n)
                            .and_modify(|e| {
                                if !e.0 {
                                    *e = (true, l, back);
                                }
                            })
                            .or_insert((true, l, back));
                    }
                    continue;
                }
                if first.is_none() {
                    continue;
                }
                let name = line.names.first();
                // (`c` less the line)
                let off: Vec<i64> = (0..self.tones.len())
                    .map(|i| i64::from(c[i]) - i64::from(sign * name.map_or(0, |k| k[i])))
                    .collect();
                let away = dot(off.iter().map(|&d| d as f64), &self.tones);
                let n = (-away / fs).round() as i64;
                if !range.contains(&n) {
                    continue;
                }
                let d: Vec<i64> = (off.iter().zip(s))
                    .map(|(d, &s)| d + n * i64::from(s))
                    .collect();
                let all: f64 = (d.iter().zip(&self.tones))
                    .map(|(&d, f)| d.abs() as f64 * f)
                    .sum();
                if !Relations::possible(dot(d.iter().map(|&d| d as f64), &self.tones), all) {
                    continue;
                }
                match self.relations.judge(&d) {
                    Verdict::Zero => {
                        on.entry(n).or_insert((false, l, back));
                    }
                    Verdict::Unclear => unclear.push((n, l)),
                    Verdict::Apart => {}
                }
            }
        }
        unclear.retain(|(n, _)| !on.contains_key(n));
        let on = on.into_iter().map(|(n, (_, l, back))| (n, l, back));
        Row {
            on: on.collect(),
            unclear,
        }
    }

    /// Is `f + shift` 0 Hz? `f`: a swept frequency, `shift`: that of a sideband.
    pub fn zero(&self, f: f64, shift: f64) -> bool {
        (f + shift).abs() <= CANCELS * fs_spec::fmax(f.abs(), shift.abs())
    }

    /// The lines in the order of their frequencies; the first is 0 Hz.
    pub fn sorted(&self) -> Vec<usize> {
        let mut by: Vec<usize> = (0..self.lines.len()).collect();
        by.sort_by(|&a, &b| self.lines[a].f.total_cmp(&self.lines[b].f).then(a.cmp(&b)));
        by
    }

    /// Is the line at the edge of the set (twice the order would have products beside it)?
    pub fn at_edge(&self, l: usize) -> bool {
        self.lines[l].names.first().is_some_and(|k| {
            let single = k.iter().filter(|v| **v != 0).count() <= 1;
            (k.iter().zip(&self.order)).any(|(k, &o)| k.unsigned_abs() == o)
                || (!single && rank(k) == self.maxorder)
        })
    }

    /// How far up a line stands: its first name, each tone measured by its order.
    pub fn weight(&self, l: usize) -> f64 {
        self.lines[l].names.first().map_or(0.0, |k| {
            (k.iter().zip(&self.order))
                .map(|(k, &o)| f64::from(k.unsigned_abs()) / f64::from(o))
                .sum()
        })
    }

    /// Grid position of the internal index vector `a + s b` (`s` = +-1), wrapped per axis.
    pub fn pos(&self, a: &[i32], b: &[i32], s: i32) -> usize {
        let mut p = 0;
        for (i, &n) in self.grid.iter().enumerate() {
            p = p * n + (a[i] + s * b[i]).rem_euclid(n as i32) as usize;
        }
        p
    }
}

/// How far relations are looked for: up to the largest index that the samples tell apart and that
/// twice the order reaches, at least [`LEAST`].
fn search(order: &[u32], oversample: &[u32]) -> Vec<i64> {
    let mut least = LEAST;
    let others = order.len().max(1) as i32 - 1;
    while least > 1 && (0..others).fold(1.0, |b, _| b * (2 * least + 1) as f64) > LEAST_BOX {
        least /= 2;
    }
    (order.iter().zip(oversample))
        .map(|(&o, &s)| (i64::from(s.max(4)) * (2 * i64::from(o) + 1)).max(least))
        .collect()
}

/// The largest oversampling of the tones on an axis.
fn per_axis(axis: &[i32], oversample: &[u32]) -> u32 {
    (axis.iter().zip(oversample))
        .filter(|(m, _)| **m != 0)
        .map(|(_, &s)| s)
        .max()
        .unwrap_or(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn freqs(s: &FreqSet) -> Vec<f64> {
        s.sorted().into_iter().map(|l| s.lines[l].f).collect()
    }

    #[test]
    fn one_tone() {
        let s = FreqSet::new(&[1e6], &[3], 3, &[4]).unwrap();
        assert_eq!(freqs(&s), vec![0.0, 1e6, 2e6, 3e6]);
        assert_eq!(s.grid, vec![32]);
    }

    /// 5 and 7 MHz with order 3: the products by maximum mixing order (hand count).
    #[test]
    fn two_tones_by_mixing_order() {
        let f = |m| {
            let s = FreqSet::new(&[5.0, 7.0], &[3, 3], m, &[1, 1]).unwrap();
            freqs(&s)
        };
        let none = vec![0.0, 5.0, 7.0, 10.0, 14.0, 15.0, 21.0];
        assert_eq!(f(0), none);
        assert_eq!(f(1), none);
        assert_eq!(f(2), [0.0, 2.0, 5.0, 7.0, 10.0, 12.0, 14.0, 15.0, 21.0]);
        let want = [
            0.0, 2.0, 3.0, 5.0, 7.0, 9.0, 10.0, 12.0, 14.0, 15.0, 17.0, 19.0, 21.0,
        ];
        assert_eq!(f(3), want);
    }

    /// Three tones without a relation, orders 5, 2, 2 and mixing order 5: against a count by
    /// brute force over all sign choices; the axes are the tones.
    #[test]
    fn three_tones_count() {
        let tones = [10.0, 10.95317, 11.05211];
        let s = FreqSet::new(&tones, &[5, 2, 2], 5, &[1, 1, 1]).unwrap();
        let mut n = 0;
        for a in -5i32..=5 {
            for b in -2i32..=2 {
                for c in -2i32..=2 {
                    let sum = a.abs() + b.abs() + c.abs();
                    let single = [a, b, c].iter().filter(|v| **v != 0).count() <= 1;
                    n += usize::from(sum <= 5 || single);
                }
            }
        }
        assert_eq!(2 * s.lines.len() - 1, n);
        assert!(s.lines[1..].iter().all(|l| l.f > 0.0 && l.names.len() == 1));
        assert!(s.lines.iter().all(|l| l.k == l.names[0]));
        assert_eq!(s.base, tones);
    }

    /// Every frequency once, with all its names, against all pairs of index vectors in exact
    /// whole numbers.
    #[test]
    fn one_line_per_frequency() {
        for (tones, order, max, axes) in [
            (vec![1i64, 2], vec![2, 2], 3, 1),
            (vec![17, 1], vec![10, 10], 10, 1),
            (vec![700, 1000, 1300], vec![5, 5, 5], 5, 1),
            (vec![1000, 980], vec![7, 7], 14, 1),
            // a relation of three tones only: two axes
            (vec![1_000_000, 1_414_213, 2_414_213], vec![3, 3, 3], 5, 2),
            // two of three
            (vec![2_000, 3_000, 1_414_213], vec![3, 3, 2], 6, 2),
            (vec![1_000_000_000, 1_000_000_001], vec![3, 3], 6, 2),
            (vec![10_000_000_000, 5_000_000_003], vec![3, 3], 6, 2),
            (vec![6, 10, 15, 7], vec![1, 2, 1, 2], 4, 1),
        ] {
            let what = format!("{tones:?}");
            let f: Vec<f64> = tones.iter().map(|&t| t as f64 * 0.1).collect();
            let s = FreqSet::new(&f, &order, max, &vec![1; f.len()]).unwrap();
            assert_eq!(s.base.len(), axes, "{what}");
            let mut want: BTreeMap<i64, usize> = BTreeMap::new();
            let top: Vec<i64> = order.iter().map(|&o| i64::from(o)).collect();
            each(&top, &mut |k| {
                let name: Vec<i32> = k.iter().map(|&v| v as i32).collect();
                if wanted(&name, &order, max) {
                    let f: i64 = k.iter().zip(&tones).map(|(k, t)| k * t).sum();
                    *want.entry(f).or_default() += 1;
                    let (l, neg) = s.named(&name).unwrap();
                    let own = s.lines[l].f * if neg { -1.0 } else { 1.0 };
                    assert!(
                        (own - f as f64 * 0.1).abs() <= 1e-7 + 1e-15 * own.abs(),
                        "{what} {name:?}"
                    );
                    let name = if neg { minus(&name) } else { name };
                    assert!(s.lines[l].names.contains(&name), "{what} {name:?}");
                }
                true
            });
            assert_eq!(2 * s.lines.len() - 1, want.len(), "{what}");
            for l in &s.lines {
                let f = (l.f * 10.0).round() as i64;
                assert_eq!(l.names.len(), want[&f], "{what} {l:?}");
                assert!(l.f > 0.0 || l.k.iter().all(|k| *k == 0));
                let own: f64 =
                    l.k.iter()
                        .zip(&s.base)
                        .map(|(&k, b)| f64::from(k) * b)
                        .sum();
                assert!((own - l.f).abs() <= 1e-12 * s.tones.iter().sum::<f64>() * 10.0);
            }
            assert!((s.grid.iter().zip(&s.reach)).all(|(&g, &r)| g > 2 * r as usize));
        }
    }

    /// Tones that are not whole numbers in binary, and a period given with ten digits.
    #[test]
    fn frequencies_from_outside() {
        let third = 1.0 / 3e-6;
        let s = FreqSet::new(&[1e6, third], &[3, 3], 6, &[1, 1]).unwrap();
        assert_eq!(s.base.len(), 1);
        assert_eq!(s.named(&[0, 3]), s.named(&[1, 0]));
        assert_eq!(s.find(333_333.333_3), s.named(&[0, 1]).map(|l| l.0));
        assert_eq!(s.find(333_334.0), None);
        // half a hertz beside 1 GHz: two lines, and their beat is not 0 Hz
        let s = FreqSet::new(&[1e9, 1e9 + 0.5], &[1, 1], 2, &[1, 1]).unwrap();
        assert_eq!(s.find(1e9), s.named(&[1, 0]).map(|l| l.0));
        assert_eq!(s.find(1e9 + 0.5), s.named(&[0, 1]).map(|l| l.0));
        assert_eq!(s.find(1e9 + 0.2), None);
        assert_eq!(freqs(&s)[1], 0.5);
        assert!(s.zero(1e9, -1e9) && !s.zero(1e9 + 0.25, -1e9) && !s.zero(0.25, 0.0));
        // a source above the orders of its own tone on the line of another tone
        let s = FreqSet::new(&[1e3, 17e3], &[10, 10], 10, &[4, 4]).unwrap();
        assert_eq!(s.named(&[17, 0]), s.named(&[0, 1]));
    }

    /// Sets that are made from one another have the same axes.
    #[test]
    fn sizes_share_the_axes() {
        let s = FreqSet::new(&[1e3, 1.3e3], &[2, 2], 2, &[4, 4]).unwrap();
        assert_eq!(s.base, vec![100.0]);
        let (w, t) = (s.wider(&[6, 6], 4), s.resized(&[1, 1], 1, &[2, 2]));
        for other in [&w, &t] {
            assert_eq!((&other.map, &other.base), (&s.map, &s.base));
        }
        assert!(s.lines.iter().all(|l| w.index(&l.k).is_some_and(|m| !m.1)));
        // order 1 with maximum mixing order 1: the tones alone
        assert_eq!(freqs(&t), vec![0.0, 1e3, 1.3e3]);
    }

    /// Whether tones share an axis, and which one, depends on the tones alone: not on the orders,
    /// not on what is cheaper (10 and 11 MHz need more samples together than apart).
    #[test]
    fn axes_belong_to_the_tones() {
        for order in [[3u32, 3], [9, 3], [1, 20]] {
            for max in [1, 3, 30] {
                let s = FreqSet::new(&[10e6, 11e6], &order, max, &[4, 4]).unwrap();
                assert_eq!((&s.map, s.base[0]), (&vec![vec![10], vec![11]], 1e6));
                assert_eq!(
                    s.grid[0],
                    (4 * (2 * s.reach[0] as usize + 1)).next_power_of_two()
                );
            }
        }
        let s = FreqSet::new(&[10e6, 11e6], &[3, 3], 6, &[4, 4]).unwrap();
        assert_eq!((s.reach[0], s.grid[0]), (63, 512));
        // one relation of three tones: the pair on one axis, the third on its own
        let s = FreqSet::new(&[1e6, 2e6, 1.234567e6], &[3, 3, 3], 3, &[4, 4, 4]).unwrap();
        assert_eq!(s.base, vec![1e6, 1.234567e6]);
        assert_eq!(s.map, vec![vec![1, 0], vec![2, 0], vec![0, 1]]);
        // almost twice the frequency: two tones, their beat a line of its own
        let s = FreqSet::new(&[1e6, 2e6 * (1.0 + 1e-9)], &[3, 3], 6, &[4, 4]).unwrap();
        assert_eq!(s.base.len(), 2);
        assert!((freqs(&s)[1] - 2e-3).abs() < 1e-9);
        assert_eq!(s.lines.iter().map(|l| l.names.len()).max(), Some(1));
    }

    /// Repeatable numbers (Knuth's MMIX generator).
    struct Dice(u64);

    impl Dice {
        fn upto(&mut self, n: i64) -> i64 {
            self.0 = (self.0.wrapping_mul(6_364_136_223_846_793_005))
                .wrapping_add(1_442_695_040_888_963_407);
            ((self.0 >> 33) as i64) % (n + 1)
        }
    }

    /// Tones for which the answer is known: whole numbers of 0.01 Hz, some multiples of each other,
    /// some close to each other, some both, some neither.
    fn some_tones(d: &mut Dice) -> Vec<i64> {
        let n = 2 + d.upto(1) as usize;
        let unit = [1, 100, 12_345, 1_000_000_000, 70_000_000_003][d.upto(4) as usize];
        let mut t: Vec<i64> = vec![unit * (1 + d.upto(12))];
        while t.len() < n {
            let from = t[d.upto(t.len() as i64 - 1) as usize];
            t.push(match d.upto(4) {
                0 => unit * (1 + d.upto(12)),
                1 => from + 1 + d.upto(200),
                2 => from * (2 + d.upto(3)),
                3 => from * (2 + d.upto(3)) + 1 + d.upto(3),
                _ => 1 + d.upto(900_000_000),
            });
        }
        t
    }

    /// Lines, their names, their frequencies and where the harmonics of any line fall, for random
    /// tones, against whole numbers; also with tones that carry some rounding errors.
    #[test]
    fn random_tones_against_whole_numbers() {
        let mut d = Dice(121);
        let (mut joined, mut apart) = (0, 0);
        for case in 0..3000 {
            let t = some_tones(&mut d);
            let mut f: Vec<f64> = t.iter().map(|&t| t as f64 / 100.0).collect();
            if case % 2 == 1 {
                f.iter_mut().for_each(|f| {
                    *f *= 1.0 + (d.upto(2) - 1) as f64 * f64::EPSILON;
                });
            }
            let order: Vec<u32> = t.iter().map(|_| 1 + d.upto(3) as u32).collect();
            let max = 1 + d.upto(7) as u32;
            let what = format!("{t:?} order={order:?} maxorder={max}");
            let s = FreqSet::new(&f, &order, max, &vec![1; f.len()])
                .unwrap_or_else(|e| panic!("{what}: {e:?}"));
            let exact = |k: &[i32]| -> i128 {
                (k.iter().zip(&t))
                    .map(|(&k, &t)| i128::from(k) * i128::from(t))
                    .sum()
            };
            // the frequencies of the card, each with its names
            let mut want: BTreeMap<i128, Vec<Vec<i32>>> = BTreeMap::new();
            let top: Vec<i64> = order.iter().map(|&o| i64::from(o)).collect();
            each(&top, &mut |k| {
                let name: Vec<i32> = k.iter().map(|&v| v as i32).collect();
                if wanted(&name, &order, max) && exact(&name) >= 0 {
                    want.entry(exact(&name)).or_default().push(name);
                }
                true
            });
            assert_eq!(s.lines.len(), want.len(), "{what}");
            let mut at = Vec::new();
            for l in &s.lines {
                let e = exact(&l.names[0]);
                let mut names = l.names.clone();
                names.sort();
                assert_eq!(names, want[&e], "{what} {l:?}");
                let all: f64 = (l.names[0].iter().zip(&f))
                    .map(|(k, f)| f64::from(k.abs()) * f)
                    .sum();
                let by_index = dot(l.k.iter().map(|&k| f64::from(k)), &s.base);
                // a step from the tone, half a step each: its decimal form, the sum, this number
                let own = (l.f - e as f64 / 100.0).abs();
                assert!(own <= 2.5 * f64::EPSILON * all, "{what} {l:?}");
                assert!((by_index - l.f).abs() <= 1e-13 * f.iter().sum::<f64>() * 10.0);
                at.push(e);
            }
            if s.base.len() < t.len() {
                joined += 1;
            } else {
                apart += 1;
            }
            // harmonics and sidebands
            let any = |d: &mut Dice| s.lines[d.upto(s.lines.len() as i64 - 1) as usize].clone();
            for _ in 0..4 {
                let (c, m) = (any(&mut d), any(&mut d));
                if m.f == 0.0 {
                    continue;
                }
                let row = s.row(&c.names[0], &m.names[0], -300..=300);
                assert!(row.unclear.is_empty(), "{what} {c:?} {m:?}");
                let mut lines: Vec<(i64, usize, bool)> = Vec::new();
                for n in -300i64..=300 {
                    let e = exact(&c.names[0]) + i128::from(n) * exact(&m.names[0]);
                    if let Some(l) = at.iter().position(|a| *a == e.abs()) {
                        lines.push((n, l, e < 0));
                    }
                }
                let got: Vec<_> = (row.on.into_iter())
                    .map(|(n, l, back)| (n, l, back && l != 0))
                    .collect();
                assert_eq!(got, lines, "{what} {c:?} {m:?}");
            }
        }
        assert!(joined > 500 && apart > 500, "{joined} {apart}");
    }

    /// One relation that is exact and another one that holds only within its own rounding: 63 f1 -
    /// 32 f2 + f3 is f3 - f1, which is half a hertz.
    #[test]
    fn a_relation_brings_no_rounding_into_another() {
        for f in [
            [4e12, 8e12, 4e12 + 0.5],
            [8e12, 4e12 + 0.5, 4e12],
            [4e12 + 0.5, 4e12, 8e12],
        ] {
            for order in [2, 5, 20] {
                let s = FreqSet::new(&f, &[order; 3], order, &[1; 3]).unwrap();
                assert_eq!(s.base.len(), 2);
                assert_eq!(freqs(&s)[..2], [0.0, 0.5]);
            }
        }
    }

    /// Ratios of whole numbers and sums, printed with 15 digits, are these ratios and sums, also if
    /// the last digits are 0 and the number looks short.
    #[test]
    fn fifteen_digits_are_enough() {
        let print = |f: f64| format!("{f:.14e}").parse::<f64>().unwrap();
        let axes = |f: &[f64]| {
            let s = FreqSet::new(f, &vec![1; f.len()], 1, &vec![1; f.len()]);
            s.unwrap_or_else(|e| panic!("{f:?}: {e:?}")).base.len()
        };
        assert_eq!(axes(&[1e3, 37.037_037_037_037]), 1);
        assert_eq!(axes(&[56_320_000.0, 20_391_724.137_931]), 1);
        for f in [1e3, 13.56e6, 2.4e9] {
            for m in 1..=64 {
                for n in (1..=64).filter(|n| *n != m) {
                    let g = print(f * f64::from(m) / f64::from(n));
                    assert_eq!(axes(&[f, g]), 1, "{f} {m}/{n}");
                }
            }
        }
        let mut d = Dice(15);
        for case in 0..20_000 {
            // four digits, 100 Hz to 10 GHz
            let f = (1000 + d.upto(8999)) as f64 * [0.1, 1e2, 1e4, 1e6][d.upto(3) as usize];
            let (m, n) = (1 + d.upto(63), 1 + d.upto(63));
            if m == n {
                continue;
            }
            let g = print(f * m as f64 / n as f64);
            assert_eq!(axes(&[f, g]), 1, "{f} {m}/{n}");
            if case % 50 == 0 {
                // both tones printed, an unrelated one, and a printed sum
                let h = print(f * (0.3 + d.upto(1_000_000) as f64 * 1.234_567e-6));
                assert_eq!(axes(&[g, h, print(g + h)]), 2, "{g} {h}");
                assert_eq!(axes(&[f, h, print(13.0 * f + 9.0 * h)]), 2, "{f} {h}");
            }
        }
    }

    /// A short number means itself: ten steps beside the double of another one it is another tone.
    #[test]
    fn short_numbers_are_exact() {
        let f = [100_000_000_000.0, 100_000_000_001.0, 100_000_000_070.04];
        let s = FreqSet::new(&f, &[1; 3], 2, &[1; 3]).unwrap();
        let row = s.row(&[1, 0, 0], &[-1, 1, 0], 0..=100);
        assert!(row.unclear.is_empty());
        let third = s.find(f[2]).unwrap();
        assert!(row.on.iter().all(|r| r.1 != third), "{:?}", row.on);
        // the difference of two large ones, 13 mHz, beside a tone of 12.7 mHz: some steps of the
        // large ones, but 2 % of the small one
        let f = |small: f64| [1e11, 1e11 + 0.013, small];
        let e = FreqSet::new(&f(0.0127), &[1; 3], 2, &[1; 3]);
        assert!(matches!(e, Err(NoSet::Unclear(_))), "{e:?}");
        let s = FreqSet::new(&f(0.013), &[1; 3], 2, &[1; 3]).unwrap();
        assert_eq!(s.base.len(), 2);
    }

    /// The axes and the lines are those of the tones in any order, also with one that is far below the
    /// rounding of the others.
    #[test]
    fn the_order_of_the_tones_does_not_matter() {
        let pair = [3e9, 3_000_000_000.000_000_5];
        for f in [
            [pair[0], pair[1], 1e-9],
            [pair[0], 1e-9, pair[1]],
            [1e-9, pair[1], pair[0]],
        ] {
            let s = FreqSet::new(&f, &[1; 3], 1, &[1; 3]).unwrap();
            assert_eq!((s.base.len(), s.lines.len()), (2, 3), "{f:?}");
        }
        let mut d = Dice(2119);
        for _ in 0..300 {
            let t = [some_tones(&mut d), vec![1]].concat();
            let f: Vec<f64> = t.iter().map(|&t| t as f64 / 100.0).collect();
            let n = f.len();
            let sizes = |turn: usize| {
                let f: Vec<f64> = (0..n).map(|i| f[(i + turn) % n]).collect();
                let s = FreqSet::new(&f, &vec![1; n], 2, &vec![1; n]);
                s.map(|s| (s.base.len(), s.lines.len())).ok()
            };
            for turn in 1..n {
                assert_eq!(sizes(turn), sizes(0), "{f:?} {turn}");
            }
        }
    }

    /// Half a relation is none, and small axes keep their numbers beside large ones.
    #[test]
    fn small_axes_beside_large_ones() {
        let turns =
            |f: [f64; 3]| [[0, 1, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]].map(|t| t.map(|i| f[i]));
        for f in turns([4e12, 4_000_000_000_001.0, 2.0]) {
            let s = FreqSet::new(&f, &[3; 3], 6, &[4; 3]).unwrap();
            assert_eq!(s.base.len(), 2, "{f:?}");
            let line = |t: f64| s.find(t).unwrap();
            assert!(line(4e12) != line(4_000_000_000_001.0), "{f:?}");
            assert!(s.lines.iter().any(|l| (l.f - 1.0).abs() < 1e-9), "{f:?}");
        }
        for f in turns([4e12, 4_000_000_000_001.25, 2.5]) {
            let s = FreqSet::new(&f, &[2; 3], 4, &[4; 3]).unwrap();
            assert_eq!(s.base.len(), 2, "{f:?}");
            assert!(s.find(2.5).is_some(), "{f:?}");
        }
        // 1 mHz is within the rounding here, and a tone
        for f in turns([4e12, 4_000_000_000_000.001, 1e-3]) {
            let s = FreqSet::new(&f, &[1; 3], 2, &[4; 3]).unwrap();
            assert_eq!((s.base.len(), s.lines.len()), (2, 7), "{f:?} {:?}", s.lines);
            assert!(s.find(1e-3).is_some());
        }
        // 20 mHz is within the rounding of 15 digits here, and half of the third tone
        for f in turns([4e12, 4_000_000_000_000.02, 0.04]) {
            let e = FreqSet::new(&f, &[3; 3], 6, &[4; 3]);
            assert!(matches!(e, Err(NoSet::Unclear(_))), "{f:?}");
        }
    }

    /// Lines with one and the same number: a tone is itself, a product is none of them.
    #[test]
    fn a_tie_is_not_guessed() {
        let s = FreqSet::new(&[4e12, 1e-4], &[2, 2], 2, &[4, 4]).unwrap();
        let l = s.find(4e12).unwrap();
        assert_eq!(s.lines[l].names[0], [1, 0]);
        assert!(s.find(8e12).is_some());
        let s = FreqSet::new(&[3e12, 1e12 + 1e-3, 1e-4], &[1, 1, 1], 3, &[4; 3]).unwrap();
        assert!(s.find(4e12 + 1e-3).is_none() && s.several(4e12 + 1e-3));
    }

    /// Digits that do not tell are refused with the combination, whatever the order of the tones.
    #[test]
    fn what_cannot_be_told_is_refused() {
        let by = |steps: f64| 2e6 * (1.0 + steps * f64::EPSILON);
        let set = |f: &[f64]| FreqSet::new(f, &vec![3; f.len()], 3, &vec![4; f.len()]);
        assert_eq!(set(&[1e6, by(20.0)]).unwrap().base.len(), 1);
        assert_eq!(set(&[1e6, by(200.0)]).unwrap().base.len(), 2);
        assert_eq!(set(&[1e6, by(60.0)]), Err(NoSet::Unclear(vec![-2, 1])));
        assert_eq!(set(&[by(60.0), 1e6]), Err(NoSet::Unclear(vec![-1, 2])));
        // each pair within its rounding, all three together not
        let f = 1_234_567.123_456_789_1;
        let away = f * (1.0 + 40.0 * f64::EPSILON);
        assert_eq!(set(&[2.0 * f, 4.0 * away]).unwrap().base.len(), 1);
        let e = set(&[f, 2.0 * f, 4.0 * away]);
        assert!(matches!(e, Err(NoSet::Unclear(_))), "{e:?}");
    }
}

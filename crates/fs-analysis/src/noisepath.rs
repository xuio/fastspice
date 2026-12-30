//! Where a line of an emission spectrum comes from (`fastspice emc --explain`): the arithmetic,
//! without a deck and without a simulation.
//!
//! In a settled run every part that is not linear can be replaced by a source that repeats its recorded
//! current, or a node by a source with its recorded voltage (substitution theorem). What is left is
//! linear, so the line at the receiver is the sum of what every source does alone ([`split`]). More
//! than [`LIMIT_DB`] from the recorded line there is no answer.
//!
//! Of the two ends of a switching part the one that moves more ([`Window::swing`]) is held by its
//! voltage, at the other end the current flows: with currents alone two large ones cancel at the switch
//! node, and the sum is 10 to 20 dB off. A part that is linear all the time stays one ([`Window::fit`]).
//!
//! What this cannot do: tell what is behind a diode that conducts for a part of the time. Its current
//! and the voltage at its ends contain the noise it passes on ([`passed_on`]).

use fs_libm::{cos, log10, sin, sqrt};
use fs_spec::{fmax, fmin};
use std::f64::consts::PI;

/// The sources may miss the recorded line by this much (dB).
pub const LIMIT_DB: f64 = 1.0;
/// A part is linear when the fit leaves less than this part of the power of its current.
const REST: f64 = 0.02;

/// A complex number: the size is the peak of the sine.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Phasor {
    pub re: f64,
    pub im: f64,
}

impl Phasor {
    pub fn new(re: f64, im: f64) -> Phasor {
        Phasor { re, im }
    }
    pub fn size(self) -> f64 {
        sqrt(self.re * self.re + self.im * self.im)
    }
    pub fn plus(self, o: Phasor) -> Phasor {
        Phasor::new(self.re + o.re, self.im + o.im)
    }
    pub fn minus(self, o: Phasor) -> Phasor {
        Phasor::new(self.re - o.re, self.im - o.im)
    }
    pub fn times(self, o: Phasor) -> Phasor {
        Phasor::new(
            self.re * o.re - self.im * o.im,
            self.re * o.im + self.im * o.re,
        )
    }
    pub fn scaled(self, k: f64) -> Phasor {
        Phasor::new(self.re * k, self.im * k)
    }
}

/// `a` against `b` in dB.
pub fn db(a: f64, b: f64) -> f64 {
    20.0 * log10(a / b)
}

/// The last whole periods of a run.
#[derive(Clone, Debug)]
pub struct Window<'a> {
    t: &'a [f64],
    period: f64,
    from: f64,
    to: f64,
    /// Points inside `from..to`.
    first: usize,
    last: usize,
}

/// `i = g v + c dv/dt` over a window.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Fit {
    pub g: f64,
    pub c: f64,
    /// Part of the power of the current (without its mean) that the fit does not explain.
    pub rest: f64,
}

impl Fit {
    /// A switch in front of a resistor looks linear too, but with a conductance below 0.
    pub fn linear(&self) -> bool {
        self.rest < REST && self.g >= 0.0
    }
}

impl<'a> Window<'a> {
    /// The last `periods` periods of `t`, two at least; `None`: the run is shorter.
    pub fn last(t: &'a [f64], period: f64, periods: usize) -> Option<Window<'a>> {
        let (&start, &to) = (t.first()?, t.last()?);
        let from = to - period * periods as f64;
        let good = period > 0.0 && periods > 1 && from >= start - 1e-9 * period;
        good.then(|| Window {
            t,
            period,
            from,
            to,
            first: t.partition_point(|x| *x <= from),
            last: t.partition_point(|x| *x < to),
        })
    }

    /// Calls `f(start, length, value at the start, at the end)` for every straight piece of `y`.
    fn pieces(&self, y: &[f64], mut f: impl FnMut(f64, f64, f64, f64)) {
        let begin = match self.first {
            0 => y[0],
            k => {
                let (a, b) = (self.t[k - 1], self.t[k]);
                y[k - 1] + (y[k] - y[k - 1]) * ((self.from - a) / (b - a))
            }
        };
        let (mut t0, mut y0) = (self.from, begin);
        // `to` is the last point of the run
        let inside = self.first..=self.last;
        for (&t, &y) in self.t[inside.clone()].iter().zip(&y[inside]) {
            if t > t0 {
                f(t0 - self.from, t - t0, y0, y);
            }
            (t0, y0) = (t, y);
        }
    }

    /// The last two periods of `y`, time from their start.
    pub fn curve(&self, y: &[f64]) -> Vec<(f64, f64)> {
        let mut c = Vec::new();
        if let Some(two) = Window::last(self.t, self.period, 2) {
            two.pieces(y, |t, h, a, b| {
                c.extend(c.is_empty().then_some((t, a)));
                c.push((t + h, b));
            });
        }
        c
    }

    /// The phasor of `y` at `f` (Hz).
    pub fn line(&self, y: &[f64], f: f64) -> Phasor {
        let long = self.to - self.from;
        // the Hann window 1 - cos(2 pi t / T) is three plain windows side by side
        let at = |f: f64| {
            let w = 2.0 * PI * f;
            let turn = |t: f64| Phasor::new(cos(w * t), -sin(w * t));
            let (mut slopes, mut ends) = (Phasor::default(), [None, None]);
            let mut e0 = turn(0.0);
            self.pieces(y, |t, h, a, b| {
                let e1 = turn(t + h);
                slopes = slopes.plus(e1.minus(e0).scaled((b - a) / h));
                ends[0].get_or_insert(e0.scaled(a));
                ends[1] = Some(e1.scaled(b));
                e0 = e1;
            });
            let [Some(a), Some(b)] = ends else {
                return Phasor::default();
            };
            // integral of y e^(-jwt) = (a e0 - b e1) / jw + sum of slope (e1 - e0) / w^2
            let d = a.minus(b).scaled(1.0 / w);
            Phasor::new(d.im, -d.re).plus(slopes.scaled(1.0 / (w * w)))
        };
        let side = at(f - 1.0 / long).plus(at(f + 1.0 / long));
        at(f).minus(side.scaled(0.5)).scaled(2.0 / long)
    }

    /// Root of the mean square of `y` without its mean.
    pub fn swing(&self, y: &[f64]) -> f64 {
        let (mut sum, mut square) = (0.0, 0.0);
        let mean = self.mean(y);
        self.pieces(y, |_, h, a, b| {
            let (a, b) = (a - mean, b - mean);
            square += h * (a * a + a * b + b * b) / 3.0;
            sum += h;
        });
        sqrt(square / sum)
    }

    /// Its mean over the window.
    pub fn mean(&self, y: &[f64]) -> f64 {
        let (mut sum, mut long) = (0.0, 0.0);
        self.pieces(y, |_, h, a, b| {
            sum += 0.5 * h * (a + b);
            long += h;
        });
        sum / long
    }

    /// The linear part closest to the voltage `v` across a part and the current `i` through it.
    pub fn fit(&self, v: &[f64], i: &[f64]) -> Fit {
        let (mv, mi) = (self.mean(v), self.mean(i));
        let mut parts = Vec::new();
        self.pieces(v, |_, h, a, b| {
            parts.push((h, 0.5 * (a + b) - mv, (b - a) / h));
        });
        // sums of v v, v d, d d, v i, d i, i i
        let mut s = [0.0; 6];
        let mut each = parts.iter();
        self.pieces(i, |_, _, a, b| {
            if let Some(&(h, v, d)) = each.next() {
                let i = 0.5 * (a + b) - mi;
                for (s, x) in s.iter_mut().zip([v * v, v * d, d * d, v * i, d * i, i * i]) {
                    *s += h * x;
                }
            }
        });
        let [vv, vd, dd, vi, di, ii] = s;
        if ii <= 1e-24 * mi * mi * (self.to - self.from) {
            // no current that changes, but for the last digits
            return Fit::default();
        }
        let det = vv * dd - vd * vd;
        let (g, c) = if det > 1e-12 * vv * dd {
            ((vi * dd - di * vd) / det, (di * vv - vi * vd) / det)
        } else if vv > 0.0 {
            (vi / vv, 0.0)
        } else {
            (0.0, 0.0)
        };
        // below 0 by the last digits: a part that only is a capacitance
        let g0 = if g * g * vv < REST * ii {
            fmax(g, 0.0)
        } else {
            g
        };
        Fit {
            g: g0,
            c,
            rest: fmax(1.0 - (g * vi + c * di) / ii, 0.0),
        }
    }
}

/// What one source does to the line.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Share {
    /// Part of the whole line; all of them add up to 1. Below 0: it cancels others.
    pub share: f64,
    /// Size of the line with this source alone.
    pub alone: f64,
    /// dB by which the line changes when this source is gone.
    pub without_db: f64,
}

/// A line, taken apart.
#[derive(Clone, Debug, PartialEq)]
pub struct Split {
    pub sum: Phasor,
    /// Distance of the sum from the recorded line in dB, with its phase: 20 log10(1 + abs(sum - line) / abs(line)).
    pub error_db: f64,
    pub shares: Vec<Share>,
}

impl Split {
    /// Whether the sources explain the line; a number that is not finite does not.
    pub fn holds(&self) -> bool {
        self.error_db <= LIMIT_DB
    }
}

/// Takes the recorded `line` apart into what every source does alone.
pub fn split(alone: &[Phasor], line: Phasor) -> Split {
    let sum = (alone.iter()).fold(Phasor::default(), |s, p| s.plus(*p));
    let size = sum.size();
    let shares = (alone.iter())
        .map(|p| Share {
            share: (p.re * sum.re + p.im * sum.im) / (size * size),
            alone: p.size(),
            without_db: db(sum.minus(*p).size(), size),
        })
        .collect();
    Split {
        sum,
        error_db: db(line.size() + sum.minus(line).size(), line.size()),
        shares,
    }
}

/// Whether a source of size `alone` can move a line of size `line` by more than [`LIMIT_DB`].
pub fn matters(alone: f64, line: f64) -> bool {
    db(line + alone, line) > LIMIT_DB
}

/// The names of the sources are wrong when noise goes through a diode that conducts for a part of the
/// time. `diodes`: what such diodes do alone (nodes they hold, their currents), `behind`: what the
/// switching parts and sources with a direct way to them do alone. A diode that matters while something
/// behind it does not: the first such entry of `behind`, whose noise may count as the diode's.
pub fn passed_on(diodes: &[f64], behind: &[f64], line: f64) -> Option<usize> {
    let any = diodes.iter().any(|d| matters(*d, line));
    behind.iter().position(|b| any && !matters(*b, line))
}

/// A linear part between two nodes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Edge {
    pub ends: [usize; 2],
    /// Size of what the source does with this part open, over its size with it in place.
    pub open: f64,
}

/// The parts on the way from the nodes `from` to `to`, in order: of all chains the one whose weakest
/// part takes away the most when it is opened. `None`: no chain in which every part matters.
pub fn way(edges: &[Edge], from: &[usize], to: usize) -> Option<Vec<usize>> {
    let nodes = 1 + edges.iter().flat_map(|e| e.ends).chain([to]).max()?;
    // the weakest part so far, and how we came here
    let mut best = vec![0.0; nodes];
    let mut came: Vec<Option<(usize, usize)>> = vec![None; nodes];
    let mut done = vec![false; nodes];
    for &n in from.iter().filter(|n| **n < nodes) {
        best[n] = f64::INFINITY;
    }
    loop {
        let next =
            (0..nodes)
                .filter(|n| !done[*n] && best[*n] > 0.0)
                .fold(None, |b: Option<usize>, n| match b {
                    Some(b) if best[b] >= best[n] => Some(b),
                    _ => Some(n),
                });
        let Some(n) = next else { break };
        done[n] = true;
        for (k, e) in edges.iter().enumerate() {
            for (a, b) in [(e.ends[0], e.ends[1]), (e.ends[1], e.ends[0])] {
                let weak = fmin(best[n], 1.0 - e.open);
                if a == n && !done[b] && weak > best[b] {
                    best[b] = weak;
                    came[b] = Some((n, k));
                }
            }
        }
    }
    let mut parts = Vec::new();
    let mut n = to;
    while let Some((before, k)) = came[n] {
        parts.push(k);
        n = before;
    }
    parts.reverse();
    (!parts.is_empty()).then_some(parts)
}

/// The parts up to `steps` parts away from the nodes `from`, the closest first. No step goes through
/// the node `ground`: everything is close to it.
pub fn near(ends: &[[usize; 2]], from: &[usize], ground: usize, steps: usize) -> Vec<usize> {
    let mut at: Vec<usize> = from.iter().copied().filter(|n| *n != ground).collect();
    let mut found: Vec<usize> = Vec::new();
    for _ in 0..steps {
        let mut next: Vec<usize> = Vec::new();
        for (k, e) in ends.iter().enumerate() {
            if !found.contains(&k) && e.iter().any(|n| at.contains(n)) {
                found.push(k);
                next.extend(e.iter().filter(|n| **n != ground && !at.contains(n)));
            }
        }
        at.extend(next);
    }
    found
}

#[cfg(test)]
#[path = "noisepath_tests.rs"]
mod tests;

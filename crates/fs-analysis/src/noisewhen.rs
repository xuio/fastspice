//! What in time makes a line of an emission spectrum: a ringing, one edge, or the switching itself.
//!
//! The line of a periodic curve is a sum over its slopes, `2/T * sum of dx e^(-jwt) / jw`, so every
//! piece of time has a share, over all sources together ([`reason`]).

use crate::noisepath::{Phasor, db, matters};
use fs_libm::{cos, log, sin};
use fs_spec::{fmax, fmin};
use std::f64::consts::PI;

pub type Curve = Vec<(f64, f64)>; // time and value
/// A source voltage or current over two periods, and what a line of size 1 of it does at the receiver.
pub type Drive = (Curve, Phasor);

/// An edge has at least `EDGE` of the swing in `FAST` of the period, and `STEEP` swings per period.
const EDGE: f64 = 0.05;
const FAST: f64 = 0.05;
const STEEP: f64 = 4.0;
/// A ringing has this many half waves at least; without it the line is this much lower (dB).
const HALVES: usize = 4;
const RINGS_DB: f64 = 6.0;
/// One edge makes this part of the line.
const ALONE: f64 = 0.8;

/// An edge and what rings after it.
#[derive(Clone, Debug)]
pub struct Event {
    /// Places in the curve: the start, where the new level is reached, the turning points after it.
    from: usize,
    first: usize,
    p: Vec<usize>,
    /// The middle, and the time from 10 to 90 %.
    pub at: f64,
    pub long: f64,
    pub rises: bool,
    /// Frequency, and the time until 1/e is left (not finite or below 0: it does not get smaller).
    pub ring: Option<(f64, f64)>,
    /// All of it with a step and without what rings.
    step: Curve,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Is {
    Ringing,
    Edge,
    /// Steps in place of the edges would not raise the line.
    Switching,
}

/// What makes the line: the loudest edge, and the place of its drive.
#[derive(Clone, Debug)]
pub struct Reason {
    pub is: Is,
    pub drive: usize,
    pub event: Event,
    /// dB by which the line changes without the ringing, calculated from the curves; share of the edge.
    pub size: f64,
}

/// What `c`, a part of a curve of this period, adds to the line at `f`.
fn part(c: &[(f64, f64)], period: f64, f: f64) -> Phasor {
    let w = 2.0 * PI * f;
    let sum = c.windows(2).fold(Phasor::default(), |s, p| {
        let (x, turn) = (0.5 * w * (p[1].0 - p[0].0), 0.5 * w * (p[1].0 + p[0].0));
        let d = (p[1].1 - p[0].1) * if x > 1e-6 { sin(x) / x } else { 1.0 };
        s.plus(Phasor::new(-sin(turn) * d, -cos(turn) * d))
    });
    sum.scaled(2.0 / (period * w))
}

/// Places where `c` turns by more than 0.5 % of its swing or gets as steep as an edge, with both ends.
fn turns(c: &[(f64, f64)], swing: f64, period: f64) -> Vec<usize> {
    let (mut p, mut all, mut up, mut top) = (vec![], vec![0], 1.0, 0);
    for (i, x) in c.iter().enumerate() {
        if up * (x.1 - c[top].1) >= 0.0 {
            top = i;
        } else if (x.1 - c[top].1).abs() > 0.005 * swing {
            p.push(top);
            (up, top) = (-up, i);
        }
    }
    p.push(c.len() - 1);
    for b in p {
        let a = all[all.len() - 1];
        let far = |u: usize, v: usize| c[v].0 - c[u].0 > FAST * period;
        let speed = |k: usize| (c[k + 1].1 - c[k].1).abs() / (c[k + 1].0 - c[k].0);
        let steep = |k: &usize| speed(*k) > STEEP * swing / period;
        all.extend((a..b).find(steep).filter(|u| far(a, *u)));
        let v = (a..b).rev().find(steep).map(|v| v + 1);
        all.extend(v.filter(|v| far(*v, b)));
        all.push(b);
    }
    all.dedup();
    all
}

/// The edges of two periods, each once.
fn events(c: &[(f64, f64)], period: f64) -> Vec<Event> {
    let low = c.iter().fold(f64::INFINITY, |m, p| fmin(m, p.1));
    let swing = c.iter().fold(f64::NEG_INFINITY, |m, p| fmax(m, p.1)) - low;
    let (p, mut all, mut k) = (turns(c, swing, period), Vec::new(), 0);
    let high = |k: usize| c[p[k + 1]].1 - c[p[k]].1;
    let wide = |k: usize| c[p[k + 1]].0 - c[p[k]].0;
    while k + 1 < p.len() {
        let mut j = k + 1;
        while j + 1 < p.len() && high(j) * high(j - 1) < 0.0 && wide(j) <= FAST * period {
            // half waves of like length that do not grow; a small step starts one of twice its size
            let mean = (c[p[j]].0 - c[p[k + 1]].0) / (j - k - 1) as f64;
            let most = high(j - 1).abs() * if j > k + 1 { 1.1 } else { 2.0 };
            if high(j).abs() > most || wide(j) < 0.5 * mean || wide(j) > 2.0 * mean {
                break;
            }
            j += 1;
        }
        let e = event(c, p[k], &p[k + 1..=j]);
        let e = e.filter(|e| e.long <= FAST * period && high(k).abs() >= EDGE * swing);
        k = if e.is_some() { j } else { k + 1 };
        // with room for the ringing behind it
        all.extend(e.filter(|e| (0.1..1.1).contains(&((e.at - c[0].0) / period))));
    }
    all
}

/// `c` between its half waves, which turn at the places `p`, from the place `first`. The same places do
/// for every curve that rings at the same time, so this holds for the sum of the sources too.
fn middle(c: &[(f64, f64)], first: usize, p: &[usize]) -> Curve {
    let mean = |w: &[(f64, f64)]| (0.5 * (w[0].0 + w[1].0), 0.5 * (w[0].1 + w[1].1));
    let halves = |c: Curve| c.windows(2).map(mean).collect::<Curve>();
    // smoothed twice; straight from the last recorded point and to the next
    let two = halves(halves(p.iter().map(|i| c[*i]).collect()));
    let mut all = vec![c[first], two[0]];
    all.extend(halves(two.clone()));
    all.extend([two[two.len() - 1], c[p[p.len() - 1]]]);
    all
}

/// The edge from `from` to the first of the turning points `p`.
fn event(c: &[(f64, f64)], from: usize, p: &[usize]) -> Option<Event> {
    let (top, end) = (p[0], p[p.len() - 1]);
    let (mut first, mut level, mut tail) = (top, c[top].1, c[top..=end].to_vec());
    let (before, rises) = (c[from].1, c[top].1 > c[from].1);
    let reach = |x: f64| (from + 1..=top).find(|i| c[*i].1 == x || (c[*i].1 > x) == rises);
    if p.len() > 2 {
        level = middle(c, top, p)[1].1;
        first = reach(level)?;
        tail = middle(c, first, p);
    }
    let at = |part: f64| {
        let x = before + part * (level - before);
        let (a, b) = reach(x).map(|i| (c[i - 1], c[i]))?;
        Some(a.0 + (b.0 - a.0) * (x - a.1) / (b.1 - a.1))
    };
    let half = at(0.5)?;
    let ring = (p.len() > HALVES).then(|| {
        let (n, size) = (p.len() - 1, |k: usize| (c[p[k + 1]].1 - c[p[k]].1).abs());
        let wide = (c[end].0 - c[top].0) / n as f64;
        let less = log(size(0) / size(n - 1)) / (n - 1) as f64;
        (0.5 / wide, wide / less)
    });
    Some(Event {
        from,
        first,
        p: p.to_vec(),
        at: half,
        long: at(0.9)? - at(0.1)?,
        rises,
        ring,
        step: [&[c[from], (half, before), (half, level)], &tail[..]].concat(),
    })
}

/// What in time makes the recorded `line` at `f`; `rest`: of the sources that are not in `drives`.
/// `None`: nothing stands out, or the curves do not repeat.
pub fn reason(drives: &[Drive], rest: Phasor, line: Phasor, period: f64, f: f64) -> Option<Reason> {
    let of = |d: usize, c: &[(f64, f64)]| drives[d].1.times(part(c, period, f));
    let end = |e: &Event| e.p[e.p.len() - 1];
    let own = |d: usize, e: &Event| of(d, &drives[d].0[e.from..=end(e)]);
    let mut all: Vec<(usize, Event)> = Vec::new();
    let mut whole = rest;
    for (d, (c, _)) in drives.iter().enumerate() {
        whole = whole.plus(of(d, c).scaled(0.5));
        all.extend(events(c, period).into_iter().map(|e| (d, e)));
    }
    if matters(whole.minus(line).size(), line.size()) {
        return None;
    }
    all.sort_by(|a, b| own(b.0, &b.1).size().total_cmp(&own(a.0, &a.1).size()));
    // the loudest first: what all sources do in its time, what of it rings, what steps would change
    let mut times: Vec<(usize, [Phasor; 3])> = Vec::new();
    let sum = |c: &dyn Fn(usize) -> Phasor| {
        (0..drives.len()).fold(Phasor::default(), |s, d| s.plus(c(d)))
    };
    for (k, (d, e)) in all.iter().enumerate() {
        let steps = own(*d, e).minus(of(*d, &e.step));
        let meets = |t: &(usize, _)| all[t.0].1.from < end(e) && e.from < end(&all[t.0].1);
        if let Some(t) = times.iter_mut().find(|t| meets(t)) {
            t.1[2] = t.1[2].plus(steps);
            continue;
        }
        let there = sum(&|d| own(d, e));
        let calm = |c: &Curve| [&c[e.from..=e.first], &middle(c, e.first, &e.p)].concat();
        let rings = e
            .ring
            .map(|_| there.minus(sum(&|d| of(d, &calm(&drives[d].0)))));
        times.push((k, [there, rings.unwrap_or_default(), steps]));
    }
    let most: f64 = times.iter().map(|t| t.1[2].size()).sum();
    // the largest, when no other has half of it
    let largest = |k: usize| {
        let most = times.iter().fold(0.0, |m, t| fmax(m, t.1[k].size()));
        let mut near = times.iter().filter(|t| 2.0 * t.1[k].size() >= most);
        near.next().filter(|_| near.next().is_none())
    };
    let said = |k: usize, is, size| Reason {
        is,
        drive: all[k].0,
        event: all[k].1.clone(),
        size,
    };
    let ring = largest(1).map(|t| (t.0, db(whole.minus(t.1[1]).size(), whole.size())));
    if let Some((k, without)) = ring.filter(|r| r.1 <= -RINGS_DB) {
        return Some(said(k, Is::Ringing, without));
    }
    if !times.is_empty() && !matters(fmax(most, rest.size()), whole.size()) {
        return Some(said(0, Is::Switching, 0.0));
    }
    let t = largest(0)?;
    let share = (t.1[0].re * whole.re + t.1[0].im * whole.im) / (whole.size() * whole.size());
    (share >= ALONE).then(|| said(t.0, Is::Edge, share))
}

#[cfg(test)]
#[path = "noisewhen_tests.rs"]
mod tests;

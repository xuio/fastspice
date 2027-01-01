//! Impedance over time at a port: the reflection of a step, as a time domain reflectometer shows it.
//!
//! With the edge `W(f)` of the step the reflected wave at the time `t` after the middle of the edge is
//!
//! ```text
//! r(t) = S(0)/2 + 1/pi * integral 0..fc of W(f)/f * Im(S(f) e^(j 2 pi f t)) df,   Z(t) = Z0 (1 + r) / (1 - r)
//! ```
//!
//! `W` is the Kaiser window with the parameter 6. It ends at `fc`, so nothing above the band of the data
//! is needed or assumed, and the edge takes `RISE / fc` from 10 to 90 %. Between the points, below the
//! first one and at 0 Hz S is that of [`Block`]. The integral has three Gauss points in every interval
//! of the data, where that curve is smooth.
//!
//! `r` is counted from just before the edge arrives ([`BEFORE`]). A wrong S(0) is then a slow drift
//! instead of an offset. Before that moment nothing can come back: what the data shows there all the
//! same is the least error to expect ([`Profile::doubt`]), no bound.
//!
//! Reflections between two places come back later as well, and are not taken out.

use std::f64::consts::{PI, TAU};
use std::sync::Arc;

use fs_spec::{fmax, fmin};

use crate::block::{Block, COARSE, DcFrom, MIN_POINTS, class, coarse, dc_value, quality};
use crate::model::Dc;
use crate::{C64, Error, Mode, NPort};

/// Time from 10 to 90 % of the edge, times the frequency where the window ends.
pub const RISE: f64 = 0.986_091_925;
/// `r` is 0 this many rise times before the middle of the edge.
pub const BEFORE: f64 = 1.5;
/// Points per rise time of the result.
const FINE: f64 = 10.0;
/// The data has to start below `fc` divided by this.
const LOW: f64 = 10.0;
/// The reading has settled when `r` stays this close to its last value.
const SETTLED: f64 = 2e-3;
/// Reflection from which on the impedance is no number any more: open.
pub const OPEN: f64 = 0.98;

/// The reading at one port. Times are there and back.
#[derive(Clone, Debug, PartialEq)]
pub struct Profile {
    /// Reference of the port = impedance of the source, ohm.
    pub z0: f64,
    pub rise: f64,
    /// The shortest edge the data allows.
    pub finest: f64,
    /// Lowest frequency above 0, and the last one that is used.
    pub band: [f64; 2],
    /// The latest time that the frequency steps of the data can tell.
    pub reach: f64,
    pub dc: DcFrom,
    /// Largest `|r|` before the edge arrives.
    pub doubt: f64,
    /// Estimated error of S between the points and its frequency, if above [`COARSE`].
    pub coarse: Option<(f64, f64)>,
    /// The reading still changes at [`Profile::reach`].
    pub unfinished: bool,
    pub t: Vec<f64>,
    pub r: Vec<f64>,
}

/// A stretch in which the impedance is outside the tolerance.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    pub from: f64,
    pub to: f64,
    /// Where it is farthest from the target, and the impedance there.
    pub at: f64,
    pub ohm: f64,
}

/// Modified Bessel function I0, power series.
fn bessel_i0(x: f64) -> f64 {
    let (mut s, mut term, mut k) = (1.0, 1.0, 1.0);
    while term > 1e-17 * s {
        term *= (0.5 * x / k) * (0.5 * x / k);
        s += term;
        k += 1.0;
    }
    s
}

/// `v` for the source with the reference `target` at port `p` (0-based): the ports with the same
/// reference as `p` get it too, so that what follows a line of this impedance reads as the target.
/// For a differential port it is that of the pair.
pub fn at_target(net: &NPort, p: usize, target: f64) -> Result<NPort, Error> {
    if net.z0()[p] == target {
        return Ok(net.clone());
    }
    let lines = net.line_z0()?;
    let (line, new) = match net.modes().get(p) {
        Some(Mode::Diff(a, _)) => (*a, 0.5 * target),
        Some(Mode::Common(a, _)) => (*a, 2.0 * target),
        Some(Mode::Single(a)) => (*a, target),
        None => (p, target),
    };
    let old = lines[line];
    let z0: Vec<f64> = (lines.iter())
        .map(|z| if *z == old { new } else { *z })
        .collect();
    net.renormalize(&z0)
}

/// The integral of the module docs: weighted S and frequency of every Gauss point.
struct Step {
    f: Vec<f64>,
    s: Vec<C64>,
    half: f64,
}

impl Step {
    /// For entry `e` of S; `longest`: the largest `|t|`.
    fn new(block: &Block, e: usize, s0: f64, fc: f64, longest: f64) -> Step {
        // 0 and 24 octaves below the first point: a capacitor may act there
        let first = block.net().f().iter().copied().find(|f| *f > 0.0);
        let mut edges = vec![0.0];
        let first = first.expect("quality() wants points above 0 Hz");
        edges.extend((1..=24).rev().map(|k| first / f64::from(1u32 << k)));
        edges.extend(block.net().f().iter().filter(|f| **f > 0.0 && **f < fc));
        edges.push(fc);
        let x = 0.6f64.sqrt();
        let scale = 1.0 / (PI * bessel_i0(6.0));
        let (mut fs, mut ss) = (Vec::new(), Vec::new());
        let mut s = vec![C64::new(0.0, 0.0); block.net().n() * block.net().n()];
        for w in edges.windows(2) {
            // at most a quarter of a turn per piece
            let n = fmax((4.0 * longest * (w[1] - w[0])).ceil(), 1.0);
            let h = 0.5 * (w[1] - w[0]) / n;
            for i in 0..n as usize {
                let mid = w[0] + h * (2.0 * i as f64 + 1.0);
                for (x, g) in [(-x, 5.0 / 9.0), (0.0, 8.0 / 9.0), (x, 5.0 / 9.0)] {
                    let f = mid + h * x;
                    let q = f / fc;
                    block.s(f, &mut s);
                    let k = scale * h * g * bessel_i0(6.0 * fmax(1.0 - q * q, 0.0).sqrt()) / f;
                    fs.push(f);
                    ss.push(C64::new(k * s[e].re, k * s[e].im));
                }
            }
        }
        Step {
            f: fs,
            s: ss,
            half: 0.5 * s0,
        }
    }

    /// `r` at `n` times from `t0` on, `dt` apart.
    fn at(&self, t0: f64, dt: f64, n: usize) -> Vec<f64> {
        let mut out = vec![self.half; n];
        for (f, s) in self.f.iter().zip(&self.s) {
            let (b, a) = fs_libm::sincos(TAU * f * t0);
            let (d, c) = fs_libm::sincos(TAU * f * dt);
            let mut z = C64::new(s.re * a - s.im * b, s.re * b + s.im * a);
            for o in &mut out {
                *o += z.im;
                z = C64::new(z.re * c - z.im * d, z.re * d + z.im * c);
            }
        }
        out
    }
}

/// The reading at port `p` (0-based), the other ports terminated in their references. `rise`: edge from
/// 10 to 90 %, `None`: the shortest of the data. `end`: last time, there and back, `None`: until the
/// reading has settled.
pub fn profile(
    net: &NPort,
    p: usize,
    rise: Option<f64>,
    end: Option<f64>,
) -> Result<Profile, Error> {
    let (n, no) = (net.n(), |m: String| Err(Error::new(m)));
    // all ports: S at one matched port alone hardly shows a capacitor that lies in series. The modes of
    // mixed-mode data are ports like others here
    let all = NPort::new(net.f().to_vec(), net.z0().to_vec(), net.s().to_vec())?;
    let q = quality(&all)?;
    let e = p * n + p;
    let own = net.s().iter().skip(e).step_by(n * n).copied().collect();
    let (coarse, coarse_f) = coarse(&NPort::new(net.f().to_vec(), vec![net.z0()[p]], own)?);
    let f: Vec<f64> = net.f().iter().copied().filter(|f| *f > 0.0).collect();
    let last = f[f.len() - 1];
    let finest = RISE / last;
    let rise = rise.unwrap_or(finest);
    // the number of the message has four digits
    if rise < finest * (1.0 - 1e-3) {
        return no(format!(
            "rise={rise:.3e}: the data ends at {last:.3e} Hz, the shortest edge it allows is {finest:.3e} s"
        ));
    }
    let fc = fmin(RISE / rise, last);
    let used = f.partition_point(|f| *f < fc);
    if f[0] * LOW > fc || used < MIN_POINTS {
        return no(format!(
            "the data starts at {:.3e} Hz with {used} points up to {fc:.3e} Hz: an impedance over time needs \
             the low frequencies, from {:.3e} Hz or below",
            f[0],
            fc / LOW
        ));
    }
    let between = (f.windows(2).take(used)).fold(0.0, |m, w| fmax(m, w[1] - w[0]));
    // the gap below the first point is a step like the others
    let step = fmax(between, f[0]);
    let reach = 0.25 / step;
    let start = -BEFORE * rise;
    if let Some(end) = end.filter(|e| !(*e > 0.0 && *e <= reach * (1.0 + 1e-3))) {
        return no(format!(
            "end={end:.3e}: the frequency steps of the data, up to {step:.3e} Hz, tell the times up to \
             {reach:.3e} s (there and back)"
        ));
    }
    let latest = end.unwrap_or(reach);
    if latest < 2.0 * rise {
        return no(format!(
            "the time up to {latest:.3e} s is no longer than two edges of {rise:.3e} s: the frequency \
             steps are too large for this edge, or end= is too early"
        ));
    }
    let dc = dc_value(&all, &Dc::Data, &q, class(&all, &q).active)?;
    let from = dc.from;
    let s0 = dc.s0[e];
    let block = Block::new(Arc::new(all), &dc)?;
    let all = end.unwrap_or(0.25 / between);
    let sum = Step::new(&block, e, s0, fc, all + BEFORE * rise);
    // no part of the reading is shorter than an edge: a coarse look finds where it ends. Without `end` it
    // goes on after `reach`: with a late first point the others still show that something comes later
    let dt = 0.5 * rise;
    let count = |t: f64, dt: f64| (t / dt).ceil() as usize + 1;
    let look = sum.at(start, dt, count(all - start, dt));
    let zero = look[0];
    let settled = look[look.len() - 1];
    let off = |limit: f64| {
        let k = look.iter().rposition(|r| !((r - settled).abs() <= limit));
        k.map_or(0.0, |k| start + dt * (k + 1) as f64)
    };
    let unfinished = end.is_none() && off(5.0 * SETTLED) > 0.95 * latest;
    let shown = match end {
        Some(e) => e,
        None => fmin(1.05 * off(SETTLED) + 3.0 * rise, latest),
    };
    let doubt = (sum.at(start - shown, dt, count(shown, dt)).iter())
        .fold(0.0, |m, r| fmax(m, (r - zero).abs()));
    let n = count(shown - start, rise / FINE);
    let dt = (shown - start) / (n - 1) as f64;
    Ok(Profile {
        z0: net.z0()[p],
        rise,
        finest,
        band: [f[0], fc],
        reach,
        dc: from,
        doubt,
        coarse: Some((coarse, coarse_f)).filter(|c| c.0 > COARSE),
        unfinished,
        t: (0..n).map(|k| start + dt * k as f64).collect(),
        r: sum.at(start, dt, n).iter().map(|r| r - zero).collect(),
    })
}

impl Profile {
    /// The impedance at point `k`; infinite where all comes back ([`OPEN`]), 0 where it comes back with the
    /// opposite sign.
    pub fn ohm(&self, k: usize) -> f64 {
        let r = self.r[k];
        if r >= OPEN {
            return f64::INFINITY;
        }
        self.z0 * fmax(1.0 + r, 0.0) / (1.0 - r)
    }

    /// Where the impedance is more than `tol` ohm away from `target`, from the port on. Stretches on the same
    /// side of the target less than one edge apart are one place.
    pub fn places(&self, target: f64, tol: f64) -> Vec<Place> {
        let mut out: Vec<Place> = Vec::new();
        for (k, &t) in self.t.iter().enumerate() {
            let ohm = self.ohm(k);
            let off = (ohm - target).abs();
            if t < 0.0 || !(off > tol) {
                continue;
            }
            match out.last_mut() {
                // above and below the target are two places
                Some(l) if t - l.to < self.rise && (l.ohm > target) == (ohm > target) => {
                    l.to = t;
                    if off > (l.ohm - target).abs() {
                        (l.at, l.ohm) = (t, ohm);
                    }
                }
                _ => out.push(Place {
                    from: t,
                    to: t,
                    at: t,
                    ohm,
                }),
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reflection of two steps, `a` at 0 and `b` after `t`: S = a + b e^(-j w t).
    fn two(a: f64, b: f64, t: f64, f: &[f64]) -> NPort {
        let s = (f.iter())
            .map(|f| {
                let (y, x) = fs_libm::sincos(TAU * f * t);
                C64::new(a + b * x, -b * y)
            })
            .collect();
        NPort::new(f.to_vec(), vec![50.0], s).unwrap()
    }

    fn grid(n: u32, step: f64) -> Vec<f64> {
        (1..=n).map(|k| step * f64::from(k)).collect()
    }

    fn near(p: &Profile, t: f64) -> f64 {
        let k = p.t.partition_point(|v| *v < t);
        let x = (t - p.t[k - 1]) / (p.t[k] - p.t[k - 1]);
        p.r[k - 1] + x * (p.r[k] - p.r[k - 1])
    }

    /// The levels are the sums of the reflections, and the edge has the rise time that is stated.
    #[test]
    fn two_reflections_and_the_edge() {
        for rise in [None, Some(120e-12)] {
            let p = profile(&two(0.1, -0.05, 1e-9, &grid(1000, 2e7)), 0, rise, None).unwrap();
            assert!((p.finest - RISE / 2e10).abs() < 1e-20);
            for (t, r) in [(0.0, 0.05), (0.5e-9, 0.1), (1e-9, 0.075), (1.2e-9, 0.05)] {
                assert!((near(&p, t) - r).abs() < 2e-4, "{t} {}", near(&p, t));
            }
            for (x, r) in [(-0.5, 0.01), (0.5, 0.09)] {
                let v = near(&p, x * p.rise);
                assert!((v - r).abs() < 3e-4, "{x} {v}");
            }
            assert!(p.doubt < 1e-3 && p.coarse.is_none() && !p.unfinished);
            let z = 50.0 * 1.1 / 0.9;
            let q = p.places(50.0, 8.0);
            assert!(q.len() == 1 && (q[0].ohm - z).abs() < 0.05, "{q:?}");
        }
    }

    /// 100 nF in series between two ports: open at 0 Hz, nothing of it in the first nanoseconds, with a
    /// row at 0 Hz or without one.
    #[test]
    fn a_large_series_capacitor_is_no_drift() {
        for zero in [true, false] {
            let mut f = grid(1000, 1e7);
            if zero {
                f.insert(0, 0.0);
            }
            let s = (f.iter())
                .flat_map(|f| {
                    // z = 1/(j w C): S11 = z / (z + 100), S21 = 1 - S11
                    let q = 100.0 * TAU * f * 1e-7;
                    let d = 1.0 + q * q;
                    let (a, b) = (C64::new(1.0 / d, -q / d), C64::new(q * q / d, q / d));
                    [a, b, b, a]
                })
                .collect();
            let net = NPort::new(f, vec![50.0; 2], s).unwrap();
            let p = profile(&net, 0, None, Some(5e-9)).unwrap();
            // exact: 1 - exp(-t / 10 us)
            let last = p.r[p.r.len() - 1];
            assert!((last - 5e-4).abs() < 5e-4, "{zero} {last}");
        }
    }

    #[test]
    fn refuses_what_the_data_does_not_hold() {
        let net = two(0.1, 0.0, 1e-9, &grid(100, 1e8));
        let says = |net: &NPort, rise, end| profile(net, 0, rise, end).unwrap_err().msg;
        assert!(says(&net, Some(50e-12), None).contains("shortest edge"));
        assert!(says(&net, None, Some(1e-8)).contains("frequency steps"));
        // from 1 GHz on: nothing above 0.25 ns
        let late: Vec<f64> = (10..=200).map(|k| 1e8 * f64::from(k)).collect();
        assert!(says(&two(0.1, 0.0, 1e-9, &late), None, Some(1e-9)).contains("frequency steps"));
        assert!(
            profile(&two(0.1, 0.1, 0.24e-9, &late), 0, None, None)
                .unwrap()
                .unfinished
        );
        let high: Vec<f64> = (80..=120).map(|k| 1e8 * f64::from(k)).collect();
        assert!(says(&two(0.1, 0.0, 1e-9, &high), None, None).contains("low frequencies"));
    }
}

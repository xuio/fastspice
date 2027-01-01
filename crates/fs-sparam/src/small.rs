//! Small impedances and admittances at the low end of the data: the C of a series capacitor, the R
//! and L of a shunt or of a power rail, the C of an open pin.
//!
//! S hardly shows them: 0.16 ohm in series between 50 ohm ports is `|S11| = 1.6e-3`, far inside every
//! limit of a fit error, and a model that has twice that value looks good. Such a quantity belongs to
//! a direction `v` of the ports (real, `|v| = 1`) in which `S v` is nearly `-v` (small Z) or `v`
//! (small Y); `z = (1 + s) / (1 - s)` with `s = v^T S v` is the impedance in it, `1 / z` the
//! admittance, both with the reference 1. The directions are the eigenvectors of `Re S` at the first
//! point. Those with a small quantity of the same kind and of similar size are mixed so that each one
//! has as few ports as possible: then they are parts, not sums of parts.

use crate::C64;
use crate::dense::{ZERO, abs, add, div, mul, scale, sub, svd};
use crate::linalg::{Mat, axpy, dot, inverse_upper, qr};

/// `1 + s` or `1 - s` below this is small (real part).
const SMALL: f64 = 0.2;
/// [`Direction::size`] up to which a sample counts for a direction.
pub const NEAR: f64 = 0.3;

/// A quantity below this is nothing: 0.3 mohm or 17 Mohm at 50 ohm between two ports.
const NOTHING: f64 = 3e-6;

/// A direction with a small quantity.
#[derive(Clone, Debug, PartialEq)]
pub struct Direction {
    pub v: Vec<f64>,
    /// The impedance is small, else the admittance.
    pub impedance: bool,
}

impl Direction {
    /// `v^T S v` for `S` row by row.
    pub fn of(&self, s: &[C64]) -> C64 {
        let p = self.v.len();
        let (mut re, mut im) = (0.0, 0.0);
        for (row, a) in s.chunks(p).zip(&self.v) {
            for (x, b) in row.iter().zip(&self.v) {
                re += a * b * x.re;
                im += a * b * x.im;
            }
        }
        C64::new(re, im)
    }

    /// Largest entry of what `S v` and `S^T v` have besides `v`.
    fn leaves(&self, s: &[C64]) -> f64 {
        let (p, own) = (self.v.len(), self.of(s));
        let mut most = 0.0;
        for i in 0..p {
            let (mut a, mut b) = (ZERO, ZERO);
            for (j, v) in self.v.iter().enumerate() {
                a = add(a, scale(s[i * p + j], *v));
                b = add(b, scale(s[j * p + i], *v));
            }
            for x in [a, b] {
                let x = abs(sub(x, scale(own, self.v[i])));
                if !(x <= most) {
                    most = x;
                }
            }
        }
        most
    }

    /// The small quantity for `s` = [`Direction::of`], reference 1.
    pub fn quantity(&self, s: C64) -> C64 {
        let one = C64::new(1.0, 0.0);
        let (a, b) = (add(one, s), sub(one, s));
        if self.impedance { div(a, b) } else { div(b, a) }
    }

    /// `|1 + s|` or `|1 - s|`: about twice the quantity.
    pub fn size(&self, s: C64) -> f64 {
        let one = C64::new(1.0, 0.0);
        abs(if self.impedance {
            add(one, s)
        } else {
            sub(one, s)
        })
    }

    /// `d quantity / d s`.
    pub fn slope(&self, s: C64) -> C64 {
        let one = C64::new(1.0, 0.0);
        let b = if self.impedance {
            sub(one, s)
        } else {
            add(one, s)
        };
        let k = if self.impedance { 2.0 } else { -2.0 };
        div(C64::new(k, 0.0), mul(b, b))
    }

    /// The ports that take part, from 0.
    pub fn ports(&self) -> Vec<usize> {
        let mut top = 0.0;
        for v in &self.v {
            if v.abs() > top {
                top = v.abs();
            }
        }
        (0..self.v.len())
            .filter(|i| self.v[*i].abs() > 0.3 * top)
            .collect()
    }

    /// Does the current go in at some of its ports and out at the others?
    pub fn between(&self) -> bool {
        let sum: f64 = self.v.iter().sum();
        sum.abs() < 0.5
    }

    /// The impedance (ohm) of the part for the reference impedances `z0`: factor for an impedance
    /// with the reference 1.
    pub fn ohms(&self, z0: &[f64]) -> f64 {
        let (mut r, mut sum, mut all) = (0.0, 0.0, 0.0);
        for (v, z) in self.v.iter().zip(z0) {
            r += v * v * z;
            sum += v;
            all += v.abs();
        }
        if self.between() {
            r * all * all
        } else {
            r / (sum * sum)
        }
    }
}

/// Turns `own` (at right angles) so that each direction has a quantity of its own, and puts those of
/// similar size (up to a factor 4 from one to the next) together. The capacitance of a rail is some
/// hundred times the impedance from one of its pins to the next: mixed, only the first one shows.
fn by_size(p: usize, s: &[C64], own: &[Vec<f64>], impedance: bool) -> Vec<Vec<Vec<f64>>> {
    let r = own.len();
    if r < 2 {
        return if r == 0 {
            Vec::new()
        } else {
            vec![own.to_vec()]
        };
    }
    let one = if impedance { 1.0 } else { -1.0 };
    let by_port: Vec<f64> = (0..p).flat_map(|j| own.iter().map(move |b| b[j])).collect();
    // the square of the size: A^2 + B^2 of A + j B = V^T (S + S^T) V / 2 +- 1
    let mut q = vec![C64::new(0.0, 0.0); r * r];
    for part in 0..2 {
        let mut m = vec![0.0; r * r];
        for (a, m) in own.iter().zip(m.chunks_mut(r)) {
            for i in 0..p {
                for j in 0..p {
                    let (x, y) = (s[i * p + j], s[j * p + i]);
                    let x = if part == 0 { x.re + y.re } else { x.im + y.im };
                    let x = if part == 0 && i == j {
                        x + 2.0 * one
                    } else {
                        x
                    };
                    // for all b at once, on vectors
                    for (m, b) in m.iter_mut().zip(&by_port[j * r..]) {
                        *m += 0.5 * a[i] * b * x;
                    }
                }
            }
        }
        for i in 0..r {
            for j in 0..r {
                for k in 0..r {
                    q[i * r + j].re += m[i * r + k] * m[k * r + j];
                }
            }
        }
    }
    let Some(d) = svd(r, &q) else {
        return vec![own.to_vec()];
    };
    let mut order: Vec<usize> = (0..r).collect();
    order.sort_by(|a, b| d.s[*b].total_cmp(&d.s[*a]).then(a.cmp(b)));
    let mut out: Vec<Vec<Vec<f64>>> = Vec::new();
    let mut last = 0.0;
    for k in order {
        let mut v = vec![0.0; p];
        for (i, own) in own.iter().enumerate() {
            axpy(d.v[k * r + i].re, own, &mut v);
        }
        match out.last_mut() {
            Some(group) if last <= 16.0 * d.s[k] => group.push(v),
            _ => out.push(vec![v]),
        }
        last = d.s[k];
    }
    out
}

/// Turns `own` so that sum (i + 1) v_i^2 is stationary: ports that have nothing to do with each
/// other come apart. The largest entry of a direction is positive.
fn fewest_ports(p: usize, own: &[Vec<f64>]) -> Vec<Vec<f64>> {
    let r = own.len();
    let mut g = vec![C64::new(0.0, 0.0); r * r];
    for i in 0..r {
        for j in 0..r {
            let x = own[i].iter().zip(&own[j]).enumerate();
            g[i * r + j].re = x.map(|(k, (a, b))| (k + 1) as f64 * a * b).sum();
        }
    }
    let Some(t) = svd(r, &g) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for q in 0..r {
        let mut v = vec![0.0; p];
        for (i, own) in own.iter().enumerate() {
            axpy(t.v[q * r + i].re, own, &mut v);
        }
        let size = dot(&v, &v).sqrt();
        if !(size > 0.5) {
            continue;
        }
        let mut most = 0;
        for i in 0..p {
            if v[i].abs() > 1.001 * v[most].abs() {
                most = i;
            }
        }
        let k = if v[most] < 0.0 { -1.0 } else { 1.0 } / size;
        for x in &mut v {
            *x *= k;
        }
        out.push(v);
    }
    out
}

/// The directions with small quantities of `S` (`p x p`, row by row) at the first point.
pub fn directions(p: usize, s: &[C64]) -> Vec<Direction> {
    // the eigenvectors of Re S (symmetric part); all eigenvalues are above -1, 2 more makes them the
    // singular values
    let mut m = vec![C64::new(0.0, 0.0); p * p];
    for i in 0..p {
        for j in 0..p {
            m[i * p + j].re = 0.5 * (s[i * p + j].re + s[j * p + i].re);
        }
        m[i * p + i].re += 2.0;
    }
    let Some(d) = svd(p, &m) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for impedance in [true, false] {
        let near = |x: f64| {
            if impedance {
                x - 1.0 < SMALL
            } else {
                3.0 - x < SMALL
            }
        };
        let own: Vec<Vec<f64>> = (0..p)
            .filter(|q| near(d.s[*q]))
            .map(|q| d.v[q * p..(q + 1) * p].iter().map(|x| x.re).collect())
            .collect();
        for group in by_size(p, s, &own, impedance) {
            for v in fewest_ports(p, &group) {
                out.push(Direction { v, impedance });
            }
        }
    }
    out
}

/// The directions that have a small quantity anywhere in the band, `s` = all samples. First those of the
/// smallest impedance and the smallest admittance of all, at the sample where they are smallest: with
/// more than two ports they can turn with the frequency. A direction that is nearly an earlier one is
/// left out; at most `3 p`, those that come first.
pub fn over_the_band(p: usize, s: &[C64]) -> Vec<Direction> {
    let pp = p * p;
    let kk = s.len() / pp;
    let looks = 20000 / (pp * p);
    let step = kk.div_ceil(if looks > 24 { looks } else { 24 });
    let step = if step > 1 { step } else { 1 };
    let at = |k: usize| directions(p, &s[k * pp..(k + 1) * pp]);
    let seen: Vec<(usize, Vec<Direction>)> = (0..kk).step_by(step).map(|k| (k, at(k))).collect();
    let mut out: Vec<Direction> = Vec::new();
    for impedance in [true, false] {
        // sample, size and direction
        let mut least: Option<(usize, f64, Direction)> = None;
        let mut look = |k: usize, all: &[Direction]| {
            for d in all.iter().filter(|d| d.impedance == impedance) {
                let size = abs(d.quantity(d.of(&s[k * pp..(k + 1) * pp])));
                if least.as_ref().is_none_or(|l| size < l.1) {
                    least = Some((k, size, d.clone()));
                }
            }
            least.as_ref().map(|l| l.0)
        };
        let mut middle = None;
        for (k, all) in &seen {
            middle = look(*k, all);
        }
        let mut h = step / 2;
        while let Some(m) = middle.filter(|_| h > 0) {
            for k in [m.saturating_sub(h), m + h] {
                if k < kk {
                    middle = look(k, &at(k));
                }
            }
            h /= 2;
        }
        out.extend(least.map(|l| l.2));
    }
    for d in seen.into_iter().flat_map(|(_, all)| all) {
        let old = |o: &Direction| o.impedance == d.impedance && dot(&o.v, &d.v).abs() > 0.98;
        if out.len() < 3 * p && !out.iter().any(old) {
            out.push(d);
        }
    }
    out
}

/// `q(w) = r + j (l u - e / u)`, `u = w / w1`: for an impedance resistance, inductance and
/// elastance, for an admittance conductance, capacitance and inverse inductance.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Law {
    pub c: [f64; 3],
    /// Deviation of each coefficient for a deviation 1 of the real and the imaginary parts.
    pub spread: [f64; 3],
    /// Root mean square of what is left.
    pub rest: f64,
}

/// The law through `q` at `w`, by least squares. `None` with fewer than 3 points.
pub fn law(w: &[f64], q: &[C64]) -> Option<Law> {
    let n = w.len();
    if n < 3 {
        return None;
    }
    let (mut m, mut y) = (Mat::zeros(n, 2), Mat::zeros(n, 1));
    let mut r = 0.0;
    for k in 0..n {
        let u = w[k] / w[0];
        m.col_mut(0)[k] = u;
        m.col_mut(1)[k] = -1.0 / u;
        y.col_mut(0)[k] = q[k].im;
        r += q[k].re / n as f64;
    }
    qr(&mut m, Some(&mut y));
    let i = inverse_upper(&m)?;
    let (a, b) = (y.at(0, 0), y.at(1, 0));
    let c = [r, i.at(0, 0) * a + i.at(0, 1) * b, i.at(1, 1) * b];
    let mut rest = 0.0;
    for k in 0..n {
        let u = w[k] / w[0];
        let d = abs(sub(q[k], C64::new(c[0], c[1] * u - c[2] / u)));
        rest += d * d;
    }
    let l = fs_libm::hypot(i.at(0, 0), i.at(0, 1));
    Some(Law {
        c,
        spread: [1.0 / (n as f64).sqrt(), l, i.at(1, 1).abs()],
        rest: (rest / n as f64).sqrt(),
    })
}

/// One value of a part: from the data, and what the model makes of it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Value {
    /// 0 = r, 1 = l, 2 = e of [`Law`]; at the smallest value in the band 3 = the size of the quantity
    /// and 4 = the frequency (both of a resonance), 5 = the size at an end of the band.
    pub term: usize,
    pub data: f64,
    pub model: f64,
    /// Three deviations of the value of the data, relative.
    pub unsure: f64,
    /// Three deviations of one sample, relative to the value.
    pub scatter: f64,
    /// The angular frequency of the smallest value (`term` = 0: the loss there); 0 = the low end.
    pub at: f64,
}

impl Value {
    /// How far off the model is, relative.
    pub fn off(&self) -> f64 {
        (self.model / self.data - 1.0).abs()
    }
}

/// What the model makes of the smallest value of the quantity in the band: the size of the mean of the
/// five samples around it (a single one would be the lowest of the noise). A model that has this value
/// within 2 % in frequency is right: in a lossless dip the value at one frequency says nothing.
/// If the quantity is larger on both sides (1.5 times), a resonance: also the loss, the real part of the
/// same mean (the series resistance of a capacitor), and the frequency where the model has its own
/// smallest value within a factor 1.5, if the data is above 1.2 times its smallest value there.
/// Arguments as [`values`].
pub fn resonance(
    d: &Direction,
    w: &[f64],
    s: &[C64],
    model: &dyn Fn(f64) -> Vec<C64>,
    noise: f64,
) -> Vec<Value> {
    let pp = d.v.len() * d.v.len();
    let of = |s: &[C64]| d.quantity(d.of(s));
    let size: Vec<f64> = s.chunks(pp).map(|s| abs(of(s))).collect();
    let smallest = |x: &mut dyn Iterator<Item = (usize, f64)>| {
        x.fold((0, f64::INFINITY), |l, x| if x.1 < l.1 { x } else { l })
    };
    let (least, bottom) = smallest(&mut size.iter().copied().enumerate());
    if !(bottom <= 0.5 * NEAR) {
        return Vec::new();
    }
    let around = least.saturating_sub(2)..(least + 3).min(w.len());
    let mean = |q: &dyn Fn(usize) -> C64| {
        let sum = around.clone().map(q).fold(C64::new(0.0, 0.0), add);
        let n = around.len() as f64;
        C64::new(sum.re / n, sum.im / n)
    };
    let own = |by: f64| mean(&|k| of(&model(w[k] * by)));
    let (data, there) = (mean(&|k| of(&s[k * pp..(k + 1) * pp])), own(1.0));
    let single = 1.5 * noise;
    let unsure = single / (around.len() as f64).sqrt();
    let value = |term: usize, data: f64, model: f64, unsure: f64| Value {
        term,
        data,
        model,
        unsure: unsure / data,
        scatter: single / data,
        at: w[least],
    };
    let mut out = Vec::new();
    let rises = |x: &[f64]| x.iter().any(|x| *x > 1.5 * bottom);
    let dip = around.len() == 5 && rises(&size[..least]) && rises(&size[least..]);
    if dip && data.re > 3.0 * unsure && data.re > NOTHING {
        out.push(value(0, data.re, there.re, unsure));
    }
    // the loss may be lost in the calibration of the instrument (or negative), the size is not; where the
    // data hides an impedance, a model that is above the scatter still is wrong (a leak of some kiloohms is not
    // worth that)
    let all = abs(data);
    let seen = all > 3.0 * unsure && all > NOTHING;
    let all = if all > NOTHING { all } else { NOTHING };
    // the sizes the model takes within 2 % in frequency; where its reactance changes sign, down to its loss
    let beside = [own(0.98), own(0.99), there, own(1.01), own(1.02)];
    let (mut low, mut high) = (f64::INFINITY, 0.0);
    for (k, q) in beside.iter().enumerate() {
        let crosses = k > 0 && beside[k - 1].im * q.im < 0.0;
        let (a, b) = (if crosses { q.re.abs() } else { abs(*q) }, abs(*q));
        if a < low {
            low = a;
        }
        if b > high {
            high = b;
        }
    }
    let there = if all < low {
        low
    } else if all > high {
        high
    } else {
        all
    };
    if seen || d.impedance && there > all + 2.0 * single {
        out.push(value(if dip { 3 } else { 5 }, all, there, unsure));
        if dip && seen {
            let from = w.partition_point(|x| *x < w[least] / 1.5);
            let to = w.partition_point(|x| *x <= w[least] * 1.5);
            let (k, _) = smallest(&mut (from..to).map(|k| (k, abs(of(&model(w[k]))))));
            let beside = k.abs_diff(least) > 1;
            if beside && size[k] > 1.2 * bottom + 2.0 * single {
                out.push(value(4, w[least], w[k], 0.0));
            }
        }
    }
    out
}

/// The law over the longest part of the first decade that follows it, and its number of points.
/// `noise`: deviation of a real or an imaginary part of the quantity.
fn low_end(d: &Direction, w: &[f64], s: &[C64], noise: f64) -> Option<(usize, Law)> {
    let pp = d.v.len() * d.v.len();
    let end = w.partition_point(|x| *x <= 10.0 * w[0]);
    let q: Vec<C64> = (s.chunks(pp).take(end))
        .map(|s| d.quantity(d.of(s)))
        .collect();
    for ratio in [10.0, 5.0, 3.0, 2.0] {
        let n = w.partition_point(|x| *x <= ratio * w[0]);
        let n = if n < 4 && end >= 4 { 4 } else { n };
        if n < 4 {
            continue;
        }
        let Some(l) = law(&w[..n], &q[..n]) else {
            continue;
        };
        let size = (q[..n].iter().map(|q| q.re * q.re + q.im * q.im)).sum::<f64>() / n as f64;
        if l.rest <= 0.03 * size.sqrt() + 3.0 * noise {
            return Some((n, l));
        }
    }
    None
}

/// [`Turning::sure`] from which on the data shows it. Below that it may be an error of the measurement: many
/// network analysers have one at their lowest frequencies that rises like `1/f` as well. In 25,575 measured
/// files with a row at 0 Hz no such error reached 370, and what the row confirms goes up to 26,000.
pub const CERTAIN: f64 = 500.0;

/// A direction whose small quantity does not stay small at 0 Hz ([`turning`]).
#[derive(Clone, Debug, PartialEq)]
pub struct Turning {
    pub d: Direction,
    /// The term that grows towards 0 Hz, at the first point ([`Law`]).
    pub e: f64,
    /// The term that grows towards 0 Hz over the size of the quantity, at the first point.
    pub part: f64,
    /// That term over its deviation: from the noise, or from what the law leaves if that is more.
    pub sure: f64,
}

/// Small impedances with a capacitor in series, and small admittances with an inductor in parallel: at the
/// first point they look like a short or an open circuit, and at 0 Hz they are the opposite. The data shows
/// it by the term `e` of [`law`], although S itself hardly moves: 10 uF with 5 mohm to ground at 10 MHz
/// between 50 ohm ports changes S by 6e-5, but its impedance by a third.
///
/// `w`, `s`: points above 0 Hz; `noise`: deviation of a real or an imaginary part of `S`. The law has to
/// hold to 3 % over the longest part of the first decade, with at least 3 points, and `e` to be more than
/// nine deviations; only from [`CERTAIN`] on it proves something. Skin effect and dielectric loss do not look like this: with `sqrt(w)` or a falling
/// permittivity `e` is negative. A direction counts only if S keeps it, in both ways: what an amplifier
/// sends from one port to the other belongs to no such part.
pub fn turning(p: usize, w: &[f64], s: &[C64], noise: f64) -> Vec<Turning> {
    let (pp, noise) = (p * p, 0.5 * noise);
    if w.len() < 3 {
        return Vec::new();
    }
    let mut out = Vec::new();
    for d in directions(p, &s[..pp]) {
        if !(d.leaves(&s[..pp]) <= SMALL) {
            continue;
        }
        let end = w.partition_point(|x| *x <= 10.0 * w[0]);
        let end = if end < 3 { 3 } else { end };
        let q: Vec<C64> = (s.chunks(pp).take(end))
            .map(|s| d.quantity(d.of(s)))
            .collect();
        let mut last = 0;
        for ratio in [10.0, 5.0, 3.0, 2.0] {
            let n = w[..end].partition_point(|x| *x <= ratio * w[0]);
            let n = if n < 4 { end.min(4) } else { n };
            if n == last {
                continue;
            }
            last = n;
            let Some(l) = law(&w[..n], &q[..n]) else {
                continue;
            };
            let size = (q[..n].iter().map(|q| q.re * q.re + q.im * q.im)).sum::<f64>() / n as f64;
            if !(l.rest <= 0.03 * size.sqrt() + 3.0 * noise) {
                continue;
            }
            let unsure = if l.rest > noise { l.rest } else { noise } * l.spread[2];
            let e = l.c[2];
            if e > NOTHING && e > 9.0 * unsure {
                out.push(Turning {
                    e,
                    part: e / abs(q[0]),
                    sure: if unsure > 0.0 {
                        e / unsure
                    } else {
                        f64::INFINITY
                    },
                    d: d.clone(),
                });
            }
            break;
        }
    }
    out
}

/// `v^T S(0) v` with the constant of the low end in it: the mean of all its samples and of the row at
/// 0 Hz, `s0`. `None` if the data has no noise, if the constant is not seen, or if the row is further
/// off than three deviations: then it is no noise, and the row stays. Only for impedances: the loss
/// of a capacitor says nothing about its leakage at 0 Hz. With the number of samples in the mean.
pub fn at_zero(d: &Direction, w: &[f64], s: &[C64], s0: f64, noise: f64) -> Option<(f64, usize)> {
    if !d.impedance {
        return None;
    }
    let noise = 0.5 * noise;
    let (n, l) = low_end(d, w, s, noise)?;
    let row = (1.0 + s0) / (1.0 - s0);
    let deviation = noise * l.spread[0];
    let near = (row - l.c[0]).abs() <= 3.0 * noise * (1.0 + 1.0 / n as f64).sqrt();
    if !(noise > 1e-9 && l.c[0] > 3.0 * deviation && l.c[0] > NOTHING && near) {
        return None;
    }
    let mean = (l.c[0] * n as f64 + row) / (n + 1) as f64;
    Some(((mean - 1.0) / (mean + 1.0), n + 1))
}

/// The values of a direction that count at the low end. `w`, `s`: points above 0 Hz and `S` there;
/// `model`: the model; `s0` = `v^T S(0) v`; `noise`: deviation of a real or an imaginary part of `S`.
///
/// The law is asked over the longest part of the first decade that follows it. A term counts if it
/// is at least 0.3 of the quantity at the first point (`l`: at the last one) and the data shows it.
/// Where the quantity has no limit at 0 Hz (a capacitor in series) the model is also asked a decade
/// below the data, and the value that is further off counts.
pub fn values(
    d: &Direction,
    w: &[f64],
    s: &[C64],
    model: &dyn Fn(f64) -> Vec<C64>,
    s0: f64,
    noise: f64,
) -> Vec<Value> {
    // S changes by twice as much as the quantity
    let noise = 0.5 * noise;
    let Some((n, data)) = low_end(d, w, s, noise) else {
        return Vec::new();
    };
    let own: Vec<C64> = w[..n]
        .iter()
        .map(|w| d.quantity(d.of(&model(*w))))
        .collect();
    let Some(fit) = law(&w[..n], &own) else {
        return Vec::new();
    };
    let last = w[n - 1] / w[0];
    let of = |c: &[f64; 3], u: f64| fs_libm::hypot(c[0], c[1] * u - c[2] / u);
    let mut out = Vec::new();
    for term in 0..3 {
        let (c, unsure) = (data.c[term], 3.0 * noise * data.spread[term]);
        // a quantity without a limit at 0 Hz: only then is there a capacitor in series
        let limit = if d.impedance { s0 } else { -s0 };
        let counts = match term {
            0 => c >= 0.3 * of(&data.c, 1.0),
            1 => c * last >= 0.3 * of(&data.c, last),
            _ => c >= 0.3 * of(&data.c, 1.0) && limit > 0.9,
        };
        // nine deviations: many values are looked at, and S(0) has noise too
        if !(counts && c > 3.0 * unsure && c > NOTHING) {
            continue;
        }
        let mut v = Value {
            term,
            data: c,
            model: fit.c[term],
            unsure: unsure / c,
            scatter: 3.0 * noise / c,
            at: 0.0,
        };
        if term == 2 && limit > 0.999 {
            let q = d.quantity(d.of(&model(0.1 * w[0])));
            let far = Value {
                model: 0.1 * (0.1 * fit.c[1] - q.im),
                ..v
            };
            if !(far.off() <= v.off()) {
                v = far;
            }
        }
        out.push(v);
    }
    out
}

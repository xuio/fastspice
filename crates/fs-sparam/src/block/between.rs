//! A rational form between two points, where it is better than the cubic.
//!
//! S of a network of lumped parts is a rational function with one denominator for all entries, and a
//! line is close to one over a few points. A cubic needs about 20 points per turn of the phase for an
//! error of 0.002, a rational form through the same points about 7.
//!
//! **The form** (barycentric, Berrut and Trefethen, SIAM Review 46 (2004) 501; weights as in Antoulas
//! and Anderson, IMA J. Math. Control Inf. 3 (1986) 61, and Nakatsukasa, Sete and Trefethen, SIAM J.
//! Sci. Comput. 40 (2018) A1494): `S(f) = sum w_j S_j / (f - f_j) / sum w_j / (f - f_j)`. It passes
//! through the points `j` for any weights. They are chosen so that it also comes closest to the
//! further points `k`: the unit vector `w` with the smallest `|L w|`,
//! `L_kj = (S_k - S_j) / (f_k - f_j)`, with a row for each entry of S. All entries share the weights, so a
//! symmetric S stays symmetric.
//!
//! **The choice.** Measured data is noisy, and there a form with free weights is often worse than the
//! cubic. So every inner point is predicted from its neighbours by the cubic and by each form
//! ([`FORMS`]). In an interval a form is used only if it halves the error of the cubic ([`BETTER`]) at
//! each of the four points around, and only if it differs from the cubic by no more than the cubic's own
//! error at the two ends. That is a bound for every frequency: a pole of the form in the interval
//! does no harm.
//!
//! **Delay.** The phase of a line turns; without that turn its data is smooth. So there are forms for
//! `S_ij e^(j w T)`, with one `T` for all entries (their mean delay) or one for each entry, and the
//! same choice. They need four points per turn of the signals from port to port.
//!
//! **At the low end** the curve of [`crate::below`] is made for parts that are large or small there. For
//! a line with few points it is worse than a form through the data and its mirror image: [`Low`].

use std::sync::OnceLock;

use super::{GAIN, RATIO, first, weights};
use crate::below::cut;
use crate::dense::{ONE, ZERO, abs, abs2, add, conj, div, finite, fma, mul, scale, sub, svd};
use crate::passive::sigma_from;
use crate::{C64, NPort};

/// What is taken out of the data before a form is laid through it, and put back after.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Delay {
    None,
    /// One for all entries: the mean of their delays.
    Common,
    /// One for each entry.
    Each,
}
use Delay::{Common, Each, None as Plain};

/// Points on either side that a form passes through, further ones on either side for the weights (0: a
/// polynomial), and the delay.
type Kind = (usize, usize, Delay);
const FORMS: [Kind; 9] = [
    (1, 2, Plain),
    (2, 2, Plain),
    (3, 2, Plain),
    (2, 0, Common),
    (2, 2, Common),
    (3, 2, Common),
    (2, 0, Each),
    (2, 2, Each),
    (3, 2, Each),
];
/// The cubic itself, a form as well at the low end.
const CUBIC: Kind = (2, 0, Plain);
/// A form needs this part of the error of the cubic (at the low end: of the curve), or less.
const BETTER: f64 = 0.5;
/// The cubic is good enough below this error.
const ENOUGH: f64 = 1e-9;
/// From more entries of S than this on, so many sums of them take their place for the weights.
const SUMS: usize = 64;
/// On an even grid the cubic's error in the middle of an interval is `9/16 h^4`, at a point left out
/// `4 h^4` (times the same derivative).
const MIDDLE: f64 = 9.0 / 64.0;
/// An echo of this size matters: the limit of the warning, `COARSE`.
const ECHO: f64 = super::COARSE;
/// Rounding of a singular value.
const ROUNDING: f64 = 1.0 + 1e-9;
/// Points above 0 Hz for the low end: a form uses up to five on a side, one is left out.
const LOW: usize = 8;

fn larger(a: f64, b: f64) -> f64 {
    if b > a { b } else { a }
}

fn norm(a: &[C64]) -> f64 {
    a.iter().map(|a| abs2(*a)).sum::<f64>().sqrt()
}

fn distance(a: &[C64], b: &[C64]) -> f64 {
    let d = a.iter().zip(b).map(|(a, b)| abs2(sub(*a, *b)));
    d.sum::<f64>().sqrt()
}

fn turned(a: C64, angle: f64) -> C64 {
    mul(a, C64::new(fs_libm::cos(angle), fs_libm::sin(angle)))
}

/// Values at frequencies in rising order, `m` numbers each.
#[derive(Clone, Copy)]
struct Values<'a> {
    f: &'a [f64],
    s: &'a [C64],
    m: usize,
}

impl<'a> Values<'a> {
    fn at(&self, k: usize) -> &'a [C64] {
        &self.s[k * self.m..(k + 1) * self.m]
    }

    /// Up to `c` points from `a` down and from `b` up in steps of `step`, in rising order; a side ends
    /// before a point that is closer to the last one than a quarter of `b - a`.
    fn around(&self, a: usize, b: usize, step: usize, c: usize) -> Vec<usize> {
        let h = (self.f[b] - self.f[a]) / RATIO;
        let mut v = vec![a];
        while v.len() < c {
            let k = v[v.len() - 1];
            match k.checked_sub(step) {
                Some(l) if self.f[k] - self.f[l] >= h => v.push(l),
                _ => break,
            }
        }
        v.reverse();
        let left = v.len();
        v.push(b);
        while v.len() < left + c {
            let k = v[v.len() - 1];
            match self.f.get(k + step) {
                Some(r) if r - self.f[k] >= h => v.push(k + step),
                _ => break,
            }
        }
        v
    }

    fn cubic(&self, a: usize, b: usize, step: usize, f: f64) -> Vec<C64> {
        let p = self.around(a, b, step, 2);
        let x: Vec<f64> = p.iter().map(|k| self.f[*k]).collect();
        let l = weights(&x, f);
        let mut out = vec![ZERO; self.m];
        for (k, l) in p.iter().zip(l) {
            for (o, s) in out.iter_mut().zip(self.at(*k)) {
                *o = add(*o, scale(*s, l));
            }
        }
        out
    }

    /// Phase per frequency at the points `p`: the mean over the steps, weighted by the size of S. A step
    /// wider than 1.5 times the narrowest one may hide a turn and does not count. Never above 0.
    ///
    /// `None` if a signal from one port to another turns by more than a quarter of a turn in a step: its
    /// echo runs the way twice, turns by more than half a turn, and then the data shows a wrong delay for
    /// it that predicts every point left out. An echo is at most `|S_ij|^2`; below [`ECHO`] it does not count.
    fn slopes(&self, p: &[usize], delay: Delay) -> Option<Vec<f64>> {
        let step = |w: &[usize]| self.f[w[1]] - self.f[w[0]];
        let mut least = f64::INFINITY;
        for w in p.windows(2) {
            if step(w) < least {
                least = step(w);
            }
        }
        let n = match delay {
            Plain => return Some(Vec::new()),
            Common => 1,
            Each => self.m,
        };
        let mut sums = vec![(0.0, 0.0); n];
        let mut z = vec![ZERO; n];
        let ports = self.m.isqrt();
        for w in p.windows(2).filter(|w| step(w) <= 1.5 * least) {
            let both = self.at(w[0]).iter().zip(self.at(w[1]));
            let fast = |(e, (a, b)): (usize, (&C64, &C64))| {
                let z = mul(conj(*a), *b);
                e % (ports + 1) != 0 && z.re < 0.0 && abs2(z) > ECHO * ECHO
            };
            if both.clone().enumerate().any(fast) {
                return None;
            }
            if n == 1 {
                z[0] = both.fold(ZERO, |z, (a, b)| fma(conj(*a), *b, z));
            } else {
                for (z, (a, b)) in z.iter_mut().zip(both) {
                    *z = mul(conj(*a), *b);
                }
            }
            for ((a, b), z) in sums.iter_mut().zip(&z) {
                let (w, h) = (abs(*z), step(w));
                *a += w * h * fs_libm::atan2(z.im, z.re);
                *b += w * h * h;
            }
        }
        // a rising phase is no delay: a step of more than half a turn looks like that
        let slope = |(a, b): (f64, f64)| if b > 0.0 && a < 0.0 { a / b } else { 0.0 };
        Some(sums.into_iter().map(slope).collect())
    }

    /// `None` if there are too few points for the weights or for the delay.
    fn form(&self, a: usize, b: usize, step: usize, (c, o, delay): Kind) -> Option<Form> {
        let points = self.around(a, b, step, c);
        let all = self.around(a, b, step, if o > 0 { c + o } else { c + 2 });
        let slopes = self.slopes(&all, delay)?;
        let h = self.f[b] - self.f[a];
        let n = points.len();
        if o == 0 {
            let x = |k: usize| self.f[k] / h;
            let w = points.iter().map(|j| {
                let others = points.iter().filter(|i| *i != j);
                C64::new(others.map(|i| 1.0 / (x(*j) - x(*i))).product(), 0.0)
            });
            return Some(Form {
                weights: w.collect(),
                points,
                slopes,
            });
        }
        let mut rest = all;
        rest.retain(|k| !points.contains(k));
        if rest.is_empty() || rest.len() * self.m + 1 < n {
            return None;
        }
        // the data without the delay, many entries as sums of them
        let origin = self.f[a];
        let row = |k: usize| -> Vec<C64> {
            let f = origin - self.f[k];
            let s = self.at(k).iter().enumerate();
            let s = s.map(|(e, s)| match slopes.len() {
                0 => *s,
                1 => turned(*s, slopes[0] * f),
                _ => turned(*s, slopes[e] * f),
            });
            if self.m <= SUMS {
                return s.collect();
            }
            // each entry with a sign of its own, so that no two cancel by a rule of the network
            let mut x = 0x9e37_79b9_7f4a_7c15_u64;
            let mut sums = vec![ZERO; SUMS];
            for (e, s) in s.enumerate() {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                let sign = if x >> 63 == 0 { 1.0 } else { -1.0 };
                sums[e % SUMS] = add(sums[e % SUMS], scale(s, sign));
            }
            sums
        };
        let near: Vec<Vec<C64>> = points.iter().map(|k| row(*k)).collect();
        let far: Vec<Vec<C64>> = rest.iter().map(|k| row(*k)).collect();
        // L = Q R, one column after the other, twice for the rounding: |L w| = |R w|
        let mut q: Vec<Vec<C64>> = Vec::with_capacity(n);
        let mut r = vec![ZERO; n * n];
        for (j, (pj, sj)) in points.iter().zip(&near).enumerate() {
            let mut c = Vec::with_capacity(rest.len() * sj.len());
            for (k, sk) in rest.iter().zip(&far) {
                let d = h / (self.f[*k] - self.f[*pj]);
                let both = sk.iter().zip(sj);
                c.extend(both.map(|(x, y)| scale(sub(*x, *y), d)));
            }
            for _ in 0..2 {
                for (i, u) in q.iter().enumerate() {
                    let g = u
                        .iter()
                        .zip(&c)
                        .fold(ZERO, |g, (u, c)| fma(conj(*u), *c, g));
                    for (c, u) in c.iter_mut().zip(u) {
                        *c = sub(*c, mul(*u, g));
                    }
                    r[i * n + j] = add(r[i * n + j], g);
                }
            }
            let l = norm(&c);
            r[j * n + j] = C64::new(l, 0.0);
            if l > 0.0 {
                c.iter_mut().for_each(|x| *x = scale(*x, 1.0 / l));
            }
            q.push(c);
        }
        let d = svd(n, &r)?;
        let mut least = 0;
        for (k, s) in d.s.iter().enumerate() {
            if *s < d.s[least] {
                least = k;
            }
        }
        let weights = d.v[least * n..(least + 1) * n].to_vec();
        Some(Form {
            points,
            weights,
            slopes,
        })
    }

    /// The error at the inner point `k`, predicted from the points `step`, `2 step`, .. away: of the
    /// cubic (0) or a form (1..).
    fn miss(&self, k: usize, step: usize, which: usize) -> Option<Vec<C64>> {
        let (a, b) = (k.checked_sub(step)?, k + step);
        if b >= self.f.len() {
            return None;
        }
        let mut v = match which {
            0 => self.cubic(a, b, step, self.f[k]),
            _ => self
                .form(a, b, step, FORMS[which - 1])?
                .s(self, self.f[k])?,
        };
        for (v, s) in v.iter_mut().zip(self.at(k)) {
            *v = sub(*v, *s);
        }
        Some(v)
    }
}

#[derive(Clone, Debug)]
struct Form {
    points: Vec<usize>,
    weights: Vec<C64>,
    /// Phase per frequency that is taken out: none, one, or one for each entry.
    slopes: Vec<f64>,
}

impl Form {
    /// By how much the form multiplies the noise of the points at `f`.
    fn gain(&self, v: &Values, f: f64) -> f64 {
        let (mut sum, mut den) = (0.0, ZERO);
        for (k, w) in self.points.iter().zip(&self.weights) {
            let c = scale(*w, 1.0 / (f - v.f[*k]));
            sum += abs2(c);
            den = add(den, c);
        }
        (sum / abs2(den)).sqrt()
    }

    /// The value between the points; `None` at a pole.
    fn s(&self, v: &Values, f: f64) -> Option<Vec<C64>> {
        let mut out = vec![ZERO; v.m];
        let mut den = ZERO;
        let h = v.f[self.points[self.points.len() - 1]] - v.f[self.points[0]];
        for (k, w) in self.points.iter().zip(&self.weights) {
            let c = scale(*w, h / (f - v.f[*k]));
            den = add(den, c);
            let d = f - v.f[*k];
            let both = out.iter_mut().zip(v.at(*k));
            if self.slopes.len() > 1 {
                for ((o, s), x) in both.zip(&self.slopes) {
                    *o = fma(c, turned(*s, x * d), *o);
                }
            } else {
                let c = self.slopes.first().map_or(c, |x| turned(c, x * d));
                for (o, s) in both {
                    *o = fma(c, *s, *o);
                }
            }
        }
        if abs2(den) == 0.0 {
            return None;
        }
        let d = div(ONE, den);
        out.iter_mut().for_each(|x| *x = mul(*x, d));
        out.iter().all(|x| finite(*x)).then_some(out)
    }
}

/// Takes the place of `s` with `new`, but goes from `s` no further than `bound` times `4 t (1 - t)`.
fn step_to(s: &mut [C64], new: &[C64], bound: f64, t: f64) {
    let bound = bound * 4.0 * t * (1.0 - t);
    let d = distance(new, s);
    if d <= bound {
        s.copy_from_slice(new);
    } else {
        for (s, new) in s.iter_mut().zip(new) {
            *s = add(*s, scale(sub(*new, *s), bound / d));
        }
    }
}

/// What holds between two points.
#[derive(Clone, Debug)]
struct Interval {
    /// The number in [`FORMS`] plus 1, the form, and how far it may be from the cubic in the middle.
    form: Option<(usize, Form, f64)>,
    /// Largest singular value allowed; infinite with gain at an end.
    limit: f64,
}

/// The intervals of a file, each examined when a frequency falls into it.
#[derive(Clone, Debug)]
pub(super) struct Between {
    /// Errors of the cubic and the forms at a point left out; infinite: no such form.
    left_out: Vec<OnceLock<[f64; 1 + FORMS.len()]>>,
    intervals: Vec<OnceLock<Interval>>,
}

fn values(net: &NPort) -> Values<'_> {
    let (k, m) = (first(net), net.n() * net.n());
    Values {
        f: &net.f()[k..],
        s: &net.s()[k * m..],
        m,
    }
}

/// Largest singular value a passive network may have between two points: that of the ends, at least 1;
/// infinite with gain at an end.
fn limit(n: usize, ends: [&[C64]; 2]) -> f64 {
    let mut limit = 1.0;
    for s in ends {
        if let Some(s) = sigma_from(n, s, limit * ROUNDING) {
            if !(s <= GAIN) {
                return f64::INFINITY;
            }
            limit = s;
        }
    }
    limit
}

fn cut_to(n: usize, s: &mut [C64], limit: f64) {
    if limit < f64::INFINITY && sigma_from(n, s, limit * ROUNDING).is_some() {
        let c = cut(n, s.to_vec(), limit);
        s.copy_from_slice(&c);
    }
}

impl Between {
    pub(super) fn new(net: &NPort) -> Between {
        let points = values(net).f.len();
        Between {
            left_out: vec![OnceLock::new(); points],
            intervals: vec![OnceLock::new(); points - 1],
        }
    }

    fn left_out(&self, v: &Values, k: usize) -> &[f64; 1 + FORMS.len()] {
        self.left_out[k].get_or_init(|| {
            std::array::from_fn(|q| v.miss(k, 1, q).map_or(f64::INFINITY, |d| norm(&d)))
        })
    }

    /// The form for the interval from point `i` (above 0 Hz) to the next one.
    fn choose(&self, v: &Values, i: usize) -> Option<(usize, Form, f64)> {
        let inner = |k: &usize| *k > 0 && *k + 1 < v.f.len();
        let mut bound = 0.0;
        for k in [i, i + 1].into_iter().filter(inner) {
            bound = larger(bound, self.left_out(v, k)[0]);
        }
        if bound <= ENOUGH {
            return None;
        }
        let near: Vec<_> = (i.saturating_sub(1)..i + 3)
            .filter(inner)
            .map(|k| self.left_out(v, k))
            .collect();
        let mut best: Option<(usize, Form, f64)> = None;
        let middle = 0.5 * (v.f[i] + v.f[i + 1]);
        let cubic = v.cubic(i, i + 1, 1, middle);
        // the forms without a delay first; one with a delay has to halve the error again
        for delayed in [false, true] {
            let mut most = match (&best, delayed) {
                (_, false) => f64::INFINITY,
                (Some(b), true) => BETTER * b.2,
                (None, true) => BETTER * bound,
            };
            for (q, kind) in FORMS.iter().enumerate() {
                let good = near.iter().all(|e| e[q + 1] <= BETTER * e[0]);
                let mut e = near.iter().fold(0.0, |m, e| larger(m, e[q + 1]));
                if (kind.2 != Plain) != delayed || !good || !(e < most) {
                    continue;
                }
                let Some(form) = v.form(i, i + 1, 1, *kind) else {
                    continue;
                };
                if delayed {
                    // the error may be noise, and the form multiplies that
                    e *= larger(1.0, form.gain(v, middle));
                }
                if e < most
                    && let Some(s) = form.s(v, middle)
                    && distance(&s, &cubic) <= bound
                {
                    most = e;
                    best = Some((q + 1, form, e));
                }
            }
        }
        best.map(|(q, form, _)| (q, form, bound))
    }

    fn interval(&self, net: &NPort, i: usize) -> &Interval {
        self.intervals[i].get_or_init(|| {
            let v = values(net);
            Interval {
                form: self.choose(&v, i),
                limit: limit(net.n(), [v.at(i), v.at(i + 1)]),
            }
        })
    }

    /// Makes the value `s` of the cubic at `f` between the points `i` and `i + 1` (above 0 Hz) better, and
    /// cuts singular values that neither end has.
    pub(super) fn improve(&self, net: &NPort, i: usize, f: f64, s: &mut [C64]) {
        let x = self.interval(net, i);
        let v = values(net);
        if let Some((_, form, bound)) = &x.form
            && let Some(new) = form.s(&v, f)
        {
            step_to(s, &new, *bound, (f - v.f[i]) / (v.f[i + 1] - v.f[i]));
        }
        cut_to(net.n(), s, x.limit);
    }

    /// The error to expect of the form between the points `i` and `i + 1` (above 0 Hz); `None` where
    /// the cubic is used. The error at a point left out, times the factor by which it fell when the
    /// distance of the points was halved.
    pub(super) fn error(&self, net: &NPort, i: usize) -> Option<f64> {
        let q = self.interval(net, i).form.as_ref()?.0;
        let v = values(net);
        let miss = |k, step| {
            let d = v.miss(k, step, q)?;
            Some(d.iter().fold(0.0, |m, x| larger(m, abs(*x))))
        };
        let mut worst = 0.0;
        for k in [i, i + 1] {
            let Some(e) = miss(k, 1) else { continue };
            let r = miss(k, 2).map_or(1.0, |far| e / far);
            let r = if r < 1.0 { larger(MIDDLE, r) } else { 1.0 };
            worst = larger(worst, e * r);
        }
        Some(worst)
    }
}

/// The low end of a file whose S has no pole there, seen as data on both sides of 0 Hz: `S(-f)` is the
/// conjugate of `S(f)`. Between 0 Hz and the first point, and up to the second one if that is at twice the
/// frequency or more, a form through these points takes the place of the curve of [`crate::below`]
/// where it halves its error at both of the first two points left out: a line with few points.
#[derive(Clone, Debug)]
pub(super) struct Low {
    n: usize,
    f: Vec<f64>,
    s: Vec<C64>,
    /// The forms from 0 Hz to the first and from there to the second point, with the largest distance
    /// from the curve and the limit of the singular values.
    forms: [Option<(Form, f64, f64)>; 2],
    /// Error of the form at a point left out.
    pub(super) error: f64,
}

impl Low {
    /// `f`: frequencies above 0. `curve(f, s, at)`: the value of the curve that is made of these points.
    pub(super) fn new(
        n: usize,
        s0: &[f64],
        f: &[f64],
        s: &[C64],
        curve: impl Fn(&[f64], &[C64], f64) -> Option<Vec<C64>>,
    ) -> Option<Low> {
        let m = n * n;
        // points at least f1 apart
        let mut at = vec![0];
        for (k, x) in f.iter().enumerate() {
            if at.len() < LOW && *x >= (f[at[at.len() - 1]] + f[0]) * (1.0 - 1e-9) {
                at.push(k);
            }
        }
        if at.len() < 4 {
            return None;
        }
        // without the point `skip`: the points above 0 Hz, and the whole table
        let table = |skip: usize| {
            let used: Vec<usize> = (at.iter().enumerate())
                .filter(|(i, _)| *i != skip)
                .map(|(_, k)| *k)
                .collect();
            let up: Vec<f64> = used.iter().map(|k| f[*k]).collect();
            let sup: Vec<C64> = used
                .iter()
                .flat_map(|k| s[k * m..(k + 1) * m].iter().copied())
                .collect();
            let mut all: Vec<f64> = up.iter().rev().map(|x| -x).collect();
            all.push(0.0);
            all.extend(&up);
            let mut sall: Vec<C64> = sup
                .chunks_exact(m)
                .rev()
                .flat_map(|s| s.iter().map(|x| conj(*x)))
                .collect();
            sall.extend(s0.iter().map(|x| C64::new(*x, 0.0)));
            sall.extend(&sup);
            (up, sup, all, sall)
        };
        let forms = || std::iter::once(&CUBIC).chain(&FORMS);
        let mut own = 0.0;
        let mut errors = vec![0.0; 1 + FORMS.len()];
        let mut better = vec![true; 1 + FORMS.len()];
        for skip in [0, 1] {
            let (up, sup, all, sall) = table(skip);
            let x = f[at[skip]];
            let want = &s[at[skip] * m..(at[skip] + 1) * m];
            let e = distance(&curve(&up, &sup, x)?, want);
            own = larger(own, e);
            let v = Values {
                f: &all,
                s: &sall,
                m,
            };
            let i = all.partition_point(|y| *y < x);
            for ((form, better), worst) in forms().zip(&mut better).zip(&mut errors) {
                let new = v.form(i - 1, i, 1, *form).and_then(|q| q.s(&v, x));
                let d = new.map_or(f64::INFINITY, |s| distance(&s, want));
                *better &= d <= BETTER * e;
                *worst = larger(*worst, d);
            }
        }
        if own <= ENOUGH {
            return None;
        }
        let (up, sup, all, sall) = table(usize::MAX);
        let v = Values {
            f: &all,
            s: &sall,
            m,
        };
        let zero = up.len();
        let mut low = [None, None];
        let mut error = 0.0;
        for (i, low) in low.iter_mut().enumerate() {
            let (a, b) = (zero + i, zero + i + 1);
            let middle = 0.5 * (all[a] + all[b]);
            let base = curve(&up, &sup, middle)?;
            let mut best = f64::INFINITY;
            for ((form, better), e) in forms().zip(&better).zip(&errors) {
                if *better
                    && *e < best
                    && let Some(form) = v.form(a, b, 1, *form)
                    && let Some(s) = form.s(&v, middle)
                    && distance(&s, &base) <= own
                {
                    best = *e;
                    *low = Some((form, own, limit(n, [v.at(a), v.at(b)])));
                }
            }
            if low.is_some() {
                error = larger(error, best);
            }
        }
        low[0].as_ref().or(low[1].as_ref())?;
        Some(Low {
            n,
            f: all,
            s: sall,
            forms: low,
            error,
        })
    }

    /// Whether a form holds between 0 Hz and the first point.
    pub(super) fn below(&self) -> bool {
        self.forms[0].is_some()
    }

    /// Makes the value `s` of the curve at `f` better, up to the second point.
    pub(super) fn improve(&self, f: f64, s: &mut [C64]) {
        let v = Values {
            f: &self.f,
            s: &self.s,
            m: self.n * self.n,
        };
        let zero = self.f.len() / 2;
        let i = usize::from(f > self.f[zero + 1]);
        if let Some((form, bound, limit)) = &self.forms[i]
            && let Some(new) = form.s(&v, f)
        {
            let (a, b) = (self.f[zero + i], self.f[zero + i + 1]);
            step_to(s, &new, *bound, (f - a) / (b - a));
            cut_to(self.n, s, *limit);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::{Block, COARSE, coarse, dc_value, quality};
    use crate::dense::largest_singular_value;
    use crate::model::Dc;
    use std::sync::Arc;

    type Net = dyn Fn(f64) -> [C64; 4];

    /// S of a two-port with real `a`, `d` and imaginary `b`, `c` (no losses) between 50 ohm.
    fn lossless(a: f64, b: f64, c: f64, d: f64) -> [C64; 4] {
        let den = C64::new(a + d, b / 50.0 + c * 50.0);
        let t = div(C64::new(2.0, 0.0), den);
        let r = |x: f64| div(C64::new(x, b / 50.0 - c * 50.0), den);
        [r(a - d), t, t, r(d - a)]
    }

    /// 75 ohm, 1 ns.
    fn line(f: f64) -> [C64; 4] {
        let x = std::f64::consts::TAU * f * 1e-9;
        let (s, c) = (fs_libm::sin(x), fs_libm::cos(x));
        lossless(c, 75.0 * s, s / 75.0, c)
    }

    /// A series resonance, 100 MHz, 5 MHz wide.
    fn filter(f: f64) -> [C64; 4] {
        lossless(1.0, 100.0 * 20.0 * (f / 1e8 - 1e8 / f), 0.0, 1.0)
    }

    fn sample(f: &[f64], net: &Net, noise: f64) -> NPort {
        let mut x = 1_u64;
        let mut dice = || {
            x = x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            noise * ((x >> 33) as f64 / f64::from(1u32 << 30) - 1.0)
        };
        let mut s = Vec::new();
        for f in f {
            let [a, t, _, d] = net(*f).map(|v| C64::new(v.re + dice(), v.im + dice()));
            s.extend([a, t, t, d]);
        }
        NPort::new(f.to_vec(), vec![50.0; 2], s).unwrap()
    }

    /// Largest error of the block and of the cubic alone from the first to the last point.
    fn errors(p: NPort, net: &Net) -> (f64, f64) {
        let q = quality(&p).unwrap();
        let dc = dc_value(&p, &Dc::Thru, &q, false).unwrap();
        let b = Block::new(Arc::new(p), &dc).unwrap();
        let v = values(b.net());
        let clean =
            v.s.chunks_exact(4)
                .all(|s| largest_singular_value(2, s) < 1.0 + 1e-12);
        let (mut new, mut old) = (0.0, 0.0);
        let mut s = [ZERO; 4];
        for i in 0..v.f.len() - 1 {
            for t in [0.01, 0.2, 0.5, 0.7, 0.999] {
                let f = v.f[i] + t * (v.f[i + 1] - v.f[i]);
                b.s(f, &mut s);
                assert!(abs(sub(s[1], s[2])) < 1e-14, "{s:?}");
                assert!(!clean || largest_singular_value(2, &s) < 1.0 + 2e-9);
                new = larger(new, distance(&s, &net(f)));
                old = larger(old, distance(&v.cubic(i, i + 1, 1, f), &net(f)));
            }
            b.s(v.f[i], &mut s);
            assert_eq!(&s[..], v.at(i));
        }
        (new, old)
    }

    fn grid(from: f64, step: f64, n: usize) -> Vec<f64> {
        (0..n).map(|k| from + step * k as f64).collect()
    }

    #[test]
    fn a_line_and_a_filter_with_few_points() {
        // 10 and 20 points per turn; the middle of the resonance is 2.5 steps wide
        for (step, old, new) in [(100e6, 1e-2, 1e-3), (50e6, 1e-3, 1e-4)] {
            let (a, b) = errors(sample(&grid(step, step, 60), &line, 0.0), &line);
            assert!(b > old && a < new, "{step}: {a:e} {b:e}");
        }
        let (a, b) = errors(sample(&grid(50.3e6, 2e6, 60), &filter, 0.0), &filter);
        assert!(b > 1e-2 && a < 1e-7, "{a:e} {b:e}");
        // logarithmic, 20 per decade
        let f = (0..60).map(|k| 1e6 * fs_libm::pow(10.0, f64::from(k) / 20.0));
        let part = |f: f64| lossless(1.0, 100.0 * (f / 3e7 - 3e7 / f), 0.0, 1.0);
        let (a, b) = errors(sample(&f.collect::<Vec<_>>(), &part, 0.0), &part);
        assert!(b > 1e-4 && a < 1e-7, "{a:e} {b:e}");
    }

    #[test]
    fn noise_does_not_make_it_worse_than_the_cubic() {
        for step in [100e6, 50e6, 25e6, 10e6] {
            for noise in [1e-5, 1e-4, 1e-3, 1e-2] {
                let (a, b) = errors(sample(&grid(step, step, 200), &line, noise), &line);
                assert!(a < 1.2 * b, "{step} {noise}: {a:e} {b:e}");
            }
        }
    }

    #[test]
    fn the_estimate_belongs_to_the_form() {
        // the cubic is wrong by more than COARSE, the form is not
        let p = sample(&grid(50.3e6, 2e6, 60), &filter, 0.0);
        // up to half the limit the estimate is that of the cubic
        assert!(coarse(&p).0 <= 0.5 * COARSE, "{:?}", coarse(&p));
        let p = sample(&grid(100e6, 100e6, 60), &line, 0.0);
        let (e, at) = coarse(&p);
        let (a, _) = errors(p, &line);
        assert!(e < COARSE && e > 0.5 * a, "{e:e} {a:e} {at}");
        // 3 points per turn: nothing helps
        let p = sample(&grid(330e6, 330e6, 60), &line, 0.0);
        assert!(coarse(&p).0 > COARSE, "{:?}", coarse(&p));
    }

    /// Largest error between 0 Hz and the second point, with a row at 0 Hz.
    fn low_error(step: f64, net: &Net, noise: f64) -> (Block, f64) {
        let mut s = sample(&grid(0.0, step, 60), net, noise).s().to_vec();
        s[..4].iter_mut().for_each(|x| x.im = 0.0);
        let p = NPort::new(grid(0.0, step, 60), vec![50.0; 2], s).unwrap();
        let q = quality(&p).unwrap();
        let dc = dc_value(&p, &Dc::Data, &q, false).unwrap();
        let b = Block::new(Arc::new(p), &dc).unwrap();
        let mut worst = 0.0;
        let mut s = [ZERO; 4];
        for k in 1..200 {
            let f = 0.01 * f64::from(k) * step;
            b.s(f, &mut s);
            assert!(abs(sub(s[1], s[2])) < 1e-14, "{s:?}");
            assert!(noise > 0.0 || largest_singular_value(2, &s) < 1.0 + 2e-9);
            worst = larger(worst, distance(&s, &net(f)));
        }
        (b, worst)
    }

    #[test]
    fn a_line_from_0_hz_on() {
        // 20, 10 and 6 points per turn: the curve of `below` alone is off by 0.003, 0.01 and 0.04
        for (step, most) in [(50e6, 3e-4), (100e6, 2e-3), (166e6, 1.5e-2)] {
            let (_, e) = low_error(step, &line, 0.0);
            assert!(e < most, "{step}: {e:e}");
        }
    }

    #[test]
    fn a_capacitor_keeps_the_curve() {
        // 100 nF in series and to ground, from 1 MHz on, as a file with a row at 0 Hz
        fn x(f: f64) -> f64 {
            -1.0 / (std::f64::consts::TAU * f * 1e-7)
        }
        let series = |f: f64| match f {
            0.0 => [ONE, ZERO, ZERO, ONE],
            _ => lossless(1.0, x(f), 0.0, 1.0),
        };
        let shunt = |f: f64| match f {
            0.0 => [ZERO, ONE, ONE, ZERO],
            _ => lossless(1.0, 0.0, -1.0 / x(f), 1.0),
        };
        for net in [&series as &Net, &shunt] {
            let (b, e) = low_error(1e6, net, 0.0);
            assert!(b.forms.is_none() && e < 1e-6, "{e:e}");
        }
        // noise of the data in the row at 0 Hz as well: still no leak, 1.6 kohm at 1 kHz
        let (b, _) = low_error(1e6, &shunt, 1e-4);
        let mut s = [ZERO; 4];
        b.s(1e3, &mut s);
        // Z = 50 S21 / (1 - S11 - ..) of a part to ground: S11 = -1 / (1 + 2 Z / 50)
        let y = div(scale(s[0], -2.0 / 50.0), add(ONE, s[0]));
        let want = std::f64::consts::TAU * 1e3 * 1e-7;
        assert!(
            abs(sub(y, C64::new(0.0, want))) < 0.05 * want,
            "{y:?} {want:e}"
        );
    }

    #[test]
    fn many_ports() {
        // five equal lines side by side: more entries than are used for the choice
        let f = grid(100e6, 100e6, 40);
        let mut s = vec![ZERO; f.len() * 100];
        for (o, f) in s.chunks_exact_mut(100).zip(&f) {
            let [a, t, _, _] = line(*f);
            for k in 0..5 {
                (o[k * 11], o[(k + 5) * 11]) = (a, a);
                (o[k * 10 + k + 5], o[(k + 5) * 10 + k]) = (t, t);
            }
        }
        let p = NPort::new(f, vec![50.0; 10], s).unwrap();
        let x = Between::new(&p);
        let v = values(&p);
        for i in 0..39 {
            let f = 0.6 * v.f[i] + 0.4 * v.f[i + 1];
            let mut s = v.cubic(i, i + 1, 1, f);
            x.improve(&p, i, f, &mut s);
            let e = abs(sub(s[2 * 10 + 7], line(f)[1]));
            assert!(e < 2e-3, "{i}: {e:e}");
            assert!(abs(s[1]) < 1e-14);
        }
    }

    #[test]
    fn an_amplifier_keeps_its_gain() {
        let amp = |f: f64| {
            let [a, t, _, d] = filter(f);
            [a, ZERO, scale(t, 10.0), d]
        };
        let f = grid(50.3e6, 2e6, 60);
        let s = f.iter().flat_map(|f| amp(*f)).collect();
        let p = NPort::new(f, vec![50.0; 2], s).unwrap();
        let x = Between::new(&p);
        let v = values(&p);
        for i in 0..59 {
            let f = 0.5 * (v.f[i] + v.f[i + 1]);
            let mut s = v.cubic(i, i + 1, 1, f);
            x.improve(&p, i, f, &mut s);
            if (90e6..110e6).contains(&f) {
                assert!(distance(&s, &amp(f)) < 1e-6, "{f}");
            }
        }
    }
}

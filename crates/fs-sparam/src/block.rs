//! The data of a file as a circuit block: S at every frequency, S at 0 Hz, and the noise.
//!
//! **Between the points** real and imaginary part follow the cubic through the two points on either
//! side (Lagrange). A neighbour whose interval is shorter than a quarter of the current one is left
//! out (a grid that changes its step), at the ends of the band the cubic becomes a parabola. At a
//! point the value is that of the file. Where a rational form predicts the points around at least twice
//! as well as the cubic, it takes its place ([`between`]). Compared on eight self-made networks (filters, resonator,
//! capacitor, lines) and five grids, with the exact network as the reference: 3 to 300 times more
//! exact than straight lines wherever the grid resolves the network. Taking out a delay first helps
//! matched lines only and makes filters on logarithmic grids up to 100 times worse; magnitude and
//! phase are worst at every resonance (all of that for the cubic; 5,813 measured files say the same of the
//! delay). Where the grid does not resolve the network no rule is right: [`coarse`] finds that. Singular
//! values above 1 that neither end of the interval has are cut.
//!
//! **Below the first point** S follows the curve of [`crate::below`], which is the exact one for
//! capacitors, inductors and resistors in any combination that does not resonate there; also up to the
//! second point if that is at twice the frequency or more and `S(0)` comes from the file. `S(0)` is no point of a cubic: a capacitor
//! turns from an open circuit to a short on the way. [`Block::doubt`] says how far the curve can be off.
//! **Above the last** point S keeps the last value. Both keep a passive network passive.
//!
//! **At 0 Hz** S is real: the row of the file, the value the user gives ([`Dc`]), or the low end of
//! the data continued to 0 if its error, measured on the data, is small, else the most likely value
//! ([`dc_value`]).
//!
//! **Noise** of a two-port is interpolated as the correlation of the two waves referred to the input
//! ([`crate::noise`]: A, B, X), linearly: they do not contain the phase of S21, and the mean of two
//! physical matrices is physical.

mod between;

use std::sync::Arc;

use crate::below::{self, Below};
use crate::dense::{abs, conj, largest_singular_value, mul, sub, svd};
use crate::low_end::{Likely, likely, low_end, turned};
use crate::model::{Dc, dc_values, hz};
use crate::noise::{BOLTZ, Physical, T0, nearest, physical, waves_from_input};
use crate::passive::sigma_from;
use crate::rational::noise_level;
use crate::small::{CERTAIN, Turning, turning};
use crate::{C64, Error, NPort};
use between::{Between, Low};

/// Fewest points above 0 Hz.
pub const MIN_POINTS: usize = 4;
/// Largest change between the first point and 0 Hz that counts as flat (times the largest `|S|` if
/// that is above 1); the noise of the data is added ([`dc_value`]).
pub const FLAT: f64 = 0.02;
/// An imaginary part at the first point above this that is still growing towards 0 Hz (by more than
/// [`GROWTH`] from twice the frequency) contradicts a flat low end. It has to vanish at 0 Hz like the
/// frequency. If it does not go the same way from four times to twice the frequency, the noise is added
/// as for [`FLAT`].
pub const RISING: f64 = 1e-3;
pub(crate) const GROWTH: f64 = 1.05;
/// A singular value of S up to this counts as measurement error, not as gain.
pub const GAIN: f64 = 1.01;
/// [`class`]: `|Sij - Sji|` above this (plus the noise) is no measurement error of a reciprocal part.
pub const ONE_WAY: f64 = 0.1;
/// [`class`]: gain up to this is removed at little cost, whatever its cause.
pub const SLIGHT: f64 = 1.03;
/// [`class`]: gain of a reciprocal part above this at most points is no error of single points.
pub const BROAD: f64 = 1.1;
/// An estimated interpolation error above this deserves a warning.
pub const COARSE: f64 = 1e-2;
/// The same for the curve below the first point ([`Block::doubt`]).
pub const DOUBT: f64 = 2e-2;
/// A neighbour closer than the current interval divided by this is not used.
const RATIO: f64 = 4.0;

/// What is known about the data as a whole.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Quality {
    /// Largest singular value, and its frequency.
    pub sigma: f64,
    pub sigma_f: f64,
    /// Deviation of the real and of the imaginary part of the values.
    pub noise: f64,
    /// Estimated largest interpolation error (relative to the largest `|S|` if that is above 1),
    /// and its frequency.
    pub coarse: f64,
    pub coarse_f: f64,
}

impl Quality {
    /// The largest singular value a passive network with `n` ports may show in this data.
    pub fn gain_limit(&self, n: usize) -> f64 {
        GAIN + 8.0 * self.noise * (n as f64).sqrt()
    }
}

/// Whether the gain in data is that of an active part, and why.
#[derive(Clone, Debug, PartialEq)]
pub struct Class {
    /// `true`: an active part, used as it is. `false`: a passive part; singular values above 1 are
    /// errors of the data, and a model for `.tran` gets no gain.
    pub active: bool,
    /// The reason, for the log; empty when there is no gain to explain.
    pub text: String,
}

/// Decides from the data whether a file with gain is an active part. Gain within
/// [`Quality::gain_limit`] never makes one. Above it
///
/// * a part whose transmission differs between the two directions by more than [`ONE_WAY`] at a point
///   with gain is active: what amplifies does so in one direction. If the gain is at most
///   [`SLIGHT`], it is taken as an error all the same: removing it changes S by no more than that;
/// * a part that transmits alike in both directions is passive, and its gain an error, unless more
///   than half of the points have gain above [`BROAD`]: then the errors would be the data.
pub fn class(net: &NPort, q: &Quality) -> Class {
    let n = net.n();
    let limit = q.gain_limit(n);
    if !(q.sigma > limit) {
        return Class {
            active: false,
            text: String::new(),
        };
    }
    let (mut one_way, mut broad) = (0.0, 0);
    for k in 0..net.f().len() {
        let s = net.at(k);
        let v = largest_singular_value(n, s);
        if !(v > limit) {
            continue;
        }
        broad += usize::from(v > BROAD);
        for i in 0..n {
            for j in 0..i {
                let d = abs(sub(s[i * n + j], s[j * n + i]));
                if d > one_way {
                    one_way = d;
                }
            }
        }
    }
    let gain = format!("singular value up to {:.4} at {}", q.sigma, hz(q.sigma_f));
    let slight = if limit > SLIGHT { limit } else { SLIGHT };
    let (active, why) = if one_way > ONE_WAY + 8.0 * q.noise {
        if q.sigma > slight {
            (
                true,
                "it transmits differently in the two directions: an active part",
            )
        } else {
            (
                false,
                "too little for an active part: taken as a measurement error",
            )
        }
    } else if 2 * broad > net.f().len() {
        (true, "over most of the band: taken as an active part")
    } else {
        (
            false,
            "it transmits alike in both directions: a passive part with errors in the data",
        )
    };
    Class {
        active,
        text: format!("gain, {gain}; {why}"),
    }
}

/// Index of the first frequency above 0.
fn first(net: &NPort) -> usize {
    usize::from(net.f().first() == Some(&0.0))
}

fn largest(net: &NPort) -> f64 {
    let mut big = 1.0;
    for x in net.s() {
        let a = abs(*x);
        if a > big {
            big = a;
        }
    }
    big
}

/// Checks that the data can serve as a block (single-ended ports, at least [`MIN_POINTS`] points
/// above 0 Hz, every value a usable number) and measures its quality.
pub fn quality(net: &NPort) -> Result<Quality, Error> {
    let n = net.n();
    if !net.modes().is_empty() {
        return Err(Error::new(
            "mixed-mode data: an element needs single-ended ports, convert the data first",
        ));
    }
    let k0 = first(net);
    let points = net.f().len() - k0;
    if points < MIN_POINTS {
        return Err(Error::new(format!(
            "{points} points above 0 Hz, at least {MIN_POINTS} are needed"
        )));
    }
    let usable = |x: &C64| x.re.abs() < 1e6 && x.im.abs() < 1e6;
    if let Some(i) = net.s().iter().position(|x| !usable(x)) {
        return Err(Error::new(format!(
            "S({},{}) at {} is not a usable number",
            i / n % n + 1,
            i % n + 1,
            hz(net.f()[i / (n * n)])
        )));
    }
    let mut q = Quality::default();
    for (k, f) in net.f().iter().enumerate() {
        if let Some(v) = sigma_from(n, net.at(k), q.sigma)
            && v > q.sigma
        {
            (q.sigma, q.sigma_f) = (v, *f);
        }
    }
    let w: Vec<f64> = net.f().iter().map(|f| std::f64::consts::TAU * f).collect();
    q.noise = noise_level(&w, net.s());
    (q.coarse, q.coarse_f) = coarse(net);
    Ok(q)
}

/// Lagrange weights of the points `x` at `q`.
pub(crate) fn weights(x: &[f64], q: f64) -> [f64; 4] {
    let mut l = [0.0; 4];
    for (a, l) in l.iter_mut().enumerate().take(x.len()) {
        *l = 1.0;
        for b in 0..x.len() {
            if a != b {
                *l *= (q - x[b]) / (x[a] - x[b]);
            }
        }
    }
    l
}

/// Keeps the inner two of the points `[left, a, b, right]` and those outer ones that are not too
/// close: the numbers of the points used.
fn stencil(left: Option<f64>, a: f64, b: f64, right: Option<f64>) -> impl Iterator<Item = usize> {
    let h = (b - a) / RATIO;
    let l = left.is_some_and(|l| a - l >= h);
    let r = right.is_some_and(|r| r - b >= h);
    (0..4).filter(move |&k| (k != 0 || l) && (k != 3 || r))
}

/// Estimates the interpolation error: every inner point is predicted from its neighbours with twice
/// the distance. Where the grid resolves the network, the error of the real grid is smaller by
/// `2^(points used)`. Where it does not (a filter narrower than two steps), the error with twice the
/// distance is no longer in that relation to the one with four times the distance: then the factor
/// between these two counts. That is the cubic; where it is replaced and this matters, the error of the
/// other form counts ([`Between::error`]). Returns the largest estimate relative to the largest `|S|` (at
/// least 1), and its frequency.
pub fn coarse(net: &NPort) -> (f64, f64) {
    let (f, m) = (net.f(), net.n() * net.n());
    let k0 = first(net);
    // the points around k at `d` and `3 d` steps, their weights
    let around = |k: usize, d: usize| -> Option<(Vec<usize>, [f64; 4])> {
        if k < k0 + d || k + d >= f.len() {
            return None;
        }
        let ids = [k.wrapping_sub(3 * d), k - d, k + d, k + 3 * d];
        let x = |i: usize| f.get(i).copied().filter(|_| i >= k0);
        let used: Vec<usize> = stencil(x(ids[0]), f[k - d], f[k + d], x(ids[3]))
            .map(|i| ids[i])
            .collect();
        let xs: Vec<f64> = used.iter().map(|&i| f[i]).collect();
        let l = weights(&xs, f[k]);
        Some((used, l))
    };
    let miss = |k: usize, e: usize, (used, l): &(Vec<usize>, [f64; 4])| {
        let mut d = net.at(k)[e];
        for (l, &i) in l.iter().zip(used) {
            let y = net.at(i)[e];
            d.re -= l * y.re;
            d.im -= l * y.im;
        }
        abs(d)
    };
    let mut cubic = vec![0.0; f.len()];
    for (k, worst) in cubic.iter_mut().enumerate().skip(k0 + 1) {
        let Some(near) = around(k, 1) else { continue };
        // the same number of points, or the two errors say nothing about each other
        let far = around(k, 2).filter(|far| far.0.len() == near.0.len());
        let resolved = 1.0 / f64::from(1u32 << near.0.len());
        for e in 0..m {
            let d = miss(k, e, &near);
            // not even without the factor
            if !(d > *worst) {
                continue;
            }
            let mut factor = resolved;
            if let Some(far) = &far {
                let r = d / miss(k, e, far);
                if r > factor {
                    factor = if r < 1.0 { r } else { 1.0 };
                }
            }
            if d * factor > *worst {
                *worst = d * factor;
            }
        }
    }
    let big = largest(net);
    let (mut worst, mut at) = (0.0, 0.0);
    let mut between = None;
    for k in k0..f.len() - 1 {
        let end = if cubic[k + 1] > cubic[k] { k + 1 } else { k };
        let mut e = cubic[end] / big;
        if e > worst && e > 0.5 * COARSE {
            let b = between.get_or_insert_with(|| Between::new(net));
            if let Some(x) = b.error(net, k - k0)
                && x / big < e
            {
                e = x / big;
            }
        }
        if e > worst {
            (worst, at) = (e, f[end]);
        }
    }
    (worst, at)
}

/// Where `S(0)` was taken from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DcFrom {
    /// The row at 0 Hz.
    Row,
    /// The low end of the data, continued to 0 Hz.
    LowEnd,
    /// The low end of the data does not show the value: the most likely one ([`likely`]).
    Likely(Likely),
    /// The user.
    User,
}

/// S at 0 Hz.
#[derive(Clone, Debug, PartialEq)]
pub struct DcValue {
    /// Real values, row by row.
    pub s0: Vec<f64>,
    pub from: DcFrom,
    /// Largest distance from S at the first point above 0 Hz.
    pub step: f64,
    /// Measured error of a value from the low end, else 0.
    pub error: f64,
    /// The data may show a capacitor that the value has not.
    pub hint: Option<Hint>,
}

/// A small impedance that rises a little towards 0 Hz, as with a capacitor in series, but not more than an
/// error of the measurement could ([`crate::small::CERTAIN`]).
#[derive(Clone, Debug, PartialEq)]
pub struct Hint {
    /// The ports that take part, from 0.
    pub ports: Vec<usize>,
    /// The part lies between them, else to ground.
    pub between: bool,
    /// Farad.
    pub c: f64,
}

/// `S(0)`. The row at 0 Hz counts with its real part. Without a row and without a value of the user,
/// the low end is continued with [`low_end`]. A band between one and two octaves is continued only
/// as S: with the first point `f1` and the first `f2 >= 2 f1`,
/// `Re S(0) = Re S1 - (Re S2 - Re S1) / ((f2/f1)^2 - 1)` (S is even in the real part), and the
/// imaginary part must go to 0 like the frequency. That counts unless either changes by more than
/// [`FLAT`] (times the largest `|S|` above 1, plus 6 times the noise) or an imaginary part grows towards
/// 0 Hz ([`RISING`]): a large series capacitor looks like a short at the first point and a large shunt
/// one like a short to ground, but `Im S ~ 1/f` shows them. A result with a singular value above 1 is
/// scaled to 1 unless the data has gain.
///
/// Where none of this shows the value it is the most likely one, [`DcFrom::Likely`]: there is always a
/// value, and an error is only a wrong `dc=`.
pub fn dc_value(net: &NPort, dc: &Dc, q: &Quality, active: bool) -> Result<DcValue, Error> {
    let n = net.n();
    let k0 = first(net);
    let s1 = net.at(k0);
    let real = |s: &[f64]| -> Vec<C64> { s.iter().map(|x| C64::new(*x, 0.0)).collect() };
    let distance = |s0: &[f64]| {
        let mut d = 0.0;
        for (a, b) in s0.iter().zip(s1) {
            let v = abs(sub(C64::new(*a, 0.0), *b));
            if v > d {
                d = v;
            }
        }
        d
    };
    let done = |s0: Vec<f64>, from, error| {
        let step = distance(&s0);
        Ok(DcValue {
            s0,
            from,
            step,
            error,
            hint: None,
        })
    };
    if let Some(s0) = dc_values(dc, s1, net.z0())? {
        let v = largest_singular_value(n, &real(&s0));
        if !active && v > 1.0 + 1e-6 {
            return Err(Error::new(format!("dc= has gain (singular value {v:.4})")));
        }
        return done(s0, DcFrom::User, 0.0);
    }
    if k0 == 1 {
        return done(net.at(0).iter().map(|x| x.re).collect(), DcFrom::Row, 0.0);
    }
    let f = net.f();
    let passive = !active || q.sigma <= q.gain_limit(n);
    let mut at = vec![0];
    while at.len() < 3
        && let Some(k) = f.iter().position(|v| *v >= 2.0 * f[at[at.len() - 1]])
    {
        at.push(k);
    }
    let found = match at[..] {
        [_, b, c] => low_end(
            n,
            [f[0], f[b], f[c]],
            [net.at(0), net.at(b), net.at(c)],
            6.0 * q.noise,
            passive,
        )
        .ok()
        .map(|x| (x.s0, x.error)),
        [_, b] => octave(net, b, q, passive),
        _ => None,
    };
    // what looks like a short or an open circuit at the first point, and is not at 0 Hz
    let (turns, weak): (Vec<Turning>, Vec<Turning>) =
        (turning(n, f, net.s(), q.noise).into_iter()).partition(|t| t.sure >= CERTAIN);
    let hint = |mut v: DcValue| {
        let t = (weak.iter())
            .filter(|t| t.d.impedance && turned(&v.s0, std::slice::from_ref(t)).is_some())
            .max_by(|a, b| a.sure.total_cmp(&b.sure));
        v.hint = t.map(|t| {
            let (ports, between) = (t.d.ports(), t.d.between());
            let r = ports.iter().map(|i| net.z0()[*i]);
            // what the references of these ports are for the part
            let own = if between {
                r.sum::<f64>()
            } else {
                1.0 / r.map(|r| 1.0 / r).sum::<f64>()
            };
            let c = 1.0 / (std::f64::consts::TAU * f[0] * t.e * own);
            Hint { ports, between, c }
        });
        v
    };
    if let Some((s0, error)) = found.filter(|(s0, _)| turned(s0, &turns).is_none()) {
        return done(s0, DcFrom::LowEnd, error).map(hint);
    }
    let (fs, s): (Vec<f64>, Vec<&[C64]>) = at.iter().map(|k| (f[*k], net.at(*k))).unzip();
    let (x, how) = likely(&fs, &s, net.z0(), 6.0 * q.noise, passive);
    match turned(&x.s0, &turns) {
        Some(s0) => {
            let error = distance(&s0);
            done(s0, DcFrom::Likely(Likely::Turned), error)
        }
        None => done(x.s0, DcFrom::Likely(how), x.error).map(hint),
    }
}

/// `S(0)` of a band between one and two octaves ([`dc_value`]) and its error; `k2`: the first point
/// at twice the lowest frequency or more.
fn octave(net: &NPort, k2: usize, q: &Quality, passive: bool) -> Option<(Vec<f64>, f64)> {
    let (n, f) = (net.n(), net.f());
    let r = f[k2] / f[0];
    // from b to a, both towards 0 Hz: `up` = sign of the value at the first point
    let grows = |up: f64, a: C64, b: C64| {
        let (a, b) = (up * a.im, up * b.im);
        a > 0.0 && a > GROWTH * b
    };
    let (mut s0, mut step, mut rising) = (Vec::with_capacity(n * n), 0.0, 0.0);
    for (a, b) in net.at(0).iter().zip(net.at(k2)) {
        if grows(a.im.signum(), *a, *b) {
            let v = a.im.abs() - 6.0 * q.noise;
            if v > rising {
                rising = v;
            }
        }
        let d = (b.re - a.re) / (r * r - 1.0);
        s0.push(a.re - d);
        for d in [d.abs(), (a.im - b.im / r).abs()] {
            if d > step {
                step = d;
            }
        }
    }
    if step > FLAT * largest(net) + 6.0 * q.noise || rising > RISING * largest(net) {
        return None;
    }
    let real: Vec<C64> = s0.iter().map(|x| C64::new(*x, 0.0)).collect();
    let v = largest_singular_value(n, &real);
    if v > 1.0 && passive {
        s0.iter_mut().for_each(|x| *x /= v);
    }
    Some((s0, step))
}

/// `S(0)` of a row at 0 Hz with its noise taken for what it is: a singular value within 6 deviations of 1
/// is 1. Else a large capacitor gets a leak there, or gain, and the curve below the first point loses it.
/// `None`: nothing to change.
fn without_noise(net: &NPort, dc: &DcValue) -> Option<Vec<f64>> {
    let (n, points) = (net.n(), net.f().len() - 1);
    if dc.from != DcFrom::Row {
        return None;
    }
    let near = points.min(64);
    let noise = 6.0 * noise_level(&net.f()[1..=near], &net.s()[n * n..(near + 1) * n * n]);
    let real: Vec<C64> = dc.s0.iter().map(|x| C64::new(*x, 0.0)).collect();
    let d = svd(n, &real)?;
    let is = |s: &f64| *s != 1.0 && (s - 1.0).abs() <= noise;
    d.s.iter().any(is).then(|| {
        let mut out = dc.s0.clone();
        for (q, s) in d.s.iter().enumerate().filter(|(_, s)| is(s)) {
            for (k, o) in out.iter_mut().enumerate() {
                // the vectors of a real matrix are real up to a common factor
                *o += (1.0 - s) * mul(d.u[q * n + k / n], conj(d.v[q * n + k % n])).re;
            }
        }
        out
    })
}

/// The input noise matrix `[[A, X], [conj X, B]]` at one frequency, W/Hz.
#[derive(Clone, Copy, Debug)]
struct InputNoise {
    f: f64,
    a: f64,
    b: f64,
    x: C64,
}

/// The data of a file as a function of the frequency.
#[derive(Clone, Debug)]
pub struct Block {
    net: Arc<NPort>,
    s0: Vec<f64>,
    /// `S(0)` for the curve ([`without_noise`]).
    end: Vec<f64>,
    /// `None`: a straight line.
    below: Option<Below>,
    /// `S(0)` comes from the data, so the curve may help between the first two points as well. A value
    /// the user gives changes nothing where the file has data.
    own0: bool,
    /// Forms in the place of the curve.
    forms: Option<Low>,
    between: Between,
    noise: Vec<InputNoise>,
    doubtful: Option<f64>,
}

impl Block {
    /// `net` must have passed [`quality`]. An error names the first noise parameters that no
    /// two-port can have.
    pub fn new(net: Arc<NPort>, dc: &DcValue) -> Result<Block, Error> {
        assert_eq!(dc.s0.len(), net.n() * net.n());
        let (n, k) = (net.n(), first(&net));
        let (f, s) = (&net.f()[k..], &net.s()[k * n * n..]);
        let curve = |s0: &[f64]| Below::new(n, s0, f, s);
        let clean = without_noise(&net, dc).and_then(|s0| {
            let c = curve(&s0).filter(Below::has_pole)?;
            Some((s0, Some(c)))
        });
        let (end, below) = clean.unwrap_or_else(|| (dc.s0.clone(), curve(&dc.s0)));
        let own0 = dc.from != DcFrom::User;
        let smooth = below.as_ref().is_some_and(|b| own0 && !b.has_pole());
        let forms = smooth
            .then(|| {
                Low::new(n, &end, f, s, |f, s, x| {
                    Some(Below::new(n, &end, f, s)?.s(x))
                })
            })
            .flatten();
        let k0 = BOLTZ * T0;
        let mut noise = Vec::with_capacity(net.noise().len());
        let mut doubtful = None;
        for p in net.noise() {
            match physical(p, net.z0()[0]) {
                Physical::Yes => {}
                Physical::Nearly => doubtful = doubtful.or(Some(p.f)),
                Physical::No(why) => {
                    return Err(Error::new(format!(
                        "the noise parameters at {} belong to no real two-port ({why})",
                        hz(p.f)
                    )));
                }
            }
            let (a, b, x) = nearest(p, net.z0()[0]);
            noise.push(InputNoise {
                f: p.f,
                a: k0 * a,
                b: k0 * b,
                x: C64::new(k0 * x.re, k0 * x.im),
            });
        }
        Ok(Block {
            s0: dc.s0.clone(),
            end,
            below,
            own0,
            forms,
            between: Between::new(&net),
            net,
            noise,
            doubtful,
        })
    }

    pub fn net(&self) -> &NPort {
        &self.net
    }

    /// S at `f` Hz (>= 0), row by row.
    pub fn s(&self, f: f64, out: &mut [C64]) {
        let (fs, m) = (self.net.f(), self.s0.len());
        assert_eq!(out.len(), m);
        let k0 = first(&self.net);
        let last = fs.len() - 1;
        if f <= 0.0 {
            for (o, s) in out.iter_mut().zip(&self.s0) {
                *o = C64::new(*s, 0.0);
            }
        } else if f >= fs[last] {
            out.copy_from_slice(self.net.at(last));
        } else if f < fs[k0] * (1.0 - 1e-14) {
            self.low(f, out);
        } else {
            let i = fs.partition_point(|v| *v <= f).max(k0 + 1) - 1;
            // a frequency that went through 2 pi f is off in the last bit
            for k in [i, i + 1] {
                if (fs[k] - f).abs() <= 1e-14 * f {
                    out.copy_from_slice(self.net.at(k));
                    return;
                }
            }
            let wide = |b: &Below| fs[k0 + 1] >= 2.0 * fs[k0] && b.meets(fs[k0 + 1]);
            let curve = self.below.as_ref().filter(|_| self.own0);
            if i == k0 && curve.is_some_and(wide) {
                self.low(f, out);
                return;
            }
            // to the left of the first point: the curve, as far away as the second point
            let left = if i == k0 {
                let (a, b) = (fs[k0 + 1] - fs[k0], 0.5 * fs[k0]);
                let h = if a < b { a } else { b };
                curve.map(|_| fs[k0] - h)
            } else {
                Some(fs[i - 1])
            };
            let right = fs.get(i + 2).copied();
            let x4 = [left.unwrap_or(0.0), fs[i], fs[i + 1], right.unwrap_or(0.0)];
            let mut used = [0; 4];
            let mut xs = [0.0; 4];
            let mut n = 0;
            for k in stencil(left, fs[i], fs[i + 1], right) {
                (used[n], xs[n]) = (k, x4[k]);
                n += 1;
            }
            let mut outside = Vec::new();
            if i == k0 && used[0] == 0 {
                outside.resize(m, C64::new(0.0, 0.0));
                self.low(xs[0], &mut outside);
            }
            let l = weights(&xs[..n], f);
            out.fill(C64::new(0.0, 0.0));
            // one point after the other, so that the entries run on vectors
            for (l, &k) in l.iter().zip(&used[..n]) {
                let y = match k {
                    0 if i == k0 => &outside[..],
                    _ => self.net.at(i + k - 1),
                };
                for (o, y) in out.iter_mut().zip(y) {
                    o.re += l * y.re;
                    o.im += l * y.im;
                }
            }
            self.between.improve(&self.net, i - k0, f, out);
        }
    }

    /// Below the first point (up to the second one where the curve meets it).
    fn low(&self, f: f64, out: &mut [C64]) {
        if let Some(b) = &self.below {
            out.copy_from_slice(&b.s(f));
            if let Some(x) = &self.forms {
                x.improve(f, out);
            }
            return;
        }
        let k0 = first(&self.net);
        let t = f / self.net.f()[k0];
        for ((o, s), a) in out.iter_mut().zip(self.net.at(k0)).zip(&self.s0) {
            *o = C64::new(a + t * (s.re - a), t * s.im);
        }
    }

    /// How far S can be off between `lo` > 0 and the first point (relative to the largest `|S|` there
    /// if that is above 1), and the frequency. 0 if `lo` is not below the first point.
    pub fn doubt(&self, lo: f64) -> (f64, f64) {
        let (n, k) = (self.net.n(), first(&self.net));
        let (f, s) = (&self.net.f()[k..], &self.net.s()[k * n * n..]);
        let (d, at) = below::doubt(n, &self.end, f, s, lo);
        match &self.forms {
            // where a form holds its own error counts, seen with the first point left out
            Some(x) if x.below() && x.error < d => (x.error, at),
            _ => (d, at),
        }
    }

    /// The first frequency (Hz) with noise parameters that are not quite possible
    /// ([`Physical::Nearly`]).
    pub fn doubtful_noise(&self) -> Option<f64> {
        self.doubtful
    }

    /// The frequencies of the noise block; `None` without one.
    pub fn noise_band(&self) -> Option<(f64, f64)> {
        Some((self.noise.first()?.f, self.noise.last()?.f))
    }

    /// Correlation of the noise waves (W/Hz, [`crate::noise`]) at `f`, where S is `s`; from the
    /// noise block, whose first and last row hold outside its band. `None` without one.
    pub fn waves(&self, f: f64, s: &[C64]) -> Option<[C64; 4]> {
        let v = &self.noise;
        let i = v.partition_point(|p| p.f <= f);
        let (a, b, x) = if i == 0 {
            let p = v.first()?;
            (p.a, p.b, p.x)
        } else if i == v.len() {
            let p = v[i - 1];
            (p.a, p.b, p.x)
        } else {
            let (p, q) = (v[i - 1], v[i]);
            let t = (f - p.f) / (q.f - p.f);
            let mix = |a: f64, b: f64| a + t * (b - a);
            (
                mix(p.a, q.a),
                mix(p.b, q.b),
                C64::new(mix(p.x.re, q.x.re), mix(p.x.im, q.x.im)),
            )
        };
        Some(waves_from_input(s, a, b, x))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::NoisePoint;
    use crate::dense::{div, scale};
    use crate::noise::waves_from_parameters;

    const J: fn(f64) -> C64 = |x| C64::new(0.0, x);

    /// S of a series R + L between two 50 ohm ports.
    fn series(z: C64) -> [C64; 4] {
        let d = C64::new(z.re + 100.0, z.im);
        let (a, b) = (div(z, d), div(C64::new(100.0, 0.0), d));
        [a, b, b, a]
    }

    fn net(f: &[f64], z: impl Fn(f64) -> C64) -> NPort {
        let s = f.iter().flat_map(|&f| series(z(f))).collect();
        NPort::new(f.to_vec(), vec![50.0; 2], s).unwrap()
    }

    fn rl(f: f64) -> C64 {
        C64::new(2.0, std::f64::consts::TAU * f * 5e-9)
    }

    fn block(p: NPort, dc: Dc) -> (Block, DcValue, Quality) {
        let q = quality(&p).unwrap();
        let d = dc_value(&p, &dc, &q, false).unwrap();
        (Block::new(Arc::new(p), &d).unwrap(), d, q)
    }

    fn worst(b: &Block, from: f64, to: f64) -> f64 {
        let mut s = [C64::default(); 4];
        (0..=997)
            .map(|k| {
                let f = from + (to - from) * k as f64 / 997.0;
                b.s(f, &mut s);
                let e = s.iter().zip(series(rl(f))).map(|(a, b)| abs(sub(*a, b)));
                e.fold(0.0, fs_libm_max)
            })
            .fold(0.0, fs_libm_max)
    }
    fn fs_libm_max(a: f64, b: f64) -> f64 {
        if b > a { b } else { a }
    }

    #[test]
    fn follows_the_network_between_the_points() {
        let grid: Vec<f64> = (0..=200).map(|k| k as f64 * 25e6).collect();
        let (b, d, q) = block(net(&grid, rl), Dc::Data);
        assert_eq!(d.from, DcFrom::Row);
        assert!(worst(&b, 0.0, 5e9) < 2e-7, "{}", worst(&b, 0.0, 5e9));
        assert!(q.coarse < 1e-6 && q.sigma <= 1.0 + 1e-15);
        // at a point: the value of the file, bit by bit
        let mut s = [C64::default(); 4];
        b.s(grid[7], &mut s);
        assert_eq!(&s[..], b.net().at(7));
        // a grid that changes its step by 100
        let mut g: Vec<f64> = (0..20).map(|k| k as f64 * 1e6).collect();
        g.extend((1..40).map(|k| k as f64 * 1e8));
        let (b, ..) = block(net(&g, rl), Dc::Data);
        assert!(worst(&b, 0.0, 3.9e9) < 1e-4, "{}", worst(&b, 0.0, 3.9e9));
    }

    #[test]
    fn a_first_point_far_below_the_second() {
        // skin effect: S goes with the root of the frequency, not with its square
        let z = |f: f64| {
            let k = 3.0 * (f / 1e9).sqrt();
            C64::new(2.0 + k, std::f64::consts::TAU * f * 5e-9 + k)
        };
        for first in [1e3, 1e5, 4e6] {
            let mut f = vec![first];
            f.extend((1..100).map(|k| k as f64 * 1e8));
            let (b, ..) = block(net(&f, z), Dc::Data);
            let mut s = [C64::default(); 4];
            for k in 0..=100 {
                let f = first + (1e8 - first) * k as f64 / 100.0;
                b.s(f, &mut s);
                let e = s.iter().zip(series(z(f)));
                let e = e.map(|(a, b)| abs(sub(*a, b))).fold(0.0, fs_libm_max);
                assert!(e < 5e-3, "{e} at {f} Hz, first point {first} Hz");
            }
        }
    }

    #[test]
    fn dc_from_the_low_end_or_the_user() {
        let grid: Vec<f64> = (1..=100).map(|k| k as f64 * 1e6).collect();
        let (b, d, _) = block(net(&grid, rl), Dc::Data);
        assert_eq!(d.from, DcFrom::LowEnd);
        // 2 ohm in series
        assert!((d.s0[1] - 100.0 / 102.0).abs() < 1e-6, "{:?}", d.s0);
        assert!(worst(&b, 0.0, 1e8) < 1e-5);
        // dc= of the user changes nothing where the file has data
        let p = net(&grid, rl);
        let (b, ..) = block(p.clone(), Dc::Thru);
        let (c, ..) = block(p, Dc::Short);
        let (mut x, mut y) = ([C64::default(); 4], [C64::default(); 4]);
        for f in [1e6, 1.3e6, 1.9e6, 2.5e6] {
            b.s(f, &mut x);
            c.s(f, &mut y);
            assert_eq!(x, y, "{f}");
        }
        c.s(0.0, &mut y);
        assert_eq!((y[0].re, y[1].re), (-1.0, 0.0));
        // above the end: the last value
        let mut s = [C64::default(); 4];
        b.s(7e9, &mut s);
        assert_eq!(&s[..], b.net().at(99));

        // a capacitor in series is an open circuit
        let cap = |f: f64| J(-1.0 / (std::f64::consts::TAU * f * 1e-9));
        let p = net(&grid, cap);
        let q = quality(&p).unwrap();
        let d = dc_value(&p, &Dc::Data, &q, false).unwrap();
        assert_eq!(
            (d.from, &d.s0[..]),
            (DcFrom::LowEnd, &[1.0, 0.0, 0.0, 1.0][..])
        );
        let d = dc_value(&p, &Dc::Open, &q, false).unwrap();
        assert_eq!(
            (d.from, &d.s0[..]),
            (DcFrom::User, &[1.0, 0.0, 0.0, 1.0][..])
        );
        let e = dc_value(&p, &Dc::Values(vec![1.1, 0.0, 0.0, 1.0]), &q, false).unwrap_err();
        assert!(e.msg.contains("gain"), "{e}");
        // 1 uF from 1 MHz on, in series and to ground: flat within 0.002, but no short
        let big = |f: f64| J(-1.0 / (std::f64::consts::TAU * f * 1e-6));
        let shunt = |f: &f64| {
            let y = div(C64::new(25.0, 0.0), big(*f));
            let d = C64::new(1.0 + y.re, y.im);
            let (r, t) = (div(C64::new(-y.re, -y.im), d), div(C64::new(1.0, 0.0), d));
            [r, t, t, r]
        };
        let ground = NPort::new(
            grid.clone(),
            vec![50.0; 2],
            grid.iter().flat_map(shunt).collect(),
        );
        let ideal = [vec![1.0, 0.0, 0.0, 1.0], vec![0.0, 1.0, 1.0, 0.0]];
        for (p, want) in [net(&grid, big), ground.unwrap()].into_iter().zip(ideal) {
            // exact data: recognised
            let d = dc_value(&p, &Dc::Data, &quality(&p).unwrap(), false).unwrap();
            let e = d.s0.iter().zip(&want).map(|(a, b)| (a - b).abs());
            assert!(e.fold(0.0, fs_libm_max) < 1e-9, "{:?}", d.s0);
            // three digits: nothing left of it, and no short is made of it
            let round = |x: f64| (x * 1e3).round() / 1e3;
            let s = p.s().iter().map(|x| C64::new(round(x.re), round(x.im)));
            let p = NPort::new(p.f().to_vec(), vec![50.0; 2], s.collect()).unwrap();
            let d = dc_value(&p, &Dc::Data, &quality(&p).unwrap(), false).unwrap();
            assert!(matches!(d.from, DcFrom::Likely(_)), "{d:?}");
            let e = d.s0.iter().zip(&want).map(|(a, b)| (a - b).abs());
            assert!(e.fold(0.0, fs_libm_max) < 0.01, "{d:?}");
        }
        // less than an octave
        let p = net(&[5e9, 5.1e9, 5.2e9, 5.3e9], rl);
        let d = dc_value(&p, &Dc::Data, &quality(&p).unwrap(), false).unwrap();
        assert_eq!(d.from, DcFrom::Likely(Likely::Series));
        // the 2 ohm of the part, not its 157 ohm of reactance
        assert!((d.s0[1] - 100.0 / 102.0).abs() < 1e-6, "{:?}", d.s0);
    }

    #[test]
    fn gain_of_a_part_or_of_its_data() {
        // forward, backward transmission and gain at the points `at` of 20
        let class_of = |fwd: f64, back: f64, at: std::ops::Range<usize>| {
            let f: Vec<f64> = (1..=20).map(|k| k as f64 * 1e8).collect();
            let s = (0..20).flat_map(|k| {
                let g = if at.contains(&k) {
                    [back, fwd]
                } else {
                    [0.9, 0.9]
                };
                [0.0, g[0], g[1], 0.0].map(|x| C64::new(x, 0.0))
            });
            let p = NPort::new(f, vec![50.0; 2], s.collect()).unwrap();
            // the steps of this data are no noise
            let q = Quality {
                noise: 0.0,
                ..quality(&p).unwrap()
            };
            class(&p, &q)
        };
        for (fwd, back, at, active, word) in [
            (0.99, 0.1, 0..20, false, ""),
            (1.009, 1.009, 0..20, false, ""),
            (3.0, 0.05, 0..20, true, "two directions"),
            (3.0, 0.05, 0..3, true, "two directions"),
            (1.05, 0.0, 0..20, true, "two directions"),
            (1.02, 0.0, 0..20, false, "too little"),
            (1.05, 1.05, 0..20, false, "alike"),
            (1.6, 1.6, 0..3, false, "alike"),
            (1.6, 1.6, 0..20, true, "most of the band"),
        ] {
            let c = class_of(fwd, back, at.clone());
            assert_eq!(c.active, active, "{fwd} {back} {at:?} {c:?}");
            assert!(
                c.text.contains(word) && c.text.is_empty() == word.is_empty(),
                "{c:?}"
            );
        }
    }

    #[test]
    fn a_grid_that_misses_the_turns_is_found() {
        // line of 1 ns between two reflections r and -r
        let echo = |r: f64, step: f64| {
            let f: Vec<f64> = (0..=60).map(|k| k as f64 * step).collect();
            let one = C64::new(1.0, 0.0);
            let s = f.iter().flat_map(|f| {
                let a = -std::f64::consts::TAU * f * 1e-9;
                let t = C64::new(fs_libm::cos(a), fs_libm::sin(a));
                let twice = mul(t, t);
                let d = div(one, sub(one, scale(twice, r * r)));
                let g = mul(scale(sub(one, twice), r), d);
                let t = mul(scale(t, 1.0 - r * r), d);
                [g, t, t, g]
            });
            quality(&NPort::new(f.clone(), vec![50.0; 2], s.collect()).unwrap()).unwrap()
        };
        let line = |step: f64| echo(0.0, step);
        assert!(line(50e6).coarse < COARSE);
        // with fewer than 4 points per turn the echo turns by more than half a turn from point to point and
        // looks like one with another delay, below 2 the signal itself seems to turn the other way: no
        // form may believe that
        for r in [0.0, 0.3, 0.6] {
            for step in [260e6, 300e6, 400e6, 450e6, 500e6, 550e6, 600e6, 750e6] {
                let q = echo(r, step);
                assert!(q.coarse > COARSE, "{r} {step:e} {q:?}");
            }
        }
        // a resonance 6.4 MHz wide: the cubic is 0.6 off between the points with a grid of 10 MHz and
        // 0.041 with 2 MHz, the rational form is exact, and the estimate knows it
        for (step, most) in [(10e6, 1e-6), (2e6, 1e-9)] {
            let f: Vec<f64> = (0..400).map(|k| 1e9 + (k as f64 + 0.3) * step).collect();
            let z = |f: f64| J(250.0 * (f / 1.6e9 - 1.6e9 / f) * 100.0);
            let (b, _, q) = block(net(&f, z), Dc::Thru);
            let mut s = [C64::default(); 4];
            for k in 0..4000 {
                let at = 1.01e9 + 0.0997 * step * k as f64;
                let want = series(z(at));
                if at > 1.59e9 && at < 1.61e9 {
                    b.s(at, &mut s);
                    let e = s.iter().zip(want).map(|(a, b)| abs(sub(*a, b)));
                    let e = e.fold(0.0, fs_libm_max);
                    assert!(e < most, "{step:e} {at:e}: {e:e}");
                }
            }
            assert!(q.coarse < COARSE, "{q:?}");
        }
    }

    #[test]
    fn refuses_what_is_no_block() {
        let e = quality(&net(&[0.0, 1.0, 2.0, 3.0], rl)).unwrap_err();
        assert!(e.msg.contains("3 points"), "{e}");
        let mut s: Vec<C64> = (0..16).map(|_| C64::default()).collect();
        s[9].im = f64::NAN;
        let p = NPort::new(vec![1.0, 2.0, 3.0, 4.0], vec![50.0; 2], s).unwrap();
        let e = quality(&p).unwrap_err();
        assert!(e.msg.contains("S(1,2) at 3"), "{e}");
    }

    #[test]
    fn noise_between_the_rows() {
        let f = [1e9, 2e9, 3e9, 4e9];
        let point = |f, nfmin_db, g: (f64, f64), rn| NoisePoint {
            f,
            nfmin_db,
            gopt: C64::new(g.0, g.1),
            rn,
        };
        let rows = [
            point(1e9, 1.0, (0.3, 0.2), 12.0),
            point(3e9, 1.6, (0.1, -0.2), 9.0),
        ];
        let p = net(&f, rl).with_noise(rows.to_vec()).unwrap();
        let q = quality(&p).unwrap();
        let d = dc_value(&p, &Dc::Thru, &q, false).unwrap();
        let b = Block::new(Arc::new(p), &d).unwrap();
        let s = series(rl(1e9));
        for (at, r) in [
            (1e9, rows[0]),
            (0.5e9, rows[0]),
            (3e9, rows[1]),
            (9e9, rows[1]),
        ] {
            let want = waves_from_parameters(
                &s,
                fs_libm::pow(10.0, r.nfmin_db / 10.0),
                r.gopt,
                r.rn,
                50.0,
            );
            for (a, b) in b.waves(at, &s).unwrap().iter().zip(want) {
                assert!(abs(sub(*a, b)) < 1e-14 * abs(want[3]) + 1e-13 * abs(b));
            }
        }
        // Rn too small for the minimum
        let p = net(&f, rl)
            .with_noise(vec![point(1e9, 3.0, (0.3, 0.2), 0.1)])
            .unwrap();
        let e = Block::new(Arc::new(p), &d).unwrap_err();
        assert!(e.msg.contains("no real two-port"), "{e}");
    }
}

//! The delay form for the data of a long line: a two-port file, or a four-port file of two equal
//! coupled lines.
//!
//! The line is not given here, only its S parameters. If both ends are alike, even and odd part of
//! the data are the input impedances of the half line with an open and with a shorted middle:
//!
//! ```text
//! Ze = zc coth(gl/2),  Zo = zc tanh(gl/2)   =>   zc = sqrt(Ze Zo),  tanh(gl/2) = Zo / zc
//! ```
//!
//! (open and short circuit method of the textbooks, e.g. D. M. Pozar, "Microwave Engineering",
//! sec. 2.3 and 4.1). That gives the functions the fit of [`super`] needs, in the reference of the
//! line itself. Nothing is assumed about how `zc` and `gl` depend on the frequency; whether the
//! block really is a uniform line shows in the error of the finished model against the data.

use super::{
    Correction, DC_MARGIN, Data, MAX_FITS, MAX_ORDER, MAX_STATES, MAX_UNKNOWNS, Model, SHARED,
    SHORT, Unknowns, Weights, once, passive, unit,
};
use crate::dense::{Lu, ZERO, abs, add, div, finite, matmul, mul, scale, sub};
use crate::model::{DcSource, dc_text, hz, matrix, seconds};
use crate::ohms::{Spread, resistances, uncertain};
use crate::rational::{MIN_SAMPLES, noise_level};
use crate::{C64, NPort, convert};

/// The limit of the error never exceeds this many times `max_error`, whatever the noise.
const MOST: f64 = 3.0;

/// The model and what is known about it.
#[derive(Clone, Debug, PartialEq)]
pub struct FileModel {
    pub model: Model,
    /// Ports of the data (from 0) in the order of the model: one end, then the other.
    pub ports: Vec<usize>,
    pub report: FileReport,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FileReport {
    /// Largest error of a value against the data, its entry (row, column) and frequency (Hz).
    pub error: f64,
    pub error_at: (usize, usize),
    pub error_f: f64,
    /// The limit it was held against, and the usual one (they differ if the caller allows more).
    pub limit: f64,
    pub usual: f64,
    /// The first frequency (Hz) with an error above the usual limit.
    pub leaves: Option<f64>,
    /// Noise of the data (deviation of a real or imaginary part), the delay taken out.
    pub noise: f64,
    /// The error of a row at 0 Hz by the noise of the data.
    pub spread: Spread,
    /// Largest difference between values that are equal for a line with equal ends.
    pub unlike: f64,
    /// Per mode: impedance (ohm, middle of the upper half of the band), phase delay (s) and
    /// attenuation (Np) at the end of the band.
    pub modes: Vec<(f64, f64, f64)>,
    /// S(0) of the model, row by row in the order of the data, and its largest distance from the
    /// value asked for.
    pub s0: Vec<f64>,
    pub s0_change: f64,
    /// The resistance (ohm) from one end to the reference that the model adds at 0 Hz to a line without
    /// leakage, and the one it adds in series to a line without resistance; `None`: it adds none.
    pub leak: Option<(f64, f64)>,
    pub passivity: Correction,
    pub fits: usize,
    /// S(0) means more loss than the first points show: `(expected, seen)` in Np.
    pub dc_doubt: Option<(f64, f64)>,
    /// Band (Hz), number of points above 0 Hz, longest delay they can show.
    pub band: (f64, f64),
    pub points: usize,
    pub longest_delay: f64,
    pub z0: Vec<f64>,
}

/// Even and odd part of one mode in the common reference, and at 0 Hz.
struct Half {
    se: Vec<C64>,
    so: Vec<C64>,
    zero: (f64, f64),
}

/// One mode in its own reference.
struct Mode {
    zr: f64,
    se: Vec<C64>,
    so: Vec<C64>,
    zero: (f64, f64),
    gamma: Vec<C64>,
    h: Vec<C64>,
    /// How far an error of the data stays an error of `gamma` and `h`: 1 = as it is, 0 = lost.
    trust: Vec<f64>,
    delay: f64,
    phase_delay: f64,
    loss: f64,
    /// Loss (Np) at the first point, and the least one that goes with the values at 0 Hz.
    low: (f64, f64),
}

fn real(x: f64) -> C64 {
    C64::new(x, 0.0)
}

/// Principal root (real part >= 0).
fn root(x: C64) -> C64 {
    super::eig::sqrt(x)
}

fn median(mut x: Vec<f64>) -> Option<f64> {
    x.sort_by(f64::total_cmp);
    x.get(x.len() / 2).copied()
}

/// A reflection in the reference `r zr` as seen in the reference `zr`.
fn shift(s: C64, r: f64) -> C64 {
    div(
        add(real(r - 1.0), scale(s, r + 1.0)),
        add(real(r + 1.0), scale(s, r - 1.0)),
    )
}

/// Impedance, propagation and delay of a mode; `r0` = the reference of the data. `Err` = why it is
/// no line with a delay. `S(0)` of the mode keeps the distance `margin` to 1.
fn identify(w: &[f64], q: &Half, r0: f64, margin: f64) -> Result<Mode, String> {
    let kk = w.len();
    let one = real(1.0);
    let mut zc = Vec::with_capacity(kk);
    let mut h = Vec::with_capacity(kk);
    let mut trust = Vec::with_capacity(kk);
    for (e, o) in q.se.iter().zip(&q.so) {
        // zc^2 = Ze Zo, tanh^2 = Zo / Ze, with Z = (1 + S) / (1 - S)
        let (ep, em) = (add(one, *e), sub(one, *e));
        let (op, om) = (add(one, *o), sub(one, *o));
        let z = root(div(mul(ep, op), mul(em, om)));
        let t = div(div(op, om), z);
        let v = div(sub(one, t), add(one, t));
        let known = abs(sub(one, mul(v, v)));
        if finite(z) && finite(v) && known.is_finite() {
            zc.push(scale(z, r0));
            h.push(v);
            trust.push(if known > 1.0 { 1.0 } else { known });
        } else {
            zc.push(real(r0));
            h.push(ZERO);
            trust.push(0.0);
        }
    }
    let upper: Vec<usize> = (kk / 2..kk).collect();
    let take = |least: f64| {
        let k = upper.iter().filter(|k| trust[**k] >= least);
        median(k.map(|k| zc[*k].re).collect())
    };
    // where the line is a multiple of half a wave, the data does not show its impedance
    let zr = take(0.3).or_else(|| take(0.0)).unwrap_or(0.0);
    if !(zr > 1e-3 * r0 && zr < 1e3 * r0) {
        return Err(format!("its impedance would be {zr:.3e} ohm"));
    }
    // the phase from point to point; whole turns before the first point from the slope there
    let mut phase = Vec::with_capacity(kk);
    let mut now = 0.0;
    for k in 0..kk {
        let v = if k == 0 {
            h[0]
        } else {
            mul(h[k], crate::dense::conj(h[k - 1]))
        };
        now -= fs_libm::atan2(v.im, v.re);
        phase.push(now);
    }
    let near = if kk > 8 { 8 } else { kk - 1 };
    let slope = (phase[near] - phase[0]) / (w[near] - w[0]);
    let turn = std::f64::consts::TAU;
    let skipped = ((slope * w[0] - phase[0]) / turn).round() * turn;
    let last = w[kk - 1];
    let mut least = f64::INFINITY;
    for &k in &upper {
        let t = (phase[k] + skipped) / w[k];
        if t < least {
            least = t;
        }
    }
    // the lag that belongs to the loss is no delay
    let tail: Vec<f64> = (kk - 1 - kk / 16..kk)
        .map(|k| -fs_libm::log(abs(h[k])))
        .collect();
    let loss = median(tail).unwrap_or(f64::NAN);
    let lag = if loss > 0.0 { loss / last } else { 0.0 };
    let delay = least - lag;
    if delay * last <= -SHORT {
        let widest = (w.windows(2)).fold(
            0.0,
            |a: f64, q| if q[1] - q[0] > a { q[1] - q[0] } else { a },
        );
        return Err(format!(
            "its phase runs backwards; delays above {} cannot be told on this grid",
            seconds(std::f64::consts::PI / widest)
        ));
    }
    if !(delay * last >= SHORT) {
        return Err("it shows no delay".into());
    }
    let r = r0 / zr;
    // the resistance and the conductance at 0 Hz are the smallest ones a line has; with them and
    // the delay, gl = sqrt((R l / zc + j w T) (G l zc + j w T)) at the first point
    let low = {
        let part = |x: f64| if x > 0.0 { 2.0 * x } else { 0.0 };
        let e0 = shift(real(q.zero.0), r).re;
        let o0 = shift(real(q.zero.1), r).re;
        let series = part((1.0 + o0) / (1.0 - o0));
        let shunt = part((1.0 - e0) / (1.0 + e0));
        let wt = w[0] * delay;
        let gl = root(mul(C64::new(series, wt), C64::new(shunt, wt)));
        (-fs_libm::log(abs(h[0])), gl.re)
    };
    let gamma = zc
        .iter()
        .map(|z| div(sub(*z, real(zr)), add(*z, real(zr))))
        .collect();
    let limit = 1.0 - margin;
    let inside = |s: f64| {
        let v = shift(real(s), r).re;
        if v > limit {
            limit
        } else if v < -limit {
            -limit
        } else {
            v
        }
    };
    Ok(Mode {
        zr,
        se: q.se.iter().map(|s| shift(*s, r)).collect(),
        so: q.so.iter().map(|s| shift(*s, r)).collect(),
        zero: (inside(q.zero.0), inside(q.zero.1)),
        gamma,
        h,
        trust,
        delay,
        phase_delay: (phase[kk - 1] + skipped) / last,
        loss,
        low,
    })
}

/// Even and odd part of the ends of `m` in the common reference `r0` of all ports.
fn seen(m: &Model, w: f64, r0: f64) -> Option<(Vec<C64>, Vec<C64>)> {
    let n = m.n;
    let (e, o) = m.ends(w);
    // v = X (a + b), i = Y (a - b) with the waves a, b of the reference r0
    let k = r0.sqrt();
    let mut plus = vec![ZERO; n * n];
    let mut minus = vec![ZERO; n * n];
    for i in 0..n {
        for j in 0..n {
            let (x, y) = (k * m.w_inv[i * n + j], m.w[j * n + i] / k);
            plus[i * n + j] = real(x + y);
            minus[i * n + j] = real(x - y);
        }
    }
    let port = |s: &[C64]| -> Option<Vec<C64>> {
        let a = matmul(n, s, &minus);
        let b = matmul(n, s, &plus);
        let a: Vec<C64> = plus.iter().zip(a).map(|(p, a)| sub(*p, a)).collect();
        let b: Vec<C64> = b.into_iter().zip(&minus).map(|(b, m)| sub(b, *m)).collect();
        Some(Lu::new(n, &a)?.solve(&b))
    };
    Some((port(&e)?, port(&o)?))
}

/// See [`FileModel::eval`].
pub(crate) fn eval(m: &Model, ports: &[usize], w: f64, r0: f64) -> Vec<C64> {
    let n = m.n;
    let p = 2 * n;
    let mut s = vec![C64::new(f64::NAN, f64::NAN); p * p];
    if let Some((e, o)) = seen(m, w, r0) {
        for i in 0..p {
            for j in 0..p {
                let q = (i % n) * n + j % n;
                let same = (i < n) == (j < n);
                let v = if same {
                    add(e[q], o[q])
                } else {
                    sub(e[q], o[q])
                };
                s[ports[i] * p + ports[j]] = scale(v, 0.5);
            }
        }
    }
    s
}

impl FileModel {
    /// S of the model, ports as in the data, all with the reference `r0`; NaN where there is none.
    pub fn eval(&self, w: f64, r0: f64) -> Vec<C64> {
        eval(&self.model, &self.ports, w, r0)
    }

    /// Order of P, and of every A and C.
    pub fn orders(&self) -> (usize, Vec<usize>, Vec<usize>) {
        let o = |f: &[crate::rational::Rational]| f.iter().map(|r| r.order()).collect();
        (self.model.p.order(), o(&self.model.a), o(&self.model.c))
    }
}

/// The pairs of entries of S that a line with equal ends has equal, for the port order `ports`:
/// the number of the class of the entry `(i, j)`.
fn class(ports: &[usize], i: usize, j: usize) -> usize {
    let at = |p: usize| ports.iter().position(|q| *q == p).unwrap_or(0);
    let n = ports.len() / 2;
    let (i, j) = (at(i), at(j));
    // 0 reflection, 1 the other conductor of this end, 2 through, 3 the other conductor there
    usize::from(i % n != j % n) + 2 * usize::from((i < n) != (j < n))
}

/// Data of a file: `s[k * p * p + ..]` in one common reference.
struct Table<'a> {
    p: usize,
    w: Vec<f64>,
    s: Vec<C64>,
    s0: Vec<f64>,
    r0: f64,
    /// The references of the data, and `s` and `s0` with them, as in the file.
    z0: &'a [f64],
    own: &'a [C64],
    own0: &'a [f64],
}

impl Table<'_> {
    /// A matrix of the common reference in those of the data. The two differ by a function that is not
    /// linear, so an error that is small in one can be large in the other (4e-3 and 4e-2).
    fn as_given(&self, s: Vec<C64>) -> Vec<C64> {
        if self.z0.iter().all(|z| *z == self.r0) {
            return s;
        }
        convert::renormalize_matrix(&s, None, &vec![self.r0; self.p], self.z0).0
    }
}

/// The mean of every class of entries, and the largest distance of an entry from its mean.
fn classes(t: &Table, ports: &[usize]) -> (Vec<[C64; 4]>, [f64; 4], (f64, f64)) {
    let p = t.p;
    let of: Vec<usize> = (0..p * p).map(|e| class(ports, e / p, e % p)).collect();
    // as many entries in every class that exists
    let count = if p == 2 { 2.0 } else { 4.0 };
    let mut far = (0.0, 0.0);
    let means = (t.w.iter().zip(t.s.chunks(p * p)))
        .map(|(w, s)| {
            let mut c = [ZERO; 4];
            for (v, q) in s.iter().zip(&of) {
                c[*q] = add(c[*q], *v);
            }
            let c = c.map(|v| scale(v, 1.0 / count));
            for (v, q) in s.iter().zip(&of) {
                let d = abs(sub(*v, c[*q]));
                if d > far.0 {
                    far = (d, *w);
                }
            }
            c
        })
        .collect();
    let mut zero = [0.0; 4];
    for (v, q) in t.s0.iter().zip(&of) {
        zero[*q] += v / count;
    }
    (means, zero, far)
}

/// The square root of the share of every point of the logarithmic axis, with a mean square of 1. On
/// the usual linear grid the few low points, where skin effect changes S fastest, would else count
/// nothing against the many high ones.
fn density(w: &[f64]) -> Vec<f64> {
    let last = w.len() - 1;
    let share = |k: usize| {
        let a = w[k.saturating_sub(1)];
        let b = w[if k < last { k + 1 } else { last }];
        let sides = if k == 0 || k == last { 1.0 } else { 2.0 };
        (b - a) / (sides * w[k])
    };
    let v: Vec<f64> = (0..=last).map(share).collect();
    let mean = v.iter().sum::<f64>() / v.len() as f64;
    v.into_iter().map(|x| (x / mean).sqrt()).collect()
}

/// The fit for one order of the ports. A line without loss at 0 Hz stays without loss there; only
/// if no passive model comes out of that, `S(0)` keeps [`DC_MARGIN`] to 1, which is a leakage
/// ([`FileReport::leak`]).
fn attempt(t: &Table, ports: Vec<usize>, limits: [f64; 3]) -> Result<FileModel, String> {
    let exact = attempt_with(t, ports.clone(), limits, 0.0)?;
    let edge = |m: &FileModel| {
        let (e, o) = m.model.ends(0.0);
        let near = |s: &[C64]| crate::dense::largest_singular_value(m.model.n, s) > 1.0 - DC_MARGIN;
        near(&e) || near(&o)
    };
    if exact.fault().is_none() || !edge(&exact) {
        return Ok(exact);
    }
    match attempt_with(t, ports, limits, DC_MARGIN) {
        Ok(m) if m.fault().is_none() => Ok(m),
        _ => Ok(exact),
    }
}

/// [`attempt`] with a given distance of `S(0)` to 1; `limits` = target, `max_error`, `allow`.
fn attempt_with(
    t: &Table,
    ports: Vec<usize>,
    [target, max_error, allow]: [f64; 3],
    margin: f64,
) -> Result<FileModel, String> {
    let n = t.p / 2;
    let kk = t.w.len();
    let (mean, zero, unlike) = classes(t, &ports);
    let modes = (0..n)
        .map(|m| {
            // conductors in phase, conductors against each other
            let sign = if m == 0 { 1.0 } else { -1.0 };
            let part = |c: &[C64; 4], s: f64| {
                let near = add(c[0], scale(c[1], sign));
                let far = add(c[2], scale(c[3], sign));
                add(near, scale(far, s))
            };
            let dc = |s: f64| zero[0] + sign * zero[1] + s * (zero[2] + sign * zero[3]);
            let half = Half {
                se: mean.iter().map(|c| part(c, 1.0)).collect(),
                so: mean.iter().map(|c| part(c, -1.0)).collect(),
                zero: (dc(1.0), dc(-1.0)),
            };
            identify(&t.w, &half, t.r0, margin)
        })
        .collect::<Result<Vec<Mode>, String>>()?;
    // the noise is seen best on the wave that went through, without its delay
    let mut through = Vec::with_capacity(kk * n);
    for (k, w) in t.w.iter().enumerate() {
        for m in &modes {
            let v = scale(sub(m.se[k], m.so[k]), 0.5);
            through.push(mul(v, unit(w * m.delay)));
        }
    }
    let noise = noise_level(&t.w, &through);
    // echoes between pads look like noise too: they must not buy a bad fit its limit
    let limit = max_error + 6.0 * noise;
    let usual = if limit < MOST * max_error {
        limit
    } else {
        MOST * max_error
    };
    let limit = if allow > usual { allow } else { usual };
    if !(unlike.0 <= limit) {
        return Err(format!(
            "its two ends{} are not alike: values that must be equal are {:.1e} off their mean at {}",
            if n > 1 { " or its two conductors" } else { "" },
            unlike.0,
            hz(unlike.1 / std::f64::consts::TAU)
        ));
    }

    let last = t.w[kk - 1];
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|a, b| modes[*a].delay.total_cmp(&modes[*b].delay).then(a.cmp(b)));
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for j in order {
        match groups.last_mut() {
            Some(g) if (modes[j].delay - modes[g[0]].delay) * last < SHARED => g.push(j),
            _ => groups.push(vec![j]),
        }
    }
    let diagonal = |f: &dyn Fn(usize) -> C64| {
        let mut m = vec![ZERO; n * n];
        for j in 0..n {
            m[j * n + j] = f(j);
        }
        m
    };
    let flat = |f: &dyn Fn(&Mode) -> f64| -> Vec<f64> {
        let m = diagonal(&|j| real(f(&modes[j])));
        m.into_iter().map(|v| v.re).collect()
    };
    let mut trust = vec![1.0; kk * n * n];
    for k in 0..kk {
        for (j, m) in modes.iter().enumerate() {
            trust[k * n * n + j * (n + 1)] = m.trust[k];
        }
    }
    let delays: Vec<f64> = groups.iter().map(|g| modes[g[0]].delay).collect();
    let data = Data {
        n,
        w: t.w.clone(),
        se: (0..kk).map(|k| diagonal(&|j| modes[j].se[k])).collect(),
        so: (0..kk).map(|k| diagonal(&|j| modes[j].so[k])).collect(),
        se0: flat(&|m| m.zero.0),
        so0: flat(&|m| m.zero.1),
        short: false,
        gamma: (0..kk).map(|k| diagonal(&|j| modes[j].gamma[k])).collect(),
        h: (groups.iter().zip(&delays))
            .map(|(g, d)| {
                (0..kk)
                    .map(|k| {
                        diagonal(&|j| {
                            if g.contains(&j) {
                                mul(modes[j].h[k], unit(t.w[k] * d))
                            } else {
                                ZERO
                            }
                        })
                    })
                    .collect()
            })
            .collect(),
        delays,
        members: Vec::new(),
        weights: Some(Weights {
            trust,
            density: density(&t.w),
        }),
        // the first point of a file is no corner far below the line: poles may be needed there
        lowest: t.w[0],
        // more poles than the points can hold would only follow them, not the line
        max_order: if kk / 4 < MAX_ORDER {
            kk / 4
        } else {
            MAX_ORDER
        },
    };
    let mut dc_doubt = None;
    for m in &modes {
        let (seen, least) = m.low;
        // noise of the data is seen in H larger by 1 / trust
        if least > 1.1 * seen + 0.01 + 6.0 * noise / m.trust[0] && dc_doubt.is_none() {
            dc_doubt = Some((least, seen));
        }
    }
    // V = W v: the modes in phase and against each other, each in its own reference
    let u = if n == 1 { 1.0 } else { 0.5f64.sqrt() };
    let (mut w, mut w_inv) = (vec![0.0; n * n], vec![0.0; n * n]);
    for i in 0..n {
        for (j, m) in modes.iter().enumerate() {
            let v = if i == 1 && j == 1 { -u } else { u };
            let z = m.zr.sqrt();
            w[i * n + j] = v * z;
            w_inv[j * n + i] = v / z;
        }
    }

    let turn = std::f64::consts::TAU;
    let mut widest = 0.0;
    for q in t.w.windows(2) {
        if q[1] - q[0] > widest {
            widest = q[1] - q[0];
        }
    }
    let mut best: Option<FileModel> = None;
    let mut goal = target;
    for fits in 1..=MAX_FITS {
        let Some(plain) = once(&data, (&w, &w_inv), goal) else {
            break;
        };
        let states = plain.states() * n;
        if states > MAX_STATES || Unknowns::new(&plain).len() * n > MAX_UNKNOWNS {
            break;
        }
        let made = |model: Model, passivity: Correction| {
            let mut m = FileModel {
                model,
                ports: ports.clone(),
                report: FileReport {
                    error: 0.0,
                    error_at: (0, 0),
                    error_f: 0.0,
                    limit,
                    usual,
                    leaves: None,
                    noise,
                    spread: Spread::default(),
                    unlike: unlike.0,
                    modes: (modes.iter())
                        .map(|m| (m.zr, m.phase_delay, m.loss))
                        .collect(),
                    s0: Vec::new(),
                    s0_change: 0.0,
                    // (1 + s) / (1 - s) = 2 / margin per half line, both halves together
                    leak: (margin > 0.0).then(|| (modes[0].zr / margin, modes[0].zr * margin)),
                    passivity,
                    fits,
                    dc_doubt,
                    band: (t.w[0] / turn, last / turn),
                    points: kk,
                    longest_delay: 0.5 * turn / widest,
                    z0: t.z0.to_vec(),
                },
            };
            m.measure(t);
            m
        };
        let nothing = Correction {
            before: 0.0,
            after: 0.0,
            rounds: 0,
            passive: false,
        };
        let before = made(plain.clone(), nothing.clone()).report.error;
        // far off the data there is nothing to correct
        let (m, passivity) = if before <= 10.0 * limit {
            passive::enforce(&data, plain, false)
        } else {
            (plain, nothing)
        };
        let m = made(m, passivity);
        let (error, c) = (m.report.error, &m.report.passivity);
        let costly = c.rounds > 0 && !(c.passive && (error <= 3.0 * before || error <= target));
        let better = best.as_ref().is_none_or(|b| {
            let old = &b.report;
            (c.passive && !old.passivity.passive)
                || (c.passive == old.passivity.passive && error < old.error)
        });
        if better {
            best = Some(m);
        }
        if !costly {
            break;
        }
        goal *= 0.25;
    }
    best.ok_or_else(|| "its fit failed".into())
}

impl FileModel {
    /// Fills in the errors against the data and S(0), all with the references of the data.
    fn measure(&mut self, t: &Table) {
        let p = t.p;
        let mut top = (0.0, 0, 0.0);
        let mut leaves = None;
        for (w, s) in t.w.iter().zip(t.own.chunks(p * p)) {
            for (e, (a, b)) in t.as_given(self.eval(*w, t.r0)).iter().zip(s).enumerate() {
                let d = abs(sub(*a, *b));
                if leaves.is_none() && !(d <= self.report.usual) {
                    leaves = Some(w / std::f64::consts::TAU);
                }
                if d > top.0 || (d.is_nan() && !f64::is_nan(top.0)) {
                    top = (d, e, *w);
                }
            }
        }
        let s0 = t.as_given(self.eval(0.0, t.r0));
        let s0: Vec<f64> = s0.iter().map(|v| v.re).collect();
        let mut change = 0.0;
        for (a, b) in s0.iter().zip(t.own0) {
            let d = (a - b).abs();
            if d > change || d.is_nan() {
                change = d;
            }
        }
        let r = &mut self.report;
        r.leaves = leaves;
        r.error = top.0;
        r.error_at = (top.1 / p, top.1 % p);
        r.error_f = top.2 / std::f64::consts::TAU;
        r.s0 = s0;
        r.s0_change = change;
    }

    /// The first limit the model misses.
    fn reason(&self) -> Option<String> {
        let r = &self.report;
        // written so that NaN is a fault
        if !(r.error <= r.limit) {
            let (i, j) = r.error_at;
            return Some(format!(
                "it does not follow the law of a uniform line: error {:.1e} at S{}{}{}, {} (limit {:.1e})",
                r.error,
                i + 1,
                if i > 8 || j > 8 { "," } else { "" },
                j + 1,
                hz(r.error_f),
                r.limit
            ));
        }
        if !(r.s0_change <= r.usual) {
            return Some(format!(
                "S(0) differs by {:.1e} from that of a line with equal ends",
                r.s0_change
            ));
        }
        if !r.passivity.passive {
            return Some(format!(
                "its model is not passive (singular value {:.6})",
                r.passivity.after
            ));
        }
        None
    }
}

/// The delay form of the data of a line, `s0` = S(0) in the references of the data. `target`:
/// error the fit aims at, `max_error`: limit for a single value (noise is added to it); `allow`: if
/// larger, this one instead, with a warning ([`FileModel::warnings`]); S(0) keeps `max_error`. `Err` = why
/// the data is no line this form can describe.
///
/// Two ports, or four ports of two equal conductors; which ports belong together is found from the
/// data.
pub fn fit_file(
    net: &NPort,
    s0: &[f64],
    target: f64,
    max_error: f64,
    allow: f64,
) -> Result<FileModel, String> {
    let p = net.n();
    if p != 2 && p != 4 {
        return Err(format!(
            "it has {p} ports (only 2, or 4 of two equal conductors)"
        ));
    }
    let r = net.z0();
    let r0 = r[0];
    let common = vec![r0; p];
    let turn = |m: &[C64]| convert::renormalize_matrix(m, None, r, &common).0;
    let start = usize::from(net.f().first() == Some(&0.0));
    let kk = net.f().len();
    if kk - start < 4 * MIN_SAMPLES {
        return Err(format!("{} points are too few", kk - start));
    }
    let mut s = Vec::with_capacity((kk - start) * p * p);
    for k in start..kk {
        s.extend(turn(net.at(k)));
    }
    let zero: Vec<C64> = s0.iter().map(|v| real(*v)).collect();
    let t = Table {
        p,
        w: (net.f()[start..].iter())
            .map(|f| std::f64::consts::TAU * f)
            .collect(),
        s,
        s0: turn(&zero).into_iter().map(|v| v.re).collect(),
        r0,
        z0: r,
        own: &net.s()[start * p * p..],
        own0: s0,
    };
    let limits = [target, max_error, allow];
    let done = |mut m: FileModel| {
        m.report.spread = Spread::of_row(net);
        m
    };
    if p == 2 {
        let m = attempt(&t, vec![0, 1], limits)?;
        return match m.fault() {
            Some(why) => Err(why),
            None => Ok(done(m)),
        };
    }
    // the far end of port 1 passes most at 0 Hz; both ways to place the other two are tried
    let mut to = 1;
    for j in 2..4 {
        if t.s0[j].abs() > t.s0[to].abs() {
            to = j;
        }
    }
    let rest: Vec<usize> = (1..4).filter(|j| *j != to).collect();
    let tries = [
        attempt(&t, vec![0, rest[0], to, rest[1]], limits),
        attempt(&t, vec![0, rest[1], to, rest[0]], limits),
    ];
    let mut good: Option<FileModel> = None;
    let mut closest: Option<(f64, String)> = None;
    for m in tries {
        let (error, why) = match m {
            Ok(m) => match m.fault() {
                None => {
                    if good
                        .as_ref()
                        .is_none_or(|g| m.report.error < g.report.error)
                    {
                        good = Some(m);
                    }
                    continue;
                }
                Some(why) => (m.report.error, why),
            },
            Err(why) => (f64::INFINITY, why),
        };
        if closest.as_ref().is_none_or(|c| error < c.0) {
            closest = Some((error, why));
        }
    }
    good.map(done)
        .ok_or_else(|| closest.map_or_else(String::new, |c| c.1))
}

impl FileModel {
    /// The lines that are always printed for a model, as [`crate::model::Report::log`].
    pub fn log(&self, from: DcSource) -> Vec<String> {
        let r = &self.report;
        let (p, a, c) = self.orders();
        let list = |x: &[usize]| {
            let x: Vec<String> = x.iter().map(usize::to_string).collect();
            x.join(",")
        };
        let modes: Vec<String> = (r.modes.iter())
            .map(|(z, t, loss)| {
                let db = loss * 20.0 / std::f64::consts::LN_10;
                format!("{}, {z:.1} ohm, {db:.2} dB", seconds(*t))
            })
            .collect();
        let (mut text, mut ends) = (modes[0].clone(), String::new());
        if let Some(second) = modes.get(1) {
            text = format!("in phase {text}; opposed {second}");
            let q: Vec<usize> = self.ports.iter().map(|p| p + 1).collect();
            ends = format!(
                "; ports {} {} at one end, {} {} at the other",
                q[0], q[1], q[2], q[3]
            );
        }
        let (i, j) = (r.error_at.0 + 1, r.error_at.1 + 1);
        let s0 = matrix(&r.s0, 2 * self.model.n);
        let leak = r.leak.map_or_else(String::new, |(g, r)| {
            format!(
                "; no passive model without loss at 0 Hz: a line without loss there gets {} to ground and \
                 {} in series",
                crate::model::ohm(g),
                crate::model::ohm(r)
            )
        });
        vec![
            format!(
                "uniform line with a real delay: {text} at {}{ends}",
                hz(r.band.1)
            ),
            format!(
                "order {p}/{}/{}, error against the file {:.1e} (max, S{i}{j} at {}), noise of the data {:.1e}",
                list(&a),
                list(&c),
                r.error,
                hz(r.error_f),
                r.noise
            ),
            format!(
                "largest singular value {:.6} before and {:.6} after the correction",
                r.passivity.before, r.passivity.after
            ),
            format!(
                "DC {}: S(0) = {s0}; {}{leak}",
                dc_text(from),
                resistances(&r.s0, &r.z0, &self.spread(from))
            ),
            format!(
                "band {} to {}, {} points; delays above {} cannot be told from shorter ones on this grid",
                hz(r.band.0),
                hz(r.band.1),
                r.points,
                seconds(r.longest_delay)
            ),
        ]
    }

    /// The error of S(0) by the noise of the data.
    fn spread(&self, from: DcSource) -> Spread {
        match from {
            DcSource::Data => self.report.spread.clone(),
            _ => Spread::default(),
        }
    }

    /// Small resistances at 0 Hz that the noise hides ([`uncertain`]).
    pub fn hidden(&self, from: DcSource) -> Option<String> {
        uncertain(&self.report.s0, &self.report.z0, &self.spread(from))
    }

    /// What is worth a warning.
    pub fn warnings(&self) -> Vec<String> {
        let r = &self.report;
        let (i, j) = (r.error_at.0 + 1, r.error_at.1 + 1);
        let off = r.leaves.map(|f| {
            format!(
                "the model misses the data by up to {:.1e} at S{i}{j}, {}; it leaves the data from {} on \
                 (above the usual {:.1e}; more exact: a file with more points or less noise)",
                r.error,
                hz(r.error_f),
                hz(f),
                r.usual
            )
        });
        off.into_iter().chain(self.doubt()).collect()
    }

    fn doubt(&self) -> Option<String> {
        let (least, seen) = self.report.dc_doubt?;
        Some(format!(
            "the value at 0 Hz means a loss of at least {least:.2e} Np at {}, the data shows {seen:.2e}; check that value",
            hz(self.report.band.0)
        ))
    }

    /// Why the model must not be used; a value at 0 Hz that does not fit may be the cause.
    fn fault(&self) -> Option<String> {
        let why = self.reason()?;
        Some(match self.doubt() {
            Some(doubt) => format!("{why}; {doubt}"),
            None => why,
        })
    }
}

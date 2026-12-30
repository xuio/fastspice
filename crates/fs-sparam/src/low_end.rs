//! S at 0 Hz from the low end of the data, when the file has no row there.
//!
//! A network matrix that is regular at 0 Hz has an even real and an odd imaginary part in the
//! frequency (it is real for real signals). From the first point `f1` and the first `f2 >= 2 f1`, with
//! `r = f2/f1`, `Re X(0) = Re X1 - (Re X2 - Re X1) / (r^2 - 1)`, and `Im X1 - Im X2 / r` must be 0.
//! Not every matrix of a part is regular: a series capacitor has no Z at 0 Hz, and its S turns from
//! a short to an open below the first point if it is large. But its Y is regular (`j w C`), and that
//! of a shunt capacitor is the conductance in H. So S, Y, Z and (two ports) H are all continued, and
//! the data decides:
//!
//! * the **error** of a form is measured: the largest change of `S(0)` when the same continuation
//!   starts at twice the frequency (`f2` and the first `f4 >= 2 f2`), or when the rest of the
//!   imaginary part is kept. The true error is smaller, because the first terms left out grow like
//!   the fourth power of the frequency;
//! * a form is out if an imaginary part still **grows** towards 0 Hz and that moves S by more than
//!   [`RISING`] (plus the noise, unless it grows over all three points);
//! * a form other than S with an entry above `1 / RISING` times the reference impedance (or its
//!   inverse) at the first point is out: S hardly depends on such an entry any more, so neither its
//!   growth nor its error can be seen;
//! * the form with the smallest error counts. Another one within the limit that leads to a different
//!   `S(0)` makes the result undecided.
//!
//! S hardly shows the growth of a small quantity: 10 uF in series with 5 mohm is a short to ground at 10 MHz
//! up to 6e-5. The caller therefore asks the small impedances and admittances themselves
//! ([`turning`](crate::small::turning)) and corrects the value ([`turned`]).
//!
//! A conductance at 0 Hz below the measured error is no conductance: a capacitor is then an open
//! circuit, not a leak of some kiloohm made of rounding.

use crate::C64;
use crate::block::{FLAT, GROWTH, RISING};
use crate::convert::{Kind, renormalize_matrix, s_to_h, s_to_y, s_to_z, to_s};
use crate::dense::{ONE, ZERO, abs, conj, div, finite, mul, sub, svd};
use crate::small::{CERTAIN, Turning};

/// Between which two ideal cases a value of [`likely`] was chosen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Likely {
    /// The part between the ports acts as a capacitor: open.
    SeriesCapacitor,
    /// The part to ground acts as a capacitor: no current into it.
    ShuntCapacitor,
    /// The part between the ports conducts: its resistance, continued.
    Series,
    /// The part to ground conducts: its resistance, continued.
    Shunt,
    /// The same decision for every eigenmode of a reciprocal network ([`modes`]).
    Modes,
    /// A small impedance in the data has a capacitor in series, or a small admittance an inductor in
    /// parallel ([`turned`]).
    Turned,
    /// The form of [`low_end`] with the smallest error.
    Form,
    /// The real part at the lowest point.
    Lowest,
}

/// Distance from `S11 + S21 = 1` (part in series) or `S21 - S11 = 1` (part to ground) up to which a
/// two-port is a single part.
const SINGLE: f64 = 0.02;
/// [`modes`]: largest `|Sij - Sji|` of a reciprocal network.
const SKEW: f64 = 0.1;
/// A conductance (times the reference resistance) counts from [`CERTAIN`] deviations of the data on, above the
/// measured error; the limit is between these two, 17 and 0.5 Mohm at 50 ohm.
const LEAK: [f64; 2] = [3e-6, 1e-4];
/// [`turned`]: `v^T S(0) v` this near to its value is right.
const TURNED: f64 = 0.02;
/// A form with a larger error says less than the lowest point itself.
const VAGUE: f64 = 0.3;

/// Largest measured error of `S(0)` that is accepted.
pub const ERROR: f64 = 0.01;

/// `S(0)`, row by row, and its measured error.
#[derive(Clone, Debug, PartialEq)]
pub struct LowEnd {
    pub s0: Vec<f64>,
    pub error: f64,
}

/// Why there is no value.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum No {
    /// The smallest measured error.
    Error(f64),
    /// Two forms lead to values that differ by this.
    Undecided(f64),
}

fn distance(a: &[C64], b: &[C64]) -> f64 {
    let mut d = 0.0;
    for (a, b) in a.iter().zip(b) {
        let v = abs(sub(*a, *b));
        if !(v <= d) {
            d = v;
        }
    }
    d
}

fn real(x: &[C64]) -> Vec<C64> {
    x.iter().map(|x| C64::new(x.re, 0.0)).collect()
}

/// Real part at 0, and the rest of the imaginary part at `a`; `r` = ratio of the frequencies.
fn continued(a: &[C64], b: &[C64], r: f64) -> Vec<C64> {
    (a.iter().zip(b))
        .map(|(a, b)| C64::new(a.re - (b.re - a.re) / (r * r - 1.0), a.im - b.im / r))
        .collect()
}

/// No singular value above 1.
fn clipped(n: usize, s: Vec<C64>) -> Option<Vec<C64>> {
    let d = svd(n, &s)?;
    if !d.s.iter().any(|x| *x > 1.0) {
        return Some(s);
    }
    let mut out = vec![ZERO; n * n];
    for (q, v) in d.s.iter().enumerate() {
        let k = if *v > 1.0 { 1.0 } else { *v };
        for i in 0..n {
            for j in 0..n {
                let x = mul(d.u[q * n + i], conj(d.v[q * n + j]));
                out[i * n + j].re += k * x.re;
                out[i * n + j].im += k * x.im;
            }
        }
    }
    Some(out)
}

/// `f` = three frequencies, each at least twice the one before; `s` = S there. `noise`: change of S
/// that means nothing. `passive`: the result gets no gain.
pub fn low_end(
    n: usize,
    f: [f64; 3],
    s: [&[C64]; 3],
    noise: f64,
    passive: bool,
) -> Result<LowEnd, No> {
    forms(n, f, s, noise, passive).0
}

/// The most likely `S(0)` where [`low_end`] has none, for lossy or noisy data and a short band: a
/// single part between the ports or to ground by the sign of its reactance, else every eigenmode of a
/// reciprocal network in the same way ([`modes`]), else the form with the smallest error, else the real
/// part at the lowest point. `f` rises, 1 to 3 points; `z0`: the reference resistances of `s`.
/// The error is a guess: the distance to the lowest point, for a form the measured one.
pub fn likely(f: &[f64], s: &[&[C64]], z0: &[f64], noise: f64, passive: bool) -> (LowEnd, Likely) {
    let n = z0.len();
    let end = |v: Vec<C64>, error: f64, how| {
        let v = if passive {
            clipped(n, v.clone()).unwrap_or(v)
        } else {
            v
        };
        let s0 = v.iter().map(|x| x.re).collect();
        (LowEnd { s0, error }, how)
    };
    if n == 2
        && let Some((v, how)) = part(f, s, z0, noise)
    {
        let error = distance(&v, &real(s[0]));
        return end(v, error, how);
    }
    if let Some(v) = modes(n, f, s, noise) {
        let error = distance(&v, &real(s[0]));
        return end(v, error, Likely::Modes);
    }
    if let (&[a, b, c], &[x, y, z]) = (f, s)
        && let (_, Some(best)) = forms(n, [a, b, c], [x, y, z], noise, passive)
        && best.error <= VAGUE
    {
        let v = best.s0.iter().map(|x| C64::new(*x, 0.0)).collect();
        return end(v, best.error, Likely::Form);
    }
    let error = distance(s[0], &real(s[0]));
    end(real(s[0]), error, Likely::Lowest)
}

/// [`single`] for any two references: decided with the geometric mean at both ports, and the result
/// turned back. In S of unequal references neither `S11 + S21 = 1` nor `S11 = S22` holds for such a part.
fn part(f: &[f64], s: &[&[C64]], z0: &[f64], noise: f64) -> Option<(Vec<C64>, Likely)> {
    if z0[0] == z0[1] {
        return single(f, s, noise);
    }
    let mean = [(z0[0] * z0[1]).sqrt(); 2];
    let same: Vec<Vec<C64>> = (s.iter())
        .map(|s| renormalize_matrix(s, None, z0, &mean).0)
        .collect();
    let same: Vec<&[C64]> = same.iter().map(Vec::as_slice).collect();
    let (v, how) = single(f, &same, noise)?;
    Some((renormalize_matrix(&v, None, &mean, z0).0, how))
}

/// `S(0)` with `v^T S(0) v = 1` for each small impedance of the data that has a capacitor in series, and
/// `-1` for each small admittance with an inductor in parallel ([`turning`](crate::small::turning)); what
/// belongs to the other patterns of the ports stays. `None` if `s0` has all of it already.
pub fn turned(s0: &[f64], all: &[Turning]) -> Option<Vec<f64>> {
    let mut out = s0.to_vec();
    let mut changed = false;
    for t in all {
        let (v, n) = (&t.d.v, t.d.v.len());
        let to = if t.d.impedance { 1.0 } else { -1.0 };
        let left: Vec<f64> = (0..n)
            .map(|j| (0..n).map(|i| v[i] * out[i * n + j]).sum())
            .collect();
        let right: Vec<f64> = (0..n)
            .map(|i| (0..n).map(|j| out[i * n + j] * v[j]).sum())
            .collect();
        let now: f64 = left.iter().zip(v).map(|(a, b)| a * b).sum();
        if (now - to).abs() <= TURNED {
            continue;
        }
        changed = true;
        for i in 0..n {
            for j in 0..n {
                out[i * n + j] += (now + to) * v[i] * v[j] - v[i] * left[j] - right[i] * v[j];
            }
        }
    }
    changed.then_some(out)
}

/// A two-port that is one part in series or to ground, for equal references.
fn single(f: &[f64], s: &[&[C64]], noise: f64) -> Option<(Vec<C64>, Likely)> {
    let mean = |a: C64, b: C64| C64::new(0.5 * (a.re + b.re), 0.5 * (a.im + b.im));
    let (mut series, mut shunt) = (0.0, 0.0);
    for s in s {
        let (r, t) = (mean(s[0], s[3]), mean(s[1], s[2]));
        for (sum, sign) in [(&mut series, 1.0), (&mut shunt, -1.0)] {
            let d = abs(C64::new(t.re + sign * r.re - 1.0, t.im + sign * r.im));
            if d > *sum {
                *sum = d;
            }
        }
    }
    let limit = SINGLE + noise;
    let line = series <= limit && series <= shunt;
    if !line && !(shunt <= limit) {
        return None;
    }
    // impedance of the part over 2 R (in series) or R/2 (to ground), and which way S21 turns
    let part = |s: &&[C64]| {
        let (r, t) = (mean(s[0], s[3]), mean(s[1], s[2]));
        if line {
            div(r, t)
        } else {
            div(t, C64::new(-r.re, -r.im))
        }
    };
    let z: Vec<C64> = s.iter().map(part).collect();
    let turn: f64 = s.iter().map(|s| s[1].im + s[2].im).sum();
    let capacitive = if line { turn > 0.0 } else { turn < 0.0 };
    // a reactance that falls towards 0 Hz is no capacitor there
    let (first, last) = (z[0], z[z.len() - 1]);
    let falls = finite(first) && abs(first) < 1.0 && first.im.abs() < last.im.abs();
    let open = [ONE, ZERO, ZERO, ONE].to_vec();
    let thru = [ZERO, ONE, ONE, ZERO].to_vec();
    if capacitive && line && !falls {
        return Some((open, Likely::SeriesCapacitor));
    }
    if capacitive && !line {
        return Some((thru, Likely::ShuntCapacitor));
    }
    if !finite(first) {
        // no current through it at all
        return Some(if line {
            (open, Likely::Series)
        } else {
            (thru, Likely::Shunt)
        });
    }
    let r = resistance(f, &z);
    let (a, b) = (C64::new(r / (1.0 + r), 0.0), C64::new(1.0 / (1.0 + r), 0.0));
    Some(if line {
        (vec![a, b, b, a], Likely::Series)
    } else {
        let back = C64::new(-b.re, 0.0);
        (vec![back, a, a, back], Likely::Shunt)
    })
}

/// The resistance at 0 Hz of an impedance `z` that conducts there, from 0 to `Re z` at the first point.
///
/// Its loss at higher frequencies is that of a resistance parallel to the inductance (core loss):
/// `w = z - r`, `Re w = G |w|^2`. With `d = R2 - R1` and the same `G` at both points,
/// `u = R1 - r` solves `d u^2 + (d^2 + X2^2 - X1^2) u - d X1^2 = 0`. For small `d` and `X ~ f` that is
/// `u = d/((f2/f1)^2 - 1)`, the continuation of an even function.
fn resistance(f: &[f64], z: &[C64]) -> f64 {
    let z1 = z[0];
    let mut r = z1.re;
    if let (Some(z2), Some(f2)) = (z.get(1).filter(|z| finite(**z)), f.get(1)) {
        let (d, q) = (z2.re - z1.re, f2 / f[0]);
        let b = d * d + z2.im * z2.im - z1.im * z1.im;
        r -= if d > 0.0 && b > 0.0 && z1.im > 0.0 {
            2.0 * d * z1.im * z1.im / (b + (b * b + 4.0 * d * d * z1.im * z1.im).sqrt())
        } else {
            d / (q * q - 1.0)
        };
    }
    if !(r <= z1.re) {
        r = z1.re;
    }
    if r >= 0.0 { r } else { 0.0 }
}

/// Eigenvectors of a real symmetric matrix, one per row (Jacobi's rotations, by rows).
fn eigenvectors(n: usize, mut a: Vec<f64>) -> Vec<f64> {
    let mut v = vec![0.0; n * n];
    for i in 0..n {
        v[i * n + i] = 1.0;
    }
    for _ in 0..40 {
        let mut turned = false;
        for p in 0..n {
            for q in p + 1..n {
                let x = a[p * n + q];
                if x.abs() <= 1e-15 {
                    continue;
                }
                turned = true;
                let h = (a[q * n + q] - a[p * n + p]) / (2.0 * x);
                let t = h.signum() / (h.abs() + (h * h + 1.0).sqrt());
                let c = 1.0 / (t * t + 1.0).sqrt();
                let s = t * c;
                for k in 0..n {
                    let (x, y) = (a[k * n + p], a[k * n + q]);
                    (a[k * n + p], a[k * n + q]) = (c * x - s * y, s * x + c * y);
                }
                for k in 0..n {
                    let (x, y) = (a[p * n + k], a[q * n + k]);
                    (a[p * n + k], a[q * n + k]) = (c * x - s * y, s * x + c * y);
                    let (x, y) = (v[p * n + k], v[q * n + k]);
                    (v[p * n + k], v[q * n + k]) = (c * x - s * y, s * x + c * y);
                }
            }
        }
        if !turned {
            break;
        }
    }
    v
}

/// The decision of [`single`] for every eigenmode of a reciprocal network: with the ports driven in one
/// of these patterns it is a one-port, and that is a capacitor (open) or conducts at 0 Hz. Two equal
/// coupled lines or capacitors have such modes at all frequencies. The patterns are those of
/// `Re S + Im S/3` at the first point (both parts have the same ones, and rarely the same values in a
/// sum with a factor). `None` for a network that is not reciprocal.
fn modes(n: usize, f: &[f64], s: &[&[C64]], noise: f64) -> Option<Vec<C64>> {
    let mean = |s: &[C64], i: usize, j: usize| {
        let (a, b) = (s[i * n + j], s[j * n + i]);
        C64::new(0.5 * (a.re + b.re), 0.5 * (a.im + b.im))
    };
    let mut m = vec![0.0; n * n];
    for i in 0..n {
        for j in 0..n {
            if abs(sub(s[0][i * n + j], s[0][j * n + i])) > SKEW {
                return None;
            }
            let x = mean(s[0], i, j);
            m[i * n + j] = x.re + x.im / 3.0;
        }
    }
    let v = eigenvectors(n, m);
    let mut out = vec![ZERO; n * n];
    for v in v.chunks(n) {
        let of = |s: &&[C64]| {
            let mut x = ZERO;
            for i in 0..n {
                for j in 0..n {
                    let (y, k) = (mean(s, i, j), v[i] * v[j]);
                    x = C64::new(x.re + k * y.re, x.im + k * y.im);
                }
            }
            x
        };
        let x: Vec<C64> = s.iter().map(of).collect();
        let z: Vec<C64> = (x.iter())
            .map(|x| div(C64::new(1.0 + x.re, x.im), C64::new(1.0 - x.re, -x.im)))
            .collect();
        let turn: f64 = x.iter().map(|x| x.im).sum();
        let (first, last) = (z[0], z[z.len() - 1]);
        let falls = finite(first) && abs(first) < 1.0 && first.im.abs() < last.im.abs();
        // a short already: a small error of the phase there would be a capacitor of up to a farad
        let short = abs(C64::new(1.0 + x[0].re, x[0].im)) <= SINGLE + noise;
        let to = if abs(C64::new(1.0 - x[0].re, -x[0].im)) <= SINGLE + noise {
            // open already: its impedance is made of noise
            1.0
        } else if turn < 0.0 && !falls && !short {
            1.0
        } else {
            let r = resistance(f, &z);
            (r - 1.0) / (r + 1.0)
        };
        for i in 0..n {
            for j in 0..n {
                out[i * n + j].re += to * v[i] * v[j];
            }
        }
    }
    Some(out)
}

/// The result of [`low_end`], and the form with the smallest error whatever that is.
fn forms(
    n: usize,
    f: [f64; 3],
    s: [&[C64]; 3],
    noise: f64,
    passive: bool,
) -> (Result<LowEnd, No>, Option<LowEnd>) {
    let mut any: Option<LowEnd> = None;
    let one = vec![1.0; n];
    let (r1, r2) = (f[1] / f[0], f[2] / f[1]);
    let mut best: Option<LowEnd> = None;
    let mut least = f64::INFINITY;
    let mut all: Vec<Vec<C64>> = Vec::new();
    for kind in [Kind::S, Kind::H, Kind::Y, Kind::Z] {
        if kind == Kind::H && n != 2 {
            continue;
        }
        let to = |s: &[C64]| match kind {
            Kind::H => s_to_h(s, &one).to_vec(),
            Kind::Y => s_to_y(s, &one),
            Kind::Z => s_to_z(s, &one),
            _ => s.to_vec(),
        };
        let x = s.map(to);
        // no form at all, or one that says nothing: Z of a series part is infinite but for rounding
        let known = |x: &C64| finite(*x) && (kind == Kind::S || abs(*x) <= 1.0 / RISING);
        if !x.iter().flatten().all(|x| finite(*x)) || !x[0].iter().all(known) {
            continue;
        }
        let back = |x: &[C64]| to_s(kind, x, &one).filter(|s| s.iter().all(|x| finite(*x)));
        let (a, b) = (continued(&x[0], &x[1], r1), continued(&x[1], &x[2], r2));
        // only what grows towards 0 Hz keeps its imaginary part: from f2 to f1, and from f4 on
        let grows = |up: f64, a: C64, b: C64| {
            let (a, b) = (up * a.im, up * b.im);
            a > 0.0 && a > GROWTH * b
        };
        let rising = |twice: bool| -> Vec<C64> {
            (0..n * n)
                .map(|e| {
                    let (a, b, c) = (x[0][e], x[1][e], x[2][e]);
                    let up = a.im.signum();
                    let g = grows(up, a, b) && (!twice || grows(up, b, c));
                    C64::new(a.re, if g { a.im } else { 0.0 })
                })
                .collect()
        };
        let sets = [
            real(&a),
            real(&b),
            a.clone(),
            rising(false),
            rising(true),
            real(&x[0]),
        ];
        let [
            Some(s0),
            Some(far),
            Some(rest),
            Some(up),
            Some(up2),
            Some(flat),
        ] = sets.map(|x| back(&x))
        else {
            continue;
        };
        // noise does not grow twice in a row
        if !(distance(&up, &flat) <= RISING + noise && distance(&up2, &flat) <= RISING) {
            continue;
        }
        let (d, e) = (distance(&s0, &far), distance(&s0, &rest));
        let error = if d > e { d } else { e };
        if error < least {
            least = error;
        }
        if any.as_ref().is_none_or(|b| error < b.error) {
            any = Some(LowEnd {
                s0: s0.iter().map(|x| x.re).collect(),
                error,
            });
        }
        if !(error <= ERROR + noise) {
            continue;
        }
        // conductances below the error; `noise` is six deviations
        let sure = match CERTAIN / 6.0 * noise {
            x if x < LEAK[0] => LEAK[0],
            x if x < LEAK[1] => x,
            _ => LEAK[1],
        };
        let mut g = real(&a);
        for (k, g) in g.iter_mut().enumerate() {
            let conductance = kind == Kind::Y || (kind == Kind::H && k == 3);
            if conductance && abs(*g) <= error + sure {
                *g = ZERO;
            }
        }
        let Some(mut v) = back(&g) else { continue };
        if passive {
            let Some(c) = clipped(n, v) else { continue };
            v = c;
        }
        if best.as_ref().is_none_or(|b| error < b.error) {
            best = Some(LowEnd {
                s0: v.iter().map(|x| x.re).collect(),
                error,
            });
        }
        all.push(v);
    }
    let mut apart = 0.0;
    for (i, a) in all.iter().enumerate() {
        for b in &all[..i] {
            let d = distance(a, b);
            if d > apart {
                apart = d;
            }
        }
    }
    if apart > FLAT + noise {
        return (Err(No::Undecided(apart)), any);
    }
    (best.ok_or(No::Error(least)), any)
}

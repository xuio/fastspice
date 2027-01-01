//! What a file of one part holds: capacitor, coil or resistor, its value, ESR, ESL and resonance.
//!
//! The impedance comes from a two-port file by [`crate::impedance::part_z`] (part in series or to
//! ground), from a one-port file by the reflection. The value is that of the lowest points whose
//! noise is small, with the other reactance taken out through the resonance `w0`:
//! `C = (1 - (w/w0)^2) / (-w X)`, `L = (1 - (w/w0)^2) X / w`. ESL is the slope of the reactance at the
//! resonance: `X = w L - 1/(w C)` through the points within a factor of 1.5.
//!
//! What is not clear is not guessed: the kind is `None` then, with the reason.

use crate::impedance::{PartKind, part_kind, part_z};
use crate::rational::{median, noise_level};
use crate::{C64, Error, NPort, convert};

type Gain = fn(C64) -> f64;

const TAU: f64 = std::f64::consts::TAU;
/// Largest relative error of `Z` from noise at a point that gives the value.
const QUIET: f64 = 0.03;
/// Largest relative change of C over an octave at the points that give it.
const STEADY: f64 = 0.05;
/// Below this an inductance may be the ESL of a large capacitor, below [`SMALL_R`] a resistance its ESR.
const SMALL_L: f64 = 5e-9;
const SMALL_R: f64 = 1.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Capacitor,
    Coil,
    Resistor,
}

impl Kind {
    pub fn word(self) -> &'static str {
        match self {
            Kind::Capacitor => "capacitor",
            Kind::Coil => "coil",
            Kind::Resistor => "resistor",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Part {
    /// How it was measured; `None` for a one-port file, or where the data does not show it.
    pub how: Option<PartKind>,
    pub kind: Option<Kind>,
    /// Farad, henry or ohm at the low end.
    pub value: Option<f64>,
    /// Capacitor only: at the resonance.
    pub esr: Option<f64>,
    pub esl: Option<f64>,
    /// Where the reactance changes its sign first.
    pub f0: Option<f64>,
    /// Why something is missing or unsure.
    pub remarks: Vec<&'static str>,
}

/// Looks at a one- or two-port file; `how`: said by the user.
pub fn part(net: &NPort, how: Option<PartKind>) -> Result<Part, Error> {
    let mut p = Part::default();
    if net.n() > 2 || !net.modes().is_empty() {
        p.remarks.push("not the file of one part");
        return Ok(p);
    }
    let k0 = usize::from(net.f().first() == Some(&0.0));
    let r = net.z0()[0];
    // the entry that holds the part, and |dZ/dS|
    let (z, s, gain): (_, Vec<C64>, Gain) = if net.n() == 1 {
        let z = net.s().iter().map(|s| convert::z_in(*s, r)).collect();
        (z, net.s().to_vec(), |s| {
            2.0 / square(C64::new(1.0 - s.re, s.im))
        })
    } else {
        p.how = how.or_else(|| part_kind(net));
        let Some(how) = p.how else {
            p.remarks.push("neither in series nor to ground");
            return Ok(p);
        };
        let s = net.s().chunks_exact(4).map(|s| s[2]).collect();
        let gain: Gain = match how {
            PartKind::Series => |s| 2.0 / square(s),
            PartKind::Shunt => |s| 0.5 / square(C64::new(1.0 - s.re, s.im)),
        };
        (part_z(net, how)?, s, gain)
    };
    let (f, z, s) = (&net.f()[k0..], &z[k0..], &s[k0..]);
    let noise = noise_level(f, s);
    let error = |k: usize| gain(s[k]) * r * noise;
    let size = |z: C64| fs_libm::hypot(z.re, z.im);
    let quiet = |k: usize| error(k) <= QUIET * size(z[k]);
    let Some(mut first) = (0..f.len()).find(|&k| quiet(k)) else {
        p.remarks.push("only noise");
        return Ok(p);
    };
    // a resistance over the first decade
    let mut decade = (first..f.len()).filter(|&k| quiet(k) && f[k] <= 10.0 * f[first]);
    let flat = decade.all(|k| z[k].im.abs() <= 0.06 * z[k].re);
    // the wire of a coil hides its reactance at the lowest points
    if !flat && z[first].im.abs() < 3.0 * z[first].re {
        let over = (first..f.len()).find(|&k| quiet(k) && z[k].im.abs() >= 3.0 * z[k].re);
        first = over
            .filter(|&k| z[k].im > 0.0 && z[first].im > -0.1 * z[first].re)
            .unwrap_or(first);
    }
    // the lowest points of a small capacitor can be wrong without noise: C has to stay the same over
    // a factor of 2 in frequency
    let steady = |k: usize| {
        let c = |k: usize| -1.0 / (f[k] * z[k].im);
        let mut two = (k..f.len()).take_while(|&i| f[i] <= 2.0 * f[k]);
        two.all(|i| c(i) > 0.0 && (c(i) / c(k) - 1.0).abs() <= STEADY)
    };
    if !flat && z[first].im < 0.0 && !steady(first) {
        let mut more = (first..f.len()).take_while(|&k| f[k] <= 100.0 * f[first]);
        if let Some(k) = more.find(|&k| quiet(k) && steady(k)) {
            first = k;
            p.remarks
                .push("C differs at the lowest points: taken above them");
        }
    }
    let low: Vec<usize> = (first..f.len())
        .take_while(|&k| f[k] <= 2.0 * f[first])
        .filter(|&k| quiet(k))
        .take(9)
        .collect();
    let middle =
        |g: &dyn Fn(usize) -> f64| median(&mut low.iter().map(|&k| g(k)).collect::<Vec<_>>());
    let (x, re) = (middle(&|k| z[k].im), middle(&|k| z[k].re));
    let cross = (first + 1..f.len()).find(|&k| z[k].im * x < 0.0);
    // between the two points the susceptance of a coil is a straight line; a capacitor has its own curve
    let zero = |k: usize| {
        let b = |k: usize| z[k].im / square(z[k]);
        f[k - 1] + (f[k] - f[k - 1]) * b(k - 1) / (b(k - 1) - b(k))
    };
    p.f0 = cross
        .filter(|_| x > 0.0)
        .map(zero)
        .filter(|x| x.is_finite());
    let left =
        |w: f64, f0: Option<f64>| f0.map_or(1.0, |f0| 1.0 - (w / (TAU * f0)) * (w / (TAU * f0)));
    if flat {
        if re >= SMALL_R {
            (p.kind, p.value) = (Some(Kind::Resistor), Some(re));
        } else {
            p.remarks.push("kind not clear");
        }
        p.f0 = None;
    } else if x < 0.0 {
        let fit = cross.and_then(|k| {
            let two = series_fit(f, z, &[k - 1, k])?;
            let near = |k: &usize| f[*k] >= two.0 / 1.5 && f[*k] <= two.0 * 1.5;
            let more: Vec<usize> = (0..f.len()).filter(near).collect();
            series_fit(f, z, &more)
                .filter(|_| more.len() > 3)
                .or(Some(two))
        });
        if -x < 3.0 * re && (fit.is_none() || -x < 0.3 * re) {
            p.remarks.push("kind not clear");
            return Ok(p);
        }
        p.kind = Some(Kind::Capacitor);
        p.f0 = fit.map(|q| q.0);
        // next to the resonance the first points say little about C
        let near = p.f0.is_some_and(|f0| f[first] > 0.5 * f0);
        let c = middle(&|k| left(TAU * f[k], p.f0) / (-TAU * f[k] * z[k].im));
        p.value = Some(fit.filter(|_| near).map_or(c, |q| q.2));
        if near {
            p.remarks.push("starts near the resonance: C from there");
        }
        if let Some(f0) = p.f0 {
            p.esl = fit.map(|q| q.1);
            let around = |k: &usize| f[*k] >= f0 / 1.1 && f[*k] <= f0 * 1.1;
            let mut at: Vec<usize> = (0..f.len()).filter(around).collect();
            if at.len() < 2 {
                let k = f.partition_point(|x| *x < f0).clamp(1, f.len() - 1);
                at = vec![k - 1, k];
            }
            let n = at.len() as f64;
            let esr = at.iter().map(|&k| z[k].re).sum::<f64>() / n;
            p.esr = Some(esr);
            if esr <= 10.0 * error(at[0]) / n.sqrt() {
                p.remarks.push("ESR unsure, noise");
            }
            if p.esl.is_some_and(|l| error(at[0]) > 0.1 * TAU * f0 * l) {
                p.remarks.push("resonance and ESL unsure, noise");
            }
        }
    } else if x > 3.0 * re {
        let l = middle(&|k| left(TAU * f[k], p.f0) * z[k].im / (TAU * f[k]));
        // losses above the reactance far below the resonance: a bead, not a coil
        let lossy = (first..cross.unwrap_or(f.len())).find(|&k| z[k].re > z[k].im);
        if l < 0.2 * SMALL_L || l < SMALL_L && p.f0.is_none() {
            p.remarks.push("a coil, or a capacitor above its resonance");
        } else if lossy.is_some_and(|k| p.f0.is_none_or(|f0| f[k] < 0.5 * f0)) {
            p.remarks.push("inductive with large losses");
        } else {
            (p.kind, p.value) = (Some(Kind::Coil), Some(l));
        }
    } else {
        p.remarks.push("kind not clear");
    }
    Ok(p)
}

fn square(z: C64) -> f64 {
    z.re * z.re + z.im * z.im
}

/// Resonance, L and C of `X = w L - 1/(w C)`, least squares over the points `at`.
fn series_fit(f: &[f64], z: &[C64], at: &[usize]) -> Option<(f64, f64, f64)> {
    let f1 = f[*at.first()?];
    let (mut xx, mut yy, mut xz, mut yz) = (0.0, 0.0, 0.0, 0.0);
    for &k in at {
        let x = f[k] / f1;
        xx += x * x;
        yy += 1.0 / (x * x);
        xz += x * z[k].im;
        yz += z[k].im / x;
    }
    // X = a x - b / x
    let n = at.len() as f64;
    let d = xx * yy - n * n;
    let (a, b) = ((yy * xz - n * yz) / d, (n * xz - xx * yz) / d);
    let w1 = TAU * f1;
    (a > 0.0 && b > 0.0).then(|| (f1 * (b / a).sqrt(), a / w1, 1.0 / (w1 * b)))
}

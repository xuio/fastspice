//! Does the model of a part with gain oscillate with a load where the file does not?
//!
//! The poles of the model lie in the left half plane, so with the reference impedance at every port it
//! is stable. Other loads close a loop: with the reflections `a = G b`, `b = S a` the poles are those
//! of `det(I - G S(s)) = 0`, for a rational `S` the eigenvalues of a real matrix. A file has no poles,
//! but the turn of `det(I - G S(jw))` over its band tells the same: where a model has a pole in the
//! right half plane that the file does not have, the two turns differ by half a turn, for a pair by one.

use crate::C64;
use crate::dense::{Lu, ZERO, abs2, div, mul, neg, scale, sub};
use crate::linalg::eigenvalues;
use crate::rational::Rational;
use std::f64::consts::{FRAC_PI_2, TAU};

/// The loads at the ports, ohm.
const LOADS: [f64; 2] = [10.0, 500.0];
/// Up to so many ports all combinations of the loads are tried; above it the same load at all ports,
/// and at one port with the reference at the others.
const ALL: usize = 3;
/// Largest number of states (order times ports) of a model that is tested: some seconds for all loads.
pub const MOST: usize = 500;

/// A load with which the model grows and the file does not.
pub struct Grows {
    /// The load of every port, ohm.
    pub load: Vec<f64>,
    /// Frequency (Hz) and time constant (s) of the fastest growing part.
    pub f: f64,
    pub time: f64,
}

/// The first load with which the model `r` of `S` grows and its data (`w`, `s`) do not; also one with
/// which it grows faster or slower than the samples can show (a pole above the last or below the first
/// one). `Err`: a test failed.
pub fn grows(r: &Rational, z0: &[f64], w: &[f64], s: &[C64]) -> Result<Option<Grows>, ()> {
    let p = z0.len();
    let first = w.first().copied().unwrap_or(0.0);
    let last = w.last().copied().unwrap_or(0.0);
    for load in loads(z0) {
        let g: Vec<f64> = (load.iter().zip(z0))
            .map(|(r, z)| (r - z) / (r + z))
            .collect();
        let poles = closed(r, p, &g).ok_or(())?;
        // rounding leaves a pole on the axis within about 1e-9 of its size
        let growing = poles.into_iter().filter(|x| x.re > 1e-9 * abs2(*x).sqrt());
        // the fastest one, first of those outside of the band, about which the file says nothing
        let mut top: Option<(bool, C64)> = None;
        for x in growing {
            let size = abs2(x).sqrt();
            let outside = !(size >= first && size <= last);
            if top.is_none_or(|(o, t)| (outside && !o) || outside == o && x.re > t.re) {
                top = Some((outside, x));
            }
        }
        let Some((outside, x)) = top else { continue };
        let model = |k: usize| r.eval(w[k]);
        let data = |k: usize| s[k * p * p..(k + 1) * p * p].to_vec();
        if !outside {
            let by = turn(p, &g, w.len(), &model) - turn(p, &g, w.len(), &data);
            if by.abs() < FRAC_PI_2 {
                continue; // the file grows too
            }
        }
        return Ok(Some(Grows {
            load,
            f: x.im.abs() / TAU,
            time: 1.0 / x.re,
        }));
    }
    Ok(None)
}

fn loads(z0: &[f64]) -> Vec<Vec<f64>> {
    let p = z0.len();
    if p <= ALL {
        let of = |k: usize| (0..p).map(|i| LOADS[k >> i & 1]).collect();
        return (0..1 << p).map(of).collect();
    }
    let mut out: Vec<Vec<f64>> = LOADS.iter().map(|r| vec![*r; p]).collect();
    for i in 0..p {
        for r in LOADS {
            let mut one = z0.to_vec();
            one[i] = r;
            out.push(one);
        }
    }
    out
}

/// Poles of the model with the reflections `g` at its ports. Every basis function and port is a state
/// `x`; `x' = A x + B a`, `b = C x + D a`, `a = G b`.
fn closed(r: &Rational, p: usize, g: &[f64]) -> Option<Vec<C64>> {
    let order = r.order();
    let n = order * p;
    // (I - G D)^-1 G C
    let gd: Vec<C64> = (0..p * p)
        .map(|q| {
            let one = if q / p == q % p { 1.0 } else { 0.0 };
            C64::new(one - g[q / p] * r.d[q], 0.0)
        })
        .collect();
    let lu = Lu::new(p, &gd)?;
    let mut a = vec![0.0; n * n];
    let mut k = 0;
    for x in &r.poles {
        let states = if x.im == 0.0 { 1 } else { 2 };
        for j in 0..p {
            let at = |s: usize| (k + s) * p + j;
            a[at(0) * n + at(0)] = x.re;
            if states == 2 {
                a[at(0) * n + at(1)] = x.im;
                a[at(1) * n + at(0)] = -x.im;
                a[at(1) * n + at(1)] = x.re;
            }
        }
        k += states;
    }
    // the input of a state: 1 for a real pole, 2 for the first of a pair, 0 for the second
    let mut input = Vec::with_capacity(order);
    for x in &r.poles {
        if x.im == 0.0 {
            input.push(1.0);
        } else {
            input.extend([2.0, 0.0]);
        }
    }
    for q in 0..order {
        let c: Vec<C64> = (0..p * p)
            .map(|e| C64::new(g[e / p] * r.coef[q * p * p + e], 0.0))
            .collect();
        let c = lu.solve(&c);
        for (k, b) in input.iter().enumerate() {
            for (e, c) in c.iter().enumerate() {
                a[(k * p + e / p) * n + q * p + e % p] += b * c.re;
            }
        }
    }
    eigenvalues(n, &a)
}

/// By how much `det(I - G S)` turns over the samples, rad.
fn turn(p: usize, g: &[f64], points: usize, s: &dyn Fn(usize) -> Vec<C64>) -> f64 {
    let mut sum = 0.0;
    let mut old: Option<C64> = None;
    for k in 0..points {
        let mut m = s(k);
        for (q, x) in m.iter_mut().enumerate() {
            let one = if q / p == q % p { 1.0 } else { 0.0 };
            *x = sub(C64::new(one, 0.0), scale(*x, g[q / p]));
        }
        let d = determinant(p, m);
        if let Some(o) = old {
            let x = mul(d, C64::new(o.re, -o.im));
            sum += fs_libm::atan2(x.im, x.re);
        }
        old = Some(d);
    }
    sum
}

fn determinant(n: usize, mut a: Vec<C64>) -> C64 {
    let mut d = C64::new(1.0, 0.0);
    for j in 0..n {
        let mut p = j;
        for i in j + 1..n {
            if abs2(a[i * n + j]) > abs2(a[p * n + j]) {
                p = i;
            }
        }
        let piv = a[p * n + j];
        if abs2(piv) == 0.0 {
            return ZERO;
        }
        if p != j {
            for k in 0..n {
                a.swap(p * n + k, j * n + k);
            }
            d = neg(d);
        }
        d = mul(d, piv);
        for i in j + 1..n {
            let q = div(a[i * n + j], piv);
            for k in j..n {
                a[i * n + k] = sub(a[i * n + k], mul(q, a[j * n + k]));
            }
        }
    }
    d
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dense::add;

    /// An amplifier whose reverse path closes a loop: gain `k` forward, `back` in reverse, both with a
    /// pole at 1 GHz.
    fn amplifier(k: f64, back: f64) -> Rational {
        let a = TAU * 1e9;
        Rational {
            poles: vec![C64::new(-a, 0.0)],
            coef: vec![0.5 * a, back * a, k * a, 0.5 * a],
            d: vec![0.0; 4],
        }
    }

    #[test]
    fn a_load_makes_it_grow() {
        let w: Vec<f64> = (0..200).map(|k| TAU * 2.5e7 * k as f64).collect();
        let samples = |r: &Rational| -> Vec<C64> { w.iter().flat_map(|w| r.eval(*w)).collect() };
        let (good, bad) = (amplifier(5.0, 0.02), amplifier(5.0, 1.0));
        let of = |r: &Rational, s: &Rational| grows(r, &[50.0; 2], &w, &samples(s)).unwrap();
        assert!(of(&good, &good).is_none());
        // the file grows with the same loads
        assert!(of(&bad, &bad).is_none());
        let g = of(&bad, &good).unwrap();
        assert_eq!(g.load.len(), 2);
        assert!(g.time > 0.0 && g.f == 0.0);
    }

    /// The poles of the closed loop against the zeros of the determinant.
    #[test]
    fn poles_of_the_closed_loop() {
        let r = Rational {
            poles: vec![C64::new(-3e9, 0.0), C64::new(-1e9, 2e10)],
            coef: vec![
                2e9, 1e8, 9e9, 1e9, 4e8, -2e8, 3e9, 2e8, -1e8, 5e8, 2e9, -7e8,
            ],
            d: vec![0.1, 0.02, 0.5, -0.2],
        };
        let g = [-0.6, 0.8];
        let poles = closed(&r, 2, &g).unwrap();
        assert_eq!(poles.len(), 6);
        for s in poles {
            // S(s) from the residues
            let mut m: Vec<C64> = r.d.iter().map(|d| C64::new(*d, 0.0)).collect();
            let bar = |x: C64| C64::new(x.re, -x.im);
            for (k, p) in r.poles.iter().enumerate() {
                for (q, m) in m.iter_mut().enumerate() {
                    let re = r.coef[4 * k + q];
                    if p.im == 0.0 {
                        *m = add(*m, div(C64::new(re, 0.0), sub(s, *p)));
                    } else {
                        let c = C64::new(re, r.coef[4 * (k + 1) + q]);
                        *m = add(*m, div(c, sub(s, *p)));
                        *m = add(*m, div(bar(c), sub(s, bar(*p))));
                    }
                }
            }
            for (q, x) in m.iter_mut().enumerate() {
                let one = if q / 2 == q % 2 { 1.0 } else { 0.0 };
                *x = sub(C64::new(one, 0.0), scale(*x, g[q / 2]));
            }
            let size = m.iter().map(|x| abs2(*x)).sum::<f64>();
            assert!(abs2(determinant(2, m)).sqrt() < 1e-9 * size, "{s:?}");
        }
    }
}

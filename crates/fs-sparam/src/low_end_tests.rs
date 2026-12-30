//! `S(0)` of parts whose low end looks like a short or an open circuit and is not, and of parts
//! between unequal references, against the closed form.
//!
//! With the reference resistances `R_i`: a part `Z` from a node that joins all ports to ground has
//! `S = 2 Z/(Z + P) u u^T - I`, `1/P = sum 1/R_i`, `u_i = sqrt(P/R_i)`; a part between two ports has
//! `S = I - 2 Q/(Z + Q) w w^T`, `Q = R_1 + R_2`, `w = (sqrt R_1, -sqrt R_2)/sqrt Q`.

use crate::block::{DcFrom, DcValue, dc_value, quality};
use crate::dense::{ONE, add, div, scale, sub};
use crate::model::{Dc, dc_to_ground};
use crate::{C64, NPort};
use std::f64::consts::TAU;

fn random(seed: u64) -> impl FnMut() -> f64 {
    let mut x = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
    move || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        (x >> 11) as f64 / (1u64 << 53) as f64
    }
}

fn ten(x: f64) -> f64 {
    fs_libm::pow(10.0, x)
}

/// `z = None`: infinite.
fn part(z: Option<C64>, r: &[f64], series: bool) -> Vec<C64> {
    let n = r.len();
    let sum: f64 = r.iter().map(|r| if series { *r } else { 1.0 / r }).sum();
    let (own, v): (f64, Vec<f64>) = if series {
        (sum, vec![(r[0] / sum).sqrt(), -(r[1] / sum).sqrt()])
    } else {
        (
            1.0 / sum,
            r.iter().map(|r| (1.0 / (sum * r)).sqrt()).collect(),
        )
    };
    let own = C64::new(own, 0.0);
    // the pattern v sees (z - own)/(z + own), all others the opposite end
    let seen = z.map_or(ONE, |z| div(sub(z, own), add(z, own)));
    let other = if series { 1.0 } else { -1.0 };
    let mut s = vec![C64::new(0.0, 0.0); n * n];
    for i in 0..n {
        s[i * n + i].re = other;
        for j in 0..n {
            let x = scale(sub(seen, C64::new(other, 0.0)), v[i] * v[j]);
            s[i * n + j] = add(s[i * n + j], x);
        }
    }
    s
}

/// The network with seven digits after the point, as in a file.
fn net(f: &[f64], r: &[f64], s: impl Fn(f64) -> Vec<C64>) -> NPort {
    with_digits(1e7, f, r, s)
}

fn with_digits(one: f64, f: &[f64], r: &[f64], s: impl Fn(f64) -> Vec<C64>) -> NPort {
    let short = |x: f64| (x * one).round() / one;
    let all = (f.iter().flat_map(|f| s(*f)))
        .map(|x| C64::new(short(x.re), short(x.im)))
        .collect();
    NPort::new(f.to_vec(), r.to_vec(), all).unwrap()
}

fn at_zero(net: &NPort) -> DcValue {
    dc_value(net, &Dc::Data, &quality(net).unwrap(), false).unwrap()
}

#[track_caller]
fn is(dc: &DcValue, right: &[C64], within: f64, what: &str) {
    for (a, b) in dc.s0.iter().zip(right) {
        let ok = (a - b.re).abs() <= within;
        assert!(ok, "{what}: {:?} {:?}, right is {right:?}", dc.from, dc.s0);
    }
}

/// Half of the parts have equal references, half have others at each port.
fn references(next: &mut impl FnMut() -> f64, n: usize, seed: u64) -> Vec<f64> {
    let first = ten(0.7 + 1.6 * next());
    (0..n)
        .map(|_| {
            if seed.is_multiple_of(2) {
                first
            } else {
                ten(0.7 + 1.6 * next())
            }
        })
        .collect()
}

/// Four points in octaves, or 31 over three decades.
fn points(f1: f64, seed: u64) -> Vec<f64> {
    if seed % 4 < 2 {
        (0..4).map(|k| f1 * f64::from(1 << k)).collect()
    } else {
        (0..31).map(|k| f1 * ten(0.1 * f64::from(k))).collect()
    }
}

/// The file 10 uF with 5 mohm to ground from 10 MHz on, `X = -1.59 mohm` there. It is open at
/// 0 Hz, so the ports are joined and nothing goes to ground; 1.1.0 made 5 mohm to ground of it.
#[test]
fn ten_microfarad_from_10_mhz() {
    let r = [50.0, 50.0];
    let z = |f: f64| Some(C64::new(5e-3, -1.0 / (TAU * f * 10e-6)));
    let n = net(&[1e7, 2e7, 4e7, 8e7], &r, |f| part(z(f), &r, false));
    let dc = at_zero(&n);
    is(&dc, &part(None, &r, false), 1e-12, "10 uF");
    assert!(dc_to_ground(&dc.s0, &r).iter().all(|r| r.is_infinite()));
    // 5 mohm that are a resistor stay
    let z = |f: f64| Some(C64::new(5e-3, TAU * f * 0.2e-9));
    let n = net(&[1e7, 2e7, 4e7, 8e7], &r, |f| part(z(f), &r, false));
    let dc = at_zero(&n);
    assert_eq!(dc.from, DcFrom::LowEnd);
    for r in dc_to_ground(&dc.s0, &r) {
        assert!((r - 5e-3).abs() < 1e-5, "{r}");
    }
}

/// 7 uF with six digits after the point prove nothing (an analyser may be off like that), and the
/// value stays 5 mohm: then there is a hint. 1 nH instead of the capacitor gives none.
#[test]
fn a_hint_where_the_data_is_too_coarse() {
    let r = [50.0, 50.0];
    let z = |f: f64| Some(C64::new(5e-3, -1.0 / (TAU * f * 7e-6)));
    let n = with_digits(1e6, &[1e7, 2e7, 4e7, 8e7], &r, |f| part(z(f), &r, false));
    let dc = at_zero(&n);
    assert_eq!(dc.from, DcFrom::LowEnd);
    let h = dc.hint.unwrap();
    assert!((h.ports, h.between) == (vec![0, 1], false));
    assert!((h.c - 7e-6).abs() < 0.2e-6, "{}", h.c);
    let z = |f: f64| Some(C64::new(5e-3, TAU * f * 1e-9));
    let n = with_digits(1e6, &[1e7, 2e7, 4e7, 8e7], &r, |f| part(z(f), &r, false));
    assert_eq!(at_zero(&n).hint, None);
}

/// The resistance `S` sees from the pattern of a part, `P` or `Q` of the module docs.
fn seen_from(r: &[f64], series: bool) -> f64 {
    if series {
        r.iter().sum()
    } else {
        1.0 / r.iter().map(|r| 1.0 / r).sum::<f64>()
    }
}

/// Capacitors with their R and L, to ground (1 to 4 pins) or between two ports. `X` at the first point is
/// 3e-5 to 0.1 of what the ports have, and 0.2 to 100 times R. At 0 Hz they are open.
#[test]
fn capacitors_are_open() {
    for seed in 1..=48 {
        let mut next = random(seed);
        let series = seed % 3 == 0;
        let n = if series { 2 } else { 1 + (seed % 4) as usize };
        let r = references(&mut next, n, seed);
        let f1 = ten(3.0 + 5.0 * next());
        let x = seen_from(&r, series) * ten(-4.5 + 3.5 * next());
        let esr = x * ten(-2.0 + 2.7 * next());
        let l = 0.05 * next() * x;
        let z = |f: f64| Some(C64::new(esr, l * f / f1 - x * f1 / f));
        let data = net(&points(f1, seed), &r, |f| part(z(f), &r, series));
        let dc = at_zero(&data);
        let what = format!("{seed}: {n} ports, series {series}, {r:?}, {esr:e} -{x:e}j");
        is(&dc, &part(None, &r, series), 1e-3, &what);
    }
}

/// The dual: an inductor with some capacitance looks open where its admittance is small; at 0 Hz it is its
/// resistance, here 0. Next to its reactance the seven digits show that to 2 % of the references.
#[test]
fn inductors_conduct() {
    for seed in 1..=48 {
        let mut next = random(seed);
        let series = seed % 3 == 0;
        let n = if series { 2 } else { 1 + (seed % 4) as usize };
        let r = references(&mut next, n, seed);
        let f1 = ten(3.0 + 5.0 * next());
        let x = seen_from(&r, series) * ten(1.0 + 3.5 * next());
        let c = 0.3 * next() / x;
        let z = |f: f64| {
            let y = C64::new(1e-9, c * f / f1 - f1 / (x * f));
            Some(div(ONE, y))
        };
        let data = net(&points(f1, seed), &r, |f| part(z(f), &r, series));
        let dc = at_zero(&data);
        let what = format!("{seed}: {n} ports, series {series}, {r:?}, {x:e}j");
        let short = part(Some(C64::new(0.0, 0.0)), &r, series);
        is(&dc, &short, 0.02, &what);
    }
}

/// Resistors with their L, small or not, keep their resistance: nothing in them turns.
#[test]
fn resistors_stay() {
    for seed in 1..=48 {
        let mut next = random(seed);
        let series = seed % 3 == 0;
        let n = if series { 2 } else { 1 + (seed % 4) as usize };
        let r = references(&mut next, n, seed);
        let f1 = ten(3.0 + 5.0 * next());
        let r0 = ten(-3.0 + 5.0 * next());
        let x = 0.1 * r0 * next();
        let z = |f: f64| Some(C64::new(r0, x * f / f1));
        let data = net(&points(f1, seed), &r, |f| part(z(f), &r, series));
        let dc = at_zero(&data);
        let what = format!("{seed}: {n} ports, series {series}, {r:?}, {r0:e} +{x:e}j");
        is(&dc, &part(Some(C64::new(r0, 0.0)), &r, series), 2e-3, &what);
    }
}

/// A leak parallel to a series capacitor: 600 kohm and 1 pF between 50 ohm ports. Its conductance is
/// 170 times the last digit of the data.
#[test]
fn a_leak_is_kept() {
    let r = [50.0, 50.0];
    let z = |f: f64| {
        let y = C64::new(1.0 / 600e3, TAU * f * 1e-12);
        Some(div(ONE, y))
    };
    let data = net(&[1e7, 2e7, 4e7, 8e7], &r, |f| part(z(f), &r, true));
    let dc = at_zero(&data);
    let right = part(Some(C64::new(600e3, 0.0)), &r, true);
    is(&dc, &right, 1e-6, "600 kohm");
}

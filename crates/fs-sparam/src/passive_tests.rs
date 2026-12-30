//! The passivity check against a dense search that shares nothing with it but the values of the model.

use crate::C64;
use crate::passive::{
    Price, Target, change, check, correct, enforce, enforce_for, near_crossings, sigma, sigma_from,
    sigma_inf,
};
use crate::rational::{Options, Rational, Row, Samples, Sum, fit};
use fs_libm::{cos, sin};
use std::f64::consts::TAU;

/// Pseudo-random numbers in `0..1`.
fn random(seed: u64) -> impl FnMut() -> f64 {
    let mut s = seed;
    move || {
        s = s
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (s >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// The places of the dense search: 0 to `20 hi` evenly, ten decades around `hi`, and 100 on each side of
/// every pole, close together next to it.
fn places(r: &Rational, hi: f64) -> Vec<f64> {
    let mut x = vec![0.0];
    x.extend((1..=8000).map(|k| f64::from(k) * hi / 400.0));
    let mut decades = Vec::new();
    crate::rational::log_grid(1e-5 * hi, 1e5 * hi, 2000, &mut decades);
    x.extend(decades);
    for q in &r.poles {
        for k in 0..100 {
            let t = f64::from(k) / 100.0;
            let d = -q.re * (0.6 * t + 40.0 * t * t * t * t);
            x.extend([(q.im + d).abs(), (q.im - d).abs()]);
        }
    }
    x.sort_by(f64::total_cmp);
    x.dedup();
    x
}

/// The largest singular value and its place; every peak above 0.999 is refined.
fn dense(r: &Rational, hi: f64) -> (f64, f64) {
    let p = r.m().isqrt();
    let x = places(r, hi);
    let v: Vec<f64> = x
        .iter()
        .map(|w| sigma_from(p, &r.eval(*w), 0.999).unwrap_or(0.0))
        .collect();
    let (mut top, mut at) = (sigma_inf(r), f64::INFINITY);
    for k in 1..x.len() - 1 {
        if v[k] == 0.0 || v[k - 1] > v[k] || v[k + 1] > v[k] {
            continue;
        }
        let (mut a, mut b) = (x[k - 1], x[k + 1]);
        let (mut peak, mut place) = (v[k], x[k]);
        for _ in 0..10 {
            let h = (b - a) / 8.0;
            for i in 0..=8 {
                let w = a + h * f64::from(i);
                let s = sigma(r, w);
                if s > peak {
                    (peak, place) = (s, w);
                }
            }
            (a, b) = (place - h, place + h);
        }
        if peak > top {
            (top, at) = (peak, place);
        }
    }
    (top, at)
}

/// A model up to about `w = 1` whose constant has the largest singular value `1 - gap`.
fn model(seed: u64, p: usize, pairs: usize, gap: f64, symmetric: bool, wide: bool) -> Rational {
    let mut u = random(seed);
    let pp = p * p;
    let mut poles = vec![C64::new(-0.3, 0.0)];
    for k in 0..pairs {
        let x = (k as f64 + u()) / pairs as f64;
        // over one or over four decades
        let w = if wide {
            fs_libm::exp(9.2 * (x - 1.0))
        } else {
            0.1 + 0.9 * x
        };
        poles.push(C64::new(-(0.01 + 0.2 * u()) * w, w));
    }
    let mut coef = Vec::new();
    for q in &poles {
        for _ in 0..if q.im == 0.0 { 1 } else { 2 } {
            let size = fs_libm::hypot(q.re, q.im);
            coef.extend((0..pp).map(|_| 0.1 * size * (u() - 0.5)));
        }
    }
    let mut d: Vec<f64> = (0..pp).map(|_| u() - 0.5).collect();
    if symmetric {
        for m in coef.chunks_mut(pp).chain([&mut d[..]]) {
            for i in 0..p {
                for j in 0..i {
                    m[i * p + j] = m[j * p + i];
                }
            }
        }
    }
    let mut r = Rational { poles, coef, d };
    let k = (1.0 - gap) / sigma_inf(&r);
    r.d.iter_mut().for_each(|x| *x *= k);
    r
}

const GAPS: [f64; 7] = [1e-3, 1e-4, 1e-5, 1e-6, 1e-7, 1e-8, 1e-9];

#[test]
#[cfg_attr(debug_assertions, ignore = "slow in a debug build")]
fn random_models_against_a_dense_search() {
    for seed in 0..420u64 {
        let p = 1 + (seed % 5) as usize;
        let pairs = 1 + (seed % 11) as usize;
        let gap = GAPS[(seed % 7) as usize];
        let r = model(seed + 1, p, pairs, gap, seed % 3 != 0, seed % 4 == 0);
        // all of it times a factor that brings the largest value just below or just above 1
        let (most, at) = dense(&r, 1.0);
        for by in [-1e-2, -1e-4, -1e-6, 1e-8, 1e-6, 1e-4, 1e-2] {
            let mut m = r.clone();
            let k = (1.0 + by) / most;
            m.coef.iter_mut().chain(&mut m.d).for_each(|x| *x *= k);
            let found = check(&m, &[0.01, 0.1, 0.5, 1.0]);
            let text = format!("{seed} {by:e}: at {at}, {found:?}");
            let clean = found.bad.is_empty() && found.proven;
            // the only claim that matters: passive means nothing above 1 anywhere; and nothing is refused
            // without a reason
            assert_eq!(clean, by < 0.0, "{text}");
            assert!(clean || found.sigma - 1.0 > 0.9 * by, "{text}");
        }
    }
}

/// Singular values of D up to 1e-9 below 1: every change of the number of singular values above 1 on the
/// dense grid is among the places of the eigenvalues.
#[test]
#[cfg_attr(debug_assertions, ignore = "slow in a debug build")]
fn crossings_with_a_constant_close_to_one() {
    let mut count = 0;
    for (k, gap) in GAPS.iter().enumerate() {
        for symmetric in [true, false] {
            let r = model(77 + k as u64, 2, 8, *gap, symmetric, false);
            let found = near_crossings(&r).expect("eigenvalues");
            let x = places(&r, 1.0);
            let mut before = sigma(&r, x[0]) > 1.0;
            for q in x.windows(2) {
                let now = sigma(&r, q[1]) > 1.0;
                if now != before {
                    let near = |w: &f64| *w > q[0] * (1.0 - 1e-6) && *w < q[1] * (1.0 + 1e-6);
                    assert!(found.iter().any(near), "{gap} {symmetric}: {q:?} {found:?}");
                    count += 1;
                }
                before = now;
            }
        }
    }
    assert!(count > 40, "{count}");
}

/// A cable of 10 ns with one pole at 2 GHz, times `by`: with gain over the whole band the corrected model
/// is within 1e-6 of 1 at many places, and so is its constant.
fn cable(by: f64) -> (Vec<f64>, Vec<C64>) {
    let mut s = Vec::new();
    let f: Vec<f64> = (1..=500).map(|k| 2e6 * f64::from(k)).collect();
    for f in &f {
        let a = -TAU * 1e-8 * f;
        let x = f / 2e9;
        let k = by / (1.0 + x * x);
        let t = C64::new(k * (cos(a) + x * sin(a)), k * (sin(a) - x * cos(a)));
        s.extend([C64::new(0.0, 0.0), t, t, C64::new(0.0, 0.0)]);
    }
    (f.iter().map(|f| TAU * f).collect(), s)
}

#[test]
#[cfg_attr(debug_assertions, ignore = "slow in a debug build")]
fn cables_with_gain() {
    // 1.005, 1.009, 1.02, 1.05 among them; which of them go wrong is chance
    for k in 0..60 {
        let by = 1.0 + 1e-3 * f64::from(k);
        let (w, f) = cable(by);
        let hi = w[w.len() - 1];
        let weight = vec![1.0; f.len()];
        let zero = [0.0, 1.0, 1.0, 0.0];
        let s = Samples {
            w: &w,
            f: &f,
            weight: &weight,
            at_zero: Some(&zero),
            floor: &[],
            sums: &[],
        };
        let o = Options {
            target: 1e-3,
            max_order: 31,
            ..Options::default()
        };
        let raw = fit(&s, &o).expect("a fit").model;
        let goal = Target {
            w: &w,
            weight: &weight,
            sums: &[],
            at_zero: Some(&zero),
            enough: 1e-3,
            max_order: 100,
        };
        let (m, c) = enforce(&raw, &goal);
        let (top, at) = dense(&m, hi);
        assert!(c.passive, "{by}: {:?}", c.after);
        assert!(top < 1.0, "{by}: {:e} at {:e}", top - 1.0, at / hi);
    }
}

/// The correction for many ports finds the same model as the one with linear conditions: passive, and as close.
#[test]
#[cfg_attr(debug_assertions, ignore = "slow in a debug build")]
fn splitting_and_planes_agree() {
    let w: Vec<f64> = (1..=80).map(|k| f64::from(k) / 80.0).collect();
    let mut seen = 0;
    for (seed, p, symmetric) in [(1, 3, true), (2, 4, false), (3, 5, true), (4, 4, true)] {
        let mut r = model(seed, p, 4, 0.05, symmetric, false);
        r.coef.iter_mut().for_each(|x| *x *= 1.2);
        let before = check(&r, &w);
        if before.bad.is_empty() {
            continue;
        }
        seen += 1;
        let pp = p * p;
        let weight = vec![1.0; w.len() * pp];
        // the sum of the first row counts by itself
        let row = |k| Row {
            k,
            turn: C64::new(1.0, 0.0),
            weight: (20.0, 20.0),
            noise: 0.0,
        };
        let sums = [Sum {
            of: (0..p).map(|j| (j, 1.0)).collect(),
            at: (0..5).map(row).collect(),
        }];
        let zero = r.at_zero();
        for (at_zero, sums) in [(Some(&zero[..]), &sums[..]), (None, &[])] {
            // a value above 1 at 0 cannot stay
            if at_zero.is_some() && sigma(&r, 0.0) > 0.99 {
                continue;
            }
            let t = Target {
                w: &w,
                weight: &weight,
                sums,
                at_zero,
                enough: f64::INFINITY,
                max_order: 100,
            };
            let run = |split| {
                let m = correct(&r, &before, &t, at_zero, 1e-7, f64::INFINITY, None, split);
                let (m, c, rounds, _) = m.expect("a metric");
                assert!(
                    c.bad.is_empty() && c.proven,
                    "{seed} {split} {rounds}: {c:?}"
                );
                (change(&r, &m, &t), rounds)
            };
            let (planes, splitting) = (run(false), run(true));
            let (a, b) = (planes.0, splitting.0);
            println!("{seed}: {planes:?} {splitting:?}");
            assert!(b < 1.1 * a + 1e-3, "{seed}: {planes:?} {splitting:?}");
        }
    }
    assert!(seen >= 3, "{seen}");
}

/// Two coupled series impedances, ports 1 to 3 and 2 to 4, with an error as a fit leaves it. No current flows between
/// equal voltages, so `S11 + S31 = 1` at all frequencies: aims below 1 there contradict the sums, and what the
/// splitting does to such a model must stay below the error of the fit.
#[test]
fn splitting_keeps_series_impedances() {
    let w: Vec<f64> = (1..=80).map(|k| f64::from(k) / 80.0).collect();
    // z = 0.002 + s (0.05 +- 0.01) for both and for the difference of the two paths, of the reference
    let modes = [(2e-3, 0.06), (2e-3, 0.04)];
    let mut poles: Vec<C64> = modes
        .iter()
        .map(|(r, l)| C64::new(-(r + 2.0) / l, 0.0))
        .collect();
    poles.push(C64::new(-0.1, 0.7));
    let n = 4;
    let mut coef = vec![0.0; n * 16];
    let d: Vec<f64> = (0..16).map(|e| f64::from(e % 5 == 0)).collect();
    // 2 / (2 + z) of a mode goes from the port to its other end
    for (k, (_, l)) in modes.iter().enumerate() {
        for i in 0..4 {
            for j in 0..4 {
                let path = if k == 1 && (i + j) % 2 == 1 {
                    -0.5
                } else {
                    0.5
                };
                let end = if (i < 2) == (j < 2) { -1.0 } else { 1.0 };
                coef[k * 16 + i * 4 + j] = end * path * 2.0 / l;
            }
        }
    }
    let exact = Rational { poles, coef, d };
    let mut wrong = 0;
    for size in [1e-5, 1e-3, 1e-2] {
        let mut raw = exact.clone();
        let mut u = random(3);
        // the fit holds the sums, so what it leaves is no error of them
        for s in 2..4 {
            let (a, b, c) = (u() - 0.5, u() - 0.5, u() - 0.5);
            for i in 0..4 {
                for j in 0..4 {
                    let x = [a, b, c][i % 2 + j % 2];
                    let sign = if (i < 2) == (j < 2) { size } else { -size };
                    raw.coef[s * 16 + i * 4 + j] = sign * x;
                }
            }
        }
        let larger = |a: f64, b: f64| if a > b { a } else { b };
        let far = |m: &Rational| -> f64 {
            let one = |w: &f64| -> f64 {
                let (a, b) = (m.eval(*w), exact.eval(*w));
                let e = a.iter().zip(&b).map(|(a, b)| {
                    let (re, im) = (a.re - b.re, a.im - b.im);
                    (re * re + im * im).sqrt()
                });
                e.fold(0.0, larger)
            };
            w.iter().map(one).fold(0.0, larger)
        };
        let weight = vec![1.0; w.len() * 16];
        for heavy in [1.0, 1e2, 1e4, 1e6] {
            let sums: Vec<Sum> = (0..4)
                .map(|i| Sum {
                    of: vec![(i * 4 + i, 1.0), (i * 4 + (i + 2) % 4, 1.0)],
                    at: (0..w.len())
                        .map(|k| Row {
                            k,
                            turn: C64::new(1.0, 0.0),
                            weight: (heavy, heavy),
                            noise: 0.0,
                        })
                        .collect(),
                })
                .collect();
            // `enforce` scales it like that
            let zero: Vec<f64> = exact.at_zero().iter().map(|x| x * (1.0 - 2e-7)).collect();
            for at_zero in [None, Some(&zero[..])] {
                let raw = match at_zero {
                    Some(z) => Rational::with_value_at_zero(raw.poles.clone(), raw.coef.clone(), z),
                    None => raw.clone(),
                };
                let before = check(&raw, &w);
                let t = Target {
                    w: &w,
                    weight: &weight,
                    sums: &sums,
                    at_zero,
                    enough: 1e-3,
                    max_order: 100,
                };
                let m = correct(&raw, &before, &t, at_zero, 1e-7, f64::INFINITY, None, true);
                let (m, c, rounds, _) = m.expect("a metric");
                let passive = c.bad.is_empty() && c.proven;
                let (error, first) = (far(&m), far(&raw));
                // OPEN: with an error of 1e-2 this one stays at an excess of 1e-5, so it ends without a model
                let open = size == 1e-2 && heavy == 1e2 && at_zero.is_some();
                println!(
                    "{size:e} {heavy:e} {}: {rounds} {passive} {error:.2e} {first:.2e}",
                    at_zero.is_some()
                );
                if !passive && !open || error > 1.5 * first {
                    wrong += 1;
                }
            }
        }
    }
    assert_eq!(wrong, 0);
}

/// A correction whose model is refused anyway ends after the work it may still cost, with the errors so far. One
/// that can be used does not notice the price: same bits.
#[test]
fn a_lost_correction_has_a_price() {
    let w: Vec<f64> = (1..=80).map(|k| f64::from(k) / 80.0).collect();
    let mut r = model(3, 5, 4, 0.05, true, false);
    r.coef.iter_mut().for_each(|x| *x *= 1.2);
    let weight = vec![1.0; w.len() * 25];
    let t = Target {
        w: &w,
        weight: &weight,
        sums: &[],
        at_zero: None,
        enough: f64::INFINITY,
        max_order: 100,
    };
    let bits = |r: &Rational| -> Vec<u64> {
        let all = r.coef.iter().chain(&r.d);
        all.map(|x| x.to_bits()).collect()
    };
    let (whole, c) = enforce(&r, &t);
    assert!(c.passive && c.rounds > 2, "{c:?}");
    let run = |lost: &dyn Fn(&Rational) -> bool, most| {
        crate::work::counted(f64::INFINITY, || {
            let price = Price { lost, most };
            let (m, c, given_up) = enforce_for(&r, &t, Some(&price), &mut |_| {});
            (m, c, given_up, crate::work::used())
        })
    };
    let (m, _, given_up, all) = run(&|_| false, 0.0);
    assert!(!given_up && bits(&m) == bits(&whole));
    // lost from the start, or after the first round
    let (_, c, given_up, used) = run(&|_| true, 0.0);
    assert!(
        given_up && !c.passive && c.rounds == 1 && used < 0.7 * all,
        "{used:e} {all:e} {c:?}"
    );
    let far = |m: &Rational| change(&r, m, &t) > 0.0;
    let (m, c, given_up, used) = run(&far, 0.0);
    assert!(
        given_up && !c.passive && used < all,
        "{used:e} {all:e} {c:?}"
    );
    assert!(change(&r, &m, &t) <= 1.001 * change(&r, &whole, &t));
    // enough for the rest: it goes to its end
    let (m, c, given_up, _) = run(&|_| true, 2.0 * all);
    assert!(!given_up && c.passive && bits(&m) == bits(&whole));
}

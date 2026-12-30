use fs_ir::{HBin, HExpr, HFn};

use super::super::split::{Part, limit_at_dc, longest_delay, parts, split};
use super::History;

fn k(v: f64) -> HExpr {
    HExpr::K(v)
}
fn op(o: HBin, a: HExpr, b: HExpr) -> HExpr {
    HExpr::Bin(o, Box::new(a), Box::new(b))
}
fn mul(a: HExpr, b: HExpr) -> HExpr {
    op(HBin::Mul, a, b)
}
fn add(a: HExpr, b: HExpr) -> HExpr {
    op(HBin::Add, a, b)
}
fn div(a: HExpr, b: HExpr) -> HExpr {
    op(HBin::Div, a, b)
}
/// `exp(-s*t)`.
fn late(t: f64) -> HExpr {
    let arg = mul(HExpr::Neg(Box::new(HExpr::S)), k(t));
    HExpr::Fn(HFn::Exp, Box::new(arg))
}
/// `(1-exp(-s*t))/(s*t)`.
fn hold(t: f64) -> HExpr {
    div(op(HBin::Sub, k(1.0), late(t)), mul(HExpr::S, k(t)))
}
/// `1/(1+s*t)`.
fn lag(t: f64) -> HExpr {
    div(k(1.0), add(k(1.0), mul(HExpr::S, k(t))))
}
fn of(h: &HExpr) -> Vec<Part> {
    parts(&split(h).unwrap()).unwrap()
}
fn why(h: &HExpr) -> (&'static str, String) {
    let r = split(h).and_then(|t| parts(&t)).unwrap_err();
    (r.0, r.1)
}

#[test]
fn split_into_fractions_with_delays() {
    // a pure delay; a lag with a direct and a late path shares one state space
    let p = of(&late(1e-6));
    assert_eq!((p.len(), p[0].taps.clone()), (1, vec![(1e-6, 1.0)]));
    let h = add(lag(2e-6), mul(mul(k(-3.0), late(1e-6)), lag(2e-6)));
    let p = of(&h);
    assert_eq!(p.len(), 1);
    assert_eq!(p[0].taps, [(0.0, 1.0), (1e-6, -3.0)]);
    assert_eq!(longest_delay(&h), 1e-6);
    // powers and quotients of delays; exp(s*T) may cancel; T = 0 is no delay
    let h = op(HBin::Pow, late(1e-6), k(3.0));
    assert!((longest_delay(&h) - 3e-6).abs() < 1e-20);
    assert_eq!(longest_delay(&div(late(3e-6), late(1e-6))), 3e-6 - 1e-6);
    assert_eq!(longest_delay(&late(0.0)), 0.0);
    // zero-order hold: 0/0 at s = 0 has the limit 1, alone and before a filter
    for h in [
        hold(1e-6),
        mul(hold(1e-6), lag(1e-5)),
        mul(hold(1e-6), hold(3e-6)),
    ] {
        assert!((limit_at_dc(&h).unwrap() - 1.0).abs() < 1e-13);
        // the window has the size of the input, else no error test sees the states behind it
        for p in of(&h) {
            let w = p.window.unwrap();
            assert!((0.5..=2.0).contains(&w.dc.abs()), "{}", w.dc);
        }
    }
}

/// `H(s)` at a real `s` from the parts.
fn at(p: &[Part], s: f64) -> f64 {
    let poly = |c: &[f64]| c.iter().rev().fold(0.0, |y, c| y * s + c);
    p.iter().fold(0.0, |y, p| {
        let taps = p.taps.iter().map(|(t, c)| c * fs_libm::exp(-s * t));
        let mut x = taps.fold(0.0, |a, b| a + b);
        if let Some(w) = &p.window {
            let of = |t: &(f64, [f64; 4])| poly(&t.1) * fs_libm::exp(-s * t.0);
            x += w.taps.iter().map(of).fold(0.0, |a, b| a + b) / fs_libm::powi(s, w.m as i32);
        }
        y + x * poly(&p.num) / poly(&p.den)
    })
}

/// Poles at 0 that cancel only between different denominators, beside a direct path: that
/// path counted twice. A PI controller times (1 - delayed low pass), and the same over one denominator.
#[test]
fn poles_that_cancel_between_denominators() {
    let one = |t: f64| add(k(1.0), mul(HExpr::S, k(t)));
    let less = |a, b| op(HBin::Sub, a, b);
    let (a, b, c, t) = (1.5, 0.5, 2.0, 1.25);
    let pi = div(one(a), mul(HExpr::S, k(b)));
    let two = mul(pi, less(k(1.0), mul(late(t), lag(c))));
    let top = mul(one(a), less(one(c), late(t)));
    let same = div(top, mul(mul(HExpr::S, k(b)), one(c)));
    for h in [&two, &same] {
        let p = of(h);
        for s in [0.3, 1.0, 4.0] {
            let want = (1.0 + s * a) / (s * b) * (1.0 - fs_libm::exp(-s * t) / (1.0 + s * c));
            let v = at(&p, s);
            assert!((v / want - 1.0).abs() < 1e-12, "{s}: {v} {want}");
        }
        assert!((limit_at_dc(h).unwrap() - (t + c) / b).abs() < 1e-12);
    }
}

/// The mean of a constant is the constant, however long the delay before the window is.
#[test]
fn a_long_delay_keeps_the_gain_of_a_window() {
    let t = 250e-9;
    for n in 1..=4 {
        let w = op(HBin::Pow, hold(t), k(f64::from(n)));
        for d in [0.0, 1e-6, 1e-3, 1.7e-3, 0.1] {
            let h = mul(late(d), w.clone());
            let g = limit_at_dc(&h).unwrap();
            // (a delay of 0.1 s is known to 1.4e-17 s, the gain takes four of them to the 4th power)
            assert!((g - 1.0).abs() < 1e-12 + 2e-14 * d / t, "{n} {d}: {g}");
            let w = of(&h)[0].window.clone().unwrap();
            let lag = d + 0.5 * f64::from(n) * t;
            assert!((w.ramp / w.dc / lag + 1.0).abs() < 1e-9, "{n} {d}");
            // an integrator behind it still is one
            if n < 4 {
                assert_eq!(
                    why(&div(h, HExpr::S)).0,
                    "lt:laplace:singular-dc",
                    "{n} {d}"
                );
            }
        }
    }
}

#[test]
fn what_has_no_exact_form_is_refused_by_name() {
    let f = |f: HFn, x: HExpr| HExpr::Fn(f, Box::new(x));
    assert!(why(&f(HFn::Sqrt, HExpr::S)).1.contains("sqrt()"));
    assert!(why(&f(HFn::Tanh, HExpr::S)).1.contains("tanh()"));
    assert!(
        why(&f(HFn::Exp, mul(HExpr::S, HExpr::S)))
            .1
            .contains("exp()")
    );
    assert!(why(&op(HBin::Pow, k(2.0), HExpr::S)).1.contains("exponent"));
    assert_eq!(why(&late(-1e-6)).0, "lt:laplace:negative-delay");
    assert_eq!(why(&div(k(1.0), late(1e-6))).0, "lt:laplace:negative-delay");
    let den = add(k(1.0), mul(k(0.5), late(1e-6)));
    assert_eq!(why(&div(k(1.0), den)).0, "lt:laplace:delay-in-denominator");
    assert_eq!(why(&mul(HExpr::S, late(1e-6))).0, "lt:laplace:improper");
    // a pole at s = 0 that stays
    let h = div(late(1e-6), HExpr::S);
    assert_eq!(why(&h).0, "lt:laplace:singular-dc");
    let h = div(hold(1e-6), HExpr::S);
    assert_eq!(why(&h).0, "lt:laplace:singular-dc");
    let five = op(HBin::Pow, hold(1e-6), k(5.0));
    assert_eq!(why(&five).0, "lt:laplace:window");
}

fn history(p: &Part) -> History {
    let w = p.window.as_ref().unwrap();
    History::new(w.m, w.longest())
}

fn put(h: &mut History, t: f64, u: f64) {
    h.commit(t, u);
    h.drop_old();
}

/// The mean over one period of a periodic input is constant, also after a million periods, for a
/// step that no period holds a whole number of times.
#[test]
fn window_does_not_drift() {
    let t = 1e-6;
    for n in 1..=4 {
        let p = of(&op(HBin::Pow, hold(t), k(f64::from(n))));
        let w = p[0].window.as_ref().unwrap();
        let gain = p[0].num[0] / p[0].den[0];
        let mut h = history(&p[0]);
        put(&mut h, 0.0, 0.25);
        let mut worst: f64 = 0.0;
        let periods = if n == 1 { 1_000_000 } else { 20_000 };
        for i in 0..periods {
            // 1 for the first quarter, 0 after it, edges of 1 % and 0.7 %
            for (x, u) in [
                (0.01, 1.0),
                (0.17, 1.0),
                (0.25, 1.0),
                (0.257, 0.0),
                (1.0, 0.0),
            ] {
                let at = (f64::from(i) + x) * t;
                let (a, b) = h.window(w, at);
                if i > n {
                    let mean = 0.5 * (0.01 + 0.007) + 0.24;
                    let e = (gain * (a * u + b) - mean).abs();
                    assert!(e.is_finite());
                    worst = fs_spec::fmax(worst, e);
                }
                put(&mut h, at, u);
            }
        }
        // (the time itself is rounded to 1e-16 of the run)
        assert!(worst < 3e-10, "order {n}: {worst:e}");
        assert!(h.pts.len() < 40, "{}", h.pts.len());
    }
}

/// `u = 1 + 2 t` from t = 0 on gives `1 + 2 (t - T/2)` whatever the steps are, far below the delay
/// and far above it.
#[test]
fn window_and_tap_are_exact_on_a_ramp() {
    let t = 1e-3;
    for order in [1, 2, 3] {
        let p = of(&op(HBin::Pow, hold(t), k(f64::from(order))));
        let w = p[0].window.as_ref().unwrap();
        let gain = p[0].num[0] / p[0].den[0];
        let mut h = history(&p[0]);
        put(&mut h, 0.0, 1.0);
        let mut at = 0.0;
        let (mut narrow, mut e) = (w.clone(), [0.0; 2]);
        narrow.narrow = true;
        for i in 0..4000 {
            at += t * [0.013, 0.4, 7.0, 0.09, 1.0, 1e6, 0.5, 1e-6][i % 8];
            let u = 1.0 + 2.0 * at;
            let (a, b) = h.window(w, at);
            let (c, d) = h.tap(at, 0.3 * t);
            if at > 4.0 * t {
                let tol = 1e-11 * u;
                let want = u - f64::from(order) * t;
                e[0] = gain * (a * u + b) - want;
                let (a, b) = h.window(&narrow, at);
                e[1] = gain * (a * u + b) - want;
                assert!(e[0].abs() < tol && e[1].abs() < tol, "{i} {order}: {e:?}");
                assert!((c * u + d - (u - 0.6 * t)).abs() < tol);
            }
            put(&mut h, at, u);
        }
    }
}

/// A loop with a hold inside has a limit at 0 Hz too; a difference that vanishes there has none
/// that rounding could not fake.
#[test]
fn a_hold_inside_a_loop_has_a_limit() {
    let l = mul(k(4.0), mul(late(1e-5), hold(1e-5)));
    let g = limit_at_dc(&div(k(1.0), add(k(1.0), l.clone()))).unwrap();
    assert!((g - 0.2).abs() < 1e-12, "{g}");
    let less = op(HBin::Sub, k(1.0), hold(1e-5));
    assert_eq!(limit_at_dc(&div(HExpr::S, less)), None);
    assert_eq!(
        limit_at_dc(&div(k(1.0), add(k(1.0), div(l, HExpr::S)))),
        None
    );
}

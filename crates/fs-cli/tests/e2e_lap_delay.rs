//! End to end: Laplace sources with pure delays `exp(-s*T)` in `.tran` (fs-dev)
//! The references are closed forms of this file; the decks also run in
//! check mode (T0 = T1).
#![allow(clippy::disallowed_methods)] // closed forms from std, not from the code under test

mod common;

use common::{Run, interp, real, try_run_text};
use std::f64::consts::PI;

/// `method=gear`: rows without the output smoothing of the trapezoidal rule.
const PLAIN: &str = ".options method=gear plotwinsize=0 reltol=1e-4\n";

fn go(text: &str, args: &[&str]) -> Run {
    try_run_text("lapdelay", text, args).unwrap_or_else(|e| panic!("{e}\n{text}"))
}

fn run(text: &str) -> Run {
    go(text, &["--mode", "check"]);
    go(text, &["--raw-double"])
}

fn refusal(text: &str) -> String {
    match try_run_text("lapdelay", text, &[]) {
        Ok(_) => panic!("runs:\n{text}"),
        Err(e) => e,
    }
}

fn values<'a>(r: &'a Run, name: &str) -> (&'a [f64], &'a [f64]) {
    (
        real(&r.plots[0], "time"),
        real(&r.plots[0], &name.to_ascii_lowercase()),
    )
}

/// Largest distance of a column from `f`.
fn off(r: &Run, name: &str, f: impl Fn(f64) -> f64) -> f64 {
    let (t, y) = values(r, name);
    let mut worst = 0.0;
    for (t, y) in t.iter().zip(y) {
        let e = (y - f(t.abs())).abs();
        // (a NaN must not be lost)
        if e.is_nan() || e > worst {
            worst = e;
        }
    }
    worst
}

/// Response of `1/(1 + s tau)` (`tau = 0`: 1) to the ramp `t`.
fn ramp(t: f64, tau: f64) -> f64 {
    if t <= 0.0 {
        0.0
    } else if tau == 0.0 {
        t
    } else {
        t - tau * (1.0 - (-t / tau).exp())
    }
}

/// `a + b exp(-s T)/(1 + s tau)` and a zero-order hold, on a step with an edge of 1 us, a ramp and a
/// sine, as voltage and as current source, in both ways to write them.
#[test]
fn step_ramp_and_sine_follow_the_closed_form() {
    const T: f64 = 130e-6;
    const TAU: f64 = 50e-6;
    let h = "0.5+2*exp(-s*td)/(1+s*tau)";
    let z = "(1-exp(-s*td))/(s*td)";
    let deck = |src: &str| {
        format!(
            "* closed forms\n.param td=130u tau=50u\nVin a 0 {src}\nVoff o 0 0.3\n\
             E1 b 0 a 0 Laplace={h}\nRb b 0 1k\nG1 0 c a o Laplace={z}\nRc c 0 1\n\
             E2 d 0 LAPLACE {{2*V(a)-V(o)}} = {{{z}}}\nRd d 0 1k\n\
             .tran 0 1m 0 2u\n{PLAIN}.end\n"
        )
    };
    // piecewise linear inputs: slope changes and their times
    let pwl = |k: &[(f64, f64)], u0: f64, t: f64, r: &dyn Fn(f64) -> f64| -> f64 {
        k.iter().fold(u0, |y, (t0, dk)| y + dk * r(t - t0))
    };
    let hb = |t: f64| 0.5 * ramp(t, 0.0) + 2.0 * ramp(t - T, TAU);
    let hold = |t: f64| (t.max(0.0).powi(2) - (t - T).max(0.0).powi(2)) / (2.0 * T);
    let step = [(100e-6, 1e6), (101e-6, -1e6)];
    let slope = [(0.0, 1e3)];
    for (src, k) in [
        ("PWL(0 0 100u 0 101u 1)", &step[..]),
        ("PWL(0 0 1 1k)", &slope[..]),
    ] {
        let r = run(&deck(src));
        let e = off(&r, "V(b)", |t| pwl(k, 0.0, t, &hb));
        assert!(e < 1.5e-3, "{src} b {e:e}");
        // the window needs no integration: exact but for rounding
        let e = off(&r, "V(c)", |t| pwl(k, -0.3, t, &hold));
        assert!(e < 1e-9, "{src} c {e:e}");
        let e = off(&r, "V(d)", |t| 2.0 * pwl(k, 0.0, t, &hold) - 0.3);
        assert!(e < 1e-9, "{src} d {e:e}");
    }
    let r = run(&deck("SIN(0 1 3k)"));
    let w = 2.0 * PI * 3e3;
    // sin(w t) through the lag from rest
    let lag = |t: f64| {
        let d = 1.0 + (w * TAU).powi(2);
        ((w * t).sin() - w * TAU * (w * t).cos() + w * TAU * (-t / TAU).exp()) / d
    };
    let late = |t: f64| if t > T { lag(t - T) } else { 0.0 };
    let e = off(&r, "V(b)", |t| 0.5 * (w * t).sin() + 2.0 * late(t));
    assert!(e < 2e-3, "sine b {e:e}");
    let mean = |t: f64| (1.0 - (w * t.max(0.0)).cos()) / (w * T);
    let e = off(&r, "V(c)", |t| mean(t) - mean(t - T) - 0.3);
    assert!(e < 5e-4, "sine c {e:e}");
}

/// Edges come out of a pure delay as they went in, and a delay far below the step costs no steps.
#[test]
fn edges_arrive_and_short_delays_cost_nothing() {
    let deck = |t: f64| {
        format!(
            "* late pulses\nV1 a 0 PULSE(0 1 7u 10n 30n 11u 37u)\n\
             E1 b 0 a 0 Laplace=exp(-s*{t:e})\nR1 b 0 1k\n.tran 0 1m\n{PLAIN}.end\n"
        )
    };
    let pulse = |t: f64| {
        let t = (t - 7e-6).rem_euclid(37e-6);
        let up = (t / 10e-9).min(1.0);
        let down = ((t - 11.01e-6) / 30e-9).clamp(0.0, 1.0);
        up - down
    };
    let points = |r: &Run| values(r, "V(b)").0.len();
    let none = run(&deck(0.0));
    for t in [23.7e-6, 1.3e-6, 5e-9, 1e-12, 1e-15] {
        let r = run(&deck(t));
        let want = |x: f64| if x - t < 7e-6 { 0.0 } else { pulse(x - t) };
        // (a delay below the edge is seen on the chord of a step)
        let e = off(&r, "V(b)", want);
        assert!(e < 2e-3, "{t:e}: {e:e}");
        assert!(
            points(&r) < 5 * points(&none),
            "{t:e}: {} points",
            points(&r)
        );
    }
}

/// A switch edge lies on no breakpoint of a source; it is not stepped over when it arrives.
#[test]
fn an_edge_that_no_source_makes_arrives_sharp() {
    let r = run(&format!(
        "* comparator\nV1 a 0 SIN(0 1 1k)\nB1 c 0 V=if(V(a)>0.4,1,0)\nR1 c 0 1k\n\
         E1 b 0 c 0 Laplace=exp(-s*0.31m)\nR2 b 0 1k\n.tran 0 3m\n{PLAIN}.end\n"
    ));
    let (t, b) = values(&r, "V(b)");
    let c = values(&r, "V(c)").1;
    let area = |y: &[f64]| -> f64 {
        (1..t.len()).fold(0.0, |s, i| {
            s + 0.5 * (y[i] + y[i - 1]) * (t[i].abs() - t[i - 1].abs())
        })
    };
    // all three pulses are through
    let (b, c) = (area(b), area(c));
    assert!((b - c).abs() < 2e-3 * c, "{b} {c}");
}

#[test]
fn refused_by_name_with_the_way_out() {
    let deck = |h: &str| {
        format!(
            "* no\nV1 a 0 1\nE1 b 0 a 0 Laplace={h}\nR1 b 0 1k\n.param td=-1u\n.tran 1m\n.end\n"
        )
    };
    for (h, key, word) in [
        ("sqrt(s)", "lt:laplace:non-rational", "sqrt()"),
        ("tanh(s*1u)", "lt:laplace:non-rational", "tanh()"),
        ("exp(-sqrt(s))", "lt:laplace:non-rational", "sqrt()"),
        ("exp(-s*s)", "lt:laplace:non-rational", "exp()"),
        ("exp(-s*td)", "lt:laplace:negative-delay", "T >= 0"),
        (
            "1/(1+0.5*exp(-s*1u))",
            "lt:laplace:delay-in-denominator",
            "E2 x 0 y 0",
        ),
        ("exp(-s*1u)/s", "lt:laplace:singular-dc", "singular"),
        ("s*exp(-s*1u)", "lt:laplace:improper", "improper"),
    ] {
        let e = refusal(&deck(h));
        assert!(
            e.contains(key) && e.contains(word) && e.contains("e1"),
            "{h}: {e}"
        );
    }
    // the way out for a delay in the denominator
    let r = run(&format!(
        "* echo\nV1 u 0 PWL(0 0 1u 0 2u 1)\nE1 y 0 VALUE={{V(u)-0.5*V(x)}}\n\
         E2 x 0 y 0 Laplace=exp(-s*10u)\nR1 y 0 1k\nR2 x 0 1k\n.tran 0 100u\n{PLAIN}.end\n"
    ));
    let echo = |t: f64| {
        let u = |t: f64| ((t - 1e-6) / 1e-6).clamp(0.0, 1.0);
        (0..12).fold(0.0, |y, k| {
            y + (-0.5f64).powi(k) * u(t - 10e-6 * f64::from(k))
        })
    };
    let e = off(&r, "V(y)", echo);
    assert!(e < 1e-3, "{e:e}");
}

/// `.step` over the delay, 0 included; `.ic`, `uic` and `startup`.
#[test]
fn steps_and_starts() {
    let r = run(&format!(
        "* step\n.step param td list 0 3u 40u\nV1 a 0 PWL(0 0 10u 0 11u 1)\n\
         E1 b 0 a 0 Laplace=exp(-s*td)\nR1 b 0 1k\n.tran 0 100u\n{PLAIN}\
         .meas tran at WHEN V(b)=0.5\n.end\n"
    ));
    for want in ["1.05e-05", "1.35e-05", "5.05e-05"] {
        assert!(r.log.contains(want), "{want}: {}", r.log);
    }
    // the operating point stands for all times before it
    let body = "C1 a 0 1u\nR1 a 0 100\nE1 b 0 a 0 Laplace=2*exp(-s*50u)\nR2 b 0 1k\n";
    let fall = |t: f64| 2.0 * (-(t - 50e-6).max(0.0) / 100e-6).exp();
    let r = run(&format!(
        "* ic\n{body}.ic V(a)=1\n.tran 0 300u 0 1u\n{PLAIN}.end\n"
    ));
    let e = off(&r, "V(b)", fall);
    assert!(e < 2e-3, "ic {e:e}");
    // uic: from the capacitor's own value
    let uic = body.replace("1u\n", "1u IC=1\n");
    let r = run(&format!("* uic\n{uic}.tran 0 300u 0 1u uic\n{PLAIN}.end\n"));
    let (t, b) = values(&r, "V(b)");
    for x in [100e-6, 200e-6, 290e-6] {
        let y = interp(t, b, x);
        assert!((y - fall(x)).abs() < 4e-3, "uic {x:e}: {y}");
    }
    // startup: from 0, the source rises in 20 us
    let r = run(&format!(
        "* startup\nV1 a 0 3\nR1 a 0 1k\nE1 b 0 a 0 Laplace=exp(-s*50u)\nR2 b 0 1k\n\
         .tran 0 200u 0 1u startup\n{PLAIN}.end\n"
    ));
    let e = off(&r, "V(b)", |t| 3.0 * ((t - 50e-6) / 20e-6).clamp(0.0, 1.0));
    assert!(e < 5e-3, "startup {e:e}");
}

/// `.tran steady`: not before what entered the delay has come out, here 61.3 periods later; and with a
/// period that is no multiple of the delay.
#[test]
fn steady_waits_for_the_delay() {
    for (td, least) in [(613e-6, 613e-6), (3.7e-6, 0.0)] {
        let deck = |s: &str| {
            format!(
                "* steady\nV1 a 0 PULSE(0 1 1u 100n 100n 3u 10u)\nE1 b 0 a 0 Laplace=exp(-s*{td:e})\n\
                 R1 b c 1k\nC1 c 0 2n\n.tran 0 20m 0 {s}\n\
                 .options reltol=1e-5 plotwinsize=0\n.end\n"
            )
        };
        let r = go(&deck("steady"), &["--raw-double"]);
        assert!(r.log.contains("Steady state: stopped at"), "{}", r.log);
        let (t, c) = values(&r, "V(c)");
        // (the rows are the last periods only, from time 0)
        let at = r
            .log
            .split("stopped at t = ")
            .nth(1)
            .and_then(|l| l.split(' ').next());
        let at: f64 = at.unwrap().parse().unwrap();
        assert!(at > least, "{at}");
        let mean = (1..t.len()).fold(0.0, |s, i| {
            s + 0.5 * (c[i] + c[i - 1]) * (t[i].abs() - t[i - 1].abs())
        }) / (t[t.len() - 1].abs() - t[0].abs());
        // (the duty cycle; default tolerances give 0.314 without any delay)
        assert!((mean - 0.31).abs() < 5e-4, "{td:e}: {mean}");
    }
}

/// A complex number.
#[derive(Clone, Copy)]
struct Z(f64, f64);
impl Z {
    fn mul(self, o: Z) -> Z {
        Z(self.0 * o.0 - self.1 * o.1, self.0 * o.1 + self.1 * o.0)
    }
    fn div(self, o: Z) -> Z {
        let d = o.0 * o.0 + o.1 * o.1;
        Z(
            (self.0 * o.0 + self.1 * o.1) / d,
            (self.1 * o.0 - self.0 * o.1) / d,
        )
    }
    fn add(self, o: Z) -> Z {
        Z(self.0 + o.0, self.1 + o.1)
    }
    fn exp(self) -> Z {
        Z(self.0.exp() * self.1.cos(), self.0.exp() * self.1.sin())
    }
}

const L: f64 = 100e-6;
const R: f64 = 0.1;
const TS: f64 = 10e-6;
const KP: f64 = 4.0;

/// The loop gain of a sampled current loop: a computing delay of one period, a zero-order hold and
/// the choke, `K exp(-s Ts) (1-exp(-s Ts))/(s Ts) / (R + s L)`.
fn loop_gain(s: Z) -> Z {
    let late = Z(-s.0 * TS, -s.1 * TS).exp();
    let hold = Z(1.0 - late.0, -late.1).div(Z(s.0 * TS, s.1 * TS));
    Z(KP, 0.0).mul(late).mul(hold).div(Z(R + s.0 * L, s.1 * L))
}

fn current_loop(cards: &str, mode: &str) -> String {
    format!(
        "* sampled current loop\nVref r 0 {cards}\nE1 d 0 LAPLACE {{V(r)-V(i)}} = \
         {{4*exp(-s*10u)*(1-exp(-s*10u))/(s*10u)}}\n\
         {}\nL1 e f 100u Rser=0\nR1 f g 0.1\nH1 i 0 Vs 1\nVs g 0 0\n{mode}\n.end\n",
        if mode.contains(".fra") {
            "@1 d e fstart=5k fend=20k oct=10 pp0=10m"
        } else {
            "Vp d e 0"
        }
    )
}

/// The phase margin of a sampled current loop from `.loopgain`, `.fra` and the closed form, and the
/// ringing of `.tran` at the root of `1 + T(s)`.
#[test]
fn sampled_current_loop() {
    // crossover: |T| = 1
    let (mut lo, mut hi) = (1e3, 40e3);
    for _ in 0..60 {
        let f = 0.5 * (lo + hi);
        let t = loop_gain(Z(0.0, 2.0 * PI * f));
        if t.0.hypot(t.1) > 1.0 { lo = f } else { hi = f }
    }
    let t = loop_gain(Z(0.0, 2.0 * PI * lo));
    let margin = 180.0 + t.1.atan2(t.0).to_degrees();
    assert!((50.0..60.0).contains(&margin), "{margin}");
    let margin_of = |log: &str| -> f64 {
        let l = log
            .lines()
            .find(|l| l.contains("Phase Margin"))
            .unwrap_or_else(|| panic!("{log}"));
        let v = l
            .split("Phase Margin = ")
            .nth(1)
            .unwrap_or_else(|| panic!("{l}"));
        let end = v.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap();
        v[..end].parse().unwrap()
    };
    let r = go(
        &current_loop("0 AC 0", ".ac dec 200 100 40k\n.loopgain Vp"),
        &[],
    );
    let ac = margin_of(&r.log);
    assert!((ac - margin).abs() < 0.1, ".loopgain {ac}, {margin}");
    let r = go(&current_loop("0", ".fra"), &[]);
    let fra = margin_of(&r.log);
    assert!((fra - margin).abs() < 0.5, ".fra {fra}, {margin}");
    // the slowest pair of roots of 1 + T(s), by Newton's rule from the crossover
    let mut s = Z(-3e4, 2.0 * PI * lo);
    for _ in 0..50 {
        let g = |s: Z| loop_gain(s).add(Z(1.0, 0.0));
        let h = 1.0;
        let d = g(s.add(Z(h, 0.0))).add(g(s.add(Z(-h, 0.0))).mul(Z(-1.0, 0.0)));
        let step = g(s).div(Z(d.0 / (2.0 * h), d.1 / (2.0 * h)));
        s = Z(s.0 - step.0, s.1 - step.1);
    }
    assert!(s.0 < -1e3 && s.1 > 1e4, "{} {}", s.0, s.1);
    // the error of a step of the reference is a multiple of exp(s t): three values one twelfth of a
    // period apart fulfil its difference equation
    let r = run(&current_loop(
        "PWL(0 0 1u 0 1.1u 1)",
        &format!(".tran 0 400u 0 50n\n{PLAIN}"),
    ));
    let (t, i) = values(&r, "V(i)");
    let end = KP / (KP + R);
    let h = 2.0 * PI / s.1 / 12.0;
    let y = |x: f64| interp(t, i, x) - end;
    let (e, c) = ((s.0 * h).exp(), (s.1 * h).cos());
    for k in 0..12 {
        let x = 80e-6 + 4e-6 * f64::from(k);
        let (a, b, c0) = (y(x), y(x + h), y(x + 2.0 * h));
        let want = 2.0 * e * c * b - e * e * a;
        let size = 0.5 * (s.0 * x).exp();
        assert!(
            (c0 - want).abs() < 0.02 * size,
            "{x:e}: {c0:e} {want:e}, size {size:e}"
        );
    }
}

/// One deck with `.tran` and a small-signal analysis gives H(jw) of the closed form, and a zero-order
/// hold has the gain 1 at 0 Hz.
#[test]
fn small_signals() {
    let body = "V1 a 0 DC 0.7 AC 1\nE1 b 0 a 0 Laplace=0.5+0.5*exp(-s*0.1m)/(1+s*50u)\nR1 b 0 1k\n\
                E2 c 0 a 0 Laplace=(1-exp(-s*0.1m))/(s*0.1m)\nR2 c 0 1k\n";
    let r = go(&format!("* op\n{body}.op\n.end\n"), &[]);
    assert!(!r.log.contains("WARNING"), "{}", r.log);
    for (n, v) in [("V(b)", 0.7), ("V(c)", 0.7)] {
        let x = r.log.lines().find_map(|l| {
            let mut w = l.split_whitespace();
            (w.next()? == n).then(|| w.next()?.parse::<f64>().ok())?
        });
        assert!((x.unwrap() - v).abs() < 1e-12, "{n} {x:?}");
    }
    let r = go(&format!("* ac\n{body}.ac lin 3 1k 9k\n.end\n"), &[]);
    for (name, f) in [("v(b)", true), ("v(c)", false)] {
        for (k, (re, im)) in common::complex(&r.plots[0], name).iter().enumerate() {
            let w = 2.0 * PI * (1e3 + 4e3 * k as f64);
            let late = Z(0.0, -w * 1e-4).exp();
            let h = if f {
                late.div(Z(2.0, 2.0 * w * 5e-5)).add(Z(0.5, 0.0))
            } else {
                Z(1.0 - late.0, -late.1).div(Z(0.0, w * 1e-4))
            };
            let e = (re - h.0).hypot(im - h.1);
            assert!(e < 1e-12, "{name} {k}: {e:e}");
        }
    }
}

/// A moving average behind a delay, default options. The input has long been flat when the
/// pulse comes out, so the step has to look at what is on its way: the capacitor gets the area of the
/// pulse, 0.5 us, whatever filters it. And the mean of an RC ramp against its integral.
#[test]
fn a_pulse_on_its_way_to_a_window_is_not_stepped_over() {
    let r = go(
        "* pulse\nV1 x 0 PWL(0 0 5u 0 10u 5)\nB1 d 0 V=0.5*(tanh((V(x)-2)/20m)-tanh((V(x)-2.5)/20m))\n\
         R1 d r 1k\nC1 r 0 50p\nE1 y 0 r 0 Laplace=exp(-s*113u)*(1-exp(-s*50n))/(s*50n)\n\
         G1 0 q y 0 1m\nC2 q 0 1n\nR2 q 0 1g\n.tran 0 2m\n.end\n",
        &["--raw-double"],
    );
    let (t, q) = values(&r, "V(q)");
    let v = interp(t, q, 130e-6);
    assert!((v - 0.5).abs() < 1e-3, "{v}");
    let r = go(
        &format!(
            "* ramp\nV1 x 0 PWL(0 0 10u 0 10.1u 1)\nR1 x r 1k\nC1 r 0 1n\n\
             E1 y 0 r 0 Laplace=exp(-s*113u)*(1-exp(-s*200n))/(s*200n)\nR2 y 0 1k\n\
             .tran 0 200u\n{PLAIN}.end\n"
        ),
        &["--raw-double"],
    );
    let (t, y) = values(&r, "V(y)");
    // the RC answer 1 - e^(-x) (e^0.1 - 1) / 0.1 (x us after the start of the ramp), its mean over 0.2 us
    let want = |x: f64| 1.0 - (-x).exp() * (0.1f64.exp() - 1.0) / 0.1 * (0.2f64.exp() - 1.0) / 0.2;
    for x in [0.4, 1.15, 3.0] {
        let v = interp(t, y, 123e-6 + x * 1e-6);
        assert!((v - want(x)).abs() < 1e-3, "{x}: {v} {}", want(x));
    }
}

/// Every chord of a sine errs to the same side, so a moving average must not take steps that a
/// delay does not take: 10 kHz over 25 us, default options, rms 2/pi. A hold in a loop at 0 Hz.
#[test]
fn a_moving_average_follows_a_sine() {
    let want = 2.0 / PI;
    for late in ["", "exp(-s*2m)*"] {
        let r = go(
            &format!(
                "* mean\nV1 a 0 SIN(0 1 10k)\nE1 b 0 a 0 Laplace={late}(1-exp(-s*25u))/(s*25u)\n\
                 R1 b 0 1k\n.tran 0 5m 3m\n.meas tran v RMS V(b)\n.end\n"
            ),
            &["--raw-double"],
        );
        let v = common::meas_lines(r.log.lines())[0].1;
        // (0.8 % for a pure delay; 2.5 % before)
        assert!((v / want - 1.0).abs() < 1.8e-2, "{late}: {v}");
    }
    let r = go(
        "* loop\nV1 a 0 1\nE1 b 0 a 0 Laplace=1/(1+4*exp(-s*10u)*(1-exp(-s*10u))/(s*10u))\n\
         R1 b 0 1k\n.op\n.end\n",
        &["--raw-double"],
    );
    let v = real(&r.plots[0], "v(b)")[0];
    assert!(
        (v - 0.2).abs() < 1e-9 && !r.log.contains("WARNING"),
        "{v} {}",
        r.log
    );
}

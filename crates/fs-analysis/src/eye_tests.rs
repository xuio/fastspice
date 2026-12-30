//! Reference vectors of the `eye` analysis: synthetic NRZ signals whose eye has a closed form
//! (ideal trapezoid, injected sine jitter and level noise, the intersymbol interference of an RC
//! low-pass), the independence of the time step density, the mask at the exact edge, and the
//! failure paths.

use super::*;
use crate::input::{Run, RunSet, Signal};
use fs_libm::{exp, log as ln, sin};
use fs_spec::{fmax, fmin};

const T: f64 = 1e-9;

/// `n` bits of the 2^7 - 1 pseudo-random sequence x^7 + x^6 + 1.
fn prbs7(n: usize) -> Vec<bool> {
    let mut s = 0x7fu32;
    (0..n)
        .map(|_| {
            let b = ((s >> 6) ^ (s >> 5)) & 1;
            s = ((s << 1) | b) & 0x7f;
            b == 1
        })
        .collect()
}

/// A trapezoidal NRZ wave: bit k has level `lev(k, bit)` and starts at the crossing time `te(k)`,
/// straight edges of full length `tr` centred there.
fn nrz(
    bits: &[bool],
    tr: f64,
    te: impl Fn(usize) -> f64,
    lev: impl Fn(usize, bool) -> f64,
) -> (Vec<f64>, Vec<f64>) {
    let (mut x, mut y) = (vec![te(0) - 0.5 * T], vec![lev(0, bits[0])]);
    for k in 1..bits.len() {
        let (a, b) = (lev(k - 1, bits[k - 1]), lev(k, bits[k]));
        let t = te(k);
        for (d, f) in [(-0.5, 0.0), (-0.1, 0.4), (0.1, 0.6), (0.5, 1.0)] {
            x.push(t + d * tr);
            y.push(a + (b - a) * f);
        }
    }
    x.push(te(bits.len()));
    y.push(lev(bits.len() - 1, bits[bits.len() - 1]));
    (x, y)
}

fn grid_time(k: usize) -> f64 {
    k as f64 * T
}

fn logic(_: usize, b: bool) -> f64 {
    if b { 1.0 } else { 0.0 }
}

fn set(x: Vec<f64>, ys: Vec<(&str, Vec<f64>)>) -> RunSet {
    RunSet {
        source: "synthetic".into(),
        runs: vec![Run {
            step: 1,
            label: None,
            x,
            signals: ys
                .into_iter()
                .map(|(n, y)| Signal {
                    name: n.into(),
                    unit: "V".into(),
                    y,
                })
                .collect(),
        }],
    }
}

fn opts() -> EyeOptions {
    EyeOptions {
        signals: vec!["V(d)".into()],
        freq: Some(1.0 / T),
        bins: (40, 20),
        ..EyeOptions::default()
    }
}

fn run((x, y): (Vec<f64>, Vec<f64>), o: &EyeOptions) -> (SignalEye, EyeReport) {
    o.validate().unwrap();
    let r = analyze(&set(x, vec![("V(d)", y)]), o).unwrap();
    // the document is valid JSON whatever the result
    let j: serde_json::Value = serde_json::from_str(&r.json(false)).unwrap();
    assert_eq!(j["kind"], "eye");
    (r.runs[0].signals[0].clone(), r)
}

#[track_caller]
fn near(v: Option<f64>, want: f64, tol: f64) {
    let v = v.expect("a value");
    assert!((v - want).abs() <= tol, "{v:e} vs {want:e} (tol {tol:e})");
}

/// Population mean and standard deviation.
fn stat(v: &[f64]) -> (f64, f64) {
    let n = v.len() as f64;
    let m = v.iter().sum::<f64>() / n;
    let s = v.iter().map(|a| (a - m) * (a - m)).sum::<f64>() / n;
    (m, s.sqrt())
}

fn has(r: &EyeReport, s: &str) -> bool {
    r.notices().iter().any(|n| n.contains(s))
}

/// Ideal trapezoid 0.2 to 1.4 V, full edge 0.2 UI: every number is known.
#[test]
fn ideal_nrz() {
    let bits = prbs7(127);
    let w = nrz(&bits, 0.2 * T, grid_time, |_, b| if b { 1.4 } else { 0.2 });
    let (s, r) = run(w, &opts());
    assert_eq!(s.error, None);
    near(s.ui, T, 0.0);
    near(s.level1, 1.4, 1e-12);
    near(s.level0, 0.2, 1e-12);
    near(s.amplitude(), 1.2, 1e-12);
    near(s.sigma1, 0.0, 1e-12);
    near(s.height, 1.2, 1e-11);
    near(s.width, T, 1e-9 * T);
    near(s.crossing, 0.8, 1e-12);
    near(s.jitter_rms, 0.0, 1e-10 * T);
    near(s.rise.unwrap().mean, 0.6 * 0.2 * T, 1e-9 * T);
    near(s.fall.unwrap().mean, 0.6 * 0.2 * T, 1e-9 * T);
    near(s.open_height, 1.2, 1e-12);
    near(s.open_width, T, 1e-9 * T);
    // x = 0 is the crossing at a whole number of UI
    let k = s.t_ref.unwrap() / T;
    assert!((k - k.round()).abs() < 1e-9);
    // no spread: no Q, said so
    assert_eq!(s.q, None);
    assert!(has(&r, "no Q factor"));
    assert!(r.all_open() && !r.negative());
    // the counts are those of the bits whose 2 UI trace is in the record
    let k0 = k.round() as usize;
    let used = &bits[k0..k0 + s.bits()];
    assert_eq!(s.ones, used.iter().filter(|b| **b).count());
    // 10-90 % on request; the opening inside the edge at x = 0.05 (a quarter past the middle)
    let o = EyeOptions {
        rise: (10.0, 90.0),
        sample: 0.05,
        ..opts()
    };
    let (s, _) = run(
        nrz(&bits, 0.2 * T, grid_time, |_, b| if b { 1.4 } else { 0.2 }),
        &o,
    );
    near(s.rise.unwrap().mean, 0.8 * 0.2 * T, 1e-9 * T);
    near(s.open_height, 0.5 * 1.2, 1e-7);
}

/// Sine jitter on the edges: RMS and peak-peak of the injected values, A / sqrt(2) and 2 A.
#[test]
fn sine_jitter() {
    let bits = prbs7(1270);
    let a = 0.05 * T;
    let j = |k: usize| a * sin(TWO_PI * k as f64 * 0.0371);
    let w = nrz(&bits, 0.2 * T, |k| grid_time(k) + j(k), logic);
    let (s, _) = run(w, &opts());
    assert_eq!(s.error, None);
    let k0 = (s.t_ref.unwrap() / T).round() as usize;
    // at the measured crossing level, a little off 0.5, rising edges are that much later on their
    // ramp and falling ones earlier
    let off = (s.crossing.unwrap() - 0.5) * 0.2 * T;
    assert!(off.abs() < 0.01 * a);
    let inj: Vec<f64> = (k0..k0 + s.bits())
        .filter(|&k| k > 0 && bits[k] != bits[k - 1])
        .map(|k| j(k) + if bits[k] { off } else { -off })
        .collect();
    let (_, sd) = stat(&inj);
    let (mn, mx) = inj
        .iter()
        .fold((1.0f64, -1.0f64), |m, &v| (fmin(m.0, v), fmax(m.1, v)));
    near(s.jitter_rms, sd, 1e-6 * a);
    near(s.jitter_pkpk, mx - mn, 1e-6 * a);
    near(s.jitter_rms, a / 2f64.sqrt(), 0.03 * a);
    near(s.jitter_pkpk, 2.0 * a, 0.01 * a);
    near(s.width, T - 6.0 * sd, 1e-5 * a);
    near(s.open_width, T - (mx - mn), 1e-6 * a);
}

/// Level noise per bit: sigma, Q and height are the statistics of the injected levels.
#[test]
fn level_noise() {
    let bits = prbs7(1270);
    // a deterministic spread, different on both levels
    let d = |k: usize| sin(1.0 + 2.399_963 * k as f64);
    let lev = |k: usize, b: bool| if b { 1.0 + 0.03 * d(k) } else { 0.02 * d(k) };
    // equal bits change level at their boundary too: keep that ramp out of the central 20 %
    let (s, _) = run(nrz(&bits, 0.2 * T, grid_time, lev), &opts());
    let k0 = (s.t_ref.unwrap() / T).round() as usize;
    let of = |want: bool| -> Vec<f64> {
        (k0..k0 + s.bits())
            .filter(|&k| bits[k] == want)
            .map(|k| lev(k, want))
            .collect()
    };
    let ((m1, s1), (m0, s0)) = (stat(&of(true)), stat(&of(false)));
    near(s.level1, m1, 1e-12);
    near(s.level0, m0, 1e-12);
    near(s.sigma1, s1, 1e-12);
    near(s.sigma0, s0, 1e-12);
    near(s.q, (m1 - m0) / (s1 + s0), 1e-8);
    near(s.height, (m1 - 3.0 * s1) - (m0 + 3.0 * s0), 1e-11);
    let low = of(true).into_iter().fold(9.0, fmin);
    let high = of(false).into_iter().fold(-9.0, fmax);
    near(s.open_height, low - high, 1e-12);
}

/// The response of an RC low-pass (time constant `tau`) to ideal steps, sampled `per` times per
/// bit with uneven steps.
fn rc(bits: &[bool], tau: f64, per: usize) -> (Vec<f64>, Vec<f64>) {
    let (mut x, mut y) = (vec![0.0], vec![logic(0, bits[0])]);
    let mut v = logic(0, bits[0]);
    for (k, &b) in bits.iter().enumerate() {
        let to = logic(0, b);
        for i in 1..=per {
            let f = i as f64 / per as f64;
            let f = 0.5 * f * (1.0 + f); // finer after the edge, as an adaptive step
            x.push((k as f64 + f) * T);
            y.push(to + (v - to) * exp(-f * T / tau));
        }
        v = to + (v - to) * exp(-T / tau);
    }
    (x, y)
}

/// Pattern with every worst case of a one-pole channel: long runs, then single bits.
fn worst_pattern() -> Vec<bool> {
    let mut b = vec![];
    for r in 0..3 {
        b.extend(vec![r % 2 == 0; 20]);
        for v in [false, true] {
            b.extend(vec![v; 20]);
            b.push(!v);
            b.extend(vec![v; 20]);
            b.extend(prbs7(127));
        }
    }
    b
}

/// ISI of an RC: worst pattern = one bit after a long run of the other value. At the time s
/// after the ideal edge the opening is 1 - 2 exp(-s / tau); the crossings spread from
/// tau ln 2 (after a long run) to tau ln(2 (1 - exp(-T / tau))) (after a single bit).
#[test]
fn rc_isi_worst_pattern() {
    let tau = 0.5 * T;
    let per = 400;
    let (s, _) = run(rc(&worst_pattern(), tau, per), &opts());
    assert_eq!(s.error, None);
    // straight-line interpolation error: h^2 / 8 max |y''|, h <= 1.5 T / per
    let h = 1.5 * T / per as f64;
    let err = h * h / 8.0 / (tau * tau);
    let delay = s.t_ref.unwrap() - (s.t_ref.unwrap() / T).floor() * T;
    let want = 1.0 - 2.0 * exp(-(0.5 * T + delay) / tau);
    near(s.open_height, want, 2.0 * err + 1e-9);
    near(s.crossing, 0.5, 0.02);
    // spread at the measured crossing level c: rising edges from 0 or from the residue of a 1
    let c = s.crossing.unwrap();
    let e = exp(-T / tau);
    let rise = [tau * ln(1.0 / (1.0 - c)), tau * ln((1.0 - e) / (1.0 - c))];
    let fall = [tau * ln(1.0 / c), tau * ln((1.0 - e) / c)];
    let all = [rise[0], rise[1], fall[0], fall[1]];
    let mx = all.into_iter().fold(0.0, fmax);
    let mn = all.into_iter().fold(T, fmin);
    near(s.jitter_pkpk, mx - mn, 4.0 * tau * err + 1e-9 * T);
    // exponential edge from a long run: 20-80 % takes tau ln 4; the shorter swings are faster
    let r = s.rise.unwrap().mean.unwrap();
    assert!(r < tau * ln(4.0) && r > 0.7 * tau * ln(4.0), "{r:e}");
}

/// The same waveform with other time points: extra points on the straight lines change nothing
/// but rounding; a coarser sampling of a curve stays within its interpolation error.
#[test]
fn step_density_independent() {
    let list = |s: &SignalEye| -> Vec<f64> {
        [
            s.level1,
            s.level0,
            s.sigma1,
            s.sigma0,
            s.height,
            s.open_height,
            s.crossing,
            s.width.map(|v| v / T),
            s.open_width.map(|v| v / T),
            s.jitter_rms.map(|v| v / T),
            s.rise.unwrap().mean.map(|v| v / T),
            s.fall.unwrap().mean.map(|v| v / T),
        ]
        .into_iter()
        .map(|v| v.unwrap())
        .collect()
    };
    let bits = prbs7(300);
    let te = |k: usize| grid_time(k) + 0.02 * T * sin(k as f64);
    let lev = |k: usize, b: bool| logic(k, b) + 0.02 * sin(3.0 * k as f64);
    let (x, y) = nrz(&bits, 0.3 * T, te, lev);
    let (mut xd, mut yd) = (vec![x[0]], vec![y[0]]);
    for i in 1..x.len() {
        // 0 to 12 extra points, uneven
        let n = 1 + (i * 7) % 13;
        for j in 1..=n {
            let f = (j as f64 / n as f64).sqrt();
            xd.push(x[i - 1] + (x[i] - x[i - 1]) * f);
            yd.push(y[i - 1] + (y[i] - y[i - 1]) * f);
        }
    }
    let (a, ra) = run((x, y), &opts());
    let (b, rb) = run((xd, yd), &opts());
    for (i, (p, q)) in list(&a).iter().zip(list(&b)).enumerate() {
        assert!((p - q).abs() < 1e-9, "{i}: {p:e} {q:e}");
    }
    let g = |r: &EyeReport| r.runs[0].signals[0].grid.clone().unwrap();
    let (ga, gb) = (g(&ra), g(&rb));
    for (p, q) in ga.density.iter().zip(&gb.density) {
        assert!((p - q).abs() < 1e-7, "{p:e} {q:e}");
    }
    // the RC eye at 50 and at 400 points per bit
    let tau = 0.4 * T;
    let (a, _) = run(rc(&worst_pattern(), tau, 50), &opts());
    let (b, _) = run(rc(&worst_pattern(), tau, 400), &opts());
    let h = 1.5 * T / 50.0;
    let bound = 8.0 * h * h / 8.0 / (tau * tau);
    for (i, (p, q)) in list(&a).iter().zip(list(&b)).enumerate() {
        assert!((p - q).abs() < bound, "{i}: {p:e} {q:e} bound {bound:e}");
    }
}

fn mask(text: &str) -> Mask {
    Mask::parse(text, &|s| s.parse().ok()).unwrap()
}

fn masked(text: &str, margin: Option<f64>) -> (MaskResult, EyeReport) {
    let bits = prbs7(127);
    let o = EyeOptions {
        mask: Some(mask(text)),
        margin,
        ..opts()
    };
    let (s, r) = run(nrz(&bits, 0.2 * T, grid_time, logic), &o);
    (s.mask.expect("a mask result"), r)
}

/// The trapezoid passes (0, 0.5) and stays at 1 and 0: a diamond with its corners there touches
/// it (no hit); any growth hits, any shrinking clears.
#[test]
fn mask_exact_edge() {
    let touch = "polygon 0,0.5 0.5,1 1,0.5 0.5,0";
    let (m, r) = masked(touch, None);
    assert!(m.pass(), "{m:?}");
    assert_eq!(r.mask_pass(), Some(true));
    assert!(m.max_margin.unwrap().abs() < 1e-9);
    let (m, r) = masked(touch, Some(1e-4));
    assert_eq!(m.hits, m.bits);
    assert!(r.negative());
    let f = m.first.unwrap();
    assert!(f[0] > 0.0 && (-0.5..=1.5).contains(&f[1]));
    let (m, _) = masked(touch, Some(-1e-4));
    assert!(m.pass());
    // diamond 0.25..0.75 UI, 0.3..0.7: the corner on the crossing first, at scale 0.5 / 0.25
    let (m, _) = masked(
        "margin 99.9\npolygon 0.25,0.5 0.5,0.7 0.75,0.5 0.5,0.3",
        None,
    );
    assert!(m.pass());
    assert!((m.max_margin.unwrap() - 1.0).abs() < 1e-9);
    let (m, _) = masked("polygon 0.25,0.5 0.5,0.7 0.75,0.5 0.5,0.3", Some(100.1));
    assert!(!m.pass() && m.margin == 100.1);
    // limits: exactly on the levels passes, inside them hits; the margin moves them inwards
    let (m, _) = masked("top 1\nbottom 0", None);
    assert!(m.pass() && m.max_margin.is_none());
    let (m, _) = masked("top 1.5\nbottom -0.25", Some(99.999));
    assert!(m.pass());
    assert!((m.max_margin.unwrap() - 1.0).abs() < 1e-9);
    let (m, _) = masked("top 0.99", None);
    assert!(m.hits > 0 && m.hits < m.bits, "only bits that touch a 1");
    // the same diamond in seconds and in normalized levels
    let (m, _) = masked(
        "x s\ny norm\npolygon 0.25e-9,0.5 0.5e-9,0.7 0.75e-9,0.5 0.5e-9,0.3",
        None,
    );
    assert!((m.max_margin.unwrap() - 1.0).abs() < 1e-9);
}

/// One bit sags to the threshold at the eye centre. A mask with limits only does not see
/// that; the closed eye is a negative result all the same.
#[test]
fn closed_eye_is_negative_whatever_the_mask_says() {
    let bits = prbs7(127);
    let k = (40..).find(|&k| bits[k]).unwrap();
    let o = EyeOptions {
        mask: Some(mask("top 1.5\nbottom -0.5")),
        ..opts()
    };
    for (sag, open) in [(0.9, true), (0.5, false)] {
        let (mut x, mut y) = nrz(&bits, 0.2 * T, grid_time, logic);
        let i = x.partition_point(|&v| v < (k as f64 + 0.4) * T);
        x.splice(i..i, [0.4, 0.5, 0.6].map(|f| (k as f64 + f) * T));
        y.splice(i..i, [1.0, sag, 1.0]);
        let (s, r) = run((x, y), &o);
        assert_eq!(r.mask_pass(), Some(true), "{:?}", r.notices());
        assert!(s.error.is_none() && s.open() == open, "{s:?}");
        assert_eq!(r.negative(), !open);
    }
}

/// One overshoot to 1.3 V in bit 40: one top hit, at the time the ramp passes the limit.
#[test]
fn mask_first_hit() {
    let bits = prbs7(127);
    let k = (40..).find(|&k| bits[k]).unwrap();
    let (mut x, mut y) = nrz(&bits, 0.2 * T, grid_time, logic);
    let i = x.partition_point(|&v| v < (k as f64 + 0.4) * T);
    let at = |f: f64| (k as f64 + f) * T;
    x.splice(i..i, [at(0.4), at(0.5), at(0.6)]);
    y.splice(i..i, [1.0, 1.3, 1.0]);
    let o = EyeOptions {
        mask: Some(mask(
            "top 1.15 # overshoot\npolygon 0.4,0.5 0.5,0.6 0.6,0.5 0.5,0.4",
        )),
        ..opts()
    };
    let (s, r) = run((x, y), &o);
    let m = s.mask.unwrap();
    assert_eq!((m.hits, m.regions.len()), (1, 2));
    assert_eq!((m.regions[0].hits, m.regions[1].hits), (0, 1));
    let f = m.first.unwrap();
    assert!((f[0] - at(0.45)).abs() < 1e-6 * T, "{f:?}");
    assert!((f[1] - 0.45).abs() < 1e-6 && (f[2] - 1.15).abs() < 1e-6);
    // largest passing margin: negative, the limit back at the peak
    let l1 = s.level1.unwrap();
    assert!((m.max_margin.unwrap() - (1.15 - 1.3) / (1.15 - l1)).abs() < 1e-9);
    let j: serde_json::Value = serde_json::from_str(&r.json(false)).unwrap();
    assert_eq!(j["summary"]["mask_pass"], false);
    assert_eq!(j["summary"]["mask_first_hit"]["step"], 1);
    assert!(r.meas_lines().contains("mask(V(d))=FAIL: 1 of "));
}

#[test]
fn mask_file_errors() {
    let e = |t: &str| Mask::parse(t, &|s| s.parse().ok()).unwrap_err();
    for (t, want) in [
        ("# nothing\n", "empty"),
        ("top x", "line 1: x: not a number"),
        ("top 1\ntop 2", "line 2: a second 'top'"),
        ("top 1 2", "with one value"),
        ("roof 1", "unknown statement"),
        ("x mm", "need ui or s"),
        ("y mm", "need volt or norm"),
        ("margin -100\ntop 1", "more than -100"),
        ("top 0\nbottom 1", "not above"),
        ("polygon 0,0 1,1", "3 or more"),
        ("polygon 0,0 0.5,0.5 1,1", "no area"),
        ("polygon 0,0 0.5 1,1", "vertex X,Y"),
        ("polygon 0,0 1,0 0.5,0.1 0.5,1", "not convex"),
        ("polygon 0,0 1,1 1,0 0,1", "no area"),
        ("polygon 0,0 1,0 1,0 0,1", "repeated"),
        ("polygon 0,0 2,0 1,1", "outside the 2 UI"),
    ] {
        assert!(e(t).contains(want), "{t:?}: {}", e(t));
    }
    // both directions, comments, percent sign, mixed case
    let m = mask("X UI\nMargin 10% # ten\nPolygon 0.4,0 0.6,0 0.5,1\npolygon 0.5,1 0.6,0 0.4,0");
    assert_eq!((m.margin, m.polygons.len()), (10.0, 2));
}

/// Jitter common to clock and data cancels when the clock triggers the eye.
#[test]
fn clock_trigger() {
    let bits = prbs7(400);
    let c = |k: usize| grid_time(k) + 0.04 * T * sin(0.7 * k as f64);
    let (xd, yd) = nrz(&bits, 0.2 * T, |k| c(k) + 0.3 * T, logic);
    // clock: a rising edge at c(k), back half a bit later, on the data's time axis
    let mut x = xd.clone();
    for k in 1..399 {
        for d in [-0.05, 0.05, 0.45, 0.55] {
            x.push(c(k) + d * T);
        }
    }
    x.sort_by(f64::total_cmp);
    x.retain(|&t| t >= xd[0] && t <= *xd.last().unwrap());
    let y: Vec<f64> = x.iter().map(|&t| value_at(&xd, &yd, t)).collect();
    let yc: Vec<f64> = x
        .iter()
        .map(|&t| {
            let k = ((t / T + 0.2).floor() as usize).clamp(1, 398);
            let u = (t - c(k)) / T;
            (10.0 * u + 0.5).clamp(0.0, 1.0) - (10.0 * (u - 0.5) + 0.5).clamp(0.0, 1.0)
        })
        .collect();
    let rs = set(x, vec![("V(d)", y), ("V(c)", yc)]);
    let o = EyeOptions {
        freq: None,
        clock: Some("v(C)".into()),
        ..opts()
    };
    o.validate().unwrap();
    let r = analyze(&rs, &o).unwrap();
    let s = &r.runs[0].signals[0];
    assert_eq!(s.error, None);
    near(s.jitter_rms, 0.0, 1e-6 * T);
    near(s.ui, T, 1e-3 * T);
    let ck = s.clock.as_ref().unwrap();
    assert!((ck.edge_ui - 0.7).abs() < 1e-3, "{ck:?}");
    // the fixed grid shows it
    let r = analyze(&rs, &opts()).unwrap();
    near(
        r.runs[0].signals[0].jitter_rms,
        0.04 * T / 2f64.sqrt(),
        0.003 * T,
    );
    // an unusable clock is a failure with the reason
    let o = EyeOptions {
        clock: Some("V(d)".into()),
        ..o
    };
    let r = analyze(&rs, &o).unwrap();
    assert!(has(&r, "clock V(d): irregular clock"), "{:?}", r.notices());
    assert!(r.negative() && !r.all_ok());
}

#[test]
fn unit_interval_measured_or_fitted() {
    let bits = prbs7(400);
    let te = |k: usize| grid_time(k) + 0.03 * T * sin(k as f64);
    let w = || nrz(&bits, 0.2 * T, te, logic);
    let o = EyeOptions {
        freq: None,
        ..opts()
    };
    let (s, r) = run(w(), &o);
    near(s.ui, T, 1e-3 * T);
    assert!(has(&r, "unit interval measured from the edges"));
    let o = EyeOptions {
        freq: Some(1.001 / T),
        reference: Some(Reference::Fit),
        ..opts()
    };
    let (s, r) = run(w(), &o);
    near(s.ui, T, 1e-3 * T);
    assert!(!has(&r, "unit interval measured"));
    // a 1010 pattern: the rate is ambiguous, said so
    let alt: Vec<bool> = (0..60).map(|k| k % 2 == 1).collect();
    let o = EyeOptions {
        freq: None,
        ..opts()
    };
    let (_, r) = run(nrz(&alt, 0.2 * T, grid_time, logic), &o);
    assert!(has(&r, "may be a multiple"));
    // a wrong bit rate has no eye
    let o = EyeOptions {
        freq: Some(1.37 / T),
        ..opts()
    };
    let (s, r) = run(w(), &o);
    assert!(s.error.unwrap().contains("no common phase"));
    assert!(s.level1.is_none() && r.negative());
}

#[test]
fn no_eye_is_null_and_loud() {
    let bits = prbs7(127);
    let w = || nrz(&bits, 0.2 * T, grid_time, logic);
    let fails = |w: (Vec<f64>, Vec<f64>), o: &EyeOptions, want: &str| {
        let (s, r) = run(w, o);
        let e = s.error.clone().unwrap_or_default();
        assert!(e.contains(want), "{want}: {e}");
        assert!(s.height.is_none() && s.q.is_none() && s.grid.is_none() && r.negative());
        assert!(r.meas_lines().contains("eye(V(d)): FAILED: "));
    };
    fails((vec![0.0, 1e-6], vec![1.0, 1.0]), &opts(), "constant");
    fails((vec![0.0, 1e-6], vec![0.0, 1.0]), &opts(), "too few edges");
    let short = EyeOptions {
        from: Some(40.0 * T),
        to: Some(49.0 * T),
        ..opts()
    };
    fails(w(), &short, "too few bits");
    let (x, mut y) = w();
    y[9] = f64::NAN;
    fails((x, y), &opts(), "not finite at point 9");
    let fast = EyeOptions {
        freq: Some(1e18),
        ..opts()
    };
    fails(w(), &fast, "at most");
    let high = EyeOptions {
        level: Some(3.0),
        ..opts()
    };
    fails(w(), &high, "too few edges");
    // closed by ISI: T = 0.3 tau (the worst pattern closes at T = tau ln 2)
    let (s, r) = run(rc(&worst_pattern(), T / 0.3, 60), &opts());
    assert!(
        s.open_height.is_none() && s.height.is_none() && s.q.is_none(),
        "{s:?}"
    );
    assert!(!s.open() && r.negative() && has(&r, "eye closed"));
    // no signal of that name
    let o = EyeOptions {
        signals: vec!["V(x)".into()],
        ..opts()
    };
    let (x, y) = w();
    let r = analyze(&set(x, vec![("V(d)", y)]), &o).unwrap();
    assert!(!r.all_ok() && has(&r, "not in the run"));
}

/// Every time bin holds all traces once; at the eye centre the ones and zeros sit in the bins
/// of their levels; the binary is the same grid.
#[test]
fn density_grid() {
    let bits = prbs7(127);
    let o = EyeOptions {
        range: Some((-0.25, 1.25)),
        bins: (20, 15),
        ..opts()
    };
    let (s, r) = run(nrz(&bits, 0.2 * T, grid_time, logic), &o);
    let g = s.grid.clone().unwrap();
    for c in g.density.chunks(15) {
        assert!((c.iter().sum::<f64>() - 1.0).abs() < 1e-9);
    }
    // time bin 10 is x = 0.5 to 0.6; level bins of 0.1 from -0.25: 0 in bin 2, 1 in bin 12
    let c = &g.density[10 * 15..11 * 15];
    let n = s.bits() as f64;
    assert!((c[2] - s.zeros as f64 / n).abs() < 1e-9);
    assert!((c[12] - s.ones as f64 / n).abs() < 1e-9);
    // x = 0 to 0.1 is the second half of an edge: 0.5 V, so 0.1 V is 1/5 of the bin's time;
    // the rising edges are in bin 9, the falling ones in bin 5
    let c = &g.density[5 * 15..6 * 15];
    let up_down = (s.rising + s.falling) as f64 / n;
    assert!((c[9] + c[5] - 0.2 * up_down).abs() < 1e-9, "{c:?}");
    let b = r.bin();
    assert_eq!(b.len(), 4 * 20 * 15);
    let at = 4 * (10 * 15 + 12);
    let v = f32::from_le_bytes(b[at..at + 4].try_into().unwrap());
    assert_eq!(v, g.density[10 * 15 + 12] as f32);
    let j: serde_json::Value = serde_json::from_str(&r.json(true)).unwrap();
    let jg = &j["runs"][0]["signals"][0]["grid"];
    assert!(jg["density"].is_null() && jg["offset"] == 0);
    // a range that cuts the traces is said
    let o = EyeOptions {
        range: Some((-0.25, 0.5)),
        ..o
    };
    let (_, r) = run(nrz(&bits, 0.2 * T, grid_time, logic), &o);
    assert!(has(&r, "outside the level range"));
    // size guard
    let o = EyeOptions {
        max_cells: 100,
        ..opts()
    };
    let (x, y) = nrz(&bits, 0.2 * T, grid_time, logic);
    let e = analyze(&set(x, vec![("V(d)", y)]), &o).unwrap_err();
    assert!(e.contains("--max-cells 100"), "{e}");
}

/// Clock edges alternately 0.8 and 1.2 UI apart (the fitted UI is 1 ns), the data switch with them.
/// One dip to -1.4 V at 9.9 ns, in the bit from 9.8 ns on.
fn uneven_clock() -> RunSet {
    let (mut x, mut y) = (vec![0.0], vec![-1.0]);
    for j in 0..21 {
        let t = f64::from(1 + j) - if j % 2 == 1 { 0.2 } else { 0.0 };
        for d in [-0.025, -0.015, 0.015, 0.025] {
            x.push((t + d) * T);
            y.push(d / 0.025 * if j % 2 == 0 { 1.0 } else { -1.0 });
        }
    }
    let at = x.partition_point(|v| *v < 9.86 * T);
    let mut ring = y.clone();
    for (k, (t, v)) in [(9.86, -1.0), (9.90, -1.4), (9.94, -1.0)]
        .into_iter()
        .enumerate()
    {
        x.insert(at + k, t * T);
        y.insert(at + k, -1.0);
        ring.insert(at + k, v);
    }
    x.push(21.55 * T);
    y.push(1.0);
    ring.push(1.0);
    set(
        x,
        vec![("V(ck)", y.clone()), ("V(d)", y), ("V(ring)", ring)],
    )
}

fn clocked(signal: &str) -> EyeOptions {
    EyeOptions {
        signals: vec![signal.into()],
        clock: Some("V(ck)".into()),
        edges: Some(Edges::Both),
        level: Some(0.0),
        grid: false,
        ..EyeOptions::default()
    }
}

#[test]
fn the_shortest_bit_ends_the_opening() {
    // The feedback of the next bit comes 0.8 UI after the start of a short one
    let o = EyeOptions {
        dfe: vec![0.05],
        ..clocked("V(d)")
    };
    let r = analyze(&uneven_clock(), &o).unwrap();
    near(r.runs[0].signals[0].open_width, 0.8 * T, 2e-6 * T);
    // sampled after that time there is no opening
    let r = analyze(&uneven_clock(), &EyeOptions { sample: 0.9, ..o }).unwrap();
    let s = &r.runs[0].signals[0];
    assert!(s.open_width.is_none() && !s.open(), "{:?}", s.open_width);
}

#[test]
fn an_instant_belongs_to_one_bit() {
    // The dip is 0.1 ns after the start of its bit and within 1 UI of the one before
    let o = EyeOptions {
        mask: Some(mask("bottom -1.2\n")),
        ..clocked("V(ring)")
    };
    let r = analyze(&uneven_clock(), &o).unwrap();
    let m = r.runs[0].signals[0].mask.clone().unwrap();
    assert_eq!(m.hits, 1);
    let [t, u, v] = m.first.unwrap();
    assert!((t - 9.88 * T).abs() < 1e-6 * T && (u - 0.08).abs() < 1e-6 && (v + 1.2).abs() < 1e-6);
}

//! Stability metrics against closed-form loops. Grids are log sweeps; crossings are
//! interpolated linearly in log10 f, so the stated tolerances are the interpolation error
//! bound at that density (measured errors are well inside them).

#![allow(clippy::disallowed_methods)] // closed forms in std f64 (test only)

use super::*;
use std::f64::consts::PI;

type C = [f64; 2];

fn mul(a: C, b: C) -> C {
    [a[0] * b[0] - a[1] * b[1], a[0] * b[1] + a[1] * b[0]]
}

/// Log sweep from 10^a to 10^b Hz with `per_dec` points per decade.
fn sweep(a: f64, b: f64, per_dec: usize) -> Vec<f64> {
    let n = ((b - a) * per_dec as f64).round() as usize;
    (0..=n)
        .map(|i| 10f64.powf(a + (b - a) * i as f64 / n as f64))
        .collect()
}

fn run_of(f: &[f64], t: impl Fn(f64) -> C) -> AcRun {
    AcRun {
        step: 1,
        label: None,
        f: f.to_vec(),
        num: f.iter().map(|&x| t(x)).collect(),
        den: None,
        trace: None,
    }
}

fn set(runs: Vec<AcRun>) -> AcSet {
    AcSet {
        source: "t.raw".into(),
        runs,
    }
}

fn opts() -> StabilityOptions {
    StabilityOptions {
        signal: "V(t)".into(),
        ..StabilityOptions::default()
    }
}

fn close(a: f64, b: f64, tol: f64, what: &str) {
    assert!((a - b).abs() <= tol, "{what}: {a} vs {b} (tol {tol})");
}

fn rel(a: f64, b: f64, tol: f64, what: &str) {
    assert!(
        ((a - b) / b).abs() <= tol,
        "{what}: {a} vs {b} (rel tol {tol})"
    );
}

const P: f64 = 2.0 * PI * 1e3; // 1 kHz pole

/// T = K / (s (1 + s/p)) with K = p sqrt 2: crossover exactly 1 kHz, PM 45 deg; the closed
/// loop is a second-order low-pass with Q = sqrt(K/p) = 2^(1/4).
fn two_pole(f: f64) -> C {
    let w = 2.0 * PI * f;
    let k = P * 2f64.sqrt();
    // K / (jw - w^2/p)
    cdiv([k, 0.0], [-w * w / P, w])
}

/// T = K / (1 + s/p)^3.
fn three_pole(k: f64) -> impl Fn(f64) -> C {
    move |f| {
        let s = [1.0, 2.0 * PI * f / P];
        cdiv([k, 0.0], mul(mul(s, s), s))
    }
}

#[test]
fn wrap_and_unwrap_are_explicit() {
    assert_eq!(wrap180(180.0), 180.0);
    assert_eq!(wrap180(-180.0), 180.0);
    assert_eq!(wrap180(540.0), 180.0);
    assert_eq!(wrap180(-190.0), 170.0);
    assert_eq!(wrap180(-370.0), -10.0);
    let (u, worst) = unwrap_deg(&[170.0, -170.0, -10.0, 170.0]);
    assert_eq!(u, vec![170.0, 190.0, 350.0, 530.0]);
    assert_eq!(worst, Some((3, 180.0)));
    // a falling phase through -180 keeps falling
    let (u, _) = unwrap_deg(&[-100.0, -170.0, 170.0, 100.0, 10.0, -80.0, -170.0, 160.0]);
    assert_eq!(
        u,
        vec![
            -100.0, -170.0, -190.0, -260.0, -350.0, -440.0, -530.0, -560.0
        ]
    );
    assert_eq!(phase_deg([-1.0, 0.0]), 180.0);
    assert_eq!(phase_deg([-1.0, -0.0]), 180.0);
}

#[test]
fn two_pole_loop_pm45_and_closed_loop_q() {
    let f = sweep(0.0, 6.0, 200);
    let rep = analyze(&set(vec![run_of(&f, two_pole)]), &opts());
    let r = &rep.runs[0];
    assert!(r.error.is_none(), "{r:?}");
    let l = r.loop_.as_ref().unwrap();
    assert_eq!(l.gain_crossings.len(), 1);
    rel(l.crossover_freq().unwrap(), 1e3, 1e-4, "fc");
    close(l.phase_margin().unwrap(), 45.0, 0.01, "PM");
    // the phase tends to -180 but never reaches it: no gain margin, loudly
    assert!(l.gain_margin().is_none());
    assert!(
        r.notices.iter().any(|n| n.contains("never reaches -180")),
        "{:?}",
        r.notices
    );
    let q = 2f64.powf(0.25);
    rel(l.q_from_pm.unwrap(), q, 1e-4, "q_from_pm");
    // closed loop: wn = sqrt(K p), zeta = 1 / (2 Q)
    let wn = (P * P * 2f64.sqrt()).sqrt();
    let z = 1.0 / (2.0 * q);
    let a = 1.0 - 2.0 * z * z;
    let fbw = wn * (a + (a * a + 1.0).sqrt()).sqrt() / (2.0 * PI);
    let mp = q / (1.0 - 1.0 / (4.0 * q * q)).sqrt();
    let fpk = wn * a.sqrt() / (2.0 * PI);
    let c = r.response.as_ref().unwrap();
    close(c.ref_db, 0.0, 1e-4, "closed-loop ref");
    rel(c.bw_freq.unwrap(), fbw, 1e-4, "closed-loop -3 dB");
    close(c.peak_db, 20.0 * mp.log10(), 1e-3, "peaking dB");
    rel(c.peak_freq, fpk, 0.012, "peak freq (one grid step)");
    rel(c.q_from_peaking.unwrap(), q, 1e-3, "q_from_peaking");
    assert!(r.pass);
}

#[test]
fn three_pole_loop_gain_margin() {
    let f = sweep(0.0, 6.0, 200);
    let rep = analyze(&set(vec![run_of(&f, three_pole(4.0))]), &opts());
    let l = rep.runs[0].loop_.as_ref().unwrap();
    let x = (4f64.powf(2.0 / 3.0) - 1.0).sqrt();
    rel(l.crossover_freq().unwrap(), 1e3 * x, 1e-4, "fc");
    close(
        l.phase_margin().unwrap(),
        180.0 - 3.0 * x.atan().to_degrees(),
        0.01,
        "PM",
    );
    rel(
        l.phase_crossover_freq().unwrap(),
        1e3 * 3f64.sqrt(),
        1e-4,
        "f180",
    );
    close(l.gain_margin().unwrap(), 20.0 * 2f64.log10(), 0.01, "GM");
    assert_eq!(l.phase_crossings.len(), 1);
    assert_eq!(l.phase_crossings[0].phase, -180.0);
    assert!(rep.runs[0].pass);
    // thresholds
    let o = StabilityOptions {
        min_gm: 6.5,
        ..opts()
    };
    let rep2 = analyze(&set(vec![run_of(&f, three_pole(4.0))]), &o);
    assert!(!rep2.runs[0].pass);
    // K = 10: unstable, PM < 0, GM < 0
    let rep3 = analyze(&set(vec![run_of(&f, three_pole(10.0))]), &opts());
    let l3 = rep3.runs[0].loop_.as_ref().unwrap();
    assert!(l3.phase_margin().unwrap() < 0.0 && l3.gain_margin().unwrap() < 0.0);
    assert!(!rep3.runs[0].pass);
}

#[test]
fn ratio_and_negate_match_the_direct_trace() {
    let f = sweep(0.0, 6.0, 100);
    let t = three_pole(4.0);
    let b = |x: f64| cdiv([3.0, 0.0], [1.0, x / 5e3]);
    let direct = analyze(&set(vec![run_of(&f, &t)]), &opts());
    let mut r = run_of(&f, |x| mul(t(x), b(x)));
    r.den = Some(f.iter().map(|&x| b(x)).collect());
    let o = StabilityOptions {
        denom: Some("V(b)".into()),
        ..opts()
    };
    let ratio = analyze(&set(vec![r]), &o);
    let (a, c) = (
        direct.runs[0].loop_.as_ref().unwrap(),
        ratio.runs[0].loop_.as_ref().unwrap(),
    );
    rel(
        c.crossover_freq().unwrap(),
        a.crossover_freq().unwrap(),
        1e-12,
        "fc ratio",
    );
    close(
        c.phase_margin().unwrap(),
        a.phase_margin().unwrap(),
        1e-9,
        "PM ratio",
    );
    close(
        c.gain_margin().unwrap(),
        a.gain_margin().unwrap(),
        1e-9,
        "GM ratio",
    );
    assert_eq!(o.trace_name(), "V(t)/V(b)");
    // the negated loop (T(0) = -4) is flagged as positive feedback
    let neg = analyze(
        &set(vec![run_of(&f, |x| {
            let z = t(x);
            [-z[0], -z[1]]
        })]),
        &opts(),
    );
    assert!(
        neg.runs[0].notices.iter().any(|n| n.contains("--negate")),
        "{:?}",
        neg.runs[0].notices
    );
    // and --negate on it restores the margins
    let o2 = StabilityOptions {
        negate: true,
        ..opts()
    };
    let back = analyze(
        &set(vec![run_of(&f, |x| {
            let z = t(x);
            [-z[0], -z[1]]
        })]),
        &o2,
    );
    close(
        back.runs[0].loop_.as_ref().unwrap().phase_margin().unwrap(),
        a.phase_margin().unwrap(),
        1e-9,
        "PM negate",
    );
    assert!(back.runs[0].notices.iter().all(|n| !n.contains("--negate")));
}

#[test]
fn delay_loop_unwraps_through_many_turns() {
    // T = (w0 / s) e^{-s tau}: |T| = 1 at 1 kHz, phase = -90 - 360 f tau deg (unwrapped)
    let tau = 1e-4;
    let f = sweep(1.0, 5.0, 200);
    let t = |x: f64| {
        let w = 2.0 * PI * x;
        let g = P / w;
        let a = -PI / 2.0 - w * tau;
        [g * a.cos(), g * a.sin()]
    };
    let rep = analyze(&set(vec![run_of(&f, t)]), &opts());
    let r = &rep.runs[0];
    assert!(
        r.notices.iter().all(|n| !n.contains("coarse")),
        "{:?}",
        r.notices
    );
    let l = r.loop_.as_ref().unwrap();
    rel(l.crossover_freq().unwrap(), 1e3, 1e-4, "fc");
    close(l.phase_margin().unwrap(), 90.0 - 36.0, 0.01, "PM");
    // phase crossings at f tau = 0.25 + k: 2.5k, 12.5k, ..., 92.5k (10 of them)
    assert_eq!(l.phase_crossings.len(), 10);
    for (k, c) in l.phase_crossings.iter().enumerate() {
        rel(c.freq, (0.25 + k as f64) / tau, 1e-4, "f180+k");
        assert_eq!(c.phase, -180.0 - 360.0 * k as f64);
    }
    rel(
        l.phase_crossover_freq().unwrap(),
        2.5e3,
        1e-4,
        "headline f180",
    );
    close(l.gain_margin().unwrap(), -20.0 * 0.4f64.log10(), 0.01, "GM");
    // the same loop sampled at 5 points / decade to 1 MHz: phase steps > 90 deg -> notice
    let coarse = sweep(1.0, 6.0, 5);
    let rc = analyze(&set(vec![run_of(&coarse, t)]), &opts());
    assert!(
        rc.runs[0].notices.iter().any(|n| n.contains("too coarse")),
        "{:?}",
        rc.runs[0].notices
    );
}

#[test]
fn response_input_q_and_bandwidth() {
    // H = 1 / (1 + s/(Q w0) + (s/w0)^2), w0 = 1 kHz
    for (q, expect_q) in [(2.0, true), (0.5, false)] {
        let f = sweep(0.0, 6.0, 200);
        let h = |x: f64| {
            let u = x / 1e3;
            cdiv([1.0, 0.0], [1.0 - u * u, u / q])
        };
        let o = StabilityOptions {
            input: InputKind::Response,
            ..opts()
        };
        let rep = analyze(&set(vec![run_of(&f, h)]), &o);
        let r = &rep.runs[0];
        assert!(r.loop_.is_none() && r.pass);
        let x = r.response.as_ref().unwrap();
        let z = 1.0 / (2.0 * q);
        let a = 1.0 - 2.0 * z * z;
        rel(
            x.bw_freq.unwrap(),
            1e3 * (a + (a * a + 1.0).sqrt()).sqrt(),
            1e-4,
            "bw",
        );
        if expect_q {
            rel(x.q_from_peaking.unwrap(), q, 1e-3, "Q");
        } else {
            assert!(x.q_from_peaking.is_none());
            assert_eq!(x.peak_db, 0.0);
            assert!(r.notices.iter().any(|n| n.contains("no peaking")));
        }
        assert!(!rep.json().contains("\"loop\""));
    }
}

#[test]
fn failure_paths_are_loud() {
    let f = sweep(0.0, 6.0, 20);
    let t = three_pole(4.0);
    // a NaN point
    let mut r = run_of(&f, &t);
    r.num[7] = [f64::NAN, 0.0];
    let rep = analyze(&set(vec![r]), &opts());
    assert!(rep.runs[0].error.as_ref().unwrap().contains("not finite"));
    assert!(!rep.all_pass());
    // a zero point
    let mut r = run_of(&f, &t);
    r.num[3] = [0.0, 0.0];
    assert!(
        analyze(&set(vec![r]), &opts()).runs[0]
            .error
            .as_ref()
            .unwrap()
            .contains("is 0")
    );
    // a zero denominator
    let mut r = run_of(&f, &t);
    let mut d = vec![[1.0, 0.0]; f.len()];
    d[5] = [0.0, 0.0];
    r.den = Some(d);
    let o = StabilityOptions {
        denom: Some("V(b)".into()),
        ..opts()
    };
    assert!(
        analyze(&set(vec![r]), &o).runs[0]
            .error
            .as_ref()
            .unwrap()
            .contains("denominator")
    );
    // f = 0 (a linear sweep from DC)
    let mut r = run_of(&f, &t);
    r.f[0] = 0.0;
    assert!(
        analyze(&set(vec![r]), &opts()).runs[0]
            .error
            .as_ref()
            .unwrap()
            .contains("> 0")
    );
    // window with one point
    let o = StabilityOptions {
        from: Some(1.5e3),
        to: Some(1.6e3),
        ..opts()
    };
    assert!(
        analyze(&set(vec![run_of(&f, &t)]), &o).runs[0]
            .error
            .as_ref()
            .unwrap()
            .contains("need at least 2")
    );
    // |T| < 1 everywhere: no crossover, PM null, not passing, notice
    let rep = analyze(&set(vec![run_of(&f, three_pole(0.5))]), &opts());
    let r = &rep.runs[0];
    assert!(r.error.is_none() && !r.pass);
    assert!(r.loop_.as_ref().unwrap().phase_margin().is_none());
    let low = "stays below 0 dB (largest -6.0 dB)";
    assert!(r.notices.iter().any(|n| n.contains(low)));
    assert!(rep.json().contains("\"phase_margin\":null"));
    assert!(rep.meas_lines().contains("phase_margin(V(t)): not found"));
    // option validation
    for bad in [
        StabilityOptions::default(),
        StabilityOptions {
            bw_drop_db: 0.0,
            ..opts()
        },
        StabilityOptions {
            from: Some(0.0),
            ..opts()
        },
        StabilityOptions {
            from: Some(2.0),
            to: Some(1.0),
            ..opts()
        },
    ] {
        assert!(bad.validate().is_err(), "{bad:?}");
    }
    assert!(opts().validate().is_ok());
}

#[test]
fn stepped_json_and_summary() {
    let f = sweep(0.0, 6.0, 100);
    let mut a = run_of(&f, three_pole(2.0));
    let mut b = run_of(&f, three_pole(4.0));
    a.label = Some("k=2".into());
    b.step = 2;
    b.label = Some("k=4".into());
    let rep = analyze(&set(vec![a, b]), &opts());
    let j: serde_json::Value = serde_json::from_str(&rep.json()).unwrap();
    assert_eq!(j["format"], crate::FORMAT);
    assert_eq!(j["kind"], "stability");
    assert_eq!(j["options"]["trace"], "V(t)");
    assert_eq!(j["runs"].as_array().unwrap().len(), 2);
    assert_eq!(j["summary"]["worst_gain_margin_step"], 2);
    assert_eq!(j["summary"]["worst_phase_margin_step"], 2);
    let gm4 = j["runs"][1]["loop"]["gain_margin"].as_f64().unwrap();
    assert_eq!(j["summary"]["worst_gain_margin"].as_f64().unwrap(), gm4);
    assert_eq!(j["summary"]["all_pass"], true);
    let m = rep.meas_lines();
    assert!(m.contains(".step k=2\ncrossover_freq(V(t))="), "{m}");
    assert!(m.contains(".step k=4\n"), "{m}");
    // deterministic text
    assert_eq!(rep.json(), analyze(&set(rep_runs(&f)), &opts()).json());
}

fn rep_runs(f: &[f64]) -> Vec<AcRun> {
    let mut a = run_of(f, three_pole(2.0));
    let mut b = run_of(f, three_pole(4.0));
    a.label = Some("k=2".into());
    b.step = 2;
    b.label = Some("k=4".into());
    vec![a, b]
}

/// T = 20 / (1 + jf/1k)^3 has its crossover at 2523.5 Hz with a margin of -25.1 deg. Two
/// points at 400 Hz and 20 kHz step the phase by 164 deg the wrong way: no number, no pass.
#[test]
fn a_sweep_too_coarse_gives_no_margin() {
    let rep = analyze(
        &set(vec![run_of(&[400.0, 20e3], three_pole(20.0))]),
        &opts(),
    );
    let r = &rep.runs[0];
    let l = r.loop_.as_ref().unwrap();
    assert_eq!((l.phase_margin(), l.crossover_freq()), (None, None));
    assert_eq!(l.gain_margin(), None);
    assert!(l.pm_open.is_some() && l.gm_open.is_some() && !r.pass);
    assert!(rep.meas_lines().contains("phase_margin(V(t)): not decided"));
    // an ambiguous step far below 0 dB cannot hold a smaller gain margin: the numbers stay
    let mut f = sweep(1.0, 4.0, 50);
    f.push(1e6);
    let delay = |f: f64| {
        let w = -2.0 * PI * f * 40e-6;
        mul(three_pole(2.0)(f), [w.cos(), w.sin()])
    };
    let rep = analyze(&set(vec![run_of(&f, delay)]), &opts());
    let l = rep.runs[0].loop_.as_ref().unwrap();
    assert!(l.gm_open.is_none() && l.gain_margin().is_some() && l.phase_margin().is_some());
}

/// 200 random loops of two to four poles on grids from 0.7 to 30 points per decade: a phase margin
/// without a word is right within the interpolation error of an octave.
#[test]
fn a_margin_without_a_notice_is_right() {
    let u = |k: usize, i: usize| crate::draw::uniform("margins", &[&k, &i]);
    let (mut told, mut open) = (0, 0);
    for k in 0..200 {
        let poles: Vec<f64> = (0..2 + k % 3)
            .map(|i| 10f64.powf(2.0 + 2.0 * u(k, i)))
            .collect();
        let gain = 10f64.powf(0.3 + 2.0 * u(k, 5));
        let t = |f: f64| (poles.iter()).fold([gain, 0.0], |t, p| cdiv(t, [1.0, f / p]));
        // the crossover by bisection: |T| falls all the way
        let (mut a, mut b) = (0.0f64, 9.0f64);
        for _ in 0..200 {
            let m = 0.5 * (a + b);
            if mag_db(t(10f64.powf(m))) > 0.0 {
                a = m;
            } else {
                b = m;
            }
        }
        let fc = 10f64.powf(a);
        let pm = 180.0
            - poles
                .iter()
                .map(|p| (fc / p).atan().to_degrees())
                .sum::<f64>();
        let per = 10f64.powf(-0.15 + 1.63 * u(k, 6));
        let n = (6.0 * per).ceil() as usize;
        let shift = u(k, 7);
        let f: Vec<f64> = (0..=n)
            .map(|i| 10f64.powf(0.5 + (i as f64 + shift) / per))
            .collect();
        let rep = analyze(&set(vec![run_of(&f, t)]), &opts());
        let r = &rep.runs[0];
        let l = r.loop_.as_ref().unwrap();
        let few = r.notices.iter().any(|n| n.starts_with("few points"));
        match l.phase_margin() {
            Some(got) if !few => {
                told += 1;
                assert!(
                    (wrap180(got - pm)).abs() < 5.0,
                    "{k}: {got} vs {pm}, {per} per decade"
                );
            }
            Some(_) => open += 1,
            None => {
                open += 1;
                assert!(l.pm_open.is_some() && !r.pass, "{k}: {:?}", r.notices);
            }
        }
    }
    assert!(told > 100 && open > 20, "{told} {open}");
}

/// The points of a sweep are running sums; one meant to be ON a window limit is inside.
/// 1 Hz pole, 22 points from 0.5 to 4 Hz: the fourth is 1 Hz less one bit. The level drops by 3 dB
/// from the one at 1 Hz at sqrt(3) Hz.
#[test]
fn a_point_on_the_window_limit_is_inside() {
    let grid = |a: f64, d: f64, n: usize| {
        let mut f = vec![a];
        for _ in 1..n {
            f.push(f[f.len() - 1] + d);
        }
        f
    };
    let f = grid(0.5, 3.5 / 21.0, 22);
    assert!(f[3] < 1.0);
    let pole = |f: f64| cdiv([1.0, 0.0], [1.0, f]);
    let o = |from, to| StabilityOptions {
        input: InputKind::Response,
        from,
        to,
        ..opts()
    };
    let rep = analyze(&set(vec![run_of(&f, pole)]), &o(Some(1.0), None));
    let r = &rep.runs[0];
    assert_eq!(r.f_min, Some(f[3]));
    rel(
        r.response.as_ref().unwrap().bw_freq.unwrap(),
        3f64.sqrt(),
        2e-3,
        "bandwidth",
    );
    // 100 random grids, both limits meant to be on a point
    let u = |k: usize, i: usize| crate::draw::uniform("grids", &[&k, &i]);
    for k in 0..100 {
        let (a, d) = (
            1.0 + (99.0 * u(k, 0)).round(),
            (1.0 + (99.0 * u(k, 1)).round()) / 100.0,
        );
        let f = grid(a, d, 400);
        let (i, j) = ((150.0 * u(k, 2)) as usize, 200 + (150.0 * u(k, 3)) as usize);
        let at = |i: usize| (a * 100.0 + (d * 100.0).round() * i as f64) / 100.0;
        let rep = analyze(&set(vec![run_of(&f, pole)]), &o(Some(at(i)), Some(at(j))));
        assert_eq!(rep.runs[0].points, j - i + 1, "{k}");
    }
}

/// T = 1e4 (1 + jf/100)^2 / ((1 + jf/10)^3 (1 + jf/10k)^2) crosses -180 deg at 27.9 and
/// 61.0 Hz with 52.3 and 35.3 dB, and at 9828 Hz with -25.7 dB: the margin is -52.3 dB.
#[test]
fn the_lowest_gain_margin_counts() {
    let t = |f: f64| {
        let l = |p: f64| [1.0, f / p];
        let num = mul([1e4, 0.0], mul(l(100.0), l(100.0)));
        let den = mul(mul(l(10.0), l(10.0)), l(10.0));
        cdiv(cdiv(num, den), mul(l(1e4), l(1e4)))
    };
    let rep = analyze(&set(vec![run_of(&sweep(0.0, 6.0, 100), t)]), &opts());
    let r = &rep.runs[0];
    let l = r.loop_.as_ref().unwrap();
    // the exact crossings by bisection of the phase
    let phase =
        |f: f64| 2.0 * (f / 100.0).atan() - 3.0 * (f / 10.0).atan() - 2.0 * (f / 1e4).atan() + PI;
    let exact = |mut a: f64, mut b: f64| {
        let up = phase(b) > phase(a);
        for _ in 0..100 {
            let m = (a * b).sqrt();
            if (phase(m) > 0.0) == up {
                b = m;
            } else {
                a = m;
            }
        }
        (a, -mag_db(t(a)))
    };
    let (f, gm) = exact(20.0, 40.0);
    rel(l.phase_crossover_freq().unwrap(), f, 1e-3, "frequency");
    close(l.gain_margin().unwrap(), gm, 0.02, "GM");
    assert!((gm + 52.3).abs() < 0.1 && !r.pass);
    for (c, w) in l
        .phase_crossings
        .iter()
        .zip([(20.0, 40.0), (40.0, 100.0), (5e3, 2e4)])
    {
        close(c.gain_margin, exact(w.0, w.1).1, 0.02, "each margin");
    }
    assert!(r.notices.iter().any(|n| n.contains("conditionally stable")));
    close(l.phase_margin().unwrap(), 68.88, 0.05, "PM");
}

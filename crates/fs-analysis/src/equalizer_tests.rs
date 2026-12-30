//! The equaliser against closed forms: the CTLE's step and sine responses and its peaking; the DFE
//! on pulses with known post-cursors, wrong decisions, and taps that hold themselves.

use super::*;
use crate::eye::{EyeOptions, SignalEye, analyze};
use crate::input::{Run, RunSet, Signal};
use fs_libm::{cos, exp, sin};

const T: f64 = 1e-9;

fn close(a: f64, b: f64, tol: f64, what: &str) {
    assert!((a - b).abs() <= tol, "{what}: {a:e}, expected {b:e}");
}

fn shape(gain_db: f64, boost: Boost, poles: (f64, f64)) -> CtleShape {
    Ctle {
        gain_db,
        boost,
        poles,
    }
    .shape()
    .unwrap()
}

/// |H|^2 of the module docs from the complex factors.
fn gain2(c: &CtleShape, f: f64) -> f64 {
    let m = |p: f64| 1.0 + (f / p) * (f / p);
    c.gain * c.gain * m(c.zero) / (m(c.poles.0) * m(c.poles.1))
}

#[test]
fn step_response_is_the_closed_form_whatever_the_steps() {
    // partial fractions of H(s) / s; a jump of 1 at t = 1 ns
    let (f1, f2, fz) = (2e9, 7e9, 0.5e9);
    let c = shape(-3.0, Boost::Zero(fz), (f2, f1));
    let (w1, w2, wz) = (TWO_PI * f1, TWO_PI * f2, TWO_PI * fz);
    let a1 = -(w2 / (w2 - w1)) * (1.0 - w1 / wz);
    let a2 = (w1 / (w2 - w1)) * (1.0 - w2 / wz);
    let want = |t: f64| {
        let t = t - T;
        if t < 0.0 {
            0.0
        } else {
            c.gain * (1.0 + a1 * exp(-w1 * t) + a2 * exp(-w2 * t))
        }
    };
    let coarse = vec![0.0, T, T, 5.0 * T];
    let mut fine = vec![0.0, T, T];
    fine.extend((1..=97).map(|k| T + 4.0 * T * k as f64 / 97.0));
    let swing = c.gain * fs_libm::pow(10.0, c.peaking_db / 20.0);
    for x in [coarse, fine] {
        let mut y = vec![1.0; x.len()];
        (y[0], y[1]) = (0.0, 0.0);
        let (ox, oy) = ctle(&x, &y, &c, (0.0, 5.0 * T)).unwrap();
        assert!(x.iter().all(|t| ox.contains(t)) && ox.windows(2).all(|w| w[0] <= w[1]));
        // exact at the points; the chords are within CHORD (as long as they do not span the jump)
        for (i, (&t, &v)) in ox.iter().zip(&oy).enumerate().skip(1) {
            if t > T {
                close(v, want(t), 1e-13 * swing, "at a point");
                let m = 0.5 * (t + ox[i - 1]);
                close(
                    0.5 * (v + oy[i - 1]),
                    want(m),
                    1.001 * CHORD * swing,
                    "chord",
                );
            }
        }
        assert!(ox.len() < 1000, "{} points", ox.len());
        // outside the window nothing is added, and the points stay exact
        let (px, py) = ctle(&x, &y, &c, (4.9 * T, 5.0 * T)).unwrap();
        close(*py.last().unwrap(), want(5.0 * T), 1e-13 * swing, "window");
        assert!(px.len() <= ox.len());
    }
}

#[test]
fn sine_response_and_equal_poles() {
    let f = 1.3e9;
    let w = TWO_PI * f;
    for (poles, z) in [((2e9, 2e9), 0.7e9), ((1e9, 9e9), 0.4e9), ((1e9, 9e9), 5e9)] {
        let c = shape(2.0, Boost::Zero(z), poles);
        // H(jw) as re + j im
        let mul = |a: (f64, f64), b: (f64, f64)| (a.0 * b.0 - a.1 * b.1, a.0 * b.1 + a.1 * b.0);
        let inv = |p: f64| {
            let r = f / p;
            (1.0 / (1.0 + r * r), -r / (1.0 + r * r))
        };
        let h = mul((c.gain, c.gain * f / z), mul(inv(poles.0), inv(poles.1)));
        close(h.0 * h.0 + h.1 * h.1, gain2(&c, f), 1e-12, "|H|^2");
        // 400 straight pieces per period: the sine itself is off by (w dt)^2 / 8 = 3e-5
        let n = 8000;
        let x: Vec<f64> = (0..=n).map(|k| k as f64 / (400.0 * f)).collect();
        let y: Vec<f64> = x.iter().map(|&t| sin(w * t)).collect();
        let (ox, oy) = ctle(&x, &y, &c, (x[n - 800], x[n])).unwrap();
        for (&t, &v) in ox.iter().zip(&oy).filter(|(t, _)| **t >= x[n - 800]) {
            let want = h.0 * sin(w * t) + h.1 * cos(w * t);
            close(v, want, 2e-4, "sine");
        }
    }
}

#[test]
fn peaking_and_zero_are_the_same_setting() {
    for poles in [(2e9, 8e9), (3e9, 3e9), (1e9, 1e12)] {
        for db in [0.5, 6.0, 15.0] {
            let p = shape(1.0, Boost::Peaking(db), poles);
            let z = shape(1.0, Boost::Zero(p.zero), poles);
            close(z.peaking_db, db, 1e-9, "peaking");
            close(z.peak_freq / p.peak_freq, 1.0, 1e-7, "peak frequency");
            let top = gain2(&p, p.peak_freq);
            close(
                10.0 * fs_libm::log10(top / (p.gain * p.gain)),
                db,
                1e-9,
                "gain",
            );
            for k in [0.5, 0.9, 1.1, 2.0] {
                assert!(gain2(&p, k * p.peak_freq) < top);
            }
        }
    }
    // no peak: a zero above the poles
    let c = shape(0.0, Boost::Zero(5e9), (1e9, 2e9));
    assert_eq!((c.peaking_db, c.peak_freq), (0.0, 0.0));
    for bad in [
        (0.0, Boost::Zero(0.0), (1e9, 2e9)),
        (0.0, Boost::Zero(1e9), (-1e9, 2e9)),
        (0.0, Boost::Peaking(-1.0), (1e9, 2e9)),
        (f64::NAN, Boost::Zero(1e9), (1e9, 2e9)),
        (0.0, Boost::Peaking(f64::INFINITY), (1e9, 2e9)),
    ] {
        let (gain_db, boost, poles) = bad;
        let c = Ctle {
            gain_db,
            boost,
            poles,
        };
        assert!(c.shape().is_err(), "{bad:?}");
    }
}

/// `n` bits of x^7 + x^6 + 1.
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

/// A channel with the cursors `c` (main, post 1, post 2, ...): bit k has the level sum of
/// c_i x (bit k - i), straight edges of 0.2 UI centred at k T; `add` moves a bit's level.
fn channel(bits: &[bool], c: &[f64], add: impl Fn(usize) -> f64) -> RunSet {
    let level = |k: usize| {
        c.iter()
            .enumerate()
            .map(|(i, c)| if bits[k.saturating_sub(i)] { *c } else { 0.0 })
            .sum::<f64>()
            + add(k)
    };
    let (mut x, mut y) = (vec![-0.5 * T], vec![level(0)]);
    for k in 1..bits.len() {
        x.extend([(k as f64 - 0.1) * T, (k as f64 + 0.1) * T]);
        y.extend([level(k - 1), level(k)]);
    }
    x.push(bits.len() as f64 * T);
    y.push(level(bits.len() - 1));
    RunSet {
        source: "synthetic".into(),
        runs: vec![Run {
            step: 1,
            label: None,
            x,
            signals: vec![Signal {
                name: "V(rx)".into(),
                unit: "V".into(),
                y,
            }],
        }],
    }
}

fn eye(s: &RunSet, dfe: &[f64], level: f64) -> (SignalEye, String, String) {
    let o = EyeOptions {
        signals: vec!["V(rx)".into()],
        freq: Some(1.0 / T),
        level: Some(level),
        hyst: Some(0.01),
        dfe: dfe.to_vec(),
        ..EyeOptions::default()
    };
    o.validate().unwrap();
    let r = analyze(s, &o).unwrap();
    let (n, j) = (r.notices().join("\n"), r.json(false));
    (r.runs[0].signals[0].clone(), n, j)
}

#[test]
fn dfe_with_the_post_cursors_opens_the_eye_by_their_sum() {
    // main 1, post-cursors 0.3 and -0.1: the eye is open by 1 - 0.3 - 0.1 = 0.6 before the DFE, by
    // the whole main cursor after it; the tap is half the post-cursor
    let bits = prbs7(300);
    let s = channel(&bits, &[1.0, 0.3, -0.1], |_| 0.0);
    let level = 0.6;
    let (a, n, j) = eye(&s, &[], level);
    close(a.open_height.unwrap(), 0.6, 1e-12, "before");
    assert!(a.dfe.is_none() && !n.contains("equaliser") && !j.contains("equalizer"));
    let (b, n, j) = eye(&s, &[0.15, -0.05], level);
    close(b.open_height.unwrap(), 1.0, 1e-9, "after");
    close(b.level1.unwrap(), 1.1, 1e-9, "level 1");
    close(b.level0.unwrap(), 0.1, 1e-9, "level 0");
    let d = b.dfe.clone().unwrap();
    assert_eq!((d.weak, d.weak_first), (0, None));
    close(d.min_margin, 0.5, 1e-9, "margin");
    assert!(d.lead_in >= 3 && d.lead_in < 12, "{}", d.lead_in);
    // the bits are the sent ones
    let k0 = (d.start / T).round() as usize;
    let sent = &bits[k0..k0 + b.bits()];
    assert_eq!(b.ones, sent.iter().filter(|b| **b).count());
    // no number of the switching feedback, and the words
    assert!(b.crossing.is_none() && b.jitter_rms.is_none() && b.width.is_none() && b.open());
    assert!(n.contains("not the vendor's receiver") && n.contains("no DDR5 pass or fail"));
    assert!(j.contains("\"taps\":[0.15,-0.05]") && j.contains("\"weak_decisions\":0"));
    // the first tap alone leaves the second post-cursor
    let (c, _, _) = eye(&s, &[0.15], level);
    close(c.open_height.unwrap(), 0.9, 1e-9, "one tap");
    // the edges are 0.2 UI long: every bit is on its side from 0.1 UI on at the latest, and up
    // to 0.9 UI at least
    let w = b.open_width.unwrap() / T;
    assert!(w > 0.8 && w <= 1.0, "{w}");
}

#[test]
fn dfe_opens_a_closed_eye() {
    // post-cursors 0.7 and 0.5 close the eye: 1 - 1.2 < 0
    let bits = prbs7(300);
    let s = channel(&bits, &[1.0, 0.7, 0.5], |_| 0.0);
    // without the DFE a sent 1 (from 1.0) lies below a sent 0 (up to 1.2): the bits decided at 1.1
    // are wrong ones, with the gap 1.2 - 1.0 between them
    let (a, _, _) = eye(&s, &[], 1.1);
    close(a.open_height.unwrap(), 0.2, 1e-9, "wrong bits");
    let (b, _, _) = eye(&s, &[0.35, 0.25], 1.1);
    close(b.open_height.unwrap(), 1.0, 1e-9, "opened");
    let d = b.dfe.clone().unwrap();
    let k0 = (d.start / T).round() as usize;
    let sent = &bits[k0..k0 + b.bits()];
    assert_eq!(b.ones, sent.iter().filter(|b| **b).count());
    assert!(d.changed > 0);
}

#[test]
fn a_wrong_decision_moves_the_next_bits_and_is_warned_of() {
    let v = [1.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 1.0];
    // cursors 1, 0.4: without an error every input is 0.2 (0) or 1.2 (1) after the feedback
    let isi = |k: usize| v[k] + if k > 0 { 0.4 * v[k - 1] } else { 0.0 };
    let mut u: Vec<f64> = (0..v.len()).map(isi).collect();
    let good = decide(&u, 0.7, &[0.2]).unwrap();
    assert!(good.ones.iter().zip(&v).all(|(b, v)| *b == (*v == 1.0)));
    // noise turns bit 4 into a 1: bit 5 gets the feedback of a 1, 2 tap = 0.4 lower
    u[4] += 0.55;
    let bad = decide(&u, 0.7, &[0.2]).unwrap();
    assert!(bad.ones[4] && !good.ones[4]);
    close(bad.feedback[5] - good.feedback[5], 0.4, 1e-15, "shift");
    close(error_shift(&[0.2, -0.1]), 0.4, 1e-15, "error shift");
    // in the eye: the same bit almost at the level is counted and closes the eye, with the time
    let bits = prbs7(300);
    let k = (100..200).find(|&k| !bits[k]).unwrap();
    let s = channel(&bits, &[1.0, 0.4], |i| if i == k { 0.505 } else { 0.0 });
    let (e, n, _) = eye(&s, &[0.2], 0.7);
    let d = e.dfe.clone().unwrap();
    assert_eq!(d.weak, 1);
    close(
        d.weak_first.unwrap(),
        (k as f64 + 0.5) * T,
        0.05 * T,
        "time",
    );
    close(d.min_margin, 0.005, 1e-9, "margin");
    assert!(
        !e.open() && e.height.is_none() && n.contains("may be wrong"),
        "{n}"
    );
}

#[test]
fn taps_that_hold_themselves_are_an_error() {
    // a tap of -2 on a 1 V signal: a 1 keeps the next input above the level for good
    let s = channel(&prbs7(100), &[1.0], |_| 0.0);
    let (e, n, _) = eye(&s, &[-2.0], 0.5);
    assert!(e.error.is_some() && n.contains("holds itself"), "{n}");
    assert!(check_taps(&[]).is_err() && check_taps(&[f64::NAN]).is_err());
    assert!(check_taps(&[0.0; MAX_TAPS + 1]).is_err());
}

#[test]
fn ctle_undoes_a_pole_of_the_channel() {
    // an RC channel (pole 0.3 / T) in front of a CTLE whose zero is that pole and whose first
    // pole is far away: the opening is that of a single pole at 3 / T
    let bits = prbs7(200);
    let f = 0.3 / T;
    let n = 100;
    let tau = 1.0 / (TWO_PI * f);
    let (mut x, mut y, mut v) = (vec![0.0], vec![0.0], 0.0);
    for (k, &b) in bits.iter().enumerate() {
        let to = if b { 1.0 } else { 0.0 };
        let v0 = v;
        for i in 1..=n {
            let t = i as f64 / n as f64 * T;
            v = to + (v0 - to) * exp(-t / tau);
            x.push(k as f64 * T + t);
            y.push(v);
        }
    }
    let mut s = channel(&bits, &[1.0], |_| 0.0);
    s.runs[0].x = x;
    s.runs[0].signals[0].y = y;
    let mut o = EyeOptions {
        signals: vec!["V(rx)".into()],
        freq: Some(1.0 / T),
        from: Some(5.0 * T),
        level: Some(0.5),
        ..EyeOptions::default()
    };
    let before = analyze(&s, &o).unwrap().runs[0].signals[0].clone();
    o.ctle = Some(Ctle {
        gain_db: 0.0,
        boost: Boost::Zero(f),
        poles: (3.0 / T, 3000.0 / T),
    });
    let r = analyze(&s, &o).unwrap();
    let after = &r.runs[0].signals[0];
    assert!(before.open_height.is_none_or(|h| h < 0.75));
    // at the eye centre (half a UI after the crossing, which is ln 2 / w after the bit start)
    // the rest of the last edge is exp(-w T / 2) / 2 on either side
    let w = TWO_PI * 3.0;
    let want = 1.0 - exp(-0.5 * w);
    close(after.open_height.unwrap(), want, 2e-3, "opening");
    assert!(after.jitter_pkpk.unwrap() < 0.1 * before.jitter_pkpk.unwrap());
    assert!(r.meas_lines().starts_with("equalizer: CTLE gain 0 dB"));
    assert!(r.json(false).contains("\"equalizer\":{\"note\":"));
}

/// Decisions of every history before the first bit, straight from the definition.
fn every_history(v: &[f64], level: f64, taps: &[f64]) -> Vec<Vec<bool>> {
    let n = taps.len();
    (0..1usize << n)
        .map(|h| {
            // the past, the latest bit last
            let mut d: Vec<bool> = (0..n).map(|i| h >> i & 1 == 1).collect();
            for v in v {
                let f: f64 = (taps.iter().zip(d.iter().rev()))
                    .map(|(t, d)| if *d { *t } else { -t })
                    .sum();
                d.push(v - f > level);
            }
            d.split_off(n)
        })
        .collect()
}

#[test]
fn feedback_that_holds_the_opposite_bits_is_found() {
    // +1 V, -1 V, .. with taps 1, -1: from (+, +) the decisions are +, -, .. with 3 V to spare,
    // from (+, -) they are -, +, .. for ever with 1 V
    let v: Vec<f64> = (0..50)
        .map(|k| if k % 2 == 0 { 1.0 } else { -1.0 })
        .collect();
    let all = every_history(&v, 0.0, &[1.0, -1.0]);
    assert!(all.iter().any(|a| a[49] != all[0][49]));
    assert_eq!(decide(&v, 0.0, &[1.0, -1.0]), Err(Lost::Holds));
    // smaller taps cannot turn a decision
    assert_eq!(decide(&v, 0.0, &[0.4, -0.4]).unwrap().first, 3);
}

#[test]
fn constant_histories_are_not_enough() {
    // taps of either sign: before the window 0 0, 1 0 and 1 1 give the same decisions, 0 1
    // gives others up to bit 5 (all four followed outside of this code). In step with the bits 6 and
    // 7, so bit 9 is the first that counts.
    let v = [
        0.1, -0.8, -0.4, 0.3, 0.1, -0.1, 0.8, -0.3, 0.4, -0.3, -0.8, 0.3, 0.4, -0.3, 0.4, -0.3,
    ];
    let d = decide(&v, 0.0, &[0.25, -0.2]).unwrap();
    assert_eq!(d.first, 9);
    let ones: Vec<u8> = d.ones[7..].iter().map(|b| u8::from(*b)).collect();
    assert_eq!(ones, [0, 1, 0, 0, 1, 0, 1, 0, 1]);
    // 0.2 V for ever with taps 0.5, 0.5: 1 1 0 1 1 0 .. in a phase that the first bits choose
    let mut v = vec![0.2; 20];
    v[..2].fill(-0.9);
    assert_eq!(decide(&v, 0.0, &[0.5, 0.5]), Err(Lost::Holds));
}

/// The bits behind a channel with two post-cursors are one of the histories, so decisions that are
/// the same for all of them are the bits sent, and the equalised value is the main cursor.
#[test]
fn sure_decisions_are_the_bits_sent() {
    let mut seed = 0x0dd0_beef_1234_5677u64;
    let mut bit = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 33) & 1 == 1
    };
    let mut open = 0;
    for case in 0..60 {
        let sent: Vec<bool> = (0..62).map(|_| bit()).collect();
        let s = |k: usize| if sent[k] { 1.0 } else { -1.0 };
        let v: Vec<f64> = (2..62)
            .map(|k| 0.35 * s(k) + 0.25 * s(k - 1) - 0.2 * s(k - 2))
            .collect();
        let Ok(d) = decide(&v, 0.0, &[0.25, -0.2]) else {
            continue;
        };
        open += 1;
        for k in d.first..v.len() {
            assert_eq!(d.ones[k], sent[k + 2], "case {case} bit {k}");
            let eq = v[k] - d.feedback[k];
            assert!((eq - 0.35 * s(k + 2)).abs() < 1e-12, "case {case}: {eq}");
        }
    }
    assert!(open > 40, "{open}");
}

#[test]
fn random_feedback_against_every_history() {
    let mut seed = 0x1234_5678_9abc_def1u64;
    let mut rnd = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 11) as f64 / (1u64 << 53) as f64 * 2.0 - 1.0
    };
    let mut seen = [0; 2];
    for case in 0..500 {
        let n = 1 + case % 5;
        let taps: Vec<f64> = (0..n).map(|_| 0.9 * rnd()).collect();
        let v: Vec<f64> = (0..30).map(|_| 1.5 * rnd()).collect();
        let all = every_history(&v, 0.1, &taps);
        // the first bit from which on the last n decisions are those of every history
        let sure = |k: usize| (k + 1 - n..=k).all(|i| all.iter().all(|a| a[i] == all[0][i]));
        let want = (n - 1..v.len()).find(|&k| sure(k));
        match (decide(&v, 0.1, &taps), want) {
            (Ok(d), Some(k)) => {
                assert_eq!(d.first, k + 2, "case {case}");
                assert_eq!(d.ones[k..], all[0][k..], "case {case}");
                seen[0] += 1;
            }
            (Err(Lost::Holds), None) => seen[1] += 1,
            x => panic!("case {case}: {x:?}"),
        }
    }
    assert!(seen.iter().all(|n| *n > 20), "{seen:?}");
}

#[test]
fn many_taps_are_never_guessed() {
    // 40 small taps cannot turn a bit of 1 V: in step after 40 bits
    let v: Vec<f64> = (0..200)
        .map(|k| if k % 3 == 0 { 1.0 } else { -1.0 })
        .collect();
    assert_eq!(decide(&v, 0.0, &[0.01; 40]).unwrap().first, 41);
    // large ones can: no proof, no eye
    assert_eq!(decide(&v, 0.0, &[1.0; 40]), Err(Lost::TooMany));
}

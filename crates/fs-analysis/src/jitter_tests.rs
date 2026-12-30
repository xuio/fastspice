//! Reference vectors of the `jitter` analysis: synthetic edges with injected sinusoidal /
//! Gaussian TIE and duty-cycle distortion, whose jitter metrics have closed forms (or are
//! computed here from the injected values with the textbook formulas), the interpolation
//! error bound on a sampled sine, and the failure paths.

use super::*;
use crate::input::{Run, RunSet, Signal};

const PI: f64 = std::f64::consts::PI;

#[allow(clippy::disallowed_methods)] // test vectors only: std transcendentals are fine here
fn sin(x: f64) -> f64 {
    x.sin()
}
#[allow(clippy::disallowed_methods)]
fn cos(x: f64) -> f64 {
    x.cos()
}
#[allow(clippy::disallowed_methods)]
fn ln(x: f64) -> f64 {
    x.ln()
}
#[allow(clippy::disallowed_methods)]
fn asin(x: f64) -> f64 {
    x.asin()
}
#[allow(clippy::disallowed_methods)]
fn exp(x: f64) -> f64 {
    x.exp()
}

/// A 0 / 1 V piecewise-linear logic signal with its mid-level (0.5) crossings exactly at the
/// given edges: each ramp is sampled at t -+ h and t -+ h / 3 (so the crossing segment and its
/// neighbours are collinear: the interpolation is exact and its error estimate ~0).
fn logic(edges: &[(f64, bool)], h: f64, t_end: f64) -> (Vec<f64>, Vec<f64>) {
    let mut x = vec![0.0];
    let mut y = vec![if edges[0].1 { 0.0 } else { 1.0 }];
    for &(t, rising) in edges {
        let (a, b) = if rising { (0.0, 1.0) } else { (1.0, 0.0) };
        for (dt, f) in [
            (-h, 0.0),
            (-h / 3.0, 1.0 / 3.0),
            (h / 3.0, 2.0 / 3.0),
            (h, 1.0),
        ] {
            x.push(t + dt);
            y.push(a + (b - a) * f);
        }
    }
    x.push(t_end);
    y.push(*y.last().unwrap());
    (x, y)
}

fn set(x: Vec<f64>, y: Vec<f64>) -> RunSet {
    RunSet {
        source: "synthetic".into(),
        runs: vec![Run {
            step: 1,
            label: None,
            x,
            signals: vec![Signal {
                name: "V(clk)".into(),
                unit: "V".into(),
                y,
            }],
        }],
    }
}

fn opts() -> JitterOptions {
    JitterOptions {
        signals: vec!["V(clk)".into()],
        level: Some(0.5),
        hyst: Some(0.1),
        ..JitterOptions::default()
    }
}

fn one(set: &RunSet, o: &JitterOptions) -> (SignalJitter, Vec<String>) {
    let rep = analyze(set, o);
    let r = &rep.runs[0];
    (r.signals[0].clone(), rep.notices())
}

fn close(a: f64, b: f64, rel: f64, what: &str) {
    assert!(
        (a - b).abs() <= rel * b.abs(),
        "{what}: {a:e} vs {b:e} (rel {:e})",
        (a - b).abs() / b.abs()
    );
}

const T: f64 = 1e-6; // clock period
const H: f64 = 2e-9; // half ramp

/// Rising edges at n T + A sin(theta n) (theta = 2 pi / 8), falling edges half way between.
fn sine_tie_clock(n_edges: usize, a: f64) -> (Vec<f64>, Vec<f64>) {
    let th = 2.0 * PI / 8.0;
    let mut e = vec![];
    for n in 0..n_edges {
        let t = T + n as f64 * T + a * sin(th * n as f64);
        e.push((t, true));
        e.push((t + 0.5 * T, false));
    }
    let end = e.last().unwrap().0 + T;
    logic(&e, H, end)
}

#[test]
fn sinusoidal_tie_closed_forms() {
    // N = 64 periods (8 whole modulation periods), N + 1 rising edges
    let (a, n) = (1e-10, 64usize);
    let th = 2.0 * PI / 8.0;
    let (x, y) = sine_tie_clock(n + 1, a);
    let mut o = opts();
    o.freq = Some(1.0 / T); // fixed reference: TIE = injected - mean(injected)
    let (s, notices) = one(&set(x, y), &o);
    assert!(s.error.is_none(), "{:?}", s.error);
    assert_eq!(s.edges, n + 1);
    // the injected TIE over n + 1 edges: sum sin(th k), k = 0..=64, is 0 (sin(8 pi) ~ 0)
    let tie = s.tie.as_ref().unwrap();
    assert_eq!(tie.reference, Reference::Fixed);
    // rms of sin over 8 whole modulation periods plus one zero sample: A sqrt((N/2) / (N+1))
    close(
        tie.rms,
        a * (0.5 * n as f64 / (n + 1) as f64).sqrt(),
        1e-6,
        "TIE rms",
    );
    close(tie.max - tie.min, 2.0 * a, 1e-6, "TIE pk-pk");
    // P_n = T + 2 A sin(th/2) cos(th (n + 1/2)), n = 0..N-1 (whole modulation periods)
    let p = s.period.unwrap();
    assert_eq!(p.count, n);
    close(p.mean, T, 1e-12, "mean period");
    close(
        p.std,
        2.0 * a * sin(th / 2.0) / 2f64.sqrt(),
        1e-6,
        "period jitter rms",
    );
    // th (n + 1/2) = (2n + 1) pi / 8: max |cos| = cos(pi / 8)
    close(
        p.pkpk(),
        4.0 * a * sin(th / 2.0) * cos(PI / 8.0),
        1e-6,
        "period jitter pk-pk",
    );
    // C_n = -4 A sin^2(th/2) sin(th (n + 1)), n = 0..N-2: sum sin^2 = N/2
    let c = s.c2c.unwrap();
    let c0 = 4.0 * a * sin(th / 2.0) * sin(th / 2.0);
    assert_eq!(c.count, n - 1);
    close(
        c.rms,
        c0 * (0.5 * n as f64 / (n - 1) as f64).sqrt(),
        1e-6,
        "c2c rms",
    );
    close(c.max_abs, c0, 1e-6, "c2c max");
    // the falls (at +T/2) carry the same TIE: duty 1/2, no DCD
    let d = s.dcd.unwrap();
    close(d.duty_cycle.unwrap(), 0.5, 1e-9, "duty");
    assert!(d.dcd < 1e-15, "dcd {:e}", d.dcd);
    // exact PWL ramps: interpolation exact, the estimate ~0, no notice
    assert!(s.interp_err.unwrap() < 1e-18, "{:?}", s.interp_err);
    assert!(notices.is_empty(), "{notices:?}");
    // histogram covers every TIE value
    assert_eq!(tie.hist.counts.iter().sum::<usize>(), n + 1);
    assert_eq!(tie.hist.counts.len(), DEFAULT_BINS);
}

#[test]
fn fitted_reference_removes_a_frequency_offset() {
    // edges at n T (1 + 1e-4) with the same sinusoidal TIE: the fit absorbs the offset, the
    // fixed reference at 1/T sees a ramp
    let (a, n) = (1e-10, 64usize);
    let th = 2.0 * PI / 8.0;
    let tt = T * (1.0 + 1e-4);
    let inj: Vec<f64> = (0..=n).map(|k| a * sin(th * k as f64)).collect();
    let e: Vec<(f64, bool)> = (0..=n)
        .flat_map(|k| {
            let t = T + k as f64 * tt + inj[k];
            [(t, true), (t + 0.5 * tt, false)]
        })
        .collect();
    let end = e.last().unwrap().0 + T;
    let (x, y) = logic(&e, H, end);
    let st = set(x, y);
    // expected: injected minus its least-squares line (textbook formula, written out here)
    let kf: Vec<f64> = (0..=n).map(|k| k as f64).collect();
    let nn = kf.len() as f64;
    let km = kf.iter().sum::<f64>() / nn;
    let im = inj.iter().sum::<f64>() / nn;
    let b = kf
        .iter()
        .zip(&inj)
        .map(|(k, i)| (k - km) * (i - im))
        .sum::<f64>()
        / kf.iter().map(|k| (k - km) * (k - km)).sum::<f64>();
    let res: Vec<f64> = kf
        .iter()
        .zip(&inj)
        .map(|(k, i)| i - im - b * (k - km))
        .collect();
    let want = (res.iter().map(|r| r * r).sum::<f64>() / nn).sqrt();
    let (s, _) = one(&st, &opts());
    let tie = s.tie.as_ref().unwrap();
    assert_eq!(tie.reference, Reference::Fit);
    close(tie.rms, want, 1e-5, "fitted TIE rms");
    // the fitted spacing: the true one plus the slope of the injected TIE
    close(tie.period, tt + b, 1e-9, "fitted period");
    let mut o = opts();
    o.freq = Some(1.0 / T);
    let (s, _) = one(&st, &o);
    // a 1e-4 offset over 64 periods is a ramp of 6.4e-9 s pk-pk, far above the 2e-10 TIE
    assert!(s.tie.as_ref().unwrap().max - s.tie.as_ref().unwrap().min > 6e-9);
}

/// Deterministic standard normal samples (LCG + Box-Muller).
fn gauss(n: usize, seed: u64) -> Vec<f64> {
    let mut st = seed;
    let mut u = || {
        st = st
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((st >> 11) as f64 + 0.5) / (1u64 << 53) as f64
    };
    (0..n)
        .map(|_| {
            let (u1, u2) = (u(), u());
            (-2.0 * ln(u1)).sqrt() * cos(2.0 * PI * u2)
        })
        .collect()
}

#[test]
fn gaussian_tie_statistics() {
    let n = 2000;
    let sigma = 5e-11;
    let g: Vec<f64> = gauss(n, 7).iter().map(|v| v * sigma).collect();
    let e: Vec<(f64, bool)> = (0..n)
        .flat_map(|k| {
            let t = T + k as f64 * T + g[k];
            [(t, true), (t + 0.5 * T, false)]
        })
        .collect();
    let (x, y) = logic(&e, H, (n + 2) as f64 * T);
    let mut o = opts();
    o.freq = Some(1.0 / T);
    o.bins = 20;
    let (s, _) = one(&set(x, y), &o);
    // exact expected values from the injected series (fixed reference: TIE = g - mean g)
    let gm = g.iter().sum::<f64>() / n as f64;
    let tie_rms = (g.iter().map(|v| (v - gm) * (v - gm)).sum::<f64>() / n as f64).sqrt();
    let p: Vec<f64> = g.windows(2).map(|w| T + w[1] - w[0]).collect();
    let pm = p.iter().sum::<f64>() / p.len() as f64;
    let p_std = (p.iter().map(|v| (v - pm) * (v - pm)).sum::<f64>() / p.len() as f64).sqrt();
    let c: Vec<f64> = p.windows(2).map(|w| w[1] - w[0]).collect();
    let c_rms = (c.iter().map(|v| v * v).sum::<f64>() / c.len() as f64).sqrt();
    let tie = s.tie.as_ref().unwrap();
    close(tie.rms, tie_rms, 1e-5, "TIE rms");
    close(s.period.unwrap().std, p_std, 1e-5, "period jitter rms");
    close(s.c2c.unwrap().rms, c_rms, 1e-5, "c2c rms");
    // white TIE: period jitter ~ sqrt(2) sigma, c2c ~ sqrt(6) sigma (statistical, 10 %)
    close(p_std, 2f64.sqrt() * sigma, 0.1, "period ~ sqrt2 sigma");
    close(c_rms, 6f64.sqrt() * sigma, 0.1, "c2c ~ sqrt6 sigma");
    // histogram: 20 bins over [min, max], all values counted, centre bins fuller than edges
    let h = &tie.hist;
    assert_eq!(h.counts.len(), 20);
    assert_eq!(h.counts.iter().sum::<usize>(), n);
    close(h.width * 20.0, tie.max - tie.min, 1e-12, "histogram span");
    assert!(h.counts[9] + h.counts[10] > 4 * (h.counts[0] + h.counts[19]));
}

#[test]
fn duty_cycle_distortion_of_a_clock() {
    // rises at n T, falls at n T + 0.4 T: DCD = 0.1 T, duty 0.4; both edges against the
    // T/2 grid: TIE +-0.05 T
    let n = 40;
    let e: Vec<(f64, bool)> = (0..n)
        .flat_map(|k| {
            let t = T + k as f64 * T;
            [(t, true), (t + 0.4 * T, false)]
        })
        .collect();
    let (x, y) = logic(&e, H, (n + 2) as f64 * T);
    let st = set(x, y);
    let mut o = opts();
    o.edges = Some(Edges::Both);
    let (s, n2) = one(&st, &o);
    assert!(s.error.is_none(), "{:?}", s.error);
    let d = s.dcd.unwrap();
    close(d.dcd, 0.1 * T, 1e-9, "DCD");
    close(d.duty_cycle.unwrap(), 0.4, 1e-9, "duty");
    close(d.high_mean.unwrap(), 0.4 * T, 1e-9, "high");
    close(d.low_mean.unwrap(), 0.6 * T, 1e-9, "low");
    // fixed T/2 grid: TIE = +-0.05 T exactly
    o.freq = Some(1.0 / T);
    let (s, _) = one(&st, &o);
    let tie = s.tie.as_ref().unwrap();
    close(tie.spacing, 0.5 * T, 1e-12, "spacing");
    close(tie.rms, 0.05 * T, 1e-9, "TIE rms");
    close(tie.max - tie.min, 0.1 * T, 1e-9, "TIE pk-pk");
    close(s.dcd.unwrap().dcd, 0.1 * T, 1e-9, "DCD fixed");
    // pooled rising + falling periods are all T: no period jitter
    assert!(s.period.unwrap().std < 1e-18);
    assert_eq!(s.period.unwrap().count, 2 * n - 2);
    assert!(n2.is_empty(), "{n2:?}");
}

/// A PRBS7 NRZ data stream at 1 Gb/s with injected sinusoidal TIE and DCD.
#[test]
fn data_tie_and_dcd() {
    let ui = 1e-9;
    let mut lfsr: u8 = 0x5a;
    let bits: Vec<bool> = (0..300)
        .map(|_| {
            let b = ((lfsr >> 6) ^ (lfsr >> 5)) & 1;
            lfsr = ((lfsr << 1) | b) & 0x7f;
            b == 1
        })
        .collect();
    let (a, d) = (2e-12, 6e-12);
    let mut e = vec![];
    let mut inj = vec![];
    let mut kk = vec![];
    for k in 1..bits.len() {
        if bits[k] != bits[k - 1] {
            let j = a * sin(2.0 * PI * k as f64 / 37.0);
            let dc = if bits[k] { 0.5 * d } else { -0.5 * d };
            e.push((5e-9 + k as f64 * ui + j + dc, bits[k]));
            inj.push(j + dc);
            kk.push(k as f64);
        }
    }
    let (x, y) = logic(&e, 50e-12, 5e-9 + 301.0 * ui);
    let st = set(x, y);
    let mut o = opts();
    o.data = true;
    o.freq = Some(1.0 / ui);
    let (s, notices) = one(&st, &o);
    assert!(s.error.is_none(), "{:?}", s.error);
    assert_eq!(s.edges, e.len());
    assert!(s.period.is_none() && s.c2c.is_none());
    assert!(
        notices.iter().any(|n| n.contains("not defined for data")),
        "{notices:?}"
    );
    // fixed UI grid: TIE = injected - mean(injected)
    let m = inj.iter().sum::<f64>() / inj.len() as f64;
    let want = (inj.iter().map(|v| (v - m) * (v - m)).sum::<f64>() / inj.len() as f64).sqrt();
    let tie = s.tie.as_ref().unwrap();
    close(tie.rms, want, 1e-4, "data TIE rms");
    // DCD: phase per polarity on the UI grid: mean injected of rises - of falls
    let (mut sr, mut nr, mut sf, mut nf) = (0.0, 0.0, 0.0, 0.0);
    for (i, ed) in e.iter().enumerate() {
        if ed.1 {
            sr += inj[i];
            nr += 1.0;
        } else {
            sf += inj[i];
            nf += 1.0;
        }
    }
    close(s.dcd.unwrap().dcd, sr / nr - sf / nf, 1e-4, "data DCD");
    assert!(s.dcd.unwrap().duty_cycle.is_none());
    // a wrong bit rate: two edges in one UI fails loudly
    o.freq = Some(0.4 / ui);
    let (s, _) = one(&st, &o);
    assert!(
        s.error.as_deref().unwrap().contains("within one UI"),
        "{:?}",
        s.error
    );
    assert!(s.tie.is_none());
}

#[test]
fn interpolation_error_bound_on_a_sampled_sine() {
    // sin(w t) sampled 16 points per period on a jittered grid; rising crossings of 0.5 are at
    // w t = pi/6 + 2 pi n (off the inflection, so the curvature term dominates)
    let f = 1e6;
    let w = 2.0 * PI * f;
    for pts in [16usize, 64] {
        let n = 20 * pts;
        let x: Vec<f64> = (0..=n)
            .map(|i| (i as f64 + 0.3 * sin(1.7 * i as f64)) / (pts as f64 * f))
            .collect();
        let y: Vec<f64> = x.iter().map(|&t| sin(w * t)).collect();
        let ed = edges(&x, &y, x[0], x[n], 0.5, 0.1);
        let rises: Vec<f64> = ed.iter().filter(|e| e.rising).map(|e| e.t).collect();
        assert!(rises.len() >= 19, "{}", rises.len());
        let mut worst = 0.0f64;
        for &t in &rises {
            let k = ((w * t - asin(0.5)) / (2.0 * PI)).round();
            let exact = (asin(0.5) + 2.0 * PI * k) / w;
            let err = (t - exact).abs();
            let est = interp_error(&x, &y, t);
            // the estimate bounds the true error within 50 % (finite-difference curvature)
            assert!(
                err <= 1.5 * est + 1e-18,
                "pts {pts}: err {err:e} est {est:e}"
            );
            // and the textbook bound w^2 h^2 / 8 / |slope| (h = 1.6 / (pts f) worst spacing)
            let hmax = 1.6 / (pts as f64 * f);
            let bound = w * w * hmax * hmax / 8.0 / (w * cos(PI / 6.0));
            assert!(err <= 1.1 * bound, "pts {pts}: err {err:e} bound {bound:e}");
            if err > worst {
                worst = err;
            }
        }
        assert!(worst > 0.0);
    }
}

#[test]
fn coarse_steps_give_an_interpolation_notice() {
    // a sine sampled 12 points per period: zero real jitter, all of it from interpolation
    let f = 1e6;
    let w = 2.0 * PI * f;
    let x: Vec<f64> = (0..=600)
        .map(|i| (i as f64 + 0.4 * sin(2.3 * i as f64)) / (12.0 * f))
        .collect();
    let y: Vec<f64> = x.iter().map(|&t| 0.5 + 0.5 * sin(w * t)).collect();
    let mut o = opts();
    o.level = Some(0.75);
    let (s, notices) = one(&set(x, y), &o);
    assert!(s.error.is_none(), "{:?}", s.error);
    assert!(
        notices.iter().any(|n| n.contains("may be the time step's")),
        "{notices:?} interp {:?} tie {:?}",
        s.interp_err,
        s.tie.as_ref().map(|t| t.rms)
    );
}

#[test]
fn settle_window_skips_the_start_up() {
    // a 1 MHz sine whose amplitude grows as 1 - e^(-t / 5 us): settled after ~ 5 us ln(1000)
    let f = 1e6;
    let w = 2.0 * PI * f;
    let x: Vec<f64> = (0..=200 * 100).map(|i| i as f64 * 1e-8).collect();
    let y: Vec<f64> = x
        .iter()
        .map(|&t| (1.0 - exp(-t / 5e-6)) * sin(w * t))
        .collect();
    let mut o = opts();
    o.level = Some(0.0);
    o.settle = Some(SettleOptions::default());
    let (s, _) = one(&set(x.clone(), y.clone()), &o);
    assert!(s.error.is_none(), "{:?}", s.error);
    let st = s.settle_time.unwrap();
    assert!(st > 20e-6 && st < 60e-6, "settle time {st:e}");
    assert_eq!(s.t0, Some(st));
    // cut before it settles: a failed result, not jitter of the start-up
    o.to = Some(15e-6);
    let (s, notices) = one(&set(x, y), &o);
    assert!(
        s.error.as_deref().unwrap().starts_with("not settled"),
        "{:?}",
        s.error
    );
    assert!(s.tie.is_none() && s.period.is_none());
    assert!(notices.iter().any(|n| n.contains("not settled")));
}

#[test]
fn failure_paths_are_loud() {
    let (x, y) = sine_tie_clock(20, 0.0);
    // constant signal (default level)
    let flat = set(x.clone(), vec![1.0; x.len()]);
    let mut o = opts();
    o.level = None;
    o.hyst = None;
    let (s, _) = one(&flat, &o);
    assert!(
        s.error.as_deref().unwrap().contains("constant"),
        "{:?}",
        s.error
    );
    // too few edges in the window
    let mut o = opts();
    o.to = Some(2.5 * T);
    let (s, _) = one(&set(x.clone(), y.clone()), &o);
    assert!(
        s.error.as_deref().unwrap().contains("too few edges"),
        "{:?}",
        s.error
    );
    assert!(s.tie.is_none());
    // NaN
    let mut yn = y.clone();
    yn[7] = f64::NAN;
    let (s, _) = one(&set(x.clone(), yn), &opts());
    assert!(s.error.as_deref().unwrap().contains("not finite"));
    // a missing edge in a clock
    let e: Vec<(f64, bool)> = (0..20)
        .filter(|&k| k != 9)
        .flat_map(|k| {
            let t = T + k as f64 * T;
            [(t, true), (t + 0.5 * T, false)]
        })
        .collect();
    let (xm, ym) = logic(&e, H, 22.0 * T);
    let (s, _) = one(&set(xm, ym), &opts());
    assert!(
        s.error.as_deref().unwrap().contains("irregular clock"),
        "{:?}",
        s.error
    );
    // a runt high pulse (0.55 V, under level + hyst): both-edge clock does not alternate
    let (mut xr, mut yr) = (x.clone(), y.clone());
    let i = xr.partition_point(|&t| t < 5.8 * T);
    xr.insert(i, 5.8 * T);
    yr.insert(i, 0.0);
    xr.insert(i + 1, 5.82 * T);
    yr.insert(i + 1, 0.55);
    xr.insert(i + 2, 5.84 * T);
    yr.insert(i + 2, 0.0);
    let mut o = opts();
    o.edges = Some(Edges::Both);
    let (s, _) = one(&set(xr.clone(), yr.clone()), &o);
    assert!(
        s.error.as_deref().unwrap().contains("do not alternate"),
        "{:?}",
        s.error
    );
    // a missing signal
    let mut o = opts();
    o.signals.push("V(nope)".into());
    let rep = analyze(&set(x.clone(), y.clone()), &o);
    assert!(!rep.all_ok());
    assert_eq!(
        rep.runs[0].signals[1].error.as_deref(),
        Some("not in the run")
    );
    // a decreasing time axis is a run error
    let mut xb = x.clone();
    xb.swap(3, 4);
    let rep = analyze(&set(xb, y), &opts());
    assert!(rep.runs[0].error.is_some() && !rep.all_ok());
}

#[test]
fn options_are_validated() {
    let ok = opts();
    assert!(ok.validate().is_ok());
    for (f, why) in [
        (
            JitterOptions {
                signals: vec![],
                ..opts()
            },
            "no signal",
        ),
        (
            JitterOptions {
                data: true,
                ..opts()
            },
            "--data needs --freq",
        ),
        (
            JitterOptions {
                reference: Some(Reference::Fixed),
                ..opts()
            },
            "--ref fixed needs --freq",
        ),
        (
            JitterOptions {
                reference: Some(Reference::Fit),
                freq: Some(1e6),
                ..opts()
            },
            "drop --freq",
        ),
        (
            JitterOptions {
                freq: Some(-1.0),
                ..opts()
            },
            "positive",
        ),
        (JitterOptions { bins: 0, ..opts() }, "--bins"),
        (
            JitterOptions {
                hyst: Some(-1.0),
                ..opts()
            },
            "--hyst",
        ),
        (
            JitterOptions {
                from: Some(2.0),
                to: Some(1.0),
                ..opts()
            },
            "not after",
        ),
    ] {
        let e = f.validate().unwrap_err();
        assert!(e.contains(why), "{e} / {why}");
    }
    // data + fit is allowed (nominal bit rate, fitted)
    let d = JitterOptions {
        data: true,
        freq: Some(1e9),
        reference: Some(Reference::Fit),
        ..opts()
    };
    assert!(d.validate().is_ok());
    assert_eq!(d.edges(), Edges::Both);
    assert_eq!(opts().edges(), Edges::Rising);
}

#[test]
fn json_document_and_meas_lines() {
    let (x, y) = sine_tie_clock(17, 1e-10);
    let mut o = opts();
    o.series = true;
    o.signals.push("V(nope)".into());
    let rep = analyze(&set(x, y), &o);
    let v: serde_json::Value = serde_json::from_str(&rep.json()).unwrap();
    assert_eq!(v["format"], "fastspice-analysis-1");
    assert_eq!(v["kind"], "jitter");
    assert_eq!(v["options"]["edges"], "rising");
    assert_eq!(v["options"]["ref"], "fit");
    let s = &v["runs"][0]["signals"][0];
    assert_eq!(s["status"], "ok");
    assert_eq!(s["edges"], 17);
    assert!(s["period"]["jitter_rms"].as_f64().unwrap() > 0.0);
    assert_eq!(s["series"]["t"].as_array().unwrap().len(), 17);
    assert_eq!(s["series"]["tie"].as_array().unwrap().len(), 17);
    let hc: u64 = s["tie"]["histogram"]["counts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c.as_u64().unwrap())
        .sum();
    assert_eq!(hc, 17);
    // the failed signal: status, error, null quantities
    let f = &v["runs"][0]["signals"][1];
    assert_eq!(f["status"], "failed");
    assert!(f["tie"].is_null() && f["period"].is_null());
    assert_eq!(v["runs"][0]["status"], "failed");
    assert_eq!(v["summary"]["all_ok"], false);
    assert!(v["summary"]["tie_rms"].as_f64().unwrap() > 0.0);
    let m = rep.meas_lines();
    assert!(m.contains("period_jitter_rms(V(clk))="), "{m}");
    assert!(m.contains("tie_rms(V(clk))="), "{m}");
    assert!(m.contains("jitter(V(nope)): FAILED: not in the run"), "{m}");
}

#[test]
fn histogram_of_a_constant_series_is_one_bin() {
    let h = Histogram::of(&[2.0, 2.0, 2.0], 10);
    assert_eq!(h.counts, vec![3]);
    assert_eq!(h.width, 0.0);
    let h = Histogram::of(&[0.0, 1.0, 0.5, 0.25], 4);
    assert_eq!(h.counts, vec![1, 1, 1, 1]);
}

/// The edges of a window are those of the whole record that lie in it, wherever its points
/// are: random waves and windows against the same wave with points added on its lines.
#[test]
fn edges_do_not_depend_on_the_points_beside_the_window() {
    let mut seed = 0x0dd_ba11_cafe_f00du64;
    let mut rnd = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 11) as f64 / (1u64 << 53) as f64
    };
    let mut seen = 0;
    for case in 0..300 {
        let (mut x, mut y) = (vec![0.0], vec![rnd()]);
        for _ in 0..30 {
            x.push(x[x.len() - 1] + 0.1 + rnd());
            y.push(rnd());
        }
        let end = x[30];
        let (lo, hi) = (0.4 * rnd() * end, (0.6 + 0.4 * rnd()) * end);
        let got = edges(&x, &y, lo, hi, 0.5, 0.1);
        let all = edges(&x, &y, 0.0, end, 0.5, 0.1);
        let want: Vec<Edge> = (all.into_iter())
            .filter(|e| e.t >= lo && e.t <= hi)
            .collect();
        assert_eq!(got, want, "case {case}");
        // points just inside and outside both ends
        let (mut xs, mut ys) = (x.clone(), y.clone());
        for t in [lo - 1e-3, lo + 1e-3, hi - 1e-3, hi + 1e-3] {
            if t > 0.0 && t < end {
                let v = value_at(&xs, &ys, t);
                let i = xs.partition_point(|v| *v < t);
                xs.insert(i, t);
                ys.insert(i, v);
            }
        }
        let dense = edges(&xs, &ys, lo, hi, 0.5, 0.1);
        assert_eq!(got.len(), dense.len(), "case {case}");
        for (a, b) in got.iter().zip(&dense) {
            assert!(
                a.rising == b.rising && (a.t - b.t).abs() < 1e-9,
                "case {case}"
            );
        }
        seen += got.len();
    }
    assert!(seen > 500);
}

#[test]
fn an_edge_cut_by_the_end_of_the_window_counts() {
    // rises at 1, 11, 21, 31, 42 ns; the ramp of the last one goes from 41.6 to 42.4 ns, the window
    // ends at 42.25 ns. Periods 10, 10, 10, 11: population sigma sqrt(3)/4 ns
    let mut e = vec![];
    for t in [1.0, 11.0, 21.0, 31.0, 42.0] {
        e.push((t * 1e-9, true));
        e.push(((t + 5.0) * 1e-9, false));
    }
    let (x, y) = logic(&e, 0.4e-9, 50e-9);
    let o = JitterOptions {
        signals: vec!["V(clk)".into()],
        level: Some(0.5),
        hyst: Some(0.05),
        to: Some(42.02e-9),
        ..JitterOptions::default()
    };
    let name = set(x.clone(), y.clone()).runs[0].signals[0].name.clone();
    let r = analyze(
        &set(x, y),
        &JitterOptions {
            signals: vec![name],
            ..o
        },
    );
    let s = &r.runs[0].signals[0];
    assert_eq!(s.edges, 5);
    let sigma = 3f64.sqrt() / 4.0 * 1e-9;
    assert!((s.period.unwrap().std / sigma - 1.0).abs() < 1e-9);
}

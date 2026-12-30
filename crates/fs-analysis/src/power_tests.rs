//! Closed-form reference vectors of the `power` analysis and the IEC 61000-3-2 evaluation.

use crate::cycles::PeriodSource;
use crate::iec61000_3_2::{self as iec, IecClass, IecInput, Status};
use crate::input::{Run, RunSet, Signal};
use crate::power::{
    FUNDAMENTAL_FLOOR, PairSpec, PowerOptions, analyze, clamp_pf, fundamental_resolved,
    mean_product,
};
use std::f64::consts::{PI, SQRT_2, TAU};

const F: f64 = 50.0;
const VPK: f64 = 325.0;

fn sin(x: f64) -> f64 {
    fs_libm::sin(x)
}

/// A run of `cycles` mains cycles at `per` points per cycle with traces (name, f(t)).
fn run(cycles: usize, per: usize, traces: &[(&str, &dyn Fn(f64) -> f64)]) -> RunSet {
    let n = cycles * per;
    let x: Vec<f64> = (0..=n).map(|k| k as f64 / (per as f64 * F)).collect();
    let signals = traces
        .iter()
        .map(|(name, f)| Signal {
            name: (*name).into(),
            unit: if name.starts_with('I') { "A" } else { "V" }.into(),
            y: x.iter().map(|&t| f(t)).collect(),
        })
        .collect();
    RunSet {
        source: "synthetic".into(),
        runs: vec![Run {
            step: 1,
            label: None,
            x,
            signals,
        }],
    }
}

fn vmains(t: f64) -> f64 {
    VPK * sin(TAU * F * t)
}

/// Square current of amplitude `a` in phase with the voltage.
fn square(a: f64) -> impl Fn(f64) -> f64 {
    move |t: f64| {
        let ph = (t * F).fract();
        if ph < 0.5 { a } else { -a }
    }
}

fn opts(pairs: &str) -> PowerOptions {
    PowerOptions {
        pairs: PairSpec::parse_list(pairs).unwrap(),
        period: PeriodSource::Freq(F),
        ..Default::default()
    }
}

fn close(a: f64, b: f64, rel: f64) -> bool {
    (a - b).abs() <= rel * b.abs()
}

#[test]
fn pair_parsing() {
    let p = PairSpec::parse_list("in=V(l,n);-I(Vmains), out = V(out) ; I(Rload),x=V(a,0);I(D1)")
        .unwrap();
    assert_eq!(p.len(), 3);
    assert_eq!(
        (p[0].v_plus.as_str(), p[0].v_minus.as_deref()),
        ("V(l)", Some("V(n)"))
    );
    assert!(p[0].i_negate && p[0].i == "I(Vmains)");
    assert_eq!(
        (p[1].name.as_str(), p[1].v_plus.as_str()),
        ("out", "V(out)")
    );
    assert!(!p[1].i_negate && p[1].v_minus.is_none());
    assert!(p[2].v_minus.is_none());
    for bad in ["in", "in=V(a)", "=V(a);I(b)", "in=;I(b)"] {
        assert!(PairSpec::parse(bad).is_err(), "{bad}");
    }
}

#[test]
fn resistive_load_pf_one() {
    let r = 100.0;
    let set = run(12, 2000, &[("V(a)", &vmains), ("I(R)", &|t| vmains(t) / r)]);
    let rep = analyze(&set, &opts("load=V(a);I(R)"));
    let ru = &rep.runs[0];
    assert!(ru.ok(), "{:?} {:?}", ru.error, ru.notices);
    let p = &ru.pairs[0];
    let pref = VPK * VPK / 2.0 / r;
    // the piecewise-linear reading of a sampled sine is low by (w dt)^2 / 6 = 1.6e-6 here
    assert!(close(p.p.unwrap(), pref, 1e-5), "{:?}", p.p);
    assert!(close(p.vrms.unwrap(), VPK / SQRT_2, 1e-6));
    assert!(close(p.pf.unwrap(), 1.0, 1e-9));
    assert!(p.pf.unwrap() <= 1.0, "{:?}", p.pf);
    assert!(close(p.dpf.unwrap(), 1.0, 1e-9));
    assert!(p.q1.unwrap().abs() < 1e-6 * pref);
    assert!(p.n.unwrap() < 1e-3 * pref);
    assert!(p.thd_i.unwrap() < 1e-4);
    assert!(close(p.v1.unwrap(), VPK / SQRT_2, 1e-5));
    assert_eq!(ru.window.unwrap().n_cycles, 12);
}

#[test]
fn rl_load_pf_cos_phi() {
    // current lags by 30 deg
    let phi = PI / 6.0;
    let ipk = 2.0;
    let set = run(
        12,
        2000,
        &[
            ("V(a)", &vmains),
            ("I(L)", &|t| ipk * sin(TAU * F * t - phi)),
        ],
    );
    let rep = analyze(&set, &opts("rl=V(a);I(L)"));
    let p = &rep.runs[0].pairs[0];
    let c = fs_libm::cos(phi);
    let (vr, ir) = (VPK / SQRT_2, ipk / SQRT_2);
    assert!(close(p.pf.unwrap(), c, 1e-6), "{:?}", p.pf);
    assert!(close(p.dpf.unwrap(), c, 1e-6));
    assert!(close(p.phi1_deg.unwrap(), 30.0, 1e-5), "{:?}", p.phi1_deg);
    assert!(close(p.q1.unwrap(), vr * ir * 0.5, 1e-5));
    assert!(close(p.p.unwrap(), vr * ir * c, 1e-5));
    // pure sinusoids: the nonactive power is the fundamental reactive power
    assert!(close(p.n.unwrap(), p.q1.unwrap(), 1e-4));
}

#[test]
fn square_current_harmonic_series() {
    let a = 1.0;
    let set = run(12, 20000, &[("V(a)", &vmains), ("I(x)", &square(a))]);
    let rep = analyze(&set, &opts("sq=V(a);I(x)"));
    let p = &rep.runs[0].pairs[0];
    let i1 = 4.0 * a / (PI * SQRT_2);
    let ih = &p.i_harmonics;
    assert!(close(ih[1], i1, 1e-4), "{}", ih[1]);
    assert!(ih.len() > 40, "{}", ih.len());
    for (h, &x) in ih.iter().enumerate().take(41).skip(2) {
        let want = if h % 2 == 1 { i1 / h as f64 } else { 0.0 };
        assert!((x - want).abs() <= 1e-3 * i1, "h{h}: {x} vs {want}");
    }
    // PF = I1 / I (in phase), DPF = 1
    assert!(close(p.pf.unwrap(), i1 / a, 1e-4), "{:?}", p.pf);
    assert!(close(p.dpf.unwrap(), 1.0, 1e-6));
    let thd: f64 = (3..=39)
        .step_by(2)
        .map(|h| 1.0 / (h * h) as f64)
        .sum::<f64>()
        .sqrt();
    assert!(close(p.thd_i.unwrap(), thd, 1e-3), "{:?} vs {thd}", p.thd_i);
}

fn iec_run(a: f64, class: IecClass, power: Option<f64>) -> crate::power::RunPower {
    let set = run(12, 8000, &[("V(a)", &vmains), ("I(x)", &square(a))]);
    let mut o = opts("in=V(a);I(x)");
    o.iec = Some(class);
    o.power = power;
    analyze(&set, &o).runs.remove(0)
}

#[test]
fn class_a_square_current() {
    let i1 = 4.0 / (PI * SQRT_2);
    // 1 A square: I3 = 0.300 A < 2.30 A
    let r = iec_run(1.0, IecClass::A, None);
    let v = r.iec.as_ref().unwrap();
    assert!(v.pass && !v.no_limits, "{:?}", r.notices);
    let h3 = &v.table()[1];
    assert_eq!(h3.order, 3);
    assert!(close(h3.current, i1 / 3.0, 1e-3));
    assert_eq!(h3.limit, Some(2.30));
    assert!(close(h3.margin.unwrap(), 2.30 - i1 / 3.0, 1e-3));
    // even orders are ~0: ignored (below 5 mA / 0.6 %)
    assert_eq!(v.table()[0].status, Status::Ignored);
    // 10 A square: I3 = 3.0 A > 2.30 A -> FAIL, worst order reported
    let r = iec_run(10.0, IecClass::A, None);
    let v = r.iec.as_ref().unwrap();
    assert!(!v.pass);
    assert_eq!(v.table()[1].status, Status::Fail);
    assert!(v.worst().is_some());
    // class B = 1.5 x Table 1
    let r = iec_run(10.0, IecClass::B, None);
    assert_eq!(r.iec.as_ref().unwrap().table()[1].limit, Some(1.5 * 2.30));
}

#[test]
fn class_d_power_scaled_and_75w_rule() {
    let r = iec_run(2.5, IecClass::D, None);
    let v = r.iec.as_ref().unwrap();
    let p = r.pairs[0].p.unwrap();
    // h3: min(3.4 mA/W x P, 2.30 A); h5: min(1.9 mA/W x P, 1.14)
    let l3 = v.table()[1].limit.unwrap();
    let want = 3.4e-3 * p;
    assert!(close(l3, if want < 2.30 { want } else { 2.30 }, 1e-12));
    let l5 = v.table()[3].limit.unwrap();
    let w5 = 1.9e-3 * p;
    assert!(close(l5, if w5 < 1.14 { w5 } else { 1.14 }, 1e-12));
    // even orders have no Class D limit in Table 3
    assert_eq!(v.table()[0].status, Status::NoLimit);
    // 0.2 A square: P ~ 41 W <= 75 W -> no limits (7.1)
    let r = iec_run(0.2, IecClass::D, None);
    let v = r.iec.as_ref().unwrap();
    assert!(v.no_limits && v.pass);
    // a given power overrides the measured one (and is flagged when > 10 % off)
    let r = iec_run(0.2, IecClass::D, Some(300.0));
    let v = r.iec.as_ref().unwrap();
    assert!(!v.no_limits && v.power == 300.0);
    assert!(r.notices.iter().any(|n| n.contains("+-10 %")));
}

#[test]
fn class_c_relative_limits() {
    // > 25 W: Table 2 relative to the fundamental; a square wave has I3 = 33 % of I1 > 27 %
    let r = iec_run(1.0, IecClass::C, None);
    let v = r.iec.as_ref().unwrap();
    assert!(!v.pass);
    let h3 = &v.table()[1];
    assert!(close(h3.limit.unwrap(), 0.27 * v.i1_ref, 1e-12));
    // 5..25 W (0.1 A square: P ~ 20.7 W): three alternatives. Alt 1 (3.85/h mA/W) fails at
    // h13 (6.9 mA > 6.1 mA); alt 2 passes (h3 33 % <= 86 %, h5 20 % <= 61 %; the in-phase
    // square reaches the threshold at 0 deg, peaks at once, stays up to 180 deg); alt 3 passes
    // (THD 48 % <= 70 %, h3 33 % <= 35 %, h5 20 % <= 25 %, h7 14 %, h9 11 %, h11 9 %).
    let r = iec_run(0.1, IecClass::C, None);
    let v = r.iec.as_ref().unwrap();
    assert_eq!(v.alternatives.len(), 3, "{:?}", r.notices);
    assert!(!v.alternatives[0].pass);
    let h13 = &v.alternatives[0].harmonics[11];
    assert_eq!((h13.order, h13.status), (13, Status::Fail));
    assert!(v.alternatives[1].pass, "{:?}", v.alternatives[1].conditions);
    assert!(v.alternatives[2].pass);
    assert!(v.pass);
    assert_eq!(v.chosen, Some(1));
}

#[test]
fn table_values_from_the_note() {
    assert_eq!(iec::table1(2), Some(1.08));
    assert_eq!(iec::table1(3), Some(2.30));
    assert_eq!(iec::table1(13), Some(0.21));
    assert!(close(iec::table1(8).unwrap(), 0.23, 1e-15));
    assert!(close(iec::table1(40).unwrap(), 0.23 * 8.0 / 40.0, 1e-15));
    assert!(close(iec::table1(15).unwrap(), 0.15, 1e-15));
    assert!(close(iec::table1(39).unwrap(), 0.15 * 15.0 / 39.0, 1e-15));
    assert_eq!(iec::table1(1), None);
    assert_eq!(iec::table1(41), None);
    assert_eq!(iec::table2_pct(3), Some(27.0));
    assert_eq!(iec::table2_pct(4), None);
    assert!(close(iec::table3_ma_per_w(13).unwrap(), 3.85 / 13.0, 1e-15));
    assert_eq!(iec::table3_amax(15), iec::table1(15));
    assert_eq!(iec::table3_ma_per_w(2), None);
}

/// Class C rows as confirmed by main's standards query (IEC 61000-3-2 ed5.1 Table 2
/// with A2:2024, refs and
/// tables/iec61000-3-2ed5.1b/table2.json in the standards repo): > 25 W h2 2, h3 27, h5 10,
/// h7 7, h9 5, odd 11..39 3 %; the standard gives no PF (lambda) formula for h3: footnote b only
/// says 27 % assumes PF >= 0.90. <= 25 W (7.4.3): alt 1 = Table 3 col 2 (h3 3.4 mA/W); alt 2
/// h3 <= 86 %, h5 <= 61 % + waveform; alt 3 h2 5, h3 35, h5 25, h7 30, h9/h11 20 %, THD <= 70 %.
#[test]
fn class_c_rows_match_the_standard_and_low_pf_keeps_27_percent_with_a_notice() {
    let t2 = [
        (2, 2.0),
        (3, 27.0),
        (5, 10.0),
        (7, 7.0),
        (9, 5.0),
        (11, 3.0),
        (39, 3.0),
    ];
    for (h, p) in t2 {
        assert_eq!(iec::table2_pct(h), Some(p), "h{h}");
    }
    for h in [4, 6, 10, 40] {
        assert_eq!(iec::table2_pct(h), None, "h{h}");
    }
    assert_eq!(iec::table3_ma_per_w(3), Some(3.4));
    assert_eq!(iec::class_c_alt2_pct(3), Some(86.0));
    assert_eq!(iec::class_c_alt2_pct(5), Some(61.0));
    assert_eq!(iec::class_c_alt2_pct(7), None);
    let a3 = [
        (2, 5.0),
        (3, 35.0),
        (5, 25.0),
        (7, 30.0),
        (9, 20.0),
        (11, 20.0),
    ];
    for (h, p) in a3 {
        assert_eq!(iec::class_c_alt3_pct(h), Some(p), "h{h}");
    }
    assert_eq!(iec::class_c_alt3_pct(13), None);

    // PF < 0.90 above 25 W: h3 stays 27 % of I1 (no guessed PF formula), loud notice
    let mut hs = vec![0.0; 41];
    hs[1] = 1.0;
    hs[3] = 0.2;
    let mut i = input(IecClass::C, hs, 100.0);
    i.pf = Some(0.6);
    let r = iec::evaluate(&i);
    assert_eq!(r.alternatives.len(), 1);
    let h3 = &r.alternatives[0].harmonics[1];
    assert_eq!(h3.order, 3);
    assert!(close(h3.limit.unwrap(), 0.27 * r.i1_ref, 1e-12));
    assert!(
        r.notices.iter().any(|n| n.contains("27 % is used")),
        "{:?}",
        r.notices
    );
    // PF >= 0.90: no notice
    i.pf = Some(0.95);
    let r = iec::evaluate(&i);
    assert!(
        !r.notices.iter().any(|n| n.contains("27 % is used")),
        "{:?}",
        r.notices
    );
}

fn input(class: IecClass, hs: Vec<f64>, power: f64) -> IecInput {
    IecInput {
        class,
        irms: 1.0,
        harmonics: hs,
        power,
        power_given: true,
        measured_power: power,
        i1_ref: 1.0,
        i1_given: true,
        pf: Some(1.0),
        waveform: Err("n/a".into()),
        freq: 50.0,
        v1: Some(230.0),
    }
}

#[test]
fn pohc_exemption_for_high_odd_orders() {
    let mut hs = vec![0.0; 41];
    hs[1] = 1.0;
    let l21 = iec::table1(21).unwrap();
    hs[21] = 1.3 * l21;
    let v = iec::evaluate(&input(IecClass::A, hs.clone(), 500.0));
    assert_eq!(v.table()[19].order, 21);
    assert_eq!(v.table()[19].status, Status::PohcExempt);
    assert!(v.pass);
    hs[21] = 1.6 * l21;
    let v = iec::evaluate(&input(IecClass::A, hs, 500.0));
    assert_eq!(v.table()[19].status, Status::Fail);
    assert!(!v.pass);
}

/// A current 10 degrees behind the voltage: from 0 up to its peak at 60 degrees, in a straight line
/// down to 0 at 190. At the zero crossing of the voltage the end of the half cycle before still
/// carries 10 / 130 of the peak, with the other sign: that is no pulse of this half cycle.
#[test]
fn waveform_rule_of_a_lagging_current() {
    let (per, n) = (3600, 2);
    let half = |d: f64| {
        if d < 50.0 {
            d / 50.0
        } else {
            (180.0 - d) / 130.0
        }
    };
    let y: Vec<f64> = (0..per * n)
        .map(|k| {
            let d = (k as f64 * 360.0 / per as f64 - 10.0).rem_euclid(360.0);
            if d < 180.0 { half(d) } else { -half(d - 180.0) }
        })
        .collect();
    // the same with the probe the other way round
    for y in [y.iter().map(|y| -y).collect(), y] {
        let w = iec::waveform_rule(&y, n, -PI / 2.0).unwrap();
        assert!(w.pass, "{w:?}");
        // 5 % is reached 2.5 degrees after the zero crossing of the current
        assert!((w.threshold_angle - 12.5).abs() < 0.2, "{w:?}");
        assert!((w.peak_angle - 60.0).abs() < 0.2, "{w:?}");
        assert_eq!(w.fall_angle, 180.0);
    }
}

#[test]
fn waveform_rule_closed_form() {
    // current pulse |sin| shape between 20 and 120 deg of each half cycle, peak at 70 deg
    let per = 3600;
    let n = 2;
    let pulse = |a0: f64, a1: f64| -> Vec<f64> {
        (0..per * n)
            .map(|k| {
                let deg = (k % per) as f64 * 360.0 / per as f64;
                let (h, s) = if deg < 180.0 {
                    (deg, 1.0)
                } else {
                    (deg - 180.0, -1.0)
                };
                if h >= a0 && h <= a1 {
                    s * fs_libm::sin(PI * (h - a0) / (a1 - a0))
                } else {
                    0.0
                }
            })
            .collect()
    };
    // voltage = sin: phase -pi/2 in the cos reference; zero crossings at 0 and 180 deg
    let theta = -PI / 2.0;
    let w = iec::waveform_rule(&pulse(10.0, 110.0), n, theta).unwrap();
    // threshold 5 % reached ~1 deg after the start, peak at 60 deg, falls below at ~109 deg
    assert!(w.pass, "{w:?}");
    assert!((w.peak_angle - 60.0).abs() < 0.2, "{w:?}");
    // a late rectifier pulse (70..100 deg) misses the 60 deg and 65 deg rules
    let w = iec::waveform_rule(&pulse(70.0, 100.0), n, theta).unwrap();
    assert!(
        !w.pass && w.threshold_angle > 60.0 && w.peak_angle > 65.0,
        "{w:?}"
    );
    assert!(iec::waveform_rule(&[0.0; 10], 1, 0.0).is_err());
}

#[test]
fn efficiency_and_exact_product() {
    // a 90 % efficient DC output: P_out = 0.9 P_in
    let r = 100.0;
    let pin = VPK * VPK / 2.0 / r;
    let vout = 12.0;
    let iout = 0.9 * pin / vout;
    let set = run(
        12,
        2000,
        &[
            ("V(a)", &vmains),
            ("I(R)", &|t| vmains(t) / r),
            ("V(o)", &|_| vout),
            ("I(o)", &|_| iout),
        ],
    );
    let mut o = opts("in=V(a);I(R),out=V(o);I(o)");
    o.input = Some("in".into());
    o.output = Some("out".into());
    let rep = analyze(&set, &o);
    let e = rep.runs[0].efficiency.as_ref().unwrap();
    assert!(close(e.eta.unwrap(), 0.9, 1e-5), "{e:?}");
    assert!(close(e.loss.unwrap(), 0.1 * pin, 1e-4));
    // exact product of two ramps over [0, 1]: int t * (1 - t) = 1/6
    let x = [0.0, 1.0];
    assert!((mean_product(&x, &[0.0, 1.0], &[1.0, 0.0], 0.0, 1.0) - 1.0 / 6.0).abs() < 1e-15);
}

#[test]
fn failure_paths_are_loud() {
    // too short: 3 cycles, settle needs 5
    let set = run(
        3,
        400,
        &[("V(a)", &vmains), ("I(R)", &|t| vmains(t) / 10.0)],
    );
    let rep = analyze(&set, &opts("p=V(a);I(R)"));
    let r = &rep.runs[0];
    assert!(!r.ok() && r.pairs.is_empty() && r.window.is_none());
    assert!(
        rep.notices().iter().any(|n| n.contains("not settled")),
        "{:?}",
        rep.notices()
    );
    assert!(rep.negative());
    assert!(rep.json().contains("\"window\":null"));
    // missing current trace
    let set = run(12, 400, &[("V(a)", &vmains)]);
    let rep = analyze(&set, &opts("p=V(a);I(R)"));
    assert!(
        rep.runs[0]
            .error
            .as_deref()
            .unwrap()
            .contains("I(R) is not in the run")
    );
    // empty window
    let set = run(
        12,
        400,
        &[("V(a)", &vmains), ("I(R)", &|t| vmains(t) / 10.0)],
    );
    let mut o = opts("p=V(a);I(R)");
    o.from = Some(1.0);
    let rep = analyze(&set, &o);
    assert!(rep.runs[0].error.is_some());
    // not periodic (crossings of a ramp): no period, no numbers
    let set = run(12, 400, &[("V(a)", &|t| t), ("I(R)", &|t| t)]);
    let mut o = opts("p=V(a);I(R)");
    o.period = PeriodSource::Crossings {
        level: None,
        hyst: None,
    };
    let rep = analyze(&set, &o);
    assert!(rep.runs[0].error.is_some() && rep.runs[0].pairs.is_empty());
    // zero current: S = 0 -> PF null with a notice, never 0 or 1
    let set = run(12, 400, &[("V(a)", &vmains), ("I(R)", &|_| 0.0)]);
    let rep = analyze(&set, &opts("p=V(a);I(R)"));
    let p = &rep.runs[0].pairs[0];
    assert!(p.pf.is_none() && p.dpf.is_none());
    assert!(rep.runs[0].notices.iter().any(|n| n.contains("S = 0")));
    assert!(rep.json().contains("\"pf\":null"));
    // usage checks
    let mut o = opts("p=V(a);I(R)");
    o.input = Some("p".into());
    assert!(o.validate().is_err());
    assert!(opts("p=V(a);I(R),P=V(b);I(c)").validate().is_err());
}

/// |P| <= S only up to rounding; PF is clamped to [-1, 1] (a resistor printed
/// 1.0000000000000095), NaN passes through.
#[test]
fn pf_clamped_to_unit_interval() {
    assert_eq!(clamp_pf(1.000_000_000_000_009_5), 1.0);
    assert_eq!(clamp_pf(-1.000_000_000_000_009_5), -1.0);
    assert_eq!(clamp_pf(0.5), 0.5);
    assert!(clamp_pf(f64::NAN).is_nan());
    for r in [1.0, 3.3, 47.0, 1e3] {
        let set = run(5, 777, &[("V(a)", &vmains), ("I(R)", &|t| vmains(t) / r)]);
        let rep = analyze(&set, &opts("load=V(a);I(R)"));
        let pf = rep.runs[0].pairs[0].pf.unwrap();
        assert!(
            (-1.0..=1.0).contains(&pf) && close(pf, 1.0, 1e-9),
            "{r}: {pf}"
        );
    }
}

/// A DC pair has no resolved fundamental: THD_i, THD_v, phi1, DPF are None with a
/// notice instead of a ratio of DFT rounding noise (saw THD_i = 6e6).
#[test]
fn dc_pair_has_no_harmonic_ratios() {
    // a settled DC current carries rounding-level residue: here a 1e-10 A second harmonic
    // and a 1e-15 A fundamental (a few ulp of 0.5 A), i.e. THD_i ~ 1e5 if computed
    let idc = |t: f64| 0.5 + 1e-10 * sin(2.0 * TAU * F * t) + 1e-15 * sin(TAU * F * t);
    let set = run(10, 1000, &[("V(a)", &|_| 12.0), ("I(R)", &idc)]);
    let rep = analyze(&set, &opts("dc=V(a);I(R)"));
    let ru = &rep.runs[0];
    let p = &ru.pairs[0];
    assert!(close(p.p.unwrap(), 6.0, 1e-12), "{:?}", p.p);
    assert!(close(p.pf.unwrap(), 1.0, 1e-12), "{:?}", p.pf);
    assert_eq!(
        (p.thd_i, p.thd_v, p.dpf, p.phi1_deg),
        (None, None, None, None)
    );
    assert!(p.i1.unwrap() <= FUNDAMENTAL_FLOOR * 0.5, "{:?}", p.i1);
    assert!(
        ru.notices
            .iter()
            .any(|n| n.contains("fundamental I1") && n.contains("no THD")),
        "{:?}",
        ru.notices
    );
    // a small ripple on a large DC is still resolved: 1 mA on 1 A gives its THD
    assert!(fundamental_resolved(1e-3, 1.0) && !fundamental_resolved(1e-7, 1.0));
    assert!(!fundamental_resolved(0.0, 0.0) && !fundamental_resolved(f64::NAN, 1.0));
    let ripple = |t: f64| 1.0 + 1e-3 * sin(TAU * F * t);
    let set = run(10, 1000, &[("V(a)", &vmains), ("I(R)", &ripple)]);
    let rep = analyze(&set, &opts("x=V(a);I(R)"));
    let thd = rep.runs[0].pairs[0]
        .thd_i
        .expect("resolved ripple keeps THD_i");
    assert!(thd < 1e-3, "{thd}");
}

/// Class C relative limits need a resolved measured fundamental (the shared
/// FUNDAMENTAL_FLOOR, as for THD_i): a DC pair gets no verdict (JSON pass null) and a notice,
/// not a verdict against limits scaled to DFT rounding noise. A given fundamental is used as is.
#[test]
fn class_c_unresolved_fundamental_has_no_verdict() {
    let mut hs = vec![0.0; 41];
    hs[1] = 1e-15; // rounding residue of a 0.5 A DC current
    hs[3] = 1e-10;
    let mut i = input(IecClass::C, hs, 100.0);
    i.irms = 0.5;
    i.i1_ref = 1e-15;
    i.i1_given = false;
    let r = iec::evaluate(&i);
    assert!(r.alternatives.is_empty() && r.chosen.is_none());
    assert_eq!(r.verdict(), None);
    assert!(!r.pass);
    assert!(
        r.notices
            .iter()
            .any(|n| n.contains("measured fundamental current") && n.contains("no verdict")),
        "{:?}",
        r.notices
    );
    assert!(crate::power::iec_json(&r, "x").contains("\"pass\":null"));
    // just above the floor: evaluated
    i.i1_ref = 2.0 * FUNDAMENTAL_FLOOR * i.irms;
    let r = iec::evaluate(&i);
    assert_eq!(r.alternatives.len(), 1);
    assert!(r.verdict().is_some());
    // a given (manufacturer) fundamental bypasses the floor
    i.i1_ref = 1e-15;
    i.i1_given = true;
    let r = iec::evaluate(&i);
    assert_eq!(r.alternatives.len(), 1);
    // A/B/D reports always carry a verdict
    let r = iec::evaluate(&input(IecClass::A, vec![0.0; 41], 100.0));
    assert_eq!(r.verdict(), Some(r.pass));
}

use super::*;

/// A wave sampled at `n` uniform points on [0, tend] from `f`.
fn wave(n: usize, tend: f64, f: impl Fn(f64) -> f64) -> Wave {
    let t: Vec<f64> = (0..n).map(|k| tend * k as f64 / (n - 1) as f64).collect();
    let x = t.iter().map(|&s| f(s)).collect();
    Wave {
        t,
        names: vec!["v(sw)".into()],
        cols: vec![x],
        compressed: false,
    }
}

const TEND: f64 = 100e-6;
const TWO_PI: f64 = 2.0 * std::f64::consts::PI;

/// A decaying 10 MHz ring on a 5 V level (the vin24 switch-node ring, amplitude 0.4 V -> 15 mV).
fn ring(t: f64, phase: f64) -> f64 {
    5.0 + 0.4 * (-t / 30e-6).exp() * (TWO_PI * 10e6 * t + phase).sin()
}

fn kinds(r: &Report) -> [usize; 4] {
    r.counts
}

#[test]
fn identical_waves_pass() {
    let a = wave(20_001, TEND, |t| ring(t, 0.0));
    let r = compare(
        std::slice::from_ref(&a),
        std::slice::from_ref(&a),
        &Tol::default(),
    );
    assert!(!r.flagged(), "{}", r.line());
    // equal point counts: density score 1/dens_ratio
    assert_eq!(r.max_score, [0.0, 0.0, 0.0, 0.25], "{}", r.line());
    assert_eq!((r.signals, r.steps, r.points_lt), (1, 1, 20_001));
}

#[test]
fn phase_shift_and_other_grid_pass() {
    // same ring, shifted by 1/3 period, on a grid with half the points: no finding
    let lt = wave(20_001, TEND, |t| ring(t, 0.0));
    let en = wave(10_001, TEND, |t| ring(t, 2.0));
    let r = compare(&[lt], &[en], &Tol::default());
    assert!(!r.flagged(), "{}", r.line());
}

#[test]
fn lost_ring_is_flagged() {
    // the vin24 case: the engine's ring dies at 19 us and the line stays flat (+0.66 mV)
    let lt = wave(20_001, TEND, |t| ring(t, 0.0));
    let en = wave(
        20_001,
        TEND,
        |t| if t < 19e-6 { ring(t, 0.0) } else { 5.00066 },
    );
    let r = compare(&[lt], &[en], &Tol::default());
    assert!(r.lost_dynamics(), "{}", r.line());
    assert!(r.counts[Kind::Rms as usize] > 0 && r.counts[Kind::Envelope as usize] > 0);
    // nothing before 19 us
    assert!(r.top.iter().all(|f| f.t1 > 19e-6), "{:?}", r.top);
    // the RMS finding names the signal and both values
    let f = r.top.iter().find(|f| f.kind == Kind::Rms).unwrap();
    assert_eq!(f.signal, "v(sw)");
    assert!(f.lt > 1e-3 && f.en < 1e-6, "{f:?}");
}

#[test]
fn spike_is_flagged_by_the_envelope() {
    // seen on an external deck: one accepted point at -1e9 V
    let lt = wave(2_001, TEND, |t| 12.0 * (t / TEND));
    let mut en = wave(2_001, TEND, |t| 12.0 * (t / TEND));
    en.cols[0][1000] = -1e9;
    let r = compare(&[lt], &[en], &Tol::default());
    // the point lies on a window boundary: both windows
    assert_eq!(kinds(&r)[Kind::Envelope as usize], 2, "{}", r.line());
    assert!(r.max_score[Kind::Envelope as usize] > 1e8, "{}", r.line());
    // a non-finite value is flagged too
    let lt = wave(2_001, TEND, |t| 12.0 * (t / TEND));
    let mut en = lt.clone();
    en.cols[0][7] = f64::NAN;
    let r = compare(&[lt], &[en], &Tol::default());
    assert!(r.counts[Kind::Envelope as usize] >= 1, "{}", r.line());
}

#[test]
fn doubled_frequency_is_flagged_by_crossings() {
    let lt = wave(40_001, TEND, |t| (TWO_PI * 1e6 * t).sin());
    let en = wave(40_001, TEND, |t| (TWO_PI * 2e6 * t).sin());
    let r = compare(&[lt], &[en], &Tol::default());
    assert!(r.counts[Kind::Crossings as usize] > 0, "{}", r.line());
    assert_eq!(r.counts[Kind::Envelope as usize], 0, "{}", r.line());
    assert_eq!(r.counts[Kind::Rms as usize], 0, "{}", r.line());
}

#[test]
fn sparse_engine_is_flagged_by_density() {
    let lt = wave(32_001, TEND, |t| (TWO_PI * 1e5 * t).sin());
    let en = wave(3_201, TEND, |t| (TWO_PI * 1e5 * t).sin());
    let r = compare(&[lt], &[en], &Tol::default());
    assert_eq!(r.counts[Kind::Density as usize], 32, "{}", r.line());
    assert!(!r.lost_dynamics(), "{}", r.line());
}

#[test]
fn quiet_noise_is_not_a_finding() {
    // float32-level wiggles on a 3.3 V rail: below the floor, no crossings judged
    let lt = wave(10_001, TEND, |t| 3.3 + 1e-7 * (TWO_PI * 3e6 * t).sin());
    let en = wave(9_001, TEND, |t| 3.3 - 2e-7 * (TWO_PI * 7e6 * t).sin());
    let r = compare(&[lt], &[en], &Tol::default());
    assert!(!r.flagged(), "{}", r.line());
}

#[test]
fn small_edge_shift_passes_the_envelope() {
    // a step at 50 us vs 50.5 us (within the dilation of a 3.1 us window)
    let lt = wave(10_001, TEND, |t| if t < 50e-6 { 0.0 } else { 5.0 });
    let en = wave(7_001, TEND, |t| if t < 50.5e-6 { 0.0 } else { 5.0 });
    let r = compare(&[lt], &[en], &Tol::default());
    assert_eq!(r.counts[Kind::Envelope as usize], 0, "{}", r.line());
}

#[test]
fn coverage_notes() {
    let lt = wave(1_001, TEND, |t| t);
    let en = wave(501, TEND / 2.0, |t| t);
    let r = compare(&[lt.clone(), lt.clone()], &[en], &Tol::default());
    assert_eq!(r.steps, 1);
    assert!(
        r.notes
            .iter()
            .any(|n| n.starts_with("step count lt 2 en 1"))
    );
    assert!(r.notes.iter().any(|n| n.contains("engine plot ends")));
    let mut other = lt.clone();
    other.names = vec!["v(x)".into()];
    let r = compare(&[lt], &[other], &Tol::default());
    assert_eq!(r.signals, 0);
    assert!(r.notes.iter().any(|n| n.contains("no common signal")));
}

#[test]
fn json_and_line() {
    let lt = wave(20_001, TEND, |t| ring(t, 0.0));
    let en = wave(20_001, TEND, |t| if t < 19e-6 { ring(t, 0.0) } else { 5.0 });
    let r = compare(&[lt], &[en], &Tol::default());
    assert!(r.line().starts_with("WARN envelope="), "{}", r.line());
    let j = r.json();
    assert!(
        j.starts_with("{\"verdict\": \"WARN\", \"lost_dynamics\": true"),
        "{j}"
    );
    assert!(
        j.contains("\"signal\": \"v(sw)\"") && j.ends_with("\"notes\": []}"),
        "{j}"
    );
}

#[test]
fn raw_files_round_trip() {
    use fs_out::raw::{RawHeader, write_raw};
    use fs_out::{AnalysisKind, Column};
    let mk = |w: &Wave| {
        let h = RawHeader::for_kind(
            AnalysisKind::Tran,
            "t",
            "d",
            vec![
                ("time".into(), "time".into()),
                ("V(sw)".into(), "voltage".into()),
            ],
        );
        let mut b = vec![];
        write_raw(
            &mut b,
            &h,
            &[Column::Real(w.t.clone()), Column::Real(w.cols[0].clone())],
        )
        .unwrap();
        b
    };
    let lt = wave(20_001, TEND, |t| ring(t, 0.0));
    let en = wave(20_001, TEND, |t| if t < 19e-6 { ring(t, 0.0) } else { 5.0 });
    let ws = waves_from_raw(&mk(&lt)).unwrap();
    assert_eq!(
        (ws.len(), ws[0].names.clone()),
        (1, vec!["v(sw)".to_string()])
    );
    let r = compare_raw(&mk(&lt), &mk(&en), &Tol::default()).unwrap();
    assert!(r.lost_dynamics(), "{}", r.line());
    let r = compare_raw(&mk(&lt), &mk(&lt), &Tol::default()).unwrap();
    assert!(!r.flagged(), "{}", r.line());
    assert!(compare_raw(b"junk", &mk(&lt), &Tol::default()).is_err());
}

#[test]
fn huge_values_and_lt_overflow() {
    // 1/1e-300: both sides ~1e300, last digits differ (magnitude floor)
    let lt = wave(28, 1e-6, |_| 9.999999999999832e299);
    let en = wave(30, 1e-6, |_| 1e300);
    let r = compare(&[lt], &[en], &Tol::default());
    assert!(!r.flagged(), "{}", r.line());
    // LTspice's float32 raw overflows to inf: the signal is not judged, with a note
    let lt = wave(28, 1e-6, |_| f64::INFINITY);
    let en = wave(30, 1e-6, |_| 3.0e39);
    let r = compare(&[lt], &[en], &Tol::default());
    assert!(!r.flagged(), "{}", r.line());
    assert!(
        r.notes.iter().any(|n| n.contains("not judged")),
        "{:?}",
        r.notes
    );
}

/// Adds a second signal `v(b)` to a one-signal wave.
fn with_b(mut w: Wave, f: impl Fn(f64) -> f64) -> Wave {
    let x = w.t.iter().map(|&s| f(s)).collect();
    w.names.push("v(b)".into());
    w.cols.push(x);
    w
}

#[test]
fn all_signals_unjudged_is_never_a_pass() {
    // Every common signal has a non-finite LTspice value (inf, NaN): nothing was judged
    let lt = with_b(wave(28, 1e-6, |_| f64::INFINITY), |_| f64::NAN);
    let en = with_b(wave(30, 1e-6, |_| 3.0e39), |_| 1.0);
    let r = compare(&[lt], &[en], &Tol::default());
    assert!(!r.flagged(), "{}", r.line());
    assert!(r.vacuous(), "{}", r.line());
    assert_eq!((r.signals, r.common), (0, 2), "{}", r.line());
    assert_eq!(r.verdict(), "n/a", "{}", r.line());
    assert!(r.line().starts_with("n/a"), "{}", r.line());
    assert!(
        r.notes.iter().any(|n| n.contains("not judged")),
        "{:?}",
        r.notes
    );
    assert!(
        r.notes.iter().any(|n| n.contains("no signal judged")),
        "{:?}",
        r.notes
    );
    // mixed: the finite signal is still judged (PASS when it agrees, WARN when it does not)
    let lt = with_b(wave(1001, TEND, |t| ring(t, 0.0)), |_| f64::INFINITY);
    let en = with_b(wave(1001, TEND, |t| ring(t, 0.0)), |_| 1.0);
    let r = compare(
        std::slice::from_ref(&lt),
        std::slice::from_ref(&en),
        &Tol::default(),
    );
    assert_eq!((r.signals, r.common), (1, 2), "{}", r.line());
    assert_eq!(r.verdict(), "PASS", "{}", r.line());
    assert!(
        !r.notes.iter().any(|n| n.contains("no signal judged")),
        "{:?}",
        r.notes
    );
    let en = with_b(wave(1001, TEND, |t| 3.0 * ring(t, 0.0)), |_| 1.0);
    let r = compare(&[lt], &[en], &Tol::default());
    assert_eq!(r.verdict(), "WARN", "{}", r.line());
}

#[test]
fn nothing_compared_is_never_a_pass() {
    // an AC/noise raw has no transient plot: both sides empty
    let r = compare(&[], &[], &Tol::default());
    assert!(r.vacuous() && !r.flagged());
    assert_eq!(r.verdict(), "n/a");
    assert!(r.line().starts_with("n/a"), "{}", r.line());
    assert!(r.json().contains("\"verdict\": \"n/a\""), "{}", r.json());
    // disjoint signal sets
    let a = wave(1001, TEND, |t| ring(t, 0.0));
    let mut b = a.clone();
    b.names = vec!["v(other)".into()];
    let r = compare(
        std::slice::from_ref(&a),
        std::slice::from_ref(&b),
        &Tol::default(),
    );
    assert_eq!(r.verdict(), "n/a", "{}", r.line());
}

// ---- crossing-band variants (gated: XVar::MidFlat) ----

/// Window width of the default 32 windows over TEND.
const WIN: f64 = TEND / 32.0;

/// A 0/1 pulse train with `per_win` pulses per window, high for the first `duty` of each
/// period (shifted by `phase` periods).
fn pulses(t: f64, per_win: f64, duty: f64, phase: f64) -> f64 {
    let p = WIN / per_win;
    let f = (t / p + phase).rem_euclid(1.0);
    if f < duty { 1.0 } else { 0.0 }
}

fn xtol() -> Tol {
    Tol {
        xvar: true,
        ..Tol::default()
    }
}

/// The comparison with gated crossing band `v` (no xvar).
fn gated(lt: &Wave, en: &Wave, v: XVar) -> Report {
    let tol = Tol {
        cross: v,
        ..Tol::default()
    };
    compare(std::slice::from_ref(lt), std::slice::from_ref(en), &tol)
}

fn xv(r: &Report) -> [usize; 4] {
    XVARS.map(|v| r.xvar_flagged(v))
}

/// The xvar pass must not change anything the gate reads.
fn same_gate(lt: &Wave, en: &Wave) -> Report {
    let a = compare(
        std::slice::from_ref(lt),
        std::slice::from_ref(en),
        &Tol::default(),
    );
    let b = compare(std::slice::from_ref(lt), std::slice::from_ref(en), &xtol());
    assert!(a.xvar.is_empty());
    assert_eq!(a.counts, b.counts);
    assert_eq!(a.max_score, b.max_score);
    assert_eq!(a.top, b.top);
    assert_eq!((a.line(), a.json()), (b.line(), b.json()));
    b
}

// duty 7.25/32 of a period: the 32 RMS samples per period see 7 high (mean 0.21875)
const D22: f64 = 7.25 / 32.0;

#[test]
fn xvar_asymmetric_chatter_old_misses_side_flags() {
    // LTspice chatters (8 pulses per window, duty 0.22); the engine switches once per window
    // at 50 %: the old half-band 0.5 x max RMS = 0.25 around LTspice's mean 0.22 never sees
    // its low level (0 < 0.22 - 0.25 is false), so LTspice counts 0 crossings like a quiet
    // wave; the per-side band 0.5 x 0.41 does.
    let lt = wave(200_001, TEND, |t| pulses(t, 8.0, D22, 0.0));
    let en = wave(200_001, TEND, |t| pulses(t, 1.0, 0.5, 0.0));
    let r = same_gate(&lt, &en);
    // gated since the default band flags it, the pre- band did not
    assert_eq!(r.counts[Kind::Crossings as usize], 32, "{}", r.line());
    assert_eq!(
        gated(&lt, &en, XVar::Old).counts[Kind::Crossings as usize],
        0
    );
    let f = xv(&r);
    assert_eq!(f[XVar::Old as usize], 0, "{}", r.xvar_line());
    assert_eq!(f[XVar::Side as usize], 1, "{}", r.xvar_line());
    assert_eq!(f[XVar::Mid as usize], 1, "{}", r.xvar_line());
    assert_eq!(f[XVar::MidFlat as usize], 1, "{}", r.xvar_line());
    assert_eq!(
        r.xvar[0].flagged[XVar::Side as usize],
        32,
        "{:?}",
        r.xvar[0]
    );
}

#[test]
fn xvar_clean_square_passes_all() {
    // the same 50 % square on both sides, the engine a little late on a coarser grid
    let lt = wave(200_001, TEND, |t| pulses(t, 4.0, 0.5, 0.0));
    let en = wave(100_001, TEND, |t| pulses(t, 4.0, 0.5, 0.01));
    let r = same_gate(&lt, &en);
    assert!(!r.flagged(), "{}", r.line());
    assert_eq!(xv(&r), [0, 0, 0, 0], "{}", r.xvar_line());
    assert_eq!(r.xvar[0].judged, [32, 32, 32, 32], "{:?}", r.xvar[0]);
}

#[test]
fn xvar_flat_vs_switching_is_judged_with_the_floor() {
    // the engine sits flat at the high level (base): the old check skips every window
    // (one side's RMS below the floor); the variants judge it with the floor band
    let lt = wave(200_001, TEND, |t| pulses(t, 8.0, D22, 0.0));
    let en = wave(200_001, TEND, |_| 1.0);
    let r = same_gate(&lt, &en);
    assert_eq!(r.xvar[0].judged, [0, 32, 32, 32], "{:?}", r.xvar[0]);
    assert_eq!(xv(&r), [0, 1, 1, 1], "{}", r.xvar_line());
    // flat on both sides: nothing judged, nothing flagged
    let r = same_gate(&en, &en);
    assert_eq!(r.xvar[0].judged, [0, 0, 0, 0], "{:?}", r.xvar[0]);
}

#[test]
fn xvar_low_duty_chatter_needs_the_midrange_centre() {
    // duty 3/32 (the class: LTspice's minority level ~3 %): a mean-centred half-band of
    // 0.5 x RMS misses the low level for any duty below 0.2, per side or not; the midrange
    // centre counts the chatter
    let lt = wave(200_001, TEND, |t| pulses(t, 8.0, 3.25 / 32.0, 0.0));
    let en = wave(200_001, TEND, |_| 1.0);
    let r = same_gate(&lt, &en);
    assert_eq!(xv(&r), [0, 0, 1, 1], "{}", r.xvar_line());
    let l = r.xvar_signal_lines();
    assert_eq!(l.len(), 1, "{l:?}");
    assert!(l[0].starts_with("xsig v(sw) step 0 old 0/0"), "{l:?}");
}

#[test]
fn default_band_is_midf_and_old_is_the_opt_out() {
    assert_eq!(Tol::default().cross, XVar::MidFlat);
    assert_eq!(Tol::default().flat_pp, 10.0);
    for v in XVARS {
        assert_eq!(XVar::parse(v.name()), Some(v));
    }
    assert_eq!(XVar::parse("gated"), None);
}

#[test]
fn low_duty_chatter_vs_flat_engine_is_flagged_by_default() {
    // the case (LTspice 576 crossings vs the engine's 2 on a switch node): LTspice
    // chatters at duty 3/32 between 0 and 1, the engine sits at the high level after one
    // early edge; the pre- band never judged it (the engine side is flat)
    let lt = wave(200_001, TEND, |t| pulses(t, 9.0, 3.25 / 32.0, 0.0));
    let en = wave(200_001, TEND, |t| if t < 0.5 * WIN { 0.0 } else { 1.0 });
    let r = same_gate(&lt, &en);
    assert!(r.counts[Kind::Crossings as usize] >= 31, "{}", r.line());
    assert!(r.flagged(), "{}", r.line());
    let old = gated(&lt, &en, XVar::Old);
    assert_eq!(old.counts[Kind::Crossings as usize], 0, "{}", old.line());
    assert!(
        r.xvar[0].worst[XVar::MidFlat as usize].1 >= 16,
        "{:?}",
        r.xvar[0]
    );
}

/// LTspice flat at 1 V (floor 1 mV), the engine a 0.5-duty square of peak-to-peak `pp` on
/// top of it, 8 pulses per window.
fn flat_vs_square(pp: f64) -> Report {
    let lt = wave(200_001, TEND, |_| 1.0);
    let en = wave(200_001, TEND, |t| 1.0 + pp * pulses(t, 8.0, 0.5, 0.0));
    same_gate(&lt, &en)
}

#[test]
fn flat_side_rule_both_sides_of_the_threshold() {
    // one side flat (LTspice RMS 0 <= floor 1 mV), the engine active (RMS pp/2 > floor):
    // judged only from peak-to-peak 10 x floor = 10 mV on
    let below = flat_vs_square(9e-3);
    let cv = &below.xvar[0];
    assert_eq!(cv.judged[XVar::MidFlat as usize], 0, "{cv:?}");
    assert_eq!(
        below.counts[Kind::Crossings as usize],
        0,
        "{}",
        below.line()
    );
    // mid judges it with the floor band and flags the ripple (the artefact)
    assert_eq!(cv.judged[XVar::Mid as usize], 32, "{cv:?}");
    assert_eq!(cv.flagged[XVar::Mid as usize], 32, "{cv:?}");
    let above = flat_vs_square(11e-3);
    let cv = &above.xvar[0];
    assert_eq!(cv.judged[XVar::MidFlat as usize], 32, "{cv:?}");
    assert_eq!(cv.flagged[XVar::MidFlat as usize], 32, "{cv:?}");
    assert_eq!(
        above.counts[Kind::Crossings as usize],
        32,
        "{}",
        above.line()
    );
    assert_eq!(cv.worst[XVar::MidFlat as usize].1, 0, "{cv:?}");
    // the sides swapped: the rule looks at the active side, whichever it is
    let flat = wave(200_001, TEND, |_| 1.0);
    for (pp, judged) in [(11e-3, 32), (9e-3, 0)] {
        let lt = wave(200_001, TEND, |t| 1.0 + pp * pulses(t, 8.0, 0.5, 0.0));
        let r = same_gate(&lt, &flat);
        assert_eq!(
            r.xvar[0].judged[XVar::MidFlat as usize],
            judged,
            "{pp}: {:?}",
            r.xvar[0]
        );
    }
}

#[test]
fn floor_ripple_guard_is_not_a_crossing_finding() {
    // the newton_jump_counter v(s1) class: LTspice ripples at about 4 x floor on a 5 V level
    // (floor 0.05 V = 1e-2 x the 5 V span), the engine is flat: mid flags it, the flat-side
    // rule does not judge it
    let lt = wave(200_001, TEND, |t| {
        if t < 0.25 * WIN {
            0.0
        } else {
            5.0 + 0.2 * pulses(t, 4.0, 0.5, 0.0)
        }
    });
    let en = wave(200_001, TEND, |t| if t < 0.25 * WIN { 0.0 } else { 5.0 });
    let r = same_gate(&lt, &en);
    assert_eq!(r.counts[Kind::Crossings as usize], 0, "{}", r.line());
    let cv = &r.xvar[0];
    assert!(cv.flagged[XVar::Mid as usize] > 0, "{cv:?}");
    assert_eq!(cv.flagged[XVar::MidFlat as usize], 0, "{cv:?}");
}

#[test]
fn window_table_counts_the_gated_band() {
    // the dump shows the gated band's counts: the low-duty chatter is visible under the
    // default band and invisible under the pre- one
    let lt = wave(200_001, TEND, |t| pulses(t, 8.0, 3.25 / 32.0, 0.0));
    let en = wave(200_001, TEND, |_| 1.0);
    let (a, b) = (std::slice::from_ref(&lt), std::slice::from_ref(&en));
    let rows = window_table(a, b, 0, "v(sw)", &Tol::default()).unwrap();
    assert!(rows[3].cross[0] >= 15, "{:?}", rows[3]);
    assert_eq!(rows[3].cross[1], 0, "{:?}", rows[3]);
    let old = Tol {
        cross: XVar::Old,
        ..Tol::default()
    };
    let rows = window_table(a, b, 0, "v(sw)", &old).unwrap();
    assert_eq!(rows[3].cross[0], 0, "{:?}", rows[3]);
}

/// A capacitor-discharge current: a -48 mA pulse of 13.2 ns (0.1 ns edges) every `per`
/// seconds, 0 between, on a grid with points only at the pulse edges (as a simulator's
/// accepted steps; deck shape, 10 ms span).
fn discharge_pulses(per: f64, phase: f64) -> Wave {
    let (amp, width, edge, tend) = (-48e-3, 13.2e-9, 0.1e-9, 10e-3);
    let (mut t, mut x) = (vec![0.0], vec![0.0]);
    let mut k = 0usize;
    loop {
        let t0 = phase + k as f64 * per;
        if t0 + width + 2.0 * edge >= tend {
            break;
        }
        for (dt, v) in [
            (0.0, 0.0),
            (edge, amp),
            (edge + width, amp),
            (2.0 * edge + width, 0.0),
        ] {
            t.push(t0 + dt);
            x.push(v);
        }
        k += 1;
    }
    t.push(tend);
    x.push(0.0);
    Wave {
        t,
        names: vec!["i(c1)".into()],
        cols: vec![x],
        compressed: false,
    }
}

#[test]
fn narrow_pulse_rms_is_exact_in_every_window() {
    // The AC RMS sampled the interpolant at 256 instants per window (1.22 us here), so a
    // 13 ns pulse every 4 us was hit or missed by the sample grid: RMS 0 in alternate windows.
    // The time average is exact: A sqrt(D (1 - D)) with D the duty (edges count half).
    let lt = discharge_pulses(4.0e-6, 1.7e-6);
    let en = discharge_pulses(3.9943e-6, 0.3e-6);
    let rows = window_table(
        std::slice::from_ref(&lt),
        std::slice::from_ref(&en),
        0,
        "i(c1)",
        &Tol::default(),
    )
    .unwrap();
    assert_eq!(rows.len(), 32);
    for (side, per) in [(0usize, 4.0e-6f64), (1, 3.9943e-6)] {
        let d = (13.2e-9 + 0.1e-9) / per;
        let want = 48e-3 * (d * (1.0 - d)).sqrt();
        for w in &rows {
            let rel = w.rms[side] / want - 1.0;
            // a window holds ~78 pulses: one pulse more or less is ~0.7 % of the RMS
            assert!(
                rel.abs() < 0.02,
                "side {side} window {w:?}: want {want:.4e}"
            );
        }
    }
    let r = compare(&[lt], &[en], &Tol::default());
    assert_eq!(r.counts[Kind::Rms as usize], 0, "{}", r.line());
}

#[test]
fn window_rms_takes_a_jump_at_the_window_edge_from_the_right_side() {
    // a step 0 to 1 as a repeated time point exactly on the boundary of [0, 1] and [1, 2]: each
    // window is flat at its own level (no ramp from the other side's value); a window beyond
    // the samples is the clamped end value
    let (t, x) = ([0.0, 1.0, 1.0, 2.0], [0.0, 0.0, 1.0, 1.0]);
    assert_eq!(mean_rms(&t, &x, 0.0, 1.0), (0.0, 0.0));
    assert_eq!(mean_rms(&t, &x, 1.0, 2.0), (1.0, 0.0));
    assert_eq!(mean_rms(&t, &x, 2.0, 3.0), (1.0, 0.0));
    // a ramp 0 to 1 over [0, 1]: mean 1/2, AC RMS 1/sqrt(12)
    let (m, r) = mean_rms(&[0.0, 1.0], &[0.0, 1.0], 0.0, 1.0);
    assert!((m - 0.5).abs() < 1e-15 && (r - (1.0f64 / 12.0).sqrt()).abs() < 1e-15);
    // a constant 1e300 level on an irregular grid: exactly that level, AC 0 (no overflow)
    let t = [0.0, 0.3e-9, 0.7e-9, 1.1e-9, 3.0e-9];
    assert_eq!(mean_rms(&t, &[1e300; 5], 0.1e-9, 2.9e-9), (1e300, 0.0));
}

/// A minimal LTspice-style binary transient raw (UTF-16LE header as LTspice 17.2.4 writes it
/// time f64, values f32) with the given `Flags:` and `n` rows of v(a) = t.
fn tiny_raw(flags: &str, n: usize) -> Vec<u8> {
    let h = format!(
        "Title: * tiny\nDate: Wed Oct 21 19:57:54 2026\nPlotname: Transient Analysis\n\
         Flags: {flags}\nNo. Variables: 2\nNo. Points: {n:>12}\n\
         Offset:    0.0000000000000000e+00\nCommand: Linear Technology Corporation LTspice\n\
         Variables:\n\t0\ttime\ttime\n\t1\tV(a)\tvoltage\nBinary:\n"
    );
    let mut b: Vec<u8> = h.encode_utf16().flat_map(u16::to_le_bytes).collect();
    for k in 0..n {
        let t = 1e-3 * k as f64 / (n - 1) as f64;
        b.extend_from_slice(&t.to_le_bytes());
        b.extend_from_slice(&(t as f32).to_le_bytes());
    }
    b
}

/// A raw without `nocompression` (LTspice's default, plotwinsize 300) is compressed, so
/// its rows are reported as "lt raw rows (compressed)", never as LT points/steps, in the line
/// and in the JSON; `nocompression` raws (plotwinsize=0, every fastspice raw) keep "pts lt/en".
#[test]
fn compressed_lt_raw_rows_are_not_points() {
    let lt_c = tiny_raw("real forward", 5);
    let lt_u = tiny_raw("real forward nocompression", 5);
    let en = tiny_raw("real forward nocompression", 5);
    assert!(waves_from_raw(&lt_c).unwrap()[0].compressed);
    assert!(!waves_from_raw(&lt_u).unwrap()[0].compressed);

    let r = compare_raw(&lt_c, &en, &Tol::default()).unwrap();
    let (line, json) = (r.line(), r.json());
    assert!(r.points_lt_compressed && !r.points_en_compressed, "{line}");
    assert!(
        line.contains(" lt raw rows (compressed) 5 en pts 5 sig 1"),
        "{line}"
    );
    assert!(!line.contains("pts lt/en"), "{line}");
    assert!(json.contains("\"lt_raw_rows_compressed\": 5"), "{json}");
    assert!(json.contains("\"points_en\": 5"), "{json}");
    assert!(!json.contains("\"points_lt\""), "{json}");

    let r = compare_raw(&lt_u, &en, &Tol::default()).unwrap();
    let (line, json) = (r.line(), r.json());
    assert!(line.contains(" pts lt/en 5/5 sig 1"), "{line}");
    assert!(!line.contains("compressed"), "{line}");
    assert!(
        json.contains("\"points_lt\": 5, \"points_en\": 5"),
        "{json}"
    );
}

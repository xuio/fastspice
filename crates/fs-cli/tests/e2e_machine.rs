//! `.machine` state machines end to end: `fastspice -b` on
//! the probes `tests/decks/front/fe2/machine/*.net` against LTspice 17.2.4
//! (`tests/fixtures/ltspice/front/fe2/machine/`). Skips when the decks are not present.
//!
//! Comparison (stated tolerances, reasons in [`Tol`]): for every compared column, the plateau
//! values LTspice holds (rows equal to both neighbours) must be reproduced, and every change
//! between plateaus must cross the mid level at the same instant within `dt`. Analog
//! (non-plateau) columns compare pointwise within `analog` of their span.

use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::Command;

use fs_out::plot::{AnalysisKind, Column, Plot};
use fs_out::raw::{RawFile, read_raw};

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

const DECKS: &str = "tests/decks/front/fe2/machine";
const FIX: &str = "tests/fixtures/ltspice/front/fe2/machine";

struct Run {
    code: i32,
    stderr: String,
    log: String,
    raw: Option<RawFile>,
}

fn run_in(sub: &str, name: &str) -> Option<Run> {
    run_in_args(sub, name, &[])
}

fn run_in_args(sub: &str, name: &str, args: &[&str]) -> Option<Run> {
    let src = root().join(DECKS).join(sub);
    let deck_src = src.join(format!("{name}.net"));
    if !fs_spec::test_input(&deck_src) {
        return None;
    }
    // tests run in parallel and may run the same deck: one directory per call
    static SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "fs-e2e-machine-{name}-{}-{seq}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    std::fs::copy(&deck_src, &deck).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .args(args)
        .output_timeout()
        .expect("spawn fastspice");
    let log = std::fs::read(deck.with_extension("log"))
        .map(|b| fs_out::log::decode_log(&b))
        .unwrap_or_default();
    let raw = std::fs::read(deck.with_extension("raw"))
        .ok()
        .map(|b| read_raw(&b).expect("our raw readable"));
    std::fs::remove_dir_all(&dir).ok();
    Some(Run {
        code: out.status.code().unwrap_or(-1),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        log,
        raw,
    })
}

fn run(name: &str) -> Option<Run> {
    run_in("", name)
}

fn lt_raw(name: &str) -> RawFile {
    let p = root().join(FIX).join(format!("{name}.raw"));
    read_raw(&std::fs::read(&p).unwrap_or_else(|_| panic!("{}", p.display()))).expect("LTspice raw")
}

fn lt_log(name: &str) -> String {
    let p = root().join(FIX).join(format!("{name}.log"));
    fs_out::log::decode_log(&std::fs::read(p).unwrap())
}

fn real<'a>(p: &'a Plot, col: &str) -> &'a [f64] {
    match p.column(&col.to_lowercase()) {
        Some(Column::Real(v)) => v,
        _ => panic!("no real column {col}; have {:?}", p.names),
    }
}

fn interp(xs: &[f64], ys: &[f64], t: f64) -> f64 {
    let k = xs.partition_point(|&x| x < t).clamp(1, xs.len() - 1);
    let (x0, x1) = (xs[k - 1], xs[k]);
    if x1 > x0 {
        ys[k - 1] + (ys[k] - ys[k - 1]) * (t - x0) / (x1 - x0)
    } else {
        ys[k]
    }
}

/// First crossing of `lvl` in `[t0, t1]` (linear between points).
fn crossing(xs: &[f64], ys: &[f64], lvl: f64, t0: f64, t1: f64) -> Option<f64> {
    for k in 1..xs.len() {
        if xs[k] < t0 || xs[k - 1] > t1 {
            continue;
        }
        let (a, b) = (ys[k - 1] - lvl, ys[k] - lvl);
        if a == 0.0 {
            return Some(xs[k - 1]);
        }
        if a * b < 0.0 {
            return Some(xs[k - 1] + (xs[k] - xs[k - 1]) * a / (a - b));
        }
    }
    None
}

/// Tolerances of one deck.
#[derive(Clone, Copy)]
struct Tol {
    /// Plateau changes: |instant(ours) - instant(LTspice)| <= dt. Default 2 x our step floor
    /// (1e-5 maxstep): LTspice locates a transition to about 1e-12 + 1e-9 t, our
    /// rejection cut stops at the core's floor; with tripdt: 2 tripdt (both engines accept a
    /// crossing step up to tripdt).
    dt: f64,
    /// Analog columns (outputs evaluated one point late): max |diff| / span. The lag is one step
    /// in both engines and the step grids differ.
    analog: f64,
    /// Plateau values: max |diff| / span.
    val: f64,
}

/// Defaults for a run with maxstep `ms`: `dt` = 2 max(our floor 1e-5 maxstep, LTspice's
/// resolution 1e-12 + 1e-9 t at the end of the run).
fn tol_for(ms: f64, tstop: f64) -> Tol {
    Tol {
        dt: 2.0 * fs_spec::fmax(1e-5 * ms, 1e-12 + 1e-9 * tstop),
        analog: 2e-3,
        val: 1e-6,
    }
}

/// Compare the columns `cols` of `name` (transient, one plot).
fn compare(name: &str, cols: &[&str], tol: Tol, bad: &mut Vec<String>) {
    let Some(r) = run(name) else { return };
    if r.code != 0 {
        bad.push(format!("{name}: exit {} {}", r.code, r.stderr));
        return;
    }
    let raw = r.raw.expect("raw");
    let ours = &raw.plots[0];
    let lt = lt_raw(name);
    let lt = &lt.plots[0];
    assert_eq!(ours.kind, AnalysisKind::Tran, "{name}");
    let (lx, mx) = (lt.x(), ours.x());
    let tstop = *lx.last().unwrap();
    // the first steps differ (LTspice's first step is 1e-5 maxstep, ours min(tstop/100,
    // maxstep)/100 F2, not adopted): outputs switched on at t = 0+ cross later
    let t_first = 2e-4 * tstop;
    for &c in cols {
        let (ly, my) = (real(lt, c), real(ours, c));
        let span = ly.iter().cloned().fold(f64::NEG_INFINITY, fs_spec::fmax)
            - ly.iter().cloned().fold(f64::INFINITY, fs_spec::fmin);
        // plateaus of LTspice: (first row, last row, value)
        let mut plats: Vec<(usize, usize, f64)> = Vec::new();
        for k in 1..ly.len() - 1 {
            if ly[k] == ly[k - 1] && ly[k] == ly[k + 1] {
                match plats.last_mut() {
                    Some(p) if p.2 == ly[k] && p.1 + 1 >= k - 1 => p.1 = k,
                    _ => plats.push((k, k, ly[k])),
                }
            }
        }
        // a column without plateaus over most of the run is analog
        let covered: usize = plats.iter().map(|p| p.1 + 1 - p.0).sum();
        if span > 0.0 && 2 * covered < ly.len() {
            // LTspice's jumps (a state change seen by the expression): the rows around them
            // depend on where each engine placed the change
            let jumps: Vec<usize> = (1..ly.len())
                .filter(|&k| (ly[k] - ly[k - 1]).abs() > 0.05 * span)
                .collect();
            for (k, &t) in lx.iter().enumerate() {
                let near = jumps
                    .iter()
                    .any(|&j| k.abs_diff(j) <= 3 || (t - lx[j]).abs() <= 2.0 * tol.dt);
                if t < t_first || near {
                    continue;
                }
                let d = (interp(mx, my, t) - ly[k]).abs();
                if d > tol.analog * span + 1e-12 {
                    bad.push(format!(
                        "{name} {c} at {t:e}: {} vs LTspice {} (analog)",
                        interp(mx, my, t),
                        ly[k]
                    ));
                    break;
                }
            }
            continue;
        }
        let mut edges = Vec::new();
        for w in plats.windows(2) {
            let (a, b) = (w[0], w[1]);
            if a.2 == b.2 {
                continue;
            }
            let lvl = 0.5 * (a.2 + b.2);
            let (t0, t1) = (lx[a.1], lx[b.0]);
            let Some(tl) = crossing(lx, ly, lvl, t0, t1) else {
                continue;
            };
            let d = if tl < t_first { t_first } else { tol.dt };
            match crossing(mx, my, lvl, t0 - 2.0 * d, t1 + 2.0 * d) {
                Some(tm) if (tm - tl).abs() <= d => edges.push(tl),
                Some(tm) => {
                    bad.push(format!(
                        "{name} {c}: change to {} at {tm:e}, LTspice {tl:e} (tol {d:e})",
                        b.2
                    ));
                    edges.push(tl);
                }
                None => bad.push(format!("{name} {c}: no change to {} near {tl:e}", b.2)),
            }
        }
        // plateau values (rows away from the changes)
        for &(f, l, v) in &plats {
            for &t in &lx[f..=l] {
                if t < t_first || edges.iter().any(|&e| (t - e).abs() <= 2.0 * tol.dt) {
                    continue;
                }
                let o = interp(mx, my, t);
                if (o - v).abs() > tol.val * span.abs() + 1e-12 {
                    bad.push(format!("{name} {c} at {t:e}: {o} vs LTspice {v}"));
                    break;
                }
            }
        }
    }
}

#[test]
fn transients_match_ltspice() {
    let mut bad = Vec::new();
    // tran 2m: maxstep 1.953125 us, our floor 1.95e-11 s
    let t2m = tol_for(2e-3 / 1024.0, 2e-3);
    // spec 2 (output drive), 3 (evaluation), 4 (step control at the default resolution)
    let decks: &[(&str, &[&str], Tol)] = &[
        ("m01_basic", &["V(o1)"], t2m),
        ("m02_loads", &["V(o1)", "V(o2)", "V(o3)", "V(o4)"], t2m),
        ("m03_sum", &["V(o1)", "V(o2)", "V(o3)"], t2m),
        (
            "m04_init",
            &["V(o1)", "V(o2)", "V(o3)", "V(o4)", "V(o5)", "V(o6)"],
            t2m,
        ),
        ("m06_prio", &["V(o1)", "V(o2)", "V(o3)", "V(o4)"], t2m),
        ("m07_chain", &["V(o1)"], t2m),
        ("m08_analog", &["V(o1)", "V(o2)", "V(o3)", "V(o4)"], t2m),
        ("m09_pair", &["V(a)", "V(c)"], t2m),
        ("m10_hiz", &["V(o1)", "V(o2)", "V(o3)"], t2m),
        ("m11_star_self", &["V(o1)"], t2m),
        ("m12_star_order", &["V(o1)", "V(o2)"], t2m),
        ("m13d_pos100f", &["V(o1)"], t2m),
        ("m15_samevalue", &["V(o1)"], t2m),
        ("m16_currents", &["V(o1)", "V(o2)"], t2m),
        // port currents: a machine output is not part of `Ix`, only the
        // inner resistor is (+1 mA / +0.5 mA, not 0 / -0.5 mA)
        (
            "m17_subckt",
            &["V(o1)", "V(o2)", "Ix(1:O)", "Ix(1:G)", "Ix(2:O)", "Ix(2:G)"],
            t2m,
        ),
        // keyword abbreviations `.mach`/`.endmach` (subcircuit), `.machx 10n`/`.endmachin`
        ("m36_abbrev", &["V(o1)", "V(o2)", "Ix(1:O)", "Ix(1:G)"], t2m),
        ("m18_uic", &["V(o1)", "V(o2)"], t2m),
        ("m20s1", &["V(o1)"], t2m),
        ("m20s2", &["V(o1)"], tol_for(10e-6, 2e-3)),
        (
            "m24_opstart",
            &["V(o1)", "V(o2)"],
            tol_for(1e-6 / 1024.0, 1e-6),
        ),
        ("m27_nostates", &["V(o1)"], t2m),
        ("m29_selfrule", &["V(o1)"], t2m),
        ("m30_time", &["V(o1)", "V(o2)"], t2m),
        ("m31_truth", &["V(o1)", "V(o2)", "V(o3)"], t2m),
        ("m35_tilde", &["V(o1)", "V(o2)"], t2m),
        (
            "m21_scale",
            &["V(o1)", "V(o5)", "V(p5)", "V(p6)"],
            tol_for(1e-3 / 1024.0, 1e-3),
        ),
    ];
    for &(name, cols, t) in decks {
        compare(name, cols, t, &mut bad);
    }
    // the default resolution scales with t: tstop 2 us .. 20 s
    for (name, tstop) in [
        ("m20t1", 2e-6),
        ("m20t2", 2e-4),
        ("m20t3", 2e-2),
        ("m20t4", 0.2),
        ("m20t5", 2.0),
        ("m20t6", 20.0),
    ] {
        compare(name, &["V(o1)"], tol_for(tstop / 1024.0, tstop), &mut bad);
    }
    // tripdt (positional or tripdt=): a crossing step up to tripdt is accepted in both engines
    for (name, tripdt) in [
        ("m13a_pos1u", 1e-6),
        ("m13b_tripdt1u", 1e-6),
        ("m13c_pos10n", 1e-8),
        ("m32_forms", 0.5e-6),
        ("m34_rpar", 2e-9),
    ] {
        let t = Tol {
            dt: 2.0 * tripdt,
            // m34: a 1 ns RC load (1p, Rpar 1k) under trap at 2 us steps rings point to point
            // differently after the PWL corner (2.8e-6 V)
            val: 1e-5,
            ..t2m
        };
        let cols: &[&str] = match name {
            "m32_forms" => &[
                "V(o1)", "V(o2)", "V(o3)", "V(o4)", "V(o5)", "V(o6)", "V(o7)", "V(o8)",
            ],
            "m34_rpar" => &["V(o1)", "V(q)"],
            _ => &["V(o1)"],
        };
        compare(name, cols, t, &mut bad);
    }
    // an output discontinuity without a state change is not located (no zoom, m25): one step
    compare(
        "m25_outdisc",
        &["V(o1)"],
        Tol {
            dt: 2e-3 / 1024.0,
            ..t2m
        },
        &mut bad,
    );
    // a relaxation oscillator built from a machine: 16 transitions over 10 ms; the phase error
    // accumulates (measured 1.3 ns at the last one)
    compare(
        "m33_osc",
        &["V(c)"],
        Tol {
            dt: 2e-7 * 10e-3,
            analog: 1e-4,
            val: 1e-6,
        },
        &mut bad,
    );
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// `.op`: machine outputs are 0 in the OP (spec 3.1, probe m05).
#[test]
fn op_outputs_are_zero() {
    let Some(r) = run("m05_op") else { return };
    assert_eq!(r.code, 0, "{}", r.stderr);
    let raw = r.raw.expect("raw");
    let p = &raw.plots[0];
    assert_eq!(p.kind, AnalysisKind::Op);
    let lt = lt_raw("m05_op");
    for c in ["V(in)", "V(o1)", "V(o2)"] {
        assert_eq!(real(p, c)[0], real(&lt.plots[0], c)[0], "{c}");
    }
}

/// FSSPEC-2 S1 (`.options fs_s1lanes=1`, opt-in): the machine's rule (its
/// stamps do not depend on x within a step) leaves every row of the stepped probe m19 as without
/// S1 (`fs_s1lanes=0`): same points, values within 1e-12 (measured: identical), so no state
/// transition moves.
#[test]
fn s1_level1_matches_s1_off() {
    let (Some(a), Some(b)) = (
        run_in_args("", "m19_step", &["--option", "fs_s1lanes=0"]),
        run_in_args("", "m19_step", &["--option", "fs_s1lanes=1"]),
    ) else {
        return;
    };
    assert!(a.code == 0 && b.code == 0, "{} {}", a.stderr, b.stderr);
    let (ra, rb) = (a.raw.unwrap(), b.raw.unwrap());
    assert_eq!(ra.plots.len(), rb.plots.len());
    for (pa, pb) in ra.plots.iter().zip(&rb.plots) {
        assert_eq!(pa.names, pb.names);
        assert_eq!(pa.x().len(), pb.x().len(), "points");
        for (xa, xb) in pa.x().iter().zip(pb.x()) {
            assert!((xa - xb).abs() <= 1e-12 * xa.abs(), "time {xa:e} vs {xb:e}");
        }
        for n in &pa.names {
            if let (Some(Column::Real(ya)), Some(Column::Real(yb))) = (pa.column(n), pb.column(n)) {
                for (u, w) in ya.iter().zip(yb) {
                    assert!(
                        (u - w).abs() <= 1e-12 * (1.0 + u.abs()),
                        "{n}: {u:e} vs {w:e}"
                    );
                }
            }
        }
    }
}

/// `.step` of a parameter used in a rule and an output (probe m19): the `.meas` results.
#[test]
fn step_param_in_rules() {
    let Some(r) = run("m19_step") else { return };
    assert_eq!(r.code, 0, "{}", r.stderr);
    let vals = |log: &str| -> Vec<f64> {
        let mut v = Vec::new();
        let mut on = false;
        for l in log.lines() {
            if l.starts_with("Measurement: tup") {
                on = true;
                continue;
            }
            let w: Vec<&str> = l.split_whitespace().collect();
            if on && w.len() == 2 && w[0].parse::<u32>().is_ok() {
                v.push(w[1].parse().unwrap());
            }
        }
        v
    };
    let (o, l) = (vals(&r.log), vals(&lt_log("m19_step")));
    assert_eq!(o.len(), 2, "{}", r.log);
    for (a, b) in o.iter().zip(&l) {
        // the 0.1 V crossing of state*th: the step from 0 to th happens within the floor
        assert!((a - b).abs() < 1e-10, "{o:?} vs {l:?}");
    }
}

/// LTspice's fatal "Unknown machine state name" (m26) is an error; duplicate state names
/// (m28, not probed beyond one case) are declined.
#[test]
fn refusals() {
    for (name, key) in [
        ("m26_unknown_state", "lt:machine:rule:state"),
        ("m28_dup_state", "lt:machine:state:duplicate"),
        ("m37_endm", "lt:machine:close"),
    ] {
        let Some(r) = run(name) else { return };
        assert_ne!(r.code, 0, "{name}");
        assert!(r.stderr.contains(key), "{name}: {}", r.stderr);
    }
    assert!(lt_log("m26_unknown_state").contains("Unknown machine state name"));
    assert!(lt_log("m37_endm").contains("Bad closing machine syntax"));
}

/// A machine that toggles at every accepted point: LTspice keeps cutting its step to its
/// time resolution and never finishes; the chatter guard suspends the step bounds after a
/// window of 64 points with more than 32 transitions, so the run completes.
#[test]
fn chatter_completes() {
    let Some(r) = run_in("engine", "x_chatter") else {
        return;
    };
    assert_eq!(r.code, 0, "{}", r.stderr);
    let raw = r.raw.expect("raw");
    let p = &raw.plots[0];
    assert!(p.x().len() < 5000, "{} points", p.x().len());
    assert!((p.x().last().unwrap() - 2e-3).abs() < 1e-12);
}

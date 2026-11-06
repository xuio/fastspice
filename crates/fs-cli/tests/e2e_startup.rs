//! `.tran ... startup` end to end against LTspice 17.2.4 fixtures (`startup`):
//! which sources ramp, the ramp, the startup OP and its t = 0 row.

mod common;

use common::*;

/// Every LTspice row of `cols` (None: every column but time and `ix(...)`) against ours
/// (linear interpolation at LTspice's time); absolute error relative to the column's peak
/// magnitude (floor `floor`). LTspice rows strictly between t = 0 and our second point are
/// skipped: LTspice's first steps are ~1000x smaller than ours (F2 not
/// adopted), so it resolves the jump right after t = 0 (a held `.ic` released, a `uic` start)
/// that our interpolation between the t = 0 row and our first points cannot. Returns the
/// failures.
fn compare_rows(
    deck: &str,
    cols: Option<&[&str]>,
    rel_tol: f64,
    floor: f64,
) -> Option<Vec<String>> {
    let lt = fixture(deck)?;
    let run = run_deck(deck, &[])?;
    let ours = &run.plots[0];
    let jt = lt.0.iter().position(|n| n == "time").expect("time column");
    let t2 = ours.x()[2];
    let all: Vec<&str> =
        lt.0.iter()
            .map(String::as_str)
            .filter(|n| *n != "time" && !n.starts_with("ix("))
            .collect();
    let mut bad = Vec::new();
    for col in cols.unwrap_or(&all) {
        let j =
            lt.0.iter()
                .position(|n| n == col)
                .unwrap_or_else(|| panic!("{deck}: fixture has no {col}"));
        let ys = real(ours, col);
        let peak = lt.1.iter().fold(floor, |m, r| fs_spec::fmax(m, r[j].abs()));
        let worst =
            lt.1.iter()
                .filter(|r| !(r[jt].abs() > 0.0 && r[jt].abs() < t2))
                .map(|r| {
                    (
                        r[jt].abs(),
                        (interp(ours.x(), ys, r[jt].abs()) - r[j]).abs() / peak,
                    )
                })
                .fold((0.0, 0.0), |a, b| if b.1 > a.1 { b } else { a });
        if worst.1 > rel_tol {
            bad.push(format!(
                "{deck} {col}: {:.2e} at t = {:e}",
                worst.1, worst.0
            ));
        }
    }
    Some(bad)
}

/// A source and a capacitor inside a subcircuit: LTspice does not ramp the
/// subcircuit source, so its startup OP solves with it at 2 V and the capacitor starts
/// charged, V(o) = 1 V from t = 0. Before the fix the OP-by-inspection predicate treated the
/// subcircuit source as ramped (0 at t = 0), skipped the OP and started from the zero vector:
/// V(o) = 0.18 V at 1 us, 0.87 V at 10 us.
#[test]
fn startup_subckt_source_and_cap_match_ltspice() {
    let Some(bad) = compare_rows(
        "src_startup_subcap",
        Some(&["v(a)", "v(o)", "i(r1)", "i(r2)", "i(v1)"]),
        1e-3,
        1e-9,
    ) else {
        return;
    };
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// Nested subcircuit sources (V and I) next to a ramped top-level source: the t = 0 row
/// carries the subcircuit sources' currents (LTspice: i(r2) = 1 mA at t = 0; before the fix
/// ours wrote 0, the inspection OP).
#[test]
fn startup_subckt_sources_t0_row_matches_ltspice() {
    let Some(bad) = compare_rows(
        "src_startup_sub",
        Some(&["v(a)", "v(o)", "v(p)", "i(r1)", "i(r2)", "i(r3)"]),
        1e-3,
        1e-9,
    ) else {
        return;
    };
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// The probe series, every column (LTspice 17.2.4 fixtures):
/// - `kinds`: top-level DC-only V and I (also `DC 2 AC 1`, `{param}`) ramp linearly from 0
///   over 20 us; SIN, PWL, EXP and PULSE sources, B `V=`/`I=` and E/G `value=` constants do not
///   ramp; dependent sources follow their inputs. The OP is solved (non-zero sources), so the
///   ramped `I(I1)` reads 0 in the t = 0 row;
/// - `subkinds`: the same kinds inside a subcircuit: none ramps;
/// - `short` (tstop 5 us) and `long` (tstop 1 ms, tstart 10 us): the ramp time is 20 us
///   whatever tstop, measured from t = 0; both OPs are found by inspection, `I(I1)` reads its
///   DC value 2 mA in the t = 0 row;
/// - `ic` (`.ic V(b)=1`, C `ic=0.5`): the startup OP holds them with the ramped sources at 0;
///   `uic`: no OP, the ICs are the initial state, the ramp the same;
/// - `iic` (`.ic` makes the OP a solve) and `iuic` (no OP): a ramped `I(I1)` reads 0 at t = 0.
#[test]
fn startup_probe_series_matches_ltspice() {
    let decks = [
        "src_startup",
        "src_startup_kinds",
        "src_startup_subkinds",
        "src_startup_short",
        "src_startup_long",
        "src_startup_ic",
        "src_startup_uic",
        "src_startup_iic",
        "src_startup_iuic",
    ];
    let mut bad = Vec::new();
    let mut n = 0;
    for d in decks {
        if let Some(b) = compare_rows(d, None, 1e-3, 1e-9) {
            n += 1;
            bad.extend(b);
        }
    }
    if n == 0 {
        eprintln!("skip: decks not present");
        return;
    }
    assert_eq!(n, decks.len(), "fixtures missing");
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

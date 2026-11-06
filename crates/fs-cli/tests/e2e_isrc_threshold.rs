//! The default input threshold of an A-device with the
//! current-source stage `Isrc`/`Isink` depends on the stage's currents and resistances, against
//! LTspice 17.2.4 fixtures `tests/fixtures/ltspice/devprobe/r3i_*`, `r3j_*`, `r3k_op`
//! (decks `tests/decks/devprobe/r3*.net`).

mod common;

use common::*;

/// Columns not compared: r3k_op A14 writes `Vlow=1e-30`; LTspice 17.2.4 then puts q14 at
/// 2000 V, a degenerate LTspice-side result accepted by main (residual) that we do
/// not mimic (we switch at `(Vhigh + Vlow)/2` as for any written Vlow).
fn excluded(deck: &str, col: &str) -> bool {
    deck == "r3k_op" && col.contains("14")
}

/// Operating points: every LTspice column (node voltages, resistor and pin currents) equal to
/// ours within `1e-9` relative (floor 1e-9).
#[test]
fn isrc_stage_threshold_op_matches_ltspice() {
    let mut bad = Vec::new();
    for deck in ["r3i_ophi", "r3i_oplo", "r3j_ophi", "r3j_oplo", "r3k_op"] {
        let Some(lt) = fixture(deck) else {
            return;
        };
        assert_eq!(lt.1.len(), 1, "{deck}: one .op row");
        let run = run_deck(deck, &[]).unwrap();
        let p = &run.plots[0];
        let mut n = 0;
        for (j, col) in lt.0.iter().enumerate() {
            if excluded(deck, col) {
                continue;
            }
            let e = rel(real(p, col)[0], lt.1[0][j], 1e-9);
            n += 1;
            if e.is_nan() || e > 1e-9 {
                bad.push(format!(
                    "{deck} {col}: ours {} LT {}",
                    real(p, col)[0],
                    lt.1[0][j]
                ));
            }
        }
        assert!(n >= 20, "{deck}: only {n} columns compared");
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

/// Transients: node voltages and resistor currents at LTspice's time points within 5e-3 of the
/// LTspice column's span, taking the range our trajectory covers within ±1 ns of each point
/// (LTspice ramps current columns across an output flip and its raw is compressed, so edge
/// placement is not what these decks check; the worst is A10 of r3j_tran, a Cout edge, 2.0e-3).
/// Before r3i_tran was off by up to 3.3 V.
#[test]
fn isrc_stage_threshold_tran_matches_ltspice() {
    const DT: f64 = 1e-9;
    let mut rep = Vec::new();
    let mut worst = 0.0;
    for deck in ["r3i_tran", "r3j_tran"] {
        let Some(lt) = fixture(deck) else {
            return;
        };
        assert!(lt.1.len() >= MIN_ROWS, "{deck}: short fixture");
        let run = run_deck(deck, &[]).unwrap();
        let p = &run.plots[0];
        let ox = p.x();
        for (j, col) in lt.0.iter().enumerate() {
            let floor = if col.starts_with("v(") {
                1e-3
            } else if col.starts_with("i(r") {
                1e-6
            } else {
                continue;
            };
            let a = real(p, col);
            let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
            for r in &lt.1 {
                lo = fs_spec::fmin(lo, r[j]);
                hi = fs_spec::fmax(hi, r[j]);
            }
            let mut e: f64 = 0.0;
            for r in &lt.1 {
                let t = r[0];
                let (mut ylo, mut yhi) = (interp(ox, a, t - DT), interp(ox, a, t + DT));
                if ylo > yhi {
                    std::mem::swap(&mut ylo, &mut yhi);
                }
                for (x, &v) in ox.iter().zip(a) {
                    if (t - DT..=t + DT).contains(x) {
                        ylo = fs_spec::fmin(ylo, v);
                        yhi = fs_spec::fmax(yhi, v);
                    }
                }
                let d = fs_spec::fmax(fs_spec::fmax(ylo - r[j], r[j] - yhi), 0.0);
                e = fs_spec::fmax(e, d / (hi - lo + floor));
            }
            rep.push(format!("{deck} {col}: {e:.2e}"));
            worst = fs_spec::fmax(worst, e);
        }
    }
    eprintln!("{rep:#?}");
    assert!(worst <= 5e-3, "{rep:#?}");
}

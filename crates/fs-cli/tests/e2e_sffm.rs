//! SFFM V/I sources through `fastspice -b` against LTspice 17.2.4 (probes
//! `tests/decks/devprobe/rs1_sffm_*` / `rs1_isffm`, fixtures `tests/fixtures/ltspice/devprobe/`)
//! the waveform is `Voff + Vamp sin(2 pi Fcar t + MDI sin(2 pi Fsig t))`
//! (LTspice's saved rows match it to 1.4e-14), and the SFFM step cap gives LTspice's number of
//! points within 3 % (fs-spec `SFFM_CAP_*`; measured 0.990 to 1.013 on the 11 decks).

mod common;

use common::*;
use fs_spec::wave::Waveform;

/// (deck, column, SFFM coefficients, sign of the column vs the waveform, LTspice's point count
/// from the plotwinsize=0 raw of the probe job).
const DECKS: &[(&str, &str, &[f64], f64, usize)] = &[
    ("rs1_sffm_car", "v(a)", &[0.0, 1.0, 1e5], 1.0, 1176),
    ("rs1_sffm_fm", "v(a)", &[0.5, 1.0, 1e5, 2.0, 1e4], 1.0, 1173),
    (
        "rs1_sffm_amp0",
        "v(a)",
        &[0.0, 0.0, 1e5, 2.0, 1e4],
        1.0,
        1173,
    ),
    (
        "rs1_sffm_fc0",
        "v(a)",
        &[0.0, 1.0, 0.0, 2.0, 1e4],
        1.0,
        1042,
    ),
    (
        "rs1_sffm_hmdi",
        "v(a)",
        &[0.0, 1.0, 1e4, 20.0, 1e3],
        1.0,
        1163,
    ),
    ("rs1_sffm_x7", "v(a)", &[0.0, 1.0, 1e5, 2.0, 1e4], 1.0, 1173),
    (
        "rs1_sffm_neg",
        "v(a)",
        &[0.0, 1.0, -1e5, 2.0, -1e4],
        1.0,
        1173,
    ),
    ("rs1_isffm", "i(i1)", &[0.0, 1e-3, 1e5, 2.0, 1e4], 1.0, 1173),
    ("rs1_sffm_slow", "v(a)", &[0.0, 1.0, 1e3], 1.0, 3818),
    (
        "rs1_sffm_slowfm",
        "v(a)",
        &[0.0, 1.0, 1e3, 3.0, 100.0],
        1.0,
        3847,
    ),
    ("rs1_sffm_slow2", "v(a)", &[0.0, 1.0, 1e3], 1.0, 1176),
];

#[test]
fn sffm_matches_ltspice() {
    let mut bad = Vec::new();
    for &(name, col, a, sign, lt_points) in DECKS {
        let w = Waveform::sffm(a).unwrap();
        // LTspice's rows follow the formula (the fixture keeps up to 600 of them)
        let (names, rows) = fixture(name).expect("LTspice fixture");
        let k = names
            .iter()
            .position(|n| n.eq_ignore_ascii_case(col))
            .unwrap_or_else(|| panic!("{name}: no {col} in {names:?}"));
        for r in &rows {
            let e = (sign * r[k] - w.value(r[0])).abs();
            if e > 1e-13 * (1.0 + a[0].abs() + a[1].abs()) {
                bad.push(format!("{name}: LTspice {col} {e:e} off at t={:e}", r[0]));
                break;
            }
        }
        let Some(run) = run_deck(name, &[]) else {
            eprintln!("skip: decks not present");
            return;
        };
        let p = &run.plots[0];
        let ts = p.x();
        let ys = real(p, col);
        for (&t, &y) in ts.iter().zip(ys) {
            let e = (sign * y - w.value(t)).abs();
            if e > 1e-13 * (1.0 + a[0].abs() + a[1].abs()) {
                bad.push(format!("{name}: ours {col} {e:e} off at t={t:e}"));
                break;
            }
        }
        let r = ts.len() as f64 / lt_points as f64;
        eprintln!("{name}: {} points, LTspice {lt_points} ({r:.3})", ts.len());
        if !(0.97..=1.03).contains(&r) {
            bad.push(format!(
                "{name}: {} points vs LTspice {lt_points}",
                ts.len()
            ));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

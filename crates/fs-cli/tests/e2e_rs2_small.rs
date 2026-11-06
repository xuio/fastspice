//! Small model/instance keys against LTspice 17.2.4 (probes
//! `tests/decks/devprobe/rs2_*`, fixtures `tests/fixtures/ltspice/devprobe/rs2_*.json`)
//! every DC sweep point of every column both outputs have matches
//! LTspice. Tolerances: node voltages 1e-5 relative (float32 in LTspice's raw, Newton tolerance);
//! currents 2e-4 relative with a floor of 1e-9 times the largest current of the LTspice row
//! (LTspice's ic(q) next to a 5000 A base current carries a few ulps of it, ~1e-11 A).
//! Resistor currents `i(r*)` are skipped: LTspice's value at a few 1e-10 A is the difference of
//! two node voltages at its convergence tolerance.
//!
//! - BJT: C2 is ISE and C4 is ISC (the one written last on the card wins); a value >= 1
//!   of any of them is a multiple of the nominal IS (also at `.temp 100`); CN has no effect.
//! - ideal diode instance `n=k`: k diodes in series (n=3, n=3 with m=2, n=2.5).
//! - MOS level 1/3: model-card L/W are the instance defaults, instance values override.

mod common;

use common::*;

/// Compare every column of `name` that fastspice also writes; returns the number of values.
fn check(name: &str, bad: &mut Vec<String>) -> usize {
    let (names, rows) = fixture(name).expect("LTspice fixture");
    let Some(run) = run_deck(name, &[]) else {
        eprintln!("skip: decks not present");
        return usize::MAX;
    };
    let p = &run.plots[0];
    let xs = p.x();
    assert_eq!(xs.len(), rows.len(), "{name}: sweep points");
    let volt = |c: &str| c.starts_with("v(");
    let mut n = 0;
    for (k, col) in names.iter().enumerate().skip(1) {
        if p.column(col).is_none() || col.starts_with("i(r") {
            continue;
        }
        let ys = real(p, col);
        for (i, r) in rows.iter().enumerate() {
            n += 1;
            let (floor, tol) = if volt(col) {
                (1e-6, 1e-5)
            } else {
                let big = (1..names.len())
                    .filter(|&j| !volt(&names[j]))
                    .fold(0.0, |m, j| fs_spec::fmax(m, r[j].abs()));
                (1e-15 + 1e-9 * big, 2e-4)
            };
            let e = rel(ys[i], r[k], floor);
            if e > tol || e.is_nan() {
                bad.push(format!(
                    "{name} {col} at {:e}: ours {:e} LTspice {:e} ({e:.1e})",
                    r[0], ys[i], r[k]
                ));
                break;
            }
        }
    }
    n
}

fn check_all(decks: &[&str], min_values: usize) {
    let mut bad = Vec::new();
    for &name in decks {
        let n = check(name, &mut bad);
        if n == usize::MAX {
            return;
        }
        assert!(n >= min_values, "{name}: only {n} values compared");
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

#[test]
fn bjt_c2_c4_ise_isc_cn_match_ltspice() {
    check_all(
        &[
            "rs2_bjt_c2",
            "rs2_bjt_c2b",
            "rs2_bjt_c2c",
            "rs2_bjt_c2t",
            "rs2_bjt_cn",
            "rs2_bjt_cn27",
        ],
        40,
    );
}

#[test]
fn ideal_diode_inst_n_matches_ltspice() {
    check_all(&["rs2_dideal_n"], 200);
}

#[test]
fn mos_card_l_w_match_ltspice() {
    check_all(&["rs2_mos_l"], 60);
}

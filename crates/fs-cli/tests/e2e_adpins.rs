//! A-device pin-current columns: which `I8`/`I7`/`I6` columns
//! LTspice 17.2.4 writes per A-device and their values in `.tran` and `.ac`, against the
//! fixtures `tests/fixtures/ltspice/devprobe/adp_*.json`.

mod common;

use common::*;
use fs_out::plot::Column;

/// An A-device terminal current column (`i8(a1)`, `i7(a1)`, `i6(a1)`).
fn is_pin(c: &str) -> bool {
    let c = c.to_ascii_lowercase();
    ["i6(a", "i7(a", "i8(a"].iter().any(|p| c.starts_with(p))
}

fn pins_of(names: &[String]) -> Vec<String> {
    (names.iter())
        .filter(|c| is_pin(c))
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// The transient decks: the same pin columns as LTspice, each within `tol` of its span (plus
/// `floor` A) at LTspice's time points; every column's error goes to `rep`, the failing ones
/// to `bad`.
fn tran_deck(deck: &str, tol: f64, floor: f64, rep: &mut Vec<String>, bad: &mut Vec<String>) {
    let Some(lt) = fixture(deck) else {
        return;
    };
    let run = run_deck(deck, &[]).unwrap();
    let p = &run.plots[0];
    assert_eq!(pins_of(&p.names), pins_of(&lt.0), "{deck}: pin columns");
    assert!(!run.log.contains("adev:pins"), "{deck}: {}", run.log);
    // LTspice ramps its current columns across a step output's flip while the voltages step
    // (adp_dflop t = 252 ns: v(q) = 0, i(r2) = 0.12 mA), resistor currents included: the
    // deck's worst resistor- or capacitor-current error is the share every current column
    // carries (adp_phasedet t = 102.4 ns: LTspice's i(c1) is 0.36 mA where its v(cp) is still
    // 0, the same 0.35 of span as I7(A1) accepted LT-side)
    let iref = (lt.0.iter())
        .filter(|n| n.starts_with("i(r") || n.starts_with("i(c"))
        .map(|n| tran_err(p, &lt, n, floor).0)
        .fold(0.0, fs_spec::fmax);
    rep.push(format!("{deck} resistor currents: {iref:.3e}"));
    for c in pins_of(&lt.0) {
        let (e, t) = tran_err(p, &lt, &c, floor);
        let j =
            lt.0.iter()
                .position(|n| n.eq_ignore_ascii_case(&c))
                .unwrap();
        let span = |v: &mut dyn Iterator<Item = f64>| {
            v.fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), x| {
                (fs_spec::fmin(a, x), fs_spec::fmax(b, x))
            })
        };
        let ls = span(&mut lt.1.iter().map(|r| r[j]));
        let os = span(&mut real(p, &c).iter().copied());
        let line = format!(
            "{deck} {c}: {e:.3e} of span at t = {t:.4e}; lt [{:.4e}, {:.4e}] ours [{:.4e}, {:.4e}]",
            ls.0, ls.1, os.0, os.1
        );
        if e > iref + tol && !KNOWN.iter().any(|&(d, a)| d == deck && c.ends_with(a)) {
            bad.push(line.clone());
        }
        rep.push(line);
    }
}

/// LTspice's own pin currents break KCL here: MODULATOR A3 of adp_asf drives only R3b (m3) and
/// R3a (m3b), yet LTspice's I7(A3) + I(R3b) reaches 7.5e-2 of span (t = 12 ns) and I6(A3) +
/// I(R3a) 3.2e-2 (t = 541 ns), while its v(m3)/v(m3b) and resistor currents match ours to 6.4e-5
/// and ours satisfy KCL: accepted LT-side (LT KCL break); I6 stays within
/// the tolerance.
const KNOWN: [(&str, &str); 1] = [("adp_asf", "i7(a3)")];

#[test]
fn tran_pin_currents_match_ltspice() {
    let (mut rep, mut bad) = (Vec::new(), Vec::new());
    for deck in [
        "adp_buf",
        "adp_dflop",
        "adp_srflop",
        "adp_counter",
        "adp_schmitt",
        "adp_gates",
        "adp_phasedet",
        "adp_asf",
        "g5_switch",
    ] {
        tran_deck(deck, 0.02, 1e-6, &mut rep, &mut bad);
    }
    eprintln!("{}", rep.join("\n"));
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

#[test]
fn ac_pin_currents_match_ltspice() {
    let mut bad = Vec::new();
    for deck in ["adp_buf_ac", "adp_meas_ac"] {
        let Some((names, rows)) = fixture_complex(deck) else {
            continue;
        };
        let run = run_deck(deck, &[]).unwrap();
        let p = &run.plots[0];
        assert_eq!(pins_of(&p.names), pins_of(&names), "{deck}: pin columns");
        for c in pins_of(&names) {
            let j = names
                .iter()
                .position(|n| n.eq_ignore_ascii_case(&c))
                .unwrap();
            let Some(Column::Complex(v)) = p.column(&c) else {
                panic!("{deck}: no complex {c}");
            };
            assert_eq!(v.len(), rows.len(), "{deck}: rows");
            for (k, r) in rows.iter().enumerate() {
                let (re, im) = r[j];
                let d = fs_libm::hypot(v[k].re - re, v[k].im - im);
                let m = fs_libm::hypot(re, im);
                eprintln!("{deck} {c} row {k}: |d| {d:.3e} of |lt| {m:.3e}");
                // 1e-3: the slewing / Cout stages at 1 MHz (adp_buf_ac A2 7.5e-4, real part
                // only: LTspice's 2ωC·Im(V) KCL break, pinned exactly by
                // ac_capacitor_current_real_part_is_conjugated_in_ltspice); the others agree to
                // rounding
                if d > 1e-3 * m + 1e-15 {
                    bad.push(format!("{deck} {c} row {k}: {:?} vs ({re}, {im})", v[k]));
                }
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// `.save I7(A1)` writes that column only, `.save I(A3)` the device's written columns (I8, I7,
/// I6), in LTspice's order (fixture adp_save).
#[test]
fn save_forms_match_ltspice_columns() {
    let Some(lt) = fixture("adp_save") else {
        return;
    };
    let run = run_deck("adp_save", &[]).unwrap();
    let ours: Vec<String> = (run.plots[0].names.iter())
        .map(|n| n.to_ascii_lowercase())
        .collect();
    let lt: Vec<String> = lt.0.iter().map(|n| n.to_ascii_lowercase()).collect();
    assert_eq!(ours, lt);
}

/// `.save I(*)` takes every A-device pin-current column LTspice writes by default (I8, I7, and I6
/// unless n6 is on com), after the two-terminal currents (fixture adp_istar;
/// x). `.save I(*)` saves only the currents (no `V()` column), so the whole
/// column set must equal LTspice's.
#[test]
fn save_istar_takes_the_adevice_pin_columns() {
    let Some(lt) = fixture("adp_istar") else {
        panic!("fixture devprobe/adp_istar missing");
    };
    let run = run_deck("adp_istar", &[]).unwrap();
    let ours: Vec<String> = (run.plots[0].names.iter())
        .map(|n| n.to_ascii_lowercase())
        .collect();
    let lt: Vec<String> = lt.0.iter().map(|n| n.to_ascii_lowercase()).collect();
    assert_eq!(ours, lt);
}

/// `.save I6(A1)` of an n6 on com: LTspice's behaviour is not measured; a NaN column named in
/// the notice of unreported saved currents, never a silent value.
#[test]
fn save_of_an_output_on_com_is_nan_with_notice() {
    let out = try_run_text(
        "adp_i6com",
        "* I6 of an output on com\nV1 in 0 1\nA1 in 0 0 0 0 0 q 0 BUF\nR1 q 0 1k\n\
         .save V(q) I6(A1) I7(A1)\n.op\n.end\n",
        &[],
    )
    .unwrap_or_else(|e| panic!("{e}"));
    let p = &out.plots[0];
    assert!(real(p, "i6(a1)")[0].is_nan());
    assert!(real(p, "i7(a1)")[0].is_finite());
    assert!(out.log.contains("I6(A1)"), "{}", out.log);
}

/// `.meas ac` on the AC forms of terminal currents (`mag`/`db`/`ph`/`re`/`im` of `Id`,
/// `Ic`, `Ib`, `Ig`, an A-device's `I7`/`I8`, a resistor's `I(..)`, a bare complex `Id`, `MAX`):
/// every result line LTspice 17.2.4 prints (fixture adp_meas_ac) appears verbatim in our log,
/// except `m_a8` (accepted LTspice-side): LTspice forms `I8(A1)` at ground by KCL
/// negation and writes its imaginary part as -0.0 where ours is +0.0, so its phase is
/// -155.544° where ours is +155.544° (the same complex value up to the sign of a zero): the
/// magnitude must match verbatim and the phase up to that sign.
/// `m_ratio` (a quotient of two magnitudes): LTspice prints no line and no error (accepted);
/// ours must equal the quotient of LTspice's own magnitudes in the same run (`m_max` - `m_ib`
/// of its log, the maximum of |Ic(Q1)| lying at 1 kHz in its raw, and |Ic/Ib| of its raw).
#[test]
fn meas_ac_on_terminal_currents_matches_ltspice() {
    let Some(lt) = fixture_log("adp_meas_ac") else {
        return;
    };
    let run = run_deck("adp_meas_ac", &[]).unwrap();
    let lt: Vec<&String> = lt.iter().filter(|l| l.starts_with("m_")).collect();
    assert_eq!(lt.len(), 12, "{lt:?}");
    for l in &lt {
        if let Some(ltv) = l.strip_prefix("m_a8: db(i8(a1))=(") {
            let ours = (run.log.lines())
                .find_map(|o| o.strip_prefix("m_a8: db(i8(a1))=("))
                .unwrap_or_else(|| panic!("no m_a8 line\n{}", run.log));
            let (lt_db, lt_ph) = ltv.split_once(',').unwrap();
            let (o_db, o_ph) = ours.split_once(',').unwrap();
            assert_eq!(o_db, lt_db, "m_a8 magnitude");
            assert!(
                lt_ph.starts_with('-') && !o_ph.starts_with('-'),
                "{lt_ph} vs {o_ph}"
            );
            assert_eq!(
                o_ph,
                &lt_ph[1..],
                "m_a8 phase up to the sign of LTspice's -0.0"
            );
            continue;
        }
        assert!(run.log.lines().any(|o| o == l.as_str()), "{l}\n{}", run.log);
    }
    assert!(!run.log.contains("Error"), "{}", run.log);
    // m_ratio against LTspice's own magnitudes
    let db = |line: &str| -> f64 {
        let v = line.split_once("=(").unwrap().1;
        v.split_once("dB").unwrap().0.parse().unwrap()
    };
    let lt_db = |name: &str| db(lt.iter().find(|l| l.starts_with(name)).unwrap());
    let ours = db(run
        .log
        .lines()
        .find(|o| o.starts_with("m_ratio: "))
        .unwrap());
    let from_log = lt_db("m_max: ") - lt_db("m_ib: ");
    let (names, rows) = fixture_complex("adp_meas_ac").unwrap();
    let col = |c: &str| {
        names
            .iter()
            .position(|n| n.eq_ignore_ascii_case(c))
            .unwrap()
    };
    let (ic, ib) = (col("ic(q1)"), col("ib(q1)"));
    assert_eq!(rows[0][0].0, 1e3, "first LTspice point at 1 kHz");
    let mag = |z: (f64, f64)| fs_libm::hypot(z.0, z.1);
    assert!(
        (rows.iter()).all(|r| mag(r[ic]) <= mag(rows[0][ic])),
        "max |Ic| at 1 kHz"
    );
    let from_raw = 20.0 * fs_libm::log10(mag(rows[0][ic]) / mag(rows[0][ib]));
    assert!(
        (ours - from_log).abs() <= 1e-3,
        "ours {ours} dB, LTspice log {from_log} dB"
    );
    assert!(
        (ours - from_raw).abs() <= 1e-3,
        "ours {ours} dB, LTspice raw {from_raw} dB"
    );
}

/// (accept-candidate, LTspice-side): in `.ac` LTspice 17.2.4 writes an A-device output's
/// pin current with the real part of its capacitor current sign-flipped (`jωC·conj(V)` for
/// `jωC·V`), so its column breaks its own KCL by `2ωC·Im(V)` while every node voltage agrees with
/// ours; `C` = `Cout`, the slewing stage's internal `Cs` = 100 nF (whatever
/// Trise/Tfall/Rout), or both. Probe `devprobe/rl4_ac`: ours satisfy KCL to
/// rounding and LTspice's column minus ours is exactly that term (adp_buf_ac A2: 7.5e-4 at 1 MHz).
#[test]
fn ac_capacitor_current_real_part_is_conjugated_in_ltspice() {
    let Some((names, rows)) = fixture_complex("rl4_ac") else {
        return;
    };
    const CS: f64 = 1e-7;
    // per instance A1..A10 of the deck: the capacitance from its output qb<i> to com
    let cap = [1e-12, 1e-11, 1e-12, 1e-11, CS, CS, CS, CS, 0.0, CS + 1e-12];
    let run = run_deck("rl4_ac", &[]).unwrap();
    let p = &run.plots[0];
    let col = |c: &str| {
        names
            .iter()
            .position(|n| n.eq_ignore_ascii_case(c))
            .unwrap()
    };
    let ours = |c: &str| match p.column(c) {
        Some(Column::Complex(v)) => v.clone(),
        _ => panic!("no complex {c}"),
    };
    assert_eq!(rows.len(), 4);
    let mut worst: f64 = 0.0;
    for (i, &c) in cap.iter().enumerate() {
        let a = i + 1;
        let (i6, i8, ir) = (
            ours(&format!("i6(a{a})")),
            ours(&format!("i8(a{a})")),
            ours(&format!("i(r{a})")),
        );
        for (k, r) in rows.iter().enumerate() {
            let w = 2.0 * std::f64::consts::PI * r[0].0;
            // ours: KCL at qb<i> (1 mA AC in, through R<i> and into the pin), I8 = -I6
            let (kre, kim) = (1e-3 - ir[k].re, -ir[k].im);
            let m = fs_libm::hypot(kre, kim);
            assert!(
                fs_libm::hypot(i6[k].re - kre, i6[k].im - kim) <= 1e-12 * m,
                "A{a} row {k}"
            );
            assert!(fs_libm::hypot(i8[k].re + i6[k].re, i8[k].im + i6[k].im) <= 1e-12 * m);
            // LTspice: the same imaginary part, the real part off by 2ωC·Im(V)
            let (lt6, v) = (r[col(&format!("i6(a{a})"))], r[col(&format!("v(qb{a})"))]);
            let pred = 2.0 * w * c * v.1;
            assert!(
                (lt6.1 - i6[k].im).abs() <= 1e-9 * m,
                "A{a} row {k}: imaginary part"
            );
            let e = ((lt6.0 - i6[k].re) - pred).abs() / (pred.abs() + 1e-12 * m);
            worst = fs_spec::fmax(worst, e);
            assert!(
                e <= 1e-4,
                "A{a} row {k}: LT {lt6:?} ours {:?} 2wCIm(V) {pred}",
                i6[k]
            );
        }
    }
    eprintln!("worst relative miss of the 2ωC·Im(V) law: {worst:.2e}");
}

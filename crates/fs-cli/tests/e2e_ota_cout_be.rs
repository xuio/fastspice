//! Stiff OTA Cout: `tests/decks/devprobe/ota_cout_be.net`
//! against LTspice 17.2.4 (`tests/fixtures/ltspice/devprobe/ota_cout_be.json`). An OTA with
//! Rout*Cout = 1 ns at 10 us steps is swung onto its low clamp; with the trapezoid the Cout
//! history current never decays and the output keeps a 4.5e-8 V offset (LTspice: 3.17e-11 V,
//! the static value), which a second OTA (G = 1 S) turns into an Ic(Q2) of 1e-8 A instead of
//! 2e-12 A. Backward Euler on such a Cout settles to LTspice's value.

mod common;

use common::*;

#[test]
fn stiff_cout_settles_as_ltspice() {
    let (Some(run), Some(lt)) = (
        run_deck("ota_cout_be", &["--raw-double"]),
        fixture("ota_cout_be"),
    ) else {
        eprintln!("skip: decks not present");
        return;
    };
    let p = &run.plots[0];
    let Some(fs_out::plot::Column::Real(t)) = p.column("time") else {
        panic!("no time column");
    };
    let t: Vec<f64> = t.iter().map(|x| x.abs()).collect();
    let jt = lt.0.iter().position(|n| n == "time").unwrap();
    let mut acc = fs_testkit::Worst::new();
    // after the edge (100..105 us) has settled: every LTspice point from 150 us to the end
    for (col, floor) in [("v(o)", 1e-13), ("v(b)", 1e-13), ("ic(q2)", 1e-14)] {
        let j = lt.0.iter().position(|n| n == col).unwrap();
        let Some(fs_out::plot::Column::Real(v)) = p.column(col) else {
            panic!("no {col}");
        };
        for r in lt.1.iter().filter(|r| r[jt] >= 150e-6) {
            let ours = interp(&t, v, r[jt]);
            let e = (ours - r[j]).abs() / (1e-3 * r[j].abs() + floor);
            acc.add(e, (col, r[jt]));
        }
    }
    let (worst, at) = acc.result("ota_cout_be", 3);
    assert!(
        worst <= 1.0,
        "worst {worst:e} (of 1e-3 rel + floor) at {at:?}"
    );
    assert!(
        run.log.contains("lt:adev:OTA:cout-be"),
        "the backward-Euler Cout rule reports its info line"
    );
}

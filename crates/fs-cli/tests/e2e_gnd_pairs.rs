//! C19b scope: terminal currents of devices with two terminals on node 0 outside AC.
//! The AC fix (each grounded terminal its own stamp row) is plan-time/AC-column only; this
//! pins that OP and TRAN terminal currents of such devices match LTspice.

mod common;

use common::*;

/// jfet_gnd_tr: JFETs with G+S (J7/J8) and D+G (J9/J10) on node 0, with and without RD/RS, and
/// G/F with both outputs on node 0: every JFET terminal current and I(G1)/I(F1) at the first
/// (operating point) and the last (tstop) point against LTspice 17.2.4.
#[test]
fn jfet_gnd_pairs_op_tran_through_cli() {
    let (Some(run), Some(lt)) = (
        run_deck("jfet_gnd_tr", &["--raw-double"]),
        fixture("jfet_gnd_tr"),
    ) else {
        eprintln!("skip: decks not present");
        return;
    };
    let p = &run.plots[0];
    let last = p.npoints() - 1;
    let mut acc = fs_testkit::Worst::new();
    for (j, col) in lt.0.iter().enumerate() {
        let current = ["id(", "ig(", "is(", "i(g", "i(f"]
            .iter()
            .any(|pre| col.starts_with(pre));
        if !current {
            continue;
        }
        let Some(fs_out::plot::Column::Real(v)) = p.column(col) else {
            panic!("{col}: missing in our output");
        };
        // tstop: J7/J9 (RD/RS: internal nodes) carry LTspice's last-step Newton tolerance in
        // the gate-charge current at default reltol (/1.07e-2 / 1.41e-2 measured;
        // fs == LTspice to 1e-6 at maxstep 1n), J8/J10 and G1 1e-5
        let rdrs = col.ends_with("(j7)") || col.ends_with("(j9)");
        for (ours, theirs, at, tol) in [
            (v[0], lt.1[0][j], "op", 2e-6),
            (
                v[last],
                lt.1.last().unwrap()[j],
                "tstop",
                if rdrs { 2e-2 } else { 2e-5 },
            ),
        ] {
            let e = rel(ours, theirs, 1e-12);
            eprintln!("{col} {at}: ours {ours:e} LTspice {theirs:e} rel {e:.2e}");
            assert!(e <= tol, "{col} {at}: rel {e:e} > {tol:e}");
            acc.add(e, (col.clone(), at));
        }
    }
    // 13 columns at both points (a NaN fails the assert above)
    let _ = acc.result("jfet_gnd_tr", 26);
}

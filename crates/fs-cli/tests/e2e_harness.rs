//! Smoke test of the end-to-end harness (`common`): the diode charge probe d_tran through
//! `fastspice -b` against its LTspice fixture.

mod common;

use common::*;

#[test]
fn diode_tran_through_cli() {
    let (Some(run), Some(lt)) = (run_deck("d_tran", &[]), fixture("d_tran")) else {
        eprintln!("skip: decks not present");
        return;
    };
    let p = &run.plots[0];
    for col in ["i(v1)", "i(v2)"] {
        let (e, t) = tran_err(p, &lt, col, 1e-12);
        eprintln!("d_tran {col}: worst {e:e} of span at t={t:e}");
        assert!(e < 2e-3, "{col}: {e:e} at {t:e}");
    }
}

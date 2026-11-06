//! End to end: Q= capacitor probe decks (`tests/decks/devprobe/cq_*.net`) through
//! `fastspice -b` against their LTspice fixtures. Errors are relative to the LTspice column's
//! peak-to-peak span.

mod charge_common;
mod common;

use charge_common::*;
use common::*;

#[test]
fn cq_smooth_poly_and_tanh() {
    check("cq_smooth", &["i(v2)", "i(v4)", "v(a1)", "v(b1)"], 2e-3);
}

#[test]
fn cq_isrc_integration() {
    // charge conservation: V(t) after a net-zero current pulse
    check("cq_isrc", &["v(a)", "v(b)"], 2e-4);
}

#[test]
fn cq_table_kink_and_ends() {
    // C1 (sorted table, kink at 1 V, driven beyond both ends) against the cq_table fixture
    check_vs("cq_table1", "cq_table", &["i(v2)", "v(a1)"], 2e-3, 0.0);
    // C3's unsorted table is declined (LTspice does not sort table points in Q=)
    declined("cq_table", "lt:elem:C:q:table-unsorted");
}

#[test]
fn cq_ext_total_derivative() {
    // from 0.1 ns on: LTspice's first points (2e-14 s steps) are not on our grid
    check_vs("cq_ext", "cq_ext", &["i(v2)", "i(v5)"], 2e-3, 1e-10);
}

#[test]
fn cq_m_scales_charge() {
    check("cq_m", &["i(v2)", "i(v4)"], 2e-3);
}

#[test]
fn cq_parasitics_ignored() {
    check("cq_rser", &["i(v2)", "v(a1)"], 2e-3);
    check("cq_par2", &["i(v2)", "v(a1)"], 2e-3);
}

#[test]
fn cq_ic_ignored() {
    check("cq_ic", &["v(b)", "v(d)"], 2e-3);
    check("cq_icu", &["v(b)"], 2e-3);
    if let Some(run) = run_deck("cq_ic", &[]) {
        // ic=2 of the Q= capacitor is not held in the transient OP (LTspice V(b) = 0.5 at 0)
        let vb = real(&run.plots[0], "v(b)")[0];
        assert!((vb - 0.5).abs() < 1e-12, "v(b)(0) = {vb}");
    }
}

#[test]
fn cq_lte_like_linear_c() {
    check("cq_lteq", &["v(a)"], 2e-3);
    let (Some(q), Some(c)) = (run_deck("cq_lteq", &[]), run_deck("cq_ltec", &[])) else {
        return;
    };
    // LTspice: identical time grids for Q=1n*x and C=1n (probe cq_lteq/cq_ltec)
    let (nq, nc) = (q.plots[0].x().len(), c.plots[0].x().len());
    eprintln!("cq_lteq points {nq}, cq_ltec points {nc}");
    assert!(
        (nq as f64 - nc as f64).abs() <= 0.02 * nc as f64,
        "{nq} vs {nc}"
    );
}

#[test]
fn cq_op_open_circuit() {
    check_row0("cq_op", &["v(b)"], 1e-7);
}

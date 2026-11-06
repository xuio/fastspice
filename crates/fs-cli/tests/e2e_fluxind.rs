//! End to end: Flux= inductor probe decks (`tests/decks/devprobe/lf_*.net`) through
//! `fastspice -b` against their LTspice fixtures.

mod charge_common;
mod common;

use charge_common::*;

#[test]
fn lf_tanh_saturating_rl() {
    // worst at the pulse's falling-edge breakpoint (output row at the breakpoint itself)
    check("lf_tanh", &["i(v2)", "i(v4)", "v(a1)", "v(b1)"], 5e-3);
}

#[test]
fn lf_m_divides_flux() {
    check("lf_m", &["i(v2)", "v(a1)"], 7e-3);
}

/// Rows within 2 ns of the PULSE corners are skipped: right after the 110 ns corner
/// LTspice's LTE estimates differ from ours from the second step on (identical time points up to
/// there), so the two engines sample the current's kink differently (5.96e-3 of span at
/// 110.58 ns with the LTspice corner rules, 3.1e-3 before; away from the corners 2.2e-3).
#[test]
fn lf_par_rpar_cpar() {
    let corners = [0.1e-6, 0.11e-6, 5.11e-6, 5.12e-6, 10.1e-6, 10.11e-6];
    check_excl("lf_par", &["i(v2)", "v(a1)"], 5e-3, &corners, 2e-9);
}

#[test]
fn lf_ext_total_derivative() {
    check_vs("lf_ext", "lf_ext", &["v(a)", "v(b)"], 2e-3, 1e-10);
}

#[test]
fn lf_op_no_default_rser() {
    check_row0("lf_op", &["v(d)", "i(l1)", "i(l2)", "i(l3)"], 1e-7);
    check_row0_vs("lf_mr1", "lf_mr", &["v(b)", "i(l1)"], 1e-7);
    // tc1 on a Flux= inductor (L2 of lf_mr): declined
    declined("lf_mr", "lt:elem:L:flux:tc1");
}

#[test]
fn lf_ic_hold_in_tran_op() {
    check_row0("lf_ic2", &["v(b)", "v(c)", "v(d)", "v(f)"], 1e-7);
    check("lf_ic", &["v(b)"], 2e-3);
    // uic: ic= ignored (LTspice starts from 0 A)
    check_vs("lf_icu", "lf_icu", &["v(b)"], 5e-3, 1e-10);
}

/// K with a Flux= inductor: LTspice "Mutual inductance statements aren't supported between
/// arbitrary inductors" (fatal); we decline with `lt:elem:K:flux`.
#[test]
fn lf_k_declined() {
    declined("lf_k", "lt:elem:K:flux");
}

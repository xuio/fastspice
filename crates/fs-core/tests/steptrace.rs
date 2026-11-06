//! Step trace (`Sim::set_step_trace`, `FASTSPICE_STEPTRACE`; diagnostics only): one record per
//! accepted point with its Newton loads and LTE estimate ratio (columns),
//! and the run's results unchanged by recording it.

mod common;

use common::circuits::*;
use common::*;
use fs_core::{ExecTier, PlanOptions, Sim, plan_with};
use fs_ir::output::Waveforms;

#[test]
fn step_trace_columns_and_result_neutral() {
    let c = rc_pulse();
    let p = plan_with(&c, &PlanOptions::default(), REG).unwrap_or_else(|d| panic!("{d:?}"));
    let run = |trace: bool| {
        let mut sim = Sim::new(&p).unwrap();
        sim.set_step_trace(trace);
        let mut w = Waveforms::default();
        let st = sim
            .run_tran(ExecTier::T1, &mut w)
            .unwrap_or_else(|e| panic!("{e}"));
        (w, st)
    };
    let (w0, s0) = run(false);
    let (w1, s1) = run(true);
    assert!(s0.step_trace.is_empty());
    // result-neutral: bit-identical rows and the same step statistics
    assert_eq!(w0.scale, w1.scale);
    assert_eq!(w0.data, w1.data);
    assert_eq!(
        (
            s0.points,
            s0.iterations,
            s0.rejected_lte,
            s0.rejected_newton
        ),
        (
            s1.points,
            s1.iterations,
            s1.rejected_lte,
            s1.rejected_newton
        )
    );
    let tr = &s1.step_trace;
    println!("points {} records {}", s1.points, tr.len());
    assert!(!tr.is_empty() && tr.len() as u64 <= s1.points);
    let mut lte = 0;
    for r in tr {
        assert!(r.h > 0.0 && r.t > 0.0, "{} {}", r.t, r.h);
        // every accepted attempt loads the matrix at least once
        assert!(r.iters >= 1, "t {} iters {}", r.t, r.iters);
        if r.est_ratio.is_nan() {
            continue; // a Def Con point has no LTE estimate
        }
        // an LTE-accepted point: min(est, strict) / h above the 0.5 h acceptance band floor
        assert!(r.est_ratio > 0.5, "t {} est/h {}", r.t, r.est_ratio);
        lte += 1;
    }
    assert!(lte > 0, "no LTE-accepted record");
    // the loads of all accepted attempts are part of the run's iterations
    let loads: u64 = tr.iter().map(|r| u64::from(r.iters)).sum();
    assert!(loads <= s1.iterations, "{loads} > {}", s1.iterations);
}

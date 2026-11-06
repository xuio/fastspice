//! Newton diagnostics of one deck's transient (hidden `Sim::set_newton_diag`): loads per
//! attempt by outcome, convergence-test failures by reason, limiting groups, the unknowns that
//! fail the node test. Results are those of the normal run (the diagnostic only reads).
//!
//! ```text
//! cargo run --release -p fs-core --example newton_diag -- deck.net [--spec FSSPEC-1|FSSPEC-2]
//! ```

use std::path::Path;

use fs_core::{ExecTier, PlanOptions, Sim, plan};
use fs_ir::output::RowSink;

struct Null;

impl RowSink for Null {
    fn begin(&mut self, _a: &str, _c: &[String]) {}
    fn row(&mut self, _t: f64, _v: &[f64]) {}
    fn end(&mut self) {}
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let deck = args.first().expect("deck path");
    let mut opts = PlanOptions::default();
    let mut k = 1;
    while k < args.len() {
        if args[k] == "--spec" {
            opts.spec = fs_spec::SpecVersion::parse(&args[k + 1]).expect("--spec");
            k += 1;
        }
        k += 1;
    }
    let d = fs_front::load(Path::new(deck), &fs_front::FrontOptions::default()).expect("load");
    assert!(!d.has_errors(), "{}", d.render_diagnostics());
    let c = d
        .circuits
        .into_iter()
        .next()
        .map(std::sync::Arc::unwrap_or_clone)
        .expect("circuit");
    let p = plan(&c, &opts).unwrap_or_else(|e| panic!("{e:?}"));
    let mut sim = Sim::new(&p).expect("sim");
    sim.set_newton_diag(true);
    if std::env::var("ELTE_PROBE").is_ok() {
        sim.set_elte_probe(true);
    }
    if let Ok(b) = std::env::var("FS2_ABLATION") {
        sim.set_fs2_ablation(b.parse().expect("FS2_ABLATION bits"));
    }
    let r = sim.run_tran(ExecTier::T1, &mut Null);
    match &r {
        Ok(s) => println!(
            "spec {} points {} rejected {} (lte {} newton {}) loads {} solves {} loads/pt {:.3} solves/pt {:.3} iter1 tests {} passes {} consistency fails {} elte {} predictions {} cool periods {} cool skips {} lda_off {} elte_false {} elte_cool_skips {}",
            s.spec,
            s.points,
            s.rejected,
            s.rejected_lte,
            s.rejected_newton,
            s.loads,
            s.solves,
            s.loads as f64 / s.points as f64,
            s.solves as f64 / s.points as f64,
            s.iter1_tests,
            s.iter1_passes,
            s.consistency_failures,
            s.elte_aborts,
            s.predictions,
            s.cool_periods,
            s.cool_skips,
            s.lda_off,
            s.elte_false,
            s.elte_cool_skips
        ),
        Err(e) => println!("failed: {e}"),
    }
    if let Ok(s) = &r {
        println!("guards {:?}", s.guards);
    }
    if let Some(d) = sim.newton_diag() {
        print!("{}", d.report(p.unknown_names()));
    }
}

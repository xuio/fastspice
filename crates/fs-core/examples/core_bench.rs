//! Core-only benchmark: parse and plan a deck once, then run the transient
//! `--repeat` times in T1 into a non-allocating sink that fingerprints every row bitwise. Run it
//! under `/usr/bin/time -l` with FS_SLOTS=1 on the build host; with a large repeat count the setup is
//! negligible and `cycles / (repeat * points)` is the core's cycles per point (no output layer).
//! The fingerprint (FNV-1a over every row's scale and values, plus the run statistics) must not
//! change under a pure-overhead optimization.
//!
//! ```text
//! cargo run --release -p fs-core --example core_bench -- deck.net [--repeat N] [--tier t0|t1|check]
//!     [--lu t1|t2|auto] [--lu-timing] [--reuse-order]
//! ```
//!
//! `--lu` selects the fast engine's LU tier (default auto); `--lu-timing` times the LU calls
//! (reorder points, per step, per iteration; two clock reads per call) and prints the LU share
//! of the best run. `--reuse-order` is the diagnostic, non-spec reorder rule of the LU
//! proposal (results differ from FSSPEC-1).

use std::path::Path;
use std::time::Instant;

use fs_core::{ExecTier, LuTier, PlanOptions, Sim, plan};
use fs_ir::output::RowSink;

struct Fp {
    h: u64,
    rows: u64,
}

impl Fp {
    fn word(&mut self, w: u64) {
        self.h = (self.h ^ w).wrapping_mul(0x100_0000_01b3);
    }
}

impl RowSink for Fp {
    fn begin(&mut self, _a: &str, _c: &[String]) {}
    fn row(&mut self, t: f64, v: &[f64]) {
        self.rows += 1;
        self.word(t.to_bits());
        for x in v {
            self.word(x.to_bits());
        }
    }
    fn end(&mut self) {}
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let deck = args.first().expect("deck path");
    let mut repeat = 1usize;
    let mut tier = ExecTier::T1;
    let mut lu = LuTier::Auto;
    let mut lu_timing = false;
    let mut reuse = false;
    let mut k = 1;
    while k < args.len() {
        match args[k].as_str() {
            "--repeat" => {
                repeat = args[k + 1].parse().expect("--repeat N");
                k += 1;
            }
            "--tier" => {
                tier = match args[k + 1].as_str() {
                    "t0" => ExecTier::T0,
                    "check" => ExecTier::Check,
                    _ => ExecTier::T1,
                };
                k += 1;
            }
            "--lu" => {
                lu = match args[k + 1].as_str() {
                    "t1" => LuTier::T1,
                    "t2" => LuTier::T2,
                    "auto" => LuTier::Auto,
                    x => panic!("--lu {x}"),
                };
                k += 1;
            }
            "--lu-timing" => lu_timing = true,
            "--reuse-order" => reuse = true,
            a => panic!("unknown argument {a}"),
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
    let p = plan(&c, &PlanOptions::default()).unwrap_or_else(|e| panic!("{e:?}"));
    let st = p.stats();
    let mut best = f64::INFINITY;
    let mut best_lu = None;
    let mut last = None;
    let t_all = Instant::now();
    for _ in 0..repeat {
        let mut sim = Sim::new(&p).unwrap();
        sim.set_lu_tier(lu);
        sim.set_lu_timing(lu_timing);
        sim.set_lu_reuse_order(reuse);
        let mut fp = Fp {
            h: 0xcbf2_9ce4_8422_2325,
            rows: 0,
        };
        let t0 = Instant::now();
        let s = sim
            .run_tran(tier, &mut fp)
            .unwrap_or_else(|e| panic!("{e}"));
        let dt = t0.elapsed().as_secs_f64();
        if dt < best {
            best = dt;
            best_lu = Some(sim.lu_jit_report().clone());
        }
        let mut s2 = s.clone();
        s2.tier = "";
        let key = (fp.h, fp.rows, format!("{s2:?}"));
        if let Some(l) = &last {
            assert_eq!(l, &key, "runs differ");
        }
        last = Some(key);
    }
    let (h, rows, stats) = last.unwrap();
    let pts = stats
        .split("points: ")
        .nth(1)
        .and_then(|s| s.split(',').next())
        .and_then(|s| s.parse::<f64>().ok())
        .unwrap_or(f64::NAN);
    let its = stats
        .split("iterations: ")
        .nth(1)
        .and_then(|s| s.split(',').next())
        .and_then(|s| s.parse::<f64>().ok())
        .unwrap_or(f64::NAN);
    println!(
        "deck {deck}\nunknowns {} slots {} groups {} iter_rows {}",
        st.unknowns, st.slots, st.groups, st.iter_rows
    );
    println!("fingerprint {h:016x} rows {rows}");
    println!("points {pts} iterations {its} ({:.2} it/pt)", its / pts);
    println!(
        "best run {:.3} ms = {:.0} ns/point = {:.0} ns/iteration; all runs {:.3} s",
        best * 1e3,
        best * 1e9 / pts,
        best * 1e9 / its,
        t_all.elapsed().as_secs_f64()
    );
    println!("stats {stats}");
    if let Some(r) = best_lu {
        println!(
            "lu tier {} t2 iterations {}/{} attached {} compiles {} cache hits {} decisions {} \
             compile {:.1} ms errors {} {}",
            r.tier.name(),
            r.t2_iterations,
            r.iterations,
            r.attached,
            r.compiles,
            r.cache_hits,
            r.decisions,
            r.compile_ms,
            r.errors,
            r.first_error.as_deref().unwrap_or("")
        );
        if !r.code_bytes.is_empty() {
            println!("lu t2 code bytes {:?}", r.code_bytes);
        }
        if let Some(i) = r.program {
            println!(
                "lu program n {} p {} nnz {} entries {} pairs {} (L {}) n_block {} fwd {} bwd {}",
                i.n, i.p, i.nnz, i.entries, i.pairs, i.pairs_l, i.n_block, i.fwd, i.bwd
            );
        }
        if let Some((ti, ts, ms)) = r.model {
            println!(
                "lu model (auto, last decision): T1 {ti:.0} cycles/iteration, {ts:.0} cycles/step, compile {ms:.1} ms; steps {}",
                r.steps
            );
        }
        if lu_timing {
            let tot = (r.ns_reorder + r.ns_step + r.ns_iter) as f64;
            println!(
                "lu time (best run) reorder {:.3} ms step {:.3} ms iter {:.3} ms = {:.1} % of the run; \
                 {:.0} ns/iteration (iter part), {:.0} ns/step (step part, {} steps)",
                r.ns_reorder as f64 * 1e-6,
                r.ns_step as f64 * 1e-6,
                r.ns_iter as f64 * 1e-6,
                100.0 * tot * 1e-9 / best,
                r.ns_iter as f64 / r.iterations.max(1) as f64,
                r.ns_step as f64 / r.steps.max(1) as f64,
                r.steps
            );
        }
    }
}

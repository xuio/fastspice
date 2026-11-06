//! Differential fuzzing: T0 vs T1 (scalar and NEON) bitwise, against the dense
//! brute-force verifier of the ordering rules, with forced fallbacks and Newton-like sequences.
//!
//!   cargo run --release -p fs-lu --example lu_fuzz [cases] [first_seed]
#![allow(clippy::disallowed_methods)]

use fs_lu::mnagen::{self, MnaOpts};
use fs_lu::{LPhase, OrderRules, verify};

fn main() {
    let cases: u64 = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(2000);
    let first: u64 = std::env::args()
        .nth(2)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let (mut run, mut ssing, mut sing, mut passed, mut fallback, mut forced) =
        (0u64, 0u64, 0u64, 0u64, 0u64, 0u64);
    let (mut iters, mut pfail, mut skipped, mut computed, mut fill) =
        (0u64, 0u64, 0u64, 0u64, 0u64);
    let t = std::time::Instant::now();
    let mut digest: u64 = 0xcbf2_9ce4_8422_2325;
    for seed in first..first + cases {
        let mut rng = mnagen::Rng(seed);
        let m = match seed % 4 {
            0 => mnagen::random_sparse(
                2 + rng.below(30),
                0.05 + 0.3 * rng.f(),
                0.5 + 0.5 * rng.f(),
                seed,
            ),
            1 => {
                let mut o = MnaOpts::mixed(4 + rng.below(30));
                o.gmin = if rng.chance(0.5) { 1e-12 } else { 0.0 };
                mnagen::mna(&o, seed)
            }
            2 => {
                let m = mnagen::mna(&MnaOpts::mixed(4 + rng.below(30)), seed);
                mnagen::Mna {
                    nonlinear_row: vec![],
                    nonlinear_col: vec![],
                    ..m
                }
            }
            _ => {
                let mut o = MnaOpts::mixed(4 + rng.below(25));
                o.g_hi = 1e4;
                o.gmin_ctrl = 1 + rng.below(4);
                mnagen::mna(&o, seed)
            }
        };
        let force = if rng.chance(0.4) {
            Some(rng.below(m.n.max(1)) as u32)
        } else {
            None
        };
        let neon = rng.chance(0.5);
        let rules = OrderRules {
            diag_pref: rng.chance(0.5),
            singleton_exempt: rng.chance(0.5),
        };
        // the ordering rule: FSSPEC-1 (all L first) or FSSPEC-2's capped L phase, with caps
        // that end the phase early on small matrices
        let lphase = if rng.chance(0.5) {
            LPhase::All
        } else {
            LPhase::Capped([0, 1, 4, LPhase::FSSPEC2_CAP][rng.below(4)])
        };
        match verify::differential_rule(&m, force, neon, rules, lphase, 3, 6, &mut |_| {}) {
            Err(e) => {
                eprintln!(
                    "MISMATCH seed {seed} n {} force {force:?} neon {neon} {lphase:?}: {e}",
                    m.n
                );
                std::process::exit(1);
            }
            Ok(o) => {
                run += 1;
                // cross-platform digest of every T0 result (xtask identity, D33)
                digest = (digest ^ o.digest).wrapping_mul(0x100_0000_01b3);
                ssing += o.structurally_singular as u64;
                sing += o.singular as u64;
                forced += force.is_some() as u64;
                if let Some(i) = o.info {
                    if i.static_passed() {
                        passed += 1;
                    } else {
                        fallback += 1;
                    }
                    fill += (i.entries as u64).saturating_sub(m.entries.len() as u64);
                }
                iters += o.iters as u64;
                pfail += o.pivot_failures as u64;
                skipped += o.cols_skipped;
                computed += o.cols_computed;
            }
        }
    }
    println!(
        "lu_fuzz: {run} matrices (seeds {first}..{}), 0 mismatches, {:.1} s\n  structurally singular {ssing}, Markowitz singular {sing}, static passed {passed}, fallback {fallback} (forced {forced})\n  Newton-like iterations {iters}, pivot failures replayed {pfail}, N columns computed {computed} / skipped {skipped}, fill entries {fill}",
        first + cases,
        t.elapsed().as_secs_f64()
    );
    println!("digest {digest:016x}");
}

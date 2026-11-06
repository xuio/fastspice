//! Differential fuzzing of T2: fs-lu's `verify::differential` (T0 vs the fast tier
//! against the dense brute-force verifier, forced fallbacks, Newton-like step/iteration sequences
//! with column skipping and pivot failures) with Cranelift kernels attached after every reorder,
//! random compile options and random kernel subsets.
//!
//!   <remote runner> 'cargo run --release -p fs-jit --example jit_fuzz [cases] [first_seed]'
#![allow(clippy::disallowed_methods)]

use std::sync::Arc;

use fs_jit::{JitOptions, Kernel, LuJit, OptLevel, Regalloc};
use fs_lu::mnagen::{self, Mna, MnaOpts, Rng};
use fs_lu::{LPhase, Numeric, OrderRules, verify};

fn family(seed: u64, rng: &mut Rng) -> Mna {
    match seed % 5 {
        0 => mnagen::random_sparse(
            2 + rng.below(40),
            0.05 + 0.3 * rng.f(),
            0.5 + 0.5 * rng.f(),
            seed,
        ),
        1 => {
            let mut o = MnaOpts::mixed(4 + rng.below(40));
            o.gmin = if rng.chance(0.5) { 1e-12 } else { 0.0 };
            mnagen::mna(&o, seed)
        }
        2 => {
            let m = mnagen::mna(&MnaOpts::mixed(4 + rng.below(40)), seed);
            Mna {
                nonlinear_row: vec![],
                nonlinear_col: vec![],
                ..m
            }
        }
        3 => {
            let mut o = MnaOpts::mixed(4 + rng.below(30));
            o.g_hi = 1e4;
            o.gmin_ctrl = 1 + rng.below(4);
            mnagen::mna(&o, seed)
        }
        _ => mnagen::mna(&MnaOpts::mixed(40 + rng.below(80)), seed),
    }
}

fn main() {
    let cases: u64 = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(2000);
    let first: u64 = std::env::args()
        .nth(2)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let t = std::time::Instant::now();
    let mut digest: u64 = 0xcbf2_9ce4_8422_2325;
    let (mut run, mut attached, mut iters, mut pfail, mut compile_ns) =
        (0u64, 0u64, 0u64, 0u64, 0u64);
    for seed in first..first + cases {
        let mut rng = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ 0xf00d);
        let m = family(seed, &mut rng);
        let force = if rng.chance(0.4) {
            Some(rng.below(m.n.max(1)) as u32)
        } else {
            None
        };
        let rules = OrderRules {
            diag_pref: rng.chance(0.5),
            singleton_exempt: rng.chance(0.5),
        };
        let o = JitOptions {
            opt_level: [OptLevel::None, OptLevel::Speed, OptLevel::SpeedAndSize][rng.below(3)],
            regalloc: if rng.chance(0.2) {
                Regalloc::SinglePass
            } else {
                Regalloc::Backtracking
            },
            verifier: true,
            chunk_ops: [1, 13, 200, 4000, 16000][rng.below(5)],
            window: [0, 2, 48, 1000][rng.below(4)],
            disasm: false,
        };
        let subset: Vec<Kernel> = Kernel::ALL
            .iter()
            .copied()
            .filter(|_| rng.chance(0.8))
            .collect();
        let neon = rng.chance(0.5);
        let mut hook = |num: &mut Numeric| {
            let tc = std::time::Instant::now();
            let j = LuJit::compile_kernels(&num.export_program(), &o, &subset).expect("compile");
            compile_ns += tc.elapsed().as_nanos() as u64;
            assert!(num.attach_kernels(Arc::new(j)));
            attached += 1;
        };
        let lphase = if rng.chance(0.5) {
            LPhase::All
        } else {
            LPhase::Capped([0, 1, 4, LPhase::FSSPEC2_CAP][rng.below(4)])
        };
        match verify::differential_rule(&m, force, neon, rules, lphase, 3, 6, &mut hook) {
            Err(e) => {
                eprintln!(
                    "MISMATCH seed {seed} n {} opts {o:?} kernels {subset:?} {lphase:?}: {e}",
                    m.n
                );
                std::process::exit(1);
            }
            Ok(out) => {
                run += 1;
                // cross-platform digest of every T0 result (xtask identity, D33)
                digest = (digest ^ out.digest).wrapping_mul(0x100_0000_01b3);
                iters += out.iters as u64;
                pfail += out.pivot_failures as u64;
            }
        }
    }
    println!(
        "jit_fuzz: {run} matrices (seeds {first}..{}), 0 mismatches, {attached} programs compiled and attached ({:.1} s compile), {iters} Newton-like iterations, {pfail} pivot failures replayed, {:.1} s",
        first + cases,
        compile_ns as f64 / 1e9,
        t.elapsed().as_secs_f64()
    );
    println!("digest {digest:016x}");
}

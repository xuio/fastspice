//! Differential fuzzing of the two ordering engines on matrices beyond the dense verifier's size
//! the reference engine (full scans; Tier::Ref) against the fast engine
//! (cached column maxima, lazy heaps, scan fallback; Tier::Tape). Per case: random mixed MNA
//! matrix of 20-1500 nodes, with or without the ITER partition, random pivot thresholds
//! (including pivrel >= 1 and pivtol 0), occasional NaN/inf/zero/tiny values, a forced
//! Markowitz start at a random step; the pivot sequence, L phase, static steps, first static
//! failure, error, factor bits and solve bits must be identical.
//!
//!   cargo run --release -p fs-lu --example order_fuzz [cases] [first_seed]
#![allow(clippy::disallowed_methods)]

use fs_lu::mnagen::{self, MnaOpts, Rng};
use fs_lu::{Numeric, PivotParams, ReorderOptions, Symbolic, Tier, verify};

fn main() {
    let cases: u64 = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(500);
    let first: u64 = std::env::args()
        .nth(2)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let t = std::time::Instant::now();
    let (mut ok, mut singular, mut fallback, mut steps) = (0u64, 0u64, 0u64, 0u64);
    let mut recov = 0u64;
    for seed in first..first + cases {
        let mut rng = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ 0xf00d);
        let big = rng.chance(0.2);
        let nodes = 20 + rng.below(if big { 1500 } else { 400 });
        let mut o = MnaOpts::mixed(nodes);
        if rng.chance(0.3) {
            o.g_hi = 1e6;
        }
        if rng.chance(0.3) {
            o.gmin_ctrl = nodes / (2 + rng.below(10));
        }
        if rng.chance(0.3) {
            o.gmin = 0.0;
        }
        if rng.chance(0.3) {
            o.extra_edges = nodes / 8;
        }
        let m = mnagen::mna(&o, seed);
        let pat = if rng.chance(0.5) {
            m.pattern()
        } else {
            m.pattern_all_l()
        };
        let Ok(sym) = Symbolic::analyze(&pat) else {
            continue;
        };
        let mut v = m.values(&sym);
        if rng.chance(0.15) {
            let bad = [0.0, f64::NAN, f64::INFINITY, 1e-300, -0.0];
            for _ in 0..1 + rng.below(4) {
                let k = rng.below(v.len());
                v[k] = bad[rng.below(bad.len())];
            }
        }
        let prm = PivotParams {
            pivtol: [1e-13, 0.0, 1e-6][rng.below(3)],
            pivrel: [1e-3, 1e-3, 0.1, 0.5, 1.0, 2.0][rng.below(6)],
        };
        let mut ro = ReorderOptions {
            force_fail_at: if rng.chance(0.3) {
                Some(rng.below(m.n) as u32)
            } else {
                None
            },
            ..Default::default()
        };
        // singular recovery (both passes; the second counts non-zero entries) on matrices with
        // exact zeros (drawn last: the other cases are the earlier seeds' cases)
        if rng.chance(0.3) {
            ro.recovery = true;
            recov += 1;
            for _ in 0..1 + rng.below(1 + v.len() / 8) {
                let k = rng.below(v.len());
                v[k] = 0.0;
            }
        }
        let mut a = Numeric::new(&sym, Tier::Ref);
        let mut b = Numeric::new(&sym, Tier::Tape);
        let ra = a.reorder_with(&v, prm, ro);
        let rb = b.reorder_with(&v, prm, ro);
        let fail = |what: &str| -> ! {
            panic!("seed {seed} (n {}, {prm:?}, {ro:?}): {what}", m.n);
        };
        if ra != rb {
            fail(&format!("result {ra:?} vs {rb:?}"));
        }
        if a.last_static_failure() != b.last_static_failure() {
            fail("first static failure");
        }
        if ra.is_err() {
            singular += 1;
            continue;
        }
        if a.pivot_sequence() != b.pivot_sequence() || a.last_reorder() != b.last_reorder() {
            fail("pivot sequence");
        }
        if verify::ir_entries(&a) != verify::ir_entries(&b) {
            fail("factor bits");
        }
        let (mut xa, mut xb) = (m.rhs.clone(), m.rhs.clone());
        a.solve(&mut xa);
        b.solve(&mut xb);
        if xa
            .iter()
            .map(|x| x.to_bits())
            .ne(xb.iter().map(|x| x.to_bits()))
        {
            fail("solve bits");
        }
        ok += 1;
        steps += m.n as u64;
        fallback += !a.last_reorder().static_passed() as u64;
    }
    println!(
        "order_fuzz seeds {first}..{}: {ok} equal ({fallback} with Markowitz steps), {singular} \
         singular (equal errors), {recov} with singular recovery, {steps} pivot steps, {:.1} s, \
         0 mismatches",
        first + cases,
        t.elapsed().as_secs_f64()
    );
}

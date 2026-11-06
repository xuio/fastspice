//! Reorder-point cost (S6): the numeric ordering engine, the program and tape
//! build, and the factorization, on the captured benchmark matrices (private; needs
//! `$FASTSPICE_REF`, numbers only) and on generated mixed MNA matrices.
//!
//!   FS_SLOTS=1 <remote runner> 'cargo run --release -p fs-lu --example reorder_bench [reps] [max_nodes]'
//!
//! rusage cycles (`ri_cycles`), best of 5 batches of `reps`.
#![allow(unsafe_code, clippy::disallowed_methods)]

use std::path::PathBuf;

use fs_lu::mnagen::{self, MnaOpts};
use fs_lu::{Numeric, OrderRules, Pattern, PivotParams, ReorderOptions, Symbolic, Tier, matfile};

const PRM: PivotParams = PivotParams::DEFAULT;

#[cfg(target_os = "macos")]
fn cycles() -> u64 {
    unsafe extern "C" {
        fn proc_pid_rusage(pid: i32, flavor: i32, buffer: *mut u64) -> i32;
        fn getpid() -> i32;
    }
    let mut buf = [0u64; 64];
    // SAFETY: RUSAGE_INFO_V4 (flavor 4) writes a rusage_info_v4 (< 512 bytes) into the buffer.
    let r = unsafe { proc_pid_rusage(getpid(), 4, buf.as_mut_ptr()) };
    if r != 0 {
        return 0;
    }
    buf[32]
}

#[cfg(not(target_os = "macos"))]
fn cycles() -> u64 {
    let t = std::time::Instant::now();
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let s = *START.get_or_init(|| t);
    (t - s).as_nanos() as u64 * 3
}

fn best<F: FnMut()>(reps: usize, mut f: F) -> f64 {
    let mut b = f64::INFINITY;
    for _ in 0..5 {
        let c0 = cycles();
        for _ in 0..reps {
            f();
        }
        let c = (cycles() - c0) as f64 / reps as f64;
        if c < b {
            b = c;
        }
    }
    b
}

fn m(c: f64) -> String {
    if c >= 1e6 {
        format!("{:.2}M", c / 1e6)
    } else {
        format!("{:.0}k", c / 1e3)
    }
}

fn bench(label: &str, pat: &Pattern, ent: &[(u32, u32, f64)], reps: usize) {
    let sym = Symbolic::analyze(pat).unwrap();
    let mut vals = vec![0.0; sym.n_slots()];
    for &(r, c, x) in ent {
        vals[sym.slot(r, c).unwrap() as usize] = x;
    }
    let analyze = best(reps, || {
        std::hint::black_box(Symbolic::analyze(pat).unwrap());
    });
    let mut t1 = Numeric::new(&sym, Tier::Tape);
    let mut t0 = Numeric::new(&sym, Tier::Ref);
    let r1 = t1.reorder(&vals, PRM);
    let r0 = t0.reorder(&vals, PRM);
    assert_eq!(r0, r1, "{label}: reorder T0 vs T1");
    if r1.is_err() {
        println!("| {label} | {} | singular |", sym.n());
        return;
    }
    assert_eq!(
        t0.pivot_sequence(),
        t1.pivot_sequence(),
        "{label}: sequence"
    );
    assert_eq!(t0.last_static_failure(), t1.last_static_failure());
    let fe =
        |x: &Numeric| -> Vec<u64> { x.factor_entries().iter().map(|e| e.2.to_bits()).collect() };
    assert_eq!(fe(&t0), fe(&t1), "{label}: factor after reorder");
    let info = t1.last_reorder();
    let pr = sym.info();
    // the ordering engine alone (fast engine, as used by Tier::Tape) and the reference engine
    let mut ord = 0.0;
    let mut ord_ref = 0.0;
    if sym.probe_markowitz(&vals, PRM, None, true, false).is_ok() {
        ord = best(reps, || {
            std::hint::black_box(
                sym.probe_order(&vals, PRM, OrderRules::PROPOSED, false)
                    .unwrap(),
            );
        });
        ord_ref = best(reps.div_ceil(4), || {
            std::hint::black_box(
                sym.probe_order(&vals, PRM, OrderRules::PROPOSED, true)
                    .unwrap(),
            );
        });
    }
    let reorder = best(reps, || {
        let mut x = Numeric::new(&sym, Tier::Tape);
        x.reorder(&vals, PRM).unwrap();
        std::hint::black_box(&x);
    });
    // second reorder on a Numeric that already holds the program (no rebuild)
    let mut x = Numeric::new(&sym, Tier::Tape);
    x.reorder(&vals, PRM).unwrap();
    let reorder_same = best(reps, || {
        x.reorder(&vals, PRM).unwrap();
    });
    let factor = best(reps * 20, || {
        x.factor(&vals, PRM).unwrap();
    });
    let _ = ReorderOptions::default();
    let ri = x.info();
    eprintln!(
        "  {label}: run-time program entries {} pairs {} (L {}) n_block {} fwd {} bwd {}",
        ri.entries, ri.pairs, ri.pairs_l, ri.n_block, ri.fwd, ri.bwd
    );
    println!(
        "| {label} | {} | {} | {}/{} | {} | {} | {} | {} | {} | {} | {} |",
        sym.n(),
        pr.nnz,
        info.static_steps,
        info.p,
        info.entries,
        m(analyze),
        m(ord_ref),
        m(ord),
        m(reorder),
        m(reorder_same),
        m(factor),
    );
}

fn main() {
    let reps: usize = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(5);
    println!(
        "| matrix | n | nnz | static steps / p | entries | analyze | order (reference engine) | order (fast engine) | reorder (new Numeric) | reorder (same program) | T1 factor |"
    );
    println!("|---|---|---|---|---|---|---|---|---|---|---|");
    if let Ok(r) = std::env::var("FASTSPICE_REF") {
        let dir = PathBuf::from(r).join("proto/newcore/kernel/data");
        for name in matfile::list(&dir).iter().map(String::as_str) {
            let Ok(cap) = matfile::read(&dir.join(name)) else {
                continue;
            };
            let nz = cap.nonzero();
            let set: std::collections::BTreeSet<(u32, u32)> =
                nz.iter().map(|&(r, c, _)| (r, c)).collect();
            let (mut nr, mut nc) = (vec![false; cap.n], vec![false; cap.n]);
            for &(r, c) in &set {
                if r != c && !set.contains(&(c, r)) {
                    nr[r as usize] = true;
                    nc[c as usize] = true;
                }
            }
            let pat = |nr: Vec<bool>, nc: Vec<bool>| Pattern {
                n: cap.n,
                entries: nz.iter().map(|&(r, c, _)| (r, c)).collect(),
                nonlinear_row: nr,
                nonlinear_col: nc,
            };
            bench(&format!("{name} all-L"), &pat(vec![], vec![]), &nz, reps);
            bench(&format!("{name} asym N"), &pat(nr, nc), &nz, reps);
        }
    }
    let max_nodes: usize = std::env::args()
        .nth(2)
        .and_then(|s| s.parse().ok())
        .unwrap_or(250);
    for nodes in [250, 1000, 2000, 4000]
        .into_iter()
        .filter(|&n| n <= max_nodes)
    {
        for seed in [1u64, 2] {
            let mm = mnagen::mna(&MnaOpts::mixed(nodes), seed);
            bench(
                &format!("mixed({nodes}) seed {seed}"),
                &mm.pattern(),
                &mm.entries,
                reps,
            );
        }
    }
}

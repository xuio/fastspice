//! Compile-time diagnostics on generated MNA matrices (public data): per-kernel compile time,
//! largest chunk, Cranelift pass timing, and a vcode excerpt.
//!
//!   <remote runner> 'cargo run --release -p fs-jit --example jit_diag [nodes] [opt] [chunk_ops] [vcode_lines]'
#![allow(clippy::disallowed_methods)]

use fs_jit::{JitOptions, Kernel, LuJit, OptLevel};
use fs_lu::mnagen::{self, MnaOpts};
use fs_lu::{Numeric, PivotParams, Symbolic, Tier};

fn main() {
    let arg = |i: usize| std::env::args().nth(i);
    let nodes: usize = arg(1).and_then(|s| s.parse().ok()).unwrap_or(400);
    let opt = match arg(2).as_deref() {
        Some("none") => OptLevel::None,
        _ => OptLevel::Speed,
    };
    let chunk: usize = arg(3).and_then(|s| s.parse().ok()).unwrap_or(4000);
    let lines: usize = arg(4).and_then(|s| s.parse().ok()).unwrap_or(0);
    let m = mnagen::mna(&MnaOpts::mixed(nodes), 17 + nodes as u64);
    let sym = Symbolic::analyze(&m.pattern()).unwrap();
    let v = m.values(&sym);
    let mut t = Numeric::new(&sym, Tier::Tape);
    t.reorder(&v, PivotParams::DEFAULT).unwrap();
    let pr = t.export_program();
    let info = t.info();
    println!(
        "nodes {nodes}: n {} p {} entries {} pairs {} n_block {}",
        info.n, info.p, info.entries, info.pairs, info.n_block
    );
    let o = JitOptions {
        opt_level: opt,
        chunk_ops: chunk,
        disasm: lines > 0,
        ..Default::default()
    };
    let j = LuJit::compile(&pr, &o).unwrap();
    for (k, r) in &j.report().kernels {
        println!(
            "{:12} ops {:8} fma {:8} chunks {:4} compile {:8.1} ms ({:.2} us/op) code {} KB",
            k.name(),
            r.ops,
            r.fma,
            r.chunks,
            r.compile_ns as f64 / 1e6,
            r.compile_ns as f64 / 1e3 / r.ops.max(1) as f64,
            r.code_bytes / 1024
        );
    }
    println!("total {:.1} ms", j.report().total_ns as f64 / 1e6);
    if lines > 0 {
        let k = match arg(5).as_deref() {
            Some("solve") => Kernel::Solve,
            Some("iter") => Kernel::FactorIter,
            _ => Kernel::Factor,
        };
        let d = j.disasm(k).unwrap();
        for l in d.lines().take(lines) {
            println!("{l}");
        }
    }
}

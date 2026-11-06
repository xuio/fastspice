//! Accuracy report against a directory of mpmath reference files (tools/gen_ref.py):
//!
//!   cargo run --release -p fs-libm --example accuracy -- DIR [fn ...]
//!
//! Per file and per function: max and mean |error| in ulps, % not correctly rounded, the same
//! for the system libm (comparison column), and the count of NEON/array results that differ from
//! the scalar bits (must be 0). Exits non-zero if a function exceeds its documented bound or any
//! vector/array result differs.
#![allow(clippy::disallowed_methods)]

#[path = "../tests/common/mod.rs"]
mod common;

use common::acc::{Stat, bound, run_file};
use std::collections::BTreeMap;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(dir) = args.first() else {
        eprintln!("usage: accuracy DIR [fn ...]");
        std::process::exit(2);
    };
    let want: Vec<&str> = args[1..].iter().map(String::as_str).collect();
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("{dir}: {e}"))
        .filter_map(|e| e.ok().and_then(|e| e.file_name().into_string().ok()))
        .filter(|n| n.ends_with(".bin"))
        .collect();
    names.sort();
    let funcs = common::funcs();
    let mut tot: BTreeMap<String, (Stat, Stat, u64)> = BTreeMap::new();
    println!(
        "{:<7} {:<10} {:>9} | {:>7} {:>8} {:>9} | {:>9} {:>9} | {:>6} | worst",
        "fn", "dist", "n", "max", "mean", "not CR", "libm max", "not CR", "v!=s"
    );
    for name in &names {
        let fname = name.split('.').next().unwrap_or("");
        if !want.is_empty() && !want.contains(&fname) {
            continue;
        }
        let Some(f) = funcs.iter().find(|f| f.name == fname) else {
            continue;
        };
        let r = match run_file(&std::path::Path::new(dir).join(name), f) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("{e}");
                continue;
            }
        };
        println!(
            "{:<7} {:<10} {:>9} | {:>7.4} {:>8.5} {:>8.4}% | {:>9.4} {:>8.4}% | {:>6} | x={:e} y={:e}",
            fname,
            r.dist,
            r.ours.n,
            r.ours.maxe,
            r.ours.sum / r.ours.n.max(1) as f64,
            r.ours.notcr_pct(),
            r.sys.maxe,
            r.sys.notcr_pct(),
            r.vbad,
            r.ours.worst_x,
            r.ours.worst_y
        );
        let t = tot.entry(fname.to_string()).or_default();
        t.0.merge(&r.ours);
        t.1.merge(&r.sys);
        t.2 += r.vbad;
    }
    println!(
        "\nSUMMARY\n{:<8} {:>10} | {:>8} {:>9} | {:>9} {:>9} | {:>6} | {:>6} | worst input",
        "fn", "n", "max ulp", "not CR", "libm max", "not CR", "v!=s", "bound"
    );
    let mut fail = false;
    for (fname, (o, s, vb)) in &tot {
        let b = bound(fname);
        let ok = o.maxe <= b && *vb == 0;
        fail |= !ok;
        println!(
            "{:<8} {:>10} | {:>8.4} {:>8.4}% | {:>9.4} {:>8.4}% | {:>6} | {:>6.3} | x={:e} y={:e}{}",
            fname,
            o.n,
            o.maxe,
            o.notcr_pct(),
            s.maxe,
            s.notcr_pct(),
            vb,
            b,
            o.worst_x,
            o.worst_y,
            if ok { "" } else { "  <-- FAIL" }
        );
    }
    if fail {
        println!("FAIL: a function exceeds its bound or vector/array != scalar");
        std::process::exit(1);
    }
    println!("OK: every function within its bound, vector == array == scalar");
}

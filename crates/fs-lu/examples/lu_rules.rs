//! Markowitz rule variants on random MNA families: singular outcomes and fill per rule set
//! (diagonal preference on/off x singleton-row exemption on/off), Markowitz from step 0 and the
//! hybrid (static first).
//!
//!   cargo run --release -p fs-lu --example lu_rules [seeds]
#![allow(clippy::disallowed_methods, clippy::type_complexity)]

use fs_lu::mnagen::{self, MnaOpts};
use fs_lu::{PivotParams, Symbolic};

fn main() {
    let seeds: u64 = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(100);
    let prm = PivotParams::DEFAULT;
    let fams: [(&str, fn(usize) -> MnaOpts); 3] = [
        ("mixed MNA", MnaOpts::mixed),
        ("mOhm next to MOhm", |n| MnaOpts {
            g_lo: 1e-6,
            g_hi: 1e4,
            r_lo: 1e-4,
            r_hi: 1e-2,
            vsrc_rser: 0.5,
            ..MnaOpts::mixed(n)
        }),
        ("gmin-only control nodes", |n| MnaOpts {
            gmin_ctrl: n / 5,
            vccs: n / 5,
            bcur: n / 5,
            ..MnaOpts::mixed(n)
        }),
    ];
    let combos = [
        (true, false, "FSSPEC1 (diag pref)"),
        (true, true, "diag pref + singleton"),
        (false, false, "no diag pref"),
        (false, true, "PROPOSED (no diag pref + singleton)"),
    ];
    println!(
        "| family | nodes | rules | singular M0 | singular hybrid | entries M0 (avg over all-ok) | entries hybrid |"
    );
    println!("|---|---|---|---|---|---|---|");
    for (name, f) in fams {
        for nodes in [20usize, 100, 400] {
            let ms: Vec<_> = (0..seeds)
                .map(|s| mnagen::mna(&f(nodes), s * 7 + nodes as u64))
                .collect();
            let syms: Vec<_> = ms
                .iter()
                .map(|m| Symbolic::analyze(&m.pattern()).ok())
                .collect();
            // cases where every rule set succeeds (for a like-for-like fill average)
            let mut ok_all = vec![true; ms.len()];
            let mut res = Vec::new();
            for &(dp, se, _) in &combos {
                let mut r = Vec::new();
                for (k, m) in ms.iter().enumerate() {
                    let Some(sym) = &syms[k] else {
                        ok_all[k] = false;
                        r.push((None, None));
                        continue;
                    };
                    let v = m.values(sym);
                    let a = sym
                        .probe_markowitz(&v, prm, Some(0), se, !dp)
                        .ok()
                        .map(|x| x.entries);
                    let b = sym
                        .probe_markowitz(&v, prm, None, se, !dp)
                        .ok()
                        .map(|x| x.entries);
                    if a.is_none() || b.is_none() {
                        ok_all[k] = false;
                    }
                    r.push((a, b));
                }
                res.push(r);
            }
            for (ci, &(_, _, label)) in combos.iter().enumerate() {
                let r = &res[ci];
                let s0 = r
                    .iter()
                    .zip(&syms)
                    .filter(|(x, s)| s.is_some() && x.0.is_none())
                    .count();
                let s1 = r
                    .iter()
                    .zip(&syms)
                    .filter(|(x, s)| s.is_some() && x.1.is_none())
                    .count();
                let n_ok = ok_all.iter().filter(|&&x| x).count().max(1);
                let e0: u64 = r
                    .iter()
                    .zip(&ok_all)
                    .filter(|(_, o)| **o)
                    .map(|(x, _)| x.0.unwrap_or(0) as u64)
                    .sum();
                let e1: u64 = r
                    .iter()
                    .zip(&ok_all)
                    .filter(|(_, o)| **o)
                    .map(|(x, _)| x.1.unwrap_or(0) as u64)
                    .sum();
                println!(
                    "| {name} | {nodes} | {label} | {s0} | {s1} | {} | {} |",
                    e0 / n_ok as u64,
                    e1 / n_ok as u64
                );
            }
        }
    }
}

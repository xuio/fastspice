//! Diagnostic (not shipped): per-signal features and measure errors of runs against a reference.
//! `featdiag REF RUN [RUN...]` prints one line per (reference signal, run): signal index (never a
//! name), the reference's scale and settled-half features, the run's, and the raw errors of
//! `signal_errors` (tolerance units). First plot only.
// diagnostic only: NaN-ignoring min/max are fine for printing (non-finite references skipped)
#![allow(clippy::disallowed_methods)]

use fs_wavecmp::features::{features, signal_errors};
use fs_wavecmp::stream::RawIndex;
use std::path::Path;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() < 2 {
        eprintln!("usage: featdiag REF RUN [RUN...]");
        std::process::exit(2);
    }
    let r = RawIndex::open(Path::new(&args[0])).expect("reference");
    let rt = r.read_cols(&[0]).expect("axis").pop().expect("axis");
    let (ra, rb) = r.plots(&rt)[0];
    let rt = &rt[ra..rb];
    let runs: Vec<(RawIndex, Vec<f64>)> = args[1..]
        .iter()
        .map(|p| {
            let ix = RawIndex::open(Path::new(p)).expect("run");
            let t = ix.read_cols(&[0]).expect("axis").pop().expect("axis");
            let (a, b) = ix.plots(&t)[0];
            (ix, t[a..b].to_vec())
        })
        .collect();
    let f = |v: f64| format!("{v:.4e}");
    let o = |v: Option<f64>| v.map_or("-".to_string(), f);
    println!(
        "sig run scale pp/scale pp/max rcyc rper rspread rduty | wcyc wper wspread wduty | errors"
    );
    for i in 1..r.names.len() {
        let rx = r.read_cols(&[i]).expect("ref col").remove(0);
        let rx = &rx[ra..rb];
        if rx.iter().any(|v| !v.is_finite()) {
            continue;
        }
        let floor = if r.names[i].starts_with("i(") || r.names[i].starts_with("ix(") {
            1e-6
        } else {
            1e-3
        };
        let (mut lo, mut hi, mut mx) = (f64::INFINITY, f64::NEG_INFINITY, 0.0f64);
        for &v in rx {
            lo = if v < lo { v } else { lo };
            hi = if v > hi { v } else { hi };
            mx = if v.abs() > mx { v.abs() } else { mx };
        }
        let scale = (hi - lo).max(1e-3 * mx).max(floor);
        for (k, (ix, wt)) in runs.iter().enumerate() {
            let Some(j) = ix.names[1..].iter().position(|n| *n == r.names[i]) else {
                continue;
            };
            let wx = ix.read_cols(&[j + 1]).expect("run col").remove(0);
            let wx = &wx[..wt.len()];
            let a = rt[0].max(wt[0]);
            let b = rt[rt.len() - 1].min(wt[wt.len() - 1]);
            let h = 0.5 * (a + b);
            let fr = features(rt, rx, h, b);
            let fw = features(wt, wx, h, b);
            let errs: Vec<String> = signal_errors(rt, rx, wt, wx, a, b, floor)
                .iter()
                .map(|(m, e)| format!("{}={:.3e}", m.name(), e))
                .collect();
            println!(
                "{i} {k} {} {} {} {} {} {} {} | {} {} {} {} | {}",
                f(scale),
                f(fr.pp() / scale),
                f(fr.pp() / mx.max(floor)),
                fr.cycles,
                o(fr.period),
                f(fr.spread),
                o(fr.duty),
                fw.cycles,
                o(fw.period),
                f(fw.spread),
                o(fw.duty),
                errs.join(" ")
            );
        }
    }
}

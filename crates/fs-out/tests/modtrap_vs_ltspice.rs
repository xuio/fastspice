//! fs-out's modified trap (with LTspice's column and row rule) reproduces the rows LTspice
//! stores. The plain (unsmoothed) trajectories are rebuilt exactly on LTspice's own time points:
//! sources analytically, RC/RL states with the plain trapezoidal recurrence; smoothing them with
//! `post::to_plot` must give LTspice's double-precision raw values to rounding level.
//! Decks: tests/decks/meas/modtrap_kinds.net, modtrap_cols.net (numdgt=15).

mod common;

use common::fixtures;
use fs_ir::output::Waveforms;
use fs_out::post::{AnalysisData, to_plot};
use fs_out::raw::read_raw;
use fs_out::{AnalysisKind, Column, Plot};
use fs_spec::fmax;

fn col(p: &Plot, name: &str) -> Vec<f64> {
    match p.column(name) {
        Some(Column::Real(v)) => v.clone(),
        _ => panic!("no column {name}"),
    }
}

fn check(name: &str, ours: &Plot, lt: &Plot) -> f64 {
    let (a, b) = (col(ours, name), col(lt, name));
    let scale = b.iter().fold(1e-30, |m, x| fmax(m, x.abs()));
    let err = a
        .iter()
        .zip(&b)
        .fold(0.0, |m, (x, y)| fmax(m, (x - y).abs()))
        / scale;
    // rebuilt plain models are exact to ~1e-9 (RL start-up); smoothing changes values by ~1e-4
    assert!(err < 1e-7, "{name}: relative error {err:e}");
    err
}

#[test]
fn reactive_and_algebraic_columns() {
    let raw = read_raw(&std::fs::read(fixtures().join("modtrap_kinds.raw")).unwrap()).unwrap();
    let lt = &raw.plots[0];
    let t = lt.x().to_vec();
    let n = t.len();
    let pi2k = 2.0 * std::f64::consts::PI * 1e3;
    let vs: Vec<f64> = t.iter().map(|&x| fs_libm::sin(pi2k * x)).collect();
    let tau = 1e3 * 10e-9;
    let mut out = vec![col(lt, "v(out)")[0]];
    for k in 1..n {
        let a = (t[k] - t[k - 1]) / (2.0 * tau);
        let prev = out[k - 1];
        out.push((prev * (1.0 - a) + a * (vs[k] + vs[k - 1])) / (1.0 + a));
    }
    let (l, r) = (1e-3, 100.0);
    let mut il = vec![col(lt, "i(l1)")[0]];
    for k in 1..n {
        let h = t[k] - t[k - 1];
        let a = h * r / (2.0 * l);
        let prev = il[k - 1];
        il.push((prev * (1.0 - a) + h / (2.0 * l) * (vs[k] + vs[k - 1])) / (1.0 + a));
    }
    let cols: Vec<(&str, Vec<f64>)> = vec![
        ("V(s)", vs.clone()),
        ("V(mid)", vs.iter().map(|v| v / 2.0).collect()),
        ("V(bs)", vs.iter().map(|v| 2.0 * v).collect()),
        ("V(es)", vs.iter().map(|v| 3.0 * v).collect()),
        ("V(is)", vs.clone()),
        ("V(out)", out.clone()),
        ("V(bo)", out.iter().map(|v| 2.0 * v).collect()),
        ("V(eo)", out.iter().map(|v| 3.0 * v).collect()),
        ("I(L1)", il.clone()),
        ("V(lx)", il.iter().map(|i| r * i).collect()),
        (
            "I(C1)",
            vs.iter().zip(&out).map(|(a, b)| (a - b) / 1e3).collect(),
        ),
        ("I(R1)", vs.iter().map(|v| v / 2e3).collect()),
    ];
    let w = Waveforms {
        analysis: "tran".into(),
        columns: cols.iter().map(|c| c.0.to_string()).collect(),
        scale: t.clone(),
        data: cols.iter().map(|c| c.1.clone()).collect(),
    };
    let d = AnalysisData {
        kind: AnalysisKind::Tran,
        waves: w,
        vsource_nodes: vec!["s".into(), "0".into()],
        ..AnalysisData::default()
    };
    let ours = to_plot(&d, None).unwrap();
    for (name, _) in &cols {
        check(&name.to_lowercase(), &ours, lt);
    }
}

#[test]
fn breakpoint_rows_stay_plain() {
    let raw = read_raw(&std::fs::read(fixtures().join("modtrap_cols.raw")).unwrap()).unwrap();
    let lt = &raw.plots[0];
    let t = lt.x().to_vec();
    // V1 in PULSE(0 1 0.1m 1u 1u 0.3m 1m): corners are breakpoints
    let mut corners = vec![];
    for p in 0..2 {
        let base = 1e-4 + p as f64 * 1e-3;
        corners.extend([
            base,
            base + 1e-6,
            base + 1e-6 + 0.3e-3,
            base + 2e-6 + 0.3e-3,
        ]);
    }
    let bp: Vec<usize> = (0..t.len())
        .filter(|&k| corners.iter().any(|c| (t[k] - c).abs() <= 1e-15))
        .collect();
    assert!(bp.len() >= 6, "{bp:?}");
    let vin = col(lt, "v(in)"); // stored unsmoothed (source terminal)
    let w = Waveforms {
        analysis: "tran".into(),
        columns: vec!["V(in)".into(), "V(mid)".into()],
        scale: t.clone(),
        data: vec![vin.clone(), vin.iter().map(|v| v / 2.0).collect()],
    };
    let mut d = AnalysisData {
        kind: AnalysisKind::Tran,
        waves: w,
        vsource_nodes: vec!["in".into()],
        breakpoint_rows: bp,
        ..AnalysisData::default()
    };
    let ours = to_plot(&d, None).unwrap();
    check("v(in)", &ours, lt);
    check("v(mid)", &ours, lt);
    // without the breakpoint rule the corner rows differ
    d.breakpoint_rows.clear();
    let smoothed_everywhere = to_plot(&d, None).unwrap();
    let (a, b) = (col(&smoothed_everywhere, "v(mid)"), col(lt, "v(mid)"));
    assert!(a.iter().zip(&b).any(|(x, y)| (x - y).abs() > 1e-6));
}

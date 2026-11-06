//! G22 kink bracketing (C1) end to end: `fastspice -b` on the probe deck
//! `tests/decks/devprobe/limit_clamp.net` (a 1 kS `limit()` clamp over a 0.1 uV band, the
//! LT8390A VC min-clamp form) against LTspice 17.2.4 (fixture `limit_clamp.json`,
//! plotwinsize=0: 1662 steps, thinned in the fixture).

mod common;

use common::*;

fn lt_steps() -> Option<f64> {
    let p = root().join("tests/fixtures/ltspice/devprobe/limit_clamp.json");
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(p).ok()?).ok()?;
    v["thinned_from"].as_f64()
}

fn interp(t: &[f64], v: &[f64], x: f64) -> f64 {
    let i = t.partition_point(|&ti| ti < x).clamp(1, t.len() - 1);
    let (t0, t1) = (t[i - 1], t[i]);
    let w = if t1 > t0 { (x - t0) / (t1 - t0) } else { 0.0 };
    v[i - 1] + w * (v[i] - v[i - 1])
}

#[test]
fn g22_clamp_tracks_ltspice() {
    let (Some(run), Some(lt), Some(n_lt)) = (
        run_deck("limit_clamp", &["--raw-double"]),
        fixture("limit_clamp"),
        lt_steps(),
    ) else {
        eprintln!("skip: deck or fixture not present");
        return;
    };
    let p = &run.plots[0];
    let col = |name: &str| match p.column(name) {
        Some(fs_out::plot::Column::Real(v)) => v.clone(),
        _ => panic!("no column {name}"),
    };
    let (t, v) = (col("time"), col("v(vc)"));
    let n = p.npoints() as f64;
    eprintln!("points {n} vs LTspice {n_lt}");
    // before G22: 15822 points (9.5x LTspice)
    assert!(n < 2.0 * n_lt, "points {n} vs LTspice {n_lt}");
    let (it, iv) = (
        lt.0.iter().position(|c| c == "time").unwrap(),
        lt.0.iter().position(|c| c == "v(vc)").unwrap(),
    );
    let mut worst = 0.0f64;
    let mut in_clamp = 0;
    for r in &lt.1 {
        let (tl, vl) = (r[it], r[iv]);
        let ours = interp(&t, &v, tl);
        worst = fs_spec::fmax(worst, (ours - vl).abs());
        if (12e-6..22e-6).contains(&tl) {
            // the clamp: 0.3 V - 20 uA / 1 kS
            assert!((ours - 0.29999998).abs() < 1e-7, "V(vc) {ours} at {tl:e}");
            in_clamp += 1;
        }
    }
    eprintln!("worst |dV(vc)| {worst:e} over {} LTspice rows", lt.1.len());
    assert!(in_clamp > 0);
    assert!(worst < 5e-3, "trajectory: worst |dV(vc)| {worst:e}");
}

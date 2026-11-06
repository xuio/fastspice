//! A-device keys and COUNTER pins measured against
//! LTspice 17.2.4. Decks `tests/decks/devprobe/relcnt_*.net`, fixtures
//! `tests/fixtures/ltspice/devprobe/relcnt_*.json`.

mod common;

/// Times at which `ys` crosses `level` (linear interpolation), with the direction (+1 rising).
fn crossings(xs: &[f64], ys: &[f64], level: f64) -> Vec<(f64, i8)> {
    let mut out = Vec::new();
    for k in 1..ys.len() {
        let (a, b) = (ys[k - 1] - level, ys[k] - level);
        if (a < 0.0) != (b < 0.0) {
            let t = xs[k - 1] + (xs[k] - xs[k - 1]) * a / (a - b);
            out.push((t, if b >= 0.0 { 1 } else { -1 }));
        }
    }
    out
}

/// Every crossing of `col` at `level` (None: the middle of LTspice's range) in ours matches
/// LTspice's in direction and lies within `tol` seconds of it; at least `min` crossings (no
/// vacuous pass). Returns the number of crossings.
fn edges_match(
    name: &str,
    ours: &fs_out::plot::Plot,
    col: &str,
    level: Option<f64>,
    tol: f64,
    min: usize,
) -> usize {
    let (names, rows) = common::fixture(name).expect("LTspice fixture");
    let j = names.iter().position(|n| n == col).expect("fixture column");
    let lx: Vec<f64> = rows.iter().map(|r| r[0]).collect();
    let ly: Vec<f64> = rows.iter().map(|r| r[j]).collect();
    let level = level.unwrap_or_else(|| {
        let (lo, hi) = ly
            .iter()
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), &v| {
                (fs_spec::fmin(lo, v), fs_spec::fmax(hi, v))
            });
        (lo + hi) / 2.0
    });
    let lt = crossings(&lx, &ly, level);
    let us = crossings(ours.x(), common::real(ours, col), level);
    assert!(
        lt.len() >= min,
        "{name} {col}: LTspice has only {} edges",
        lt.len()
    );
    assert_eq!(
        us.len(),
        lt.len(),
        "{name} {col}: edges ours {us:?} LTspice {lt:?}"
    );
    for (u, l) in us.iter().zip(&lt) {
        assert!(
            u.1 == l.1 && (u.0 - l.0).abs() <= tol,
            "{name} {col}: edge ours {u:?} LTspice {l:?}"
        );
    }
    lt.len()
}

/// `minon`, `minoff`, `verr` and `slope` have no effect on gates,
/// SCHMITT and the flops. LTspice: the deck with all four keys has every q/qb edge within 2 ns
/// of its twin without them (probes, inputs shorter than `minon`). Ours: the twins are
/// bitwise equal and the edges match LTspice's.
#[test]
fn gate_timing_keys_have_no_effect_like_ltspice() {
    for t in ["buf", "sch", "srf", "and", "dff", "or", "xor"] {
        let all = format!("relcnt_g_{t}_all");
        let Some(a) = common::run_deck(&all, &[]) else {
            return;
        };
        let b = common::run_deck(&format!("relcnt_g_{t}_base"), &[]).expect("twin deck");
        let (a, b) = (&a.plots[0], &b.plots[0]);
        for col in ["v(q)", "v(qb)"] {
            assert!(
                common::real(a, col) == common::real(b, col) && a.x() == b.x(),
                "{all}: {col} differs from the twin without the keys"
            );
            edges_match(&all, a, col, Some(0.5), 5e-9, 2);
        }
    }
}

/// COUNTER n2 is an asynchronous level reset at Ref (default
/// (Vhigh+Vlow)/2, `ref=` moves it, Vt/Vh do not): while high the count is 0 at once and clock
/// edges are ignored; the next rising CLK after the release counts 1 (also from a reset held at
/// the OP). n3 has no effect. Phi1/Phi2 edges match LTspice's (step outputs: within one 10 ns
/// step; the ramped resets k05-k07b cross the threshold at 20 us, 12 us, ...).
#[test]
fn counter_reset_pin_like_ltspice() {
    for name in [
        "k01", "k02", "k03", "k04", "k04b", "k05", "k06", "k07", "k07b", "k11",
    ] {
        let name = format!("relcnt_{name}");
        let Some(r) = common::run_deck(&name, &[]) else {
            return;
        };
        let n: usize = ["v(o6)", "v(o7)"]
            .iter()
            .map(|col| edges_match(&name, &r.plots[0], col, None, 1.2e-8, 0))
            .sum();
        assert!(n >= 2, "{name}: only {n} LTspice edges");
    }
}

/// COUNTER n4 (Phi3, on while `(n − 2o) mod N < w`) and n5 (on while
/// `n < floor(N/2)`) are 1 mA current outputs without conductance (`iout` has no effect): an
/// unloaded pin gets the 1e-12 S floating-node shunt to ground.
/// Every node voltage of the LTspice fixture: the same edges (within one 10 ns step) and the
/// same extreme values (1e9 V unloaded, 100 V on 100k, 1 V on 1k; q31: both currents return
/// through com, -2 V on its 1k to ground).
#[test]
fn counter_current_outputs_like_ltspice() {
    let decks = [
        "k08", "k09", "k10", "k13", "k14", "k15", "k16", "k17", "q10", "q11", "q12", "q13", "q14",
        "q15", "q16", "q17", "q21", "q22", "q23", "q30", "q31",
    ];
    for name in decks {
        let name = format!("relcnt_{name}");
        let Some(r) = common::run_deck(&name, &[]) else {
            return;
        };
        let p = &r.plots[0];
        let (names, rows) = common::fixture(&name).expect("LTspice fixture");
        for (j, col) in names.iter().enumerate().skip(1) {
            // the slewing k09 outputs cross mid-level within their 5 ns edge; a node that
            // LTspice holds within roundoff (q31 cb: 0 to -1.1e-13 V) has no edges, only its
            // extremes are compared
            let swing = rows
                .iter()
                .map(|r| r[j])
                .fold(f64::NEG_INFINITY, fs_spec::fmax)
                - rows.iter().map(|r| r[j]).fold(f64::INFINITY, fs_spec::fmin);
            if swing > 1e-9 {
                edges_match(&name, p, col, None, 1.2e-8, 0);
            }
            let ours = common::real(p, col);
            for (lt, us) in [
                (
                    rows.iter()
                        .map(|r| r[j])
                        .fold(f64::NEG_INFINITY, fs_spec::fmax),
                    ours.iter().copied().fold(f64::NEG_INFINITY, fs_spec::fmax),
                ),
                (
                    rows.iter().map(|r| r[j]).fold(f64::INFINITY, fs_spec::fmin),
                    ours.iter().copied().fold(f64::INFINITY, fs_spec::fmin),
                ),
            ] {
                // k09's n6/n7 are 0/1 V voltage outputs with trise=5n: their post-edge
                // overshoot is grid-dependent and may differ by up to its own size (post-edge
                // overshoot; LTspice 3.9 % vs ours 1.7 % here)
                if name == "relcnt_k09" && (col == "v(o6)" || col == "v(o7)") {
                    let overshoot = (lt - lt.round()).abs();
                    assert!(
                        (us - lt).abs() <= overshoot,
                        "{name} {col}: extreme ours {us:e} LTspice {lt:e} (overshoot {overshoot:e})"
                    );
                    continue;
                }
                assert!(
                    common::rel(us, lt, 1e-6) <= 1e-6,
                    "{name} {col}: extreme ours {us:e} LTspice {lt:e}"
                );
                // q22 (com = 1 V), q31 (com = -2 V): the unloaded pin sits at exactly 1e9 V in
                // LTspice, so the shunt goes to ground (to com it would read 1e9 + V(com)), and
                // it is the only one (with a device shunt on top it would read 5e8)
                if lt > 1e8 {
                    assert!(
                        (us - lt).abs() <= 0.25,
                        "{name} {col}: unloaded ours {us:e} LTspice {lt:e} (shunt reference)"
                    );
                }
            }
        }
    }
}

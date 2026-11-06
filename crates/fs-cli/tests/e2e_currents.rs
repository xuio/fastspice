//! Device currents end to end: every current column LTspice wrote for the device
//! probe decks (`I(R1)`, `I(D1)`, `I(C1)`, `I(S1)`, `I(G1)`, `I(B1)`, `Id(M1)`, ...) against
//! fastspice's column of the same name, on the transient decks fastspice runs. Checks the
//! sign conventions (current into the first terminal) and that the default output saves
//! the currents of every top-level element like LTspice.

mod common;

use fs_spec::OutputTimeout as _;
use std::process::Command;

use common::*;
use fs_out::plot::{Column, Plot};

/// `fastspice -b --raw-double` on a copy of `tests/decks/devprobe/<name>.net`; `None` if the
/// deck or fixture is missing or fastspice declines/fails the deck.
fn try_run(name: &str) -> Option<Vec<Plot>> {
    let src = root().join(format!("tests/decks/devprobe/{name}.net"));
    let text = fs_spec::read_test_input(&src)?;
    let dir = std::env::temp_dir().join(format!("fs-cur-{name}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    std::fs::write(&deck, text).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .arg("--raw-double")
        .output_timeout()
        .expect("spawn fastspice");
    let plots = if out.status.success() {
        std::fs::read(deck.with_extension("raw"))
            .ok()
            .and_then(|raw| fs_out::raw::read_raw(&raw).ok())
            .map(|r| r.plots)
    } else {
        None
    };
    std::fs::remove_dir_all(&dir).ok();
    plots
}

/// Current columns of a fixture (names as LTspice wrote them, lower case).
fn current_cols(names: &[String]) -> Vec<String> {
    names
        .iter()
        .filter(|n| {
            ["i(", "ia(", "ib(", "ic(", "id(", "ig(", "is("]
                .iter()
                .any(|p| n.starts_with(p))
        })
        .cloned()
        .collect()
}

/// One compared column: deck, column, worst error relative to the LTspice column's span,
/// its time, present in our output, and the deck's reference error (the worst node voltage
/// or voltage-source branch current: differences of the simulation itself, not of the
/// current reporting).
struct Row {
    deck: String,
    col: String,
    err: f64,
    t: f64,
    have: bool,
    reference: f64,
}

/// Whether the fixture was thinned into consecutive (k-1, k, k+1) LTspice row triples
/// (`run_probes.py`): then a row's LTspice neighbours are the rows of its triple only.
fn thinned_into_triples(name: &str) -> bool {
    let p = root().join(format!("tests/fixtures/ltspice/devprobe/{name}.json"));
    let v: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(p).expect("fixture")).expect("json");
    v["triples"].as_bool() == Some(true)
}

/// (min, max) of `xs`; NaN if any value is NaN (a NaN never lies "inside" a hull).
fn hull(xs: impl Iterator<Item = f64>) -> (f64, f64) {
    let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
    for x in xs {
        if x.is_nan() || lo.is_nan() {
            (lo, hi) = (f64::NAN, f64::NAN);
        } else {
            (lo, hi) = (fs_spec::fmin(lo, x), fs_spec::fmax(hi, x));
        }
    }
    (lo, hi)
}

/// Distance of `v` from `[lo, hi]` (0 inside; NaN if anything is NaN).
fn dist(v: f64, (lo, hi): (f64, f64)) -> f64 {
    if v.is_nan() || lo.is_nan() || hi.is_nan() {
        return f64::NAN;
    }
    fs_spec::fmax(fs_spec::fmax(lo - v, v - hi), 0.0)
}

/// Relative tolerance of the comparison: differences within the engines' default `reltol`
/// of the LTspice value are agreement (near-constant columns: icur_bexpr's implicit B loop
/// converges within reltol on both sides, 2.4e-4 apart, on a span of ~1e-4 of the value).
const RELTOL: f64 = 1e-3;

/// Our steps beyond the LTspice window that still count as "the same instant" (bounded tube).
const OUR_STEPS: usize = 2;

/// Error of our current column against LTspice's, relative to LTspice's span (+ 1 nA + 0.1 %
/// of the magnitude, for (nearly) constant columns), as a bounded tube instead of a plain
/// interpolation: the two time grids differ (LTspice's first step is ~1000x smaller than ours;
/// after a breakpoint or switch edge the steps differ by 10x), and on an edge a sample-wise
/// interpolation compares unlike instants. Per LTspice row i the error is the smaller of
///  - our interpolated value's distance from the hull of LTspice's rows i-1, i, i+1 (only
///    rows of i's triple in a thinned fixture), and
///  - LTspice's value's distance from the hull of our points over that window's time span,
///    widened by `OUR_STEPS` of our points on each side,
///
/// minus `RELTOL` of LTspice's value. The t = 0 row is compared point to point (both sides
/// report the same OP / uic state there). LTspice rows strictly between t = 0 and our first step
/// are skipped: the OP row's current (a held capacitor's hold current, a `startup` source's
/// DC value) is a reporting value LTspice leaves after its first tiny step.
fn current_err(
    ours: &Plot,
    lt: &(Vec<String>, Vec<Vec<f64>>),
    col: &str,
    triples: bool,
) -> (f64, f64) {
    let xs = ours.x();
    let ys = real(ours, col);
    let t1 = xs.get(1).copied().unwrap_or(0.0);
    let j = lt.0.iter().position(|n| n == col).expect("column");
    let rows = &lt.1;
    let keep = |r: &Vec<f64>| !(r[0] > 0.0 && r[0] < t1);
    let (lo, hi) = hull(rows.iter().filter(|r| keep(r)).map(|r| r[j]));
    let mag = fs_spec::fmax(lo.abs(), hi.abs());
    let span = (hi - lo) + 1e-9 + 1e-3 * mag;
    let mut worst = fs_testkit::Worst::new();
    for (i, r) in rows.iter().enumerate() {
        if !keep(r) {
            continue;
        }
        let nb: Vec<usize> = [i.wrapping_sub(1), i, i + 1]
            .into_iter()
            .filter(|&m| m < rows.len() && keep(&rows[m]) && (!triples || m / 3 == i / 3))
            .collect();
        let (w0, w1) = hull(nb.iter().map(|&m| rows[m][0]));
        let e_lt = dist(interp(xs, ys, r[0]), hull(nb.iter().map(|&m| rows[m][j])));
        let a = xs.partition_point(|&t| t < w0).saturating_sub(OUR_STEPS);
        let b = (xs.partition_point(|&t| t <= w1) + OUR_STEPS).min(xs.len());
        let e_en = dist(r[j], hull(ys[a..b].iter().copied()));
        let e = if r[0] == 0.0 {
            // the t = 0 row is the same instant on both sides (the OP or uic report row), not
            // a grid artefact: compared point to point (a wrong startup OP must show here)
            (interp(xs, ys, 0.0) - r[j]).abs()
        } else if e_lt.is_nan() || e_en.is_nan() {
            f64::NAN
        } else {
            fs_spec::fmin(e_lt, e_en)
        };
        worst.add(fs_testkit::over_floor(e, RELTOL * r[j].abs()) / span, r[0]);
    }
    worst.result(col, MIN_ROWS)
}

/// The exact solution of a column whose LTspice reference is wrong, at time `t`; `None` for
/// every other column and inside the input edge (the analytic forms take an ideal step).
/// lap_tran / k1_e2e_lap: `V1 in 0 PULSE(0 1 10u 1n ...)`, `V2 in2 0 0.5`, R = 1k loads.
/// LTspice's Laplace result (impulse response through its FFT window) settles E3's lead-lag
/// at 0.733 mA instead of its DC gain 1 mA, gives E4's high-pass -0.11 mA instead of 0, and
/// E7 0.5 mA instead of 1 mA at t = 0; ours is within
/// 3e-7 A of these forms. I(E) = -I(R): the source current flows out of its + terminal.
fn exact(deck: &str, col: &str, t: f64) -> Option<f64> {
    const T0: f64 = 10e-6;
    if !matches!(deck, "lap_tran" | "k1_e2e_lap") || (T0..=T0 + 0.2e-6).contains(&t) {
        return None;
    }
    let s = t - T0;
    let on = t > T0;
    let ir = match &col[2..col.len() - 1] {
        // (1 + 2e-4 s) / (1 + 5e-5 s): 4 at the edge, decays to the DC gain 1
        "r3" | "e3" if on => (1.0 + 3.0 * fs_libm::exp(-s / 5e-5)) * 1e-3,
        "r3" | "e3" => 0.0,
        // s 1e-4 / (1 + 1e-4 s), lap_tran only
        "r4" | "e4" if deck == "lap_tran" && on => fs_libm::exp(-s / 1e-4) * 1e-3,
        "r4" | "e4" if deck == "lap_tran" => 0.0,
        // 2 / (1 + 1e-4 s) on V(in) + V(in2) = 0.5 + step, lap_tran only
        "r7" | "e7" if deck == "lap_tran" && on => {
            (1.0 + 2.0 * (1.0 - fs_libm::exp(-s / 1e-4))) * 1e-3
        }
        "r7" | "e7" if deck == "lap_tran" => 1e-3,
        _ => return None,
    };
    Some(if col.starts_with("i(e") { -ir } else { ir })
}

/// Columns compared against [`exact`] instead of LTspice (lap_tran i(r3), i(e3), i(r4),
/// i(e4), i(r7), i(e7); k1_e2e_lap i(r3), i(e3)).
fn has_exact(deck: &str, col: &str) -> bool {
    exact(deck, col, 1e-3).is_some()
}

/// Worst |values - exact| over the times where [`exact`] is defined, relative to the exact
/// solution's span (+ 1 nA + 0.1 % of its magnitude).
fn exact_err(deck: &str, col: &str, ts: &[f64], vs: &[f64]) -> (f64, f64) {
    let pts: Vec<(f64, f64, f64)> = ts
        .iter()
        .zip(vs)
        .filter_map(|(&t, &v)| exact(deck, col, t).map(|x| (t, v, x)))
        .collect();
    let (lo, hi) = hull(pts.iter().map(|p| p.2));
    let span = (hi - lo) + 1e-9 + 1e-3 * fs_spec::fmax(lo.abs(), hi.abs());
    let mut worst = fs_testkit::Worst::new();
    for (t, v, x) in pts {
        worst.add((v - x).abs() / span, t);
    }
    worst.result(col, MIN_ROWS)
}

/// Tolerance of a column against its exact solution (worst measured 2026-10-10: 7.9e-5 of the
/// span, i(r3)/i(e3); a 10 % wrong time constant in [`exact`] gives 2.6e-2).
const EXACT_TOL: f64 = 2e-3;

/// LTspice's column must stay this far from the exact solution for [`exact`] to replace it:
/// a regenerated fixture that gets it right fails here, so the column goes back to LTspice.
const LT_WRONG_MIN: f64 = 2e-2;

fn survey(decks: &[&str]) -> Vec<Row> {
    let mut out = Vec::new();
    for &d in decks {
        let Some(lt) = fixture(d) else { continue };
        if lt.0.first().map(String::as_str) != Some("time") {
            continue;
        }
        let Some(plots) = try_run(d) else {
            eprintln!("{d}: fastspice does not run it (declined/failed)");
            continue;
        };
        let p = &plots[0];
        let triples = thinned_into_triples(d);
        let mut reference = 0.0f64;
        for col in
            lt.0.iter()
                .filter(|n| n.starts_with("v(") || n.starts_with("i(v"))
        {
            if matches!(p.column(col), Some(Column::Real(_))) {
                reference = fs_spec::fmax(reference, tran_err(p, &lt, col, 1e-12).0);
            }
        }
        for col in current_cols(&lt.0) {
            let have = matches!(p.column(&col), Some(Column::Real(_)));
            let (err, t) = if have && has_exact(d, &col) {
                let j = lt.0.iter().position(|n| *n == col).expect("column");
                let lt_t: Vec<f64> = lt.1.iter().map(|r| r[0]).collect();
                let lt_v: Vec<f64> = lt.1.iter().map(|r| r[j]).collect();
                let lt_err = exact_err(d, &col, &lt_t, &lt_v).0;
                assert!(
                    lt_err > LT_WRONG_MIN,
                    "{d} {col}: LTspice now within {lt_err:e} of the exact solution: compare \
                     against LTspice again (drop it from `exact`)"
                );
                exact_err(d, &col, p.x(), real(p, &col))
            } else if have {
                current_err(p, &lt, &col, triples)
            } else {
                (f64::NAN, 0.0)
            };
            out.push(Row {
                deck: d.to_string(),
                col,
                err,
                t,
                have,
                reference,
            });
        }
    }
    out
}

/// Current columns that differ from LTspice by more than 2 % of the span today: (deck, column,
/// bound), each bound ~1.5x the measured error so a column still fails when it gets worse.
/// src_startup_sub i(r2)/i(r3): a real engine bug (the startup OP zeroes the subcircuit's
/// sources but the transient does not ramp them; ignored test
/// `startup_subckt_source_and_cap_match_ltspice`, e2e_testgap): drop them with its fix.
/// (the other 28 entries of the earlier list were resolved: 17 time-grid / edge artefacts by the
/// bounded tube of [`current_err`], 8 LTspice Laplace columns by [`exact`], 3 near-constant
/// columns by its `RELTOL`.)
const KNOWN_CURRENT_DIFFS: &[(&str, &str, f64)] = &[
    ("src_startup_sub", "i(r2)", 1.5e3), // 9.99e2 at 0
    ("src_startup_sub", "i(r3)", 1.5e3), // 9.99e2 at 0
];

/// Two-terminal kinds and sources: R, C, L, D, ideal D, I, B, E/G (Laplace), S/W, charge C.
/// Error relative to the LTspice column's peak-to-peak span (LTspice's raw is modified-trap
/// smoothed, fastspice's raw too; time grids differ, so edges limit the agreement).
#[test]
fn device_currents_match_ltspice_fixtures() {
    let decks = [
        "d_tran",
        "id_tran",
        "k1_e2e_id",
        "k1_e2e_sw",
        "k1_e2e_lap",
        "lap_tran",
        "cs_tran",
        "ps_tran",
        "sw_tran",
        "cq_ext",
        "cq_isrc",
        "cq_m",
        "cq_ltec",
        "cq_lteq",
        "cq_rser",
        "cq_ic",
        "cq_icu",
        "lf_ext",
        "src_startup",
        "src_startup_sub",
        "m1_tran",
        "vd_tran_gate",
        "l_ic",
        "icur_kinds",
        "icur_bexpr",
        "tl_match",
        "tl_open",
        "tl_cascade",
    ];
    let rows = survey(&decks);
    if rows.is_empty() {
        eprintln!("skip: decks not present");
        return;
    }
    let mut bad = Vec::new();
    let mut checked = 0;
    let mut used = std::collections::BTreeSet::new();
    for r in &rows {
        eprintln!(
            "{:14} {:12} {} (deck reference {:.2e})",
            r.deck,
            r.col,
            if r.have {
                format!("{:.2e} at {:e}", r.err, r.t)
            } else {
                "MISSING".into()
            },
            r.reference
        );
        // MOSFET terminal currents Id, Ig, Ib, Is are all compared, incl. the core-owned overlap
        // capacitances (`Group::probe_caps`)
        checked += 1;
        // 2 % of the span, or the pinned bound of a known, listed difference. (Until a later fix
        // the bound was max(2e-2, 2 * deck reference), where the reference -- the worst voltage
        // column of the same run, never asserted and ill-conditioned for near-constant columns
        // (1.3e12 on src_startup_sub) -- reached ~1 on 6 decks and made their check vacuous.)
        let known = KNOWN_CURRENT_DIFFS
            .iter()
            .find(|k| k.0 == r.deck && k.1 == r.col);
        if let Some(k) = known {
            used.insert((k.0, k.1));
        }
        let tol = if has_exact(&r.deck, &r.col) {
            EXACT_TOL
        } else {
            known.map_or(2e-2, |k| k.2)
        };
        if !r.have || r.err.is_nan() || r.err >= tol {
            bad.push(format!(
                "{} {}: {:e} at {:e} (have {}, tol {tol:e})",
                r.deck, r.col, r.err, r.t, r.have
            ));
        }
    }
    assert!(checked >= 60, "only {checked} current columns compared");
    for k in KNOWN_CURRENT_DIFFS {
        if !used.contains(&(k.0, k.1)) {
            bad.push(format!(
                "{} {}: listed in KNOWN_CURRENT_DIFFS but not compared",
                k.0, k.1
            ));
        }
    }
    assert!(
        bad.is_empty(),
        "currents off or missing:\n{}",
        bad.join("\n")
    );
}

/// `I(dev)` read by B sources (icur_bexpr): `BR r_r 0 V=I(R1)*1k` etc. for R, C, D, S, W,
/// B `I=`, B `R=`, G, F, I, plus an implicit loop `BL lim 0 I=limit(20m-0.5*I(R13),0,40m)`.
/// LTspice gives the expression the probe's value and sign (`I(S1)` from the second terminal
/// to the first); fastspice reads them through series sense sources (fs-front).
#[test]
fn b_sources_read_device_currents() {
    let (Some(plots), Some(lt)) = (try_run("icur_bexpr"), fixture("icur_bexpr")) else {
        eprintln!("skip: deck not present");
        return;
    };
    let p = &plots[0];
    // LTspice reads I(R13) without a Jacobian entry (fixed-point iteration): its OP of the
    // loop stops within its tolerance (v(lim) 3e-4 V off at t = 0) and settles later
    let lt = (
        lt.0,
        lt.1.into_iter().filter(|r| r[0] > 0.0).collect::<Vec<_>>(),
    );
    assert!(!thinned_into_triples("icur_bexpr"));
    let mut worst = 0.0f64;
    for col in
        lt.0.iter()
            .filter(|n| n.starts_with("v(r_") || *n == "v(lim)")
    {
        // not thinned: the t > 0 filter above keeps neighbours adjacent
        let (e, t) = current_err(p, &lt, col, false);
        eprintln!("{col:10} {e:.2e} at {t:e}");
        assert!(e < 2e-2, "{col}: {e:e} at {t:e}");
        worst = fs_testkit::nan_max(worst, e);
    }
    // the loop's fixed point: i = 20m - i/2
    let lim = real(p, "v(lim)");
    let i = (5.0 - lim[lim.len() - 1]) / 100.0;
    assert!((i - 0.04 / 3.0).abs() < 1e-9, "I(R13) = {i:e}");
    eprintln!("worst {worst:e}");
}

/// The synthesized `L1#rpar` resistor is the only resistor of the deck, so
/// no other saved probe shares its group; its current must still enter `I(L1)` (the group's
/// probes used to be evaluated only for direct saves, leaving the `Sum` term at 0:
/// `|I(L1) - I(V2)|` was 1.85e-3 at 1.1 A peak). KCL through the ammeter V2 is exact up to
/// rounding.
#[test]
fn whole_element_current_lone_synthesized_rpar() {
    let deck = "* L with Rpar, no other resistor\nV1 a 0 SINE(0 1 10k)\nV2 a a1 0\n\
                L1 a1 b 10u Rpar=900\nC1 b 0 10u\n.tran 0.2m\n.options plotwinsize=0\n.end\n";
    let Some(r) = run_deck_with("lpar_cur", &["--raw-double"], |_| deck.to_string()) else {
        return;
    };
    let p = &r.plots[0];
    let (a, b) = (real(p, "i(l1)"), real(p, "i(v2)"));
    let peak = b.iter().fold(0.0f64, |m, x| fs_spec::fmax(m, x.abs()));
    let d = a.iter().zip(b).fold(0.0f64, |m, (x, y)| {
        let e = (x - y).abs();
        if e > m || e.is_nan() { e } else { m }
    });
    assert!(peak > 0.1, "i(v2) peak {peak:e}");
    assert!(
        d <= 1e-9 * peak,
        "i(l1) vs i(v2): max diff {d:e} at peak {peak:e}"
    );
}

/// `I(L)`/`I(C)` of an element with `Rpar=`/`Cpar=` is the whole
/// element's current, the parallel parasitics included (fs-core plan
/// `whole_element_currents`). LTspice 17.2.4 on tests/decks/devprobe/lpar_cur.net
/// `MAX(abs(I(Lx)-I(Vammeter)))` 3.64e-13 (coupled L1, Rpar+Cpar), 3.13e-13 (L3,
/// Rpar+Cpar), 2.22e-13 (C4, Rser+Rpar+Cpar), 3.80e-13 (C5, Rpar), at peak currents 0.69 /
/// 0.64 / 2.68 / 2.83 A; `I(L3)` = `I(V3)` = 0.172267 and `I(C5)` = `I(V5)` = 0.0487789 at 2 us.
/// Before: the element's own branch only (|I(L1) - I(V2)| = 50 mA at the Cpar edge spikes).
#[test]
fn whole_element_current_with_parasitics() {
    let Some(r) = run_deck("lpar_cur", &["--raw-double"]) else {
        return;
    };
    let p = &r.plots[0];
    for (el, am) in [
        ("i(l1)", "i(v2)"),
        ("i(l3)", "i(v3)"),
        ("i(c4)", "i(v4)"),
        ("i(c5)", "i(v5)"),
    ] {
        let (a, b) = (real(p, el), real(p, am));
        let peak = b.iter().fold(0.0f64, |m, x| fs_spec::fmax(m, x.abs()));
        // a NaN difference must fail: fold with `>` keeps it
        let d = a.iter().zip(b).fold(0.0f64, |m, (x, y)| {
            let e = (x - y).abs();
            if e > m || e.is_nan() { e } else { m }
        });
        assert!(peak > 0.1, "{am} peak {peak:e}");
        assert!(
            d <= 1e-9 * peak,
            "{el} vs {am}: max diff {d:e} at peak {peak:e}"
        );
    }
}

/// A B source's `.op`/`.dc` current is its value at the printed solution, as
/// LTspice 17.2.4 reports it (bitwise f(V(x)) at all 836 points of the `.dc` probes
/// and kclop stepped `.op`), not the last Newton load's one iterate
/// earlier: tests/decks/core/k_dir81.net printed I(B1) 9.02099 for I(R1) 8.97254 (KCL off by
/// 0.048 A, 0.54 %; the last load sat 6.8e-5 V above the returned V(x), dI/dV ~ 700 A/V).
/// LTspice prints 8.97254; fastspice's returned V(x) lies 1.8e-7 V from the root (its Newton
/// stops one step earlier than LTspice's gmin-stepping path), so f(V(x)) = 8.97267: KCL
/// holds to the Newton tolerance (1.4e-5 relative), the LTspice value to 2e-5 relative.
#[test]
fn b_source_op_current_at_the_solution() {
    let text = std::fs::read_to_string(root().join("tests/decks/core/k_dir81.net")).unwrap();
    let r = try_run_text("k_dir81", &text, &["--raw-double"]).unwrap_or_else(|e| panic!("{e}"));
    let p = &r.plots[0];
    let (vx, ib, ir) = (real(p, "v(x)")[0], real(p, "i(b1)")[0], real(p, "i(r1)")[0]);
    eprintln!("V(x) {vx:.17e} I(B1) {ib:.17e} I(R1) {ir:.17e}");
    let f = fs_libm::powi(vx, 81);
    assert!((ib - f).abs() <= 1e-12 * f, "I(B1) {ib:e} vs f(V(x)) {f:e}");
    assert!(
        (ib - ir).abs() <= 1e-4 * ir,
        "KCL at x: I(B1) {ib:e} I(R1) {ir:e}"
    );
    assert!(
        (ib - 8.97254).abs() <= 2e-5 * 8.97254,
        "LTspice 8.97254, I(B1) {ib:e}"
    );
}

/// The same on every `.dc` point, `I=` and `R=` forms (the probe's sweep, where
/// the last load trails the returned point; LTspice: I(B1) = V(x)**21 bitwise at all 391
/// points while its KCL residual at x reaches 2.8e-3).
#[test]
fn b_source_dc_current_at_the_solution() {
    let text = "* .dc B-source current at the solution\nV1 vs 0 1\nR1 vs x 1\n\
                B1 x 0 I=V(x)**21\nR2 vs y 1\nB2 y 0 R=1/(1+V(y)**9)\n\
                .dc V1 0.5 20 0.05\n.end\n";
    let r = try_run_text("b_kcl_dc", text, &["--raw-double"]).unwrap_or_else(|e| panic!("{e}"));
    let p = &r.plots[0];
    let (vx, ib) = (real(p, "v(x)"), real(p, "i(b1)"));
    let (vy, ib2) = (real(p, "v(y)"), real(p, "i(b2)"));
    assert!(vx.len() > 300, "{} points", vx.len());
    let mut worst = (0.0f64, 0.0f64);
    for k in 0..vx.len() {
        let f = fs_libm::powi(vx[k], 21);
        let e1 = (ib[k] - f).abs() / fs_spec::fmax(f.abs(), 1e-12);
        let g = vy[k] * (1.0 + fs_libm::powi(vy[k], 9));
        let e2 = (ib2[k] - g).abs() / fs_spec::fmax(g.abs(), 1e-12);
        worst = (
            fs_testkit::nan_max(worst.0, e1),
            fs_testkit::nan_max(worst.1, e2),
        );
    }
    eprintln!("worst relative I(B1) {:e} I(B2) {:e}", worst.0, worst.1);
    assert!(worst.0 <= 1e-12 && worst.1 <= 1e-12, "{worst:?}");
}

/// A `.op`/`.dc` device current is its value at the printed solution, as
/// LTspice 17.2.4 reports it (the device law at the final point), not the last Newton load's
/// one iterate earlier. Probes tests/decks/core/opcur_*.net: one device from `x` to ground
/// behind `R1` (LTspice 17.2.4 raws on an Apple M4 Mac, V(x) equal to 2e-16 on the `.op`
/// decks). `.op`: the device current against LTspice's to 1e-12 relative.
fn op_current_at_lt(deck: &str, probe: &str, lt: f64) {
    let text =
        std::fs::read_to_string(root().join(format!("tests/decks/core/{deck}.net"))).unwrap();
    let r = try_run_text(deck, &text, &["--raw-double"]).unwrap_or_else(|e| panic!("{e}"));
    let i = real(&r.plots[0], probe)[0];
    eprintln!("{deck} {probe} {i:.17e} LTspice {lt:.17e}");
    assert!(
        (i - lt).abs() <= 1e-12 * lt.abs(),
        "{deck}: {probe} {i:e}, LTspice {lt:e}"
    );
}

/// KCL at `x` on every point (`I(R1)` = `sign * probe` (+ `I(R2)` for the CSW deck,
/// whose control branch also leaves `x`)) to 1e-4 relative (floor 1 mA); the converged
/// Newton residual stays below 2.2e-5 on these decks.
fn dc_kcl(deck: &str, probe: &str, sign: f64) {
    let text =
        std::fs::read_to_string(root().join(format!("tests/decks/core/{deck}.net"))).unwrap();
    let r = try_run_text(deck, &text, &["--raw-double"]).unwrap_or_else(|e| panic!("{e}"));
    let p = &r.plots[0];
    let (ir, id) = (real(p, "i(r1)"), real(p, probe));
    let zeros = vec![0.0; ir.len()];
    let i2: &[f64] = if deck.starts_with("opcur_csw") {
        real(p, "i(r2)")
    } else {
        &zeros
    };
    let mut worst = 0.0f64;
    for k in 0..ir.len() {
        let e = (ir[k] - (sign * id[k] + i2[k])).abs() / fs_spec::fmax(ir[k].abs(), 1e-3);
        worst = fs_testkit::nan_max(worst, e);
    }
    eprintln!("{deck}: {} points, worst KCL {worst:e}", ir.len());
    assert!(worst <= 1e-4, "{deck}: KCL off by {worst:e} relative");
}

/// ideal diode (`D` with Ron/Roff/Vfwd): the last load's `.op` value was 4.1e-5
/// (epsilon) and 4.8e-6 (Ilimit) relative off LTspice's at the same V(x); the `.dc` sweep broke
/// KCL by 8.0e-4 relative (now 1.6e-7).
#[test]
fn ideal_diode_current_at_the_solution() {
    op_current_at_lt("opcur_id_op", "i(d1)", 1.9575571966310115);
    op_current_at_lt("opcur_idl_op", "i(d1)", 1.9541926367192404);
    dc_kcl("opcur_id_dc", "i(d1)", 1.0);
}

/// ideal-diode knee (tests/decks/core/idiode_knee.net, public): Newton jumps out of the
/// linear branch to eps/2 on the quadratic knee; the CONVFAIL tolerance scaled with that previous
/// load's 84 A current and passed the next halving, V(x) 0.842603 (2.5e-4 V off) with `I(D1)`
/// 6.25e-3 A against `I(R1)` 8.4e-10 A. Now V(x) is the solution (analytic 0.8428531685830)
/// to 1e-9 V and `I(D1)` = `I(R1)` to 1e-6 relative.
#[test]
fn ideal_diode_knee_converges() {
    let deck = "idiode_knee";
    let text =
        std::fs::read_to_string(root().join(format!("tests/decks/core/{deck}.net"))).unwrap();
    let r = try_run_text(deck, &text, &["--raw-double"]).unwrap_or_else(|e| panic!("{e}"));
    let p = &r.plots[0];
    let (vx, id, ir) = (real(p, "v(x)")[0], real(p, "i(d1)")[0], real(p, "i(r1)")[0]);
    eprintln!("{deck}: V(x) {vx:.12} I(D1) {id:e} I(R1) {ir:e}");
    assert!((vx - 0.842_853_168_583).abs() <= 1e-9, "V(x) {vx}");
    assert!(
        (id - ir).abs() <= 1e-6 * ir.abs(),
        "I(D1) {id:e} I(R1) {ir:e}"
    );
}

/// Analytic root of the probes: `V(k)` with `Ilimit*tanh(gon*(Va - V)/Ilimit) +
/// (gmin/1000)*(Va - V) = V/R7` (bisection).
fn ilimit_root(va: f64) -> f64 {
    let (l, g, r, gp) = (4e-6, 1e3, 268e3, 1e-15);
    let f = |v: f64| l * fs_libm::tanh(g * (va - v) / l) + gp * (va - v) - v / r;
    let (mut lo, mut hi) = (0.0, va);
    for _ in 0..200 {
        let m = 0.5 * (lo + hi);
        if f(m) > 0.0 { lo = m } else { hi = m }
    }
    lo
}

/// (7464d2f6, ADP5076 D12; public probe tests/decks/devprobe/idiode_ilim_op.net): an
/// ideal diode with `Ilimit` whose load current is the limit sits on the saturated tanh, where
/// the slope underflows to 0: the flat tangent overshot into the off branch and back (a Newton
/// 2-cycle), so direct Newton failed and only gmin stepping found the point. With the
/// saturation limiter (idealdiode SPEC 3) direct Newton converges; V(k) is the root.
#[test]
fn ideal_diode_limit_op_direct_newton() {
    let (Some(run), Some(lt)) = (
        run_deck("idiode_ilim_op", &["--raw-double"]),
        fixture("idiode_ilim_op"),
    ) else {
        eprintln!("skip: decks not present");
        return;
    };
    let vk = real(&run.plots[0], "v(k)")[0];
    let j = lt.0.iter().position(|n| n == "v(k)").unwrap();
    let (root, ltv) = (ilimit_root(1.071996), lt.1[0][j]);
    eprintln!("V(k) {vk:.15} root {root:.15} LTspice {ltv:.9}");
    assert!(
        run.log
            .contains("Direct Newton iteration for .op point succeeded"),
        "{}",
        run.log
    );
    assert!((vk - root).abs() <= 1e-8, "V(k) {vk} root {root}");
    // LTspice's raw is float: 1.2e-7 resolution at 1.07 V
    assert!((vk - ltv).abs() <= 2e-7, "V(k) {vk} LTspice {ltv}");
}

/// transient (public probe tests/decks/devprobe/idiode_ilim_tran.net): the anode steps
/// onto the current limit and holds. Before the limiter the 2-cycle failed Newton at every
/// step size down to the G6 Def Con raises (8516 rejections, 22 raises); now 295 / 1. V(k) on
/// the hold is the root and LTspice's.
#[test]
fn ideal_diode_limit_tran_converges() {
    let (Some(run), Some(lt)) = (
        run_deck("idiode_ilim_tran", &["--raw-double", "--stats"]),
        fixture("idiode_ilim_tran"),
    ) else {
        eprintln!("skip: decks not present");
        return;
    };
    let rej: u64 = run
        .stderr
        .split("rejected ")
        .nth(1)
        .and_then(|s| s.split_whitespace().next())
        .and_then(|s| s.parse().ok())
        .unwrap_or_else(|| panic!("no --stats line: {}", run.stderr));
    let raises = run.log.matches("Heightened Def Con").count();
    eprintln!("rejected {rej}, Def Con raises {raises}");
    assert!(
        rej < 1000 && raises <= 2,
        "rejected {rej}, Def Con raises {raises}"
    );
    // The limiter's own fire counter (statistics only) reaches deck.stats.json
    let fires: u64 = run
        .stats
        .split("\"id_limit_fires\": ")
        .nth(1)
        .and_then(|s| s.split(|c: char| !c.is_ascii_digit()).next())
        .and_then(|s| s.parse().ok())
        .unwrap_or_else(|| panic!("no id_limit_fires: {}", run.stats));
    eprintln!("id_limit_fires {fires}");
    assert!(fires > 0);
    let p = &run.plots[0];
    let (t, vk) = (real(p, "time"), real(p, "v(k)"));
    let root = ilimit_root(1.071996);
    let (jt, jk) = (
        lt.0.iter().position(|n| n == "time").unwrap(),
        lt.0.iter().position(|n| n == "v(k)").unwrap(),
    );
    let mut n = 0;
    for (ti, vi) in t.iter().zip(vk) {
        if *ti >= 2e-6 {
            assert!((vi - root).abs() <= 1e-6, "t {ti:e}: V(k) {vi} root {root}");
            n += 1;
        }
    }
    assert!(n > 10, "{n} points on the hold");
    for r in lt.1.iter().filter(|r| r[jt] >= 2e-6) {
        assert!(
            (r[jk] - root).abs() <= 2e-7,
            "LTspice t {:e}: V(k) {}",
            r[jt],
            r[jk]
        );
    }
}

/// (public probe tests/decks/devprobe/idiode_ilim_tran.net): D1 and R7 are in series, so
/// every transient row has I(D1) == I(R7), as LTspice 17.2.4 writes them. The rows used to carry
/// the last Newton load's diode current: on the saturated limit it was up to 7.0e-4 relative
/// stale (t = 1.01u breakpoint corner: 3.99720e-6 vs LTspice 3.99998e-6), on 31 rows in all.
/// No row time is written twice either.
#[test]
fn ideal_diode_tran_current_at_the_solution() {
    let (Some(run), Some(lt)) = (
        run_deck("idiode_ilim_tran", &["--raw-double"]),
        fixture("idiode_ilim_tran"),
    ) else {
        eprintln!("skip: decks not present");
        return;
    };
    let p = &run.plots[0];
    let (t, id, ir) = (real(p, "time"), real(p, "i(d1)"), real(p, "i(r7)"));
    assert!(
        t.windows(2).all(|w| w[1] > w[0]),
        "row times not strictly increasing"
    );
    let mut worst = 0.0f64;
    for k in 0..t.len() {
        // series pair: the same current up to Newton's residual (rows whose last load sat at
        // `x` report the law there: <= 1.9e-8 relative, below LTspice's float32 resolution of
        // 6e-8; 1e-21 A floor for the off rows, where both are ~1e-16 A)
        let d = (id[k] - ir[k]).abs();
        assert!(
            d <= 5e-8 * ir[k].abs() + 1e-21,
            "t {:e}: I(D1) {:e} I(R7) {:e}",
            t[k],
            id[k],
            ir[k]
        );
        let r = d / if ir[k].abs() > 1e-12 {
            ir[k].abs()
        } else {
            1e-12
        };
        if r > worst {
            worst = r;
        }
    }
    eprintln!("worst |I(D1)-I(R7)| rel {worst:e}");
    // the breakpoint corner against LTspice (the fixture's rows lie on fs breakpoint rows)
    let (jt, jd) = (
        lt.0.iter().position(|n| n == "time").unwrap(),
        lt.0.iter().position(|n| n == "i(d1)").unwrap(),
    );
    let at = |x: f64| (x - 1.01e-6).abs() <= 1e-15;
    let r =
        lt.1.iter()
            .find(|r| at(r[jt]))
            .expect("LTspice row t=1.01u");
    let k = t.iter().position(|&x| at(x)).expect("fs row t=1.01u");
    assert!(
        ((id[k] - r[jd]) / r[jd]).abs() <= 1e-6,
        "t=1.01u: I(D1) {:e} LTspice {:e}",
        id[k],
        r[jd]
    );
}

/// VDMOS: the last load's `.op` `Id` was 0.054 A (5.4e-4 relative) off LTspice's at the
/// same V(x); the `.dc` sweep broke KCL by 2.3e-4 relative (now 1.3e-8).
#[test]
fn vdmos_current_at_the_solution() {
    op_current_at_lt("opcur_vd_op", "id(m1)", 98.70010529545937);
    dc_kcl("opcur_vd_dc", "id(m1)", 1.0);
}

/// BSIM3 (level 8): the last load's `.op` `Id` was 4.2e-7 relative off LTspice's at the
/// same V(x) (now 6e-16).
#[test]
fn bsim3_current_at_the_solution() {
    op_current_at_lt("opcur_b3_op", "id(m1)", 1.1055476070689851);
}

/// smooth switches (SW `Vh < 0`, VSWITCH, CSW): the last load's conductance broke KCL by
/// up to 6.3e-3 (SW), 5.2e-3 (VSWITCH), 2.5e-3 (CSW) relative on the `.dc` sweeps and 1.1e-3
/// on the SW `.op` (now <= 2.2e-5). LTspice's `I(S1)` flows into the second terminal.
#[test]
fn smooth_switch_current_at_the_solution() {
    dc_kcl("opcur_sw_op", "i(s1)", -1.0);
    dc_kcl("opcur_sw_dc", "i(s1)", -1.0);
    dc_kcl("opcur_psw_dc", "i(s1)", -1.0);
    dc_kcl("opcur_csw_dc", "i(w1)", 1.0);
}

//! Stateful B-source functions end to end: `fastspice -b` on the
//! probes `tests/decks/front/fe2/sdt/*.net` against LTspice 17.2.4
//! (`tests/fixtures/ltspice/front/fe2/sdt/`): `ddt`, `sdt`/`idt` (ic, reset), `delay`/`absdelay`
//! (constant and node-driven delays, the `td/20` step bound), lazy evaluation in `if()` arms,
//! E/G `VALUE=`, subcircuits and `.step`. Skips when the decks are not present.
//!
//! Comparisons are at LTspice's time points (ours interpolated linearly), relative to the
//! column's span; every tolerance states what it absorbs. Two LTspice artifacts recur
//! ("stateful functions"): with its default tolerances LTspice often reports `idt` one
//! step late (a Newton-tolerance effect: `idt_ic` vs `lag_ic_tight`), and its delay history
//! lookup leaves linear interpolation on some windows (after ~512 and ~1016 stored points,
//! `dl_cos`; while a variable delay starts, `dl_var`). Our time points differ from LTspice's
//! (first steps, PULSE corners), so windows around source corners are excluded.

use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::Command;

use fs_out::plot::{Column, Plot};
use fs_out::raw::{RawFile, read_raw};

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

const DECKS: &str = "tests/decks/front/fe2/sdt";
const FIX: &str = "tests/fixtures/ltspice/front/fe2/sdt";

struct Run {
    code: i32,
    stderr: String,
    raw: Option<RawFile>,
}

fn run(name: &str) -> Option<Run> {
    run_args(name, &[])
}

fn run_args(name: &str, args: &[&str]) -> Option<Run> {
    let src = root().join(DECKS);
    if !fs_spec::test_input(&src.join(format!("{name}.net"))) {
        return None;
    }
    // unique per call: tests run the same deck concurrently
    static SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let k = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("fs-e2e-sdt-{name}-{}-{k}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    std::fs::copy(src.join(format!("{name}.net")), &deck).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .args(args)
        .arg(&deck)
        .output_timeout()
        .expect("spawn fastspice");
    let raw = std::fs::read(deck.with_extension("raw"))
        .ok()
        .map(|b| read_raw(&b).expect("our raw readable"));
    std::fs::remove_dir_all(&dir).ok();
    Some(Run {
        code: out.status.code().unwrap_or(-1),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        raw,
    })
}

fn lt_raw(name: &str) -> RawFile {
    let p = root().join(format!("{FIX}/{name}.raw"));
    read_raw(&std::fs::read(&p).unwrap_or_else(|_| panic!("{}", p.display()))).expect("LTspice raw")
}

fn real<'a>(p: &'a Plot, col: &str) -> &'a [f64] {
    match p.column(col) {
        Some(Column::Real(v)) => v,
        _ => panic!("no real column {col}; have {:?}", p.names),
    }
}

/// Which LTspice rows a comparison uses.
#[derive(Clone, Copy)]
struct Win<'a> {
    /// From this time on.
    from: f64,
    /// Only LTspice rows below this index (its delay-history artifact from row 512 on).
    max_row: usize,
    /// Excluded `(time, half width)` windows (source corners, resets).
    excl: &'a [(f64, f64)],
}

const ALL: Win = Win {
    from: 0.0,
    max_row: usize::MAX,
    excl: &[],
};

/// Worst |ours - LTspice| at LTspice's rows of `w` (ours interpolated), relative to LTspice's
/// span of the column over those rows.
fn err(ours: &Plot, lt: &Plot, col: &str, w: Win) -> f64 {
    let (xs, ys) = (ours.x(), real(ours, col));
    let (lx, ly) = (lt.x(), real(lt, col));
    let rows: Vec<usize> = (0..lx.len())
        .filter(|&i| {
            lx[i] >= w.from && i < w.max_row && w.excl.iter().all(|&(t, d)| (lx[i] - t).abs() > d)
        })
        .collect();
    assert!(rows.len() > 20, "{col}: only {} rows compared", rows.len());
    let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
    for &i in &rows {
        lo = fs_spec::fmin(lo, ly[i]);
        hi = fs_spec::fmax(hi, ly[i]);
    }
    let span = fs_spec::fmax(hi - lo, 1e-3 * fs_spec::fmax(hi.abs(), lo.abs())) + 1e-15;
    let mut worst = 0.0f64;
    for &i in &rows {
        let t = lx[i];
        let k = xs.partition_point(|&x| x < t).clamp(1, xs.len() - 1);
        let (x0, x1) = (xs[k - 1], xs[k]);
        let v = if x1 > x0 {
            ys[k - 1] + (ys[k] - ys[k - 1]) * (t - x0) / (x1 - x0)
        } else {
            ys[k]
        };
        worst = fs_testkit::nan_max(worst, (v - ly[i]).abs() / span);
    }
    worst
}

/// Compare columns of a transient deck; returns false when the deck is absent.
fn check(name: &str, cols: &[&str], w: Win, tol: f64) -> bool {
    let Some(r) = run(name) else {
        return false;
    };
    assert_eq!(r.code, 0, "{name}: {}", r.stderr);
    let ours = r.raw.expect("our raw");
    let lt = lt_raw(name);
    assert_eq!(ours.plots.len(), lt.plots.len(), "{name}: step count");
    for (po, pl) in ours.plots.iter().zip(&lt.plots) {
        for c in cols {
            let e = err(po, pl, c, w);
            assert!(e <= tol, "{name} {c}: {e:.3e} > {tol:.1e}");
            eprintln!("{name} {c}: {e:.3e} (tol {tol:.1e})");
        }
    }
    true
}

/// Operating points: `idt` = its `ic` (0 without), `ddt` = 0, `delay` = its argument (0 for a
/// variable `td <= 0`, `delay_variable_td_op_value_matches_ltspice`).
#[test]
fn operating_points_match_ltspice() {
    for (name, cols) in [
        ("idt_op", &["v(y)", "v(z)"][..]),
        ("ddt_op", &["v(y)", "v(z)"][..]),
        ("dl_op", &["v(y)"][..]),
    ] {
        let Some(r) = run(name) else { return };
        assert_eq!(r.code, 0, "{name}: {}", r.stderr);
        let ours = r.raw.expect("our raw");
        let lt = lt_raw(name);
        for c in cols {
            let (a, b) = (real(&ours.plots[0], c)[0], real(&lt.plots[0], c)[0]);
            assert!(
                (a - b).abs() <= 1e-12 * fs_spec::fmax(b.abs(), 1.0),
                "{name} {c}: {a} vs {b}"
            );
        }
    }
}

/// `idt` is the trapezoid over the accepted points whatever the method, implicit, from the
/// first time point on. Integrands that LTspice resolves tightly (time inside the expression,
/// tight tolerances, gear): within 2e-5 of the span, the size of our first step (LTspice's
/// first step is 1e-5 maxstep, ours 1e-2 maxstep: `idt` skips the first step in both;
/// F2). Default tolerances: LTspice reports some rows one step late; tolerance 3.1e-3, one
/// step of the integrand (`maxstep * max|x| / span`: 9.8e-7 * 1 / 3.2e-4 for the integral of a
/// unit sine).
#[test]
fn idt_matches_ltspice() {
    let w = Win { from: 2e-5, ..ALL };
    for name in [
        "idt_t2",
        "idt_node_t2",
        "gr_idt_t2",
        "lte_idt_t3",
        "lag_ic_tight",
    ] {
        if !check(name, &["v(y)"], w, 2e-5) {
            return;
        }
    }
    check("first_gear", &["v(y)", "v(z)"], w, 2e-5);
    check("lag_self_tight", &["v(y)"], w, 2e-4);
    for name in [
        "idt_one",
        "idt_ic",
        "idt_ic_node",
        "sdt_one",
        "sdt_ic",
        "idt_sin",
        "lag_self",
    ] {
        check(name, &["v(y)"], w, 3.1e-3);
    }
    check("use_e", &["v(y)"], w, 3.1e-3);
    check("use_sub", &["v(y)", "v(z)"], w, 3.1e-3);
    // a PULSE step as integrand: corner at 0.3 ms
    let ex = [(3e-4, 2e-6)];
    check(
        "idt_step",
        &["v(y)"],
        Win {
            from: 2e-5,
            excl: &ex,
            ..ALL
        },
        3.1e-3,
    );
    // the current of a B I= source
    check("use_i", &["v(y)"], w, 3.1e-3);
}

/// `idt(x, ic, reset)` = `sdt`: `ic` while reset > 0.5 (at the OP too), restarting from `ic`.
/// Windows of 3 us around the reset edges excluded (our points there differ).
#[test]
fn idt_reset_matches_ltspice() {
    let ex = [(3e-4, 3e-6), (4e-4, 3e-6)];
    let w = Win {
        from: 2e-5,
        excl: &ex,
        ..ALL
    };
    for name in ["idt_rst", "sdt_rst"] {
        if !check(name, &["v(y)"], w, 3.1e-3) {
            return;
        }
    }
    check(
        "idt_rst_op",
        &["v(y)"],
        Win {
            from: 2e-5,
            excl: &ex[..1],
            ..ALL
        },
        3.1e-3,
    );
    let ex = [(5e-4, 3e-6)];
    check(
        "idt_rst_lvl",
        &["v(y)"],
        Win {
            from: 2e-5,
            excl: &ex,
            ..ALL
        },
        3.1e-3,
    );
}

/// `ddt` is the backward difference over the accepted points whatever the method, implicit.
/// From 20 us on (LTspice's first steps are 1e-5 maxstep), without LTspice's last rows (its
/// last steps differ from ours). A backward difference changes with the step by `x''*dh/2`;
/// where both grids step at maxstep the decks agree to 1e-6 of the span, elsewhere the step
/// differences give up to `x''*maxstep/2 / span` (2.4e-4 for `ddt(1e6*t^2)`): tolerance 3e-4.
#[test]
fn ddt_matches_ltspice() {
    let w = Win {
        from: 2e-5,
        max_row: 1036,
        excl: &[],
    };
    for name in ["ddt_t2", "ddt_t3", "ddt_node_t3", "gr_ddt_t3", "first_gear"] {
        let col = if name == "first_gear" { "v(w)" } else { "v(y)" };
        if !check(name, &[col], w, 3e-4) {
            return;
        }
    }
    for name in ["ddt_sin", "lte_ddt", "use_g", "lag_ddt_drv", "ddt_time"] {
        check(name, &["v(y)"], w, 2e-6);
    }
}

/// `delay`/`absdelay`: linear interpolation of the stored history at `t - td`, `x(0)` before,
/// the step bound `td/20`; the third argument changes nothing. LTspice rows below 500 (its
/// history artifact starts at row 512); 2e-5 of the span absorbs the interpolation on two
/// different time grids (`x''*h^2/8`). Point counts within 4 % of LTspice's (the step bound).
#[test]
fn delay_matches_ltspice() {
    let w = Win {
        from: 2e-5,
        max_row: 500,
        excl: &[],
    };
    for name in [
        "dl_cos",
        "adl_cos",
        "dl_tmax",
        "dl_varc",
        "dlz_tmaxs",
        "dlz_big",
        "dlz_g",
        "dlh_10u",
        "dlh_abs",
        "dlh_tmax",
        "dlh_var",
        "dlh_pexp",
        "dlh_e",
        "dlh_two",
        "dlh_const",
        "dlh_time",
        "dlz_fb",
        "dl_small",
    ] {
        if !check(name, &["v(y)"], w, 2e-5) {
            return;
        }
    }
    check("dlz_sub", &["v(y)", "v(z)"], w, 2e-5);
    // steps of td/20 = 1.65 us and 5 us: each grid interpolates the cosine to x''*h^2/8 of
    // the span (6e-5 for 5 us; the input column itself differs by that much)
    for name in ["dlh_33u", "dlh_100u"] {
        check(name, &["v(y)"], w, 2e-4);
    }
    // a ramp and a sine after x(0): the kink at td excluded
    for name in ["dl_ramp", "lte_dl"] {
        check(
            name,
            &["v(y)"],
            Win {
                excl: &[(1e-4, 2e-6)],
                ..w
            },
            2e-5,
        );
    }
    // a variable delay: ours samples td at the previous point (LTspice's step bound uses the
    // one before): td ramps by 0.03 s/s, 6e-8 s per 2 us step, x' * that = 1.9e-4 of the span
    check("dlh_varr", &["v(y)"], w, 3e-4);
    // td = 10u*(2 + cos): td moves by up to 0.063*h per step, x' * that = 1.9e-4 of the span
    check("dlz_selfvar", &["v(y)"], w, 3e-4);
    // the step bound: point counts
    for name in ["dlh_10u", "dlh_33u", "dlh_100u", "dlh_varr", "dl_small"] {
        let ours = run(name).unwrap().raw.unwrap();
        let (a, b) = (
            ours.plots[0].npoints() as f64,
            lt_raw(name).plots[0].npoints() as f64,
        );
        assert!(
            (a / b - 1.0).abs() < 0.04,
            "{name}: {a} points vs LTspice {b}"
        );
    }
}

/// The OP value of `delay(x, td)` with a variable `td`: `x` for `td > 0`, 0 for `td <= 0`
/// (LTspice writes it as the t = 0 row; dlz_zerov td = V(z) = 0, dlz_negv td = -10 us; dl_varc,
/// dlz_selfvar td > 0). (Later rows of dlz_*: `td <= h` reads the last stored point,
/// LTspice about two points back.)
#[test]
fn delay_variable_td_op_value_matches_ltspice() {
    for name in ["dlz_zerov", "dlz_negv", "dl_varc", "dlz_selfvar"] {
        let Some(r) = run(name) else { return };
        assert_eq!(r.code, 0, "{name}: {}", r.stderr);
        let raw = r.raw.as_ref().expect("raw");
        let lt = lt_raw(name);
        let (o, l) = (raw.plots.last().unwrap(), lt.plots.last().unwrap());
        for c in ["v(y)", "i(b1)"] {
            let (a, b) = (real(o, c)[0], real(l, c)[0]);
            assert!(
                (a - b).abs() <= 1e-12,
                "{name} {c} at t = 0: ours {a} LTspice {b}"
            );
        }
    }
}

/// `delay` of a pulse train (the corpus' logic use): the delayed edges cross 0.5 within 100 ns
/// of LTspice's (td = 3 us, edges 10 ns; no breakpoints at delayed corners, so a delayed edge
/// falls inside one output step of td/20 = 150 ns in both and its crossing is located only to
/// that grid; ours are exactly 3 us after the input's, LTspice's within 42 ns of that).
#[test]
fn delay_edges_match_ltspice() {
    let Some(r) = run("dlz_pwl") else { return };
    assert_eq!(r.code, 0, "{}", r.stderr);
    let crossings = |p: &Plot| -> Vec<f64> {
        let (x, y) = (p.x(), real(p, "v(y)"));
        (1..x.len())
            .filter(|&k| (y[k - 1] - 0.5) * (y[k] - 0.5) < 0.0)
            .map(|k| x[k - 1] + (x[k] - x[k - 1]) * (0.5 - y[k - 1]) / (y[k] - y[k - 1]))
            .collect()
    };
    let ours = crossings(&r.raw.unwrap().plots[0]);
    let lt = crossings(&lt_raw("dlz_pwl").plots[0]);
    assert_eq!(ours.len(), lt.len());
    assert!(ours.len() >= 6);
    for (a, b) in ours.iter().zip(&lt) {
        assert!((a - b).abs() < 1e-7, "crossing {a:e} vs LTspice {b:e}");
    }
}

/// Lazy `if()`: a call in an unselected arm is not evaluated: `idt` holds, `ddt` keeps the last
/// evaluated argument (a spike at re-selection), `delay` stores the last evaluated argument at
/// every point (0 before the first evaluation). Windows of 3 us around the select edges.
#[test]
fn lazy_if_matches_ltspice() {
    let per: Vec<(f64, f64)> = (1..5).map(|k| (2e-4 * k as f64, 3e-6)).collect();
    let one = [(3e-4, 3e-6), (6e-4, 3e-6)];
    let mut per_dl = per.clone();
    per_dl.extend([(2.5e-4, 3e-6), (6.5e-4, 3e-6)]);
    for (name, ex, tol) in [
        ("use_if", &one[..], 1e-5),
        ("use_if_per", &per[..], 1e-5),
        // a backward difference of 1e6*t^2 on two grids: x''*maxstep/2 / span = 6.1e-4
        ("use_if_ddt", &per[..], 7e-4),
        // and the jumps of the delayed held values one td (50 us) after each selection
        ("use_if_dl", &per_dl[..], 2e-5),
    ] {
        let w = Win {
            from: 2e-5,
            max_row: usize::MAX,
            excl: ex,
        };
        if !check(name, &["v(y)"], w, tol) {
            return;
        }
    }
}

/// Nested and combined calls, `.step`.
#[test]
fn combined_and_stepped_match_ltspice() {
    let w = Win {
        from: 2e-5,
        max_row: 500,
        excl: &[],
    };
    if !check("use_nest", &["v(y)", "v(z)"], w, 3.1e-3) {
        return;
    }
    check("use_multi", &["v(y)"], w, 3.1e-3);
    check("use_step", &["v(y)"], w, 3.1e-3);
    check("dlz_step", &["v(y)"], w, 2e-5);
}

/// A constant delay must be positive (LTspice: fatal error): declined with a key.
#[test]
fn nonpositive_constant_delay_declines() {
    for name in ["dl_zero", "dl_neg"] {
        let Some(r) = run(name) else { return };
        assert_eq!(r.code, 3, "{name}: {}", r.stderr);
        assert!(
            r.stderr.contains("lt:bfunc:delay:td-nonpositive"),
            "{}",
            r.stderr
        );
    }
}

/// No LTE from `idt`/`ddt` (LTspice: `lteh_idt` has the points of `lteh_ref`): ours step
/// identically with and without them; for `ddt` shown with the B-source trip cut off
/// (`fs_btrip=0`). LTspice's `lteh_ddt` has more points from a step rule on fast-changing
/// B-source outputs that is not `ddt`'s (probes `slew_*`): the trip cut (LTspice
/// tripdv/tripdt) adds points there, towards LTspice's count.
#[test]
fn idt_ddt_do_not_limit_the_step() {
    let Some(r) = run("lteh_ref") else { return };
    let base = r.raw.unwrap().plots[0].x().to_vec();
    let p = run("lteh_idt").unwrap().raw.unwrap();
    assert_eq!(p.plots[0].x(), &base[..], "lteh_idt");
    let off = ["--option", "fs_btrip=0"];
    let base_off = run_args("lteh_ref", &off).unwrap().raw.unwrap().plots[0]
        .x()
        .to_vec();
    for name in ["lteh_idt", "lteh_ddt"] {
        let p = run_args(name, &off).unwrap().raw.unwrap();
        assert_eq!(p.plots[0].x(), &base_off[..], "{name} fs_btrip=0");
    }
    let n = run("lteh_ddt").unwrap().raw.unwrap().plots[0].x().len();
    let lt = lt_raw("lteh_ddt").plots[0].x().len();
    assert!(
        base.len() < n && n <= lt,
        "lteh_ddt: {n} points, lteh_ref {}, LTspice {lt}",
        base.len()
    );
    assert_eq!(
        lt_raw("lteh_idt").plots[0].x(),
        lt_raw("lteh_ref").plots[0].x()
    );
}

/// `delay` posts no breakpoints (LTspice: `dl_pwl`, a delayed PWL corner, has the time points of
/// `dl_pwl_ref`, the PWL alone); ours neither.
#[test]
fn delay_posts_no_breakpoints() {
    let Some(r) = run("dl_pwl") else { return };
    let ours = r.raw.unwrap();
    let ours_ref = run("dl_pwl_ref").unwrap().raw.unwrap();
    assert_eq!(ours.plots[0].x(), ours_ref.plots[0].x());
    assert_eq!(
        lt_raw("dl_pwl").plots[0].x(),
        lt_raw("dl_pwl_ref").plots[0].x()
    );
}

/// T0 and the fast tier in lockstep on decks with every kind of call, resets,
/// lazy `if` arms, variable delays and `.step`: no mismatch (exit 5 otherwise).
#[test]
fn check_mode_is_bit_identical() {
    for name in [
        "idt_rst",
        "use_if_per",
        "use_if_ddt",
        "use_if_dl",
        "dlh_varr",
        "use_multi",
        "use_step",
        "lag_self",
    ] {
        let Some(r) = run_args(name, &["--mode", "check"]) else {
            return;
        };
        assert_eq!(r.code, 0, "{name}: {}", r.stderr);
    }
}

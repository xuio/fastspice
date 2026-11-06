//! Helpers of the Q=/Flux= end-to-end tests (on top of `common`).
#![allow(dead_code)]

use crate::common::*;
use fs_spec::OutputTimeout as _;

/// Worst error of `col` against the LTspice fixture at its time points `t >= tmin`, relative
/// to the LTspice column's peak-to-peak span. Returns (err, time of worst).
pub fn err_from(
    p: &fs_out::plot::Plot,
    lt: &(Vec<String>, Vec<Vec<f64>>),
    col: &str,
    tmin: f64,
) -> (f64, f64) {
    err_from_excl(p, lt, col, tmin, &[], 0.0)
}

/// [`err_from`] skipping the fixture rows within `win` of any time in `corners` (source corners:
/// right after a kink the error is the sampling of the kink, not the model).
pub fn err_from_excl(
    p: &fs_out::plot::Plot,
    lt: &(Vec<String>, Vec<Vec<f64>>),
    col: &str,
    tmin: f64,
    corners: &[f64],
    win: f64,
) -> (f64, f64) {
    let j =
        lt.0.iter()
            .position(|n| n == col)
            .unwrap_or_else(|| panic!("fixture has no {col}"));
    let (xs, ys) = (p.x(), real(p, col));
    let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
    for r in &lt.1 {
        if r[j] < lo {
            lo = r[j];
        }
        if r[j] > hi {
            hi = r[j];
        }
    }
    let span = hi - lo + 1e-12;
    let mut worst = fs_testkit::Worst::new();
    let near = |t: f64| corners.iter().any(|&c| (t - c).abs() <= win);
    for r in lt.1.iter().filter(|r| r[0] >= tmin && !near(r[0])) {
        worst.add((interp(xs, ys, r[0]) - r[j]).abs() / span, r[0]);
    }
    worst.result(col, MIN_ROWS)
}

/// Run deck `name` and compare `cols` with fixture `fx` from `tmin` on.
pub fn check_vs(name: &str, fx: &str, cols: &[&str], bound: f64, tmin: f64) {
    let (Some(run), Some(lt)) = (run_deck(name, &[]), fixture(fx)) else {
        eprintln!("skip: decks not present");
        return;
    };
    for col in cols {
        let (e, t) = err_from(&run.plots[0], &lt, col, tmin);
        eprintln!("{name} {col}: worst {e:e} of span at t={t:e}");
        assert!(e < bound, "{name} {col}: {e:e} at {t:e}");
    }
}

/// [`check`] skipping rows within `win` of the `corners` ([`err_from_excl`]).
pub fn check_excl(name: &str, cols: &[&str], bound: f64, corners: &[f64], win: f64) {
    let (Some(run), Some(lt)) = (run_deck(name, &[]), fixture(name)) else {
        eprintln!("skip: decks not present");
        return;
    };
    for col in cols {
        let (e, t) = err_from_excl(&run.plots[0], &lt, col, 0.0, corners, win);
        eprintln!("{name} {col}: worst {e:e} of span at t={t:e} (corners +-{win:e} skipped)");
        assert!(e < bound, "{name} {col}: {e:e} at {t:e}");
    }
}

pub fn check(name: &str, cols: &[&str], bound: f64) {
    check_vs(name, name, cols, bound, 0.0);
}

/// First-row values of `cols` against the fixture's first row (OP points, t = 0); our raw
/// stores float32 values, so bounds below ~1e-7 are not meaningful.
pub fn check_row0(name: &str, cols: &[&str], bound: f64) {
    check_row0_vs(name, name, cols, bound);
}

/// [`check_row0`] of deck `name` against fixture `fx`.
pub fn check_row0_vs(name: &str, fx: &str, cols: &[&str], bound: f64) {
    let (Some(run), Some(lt)) = (run_deck(name, &[]), fixture(fx)) else {
        return;
    };
    let p = &run.plots[0];
    for col in cols {
        let j = lt.0.iter().position(|n| n == col).unwrap();
        let (ours, theirs) = (real(p, col)[0], lt.1[0][j]);
        eprintln!("{name} {col}: ours {ours} LTspice {theirs}");
        assert!(
            rel(ours, theirs, 1e-12) < bound,
            "{name} {col}: {ours} vs {theirs}"
        );
    }
}

/// `fastspice -b` on deck `name` must fail with decline key `key` in its log or stderr.
pub fn declined(name: &str, key: &str) {
    let src = root().join(format!("tests/decks/devprobe/{name}.net"));
    let Ok(text) = std::fs::read_to_string(&src) else {
        return;
    };
    let dir = std::env::temp_dir().join(format!("fs-e2e-decl-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    std::fs::write(&deck, text).unwrap();
    let out = std::process::Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .output_timeout()
        .unwrap();
    let log = std::fs::read(deck.with_extension("log"))
        .map(|b| fs_out::log::decode_log(&b))
        .unwrap_or_default();
    let all = format!("{}{}", String::from_utf8_lossy(&out.stderr), log);
    std::fs::remove_dir_all(&dir).ok();
    assert!(!out.status.success(), "{name} must not run");
    assert!(all.contains(key), "decline key {key} missing:\n{all}");
}

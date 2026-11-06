//! regression: a SCHMITT relaxation
//! oscillator whose inverted output `clk` switches its own charging current (Td = 0, Trise =
//! Tfall = 5 ns), `tests/decks/ltadev/selfsw/schmitt_self.net`. Newton accepted a solution
//! computed with the fired stamp whose input had moved back just below the trip point within
//! the tolerance; accept committed the unfired word while the output had slewed half-way: a
//! bounce at every edge (1 -> 0.5 -> 1 -> 0), extra clocks in ripple counters (chip N /
//! Chip O). The committed word is now the stamped one.
//!
//! Pins against LTspice 17.2.4 (fixture `tests/fixtures/ltspice/ltadev/selfsw/schmitt_self.raw`)
//! every edge of `clk` is clean (as many crossings of 0.9 as of 0.1, and no two
//! crossings of 0.5 closer than [`MIN_GAP`]), the edge count equals LTspice's within one (end
//! effect), and the mean period from the second rising edge on is within [`TOL_T`] of LTspice's.
//! Skips when the deck is not present.

mod common;
use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::Command;

use fs_out::plot::{Column, Plot};
use fs_out::raw::{RawFile, read_raw};

/// Mean period tolerance, relative to LTspice's.
const TOL_T: f64 = 0.01;
/// Minimum spacing of two crossings of 0.5 (a clean period is ~0.29 ms; a bounce is < 1 us).
const MIN_GAP: f64 = 1e-6;

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

fn run(name: &str) -> Option<RawFile> {
    let src = root().join(format!("tests/decks/ltadev/selfsw/{name}.net"));
    if !fs_spec::test_input(&src) {
        return None;
    }
    let dir = std::env::temp_dir().join(format!("fs-e2e-selfsw-{name}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    std::fs::copy(&src, &deck).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .output_timeout()
        .expect("spawn fastspice");
    assert!(
        out.status.success(),
        "{name}: exit {:?}: {}",
        out.status.code(),
        String::from_utf8_lossy(&out.stderr)
    );
    let raw = read_raw(&std::fs::read(deck.with_extension("raw")).expect("our raw"))
        .expect("our raw readable");
    std::fs::remove_dir_all(&dir).ok();
    Some(raw)
}

fn real<'a>(p: &'a Plot, col: &str) -> &'a [f64] {
    match p.column(col) {
        Some(Column::Real(v)) => v,
        _ => panic!("no real column {col}; have {:?}", p.names),
    }
}

/// Crossing times of `thr` (interpolated) with their direction (true = rising).
fn crossings(t: &[f64], v: &[f64], thr: f64) -> Vec<(f64, bool)> {
    let mut out = Vec::new();
    for i in 1..t.len() {
        let (a, b) = (v[i - 1] - thr, v[i] - thr);
        if (a > 0.0) != (b > 0.0) {
            out.push((t[i - 1] + (t[i] - t[i - 1]) * a / (a - b), b > 0.0));
        }
    }
    out
}

struct Edges {
    /// Crossings of 0.9 and of 0.1.
    hi: usize,
    lo: usize,
    /// Smallest spacing of two consecutive crossings of 0.5.
    min_gap: f64,
    /// Number of rising crossings of 0.5 and their mean spacing.
    rising: usize,
    period: f64,
}

fn edges(raw: &RawFile) -> Edges {
    let p = &raw.plots[0];
    let t: Vec<f64> = real(p, "time").iter().map(|x| x.abs()).collect();
    let v = real(p, "v(clk)");
    let mid = crossings(&t, v, 0.5);
    let min_gap = mid
        .windows(2)
        .fold(f64::INFINITY, |m, w| fs_spec::fmin(m, w[1].0 - w[0].0));
    let up: Vec<f64> = mid.iter().filter(|c| c.1).map(|c| c.0).collect();
    assert!(up.len() >= 4, "too few rising clk edges: {}", up.len());
    // the period from the second rising edge on: the start differs (our OP is skipped and the
    // first trip comes from 0 V; LTspice's pseudo-transient OP starts at 1.2 V)
    let ss = &up[1..];
    Edges {
        hi: crossings(&t, v, 0.9).len(),
        lo: crossings(&t, v, 0.1).len(),
        min_gap,
        rising: up.len(),
        period: (ss[ss.len() - 1] - ss[0]) / (ss.len() - 1) as f64,
    }
}

#[test]
fn self_switching_schmitt_has_clean_edges_like_ltspice() {
    let Some(ours) = run("schmitt_self") else {
        return;
    };
    let p = root().join("tests/fixtures/ltspice/ltadev/selfsw/schmitt_self.raw");
    let lt = read_raw(&std::fs::read(&p).unwrap_or_else(|_| panic!("{}", p.display())))
        .expect("LTspice raw");
    let (e, l) = (edges(&ours), edges(&lt));
    assert_eq!(l.hi, l.lo, "LTspice fixture itself bounces");
    assert_eq!(
        e.hi, e.lo,
        "clk bounces: {} crossings of 0.9, {} of 0.1",
        e.hi, e.lo
    );
    assert!(
        e.min_gap >= MIN_GAP,
        "two clk crossings of 0.5 only {:.3e} s apart",
        e.min_gap
    );
    assert!(
        e.rising.abs_diff(l.rising) <= 1,
        "rising edges {}, LTspice {}",
        e.rising,
        l.rising
    );
    assert!(
        (e.period - l.period).abs() <= TOL_T * l.period,
        "period {:.5e} s, LTspice {:.5e} s",
        e.period,
        l.period
    );
}

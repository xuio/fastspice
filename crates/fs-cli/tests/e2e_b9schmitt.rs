//! B9 regression: SCHMITT with `Td = 0` on slow input ramps places its output edges
//! where LTspice 17.2.4 does. Probes `tests/decks/ltadev/b9/*.net` (one SCHMITT, a PWL ramp
//! through the rising and back through the falling trip, a 1 Meg load; varied slope, Trise,
//! Tfall, Vh, Cout, maxstep and an RC elsewhere), LTspice fixtures
//! `tests/fixtures/ltspice/ltadev/b9/`. With `Td = 0` neither engine interpolates
//! the trip crossing: the slew starts at the first accepted point past it (the detecting point
//! `t1`), and trapezoidal integration of the slew current gives `q(t1) = 0.5·h/Trise`.
//!
//! Per `v(q)` edge (q leaves a rail by more than [`EPS`]) the test pins the last point on the
//! old level `t0`, the detecting point `t1`, the step `h = t1 - t0` and `q(t1)` against LTspice:
//! times within [`TOL_H`] of LTspice's `h` (an edge placed one step earlier or later is off by
//! a whole `h`), `h` and `q(t1)` to [`TOL_REL`] (LTspice stores `v(q)` as float32).
//!
//! `b9_r025_tr0` (Trise = 0, the output jumps the full level at `t1`): ours brackets the
//! crossing to `tstop/65536`, LTspice does not, so there
//! the test pins only the level and that our `t1` lies inside LTspice's bracketing step `(t0, t1]`.
//! Skips when the decks are not present.

mod common;
use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::Command;

use fs_out::plot::{Column, Plot};
use fs_out::raw::{RawFile, read_raw};

/// An edge starts where `v(q)` leaves 0 or 1 V by more than this.
const EPS: f64 = 1e-3;
/// `t0`/`t1` tolerance as a fraction of LTspice's step at the edge.
const TOL_H: f64 = 0.05;
/// Relative tolerance of `h` and `q(t1)`.
const TOL_REL: f64 = 1e-6;

const DECKS: [&str; 10] = [
    "b9_r0025_tr20",
    "b9_r025_tr0",
    "b9_r025_tr20",
    "b9_r025_tr20_c",
    "b9_r025_tr20_ms10n",
    "b9_r025_tr20_ms1n",
    "b9_r025_tr20_rc",
    "b9_r025_tr20_tf20",
    "b9_r025_tr20_vh0",
    "b9_r25_tr20",
];

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

fn decks() -> PathBuf {
    root().join("tests/decks/ltadev/b9")
}

/// `fastspice -b` on a copy of the deck; its raw, or `None` when the deck is not present.
fn run(name: &str) -> Option<RawFile> {
    let src = decks().join(format!("{name}.net"));
    if !fs_spec::test_input(&src) {
        return None;
    }
    let dir = std::env::temp_dir().join(format!("fs-e2e-b9-{name}-{}", common::tmp_tag()));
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

fn lt_raw(name: &str) -> RawFile {
    let p = root().join(format!("tests/fixtures/ltspice/ltadev/b9/{name}.raw"));
    read_raw(&std::fs::read(&p).unwrap_or_else(|_| panic!("{}", p.display()))).expect("LTspice raw")
}

fn real<'a>(p: &'a Plot, col: &str) -> &'a [f64] {
    match p.column(col) {
        Some(Column::Real(v)) => v,
        _ => panic!("no real column {col}; have {:?}", p.names),
    }
}

/// One output edge: last point on the old level, detecting point, `q` there.
#[derive(Debug, Clone, Copy)]
struct Edge {
    t0: f64,
    t1: f64,
    q1: f64,
}

/// Every point where `v(q)` leaves 0 (rising) or 1 (falling) by more than [`EPS`].
fn edges(p: &Plot) -> Vec<Edge> {
    let t = real(p, "time");
    let q = real(p, "v(q)");
    (1..q.len())
        .filter(|&k| (q[k - 1] <= EPS && q[k] > EPS) || (q[k - 1] >= 1.0 - EPS && q[k] < 1.0 - EPS))
        .map(|k| Edge {
            t0: t[k - 1].abs(),
            t1: t[k].abs(),
            q1: q[k],
        })
        .collect()
}

fn rel(a: f64, b: f64) -> f64 {
    (a - b).abs() / fs_spec::fmax(b.abs(), f64::MIN_POSITIVE)
}

/// The mismatches of one deck (empty = ours places every edge as LTspice does).
fn check(name: &str) -> Vec<String> {
    let Some(ours) = run(name) else {
        return vec![];
    };
    let (o, l) = (edges(&ours.plots[0]), edges(&lt_raw(name).plots[0]));
    let mut bad = Vec::new();
    if o.len() != l.len() || l.is_empty() {
        return vec![format!(
            "{name}: {} edges, LTspice {}: ours {o:?} LT {l:?}",
            o.len(),
            l.len()
        )];
    }
    let jump = name.ends_with("_tr0");
    for (i, (a, b)) in o.iter().zip(&l).enumerate() {
        let h = b.t1 - b.t0;
        let ok = if jump {
            // full level at the detecting point; ours inside LTspice's bracketing step
            (a.q1 - b.q1).abs() <= TOL_REL && a.t1 > b.t0 && a.t1 <= b.t1 + TOL_H * h
        } else {
            (a.t0 - b.t0).abs() <= TOL_H * h
                && (a.t1 - b.t1).abs() <= TOL_H * h
                && rel(a.t1 - a.t0, h) <= TOL_REL
                && rel(a.q1, b.q1) <= TOL_REL
        };
        if !ok {
            bad.push(format!(
                "{name} edge {i}: ours {a:?} (h {:e}), LTspice {b:?} (h {h:e})",
                a.t1 - a.t0
            ));
        }
    }
    bad
}

#[test]
fn schmitt_td0_edges_match_ltspice() {
    let bad: Vec<String> = DECKS.iter().flat_map(|d| check(d)).collect();
    assert!(
        bad.is_empty(),
        "SCHMITT Td=0 edges differ from LTspice 17.2.4:\n{}",
        bad.join("\n")
    );
}

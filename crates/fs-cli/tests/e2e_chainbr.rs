//! regression (`fs_chainbr`, default on): a chain of implicit
//! (`Td = 0`) slewing A-devices, `tests/decks/ltadev/chainbr/b40m20.net`: BUF (Trise 40 ns) ->
//! SRFLOP (10 ns) -> AND from `_Q` (20 ns) and AND from `Q` (30 ns) -> a pair of switches whose
//! overlap is the shoot-through. At maxstep 20 ns the 5.4 crossing bracket makes the step
//! across the flop's flip exactly its Trise, so the trapezoidal half swing leaves `Q` and `_Q`
//! at exactly the ANDs' Ref: one AND decided on rounding noise and flipped a point early, the
//! overlap was 0 (LTspice 17.2.4: 5.00 ns, at maxstep 0.1 ns too). With the chained bound
//! (T/2) both ANDs decide on clear levels.
//!
//! Pins per `ga` rising edge: the overlap `ga > 0.5 && gb > 0.5` against LTspice's (fixture
//! `tests/fixtures/ltspice/ltadev/chainbr/b40m20.raw`) within [`TOL_OV`], and
//! the peak `I(Vg)` within [`TOL_I`], with no option (the default). The opt-out
//! `.options fs_chainbr=0` keeps the pre- behaviour: overlap 0. Skips when the deck is not
//! present.

mod common;
use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::Command;

use fs_out::plot::{Column, Plot};
use fs_out::raw::{RawFile, read_raw};

/// Overlap tolerance, relative to LTspice's.
const TOL_OV: f64 = 0.10;
/// Peak switch current tolerance, relative.
const TOL_I: f64 = 0.10;

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

/// `fastspice -b` on a copy of the deck with `extra` inserted before `.end`; its raw, or
/// `None` when the deck is not present.
fn run(name: &str, extra: &str) -> Option<RawFile> {
    let src = root().join(format!("tests/decks/ltadev/chainbr/{name}.net"));
    if !fs_spec::test_input(&src) {
        return None;
    }
    let dir = std::env::temp_dir().join(format!("fs-e2e-chainbr-{name}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    let text = std::fs::read_to_string(&src).unwrap();
    std::fs::write(&deck, text.replace("\n.end", &format!("\n{extra}\n.end"))).unwrap();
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

/// Intervals where `v > thr` (crossings interpolated).
fn above(t: &[f64], v: &[f64], thr: f64) -> Vec<(f64, f64)> {
    let mut out = Vec::new();
    let mut start = (v[0] > thr).then_some(t[0]);
    for i in 1..t.len() {
        let (a, b) = (v[i - 1] - thr, v[i] - thr);
        if (a > 0.0) != (b > 0.0) {
            let tc = t[i - 1] + (t[i] - t[i - 1]) * a / (a - b);
            match start.take() {
                Some(s) => out.push((s, tc)),
                None => start = Some(tc),
            }
        }
    }
    if let Some(s) = start {
        out.push((s, t[t.len() - 1]));
    }
    out
}

/// Mean overlap per `ga` on-interval and the peak `I(Vg)`.
fn measure(raw: &RawFile) -> (f64, f64) {
    let p = &raw.plots[0];
    let t: Vec<f64> = real(p, "time").iter().map(|x| x.abs()).collect();
    let a = above(&t, real(p, "v(ga)"), 0.5);
    let b = above(&t, real(p, "v(gb)"), 0.5);
    let mut ov = 0.0;
    for &(s0, e0) in &a {
        for &(s1, e1) in &b {
            ov += fs_spec::fmax(fs_spec::fmin(e0, e1) - fs_spec::fmax(s0, s1), 0.0);
        }
    }
    let ipk = real(p, "i(vg)")
        .iter()
        .fold(f64::NEG_INFINITY, |m, &x| fs_spec::fmax(m, x));
    assert!(!a.is_empty(), "no ga edge");
    (ov / a.len() as f64, ipk)
}

fn lt_ref() -> (f64, f64) {
    let p = root().join("tests/fixtures/ltspice/ltadev/chainbr/b40m20.raw");
    let lt = read_raw(&std::fs::read(&p).unwrap_or_else(|_| panic!("{}", p.display())))
        .expect("LTspice raw");
    measure(&lt)
}

#[test]
fn chained_implicit_flip_keeps_the_overlap_by_default() {
    let Some(ours) = run("b40m20", "") else {
        return;
    };
    let ((ov, ipk), (ov_lt, ipk_lt)) = (measure(&ours), lt_ref());
    assert!(
        (ov - ov_lt).abs() <= TOL_OV * ov_lt,
        "overlap {:.3} ns, LTspice {:.3} ns",
        ov * 1e9,
        ov_lt * 1e9
    );
    assert!(
        (ipk - ipk_lt).abs() <= TOL_I * ipk_lt,
        "peak I(Vg) {ipk:.4} A, LTspice {ipk_lt:.4} A"
    );
}

/// The opt-out restores the pre- bracket: the equality tie loses the overlap.
#[test]
fn chainbr_opt_out_restores_the_old_bracket() {
    let Some(ours) = run("b40m20", ".options fs_chainbr=0") else {
        return;
    };
    let (ov, _) = measure(&ours);
    assert!(ov < 0.5e-9, "opt-out overlap {:.3} ns, want 0", ov * 1e9);
}

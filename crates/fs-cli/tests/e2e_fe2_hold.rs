//! Held `if` conditions (expression items) end to end:
//! `fastspice -b` on the probes `tests/decks/front/fe2/hold/*.net` against LTspice 17.2.4
//! (`tests/fixtures/ltspice/front/fe2/hold/`). A sliding-mode loop `I=if(cond,-1,1)*V(en)`
//! into a cap has no self-consistent branch once the condition sits at its threshold: with an
//! implicit condition (`V(c)`, `I(R1)`) LTspice and fastspice both stop; with a condition that
//! reads a device terminal current (held at the previous accepted point) both run and chatter
//! around the threshold. Skips when the decks are not present.

use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::Command;

use fs_out::plot::{Column, Plot};
use fs_out::raw::{RawFile, read_raw};

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

fn run(name: &str) -> Option<(i32, String, Option<RawFile>)> {
    let src = root().join("tests/decks/front/fe2/hold");
    if !fs_spec::test_input(&src.join(format!("{name}.net"))) {
        return None;
    }
    let dir = std::env::temp_dir().join(format!("fs-e2e-hold-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    std::fs::copy(src.join(format!("{name}.net")), &deck).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .arg("--raw-double")
        .output_timeout()
        .expect("spawn fastspice");
    let raw = std::fs::read(deck.with_extension("raw"))
        .ok()
        .and_then(|b| read_raw(&b).ok());
    std::fs::remove_dir_all(&dir).ok();
    Some((
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stderr).into_owned(),
        raw,
    ))
}

fn lt_path(name: &str, ext: &str) -> PathBuf {
    root().join(format!(
        "tests/fixtures/ltspice/front/fe2/hold/{name}.{ext}"
    ))
}

fn real<'a>(p: &'a Plot, col: &str) -> &'a [f64] {
    match p.column(col) {
        Some(Column::Real(v)) => v,
        _ => panic!("no real column {col}; have {:?}", p.names),
    }
}

/// Mean of `col` over `t0 <= t <= t1` (trapezoidal, time-weighted).
fn mean(p: &Plot, col: &str, t0: f64, t1: f64) -> f64 {
    let (x, y) = (p.x(), real(p, col));
    let (mut s, mut w) = (0.0, 0.0);
    for k in 1..x.len() {
        let (a, b) = (fs_spec::fmax(x[k - 1], t0), fs_spec::fmin(x[k], t1));
        if b > a {
            s += 0.5 * (y[k - 1] + y[k]) * (b - a);
            w += b - a;
        }
    }
    s / w
}

/// Implicit conditions: LTspice stops ("time step too small"), and so do we.
#[test]
fn implicit_sliding_condition_fails_like_ltspice() {
    for name in ["hold_vc", "hold_ir"] {
        let Some((code, err, _)) = run(name) else {
            return;
        };
        assert_ne!(code, 0, "{name}: {err}");
        let log = fs_out::log::decode_log(&std::fs::read(lt_path(name, "log")).unwrap());
        assert!(
            log.to_lowercase().contains("too small"),
            "{name}: LTspice {log}"
        );
    }
}

/// Held conditions (`Id` of a VDMOS, a level-1 MOSFET and a JFET, a non-comparison
/// condition): both run; the capacitor voltage slides at the threshold, its mean after the
/// enable within 2 % of LTspice's.
#[test]
fn held_sliding_condition_runs_like_ltspice() {
    for name in ["hold_id", "hold_idv", "hold_m1", "hold_jf"] {
        let Some((code, err, raw)) = run(name) else {
            return;
        };
        assert_eq!(code, 0, "{name}: {err}");
        let ours = raw.expect("raw").plots.into_iter().next().expect("plot");
        let lt = read_raw(&std::fs::read(lt_path(name, "raw")).unwrap()).expect("LTspice raw");
        let lt = &lt.plots[0];
        let (a, b) = (
            mean(&ours, "v(c)", 12e-6, 20e-6),
            mean(lt, "v(c)", 12e-6, 20e-6),
        );
        assert!(
            (a - b).abs() <= 0.02 * b.abs(),
            "{name}: mean V(c) {a} vs LTspice {b}"
        );
    }
}

/// A held BJT terminal current (`Ic(Q1)` in a ternary): we run. LTspice 17.2.4 neither stops
/// nor runs here: it crawls through "Heightened Def Con" steps (10.48 -> 11.33 us in 10 min,
/// 8 GB raw), so there is no fixture; the hold is the documented
/// deviation.
#[test]
fn held_bjt_condition_runs() {
    let Some((code, err, raw)) = run("hold_ic") else {
        return;
    };
    assert_eq!(code, 0, "hold_ic: {err}");
    let ours = raw.expect("raw").plots.into_iter().next().expect("plot");
    let m = mean(&ours, "v(c)", 12e-6, 20e-6);
    assert!(m.is_finite() && m > 0.0, "hold_ic: mean V(c) {m}");
}

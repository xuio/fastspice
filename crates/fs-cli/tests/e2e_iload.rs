//! I-source `load`: LTspice 17.2.4 fixtures
//! `tests/fixtures/ltspice/decl1/i_load_*` of the decks `tests/decks/decl1/i_load_*.net`
//! (I = max(I0, 0) * g(V), knee 0.5 V; fs-dev source.rs). Every column both raws have is
//! compared at LTspice's points. Skips when the decks are not present.

mod common;
use fs_out::plot::{Column, Plot};
use fs_spec::OutputTimeout as _;
use std::process::Command;

/// Run deck `name` and read our raw and the LTspice fixture raw.
fn run(name: &str) -> Option<(Plot, Plot)> {
    let root = common::root();
    let src = root.join(format!("tests/decks/decl1/{name}.net"));
    let fix = root.join(format!("tests/fixtures/ltspice/decl1/{name}.raw"));
    if !fs_spec::test_input(&src) || !fs_spec::test_input(&fix) {
        return None;
    }
    let dir = std::env::temp_dir().join(format!("fs-e2e-iload-{name}-{}", common::tmp_tag()));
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
        "{name}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let ours = fs_out::raw::read_raw(&std::fs::read(deck.with_extension("raw")).unwrap())
        .expect("our raw");
    std::fs::remove_dir_all(&dir).ok();
    let lt = fs_out::raw::read_raw(&std::fs::read(&fix).unwrap()).expect("fixture raw");
    Some((ours.plots[0].clone(), lt.plots[0].clone()))
}

/// Worst error over the shared columns, relative to each LTspice column's span + `floor`
/// (complex columns: per point, relative to the LTspice magnitude's peak + `floor`). LTspice
/// points before `x_from` are skipped.
fn worst(name: &str, ours: &Plot, lt: &Plot, floor: f64, x_from: f64) -> f64 {
    let mut w = 0.0f64;
    let mut n = 0;
    for col in lt.names.iter().skip(1) {
        let low = col.to_ascii_lowercase();
        let (Some(a), Some(b)) = (ours.column(&low), lt.column(&low)) else {
            continue;
        };
        n += 1;
        match (a, b) {
            (Column::Real(a), Column::Real(b)) => {
                let lo = b.iter().copied().fold(f64::INFINITY, fs_spec::fmin);
                let hi = b.iter().copied().fold(f64::NEG_INFINITY, fs_spec::fmax);
                for (k, &x) in lt.x().iter().enumerate() {
                    if x < x_from {
                        continue;
                    }
                    let e = (common::interp(ours.x(), a, x) - b[k]).abs() / (hi - lo + floor);
                    assert!(e.is_finite(), "{name} {col}: non-finite");
                    if e > w && std::env::var_os("IL_DBG").is_some() {
                        eprintln!(
                            "{name} {col} x={x:e} ours={:e} lt={:e} e={e:e}",
                            common::interp(ours.x(), a, x),
                            b[k]
                        );
                    }
                    w = fs_spec::fmax(w, e);
                }
            }
            (Column::Complex(a), Column::Complex(b)) => {
                assert_eq!(a.len(), b.len(), "{name} {col}: points");
                let peak = b
                    .iter()
                    .map(|c| (c.re * c.re + c.im * c.im).sqrt())
                    .fold(0.0, fs_spec::fmax);
                for (p, q) in a.iter().zip(b) {
                    w = fs_spec::fmax(
                        w,
                        {
                            let (dr, di) = (p.re - q.re, p.im - q.im);
                            (dr * dr + di * di).sqrt()
                        } / (peak + floor),
                    );
                }
            }
            _ => panic!("{name} {col}: column kinds differ"),
        }
    }
    assert!(n >= 2, "{name}: only {n} shared columns");
    w
}

#[test]
fn i_load_dc_op_ac_match_ltspice() {
    for (name, tol) in [
        ("i_load_op", 1e-6),
        ("i_load_dc", 1e-4),
        ("i_load_knee", 1e-4),
        ("i_load_neg", 1e-4),
        ("i_load_ac", 1e-5),
    ] {
        let Some((ours, lt)) = run(name) else { return };
        let w = worst(name, &ours, &lt, 1e-12, f64::NEG_INFINITY);
        assert!(w <= tol, "{name}: worst {w:e} > {tol:e}");
    }
}

#[test]
fn i_load_tran_matches_ltspice() {
    let Some((ours, lt)) = run("i_load_tran") else {
        return;
    };
    // `uic`: both t = 0 rows are the unsolved vector, so the interpolation between
    // it and the first step is not comparable; compare from our first step on
    let w = worst("i_load_tran", &ours, &lt, 1e-12, ours.x()[1]);
    assert!(w <= 5e-3, "i_load_tran: worst {w:e}");
}

/// `.tran startup`: a top-level DC-only `load` source ramps its `I0` like any other
/// DC-only source (0 -> I0 over 20 µs) and the law applies to the ramped `I0`; PWL and
/// subcircuit `load` sources are not ramped (deck cases A-E; LTspice .meas a5 0.1337, b5 0.75,
/// e5 0.5013 vs 0.052 / 0.25 / 0.125 without the ramp).
#[test]
fn i_load_startup_matches_ltspice() {
    let Some((ours, lt)) = run("i_load_startup") else {
        return;
    };
    // floor 1 nA: `Ix(1:D)` (open subcircuit port) is LTspice round-off noise around 0 (~5e-13)
    let w = worst("i_load_startup", &ours, &lt, 1e-9, f64::NEG_INFINITY);
    assert!(w <= 5e-3, "i_load_startup: worst {w:e}");
}

#[test]
fn i_load_unprobed_combinations_decline() {
    let dir = std::env::temp_dir().join(format!("fs-e2e-iload-decl-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    for (k, (body, key)) in [
        (
            "I1 a 0 SFFM(0 1m 1k 2 100) load\n.tran 1m",
            "lt:elem:I:load:wave",
        ),
        (
            "I1 a 0 1m load AC 1\n.ac dec 2 1k 1Meg",
            "lt:elem:I:load:ac",
        ),
        ("I1 a 0 1m load\n.dc I1 0 1m 0.1m", "lt:elem:I:load:dcsweep"),
        (
            "I1 a 0 1m load\n.noise V(a) V1 dec 2 1k 1Meg",
            "lt:elem:I:load:noise",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let deck = dir.join(format!("d{k}.net"));
        std::fs::write(
            &deck,
            format!("* t\nV1 b 0 1 AC 1\nR1 b a 1k\n{body}\n.end\n"),
        )
        .unwrap();
        let out = Command::new(fs_spec::bin_exe!("fastspice"))
            .arg("-b")
            .arg(&deck)
            .output_timeout()
            .expect("spawn fastspice");
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(3), "{body}: {err}");
        assert!(err.contains(key), "{body}: want {key}, got {err}");
    }
    std::fs::remove_dir_all(&dir).ok();
}

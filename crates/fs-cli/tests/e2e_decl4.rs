//! Declined-corpus classes made runnable. Decks `tests/decks/decl4/`, LTspice
//! 17.2.4 fixtures `tests/fixtures/ltspice/decl4/`. Skips when the decks are not present.

mod common;
use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::Command;

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

/// Run deck `name`; returns the raw file bytes, None when the deck is missing.
fn run_raw(name: &str) -> Option<Vec<u8>> {
    let src = root().join(format!("tests/decks/decl4/{name}.net"));
    if !fs_spec::test_input(&src) {
        return None;
    }
    let dir = std::env::temp_dir().join(format!("fs-e2e-decl4-{name}-{}", common::tmp_tag()));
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
    let raw = std::fs::read(deck.with_extension("raw")).unwrap();
    std::fs::remove_dir_all(&dir).ok();
    Some(raw)
}

/// Worst deviation of deck `name` from its LTspice fixture over every LTspice vector (each
/// must exist in ours): operating points `|a-b|/(|b|+floor)`; AC at each LTspice frequency
/// `|a-b|/(|b|+floor)` on the complex value; transients at LTspice's time points, relative to
/// the LTspice vector's peak-to-peak span plus `floor`. None when the deck is missing.
fn lt_dev(name: &str, floor: f64) -> Option<(f64, String)> {
    use fs_out::plot::{AnalysisKind, Column};
    let ours = fs_out::raw::read_raw(&run_raw(name)?).expect("our raw");
    let lt = std::fs::read(root().join(format!("tests/fixtures/ltspice/decl4/{name}.raw")))
        .expect("LTspice fixture");
    let lt = fs_out::raw::read_raw(&lt).expect("LTspice raw");
    let (o, l) = (&ours.plots[0], &lt.plots[0]);
    assert_eq!(o.kind, l.kind, "{name}: analysis");
    let mut worst = (0.0f64, String::new());
    for (j, n) in l.names.iter().enumerate().skip(1) {
        let low = n.to_lowercase();
        let oc = o
            .column(&low)
            .unwrap_or_else(|| panic!("{name}: no {low} in ours"));
        let mut put = |e: f64, at: f64| {
            if e.is_nan() || e > worst.0 {
                worst = (e, format!("{low} at {at:e}"));
            }
        };
        match (&l.cols[j], oc, l.kind) {
            (Column::Real(b), Column::Real(a), AnalysisKind::Tran) => {
                let (lo, hi) = b
                    .iter()
                    .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), &v| {
                        (fs_spec::fmin(lo, v), fs_spec::fmax(hi, v))
                    });
                assert!(b.len() >= common::MIN_ROWS, "{name}: short fixture");
                for (k, &t) in l.x().iter().enumerate() {
                    let v = common::interp(o.x(), a, t);
                    put((v - b[k]).abs() / (hi - lo + floor), t);
                }
            }
            (Column::Real(b), Column::Real(a), _) => {
                assert_eq!(a.len(), b.len(), "{name}: {low} points");
                for k in 0..b.len() {
                    put(common::rel(a[k], b[k], floor), l.x()[k]);
                }
            }
            (Column::Complex(b), Column::Complex(a), _) => {
                assert_eq!(a.len(), b.len(), "{name}: {low} points");
                for k in 0..b.len() {
                    put(a[k].sub(b[k]).abs() / (b[k].abs() + floor), l.x()[k]);
                }
            }
            _ => panic!("{name}: {low} column types differ"),
        }
    }
    Some(worst)
}

#[test]
fn vdmos_theta_matches_ltspice() {
    // VDMOS theta: Kp/(1 + theta*vgst) with the ksubthres-smoothed vgst (n and p channel, Rd/Rs/
    // Rg, W/L, lambda/mtriode, instance temp=85; Vds/Vgs sweeps, AC, transient, noise).
    // Measured worst: vd_theta_dc 6.9e-5 (MG at 85 degC, 1.8e-11 A leakage at Vds 0.15, not the
    // channel), vd_theta_vgs 5.4e-6, vd_theta_lin 2.4e-5 (MG leakage), vd_theta_ac 1.1e-11,
    // vd_theta_noise 1.2e-7, vd_theta_tran 8.3e-4 of the span (Ig at the gate edge; the same
    // circuit without theta, vd_notheta_tran, 9.7e-4). Both transients use a 0.2 ns max step:
    // with free step control our step placement at the turn-on edge differs (14 % of the span at
    // one interpolated point with theta, 4 % without), not the device law.
    let mut bad = Vec::new();
    for (name, tol) in [
        ("vd_theta_dc", 2e-4),
        ("vd_theta_vgs", 2e-5),
        ("vd_theta_lin", 1e-4),
        ("vd_theta_ac", 1e-9),
        ("vd_theta_tran", 2e-3),
        ("vd_notheta_tran", 2e-3),
        ("vd_theta_noise", 1e-6),
    ] {
        let Some((e, at)) = lt_dev(name, 1e-9) else {
            return;
        };
        eprintln!("DEV {name}: worst {e:e} at {at}");
        if e.is_nan() || e > tol {
            bad.push(format!("{name}: worst {e:e} at {at} > {tol:e}"));
        }
    }
    assert!(bad.is_empty(), "{bad:?}");
}

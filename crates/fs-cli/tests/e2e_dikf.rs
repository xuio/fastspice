//! Diode IKF (forward knee current, backlog C12) through the real
//! `fastspice -b` binary against the LTspice 17.2.4 fixtures `tests/fixtures/ltspice/devprobe/`
//! `d_ikf` (DC sweep -6..1.2 V: N, area, RS, IKF=0, breakdown, the IK alias, m), `d_ikf_temp`
//! (.temp 100: IKF not temperature-scaled) and `d_ikf_tt` (transient: the TT diffusion charge
//! follows the knee-reduced current).
mod common;

use common::{fixture, real, rel, run_deck, tran_err};
use fs_spec::OutputTimeout as _;

/// Runs the edited deck text under its own name `name` (not a fixture deck's: the e2e helpers
/// key their temp dir by deck name and process id, so a shared name races with the test that
/// runs the unedited deck). Returns stderr when the run fails.
fn run_edited(deck: &str, name: &str, edit: impl FnOnce(String) -> String) -> Result<(), String> {
    let src = common::root().join(format!("tests/decks/devprobe/{deck}.net"));
    let text = edit(std::fs::read_to_string(src).expect("deck present"));
    let dir = std::env::temp_dir().join(format!("fs-e2e-{name}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{name}.net"));
    std::fs::write(&path, text).unwrap();
    let out = std::process::Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&path)
        .output_timeout()
        .expect("spawn fastspice");
    std::fs::remove_dir_all(&dir).ok();
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).into_owned())
    }
}

/// Every `i(dN)` column of a DC fixture within `tol` relative to `|i| + 1e-9 A`, i.e. `tol*|i|` plus
/// `tol*1e-9` A absolute (1e-15 A at 1e-6: the reverse currents are gmin-dominated, ~4e-12 A, and
/// a diode with RS is read through its resistor, so its current carries the internal node's
/// voltage tolerance times 1/RS); prints the worst error and its column.
fn dc_compare(name: &str, tol: f64) {
    let Some((names, rows)) = fixture(name) else {
        eprintln!("skip {name}: fixture not present");
        return;
    };
    let Some(run) = run_deck(name, &[]) else {
        eprintln!("skip {name}: deck not present");
        return;
    };
    let p = &run.plots[0];
    assert_eq!(p.npoints(), rows.len(), "{name}: point count");
    let mut worst = (0.0f64, String::new());
    let mut cols = 0;
    for (j, n) in names.iter().enumerate() {
        if !n.starts_with("i(d") {
            continue;
        }
        cols += 1;
        for (o, r) in real(p, n).iter().zip(&rows) {
            let e = rel(*o, r[j], 1e-9);
            if e > worst.0 {
                worst = (e, format!("{n} at {}", r[0]));
            }
        }
    }
    assert!(cols >= 3, "{name}: only {cols} diode columns");
    eprintln!("{name}: worst {:.3e} ({})", worst.0, worst.1);
    assert!(
        worst.0 <= tol,
        "{name}: worst {:.3e} at {}",
        worst.0,
        worst.1
    );
}

#[test]
fn ikf_dc_matches_ltspice() {
    dc_compare("d_ikf", 1e-6);
}

#[test]
fn ikf_temp_matches_ltspice() {
    dc_compare("d_ikf_temp", 1e-6);
}

#[test]
fn ikf_tt_charge_matches_ltspice() {
    let Some(lt) = fixture("d_ikf_tt") else {
        eprintln!("skip d_ikf_tt: fixture not present");
        return;
    };
    let Some(run) = run_deck("d_ikf_tt", &[]) else {
        return;
    };
    let p = &run.plots[0];
    // Whole waveform: the worst point is at the PWL corner (1 us), where the capacitive current
    // steps and both engines' sampling differs; the IKF diode may not do worse there than the
    // plain one (D2, the pre-existing TT model: 2.7e-2 vs 1.3e-2 for D1 at the run).
    let [(e1, t1), (e2, t2)] = ["i(d1)", "i(d2)"].map(|col| tran_err(p, &lt, col, 1e-12));
    eprintln!("d_ikf_tt whole: i(d1) {e1:.3e} at {t1:e}, i(d2) {e2:.3e} at {t2:e}");
    assert!(e1 <= e2, "IKF diode worse than the plain one at the corner");
    // Away from the corners (> 20 ns) the TT charge of the knee-reduced current must match.
    let corner = |t: f64| [1e-6, 2e-6, 3e-6].iter().any(|c| (t - c).abs() <= 20e-9);
    for col in ["i(d1)", "i(d2)"] {
        let j = lt.0.iter().position(|n| n == col).unwrap();
        let (ys, xs) = (real(p, col), p.x());
        let (lo, hi) =
            lt.1.iter()
                .fold((f64::INFINITY, f64::NEG_INFINITY), |(l, h), r| {
                    (fs_spec::fmin(l, r[j]), fs_spec::fmax(h, r[j]))
                });
        let mut worst = (0.0f64, 0.0);
        let mut n = 0;
        for r in lt.1.iter().filter(|r| !corner(r[0])) {
            let e = (common::interp(xs, ys, r[0]) - r[j]).abs() / (hi - lo + 1e-12);
            n += 1;
            if e > worst.0 {
                worst = (e, r[0]);
            }
        }
        eprintln!(
            "d_ikf_tt {col} off-corner: {:.3e} at {:e} ({n} rows)",
            worst.0, worst.1
        );
        assert!(n >= common::MIN_ROWS, "{col}: {n} rows");
        assert!(
            worst.0 <= 1e-5,
            "d_ikf_tt {col}: {:.3e} at {:e}",
            worst.0,
            worst.1
        );
    }
}

#[test]
fn ikf_negative_declines() {
    let r = run_edited("d_ikf_temp", "d_ikf_neg", |t| {
        t.replace("Ikf=1m)", "Ikf=-1m)")
    });
    let err = r.expect_err("negative IKF must decline");
    assert!(err.contains("lt:model:D:param:ikf:value"), "{err}");
}

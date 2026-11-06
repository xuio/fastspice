//! LTspice's linear G with the undocumented `dir=` / `vto=` instance keys (backlog C11/C13)
//! through the real `fastspice -b` binary against the LTspice 17.2.4 fixtures
//! `tests/fixtures/ltspice/devprobe/g_dir*`: `d = trunc(dir)`; `d = 0` is the plain linear G
//! (vto ignored), else `I = s*gain*max(s*(V(nc) - vto), 0)^2`, `s = sign(d)` (DC: g_dir,
//! g_dir2, g_dir3; AC gm: g_dir_ac; transient: g_dir_tran).
mod common;

use common::{fixture, real, rel, run_deck, tran_err};
use fs_out::plot::Column;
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

/// Every `v(o*)` / `i(v*)` column of a DC fixture within `tol` (relative, `floor` absolute).
fn dc_compare(name: &str, tol: f64, floor: f64) {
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
        if !(n.starts_with("v(o") || n.starts_with("i(v1")) {
            continue;
        }
        cols += 1;
        for (o, r) in real(p, n).iter().zip(&rows) {
            let e = rel(*o, r[j], floor);
            if e > worst.0 {
                worst = (e, format!("{n} at {}", r[0]));
            }
        }
    }
    assert!(cols >= 6, "{name}: only {cols} columns compared");
    eprintln!("{name}: worst {:.3e} ({})", worst.0, worst.1);
    assert!(
        worst.0 <= tol,
        "{name}: worst {:.3e} at {}",
        worst.0,
        worst.1
    );
}

#[test]
fn gdir_dc_matches_ltspice() {
    dc_compare("g_dir", 1e-9, 1e-12);
}

#[test]
fn gdir_overdrive_sign_and_params_match_ltspice() {
    dc_compare("g_dir2", 1e-9, 1e-12);
}

#[test]
fn gdir_truncation_matches_ltspice() {
    dc_compare("g_dir3", 1e-9, 1e-12);
}

/// AC: the small-signal gm is the derivative of the square law at the bias (0 below the
/// threshold), vto alone is the plain G.
#[test]
fn gdir_ac_matches_ltspice() {
    let path = common::root().join("tests/fixtures/ltspice/devprobe/g_dir_ac.json");
    let Ok(s) = std::fs::read_to_string(&path) else {
        eprintln!("skip g_dir_ac: fixture not present");
        return;
    };
    let v: serde_json::Value = serde_json::from_str(&s).expect("fixture json");
    let names: Vec<&str> = v["names"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n.as_str().unwrap())
        .collect();
    let rows = v["rows"].as_array().unwrap();
    let run = run_deck("g_dir_ac", &[]).expect("deck present");
    let p = &run.plots[0];
    assert_eq!(p.npoints(), rows.len());
    let mut cols = 0;
    for (j, n) in names.iter().enumerate() {
        if !n.starts_with("v(o") {
            continue;
        }
        cols += 1;
        let Some(Column::Complex(ours)) = p.column(n) else {
            panic!("g_dir_ac: no complex column {n}");
        };
        for (k, r) in rows.iter().enumerate() {
            let z = r[j].as_array().unwrap();
            let (re, im) = (z[0].as_f64().unwrap(), z[1].as_f64().unwrap());
            let e = rel(ours[k].re, re, 1e-12) + rel(ours[k].im, im, 1e-12);
            assert!(
                e <= 1e-9,
                "g_dir_ac {n} row {k}: ({}, {}) vs ({re}, {im})",
                ours[k].re,
                ours[k].im
            );
        }
    }
    assert_eq!(cols, 5);
}

#[test]
fn gdir_tran_matches_ltspice() {
    let Some(lt) = fixture("g_dir_tran") else {
        eprintln!("skip g_dir_tran: fixture not present");
        return;
    };
    let run = run_deck("g_dir_tran", &[]).expect("deck present");
    let p = &run.plots[0];
    for col in ["v(o1)", "v(o2)"] {
        let (e, t) = tran_err(p, &lt, col, 1e-9);
        eprintln!("g_dir_tran {col}: {e:.3e} at {t:e}");
        assert!(e <= 2e-3, "g_dir_tran {col}: {e:.3e} at {t:e}");
    }
}

/// Square law with another instance key after it: not probed, declines loudly.
#[test]
fn gdir_extra_key_declines() {
    let r = run_edited("g_dir3", "g_dir_extra", |t| {
        t.replace("dir=1.5 vto=0.2", "dir=1.5 vto=0.2 m=2")
    });
    let err = r.expect_err("dir= with another key must decline");
    assert!(err.contains("lt:elem:G:dir:extra"), "{err}");
}

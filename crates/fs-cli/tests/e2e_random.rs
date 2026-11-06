//! `mc()`, `flat()`, `gauss()` (`fs_spec::random`) through `fastspice -b` against LTspice
//! 17.2.4 (fixtures `tests/fixtures/ltspice/devprobe/mc_*.json`): the samples of every
//! step point (the same generator, seed and draw order), and LTspice's fatal cases.
mod common;

use fs_spec::OutputTimeout as _;
use std::process::Command;

use common::{fixture, real, root, run_deck};

/// Every node voltage (= the random resistance, 1 A sources) of every step point.
fn samples_match(name: &str, cols: &[&str]) {
    let (Some((names, rows)), Some(run)) = (fixture(name), run_deck(name, &[])) else {
        eprintln!("skip {name}: deck or fixture not present");
        return;
    };
    let mut worst = 0.0f64;
    for c in cols {
        // the step points' values, concatenated over the plots as the fixture rows are
        let ours: Vec<f64> = run.plots.iter().flat_map(|p| real(p, c).to_vec()).collect();
        assert_eq!(ours.len(), rows.len(), "{name} {c}: step points");
        let j = names.iter().position(|n| n == c).unwrap();
        for (k, (o, row)) in ours.iter().zip(&rows).enumerate() {
            let lt = row[j];
            let e = (o - lt).abs() / lt.abs();
            assert!(e < 1e-12, "{name} step {k} {c}: ours {o} LTspice {lt}");
            worst = fs_spec::fmax(worst, e);
        }
    }
    eprintln!("{name}: worst {worst:.2e} over {} points", rows.len());
}

/// mc_seq: three `mc()` resistors over 200 steps (600 samples); mc_order: a random `.param`
/// used twice and one unused, `mc`, `flat`, `gauss` (pairs) over 400 steps.
#[test]
fn random_samples_are_ltspices() {
    samples_match("mc_seq", &["v(a)", "v(b)", "v(c)"]);
    samples_match(
        "mc_order",
        &["v(a)", "v(b)", "v(c)", "v(d)", "v(e)", "v(f)"],
    );
}

/// LTspice stops on `.options seed` and on `mc()` in a B source; so do we.
#[test]
fn random_fatal_cases() {
    for (name, key) in [
        ("mc_seed", "lt:option:seed"),
        ("mc_bsrc", "lt:func:mc:runtime"),
    ] {
        let src = root().join(format!("tests/decks/devprobe/{name}.net"));
        let dir = std::env::temp_dir().join(format!("fs-e2e-{name}-{}", common::tmp_tag()));
        std::fs::create_dir_all(&dir).unwrap();
        let deck = dir.join(format!("{name}.net"));
        std::fs::copy(&src, &deck).unwrap();
        let out = Command::new(fs_spec::bin_exe!("fastspice"))
            .arg("-b")
            .arg(&deck)
            .output_timeout()
            .expect("spawn fastspice");
        std::fs::remove_dir_all(&dir).ok();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{name}: must fail");
        assert!(stderr.contains(key), "{name}: {stderr}");
    }
}

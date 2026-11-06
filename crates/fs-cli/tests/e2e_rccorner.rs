//! RC behind a ramp corner: `tests/decks/core/rc_corner.net`
//! has a closed-form `v(b)`. LTspice's output smoothing (modified trap) is an O(h²) error the
//! step control cannot see: ~1e-3 V right after the corner at 1 ns, in LTspice and in our
//! LT-compat mode alike, at any reltol. Fast mode blends only rows where the points ring (none
//! here): the error drops to the trap error at maxstep (~2e-4).

mod common;
use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::Command;

use fs_out::plot::{Column, Plot};
use fs_out::raw::read_raw;

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

/// v(b) of the deck: V1 ramps 0 -> 1 V over 1 ns, then holds; Thevenin a·V1 behind R1 ∥ R2, C1.
fn exact(t: f64) -> f64 {
    let (r1, c, r2, t1) = (50.0, 2e-12, 1e3, 1e-9);
    let a = r2 / (r1 + r2);
    let tau = r1 * r2 / (r1 + r2) * c;
    let ramp = |t: f64| a / t1 * (t - tau * (1.0 - fs_libm::exp(-t / tau)));
    if t <= t1 {
        ramp(t)
    } else {
        a + (ramp(t1) - a) * fs_libm::exp(-(t - t1) / tau)
    }
}

/// Largest |v(b) - exact| over the rows.
fn max_err(p: &Plot) -> f64 {
    let Some(Column::Real(v)) = p.column("v(b)") else {
        panic!("no v(b)")
    };
    p.x()
        .iter()
        .zip(v)
        .map(|(t, v)| (v - exact(t.abs())).abs())
        .fold(0.0, fs_spec::fmax)
}

fn ours(tag: &str, args: &[&str]) -> f64 {
    let dir = std::env::temp_dir().join(format!("fs-e2e-rccorner-{tag}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join("rc_corner.net");
    std::fs::copy(root().join("tests/decks/core/rc_corner.net"), &deck).unwrap();
    let mut cmd = Command::new(fs_spec::bin_exe!("fastspice"));
    cmd.arg("-b").arg(&deck).args(args);
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().starts_with("FASTSPICE_") {
            cmd.env_remove(k);
        }
    }
    let out = cmd.output_timeout().expect("spawn fastspice");
    assert!(
        out.status.success(),
        "{tag}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let raw = read_raw(&std::fs::read(deck.with_extension("raw")).unwrap()).expect("our raw");
    std::fs::remove_dir_all(&dir).ok();
    max_err(&raw.plots[0])
}

fn ltspice() -> f64 {
    let p = root().join("tests/fixtures/ltspice/core/rc_corner.raw");
    let raw = read_raw(&std::fs::read(&p).unwrap()).expect("LTspice raw");
    max_err(&raw.plots[0])
}

/// LT-compat follows LTspice, smoothing error included (LTspice 1.05e-3, ours 1.01e-3).
#[test]
fn compat_follows_ltspice_smoothing_error() {
    let lt = ltspice();
    assert!(lt > 5e-4 && lt < 2e-3, "LTspice error {lt:e}");
    for (tag, args) in [
        ("compat", &[][..]),
        ("compat-rel4", &["--option", "reltol=1e-4"][..]),
    ] {
        let e = ours(tag, args);
        assert!(
            e > 0.8 * lt && e < 1.25 * lt,
            "{tag}: {e:e} vs LTspice {lt:e}"
        );
    }
}

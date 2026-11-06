//! LTspice's default inductor damping: in `.tran`
//! (and its OP) every inductor element without an explicit `Rpar` gets `Rpar = (L/m) * 1e12` in
//! parallel; not in `.ac`; not on a capacitor's `Lser`; `Rpar=0` is no resistor and no default;
//! `.options fs_lrpar=0` / `--no-lrpar` turn it off. Decks `tests/decks/lrpar/`, LTspice 17.2.4
//! fixtures `tests/fixtures/ltspice/lrpar/` (lr_op = probe q5_d, lr_lser = probe q1_lser).
//! Skips when the decks are not present.

mod common;
use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::Command;

use fs_out::plot::{Column, Plot};
use fs_out::raw::{RawFile, read_raw};

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

fn real<'a>(p: &'a Plot, n: &str) -> &'a [f64] {
    match p.column(n) {
        Some(Column::Real(v)) => v,
        _ => panic!("no real column {n} in {:?}", p.names),
    }
}

/// Run deck `name` (with extra CLI args); None when the deck is missing.
fn run(name: &str, args: &[&str]) -> Option<RawFile> {
    let src = root().join(format!("tests/decks/lrpar/{name}.net"));
    if !fs_spec::test_input(&src) {
        return None;
    }
    let tag = args.join("").replace('-', "");
    let dir = std::env::temp_dir().join(format!("fs-e2e-lrpar-{name}{tag}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    std::fs::copy(&src, &deck).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .args(args)
        .output_timeout()
        .expect("spawn fastspice");
    assert!(
        out.status.success(),
        "{name}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let raw = read_raw(&std::fs::read(deck.with_extension("raw")).unwrap()).unwrap();
    std::fs::remove_dir_all(&dir).ok();
    Some(raw)
}

fn fixture(name: &str) -> RawFile {
    let p = root().join(format!("tests/fixtures/ltspice/lrpar/{name}.raw"));
    read_raw(&std::fs::read(p).unwrap()).unwrap()
}

fn rel(a: f64, b: f64) -> f64 {
    (a - b).abs() / b.abs()
}

/// The transient OP current I(V1) of the `lr_op*` decks.
#[test]
fn op_current_follows_the_damping_rule() {
    let lt = fixture("lr_op");
    let lt_i = real(&lt.plots[0], "i(v1)")[0];
    let cases: [(&str, &[&str], f64); 6] = [
        ("lr_op", &[], lt_i),
        ("lr_op_off", &[], -1e-3),
        ("lr_op", &["--no-lrpar"], -1e-3),
        ("lr_op_r0", &[], -1e-3),
        ("lr_op_rp", &[], -2e-3),
        ("lr_op_m2", &[], -2.002e-3),
    ];
    assert!(rel(lt_i, -1.001e-3) < 1e-12, "fixture {lt_i}");
    let mut bad = Vec::new();
    for (name, args, want) in cases {
        let Some(r) = run(name, args) else { return };
        let got = real(&r.plots[0], "i(v1)")[0];
        if rel(got, want) > 1e-12 {
            bad.push(format!("{name} {args:?}: I(V1) {got:e}, want {want:e}"));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// No default damping in `.ac`: |I(V1)| = 1/Rser at 1 Hz.
#[test]
fn ac_has_no_default_damping() {
    let Some(r) = run("lr_ac", &[]) else { return };
    let p = &r.plots[0];
    let Some(Column::Complex(i)) = p.column("i(v1)") else {
        panic!("no complex i(v1) in {:?}", p.names)
    };
    let mag = (i[0].re * i[0].re + i[0].im * i[0].im).sqrt();
    assert!(rel(mag, 1e-3) < 1e-9, "|I(V1)| {mag:e}");
}

/// A capacitor's Lser rings undamped as in LTspice (with the default Rpar = 1 kOhm the ring
/// amplitude at 190-200 ns would be ~9 % lower, probe q1).
#[test]
fn capacitor_lser_is_not_damped() {
    let amp = |p: &Plot| {
        let (t, v) = (real(p, "time"), real(p, "v(n)"));
        let w = t
            .iter()
            .zip(v)
            .filter(|(t, _)| **t >= 190e-9 && **t <= 200e-9)
            .map(|(_, v)| *v);
        let (lo, hi) = w.fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), v| {
            (fs_spec::fmin(lo, v), fs_spec::fmax(hi, v))
        });
        (hi - lo) / 2.0
    };
    let Some(r) = run("lr_lser", &[]) else { return };
    let ours = amp(&r.plots[0]);
    let lt = amp(&fixture("lr_lser").plots[0]);
    assert!(
        rel(ours, lt) < 0.02,
        "ring amplitude ours {ours:e} LTspice {lt:e}"
    );
}

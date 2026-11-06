//! End to end: behavioral-source `ddt`/`idt`/`sdt`/`delay` in `.ac`, `.noise`
//! and `.tf`, and duplicate `.func`, against LTspice 17.2.4 (`tests/decks/devprobe/tg_bfunc_*`,
//! `tg_func_dup`, `bp_*`; fixtures
//! `tests/fixtures/ltspice/devprobe/`). Numeric decks: every fixture column we write within
//! a relative tolerance (complex values as complex numbers, relative to
//! `max(|lt|, |ours|, 1e-12 * column peak)`), and `--mode check` (T0/T1 lockstep) passing.
//! Declines: exit code 3 with the feature key on stderr, where LTspice stops with a fatal error
//! (or, for `idt` in `.tf`, gives NaN).

mod common;
use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::Command;

use fs_out::plot::Column;

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

type Rows = Vec<Vec<(f64, f64)>>;

/// LTspice fixture: column names and rows of complex values (real data: im = 0).
fn fixture(name: &str) -> Option<(Vec<String>, Rows)> {
    let p = root().join(format!("tests/fixtures/ltspice/devprobe/{name}.json"));
    // absent: the workspace was packaged without tests/ (skip); present: must parse (Python's
    // json writes LTspice's NaN as a bare `NaN`)
    fs_spec::parse_test_input(p, |s| {
        let v: serde_json::Value = serde_json::from_str(&s.replace("NaN", "null")).ok()?;
        let names = v["names"]
            .as_array()?
            .iter()
            .map(|n| n.as_str().unwrap().to_lowercase())
            .collect();
        let rows = v["rows"]
            .as_array()?
            .iter()
            .map(|r| {
                r.as_array()
                    .unwrap()
                    .iter()
                    .map(|x| match x {
                        serde_json::Value::Array(c) => {
                            (c[0].as_f64().unwrap(), c[1].as_f64().unwrap())
                        }
                        x => (x.as_f64().unwrap_or(f64::NAN), 0.0),
                    })
                    .collect()
            })
            .collect();
        Some((names, rows))
    })
}

enum Out {
    Ok(fs_out::raw::RawFile),
    Fail(i32, String),
}

fn run(name: &str, mode: &str) -> Option<Out> {
    let src = root().join(format!("tests/decks/devprobe/{name}.net"));
    if !fs_spec::test_input(&src) {
        return None;
    }
    let dir = std::env::temp_dir().join(format!("fs-e2e-bp-{name}-{mode}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    std::fs::copy(&src, &deck).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .args(["--mode", mode])
        .output_timeout()
        .expect("spawn fastspice");
    let r = if out.status.success() {
        let raw = std::fs::read(deck.with_extension("raw")).expect("raw written");
        Out::Ok(fs_out::raw::read_raw(&raw).expect("raw readable"))
    } else {
        Out::Fail(
            out.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    };
    std::fs::remove_dir_all(&dir).ok();
    Some(r)
}

fn value(c: &Column, k: usize) -> (f64, f64) {
    match c {
        Column::Real(v) => (v[k], 0.0),
        Column::Complex(v) => (v[k].re, v[k].im),
    }
}

fn mag(z: (f64, f64)) -> f64 {
    fs_libm::hypot(z.0, z.1)
}

/// Columns that must be present in our raw (the others, e.g. LTspice's `ix(1:out)` subcircuit
/// pin currents, are compared when we write them).
fn required(n: &str) -> bool {
    n.starts_with("v(") || n == "gain" || n == "transfer_function" || n.contains("impedance")
}

/// Every fixture column within `tol`; returns the worst relative error.
fn compare(name: &str, tol: f64) {
    let Some((names, rows)) = fixture(name) else {
        eprintln!("skip {name}: fixture not present");
        return;
    };
    let Some(Out::Ok(rf)) = run(name, "run") else {
        panic!("{name}: fastspice failed");
    };
    let p = &rf.plots[0];
    let mut worst = (0.0, String::new());
    let mut cmp = 0;
    for (ci, n) in names.iter().enumerate() {
        let Some(col) = p.column(n) else {
            assert!(!required(n), "{name}: column {n} missing");
            continue;
        };
        assert_eq!(col.len(), rows.len(), "{name}: points of {n}");
        let peak = rows.iter().map(|r| mag(r[ci])).fold(0.0, fs_spec::fmax);
        for (k, r) in rows.iter().enumerate() {
            let (lt, us) = (r[ci], value(col, k));
            if mag(lt).is_nan() || mag(us).is_nan() {
                // LTspice's NaN (an idt's DC gain in .tf) must be ours too, and only there
                assert!(
                    mag(lt).is_nan() && mag(us).is_nan(),
                    "{name} {n}[{k}]: ours {us:?} vs LTspice {lt:?}"
                );
                cmp += 1;
                continue;
            }
            let d = mag((us.0 - lt.0, us.1 - lt.1));
            let den = fs_spec::fmax(fs_spec::fmax(mag(lt), mag(us)), 1e-12 * peak);
            let e = d / fs_spec::fmax(den, 1e-300);
            assert!(
                e.is_finite() || d == 0.0,
                "{name} {n}[{k}]: ours {us:?} vs LTspice {lt:?} not comparable"
            );
            cmp += 1;
            if e > worst.0 {
                worst = (e, format!("{n}[{k}] ours {us:?} lt {lt:?}"));
            }
        }
    }
    assert!(cmp > 0, "{name}: nothing compared");
    eprintln!("{name}: {cmp} values, worst {:.2e} {}", worst.0, worst.1);
    assert!(
        worst.0 <= tol,
        "{name}: worst {:.3e} > {tol:e}: {}",
        worst.0,
        worst.1
    );
    match run(name, "check") {
        Some(Out::Ok(_)) => {}
        Some(Out::Fail(c, e)) => panic!("{name} --mode check failed ({c}): {e}"),
        None => unreachable!(),
    }
}

/// Exit code 3 with `key` on stderr (a decline), and LTspice's fixture is fatal or NaN.
fn declines(name: &str, key: &str) {
    match run(name, "run") {
        None => eprintln!("skip {name}: deck not present"),
        Some(Out::Ok(_)) => panic!("{name}: ran, expected the decline {key}"),
        Some(Out::Fail(c, e)) => {
            assert_eq!(c, 3, "{name}: exit {c}, expected a decline {key}: {e}");
            assert!(e.contains(key), "{name}: {key} not on stderr: {e}");
        }
    }
}

const TOL: f64 = 1e-6;

#[test]
fn bfunc_ac_linearises_ddt_idt_delay_in_frequency() {
    // ddt -> jw, idt/sdt -> 1/(jw), delay/absdelay -> exp(-jw td) (v(b) = j31.42 at
    // 10 kHz)
    compare("tg_bfunc_ac", TOL);
}

#[test]
fn bfunc_ac_forms_nesting_ic_reset_outputs() {
    // chain rule through nesting and outer functions, ic ignored, reset at the OP -> d(ic),
    // variable td (no d/dtd term; td <= 0 -> exp(0)), lazy if, I= and R= outputs
    compare("bp_bfunc_ac_forms", TOL);
}

#[test]
fn bfunc_noise_gain_is_the_small_signal() {
    for d in ["tg_bfunc_noise_b", "tg_bfunc_noise_c", "tg_bfunc_noise_d"] {
        compare(d, TOL);
    }
}

#[test]
fn bfunc_with_if_in_ac_and_noise() {
    for d in [
        "bp_mix_m01",
        "bp_mix_m02",
        "bp_mix_m03",
        "bp_mix_m04",
        "bp_mix_m05",
        "bp_mix_m06",
        "bp_mix_m07",
        "bp_mix_m09",
        "bp_mix_m11",
        "bp_mix_m12",
        "bp_mix_m13",
        "bp_mix_m15",
        "bp_mix_m16",
        "bp_mix_m18",
        "bp_mix_m19",
    ] {
        compare(d, TOL);
    }
}

#[test]
fn bfunc_tf_ddt_and_delay_are_the_dc_limit() {
    for d in ["tg_bfunc_tf_b", "tg_bfunc_tf_d", "bp_tf_w", "bp_tf_z"] {
        compare(d, TOL);
    }
}

#[test]
fn bfunc_tf_idt_is_nan_where_it_matters() {
    // LTspice: NaN in the outputs depending on the idt (tg_bfunc_tf_c: transfer and output
    // impedance, bp_tf_x through a divider), finite in the others (input impedance; bp_tf_u)
    for d in ["tg_bfunc_tf_c", "bp_tf_x", "bp_tf_u"] {
        compare(d, TOL);
    }
}

#[test]
fn bfunc_tf_stateful_under_if_declines() {
    // LTspice: "Unsupported mixture of time dependent and arbitrary behavior" (fatal): a
    // stateful call under an if, a delay with a variable delay
    for d in ["bp_tf_v", "bp_mix_m10", "bp_mix_m20", "bp_tf_s", "bp_tf_t"] {
        declines(d, "lt:tf:bfunc:mixture");
    }
}

#[test]
fn func_duplicate_global_declines() {
    // LTspice: "Fatal Error: Duplicate definitions for f"
    for d in [
        "tg_func_dup",
        "bp_func_glob",
        "bp_func_arity",
        "bp_func_case",
        "bp_func_same",
        "bp_func_unused",
        "bp_func_param",
        "bp_func_param2",
    ] {
        declines(d, "lt:func:duplicate");
    }
}

#[test]
fn func_duplicate_scopes() {
    // a local .func shadows the global one, two subcircuits may both define f, and in one
    // subcircuit the first definition wins
    for d in [
        "bp_func_scope",
        "bp_func_twosub",
        "bp_func_insub",
        "bp_func_subparam",
    ] {
        compare(d, TOL);
    }
}

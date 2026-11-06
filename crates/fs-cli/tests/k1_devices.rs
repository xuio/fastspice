//! End to end through `fastspice -b`: ideal diodes, VSWITCH/ISWITCH/CSW switches
//! and Laplace sources on the public probe decks of `tests/decks/devprobe/`, against closed
//! forms (Laplace) and LTspice 17.2.4 measurements (fixtures `tests/fixtures/ltspice/devprobe/`,
//! the `.meas` lines of the deck's LTspice log). Skips when the decks are not packaged.

use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::Command;

use fs_out::log::{LogValue, decode_log, parse_log};
use fs_out::meas::Num;

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

struct Run {
    code: i32,
    stderr: String,
    meas: std::collections::BTreeMap<String, LogValue>,
    raw: Option<fs_out::raw::RawFile>,
}

/// Copy `tests/decks/devprobe/<name>.net` to a scratch directory and run `fastspice -b` on it.
fn run(name: &str, args: &[&str]) -> Option<Run> {
    let deck = root().join(format!("tests/decks/devprobe/{name}.net"));
    if !fs_spec::test_input(&deck) {
        eprintln!("skip {name}: decks not present");
        return None;
    }
    let tmp = fs_spec::tempdir::TempDir::new(&format!("fs-k1-e2e-{name}"));
    let dir = tmp.path();
    let local = dir.join(format!("{name}.net"));
    std::fs::copy(&deck, &local).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&local)
        .arg("--raw-double")
        .args(args)
        .output_timeout()
        .unwrap();
    let log = std::fs::read(dir.join(format!("{name}.log")))
        .map(|b| decode_log(&b))
        .unwrap_or_default();
    let raw = std::fs::read(dir.join(format!("{name}.raw")))
        .ok()
        .and_then(|b| fs_out::raw::read_raw(&b).ok());
    Some(Run {
        code: out.status.code().unwrap_or(-1),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        meas: parse_log(&log),
        raw,
    })
}

fn meas(r: &Run, n: &str) -> f64 {
    match r.meas.get(n) {
        Some(LogValue::Single(Some(Num::R(v)))) => *v,
        other => panic!("{n}: {other:?}\n{}", r.stderr),
    }
}

/// LTspice's value of measurement `n` from the fixture's log lines (`name: ...=value ...`).
fn lt_meas(fixture: &str, n: &str) -> Option<f64> {
    let p = root().join(format!("tests/fixtures/ltspice/devprobe/{fixture}.json"));
    let log: Vec<String> = fs_spec::parse_test_input(p, |s| {
        let fx: serde_json::Value = serde_json::from_str(s).ok()?;
        fx["log"]
            .as_array()?
            .iter()
            .map(|l| l.as_str().map(str::to_string))
            .collect()
    })?;
    // a measurement missing from LTspice's log is a per-name skip (the caller says so)
    let line = log.iter().find(|l| l.starts_with(&format!("{n}:")))?;
    // `WHEN` results print the instant after ` AT `; the others the value after `=`
    let rhs = match line.find(" AT ") {
        Some(p) => &line[p + 4..],
        None => line.split('=').nth(1)?,
    };
    rhs.split_whitespace().next()?.parse().ok()
}

/// Every listed measurement agrees with LTspice within `rtol` (relative) or `atol`.
fn against_ltspice(r: &Run, fixture: &str, names: &[&str], rtol: f64, atol: f64) {
    for n in names {
        let ours = meas(r, n);
        let Some(lt) = lt_meas(fixture, n) else {
            eprintln!("skip {n}: no LTspice value");
            continue;
        };
        assert!(
            (ours - lt).abs() <= rtol * lt.abs() + atol,
            "{fixture} {n}: fastspice {ours} LTspice {lt}"
        );
    }
}

#[test]
fn ideal_diodes_end_to_end() {
    let Some(r) = run("k1_e2e_id", &[]) else {
        return;
    };
    assert_eq!(r.code, 0, "{}", r.stderr);
    // LTspice prints 6 digits; ours differ by <= 1.1e-4 relative
    against_ltspice(
        &r,
        "k1_e2e_id",
        &["vo1max", "vo3min", "vbr", "vo2at"],
        2e-4,
        0.0,
    );
    // vo1min, the ripple minimum of an RC discharge just before D1 turns on, is a MIN over the
    // accepted points: it depends on where the points fall, not only on accuracy, so it is checked
    // against the converged value (the deck at a 5 ns maximum step: 1.88313)
    // instead of LTspice's sampled MIN: fastspice must be no farther from it than LTspice
    // (1.88565, 2.5e-3 off). The ideal-diode knee rules of 2026-10-12 put fastspice between
    // 1.88517 and 1.88576.
    const VO1MIN_CONVERGED: f64 = 1.88313;
    let ours = meas(&r, "vo1min");
    if let Some(lt) = lt_meas("k1_e2e_id", "vo1min") {
        assert!(
            (ours - VO1MIN_CONVERGED).abs() <= (lt - VO1MIN_CONVERGED).abs(),
            "k1_e2e_id vo1min: fastspice {ours} LTspice {lt} converged {VO1MIN_CONVERGED}"
        );
    }
    // the half-wave peak: 5 V - Vfwd 0.7 V - the 10 mOhm drop of the charging current
    let vo1max = meas(&r, "vo1max");
    assert!(vo1max < 4.3 && vo1max > 4.29, "{vo1max}");
}

/// Ideal diodes outside the original value range (idealdiode SPEC 1/2): a Ron = Roff
/// current limiter, a limited knee without a C1 join (a current jump at epsilon, driven straight
/// by the source), Ron = 0, and Ilimit = 0 / negative epsilon / Rrev = 0 / negative Revilimit.
#[test]
fn ideal_diode_value_ranges_end_to_end() {
    let Some(r) = run("k1_e2e_idv", &[]) else {
        return;
    };
    assert_eq!(r.code, 0, "{}", r.stderr);
    against_ltspice(
        &r,
        "k1_e2e_idv",
        &[
            "i1max", "i1min", "v1at", "i2max", "i2min", "i2at", "i2at2", "v3max", "v3min", "v4max",
            "v4min",
        ],
        2e-4,
        1e-9,
    );
}

#[test]
fn switches_end_to_end() {
    let Some(r) = run("k1_e2e_sw", &[]) else {
        return;
    };
    assert_eq!(r.code, 0, "{}", r.stderr);
    against_ltspice(
        &r,
        "k1_e2e_sw",
        &["t1on", "t1off", "t3on", "t4on", "t4off", "t5on", "v2max"],
        1e-4,
        0.0,
    );
    // CSW hysteresis: on at It+Ih = 0.7 mA (t = 0.7 ms), off at It-Ih = 0.3 mA (t = 1.7 ms)
    assert!((meas(&r, "t4on") - 0.7e-3).abs() < 2e-6);
    assert!((meas(&r, "t4off") - 1.7e-3).abs() < 2e-6);
    // VSWITCH Von=0.8/Voff=0.2 and ISWITCH Ion=0.8m/Ioff=0.2m are the same law
    assert_eq!(meas(&r, "t1on"), meas(&r, "t5on"));
}

type Wave = Box<dyn Fn(f64) -> f64>;

fn closed_forms() -> Vec<(&'static str, Wave)> {
    let t0 = 10e-6 + 0.5e-9; // middle of the 1 ns input edge
    let step =
        move |f: Wave| -> Wave { Box::new(move |t| if t < t0 { f(-1.0) } else { f(t - t0) }) };
    let first = |tau: f64, k: f64| {
        step(Box::new(move |x| {
            if x < 0.0 {
                0.0
            } else {
                k * (1.0 - fs_libm::exp(-x / tau))
            }
        }))
    };
    let wn = 3.94784176e+09f64.sqrt();
    let zeta = 37699.1118 / (2.0 * wn);
    let wd = wn * (1.0 - zeta * zeta).sqrt();
    vec![
        ("v(o1)", first(1e-4, 1.0)),
        (
            "v(o2)",
            step(Box::new(move |x| {
                if x < 0.0 {
                    return 0.0;
                }
                1.0 - fs_libm::exp(-zeta * wn * x)
                    * (fs_libm::cos(wd * x)
                        + zeta / (1.0 - zeta * zeta).sqrt() * fs_libm::sin(wd * x))
            })),
        ),
        (
            "v(o3)",
            step(Box::new(|x| {
                if x < 0.0 {
                    0.0
                } else {
                    1.0 + 3.0 * fs_libm::exp(-x / 5e-5)
                }
            })),
        ),
        ("v(o6)", first(3e-5, 1.0)),
        ("v(o7)", first(1e-4, 1.0)),
        ("v(o8)", first(2e-5, 1.0)),
    ]
}

#[test]
fn laplace_end_to_end() {
    let Some(r) = run("k1_e2e_lap", &[]) else {
        return;
    };
    assert_eq!(r.code, 0, "{}", r.stderr);
    let e1 = 1.0 - fs_libm::exp(-1.0);
    for (n, want, tol) in [
        ("v1a", e1, 1e-4),
        ("v1b", 1.0 - fs_libm::exp(-3.0), 1e-4),
        ("t50", 10.0005e-6 + 1e-4 * fs_libm::log(2.0), 1e-8),
        ("v2end", 1.0, 1e-4),
        ("v3a", 1.0 + 3.0 * fs_libm::exp(-1.0), 5e-4),
        ("v3end", 1.0, 1e-4),
        ("v6a", e1, 5e-4),
        ("v7a", e1, 1e-4),
        ("v8a", e1, 5e-4),
    ] {
        let got = meas(&r, n);
        assert!(
            (got - want).abs() <= tol,
            "{n}: {got} vs closed form {want}"
        );
    }
    // overshoot of the zeta = 0.3 second-order step
    let zeta = 37699.1118 / (2.0 * 3.94784176e+09f64.sqrt());
    let os = 1.0 + fs_libm::exp(-std::f64::consts::PI * zeta / (1.0 - zeta * zeta).sqrt());
    assert!((meas(&r, "v2max") - os).abs() < 5e-4);
    // whole waveforms against the closed forms (the raw holds modified-trap smoothed rows)
    let raw = r.raw.as_ref().expect("raw");
    let p = &raw.plots[0];
    let t = p.x();
    for (n, f) in closed_forms() {
        let Some(fs_out::Column::Real(v)) = p.column(n) else {
            panic!("no column {n}")
        };
        let mut acc = fs_testkit::Worst::new();
        for (k, &tk) in t.iter().enumerate() {
            if (tk - 10e-6).abs() < 3e-6 {
                continue; // the input edge
            }
            acc.add((v[k] - f(tk)).abs(), tk);
        }
        let worst = acc.result(n, 10);
        assert!(
            worst.0 < 1e-3,
            "{n}: max error {:e} at t={}",
            worst.0,
            worst.1
        );
    }
}

/// The Laplace OP is `H(0)*u` for both input forms (LTspice: the `LAPLACE {in} = {H}` form's
/// OP ignores H; documented deviation).
#[test]
fn laplace_op() {
    let Some(r) = run("lap_op", &[]) else {
        return;
    };
    assert_eq!(r.code, 0, "{}", r.stderr);
    let raw = r.raw.as_ref().expect("raw");
    let p = &raw.plots[0];
    for (n, want) in [
        ("v(o1)", 1.0),
        ("v(o2)", 0.5),
        ("v(o3)", 1.5),
        ("v(o4)", 2.0),
        ("v(o5)", 1.0),
    ] {
        let Some(fs_out::Column::Real(v)) = p.column(n) else {
            panic!("no column {n}")
        };
        assert_eq!(v[0], want, "{n}");
    }
}

/// A pole at s = 0 is declined like LTspice's fatal "The Laplacian is singular at DC.".
#[test]
fn laplace_integrator_declined() {
    let Some(r) = run("lap_int", &[]) else {
        return;
    };
    assert_eq!(r.code, 3, "{}", r.stderr);
    assert!(r.stderr.contains("lt:laplace:singular-dc"), "{}", r.stderr);
}

/// `id_val3` holds the ideal-diode values LTspice 17.2.4 accepts but fastspice declines
/// on purpose (idealdiode SPEC 1: negative resistances, overlapping knees). The whole deck exits
/// rc 3 with the decline code and the reason on stderr, never a silent result.
#[test]
fn ideal_diode_negative_r_declined() {
    let Some(r) = run("id_val3", &[]) else {
        return;
    };
    assert_eq!(r.code, 3, "{}", r.stderr);
    assert!(r.stderr.contains("lt:model:D:ideal:value"), "{}", r.stderr);
    assert!(
        r.stderr
            .contains("Ron, Roff and Rrev must be positive and finite"),
        "{}",
        r.stderr
    );
    assert!(r.raw.is_none(), "a declined deck writes no raw");
}

/// Check mode (T0 and T1 in lockstep through the whole engine) agrees on every deck.
#[test]
fn check_mode() {
    for d in ["k1_e2e_id", "k1_e2e_sw", "k1_e2e_lap"] {
        let Some(r) = run(d, &["--mode", "check"]) else {
            return;
        };
        assert_eq!(r.code, 0, "{d}: {}", r.stderr);
    }
}

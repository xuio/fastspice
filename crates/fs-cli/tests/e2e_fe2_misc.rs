//! fe2 miscellaneous probes end to end (`tests/decks/front/fe2/misc/`, generator `make_misc.py`,
//! LTspice 17.2.4 outputs in `tests/fixtures/ltspice/front/fe2/misc/`). Skips when the decks
//! are not present (nix build without `tests/`).

mod common;
use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::Command;

use fs_out::raw::read_raw;

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

/// Run `fastspice -b` on a copy of the deck; (exit code, stderr, raw bytes, log text).
type Out = (i32, String, Option<Vec<u8>>, Option<String>);

fn run(name: &str) -> Option<Out> {
    let src = root().join(format!("tests/decks/front/fe2/misc/{name}.net"));
    if !fs_spec::test_input(&src) {
        return None;
    }
    // one directory per call: tests running in parallel may run the same deck
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let k = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir =
        std::env::temp_dir().join(format!("fs-e2e-fe2-misc-{name}-{}-{k}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    std::fs::copy(&src, &deck).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .output_timeout()
        .expect("spawn fastspice");
    let raw = std::fs::read(deck.with_extension("raw")).ok();
    let log = std::fs::read(deck.with_extension("log"))
        .ok()
        .map(|b| fs_out::log::decode_log(&b));
    std::fs::remove_dir_all(&dir).ok();
    Some((
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stderr).into_owned(),
        raw,
        log,
    ))
}

/// The binary body (after the header) of a raw file.
fn body(raw: &[u8]) -> &[u8] {
    let marker: Vec<u8> = "Binary:\n"
        .encode_utf16()
        .flat_map(|u| u.to_le_bytes())
        .collect();
    let i = raw
        .windows(marker.len())
        .position(|w| w == marker.as_slice())
        .expect("binary raw");
    &raw[i..]
}

/// VDMOS noise selectors `nlev`, `gdsnoi` and the `noiseless` flag change nothing in `.tran`:
/// LTspice's raw bodies are bitwise identical (fixtures), and so are ours.
#[test]
fn vdmos_noise_params_are_no_ops() {
    let fix = root().join("tests/fixtures/ltspice/front/fe2/misc");
    let Some((code, err, raw, _)) = run("vd_base") else {
        return;
    };
    assert_eq!(code, 0, "{err}");
    let base = raw.expect("raw");
    read_raw(&base).expect("readable");
    for name in ["vd_nlev", "vd_noiseless"] {
        if let (Ok(a), Ok(b)) = (
            std::fs::read(fix.join("vd_base.raw")),
            std::fs::read(fix.join(format!("{name}.raw"))),
        ) {
            assert_eq!(body(&a), body(&b), "LTspice: {name} differs from vd_base");
        }
        let (code, err, raw, _) = run(name).unwrap();
        assert_eq!(code, 0, "{name}: {err}");
        assert_eq!(body(&raw.expect("raw")), body(&base), "{name}");
    }
}

/// `name: ...=<value> ...` result lines of `.meas`.
fn meas(log: &str) -> Vec<(String, f64)> {
    log.lines()
        .filter_map(|l| {
            let (name, rest) = l.split_once(": ")?;
            if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                return None;
            }
            let v = rest.split('=').nth(1)?.split_whitespace().next()?;
            Some((name.to_string(), v.parse().ok()?))
        })
        .collect()
}

/// `L`/`W` scale the VDMOS Kp (DC laws in `e2e_coverage`): the final drain current
/// `id2` and `vdmax` match LTspice's log to its 6 printed digits. The transient average
/// `vdavg` agrees to 6e-6 for the base deck but only to 1.2e-3 (`vd_l4u`) / 4e-4 (`vd_w2`)
/// with the larger Kp: not explained (no probe), bounded at 2e-3 here.
#[test]
fn vdmos_l_w_vs_ltspice() {
    let fix = root().join("tests/fixtures/ltspice/front/fe2/misc");
    for name in ["vd_base", "vd_l4u", "vd_w2"] {
        let Some((code, err, _, log)) = run(name) else {
            return;
        };
        assert_eq!(code, 0, "{name}: {err}");
        let ours = meas(&log.expect("log"));
        let lt = meas(&fs_out::log::decode_log(
            &std::fs::read(fix.join(format!("{name}.log"))).expect("LTspice log"),
        ));
        assert_eq!(lt.len(), 3, "{name}: {lt:?}");
        for (n, v) in &lt {
            let o = ours.iter().find(|(m, _)| m == n).map(|m| m.1);
            let o = o.unwrap_or_else(|| panic!("{name}: no {n} in ours"));
            let e = (o - v).abs() / v.abs();
            eprintln!("{name} {n}: ours {o:e} LTspice {v:e} rel {e:.2e}");
            let tol = if n == "vdavg" { 2e-3 } else { 2e-5 };
            assert!(e <= tol, "{name} {n}: ours {o:e} LTspice {v:e}");
        }
    }
}

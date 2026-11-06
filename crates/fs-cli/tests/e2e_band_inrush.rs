//! An inrush-type current peak about 2 us wide, reached on a 2 us
//! maxstep grid (`tests/decks/guards/band_inrush_peak.net`: a supply ramp-down into an input
//! filter with a 100 p common-mode-choke capacitor and a bidirectional 7 A tanh limiter). The
//! step across the peak gets a charge-LTE estimate of about 0.52 h: LTspice's acceptance
//! (`newh > 0.9 h`) rejects it and resolves the peak; fastspice's band rule (`newh > 0.5 h`)
//! accepted it and missed the peak by 2.8 % and 4.6 us (silent-wrong on a
//! private deck, margin 0.295 vs LTspice 0.033). Fixture: LTspice 17.2.4 logs
//! `tests/fixtures/ltspice/guards/band_inrush_peak{,_ms10}.log`. Skips when the
//! deck is not present.

mod common;
use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::Command;

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

/// The value of `.meas` `name` in an LTspice-style log (`ipk: MAX(abs(i(b1)))=7.57 FROM ..`,
/// `tpk: abs(i(b1))=ipk AT 4.28e-05`).
fn meas(log: &str, name: &str) -> f64 {
    let l = log
        .lines()
        .find(|l| l.starts_with(&format!("{name}:")))
        .unwrap_or_else(|| panic!("no .meas {name} in the log:\n{log}"));
    let v = match l.find(" AT ") {
        Some(k) => &l[k + 4..],
        None => l.split('=').nth(1).unwrap(),
    };
    v.split_whitespace().next().unwrap().parse().unwrap()
}

/// LTspice 17.2.4's `.meas` value from the committed log.
fn lt_meas(deck: &str, name: &str) -> f64 {
    let p = root().join(format!("tests/fixtures/ltspice/guards/{deck}.log"));
    meas(&fs_out::log::decode_log(&std::fs::read(p).unwrap()), name)
}

/// `fastspice -b --no-raw` on the deck with `args`; its log, or None without the deck.
fn run(deck: &str, args: &[&str]) -> Option<String> {
    let text = fs_spec::read_test_input(root().join(format!("tests/decks/guards/{deck}.net")))?;
    let tag = args.join("").replace(['-', '='], "");
    let dir = std::env::temp_dir().join(format!("fs-e2e-bandin{tag}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join(format!("{deck}.net"));
    std::fs::write(&p, text).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&p)
        .arg("--no-raw")
        .args(args)
        .output_timeout()
        .expect("spawn fastspice");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let log = fs_out::log::decode_log(&std::fs::read(p.with_extension("log")).unwrap());
    std::fs::remove_dir_all(&dir).ok();
    Some(log)
}

/// The peak within 1.5 % of LTspice's and its time within 0.5 us (the peak's width is about
/// 2 us; a missed peak lands 4.6 us late on the tail). Measured: LTspice 7.57138 at 42.835 us
/// (maxstep 0.2 us: 7.58913); fastspice with LTspice's acceptance 7.53633 at 42.879 us; LTspice
/// itself spans 7.543..7.576 and fastspice 7.479..7.539 when the ramp moves by 0.5..1.5 us
/// (grid phase, both under-resolve a 2 us peak on a 2 us grid; probes).
fn check(what: &str, log: &str) {
    let (lt_i, lt_t) = (
        lt_meas("band_inrush_peak", "ipk"),
        lt_meas("band_inrush_peak", "tpk"),
    );
    let (i, t) = (meas(log, "ipk"), meas(log, "tpk"));
    assert!(
        (i / lt_i - 1.0).abs() <= 0.015 && (t - lt_t).abs() <= 0.5e-6,
        "{what}: ipk {i} at {t}, LTspice {lt_i} at {lt_t}"
    );
}

#[test]
fn band_inrush_peak_with_ltspice_acceptance() {
    let Some(log) = run("band_inrush_peak", &["--option", "fs_accept09=1"]) else {
        return;
    };
    check("fs_accept09=1", &log);
    // the converged reference agrees with LTspice's to 0.1 %
    let Some(ms) = run("band_inrush_peak_ms10", &[]) else {
        return;
    };
    let (i, lt) = (meas(&ms, "ipk"), lt_meas("band_inrush_peak_ms10", "ipk"));
    assert!(
        (i / lt - 1.0).abs() <= 0.001,
        "maxstep 0.2 us: ipk {i}, LTspice {lt}"
    );
}

/// Red at f8b6d93b (7.36137 at 47.43 us, the band rule missed the peak); green at daa42f5c
/// under the default band rule (7.5224 at 43.12 us): a change between those
/// commits (not bisected) resolves it without `fs_accept09=1`.
#[test]
fn band_inrush_peak_default() {
    let Some(log) = run("band_inrush_peak", &[]) else {
        return;
    };
    check("default", &log);
}

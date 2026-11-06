//! A-device parameter forms LTspice-bundled models use (probes
//! `tests/decks/front/fe2/adevform/*.net`, LTspice 17.2.4 fixtures
//! `tests/fixtures/ltspice/front/fe2/adevform/`): a number without a parameter name
//! (`VARISTOR 1`, `OTA 200m`: ignored), `name value` without `=` (`td 10n`), `table (..)`
//! with a blank, and the OTA current table (`tbl=(..)`, `G=table(x y ..)`).
//! Skips when the decks are not present (nix build without `tests/`).

mod common;
use fs_out::log::{LogValue, decode_log, parse_log};
use fs_out::meas::Num;
use fs_spec::OutputTimeout as _;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Command;

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

fn decks() -> PathBuf {
    root().join("tests/decks/front/fe2/adevform")
}

fn have() -> bool {
    fs_spec::test_input(&decks().join("af_va.net"))
}

struct Run {
    code: i32,
    stderr: String,
    log: String,
}

/// `fastspice -b` on a copy of the deck.
fn run(name: &str) -> Run {
    let dir = std::env::temp_dir().join(format!("fs-e2e-adevform-{name}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    std::fs::copy(decks().join(format!("{name}.net")), &deck).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .output_timeout()
        .expect("spawn fastspice");
    let log = std::fs::read(deck.with_extension("log"))
        .map(|b| decode_log(&b))
        .unwrap_or_default();
    std::fs::remove_dir_all(&dir).ok();
    Run {
        code: out.status.code().unwrap_or(-1),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        log,
    }
}

fn lt_log(name: &str) -> String {
    let p = root().join(format!(
        "tests/fixtures/ltspice/front/fe2/adevform/{name}.log"
    ));
    decode_log(&std::fs::read(&p).unwrap_or_else(|_| panic!("{}", p.display())))
}

fn val(m: &BTreeMap<String, LogValue>, k: &str, who: &str) -> f64 {
    match m.get(k) {
        Some(LogValue::Single(Some(Num::R(v)))) => *v,
        x => panic!("{who} {k}: {x:?}"),
    }
}

/// Our `.meas` results and LTspice's for a deck that runs in both.
fn both(name: &str) -> (BTreeMap<String, LogValue>, BTreeMap<String, LogValue>) {
    let r = run(name);
    assert_eq!(r.code, 0, "{name}: {}", r.stderr);
    let lt = lt_log(name);
    assert!(!lt.contains("Fatal Error"), "{name}: LTspice log {lt}");
    (parse_log(&r.log), parse_log(&lt))
}

/// `VARISTOR 3` is `VARISTOR` (the number is ignored, a later `G=5` applies) and
/// `table (0 0 4 2)` is `table(0 0 4 2)`: every current equals LTspice's (static law)
/// and the pairs are bitwise equal in our run.
#[test]
fn varistor_forms() {
    if !have() {
        return;
    }
    let (ours, lt) = both("af_va");
    for k in 1..=6 {
        let m = format!("i{k}");
        let (a, b) = (val(&ours, &m, "ours"), val(&lt, &m, "LTspice"));
        assert!(
            (a - b).abs() <= 1e-15 + 1e-9 * b.abs(),
            "{m}: ours {a} LTspice {b}"
        );
    }
    for (x, y) in [("i2", "i3"), ("i5", "i4")] {
        assert_eq!(
            val(&ours, x, "ours").to_bits(),
            val(&ours, y, "ours").to_bits(),
            "{x} vs {y}"
        );
    }
}

/// `OTA 200m linear` is `OTA linear` (g = 1) and `OTA 200m Iout=2` uses g = 1: the currents
/// along an input ramp follow LTspice's (OTA static law).
#[test]
fn ota_number_without_name() {
    if !have() {
        return;
    }
    let (ours, lt) = both("af_ota_pos");
    let mut n = 0;
    for k in [1, 2, 3, 9] {
        // absolute floor scaled to the series (currents up to ~100 A): at the zero crossing
        // both simulators return rounding noise (b2_5: ours -3e-9, LTspice 1e-9)
        let span = (0..13)
            .map(|j| val(&lt, &format!("b{k}_{j}"), "LTspice").abs())
            .fold(0.0, fs_spec::fmax);
        // A9 (Iout=2) follows a curved limiting law that `.meas FIND` interpolates between
        // time points: LTspice's own values are off-symmetric by 1.9e-3 (b9_3 0.920866 at
        // V(a) = -1, b9_8 -0.919099 at +1), so the linear ones keep 1e-3 and A9 gets 5e-3,
        // with an absolute floor of 1e-4 of its range (interpolation error is absolute in the
        // curve's scale: b9_5 at the zero crossing ours -5.8e-5, LTspice -5.3e-5)
        let (rel, floor) = if k == 9 { (5e-3, 1e-4) } else { (1e-3, 1e-9) };
        for j in 0..13 {
            let m = format!("b{k}_{j}");
            let (a, b) = (val(&ours, &m, "ours"), val(&lt, &m, "LTspice"));
            assert!(
                (a - b).abs() <= floor * span + rel * b.abs(),
                "{m}: ours {a} LTspice {b}"
            );
            n += 1;
        }
    }
    assert_eq!(n, 52);
    for j in 0..13 {
        let (x, y) = (format!("b2_{j}"), format!("b3_{j}"));
        assert_eq!(
            val(&ours, &x, "ours").to_bits(),
            val(&ours, &y, "ours").to_bits(),
            "{x} vs {y}"
        );
    }
}

/// `td 10n`, `Trise 10n` and `Tfall 20n` without `=` are the `=` forms: bitwise equal edge
/// times in our run, each within the deck's max step (1 ns) of LTspice's (the step edges of
/// `td` without `Trise` resolve to the time step: r1 ours 110.52 ns, LTspice 110.16 ns).
#[test]
fn name_value_without_equals() {
    if !have() {
        return;
    }
    let (ours, lt) = both("af_kv");
    for k in 1..=8 {
        for e in ["r", "f"] {
            let m = format!("{e}{k}");
            let (a, b) = (val(&ours, &m, "ours"), val(&lt, &m, "LTspice"));
            assert!((a - b).abs() <= 1e-9, "{m}: ours {a} LTspice {b}");
        }
    }
    for (x, y) in [
        ("r2", "r1"),
        ("f2", "f1"),
        ("r5", "r4"),
        ("f5", "f4"),
        ("f6", "f7"),
    ] {
        assert_eq!(
            val(&ours, x, "ours").to_bits(),
            val(&ours, y, "ours").to_bits(),
            "{x} vs {y}"
        );
    }
    // the name matters: without `Tfall 20n` the falling edge moves (LTspice too)
    assert!(val(&lt, "f8", "LTspice") != val(&lt, "f7", "LTspice"));
}

/// The OTA current table in every form LTspice accepts runs:
/// `tbl=(..)` is `G=table(..)` and `table (..)` is `table(..)` bitwise in our run, and the
/// points away from the table corners equal LTspice's (its corner rows are the waveform
/// compression of this deck's default `plotwinsize` and the 4.14 output smoothing, not a device
/// law; the law itself is compared in e2e_ota `s_tbl`, `d_tbl`, `t_tbl`).
#[test]
fn ota_table_forms_run() {
    if !have() {
        return;
    }
    let (ours, lt) = both("af_ota_tbl");
    for j in 0..13 {
        for (x, y) in [(4, 5), (6, 7)] {
            let (x, y) = (format!("b{x}_{j}"), format!("b{y}_{j}"));
            assert_eq!(
                val(&ours, &x, "ours").to_bits(),
                val(&ours, &y, "ours").to_bits(),
                "{x} vs {y}"
            );
        }
    }
    let flat = (0..=6)
        .map(|j| format!("b4_{j}"))
        .chain(["b6_4".to_string()])
        .chain((7..=12).map(|j| format!("b6_{j}")))
        .chain((4..=12).map(|j| format!("b8_{j}")));
    let mut n = 0;
    for m in flat {
        let (a, b) = (val(&ours, &m, "ours"), val(&lt, &m, "LTspice"));
        assert!(
            (a - b).abs() <= 1e-18 + 1e-9 * b.abs(),
            "{m}: ours {a} LTspice {b}"
        );
        n += 1;
    }
    assert_eq!(n, 23);
}

/// devprobe b3_3node: a BSIM3 M card with three nodes. LTspice stops (it reads the model name
/// as the bulk node: "Unable to find definition of model"); we refuse the card.
#[test]
fn bsim3_three_nodes_is_refused_like_ltspice() {
    let Some(r) = common::try_run_deck_with("b3_3node", &[], |t| t) else {
        return;
    };
    let e = r.err().expect("b3_3node must not run");
    assert!(e.contains("syntax:elem:M"), "{e}");
    let fx = std::fs::read_to_string(root().join("tests/fixtures/ltspice/devprobe/b3_3node.json"))
        .unwrap();
    assert!(fx.contains("\"returncode\": 255") && fx.contains("Unable to find definition"));
}

/// (deck af_pos): a number right after the type is ignored on every
/// A-device type (BUF, AND, SCHMITT, DFLOP, COUNTER, SAMPLEHOLD, MODULATOR, DAC5): each pair
/// `x1` (without) / `x2` (with `0.37`) is bitwise equal in our run and equal in LTspice's; a
/// number after a bare `table(..)` continues the list (`DAC5 0.5 table(100 200) 0.37` is
/// `DAC5 table(100 200 0.37)`), whose resistive divider equals LTspice's.
#[test]
fn number_after_type_is_ignored() {
    if !have() {
        return;
    }
    let (ours, lt) = both("af_pos");
    let mut n = 0;
    for tag in ["bu0", "an1", "sc2", "df3", "co4", "sa5", "mo6", "da7"] {
        for j in 0..15 {
            let (x, y) = (format!("{tag}1_{j}"), format!("{tag}2_{j}"));
            assert_eq!(
                val(&ours, &x, "ours").to_bits(),
                val(&ours, &y, "ours").to_bits(),
                "{x} vs {y}"
            );
            assert_eq!(val(&lt, &x, "LTspice"), val(&lt, &y, "LTspice"), "LT {x}");
            n += 1;
        }
    }
    assert_eq!(n, 120);
    // the divider follows `Vb` (a 0.37 MHz sine), so `find .. at=` interpolates it linearly
    // between time points (<= ~4e-5 V on this 5 ns grid) and LTspice's log has 6 digits; a
    // wrong table entry (0.37 vs 200 ohm) moves the output by up to 0.8 V
    for j in 0..15 {
        let m = format!("da72_{j}");
        let (a, b) = (val(&ours, &m, "ours"), val(&lt, &m, "LTspice"));
        assert!((a - b).abs() <= 1e-4, "{m}: ours {a} LTspice {b}");
    }
}

/// A number after a named parameter (`BUF Vhigh=5 0.37`) is LTspice-fatal ("Unknown
/// parameter"); a number continuing a VARISTOR table to an odd count is LTspice-fatal ("a
/// table needs to be followed by pairs"). We refuse both.
#[test]
fn late_number_is_refused_like_ltspice() {
    if !have() {
        return;
    }
    for (name, key, lt_msg) in [
        ("af_pos_late", "lt:adev:positional", "Unknown parameter"),
        ("af_pos_vodd", "lt:adev:VARISTOR:table", "pairs of numbers"),
    ] {
        let r = run(name);
        assert_eq!(r.code, 3, "{name}: {}", r.stderr);
        assert!(r.stderr.contains(key), "{name}: {}", r.stderr);
        let lt = lt_log(name);
        assert!(
            lt.contains("Fatal Error") && lt.contains(lt_msg),
            "{name}: {lt}"
        );
    }
}

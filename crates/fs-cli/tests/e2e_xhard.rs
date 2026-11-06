//! free hard switches (`.options fs_xhard`)
//! against LTspice 17.2.4 (fixture
//! `tests/fixtures/ltspice/devprobe/xh_swspike.json`).
mod common;
use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::Command;

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

/// `fastspice -b --stats --mode <mode>` on `text` in a fresh directory: (log, [xhcuts,
/// xhunlatch, xhlatched, rejected]).
fn run(name: &str, text: &str, mode: &str) -> (String, [u64; 4]) {
    let dir =
        std::env::temp_dir().join(format!("fs-e2e-xhard-{name}-{mode}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    std::fs::write(&deck, text).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .args(["-b", "--stats", "--mode", mode])
        .arg(&deck)
        .output_timeout()
        .expect("spawn fastspice");
    assert!(
        out.status.success(),
        "{name} {mode}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let log = std::fs::read(deck.with_extension("log"))
        .map(|b| fs_out::log::decode_log(&b))
        .unwrap_or_default();
    let stats: serde_json::Value = std::fs::read_to_string(deck.with_extension("stats.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(serde_json::Value::Null);
    std::fs::remove_dir_all(&dir).ok();
    let n = |k: &str| stats[k].as_u64().unwrap_or(u64::MAX);
    (
        log,
        [n("xhcuts"), n("xhunlatch"), n("xhlatched"), n("rejected")],
    )
}

/// The value of `.meas` `name` in an LTspice-style log line (`vport: MAX(...)=6595 FROM ...`).
fn meas<'a>(mut lines: impl Iterator<Item = &'a str>, name: &str) -> f64 {
    let l = lines
        .find(|l| l.to_ascii_lowercase().starts_with(&format!("{name}:")))
        .unwrap_or_else(|| panic!("no .meas {name}"));
    let v = l
        .split('=')
        .nth(1)
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap();
    v.parse().unwrap()
}

/// A hysteretic SW driven by a PULSE (no A-device) closes a charged 150 pF onto a node
/// of a few pF. With the flip of a rejected attempt carried by the step-13 latch, the shorter
/// retry closed the switch at V(ctl) = 2.01 V (below Vt+Vh = 2.1 V) inside an order-2 step and
/// the next steps integrated across the closing spike: max |V(port)| 4921 V at the deck's
/// maxstep against LTspice's 6595 V (-25 %). LTspice homes in on the control crossing and
/// closes at 2.1 V. Default (`fs_xhard=2`): the rejected attempt's flip is not carried; within
/// 1 % of LTspice, in check mode (T0 and T1 in lockstep), with no cut. `fs_xhard=1` (the cut of
/// a latched flip, h/8 order 1) is within 1 % too.
#[test]
fn free_hard_switch_flip_is_not_carried_out_of_a_rejected_attempt() {
    let Some(text) = fs_spec::read_test_input(root().join("tests/decks/devprobe/xh_swspike.net"))
    else {
        eprintln!("skip: deck not present");
        return;
    };
    let fix = root().join("tests/fixtures/ltspice/devprobe/xh_swspike.json");
    let j: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(fix).unwrap()).unwrap();
    let lt_lines: Vec<&str> = j["log"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|l| l.as_str())
        .collect();
    let lt = meas(lt_lines.iter().copied(), "vport");
    // the two fs_xhard variants run with the charge-unit G3 off: its
    // trapezoidal-ringing damping at the closing spike masks the carried flip (both variants
    // 6754.79 with G3 on); the default run (`ours`, G3 on) is checked against
    // LTspice below
    let with = |v: u32| {
        text.replace(
            "\n.end",
            &format!("\n.options fs_xhard={v} fs_g3units=0\n.end"),
        )
    };

    let (log, c) = run("xh_swspike", &text, "check");
    let ours = meas(log.lines(), "vport");
    // the contrast run also switches off the band voltage-jump guard (`fs_bandv`)
    // it rejects one band step at the closing spike (band_vrej 1 with fs_xhard=0)
    // and so partly hides the carried flip this contrast is about
    let off = with(0).replace("\n.end", "\n.options fs_bandv=0\n.end");
    let (log0, c0) = run("xh_swspike_off", &off, "run");
    let base = meas(log0.lines(), "vport");
    let (log1, c1) = run("xh_swspike_cut", &with(1), "run");
    let cut = meas(log1.lines(), "vport");
    eprintln!(
        "vport ours {ours} {c:?} fs_xhard=0 {base} {c0:?} fs_xhard=1 {cut} {c1:?} LTspice {lt}"
    );
    assert!(
        ((ours - lt) / lt).abs() < 0.01,
        "vport {ours} vs LTspice {lt}"
    );
    assert!(
        ((cut - lt) / lt).abs() < 0.01,
        "fs_xhard=1 {cut} vs LTspice {lt}"
    );
    // the red side: with the flip carried the spike is integrated over
    assert!(
        ((base - lt) / lt).abs() > 0.15,
        "fs_xhard=0 {base} vs LTspice {lt}"
    );
    assert_eq!(c0[..3], [0, 0, 0]);
    // default: no cut, no latched free flip; at most one dropped flip per rejected attempt
    // (`xhunlatch` counts once per retry), at least one. With the switch-crossing location
    // (default since v1.0.3) the closing takes more rejected attempts: xhunlatch 19 vs 11
    // with fs_swloc=0, rejected attempts 19 vs 12, vport closer to LTspice
    // (6580.14 vs 6573.77)
    assert_eq!((c[0], c[2]), (0, 0), "{c:?}");
    assert!(
        c[1] >= 1 && c[1] <= c[3],
        "xhunlatch {} rejected attempts {}",
        c[1],
        c[3]
    );
    // fs_xhard=1: at most one cut per accepted flip point
    assert!((1..=2).contains(&c1[0]), "xhcuts {}", c1[0]);
}

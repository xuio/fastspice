//! Large-step node-voltage cut (`.options fs_vgrow`) end to end.

mod common;

use common::*;

/// LTspice 17.2.4's `vmin` (`.meas tran vmin MIN V(out)`) from the fixture's log lines.
fn lt_vmin(name: &str) -> Option<f64> {
    let p = root().join(format!("tests/fixtures/ltspice/devprobe/{name}.json"));
    fs_spec::parse_test_input(&p, |s| {
        let v: serde_json::Value = serde_json::from_str(s).ok()?;
        v["log"].as_array()?.iter().find_map(|l| {
            let l = l.as_str()?.to_ascii_lowercase();
            let r = l.strip_prefix("vmin:")?.split('=').nth(1)?;
            r.split_whitespace().next()?.parse().ok()
        })
    })
}

/// The smallest `v(out)` over all raw points of the deck's single plot.
fn fs_vmin(run: &Run) -> f64 {
    let Some(fs_out::plot::Column::Real(v)) = run.plots[0].column("v(out)") else {
        panic!("v(out) missing");
    };
    v.iter().copied().fold(f64::INFINITY, fs_spec::fmin)
}

/// vgrow_dip: a 50 ms dip (0.1 V) on a node no charge state follows, 23 s into a quiet stretch
/// of maxstep (0.098 s) steps. Before the cut fastspice stepped over most of it (min 0.618 V
/// at ab13ecdc); LTspice resolves it (min 0.116 V). `fs_vgrow=0` keeps the old acceptance.
#[test]
fn vgrow_resolves_dip_after_quiet_stretch() {
    let Some(run) = run_deck("vgrow_dip", &["--raw-double"]) else {
        eprintln!("skip: decks not present");
        return;
    };
    // the deck is present, so its fixture must be too (no vacuous pass)
    let lt = lt_vmin("vgrow_dip").expect("fixture devprobe/vgrow_dip.json with a vmin line");
    let ours = fs_vmin(&run);
    eprintln!("vgrow_dip: ours {ours} LTspice {lt}");
    assert!((ours - lt).abs() < 0.05, "dip min {ours} vs LTspice {lt}");
    // the option off: the step control of before (the dip is crossed whole), so the test above
    // measures the cut and not some other change
    let off = run_deck_with("vgrow_dip", &["--raw-double"], |t| {
        t.replace(".end\n", ".options fs_vgrow=0\n.end\n")
    })
    .expect("deck present");
    let off_min = fs_vmin(&off);
    eprintln!("vgrow_dip fs_vgrow=0: {off_min}");
    assert!(off_min > lt + 0.2, "fs_vgrow=0 dip min {off_min}");
}

/// seen_if_100m: `x` steps 1 -> 0.1 when V(c) crosses 0.9 V after a quiet stretch, and
/// R3/C3 (tau 100 ms) put a charge state on it. The jump fires G3/G4 (an event on the step), so
/// the next step is order 1 anyway and the cut must not fire; at
/// 00b2d28dc it cut 6 times. The .meas results stay near LTspice 17.2.4's (fixture).
#[test]
fn vgrow_no_cut_on_event_step() {
    let Some(run) = run_deck("seen_if_100m", &["--stats"]) else {
        eprintln!("skip: decks not present");
        return;
    };
    let lt_log = fixture_log("seen_if_100m").expect("fixture devprobe/seen_if_100m.json");
    let lt_log: Vec<&str> = lt_log.iter().map(String::as_str).collect();
    let ours_log: Vec<&str> = run.log.lines().collect();
    // `vat: v(out)=<v> at 23.5` (FIND) and `tx: v(x)=0.55 AT <t>` (WHEN, the time after AT)
    let vat_of = |log: &[&str]| {
        meas_lines(log.iter().copied())
            .into_iter()
            .find(|(n, _)| n == "vat")
            .map(|(_, v)| v)
            .unwrap_or_else(|| panic!("meas vat missing in {log:?}"))
    };
    let tx_of = |log: &[&str]| {
        log.iter()
            .find_map(|l| {
                let l = l.to_ascii_lowercase();
                let r = l.strip_prefix("tx:")?.split(" at ").nth(1)?.to_string();
                r.split_whitespace().next()?.parse::<f64>().ok()
            })
            .unwrap_or_else(|| panic!("meas tx missing in {log:?}"))
    };
    let vgrows = run
        .stats
        .split("\"vgrows\":")
        .nth(1)
        .and_then(|s| s.trim_start().split([',', '}', '\n']).next())
        .and_then(|s| s.trim().parse::<u64>().ok())
        .expect("vgrows counter in the stats");
    let (tx, lt_tx) = (tx_of(&ours_log), tx_of(&lt_log));
    let (vat, lt_vat) = (vat_of(&ours_log), vat_of(&lt_log));
    eprintln!("seen_if_100m: vgrows {vgrows} tx {tx} (LT {lt_tx}) vat {vat} (LT {lt_vat})");
    assert_eq!(vgrows, 0, "no large-step cut on a G3/G4 event step");
    // x jumps within one step, so WHEN V(x)=0.55 resolves the jump to the step across it:
    // within LTspice's own step there (0.098 s, fixture rows). V(out) 0.45 s later within 5 mV
    // (slope ~0.1 V/s: 5 mV is 50 ms of effective switch time). Measured: 00b2d28dc
    // tx -34 ms vat -3.1 mV, this rule tx -64 ms vat -4.7 mV vs LTspice.
    assert!((tx - lt_tx).abs() < 0.098, "tx {tx} vs LTspice {lt_tx}");
    assert!((vat - lt_vat).abs() < 5e-3, "vat {vat} vs LTspice {lt_vat}");
}

/// use_if_dl: `B1 y 0 V=if(V(s)>0.5, delay(V(a), 50u), -1)`. The delay's
/// history starts at the select edge (0.2 ms), so 50 us later `y` replays that jump after a
/// quiet stretch of maxstep steps. LTspice 17.2.4 crosses the replayed jump in maxstep steps;
/// the large-step cut, checking `y`, cut it 8 times and the i(b1) window before it moved (wave
/// verdict WARN, rms score 1.1). A node driven by a behavioural source holding a delay() is not
/// checked: the run has no cut and matches LTspice (PASS).
#[test]
fn vgrow_skips_delay_replay_nodes() {
    use fs_spec::OutputTimeout as _;
    let root = root();
    let Some(text) = fs_spec::read_test_input(root.join("tests/decks/front/fe2/sdt/use_if_dl.net"))
    else {
        eprintln!("skip: decks not present");
        return;
    };
    let lt = std::fs::read(root.join("tests/fixtures/ltspice/front/fe2/sdt/use_if_dl.raw"))
        .expect("LTspice fixture raw front/fe2/sdt/use_if_dl.raw");
    let dir = std::env::temp_dir().join(format!("fs-e2e-vgrow-dl-{}", tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join("use_if_dl.net");
    std::fs::write(&deck, text).unwrap();
    let out = std::process::Command::new(fs_spec::bin_exe!("fastspice"))
        .args(["-b", "--stats"])
        .arg(&deck)
        .output_timeout()
        .expect("spawn fastspice");
    let en = std::fs::read(deck.with_extension("raw"));
    let stats = std::fs::read_to_string(deck.with_extension("stats.json")).unwrap_or_default();
    std::fs::remove_dir_all(&dir).ok();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let counter = |key: &str| {
        stats
            .split(&format!("\"{key}\":"))
            .nth(1)
            .and_then(|s| s.trim_start().split([',', '}', '\n']).next())
            .and_then(|s| s.trim().parse::<u64>().ok())
    };
    let vgrows = counter("vgrows").expect("vgrows counter in the stats");
    // the rule took y out of the check (counted only where it does)
    assert_eq!(counter("vgrow_dlnodes"), Some(1), "{stats}");
    let r = fs_wavecmp::compare_raw(&lt, &en.expect("engine raw"), &fs_wavecmp::Tol::default())
        .expect("raws compare");
    eprintln!("use_if_dl: vgrows {vgrows}, {}", r.line());
    assert_eq!(vgrows, 0, "no large-step cut on a delay() replay");
    assert_eq!(r.verdict(), "PASS", "{}", r.line());
}

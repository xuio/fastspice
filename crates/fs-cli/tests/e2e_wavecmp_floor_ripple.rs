//! Crossing band end to end: the trajectory comparison's default
//! crossing check is the per-side midrange band with the flat-side rule (`fs_wavecmp::XVar::
//! MidFlat`). Floor-ripple guard: on `tests/decks/guards/newton_jump_counter.net` LTspice
//! 17.2.4 ripples on `v(s1)` at a few times the signal floor while the engine is flat
//! (`tests/fixtures/wavecmp/newton_jump_counter.lt.raw`, from the LTspice cache:
//! activity about 4 x floor). The midrange band without the flat-side rule flags it
//! (LTspice 31 crossings vs 0); the default band must not judge it, and the deck stays without
//! a crossing finding. The target case itself (a non-public deck, LTspice 576 vs
//! engine 2 crossings on a switch node) is covered by the fs-wavecmp unit test
//! `low_duty_chatter_vs_flat_engine_is_flagged_by_default`.

mod common;
use fs_spec::OutputTimeout as _;
use fs_wavecmp::{Kind, Tol, XVar};
use std::process::Command;

#[test]
fn floor_ripple_guard_has_no_crossing_finding_by_default() {
    let root = common::root();
    let Some(text) =
        fs_spec::read_test_input(root.join("tests/decks/guards/newton_jump_counter.net"))
    else {
        return; // no tests/ tree in this workspace
    };
    let lt = std::fs::read(root.join("tests/fixtures/wavecmp/newton_jump_counter.lt.raw"))
        .expect("LTspice fixture raw");
    let dir = std::env::temp_dir().join(format!("fs-e2e-f972-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join("newton_jump_counter.net");
    std::fs::write(&deck, text).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .output_timeout()
        .expect("spawn fastspice");
    let en = std::fs::read(deck.with_extension("raw"));
    std::fs::remove_dir_all(&dir).ok();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let en = en.expect("engine raw");
    let tol = Tol {
        xvar: true,
        ..Tol::default()
    };
    let r = fs_wavecmp::compare_raw(&lt, &en, &tol).expect("raws compare");
    assert_eq!(r.counts[Kind::Crossings as usize], 0, "{}", r.line());
    let s1 = r
        .xvar
        .iter()
        .find(|c| c.signal == "v(s1)")
        .expect("v(s1) compared");
    assert_eq!(s1.flagged[XVar::MidFlat as usize], 0, "{s1:?}");
    // the guard still exercises the floor ripple: without the flat-side rule it is a finding
    // (if the engine starts to ripple like LTspice, this guard needs a new deck)
    assert!(s1.flagged[XVar::Mid as usize] > 0, "{s1:?}");
    // the default verdict equals the one without the report-only variants
    let d = fs_wavecmp::compare_raw(&lt, &en, &Tol::default()).unwrap();
    assert_eq!(d.line(), r.line());
}

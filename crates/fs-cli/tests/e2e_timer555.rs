//! The latch of the 555 example (`web/playground/examples/timer555_blinker.net`): fastspice 1.0.3
//! and 1.0.4 put single points of -263 V and +279 V on the latch node `m` when a comparator switch
//! let it go (warning `unguarded voltage jump ... on V(x1.m)`). The node is a 1 pF capacitor driven
//! from 0..1 V, so it cannot leave that range by more than a small overshoot.

mod common;
use fs_spec::OutputTimeout as _;
use fs_spec::tempdir::TempDir;
use std::process::Command;

#[test]
fn latch_node_stays_between_its_rails() {
    let src = common::root().join("web/playground/examples/timer555_blinker.net");
    let Ok(text) = std::fs::read_to_string(&src) else {
        eprintln!("skipped: no {} (packaged without web/)", src.display());
        return;
    };
    let t = TempDir::new("fs-e2e-timer555");
    let deck = t.path().join("d.net");
    let probe = ".save V(X1.m) V(out) I(D1)\n\
.meas tran mmax MAX V(X1.m)\n.meas tran mmin MIN V(X1.m)\n.end\n";
    let text = text.trim_end().strip_suffix(".end").expect("ends in .end");
    std::fs::write(&deck, format!("{text}{probe}")).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .output_timeout()
        .expect("run fastspice");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{err}");
    assert!(!err.contains("WARNING"), "{err}");
    let raw = std::fs::read(deck.with_extension("raw")).unwrap();
    let plots = fs_out::raw::read_raw(&raw).unwrap().plots;
    let mut n = 0;
    for p in &plots {
        // the .raw writes the node of X1 as LTspice does
        let v = common::real(p, "v(1:m)");
        n += v.len();
        let bad = v.iter().find(|x| !(-0.1..=1.1).contains(*x));
        assert!(bad.is_none(), "V(1:m) = {bad:?}");
    }
    assert!(n > 5000, "{n} points in {} plots", plots.len());
}

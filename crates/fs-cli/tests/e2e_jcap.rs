//! Junction conductance cap: LTspice continues a
//! junction's exponential linearly beyond `gd = area/gmin`. A behavioral current that is 1e200
//! at the zero start vector drives an N=0.1 clamp diode far forward; with the cap the next
//! Newton step lands back at once, without it Newton descends one `N*vt` per iteration and every
//! OP method failed (`Limit`). Both decks converge by direct Newton in LTspice and in ours, with
//! the same OP (decks `tests/decks/core/op_jcap*`, fixtures `tests/fixtures/ltspice/core/`).

mod common;
use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::Command;

use fs_out::plot::Column;
use fs_out::raw::{RawFile, read_raw};

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

fn ours(name: &str) -> (RawFile, String) {
    let dir = std::env::temp_dir().join(format!("fs-e2e-jcap-{name}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    std::fs::copy(root().join(format!("tests/decks/core/{name}.net")), &deck).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .arg("--raw-double")
        .output_timeout()
        .expect("spawn fastspice");
    assert!(
        out.status.success(),
        "{name}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let raw = read_raw(&std::fs::read(deck.with_extension("raw")).unwrap()).expect("our raw");
    let log = fs_out::log::decode_log(&std::fs::read(deck.with_extension("log")).unwrap());
    std::fs::remove_dir_all(&dir).ok();
    (raw, log)
}

fn lt(name: &str, ext: &str) -> Vec<u8> {
    let p = root().join(format!("tests/fixtures/ltspice/core/{name}.{ext}"));
    std::fs::read(&p).unwrap_or_else(|_| panic!("{}", p.display()))
}

#[test]
fn junction_cap_op_direct_newton_matches_ltspice() {
    const DIRECT: &str = "Direct Newton iteration for .op point succeeded";
    let mut bad = vec![];
    for name in ["op_jcap", "op_jcap_if"] {
        let log = fs_out::log::decode_log(&lt(name, "log"));
        assert!(log.contains(DIRECT), "{name}: LTspice");
        let (o, olog) = ours(name);
        if !olog.contains(DIRECT) {
            bad.push(format!("{name}: ours not by direct Newton"));
        }
        let l = read_raw(&lt(name, "raw")).expect("LTspice raw");
        let (o, l) = (&o.plots[0], &l.plots[0]);
        // every column but the diode's own current probe (LTspice's `I(D)` with series
        // resistance differs by ~4e-11 A here, before and after the cap: the open gmin-placement
        // item of fs-dev's diode_dc_vs_ltspice)
        for n in l
            .names
            .iter()
            .filter(|n| !n.to_lowercase().starts_with("i(d"))
        {
            let n = n.to_lowercase();
            let (Some(Column::Real(a)), Some(Column::Real(b))) = (o.column(&n), l.column(&n))
            else {
                bad.push(format!("{name}: no real column {n}"));
                continue;
            };
            let (a, b) = (a[0], b[0]);
            if (a - b).abs() > 1e-6 * fs_spec::fmax(a.abs(), b.abs()) + 1e-15 {
                bad.push(format!("{name} {n}: ours {a:e} LTspice {b:e}"));
            }
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

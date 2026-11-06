//! pn-junction limiting with `vcrit < vt`: a diode whose
//! Is(T) exceeds vt/sqrt(2) at 200 C / 400 C. Before, `pnjlim`'s step from a reverse point took
//! `vt*ln(vnew/vt)` of a voltage <= 0 (NaN: every OP method failed with `Eval(d1)`) or stepped
//! away from vnew (1 mV: iteration limit). LTspice's direct Newton succeeds on every deck; the
//! OP values agree (decks `tests/decks/core/pnj_hot_*`, fixtures
//! `tests/fixtures/ltspice/core/pnj_hot_*`).

mod common;
use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::Command;

use fs_out::plot::Column;
use fs_out::raw::{RawFile, read_raw};

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

fn ours(name: &str) -> RawFile {
    let dir = std::env::temp_dir().join(format!("fs-e2e-pnj-{name}-{}", common::tmp_tag()));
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
    std::fs::remove_dir_all(&dir).ok();
    raw
}

fn lt(name: &str, ext: &str) -> Vec<u8> {
    let p = root().join(format!("tests/fixtures/ltspice/core/{name}.{ext}"));
    std::fs::read(&p).unwrap_or_else(|_| panic!("{}", p.display()))
}

#[test]
fn hot_junction_op_matches_ltspice() {
    let mut bad = vec![];
    for name in [
        "pnj_hot_m10m",
        "pnj_hot_p1m",
        "pnj_hot_p300m",
        "pnj_hot_r400",
    ] {
        let log = fs_out::log::decode_log(&lt(name, "log"));
        assert!(
            log.contains("Direct Newton iteration for .op point succeeded"),
            "{name}"
        );
        let o = ours(name);
        let l = read_raw(&lt(name, "raw")).expect("LTspice raw");
        let (o, l) = (&o.plots[0], &l.plots[0]);
        for n in &l.names {
            let n = n.to_lowercase();
            let (Some(Column::Real(a)), Some(Column::Real(b))) = (o.column(&n), l.column(&n))
            else {
                bad.push(format!("{name}: no real column {n}"));
                continue;
            };
            let (a, b) = (a[0], b[0]);
            // Newton's stopping point (reltol 1e-3) on an exponential: 1e-4 relative
            if (a - b).abs() > 1e-4 * fs_spec::fmax(a.abs(), b.abs()) + 1e-15 {
                bad.push(format!("{name} {n}: ours {a:e} LTspice {b:e}"));
            }
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

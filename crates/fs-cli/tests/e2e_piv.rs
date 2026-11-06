//! Singular recovery (FSSPEC-2): only an exactly-zero pivot
//! is singular. LTspice solves a 1e-16 / 1e-22 S pivot (`.options pivtol` changes nothing) and a
//! leak cluster whose 1e-12 S leaks vanish in the 1e5 S diagonal sums (it solves the assembled
//! matrix: V(a) = -2.5e11). Before, every OP method failed with `Singular` on `piv_r16`,
//! `piv_r16_pt`, `piv_r22`, `piv_clu`. The OP voltages agree with LTspice's (decks
//! `tests/decks/core/piv_*`, fixtures `tests/fixtures/ltspice/core/piv_*`).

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
    let dir = std::env::temp_dir().join(format!("fs-e2e-piv-{name}-{}", common::tmp_tag()));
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
fn singular_recovery_op_matches_ltspice() {
    let mut bad = vec![];
    for name in [
        "piv_r16",
        "piv_r16_pt",
        "piv_r22",
        "piv_clu",
        "piv_clu_d",
        "piv_clu_tr",
    ] {
        let log = fs_out::log::decode_log(&lt(name, "log"));
        assert!(
            log.contains("Direct Newton iteration for .op point succeeded"),
            "{name}"
        );
        let o = ours(name);
        let l = read_raw(&lt(name, "raw")).expect("LTspice raw");
        let (o, l) = (&o.plots[0], &l.plots[0]);
        // node voltages at the OP (point 0); currents through the 1e5 S pair are cancellation
        // residues in both simulators
        for n in l
            .names
            .iter()
            .filter(|n| n.to_lowercase().starts_with("v("))
        {
            let n = n.to_lowercase();
            let (Some(Column::Real(a)), Some(Column::Real(b))) = (o.column(&n), l.column(&n))
            else {
                bad.push(format!("{name}: no real column {n}"));
                continue;
            };
            let (a, b) = (a[0], b[0]);
            if (a - b).abs() > 1e-5 * fs_spec::fmax(a.abs(), b.abs()) + 1e-15 {
                bad.push(format!("{name} {n}: ours {a:e} LTspice {b:e}"));
            }
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

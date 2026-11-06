//! Nodes without a DC path of their own at the OP: `fastspice -b` on the probes
//! `tests/decks/front/opfloat/*.net` against LTspice 17.2.4 (`tests/fixtures/ltspice/front/opfloat/`).
//! A test current into each node reads its total conductance at the OP: the PHASEDET pump output
//! carries a fixed 1e-10 S shunt to com, whatever its clamps, enable,
//! Cout and `.options gmin`; a node with only capacitors gets the 1e-12 S floating shunt. Skips
//! when the decks are not present.

mod common;
use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::Command;

use fs_out::plot::{Column, Plot};
use fs_out::raw::{RawFile, read_raw};

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

/// Run `fastspice -b` on a copy of the deck; `(success, stderr, log, raw)`.
fn run(name: &str) -> Option<(bool, String, String, Option<RawFile>)> {
    let src = root().join(format!("tests/decks/front/opfloat/{name}.net"));
    if !fs_spec::test_input(&src) {
        return None;
    }
    let dir = std::env::temp_dir().join(format!("fs-e2e-opfloat-{name}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    std::fs::copy(&src, &deck).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .output_timeout()
        .expect("spawn fastspice");
    let log = std::fs::read(deck.with_extension("log"))
        .map(|b| fs_out::log::decode_log(&b))
        .unwrap_or_default();
    let raw = std::fs::read(deck.with_extension("raw"))
        .ok()
        .map(|b| read_raw(&b).expect("our raw readable"));
    std::fs::remove_dir_all(&dir).ok();
    Some((
        out.status.success(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
        log,
        raw,
    ))
}

fn lt_raw(name: &str) -> RawFile {
    let p = root().join(format!("tests/fixtures/ltspice/front/opfloat/{name}.raw"));
    read_raw(&std::fs::read(&p).unwrap_or_else(|_| panic!("{}", p.display()))).expect("LTspice raw")
}

fn real<'a>(p: &'a Plot, col: &str) -> &'a [f64] {
    match p.column(col) {
        Some(Column::Real(v)) => v,
        _ => panic!("no real column {col}; have {:?}", p.names),
    }
}

/// Every `v(q<k>)` of the OP equals LTspice's within 1e-9 relative: the node conductances are
/// the same (1e-10 S pump shunt, 0.1 S clamp below Vlow, 1e-12 S floating shunt), and the OP is
/// found by direct Newton as in LTspice (no singular matrix).
#[test]
fn op_node_conductances_match_ltspice() {
    let names = [
        "of_pd_full",
        "of_pd_c",
        "of_pd_cout",
        "of_pd_none",
        "of_pd_band",
        "of_pd_noclamp",
        "of_pd_off",
        "of_pd_gmin9",
        "of_pd_gmin15",
        "of_c",
        "of_c_rser",
        "of_ota_in",
    ];
    for name in names {
        let Some((ok, err, log, raw)) = run(name) else {
            return;
        };
        assert!(ok, "{name}: {err}");
        assert!(
            log.contains("Direct Newton iteration for .op point succeeded."),
            "{name}: {log}"
        );
        let ours = raw.expect("raw");
        let lt = lt_raw(name);
        let mut n = 0;
        for col in lt.plots[0].names.iter().map(|n| n.to_lowercase()) {
            if !col.starts_with("v(q") {
                continue;
            }
            let (o, l) = (real(&ours.plots[0], &col)[0], real(&lt.plots[0], &col)[0]);
            // of_c_rser, of_ota_in: our floating shunt sits on the series-R capacitor's internal node, so
            // V(q) carries the 250 kOhm too (relative 2.5e-7); LTspice's reads as if on q
            let tol = if matches!(name, "of_c_rser" | "of_ota_in") {
                1e-6
            } else {
                1e-9
            };
            assert!(
                (o - l).abs() <= tol * l.abs(),
                "{name} {col}: ours {o:e} LTspice {l:e}"
            );
            n += 1;
        }
        assert_eq!(n, 6, "{name}: node columns");
    }
}

/// The pump shunt is there in the transient too: a 1 nA step into 1 pF from 1 ms charges the
/// node towards 10 V with tau = 10 ms. Compared with LTspice's own `.meas` values (6.31654 V at
/// 11 ms, 9.83 V at 41 ms; its sparse raw does not interpolate to them) within 0.5 %, and with
/// the RC model within 0.1 %.
#[test]
fn pump_shunt_in_the_transient_matches_ltspice() {
    let Some((ok, err, log, raw)) = run("of_pd_tran") else {
        return;
    };
    assert!(ok, "{err}");
    let ours = raw.expect("raw");
    let at = |t: f64| {
        let p = &ours.plots[0];
        let (tv, v) = (real(p, "time"), real(p, "v(q)"));
        let k = tv.partition_point(|&x| x.abs() < t);
        let (t0, t1) = (tv[k - 1].abs(), tv[k].abs());
        v[k - 1] + (v[k] - v[k - 1]) * (t - t0) / (t1 - t0)
    };
    let lt_log = fs_out::log::decode_log(
        &std::fs::read(root().join("tests/fixtures/ltspice/front/opfloat/of_pd_tran.log")).unwrap(),
    );
    for (name, t) in [("v11", 11e-3_f64), ("v41", 41e-3)] {
        let line = lt_log
            .lines()
            .find(|l| l.starts_with(&format!("{name}:")))
            .unwrap_or_else(|| panic!("{name} in the LTspice log"));
        let l: f64 = line
            .split('=')
            .nth(1)
            .unwrap()
            .split_whitespace()
            .next()
            .unwrap()
            .parse()
            .unwrap();
        let model = 10.0 * (1.0 - fs_libm::exp(-(t - 1.0005e-3) / 10e-3));
        let o = at(t);
        assert!((o - l).abs() <= 5e-3 * l, "{name}: ours {o} LTspice {l}");
        assert!(
            (o - model).abs() <= 1e-3 * model,
            "{name}: ours {o} model {model}"
        );
        assert!(log.contains(&format!("{name}:")), "{name} in our log");
    }
}

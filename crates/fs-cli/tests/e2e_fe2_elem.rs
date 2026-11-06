//! Element and model fixes end to end: `fastspice -b` on every probe of
//! `tests/decks/front/fe2/elem/` against LTspice 17.2.4 (`tests/fixtures/ltspice/front/fe2/elem/`):
//! LTspice stops => we decline; LTspice runs => we run and agree (operating points: every
//! LTspice vector; transients: every `.meas`), or we decline with the key listed in
//! [`DECLINED`]. Skips when the decks are not present (nix build without `tests/`).

mod common;
use fs_spec::OutputTimeout as _;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::process::Command;

use fs_out::plot::{AnalysisKind, Column, Plot};
use fs_out::raw::{RawFile, read_raw};

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

struct Run {
    code: i32,
    stderr: String,
    log: String,
    raw: Option<RawFile>,
}

/// Run `fastspice -b` on `name` in a fresh copy of the probe directory (decks include
/// library files next to them).
fn run(src: &std::path::Path, name: &str) -> Run {
    let dir = std::env::temp_dir().join(format!("fs-e2e-fe2-{name}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    for e in std::fs::read_dir(src).unwrap().flatten() {
        let n = e.file_name().to_string_lossy().into_owned();
        if !n.ends_with(".net") || n == format!("{name}.net") {
            std::fs::copy(e.path(), dir.join(&n)).unwrap();
        }
    }
    let deck = dir.join(format!("{name}.net"));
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
        .and_then(|b| read_raw(&b).ok());
    std::fs::remove_dir_all(&dir).ok();
    Run {
        code: out.status.code().unwrap_or(-1),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        log,
        raw,
    }
}

fn fixture(name: &str, ext: &str) -> Option<Vec<u8>> {
    fs_spec::read_test_bytes(root().join(format!(
        "tests/fixtures/ltspice/front/fe2/elem/{name}.{ext}"
    )))
}

/// `name: ...=<value> ...` result lines of `.meas`.
fn meas(log: &str) -> Vec<(String, f64)> {
    log.lines()
        .filter_map(|l| {
            let (name, rest) = l.split_once(": ")?;
            if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                return None;
            }
            let v = rest.split('=').nth(1)?.split_whitespace().next()?;
            Some((name.to_string(), v.parse().ok()?))
        })
        .collect()
}

/// Vector names, lower case, without subcircuit pin currents and MOSFET terminal currents other
/// than `Id` (output conventions) and subcircuit-internal vectors.
fn names(p: &Plot) -> BTreeSet<String> {
    p.names
        .iter()
        .map(|n| n.to_lowercase())
        .filter(|n| {
            !n.starts_with("ix(")
                && !n.starts_with("ig(")
                && !n.starts_with("is(")
                && !n.starts_with("ib(")
                && !n.contains(['.', ':'])
        })
        .collect()
}

/// Decks LTspice runs that we decline, with the key (front end or device).
const DECLINED: &[(&str, &str)] = &[
    ("ch_d6_kv", "lt:elem:Ö"),
    ("ch_d6_sect", "lt:elem:"),
    ("it_table_ac", "lt:elem:I:table-extra"),
    ("it_table_load", "lt:elem:I:table-extra"),
    ("it_v_table", "lt:elem:V:table"),
    ("vt_trigger", "lt:src:pwl:trigger"),
    ("br_ic_before", "syntax:elem:B"),
    ("rm_inst_tnom", "lt:elem:R:tnom"),
    // LTspice: `Unknown parameter "rpar"`/"cpar" on an I source, run without it
    ("i_rpar", "lt:elem:I:rpar"),
    ("i_rpar_dc", "lt:elem:I:rpar"),
    ("i_cpar", "lt:elem:I:cpar"),
    ("rm_inst_dtemp", "lt:elem:R:dtemp"),
    ("rm_tc3_eq", "lt:elem:R:tc3"),
    ("rm_model_foo", "lt:elem:R:model"),
    ("rm_model_foo_tc", "lt:elem:R:model"),
    ("rm_model_tc3", "lt:elem:R:model"),
    ("rm_model_tclist", "lt:elem:R:model"),
    ("rm_rsh_lw", "lt:elem:R:rsh"),
    ("rm_rsh_val_lw", "lt:elem:R:l"),
    // parasitics LTspice does not know on the source (T-d): "Unknown parameter"
    ("sp_i_cpar", "lt:elem:I:cpar"),
    ("sp_i_rpar", "lt:elem:I:rpar"),
    ("sp_i_rser", "lt:elem:I:rser"),
    ("sp_v_rpar", "lt:elem:V:rpar"),
    // waveforms LTspice runs with defaults we have not measured (SIN with 0/1 values gives
    // 0 V / the offset, EXP() gives 0.5 V); SFFM runs
    ("wv_sin0", "lt:wave:sin:args"),
    ("wv_sin1", "lt:wave:sin:args"),
    ("wv_exp0", "lt:wave:exp:args"),
    ("wv_exp1", "lt:wave:exp:args"),
];

/// Prefixes of decks LTspice runs that decline on a switch model parameter: level-1
/// `epsilon` is LTspice's "Unrecognized parameter ... ignored" (`Vser`, `Ilimit` and
/// `level=2` run since, `tests/decks/front/fe2/sw/`).
const DECLINED_PREFIX: &[(&str, &str)] = &[("sw_level1_eps", "lt:model:SW:epsilon")];

/// Decks that may decline with the key (`NoJacob` is an
/// expression feature) or run and agree.
const MAY_DECLINE: &[(&str, &str)] = &[("br_nojacob_before", "nojacob")];

/// LTspice's KCL-inconsistent operating point (I(S1) = -0.3 mA, I(V1) = 0 with every node
/// voltage fixed by a source): not compared.
const SKIP: &[&str] = &["sw_vser_0_off"];

#[test]
fn probes_end_to_end() {
    let src = root().join("tests/decks/front/fe2/elem");
    let Ok(rd) = std::fs::read_dir(&src) else {
        eprintln!("skip: decks not present");
        return;
    };
    let mut decks: Vec<String> = rd
        .flatten()
        .filter_map(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            n.strip_suffix(".net").map(str::to_string)
        })
        .collect();
    decks.sort();
    let mut bad = Vec::new();
    for name in &decks {
        if SKIP.contains(&name.as_str()) {
            continue;
        }
        let lt_log = fs_out::log::decode_log(&fixture(name, "log").expect("LTspice log"));
        let fatal = lt_log.lines().any(|l| l.starts_with("Fatal Error"));
        let r = run(&src, name);
        if fatal {
            if r.code == 0 {
                bad.push(format!("{name}: LTspice stops, we run"));
            }
            continue;
        }
        let declined = DECLINED
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, k)| *k)
            .or_else(|| {
                DECLINED_PREFIX
                    .iter()
                    .find(|(p, _)| name.starts_with(p))
                    .map(|(_, k)| *k)
            });
        if let Some(key) = declined {
            if r.code == 0 || !r.stderr.contains(key) {
                bad.push(format!(
                    "{name}: expected the decline {key}: exit {} {}",
                    r.code, r.stderr
                ));
            }
            continue;
        }
        if r.code != 0
            && MAY_DECLINE
                .iter()
                .any(|(n, k)| n == name && r.stderr.contains(k))
        {
            continue;
        }
        if r.code != 0 {
            bad.push(format!(
                "{name}: LTspice runs, we exit {}: {}",
                r.code, r.stderr
            ));
            continue;
        }
        let ours = &r.raw.as_ref().expect("our raw").plots[0];
        if ours.kind == AnalysisKind::Op {
            let lt = read_raw(&fixture(name, "raw").expect("LTspice raw")).expect("LTspice raw");
            let lt = &lt.plots[0];
            for n in names(lt) {
                let (Some(Column::Real(o)), Some(Column::Real(l))) =
                    (ours.column(&n), lt.column(&n))
                else {
                    bad.push(format!("{name}: no {n} (have {:?})", ours.names));
                    continue;
                };
                // LTspice's .op raw holds float32 values; Newton's stopping point (reltol
                // 1e-3) differs slightly for nonlinear devices
                if (o[0] - l[0]).abs() > 1e-5 * l[0].abs() + 1e-12 {
                    bad.push(format!("{name} {n}: {} vs LTspice {}", o[0], l[0]));
                }
            }
        }
        // .meas: LTspice prints 6 significant digits
        let ours_m = meas(&r.log);
        for (k, l) in meas(&lt_log) {
            match ours_m.iter().find(|(n, _)| *n == k) {
                Some(&(_, o)) if (o - l).abs() <= 2e-5 * fs_spec::fmax(l.abs(), 1e-3) => {}
                o => bad.push(format!("{name} {k}: ours {o:?} LTspice {l}")),
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

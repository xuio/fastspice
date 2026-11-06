//! Raw column names of subcircuit-internal nodes and devices end to end: `fastspice -b` on
//! every probe of `tests/decks/front/subnames/` against LTspice 17.2.4
//! (`tests/fixtures/ltspice/front/subnames/`). The `.raw` variable lists agree
//! name for name and in order (`V(u1:n007)`, `V(u1:2:mid)`, `I(u1:2:D1)`, LTspice's spelling;
//! nodes in the order elements first use them, sn_order),
//! and every `.meas` LTspice reports agrees within 1e-3 (relative). Skips when the decks are
//! not present (nix build without `tests/`).

mod common;
use fs_spec::OutputTimeout as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use fs_out::raw::{RawFile, read_raw};

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

struct Run {
    code: i32,
    stderr: String,
    log: String,
    raws: Vec<(&'static str, Option<RawFile>)>,
}

fn run(src: &Path, name: &str) -> Run {
    let dir = std::env::temp_dir().join(format!("fs-e2e-subnames-{name}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    std::fs::copy(src.join(format!("{name}.net")), &deck).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .output_timeout()
        .expect("spawn fastspice");
    let log = std::fs::read(deck.with_extension("log"))
        .map(|b| fs_out::log::decode_log(&b))
        .unwrap_or_default();
    // `.raw` only: fastspice writes no `.op.raw` beside a transient (fs-cli bundle.rs)
    let raws = ["raw"]
        .into_iter()
        .map(|ext| {
            let r = std::fs::read(deck.with_extension(ext))
                .ok()
                .and_then(|b| read_raw(&b).ok());
            (ext, r)
        })
        .collect();
    std::fs::remove_dir_all(&dir).ok();
    Run {
        code: out.status.code().unwrap_or(-1),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        log,
        raws,
    }
}

fn fixture(name: &str, ext: &str) -> Option<Vec<u8>> {
    std::fs::read(root().join(format!(
        "tests/fixtures/ltspice/front/subnames/{name}.{ext}"
    )))
    .ok()
}

/// `name: ...=<value> ...` result lines of `.meas` (lower-case name).
fn meas(log: &str) -> Vec<(String, f64)> {
    log.lines()
        .filter_map(|l| {
            let (name, rest) = l.split_once(": ")?;
            if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                return None;
            }
            let v = rest.split('=').nth(1)?.split_whitespace().next()?;
            let v = v.split(',').next()?.trim_start_matches('(');
            let v = v.strip_suffix("dB").unwrap_or(v);
            Some((name.to_lowercase(), v.parse().ok()?))
        })
        .collect()
}

#[test]
fn subcircuit_names_match_ltspice() {
    let src = root().join("tests/decks/front/subnames");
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
    assert!(!decks.is_empty());
    let mut bad = Vec::new();
    for name in &decks {
        let r = run(&src, name);
        if r.code != 0 {
            bad.push(format!("{name}: exit {} {}", r.code, r.stderr));
            continue;
        }
        let mut compared = 0;
        for (ext, fs_raw) in &r.raws {
            // no LTspice .{ext} for this deck: nothing to compare; a malformed one fails
            let Some(lt) = fixture(name, ext).map(|b| {
                read_raw(&b).unwrap_or_else(|e| panic!("malformed fixture {name}.{ext}: {e}"))
            }) else {
                continue;
            };
            let Some(fs_raw) = fs_raw else {
                bad.push(format!("{name}: no .{ext} from fastspice"));
                continue;
            };
            compared += 1;
            let names = |f: &RawFile| -> Vec<String> {
                f.plots
                    .iter()
                    .flat_map(|p| p.names.iter().cloned())
                    .collect()
            };
            let (want, got) = (names(&lt), names(fs_raw));
            if want != got {
                bad.push(format!(
                    "{name}.{ext}: LTspice columns {want:?}, fastspice {got:?}"
                ));
            }
        }
        if compared == 0 {
            bad.push(format!("{name}: no LTspice raw fixture"));
        }
        let lt_log = fs_out::log::decode_log(&fixture(name, "log").expect("LTspice log"));
        let got = meas(&r.log);
        for (m, v) in meas(&lt_log) {
            match got.iter().find(|(n, _)| *n == m) {
                Some((_, g)) if (g - v).abs() <= 1e-3 * fs_spec::fmax(v.abs(), 1e-12) => {}
                other => bad.push(format!(
                    "{name}: .meas {m}: LTspice {v}, fastspice {other:?}"
                )),
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

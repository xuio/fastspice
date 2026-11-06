//! Netlist forms end to end: `fastspice -b` on every deck of
//! `tests/decks/front/fe2/parse/` against LTspice 17.2.4 (`tests/fixtures/ltspice/front/fe2/parse/`):
//! RKM numbers (`1k5`), `;` comments inside brackets, `{expr}name=`, POLY coefficient lists in
//! parentheses, `.noise ... list`, the EXP repetition period. Where LTspice runs, we run and every
//! LTspice `.meas` agrees; where LTspice stops, we decline. Skips when the decks are not present
//! (nix build without `tests/`).

mod common;
use fs_spec::OutputTimeout as _;
use std::process::Command;

/// `.meas` agreement: relative, on values printed by LTspice with 6-7 significant digits and
/// `FIND ... AT` interpolated on two different time grids (maxstep 5-10 ns).
const TOL: f64 = 1e-4;

/// (exit code, stderr, log text) of `fastspice -b` on a copy of the deck.
fn run(name: &str, src: &std::path::Path) -> (i32, String, String) {
    let dir = std::env::temp_dir().join(format!("fs-e2e-fe2-parse-{name}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    std::fs::copy(src, &deck).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .output_timeout()
        .expect("spawn fastspice");
    let log = std::fs::read(deck.with_extension("log"))
        .map(|b| fs_out::log::decode_log(&b))
        .unwrap_or_default();
    std::fs::remove_dir_all(&dir).ok();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stderr).into_owned(),
        log,
    )
}

#[test]
fn parse_forms_match_ltspice() {
    let root = common::root();
    let decks = root.join("tests/decks/front/fe2/parse");
    if !fs_spec::test_input(&decks.join("rkm.net")) {
        return;
    }
    let mut names: Vec<String> = std::fs::read_dir(&decks)
        .unwrap()
        .flatten()
        .filter_map(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            n.strip_suffix(".net").map(str::to_string)
        })
        .collect();
    names.sort();
    assert!(names.len() >= 8, "{names:?}");
    let mut bad = Vec::new();
    for name in &names {
        let fx = root.join(format!("tests/fixtures/ltspice/front/fe2/parse/{name}.log"));
        let lt_log = fs_out::log::decode_log(
            &fs_spec::read_test_bytes(&fx).unwrap_or_else(|| panic!("LTspice log {fx:?}")),
        );
        let lt = common::meas_lines(lt_log.lines());
        let (code, stderr, log) = run(name, &decks.join(format!("{name}.net")));
        if lt.is_empty() {
            // LTspice stops on the deck: we must not run it
            if code == 0 {
                bad.push(format!("{name}: LTspice stops, we run"));
            }
            continue;
        }
        if code != 0 {
            bad.push(format!("{name}: exit {code}: {stderr}"));
            continue;
        }
        let ours = common::meas_lines(log.lines());
        for (m, want) in &lt {
            match ours.iter().find(|(n, _)| n == m) {
                Some((_, got)) => {
                    let scale = fs_spec::fmax(want.abs(), got.abs());
                    if (got - want).abs() > TOL * scale + 1e-18 {
                        bad.push(format!("{name} {m}: {got} vs LTspice {want}"));
                    }
                }
                None => bad.push(format!("{name} {m}: missing (LTspice {want})")),
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

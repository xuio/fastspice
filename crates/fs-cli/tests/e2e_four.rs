//! `.four` end to end: `fastspice -b` on the public probes `tests/decks/meas/four_*.net` writes
//! the Fourier section where LTspice 17.2.4 does (fixtures `tests/fixtures/ltspice/meas/
//! four_*.log`): same line structure (numbers masked) and values close to LTspice's.
//! Skips when the decks are not present (nix build without `tests/`).

mod common;
use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::Command;

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

/// Run `fastspice -b` on a copy of the deck; (exit code, log text, stderr).
fn run(name: &str) -> Option<(i32, String, String)> {
    let src = root().join(format!("tests/decks/meas/{name}.net"));
    let text = fs_spec::read_test_input(&src)?;
    let dir = std::env::temp_dir().join(format!("fs-e2e-four-{name}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    std::fs::write(&deck, text).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .output_timeout()
        .expect("spawn fastspice");
    let log = std::fs::read(deck.with_extension("log"))
        .map(|b| fs_out::log::decode_log(&b))
        .unwrap_or_default();
    std::fs::remove_dir_all(&dir).ok();
    Some((
        out.status.code().unwrap_or(-1),
        log,
        String::from_utf8_lossy(&out.stderr).into_owned(),
    ))
}

fn lt_log(name: &str) -> Option<String> {
    fs_spec::read_test_input(root().join(format!("tests/fixtures/ltspice/meas/{name}.log")))
}

/// The log from the first Fourier line on, numbers masked, without the run statistics.
fn shape(log: &str) -> Vec<String> {
    let lines: Vec<&str> = log.lines().collect();
    let Some(at) = lines
        .iter()
        .position(|l| l.starts_with("N-Period=") || l.starts_with("Note: .fourier"))
    else {
        return vec![];
    };
    lines[at..]
        .iter()
        .filter(|l| !l.starts_with("Total elapsed time"))
        .map(|l| {
            let mut s = String::new();
            let mut prev_digit = false;
            for c in l.trim_end_matches('\r').chars() {
                let d = c.is_ascii_digit() || c == '.' || c == '-' || c == '+' || c == 'e';
                if d {
                    if !prev_digit {
                        s.push('#');
                    }
                } else if c != ' ' {
                    s.push(c);
                }
                prev_digit = d;
            }
            s
        })
        .collect()
}

/// The `DC component:` and fundamental magnitudes in order.
fn key_numbers(log: &str) -> Vec<f64> {
    let mut v = vec![];
    for l in log.lines() {
        if let Some(r) = l.strip_prefix("DC component:") {
            v.push(r.trim().parse().unwrap());
        } else if l.starts_with("    1   \t") {
            v.push(l.split('\t').nth(2).unwrap().trim().parse().unwrap());
        }
    }
    v
}

#[test]
fn fourier_block_where_ltspice_prints_it() {
    // l1: .four + .meas; l4: clamped window, missing trace, two cards
    for name in ["four_l1", "four_l4"] {
        let (Some((code, log, err)), Some(lt)) = (run(name), lt_log(name)) else {
            eprintln!("skip: decks not present");
            return;
        };
        assert_eq!(code, 0, "{name}: {err}");
        assert_eq!(shape(&log), shape(&lt), "{name}:\n{log}");
        let (a, b) = (key_numbers(&log), key_numbers(&lt));
        assert_eq!(a.len(), b.len(), "{name}");
        for (x, y) in a.iter().zip(&b) {
            assert!(
                (x - y).abs() <= 2e-3 * fs_spec::fmax(y.abs(), 1e-3),
                "{name}: {x} vs {y}"
            );
        }
    }
}

#[test]
fn stepped_and_op_only() {
    for name in ["four_l7", "four_l6"] {
        let (Some((code, log, err)), Some(lt)) = (run(name), lt_log(name)) else {
            eprintln!("skip: decks not present");
            return;
        };
        assert_eq!(code, 0, "{name}: {err}");
        // LTspice repeats `tnom/temp/method` before every further `.step` line and prints the
        // OP status once; fastspice prints the status per step (all stepped logs, not `.four`)
        let drop = |v: Vec<String>| -> Vec<String> {
            v.into_iter()
                .filter(|l| {
                    !["tnom=", "t#mp=", "m#thod=", "Dir#ctN#wton", "#OPpoint"]
                        .iter()
                        .any(|p| l.starts_with(p))
                })
                .collect()
        };
        assert_eq!(drop(shape(&log)), drop(shape(&lt)), "{name}:\n{log}");
    }
}

#[test]
fn negative_harmonics_declined() {
    let Some((code, _, err)) = run("four_nharm_neg") else {
        eprintln!("skip: decks not present");
        return;
    };
    assert_eq!(code, 3, "{err}");
    assert!(err.contains("lt:four:nharm"), "{err}");
}

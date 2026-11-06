//! Diode `level` (backlog F7) through the real `fastspice -b` binary, against the
//! LTspice fixture `tests/fixtures/ltspice/devprobe/d_lvl2.json` (deck `devprobe/d_lvl2`):
//! LTspice's level-2 diode is another model (diode.rs module doc), so a level-2 model declines
//! loudly (`lt:model:D:level2`, also level 1.9: LTspice rounds half up); level 2.5 and 3 are the
//! junction diode and match LTspice like level 1.
mod common;

use fs_spec::OutputTimeout as _;
use std::process::Command;

use common::{fixture, real, root};

/// Elements on a level-2 model in `d_lvl2` (LTspice: all carry the one fixed level-2 I-V).
const LEVEL2: [&str; 5] = ["D1 ", "D4 ", "D6 ", "D7 ", "D10 "];

/// Runs `text` as `<name>.net` in a fresh temp dir: (exit code, stderr, raw if written).
fn run(name: &str, text: &str) -> (i32, String, Option<Vec<u8>>) {
    let dir = std::env::temp_dir().join(format!("fs-e2e-dlevel-{name}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    std::fs::write(&deck, text).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .output_timeout()
        .expect("spawn fastspice");
    let raw = std::fs::read(deck.with_extension("raw")).ok();
    std::fs::remove_dir_all(&dir).ok();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stderr).into_owned(),
        raw,
    )
}

fn deck() -> Option<String> {
    fs_spec::read_test_input(root().join("tests/decks/devprobe/d_lvl2.net"))
}

#[test]
fn diode_level2_declines() {
    let Some(text) = deck() else { return };
    let (code, err, _) = run("d_lvl2", &text);
    assert_eq!(code, 3, "expected a decline (exit 3):\n{err}");
    assert!(err.contains("lt:model:D:level2"), "{err}");
    // level 1.9 rounds to 2 as in LTspice: the deck with only D10 (level=1.9) still declines
    let only19: String = text
        .lines()
        .filter(|l| !LEVEL2[..4].iter().any(|p| l.starts_with(p)))
        .map(|l| format!("{l}\n"))
        .collect();
    let (code, err, _) = run("d_lvl19", &only19);
    assert_eq!(code, 3, "level=1.9 must decline:\n{err}");
    assert!(err.contains("lt:model:D:level2"), "{err}");
}

#[test]
fn diode_other_levels_match_ltspice() {
    let Some(text) = deck() else { return };
    let Some((names, rows)) = fixture("d_lvl2") else {
        return;
    };
    let rest: String = text
        .lines()
        .filter(|l| !LEVEL2.iter().any(|p| l.starts_with(p)))
        .map(|l| format!("{l}\n"))
        .collect();
    let (code, err, raw) = run("d_lvl1", &rest);
    assert_eq!(code, 0, "{err}");
    let rf = fs_out::raw::read_raw(&raw.expect("raw written")).expect("raw readable");
    let p = &rf.plots[0];
    assert_eq!(p.npoints(), rows.len());
    let col = |n: &str| names.iter().position(|c| c == n).unwrap();
    for dev in ["i(d2)", "i(d3)", "i(d5)", "i(d8)", "i(d9)"] {
        let ours = real(p, dev);
        let j = col(dev);
        let mut worst = 0.0f64;
        for (o, r) in ours.iter().zip(&rows) {
            let e = (o - r[j]).abs() / fs_spec::fmax(r[j].abs(), 1e-15);
            worst = fs_spec::fmax(worst, e);
        }
        eprintln!("{dev}: worst rel {worst:e}");
        assert!(worst <= 1e-6, "{dev}: worst rel {worst:e}");
    }
    // level 3 and 2.5 are the level-1 model with the same parameters: bit-identical to D2
    assert_eq!(real(p, "i(d8)"), real(p, "i(d2)"));
    assert_eq!(real(p, "i(d9)"), real(p, "i(d2)"));
}

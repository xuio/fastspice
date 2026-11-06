//! G14 LU size budget: a program above the multiply-add budget is
//! never allocated. At S1 the plan declines (`core:matrix:too-large`, exit 3); at a reorder
//! (here the Markowitz order after a failed static pivot) the run stops with the G14 error
//! (exit 1) in every mode, check mode included; `.options fs_lumaxfma` raises the budget.
//! Decks `tests/decks/core/lu_budget_*.net` (synthetic, no LTspice fixture). These decks are
//! eligible for the block path, which the spec takes over the pair budget,
//! so the sparse guards run with `FASTSPICE_LU_BLOCK=off`; `block_path_*` tests the default.

mod common;
use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::{Command, Output};

const LU_BLOCK_ENV: &str = "FASTSPICE_LU_BLOCK";

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

/// Run `name` with its `fs_lumaxfma` replaced by `budget` (None: as committed), sparse LU only.
fn run(name: &str, budget: Option<u64>, mode: &str) -> Output {
    let lu_block = "off";
    let b = budget.map_or_else(|| "deck".to_string(), |b| b.to_string());
    let dir = std::env::temp_dir().join(format!(
        "fs-e2e-lusize-{name}-{b}-{mode}-{}",
        common::tmp_tag()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    let mut text =
        std::fs::read_to_string(root().join(format!("tests/decks/core/{name}.net"))).unwrap();
    if let Some(b) = budget {
        let i = text.find(".options fs_lumaxfma=").expect("budget line");
        let j = i + text[i..].find('\n').unwrap();
        text.replace_range(i..j, &format!(".options fs_lumaxfma={b}"));
    }
    std::fs::write(&deck, text).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .env(LU_BLOCK_ENV, lu_block)
        .arg("-b")
        .arg(&deck)
        .args(["--mode", mode])
        .output_timeout()
        .expect("spawn fastspice");
    std::fs::remove_dir_all(&dir).ok();
    out
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

#[test]
fn g14_static_program_declines() {
    let o = run("lu_budget_static", None, "run");
    let e = stderr(&o);
    assert_eq!(o.status.code(), Some(3), "{e}");
    assert!(
        e.contains("core:matrix:too-large")
            && e.contains("at least ")
            && e.contains("budget of 1000 multiply-adds")
            && e.contains("fs_lumaxfma"),
        "{e}"
    );
    // over-budget counts are lower bounds (early stop); the decision is exact: one
    // below the program's 1630 multiply-adds declines, at the exact count the run completes
    assert_eq!(over_budget_fma("lu_budget_static", 1), 1630);
    let o = run("lu_budget_static", Some(1629), "run");
    assert_eq!(o.status.code(), Some(3), "{}", stderr(&o));
    let o = run("lu_budget_static", Some(1630), "run");
    assert!(o.status.success(), "{}", stderr(&o));
}

/// The smallest budget at which `name`'s static program fits (`.op`/`.tran` plans): raise the
/// budget to each decline's "at least" count (a lower bound > budget) until the plan passes.
fn over_budget_fma(name: &str, mut b: u64) -> u64 {
    loop {
        let o = run(name, Some(b), "run");
        let e = stderr(&o);
        if !e.contains("core:matrix:too-large") {
            return b;
        }
        let n: u64 = e
            .split(" multiply-adds")
            .next()
            .and_then(|h| h.rsplit(|c: char| !c.is_ascii_digit()).next())
            .and_then(|d| d.parse().ok())
            .unwrap_or_else(|| panic!("no program size in: {e}"));
        assert!(n > b, "decline count {n} not above the budget {b}: {e}");
        b = n;
    }
}

#[test]
fn g14_reorder_program_stops_the_run() {
    for mode in ["run", "ref", "check"] {
        let o = run("lu_budget_reorder", None, mode);
        let e = stderr(&o);
        assert_eq!(o.status.code(), Some(1), "{mode}: {e}");
        assert!(
            e.contains(" multiply-adds") && e.contains("budget of 60000 multiply-adds"),
            "{mode}: {e}"
        );
    }
    // decision-exact: one below the reorder program's 74254 multiply-adds stops the run
    let o = run("lu_budget_reorder", Some(74253), "run");
    assert_eq!(o.status.code(), Some(1), "{}", stderr(&o));
    // the static program alone fits 42334 < 60000; with the reorder's count the run completes
    let o = run("lu_budget_reorder", Some(74254), "run");
    assert!(o.status.success(), "{}", stderr(&o));
}

#[test]
fn g14_invalid_budget_declines() {
    for b in [0u64, (1 << 30) + 1] {
        let o = run("lu_budget_static", Some(b), "run");
        let e = stderr(&o);
        assert_eq!(o.status.code(), Some(3), "{b}: {e}");
        assert!(e.contains("lt:option:fs_lumaxfma:invalid"), "{b}: {e}");
    }
}

/// G14 for the compiled complex LU: at a budget equal to the program's own
/// multiply-adds the program fits but its tape does not: the AC sweep runs the literal
/// executor with a NOTICE (log and stderr) and writes the same results as with room for the
/// tape, in run and check mode.
#[test]
fn g14_complex_tape_over_budget_notice() {
    let name = "lu_budget_actape";
    // the static program's size: the smallest budget the plan accepts
    let fma = over_budget_fma(name, 1);
    let raw = |budget: u64, mode: &str| -> (String, Vec<u8>) {
        let dir = std::env::temp_dir().join(format!(
            "fs-e2e-actape-{budget}-{mode}-{}",
            common::tmp_tag()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let text = std::fs::read_to_string(root().join(format!("tests/decks/core/{name}.net")))
            .unwrap()
            .replace(
                ".options fs_lumaxfma=1",
                &format!(".options fs_lumaxfma={budget}"),
            );
        std::fs::write(dir.join(format!("{name}.net")), text).unwrap();
        let o = Command::new(fs_spec::bin_exe!("fastspice"))
            .arg("-b")
            .arg(dir.join(format!("{name}.net")))
            .args(["--mode", mode])
            .output_timeout()
            .expect("spawn fastspice");
        assert!(o.status.success(), "{}", stderr(&o));
        let r = std::fs::read(dir.join(format!("{name}.raw"))).unwrap();
        let log = std::fs::read(dir.join(format!("{name}.log"))).unwrap_or_default();
        std::fs::remove_dir_all(&dir).ok();
        // the data after the header (which carries the date); the header may be UTF-16
        let at = r
            .windows(14)
            .position(|w| {
                w == "Binary:"
                    .encode_utf16()
                    .flat_map(u16::to_le_bytes)
                    .collect::<Vec<u8>>()
            })
            .or_else(|| r.windows(7).position(|w| w == b"Binary:"))
            .expect("binary raw");
        let log = String::from_utf8_lossy(&log).replace('\0', "");
        (stderr(&o) + &log, r[at..].to_vec())
    };
    let (e_ok, r_ok) = raw(1_000_000, "run");
    assert!(!e_ok.contains("NOTICE"), "{e_ok}");
    for mode in ["run", "check"] {
        let (e, r) = raw(fma, mode);
        assert!(
            e.contains("NOTICE: the compiled complex LU")
                && e.contains(&format!("budget of {fma} multiply-adds"))
                && e.contains("literal executor"),
            "{mode}: {e}"
        );
        assert!(
            r == r_ok,
            "{mode}: results differ from the run with room for the tape"
        );
    }
}

/// Run `name` with `fs_lumaxfma=budget` and the loop tier on (its `fs_luloopfma=0` line
/// removed: the default loop budget); the raw data after the header, or None.
fn run_loop(name: &str, budget: u64, mode: &str) -> (Output, Option<Vec<u8>>) {
    run_loop_lu(name, budget, mode, "off")
}

/// [`run_loop`] with `FASTSPICE_LU_BLOCK=lu_block` ("" = the spec's selection, like unset).
fn run_loop_lu(name: &str, budget: u64, mode: &str, lu_block: &str) -> (Output, Option<Vec<u8>>) {
    let dir = std::env::temp_dir().join(format!(
        "fs-e2e-luloop-{name}-{budget}-{mode}-{lu_block}-{}",
        common::tmp_tag()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    let text = std::fs::read_to_string(root().join(format!("tests/decks/core/{name}.net")))
        .unwrap()
        .replace(".options fs_luloopfma=0\n", "");
    let i = text.find(".options fs_lumaxfma=").expect("budget line");
    let j = i + text[i..].find('\n').unwrap();
    let mut text = text;
    text.replace_range(i..j, &format!(".options fs_lumaxfma={budget}"));
    std::fs::write(&deck, text).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .env(LU_BLOCK_ENV, lu_block)
        .arg("-b")
        .arg(&deck)
        .args(["--mode", mode])
        .output_timeout()
        .expect("spawn fastspice");
    let raw = std::fs::read(dir.join(format!("{name}.raw")))
        .ok()
        .map(|r| {
            let at = r
                .windows(14)
                .position(|w| {
                    w == "Binary:"
                        .encode_utf16()
                        .flat_map(u16::to_le_bytes)
                        .collect::<Vec<u8>>()
                })
                .or_else(|| r.windows(7).position(|w| w == b"Binary:"))
                .expect("binary raw");
            r[at..].to_vec()
        });
    std::fs::remove_dir_all(&dir).ok();
    (out, raw)
}

/// G14 loop tier: over the pair budget the static program (lu_budget_static) and the
/// reorder's Markowitz program (lu_budget_reorder) run as loop programs, with results bitwise
/// equal to the pair programs of the same pivots (budget at the exact count), in run, ref and
/// check mode.
#[test]
fn g14_loop_tier_equals_pair_program() {
    for (name, over, exact) in [
        ("lu_budget_static", 1000, 1630),
        ("lu_budget_reorder", 60000, 74254),
    ] {
        let (o, pair) = run_loop(name, exact, "run");
        assert!(o.status.success(), "{name}: {}", stderr(&o));
        let pair = pair.expect("raw");
        for mode in ["run", "ref", "check"] {
            let (o, r) = run_loop(name, over, mode);
            assert!(o.status.success(), "{name} {mode}: {}", stderr(&o));
            assert!(
                r.as_ref() == Some(&pair),
                "{name} {mode}: loop tier results differ from the pair program"
            );
        }
    }
}

/// Block LU selection: with the default selection, an eligible circuit whose S1
/// program is a loop program (over `fs_lumaxfma`) runs the block LU, never silently (NOTICE on
/// stderr naming the reason), in run, ref and check mode; within the budget nothing changes
/// (bitwise equal to `FASTSPICE_LU_BLOCK=off`, no notice).
#[test]
fn block_path_replaces_loop_program() {
    let (o, off) = run_loop_lu("lu_budget_static", 1630, "run", "off");
    assert!(o.status.success(), "{}", stderr(&o));
    let (o, def) = run_loop_lu("lu_budget_static", 1630, "run", "");
    let e = stderr(&o);
    assert!(o.status.success() && !e.contains("NOTICE"), "{e}");
    assert!(
        def.is_some() && def == off,
        "within the budget the default changed results"
    );
    for mode in ["run", "ref", "check"] {
        let (o, r) = run_loop_lu("lu_budget_static", 1000, mode, "");
        let e = stderr(&o);
        assert!(o.status.success(), "{mode}: {e}");
        assert!(
            e.contains("NOTICE: block LU used (sparse S1 program is a loop program: 1630")
                && !e.contains("WARNING"),
            "{mode}: {e}"
        );
        assert!(r.is_some(), "{mode}: no raw");
    }
}

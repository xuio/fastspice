//! OP last resort: A-device output decisions frozen across Newton after the
//! whole OP chain failed; accepted only when consistent (with a NOTICE), otherwise everything is
//! put back.

mod common;

use common::*;
use fs_spec::OutputTimeout as _;

const NOTICE: &str = "NOTICE: operating point found only by the OP last resort";

/// The OTA-driven lines of a run log (`lt:adev:OTA:cout-be` and its count).
fn ota_lines(log: &str) -> Vec<&str> {
    log.lines().filter(|l| l.contains("OTA")).collect()
}

/// Fallback: `tests/decks/g13/nonroot_n498.net` fails every OP method (G13 non-root). Alone it
/// has no A-device output decision, so the last resort does nothing (early exit). With an
/// isolated static Schmitt trigger added, the last resort runs its rounds, they all fail, and
/// the fallback must put the device counters back: the OTA's backward-Euler count (counted in
/// the OP loads too) is the same as without the Schmitt (gap: 349 -> 698 before the
/// restore), and no NOTICE is logged.
#[test]
fn op_last_resort_fallback_restores_counters() {
    let src = root().join("tests/decks/g13/nonroot_n498.net");
    let Some(text) = fs_spec::read_test_input(&src) else {
        eprintln!("skip: decks not present");
        return;
    };
    let alone = try_run_text("lr_alone", &text, &[]).expect("nonroot_n498 runs");
    let body = text
        .trim_end()
        .trim_end_matches(".end")
        .trim_end_matches(".END");
    let with_a = format!(
        "{body}\nV99 sin 0 1\nA99 sin 0 0 0 0 0 sout 0 SCHMITT Vt=0.5 Vh=0.1\nR99 sout 0 1k\n.end\n"
    );
    let both = try_run_text("lr_schmitt", &with_a, &[]).expect("nonroot_n498 + Schmitt runs");
    let (a, b) = (ota_lines(&alone.log), ota_lines(&both.log));
    eprintln!("alone {a:?}\nwith Schmitt {b:?}");
    assert!(
        !a.is_empty(),
        "the OTA counts in the OP loads (no vacuous pass)"
    );
    assert_eq!(a, b, "fallback must restore the device diagnostic counters");
    for r in [&alone, &both] {
        assert!(
            !r.log.contains(NOTICE),
            "no NOTICE on the fallback / no-A path"
        );
        assert!(
            !r.log.contains("op_freeze_drift"),
            "diagnostics restored exactly"
        );
    }
}

/// `devprobe/schmitt_opfreeze` (a Schmitt in a feedback loop) failed every OP method of the
/// chain at 4cbbd8769 (gmin stepping stalls) and was then solved by the last resort. Since
/// OP method 10 (pseudo transient with node pseudo-capacitance) finds the consistent OP first:
/// its NOTICE is logged, the last resort does not run, and the node voltages agree with LTspice
/// 17.2.4.
#[test]
fn op_ptran_pcap_finds_consistent_op_before_last_resort() {
    const PCAP: &str = "NOTICE: core:op:ptran-pcap: 1 operating point(s)";
    let (Some(run), Some(lt)) = (
        run_deck("schmitt_opfreeze", &["--raw-double"]),
        fixture("schmitt_opfreeze"),
    ) else {
        eprintln!("skip: decks not present");
        return;
    };
    assert!(
        run.log.contains(PCAP) || run.stderr.contains(PCAP),
        "OP method 10 finds the OP, never silently"
    );
    assert!(
        !run.log.contains(NOTICE) && !run.stderr.contains(NOTICE),
        "the last resort does not run once method 10 converged"
    );
    let p = &run.plots[0];
    let r = p.npoints() - 1;
    let lr = lt.1.last().unwrap();
    let mut n = 0;
    for (j, col) in lt.0.iter().enumerate() {
        let Some(fs_out::plot::Column::Real(v)) = p.column(col) else {
            continue;
        };
        let e = rel(v[r], lr[j], 1e-9);
        eprintln!("{col}: ours {:e} LTspice {:e} rel {e:.2e}", v[r], lr[j]);
        assert!(e < 1e-4, "{col}: rel {e:e}");
        n += 1;
    }
    assert!(n >= 2, "compared {n} columns (no vacuous pass)");
}

/// Fallback statistics: `ltadev/selfsw/schmitt_self` fails its OP chain, the
/// last resort runs and falls back. In check mode its `stats.json` (loads, solves, `lu_*`,
/// `check_trace`, ...) must equal the run without the last resort (`FASTSPICE_OP_LAST_RESORT=0`)
/// line for line, timing lines aside (loads/solves +24, `lu_*` and `check_trace`
/// differed before `Engine::work_restore`).
#[test]
fn op_last_resort_fallback_check_stats_unchanged() {
    let src = root().join("tests/decks/ltadev/selfsw/schmitt_self.net");
    if !fs_spec::test_input(&src) {
        eprintln!("skip: decks not present");
        return;
    }
    let stats_of = |tag: &str, lr: &str| -> String {
        let dir = std::env::temp_dir().join(format!("fs-e2e-lr-{tag}-{}", tmp_tag()));
        std::fs::create_dir_all(&dir).unwrap();
        let deck = dir.join("schmitt_self.net");
        std::fs::copy(&src, &deck).unwrap();
        let out = std::process::Command::new(fs_spec::bin_exe!("fastspice"))
            .arg("-b")
            .arg(&deck)
            .arg("--stats")
            .args(["--mode", "check", "--raw-double"])
            .env("FASTSPICE_OP_LAST_RESORT", lr)
            .output_timeout()
            .expect("spawn fastspice");
        let stats =
            std::fs::read_to_string(deck.with_extension("stats.json")).unwrap_or_else(|e| {
                let err = String::from_utf8_lossy(&out.stderr);
                panic!("{tag}: no stats.json ({e}): {err}")
            });
        std::fs::remove_dir_all(&dir).ok();
        stats
    };
    // timing, and `lu_t2_iterations`: T2 iterations depend on when the background LU compile
    // lands (jit.rs `LuJitReport`; not deterministic, 1485..1560 here on repeated runs)
    const TIMING: [&str; 6] = ["time", "wall", "secs", "seconds", "rss", "lu_t2_iterations"];
    let keep = |s: &str| -> Vec<String> {
        // stats.json is one line: compare it field by field
        s.split([',', '{', '}', '[', ']'])
            .filter(|l| !TIMING.iter().any(|k| l.contains(k)))
            .map(str::to_owned)
            .collect()
    };
    let (on, off) = (stats_of("on", "1"), stats_of("off", "0"));
    assert!(
        on.contains("check_trace") && on.contains("\"loads\""),
        "check-mode stats: {on}"
    );
    let (a, b) = (keep(&on), keep(&off));
    for (x, y) in a.iter().zip(&b).filter(|(x, y)| x != y) {
        eprintln!("with last resort {x}\nwithout         {y}");
    }
    assert_eq!(
        a, b,
        "a fallback must leave stats.json as without the last resort"
    );
}

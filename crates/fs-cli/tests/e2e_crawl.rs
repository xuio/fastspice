//! G6 noise-crawl bound (projected since): a run whose
//! LTE-limited step crawls at a mean below `1e-4 maxstep` with frequent LTE rejections fails
//! with "Timestep too small" when finishing would take more than 1e8 further points; a crawl
//! whose end is in reach completes (LTspice has no point budget).
//! Smooth fine stepping without rejections (a 5 GHz sine, 480k points) completes.
//! `.options fs_crawl=0` is understood. Skips when the decks are not present.

mod common;
use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::{Command, Output};

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

/// Run deck `rel` (path under tests/decks) with extra args; None when the deck is missing.
fn run(rel: &str, args: &[&str]) -> Option<(Output, String, String)> {
    run_tran(rel, args, None)
}

/// [`run`] with the deck's `.tran` line replaced by `.tran <tran>` when given.
fn run_tran(rel: &str, args: &[&str], tran: Option<&str>) -> Option<(Output, String, String)> {
    let src = root().join("tests/decks").join(rel);
    if !fs_spec::test_input(&src) {
        return None;
    }
    let name = src.file_stem().unwrap().to_string_lossy().into_owned();
    let tag = format!("{}{}", args.join(""), tran.unwrap_or("")).replace(['-', '=', ' ', '.'], "");
    let dir = std::env::temp_dir().join(format!("fs-e2e-crawl-{name}{tag}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    match tran {
        None => {
            std::fs::copy(&src, &deck).unwrap();
        }
        Some(tr) => {
            let text = std::fs::read_to_string(&src).unwrap();
            let lines: Vec<String> = text
                .lines()
                .map(|l| {
                    if l.to_ascii_lowercase().starts_with(".tran") {
                        format!(".tran {tr}")
                    } else {
                        l.to_string()
                    }
                })
                .collect();
            std::fs::write(&deck, lines.join("\n") + "\n").unwrap();
        }
    }
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .args(["--no-raw", "--stats"])
        .args(args)
        .output_timeout()
        .expect("spawn fastspice");
    let stats = std::fs::read_to_string(deck.with_extension("stats.json")).unwrap_or_default();
    // the log is UTF-16LE, as LTspice writes it
    let log: Vec<u16> = std::fs::read(deck.with_extension("log"))
        .unwrap_or_default()
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    let log = String::from_utf16_lossy(&log);
    std::fs::remove_dir_all(&dir).ok();
    Some((out, stats, log))
}

/// Failure time `t=...` from a "Timestep too small ... at t=..." message.
fn fail_time(err: &str) -> f64 {
    err.split("at t=")
        .nth(1)
        .and_then(|s| s.split_whitespace().next())
        .and_then(|s| s.parse().ok())
        .unwrap_or_else(|| panic!("no failure time in {err}"))
}

/// Counter `key` (any depth) from `<deck>.stats.json`; None when absent.
fn counter(stats: &str, key: &str) -> Option<u64> {
    fn find(v: &serde_json::Value, key: &str) -> Option<u64> {
        match v {
            serde_json::Value::Object(m) => m
                .get(key)
                .and_then(serde_json::Value::as_u64)
                .or_else(|| m.values().find_map(|x| find(x, key))),
            _ => None,
        }
    }
    let v: serde_json::Value =
        serde_json::from_str(stats).unwrap_or_else(|e| panic!("{e}: {stats}"));
    find(&v, key)
}

/// The slow-window counter (`g6_slow_windows`, any depth) from `<deck>.stats.json`.
fn slow_windows(stats: &str) -> u64 {
    counter(stats, "g6_slow_windows").unwrap_or_else(|| panic!("no g6_slow_windows in {stats}"))
}

// gen_22 without Rpar crawls from ~0.70 ms at ~3.2e-5 maxstep with ~14 % LTE rejections
// (maxstep 4.8828125 us = 5 ms / 1024, kept explicitly where tstop changes).
// G18 is off in the two G6 crawl tests below: with it, gen_22 without Rpar no
// longer crawls (see `gen22_no_rpar_g18_avoids_the_crawl`), so they exercise G6 with
// `fs_ghost=0`.

/// A noise crawl whose finish is in reach (0.82 ms: ~0.3M further points) is not stopped
/// any more; the unprojected 8-window bound ended this run at t = 0.775 ms. The finished
/// crawl is logged (NOTICE), not silent.
#[test]
fn gen22_no_rpar_reachable_crawl_completes() {
    let Some((out, stats, log)) = run_tran(
        "gen/gen_22.net",
        // the crawl detector needs the crawl: with G3 (charge units) on, its
        // trapezoidal-ringing damping removes this ablation's crawl (the reachable run ends
        // in 225 points, the unreachable one fails at 0.44 ms); fs_g3units=0 keeps
        // the crawl this test is about; so does fs_swloc=0 (the switch-crossing location
        // locates the two switch flips and the run ends in 235 points)
        &[
            "--no-lrpar",
            "--option",
            "fs_ghost=0",
            "--option",
            "fs_g3units=0",
            "--option",
            "fs_swloc=0",
        ],
        Some("0 0.82m 0 4.8828125u"),
    ) else {
        return;
    };
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "gen_22 --no-lrpar to 0.82 ms must complete: {err}"
    );
    assert!(slow_windows(&stats) >= 8, "the crawl must be seen: {stats}");
    assert!(
        log.contains("NOTICE: from t = ") && log.contains("the step stayed LTE-limited"),
        "The finished crawl must be logged: {log}"
    );
}

/// The same crawl with tstop = 1 s projects to ~6e9 further points (> 1e8) and still
/// ends within 8 windows of its start.
#[test]
fn gen22_no_rpar_unreachable_crawl_fails() {
    let Some((out, _, _)) = run_tran(
        "gen/gen_22.net",
        // the crawl detector needs the crawl: with G3 (charge units) on, its
        // trapezoidal-ringing damping removes this ablation's crawl (the reachable run ends
        // in 225 points, the unreachable one fails at 0.44 ms); fs_g3units=0 keeps
        // the crawl this test is about; so does fs_swloc=0 (the switch-crossing location
        // locates the two switch flips and the run ends in 235 points)
        &[
            "--no-lrpar",
            "--option",
            "fs_ghost=0",
            "--option",
            "fs_g3units=0",
            "--option",
            "fs_swloc=0",
        ],
        Some("0 1 0 4.8828125u"),
    ) else {
        return;
    };
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success(),
        "gen_22 --no-lrpar to 1 s must fail: {err}"
    );
    assert!(
        err.contains("Timestep too small") && err.contains("LTE-limited crawl"),
        "{err}"
    );
    let t = fail_time(&err);
    assert!((7.0e-4..9.0e-4).contains(&t), "failure at t={t}");
}

/// G18 trap ghost current: without Rpar, L1 (270 mH) drives its current
/// through D3, a junction without capacitance; at D3's knee the trapezoidal companion current of
/// L1 rings without charge behind it (a ghost) and the crawl above starts there. G18 retries that
/// step at order 1 (one firing) and the run completes in about the points of the damped default
/// run; its waveform follows the default (Rpar) run except C2's ringing in the last of 32 windows
/// (fs-wavecmp: envelope 2 windows, rms 0, crossings 0). LTspice fails this deck
/// in both modes ("Time step too small", trouble with D3), so neither outcome has an LTspice
/// reference; the deck is ill-posed without damping.
///
/// `fs_swloc=0` as in the ablations above: with the switch-crossing location the steps
/// land on the deck's fast limit cycle and the run resolves it
/// with 26.9 million points: G18 still fires, the run ends, but nothing is avoided, and a debug
/// build runs into the process limit. The bound on the points keeps the test about its name.
#[test]
fn gen22_no_rpar_g18_avoids_the_crawl() {
    let args = ["--no-lrpar", "--option", "fs_swloc=0"];
    let Some((out, stats, _)) = run("gen/gen_22.net", &args) else {
        return;
    };
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let count = |key: &str| {
        stats
            .split(&format!("\"{key}\":"))
            .nth(1)
            .and_then(|s| s.trim_start().split([',', '}', '\n']).next())
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or_else(|| panic!("no {key} in {stats}"))
    };
    assert!(
        count("g18_fired") >= 1,
        "G18 must fire on gen_22 without Rpar: {stats}"
    );
    // 1082 points; the crawl takes millions
    assert!(count("points") < 10_000, "the run crawls: {stats}");
}

#[test]
fn gen22_default_completes() {
    let Some((out, _, _)) = run("gen/gen_22.net", &[]) else {
        return;
    };
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// The rescue of a Newton-limited crawl comes although accepted points land on the step floor.
#[test]
fn a_crawl_on_the_floor_is_rescued() {
    let deck = "crawl/ncrawl_nojac_pulse.net";
    let (out, stats, _) = run(deck, &[]).expect("tests/decks/crawl/ncrawl_nojac_pulse.net");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let c = |k: &str| counter(&stats, k).unwrap_or_else(|| panic!("no {k} in {stats}"));
    assert!(c("g6_ncrawl_raises") >= 1, "{stats}");
    assert!(c("points") < 10_000, "{stats}");
}

/// G3 band vetoes are counted (`g3_vetoed`) and bounded (at most
/// `G3_VETO_MAX` = 3 per accepted point, each taking a slot of the state's firing window), so a
/// run does not spiral into the noise crawl (the uncounted, unbounded veto took
/// gen_22 to 27.3M points). Since (G3 holds a linear inductor's flux at the legacy
/// threshold) G3 no longer fires on gen_22, so the veto bound is covered on gen_75, where G3
/// still fires and vetoes (f1408fix2 sweep 28 firings, 13 vetoes).
#[test]
fn g3_vetoes_counted_and_bounded() {
    let Some((out, stats, _)) = run("gen/gen_75.net", &[]) else {
        return;
    };
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let c = |k: &str| counter(&stats, k).unwrap_or_else(|| panic!("no {k} in {stats}"));
    let (fired, vetoed, points) = (c("g3_fired"), c("g3_vetoed"), c("points"));
    assert!(
        fired >= 1 && vetoed >= 1,
        "G3 fires and vetoes on gen_75: {stats}"
    );
    assert!(vetoed <= 3 * points, "{stats}");
}

/// gen_22's former G3 hits are on a linear inductor's flux, which keeps the legacy
/// threshold (counted `g3_flux_held`); the run still does not crawl.
#[test]
fn gen22_g3_flux_held_no_crawl() {
    let Some((out, stats, _)) = run("gen/gen_22.net", &[]) else {
        return;
    };
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let c = |k: &str| counter(&stats, k).unwrap_or_else(|| panic!("no {k} in {stats}"));
    let (held, points) = (c("g3_flux_held"), c("points"));
    assert!(held >= 1, "G3 holds the inductor flux on gen_22: {stats}");
    assert!(
        points < 20_000,
        "gen_22 must not crawl ({points} points): {stats}"
    );
}

#[test]
fn smooth_fine_stepping_completes() {
    let Some((out, stats, log)) = run("crawl/hf_sine.net", &[]) else {
        return;
    };
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        stats.contains("\"g6_slow_windows\": 0") || stats.contains("\"g6_slow_windows\":0"),
        "{stats}"
    );
    // statistics-only median rule: fine steps without LTE rejections are not slow either
    assert!(
        stats.contains("\"g6_slow_windows_med\": 0") || stats.contains("\"g6_slow_windows_med\":0"),
        "{stats}"
    );
    assert!(
        log.contains("Total elapsed time") && !log.contains("NOTICE: from t = "),
        "A log without a ring notice: {log}"
    );
}

#[test]
fn fs_crawl_option_is_understood() {
    let Some((out, _, _)) = run("crawl/hf_sine.net", &["--option", "fs_crawl=0"]) else {
        return;
    };
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// `"key": n` from a stats.json text (panics when absent; `counter` returns None).
fn counter_u64(stats: &str, key: &str) -> u64 {
    stats
        .split(&format!("\"{key}\":"))
        .nth(1)
        .and_then(|s| s.trim_start().split([',', '}', '\n']).next())
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or_else(|| panic!("no {key} in {stats}"))
}

/// G21 frozen trapezoidal history: on the guard deck, trapezoidal LTE
/// rejections whose limiting charge state has a frozen history (q1 == q2 bitwise, nonzero
/// companion current) are retried at order 1; the run takes fewer rejected attempts and fewer
/// points than with `fs_g21=0` (on gen_39: 577 vs 614 points, 32 vs 40
/// rejected). The crawl G21 was made for is a corpus deck. Without
/// the retries at located edges, which are in the same counters.
#[test]
fn g21_fires_and_saves_attempts() {
    let deck = "guards/g21_frozen_hist.net";
    let plain = ["--option", "fs_bedge=0"];
    let Some((on, s_on, _)) = run(deck, &plain) else {
        return;
    };
    let Some((off, s_off, _)) = run(deck, &[&plain[..], &["--option", "fs_g21=0"]].concat()) else {
        return;
    };
    for o in [&on, &off] {
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    }
    assert!(counter_u64(&s_on, "g21") >= 1, "G21 must fire: {s_on}");
    assert_eq!(
        counter_u64(&s_off, "g21"),
        0,
        "fs_g21=0 must turn G21 off: {s_off}"
    );
    assert!(
        counter_u64(&s_on, "rejected") < counter_u64(&s_off, "rejected"),
        "G21 must save rejected attempts: on {s_on} off {s_off}"
    );
    assert!(
        counter_u64(&s_on, "points") < counter_u64(&s_off, "points"),
        "G21 must save points: on {s_on} off {s_off}"
    );
    // below G21_NOTICE_MIN firings: no notice
    assert!(!String::from_utf8_lossy(&on.stderr).contains("NOTICE: G21"));
}

/// G21 decides on the limiting LTE state (`Engine::lte_who`): check mode runs T0 and T1 in
/// lockstep and fails on any difference, the limiting index included.
#[test]
fn g21_check_mode_t0_equals_t1() {
    let Some((out, stats, _)) = run("guards/g21_frozen_hist.net", &["--mode", "check"]) else {
        return;
    };
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        counter_u64(&stats, "g21") >= 1,
        "G21 must fire in check mode: {stats}"
    );
}

/// Final `V(a)` of a `crawl/ncrawl_nojac*` run against the exact value: 0.5 V when the loop
/// switches off (`off` s after 1 us), then the decay with R1*C1 = 1 us. The raise passes the end
/// of the window without error control: 1 mV.
fn nojac_end(rel: &str, off: f64) {
    let (_, _, _, p) = run_plots(rel, &[], 0.0).expect(rel);
    let a = *common::real(&p[0], "v(a)").last().unwrap();
    let want = 0.5 * fs_libm::exp(-(0.2e-6 - off) / 1e-6);
    assert!((a - want).abs() < 1e-3, "{rel}: V(a) {a}, exact {want}");
}

/// G6 Newton-limited crawl rescue on the LT-compat path
/// `G6_CRAWL_NEWTON_FAILS` Newton failures within one crawl start a Def Con
/// raise (`g6_ncrawl_raises`); without it the run ends at the 50k-point bound
/// (`fs_ncrawl_off_restores_the_old_crawl`, same deck).
/// The deck is a `NoJacob` loop. The tanh loop used before (`crawl/ncrawl_tanh.net`) crawled only
/// because points off its tanh were accepted; since it does not crawl
/// (`a_tanh_loop_follows_its_set_point_without_a_crawl`).
#[test]
fn newton_crawl_is_rescued_on_the_lt_path() {
    let deck = "crawl/ncrawl_nojac.net";
    let (out, stats, _) = run(deck, &[]).expect("tests/decks/crawl/ncrawl_nojac.net");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{err}");
    let n = counter(&stats, "g6_ncrawl_raises").unwrap_or(0);
    assert!(n > 0, "the Newton-limited crawl must be rescued: {stats}");
    // a rescue that has to raise over and over is not rescuing (measured: 4)
    assert!(n <= 30, "too many Newton-crawl raises ({n}): {stats}");
    let raises = counter(&stats, "g6_raises").unwrap_or(0);
    assert!(
        raises >= n,
        "every rescue is a G6 raise: {raises} < {n}: {stats}"
    );
    nojac_end(deck, 0.5e-9);
}

/// `.options fs_ncrawl=0` turns the rescue off: no Newton-crawl raises on the
/// LT-compat path (and no counter key).
#[test]
fn fs_ncrawl_off_restores_the_old_crawl() {
    // this test keeps the G6 crawl bound FIRING covered: the run must end at the bound, loudly
    let (out, stats, _) = run("crawl/ncrawl_nojac.net", &["--option", "fs_ncrawl=0"])
        .expect("tests/decks/crawl/ncrawl_nojac.net");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{err}");
    assert!(
        err.contains("points in a row below the step floor"),
        "{err}"
    );
    assert_eq!(counter(&stats, "g6_ncrawl_raises"), None, "{stats}");
    assert_eq!(counter(&stats, "g6_raises").unwrap_or(0), 0, "{stats}");
}

/// on the two decks the rescue was built with: a current loop with a 1 uV wide tanh, on for
/// 10 ns. Its exact V(a) is the set point V(s) within nanovolts from 5 ps after the start on.
/// Before accepted points lay up to 0.2 mV off, on the flat part of the tanh, where Newton
/// failed at every larger step: that was the crawl (5690 and 7662 points, 30 raises).
#[test]
fn a_tanh_loop_follows_its_set_point_without_a_crawl() {
    for (deck, max_points) in [
        ("crawl/ncrawl_tanh.net", 1000),
        ("crawl/ncrawl_straddle.net", 5000),
    ] {
        let args = ["--option", "plotwinsize=0", "--raw-double"];
        let (out, stats, _, p) = run_plots(deck, &args, 0.0).expect(deck);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{deck}: {err}");
        assert_eq!(counter(&stats, "g6_ncrawl_raises"), None, "{deck}: {stats}");
        assert!(
            counter_u64(&stats, "points") < max_points,
            "{deck}: {stats}"
        );
        let col = |c: &str| common::real(&p[0], c);
        let (t, a, s) = (col("time"), col("v(a)"), col("v(s)"));
        let on = |k: &usize| t[*k].abs() > 1.000005e-6 && t[*k].abs() < 1.01e-6;
        let worst = (0..t.len())
            .filter(on)
            .map(|k| (a[k] - s[k]).abs())
            .fold(0.0, fs_spec::fmax);
        assert!((0..t.len()).filter(on).count() > 5, "{deck}: no points");
        assert!(worst < 1e-6, "{deck}: V(a) is {worst} V off V(s)");
    }
}

/// One full run of `tests/decks/<rel>` (raw written, `--stats`): process output, stats JSON,
/// decoded log and the raw plots. None when the deck is missing.
fn run_plots(
    rel: &str,
    args: &[&str],
    min_s: f64,
) -> Option<(Output, String, String, Vec<fs_out::plot::Plot>)> {
    let src = root().join("tests/decks").join(rel);
    if !fs_spec::test_input(&src) {
        return None;
    }
    let name = src.file_stem().unwrap().to_string_lossy().into_owned();
    let tag = args.join("").replace(['-', '=', ' ', '.'], "");
    let dir = std::env::temp_dir().join(format!("fs-e2e-crawl-{name}{tag}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    std::fs::copy(&src, &deck).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .arg("--stats")
        .args(args)
        .output_timeout_at_least(min_s)
        .expect("spawn fastspice");
    let stats = std::fs::read_to_string(deck.with_extension("stats.json")).unwrap_or_default();
    let log = fs_out::log::decode_log(&std::fs::read(deck.with_extension("log")).unwrap());
    let raw = std::fs::read(deck.with_extension("raw")).expect("raw written");
    let plots = fs_out::raw::read_raw(&raw).expect("raw readable").plots;
    std::fs::remove_dir_all(&dir).ok();
    Some((out, stats, log, plots))
}

/// The default run of `tests/decks/<rel>` stops loudly ("Timestep too small") at the G6
/// law check, with the NOTICE and `g6_law_rejects` > 0. False when the deck is missing.
fn g6_law_stop(rel: &str) -> bool {
    let Some((out, stats, _)) = run(rel, &[]) else {
        return false;
    };
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{err}");
    assert!(err.contains("Timestep too small"), "{err}");
    assert!(err.contains("NOTICE: G6 heightened gmin"), "{err}");
    assert!(
        counter(&stats, "g6_law_rejects").is_some_and(|n| n > 0),
        "{stats}"
    );
    true
}

/// Bit-level fingerprint of the plots (names + every value; `Plot` holds a HashMap, so its
/// own Debug output is not stable).
fn plot_print(plots: &[fs_out::plot::Plot]) -> String {
    plots
        .iter()
        .map(|p| format!("{:?}|{:?}", p.names, p.cols))
        .collect::<Vec<_>>()
        .join("\n")
}

const CRAWL_WARNING: &str = "WARNING: G6 crawl";

/// Per-process floor (s) of `g6_dc_crawl_warns_once_without_changing_outputs` in debug builds
/// ~2x the measured debug wall of one run of `crawl/g6_crawl_warn.net` on the M4
/// laptop (load ~5.5: debug 3504 s for both runs, ~1750 s
/// each; release 146 s for both), so a slower or loaded host still passes while a hang still
/// fails.
const G6_WARN_DEBUG_FLOOR_S: f64 = 3600.0;

/// (warn only): a Def Con crawl that reaches `G6_DC_CRAWL_POINTS`
/// points below the step floor (a fuzz deck, tstop cut to 3.175 ms) gets ONE
/// default-on WARNING live on stderr and in the log, with `g6_crawl_dc_*` in the stats; the
/// run still finishes and its plots are bit-identical to `.options fs_dccrawl=0`, which only
/// silences the warning.
///
/// The crawl must reach `G6_DC_CRAWL_POINTS` points, so the deck cannot shrink; in the
/// debug profile each of its two runs takes ~30 min on the M4 laptop (measured),
/// far beyond the default per-process limit, so debug builds raise this test's floor to
/// [`G6_WARN_DEBUG_FLOOR_S`]. Release keeps the default limit.
#[test]
fn g6_dc_crawl_warns_once_without_changing_outputs() {
    let min_s = if cfg!(debug_assertions) {
        G6_WARN_DEBUG_FLOOR_S
    } else {
        0.0
    };
    // By default the deck stops loudly at the G6 law check (Def Con gmin levels above
    // G6_GMIN_MAX_LEVEL shunt its switches/diodes); the crawl warning is covered under the
    // pre- level rule `fs_g6gminlevel=50`
    if !g6_law_stop("crawl/g6_crawl_warn.net") {
        return;
    }
    let Some((on, on_stats, on_log, on_plots)) = run_plots(
        "crawl/g6_crawl_warn.net",
        &["--option", "fs_g6gminlevel=50"],
        min_s,
    ) else {
        return;
    };
    let (off, off_stats, off_log, off_plots) = run_plots(
        "crawl/g6_crawl_warn.net",
        &["--option", "fs_g6gminlevel=50", "--option", "fs_dccrawl=0"],
        min_s,
    )
    .unwrap();
    let on_err = String::from_utf8_lossy(&on.stderr);
    let off_err = String::from_utf8_lossy(&off.stderr);
    assert!(on.status.success(), "{on_err}");
    assert!(off.status.success(), "{off_err}");
    assert_eq!(on_err.matches(CRAWL_WARNING).count(), 1, "{on_err}");
    assert_eq!(on_log.matches(CRAWL_WARNING).count(), 1, "{on_log}");
    assert!(!off_err.contains(CRAWL_WARNING), "{off_err}");
    assert!(!off_log.contains(CRAWL_WARNING), "{off_log}");
    // With G23 (default on) part of the crawl runs as Def Con points (G23 rejects at
    // round-off-scale steps); they count too, so the WARNING comes earlier than without G23
    let ps = counter(&on_stats, "g6_crawl_dc_ps").unwrap_or_else(|| panic!("{on_stats}"));
    assert!(
        (3.12e9..3.175e9).contains(&(ps as f64)),
        "g6_crawl_dc_ps {ps}"
    );
    assert!(
        counter(&on_stats, "g6_crawl_dc_max").unwrap() >= 50_000,
        "{on_stats}"
    );
    assert_eq!(
        counter(&on_stats, "g6_crawl_dc_max"),
        counter(&off_stats, "g6_crawl_dc_max"),
        "the counters do not depend on fs_dccrawl"
    );
    assert!(!on_plots.is_empty());
    assert!(
        plot_print(&on_plots) == plot_print(&off_plots),
        "plots differ on vs off"
    );
    // mechanism sibling: without G23 and G24 (the v1.0.3 trajectory) the crawl is made
    // of normal points only; the same single WARNING, later, and the same .meas values
    let (g0, g0_stats, g0_log, _) = run_plots(
        "crawl/g6_crawl_warn.net",
        &[
            "--option",
            "fs_g6gminlevel=50",
            "--option",
            "fs_g23=0",
            "--option",
            "fs_g24=0",
        ],
        min_s,
    )
    .unwrap();
    let g0_err = String::from_utf8_lossy(&g0.stderr);
    assert!(g0.status.success(), "{g0_err}");
    assert_eq!(g0_err.matches(CRAWL_WARNING).count(), 1, "{g0_err}");
    assert_eq!(counter(&g0_stats, "g23_rejects"), Some(0), "{g0_stats}");
    let ps0 = counter(&g0_stats, "g6_crawl_dc_ps").unwrap_or_else(|| panic!("{g0_stats}"));
    assert!(
        (3.16e9..3.175e9).contains(&(ps0 as f64)),
        "g6_crawl_dc_ps {ps0} without G23/G24"
    );
    assert!(counter(&on_stats, "g23_rejects").unwrap() > 0, "{on_stats}");
    for m in ["m3", "m5"] {
        assert_eq!(meas_val(&on_log, m), meas_val(&g0_log, m), "{m}");
        assert!(meas_val(&on_log, m).is_some(), "{m}");
    }
}

/// A Def Con crawl that bridges below-floor points but stays far below the threshold
/// (a fuzz deck, tstop cut to 0.5 ms) gives no warning and the same plots
/// with and without `fs_dccrawl=0`.
#[test]
fn g6_dc_crawl_that_finishes_is_silent_and_unchanged() {
    // By default the deck stops loudly at the G6 law check; the crawl is covered under
    // the pre- level rule `fs_g6gminlevel=50`
    if !g6_law_stop("crawl/g6_crawl_fin.net") {
        return;
    }
    let Some((on, on_stats, on_log, on_plots)) = run_plots(
        "crawl/g6_crawl_fin.net",
        &["--option", "fs_g6gminlevel=50"],
        0.0,
    ) else {
        return;
    };
    let (off, _, _, off_plots) = run_plots(
        "crawl/g6_crawl_fin.net",
        &["--option", "fs_g6gminlevel=50", "--option", "fs_dccrawl=0"],
        0.0,
    )
    .unwrap();
    let on_err = String::from_utf8_lossy(&on.stderr);
    assert!(on.status.success(), "{on_err}");
    assert!(off.status.success());
    assert!(!on_err.contains(CRAWL_WARNING), "{on_err}");
    assert!(!on_log.contains(CRAWL_WARNING), "{on_log}");
    assert!(
        counter(&on_stats, "g6_crawl_dc_bridged").unwrap_or(0) > 0,
        "{on_stats}"
    );
    assert!(counter(&on_stats, "g6_crawl_dc_ps").is_none(), "{on_stats}");
    assert!(
        plot_print(&on_plots) == plot_print(&off_plots),
        "plots differ on vs off"
    );
}

/// `.meas` `name` from a log text (`name: ...=value ...`); None when absent.
fn meas_val(log: &str, name: &str) -> Option<f64> {
    log.lines()
        .find(|l| l.starts_with(&format!("{name}:")))
        .and_then(|l| l.split('=').nth(1))
        .and_then(|s| s.split_whitespace().next())
        .and_then(|s| s.parse().ok())
}

/// G18 junction link (`.options fs_ghostj`, default on)
/// after each snap of the BJT-latch DIAC the trapezoidal companion flows of its
/// BJT junction charges freeze as ghosts and fire the latch wrongly; with the junction charges
/// self-linked in G18 the ghost steps are retried at order 1 and the average gate-load power
/// lands on LTspice 17.2.4 (fixture guards/g18_bjt_latch.log, pavg 0.355637) under
/// both acceptance rules (fs_accept09=0/1). fs's converged value (`.tran 0 .3 0 1u`, 300k points,
/// the same with or without the link) is 0.3367 (-5.3 % vs LTspice), so the LTspice band is 8 %
/// and the link must also land within 1 % of the converged value; with `fs_ghostj=0` fs misses it
/// by +16 % (accept09) / 4.2x (accept09=0); 6x on an earlier version.
#[test]
fn g18_junction_link_keeps_the_bjt_latch() {
    let p = root().join("tests/fixtures/ltspice/guards/g18_bjt_latch.log");
    let Some(lt_log) = fs_spec::read_test_input(p) else {
        return;
    };
    let lt = meas_val(&lt_log, "pavg").expect("LT pavg");
    let deck = "guards/g18_bjt_latch.net";
    let v = |l: &str| meas_val(l, "pavg").expect("fs pavg");
    let Some((cv, _, l_cv)) = run_tran(deck, &["--option", "fs_ghostj=0"], Some("0 .3 0 1u"))
    else {
        return;
    };
    assert!(
        cv.status.success(),
        "{}",
        String::from_utf8_lossy(&cv.stderr)
    );
    let conv = v(&l_cv);
    for a in ["fs_accept09=0", "fs_accept09=1"] {
        let Some((on, s_on, l_on)) = run(deck, &["--option", a]) else {
            return;
        };
        // the contrast also switches the charge-unit G3 off: with only G18's link
        // off, G3's trapezoidal-ringing damping recovers part of the miss (0.3558 vs converged
        // 0.3367, 5.7 %); the default run above keeps G3 on
        let Some((off, s_off, l_off)) = run(
            deck,
            &[
                "--option",
                a,
                "--option",
                "fs_ghostj=0",
                "--option",
                "fs_g3units=0",
            ],
        ) else {
            return;
        };
        for o in [&on, &off] {
            assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        }
        let (p_on, p_off) = (v(&l_on), v(&l_off));
        assert!(
            (p_on - lt).abs() <= 0.08 * lt,
            "{a}: pavg {p_on}, LTspice {lt}"
        );
        assert!(
            (p_on - conv).abs() <= 0.01 * conv,
            "{a}: pavg {p_on}, converged {conv}"
        );
        assert!(
            (p_off - conv).abs() > 0.1 * conv,
            "{a} fs_ghostj=0 must miss: {p_off} vs converged {conv}"
        );
        assert!(
            counter_u64(&s_on, "g18_junction") >= 1,
            "{a}: the link must fire: {s_on}"
        );
        assert_eq!(counter_u64(&s_off, "g18_junction"), 0, "{a} off: {s_off}");
    }
    // check mode (T0 == T1 in lockstep) with the link on
    let Some((c, s_c, _)) = run(deck, &["--mode", "check"]) else {
        return;
    };
    assert!(c.status.success(), "{}", String::from_utf8_lossy(&c.stderr));
    assert!(counter_u64(&s_c, "g18_junction") >= 1, "check mode: {s_c}");
}

/// The G18 junction link covers only BJTs of complementary latch pairs (NPN and PNP with each
/// collector on the other's base). Every BJT self-linked (the earlier rule,
/// `G18_SELF_TOL_X` = 10) fired 355 times on the first 0.5 ms of the bipolar PLL (Tier-L
/// tl_pll_bjt: 38144 firings, rejections 92103 -> 171066, M4 wall -8.4 % over 50 ms, no accuracy
/// gain vs LTspice); the PLL has no such pair, so with the pair rule it is
/// bit-identical to the run without the link, while the latch deck keeps its two pairs.
#[test]
fn g18_junction_link_skips_bjts_outside_latch_pairs() {
    let Some((o, s, _)) = run("guards/g18_bjt_latch.net", &[]) else {
        return;
    };
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert_eq!(counter_u64(&s, "g18_jpairs"), 2, "{s}");
    assert!(counter_u64(&s, "g18_junction") >= 1, "{s}");
    let pll = "bench/tierl/tl_pll_bjt.net";
    let Some((o, s, _)) = run_tran(pll, &[], Some("0 0.5m 0")) else {
        return;
    };
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert_eq!(counter_u64(&s, "g18_jpairs"), 0, "{s}");
    assert_eq!(counter_u64(&s, "g18_junction"), 0, "{s}");
}

/// A Newton-limited crawl whose regrowth step fails just ABOVE the floor (the accepted steps all
/// below it) counts those failures toward the rescue while the crawl is in progress
/// With the rule taken out of the engine (only
/// failures below the floor counted) this deck needs 190,326 points and gets no raise; with it
/// 2628 points and one raise. (`crawl/ncrawl_straddle.net`, the deck used before, does not crawl
/// since.)
#[test]
fn newton_crawl_straddling_the_floor_is_rescued() {
    let deck = "crawl/ncrawl_nojac_floor.net";
    let (out, stats, _) = run(deck, &[]).expect("tests/decks/crawl/ncrawl_nojac_floor.net");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{err}");
    let n = counter(&stats, "g6_ncrawl_raises").unwrap_or(0);
    assert!(n > 0, "the straddling crawl must be rescued: {stats}");
    assert!(counter_u64(&stats, "points") < 20_000, "{stats}");
    nojac_end(deck, 0.25e-9);
}

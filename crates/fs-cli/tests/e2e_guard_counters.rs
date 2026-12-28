//! Guards that had no cargo test (spec audit): each one fires on a
//! committed deck and is counted in `<deck>.stats.json`. Skips when the decks
//! are not present.
//!
//! - G9 branch hold: a hold, released inconsistent (`g6/ring1n5-tm_sw2`) and consistent
//!   (`gen/gen_62`);
//! - G6 Def Con stall: `gen/gen_25` and `gen/gen_62` end in the stall net;
//! - G13 singular limit: a linear (ratio 0.5) OP convergence at a tangent root is accepted and
//!   counted (`g13/tangent_weak_count`, `fs_g13n=0`); the NoJacob exemption
//!   (`canary/dc_nojacob_rpar`);
//! - G13 non-root verification: the tangent root is held and confirmed (`g13/tangent_weak`),
//!   and the confirmed hold is undone: the raw is bit-identical to `fs_g13n=0` (C2);
//!   the creeping (`g13/nonroot_n520`) and the Jacobian-jump (`g13/nonroot_n498`) non-roots at a
//!   VDMOS threshold kink fail the attempt (`NonRoot`) and never pass as an OP;
//! - S3 ELTE self-check: a false early-LTE abort (`elte_false`, `gen/gen_36`).

mod common;
use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::Command;

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

struct Run {
    code: i32,
    stderr: String,
    stats: String,
}

fn run(rel: &str) -> Option<Run> {
    run_lim(rel, fs_spec::testproc::DEFAULT_TIMEOUT_S)
}

/// [`run`] with the e2e process limit raised to at least `min_s` seconds (known-slow decks).
fn run_lim(rel: &str, min_s: f64) -> Option<Run> {
    run_lim_args(rel, min_s, &[])
}

/// [`run_lim`] with extra command-line arguments.
fn run_lim_args(rel: &str, min_s: f64, args: &[&str]) -> Option<Run> {
    let src = root().join(format!("tests/decks/{rel}.net"));
    if !fs_spec::test_input(&src) {
        return None;
    }
    let name = rel.replace('/', "_");
    let dir = std::env::temp_dir().join(format!("fs-e2e-gc-{name}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    std::fs::copy(&src, &deck).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .arg("--stats")
        .arg("--no-raw")
        .args(args)
        .output_timeout_at_least(min_s)
        .expect("spawn fastspice");
    let stats = std::fs::read_to_string(deck.with_extension("stats.json")).unwrap_or_default();
    std::fs::remove_dir_all(&dir).ok();
    Some(Run {
        code: out.status.code().unwrap_or(-1),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        stats,
    })
}

/// The integer counter `key` of a stats.json text (first occurrence: one analysis).
fn counter(stats: &str, key: &str) -> u64 {
    let at = stats
        .find(&format!("\"{key}\":"))
        .unwrap_or_else(|| panic!("no counter {key}"))
        + key.len()
        + 3;
    let s = stats[at..].trim_start();
    let end = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    s[..end].parse().unwrap()
}

fn ok(rel: &str) -> Option<String> {
    let r = run(rel)?;
    assert_eq!(r.code, 0, "{rel}: {}", r.stderr);
    Some(r.stats)
}

/// G9: holds are counted and each one is released with a verification iteration
/// (consistent or inconsistent), within the per-analysis bound `max(1000, 1 %)`.
#[test]
fn g9_holds_are_released_and_counted() {
    let Some(s) = ok("g6/ring1n5-tm_sw2") else {
        return;
    };
    let (h, c, i) = (
        counter(&s, "g9_holds"),
        counter(&s, "g9_consistent"),
        counter(&s, "g9_inconsistent"),
    );
    println!("ring1n5-tm_sw2: holds {h} consistent {c} inconsistent {i}");
    assert!(h >= 1 && i >= 1, "a hold released inconsistent");
    assert!(c + i <= h, "at most one release per hold");
    // gen_62: since gen_25 finds its OP by inspection as LTspice 17.2.4 does
    // and releases no hold consistent; the stats scan of every gen_* deck at the fix
    // leaves gen_62 as the only public deck with a
    // consistent release (8 of 1000 holds, 29 s release on an x86-64 Linux host). It ends in the G6 "Def Con
    // stall" net; the partial stats.json counts what happened up to there.
    // ~8 min in the debug profile under suite load.
    let Some(s) = run_lim("gen/gen_62", fs_spec::testproc::SLOW_TIMEOUT_S).map(|r| r.stats) else {
        return;
    };
    let (h, c, i) = (
        counter(&s, "g9_holds"),
        counter(&s, "g9_consistent"),
        counter(&s, "g9_inconsistent"),
    );
    let points = counter(&s, "points");
    println!("gen_62: holds {h} consistent {c} inconsistent {i} points {points}");
    assert!(c >= 1, "a hold released consistent");
    assert!(c + i <= h);
    // the bound max(1000, 1 % of the points) per analysis; beyond it log only (g9_saturated)
    let one_pct = 0.01 * points as f64;
    let bound = if one_pct > 1000.0 { one_pct } else { 1000.0 };
    assert!(
        h as f64 <= bound,
        "holds bounded per analysis: {h} vs {bound}"
    );
}

/// G6 "Def Con stall": gen_25 and gen_62 get stuck in Def
/// Con at one time point (without the count bound they ran until another net: gen_62 548 s in
/// debug); the last 1000 Def Con points advance the time by less than 10 floors (1e-5 maxstep),
/// so gen_25 ends in the stall net, after at least 1000 Def Con points. gen_62 (LTspice 17.2.4
/// times out in Def Con, fixture gen/gen_62.lt.json) spends more Newton work per Def Con point
/// since the G17 componentwise probe, and since the G6 Newton-limited
/// crawl rescue (LT-compat path) it gets past the old stuck time point (1.18080e-3 s):
/// it ends in the net "Newton work per analysis" (also G6) instead. Either G6 net ends it
/// loudly; the stall net still needs its window. Since the G6 law check gen_62 may also
/// end in "Timestep too small" after Def Con points above `G6_GMIN_MAX_LEVEL` were rejected for
/// their switch shunt current (`g6_law_rejects` > 0), equally loud.
#[test]
fn g6_defcon_stall_ends_stuck_decks() {
    for (deck, nets) in [
        ("gen/gen_25", &["rescue budget: Def Con stall"][..]),
        (
            "gen/gen_62",
            &[
                "rescue budget: Def Con stall",
                "rescue budget: Newton work per analysis",
                "Timestep too small",
            ][..],
        ),
    ] {
        // gen_62 ~8 min in the debug profile under suite load (493 s)
        let Some(r) = run_lim(deck, fs_spec::testproc::SLOW_TIMEOUT_S) else {
            return;
        };
        let n = counter(&r.stats, "g6_uncontrolled");
        println!(
            "{deck}: rc {} g6_uncontrolled {n}; {}",
            r.code,
            r.stderr.trim()
        );
        assert_ne!(r.code, 0, "{deck}: {}", r.stderr);
        assert!(
            nets.iter().any(|net| r.stderr.contains(net)),
            "{deck}: {}",
            r.stderr
        );
        // the rescue-budget nets also say "Timestep too small (rescue budget: ...)"
        if !r.stderr.contains("rescue budget:") {
            assert!(
                counter(&r.stats, "g6_law_rejects") > 0,
                "{deck}: {}",
                r.stats
            );
        }
        if r.stderr.contains("rescue budget: Def Con stall") {
            assert!(n >= fs_spec::guards::G6_STALL_WINDOW as u64, "{deck}: {n}");
        } else {
            assert!(n >= 1, "{deck}: ended outside Def Con: {n}");
        }
    }
}

/// G13 (a) with the non-root verification off (`fs_g13n=0`): a linear OP convergence at a
/// tangent root (Newton halves the distance to the double root every iteration) is accepted and
/// counted; the value is the root within the node tolerance.
/// The parabola is weak (1 uA/V^2): with 1 A/V^2 (`g13/tangent_op_count`, used before) the function
/// test leads Newton into the superlinear range (`a_tangent_root_is_solved_exactly`).
#[test]
fn g13_counts_a_linear_convergence() {
    let Some(r) = run("g13/tangent_weak_count") else {
        return;
    };
    assert_eq!(r.code, 0, "{}", r.stderr);
    let n = counter(&r.stats, "g13_singular");
    println!("tangent_weak: g13_singular {n}; stderr {}", r.stderr);
    assert!(n >= 1, "{}", r.stats);
    assert_eq!(counter(&r.stats, "g13_saturated"), 0);
}

/// G13 non-root verification: the linear convergence at the tangent root is held,
/// Newton continues into the superlinear range of one of the split roots, and that is accepted
/// (a root, not a non-root).
#[test]
fn g13n_confirms_a_tangent_root() {
    let Some(r) = run("g13/tangent_weak") else {
        return;
    };
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert!(!r.stderr.contains("core:op:skipped"), "{}", r.stderr);
    assert!(counter(&r.stats, "g13n_creep") >= 1, "{}", r.stats);
    assert!(counter(&r.stats, "g13n_root") >= 1, "{}", r.stats);
    assert_eq!(counter(&r.stats, "g13n_nonroot"), 0, "{}", r.stats);
}

/// `g13/tangent_op` (1 A/V^2) ends on one of its two roots, 1 V +- 31.62 uV (exact:
/// (v-1)^2 = v/1G), with and without the non-root verification and without a hold. Before, the
/// linear convergence was accepted 977 uV from 1 V.
#[test]
fn a_tangent_root_is_solved_exactly() {
    for deck in ["tangent_op", "tangent_op_count"] {
        let src = root().join(format!("tests/decks/g13/{deck}.net"));
        let Some(text) = fs_spec::read_test_input(&src) else {
            return;
        };
        let r = common::try_run_text(deck, &text, &["--stats", "--raw-double"])
            .unwrap_or_else(|e| panic!("{e}"));
        let v = common::real(&r.plots[0], "v(n)")[0];
        let off = ((v - 1.0).abs() - 3.1623e-5).abs();
        assert!(off < 1e-6, "{deck}: V(n) = 1 {:+e}", v - 1.0);
        assert_eq!(counter(&r.stats, "g13_singular"), 0, "{deck}: {}", r.stats);
    }
}

/// G13n save-and-undo (C2): a hold that ends as a root (a false trigger) leaves the solve
/// bit-identical to the unguarded one. The tangent root triggers a creep hold that is confirmed
/// (`g13n_root`) and undone (`g13n_undone`); the raw (its `Date:` line masked) equals the raw
/// with `--option fs_g13n=0`, byte for byte.
#[test]
fn g13n_false_trigger_is_bit_identical() {
    let src = root().join("tests/decks/g13/tangent_weak.net");
    if !fs_spec::test_input(&src) {
        return;
    }
    let raw_of = |tag: &str, args: &[&str]| -> (Vec<u8>, String) {
        let dir = std::env::temp_dir().join(format!("fs-e2e-gc-g13n-{tag}-{}", common::tmp_tag()));
        std::fs::create_dir_all(&dir).unwrap();
        let deck = dir.join("tangent_weak.net");
        std::fs::copy(&src, &deck).unwrap();
        let out = Command::new(fs_spec::bin_exe!("fastspice"))
            .arg("-b")
            .arg(&deck)
            .arg("--stats")
            .args(args)
            .output_timeout()
            .expect("spawn fastspice");
        let err = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(out.status.success(), "{tag}: {err}");
        let raw = std::fs::read(deck.with_extension("raw")).expect("raw written");
        let stats = std::fs::read_to_string(deck.with_extension("stats.json")).unwrap();
        std::fs::remove_dir_all(&dir).ok();
        (mask_date(raw), stats)
    };
    let (on, st) = raw_of("on", &[]);
    let (off, st_off) = raw_of("off", &["--option", "fs_g13n=0"]);
    assert!(counter(&st, "g13n_creep") >= 1, "{st}");
    assert!(counter(&st, "g13n_root") >= 1, "{st}");
    assert!(counter(&st, "g13n_undone") >= 1, "{st}");
    assert_eq!(counter(&st, "g13n_inexact"), 0, "{st}");
    assert_eq!(counter(&st_off, "g13n_undone"), 0, "{st_off}");
    assert!(on == off, "raw differs between fs_g13n on and off");
    // check mode: the undone hold's iterations leave the lockstep fingerprint too (C2;
    // the raw was equal but `check_trace` differed on every undone deck)
    let (con, cst) = raw_of("con", &["--mode", "check"]);
    let (coff, cst_off) = raw_of("coff", &["--mode", "check", "--option", "fs_g13n=0"]);
    assert!(counter(&cst, "g13n_undone") >= 1, "{cst}");
    assert!(
        con == coff,
        "check-mode raw differs between fs_g13n on and off"
    );
    assert_eq!(
        counter(&cst, "check_trace"),
        counter(&cst_off, "check_trace"),
        "check_trace differs between fs_g13n on and off"
    );
}

/// The raw file with its header's `Date:` line (UTF-16LE) masked, as scripts/out_bitcmp.py.
fn mask_date(b: Vec<u8>) -> Vec<u8> {
    let enc = |s: &str| -> Vec<u8> { s.encode_utf16().flat_map(|u| u.to_le_bytes()).collect() };
    let (key, nl) = (enc("Date: "), enc("\n"));
    let at = {
        let find = |from: usize, pat: &[u8]| {
            (from..b.len().saturating_sub(pat.len() - 1))
                .find(|&k| (k - from) % 2 == 0 && b[k..].starts_with(pat))
        };
        find(0, &key).and_then(|i| find(i, &nl).map(|j| (i, j)))
    };
    match at {
        Some((i, j)) => [&b[..i], &key[..], b"<date>", &b[j..]].concat(),
        None => b,
    }
}

/// G13 non-root verification (trace): from these nodesets direct Newton converges
/// onto v(g)=0.498201, a minimum of |f| at the VDMOS threshold kink (KCL residual ~4e-14 <
/// abstol), by a creep (n520) or with a residual that shrank far less than the step (n498). The
/// held iterate leaves the tolerance on continuing: the direct Newton fails `NonRoot` and the
/// OP is never this point silently (here every OP method fails loudly; LTspice 17.2.4 gives
/// 1.79922 on n520 and fails every method on n498).
#[test]
fn g13n_rejects_threshold_non_roots() {
    for (deck, trig) in [
        ("g13/nonroot_n520", "g13n_creep"),
        ("g13/nonroot_n498", "g13n_jump"),
    ] {
        let Some(r) = run(deck) else {
            return;
        };
        println!("{deck}: {}", r.stderr);
        assert!(counter(&r.stats, trig) >= 1, "{deck}: {}", r.stats);
        assert!(
            counter(&r.stats, "g13n_nonroot") >= 1,
            "{deck}: {}",
            r.stats
        );
        assert!(
            r.stderr.contains("direct Newton: NonRoot"),
            "{deck}: {}",
            r.stderr
        );
        assert!(r.stderr.contains("core:op:skipped"), "{deck}: {}", r.stderr);
    }
}

/// G13 exemption: the NoJacob B source's own unknown converges linearly by
/// construction; counted as `g13_nojacob`, not as a singular limit.
#[test]
fn g13_nojacob_is_exempt() {
    let Some(s) = ok("canary/dc_nojacob_rpar") else {
        return;
    };
    assert!(counter(&s, "g13_nojacob") >= 1, "{s}");
    assert_eq!(counter(&s, "g13_singular"), 0, "{s}");
}

/// S3 ELTE self-check: a retry whose converged estimate exceeds
/// `ELTE_FALSE_FACTOR` times the aborting one marks the abort false (`elte_false`), never more
/// often than there were aborts.
#[test]
fn elte_false_aborts_are_counted() {
    // gen_36 needs Def Con gmin levels above G6_GMIN_MAX_LEVEL whose diode shunt current breaks
    // the G6 law check: by default it stops loudly before its first ELTE abort, so the
    // pre- level rule (`fs_g6gminlevel=50`) keeps the ELTE path covered
    let Some(s) = run_lim_args(
        "gen/gen_36",
        fs_spec::testproc::DEFAULT_TIMEOUT_S,
        &["--option", "fs_g6gminlevel=50"],
    )
    .map(|r| r.stats) else {
        return;
    };
    let (f, a) = (counter(&s, "elte_false"), counter(&s, "elte_aborts"));
    println!("gen_36: elte_false {f} of {a} aborts");
    assert!(f >= 1 && f <= a, "{s}");
}

/// A `.dc` point after the first whose continuation Newton fails is solved by the OP
/// direct Newton or a full `.op` search; it is counted as `dc_op_fallbacks` (never silent), at most once per such point, and
/// the counter is absent where every point continued.
#[test]
fn dc_op_fallbacks_are_counted() {
    let Some(s) = ok("core/dc_op_fallback") else {
        return;
    };
    let n = counter(&s, "dc_op_fallbacks");
    println!("dc_op_fallback: dc_op_fallbacks {n}");
    // 4 points: the first is the sweep's own .op, so at most 3 can fall back
    assert!((1..=3).contains(&n), "{s}");
    let Some(s) = ok("core/dc_op_nofallback") else {
        return;
    };
    assert!(!s.contains("\"dc_op_fallbacks\""), "{s}");
}

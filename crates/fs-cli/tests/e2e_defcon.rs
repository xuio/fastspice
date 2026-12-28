//! G6 Def Con heightened gmin: at the k-th raise of a
//! Def Con interval a switch's gmin becomes `gmin * 2^(k+1)` (LTspice 17.2.4, black-box probe
//! q-dcsw). Decks `tests/decks/g6/`. Skips when the decks are not present.
//!
//! - `chatter_rings_complete`: a self-controlled hard switch (Vh = 0) chatters in a sliding mode
//!   where neither state is consistent; before the rule every raise attempt failed Newton and
//!   the runs ended with "Timestep too small" (h = 1.25e-19 s) where LTspice finishes;
//! - `defcon_point_matches_ltspice` (`dcsw_gear`, gear = backward Euler, so the raw point is
//!   the solve): LTspice's first Def Con point after the chatter starts has v(y) =
//!   0.48850310680372794 V at h = maxstep (I(Vm) = 1.0490529e-3 A = (1e-9 + 1e-12 * 2^31) S *
//!   v(y)); ours must land on the same point.
//! - `defcon_gmin_scales_device_stamps` (`defcon_gmin_dev`):
//!   the same chatter plus probe nodes, each fed by 1 V through 1 G into one device; at
//!   the first Def Con point the shunt each device adds (`log2(G/gmin)`) matches LTspice's.
//! - `defcon_gmin_hold_reaches_ltspice_duty` (`defcon_gmin_dev`): the
//!   default G6 rule chatters about 1.5x as often as LTspice; `.options fs_g6hold=3` keeps the
//!   heightened gmin for 3 normally accepted points and comes within 20 % of LTspice's cycle
//!   count and 5 % of its mean i(vn).
//! - `defcon_notice_names_meas` (G6 Def Con notice): a
//!   `.meas` decided inside a Def Con interval is named in a WARNING (log and stderr); the
//!   crossing that starts the chatter and an integral are not; a healthy deck stays silent.

mod common;
use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::Command;

use fs_out::plot::{Column, Plot};
use fs_out::raw::read_raw;

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

fn col<'a>(p: &'a Plot, n: &str) -> &'a [f64] {
    match p.column(n) {
        Some(Column::Real(v)) => v,
        _ => panic!("no column {n} in {:?}", p.names),
    }
}

struct Run {
    code: i32,
    stderr: String,
    stats: String,
    raw: Option<fs_out::raw::RawFile>,
    log: String,
}

fn run(name: &str) -> Option<Run> {
    run_lim(name, fs_spec::testproc::DEFAULT_TIMEOUT_S)
}

/// [`run`] with the e2e process limit raised to at least `min_s` seconds (known-slow decks).
fn run_lim(name: &str, min_s: f64) -> Option<Run> {
    run_args_lim(name, &[], min_s)
}

/// `run` with extra command-line arguments (e.g. `--option key=value`).
fn run_args(name: &str, args: &[&str]) -> Option<Run> {
    run_args_lim(name, args, fs_spec::testproc::DEFAULT_TIMEOUT_S)
}

/// [`run_args`] with the e2e process limit raised to at least `min_s` seconds.
fn run_args_lim(name: &str, args: &[&str], min_s: f64) -> Option<Run> {
    let src = root().join(format!("tests/decks/g6/{name}.net"));
    if !fs_spec::test_input(&src) {
        return None;
    }
    let dir = std::env::temp_dir().join(format!(
        "fs-e2e-defcon-{name}-{}-{}",
        args.len(),
        common::tmp_tag()
    ));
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
    let raw = std::fs::read(deck.with_extension("raw"))
        .ok()
        .and_then(|b| read_raw(&b).ok());
    let stats = std::fs::read_to_string(deck.with_extension("stats.json")).unwrap_or_default();
    let log = std::fs::read(deck.with_extension("log"))
        .map(|b| fs_out::log::decode_log(&b))
        .unwrap_or_default();
    std::fs::remove_dir_all(&dir).ok();
    Some(Run {
        code: out.status.code().unwrap_or(-1),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        stats,
        raw,
        log,
    })
}

/// The integer counter `key` of a stats.json text.
fn counter(stats: &str, key: &str) -> Option<u64> {
    let at = stats.find(&format!("\"{key}\":"))? + key.len() + 3;
    let s = stats[at..].trim_start();
    let end = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    s[..end].parse().ok()
}

#[test]
fn chatter_rings_complete() {
    let mut bad = Vec::new();
    // (deck, LTspice's '+' count per Def Con line where it is constant)
    for (name, lt_level) in [
        ("ring6n_sw", Some(30)),
        ("ring60n_sw", None),
        ("ring1n5_sw", None),
        ("ring1n5_sw2", None),
    ] {
        let Some(r) = run(name) else { return };
        if r.code != 0 {
            bad.push(format!("{name}: exit {}: {}", r.code, r.stderr.trim()));
            continue;
        }
        let level = counter(&r.stats, "g6_gmin_level");
        if level.is_none_or(|l| l == 0) || lt_level.is_some_and(|l| level != Some(l)) {
            bad.push(format!(
                "{name}: g6_gmin_level {level:?}, LTspice {lt_level:?}"
            ));
        }
        let p = &r.raw.expect("raw").plots[0];
        let y = col(p, "v(y)");
        let ymax = y.iter().fold(0.0f64, |m, v| fs_spec::fmax(m, v.abs()));
        // the 1 mA chatter source never drives v(y) far above Vt = 0.5 V
        if ymax > 1.0 {
            bad.push(format!("{name}: max |v(y)| {ymax:e}"));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

#[test]
fn defcon_point_matches_ltspice() {
    let Some(r) = run("dcsw_gear") else { return };
    assert_eq!(r.code, 0, "{}", r.stderr);
    let p = &r.raw.expect("raw").plots[0];
    let (t, y) = (col(p, "time"), col(p, "v(y)"));
    let maxstep = 240e-9 / 1024.0;
    // the first Def Con point: a maxstep-long step right after the collapse (a step < 1 fs);
    // LTspice: t = 1.2344 ns, v(y) = 0.4885031067840778 (every later window starts the same
    // to 2e-11)
    let k = (2..t.len())
        .find(|&k| t[k] - t[k - 1] > 0.99 * maxstep && t[k - 1] - t[k - 2] < 1e-15)
        .expect("a Def Con point");
    let lt = 0.488_503_106_784_077_8;
    assert!(
        (y[k] - lt).abs() < 1e-6,
        "first Def Con point t = {:e}: v(y) {} vs LTspice {lt}",
        t[k],
        y[k]
    );
}

#[test]
fn defcon_gmin_scales_device_stamps() {
    // ~10 min in the debug profile under suite load (619 s)
    let Some(r) = run_lim("defcon_gmin_dev", fs_spec::testproc::SLOW_TIMEOUT_S) else {
        return;
    };
    assert_eq!(r.code, 0, "{}", r.stderr);
    let p = &r.raw.expect("raw").plots[0];
    let t = col(p, "time");
    let maxstep = 240e-9 / 1024.0;
    let k = (2..t.len())
        .find(|&k| t[k] - t[k - 1] > 0.99 * maxstep && t[k - 1] - t[k - 2] < 1e-15)
        .expect("a Def Con point");
    // LTspice 17.2.4 (gear), first Def Con point t = 1.234375 ns (n = 30 '+'): log2(G/gmin) of
    // the shunt seen by each probe node, G = (1 - v) / (1e9 * (v - vref)). Static probes (no
    // device capacitance at the node) are exact powers of two (gmin * 2^31 per gmin stamp; the
    // ideal diode's gmin/1000); probes with device capacitance (MOS2/3, BSIM3/4) are still
    // charging, so they get a looser band. Before the device probes read ~0 (only `xs`,
    // the switch, scaled).
    let probes: [(&str, f64, f64, f64); 11] = [
        ("v(xr)", 0.0, 0.0, 1e-3),
        ("v(xd)", 0.0, 31.0, 1e-3),
        ("v(xi)", 0.0, 21.034_22, 1e-3),
        ("v(xm1)", 0.0, 32.0, 1e-3),
        ("v(xm2)", 0.0, 21.432_62, 0.25),
        ("v(xm3)", 0.0, 21.432_62, 0.25),
        ("v(xm8)", 0.0, 19.396_34, 0.25),
        ("v(xm14)", 0.0, 22.640_72, 0.25),
        ("v(xq)", 0.0, 31.0, 1e-3),
        ("v(xj)", -10.0, 13.759_83, 1e-3),
        ("v(xs)", 0.0, 31.0, 1e-3),
    ];
    let mut bad = Vec::new();
    for (n, vref, lt, tol) in probes {
        let v = col(p, n)[k];
        let g = (1.0 - v) / (1e9 * (v - vref));
        let lv = if g > 0.0 {
            fs_libm::log2(g / 1e-12)
        } else {
            0.0
        };
        if (lv - lt).abs() > tol {
            bad.push(format!("{n}: {lv:.5} vs LTspice {lt} (tol {tol})"));
        }
    }
    assert!(
        bad.is_empty(),
        "first Def Con point t = {:e}: {bad:?}",
        t[k]
    );
}

/// Chatter cycles (Def Con entries seen on the probe `v(xd)`: normal gmin -> heightened) and the
/// time mean of `i(vn)` (the JFET gate-junction shunt current, which scales with the heightened
/// gmin) of a `defcon_gmin_dev` run.
fn gmin_duty(r: Run) -> (usize, f64) {
    assert_eq!(r.code, 0, "{}", r.stderr);
    let p = &r.raw.expect("raw").plots[0];
    let (t, xd, iv) = (col(p, "time"), col(p, "v(xd)"), col(p, "i(vn)"));
    let cycles = (1..t.len())
        .filter(|&k| xd[k] < 0.5 && xd[k - 1] >= 0.5)
        .count();
    let area: f64 = (1..t.len())
        .map(|k| (t[k] - t[k - 1]) * (iv[k] + iv[k - 1]) / 2.0)
        .sum();
    (cycles, area / (t[t.len() - 1] - t[0]))
}

/// `.options fs_g6hold=K` keeps the Def Con gmin for K normally accepted
/// (LTE-checked) points. LTspice 17.2.4 (gear) holds its Def Con point plus 3 steps of 0.234 ns
/// per chatter cycle: 329 cycles in 240 ns, mean i(vn) 19.888 mA. The default G6 rule (gmin
/// returns after the first normal point) chatters 492 times at 17.90 mA (-10 %); with K = 3
/// 368 cycles at 19.31 mA (-2.9 %): the rest is LTspice's held, unchecked
/// third step, which the G6 rule does not take (no unchecked growth).
#[test]
fn defcon_gmin_hold_reaches_ltspice_duty() {
    // minutes per run in a debug build, like the test above
    let min_s = fs_spec::testproc::SLOW_TIMEOUT_S;
    let Some(base) = run_lim("defcon_gmin_dev", min_s) else {
        return;
    };
    let (lt_cycles, lt_ivn) = (329.0, 19.888e-3);
    let (c1, i1) = gmin_duty(base);
    // the default is the G6 rule (the known deviation, G6 heightened gmin)
    assert!(
        c1 as f64 > 1.3 * lt_cycles,
        "default: {c1} cycles, i(vn) {i1:e}"
    );
    let hold = ["--option", "fs_g6hold=3"];
    let r = run_args_lim("defcon_gmin_dev", &hold, min_s).expect("deck");
    let (c3, i3) = gmin_duty(r);
    assert!(
        (c3 as f64) < 1.2 * lt_cycles && (c3 as f64) > 0.95 * lt_cycles,
        "fs_g6hold=3: {c3} cycles vs LTspice 329"
    );
    assert!(
        ((i3 - lt_ivn) / lt_ivn).abs() < 0.05,
        "fs_g6hold=3: i(vn) mean {i3:e} vs LTspice {lt_ivn:e}"
    );
}

#[test]
fn defcon_notice_names_meas() {
    let Some(r) = run("notice_ring6n") else {
        return;
    };
    assert_eq!(r.code, 0, "{}", r.stderr);
    let line = |text: &str| {
        text.lines()
            .find(|l| l.contains("WARNING: Def Con (forced time steps"))
            .map(str::to_string)
    };
    let w = line(&r.stderr).expect("the notice on stderr");
    assert!(w.starts_with("fastspice: WARNING: Def Con"), "{w}");
    assert!(w.contains("yat (t = 6.2e-08)"), "{w}");
    assert!(!w.contains("ty (") && !w.contains("cavg"), "{w}");
    let l = line(&r.log).expect("the notice in the log");
    assert_eq!(format!("fastspice: {l}"), w);
    let Some(q) = run("notice_quiet") else {
        return;
    };
    assert_eq!(q.code, 0, "{}", q.stderr);
    // (the deck title, echoed in the log, names the rule: look for the notice itself)
    assert!(
        line(&q.stderr).is_none() && line(&q.log).is_none(),
        "{}",
        q.stderr
    );
    assert!(
        !q.log.contains("Heightened Def Con"),
        "the healthy ring has no Def Con"
    );
}

/// The log lists every Def Con interval, as LTspice 17.2.4 does (it listed only the
/// first 16): notice_ring6n takes more than 16, one `Heightened Def Con` line each
/// (`g6_entries`), and no "not listed" line below the 2^20 cap.
#[test]
fn log_lists_every_defcon_interval() {
    let Some(r) = run("notice_ring6n") else {
        return;
    };
    assert_eq!(r.code, 0, "{}", r.stderr);
    let n = counter(&r.stats, "g6_entries").expect("g6_entries");
    let lines = r
        .log
        .lines()
        .filter(|l| l.starts_with("Heightened Def Con from "))
        .count() as u64;
    assert!(n > 16, "the probe needs more than 16 intervals: {n}");
    assert_eq!(lines, n, "log lines vs g6_entries");
    assert!(!r.log.contains("not listed"), "{}", r.log);
}

/// `ring6n_sw10a` is the q-dcsw ring with a 10 A chatter (Ron 0.01):
/// only a Def Con shunt of `gmin*2^(n+1)*Vt >= 10 A` (n = 44, 20 S across the switch) makes the
/// raise converge. Uncapped, that point was accepted with the switch shorted by the shunt and
/// the run ended rc 0 (silent-wrong; an external deck the same way). With the cap
/// `G6_GMIN_MAX_LEVEL` a level above it is used only through the G6 law check, which
/// rejects these points: the run fails loudly or converges without them.
#[test]
fn defcon_gmin_level_capped() {
    use fs_spec::guards::G6_GMIN_MAX_LEVEL;
    let Some(r) = run("ring6n_sw10a") else { return };
    let level = counter(&r.stats, "g6_gmin_level");
    if r.code == 0 {
        let level = level.expect("g6_gmin_level");
        assert!(
            level <= u64::from(G6_GMIN_MAX_LEVEL),
            "level {level} above the cap {G6_GMIN_MAX_LEVEL}"
        );
        assert_eq!(
            counter(&r.stats, "g6_gmin_hi_points"),
            Some(0),
            "{}",
            r.stats
        );
    } else {
        assert!(
            r.stderr.contains("Timestep too small") || r.log.contains("Timestep too small"),
            "exit {}: {}",
            r.code,
            r.stderr.trim()
        );
        // above the cap only through the G6 law check, which rejected points here
        assert!(
            level.is_none_or(|l| l <= u64::from(G6_GMIN_MAX_LEVEL))
                || counter(&r.stats, "g6_law_rejects").is_some_and(|n| n > 0),
            "{}",
            r.stats
        );
    }
    // `fs_g6gminlevel=50` (= G6_MAX_RAISES: no cap, the pre-rule) reaches the shorting
    // level again; the safety counter sees those accepted points
    let r = run_args("ring6n_sw10a", &["--option", "fs_g6gminlevel=50"]).expect("deck");
    assert_eq!(r.code, 0, "{}", r.stderr.trim());
    let level = counter(&r.stats, "g6_gmin_level").expect("g6_gmin_level");
    assert!(
        level > u64::from(G6_GMIN_MAX_LEVEL),
        "uncapped level {level}"
    );
    assert!(
        counter(&r.stats, "g6_gmin_hi_points").is_some_and(|n| n > 0),
        "{}",
        r.stats
    );
}

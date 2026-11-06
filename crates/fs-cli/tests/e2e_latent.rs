//! LAT-1 latent lanes (`.options fs_latent=<k>`): probe decks where
//! a latent lane's record and first-order charges carry the result (metastable latches, slow
//! ramps under weak drivers, an oscillator start-up from its OP; with `.op`, `.step`, PWL/PULSE
//! breakpoints and rejected steps). Each runs with latent lanes on in check mode (T0 == T1 ==
//! T2 on every point) and off; the waveforms agree within the bounds below and the latent
//! counts show that the scheme ran (and that its masked guard did not trip).

mod common;

use common::*;
use fs_out::Plot;

/// `device fs:latent:BSIM3:<key>: <count> (...)` of the run's log (0 when absent).
fn latent(r: &Run, key: &str) -> u64 {
    let pat = format!("device fs:latent:BSIM3:{key}: ");
    r.log
        .lines()
        .filter_map(|l| l.split_once(&pat))
        .map(|(_, rest)| {
            rest.split_whitespace()
                .next()
                .and_then(|n| n.parse::<u64>().ok())
                .unwrap()
        })
        .sum()
}

/// Largest difference of the `v(...)` vectors of `b` from `a` (on `a`'s time points) relative to
/// the vector's span in `a`, and the largest shift of the 50 % crossings (s) over vectors with
/// a span above 0.5 V and the same number of crossings.
fn diff(a: &Plot, b: &Plot) -> (f64, String, f64, String) {
    let (mut e, mut en, mut sh, mut sn) = (0.0f64, String::new(), 0.0f64, String::new());
    for n in a.names.iter().skip(1) {
        let n = n.to_lowercase();
        if !n.starts_with("v(") {
            continue;
        }
        let (ya, yb) = (real(a, &n), real(b, &n));
        let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
        for &y in ya {
            lo = fs_spec::fmin(lo, y);
            hi = fs_spec::fmax(hi, y);
        }
        let span = fs_spec::fmax(hi - lo, 1e-3);
        for (&t, &y) in a.x().iter().zip(ya) {
            let d = (interp(b.x(), yb, t) - y).abs() / span;
            if d > e {
                (e, en) = (d, format!("{n} at {t:e}"));
            }
        }
        if hi - lo > 0.5 {
            let lv = 0.5 * (hi + lo);
            let cross = |xs: &[f64], ys: &[f64]| {
                let mut c = Vec::new();
                for k in 1..ys.len() {
                    if (ys[k - 1] - lv) * (ys[k] - lv) < 0.0 {
                        c.push(
                            xs[k - 1]
                                + (lv - ys[k - 1]) * (xs[k] - xs[k - 1]) / (ys[k] - ys[k - 1]),
                        );
                    }
                }
                c
            };
            let (ca, cb) = (cross(a.x(), ya), cross(b.x(), yb));
            assert_eq!(ca.len(), cb.len(), "{n}: 50 % crossings");
            for (x, y) in ca.iter().zip(&cb) {
                if (x - y).abs() > sh {
                    (sh, sn) = ((x - y).abs(), format!("{n} at {x:e}"));
                }
            }
        }
    }
    (e, en, sh, sn)
}

/// Runs `name` (after `edit`) with latent lanes at `k` in check mode and off; returns the
/// latent run's counts (loads, wakes, refreshes) after checking the waveform bounds.
fn probe(
    name: &str,
    k: &str,
    edit: impl Fn(String) -> String + Copy,
    max_rel: f64,
    max_shift: f64,
) -> Option<[u64; 3]> {
    let on_opt = format!("fs_latent={k}");
    let on = run_deck_with(
        name,
        &["--mode", "check", "--raw-double", "--option", &on_opt],
        edit,
    )?;
    let off = run_deck_with(name, &["--raw-double", "--option", "fs_latent=0"], edit)?;
    assert_eq!(on.plots.len(), off.plots.len());
    let n = [
        latent(&on, "loads"),
        latent(&on, "wakes"),
        latent(&on, "refreshes"),
    ];
    let (samples, masked) = (latent(&on, "samples"), latent(&on, "masked"));
    assert_eq!(latent(&on, "tripped"), 0, "{name}: masked guard tripped");
    assert_eq!(
        latent(&off, "loads"),
        0,
        "{name}: latent loads with fs_latent=0"
    );
    for (pa, pb) in off.plots.iter().zip(&on.plots) {
        let (e, en, sh, sn) = diff(pa, pb);
        eprintln!(
            "{name} k={k}: points off {} on {}; latent loads {} wakes {} refreshes {} shadow \
             {samples} masked {masked}; max diff {e:.2e} of span ({en}), max 50 % shift \
             {sh:.2e} s ({sn})",
            pa.x().len(),
            pb.x().len(),
            n[0],
            n[1],
            n[2]
        );
        assert!(e <= max_rel, "{name}: {e:e} of span at {en}");
        assert!(
            sh <= max_shift,
            "{name}: 50 % crossing shift {sh:e} s at {sn}"
        );
    }
    Some(n)
}

/// Six latches released into metastability (resolution times from the imbalance) and six idle
/// cells; once with `.step` over the imbalance of the first latch (a new transient phase per
/// step point: latent lanes start over).
#[test]
fn latent_metastable_latch() {
    for k in ["1", "0.01"] {
        let Some(n) = probe("lat_latch", k, |t| t, 1e-4, 1e-12) else {
            eprintln!("skip: decks not present");
            return;
        };
        assert!(n[0] > 1000 && n[2] > 100, "{n:?}");
    }
    let step = |t: String| {
        t.replace("I1 0 q1 2n", "I1 0 q1 {imb}").replace(
            ".tran ",
            ".param imb=2n\n.step param imb list 1n 20n 400n\n.tran ",
        )
    };
    let n = probe("lat_latch", "1", step, 1e-4, 1e-12).unwrap();
    assert!(n[0] > 3000, "{n:?}");
}

/// Slow ramps under a weak driver and through an RC: the records age while the inputs drift.
#[test]
fn latent_slow_ramp() {
    let Some(n) = probe("lat_rcramp", "1", |t| t, 1e-4, 1e-12) else {
        eprintln!("skip: decks not present");
        return;
    };
    assert!(n[0] > 1000 && n[1] > 10 && n[2] > 100, "{n:?}");
    // the masked guard, positive control (in this test: one deck copy per process and name):
    // with a wake factor far too loose (k = 1000, an input window of volts), lanes in
    // subthreshold stay on their records while their currents grow by orders of magnitude; the
    // sampled CONVFAIL checks fail, the guard switches latent lanes off for the rest of the run
    // (no latent load after the trip) and check mode still holds
    let on = run_deck(
        "lat_rcramp",
        &[
            "--mode",
            "check",
            "--raw-double",
            "--option",
            "fs_latent=1000",
        ],
    )
    .unwrap();
    let (n, s, m) = (
        latent(&on, "loads"),
        latent(&on, "samples"),
        latent(&on, "masked"),
    );
    eprintln!("lat_rcramp k=1000: latent loads {n} shadow {s} masked {m}");
    assert_eq!(latent(&on, "tripped"), 1, "{n} {s} {m}");
    assert!(m >= 32 && m * 256 > s, "{n} {s} {m}");
    assert_eq!(latent(&on, "trip_at"), n, "latent loads after the trip");
}

/// Ring oscillator start-up from its OP after a 50 fC kick, and a gated ring.
#[test]
fn latent_oscillator_startup() {
    let Some(n) = probe("lat_oscstart", "1", |t| t, 1e-4, 1e-12) else {
        eprintln!("skip: decks not present");
        return;
    };
    assert!(n[0] > 1000 && n[2] > 100, "{n:?}");
}

/// `fastspice -b lat_g9.net --stats --no-raw <args>` on a fresh copy: (exit code, stats.json, log).
fn g9_run(args: &[&str]) -> Option<(i32, String, String)> {
    use fs_spec::OutputTimeout as _;
    let src = root().join("tests/decks/devprobe/lat_g9.net");
    let tag = args.join("_").replace(['=', '-'], "");
    let dir = std::env::temp_dir().join(format!("fs-e2e-latg9-{tag}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join("lat_g9.net");
    std::fs::copy(&src, &deck).ok()?;
    let out = std::process::Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .args(["--stats", "--no-raw"])
        .args(args)
        .output_timeout()
        .expect("spawn fastspice");
    let stats = std::fs::read_to_string(deck.with_extension("stats.json")).unwrap_or_default();
    let log = std::fs::read(deck.with_extension("log"))
        .map(|b| fs_out::log::decode_log(&b))
        .unwrap_or_default();
    std::fs::remove_dir_all(&dir).ok();
    Some((out.status.code().unwrap_or(-1), stats, log))
}

/// The integer counter `key` of a stats.json text (first occurrence).
fn stat(stats: &str, key: &str) -> u64 {
    let at = stats
        .find(&format!("\"{key}\":"))
        .unwrap_or_else(|| panic!("no counter {key}"))
        + key.len()
        + 3;
    let s = stats[at..].trim_start();
    let end = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    s[..end].parse().unwrap()
}

/// G9 branch holds while lanes are latent: the g6 probe `ring1n5-tm_sw2` (a
/// self-switching switch makes Newton 2-cycle at the step floor: holds, released with a
/// verification iteration) plus a static BSIM3 chain (latent through every hold and release) and
/// a chain driven by the ring. Latent loads and holds in the same run, T0 == T1 (check mode), the
/// masked guard quiet. No waveform bound against k = 0: the switch events make the deck chaotic
/// (k = 0 at reltol x0.99 / x1.01 moves the driven chain's output by 0.7-0.9 V and its edges by
/// 129-333 ps; k = 1 against k = 0: 9.9 mV, 1.3 ps).
#[test]
fn latent_through_g9_holds() {
    let Some((code, stats, log)) = g9_run(&["--mode", "check", "--option", "fs_latent=1"]) else {
        eprintln!("skip: deck not present");
        return;
    };
    assert_eq!(
        code, 0,
        "check mode (T0 == T1) with latent lanes and G9 holds"
    );
    let r = Run {
        plots: Vec::new(),
        log,
        stderr: String::new(),
        stats: String::new(),
    };
    let (holds, loads) = (stat(&stats, "g9_holds"), latent(&r, "loads"));
    let (consistent, inconsistent) = (
        stat(&stats, "g9_consistent"),
        stat(&stats, "g9_inconsistent"),
    );
    eprintln!(
        "lat_g9 k=1: g9 holds {holds} consistent {consistent} inconsistent {inconsistent}; \
         latent loads {loads} wakes {} samples {} masked {}",
        latent(&r, "wakes"),
        latent(&r, "samples"),
        latent(&r, "masked")
    );
    assert!(holds >= 1 && loads > 1000, "{holds} {loads}");
    assert!(consistent + inconsistent <= holds);
    assert_eq!(latent(&r, "tripped"), 0, "masked guard tripped");
    let (code, stats, log) = g9_run(&["--option", "fs_latent=0"]).unwrap();
    assert_eq!(code, 0);
    let r = Run {
        plots: Vec::new(),
        log,
        stderr: String::new(),
        stats: String::new(),
    };
    assert_eq!(latent(&r, "loads"), 0);
    assert!(
        stat(&stats, "g9_holds") >= 1,
        "the deck holds without latent lanes too"
    );
}

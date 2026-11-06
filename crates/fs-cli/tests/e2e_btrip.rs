//! (B-source trip cut): LTspice 17.2.4 rejects a step longer
//! than a B `V=`/`I=`, E/G `VALUE=`, E/G `TABLE {x}=` or E/G/F/H `POLY` source's `tripdt`
//! across which its value moved by more
//! than its `tripdv` (defaults 1 and 1 us) and retries it at h/8. Probe decks
//! tests/decks/devprobe/btrip_*.net, fixtures
//! tests/fixtures/ltspice/devprobe/btrip_*.json (unthinned: <= 600 rows).

mod common;

use common::*;
use std::process::Command;

use fs_spec::OutputTimeout as _;

/// Allowed overshoot of the accepted node move over `tripdv` (fraction of `tripdv`): the rule
/// tests the source's value at its last Newton load, which differs from the converged node
/// voltage by up to the Newton tolerance (reltol 1e-3 of |v|, here up to 0.1 V at 100 V).
/// Seen: 1.0008 on the node-driven forms (bnode, etab, epoly, hpoly, gtab); 0.9933 on the
/// time-driven ones.
const MOVE_SLACK: f64 = 0.01;

/// fs run of a probe deck: time axis, a node voltage column, `btrips` from `--stats`.
fn run_fs(name: &str, node: &str) -> Option<(Vec<f64>, Vec<f64>, u64)> {
    let src = root().join(format!("tests/decks/devprobe/{name}.net"));
    if !root().join("tests").exists() {
        return None;
    }
    assert!(src.exists(), "{name}: deck missing");
    let dir = std::env::temp_dir().join(format!("fs-e2e-btrip-{name}-{}", tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    std::fs::copy(&src, &deck).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .args(["-b", "--stats", "--raw-double"])
        .arg(&deck)
        .output_timeout()
        .expect("spawn fastspice");
    assert!(
        out.status.success(),
        "{name}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let raw = std::fs::read(deck.with_extension("raw")).expect("raw written");
    let stats = std::fs::read_to_string(deck.with_extension("stats.json")).unwrap_or_default();
    std::fs::remove_dir_all(&dir).ok();
    let rf = fs_out::raw::read_raw(&raw).expect("raw readable");
    let p = &rf.plots[0];
    let t = real(p, "time").to_vec();
    let v = real(p, &format!("v({node})")).to_vec();
    let pat = "\"btrips\":";
    let btrips = stats.find(pat).map_or(0, |k| {
        stats[k + pat.len()..]
            .chars()
            .skip_while(|c| c.is_whitespace())
            .take_while(|c| c.is_ascii_digit())
            .collect::<String>()
            .parse()
            .unwrap()
    });
    Some((t, v, btrips))
}

/// LTspice fixture: time axis and `v(node)`.
fn lt(name: &str, node: &str) -> (Vec<f64>, Vec<f64>) {
    let (names, rows) = fixture(name).unwrap_or_else(|| panic!("{name}: fixture missing"));
    let ti = names.iter().position(|n| n == "time").expect("time");
    let vi = names
        .iter()
        .position(|n| *n == format!("v({node})"))
        .unwrap_or_else(|| panic!("{name}: v({node}) in {names:?}"));
    (
        rows.iter().map(|r| r[ti].abs()).collect(),
        rows.iter().map(|r| r[vi]).collect(),
    )
}

/// (largest move per `dv` over steps longer than `dt`, number of h/8 retries seen as an
/// accepted step a quarter of the step before it).
fn pattern(t: &[f64], v: &[f64], dv: f64, dt: f64) -> (f64, usize) {
    let mut worst = 0.0f64;
    let mut cuts = 0;
    for k in 1..t.len() {
        let h = t[k] - t[k - 1];
        if h > dt * (1.0 + 1e-9) {
            worst = fs_spec::fmax(worst, (v[k] - v[k - 1]).abs() / dv);
        }
        if k >= 2 && k + 1 < t.len() {
            let r = h / (t[k - 1] - t[k - 2]);
            if (r - 0.25).abs() < 1e-6 {
                cuts += 1;
            }
        }
    }
    (worst, cuts)
}

/// Covered forms: the rule holds in both engines, both cut, and the point counts agree within
/// the first-step grid difference (LTspice's first step is tmax*1e-6, ours 1e-4*tmax: the
/// power-of-two step grids differ).
#[test]
fn btrip_covered_forms_match_ltspice() {
    // (deck, node, tripdv, tripdt)
    let cases = [
        ("btrip_bv", "a", 1.0, 1e-6),
        ("btrip_bi", "a", 1.0, 1e-6),
        ("btrip_bnode", "a", 1.0, 1e-6),
        ("btrip_sub", "a", 1.0, 1e-6),
        ("btrip_dv10", "a", 10.0, 1e-5),
        ("btrip_dvs", "a", 0.1, 1e-7),
        ("btrip_dvonly", "a", 10.0, 1e-6),
        ("btrip_dtonly", "a", 1.0, 1e-5),
        ("btrip_two", "c", 1.0, 1e-6),
        ("btrip_ev", "a", 1.0, 1e-6),
        ("btrip_evdv", "a", 10.0, 1e-6),
        ("btrip_gv", "a", 1.0, 1e-6),
        ("btrip_gvdv", "a", 10.0, 1e-6),
        // TABLE {x}= and POLY lowerings take the defaults (LTspice 17.2.4 cuts them too)
        ("btrip_etab", "a", 1.0, 1e-6),
        ("btrip_epoly", "a", 1.0, 1e-6),
        ("btrip_hpoly", "a", 1.0, 1e-6),
        ("btrip_gtab", "a", 1.0, 1e-6),
        ("btrip_epoly2", "a", 1.0, 1e-6),
        // G/F outputs: tripdv in A (100 A amplitude into 1 Ohm)
        ("btrip_gpoly", "a", 1.0, 1e-6),
        ("btrip_fpoly", "a", 1.0, 1e-6),
    ];
    let mut report = Vec::new();
    let mut bad = Vec::new();
    for (name, node, dv, dt) in cases {
        let Some((t, v, btrips)) = run_fs(name, node) else {
            eprintln!("skip: decks not present");
            return;
        };
        let (lt_t, lt_v) = lt(name, node);
        let (fw, _) = pattern(&t, &v, dv, dt);
        let (lw, lcuts) = pattern(&lt_t, &lt_v, dv, dt);
        let ratio = t.len() as f64 / lt_t.len() as f64;
        report.push(format!(
            "{name}: fs {} pts {btrips} cuts worst {fw:.4} | LT {} pts {lcuts} cuts worst {lw:.4}",
            t.len(),
            lt_t.len()
        ));
        if !(lcuts > 0 && lw <= 1.0) {
            bad.push(format!("{name}: fixture shows no trip rule"));
        }
        if btrips == 0 {
            bad.push(format!("{name}: no cut"));
        }
        if fw > 1.0 + MOVE_SLACK {
            bad.push(format!("{name}: accepted move above tripdv"));
        }
        if !(0.8..=1.25).contains(&ratio) {
            bad.push(format!("{name}: points"));
        }
    }
    eprintln!("{}", report.join("\n"));
    assert!(bad.is_empty(), "{bad:?}\n{}", report.join("\n"));
}

/// Forms without the rule in LTspice 17.2.4 (linear E/G, B R=, the E/G `nc+ nc- table=` form,
/// the I `table(...)` load line; outputs of 100 V / 100 A): no cut in either engine.
#[test]
fn btrip_uncovered_forms_do_not_cut() {
    for (name, node) in [
        ("btrip_elin", "a"),
        ("btrip_br", "a"),
        ("btrip_glin", "a"),
        ("btrip_ectab", "a"),
        ("btrip_gctab", "a"),
        ("btrip_itab", "a"),
    ] {
        let Some((_, _, btrips)) = run_fs(name, node) else {
            eprintln!("skip: decks not present");
            return;
        };
        assert_eq!(btrips, 0, "{name}");
        let (lt_t, lt_v) = lt(name, node);
        let (_, lcuts) = pattern(&lt_t, &lt_v, 1.0, 1e-6);
        assert_eq!(
            lcuts, 0,
            "{name}: LTspice cuts here: the rule covers this form"
        );
    }
}

/// `.options fs_btrip=0` turns the rule off; unprobed parameter values stay loud.
#[test]
fn btrip_option_and_declines() {
    let deck =
        |el: &str, opt: &str| format!("* btrip\n{el}\nR1 a 0 1k\n{opt}.tran 0 0.3m 0 0.3m\n.end\n");
    let b = "B1 a 0 V=100*cos(2*pi*1k*time)";
    let Ok(on) = try_run_text("btrip_on", &deck(b, ""), &["--raw-double"]) else {
        panic!("btrip_on failed");
    };
    let off = try_run_text(
        "btrip_off",
        &deck(b, ".options fs_btrip=0\n"),
        &["--raw-double"],
    )
    .expect("btrip_off");
    let n = |r: &Run| real(&r.plots[0], "time").len();
    assert!(n(&on) > 3 * n(&off), "on {} off {}", n(&on), n(&off));
    for (el, key) in [
        (format!("{b} tripdv=0"), "tripdv:range"),
        (format!("{b} tripdt=-1u"), "tripdt:range"),
        ("V1 a 0 1\nB1 a 0 R=1k tripdv=1".to_string(), "B:R:tripdv"),
    ] {
        let e = try_run_text("btrip_decl", &deck(&el, ""), &[])
            .err()
            .unwrap_or_default();
        assert!(e.contains(key), "{el}: {e}");
    }
}

/// Lazy snapshot: each lane's reference is its value at the last
/// finally accepted point, also across rejected attempts (the h/8 trip retries, the diode's
/// Newton and LTE rejections) and for lanes skipped while their inputs stay put (B2/B3 share
/// a shape; B3's input is flat until 0.2 ms, so T1 skips it while B2 moves). The rule holds on
/// every lane, the rule cuts, and T0 (every lane evaluated each load) agrees with T1 (only
/// changed lanes) in check mode. Red with the reference taken at every load instead of once
/// per commit: moves up to 20 tripdv (mutation probe).
#[test]
fn btrip_reference_survives_rejections_and_skips() {
    const DECK: &str = "* btrip lazy reference\n\
        V1 c 0 SIN(0 1 1k)\n\
        V2 g 0 PULSE(0 1 0.2m 0.1m 0.1m 0.05m 1)\n\
        B1 a 0 V=100*V(c)\n\
        B2 b 0 V=60*V(c)*V(c)\n\
        B3 e 0 V=60*V(g)*V(g)\n\
        R1 a 0 1k\nR2 b 0 1k\nR3 e 0 1k\n\
        D1 a d dx\nR4 d 0 1k\n\
        .model dx D(Is=1e-14)\n\
        .tran 0 0.6m 0 0.3m\n.end\n";
    let run = try_run_text("btrip_lazy", DECK, &["--raw-double"]).expect("btrip_lazy");
    let p = &run.plots[0];
    let t = real(p, "time");
    let mut cuts = 0;
    for node in ["a", "b", "e"] {
        let (worst, c) = pattern(t, real(p, &format!("v({node})")), 1.0, 1e-6);
        assert!(worst <= 1.0 + MOVE_SLACK, "v({node}): move {worst} tripdv");
        cuts += c;
    }
    assert!(cuts > 0, "no trip cut");
    let chk = try_run_text("btrip_lazy_chk", DECK, &["--mode", "check"]);
    assert!(chk.is_ok(), "check mode: {}", chk.err().unwrap_or_default());
}

/// A stepped deck (`.step`, every point on worker processes with `--jobs auto`): the trip
/// state starts afresh per point (the epoch is never reset; each point's OP commits first) and
/// the outputs equal the single-process run bitwise.
#[test]
fn btrip_stepped_jobs_auto_identical() {
    const DECK: &str = "* btrip stepped\n\
        .param k=1\n\
        B1 a 0 V=100*k*cos(2*pi*1k*time)\n\
        B2 b 0 V=40*k*sin(2*pi*2k*time)\n\
        R1 a 0 1k\nR2 b 0 1k\n\
        .step param k list 1 0.5 2\n\
        .tran 0 0.3m 0 0.3m\n.end\n";
    let one = try_run_text("btrip_step1", DECK, &["--raw-double", "--jobs", "1"]).expect("j1");
    let par = try_run_text("btrip_stepa", DECK, &["--raw-double", "--jobs", "auto"]).expect("ja");
    assert_eq!(one.plots.len(), 3);
    assert_eq!(par.plots.len(), 3);
    for (k, (p, q)) in one.plots.iter().zip(&par.plots).enumerate() {
        let t = real(p, "time");
        assert_eq!(t, real(q, "time"), "step {k}: time axis");
        for node in ["a", "b"] {
            let v = real(p, &format!("v({node})"));
            assert_eq!(v, real(q, &format!("v({node})")), "step {k}: v({node})");
            let (worst, cuts) = pattern(t, v, 1.0, 1e-6);
            assert!(
                worst <= 1.0 + MOVE_SLACK,
                "step {k} v({node}): move {worst}"
            );
            assert!(cuts > 0, "step {k} v({node}): no trip cut");
        }
    }
    let chk = try_run_text("btrip_stepc", DECK, &["--mode", "check", "--jobs", "auto"]);
    assert!(chk.is_ok(), "check mode: {}", chk.err().unwrap_or_default());
}

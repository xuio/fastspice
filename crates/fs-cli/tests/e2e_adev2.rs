//! A-device parameters end to end: `fastspice -b` on the probes
//! `tests/decks/front/fe2/adev2/*.net` against LTspice 17.2.4
//! (`tests/fixtures/ltspice/front/fe2/adev2/`), with the A-device check: per output node min/max within `0.02 V + 1.5 %` of the swing, the same mid-level
//! crossings, instants within `3·max(1 ns, tmax)`. `tf_*`/`ar_tripdt`: the step across every
//! input crossing that LTspice brackets to at most tripdt is at most tripdt in ours, and the
//! crossings it does not bracket are not bracketed. Skips when the decks are not present.

mod common;
use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::Command;

use fs_out::plot::{Column, Plot};
use fs_out::raw::{RawFile, read_raw};

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

fn decks() -> PathBuf {
    root().join("tests/decks/front/fe2/adev2")
}

/// Run `fastspice -b` on a copy of the deck; `(exit code, stderr, raw)`.
fn run(name: &str) -> Option<(i32, String, Option<RawFile>)> {
    run_args(name, &[])
}

/// [`run`] with extra command-line arguments before the deck.
fn run_args(name: &str, args: &[&str]) -> Option<(i32, String, Option<RawFile>)> {
    let src = decks().join(format!("{name}.net"));
    if !fs_spec::test_input(&src) {
        return None;
    }
    let dir = std::env::temp_dir().join(format!("fs-e2e-adev2-{name}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    std::fs::copy(&src, &deck).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .args(args)
        .arg("-b")
        .arg(&deck)
        .output_timeout()
        .expect("spawn fastspice");
    let raw = std::fs::read(deck.with_extension("raw"))
        .ok()
        .map(|b| read_raw(&b).expect("our raw readable"));
    std::fs::remove_dir_all(&dir).ok();
    Some((
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stderr).into_owned(),
        raw,
    ))
}

fn lt_raw(name: &str) -> RawFile {
    let p = root().join(format!("tests/fixtures/ltspice/front/fe2/adev2/{name}.raw"));
    read_raw(&std::fs::read(&p).unwrap_or_else(|_| panic!("{}", p.display()))).expect("LTspice raw")
}

fn real<'a>(p: &'a Plot, col: &str) -> &'a [f64] {
    match p.column(col) {
        Some(Column::Real(v)) => v,
        _ => panic!("no real column {col}; have {:?}", p.names),
    }
}

/// Crossings of `lvl` (linear interpolation): (rising, time).
fn edges(t: &[f64], v: &[f64], lvl: f64) -> Vec<(bool, f64)> {
    let mut out = Vec::new();
    for i in 1..v.len() {
        if (v[i - 1] > lvl) != (v[i] > lvl) {
            let f = if v[i] != v[i - 1] {
                (lvl - v[i - 1]) / (v[i] - v[i - 1])
            } else {
                0.0
            };
            out.push((v[i] > v[i - 1], t[i - 1] + f * (t[i] - t[i - 1])));
        }
    }
    out
}

fn minmax(v: &[f64]) -> (f64, f64) {
    v.iter()
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), &x| {
            (fs_spec::fmin(a, x), fs_spec::fmax(b, x))
        })
}

/// `tmax` of the deck's `.tran` card (4th value), in seconds; without it the default
/// `tstop/1024` (both engines' longest step on the `tb_` decks without one).
fn tmax(name: &str) -> f64 {
    let text = std::fs::read_to_string(decks().join(format!("{name}.net"))).unwrap();
    let card = text
        .lines()
        .find(|l| l.to_ascii_lowercase().starts_with(".tran"))
        .expect(".tran");
    let (v, div) = match card.split_whitespace().nth(4) {
        Some(v) => (v, 1.0),
        None => (card.split_whitespace().nth(2).expect("tstop"), 1024.0),
    };
    let (num, suf) = v.split_at(v.find(|c: char| c.is_ascii_alphabetic()).unwrap_or(v.len()));
    let scale = match suf.to_ascii_lowercase().as_str() {
        "n" => 1e-9,
        "u" => 1e-6,
        "p" => 1e-12,
        "" => 1.0,
        s => panic!("suffix {s}"),
    };
    num.parse::<f64>().unwrap() * scale / div
}

/// The A-device check of every `v(q*)` node; returns the failures.
fn check(name: &str) -> Vec<String> {
    let Some((code, stderr, raw)) = run(name) else {
        return vec![];
    };
    if code != 0 {
        return vec![format!("{name}: exit {code}: {stderr}")];
    }
    let ours = raw.expect("raw");
    let lt = lt_raw(name);
    let (o, l) = (&ours.plots[0], &lt.plots[0]);
    let bound = 3.0 * fs_spec::fmax(1e-9, tmax(name));
    let mut bad = Vec::new();
    for col in l.names.iter().map(|n| n.to_lowercase()) {
        if !col.starts_with("v(q") {
            continue;
        }
        let (lv, ov) = (real(l, &col), real(o, &col));
        let (llo, lhi) = minmax(lv);
        let (olo, ohi) = minmax(ov);
        let tol = 0.02 + 0.015 * (lhi - llo);
        if (olo - llo).abs() > tol || (ohi - lhi).abs() > tol {
            bad.push(format!(
                "{name} {col}: levels ours [{olo}, {ohi}] LTspice [{llo}, {lhi}]"
            ));
            continue;
        }
        if lhi - llo <= 0.1 {
            continue;
        }
        let mid = (llo + lhi) / 2.0;
        let (le, oe) = (edges(l.x(), lv, mid), edges(o.x(), ov, mid));
        if le.len() != oe.len() || le.iter().zip(&oe).any(|(a, b)| a.0 != b.0) {
            bad.push(format!("{name} {col}: edges ours {oe:?} LTspice {le:?}"));
            continue;
        }
        for (a, b) in le.iter().zip(&oe) {
            if (a.1 - b.1).abs() > bound {
                bad.push(format!(
                    "{name} {col}: edge at {:e} vs LTspice {:e} (bound {bound:e})",
                    b.1, a.1
                ));
            }
        }
    }
    bad
}

fn names(prefix: &str) -> Vec<String> {
    let Ok(rd) = std::fs::read_dir(decks()) else {
        return vec![];
    };
    let mut v: Vec<String> = rd
        .flatten()
        .filter_map(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            n.strip_suffix(".net")
                .filter(|s| s.starts_with(prefix))
                .map(str::to_string)
        })
        .collect();
    v.sort();
    v
}

fn check_all(prefix: &str) {
    let ns = names(prefix);
    if ns.is_empty() {
        eprintln!("skip: decks not present");
        return;
    }
    let bad: Vec<String> = ns.iter().flat_map(|n| check(n)).collect();
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// What LTspice 17.2.4 rejects in plain netlists (fatal, log fixtures) we decline with the
/// feature key: BUF `edge=`; EXTOSC and TIMER (only in its encrypted library models) run by
/// default (documented deviation), so their cases turn them off with
/// `--option fs_adev_<type>=0` and must then decline the same way. Each
/// decline names the deck line of the A-device (`<key> at <file>:<line>`; before, the planner's
/// declines once lost the location, as TIMER's did when it moved from the front end to fs-dev).
#[test]
fn ltspice_rejections_decline() {
    for (name, key, line, lt_msg, off) in [
        (
            "xt_extosc",
            "lt:adev:EXTOSC",
            2,
            "Unknown special function name",
            "fs_adev_extosc=0",
        ),
        (
            "xt_extosc_sub",
            "lt:adev:EXTOSC",
            4,
            "Unknown special function name",
            "fs_adev_extosc=0",
        ),
        (
            "xt_timer",
            "lt:adev:TIMER",
            3,
            "Unknown special function name",
            "fs_adev_timer=0",
        ),
        (
            "xt_buf_edge",
            "lt:adev:param:edge",
            3,
            "Unknown parameter",
            "",
        ),
    ] {
        let args: &[&str] = if off.is_empty() {
            &[]
        } else {
            &["--option", off]
        };
        let Some((code, stderr, _)) = run_args(name, args) else {
            eprintln!("skip: decks not present");
            return;
        };
        assert_ne!(code, 0, "{name}: {stderr}");
        assert!(stderr.contains(key), "{name}: {stderr}");
        let at = stderr
            .lines()
            .find(|l| l.contains(&format!("{key} at ")))
            .unwrap_or_else(|| panic!("{name}: no location: {stderr}"));
        assert!(at.contains(&format!("{name}.net:{line}: ")), "{name}: {at}");
        let p = root().join(format!("tests/fixtures/ltspice/front/fe2/adev2/{name}.log"));
        let log = fs_out::log::decode_log(&std::fs::read(p).unwrap());
        assert!(log.contains(lt_msg), "{name}: {log}");
    }
}

/// `ic`: OP value per type, value reading, delay-line start, slewing, uic.
#[test]
fn ic_matches_ltspice() {
    check_all("ic_");
}

/// SCHMITT trip points with `Ref`: without `Vt` the centre is `Ref`, a given `Vt` wins,
/// neither gives `(Vhigh+Vlow)/2`; the trips are at the centre +- `Vh`.
#[test]
fn schmitt_ref_matches_ltspice() {
    check_all("sch_ref");
}

/// `areset` (DFLOP/SRFLOP): no effect in any probed case.
#[test]
fn areset_matches_ltspice() {
    check_all("ar_");
}

/// PHASEDET charge pump: Iout, clamps, Rclamp, Cout, enable, thresholds.
#[test]
fn phasedet_matches_ltspice() {
    check_all("pd_");
}

/// Slewing stage: Cout has no effect; Rhigh/Rlow are the shunt per target state.
/// The shunt moves the static levels by ~25 mV only, so sr_shunt also compares the settled
/// levels at the end of each state within 0.2 mV.
#[test]
fn slewing_cout_rhigh_match_ltspice() {
    check_all("cs_");
    check_all("sr_");
    let Some((_, _, Some(ours))) = run("sr_shunt") else {
        return;
    };
    let lt = lt_raw("sr_shunt");
    let at = |p: &Plot, col: &str, t: f64| {
        let k = p.x().partition_point(|&x| x < t).min(p.npoints() - 1);
        real(p, col)[k]
    };
    let mut bad = Vec::new();
    for col in lt.plots[0].names.iter().map(|n| n.to_lowercase()) {
        if !col.starts_with("v(q") {
            continue;
        }
        for t in [0.9e-6, 9.9e-6, 19.9e-6] {
            let (o, l) = (at(&ours.plots[0], &col, t), at(&lt.plots[0], &col, t));
            if (o - l).abs() > 2e-4 {
                bad.push(format!("{col} at {t:e}: ours {o} LTspice {l}"));
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// Slewing-stage shunt: a fixed 1e-12 S from the pin to com where no
/// Rhigh/Rlow/Rout is given, not gmin. LTspice's OP values are its exact fixed points (clamped
/// pins, a capacitor-only node, a pin driving only an A-device input), the same for gmin =
/// 1e-9; ours must agree to the last bits and solve it by direct Newton (no singular matrix).
#[test]
fn slewing_shunt_op_matches_ltspice() {
    for name in ["gsh_op", "gsh_op_g9"] {
        let src = decks().join(format!("{name}.net"));
        if !fs_spec::test_input(&src) {
            return;
        }
        let dir = std::env::temp_dir().join(format!("fs-e2e-adev2-{name}-{}", common::tmp_tag()));
        std::fs::create_dir_all(&dir).unwrap();
        let deck = dir.join(format!("{name}.net"));
        std::fs::copy(&src, &deck).unwrap();
        let out = Command::new(fs_spec::bin_exe!("fastspice"))
            .arg("-b")
            .arg(&deck)
            .output_timeout()
            .expect("spawn fastspice");
        assert!(
            out.status.success(),
            "{name}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let log = fs_out::log::decode_log(&std::fs::read(deck.with_extension("log")).unwrap());
        let ours = read_raw(&std::fs::read(deck.with_extension("raw")).unwrap()).expect("raw");
        std::fs::remove_dir_all(&dir).ok();
        assert!(
            log.contains("Direct Newton iteration for .op point succeeded."),
            "{name}: {log}"
        );
        let lt = lt_raw(name);
        let mut n = 0;
        for col in lt.plots[0].names.iter().map(|n| n.to_lowercase()) {
            if !col.starts_with("v(o") {
                continue;
            }
            let (o, l) = (real(&ours.plots[0], &col)[0], real(&lt.plots[0], &col)[0]);
            println!("{name} {col}: ours {o:e} LTspice {l:e}");
            assert!(
                (o - l).abs() <= 1e-15 * fs_spec::fmax(l.abs(), 1.0),
                "{name} {col}: ours {o:e} LTspice {l:e}"
            );
            n += 1;
        }
        assert_eq!(n, 6, "{name}: output columns");
    }
}

/// COUNTER `duty` and `offset`.
#[test]
fn counter_duty_offset_match_ltspice() {
    check_all("co_");
}

/// tripdt on flops/COUNTER and the switching filter: waveforms, then the steps
/// across each input crossing (at 10.0506, 20.0506, 30.0506, 40.0506 us).
#[test]
fn tripdt_matches_ltspice() {
    check_all("tf_");
    let mut bad = Vec::new();
    for name in names("tf_").into_iter().chain(["ar_tripdt".to_string()]) {
        let Some((_, _, Some(ours))) = run(&name) else {
            continue;
        };
        let lt = lt_raw(&name);
        let span = |p: &Plot, t: f64| {
            let x = p.x();
            let k = x.partition_point(|&y| y <= t);
            x[k] - x[k - 1]
        };
        for t in [10.0506e-6, 20.0506e-6, 30.0506e-6, 40.0506e-6] {
            let (l, o) = (span(&lt.plots[0], t), span(&ours.plots[0], t));
            // tripdt = 1 ns; ours lands on the bound up to rounding
            let lt_bracketed = l <= 1e-9;
            // spec 5.4 "Implicit step stages" (deliberate
            // deviation): LTspice brackets no COUNTER crossing, ours brackets the rising CLK
            // (10.05 us) to tstop/65536 = 0.92 ns (its tripdt stays without effect)
            let ours_expected = lt_bracketed || (name == "tf_counter" && t == 10.0506e-6);
            if ours_expected != (o <= 1.000001e-9) {
                bad.push(format!(
                    "{name} at {t:e}: step across ours {o:e} LTspice {l:e}"
                ));
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// Spec 5.4.1, the tripdt band of a slewing output (q1 probes, LTspice 17.2.4): with
/// tripdt every step that starts with the output inside 10 %..90 % of the clamped range
/// `[Vlow + D·Tr/(10(Tr+Tf)), Vhigh − D·Tf/(10(Tr+Tf))]` is at most tripdt, in LTspice's raw as
/// in ours: a plain ramp (`tb_t100`), Trise != Tfall (`tb_r100f25`), SCHMITT (`tb_sch`), an
/// output held inside the band by a 0.5 Ω load (`tb_hold`) and one dragged through it from
/// outside (`tb_ext`). Without tripdt (`tb_none`) no bound in either. The bounded points inside
/// the band agree in number within 10 % + 3 (ours may add one point at each band entry).
#[test]
fn tripdt_band_matches_ltspice() {
    check_all("tb_");
    // (deck, Trise, Tfall, tripdt); Vhigh = 1, Vlow = 0 in all
    let decks = [
        ("tb_t100", 100e-9, 100e-9, Some(1e-9)),
        ("tb_r100f25", 100e-9, 25e-9, Some(1e-9)),
        ("tb_sch", 100e-9, 100e-9, Some(1e-9)),
        ("tb_hold", 100e-9, 100e-9, Some(1e-9)),
        ("tb_ext", 100e-9, 100e-9, Some(1e-9)),
        ("tb_none", 100e-9, 100e-9, None),
    ];
    let mut bad = Vec::new();
    for (name, tr, tf, tripdt) in decks {
        let Some((_, _, Some(ours))) = run(name) else {
            continue;
        };
        let lt = lt_raw(name);
        let lo = tr / (10.0 * (tr + tf)) + 0.09;
        let hi = 1.0 - tf / (10.0 * (tr + tf)) - 0.09;
        // a margin of 1 % of the swing keeps edge points out of the test
        let (lo, hi) = (lo + 0.01, hi - 0.01);
        // (steps starting inside the band, of them longer than tripdt)
        let tally = |p: &Plot| {
            let (t, v) = (p.x(), real(p, "v(q)"));
            let mut n = (0usize, 0usize);
            for k in 0..t.len() - 1 {
                if lo < v[k] && v[k] < hi {
                    n.0 += 1;
                    if t[k + 1] - t[k] > tripdt.unwrap_or(1e-9) * 1.000001 {
                        n.1 += 1;
                    }
                }
            }
            n
        };
        let (o, l) = (tally(&ours.plots[0]), tally(&lt.plots[0]));
        eprintln!("{name}: steps from inside the band (all, > tripdt) ours {o:?} LTspice {l:?}");
        match tripdt {
            Some(_) => {
                if o.1 != 0 || l.1 != 0 || o.0 == 0 {
                    bad.push(format!(
                        "{name}: in-band steps > tripdt ours {o:?} LTspice {l:?}"
                    ));
                }
                if o.0.abs_diff(l.0) as f64 > 0.1 * l.0 as f64 + 3.0 {
                    bad.push(format!(
                        "{name}: in-band points ours {} LTspice {}",
                        o.0, l.0
                    ));
                }
            }
            None => {
                if o.1 == 0 || l.1 == 0 {
                    bad.push(format!(
                        "{name}: bounded without tripdt: ours {o:?} LTspice {l:?}"
                    ));
                }
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// Spec 5.4.1 the band steps by the given tripdt, also above the slew time
/// (`tb_given1u`, `tb_qcom1u`: tripdt 1 us, Tfall 20 us; the 5.4 bracket min(tripdt, Trise, Tfall)
/// = 10 ns gave 15-20x the points), and with Q and _Q driven only Q has it (`tb_asym10n`: _Q's
/// slow edge is not bounded; `tb_qcom1u`: Q on com, _Q has it). Per output node: the steps from a
/// point inside 0.12..0.78 agree with LTspice in number within 10 % + 3, and ours are not finer
/// (longest such step at least half LTspice's).
#[test]
fn tripdt_band_given_tripdt_and_q_only() {
    let mut bad = Vec::new();
    for name in ["tb_given1u", "tb_asym10n", "tb_qcom1u"] {
        let Some((_, _, Some(ours))) = run(name) else {
            continue;
        };
        let lt = lt_raw(name);
        let tally = |p: &Plot, col: &str| {
            let (t, v) = (p.x(), real(p, col));
            let (mut n, mut hmax) = (0usize, 0.0f64);
            for k in 0..t.len() - 1 {
                if 0.12 < v[k] && v[k] < 0.78 {
                    n += 1;
                    hmax = fs_spec::fmax(hmax, t[k + 1] - t[k]);
                }
            }
            (n, hmax)
        };
        for col in ["v(q)", "v(qb)"] {
            if lt.plots[0].column(col).is_none() {
                continue;
            }
            let (o, l) = (tally(&ours.plots[0], col), tally(&lt.plots[0], col));
            eprintln!("{name} {col}: in-band steps, longest: ours {o:?} LTspice {l:?}");
            if o.0.abs_diff(l.0) as f64 > 0.1 * l.0 as f64 + 3.0 || o.1 < 0.5 * l.1 {
                bad.push(format!("{name} {col}: ours {o:?} LTspice {l:?}"));
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// Run `fastspice -b` on deck text written to a temp dir; the raw.
fn run_text(name: &str, text: &str) -> RawFile {
    let dir = std::env::temp_dir().join(format!("fs-e2e-adev2-{name}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    std::fs::write(&deck, text).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .output_timeout()
        .expect("spawn fastspice");
    assert!(
        out.status.success(),
        "{name}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let raw = read_raw(&std::fs::read(deck.with_extension("raw")).unwrap()).unwrap();
    std::fs::remove_dir_all(&dir).ok();
    raw
}

/// Ring damping: a current-limited boost whose reset
/// flop falls fast rings on its slew capacitor at 200 ns steps (trapezoidal factor near −1);
/// the Vh = 0 SCHMITT behind it flips at every point and the slewing AND it drives freezes
/// above the switch threshold, so the current limit never acts. With the damping the step after
/// three flips is at most 2/a of the ringing stage and the limit acts. The deck had Tfall 10 n
/// (2.68 A undamped, LTspice 2.66 A); since the SCHMITT band-skip bracket (8aae7215, W3)
/// the trip is bracketed and that deck no longer rings with or without the damping
/// (bisect), so it now uses Tfall 1 n: without the damping 2.708 A, with it 1.230 A,
/// converged reference (maxstep 1 ns) 1.229 A (chain tip 29b1c544; LTspice 17.2.4
/// 4.82 A, the damping is the fastspice-native deviation of 5.4.5). Red with the
/// damping disabled.
#[test]
fn ring_damping_restores_current_limit() {
    let deck = "* deadout5 ring damping\nV1 in 0 3\nL1 in sw 10u\nS1 0 sw g 0 Q\nD1 sw out D\n\
                C1 out 0 1u\nRl out 0 1k\nB3 0 cs I=1m*I(S1) Rpar=1K\nC9 cs 0 50p\n\
                A3 cs 0 0 0 0 0 rst 0 SCHMITT Vt=1.2 Vh=1m Td=40n tripdt=10n\n\
                Vclk set 0 PULSE(0 1 0 1n 1n 0.1u 10u)\n\
                A1 set rst 0 0 0 0 q 0 SRFLOP Trise=9.5u Tfall=1n\nI1 0 ref 1m\nRr ref 0 1\n\
                A17 q ref 0 0 0 0 c 0 SCHMITT Vt=0 Vh=0\nVe e 0 1\n\
                A9 e c 0 0 0 0 g 0 AND Trise=50n\n\
                .model Q SW(Ron=0.21 Roff=1G Vt=.5 Vh=-.4)\n.model D D\n.tran 0 30u 0 200n\n.end\n";
    let raw = run_text("ring_damp", deck);
    let p = &raw.plots[0];
    let il = real(p, "i(l1)");
    let ipk = il.iter().fold(0.0f64, |m, &v| if v > m { v } else { m });
    assert!(
        (1.2..1.3).contains(&ipk),
        "peak inductor current {ipk} A (reference 1.229 A, undamped 2.708 A)"
    );
}

/// Run `fastspice -b --stats` on deck text written to a temp dir; the log text (UTF-16LE or
/// 8-bit), stderr and `deck.stats.json`.
fn run_text_log(name: &str, text: &str) -> (String, String, String) {
    let dir = std::env::temp_dir().join(format!("fs-e2e-adev2-{name}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    std::fs::write(&deck, text).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg("--stats")
        .arg(&deck)
        .output_timeout()
        .expect("spawn fastspice");
    let err = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(out.status.success(), "{name}: {err}");
    let b = std::fs::read(deck.with_extension("log")).unwrap();
    let log = if b.len() > 1 && b[1] == 0 {
        let w: Vec<u16> = b
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&w)
    } else {
        String::from_utf8_lossy(&b).into_owned()
    };
    let stats = std::fs::read_to_string(deck.with_extension("stats.json")).unwrap();
    std::fs::remove_dir_all(&dir).ok();
    (log, err, stats)
}

/// G-A: a SCHMITT whose input never reaches its trip
/// band in `.tran` is counted once in the run statistics (`adev_schmitt_idle`, stats only: no
/// log line), one whose input crosses it is not.
#[test]
fn schmitt_idle_is_counted() {
    let deck = "* deadout6 G-A\nV1 a 0 SIN(0.5 0.5 1Meg)\nV2 b 0 0.2\n\
                A1 a 0 0 0 0 0 y1 0 SCHMITT Vt=0.5 Vh=0.1\n\
                A2 b 0 0 0 0 0 y2 0 SCHMITT Vt=0.5 Vh=0.1\n\
                R1 y1 0 1k\nR2 y2 0 1k\n.tran 0 5u 0 10n\n.end\n";
    let (log, err, stats) = run_text_log("sch_idle", deck);
    assert!(!log.contains("schmitt-idle"), "{log}");
    assert!(!err.contains("schmitt-idle"), "{err}");
    assert!(stats.contains("\"adev_schmitt_idle\": 1"), "{stats}");
    // G-B: no A-device here was driven without its output following
    assert!(!stats.contains("adev_logic_idle"), "{stats}");
}

/// G-B: an A-device whose inputs switch in `.tran` while its
/// output never does (a DFLOP clocked with D held low; a grounded D would make it a toggle
/// flop) is counted once in the run statistics
/// (`adev_logic_idle`, stats only: no log line); a BUF following the clock is not.
#[test]
fn logic_idle_is_counted() {
    let deck = "* logic idle counter\nV1 c 0 PULSE(0 1 0.1u 10n 10n 0.5u 1u)\n\
                V2 d 0 0\nA1 d 0 c 0 0 0 q1 0 DFLOP\n\
                A2 c 0 0 0 0 0 q2 0 BUF\n\
                R1 q1 0 1k\nR2 q2 0 1k\n.tran 0 5u\n.end\n";
    let (log, err, stats) = run_text_log("logic_idle", deck);
    assert!(!log.contains("logic-idle"), "{log}");
    assert!(!err.contains("logic-idle"), "{err}");
    assert!(stats.contains("\"adev_logic_idle\": 1"), "{stats}");
}

/// Implicit tripdt band: the implicit tripdt (Td = 0, slewing, no tripdt) brackets
/// the switching crossing and bounds the steps through the band while the output is in
/// transition, but not while a load holds the output inside the band (with a given tripdt,
/// 5.4.1, LTspice bounds the whole hold: `tb_hold`).
#[test]
fn implicit_tripdt_band_only_in_transition() {
    // Trise well below the default maximum step (tstop/1024 = 29 ns)
    const TR: f64 = 1e-9;
    let deck = |load: &str| {
        format!(
            "* acc4 implicit tripdt\nV1 IN 0 PULSE(0 1 0.1u 1u 1u 20u 100u)\n\
             A1 IN 0 0 0 0 QB Q 0 BUF Trise=1n Tfall=1n\n{load}\
             .options plotwinsize=0\n.tran 0 30u\n.end\n"
        )
    };
    // steps starting inside the band (0.14, 0.86) of a 0..1 V output: (count, longest)
    let band_steps = |t: &[f64], v: &[f64], from: f64, to: f64| {
        let mut n = (0usize, 0.0f64);
        for k in 0..t.len() - 1 {
            if (from..to).contains(&t[k]) && 0.15 < v[k] && v[k] < 0.85 {
                n.0 += 1;
                let h = t[k + 1] - t[k];
                if h > n.1 {
                    n.1 = h;
                }
            }
        }
        n
    };
    // unloaded: both edges are transitions; every in-band step and the steps across the input
    // crossings (0.6 us, 21.6 us) are at most Trise
    let raw = run_text("acc4_edge", &deck(""));
    let p = &raw.plots[0];
    let (t, v, vin) = (p.x(), real(p, "v(q)"), real(p, "v(in)"));
    let (n, longest) = band_steps(t, v, 0.0, 30e-6);
    assert!(
        n > 0 && longest <= TR * 1.000001,
        "edge: in-band steps {n}, longest {longest:e}"
    );
    for k in 0..t.len() - 1 {
        if (vin[k] - 0.5) * (vin[k + 1] - 0.5) < 0.0 {
            assert!(
                t[k + 1] - t[k] <= TR * 1.000001,
                "edge: step {:e} across the input crossing at {:e}",
                t[k + 1] - t[k],
                t[k]
            );
        }
    }
    // held at 0.5 V for ~20 us (Isrc = 100 A into 5 mOhm): no tripdt bound in the hold
    let raw = run_text("acc4_hold", &deck("R1 Q 0 5m\n"));
    let p = &raw.plots[0];
    let (t, v) = (p.x(), real(p, "v(q)"));
    let (n, longest) = band_steps(t, v, 2e-6, 20e-6);
    assert!(
        n < 1000 && longest > 10.0 * TR,
        "hold: in-band steps {n}, longest {longest:e} (bounded like an explicit tripdt)"
    );
}

/// The longest step across a switching crossing of a SCHMITT with trip points `lo`/`hi` on input
/// `u`: falling through `lo` or rising through `hi` (the crossings that switch the output).
fn schmitt_switch_steps(t: &[f64], u: &[f64], lo: f64, hi: f64) -> (usize, f64) {
    let mut n = (0usize, 0.0f64);
    for k in 0..t.len() - 1 {
        let fall = u[k] > lo && u[k + 1] <= lo;
        let rise = u[k] < hi && u[k + 1] >= hi;
        if fall || rise {
            n.0 += 1;
            let h = t[k + 1] - t[k];
            if h > n.1 {
                n.1 = h;
            }
        }
    }
    n
}

/// Implicit step stages (W3): (a) an implicit step stage with Tau brackets its switching
/// crossings to its own R·C when that is below tstop/65536; (b) a SCHMITT input that falls from
/// above its band through Vt-Vh (or rises from below through Vt+Vh) within one step is a
/// switching crossing and is bracketed (before, only a point inside the band armed the bracket;
/// part (b) is the separate test `schmitt_band_skip_is_bracketed`).
#[test]
fn implicit_step_bracket_tau_and_schmitt_band_skip() {
    // (a) Tau = 10 ns, tstop 10 ms (tstop/65536 = 153 ns): the step across each switching
    // crossing is at most Tau
    const TAU: f64 = 10e-9;
    let raw = run_text(
        "step_tau",
        "* tau bracket\nV1 IN 0 PWL(0 1 4m -1 8m 1)\n\
         A1 IN 0 0 0 0 0 Q 0 SCHMITT Vt=0 Vh=1m tau=10n\n\
         .options plotwinsize=0\n.tran 0 10m\n.end\n",
    );
    let p = &raw.plots[0];
    let (n, longest) = schmitt_switch_steps(p.x(), real(p, "v(in)"), -1e-3, 1e-3);
    assert!(
        n == 2 && longest <= TAU * 1.000001,
        "tau: {n} switching crossings, longest step across {longest:e} (Tau {TAU:e})"
    );
}

/// Part (b) of [`implicit_step_bracket_tau_and_schmitt_band_skip`] on its own: without
/// the 5.4 SCHMITT band-skip rule (the `past` word of `ltadev::group` trip limits) the combined
/// test went red at (a) first, so (b) was not shown to fail by itself.
#[test]
fn schmitt_band_skip_is_bracketed() {
    // (b) no Tau, Vh = 0.1 mV: a 0.2 mV band the 0.5 mV/us ramp crosses in 0.4 us, far below the
    // ~10 us maximum step; both switching crossings are bracketed to tstop/65536
    let raw = run_text(
        "step_band",
        "* schmitt band skip\nV1 IN 0 PWL(0 1 4m -1 8m 1)\n\
         A1 IN 0 0 0 0 0 Q 0 SCHMITT Vt=0 Vh=0.1m\n\
         .options plotwinsize=0\n.tran 0 10m\n.end\n",
    );
    let p = &raw.plots[0];
    let (n, longest) = schmitt_switch_steps(p.x(), real(p, "v(in)"), -1e-4, 1e-4);
    let bracket = 10e-3 / 65536.0;
    assert!(
        n == 2 && longest <= bracket * 1.000001,
        "band: {n} switching crossings, longest step across {longest:e} (bracket {bracket:e})"
    );
}

/// Crossing cut: an implicit slewing SCHMITT (tripdt 100n)
/// behind a saturated OTA comparator. The 5.4 extrapolation cannot see the SCHMITT input
/// approach its threshold (the OTA output is flat until it jumps), so without the cut the
/// SCHMITT flips at the end of a ~100 us step; with it the edge lands where LTspice puts it
/// (its maxstep-100n run agrees to 0.1 us). `--option fs_xcut=0` restores the late edge.
/// Check mode (T0 ≡ T1) covers the per-group `xcut_event` comparison.
#[test]
fn crossing_cut_places_unpredicted_schmitt_edge() {
    let name = "xc_ota";
    let edge = |raw: &RawFile, col: &str, lvl: f64| {
        let p = &raw.plots[0];
        edges(p.x(), real(p, col), lvl)
            .into_iter()
            .find(|e| e.0)
            .unwrap_or_else(|| panic!("{name}: no rising {col} edge"))
            .1
    };
    let Some((code, err, ours)) = run(name) else {
        eprintln!("skip: decks not present");
        return;
    };
    assert_eq!(code, 0, "{name}: {err}");
    let (ours, lt) = (ours.expect("raw"), lt_raw(name));
    for (col, lvl) in [("v(ota)", 1.0), ("v(tmr)", 0.5)] {
        let (o, l) = (edge(&ours, col, lvl), edge(&lt, col, lvl));
        assert!(
            (o - l).abs() <= 3e-7,
            "{col} edge at {o:e} vs LTspice {l:e} (bound 3 tripdt)"
        );
    }
    let (code, err, _) = run_args(name, &["--mode", "check"]).unwrap();
    assert_eq!(code, 0, "{name} check mode: {err}");
    let (code, err, old) = run_args(name, &["--option", "fs_xcut=0"]).unwrap();
    assert_eq!(code, 0, "{name} fs_xcut=0: {err}");
    let (o, l) = (
        edge(&old.expect("raw"), "v(tmr)", 0.5),
        edge(&lt, "v(tmr)", 0.5),
    );
    assert!(
        (o - l).abs() > 1e-5,
        "fs_xcut=0 no longer misplaces the edge ({o:e} vs LTspice {l:e}): is the cut still needed?"
    );
}

/// Driven-switch cut: a SCHMITT -> AND chain switches hard
/// switches (Ron = 10) that precharge 50f..0.2p caps from stiff sources (R*C <= 2 ps) inside a
/// 1 ns step. Without the cut the trapezoidal flip step left the charging current as companion
/// history, the cap nodes rang, and the switch-off at ~80 ns integrated the ring into a jump of
/// n028 (-5 -> -9.85 V). LTspice (fixture `xd_sw`) keeps the nodes at their
/// sources' levels (-5, -4, -5 V at 100 ns). `--option fs_xdrv=0` restores the old acceptance.
/// Check mode (T0 ≡ T1) covers the per-group `xdrv_event` comparison.
#[test]
fn driven_switch_cut_keeps_precharged_caps() {
    let name = "xd_sw";
    let at = |raw: &RawFile, col: &str, t: f64| {
        let p = &raw.plots[0];
        let (x, v) = (p.x(), real(p, col));
        let k = x.iter().position(|&s| s.abs() >= t).expect("time");
        v[k]
    };
    let Some((code, err, ours)) = run(name) else {
        eprintln!("skip: decks not present");
        return;
    };
    assert_eq!(code, 0, "{name}: {err}");
    let (ours, lt) = (ours.expect("raw"), lt_raw(name));
    for t in [60e-9, 100e-9, 199e-9] {
        for col in ["v(n028)", "v(pc)", "v(n017)"] {
            let (o, l) = (at(&ours, col, t), at(&lt, col, t));
            assert!((o - l).abs() <= 0.05, "{col} at {t:e}: {o} vs LTspice {l}");
        }
    }
    let (code, err, _) = run_args(name, &["--mode", "check"]).unwrap();
    assert_eq!(code, 0, "{name} check mode: {err}");
    // the band voltage-jump rejection (fs_bandv) also resolves this edge: off in the contrast
    let (code, err, old) =
        run_args(name, &["--option", "fs_xdrv=0", "--option", "fs_bandv=0"]).unwrap();
    assert_eq!(code, 0, "{name} fs_xdrv=0: {err}");
    let o = at(&old.expect("raw"), "v(n028)", 100e-9);
    assert!(
        (o + 5.0).abs() > 1.0,
        "fs_xdrv=0 no longer shows the switch-off jump (n028 {o} at 100 ns): is the cut still needed?"
    );
}

/// A `--stats` counter of `fastspice -b` on a copy of the deck (`None`: deck not present).
fn stat(name: &str, key: &str) -> Option<u64> {
    let src = decks().join(format!("{name}.net"));
    if !src.exists() {
        return None;
    }
    let dir = std::env::temp_dir().join(format!("fs-e2e-adev2-st-{name}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    std::fs::copy(&src, &deck).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .args(["-b", "--no-raw", "--stats"])
        .arg(&deck)
        .output_timeout()
        .expect("spawn fastspice");
    assert!(
        out.status.success(),
        "{name}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stats = std::fs::read_to_string(deck.with_extension("stats.json")).unwrap_or_default();
    std::fs::remove_dir_all(&dir).ok();
    let pat = format!("\"{key}\":");
    let k = stats.find(&pat).unwrap_or_else(|| panic!("{key} in stats"));
    let v: String = stats[k + pat.len()..]
        .chars()
        .skip_while(|c| c.is_whitespace())
        .take_while(|c| c.is_ascii_digit())
        .collect();
    Some(v.parse().unwrap())
}

/// Once per flip: a driven-switch cut disarms the rule until
/// a point with the flip is accepted. On `xd_sw` the AND output `pre` flips twice in 200 ns
/// (high at the L1 crossing, low at the _L2 crossing), so at most 2 cuts; the unbounded rule
/// cut 15 times on its way to the flips, and on a SAR-ADC deck its repeated
/// cuts homed in on a self-resetting instant with no solution at small steps (629 Newton
/// failures). The values at the flips stay those of `driven_switch_cut_keeps_precharged_caps`.
#[test]
fn driven_switch_cut_fires_once_per_flip() {
    let Some(cuts) = stat("xd_sw", "xdcuts") else {
        eprintln!("skip: decks not present");
        return;
    };
    assert!(
        (1..=2).contains(&cuts),
        "xd_sw: {cuts} driven-switch cuts (expected 1-2: one per flip of pre)"
    );
}

/// SAMPLEHOLD edge clock fed back from its own output (class C2,
/// edge-sample latch): a peak detector whose clock charges while V(in) > V(out).
/// The implicit sample has no fixed point once a step crosses Ref; before the latch the step
/// shrank toward the crossing until "Timestep too small" (1.106 us). Probe
/// `tests/decks/devprobe/samplehold_fb.net`, LTspice 17.2.4 fixture
/// `tests/fixtures/ltspice/devprobe/samplehold_fb.json`: one sample at 1.100 us,
/// out = 0.25 to the end, the clock decays (2.8e-9 V at 3 us).
#[test]
fn samplehold_own_output_feedback_samples_once() {
    let Some((names, rows)) = common::fixture("samplehold_fb") else {
        return;
    };
    let Some(r) = common::run_deck("samplehold_fb", &[]) else {
        return;
    };
    let p = &r.plots[0];
    let (t, out, clk) = (p.x(), real(p, "v(out)"), real(p, "v(clk)"));
    let ix = |c: &str| names.iter().position(|n| n == c).unwrap();
    let (lt_t, lt_out, lt_clk) = (ix("time"), ix("v(out)"), ix("v(clk)"));
    let lt_end = rows.last().unwrap();
    assert!((t[t.len() - 1] - 3e-6).abs() < 1e-15, "runs to tstop");
    // one sample: out leaves 0 once and stays at V(in) = 0.25 (LTspice: once, at 1.100 us)
    let jumps: Vec<f64> = (1..out.len())
        .filter(|&i| (out[i] - out[i - 1]).abs() > 1e-3)
        .map(|i| t[i])
        .collect();
    let lt_first = rows.iter().find(|r| r[lt_out] != 0.0).unwrap()[lt_t];
    assert_eq!(jumps.len(), 1, "one sample, at {jumps:?}");
    assert!(
        (jumps[0] - lt_first).abs() < 5e-9,
        "sample at {} vs LTspice {lt_first}",
        jumps[0]
    );
    assert!(
        (out[out.len() - 1] - lt_end[lt_out]).abs() < 1e-6,
        "out end"
    );
    // the clock decays after the sample (no second charge): end within 1e-8 V of LTspice's
    assert!(
        (clk[clk.len() - 1] - lt_end[lt_clk]).abs() < 1e-8,
        "clk end {}",
        clk[clk.len() - 1]
    );
    assert!(
        r.log.contains("lt:adev:SAMPLEHOLD:latch"),
        "latch counted: {}",
        r.log
    );
}

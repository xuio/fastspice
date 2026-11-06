//! SW model `Ilimit`/`Vser`/`Von`/`Voff`/`level=2` against LTspice 17.2.4:
//! probes `tests/decks/front/fe2/sw/` (generator `make_sw.py`), fixtures
//! `tests/fixtures/ltspice/front/fe2/sw/`. Skips when the decks are not present.
//!
//! - `static_laws_vs_ltspice`: every `.dc` sweep LTspice ran (static I-V laws) against the
//!   device's own resolution and law (`fs_dev::switch::dc_current`), or the decline LTspice's
//!   "Unrecognized parameter" asks for;
//! - `transients_vs_ltspice`: `fastspice -b` on the `tr_*` transients through transitions.

mod common;
use fs_spec::OutputTimeout as _;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Command;

use fs_ir::{Param, Value};
use fs_out::plot::{Column, Plot};
use fs_out::raw::read_raw;

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

fn decks() -> PathBuf {
    root().join("tests/decks/front/fe2/sw")
}

fn fixture(name: &str, ext: &str) -> Option<Vec<u8>> {
    fs_spec::read_test_bytes(
        root().join(format!("tests/fixtures/ltspice/front/fe2/sw/{name}.{ext}")),
    )
}

/// SPICE number with the suffixes the probe decks use.
fn si(t: &str) -> f64 {
    let t = t.to_ascii_lowercase();
    let (num, mul) = if let Some(n) = t.strip_suffix("meg") {
        (n, 1e6)
    } else {
        match t.chars().last().unwrap() {
            'g' => (&t[..t.len() - 1], 1e9),
            'k' => (&t[..t.len() - 1], 1e3),
            'm' => (&t[..t.len() - 1], 1e-3),
            'u' => (&t[..t.len() - 1], 1e-6),
            'n' => (&t[..t.len() - 1], 1e-9),
            _ => (t.as_str(), 1.0),
        }
    };
    num.parse::<f64>().unwrap_or_else(|_| panic!("number {t}")) * mul
}

/// `SW(k=v ... flag)` as IR parameters (flags are `Num(1)`, as the front end reads them).
fn sw_params(body: &str) -> Vec<Param> {
    body.split_whitespace()
        .map(|t| match t.split_once('=') {
            Some((k, v)) => Param {
                key: k.to_ascii_lowercase().into(),
                value: Value::Num(si(v)),
            },
            None => Param {
                key: t.to_ascii_lowercase().into(),
                value: Value::Num(1.0),
            },
        })
        .collect()
}

/// A `.dc` probe: per switch k its model, the fixed voltage (control for a V sweep, branch
/// voltage for a control sweep), whether V is swept, and the gmin option.
struct Sweep {
    models: BTreeMap<usize, Vec<Param>>,
    v_swept: bool,
    gmin: f64,
}

fn parse_sweep(text: &str) -> Option<Sweep> {
    let mut models = BTreeMap::new();
    let mut v_swept = None;
    let mut gmin = 1e-12;
    for l in text.lines() {
        let low = l.to_ascii_lowercase();
        if let Some(rest) = low.strip_prefix(".model m") {
            let (k, body) = rest.split_once(' ')?;
            let body = body.trim();
            let body = body.strip_prefix("sw(")?.strip_suffix(')')?;
            models.insert(k.parse().ok()?, sw_params(body));
        } else if let Some(rest) = low.strip_prefix(".dc ") {
            v_swept = Some(rest.starts_with("v1 "));
        } else if let Some(rest) = low.strip_prefix(".options gmin=") {
            gmin = si(rest.trim());
        }
    }
    Some(Sweep {
        models,
        v_swept: v_swept?,
        gmin,
    })
}

fn col<'a>(p: &'a Plot, n: &str) -> &'a [f64] {
    match p.column(n) {
        Some(Column::Real(v)) => v,
        _ => panic!("no column {n} in {:?}", p.names),
    }
}

/// Every `.dc` sweep of an `S` switch: LTspice's `I(Sk)` (current n2 -> n1) against the
/// device law at the row's V and control, within 1e-12 relative (abs 1e-16 A at the zeros of
/// `V + Vser`); LTspice's "Unrecognized parameter ... ignored" is our decline of that key.
#[test]
fn static_laws_vs_ltspice() {
    let Ok(rd) = std::fs::read_dir(decks()) else {
        eprintln!("skip: decks not present");
        return;
    };
    let mut names: Vec<String> = rd
        .flatten()
        .filter_map(|e| {
            e.file_name()
                .to_string_lossy()
                .strip_suffix(".net")
                .map(str::to_string)
        })
        .collect();
    names.sort();
    let mut bad = Vec::new();
    let mut checked = 0;
    for name in &names {
        let text = std::fs::read_to_string(decks().join(format!("{name}.net"))).unwrap();
        let Some(sw) = parse_sweep(&text) else {
            continue; // transients, operating points, W/CSW decks
        };
        let log = fs_out::log::decode_log(&fixture(name, "log").expect("LTspice log"));
        if log.contains("Fatal Error") {
            // level 2 without Vh (LTspice: "Missing negative hysteresis"): a front-end Error
            continue;
        }
        let raw = read_raw(&fixture(name, "raw").expect("LTspice raw")).expect("raw");
        let p = &raw.plots[0];
        for (k, mp) in &sw.models {
            // LTspice: "Error on line n : .model mk ..." then "Unrecognized parameter "key""
            let lines: Vec<&str> = log.lines().collect();
            let unrec: Vec<String> = lines
                .windows(2)
                .filter(|w| w[0].to_ascii_lowercase().contains(&format!(".model m{k} ")))
                .filter_map(|w| {
                    let r = w[1].split("Unrecognized parameter \"").nth(1)?;
                    Some(r.split('"').next()?.to_string())
                })
                .collect();
            let res = (|| -> Result<(), String> {
                let mut prev = false;
                let (iv, ic) = if sw.v_swept {
                    (col(p, "v(a)"), col(p, &format!("v(c{k})")))
                } else {
                    (col(p, &format!("v(a{k})")), col(p, "v(c)"))
                };
                let lt = col(p, &format!("i(s{k})"));
                for r in 0..lt.len() {
                    let (i, on) = fs_dev::switch::dc_current(mp, sw.gmin, iv[r], ic[r], prev)
                        .map_err(|d| format!("decline {}", d.key))?;
                    prev = on;
                    let err = (-i - lt[r]).abs();
                    if err.is_nan() || err > 1e-12 * lt[r].abs() + 1e-16 {
                        return Err(format!(
                            "row {r} V={} Vc={}: ours {:e} LTspice {:e}",
                            iv[r], ic[r], -i, lt[r]
                        ));
                    }
                }
                Ok(())
            })();
            // levels 0 and 3 read like level 1 for a sharp switch in LTspice; only levels 1
            // and 2 are implemented
            let expected = [
                ("px_level0_v", "lt:model:SW:level"),
                ("px_level3_v", "lt:model:SW:level"),
            ]
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, key)| format!("decline {key}"));
            match res {
                Err(e) if expected.as_ref() == Some(&e) => checked += 1,
                // level 2 ignores Lser in both (LTspice: "Unrecognized parameter"; l2_lser_v)
                Ok(()) if unrec.iter().all(|u| u == "lser") && expected.is_none() => checked += 1,
                Err(e)
                    if unrec
                        .iter()
                        .any(|u| e == format!("decline lt:model:SW:{u}")) =>
                {
                    checked += 1
                }
                r => bad.push(format!(
                    "{name} S{k}: {r:?} (LTspice unrecognized: {unrec:?})"
                )),
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
    assert!(checked >= 60, "{checked}");
}

/// Run `fastspice -b` on a copy of a deck: (exit code, stderr, raw).
fn run(name: &str) -> Option<(i32, String, Option<fs_out::raw::RawFile>)> {
    run_args(name, &[])
}

/// [`run`] with extra arguments before the deck.
fn run_args(name: &str, args: &[&str]) -> Option<(i32, String, Option<fs_out::raw::RawFile>)> {
    run_full(name, args).map(|(c, e, r, _)| (c, e, r))
}

/// [`run_args`] that also returns the `--stats` file's text (empty without `--stats`).
#[allow(clippy::type_complexity)]
fn run_full(
    name: &str,
    args: &[&str],
) -> Option<(i32, String, Option<fs_out::raw::RawFile>, String)> {
    let src = decks().join(format!("{name}.net"));
    if !fs_spec::test_input(&src) {
        return None;
    }
    let tag: String = args
        .concat()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    let dir = std::env::temp_dir().join(format!("fs-e2e-fe2-sw-{name}{tag}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    std::fs::copy(&src, &deck).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .args(args)
        .arg(&deck)
        .output_timeout()
        .expect("spawn fastspice");
    let raw = std::fs::read(deck.with_extension("raw"))
        .ok()
        .and_then(|b| read_raw(&b).ok());
    let stats = std::fs::read_to_string(deck.with_extension("stats.json")).unwrap_or_default();
    std::fs::remove_dir_all(&dir).ok();
    Some((
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stderr).into_owned(),
        raw,
        stats,
    ))
}

/// The integer counter `key` of a stats.json text (0 when absent: counters are written only
/// when non-zero).
fn stat(stats: &str, key: &str) -> u64 {
    let Some(at) = stats.find(&format!("\"{key}\":")) else {
        return 0;
    };
    stats[at + key.len() + 3..]
        .chars()
        .skip_while(|c| c.is_whitespace())
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .parse()
        .unwrap_or_else(|_| panic!("counter {key} not an integer"))
}

/// Linear interpolation of (t, y) at `x`.
fn interp(t: &[f64], y: &[f64], x: f64) -> f64 {
    let k = t.partition_point(|&v| v < x).clamp(1, t.len() - 1);
    let (t0, t1) = (t[k - 1], t[k]);
    if t1 == t0 {
        return y[k];
    }
    y[k - 1] + (y[k] - y[k - 1]) * (x - t0) / (t1 - t0)
}

/// Transients through transitions: our `V(a)` and `I(S1)` at LTspice's time points within
/// `tol` of the signal's range.
#[test]
fn transients_vs_ltspice() {
    // (deck, tolerance, instants of hard on/off transitions): around a hard transition (from 5 us
    // before to 60 us after, six RC time constants) the pointwise difference measures the time
    // step placement at the discontinuity, the same for the plain switch (`tr_*_plain`: up to
    // 7 % of the range) as with Ilimit/Vser; that window is left out.
    let cases: &[(&str, f64, &[f64])] = &[
        ("tr_hard_plain", 2e-3, &[0.5e-3, 1.5e-3]),
        ("tr_hyst_plain", 2e-3, &[0.6e-3, 1.6e-3]),
        // Lser as a series inductor
        ("tr_lser", 2e-3, &[0.5e-3, 1.5e-3]),
        // In the limited regions LTspice's waveform carries its Newton stopping error (up to
        // ~0.3 % of the range at the default reltol = 1e-3; with reltol = 1e-6 it is the exact
        // limit: tr_hard_ilim_rt6, KCL of its rows gives |i| = Ilimit; reported I(S1) is the
        // limit in both): within 3e-3 of the range (1.5e-2 where it moves a limit kink).
        ("tr_hard_ilim", 1.5e-2, &[0.5e-3, 1.5e-3]),
        ("tr_hard_ilim_rt6", 5e-4, &[0.5e-3, 1.5e-3]),
        ("tr_hyst_ilim_vser", 3e-3, &[0.6e-3, 1.6e-3]),
        ("tr_sm_vser_ilim", 3e-3, &[]),
        ("tr_l2", 2e-3, &[]),
        ("tr_l2_hyst", 2e-3, &[]),
        ("tr_l2_eps_vser", 2e-3, &[]),
    ];
    // Documented deviations (deck, column, window): compared there against `KNOWN_FACTOR * tol`
    // instead of `tol`. tr_hard_ilim_rt6 I(S1) at the Ilimit entry (~1.045 ms): LTspice retries
    // the rejected step with h/8, ours with its LTE estimate; both are coarse-step (2 us maxstep)
    // artefacts: LTspice's own value at 1.04525 ms is 4.5e-5 of the range (1.8 x the bound) off
    // its 10 ns-maxstep run, ours 1.03 x the bound off LTspice's coarse value (/4;
    // 2026-10-09: known deviation, no step rule for it).
    //
    // Ilimit exit kink (~0.96555 ms) in tr_hard_ilim and tr_hard_ilim_rt6 (main accept)
    // no rule locates the Ilimit entry/exit kink (post-v1.0.3),
    // so its position depends on the step grid, and the located switch flip at 0.5 ms
    // (`fs_swloc`, default 1) shifts that grid. Converged reference (5 ns maxstep, base and
    // candidate agree): tr_hard_ilim I(S1)(0.96714 ms) = 4.0030e-2, LTspice 4.163e-2,
    // ours 3.940e-2 (closer to the converged value than LTspice's own 2 us run);
    // tr_hard_ilim_rt6 I(S1)(0.9655455 ms) ~ 5.000e-2, LTspice 4.9948e-2, ours 4.9878e-2.
    // The window starts at 0.9650 ms: the re-pend budget 4 -> 16 shifts the grid again and
    // moved the rt6 worst to 0.96549536 ms (5.287e-5), 4.6 ns before the old
    // 0.9655 ms start (main accept, class).
    const KNOWN: &[(&str, &str, f64, f64)] = &[
        ("tr_hard_ilim_rt6", "i(s1)", 1.04e-3, 1.05e-3),
        ("tr_hard_ilim", "i(s1)", 0.9650e-3, 0.9690e-3),
        ("tr_hard_ilim_rt6", "i(s1)", 0.9650e-3, 0.9690e-3),
    ];
    const KNOWN_FACTOR: f64 = 4.0;
    let mut bad = Vec::new();
    for &(name, tol, edges) in cases {
        let Some((code, err, raw)) = run(name) else {
            return;
        };
        if code != 0 {
            bad.push(format!("{name}: exit {code}: {err}"));
            continue;
        }
        let ours = &raw.expect("our raw").plots[0];
        let lt = read_raw(&fixture(name, "raw").expect("LTspice raw")).expect("raw");
        let lt = &lt.plots[0];
        let (to, tl) = (col(ours, "time"), col(lt, "time"));
        let tl: Vec<f64> = tl.iter().map(|t| t.abs()).collect();
        for n in ["v(a)", "i(s1)"] {
            let (yo, yl) = (col(ours, n), col(lt, n));
            let range = yl.iter().fold(0.0f64, |m, v| fs_spec::fmax(m, v.abs()));
            let mut worst = (0.0f64, 0.0);
            let mut known = (0.0f64, 0.0);
            for (k, &t) in tl.iter().enumerate() {
                if edges.iter().any(|&e| t > e - 5e-6 && t < e + 60e-6) {
                    continue;
                }
                let e = (interp(to, yo, t) - yl[k]).abs();
                let w = if KNOWN
                    .iter()
                    .any(|&(d, c, lo, hi)| d == name && c == n && t >= lo && t <= hi)
                {
                    &mut known
                } else {
                    &mut worst
                };
                if e > w.0 || e.is_nan() {
                    *w = (e, t);
                }
            }
            if known.1 > 0.0 {
                eprintln!(
                    "{name} {n}: known deviation {:.3e} of range {range:.3e} at t={:.6e}",
                    known.0, known.1
                );
                if known.0.is_nan() || known.0 > KNOWN_FACTOR * tol * range {
                    bad.push(format!(
                        "{name} {n}: known-deviation window: {:e} > {KNOWN_FACTOR} * {tol} * {range:e} at t={}",
                        known.0, known.1
                    ));
                }
            }
            eprintln!(
                "{name} {n}: worst {:.3e} of range {range:.3e} at t={:.6e}",
                worst.0, worst.1
            );
            if worst.0.is_nan() || worst.0 > tol * range {
                bad.push(format!(
                    "{name} {n}: {:e} > {tol} * {range:e} at t={}",
                    worst.0, worst.1
                ));
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// Operating point of an off switch with Vser at V = 0 (`op_vser_zero_off`: `I(S1)` =
/// -(Vser/Roff + gmin*Vser)), and `op_vser_allzero`, where every independent source is zero
/// and LTspice reports ".OP point found by inspection": all node voltages 0,
/// the switch off, the same current.
#[test]
fn vser_operating_point() {
    for deck in ["op_vser_zero_off", "op_vser_allzero"] {
        let Some((code, err, raw)) = run(deck) else {
            return;
        };
        assert_eq!(code, 0, "{err}");
        let ours = &raw.expect("raw").plots[0];
        let lt = read_raw(&fixture(deck, "raw").expect("LTspice raw")).expect("raw");
        let (o, l) = (col(ours, "i(s1)")[0], col(&lt.plots[0], "i(s1)")[0]);
        assert!(
            (o - l).abs() <= 1e-12 * l.abs(),
            "{deck}: ours {o:e} LTspice {l:e}"
        );
    }
}

/// smooth-switch crossing cut: a BUF with Trise 6 us closes a smooth
/// switch (level 2 / level 1, Vh -1 mV) that clamps a node charged by 1 mA into 1 nF. LTspice
/// cuts the step where the switch conductance moves and clamps the node near 3 V (vmax 2.99942
/// level 2, 2.99849 level 1); without the cut fastspice stepped over the closing on its coarse
/// step and clamped late or early (vmax 2.4774 on tr_l2_xcut, -17 %). With the cut ours is within
/// XCUT_TOL = 5e-3 of LTspice's raw maximum (measured with the cut: tr_l2_xcut 3.00718 = +0.26 %,
/// tr_sm_xcut 3.00504 = +0.22 %, both a small overshoot of the same sign, so 2x margin; with the
/// cut's prediction `fs_xpred` (the default): 3.00220 = +0.09 % and 3.00060 =
/// +0.07 %; without
/// the cut both decks peak at 2.4774 = -17 %, so the bound separates the two by 35x). Without
/// the cut both decks must be off by more than 1e-2 (the cut is what makes the difference).
/// All values are printed before any assert so one run shows both decks.
#[test]
fn smooth_switch_crossing_cut_resolves_clamp_peak() {
    smooth_switch_clamp_peak(&[]);
}

/// The same bound with the crossing-cut prediction off (`fs_xpred=0`: the cut alone, the form
/// of 038d1f08f), so both forms stay within XCUT_TOL of LTspice.
#[test]
fn smooth_switch_crossing_cut_alone_resolves_clamp_peak() {
    smooth_switch_clamp_peak(&["--option", "fs_xpred=0"]);
}

/// predicted form (`.options fs_xpred`): after the first smooth-switch cut
/// the step is bounded before the solve, so the transition is crossed with (almost) no further
/// cuts. Measured (laptop): tr_l2_xcut xcuts 10 -> 1, rejected 16 -> 8; tr_sm_xcut
/// xcuts 11 -> 1, rejected 23 -> 6. Bound: at most 2 cuts with the prediction (the first
/// one arms it), at least 5 without (the cut alone needs several per 12-decade transition).
#[test]
fn smooth_switch_crossing_prediction_replaces_cuts() {
    let mut got = Vec::new();
    for name in ["tr_l2_xcut", "tr_sm_xcut"] {
        let Some((code, err, _, on)) = run_full(name, &["--no-raw", "--stats"]) else {
            return;
        };
        assert_eq!(code, 0, "{name}: {err}");
        let (code, err, _, off) =
            run_full(name, &["--no-raw", "--stats", "--option", "fs_xpred=0"]).unwrap();
        assert_eq!(code, 0, "{name} fs_xpred=0: {err}");
        let n = [stat(&on, "xcuts"), stat(&off, "xcuts")];
        let r = [stat(&on, "rejected"), stat(&off, "rejected")];
        eprintln!(
            "{name}: xcuts pred {} alone {}; rejected pred {} alone {}",
            n[0], n[1], r[0], r[1]
        );
        got.push((name, n, r));
    }
    for (name, n, r) in got {
        assert!(
            n[0] >= 1 && n[0] <= 2,
            "{name}: xcuts with prediction {n:?}"
        );
        assert!(n[1] >= 5, "{name}: xcuts of the cut alone {n:?}");
        assert!(r[0] < r[1], "{name}: rejected {r:?}");
    }
}

fn smooth_switch_clamp_peak(extra: &[&str]) {
    let vmax = |raw: &fs_out::raw::RawFile| {
        col(&raw.plots[0], "v(o)")
            .iter()
            .copied()
            .fold(f64::NEG_INFINITY, fs_spec::fmax)
    };
    const XCUT_TOL: f64 = 5e-3;
    let mut got = Vec::new();
    for name in ["tr_l2_xcut", "tr_sm_xcut"] {
        let args: Vec<&str> = ["--raw-double"].iter().chain(extra).copied().collect();
        let Some((code, err, raw)) = run_args(name, &args) else {
            return;
        };
        assert_eq!(code, 0, "{name}: {err}");
        let on = vmax(&raw.expect("our raw"));
        let (code, err, raw) =
            run_args(name, &[&args[..], &["--option", "fs_xcut=0"]].concat()).unwrap();
        assert_eq!(code, 0, "{name} fs_xcut=0: {err}");
        let off = vmax(&raw.expect("our raw"));
        let lt = vmax(&read_raw(&fixture(name, "raw").expect("LTspice raw")).expect("raw"));
        eprintln!("{name} vmax: cut {on}, no cut {off}, LTspice {lt}");
        got.push((name, on, off, lt));
    }
    for (name, on, off, lt) in got {
        assert!(
            (on - lt).abs() < XCUT_TOL * lt,
            "{name}: vmax {on} vs LTspice {lt}"
        );
        assert!(
            (off - lt).abs() > 1e-2 * lt,
            "{name} fs_xcut=0: vmax {off} (expected the coarse-step clamp error)"
        );
    }
}

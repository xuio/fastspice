//! `.fra` / `@` end to end: `fastspice -b` on the public probes `tests/decks/fra/*.net`
//! against their LTspice 17.2.4 fixtures (`tests/fixtures/ltspice/fra/`: `<deck>.log` and
//! `<deck>.fra_<n>.raw`, captured on an Apple M4 Mac). Per deck:
//! - the `FRA @n - Simultaneous frequencies ...` schedule lines equal LTspice's text;
//! - the margin lines have LTspice's shape, phase margin within 2 deg, F(0dB) and the gain
//!   margin frequency within 0.5 %, the gain margin within 0.5 dB;
//! - one FRA raw per device with LTspice's columns and frequency axis; every gain point except
//!   the first (highest frequency: LTspice's own first point is biased, a documented
//!   deviation flagged per deck) within 0.1 dB / 1 deg of LTspice (the approved acceptance is
//!   0.5 dB / 3 deg up to 3x crossover; measured <= 0.012 dB / 0.04 deg), the
//!   stimulus column within 1e-6 relative;
//! - `--mode check` (T0/T1 lockstep) passes.
//!
//! Skips when the decks are not present (nix build without `tests/`).

mod common;
use fs_out::plot::Column;
use fs_spec::OutputTimeout as _;
use std::path::{Path, PathBuf};
use std::process::Command;

const DECKS: &[&str] = &[
    "fra_p1",
    "fra_a_gm",
    "fra_c_nmax3",
    "fra_c_two",
    "fra_d_int_ref",
    "fra_e_zm",
    "fra_f_pp01",
];

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

/// A FRA raw: (lower-case names, frequency axis, complex columns).
type Fra = (Vec<String>, Vec<f64>, Vec<Vec<(f64, f64)>>);

fn read_fra(p: &Path) -> Fra {
    let bytes = std::fs::read(p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
    let rf = fs_out::raw::read_raw(&bytes).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
    let names: Vec<String> = rf.header.vars.iter().map(|v| v.0.to_lowercase()).collect();
    let cols: Vec<Vec<(f64, f64)>> = match rf.plots.first() {
        None => vec![vec![]; names.len()],
        Some(p) => p
            .cols
            .iter()
            .map(|c| match c {
                Column::Real(v) => v.iter().map(|&x| (x, 0.0)).collect(),
                Column::Complex(v) => v.iter().map(|z| (z.re, z.im)).collect(),
            })
            .collect(),
    };
    let axis = cols[0].iter().map(|z| z.0).collect();
    (names, axis, cols)
}

/// The FRA raws next to `deck` in device order (`.fra_1.raw`, `.fra_2.raw`, ...).
fn fra_raws(dir: &Path, stem: &str) -> Vec<PathBuf> {
    (1..)
        .map(|n| dir.join(format!("{stem}.fra_{n}.raw")))
        .take_while(|p| p.exists())
        .collect()
}

/// Run `fastspice -b --mode <mode>` on a copy of the deck: (log text, FRA raws).
fn run(name: &str, mode: &str) -> Option<(String, Vec<Fra>)> {
    run_with(name, mode, "", "")
}

/// [`run`] of the deck with `from` replaced by `to`.
fn run_with(name: &str, mode: &str, from: &str, to: &str) -> Option<(String, Vec<Fra>)> {
    let src = root().join(format!("tests/decks/fra/{name}.net"));
    let mut text = fs_spec::read_test_input(&src)?;
    if !from.is_empty() {
        text = text.replace(from, to);
    }
    let dir = std::env::temp_dir().join(format!("fs-e2e-fra-{name}-{mode}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    std::fs::write(&deck, text).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .args(["--mode", mode])
        .output_timeout()
        .expect("spawn fastspice");
    assert!(
        out.status.success(),
        "{name} --mode {mode}: exit {:?}: {}",
        out.status.code(),
        String::from_utf8_lossy(&out.stderr)
    );
    let log = fs_out::log::decode_log(&std::fs::read(deck.with_extension("log")).unwrap());
    let raws = fra_raws(&dir, name).iter().map(|p| read_fra(p)).collect();
    std::fs::remove_dir_all(&dir).ok();
    Some((log, raws))
}

fn db(z: (f64, f64)) -> f64 {
    20.0 * fs_libm::log10(fs_libm::hypot(z.0, z.1))
}

/// Phase difference of `a` vs `b` in degrees, wrapped to (-180, 180].
fn ddeg(a: (f64, f64), b: (f64, f64)) -> f64 {
    let d = (fs_libm::atan2(a.1, a.0) - fs_libm::atan2(b.1, b.0)).to_degrees();
    let w = d.rem_euclid(360.0);
    if w > 180.0 { w - 360.0 } else { w }
}

/// Numbers of a line with an SI suffix (`19.353 kHz` -> 19353), in order.
fn numbers(line: &str) -> Vec<f64> {
    let toks: Vec<&str> = line
        .split([' ', ',', '='])
        .filter(|t| !t.is_empty())
        .collect();
    let mut v = vec![];
    for (i, t) in toks.iter().enumerate() {
        if let Ok(x) = t.parse::<f64>() {
            let sc = match toks.get(i + 1).copied() {
                Some("kHz") => 1e3,
                Some("MHz") => 1e6,
                Some("GHz") => 1e9,
                _ => 1.0,
            };
            v.push(x * sc);
        }
    }
    v
}

/// The line with every number replaced by `#`.
fn shape(line: &str) -> String {
    line.split(' ')
        .map(|t| {
            if t.trim_end_matches(',').parse::<f64>().is_ok() {
                "#"
            } else {
                t
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn fra_lines(log: &str) -> (Vec<String>, Vec<String>) {
    let lines: Vec<String> = log
        .lines()
        .map(|l| l.trim_end_matches('\r').to_string())
        .filter(|l| l.starts_with("FRA "))
        .collect();
    lines.into_iter().partition(|l| l.starts_with("FRA @"))
}

#[test]
fn fra_matches_ltspice() {
    let fix = root().join("tests/fixtures/ltspice/fra");
    let mut ran = 0;
    for &name in DECKS {
        let Some((log, raws)) = run(name, "run") else {
            continue;
        };
        // T0/T1 lockstep (check mode) passes
        run(name, "check");
        ran += 1;
        let lt_log =
            fs_out::log::decode_log(&std::fs::read(fix.join(format!("{name}.log"))).unwrap());
        let (lt_sched, lt_marg) = fra_lines(&lt_log);
        let (sched, marg) = fra_lines(&log);
        assert_eq!(sched, lt_sched, "{name}: schedule lines");
        assert_eq!(marg.len(), lt_marg.len(), "{name}: margin lines {marg:?}");
        // margin lines come in completion order (as LTspice): match them by instance
        for l in &lt_marg {
            let inst = l.split(':').next().unwrap();
            let ours = marg
                .iter()
                .find(|m| m.split(':').next() == Some(inst))
                .unwrap_or_else(|| panic!("{name}: no line for {inst}: {marg:?}"));
            assert_eq!(shape(ours), shape(l), "{name}: margin line shape");
            let (a, b) = (numbers(ours), numbers(l));
            // F(0dB) (relative), PM (deg), GM (dB), F(GM) (relative)
            let tol = [5e-3, 2.0, 0.5, 5e-3];
            for (k, (x, y)) in a.iter().zip(&b).enumerate() {
                let d = if k == 1 || k == 2 {
                    (x - y).abs()
                } else {
                    (x / y - 1.0).abs()
                };
                assert!(d <= tol[k.min(3)], "{name}: {ours} vs LTspice {l}");
            }
        }
        let lt_raws: Vec<Fra> = fra_raws(&fix, name).iter().map(|p| read_fra(p)).collect();
        assert_eq!(raws.len(), lt_raws.len(), "{name}: FRA raw count");
        for (i, ((n, f, c), (ln, lf, lc))) in raws.iter().zip(&lt_raws).enumerate() {
            assert_eq!(f.len(), lf.len(), "{name} fra_{}: points", i + 1);
            if lf.is_empty() {
                // a disabled device: LTspice's header says `No. Variables: 1` while it lists
                // all three (ours: 3, documented deviation); no data to compare
                continue;
            }
            assert_eq!(n, ln, "{name} fra_{}: columns", i + 1);
            for (x, y) in f.iter().zip(lf) {
                assert!((x / y - 1.0).abs() <= 1e-9, "{name}: frequency {x} vs {y}");
            }
            let fmax = f.iter().copied().fold(f64::NEG_INFINITY, fs_spec::fmax);
            for k in 1..n.len() {
                for j in 0..f.len() {
                    let (a, b) = (c[k][j], lc[k][j]);
                    // the measured response (`gain_n`, `gain_n_<node>`, zm: `impedance_n`)
                    if n[k].starts_with("gain") || n[k].starts_with("impedance") {
                        if f[j] == fmax {
                            // LTspice's biased first measured point (the highest frequency,
                            // documented deviation)
                            continue;
                        }
                        let (dg, dp) = (db(a) - db(b), ddeg(a, b));
                        assert!(
                            dg.abs() <= 0.1 && dp.abs() <= 1.0,
                            "{name} fra_{} {} at {} Hz: {dg:.4} dB {dp:.3} deg",
                            i + 1,
                            n[k],
                            f[j]
                        );
                    } else {
                        let m = fs_spec::fmax(fs_libm::hypot(b.0, b.1), 1e-30);
                        let d = fs_libm::hypot(a.0 - b.0, a.1 - b.1) / m;
                        assert!(
                            d <= 1e-6,
                            "{name} fra_{} {} at {} Hz: rel {d:e}",
                            i + 1,
                            n[k],
                            f[j]
                        );
                    }
                }
            }
        }
    }
    if ran == 0 {
        eprintln!("e2e_fra: decks not present, skipped");
    }
}

/// A switching converter and a tone of 0.2 mV. Expected: the exact solution of the switched
/// linear circuit (matrix exponentials, crossings by bisection; a program that shares nothing with
/// the engine). Up to 1.2.0 this deck was 17 to 20 dB off at 4 and 8 kHz without a word. With a
/// clock the run does not know (a pulse count) nothing averages the ripple: that must be said.
#[test]
fn fra_small_tone_on_a_switching_converter() {
    const EXACT: [(f64, f64, f64); 5] = [
        (4e3, 22.111, 136.8),
        (8e3, 25.964, 78.96),
        (16e3, 10.273, 54.52),
        (32e3, 1.765, 64.33),
        (64e3, -5.071, 65.06),
    ];
    let Some((log, raws)) = run("fra_sw_small", "run") else {
        return;
    };
    let (_, f, c) = &raws[0];
    for (j, &(hz, g, ph)) in EXACT.iter().enumerate() {
        assert_eq!(f[j], hz);
        let (s, co) = fs_libm::sincos(ph.to_radians());
        let (dg, dp) = (db(c[1][j]) - g, ddeg(c[1][j], (co, s)));
        assert!(
            dg.abs() < 0.25 && dp.abs() < 2.5,
            "{hz} Hz: {dg:.3} dB {dp:.2} deg"
        );
    }
    assert!(!log.contains("do not trust"), "{log}");
    let (log, _) = run_with("fra_sw_small", "run", "10n 10n 2u)", "10n 10n 2u 100000)").unwrap();
    assert!(
        log.contains("WARNING: FRA Instance 1: do not trust"),
        "{log}"
    );
}

/// Without any capacitance at the switch node this circuit stops at steps of 1/100 of the
/// clock. The run is then repeated at the normal steps, says so, and ends as it did in 1.2.0. The
/// exact values come from the same independent solver (out over in, as LTspice: minus the loop gain).
#[test]
fn fra_clocked_run_that_stops_is_repeated() {
    const EXACT: [(f64, f64, f64); 4] = [
        (4e3, -1.356, 68.64),
        (8e3, -7.671, 64.90),
        (16e3, -13.392, 50.41),
        (32e3, -18.232, 22.05),
    ];
    let Some((log, raws)) = run("fra_sw_bare", "run") else {
        return;
    };
    let notice =
        "NOTICE: .fra: with steps of at most 1/100 of the switching period the run stopped";
    assert_eq!(log.matches(notice).count(), 1, "{log}");
    let (_, f, c) = &raws[0];
    assert_eq!(f.len(), 6);
    for (j, &(hz, g, ph)) in EXACT.iter().enumerate() {
        assert_eq!(f[j], hz);
        let (s, co) = fs_libm::sincos(ph.to_radians());
        let (dg, dp) = (db(c[1][j]) - g, ddeg(c[1][j], (co, s)));
        assert!(
            dg.abs() < 0.25 && dp.abs() < 2.5,
            "{hz} Hz: {dg:.3} dB {dp:.2} deg"
        );
    }
}

/// `--raw-stream` to a FILE target. The FRA raws go next to the deck's `.log` (the
/// target is a stream, not the run's `.raw`), never next to the target, and an earlier run's
/// FRA raws there are cleared before the run: a failing stream run leaves none, a
/// file of the target's stem that this run does not write is left alone.
#[test]
fn raw_stream_file_target_clears_the_fra_raws() {
    let name = "fra_p1";
    let src = root().join(format!("tests/decks/fra/{name}.net"));
    let Some(text) = fs_spec::read_test_input(&src) else {
        return;
    };
    let dir = std::env::temp_dir().join(format!("fs-e2e-fra-stream-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    let target = dir.join("t.fsrs");
    let run = |args: &[&str]| {
        Command::new(fs_spec::bin_exe!("fastspice"))
            .arg("-b")
            .arg(&deck)
            .args(args)
            .output_timeout()
            .expect("spawn fastspice")
    };
    let t = target.to_str().unwrap();
    std::fs::write(&deck, &text).unwrap();
    // a stream run writes the FRA raws next to the deck, the same as the default run
    let out = run(&["--raw-stream", t]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        !fra_raws(&dir, name).is_empty(),
        "no FRA raw next to the deck"
    );
    assert!(
        fra_raws(&dir, "t").is_empty(),
        "an FRA raw next to the target"
    );
    // a foreign file of the target's stem stays
    let foreign = dir.join("t.fra_1.raw");
    std::fs::write(&foreign, b"not this run's").unwrap();
    // the deck now fails before its analysis: the earlier FRA raws are gone
    // (a one-node resistor after the title line: the deck does not load)
    std::fs::write(&deck, text.replacen('\n', "\nR_bad a\n", 1)).unwrap();
    let out = run(&["--raw-stream", t]);
    assert!(!out.status.success(), "the deck must fail");
    assert!(
        fra_raws(&dir, name).is_empty(),
        "a failed stream run left an earlier run's FRA raws"
    );
    assert!(
        foreign.exists(),
        "a file this run does not write was removed"
    );
    std::fs::remove_dir_all(&dir).ok();
}

//! Acceptance: fs-out's `.meas` evaluated on LTspice's own raw files of the public
//! probe decks, compared with the values LTspice printed in its log, with the tolerance rules
//! (rtol 2e-5, atol 1e-12; complex: |z| 10x rtol
//! and phase 1e-4 rad*57.3; a stepped FAIL matches a tabulated 0; both-NaN agree).
//!
//! Decks: tests/decks/meas/*.net (stepfail are meas.py's probes
//! op2 are new, tr9noop:
//! complex .ac AVG/RMS/INTEG, FROM/TO beyond the sweep, measurements without an operation; dc_desc,
//! dc_rev, tr_rev: downward .dc sweeps and INTEG FROM > TO; bool1: `|` `^` `&`
//! on one precedence level). Fixtures: LTspice 17.2.4 batch
//! runs with plotwinsize=0, captured by scripts/ltspice_capture.py.

mod common;

use common::*;
use fs_out::log::{LogValue, decode_log, parse_log};
use fs_out::meas::{Num, Plots, Stop, evaluate};
use fs_out::raw::read_raw;
use fs_out::{AnalysisKind, Plot};

/// (deck, measurement, reason): LTspice behaviour this port deliberately does not reproduce.
const KNOWN: &[(&str, &str, &str)] = &[
    (
        "mfunc",
        "f01",
        "rand(): LTspice's generator, fastspice loud unsupported",
    ),
    (
        "mfunc",
        "f02",
        "random(): LTspice's generator, fastspice loud unsupported",
    ),
    (
        "mfunc",
        "f03",
        "white(): LTspice's generator, fastspice loud unsupported",
    ),
    (
        "measfn_nan",
        "a05",
        "Grid resolution at a domain singularity, NaN-skip semantics = LT",
    ),
    (
        "measfn_nan",
        "a07",
        "Grid resolution at a domain singularity, NaN-skip semantics = LT",
    ),
    (
        "measfn_nan",
        "a08",
        "Grid resolution at a domain singularity, NaN-skip semantics = LT",
    ),
    (
        "measfn_nan",
        "a10",
        "Grid resolution at a domain singularity, NaN-skip semantics = LT",
    ),
    (
        "measfn_nan",
        "a11",
        "Grid resolution at a domain singularity, NaN-skip semantics = LT",
    ),
    (
        "measfn_nan",
        "a12",
        "FIND of a nonlinear expression: LT interpolates the operand, fastspice the evaluated value (pre-existing)",
    ),
];

/// A `.tran` probe deck must set `.options plotwinsize=0`: LTspice computes its `.meas`
/// on its uncompressed time points but writes a compressed raw by default, so fs-out on that raw
/// sees fewer points than LTspice measured on (probe: 5 raw points, `avg
/// mod(time*1e6,2)` LT 0.98806 vs fs-out on the raw 0.896; with plotwinsize=0 LT 1.00008). The
/// engine itself never compresses, so only the comparison here needs the option.
fn assert_uncompressed(deck: &str, text: &str) {
    let flat: String = text
        .to_ascii_lowercase()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    let tran = text
        .lines()
        .any(|l| l.trim_start().to_ascii_lowercase().starts_with(".tran"));
    assert!(
        !tran || flat.contains("plotwinsize=0"),
        "{deck}: a .tran fixture deck needs `.options plotwinsize=0` (LTspice's .meas \
         use its uncompressed points, the default raw is compressed)"
    );
}

#[test]
#[should_panic(expected = "plotwinsize=0")]
fn compressed_tran_fixture_is_refused() {
    assert_uncompressed(
        "x",
        "* t\nv1 1 0 1\n.tran 1u 10u\n.meas tran a avg v(1)\n.end\n",
    );
}

#[test]
fn uncompressed_tran_fixture_is_accepted() {
    assert_uncompressed("x", "* t\n.tran 1u 10u\n.options plotwinsize = 0\n.end\n");
    assert_uncompressed("x", "* t\n.ac dec 10 1 1k\n.end\n");
}

fn check(deck: &str) -> (usize, usize, Vec<String>) {
    let fx = fixtures();
    let text = std::fs::read_to_string(decks().join(format!("{deck}.net"))).unwrap();
    assert_uncompressed(deck, &text);
    let d = scan(&text);
    let default = d.analysis.unwrap_or(AnalysisKind::Tran);
    let log = decode_log(&std::fs::read(fx.join(format!("{deck}.log"))).unwrap());
    let lt = parse_log(&log);
    let steps = step_lines(&log);
    let (specs, errs) = specs_for(&d, default, &steps);
    assert!(errs.is_empty(), "{errs:?}");
    let raw = read_raw(&std::fs::read(fx.join(format!("{deck}.raw"))).unwrap()).unwrap();
    let op_plot: Option<Plot> = std::fs::read(fx.join(format!("{deck}.op.raw")))
        .ok()
        .map(|b| read_raw(&b).unwrap().plots.remove(0));
    let nsteps = raw.plots.len();
    let (mut good, mut bad, mut lines) = (0, 0, vec![]);
    for (k, plot) in raw.plots.iter().enumerate() {
        let mut plots = Plots::default();
        plots.set(plot);
        if plot.kind != AnalysisKind::Op {
            if let Some(op) = &op_plot {
                plots.set(op);
            }
        }
        let env = env_for(&d, &steps, k);
        let res = evaluate(&specs, plots, &env);
        for (spec, r) in specs.iter().zip(&res) {
            let name = spec.key();
            let want: Option<Num> = match lt.get(&name) {
                None => continue, // LTspice printed no value (e.g. an Error line)
                Some(LogValue::Single(v)) => *v,
                Some(LogValue::Steps(v)) => match v.get(k) {
                    Some(x) => *x,
                    None => continue,
                },
            };
            let got = r.value.as_ref().ok().copied();
            let stepped_zero =
                nsteps > 1 && got.is_none() && want.is_some_and(|w| w.to_c().abs() == 0.0);
            // an LTspice FAIL line needs a FAIL here, not an evaluation error (an Error
            // prints no FAIL line)
            let fail_kind = want.is_some() || matches!(r.value, Ok(_) | Err(Stop::Fail(_)));
            let ok = (close(got, want) && fail_kind) || stepped_zero;
            let known = KNOWN.iter().any(|(dk, n, _)| *dk == deck && *n == name);
            if ok {
                good += 1;
            } else if !known {
                bad += 1;
            }
            if !ok {
                lines.push(format!(
                    "  {} {deck}{} {name:12} lt={:28} rs={:28} {:?}",
                    if known { "KNOWN" } else { "BAD" },
                    if nsteps > 1 {
                        format!(" step {}", k + 1)
                    } else {
                        String::new()
                    },
                    show(want),
                    show(got),
                    r.value.as_ref().err()
                ));
            }
        }
    }
    (good, bad, lines)
}

#[test]
fn meas_agrees_with_ltspice() {
    let decks = [
        "tr1",
        "ac1",
        "dc1",
        "nz1",
        "op1",
        "stepfail",
        "tr2",
        "tr3step",
        "tr4tstart",
        // Windows/points/TD/levels inside, across and outside the saved span 0..tstop-tstart
        "meaststart",
        "tr5double",
        "tr6misc",
        "op2",
        "tr7brace",
        "tr8bracefmt",
        "f32meas",
        "f32meas_dbl",
        "ac2",
        "ac3",
        "tr9noop",
        "ac4",
        "dc_desc",
        "dc_rev",
        "tr_rev",
        "mfail",
        "mfunc",
        "mmod",
        "bool1",
        // Trig in .meas works in degrees, .param/B sources in radians
        "mtrig",
        "actrig",
        // Synchronous demodulation AVG/INTEG/RMS/MAX/FIND of V(a)*sin(...time...),
        // degrees as written and with *180/pi (vs analytic: measdemod_matches_analytic)
        "measdemod",
        // Function domain edges (inverse trig near and past +-1, acosh, ln, MAX/MIN over NaN)
        "measfn_dom",
        "measfn_trig",
        "measfn_nan",
        // The same values at every `measdgt` (a 12-digit log parses like a 6-digit one)
        "measdgt_def",
        "measdgt_defs",
        "measdgt_dg0",
        "measdgt_dg1",
        "measdgt_dg3",
        "measdgt_dg9n",
        "measdgt_dg12",
        "measdgt_dg12s",
        "measdgt_dg20",
        "measdgt_ac12",
    ];
    let (mut tg, mut tb) = (0, 0);
    let mut report = String::new();
    for deck in decks {
        let (g, b, lines) = check(deck);
        report.push_str(&format!("{deck}: {g}/{} measurements agree\n", g + b));
        for l in lines {
            report.push_str(&l);
            report.push('\n');
        }
        tg += g;
        tb += b;
    }
    report.push_str(&format!("TOTAL {tg}/{} measurements agree\n", tg + tb));
    println!("{report}");
    assert_eq!(tb, 0, "{report}");
}

/// The `.meas` of tests/decks/meas/measdemod.net on LTspice's raw vs the analytic
/// values of V(a) = 1 + 0.5 sin(2 pi 100k t + 0.3) + 0.2 sin(2 pi 300k t) (composite Simpson
/// with 2e5 panels). The cards as written take sin/cos in
/// DEGREES (LTspice 17.2.4); the `*r` cards (`*180/pi`) and the B-source control `ctrl*`
/// are the radian values. Tolerance 1e-4 relative to max(|value|, floor): the raw holds float32
/// values on LTspice's own time points (observed worst 2.9e-5 of 0.031, s3r).
#[test]
fn measdemod_matches_analytic() {
    let want: &[(&str, f64, f64)] = &[
        ("s1", 0.353805607815, 0.05),
        ("c1", 0.930502534811, 0.05),
        ("s1lit", 0.353805607815, 0.05),
        ("s3", 0.851069854943, 0.05),
        ("c3", 0.4439594024, 0.05),
        ("s2", 0.652472900119, 0.05),
        ("s1n", 0.353914390381, 0.05),
        ("c1n", 0.924489909284, 0.05),
        ("ctrl", 0.149795258955, 0.05),
        ("ctrln", 0.234266323068, 0.05),
        ("puresin", 0.369080627638, 0.05),
        ("avgt", 3.5e-05, 0.0),
        ("integ1", 9.41412278415e-06, 0.0),
        ("rms1", 0.382445375937, 0.05),
        ("max1", 0.67861341041, 0.05),
        ("find1", 0.462988149334, 0.05),
        ("find2", 4.44502318396e-05, 0.0),
        ("s1r", 0.149795258955, 0.05),
        ("c1r", 0.200153392164, 0.05),
        ("s3r", -0.0309016994375, 0.05),
        ("s1nr", 0.234266323068, 0.05),
        ("puresinr", 0.0260785078378, 0.05),
        ("integ1r", 6.2314841936e-06, 0.0),
        ("rms1r", 0.741135499681, 0.05),
        ("max1r", 1.36759962401, 0.05),
        ("find1r", 1.32431617072, 0.05),
    ];
    let text = std::fs::read_to_string(decks().join("measdemod.net")).unwrap();
    let d = scan(&text);
    let (specs, errs) = specs_for(&d, AnalysisKind::Tran, &[]);
    assert!(errs.is_empty(), "{errs:?}");
    let raw = read_raw(&std::fs::read(fixtures().join("measdemod.raw")).unwrap()).unwrap();
    let mut plots = Plots::default();
    plots.set(&raw.plots[0]);
    let res = evaluate(&specs, plots, &env_for(&d, &[], 0));
    let mut bad = vec![];
    for &(name, w, floor) in want {
        let i = specs.iter().position(|s| s.key() == name).expect(name);
        let got = match res[i].value {
            Ok(Num::R(g)) => g,
            ref v => panic!("{name}: {v:?}"),
        };
        let scale = if w.abs() > floor { w.abs() } else { floor };
        if (got - w).abs() > 1e-4 * scale {
            bad.push(format!("{name}: got {got:e} want {w:e}"));
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

/// LTspice's brace warnings at the top of the log, line for line: a quoted `'expr'` is read as
/// `{expr}`, and the undefined symbol is bracketed (`0.9*[v](2)`, `[a4]*2`).
#[test]
fn brace_warnings_match_ltspice() {
    for deck in ["mfail", "tr7brace"] {
        let text = std::fs::read_to_string(decks().join(format!("{deck}.net"))).unwrap();
        let d = scan(&text);
        let log = decode_log(&std::fs::read(fixtures().join(format!("{deck}.log"))).unwrap());
        let steps = step_lines(&log);
        let last = env_for(&d, &steps, steps.len().saturating_sub(1));
        let mut got = Vec::new();
        for m in &d.meas {
            got.extend(fs_out::meas::braces::substitute(m, &last).1);
        }
        let want: Vec<&str> = log
            .lines()
            .take_while(|l| !l.starts_with("LTspice "))
            .map(|l| l.trim_end_matches('\r'))
            .collect();
        let got: Vec<String> = got
            .iter()
            .flat_map(|w| w.lines().map(str::to_string).collect::<Vec<_>>())
            .collect();
        assert_eq!(got, want, "{deck}");
    }
}

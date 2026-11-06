//! Corpus acceptance (PRIVATE data, build host only): fs-out's `.meas` on LTspice's raw files
//! of real corpus decks vs LTspice's log values, same rules as `meas_vs_ltspice.rs`.
//!
//! Needs `FS_OUT_CORPUS_RUNS` pointing at the output of `scripts/corpus_meas_capture.py`, so the
//! test is `#[ignore]`d: `cargo test` lists it as ignored (with the reason) instead of reporting a
//! pass, and `scripts/ci.sh` runs it with `--ignored` whenever `FS_OUT_CORPUS_RUNS` is set. Run
//! explicitly without the data, it fails (it never passes on nothing). Nothing from the corpus is
//! committed. Measurements whose expressions
//! need parameters from included files (this test's deck scanner reads only the deck itself)
//! are counted as "scanner-limited", not as disagreements.

mod common;

use common::*;
use fs_out::log::{LogValue, decode_log, parse_log};
use fs_out::meas::expr::{Node, parse};
use fs_out::meas::{MeasOp, MeasResult, MeasSpec, Num, Plots, Stop, evaluate};

/// Largest |value| among the measurements a PARAM references (its operand scale).
fn operand_scale(spec: &MeasSpec, specs: &[MeasSpec], res: &[MeasResult]) -> Option<f64> {
    if spec.op != MeasOp::Param {
        return None;
    }
    fn names(n: &Node, out: &mut Vec<String>) {
        match n {
            Node::Name(s) => out.push(s.to_lowercase()),
            Node::Call(_, a) => a.iter().for_each(|x| names(x, out)),
            Node::Un(_, a) => names(a, out),
            Node::Bin(_, a, b) => {
                names(a, out);
                names(b, out)
            }
            Node::Tern(a, b, c) => {
                names(a, out);
                names(b, out);
                names(c, out)
            }
            _ => {}
        }
    }
    let mut ns = vec![];
    names(&parse(spec.expr.as_deref()?).ok()?, &mut ns);
    let mut m: Option<f64> = None;
    for (s, r) in specs.iter().zip(res) {
        if ns.contains(&s.key()) {
            if let Ok(v) = r.value {
                let a = v.to_c().abs();
                m = Some(m.map_or(a, |x| fs_spec::fmax(x, a)));
            }
        }
    }
    m
}
use fs_out::raw::read_raw;
use fs_out::{AnalysisKind, Plot};

#[test]
#[ignore = "external deck corpus: needs FS_OUT_CORPUS_RUNS"]
fn meas_agrees_on_corpus() {
    let dir = std::env::var_os("FS_OUT_CORPUS_RUNS").expect(
        "FS_OUT_CORPUS_RUNS not set: this test needs the corpus capture \
         (scripts/corpus_meas_capture.py); it must not pass without data",
    );
    let manifest = std::path::Path::new(&dir).join("manifest.txt");
    let list = std::fs::read_to_string(&manifest)
        .unwrap_or_else(|e| panic!("{}: {e} (corpus capture incomplete)", manifest.display()));
    let (mut good, mut bad, mut limited, mut unparsed, mut cancel) = (0, 0, 0, 0, 0);
    let mut report = String::new();
    for (n, line) in list.lines().filter(|l| !l.is_empty()).enumerate() {
        let deck = std::path::PathBuf::from(line.split('\t').nth(1).unwrap());
        let text = decode_log(&std::fs::read(&deck).unwrap());
        let d = scan(&text);
        let default = d.analysis.unwrap_or(AnalysisKind::Tran);
        let log = decode_log(&std::fs::read(deck.with_extension("log")).unwrap());
        let lt = parse_log(&log);
        let steps = step_lines(&log);
        let (specs, errs) = specs_for(&d, default, &steps);
        for e in errs {
            unparsed += 1;
            report.push_str(&format!("  UNPARSED #{n:03} {e}\n"));
        }
        let raw = match read_raw(&std::fs::read(deck.with_extension("raw")).unwrap()) {
            Ok(r) => r,
            Err(e) => {
                report.push_str(&format!("  RAW #{n:03}: {e}\n"));
                continue;
            }
        };
        let op: Option<Plot> = std::fs::read(deck.with_extension("op.raw"))
            .ok()
            .and_then(|b| read_raw(&b).ok())
            .map(|mut r| r.plots.remove(0));
        let nsteps = raw.plots.len();
        let (g0, b0, l0) = (good, bad, limited);
        for (k, plot) in raw.plots.iter().enumerate() {
            let mut plots = Plots::default();
            plots.set(plot);
            if plot.kind != AnalysisKind::Op {
                if let Some(o) = &op {
                    plots.set(o);
                }
            }
            let env = env_for(&d, &steps, k);
            let res = evaluate(&specs, plots, &env);
            for (spec, r) in specs.iter().zip(&res) {
                let name = spec.key();
                let want: Option<Num> = match lt.get(&name) {
                    None => continue,
                    Some(LogValue::Single(v)) => *v,
                    Some(LogValue::Steps(v)) => match v.get(k) {
                        Some(x) => *x,
                        None => continue,
                    },
                };
                let got = r.value.as_ref().ok().copied();
                let ok = close(got, want)
                    || (nsteps > 1 && got.is_none() && want.is_some_and(|w| w.to_c().abs() == 0.0));
                let residue = || -> bool {
                    let (Some(g), Some(w), Some(sc)) =
                        (got, want, operand_scale(spec, &specs, &res))
                    else {
                        return false;
                    };
                    (g.re() - w.re()).abs() <= RTOL * sc + ATOL
                };
                if ok {
                    good += 1;
                } else if residue() {
                    // a difference of measurements that cancels: equal within the operands'
                    // print precision (LTspice and fs-out sum in different orders)
                    cancel += 1;
                    report.push_str(&format!(
                        "  CANCEL #{n:03} step {} {name}: lt={} rs={}\n",
                        k + 1,
                        show(want),
                        show(got)
                    ));
                } else if matches!(&r.value, Err(Stop::Error(e)) if e.starts_with("unknown name")) {
                    limited += 1;
                } else {
                    bad += 1;
                    report.push_str(&format!(
                        "  BAD #{n:03} step {} {name}: lt={} rs={} {:?} [{}]\n",
                        k + 1,
                        show(want),
                        show(got),
                        r.value.as_ref().err(),
                        spec.line
                    ));
                }
            }
        }
        report.push_str(&format!(
            "#{n:03}: {} agree, {} bad, {} scanner-limited ({} steps)\n",
            good - g0,
            bad - b0,
            limited - l0,
            nsteps
        ));
    }
    report.push_str(&format!(
        "CORPUS: {good}/{} agree, {cancel} cancellation residues (equal at operand scale), {bad} bad, \
         {limited} scanner-limited, {unparsed} unparsed cards\n",
        good + bad + cancel
    ));
    println!("{report}");
    assert_eq!(bad, 0, "{report}");
    // an empty or unreadable capture must not pass
    let decks = list.lines().filter(|l| !l.is_empty()).count();
    assert!(decks > 0, "{}: empty manifest", manifest.display());
    assert!(
        good + cancel >= MIN_AGREE,
        "only {} measurements agreed over {decks} decks (expected >= {MIN_AGREE}): capture broken?\n{report}",
        good + cancel
    );
}

/// Fewest agreeing measurements a capture must yield: the 40-deck capture
/// (`corpus_meas_capture.py <out> 40`) gave 4118 on 2026-10-10 (4109 agree + 9 cancellation
/// residues); a capture that lost most of its measurements is broken, not a pass.
const MIN_AGREE: usize = 4000;

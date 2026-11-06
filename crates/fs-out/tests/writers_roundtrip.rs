//! Writers vs LTspice's files: every LTspice fixture raw is re-written by fs-out's raw writer
//! and read back (values bit-exact), and fs-out's log of the evaluated measurements is parsed
//! back by the ltlog port (values equal to the evaluator's within print precision).
//!
//! With `FS_OUT_EXPORT=<dir>` the files are also written there, for a check with an
//! independent raw/log reader.

mod common;

use common::*;
use fs_out::log::{LogInfo, LogValue, StepInfo, decode_log, encode_utf16le, log_text, parse_log};
use fs_out::meas::{Plots, evaluate};
use fs_out::raw::{RawHeader, read_raw, write_raw};
use fs_out::{AnalysisKind, Column, Plot};

const DECKS: [&str; 16] = [
    "tr1",
    "ac1",
    "dc1",
    "nz1",
    "op1",
    "stepfail",
    "tr2",
    "tr3step",
    "tr4tstart",
    "tr5double",
    "tr6misc",
    "op2",
    "tr7brace",
    "tr8bracefmt",
    "f32meas",
    "f32meas_dbl",
];

fn concat(plots: &[Plot]) -> Vec<Column> {
    (0..plots[0].cols.len())
        .map(|i| match &plots[0].cols[i] {
            Column::Real(_) => Column::Real(
                plots
                    .iter()
                    .flat_map(|p| match &p.cols[i] {
                        Column::Real(v) => v.clone(),
                        Column::Complex(_) => unreachable!(),
                    })
                    .collect(),
            ),
            Column::Complex(_) => Column::Complex(
                plots
                    .iter()
                    .flat_map(|p| match &p.cols[i] {
                        Column::Complex(v) => v.clone(),
                        Column::Real(_) => unreachable!(),
                    })
                    .collect(),
            ),
        })
        .collect()
}

fn bits(c: &Column) -> Vec<u64> {
    match c {
        Column::Real(v) => v.iter().map(|x| x.to_bits()).collect(),
        Column::Complex(v) => v
            .iter()
            .flat_map(|z| [z.re.to_bits(), z.im.to_bits()])
            .collect(),
    }
}

#[test]
fn raw_and_log_roundtrip() {
    let export = std::env::var_os("FS_OUT_EXPORT").map(std::path::PathBuf::from);
    if let Some(d) = &export {
        std::fs::create_dir_all(d).unwrap();
    }
    let fx = fixtures();
    let mut checked = 0;
    for deck in DECKS {
        // ---- raw: LTspice's file -> fs-out writer -> reader, bit-exact
        let lt_bytes = std::fs::read(fx.join(format!("{deck}.raw"))).unwrap();
        let lt = read_raw(&lt_bytes).unwrap();
        let mut h: RawHeader = lt.header.clone();
        h.command = "fastspice (writers_roundtrip test)".into();
        let cols = concat(&lt.plots);
        let mut ours = Vec::new();
        write_raw(&mut ours, &h, &cols).unwrap();
        let back = read_raw(&ours).unwrap();
        assert_eq!(back.header, h, "{deck}");
        assert_eq!(back.plots.len(), lt.plots.len(), "{deck}");
        for (a, b) in back.plots.iter().zip(&lt.plots) {
            for (ca, cb) in a.cols.iter().zip(&b.cols) {
                assert_eq!(bits(ca), bits(cb), "{deck}");
            }
        }
        // same byte layout as LTspice apart from the Command line
        let body = |b: &[u8]| {
            let m: Vec<u8> = "Binary:\n"
                .encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect();
            let p = b.windows(m.len()).position(|w| w == m.as_slice()).unwrap();
            b[p..].to_vec()
        };
        assert_eq!(
            body(&ours),
            body(&lt_bytes),
            "{deck}: data bytes differ from LTspice's"
        );

        // ---- log: evaluate on LTspice's data, write, parse back
        let text = std::fs::read_to_string(decks().join(format!("{deck}.net"))).unwrap();
        let d = scan(&text);
        let default = d.analysis.unwrap_or(AnalysisKind::Tran);
        let lt_log = decode_log(&std::fs::read(fx.join(format!("{deck}.log"))).unwrap());
        let steps = step_lines(&lt_log);
        let (specs, errs) = specs_for(&d, default, &steps);
        assert!(errs.is_empty(), "{errs:?}");
        let op = std::fs::read(fx.join(format!("{deck}.op.raw")))
            .ok()
            .map(|b| read_raw(&b).unwrap().plots.remove(0));
        let mut results = vec![];
        for (k, plot) in lt.plots.iter().enumerate() {
            let mut plots = Plots::default();
            plots.set(plot);
            if plot.kind != AnalysisKind::Op {
                if let Some(o) = &op {
                    plots.set(o);
                }
            }
            let env = env_for(&d, &steps, k);
            results.push(evaluate(&specs, plots, &env));
        }
        let info = LogInfo {
            title: d.title.clone(),
            start_time: "Thu Oct  8 14:31:51 2026".into(),
            messages: vec!["Direct Newton iteration for .op point succeeded.".into()],
            steps: steps
                .iter()
                .map(|v| StepInfo {
                    // LTspice's log lists `.step` cards in card order; StepInfo (like the
                    // IR) lists the outermost first
                    values: v.iter().rev().cloned().collect(),
                    messages: vec![],
                })
                .collect(),
            op_table: (lt.plots[0].kind == AnalysisKind::Op).then(|| {
                let p = &lt.plots[0];
                p.names
                    .iter()
                    .zip(&p.cols)
                    .filter_map(|(n, c)| match c {
                        Column::Real(v) => {
                            Some((n.clone(), v[0], fs_out::raw::var_type(n).to_string()))
                        }
                        Column::Complex(_) => None,
                    })
                    .collect()
            }),
            elapsed_s: 0.0123,
            ..LogInfo::default()
        };
        let ours_log = log_text(&info, &specs, &results);
        let parsed = parse_log(&decode_log(&encode_utf16le(&ours_log)));
        let stepped = results.len() > 1;
        for (i, spec) in specs.iter().enumerate() {
            let name = spec.key();
            let all_fail = results.iter().all(|r| r[i].value.is_err());
            let interval = results.iter().any(|r| {
                matches!(
                    r[i].value,
                    Err(fs_out::meas::Stop::Fail(fs_out::meas::FailReason::Interval))
                        | Err(fs_out::meas::Stop::Error(_))
                )
            });
            match parsed.get(&name) {
                None => assert!(interval, "{deck} {name}: missing from our log\n{ours_log}"),
                Some(LogValue::Single(v)) => {
                    assert!(!stepped || all_fail, "{deck} {name}");
                    assert!(
                        close(*v, results[0][i].value.as_ref().ok().copied()),
                        "{deck} {name}"
                    );
                }
                Some(LogValue::Steps(v)) => {
                    assert!(stepped, "{deck} {name}");
                    for (k, r) in results.iter().enumerate() {
                        let want = r[i]
                            .value
                            .as_ref()
                            .ok()
                            .copied()
                            .or(Some(fs_out::meas::Num::R(0.0)));
                        assert!(close(v[k], want), "{deck} {name} step {k}");
                    }
                }
            }
            checked += 1;
        }
        if let Some(dir) = &export {
            std::fs::write(dir.join(format!("{deck}.raw")), &ours).unwrap();
            std::fs::write(dir.join(format!("{deck}.log")), encode_utf16le(&ours_log)).unwrap();
        }
    }
    assert!(checked >= 170, "{checked}");
}

//! `.meas` precision option vs LTspice: LTspice measures what it stores. The double-precision
//! run of tests/decks/meas/f32meas.net (numdgt=15) evaluated with `MeasPrecision::Float32`
//! reproduces LTspice's default (float32) log; with `Double` it reproduces the numdgt=15 log.

mod common;

use common::*;
use fs_ir::output::Waveforms;
use fs_ir::{MeasCard, Method};
use fs_out::log::{LogValue, decode_log, parse_log};
use fs_out::post::{AnalysisData, JobSpec, MeasPrecision, StepOutput, finish_job};
use fs_out::raw::read_raw;
use fs_out::{AnalysisKind, Column};

fn run(prec: MeasPrecision, log: &str) -> usize {
    let raw = read_raw(&std::fs::read(fixtures().join("f32meas_dbl.raw")).unwrap()).unwrap();
    let p = &raw.plots[0];
    let w = Waveforms {
        analysis: "tran".into(),
        columns: p.names[1..].to_vec(),
        scale: p.x().to_vec(),
        data: p.cols[1..]
            .iter()
            .map(|c| match c {
                Column::Real(v) => v.clone(),
                Column::Complex(_) => unreachable!(),
            })
            .collect(),
    };
    let d = scan(&std::fs::read_to_string(decks().join("f32meas.net")).unwrap());
    let job = JobSpec {
        title: d.title.clone(),
        meas: d
            .meas
            .iter()
            .map(|t| MeasCard {
                text: t.clone(),
                loc: None,
            })
            .collect(),
        default_analysis: AnalysisKind::Tran,
        // LTspice's raw is already smoothed: do not smooth again (Gear is the one method
        // without output smoothing; LTspice's `trap` is modified trap too)
        method: Some(Method::Gear),
        tnom: 27.0,
        temp: 27.0,
        raw_double: false,
        date: String::new(),
        program: String::new(),
        option_lines: vec![],
        meas_precision: prec,
        plotwinsize0: false,
        cplx_fmt: Default::default(),
        meas_digits: Default::default(),
        smoothing: Default::default(),
        raw_stream: None,
    };
    let step = StepOutput {
        data: vec![AnalysisData {
            kind: AnalysisKind::Tran,
            waves: w,
            ..AnalysisData::default()
        }],
        ..StepOutput::default()
    };
    let res = finish_job(&job, &[step], None, None, 0.0).unwrap();
    let lt = parse_log(&decode_log(&std::fs::read(fixtures().join(log)).unwrap()));
    let mut n = 0;
    for (spec, r) in res.specs.iter().zip(&res.results[0]) {
        let Some(LogValue::Single(want)) = lt.get(&spec.key()) else {
            continue;
        };
        let got = r.value.as_ref().ok().copied();
        assert!(
            close(got, *want),
            "{prec:?} {}: lt {} ours {}",
            spec.key(),
            show(*want),
            show(got)
        );
        n += 1;
    }
    n
}

#[test]
fn float32_reproduces_ltspice_default_precision() {
    assert_eq!(run(MeasPrecision::Float32, "f32meas.log"), 7);
}

#[test]
fn double_reproduces_ltspice_numdgt15() {
    assert_eq!(run(MeasPrecision::Double, "f32meas_dbl.log"), 7);
}

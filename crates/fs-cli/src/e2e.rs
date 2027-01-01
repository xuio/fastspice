//! End to end on the real engine (compiled with `fs-core-api`): an RC step response through
//! fs-core -> modified trap -> `.meas` -> `.raw`/`.log`, against the analytic solution.

use fs_ir::output::Waveforms;
use fs_ir::{
    Analysis, Circuit, InstFlags, InstKind, Instance, MeasCard, Param, Unknown, UnknownKind, Value,
};
use fs_out::AnalysisKind;
use fs_out::log::{LogValue, decode_log, parse_log};
use fs_out::meas::Num;
use fs_out::post::{AnalysisData, JobSpec, StepOutput, finish_job};
use fs_spec::SpecVersion;

use crate::engine::{Mode, run_tran};

fn inst(name: &str, kind: InstKind, t: Vec<u32>, value: Option<f64>) -> Instance {
    Instance {
        name: name.into(),
        kind,
        terminals: t,
        branch: None,
        model: None,
        params: value
            .map(|v| Param {
                key: "value".into(),
                value: Value::Num(v),
            })
            .into_iter()
            .collect(),
        controls: vec![],
        source: None,
        laplace: None,
        m: 1.0,
        temp: None,
        flags: InstFlags::default(),
        loc: None,
    }
}

/// RC discharge: R1 out 0 1k; C1 out 0 1u; .ic V(out)=1; .tran 0 3m 0 3u uic
/// (R and C only: the device kinds that exist before the source kinds land).
fn rc() -> Circuit {
    let mut c = Circuit {
        title: "* rc e2e".into(),
        temp: 27.0,
        ..Circuit::default()
    };
    for (n, k) in [("0", UnknownKind::Ground), ("out", UnknownKind::Node)] {
        c.unknowns.push(Unknown {
            name: n.into(),
            kind: k,
        });
    }
    c.instances
        .push(inst("r1", InstKind::Resistor, vec![1, 0], Some(1e3)));
    c.instances
        .push(inst("c1", InstKind::Capacitor, vec![1, 0], Some(1e-6)));
    c.ic.push((1, 1.0));
    c.analyses.push(Analysis::Tran {
        tstep: 0.0,
        tstop: 3e-3,
        tstart: 0.0,
        tmax: Some(3e-6),
        uic: true,
        startup: false,
        steady: Default::default(),
    });
    c
}

#[test]
fn rc_step_response() {
    let c = std::sync::Arc::new(rc());
    let mut w = Waveforms::default();
    let run = run_tran(
        &c,
        Mode::Run,
        SpecVersion::Fs1,
        true,
        &mut w,
        None,
        &Default::default(),
    )
    .expect("tran");
    assert!(w.scale.len() > 100, "{} rows", w.scale.len());
    let cards = [
        ".meas TRAN t37 WHEN V(out)=0.36787944117144233 FALL=1",
        ".meas TRAN vavg AVG V(out) FROM 1m TO 2m",
        ".meas TRAN vend FIND V(out) AT 3m",
        ".meas TRAN tau PARAM t37*1",
    ];
    let job = JobSpec {
        title: c.title.clone(),
        meas: cards
            .iter()
            .map(|t| MeasCard {
                text: t.to_string(),
                loc: None,
            })
            .collect(),
        default_analysis: AnalysisKind::Tran,
        method: None,
        tnom: 27.0,
        temp: 27.0,
        raw_double: false,
        date: "Thu Oct  8 00:00:00 2026".into(),
        program: "fastspice e2e".into(),
        option_lines: vec![],
        meas_precision: fs_out::post::MeasPrecision::Double,
        plotwinsize0: false,
        cplx_fmt: Default::default(),
        meas_digits: Default::default(),
        raw_stream: None,
    };
    let step = StepOutput {
        data: vec![AnalysisData {
            kind: AnalysisKind::Tran,
            waves: w,
            ..AnalysisData::default()
        }],
        messages: run.op_message.into_iter().collect(),
        ..StepOutput::default()
    };
    let dir = std::env::temp_dir().join(format!("fs-cli-e2e-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (raw, log) = (dir.join("rc.raw"), dir.join("rc.log"));
    let res = finish_job(&job, &[step], Some(&raw), Some(&log), 0.0).unwrap();
    let get = |i: usize| match res.results[0][i].value {
        Ok(Num::R(x)) => x,
        ref e => panic!("{}: {e:?}", cards[i]),
    };
    // v = exp(-t/tau), tau = 1 ms
    let tau = get(3);
    assert!((tau / 1e-3 - 1.0).abs() < 2e-3, "tau {tau}");
    let want_avg = fs_libm::exp(-1.0) - fs_libm::exp(-2.0);
    assert!(
        (get(1) / want_avg - 1.0).abs() < 2e-3,
        "avg {} vs {want_avg}",
        get(1)
    );
    let want_end = fs_libm::exp(-3.0);
    assert!(
        (get(2) / want_end - 1.0).abs() < 2e-3,
        "end {} vs {want_end}",
        get(2)
    );
    let text = decode_log(&std::fs::read(&log).unwrap());
    assert!(
        matches!(parse_log(&text)["tau"], LogValue::Single(Some(_))),
        "{text}"
    );
    let rf = fs_out::raw::read_raw(&std::fs::read(&raw).unwrap()).unwrap();
    assert!(rf.plots[0].column("v(out)").is_some());
    eprintln!("{}\n{text}", run.summary);
    std::fs::remove_dir_all(&dir).ok();
}

/// Breakpoint rows end to end: the core flags rows on source corners (`RowFlags`), fs-cli
/// collects them, fs-out's modified trap leaves them unsmoothed. On the resistive deck
/// tests/decks/meas/modtrap_rows.net every current is smoothed by LTspice except at corner rows,
/// where LTspice stores the plain value: ours must agree there (the time grids differ
/// elsewhere), and smoothing the corner rows would not.
#[test]
fn breakpoint_rows_unsmoothed_like_ltspice() {
    use fs_out::post::to_plot;
    use fs_out::{Column, Plot};
    let root = fs_spec::manifest_dir!().join("../..");
    let deck =
        crate::job::load(&root.join("tests/decks/meas/modtrap_rows.net"), &[], None).unwrap();
    let c = &deck.circuits[0];
    let o = crate::job::Opts {
        mode: Mode::Run,
        spec: SpecVersion::Fs1,
        raw_double: true,
        write_raw: false,
        raw_stream: None,
        snp: None,
        lib_dirs: vec![],
        library: None,
        dialect: None,
        stats: false,
        meas_precision: None,
        options: vec![],
        rows_mem: None,
        spill_dir: None,
        remote: None,
        swaps: Default::default(),
        smooth_all: false,
        unsmoothed: false,
        fra_old: None,
    };
    // the CLI's path smooths while streaming; the unsmoothed rows (batch smoothing below)
    let streamed = crate::job::run_point(c, c, &o, &Default::default())
        .unwrap()
        .0
        .data[0]
        .clone();
    let unsmoothed = crate::job::OutputPlan {
        smooth: false,
        smooth_all: false,
        unsmoothed: false,
        f32: false,
        meas_plain: false,
        fra_only: false,
        vectors: None,
    };
    let d = crate::job::simulate_point_as(
        c,
        &o,
        Default::default(),
        unsmoothed,
        &Default::default(),
        None,
    )
    .unwrap()
    .out
    .data[0]
        .clone();
    assert!(d.breakpoint_rows.len() >= 12, "{:?}", d.breakpoint_rows);
    assert_eq!(d.breakpoint_rows[0], 0, "the OP row");
    assert_eq!(d.breakpoint_rows, streamed.breakpoint_rows);
    let mut vs = d.vsource_nodes.clone();
    vs.sort();
    assert_eq!(vs, ["p", "s", "w"]);
    let col = |p: &Plot, n: &str| match p.column(n) {
        Some(Column::Real(v)) => v.clone(),
        _ => panic!("no column {n}"),
    };
    let ours = to_plot(&d, None).unwrap();
    // streaming smoothing is the batch pass, bit for bit
    assert!(streamed.rows.as_ref().unwrap().smoothed());
    assert!(!d.rows.as_ref().unwrap().smoothed());
    let ours_streamed = to_plot(&streamed, None).unwrap();
    assert_eq!(ours.names, ours_streamed.names);
    for name in &ours.names {
        let key = name.to_lowercase();
        let (a, b) = (col(&ours, &key), col(&ours_streamed, &key));
        let bits = |v: &[f64]| v.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
        assert_eq!(bits(&a), bits(&b), "{name}");
    }
    let lt = fs_out::raw::read_raw(
        &std::fs::read(root.join("tests/fixtures/ltspice/meas/modtrap_rows.raw")).unwrap(),
    )
    .unwrap();
    let lt = &lt.plots[0];
    // V2 PULSE(0 1 0.2m 50u 50u 0.3m 1m) and V3 PWL(0 0 0.33m 0.5 0.7m -0.2 1.234m 0.3)
    let corners = [
        0.2e-3, 0.25e-3, 0.55e-3, 0.6e-3, 1.2e-3, 1.25e-3, 1.55e-3, 1.6e-3, 0.33e-3, 0.7e-3,
        1.234e-3,
    ];
    let row = |p: &Plot, t: f64| {
        p.x()
            .iter()
            .position(|&x| (x - t).abs() <= 1e-12)
            .unwrap_or_else(|| panic!("no row at {t:e}"))
    };
    let plain = to_plot(
        &fs_out::post::AnalysisData {
            breakpoint_rows: vec![],
            ..d.clone()
        },
        None,
    )
    .unwrap();
    let mut smoothed_differs = false;
    for name in ["i(v2)", "i(v3)"] {
        let (a, b, s) = (col(&ours, name), col(lt, name), col(&plain, name));
        for &t in &corners {
            let (ko, kl) = (row(&ours, t), row(lt, t));
            assert!(
                (a[ko] - b[kl]).abs() <= 1e-12 + 1e-9 * b[kl].abs(),
                "{name} at {t:e}: ours {} LTspice {}",
                a[ko],
                b[kl]
            );
            smoothed_differs |= (s[ko] - b[kl]).abs() > 1e-9;
        }
    }
    assert!(
        smoothed_differs,
        "smoothing the corner rows would change them"
    );
}

/// `fastspice -b` on a deck text in a fresh directory; returns (log text, stats.json text, raw).
fn batch(name: &str, text: &str, mode: Mode) -> (String, String, Vec<u8>) {
    let dir = std::env::temp_dir().join(format!("fs-cli-batch-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    std::fs::write(&deck, text).unwrap();
    let o = crate::job::Opts {
        mode,
        spec: SpecVersion::LATEST,
        raw_double: false,
        write_raw: true,
        raw_stream: None,
        snp: None,
        lib_dirs: vec![],
        library: None,
        dialect: None,
        stats: true,
        meas_precision: None,
        options: vec![],
        rows_mem: None,
        spill_dir: None,
        remote: None,
        swaps: Default::default(),
        smooth_all: false,
        unsmoothed: false,
        fra_old: None,
    };
    if let Err(e) = crate::job::run_batch(&deck, &o) {
        panic!("{name}: {}", e.message());
    }
    let log = decode_log(&std::fs::read(deck.with_extension("log")).unwrap());
    let stats = std::fs::read_to_string(deck.with_extension("stats.json")).unwrap();
    let raw = std::fs::read(deck.with_extension("raw")).unwrap();
    std::fs::remove_dir_all(&dir).ok();
    (log, stats, raw)
}

/// front-end warnings (here an unknown subcircuit instance parameter, which LTspice
/// ignores) are in the `.log` as `WARNING:` lines and in `stats.json`, not only on stderr; the
/// library job ([`crate::job::run_job`]) logs them too.
#[test]
fn frontend_warnings_in_log_and_stats() {
    let deck = "* xpar\nv1 in 0 1\nrin in n 1k\nx1 n s params: zz=5\n.subckt s a params: r=1k\n\
                r1 a 0 {r}\n.ends\n.tran 0 1u\n.meas tran vn find v(n) at=1u\n";
    let line = "WARNING: lt:elem:X:unknown-param at fe_warn.net:4: x1: s has no parameter zz";
    let (log, stats, _) = batch("fe_warn", deck, Mode::Run);
    assert_eq!(log.matches(line).count(), 1, "{log}");
    // after the header, before the run's messages (as LTspice's parse-time lines)
    assert!(
        log.find("method = ").unwrap() < log.find(line).unwrap(),
        "{log}"
    );
    assert!(log.find(line).unwrap() < log.find("vn: ").unwrap(), "{log}");
    assert!(
        stats.contains(&format!("\"warnings\": [\"{line}\"]")),
        "{stats}"
    );
    // the library job: same log line, the finding in `warnings`
    let dir = std::env::temp_dir().join(format!("fs-cli-fe-warn-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("fe_warn.net");
    std::fs::write(&p, deck).unwrap();
    let o = crate::job::Opts {
        mode: Mode::Run,
        spec: SpecVersion::LATEST,
        raw_double: false,
        write_raw: false,
        raw_stream: None,
        snp: None,
        lib_dirs: vec![],
        library: None,
        dialect: None,
        stats: false,
        meas_precision: None,
        options: vec![],
        rows_mem: None,
        spill_dir: None,
        remote: None,
        swaps: Default::default(),
        smooth_all: false,
        unsmoothed: false,
        fra_old: None,
    };
    let req = crate::job::JobRequest {
        log: true,
        ..Default::default()
    };
    let r = crate::job::run_job(&p, &o, &req, crate::job::Control::default()).unwrap();
    std::fs::remove_dir_all(&dir).ok();
    assert_eq!(r.warnings.len(), 1);
    let jlog = r.log.unwrap_or_default();
    assert_eq!(jlog.matches(line).count(), 1, "{jlog}");
}

/// A failed run still writes `<deck>.stats.json` with `--stats`: the counters up
/// to the failure and a `failed` object with the label, the message (naming the failing
/// instance) and the failure time. A stand-alone `.op`: the failed OP of a `.tran` is skipped
/// as in LTspice (counter `op_skipped`), so that run fails later, in the transient.
#[test]
fn failed_run_writes_partial_stats() {
    let text = "* op fails: the B source evaluates to an expression error everywhere\n\
                V1 a 0 1\nR1 a b 1k\nB1 b 0 I=V(b)**0.5*(1/0)\n.op\n.end\n";
    let dir = std::env::temp_dir().join(format!("fs-cli-partial-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join("op_fail.net");
    std::fs::write(&deck, text).unwrap();
    let o = crate::job::Opts {
        mode: Mode::Run,
        spec: SpecVersion::LATEST,
        raw_double: false,
        write_raw: false,
        raw_stream: None,
        snp: None,
        lib_dirs: vec![],
        library: None,
        dialect: None,
        stats: true,
        meas_precision: None,
        options: vec![],
        rows_mem: None,
        spill_dir: None,
        remote: None,
        swaps: Default::default(),
        smooth_all: false,
        unsmoothed: false,
        fra_old: None,
    };
    let Err(e) = crate::job::run_batch(&deck, &o) else {
        panic!("the OP must fail");
    };
    assert_eq!(e.exit_code(), 1, "{}", e.message());
    let stats = std::fs::read_to_string(deck.with_extension("stats.json")).unwrap();
    std::fs::remove_dir_all(&dir).ok();
    assert!(
        stats.contains("\"failed\": {\"step\": 0, \"label\": \"op failed\""),
        "{stats}"
    );
    assert!(
        stats.contains("Eval(b1)") || stats.contains("Eval(B1)"),
        "{stats}"
    );
    assert!(stats.contains("\"t\": 0e0}"), "{stats}");
    assert!(stats.contains("\"op_iterations\": "), "{stats}");
    assert!(!stats.contains("\"op_iterations\": 0,"), "{stats}");
}

/// A transient OP skipped after every OP method failed is never silent: one
/// stderr WARNING (`core:op:skipped`, with the OP's failure) on a run that completes and on one
/// that fails later in the transient; the log keeps LTspice's own skip line followed by the same
/// WARNING, and `op_skipped` counts it in `<deck>.stats.json`.
#[test]
fn skipped_transient_op_warns_on_stderr() {
    let dir = std::env::temp_dir().join(format!("fs-cli-opskip-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let o = crate::job::Opts {
        mode: Mode::Run,
        spec: SpecVersion::LATEST,
        raw_double: false,
        write_raw: false,
        raw_stream: None,
        snp: None,
        lib_dirs: vec![],
        library: None,
        dialect: None,
        stats: true,
        meas_precision: None,
        options: vec![],
        rows_mem: None,
        spill_dir: None,
        remote: None,
        swaps: Default::default(),
        smooth_all: false,
        unsmoothed: false,
        fra_old: None,
    };
    let budget = crate::par::MemBudget::new(crate::job::DEFAULT_JOBS_MEM);
    let jobs = crate::job::StepJobs {
        threads: 1,
        budget: &budget,
        deck_lease: false,
        admit: None,
        procs: None,
        replay: false,
    };
    let run = |name: &str, text: &str| {
        let deck = dir.join(format!("{name}.net"));
        std::fs::write(&deck, text).unwrap();
        let mut err = Vec::new();
        let r = crate::job::run_batch_with(&deck, &o, &jobs, &mut err);
        let log =
            std::fs::read(deck.with_extension("log")).map_or(String::new(), |b| decode_log(&b));
        let stats = std::fs::read_to_string(deck.with_extension("stats.json")).unwrap_or_default();
        (
            r.map(|_| ()),
            String::from_utf8_lossy(&err).into_owned(),
            log,
            stats,
        )
    };
    let warned = |err: &str| {
        err.lines()
            .filter(|l| {
                l.starts_with("fastspice: WARNING: core:op:skipped: every OP method failed")
            })
            .count()
    };
    // the B source fails at every point: the OP is skipped, the transient fails at its start
    let (r, err, _, stats) = run(
        "skip_fail",
        "* op skipped, transient fails\nV1 a 0 1\nR1 a b 1k\nB1 b 0 I=V(b)**0.5*(1/0)\n\
         .tran 1u\n.end\n",
    );
    let e = r.expect_err("the transient fails after the skipped OP");
    assert_eq!(e.exit_code(), 1, "{}", e.message());
    assert_eq!(warned(&err), 1, "{err}");
    assert!(stats.contains("\"op_skipped\": 1"), "{stats}");
    // a voltage source across an inductor without Rser: every OP is singular, the transient
    // (the inductor current ramps) completes
    let (r, err, log, stats) = run(
        "skip_ok",
        "* op skipped, transient completes\nV1 a 0 1\nL1 a 0 1m Rser=0\nR1 a 0 1k\n.tran 1u\n.end\n",
    );
    r.unwrap_or_else(|e| panic!("the transient completes: {}\n{err}", e.message()));
    assert_eq!(warned(&err), 1, "{err}");
    assert!(
        log.contains("Trouble finding operating point....skipping"),
        "{log}"
    );
    // The log carries the warning with the OP's failure too, after LTspice's skip line
    let skip_at = log.find("Trouble finding operating point....skipping");
    let warn_at = log.find("WARNING: core:op:skipped: every OP method failed (");
    assert_eq!(
        log.matches("WARNING: core:op:skipped: ").count(),
        1,
        "{log}"
    );
    assert!(skip_at < warn_at, "{log}");
    assert!(stats.contains("\"op_skipped\": 1"), "{stats}");
    // a found OP: no warning
    let (r, err, _, stats) = run("op_ok", "* op ok\nV1 a 0 1\nR1 a 0 1k\n.tran 1u\n.end\n");
    r.unwrap_or_else(|e| panic!("op_ok: {}", e.message()));
    assert_eq!(warned(&err), 0, "{err}");
    assert!(!stats.contains("op_skipped"), "{stats}");
    std::fs::remove_dir_all(&dir).ok();
}

fn single(log: &str, name: &str) -> f64 {
    match parse_log(log).get(name) {
        Some(LogValue::Single(Some(Num::R(x)))) => *x,
        v => panic!("{name}: {v:?}\n{log}"),
    }
}

/// Must-not-degrade deck: a relaxation oscillator whose switch controls itself
/// through its hysteresis band. Regression: with the accepted state as the only "previous
/// state", the switch could never turn on (Timestep too small at the first crossing).
#[test]
fn relax_osc_crosses_the_hysteresis_band() {
    let text = include_str!("../../../tests/decks/guards/relax_osc.net");
    for mode in [Mode::Run, Mode::Check] {
        let (log, stats, _) = batch("relax_osc", text, mode);
        // closed form (relax_osc.expect.json); LTspice 17.2.4: per 9.44e-05, vmax 6.99672,
        // vmin 3.01226
        let per = single(&log, "per");
        assert!((per / 9.44497715247e-05 - 1.0).abs() < 0.02, "per {per}");
        let (vmax, vmin) = (single(&log, "vmax"), single(&log, "vmin"));
        assert!((6.95..=7.2).contains(&vmax), "vmax {vmax}");
        assert!((2.9..=3.05).contains(&vmin), "vmin {vmin}");
        assert!(stats.contains("\"g6_entries\": 0,"), "{stats}");
    }
}

/// Check mode (T0 and T1 in lockstep) on fs-testgen seed 101067 (`xtask e2e`, GEN_VERSION 1).
/// Regression: T1's exact skip reused a diode evaluation made on the predictor iteration
/// (vd from the history, not from x) on the next FLOAT iteration; T0 re-evaluates, so the
/// tiers split (14 of 1,200 generated circuits, all with diodes).
#[test]
fn check_mode_diode_skip_after_predictor() {
    let deck = "* fs-testgen seed=101067\n\
        V1 n1 0 PULSE(0 6.8e1 2.4e-4 7.2e-4 7.2e-4 2.76e-3 1.2e-2)\n\
        R1 n2 n1 2.2e4\n\
        V2 n2 n3 SIN(0 1.2e0 1.5e2 2.16e-3 0 9e1)\n\
        R2 0 n4 6.8e4\n\
        R3 0 n3 2.2e4\n\
        G1 0 n2 n1 n3 5.6e-3\n\
        D1 n1 n4 DM1\n\
        .model DM1 D(Is=3.9e-15 N=1.1e0 Rs=2.2e-1 Cjo=3.3e-12 Tt=1.8e-8 BV=1.8e2 IBV=3.9e-4)\n\
        .options method=gear\n\
        .tran 1e-1 uic\n\
        .meas tran m1 RMS V(n4) FROM=5e-2\n";
    let (log, _, _) = batch("seed101067", deck, Mode::Check);
    assert!(single(&log, "m1").is_finite(), "{log}");
}

/// Check mode on a behavioral resistor whose value depends on a pinned node. Regression: T1's
/// exact skip compared only the expression inputs (V(c), constant), but the R= stamp also uses
/// V(b) (dI/dV(c) = -I/R * dR/dV(c)), so T1 kept a stale cell (2 corpus decks).
#[test]
fn check_mode_behavioral_resistor_skip() {
    let deck = "* behavioral R skip\nV1 c 0 1\nV2 a 0 SIN(0 1 1k)\nR1 a b 1k\n\
                RB b 0 R=1k*(1+V(c))\nC1 b 0 100n\n.tran 0 2m\n.meas tran vb MAX V(b)\n";
    let (log, _, _) = batch("behav_r", deck, Mode::Check);
    // divider 2k/3k with the 667 ohm || 100 nF corner at 2.4 kHz: below 2/3 V
    let vb = single(&log, "vb");
    assert!((0.5..0.6667).contains(&vb), "{log}");
}

/// A `.meas` on a top-level node that `.save` leaves out FAILs as in LTspice 17.2.4
/// (probe tests/decks/meas/unsaved.net: `ok1` measured, `uns1`, `uns2`
/// FAIL'ed): measurements read the saved columns only.
#[test]
fn meas_on_unsaved_node_fails_as_ltspice() {
    let deck = include_str!("../../../tests/decks/meas/unsaved.net");
    let (log, _, _) = batch("meas_unsaved", deck, Mode::Run);
    let ok1 = single(&log, "ok1");
    assert!((1e-6..1.01e-6).contains(&ok1), "{log}");
    assert!(log.contains("Measurement \"uns1\" FAIL'ed"), "{log}");
    assert!(log.contains("Measurement \"uns2\" FAIL'ed"), "{log}");
}

/// G-OPPIN: a one-sided current clamp `limit(x, 0, 50u)` held engaged by a 50 nA push
/// (it sinks ~49 nA at the OP) is counted in stats.json and named in a NOTICE log line on a deck
/// with `.ic`; the same deck without `.ic` counts and logs nothing.
#[test]
fn oppin_counts_engaged_one_sided_clamp() {
    let body = "I1 0 n 50n\nR1 n 0 1G\nB1 n 0 I=limit((V(n)-1)*35m, 0, 50u)\n\
                R2 x 0 1k\nC1 x 0 1n\n.tran 0 1u\n.meas tran vn FIND V(n) AT=0.5u\n";
    for mode in [Mode::Run, Mode::Check] {
        let (log, stats, _) = batch("oppin_ic", &format!("* oppin\n{body}.ic V(x)=0\n"), mode);
        assert!(stats.contains("\"oppin_hits\": 1"), "{stats}");
        // |I| = 50n - V(n)/1G = 49 nA
        assert!(stats.contains("\"oppin_i_min_pa\": 49000"), "{stats}");
        assert!((single(&log, "vn") - 1.0).abs() < 1e-5, "{log}");
        let notice = log
            .lines()
            .filter(|l| l.starts_with("NOTICE: G-OPPIN:"))
            .count();
        assert_eq!(notice, 1, "{log}");
        assert!(
            log.contains("1 one-sided limit() current clamp(s) hold their node"),
            "{log}"
        );
        assert!(log.contains("b1 (") && log.contains("4.900e-8 A)"), "{log}");
        let (log, stats, _) = batch("oppin_noic", &format!("* oppin\n{body}"), mode);
        assert!(!stats.contains("oppin"), "{stats}");
        assert!(!log.contains("G-OPPIN"), "{log}");
        // a clamp current at or below abstol is not counted: 0.5 nA push with abstol = 1 nA
        let tiny = body.replace(
            "I1 0 n 50n\nR1 n 0 1G\n",
            "I1 0 n 0.5n\n.options abstol=1n\n",
        );
        let (_, stats, _) = batch("oppin_tiny", &format!("* oppin\n{tiny}.ic V(x)=0\n"), mode);
        assert!(!stats.contains("oppin"), "{stats}");
    }
}

/// `.options method=trap` is LTspice's modified trap: LTspice logs `method = modified trap` and
/// writes the same raw payload as without the option (fixtures meas/modtrap_rows{,_trap}).
/// Regression: the trap variant was written unsmoothed and logged as `trap` (gen_1 m1 3.4 vs
/// LTspice 25: 33 of the 100 generated LTspice-sample decks use method=trap).
#[test]
fn method_trap_is_modified_trap() {
    let a = include_str!("../../../tests/decks/meas/modtrap_rows.net");
    let b = include_str!("../../../tests/decks/meas/modtrap_rows_trap.net");
    let (la, _, ra) = batch("mt_default", a, Mode::Run);
    let (lb, _, rb) = batch("mt_trap", b, Mode::Run);
    assert!(lb.contains("method = modified trap"), "{lb}");
    assert!(la.contains("method = modified trap"), "{la}");
    let marker: Vec<u8> = "Binary:\n"
        .encode_utf16()
        .flat_map(|u| u.to_le_bytes())
        .collect();
    let payload = |r: &[u8]| {
        let at = r.windows(marker.len()).position(|w| w == marker).unwrap();
        r[at..].to_vec()
    };
    assert!(payload(&ra).len() > 1000);
    assert!(payload(&ra) == payload(&rb), "raw payloads differ");
}

/// `.meas` PARAM built-ins: every result line of LTspice's log of front/consts.net appears
/// verbatim in ours. Regression: e, k, q and stp() were unknown to `.meas`.
#[test]
fn meas_builtins_match_ltspice() {
    let text = include_str!("../../../tests/decks/front/consts.net");
    let (log, _, _) = batch("consts", text, Mode::Run);
    let lt = decode_log(include_bytes!(
        "../../../tests/fixtures/ltspice/front/consts.log"
    ));
    let mut n = 0;
    for l in lt
        .lines()
        .filter(|l| l.starts_with('c') && l.contains(": "))
    {
        if l.starts_with("Circuit:") {
            continue;
        }
        n += 1;
        assert!(log.lines().any(|o| o == l), "missing {l:?}\n{log}");
    }
    assert!(n >= 15, "{n}");
}

/// Device currents in the default output (no `.save`): LTspice writes I(R1), I(D1), ... for
/// every top-level device and `.meas` uses them (fs-dev `Group::current_probes`/`currents`,
/// linear capacitors from the core's charge state).
#[test]
fn device_currents_in_default_output() {
    let deck = "* currents\nV1 a 0 2\nR1 a b 1k\nD1 b 0 DX\nC1 b 0 1n\n\
                .model DX D(Is=1e-14)\n.tran 0 10u\n\
                .meas tran ir FIND I(R1) AT 10u\n.meas tran id FIND I(D1) AT 10u\n\
                .meas tran ic FIND I(C1) AT 10u\n";
    let (log, _, _) = batch("currents", deck, Mode::Run);
    let (ir, id, ic) = (single(&log, "ir"), single(&log, "id"), single(&log, "ic"));
    // (2 - Vd)/1k with Vd ~ 0.6..0.75 V; the capacitor carries nothing at steady state
    assert!((1.2e-3..1.45e-3).contains(&ir), "{log}");
    assert!((ir - id).abs() <= 1e-6 * ir, "{log}");
    assert!(ic.abs() < 1e-9, "{log}");
}

/// `.step` lines like LTspice's (card order, 15 significant digits): gate harnesses match
/// stepped results by these values. Regression: 6 digits and reversed order made 451 of 616
/// step_rules results unmatched against the LTspice fixture.
#[test]
fn step_lines_match_ltspice() {
    let text = include_str!("../../../tests/decks/front/step_rules.net");
    let (log, _, _) = batch("step_rules", text, Mode::Run);
    let lt = decode_log(include_bytes!(
        "../../../tests/fixtures/ltspice/front/step_rules.log"
    ));
    let steps = |t: &str| -> Vec<String> {
        t.lines()
            .filter(|l| l.starts_with(".step "))
            .map(|l| l.trim().to_string())
            .collect()
    };
    let (ours, theirs) = (steps(&log), steps(&lt));
    assert_eq!(ours.len(), theirs.len());
    // names and order exact; values to 1e-13, and every line identical: LTspice's `.step oct`
    // points are a running product (s=1.41421356237309, not the correctly rounded
    // 1.4142135623731; fs-front step.rs, probes tests/decks/front/step_oct_*)
    let split = |l: &str| -> Vec<(String, f64)> {
        l.split_whitespace()
            .skip(1)
            .map(|kv| {
                let (k, v) = kv.split_once('=').unwrap();
                (k.to_string(), v.parse().unwrap())
            })
            .collect()
    };
    for (a, b) in ours.iter().zip(&theirs) {
        let (x, y) = (split(a), split(b));
        assert_eq!(x.len(), y.len(), "{a} vs {b}");
        for ((n1, v1), (n2, v2)) in x.iter().zip(&y) {
            assert_eq!(n1, n2, "{a} vs {b}");
            assert!((v1 - v2).abs() <= 1e-13 * v2.abs(), "{a} vs {b}");
        }
    }
    let exact = ours.iter().zip(&theirs).filter(|(a, b)| a == b).count();
    assert_eq!(exact, 616, "{exact} of 616 lines identical");
}

/// `--stats` writes `deck.stats.json`; `numdgt > 6` switches the raw file (and `.meas`) to
/// double like LTspice.
#[test]
fn stats_json_and_numdgt() {
    let deck = "* rc\nV1 in 0 PULSE(0 1 0 1u 1u 1m 2m)\nR1 in out 1k\nC1 out 0 1u\n\
                .tran 0 1m\n.meas tran vend FIND V(out) AT 1m\n";
    let (_, stats, raw) = batch("rc_stats", deck, Mode::Run);
    let pts: u64 = stats
        .split("\"points\": ")
        .nth(1)
        .and_then(|s| s.split(',').next())
        .and_then(|s| s.trim().parse().ok())
        .unwrap();
    assert!(pts > 10, "{stats}");
    assert!(stats.contains("\"nsteps\": 1,") && stats.contains("\"loads\": "));
    assert!(!fs_out::raw::read_raw(&raw).unwrap().header.double);
    let dbl = deck.replace(".tran", ".options numdgt=15\n.tran");
    let (_, _, raw) = batch("rc_numdgt", &dbl, Mode::Run);
    assert!(fs_out::raw::read_raw(&raw).unwrap().header.double);
}

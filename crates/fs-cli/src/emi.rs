//! `fastspice emi`: the emulated EMI receiver (crate fs-emi) on the transient of a `.raw` file
//! Post-processing only: it reads a raw written by fastspice or LTspice and never
//! simulates. Native and wasm32 (the web worker runs the same code through the CLI).
//!
//! ```text
//! fastspice emi run.raw V(lisn_l) V(lisn_n) [--lisn L,N] [--from T] [--to T] [--det qp,avg]
//!               [--limits cispr32b|cispr32a|iec61000-6-3-lf|none] [--band auto|A,B,C,D]
//!               [--scan-step HZ] [--period T | --every T]
//!               [--rows N] [--steps I,J,...] [--json | --csv] [--scan] [--fail-on-limit]
//! ```

use crate::cli::{Comp, Help, Pos, RAW_GLOB, Section, flag, opt as copt};
use crate::emc::tests::emission::own_file;
use crate::pool::JobsSpec;
use fs_emi::analyze::{Measurement, Skip, Verdict, eng_fmt as eng};
use fs_emi::{Band, Detectors, LimitClass, Options, QpModel, cm_dm, limits, measure};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

/// Exit code of a limit FAIL with `--fail-on-limit`.
pub const EXIT_FAIL: i32 = 7;
/// Exit code of an INCOMPLETE verdict (part of the limit range not measured or not resolved by
/// the time step) with `--fail-on-limit`.
pub const EXIT_INCOMPLETE: i32 = 8;
/// Largest `--jobs N`.
const MAX_JOBS: usize = 1024;

/// `fastspice emi --help` (the table the help, completions and hints come from).
pub static HELP: Help = Help {
    name: "emi",
    summary: "EMI receiver on a .raw: CISPR 16 scan, limits, verdict",
    usage: &["emi RUN.raw TRACE... [OPTIONS]"],
    about: "Emulated CISPR 16-1-1 EMI receiver on the transient of a .raw (fastspice or \
                LTspice): pre-scan, final-measurement table (the worst points, each re-tuned \
                to its local maximum like a receiver's final measurement) and a verdict \
                against conducted mains-port limits (default CISPR 32 / EN 55032 Class B). \
                Post-processing only; the deck needs no extra command.\n\n\
                TRACE is a trace of the raw, e.g. V(lisn_l): the 50 ohm measuring port of a \
                LISN reads in dBuV and gets the limits; a current reads in dBuA (no limits).",
    positionals: &[
        Pos {
            name: "raw",
            comp: Comp::Glob(RAW_GLOB),
            rest: false,
        },
        Pos {
            name: "trace",
            comp: Comp::Free,
            rest: true,
        },
    ],
    sections: &[
        Section {
            title: "Measurement",
            opts: &[
                copt(
                    "--lisn",
                    "L,N",
                    Comp::Free,
                    "Also the common mode (L + N) / 2 and differential mode (L - N) / 2 \
                         of the LISN pair (readings only; the limits apply to the lines). L \
                         and N are measured too.",
                ),
                copt(
                    "--from",
                    "T",
                    Comp::Free,
                    "Start of the analysis window in s (SPICE suffixes, e.g. 0.5m). \
                         Default: the whole run (the intersection of all .step runs); the \
                         window is treated as one period of a repeating signal.",
                ),
                copt("--to", "T", Comp::Free, "End of the analysis window in s."),
                copt(
                    "--period",
                    "T",
                    Comp::Free,
                    "The signal repeats after T s: the window is cut (at its start) to a whole \
                         number of periods and its ends are not faded. Without it the first and \
                         last 50 us (at most 5 %) are faded, and what lies there can only make \
                         the verdict INCOMPLETE.",
                ),
                copt(
                    "--every",
                    "T",
                    Comp::Free,
                    "What the window holds (one burst, one load step and its way back) comes only \
                         every T s, longer than the window. Until the next one the signal goes on \
                         as in the last quarter of the window; when the window shows no rest, there \
                         is no PASS. Not with --period.",
                ),
                copt(
                    "--det",
                    "LIST",
                    Comp::Values(&["qp,avg", "pk", "qp", "avg", "pk,qp,avg"]),
                    "Detectors, a comma list of pk, qp, avg. Default: qp,avg (the table \
                         uses QP and AVG).",
                ),
                copt(
                    "--qp-model",
                    "MODEL",
                    Comp::Values(&["diode", "exponential"]),
                    "How the quasi-peak detector charges: diode (default) meets the pulse \
                         response of CISPR 16-1-1 in all bands; exponential is the detector up \
                         to version 1.1.0, which reads pulse trains up to 0.6 dB higher (100 Hz \
                         to 1 kHz) or 0.2 dB lower (1 Hz).",
                ),
                copt(
                    "--limits",
                    "CLASS",
                    Comp::Values(&["cispr32b", "cispr32a", "iec61000-6-3-lf", "none"]),
                    "cispr32b (default) or cispr32a: CISPR 32 / EN 55032, 150 kHz - 30 \
                         MHz, QP and AVG; iec61000-6-3-lf: IEC 61000-6-3:2026 Table 4, 9-150 \
                         kHz, QP only (no AVG limit: the AVG verdict is N/A), band A; or none. \
                         More (CISPR 11, 14-1, 15, 32, IEC 61000-6-3; other ports, currents) are \
                         listed by --limits help. A name with a dot is a file with your own \
                         limits.",
                ),
                copt(
                    "--band",
                    "auto|LIST",
                    Comp::Values(&["auto", "A", "B", "C", "D", "A,B"]),
                    "auto (default: B, plus A when the window is >= 25 ms; A only for \
                         iec61000-6-3-lf) or a list of A (9-150 kHz, 200 Hz RBW), B (0.15-30 \
                         MHz, 9 kHz), C (30-300 MHz, 120 kHz), D (0.3-1 GHz).",
                ),
                copt(
                    "--scan-step",
                    "HZ",
                    Comp::Free,
                    "Pre-scan step in Hz. Default: RBW / 2 per band.",
                ),
                copt(
                    "--steps",
                    "LIST",
                    Comp::Free,
                    "The .step runs to measure, a 1-based comma list. Default: all.",
                ),
            ],
        },
        Section {
            title: "Output",
            opts: &[
                copt(
                    "--rows",
                    "N",
                    Comp::Free,
                    "Rows of the final table per line and run. Default: 6.",
                ),
                flag(
                    "--json",
                    "Machine-readable JSON on stdout (default: a table).",
                ),
                flag("--csv", "Machine-readable CSV on stdout."),
                flag(
                    "--scan",
                    "Include the full pre-scan (every frequency and detector) in the JSON \
                         or CSV.",
                ),
                flag(
                    "--fail-on-limit",
                    "Exit 7 when a line FAILs the limits, 8 when the verdict is \
                         INCOMPLETE (part of the limit range not measured or not resolved by \
                         the time step; never reported as PASS).",
                ),
                copt(
                    "-j, --jobs",
                    "N|auto|max",
                    Comp::Values(&["auto", "max"]),
                    "Receiver threads: N, auto (default: one per performance core) or \
                         max; the output is identical for every value.",
                ),
            ],
        },
    ],
    examples: &[
        (
            "emi psu.raw V(lisn_l) V(lisn_n) --lisn V(lisn_l),V(lisn_n)",
            "Both lines plus common and differential mode",
        ),
        (
            "emi psu.raw V(lisn_l) --limits cispr32a --json",
            "Class A limits, JSON output",
        ),
    ],
    exit_codes: &[
        ("0", "ok (a FAIL verdict too, unless --fail-on-limit)"),
        ("2", "usage error"),
        ("4", "I/O error (raw missing or unreadable)"),
        ("7", "--fail-on-limit: a line FAILs the limits"),
        ("8", "--fail-on-limit: the verdict is INCOMPLETE"),
    ],
    hidden: false,
    extends: None,
};

#[derive(Debug)]
struct Args {
    raw: PathBuf,
    traces: Vec<String>,
    lisn: Option<(String, String)>,
    from: Option<f64>,
    to: Option<f64>,
    period: Option<f64>,
    opts: Options,
    steps: Option<Vec<usize>>,
    format: Format,
    scan: bool,
    fail_on_limit: bool,
    jobs: JobsSpec,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Format {
    Text,
    Json,
    Csv,
}

pub(crate) fn usage(m: impl Into<String>) -> (i32, String) {
    (2, m.into())
}

pub(crate) fn num(s: &str, what: &str) -> Result<f64, (i32, String)> {
    let v = s
        .strip_prefix('+')
        .unwrap_or(s)
        .parse::<f64>()
        .ok()
        .or_else(|| fs_out::si::si_value(s));
    match v {
        Some(v) if v.is_finite() && v >= 0.0 => Ok(v),
        _ => Err(usage(format!("{what}: not a number >= 0: {s}"))),
    }
}

fn parse(args: &[String]) -> Result<Option<Args>, (i32, String)> {
    let mut raw = None;
    let mut traces = vec![];
    let mut a = Args {
        raw: PathBuf::new(),
        traces: vec![],
        lisn: None,
        from: None,
        to: None,
        period: None,
        opts: Options::default(),
        steps: None,
        format: Format::Text,
        scan: false,
        fail_on_limit: false,
        jobs: JobsSpec::Auto,
    };
    let mut it = args.iter();
    while let Some(s) = it.next() {
        let mut val = |name: &str| {
            it.next()
                .cloned()
                .ok_or_else(|| usage(format!("{name} needs a value")))
        };
        match s.as_str() {
            "-h" | "--help" => return Ok(None),
            "--lisn" => {
                let v = val("--lisn")?;
                let Some((l, n)) = v.split_once(',') else {
                    return Err(usage("--lisn needs L,N (two trace names)"));
                };
                a.lisn = Some((l.trim().to_string(), n.trim().to_string()));
            }
            "--from" => a.from = Some(num(&val("--from")?, "--from")?),
            "--to" => a.to = Some(num(&val("--to")?, "--to")?),
            "--period" => {
                let v = num(&val("--period")?, "--period")?;
                if v <= 0.0 {
                    return Err(usage("--period must be > 0"));
                }
                a.period = Some(v);
            }
            "--every" => {
                let v = num(&val("--every")?, "--every")?;
                if v <= 0.0 {
                    return Err(usage("--every must be > 0"));
                }
                a.opts.every = Some(v);
            }
            "--det" => {
                let v = val("--det")?;
                a.opts.det = Detectors::parse(&v)
                    .ok_or_else(|| usage(format!("--det: a comma list of pk, qp, avg: {v}")))?;
            }
            "--qp-model" => {
                a.opts.qp_model = match val("--qp-model")?.as_str() {
                    "diode" => QpModel::Diode,
                    "exponential" => QpModel::Exponential,
                    v => return Err(usage(format!("--qp-model: diode or exponential: {v}"))),
                };
            }
            "--limits" => {
                let v = val("--limits")?;
                a.opts.limits = if v.eq_ignore_ascii_case("none") {
                    None
                } else {
                    Some(match (LimitClass::parse(&v), own_file(Path::new(""), &v)) {
                        (Some(c), _) => c,
                        (None, Some(f)) => own_limits(&f, false).map_err(usage)?,
                        _ => return Err(usage(no_limits(&v))),
                    })
                };
            }
            "--band" => {
                let v = val("--band")?;
                a.opts.bands = if v.eq_ignore_ascii_case("auto") {
                    None
                } else {
                    let mut b = vec![];
                    for w in v.split(',').map(str::trim) {
                        let mut c = w.chars();
                        let band = match (c.next(), c.next()) {
                            (Some(ch), None) => Band::by_id(ch),
                            _ => None,
                        };
                        let band = band.ok_or_else(|| {
                            usage(format!("--band: auto or a list of A, B, C, D: {v}"))
                        })?;
                        if !b.iter().any(|x: &Band| x.id == band.id) {
                            b.push(band);
                        }
                    }
                    b.sort_by(|x, y| x.f0.partial_cmp(&y.f0).unwrap_or(std::cmp::Ordering::Equal));
                    Some(b)
                };
            }
            "--scan-step" => {
                let v = num(&val("--scan-step")?, "--scan-step")?;
                if v <= 0.0 {
                    return Err(usage("--scan-step must be > 0"));
                }
                a.opts.step = Some(v);
            }
            "--rows" => {
                let v = val("--rows")?;
                a.opts.rows = v
                    .parse()
                    .ok()
                    .filter(|&n: &usize| (1..=1000).contains(&n))
                    .ok_or_else(|| usage(format!("--rows: 1 to 1000: {v}")))?;
            }
            "--steps" => {
                let v = val("--steps")?;
                let mut l = vec![];
                for w in v.split(',').map(str::trim) {
                    let n: usize = w
                        .parse()
                        .ok()
                        .filter(|&n| n >= 1)
                        .ok_or_else(|| usage(format!("--steps: 1-based run numbers: {v}")))?;
                    l.push(n);
                }
                a.steps = Some(l);
            }
            "--json" => a.format = Format::Json,
            "--csv" => a.format = Format::Csv,
            "--scan" => a.scan = true,
            "--fail-on-limit" => a.fail_on_limit = true,
            "--jobs" | "-j" => {
                let v = val("--jobs")?;
                a.jobs = JobsSpec::parse(&v, MAX_JOBS)
                    .ok_or_else(|| usage(format!("--jobs: 1 to {MAX_JOBS}, auto or max: {v}")))?;
            }
            o if o.starts_with("--") => {
                return Err(usage(crate::cli::unknown_option(o, HELP.flags())));
            }
            p => {
                if raw.is_none() {
                    raw = Some(PathBuf::from(p));
                } else {
                    traces.push(p.to_string());
                }
            }
        }
    }
    a.raw = raw.ok_or_else(|| usage("no .raw file given"))?;
    if let Some((l, n)) = &a.lisn {
        for t in [l, n] {
            if !traces.iter().any(|x| x.eq_ignore_ascii_case(t)) {
                traces.push(t.clone());
            }
        }
    }
    if a.opts.every.is_some() {
        if a.period.is_some() {
            return Err(usage(
                "--every and --period do not go together: --period is for a window that is as long \
                 as the time after which everything repeats, --every for a shorter one",
            ));
        }
        if a.opts.qp_model != QpModel::Diode {
            return Err(usage("--every needs --qp-model diode"));
        }
    }
    if traces.is_empty() {
        return Err(usage(
            "emi: no trace given (e.g. V(lisn_l)); --lisn L,N also works",
        ));
    }
    if let (Some(f), Some(t)) = (a.from, a.to) {
        if t <= f {
            return Err(usage("--to must be after --from"));
        }
    }
    a.traces = traces;
    Ok(Some(a))
}

/// The limits of the user in `file`; `ask` as in [`limits::own`].
pub(crate) fn own_limits(file: &Path, ask: bool) -> Result<LimitClass, String> {
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    let text =
        std::fs::read_to_string(file).map_err(|e| format!("limits {}: {e}", file.display()))?;
    let rows = text.trim_start_matches('\u{feff}').lines();
    limits::own(&name, rows, crate::study_file::number_text, ask)
}

/// Why there is no `--limits V` here.
fn no_limits(v: &str) -> String {
    if let Some(m) = limits::missing(v) {
        return format!("--limits {v}: {m}");
    }
    if let Some(t) = limits::find(v) {
        return format!(
            "--limits {v}: a {} in {} is not read from one trace; 'fastspice emc' has tests for it",
            t.quantity.name(),
            t.quantity.unit()
        );
    }
    let more: Vec<&str> = (limits::all())
        .filter(|t| LimitClass::parse(t.id).is_some())
        .map(|t| t.id)
        .collect();
    format!(
        "--limits: cispr32b, cispr32a, iec61000-6-3-lf or none: {v}\nmore limits: {}",
        more.join(", ")
    )
}

struct Line {
    name: String,
    unit: &'static str,
    limited: bool,
    m: Measurement,
}

struct Run {
    index: usize,
    label: Option<String>,
    lines: Vec<Line>,
}

pub(crate) fn unit_of(ty: &str) -> (&'static str, bool) {
    if ty == "voltage" {
        ("dBuV", true)
    } else if ty.contains("current") {
        ("dBuA", false)
    } else {
        ("dBu", false)
    }
}

/// Run `fastspice emi ARGS` (the arguments after `emi`): writes stdout / stderr, returns the
/// exit code.
pub fn main(args: &[String]) -> i32 {
    let mut out = String::new();
    let mut err = String::new();
    let code = run(args, &mut out, &mut err);
    print!("{out}");
    crate::cli::eprint(&err);
    code
}

/// [`main`] with the outputs as strings (tests, embedding).
pub fn run(args: &[String], out: &mut String, err: &mut String) -> i32 {
    let mut a = match parse(args) {
        Ok(Some(a)) => a,
        Ok(None) => {
            out.push_str(&HELP.render(crate::cli::help_width()));
            return 0;
        }
        Err((code, m)) => {
            err.push_str(&crate::cli::usage_error("emi", &m));
            return code;
        }
    };
    let bytes = match std::fs::read(&a.raw) {
        Ok(b) => b,
        Err(e) => {
            let _ = writeln!(err, "fastspice emi: {}: {e}", a.raw.display());
            return 4;
        }
    };
    let rf = match fs_out::raw::read_raw(&bytes) {
        Ok(r) => r,
        Err(e) => {
            let _ = writeln!(err, "fastspice emi: {}: {e}", a.raw.display());
            return 4;
        }
    };
    let plots: Vec<&fs_out::Plot> = rf
        .plots
        .iter()
        .filter(|p| p.kind == fs_out::AnalysisKind::Tran && !p.is_complex() && p.npoints() > 1)
        .collect();
    if plots.is_empty() {
        let _ = writeln!(
            err,
            "fastspice emi: {}: no transient in the raw (the receiver needs a .tran)",
            a.raw.display()
        );
        return 4;
    }
    // trace columns, case-insensitive; unit from the raw's variable type
    let mut cols = vec![];
    for t in &a.traces {
        let Some(i) = plots[0]
            .names
            .iter()
            .position(|n| n.eq_ignore_ascii_case(t))
        else {
            let names: Vec<&str> = plots[0].names.iter().skip(1).map(String::as_str).collect();
            let _ = writeln!(
                err,
                "fastspice emi: no trace {t} in {} (traces: {})",
                a.raw.display(),
                names.join(" ")
            );
            return 2;
        };
        let ty = rf.header.vars.get(i).map_or("", |v| v.1.as_str());
        cols.push((plots[0].names[i].clone(), i, unit_of(ty)));
    }
    // the limits of a table are for voltages or for currents
    if let Some(c @ LimitClass::Table(_)) = a.opts.limits {
        for x in &mut cols {
            x.2.1 = x.2.0 == c.unit();
        }
        if !cols.iter().any(|x| x.2.1) {
            let _ = writeln!(
                err,
                "fastspice emi: --limits {}: they are in {}, and no trace is",
                c.id(),
                c.unit()
            );
            return 2;
        }
    }
    // window: the given range clamped to every run (as the web view)
    let mut lo = a.from.unwrap_or(f64::NEG_INFINITY);
    let mut hi = a.to.unwrap_or(f64::INFINITY);
    for p in &plots {
        let x = p.x();
        if x[0] > lo {
            lo = x[0];
        }
        if x[x.len() - 1] < hi {
            hi = x[x.len() - 1];
        }
    }
    if hi <= lo || hi.is_nan() || lo.is_nan() {
        let _ = writeln!(
            err,
            "fastspice emi: empty window (check --from / --to against the run)"
        );
        return 2;
    }
    if let Some(t) = a.opts.every.filter(|t| *t <= hi - lo) {
        let _ = writeln!(
            err,
            "fastspice emi: --every {} is not longer than the window of {}: use --period",
            eng(t, "s"),
            eng(hi - lo, "s")
        );
        return 2;
    }
    if let Some(t) = a.period {
        // whole periods up to the end, where the run is settled best
        let n = ((hi - lo) / t * (1.0 + 1e-6)).floor();
        if n < 1.0 {
            let _ = writeln!(
                err,
                "fastspice emi: the window {} is shorter than one --period of {}",
                eng(hi - lo, "s"),
                eng(t, "s")
            );
            return 2;
        }
        a.opts.periods = Some(n as usize);
        let from = hi - n * t;
        // the same window, but for rounding
        if from > lo + 1e-6 * t {
            lo = from;
        }
    }
    let selected = match crate::rawsel::select_steps(a.steps.as_deref(), plots.len()) {
        Ok(s) => s,
        Err(m) => {
            let _ = writeln!(err, "fastspice emi: {m}");
            return 2;
        }
    };
    let labels = crate::rawsel::labels_if_stepped(&a.raw, plots.len());
    let real = |p: &fs_out::Plot, i: usize| -> Vec<f64> {
        match &p.cols[i] {
            fs_out::Column::Real(v) => v.clone(),
            fs_out::Column::Complex(v) => v.iter().map(|z| z.re).collect(),
        }
    };
    // every (run, line) is one measurement; they run side by side (`measure_all`)
    struct Pending {
        name: String,
        unit: &'static str,
        limited: bool,
        y: Vec<f64>,
    }
    let mut pending: Vec<(usize, Vec<Pending>)> = vec![];
    for &si in &selected {
        let p = plots[si];
        let mut lines: Vec<Pending> = cols
            .iter()
            .map(|(name, i, (unit, limited))| Pending {
                name: name.clone(),
                unit,
                limited: *limited,
                y: real(p, *i),
            })
            .collect();
        if let Some((l, n)) = &a.lisn {
            let pos = |t: &str| cols.iter().position(|c| c.0.eq_ignore_ascii_case(t));
            if let (Some(li), Some(ni)) = (pos(l), pos(n)) {
                let (cm, dm) = cm_dm(&lines[li].y, &lines[ni].y);
                let unit = cols[li].2.0;
                for (nm, y) in [("CM", cm), ("DM", dm)] {
                    lines.push(Pending {
                        name: nm.to_string(),
                        unit,
                        limited: false,
                        y,
                    });
                }
            }
        }
        pending.push((si, lines));
    }
    let tasks: Vec<Task> = pending
        .iter()
        .flat_map(|(si, lines)| {
            let x = plots[*si].x();
            lines.iter().map(move |l| Task {
                x,
                y: &l.y,
                limited: l.limited,
            })
        })
        .collect();
    let workers = crate::pool::profile(a.jobs).workers.max(1);
    let mut measured = measure_all(&tasks, lo, hi, &a.opts, workers).into_iter();
    drop(tasks);
    let mut runs = vec![];
    for (si, lines) in pending {
        let lines = lines
            .into_iter()
            .map(|l| Line {
                name: l.name,
                unit: l.unit,
                limited: l.limited && a.opts.limits.is_some(),
                m: measured.next().expect("one measurement per line"),
            })
            .collect();
        runs.push(Run {
            index: si + 1,
            label: labels.as_ref().map(|l| l[si].clone()),
            lines,
        });
    }
    let verdict = runs
        .iter()
        .flat_map(|r| r.lines.iter())
        .filter_map(|l| l.m.verdict)
        .reduce(Verdict::worse);
    match a.format {
        Format::Text => text(&a, &runs, (lo, hi), verdict, out),
        Format::Json => json(&a, &runs, (lo, hi), verdict, out),
        Format::Csv => csv(&a, &runs, out),
    }
    // the notices also go to stderr (loud, whatever the format)
    let mut seen = std::collections::BTreeSet::new();
    for r in &runs {
        for l in &r.lines {
            for n in &l.m.notices {
                if seen.insert(n.clone()) {
                    let _ = writeln!(err, "fastspice emi: {n}");
                }
            }
        }
    }
    match (a.fail_on_limit, verdict) {
        (true, Some(Verdict::Fail)) => EXIT_FAIL,
        (true, Some(Verdict::Incomplete)) => EXIT_INCOMPLETE,
        _ => 0,
    }
}

/// One receiver measurement of the CLI: a trace of one run.
struct Task<'a> {
    x: &'a [f64],
    y: &'a [f64],
    limited: bool,
}

/// `measure` of every task, in task order, on up to `workers` threads ([`par_map`]); threads
/// left over split each pre-scan (`Options::threads`). Every measurement depends only on its
/// own task, so the result is the same for every `workers`.
fn measure_all(tasks: &[Task], lo: f64, hi: f64, o: &Options, workers: usize) -> Vec<Measurement> {
    let outer = workers.clamp(1, tasks.len().max(1));
    let mut o = o.clone();
    o.threads = (workers / outer).max(1);
    par_map(tasks, outer, |t| measure(t.x, t.y, lo, hi, &o, t.limited))
}

/// `f` of every item, in item order, on up to `workers` threads (`emi` and `fft`): the items
/// are shared out one at a time and the calling thread works too, so a thread that cannot be
/// started (wasm without threads) only costs speed. The result does not depend on `workers`
/// as long as `f` depends only on its item.
pub(crate) fn par_map<T: Sync, R: Send>(
    items: &[T],
    workers: usize,
    f: impl Fn(&T) -> R + Sync,
) -> Vec<R> {
    let workers = workers.clamp(1, items.len().max(1));
    if workers == 1 {
        return items.iter().map(f).collect();
    }
    let next = AtomicUsize::new(0);
    let f = &f;
    let work = || {
        let mut done = vec![];
        loop {
            let i = next.fetch_add(1, Ordering::Relaxed);
            let Some(t) = items.get(i) else { break };
            done.push((i, f(t)));
        }
        done
    };
    let mut slots: Vec<Option<R>> = items.iter().map(|_| None).collect();
    std::thread::scope(|sc| {
        let helpers: Vec<_> = (1..workers)
            .filter_map(|_| std::thread::Builder::new().spawn_scoped(sc, work).ok())
            .collect();
        let mut put = |v: Vec<(usize, R)>| {
            for (i, r) in v {
                slots[i] = Some(r);
            }
        };
        put(work());
        for h in helpers {
            match h.join() {
                Ok(v) => put(v),
                Err(p) => std::panic::resume_unwind(p),
            }
        }
    });
    slots
        .into_iter()
        .map(|r| r.expect("every item is done"))
        .collect()
}

fn det_names(d: &Detectors) -> Vec<&'static str> {
    let mut v = vec![];
    if d.pk {
        v.push("pk");
    }
    if d.qp {
        v.push("qp");
    }
    if d.av {
        v.push("avg");
    }
    v
}

fn run_name(r: &Run) -> String {
    match &r.label {
        Some(l) => format!("step {} ({l})", r.index),
        None => format!("step {}", r.index),
    }
}

fn opt(v: Option<f64>, w: usize) -> String {
    match v {
        Some(x) if x.is_finite() => format!("{x:>w$.2}"),
        _ => format!("{:>w$}", "-"),
    }
}

/// The limit class of a limited line when that class has no AVG limit (its AVG verdict is
/// "N/A": AVG readings are reported but never judged, so never a PASS by absence).
fn no_avg_limit(a: &Args, l: &Line) -> Option<LimitClass> {
    a.opts.limits.filter(|c| l.limited && !c.has_avg())
}

fn text(a: &Args, runs: &[Run], win: (f64, f64), verdict: Option<Verdict>, out: &mut String) {
    let bands: Vec<String> = runs
        .first()
        .and_then(|r| r.lines.first())
        .map(|l| l.m.scans.iter().map(|s| s.band.id.to_string()).collect())
        .unwrap_or_default();
    let _ = writeln!(
        out,
        "EMI receiver (CISPR 16-1-1 emulation): {}, window {} to {} ({}{}), {}, detectors {}, bands {}",
        a.raw.display(),
        eng(win.0, "s"),
        eng(win.1, "s"),
        match a.opts.every {
            Some(t) => format!("comes every {}", eng(t, "s")),
            None => "treated as repeating".into(),
        },
        match a.period {
            Some(t) => format!(", {:.0} periods of {}", (win.1 - win.0) / t, eng(t, "s")),
            None => format!(
                ", {} at each end faded",
                eng(fs_emi::record::Record::fade(win.1 - win.0), "s")
            ),
        },
        a.opts.limits.map_or("no limits", |c| c.label()),
        det_names(&a.opts.det).join(","),
        if bands.is_empty() {
            "none".to_string()
        } else {
            bands.join(",")
        }
    );
    if let Some(t) = a.opts.every {
        let _ = writeln!(out, "{}", fs_emi::rare::note(t));
    }
    for r in runs {
        for l in &r.lines {
            let m = &l.m;
            let res = &m.resolution;
            let _ = writeln!(
                out,
                "\n{}  {}  [{}]{}",
                run_name(r),
                l.name,
                l.unit,
                m.verdict
                    .map_or(String::new(), |v| format!("  verdict {}", v.as_str()))
            );
            let _ = writeln!(
                out,
                "  time step: largest {} in the window, resolved up to {}",
                eng(res.max_step, "s"),
                eng(res.f_resolved, "Hz")
            );
            for (b, why) in &m.skipped {
                let _ = writeln!(
                    out,
                    "  band {} not scanned ({})",
                    b.id,
                    match why {
                        Skip::WindowTooShort => "window too short",
                        Skip::WindowTooLong => "window too long",
                    }
                );
            }
            for (m, name) in [(Some(m), "QP"), (m.peaks.as_deref(), "PK")] {
                let Some(m) = m.filter(|m| !m.rows.is_empty()) else {
                    continue;
                };
                let _ = writeln!(
                    out,
                    "  {:>12}  {:>7} {:>7} {:>7}  {:>7} {:>7} {:>7}  result",
                    "f [MHz]", name, "limit", "margin", "AVG", "limit", "margin"
                );
                for row in &m.rows {
                    let f = &row.row;
                    let _ = writeln!(
                        out,
                        "  {:>12.5}  {} {} {}  {} {} {}  {}{}",
                        f.f / 1e6,
                        opt(f.qp, 7),
                        opt(Some(f.qp_limit), 7),
                        opt(f.qp_margin, 7),
                        opt(f.av, 7),
                        opt(f.av_limit, 7),
                        opt(f.av_margin, 7),
                        if f.pass { "pass" } else { "FAIL" },
                        if row.resolved { "" } else { " (unresolved)" }
                    );
                }
            }
            for w in m.worst.iter().chain(m.peaks.iter().flat_map(|p| &p.worst)) {
                let _ = writeln!(
                    out,
                    "  pre-scan worst {} margin {:.2} dB at {}",
                    w.det,
                    w.margin,
                    eng(w.f, "Hz")
                );
            }
            if let Some(c) = no_avg_limit(a, l) {
                let rest = match (c.has_first(), c.peaks()) {
                    (true, Some(_)) => "QP and peak",
                    (true, None) => "QP",
                    _ => "peak",
                };
                let _ = writeln!(
                    out,
                    "  AVG verdict: N/A ({} has no AVG limit; the verdict is {rest} only)",
                    c.label()
                );
            }
            if !l.limited {
                // readings only: the maximum per detector
                for s in &m.scans {
                    for (d, v) in [("PK", &s.pk), ("QP", &s.qp), ("AVG", &s.av)] {
                        let Some(v) = v else { continue };
                        let mut best: Option<(f64, f64)> = None;
                        for (&f, &x) in s.freq.iter().zip(v) {
                            if best.is_none_or(|b| x > b.0) {
                                best = Some((x, f));
                            }
                        }
                        if let Some((x, f)) = best {
                            let _ = writeln!(
                                out,
                                "  band {} max {d} {x:.2} {} at {}",
                                s.band.id,
                                l.unit,
                                eng(f, "Hz")
                            );
                        }
                    }
                }
            }
            for n in &m.notices {
                let _ = writeln!(out, "  NOTE {n}");
            }
        }
    }
    if let Some(v) = verdict {
        let _ = writeln!(out, "\nverdict: {}", v.as_str());
    }
}

pub(crate) fn jn(v: f64) -> String {
    if v.is_finite() {
        format!("{v:?}")
    } else {
        "null".into()
    }
}

fn jo(v: Option<f64>) -> String {
    v.map_or("null".into(), jn)
}

pub(crate) fn js(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            c if (c as u32) < 0x20 => {
                let _ = write!(o, "\\u{:04x}", c as u32);
            }
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

fn jarr(v: &[f64]) -> String {
    let parts: Vec<String> = v.iter().map(|&x| jn(x)).collect();
    format!("[{}]", parts.join(","))
}

fn json(a: &Args, runs: &[Run], win: (f64, f64), verdict: Option<Verdict>, out: &mut String) {
    let dets: Vec<String> = det_names(&a.opts.det).iter().map(|d| js(d)).collect();
    let _ = write!(
        out,
        "{{\"format\":\"fastspice-emi-1\",\"raw\":{},\"window\":[{},{}],\"period\":{}{},\"faded\":{},\"limits\":{},\"detectors\":[{}],\"verdict\":{},\"runs\":[",
        js(&a.raw.display().to_string()),
        jn(win.0),
        jn(win.1),
        jo(a.period),
        (a.opts.every).map_or(String::new(), |t| format!(",\"every\":{}", jn(t))),
        jn(if a.period.is_some() {
            0.0
        } else {
            fs_emi::record::Record::fade(win.1 - win.0)
        }),
        a.opts.limits.map_or("null".into(), |c| js(c.id())),
        dets.join(","),
        verdict.map_or("null".into(), |v| js(v.as_str()))
    );
    for (ri, r) in runs.iter().enumerate() {
        if ri > 0 {
            out.push(',');
        }
        let _ = write!(
            out,
            "{{\"step\":{},\"label\":{},\"lines\":[",
            r.index,
            r.label.as_deref().map_or("null".into(), js)
        );
        for (li, l) in r.lines.iter().enumerate() {
            if li > 0 {
                out.push(',');
            }
            let m = &l.m;
            let res = &m.resolution;
            let bands: Vec<String> = m.scans.iter().map(|s| js(&s.band.id.to_string())).collect();
            let skipped: Vec<String> = m
                .skipped
                .iter()
                .map(|(b, w)| {
                    format!(
                        "{{\"band\":{},\"reason\":{}}}",
                        js(&b.id.to_string()),
                        js(match w {
                            Skip::WindowTooShort => "window too short",
                            Skip::WindowTooLong => "window too long",
                        })
                    )
                })
                .collect();
            let _ = write!(
                out,
                "{{\"name\":{},\"unit\":{},\"limits\":{},\"verdict\":{},\"bands\":[{}],\"skipped\":[{}],\"resolution\":{{\"max_step\":{},\"f_resolved\":{},\"coarse_fraction\":{},\"f_top\":{}}},",
                js(&l.name),
                js(l.unit),
                l.limited,
                m.verdict.map_or("null".into(), |v| js(v.as_str())),
                bands.join(","),
                skipped.join(","),
                jn(res.max_step),
                jn(res.f_resolved),
                jn(res.coarse_fraction),
                jn(res.f_top)
            );
            if no_avg_limit(a, l).is_some() {
                out.push_str("\"avg_verdict\":\"N/A\",");
            }
            let rows = |m: &Measurement| -> Vec<String> {
                (m.rows.iter())
                    .map(|row| {
                        let f = &row.row;
                        format!(
                            "{{\"f\":{},\"qp\":{},\"qp_limit\":{},\"qp_margin\":{},\"avg\":{},\"avg_limit\":{},\"avg_margin\":{},\"pass\":{},\"resolved\":{}}}",
                            jn(f.f),
                            jo(f.qp),
                            jn(f.qp_limit),
                            jo(f.qp_margin),
                            jo(f.av),
                            jo(f.av_limit),
                            jo(f.av_margin),
                            f.pass,
                            row.resolved
                        )
                    })
                    .collect()
            };
            let worst: Vec<String> = (m.worst.iter())
                .chain(m.peaks.iter().flat_map(|p| &p.worst))
                .map(|w| {
                    format!(
                        "{{\"det\":{},\"margin\":{},\"f\":{}}}",
                        js(w.det),
                        jn(w.margin),
                        jn(w.f)
                    )
                })
                .collect();
            let notices: Vec<String> = m.notices.iter().map(|n| js(n)).collect();
            let _ = write!(
                out,
                "\"rows\":[{}],\"worst\":[{}],\"notices\":[{}]",
                rows(m).join(","),
                worst.join(","),
                notices.join(",")
            );
            if let Some(p) = &m.peaks {
                let p = rows(p).join(",").replace("\"qp", "\"peak");
                let _ = write!(out, ",\"peak_rows\":[{p}]");
            }
            if a.scan {
                let scans: Vec<String> = m
                    .scans
                    .iter()
                    .map(|s| {
                        let o = |v: &Option<Vec<f64>>| v.as_deref().map_or("null".into(), jarr);
                        format!(
                            "{{\"band\":{},\"rbw\":{},\"step\":{},\"f\":{},\"pk\":{},\"qp\":{},\"avg\":{}}}",
                            js(&s.band.id.to_string()),
                            jn(s.band.rbw),
                            jn(s.band.step),
                            jarr(&s.freq),
                            o(&s.pk),
                            o(&s.qp),
                            o(&s.av)
                        )
                    })
                    .collect();
                let _ = write!(out, ",\"scan\":[{}]", scans.join(","));
            }
            out.push('}');
        }
        out.push_str("]}");
    }
    out.push_str("]}\n");
}

fn cv(v: Option<f64>) -> String {
    match v {
        Some(x) if x.is_finite() => format!("{x:?}"),
        _ => String::new(),
    }
}

fn cq(s: &str) -> String {
    if s.contains([',', '"', '\n']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

fn csv(a: &Args, runs: &[Run], out: &mut String) {
    if a.scan {
        out.push_str("step,label,line,unit,band,f_hz,pk,qp,avg\n");
        for r in runs {
            for l in &r.lines {
                for s in &l.m.scans {
                    for (i, &f) in s.freq.iter().enumerate() {
                        let g = |v: &Option<Vec<f64>>| cv(v.as_ref().map(|v| v[i]));
                        let _ = writeln!(
                            out,
                            "{},{},{},{},{},{f:?},{},{},{}",
                            r.index,
                            cq(r.label.as_deref().unwrap_or("")),
                            cq(&l.name),
                            l.unit,
                            s.band.id,
                            g(&s.pk),
                            g(&s.qp),
                            g(&s.av)
                        );
                    }
                }
            }
        }
        return;
    }
    // only with limits for the peak, which stands in the columns of the quasi-peak
    let end = match a.opts.limits.and_then(LimitClass::peaks) {
        Some(_) => [",detector", ",qp and avg", ",peak"],
        None => [""; 3],
    };
    out.push_str(
        "step,label,line,f_hz,qp,qp_limit,qp_margin,avg,avg_limit,avg_margin,pass,resolved,verdict",
    );
    out.push_str(end[0]);
    out.push('\n');
    for r in runs {
        for l in &r.lines {
            let peaks = l.m.peaks.iter().flat_map(|p| &p.rows);
            for (row, end) in
                (l.m.rows.iter().map(|r| (r, end[1]))).chain(peaks.map(|r| (r, end[2])))
            {
                let f = &row.row;
                let _ = writeln!(
                    out,
                    "{},{},{},{:?},{},{},{},{},{},{},{},{},{}{end}",
                    r.index,
                    cq(r.label.as_deref().unwrap_or("")),
                    cq(&l.name),
                    f.f,
                    cv(f.qp),
                    cv(Some(f.qp_limit)),
                    cv(f.qp_margin),
                    cv(f.av),
                    cv(f.av_limit),
                    cv(f.av_margin),
                    f.pass,
                    row.resolved,
                    l.m.verdict.map_or("", |v| v.as_str())
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(s: &str) -> Vec<String> {
        s.split_whitespace().map(String::from).collect()
    }

    #[test]
    fn parses_options() {
        let p = parse(&a(
            "r.raw V(a) --lisn V(l),V(n) --from 0.5m --to 1.5e-3 --det pk,qp --limits cispr32a --band b,a --rows 3 --steps 2,3 --json --fail-on-limit",
        ))
        .unwrap()
        .unwrap();
        assert_eq!(p.traces, vec!["V(a)", "V(l)", "V(n)"]);
        assert_eq!((p.from, p.to), (Some(0.5e-3), Some(1.5e-3)));
        assert!(p.opts.det.pk && p.opts.det.qp && !p.opts.det.av);
        assert_eq!(p.opts.limits, Some(LimitClass::Cispr32A));
        let ids: Vec<char> = p.opts.bands.unwrap().iter().map(|b| b.id).collect();
        assert_eq!(ids, vec!['A', 'B']);
        assert_eq!(p.opts.rows, 3);
        assert_eq!(p.steps, Some(vec![2, 3]));
        assert_eq!(p.format, Format::Json);
        assert!(p.fail_on_limit);
        assert!(parse(&a("--help")).unwrap().is_none());
        let lf = parse(&a("r.raw V(a) --limits iec61000-6-3-lf"))
            .unwrap()
            .unwrap();
        assert_eq!(lf.opts.limits, Some(LimitClass::Iec61000_6_3Lf));
        for bad in [
            "",
            "r.raw",
            "r.raw V(a) --det x",
            "r.raw V(a) --limits fcc",
            "r.raw V(a) --band E",
            "r.raw V(a) --rows 0",
            "r.raw V(a) --from 1m --to 0.5m",
            "r.raw V(a) --steps 0",
            "r.raw V(a) --bogus",
            "r.raw V(a) --lisn V(l)",
        ] {
            assert_eq!(parse(&a(bad)).unwrap_err().0, 2, "{bad}");
        }
    }
}

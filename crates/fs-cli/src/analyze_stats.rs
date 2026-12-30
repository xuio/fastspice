//! `fastspice analyze stats`: statistics over the runs of a `.step` / Monte Carlo sweep (crate
//! fs-analysis [`fs_analysis::stats`]) of the `.meas` results in the run's `.log` and of scalar
//! trace metrics of its `.raw`. Native and wasm32; fs-py and the web package call it through
//! [`crate::analyze::run`].

use crate::cli::{Comp, Help, Opt, Pos, Section, flag, opt};
use crate::meas_sort::{Card, Sort, sort_of, unknown_functions};
use fs_analysis::stats::{
    self, Limit, Quantity, StatsInput, StatsOptions, StatsRun, TRACE_METRICS, Value,
};
use fs_analysis::{Run, RunSet, Signal};
use fs_ir::FuncDef;
use fs_out::log::{LogValue, meas_result_line};
use fs_out::meas::Num;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

/// A `.raw`, a `.log` or a deck.
const RAW_LOG_OR_DECK_GLOB: &str =
    "*.(raw|log|net|cir|sp|spi|ckt|asc|RAW|LOG|NET|CIR|SP|SPI|CKT|ASC)";

const QUANTITIES: &[Opt] = &[
    opt(
        "--meas",
        "LIST",
        Comp::Free,
        ".meas names, a comma list; repeatable. Default: every measurement of the .log, \
         unless --signal is given.",
    )
    .multi(),
    opt(
        "--signal",
        "S",
        Comp::Free,
        "A trace of the .raw, e.g. V(out); repeatable. Measured per run with --metric.",
    )
    .multi(),
    opt(
        "--metric",
        "LIST",
        Comp::Values(&TRACE_METRICS),
        "Trace metrics per run over [--from, --to], a comma list of max, min, pp, mean, \
         rms, final (mean / rms exact for the piecewise-linear waveform). The quantity is \
         named like max(V(out)).",
    ),
    opt(
        "--from",
        "T",
        Comp::Free,
        "Start of the trace metric window in s (SPICE suffixes). Default: the start of the \
         run.",
    ),
    opt(
        "--to",
        "T",
        Comp::Free,
        "End of the trace metric window in s. Default: the end of the run.",
    ),
    opt(
        "--complex",
        "P",
        Comp::Values(&["db", "phase"]),
        "The part of a complex AC .meas result: db (default) or phase (deg). Results that are \
         real (mag, ph, re, im) or a level (db) keep their value.",
    ),
];

const STATISTICS: &[Opt] = &[
    opt(
        "--limit",
        "NAME:LO:HI",
        Comp::Free,
        "Limits of a quantity, either side may be empty (vout:0.9:1.1, gain::3); a comma \
         list or repeated. Gives yield, Cp, Cpk and the worst-case run.",
    )
    .multi(),
    opt(
        "--percentiles",
        "LIST",
        Comp::Free,
        "Percentiles in percent, a comma list. Default: 1,5,25,50,75,95,99.",
    ),
    opt(
        "--bins",
        "N",
        Comp::Free,
        "Histogram bins. Default: ceil(sqrt(valid runs)), at most 50.",
    ),
    flag(
        "--zero-failed",
        "Count an exact 0 in a stepped .log table as failed (a .log tabulates a FAILed step \
         as 0). Without it such zeros are kept and reported; a 0 of a FROM / TO \
         measurement whose TO is 0 is always a FAILed step.",
    ),
    flag("--no-sens", "Skip the sensitivity to the .step parameters."),
];

const COMMON: &[Opt] = &[
    opt(
        "--steps",
        "LIST",
        Comp::Free,
        "The .step runs to use, a 1-based comma list. Default: all.",
    ),
    flag(
        "--json",
        "Print the JSON document (format fastspice-analysis-1) instead of .meas-style lines.",
    ),
    flag(
        "--fail",
        "Exit 9 when a value is missing, failed or NaN, or a run is outside its limits.",
    ),
    flag(
        "--no-ltspice-lib",
        "When simulating a deck, do not search the local LTspice install's libraries.",
    ),
];

/// `fastspice analyze stats`.
pub static HELP: Help = Help {
    name: "analyze stats",
    summary: ".step / Monte Carlo statistics of .meas and traces",
    usage: &[
        "analyze stats RUN.raw|RUN.log|DECK [--meas LIST]... [OPTIONS]",
        "analyze stats RUN.raw|DECK --signal S --metric LIST [OPTIONS]",
    ],
    about: "Statistics over the runs of a .step / Monte Carlo sweep: mean, sigma (sample, \
            n - 1), min / max with their runs, percentiles (linear between closest ranks, \
            R-7), a histogram, yield and Cp / Cpk against limits, the worst-case run, and \
            the finite-difference sensitivity to each .step parameter.\n\n\
            The .meas results come from the run's .log (next to the raw or deck), trace \
            metrics from its .raw. A FAILed, missing or NaN value is counted and reported \
            (stderr and JSON), never used and never dropped. A deck is simulated first, as \
            for 'fastspice analyze'; it needs no extra command.",
    positionals: &[Pos {
        name: "source",
        comp: Comp::Glob(RAW_LOG_OR_DECK_GLOB),
        rest: false,
    }],
    sections: &[
        Section {
            title: "Quantities",
            opts: QUANTITIES,
        },
        Section {
            title: "Statistics",
            opts: STATISTICS,
        },
        Section {
            title: "Common options",
            opts: COMMON,
        },
    ],
    examples: &[
        (
            "analyze stats mc.log --meas vout --limit vout:4.9:5.1",
            "Yield and Cpk of the .meas result vout of a Monte Carlo run",
        ),
        (
            "analyze stats mc.raw --signal V(out) --metric max,rms --json",
            "Statistics of the peak and RMS of V(out) over the runs, as JSON",
        ),
    ],
    exit_codes: &[
        (
            "0",
            "ok (missing values and limit failures too, unless --fail)",
        ),
        ("2", "usage error"),
        ("4", "I/O error: the raw or .log is missing or unreadable"),
        (
            "1, 3, ...",
            "a simulated deck failed: the simulation's own exit code",
        ),
        (
            "9",
            "a value is missing or a run is outside its limits, with --fail",
        ),
    ],
    hidden: false,
    extends: None,
};

#[derive(Debug)]
struct Args {
    source: PathBuf,
    steps: Option<Vec<usize>>,
    json: bool,
    fail: bool,
    ltspice_lib: bool,
    o: StatsOptions,
}

fn usage(m: impl Into<String>) -> (i32, String) {
    (2, m.into())
}

fn num(s: &str, what: &str) -> Result<f64, (i32, String)> {
    let v = s
        .strip_prefix('+')
        .unwrap_or(s)
        .parse::<f64>()
        .ok()
        .or_else(|| fs_out::si::si_value(s));
    match v {
        Some(v) if v.is_finite() => Ok(v),
        _ => Err(usage(format!("{what} {s}: not a number"))),
    }
}

/// `NAME:LO:HI` (the last two `:` fields are the limits, so a name may contain `:`).
fn limit(s: &str) -> Result<Limit, (i32, String)> {
    let mut p = s.rsplitn(3, ':');
    let (hi, lo, name) = (p.next(), p.next(), p.next());
    let (Some(hi), Some(lo), Some(name)) = (hi, lo, name) else {
        return Err(usage(format!("--limit {s}: need NAME:LO:HI")));
    };
    let side = |v: &str| {
        if v.trim().is_empty() {
            Ok(None)
        } else {
            num(v.trim(), "--limit").map(Some)
        }
    };
    Ok(Limit {
        name: name.trim().to_string(),
        lo: side(lo)?,
        hi: side(hi)?,
    })
}

fn list(v: &str) -> impl Iterator<Item = &str> {
    v.split(',').map(str::trim).filter(|s| !s.is_empty())
}

fn parse(args: &[String]) -> Result<Option<Args>, (i32, String)> {
    let mut a = Args {
        source: PathBuf::new(),
        steps: None,
        json: false,
        fail: false,
        ltspice_lib: true,
        o: StatsOptions::default(),
    };
    let mut source = None;
    let mut it = args.iter();
    while let Some(s) = it.next() {
        let mut val = |name: &str| {
            it.next()
                .cloned()
                .ok_or_else(|| usage(format!("{name} needs a value")))
        };
        match s.as_str() {
            "-h" | "--help" => return Ok(None),
            "--meas" => a.o.meas.extend(list(&val(s)?).map(str::to_ascii_lowercase)),
            "--signal" => a.o.signals.push(val(s)?),
            "--metric" | "--metrics" => {
                let v = val(s)?;
                for m in list(&v) {
                    let m = m.to_ascii_lowercase();
                    match TRACE_METRICS.iter().position(|t| *t == m) {
                        Some(i) if !a.o.metrics.contains(&i) => a.o.metrics.push(i),
                        Some(_) => {}
                        None => {
                            return Err(usage(format!(
                                "--metric {v}: {m} is not one of {}",
                                TRACE_METRICS.join(", ")
                            )));
                        }
                    }
                }
            }
            "--from" => a.o.from = Some(num(&val(s)?, s)?),
            "--to" => a.o.to = Some(num(&val(s)?, s)?),
            "--steps" => {
                let v = val(s)?;
                let mut l = vec![];
                for p in v.split(',') {
                    match p.trim().parse::<usize>() {
                        Ok(i) if i >= 1 => l.push(i),
                        _ => return Err(usage(format!("--steps {v}: need 1-based run numbers"))),
                    }
                }
                a.steps = Some(l);
            }
            "--limit" | "--limits" => {
                let v = val(s)?;
                for l in list(&v) {
                    a.o.limits.push(limit(l)?);
                }
            }
            "--percentiles" => {
                let v = val(s)?;
                a.o.percentiles = list(&v)
                    .map(|p| num(p, "--percentiles"))
                    .collect::<Result<_, _>>()?;
            }
            "--bins" => {
                let v = val(s)?;
                a.o.bins = Some(
                    v.parse::<usize>()
                        .map_err(|_| usage(format!("--bins {v}: need a whole number")))?,
                );
            }
            "--zero-failed" => a.o.zero_failed = true,
            "--complex" => a.o.complex = val(s)?.to_ascii_lowercase(),
            "--no-sens" => a.o.sens = false,
            "--json" => a.json = true,
            "--fail" => a.fail = true,
            "--no-ltspice-lib" => a.ltspice_lib = false,
            o if o.starts_with("--") => {
                return Err(usage(crate::cli::unknown_option(o, HELP.flags())));
            }
            p => {
                if source.is_some() {
                    return Err(usage(format!(
                        "unexpected argument {p} (quantities are --meas NAME or --signal S \
                         --metric M)"
                    )));
                }
                source = Some(PathBuf::from(p));
            }
        }
    }
    a.source = source.ok_or_else(|| usage("no .raw / .log file or deck given"))?;
    a.o.validate().map_err(usage)?;
    Ok(Some(a))
}

fn ext_is(p: &Path, e: &str) -> bool {
    p.extension().is_some_and(|x| x.eq_ignore_ascii_case(e))
}

/// One measurement of the `.log`: its values per run plus the table cells the failure rule
/// needs.
struct LogMeas {
    name: String,
    /// The `.log` table header says FROM / TO (a range measurement) .
    range: bool,
    /// Per table row k (1-based step k): its last cell (TO of a range table) is 0.
    to_zero: Vec<bool>,
    value: LogValue,
    /// The expression as the `.log` echoes it.
    expr: Option<String>,
}

/// The expression of an echo: without the operation around it (`MAX(...)`, `D(...)`: the
/// operations are in capitals, the expression is not).
fn expr_of(echo: &str) -> String {
    let e = echo.trim();
    let inner = ["MAX(", "MIN(", "PP(", "AVG(", "RMS(", "INTEG(", "D("]
        .iter()
        .find_map(|op| e.strip_prefix(op)?.strip_suffix(')'));
    inner.unwrap_or(e).to_string()
}

/// The `.step` labels and the measurements of a `.log` text, in log order.
fn read_log(text: &str) -> (Vec<String>, Vec<LogMeas>) {
    let labels: Vec<String> = text
        .lines()
        .filter_map(|l| l.trim_start_matches('\u{feff}').strip_prefix(".step "))
        .map(|s| s.trim().to_string())
        .collect();
    let mut map = fs_out::log::parse_log(text);
    let lines: Vec<&str> = text.lines().collect();
    let mut out: Vec<LogMeas> = vec![];
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i].trim();
        let mut name = None;
        let (mut range, mut to_zero, mut expr) = (false, vec![], None);
        if let Some(rest) = line.strip_prefix("Measurement:") {
            name = rest.split_whitespace().next().map(str::to_lowercase);
            let header = lines.get(i + 1).map_or("", |h| h.trim_end());
            range = header.ends_with("\tFROM\tTO");
            expr = header.trim_start().split('\t').nth(1).map(expr_of);
            let mut k = i + 2;
            while let Some(l) = lines.get(k) {
                let cells: Vec<&str> = l.trim().split('\t').collect();
                if cells.len() < 2 || cells[0].trim().parse::<usize>().is_err() {
                    break;
                }
                to_zero.push(
                    cells.len() > 2 && cells[cells.len() - 1].trim().parse::<f64>() == Ok(0.0),
                );
                k += 1;
            }
            i = k;
        } else {
            if let Some(q) = line
                .strip_prefix("Measurement")
                .and_then(|r| r.trim_start().strip_prefix('"'))
            {
                name = q.split_once('"').map(|(n, _)| n.to_lowercase());
            } else if let Some(r) = meas_result_line(line) {
                name = Some(r.name.to_lowercase());
                if !r.eq {
                    expr = r.rest.rsplit_once('=').map(|(e, _)| expr_of(e));
                }
            }
            i += 1;
        }
        if let Some(n) = name {
            if let Some(value) = map.remove(&n) {
                out.push(LogMeas {
                    name: n,
                    range,
                    to_zero,
                    value,
                    expr,
                });
            }
        }
    }
    (labels, out)
}

/// A real value of a `.log` cell. The `.log` of an `.ac` shows every result as `(xdB,y°)`, also a
/// real one (135 as `(42.6067dB,0°)`) and a level: those are read back as the number they
/// are; only a signal is given as its dB or its phase in degrees.
fn real(v: Num, sort: Sort, complex: &str) -> f64 {
    match v {
        Num::R(x) => x,
        Num::C(z) if sort != Sort::Signal => z.re,
        Num::C(z) => {
            if complex == "phase" {
                fs_libm::atan2(z.im, z.re) * (180.0 / std::f64::consts::PI)
            } else {
                20.0 * fs_libm::log10(fs_libm::hypot(z.re, z.im))
            }
        }
    }
}

/// The quantity of measurement `m` over `runs` runs.
fn meas_quantity(
    m: &LogMeas,
    sort: Sort,
    runs: usize,
    o: &StatsOptions,
) -> Result<Quantity, String> {
    let mut q = Quantity {
        name: m.name.clone(),
        unit: String::new(),
        origin: stats::Origin::Meas,
        values: vec![],
        zero_suspect: vec![],
    };
    let mut complex = false;
    let mut cell = |v: &Option<Num>| match v {
        Some(n) => {
            complex |= matches!(n, Num::C(_));
            Value::Num(real(*n, sort, &o.complex))
        }
        None => Value::Failed("unreadable value in the .log".into()),
    };
    match &m.value {
        LogValue::Single(None) => {
            let why = if runs > 1 {
                "FAIL'ed (in every step)"
            } else {
                "FAIL'ed"
            };
            q.values = vec![Value::Failed(why.into()); runs];
        }
        LogValue::Single(Some(v)) => {
            if runs > 1 {
                return Err(format!(
                    "one value in the .log for {runs} .step runs (no step table)"
                ));
            }
            q.values = vec![cell(&Some(*v))];
        }
        LogValue::Steps(v) => {
            if v.len() > runs {
                return Err(format!(
                    "{} table rows for {runs} .step runs in the .log",
                    v.len()
                ));
            }
            for (k, x) in v.iter().enumerate() {
                let val = cell(x);
                if val == Value::Num(0.0) {
                    if m.range && m.to_zero.get(k) == Some(&true) {
                        q.values.push(Value::Failed(
                            "FAIL'ed (tabulated as 0 with TO = 0: the range never closed)".into(),
                        ));
                        continue;
                    }
                    if o.zero_failed {
                        q.values.push(Value::Failed(
                            "exactly 0 in the stepped .log table (--zero-failed)".into(),
                        ));
                        continue;
                    }
                    q.zero_suspect.push(k);
                }
                q.values.push(val);
            }
            while q.values.len() < runs {
                q.values
                    .push(Value::Failed("missing (no row in the .log table)".into()));
            }
        }
    }
    if complex {
        let db = m.expr.as_deref().is_some_and(|e| e.contains("db("));
        q.unit = match sort {
            Sort::Signal if o.complex == "phase" => "deg",
            Sort::Signal => "dB",
            Sort::Level if db => "dB",
            _ => "",
        }
        .into();
    }
    Ok(q)
}

fn unit_of(ty: &str) -> &'static str {
    if ty == "voltage" {
        "V"
    } else if ty.contains("current") {
        "A"
    } else {
        ""
    }
}

/// The transient runs of `raw` with the `signals` (a missing trace is a usage error).
fn load_raw(raw: &Path, source: &str, signals: &[String], err: &mut String) -> Result<RunSet, i32> {
    let bytes = std::fs::read(raw).map_err(|e| {
        let _ = writeln!(err, "fastspice analyze: {}: {e}", raw.display());
        4
    })?;
    let rf = fs_out::raw::read_raw(&bytes).map_err(|e| {
        let _ = writeln!(err, "fastspice analyze: {}: {e}", raw.display());
        4
    })?;
    let plots: Vec<&fs_out::Plot> = rf
        .plots
        .iter()
        .filter(|p| p.kind == fs_out::AnalysisKind::Tran && !p.is_complex() && p.npoints() > 1)
        .collect();
    if plots.is_empty() {
        let _ = writeln!(
            err,
            "fastspice analyze: {}: no transient in the raw (trace metrics need a .tran)",
            raw.display()
        );
        return Err(4);
    }
    let mut cols = vec![];
    for t in signals {
        let Some(i) = plots[0]
            .names
            .iter()
            .position(|n| n.eq_ignore_ascii_case(t))
        else {
            let names: Vec<&str> = plots[0].names.iter().skip(1).map(String::as_str).collect();
            let _ = writeln!(
                err,
                "fastspice analyze: no trace {t} in {} (traces: {})",
                raw.display(),
                names.join(" ")
            );
            return Err(2);
        };
        let ty = rf.header.vars.get(i).map_or("", |v| v.1.as_str());
        cols.push((plots[0].names[i].clone(), i, unit_of(ty)));
    }
    let runs = plots
        .iter()
        .enumerate()
        .map(|(si, p)| Run {
            step: si + 1,
            label: None,
            x: p.x().to_vec(),
            signals: cols
                .iter()
                .map(|(name, i, unit)| Signal {
                    name: name.clone(),
                    unit: (*unit).to_string(),
                    y: match &p.cols[*i] {
                        fs_out::Column::Real(v) => v.clone(),
                        fs_out::Column::Complex(v) => v.iter().map(|z| z.re).collect(),
                    },
                })
                .collect(),
        })
        .collect();
    Ok(RunSet {
        source: source.to_string(),
        runs,
    })
}

/// The statistics input: runs (from the `.log`'s `.step` lines or the raw's plots), the
/// measurements and the trace metrics, restricted to `--steps`.
fn build(
    a: &Args,
    raw: &Path,
    log: &Path,
    funcs: &[FuncDef],
    err: &mut String,
) -> Result<(StatsInput, Vec<String>), i32> {
    let source = a.source.display().to_string();
    let want_meas = !a.o.meas.is_empty() || a.o.signals.is_empty();
    let mut notices = vec![];
    let mut labels: Option<Vec<String>> = None;
    let mut metas = vec![];
    if want_meas {
        let bytes = std::fs::read(log).map_err(|e| {
            let _ = writeln!(
                err,
                "fastspice analyze: {}: {e} (the .meas results come from the run's .log)",
                log.display()
            );
            4
        })?;
        let (l, m) = read_log(&fs_out::log::decode_log(&bytes));
        labels = Some(l);
        metas = m;
    }
    let set = if a.o.signals.is_empty() {
        None
    } else {
        Some(load_raw(raw, &source, &a.o.signals, err)?)
    };
    // the run count: the raw's transient plots, else the .log's .step lines (1 when none)
    let n_runs = match (&set, &labels) {
        (Some(s), _) => s.runs.len(),
        (None, Some(l)) => l.len().max(1),
        (None, None) => 1,
    };
    if let (Some(s), Some(l)) = (&set, &labels) {
        if l.len().max(1) != s.runs.len() {
            let _ = writeln!(
                err,
                "fastspice analyze: the .log has {} .step run(s), the raw {}: not the same run",
                l.len().max(1),
                s.runs.len()
            );
            return Err(4);
        }
    }
    if labels.is_none() && n_runs > 1 {
        // labels for trace-only statistics: the .log next to the raw, when it matches
        labels = crate::rawsel::step_labels(raw, n_runs);
    }
    let labels = labels.filter(|l| l.len() == n_runs && n_runs > 1);
    let mut quantities = vec![];
    if want_meas {
        if metas.is_empty() && a.o.meas.is_empty() {
            let _ = writeln!(
                err,
                "fastspice analyze: {}: no .meas results in the .log (give --meas NAME, or \
                 --signal S --metric M for trace metrics)",
                log.display()
            );
            return Err(4);
        }
        let chosen: Vec<&LogMeas> = if a.o.meas.is_empty() {
            metas.iter().collect()
        } else {
            let mut v = vec![];
            for n in &a.o.meas {
                match metas.iter().find(|m| m.name == *n) {
                    Some(m) => v.push(m),
                    None => {
                        let names: Vec<&str> = metas.iter().map(|m| m.name.as_str()).collect();
                        let _ = writeln!(
                            err,
                            "fastspice analyze: no measurement {n} in {} (measurements: {})",
                            log.display(),
                            names.join(" ")
                        );
                        return Err(2);
                    }
                }
            }
            v
        };
        let cards: Vec<Card> = (metas.iter())
            .map(|m| Card {
                name: &m.name,
                expr: m.expr.as_deref(),
            })
            .collect();
        for m in chosen {
            let card = Card {
                name: &m.name,
                expr: m.expr.as_deref(),
            };
            let sort = sort_of(&card, &cards, funcs);
            let shown = match &m.value {
                LogValue::Single(v) => matches!(v, Some(Num::C(_))),
                LogValue::Steps(v) => v.iter().any(|v| matches!(v, Some(Num::C(_)))),
            };
            let unknown = unknown_functions(m.expr.as_deref().unwrap_or(""), funcs);
            if shown && !unknown.is_empty() {
                notices.push(format!(
                    "{}: the .log does not tell what {}() of the deck gives; read as a complex \
                     signal (give the deck instead of the .log)",
                    m.name,
                    unknown.join("(), ")
                ));
            }
            match meas_quantity(m, sort, n_runs, &a.o) {
                Ok(q) => quantities.push(q),
                Err(e) if !a.o.meas.is_empty() => {
                    let _ = writeln!(err, "fastspice analyze: {}: {e}", m.name);
                    return Err(4);
                }
                Err(e) => notices.push(format!("{}: skipped: {e}", m.name)),
            }
        }
    }
    if let Some(set) = &set {
        for s in &a.o.signals {
            for &m in &a.o.metrics {
                quantities.push(stats::trace_quantity(set, s, m, a.o.from, a.o.to));
            }
        }
    }
    let selected = match crate::rawsel::select_steps(a.steps.as_deref(), n_runs) {
        Ok(s) => s,
        Err(m) => {
            let _ = writeln!(err, "fastspice analyze: {m}");
            return Err(2);
        }
    };
    let runs = selected
        .iter()
        .map(|&i| StatsRun {
            step: i + 1,
            label: labels.as_ref().map(|l| l[i].clone()),
        })
        .collect();
    for q in &mut quantities {
        q.values = selected.iter().map(|&i| q.values[i].clone()).collect();
        q.zero_suspect = selected
            .iter()
            .enumerate()
            .filter(|(_, i)| q.zero_suspect.contains(i))
            .map(|(k, _)| k)
            .collect();
    }
    Ok((
        StatsInput {
            source,
            runs,
            quantities,
        },
        notices,
    ))
}

/// `fastspice analyze stats ARGS` (the arguments after `stats`) with the outputs as strings.
pub fn run(args: &[String], out: &mut String, err: &mut String) -> i32 {
    let a = match parse(args) {
        Ok(Some(a)) => a,
        Ok(None) => {
            out.push_str(&HELP.render(crate::cli::help_width()));
            return 0;
        }
        Err((code, m)) => {
            err.push_str(&crate::analyze::usage_error("analyze stats", &m));
            return code;
        }
    };
    let mut funcs = vec![];
    let (raw, log) = if ext_is(&a.source, "raw") || ext_is(&a.source, "log") {
        (
            a.source.with_extension("raw"),
            a.source.with_extension("log"),
        )
    } else {
        match crate::analyze::simulate(&a.source, a.ltspice_lib, err) {
            Ok(r) => {
                funcs = crate::analyze::deck_funcs(&a.source, a.ltspice_lib);
                (r.clone(), r.with_extension("log"))
            }
            Err(c) => return c,
        }
    };
    let (inp, pre) = match build(&a, &raw, &log, &funcs, err) {
        Ok(x) => x,
        Err(c) => return c,
    };
    let mut rep = match stats::analyze(&inp, &a.o) {
        Ok(r) => r,
        Err(e) => {
            let _ = writeln!(err, "fastspice analyze: {e}");
            return 2;
        }
    };
    rep.notices.splice(0..0, pre);
    if a.json {
        out.push_str(&rep.json());
        out.push('\n');
    } else {
        out.push_str(&rep.meas_lines());
    }
    // notices go to stderr whatever the format (loud)
    for n in rep.notices() {
        let _ = writeln!(err, "fastspice analyze: {n}");
    }
    if a.fail && rep.negative() {
        crate::analyze::EXIT_NEGATIVE
    } else {
        0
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
        let x = parse(&a(
            "r.raw --meas F1,w1 --meas a1 --signal V(out) --metric max,PP --from 1m --to 2m \
             --steps 2,3 --limit f1:0.1:0.9,w1::1m --limit Ix(x1:a):-1: --percentiles 10,90 \
             --bins 7 --zero-failed --complex phase --no-sens --json --fail",
        ))
        .unwrap()
        .unwrap();
        assert_eq!(x.source, PathBuf::from("r.raw"));
        assert_eq!(x.o.meas, vec!["f1", "w1", "a1"]);
        assert_eq!(x.o.signals, vec!["V(out)"]);
        assert_eq!(x.o.metrics, vec![0, 2]);
        assert_eq!((x.o.from, x.o.to), (Some(1e-3), Some(2e-3)));
        assert_eq!(x.steps, Some(vec![2, 3]));
        let l: Vec<(&str, Option<f64>, Option<f64>)> =
            x.o.limits
                .iter()
                .map(|l| (l.name.as_str(), l.lo, l.hi))
                .collect();
        assert_eq!(
            l,
            vec![
                ("f1", Some(0.1), Some(0.9)),
                ("w1", None, Some(1e-3)),
                ("Ix(x1:a)", Some(-1.0), None)
            ]
        );
        assert_eq!(x.o.percentiles, vec![10.0, 90.0]);
        assert_eq!(x.o.bins, Some(7));
        assert!(x.o.zero_failed && !x.o.sens && x.json && x.fail);
        assert_eq!(x.o.complex, "phase");
        assert!(parse(&a("--help")).unwrap().is_none());
    }

    #[test]
    fn rejects_bad_usage() {
        for bad in [
            "",
            "r.raw extra",
            "r.raw --signal V(a)",
            "r.raw --metric max",
            "r.raw --signal V(a) --metric peak",
            "r.raw --limit f1",
            "r.raw --limit f1::",
            "r.raw --limit f1:2:1",
            "r.raw --limit f1:x:1",
            "r.raw --percentiles 120",
            "r.raw --bins 0",
            "r.raw --complex re",
            "r.raw --steps 0",
            "r.raw --bogus",
        ] {
            let e = parse(&a(bad));
            assert!(matches!(e, Err((2, _))), "{bad}: {e:?}");
        }
    }

    /// The stepped table rules: a range measurement's FAILed step (0 with TO = 0) is
    /// failed, another exact 0 is a suspect (or failed with --zero-failed), a missing row is
    /// failed, `Measurement "x" FAIL'ed` fails every step.
    #[test]
    fn log_tables() {
        let log = ".step r=1\n.step r=2\n.step r=3\n\r\nMeasurement: a1\r\n  step\tAVG(v(out))\tFROM\tTO\r\n     1\t0.5\t0.0002\t0.0015\r\n     2\t0\t0\t0\r\n     3\t0.25\t0.0002\t0.0015\r\n\r\nMeasurement: w1\r\n  step\tv(out)=0.9\r\n     1\t0\r\n     2\t0.001\r\n\r\nMeasurement \"allf\" FAIL'ed\r\n";
        let (labels, m) = read_log(log);
        assert_eq!(labels, vec!["r=1", "r=2", "r=3"]);
        let names: Vec<&str> = m.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, vec!["a1", "w1", "allf"]);
        let o = StatsOptions::default();
        let a1 = meas_quantity(&m[0], Sort::Signal, 3, &o).unwrap();
        assert_eq!(a1.values[0], Value::Num(0.5));
        assert!(matches!(&a1.values[1], Value::Failed(w) if w.contains("TO = 0")));
        let w1 = meas_quantity(&m[1], Sort::Signal, 3, &o).unwrap();
        assert_eq!(w1.values[0], Value::Num(0.0));
        assert_eq!(w1.zero_suspect, vec![0]);
        assert!(matches!(&w1.values[2], Value::Failed(w) if w.starts_with("missing")));
        let zf = StatsOptions {
            zero_failed: true,
            ..StatsOptions::default()
        };
        let w1z = meas_quantity(&m[1], Sort::Signal, 3, &zf).unwrap();
        assert!(matches!(&w1z.values[0], Value::Failed(_)) && w1z.zero_suspect.is_empty());
        let allf = meas_quantity(&m[2], Sort::Signal, 3, &o).unwrap();
        assert_eq!(
            allf.values,
            vec![Value::Failed("FAIL'ed (in every step)".into()); 3]
        );
    }

    /// Every flag of the help table is one the parser accepts.
    #[test]
    fn help_table_matches_parser() {
        for f in crate::analyze::table_flag_args(&HELP) {
            let args: Vec<String> = std::iter::once("x.raw".to_string())
                .chain(f.iter().cloned())
                .collect();
            assert!(!crate::analyze::is_unknown_option(&parse(&args)), "{f:?}");
        }
    }

    #[test]
    fn unknown_option_hint() {
        let e = parse(&a("x.log --mesa vout")).unwrap_err();
        assert_eq!(e.0, 2);
        assert!(e.1.contains("unknown option '--mesa'"), "{}", e.1);
        assert!(e.1.contains("did you mean '--meas'?"), "{}", e.1);
    }
}

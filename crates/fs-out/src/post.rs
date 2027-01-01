//! The output pipeline of one job: accepted rows from the core ->
//! modified-trap smoothing (LTspice default method) -> plots on LTspice's axis (`time -
//! tstart`) -> `.meas` per `.step` point -> `.raw` and `.log` files.
//!
//! Data path ([`finish_job_owned`], the CLI's): the core's rows stay row-major in a
//! [`RowStore`] per analysis, smoothed while streaming and stored as float32 when every output
//! is float32 (else modified trap runs in place on it here); the `.raw` streams from it in
//! fixed-size chunks; `.meas` plots (column-major, float32-rounded when `.meas` sees float32)
//! are built only when the deck has `.meas` specs, and only with the columns the specs can
//! reference ([`meas_columns`]). [`finish_job`] (borrowed steps, column-major [`Waveforms`])
//! converts and runs the same path. The points of a `.step` run whose `.raw` is not written from
//! the rows afterwards are measured one by one as they end, and their rows freed
//! ([`PointPlan`]).

use std::path::Path;

use fs_ir::output::Waveforms;
use fs_ir::{MeasCard, Method};

use crate::log::{LogInfo, encode_utf16le, log_text};
use crate::meas::{
    FailReason, MeasEnv, MeasResult, MeasSpec, ParamDef, Plots, Stop, evaluate, parse_meas,
};
use crate::plot::{AnalysisKind, Column, Plot};
use crate::raw::{RawHeader, RowsPart, var_type, write_raw};
use crate::rows::RowStore;

/// A problem with a `.meas` card, with its feature key (the front end/CLI reports it as a
/// decline or warning).
#[derive(Clone, Debug, PartialEq)]
pub struct MeasDiag {
    /// `meas:syntax` (card or expression does not parse; also in the log), `meas:novector`
    /// (FAILed on a vector not in the data; stderr only, the log as LTspice's),
    /// `meas:tstart-axis` (a `.tran` window/point outside `0..tstop - tstart`; stderr
    /// only).
    pub key: &'static str,
    pub card: String,
    pub message: String,
}

/// Log NOTICE (and stderr `meas:degrees`, values unchanged): `.meas` cards that apply
/// `sin`/`cos`/`tan` to an argument with `time`, `freq` or `pi` (radians, e.g. synchronous
/// demodulation `AVG V(x)*sin(2*pi*f*time)`), while LTspice 17.2.4's `.meas` trig takes DEGREES
/// (fixture meas/mtrig t22 `sin(v(a))` = sin(0.5 deg)) and fastspice follows it. One
/// line for the deck, naming the first three cards. `None` when no card does this.
pub fn radian_trig_notice(specs: &[MeasSpec]) -> Option<String> {
    let names: Vec<&str> = (specs.iter())
        .filter(|s| s.radian_trig_hint())
        .map(|s| s.name.as_str())
        .collect();
    let first = names.first()?;
    let more = match names.len() {
        1 => String::new(),
        2..=3 => format!(" (also {})", names[1..].join(", ")),
        n => format!(" (also {} and {} more)", names[1..3].join(", "), n - 3),
    };
    Some(format!(
        "MEAS-DEG: .meas {first}{more} applies sin/cos/tan to an argument with time, freq or pi; \
         in .meas expressions these functions take DEGREES (LTspice 17.2.4, fastspice follows \
         it), so an angle in radians needs *180/pi, e.g. sin(2*pi*f*time*180/pi)"
    ))
}

/// Parse the deck's `.meas` cards after LTspice's `{...}` substitution with the last `.step`
/// point's parameters (`last_step`). Cards that do not parse are reported and skipped (LTspice
/// reports them and runs the rest). Returns the specs, the diagnostics and LTspice's brace
/// warnings (log preamble lines).
pub fn parse_cards(
    cards: &[MeasCard],
    default_analysis: AnalysisKind,
    last_step: &MeasEnv,
) -> (Vec<MeasSpec>, Vec<MeasDiag>, Vec<String>) {
    let mut specs = Vec::new();
    let mut diags = Vec::new();
    let mut warnings = Vec::new();
    for c in cards {
        let (text, w) = crate::meas::braces::substitute(&c.text, last_step);
        warnings.extend(w);
        match parse_meas(&text, default_analysis).and_then(|s| s.check().map(|_| s)) {
            Ok(s) => specs.push(s),
            Err(e) => diags.push(MeasDiag {
                key: "meas:syntax",
                card: c.text.clone(),
                message: e,
            }),
        }
    }
    (specs, diags, warnings)
}

/// Is the output smoothed? (LTspice's default method is modified trap)
///
/// `.options method=trap` is LTspice's modified trap as well: LTspice 17.2.4 logs `method =
/// modified trap` for it and writes a bit-identical raw payload (fixtures meas/modtrap_rows
/// vs modtrap_rows_trap, modtrap_cols vs modtrap_cols_trap).
pub fn uses_modtrap(method: Option<Method>) -> bool {
    matches!(method, None | Some(Method::ModTrap) | Some(Method::Trap))
}

/// LTspice's `method = ...` log text (`trap` is logged as modified trap, see [`uses_modtrap`]).
pub fn method_name(method: Option<Method>) -> &'static str {
    match method {
        None | Some(Method::ModTrap) | Some(Method::Trap) => "modified trap",
        Some(Method::Gear) => "Gear",
    }
}

/// One analysis of one `.step` point as the core delivered it (double, unsmoothed).
#[derive(Clone, Debug, Default)]
pub struct AnalysisData {
    pub kind: AnalysisKind,
    /// Column-major rows (used when `rows` is `None`).
    pub waves: Waveforms,
    /// Row-major rows (the CLI's sink); when set, `waves` is ignored.
    pub rows: Option<RowStore>,
    /// The same rows without the modified-trap smoothing, for `.meas` only (`.options
    /// fs_meassmooth=0`); `None`: `.meas` reads `rows`.
    pub meas_rows: Option<RowStore>,
    /// `.tran` tstart (0 otherwise).
    pub tstart: f64,
    /// Terminal nodes of independent voltage sources (their `V()` columns stay unsmoothed).
    pub vsource_nodes: Vec<String>,
    /// Rows accepted at a breakpoint (left unsmoothed); empty if the core does not report them.
    pub breakpoint_rows: Vec<usize>,
    /// The axis variable's name and raw type when it is not the kind's default (`.dc`: the
    /// swept source `v1` / `voltage`).
    pub axis: Option<(String, String)>,
    /// Raw flags of the sweep: `log`, `linear`, `reverse`.
    pub axis_log: bool,
    pub axis_linear: bool,
    pub reverse: bool,
    /// Extra raw header lines after `Plotname:` (`.noise`: `Output: out`, `Output Reference:
    /// ref`).
    pub raw_extra: Vec<String>,
    /// Raw variable types that the name alone does not give (`.noise` with a current-source
    /// input: `gain` is an `impedance`).
    pub var_types: Vec<(String, String)>,
}

/// Precision of the values `.meas` sees (LTspice parity, [`numdgt_double`]
/// picks it per deck).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MeasPrecision {
    /// In-memory doubles (`numdgt >= 7`, or an explicit override).
    #[default]
    Double,
    /// Values rounded to float32 like LTspice's default raw storage (LTspice measures what it
    /// stores: probe f32meas/f32meas_dbl); the axis stays double. LTspice's default.
    Float32,
}

/// LTspice writes a double-precision raw, and `.meas` sees double values, iff the deck sets
/// `.options numdgt` >= 7 (LTspice 17.2.4, probes `tests/decks/front/parity/ndg_*`: 6, 6.5, 6.9,
/// 0, 1, -7 and none are float32; 7, 8, 15, 16, 20, 100 double; i.e. `trunc(numdgt) > 6`).
pub fn numdgt_double(numdgt: Option<f64>) -> bool {
    numdgt.is_some_and(|v| v >= 7.0)
}

/// Smooth (if the method says so, with LTspice's column/row rule) and convert to a plot on
/// LTspice's axis. A float32 store (LTspice's default output, [`RowStore::stream_output`])
/// gives the stored float32 values.
pub fn to_plot(d: &AnalysisData, method: Option<Method>) -> Result<Plot, String> {
    store_plot(d, &*plot_rows(d, method)?, false, None)
}

/// The rows of `d` as [`to_plot`] reads them (no copy of rows that are final already).
pub fn plot_rows(
    d: &AnalysisData,
    method: Option<Method>,
) -> Result<std::borrow::Cow<'_, RowStore>, String> {
    use std::borrow::Cow;
    match &d.rows {
        Some(r) if r.check().is_ok() && r.smoothed() == smooths(d.kind, method) => {
            Ok(Cow::Borrowed(r))
        }
        r => prepare(d, r.clone(), method).map(Cow::Owned),
    }
}

/// The axis of a plot of `d`: its name and what is subtracted from the scale.
pub fn plot_axis(d: &AnalysisData) -> Option<(String, f64)> {
    let name = || match &d.axis {
        Some((n, _)) => n.clone(),
        None => axis_name(d.kind).to_string(),
    };
    axis_offset(d.kind, d.tstart).map(|off| (name(), off))
}

/// Is an analysis of this kind smoothed under `method`? (Transients only)
pub fn smooths(kind: AnalysisKind, method: Option<Method>) -> bool {
    kind == AnalysisKind::Tran && uses_modtrap(method)
}

/// The analysis' rows, row-major (`rows`, else converted from `d.waves`), checked complete and
/// rectangular, and smoothed in place when the method says so (LTspice's column/row rule)
/// unless the store already smoothed them while streaming ([`RowStore::stream_output`], the
/// same values). A store smoothed under another method is an error, never a second pass.
fn prepare(
    d: &AnalysisData,
    rows: Option<RowStore>,
    method: Option<Method>,
) -> Result<RowStore, String> {
    let mut s = match rows {
        Some(s) => s,
        None => RowStore::from_waveforms(&d.waves, d.kind != AnalysisKind::Op)?,
    };
    s.finish();
    s.check()?;
    let want = smooths(d.kind, method);
    if s.smoothed() && !want {
        return Err("output: rows were smoothed, but the method is not modified trap".into());
    }
    if want && !s.smoothed() {
        let cols = crate::modtrap::plain_columns(s.columns(), &d.vsource_nodes);
        let mut rows = vec![false; s.len()];
        for &k in &d.breakpoint_rows {
            if let Some(r) = rows.get_mut(k) {
                *r = true;
            }
        }
        crate::modtrap::apply_lt_rows(&mut s, &cols, &rows)?;
    }
    Ok(s)
}

/// The `.fra` analysis of one point on its transient (`data`: every analysis with its final
/// rows), reading only the columns the devices name.
fn fra_run<'a>(
    devs: &[fs_ir::FraDev],
    mut data: impl Iterator<Item = (&'a AnalysisData, &'a RowStore)>,
) -> Result<crate::fra::FraRun, String> {
    let tran = data.find(|(d, _)| d.kind == AnalysisKind::Tran);
    let t0 = tran.map_or(0.0, |(d, _)| d.tstart);
    let plot = tran
        .map(|(d, r)| {
            let keep = crate::fra::columns_read(devs, r.columns());
            store_plot(d, r, false, Some(&keep))
        })
        .transpose()?;
    Ok(crate::fra::analyze(devs, plot.as_ref(), t0))
}

/// Analyse a finished point's `.fra` devices now, if its rows are the final ones (the
/// output stage would not smooth them any more: the same rows, the same result as
/// [`finish_job`]'s own analysis); `smooth`: the job smooths transients ([`smooths`]);
/// `drop_rows`: nothing else reads the rows, free them.
pub fn analyze_fra(s: &mut StepOutput, smooth: bool, drop_rows: bool) -> Result<(), String> {
    let last = |d: &AnalysisData| {
        d.rows.as_ref().is_some_and(|r| {
            let want = smooth && d.kind == AnalysisKind::Tran;
            r.keeps_rows() && r.check().is_ok() && r.smoothed() == want
        })
    };
    if s.fras.is_empty() || !s.data.iter().all(last) {
        return Ok(());
    }
    let data = s.data.iter().filter_map(|d| Some((d, d.rows.as_ref()?)));
    s.fra = Some(fra_run(&s.fras, data)?);
    if drop_rows {
        for d in &mut s.data {
            // only the smoothing reads these, and it is done
            d.breakpoint_rows = Vec::new();
            if let Some(r) = &mut d.rows {
                r.drop_rows();
            }
        }
    }
    Ok(())
}

fn axis_name(kind: AnalysisKind) -> &'static str {
    match kind {
        AnalysisKind::Tran => "time",
        AnalysisKind::Ac | AnalysisKind::Noise | AnalysisKind::Hb => "frequency",
        _ => "sweep",
    }
}

/// LTspice's axis: none for the operating point, else the scale minus `tstart` (`.tran`) or 0.
fn axis_offset(kind: AnalysisKind, tstart: f64) -> Option<f64> {
    match kind {
        AnalysisKind::Op | AnalysisKind::Tf => None,
        AnalysisKind::Tran => Some(tstart),
        _ => Some(0.0),
    }
}

/// The step column of a stepped run without an axis (`.op`, `.tf`): LTspice writes
/// the swept value of the FIRST `.step` card (the innermost, fastest-varying sweep; `values`
/// lists it last) as the first variable: `<param> param`, for `.step temp` `temperature
/// temperature` (probes `devprobe/m1_op`, `front/step_oct_*`, `devprobe/tg_step_tf`,
/// `devprobe/of1_step_*`). Returns (name, raw type, value); `None` without values.
fn step_column(values: &[(String, f64)]) -> Option<(String, &'static str, f64)> {
    values.last().map(|(n, v)| {
        if n == "temp" {
            ("temperature".to_string(), "temperature", *v)
        } else {
            (n.clone(), "param", *v)
        }
    })
}

/// A plot of (smoothed) rows on LTspice's axis, as [`Plot::from_waveforms`] builds it: the
/// data columns rounded to float32 when `f32` (the axis stays double), only the columns with
/// `keep[c]` when given.
fn store_plot(
    d: &AnalysisData,
    s: &RowStore,
    f32: bool,
    keep: Option<&[bool]>,
) -> Result<Plot, String> {
    let kind = d.kind;
    let mut names = Vec::new();
    let mut cols = Vec::new();
    let axis = plot_axis(d).map(|(name, off)| {
        names.push(name);
        cols.push(Column::Real(if off != 0.0 {
            s.scale().iter().map(|t| t - off).collect()
        } else {
            s.scale().to_vec()
        }));
        0
    });
    let idx: Vec<usize> = (0..s.ncols())
        .filter(|&c| keep.is_none_or(|k| k.get(c).copied().unwrap_or(true)))
        .collect();
    if s.is_complex() {
        // `.ac`: LTspice stores complex values as doubles (no float32 rounding)
        for (&c, v) in idx.iter().zip(s.complex_columns(&idx)?) {
            names.push(s.columns()[c].clone());
            cols.push(Column::Complex(v));
        }
        return Plot::new(kind, axis, names, cols);
    }
    let data = if f32 {
        s.columns_mapped(&idx, |x| x as f32 as f64)?
    } else {
        s.columns_mapped(&idx, |x| x)?
    };
    for (&c, v) in idx.iter().zip(data) {
        names.push(s.columns()[c].clone());
        cols.push(Column::Real(v));
    }
    Plot::new(kind, axis, names, cols)
}

/// The columns `.meas` can look up: a conservative superset from the text of every spec (each
/// expression, condition and the card line), every `.func` body, `.param` text and probe alias.
///
/// The evaluator reaches data only through `Plot::column(key)` with `key` = the probe's
/// lower-cased `v(inner)`/`i(inner)` (inner = a whitespace-free piece of one of those texts),
/// its LTspice spelling (`v(u1:n007)`, fs-out `lt_probe`), its flattened spelling (path
/// segments get an `x` prefix, the last segment is kept) or a
/// probe alias. So a column whose last name segment (after `.`, `:`, `,`) does not occur in the
/// lower-cased, whitespace-free texts can never be looked up. [`finish_job_owned`] still
/// re-measures a step with every column when any result is an error (a missing column shows
/// up as one), so a gap in this argument costs time, not results.
pub fn meas_columns(specs: &[MeasSpec], envs: &[MeasEnv], columns: &[String]) -> Vec<bool> {
    meas_keep(&meas_text(specs, envs.iter()), columns)
}

/// The columns the `.meas` cards of a transient read, known before the run: those a card or a
/// `.func` names as they are (`v(a,b)`: both). `None` when a name is no column as it stands (an
/// alias, another spelling, an argument, a missing vector): then the cards may reach any.
pub fn meas_reads(cards: &[MeasCard], env: &MeasEnv, columns: &[String]) -> Option<Vec<bool>> {
    let mut keep = vec![false; columns.len()];
    let mut read = |t: &str| {
        let t = t.to_lowercase();
        let pair = (t.strip_prefix("v(").and_then(|s| s.strip_suffix(')')))
            .and_then(|s| s.split_once(','))
            .map(|(a, b)| [format!("v({a})"), format!("v({b})")]);
        pair.unwrap_or([t.clone(), t]).iter().all(|n| {
            let mut found = n == "v(0)";
            for (k, _) in (keep.iter_mut().zip(columns)).filter(|(_, c)| c.to_lowercase() == *n) {
                (*k, found) = (true, true);
            }
            found
        })
    };
    let (specs, _, _) = parse_cards(cards, AnalysisKind::Tran, env);
    let texts = specs.iter().flat_map(|s| s.texts());
    let known = texts.chain(env.funcs.iter().map(|f| &f.2)).all(|t| {
        let n = crate::meas::expr::parse(t);
        n.is_ok_and(|n| !crate::meas::expr::any_probe(&n, &mut |t| !read(t)))
    });
    let plain =
        env.probe_map.is_empty() && (env.params.iter()).all(|p| matches!(p.1, ParamDef::Value(_)));
    (known && plain).then_some(keep)
}

/// The lower-cased, whitespace-free texts [`meas_columns`] searches, NUL separated, each once
/// (the steps of a sweep mostly share theirs).
fn meas_text<'a, 'b: 'a>(specs: &'a [MeasSpec], envs: impl Iterator<Item = &'b MeasEnv>) -> String {
    let mut text = String::new();
    let mut seen = std::collections::HashSet::new();
    let mut add = |s: &'a str| {
        if seen.insert(s) {
            text.extend(s.to_lowercase().chars().filter(|c| !c.is_whitespace()));
            text.push('\u{0}');
        }
    };
    for s in specs {
        add(&s.name);
        add(&s.line);
        for t in [&s.expr, &s.at, &s.from, &s.to].into_iter().flatten() {
            add(t);
        }
        for c in [&s.when, &s.trig, &s.targ].into_iter().flatten() {
            for t in [&c.lhs, &c.rhs, &c.at, &c.td, &c.count]
                .into_iter()
                .flatten()
            {
                add(t);
            }
        }
    }
    for e in envs {
        for (_, p) in &e.params {
            if let ParamDef::Text(t) = p {
                add(t);
            }
        }
        for (_, args, body) in &e.funcs {
            for a in args {
                add(a);
            }
            add(body);
        }
        for (a, b) in &e.probe_map {
            add(a);
            add(b);
        }
    }
    text
}

/// Per column: its last name segment occurs in `text` (see [`meas_columns`]).
fn meas_keep(text: &str, columns: &[String]) -> Vec<bool> {
    columns
        .iter()
        .map(|name| {
            let low: String = name
                .to_lowercase()
                .chars()
                .filter(|c| !c.is_whitespace())
                .collect();
            let inner = match (low.find('('), low.rfind(')')) {
                (Some(a), Some(b)) if a < b => &low[a + 1..b],
                _ => low.as_str(),
            };
            let leaf = inner.rsplit([',', '.', ':']).next().unwrap_or("");
            leaf.is_empty() || text.contains(leaf)
        })
        .collect()
}

/// Evaluate the measurements for every step. `envs[k]` holds step k's parameters.
pub fn measure_steps(
    specs: &[MeasSpec],
    steps: &[Vec<Plot>],
    envs: &[MeasEnv],
) -> Vec<Vec<MeasResult>> {
    steps
        .iter()
        .zip(envs)
        .map(|(plots, env)| {
            let mut p = Plots::default();
            for pl in plots {
                p.set(pl);
            }
            evaluate(specs, p, env)
        })
        .collect()
}

/// Write the `.raw` file for one analysis over all steps (stepped flag when more than one).
/// Values are written as float32 unless `double`; the axis as double.
pub fn write_raw_file(
    path: &Path,
    title: &str,
    date: &str,
    plots: &[&Plot],
    offset: f64,
    double: bool,
) -> std::io::Result<()> {
    let Some(first) = plots.first() else {
        return Ok(());
    };
    let vars: Vec<(String, String)> = first
        .names
        .iter()
        .enumerate()
        .map(|(i, n)| {
            let t = if Some(i) == first.axis {
                match first.kind {
                    AnalysisKind::Tran => "time".to_string(),
                    AnalysisKind::Ac | AnalysisKind::Noise | AnalysisKind::Hb => {
                        "frequency".to_string()
                    }
                    _ => "voltage".to_string(),
                }
            } else {
                var_type(n).to_string()
            };
            (n.clone(), t)
        })
        .collect();
    let mut h = RawHeader::for_kind(first.kind, title, date, vars);
    h.stepped = plots.len() > 1;
    h.double = double;
    h.offset = offset;
    let cols: Vec<Column> = (0..first.cols.len())
        .map(|i| match &first.cols[i] {
            Column::Real(_) => Column::Real(
                plots
                    .iter()
                    .flat_map(|p| match &p.cols[i] {
                        Column::Real(v) => v.clone(),
                        Column::Complex(v) => v.iter().map(|z| z.re).collect(),
                    })
                    .collect(),
            ),
            Column::Complex(_) => Column::Complex(
                plots
                    .iter()
                    .flat_map(|p| match &p.cols[i] {
                        Column::Complex(v) => v.clone(),
                        Column::Real(v) => v.iter().map(|&x| crate::plot::C64::real(x)).collect(),
                    })
                    .collect(),
            ),
        })
        .collect();
    let mut f = std::io::BufWriter::new(std::fs::File::create(path)?);
    write_raw(&mut f, &h, &cols)?;
    std::io::Write::flush(&mut f)
}

/// The `.raw` variables of an analysis: the axis (none for the operating point) and the
/// columns, with LTspice's types.
fn raw_vars(d: &AnalysisData, columns: &[String]) -> Vec<(String, String)> {
    let kind = d.kind;
    let mut vars = Vec::with_capacity(columns.len() + 1);
    if let Some(a) = &d.axis {
        vars.push(a.clone());
    } else if !matches!(kind, AnalysisKind::Op | AnalysisKind::Tf) {
        let t = match kind {
            AnalysisKind::Tran => "time",
            AnalysisKind::Ac | AnalysisKind::Noise | AnalysisKind::Hb => "frequency",
            _ => "voltage",
        };
        vars.push((axis_name(kind).to_string(), t.to_string()));
    }
    vars.extend(columns.iter().map(|n| {
        let t = d
            .var_types
            .iter()
            .find(|(v, _)| v == n)
            .map_or_else(|| var_type(n).to_string(), |(_, t)| t.clone());
        (n.clone(), t)
    }));
    vars
}

/// One step point's rows for [`write_raw_rows_file`]: analysis, rows, swept values.
type RowsStep<'a> = (&'a AnalysisData, &'a RowStore, &'a [(String, f64)]);

/// [`write_raw_file`] from row-major analyses (one per `.step` point, streamed in order):
/// the same bytes for the same values. `parts` carry their step point's swept values.
/// The `.raw` header of a run from its first point (analysis, columns, swept values), and
/// whether the points get a lead variable (stepped `.op`/`.tf`). The file writer and
/// the raw stream ([`stream_begin`]) both take it from here.
fn raw_header(
    job: &JobSpec,
    first: &AnalysisData,
    columns: &[String],
    first_values: &[(String, f64)],
    stepped: bool,
    offset: f64,
) -> (RawHeader, bool) {
    let (title, date, double) = (&job.title, &job.date, job.raw_double);
    let mut vars = raw_vars(first, columns);
    // a stepped run without an axis (`.op`, `.tf`) gets the step value as its first variable
    let lead = (stepped && axis_offset(first.kind, 0.0).is_none())
        .then(|| step_column(first_values))
        .flatten();
    if let Some((name, ty, _)) = &lead {
        vars.insert(0, (name.clone(), ty.to_string()));
    }
    let mut h = RawHeader::for_kind(first.kind, title, date, vars);
    h.extra = first.raw_extra.clone();
    h.log = first.axis_log;
    h.linear = first.axis_linear;
    h.reverse = first.reverse;
    h.stepped = stepped;
    h.double = double;
    h.nocompression |= job.plotwinsize0;
    h.offset = offset;
    (h, lead.is_some())
}

/// A raw stream point's begin ([`crate::fsrs::PointBegin`]) before its first row: its record
/// shape and, for point 0, the run's header, exactly as the file writer derives them.
/// `d` is the point's analysis without rows (kind, tstart, axis, flags, extra header lines,
/// variable types).
#[allow(clippy::too_many_arguments)]
pub fn stream_begin(
    job: &JobSpec,
    d: &AnalysisData,
    columns: &[String],
    complex_rows: bool,
    values: &[(String, f64)],
    stepped: bool,
    first_point: bool,
) -> crate::fsrs::PointBegin {
    let offset = if d.kind == AnalysisKind::Tran {
        d.tstart
    } else {
        0.0
    };
    let (h, lead) = raw_header(job, d, columns, values, stepped, offset);
    let shape = crate::fsrs::RecordShape {
        double: h.double,
        complex: h.complex,
        nvars: h.vars.len(),
        axis_offset: axis_offset(d.kind, d.tstart),
        lead: lead.then(|| step_column(values).map_or(fs_spec::NAN, |(_, _, v)| v)),
        complex_rows,
    };
    crate::fsrs::PointBegin {
        shape,
        header: first_point.then_some(h),
    }
}

fn write_raw_rows_file(
    path: &Path,
    job: &JobSpec,
    parts: &[RowsStep<'_>],
    offset: f64,
    threads: usize,
) -> std::io::Result<()> {
    let Some(&(first, first_rows, first_values)) = parts.first() else {
        return Ok(());
    };
    let stepped = parts.len() > 1;
    let (h, lead) = raw_header(
        job,
        first,
        first_rows.columns(),
        first_values,
        stepped,
        offset,
    );
    let lead = lead.then_some(());
    // a step whose devices stand in another order: its rows in the order of the header
    let turned: Vec<Option<RowStore>> = (parts.iter())
        .map(|&(_, rows, _)| {
            if rows.columns() == first_rows.columns() {
                return Ok(None);
            }
            rows.in_order(first_rows.columns()).map(Some)
        })
        .collect::<Result<_, _>>()
        .map_err(std::io::Error::other)?;
    let rp: Vec<RowsPart> = parts
        .iter()
        .zip(&turned)
        .map(|(&(d, rows, values), turned)| RowsPart {
            rows: turned.as_ref().unwrap_or(rows),
            axis_offset: axis_offset(d.kind, d.tstart),
            // every step point lists the same sweeps in the same order
            lead: lead
                .as_ref()
                .map(|_| step_column(values).map_or(fs_spec::NAN, |(_, _, v)| v)),
        })
        .collect();
    let mut f = std::fs::File::create(path)?;
    crate::raw::write_raw_rows_file_par(&f, &h, &rp, threads)?;
    std::io::Write::flush(&mut f)
}

/// The `.meas` cards of a job and the columns they can read.
#[derive(Debug)]
struct MeasSel {
    specs: Vec<MeasSpec>,
    /// [`meas_text`] of the cards and every step's names.
    text: String,
    /// The selection per distinct column list (the same for every step of a sweep).
    keeps: std::sync::Mutex<Vec<(Vec<String>, Keep)>>,
}

type Keep = std::sync::Arc<[bool]>;

impl MeasSel {
    fn new<'a>(specs: Vec<MeasSpec>, envs: impl Iterator<Item = &'a MeasEnv>) -> MeasSel {
        let text = if specs.is_empty() {
            String::new()
        } else {
            meas_text(&specs, envs)
        };
        MeasSel {
            specs,
            text,
            keeps: std::sync::Mutex::default(),
        }
    }

    fn keep(&self, columns: &[String]) -> Keep {
        let mut keeps = self.keeps.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, k)) = keeps.iter().find(|(c, _)| c == columns) {
            return Keep::clone(k);
        }
        let k: Keep = meas_keep(&self.text, columns).into();
        keeps.push((columns.to_vec(), Keep::clone(&k)));
        k
    }
}

/// `.meas` of one step on its smoothed rows `v` (on [`AnalysisData::meas_rows`] where given),
/// and the switch spikes per measurement. No
/// plot is built when there are no specs; otherwise one plot per analysis with the values
/// `.meas` sees (float32-rounded unless double) and only the [`meas_columns`]. A step with an
/// error result is measured again with every column, so the column selection cannot change a
/// result.
fn measure_step(
    job: &JobSpec,
    sel: &MeasSel,
    s: &StepOutput,
    v: &[RowStore],
) -> Result<(Vec<MeasResult>, crate::meas::MeasNotes), String> {
    if sel.specs.is_empty() {
        return Ok((
            evaluate(&sel.specs, Plots::default(), &s.env),
            Default::default(),
        ));
    }
    let f32 = job.meas_precision == MeasPrecision::Float32;
    let build = |keep: bool| -> Result<Vec<Plot>, String> {
        s.data
            .iter()
            .zip(v)
            .map(|(d, r)| {
                let k = keep.then(|| sel.keep(r.columns()));
                let r = match &d.meas_rows {
                    Some(m) => {
                        m.check()?;
                        if m.columns() != r.columns() || m.len() != r.len() {
                            return Err("output: the unsmoothed .meas rows do not match".into());
                        }
                        m
                    }
                    None => r,
                };
                store_plot(d, r, f32, k.as_deref())
            })
            .collect()
    };
    // The switch-spike data rides along (the results are `evaluate`'s)
    let measure = |plots: &[Plot]| {
        let mut p = Plots::default();
        for pl in plots {
            p.set(pl);
        }
        let cx = crate::meas::SpikeCx {
            flips: &s.sw_flips,
            hj: s.sw_hj,
        };
        crate::meas::evaluate_spikes(&sel.specs, p, &s.env, cx)
    };
    let (r, k) = measure(&build(true)?);
    // an error, or a vector missing from the selected columns
    if r.iter().any(|m| {
        matches!(
            m.value,
            Err(Stop::Error(_)) | Err(Stop::Fail(FailReason::NoVector(_)))
        )
    }) {
        return Ok(measure(&build(false)?));
    }
    Ok((r, k))
}

/// Everything the output stage takes from one step's rows besides the `.raw` and the `.fra`
/// analysis ([`StepOutput::fra`]): plain results, small against the rows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PointPost {
    /// One result per `.meas` card.
    pub results: Vec<MeasResult>,
    /// The step's own notices: G6 Def Con ([`crate::log::defcon_notice`]) measurements
    /// that ordered by magnitude ([`crate::log::order_notices`]) switch
    /// spikes ([`crate::log::swspike_notice`]).
    pub notices: Vec<String>,
    /// The `.four` and `.print hb` lines of the log.
    pub fourier: Vec<String>,
    /// `.tran tstart > 0`: tstart and the last saved time on the measurement axis.
    pub saved: Option<(f64, f64)>,
}

/// [`PointPost`] of step `s` on its final rows `v`.
fn point_post(
    job: &JobSpec,
    sel: &MeasSel,
    s: &StepOutput,
    v: &[RowStore],
) -> Result<PointPost, String> {
    let (results, notes) = measure_step(job, sel, s, v)?;
    // G6 Def Con notice and the switch-spike notice: text only, after the
    // point's run messages
    let mut notices: Vec<String> = crate::log::defcon_notice(
        &s.defcon,
        s.defcon_count,
        s.defcon_final,
        &sel.specs,
        &results,
    )
    .into_iter()
    .collect();
    notices.extend(crate::log::swspike_notice(
        &sel.specs,
        &notes.spikes,
        s.sw_hj,
    ));
    notices.extend(crate::log::order_notices(&sel.specs, &notes.order));
    let tran = || (s.data.iter().zip(v)).find(|(d, _)| d.kind == AnalysisKind::Tran);
    // `.four` sees the stored values (float32 unless numdgt > 6), all columns of the transient
    let mut fourier = if s.fours.is_empty() {
        Vec::new()
    } else {
        let f32 = job.meas_precision == MeasPrecision::Float32;
        let plot = tran()
            .map(|(d, r)| store_plot(d, r, f32, None))
            .transpose()?;
        crate::four::log_lines(&s.fours, plot.as_ref())
    };
    if !s.hb_tables.is_empty() {
        let hb = (s.data.iter().zip(v)).find(|(d, _)| d.kind == AnalysisKind::Hb);
        let plot = hb.map(|(d, r)| store_plot(d, r, false, None)).transpose()?;
        for items in &s.hb_tables {
            let (lines, warnings) = crate::hb::table(items, plot.as_ref(), &s.env);
            fourier.extend(lines);
            notices.extend(warnings);
        }
    }
    if let Some(parts) = &s.parts {
        let hb = (s.data.iter().zip(v)).find(|(d, _)| d.kind == AnalysisKind::Hb);
        let plot = (hb.or_else(tran))
            // the values `.meas` reads
            .map(|(d, r)| store_plot(d, d.meas_rows.as_ref().unwrap_or(r), false, None))
            .transpose()?;
        let (lines, warnings) = crate::parts::table(parts, plot.as_ref());
        fourier.extend(lines);
        notices.extend(warnings);
    }
    let saved = tran().and_then(|(d, r)| {
        let last = *r.scale().last()?;
        (d.tstart > 0.0).then_some((d.tstart, last - d.tstart))
    });
    Ok(PointPost {
        results,
        notices,
        fourier,
        saved,
    })
}

/// The rows of analysis `d` as every consumer reads them: checked, smoothed ([`prepare`]), and
/// float32 only where every consumer stores or measures float32.
fn final_rows(job: &JobSpec, d: &AnalysisData, r: Option<RowStore>) -> Result<RowStore, String> {
    // rows streamed during the run are final: the output stage must not change them (the CLI
    // streams live only where the smoothing is streamed or none applies)
    if job.raw_stream.as_ref().is_some_and(|s| s.live) {
        let want = smooths(d.kind, job.method);
        if want && !r.as_ref().is_some_and(RowStore::smoothed) {
            return Err("raw stream: rows went out before the output smoothing".into());
        }
    }
    let p = prepare(d, r, job.method)?;
    if p.is_f32() && (job.raw_double || job.meas_precision == MeasPrecision::Double) {
        return Err("output: float32 rows, but the .raw or .meas needs double values".into());
    }
    Ok(p)
}

/// Measures the points of a `.step` run as each is done and frees its rows, so a run
/// holds the rows of the running points only. The results are those [`finish_job`] gets from the
/// kept rows: no `.meas`, `.four` or `.fra` card reads across steps, and what the cards of one
/// step share with the others (the parameters the cards are parsed with, the names that select
/// columns) is known before the run.
#[derive(Debug)]
pub struct PointPlan {
    job: JobSpec,
    sel: MeasSel,
    last: usize,
    /// The `.raw` is written from the rows afterwards ([`raw_point`]): they stay, as it has them.
    pub keep_rows: bool,
}

impl PointPlan {
    /// The plan of a run of `steps` steps with these settings. `last`: the names of the last
    /// step (its [`StepOutput::env`]), with which the cards are parsed. The names of the other
    /// steps differ in their values only, and a value selects no column ([`meas_columns`]).
    pub fn new(job: JobSpec, last: &MeasEnv, steps: usize) -> PointPlan {
        let (specs, _, _) = parse_cards(&job.meas, job.default_analysis, last);
        PointPlan {
            sel: MeasSel::new(specs, std::iter::once(last)),
            job,
            last: steps.saturating_sub(1),
            keep_rows: false,
        }
    }

    /// Measures step `k` (once: a step measured by a worker process keeps its results) and frees
    /// what only measuring reads. A failure is reported by [`finish_job`], where the kept rows
    /// would have reported it.
    pub fn run(&self, k: usize, s: &mut StepOutput) {
        if s.post.is_none() {
            s.post = Some(self.measure(s));
        }
        for d in &mut s.data {
            if !self.keep_rows {
                d.rows = None;
            }
            d.meas_rows = None;
            d.waves = Waveforms::default();
            d.vsource_nodes = Vec::new();
            d.breakpoint_rows = Vec::new();
        }
        s.defcon = Vec::new();
        s.sw_jumps = Vec::new();
        s.sw_free = Vec::new();
        s.sw_flips = Vec::new();
        // the log's cards are parsed with the last step's names
        if k != self.last {
            s.env = MeasEnv::default();
        }
    }

    fn measure(&self, s: &mut StepOutput) -> Result<PointPost, String> {
        let mut v = Vec::with_capacity(s.data.len());
        for d in &mut s.data {
            let r = d.rows.take();
            v.push(final_rows(&self.job, d, r)?);
        }
        let post = point_post(&self.job, &self.sel, s, &v)?;
        if !s.fras.is_empty() && s.fra.is_none() {
            s.fra = Some(fra_run(&s.fras, s.data.iter().zip(&v))?);
        }
        for (d, r) in s.data.iter_mut().zip(v) {
            d.rows = Some(r);
        }
        Ok(post)
    }
}

/// The rows `r` of point `k` (step `s`) go to the raw stream `hub`. The points come in order.
fn hub_rows(
    job: &JobSpec,
    hub: &std::sync::Arc<crate::fsrs::Hub>,
    (k, stepped): (usize, bool),
    (s, d, r): (&StepOutput, &AnalysisData, &RowStore),
) -> Result<(), String> {
    let (columns, cx) = (r.columns(), r.is_complex());
    let b = stream_begin(job, d, columns, cx, &s.values, stepped, k == 0);
    hub.columns(k, columns);
    let mut tap = crate::fsrs::PointTap::new(std::sync::Arc::clone(hub), k);
    tap.begin(b);
    let mut scale = r.scale().iter();
    r.for_each_row(|row| tap.row_any(*scale.next().expect("one per row"), row))?;
    tap.finish();
    Ok(())
}

/// Writes point `k` of a `.step` run that is measured already ([`PointPlan::keep_rows`]) and frees
/// its rows. False when it cannot be written: no later point may be, and [`finish_job`] reports it.
pub fn raw_point(
    job: &JobSpec,
    hub: &std::sync::Arc<crate::fsrs::Hub>,
    k: usize,
    s: &mut StepOutput,
) -> bool {
    if let (Some(Ok(_)), Some((d, r))) = (
        &s.post,
        s.data.first().and_then(|d| Some((d, d.rows.as_ref()?))),
    ) && let Err(e) = hub_rows(job, hub, (k, true), (s, d, r))
    {
        s.post = Some(Err(e));
    }
    s.data.iter_mut().for_each(|d| d.rows = None);
    matches!(s.post, Some(Ok(_)))
}

/// Write the `.log` file (UTF-16LE like LTspice).
pub fn write_log_file(
    path: &Path,
    info: &LogInfo,
    specs: &[MeasSpec],
    results: &[Vec<MeasResult>],
) -> std::io::Result<()> {
    std::fs::write(path, encode_utf16le(&log_text(info, specs, results)))
}

/// The `.log` of a run that failed after it started ("Outputs of a failed
/// run"; [`crate::log::failed_log_text`]): the job's header and option lines, then, stepped,
/// the `.step` line and messages of every finished point and the failing point's `.step` line
/// (`failing`), else the messages directly; then the failing point's `lines` and `fatal`.
pub fn write_failed_log(
    path: &Path,
    job: &JobSpec,
    finished: &[StepOutput],
    failing: Option<&[(String, f64)]>,
    lines: Vec<String>,
    fatal: &[String],
) -> std::io::Result<()> {
    let mut info = LogInfo {
        program: job.program.clone(),
        title: job.title.clone(),
        start_time: job.date.clone(),
        tnom: job.tnom,
        temp: job.temp,
        method: method_name(job.method).to_string(),
        option_lines: job.option_lines.clone(),
        ..LogInfo::default()
    };
    match failing {
        Some(values) => {
            info.steps = finished
                .iter()
                .map(|s| crate::log::StepInfo {
                    values: s.values.clone(),
                    messages: s.messages.clone(),
                })
                .chain(std::iter::once(crate::log::StepInfo {
                    values: values.to_vec(),
                    messages: lines,
                }))
                .collect();
        }
        None => info.messages = lines,
    }
    std::fs::write(
        path,
        encode_utf16le(&crate::log::failed_log_text(&info, fatal)),
    )
}

/// Per-job settings for [`finish_job`].
#[derive(Clone, Debug)]
pub struct JobSpec {
    pub title: String,
    pub meas: Vec<MeasCard>,
    /// Analysis a `.meas` without an analysis keyword refers to (the deck's first analysis).
    pub default_analysis: AnalysisKind,
    pub method: Option<Method>,
    pub tnom: f64,
    pub temp: f64,
    /// Write `.raw` values as f64 (`numdgt > 6` in LTspice).
    pub raw_double: bool,
    /// The deck sets `.options plotwinsize=0`: LTspice then flags `.op`/`.tf` raws
    /// `nocompression` too (probe devprobe/of3_opflag).
    pub plotwinsize0: bool,
    pub date: String,
    /// First log line.
    pub program: String,
    pub option_lines: Vec<String>,
    pub meas_precision: MeasPrecision,
    /// `.options meascplxfmt`.
    pub cplx_fmt: crate::log::CplxFmt,
    /// `.options measdgt`.
    pub meas_digits: crate::log::MeasDigits,
    /// Send the `.raw` as a raw stream (FSRS-1, [`crate::fsrs`], `fastspice --raw-stream`)
    /// instead of writing the raw path given to [`finish_job`]. `None`: the file (default).
    pub raw_stream: Option<RawStream>,
}

/// A run's raw stream target ([`JobSpec::raw_stream`]).
#[derive(Clone, Debug)]
pub struct RawStream {
    pub hub: std::sync::Arc<crate::fsrs::Hub>,
    /// The points' rows went out during the run (their stores' taps); else the output stage
    /// sends them, point by point.
    pub live: bool,
}

/// One `.step` point's data (one entry when the deck is not stepped).
#[derive(Clone, Debug, Default)]
pub struct StepOutput {
    /// Swept names and values (empty when not stepped).
    pub values: Vec<(String, f64)>,
    pub data: Vec<AnalysisData>,
    /// Names visible to `.meas` (parameters incl. the swept ones, `.func`s).
    pub env: MeasEnv,
    /// Run messages of this point (OP status, Def Con lines, warnings).
    pub messages: Vec<String>,
    /// G6 Def Con intervals of the point's transient (every one up to `G6_NOTICE_KEEP`; the
    /// log lists the first 16), their count and the final time: the Def Con notice
    /// ([`crate::log::defcon_notice`], G6).
    pub defcon: Vec<(f64, f64)>,
    pub defcon_count: u64,
    pub defcon_final: f64,
    /// switch-peak notice (output only): the accepted times of switch state jumps into a
    /// capacitance-free node group and those groups' nodes (name, anchor component;
    /// [`crate::log::swpeak_hits`]).
    pub sw_jumps: Vec<f64>,
    pub sw_free: Vec<(String, u32)>,
    /// switch-spike notice (output only): the hard S/W switch flips `[t_p, t_f, h_ref]`
    /// (the accepted step `(t_p, t_f]` crossed the flip; `h_ref` the step resolution there) and
    /// the `.options fs_swloc` jump step, 0 when the location was not in force
    /// ([`crate::meas::switch_spike`]).
    pub sw_flips: Vec<[f64; 3]>,
    pub sw_hj: f64,
    /// run-level notice (output only): with the switch-crossing location off
    /// (`fs_swloc=0`), the flips of hard switches whose closure is a capacitive spike
    /// ([`crate::log::swloc_off_notice`]).
    pub sw_capflips: u64,
    /// The `.hb` solution of this point has a WARNING of its own (too few harmonics, not
    /// stable, not checked): its `.meas hb` functions say so ([`crate::meas::hb::across`]).
    pub hb_doubt: bool,
    /// `.hb ... save`: this point's part of `<deck>.hbs` ([`fs_ir::hbfile`]).
    pub saved: String,
    /// The files of this point's `.savebias` and `.wave` cards: name on the card and bytes. The caller writes
    /// them.
    pub files: Vec<(String, Vec<u8>)>,
    /// `.four` cards of this point (the circuit's `fours`; [`crate::four`]).
    pub fours: Vec<fs_ir::FourCard>,
    /// The items of each `.print hb` card (the circuit's `hb_tables`; [`crate::hb::table`]).
    pub hb_tables: Vec<Vec<String>>,
    /// The `.print parts` table of this point ([`crate::parts::table`]).
    pub parts: Option<crate::parts::PartsJob>,
    /// `@` FRA devices of a `.fra` analysis (the circuit's `fras`; [`crate::fra`]).
    pub fras: Vec<fs_ir::FraDev>,
    /// Their analysis when it is done already ([`analyze_fra`], at the end of the point); else
    /// [`finish_job`] does it.
    pub fra: Option<crate::fra::FraRun>,
    /// The step's measurements when they are done already and its rows are gone
    /// ([`PointPlan::run`]); else [`finish_job`] makes them. `Err`: the failure it reports.
    pub post: Option<Result<PointPost, String>>,
}

/// What [`finish_job`] produced.
#[derive(Clone, Debug)]
pub struct JobResult {
    pub specs: Vec<MeasSpec>,
    /// `results[k][i]`: step k, measurement i.
    pub results: Vec<Vec<MeasResult>>,
    pub diags: Vec<MeasDiag>,
    /// `notices[k]`: step k's G6 Def Con notice ([`crate::log::defcon_notice`])
    /// switch-spike notice ([`crate::log::swspike_notice`]), also in the `.log`, for the
    /// caller's stderr.
    pub notices: Vec<Vec<String>>,
    /// `fra[k]`: step k's `.fra` analysis (empty without `.fra`).
    pub fra: Vec<crate::fra::FraRun>,
    /// Seconds spent smoothing the stored rows and evaluating `.meas`, `.four` and `.fra`
    /// (timing only, never part of an output's bytes except the elapsed line). Points
    /// measured during the run ([`PointPlan`]) are not in it.
    pub meas_s: f64,
    /// The `.log`'s `Total elapsed time` in seconds: the caller's `elapsed_s` plus this call's
    /// time up to the `.log` write (`elapsed_s` when no `.log` is written).
    pub log_elapsed_s: f64,
}

/// Smooth, measure and write one job's outputs. The `.raw` holds the first analysis of every
/// step (stepped flag when there are several); the `.log` the run messages and `.meas` results.
/// `elapsed_s` is the job's time before this call; the `.log`'s `Total elapsed time` adds the
/// time spent here up to the `.log` write (smoothing, `.meas`, `.four`, `.fra`, the `.raw`)
/// so it covers the whole job.
pub fn finish_job(
    job: &JobSpec,
    steps: &[StepOutput],
    raw_path: Option<&Path>,
    log_path: Option<&Path>,
    elapsed_s: f64,
) -> std::io::Result<JobResult> {
    let rows = steps
        .iter()
        .map(|s| s.data.iter().map(|d| d.rows.clone()).collect())
        .collect();
    finish_impl(job, steps, rows, raw_path, log_path, elapsed_s, 1)
}

/// [`finish_job`] taking the steps by value: the row stores are smoothed in place and dropped
/// as soon as the outputs are written (the CLI's path; no copy of the data).
pub fn finish_job_owned(
    job: &JobSpec,
    steps: Vec<StepOutput>,
    raw_path: Option<&Path>,
    log_path: Option<&Path>,
    elapsed_s: f64,
) -> std::io::Result<JobResult> {
    finish_job_owned_par(job, steps, raw_path, log_path, elapsed_s, 1)
}

/// [`finish_job_owned`] writing the `.raw` of a stepped run with up to `threads` threads (the
/// steps' records at their offsets in parallel; the same bytes).
pub fn finish_job_owned_par(
    job: &JobSpec,
    mut steps: Vec<StepOutput>,
    raw_path: Option<&Path>,
    log_path: Option<&Path>,
    elapsed_s: f64,
    threads: usize,
) -> std::io::Result<JobResult> {
    let rows = steps
        .iter_mut()
        .map(|s| s.data.iter_mut().map(|d| d.rows.take()).collect())
        .collect();
    finish_impl(job, &steps, rows, raw_path, log_path, elapsed_s, threads)
}

/// The `FASTSPICE_SWPEAK_TRACE` lines of a job (diagnostic; write errors are ignored:
/// the trace never changes a result).
fn swpeak_trace(
    path: &std::ffi::OsStr,
    log_path: Option<&Path>,
    steps: &[StepOutput],
    stores: &[Vec<RowStore>],
    specs: &[MeasSpec],
    results: &[Vec<crate::meas::MeasResult>],
) {
    use std::io::Write;
    let mut lines = String::new();
    let deck = log_path.map_or_else(String::new, |p| p.display().to_string());
    for (k, ((s, v), r)) in steps.iter().zip(stores).zip(results).enumerate() {
        let Some(tran) = s
            .data
            .iter()
            .zip(v)
            .find(|(d, _)| d.kind == AnalysisKind::Tran)
            .map(|(_, r)| r)
        else {
            continue;
        };
        let hits = crate::log::swpeak_hits(&s.sw_jumps, &s.sw_free, tran.scale(), specs, r);
        lines.push_str(&format!(
            "SWPEAK-STEP\t{deck}\t{k}\tjumps={}\tfree={}\thits={}\n",
            s.sw_jumps.len(),
            s.sw_free.len(),
            hits.len()
        ));
        for h in hits {
            lines.push_str(&format!(
                "SWPEAK\t{deck}\t{k}\t{}\t{:?}\tx={:e}\ttf={:e}\tsamples={}\tnodes={}\tanchor_pair={}\tvalue={:?}\n",
                r[h.meas].name,
                specs[h.meas].op,
                h.x,
                h.t_jump,
                h.samples,
                h.nodes.join(","),
                h.anchor_pair,
                r[h.meas].value
            ));
        }
    }
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = f.write_all(lines.as_bytes());
    }
}

fn invalid(e: String) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, e)
}

/// The output pipeline; `rows[k][a]` is step k's analysis a in row-major form if the caller
/// has it (else converted from the analysis' `waves`).
fn finish_impl(
    job: &JobSpec,
    steps: &[StepOutput],
    rows: Vec<Vec<Option<RowStore>>>,
    raw_path: Option<&Path>,
    log_path: Option<&Path>,
    elapsed_s: f64,
    threads: usize,
) -> std::io::Result<JobResult> {
    // The `.log`'s elapsed time covers this call up to the `.log` write
    let t_in = std::time::Instant::now();
    // `FASTSPICE_PHASES=1` (diagnostic, stderr only): the walls of the output steps
    let mut ph = Phases::new();
    let last_env = steps.last().map(|s| s.env.clone()).unwrap_or_default();
    let (specs, diags, brace_warnings) = parse_cards(&job.meas, job.default_analysis, &last_env);
    // a point measured during the run has no rows any more ([`PointPlan`])
    let raw_reads_rows = raw_path.is_some() && !job.raw_stream.as_ref().is_some_and(|s| s.live);
    let gone = |(s, r): (&StepOutput, &Vec<Option<RowStore>>)| {
        matches!(s.post, Some(Ok(_))) && r.iter().any(Option::is_none)
    };
    if steps.iter().zip(&rows).any(gone) && (raw_reads_rows || steps.len() == 1) {
        return Err(invalid(
            "output: a point's rows are gone, but the .raw or .log needs them".into(),
        ));
    }
    // every analysis checked and smoothed before anything is written (an error leaves no file)
    let mut stores: Vec<Vec<RowStore>> = Vec::with_capacity(steps.len());
    for (s, r) in steps.iter().zip(rows) {
        let v = match &s.post {
            Some(Err(e)) => Err(e.clone()),
            Some(Ok(_)) if gone((s, &r)) => Ok(Vec::new()),
            _ => (s.data.iter().zip(r))
                .map(|(d, r)| final_rows(job, d, r))
                .collect(),
        };
        stores.push(v.map_err(invalid)?);
    }
    ph.mark("prepare");
    let sel = MeasSel::new(
        specs,
        steps.iter().filter(|s| s.post.is_none()).map(|s| &s.env),
    );
    let mut results: Vec<Vec<MeasResult>> = Vec::with_capacity(steps.len());
    let mut notices: Vec<Vec<String>> = Vec::with_capacity(steps.len());
    let mut fourier: Vec<Vec<String>> = Vec::with_capacity(steps.len());
    let mut saved = None;
    for (k, (s, v)) in steps.iter().zip(&stores).enumerate() {
        let p = match &s.post {
            Some(p) => p.clone(),
            None => point_post(job, &sel, s, v),
        }
        .map_err(invalid)?;
        results.push(p.results);
        notices.push(p.notices);
        fourier.push(p.fourier);
        if k == 0 {
            saved = p.saved;
        }
    }
    let specs = sel.specs;
    if specs.iter().any(|s| s.hb.is_some()) {
        let mut all: Vec<crate::meas::hb::HbStep<'_>> = (steps.iter().zip(&mut results))
            .zip(notices.iter_mut().zip(&mut fourier))
            .map(|((s, results), (notices, log))| crate::meas::hb::HbStep {
                values: &s.values,
                doubt: s.hb_doubt,
                results,
                notices,
                log,
            })
            .collect();
        crate::meas::hb::across(&specs, &mut all);
    }
    // the `fs_swloc=0` notice once per run (first step with a capacitive switch closure)
    if let Some(i) = steps.iter().position(|s| s.sw_capflips > 0) {
        notices[i].push(crate::log::swloc_off_notice(steps[i].sw_capflips));
    }
    // switch-peak candidates (output only): `FASTSPICE_SWPEAK_TRACE=<file>` appends one
    // line per candidate (diagnostic counter; nothing else reads them yet)
    if let Some(path) = std::env::var_os("FASTSPICE_SWPEAK_TRACE") {
        swpeak_trace(&path, log_path, steps, &stores, &specs, &results);
    }
    ph.mark("meas");
    // `.fra`: the DFT over the doubles of each point's transient, unless the point did it
    // at its end
    let mut fra: Vec<crate::fra::FraRun> = Vec::new();
    if steps.iter().any(|s| !s.fras.is_empty()) {
        for (s, v) in steps.iter().zip(&stores) {
            fra.push(match &s.fra {
                Some(r) => r.clone(),
                None => fra_run(&s.fras, s.data.iter().zip(v)).map_err(invalid)?,
            });
        }
        let runs: Vec<(&[fs_ir::FraDev], &crate::fra::FraRun)> =
            steps.iter().map(|s| &s.fras[..]).zip(&fra).collect();
        for (n, w) in notices.iter_mut().zip(crate::fra::margin_notices(&runs)) {
            n.extend(w);
        }
        if steps.len() > 1 {
            for (n, w) in notices.iter_mut().zip(crate::fra::step_notices(&runs)) {
                n.extend(w);
            }
        }
        // a raw stream's target (`-`, a FIFO) names no file to put the `.fra` raws next to
        // (the live `.raw` file does)
        let raw_stem = raw_path.filter(|_| job.raw_stream.as_ref().is_none_or(|s| s.hub.is_file()));
        if let Some(stem) = raw_stem.or(log_path).map(|p| p.with_extension("")) {
            crate::fra::write_raws(&stem, &runs, &job.title, &job.date)?;
        }
    }
    let meas_s = t_in.elapsed().as_secs_f64();
    if let (Some(rs), Some(_)) = (&job.raw_stream, raw_path) {
        ph.mark("four");
        if !rs.live {
            // output phase: each point's rows in step order (the hub checks the order)
            let stepped = steps.len() > 1;
            for (k, (s, v)) in steps.iter().zip(&stores).enumerate() {
                let Some((d, r)) = s.data.first().zip(v.first()) else {
                    continue;
                };
                hub_rows(job, &rs.hub, (k, stepped), (s, d, r)).map_err(invalid)?;
            }
        }
        if let Some(e) = rs.hub.error() {
            return Err(std::io::Error::other(e));
        }
    } else if let Some(p) = raw_path {
        let first: Vec<RowsStep<'_>> = steps
            .iter()
            .zip(&stores)
            .filter_map(|(s, v)| {
                let (d, r) = s.data.first().zip(v.first())?;
                Some((d, r, &s.values[..]))
            })
            .collect();
        let offset = steps
            .first()
            .and_then(|s| s.data.first())
            .filter(|d| d.kind == AnalysisKind::Tran)
            .map_or(0.0, |d| d.tstart);
        ph.mark("four");
        write_raw_rows_file(p, job, &first, offset, threads)?;
    }
    // `.hb ... wave`: the waveforms next to the spectrum (a stream's target names no such file)
    let file = |rs: &RawStream| rs.hub.is_file();
    if let Some(p) = raw_path.filter(|_| job.raw_stream.as_ref().is_none_or(file)) {
        let waves: Vec<RowsStep<'_>> = (steps.iter().zip(&stores))
            .filter_map(|(s, v)| match (&s.data[..], &v[..]) {
                ([a, w], [_, r]) if (a.kind, w.kind) == (AnalysisKind::Hb, AnalysisKind::Tran) => {
                    Some((w, r, &s.values[..]))
                }
                _ => None,
            })
            .collect();
        let title = job.title.trim_start_matches("* ");
        let job = JobSpec {
            title: format!("{}{title}", crate::hb::WAVE_TITLE),
            ..job.clone()
        };
        let path = p.with_extension(crate::hb::WAVE_EXT);
        write_raw_rows_file(&path, &job, &waves, 0.0, threads)?;
    }
    // `.hb ... save` and `.tran ... save`: a point without a solution has no part in the file
    if let Some(p) = raw_path.or(log_path)
        && steps.iter().any(|s| !s.saved.is_empty())
    {
        let all: String = steps.iter().map(|s| s.saved.as_str()).collect();
        let (text, ext) = if all.starts_with(".state") {
            let text = fs_ir::transtate::file(&all, crate::PRODUCT_VERSION);
            (text, fs_ir::transtate::EXT)
        } else {
            (fs_ir::hbfile::head() + &all, crate::hb::SAVE_EXT)
        };
        let path = p.with_extension(ext);
        std::fs::write(&path, text)
            .map_err(|e| std::io::Error::new(e.kind(), format!("{}: {e}", path.display())))?;
    }
    ph.mark("raw");
    let mut log_elapsed_s = elapsed_s;
    if let Some(p) = log_path {
        log_elapsed_s = elapsed_s + t_in.elapsed().as_secs_f64();
        let stepped = steps.len() > 1;
        let mut info = LogInfo {
            program: job.program.clone(),
            title: job.title.clone(),
            start_time: job.date.clone(),
            tnom: job.tnom,
            temp: job.temp,
            method: method_name(job.method).to_string(),
            option_lines: job.option_lines.clone(),
            preamble: brace_warnings,
            elapsed_s: log_elapsed_s,
            cplx_fmt: job.cplx_fmt,
            meas_digits: job.meas_digits,
            ..LogInfo::default()
        };
        for l in &diags {
            info.messages
                .push(format!("{}\n  Error: {}", l.card.to_lowercase(), l.message));
        }
        if let Some(n) = radian_trig_notice(&specs) {
            info.messages.push(format!("NOTICE: {n}"));
        }
        if stepped {
            let last = steps.len() - 1;
            info.steps = steps
                .iter()
                .zip(&fourier)
                .enumerate()
                .map(|(k, (s, f))| {
                    let mut messages = crate::fra::head_lines(&s.fras);
                    messages.extend(s.messages.iter().cloned());
                    messages.extend(fra.get(k).into_iter().flat_map(|r| r.skipped.clone()));
                    messages.extend(notices[k].iter().cloned());
                    messages.extend(f.iter().cloned());
                    // LTspice ends the last step's Fourier output one blank line earlier
                    // (probes four_l3, four_l7)
                    if k == last && !f.is_empty() && messages.last().is_some_and(String::is_empty) {
                        messages.pop();
                    }
                    crate::log::StepInfo {
                        values: s.values.clone(),
                        messages,
                    }
                })
                .collect();
            let runs: Vec<_> = steps.iter().map(|s| &s.fras[..]).zip(&fra).collect();
            info.fra_tables = crate::fra::step_tables(&runs, job.meas_digits.0);
        } else if let Some(s) = steps.first() {
            info.messages.extend(crate::fra::head_lines(&s.fras));
            info.messages.extend(s.messages.iter().cloned());
            info.messages.extend(notices[0].iter().cloned());
            info.fourier = fourier.first().cloned().unwrap_or_default();
            info.fra_tail = fra.first().map_or_else(Vec::new, |r| r.tail_lines(&s.fras));
            // `.op` decks print the operating point table (the last row, double)
            if let Some(op) = s
                .data
                .iter()
                .zip(&stores[0])
                .find_map(|(d, r)| (d.kind == AnalysisKind::Op).then_some(r))
            {
                info.op_table = Some(match op.len().checked_sub(1) {
                    Some(last) => op
                        .columns()
                        .iter()
                        .zip(op.values(last).to_f64())
                        .map(|(n, x)| (n.clone(), x, var_type(n).to_string()))
                        .collect(),
                    None => Vec::new(),
                });
            }
        }
        write_log_file(p, &info, &specs, &results)?;
    }
    ph.mark("log");
    ph.print();
    // A measurement FAILed on a vector not in the data (as LTspice, whose log says only
    // FAIL'ed) is named on stderr, once per card (the first step that misses it)
    let mut diags = diags;
    if let Some(n) = radian_trig_notice(&specs) {
        diags.push(MeasDiag {
            key: "meas:degrees",
            card: (specs.iter())
                .find(|s| s.radian_trig_hint())
                .map_or_else(String::new, |s| s.line.clone()),
            message: n,
        });
    }
    for (i, spec) in specs.iter().enumerate() {
        let missing = results
            .iter()
            .find_map(|r| match r.get(i).map(|m| &m.value) {
                Some(Err(Stop::Fail(FailReason::NoVector(v)))) => Some(v.clone()),
                _ => None,
            });
        if let Some(v) = missing {
            diags.push(MeasDiag {
                key: "meas:novector",
                card: spec.line.clone(),
                message: format!("vector {v} not in the data: the measurement FAILs (as LTspice)"),
            });
        }
    }
    // With `.tran ... tstart > 0`, LTspice 17.2.4 measures on `time - tstart` over the
    // saved rows only (probe tests/decks/meas/meaststart: FROM/TO/AT given in absolute time
    // beyond the saved span FAIL), and so does fastspice. Say why on stderr, once per card.
    if let Some((tstart, span)) = saved {
        for (i, spec) in specs.iter().enumerate() {
            let out_of_range = spec.analysis == AnalysisKind::Tran
                && results.iter().any(|r| {
                    matches!(
                        r.get(i).map(|m| &m.value),
                        Some(Err(Stop::Fail(FailReason::OutOfRange)))
                    )
                });
            if out_of_range {
                diags.push(MeasDiag {
                    key: "meas:tstart-axis",
                    card: spec.line.clone(),
                    message: format!(
                        "FROM/TO/AT outside the saved time 0..{} s: with .tran tstart = {} s \
                         the measurement axis is time - tstart (as LTspice); the \
                         measurement FAILs",
                        crate::fmt::g6(span),
                        crate::fmt::g6(tstart)
                    ),
                });
            }
        }
    }
    Ok(JobResult {
        specs,
        results,
        diags,
        notices,
        fra,
        meas_s,
        log_elapsed_s,
    })
}

/// Output step walls for `FASTSPICE_PHASES=1` (diagnostic only: stderr, never the outputs).
struct Phases {
    on: bool,
    t: std::time::Instant,
    marks: Vec<(&'static str, f64)>,
}

impl Phases {
    fn new() -> Phases {
        Phases {
            on: std::env::var_os("FASTSPICE_PHASES").is_some(),
            t: std::time::Instant::now(),
            marks: Vec::new(),
        }
    }

    fn mark(&mut self, name: &'static str) {
        if self.on {
            let now = std::time::Instant::now();
            self.marks
                .push((name, now.duration_since(self.t).as_secs_f64()));
            self.t = now;
        }
    }

    fn print(&self) {
        if self.on {
            let parts: Vec<String> = self
                .marks
                .iter()
                .map(|(n, s)| format!("{n} {s:.6}"))
                .collect();
            // in one write: other processes of the run share stderr
            let line = format!("fastspice: phases output: {}\n", parts.join(" "));
            let _ = std::io::Write::write_all(&mut std::io::stderr().lock(), line.as_bytes());
        }
    }
}

/// `ctime`-style UTC time (`Thu Oct  8 14:31:51 2026`), without a libc dependency.
pub fn ctime_utc(t: std::time::SystemTime) -> String {
    let secs = t
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs()) as i64;
    let days = secs.div_euclid(86400);
    let sod = secs.rem_euclid(86400);
    // civil from days (H. Hinnant)
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    const WD: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    const MON: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    format!(
        "{} {} {:>2} {:02}:{:02}:{:02} {}",
        WD[days.rem_euclid(7) as usize],
        MON[(m - 1) as usize],
        d,
        sod / 3600,
        sod % 3600 / 60,
        sod % 60,
        y
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::log::{LogValue, decode_log, parse_log};
    use crate::meas::{Num, ParamDef};
    use fs_ir::output::RowSink as _;

    fn rc_waves(r: f64, tstart: f64) -> Waveforms {
        // exact RC step response sampled unevenly: v = 1 - exp(-t/(r*1e-7))
        let mut w = Waveforms {
            analysis: "tran".into(),
            columns: vec!["V(in)".into(), "V(out)".into()],
            ..Waveforms::default()
        };
        w.data = vec![vec![], vec![]];
        let mut t = 0.0;
        let mut h = 1e-7;
        while t <= 2e-3 + 1e-12 {
            if t >= tstart {
                w.scale.push(t);
                w.data[0].push(1.0);
                w.data[1].push(1.0 - fs_libm::exp(-t / (r * 1e-7)));
            }
            t += h;
            h = fs_spec::fmin(h * 1.3, 2e-6);
        }
        w
    }

    /// One MEAS-DEG notice per deck naming the first flagged cards; none without them.
    #[test]
    fn radian_trig_notice_names_cards() {
        let p = |s: &str| crate::meas::parse_meas(s, AnalysisKind::Tran).unwrap();
        let plain = [
            p(".meas tran a AVG V(x)*time"),
            p(".meas tran b FIND sin(V(x)) AT 1u"),
        ];
        assert_eq!(radian_trig_notice(&plain), None);
        let mut specs = plain.to_vec();
        for n in ["s1", "c1", "s2", "c2", "s3"] {
            specs.push(p(&format!(".meas tran {n} AVG V(x)*sin(2*pi*1k*time)")));
        }
        let n = radian_trig_notice(&specs).unwrap();
        assert!(
            n.starts_with("MEAS-DEG: .meas s1 (also c1, s2 and 2 more) applies sin/cos/tan"),
            "{n}"
        );
        let n = radian_trig_notice(&specs[..5]).unwrap();
        assert!(
            n.starts_with("MEAS-DEG: .meas s1 (also c1, s2) applies"),
            "{n}"
        );
    }

    /// A `.meas` on a vector that is not in the data FAILs as in LTspice 17.2.4 (public
    /// probe tests/decks/meas/novec.net: `miss1`, `miss2` and the TRIG/TARG `dep`
    /// print `Measurement "x" FAIL'ed`, the others their values, no error text in the log);
    /// stderr names the vector once per card (`meas:novector`).
    #[test]
    fn missing_vector_fails_as_ltspice() {
        let dir = std::env::temp_dir().join(format!("fs-out-novec-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let cards = [
            ".meas TRAN ok1 WHEN V(out)=0.5 RISE=1",
            ".meas TRAN miss1 WHEN V(clk)=0.5 TD=24u RISE=1",
            ".meas TRAN miss2 FIND V(nonode) AT 1m",
            ".meas TRAN dep TRIG V(clk) VAL=0.5 RISE=1 TARG V(out) VAL=0.6 RISE=1",
            ".meas TRAN ok2 PARAM ok1*2",
        ];
        let job = JobSpec {
            title: "* novec".into(),
            meas: (cards.iter())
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
            plotwinsize0: false,
            date: "Thu Oct 15 23:05:17 2026".into(),
            program: "fastspice test".into(),
            option_lines: vec![],
            meas_precision: MeasPrecision::Double,
            cplx_fmt: Default::default(),
            meas_digits: Default::default(),
            raw_stream: None,
        };
        let steps = vec![StepOutput {
            data: vec![AnalysisData {
                kind: AnalysisKind::Tran,
                waves: rc_waves(1e3, 0.0),
                tstart: 0.0,
                ..AnalysisData::default()
            }],
            ..StepOutput::default()
        }];
        let log = dir.join("novec.log");
        let res = finish_job(&job, &steps, None, Some(&log), 0.5).unwrap();
        let text = decode_log(&std::fs::read(&log).unwrap());
        std::fs::remove_dir_all(&dir).ok();
        for m in ["miss1", "miss2", "dep"] {
            assert!(
                text.contains(&format!("Measurement \"{m}\" FAIL'ed")),
                "{m}: {text}"
            );
        }
        assert!(text.contains("ok1: v(out)=0.5 AT "), "{text}");
        assert!(text.contains("ok2: ok1*2="), "{text}");
        assert!(!text.contains("Error:"), "{text}");
        let nv: Vec<&str> = (res.diags.iter())
            .filter(|d| d.key == "meas:novector")
            .map(|d| d.message.as_str())
            .collect();
        assert_eq!(nv.len(), 3, "{:?}", res.diags);
        assert!(nv[0].starts_with("vector v(clk) not in the data"), "{nv:?}");
        assert!(
            nv[1].starts_with("vector v(nonode) not in the data"),
            "{nv:?}"
        );
    }

    /// `.meas` on a `.hb` result: one line of the spectrum, never a value between two lines.
    #[test]
    fn harmonic_balance_lines() {
        let dir = std::env::temp_dir().join(format!("fs-out-hb-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let cards = [
            ".meas mean FIND V(out) AT=0",
            ".meas HB one FIND V(out) AT=1Meg",
            ".meas HB mag FIND mag(V(out)) AT 1Meg",
            ".meas HB twice PARAM 2*mag",
            ".meas HB between FIND V(out) AT 1.5Meg",
            ".meas HB top MAX mag(V(out))",
            ".meas HB last PARAM V(out)",
        ];
        let job = JobSpec {
            title: "* hb".into(),
            meas: (cards.iter())
                .map(|t| MeasCard {
                    text: t.to_string(),
                    loc: None,
                })
                .collect(),
            default_analysis: AnalysisKind::Hb,
            method: None,
            tnom: 27.0,
            temp: 27.0,
            raw_double: false,
            plotwinsize0: false,
            date: "Thu Oct 15 23:05:17 2026".into(),
            program: "fastspice test".into(),
            option_lines: vec![],
            meas_precision: MeasPrecision::Double,
            cplx_fmt: Default::default(),
            meas_digits: Default::default(),
            raw_stream: None,
        };
        let mut rows = RowStore::default();
        rows.begin("hb", &["V(out)".into()]);
        for (f, re, im) in [(0.0, 0.25, 0.0), (1e6, 0.0, -0.5), (2e6, 0.125, 0.0)] {
            rows.row(f, &[re, im]);
        }
        rows.end();
        let steps = vec![StepOutput {
            data: vec![AnalysisData {
                kind: AnalysisKind::Hb,
                rows: Some(rows),
                tstart: 0.0,
                ..AnalysisData::default()
            }],
            ..StepOutput::default()
        }];
        let log = dir.join("hb.log");
        let res = finish_job(&job, &steps, None, Some(&log), 0.5).unwrap();
        let text = decode_log(&std::fs::read(&log).unwrap());
        std::fs::remove_dir_all(&dir).ok();
        for want in [
            "mean: v(out)=0.25 at 0",
            "one: v(out)=(0.5,-90",
            "mag: mag(v(out))=0.5 at 1e+06",
            "twice: 2*mag=1",
        ] {
            assert!(text.contains(want), "{want}: {text}");
        }
        let all = format!("{text} {:?}", res.diags);
        assert!(
            all.contains("no line of the .hb result at 1.5e6 Hz"),
            "{all}"
        );
        assert_eq!(all.matches("takes only FIND").count(), 2, "{all}");
    }

    #[test]
    fn job_outputs_roundtrip() {
        let dir = std::env::temp_dir().join(format!("fs-out-job-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let cards = [
            ".meas TRAN tau WHEN V(out)=0.632120558828558 RISE=1",
            ".meas TRAN v1 FIND V(out) AT 1m",
            ".meas TRAN fl WHEN V(out)=2",
            ".meas TRAN rel PARAM tau/(R*100n)",
        ];
        let job = JobSpec {
            title: "* rc".into(),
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
            plotwinsize0: false,
            date: "Thu Oct  8 14:31:51 2026".into(),
            program: "fastspice test".into(),
            option_lines: vec![],
            meas_precision: MeasPrecision::Double,
            cplx_fmt: Default::default(),
            meas_digits: Default::default(),
            raw_stream: None,
        };
        for (stepped, rs) in [(false, vec![1e3]), (true, vec![1e3, 2e3])] {
            let steps: Vec<StepOutput> = rs
                .iter()
                .map(|&r| StepOutput {
                    values: if stepped {
                        vec![("R".into(), r)]
                    } else {
                        vec![]
                    },
                    data: vec![AnalysisData {
                        kind: AnalysisKind::Tran,
                        waves: rc_waves(r, 0.0),
                        tstart: 0.0,
                        ..AnalysisData::default()
                    }],
                    env: MeasEnv {
                        params: vec![("r".into(), ParamDef::Value(r))],
                        ..MeasEnv::default()
                    },
                    messages: vec!["Direct Newton iteration for .op point succeeded.".into()],
                    fours: vec![],
                    fras: vec![],
                    fra: None,
                    ..StepOutput::default()
                })
                .collect();
            let raw = dir.join("rc.raw");
            let log = dir.join("rc.log");
            let res = finish_job(&job, &steps, Some(&raw), Some(&log), 0.5).unwrap();
            assert!(res.diags.is_empty());
            // tau within the sampling error of the exact value r*C
            for (k, &r) in rs.iter().enumerate() {
                let Ok(Num::R(tau)) = res.results[k][0].value else {
                    panic!()
                };
                assert!((tau / (r * 1e-7) - 1.0).abs() < 1e-3, "{tau}");
            }
            let text = decode_log(&std::fs::read(&log).unwrap());
            let lt = parse_log(&text);
            if stepped {
                assert!(
                    text.contains(".step r=1000\n.step r=2000\n")
                        || text.contains(".step r=1000\nDirect")
                );
                let LogValue::Steps(v) = &lt["v1"] else {
                    panic!("{text}")
                };
                assert_eq!(v.len(), 2);
                assert!(text.contains("Measurement \"fl\" FAIL'ed"));
            } else {
                assert!(matches!(lt["v1"], LogValue::Single(Some(_))), "{text}");
                assert_eq!(lt["fl"], LogValue::Single(None));
            }
            let rf = crate::raw::read_raw(&std::fs::read(&raw).unwrap()).unwrap();
            assert_eq!(rf.plots.len(), rs.len());
            assert_eq!(rf.header.stepped, stepped);
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Points measured as they end ([`PointPlan`]) give the results, notices and log of
    /// the kept rows, and keep no rows: values, FAILs, an error, parameters that differ per step
    /// and one only the last step has, a FROM/TO window beyond `tstart`, `.four`.
    #[test]
    fn points_measured_as_they_end_equal_kept_rows() {
        let dir = std::env::temp_dir().join(format!("fs-out-pplan-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (precision, method, tstart) in [
            (MeasPrecision::Float32, None, 0.0),
            (MeasPrecision::Double, Some(Method::Gear), 1e-4),
        ] {
            let job = JobSpec {
                title: "* plan".into(),
                meas: cards(&[
                    ".meas TRAN vend FIND V(out) AT 1m",
                    ".meas TRAN lim FIND V(out)*{gain} AT {tm}",
                    ".meas TRAN miss FIND V(nonode) AT 1m",
                    ".meas TRAN never WHEN V(out)=5 RISE=1",
                    ".meas TRAN bad PARAM nosuch*2",
                    ".meas TRAN late AVG V(out) FROM 5m TO 6m",
                    ".meas TRAN twice PARAM vend*2",
                ]),
                default_analysis: AnalysisKind::Tran,
                method,
                tnom: 27.0,
                temp: 27.0,
                raw_double: precision == MeasPrecision::Double,
                plotwinsize0: false,
                date: "Thu Oct 15 23:05:17 2026".into(),
                program: "fastspice test".into(),
                option_lines: vec![],
                meas_precision: precision,
                cplx_fmt: Default::default(),
                meas_digits: Default::default(),
                raw_stream: None,
            };
            let steps: Vec<StepOutput> = [500.0, 1e3, 2e3]
                .iter()
                .enumerate()
                .map(|(k, &r)| {
                    let mut env = MeasEnv::default();
                    let mut p = |n: &str, d| env.params.push((n.into(), d));
                    p("gain", ParamDef::Value(1.0 + k as f64));
                    p("tm", ParamDef::Text("1m*gain/4".into()));
                    if k == 2 {
                        p("nosuch", ParamDef::Text("V(in)".into()));
                    }
                    StepOutput {
                        values: vec![("r".into(), r)],
                        data: vec![AnalysisData {
                            kind: AnalysisKind::Tran,
                            waves: rc_waves(r, tstart),
                            tstart,
                            ..AnalysisData::default()
                        }],
                        env,
                        messages: vec![format!("step {k}")],
                        defcon: vec![(0.9e-3, 1.1e-3)],
                        defcon_count: 1,
                        defcon_final: 2e-3,
                        sw_capflips: 2 * (k as u64 % 2),
                        fours: vec![fs_ir::FourCard {
                            freq: 1e3,
                            nharm: 3,
                            nperiods: 1,
                            ignored: false,
                            traces: vec![],
                            loc: None,
                        }],
                        ..StepOutput::default()
                    }
                })
                .collect();
            let last = &steps[steps.len() - 1].env;
            let plan = PointPlan::new(job.clone(), last, steps.len());
            let mut done = steps.clone();
            // in any order (points run in parallel), and again on a worker's measured point
            for k in [2, 0, 1, 1] {
                plan.run(k, &mut done[k]);
            }
            for s in &done {
                assert!(
                    s.data
                        .iter()
                        .all(|d| d.rows.is_none() && d.waves == Waveforms::default())
                );
            }
            let run = |tag: &str, steps: &[StepOutput]| {
                let log = dir.join(format!("{tag}.log"));
                let res = finish_job(&job, steps, None, Some(&log), 0.5).unwrap();
                let text = decode_log(&std::fs::read(&log).unwrap());
                let text: Vec<String> = (text.lines())
                    .filter(|l| !l.starts_with("Total elapsed time"))
                    .map(String::from)
                    .collect();
                (res, text)
            };
            let (a, la) = run("kept", &steps);
            let (b, lb) = run("done", &done);
            assert_eq!(a.results, b.results);
            assert_eq!(a.diags, b.diags);
            assert_eq!(a.notices, b.notices);
            assert_eq!(la, lb);
            // the cases are there
            assert!(a.results[0][0].value.is_ok() && a.results[0][1].value.is_ok());
            assert!(
                a.results
                    .iter()
                    .all(|r| r[2].value.is_err() && r[5].value.is_err())
            );
            assert!(a.notices[1].len() > a.notices[0].len(), "{:?}", a.notices);
            let novec = a.diags.iter().any(|d| d.key == "meas:novector");
            let late = a.diags.iter().any(|d| d.key == "meas:tstart-axis");
            assert_eq!((novec, late), (true, tstart > 0.0), "{:?}", a.diags);
            // no .raw from rows that are gone
            let raw = dir.join("x.raw");
            assert!(finish_job(&job, &done, Some(&raw), None, 0.0).is_err());
            assert!(!raw.exists());
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    fn cards(texts: &[&str]) -> Vec<MeasCard> {
        texts
            .iter()
            .map(|t| MeasCard {
                text: t.to_string(),
                loc: None,
            })
            .collect()
    }

    #[test]
    fn meas_columns_keep_every_reachable_column() {
        let env = MeasEnv {
            funcs: vec![("f".into(), vec!["a".into()], "a*V( FB )".into())],
            probe_map: vec![("v(alias)".into(), "V(Real)".into())],
            ..MeasEnv::default()
        };
        let (specs, diags, _) = parse_cards(
            &cards(&[
                ".meas TRAN a FIND V( Out ) AT 1m",
                ".meas TRAN b AVG V(x1:mid, n2)",
                ".meas TRAN c MAX I(R1) FROM 0 TO 1m",
                ".meas TRAN d PARAM f(1)+V(alias)",
            ]),
            AnalysisKind::Tran,
            &env,
        );
        assert!(diags.is_empty(), "{diags:?}");
        let cols: Vec<String> = [
            "V(out)",
            "V(x1.mid)",
            "V(n2)",
            "I(R1)",
            "V(fb)",
            "V(real)",
            "V(unused)",
            "I(R2)",
            "V(n3)",
            "V(xa.n3)",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let keep = meas_columns(&specs, &[env], &cols);
        let kept: Vec<&str> = cols
            .iter()
            .zip(&keep)
            .filter(|(_, k)| **k)
            .map(|(c, _)| c.as_str())
            .collect();
        assert_eq!(
            kept,
            ["V(out)", "V(x1.mid)", "V(n2)", "I(R1)", "V(fb)", "V(real)"]
        );
    }

    /// The names a card has as the columns have them; any other name: all columns.
    #[test]
    fn meas_reads_only_plain_names() {
        let cols: Vec<String> = ["V(out)", "V(a)", "V(u1:m)", "I(R1)", "Ic(Z1)", "V(out2)"]
            .map(String::from)
            .to_vec();
        let reads = |card: &str, env: MeasEnv| {
            let k = meas_reads(&cards(&[card]), &env, &cols)?;
            Some((k.iter().zip(&cols).filter(|k| *k.0).map(|k| k.1.as_str())).collect::<Vec<_>>())
        };
        for (card, want) in [
            (".meas tran x MAX V( Out )", vec!["V(out)"]),
            (
                ".meas tran x FIND V(a,out)*2 WHEN I(r1)=1m RISE=2",
                vec!["V(out)", "V(a)", "I(R1)"],
            ),
            (
                ".meas tran x TRIG V(u1:m)=1 TARG V(0)=0 TD={1m*2}",
                vec!["V(u1:m)"],
            ),
            (".meas tran x PARAM 2*pi", vec![]),
        ] {
            assert_eq!(reads(card, MeasEnv::default()), Some(want), "{card}");
        }
        for card in [
            "V(nosuch)",
            "V(xu1.m)",
            "V(xu1:m)",
            "Id(Z1)",
            "V(*)",
            "V(a,nosuch)",
            "im(V(a))",
        ] {
            let c = format!(".meas tran x MAX {card}");
            assert_eq!(reads(&c, MeasEnv::default()), None, "{card}");
        }
        let f = |body: &str| MeasEnv {
            funcs: vec![("f".into(), vec!["q".into()], body.into())],
            ..MeasEnv::default()
        };
        let card = ".meas tran x MAX f(2)";
        assert_eq!(reads(card, f("q*V(a)")), Some(vec!["V(a)"]));
        assert_eq!(reads(card, f("V(q)")), None);
    }

    /// The pipeline's `.meas` (selected columns, float32 or double, fallback on errors) equals
    /// measuring every column of the smoothed plots.
    #[test]
    fn meas_on_selected_columns_equals_all_columns() {
        let texts = [
            ".meas TRAN tau WHEN V(out)=0.632120558828558 RISE=1",
            ".meas TRAN v1 FIND V(out) AT 1m",
            ".meas TRAN e1 FIND V(nothere) AT 1m",
            ".meas TRAN p1 PARAM tau*2",
            ".meas TRAN a1 AVG V(w3) FROM 0.1m TO 1.5m",
        ];
        for prec in [MeasPrecision::Float32, MeasPrecision::Double] {
            for with_error in [false, true] {
                let mut w = rc_waves(1e3, 0.0);
                for c in 0..6 {
                    w.columns.push(format!("V(w{c})"));
                    let col: Vec<f64> = w
                        .scale
                        .iter()
                        .map(|t| fs_libm::sin(t * 1e4 + c as f64))
                        .collect();
                    w.data.push(col);
                }
                let d = AnalysisData {
                    kind: AnalysisKind::Tran,
                    waves: w,
                    vsource_nodes: vec!["in".into()],
                    breakpoint_rows: vec![0, 5, 17],
                    ..AnalysisData::default()
                };
                let job = JobSpec {
                    title: "* t".into(),
                    meas: cards(&texts[..if with_error { 5 } else { 2 }]),
                    default_analysis: AnalysisKind::Tran,
                    method: None,
                    tnom: 27.0,
                    temp: 27.0,
                    raw_double: false,
                    plotwinsize0: false,
                    date: "d".into(),
                    program: "p".into(),
                    option_lines: vec![],
                    meas_precision: prec,
                    cplx_fmt: Default::default(),
                    meas_digits: Default::default(),
                    raw_stream: None,
                };
                let step = StepOutput {
                    data: vec![d.clone()],
                    ..StepOutput::default()
                };
                let res = finish_job(&job, std::slice::from_ref(&step), None, None, 0.0).unwrap();
                // reference: all columns, column-major smoothing
                let mut p = to_plot(&d, None).unwrap();
                if prec == MeasPrecision::Float32 {
                    for c in p.cols.iter_mut().skip(1) {
                        if let Column::Real(v) = c {
                            v.iter_mut().for_each(|x| *x = *x as f32 as f64);
                        }
                    }
                    p = Plot::new(p.kind, p.axis, p.names.clone(), p.cols.clone()).unwrap();
                }
                let want = measure_steps(&res.specs, &[vec![p]], std::slice::from_ref(&step.env));
                assert_eq!(res.results, want);
                // The missing vector FAILs (NoVector) and triggers the fallback as an error
                assert_eq!(
                    res.results[0].iter().any(|r| matches!(
                        r.value,
                        Err(Stop::Error(_)) | Err(Stop::Fail(FailReason::NoVector(_)))
                    )),
                    with_error
                );
                // and the owned (CLI) path with a row store
                let mut owned = step.clone();
                owned.data[0].rows = Some(RowStore::from_waveforms(&d.waves, true).unwrap());
                owned.data[0].waves = Waveforms::default();
                let res2 = finish_job_owned(&job, vec![owned], None, None, 0.0).unwrap();
                assert_eq!(res2.results, want);
            }
        }
    }

    #[test]
    fn ctime() {
        let t = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_791_470_000);
        // 2026-10-08 14:33:20 UTC is a Thursday
        assert_eq!(ctime_utc(t), "Thu Oct  8 14:33:20 2026");
        assert_eq!(ctime_utc(std::time::UNIX_EPOCH), "Thu Jan  1 00:00:00 1970");
    }
}

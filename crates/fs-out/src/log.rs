//! LTspice 17 `.log` files: writer, `.step` tabulation and a parser (port
//! used for round-trip tests).
//!
//! Layout (captured from LTspice 17.2.4 logs of the public probes in
//! `tests/fixtures/ltspice/meas/` and other decks), UTF-16LE without BOM:
//!
//! ```text
//! <program line>\n  Circuit: <title>\n  Start Time: <ctime>\n  solver = Normal\n
//! Maximum thread count: 1\n  tnom = 27\n  temp = 27\n  method = modified trap\n
//! <option lines, warnings, OP messages, "Heightened Def Con from t1 to t2" lines>\n...
//! [Operating Bias Point Solution:\n <name %-15s><value %19s>   <type>\n ... \n]
//! [.four blocks (crate::four), each trace's block and each card followed by a blank line]
//! [.meas <card>\n  Error: FIND can not be evaluated over an interval.\n ...]
//! [.step a=1 b=2\n <step messages>\n ...]
//! \n
//! non-stepped:  <name>: <expr>=<value> at <x>\r\n ...   and   \r\nMeasurement "<name>" FAIL'ed\r\n
//! stepped:      \r\nMeasurement: <name>\r\n  step\t<header>\r\n     1\t<value>[\t<x>...]\r\n ...
//! \nTotal elapsed time: <s.mmm> seconds.\n\n
//! ```
//!
//! The blank line before the measurements and the one before `Total elapsed time` exist only
//! when the deck has `.meas` cards (LTspice 17.2.4 probes four_l0, four_l8: `...succeeded.\n
//! Total elapsed time: ...`).
//!
//! (LTspice's lines mix `\n` and `\r\n` exactly like this.) Values are `%g` with 6 digits;
//! `.ac` results print as `(<dB>dB,<deg>°)` except WHEN, AVG, RMS and INTEG; names and echoed
//! expressions are lower case without blanks. In stepped tables a FAILed measurement (and any
//! measurement computed from it) is tabulated as 0, and a measurement that fails in every step
//! prints `Measurement "<name>" FAIL'ed`.

use std::collections::BTreeMap;

use crate::fmt::g6;
use crate::meas::{FailReason, MeasOp, MeasResult, MeasSpec, Num, Stop};
use crate::plot::{AnalysisKind, C64};

/// The OS in the program line, spelled as LTspice does (`LTspice 17.2.4 for MacOS`; on Windows
/// `for Windows`). The program line is the only platform-dependent text in the outputs besides
/// the times (`xtask identity` normalizes these lines).
pub const OS_NAME: &str = if cfg!(target_os = "macos") {
    "MacOS"
} else if cfg!(windows) {
    "Windows"
} else if cfg!(target_os = "linux") {
    "Linux"
} else if cfg!(target_family = "wasm") {
    "WebAssembly"
} else {
    "unknown OS"
};

/// Run information for the log header.
#[derive(Clone, Debug)]
pub struct LogInfo {
    /// Lines LTspice prints before the program line (`Questionable use of curly braces ...`).
    pub preamble: Vec<String>,
    /// First line (LTspice: `LTspice 17.2.4 for MacOS`).
    pub program: String,
    /// The deck's title line.
    pub title: String,
    /// `ctime`-style start time.
    pub start_time: String,
    pub tnom: f64,
    pub temp: f64,
    /// `modified trap`, `trap` or `Gear`.
    pub method: String,
    /// `abstol = 1e-09` style lines for non-default tolerances, in LTspice's order.
    pub option_lines: Vec<String>,
    /// Warnings and run messages before the steps (OP status, Def Con lines of unstepped runs).
    pub messages: Vec<String>,
    /// `.op` table: name (LTspice spelling), value, type.
    pub op_table: Option<Vec<(String, f64, String)>>,
    /// `.four` output of an unstepped run, after the `.op` table ([`crate::four::log_lines`];
    /// stepped runs carry it in [`StepInfo::messages`]).
    pub fourier: Vec<String>,
    /// One entry per `.step` point (empty if not stepped).
    pub steps: Vec<StepInfo>,
    pub elapsed_s: f64,
    /// `.fra` end-of-run lines (crate::fra), after the measurements.
    pub fra_tail: Vec<String>,
    /// The margin tables of a stepped `.fra` ([`crate::fra::step_tables`]), there too.
    pub fra_tables: Vec<String>,
    /// `.options meascplxfmt`: how `.ac` results print.
    pub cplx_fmt: CplxFmt,
    /// `.options measdgt`: the `.meas` lines' and tables' significant digits.
    pub meas_digits: MeasDigits,
}

/// Significant digits of the `.meas` values and abscissae in the log (lines, `.step` tables,
/// both parts of a complex value). LTspice 17.2.4 (probes `tests/decks/meas/measdgt_*`): 6 by
/// default; `.options measdgt=N` gives `N` clamped to 6..=12 (0, 1, 3 print 6; 9 prints 9; 20
/// prints 12); `numdgt` does not change them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MeasDigits(pub usize);

impl Default for MeasDigits {
    fn default() -> Self {
        MeasDigits(6)
    }
}

impl MeasDigits {
    /// From the `measdgt` value (a fraction truncates; non-finite gives the default).
    pub fn from_option(v: f64) -> MeasDigits {
        if v.is_finite() {
            MeasDigits(v.trunc().clamp(6.0, 12.0) as usize)
        } else {
            MeasDigits::default()
        }
    }
}

/// LTspice's `.options meascplxfmt=bode|polar|cartesian` (probes `tests/decks/ac/cfmt_*`):
/// `(xdB,y°)` (default), `(mag,y°)`, `(re,im)`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CplxFmt {
    #[default]
    Bode,
    Polar,
    Cartesian,
}

impl CplxFmt {
    /// From the option value (case-insensitive); unknown values give the default.
    pub fn parse(s: &str) -> CplxFmt {
        match s.to_ascii_lowercase().as_str() {
            "polar" => CplxFmt::Polar,
            "cartesian" => CplxFmt::Cartesian,
            _ => CplxFmt::Bode,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct StepInfo {
    /// Swept names (lower-cased in the log) and values, outermost first like the IR's
    /// `StepPoint::values` (the log prints them in `.step` card order, i.e. reversed).
    pub values: Vec<(String, f64)>,
    /// Messages of this step (Def Con lines, warnings).
    pub messages: Vec<String>,
}

impl Default for LogInfo {
    fn default() -> Self {
        LogInfo {
            preamble: vec![],
            program: format!("fastspice {} for {OS_NAME}", crate::PRODUCT_VERSION),
            title: String::new(),
            start_time: String::new(),
            tnom: 27.0,
            temp: 27.0,
            method: "modified trap".into(),
            option_lines: vec![],
            messages: vec![],
            op_table: None,
            fourier: vec![],
            steps: vec![],
            cplx_fmt: CplxFmt::Bode,
            meas_digits: MeasDigits::default(),
            elapsed_s: 0.0,
            fra_tail: vec![],
            fra_tables: vec![],
        }
    }
}

/// "Heightened Def Con from t1 to t2" (LTspice's line for an interval of reduced step-size
/// control; fastspice writes one per G6 rescue interval).
pub fn defcon_line(t1: f64, t2: f64) -> String {
    format!("Heightened Def Con from {} to {}", g6(t1), g6(t2))
}

/// G6 Def Con notice (warn only, the outputs stay as they are): one `WARNING:` line
/// when a `.tran .meas` with a value is decided ([`MeasResult::decided`]) inside a Def Con
/// interval `[t1, t2]` of `intervals` (in time order; `count` >= their number counts all of the
/// run when it kept only the first ones), or when the intervals recur (at least
/// `G6_NOTICE_INTERVALS`, touching at least `G6_NOTICE_MIN_BINS` of `G6_NOTICE_BINS` equal bins
/// of `[0, final_time]`). `results[i]` belongs to `specs[i]`.
pub fn defcon_notice(
    intervals: &[(f64, f64)],
    count: u64,
    final_time: f64,
    specs: &[MeasSpec],
    results: &[MeasResult],
) -> Option<String> {
    use fs_spec::guards::{G6_NOTICE_BINS, G6_NOTICE_INTERVALS, G6_NOTICE_MIN_BINS};
    if intervals.is_empty() {
        return None;
    }
    // the logged intervals are in time order; a decision point x is inside if t1 <= x <= t2
    let inside = |x: f64| {
        let k = intervals.partition_point(|&(_, b)| b < x);
        intervals.get(k).is_some_and(|&(a, _)| a <= x)
    };
    let mut touched: Vec<(String, f64)> = Vec::new();
    for (s, r) in specs.iter().zip(results) {
        if s.analysis != AnalysisKind::Tran || r.value.is_err() {
            continue;
        }
        if let Some(&x) = r.decided.iter().find(|&&x| inside(x)) {
            touched.push((r.name.clone(), x));
        }
    }
    let mut bins = [false; G6_NOTICE_BINS];
    if final_time > 0.0 {
        let bin = |t: f64| {
            let f = (t / final_time * G6_NOTICE_BINS as f64).floor();
            if f.is_nan() || f < 0.0 {
                0
            } else {
                (f as usize).min(G6_NOTICE_BINS - 1)
            }
        };
        for &(a, b) in intervals {
            for flag in &mut bins[bin(a)..=bin(b).max(bin(a))] {
                *flag = true;
            }
        }
    }
    let nbins = bins.iter().filter(|&&f| f).count();
    let count = count.max(intervals.len() as u64);
    let recurs = count >= G6_NOTICE_INTERVALS as u64 && nbins >= G6_NOTICE_MIN_BINS;
    if touched.is_empty() && !recurs {
        return None;
    }
    let span: f64 = intervals.iter().map(|&(a, b)| b - a).sum();
    let share = if final_time > 0.0 {
        100.0 * span / final_time
    } else {
        0.0
    };
    let head = format!(
        "WARNING: Def Con (forced time steps without error control) in {} interval(s){} over \
         {} of {} time bins, {:.3} % of the simulated time",
        count,
        if count > intervals.len() as u64 {
            format!(" (the first {} checked)", intervals.len())
        } else {
            String::new()
        },
        nbins,
        G6_NOTICE_BINS,
        share
    );
    Some(if touched.is_empty() {
        format!(
            "{head}; no .meas is decided inside one, but the waveforms there depend on the step \
             history, and values after it can be off too"
        )
    } else {
        const SHOW: usize = 10;
        let mut names: Vec<String> = touched
            .iter()
            .take(SHOW)
            .map(|(n, x)| format!("{n} (t = {})", g6(*x)))
            .collect();
        if touched.len() > SHOW {
            names.push(format!("+{} more", touched.len() - SHOW));
        }
        format!(
            "{head}; .meas decided inside a Def Con interval: {}: these values depend on the \
             step history and are not trustworthy; values after the interval can be off too",
            names.join(", ")
        )
    })
}

/// switch-spike notice (output only, never changes a value; also in the `.log`): the
/// transient MAX/MIN/PP results whose extremum sits in a switch-closure spike
/// ([`crate::meas::switch_spike`]; `spikes[i]` belongs to `specs[i]`). `hj`: the `fs_swloc`
/// jump step, 0 when the location was not in force (the text names the mode). `None` when
/// none fired. The kind `core:meas:switch-spike` is always printed, also with
/// `--notices summary`.
pub fn swspike_notice(
    specs: &[MeasSpec],
    spikes: &[Vec<crate::meas::SwSpike>],
    hj: f64,
) -> Option<String> {
    const SHOW: usize = 10;
    let fired: Vec<(usize, &crate::meas::SwSpike)> = spikes
        .iter()
        .enumerate()
        .filter_map(|(i, k)| k.first().map(|h| (i, h)))
        .collect();
    let first = fired.first()?.1;
    let mut names: Vec<String> = fired
        .iter()
        .take(SHOW)
        .map(|(i, h)| format!("{} (t = {})", specs[*i].key(), g6(h.x)))
        .collect();
    if fired.len() > SHOW {
        names.push(format!("+{} more", fired.len() - SHOW));
    }
    let mode = if hj > 0.0 {
        format!(
            "fs_swloc=1 resolves the spike only down to its jump step {} s, so check convergence \
             with a smaller maxstep; `.options fs_swloc=0` gives LTspice/1.0.2-compatible values",
            g6(hj)
        )
    } else {
        "fs_swloc=0 (LTspice/1.0.2-compatible stepping) does not resolve the spike; \
         `.options fs_swloc=1` resolves it better, a smaller maxstep checks convergence"
            .to_string()
    };
    Some(format!(
        "NOTICE: core:meas:switch-spike: .meas {} decided in a switch-closure spike (first: \
         extremum {} s after the ideal S/W switch flip at t = {}, back within {} s): the peak of \
         the ideal switch model is faster than the time step, so its value depends on the time \
         step ({mode}). For a hardware-relevant value model the parasitics: a few nH lead \
         inductance, a snubber, a smooth switch (Vh < 0) or a MOSFET",
        names.join(", "),
        g6(first.x - first.t_flip),
        g6(first.t_flip),
        g6(first.window),
    ))
}

/// notices (output only, also in the `.log`), one per card: what an `.ac` or `.hb`
/// measurement ordered by magnitude ([`crate::meas::MeasNotes::order`]).
pub fn order_notices(specs: &[MeasSpec], order: &[Option<String>]) -> Vec<String> {
    let of = |(s, n): (&MeasSpec, &Option<String>)| {
        let n = n.as_ref()?;
        Some(format!("NOTICE: core:meas:order: .meas {}: {n}", s.key()))
    };
    specs.iter().zip(order).filter_map(of).collect()
}

/// run-level notice (output only): with the switch-crossing location off
/// (`.options fs_swloc=0`) the run had `flips` state changes of hard switches whose closure is
/// a capacitive spike (`fs_core::swpeak::switch_cap_loops`). The location-off stepping smears
/// such a spike, so the per-`.meas` notice cannot see it: one line per run instead.
pub fn swloc_off_notice(flips: u64) -> String {
    format!(
        "NOTICE: core:tran:swloc-off: fs_swloc=0: switch-closure spikes are not resolved \
         ({flips} flips of ideal switches that close onto a capacitance); peaks after switch \
         flips may be underestimated; the default (fs_swloc=1) resolves them"
    )
}

/// switch-peak candidate (output only; [`swpeak_hits`]).
#[derive(Clone, Debug, PartialEq)]
pub struct SwPeakHit {
    /// Index of the measurement in `specs`.
    pub meas: usize,
    /// The decided extremum sample and the last switch state jump at or before it.
    pub x: f64,
    pub t_jump: f64,
    /// Plot samples in `(t_jump, x]`.
    pub samples: usize,
    /// The `v()` probe nodes of the expression that are in a switch-fed capacitance-free group.
    pub nodes: Vec<String>,
    /// Two probe nodes of the expression share an anchor component (their difference is tied
    /// by capacitors or voltage branches).
    pub anchor_pair: bool,
}

/// The `v()` probe node names of a `.meas` expression, lower case (`v(a,b)` gives a and b).
fn probe_nodes(expr: &str) -> Vec<String> {
    use crate::meas::expr::{Node, parse};
    fn walk(n: &Node, out: &mut Vec<String>) {
        match n {
            Node::Probe(p) => {
                if let Some(inner) = p.strip_prefix("v(").and_then(|r| r.strip_suffix(')')) {
                    for t in inner.split(',') {
                        let t = t.trim().to_lowercase();
                        if !t.is_empty() && !out.contains(&t) {
                            out.push(t);
                        }
                    }
                }
            }
            Node::Call(_, a) => a.iter().for_each(|x| walk(x, out)),
            Node::Un(_, a) => walk(a, out),
            Node::Bin(_, a, b) => {
                walk(a, out);
                walk(b, out);
            }
            Node::Tern(a, b, c) => {
                walk(a, out);
                walk(b, out);
                walk(c, out);
            }
            Node::Num(_) | Node::Name(_) => {}
        }
    }
    let mut out = Vec::new();
    if let Ok(n) = parse(expr) {
        walk(&n, &mut out);
    }
    out
}

/// (output only): the transient MAX/MIN results decided within
/// `SWPEAK_POINTS` plot samples after a switch state jump into a capacitance-free node group
/// (`jumps`, ascending accepted times), with a `v()` probe node in such a group (`free`: node
/// name, anchor component). `scale` is the transient's plot abscissa (ascending); `results[i]`
/// belongs to `specs[i]`.
pub fn swpeak_hits(
    jumps: &[f64],
    free: &[(String, u32)],
    scale: &[f64],
    specs: &[MeasSpec],
    results: &[MeasResult],
) -> Vec<SwPeakHit> {
    let mut hits = Vec::new();
    if jumps.is_empty() || free.is_empty() {
        return hits;
    }
    let anchor = |n: &str| {
        free.iter()
            .find(|(m, _)| m.eq_ignore_ascii_case(n))
            .map(|&(_, a)| a)
    };
    for (i, (s, r)) in specs.iter().zip(results).enumerate() {
        if s.analysis != AnalysisKind::Tran
            || !matches!(s.op, MeasOp::Max | MeasOp::Min)
            || r.value.is_err()
        {
            continue;
        }
        let (Some(&x), Some(e)) = (r.decided.first(), s.expr.as_deref()) else {
            continue;
        };
        let k = jumps.partition_point(|&t| t <= x);
        let Some(&t_jump) = k.checked_sub(1).and_then(|k| jumps.get(k)) else {
            continue;
        };
        let samples = scale.partition_point(|&t| t <= x) - scale.partition_point(|&t| t <= t_jump);
        if samples > fs_spec::guards::SWPEAK_POINTS {
            continue;
        }
        let probes = probe_nodes(e);
        let anchors: Vec<Option<u32>> = probes.iter().map(|n| anchor(n)).collect();
        let nodes: Vec<String> = probes
            .iter()
            .zip(&anchors)
            .filter(|(_, a)| a.is_some())
            .map(|(n, _)| n.clone())
            .collect();
        if nodes.is_empty() {
            continue;
        }
        let a: Vec<u32> = anchors.iter().flatten().copied().collect();
        let anchor_pair = a.iter().enumerate().any(|(j, x)| a[j + 1..].contains(x));
        hits.push(SwPeakHit {
            meas: i,
            x,
            t_jump,
            samples,
            nodes,
            anchor_pair,
        });
    }
    hits
}

/// Lower case, trimmed: how LTspice echoes an operand. Interior blanks stay: a substituted
/// `{...}` group keeps its padding (LTspice 17.2.4 logs `pi* 1` for `pi*{k}`, measdgt_dg12 m01;
/// step headers `0.333333333333333 *3-1`, `2- -3`, tr8bracefmt). The parser already splits
/// FIND/WHEN operands at blanks, so other blanks rarely reach here.
fn echo(s: &str) -> String {
    s.trim().to_lowercase()
}

/// The display of a value: complex or not, and how. A `.hb` line is a peak value with its phase,
/// never in dB; what an expression made real is printed as a number.
fn display(spec: &MeasSpec, v: Num, f: CplxFmt) -> (bool, CplxFmt) {
    match (spec.analysis, f) {
        (AnalysisKind::Hb, CplxFmt::Bode) => (matches!(v, Num::C(_)), CplxFmt::Polar),
        (AnalysisKind::Hb, _) => (matches!(v, Num::C(_)), f),
        _ => (complex_display(spec), f),
    }
}

fn complex_display(spec: &MeasSpec) -> bool {
    spec.analysis == AnalysisKind::Ac
        && !matches!(
            spec.op,
            MeasOp::When | MeasOp::Avg | MeasOp::Rms | MeasOp::Integ | MeasOp::TrigTarg
        )
}

/// One value as LTspice prints it.
pub fn fmt_value(v: Num, complex: bool) -> String {
    fmt_value_as(v, complex, CplxFmt::Bode, MeasDigits::default())
}

/// [`fmt_value`] in a `meascplxfmt` display.
pub fn fmt_value_as(v: Num, complex: bool, f: CplxFmt, d: MeasDigits) -> String {
    let g = |x: f64| crate::fmt::c_g(x, d.0);
    if complex {
        let z = match v {
            Num::R(x) => C64::real(x),
            Num::C(z) => z,
        };
        let deg = z.arg() * (180.0 / std::f64::consts::PI);
        match f {
            CplxFmt::Bode => {
                let db = 20.0 * fs_libm::log10(z.abs());
                format!("({}dB,{}°)", g(db), g(deg))
            }
            CplxFmt::Polar => format!("({},{}°)", g(z.abs()), g(deg)),
            CplxFmt::Cartesian => format!("({},{})", g(z.re), g(z.im)),
        }
    } else {
        g(v.re())
    }
}

fn interval_error(spec: &MeasSpec) -> String {
    let what = if spec.op == MeasOp::Deriv {
        "DERIV"
    } else {
        "FIND"
    };
    let card: Vec<&str> = spec.line.split_whitespace().collect();
    format!(
        "{}\n  Error: {what} can not be evaluated over an interval.",
        card.join(" ").to_lowercase()
    )
}

fn header_text(spec: &MeasSpec) -> String {
    let e = echo(spec.expr.as_deref().unwrap_or(""));
    match spec.op {
        MeasOp::Param => e,
        MeasOp::Find => format!("{e}\tat"),
        MeasOp::Deriv => format!("D({e})\tat"),
        MeasOp::When => {
            let w = spec.when.as_ref();
            format!(
                "{}={}",
                echo(w.and_then(|c| c.lhs.as_deref()).unwrap_or("")),
                echo(w.and_then(|c| c.rhs.as_deref()).unwrap_or(""))
            )
        }
        MeasOp::TrigTarg => format!("{}\tFROM\tTO", spec.key()),
        MeasOp::Hb(o) => format!("{}({e})\tat", o.word()),
        op => format!("{}({e})\tFROM\tTO", op.log_name()),
    }
}

fn line_text(spec: &MeasSpec, r: &MeasResult, v: Num, f: CplxFmt, d: MeasDigits) -> String {
    let name = spec.key();
    let e = echo(spec.expr.as_deref().unwrap_or(""));
    let (complex, f) = display(spec, v, f);
    let val = fmt_value_as(v, complex, f, d);
    let x = |o: Option<f64>| crate::fmt::c_g(o.unwrap_or(0.0), d.0);
    match spec.op {
        MeasOp::Param => format!("{name}: {e}={val}"),
        MeasOp::Find => format!("{name}: {e}={val} at {}", x(r.at)),
        MeasOp::Deriv => format!("{name}: D({e})={val} at {}", x(r.at)),
        MeasOp::When => {
            let w = spec.when.as_ref();
            format!(
                "{name}: {}={} AT {}",
                echo(w.and_then(|c| c.lhs.as_deref()).unwrap_or("")),
                echo(w.and_then(|c| c.rhs.as_deref()).unwrap_or("")),
                x(r.at)
            )
        }
        MeasOp::TrigTarg => format!("{name}={val} FROM {} TO {}", x(r.from), x(r.to)),
        MeasOp::Hb(o) => format!("{name}: {}({e})={val} at {}", o.word(), x(r.at)),
        op => format!(
            "{name}: {}({e})={val} FROM {} TO {}",
            op.log_name(),
            x(r.from),
            x(r.to)
        ),
    }
}

fn row_text(spec: &MeasSpec, r: &MeasResult, f: CplxFmt, d: MeasDigits) -> String {
    // a FAILed step is tabulated as 0, and so are its missing abscissae
    let v = match &r.value {
        Ok(v) => *v,
        Err(_) => Num::R(0.0),
    };
    let (complex, f) = display(spec, v, f);
    let val = fmt_value_as(v, complex, f, d);
    let x = |o: Option<f64>| crate::fmt::c_g(o.unwrap_or(0.0), d.0);
    match spec.op {
        MeasOp::Param | MeasOp::When => val,
        MeasOp::Find | MeasOp::Deriv | MeasOp::Hb(_) => format!("{val}\t{}", x(r.at)),
        _ => format!("{val}\t{}\t{}", x(r.from), x(r.to)),
    }
}

fn is_interval(r: &MeasResult) -> bool {
    matches!(r.value, Err(Stop::Fail(FailReason::Interval)))
}

/// The whole log text. `results[k]` are the results of step k (one entry when not stepped),
/// in the order of `specs`.
pub fn log_text(info: &LogInfo, specs: &[MeasSpec], results: &[Vec<MeasResult>]) -> String {
    let mut s = head_text(info, specs, results);
    let stepped = info.steps.len() > 1 || (results.len() > 1);
    // the measurement section (and its blank lines) only when there are `.meas` cards
    let has_meas = !specs.is_empty();
    if has_meas {
        s.push('\n');
    }
    if !stepped {
        let rs = results.first().map(Vec::as_slice).unwrap_or(&[]);
        for (spec, r) in specs.iter().zip(rs) {
            match &r.value {
                Ok(v) => {
                    s.push_str(&line_text(spec, r, *v, info.cplx_fmt, info.meas_digits));
                    s.push_str("\r\n");
                }
                Err(Stop::Fail(FailReason::Interval)) | Err(Stop::Error(_)) => {}
                Err(Stop::Fail(_)) => {
                    s.push_str(&format!("\r\nMeasurement \"{}\" FAIL'ed\r\n", spec.key()));
                }
            }
        }
    } else {
        for (i, spec) in specs.iter().enumerate() {
            let rs: Vec<&MeasResult> = results.iter().filter_map(|r| r.get(i)).collect();
            if rs
                .iter()
                .any(|r| is_interval(r) || matches!(r.value, Err(Stop::Error(_))))
            {
                continue;
            }
            s.push_str("\r\n");
            if rs.iter().all(|r| r.value.is_err()) {
                s.push_str(&format!("Measurement \"{}\" FAIL'ed\r\n", spec.key()));
                continue;
            }
            s.push_str(&format!("Measurement: {}\r\n", spec.key()));
            s.push_str(&format!("  step\t{}\r\n", header_text(spec)));
            for (k, r) in rs.iter().enumerate() {
                s.push_str(&format!(
                    "{:>6}\t{}\r\n",
                    k + 1,
                    row_text(spec, r, info.cplx_fmt, info.meas_digits)
                ));
            }
        }
    }
    if has_meas {
        s.push('\n');
    }
    for l in &info.fra_tail {
        s.push_str(l);
        s.push('\n');
    }
    for t in &info.fra_tables {
        s.push_str(t);
        s.push('\n');
    }
    s.push_str(&format!(
        "Total elapsed time: {:.3} seconds.\n\n",
        info.elapsed_s
    ));
    s
}

/// The `.log` of a run that failed after it started ("Outputs of a failed
/// run"): the lines the run got so far ([`log_text`]'s head: header, option lines, messages,
/// the `.step` lines of `info.steps`), then the `Fatal Error:` lines and a blank line, as
/// LTspice 17.2.4 (fixture gen/gen_37.log). No measurements and no `Total elapsed time` line:
/// a failed `.log` never reads as a finished run.
pub fn failed_log_text(info: &LogInfo, fatal: &[String]) -> String {
    let mut s = head_text(info, &[], &[]);
    for l in fatal {
        s.push_str(l);
        s.push('\n');
    }
    s.push('\n');
    s
}

/// The title as the `.log`'s `Circuit:` line shows it: LTspice 17.2.4 cuts the deck's
/// first line at a `$` comment (a `$` at the start or after a space/tab, followed by a
/// space/tab or the line end, as `fs_front::source::strip_dollar` cuts a card) and drops the
/// trailing blanks (fixture front/fe/dl_node_sp.log: `* $ as its own token ...` reads
/// `Circuit: *`). The `.raw` `Title:` and the run itself keep the whole line.
pub fn log_title(title: &str) -> &str {
    let b = title.as_bytes();
    let cut = (0..b.len()).find(|&i| {
        b[i] == b'$'
            && (i == 0 || matches!(b[i - 1], b' ' | b'\t'))
            && (i + 1 == b.len() || matches!(b[i + 1], b' ' | b'\t'))
    });
    title[..cut.unwrap_or(b.len())].trim_end()
}

/// The `.log` of a deck that was declined or did not parse: the program, `Circuit:`
/// and `Start Time:` lines and one `Fatal Error:` line per reason, as LTspice 17.2.4 writes
/// for a deck it rejects (fixtures front/f4_std.log, front/fe/an_ac_ac2.log).
pub fn declined_log_text(program: &str, title: &str, start_time: &str, fatal: &[String]) -> String {
    let title = log_title(title);
    let mut s = format!("{program}\nCircuit: {title}\nStart Time: {start_time}\n");
    for l in fatal {
        s.push_str(l);
        s.push('\n');
    }
    s.push('\n');
    s
}

/// Header, option lines, messages, `.op` table, `.four` blocks, `.meas` evaluation errors and
/// `.step` lines: what precedes the measurements.
fn head_text(info: &LogInfo, specs: &[MeasSpec], results: &[Vec<MeasResult>]) -> String {
    let mut s = String::new();
    let mut push = |l: &str| {
        s.push_str(l);
        s.push('\n');
    };
    for l in &info.preamble {
        push(l);
    }
    push(&info.program);
    push(&format!("Circuit: {}", log_title(&info.title)));
    push(&format!("Start Time: {}", info.start_time));
    push("solver = Normal");
    push("Maximum thread count: 1");
    push(&format!("tnom = {}", g6(info.tnom)));
    push(&format!("temp = {}", g6(info.temp)));
    push(&format!("method = {}", info.method));
    for l in info.option_lines.iter().chain(&info.messages) {
        push(l);
    }
    if let Some(t) = &info.op_table {
        push("Operating Bias Point Solution:");
        for (n, v, ty) in t {
            push(&format!("{n:<15}{:>19}   {ty}", g6(*v)));
        }
        push("");
    }
    for l in &info.fourier {
        push(l);
    }
    // evaluation errors (LTspice prints FIND-over-an-interval errors here)
    for (i, spec) in specs.iter().enumerate() {
        let rs: Vec<&MeasResult> = results.iter().filter_map(|r| r.get(i)).collect();
        if rs.iter().any(|r| is_interval(r)) {
            push(&interval_error(spec));
        } else if let Some(Err(Stop::Error(e))) = rs.first().map(|r| &r.value) {
            let card: Vec<&str> = spec.line.split_whitespace().collect();
            push(&format!("{}\n  Error: {e}", card.join(" ").to_lowercase()));
        }
    }
    for st in &info.steps {
        push(&step_line(&st.values));
        for m in &st.messages {
            push(m);
        }
    }
    s
}

/// A point's `.step` line. LTspice: `.step` card order (the first card varies fastest; the IR
/// lists the outermost first) and 15 significant digits (`.step r=2.15443469003188 s=1 t=0`,
/// fixture front/step_rules.log); gate harnesses match steps by these values.
pub fn step_line(values: &[(String, f64)]) -> String {
    let vals: Vec<String> = (values.iter().rev())
        .map(|(n, v)| format!("{}={}", n.to_lowercase(), crate::fmt::c_g(*v, 15)))
        .collect();
    format!(".step {}", vals.join(" "))
}

/// UTF-16LE bytes without BOM, as LTspice writes logs.
pub fn encode_utf16le(text: &str) -> Vec<u8> {
    text.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

/// Decode a log file: UTF-16LE when it has a BOM or NULs in odd positions, else latin-1.
pub fn decode_log(raw: &[u8]) -> String {
    let u16 = raw.starts_with(&[0xff, 0xfe]) || (raw.len() > 1 && raw[1] == 0);
    if u16 {
        let start = if raw.starts_with(&[0xff, 0xfe]) { 2 } else { 0 };
        let w: Vec<u16> = raw[start..]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&w)
    } else {
        raw.iter().map(|&b| b as char).collect()
    }
}

/// A measurement value read from a log.
#[derive(Clone, Debug, PartialEq)]
pub enum LogValue {
    /// Unstepped result; `None` = FAIL'ed.
    Single(Option<Num>),
    /// Stepped table, per step (`None` where missing).
    Steps(Vec<Option<Num>>),
}

fn parse_num_prefix(t: &str) -> Option<(f64, usize)> {
    let b = t.as_bytes();
    let mut i = 0;
    if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
        i += 1;
    }
    let lower = t[i..].to_ascii_lowercase();
    if lower.starts_with("inf") {
        let v = if t.starts_with('-') {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        };
        return Some((v, i + 3));
    }
    if lower.starts_with("nan") && i == 0 {
        return Some((f64::NAN, 3));
    }
    let (n, _) = crate::si::number_prefix(&t[i..])?;
    t[..i + n].parse().ok().map(|v| (v, i + n))
}

/// ltlog `parse_value`: complex in any `meascplxfmt` display (`(xdB,y°)`, `(x,y°)`, `(re,im)`;)
/// or a plain number prefix.
pub fn parse_value(text: &str) -> Option<Num> {
    let t = text.trim();
    if let Some(inner) = t.strip_prefix('(') {
        let inner = inner.trim_start();
        if let Some((first, n)) = parse_num_prefix(inner) {
            let rest = inner[n..].trim_start();
            let level = rest.strip_prefix("dB").or_else(|| rest.strip_prefix("db"));
            let rest = level.unwrap_or(rest).trim_start().strip_prefix(',')?;
            let rest = rest.trim_start();
            let (y, n) = parse_num_prefix(rest)?;
            // an UTF-8 degree sign read as latin-1 has a byte before it
            let degrees = rest[n..].trim_start_matches('\u{c2}').starts_with('°');
            if level.is_none() && !degrees {
                return Some(Num::C(C64::new(first, y)));
            }
            let mag = match level {
                Some(_) => fs_libm::pow(10.0, first / 20.0),
                None => first,
            };
            let ph = y * (std::f64::consts::PI / 180.0);
            // a real number is shown with 0 or 180 degrees: it has no imaginary part
            let sin = if y.abs() == 180.0 {
                0.0
            } else {
                fs_libm::sin(ph)
            };
            return Some(Num::C(C64::new(mag * fs_libm::cos(ph), mag * sin)));
        }
    }
    parse_num_prefix(t).map(|(v, _)| Num::R(v))
}

fn is_name_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_'
}

/// Labels of `<label>: ...` lines that are diagnostics, never .meas results (fastspice
/// prints `NOTICE: G16 ... at t = <x> s`, which has the `name: ...=number` shape of a result).
pub const DIAG_LABELS: [&str; 8] = [
    "notice", "note", "info", "warning", "warn", "error", "fatal", "debug",
];

/// Labels of LTspice / fastspice log header lines (`Circuit: <title>`, `tnom = 27`, ...).
pub const HEADER_LABELS: [&str; 12] = [
    "circuit",
    "start",
    "solver",
    "tnom",
    "temp",
    "method",
    "maximum",
    "total",
    "direct",
    "gmin",
    "source",
    "iteration",
];

/// A `.meas` result line, split by [`meas_result_line`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResultLine<'a> {
    /// The label as written (callers lower-case it).
    pub name: &'a str,
    /// `true` for `name=...`, `false` for `name: ...`.
    pub eq: bool,
    /// For `name: rest` the text after the `:` (starting with the whitespace); for `name=rest`
    /// the text from the `=` on.
    pub rest: &'a str,
}

/// The one rule for "is this trimmed log line a single-value .meas result line" shared
/// by every log parser (fs-out `parse_log`; same rule as the reference converter's log
/// parser): the shape `<name>: <rest>` or
/// `<name>=<rest>` with `<name>` = `[A-Za-z_][\w.]*`, where the WHOLE label (case-insensitive)
/// is neither a diagnostic ([`DIAG_LABELS`]) nor a header word ([`HEADER_LABELS`]), and the line
/// is not a model-parameter clamp warning (`d1: Emission coefficient, N=0.001, too small,
/// limited to 0.1`; no .meas result says "limited to"). Labels are compared whole, never as
/// prefixes: `temp_x`, `total_y`, `source_z`, `note_k` are measurement names. `Measurement:`
/// tables and `Measurement "x" FAIL'ed` lines are handled by the callers before this rule.
pub fn meas_result_line(line: &str) -> Option<ResultLine<'_>> {
    if !line.starts_with(is_name_start) {
        return None;
    }
    let nlen: usize = line
        .chars()
        .take_while(|&c| c.is_alphanumeric() || c == '_' || c == '.')
        .map(char::len_utf8)
        .sum();
    let (name, after) = line.split_at(nlen);
    let (eq, rest) = if let Some(r) = after.strip_prefix(':') {
        if !r.starts_with(char::is_whitespace) {
            return None;
        }
        (false, r)
    } else if after.starts_with('=') {
        (true, after)
    } else {
        return None;
    };
    let excluded = |l: &str| name.eq_ignore_ascii_case(l);
    if DIAG_LABELS.iter().any(|l| excluded(l)) || HEADER_LABELS.iter().any(|l| excluded(l)) {
        return None;
    }
    if rest.contains(", limited to ") {
        return None;
    }
    Some(ResultLine { name, eq, rest })
}

/// Port of ltlog `parse_log`: name (lower case) -> value or per-step values.
pub fn parse_log(text: &str) -> BTreeMap<String, LogValue> {
    let mut meas = BTreeMap::new();
    let lines: Vec<&str> = text.lines().collect();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i].trim();
        if let Some(rest) = line.strip_prefix("Measurement:") {
            let name = rest.split_whitespace().next().unwrap_or("").to_lowercase();
            let mut rows: BTreeMap<usize, Option<Num>> = BTreeMap::new();
            i += 2;
            while i < lines.len() {
                let l = lines[i];
                let t = l.trim_start();
                let digits: usize = t.bytes().take_while(u8::is_ascii_digit).count();
                if digits == 0 || !t[digits..].starts_with(char::is_whitespace) {
                    break;
                }
                let mut parts: Vec<&str> = l.trim().split('\t').collect();
                if parts.len() < 2 {
                    parts = l.split_whitespace().collect();
                }
                if let (Ok(k), Some(v)) = (parts[0].trim().parse::<usize>(), parts.get(1)) {
                    rows.insert(k, parse_value(v));
                }
                i += 1;
            }
            let n = rows.keys().next_back().copied().unwrap_or(0);
            meas.insert(
                name,
                LogValue::Steps((1..=n).map(|k| rows.get(&k).cloned().flatten()).collect()),
            );
            continue;
        }
        if let Some(rest) = line.strip_prefix("Measurement") {
            let rest = rest.trim_start();
            if let Some(q) = rest.strip_prefix('"') {
                if let Some((name, tail)) = q.split_once('"') {
                    if tail.trim_start().to_ascii_uppercase().starts_with("FAIL") {
                        meas.insert(name.to_lowercase(), LogValue::Single(None));
                        i += 1;
                        continue;
                    }
                }
            }
        }
        // name: rest   or   name=rest
        if let Some(r) = meas_result_line(line) {
            let rest = if r.eq {
                r.rest
            } else {
                // drop the one whitespace character after the `:`
                let ws = r.rest.chars().next().map_or(0, char::len_utf8);
                &r.rest[ws..]
            };
            if let Some(v) = result_from_line(rest) {
                meas.insert(r.name.to_lowercase(), LogValue::Single(Some(v)));
            }
        }
        i += 1;
    }
    meas
}

/// The value of a result line (after `name:`): WHEN lines take the `AT x` crossing, others the
/// number after the last `=` that parses.
fn result_from_line(rest: &str) -> Option<Num> {
    // WHEN: "... AT <num>" at the end, and no " at "
    if !rest.contains(" at ") {
        if let Some(p) = rest.rfind(" AT ") {
            let tail = rest[p + 4..].trim();
            if let Some((v, n)) = parse_num_prefix(tail) {
                if n == tail.len() {
                    return Some(Num::R(v));
                }
            }
        }
    }
    for (p, _) in rest
        .match_indices('=')
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
    {
        if let Some(v) = parse_value(&rest[p + 1..]) {
            return Some(v);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A failed run's `.log` keeps the head (header, messages, `.step` lines), ends with
    /// the failure line and a blank line (LTspice fixture gen/gen_37.log) and never has the
    /// measurements or `Total elapsed time` of a finished run; a declined deck's has LTspice's
    /// three header lines (fixture front/f4_std.log).
    #[test]
    fn failed_and_declined_logs() {
        let info = LogInfo {
            program: "fastspice x".into(),
            title: "* t".into(),
            start_time: "Thu Oct  8 15:19:12 2026".into(),
            method: "modified trap".into(),
            steps: vec![
                StepInfo {
                    values: vec![("r".into(), 1.0)],
                    messages: vec!["Direct Newton iteration for .op point succeeded.".into()],
                },
                StepInfo {
                    values: vec![("r".into(), 2.0)],
                    messages: vec![defcon_line(1e-3, 2e-3)],
                },
            ],
            elapsed_s: 1.0,
            ..LogInfo::default()
        };
        let fatal = "Fatal Error: Analysis:  Time step too small; time = 0.003, timestep = 1e-18";
        let s = failed_log_text(&info, &[fatal.into()]);
        let full = log_text(&info, &[], &[]);
        let head = full
            .strip_suffix("Total elapsed time: 1.000 seconds.\n\n")
            .unwrap();
        assert_eq!(s, format!("{head}{fatal}\n\n"));
        assert!(
            s.contains(".step r=2\nHeightened Def Con from 0.001 to 0.002\nFatal"),
            "{s}"
        );
        assert!(!s.contains("Total elapsed time"));
        // LTspice's `Circuit:` line ends at the title's `$` comment
        assert_eq!(log_title("* $ as its own token"), "*");
        assert_eq!(log_title("* a $ b $ c"), "* a");
        assert_eq!(log_title("$"), "");
        assert_eq!(log_title("* n$1 a$ $b x$\t"), "* n$1 a$ $b x$");
        assert_eq!(log_title("* plain"), "* plain");
        let d = declined_log_text("fastspice x", "* t $ c", "Thu", &["Fatal Error: e".into()]);
        assert_eq!(
            d,
            "fastspice x\nCircuit: * t\nStart Time: Thu\nFatal Error: e\n\n"
        );
    }

    /// `.options measdgt`: LTspice 17.2.4 prints max(6, min(N, 12)) significant digits
    /// (a fraction truncates); the 12-digit texts are the LT log of tests/decks/meas/measdgt_dg12.
    #[test]
    fn measdgt_digits() {
        for (v, d) in [
            (0.0, 6),
            (1.0, 6),
            (3.0, 6),
            (6.9, 6),
            (9.0, 9),
            (12.0, 12),
            (20.0, 12),
        ] {
            assert_eq!(MeasDigits::from_option(v).0, d, "measdgt {v}");
        }
        assert_eq!(MeasDigits::from_option(f64::NAN).0, 6);
        let t = |x: f64| fmt_value_as(Num::R(x), false, CplxFmt::Bode, MeasDigits(12));
        assert_eq!(t(std::f64::consts::PI), "3.14159265359");
        assert_eq!(t(1.0 / 3.0), "0.333333333333");
        assert_eq!(t(123_456_789.123_456_79), "123456789.123");
        assert_eq!(t(1.23456789012345e-20), "1.23456789012e-20");
        assert_eq!(fmt_value(Num::R(1.0 / 3.0), false), "0.333333");
    }

    /// Diagnostics (NOTICE/WARNING/... in any case), header labels and model-parameter
    /// clamp warnings are never .meas results; labels match whole, so names that merely start
    /// with an old skip word (temp_x, total_y, source_z, note_k, warning_w) are results; 6 and
    /// 12+ significant digits parse exactly.
    const RESULT_LINE_LOG: &str = "Circuit: * f1165 probe x=1\r\n\
NOTICE: G16 long Newton path across a discrete-state change at t = 1.234500e-3 s (x1.b1)\r\n\
WARNING: the timestep was clamped at t = 2.5e-3 s\r\n\
Notice: core:op:stall-accept: 3 OP/DC Newton iterate(s) accepted at gmin = 1e-12\r\n\
note: x=1\r\ninfo: y=2\r\nwarn: z=3\r\ndebug: w=4\r\nError: q=5\r\n\
temp: t=27\r\ntotal: t=1\r\n\
d_dideal: Emission coefficient, N=0.001, too small, limited to 0.1\r\n\
vavg: AVG(v(out))=2.49871 FROM 0 TO 0.01\r\n\
vpk: MAX(v(out))=4.98765432101234 FROM 0 TO 0.01\r\n\
tcross: v(out)=2.5 AT 0.00123456789012\r\n\
t1=0.000141115234567 FROM 0.000220495 TO 0.00163164\r\n\
temp_x: AVG(v(a))=1.5 FROM 0 TO 1\r\n\
total_y: INTEG(i(r1))=2.25e-06 FROM 0 TO 1\r\n\
source_z: MAX(v(b))=3.125 FROM 0 TO 1\r\n\
note_k: MIN(v(c))=-0.5 FROM 0 TO 1\r\n\
warning_w=7.5 FROM 0 TO 1\r\n\
NOTICE: G16 long Newton path across a discrete-state change at t = 7.69e-4 s (x2.b1)\r\n\
\r\nMeasurement: vstep\r\n  step\tv(out)\tat\r\n     1\t1.02758012345\t2.5\r\n     2\t1.00425\t2.5\r\n\r\n\
Total elapsed time: 0.1 seconds.\r\n";

    #[test]
    fn only_result_lines_are_measurements() {
        let m = parse_log(RESULT_LINE_LOG);
        let names: Vec<&str> = m.keys().map(String::as_str).collect();
        assert_eq!(
            names,
            [
                "note_k",
                "source_z",
                "t1",
                "tcross",
                "temp_x",
                "total_y",
                "vavg",
                "vpk",
                "vstep",
                "warning_w"
            ]
        );
        let s = |k: &str| match &m[k] {
            LogValue::Single(Some(Num::R(v))) => *v,
            o => panic!("{k}: {o:?}"),
        };
        assert_eq!(s("vavg"), 2.49871);
        assert_eq!(s("vpk"), 4.98765432101234);
        assert_eq!(s("tcross"), 0.00123456789012);
        assert_eq!(s("t1"), 0.000141115234567);
        assert_eq!(s("temp_x"), 1.5);
        assert_eq!(s("total_y"), 2.25e-06);
        assert_eq!(s("source_z"), 3.125);
        assert_eq!(s("note_k"), -0.5);
        assert_eq!(s("warning_w"), 7.5);
        assert_eq!(
            m["vstep"],
            LogValue::Steps(vec![Some(Num::R(1.02758012345)), Some(Num::R(1.00425))])
        );
    }

    #[test]
    fn result_line_rule() {
        for l in [
            "NOTICE: G16 at t = 1e-3 s",
            "notice: x=1",
            "Note: x=1",
            "INFO: x=1",
            "Warn: x=1",
            "DEBUG: x=1",
            "Fatal: x=1",
            "warning=1",
            "Circuit: * r=1k",
            "TEMP: x=1",
            "d1: Emission coefficient, N=0.001, too small, limited to 0.1",
            "vout:x=1",
            "vout = 1",
        ] {
            assert_eq!(meas_result_line(l), None, "{l}");
        }
        let r = meas_result_line("temp_x: AVG(v(a))=1.5").unwrap();
        assert_eq!((r.name, r.eq, r.rest), ("temp_x", false, " AVG(v(a))=1.5"));
        let r = meas_result_line("t1=2 FROM 0 TO 1").unwrap();
        assert_eq!((r.name, r.eq, r.rest), ("t1", true, "=2 FROM 0 TO 1"));
    }

    /// A transient MAX/MIN decided at most SWPEAK_POINTS samples after a switch jump,
    /// with a v() probe node in a switch-fed capacitance-free group.
    /// The switch-spike notice names the fired measurements and the mode.
    #[test]
    fn swspike_notice_text() {
        use crate::meas::{SwSpike, parse_meas};
        let spec = |l: &str| parse_meas(l, AnalysisKind::Tran).unwrap();
        let specs = vec![
            spec(".meas tran pk MAX I(V1)"),
            spec(".meas tran av AVG I(V1)"),
        ];
        let hit = SwSpike {
            x: 2e-6,
            value: 15.0,
            t_flip: 2e-6,
            window: 1e-8,
            rest: 0.27,
        };
        assert_eq!(swspike_notice(&specs, &[vec![], vec![]], 0.0), None);
        let on = swspike_notice(&specs, &[vec![hit.clone()], vec![]], 1e-8).unwrap();
        assert!(
            on.starts_with("NOTICE: core:meas:switch-spike: .meas pk (t = 2e-06)"),
            "{on}"
        );
        assert!(on.contains("depends on the time step") && on.contains("smaller maxstep"));
        assert!(on.contains("`.options fs_swloc=0` gives LTspice/1.0.2-compatible values"));
        assert!(
            on.contains("nH lead inductance") && on.contains("Vh < 0") && on.contains("MOSFET")
        );
        let off = swspike_notice(&specs, &[vec![hit], vec![]], 0.0).unwrap();
        assert!(
            off.contains("`.options fs_swloc=1` resolves it better"),
            "{off}"
        );
        assert!(!off.contains("av (t"));
    }

    #[test]
    fn swpeak_hits_rule() {
        use crate::meas::parse_meas;
        let spec = |l: &str| parse_meas(l, AnalysisKind::Tran).unwrap();
        let specs = vec![
            spec(".meas tran pk MAX V(a)"),
            spec(".meas tran lo MIN V(a,b)"),
            spec(".meas tran av AVG V(a)"),
            spec(".meas tran g MAX V(g)"),
            spec(".meas tran d MAX V(a)-V(c)"),
        ];
        let res = |name: &str, x: f64| MeasResult {
            name: name.into(),
            value: Ok(Num::R(1.0)),
            at: None,
            from: None,
            to: None,
            decided: vec![x],
            parts: vec![],
        };
        // a, c: free with the same anchor; b: free, other anchor; g: anchored to ground
        let free = vec![
            ("A".to_string(), 1),
            ("b".to_string(), 2),
            ("c".to_string(), 1),
        ];
        let scale: Vec<f64> = (0..20).map(|k| f64::from(k) * 1e-6).collect();
        let jumps = [5e-6];
        let names = |x: f64| -> Vec<(usize, usize, bool)> {
            let r: Vec<MeasResult> = ["pk", "lo", "av", "g", "d"]
                .iter()
                .map(|n| res(n, x))
                .collect();
            swpeak_hits(&jumps, &free, &scale, &specs, &r)
                .iter()
                .map(|h| (h.meas, h.samples, h.anchor_pair))
                .collect()
        };
        // at the jump and up to SWPEAK_POINTS samples after it: MAX/MIN with a free probe
        assert_eq!(
            names(5e-6),
            vec![(0, 0, false), (1, 0, false), (4, 0, true)]
        );
        assert_eq!(names(8e-6).len(), 3);
        assert_eq!(names(8e-6)[0].1, 3);
        // too late, or before any jump: nothing
        assert!(names(9e-6).is_empty());
        assert!(names(4e-6).is_empty());
        // no jumps or no free nodes: nothing
        let r = [res("pk", 5e-6)];
        assert!(swpeak_hits(&[], &free, &scale, &specs[..1], &r).is_empty());
        assert!(swpeak_hits(&jumps, &[], &scale, &specs[..1], &r).is_empty());
    }

    /// G6 Def Con notice: (A) a `.tran .meas` decided inside a closed interval,
    /// (B) >= 100 intervals over >= 10 of 20 bins; silent otherwise.
    #[test]
    fn defcon_notice_rule() {
        use crate::meas::parse_meas;
        let spec = |l: &str| parse_meas(l, AnalysisKind::Tran).unwrap();
        let specs = vec![
            spec(".meas tran pk MAX V(a)"),
            spec(".meas ac g MAX V(a)"),
            spec(".meas tran f MAX V(b)"),
        ];
        let res = |name: &str, x: f64, ok: bool| MeasResult {
            name: name.into(),
            value: if ok {
                Ok(Num::R(1.0))
            } else {
                Err(Stop::Fail(FailReason::NoCrossing))
            },
            at: None,
            from: None,
            to: None,
            decided: vec![x],
            parts: vec![],
        };
        let iv = [(1e-6, 2e-6), (5e-6, 6e-6)];
        let t = 1e-5;
        // inside (closed at both ends): named; the .ac and the FAILed one never
        for x in [1e-6, 1.5e-6, 6e-6] {
            let r = [res("pk", x, true), res("g", x, true), res("f", x, false)];
            let w = defcon_notice(&iv, 0, t, &specs, &r).expect("fires");
            assert!(w.starts_with("WARNING: Def Con"), "{w}");
            assert!(
                w.contains("pk (t = ") && !w.contains(" g (") && !w.contains("f (t"),
                "{w}"
            );
        }
        // outside every interval, few intervals: silent
        for x in [0.0, 9.99e-7, 2.0001e-6, 4.9e-6, 1e-5] {
            let r = [
                res("pk", x, true),
                res("g", 1.5e-6, true),
                res("f", 1.5e-6, false),
            ];
            assert_eq!(defcon_notice(&iv, 0, t, &specs, &r), None, "x = {x}");
        }
        assert_eq!(defcon_notice(&[], 0, t, &specs, &[]), None);
        // (B) recurrence: 100 intervals over all 20 bins fire without a .meas ...
        let spread: Vec<(f64, f64)> = (0..100)
            .map(|k| (k as f64 * 1e-7, k as f64 * 1e-7 + 1e-9))
            .collect();
        let w = defcon_notice(&spread, 100, t, &[], &[]).expect("recurrence fires");
        assert!(
            w.contains("in 100 interval(s) over 20 of 20 time bins"),
            "{w}"
        );
        assert!(w.contains("no .meas is decided inside"), "{w}");
        assert!(w.contains("values after it can be off too"), "{w}");
        // ... 99 do not, nor 100 in 9 bins (a startup cluster)
        assert_eq!(defcon_notice(&spread[..99], 99, t, &[], &[]), None);
        let cluster: Vec<(f64, f64)> = (0..100)
            .map(|k| (k as f64 * 4.4e-8, k as f64 * 4.4e-8 + 1e-9))
            .collect();
        assert_eq!(defcon_notice(&cluster, 100, t, &[], &[]), None);
        // a run that kept only its first intervals counts all of them
        let w = defcon_notice(&spread[..99], 150, t, &[], &[]).expect("150 recur");
        assert!(
            w.contains("in 150 interval(s) (the first 99 checked) over 20"),
            "{w}"
        );
    }

    #[test]
    fn value_formats() {
        assert_eq!(fmt_value(Num::R(0.437341), false), "0.437341");
        assert_eq!(fmt_value(Num::R(-35.1085), true), "(30.9082dB,180°)");
        assert_eq!(fmt_value(Num::R(0.0), true), "(-infdB,0°)");
        let z = parse_value("(-2.5844dB,-35.1085°)").unwrap();
        let back = fmt_value(z, true);
        assert_eq!(back, "(-2.5844dB,-35.1085°)");
        // Every display is read back
        let z = Num::C(C64::new(0.6, -0.8));
        for (f, text) in [
            (CplxFmt::Bode, "(-9.64327e-16dB,-53.1301°)"),
            (CplxFmt::Polar, "(1,-53.1301°)"),
            (CplxFmt::Cartesian, "(0.6,-0.8)"),
        ] {
            let shown = fmt_value_as(z, true, f, MeasDigits::default());
            if f != CplxFmt::Bode {
                assert_eq!(shown, text);
            }
            let Some(Num::C(b)) = parse_value(&shown) else {
                panic!("{shown}");
            };
            assert!(
                (b.re - 0.6).abs() < 1e-5 && (b.im + 0.8).abs() < 1e-5,
                "{shown}: {b:?}"
            );
        }
        assert_eq!(parse_value("(135,0)"), Some(Num::C(C64::new(135.0, 0.0))));
        assert_eq!(parse_value("(2,180°)"), Some(Num::C(C64::new(-2.0, 0.0))));
        assert_eq!(parse_value("(2,180Â°)"), Some(Num::C(C64::new(-2.0, 0.0))));
        assert_eq!(parse_value("(-infdB,0°)"), Some(Num::C(C64::new(0.0, 0.0))));
        assert_eq!(parse_value("0.5 AT 3"), Some(Num::R(0.5)));
        assert!(matches!(parse_value("nan"), Some(Num::R(x)) if x.is_nan()));
    }

    #[test]
    fn parses_ltspice_lines() {
        let t = "f1: v(out)=0.437341 at 0.0012345\r\nw1: v(out)=0.5 AT 0.00124692\r\nt1=0.00141115 FROM 0.000220495 TO 0.00163164\r\n\r\nMeasurement \"w8\" FAIL'ed\r\nc1: v(out)=(-2.5844dB,-35.1085°) at 1234\r\n\r\nMeasurement: vo\r\n  step\tv(out)\tat\r\n     1\t1.02758\t2.5\r\n     2\t1.00425\t2.5\r\n\r\nTotal elapsed time: 0.1 seconds.\n";
        let m = parse_log(t);
        assert_eq!(m["f1"], LogValue::Single(Some(Num::R(0.437341))));
        assert_eq!(m["w1"], LogValue::Single(Some(Num::R(0.00124692))));
        assert_eq!(m["t1"], LogValue::Single(Some(Num::R(0.00141115))));
        assert_eq!(m["w8"], LogValue::Single(None));
        assert!(matches!(m["c1"], LogValue::Single(Some(Num::C(_)))));
        assert_eq!(
            m["vo"],
            LogValue::Steps(vec![Some(Num::R(1.02758)), Some(Num::R(1.00425))])
        );
        assert!(!m.contains_key("total"));
    }
}

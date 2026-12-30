//! `.step` and `.temp` expansion into step points (LTspice 17.2.4 probes
//! `tests/decks/front/step_order.net`, `step_rules.net`, `step_lin.net`):
//! - nested `.step` cards form a Cartesian product in which the FIRST card varies fastest;
//! - `lin`: start, start+inc, start+2*inc, ... while short of stop, then exactly `stop`
//!   (`0 1 0.3` gives 0 .3 .6 .9 1; `0 1 0.1` gives 11 points ending at 1);
//! - `dec`/`oct`: a running product `x0 = start`, `x(k+1) = x(k) * r` with
//!   `r = exp(ln(10 or 2) / points)` (`1/r` when stop < start) while short of stop, then exactly
//!   `stop` (`oct 1 10 2` ends 8, 10; probes `step_oct_*`: `oct 1 10 2` gives
//!   1.414213562373095, 1.9999999999999996, ... not the correctly rounded powers). In a deck
//!   with `.hb`, which LTspice does not have, a whole number of decades or octaves from `start` is
//!   that power: a tone swept from 1 kHz has to be the tone 10 kHz there (the product is up to
//!   some hundred rounding steps off, and two tones that far apart are two);
//! - `list`: the values sorted and repeated values dropped (`list 1 2 1` runs 1, 2; `3 3 1` runs
//!   3, 1); the FIRST card ascending, a later card descending when its list has more falls
//!   than rises between neighbours, else ascending (LTspice 17.2.4 probes,
//!   30 lists: `list 1 -1` as a later card runs
//!   1, -1; `30 10 20` runs 10 20 30; `3 1 5 2` runs 5 3 2 1; `1 3 2 4 3` (a tie) ascending;
//!   `.step temp list 50 0 27 -10` likewise; the first card always ascending, probes
//!   `step_oct_p`, `step_oct_q`, `s3_first_desc`);
//! - run order: the FIRST `.step` card's values are sorted ascending (a descending lin/oct/dec
//!   first card runs upwards, probes `step_oct_j/k/m/o/r`); later lin/oct/dec cards keep their
//!   order (descending `oct` as the second card runs 8 4 2 1, `step_oct_n`; `step_lin` w).
//!
//! - `.step temp ...` (and `.temp` with several values) sweeps the circuit temperature;
//!   `.step param temp ...` (any case) only sets a parameter named `temp` and leaves the circuit
//!   temperature alone (probes `tests/decks/front/step_param_temp*.net`: LTspice's
//!   log names both `.step temp=...`, only the former with `°C`; a diode current, a resistor
//!   TC and MOS1 at 400 °C follow `.step temp` but stay at their 27 °C values under
//!   `.step param temp`).
//!
//! The last point is always stop; a point within 1e-9 of stop (lin: 1e-9 |inc|; dec/oct:
//! relative 1e-9 of stop) is not added before it (tie tolerance not probed).
//! `.step <item> file=<name>` (also `file <name>`): the values of a text file ([`file_words`]),
//! ascending and each value once, on every card. LTspice 26.2.1 for macOS is the reference
//! (35 probe decks); LTspice 17.2.4 for macOS refuses the form ("Expected sweep starting value").
//! Refused there and here: an empty field at a comma, `{}`, a file without values, `lin` with a
//! file, a name with a blank without quotes. One value alone is refused there ("only one step")
//! and runs here, as `list` with one value does.
//!
//! `.step` of sources or model parameters is declined (M2).
//!
//! Nested `.dc` (LTspice 17.2.4 probes `tests/decks/ac/dc_nest{1,2,3}.net`): the outer levels
//! (the second and later source sweeps of the card) run exactly like `.step` points that set
//! the source's DC value: the log has `.step v2=0` per outer point (`.step v2=2 i1=0.001`:
//! the second level varies fastest, the card order), `.meas` gives one row per point, the raw
//! file is `stepped`. Their values follow the `.dc` rules (`fs_spec::sweep::dc_values`; a
//! descending outer level keeps its order: `V2 2 1 0.5` runs 2, 1.5, 1, no sort). With
//! `.step` cards the `.dc` outer levels vary fastest (`.step v2=0 rr=1000`); the first-card
//! sort rule applies to the first `.step` card.
//!
//! Further `.dc` forms (LTspice 17.2.4 probes `devprobe/rs4_*`, decks
//! `tests/decks/devprobe/rs4_*.net`): an outer `temp` level runs like `.step temp` (log `.step
//! temp=0`); `.dc [lin|dec|oct] param X ...` (only as the FIRST level; LTspice stops with a
//! syntax error elsewhere) is a stepped `.op` over the parameter, the parameter varying fastest
//! (raw plot `Operating Point`, `stepped`, first column `x`), outer levels as above. `list`
//! levels run their values as given when strictly ascending (else declined,
//! `fs_spec::sweep::list_values`).
//!
//! An inner (first or only) `temp` level (probes `devprobe/rs4_dt*`)
//! also becomes step points, varying fastest, while the circuit keeps the `.dc temp` analysis:
//! the job layer runs each run of consecutive temperature points in order as `.op`s, each
//! warm-started from the previous point's solution (fs-core `Sim::set_op_start`), and writes
//! them as one `DC transfer characteristic` plot on the axis `temperature`.

use fs_ir::StepPoint;

use crate::Severity;
use crate::diag::Diags;
use crate::elab::{Elab, LErr, ParseCache, decline, err, has_hb};
use crate::lex::split_tokens;
use crate::library::Lib;
use crate::num::lt_value;

#[derive(Clone, Debug, PartialEq)]
pub struct StepSpec {
    /// Lower-case parameter name, or `temp`.
    pub name: String,
    pub values: Vec<f64>,
    /// The circuit temperature sweep (`.step temp`, `.temp` list); false for every
    /// `.step param`, also `.step param temp` (module docs).
    pub temperature: bool,
    /// An outer level of a nested `.dc`: `name` is the lower-case V or I source whose DC
    /// value the point sets (module docs).
    pub source: bool,
    /// A level of a `.dc` card run as step points (an outer source or `temp` level, or a
    /// `param` level; module docs).
    pub dc: bool,
}

/// The parameter that numbers the states of `phases=`.
pub const PHASE: &str = "phase";

const MAX_POINTS: usize = 100_000;
/// `.step lin` end rule: `stop` is added after the last grid point only when it lies at least
/// this fraction of the step beyond it (LTspice 17.2.4 probes).
const LIN_END_TOL: f64 = 1e-3;
/// `.step dec/oct` end rule: the same against the next step's width (`last * r - last`).
const LOG_END_TOL: f64 = 1e-2;

/// `whole`: a point of `dec` / `oct` a whole number of decades or octaves from `start` is
/// `start * 10^m` or `start * 2^m`, rounded once (module docs).
fn sweep(mode: &str, start: f64, stop: f64, inc: f64, whole: bool) -> Result<Vec<f64>, LErr> {
    let mut v = Vec::new();
    match mode {
        "lin" => {
            if inc == 0.0 || !inc.is_finite() {
                return Err(err("lt:step:increment", ".step increment is zero"));
            }
            if (stop - start) * inc < 0.0 {
                return Ok(vec![start]);
            }
            let tol = inc.abs() * 1e-9;
            let mut k = 0u32;
            loop {
                let x = start + f64::from(k) * inc;
                let short = if inc > 0.0 {
                    x < stop - tol
                } else {
                    x > stop + tol
                };
                if !short || v.len() > MAX_POINTS {
                    break;
                }
                v.push(x);
                k += 1;
            }
            // end rule (LTspice 17.2.4 probes): `stop` is
            // added only when it lies at least 1e-3 of a step beyond the last grid point (10.001
            // after 10 with step 1: not added; 10.002 and 9.999: added; a grid point beyond stop
            // is never emitted)
            if v.last()
                .is_none_or(|&l| (stop - l) * inc.signum() >= LIN_END_TOL * inc.abs())
            {
                v.push(stop);
            }
        }
        "dec" | "oct" => {
            let base: f64 = if mode == "dec" { 10.0 } else { 2.0 };
            if start <= 0.0 || stop <= 0.0 || inc <= 0.0 {
                return Err(err(
                    "lt:step:log-range",
                    format!(".step {mode} needs positive start, stop and points"),
                ));
            }
            // a running product (probes step_oct_*, bit-exact on the raws' step axis):
            // x0 = start, x(k+1) = x(k) * r, r = exp(ln(base) / points), 1/r when stop < start
            let mut r = fs_libm::exp(fs_libm::log(base) / inc);
            if stop < start {
                r = 1.0 / r;
            }
            let mut x = start;
            let mut k = 0u32;
            loop {
                let m = f64::from(k) / inc;
                if whole && k > 0 && m.fract() == 0.0 {
                    let far = fs_libm::powi(base, m as i32);
                    if far.is_finite() {
                        x = if stop < start {
                            start / far
                        } else {
                            start * far
                        };
                    }
                }
                let short = if stop >= start {
                    x < stop * (1.0 - 1e-9)
                } else {
                    x > stop * (1.0 + 1e-9)
                };
                if !short || v.len() > MAX_POINTS {
                    break;
                }
                v.push(x);
                x *= r;
                k += 1;
            }
            // end rule (probes f2log.py: dec/oct x 1/3/10 points, 1 and 3 decades/octaves): `stop`
            // is added only when it lies at least 1e-2 of the next step (last * r - last) beyond
            // the last grid point; descending sweeps measure against their own next step
            // (|last * r - last|, r < 1; probes f481gen.py/f482gen.py)
            if v.last()
                .is_none_or(|&l| (stop - l).abs() >= LOG_END_TOL * (l * r - l).abs())
            {
                v.push(stop);
            }
        }
        _ => unreachable!(),
    }
    if v.len() > MAX_POINTS {
        return Err(err("lt:step:too-many", ".step has too many points"));
    }
    Ok(v)
}

/// Parse every `.step` and `.temp` card. Returns the step specs (card order) and the
/// circuit temperature for decks without a stepped temperature. `set`: the run's changed
/// values (the cards may read a `.param`).
pub fn plan(
    lib: &Lib,
    diags: &mut Diags,
    cache: &mut ParseCache,
    set: Option<&crate::vary::Resolved>,
) -> (Vec<StepSpec>, f64) {
    let mut specs: Vec<StepSpec> = Vec::new();
    let mut first_step = true;
    let mut temp = fs_spec::defaults::TEMP;
    let (mut dc_specs, mut n_dc, mut nested_at) = (Vec::new(), 0, None);
    let mut e = Elab::new(lib, diags, cache, &[], temp);
    if let Some(set) = set {
        e.vary_set(set);
    }
    for d in &lib.directives {
        let dp = d.dialect.prefix();
        match d.word.as_str() {
            "temp" => {
                e.diags.feature(format!("{dp}:dot:temp"));
                let toks = split_tokens(&d.rest);
                let mut vals = Vec::new();
                for t in &toks {
                    match e.eval_num_pub(t) {
                        Ok(v) => vals.push(v),
                        Err(x) => e.diags.push(x.sev, x.key, Some(d.loc), x.msg),
                    }
                }
                match vals.len() {
                    0 => {}
                    1 => temp = vals[0],
                    _ => {
                        e.diags.push(
                            Severity::Note,
                            "lt:dot:temp:list",
                            Some(d.loc),
                            ".temp with several values is run as a temperature sweep",
                        );
                        specs.push(StepSpec {
                            name: "temp".into(),
                            values: vals,
                            temperature: true,
                            source: false,
                            dc: false,
                        });
                    }
                }
            }
            "step" => {
                e.diags.feature(format!("{dp}:dot:step"));
                match parse_step(&mut e, &d.rest, d.loc.file, has_hb(lib)) {
                    Ok((mut s, list)) => {
                        // the first card's values run in ascending order, a list on a later
                        // card by its trend (module docs)
                        let first = std::mem::take(&mut first_step) && specs.is_empty();
                        if list {
                            order_list(&mut s.values, first);
                        } else if first {
                            s.values.sort_by(f64::total_cmp);
                        }
                        specs.push(s);
                    }
                    Err(x) => e.diags.push(x.sev, x.key, Some(d.loc), x.msg),
                }
            }
            "dc" => {
                let toks = split_tokens(&d.rest);
                n_dc += 1;
                // errors are reported by the elaboration of the card
                let Ok(levels) = e.dc_card(&toks) else {
                    continue;
                };
                // the levels run as step points: all of them after a `param` or `temp` first
                // level, else the outer ones (the inner level is the `.dc` axis); the points
                // of an inner `temp` level form one `.dc` sweep again in the job layer
                // (module docs)
                let first = usize::from(!(levels[0].param || levels[0].sweep.source == "temp"));
                if levels.len() > first {
                    dc_specs.clear();
                    for (k, l) in levels[first..].iter().enumerate() {
                        let temperature = !l.param && l.sweep.source == "temp";
                        // an inner `temp` level: LTspice's kelvin law
                        let values = if k + first == 0 && temperature {
                            fs_spec::sweep::dc_temp_values(&l.sweep)
                        } else {
                            fs_spec::sweep::dc_values(&l.sweep)
                        };
                        match values {
                            Ok((values, _)) => {
                                dc_specs.push(StepSpec {
                                    name: l.sweep.source.clone(),
                                    values,
                                    temperature,
                                    source: !l.param && !temperature,
                                    dc: true,
                                });
                            }
                            Err((key, msg)) => {
                                e.diags.push(Severity::Unsupported, key, Some(d.loc), msg);
                                dc_specs.clear();
                                break;
                            }
                        }
                    }
                    nested_at = Some(d.loc);
                }
            }
            _ => {}
        }
    }
    if let Some(loc) = nested_at {
        if n_dc > 1 {
            e.diags.push(
                Severity::Unsupported,
                "lt:dc:nested-multi",
                Some(loc),
                "a nested .dc together with another .dc card is not supported",
            );
        }
        if dc_specs.iter().filter(|s| s.temperature).count() > 1 {
            e.diags.push(
                Severity::Unsupported,
                "lt:dc:temp-twice",
                Some(loc),
                "a .dc card with two temp levels is not supported (not probed)",
            );
        }
        if dc_specs.iter().any(|s| s.temperature) && specs.iter().any(|s| s.temperature) {
            e.diags.push(
                Severity::Unsupported,
                "lt:dc:temp-step",
                Some(loc),
                "a .dc temp level together with .step temp or a .temp list is not supported",
            );
        }
        // the outer `.dc` levels vary fastest (module docs)
        specs.splice(0..0, dc_specs);
    }
    // `.tran ... then=1m phases=8`: every point of the deck once from each of the states
    for d in lib.directives.iter().filter(|d| d.word == "tran") {
        if let Some(n) = e.phases(&split_tokens(&d.rest)) {
            specs.push(StepSpec {
                name: PHASE.into(),
                values: (0..n).map(f64::from).collect(),
                temperature: false,
                source: false,
                dc: false,
            });
            if lib.scopes[0].params.contains_key(PHASE) {
                e.diags.push(
                    Severity::Unsupported,
                    "fs:tran:phases",
                    Some(d.loc),
                    "phases= sets the parameter phase, which this deck has already: rename that one",
                );
            }
            break;
        }
    }
    (specs, temp)
}

/// A `.step` number: a plain (optionally signed) number with LTspice's netlist parser
/// ([`lt_value`]: `3.3` = 33 * 0.1 = 3.3000000000000003, probe `step_oct_b`'s step axis),
/// anything else as a constant expression.
fn step_num(e: &mut Elab, t: &str) -> Result<f64, LErr> {
    let s = t.trim();
    let (neg, body) = match s.as_bytes().first() {
        Some(b'-') => (true, &s[1..]),
        Some(b'+') => (false, &s[1..]),
        _ => (false, s),
    };
    match lt_value(body) {
        Some(v) if neg => Ok(-v),
        Some(v) => Ok(v),
        None => e.eval_num_pub(t),
    }
}

/// A `.step ... list` card's run order (module docs): sorted, repeated values dropped,
/// ascending on the first card; on a later card descending when the given list falls more
/// often than it rises between neighbours (a tie runs ascending).
fn order_list(values: &mut Vec<f64>, first: bool) {
    let trend: i64 = (values.windows(2))
        .map(|w| match w[1].partial_cmp(&w[0]) {
            Some(std::cmp::Ordering::Greater) => 1,
            Some(std::cmp::Ordering::Less) => -1,
            _ => 0,
        })
        .sum();
    values.sort_by(f64::total_cmp);
    values.dedup_by(|a, b| a == b);
    if !first && trend < 0 {
        values.reverse();
    }
}

/// The words that say how a `.step` card spaces its values.
fn is_mode(t: &str) -> bool {
    ["lin", "oct", "dec"]
        .iter()
        .any(|m| t.eq_ignore_ascii_case(m))
}

/// The file of `.step <item> file=<name>` (also `file <name>`, module docs).
pub(crate) fn file_of(toks: &[String]) -> Option<String> {
    let i = usize::from(toks.first().is_some_and(|t| is_mode(t)));
    let item = if toks.get(i)?.eq_ignore_ascii_case("param") {
        2
    } else {
        1
    };
    let mut rest = toks.get(i + item..)?;
    if rest.first().is_some_and(|t| is_mode(t)) {
        rest = &rest[1..];
    }
    let text = rest.join(" ");
    let name = text
        .get(..4)
        .filter(|w| w.eq_ignore_ascii_case("file"))
        .map(|_| &text[4..])
        .filter(|n| n.starts_with([' ', '=', '"']))?;
    let name = name.trim_start_matches([' ', '=']).trim();
    Some(name.trim_matches(['"', '\'']).to_string())
}

/// The words of a `.step ... file=` file with their line numbers: separated by blanks, commas and
/// line ends, comments as in a netlist (a line that begins with `*`, the rest of a line after
/// `;`), a `+` at the beginning of a line without meaning. An empty field at a comma is an empty
/// word.
pub(crate) fn file_words(text: &str) -> Vec<(usize, String)> {
    let mut v = Vec::new();
    for (k, l) in text.trim_start_matches('\u{feff}').lines().enumerate() {
        let l = l.trim_start();
        if l.starts_with('*') {
            continue;
        }
        let l = l.split(';').next().unwrap_or("");
        for field in l.split(',') {
            let n = v.len();
            v.extend(
                (field.split_whitespace())
                    .filter(|w| *w != "+")
                    .map(|w| (k + 1, w.to_string())),
            );
            if v.len() == n && l.contains(',') {
                v.push((k + 1, String::new()));
            }
        }
    }
    v
}

/// The values of a `.step ... file=` file in run order (module docs): plain numbers.
fn file_values(name: &str, words: &[(usize, String)]) -> Result<Vec<f64>, LErr> {
    let bad = |line: usize, w: &str| {
        err(
            "lt:step:file",
            format!(".step: {name}, line {line}: \"{w}\" is not a number"),
        )
    };
    let mut v = Vec::with_capacity(words.len());
    for (line, w) in words {
        if w.is_empty() {
            let m = format!(".step: {name}, line {line}: a value is missing at a comma");
            return Err(err("lt:step:file", m));
        }
        let (neg, body) = match w.strip_prefix('-') {
            Some(b) => (true, b),
            None => (false, w.strip_prefix('+').unwrap_or(w)),
        };
        let x = (lt_value(body).filter(|x| x.is_finite())).ok_or_else(|| bad(*line, w))?;
        v.push(if neg { -x } else { x });
    }
    if v.is_empty() {
        return Err(err("lt:step:file", format!(".step: {name} has no values")));
    }
    v.sort_by(f64::total_cmp);
    v.dedup_by(|a, b| a == b);
    Ok(v)
}

/// One `.step` card; `true` with a `list` (its values in the card's order, [`order_list`]).
/// `whole`: [`sweep`].
fn parse_step(e: &mut Elab, rest: &str, from: u32, whole: bool) -> Result<(StepSpec, bool), LErr> {
    let toks = split_tokens(rest);
    let mut i = 0;
    let mut mode = "lin".to_string();
    let take_mode = |i: &mut usize, mode: &mut String| {
        if let Some(t) = toks.get(*i) {
            let l = t.to_ascii_lowercase();
            if matches!(l.as_str(), "lin" | "oct" | "dec") {
                *mode = l;
                *i += 1;
            }
        }
    };
    take_mode(&mut i, &mut mode);
    let what = toks
        .get(i)
        .map(|t| t.to_ascii_lowercase())
        .ok_or_else(|| err("syntax:step", "empty .step"))?;
    i += 1;
    let temperature = what == "temp";
    let name = match what.as_str() {
        "param" => {
            let n = toks
                .get(i)
                .ok_or_else(|| err("syntax:step", ".step param without a name"))?;
            i += 1;
            n.to_ascii_lowercase()
        }
        "temp" => "temp".to_string(),
        other => {
            let key = if other.contains('(') {
                "lt:step:model"
            } else {
                "lt:step:source"
            };
            return Err(decline(
                key,
                format!(".step of {other} (a source or model parameter) is not supported yet"),
            ));
        }
    };
    take_mode(&mut i, &mut mode);
    let rest = &toks[i.min(toks.len())..];
    if let Some(file) = file_of(&toks) {
        if toks.iter().take(i).any(|t| is_mode(t)) {
            return Err(err(
                "syntax:step",
                ".step ... file= takes no lin, dec or oct: the file has the values",
            ));
        }
        if file.contains(' ') && !toks.iter().any(|t| t.contains(['"', '\''])) {
            return Err(err(
                "syntax:step",
                format!(".step: a file name with a blank needs quotes: file=\"{file}\""),
            ));
        }
        let read = (e.lib.step_files.iter()).find(|s| s.0 == from && s.1 == file);
        let words = match read {
            Some((_, _, Ok(w))) => w,
            Some((_, _, Err(m))) => {
                return Err(err("lt:step:file", format!(".step: {file}: {m}")));
            }
            None => return Err(err("lt:step:file", format!(".step: {file}: not read"))),
        };
        return Ok((
            StepSpec {
                name,
                values: file_values(&file, words)?,
                temperature,
                source: false,
                dc: false,
            },
            false,
        ));
    }
    if rest.first().is_some_and(|t| t.eq_ignore_ascii_case("list")) {
        let mut values = Vec::new();
        for t in &rest[1..] {
            values.push(step_num(e, t)?);
        }
        if values.is_empty() {
            return Err(err("syntax:step", ".step list without values"));
        }
        return Ok((
            StepSpec {
                name,
                values,
                temperature,
                source: false,
                dc: false,
            },
            true,
        ));
    }
    if rest.len() != 3 {
        return Err(err(
            "syntax:step",
            ".step needs start, stop and increment (or list)",
        ));
    }
    let a = step_num(e, &rest[0])?;
    let b = step_num(e, &rest[1])?;
    let c = step_num(e, &rest[2])?;
    Ok((
        StepSpec {
            name,
            values: sweep(&mode, a, b, c, whole)?,
            temperature,
            source: false,
            dc: false,
        },
        false,
    ))
}

/// The circuit temperature and the parameter overrides of `point` (one of `points(specs)`):
/// the temperature is the value of the temperature sweep, else `temp` (`.temp` or the
/// default); every other swept value, also that of a `.step param temp`, is a parameter.
pub fn point_env(specs: &[StepSpec], point: &StepPoint, temp: f64) -> (f64, Vec<(String, f64)>) {
    // `point.values` lists the specs outermost (last card) first
    let n = specs.len();
    let k = specs.iter().position(|s| s.temperature).map(|k| n - 1 - k);
    let t = k
        .and_then(|k| point.values.get(k))
        .map_or(temp, |&(_, v)| v);
    let params = point
        .values
        .iter()
        .enumerate()
        .filter(|&(j, _)| Some(j) != k && !specs[n - 1 - j].source)
        .map(|(_, x)| x.clone())
        .collect();
    (t, params)
}

/// LTspice's nested `.dc` plotwinsize rule (LTspice 17.2.4 probes
/// `tests/decks/ac/dc_nestw*.net`): with an EXPLICIT `.options plotwinsize=W` (0 counts as
/// 300; without the option nothing is dropped) and an inner sweep of `N > 1` points with
/// `(N - 1) % W == 0`, every outer point after the first loses its first inner point (solved,
/// not written: neither in the raw file nor for `.meas`; with 3 levels every outer point after
/// the first). Returns whether `c` (the circuit of `point`) drops its first row; `Err` with a
/// decline message where the rule holds next to `.step` cards (LTspice drops irregularly there:
/// steps 2, 3 and 6 of 6 in one probe, only step 2 in another).
pub fn nested_dc_drop(
    specs: &[StepSpec],
    point: &StepPoint,
    c: &fs_ir::Circuit,
) -> Result<bool, String> {
    if !specs.iter().any(|s| s.dc) {
        return Ok(false);
    }
    let Some(w) = c.options.plotwinsize else {
        return Ok(false);
    };
    let w = if w == 0 { 300 } else { w as usize };
    let Some(fs_ir::Analysis::Dc { sweeps }) = c.analyses.first() else {
        return Ok(false);
    };
    let n = match sweeps.last().map(fs_spec::sweep::dc_values) {
        Some(Ok((v, _))) => v.len(),
        // the core reports a bad sweep
        _ => return Ok(false),
    };
    if n <= 1 || (n - 1) % w != 0 {
        return Ok(false);
    }
    // an inner `temp` level: alone it is no nested sweep; inside outer levels
    // whether LTspice drops its first point is not probed
    if sweeps.last().is_some_and(|s| s.source == "temp") {
        if specs.len() == 1 {
            return Ok(false);
        }
        return Err(format!(
            "a .dc temp level inside outer levels or .step, .options plotwinsize={w} and {n} \
             temperatures: whether LTspice drops the first temperature of the later steps is not \
             probed"
        ));
    }
    if specs.iter().any(|s| s.dc && !s.source) {
        return Err(format!(
            "a nested .dc with an outer temp level, .options plotwinsize={w} and {n} inner \
             points: whether LTspice drops the first inner point of the later steps is not \
             probed"
        ));
    }
    if specs.iter().any(|s| !s.dc) {
        return Err(format!(
            "a nested .dc with .options plotwinsize={w} and {n} inner points together with \
             .step: LTspice drops the first inner point of some steps irregularly (not \
             reproduced)"
        ));
    }
    Ok(point.index > 0)
}

/// The source DC values `point` sets (the outer levels of a nested `.dc`, module docs).
pub fn point_sources(specs: &[StepSpec], point: &StepPoint) -> Vec<(String, f64)> {
    let n = specs.len();
    point
        .values
        .iter()
        .enumerate()
        .filter(|&(j, _)| specs.get(n - 1 - j).is_some_and(|s| s.source))
        .map(|(_, x)| x.clone())
        .collect()
}

/// All step points; the first spec varies fastest. `values` are listed outermost first.
pub fn points(specs: &[StepSpec]) -> Result<Vec<StepPoint>, LErr> {
    let total: usize = specs.iter().map(|s| s.values.len()).product();
    if total > MAX_POINTS {
        return Err(err("lt:step:too-many", "nested .step has too many points"));
    }
    let mut out = Vec::with_capacity(total);
    for idx in 0..total {
        let mut rem = idx;
        let mut vals = Vec::with_capacity(specs.len());
        for s in specs {
            let n = s.values.len();
            vals.push((s.name.clone(), s.values[rem % n]));
            rem /= n;
        }
        vals.reverse();
        out.push(StepPoint {
            index: idx as u32,
            values: vals,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_of_a_card() {
        let f = |t: &str| file_of(&split_tokens(t));
        for t in [
            "param r file=a.txt",
            "param r file = a.txt",
            "PARAM r FILE=\"a.txt\"",
            "param r file a.txt",
            "temp file=a.txt",
            "lin param r file=a.txt",
        ] {
            assert_eq!(f(t).as_deref(), Some("a.txt"), "{t}");
        }
        assert_eq!(f("param r file=\"a b.txt\"").as_deref(), Some("a b.txt"));
        for t in [
            "param file 1 2 1",
            "param r list 1 2",
            "param r 1 2 1",
            "",
            "param",
        ] {
            assert_eq!(f(t), None, "{t}");
        }
    }

    #[test]
    fn the_words_of_a_file() {
        let w = file_words("\u{feff}* head\n1k, 2.5Meg ; note 9\r\n\n+ 3 -4\t5e-3\n;x\n7");
        let v = file_values("f", &w).unwrap();
        assert_eq!(v, [-4.0, 5e-3, 3.0, 7.0, 1e3, 2.5e6]);
        assert_eq!(w[5].0, 6);
        let e = file_values("f", &file_words("1\n{2*k}\n")).unwrap_err();
        assert!(e.msg.contains("line 2"), "{}", e.msg);
        assert!(file_values("f", &file_words("* nothing\n\n")).is_err());
        // an empty field, as LTspice 26.2.1
        for t in ["1k,,2k", "1k,\n2k", "1k\n,2k", "1 , ; note", "1, ,2"] {
            let e = file_values("f", &file_words(t)).unwrap_err();
            assert!(e.msg.contains("missing at a comma"), "{t}: {}", e.msg);
        }
        let v = file_values("f", &file_words("2 , 1,3 2\n")).unwrap();
        assert_eq!(v, [1.0, 2.0, 3.0]);
    }

    /// Every `list` order LTspice 17.2.4 ran (probes
    /// `st_*`, `s2_*`, `s3_*`): (given, first card, run order).
    #[test]
    fn list_order_matches_ltspice() {
        let cases: &[(&[f64], bool, &[f64])] = &[
            (&[1., -1.], true, &[-1., 1.]),
            (&[3., -1., 2., -5.], true, &[-5., -1., 2., 3.]),
            (&[-2., 1.], true, &[-2., 1.]),
            (&[3., 1., 2.], true, &[1., 2., 3.]),
            (&[-1., 1.], true, &[-1., 1.]),
            (&[1., 5., 3.], true, &[1., 3., 5.]),
            (&[3., 1., 5., 2.], true, &[1., 2., 3., 5.]),
            (&[2., 1., 2.], true, &[1., 2.]),
            (&[1., -1.], false, &[1., -1.]),
            (&[5., 3.], false, &[5., 3.]),
            (&[2., 1.], false, &[2., 1.]),
            (&[1., 2.], false, &[1., 2.]),
            (&[3., -1., 2., -5.], false, &[3., 2., -1., -5.]),
            (&[30., 10., 20.], false, &[10., 20., 30.]),
            (&[0.5, -3., -2., 4.], false, &[-3., -2., 0.5, 4.]),
            (&[1., 5., 3.], false, &[1., 3., 5.]),
            (&[3., 1., 5., 2.], false, &[5., 3., 2., 1.]),
            (&[5., 1., 3.], false, &[1., 3., 5.]),
            (&[2., -3., 4., -1.], false, &[4., 2., -1., -3.]),
            (&[2., 9., 4., 7.], false, &[2., 4., 7., 9.]),
            (&[1., 2., 1.], false, &[1., 2.]),
            (&[4., -2., 7., -3., 1.], false, &[-3., -2., 1., 4., 7.]),
            (&[3., 3., 1.], false, &[3., 1.]),
            (&[1., 10., 9., 8.], false, &[10., 9., 8., 1.]),
            (&[10., 1., 2., 3.], false, &[1., 2., 3., 10.]),
            (&[1., 3., 2., 4., 3.], false, &[1., 2., 3., 4.]),
            (&[5., 4., 3., 10.], false, &[10., 5., 4., 3.]),
            (&[2., 1., 1., 3.], false, &[1., 2., 3.]),
            (&[1., 1.], false, &[1.]),
            (&[4., 4., 3., 3., 5.], false, &[3., 4., 5.]),
            (&[1., 2., 3., 2., 1., 0.], false, &[3., 2., 1., 0.]),
            (&[0., 1., 0., 1., 0.], false, &[0., 1.]),
            (&[3., 2., 2., 2., 4.], false, &[2., 3., 4.]),
            (&[50., 0., 27., -10.], false, &[50., 27., 0., -10.]),
        ];
        for (given, first, want) in cases {
            let mut v = given.to_vec();
            order_list(&mut v, *first);
            assert_eq!(&v, want, "{given:?} first={first}");
        }
    }

    /// In a deck with `.hb` a whole decade or octave is that number; the rest and all other decks keep
    /// the running product.
    #[test]
    fn whole_decades_in_a_deck_with_hb() {
        for n in [1usize, 3, 5, 10, 20, 50, 100] {
            for (mode, a, far) in [("dec", 1e3, 1e3), ("oct", 3.3, 8.0)] {
                let base = if mode == "dec" { 10.0 } else { 2.0 };
                let v = sweep(mode, a, a * far, n as f64, true).unwrap();
                assert_eq!(v.len(), 3 * n + 1);
                assert_eq!((v[n], v[2 * n]), (a * base, a * base * base), "{mode} {n}");
                let down = sweep(mode, a * far, a, n as f64, true).unwrap();
                assert_eq!(down[2 * n], a * far / (base * base), "{mode} {n}");
                let old = sweep(mode, a, a * far, n as f64, false).unwrap();
                assert_eq!(old.len(), v.len());
                assert_eq!(old[..n], v[..n]);
                for (x, y) in old.iter().zip(&v) {
                    assert!((x / y - 1.0).abs() < 1e-13);
                }
            }
        }
        // the product is too far off for two tones that are to be one
        let old = sweep("dec", 1e3, 1e6, 50.0, false).unwrap();
        assert!((old[100] / 1e5 - 1.0).abs() > 16.0 * f64::EPSILON);
    }

    #[test]
    fn lin_rules() {
        assert_eq!(
            sweep("lin", 0.0, 1.0, 0.3, false).unwrap(),
            vec![0.0, 0.3, 0.6, 0.8999999999999999, 1.0]
        );
        assert_eq!(sweep("lin", 0.0, 1.0, 0.1, false).unwrap().len(), 11);
        assert_eq!(
            sweep("lin", 1.0, 0.0, -0.5, false).unwrap(),
            vec![1.0, 0.5, 0.0]
        );
        let o = sweep("oct", 1.0, 10.0, 2.0, false).unwrap();
        assert_eq!(o.len(), 8);
        assert_eq!(*o.last().unwrap(), 10.0);
        let d = sweep("dec", 1.0, 100.0, 3.0, false).unwrap();
        assert_eq!(d.len(), 7);
    }

    /// End rules against LTspice 17.2.4 (probes f2log.py on an Apple M4 Mac):
    /// `stop` is appended only when it lies >= 1e-3 step (lin) / >= 1e-2 next step (dec/oct)
    /// beyond the last grid point.
    #[test]
    fn end_rules_match_ltspice() {
        let n = |m, a, b, s| sweep(m, a, b, s, false).unwrap().len();
        // lin: 0 3 6 9 10; 10.001 after 10 not added, 10.002 added; 9.999 replaces 10
        assert_eq!(
            sweep("lin", 0.0, 10.0, 3.0, false).unwrap(),
            vec![0.0, 3.0, 6.0, 9.0, 10.0]
        );
        assert_eq!(n("lin", 0.0, 10.001, 1.0), 11);
        assert_eq!(n("lin", 0.0, 10.002, 1.0), 12);
        assert_eq!(
            *sweep("lin", 0.0, 9.999, 1.0, false)
                .unwrap()
                .last()
                .unwrap(),
            9.999
        );
        assert_eq!(n("lin", 0.0, 9.999, 1.0), 11);
        // the last grid point is kept when stop is within the tolerance (LT: 0.999999999)
        let v = sweep("lin", 0.0, 1.0, 0.333333333, false).unwrap();
        assert_eq!(v.len(), 4);
        assert!(*v.last().unwrap() < 1.0);
        // grid point a hair beyond stop: stop itself (LT: exactly 0.3)
        assert_eq!(
            *sweep("lin", 0.0, 0.3, 0.1, false).unwrap().last().unwrap(),
            0.3
        );
        // descending: 10.001 .. 0.001 (0 not added), 10 .. 0 then -0.001 added
        assert_eq!(n("lin", 10.001, 0.0, -1.0), 11);
        assert_eq!(n("lin", 10.0, -0.001, -1.0), 12);
        // step_filter shape: last grid point 1e-3 step short of stop: not added
        let v = sweep("lin", 0.0, 10000.0, 9.009009, false).unwrap();
        assert!(*v.last().unwrap() < 10000.0);
        assert_eq!(n("lin", 0.0, 10000.0, 9.009), 1112);
        // dec/oct: 1 10 100 for stop 101 (dec 1); oct 1 2 4 8 for 8.04, 8.08 added
        assert_eq!(n("dec", 1.0, 101.0, 1.0), 3);
        assert_eq!(n("dec", 1.0, 5.0, 1.0), 2);
        assert_eq!(n("oct", 1.0, 8.04, 1.0), 4);
        assert_eq!(n("oct", 1.0, 8.08, 1.0), 5);
        // threshold at 1e-2 of the next step: dec 10/decade 0.011 vs 0.012 step, oct 10 0.009/0.011
        assert_eq!(
            n("dec", 1.0, fs_libm::pow(10.0, 1.0 + 0.011 / 10.0), 10.0),
            11
        );
        assert_eq!(
            n("dec", 1.0, fs_libm::pow(10.0, 1.0 + 0.012 / 10.0), 10.0),
            12
        );
        assert_eq!(
            n("oct", 1.0, fs_libm::pow(2.0, 1.0 + 0.009 / 10.0), 10.0),
            11
        );
        assert_eq!(
            n("oct", 1.0, fs_libm::pow(2.0, 1.0 + 0.011 / 10.0), 10.0),
            12
        );
        assert_eq!(n("dec", 1.0, fs_libm::pow(10.0, 1.02), 1.0), 2);
        // descending lin (probes ld09/ld11): the same 1e-3 step threshold
        assert_eq!(n("lin", 10.0, -0.0009, -1.0), 11);
        assert_eq!(n("lin", 10.0, -0.0011, -1.0), 12);
        // descending dec/oct (probes t_*: stop 3 % inside / outside the threshold
        // 1e-2 * |last * r - last| with r < 1, last = 1): LTspice 17.2.4 adds only the outer one
        for (m, start, ppd, grid, inside, outside) in [
            ("dec", 100.0, 1.0, 3, 0.991268817791556, 0.990731255107948),
            ("dec", 100.0, 3.0, 7, 0.994801922630034, 0.994481280878442),
            ("dec", 100.0, 10.0, 21, 0.998004922285546, 0.997881646216017),
            ("oct", 4.0, 1.0, 3, 0.995149635623973, 0.99485038687598),
            ("oct", 4.0, 3.0, 7, 0.997998833134106, 0.997875181215927),
            ("oct", 4.0, 10.0, 21, 0.999350413491342, 0.999310246743006),
        ] {
            assert_eq!(n(m, start, inside, ppd), grid, "{m} {ppd} inside");
            assert_eq!(n(m, start, outside, ppd), grid + 1, "{m} {ppd} outside");
        }
    }

    /// `.step param temp` is a parameter, `.step temp` the temperature (module docs).
    #[test]
    fn temperature_only_from_step_temp() {
        let spec = |name: &str, values: Vec<f64>, temperature| StepSpec {
            name: name.into(),
            values,
            temperature,
            source: false,
            dc: false,
        };
        let s = vec![
            spec("temp", vec![0.0, 400.0], false),
            spec("temp", vec![50.0, 100.0], true),
            spec("r", vec![1.0], false),
        ];
        let p = points(&s).unwrap();
        let e: Vec<(f64, Vec<(String, f64)>)> = p.iter().map(|x| point_env(&s, x, 27.0)).collect();
        let t: Vec<f64> = e.iter().map(|x| x.0).collect();
        assert_eq!(t, vec![50.0, 50.0, 100.0, 100.0]);
        assert_eq!(e[1].1, vec![("r".into(), 1.0), ("temp".into(), 400.0)]);
        let s = vec![spec("temp", vec![0.0, 400.0], false)];
        let p = points(&s).unwrap();
        let e = point_env(&s, &p[1], 27.0);
        assert_eq!(e, (27.0, vec![("temp".into(), 400.0)]));
    }

    /// Outer `.dc` levels are source values, not parameters (module docs).
    #[test]
    fn dc_outer_levels_are_sources() {
        let spec = |name: &str, values: Vec<f64>, source| StepSpec {
            name: name.into(),
            values,
            temperature: false,
            source,
            dc: source,
        };
        let s = vec![
            spec("v2", vec![0.0, 1.0], true),
            spec("rr", vec![1e3, 2e3], false),
        ];
        let p = points(&s).unwrap();
        assert_eq!(point_sources(&s, &p[3]), vec![("v2".into(), 1.0)]);
        assert_eq!(point_env(&s, &p[3], 27.0), (27.0, vec![("rr".into(), 2e3)]));
    }

    /// The nested `.dc` plotwinsize rule (`nested_dc_drop`): explicit W only (0 = 300),
    /// `(N - 1) % W == 0` with N > 1, outer points after the first; with `.step` a decline.
    #[test]
    fn nested_dc_plotwinsize_rule() {
        let spec = |name: &str, values: Vec<f64>, source| StepSpec {
            name: name.into(),
            values,
            temperature: false,
            source,
            dc: source,
        };
        let circ = |w: Option<u32>, stop: f64| {
            let mut c = fs_ir::Circuit::default();
            c.options.plotwinsize = w;
            c.analyses.push(fs_ir::Analysis::Dc {
                sweeps: vec![fs_ir::DcSweep {
                    source: "vin".into(),
                    start: 0.0,
                    stop,
                    step: 0.001,
                    kind: fs_ir::DcKind::default(),
                    list: Vec::new(),
                }],
            });
            c
        };
        let s = vec![spec("vdd", vec![1.0, 2.0], true)];
        let p = points(&s).unwrap();
        // N = 301
        assert_eq!(nested_dc_drop(&s, &p[0], &circ(Some(0), 0.3)), Ok(false));
        assert_eq!(nested_dc_drop(&s, &p[1], &circ(Some(0), 0.3)), Ok(true));
        assert_eq!(nested_dc_drop(&s, &p[1], &circ(Some(300), 0.3)), Ok(true));
        assert_eq!(nested_dc_drop(&s, &p[1], &circ(Some(100), 0.3)), Ok(true));
        assert_eq!(nested_dc_drop(&s, &p[1], &circ(None, 0.3)), Ok(false));
        assert_eq!(nested_dc_drop(&s, &p[1], &circ(Some(1000), 0.3)), Ok(false));
        // N = 101 / 1
        assert_eq!(nested_dc_drop(&s, &p[1], &circ(Some(100), 0.1)), Ok(true));
        assert_eq!(nested_dc_drop(&s, &p[1], &circ(Some(0), 0.1)), Ok(false));
        assert_eq!(nested_dc_drop(&s, &p[1], &circ(Some(0), 0.0)), Ok(false));
        // no nested .dc: a plain .step never drops
        let st = vec![spec("rr", vec![1.0, 2.0], false)];
        let pt = points(&st).unwrap();
        assert_eq!(nested_dc_drop(&st, &pt[1], &circ(Some(0), 0.3)), Ok(false));
        // nested .dc and .step: declined where the rule holds, else runs
        let sm = vec![
            spec("vdd", vec![1.0, 2.0], true),
            spec("rr", vec![1.0, 2.0], false),
        ];
        let pm = points(&sm).unwrap();
        assert!(nested_dc_drop(&sm, &pm[0], &circ(Some(0), 0.3)).is_err());
        assert_eq!(nested_dc_drop(&sm, &pm[1], &circ(Some(0), 0.2)), Ok(false));
    }

    #[test]
    fn nesting_first_fastest() {
        let s = vec![
            StepSpec {
                name: "a".into(),
                values: vec![1.0, 2.0, 3.0],
                temperature: false,
                source: false,
                dc: false,
            },
            StepSpec {
                name: "b".into(),
                values: vec![10.0, 20.0],
                temperature: false,
                source: false,
                dc: false,
            },
        ];
        let p = points(&s).unwrap();
        assert_eq!(p.len(), 6);
        assert_eq!(
            p[1].values,
            vec![("b".to_string(), 10.0), ("a".to_string(), 2.0)]
        );
        assert_eq!(
            p[3].values,
            vec![("b".to_string(), 20.0), ("a".to_string(), 1.0)]
        );
    }
}

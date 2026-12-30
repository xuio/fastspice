//! `.meas hb` functions of a harmonic balance result: distortion, gain, power, intercept
//! and compression points. All levels are read from lines of the spectrum, never between lines.
//!
//! - `THD`: `sqrt(sum |X(m f)|^2, m >= 2) / |X(f)|` over the harmonics in the result.
//! - `DBM`: `|V|^2 / 2Z`, `|I|^2 Z / 2` or `P(..)` of one line in dB over 1 mW (0 Hz: without 1/2).
//! - `GAIN`: line of the output over line of the input, in dB.
//! - `IP3`, `IP2`: tones of `P1`, `P2` (dBm) make a product of `Pm = 2 P1 + P2 - 2 OIP3` (2f1-f2),
//!   `Pm = P1 + P2 - OIP2`; this holds for unequal tones too. Input intercept = output intercept
//!   minus the gain, weighted as the tones (Maas, Nonlinear Microwave and RF Circuits, ch. 1 and 4).
//! - `P1DB`: the level where the gain is 1 dB below that of the lowest level of the sweep. Only
//!   levels that the `.step` card names are read.
//!
//! One step is measured by itself ([`Evaluator::hb_fn`]); what needs several levels (the slope of a
//! product, the compression) is done over the finished steps in [`across`], so the result does
//! not depend on how the steps were run.

use super::eval::{Ctx, Evaluator, MeasResult, Num, Stop};
use super::expr::{Node, parse};
use super::parse::MeasSpec;
use super::value::V;
use crate::fmt::g6;
use crate::plot::Plot;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HbOp {
    Thd,
    Gain,
    Dbm,
    Ip3,
    Ip2,
    P1db,
}

impl HbOp {
    pub fn word(self) -> &'static str {
        match self {
            HbOp::Thd => "THD",
            HbOp::Gain => "GAIN",
            HbOp::Dbm => "DBM",
            HbOp::Ip3 => "IP3",
            HbOp::Ip2 => "IP2",
            HbOp::P1db => "P1DB",
        }
    }

    fn of(word: &str) -> Option<HbOp> {
        [
            HbOp::Thd,
            HbOp::Gain,
            HbOp::Dbm,
            HbOp::Ip3,
            HbOp::Ip2,
            HbOp::P1db,
        ]
        .into_iter()
        .find(|o| word.eq_ignore_ascii_case(o.word()))
    }

    /// The words the function takes.
    fn keys(self) -> &'static [&'static str] {
        match self {
            HbOp::Thd => &["at"],
            HbOp::Dbm => &["at", "z"],
            HbOp::Gain => &["at", "from", "in", "z", "zin"],
            HbOp::Ip3 | HbOp::Ip2 | HbOp::P1db => &["at", "from", "in", "z", "zin", "ref", "sweep"],
        }
    }

    /// Lines after `AT=`.
    fn lines(self) -> usize {
        if matches!(self, HbOp::Ip3 | HbOp::Ip2) {
            2
        } else {
            1
        }
    }
}

/// The words of one card; the measured expression is [`MeasSpec::expr`].
#[derive(Clone, Debug, PartialEq)]
pub struct HbFn {
    pub op: HbOp,
    /// Lines of the output, and of the input (empty: the same).
    pub at: Vec<String>,
    pub from: Vec<String>,
    pub input: Option<String>,
    pub z: Option<String>,
    pub zin: Option<String>,
    /// `REF=IN` (true) or `REF=OUT`.
    pub at_input: bool,
    /// The `.step` parameter that is the level.
    pub sweep: Option<String>,
}

impl HbFn {
    pub fn texts(&self) -> impl Iterator<Item = &String> {
        let one = [&self.input, &self.z, &self.zin];
        (self.at.iter().chain(&self.from)).chain(one.into_iter().flatten())
    }
}

/// `THD V(out) AT=1Meg` ... as the tokens after the name of the card; `None`: another card.
pub(super) fn read(toks: &[String]) -> Option<Result<(String, HbFn), String>> {
    let first = toks.first()?;
    // `THD(V(out))` = `THD V(out)`
    let (op, inner) = match HbOp::of(first) {
        Some(op) => (op, None),
        None => {
            let (w, rest) = first.split_once('(')?;
            (HbOp::of(w)?, Some(rest.strip_suffix(')')?.to_string()))
        }
    };
    Some(read_words(op, inner, &toks[1..]))
}

fn read_words(op: HbOp, inner: Option<String>, toks: &[String]) -> Result<(String, HbFn), String> {
    let word = op.word();
    let mut expr = inner.unwrap_or_default();
    let mut found: Vec<(&'static str, String)> = Vec::new();
    for t in toks {
        let (k, v) = match t.split_once('=') {
            Some((k, v)) if k.chars().all(|c| c.is_ascii_alphanumeric()) && !v.starts_with('=') => {
                (k, v)
            }
            // `AT 1Meg` as in FIND
            _ if ["at", "from", "to", "in"]
                .iter()
                .any(|w| t.eq_ignore_ascii_case(w)) =>
            {
                (t.as_str(), "")
            }
            _ => {
                let to = found.last_mut().map_or(&mut expr, |f| &mut f.1);
                if !to.is_empty() {
                    to.push(' ');
                }
                to.push_str(t);
                continue;
            }
        };
        let low = k.to_ascii_lowercase();
        // GAIN .. FROM=input line TO=output line
        let low = if low == "to" && op == HbOp::Gain {
            "at"
        } else {
            low.as_str()
        };
        let Some(&key) = op.keys().iter().find(|w| **w == low) else {
            let all: Vec<String> = (op.keys().iter())
                .map(|w| format!("{}=", w.to_uppercase()))
                .collect();
            return Err(format!("{word} does not take {k}=, only {}", all.join(" ")));
        };
        if found.iter().any(|f| f.0 == key) {
            return Err(format!("{word}: {k}= is given twice"));
        }
        found.push((key, v.to_string()));
    }
    if let Some((k, _)) = found.iter().find(|f| f.1.trim().is_empty()) {
        return Err(format!("{word}: {}= has no value", k.to_uppercase()));
    }
    if expr.trim().is_empty() {
        return Err(format!(
            "{word} needs the voltage, current or power to measure"
        ));
    }
    let mut take = |key: &str| {
        let i = found.iter().position(|f| f.0 == key)?;
        Some(found.swap_remove(i).1)
    };
    let list = |t: Option<String>| t.map_or(Vec::new(), |t| commas(&t));
    let (at, from) = (list(take("at")), list(take("from")));
    let (n, input) = (op.lines(), take("in"));
    if at.len() != n || !(from.is_empty() || from.len() == n) {
        return Err(if n == 2 {
            format!(
                "{word} needs the lines of the two tones: AT=f1,f2 (and FROM=f1,f2 at the input)"
            )
        } else {
            format!("{word} needs the frequency of one line: AT=")
        });
    }
    if input.is_none() && matches!(op, HbOp::Gain | HbOp::P1db) {
        return Err(format!(
            "{word} needs the input: IN=V(in), IN=P(R1) or similar"
        ));
    }
    if input.is_none() && !from.is_empty() {
        return Err(format!(
            "{word}: FROM= is the line of the input, IN= is missing"
        ));
    }
    let at_input = match take("ref").as_deref().map(str::trim) {
        None => input.is_some(),
        Some(r) if r.eq_ignore_ascii_case("out") => false,
        Some(r) if r.eq_ignore_ascii_case("in") && input.is_some() => true,
        Some(r) => return Err(format!("{word}: REF={r}: use REF=OUT, or REF=IN with IN=")),
    };
    let f = HbFn {
        op,
        at,
        from,
        input,
        z: take("z"),
        zin: take("zin"),
        at_input,
        sweep: take("sweep").map(|s| s.trim().to_lowercase()),
    };
    Ok((expr, f))
}

/// The parts between commas outside brackets.
fn commas(t: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut depth = 0;
    for c in t.chars() {
        match c {
            '(' | '{' => depth += 1,
            ')' | '}' => depth -= 1,
            _ => {}
        }
        if c == ',' && depth == 0 {
            out.push(String::new());
        } else if let Some(s) = out.last_mut() {
            s.push(c);
        }
    }
    out.iter().map(|s| s.trim().to_string()).collect()
}

/// What an expression is, from what it reads.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Voltage,
    Current,
    Power,
}

fn err<T>(m: impl Into<String>) -> Result<T, Stop> {
    Err(Stop::Error(m.into()))
}

/// A frequency from a card is a line within this share of itself, one computed from the tones
/// within the second one (the rules of the set of lines, `fs-core` hb/set.rs).
const GIVEN: f64 = 1e-9;
const RELATED: f64 = 1e-13;

/// What rounding does to a line: a difference of tones has the error of the tones.
fn rounding(x: &[f64]) -> f64 {
    4e-15 * x.last().map_or(0.0, |f| f.abs())
}

/// Row of the line at `f`, a frequency that somebody wrote.
pub(super) fn row(x: &[f64], f: f64) -> Result<usize, Stop> {
    row_within(x, f, GIVEN)
}

fn row_within(x: &[f64], f: f64, share: f64) -> Result<usize, Stop> {
    let away = |k: usize| (x[k] - f).abs();
    let near = (0..x.len())
        .min_by(|&a, &b| away(a).total_cmp(&away(b)))
        .unwrap_or(0);
    let next = (0..x.len())
        .filter(|&k| x[k] != x[near])
        .fold(f64::INFINITY, |m, k| fs_spec::fmin(m, away(k)));
    // false for a NaN
    if away(near) <= share * f.abs() + rounding(x) && away(near) <= 1e-3 * next {
        return Ok(near);
    }
    err(format!(
        "no line of the .hb result at {f:e} Hz, the nearest is at {:e} Hz",
        x[near]
    ))
}

/// Numbers of one step for [`across`]: [`HbOp::P1db`] input power, output power, gain;
/// the intercepts [`Ip::parts`]; [`HbOp::Thd`] the highest harmonic and its frequency.
struct Ip {
    /// Of the two products: frequency, power, weighted level of the tones, intercept.
    of: [[f64; 4]; 2],
    /// Which one counts.
    pick: usize,
}

impl Ip {
    fn parts(&self) -> Vec<f64> {
        let mut v = self.of.concat();
        v.push(self.pick as f64);
        v
    }

    fn from(v: &[f64]) -> Option<Ip> {
        let one = |k: usize| <[f64; 4]>::try_from(v.get(4 * k..4 * k + 4)?).ok();
        Some(Ip {
            of: [one(0)?, one(1)?],
            pick: usize::from(*v.get(8)? == 1.0),
        })
    }
}

/// The products of the intercepts as `m f1 + n f2`.
fn products(op: HbOp) -> [(i32, i32, &'static str); 2] {
    if op == HbOp::Ip3 {
        [(2, -1, "2f1-f2"), (-1, 2, "2f2-f1")]
    } else {
        [(-1, 1, "f2-f1"), (1, 1, "f1+f2")]
    }
}

impl Evaluator<'_> {
    /// What `n` is; `None`: a number. Only sums of voltages, currents or powers with constant
    /// factors have lines that can be read as such: a product of two lines is no line.
    fn kind(&self, n: &Node) -> Result<Option<Kind>, &'static str> {
        const MIXED: &str = "it mixes voltages, currents or powers: which one is meant?";
        const PRODUCT: &str = "a product or quotient of two of them is no line of the result";
        const OTHER: &str = "a function or a comparison of them is no line of the result";
        const ADDED: &str = "a number would be added to every line";
        let same = |a, b| match (a, b) {
            (Some(a), Some(b)) if a != b => Err(MIXED),
            (Some(_), None) | (None, Some(_)) => Err(ADDED),
            _ => Ok(a),
        };
        if self.power_of(n).is_some() {
            return Ok(Some(Kind::Power));
        }
        Ok(match n {
            Node::Num(_) | Node::Name(_) => None,
            Node::Probe(p) if p.starts_with('v') => Some(Kind::Voltage),
            Node::Probe(_) => Some(Kind::Current),
            Node::Un('-' | '+', a) => self.kind(a)?,
            Node::Bin(op, a, b) => match (*op, self.kind(a)?, self.kind(b)?) {
                ("+" | "-", a, b) => same(a, b)?,
                (_, None, None) => None,
                ("*" | "/", Some(k), None) | ("*", None, Some(k)) => Some(k),
                ("*" | "/", ..) => return Err(PRODUCT),
                _ => return Err(OTHER),
            },
            Node::Tern(c, a, b) if self.kind(c)?.is_none() => same(self.kind(a)?, self.kind(b)?)?,
            Node::Tern(..) => return Err(OTHER),
            Node::Un(_, a) if self.kind(a)?.is_some() => return Err(OTHER),
            Node::Un(..) => None,
            Node::Call(_, a) => {
                for a in a {
                    if self.kind(a)?.is_some() {
                        return Err(OTHER);
                    }
                }
                None
            }
        })
    }

    /// The expression over all lines and what it is.
    fn read_lines(&mut self, text: &str, plot: &Plot) -> Result<(V, Kind), Stop> {
        let n = parse(text).map_err(Stop::Error)?;
        let kind = match self.kind(&n) {
            Ok(Some(k)) => k,
            Ok(None) => return err(format!("{text} reads no voltage, current or power")),
            Err(why) => {
                return err(format!(
                    "{text}: write a voltage, a current or a power, or a sum of them with constant \
                     factors, without mag() or db(): {why}"
                ));
            }
        };
        let v = self.wave(text, Ctx::Plot(plot))?;
        if (kind == Kind::Power) == v.is_complex() {
            return err(format!("{text} gives no line of the result"));
        }
        Ok((v, kind))
    }

    /// Power in dBm of the lines `at` of `text`; a line that is 0 has minus infinity.
    fn dbm(
        &mut self,
        text: &str,
        z: Option<&str>,
        at: &[usize],
        plot: &Plot,
    ) -> Result<Vec<f64>, Stop> {
        let (v, kind) = self.read_lines(text, plot)?;
        let z = match (kind, z) {
            (Kind::Power, _) => 1.0,
            (_, None) => {
                return err(format!(
                    "the power of {text} needs its resistance: Z=50, or measure P(..)"
                ));
            }
            (_, Some(z)) => self.ohm(z)?,
        };
        (at.iter())
            .map(|&k| {
                let half = if plot.x()[k] == 0.0 { 1.0 } else { 0.5 };
                let a = v.c_at(k).abs();
                let w = match kind {
                    Kind::Power => v.re_at(k),
                    Kind::Voltage => half * a * a / z,
                    Kind::Current => half * a * a * z,
                };
                if w < 0.0 {
                    return err(format!(
                        "{text} is negative at {:e} Hz: the element delivers this power; measure \
                         -{text}",
                        plot.x()[k]
                    ));
                }
                Ok(10.0 * fs_libm::log10(w / 1e-3))
            })
            .collect()
    }

    fn ohm(&mut self, text: &str) -> Result<f64, Stop> {
        let z = self.scalar_re(text)?;
        if z > 0.0 && z.is_finite() {
            Ok(z)
        } else {
            err(format!("the resistance {text} must be above 0"))
        }
    }

    fn rows_of(&mut self, at: &[String], x: &[f64]) -> Result<Vec<usize>, Stop> {
        at.iter().map(|t| row(x, self.scalar_re(t)?)).collect()
    }

    /// The value of the card on one step, the frequency beside it, and the numbers [`across`]
    /// needs. [`HbOp::P1db`] has no value yet.
    pub(super) fn hb_fn(
        &mut self,
        expr: &str,
        h: &HbFn,
        plot: &Plot,
    ) -> (Result<Num, Stop>, Option<f64>, Vec<f64>) {
        let mut parts = Vec::new();
        let mut at = None;
        let r = self.hb_value(expr, h, plot, &mut at, &mut parts);
        (r.map(Num::R), at, parts)
    }

    fn hb_value(
        &mut self,
        expr: &str,
        h: &HbFn,
        plot: &Plot,
        beside: &mut Option<f64>,
        parts: &mut Vec<f64>,
    ) -> Result<f64, Stop> {
        let x = plot.x();
        let at = self.rows_of(&h.at, x)?;
        let from = if h.from.is_empty() {
            at.clone()
        } else {
            self.rows_of(&h.from, x)?
        };
        *beside = Some(x[at[0]]);
        let z = h.z.as_deref();
        let zin = h.zin.as_deref().or(z);
        let input = h.input.as_deref();
        match h.op {
            HbOp::Dbm => Ok(self.dbm(expr, z, &at, plot)?[0]),
            HbOp::Thd => {
                let (v, kind) = self.read_lines(expr, plot)?;
                if kind == Kind::Power {
                    return err("THD takes a voltage or a current, not a power");
                }
                let f = x[at[0]];
                if f == 0.0 {
                    return err("THD needs the frequency of the fundamental, not 0");
                }
                // (once over the lines: there can be 1e16 harmonic numbers below the last one)
                let (mut sum, mut top) = (0.0, 0.0);
                for (k, x_k) in x.iter().enumerate() {
                    let m = (x_k / f).round();
                    let tol = RELATED * x_k + rounding(x);
                    // (a line so far up that rounding hides which multiple it is, is none)
                    if m >= 2.0 && (x_k - m * f).abs() <= tol && tol <= 1e-3 * f {
                        let a = v.c_at(k).abs();
                        sum += a * a;
                        top = m;
                    }
                }
                if top == 0.0 {
                    return err(format!(
                        "the .hb result has no harmonic of {f:e} Hz: a higher order= is needed"
                    ));
                }
                parts.extend([top, top * f]);
                Ok(fs_libm::sqrt(sum) / v.c_at(at[0]).abs())
            }
            HbOp::Gain => {
                let Some(input) = input else {
                    return err("GAIN needs IN=");
                };
                let ((o, ko), (i, ki)) =
                    (self.read_lines(expr, plot)?, self.read_lines(input, plot)?);
                if ko == ki && ko != Kind::Power && z.is_none() && zin.is_none() {
                    let r = o.c_at(at[0]).abs() / i.c_at(from[0]).abs();
                    return Ok(20.0 * fs_libm::log10(r));
                }
                Ok(self.dbm(expr, z, &at, plot)?[0] - self.dbm(input, zin, &from, plot)?[0])
            }
            HbOp::P1db => {
                let Some(input) = input else {
                    return err("P1DB needs IN=");
                };
                let po = self.dbm(expr, z, &at, plot)?[0];
                let pi = self.dbm(input, zin, &from, plot)?[0];
                parts.extend([pi, po]);
                err("P1DB is known only after the whole .step sweep; no other .meas can read it")
            }
            HbOp::Ip3 | HbOp::Ip2 => {
                let f = [x[at[0]], x[at[1]]];
                let known = products(h.op).map(|(m, n, name)| {
                    let k = |m: i32, n: i32| (f64::from(m) * f[0] + f64::from(n) * f[1]).abs();
                    let own = k(m, n);
                    // another product of low order, or 0 Hz, on the same line
                    for a in 0..=3i32 {
                        for b in -3..=3i32 {
                            let same = (a, b) == (m, n) || (-a, -b) == (m, n);
                            let first = a > 0 || b >= 0;
                            if a + b.abs() <= 3 && first && !same {
                                let other = k(a, b);
                                if (other - own).abs() <= 1e-6 * fs_spec::fmax(f[0], f[1]) {
                                    return err(format!(
                                        "{name} at {own:e} Hz falls on {}; choose other tones",
                                        if (a, b) == (0, 0) {
                                            "0 Hz".into()
                                        } else {
                                            format!("the product {a}*f1{b:+}*f2")
                                        }
                                    ));
                                }
                            }
                        }
                    }
                    row_within(x, own, RELATED).map_err(|_| {
                        Stop::Error(format!(
                            "the .hb result has no line {name} at {own:e} Hz: a higher order= or \
                             maxorder= is needed"
                        ))
                    })
                });
                let [a, b] = known;
                let rows = [a?, b?];
                let p = self.dbm(expr, z, &at, plot)?;
                let pm = self.dbm(expr, z, &rows, plot)?;
                let pin = match input {
                    Some(t) => Some(self.dbm(t, zin, &from, plot)?),
                    None => None,
                };
                let of = |i: usize| {
                    let (m, n, _) = products(h.op)[i];
                    let (m, n) = (f64::from(m.abs()), f64::from(n.abs()));
                    let mean = |p: &[f64]| (m * p[0] + n * p[1]) / (m + n);
                    // intercept: level of equal tones that a product of slope m + n would reach
                    let out = mean(&p) + (mean(&p) - pm[i]) / (m + n - 1.0);
                    let level = pin.as_deref().map_or(mean(&p), mean);
                    let ip = if h.at_input {
                        out - (mean(&p) - level)
                    } else {
                        out
                    };
                    [x[rows[i]], pm[i], level, ip]
                };
                let of = [of(0), of(1)];
                let pick = usize::from(of[1][3] < of[0][3]);
                parts.extend(Ip { of, pick }.parts());
                Ok(of[pick][3])
            }
        }
    }
}

/// One finished step as [`across`] reads and extends it.
pub struct HbStep<'a> {
    /// Swept names and values.
    pub values: &'a [(String, f64)],
    /// The run has a WARNING about its solution.
    pub doubt: bool,
    pub results: &'a mut Vec<MeasResult>,
    /// Lines for the log and stderr.
    pub notices: &'a mut Vec<String>,
    /// Lines for the log alone.
    pub log: &'a mut Vec<String>,
}

impl HbStep<'_> {
    fn label(&self) -> String {
        let one =
            |(n, v): &(String, f64)| format!("{}={}", n.to_lowercase(), crate::fmt::c_g(*v, 6));
        self.values.iter().map(one).collect::<Vec<_>>().join(" ")
    }
}

/// `at a=1, a=2, a=3 (+7 more)`; nothing for a run without `.step`.
fn places(steps: &[HbStep<'_>], of: &[usize]) -> String {
    const NAMES: usize = 4;
    let names: Vec<String> = (of.iter().take(NAMES))
        .map(|&k| steps[k].label())
        .filter(|s| !s.is_empty())
        .collect();
    if names.is_empty() {
        return String::new();
    }
    let more = match of.len().saturating_sub(NAMES) {
        0 => String::new(),
        n => format!(" (+{n} more)"),
    };
    format!(" at {}{more}", names.join(", "))
}

/// Most the gain may move between the two lowest levels, and rise, without a word (dB).
const SMALL_SIGNAL: f64 = 0.05;
/// Largest uncertainty of the level between two steps without a word (dB).
const BETWEEN: f64 = 0.1;
/// Largest deviation of the slope of a product.
const SLOPE: f64 = 0.2;

/// What the functions of `specs` say over all steps: P1DB, the slope of the products, and the
/// lines of each function in the log.
pub fn across(specs: &[MeasSpec], steps: &mut [HbStep<'_>]) {
    for (i, s) in specs.iter().enumerate() {
        let Some(h) = &s.hb else { continue };
        // of two cards with one name the later one counts
        if specs[i + 1..].iter().any(|t| t.key() == s.key()) {
            continue;
        }
        let name = format!(".meas hb {}", s.key());
        // the first step gets what concerns several
        let warn = |steps: &mut [HbStep<'_>], k: usize, m: String| {
            steps[k].notices.push(format!("WARNING: {name}: {m}"));
        };
        let empty: Vec<usize> = (0..steps.len())
            .filter(|&k| {
                let r = &steps[k].results[i];
                let gone = matches!(&r.value, Ok(v) if !v.re().is_finite());
                gone || (h.op == HbOp::P1db && r.parts.iter().any(|p| !p.is_finite()))
            })
            .collect();
        if let Some(&k) = empty.first() {
            let m = format!(
                "no value{}: the run has no solution there, or a line is 0",
                places(steps, &empty)
            );
            warn(steps, k, m);
        }
        let rough: Vec<usize> = (0..steps.len()).filter(|&k| steps[k].doubt).collect();
        if let Some(&k) = rough.first() {
            let m = format!(
                "the run itself has a WARNING about its solution{}: the value is an estimate",
                places(steps, &rough)
            );
            warn(steps, k, m);
        }
        match h.op {
            HbOp::Thd => {
                // once, and again where it changes
                let mut last = None;
                for st in steps.iter_mut() {
                    if let [m, f] = st.results[i].parts[..]
                        && last.replace((m, f)) != Some((m, f))
                    {
                        st.log.push(format!(
                            "{}: THD with the harmonics 2 to {m} (highest line {} Hz)",
                            s.key(),
                            g6(f)
                        ));
                    }
                }
            }
            HbOp::Gain | HbOp::Dbm => {}
            HbOp::Ip3 | HbOp::Ip2 => intercept(i, s, h, steps),
            HbOp::P1db => compression(i, s, h, steps),
        }
        let done: Vec<MeasResult> = steps.iter().map(|st| st.results[i].clone()).collect();
        for (j, t) in specs.iter().enumerate().take(i) {
            if t.key() == s.key() {
                for (st, r) in steps.iter_mut().zip(&done) {
                    st.results[j] = r.clone();
                }
            }
        }
    }
}

/// The steps in groups that differ in the level alone, in the order of the sweep.
fn groups(steps: &[HbStep<'_>], sweep: Option<&str>) -> Result<Vec<Vec<usize>>, String> {
    let Some(first) = steps.first().filter(|s| !s.values.is_empty()) else {
        return Err("there is only one level: the deck has no .step of the level".into());
    };
    let at = match sweep {
        None if first.values.len() == 1 => 0,
        None => return Err("several .step parameters: name the level with SWEEP=".into()),
        Some(n) => match (first.values.iter()).position(|v| v.0.eq_ignore_ascii_case(n)) {
            Some(k) => k,
            None => return Err(format!("SWEEP={n} is no .step parameter")),
        },
    };
    let mut out: Vec<(Vec<u64>, Vec<usize>)> = Vec::new();
    for (k, s) in steps.iter().enumerate() {
        let key: Vec<u64> = (s.values.iter().enumerate())
            .filter(|v| v.0 != at)
            .map(|v| v.1.1.to_bits())
            .collect();
        match out.iter_mut().find(|g| g.0 == key) {
            Some(g) => g.1.push(k),
            None => out.push((key, vec![k])),
        }
    }
    Ok(out.into_iter().map(|g| g.1).collect())
}

fn intercept(i: usize, s: &MeasSpec, h: &HbFn, steps: &mut [HbStep<'_>]) {
    let order = if h.op == HbOp::Ip3 { 3.0 } else { 2.0 };
    let word = h.op.word();
    let read = |st: &HbStep<'_>| {
        let ok = matches!(&st.results[i].value, Ok(v) if v.re().is_finite());
        Ip::from(&st.results[i].parts).filter(|_| ok)
    };
    let all: Vec<Option<Ip>> = steps.iter().map(read).collect();
    if all.iter().all(Option::is_none) {
        return;
    }
    let mut slopes: Vec<Option<f64>> = vec![None; steps.len()];
    let sets = groups(steps, h.sweep.as_deref());
    for g in sets.iter().flatten() {
        let mut g: Vec<(usize, &Ip)> = (g.iter())
            .filter_map(|&k| Some((k, all[k].as_ref()?)))
            .collect();
        g.sort_by(|a, b| a.1.of[0][2].total_cmp(&b.1.of[0][2]));
        for j in 0..g.len() {
            let Some(&(_, other)) = g.get(if j == 0 { 1 } else { j - 1 }) else {
                continue;
            };
            let (k, own) = g[j];
            let (a, b) = (own.of[own.pick], other.of[own.pick]);
            if (a[2] - b[2]).abs() >= 0.1 && b[1].is_finite() {
                slopes[k] = Some((a[1] - b[1]) / (a[2] - b[2]));
            }
        }
    }
    let names = products(h.op).map(|p| p.2);
    for (k, ip) in all.iter().enumerate() {
        let Some(ip) = ip else { continue };
        let one = |j: usize| {
            let [f, p, _, x] = ip.of[j];
            format!(
                "{} at {} Hz: {} dBm, {word} {} dBm",
                names[j],
                g6(f),
                g6(p),
                g6(x)
            )
        };
        let slope = slopes[k].map_or(String::new(), |x| format!(", slope {x:.2}"));
        let side = if h.at_input { "input" } else { "output" };
        steps[k].log.push(format!(
            "{}: {}; {}; {} counts{slope}; {word} at the {side}",
            s.key(),
            one(0),
            one(1),
            names[ip.pick]
        ));
    }
    let open: Vec<usize> = (0..steps.len())
        .filter(|&k| all[k].is_some() && slopes[k].is_none())
        .collect();
    if let Some(&k) = open.first() {
        let why = match &sets {
            Err(e) => e.clone(),
            Ok(_) => "no second level at least 0.1 dB away".into(),
        };
        let m = format!(
            "WARNING: .meas hb {}: slope not checked{}: {why}. {word} holds only where the product \
             grows {order} dB per dB; step the level over two low values",
            s.key(),
            places(steps, &open)
        );
        steps[k].notices.push(m);
    }
    let off = |x: &Option<f64>| x.is_some_and(|x| x.is_nan() || (x - order).abs() > SLOPE);
    let bad: Vec<usize> = (0..steps.len()).filter(|&k| off(&slopes[k])).collect();
    if let Some(&k) = bad.first() {
        let m = format!(
            "WARNING: .meas hb {}: the product grows {:.2} dB per dB instead of {order}{}: this is \
             not the {word} there; use lower levels, or a smaller reltol if the product is tiny",
            s.key(),
            slopes[k].unwrap_or(f64::NAN),
            places(steps, &bad)
        );
        steps[k].notices.push(m);
    }
}

/// The compression point of one group: input power, output power, and the two steps around it.
struct Point {
    pin: f64,
    pout: f64,
    around: (usize, usize),
}

/// `p`: step, input power, output power, by rising input power. The notes go with the result.
fn point(
    p: &[(usize, f64, f64)],
    notes: &mut Vec<String>,
    names: &[String],
) -> Result<Point, String> {
    let (Some(lo), Some(hi)) = (p.first(), p.last()) else {
        return Err("no level has a result".into());
    };
    if p.len() < 2 || hi.1 - lo.1 < BETWEEN {
        return Err("it needs at least two levels: the input power does not change".into());
    }
    let gain = |k: usize| p[k].2 - p[k].1;
    let g0 = gain(0);
    let moved = gain(1) - g0;
    if moved.abs() > SMALL_SIGNAL {
        notes.push(format!(
            "WARNING: the gain moves by {moved:.2} dB between the two lowest levels, so the lowest \
             ({}) is no small signal: begin the sweep lower",
            names[lo.0]
        ));
    }
    let end = (1..p.len()).find(|&k| g0 - gain(k) >= 1.0);
    let top = (0..end.unwrap_or(p.len()))
        .map(gain)
        .fold(g0, fs_spec::fmax);
    if top - g0 > SMALL_SIGNAL {
        notes.push(format!(
            "NOTICE: the gain first rises by {:.2} dB; the 1 dB counts from the gain at the lowest \
             level",
            top - g0
        ));
    }
    let Some(b) = end else {
        let most = (0..p.len()).map(|k| g0 - gain(k)).fold(0.0, fs_spec::fmax);
        return Err(format!(
            "1 dB of compression is not reached: the gain falls by at most {most:.2} dB up to {}; \
             step to higher levels",
            names[hi.0]
        ));
    };
    let a = b - 1;
    let (da, db, wide) = (g0 - gain(a), g0 - gain(b), p[b].1 - p[a].1);
    let straight = p[a].1 + wide * (1.0 - da) / (db - da);
    // far below saturation the compression in dB grows with the power, so its logarithm is
    // straight over the level in dB
    let (pin, doubt) = if da > 1e-3 {
        let t = -fs_libm::log(da) / (fs_libm::log(db) - fs_libm::log(da));
        let x = p[a].1 + wide * t;
        (x, (x - straight).abs())
    } else {
        (straight, wide)
    };
    if doubt > BETWEEN {
        notes.push(format!(
            "WARNING: the levels around the point are {wide:.2} dB apart, it may be off by about \
             {doubt:.2} dB: use smaller steps from {} to {}",
            names[p[a].0], names[p[b].0]
        ));
    }
    Ok(Point {
        pin,
        pout: pin + g0 - 1.0,
        around: (p[a].0, p[b].0),
    })
}

fn compression(i: usize, s: &MeasSpec, h: &HbFn, steps: &mut [HbStep<'_>]) {
    // what cannot be read at all keeps its own reason
    if steps.iter().all(|st| st.results[i].parts.is_empty()) {
        return;
    }
    let names: Vec<String> = steps.iter().map(HbStep::label).collect();
    let sets = match groups(steps, h.sweep.as_deref()) {
        Ok(g) => g,
        Err(e) => {
            for st in steps.iter_mut() {
                st.results[i].value = err(format!("P1DB needs a sweep of the level: {e}"));
            }
            return;
        }
    };
    let mut found = Vec::new();
    for g in &sets {
        let mut p: Vec<(usize, f64, f64)> = (g.iter())
            .filter_map(|&k| match steps[k].results[i].parts[..] {
                [a, b] if a.is_finite() && b.is_finite() => Some((k, a, b)),
                _ => None,
            })
            .collect();
        p.sort_by(|a, b| a.1.total_cmp(&b.1));
        let mut notes = Vec::new();
        let r = point(&p, &mut notes, &names);
        for n in notes {
            let (word, text) = n.split_once(": ").unwrap_or(("WARNING", &n));
            steps[g[0]]
                .notices
                .push(format!("{word}: .meas hb {}: {text}", s.key()));
        }
        found.push(r);
    }
    let some = found.iter().any(Result::is_ok);
    for (g, r) in sets.iter().zip(found) {
        let value = match r {
            Ok(q) => {
                steps[g[0]].log.push(format!(
                    "{}: 1 dB compression at {} dBm input, {} dBm output, between {} and {}; the \
                     value is that at the {}",
                    s.key(),
                    g6(q.pin),
                    g6(q.pout),
                    names[q.around.0],
                    names[q.around.1],
                    if h.at_input { "input" } else { "output" }
                ));
                Ok(Num::R(if h.at_input { q.pin } else { q.pout }))
            }
            // the table of the other groups stays readable
            Err(e) if some => {
                let m = format!(
                    "WARNING: .meas hb {}: no value{}: {e}",
                    s.key(),
                    places(steps, g)
                );
                steps[g[0]].notices.push(m);
                Ok(Num::R(f64::NAN))
            }
            Err(e) => err(e),
        };
        for &k in g {
            steps[k].results[i].value = value.clone();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `point` on made-up levels: compression that doubles every 3.0103 dB of input power.
    #[test]
    fn compression_point_between_levels() {
        let names: Vec<String> = (0..40).map(|k| format!("p={k}")).collect();
        let sweep = |from: i32, wide: f64, n: usize| -> Vec<(usize, f64, f64)> {
            (0..n)
                .map(|k| {
                    let x = f64::from(from) + wide * k as f64;
                    (k, x, x + 10.0 - fs_libm::pow(10.0, x / 10.0))
                })
                .collect()
        };
        let mut notes = Vec::new();
        // the lowest level compresses by 0.0001 dB: the point is at 0 dBm, less that
        let p = point(&sweep(-40, 1.5, 30), &mut notes, &names).unwrap();
        assert!((p.pin - 0.0).abs() < 1e-3, "{}", p.pin);
        assert!((p.pout - (p.pin + 9.0 - 1e-4)).abs() < 1e-9, "{}", p.pout);
        assert_eq!(p.around, (26, 27));
        assert!(notes.is_empty(), "{notes:?}");
        // too coarse, and no small signal at the start: both said
        let p = point(&sweep(-10, 8.0, 3), &mut notes, &names).unwrap();
        assert_eq!(p.around, (1, 2));
        assert_eq!(notes.len(), 2, "{notes:?}");
        // not reached, one level, none
        for (n, why) in [(20, "is not reached"), (1, "two levels"), (0, "no level")] {
            let e = point(&sweep(-40, 1.0, n), &mut notes, &names)
                .err()
                .unwrap();
            assert!(e.contains(why), "{e}");
        }
    }

    #[test]
    fn a_line_is_found_or_named() {
        let x = [0.0, 1e6, 2e6, 1e8];
        assert!(matches!(row(&x, 2e6 * (1.0 + 1e-12)), Ok(2)));
        assert!(matches!(row(&x, 0.0), Ok(0)));
        assert!(row(&x, 1.5e6).is_err());
        assert!(row(&x, 1e9).is_err());
    }
}

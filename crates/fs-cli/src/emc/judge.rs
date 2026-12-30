//! What must not happen to the board during a test (`[pass.NAME]`), read from the waveforms by
//! [`fs_analysis::criteria`].
//!
//! Reading and judging are apart: a run gives numbers ([`read`]), which go to the journal, and the
//! verdict ([`judge`]) is made from them, also after a restart.

use fs_analysis::criteria::{self, Criterion, Kind, Reading, Window};
use fs_out::meas::eval::Num;
use fs_out::meas::expr::{self, Node};

use super::sample::Sample;
use crate::study::{Columns, Value};

/// A signal: probes and `+ - * /`, `abs`, `min`, `max` of them.
#[derive(Clone, Debug, PartialEq)]
pub struct Signal {
    pub text: String,
    node: Node,
}

impl Signal {
    pub fn parse(text: &str) -> Result<Signal, String> {
        fn check(n: &Node) -> Result<(), String> {
            match n {
                Node::Num(_) => Ok(()),
                Node::Probe(p) if p.starts_with("v(") => Ok(()),
                Node::Probe(p) if p.starts_with('i') => Ok(()),
                Node::Un('-' | '+', a) => check(a),
                Node::Bin("+" | "-" | "*" | "/", a, b) => check(a).and(check(b)),
                Node::Call(f, a) => match (f.to_lowercase().as_str(), a.len()) {
                    ("abs", 1) | ("min" | "max", 2) => a.iter().try_for_each(check),
                    _ => Err(format!("{f}() is not available here")),
                },
                Node::Name(n) => Err(format!("{n} is not a voltage or a current")),
                _ => Err("only + - * /, abs, min and max of voltages and currents".into()),
            }
        }
        let node = expr::parse(text)?;
        check(&node)?;
        let s = Signal {
            text: text.trim().into(),
            node,
        };
        if s.columns().is_empty() {
            return Err("it has no voltage and no current, as V(out) or I(R1)".into());
        }
        Ok(s)
    }

    /// Of a single voltage or current; empty for an expression.
    pub fn unit(&self) -> &'static str {
        match &self.node {
            Node::Probe(s) if s.starts_with('v') => "V",
            Node::Probe(_) => "A",
            _ => "",
        }
    }

    /// The columns it needs.
    pub fn columns(&self) -> Vec<String> {
        fn walk(n: &Node, out: &mut Vec<String>) {
            match n {
                Node::Probe(p) => out.extend(split(p).into_iter().flatten()),
                Node::Un(_, a) => walk(a, out),
                Node::Bin(_, a, b) => {
                    walk(a, out);
                    walk(b, out);
                }
                Node::Call(_, a) => a.iter().for_each(|n| walk(n, out)),
                _ => {}
            }
        }
        let mut v = Vec::new();
        walk(&self.node, &mut v);
        v.sort();
        v.dedup();
        v
    }

    /// The voltage or current it is, if it is nothing but one.
    pub fn single(&self) -> Option<String> {
        match &self.node {
            Node::Probe(p) => match split(p) {
                [Some(a), None] => Some(a),
                _ => None,
            },
            _ => None,
        }
    }

    /// The sums of voltages and currents that decide it for small signals: itself, or the parts of a product
    /// or of a function.
    pub fn linear(&self) -> Vec<Vec<(String, f64)>> {
        type Sum = Vec<(String, f64)>;
        fn number(n: &Node) -> Option<f64> {
            match n {
                Node::Num(x) => Some(*x),
                Node::Un('-', a) => Some(-number(a)?),
                Node::Un(_, a) => number(a),
                Node::Bin("*", a, b) => Some(number(a)? * number(b)?),
                Node::Bin("/", a, b) => Some(number(a)? / number(b)?),
                Node::Bin("+", a, b) => Some(number(a)? + number(b)?),
                Node::Bin("-", a, b) => Some(number(a)? - number(b)?),
                _ => None,
            }
        }
        fn times(s: Sum, k: f64) -> Sum {
            s.into_iter().map(|(n, x)| (n, k * x)).collect()
        }
        /// `None`: more than a sum.
        fn sum(n: &Node) -> Option<Sum> {
            if number(n).is_some() {
                return Some(Vec::new());
            }
            Some(match n {
                Node::Probe(p) => {
                    let [a, b] = split(p);
                    let one = |c: Option<String>, k| c.map(|c| (c, k));
                    one(a, 1.0).into_iter().chain(one(b, -1.0)).collect()
                }
                Node::Un('-', a) => times(sum(a)?, -1.0),
                Node::Un(_, a) => sum(a)?,
                Node::Bin("+", a, b) => [sum(a)?, sum(b)?].concat(),
                Node::Bin("-", a, b) => [sum(a)?, times(sum(b)?, -1.0)].concat(),
                Node::Bin("*", a, b) => match (number(a), number(b)) {
                    (Some(k), _) => times(sum(b)?, k),
                    (_, Some(k)) => times(sum(a)?, k),
                    _ => return None,
                },
                Node::Bin("/", a, b) => times(sum(a)?, 1.0 / number(b)?),
                _ => return None,
            })
        }
        fn walk(n: &Node, out: &mut Vec<Sum>) {
            match (sum(n), n) {
                (Some(s), _) => out.extend((!s.is_empty()).then_some(s)),
                (_, Node::Un(_, a)) => walk(a, out),
                (_, Node::Bin(_, a, b)) => {
                    walk(a, out);
                    walk(b, out);
                }
                (_, Node::Call(_, a)) => a.iter().for_each(|n| walk(n, out)),
                _ => {}
            }
        }
        let mut out = Vec::new();
        walk(&self.node, &mut out);
        out
    }

    /// Its values at the `n` rows of a run.
    pub fn values(&self, n: usize, col: Columns<'_>) -> Result<Vec<f64>, String> {
        fn eval(e: &Node, n: usize, col: Columns<'_>) -> Result<Vec<f64>, String> {
            let get = |c: &str| {
                let v = col(c).filter(|v| v.len() == n);
                v.ok_or_else(|| format!("{c} {NO_COLUMN}"))
            };
            Ok(match e {
                Node::Num(x) => vec![*x; n],
                Node::Probe(p) => match split(p) {
                    [Some(a), Some(b)] => zip(get(&a)?, &get(&b)?, |a, b| a - b),
                    [Some(a), None] => get(&a)?,
                    [None, Some(b)] => get(&b)?.iter().map(|b| -b).collect(),
                    [None, None] => vec![0.0; n],
                },
                Node::Un('-', a) => eval(a, n, col)?.iter().map(|a| -a).collect(),
                Node::Un(_, a) => eval(a, n, col)?,
                Node::Bin(op, a, b) => {
                    let f = match *op {
                        "+" => |a, b| a + b,
                        "-" => |a, b| a - b,
                        "*" => |a, b| a * b,
                        _ => |a: f64, b: f64| a / b,
                    };
                    zip(eval(a, n, col)?, &eval(b, n, col)?, f)
                }
                Node::Call(f, a) => match (f.to_lowercase().as_str(), &a[..]) {
                    ("min", [a, b]) => zip(eval(a, n, col)?, &eval(b, n, col)?, |a, b| {
                        pick(a, b, a < b)
                    }),
                    ("max", [a, b]) => zip(eval(a, n, col)?, &eval(b, n, col)?, |a, b| {
                        pick(a, b, a > b)
                    }),
                    (_, [a, ..]) => eval(a, n, col)?.iter().map(|a| a.abs()).collect(),
                    _ => return Err(format!("{f}() without a value")),
                },
                _ => return Err("this expression cannot be read".into()),
            })
        }
        eval(&self.node, n, col)
    }
}

/// A value that is no number is not passed over.
fn pick(a: f64, b: f64, first: bool) -> f64 {
    match (a.is_nan() || b.is_nan(), first) {
        (true, _) => f64::NAN,
        (_, true) => a,
        (_, false) => b,
    }
}

fn zip(mut a: Vec<f64>, b: &[f64], f: fn(f64, f64) -> f64) -> Vec<f64> {
    a.iter_mut().zip(b).for_each(|(a, b)| *a = f(*a, *b));
    a
}

/// `v(a,b)` -> the columns of `a` and `b`, lower case; `None`: ground, or no second node.
fn split(probe: &str) -> [Option<String>; 2] {
    let probe = probe.to_ascii_lowercase();
    let Some(inner) = (probe.strip_prefix("v(")).and_then(|p| p.strip_suffix(')')) else {
        return [Some(probe), None];
    };
    let node = |n: &str| match n.trim() {
        "0" | "gnd" | "" => None,
        n => Some(format!("v({n})")),
    };
    match inner.split_once(',') {
        Some((a, b)) => [node(a), node(b)],
        None => [node(inner), None],
    }
}

/// `[pass.NAME]`.
#[derive(Clone, Debug, PartialEq)]
pub struct Pass {
    pub name: String,
    pub signal: Signal,
    pub limits: Criterion,
    /// `shift` is the error of a reading.
    pub sample: Option<Sample>,
}

/// Until when a run counts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Until {
    /// Nothing after this time counts. A run with several phases goes on for the last of them, and a time
    /// outside of the first must not change with it.
    pub end: f64,
    /// The same for the mean of a `shift` without `after`: it would shrink with the time that another
    /// criterion asks for.
    pub mean: f64,
    /// From when on [`end`] looks at the board.
    pub rest: f64,
}

/// The numbers of one run for `p`, named `pass.NAME.KIND` and `pass.NAME.KIND_at`, and for [`end`]
/// `pass.NAME.rest.KEY`; without a reading `pass.NAME.error` with the reason.
pub fn read(
    p: &Pass,
    t: &[f64],
    w: Window,
    until: Until,
    col: Columns<'_>,
) -> Vec<(String, Value)> {
    let name = |k: &str| format!("pass.{}.{k}", p.name);
    let real = |k: &str, v: f64| (name(k), Ok(Num::R(v)));
    let cut = |y: &[f64], end: f64| match Cut::new(t, end) {
        Some(c) => (c.axis(t), c.of(y)),
        None => (t.to_vec(), y.to_vec()),
    };
    let all = || -> Result<Vec<(String, Value)>, String> {
        let y = p.signal.values(t.len(), col)?;
        let (tt, yy) = cut(&y, until.end);
        let mut r = criteria::read(&tt, &yy, w, &p.limits)?;
        if let (Some(_), None, true) = (p.limits.shift, p.limits.after, until.mean < until.end) {
            let (tt, yy) = cut(&y, until.mean);
            let mean = Criterion {
                shift: p.limits.shift,
                ..Criterion::default()
            };
            let m = criteria::read(&tt, &yy, w, &mean)?;
            r.retain(|x| x.kind != Kind::Mean);
            r.extend(m);
        }
        let mut out = Vec::new();
        for x in &r {
            let k = x.kind.name();
            out.push(real(k, x.value));
            out.extend(x.at.map(|t| real(&format!("{k}_at"), t)));
        }
        if let Some(x) = criteria::rest(&tt, &yy, until.rest, &p.limits) {
            out.push(real("rest.time", tt[tt.len() - 1] - until.rest));
            out.push(real("rest.outside", f64::from(u8::from(x.outside))));
            for (k, v) in [("mean", x.mean), ("high", x.high), ("low", x.low)] {
                out.extend((1..).zip(v).map(|(i, v)| real(&format!("rest.{k}{i}"), v)));
            }
        }
        Ok(out)
    };
    all().unwrap_or_else(|m| vec![(name("error"), Err(m))])
}

/// How a board is at the end of a run that keeps its limits.
#[derive(Clone, Debug, PartialEq)]
pub enum End {
    Rests,
    /// It still moves, or is not back: a longer run says more. With the reason.
    Moves(String),
    /// No run is long enough.
    Never(String),
}

/// A signal rests when it has less than this part of the way to its limit to go ...
const REST: f64 = 0.01;
/// ... and it does not move when a third of the time watched brings it by less than this part of that way;
/// an energy by less than the second one.
const STILL: [f64; 2] = [1e-3, 1e-4];
/// From this part of the step before on a step is no decay.
const DECAY: f64 = 0.95;
/// A power that differs from the one of the quiet board by less than this part of it is the same.
const SAME_POWER: f64 = 0.01;

/// What is still to come after three steps in time with the values `x`, towards larger ones. `still`: a
/// step that is none.
fn to_go(x: [f64; 3], still: f64) -> f64 {
    let (before, last) = (x[1] - x[0], x[2] - x[1]);
    let ratio = last / before;
    match last <= still {
        true => 0.0,
        // it has just begun to move
        false if before <= 0.0 => 3.0 * last,
        false if ratio >= DECAY => f64::INFINITY,
        false => last * ratio / (1.0 - ratio),
    }
}

/// Whether the board rests at the end of a run that keeps the limits of `p`. `lasts`: the
/// disturbance is there to the end of the run. `quiet`: the same numbers without the disturbance; what
/// the board does by itself does not count.
pub fn end(p: &Pass, lasts: bool, get: Get<'_>, quiet: Get<'_>) -> End {
    let c = &p.limits;
    let text = &p.signal.text;
    let three = |g: Get<'_>, k: &str| {
        let v = |i: u8| g(&format!("rest.{k}{i}")).ok();
        Some([v(1)?, v(2)?, v(3)?])
    };
    let Ok(time) = get("rest.time") else {
        return End::Rests;
    };
    // three digits: 0.99999 W is 1 W
    let round = |v: f64| format!("{v:.2e}").parse().unwrap_or(v);
    let eng = |v: f64, u: &str| fs_emi::analyze::eng_fmt(round(v), u).trim().to_string();
    let when = match lasts {
        true => "with the disturbance still there".to_string(),
        false => format!("{} after the disturbance", eng(time, "s")),
    };
    let moves = |what: &str| {
        End::Moves(format!(
            "{text} {what} at the end of the run, {when}; a longer tail in the test shows what becomes of it"
        ))
    };
    if lasts {
        let over = |g: Get<'_>| {
            let last = |k| three(g, k).map(|x| x[2]);
            let above = |(x, m): (f64, f64)| x > m;
            last("high").zip(c.max).is_some_and(above) || c.min.zip(last("low")).is_some_and(above)
        };
        if over(get) && !over(quiet) {
            return End::Never(format!(
                "{text} is outside its limits as long as the disturbance lasts, and that is longer than \
                 this run"
            ));
        }
    }
    let outside = |g: Get<'_>| g("rest.outside").is_ok_and(|v| v > 0.0);
    if !lasts && outside(get) && !outside(quiet) {
        return moves("is outside its limits");
    }
    // towards the limit: each with what the quiet board does taken off
    let own = |x: [f64; 3], q: Option<[f64; 3]>| {
        let q = q.unwrap_or([0.0; 3]);
        [0, 1, 2].map(|k| x[k] - q[k] + q[2])
    };
    let size = |g: Get<'_>| {
        let (h, l) = three(g, "high").zip(three(g, "low"))?;
        Some([0, 1, 2].map(|k| fs_spec::fmax(h[k].abs(), l[k].abs())))
    };
    let less = |g: Get<'_>| three(g, "low").map(|x| x.map(|v| -v));
    let mut ways: Vec<(f64, [f64; 3])> = Vec::new();
    if let (Some(m), Some(x)) = (c.max, three(get, "high")) {
        ways.push((m, own(x, three(quiet, "high"))));
    }
    if let (Some(m), Some(x)) = (c.min, less(get)) {
        ways.push((-m, own(x, less(quiet))));
    }
    if let (Some(m), Some(x)) = (c.peak, size(get)) {
        ways.push((m, own(x, size(quiet))));
    }
    if let (Some(m), Some(x), Some(q)) = (c.shift, three(get, "mean"), three(quiet, "mean")) {
        let x = [0, 1, 2].map(|k| (x[k] - q[k]).abs());
        if x[2] > m {
            return moves("is still shifted by more than its limit");
        }
        ways.push((m, x));
    }
    // the beat of a field with the mains of the board moves the extremes, not the mean
    let drift = match (lasts, three(get, "mean"), three(quiet, "mean")) {
        (true, Some(m), Some(q)) => ((m[2] - q[2]) - (m[1] - q[1])).abs(),
        _ => f64::INFINITY,
    };
    for (limit, x) in ways {
        // outside for a time that is allowed, and back
        let room = limit - x[2];
        if room > 0.0 && drift > STILL[0] * room && to_go(x, STILL[0] * room) > REST * room {
            return moves("still moves towards its limit");
        }
    }
    // the energy of a field that lasts grows for ever: a note of the test says that heating is not simulated
    let energy = c.energy.filter(|_| !lasts);
    if let (Some(limit), Some(m), Some(q)) = (energy, three(get, "mean"), three(quiet, "mean")) {
        // of the power beyond that of the quiet board
        let part = time / 3.0;
        let [_, a, b] = [0, 1, 2].map(|k| (m[k] - q[k]).abs() * part);
        let room = limit - get("energy").unwrap_or(f64::NAN);
        let left = match b < DECAY * a {
            true => b * (b / a) / (1.0 - b / a),
            false => f64::INFINITY,
        };
        let none = b <= SAME_POWER * q[2].abs() * part || b <= STILL[1] * room;
        if !none && left > REST * room {
            return moves(&format!(
                "still takes {} more than without the disturbance",
                eng(b / part, "W")
            ));
        }
    }
    End::Rests
}

/// Whether the board by itself still moves on when the test is over: it had not started when the test began, and
/// what was tested is not the board at work. `get`: the numbers without a disturbance.
pub fn starting(p: &Pass, get: Get<'_>) -> Option<String> {
    let c = &p.limits;
    let three = |k: &str| {
        let v = |i: u8| get(&format!("rest.{k}{i}")).ok();
        Some([v(1)?, v(2)?, v(3)?])
    };
    let (mean, high, low) = (three("mean")?, three("high")?, three("low")?);
    let way = |m: f64| (m - mean[2]).abs();
    let room = [c.max.map(way), c.min.map(way), c.peak.map(way), c.shift]
        .into_iter()
        .flatten()
        .fold(f64::INFINITY, fs_spec::fmin);
    if !room.is_finite() {
        return None;
    }
    let up = if mean[2] < mean[0] { -1.0 } else { 1.0 };
    // the whole curve moves, not one end of a ripple
    let moves = [mean, high, low].iter().all(|x| {
        let x = x.map(|v| up * v);
        x[1] > x[0] && to_go(x, STILL[0] * room) > REST * room
    });
    moves.then(|| p.signal.text.clone())
}

/// The points up to `end`, with one at `end` itself; `None`: the curve is not longer than that.
pub struct Cut {
    n: usize,
    end: f64,
    /// Part of the way from the last point kept to the next one.
    part: f64,
}

impl Cut {
    pub fn new(t: &[f64], end: f64) -> Option<Cut> {
        let n = t.partition_point(|&t| t < end);
        // a point at the end itself is the last one, and there may be more after it
        if n == 0 || n >= t.len() || (n + 1 == t.len() && t[n] <= end) {
            return None;
        }
        Some(Cut {
            n,
            end,
            part: (end - t[n - 1]) / (t[n] - t[n - 1]),
        })
    }
    pub fn axis(&self, t: &[f64]) -> Vec<f64> {
        let mut v = t[..self.n].to_vec();
        v.push(self.end);
        v
    }
    pub fn of(&self, y: &[f64]) -> Vec<f64> {
        let mut v = y[..self.n].to_vec();
        v.push(y[self.n - 1] + self.part * (y[self.n] - y[self.n - 1]));
        v
    }
}

/// The largest magnitude of the current `i` and, of the power `p`, the largest energy from the
/// start of the disturbance on. `None`: it cannot be read.
pub fn stress(t: &[f64], i: &[f64], p: &[f64], w: Window, until: f64) -> Option<(f64, f64)> {
    if let Some(c) = Cut::new(t, until) {
        return stress(&c.axis(t), &c.of(i), &c.of(p), w, f64::INFINITY);
    }
    let one = |y: &[f64], c: Criterion| Some(criteria::read(t, y, w, &c).ok()?.first()?.value);
    let any = Some(f64::MAX);
    let peak = Criterion {
        peak: any,
        ..Criterion::default()
    };
    let energy = Criterion {
        energy: any,
        ..Criterion::default()
    };
    Some((one(i, peak)?, one(p, energy)?))
}

/// One run judged by one criterion.
#[derive(Clone, Debug, PartialEq)]
pub struct Judged {
    pub ok: bool,
    /// What was compared, as `outside for`.
    pub what: &'static str,
    pub value: f64,
    pub limit: f64,
    pub unit: &'static str,
    /// Seconds from the start of the run.
    pub at: Option<f64>,
    /// What could still turn a pass, much later.
    pub later: Option<super::tone::Later>,
}

/// Gives a number of a run by its name.
pub type Get<'a> = &'a dyn Fn(&str) -> Result<f64, String>;

/// `get` gives a number of the run by its name without `pass.NAME.`, `reference` the same of the
/// run without disturbance (for that run: itself). `Err`: the run says nothing about it.
pub fn judge(p: &Pass, get: Get<'_>, reference: Get<'_>) -> Result<Judged, String> {
    let readings = |get: Get<'_>| match get("error") {
        Err(m) if m != MISSING => Err(m),
        _ => Ok((Kind::ALL.into_iter())
            .filter_map(|kind| {
                Some(Reading {
                    kind,
                    value: get(kind.name()).ok()?,
                    at: get(&format!("{}_at", kind.name())).ok(),
                })
            })
            .collect::<Vec<Reading>>()),
    };
    let own = readings(get)?;
    let quiet = match p.limits.shift {
        Some(_) => Some(readings(reference)?),
        None => None,
    };
    let all = criteria::judge(&p.limits, &own, quiet.as_deref())?;
    // the first that is missed, else the one closest to its limit
    let share = |j: &criteria::Judged| match j.limit > 0.0 {
        true => j.value / j.limit,
        false => 0.0,
    };
    let j = (all.iter().find(|j| !j.ok))
        .or_else(|| {
            all.iter()
                .reduce(|a, b| if share(b) > share(a) { b } else { a })
        })
        .ok_or("there is no limit")?;
    let (what, unit) = match j.kind {
        Kind::Outside => ("outside for", "s"),
        Kind::Late => ("not back, still outside for", "s"),
        Kind::Mean if p.sample.is_some() => ("reading error", p.signal.unit()),
        Kind::Mean => ("shift", p.signal.unit()),
        Kind::Peak => ("peak", p.signal.unit()),
        Kind::Energy => ("energy", "J"),
    };
    Ok(Judged {
        ok: j.ok,
        what,
        value: j.value,
        limit: j.limit,
        unit,
        at: j.at,
        later: None,
    })
}

/// The text of a number that was not read.
pub const MISSING: &str = "not read";

/// After the name of a voltage or current that a run does not have.
pub const NO_COLUMN: &str = "is not in the results";

#[cfg(test)]
mod tests {
    use super::*;

    const W: Window = Window {
        start: 1.0,
        end: 3.0,
    };

    /// `y` at 0, 1, 2, ... s, by way of the names in the journal; the mean without disturbance is 1.
    fn judged(limits: Criterion, y: &[f64]) -> Result<Judged, String> {
        let p = Pass {
            name: "p".into(),
            signal: Signal::parse("V(a)").unwrap(),
            limits,
            sample: None,
        };
        let t: Vec<f64> = (0..y.len()).map(|i| i as f64).collect();
        let all = Until {
            end: f64::INFINITY,
            mean: f64::INFINITY,
            rest: W.end,
        };
        let r = read(&p, &t, W, all, &|n| (n == "v(a)").then(|| y.to_vec()));
        let get = |k: &str| match r.iter().find(|x| x.0 == format!("pass.p.{k}")) {
            Some((_, v)) => v.clone().map(Num::re),
            None => Err(MISSING.into()),
        };
        let quiet = |k: &str| match k {
            "mean" => Ok(1.0),
            _ => Err(MISSING.to_string()),
        };
        judge(&p, &get, &quiet)
    }

    #[test]
    fn numbers_go_through_the_journal() {
        let c = Criterion::default;
        // below 1 from 1.5 to 3.0
        let low = Criterion {
            min: Some(1.0),
            outside_for: 1.4,
            ..c()
        };
        let y = [2.0, 2.0, 0.0, 1.0, 2.0, 2.0];
        let j = judged(low, &y).unwrap();
        assert_eq!((j.ok, j.value, j.what), (false, 1.5, "outside for"));
        assert_eq!((j.limit, j.unit, j.at), (1.4, "s", Some(2.0)));
        // outside until 3.5, the disturbance is over at 3
        let y = [2.0, 0.0, 0.0, 0.0, 2.0, 2.0, 2.0];
        for (after, ok) in [(1.0, true), (0.25, false)] {
            let back = Criterion {
                min: Some(1.0),
                after: Some(after),
                ..c()
            };
            assert_eq!(judged(back, &y).unwrap().ok, ok, "{after}");
        }
        let shift = Criterion {
            shift: Some(0.4),
            ..c()
        };
        let y = [9.0, 1.0, 2.0, 1.0];
        let j = judged(shift, &y).unwrap();
        assert_eq!((j.ok, j.value, j.what, j.unit), (false, 0.5, "shift", "V"));
        let peak = Criterion {
            peak: Some(2.5),
            ..c()
        };
        let j = judged(peak, &[9.0, 1.0, -3.0, 1.0]).unwrap();
        assert_eq!((j.ok, j.value, j.at), (false, 3.0, Some(2.0)));
        // of two that hold the one closer to its limit, of two others the one that is missed
        let two = |peak, shift| Criterion {
            peak: Some(peak),
            shift: Some(shift),
            ..c()
        };
        assert_eq!(judged(two(2.1, 5.0), &y).unwrap().what, "peak");
        assert_eq!(judged(two(2.1, 0.1), &y).unwrap().what, "shift");
        // no number, too short: no verdict
        assert!(judged(peak, &[1.0, 1.0, f64::NAN, 1.0]).is_err());
        assert!(judged(peak, &[1.0, 1.0]).is_err());
        assert!(judged(low, &[1.0, 1.0, 1.0]).is_err());
    }

    /// Thirds of the time after a disturbance, for a limit of 10; the quiet board has 1 in all of them.
    fn end_of(limits: Criterion, x: [f64; 3], lasts: bool) -> End {
        let p = Pass {
            name: "p".into(),
            signal: Signal::parse("V(a)").unwrap(),
            limits,
            sample: None,
        };
        let number = |k: &str, x: [f64; 3]| match k.strip_prefix("rest.") {
            Some("time") => Ok(3.0),
            Some("outside") => Ok(0.0),
            Some(k) => {
                let i: usize = k[k.len() - 1..].parse().unwrap();
                Ok(x[i - 1])
            }
            None => Ok(1.0),
        };
        end(&p, lasts, &|k| number(k, x), &|k| number(k, [1.0; 3]))
    }

    #[test]
    fn a_board_that_rests() {
        let max = Criterion {
            max: Some(10.0),
            ..Criterion::default()
        };
        let moves = |c, x| matches!(end_of(c, x, false), End::Moves(_));
        // settled, away from the limit, noise, and an end that is close
        for x in [
            [2.0; 3],
            [9.0, 5.0, 4.0],
            [2.0, 2.005, 2.002],
            [1.0, 3.0, 3.05],
        ] {
            assert!(!moves(max, x), "{x:?}");
        }
        // a slow end, a ramp, a start late in the run
        for x in [[1.0, 3.0, 4.0], [1.0, 1.1, 1.2], [2.0, 2.0, 2.5]] {
            assert!(moves(max, x), "{x:?}");
        }
        let energy = Criterion {
            energy: Some(10.0),
            ..Criterion::default()
        };
        // 1 W more than the quiet board, for good; a pulse that is over
        assert!(moves(energy, [2.0, 2.0, 2.0]));
        assert!(!moves(energy, [50.0, 1.0, 1.0]));
        let shift = Criterion {
            shift: Some(0.5),
            ..Criterion::default()
        };
        assert!(moves(shift, [1.0, 1.0, 1.7]) && !moves(shift, [3.0, 1.0, 1.0]));
        // a field that goes on
        assert!(matches!(end_of(max, [11.0; 3], true), End::Never(_)));
        assert_eq!(end_of(max, [9.0, 3.0, 3.0], true), End::Rests);
        assert!(matches!(end_of(max, [1.0, 3.0, 4.0], true), End::Moves(_)));
    }

    #[test]
    fn a_board_that_starts() {
        let p = Pass {
            name: "p".into(),
            signal: Signal::parse("V(a)").unwrap(),
            limits: Criterion {
                max: Some(10.0),
                ..Criterion::default()
            },
            sample: None,
        };
        let of = |mean: [f64; 3], ripple: [f64; 3]| {
            starting(&p, &|k| {
                let i: usize = k[k.len() - 1..].parse().unwrap();
                let r = match &k[5..k.len() - 1] {
                    "high" => ripple[i - 1],
                    "low" => -ripple[i - 1],
                    _ => 0.0,
                };
                Ok(mean[i - 1] + r)
            })
        };
        // a ramp up, one down, a slow end
        for x in [[1.0, 2.0, 3.0], [3.0, 2.0, 1.0], [1.0, 3.0, 4.0]] {
            assert_eq!(of(x, [0.1; 3]).as_deref(), Some("V(a)"), "{x:?}");
        }
        // it rests, it swings, and a ripple that is cut at another place
        for (x, r) in [
            ([3.0, 3.001, 3.002], [0.0; 3]),
            ([3.0, 4.0, 3.0], [0.0; 3]),
            ([3.0, 3.1, 3.2], [1.0, 0.9, 0.8]),
        ] {
            assert_eq!(of(x, r), None, "{x:?}");
        }
    }

    #[test]
    fn stress_of_a_part() {
        let t = [0.0, 1.0, 2.0, 3.0];
        // energy counts whichever way the current is counted
        let s = stress(
            &t,
            &[9.0, -1.0, 2.0, 0.0],
            &[9.0, -1.0, -1.0, -1.0],
            W,
            f64::INFINITY,
        );
        assert_eq!(s, Some((2.0, 2.0)));
        assert_eq!(
            stress(&t, &[f64::NAN; 4], &[0.0; 4], W, f64::INFINITY),
            None
        );
        // what follows does not count, whether a point is at the end or not: at 3.5 the current is 4
        // and the power -3, from 3 on their mean is -2 for half a second
        let t = [0.0, 1.0, 2.0, 3.0, 4.0];
        let (i, p) = ([9.0, -1.0, 2.0, 0.0, 8.0], [9.0, -1.0, -1.0, -1.0, -5.0]);
        for (until, want) in [(3.0, (2.0, 2.0)), (3.5, (4.0, 3.0)), (4.0, (8.0, 5.0))] {
            assert_eq!(stress(&t, &i, &p, W, until), Some(want), "{until}");
        }
    }

    #[test]
    fn small_signals() {
        let of = |t: &str| Signal::parse(t).unwrap().linear();
        let s = |l: &[(&str, f64)]| {
            l.iter()
                .map(|(n, x)| (n.to_string(), *x))
                .collect::<Vec<_>>()
        };
        assert_eq!(of("2*(V(a,b)-1)"), [s(&[("v(a)", 2.0), ("v(b)", -2.0)])]);
        assert_eq!(
            of("V(a)*I(R1) + abs(V(c)/4)"),
            [
                s(&[("v(a)", 1.0)]),
                s(&[("i(r1)", 1.0)]),
                s(&[("v(c)", 0.25)])
            ]
        );
    }

    #[test]
    fn signals() {
        let s = Signal::parse("V(a,b)*I(R1) + abs(V(c, 0))").unwrap();
        assert_eq!(s.columns(), ["i(r1)", "v(a)", "v(b)", "v(c)"]);
        let y = s.values(1, &|n| {
            Some(vec![match n {
                "v(a)" => 3.0,
                "v(b)" => 1.0,
                "i(r1)" => 5.0,
                _ => -7.0,
            }])
        });
        assert_eq!(y, Ok(vec![17.0]));
        assert_eq!(Signal::parse("V(A,GND)").unwrap().columns(), ["v(a)"]);
        for bad in ["1+2", "time", "sqrt(V(a))", "V(a)>1", ""] {
            assert!(Signal::parse(bad).is_err(), "{bad}");
        }
        let s = Signal::parse("V(x)").unwrap();
        assert!(s.values(1, &|_| None).unwrap_err().contains("v(x)"));
    }
}

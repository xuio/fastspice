//! What a tolerance study prints: text for people, JSON `fastspice-tol-1` for programs, both
//! from one [`Report`].

use std::fmt::Write as _;

use fs_analysis::json::{self, Obj};
use fs_analysis::tol::interval::Verdict;

use crate::study_file::Part;
use crate::study_journal::Entry;
use crate::tol::alt::Alternative;
use crate::tol::run::{Case, Report, Target, WorstFound, value};

/// Lines of an error budget in the text (the JSON has all).
const BUDGET_LINES: usize = 10;
/// Boards that are not good in the text.
const BAD_LINES: usize = 10;
/// Parts named for such a board.
const BAD_PARTS: usize = 5;

/// `v` with five digits, as C's `%.5g`.
pub fn short(v: f64) -> String {
    if v == 0.0 {
        return "0".into();
    }
    if !v.is_finite() {
        return v.to_string();
    }
    let s = format!("{v:.4e}");
    let (m, e) = s.split_once('e').unwrap_or((&s, "0"));
    let e: i32 = e.parse().unwrap_or(0);
    let trim = |s: &str| {
        if s.contains('.') {
            s.trim_end_matches('0').trim_end_matches('.').to_string()
        } else {
            s.to_string()
        }
    };
    if (-4..5).contains(&e) {
        trim(&format!("{v:.*}", (4 - e) as usize))
    } else {
        format!("{}e{e}", trim(m))
    }
}

fn signed(v: f64) -> String {
    let s = short(v);
    if v > 0.0 { format!("+{s}") } else { s }
}

/// A share of boards: enough digits that 99.97 % is not shown as 100 %.
fn share(v: f64) -> String {
    let p = 100.0 * v;
    let s = format!("{p:.2}");
    let rounded = s == "100.00" && v < 1.0 || s == "0.00" && v > 0.0;
    if rounded {
        format!("{p:.6} %")
    } else {
        format!("{} %", s.trim_end_matches('0').trim_end_matches('.'))
    }
}

/// The part to look at first when limits are missed.
#[derive(Clone, Debug, PartialEq)]
pub struct Culprit {
    /// The goal most runs miss.
    pub goal: String,
    /// The quantity with the largest share of its spread, and that share.
    pub part: String,
    pub share: Option<f64>,
}

impl Report {
    /// The goal that most boards miss (then: most runs at the limits), and the part that
    /// contributes most to it. `None`: every value is inside its limits, or there is no budget.
    pub fn culprit(&self) -> Option<Culprit> {
        let count = |t: &Target| {
            let bad = |e: &&Entry| {
                (0..e.points.len()).any(|p| {
                    value(e, t, p)
                        .and_then(|v| t.margin(v))
                        .is_some_and(|m| m < 0.0)
                })
            };
            let of = |boards: bool| {
                let all = self.runs.iter().filter(|e| e.board.is_some() == boards);
                all.filter(bad).count()
            };
            (of(true), of(false))
        };
        let mut most = (0, 0);
        let mut worst = None;
        for r in &self.targets {
            let n = count(&r.target);
            if n > most {
                (most, worst) = (n, Some(r));
            }
        }
        let r = worst?;
        let b = r.cases[r.shown].budget.as_ref()?;
        let q = *b.ranking().first()?;
        Some(Culprit {
            goal: r.target.name.clone(),
            part: self.plan.model.quantities[q].name.clone(),
            share: b.lines[q].share,
        })
    }

    /// Is the deviation of quantity `q` an amount (else a fraction)?
    fn absolute(&self, q: usize) -> bool {
        let p = self.plan.model.parts.iter().find(|p| p.by.contains(&q));
        p.is_some_and(|p| p.absolute)
    }

    fn deviation(&self, q: usize, d: f64) -> String {
        if self.absolute(q) {
            signed(d)
        } else {
            format!("{} %", signed(100.0 * d))
        }
    }

    /// `c1 +-10 %`, `c7 -20 % +80 %`.
    fn quantity(&self, i: usize) -> String {
        let q = &self.plan.model.quantities[i];
        if self.plan.ranges[i] {
            return format!(
                "{} {} {}",
                q.name,
                self.deviation(i, q.lo),
                self.deviation(i, q.hi)
            );
        }
        if q.lo == -q.hi {
            let d = self.deviation(i, q.hi);
            return format!("{} +-{}", q.name, d.trim_start_matches('+'));
        }
        format!(
            "{} {} {}",
            q.name,
            self.deviation(i, q.lo),
            self.deviation(i, q.hi)
        )
    }

    /// `, temp=85` or nothing.
    fn at(&self, case: usize) -> String {
        match self.cases[case].as_str() {
            "" => String::new(),
            c => format!(" at {c}"),
        }
    }

    pub fn text(&self) -> String {
        let mut s = String::new();
        let name = if self.name.is_empty() {
            "tolerance study"
        } else {
            &self.name
        };
        let _ = writeln!(s, "{name}: {}", self.verdict());
        let conds = self.plan.conditions.len();
        let n = self.plan.model.quantities.len();
        let all = (self.alternatives.iter()).filter_map(|a| a.report.as_ref().ok());
        let (runs, taken) = all.fold((self.runs.len(), self.taken), |(n, t), r| {
            (n + r.runs.len(), t + r.taken)
        });
        let taken = match taken {
            0 => String::new(),
            t => format!(", {t} of them from the journal"),
        };
        let _ = writeln!(
            s,
            "seed {}, {n} independent tolerances, {conds} operating condition{}, {} runs{taken}",
            self.seed,
            if conds == 1 { "" } else { "s" },
            runs
        );
        self.yield_text(&mut s);
        for i in 0..self.targets.len() {
            self.target_text(&mut s, i);
        }
        if let Some(i) = self.nearest_fail {
            let e = &self.runs[i];
            let _ = writeln!(
                s,
                "\nfails closest to nominal: run {}: {}\n  {}",
                e.run,
                self.why(e),
                values(e)
            );
        }
        for (k, e) in self.edges.iter().enumerate() {
            if k == 0 {
                let _ = writeln!(s, "\nwhere a range stops working");
            }
            let label = &self.plan.conditions[e.condition].1;
            let at = if label.is_empty() {
                String::new()
            } else {
                format!(" at {label}")
            };
            let others = match e.others {
                None => "all else at nominal".to_string(),
                Some(i) => format!("the other values as in run {}", self.runs[i].run),
            };
            let _ = writeln!(
                s,
                "  {}{at}: good at {} (run {}), not at {} (run {}: {}); {others}",
                self.plan.model.quantities[e.quantity].name,
                short(e.good.0),
                self.runs[e.good.1].run,
                short(e.bad.0),
                self.runs[e.bad.1].run,
                self.why(&self.runs[e.bad.1]),
            );
        }
        self.alternatives_text(&mut s);
        if !self.notices.is_empty() {
            let _ = writeln!(s);
        }
        for n in &self.notices {
            let _ = writeln!(s, "NOTICE: {n}");
        }
        s
    }

    fn verdict(&self) -> String {
        let limits = match self.met {
            Some(true) => "ALL LIMITS MET in every run",
            Some(false) => "LIMITS MISSED",
            None => "finished",
        };
        let Some(y) = &self.yield_ else {
            return limits.into();
        };
        let (lo, hi) = y.interval;
        let mut t = format!(
            "YIELD {} (95 % interval: {} to {}), {} of {} boards are good",
            share(y.good as f64 / y.boards as f64),
            share(lo),
            share(hi),
            y.good,
            y.boards
        );
        match y.required {
            Some((r, v)) => {
                let v = match v {
                    Verdict::Met => "MET",
                    Verdict::Missed => "MISSED",
                    Verdict::Undecided => "NOT DECIDED, counts as missed",
                };
                let _ = write!(t, "; required {}: {v}", share(r));
            }
            None if self.met.is_some() => {
                let _ = write!(t, "; {limits}");
            }
            None => {}
        }
        t
    }

    fn yield_text(&self, s: &mut String) {
        let Some(y) = &self.yield_ else { return };
        if y.per_condition.len() > 1 {
            let _ = writeln!(
                s,
                "\ngood boards per condition (a board is good only at all of them)"
            );
            for (k, (_, label)) in y.per_condition.iter().zip(&self.plan.conditions) {
                let v = share(*k as f64 / y.boards as f64);
                let _ = writeln!(s, "  {label:<24} {v:>9}");
            }
        }
        if self.bad_boards.is_empty() {
            return;
        }
        let kinds: Vec<String> = (y.bad.iter())
            .map(|(st, n)| {
                let what = match st.name() {
                    "limit" => "outside a limit",
                    "missing" => "without a value",
                    "failed" => "simulation failed",
                    "stopped" => "stopped by max_steps",
                    other => other,
                };
                format!("{n} {what}")
            })
            .collect();
        let n = self.bad_boards.len();
        let _ = writeln!(s, "\n{n} boards are not good: {}", kinds.join(", "));
        // the parts that matter most for the first result
        let order = self.order();
        for b in self.bad_boards.iter().take(BAD_LINES) {
            let e = &self.runs[b.run];
            let dev = self.plan.model.board(self.seed, b.board);
            // a range stood at nominal on every board: it is no part of the reason
            let parts: Vec<String> = (order.iter())
                .filter(|q| !self.plan.ranges[**q])
                .take(BAD_PARTS)
                .map(|&q| {
                    let name = &self.plan.model.quantities[q].name;
                    format!("{name} {}", self.deviation(q, dev[q]))
                })
                .collect();
            let label = &self.plan.conditions[e.condition.unwrap_or(0) as usize].1;
            let at = if label.is_empty() {
                String::new()
            } else {
                format!(" {label}")
            };
            let _ = writeln!(
                s,
                "  board {} (run {}{at}): {}; {}",
                b.board,
                e.run,
                self.why(e),
                parts.join(", ")
            );
        }
        if n > BAD_LINES {
            let _ = writeln!(s, "  ... {} more", n - BAD_LINES);
        }
    }

    /// Why a run is not good, with short numbers.
    fn why(&self, e: &Entry) -> String {
        let mut out: Vec<String> = Vec::new();
        for t in self.targets.iter().map(|t| &t.target) {
            for p in 0..e.points.len() {
                let Some(v) = value(e, t, p) else { continue };
                if t.margin(v).is_some_and(|m| m < 0.0) {
                    let step = (e.points[p].step.iter()).map(|(n, v)| format!(" {n}={v}"));
                    out.push(format!(
                        "{} {}{}",
                        t.name,
                        short(v),
                        step.collect::<String>()
                    ));
                    break;
                }
            }
        }
        if e.status == "limit" && !out.is_empty() {
            out.join(", ")
        } else {
            e.reason.clone()
        }
    }

    /// The quantities by their share in the first result that has a budget, else as listed.
    fn order(&self) -> Vec<usize> {
        let b = self
            .targets
            .iter()
            .find_map(|t| t.cases[t.shown].budget.as_ref());
        let all = (0..self.plan.model.quantities.len()).filter(|i| !self.plan.ranges[*i]);
        match b {
            Some(b) => b.ranking(),
            None => all.collect(),
        }
    }

    fn target_text(&self, s: &mut String, i: usize) {
        let r = &self.targets[i];
        let c = &r.cases[r.shown];
        let _ = writeln!(
            s,
            "\n{}{}{}: nominal {}",
            label(&r.target),
            limits(&r.target),
            self.at(r.shown),
            c.nominal.map_or("-".into(), short)
        );
        if let Some(q) = &c.stats
            && let (Some(m), Some(g), Some(lo), Some(hi)) = (q.mean, q.sigma, &q.min, &q.max)
        {
            let cpk = q.limits.as_ref().and_then(|l| l.cpk);
            let _ = writeln!(
                s,
                "  boards{}: mean {}, sigma {}, {} to {}{}",
                match q.runs - q.valid {
                    0 => String::new(),
                    // The numbers say nothing about the others
                    _ => format!(" with a value ({} of {})", q.valid, q.runs),
                },
                short(m),
                short(g),
                short(lo.value),
                short(hi.value),
                cpk.map_or(String::new(), |c| format!(", Cpk {}", short(c)))
            );
        }
        self.budget_text(s, c);
        for w in &r.worst {
            let e = &self.runs[w.run];
            let limit = if w.largest {
                r.target.max
            } else {
                r.target.min
            };
            let verdict = limit.map_or(String::new(), |l| {
                let ok = if w.largest {
                    w.value <= l
                } else {
                    w.value >= l
                };
                format!(", limit {}: {}", short(l), if ok { "ok" } else { "MISSED" })
            });
            let _ = writeln!(
                s,
                "  worst found, {}: {} (run {}{}){verdict}{}",
                side(w),
                short(w.value),
                e.run,
                self.at(w.case),
                match w.corner {
                    Some(c) if c != w.value =>
                        format!("; the corner of the error budget gives {}", short(c)),
                    _ => String::new(),
                }
            );
            let _ = writeln!(s, "    {}", values(e));
        }
    }

    fn budget_text(&self, s: &mut String, c: &Case) {
        if let Some(b) = &c.budget {
            let order = b.ranking();
            let _ = writeln!(
                s,
                "  {:<28} {:>12} {:>12} {:>8}{}",
                "error budget",
                "lower limit",
                "upper limit",
                "share",
                if c.frozen.is_empty() {
                    ""
                } else {
                    "  if exact"
                }
            );
            let effect = |e: Option<f64>| e.map_or("no value".into(), signed);
            for &q in order.iter().take(BUDGET_LINES) {
                let l = &b.lines[q];
                let frozen = (self.frozen.iter().position(|f| f.0 == q))
                    .and_then(|k| c.frozen.get(k).copied().flatten());
                let _ = writeln!(
                    s,
                    "  {:<28} {:>12} {:>12} {:>8}{}{}",
                    self.quantity(q),
                    effect(l.at_lo),
                    effect(l.at_hi),
                    match l.share {
                        _ if self.plan.ranges[q] => "range".into(),
                        Some(v) => format!("{:.1} %", 100.0 * v),
                        None => "-".into(),
                    },
                    frozen.map_or(String::new(), |v| format!("  {:>+7.0} %", -100.0 * v)),
                    if l.same_side {
                        "  both to one side: the extreme may lie inside the range"
                    } else {
                        ""
                    }
                );
            }
            if order.len() > BUDGET_LINES {
                let rest = order[BUDGET_LINES..].iter();
                let sum: f64 = rest.filter_map(|&q| b.lines[q].share).sum();
                let n = order.len() - BUDGET_LINES;
                let _ = writeln!(s, "  ... {n} more, together {:.1} %", 100.0 * sum);
            }
            let quiet = b.lines.len() - order.len();
            if quiet > 0 {
                let _ = writeln!(
                    s,
                    "  {quiet} without an effect above the numerical noise ({})",
                    short(b.noise)
                );
            }
            let _ = match b.explained {
                Some(e) if e < 0.0 => {
                    writeln!(s, "  the parts one at a time explain nothing of the spread")
                }
                Some(e) => writeln!(
                    s,
                    "  explained: {:.1} % of the spread of the boards",
                    100.0 * e
                ),
                None => writeln!(s, "  explained: unknown (no boards simulated)"),
            };
        }
        if !self.frozen.is_empty() {
            let (good, n) = self.frozen_boards;
            let one =
                |(q, k): &(usize, u64)| format!("{} {k}", self.plan.model.quantities[*q].name);
            let list: Vec<String> = self.frozen.iter().map(one).collect();
            let _ = writeln!(
                s,
                "  if exact: change of the variance over the first {n} boards with this part at \
                 nominal\n  good boards of {n}: {good} as they are; with one part exact: {}",
                list.join(", ")
            );
        }
    }

    fn alternatives_text(&self, s: &mut String) {
        if self.alternatives.is_empty() {
            return;
        }
        let names = || std::iter::once("as in the deck").chain(self.names());
        let w = names().map(|n| n.chars().count()).max().unwrap_or(0) + 2;
        let reports = || {
            std::iter::once((None, Ok(self))).chain((self.alternatives.iter()).map(|a| {
                (
                    Some(a),
                    a.report.as_ref().map(|r| &**r).map_err(|m| m.as_str()),
                )
            }))
        };
        let rows = || names().zip(reports());
        let _ = writeln!(s, "\nother parts on the same boards");
        if self.yield_.is_some() {
            let _ = writeln!(
                s,
                "  {:<w$}{:>10}   good only here, only as in the deck",
                "", "yield"
            );
        }
        for (n, (a, r)) in rows() {
            let y = match r {
                Err(m) => format!("  {m}"),
                Ok(r) => match &r.yield_ {
                    None => continue,
                    Some(y) => format!("{:>10}", share(y.good as f64 / y.boards as f64)),
                },
            };
            let only = a
                .and_then(|a| Some((a, a.only?)))
                .map_or(String::new(), |(a, (x, y))| {
                    let v = match a.better() {
                        Some(std::cmp::Ordering::Greater) => "better",
                        Some(_) => "worse",
                        None if x + y == 0 => "no difference",
                        None => "not decided with these boards",
                    };
                    format!("   {x}, {y}: {v}")
                });
            let _ = writeln!(s, "  {n:<w$}{y}{only}");
        }
        for (i, t) in self.targets.iter().enumerate() {
            let _ = writeln!(
                s,
                "  {}{}{}\n  {:<w$}{:>10} {:>10} {:>21}   difference per board (95 % interval)",
                label(&t.target),
                limits(&t.target),
                self.at(t.shown),
                "",
                "mean",
                "sigma",
                "worst found"
            );
            for (n, (a, r)) in rows() {
                let Ok(r) = r else { continue };
                let Some(x) = r.targets.get(i) else { continue };
                let q = x.cases[t.shown].stats.as_ref();
                let num = |v: Option<f64>| v.map_or("-".into(), short);
                let worst: Vec<String> = x.worst.iter().map(|w| short(w.value)).collect();
                let d = a
                    .and_then(|a| *a.difference.get(i)?)
                    .map_or(String::new(), |d| {
                        let i = d.interval.map_or(String::new(), |(lo, hi)| {
                            format!(" ({} to {})", signed(lo), signed(hi))
                        });
                        format!("   {}{i}", signed(d.mean))
                    });
                let _ = writeln!(
                    s,
                    "  {n:<w$}{:>10} {:>10} {:>21}{d}",
                    num(q.and_then(|q| q.mean)),
                    num(q.and_then(|q| q.sigma)),
                    if worst.is_empty() {
                        "-".into()
                    } else {
                        worst.join(" / ")
                    },
                );
            }
        }
    }

    fn names(&self) -> impl Iterator<Item = &str> {
        self.alternatives.iter().map(|a| a.name.as_str())
    }

    fn alternative_json(&self, a: &Alternative) -> String {
        let goals = (a.difference.iter().zip(&self.targets)).map(|(d, t)| {
            let i = d.and_then(|d| d.interval);
            Obj::new()
                .str("name", &t.target.name)
                .str("case", &self.cases[t.shown])
                .int("boards", d.map_or(0, |d| d.boards))
                .opt("difference", d.map(|d| d.mean))
                .opt("lower", i.map(|i| i.0))
                .opt("upper", i.map(|i| i.1))
                .finish()
        });
        let better = a.better().map(|o| match o {
            std::cmp::Ordering::Greater => "better",
            _ => "worse",
        });
        Obj::new()
            .str("name", &a.name)
            .opt_str("problem", a.report.as_ref().err().map(String::as_str))
            .raw(
                "good_only_here",
                a.only.map_or("null".into(), |o| o.0.to_string()),
            )
            .raw(
                "good_only_in_deck",
                a.only.map_or("null".into(), |o| o.1.to_string()),
            )
            .opt_str("yield", better)
            .raw("goals", json::arr(goals))
            .raw(
                "report",
                a.report.as_ref().map_or("null".into(), |r| r.json()),
            )
            .finish()
    }

    pub fn json(&self) -> String {
        let q = &self.plan.model.quantities;
        let quantities = json::arr((0..q.len()).map(|i| {
            Obj::new()
                .str("name", &q[i].name)
                .num("lower", q[i].lo)
                .num("upper", q[i].hi)
                .bool("relative", !self.absolute(i))
                .bool("range", self.plan.ranges[i])
                .finish()
        }));
        let conditions = json::arr(self.plan.conditions.iter().map(|c| json::str(&c.1)));
        let mut o = Obj::new()
            .str("format", "fastspice-tol-1")
            .str("source", &self.name)
            .raw("seed", self.seed.to_string())
            .raw("boards", self.boards_asked.to_string())
            .int("runs", self.runs.len())
            .int("search_runs", self.searched)
            .raw("quantities", quantities)
            .raw("conditions", conditions)
            .raw("cases", json::arr(self.cases.iter().map(|c| json::str(c))))
            .raw("met", self.met.map_or("null".into(), |m| m.to_string()))
            .int("exit_code", self.exit_code() as usize);
        o = o.raw(
            "yield",
            self.yield_.as_ref().map_or("null".into(), |y| {
                let bad =
                    (y.bad.iter()).fold(Obj::new(), |o, (s, n)| o.raw(s.name(), n.to_string()));
                Obj::new()
                    .raw("good", y.good.to_string())
                    .raw("boards", y.boards.to_string())
                    .num("value", y.good as f64 / y.boards as f64)
                    .num("lower", y.interval.0)
                    .num("upper", y.interval.1)
                    .num("confidence", fs_analysis::tol::interval::CONFIDENCE)
                    .opt("required", y.required.map(|r| r.0))
                    .opt_str(
                        "verdict",
                        y.required.map(|r| match r.1 {
                            Verdict::Met => "met",
                            Verdict::Missed => "missed",
                            Verdict::Undecided => "undecided",
                        }),
                    )
                    .raw(
                        "per_condition",
                        json::arr(y.per_condition.iter().map(u64::to_string)),
                    )
                    .raw("bad", bad.finish())
                    .finish()
            }),
        );
        o = o.raw(
            "bad_boards",
            json::arr(self.bad_boards.iter().map(|b| {
                let e = &self.runs[b.run];
                Obj::new()
                    .raw("board", b.board.to_string())
                    .raw("run", e.run.to_string())
                    .str("status", &e.status)
                    .str("reason", &e.reason)
                    .finish()
            })),
        );
        o = o.raw(
            "goals",
            json::arr(self.targets.iter().map(|r| self.target_json(r))),
        );
        if !self.frozen.is_empty() {
            let of = |(i, k): &(usize, u64)| {
                Obj::new()
                    .str("name", &q[*i].name)
                    .raw("good", k.to_string())
                    .finish()
            };
            o = o.raw(
                "freeze",
                Obj::new()
                    .raw("boards", self.frozen_boards.1.to_string())
                    .raw("good", self.frozen_boards.0.to_string())
                    .raw("quantities", json::arr(self.frozen.iter().map(of)))
                    .finish(),
            );
        }
        if !self.alternatives.is_empty() {
            let of = |a: &Alternative| self.alternative_json(a);
            o = o.raw("alternatives", json::arr(self.alternatives.iter().map(of)));
        }
        o.raw(
            "nearest_fail",
            (self.nearest_fail).map_or("null".into(), |i| self.runs[i].run.to_string()),
        )
        .raw(
            "range_limits",
            json::arr(self.edges.iter().map(|e| {
                let run = |i: usize| self.runs[i].run.to_string();
                Obj::new()
                    .str("name", &q[e.quantity].name)
                    .raw("condition", e.condition.to_string())
                    .num("good", e.good.0)
                    .raw("good_run", run(e.good.1))
                    .num("bad", e.bad.0)
                    .raw("bad_run", run(e.bad.1))
                    .raw("others_as_in_run", e.others.map_or("null".into(), run))
                    .finish()
            })),
        )
        .raw(
            "notices",
            json::arr(self.notices.iter().map(|n| json::str(n))),
        )
        .finish()
    }

    fn target_json(&self, r: &crate::tol::run::TargetReport) -> String {
        let q = &self.plan.model.quantities;
        let budget = |c: &Case| {
            c.budget.as_ref().map_or("null".into(), |b| {
                let lines = b.lines.iter().zip(q).map(|(l, q)| {
                    Obj::new()
                        .str("name", &q.name)
                        .opt("at_lower", l.at_lo)
                        .opt("at_upper", l.at_hi)
                        .num("variance", l.variance)
                        .opt("share", l.share)
                        .bool("below_noise", l.below_noise)
                        .bool("same_side", l.same_side)
                        .finish()
                });
                Obj::new()
                    .num("noise", b.noise)
                    .opt("explained", b.explained)
                    .raw("quantities", json::arr(lines))
                    .finish()
            })
        };
        let stats = |c: &Case| {
            c.stats.as_ref().map_or("null".into(), |s| {
                let l = s.limits.as_ref();
                let p = s.percentiles.iter();
                Obj::new()
                    .int("valid", s.valid)
                    .opt("mean", s.mean)
                    .opt("sigma", s.sigma)
                    .opt("min", s.min.as_ref().map(|x| x.value))
                    .opt("max", s.max.as_ref().map(|x| x.value))
                    .opt("cpk", l.and_then(|l| l.cpk))
                    .raw(
                        "percentiles",
                        json::arr(p.map(|(p, v)| format!("[{},{}]", json::num(*p), json::opt(*v)))),
                    )
                    .finish()
            })
        };
        let cases = r.cases.iter().enumerate().map(|(k, c)| {
            Obj::new()
                .str("case", &self.cases[k])
                .opt("nominal", c.nominal)
                .raw("stats", stats(c))
                .raw("budget", budget(c))
                .raw("frozen", json::arr(c.frozen.iter().map(|v| json::opt(*v))))
                .finish()
        });
        let worst = r.worst.iter().map(|w| {
            Obj::new()
                .str("side", side(w))
                .num("value", w.value)
                .raw("run", self.runs[w.run].run.to_string())
                .str("case", &self.cases[w.case])
                .opt("corner", w.corner)
                .finish()
        });
        Obj::new()
            .str("name", &r.target.name)
            .str("part", part(r.target.part))
            .opt("min", r.target.min)
            .opt("max", r.target.max)
            .int("shown", r.shown)
            .raw("cases", json::arr(cases))
            .raw("worst", json::arr(worst))
            .finish()
    }
}

fn side(w: &WorstFound) -> &'static str {
    if w.largest { "largest" } else { "smallest" }
}

fn part(p: Part) -> &'static str {
    match p {
        Part::Db => "db",
        Part::Mag => "mag",
        Part::Phase => "phase",
        Part::Re => "re",
        Part::Im => "im",
    }
}

fn label(t: &Target) -> String {
    match t.part {
        Part::Db => t.name.clone(),
        p => format!("{} ({})", t.name, part(p)),
    }
}

fn limits(t: &Target) -> String {
    match (t.min, t.max) {
        (Some(a), Some(b)) => format!(", limits {} to {}", short(a), short(b)),
        (Some(a), None) => format!(", at least {}", short(a)),
        (None, Some(b)) => format!(", at most {}", short(b)),
        (None, None) => String::new(),
    }
}

/// All digits, with an exponent for small and large numbers.
pub fn exact(v: f64) -> String {
    let s = format!("{v:?}");
    s.strip_suffix(".0").map_or(s.clone(), str::to_string)
}

/// The changed values of a run as a deck takes them.
fn values(e: &Entry) -> String {
    let v: Vec<String> = (e.set.iter())
        .map(|(n, v)| format!("{n}={}", exact(*v)))
        .collect();
    if v.is_empty() {
        "the deck as written".into()
    } else {
        v.join(" ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_and_shares() {
        for (v, s) in [
            (0.0, "0"),
            (10.0, "10"),
            (-0.0123456, "-0.012346"),
            (12345.6, "12346"),
            (123456.0, "1.2346e5"),
            (4.7e-9, "4.7e-9"),
            (99999.6, "1e5"),
        ] {
            assert_eq!(short(v), s);
        }
        assert_eq!([exact(1.8e-9), exact(10200.0)], ["1.8e-9", "10200"]);
        for (v, s) in [
            (1.0, "100 %"),
            (0.971, "97.1 %"),
            (0.99999, "99.999000 %"),
            (0.0, "0 %"),
        ] {
            assert_eq!(share(v), s);
        }
    }
}

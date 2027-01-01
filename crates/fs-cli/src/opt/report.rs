//! The report of a study as text and as JSON, both from one [`Outcome`].

use std::fmt::Write as _;

use fs_analysis::json::{self, Obj};
use fs_analysis::opt::{Goal, Neighbour, Param, Reached, Score, Slopes, Stop, Want};

use super::input::{Input, Start, method_name};
use super::{Done, Outcome, Tolerance};
use crate::study::Part;

/// A value as in a deck: up to 8 digits and a suffix (`4.7k`, `3.3n`, `1.5Meg`).
pub fn value(v: f64) -> String {
    const SUFFIX: [(i32, &str); 9] = [
        (-15, "f"),
        (-12, "p"),
        (-9, "n"),
        (-6, "u"),
        (-3, "m"),
        (0, ""),
        (3, "k"),
        (6, "Meg"),
        (9, "G"),
    ];
    let (digits, e) = digits(v, 8);
    if v == 0.0 || !v.is_finite() {
        return format!("{v}");
    }
    let group = e.div_euclid(3) * 3;
    let Some((_, s)) = SUFFIX.iter().find(|(g, _)| *g == group) else {
        return format!("{:e}", short(v, 8));
    };
    let whole = (e - group) as usize + 1;
    let mut d = digits;
    while d.len() < whole {
        d.push('0');
    }
    let (a, b) = d.split_at(whole);
    let sign = if v < 0.0 { "-" } else { "" };
    let dot = if b.is_empty() { "" } else { "." };
    format!("{sign}{a}{dot}{b}{s}")
}

/// `v` rounded to `n` digits.
fn short(v: f64, n: usize) -> f64 {
    format!("{v:.*e}", n - 1).parse().unwrap_or(v)
}

/// The first `n` digits without trailing zeros, and the decimal exponent.
fn digits(v: f64, n: usize) -> (String, i32) {
    let s = format!("{:.*e}", n - 1, v.abs());
    let (m, e) = s.split_once('e').unwrap_or((&s, "0"));
    let d: String = m.chars().filter(char::is_ascii_digit).collect();
    let d = d.trim_end_matches('0');
    let d = if d.is_empty() { "0" } else { d };
    (d.to_string(), e.parse().unwrap_or(0))
}

/// A measured value with `n` digits, plain where that is readable.
fn plain(v: f64, n: usize) -> String {
    let r = short(v, n);
    if r == 0.0 || (1e-4..1e6).contains(&r.abs()) {
        format!("{r}")
    } else {
        format!("{r:e}")
    }
}

/// A measured value with 4 digits, more when it would look equal to a limit it is not equal to.
fn measured(v: f64, g: &Goal) -> String {
    let near = |n: usize| match g.want {
        Want::Limits { min, max, .. } => [min, max]
            .iter()
            .flatten()
            .any(|l| *l != v && short(v, n) == *l),
        _ => false,
    };
    let n = (4..17).find(|n| !near(*n)).unwrap_or(17);
    plain(v, n)
}

fn limit(g: &Goal) -> String {
    match g.want {
        Want::Minimize => "minimize".into(),
        Want::Maximize => "maximize".into(),
        Want::Limits { min, max, .. } => match (min, max) {
            (Some(a), Some(b)) => format!("{} to {}", plain(a, 8), plain(b, 8)),
            (Some(a), None) => format!(">= {}", plain(a, 8)),
            (None, Some(b)) => format!("<= {}", plain(b, 8)),
            (None, None) => String::new(),
        },
    }
}

fn unit(p: Part) -> &'static str {
    match p {
        Part::Phase => "phase in degrees",
        Part::Im => "imaginary part",
        Part::Mag => "magnitude",
        Part::Db | Part::Re => "",
    }
}

/// `one design`, `3 designs`.
fn count(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

/// The value of parameter `i` as a text: the part on a place, else the number.
fn shown(o: &Outcome, i: usize, v: f64) -> String {
    part(o, i, v).map_or_else(|| value(v), str::to_string)
}

fn part(o: &Outcome, i: usize, v: f64) -> Option<&str> {
    let x = o.input.places.place(&o.input.space.params()[i].name)?;
    x.list.get(v as usize).map(|p| p.text.as_str())
}

fn missed(goals: &[Goal], d: &Done) -> Vec<String> {
    (goals.iter().zip(&d.reached))
        .filter_map(|(g, r)| match (r.value, r.margin) {
            (Some(v), Some(m)) if m < 0.0 => Some(format!(
                "{} {} (limit {})",
                g.name,
                measured(v, g),
                limit(g)
            )),
            (None, _) => Some(format!("{} has no value", g.name)),
            (Some(_), _) if r.missing > 0 => {
                Some(format!("{} has no value at some conditions", g.name))
            }
            _ => None,
        })
        .collect()
}

fn why(o: &Outcome) -> String {
    match o.stop {
        None => "stopped by Ctrl-C; the same command goes on from here".into(),
        Some(Stop::AllCombinations) => "every combination was run".into(),
        Some(Stop::LimitsMet) => "stopped: all limits are met and there is nothing to minimize or \
                                  maximize"
            .into(),
        Some(Stop::NoBetter(n)) => format!("stopped: no better design in the last {n}"),
        Some(Stop::MaxDesigns) => format!("stopped: limit of {}", count(o.searched, "design")),
        Some(Stop::NoProgress) => "stopped: the search only repeats known designs".into(),
        Some(Stop::NoResult) => {
            "stopped: at least half of the designs were spread over the whole range".into()
        }
    }
}

/// How many designs of the search came from steps along slopes.
fn along_slopes(o: &Outcome) -> usize {
    match o.slopes {
        Slopes::No => 0,
        Slopes::All => o.searched,
        Slopes::Until(n) => n,
    }
}

fn way(o: &Outcome) -> String {
    let went = match o.slopes {
        Slopes::No => return String::new(),
        Slopes::All => "along slopes".into(),
        Slopes::Until(n) => format!("along slopes up to design {n}, then without them"),
    };
    format!("searched {went}; method = \"simplex\" never uses slopes\n")
}

fn headline(o: &Outcome) -> String {
    let goals = o.input.goals.goals();
    let mut effort = format!("{}, {}", count(o.searched, "design"), count(o.runs, "run"));
    if o.repeats > 0 {
        let _ = write!(effort, " ({} answered from earlier ones)", o.repeats);
    }
    let failed = o.failures.first().map_or(String::new(), |(m, n)| {
        format!(", most often ({n} of {}): {m}", o.designs.len())
    });
    let result = match o.best() {
        None => "NO RESULT".to_string(),
        Some(b) => match b.score.class {
            0 if goals.iter().all(|g| !g.is_limit()) => "FINISHED".into(),
            0 => "ALL LIMITS MET".to_string(),
            1 if o.none_meets() => "NO DESIGN MEETS ALL LIMITS".into(),
            1 => format!(
                "LIMITS NOT MET: closest design {}",
                missed(goals, b).join(", ")
            ),
            _ if b.reached.iter().all(|r| r.value.is_none()) => {
                format!(
                    "NO RESULT: all {} failed{failed}",
                    count(o.designs.len(), "design")
                )
            }
            _ => format!("NO RESULT: no design has a value for every goal{failed}"),
        },
    };
    let result = match &o.tolerance {
        Some(Tolerance::Done(r)) if r.met == Some(false) => {
            format!("{result}, TOLERANCE CHECK MISSED")
        }
        Some(Tolerance::Failed(_)) => format!("{result}, TOLERANCE CHECK FAILED"),
        _ => result,
    };
    // without a study file (Python) the deck gives the name
    let name = if o.name.is_empty() { &o.deck } else { &o.name };
    format!(
        "{name}: {result} after {effort}, {}. seed {}",
        why(o),
        o.seed
    )
}

/// Lines of columns, each as wide as its longest cell.
fn columns(out: &mut String, rows: &[Vec<String>]) {
    let n = rows.iter().map(Vec::len).max().unwrap_or(0);
    let width: Vec<usize> = (0..n)
        .map(|i| {
            (rows.iter().filter_map(|r| r.get(i)))
                .map(|c| c.chars().count())
                .max()
                .unwrap_or(0)
        })
        .collect();
    for r in rows {
        let mut line = String::from(" ");
        for (c, w) in r.iter().zip(&width) {
            let _ = write!(line, " {c}{} ", " ".repeat(w - c.chars().count()));
        }
        let _ = writeln!(out, "{}", line.trim_end());
    }
}

/// Parameters whose change moved no goal at all in the final check.
fn no_effect(o: &Outcome) -> Vec<&Param> {
    let (Some(b), Some(near)) = (o.best(), &o.neighbours) else {
        return vec![];
    };
    let bits = |d: &Done| -> Vec<Option<u64>> {
        d.reached
            .iter()
            .map(|r| r.value.map(f64::to_bits))
            .collect()
    };
    (o.input.space.params().iter().enumerate())
        .filter(|(i, _)| {
            let mut n = near.iter().filter(|n| n.param == *i).peekable();
            let as_best = |d: &Done| {
                bits(d) == bits(b) || o.searched_best.as_ref().is_some_and(|b| bits(d) == bits(b))
            };
            n.peek().is_some() && n.all(|n| as_best(&o.designs[n.design - 1]))
        })
        .map(|(_, p)| p)
        .collect()
}

/// `start 4.7k (deck)`.
fn start(o: &Outcome, i: usize) -> String {
    let from = match &o.input.starts[i] {
        // from Python there is no file
        Start::Study if o.name.is_empty() => "given",
        Start::Study => "study file",
        Start::Deck => "deck",
        Start::First => "first of the list",
        Start::Middle(_) => "middle of the range",
    };
    let v = o.input.space.params()[i].start_value();
    format!("start {} ({from})", shown(o, i, v))
}

fn warnings(o: &Outcome) -> Vec<String> {
    let mut w = o.warnings.clone();
    let mut middle = vec![];
    for (p, from) in o.input.space.params().iter().zip(&o.input.starts) {
        if let Some(v) = p.start_moved {
            let whose = match from {
                Start::Deck => "deck's",
                _ => "start",
            };
            w.push(format!(
                "{}: the {whose} value is not one of the allowed values, the search starts at {}",
                p.name,
                value(v)
            ));
        }
        if let Start::Middle(why) = from {
            middle.push(format!("{} ({why})", p.name));
        }
    }
    if !middle.is_empty() && o.stop != Some(Stop::AllCombinations) {
        w.push(format!(
            "the search starts at the middle of the range for {}; a start from a hand \
             calculation helps more than any setting",
            middle.join(", ")
        ));
    }
    for p in no_effect(o) {
        let what = match p.is_choice() {
            true => "no other part changes a goal; is it connected?",
            false => "one step up or down changes no goal; does the deck use it?",
        };
        w.push(format!("{}: {what}", p.name));
    }
    w
}

pub fn text(o: &Outcome) -> String {
    let mut s = headline(o);
    s.push('\n');
    s.push_str(&way(o));
    let goals = o.input.goals.goals();
    let params = o.input.space.params();
    let best = o.best().filter(|b| b.score.class < 2 && !o.none_meets());
    if let Some(b) = best {
        let edge = |i: usize| (o.edges.iter()).find(|e| e.0 == i).map(|e| e.1);
        let rows: Vec<Vec<String>> = (params.iter().enumerate())
            .map(|(i, p)| {
                vec![
                    p.name.clone(),
                    shown(o, i, b.values[i]),
                    start(o, i),
                    match edge(i) {
                        Some(true) => "upper end of its range".into(),
                        Some(false) => "lower end of its range".into(),
                        None => String::new(),
                    },
                ]
            })
            .collect();
        let _ = writeln!(s, "best design ({}):", o.best.unwrap_or(0));
        columns(&mut s, &rows);
        let mut rows = vec![vec![
            "goal".into(),
            "value".into(),
            "wanted".into(),
            "margin".into(),
        ]];
        let start = o.designs.first();
        for (i, (g, r)) in goals.iter().zip(&b.reached).enumerate() {
            let last = match r.margin {
                // a total can be just at its limit: 0 %, not -0 %
                Some(0.0) if g.name.starts_with("total.") => "0 %".into(),
                Some(m) => format!("{} %", plain(100.0 * m, 2)),
                None => match start.and_then(|d| d.reached[i].value) {
                    Some(v) => format!("(start design: {})", measured(v, g)),
                    None => "(start design: no value)".into(),
                },
            };
            let mut row = vec![
                g.name.clone(),
                r.value.map_or("-".into(), |v| measured(v, g)),
                limit(g),
                last,
            ];
            // a total has no measured part
            let note = [o.input.parts.get(i).map_or("", |p| unit(*p)), &b.at[i]];
            let note: Vec<&str> = note.into_iter().filter(|n| !n.is_empty()).collect();
            if !note.is_empty() {
                row.push(note.join(", "));
            }
            rows.push(row);
        }
        columns(&mut s, &rows);
        check(o, b, &mut s);
        for (i, up) in &o.edges {
            let (p, end) = (&params[*i], if *up { "upper" } else { "lower" });
            let _ = writeln!(
                s,
                "{} is at the {end} end of its range, {}: a wider range may give a better design.",
                p.name,
                value(b.values[*i])
            );
        }
    }
    if o.none_meets() {
        none_meets(o, &mut s);
    }
    let [over, dearer] = o.not_run;
    if over + dearer > 0 {
        let _ = writeln!(
            s,
            "designs that got no run: {over} over the limit of a total, {dearer} with a worse total \
             than a design that meets all limits"
        );
    }
    if o.best().is_none_or(|b| b.score.class == 2) {
        let rows = (params.iter().enumerate()).map(|(i, p)| vec![p.name.clone(), start(o, i)]);
        columns(&mut s, &rows.collect::<Vec<_>>());
        for (m, n) in o.failures.iter().take(5) {
            let _ = writeln!(s, "  {n} x {m}");
        }
    }
    for w in warnings(o) {
        let _ = writeln!(s, "WARNING: {w}");
    }
    for f in &o.files {
        let _ = writeln!(s, "waveforms of the best design: {}", f.display());
    }
    if o.proven() && best.is_some() {
        s.push_str("PROVEN: of all combinations of the lists none is better.\n");
    } else if best.is_some() {
        s.push_str("Best design found, not proven to be the best possible.\n");
    }
    tolerance(o, &mut s);
    s
}

/// How close each limit came by itself.
fn none_meets(o: &Outcome, s: &mut String) {
    let mut rows = vec![
        ["goal", "closest", "wanted", "margin"]
            .map(String::from)
            .to_vec(),
    ];
    for (i, g) in o.input.goals.goals().iter().enumerate() {
        let all = o.designs.iter().map(|d| &d.reached[i]);
        let closest = all
            .filter_map(|r| r.value.zip(r.margin))
            .max_by(|a, b| a.1.total_cmp(&b.1));
        if let Some((v, m)) = closest {
            let m = format!("{} %", plain(100.0 * m, 2));
            rows.push(vec![g.name.clone(), measured(v, g), limit(g), m]);
        }
    }
    s.push_str("each goal by itself, over all designs that were run:\n");
    columns(s, &rows);
    s.push_str(match o.proven() {
        true => "PROVEN: no combination of the lists meets all limits.\n",
        false => "This does not prove that there is none; a larger max_designs searches on.\n",
    });
}

/// The second part of the report: the tolerance check.
fn tolerance(o: &Outcome, s: &mut String) {
    let what = match &o.tolerance {
        None => return,
        Some(Tolerance::NotRun(why)) => {
            let _ = writeln!(s, "\nTolerance check not run: {why}");
            return;
        }
        Some(Tolerance::Failed(f)) => format!("FAILED: {}", f.message),
        Some(Tolerance::Done(r)) => match (r.met, r.culprit()) {
            (Some(true), _) => "passed".into(),
            (None, _) => "finished".into(),
            (_, None) => "MISSED".into(),
            (_, Some(c)) => format!(
                "MISSED. The goal missed most often is {}; {} contributes most to its spread{}",
                c.goal,
                c.part,
                c.share
                    .map_or(String::new(), |v| format!(" ({} %)", plain(100.0 * v, 2)))
            ),
        },
    };
    let _ = writeln!(
        s,
        "\nTolerance check of design {}: {what}",
        o.best.map_or("-".into(), |b| b.to_string())
    );
    if let Some(Tolerance::Done(r)) = &o.tolerance {
        s.push_str(&r.text());
    }
}

fn tolerance_json(o: &Outcome) -> String {
    let status = |s: &str| Obj::new().str("status", s);
    match &o.tolerance {
        None => "null".into(),
        Some(Tolerance::NotRun(why)) => status("not_run").str("reason", why).finish(),
        Some(Tolerance::Failed(f)) => status("failed").str("reason", &f.message).finish(),
        Some(Tolerance::Done(r)) => {
            let c = r.culprit();
            status(match r.met {
                Some(true) => "met",
                Some(false) => "missed",
                None => "finished",
            })
            .opt_str("goal", c.as_ref().map(|c| c.goal.as_str()))
            .opt_str("part", c.as_ref().map(|c| c.part.as_str()))
            .opt("share", c.as_ref().and_then(|c| c.share))
            .raw("report", r.json())
            .finish()
        }
    }
}

/// The neighbours of the best design.
fn check(o: &Outcome, b: &Done, s: &mut String) {
    let goals = o.input.goals.goals();
    let Some(near) = &o.neighbours else {
        if o.stop.is_some() {
            s.push_str(
                "The neighbours of this design were not checked: it was found in the final check \
                 and the limit of designs was reached. A larger max_designs goes on.\n",
            );
        }
        return;
    };
    let bad: Vec<_> = near.iter().filter(|n| n.score.class > 0).collect();
    if !o.input.places.places.is_empty() {
        return next_best(o, b, near, s);
    }
    let grid = o.input.space.params().iter().any(|p| p.levels().is_none());
    let what = match b.score.class {
        0 if goals.iter().any(Goal::is_limit) => {
            format!("{} of {} miss a limit", bad.len(), near.len())
        }
        0 if !bad.is_empty() => format!("{} of {} give no result", bad.len(), near.len()),
        0 => "each has a result".into(),
        _ => "none meets the limits".into(),
    };
    let better = if o.input.goals.limits_only() && b.score.class == 0 {
        ""
    } else {
        ", none is better"
    };
    let _ = writeln!(
        s,
        "One step up or down in each parameter{} ({}): {what}{better}",
        if grid {
            " (1 % of a continuous range)"
        } else {
            ""
        },
        count(near.len(), "design"),
    );
    if b.score.class == 0 {
        for n in bad {
            let p = &o.input.space.params()[n.param];
            let d = &o.designs[n.design - 1];
            let _ = writeln!(
                s,
                "  {} {}: {}",
                p.name,
                value(d.values[n.param]),
                missed(goals, d).join(", ")
            );
        }
    }
}

/// The final check of a study with places: per place what came closest of the other parts.
fn next_best(o: &Outcome, b: &Done, near: &[Neighbour], s: &mut String) {
    let goals = o.input.goals.goals();
    let objective = goals.iter().position(|g| !g.is_limit());
    let mut rows = vec![];
    for (i, p) in o.input.space.params().iter().enumerate() {
        let next = (near.iter().filter(|n| n.param == i)).min_by_key(|n| n.score);
        let row = match next.map(|n| (n, &o.designs[n.design - 1])) {
            None => vec!["-".into(), "every other one is ruled out by a total".into()],
            Some((n, d)) => {
                let how = match objective.filter(|_| n.score.class == 0) {
                    Some(k) => d.reached[k].value.map_or(String::new(), |v| {
                        format!("{} {}", goals[k].name, measured(v, &goals[k]))
                    }),
                    None if n.score.class == 0 => "meets all limits too".into(),
                    None => missed(goals, d).join(", "),
                };
                vec![shown(o, i, d.values[i]), how]
            }
        };
        rows.push([vec![p.name.clone()], row].concat());
    }
    let better = match b.score.class == 0 && o.input.goals.limits_only() {
        true => "",
        false => ", none is better",
    };
    let n = count(near.len(), "design");
    let _ = writeln!(
        s,
        "Every other part at every place, one at a time ({n}){better}. The closest:"
    );
    columns(s, &rows);
}

/// One line for a terminal.
pub fn progress(i: &Input, designs: usize, runs: u64, best: usize, s: Score) -> String {
    let state = match s.class {
        0 if i.goals.limits_only() => "all limits met".into(),
        0 => {
            let g = i.goals.goals().iter().find(|g| !g.is_limit());
            let sign = |g: &&Goal| if g.want == Want::Maximize { -1.0 } else { 1.0 };
            format!(
                "{} {}",
                g.map_or("", |g| &g.name),
                plain(g.as_ref().map_or(1.0, sign) * s.key, 4)
            )
        }
        1 => "a limit is missed".into(),
        _ => "no result yet".into(),
    };
    format!(
        "{}, {}, best design {best}: {state}",
        count(designs, "design"),
        count(runs as usize, "run")
    )
}

pub fn json(o: &Outcome) -> String {
    let goals = o.input.goals.goals();
    let params = o.input.space.params();
    let start = o.designs.first();
    let best = o.best().filter(|b| b.score.class < 2 && !o.none_meets());
    let result = match (o.stop, o.best().map(|b| b.score.class)) {
        (None, _) => "cancelled",
        (_, Some(0)) => "met",
        (_, Some(1)) => "missed",
        _ => "no_result",
    };
    let reason = match o.stop {
        None => "cancelled",
        Some(Stop::AllCombinations) => "all_combinations",
        Some(Stop::LimitsMet) => "limits_met",
        Some(Stop::NoBetter(_)) => "no_better",
        Some(Stop::MaxDesigns) => "max_designs",
        Some(Stop::NoProgress) => "no_progress",
        Some(Stop::NoResult) => "no_result",
    };
    let edge = |i: usize| match o.edges.iter().find(|e| e.0 == i) {
        Some((_, true)) => Some("upper"),
        Some(_) => Some("lower"),
        None => None,
    };
    let value_of = |d: Option<&Done>, i: usize| d.and_then(|d| d.reached[i].value);
    let ps = params.iter().enumerate().map(|(i, p)| {
        named(o, i, best.map(|b| b.values[i]))
            .raw("start", json_value(o, i, p.start_value()))
            .str(
                "start_from",
                match &o.input.starts[i] {
                    Start::Study => "study",
                    Start::Deck => "deck",
                    Start::First => "first",
                    Start::Middle(_) => "middle",
                },
            )
            .opt_str("at_end", edge(i).filter(|_| best.is_some()))
            .finish()
    });
    let gs = goals.iter().enumerate().map(|(i, g)| {
        let (want, min, max) = match g.want {
            Want::Limits { min, max, .. } => ("limits", min, max),
            Want::Minimize => ("minimize", None, None),
            Want::Maximize => ("maximize", None, None),
        };
        let r: Option<&Reached> = best.map(|b| &b.reached[i]);
        Obj::new()
            .str("name", &g.name)
            .str("want", want)
            .opt("min", min)
            .opt("max", max)
            .opt("value", r.and_then(|r| r.value))
            .opt("margin", r.and_then(|r| r.margin))
            .str("at", best.map_or("", |b| &b.at[i]))
            .opt("start_value", value_of(start, i))
            .finish()
    });
    let near = o.neighbours.as_ref().filter(|_| best.is_some()).map(|l| {
        json::arr(l.iter().map(|n| {
            let d = &o.designs[n.design - 1];
            named(o, n.param, Some(d.values[n.param]))
                .int("design", n.design)
                .bool("meets_limits", n.score.class == 0)
                .raw(
                    "goals",
                    json::arr(d.reached.iter().map(|r| json::opt(r.value))),
                )
                .finish()
        }))
    });
    let conditions = o.input.conditions.iter().map(|c| {
        (c.iter())
            .fold(Obj::new(), |j, (n, v)| j.num(n, *v))
            .finish()
    });
    let number = o.best.filter(|_| !o.none_meets());
    let head = Obj::new()
        .str("format", "fastspice-opt-1")
        .str("study", &o.name)
        .str("deck", &o.deck)
        .raw("seed", o.seed.to_string())
        .str("method", method_name(o.method))
        .int("designs_along_slopes", along_slopes(o))
        .str("result", result)
        .str("reason", reason)
        .int("designs", o.searched)
        .int("designs_with_check", o.designs.len())
        .int("runs", o.runs)
        .int("repeats", o.repeats)
        .raw("best", number.map_or("null".into(), |b| b.to_string()))
        .raw("params", json::arr(ps))
        .raw("goals", json::arr(gs))
        .raw("neighbours", near.unwrap_or_else(|| "null".into()))
        .raw("conditions", json::arr(conditions))
        .raw(
            "failures",
            json::arr(
                (o.failures.iter())
                    .map(|(m, n)| Obj::new().str("reason", m).int("designs", *n).finish()),
            ),
        )
        .raw(
            "warnings",
            json::arr(warnings(o).iter().map(|w| json::str(w))),
        )
        .raw("tolerance", tolerance_json(o));
    if o.input.places.places.is_empty() {
        return head.finish();
    }
    (head
        .int("over_a_total", o.not_run[0])
        .int("worse_total", o.not_run[1]))
    .bool("proven", o.proven())
    .finish()
}

/// `"name": ..., "value": ...` of parameter `i`.
fn named(o: &Outcome, i: usize, v: Option<f64>) -> Obj {
    let v = v.map_or("null".into(), |v| json_value(o, i, v));
    (Obj::new().str("name", &o.input.space.params()[i].name)).raw("value", v)
}

fn json_value(o: &Outcome, i: usize, v: f64) -> String {
    part(o, i, v).map_or_else(|| json::opt(Some(v)), json::str)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_as_in_a_deck() {
        for (v, s) in [
            (4.7e3, "4.7k"),
            (3.3e-9, "3.3n"),
            (100e-12, "100p"),
            (1.5e6, "1.5Meg"),
            (0.8137, "813.7m"),
            (2.0, "2"),
            (-12.0, "-12"),
            (0.0, "0"),
            (1.2345678e4, "12.345678k"),
            (999.999_999_9, "1k"),
            (1e13, "1e13"),
            (2.5e-18, "2.5e-18"),
        ] {
            assert_eq!(value(v), s);
        }
    }

    #[test]
    fn a_missed_limit_never_looks_met() {
        let g = |max| Goal {
            name: "x".into(),
            want: Want::Limits {
                min: None,
                max: Some(max),
                scale: None,
            },
            scale: max,
        };
        assert_eq!(measured(0.043_12, &g(0.05)), "0.04312");
        assert_eq!(measured(0.050_000_1, &g(0.05)), "0.0500001");
        assert_eq!(measured(0.05, &g(0.05)), "0.05");
        assert_eq!(measured(1.234_567e-7, &g(1.0)), "1.235e-7");
    }
}

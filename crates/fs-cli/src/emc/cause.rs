//! `fastspice emc PLAN.toml --explain dcin` for an immunity test: which part reacts first when the test
//! fails.
//!
//! * The lowest level that fails is run again beside the same board without the disturbance, and then
//!   with parts held back ([`super::hold`]). "First" is a result of runs, not of times: the part is
//!   needed, it still reacts when the others are held back, and they do not react when it is.
//! * A name needs every run that it rests on, each with two sizes of the shadow that agree. What is
//!   left open is said; a wrong name is worse than none.

use fs_analysis::json::{self, Obj};
use fs_front::vary::{Op, Override};

use super::explain::{Ask, Said};
use super::hold::{CHECK, Got, Look, SMALL, Twin, steady};
use super::html;
use super::judge::{Judged, Pass};
use super::peaks::Board;
use super::plan::Plane;
use super::report::{INCOMPLETE, eng};
use super::run::{self, Prepared, Run, share};
use super::tone::Way;
use crate::engine::{Caches, Mode};
use crate::study::{Columns, StudyOptions, many};
use crate::study_file::exit;
use crate::tol::run::Failure;
use fs_ir::SaveItem;

/// Parts that are held back one by one, at most.
const PARTS: usize = 12;
/// Two readings are the same when they differ by less than this part of the limit, or of the distance
/// to it.
const SAME: f64 = 0.02;
/// A part reacts when it departs from proportion by more than `.1` of what it does in the failing run,
/// and it does not below `.0`; in between nothing is said.
const REACTS: (f64, f64) = (0.1, 0.5);
/// Below this part of its change a part follows in proportion anyway.
const LEAST: f64 = 0.01;
/// A run may take this many times the Newton iterations of the first one.
const LONGER: u64 = 20;
/// ...and at least this many.
const ENOUGH: u64 = 300_000;

/// A run with parts held back.
#[derive(Clone, Debug)]
struct Seen {
    ok: bool,
    reading: f64,
    /// For every part of the circuit; `None`: neither clearly yes nor no, or it is held.
    reacts: Vec<Option<bool>>,
}

/// A part that departs from proportion in the failing run, and the run in which it alone is held back.
struct Row {
    part: usize,
    /// Per current or output its largest departure; 0 for what is too small to count.
    size: Vec<f64>,
    /// Largest part of a change.
    share: f64,
    /// Seconds after the start of the disturbance.
    at: f64,
    text: String,
    held: Result<Seen, String>,
}

pub(super) struct Case<'a> {
    pub p: &'a Prepared,
    pub run: &'a Run,
    pub pass: &'a Pass,
    /// The lowest (`true`) or highest value is shown; `None`: the number of the criterion.
    low: Option<bool>,
    limit: f64,
    /// What is read, with its unit.
    name: (String, &'static str),
    pub twin: Twin,
    /// Values of the run and of the board without the disturbance.
    pub set: [Vec<Override>; 2],
    pub start: f64,
    /// From when on a value counts.
    from: f64,
    pub spec: fs_spec::SpecVersion,
    pub caches: Caches,
    /// Per part how much its voltages change; `None`: it has no shadow.
    change: Vec<Option<f64>>,
    /// [`Row::size`] of every part.
    size: Vec<Option<Vec<f64>>>,
    most: u64,
    /// What the criterion reads.
    saves: Vec<SaveItem>,
}

impl Case<'_> {
    /// The verdict of a run with the reading. `waves`: of the run and of the board without the
    /// disturbance; `still`: the verdict of that one; `open`: [`Got::open`].
    pub fn judge(
        &self,
        waves: [(&[f64], Columns<'_>); 2],
        still: bool,
        open: Option<&String>,
    ) -> Result<(bool, f64), String> {
        let quiet = self.run.reference();
        let k = usize::from(still);
        let run = if still { &quiet } else { self.run };
        let waves = [k, 1].map(|k| (&self.set[k][..], waves[k].0, waves[k].1));
        let j = self.p.judged_waves(self.pass, run, waves, open)?;
        Ok((j.ok, self.reading(waves[0].1, waves[0].2, &j)?))
    }

    fn beside(&self, g: &Got, still: bool) -> Result<(bool, f64), String> {
        let [board, twin] = [0, 1].map(|k| move |n: &str| g.column(n).map(|c| c[k].to_vec()));
        self.judge([(&g.t, &board), (&g.t, &twin)], still, g.open.as_ref())
    }

    fn reading(&self, t: &[f64], col: Columns<'_>, j: &Judged) -> Result<f64, String> {
        let Some(low) = self.low else {
            return Ok(j.value);
        };
        let y = self.pass.signal.values(t.len(), col)?;
        let y = y[t.partition_point(|t| *t < self.from)..].iter().copied();
        let worst = if low { fs_spec::fmin } else { fs_spec::fmax };
        y.reduce(worst).ok_or("no value".into())
    }

    /// The reading with its name.
    pub fn value(&self, v: f64) -> String {
        format!(
            "{} {}",
            self.name.0,
            number(v, self.name.1, self.limit.abs())
        )
    }

    fn same(&self, a: f64, b: f64) -> bool {
        let size = fs_spec::fmax(self.limit.abs(), (a - self.limit).abs());
        (a - b).abs() <= SAME * size
    }

    /// `held`: parts of the circuit. With shadows that move by at most `small`.
    fn once(&self, held: &[usize], small: f64) -> Result<Got, String> {
        let share = |c: &Option<f64>| c.map(|c| fs_spec::fmin(small / c, 0.1));
        let share: Vec<Option<f64>> = self.change.iter().map(share).collect();
        let held: Vec<bool> = (0..share.len()).map(|k| held.contains(&k)).collect();
        let with = (Mode::Run, self.spec, &self.caches);
        self.twin.run((&share, &held), &self.saves, with, self.most)
    }

    /// Per current or output of a part its largest departure from proportion, with the time of it.
    fn departure(&self, g: &Got, l: &Look<Vec<f64>>) -> (f64, usize) {
        let first = g.t.partition_point(|t| *t < self.start);
        let line = l.linear.as_deref().unwrap_or(&l.board);
        (first..g.t.len())
            .map(|i| ((l.board[i] - line[i]).abs(), i))
            .fold((0.0, first), |a, b| if b.0 > a.0 { b } else { a })
    }

    /// With `held` held back. `Err`: the run did not end, or the two sizes of the shadows disagree.
    fn hold(&self, held: &[usize]) -> Result<Seen, String> {
        let one = |small: f64| {
            let g = self.once(held, small)?;
            let (ok, reading) = self.beside(&g, false)?;
            let reacts = |(k, size): (usize, &Option<Vec<f64>>)| {
                let size = size.as_ref().filter(|_| !held.contains(&k))?;
                let part = (g.looks(k).iter().zip(size).filter(|x| *x.1 > 0.0))
                    .map(|(l, size)| self.departure(&g, l).0 / size)
                    .fold(0.0, fs_spec::fmax);
                match part {
                    p if p < REACTS.0 => Some(false),
                    p if p > REACTS.1 => Some(true),
                    _ => None,
                }
            };
            let reacts = self.size.iter().enumerate().map(reacts).collect();
            Ok::<_, String>(Seen {
                ok,
                reading,
                reacts,
            })
        };
        let (mut a, b) = (one(SMALL)?, one(CHECK)?);
        if a.ok != b.ok || !self.same(a.reading, b.reading) {
            return Err("it rests too close to where it reacts".into());
        }
        (a.reacts.iter_mut().zip(b.reacts)).for_each(|(a, b)| {
            if *a != b {
                *a = None;
            }
        });
        Ok(a)
    }

    /// What a part does in the failing run `g`; `None`: it follows in proportion.
    fn part(&self, g: &Got, k: usize) -> Option<Row> {
        let looks = g.looks(k);
        let first = g.t.partition_point(|t| *t < self.start);
        let of = |l: &Look<Vec<f64>>| {
            let (size, i) = self.departure(g, l);
            let line = l.linear.as_deref().unwrap_or(&l.board);
            let change =
                fs_spec::fmax(apart(&l.board, &l.twin, first), apart(line, &l.twin, first));
            let counts = size > LEAST * change && change > 1e-4 * top(&l.twin[first..]);
            match counts {
                true => (size / change, size, i),
                false => (0.0, 0.0, i),
            }
        };
        let all: Vec<(f64, f64, usize)> = looks.iter().map(of).collect();
        let best = (0..all.len()).reduce(|a, b| if all[b].0 > all[a].0 { b } else { a })?;
        let ((share, size, i), l) = (all[best], &looks[best]);
        let line = l.linear.as_ref()?;
        let begins = (first..g.t.len()).find(|&i| (l.board[i] - line[i]).abs() > 0.1 * size)?;
        let [from, to] = [l.twin[i], l.board[i]];
        let mut what = ("its output".to_string(), [from, to], "V");
        if let Some(n) = l.pin {
            let name = self.twin.node(n);
            what = (format!("the current into it at {name}"), what.1, "A");
            // an output without a load
            if fs_spec::fmax(from.abs(), to.abs()) < 1e-3 * size {
                let [b, q] = g.node(n)?;
                what = (format!("the voltage at {name}"), [q[i], b[i]], "V");
            }
        }
        let (what, [from, to], unit) = what;
        let value = |v: f64| number(v, unit, fs_spec::fmax(from.abs(), to.abs()));
        (share > 0.0).then(|| Row {
            part: k,
            size: all.iter().map(|a| a.1).collect(),
            share,
            at: g.t[begins] - self.start,
            text: match (value(from), value(to)) {
                (a, b) if a == b => "it does not follow in proportion".into(),
                (a, b) => format!("{what} goes from {a} to {b}"),
            },
            held: Err(String::new()),
        })
    }

    /// Whether part `k` rests without the disturbance; `None`: the disturbance does not reach it.
    fn rests(&self, g: &Got, k: usize) -> Option<bool> {
        let first = g.t.partition_point(|t| *t < self.start);
        let after = |y: &[f64]| y[first..].to_vec();
        let of = |l: &Look<Vec<f64>>| (l.pin, after(&l.twin), apart(&l.board, &l.twin, first));
        let looks: Vec<_> = g.looks(k).iter().map(of).collect();
        // (an output without a load has no current, but a voltage)
        let still = looks.iter().all(|l| l.2 <= 1e-6 * top(&l.1));
        if still && g.change(&self.twin.parts[k], self.start) <= 1e-6 {
            return None;
        }
        let v: Vec<(u32, Vec<f64>)> = (self.twin.parts[k].inputs().into_iter())
            .filter_map(|n| Some((n, after(g.node(n)?[1]))))
            .collect();
        Some(steady(&g.t[first..], &v, &looks))
    }
}

fn top(y: &[f64]) -> f64 {
    y.iter().fold(0.0, |s, y| fs_spec::fmax(s, y.abs()))
}

fn apart(a: &[f64], b: &[f64], first: usize) -> f64 {
    let d = a[first..].iter().zip(&b[first..]);
    d.map(|(a, b)| (a - b).abs()).fold(0.0, fs_spec::fmax)
}

/// Four digits; what is nothing beside `size` is 0.
pub(super) fn number(v: f64, unit: &str, size: f64) -> String {
    match v.abs() < 1e-5 * size {
        true => format!("0 {unit}"),
        false => eng(format!("{v:.3e}").parse().unwrap_or(v), unit),
    }
}

/// The parts that start it, what each of them is called, and what is said about them. `Err`: why nobody
/// knows.
type Cause = Result<(Vec<usize>, &'static str, &'static str), String>;

/// `needed`: the parts without which the test passes, each with the run in which it is held back.
fn first(needed: &[(usize, &Seen)]) -> Cause {
    // whether `a` reacts only when `b` does
    let after = |a: usize, b: &Seen| b.reacts[a].map(|r| !r);
    let mut roots = Vec::new();
    for &(a, own) in needed {
        let mut root = true;
        for &(b, seen) in needed.iter().filter(|x| x.0 != a) {
            let (Some(x), Some(y)) = (after(a, seen), after(b, own)) else {
                return Err("it is not clear which of them reacts to the other".into());
            };
            root &= !x || y;
        }
        if root {
            roots.push((a, own));
        }
    }
    let names: Vec<usize> = roots.iter().map(|r| r.0).collect();
    let pairs = || {
        (roots.iter().enumerate())
            .flat_map(|(i, a)| roots[i + 1..].iter().map(|b| after(b.0, a.1) == Some(true)))
    };
    match names[..] {
        [] => Err("they react to each other in a ring".into()),
        [_] => Ok((names, "reacts first", "reacts first")),
        _ if pairs().all(|x| x) => Ok((names, "needed", "react only together")),
        _ if !pairs().any(|x| x) => Ok((names, "needed", "have to react, one is not enough")),
        _ => Err("some of them react only together".into()),
    }
}

/// Why parts were not judged, and which.
type Left = Vec<(&'static str, Vec<String>)>;

fn leave(left: &mut Left, why: &'static str, name: &str) {
    match left.iter_mut().find(|l| l.0 == why) {
        Some(l) => l.1.push(name.into()),
        None => left.push((why, vec![name.into()])),
    }
}

/// The lowest level that fails, at its worst place.
fn failing<'a>(
    p: &'a Prepared,
    done: &'a run::Done,
    units: &[usize],
    at: Option<f64>,
) -> Option<(&'a Run, &'a Pass, Judged)> {
    let near = |v: f64| at.is_none_or(|a| (v - a).abs() <= 1e-6 * a);
    let share = |j: &Judged| j.value / if j.limit > 0.0 { j.limit } else { 1.0 };
    (done.results.of(units).into_iter())
        // (it may have been made longer)
        .filter_map(|(_, e)| Some(&done.results.number_of(e.run)?.0))
        .filter(|r| r.level > 0.0 && (near(r.level) || r.freq.is_some_and(near)))
        .flat_map(|r| p.units[r.unit].passes.iter().map(move |pass| (r, pass)))
        .filter_map(|(r, pass)| Some((r, pass, p.judged(pass, r, &done.results).ok()?)))
        .filter(|x| !x.2.ok)
        .min_by(|a, b| {
            let level = a.0.level.total_cmp(&b.0.level);
            level.then(share(&b.2).total_cmp(&share(&a.2)))
        })
}

/// Why the test of `units` fails. `at`: this level or frequency.
pub fn explain(
    p: &Prepared,
    so: &StudyOptions,
    ask: &Ask,
    units: &[usize],
    say: &mut dyn FnMut(&str),
) -> Result<Said, Failure> {
    let usage = |m: String| Failure::new(exit::USAGE, m);
    let none = |m: String| Failure::new(INCOMPLETE, format!("no answer: {m}"));
    if cfg!(target_family = "wasm") {
        // a run that does not end could not be stopped there
        let m = "--explain of an immunity test needs the fastspice program; the module for browsers cannot do it";
        return Err(usage(m.into()));
    }
    let done = run::run(p, so, None, None)?;
    if let Some(b) = &done.broken {
        return Err(Failure::new(exit::NO_RESULT, b.text.clone()));
    }
    let nothing = "nothing to explain: no run of this test fails";
    let (r, pass, j) =
        failing(p, &done, units, ask.freq).ok_or_else(|| Failure::new(exit::NO_RESULT, nothing))?;
    let u = &p.units[r.unit];

    // the plan's own run, for the reading; a tone in .tran, as a twin needs it
    let (mut run, tone) = (r.clone(), u.way.is_some());
    if u.way.is_some_and(|w| w.is_hb()) {
        let other = p.other(r.unit, Way::Steady);
        run.unit = other.ok_or_else(|| none("this tone does not run in .tran".into()))?;
        run.order = None;
    }
    let (r, u) = (&run, &p.units[run.unit]);
    let names = pass.signal.columns();
    let (t, cols) = run::waves(p, so, r, &names)?;
    let col = |n: &str| cols.iter().find(|c| c.0 == n).map(|c| c.1.clone());
    // (a settled state begins at 0)
    let start = if tone { 0.0 } else { u.start(r) };
    let l = &pass.limits;
    let from = l.after.map_or(start, |a| start + u.setup.length + a);
    let mut opts = so.opts.clone();
    opts.swaps.text = Some(u.made.text.clone().into());
    opts.smooth_all = p.plan.plane == Some(Plane::Deck);
    let mut b = Board::open(&p.plan.deck_path(), &opts).map_err(usage)?;
    let set = p.overrides(r);
    let mut quiet = set.clone();
    for o in quiet.iter_mut().filter(|o| o.target == "emc_level") {
        o.op = Op::Set(0.0);
    }
    let (board, still) = (b.with(&set).map_err(none)?, b.with(&quiet).map_err(none)?);
    let twin = Twin::new(board, &still).map_err(none)?;
    let mut c = Case {
        p,
        run: r,
        pass,
        low: None,
        limit: j.limit,
        name: (format!("{} of {}", j.what, pass.signal.text), j.unit),
        saves: names.iter().filter_map(|n| twin.save(n)).collect(),
        change: vec![None; twin.parts.len()],
        size: vec![None; twin.parts.len()],
        twin,
        set: [set, quiet],
        start,
        from,
        spec: opts.spec,
        caches: Caches::default(),
        most: u64::MAX,
    };
    if j.unit == "s" {
        let y = pass.signal.values(t.len(), &col).map_err(none)?;
        let y = &y[t.partition_point(|t| *t < from)..];
        let below = l.min.map(|m| m - y.iter().copied().fold(m, fs_spec::fmin));
        let above = l.max.map(|m| y.iter().copied().fold(m, fs_spec::fmax) - m);
        let low = below >= above;
        c.low = Some(low);
        c.name = (pass.signal.text.clone(), pass.signal.unit());
        c.limit = if low { l.min } else { l.max }.unwrap_or(j.limit);
    }
    let reading = c.reading(&t, &col, &j).map_err(none)?;
    let does = c
        .low
        .map_or(" ", |low| if low { " falls to " } else { " rises to " });
    let mut head = format!(
        "{}: {} fails, {} (limit {})",
        p.words(r),
        pass.name,
        c.value(reading).replacen(' ', does, 1),
        eng(c.limit, c.name.1)
    );
    if let Some(t) = j.at.filter(|t| !tone && *t > start) {
        head += &format!(", {} after the start", number(t - start, "s", 0.0));
    }

    // the same with the board without the disturbance beside it
    let begin = std::time::Instant::now();
    let g = c.once(&[], SMALL).map_err(none)?;
    let (ok, again) = c.beside(&g, false).map_err(none)?;
    if !c.beside(&g, true).map_err(none)?.0 {
        let m = "with tighter tolerances the board fails without the disturbance too";
        return Err(none(m.into()));
    }
    // (it may break another limit)
    if ok || (again > c.limit) != (reading > c.limit) {
        let m = "the failure is not there with tighter tolerances";
        return Err(none(format!("{m} ({})", c.value(again))));
    }
    c.most = (LONGER * g.steps).max(ENOUGH);
    let (mut left, mut calm): (Left, Vec<String>) = Default::default();
    for (k, part) in c.twin.parts.iter().enumerate() {
        match (part.cannot, c.rests(&g, k)) {
            (Some(why), _) => leave(&mut left, why, &part.name),
            (_, None) => calm.push(part.name.clone()),
            (_, Some(false)) => leave(&mut left, "switches by itself", &part.name),
            (_, Some(true)) => c.change[k] = Some(g.change(part, start)),
        }
    }
    let judged: Vec<usize> = (0..c.change.len())
        .filter(|k| c.change[*k].is_some())
        .collect();
    let g = c.once(&[], SMALL).map_err(none)?;
    let mut rows: Vec<Row> = judged.iter().filter_map(|k| c.part(&g, *k)).collect();
    rows.sort_by(|a, b| b.share.total_cmp(&a.share));
    for r in &rows {
        c.size[r.part] = Some(r.size.clone());
    }
    let name = |k: usize| &*c.twin.parts[k].name;
    for r in rows.iter().skip(PARTS) {
        leave(&mut left, "not looked at", name(r.part));
    }
    let n = rows.len().min(PARTS);
    say(&format!(
        "runs that follow, each with parts held back: {} to {}, about {:.0} s each",
        2 * n + 2,
        4 * n + 2,
        begin.elapsed().as_secs_f64().ceil()
    ));
    let one = |held: Vec<Vec<usize>>| {
        many::each(held.len(), share(so, None), |i| {
            Ok::<_, Failure>(c.hold(&held[i]))
        })
    };
    let whole = c.hold(&judged);
    let alone = one(rows.iter().take(n).map(|r| vec![r.part]).collect())?;
    for (r, h) in rows.iter_mut().zip(alone) {
        if h.is_err() {
            leave(&mut left, "undecided", name(r.part));
        }
        r.held = h;
    }
    let needed: Vec<(usize, &Seen)> = (rows.iter())
        .filter_map(|r| Some((r.part, r.held.as_ref().ok().filter(|s| s.ok)?)))
        .collect();
    // without a run of its own nobody knows whether it comes before
    let early = (rows.iter().filter(|r| r.held.is_err()).map(|r| r.part))
        .find(|k| needed.iter().any(|n| n.1.reacts[*k] != Some(false)));
    let fails = "with all of them held back it fails as well";
    let cause: Cause = match (&whole, needed.is_empty(), early) {
        (_, false, Some(k)) => Err(format!("{} may react before", name(k))),
        (_, false, None) => first(&needed),
        _ if judged.is_empty() && !left.is_empty() => Err("no part could be judged".into()),
        (Err(m), ..) => Err(format!("all held back: {m}")),
        (Ok(s), ..) if !s.ok && left.is_empty() => Ok((Vec::new(), "", "no part has to react:")),
        (Ok(s), ..) if !s.ok => Err(format!("{fails}, and there are parts that were not judged")),
        _ => {
            // each of them free alone, the others held back
            let but = |r: &Row| judged.iter().copied().filter(|j| *j != r.part).collect();
            let free = one(rows.iter().take(n).map(but).collect())?;
            let enough: Vec<usize> = (rows.iter().zip(&free))
                .filter(|(_, h)| h.as_ref().is_ok_and(|s| !s.ok))
                .map(|x| x.0.part)
                .collect();
            match enough.len() {
                0 | 1 => Err("no single part, held back, makes it pass".into()),
                _ => Ok((enough, "enough alone", "react, each alone is enough")),
            }
        }
    };
    let (group, word, answer) = match &cause {
        Err(m) => (&[][..], "", format!("not found: {m}")),
        Ok((l, word, says)) if l.is_empty() => {
            let to = &pass.signal.text;
            let text = format!("{says} {fails}; the disturbance gets to {to} over the way below");
            (&l[..], *word, text)
        }
        Ok((l, word, says)) => {
            let names: Vec<&str> = l.iter().map(|k| name(*k)).collect();
            (&l[..], *word, format!("{} {says}", names.join(" and ")))
        }
    };

    // every statement once, for all forms
    let mut lines = vec![answer.clone()];
    if !c.same(reading, again) {
        // such as a tone that settles so slowly that its state was computed in the plan's run
        let v = c.value(again);
        lines.push(format!(
            "beside the board at rest: {v}, still fails; compare \"held back\" with this"
        ));
    }
    let (now, later): (Vec<&Row>, Vec<&Row>) =
        rows.iter().take(n).partition(|r| group.contains(&r.part));
    for r in now.iter().chain(&later) {
        let worse = |v: f64| (v - c.limit).abs() > (again - c.limit).abs() && !c.same(v, again);
        let follows =
            |n: &(usize, &Seen)| group.contains(&n.0) && n.1.reacts[r.part] == Some(false);
        let role = match &r.held {
            _ if group.contains(&r.part) => word,
            Err(_) => "undecided",
            Ok(s) if !s.ok && worse(s.reading) => "protects",
            _ if needed.iter().any(follows) => "follows",
            Ok(s) => ["also reacts", "needed"][usize::from(s.ok)],
        };
        let held = match &r.held {
            Ok(s) if s.ok => c.value(s.reading) + ", passes",
            Ok(s) => c.value(s.reading) + ", still fails",
            Err(m) => m.clone(),
        };
        let at = if tone {
            String::new()
        } else {
            format!(" at {}", number(r.at, "s", 0.0))
        };
        let name = name(r.part);
        lines.push(format!("{role:<14}{name}{at}: {}", r.text));
        lines.push(format!("{:<14}held back: {held}", ""));
    }
    let judged = judged
        .iter()
        .map(|k| name(*k))
        .filter(|n| !left.iter().any(|l| l.1.iter().any(|x| x == n)));
    let judged: Vec<&str> = judged.collect();
    if left.is_empty() {
        lines.push("not judged: none".into());
    }
    lines.extend((left.iter()).map(|(why, l)| format!("not judged, {why}: {}", l.join(", "))));
    for (what, l) in [
        ("judged", judged.join(", ")),
        ("not reached by the disturbance", calm.join(", ")),
    ] {
        if !l.is_empty() {
            lines.push(format!("{what}: {l}"));
        }
    }
    let earliest = now.iter().min_by(|a, b| a.at.total_cmp(&b.at));
    let own = c.saves.iter().filter_map(|s| match s {
        SaveItem::V(n) => Some(*n),
        _ => None,
    });
    let (nodes, until) = match earliest {
        Some(r) => (c.twin.parts[r.part].inputs(), Some(start + r.at)),
        None => (own.collect(), j.at),
    };
    let until = until.filter(|_| !tone).unwrap_or(f64::INFINITY);
    let way = super::way::lines(&c, so, ask, &b.catalog, (&nodes, until))?;
    lines.extend(way);
    lines.push("holds for the circuit as modelled".into());
    let mut page = html::start(&head);
    html::list(&mut page, "Why it fails", &lines);
    let strs = |l: &mut dyn Iterator<Item = &str>| json::arr(l.map(json::str));
    let json = (Obj::new().str("failure", &head).str("cause", &answer))
        .raw("parts", strs(&mut group.iter().map(|k| name(*k))))
        .num("reading", reading)
        .num("limit", c.limit)
        .raw("lines", strs(&mut lines.iter().map(|l| &**l)));
    Ok(Said {
        text: format!("{head}\n{}\n", lines.join("\n")),
        json: json.finish(),
        page: page + "</body></html>\n",
        code: if cause.is_err() { INCOMPLETE } else { 0 },
    })
}

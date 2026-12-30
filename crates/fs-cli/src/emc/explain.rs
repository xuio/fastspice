//! `fastspice emc PLAN.toml --explain dcin@1.2meg`: which source makes an emission peak, over which
//! parts it gets to the receiver, and which part value moves it.
//!
//! * The run of the test is done once with the currents of all parts that are not linear;
//!   [`super::network`] takes the peak apart. The pieces have to add up to the reading within
//!   [`LIMIT_DB`], else there is a reason in place of an answer.
//! * What a part value does is not calculated: the run is repeated with it 10 % larger. A part that
//!   shapes the edge of a switch would else read 0.0 dB.
//!
//! No answer: several lines of the spectrum in the bandwidth of the receiver, and noise that goes
//! through a diode that conducts for a part of the time ([`noisepath::passed_on`]).

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::sync::Arc;
use std::time::Instant;

use fs_analysis::json::{self, Obj};
use fs_analysis::noisepath::{self, LIMIT_DB, Phasor, Window};
use fs_analysis::noisewhen::{Is, reason};
use fs_emi::dbu_of_peak;
use fs_front::vary::{Catalog, Op, Override};

use super::html::{esc, list, start};
use super::judge::Signal;
use super::network::{Circuitry, Network, Noise, title};
use super::peaks::{Board, Form};
use super::report::{INCOMPLETE, eng};
use super::run::{Prepared, Read, Run, Unit, columns, ours, read_run, share};
use super::tests::{OwnReader, Reader, Spot};
use crate::study::{Study, StudyOptions, many};
use crate::study_file::{exit, number_text};
use crate::tol::run::Failure;

/// A part of the list becomes this much larger.
const MORE: f64 = 1.1;
/// Parts that are run again when nobody names them.
const PARTS: usize = 12;
/// Periods the peak is taken from, at most.
const PERIODS: usize = 10;
/// Sources with a way, and sources that are shown.
const WAYS: usize = 4;
const SHOWN: usize = 8;
/// A part holds a source back when it would be this much larger without the part (10 dB).
const BACK: f64 = 3.162;

/// `--explain PORT[@FREQ]`.
#[derive(Clone, Debug, PartialEq)]
pub struct Ask {
    pub port: String,
    pub freq: Option<f64>,
    /// `--parts`: these; empty: none. `None`: the program chooses.
    pub parts: Option<Vec<String>>,
}

impl Ask {
    pub fn parse(s: &str, parts: Option<Vec<String>>) -> Result<Ask, String> {
        let (port, freq) = match s.rsplit_once('@') {
            None => (s, None),
            Some((p, f)) => {
                let v = number_text(f).filter(|v| *v > 0.0);
                let v = v.ok_or_else(|| format!("--explain {s}: {f} is no frequency or level"))?;
                (p, Some(v))
            }
        };
        if port.trim().is_empty() {
            return Err(format!("--explain {s}: write it as PORT@FREQ"));
        }
        let port = port.trim().into();
        Ok(Ask { port, freq, parts })
    }
}

/// A source as it is shown.
#[derive(Clone, Debug)]
struct Row {
    name: String,
    share: f64,
    without_db: f64,
    /// Alone (dB of the unit).
    level: f64,
    mode: Option<&'static str>,
    way: Vec<String>,
    back: Vec<String>,
}

/// What the peak is made of.
#[derive(Clone, Debug)]
struct Pieces {
    /// Level of the sum, and how far it is from the recorded line.
    sum: f64,
    error_db: f64,
    rows: Vec<Row>,
    /// Sources that are not shown, and their share.
    left: (usize, f64),
    /// What in time makes the peak: as text and as data.
    time: Option<(String, String)>,
    /// No way was looked for.
    large: bool,
    /// Parts to run again, the closest first: as shown, and as the deck has them.
    parts: Vec<(String, String)>,
}

/// The answer, or why there is none.
#[derive(Clone, Debug)]
struct Answer {
    port: String,
    test: String,
    at: Vec<(String, String)>,
    spot: Spot,
    pieces: Result<Pieces, String>,
    /// Change of the reading (dB) for every part that was run again.
    parts: Vec<(String, Result<f64, String>)>,
}

/// The answer in every form.
pub struct Said {
    pub text: String,
    pub json: String,
    /// A page without any other file.
    pub page: String,
    pub code: i32,
}

/// The run that is explained.
pub(super) struct Case<'a> {
    pub run: &'a Run,
    reader: Arc<dyn OwnReader>,
    study: Study,
    catalog: Catalog,
    pub circuit: Circuitry,
    pub spot: Spot,
    pub waves: Read,
    seconds: f64,
}

/// The reading of a run with the values `set`, and its waves with the columns `more`.
fn reading(
    study: &Study,
    reader: &dyn OwnReader,
    set: Vec<Override>,
    more: &[String],
    (near, line): (Option<f64>, Option<&str>),
) -> Result<(Spot, Read), String> {
    let w = read_run(study, reader, set, more)?;
    Ok((reader.spot(&w.t, &w.y, near, line)?, w))
}

impl<'a> Case<'a> {
    fn new(
        p: &Prepared,
        so: &StudyOptions,
        run: &'a Run,
        near: Option<f64>,
        also: &[String],
    ) -> Result<Case<'a>, Failure> {
        let u = &p.units[run.unit];
        let Reader::Own(reader) = &u.setup.reader else {
            return Err(Failure::new(exit::INTERNAL, "a test without a reading"));
        };
        let bad = |m: String| Failure::new(exit::USAGE, m);
        let mut opts = so.opts.clone();
        opts.swaps.text = Some(u.made.text.clone().into());
        let mut b = Board::open(&p.plan.deck_path(), &opts).map_err(bad)?;
        let circuit = Circuitry::new(b.with(&p.overrides(run)).map_err(bad)?);
        let more = [&circuit.columns(), also].concat();
        let study = p.study_saving(run.unit, so, &columns(&**reader, &more).map_err(bad)?)?;
        let start = Instant::now();
        let (spot, waves) = reading(&study, &**reader, p.overrides(run), &more, (near, None))
            .map_err(|m| Failure::new(INCOMPLETE, format!("no reading at this port: {m}")))?;
        Ok(Case {
            run,
            reader: reader.clone(),
            study,
            catalog: b.catalog,
            circuit,
            spot,
            waves,
            seconds: start.elapsed().as_secs_f64(),
        })
    }
}

/// How a part is called: `None` for the test network.
pub(super) fn label(p: &Prepared, name: &str) -> Option<String> {
    let name = name.split('#').next().unwrap_or(name);
    if let Some(k) = name.strip_prefix("cemc_stray") {
        let s = k.parse().ok().and_then(|k: usize| p.plan.strays.get(k));
        return s.map(|s| format!("stray {}", s.0));
    }
    match name {
        "cemc_plane" | "remc_plane" | "vemc_plane" => Some("plane".into()),
        n if ours(n) => None,
        n => Some(title(n)),
    }
}

/// Whether `n` is a resistor, capacitor, coil or coupling whose value can be changed.
pub(super) fn has_value(catalog: &Catalog, n: &str) -> bool {
    let own = n.rsplit('.').next().unwrap_or(n);
    own.starts_with(['r', 'c', 'l', 'k']) && catalog.resolve(&[larger(n)]).is_ok()
}

fn larger(n: &str) -> Override {
    Override {
        target: n.into(),
        op: Op::Scale(MORE),
    }
}

/// Takes the peak apart, or says why not.
fn pieces(
    p: &Prepared,
    so: &StudyOptions,
    spot: &Spot,
    (catalog, circuit): (&Catalog, Circuitry),
    waves: &Read,
) -> Result<Pieces, String> {
    if let Some(b) = spot.several {
        return Err(format!(
            "the receiver takes in more than one line of the spectrum here (they are {} apart, its \
             bandwidth is {}), and which source makes which part of such a reading is not sure. \
             --parts C1,L2 runs the test again with other values",
            eng(1.0 / spot.period, "Hz"),
            eng(b, "Hz")
        ));
    }
    let last = |n| Window::last(&waves.t, spot.period, n);
    let w = (2..=PERIODS).rev().find_map(last);
    let w = w.ok_or("the run is shorter than two periods")?;
    let signal = Signal::parse(&spot.signal)?;
    let col = |n: &str| (waves.cols.iter().find(|c| c.0 == n)).map(|c| c.1.clone());
    let line = w.line(&signal.values(waves.t.len(), &col)?, spot.freq);
    let level = |size: f64| dbu_of_peak(size) + spot.add;
    if (level(line.size()) - spot.reading).abs() > LIMIT_DB {
        return Err(format!(
            "the reading is {:.1} {u}, this line of the spectrum alone {:.1} {u}: something close to \
             it adds to the reading",
            spot.reading,
            level(line.size()),
            u = spot.unit
        ));
    }
    let form = |s: &Signal| -> Result<Form, String> {
        let mut l = s.linear();
        let one = l.pop().filter(|_| l.is_empty());
        one.ok_or_else(|| format!("{} is no sum of voltages", s.text))
    };
    let mut forms = vec![form(&signal)?];
    for s in spot.pair.iter().flatten() {
        forms.push(form(&Signal::parse(s)?)?);
    }
    let net = Network::new(circuit, &w, spot.freq, &waves.cols, (forms, so.opts.spec))?;
    let alone: Vec<Vec<Phasor>> = (net.noise.iter())
        .map(|s| net.alone(s))
        .collect::<Result<_, _>>()?;
    let first: Vec<Phasor> = alone.iter().map(|a| a[0]).collect();
    let split = noisepath::split(&first, line);
    if !split.holds() {
        return Err(format!(
            "the sources add up to {:.1} {u}, the reading is {:.1} {u}, and with their phase they are \
             {:.1} dB apart (at most {LIMIT_DB} dB): {}",
            level(split.sum.size()),
            spot.reading,
            split.error_db,
            match net.unseen.is_empty() {
                true => "a longer settle or a smaller time step can help".into(),
                false => format!("{} reports no current", net.unseen.join(", ")),
            },
            u = spot.unit
        ));
    }
    through_diodes(&net, &first, line)?;
    let mut order: Vec<usize> = (0..net.noise.len()).collect();
    let share = |k: &usize| split.shares[*k].share;
    order.sort_by(|a, b| share(b).abs().total_cmp(&share(a).abs()));
    order.retain(|k| first[*k].size() > 0.0);
    let matter = |k: &usize| noisepath::matters(first[*k].size(), line.size());
    let shown: Vec<usize> = (order.iter().copied())
        .filter(|k| matter(k) || share(k).abs() >= 0.01)
        .take(SHOWN)
        .collect();
    let left = order.len() - shown.len();
    let rest = 1.0 - shown.iter().map(share).sum::<f64>();
    let strong: Vec<usize> = (shown.iter().copied()).filter(matter).take(WAYS).collect();
    let loud: Vec<usize> = order.iter().copied().filter(matter).collect();
    let end = waves.t.last().copied().unwrap_or(0.0);
    let time = in_time(&net, &loud, split.sum, (spot.period, spot.freq, end))?;
    let sized: Vec<(&Noise, f64)> = (strong.iter())
        .map(|k| (&net.noise[*k], first[*k].size()))
        .collect();
    let ways = net.ways(&sized, BACK)?;
    // the parts on the ways, then those that hold back, then those close to a switch
    let (mut parts, mut held) = (Vec::new(), Vec::new());
    let labels = |l: &[usize]| -> Vec<(String, String)> {
        let mut seen = BTreeSet::new();
        (l.iter().filter_map(|k| net.name(*k)))
            .filter_map(|n| Some((label(p, n)?, n.split('#').next()?.to_string())))
            .filter(|l| seen.insert(l.0.clone()))
            .collect()
    };
    let mut rows = Vec::new();
    for k in &shown {
        let (s, a) = (&split.shares[*k], &alone[*k]);
        let mode = (a.len() == 3).then(|| {
            let (c, d) = (a[1].plus(a[2]).size(), a[1].minus(a[2]).size());
            match (c > 2.0 * d, d > 2.0 * c) {
                (true, _) => "common",
                (_, true) => "differential",
                _ => "both",
            }
        });
        let (mut way, mut back) = (Vec::new(), Vec::new());
        let at = strong.iter().position(|x| x == k);
        if let Some((on, off)) = at.and_then(|at| Some(&ways.as_ref()?[at])) {
            let (on, off) = (labels(on), labels(off));
            way.extend(on.iter().map(|l| l.0.clone()));
            way.push(format!("line {}", spot.line));
            back.extend(off.iter().map(|l| l.0.clone()).take(3));
            parts.extend(on);
            held.extend(off);
        }
        rows.push(Row {
            name: net.noise[*k].name.clone(),
            share: s.share,
            without_db: s.without_db,
            level: level(s.alone),
            mode,
            way,
            back,
        });
    }
    parts.extend(held.into_iter().chain(labels(&net.close())));
    let mut seen = BTreeSet::new();
    parts.retain(|(l, n)| seen.insert(l.clone()) && has_value(catalog, n));
    Ok(Pieces {
        sum: level(split.sum.size()),
        error_db: split.error_db,
        rows,
        left: (left, rest),
        time,
        large: ways.is_none(),
        parts,
    })
}

/// What in time makes the peak `line` of a run that ends at `end`; `loud`: the sources that matter.
fn in_time(
    net: &Network,
    loud: &[usize],
    line: Phasor,
    (period, freq, end): (f64, f64, f64),
) -> Result<Option<(String, String)>, String> {
    let (mut drives, mut names, mut rest) = (Vec::new(), Vec::new(), line);
    for s in loud.iter().map(|k| &net.noise[*k]) {
        for (d, does) in net.drives(s)? {
            drives.push(d);
            names.push(&*s.name);
            rest = rest.minus(does);
        }
    }
    let Some(r) = reason(&drives, rest, line, period, freq) else {
        return Ok(None);
    };
    let (e, name, harmonic) = (&r.event, names[r.drive], (freq * period).round());
    let way = ["falling", "rising"][usize::from(e.rises)];
    let at = (end + e.at) % period;
    let edge = format!("{way} edge at {}", eng(at, "s"));
    let (f, decay) = e.ring.unwrap_or_default();
    let decay = Some(decay).filter(|d| *d > 0.0 && d.is_finite());
    let text = match r.is {
        Is::Switching => format!(
            "the switching itself, harmonic {harmonic} of {}: shorter fast edges would not raise this line",
            eng(1.0 / period, "Hz")
        ),
        Is::Edge => {
            let (t, share) = (eng(e.long, "s"), percent(r.size));
            format!("{name}: the {edge}, {t} long, and what follows make {share} % of this line")
        }
        Is::Ringing => {
            let slow = decay.map_or(String::new(), |d| format!(", decays in {}", eng(d, "s")));
            let what = format!("ringing after the {edge}, {}{slow}", eng(f, "Hz"));
            format!("{name}: {what}; without it the line would be at least 6 dB lower")
        }
    };
    let of = |is: Is, v: f64| (r.is == is).then_some(v);
    let one = r.is != Is::Switching;
    let o = Obj::new().str("what", &format!("{:?}", r.is).to_ascii_lowercase());
    let o = o
        .num("harmonic", harmonic)
        .opt_str("source", one.then_some(name));
    let o = o
        .opt_str("edge", one.then_some(way))
        .opt("at", one.then_some(at));
    let o = o
        .opt("edge_10_90", one.then_some(e.long))
        .opt("share", of(Is::Edge, r.size));
    let o = o
        .opt("frequency", of(Is::Ringing, f))
        .opt("decay", decay.filter(|_| r.is == Is::Ringing));
    let o = o.opt("without_db_calculated_from_curve", of(Is::Ringing, r.size));
    Ok(Some((text, o.finish())))
}

/// `Err`: noise that goes through a diode would have the wrong name.
fn through_diodes(net: &Network, alone: &[Phasor], line: Phasor) -> Result<(), String> {
    // of the sources that stand for the same part the largest
    let loud = |s: &&Noise| {
        let same = |o: &Noise| o.parts.iter().any(|p| s.parts.contains(p));
        let all = net.noise.iter().zip(alone).filter(|(o, _)| same(o));
        all.map(|(_, a)| a.size()).fold(0.0, fs_spec::fmax)
    };
    for (d, a) in net.noise.iter().zip(alone).filter(|(d, _)| d.diodes) {
        let behind: Vec<&Noise> = (net.noise.iter())
            .filter(|s| !s.diodes && net.behind(d, s))
            .collect();
        let sizes: Vec<f64> = behind.iter().map(loud).collect();
        if let Some(k) = noisepath::passed_on(&[a.size()], &sizes, line.size()) {
            return Err(format!(
                "{} is among the sources, a diode that conducts for a part of the time or whose \
                 current changes much. Noise from elsewhere ({}) may go through it and would count as \
                 that of the diode. --parts C1,L2 runs the test again with other values",
                d.name, behind[k].name
            ));
        }
    }
    Ok(())
}

/// The name of a value as the deck has it.
pub(super) fn target(p: &Prepared, n: &str) -> String {
    let stray = (p.plan.strays.iter())
        .position(|s| n.to_ascii_lowercase() == format!("stray {}", s.0.to_ascii_lowercase()));
    match stray {
        Some(k) => format!("cemc_stray{k}"),
        None if n.eq_ignore_ascii_case("plane") => "cemc_plane".into(),
        None => n.to_ascii_lowercase(),
    }
}

/// The parts of `--parts`: as shown, and as the deck has them.
pub(super) fn listed(
    p: &Prepared,
    c: &Catalog,
    l: &[String],
) -> Result<Vec<(String, String)>, Failure> {
    let of = |n: &String| {
        let target = target(p, n);
        match has_value(c, &target) {
            true => Ok((label(p, &target).unwrap_or_else(|| n.clone()), target)),
            false => {
                let m = format!(
                    "--parts {n}: the deck has no resistor, capacitor, coil or coupling with this name"
                );
                Err(Failure::new(exit::USAGE, m))
            }
        }
    };
    l.iter().map(of).collect()
}

/// A whole number, without "-0".
fn percent(share: f64) -> String {
    format!("{:.0}", (100.0 * share).round() + 0.0)
}

/// The units of the only test at the port that is one of `kinds`; `none`: what is said when there is no
/// such test.
fn choose(
    p: &Prepared,
    (option, port, none): (&str, &str, &str),
    kinds: &dyn Fn(&Unit) -> bool,
) -> Result<Vec<usize>, Failure> {
    let here = |u: &Unit| {
        let own = p.plan.ports[u.port].name.eq_ignore_ascii_case(port);
        u.variant.is_none() && own && kinds(u)
    };
    let units: Vec<usize> = (0..p.units.len()).filter(|u| here(&p.units[*u])).collect();
    let mut tests: Vec<usize> = units.iter().map(|u| p.units[*u].test).collect();
    tests.dedup();
    if tests.len() == 1 {
        return Ok(units);
    }
    let names: Vec<&str> = tests.iter().map(|t| &*p.plan.tests[*t].name).collect();
    let why = p.skipped.iter().find(|s| !s.chosen);
    let why = why.map_or(String::new(), |s| format!(" ({})", s.reason));
    let m = match tests.len() {
        0 => format!("{option} {port}: {none} runs at this port{why}"),
        _ => {
            let list = names.join(", ");
            format!("{option} {port}: several tests at this port ({list}); choose with --only")
        }
    };
    Err(Failure::new(exit::USAGE, m))
}

fn emission(u: &Unit) -> bool {
    u.info.name == "conducted-emission"
}

/// The conducted-emission test at the port and its worst run, with the columns `also`.
pub(super) fn case<'a>(
    p: &'a Prepared,
    so: &StudyOptions,
    (option, ask): (&str, &Ask),
    also: &[String],
) -> Result<(String, Case<'a>), Failure> {
    let usage = |m: String| Failure::new(exit::USAGE, m);
    let none = "no conducted-emission test";
    let units = choose(p, (option, &ask.port, none), &emission)?;
    let mut best: Option<Case<'_>> = None;
    for r in p.runs.iter().filter(|r| units.contains(&r.unit)) {
        // a run without a reading may be the worst one
        let c = Case::new(p, so, r, ask.freq, also)?;
        // the average has the lower limit
        let margin = |s: &Spot| s.average_limit.unwrap_or(s.limit) - s.reading;
        let more = |b: &Case<'_>| match ask.freq {
            Some(_) => c.spot.reading > b.spot.reading,
            None => margin(&c.spot) < margin(&b.spot),
        };
        if best.as_ref().is_none_or(more) {
            best = Some(c);
        }
    }
    let c = best.ok_or_else(|| usage("no run to explain".into()))?;
    Ok((p.plan.tests[p.units[units[0]].test].name.clone(), c))
}

/// Which source makes the peak. `say` gets what is said before the reruns.
pub fn explain(
    p: &Prepared,
    so: &StudyOptions,
    ask: &Ask,
    say: &mut dyn FnMut(&str),
) -> Result<Said, Failure> {
    let kinds = |u: &Unit| {
        let own = matches!(u.setup.reader, Reader::Own(_)) || u.info.name == "dips";
        emission(u) || !own && u.of.is_none()
    };
    let none = "no test that it can explain";
    let units = choose(p, ("--explain", &ask.port, none), &kinds)?;
    if !emission(&p.units[units[0]]) {
        return super::cause::explain(p, so, ask, &units, say);
    }
    let (name, c) = case(p, so, ("--explain", ask), &[])?;
    let pieces = pieces(p, so, &c.spot, (&c.catalog, c.circuit), &c.waves);
    let again = match (&ask.parts, &pieces) {
        (Some(l), _) => listed(p, &c.catalog, l)?,
        (None, Ok(x)) => x.parts.iter().take(PARTS).cloned().collect(),
        (None, Err(_)) => Vec::new(),
    };
    if !again.is_empty() {
        let rounds = again.len().div_ceil(so.jobs.max(1)) as f64;
        say(&format!(
            "runs that follow, each with one part 10 % larger: {}, about {:.1} s (the first run took {:.1} s); \
             --parts none leaves them out",
            again.len(),
            rounds * c.seconds,
            c.seconds
        ));
    }
    let parts = many::each(again.len(), share(so, None), |k| {
        let mut set = p.overrides(c.run);
        set.push(larger(&again[k].1));
        let at = (Some(c.spot.freq), Some(&*c.spot.line));
        let got = reading(&c.study, &*c.reader, set, &[], at);
        Ok::<_, Failure>((
            again[k].0.clone(),
            got.map(|g| g.0.reading - c.spot.reading),
        ))
    })?;
    Ok(Answer {
        port: ask.port.clone(),
        test: name,
        at: p.at(c.run),
        spot: c.spot,
        pieces,
        parts,
    }
    .said())
}

impl Answer {
    fn said(&self) -> Said {
        Said {
            text: self.text(),
            json: self.json(),
            page: self.page(),
            code: if self.pieces.is_ok() { 0 } else { INCOMPLETE },
        }
    }

    /// The peak in one line.
    fn head(&self) -> String {
        let (s, mut o) = (&self.spot, String::new());
        let freq = eng(s.freq, "Hz");
        let _ = write!(o, "{} ({}), line {}, {freq}", self.port, self.test, s.line);
        for (k, v) in &self.at {
            let _ = write!(o, ", {k} {v}");
        }
        let _ = write!(o, ": {:.1} {}, limit {:.1}", s.reading, s.unit, s.limit);
        if let Some(a) = s.average_limit {
            let _ = write!(o, " (average {a:.1})");
        }
        o
    }

    /// What stands below the table, or why there is none.
    fn notes(&self) -> Vec<String> {
        let x = match &self.pieces {
            Ok(x) => x,
            Err(m) => return vec![format!("no answer: {m}")],
        };
        let (n, share, unit) = (x.left.0, percent(x.left.1), self.spot.unit);
        let (sum, off) = (x.sum, x.error_db);
        let cancels = x.rows.iter().any(|r| r.share < 0.0);
        let all = [
            (x.time.as_ref()).map(|t| format!("in time: {}", t.0)),
            (n > 0).then(|| format!("{n} smaller sources: {share} %")),
            Some(format!(
                "the sources add up to {sum:.1} {unit} ({off:.2} dB off)"
            )),
            cancels.then(|| "a share below 0: this source cancels a part of the others".into()),
            (x.large).then(|| "too many parts to look for the ways".into()),
        ];
        all.into_iter().flatten().collect()
    }

    /// The parts that were run again.
    fn again(&self) -> Vec<String> {
        let part = |(n, d): &(String, Result<f64, String>)| match d {
            Ok(d) => format!("{n:<16}{d:>+7.2} dB"),
            Err(m) => format!("{n:<16}no reading: {m}"),
        };
        self.parts.iter().map(part).collect()
    }

    fn text(&self) -> String {
        let mut o = self.head() + "\n";
        if let Ok(x) = &self.pieces {
            table(&x.rows, &mut o);
        }
        (self.notes().iter()).for_each(|n| o += &format!("{n}\n"));
        if !self.parts.is_empty() {
            o += "\npart 10 % larger, run again:\n";
        }
        (self.again().iter()).for_each(|n| o += &format!("  {n}\n"));
        o
    }

    /// The same as a page without any other file.
    fn page(&self) -> String {
        let cell = |c: &String| format!("<td>{c}</td>");
        let mut o = start(&self.head());
        if let Ok(x) = &self.pieces {
            o += "<div class=\"scroll\"><table><tr><th>source</th><th colspan=\"2\">share</th>\
                  <th>without it</th><th>mode</th><th>way</th><th>held back by</th></tr>";
            for r in &x.rows {
                let bar = format!(
                    "<svg viewBox=\"0 0 100 10\" style=\"width:8rem\"><rect fill=\"var(--{})\" \
                     width=\"{:.1}\" height=\"10\"/></svg>",
                    if r.share < 0.0 { "dim" } else { "own" },
                    100.0 * r.share.abs()
                );
                let (way, back) = (esc(&r.way.join(" > ")), esc(&r.back.join(", ")));
                let (share, mode) = (percent(r.share) + " %", r.mode.unwrap_or("-").into());
                let cells = [esc(&r.name), share, bar, r.without(), mode, way, back];
                o += &format!("<tr>{}</tr>", cells.iter().map(cell).collect::<String>());
            }
            o += "</table></div>";
        }
        (self.notes().iter()).for_each(|n| o += &format!("<p>{}</p>", esc(n)));
        list(&mut o, "Part 10 % larger, run again", &self.again());
        o + "</body></html>\n"
    }

    fn json(&self) -> String {
        let s = &self.spot;
        let strs = |l: &[String]| json::arr(l.iter().map(|s| json::str(s)));
        let at = (self.at.iter()).map(|(k, v)| format!("[{},{}]", json::str(k), json::str(v)));
        let mut o = Obj::new()
            .str("port", &self.port)
            .str("test", &self.test)
            .str("line", &s.line)
            .raw("at", json::arr(at))
            .num("frequency", s.freq)
            .num("reading", s.reading)
            .num("limit", s.limit)
            .opt("average_limit", s.average_limit)
            .str("unit", s.unit);
        o = match &self.pieces {
            Err(m) => o.str("no_answer", m),
            Ok(x) => {
                let row = |r: &Row| {
                    Obj::new()
                        .str("source", &r.name)
                        .num("share", r.share)
                        .num("without_db", r.without_db)
                        .num("alone", r.level)
                        .opt_str("mode", r.mode)
                        .raw("way", strs(&r.way))
                        .raw("held_back_by", strs(&r.back))
                        .finish()
                };
                let time = x.time.as_ref().map_or("null".into(), |t| t.1.clone());
                o.num("sum", x.sum)
                    .num("error_db", x.error_db)
                    .raw("sources", json::arr(x.rows.iter().map(row)))
                    .int("sources_left_out", x.left.0)
                    .raw("in_time", time)
            }
        };
        let part = |(n, d): &(String, Result<f64, String>)| {
            let o = Obj::new()
                .str("part", n)
                .opt("change_db", d.as_ref().ok().copied());
            o.opt_str("no_reading", d.as_ref().err().map(|m| &**m))
                .finish()
        };
        let parts = json::arr(self.parts.iter().map(part));
        o.raw("parts_10_percent_larger", parts).finish()
    }
}

impl Row {
    fn without(&self) -> String {
        match self.without_db > -100.0 {
            true => format!("{:+.1} dB", self.without_db),
            false => "nothing".into(),
        }
    }
}

fn table(rows: &[Row], o: &mut String) {
    let wide = (rows.iter()).fold(6, |n, r| n.max(r.name.len())) + 2;
    let line = |name: &str, share: &str, without: &str, mode: &str| {
        format!("{name:<wide$}{share:>7}  {without:>11}  {mode}\n")
    };
    *o += &format!("\n{}", line("source", "share", "without it", "mode"));
    for r in rows {
        let share = percent(r.share) + " %";
        *o += &line(&r.name, &share, &r.without(), r.mode.unwrap_or("-"));
        if !r.way.is_empty() {
            *o += &format!("    way: {}\n", r.way.join(" > "));
        }
        if !r.back.is_empty() {
            *o += &format!("    held back by: {}\n", r.back.join(", "));
        }
    }
}

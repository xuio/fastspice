//! `fastspice emc PLAN.toml --check-parts`: parts that are too ideal for the result of an emission test.
//!
//! A capacitor without series inductance, a coil without winding capacitance and a node without
//! capacitance to the ground plane make a reading too good. Which of them matter is estimated with
//! the recorded sources in the linear network of [`super::network`], one missing value in one part
//! at a time, and shown by a real run with a typical value ([`Typical`]). The deck is not changed.
//!
//! **Not seen**: supply and ground wires (the deck does not know their length), capacitance and
//! recovery of diodes and switches (they shape the edge, which the estimate holds fixed), and two
//! missing values that matter only together.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::time::Instant;

use fs_analysis::json::{self, Obj};
use fs_analysis::noisepath::{self, LIMIT_DB, Window};
use fs_emi::dbu_of_peak;
use fs_front::typed::rewire::Rewire;
use fs_ir::{Circuit, InstKind, Instance, Value};

use super::deck::REF;
use super::html::{esc, start};
use super::judge::Signal;
use super::network::{Circuitry, More, Network, title};
use super::peaks::{Board, Form};
use super::plan::Plane;
use super::report::{Change, INCOMPLETE, Word, eng};
use super::run::{Prepared, Read, Run, columns, ours, read_run, share};
use super::tests::scan::{Scan, range};
use super::tests::{OwnReader as _, Reader, Spot};
use crate::study::{StudyOptions, many};
use crate::study_file::exit;
use crate::tol::run::Failure;

/// What a real part has and an ideal one lacks: a low and a high value (H or F) from published data.
#[derive(Debug, PartialEq)]
pub struct Typical {
    pub what: &'static str,
    pub low: f64,
    pub high: f64,
    pub unit: &'static str,
    pub source: &'static str,
}

const fn series(low: f64, high: f64, source: &'static str) -> Typical {
    let (what, unit) = ("series inductance", "H");
    Typical {
        what,
        low,
        high,
        unit,
        source,
    }
}
const fn winding(low: f64, high: f64, source: &'static str) -> Typical {
    let (what, unit) = ("winding capacitance", "F");
    Typical {
        what,
        low,
        high,
        unit,
        source,
    }
}

/// Series inductance of a ceramic capacitor. J. Cain, AVX, "Parasitic Inductance of Multilayer
/// Ceramic Capacitors", table 1: 0.87 nH (0603), 1.05 nH (0805), 1.2 nH (1206). High: with 2 mm of
/// trace at 1 nH/mm (Fairchild Power Seminar 2010-2011, "Electromagnetic Interference (EMI) in
/// Power Supplies").
pub const CERAMIC: Typical = series(1e-9, 3e-9, "ceramic (AVX); high: with 2 mm of trace");
/// Of a larger capacitor. Cornell Dubilier, "Aluminum Electrolytic Capacitor Application Guide":
/// 10 to 30 nH with radial leads; Vishay, data sheet 160 RLA: 16 and 18 nH.
pub const ELECTROLYTIC: Typical = series(10e-9, 30e-9, "electrolytic (Cornell Dubilier)");
/// Winding capacitance of a power inductor. Bourns, data sheet SRR1260, typical self-resonance: 10 uH
/// 21 MHz, 22 uH 13.4 MHz, 47 uH 7.63 MHz, 100 uH 6.07 MHz, that is 5.7, 6.4, 9.3 and 6.9 pF.
pub const COIL: Typical = winding(5e-12, 10e-12, "self-resonance (Bourns SRR1260)");
/// The same outside of the 10 to 100 uH these data cover.
pub const COIL_ROUGH: Typical = winding(5e-12, 10e-12, "rough, known for 10 to 100 uH only");
/// Of a common-mode or mains choke. Texas Instruments SLYP762, "PCB layout guidelines": 23 pF for
/// 28 mH; Fairchild Power Seminar 2010-2011 (as above): 100 pF for a filter coil.
pub const CHOKE: Typical = winding(20e-12, 100e-12, "chokes (TI SLYP762, Fairchild seminar)");
/// Of a node to the ground plane. Low: a disc of 1 cm2 in free space, 8 eps0 r = 0.4 pF. High: a
/// TO-220 on an insulating foil, 15.7 pF (University of Valencia and Wuerth Elektronik, PCNS 2025,
/// "Improving Switched-Mode Power Supplies Performance").
pub const NODE: Typical = Typical {
    what: "capacitance to the ground plane",
    ..winding(
        0.5e-12,
        16e-12,
        "1 cm2 of copper; high: TO-220 on a heat sink",
    )
};

/// Of a capacitor of `farad`.
pub fn capacitor(farad: f64) -> &'static Typical {
    if farad <= 22.5e-6 {
        &CERAMIC
    } else {
        &ELECTROLYTIC
    }
}

/// Of a coil of `henry`; below 1 uH none is asked for.
pub fn coil(henry: f64) -> Option<&'static Typical> {
    match henry {
        h if h < 1e-6 => None,
        h if h >= 1e-3 => Some(&CHOKE),
        h if (9e-6..=110e-6).contains(&h) => Some(&COIL),
        _ => Some(&COIL_ROUGH),
    }
}

/// A missing value matters when a range of the spectrum gets this much worse (dB)
const WORSE: f64 = 3.0;
/// and is then less than this below its limit (dB).
const CLOSE: f64 = 10.0;
/// Parts that are run again at most.
const FOUND: usize = 5;
/// Periods the spectrum is taken from, at most.
const PERIODS: usize = 10;
/// A coil up to this between a capacitor and a node of its own is its series inductance (H).
const SERIES: f64 = 1e-7;

/// A part without a value that real ones have.
#[derive(Clone, Debug)]
struct Missing {
    /// `C1`, `node sw`.
    name: String,
    typical: &'static Typical,
    /// Its place in the circuit; `None`: a node.
    part: Option<usize>,
    /// In parallel (nodes) or in series at the first node.
    ends: [usize; 2],
    ends_named: [String; 2],
}

impl Missing {
    /// The value that decides: of a part the high one, of a node the low one, as with the high one
    /// every supply would count.
    fn judged(&self) -> f64 {
        [NODE.low, self.typical.high][usize::from(self.part.is_some())]
    }
    fn more(&self, v: f64) -> More {
        match (self.part, self.typical.unit) {
            (Some(i), "H") => More::InSeries(i, v),
            _ => More::Across(self.ends, v),
        }
    }
    fn deck(&self, v: f64) -> Rewire {
        let [a, b] = &self.ends_named;
        let mut r = Rewire::default();
        if self.typical.unit == "H" {
            r.series = vec![(self.name.clone(), vec![(a.clone(), "emc_more".into())])];
            r.add = vec![format!("Lemc_more {a} emc_more {v:e}")];
        } else {
            r.add = vec![format!("Cemc_more {a} {b} {v:e}")];
        }
        r
    }
}

fn value(x: &Instance) -> Option<f64> {
    match x.params.iter().find(|p| *p.key == *"value")?.value {
        Value::Num(v) => Some(v),
        _ => None,
    }
}

/// The parts of the board itself that lack something. `outside`: not on the board.
fn missing(c: &Circuit, outside: &[String], plane: Option<Plane>) -> Vec<Missing> {
    let names = fs_core::node_names(c);
    let inner = |n: &str| n.contains(['.', ':', '#']);
    let ends = |x: &Instance| [0, 1].map(|k| x.terminals.get(k).map_or(0, |n| *n as usize));
    let capacitor_between = |a: usize, b: usize| {
        (c.instances.iter())
            .filter(|x| matches!(x.kind, InstKind::Capacitor | InstKind::CapRser))
            .any(|x| ends(x) == [a, b] || ends(x) == [b, a])
    };
    // a node with this part and a small coil only
    let has_coil = |n: usize, own: usize| {
        let mut there = (c.instances.iter().enumerate())
            .filter(|(i, x)| *i != own && x.terminals.iter().any(|t| *t as usize == n));
        let small =
            |x: &Instance| x.kind == InstKind::Inductor && value(x).is_some_and(|l| l <= SERIES);
        n != 0 && there.next().is_some_and(|x| small(x.1)) && there.next().is_none()
    };
    let named = |e: [usize; 2]| e.map(|n| names[n].clone());
    let (mut out, mut there) = (Vec::new(), Vec::new());
    let board = |x: &&Instance| {
        !inner(&x.name)
            && !ours(&x.name)
            && !outside.iter().any(|o| o.eq_ignore_ascii_case(&x.name))
    };
    for (i, x) in (c.instances.iter().enumerate()).filter(|x| board(&x.1)) {
        there.extend(x.terminals.iter().map(|n| *n as usize));
        let e = ends(x);
        let sibling = |k: &str| {
            c.instances
                .iter()
                .any(|y| *y.name == *format!("{}#{k}", x.name))
        };
        let v = value(x).unwrap_or(0.0).abs();
        let typical = match x.kind {
            InstKind::Capacitor | InstKind::CapRser => {
                let has = sibling("lser") || e.iter().any(|n| has_coil(*n, i));
                (!has && v > 0.0).then(|| capacitor(v))
            }
            InstKind::Inductor if sibling("cpar") || capacitor_between(e[0], e[1]) => None,
            InstKind::Inductor => coil(v),
            _ => None,
        };
        if let Some(typical) = typical.filter(|_| e[0] != e[1]) {
            // the first node is the one that is cut
            out.push(Missing {
                name: title(&x.name),
                typical,
                part: Some(i),
                ends: e,
                ends_named: named(e),
            });
        }
    }
    let node_0 = plane == Some(Plane::Deck);
    let there_is = names.iter().position(|n| n == REF);
    let earth = there_is.filter(|_| plane != Some(Plane::Direct));
    there.sort_unstable();
    there.dedup();
    for (n, earth) in there.into_iter().filter_map(|n| Some((n, earth?))) {
        let own = names[n].starts_with("emc_") || inner(&names[n]);
        let has = capacitor_between(n, earth) || (node_0 && capacitor_between(n, 0));
        if n != 0 && n != earth && !own && !has {
            out.push(Missing {
                name: format!("node {}", names[n]),
                typical: &NODE,
                part: None,
                ends: [n, earth],
                ends_named: named([n, earth]),
            });
        }
    }
    out
}

/// A run with a typical value: the range that comes closest to its limit among those that got worse.
type Again = Result<Option<Change>, String>;

/// Gets what is said while the runs go on.
type Say<'a> = &'a (dyn Fn(&str) + Sync);

/// A part that matters: the margin the estimate gives for [`Missing::judged`], and the runs with the
/// low and the high value.
struct Found {
    part: Missing,
    said: f64,
    runs: Vec<(f64, Again)>,
}

/// The answer for one test at one port.
#[derive(Default)]
struct Case {
    port: String,
    test: String,
    unit: &'static str,
    /// Of the board as it is: the word and the smallest margin.
    now: Option<(Word, f64)>,
    /// How many parts and nodes lack something.
    asked: usize,
    found: Vec<Found>,
    notes: Vec<String>,
    refused: Option<String>,
}

pub struct Answer(Vec<Case>);

/// The board as it is: its run, waves and readings.
struct Base<'a> {
    run: &'a Run,
    spot: Spot,
    waves: Read,
    circuit: Circuit,
    values: Vec<(String, f64)>,
    /// How long the run took.
    seconds: f64,
}

fn base<'a>(
    p: &Prepared,
    so: &StudyOptions,
    run: &'a Run,
    scan: &Scan,
) -> Result<Base<'a>, String> {
    let mut opts = so.opts.clone();
    opts.swaps.text = Some(p.units[run.unit].made.text.clone().into());
    let circuit = Board::open(&p.plan.deck_path(), &opts)?.with(&p.overrides(run))?;
    let more = Circuitry::new(circuit.clone()).columns();
    let study = p.study_saving(run.unit, so, &columns(scan, &more)?);
    let (study, start) = (study.map_err(|e| e.message)?, Instant::now());
    let waves = read_run(&study, scan, p.overrides(run), &more)?;
    let seconds = start.elapsed().as_secs_f64();
    Ok(Base {
        run,
        spot: scan.spot(&waves.t, &waves.y, None, None)?,
        values: scan.read(&waves.t, &waves.y)?,
        waves,
        circuit,
        seconds,
    })
}

/// The margin every one of `parts` leads to in the range where it matters most; `None`: it does not.
fn estimate(
    so: &StudyOptions,
    scan: &Scan,
    b: &Base<'_>,
    parts: &[Missing],
) -> Result<Vec<Option<f64>>, String> {
    let w = (2..=PERIODS)
        .rev()
        .find_map(|n| Window::last(&b.waves.t, b.spot.period, n));
    let w = w.ok_or("the run is shorter than two periods")?;
    let col = |n: &str| (b.waves.cols.iter().find(|c| c.0 == n)).map(|c| c.1.clone());
    let (mut forms, mut curves): (Vec<Form>, Vec<Vec<f64>>) = (Vec::new(), Vec::new());
    for l in &scan.lines {
        let s = Signal::parse(&l.signal)?;
        let mut sum = s.linear();
        let one = sum.pop().filter(|_| sum.is_empty());
        forms.push(one.ok_or_else(|| format!("{} is no sum of voltages", s.text))?);
        curves.push(s.values(b.waves.t.len(), &col)?);
    }
    let top = fs_spec::fmin(scan.limits.range().1, scan.top);
    let lines = (1..).map(|k| f64::from(k) / b.spot.period);
    let lines = lines.take_while(|f| *f <= top);
    let freqs: Vec<f64> = lines.filter(|f| scan.limit(*f).is_some()).collect();
    // for each harmonic the margin as it is, then with each of the parts
    let all = many::each(freqs.len(), share(so, None), |k| {
        let f = freqs[k];
        let limit = scan
            .limit(f)
            .map_or(f64::INFINITY, |l| l.avg.unwrap_or(l.qp));
        let level = |i: usize, size: f64| Some(dbu_of_peak(size) + scan.lines[i].add(f)?);
        let margin = |v: &[noisepath::Phasor]| {
            let of = v.iter().enumerate().filter_map(|(i, x)| level(i, x.size()));
            of.map(|l| limit - l).fold(f64::INFINITY, fs_spec::fmin)
        };
        let board = Circuitry::new(b.circuit.clone());
        let net = Network::new(board, &w, f, &b.waves.cols, (forms.clone(), so.opts.spec))?;
        let sum = net.with_more(More::Nothing)?;
        for (i, x) in sum.iter().enumerate() {
            let line = w.line(&curves[i], f);
            let near = level(i, line.size()).is_some_and(|l| limit - l < CLOSE);
            let split = noisepath::split(&[*x], line);
            if near && !split.holds() {
                return Err(format!(
                    "at {} the recorded sources give {:.1} dB more or less than the reading (at most \
                     {LIMIT_DB} dB): a longer settle or a smaller time step can help",
                    eng(f, "Hz"),
                    split.error_db
                ));
            }
        }
        let with = |m: &Missing| Ok(margin(&net.with_more(m.more(m.judged()))?));
        let all = std::iter::once(Ok(margin(&sum))).chain(parts.iter().map(with));
        all.collect::<Result<Vec<f64>, String>>()
    })?;
    let mut ranges: BTreeMap<i32, Vec<f64>> = BTreeMap::new();
    for (f, m) in freqs.iter().zip(&all) {
        // the receiver sees a line at the border of two ranges in both
        for k in range(f * 0.999)..=range(f * 1.001) {
            let least = ranges.entry(k).or_insert_with(|| m.clone());
            (least.iter_mut().zip(m)).for_each(|(a, b)| *a = fs_spec::fmin(*a, *b));
        }
    }
    let of = |k: usize| {
        let matters = |r: &&Vec<f64>| r[0] - r[k] >= WORSE && r[k] < CLOSE;
        let all = ranges.values().filter(matters).map(|r| r[k]);
        all.reduce(fs_spec::fmin)
    };
    Ok((1..=parts.len()).map(of).collect())
}

/// Reading and margin in words.
fn cells(run: &Again, unit: &str) -> [String; 2] {
    match run {
        Ok(Some(c)) => {
            let reading = format!("{:.1} {unit} at {}", c.with.1, eng(c.with.0, "Hz"));
            [reading, format!("{:+.1} dB", c.margin)]
        }
        Ok(None) => ["less than 3 dB worse".into(), "-".into()],
        Err(m) => [format!("no reading: {m}"), "-".into()],
    }
}

impl Case {
    fn check(
        &mut self,
        (p, so, say): (&Prepared, &StudyOptions, Say<'_>),
        unit: usize,
    ) -> Result<(), String> {
        let Reader::Own(reader) = &p.units[unit].setup.reader else {
            return Err("a test without a reading".into());
        };
        let mut scan = reader.as_scan().ok_or("a test without a spectrum")?.clone();
        (scan.ranges, self.unit) = (true, scan.unit);
        // of several conditions the one with the smallest margin
        let margin = |b: &Base<'_>| b.spot.average_limit.unwrap_or(b.spot.limit) - b.spot.reading;
        let mut worst: Option<Base<'_>> = None;
        for r in p.runs.iter().filter(|r| r.unit == unit) {
            let b = base(p, so, r, &scan)?;
            if worst.as_ref().is_none_or(|w| margin(&b) < margin(w)) {
                worst = Some(b);
            }
        }
        let b = worst.ok_or("no run of this test")?;
        let rows = scan.rows(&b.values);
        let is = |w: &Word| rows.iter().any(|r| r.word == *w);
        let word = [Word::Fail, Word::Incomplete].into_iter().find(is);
        let margins = rows.iter().filter_map(|r| r.margin_db);
        self.now = (margins.reduce(fs_spec::fmin)).map(|m| (word.unwrap_or(Word::Pass), m));
        if let Some(rbw) = b.spot.several {
            return Err(format!(
                "the receiver takes in more than one line of the spectrum (they are {} apart, its \
                 bandwidth is {})",
                eng(1.0 / b.spot.period, "Hz"),
                eng(rbw, "Hz")
            ));
        }
        let outside = p.plan.ports.iter().flat_map(|p| p.outside.iter().flatten());
        let outside: Vec<String> = outside.cloned().collect();
        let parts = missing(&b.circuit, &outside, p.plan.plane);
        self.asked = parts.len();
        let n = parts.len();
        say(&format!(
            "{n} parts and nodes without parasitics, one after the other"
        ));
        let said = estimate(so, &scan, &b, &parts)?;
        let mut order: Vec<(f64, Missing)> = (said.into_iter().zip(parts))
            .filter_map(|(s, m)| Some((s?, m)))
            .collect();
        order.sort_by(|a, b| a.0.total_cmp(&b.0));
        if order.len() > FOUND {
            let more: Vec<String> = order.drain(FOUND..).map(|x| x.1.name).collect();
            let more = more.join(", ");
            self.notes.push(format!("not run again: {more}"));
        }
        let n = 2 * order.len();
        if n > 0 {
            let time = n.div_ceil(so.jobs.max(1)) as f64 * b.seconds;
            say(&format!(
                "runs that follow, each with one typical value: {n}, about {time:.0} s (the first run took \
                 {:.0} s)",
                b.seconds
            ));
        }
        // each with the low and the high value, and never with another part
        let mut runs = many::each(n, share(so, None), |k| {
            let part = &order[k / 2].1;
            let t = part.typical;
            let v = [t.low, t.high][k % 2];
            let again = || -> Again {
                let study = p.study_with(b.run.unit, so, &part.deck(v));
                let study = study.map_err(|e| e.message)?;
                let w = read_run(&study, &scan, p.overrides(b.run), &[])?;
                let changes = scan.changes(&b.values, &scan.read(&w.t, &w.y)?);
                let worse = changes.list.into_iter().filter(|c| c.db() >= WORSE);
                Ok(worse.min_by(|a, b| a.margin.total_cmp(&b.margin)))
            };
            let run = again();
            let [reading, margin] = cells(&run, scan.unit);
            say(&format!(
                "  {}, {}: {reading}, margin {margin}",
                part.name,
                eng(v, t.unit)
            ));
            Ok::<_, String>((v, run))
        })?;
        for (said, part) in order {
            let runs: Vec<(f64, Again)> = runs.drain(..2).collect();
            let judged = runs.iter().find(|r| r.0 == part.judged()).map(|r| &r.1);
            let real = judged.and_then(|r| r.as_ref().ok()?.as_ref());
            if matches!(judged, Some(Ok(_))) && real.is_none_or(|c| c.margin >= CLOSE) {
                let not = "the estimate named it, the run did not confirm it";
                self.notes.push(format!("{}: {not}", part.name));
                continue;
            }
            if real.is_some_and(|c| (c.margin - said).abs() > WORSE) {
                self.notes.push(format!(
                    "{}: the estimate was a margin of {said:+.1} dB; the runs above count",
                    part.name
                ));
            }
            self.found.push(Found { part, said, runs });
        }
        if self.hangs() {
            self.notes.push("This PASS hangs on it.".into());
        }
        let node = self.found.iter().find(|f| f.part.part.is_none());
        if let Some(f) = node {
            self.notes.push(format!(
                "Put the value of your board into the plan: [board] strays = {{ {} = \"0.5p\" }}",
                f.part.ends_named[0]
            ));
        }
        Ok(())
    }

    /// A pass, and a run in which the board breaks its limit.
    fn hangs(&self) -> bool {
        let mut runs = self.found.iter().flat_map(|f| &f.runs);
        self.now.is_some_and(|n| n.0 == Word::Pass)
            && runs.any(|r| matches!(&r.1, Ok(Some(c)) if c.margin < 0.0))
    }

    fn head(&self) -> String {
        let now = (self.now).map(|(w, m)| format!(": {}, margin {m:+.1} dB", w.name()));
        format!("{}, {}{}", self.port, self.test, now.unwrap_or_default())
    }

    fn table(&self) -> Vec<[String; 5]> {
        let heads = ["missing", "typical", "reading then", "margin", "value from"];
        let mut out = vec![heads.map(String::from)];
        for f in &self.found {
            let t = f.part.typical;
            for (k, (v, run)) in f.runs.iter().enumerate() {
                let [reading, margin] = cells(run, self.unit);
                let first = |s: String| if k == 0 { s } else { String::new() };
                let name = first(format!("{}: {}", f.part.name, t.what));
                out.push([
                    name,
                    eng(*v, t.unit),
                    reading,
                    margin,
                    first(t.source.into()),
                ]);
            }
        }
        out
    }

    fn lines(&self) -> Vec<String> {
        let n = self.asked;
        let first = match (&self.refused, self.found.len()) {
            (Some(m), _) => format!("no answer: {m}"),
            (_, 0) => format!(
                "{n} parts and nodes lack a value that real ones have; none of them makes a reading \
                 near the limit {WORSE:.0} dB worse"
            ),
            (_, k) => format!(
                "{n} parts and nodes lack a value that real ones have; it matters for {k} of them"
            ),
        };
        [vec![first], self.notes.clone()].concat()
    }

    fn json(&self) -> String {
        let run = |(v, r): &(f64, Again)| {
            let o = Obj::new().num("value", *v);
            match r {
                Ok(Some(c)) => (o.num("frequency", c.with.0).num("reading", c.with.1))
                    .num("change_db", c.db())
                    .num("margin_db", c.margin),
                Ok(None) => o,
                Err(m) => o.str("no_reading", m),
            }
            .finish()
        };
        let found = |f: &Found| {
            let t = f.part.typical;
            let o = Obj::new().str("part", &f.part.name).str("missing", t.what);
            (o.str("unit", t.unit).str("value_from", t.source))
                .num("estimated_margin_db", f.said)
                .raw("runs", json::arr(f.runs.iter().map(run)))
                .finish()
        };
        (Obj::new().str("port", &self.port).str("test", &self.test))
            .str("unit", self.unit)
            .opt_str("word", self.now.map(|n| n.0.name()))
            .opt("margin_db", self.now.map(|n| n.1))
            .opt_str("no_answer", self.refused.as_deref())
            .int("asked", self.asked)
            .bool("pass_hangs_on_it", self.hangs())
            .raw("parts", json::arr(self.found.iter().map(found)))
            .raw("notes", json::arr(self.notes.iter().map(|n| json::str(n))))
            .finish()
    }
}

/// For the report of a plan without any capacitance to the ground plane.
pub fn hint(p: &Prepared) -> Option<String> {
    let emission = p.units.iter().any(|u| u.info.name == "conducted-emission");
    let none = p.plan.strays.is_empty() && matches!(p.plan.plane, Some(Plane::C(_)));
    (emission && none).then(|| {
        "the plan has no [board] strays: no node of the board has a capacitance of its own to the \
         ground plane, which can make the emission look too low; --check-parts says whether that and \
         other missing parasitics matter here"
            .into()
    })
}

/// Checks every conducted-emission test of the plan.
pub fn check(p: &Prepared, so: &StudyOptions, say: Say<'_>) -> Result<Answer, Failure> {
    let mut out = Vec::new();
    for (unit, u) in p.units.iter().enumerate() {
        if u.variant.is_none() && u.info.name == "conducted-emission" {
            let mut c = Case {
                port: p.plan.ports[u.port].name.clone(),
                test: p.plan.tests[u.test].name.clone(),
                ..Case::default()
            };
            c.refused = c.check((p, so, say), unit).err();
            out.push(c);
        }
    }
    if out.is_empty() {
        let why = p.skipped.iter().find(|s| !s.chosen);
        let why = why.map_or(String::new(), |s| format!(" ({})", s.reason));
        let m = format!("--check-parts: the plan runs no conducted-emission test{why}");
        return Err(Failure::new(exit::USAGE, m));
    }
    Ok(Answer(out))
}

impl Answer {
    pub fn exit_code(&self) -> i32 {
        let open = self.0.iter().any(|c| c.refused.is_some());
        if open { INCOMPLETE } else { 0 }
    }

    pub fn text(&self) -> String {
        let mut o = String::new();
        for c in &self.0 {
            let _ = writeln!(o, "{}", c.head());
            let rows = c.table();
            let [i, j, k, l] =
                [0, 1, 2, 3].map(|k| rows.iter().map(|r| r[k].len()).max().unwrap_or(0));
            for [a, b, c, d, e] in rows.iter().filter(|_| rows.len() > 1) {
                let line = format!("  {a:<i$}  {b:<j$}  {c:<k$}  {d:>l$}  {e}");
                let _ = writeln!(o, "{}", line.trim_end());
            }
            (c.lines().iter()).for_each(|n| o += &format!("{n}\n"));
        }
        o
    }

    /// The same as a page without any other file.
    pub fn page(&self) -> String {
        let mut o = start("Parts that are too ideal");
        for c in &self.0 {
            let row = |r: &[String; 5]| {
                let cells = r.iter().map(|c| format!("<td>{}</td>", esc(c)));
                format!("<tr>{}</tr>", cells.collect::<String>())
            };
            let rows: String = c.table().iter().map(row).collect();
            o += &format!(
                "<h2>{}</h2><div class=\"scroll\"><table>{rows}</table></div>",
                esc(&c.head())
            );
            (c.lines().iter()).for_each(|n| o += &format!("<p>{}</p>", esc(n)));
        }
        o + "</body></html>\n"
    }

    pub fn json(&self) -> String {
        let cases = json::arr(self.0.iter().map(Case::json));
        Obj::new().raw("check_parts", cases).finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_part_gets_the_values_of_its_size() {
        assert_eq!(
            (capacitor(22e-6), capacitor(47e-6)),
            (&CERAMIC, &ELECTROLYTIC)
        );
        let of = [0.5e-6, 2.2e-6, 10e-6, 100e-6, 330e-6, 1e-3].map(coil);
        let (coil, rough) = (Some(&COIL), Some(&COIL_ROUGH));
        assert_eq!(of, [None, rough, coil, coil, rough, Some(&CHOKE)]);
        for t in [&CERAMIC, &ELECTROLYTIC, &COIL, &COIL_ROUGH, &CHOKE, &NODE] {
            assert!(
                0.0 < t.low && t.low < t.high && !t.source.is_empty(),
                "{t:?}"
            );
        }
    }
}

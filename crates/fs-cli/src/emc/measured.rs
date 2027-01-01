//! A measurement of the laboratory beside the simulated spectrum: `[measured.NAME]` of a plan.
//!
//! The clock on the bench is not the one of the deck, so line `k` of the one is compared with line
//! `k` of the other, once the clock of the laboratory is known ([`clock`]). A line in the noise of
//! the measurement only says that the level is not higher. Where the receiver takes in several
//! lines at once, the highest levels of each third-octave are compared.
//!
//! The verdict of the test stays that of the simulation.

use std::fmt::Write as _;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use fs_analysis::json::{self, Obj};
use fs_emi::Band;
use fs_emi::analyze::eng_fmt;
use fs_emi::radiate::Curve;
use fs_libm::pow;
use fs_spec::{fmax, fmin};

use super::fit::Fitted;
use super::labfile::{self, Detector, Hints, LabTable};
use super::plan::{positive, tables, text};
use super::report::{columns, db};
use super::run::Prepared;
use super::spectrum::Spectrum;
use super::tests::Reader;
use crate::study_file::{Entry, Problems, Table, exit, fields, need_number};
use crate::tol::run::Failure;

/// The clock of the laboratory is looked for so far around the one of the deck.
const SPAN: f64 = 0.03;
/// Levels with so many points are a trace, with fewer a list of peaks.
const TRACE: usize = 200;
/// A line counts when it is so far above the noise of the measurement (dB).
const ABOVE: f64 = 6.0;
/// A peak of a trace is so far above the median around it (dB).
const PEAK: f64 = 10.0;
/// Differences in the text; JSON has all.
const SHOWN: usize = 8;
/// Ranges of the summary.
const RANGES: [f64; 9] = [9e3, 150e3, 500e3, 5e6, 30e6, 100e6, 300e6, 1e9, 6e9];
const KEYS: &str =
    "file test port line unit detector decimal column trace frequency impedance add clock";
const CLOCK: &str = "give the clock of the measured board, as clock = \"402k\"";

/// `[measured.NAME]`.
#[derive(Clone, Debug, Default)]
pub struct Measured {
    pub name: String,
    pub file: PathBuf,
    pub test: Option<String>,
    pub port: Option<String>,
    pub line: Option<String>,
    pub hints: Hints,
    /// dB to add to the levels.
    pub add: f64,
    pub clock: Option<f64>,
}

/// The tables of the plan; files are looked for from `dir`.
pub fn from_plan(e: &Entry, dir: &Path, p: &mut Problems) -> Vec<Measured> {
    let mut out = Vec::new();
    for (x, t) in tables(e, p) {
        let name = format!("[measured.{}]", x.key);
        fields(&name, &x.value, &KEYS.split(' ').collect::<Vec<_>>(), p);
        let what = |k: &str| format!("{name} {k}");
        let get = |k: &str| t.0.iter().find(|e| e.key == k);
        let mut word = |k: &str| get(k).and_then(|f| text(f, &what(k), p));
        let (test, port, line) = (word("test"), word("port"), word("line"));
        let clock = get("clock").and_then(|f| positive(f, &what("clock"), false, p));
        let (file, hints, add) = scan_keys(&name, x.line, t, p);
        out.push(Measured {
            name: x.key.clone(),
            file: dir.join(file),
            test,
            port,
            line,
            hints,
            add,
            clock,
        });
    }
    out
}

/// The keys of one file with a table: its name, what the plan says of it, and `add`.
pub fn scan_keys(name: &str, line: usize, t: &Table, p: &mut Problems) -> (String, Hints, f64) {
    let what = |k: &str| format!("{name} {k}");
    let get = |k: &str| t.0.iter().find(|e| e.key == k);
    let mut word = |k: &str| get(k).and_then(|f| text(f, &what(k), p));
    let (file, decimal, detector) = (word("file"), word("decimal"), word("detector"));
    let mut hints = Hints {
        unit: word("unit"),
        detector: detector.as_deref().and_then(|d| Detector::of(d)?.ok()),
        decimal: decimal.as_deref().and_then(|s| s.chars().next()),
        column: word("column"),
        frequency: word("frequency"),
        ..Hints::default()
    };
    let mut number = |k: &str| get(k).and_then(|f| positive(f, &what(k), false, p));
    hints.trace = number("trace").map(|n| n as usize);
    hints.impedance = number("impedance");
    let add = get("add").and_then(|f| need_number(f, &what("add"), p));
    for (bad, need) in [
        (file.is_none(), "`file = \"scan.csv\"`"),
        (
            detector.is_some() && hints.detector.is_none(),
            "detector = peak, quasi-peak or average",
        ),
        (
            decimal.is_some_and(|d| d != "," && d != "."),
            "decimal = \",\" or \".\"",
        ),
    ] {
        if bad {
            p.at(line, format!("{name}: need {need}"));
        }
    }
    (file.unwrap_or_default(), hints, add.unwrap_or(0.0))
}

/// What the file holds, up to a little more than [`labfile::read`] takes.
pub fn bytes_of(file: &Path) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    std::fs::File::open(file)
        .and_then(|f| {
            f.take(labfile::MOST_BYTES as u64 + 1)
                .read_to_end(&mut bytes)
        })
        .map_err(|e| format!("{}: {e}", file.display()))?;
    Ok(bytes)
}

/// A plan without its tables `[measured.NAME]` and `[fit]`, for the journal: they change no run.
pub fn without(plan: &[u8]) -> Vec<u8> {
    let (mut out, mut inside) = (Vec::with_capacity(plan.len()), false);
    for l in plan.split_inclusive(|b| *b == b'\n') {
        let t = l.trim_ascii_start();
        if t.starts_with(b"[") {
            inside = t.starts_with(b"[measured.") || t.starts_with(b"[fit]");
        }
        if !inside {
            out.extend_from_slice(l);
        }
    }
    if inside {
        // the empty line before the last table
        out.truncate(out.trim_ascii_end().len());
        out.push(b'\n');
    }
    out
}

/// A simulated level on one line of a port.
#[derive(Clone, Debug)]
pub struct Level {
    pub line: String,
    pub f: f64,
    /// Which multiple of the repeat rate; `None`: the receiver takes in several.
    pub k: Option<f64>,
    pub band: Band,
    /// Peak, quasi-peak, average, as [`Detector`].
    pub db: [f64; 3],
    pub limit: [Option<f64>; 3],
}

/// One line, or one third-octave, on both sides.
#[derive(Clone, Copy, Debug)]
pub struct Pair {
    pub f: f64,
    pub k: Option<f64>,
    pub measured: f64,
    pub simulated: f64,
    pub limit: Option<f64>,
    /// The measurement shows its noise here: the line is not higher than that.
    pub noise: bool,
}

/// A measurement that was read.
#[derive(Clone, Debug)]
pub struct Lab {
    pub plan: Measured,
    /// Index into the units of the plan; `None`: its test was not asked for.
    pub unit: Option<usize>,
    points: Curve,
    /// Hz between two points of a trace, almost the largest: a logarithmic sweep has wide ones.
    step: Option<f64>,
    table: LabTable,
}

/// Reads the measurements of the plan, before anything runs. `some`: not all tests were asked for.
pub fn load(p: &Prepared, some: bool) -> Result<Vec<Lab>, Failure> {
    let one = |m: &Measured| {
        let usage = |s: String| Failure::new(exit::USAGE, format!("[measured.{}]: {s}", m.name));
        let same = |want: &Option<String>, is: &str| want.as_ref().is_none_or(|w| w == is);
        let names = |i: usize| {
            let u = &p.units[i];
            (&*p.plan.tests[u.test].name, &*p.plan.ports[u.port].name)
        };
        let unit = |i: &usize| match &p.units[*i].setup.reader {
            Reader::Own(r) if p.units[*i].variant.is_none() => r.levels_unit(),
            _ => None,
        };
        let fit: Vec<usize> = (0..p.units.len())
            .filter(|i| same(&m.test, names(*i).0) && same(&m.port, names(*i).1))
            .filter(|i| unit(i).is_some())
            .collect();
        if fit.len() > 1 || (fit.is_empty() && !some) {
            let l: Vec<String> = (fit.iter().map(|i| names(*i)))
                .map(|(t, p)| format!("test = \"{t}\", port = \"{p}\""))
                .collect();
            return Err(usage(format!(
                "it goes with one test of conducted-emission, radiated-emission or \
                 disturbance-power; there are {}: {}",
                l.len(),
                l.join("; ")
            )));
        }
        let bytes = bytes_of(&m.file).map_err(|e| Failure::new(exit::IO, e))?;
        let name = m.file.file_name().unwrap_or_default().to_string_lossy();
        let mut t = labfile::read(&bytes, &name, &m.hints).map_err(usage)?;
        if let Some(want) = fit.first().and_then(unit).filter(|u| *u != t.unit) {
            return Err(usage(format!("{name} has {}, the test {want}", t.unit)));
        }
        if m.add != 0.0 {
            t.said.push(format!("{} added (add)", db(m.add)));
        }
        // of two levels at the same frequency the higher one
        t.points
            .sort_by(|a, b| a.0.total_cmp(&b.0).then(b.1.total_cmp(&a.1)));
        t.points.dedup_by_key(|x| x.0);
        let points = Curve {
            f: t.points.iter().map(|x| x.0).collect(),
            db: t.points.iter().map(|x| x.1 + m.add).collect(),
        };
        let steps = points.f.windows(2).map(|w| w[1] - w[0]).collect();
        Ok(Lab {
            plan: m.clone(),
            unit: fit.first().copied(),
            step: quantile(steps, 0.95).filter(|_| points.f.len() >= TRACE),
            points,
            table: t,
        })
    };
    p.plan.measured.iter().map(one).collect()
}

/// `q`: 0.5 is the median. `None`: nothing there.
pub fn quantile(mut v: Vec<f64>, q: f64) -> Option<f64> {
    v.sort_by(f64::total_cmp);
    let x = q * v.len().checked_sub(1)? as f64;
    let i = x as usize;
    Some(v[i] + (x - i as f64) * (v.get(i + 1).unwrap_or(&v[i]) - v[i]))
}

impl Lab {
    /// The highest level from `a` to `b`.
    fn most(&self, a: f64, b: f64) -> Option<f64> {
        let c = &self.points;
        let of = |x: f64| c.f.partition_point(|f| *f < x);
        c.db[of(a)..of(b)].iter().copied().reduce(fmax)
    }

    /// The clock of the laboratory over the one of the deck, `rate`: the one with the most peaks at
    /// a multiple. `lines` have it as a multiple.
    fn clock(&self, lines: &[&Level], rate: f64) -> Result<f64, String> {
        if let Some(c) = self.plan.clock {
            let near = (c / rate - 1.0).abs() < 0.2;
            let no = || format!("clock: the deck repeats with {}", hertz(rate));
            return near.then_some(c / rate).ok_or_else(no);
        }
        let (c, step) = (&self.points, self.step.unwrap_or(0.0));
        // height, frequency and how far off it can be
        let peak = |(i, f): (usize, &f64)| {
            let l = lines[lines.partition_point(|l| l.f < *f).min(lines.len() - 1)];
            let rbw = l.band.rbw;
            if (l.f - f).abs() > SPAN * f + rate {
                return None;
            }
            if self.step.is_none() {
                return Some((0.0, *f, 0.5 * rbw));
            }
            let part = |w: usize| &c.db[i.saturating_sub(w)..(i + w + 1).min(c.f.len())];
            if part(((rbw / step) as usize).max(1))
                .iter()
                .any(|v| *v > c.db[i])
            {
                return None;
            }
            let high = c.db[i] - quantile(part(60).to_vec(), 0.5)?;
            (high >= PEAK).then_some((high, *f, 0.5 * (rbw + step)))
        };
        let mut peaks: Vec<(f64, f64, f64)> = c.f.iter().enumerate().filter_map(peak).collect();
        peaks.sort_by(|a, b| b.0.total_cmp(&a.0));
        peaks.truncate(200);
        let no = || {
            let (n, c) = (peaks.len(), hertz(rate));
            format!("the {n} peaks of the measurement do not show one clock near {c}; {CLOCK}")
        };
        let exact = |q: f64| quantile(peaks.iter().map(|p| p.2 / p.1).collect(), q);
        let (fine, most) = exact(0.0).zip(exact(0.2)).ok_or_else(no)?;
        let fine = fine / 4.0;
        let n = (SPAN / fine).ceil() as i32;
        let fits = |i: i32| {
            let r = 1.0 + f64::from(i) * fine;
            let off = |f: f64| (f - (f / (r * rate)).round() * r * rate).abs();
            (r, peaks.iter().filter(|p| off(p.1) <= p.2).count() as f64)
        };
        let all: Vec<(f64, f64)> = (-n..=n).map(fits).collect();
        let best = all.iter().fold(0.0, |m, x| fmax(m, x.1));
        // foreign peaks are allowed, a second clock that is nearly as good is not
        let of = |least: f64| all.iter().filter(move |x| x.1 >= least).map(|x| x.0);
        let ends = of(0.85 * best).fold((2.0, 0.0), |e, r| (fmin(e.0, r), fmax(e.1, r)));
        if best < fmax(3.0, 0.8 * peaks.len() as f64) || ends.1 - ends.0 > 3.0 * most + 2.0 * fine {
            return Err(no());
        }
        Ok(of(best).sum::<f64>() / of(best).count() as f64)
    }

    /// The simulated side: of several lines of the port the one of the plan or the highest level.
    /// Also the repeat rate and the names of the lines.
    pub fn side(&self, mut sim: Vec<Level>) -> (Vec<Level>, f64, Vec<String>) {
        let d = self.table.detector as usize;
        let mut names: Vec<String> = sim.iter().map(|p| p.line.clone()).collect();
        names.dedup();
        if let Some(l) = &self.plan.line {
            sim.retain(|p| p.line == *l);
        }
        sim.sort_by(|a, b| a.f.total_cmp(&b.f).then(b.db[d].total_cmp(&a.db[d])));
        sim.dedup_by_key(|p| p.f);
        let rate = sim.iter().find_map(|p| Some(p.f / p.k?)).unwrap_or(0.0);
        if self.step.is_some_and(|s| s > rate / 3.0) {
            sim.iter_mut().for_each(|p| p.k = None);
        }
        (sim, rate, names)
    }

    /// [`Lab::clock`] for [`Lab::side`]; `None`: there are no single lines.
    pub fn ratio(&self, sim: &[Level], rate: f64) -> Result<Option<f64>, String> {
        let lines: Vec<&Level> = sim.iter().filter(|p| p.k.is_some()).collect();
        let some = !lines.is_empty();
        some.then(|| self.clock(&lines, rate)).transpose()
    }

    /// Both sides, line by line, then by third-octaves. `ratio`: from [`Lab::ratio`].
    pub fn pairs(&self, sim: &[Level], ratio: f64) -> Vec<Pair> {
        let d = self.table.detector as usize;
        let pair = |p: &Level, measured: f64, noise: bool| Pair {
            f: p.f,
            k: p.k,
            measured,
            simulated: p.db[d],
            limit: p.limit[d],
            noise,
        };
        let line = |p: &Level| {
            let (f, c) = (p.f * ratio, p.f * ratio / p.k?);
            // a line at the end of the range may be outside on one side
            let inside = f >= p.band.f0 && f <= p.band.f1;
            if !inside || (self.step.is_some() && self.points.at(f).is_none()) {
                return None;
            }
            let half = fmax(0.5 * p.band.rbw, self.step.unwrap_or(0.0));
            let m = self.most(f - half, f + half)?;
            // the median of the levels between the lines around it
            let between = (-8..8).filter_map(|i| self.points.at(f + (f64::from(i) + 0.5) * c));
            let floor = quantile(between.collect(), 0.5).filter(|_| self.step.is_some());
            Some(pair(p, m, floor.is_some_and(|n| m < n + ABOVE)))
        };
        let third = |n: i32| {
            // 1, 10 and 100 MHz are in the middle of one, not at a border
            let [lo, hi] = [n, n + 1].map(|n| pow(10.0, (f64::from(n) - 0.5) / 10.0));
            let own = (sim.iter()).filter(|p| p.k.is_none() && p.f >= lo && p.f < hi);
            let own = own.filter(|p| self.points.at(p.f).is_some());
            let (mut most, mut ends) = (None::<&Level>, (hi, lo));
            for p in own {
                ends = (fmin(ends.0, p.f), fmax(ends.1, p.f));
                most = most.filter(|m| m.db[d] >= p.db[d]).or(Some(p));
            }
            Some(pair(most?, self.most(ends.0, ends.1)?, false))
        };
        (sim.iter().filter_map(line))
            .chain((39..99).filter_map(third))
            .collect()
    }
}

/// A measurement beside a run.
#[derive(Clone, Debug, PartialEq)]
pub struct Compared {
    pub title: String,
    pub text: String,
    pub json: String,
    pub spectrum: Option<Spectrum>,
}

/// `at`: test and port; `fit`: what came of `[fit]`, if it goes with this measurement.
pub fn compare(
    lab: &Lab,
    at: (&str, &str),
    sim: Result<Vec<Level>, String>,
    fit: Option<Fitted>,
) -> Compared {
    let title = format!(
        "Measurement {} beside {} at port {}",
        lab.plan.name, at.0, at.1
    );
    let mut said = lab.table.said.clone();
    let (pairs, spectrum, why) = match sim.and_then(|l| beside(lab, l, &mut said)) {
        Ok((p, s)) => (p, Some(s), None),
        Err(why) => (Vec::new(), None, Some(why)),
    };
    let mut text = format!("{title} (the verdict stays that of the simulation):\n");
    for s in &said {
        let _ = writeln!(text, "  {s}");
    }
    match &why {
        Some(w) => text += &format!("  no comparison: {w}\n"),
        None => text += &differences(&pairs, &lab.table),
    }
    text.extend(fit.iter().map(|f| &*f.text));
    let one = |p: &Pair| {
        Obj::new()
            .num("frequency", p.f)
            .opt("line", p.k)
            .num("measured", p.measured)
            .num("simulated", p.simulated)
            .opt("limit", p.limit)
            .bool("noise", p.noise)
            .finish()
    };
    let json = Obj::new()
        .str("name", &lab.plan.name)
        .str("test", at.0)
        .str("port", at.1)
        .str("detector", lab.table.detector.name())
        .str("unit", lab.table.unit)
        .opt_str("no_comparison", why.as_deref())
        .raw("said", json::arr(said.iter().map(|s| json::str(s))))
        .raw("levels", json::arr(pairs.iter().map(one)));
    let json = match fit {
        Some(f) => json.raw("fit", f.json).finish(),
        None => json.finish(),
    };
    Compared {
        title,
        text,
        json,
        spectrum,
    }
}

type Beside = (Vec<Pair>, Spectrum);

fn beside(lab: &Lab, sim: Vec<Level>, said: &mut Vec<String>) -> Result<Beside, String> {
    let d = lab.table.detector as usize;
    let (sim, rate, names) = lab.side(sim);
    if lab.plan.line.is_none() && names.len() > 1 {
        said.push(format!(
            "the highest simulated level of the lines {} (the key line takes one)",
            names.join(", ")
        ));
    }
    let ratio = lab.ratio(&sim, rate)?;
    if let Some(ratio) = ratio {
        let (bench, deck) = (hertz(rate * ratio), hertz(rate));
        let off = 100.0 * (ratio - 1.0);
        said.push(format!(
            "clock of the laboratory {bench}, of the deck {deck} ({off:+.2} %)"
        ));
    }
    let pairs = lab.pairs(&sim, ratio.unwrap_or(1.0));
    let clear: Vec<&Pair> = pairs.iter().filter(|p| !p.noise).collect();
    if clear.len() < 3 {
        return Err(format!(
            "only {} levels can be compared: both need the same range and line, and levels \
             {ABOVE} dB above the noise of the measurement",
            clear.len()
        ));
    }
    if pairs.iter().any(|p| p.k.is_none()) {
        said.push(
            "the highest level of each third-octave where single lines cannot be told apart; the \
             noise of the measurement is not known there"
                .into(),
        );
    }
    let rbw = lab.table.rbw.unwrap_or(sim[0].band.rbw);
    if !sim.iter().any(|p| (p.band.rbw / rbw - 1.0).abs() < 0.05) {
        let (a, b) = (eng_fmt(rbw, "Hz"), eng_fmt(sim[0].band.rbw, "Hz"));
        said.push(format!(
            "bandwidth: {a} in the file, {b} in the simulated receiver"
        ));
    }
    let of = |q: f64| {
        let d = clear.iter().map(|p| p.measured - p.simulated).collect();
        quantile(d, q).unwrap_or(0.0)
    };
    if of(0.5).abs() > 6.0 && of(0.75) - of(0.25) < 2.0 {
        said.push(format!(
            "almost the same difference everywhere ({}): a factor of the network, the cable or a \
             limiter may be missing or counted twice (add); nothing was corrected",
            db(of(0.5))
        ));
    }
    let ends = (sim[0].f, sim[sim.len() - 1].f);
    let (f, v) = (&lab.points.f, &lab.points.db);
    let bench = (f.iter().zip(v)).filter(|p| *p.0 >= ends.0 && *p.0 <= ends.1);
    // a single line goes down to the bottom of the picture on both sides, more than a pixel
    // away, where its neighbour leaves room for it
    let foot = pow(ends.1 / ends.0, 1.0 / 400.0);
    let mut shape: Vec<(f64, f64)> = Vec::new();
    for (i, p) in sim.iter().enumerate() {
        let room = |q: Option<&Level>| {
            p.k.is_some() && q.is_none_or(|q| fmax(p.f / q.f, q.f / p.f) > foot * foot)
        };
        if room(i.checked_sub(1).map(|i| &sim[i])) {
            shape.push((p.f / foot, -200.0));
        }
        shape.push((p.f, p.db[d]));
        if room(sim.get(i + 1)) {
            shape.push((p.f * foot, -200.0));
        }
    }
    let limit = sim.iter().filter_map(|p| Some((p.f, p.limit[d]?)));
    let spectrum = Spectrum {
        title: format!("{}, {}", lab.plan.name, lab.table.detector.name()),
        unit: lab.table.unit,
        curves: vec![
            ("simulated".into(), shape),
            ("measured".into(), bench.map(|p| (*p.0, *p.1)).collect()),
        ],
        limits: vec![("limit".into(), limit.collect())],
    };
    Ok((pairs, spectrum))
}

/// The largest differences, then the median and the middle half of every range.
fn differences(pairs: &[Pair], t: &LabTable) -> String {
    let far = |p: &Pair| p.measured - p.simulated;
    let row = |c: [String; 5]| c.to_vec();
    let what = format!("{}, {}", t.detector.name(), t.unit);
    let mut rows = vec![row([
        what,
        "measured".into(),
        "simulated".into(),
        "difference".into(),
        "limit".into(),
    ])];
    // a line in the noise says something only when the simulation is above that
    let mut l: Vec<&Pair> = (pairs.iter())
        .filter(|p| !p.noise || far(p) < 0.0)
        .collect();
    l.sort_by(|a, b| far(b).abs().total_cmp(&far(a).abs()));
    for p in l.into_iter().take(SHOWN) {
        let less = if p.noise { "< " } else { "" };
        let line = p.k.map_or(String::new(), |k| format!(" (line {k})"));
        rows.push(row([
            format!("{}{line}", eng_fmt(p.f, "Hz")),
            format!("{less}{:.1}", p.measured),
            format!("{:.1}", p.simulated),
            format!("{less}{}", db(far(p))),
            p.limit.map_or("-".into(), |l| format!("{l:.1}")),
        ]));
    }
    let mut all = vec![
        ["range", "levels", "median", "half of them within"]
            .map(String::from)
            .to_vec(),
    ];
    for w in RANGES.windows(2) {
        let of = |q: f64| {
            let l = pairs
                .iter()
                .filter(|p| !p.noise && p.f >= w[0] && p.f < w[1]);
            quantile(l.map(far).collect(), q).map(db)
        };
        if let (Some(a), Some(m), Some(b)) = (of(0.25), of(0.5), of(0.75)) {
            let n = pairs
                .iter()
                .filter(|p| !p.noise && p.f >= w[0] && p.f < w[1])
                .count();
            let range = format!("{} to {}", eng_fmt(w[0], "Hz"), eng_fmt(w[1], "Hz"));
            all.push(vec![range, n.to_string(), m, format!("{a} to {b}")]);
        }
    }
    format!("{}{}", columns(&rows), columns(&all))
}

/// With enough digits for a clock.
fn hertz(f: f64) -> String {
    match f {
        f if f >= 1e6 => format!("{:.4} MHz", f / 1e6),
        f => format!("{:.2} kHz", f / 1e3),
    }
}

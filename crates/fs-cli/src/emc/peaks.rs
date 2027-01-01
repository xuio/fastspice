//! Resonances between the frequencies of a test with a tone.
//!
//! The tone goes from one test frequency to the next, and a resonance between two of them would never be
//! seen. So before the runs one small-signal analysis (`.ac`) of the test's own circuit goes from the
//! source of the tone to every signal the plan judges. Where the path is larger between two test
//! frequencies than at both of them, by more than [`MORE`], its peak becomes a test frequency too: ours,
//! not one of the standard.
//!
//! **Grid.** At least [`DECADE`] points in a decade and one between two test frequencies. Every interval is
//! halved until the value in its middle is the mean of its ends within [`BEND`]: the flanks of a resonance
//! bend the curve long before a point falls on its top.
//!
//! **Limits.** The board is at its operating point: a resonance that is there only while it switches, or only
//! with the full disturbance, is not found.

use std::sync::Arc;

use fs_emi::analyze::eng_fmt;
use fs_front::vary::{Op, Override};
use fs_ir::output::RowSink;
use fs_ir::{Analysis, Circuit, Sweep};

use super::judge::Pass;
use super::tests::Setup;
use super::tone::{Tone, on_clock};
use crate::engine::{self, Mode, Small};
use crate::job::{self, Opts};

/// Points of the first grid in a decade.
const DECADE: f64 = 200.0;
/// The largest distance of the value in the middle of an interval from the mean of its ends.
const BEND: f64 = 2e-4;
/// The narrowest interval, as a part of its frequency.
const NARROW: f64 = 1e-8;
/// Points of a scan at most.
const POINTS: usize = 40_000;
/// A peak counts when it is larger than at the test frequencies on both sides by this part.
const MORE: f64 = 0.01;
/// The frequency nearby that has this part of a peak stands for it.
const NEARLY: f64 = 0.995;
/// Below this (V or A for 1 V) a path is none.
const LEAST: f64 = 1e-12;
/// Frequencies added to a set-up at most, those with the highest peaks.
const ADDED: usize = 50;

pub(super) type Z = (f64, f64);

fn size(z: Z) -> f64 {
    fs_libm::sqrt(z.0 * z.0 + z.1 * z.1)
}

/// A sum of voltages and currents, each with its factor.
pub type Form = Vec<(String, f64)>;

/// The values of every form at rising frequencies.
type Eval<'a> = &'a mut dyn FnMut(&[f64]) -> Result<Vec<Vec<Z>>, String>;

/// A frequency with the values of every form.
type Point = (f64, Vec<Z>);

/// The path over the whole range of `freqs`. `false`: [`POINTS`] were not enough.
fn scan(freqs: &[f64], eval: Eval<'_>) -> Result<(Vec<Point>, bool), String> {
    let mut grid = Vec::new();
    for w in freqs.windows(2) {
        let n = (fs_libm::log(w[1] / w[0]) / std::f64::consts::LN_10 * DECADE).ceil();
        let n = fs_spec::fmax(n, 1.0);
        let step = (w[1] - w[0]) / n;
        grid.extend((0..n as usize).map(|i| w[0] + i as f64 * step));
    }
    grid.extend(freqs.last());
    let first = eval(&grid)?;
    let mut all: Vec<Point> = grid.into_iter().zip(first).collect();
    let mut open: Vec<(Point, Point)> = (all.windows(2))
        .map(|w| (w[0].clone(), w[1].clone()))
        .collect();
    while !open.is_empty() {
        if all.len() + open.len() > POINTS {
            all.sort_by(|a, b| a.0.total_cmp(&b.0));
            return Ok((all, false));
        }
        let mids: Vec<f64> = open.iter().map(|(a, b)| 0.5 * (a.0 + b.0)).collect();
        let values = eval(&mids)?;
        let mut next = Vec::new();
        for ((a, b), m) in open.into_iter().zip(mids.into_iter().zip(values)) {
            let bends = (a.1.iter().zip(&b.1).zip(&m.1)).any(|((a, b), m)| {
                let most = [*a, *b, *m].map(size).into_iter().fold(0.0, fs_spec::fmax);
                let mean = (0.5 * (a.0 + b.0), 0.5 * (a.1 + b.1));
                most > LEAST && size((m.0 - mean.0, m.1 - mean.1)) > BEND * most
            });
            if bends && b.0 - a.0 > NARROW * m.0 {
                next.push((a, m.clone()));
                next.push((m.clone(), b));
            }
            all.push(m);
        }
        open = next;
    }
    all.sort_by(|a, b| a.0.total_cmp(&b.0));
    Ok((all, true))
}

/// A peak between two test frequencies.
#[derive(Clone, Debug, PartialEq)]
struct Peak {
    freq: f64,
    /// Of the signal with this number.
    form: usize,
    /// How much larger than at the test frequencies on both sides.
    more: f64,
}

/// The peaks of a scan, one for several signals that have it together.
fn peaks(freqs: &[f64], all: &[Point]) -> Vec<Peak> {
    let mut out = Vec::new();
    let forms = all.first().map_or(0, |p| p.1.len());
    for w in freqs.windows(2) {
        let (a, b) = (
            all.partition_point(|p| p.0 < w[0]),
            all.partition_point(|p| p.0 < w[1]),
        );
        let Some(here) = all.get(a..=b) else { continue };
        let mut found: Vec<(Peak, f64)> = Vec::new();
        for form in 0..forms {
            let at = |p: &Point| size(p.1[form]);
            let ends = fs_spec::fmax(at(&here[0]), at(&here[here.len() - 1]));
            let top = (here.iter()).reduce(|a, b| if at(b) > at(a) { b } else { a });
            let Some(top) = top.filter(|p| at(p) > LEAST && at(p) > (1.0 + MORE) * ends) else {
                continue;
            };
            let more = at(top) / fs_spec::fmax(ends, LEAST);
            let freq = top.0;
            found.push((Peak { freq, form, more }, at(top)));
        }
        found.sort_by(|a, b| b.0.more.total_cmp(&a.0.more));
        let mut kept: Vec<Peak> = Vec::new();
        for (p, top) in found {
            let near = |k: &Peak| {
                (here.iter().find(|x| x.0 == k.freq))
                    .is_some_and(|x| size(x.1[p.form]) >= NEARLY * top)
            };
            if !kept.iter().any(near) {
                kept.push(p);
            }
        }
        out.extend(kept);
    }
    out
}

/// The wanted columns of an `.ac` run.
struct Pick<'a> {
    forms: &'a [Form],
    /// For every form its columns and factors.
    at: Vec<Vec<(usize, f64)>>,
    missing: Option<String>,
    rows: Vec<Vec<Z>>,
}

impl RowSink for Pick<'_> {
    fn begin(&mut self, _: &str, columns: &[String]) {
        let mut missing = None;
        self.at = (self.forms.iter())
            .map(|f| {
                (f.iter())
                    .filter_map(|(n, x)| {
                        let i = columns.iter().position(|c| c.eq_ignore_ascii_case(n));
                        if i.is_none() {
                            missing = Some(n.clone());
                        }
                        Some((i?, *x))
                    })
                    .collect()
            })
            .collect();
        self.missing = missing;
    }
    fn row(&mut self, _: f64, v: &[f64]) {
        let sum = |f: &Vec<(usize, f64)>| {
            f.iter().fold((0.0, 0.0), |s, (i, x)| {
                (s.0 + x * v[2 * i], s.1 + x * v[2 * i + 1])
            })
        };
        self.rows.push(self.at.iter().map(sum).collect());
    }
    fn end(&mut self) {}
}

/// The deck of a set-up, at a frequency and with the values of a condition.
pub(super) struct Board<'a> {
    src: fs_front::Source,
    pub catalog: fs_front::vary::Catalog,
    opts: &'a Opts,
    caches: engine::Caches,
}

impl<'a> Board<'a> {
    pub fn open(path: &std::path::Path, opts: &'a Opts) -> Result<Board<'a>, String> {
        let mut src = job::open_source(path, opts).map_err(|e| e.message())?;
        Ok(Board {
            catalog: src.catalog(),
            src,
            opts,
            caches: engine::Caches::default(),
        })
    }

    /// The circuit with the values `set`, without anything it writes.
    pub fn with(&mut self, set: &[Override]) -> Result<Circuit, String> {
        let set = self.catalog.resolve(set).map_err(|e| e.0.join("; "))?;
        let (d, _) =
            job::source_run(&mut self.src, &set, None, self.opts).map_err(|e| e.message())?;
        let mut c = Circuit::clone(d.circuits.first().ok_or("no circuit")?);
        c.saves.clear();
        c.meas.clear();
        c.fours.clear();
        c.hb_tables.clear();
        c.parts.clear();
        c.waves.clear();
        c.savebias.clear();
        c.fras.clear();
        c.loopgains.clear();
        (c.tran_start, c.tran_save) = (None, None);
        Ok(c)
    }

    /// The circuit with the source of the tone as the only one for `.ac`.
    fn circuit(&mut self, values: &[(String, f64)], freq: f64) -> Result<Circuit, String> {
        let own = [("emc_level".to_string(), 0.0), ("emc_freq".into(), freq)];
        let set: Vec<Override> = (values.iter().chain(&own))
            .map(|(n, v)| Override {
                target: n.clone(),
                op: Op::Set(*v),
            })
            .collect();
        let mut c = self.with(&set)?;
        for x in &mut c.instances {
            let tone = &*x.name == "vemc_tone";
            if let Some(s) = &mut x.source {
                s.ac = tone.then_some((1.0, 0.0));
                if tone {
                    // of no volts here; its frequency would make every circuit another one
                    s.wave = None;
                    s.dc = Some(0.0);
                }
            }
        }
        Ok(c)
    }

    /// The path at `freqs`, with the part of the level that the tone has there.
    fn run(
        &self,
        c: &Circuit,
        forms: &[Form],
        freqs: &[f64],
        tone: &Tone,
    ) -> Result<Vec<Vec<Z>>, String> {
        let mut rows = small(c, forms, freqs, self.opts.spec, &self.caches)?;
        for (row, f) in rows.iter_mut().zip(freqs) {
            let share = tone.share(*f);
            row.iter_mut().for_each(|z| *z = (z.0 * share, z.1 * share));
        }
        Ok(rows)
    }
}

/// `forms` in an `.ac` run of `c` at `freqs`.
pub(super) fn small(
    c: &Circuit,
    forms: &[Form],
    freqs: &[f64],
    spec: fs_spec::SpecVersion,
    caches: &engine::Caches,
) -> Result<Vec<Vec<Z>>, String> {
    let mut c = c.clone();
    c.analyses = vec![Analysis::Ac {
        sweep: Sweep::List,
        points: 0.0,
        fstart: 0.0,
        fstop: 0.0,
        list: freqs.to_vec(),
        hb: false,
    }];
    let mut sink = Pick {
        forms,
        at: Vec::new(),
        missing: None,
        rows: Vec::new(),
    };
    let c = Arc::new(c);
    engine::run_small(
        &c,
        Small::Ac,
        Mode::Run,
        spec,
        &mut sink,
        None,
        caches,
        None,
    )
    .map_err(|e| job::core_err(e).message())?;
    match sink.missing {
        Some(n) => Err(format!("{n} is not in the results")),
        None if sink.rows.len() != freqs.len() => Err("the analysis ended early".into()),
        None => Ok(sink.rows),
    }
}

/// What a scan found.
struct Found {
    peaks: Vec<Peak>,
    whole: bool,
}

/// Scans a set-up with every condition.
fn search(
    freqs: &[f64],
    forms: &[Form],
    conditions: &[Vec<(String, f64)>],
    tone: &Tone,
    (path, opts): (&std::path::Path, &Opts),
) -> Result<Found, String> {
    let mut b = Board::open(path, opts)?;
    let mut out = Found {
        peaks: Vec::new(),
        whole: true,
    };
    let (low, high) = (freqs[0], freqs[freqs.len() - 1]);
    for values in conditions {
        let c = b.circuit(values, low)?;
        // the network of some tests is made for one frequency
        let same =
            |x: &Circuit| x.instances == c.instances && x.models == c.models && x.exprs == c.exprs;
        let one =
            same(&b.circuit(values, high)?) && same(&b.circuit(values, fs_libm::sqrt(low * high))?);
        let mut add = |freqs: &[f64], c: &Circuit| -> Result<(), String> {
            let (all, whole) = scan(freqs, &mut |f| b.run(c, forms, f, tone))?;
            out.peaks.extend(peaks(freqs, &all));
            out.whole &= whole;
            Ok(())
        };
        if one {
            add(freqs, &c)?;
            continue;
        }
        let circuits: Vec<Circuit> = (freqs.windows(2))
            .map(|w| b.circuit(values, w[0]))
            .collect::<Result<_, _>>()?;
        let mut add = |freqs: &[f64], c: &Circuit| -> Result<(), String> {
            let (all, whole) = scan(freqs, &mut |f| b.run(c, forms, f, tone))?;
            out.peaks.extend(peaks(freqs, &all));
            out.whole &= whole;
            Ok(())
        };
        for (w, c) in freqs.windows(2).zip(&circuits) {
            add(w, c)?;
        }
    }
    Ok(out)
}

/// Adds the resonances between the frequencies of `s` to them, or says why nobody looked. `deck`: of the
/// set-up; `conditions`: the values of every one of them, with those of the variant.
pub fn add(
    s: &mut Setup,
    tone: &Tone,
    passes: &[&Pass],
    conditions: &[Vec<(String, f64)>],
    (path, opts): (&std::path::Path, &Opts),
) {
    if s.freqs.len() < 2 {
        return;
    }
    let mut forms: Vec<Form> = Vec::new();
    let mut names: Vec<&str> = Vec::new();
    let mut products: Vec<&str> = Vec::new();
    for p in passes {
        let l = p.signal.linear();
        if l.iter().any(|f| *f != l[0]) && !products.contains(&p.signal.text.as_str()) {
            products.push(&p.signal.text);
        }
        for f in l {
            if !forms.contains(&f) {
                forms.push(f);
                names.push(&p.signal.text);
            }
        }
    }
    let eng = |f: f64| eng_fmt(f, "Hz").trim().to_string();
    let found = match search(&s.freqs, &forms, conditions, tone, (path, opts)) {
        Ok(f) => f,
        Err(m) => {
            s.notes.push(format!(
                "only the listed frequencies were looked at: a resonance between two of them would not be \
                 seen, because the small-signal analysis that looks for one is not possible here ({m})"
            ));
            return;
        }
    };
    if !products.is_empty() {
        s.notes.push(format!(
            "{} can be larger between two test frequencies than at them: the analysis that looks for \
             resonances takes each voltage and current alone, not their product (more frequencies in freq show it)",
            products.join(", ")
        ));
    }
    let mut all = found.peaks;
    all.sort_by(|a, b| b.more.total_cmp(&a.more));
    let mut added: Vec<(f64, &str)> = Vec::new();
    let (mut left, mut moved) = (0, Vec::new());
    for p in &all {
        // nine digits: narrower than the narrowest interval
        let mut f: f64 = format!("{:.8e}", p.freq).parse().unwrap_or(p.freq);
        if let Some(c) = tone.clock {
            let to = on_clock(f, c);
            if (to - f).abs() > 1e-6 * f {
                moved.push(format!("{} to {}", eng(f), eng(to)));
            }
            f = to;
        }
        let there = |x: f64| (x - f).abs() <= 1e-7 * f;
        if s.freqs.iter().copied().any(there) || added.iter().any(|x| there(x.0)) {
            continue;
        }
        if added.len() == ADDED {
            left += 1;
            continue;
        }
        added.push((f, names[p.form]));
    }
    added.sort_by(|a, b| a.0.total_cmp(&b.0));
    if !added.is_empty() {
        let mut l: Vec<String> = (added.iter().take(6))
            .map(|(f, n)| format!("{} ({n})", eng(*f)))
            .collect();
        if added.len() > 6 {
            l.push(format!("{} more", added.len() - 6));
        }
        s.notes.push(format!(
            "resonances between two test frequencies, found by a small-signal analysis of the board at its \
             operating point: {}. They are tested too; these frequencies are our own, not those of the \
             standard",
            l.join(", ")
        ));
        s.freqs.extend(added.iter().map(|x| x.0));
        s.freqs.sort_by(f64::total_cmp);
        s.added.extend(added.iter().map(|x| x.0));
    }
    if !moved.is_empty() {
        moved.truncate(6);
        s.notes.push(format!(
            "a resonance had to be moved to a frequency that has a common period with the clock: {}. The \
             board can show more at the resonance itself",
            moved.join(", ")
        ));
    }
    if left > 0 || !found.whole {
        s.notes.push(format!(
            "there are more resonances between the test frequencies than are tested ({} of them, and a \
             scan that {}): only the listed frequencies and the {} highest were looked at",
            left,
            if found.whole { "is complete" } else { "ended early" },
            added.len()
        ));
    }
}

#[cfg(test)]
mod test {
    use super::*;

    /// 1 for low frequencies, with a resonance at `f0` that has the part `r` of it.
    fn path(f: f64, f0: f64, q: f64, r: f64) -> Z {
        let x = f / f0;
        let (a, b) = (1.0 - x * x, x / q);
        let d = a * a + b * b;
        (1.0 - r + r * a / d, -r * b / d)
    }

    fn found(freqs: &[f64], f0: f64, q: f64, r: f64) -> (Vec<Peak>, usize) {
        let mut n = 0;
        let (all, whole) = scan(freqs, &mut |f| {
            n += f.len();
            Ok(f.iter()
                .map(|&f| vec![path(f, f0, q, r), (1.0, 0.0)])
                .collect())
        })
        .unwrap();
        assert!(whole);
        (peaks(freqs, &all), n)
    }

    #[test]
    fn a_resonance_between_two_steps() {
        // 1 % steps, the resonance in the middle of two: from hardly larger to much larger
        let grid: Vec<f64> = (0..200)
            .map(|k| 1e6 * fs_libm::pow(1.01, f64::from(k)))
            .collect();
        let f0 = 0.5 * (grid[100] + grid[101]);
        for (q, r) in [
            (40.0, 1.0),
            (200.0, 1.0),
            (2900.0, 1.0),
            (2900.0, 1e-2),
            (1e5, 1e-3),
        ] {
            let (p, n) = found(&grid, f0, q, r);
            assert_eq!(p.len(), 1, "{q} {r}: {p:?}");
            assert!((p[0].freq / f0 - 1.0).abs() < 0.3 / q, "{q} {r}: {p:?}");
            let top = size(path(p[0].freq, f0, q, r));
            assert!(top > 0.999 * size(path(f0, f0, q, r)), "{q} {r}: {top}");
            assert!(n < 2_000, "{n} points");
        }
        // one that the steps see well enough, and none at all
        assert!(found(&grid, f0, 5.0, 1.0).0.is_empty());
        assert!(found(&grid, 1.0, 5.0, 1.0).0.is_empty());
        // at a test frequency itself nothing is added
        assert!(found(&grid, grid[100], 200.0, 1.0).0.is_empty());
        // two frequencies far apart
        assert_eq!(found(&[1e6, 1e8], 7.3e6, 300.0, 1e-2).0.len(), 1);
    }
}

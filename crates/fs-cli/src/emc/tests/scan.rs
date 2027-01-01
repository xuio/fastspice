//! What every emission test does with its run: find the settled part, cut a window of whole
//! periods for each receiver band, scan every line, and hold the highest readings against the
//! limits.
//!
//! * **Settled**: [`settled`].
//! * **Window**: the receiver takes it as one period of a repeating signal, so it has a whole
//!   number of periods (mains, or converter), as few as the band needs.
//! * **Time step**: a tone reads too low, because the curve is a straight line between two points
//!   and because the integration of the run loses some of it ([`Resolution::low`]). A margin smaller than
//!   that is no pass, and above half the point rate there is no reading at all.

use fs_emi::analyze::{Resolution, eng_fmt, resolution};
use fs_emi::judge::{Judge, points};
use fs_emi::limits::{Detector, FinalRow, Limit, RETUNE_WINDOW_DB, Retuned};
use fs_emi::radiate::Curve;
use fs_emi::rare::{Unrest, shortest, unrest};
use fs_emi::rx::{MAX_RECORD, Reading, periodic_record};
use fs_emi::{BAND_A, BAND_B, BAND_C, BAND_D, Band, LimitClass, QpModel, Receiver};
use fs_emi::{dbu_of_peak, final_table, limit_at};
use fs_libm::log10;
use std::collections::BTreeMap;

use super::settled::{self, Settled};
use super::{OwnReader, Spot};
use crate::emc::measured::Level;
use crate::emc::report::{Change, Changes, Row, Word};
use crate::emc::spectrum::Spectrum;

/// Below this nothing disturbs at all: the deck has no source of it.
const SILENT_DB: f64 = -20.0;
/// Without a known period the run is this much longer than the longest window: the periods the
/// currents show do not end where the run ends.
const SPARE: f64 = 1.25;
/// Default of the key `rows`.
pub const ROWS: usize = 6;
/// The largest time step the set-ups ask for: an eighth of a period of the highest frequency. With
/// a quarter a current through a capacitor read 2.2 dB too low at 3/4 of that frequency, with an
/// eighth 0.9 dB at 5/6 of it.
const STEP: f64 = 0.125;

/// One thing to read.
#[derive(Clone, Debug)]
pub struct Line {
    pub name: String,
    /// As in `[pass.NAME]`.
    pub signal: String,
    /// Added to the readings in dB, over the frequency; no reading where it has no value.
    pub factor: Option<Curve>,
    /// The error when nothing at all disturbs this line. `None`: another line may.
    pub silent: Option<&'static str>,
}

impl Line {
    pub fn new(name: impl Into<String>, signal: impl Into<String>) -> Line {
        Line {
            name: name.into(),
            signal: signal.into(),
            factor: None,
            silent: None,
        }
    }
    pub fn add(&self, f: f64) -> Option<f64> {
        self.factor.as_ref().map_or(Some(0.0), |c| c.near(f))
    }
}

/// Reads the lines of one run.
#[derive(Clone, Debug)]
pub struct Scan {
    pub lines: Vec<Line>,
    /// Two lines whose common and differential mode are told apart.
    pub pair: Option<(usize, usize)>,
    /// The currents that have to be settled; the first shows the period if nobody gives it.
    pub settled: Vec<String>,
    /// Seconds after which the disturbance repeats.
    pub period: Option<f64>,
    /// The last (second value) seconds of the run hold what comes only every (first value) seconds:
    /// they are read as they are, `settled` and `period` do not choose them.
    pub every: Option<(f64, f64)>,
    pub limits: LimitClass,
    /// Added to the limits: a field limit at another distance.
    pub shift: f64,
    pub unit: &'static str,
    /// Highest frequency of interest; what lies above and has limits is open.
    pub top: f64,
    pub rows: usize,
    /// The first `curves` lines are curves of the user: the sum of their readings is read too.
    pub curves: usize,
    /// Keeps the highest reading of every range ([`range`]), to compare variants.
    pub ranges: bool,
}

/// The range of `f`: 1, 2, 5 and 10 of its decade are the borders.
pub fn range(f: f64) -> i32 {
    let mut k = (log10(f) * 3.0).floor() as i32 - 2;
    while border(k + 1) <= f {
        k += 1;
    }
    k
}

fn border(k: i32) -> f64 {
    [1.0, 2.0, 5.0][k.rem_euclid(3) as usize] * fs_libm::pow(10.0, f64::from(k.div_euclid(3)))
}

/// The highest reading of a range.
#[derive(Clone, Copy, Debug)]
struct Most {
    f: f64,
    reading: f64,
    limit: f64,
    /// Readings, of all lines: two runs with another number cannot be compared.
    points: usize,
    /// dB by which it may be too low because of the time step.
    low: f64,
    /// dB by which it may still drift.
    drift: f64,
}

/// Bands with a limit up to `top`.
pub fn bands(limits: LimitClass, top: f64) -> Vec<Band> {
    let (lo, hi) = limits.range();
    let hi = if top < hi { top } else { hi };
    [BAND_A, BAND_B, BAND_C, BAND_D]
        .into_iter()
        .filter(|b| b.f0 < hi && b.f1 > lo)
        .collect()
}

/// Periods of `period` seconds that `b` needs.
fn periods(b: &Band, period: f64) -> usize {
    let n = (5.0 / b.rbw / period * (1.0 - 1e-9)).ceil();
    if n > 1.0 { n as usize } else { 1 }
}

/// How long the settled part of the run has to be, and the largest time step.
pub fn needs(limits: LimitClass, top: f64, period: Option<f64>) -> (f64, f64) {
    let all = bands(limits, top);
    let hi = limits.range().1;
    let step = STEP / if top < hi { top } else { hi };
    let length = |b: &Band| match period {
        Some(t) => t * periods(b, t) as f64,
        None => SPARE * 5.0 / b.rbw,
    };
    let longest = all.iter().map(length).fold(0.0, fs_spec::fmax);
    (longest, step)
}

/// Part of the limits without a reading.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Gap {
    /// The settled part is shorter than this (s).
    Short(f64),
    /// The time step is larger than this (s).
    Step(f64),
    /// One window has too many points for the receiver; it is this long (s).
    Long(f64),
    /// The plan leaves it out.
    Top,
    /// The factor of this line ends here.
    Factor(usize),
    /// The window of this line cannot be carried on until the next event.
    Rest(usize, Unrest),
    /// The user has a limit where the receiver does not read.
    Unread,
}

/// One reading against its limit.
#[derive(Clone, Copy, Debug, Default)]
struct Hit {
    line: usize,
    average: bool,
    /// The peak instead of the quasi-peak.
    peak: bool,
    f: f64,
    reading: f64,
    limit: f64,
    low: f64,
    drift: f64,
    /// The repeat rate, when the frequency is no multiple of it: from the time step, or from
    /// something slower than the period.
    beside: Option<f64>,
    /// What an average can be when what is there does not repeat with the window.
    most: Option<f64>,
    /// What an average can be when the window is a part of a slow beat of up to 5 and of up to 20
    /// windows; only when nobody gave the period.
    slow: Option<[f64; 2]>,
    /// The reading with nothing between the events, when the window shows no rest.
    silent: Option<f64>,
    modes: Option<(f64, f64)>,
}

/// What a scan finds: the readings with the smallest margins, and (from, to, why) of every open
/// range.
type Found = (Vec<Hit>, Vec<(f64, f64, Gap)>);
/// Takes (line, frequencies, quasi-peak, average), the time steps and the drift in dB.
type Each<'a> = &'a mut dyn FnMut(usize, &[f64], &[f64], &[f64], (&Resolution, f64), &mut Receiver);

impl Scan {
    /// The window of a band, or what is missing.
    fn window(&self, w: &Settled, b: &Band) -> Result<(f64, f64), Gap> {
        let n = periods(b, w.cycles.period);
        let need = n as f64 * w.cycles.period;
        // the first period of the window has to be settled against the one before
        let eps = 1e-6 * w.cycles.period;
        match w.cycles.window(Some(w.from - eps), None, Some(n)) {
            Some(x) if x.n_cycles == n => Ok((x.t0, x.t1)),
            _ => Err(Gap::Short(need)),
        }
    }

    /// `n`: periods in the window. `None`: too many points.
    fn receiver(&self, t: &[f64], y: &[f64], w: (f64, f64), b: Band, n: usize) -> Option<Receiver> {
        let rec = periodic_record(t, y, w.0, w.1, b.fmax(), MAX_RECORD);
        let mut rx = Receiver::new(&rec, b)?.repeats(rec, n);
        if self.period.is_none() {
            rx = rx.found_period();
        }
        Some(rx.with_qp(self.model(QpModel::default())))
    }

    /// `other`, or the peak in its place.
    fn model(&self, other: QpModel) -> QpModel {
        match self.limits.first() {
            Detector::Peak => QpModel::Peak,
            _ => other,
        }
    }

    /// The same for the limits of the peak, if there are any.
    fn peaks(&self) -> Option<Scan> {
        let limits = self.limits.peaks()?;
        Some(Scan {
            limits,
            ..self.clone()
        })
    }

    /// The names of the two readings of a [`Limit`].
    fn names(&self) -> [&'static str; 2] {
        [self.limits.first().name(), "average"]
    }

    /// The limits as the receiver sees its readings, before `factor` and `shift`.
    pub fn limit(&self, f: f64) -> Option<Limit> {
        limit_at(self.limits, f)
    }

    /// Scans every line. `each` gets the readings without `shift`. Without `grid` nothing is read
    /// and found: `each` gets the frequencies and the receiver only.
    fn scan(&self, t: &[f64], y: &[Vec<f64>], grid: bool, each: Each<'_>) -> Result<Found, String> {
        let (lines, currents) = y.split_at(self.lines.len());
        let w = match self.every {
            None => Some(settled::find(t, &self.settled, currents, self.period)?),
            Some(_) => None,
        };
        let drift = w.as_ref().map_or(0.0, |w| w.drift);
        let period = match (&w, self.every) {
            (Some(w), _) => w.cycles.period,
            (None, every) => self.period.or(every.map(|e| e.0)).ok_or("no period")?,
        };
        let (lo, hi) = self.limits.range();
        let top = fs_spec::fmin(hi, self.top);
        let (mut hits, mut gaps) = (Vec::new(), Vec::new());
        if top < hi {
            gaps.push((top, hi, Gap::Top));
        }
        if self.limits.own().is_some_and(|t| t.unread.is_some()) {
            gaps.push((lo, hi, Gap::Unread));
        }
        for (i, l) in self.lines.iter().enumerate() {
            let holes = l.factor.iter().flat_map(|c| c.holes(lo, top));
            gaps.extend(holes.map(|(a, b)| (a, b, Gap::Factor(i))));
        }
        let mut loudest = vec![f64::NEG_INFINITY; self.lines.len()];
        for b in bands(self.limits, self.top) {
            let (f0, f1) = (fs_spec::fmax(b.f0, lo), fs_spec::fmin(b.f1, top));
            let window = match (&w, self.every, t.last()) {
                (Some(w), ..) => self.window(w, &b),
                (None, Some((_, l)), Some(&end)) if l >= shortest(&b) => Ok((end - l, end)),
                _ => Err(Gap::Short(shortest(&b))),
            };
            let (t0, t1) = match window {
                Ok(x) => x,
                Err(g) => {
                    gaps.push((f0, f1, g));
                    continue;
                }
            };
            let steps = resolution(t, t0, t1, b.f1);
            let seen = steps.f_resolved;
            if seen < f1 {
                gaps.push((fs_spec::fmax(seen, f0), f1, Gap::Step(STEP / f1)));
            }
            let end = fs_spec::fmin(seen, f1);
            let inside = points(&b, self.limits, (f0, end));
            let n = periods(&b, period);
            let open = |y: &[f64]| match self.every {
                Some((every, _)) => {
                    let rec = periodic_record(t, y, t0, t1, b.fmax(), MAX_RECORD);
                    let rx = Receiver::new(&rec.faded(), b)?.every(every)?;
                    // it has a quasi-peak of its own
                    Some(rx.with_qp(self.model(QpModel::Exponential)))
                }
                None => self.receiver(t, y, (t0, t1), b, n),
            };
            let mut modes = match self.pair.filter(|_| grid) {
                Some((i, k)) => {
                    let (cm, dm) = fs_emi::cm_dm(&lines[i], &lines[k]);
                    open(&cm).zip(open(&dm))
                }
                None => None,
            };
            let mut long = false;
            let (mut summed, mut grid_sum) = (Vec::new(), BTreeMap::<u64, [f64; 3]>::new());
            for (line, y) in lines.iter().enumerate() {
                let own = &self.lines[line];
                let freqs: Vec<f64> = (inside.iter().copied())
                    .filter(|f| own.add(*f).is_some())
                    .collect();
                if freqs.is_empty() {
                    continue;
                }
                let Some(mut rx) = open(y) else {
                    long = true;
                    continue;
                };
                if !grid {
                    each(line, &freqs, &[], &[], (&steps, drift), &mut rx);
                    continue;
                }
                let s = rx.read_many(&freqs, true, 1);
                let add = |f: f64| own.add(f).unwrap_or(f64::NAN);
                let db = |v: fn(&Reading) -> f64| -> Vec<f64> {
                    s.iter().map(|r| dbu_of_peak(v(r)) + add(r.freq)).collect()
                };
                let (qp, av) = (db(|r| r.qp), db(|r| r.av));
                if qp.iter().chain(&av).any(|v| !v.is_finite()) {
                    return Err("the receiver gave no number".into());
                }
                loudest[line] =
                    (s.iter()).fold(loudest[line], |m, r| fs_spec::fmax(m, dbu_of_peak(r.pk)));
                each(line, &freqs, &qp, &av, (&steps, drift), &mut rx);
                for (i, f) in freqs.iter().enumerate().filter(|_| line < self.curves) {
                    let x = grid_sum.entry(f.to_bits()).or_default();
                    let lin = |db: f64| fs_libm::pow(10.0, db / 20.0);
                    *x = [x[0] + 1.0, x[1] + lin(qp[i]), x[2] + lin(av[i])];
                }
                let mut again = |f: f64| {
                    let r = rx.peak_search(f, true);
                    // a neighbour outside the range is not the peak of a point in it
                    let r = if (f0..=end).contains(&r.freq) {
                        r
                    } else {
                        rx.read(f, true)
                    };
                    let add = own.add(r.freq)?;
                    Some(Retuned {
                        f: r.freq,
                        qp: Some(dbu_of_peak(r.qp) + add),
                        av: Some(dbu_of_peak(r.av) + add),
                    })
                };
                // more than are shown: the time step counts too
                let n = 2 * self.rows;
                let mut table = final_table(
                    &freqs,
                    Some(&qp),
                    Some(&av),
                    self.limits,
                    n,
                    Some(&mut again),
                );
                // what can fail or is in doubt is a row, however many rows are asked for
                let low = |f: f64| steps.low(f) + drift;
                let found = Judge {
                    limits: self.limits,
                    qp: true,
                    av: true,
                    add: &|f| own.add(f),
                    low: &low,
                    range: (f0, end),
                    threads: 1,
                }
                .search(&mut rx, &s);
                if let Some(f) = found.no_number {
                    return Err(format!(
                        "the receiver gave no number at {}",
                        eng_fmt(f, "Hz")
                    ));
                }
                // beside a reading that fails a doubt says nothing more
                let doubts = (found.hidden.into_iter()).chain(
                    [found.open, found.slow, found.hint]
                        .into_iter()
                        .flatten()
                        .map(|o| o.0),
                );
                let doubts = doubts.filter(|_| !found.fails());
                for r in found.worst.into_iter().chain(doubts) {
                    let same = |x: &FinalRow| (x.f - r.f).abs() <= b.step;
                    if !table.iter().any(|x| same(x) && !r.worse_than(x)) {
                        table.retain(|x| !same(x));
                        table.push(r);
                    }
                }
                let broken = self.every.and_then(|_| {
                    unrest(&mut rx, &freqs, &|f| {
                        let l = self.limit(f)?;
                        Some(l.avg.unwrap_or(l.qp) - own.add(f)?)
                    })
                });
                if let Some((f, why)) = broken {
                    gaps.push((f, f, Gap::Rest(line, why)));
                }
                for r in table {
                    let low = steps.low(r.f);
                    let rate = 1.0 / period;
                    let off = (r.f - rate * (r.f / rate).round()).abs();
                    let beside = (rate > 2.0 * b.rbw && off > b.rbw).then_some(rate);
                    let two = (modes.as_mut()).map(|(c, d)| (c.read(r.f, true), d.read(r.f, true)));
                    // the ring reads a line too low that does not fit into it
                    let range = (r.av.and(r.av_limit)).and_then(|_| rx.range(r.f));
                    let db = |x: f64| dbu_of_peak(x) + add(r.f);
                    let av = (r.av).map(|a| range.map_or(a, |x| fs_spec::fmax(a, db(x.least))));
                    let silent = broken.map(|_| {
                        rx.silent(true);
                        let x = rx.read(r.f, true);
                        rx.silent(false);
                        x
                    });
                    let both = [(false, r.qp, Some(r.qp_limit)), (true, av, r.av_limit)];
                    for (average, reading, limit) in both {
                        let limit = limit.filter(|l| l.is_finite());
                        if let (Some(reading), Some(limit)) = (reading, limit) {
                            hits.push(Hit {
                                line,
                                average,
                                peak: !average && self.limits.first() == Detector::Peak,
                                f: r.f,
                                reading,
                                limit,
                                low,
                                drift,
                                beside,
                                most: range.filter(|_| average).map(|x| db(x.most)),
                                slow: (range.filter(|_| average && self.period.is_none()))
                                    .map(|x| x.slow.map(db)),
                                silent: silent.map(|x| db(if average { x.av } else { x.qp })),
                                modes: two.map(|(c, d)| {
                                    let of = |x: Reading| if average { x.av } else { x.qp };
                                    let db = |x| dbu_of_peak(of(x)) + add(r.f);
                                    (db(c), db(d))
                                }),
                            });
                        }
                    }
                }
                if line < self.curves {
                    summed.push(rx);
                }
            }
            if self.curves > 1 && summed.len() == self.curves {
                for r in self.sum(&mut summed, &grid_sum, (f0, end)) {
                    for (average, reading, limit) in
                        [(false, r.qp, Some(r.qp_limit)), (true, r.av, r.av_limit)]
                    {
                        let limit = limit.filter(|l| l.is_finite());
                        if let Some((reading, limit)) = reading.zip(limit) {
                            hits.push(Hit {
                                line: self.lines.len(),
                                average,
                                peak: !average && self.limits.first() == Detector::Peak,
                                f: r.f,
                                reading,
                                limit,
                                low: steps.low(r.f),
                                drift,
                                ..Hit::default()
                            });
                        }
                    }
                }
            }
            if long {
                gaps.push((f0, f1, Gap::Long(t1 - t0)));
            }
        }
        for (l, db) in self.lines.iter().zip(&loudest) {
            if let Some(why) = l.silent.filter(|_| *db < SILENT_DB && !hits.is_empty()) {
                return Err(why.into());
            }
        }
        if !hits.is_empty() && loudest.iter().all(|db| *db < SILENT_DB) {
            return Err(format!(
                "nothing disturbs this port (below {SILENT_DB} {} everywhere): the deck has no \
                 source of disturbance, such as a switching current",
                match self.unit {
                    "dBpW" | "dBuV/m" => "dBuA",
                    u => u,
                }
            ));
        }
        self.sort(&mut hits);
        Ok((hits, gaps))
    }

    /// The largest possible sum of the curves, where all of them have a value: that of their
    /// readings. No detector reads a sum higher than its parts together, whatever their phases are.
    /// Only the worst place, or it would take the rows of the curves themselves.
    /// `grid`: sums of the quasi-peak and of the average (not in dB) over the bits of a frequency.
    fn sum(
        &self,
        rx: &mut [Receiver],
        grid: &BTreeMap<u64, [f64; 3]>,
        ends: (f64, f64),
    ) -> Vec<FinalRow> {
        let all = || grid.iter().filter(|x| x.1[0] == self.curves as f64);
        let of = |i: usize| -> Vec<f64> { all().map(|x| 20.0 * log10(x.1[i])).collect() };
        let freqs: Vec<f64> = all().map(|x| f64::from_bits(*x.0)).collect();
        let mut again = |f: f64| {
            // each curve can have its peak at another place near f
            let places: Vec<f64> = rx
                .iter_mut()
                .map(|r| r.peak_search(f, false).freq)
                .collect();
            let sum = |f: f64| {
                let (mut qp, mut av) = (0.0, 0.0);
                for (l, rx) in self.lines.iter().zip(rx.iter_mut()) {
                    let (part, r) = (fs_libm::pow(10.0, l.add(f)? / 20.0), rx.read(f, true));
                    (qp, av) = (qp + part * r.qp, av + part * r.av);
                }
                let (qp, av) = (Some(dbu_of_peak(qp)), Some(dbu_of_peak(av)));
                Some(Retuned { f, qp, av })
            };
            let inside = places.into_iter().filter(|f| (ends.0..=ends.1).contains(f));
            (inside.chain([f]).filter_map(sum)).reduce(|a, b| if b.qp > a.qp { b } else { a })
        };
        final_table(
            &freqs,
            Some(&of(1)),
            Some(&of(2)),
            self.limits,
            1,
            Some(&mut again),
        )
    }

    /// What is over its limit first, then what is in doubt, what a slow beat could hide, and the
    /// smallest margin, counted with what the time step may hide.
    fn sort(&self, hits: &mut Vec<Hit>) {
        hits.sort_by(|a, b| {
            let m = |h: &Hit| {
                let [slow, hint] = h.slow.unwrap_or([h.reading; 2]);
                let margin = |v: f64| h.limit - fs_spec::fmax(h.reading, v) - h.low - h.drift;
                let most = margin(fs_spec::fmax(h.most.unwrap_or(h.reading), slow));
                let pass = (h.reading <= h.limit, most >= 0.0, margin(hint) >= 0.0);
                (pass, most)
            };
            let (a, b) = (m(a), m(b));
            a.0.cmp(&b.0).then(a.1.total_cmp(&b.1))
        });
        hits.truncate(self.rows);
    }
}

impl OwnReader for Scan {
    fn spot(
        &self,
        t: &[f64],
        y: &[Vec<f64>],
        near: Option<f64>,
        line: Option<&str>,
    ) -> Result<Spot, String> {
        if self.limits.peaks().is_some() {
            return Err(format!(
                "not with limits for the peak yet; take the peak rows out of {} for this",
                self.limits.id()
            ));
        }
        let hz = |f: f64| eng_fmt(f, "Hz").trim().to_string();
        let (near, worst) = match near {
            Some(f) => (f, None),
            None => {
                let (hits, _) = self.scan(t, y, true, &mut |_, _, _, _, _, _| {})?;
                // the sum of curves is no line of the deck
                let one = hits.iter().find(|h| h.line < self.lines.len());
                let h = one.ok_or("the test gives no reading")?;
                (h.f, Some(h.line))
            }
        };
        if self.every.is_some() {
            return Err(
                "it needs a disturbance that repeats, not a test with the key every".into(),
            );
        }
        let w = settled::find(t, &self.settled, &y[self.lines.len()..], self.period)?;
        let (lo, hi) = self.limits.range();
        let hi = fs_spec::fmin(hi, self.top);
        let b = (bands(self.limits, self.top).into_iter())
            .find(|b| (lo..=hi).contains(&near) && (b.f0..=b.f1).contains(&near))
            .ok_or_else(|| format!("the test reads from {} to {}", hz(lo), hz(hi)))?;
        let (t0, t1) = self.window(&w, &b).map_err(
            |_| "the settled part of the run is too short for the receiver; make settle longer",
        )?;
        if resolution(t, t0, t1, b.f1).f_resolved < near {
            return Err(format!("the time step is too large for {}", hz(near)));
        }
        let rate = 1.0 / w.cycles.period;
        let several = (rate <= b.rbw).then_some(b.rbw);
        let ends = (fs_spec::fmax(b.f0, lo), fs_spec::fmin(b.f1, hi));
        let inside = |f: &f64| (ends.0..=ends.1).contains(f) && (*f - near).abs() <= b.rbw;
        let nearest = (near / rate).round();
        let freqs: Vec<f64> = match (several, line) {
            (Some(_), _) => vec![near],
            // the same one again
            (_, Some(_)) => vec![nearest * rate],
            _ => {
                let far = (b.rbw / rate).ceil() as i32;
                (-far..=far)
                    .map(|k| (nearest + f64::from(k)) * rate)
                    .collect()
            }
        };
        let mut best: Option<Spot> = None;
        for (i, l) in self.lines.iter().enumerate() {
            if worst.is_some_and(|w| w != i) || line.is_some_and(|n| n != l.name) {
                continue;
            }
            let mut rx = self
                .receiver(t, &y[i], (t0, t1), b, periods(&b, w.cycles.period))
                .ok_or("the window has too many points for the receiver")?;
            for &f in freqs.iter().filter(|f| inside(f)) {
                let r = match several {
                    Some(_) => rx.peak_search(f, true),
                    None => rx.read(f, true),
                };
                let (Some(add), Some(limit)) = (l.add(r.freq), self.limit(r.freq)) else {
                    continue;
                };
                let reading = dbu_of_peak(r.qp) + add;
                if best.as_ref().is_none_or(|b| reading > b.reading) {
                    best = Some(Spot {
                        line: l.name.clone(),
                        signal: l.signal.clone(),
                        add,
                        pair: (self.pair)
                            .map(|(a, b)| [a, b].map(|k| self.lines[k].signal.clone())),
                        freq: r.freq,
                        reading,
                        limit: match limit.qp.is_finite() {
                            true => limit.qp,
                            false => limit.avg.unwrap_or(limit.qp),
                        },
                        average_limit: limit.avg,
                        unit: self.unit,
                        period: w.cycles.period,
                        several,
                    });
                }
            }
        }
        best.ok_or_else(|| {
            format!(
                "no line of the spectrum within {} of {}: they are multiples of {}",
                hz(b.rbw),
                hz(near),
                hz(rate)
            )
        })
    }

    fn as_scan(&self) -> Option<&Scan> {
        Some(self)
    }

    fn signals(&self) -> Vec<String> {
        let lines = self.lines.iter().map(|l| l.signal.clone());
        lines.chain(self.settled.iter().cloned()).collect()
    }

    fn read(&self, t: &[f64], y: &[Vec<f64>]) -> Result<Vec<(String, f64)>, String> {
        let mut most: BTreeMap<(i32, bool, &str), Most> = BTreeMap::new();
        let (mut hits, mut gaps) = (Vec::new(), Vec::new());
        let first = self.limits.has_first() || self.limits.has_avg();
        let peaks = self.peaks();
        for s in first.then_some(self).into_iter().chain(&peaks) {
            let (h, g) = s.scan(t, y, true, &mut |line, f, qp, av, (steps, drift), rx| {
                if !s.ranges {
                    return;
                }
                let own = &s.lines[line];
                let ends = (f[0], f[f.len() - 1]);
                for (average, level) in [(false, qp), (true, av)] {
                    let limit = |f: f64| {
                        let l = s.limit(f)?;
                        let l = if average { l.avg } else { Some(l.qp) };
                        l.filter(|l| l.is_finite())
                    };
                    // the points of a range, the highest first
                    let mut all: BTreeMap<i32, Vec<usize>> = BTreeMap::new();
                    for (i, &f) in f.iter().enumerate().filter(|x| limit(*x.1).is_some()) {
                        all.entry(range(f)).or_default().push(i);
                    }
                    for (k, mut l) in all {
                        l.sort_by(|a, b| level[*b].total_cmp(&level[*a]));
                        let mut best = (f[l[0]], level[l[0]]);
                        // a tone between two points is up to RETUNE_WINDOW_DB higher
                        for &i in &l {
                            if level[i] + RETUNE_WINDOW_DB <= best.1 {
                                break;
                            }
                            // on the slope of a tone the search from its highest point finds the same
                            // peak, if that point is in this range
                            let near = |j: usize| {
                                f.get(j)
                                    .is_some_and(|&f| range(f) == k && limit(f).is_some())
                                    && level[j] > level[i]
                            };
                            if near(i + 1) || (i > 0 && near(i - 1)) {
                                continue;
                            }
                            let r = rx.peak_search(f[i], !average);
                            if range(r.freq) != k || r.freq < ends.0 || r.freq > ends.1 {
                                continue;
                            }
                            let Some(add) = own.add(r.freq) else { continue };
                            let x = dbu_of_peak(if average { r.av } else { r.qp }) + add;
                            if x > best.1 {
                                best = (r.freq, x);
                            }
                        }
                        let Some(limit) = limit(best.0) else { continue };
                        let new = Most {
                            f: best.0,
                            reading: best.1 + s.shift,
                            limit: limit + s.shift,
                            points: 0,
                            low: steps.low(best.0),
                            drift,
                        };
                        let m = most
                            .entry((k, average, s.names()[usize::from(average)]))
                            .or_insert(new);
                        if new.reading > m.reading {
                            *m = Most {
                                points: m.points,
                                ..new
                            };
                        }
                        m.points += l.len();
                    }
                }
            })?;
            hits.extend(h);
            // the first pass has the range of all limits, so it has the gaps of the peak too
            let new = |g: &(f64, f64, Gap)| gaps.is_empty() || matches!(g.2, Gap::Rest(..));
            let g: Vec<_> = g.into_iter().filter(new).collect();
            gaps.extend(g);
        }
        self.sort(&mut hits);
        let mut v = Vec::new();
        for ((k, _, what), m) in most {
            for (n, x) in [
                ("frequency", m.f),
                ("reading", m.reading),
                ("limit", m.limit),
                ("points", m.points as f64),
                ("low", m.low),
                ("drift", m.drift),
            ] {
                v.push((format!("range.{k}.{what}.{n}"), x));
            }
        }
        for (i, h) in hits.iter().enumerate() {
            let mut put = |k: &str, x: f64| v.push((format!("row.{i}.{k}"), x));
            put("line", h.line as f64);
            put("average", f64::from(u8::from(h.average)));
            if h.peak {
                put("peak", 1.0);
            }
            put("frequency", h.f);
            put("reading", h.reading + self.shift);
            put("limit", h.limit + self.shift);
            put("low", h.low);
            put("drift", h.drift);
            if let Some(rate) = h.beside {
                put("beside", rate);
            }
            if let Some(most) = h.most {
                put("most", most + self.shift);
            }
            if let Some([slow, hint]) = h.slow {
                put("slow", slow + self.shift);
                put("hint", hint + self.shift);
            }
            if let Some(silent) = h.silent {
                put("silent", silent + self.shift);
            }
            if let Some((c, d)) = h.modes {
                put("cm", c);
                put("dm", d);
            }
        }
        for (i, (f0, f1, g)) in gaps.iter().enumerate() {
            let (why, need) = match g {
                Gap::Short(s) => (0.0, *s),
                Gap::Step(s) => (1.0, *s),
                Gap::Long(s) => (2.0, *s),
                Gap::Top => (3.0, 0.0),
                Gap::Factor(line) => (4.0, *line as f64),
                Gap::Rest(line, why) => (5.0 + f64::from(*why as u8), *line as f64),
                Gap::Unread => (-1.0, 0.0),
            };
            for (k, x) in [("from", *f0), ("to", *f1), ("why", why), ("need", need)] {
                v.push((format!("gap.{i}.{k}"), x));
            }
        }
        Ok(v)
    }

    fn rows(&self, values: &[(String, f64)]) -> Vec<Row> {
        let get = |n: String| values.iter().find(|v| v.0 == n).map(|v| v.1);
        let mut out = Vec::new();
        for i in 0.. {
            let get = |k: &str| get(format!("row.{i}.{k}"));
            let (Some(line), Some(f), Some(reading), Some(limit)) =
                (get("line"), get("frequency"), get("reading"), get("limit"))
            else {
                break;
            };
            let what = if get("average") == Some(1.0) {
                "average"
            } else if get("peak").is_some() {
                "peak"
            } else {
                "quasi-peak"
            };
            let mut r = Row::in_db(what, reading, limit, self.unit);
            if self.lines.len() > 1 {
                let name = self.lines.get(line as usize).map(|l| l.name.clone());
                let sum = || "largest possible sum of the curves".into();
                r.at.push(("line".into(), name.unwrap_or_else(sum)));
            }
            r.at.push(("frequency".into(), eng_fmt(f, "Hz")));
            if let Some(rate) = get("beside") {
                r.at.push(("no harmonic of".into(), eng_fmt(rate, "Hz")));
            }
            for (k, name) in [("cm", "common mode"), ("dm", "differential mode")] {
                if let Some(v) = get(k) {
                    r.at.push((name.into(), format!("{v:.1} {}", self.unit)));
                }
            }
            let low = get("low").unwrap_or(0.0);
            let doubt = low + get("drift").unwrap_or(0.0);
            let over = |k: &str| get(k).filter(|m| limit - m < doubt);
            if r.word == Word::Fail && get("silent").is_some_and(|s| s <= limit) {
                r.word = Word::Incomplete;
                r.reason =
                    "over the limit only with what goes on between the events, and the window \
                            does not show a rest (see there)"
                        .into();
            } else if r.word == Word::Pass && limit - reading < low {
                r.word = Word::Incomplete;
                r.reason = format!(
                    "the time step can hide {low:.1} dB here, more than the margin; make max_step \
                     smaller"
                );
            } else if let Some(most) = over("most").filter(|_| r.word == Word::Pass) {
                r.word = Word::Incomplete;
                r.reason = format!(
                    "it can be up to {most:.1} {}: something here does not seem to repeat after \
                     the period, and the window is too short to average it. Give the time after \
                     which everything on the board repeats, as the key period",
                    self.unit
                );
            } else if let Some(most) = over("slow").filter(|_| r.word == Word::Pass) {
                r.word = Word::Incomplete;
                r.reason = format!(
                    "it changes slowly inside the window. If that goes on over up to 5 windows, as \
                     with two lines close together, the average can be up to {most:.1} {}. Give the \
                     time after which everything on the board repeats, as the key period",
                    self.unit
                );
            } else if let Some(most) = over("hint").filter(|_| r.word == Word::Pass) {
                r.at.push((
                    "if its slow change goes on over 20 windows (a slow beat), up to".into(),
                    format!("{most:.1} {}", self.unit),
                ));
            } else if low >= 0.5 {
                r.at.push(("may read too low by".into(), format!("{low:.1} dB")));
            }
            settled::doubt(&mut r, get("drift").unwrap_or(0.0), low);
            out.push(r);
        }
        for i in 0.. {
            let get = |k: &str| get(format!("gap.{i}.{k}"));
            let (Some(f0), Some(f1), Some(why), Some(need)) =
                (get("from"), get("to"), get("why"), get("need"))
            else {
                break;
            };
            let s = eng_fmt(need, "s");
            let name = || self.lines.get(need as usize).map_or("a line", |l| &l.name);
            if why < 0.0 {
                let mut r = Row::new("range");
                let open = self.limits.own().and_then(|t| t.unread);
                (r.word, r.reason) = (Word::Incomplete, open.unwrap_or("").into());
                out.push(r);
                continue;
            }
            if let Some(why) = Unrest::ALL.get((why as usize).wrapping_sub(5)) {
                let mut r = Row::new("rest");
                r.word = Word::Incomplete;
                r.reason = format!("{} at {}: {}", name(), eng_fmt(f0, "Hz"), why.text());
                out.push(r);
                continue;
            }
            let why = match why as u8 {
                0 => format!(
                    "the settled part of the run is shorter than the {s} this range needs; give \
                     length or make settle longer"
                ),
                1 => {
                    format!("the time step is too large; this range needs max_step = {need:.1e} s")
                }
                2 => format!(
                    "one window of {s} is too long for the receiver in this range; the disturbance \
                     has to repeat sooner"
                ),
                3 => "left out by the key to".into(),
                _ if need < self.curves as f64 => format!("{} has no value there", name()),
                _ => format!(
                    "no estimate for {}: it is longer than a third of the wavelength there",
                    name()
                ),
            };
            let mut r = Row::new("range");
            r.word = Word::Incomplete;
            r.reason = format!("{} to {}: {why}", eng_fmt(f0, "Hz"), eng_fmt(f1, "Hz"));
            out.push(r);
        }
        out
    }

    fn changes(&self, base: &[(String, f64)], with: &[(String, f64)]) -> Changes {
        let mut out = Changes::default();
        let (lo, hi) = self.limits.range();
        for k in range(lo)..=range(hi) {
            for what in ["quasi-peak", "average", "peak"] {
                let get = |v: &[(String, f64)]| {
                    let x = |n: &str| {
                        let n = format!("range.{k}.{what}.{n}");
                        v.iter().find(|v| v.0 == n).map(|v| v.1)
                    };
                    Some(Most {
                        f: x("frequency")?,
                        reading: x("reading")?,
                        limit: x("limit")?,
                        points: x("points")? as usize,
                        low: x("low")?,
                        drift: x("drift")?,
                    })
                };
                match (get(base), get(with)) {
                    (None, None) => {}
                    (Some(a), Some(b)) if a.points == b.points => out.list.push(Change {
                        what,
                        from: fs_spec::fmax(border(k), lo),
                        to: fs_spec::fmin(border(k + 1), hi),
                        unit: self.unit,
                        base: (a.f, a.reading),
                        with: (b.f, b.reading),
                        margin: fs_spec::fmin(a.limit - a.reading, b.limit - b.reading),
                        // both runs read too low by the step, never too high; each drifts its own
                        // way
                        within: fs_spec::fmax(a.low, b.low) + a.drift + b.drift,
                    }),
                    _ => out.left += 1,
                }
            }
        }
        out
    }

    fn levels_unit(&self) -> Option<&'static str> {
        Some(self.unit)
    }

    fn levels(&self, t: &[f64], y: &[Vec<f64>]) -> Result<Vec<Level>, String> {
        let currents = &y[self.lines.len()..];
        let rate = match self.every {
            // between the events the lines rest: no comb to tell apart
            Some(_) => 0.0,
            None => 1.0 / (settled::find(t, &self.settled, currents, self.period)?.cycles).period,
        };
        let mut out = Vec::new();
        self.scan(t, y, false, &mut |line, f, _, _, _, rx| {
            let (band, own) = (rx.band, &self.lines[line]);
            let one = rate > 3.0 * band.rbw;
            let at: Vec<f64> = match one {
                true => ((f[0] / rate).ceil() as i32..=(f[f.len() - 1] / rate) as i32)
                    .map(|k| f64::from(k) * rate)
                    .collect(),
                false => f.to_vec(),
            };
            for r in rx.read_many(&at, true, 1) {
                let peak = (self.limits.peaks()).and_then(|p| Some(limit_at(p, r.freq)?.qp));
                let limit = self.limit(r.freq);
                let first = limit.map(|l| l.qp).filter(|l| l.is_finite());
                let limit = [peak.or(first), first, limit.and_then(|l| l.avg)];
                let Some(add) = own
                    .add(r.freq)
                    .filter(|_| limit.iter().any(Option::is_some))
                else {
                    continue;
                };
                out.push(Level {
                    line: own.name.clone(),
                    f: r.freq,
                    k: one.then(|| (r.freq / rate).round()),
                    band,
                    db: [r.pk, r.qp, r.av].map(|v| dbu_of_peak(v) + add + self.shift),
                    limit: limit.map(|l| Some(l? + self.shift)),
                });
            }
        })?;
        let number = |l: &Level| l.db[1..].iter().all(|v| v.is_finite());
        let all = out.iter().all(number).then_some(out);
        all.ok_or_else(|| "the receiver gave no number".into())
    }

    fn spectra(&self, t: &[f64], y: &[Vec<f64>]) -> Vec<Spectrum> {
        let mut out: Vec<Spectrum> = (self.lines.iter())
            .map(|l| Spectrum {
                title: format!("line {}", l.name),
                unit: self.unit,
                curves: vec![
                    (self.names()[0].into(), Vec::new()),
                    (self.names()[1].into(), Vec::new()),
                ],
                limits: Vec::new(),
            })
            .collect();
        let shift = self.shift;
        let done = self.scan(t, y, true, &mut |line, f, qp, av, _, _| {
            for (c, v) in out[line].curves.iter_mut().zip([qp, av]) {
                c.1.extend(f.iter().zip(v).map(|(f, v)| (*f, v + shift)));
            }
        });
        if done.is_err() {
            return Vec::new();
        }
        let (lo, hi) = self.limits.range();
        // the limits on a grid fine enough for a straight line over log f, with their breaks
        let mut at = |name: &str, get: &dyn Fn(Limit) -> Option<f64>| {
            let n = 800;
            let ratio = log10(hi / lo) / n as f64;
            let line: Vec<Option<(f64, f64)>> = (0..=n)
                .map(|i| match i {
                    0 => lo,
                    i if i == n => hi,
                    i => lo * fs_libm::pow(10.0, ratio * i as f64),
                })
                .map(|f| Some((f, get(self.limit(f)?)? + shift)).filter(|p| p.1.is_finite()))
                .collect();
            // limits of the user can have holes
            for part in line.split(Option::is_none).filter(|p| !p.is_empty()) {
                let part: Vec<(f64, f64)> = part.iter().flatten().copied().collect();
                for s in &mut out {
                    s.limits.push((name.into(), part.clone()));
                }
            }
        };
        at(&format!("{} limit", self.names()[0]), &|l| Some(l.qp));
        at("average limit", &|l| l.avg);
        for (s, p) in (out.iter_mut()).zip(self.peaks().iter().flat_map(|p| p.spectra(t, y))) {
            s.curves.extend(p.curves.into_iter().take(1));
            s.limits.extend(p.limits);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::{PI, SQRT_2};

    fn scan(rows: usize, ranges: bool) -> Scan {
        Scan {
            lines: vec![Line::new("l", "V(l)")],
            pair: None,
            settled: vec!["I(l)".into()],
            period: Some(200e-6),
            every: None,
            limits: LimitClass::Cispr32B,
            shift: 0.0,
            unit: "dBuV",
            top: f64::INFINITY,
            curves: 0,
            rows,
            ranges,
        }
    }

    /// The number of rows does not decide: 46.3 dBuV between two points of the scan, twelve
    /// tones of 45.8 on them, against 46.
    #[test]
    fn rows_do_not_decide() {
        let mut list = vec![(1.07e6, 46.3)];
        list.extend((0..12).map(|k| (1.5e6 + 90e3 * f64::from(k), 45.8)));
        let n = 160_000;
        let t: Vec<f64> = (0..=n).map(|i| f64::from(i) * 10e-9).collect();
        let y: Vec<f64> = (t.iter())
            .map(|t| {
                (list.iter())
                    .map(|(f, db)| {
                        SQRT_2
                            * 1e-6
                            * fs_libm::pow(10.0, db / 20.0)
                            * fs_libm::sin(2.0 * PI * f * t)
                    })
                    .sum()
            })
            .collect();
        let i: Vec<f64> = (t.iter())
            .map(|t| fs_libm::sin(2.0 * PI * 5e3 * t))
            .collect();
        for rows in [1, 6, 20] {
            let s = scan(rows, false);
            let v = s.read(&t, &[y.clone(), i.clone()]).unwrap();
            let r = s.rows(&v);
            assert_eq!(r[0].word, Word::Fail, "{rows}: {r:?}");
            assert!((r[0].margin_db.unwrap() + 0.3).abs() < 0.02, "{r:?}");
        }
    }

    /// A tone that only moves by half a step of the scan has not changed, and the modes of
    /// an average row are averages: 1 ms of a tone in every 5 ms has an average 14 dB
    /// below its quasi-peak or more.
    #[test]
    fn exact_peaks_per_range() {
        let n = 160_000;
        let t: Vec<f64> = (0..=n).map(|i| f64::from(i) * 10e-9).collect();
        let tone = |f: f64| -> Vec<f64> {
            (t.iter())
                .map(|t| 1e-4 * fs_libm::sin(2.0 * PI * f * t))
                .collect()
        };
        let i = tone(5e3).iter().map(|x| 1e4 * x).collect::<Vec<f64>>();
        let s = scan(6, true);
        // points of the scan are at 1.050 and 1.0545 MHz
        let [a, b] = [1.05e6, 1.07e6].map(|f| s.read(&t, &[tone(f), i.clone()]).unwrap());
        let c = s.changes(&a, &b);
        let k = c.list.iter().find(|c| c.from <= 1.06e6 && c.to > 1.06e6);
        let k = k.unwrap_or_else(|| panic!("{:?}", c.list));
        assert!((k.base.1 - k.with.1).abs() < 0.03, "{k:?}");
        assert!((k.base.1 - dbu_of_peak(1e-4)).abs() < 0.03, "{k:?}");

        let mut two = scan(6, false);
        two.lines = vec![Line::new("l", "V(l)"), Line::new("n", "V(n)")];
        two.pair = Some((0, 1));
        // on for a fifth of every period
        let gated: Vec<f64> = (t.iter().zip(tone(1.5e6)))
            .map(|(t, y)| if (t / 200e-6).fract() < 0.2 { y } else { 0.0 })
            .collect();
        let v = two.read(&t, &[gated.clone(), gated, i]).unwrap();
        let get = |k: &str| v.iter().find(|x| x.0 == k).map(|x| x.1);
        for r in 0..2 {
            // both lines the same: all of it is common mode
            let of = |k: &str| get(&format!("row.{r}.{k}")).unwrap();
            assert!((of("cm") - of("reading")).abs() < 0.01, "{v:?}");
        }
    }

    /// The levels are read without the scan, and are the same bits as after it: a board with single
    /// lines on two wires, and one whose lines are too close for that.
    #[test]
    fn levels_need_no_scan() {
        let t: Vec<f64> = (0..=80_000).map(|i| f64::from(i) * 20e-9).collect();
        let wave = |n: usize, late: usize| -> Vec<f64> {
            let on = |i: usize| (i + late) % n < 3 * n / 10;
            let level = |i: usize| [1e-4, 2e-3][usize::from(on(i))];
            (0..t.len()).map(level).collect()
        };
        // samples per period: 250 kHz and 5 kHz
        for (n, single) in [(200, true), (10_000, false)] {
            let mut s = scan(6, false);
            s.lines = vec![Line::new("l", "V(l)"), Line::new("n", "V(n)")];
            (s.pair, s.period) = (Some((0, 1)), Some(t[n]));
            let y = [wave(n, 0), wave(n, 2 * n / 5), wave(n, 0)];
            let quick = s.levels(&t, &y).unwrap();
            let one = quick.iter().filter(|l| l.k.is_some()).count();
            assert_eq!(one, if single { quick.len() } else { 0 });
            // a step of 20 ns shows up to 25 MHz: 99 lines of 250 kHz on each wire
            assert!(quick.len() >= 198, "{}", quick.len());
            let mut seen = 0;
            s.scan(&t, &y, true, &mut |line, _, _, _, _, rx| {
                let (name, f0) = (&s.lines[line].name, rx.band.f0);
                let own = |l: &&Level| l.line == *name && l.band.f0 == f0;
                for l in quick.iter().filter(own) {
                    let r = rx.read(l.f, true);
                    let db = [r.pk, r.qp, r.av].map(|v| dbu_of_peak(v).to_bits());
                    assert_eq!(l.db.map(f64::to_bits), db, "{} Hz", l.f);
                    seen += 1;
                }
            })
            .unwrap();
            assert_eq!(seen, quick.len());
        }
    }

    /// Two runs drift each in its own way; the time step takes from both.
    #[test]
    fn a_difference_is_as_uncertain_as_both() {
        let run = |low: f64, drift: f64| -> Vec<(String, f64)> {
            let k = range(1e6);
            [
                ("frequency", 1e6),
                ("reading", 40.0),
                ("limit", 56.0),
                ("points", 100.0),
                ("low", low),
                ("drift", drift),
            ]
            .iter()
            .map(|(n, x)| (format!("range.{k}.quasi-peak.{n}"), *x))
            .collect()
        };
        let c = scan(6, true).changes(&run(0.2, 0.5), &run(0.3, 0.4));
        assert_eq!(c.list.len(), 1);
        assert!((c.list[0].within - 1.2).abs() < 1e-12, "{:?}", c.list[0]);
    }
}

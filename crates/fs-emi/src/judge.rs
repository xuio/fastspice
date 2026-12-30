//! Whether a trace can be over a limit anywhere in a band.
//!
//! The rows of a table are for reading; the verdict looks at every reading: the
//! points of the scan, the ends and steps of the limits, and wherever a line between two points
//! could still reach the limit, points close enough to see it. A reading that passes by less than
//! it may be too low is no pass, and neither is an average that the window cannot tell from one
//! above the limit ([`Receiver::range`]).

use crate::limits::{FinalRow, LimitClass, dbu_of_peak, final_row, limit_at};
use crate::rx::{Band, Reading, Receiver, scan_freqs};

/// A tone halfway between two points of a scan with a step of 1 RBW reads this much too low
/// (dB): the filter takes 6.02 dB at RBW / 2 and grows with the square.
const BETWEEN: f64 = 6.03;
/// The search goes on with steps of 1/8 and 1/64 of the scan step. Then a tone reads at most
/// 0.4 mdB too low.
const FINER: [f64; 2] = [8.0, 8.0];
/// The quasi-peak reading is taken where the peak, which is never lower, comes this close (dB) to
/// what matters.
const SLACK: f64 = 0.5;
/// The highest mean of a part of the window is at most this much (dB) above the peak: the ends of
/// the window are read with less than the whole filter.
const PARTS: f64 = 1.0;

/// How a trace is judged.
pub struct Judge<'a> {
    pub limits: LimitClass,
    /// The detectors that were asked for.
    pub qp: bool,
    pub av: bool,
    /// Added to the readings (dB); no reading where it has no value.
    pub add: &'a dyn Fn(f64) -> Option<f64>,
    /// How much too low (dB) a reading at this frequency can be.
    pub low: &'a dyn Fn(f64) -> f64,
    /// Lowest and highest frequency.
    pub range: (f64, f64),
    pub threads: usize,
}

/// What a trace has at worst.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Found {
    /// The smallest margin.
    pub worst: Option<FinalRow>,
    /// The smallest margin that is no pass, because the reading may be too low by more than it.
    pub hidden: Option<FinalRow>,
    /// An average that passes although the window allows one over the limit, and that one (dB).
    pub open: Option<(FinalRow, f64)>,
    /// The same when the window is a part of a slow beat of up to [`crate::swell::DOUBT`] windows
    pub slow: Option<(FinalRow, f64)>,
    /// And of up to [`crate::swell::HINT`] windows: no doubt, but worth to be said.
    pub hint: Option<(FinalRow, f64)>,
    /// Without the average detector: the quasi-peak is not below the average limit here, so nobody
    /// knows whether the average is.
    pub unasked: Option<f64>,
    /// The receiver gave no number here.
    pub no_number: Option<f64>,
}

impl Found {
    pub fn fails(&self) -> bool {
        self.worst.is_some_and(|w| !w.pass)
    }

    /// Both of two bands or lines.
    pub fn and(self, o: Found, low: &dyn Fn(f64) -> f64) -> Found {
        let least = |a: Option<FinalRow>, b: Option<FinalRow>, m: &dyn Fn(&FinalRow) -> f64| {
            a.into_iter()
                .chain(b)
                .reduce(|a, b| if m(&b) < m(&a) { b } else { a })
        };
        Found {
            worst: least(self.worst, o.worst, &|r| r.margin()),
            hidden: least(self.hidden, o.hidden, &|r| r.margin() - low(r.f)),
            open: most_over(self.open, o.open),
            slow: most_over(self.slow, o.slow),
            hint: most_over(self.hint, o.hint),
            unasked: self.unasked.or(o.unasked),
            no_number: self.no_number.or(o.no_number),
        }
    }
}

/// The average that could be over its limit by more.
fn most_over(a: Option<(FinalRow, f64)>, b: Option<(FinalRow, f64)>) -> Option<(FinalRow, f64)> {
    let over = |x: &(FinalRow, f64)| x.1 - x.0.av_limit.unwrap_or(f64::INFINITY);
    (a.into_iter().chain(b)).reduce(|a, b| if over(&b) > over(&a) { b } else { a })
}

/// The points at which `b` is read between `lo` and `hi`: the scan, and the ends and steps of the
/// limits.
pub fn points(b: &Band, limits: LimitClass, (lo, hi): (f64, f64)) -> Vec<f64> {
    let inside = |f: &f64| *f >= b.f0 && *f <= b.f1 && *f >= lo && *f <= hi;
    let mut v: Vec<f64> = (scan_freqs(b).into_iter())
        .chain(limits.breaks())
        .chain([lo, hi])
        .filter(inside)
        .collect();
    thin(&mut v, 1e-6 * b.rbw);
    v
}

/// Sorts the points and leaves out those closer to the last one than `d`.
fn thin(v: &mut Vec<f64>, d: f64) {
    v.sort_by(f64::total_cmp);
    v.dedup_by(|b, a| *b - *a <= d);
}

/// A reading and the highest averages (sine peaks) that the window allows ([`Range::most`],
/// [`Range::slow`]); `NaN`: not needed, all are too far below the limit of the average.
///
/// [`Range::most`]: crate::rx::Range::most
/// [`Range::slow`]: crate::rx::Range::slow
type Read = (Reading, [f64; 3]);
const FAR: [f64; 3] = [f64::NAN; 3];

impl Judge<'_> {
    /// The reading in dB against its limits; the detectors that nobody asked for are left out.
    /// `None`: no detector has a limit here.
    fn row(&self, r: &Reading) -> Option<FinalRow> {
        let add = (self.add)(r.freq)?;
        let qp = (self.qp && r.qp.is_finite()).then(|| dbu_of_peak(r.qp) + add);
        let av = self.av.then(|| dbu_of_peak(r.av) + add);
        final_row(self.limits, r.freq, qp, av).filter(|r| r.margin() < f64::INFINITY)
    }

    /// Margin of the peak to what the quasi-peak is held against: its limit, and without the
    /// average detector that of the average, which is never above the quasi-peak.
    fn peak(&self, r: &Reading) -> f64 {
        match (limit_at(self.limits, r.freq), (self.add)(r.freq)) {
            (Some(l), Some(add)) => {
                let limit = match l.avg {
                    Some(a) if !self.av && a < l.qp => a,
                    _ => l.qp,
                };
                limit - dbu_of_peak(r.pk) - add
            }
            _ => f64::INFINITY,
        }
    }

    /// Readings at `freqs`, the quasi-peak only where the peak comes closer to its limit than
    /// `near` dB.
    fn read(&self, rx: &mut Receiver, freqs: &[f64], near: f64) -> Vec<Read> {
        let mut out = rx.read_many(freqs, false, self.threads);
        if self.qp {
            let at: Vec<usize> = (0..out.len())
                .filter(|&i| {
                    let low = (self.low)(out[i].freq);
                    // not a number counts as near
                    let far = self.peak(&out[i]) - low > near + SLACK;
                    !far
                })
                .collect();
            let f: Vec<f64> = at.iter().map(|&i| out[i].freq).collect();
            for (i, r) in at.into_iter().zip(rx.read_many(&f, true, self.threads)) {
                out[i] = r;
            }
        }
        self.ranges(rx, out, near)
    }

    /// Limit of the average minus what the window allows it to be (dB).
    fn room(&self, f: f64, most: f64) -> Option<f64> {
        let limit = limit_at(self.limits, f)?.avg?;
        Some(limit - dbu_of_peak(most) - (self.add)(f)?)
    }

    /// Looks at what the window says about the averages that could matter; one that is certainly
    /// higher than its reading is raised.
    fn ranges(&self, rx: &mut Receiver, readings: Vec<Reading>, near: f64) -> Vec<Read> {
        let mut look = |mut r: Reading| {
            let low = (self.low)(r.freq);
            let close = |m: f64| m - low < near + PARTS;
            let near = |v: f64| self.room(r.freq, v).is_some_and(close);
            if self.av && (near(r.pk) || near(r.reach)) {
                if let Some(x) = rx.range(r.freq) {
                    if x.least > r.av {
                        r.av = x.least;
                    }
                    return (r, [x.most, x.slow[0], x.slow[1]]);
                }
            }
            (r, FAR)
        };
        readings.into_iter().map(&mut look).collect()
    }

    fn note(&self, found: &mut Found, readings: &[Read]) {
        for (r, most) in readings {
            let (Some(l), Some(add)) = (limit_at(self.limits, r.freq), (self.add)(r.freq)) else {
                continue;
            };
            if !(r.pk.is_finite() && r.av.is_finite() && add.is_finite()) {
                found.no_number.get_or_insert(r.freq);
                continue;
            }
            // the peak where the quasi-peak was not needed
            let qp = dbu_of_peak(if r.qp.is_finite() { r.qp } else { r.pk }) + add;
            let low = (self.low)(r.freq);
            if !self.av && l.avg.is_some_and(|l| qp > l - low) {
                found.unasked.get_or_insert(r.freq);
            }
            let Some(row) = self.row(r) else { continue };
            let over = |most: f64| {
                let over = row.pass && self.room(r.freq, most).is_some_and(|m| m < low);
                over.then(|| (row, dbu_of_peak(most) + add))
            };
            let one = Found {
                open: over(most[0]),
                slow: over(most[1]),
                hint: over(most[2]),
                worst: Some(row),
                hidden: (row.pass && row.margin() < (self.low)(r.freq)).then_some(row),
                ..Found::default()
            };
            *found = found.and(one, self.low);
        }
    }

    /// Reads `rx` at [`points`]; `scan`: readings it already gave, with every detector.
    pub fn search(&self, rx: &mut Receiver, scan: &[Reading]) -> Found {
        let b = rx.band;
        // what a line between two points a step of `s` apart can be higher than both (dB)
        let between = |s: f64| 1.1 * BETWEEN * (s / b.rbw) * (s / b.rbw);
        let mut step = b.step;
        let mut near = between(step);
        let have: Vec<f64> = scan.iter().map(|r| r.freq).collect();
        let rest: Vec<f64> = (points(&b, self.limits, self.range).into_iter())
            .filter(|f| have.binary_search_by(|h| h.total_cmp(f)).is_err())
            .collect();
        let mut readings = self.read(rx, &rest, near);
        let scan = (scan.iter().copied())
            .filter(|r| r.freq >= self.range.0 && r.freq <= self.range.1)
            .collect();
        readings.extend(self.ranges(rx, scan, near));
        let mut found = Found::default();
        self.note(&mut found, &readings);
        for finer in FINER {
            if found.fails() {
                break;
            }
            let close = |(r, most): &Read| {
                let Some(m) = self.row(r).map(|r| r.margin()) else {
                    return false;
                };
                // a higher average can turn out to be the certain one
                let m = (most[..2].iter())
                    .filter_map(|v| self.room(r.freq, *v))
                    .fold(m, |m, x| if x < m { x } else { m });
                // once a reading is known to be no pass, only a fail can change the verdict
                let low = if found.hidden.is_some() {
                    0.0
                } else {
                    (self.low)(r.freq)
                };
                m - low < near
            };
            let fine = step / finer;
            let mut at: Vec<f64> = (readings.iter())
                .filter(|r| close(r))
                .flat_map(|(r, _)| {
                    let n = (finer / 2.0) as i32;
                    (-n..=n)
                        .filter(|k| *k != 0)
                        .map(|k| r.freq + f64::from(k) * fine)
                })
                .filter(|f| *f >= b.f0 && *f <= b.f1 && *f >= self.range.0 && *f <= self.range.1)
                .collect();
            thin(&mut at, 0.01 * fine);
            if at.is_empty() {
                break;
            }
            step = fine;
            near = between(step);
            readings = self.read(rx, &at, near);
            self.note(&mut found, &readings);
        }
        // the rows are shown: with both detectors
        let open = [&mut found.open, &mut found.slow, &mut found.hint];
        let open = (open.into_iter().flatten()).map(|o| &mut o.0);
        for r in ([found.worst.as_mut(), found.hidden.as_mut()].into_iter())
            .flatten()
            .chain(open)
        {
            if self.qp && r.qp.is_none() {
                let full = rx.read(r.f, true);
                for (x, _) in self.ranges(rx, vec![full], near) {
                    *r = self.row(&x).unwrap_or(*r);
                }
            }
        }
        found
    }
}

/// Puts `worst` into the rows of a table (sorted by frequency, at most `n`) when they do not show
/// it; it replaces the row of the same line, if there is one within `near` Hz.
pub fn show(rows: &mut Vec<FinalRow>, worst: &FinalRow, n: usize, near: f64) {
    let least = |a: &FinalRow, b: &FinalRow| a.margin().total_cmp(&b.margin());
    if (rows.iter().min_by(|a, b| least(a, b))).is_some_and(|r| !worst.worse_than(r)) {
        return;
    }
    rows.retain(|r| (r.f - worst.f).abs() > near);
    rows.push(*worst);
    rows.sort_by(least);
    rows.truncate(n);
    rows.sort_by(|a, b| a.f.total_cmp(&b.f));
}

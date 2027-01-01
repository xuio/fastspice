//! One receiver measurement of one trace over one window: the pre-scan over the selected bands,
//! the final table with re-tune against the limits, the time-step resolution check and a
//! verdict. Same pipeline as the web view (fftview.ts): bands in A, B, C, D order, the scans
//! concatenated, a final-table point re-tuned in the last band whose range holds it.

use crate::judge::{Found, Judge, points, show};
use crate::limits::{Detector, FinalRow, LimitClass, Retuned, dbu_of_peak, final_table, limit_at};
use crate::rare::{self, unrest};
use crate::record::{Record, even_step, max_step};
use crate::rx::{
    BAND_A, BAND_B, Band, MAX_RECORD, QpModel, Reading, Receiver, periodic_record, scan_freqs,
};
use crate::swell::{DOUBT, HINT};
use std::f64::consts::PI;

/// Detectors to run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Detectors {
    pub pk: bool,
    pub qp: bool,
    pub av: bool,
}

impl Detectors {
    /// Comma list of `pk`/`peak`, `qp`, `av`/`avg`.
    pub fn parse(s: &str) -> Option<Detectors> {
        let mut d = Detectors {
            pk: false,
            qp: false,
            av: false,
        };
        for w in s.split(',').map(str::trim).filter(|w| !w.is_empty()) {
            match w.to_ascii_lowercase().as_str() {
                "pk" | "peak" => d.pk = true,
                "qp" => d.qp = true,
                "av" | "avg" | "average" => d.av = true,
                _ => return None,
            }
        }
        (d.pk || d.qp || d.av).then_some(d)
    }
}

/// Measurement options.
#[derive(Clone, Debug)]
pub struct Options {
    /// Bands in scan order; `None` = automatic: A when the window is long enough (5 / 200 Hz =
    /// 25 ms), and B (the web view's choice); only A (always tried) for limits below 150 kHz.
    pub bands: Option<Vec<Band>>,
    /// Scan step override (Hz); default RBW / 2 per band.
    pub step: Option<f64>,
    pub det: Detectors,
    /// Quasi-peak model.
    pub qp_model: QpModel,
    /// Limits for the final table and the verdict (`None`: readings only).
    pub limits: Option<LimitClass>,
    /// Rows of the final table; the verdict does not depend on it.
    pub rows: usize,
    /// The window is so many whole periods of a repeating signal: its ends fit together and are
    /// not faded ([`crate::record`]); whether that is true is looked at where it matters
    /// ([`Receiver::range`]). Otherwise the readings are those of the faded window, the average is
    /// that of the window alone ([`crate::alone`]), and a PASS needs the window to pass as a whole
    /// period too.
    pub periods: Option<usize>,
    /// What the window holds comes only once in this time (s), which is longer than the window;
    /// between, the end of the window goes on ([`crate::rare`]). Not together with `periods`.
    pub every: Option<f64>,
    /// Record length cap (points).
    pub max_record: usize,
    /// Threads for the pre-scan of each band (default 1). Readings are bit-identical for every
    /// value ([`crate::rx::Receiver::read_many`]); a thread that cannot be started (e.g. wasm
    /// without threads) leaves its share to the calling thread.
    pub threads: usize,
}

impl Default for Options {
    fn default() -> Options {
        Options {
            bands: None,
            step: None,
            det: Detectors {
                pk: false,
                qp: true,
                av: true,
            },
            qp_model: QpModel::default(),
            limits: Some(LimitClass::Cispr32B),
            rows: 6,
            periods: None,
            every: None,
            max_record: MAX_RECORD,
            threads: 1,
        }
    }
}

/// Why a band was not scanned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Skip {
    /// The window is shorter than 5 / RBW.
    WindowTooShort,
    /// The record would need more than `max_record` points (window too long for the band).
    WindowTooLong,
}

/// Time-step resolution of the trace inside the window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Resolution {
    /// Largest spacing of the stored points inside the window (s).
    pub max_step: f64,
    /// Highest frequency the stored points resolve: 1 / (2 max_step) (Nyquist).
    pub f_resolved: f64,
    /// Fraction of the window covered by steps coarser than 1 / (2 f_top), f_top = the top of the
    /// highest scanned band.
    pub coarse_fraction: f64,
    /// f_top used for `coarse_fraction`.
    pub f_top: f64,
    /// All steps are equal: what the straight lines between the points take from a tone is given
    /// back.
    pub even: bool,
}

impl Resolution {
    /// How many dB a tone of `f` can still read too low ([`droop`]).
    pub fn low(&self, f: f64) -> f64 {
        // equal steps: the third part of the straight lines is given back, and nothing spills
        droop(f, self.max_step, if self.even { 2.0 / 3.0 } else { UNEVEN })
    }
}

/// With steps of different size a strong line spills into weak ones, which then lose more than
/// their own part. Measured on a V-network, edges of 20 ns, steps up to 1/8 of a period: up to
/// 1.2 times (lines 70 dB below the strongest).
pub(crate) const UNEVEN: f64 = 1.3;

/// How many dB a tone of `f` can read too low in a run whose largest step is `h` s.
///
/// The straight lines between the points take sinc^2(f h), which is 1 - (w h)^2 / 12. The
/// integration takes more from the current through a capacitor: (w h)^2 / 6 at the points
/// themselves, measured against the exact value (0.156 (w h)^2 for 1 pF into 346 ohm at 50 MHz; the
/// same in LTspice). In all that is a = (w h)^2 / 4 of the amplitude, times `part`, and
/// 8.686 (a + a^2 / 2) dB are never less than both together.
pub(crate) fn droop(f: f64, h: f64, part: f64) -> f64 {
    let x = PI * f * h;
    let a = part * x * x;
    8.686 * (a + 0.5 * a * a)
}

/// The largest time step with which [`droop`] stays below `db` at `f`, a little less.
pub(crate) fn step_for(f: f64, db: f64) -> f64 {
    let y = crate::record::larger(db, 0.01) / 8.686;
    let a = (1.0 + 2.0 * y).sqrt() - 1.0;
    0.95 * (a / UNEVEN).sqrt() / (PI * f)
}

/// Resolution of the stored points (x ascending) inside [lo, hi]: every segment overlapping the
/// window counts.
pub fn resolution(x: &[f64], lo: f64, hi: f64, f_top: f64) -> Resolution {
    let need = 1.0 / (2.0 * f_top);
    let hmax = max_step(x, lo, hi);
    let mut coarse = 0.0;
    for w in x.windows(2) {
        let (a, b) = (w[0], w[1]);
        if b > lo && a < hi && b - a > need * (1.0 + 1e-9) {
            let a2 = if a > lo { a } else { lo };
            let b2 = if b < hi { b } else { hi };
            coarse += b2 - a2;
        }
    }
    Resolution {
        max_step: hmax,
        f_resolved: if hmax > 0.0 {
            1.0 / (2.0 * hmax)
        } else {
            f64::INFINITY
        },
        coarse_fraction: if hi > lo { coarse / (hi - lo) } else { 0.0 },
        f_top,
        even: even_step(x, lo, hi).is_some(),
    }
}

/// One scanned band: the pre-scan in dBu (sine peak to RMS re 1 uV / 1 uA).
#[derive(Clone, Debug)]
pub struct BandScan {
    pub band: Band,
    pub freq: Vec<f64>,
    pub pk: Option<Vec<f64>>,
    pub qp: Option<Vec<f64>>,
    pub av: Option<Vec<f64>>,
}

/// Verdict of a line against its limits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Pass,
    Fail,
    /// No row fails, but part of the limit range was not measured or not resolved by the time
    /// step: not a PASS.
    Incomplete,
}

impl Verdict {
    pub fn as_str(self) -> &'static str {
        match self {
            Verdict::Pass => "PASS",
            Verdict::Fail => "FAIL",
            Verdict::Incomplete => "INCOMPLETE",
        }
    }
    /// The worse of two verdicts (FAIL > INCOMPLETE > PASS).
    pub fn worse(self, o: Verdict) -> Verdict {
        use Verdict::*;
        match (self, o) {
            (Fail, _) | (_, Fail) => Fail,
            (Incomplete, _) | (_, Incomplete) => Incomplete,
            _ => Pass,
        }
    }
}

/// A final-table row plus whether its frequency is resolved by the time step.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Row {
    pub row: FinalRow,
    pub resolved: bool,
}

/// Worst margin of one detector over the scan and the steps of the limits (not re-tuned).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Worst {
    pub det: &'static str,
    pub margin: f64,
    pub f: f64,
}

/// Result of one measurement.
#[derive(Clone, Debug)]
pub struct Measurement {
    pub window: (f64, f64),
    pub scans: Vec<BandScan>,
    pub skipped: Vec<(Band, Skip)>,
    /// So much of either end of the window is faded (s); 0 for a whole number of periods.
    pub faded: f64,
    pub resolution: Resolution,
    /// Final table (empty without limits or without QP / AVG).
    pub rows: Vec<Row>,
    /// Pre-scan worst margins per limited detector (QP vs QP limit, AVG vs AVG limit).
    pub worst: Vec<Worst>,
    /// `None` without limits.
    pub verdict: Option<Verdict>,
    /// Human-readable notices (resolution, skipped bands, incomplete coverage).
    pub notices: Vec<String>,
    /// The peak against its limits, with the peak in the rows as `qp`.
    pub peaks: Option<Box<Measurement>>,
}

fn eng(v: f64, unit: &str) -> String {
    let a = v.abs();
    let (s, p) = if a >= 1e9 {
        (1e-9, "G")
    } else if a >= 1e6 {
        (1e-6, "M")
    } else if a >= 1e3 {
        (1e-3, "k")
    } else if a >= 1.0 || a == 0.0 {
        (1.0, "")
    } else if a >= 1e-3 {
        (1e3, "m")
    } else if a >= 1e-6 {
        (1e6, "u")
    } else if a >= 1e-9 {
        (1e9, "n")
    } else {
        (1e12, "p")
    };
    let x = v * s;
    let t = format!("{x:.3}");
    let t = t.trim_end_matches('0').trim_end_matches('.');
    format!("{t} {p}{unit}")
}

/// Engineering notation used in notices and tables ("16.7 ns", "25 MHz").
pub fn eng_fmt(v: f64, unit: &str) -> String {
    eng(v, unit)
}

/// Measure trace y(x) (x ascending, e.g. one `.step` run of a transient) over [lo, hi].
/// `limited`: whether the limits apply to this trace (a LISN line voltage; not CM / DM, not a
/// current).
pub fn measure(x: &[f64], y: &[f64], lo: f64, hi: f64, o: &Options, limited: bool) -> Measurement {
    let peaks = o.limits.filter(|_| limited).and_then(LimitClass::peaks);
    let Some(peaks) = peaks else {
        return one(x, y, lo, hi, o, limited);
    };
    let other = o.limits.is_some_and(|c| c.has_first() || c.has_avg());
    let mut m = one(x, y, lo, hi, o, other);
    let with = Options {
        limits: Some(peaks),
        det: Detectors {
            pk: false,
            qp: true,
            av: false,
        },
        qp_model: QpModel::Peak,
        ..o.clone()
    };
    let p = one(x, y, lo, hi, &with, true);
    m.verdict = (m.verdict.into_iter().chain(p.verdict)).reduce(Verdict::worse);
    let more = p.notices.iter().filter(|n| !m.notices.contains(n));
    m.notices.extend(more.cloned().collect::<Vec<_>>());
    m.peaks = Some(Box::new(p));
    m
}

/// [`measure`] against the limits of the quasi-peak and the average.
fn one(x: &[f64], y: &[f64], lo: f64, hi: f64, o: &Options, limited: bool) -> Measurement {
    let period = hi - lo;
    let least = |b: &Band| match o.every {
        Some(_) => rare::shortest(b),
        None => 5.0 / b.rbw,
    };
    let whole = |c: LimitClass| c.own().is_some() || c.range().0 < BAND_B.f0;
    let bands: Vec<Band> = match &o.bands {
        Some(b) => b.clone(),
        // limits below 150 kHz: band A is the measurement, so a window too short for it is a
        // reported skip (and an INCOMPLETE verdict), not silently dropped
        None if o.limits.is_some_and(whole) => match o.limits {
            Some(LimitClass::Table(t)) => t.bands(),
            _ => vec![BAND_A],
        },
        None => [BAND_A, BAND_B]
            .into_iter()
            .filter(|b| b.id != 'A' || period >= least(b))
            .collect(),
    };
    let bands: Vec<Band> = bands
        .into_iter()
        .map(|mut b| {
            if let Some(s) = o.step {
                b.step = s;
            }
            b
        })
        .collect();
    let mut scans = vec![];
    let mut skipped = vec![];
    // per scanned band: the receiver, the window as a whole period, the readings of every point
    let mut rxs: Vec<(Receiver, Option<Record>, Vec<Reading>)> = vec![];
    let with_qp = o.det.qp;
    let limits = o.limits.filter(|_| limited);
    for b in &bands {
        if period < least(b) {
            skipped.push((*b, Skip::WindowTooShort));
            continue;
        }
        let ring = periodic_record(x, y, lo, hi, b.fmax(), o.max_record);
        let made = match o.periods {
            _ if o.every.is_some() => Receiver::new(&ring.faded(), *b)
                .zip(o.every)
                .and_then(|(r, t)| Some((r.every(t)?, None))),
            Some(n) => Receiver::new(&ring, *b).map(|r| (r.repeats(ring, n), None)),
            None => {
                let faded = ring.faded();
                Receiver::new(&faded, *b).map(|r| (r.alone(&faded), Some(ring)))
            }
        };
        let Some((rx, ring)) = made else {
            skipped.push((*b, Skip::WindowTooLong));
            continue;
        };
        let mut rx = rx.with_qp(o.qp_model);
        let grid = scan_freqs(b);
        let more: Vec<f64> = match limits {
            Some(c) => (points(b, c, c.range()).into_iter())
                .filter(|f| !grid.iter().any(|g| g == f))
                .collect(),
            None => vec![],
        };
        let res = rx.read_many(&grid, with_qp, o.threads);
        let db = |v: fn(&Reading) -> f64| res.iter().map(|r| dbu_of_peak(v(r))).collect();
        scans.push(BandScan {
            band: *b,
            freq: grid,
            pk: o.det.pk.then(|| db(|r| r.pk)),
            qp: o.det.qp.then(|| db(|r| r.qp)),
            av: o.det.av.then(|| db(|r| r.av)),
        });
        let mut all = res;
        all.extend(rx.read_many(&more, with_qp, 1));
        all.sort_by(|a, b| a.freq.total_cmp(&b.freq));
        rxs.push((rx, ring, all));
    }
    let f_top = bands
        .iter()
        .fold(0.0, |a: f64, b| if b.f1 > a { b.f1 } else { a });
    let resolution = resolution(x, lo, hi, if f_top > 0.0 { f_top } else { BAND_B.f1 });
    let mut notices = vec![];
    for (b, why) in &skipped {
        notices.push(match why {
            Skip::WindowTooShort => format!(
                "band {} ({} to {}, {} RBW) needs a window of at least {}: not scanned",
                b.id,
                eng(b.f0, "Hz"),
                eng(b.f1, "Hz"),
                eng(b.rbw, "Hz"),
                eng(least(b), "s")
            ),
            Skip::WindowTooLong => format!(
                "band {}: the window {} needs more than {} record points: not scanned (use a shorter window)",
                b.id,
                eng(period, "s"),
                o.max_record
            ),
        });
    }
    for s in &scans {
        if with_qp && !s.band.has_qp() {
            // its QP readings are NaN: no limit is ever held against them
            notices.push(format!(
                "band {}: there is no quasi-peak detector above 1 GHz, use peak and average",
                s.band.id
            ));
        }
        if resolution.f_resolved < s.band.f1 {
            let lo_f = if resolution.f_resolved > s.band.f0 {
                resolution.f_resolved
            } else {
                s.band.f0
            };
            notices.push(format!(
                "UNDERSAMPLED: band {}: the largest time step in the window is {} (Nyquist {}); \
                 readings from {} to {} are not resolved (interpolated between stored points, \
                 usually too low); {:.0} % of the window has steps above {}. Rerun with \
                 .options maxstep={} or smaller (and no raw compression)",
                s.band.id,
                eng(resolution.max_step, "s"),
                eng(resolution.f_resolved, "Hz"),
                eng(lo_f, "Hz"),
                eng(s.band.f1, "Hz"),
                100.0 * resolution.coarse_fraction,
                eng(1.0 / (2.0 * resolution.f_top), "s"),
                eng(1.0 / (2.0 * s.band.f1), "s"),
            ));
        }
    }
    // every point of every band (web view order)
    let all: Vec<Reading> = rxs.iter().flat_map(|r| r.2.iter().copied()).collect();
    let freq: Vec<f64> = all.iter().map(|r| r.freq).collect();
    let db =
        |v: fn(&Reading) -> f64| -> Vec<f64> { all.iter().map(|r| dbu_of_peak(v(r))).collect() };
    let qp = o.det.qp.then(|| db(|r| r.qp));
    let av = o.det.av.then(|| db(|r| r.av));
    let mut rows = vec![];
    let mut worst = vec![];
    let mut verdict = None;
    if let Some(cls) = limits {
        let first = match cls.first() {
            Detector::Peak => "PK",
            _ => "QP",
        };
        for (name, lv, which) in [(first, &qp, true), ("AVG", &av, false)] {
            let Some(lv) = lv else { continue };
            if let Some((m, f)) = crate::limits::worst_margin(&freq, lv, |f| {
                crate::limits::limit_at(cls, f).and_then(|l| if which { Some(l.qp) } else { l.avg })
            }) {
                worst.push(Worst {
                    det: name,
                    margin: m,
                    f,
                });
            }
        }
        let want_qp = qp.is_some();
        let want_av = av.is_some();
        let mut retune = |f: f64| -> Option<Retuned> {
            // the shared band edge goes to the later band
            let rx = (rxs.iter_mut().rev())
                .map(|r| &mut r.0)
                .find(|r| f >= r.band.f0 && f <= r.band.f1)?;
            let r = rx.peak_search(f, want_qp);
            Some(Retuned {
                f: r.freq,
                qp: want_qp.then(|| dbu_of_peak(r.qp)),
                av: want_av.then(|| dbu_of_peak(r.av)),
            })
        };
        let mut table = final_table(
            &freq,
            qp.as_deref(),
            av.as_deref(),
            cls,
            o.rows,
            Some(&mut retune),
        );
        // above the resolved range the reading itself is in doubt, not only its size
        let low = |f: f64| {
            if f <= resolution.f_resolved {
                resolution.low(f)
            } else {
                0.0
            }
        };
        let judge = Judge {
            limits: cls,
            qp: want_qp,
            av: want_av,
            add: &|_| Some(0.0),
            low: &low,
            range: cls.range(),
            threads: o.threads,
        };
        let mut found = Found::default();
        for (rx, _, readings) in &mut rxs {
            found = found.and(judge.search(rx, readings), &low);
        }
        if let Some(w) = &found.worst {
            let step = (rxs.iter().map(|r| r.0.band))
                .find(|b| w.f >= b.f0 && w.f <= b.f1)
                .map_or(0.0, |b| b.step);
            show(&mut table, w, o.rows, step);
        }
        let mut fails = found.fails() || table.iter().any(|r| !r.pass);
        // a window that shows no rest: a fail has to be one with silence between the events too
        let mut broken = None;
        if o.every.is_some() {
            for (rx, _, readings) in &mut rxs {
                let f: Vec<f64> = readings.iter().map(|r| r.freq).collect();
                broken = broken.or(unrest(rx, &f, &|f| {
                    limit_at(cls, f).map(|l| l.avg.unwrap_or(l.qp))
                }));
            }
        }
        if fails && broken.is_some() {
            fails = rxs.iter_mut().any(|(rx, ..)| {
                rx.silent(true);
                judge.search(rx, &[]).fails()
            });
        }
        rows = table
            .into_iter()
            .map(|r| Row {
                row: r,
                resolved: r.f <= resolution.f_resolved,
            })
            .collect();
        let mut open = vec![];
        if !fails {
            open = not_covered(cls, &scans, (want_qp, want_av), &resolution);
            open.extend(in_doubt(&found, &resolution));
            open.extend(broken.map(|(f, why)| format!("at {}: {}", eng(f, "Hz"), why.text())));
        }
        // nobody said that the window is a whole period: if it is one, it must pass as well
        if !fails && open.is_empty() {
            let mut ring = Found::default();
            for (rx, rec, _) in &rxs {
                let rx = (rec.as_ref()).and_then(|r| Receiver::new(r, rx.band));
                if let Some(mut rx) = rx.map(|r| r.with_qp(o.qp_model)) {
                    ring = ring.and(judge.search(&mut rx, &[]), &low);
                }
            }
            if let Some(w) = ring.worst.filter(|w| !w.pass).or(ring.hidden) {
                open.push(format!(
                    "the first and the last {} of the window are faded, because nobody says that \
                     it is a whole period; if it is one, {} is {}. Give the time after which the \
                     signal repeats (--period)",
                    eng(Record::fade(period), "s"),
                    eng(w.f, "Hz"),
                    if w.pass {
                        format!(
                            "only {:.1} dB below the limit, less than the time step can hide",
                            w.margin()
                        )
                    } else {
                        format!("{:.1} dB over the limit", -w.margin())
                    }
                ));
            }
        }
        if let Some(o2) = found.open.filter(|_| !fails && open.is_empty()) {
            open.push(may_be_higher(&o2, o.periods));
        }
        // a slow beat shows in the rest only, when there is one
        let seen = match o.every {
            Some(_) => rare::tail(period, &bands[bands.len() - 1]),
            None => period,
        };
        if let Some(s) = found.slow.filter(|_| !fails && open.is_empty()) {
            open.push(slow_beat(&s, DOUBT, seen));
        }
        if let Some(s) = found.hint.filter(|_| !fails && open.is_empty()) {
            notices.push(format!("NOTICE: {}", slow_beat(&s, HINT, seen)));
        }
        let v = if fails {
            Verdict::Fail
        } else if open.is_empty() {
            Verdict::Pass
        } else {
            Verdict::Incomplete
        };
        notices.extend(
            open.into_iter()
                .map(|w| format!("INCOMPLETE: {w}: no PASS verdict")),
        );
        verdict = Some(v);
    }
    Measurement {
        window: (lo, hi),
        scans,
        skipped,
        faded: if o.periods.is_some() {
            0.0
        } else {
            Record::fade(period)
        },
        resolution,
        rows,
        worst,
        verdict,
        notices,
        peaks: None,
    }
}

/// Why the readings do not cover the limits.
fn not_covered(
    cls: LimitClass,
    scans: &[BandScan],
    (qp, av): (bool, bool),
    resolution: &Resolution,
) -> Vec<String> {
    let (lo, hi) = cls.range();
    let mut open = vec![];
    // the bands have to follow each other without a hole
    let mut to = lo;
    for s in scans {
        if s.band.f0 <= to && s.band.f1 > to {
            to = s.band.f1;
        }
    }
    // a detector counts only against a limit it has (AVG alone measures nothing for a class
    // without AVG limits)
    let measured = (qp || (av && cls.has_avg()))
        && to >= hi
        && (scans.iter()).all(|s| s.band.has_qp() || s.band.f0 >= hi || av);
    if !measured {
        open.push(format!(
            "the limit range {} to {} was not fully measured (needs band {} and {})",
            eng(lo, "Hz"),
            eng(hi, "Hz"),
            match cls {
                LimitClass::Table(t) => (t.bands().iter().map(|b| b.id.to_string()))
                    .collect::<Vec<_>>()
                    .join(" and "),
                _ if lo < BAND_B.f0 => "A".into(),
                _ => "B".into(),
            },
            match cls.has_avg() {
                _ if cls.first() == Detector::Peak => "the peak",
                true => "QP or AVG",
                false => "QP",
            }
        ));
        return open;
    }
    open.extend(cls.own().and_then(|t| t.unread).map(String::from));
    if !qp && cls.has_first() {
        open.push(
            "--det leaves out the quasi-peak detector, and the average says nothing about its limit"
                .into(),
        );
    }
    for s in scans {
        let b = &s.band;
        let half = 0.5 * b.rbw;
        if b.f0 < hi && b.f1 > lo && b.step > half * (1.0 + 1e-9) {
            open.push(format!(
                "band {}: a scan step of {} leaves holes, the receiver is {} wide; use a step of \
                 at most {}",
                b.id,
                eng(b.step, "Hz"),
                eng(b.rbw, "Hz"),
                eng(half, "Hz")
            ));
        }
    }
    if resolution.f_resolved < hi {
        open.push(format!(
            "no row exceeds the limits, but {} to {} is not resolved by the time step",
            eng(resolution.f_resolved, "Hz"),
            eng(hi, "Hz")
        ));
    }
    open
}

/// Why the readings are no pass although none is over a limit.
fn in_doubt(found: &Found, resolution: &Resolution) -> Vec<String> {
    let mut open = vec![];
    if let Some(f) = found.no_number {
        open.push(format!(
            "the receiver gave no number at {} (the trace has a value that is none)",
            eng(f, "Hz")
        ));
    }
    if let Some(f) = found.unasked {
        open.push(format!(
            "--det leaves out the average detector, and the quasi-peak is not below the average limit \
             at {}",
            eng(f, "Hz")
        ));
    }
    if let Some(r) = &found.hidden {
        open.push(format!(
            "at {} the margin is {:.1} dB, and with steps of {} a tone there can read up to {:.1} \
             dB too low. Rerun with .options maxstep={} or smaller",
            eng(r.f, "Hz"),
            r.margin(),
            eng(resolution.max_step, "s"),
            resolution.low(r.f),
            eng(step_for(r.f, r.margin()), "s")
        ));
    }
    open
}

/// Where `most` dB lies against the average limit of `row`.
fn beside_limit(row: &FinalRow, most: f64) -> String {
    let over = most - row.av_limit.unwrap_or(f64::NAN);
    if over < 0.0 {
        format!("only {:.1} dB below it", -over)
    } else {
        format!("{over:.1} dB over it")
    }
}

/// Why an average below the limit is no pass.
fn may_be_higher((row, most): &(FinalRow, f64), periods: Option<usize>) -> String {
    let what = format!(
        "the average at {} is {:.1} dB below the limit",
        eng(row.f, "Hz"),
        row.av_margin.unwrap_or(f64::NAN)
    );
    let size = beside_limit(row, *most);
    match periods {
        None => format!(
            "{what}, but a part of the window gives {size}, and nobody says what repeats. Give the \
             time after which the signal repeats (--period), or a longer window"
        ),
        Some(1) => format!(
            "{what}, but {size} when what is there does not repeat after the period: one period \
             cannot tell. Use a window of two periods or more"
        ),
        Some(_) => format!(
            "{what}, but something there does not repeat after the period, and with it the average \
             can be {size}. Give the period after which everything repeats, or a longer window \
             without --period"
        ),
    }
}

/// What a slow beat could make of an average below the limit.
fn slow_beat((row, most): &(FinalRow, f64), beats: f64, window: f64) -> String {
    format!(
        "the average at {} is {:.1} dB below the limit, but what is there changes slowly inside the \
         window. If it goes on like that over up to {}, as two lines close together do, the average \
         can be {}. Use a longer window (a longer .tran), or give the time after which the signal \
         repeats (--period)",
        eng(row.f, "Hz"),
        row.av_margin.unwrap_or(f64::NAN),
        eng(beats * window, "s"),
        beside_limit(row, *most),
    )
}

/// Common- and differential-mode parts of a LISN pair: CM = (L + N) / 2, DM = (L - N) / 2 (the
/// mathematical split a CM/DM separator network makes).
pub fn cm_dm(l: &[f64], n: &[f64]) -> (Vec<f64>, Vec<f64>) {
    let cm = l.iter().zip(n).map(|(a, b)| 0.5 * (a + b)).collect();
    let dm = l.iter().zip(n).map(|(a, b)| 0.5 * (a - b)).collect();
    (cm, dm)
}

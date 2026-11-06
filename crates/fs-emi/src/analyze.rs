//! One receiver measurement of one trace over one window: the pre-scan over the selected bands,
//! the final table with re-tune against the limits, the time-step resolution check and a
//! verdict. Same pipeline as the web view (fftview.ts): bands in A, B, C, D order, the scans
//! concatenated, a final-table point re-tuned in the last band whose range holds it.

use crate::limits::{FinalRow, LimitClass, Retuned, dbu_of_peak, final_table};
use crate::rx::{BAND_A, BAND_B, Band, MAX_RECORD, Receiver, periodic_record, receiver_at_threads};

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
    /// Limits for the final table and the verdict (`None`: readings only).
    pub limits: Option<LimitClass>,
    /// Rows of the final table.
    pub rows: usize,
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
            limits: Some(LimitClass::Cispr32B),
            rows: 6,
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
}

/// Resolution of the stored points (x ascending) inside [lo, hi]: every segment overlapping the
/// window counts.
pub fn resolution(x: &[f64], lo: f64, hi: f64, f_top: f64) -> Resolution {
    let need = 1.0 / (2.0 * f_top);
    let mut hmax = 0.0;
    let mut coarse = 0.0;
    for w in x.windows(2) {
        let (a, b) = (w[0], w[1]);
        if !(b > lo && a < hi) {
            continue;
        }
        let h = b - a;
        if h > hmax {
            hmax = h;
        }
        if h > need * (1.0 + 1e-9) {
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

/// Worst margin of one detector over the scan (pre-scan, not re-tuned).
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
    pub resolution: Resolution,
    /// Final table (empty without limits or without QP / AVG).
    pub rows: Vec<Row>,
    /// Pre-scan worst margins per limited detector (QP vs QP limit, AVG vs AVG limit).
    pub worst: Vec<Worst>,
    /// `None` without limits.
    pub verdict: Option<Verdict>,
    /// Human-readable notices (resolution, skipped bands, incomplete coverage).
    pub notices: Vec<String>,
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
    let period = hi - lo;
    let bands: Vec<Band> = match &o.bands {
        Some(b) => b.clone(),
        // limits below 150 kHz: band A is the measurement, so a window too short for it is a
        // reported skip (and an INCOMPLETE verdict), not silently dropped
        None if o.limits.is_some_and(|c| c.range().0 < BAND_B.f0) => vec![BAND_A],
        None => [BAND_A, BAND_B]
            .into_iter()
            .filter(|b| b.id != 'A' || b.fits(period))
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
    let mut rxs: Vec<Receiver> = vec![];
    let with_qp = o.det.qp;
    for b in &bands {
        if !b.fits(period) {
            skipped.push((*b, Skip::WindowTooShort));
            continue;
        }
        let rec = periodic_record(x, y, lo, hi, b.fmax(), o.max_record);
        let Some(mut rx) = Receiver::new(&rec, *b) else {
            skipped.push((*b, Skip::WindowTooLong));
            continue;
        };
        let res = receiver_at_threads(&mut rx, &crate::rx::scan_freqs(b), with_qp, o.threads);
        let db = |v: &[f64]| v.iter().map(|&a| dbu_of_peak(a)).collect::<Vec<f64>>();
        scans.push(BandScan {
            band: *b,
            freq: res.freq.clone(),
            pk: o.det.pk.then(|| db(&res.pk)),
            qp: o.det.qp.then(|| db(&res.qp)),
            av: o.det.av.then(|| db(&res.av)),
        });
        rxs.push(rx);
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
                eng(5.0 / b.rbw, "s")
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
    // concatenated scan (web view order)
    let cat = |k: fn(&BandScan) -> Option<&Vec<f64>>| -> Option<Vec<f64>> {
        let mut out = vec![];
        for s in &scans {
            out.extend_from_slice(k(s)?);
        }
        Some(out)
    };
    let freq: Vec<f64> = scans.iter().flat_map(|s| s.freq.iter().copied()).collect();
    let qp = cat(|s| s.qp.as_ref());
    let av = cat(|s| s.av.as_ref());
    let mut rows = vec![];
    let mut worst = vec![];
    let mut verdict = None;
    if let (Some(cls), true) = (o.limits, limited) {
        for (name, lv, which) in [("QP", &qp, true), ("AVG", &av, false)] {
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
            let rx = rxs
                .iter_mut()
                .rev()
                .find(|r| f >= r.band.f0 && f <= r.band.f1)?;
            let r = rx.peak_search(f, want_qp);
            Some(Retuned {
                f: r.freq,
                qp: want_qp.then(|| dbu_of_peak(r.qp)),
                av: want_av.then(|| dbu_of_peak(r.av)),
            })
        };
        let table = final_table(
            &freq,
            qp.as_deref(),
            av.as_deref(),
            cls,
            o.rows,
            Some(&mut retune),
        );
        rows = table
            .into_iter()
            .map(|r| Row {
                row: r,
                resolved: r.f <= resolution.f_resolved,
            })
            .collect();
        // coverage of the limit range: scanned bands and the resolved part
        let covered_lo =
            scans.iter().fold(
                f64::INFINITY,
                |a, s| if s.band.f0 < a { s.band.f0 } else { a },
            );
        let covered_hi = scans
            .iter()
            .fold(0.0, |a: f64, s| if s.band.f1 > a { s.band.f1 } else { a });
        // a detector counts only against a limit it has (AVG alone measures nothing for a class
        // without AVG limits)
        let (lim_lo, lim_hi) = cls.range();
        let measured = (qp.is_some() || (av.is_some() && cls.has_avg()))
            && covered_lo <= lim_lo
            && covered_hi >= lim_hi;
        let resolved = resolution.f_resolved >= lim_hi;
        let v = if rows.iter().any(|r| !r.row.pass) {
            Verdict::Fail
        } else if !measured || !resolved {
            Verdict::Incomplete
        } else {
            Verdict::Pass
        };
        if v == Verdict::Incomplete {
            notices.push(if !measured {
                format!(
                    "INCOMPLETE: the limit range {} to {} was not fully measured (needs band {} and {}): no PASS verdict",
                    eng(lim_lo, "Hz"),
                    eng(lim_hi, "Hz"),
                    if lim_lo < BAND_B.f0 { 'A' } else { 'B' },
                    if cls.has_avg() { "QP or AVG" } else { "QP" }
                )
            } else {
                format!(
                    "INCOMPLETE: no row exceeds the limits, but {} to {} is not resolved by the time step: no PASS verdict",
                    eng(resolution.f_resolved, "Hz"),
                    eng(lim_hi, "Hz")
                )
            });
        }
        verdict = Some(v);
    }
    Measurement {
        window: (lo, hi),
        scans,
        skipped,
        resolution,
        rows,
        worst,
        verdict,
        notices,
    }
}

/// Common- and differential-mode parts of a LISN pair: CM = (L + N) / 2, DM = (L - N) / 2 (the
/// mathematical split a CM/DM separator network makes).
pub fn cm_dm(l: &[f64], n: &[f64]) -> (Vec<f64>, Vec<f64>) {
    let cm = l.iter().zip(n).map(|(a, b)| 0.5 * (a + b)).collect();
    let dm = l.iter().zip(n).map(|(a, b)| 0.5 * (a - b)).collect();
    (cm, dm)
}

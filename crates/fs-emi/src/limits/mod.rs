//! Conducted mains-port limits (CISPR 32 / EN 55032 classes A and B, and the 9-150 kHz rows of
//! IEC 61000-6-3:2026), dBuV levels and the final-measurement table (port of
//! web/playground/src/viewer/emc.ts). All other limits are data: [`Table`], one file per standard.

mod cispr11;
mod cispr14_1;
mod cispr15;
mod cispr32;
mod iec61000_6_3;
mod own;
mod table;

pub use own::parse as own;
pub use table::{Detector, Quantity, Seg, Table, With, all, field, find, missing};

use std::f64::consts::SQRT_2;

/// Limit class of the conducted mains-port limits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LimitClass {
    Cispr32A,
    Cispr32B,
    /// IEC 61000-6-3:2026 Table 4 (clause 4.3), AC mains port, only the rows below 150 kHz:
    /// QP limits over 9-150 kHz (CISPR 16 band A receiver), no AVG limit.
    Iec61000_6_3Lf,
    /// A voltage or a current limit of a table.
    Table(&'static Table),
}

impl LimitClass {
    pub fn parse(s: &str) -> Option<LimitClass> {
        match s.to_ascii_lowercase().as_str() {
            "cispr32b" | "b" | "classb" | "en55032b" => Some(LimitClass::Cispr32B),
            "cispr32a" | "a" | "classa" | "en55032a" => Some(LimitClass::Cispr32A),
            "iec61000-6-3-lf" => Some(LimitClass::Iec61000_6_3Lf),
            // a field or a power is not read from one trace
            s => find(s)
                .filter(|t| matches!(t.quantity, Quantity::Voltage | Quantity::Current))
                .map(LimitClass::Table),
        }
    }
    pub fn id(self) -> &'static str {
        match self {
            LimitClass::Cispr32A => "cispr32a",
            LimitClass::Cispr32B => "cispr32b",
            LimitClass::Iec61000_6_3Lf => "iec61000-6-3-lf",
            LimitClass::Table(t) => t.id,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            LimitClass::Cispr32A => "CISPR 32 Class A",
            LimitClass::Cispr32B => "CISPR 32 Class B",
            LimitClass::Iec61000_6_3Lf => "IEC 61000-6-3:2026 9-150 kHz",
            LimitClass::Table(t) => t.label,
        }
    }
    /// Lowest and highest frequency (Hz) with a limit of this class.
    pub fn range(self) -> (f64, f64) {
        match self {
            LimitClass::Cispr32A | LimitClass::Cispr32B => (LIMIT_F0, LIMIT_F1),
            LimitClass::Iec61000_6_3Lf => (9e3, 150e3),
            LimitClass::Table(t) => t.range(),
        }
    }
    /// The ends of the range and every frequency between them where a limit starts, ends or steps:
    /// the receiver reads these points as well ([`limit_at`] has the lower limit there).
    pub fn breaks(self) -> Vec<f64> {
        let mut v = match self {
            LimitClass::Cispr32A | LimitClass::Cispr32B => vec![LIMIT_F0, 500e3, 5e6, LIMIT_F1],
            LimitClass::Iec61000_6_3Lf => vec![9e3, 50e3, 150e3],
            LimitClass::Table(t) => (t.peak.iter().chain(t.qp).chain(t.average))
                .flat_map(|s| [s.f0, s.f1])
                .collect(),
        };
        v.sort_by(f64::total_cmp);
        v.dedup();
        v
    }
    /// The unit of the readings it limits.
    pub fn unit(self) -> &'static str {
        match self {
            LimitClass::Table(t) => t.quantity.unit(),
            _ => Quantity::Voltage.unit(),
        }
    }
    /// The network it is measured with.
    pub fn with(self) -> With {
        match self {
            LimitClass::Table(t) => t.with,
            _ => With::Lisn,
        }
    }
    /// The detector whose reading is held against [`Limit::qp`].
    pub fn first(self) -> Detector {
        self.own().map_or(Detector::QuasiPeak, |t| t.first)
    }
    /// Limits of the user ([`own()`]).
    pub fn own(self) -> Option<&'static Table> {
        match self {
            LimitClass::Table(t) if t.own => Some(t),
            _ => None,
        }
    }
    pub fn has_first(self) -> bool {
        self.own().is_none_or(|t| !t.qp.is_empty())
    }
    /// The limits of the peak, which need a pass of their own.
    pub fn peaks(self) -> Option<LimitClass> {
        self.own()?.peaks.map(LimitClass::Table)
    }
    /// Whether the class has AVG limits. Without them AVG readings are not judged: the AVG
    /// verdict is "not applicable", never a PASS.
    pub fn has_avg(self) -> bool {
        match self {
            LimitClass::Table(t) => !t.average.is_empty(),
            c => c != LimitClass::Iec61000_6_3Lf,
        }
    }
}

/// Lowest and highest frequency with a CISPR 32 conducted limit (Hz).
pub const LIMIT_F0: f64 = 150e3;
pub const LIMIT_F1: f64 = 30e6;

/// QP and AVG limit (dBuV) at one frequency; `avg` is `None` for a class without AVG limits, `qp`
/// infinite where only the average has one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Limit {
    pub qp: f64,
    pub avg: Option<f64>,
}

/// Linear in log f from l0 at f0 to l1 at f1.
fn log_interp(f: f64, f0: f64, l0: f64, f1: f64, l1: f64) -> f64 {
    l0 + (l1 - l0) * (fs_libm::log10(f / f0) / fs_libm::log10(f1 / f0))
}

/// Conducted mains-port limits (dBuV) at frequency f (Hz), or `None` outside the class's range.
/// CISPR 32 / EN 55032 (150 kHz - 30 MHz): Class B 150-500 kHz QP 66 -> 56, AVG 56 -> 46
/// (linear in log f), 0.5-5 MHz QP 56 / AVG 46, 5-30 MHz QP 60 / AVG 50; Class A QP 79 / AVG 66
/// below 500 kHz, QP 73 / AVG 60 above. IEC 61000-6-3:2026 Table 4 below 150 kHz (QP only, no
/// AVG): 9-50 kHz 120.5 -> 110, 50-150 kHz 104 -> 80, both linear in log f. At a break
/// frequency the lower limit applies.
pub fn limit_at(cls: LimitClass, f: f64) -> Option<Limit> {
    let (lo, hi) = cls.range();
    if !(lo..=hi).contains(&f) {
        return None;
    }
    match cls {
        LimitClass::Table(t) => {
            let (qp, avg) = (t.at(Detector::QuasiPeak, f), t.at(Detector::Average, f));
            qp.or(avg)?;
            Some(Limit {
                qp: qp.unwrap_or(f64::INFINITY),
                avg,
            })
        }
        LimitClass::Iec61000_6_3Lf => {
            let qp = if f < 50e3 {
                log_interp(f, 9e3, 120.5, 50e3, 110.0)
            } else {
                log_interp(f, 50e3, 104.0, 150e3, 80.0)
            };
            Some(Limit { qp, avg: None })
        }
        LimitClass::Cispr32A => Some(if f < 500e3 {
            Limit {
                qp: 79.0,
                avg: Some(66.0),
            }
        } else {
            Limit {
                qp: 73.0,
                avg: Some(60.0),
            }
        }),
        LimitClass::Cispr32B => Some(if f < 500e3 {
            let r = fs_libm::log10(f / 150e3) / fs_libm::log10(500e3 / 150e3);
            Limit {
                qp: 66.0 - 10.0 * r,
                avg: Some(56.0 - 10.0 * r),
            }
        } else if f <= 5e6 {
            Limit {
                qp: 56.0,
                avg: Some(46.0),
            }
        } else {
            Limit {
                qp: 60.0,
                avg: Some(50.0),
            }
        }),
    }
}

/// dB re 1 uV (or uA) RMS of a sine with peak amplitude `peak`.
pub fn dbu_of_peak(peak: f64) -> f64 {
    let p = if peak > 1e-300 { peak } else { 1e-300 };
    20.0 * fs_libm::log10(p / SQRT_2 / 1e-6)
}

/// One row of the final-measurement table; detector fields are `None` when that detector was not
/// scanned (margins then too). `av_limit` and `av_margin` are `None` for a class without AVG
/// limits: the row then passes or fails on QP alone.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FinalRow {
    pub f: f64,
    pub qp: Option<f64>,
    pub qp_limit: f64,
    pub qp_margin: Option<f64>,
    pub av: Option<f64>,
    pub av_limit: Option<f64>,
    pub av_margin: Option<f64>,
    pub pass: bool,
}

impl FinalRow {
    /// Smaller of the QP and AVG margins (finite readings only), +inf without any.
    pub fn margin(&self) -> f64 {
        let a = match (self.qp, self.qp_margin) {
            (Some(q), Some(m)) if q.is_finite() => m,
            _ => f64::INFINITY,
        };
        let b = match (self.av, self.av_margin) {
            (Some(v), Some(m)) if v.is_finite() => m,
            _ => f64::INFINITY,
        };
        if a < b { a } else { b }
    }

    /// Whether this row has to be shown instead of `o`: it fails and `o` does not, or its margin
    /// is clearly smaller.
    pub fn worse_than(&self, o: &FinalRow) -> bool {
        (!self.pass && o.pass) || self.margin() < o.margin() - 0.1
    }
}

/// Pre-scan margin window for re-tuning: the 1.5 dB scalloping loss of a line midway between two
/// scan points (step = RBW/2, Gaussian), plus 0.1 dB.
pub const RETUNE_WINDOW_DB: f64 = 1.6;

/// Final measurement at a re-tuned frequency: readings in dBuV, `None` for a detector that was
/// not scanned.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Retuned {
    pub f: f64,
    pub qp: Option<f64>,
    pub av: Option<f64>,
}

fn fin(v: Option<f64>) -> f64 {
    match v {
        Some(x) if x.is_finite() => x,
        _ => f64::NAN,
    }
}

pub(crate) fn final_row(
    cls: LimitClass,
    f: f64,
    q: Option<f64>,
    v: Option<f64>,
) -> Option<FinalRow> {
    let l = limit_at(cls, f)?;
    let a = if fin(q).is_finite() {
        l.qp - fin(q)
    } else {
        f64::INFINITY
    };
    let b = match l.avg {
        Some(la) if fin(v).is_finite() => la - fin(v),
        _ => f64::INFINITY,
    };
    let m = if a < b { a } else { b };
    Some(FinalRow {
        f,
        qp: q,
        qp_limit: l.qp,
        qp_margin: q.map(|q| l.qp - q),
        av: v,
        av_limit: l.avg,
        av_margin: l.avg.and_then(|la| v.map(|v| la - v)),
        pass: m >= 0.0,
    })
}

fn cmp(a: f64, b: f64) -> std::cmp::Ordering {
    a.partial_cmp(&b).unwrap_or(std::cmp::Ordering::Equal)
}

/// Final-measurement table of a receiver scan, like an EMC test report: the `n` worst points
/// relative to the limits. A point's margin is the smaller of its QP and AVG margins; candidates
/// are the local minima of that margin over the scan (one per emission peak, plateaus count once),
/// restricted to frequencies with a limit; the `n` smallest margins are returned, sorted by
/// frequency. With `retune` (a receiver's final measurement: peak search near the candidate, then
/// QP / AVG there), rows carry the re-tuned frequency and readings and are ranked by the re-tuned
/// margins; a candidate whose own reading is the worse one (a limit step between the two points)
/// keeps it. `qp` / `av` are dBuV per scan point.
pub fn final_table(
    freq: &[f64],
    qp: Option<&[f64]>,
    av: Option<&[f64]>,
    cls: LimitClass,
    n: usize,
    retune: Option<&mut dyn FnMut(f64) -> Option<Retuned>>,
) -> Vec<FinalRow> {
    if qp.is_none() && av.is_none() {
        return vec![];
    }
    let len = freq.len();
    let mut m = vec![f64::INFINITY; len];
    for i in 0..len {
        let Some(l) = limit_at(cls, freq[i]) else {
            continue;
        };
        let a = match qp {
            Some(q) if q[i].is_finite() => l.qp - q[i],
            _ => f64::INFINITY,
        };
        let b = match (av, l.avg) {
            (Some(v), Some(la)) if v[i].is_finite() => la - v[i],
            _ => f64::INFINITY,
        };
        m[i] = if a < b { a } else { b };
    }
    let mut cand: Vec<usize> = vec![];
    let mut i = 0;
    while i < len {
        if !m[i].is_finite() {
            i += 1;
            continue;
        }
        let mut j = i;
        while j + 1 < len && m[j + 1] == m[i] {
            j += 1; // plateau i..j
        }
        let left = if i == 0 { f64::INFINITY } else { m[i - 1] };
        let right = if j + 1 >= len {
            f64::INFINITY
        } else {
            m[j + 1]
        };
        if m[i] < left && m[i] < right {
            cand.push((i + j) >> 1);
        }
        i = j + 1;
    }
    cand.sort_by(|&a, &b| cmp(m[a], m[b]));
    let at = |i: usize| final_row(cls, freq[i], qp.map(|q| q[i]), av.map(|v| v[i]));
    let Some(retune) = retune else {
        let mut sel: Vec<usize> = cand.into_iter().take(n).collect();
        sel.sort_by(|&a, &b| cmp(freq[a], freq[b]));
        return sel.into_iter().filter_map(at).collect();
    };
    // Re-tune the n worst candidates plus any whose pre-scan margin is within RETUNE_WINDOW_DB of
    // the n-th (re-tuning can raise a reading by up to the scan's scalloping loss), at most 2n.
    // The table is for reading only: `judge` looks for everything that can fail.
    let cut = if cand.len() > n && n > 0 {
        m[cand[n - 1]] + RETUNE_WINDOW_DB
    } else {
        f64::INFINITY
    };
    let mut rows: Vec<FinalRow> = vec![];
    for (k, &i) in cand.iter().take(2 * n).enumerate() {
        if k >= n && m[i] > cut {
            break;
        }
        let own = at(i);
        let r = match (
            retune(freq[i]).and_then(|t| final_row(cls, t.f, t.qp, t.av)),
            own,
        ) {
            (Some(r), Some(o)) if o.worse_than(&r) => o,
            (Some(r), _) | (None, Some(r)) => r,
            (None, None) => continue,
        };
        // two candidates may climb to the same maximum: keep it once (within half a scan step)
        let step = crate::record::larger(
            (freq[(i + 1).min(len - 1)] - freq[i]).abs(),
            (freq[i] - freq[i.saturating_sub(1)]).abs(),
        );
        if !rows.iter().any(|x| (x.f - r.f).abs() <= step / 2.0) {
            rows.push(r);
        }
    }
    rows.sort_by(|a, b| cmp(a.margin(), b.margin()).then(cmp(a.f, b.f)));
    rows.truncate(n);
    rows.sort_by(|a, b| cmp(a.f, b.f));
    rows
}

/// Worst (smallest) margin limit - level over the points with a limit, as (margin, f).
pub fn worst_margin(
    freq: &[f64],
    level_db: &[f64],
    limit: impl Fn(f64) -> Option<f64>,
) -> Option<(f64, f64)> {
    let mut best: Option<(f64, f64)> = None;
    for (&f, &v) in freq.iter().zip(level_db) {
        let Some(l) = limit(f) else { continue };
        if !(v.is_finite() && l.is_finite()) {
            continue;
        }
        let m = l - v;
        if best.is_none_or(|b| m < b.0) {
            best = Some((m, f));
        }
    }
    best
}

#[cfg(test)]
mod tests;

//! From S-parameter data to a passive pole-residue model for time-domain simulation: fit,
//! passivity correction, and a report that says what was assumed and how good the model is.
//!
//! The parts are [`crate::rational`] and [`crate::passive`]. A model is only handed out if it passed every limit: [`Outcome::model`] is
//! `None` after a decline, and [`Report::findings`] says why.

use crate::below::{Below, doubt};
use crate::block::{COARSE, DOUBT, class, coarse, quality};
use crate::check::clockwise_share;
use crate::dense::{abs, largest_singular_value, sub, svd};
use crate::joint;
use crate::loads;
use crate::ohms::{Spread, partner, uncertain};
pub use crate::ohms::{dc_resistances, dc_to_ground, resistances};
use crate::passive::{Correction, Price, Target, enforce, enforce_for, sigma_from};
use crate::rational::{self, End, MIN_SAMPLES, Rational, Row, SHARP, SHARPER, Samples, Sum};
use crate::small::{self, Direction, Value};
use crate::{C64, Error, Mode, NPort, work};

/// Where `S(0)` comes from.
#[derive(Clone, Debug, PartialEq, Default)]
pub enum Dc {
    /// The point at 0 Hz of the data, else the value of the fit (accepted only if the data is flat
    /// at its low end).
    #[default]
    Data,
    /// These values, row by row (they replace a point at 0 Hz of the data).
    Values(Vec<f64>),
    /// Every port open: `S(0) = 1`.
    Open,
    /// Every port shorted: `S(0) = -1`.
    Short,
    /// Each port connected to its partner, the port with the largest `|S_ij|` at the lowest
    /// frequency.
    Thru,
}

/// What the user may choose.
#[derive(Clone, Debug, PartialEq)]
pub struct Options {
    pub dc: Dc,
    /// The file may have gain. Without it, gain is a decline; with it, data with gain is fitted
    /// without the passivity correction.
    pub active: bool,
    /// Target of the fit: root mean square of the weighted error.
    pub target: f64,
    /// Decline above this weighted error of the worst entry.
    pub max_error: f64,
    /// If larger than `max_error`: a model with an error up to this is not declined, there is a
    /// warning instead. It changes neither the fit nor how the error is measured.
    pub allow: f64,
    /// The user named `allow`. Then small impedances that are not met are a warning, and from
    /// [`NAMED`] on a single value may be off by half as much again as `max_peak`.
    pub asked: bool,
    /// `dc` is only the most likely value ([`crate::low_end::likely`]): small quantities at the low end
    /// that are not met are a warning, never a reason for a refusal.
    pub likely: bool,
    /// Decline above this error of a single value (times the largest `|S|` if that is above 1).
    pub max_peak: f64,
    /// Largest order of the first search. If no model up to it can be used, [`fit`] searches again up to
    /// what the points allow.
    pub max_order: usize,
    /// The same for order times ports: up to here passivity is tested with eigenvalues, a matrix of this
    /// size. Half of it if the data is not reciprocal, because that problem is then twice as large.
    pub max_states: usize,
    /// Also fit every second point and compare at the others ([`Report::hold_out`]).
    pub hold_out: bool,
}

impl Default for Options {
    fn default() -> Options {
        Options {
            dc: Dc::Data,
            active: false,
            target: 1e-3,
            max_error: 1e-2,
            allow: 0.0,
            asked: false,
            likely: false,
            max_peak: 0.1,
            max_order: 400,
            max_states: 2000,
            hold_out: false,
        }
    }
}

/// The model `S(s) = D + sum_k [R_k / (s - p_k) (+ conjugate for a pair)]`.
#[derive(Clone, Debug, PartialEq)]
pub struct Model {
    /// Reference resistance per port, ohm.
    pub z0: Vec<f64>,
    /// `poles` in rad/s; the functions are the entries of S row by row.
    pub s: Rational,
    /// `S(0)`, row by row.
    pub s0: Vec<f64>,
    /// `S = S^T` exactly.
    pub reciprocal: bool,
}

impl Model {
    pub fn ports(&self) -> usize {
        self.z0.len()
    }
    /// S at the frequency `f` (Hz), row by row.
    pub fn eval(&self, f: f64) -> Vec<C64> {
        self.s.eval(std::f64::consts::TAU * f)
    }
}

/// Error of a model against the data.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FitError {
    /// Largest `|S_model - S|`, its entry (row, column; from 0) and frequency (Hz).
    pub max: f64,
    pub max_at: (usize, usize),
    pub max_f: f64,
    /// Root mean square of `|S_model - S|` over everything.
    pub rms: f64,
    /// Weighted root mean square of the worst entry, and that entry.
    pub weighted: f64,
    pub weighted_at: (usize, usize),
}

/// The passivity part of the report.
#[derive(Clone, Debug, PartialEq)]
pub struct Passivity {
    pub correction: Correction,
    /// Largest `|change of S|` by the correction at the data points.
    pub change: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Verdict {
    Ok,
    Warning,
    Decline,
}

/// What a finding is about; frequencies in Hz.
#[derive(Clone, Debug, PartialEq)]
pub enum Cause {
    TooFewPoints {
        points: usize,
    },
    NotFinite {
        f: f64,
    },
    FitError {
        error: FitError,
        order: usize,
    },
    NotPassive {
        sigma: f64,
        f: f64,
        proven: bool,
    },
    TooLarge {
        states: usize,
    },
    /// A small impedance or admittance at the low end is off by `off` (relative); the noise of the
    /// data leaves it open by `unsure`.
    LowEnd {
        off: f64,
        unsure: f64,
    },
    /// The samples are at least this far (root mean square of the worst entry of `S`) from every
    /// passive causal part; at this share of the points a singular value is 1 to four digits.
    Contradiction {
        size: f64,
        cut: f64,
        at: (usize, usize),
    },
    /// The limit of the work ended the fit of a part of the band, at this order; 0 = before the first
    /// model.
    Work {
        order: usize,
    },
    Gain {
        sigma: f64,
        f: f64,
    },
    DcGain {
        sigma: f64,
    },
    DcAsymmetric {
        by: f64,
    },
    NoDc {
        step: f64,
        s0: Vec<f64>,
    },
    DcFarFromData {
        step: f64,
    },
    /// The other points lead to an `S(0)` that differs by `by`.
    DcNotConfirmed {
        by: f64,
    },
    DcFromFit {
        step: f64,
        s0: Vec<f64>,
    },
    NoiseHidesImpedance {
        share: f64,
        port: usize,
    },
    NarrowResonance {
        f: f64,
        peak: f64,
        more: usize,
    },
    /// With other loads than the reference the model of a part with gain grows at `f` (Hz), and
    /// nothing in the file says so.
    Grows {
        f: f64,
    },
    /// From `f` (Hz) on the points do not tell what is between them.
    Spacing {
        f: f64,
    },
    /// `S_jj` and another entry of the column of this port (from 0) are 1 in every row.
    NotMeasured {
        port: usize,
    },
}

/// A reason to warn or to decline.
#[derive(Clone, Debug, PartialEq)]
pub struct Finding {
    pub verdict: Verdict,
    pub cause: Cause,
    /// The message for the user.
    pub text: String,
}

/// Source of the `S(0)` of a model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DcSource {
    Data,
    User,
    Fit,
    /// Set by a caller that continued the low end to 0 Hz itself and gave the result as
    /// [`Dc::Values`].
    LowEnd,
}

/// All numbers of a fit. Fields that were not reached before a decline are `None`.
#[derive(Clone, Debug, PartialEq)]
pub struct Report {
    pub ports: usize,
    /// Number of data points, lowest frequency above 0 and highest frequency (Hz).
    pub points: usize,
    pub f_first: f64,
    pub f_last: f64,
    /// Noise of the data (deviation of the real and of the imaginary part).
    pub noise: f64,
    /// Largest `|S - S^T|`, and whether the model was made reciprocal.
    pub asymmetry: f64,
    pub reciprocal: bool,
    /// Largest singular value of the data and its frequency.
    pub data_sigma: f64,
    pub data_sigma_f: f64,
    /// The longest delay the frequency grid can show, `1 / (2 df)`, s.
    pub longest_delay: f64,
    pub order: Option<usize>,
    pub end: Option<End>,
    /// Searches in the last fit, and fits with a smaller target because of the correction.
    pub starts: usize,
    pub tries: usize,
    pub before: Option<FitError>,
    pub after: Option<FitError>,
    pub passivity: Option<Passivity>,
    pub s0: Option<Vec<f64>>,
    pub s0_from: DcSource,
    /// The R or G at 0 Hz of this many directions is the mean of the row at 0 Hz and the low end.
    pub s0_mean: usize,
    /// The error of S(0) by the noise of the data, if the value comes from the data.
    pub s0_spread: Spread,
    /// `max |Re S(first) - S(0)|`.
    pub s0_step: Option<f64>,
    /// Weighted and absolute error at every second point of a fit of the others.
    pub hold_out: Option<FitError>,
    pub findings: Vec<Finding>,
    /// The small impedances and admittances at the low end ([`crate::small`]), the model against the
    /// data.
    pub low: Vec<(Direction, Vec<Value>)>,
    /// After a decline that a cut of the file may avoid: how much of the band has a model.
    pub part: Option<Part>,
    /// The model misses `max_error`, and this is all that speaks against it: the least
    /// [`Options::allow`] for it, rounded up to three decimals. `false`: the passivity correction,
    /// which can add to the error, was too much work to try.
    pub needs: Option<(f64, bool)>,
    /// Up to here (Hz) the refused model follows the data.
    follows: f64,
    z0: Vec<f64>,
}

/// The part of the band that has a model although the whole band has none.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Part {
    /// The points up to `f` (Hz) give a model that passes every limit. `above`: largest error of the
    /// refused model above `f`, if it was refused for its error.
    UpTo { f: f64, above: Option<f64> },
    /// Not even the points up to `f` do.
    None { f: f64 },
}

/// A model (unless declined) and its report.
#[derive(Clone, Debug)]
pub struct Outcome {
    pub model: Option<Model>,
    pub report: Report,
}

/// A frequency with four digits and a unit.
pub fn hz(f: f64) -> String {
    if f.is_infinite() {
        return "infinite frequency".into();
    }
    let (k, u) = match f {
        f if f >= 1e9 => (1e9, "GHz"),
        f if f >= 1e6 => (1e6, "MHz"),
        f if f >= 1e3 => (1e3, "kHz"),
        _ => (1.0, "Hz"),
    };
    let s = format!("{:.3}", f / k);
    let s = s.trim_end_matches('0').trim_end_matches('.');
    format!("{s} {u}")
}

pub(crate) fn seconds(t: f64) -> String {
    let (k, u) = match t {
        t if t >= 1.0 => (1.0, "s"),
        t if t >= 1e-3 => (1e3, "ms"),
        t if t >= 1e-6 => (1e6, "us"),
        t if t >= 1e-9 => (1e9, "ns"),
        _ => (1e12, "ps"),
    };
    format!("{:.3} {u}", t * k)
}

pub(crate) fn ohm(r: f64) -> String {
    match r {
        r if r.is_infinite() || r.abs() >= 1e9 => "open".into(),
        r if r.abs() >= 1e6 => format!("{:.3} Mohm", r / 1e6),
        r if r.abs() >= 1e3 => format!("{:.3} kohm", r / 1e3),
        r if r.abs() >= 1.0 || r == 0.0 => format!("{r:.3} ohm"),
        r => format!("{:.3} mohm", r * 1e3),
    }
}

fn entry(at: (usize, usize)) -> String {
    if at.0 < 9 && at.1 < 9 {
        format!("S{}{}", at.0 + 1, at.1 + 1)
    } else {
        format!("S({},{})", at.0 + 1, at.1 + 1)
    }
}

/// The matrix for the message, at most 4 ports, else a hint.
pub(crate) fn matrix(s: &[f64], p: usize) -> String {
    if p > 4 {
        return format!("{p} x {p} values");
    }
    let rows: Vec<String> = s
        .chunks(p)
        .map(|r| {
            let v: Vec<String> = r.iter().map(|x| format!("{x:.4}")).collect();
            v.join(" ")
        })
        .collect();
    rows.join("; ")
}

/// For every port the entry of its row where two matrices differ most, with both values.
fn two_values(row: &[f64], other: &[f64], p: usize) -> String {
    let mut v = Vec::new();
    for (i, (a, b)) in row.chunks(p).zip(other.chunks(p)).enumerate() {
        let (mut j, mut most) = (0, -1.0);
        for (k, (x, y)) in a.iter().zip(b).enumerate() {
            if (x - y).abs() > most {
                (j, most) = (k, (x - y).abs());
            }
        }
        let e = entry((i, j));
        v.push(format!(
            "port {}: {e} = {:.4} in the row, {:.4} from the other points",
            i + 1,
            a[j],
            b[j]
        ));
    }
    format!(". {}", v.join("; "))
}

/// Where S(0) comes from, for the log.
pub(crate) fn dc_text(from: DcSource) -> &'static str {
    match from {
        DcSource::Data => "from the data",
        DcSource::User => "given",
        DcSource::Fit => "from the fit, no value at 0 Hz in the data",
        DcSource::LowEnd => "continued from the low end, no value at 0 Hz in the data",
    }
}

/// Checks the fastest edge (s, 0 to 100 %) of a source against data that ends at `f_last` (Hz):
/// [`Report::edge`].
pub fn edge(rise: f64, f_last: f64) -> Option<(Verdict, String)> {
    let x = rise * f_last;
    // written so that NaN and 0 warn
    if x >= 1.0 {
        return None;
    }
    let v = if x >= 0.5 {
        Verdict::Ok
    } else {
        Verdict::Warning
    };
    let need = if rise > 0.0 {
        hz(1.0 / rise)
    } else {
        "infinite frequency".into()
    };
    Some((
        v,
        format!(
            "edge {} needs data to {need}, the data ends at {}",
            seconds(rise),
            hz(f_last)
        ),
    ))
}

impl Report {
    /// Small resistances at 0 Hz that the noise of the data hides ([`uncertain`]).
    pub fn hidden(&self) -> Option<String> {
        uncertain(self.s0.as_ref()?, &self.z0, &self.s0_spread)
    }

    /// The strongest verdict of all findings.
    pub fn verdict(&self) -> Verdict {
        let worst = self.findings.iter().map(|f| f.verdict).max();
        worst.unwrap_or(Verdict::Ok)
    }

    /// The reasons of a decline in one line.
    pub fn reason(&self) -> String {
        let declined = |f: &Finding| f.verdict == Verdict::Decline;
        let row = |f: &Finding| matches!(f.cause, Cause::DcNotConfirmed { .. });
        if !self.findings.iter().any(declined) {
            return String::new();
        }
        let v: Vec<&str> = self
            .findings
            .iter()
            .filter(|f| declined(f) || row(f))
            .map(|f| f.text.as_str())
            .collect();
        let mut text = v.join("; ");
        match self.part {
            Some(Part::UpTo { f, above }) => {
                if let Some(e) = above {
                    text += &format!(
                        "; no model follows the data above {}, the error there is up to {e:.1e}",
                        hz(f)
                    );
                }
                text += &format!(
                    "; the points up to {} have a model: cut the file there, or use it in .ac only",
                    hz(f)
                );
            }
            Some(Part::None { f }) => {
                text += &format!(
                    "; the points up to {} have no model either: use the file in .ac only",
                    hz(f)
                );
            }
            None => {}
        }
        text
    }

    /// Checks the fastest edge (s, 0 to 100 %) of a source against the band of the data. Below
    /// `1 / f_max` the model error becomes visible (some percent of the swing for lines), below
    /// half of that it is large.
    pub fn edge(&self, rise: f64) -> Option<(Verdict, String)> {
        edge(rise, self.f_last)
    }

    /// The lines that are always printed for a model.
    pub fn log(&self) -> Vec<String> {
        let mut v = Vec::new();
        if let (Some(n), Some(e)) = (self.order, &self.after) {
            v.push(format!(
                "order {n}, error {:.1e} (max, {} at {}), {:.1e} (rms), {:.1e} (weighted, {}), noise of the data {:.1e}",
                e.max,
                entry(e.max_at),
                hz(e.max_f),
                e.rms,
                e.weighted,
                entry(e.weighted_at),
                self.noise
            ));
        }
        if let Some(h) = &self.hold_out {
            v.push(format!(
                "fit of every second point, error at the others: {:.1e} (max), {:.1e} (weighted)",
                h.max, h.weighted
            ));
        }
        match &self.passivity {
            Some(p) => {
                let c = &p.correction;
                let mut t = format!(
                    "largest singular value {:.6} before and {:.6} after the correction, S changed by {:.1e}",
                    c.before.sigma, c.after.sigma, p.change
                );
                if c.dc_factor < 1.0 {
                    // an open port, S(0) = 1, becomes R (1 + k) / (1 - k)
                    let z = self
                        .z0
                        .iter()
                        .fold(f64::INFINITY, |a, z| if *z < a { *z } else { a });
                    let k = c.dc_factor;
                    t += &format!(
                        ", S(0) scaled by 1 - {:.1e} (an open port gets {:.1e} ohm at 0 Hz)",
                        1.0 - k,
                        z * (1.0 + k) / (1.0 - k)
                    );
                }
                v.push(t);
            }
            None if self.order.is_some() => {
                v.push("no passivity correction: the model has gain and may be unstable".into());
            }
            None => {}
        }
        let low: Vec<String> = (self.low.iter())
            .map(|(d, v)| {
                let v: Vec<String> = v.iter().map(|v| self.value(d, v)).collect();
                format!("{}: {}", through(d), v.join(", "))
            })
            .collect();
        if !low.is_empty() {
            let more = if low.len() > 8 {
                format!("; {} more", low.len() - 8)
            } else {
                String::new()
            };
            let some: Vec<&str> = low.iter().take(8).map(String::as_str).collect();
            v.push(format!(
                "small Z and Y, model (data): {}{more}",
                some.join("; ")
            ));
        }
        if let Some(s) = &self.s0 {
            let from = dc_text(self.s0_from);
            let r = resistances(s, &self.z0, &self.s0_spread);
            let mean = match self.s0_mean {
                0 => "",
                _ => ", averaged with the low end within the noise",
            };
            v.push(format!(
                "DC {from}{mean}: S(0) = {}; {r}",
                matrix(s, self.ports)
            ));
        }
        v.push(format!(
            "band {} to {}, {} points; delays above {} cannot be told from shorter ones on this grid",
            hz(self.f_first),
            hz(self.f_last),
            self.points,
            seconds(self.longest_delay)
        ));
        if self.s0_from == DcSource::Fit {
            v.push(format!(
                "a series capacitor or transformer that acts below {} cannot be seen in this data",
                hz(self.f_first)
            ));
        }
        v
    }

    /// `C = 1.002 uF (1.000 uF)`: the model and the data.
    fn value(&self, d: &Direction, v: &Value) -> String {
        let z = d.ohms(&self.z0);
        if v.term == 4 {
            let f = |w: f64| hz(w / std::f64::consts::TAU);
            return format!("resonance at {} ({})", f(v.model), f(v.data));
        }
        let w = std::f64::consts::TAU * self.f_first;
        let of = |x: f64| match (d.impedance, v.term) {
            (true, 0 | 3 | 5) => (z * x, "ohm"),
            (true, 1) => (z * x / w, "H"),
            (true, _) => (1.0 / (z * x * w), "F"),
            (false, 0 | 3 | 5) => (z / x, "ohm"),
            (false, 1) => (x / (z * w), "F"),
            (false, _) => (z / (x * w), "H"),
        };
        let ((a, unit), (b, _)) = (of(v.model), of(v.data));
        let name = match unit {
            "ohm" if v.term > 2 => "|Z|",
            "ohm" => "R",
            "H" => "L",
            _ => "C",
        };
        let mut text = format!("{name} = {} ({})", quantity(a, unit), quantity(b, unit));
        if v.at > 0.0 {
            text += &format!(" at {}", hz(v.at / std::f64::consts::TAU));
        }
        text
    }

    /// Finds the small quantity that is off most.
    /// `asked`: the user accepts a larger error, so there is no refusal. `likely`: S(0) is only the most
    /// likely value, so the low end, which has to lead to it, refuses nothing. `contradicts`: what a file
    /// says about a large impedance is no reason either if it contradicts itself.
    pub(crate) fn judge(&mut self, asked: bool, likely: bool, contradicts: bool) {
        let reason = |d: &Direction, v: &Value| hard(d, v, likely) && (d.impedance || !contradicts);
        let Some((d, v)) = worst(&self.low, &reason).or_else(|| worst(&self.low, &|_, _| true))
        else {
            return;
        };
        let (off, unsure) = (v.off(), v.unsure);
        let place = match (v.at > 0.0, v.term, d.impedance) {
            (false, ..) => "the low end",
            (_, 5, true) => "the smallest impedance",
            (_, 5, false) => "the largest impedance",
            (_, 4, _) => "the frequency of the resonance",
            _ => "the impedance at the resonance",
        };
        let mut text = format!(
            "{place} is not met: {}, model (data) {}, the data tells it to {:.0} %",
            through(d),
            self.value(d, v),
            (100.0 * unsure).ceil()
        );
        let verdict = if reason(d, v) && !asked {
            // what a wider limit is worth is said where one is enough ([`Report::runs_with_more`])
            Verdict::Decline
        } else {
            Verdict::Warning
        };
        if likely && v.at == 0.0 {
            text += "; the value at 0 Hz is only the most likely one, dc= sets it";
        }
        self.find(verdict, Cause::LowEnd { off, unsure }, text);
    }

    /// A wider [`Options::allow`] is enough for this file: says at the small impedance it was refused for
    /// what that is worth. Only for a caller that names the value.
    pub fn runs_with_more(&mut self) {
        for f in &mut self.findings {
            if f.verdict == Verdict::Decline && matches!(f.cause, Cause::LowEnd { .. }) {
                f.text += "; with maxerr= it runs: right for a signal connection near 50 ohm, not for a \
                           supply path";
            }
        }
    }

    fn find(&mut self, verdict: Verdict, cause: Cause, text: String) {
        self.findings.push(Finding {
            verdict,
            cause,
            text,
        });
    }
}

/// A value of the low end or the frequency of a resonance that is further off than this is worth a
/// warning, a low end four times that a refusal; the same for the values at a resonance.
const LOW_END: f64 = 0.05;
const RESONANCE: f64 = 0.2;
/// A fit that is repeated for such a value has to bring it below this part of the smallest deviation so far.
const NEARER: f64 = 2.0 / 3.0;

fn allowed(v: &Value) -> f64 {
    if v.at > 0.0 && v.term != 4 {
        RESONANCE
    } else {
        LOW_END
    }
}

/// R and G at the low end follow S(0), which is a point of the file or what the user says: never a
/// reason for a refusal. Nor is a large impedance (the leak of some kiloohms at a parallel resonance,
/// beside 20 mS of the other ports), nor the size at an end of the band, which can be the same R, nor
/// a resonance that is a little beside its place. Nor is what is lost in the scatter of single samples,
/// or a value below that scatter: errors of the calibration are of that size. (Written so that NaN is
/// a reason.)
fn refused(d: &Direction, v: &Value) -> bool {
    let reason = match v.term {
        0 | 3 => v.at > 0.0 && d.impedance,
        4 | 5 => false,
        _ => true,
    };
    let hidden = v.scatter >= 1.0 || v.off() <= v.scatter;
    reason && !(v.off() <= 4.0 * allowed(v) || hidden)
}

/// [`refused`], but not at the low end if S(0), to which it leads, is only the most likely value.
fn hard(d: &Direction, v: &Value, likely: bool) -> bool {
    refused(d, v) && !(likely && v.at == 0.0)
}

/// The value that is furthest above what is allowed and what the data leaves open; only of those
/// that `which` takes.
fn worst<'a>(
    low: &'a [(Direction, Vec<Value>)],
    which: &dyn Fn(&Direction, &Value) -> bool,
) -> Option<(&'a Direction, &'a Value)> {
    let mut out: Option<(&Direction, &Value, f64)> = None;
    for (d, v) in low {
        for v in v {
            let x = v.off() / allowed(v);
            // written so that NaN counts
            let counts = !(x <= 1.0) && !(v.off() <= v.unsure) && which(d, v);
            if counts && !out.is_some_and(|o| x <= o.2) {
                out = Some((d, v, x));
            }
        }
    }
    out.map(|o| (o.0, o.1))
}

/// The ports of a direction in words.
fn through(d: &Direction) -> String {
    let p: Vec<String> = d.ports().iter().map(|i| (i + 1).to_string()).collect();
    match (&p[..], d.between()) {
        ([one], _) => format!("port {one} to ground"),
        ([a, b], true) => format!("port {a} to {b}"),
        (_, true) => format!("between ports {}", p.join(",")),
        _ => format!("ports {} to ground", p.join(",")),
    }
}

/// Four digits and a prefix.
fn quantity(x: f64, unit: &str) -> String {
    let list = [
        (1e9, "G"),
        (1e6, "M"),
        (1e3, "k"),
        (1.0, ""),
        (1e-3, "m"),
        (1e-6, "u"),
        (1e-9, "n"),
        (1e-12, "p"),
        (1e-15, "f"),
    ];
    let (k, name) = list
        .into_iter()
        .find(|(k, _)| x.abs() >= *k)
        .unwrap_or((1.0, ""));
    let y = x / k;
    let digits = match y.abs() {
        y if y < 10.0 => 3,
        y if y < 100.0 => 2,
        _ => 1,
    };
    format!("{y:.digits$} {name}{unit}")
}

/// `|S_ij|` off the diagonal and `min(|1 + S_ii|, |1 - S_ii|, 1)` on it: the size that a relative
/// error of an entry refers to. The second form keeps very small and very large port impedances.
fn entry_size(s: &[C64], p: usize, i: usize, j: usize) -> f64 {
    let x = s[i * p + j];
    if i != j {
        return abs(x);
    }
    let a = abs(C64::new(1.0 + x.re, x.im));
    let b = abs(C64::new(1.0 - x.re, x.im));
    let m = if a < b { a } else { b };
    if m < 1.0 { m } else { 1.0 }
}

/// The smallest entry size that is resolved.
const FLOOR: f64 = 1e-5;

/// The height of a resonance that no sample shows may differ by this, or by this share, when the samples around it
/// are left out ([`Data::tells`]): the limit for a single error.
const TELLS: f64 = 0.1;
/// A largest error above this many deviations of the noise is worth a look for a sharper resonance.
const LEFT: f64 = 6.0;
/// Part of the largest single error to which a fit with sharper poles has to bring it to replace the model, and
/// from which on a resonance that the data do not tell is worth a warning.
const HELD: f64 = 0.5;
/// An error of S at the points left out ([`Data::spacing`]) that is said.
const APART: f64 = 0.03;
/// A step of the file from this part of one that is too wide counts as too wide.
const WIDE: f64 = 0.8;
const DOUBT_FROM: f64 = 0.8;

/// The data in the form the fit needs.
#[derive(Clone)]
struct Data {
    p: usize,
    /// All points; `w[0]` may be 0.
    w: Vec<f64>,
    f: Vec<f64>,
    /// `P x P` per point, made symmetric if the model is.
    s: Vec<C64>,
    /// Weights of the errors in the report.
    weight: Vec<f64>,
    /// Entries that are fitted, `i * P + j`.
    entries: Vec<usize>,
    reciprocal: bool,
    s0: Option<Vec<f64>>,
    /// Noise of every value of `s`, and of most of them.
    own: Vec<f64>,
    level: f64,
    /// Directions with a small quantity somewhere in the band.
    low: Vec<Direction>,
    /// This many points from [`Data::first`] on are no data ([`Data::prolonged`]).
    made: usize,
}

impl Data {
    /// Index of the first point above 0 Hz.
    fn first(&self) -> usize {
        usize::from(self.w[0] == 0.0)
    }

    /// Mean square of the weighted error of the noise in the fitted entries of the points `keep`.
    fn floor(&self, keep: impl Fn(usize) -> bool, weight: &[f64]) -> Vec<f64> {
        let pp = self.p * self.p;
        let points = (self.first()..self.w.len()).filter(|k| keep(*k));
        points
            .flat_map(|k| self.entries.iter().map(move |e| k * pp + e))
            .map(|i| 2.0 * (self.own[i] * weight[i]) * (self.own[i] * weight[i]))
            .collect()
    }

    /// The fitted entries of the points `keep` (above 0 Hz).
    fn pick(&self, keep: impl Fn(usize) -> bool, weight: &[f64]) -> (Vec<f64>, Vec<C64>, Vec<f64>) {
        let pp = self.p * self.p;
        let (mut w, mut f, mut g) = (Vec::new(), Vec::new(), Vec::new());
        for k in (self.first()..self.w.len()).filter(|k| keep(*k)) {
            w.push(self.w[k]);
            f.extend(self.entries.iter().map(|e| self.s[k * pp + e]));
            g.extend(self.entries.iter().map(|e| weight[k * pp + e]));
        }
        (w, f, g)
    }

    /// With points between 0 Hz and the first one, made by [`Below`]: the poles of a fit are free there,
    /// and the C of a series capacitor could be twice as large a decade below the data. They count
    /// little. `None` without a value at 0 Hz, without small quantities, or if the low end does not fix the
    /// curve (a wrong row at 0 Hz).
    fn prolonged(&self) -> Option<Data> {
        let (pp, start) = (self.p * self.p, self.first());
        let s0 = self.s0.as_ref().filter(|_| !self.low.is_empty())?;
        let (w, s) = (&self.w[start..], &self.s[start * pp..]);
        let s0 = self.lossless(s0)?;
        // where the frequency domain would warn, the curve is no better than none
        if !(doubt(self.p, &s0, w, s, BELOW[0] * w[0]).0 <= DOUBT) {
            return None;
        }
        let below = Below::new(self.p, &s0, w, s)?;
        let mut d = self.clone();
        for (k, x) in BELOW.iter().enumerate() {
            let (at, w) = (start + k, x * w[0]);
            d.w.insert(at, w);
            d.f.insert(at, x * self.f[start]);
            let s = below.s(w);
            if !s.iter().all(|x| x.re.is_finite() && x.im.is_finite()) {
                return None;
            }
            d.s.splice(at * pp..at * pp, s);
            let own = self.own[start * pp..(start + 1) * pp].to_vec();
            d.own.splice(at * pp..at * pp, own);
        }
        d.made = BELOW.len();
        Some(d)
    }

    /// `S(0)` where an open or a short circuit up to the noise is one: a leak of some megohms, or a gain,
    /// that is only noise would bend the curve of [`Below`]. `None` if that cannot be said.
    fn lossless(&self, s0: &[f64]) -> Option<Vec<f64>> {
        let p = self.p;
        let near = 5.0 * self.level;
        if !self.reciprocal {
            return (near < 1e-6).then(|| s0.to_vec());
        }
        // eigenvalues of a symmetric matrix as singular values: 3 more makes all of them positive
        let mut m = to_complex(s0);
        for i in 0..p {
            m[i * p + i].re += 3.0;
        }
        let d = svd(p, &m)?;
        let mut out = s0.to_vec();
        for (q, e) in d.s.iter().enumerate() {
            let e = e - 3.0;
            let to = if e < 0.0 { -1.0 } else { 1.0 };
            if (e - to).abs() <= near {
                let v = &d.v[q * p..(q + 1) * p];
                for (k, x) in out.iter_mut().enumerate() {
                    *x += (to - e) * v[k / p].re * v[k % p].re;
                }
            }
        }
        Some(out)
    }

    /// The few points of [`Data::prolonged`] against the many of the data: with this factor their mean
    /// square counts like that of the data.
    fn share(&self) -> f64 {
        let k = (self.w.len() - self.first()) as f64 / BELOW.len() as f64;
        if k < 25.0 { k.sqrt() } else { 5.0 }
    }

    /// `1 / sqrt(max(size, FLOOR)^2 + blur^2)` per value, `blur^2 = 2 (level / target)^2 +
    /// 2 (own / share)^2` with the noise `level` of all the data and the `own` noise of the value:
    /// noise alone then gives a weighted error of at most `target`, or `share` where it is larger than
    /// `level`.
    fn weights(&self, level: f64, target: f64, share: f64) -> Vec<f64> {
        let p = self.p;
        let blur = 2.0f64.sqrt() * level / target;
        let mut weight = Vec::with_capacity(self.s.len());
        for (m, own) in self.s.chunks(p * p).zip(self.own.chunks(p * p)) {
            for i in 0..p {
                for j in 0..p {
                    let a = entry_size(m, p, i, j);
                    let a = if a > FLOOR { a } else { FLOOR };
                    let own = own[i * p + j];
                    // the level counts once
                    let more = if own > level {
                        2.0 * (own * own - level * level) / (share * share)
                    } else {
                        0.0
                    };
                    weight.push(1.0 / (a * a + blur * blur + more).sqrt());
                }
            }
        }
        for w in &mut weight[self.first() * p * p..][..self.made * p * p] {
            *w *= BELOW_S * self.share();
        }
        weight
    }

    /// The small quantities ([`crate::small`]) as sums of fitted entries, at at most `rows` samples
    /// together. Their errors count in the quantity `q` itself: [`REACTIVE`] of its size for the
    /// imaginary part, [`LOSS`] of the real part for the real part, both not below what the noise
    /// allows, are worth as much as `target`.
    fn sums(&self, keep: impl Fn(usize) -> bool, target: f64, rows: usize) -> Vec<Sum> {
        let (p, start) = (self.p, self.first());
        let pp = p * p;
        let kept: Vec<usize> = (start..self.w.len()).filter(|k| keep(*k)).collect();
        // pairs of directions at right angles, unless there are too many
        let mut pairs = Vec::new();
        for (i, u) in self.low.iter().enumerate() {
            for (j, v) in self.low.iter().enumerate() {
                let once = i < j || i != j && !self.reciprocal;
                if once && crate::linalg::dot(&u.v, &v.v).abs() < 0.1 {
                    pairs.push((u, v));
                }
            }
        }
        if 8 * (self.low.len() + pairs.len()) > SUM_ROWS {
            pairs.clear();
        }
        let count = self.low.len() + pairs.len();
        let most = rows / if count == 0 { 1 } else { count };
        let most = if most > 8 { most } else { 8 };
        // what the entry e takes part in a sum u^T S v
        let entry = |u: &Direction, v: &Direction, e: usize| {
            let c = u.v[e / p] * v.v[e % p];
            if self.reciprocal && e / p != e % p {
                c + u.v[e % p] * v.v[e / p]
            } else {
                c
            }
        };
        let level = |own: f64| if own > self.level { own } else { self.level };
        // one row of `step`, and all that are no data
        let thinned = |at: Vec<Row>, step: usize| -> Vec<Row> {
            let made = at.iter().filter(|r| kept[r.k] < start + self.made).count();
            let step = if step > 1 { step } else { 1 };
            let one = |q: usize| q < made || (q - made).is_multiple_of(step);
            (at.into_iter().enumerate())
                .filter(|(q, _)| one(*q))
                .map(|(_, r)| r)
                .collect()
        };
        let sum = |d: &Direction| {
            let c = |e: usize| d.v[e / p] * d.v[e % p];
            let of = self.entries.iter().enumerate().map(|(q, e)| {
                let twice = self.reciprocal && e / p != e % p;
                (q, if twice { 2.0 * c(*e) } else { c(*e) })
            });
            let mut at = Vec::new();
            for (q, k) in kept.iter().enumerate() {
                let s = d.of(&self.s[k * pp..(k + 1) * pp]);
                if d.size(s) > small::NEAR {
                    continue;
                }
                let z = d.quantity(s);
                let mut noise = 0.0;
                for (e, own) in self.own[k * pp..(k + 1) * pp].iter().enumerate() {
                    let own = if *own > self.level { *own } else { self.level };
                    noise += (c(e) * own) * (c(e) * own);
                }
                let turn = d.slope(s);
                let noise = noise * (turn.re * turn.re + turn.im * turn.im);
                let blur = noise / (target * target);
                let size = abs(z);
                let size = if size > FLOOR { size } else { FLOOR };
                let loss = z.re.abs();
                let loss = if loss > LOSSLESS * size {
                    loss
                } else {
                    LOSSLESS * size
                };
                let weight = |share: f64, x: f64| 1.0 / (x * x / (share * share) + blur).sqrt();
                let (mut a, mut b) = (weight(LOSS, loss), weight(REACTIVE, size));
                if *k < start + self.made {
                    b *= BELOW_SUM * self.share();
                    a = b;
                }
                at.push(Row {
                    k: q,
                    turn,
                    weight: (a, b),
                    noise: noise * (a * a + b * b),
                });
            }
            let step = at.len().div_ceil(most);
            Sum {
                of: of.filter(|x| x.1.abs() > 1e-9).collect(),
                at: thinned(at, step),
            }
        };
        // The coupling of two directions: between two small quantities x and y an error of S is worth
        // 1 / (2 sqrt(x y)), as a part of what each one alone does.
        let coupling = |u: &Direction, v: &Direction| {
            let mut at = Vec::new();
            for (q, k) in kept.iter().enumerate() {
                let s = &self.s[k * pp..(k + 1) * pp];
                let (a, b) = (u.of(s), v.of(s));
                if u.size(a) > small::NEAR || v.size(b) > small::NEAR {
                    continue;
                }
                let mut noise = 0.0;
                for (e, own) in self.own[k * pp..(k + 1) * pp].iter().enumerate() {
                    let c = u.v[e / p] * v.v[e % p] * level(*own);
                    noise += c * c;
                }
                let noise = 0.25 * noise;
                let blur = noise / (target * target);
                let (a, b) = (u.quantity(a), v.quantity(b));
                let larger = |x: f64, y: f64| if x > y { x } else { y };
                let size = larger((abs(a) * abs(b)).sqrt(), FLOOR);
                let loss = larger((a.re * b.re).abs().sqrt(), LOSSLESS * size);
                let weight = |share: f64, x: f64| 1.0 / (x * x / (share * share) + blur).sqrt();
                let (mut a, mut b) = (weight(LOSS, loss), weight(REACTIVE, size));
                if *k < start + self.made {
                    b *= BELOW_SUM * self.share();
                    a = b;
                }
                at.push(Row {
                    k: q,
                    turn: C64::new(0.5, 0.0),
                    weight: (a, b),
                    noise: noise * (a * a + b * b),
                });
            }
            let step = at.len().div_ceil(most);
            let of = self.entries.iter().enumerate();
            Sum {
                of: of
                    .map(|(q, e)| (q, entry(u, v, *e)))
                    .filter(|x| x.1.abs() > 1e-9)
                    .collect(),
                at: thinned(at, step),
            }
        };
        let mut out: Vec<Sum> = self.low.iter().map(sum).collect();
        for (u, v) in pairs {
            out.push(coupling(u, v));
        }
        out.retain(|q| q.at.len() >= 4);
        out
    }

    /// The row at 0 Hz is one noisy sample; the R of a 1 mohm shunt is far better known from all points
    /// of the low end. Where both agree within the noise, the mean of all of them takes the place of
    /// the row. Returns the number of directions that were changed.
    fn average_at_zero(&mut self) -> Vec<(Vec<f64>, usize)> {
        let (p, start) = (self.p, self.first());
        let pp = p * p;
        let mut means = Vec::new();
        let Some(z) = &mut self.s0 else { return means };
        let s = &self.s[start * pp..];
        for d in small::directions(p, &s[..pp]) {
            let zero: Vec<C64> = z.iter().map(|x| C64::new(*x, 0.0)).collect();
            let old = d.of(&zero).re;
            let Some((new, count)) = small::at_zero(&d, &self.w[start..], s, old, self.level)
            else {
                continue;
            };
            for (e, z) in z.iter_mut().enumerate() {
                *z += d.v[e / p] * d.v[e % p] * (new - old);
            }
            means.push((d.v, count));
        }
        means
    }

    /// The small quantities of a model against the data, at the low end and at resonances.
    fn quantities(&self, r: &Rational, s0: &[f64]) -> Vec<(Direction, Vec<Value>)> {
        let (p, start) = (self.p, self.first());
        let pp = p * p;
        let (w, s) = (&self.w[start..], &self.s[start * pp..]);
        let zero: Vec<C64> = s0.iter().map(|x| C64::new(*x, 0.0)).collect();
        let model = |w: f64| r.eval(w);
        let mut out = Vec::new();
        for d in small::directions(p, &s[..pp]) {
            let v = small::values(&d, w, s, &model, d.of(&zero).re, self.level);
            if !v.is_empty() {
                out.push((d, v));
            }
        }
        for d in &self.low {
            let v = small::resonance(d, w, s, &model, self.level);
            if !v.is_empty() {
                out.push((d.clone(), v));
            }
        }
        out
    }

    /// The weighted error of the small quantities of a model: the largest root mean square of one of
    /// them, noise subtracted, in the units of the target.
    fn misfit(&self, r: &Rational) -> f64 {
        let (pp, start) = (self.p * self.p, self.first());
        let mut worst = 0.0;
        for q in self.sums(|_| true, 1e-3, SUM_ROWS) {
            let mut sum = 0.0;
            for row in &q.at {
                let k = start + row.k;
                let v = r.eval(self.w[k]);
                let of = |e: &usize| sub(v[*e], self.s[k * pp + e]);
                let d = q.add(&self.entries.iter().map(of).collect::<Vec<C64>>());
                let (x, y) = row.parts(d.re, d.im);
                sum += x * x + y * y - row.noise;
            }
            let v = sum / q.at.len() as f64;
            if v > worst || v.is_nan() {
                worst = v;
            }
        }
        worst.sqrt()
    }

    fn fit(
        &self,
        keep: impl Fn(usize) -> bool,
        weight: &[f64],
        s0: Option<&[f64]>,
        opt: &rational::Options,
        from: &[C64],
        begin: &mut dyn FnMut(f64, f64),
    ) -> Option<rational::Fit> {
        let floor = self.floor(&keep, weight);
        let sums = self.sums(&keep, opt.target, SUM_ROWS);
        let (w, f, weight) = self.pick(keep, weight);
        let z: Option<Vec<f64>> = s0.map(|s| self.entries.iter().map(|e| s[*e]).collect());
        let s = Samples {
            w: &w,
            f: &f,
            weight: &weight,
            at_zero: z.as_deref(),
            floor: &floor,
            sums: &sums,
        };
        let mut fit = rational::fit_from(&s, opt, from, begin)?;
        // back to all entries
        let (p, m) = (self.p, self.entries.len());
        let spread = |x: &[f64]| {
            let mut v = vec![0.0; p * p];
            for (e, x) in self.entries.iter().zip(x) {
                v[*e] = *x;
                if self.reciprocal {
                    v[(e % p) * p + e / p] = *x;
                }
            }
            v
        };
        let r = &fit.model;
        let coef = r.coef.chunks(m).flat_map(spread).collect();
        fit.model = Rational {
            poles: r.poles.clone(),
            coef,
            d: spread(&r.d),
        };
        Some(fit)
    }

    /// Do the data tell the height of every resonance of `r` that no sample shows ([`unseen`]), with `all` of every
    /// one sharper than half the step and higher than [`TELLS`]? Without the two
    /// samples around each of them the others must give the same one: one that only passes through a bad sample or
    /// bends the curve between two samples is gone then.
    fn tells(&self, r: &Rational, all: bool) -> bool {
        let w = &self.w;
        let mut out = vec![false; w.len()];
        let mut at = Vec::new();
        let own = r.residues();
        for (j, (p, res)) in r.poles.iter().zip(own.chunks(r.d.len())).enumerate() {
            let k = w.partition_point(|x| *x < p.im);
            let inside = p.im > 0.0 && k > 0 && k < w.len();
            if inside && (unseen(w, k, *p) || all && narrow(w, k, *p) && height(*p, res) > TELLS) {
                (out[k - 1], out[k]) = (true, true);
                at.push(j);
            }
        }
        if at.is_empty() {
            return true;
        }
        let (w, f, weight) = self.pick(|k| !out[k], &self.weight);
        if w.len() < 2 * r.order() {
            return false;
        }
        let z: Option<Vec<f64>> = self
            .s0
            .as_ref()
            .map(|s| self.entries.iter().map(|e| s[*e]).collect());
        let s = Samples {
            w: &w,
            f: &f,
            weight: &weight,
            at_zero: z.as_deref(),
            floor: &[],
            sums: &[],
        };
        let other = rational::solve(&s, r.poles.clone(), 0.0).residues();
        let (pp, m) = (self.p * self.p, self.entries.len());
        at.iter().all(|j| {
            let re = r.poles[*j].re.abs();
            let (mut top, mut off) = (0.0, 0.0);
            for (e, x) in self.entries.iter().zip(&other[j * m..]) {
                let y = own[j * pp + e];
                let (h, d) = (abs(y) / re, abs(sub(*x, y)) / re);
                top = if h > top { h } else { top };
                off = if d > off || d.is_nan() { d } else { off };
            }
            off <= TELLS || off <= TELLS * top
        })
    }

    /// Is an entry of `r` above [`SWINGS`] between two points?
    fn swings(&self, r: &Rational) -> bool {
        let above = |w: f64| r.eval(w).iter().any(|x| abs(*x) > SWINGS);
        let w = &self.w[self.first()..];
        (w.windows(2)).any(|w| (1..4).any(|i| above(w[0] + 0.25 * i as f64 * (w[1] - w[0]))))
    }

    /// From which frequency (rad/s) on do the points not tell what is between them? The poles of `r` with the best
    /// coefficients for every second point miss one of the others by more than [`APART`], and by far more than `r`
    /// itself does, and so does a line through its neighbours: the first such place shows how wide a step is too
    /// wide. The answer is where the points themselves are about that far apart ([`WIDE`]).
    fn spacing(&self, r: &Rational) -> Option<f64> {
        let (pp, start, w) = (self.p * self.p, self.first(), &self.w);
        let left = |k: usize| k > start && k + 1 < w.len() && (k - start) % 2 == 1;
        let (at, f, weight) = self.pick(|k| !left(k), &self.weight);
        let z = (self.s0.as_ref()).map(|s| self.entries.iter().map(|e| s[*e]).collect::<Vec<_>>());
        let s = Samples {
            w: &at,
            f: &f,
            weight: &weight,
            at_zero: z.as_deref(),
            floor: &[],
            sums: &[],
        };
        let half = rational::solve(&s, r.poles.clone(), 0.0);
        let missed = |k: &usize| {
            let (a, b) = (half.eval(w[*k]), r.eval(w[*k]));
            self.entries.iter().enumerate().any(|(q, e)| {
                let [s0, s, s1] = [k - 1, *k, k + 1].map(|k| self.s[k * pp + e]);
                let (other, own) = (abs(sub(a[q], s)), abs(sub(b[*e], s)));
                // many poles can fail alone, on noise or between points that a line follows
                let bend = 0.5 * abs(sub(sub(s, s0), sub(s1, s)));
                other > APART && other > LEFT * own && bend > APART
            })
        };
        let k = (start..w.len()).filter(|k| left(*k)).find(missed)?;
        let step = WIDE * (w[k + 1] - w[k - 1]);
        (k..w.len() - 1)
            .find(|i| w[i + 1] - w[*i] >= step)
            .map(|i| w[i])
    }

    /// The weighted root mean square of the error of the worst entry, the noise taken out.
    fn excess(&self, weight: &[f64], r: &Rational) -> f64 {
        let (pp, start) = (self.p * self.p, self.first());
        let mut per = vec![0.0; pp];
        for k in start..self.w.len() {
            let v = r.eval(self.w[k]);
            for (e, per) in per.iter_mut().enumerate() {
                let q = k * pp + e;
                let d = sub(v[e], self.s[q]);
                let own = self.own[q];
                *per += (d.re * d.re + d.im * d.im - 2.0 * own * own) * (weight[q] * weight[q]);
            }
        }
        let mut worst = 0.0;
        for x in per {
            if x > worst || x.is_nan() {
                worst = x;
            }
        }
        (worst / (self.w.len() - start) as f64).sqrt()
    }

    fn error(&self, r: &Rational, keep: impl Fn(usize) -> bool) -> FitError {
        let p = self.p;
        let pp = p * p;
        let mut e = FitError {
            max: 0.0,
            max_at: (0, 0),
            max_f: self.f[0],
            rms: 0.0,
            weighted: 0.0,
            weighted_at: (0, 0),
        };
        let mut per = vec![0.0; pp];
        let mut n = 0;
        for k in (0..self.w.len()).filter(|k| keep(*k)) {
            n += 1;
            let v = r.eval(self.w[k]);
            for (q, per) in per.iter_mut().enumerate() {
                let x = abs(sub(v[q], self.s[k * pp + q]));
                if x > e.max || x.is_nan() {
                    (e.max, e.max_at, e.max_f) = (x, (q / p, q % p), self.f[k]);
                }
                e.rms += x * x;
                let y = x * self.weight[k * pp + q];
                *per += y * y;
            }
        }
        let n = if n > 0 { n as f64 } else { 1.0 };
        e.rms = (e.rms / (n * pp as f64)).sqrt();
        for (q, x) in per.iter().enumerate() {
            let x = (x / n).sqrt();
            if x > e.weighted || x.is_nan() {
                (e.weighted, e.weighted_at) = (x, (q / p, q % p));
            }
        }
        e
    }
}

/// Entries with a larger clockwise share of their turns (per cent) are not looked at for a wrong sign.
const CLOCKWISE: f64 = 60.0;
/// With the other sign of its imaginary part an entry has to be this much nearer to a causal part, ...
const OTHER_SIGN: f64 = 0.25;
/// ... and as it is at least this far, of its largest value.
const WRONG_SIGN: f64 = 0.05;

/// What a refusal says about the entry whose phase runs backwards most, if there is one: poles in the left
/// half plane follow it with the other sign of its imaginary part, but not as it is. The clockwise share of
/// its turns alone is no proof: a few wide steps of an uneven sweep decide it.
fn backwards(net: &NPort) -> String {
    let p = net.n();
    let start = usize::from(net.f().first() == Some(&0.0));
    let w: Vec<f64> = net.f()[start..]
        .iter()
        .map(|f| std::f64::consts::TAU * f)
        .collect();
    let weight = vec![1.0; w.len()];
    let opt = rational::Options {
        max_order: 40,
        ..rational::Options::default()
    };
    let error = |h: &[C64]| {
        let s = Samples {
            w: &w,
            f: h,
            weight: &weight,
            at_zero: None,
            floor: &[],
            sums: &[],
        };
        rational::fit(&s, &opt).map(|f| f.misfit.rms)
    };
    let mut worst: Option<((usize, usize), f64)> = None;
    for e in 0..p * p {
        let h: Vec<C64> = (start..net.f().len()).map(|k| net.at(k)[e]).collect();
        if clockwise_share(&h).is_none_or(|x| x > CLOCKWISE) {
            continue;
        }
        let turned: Vec<C64> = h.iter().map(|x| C64::new(x.re, -x.im)).collect();
        let (Some(own), Some(other)) = (error(&h), error(&turned)) else {
            continue;
        };
        let mut top = 0.0;
        for x in &h {
            if abs(*x) > top {
                top = abs(*x);
            }
        }
        let wrong = own > WRONG_SIGN * top && other < OTHER_SIGN * own;
        if wrong && worst.is_none_or(|w| own / top > w.1) {
            worst = Some(((e / p, e % p), own / top));
        }
    }
    worst.map_or(String::new(), |(at, _)| {
        format!(
            "; the phase of {} runs backwards (only with the other sign of its imaginary part it is that of a \
             real part): a wrong sign or column in the file",
            entry(at)
        )
    })
}

/// Evenly spaced broad poles in the band for the nearest passive model, next to those of the search.
const BROAD: usize = 16;
/// With four times as many the error between the samples has to stay above this part. A search that
/// ended with too few poles falls to less than half.
const SETTLED: f64 = 0.9;
/// Smaller contradictions do not count: files without one come out at up to 0.004.
const CONTRADICTS: f64 = 0.005;
/// The error of the samples is well below this part of what every second one gives.
const RESOLVED: f64 = 1.0 / 3.0;
/// A model may miss contradicting samples by this much more than the nearest one.
const AS_NEAR: f64 = 1.25;
/// Largest weights of small entries in the nearest passive model, the first that is good enough counts.
const CAPS: [f64; 3] = [10.0, 100.0, 1.0];
/// That model stays this much below 1 on its grid, so that the proof finds little to correct.
const ROOM: f64 = 3e-3;

/// What the samples say against themselves.
struct Contradiction {
    /// Root mean square of the worst entry of `S`, that entry, and the largest single value.
    size: f64,
    at: (usize, usize),
    single: f64,
    /// Share of the points with a singular value of 1.
    cut: f64,
}

impl Data {
    /// Root mean square of the worst entry of `S - data`, that entry and the largest single value.
    fn plain(&self, r: &Rational) -> (f64, (usize, usize), f64) {
        let (p, start) = (self.p, self.first() + self.made);
        let pp = p * p;
        let (mut sum, mut single) = (vec![0.0; pp], 0.0);
        for k in start..self.w.len() {
            for (e, v) in r.eval(self.w[k]).iter().enumerate() {
                let d = abs(sub(*v, self.s[k * pp + e]));
                sum[e] += d * d;
                if d > single || d.is_nan() {
                    single = d;
                }
            }
        }
        let mut top = (0.0, (0, 0));
        for (e, x) in sum.iter().enumerate() {
            if *x > top.0 || x.is_nan() {
                top = (*x, (e / p, e % p));
            }
        }
        (
            (top.0 / (self.w.len() - start) as f64).sqrt(),
            top.1,
            single,
        )
    }

    /// Poles for the nearest passive model: those of the search if there is room for the broad ones next to
    /// them, else those of a search with fewer.
    fn poles_for(
        &self,
        raw: &Rational,
        max_order: usize,
        opt: &dyn Fn(usize) -> rational::Options,
        begin: &mut dyn FnMut(f64, f64),
    ) -> Option<Vec<C64>> {
        let broad = rational::order(&joint::ladder(1.0, BROAD));
        if raw.order() + broad <= max_order {
            return Some(raw.poles.clone());
        }
        let o = opt(max_order.checked_sub(broad).filter(|n| *n >= 8)?);
        let f = self.fit(|_| true, &self.weight, self.s0.as_deref(), &o, &[], begin)?;
        Some(f.model.poles)
    }

    /// The nearest passive model ([`joint`]), corrected to one that is proven. Every entry weighs by its
    /// size, up to `cap`: beyond that the small ones no longer settle.
    fn nearest(
        &self,
        poles: &[C64],
        cap: f64,
        max_order: usize,
    ) -> Option<(Rational, Rational, Correction)> {
        let start = self.first() + self.made;
        let (p, pp) = (self.p, self.p * self.p);
        let points = self.w.len() - start;
        let mut each = vec![0.0; pp];
        for row in self.weight[start * pp..].chunks(pp) {
            for (e, x) in each.iter_mut().zip(row) {
                *e += x * x / points as f64;
            }
        }
        for e in &mut each {
            *e = e.sqrt().clamp(1.0, cap);
        }
        let goal = joint::Goal {
            p,
            w: &self.w[start..],
            s: &self.s[start * pp..],
            at_zero: self.s0.as_deref(),
            symmetric: self.reciprocal,
            limit: 1.0 - ROOM,
            weight: &each,
        };
        let last = self.w[self.w.len() - 1];
        let poles = joint::joined(poles, &joint::ladder(last, BROAD));
        let raw = joint::nearest(&goal, &poles)?.model;
        let weight: Vec<f64> = each.iter().copied().cycle().take(points * pp).collect();
        let target = Target {
            w: goal.w,
            weight: &weight,
            sums: &[],
            at_zero: self.s0.as_deref(),
            enough: 1e-3,
            max_order,
        };
        let (model, c) = enforce(&raw, &target);
        c.passive.then_some((raw, model, c))
    }

    /// How far the samples are from every passive causal part, if that can be told: the error of the
    /// nearest passive model ([`joint`]) once more poles no longer lower it, far above what a coarse
    /// sweep leaves open. `poles` are those of the search.
    fn contradiction(&self, poles: &[C64]) -> Option<Contradiction> {
        let start = self.first() + self.made;
        let (p, pp) = (self.p, self.p * self.p);
        let goal = joint::Goal {
            p,
            w: &self.w[start..],
            s: &self.s[start * pp..],
            at_zero: self.s0.as_deref(),
            symmetric: self.reciprocal,
            limit: 1.0,
            weight: &[],
        };
        let last = self.w[self.w.len() - 1];
        let at = |n: usize| {
            let poles = joint::joined(poles, &joint::ladder(last, n));
            joint::nearest(&goal, &poles)
        };
        let (few, many) = (at(BROAD)?, at(4 * BROAD)?);
        let (size, at, single) = self.plain(&many.model);
        let open = RESOLVED * joint::coarse(&goal);
        if !(many.between >= SETTLED * few.between && size - open > CONTRADICTS) {
            return None;
        }
        let one = |m: &&[C64]| sigma_from(p, m, 1.0 - 1e-4).is_some();
        let cut = goal.s.chunks(pp).filter(one).count() as f64 / goal.w.len() as f64;
        Some(Contradiction {
            size,
            at,
            single,
            cut,
        })
    }

    /// The highest frequency up to which the model follows the data within the limits of `opt`, the
    /// weighted error as mean over 1/20 of the points.
    fn follows(&self, r: &Rational, opt: &Options) -> f64 {
        let (p, start) = (self.p, self.first());
        let pp = p * p;
        let len = (self.w.len() - start).div_ceil(20);
        let mut good = self.f[start];
        for (k, w) in (start..self.w.len())
            .step_by(len)
            .zip(self.w[start..].chunks(len))
        {
            let mut sum = vec![0.0; pp];
            let mut top = 0.0;
            for (i, w) in w.iter().enumerate() {
                let v = r.eval(*w);
                for (e, sum) in sum.iter_mut().enumerate() {
                    let q = (k + i) * pp + e;
                    let x = abs(sub(v[e], self.s[q]));
                    if !(x <= top) {
                        top = x;
                    }
                    *sum += (x * self.weight[q]) * (x * self.weight[q]);
                }
            }
            let bad = |s: &f64| !((s / w.len() as f64).sqrt() <= opt.max_error);
            if top > opt.max_peak || sum.iter().any(bad) {
                break;
            }
            good = self.f[k + w.len() - 1];
        }
        good
    }
}

/// The median over the points, then over the `pp` entries.
fn level(own: &[f64], pp: usize) -> f64 {
    let mut per: Vec<f64> = (0..pp)
        .map(|e| {
            let mut v: Vec<f64> = own.iter().skip(e).step_by(pp).copied().collect();
            rational::median(&mut v)
        })
        .collect();
    rational::median(&mut per)
}

/// Error of a small quantity that is worth as much as the target of the fit: of the reactance as a
/// share of the quantity times 1e-3 of the target, of its loss as a share of the loss itself. A fit
/// that meets its target is within 1 % and 5 %.
const REACTIVE: f64 = 0.3;
const LOSS: f64 = 0.05;
/// A loss below this share of the quantity is none.
const LOSSLESS: f64 = 3e-3;
/// A model that meets the target is taken as the start of a second fit with the target over `FINER`,
/// unless one test for passivity of the larger model takes more work than `FINER_TEST`.
const FINER: f64 = 16.0;
const FINER_TEST: f64 = 2e9;
/// A fit above this between two points of a passive part does not follow the part there.
const SWINGS: f64 = 2.0;
/// A model whose errors are this many times the limits is refused, whatever the correction still changes.
const FAR: f64 = 1.25;
/// The second fit and its correction may take this many times the work of everything before them, or
/// `FINER_LEAST` if that is more.
const FINER_WORK: f64 = 2.5;
const FINER_LEAST: f64 = work::PER_SECOND;
/// Part of that for the search; the correction may take what is left of all of it.
const FINER_SEARCH: f64 = 0.8;
/// The second fit ends when its error, without the noise, is this part of the noise.
const BELOW_NOISE: f64 = 0.5;
/// Points below the first one, as parts of it ([`Data::prolonged`]), and what an error of S and of a
/// small quantity counts there: 2 % of S or 5 % of the quantity are worth as much as the target.
const BELOW: [f64; 4] = [0.03, 0.1, 0.25, 0.5];
const BELOW_S: f64 = 0.05;
const BELOW_SUM: f64 = 0.006;
/// The damping of residues above the band is stronger by this with small quantities: their weights are
/// high, and poles above the band with large residues would pay off.
const DAMPING_SMALL: f64 = 10.0;
/// Most samples of all small quantities together.
const SUM_ROWS: usize = 300;

/// Largest noise of a single value that is taken as such.
const MOST_NOISE: f64 = 2e-3;
/// Share of the largest accepted error at which a fit that gets no better is good enough.
const ENOUGH: f64 = 0.3;

/// Fits a model to S-parameter data. An error is a wrong request (mixed-mode data, a `dc` matrix of
/// the wrong size); data that cannot be used is a decline in the report.
pub fn fit(net: &NPort, opt: &Options) -> Result<Outcome, Error> {
    fit_within(net, opt, 0.0, &mut |_, _| ())
}

/// [`fit`] that looks for a better model than a usable one only up to `limit` units of work
/// ([`crate::work`]; 0 = no limit). `begin` is called before every part of the fit with the work
/// of the whole fit, at least and at most, as far as known then: a caller can tell the user before a
/// long fit why nothing happens. Limit and calls are the same on every machine and with any number of
/// threads.
pub fn fit_within(
    net: &NPort,
    opt: &Options,
    limit: f64,
    begin: &mut dyn FnMut(f64, f64),
) -> Result<Outcome, Error> {
    work::counted_until_usable(limit, || {
        let mut o = whole(net, opt, true, begin)?;
        let gain = |f: &Finding| matches!(f.cause, Cause::Gain { .. });
        if o.model.is_none() && !opt.active && o.report.findings.iter().any(gain) {
            // a passive part with an error of the data: what the limit for the sharpness keeps out, the
            // correction for passivity can take out as well
            work::go_on();
            let other = whole(net, opt, false, begin)?;
            if other.model.is_some() {
                o = other;
            }
        }
        let large = |f: &Finding| matches!(f.cause, Cause::TooLarge { .. });
        if o.model.is_none() && o.report.findings.iter().any(large) {
            // not with a model of the usual size: any order that the points allow
            let any = Options {
                max_order: usize::MAX,
                max_states: usize::MAX,
                ..opt.clone()
            };
            work::go_on();
            o = whole(net, &any, true, begin)?;
        }
        if o.model.is_none() {
            o.report.part = work::optional(|| part(net, opt, &o.report, begin));
        }
        Ok(o)
    })
}

/// Files with so many ports that a model with this order needs the correction for many ports start with a looser
/// target.
const USUAL_ORDER: usize = 60;

/// Is the new try the better one? Each: passive, given up because of its errors, score. One that was given up is never
/// used, whatever its score: it would hide a passive one that is accepted.
pub(crate) fn replaces(new: (bool, bool, f64), old: (bool, bool, f64)) -> bool {
    match (new, old) {
        ((true, ..), (_, true, _)) => true,
        ((_, true, _), (true, ..)) => false,
        _ => new.2 < old.2,
    }
}

/// Work up to which a part of the band is tried after a decline.
const PARTS: f64 = 10.0 * work::PER_SECOND;
/// All parts together take at most this many times the work of the fit that was declined, or
/// `PARTS_LEAST` if that is more: they are only good for advice.
const PARTS_WORK: f64 = 2.0;
const PARTS_LEAST: f64 = work::PER_SECOND;
/// Most work of the search for the nearest passive model of a file about to be refused, or as much as everything
/// before it if that is more. Where it saved one it took up to 13 s and five times the work of the fits, or minutes
/// after minutes of fits.
const LAST_LOOK: f64 = 20.0 * work::PER_SECOND;

/// The look for a contradiction after a fit that ended at its limit has that much work of its own.
fn beyond<T>(f: impl FnOnce() -> T) -> T {
    if work::over() {
        work::counted(PARTS, f)
    } else {
        f()
    }
}

/// Damping above the band for a model with gain that grows with other loads, as parts of the one with which
/// `|S| = 1` there costs as much as the target. The weakest that helps is taken.
const DAMPED: [f64; 4] = [0.1, 1.0, 10.0, 100.0];

/// How the finding about the distance of the points begins.
pub const TOO_FAR: &str = "the points are too far apart";

/// Orders of the fits that are tried where no model with more poles becomes passive.
const FEW: [usize; 6] = [4, 8, 12, 16, 24, 32];

/// Largest useful [`Options::allow`]: a model that is further off says nothing about the data.
pub const MOST_ERROR: f64 = 0.1;
/// A named `allow` from here on also widens the limit for a single value, by [`WIDER`].
pub const NAMED: f64 = 0.03;
const WIDER: f64 = 1.5;

/// Which part of a declined file has a model: the points up to where the refused model leaves the
/// data, up to 1/2 and up to 1/4 of the band, the longest one first.
fn part(net: &NPort, opt: &Options, rep: &Report, begin: &mut dyn FnMut(f64, f64)) -> Option<Part> {
    let mut why = (rep.findings.iter()).filter(|f| f.verdict == Verdict::Decline);
    let shorter = |c: &Cause| {
        matches!(
            c,
            Cause::FitError { .. }
                | Cause::NotPassive { .. }
                | Cause::TooLarge { .. }
                | Cause::NarrowResonance { .. }
        )
    };
    rep.order?;
    if !why.all(|f| shorter(&f.cause)) {
        return None;
    }
    let error = |f: &Finding| matches!(f.cause, Cause::FitError { .. });
    let error = rep.findings.iter().any(error);
    let mut ends = vec![0.5 * rep.f_last, 0.25 * rep.f_last];
    if rep.follows < 0.9 * rep.f_last && rep.follows > 0.1 * rep.f_last {
        ends.push(rep.follows);
    }
    ends.sort_by(|a, b| b.total_cmp(a));
    let pp = net.n() * net.n();
    let mut tried: Option<f64> = None;
    let begun = work::used();
    let most = if PARTS_WORK * begun > PARTS_LEAST {
        PARTS_WORK * begun
    } else {
        PARTS_LEAST
    };
    let until = if begun + most < PARTS {
        begun + most
    } else {
        PARTS
    };
    for f in ends {
        let f = two_digits(f);
        // nearly the same part again tells nothing new
        if tried.is_some_and(|t| f > 0.8 * t) {
            continue;
        }
        let left = until - work::used();
        if left <= 0.0 {
            break;
        }
        let kk = net.f().partition_point(|x| *x <= f);
        let (points, s) = (net.f()[..kk].to_vec(), net.s()[..kk * pp].to_vec());
        let cut = NPort::new(points, net.z0().to_vec(), s).ok()?;
        let q = Options {
            hold_out: false,
            ..opt.clone()
        };
        let run = || (whole(&cut, &q, true, begin), work::over());
        let (o, over) = work::part(left, run);
        let o = o.ok()?;
        if o.model.is_some() {
            let above = rep.after.filter(|e| error && e.max_f > f).map(|e| e.max);
            return Some(Part::UpTo { f, above });
        }
        // given up: nothing is known about this part
        if over {
            break;
        }
        tried = Some(f);
    }
    tried.map(|f| Part::None { f })
}

/// `f` > 0 rounded down to two digits.
fn two_digits(f: f64) -> f64 {
    let mut unit = 1.0;
    while 100.0 * unit <= f {
        unit *= 10.0;
    }
    (f / unit).floor() * unit
}

/// One fit with its correction. `blunt`: no pole sharper than the samples show also for a passive part whose data
/// has gain; for a part with gain that holds always.
fn whole(
    net: &NPort,
    opt: &Options,
    blunt: bool,
    begin: &mut dyn FnMut(f64, f64),
) -> Result<Outcome, Error> {
    let begun = work::used();
    let p = net.n();
    let pp = p * p;
    if net.modes().iter().any(|m| !matches!(m, Mode::Single(_))) {
        return Err(Error::new(
            "a time-domain model needs single-ended ports; convert the mixed-mode data first",
        ));
    }
    for x in [opt.target, opt.max_error, opt.max_peak] {
        if !(x > 0.0 && x.is_finite()) {
            return Err(Error::new(format!("limit {x:?} is not a number > 0")));
        }
    }
    let f = net.f().to_vec();
    let mut s: Vec<C64> = net.s().to_vec();
    let kk = f.len();
    let start = usize::from(f.first() == Some(&0.0));
    let mut rep = Report {
        ports: p,
        points: kk,
        f_first: f.get(start).copied().unwrap_or(0.0),
        f_last: f.last().copied().unwrap_or(0.0),
        noise: 0.0,
        asymmetry: 0.0,
        reciprocal: false,
        data_sigma: 0.0,
        data_sigma_f: 0.0,
        longest_delay: 0.0,
        order: None,
        end: None,
        starts: 0,
        tries: 0,
        before: None,
        after: None,
        passivity: None,
        s0: None,
        s0_from: match (&opt.dc, start) {
            (Dc::Data, 0) => DcSource::Fit,
            (Dc::Data, _) => DcSource::Data,
            _ => DcSource::User,
        },
        s0_mean: 0,
        s0_spread: if start == 1 && opt.dc == Dc::Data {
            Spread::of_row(net)
        } else {
            Spread::default()
        },
        s0_step: None,
        hold_out: None,
        findings: Vec::new(),
        low: Vec::new(),
        part: None,
        needs: None,
        follows: 0.0,
        z0: net.z0().to_vec(),
    };
    let declined = |report: Report| {
        Ok(Outcome {
            model: None,
            report,
        })
    };
    if kk - start < MIN_SAMPLES {
        rep.find(
            Verdict::Decline,
            Cause::TooFewPoints { points: kk - start },
            format!(
                "{} points above 0 Hz are too few for a model (at least {MIN_SAMPLES})",
                kk - start
            ),
        );
        return declined(rep);
    }
    // a value far outside any S-parameter would only overflow later
    let usable = |x: &C64| x.re.abs() < 1e6 && x.im.abs() < 1e6;
    if let Some(i) = s.iter().position(|x| !usable(x)) {
        let f = f[i / pp];
        rep.find(
            Verdict::Decline,
            Cause::NotFinite { f },
            format!(
                "{} at {} is not a usable number",
                entry((i % pp / p, i % p)),
                hz(f)
            ),
        );
        return declined(rep);
    }
    let w: Vec<f64> = f.iter().map(|f| std::f64::consts::TAU * f).collect();
    let mut widest = 0.0;
    for q in f.windows(2) {
        if q[1] - q[0] > widest {
            widest = q[1] - q[0];
        }
    }
    rep.longest_delay = 0.5 / widest;

    let given = dc_values(&opt.dc, &s[start * pp..(start + 1) * pp], net.z0())?;
    if start == 1 {
        for (i, x) in s[..pp].iter_mut().enumerate() {
            *x = C64::new(given.as_ref().map_or(x.re, |g| g[i]), 0.0);
        }
    }
    // `seen` also has what the network does between coarse points: only for what is allowed
    let seen = rational::noise_level(&w, &s);
    let mut own = rational::noise_profile(&w, &s, MOST_NOISE);
    // up to this a too high value hides nothing (it counts like 1 % of a full reflection), and
    // keeps the last digits of a file out of the fit
    let harmless = 0.01 / 2.0f64.sqrt() * opt.target;
    let mut noise = level(&own, pp);
    let fine_noise = if noise > harmless / FINER {
        noise
    } else {
        harmless / FINER
    };
    if noise < harmless {
        noise = harmless;
    }
    if kk < rational::MIN_PROFILE || seen < noise {
        noise = seen;
    }
    let fine_noise = if noise < fine_noise {
        noise
    } else {
        fine_noise
    };
    rep.noise = noise;
    let mut largest = 1.0;
    for (k, m) in s.chunks(pp).enumerate() {
        if let Some(v) = sigma_from(p, m, rep.data_sigma)
            && v > rep.data_sigma
        {
            (rep.data_sigma, rep.data_sigma_f) = (v, f[k]);
        }
        for i in 0..p {
            for j in 0..i {
                let d = abs(sub(m[i * p + j], m[j * p + i]));
                if d > rep.asymmetry {
                    rep.asymmetry = d;
                }
            }
        }
        for x in m {
            if abs(*x) > largest {
                largest = abs(*x);
            }
        }
    }
    // the difference of S between 0 Hz and the first point that means nothing
    let near = 0.02 * largest + 6.0 * noise;
    let same = 1e-9f64;
    let same = if 8.0 * seen > same { 8.0 * seen } else { same };
    rep.reciprocal = rep.asymmetry <= same;

    if let Some((port, what)) = not_measured(&s, p) {
        let text = format!(
            "{what} are 1 in every row (0 dB): measured from the other side only, the file does not say what \
             happens at port {}",
            port + 1
        );
        let verdict = if opt.asked {
            Verdict::Warning
        } else {
            Verdict::Decline
        };
        rep.find(verdict, Cause::NotMeasured { port }, text);
        if !opt.asked {
            return declined(rep);
        }
    }
    let over = rep.data_sigma > 1.01 + 8.0 * seen * (p as f64).sqrt();
    // an active part may have less gain than the errors of the data, or none
    let mut gain = opt.active || over;
    // Data with gain: a narrow resonance between two samples has nothing that bounds it, or too much for the
    // correction to take out. Half a step is what [`resonances`] looks for.
    let mut sharp = if gain && (opt.active || blunt) {
        SHARP
    } else {
        0.0
    };
    // the gain that is an error of the data
    let mut too_much = 0.0;
    if over {
        let text = format!(
            "the data has gain ({:.4} at {})",
            rep.data_sigma,
            hz(rep.data_sigma_f)
        );
        let cause = Cause::Gain {
            sigma: rep.data_sigma,
            f: rep.data_sigma_f,
        };
        if opt.active {
            let text = format!("{text}; the model is not made passive");
            rep.find(Verdict::Warning, cause, text);
        } else if quality(net).is_ok_and(|q| !class(net, &q).active) {
            // an error of the data: the correction takes it out, and the error of the model shows it
            let text = format!(
                "{text}, an error in the data of a passive part: the model has none; active=1 if the gain is right"
            );
            rep.find(Verdict::Warning, cause, text);
            gain = false;
            too_much = rep.data_sigma - 1.0;
        } else {
            let text = format!("{text}; active=1 if that is right{}", backwards(net));
            rep.find(Verdict::Decline, cause, text);
            return declined(rep);
        }
    }
    let mut s0 = given;
    if let Some(z) = &mut s0 {
        let v = largest_singular_value(p, &to_complex(z));
        if v > 1.0 + 1e-6 && !gain {
            rep.find(
                Verdict::Decline,
                Cause::DcGain { sigma: v },
                format!("dc= has gain (singular value {v:.4})"),
            );
            return declined(rep);
        }
        let mut by = 0.0;
        for i in 0..p {
            for j in 0..i {
                let d = (z[i * p + j] - z[j * p + i]).abs();
                if d > by {
                    by = d;
                }
            }
        }
        if rep.reciprocal && by > same {
            rep.find(
                Verdict::Decline,
                Cause::DcAsymmetric { by },
                format!("dc= is not symmetric (by {by:.1e}), but the data is"),
            );
            return declined(rep);
        }
    } else if start == 1 {
        s0 = Some(s[..pp].iter().map(|x| x.re).collect());
    }
    if rep.reciprocal {
        for m in own.chunks_mut(pp) {
            for i in 0..p {
                for j in 0..i {
                    let (a, b) = (m[i * p + j], m[j * p + i]);
                    let v = if a > b { a } else { b };
                    (m[i * p + j], m[j * p + i]) = (v, v);
                }
            }
        }
        for m in s.chunks_mut(pp) {
            symmetrize(p, m, |a, b| {
                C64::new(0.5 * (a.re + b.re), 0.5 * (a.im + b.im))
            });
        }
        if let Some(z) = &mut s0 {
            symmetrize(p, z, |a, b| 0.5 * (a + b));
        }
    }

    let mut data = Data {
        p,
        w,
        f,
        s,
        weight: Vec::new(),
        entries: (0..pp)
            .filter(|e| !rep.reciprocal || e / p <= e % p)
            .collect(),
        reciprocal: rep.reciprocal,
        s0,
        own,
        level: noise,
        low: Vec::new(),
        made: 0,
    };
    if !gain && rep.s0_from == DcSource::Data {
        rep.s0_spread.means = data.average_at_zero();
        rep.s0_mean = rep.s0_spread.means.len();
    }
    if !gain {
        data.low = small::over_the_band(p, &data.s[start * pp..]);
    }
    // errors are reported with the weights of the wanted target
    let share = 0.5 * opt.max_error;
    data.weight = data.weights(noise, opt.target, share);
    let pairs = if noise < 3e-3 * largest {
        None
    } else {
        Some(4)
    };
    // the weights are for entries that are small somewhere; an error that S does not resolve is none
    let too_bad = |e: &FitError| {
        let within = e.weighted <= opt.max_error && e.max <= opt.max_peak * largest;
        !(within || e.max <= FLOOR)
    };

    let peak = |named: f64| {
        let k = if named >= NAMED { WIDER } else { 1.0 };
        k * opt.max_peak * largest
    };
    let asked = if opt.asked { opt.allow } else { 0.0 };
    // too far beyond the limits to come back
    let hopeless_error = |e: &FitError| {
        let within = |weighted: f64, max: f64| e.weighted <= FAR * weighted && e.max <= FAR * max;
        let runs = within(opt.max_error, peak(0.0)) || within(opt.allow, peak(asked));
        !(runs || e.max <= FAR * FLOOR)
    };

    let named = if opt.asked { opt.allow } else { 0.0 };
    let within = |e: &FitError, limit: f64, named: f64| e.weighted <= limit && e.max <= peak(named);
    // the error is the file's own: about as near as any passive model
    let excused = |e: &FitError, plain: f64, c: &Option<Contradiction>| {
        c.as_ref().is_some_and(|c| {
            let single = e.max <= peak(NAMED) || e.max <= AS_NEAR * c.single;
            plain <= AS_NEAR * c.size && e.weighted <= MOST_ERROR && single
        })
    };
    let refused_for = |e: &FitError| too_bad(e) && !within(e, opt.allow, named);
    // the look for a contradiction in the file that excuses the error, once
    let disputed: std::cell::OnceCell<Option<Contradiction>> = std::cell::OnceCell::new();
    let hopeless_model = |m: &Rational, poles: &[C64]| {
        let e = data.error(m, |_| true);
        if !hopeless_error(&e) {
            return false;
        }
        if gain || opt.allow < NAMED || !(e.weighted <= FAR * MOST_ERROR) {
            return true;
        }
        let c = disputed.get_or_init(|| data.contradiction(poles));
        !c.as_ref().is_some_and(|c| {
            let single = e.max <= FAR * peak(NAMED) || e.max <= FAR * AS_NEAR * c.single;
            data.plain(m).0 <= FAR * AS_NEAR * c.size && single
        })
    };

    // fit and correction. If the correction fails, residues above the band are damped so that |S| = 1
    // there costs as much as the target; then with 3 x the target, the error that is accepted after
    // a correction anyway. If a correction costs too much: smaller targets, as long as that helps.
    struct Try {
        score: f64,
        raw: Rational,
        model: Rational,
        fit: rational::Fit,
        correction: Option<Correction>,
        /// Target of its fit.
        target: f64,
        /// The correction was given up: no model near it is accepted.
        lost: bool,
        /// Largest single error, weighted error and small quantities ([`Data::misfit`]).
        errors: [f64; 3],
        /// Without a value at 0 Hz: S goes on from the first point to 0 Hz without a step.
        flat: bool,
    }
    let mut prolonged = if gain { None } else { data.prolonged() };
    let mut best: Option<Try> = None;
    let strict = !data.low.is_empty();
    let mut tries = 0;
    let most_tries = if prolonged.is_some() { 5 } else { 4 };
    let mut fewer = usize::MAX;
    let mut nearest = f64::INFINITY;
    let mut finer = false;
    // where the search was when a correction was given up first, and whether it went back there
    let mut again: Option<(f64, bool, bool, usize)> = None;
    let mut second = false;
    let mut usable = false;
    let mut may_take = 0.0;
    let limit = if rep.reciprocal {
        opt.max_states
    } else {
        opt.max_states / 2
    };
    // the search ends where the test for passivity would be too large
    let bounded = opt.max_order < usize::MAX || limit < usize::MAX / 2;
    // a file too large for the search with the limits: every pole costs far more there, so its first model gets
    // 3 x the target, which is accepted after a correction anyway
    let large = !bounded && crate::passive::is_large(USUAL_ORDER, p, rep.reciprocal);
    let mut target = if large { 3.0 * opt.target } else { opt.target };
    let mut damped = false;
    let max_order = if limit / p < opt.max_order {
        limit / p
    } else {
        opt.max_order
    };
    let (mut cap, mut detour) = (max_order, true);
    while tries < most_tries || finer {
        let o = rational::Options {
            target: if finer { BELOW_NOISE * target } else { target },
            max_order: if fewer < cap { fewer } else { cap },
            enough: ENOUGH * opt.max_error,
            start_pairs: pairs,
            damping: if damped {
                let more = if strict { DAMPING_SMALL } else { 1.0 };
                more * target * ((kk - start) as f64 / rational::OUTSIDE as f64).sqrt()
            } else {
                0.0
            },
            sharp: if finer { SHARP } else { sharp },
            first: prolonged.as_ref().map_or(0, |d| d.made),
        };
        let noise = if finer { fine_noise } else { noise };
        let weight = data.weights(noise, target, share);
        let from = match &best {
            Some(b) if finer => b.raw.poles.clone(),
            _ => Vec::new(),
        };
        let run = |begin: &mut dyn FnMut(f64, f64)| match &prolonged {
            Some(d) => {
                let weight = d.weights(noise, target, share);
                d.fit(|_| true, &weight, d.s0.as_deref(), &o, &from, begin)
            }
            None => data.fit(|_| true, &weight, data.s0.as_deref(), &o, &from, begin),
        };
        let fit_from = work::used();
        let fit = if finer {
            let used = work::used();
            let most = FINER_WORK * (used - begun);
            let most = if most > FINER_LEAST {
                most
            } else {
                FINER_LEAST
            };
            may_take = used + most;
            work::part(FINER_SEARCH * most, || {
                run(&mut |a, b| begin(used + a, used + b))
            })
        } else {
            run(begin)
        };
        let Some(fit) = fit else {
            break;
        };
        tries += 1;
        // whether it can be used is known after the correction
        if !usable {
            work::go_on();
        }
        let raw = fit.model.clone();
        let fit_work = work::used() - fit_from;
        let end = fit.end;
        let raw_error = data.error(&raw, |_| true);
        // with a warning too
        let asked = if opt.asked { opt.allow } else { 0.0 };
        let runs = |e: &FitError| !too_bad(e) || e.weighted <= opt.allow && e.max <= peak(asked);
        if gain && runs(&raw_error) {
            work::usable();
        }
        let test = crate::passive::work_of_check(raw.order(), p, rep.reciprocal);
        // beyond the limit a correction only tells what would be enough: not at any price
        let to = |limit: f64| raw_error.weighted <= limit;
        let useful = to(opt.max_error) || to(opt.allow) || to(MOST_ERROR) && 10.0 * test <= PARTS;
        let useful = useful && raw_error.max <= peak(MOST_ERROR);
        if !useful && cap < max_order {
            (cap, detour) = (max_order, false);
            (prolonged, damped) = (None, prolonged.is_none());
            continue;
        }
        if gain || !useful {
            if best.is_none() {
                best = Some(Try {
                    target,
                    score: f64::INFINITY,
                    model: raw.clone(),
                    raw,
                    fit,
                    correction: None,
                    lost: false,
                    errors: [f64::INFINITY; 3],
                    flat: true,
                });
            }
            break;
        }
        // three tests are the least
        let used = work::used();
        begin(used + 3.0 * test, used + 40.0 * test);
        let mut sums = data.sums(|_| true, target, SUM_ROWS);
        for (e, _) in sums.iter_mut().flat_map(|s| &mut s.of) {
            *e = data.entries[*e];
        }
        let goal = Target {
            w: &data.w[start..],
            weight: &weight[start * pp..],
            sums: &sums,
            at_zero: data.s0.as_deref(),
            enough: if finer || large { target } else { opt.target },
            max_order,
        };
        // whether it is refused is known long before the last places are passive: from there on the correction
        // may cost as much as the fit
        let (model, c, lost) = if finer {
            let (model, c) = work::part(may_take - work::used(), || enforce(&raw, &goal));
            (model, c, false)
        } else {
            let lost = |m: &Rational| hopeless_model(m, &raw.poles);
            let price = Price {
                lost: &lost,
                most: if fit_work < PARTS { fit_work } else { PARTS },
            };
            enforce_for(&raw, &goal, Some(&price), &mut |work| {
                begin(used + 0.4 * work, used + 1.2 * work)
            })
        };
        let small = data.misfit(&model);
        let e = data.error(&model, |_| true);
        // Most corrections come to an end, so one that was given up counts as passive with these errors at first. If
        // that leads to no model, the search goes on from there as after a failure.
        let ended = c.passive || lost && !second;
        let error = if ended { e.weighted } else { f64::INFINITY };
        let failed = !ended;
        if lost && !second && again.is_none() {
            again = Some((target, damped, prolonged.is_some(), tries));
        }
        if c.passive && runs(&e) {
            usable = true;
            work::usable();
        }
        // the correction costs more than the fit
        let more = error > ENOUGH * opt.max_error && error > 1.5 * raw_error.weighted
            || error > opt.max_error && raw_error.weighted <= opt.max_error;
        // with small quantities it can end up in a few values at the end of the band
        let high = if raw.order() > 60 { 1.0 } else { 2.0 } * opt.max_error;
        let peak = strict && e.max > high && e.max > 2.0 * raw_error.max;
        let costly = c.passive && (more || peak);
        let zero = match &data.s0 {
            Some(z) => z.iter().map(|x| x * c.dc_factor).collect(),
            None => model.at_zero(),
        };
        let low = data.quantities(&model, &zero);
        let off = worst(&low, &|_, _| true).map_or(0.0, |(_, v)| v.off() / allowed(v));
        // a small quantity that is off: once more with a smaller target, but not many more poles
        fewer = if ended && !costly && off > 1.0 && error <= 3.0 * opt.target {
            2 * raw.order() + 8
        } else {
            usize::MAX
        };
        // further fits that do not bring it clearly nearer never do
        let hopeless = ended && off > NEARER * nearest && off > 1.0;
        if ended && off > 1.0 && off < nearest {
            nearest = off;
        }
        let refused = worst(&low, &|d, v| hard(d, v, opt.likely)).is_some();
        let part = if refused || off > 4.0 { 2.0 } else { 0.5 * off };
        let states = if strict { raw.order() as f64 } else { 0.0 };
        // of two that are about as good the smaller one
        let outside = if too_bad(&e) { opt.max_error } else { 0.0 };
        let known = if lost { e.weighted } else { error };
        let score = known + part * opt.max_error + 1e-5 * states + 10.0 * outside;
        let close = error <= 3.0 * opt.target || end != End::Target;
        // for a large file the first model within the limits is it: a closer one takes hours
        // and where the points allow no more poles, a smaller target finds no better one
        let capped = cap < max_order && c.passive && !too_bad(&e);
        let done = ended && off <= 1.0 && (!costly && close || large && !too_bad(&e)) || capped;
        // a further fit because of the costs has to pay
        let vain = costly
            && best.as_ref().is_some_and(|b| {
                b.score.is_finite()
                    && !(second && b.lost)
                    && !(score < rational::PROGRESS * b.score)
            });
        let errors = [e.max, error, small];
        let flat = data.s0.is_some()
            || (data.s[start * pp..].iter().zip(&zero)).all(|(a, b)| (a.re - b).abs() <= near);
        let better = |b: &Try| {
            if finer {
                let [max, error, small] = b.errors;
                let fine = |r: &Rational| data.excess(&weight, r);
                c.passive
                    && off <= 1.0
                    && (flat || !b.flat)
                    && errors[0] <= max
                    && errors[1] <= error
                    && fine(&model) <= rational::PROGRESS * fine(&b.model)
                    && (errors[2] <= 1.02 * small || errors[2] <= rational::MET * opt.target)
            } else {
                let passive = b.correction.as_ref().is_some_and(|c| c.passive);
                replaces((c.passive, lost, score), (passive, b.lost, b.score))
            }
        };
        let order = raw.order();
        let swings = detour && !usable && !finer && order > FEW[2] && data.swings(&raw);
        if best.as_ref().is_none_or(better) {
            best = Some(Try {
                target,
                score,
                raw,
                model,
                fit,
                correction: Some(c),
                lost,
                errors,
                flat,
            });
        }
        // the target is met: on from these poles down to the noise, if some more of them do it
        let more = order + order / 2 + 4;
        let larger = more as f64 / if order > 0 { order } else { 1 } as f64;
        if done
            && !lost
            && !finer
            && end == End::Target
            && more <= max_order
            && test * (larger * larger * larger) <= FINER_TEST
            && !work::over()
        {
            let fine = data.weights(fine_noise, opt.target / FINER, share);
            let e = data.excess(&fine, &best.as_ref().expect("a model").model);
            if e > BELOW_NOISE * opt.target / FINER {
                finer = true;
                target = opt.target / FINER;
                fewer = more;
                continue;
            }
        }
        // too many poles for the points: between two of them the model swings, and no correction takes that away
        // Fewer poles do not swing. If they give no model either, the search goes on as without them
        if swings && !work::over() {
            cap = 2 * order / 3;
            tries -= 1;
            continue;
        }
        if cap < max_order && !usable {
            (cap, detour) = (max_order, false);
        }
        let last = finer || done || vain || hopeless || work::over();
        let mut failed = failed;
        if last
            || end != End::Target && tries > 1 && target < opt.target
            || !finer && tries >= most_tries
        {
            // nothing that runs: the first correction that was given up may be one without an end
            let runs = again.is_none()
                || best.as_ref().is_some_and(|b| {
                    let e = data.error(&b.model, |_| true);
                    let c = b.correction.as_ref().is_some_and(|c| c.passive);
                    c && (!refused_for(&e) || {
                        let c = disputed.get_or_init(|| data.contradiction(&b.raw.poles));
                        excused(&e, data.plain(&b.model).0, c)
                    })
                });
            let Some(state) = again.take().filter(|_| !runs && !work::over()) else {
                break;
            };
            let was;
            (target, damped, was, tries) = state;
            prolonged = prolonged.filter(|_| was);
            (second, failed, finer) = (true, true, false);
            (fewer, nearest) = (usize::MAX, f64::INFINITY);
        }
        if failed && prolonged.is_some() {
            prolonged = None;
        } else if failed && !damped {
            damped = true;
        } else if failed && target == opt.target {
            target = 3.0 * opt.target;
        } else if target > opt.target {
            target = opt.target / 4.0;
        } else {
            target /= 4.0;
        }
    }
    let given_up = |order: usize| {
        let at = if order > 0 {
            format!(" at order {order}")
        } else {
            String::new()
        };
        let text = format!(
            "too much work: the fit was given up{at} after about {:.0} min on one core",
            (work::used() / work::PER_SECOND / 60.0).ceil()
        );
        (Verdict::Decline, Cause::Work { order }, text)
    };
    let Some(mut best) = best else {
        if work::over() {
            let (verdict, cause, text) = given_up(0);
            rep.find(verdict, cause, text);
            return declined(rep);
        }
        return Err(Error::new("no fit")); // not reached: the data was checked above
    };
    // does the model of a part with gain grow with other loads where the file does not?
    let mut grows = None;
    let mut own = data.error(&best.model, |_| true);
    // A resonance as narrow as the grid: the limit for the sharpness made it too blunt, or several equal poles
    // at the limit meet the samples and nothing between them. A sample shows it, or clean data tell it by its
    // flanks.
    let refused = refused_for(&own);
    let pile = piled(&data.w, &best.model).is_some();
    // a sharper resonance that the data prefer without telling its height
    let mut doubt = None;
    // more than noise is left at a sample: a resonance that the model does not have shows there first
    let left = own.max > LEFT * noise || held(&data.w, &best.model);
    // nothing worth keeping: refused, or right at the samples only
    let bad = refused || pile;
    if gain && (bad || left) {
        let mut found: Option<(rational::Fit, FitError, f64, bool)> = None;
        for least in [SHARPER, 0.0] {
            // a fit that ends at the same target is no better than the one there is
            let target = if bad { opt.target } else { opt.target / FINER };
            let o = rational::Options {
                target,
                max_order,
                enough: ENOUGH * opt.max_error,
                start_pairs: pairs,
                damping: 0.0,
                sharp: least,
                first: 0,
            };
            let s0 = data.s0.as_deref();
            let Some(f) = data.fit(|_| true, &data.weight, s0, &o, &[], begin) else {
                continue;
            };
            let e = data.error(&f.model, |_| true);
            if refused_for(&e) || !(refused || e.weighted <= own.weighted) {
                continue;
            }
            // a file that runs changes its model only for a resonance that counts, and one that the other samples
            // tell too: else a sharp one through a single bad sample would be the closest model
            let sharper = sharpest(&data.w, &f.model, !bad).filter(|x| x.1 > TELLS);
            if !bad && sharper.is_none() {
                continue;
            }
            // a pile is no better than the one there is, but better than no model
            let clear = piled(&data.w, &f.model).is_none();
            let closer = |than: &FitError| e.weighted <= than.weighted && e.max <= HELD * than.max;
            let better = match &found {
                None if refused => true,
                None => clear && (pile || closer(&own)),
                Some((_, than, _, was)) => clear && (!was || closer(than)),
            };
            if (least == 0.0 || !bad) && !(better && data.tells(&f.model, !bad)) {
                // no better reason than fewer poles or a smaller error for one that nobody can check
                let n = found
                    .as_ref()
                    .map_or(best.model.order(), |f| f.0.model.order());
                if f.model.order() <= n || e.max <= DOUBT_FROM * own.max {
                    // a fit without one takes nothing back
                    doubt = sharper.or(doubt);
                }
                continue;
            }
            if !better {
                continue;
            }
            found = Some((f, e, least, clear));
            // what was open about the model before is settled by this one
            doubt = None;
        }
        if let Some((f, e, least, _)) = found {
            (best.raw, best.model) = (f.model.clone(), f.model.clone());
            best.fit = f;
            own = e;
            sharp = least;
            work::usable();
        }
    }
    if gain && !refused_for(&own) {
        let test = |r: &Rational| {
            if r.order() * p > loads::MOST {
                return Err(());
            }
            loads::grows(r, net.z0(), &data.w[start..], &data.s[start * pp..])
        };
        let mut found = test(&best.model);
        if matches!(found, Ok(Some(_))) {
            work::go_on();
            // What the samples leave open is the choice of the fit. Little gain above the band closes no
            // loop there, and fewer poles choose less. A file met as usual stays so, if that is possible.
            let mut spare: Option<(f64, rational::Fit)> = None;
            let mut quiet = None;
            let unit = opt.target * ((kk - start) as f64 / rational::OUTSIDE as f64).sqrt();
            let mut n = best.model.order();
            let mut most = max_order;
            'search: loop {
                for part in DAMPED {
                    let o = rational::Options {
                        target: opt.target,
                        max_order: most,
                        enough: ENOUGH * opt.max_error,
                        start_pairs: pairs,
                        damping: part * unit,
                        sharp,
                        first: 0,
                    };
                    let s0 = data.s0.as_deref();
                    let Some(f) = data.fit(|_| true, &data.weight, s0, &o, &[], begin) else {
                        continue;
                    };
                    let e = data.error(&f.model, |_| true);
                    if refused_for(&e) || !matches!(test(&f.model), Ok(None)) {
                        continue;
                    }
                    if too_bad(&own) || !too_bad(&e) {
                        quiet = Some(f);
                        break 'search;
                    }
                    if spare.as_ref().is_none_or(|(least, _)| e.weighted < *least) {
                        spare = Some((e.weighted, f));
                    }
                }
                n /= 2;
                most = n;
                if n < 2 {
                    break;
                }
            }
            if let Some(f) = quiet.or(spare.map(|(_, f)| f)) {
                found = Ok(None);
                (best.raw, best.model) = (f.model.clone(), f.model.clone());
                best.fit = f;
            }
            work::usable();
        }
        grows = Some(found);
    }
    // before a file is refused: is there any passive model that is nearer? A narrow limit stays a limit.
    let more = !gain && opt.allow >= NAMED;
    let passive = |c: &Option<Correction>| c.as_ref().is_some_and(|c| c.passive);
    let e = data.error(&best.model, |_| true);
    let mut against = None;
    if more && (!passive(&best.correction) || refused_for(&e)) {
        let (found, other) = beyond(|| {
            let less = |max_order| rational::Options {
                target: opt.target,
                max_order,
                enough: ENOUGH * opt.max_error,
                start_pairs: pairs,
                damping: 0.0,
                sharp,
                first: 0,
            };
            let Some(poles) = data.poles_for(&best.raw, max_order, &less, begin) else {
                return (None, None);
            };
            let found = data.contradiction(&poles);
            let good = |m: &Rational, c: &Correction| {
                let e = data.error(m, |_| true);
                c.passive && (!refused_for(&e) || excused(&e, data.plain(m).0, &found))
            };
            if best
                .correction
                .as_ref()
                .is_some_and(|c| good(&best.model, c))
            {
                return (found, None);
            }
            // a correction that was given up is finished if the file's own error can excuse the model
            let e = data.error(&best.model, |_| true);
            if best.lost && excused(&e, data.plain(&best.model).0, &found) {
                let weight = data.weights(noise, best.target, share);
                let mut sums = data.sums(|_| true, best.target, SUM_ROWS);
                for (e, _) in sums.iter_mut().flat_map(|s| &mut s.of) {
                    *e = data.entries[*e];
                }
                let goal = Target {
                    w: &data.w[start..],
                    weight: &weight[start * pp..],
                    sums: &sums,
                    at_zero: data.s0.as_deref(),
                    enough: if large { best.target } else { opt.target },
                    max_order,
                };
                let (model, c) = enforce(&best.raw, &goal);
                if good(&model, &c) {
                    return (found, Some((best.raw.clone(), model, c)));
                }
            }
            // a last look has a price of its own
            let used = work::used();
            let most = if used > LAST_LOOK { used } else { LAST_LOOK };
            let near = work::part(most, || {
                for cap in CAPS {
                    let m = data.nearest(&poles, cap, max_order)?;
                    if good(&m.1, &m.2) {
                        return Some(m);
                    }
                }
                None
            });
            (found, near)
        });
        against = found;
        if let Some((raw, model, c)) = other {
            (best.raw, best.model, best.correction) = (raw, model, Some(c));
            best.lost = false;
        }
    }
    let mut few = false;
    // Where a passive part needs few poles, many of them follow what no passive part has, and their correction
    // runs away. A fit with few poles stays near.
    if more && best.correction.is_some() && !passive(&best.correction) {
        let mut near: Option<(bool, f64, rational::Fit, Rational, Correction)> = None;
        beyond(|| {
            work::part(PARTS, || {
                let mut n = 0;
                for most in FEW.into_iter().take_while(|n| *n < max_order) {
                    let o = rational::Options {
                        target: opt.target,
                        max_order: most,
                        enough: ENOUGH * opt.max_error,
                        start_pairs: pairs,
                        damping: 0.0,
                        sharp,
                        first: 0,
                    };
                    let s0 = data.s0.as_deref();
                    let Some(f) = data.fit(|_| true, &data.weight, s0, &o, &[], begin) else {
                        break;
                    };
                    // more poles were allowed than taken
                    if f.model.order() <= n {
                        break;
                    }
                    n = f.model.order();
                    let goal = Target {
                        w: &data.w[start..],
                        weight: &data.weight[start * pp..],
                        sums: &[],
                        at_zero: s0,
                        enough: opt.target,
                        max_order,
                    };
                    let mut found = Some(enforce(&f.model, &goal));
                    for cap in [None, Some(CAPS[0])] {
                        if let Some(cap) = cap {
                            let m = data.nearest(&f.model.poles, cap, max_order);
                            found = m.map(|(_, m, c)| (m, c));
                        }
                        let Some((m, c)) = found.take().filter(|(_, c)| c.passive) else {
                            continue;
                        };
                        let e = data.error(&m, |_| true);
                        let (bad, w) = (refused_for(&e), e.weighted);
                        if near.as_ref().is_none_or(|b| (bad, w) < (b.0, b.1)) {
                            near = Some((bad, w, f.clone(), m, c));
                        }
                        if !bad {
                            break;
                        }
                    }
                }
            });
        });
        if let Some((_, _, f, m, c)) = near {
            // the distance from every passive part was looked for with the poles that ran away
            against = against.filter(|a| a.size <= data.plain(&m).0);
            (best.raw, best.model, best.correction) = (f.model.clone(), m, Some(c));
            best.fit = f;
            few = true;
        }
    }
    let model = best.model;
    let before = data.error(&best.raw, |_| true);
    let after = data.error(&model, |_| true);
    let n = model.order();
    rep.order = Some(n);
    rep.end = Some(best.fit.end);
    rep.starts = best.fit.starts;
    rep.tries = tries;
    rep.before = Some(before);
    rep.after = Some(after);
    let s0 = match (&data.s0, &best.correction) {
        (Some(z), Some(c)) => z.iter().map(|x| x * c.dc_factor).collect(),
        (Some(z), None) => z.clone(),
        (None, _) => model.at_zero(),
    };
    if opt.hold_out {
        let o = rational::Options {
            target: opt.target,
            max_order,
            enough: ENOUGH * opt.max_error,
            start_pairs: pairs,
            damping: 0.0,
            sharp,
            first: 0,
        };
        let even = |k: usize| (k - start) % 2 == 0;
        if let Some(h) = data.fit(even, &data.weight, data.s0.as_deref(), &o, &[], begin) {
            rep.hold_out = Some(data.error(&h.model, |k| k >= start && !even(k)));
        }
    }

    // after a failed correction only the fit itself says something about the error
    let failed = !best.lost && best.correction.as_ref().is_some_and(|c| !c.passive);
    let shown = if failed { before } else { after };
    rep.follows = data.follows(&model, opt);
    let proven = gain || best.correction.as_ref().is_some_and(|c| c.passive);
    if !gain {
        rep.low = data.quantities(&model, &s0);
    }
    let (plain, ..) = data.plain(&model);
    let error = refused_for(&shown);
    // the contradiction of a file is its uncertainty: it can hide an impedance that is missed
    let low = !opt.asked && worst(&rep.low, &|d, v| hard(d, v, opt.likely)).is_some();
    if more && low && proven && against.is_none() {
        against = beyond(|| data.contradiction(&best.raw.poles));
    }
    let excused = proven && !few && excused(&shown, plain, &against);
    if work::over() && (failed || too_bad(&shown)) {
        let (mut verdict, cause, mut text) = given_up(n);
        // what there is by then is passive and near enough
        if excused || !failed && within(&shown, opt.allow, named) {
            verdict = Verdict::Warning;
            text += "; its best model is used";
        }
        rep.find(verdict, cause, text);
    }
    if too_bad(&shown) && proven && within(&shown, opt.allow, named) {
        let e = &shown;
        let from = if rep.follows > rep.f_first {
            format!("it leaves the data from {} on", hz(rep.follows))
        } else {
            "it is off over the whole band".into()
        };
        let active = if gain {
            "the part has gain and its model is not made passive; "
        } else {
            ""
        };
        let text = format!(
            "{active}the model misses the data by {:.1e} (weighted) at {}, by up to {:.1e} at {}, {}; {from} \
             (above the usual {:.0e}; more exact: a file with more points or less noise)",
            e.weighted,
            entry(e.weighted_at),
            e.max,
            entry(e.max_at),
            hz(e.max_f),
            if e.weighted > opt.max_error {
                opt.max_error
            } else {
                opt.max_peak * largest
            }
        );
        let cause = Cause::FitError {
            error: shown,
            order: n,
        };
        rep.find(Verdict::Warning, cause, text);
    } else if let (true, true, Some(c)) = (excused, error, &against) {
        let e = &shown;
        let cut = if c.cut >= 0.1 {
            format!(
                " (at {:.0} % of its points a singular value is cut to 1)",
                100.0 * c.cut
            )
        } else {
            String::new()
        };
        let text = format!(
            "the file contradicts itself: every passive causal part is at least {:.1e} away from its S, \
             most at {}{cut}; the model is off by {plain:.1e}, by up to {:.1e} at {}, {}, {:.1e} weighted",
            c.size,
            entry(c.at),
            e.max,
            entry(e.max_at),
            hz(e.max_f),
            e.weighted
        );
        let cause = Cause::Contradiction {
            size: c.size,
            cut: c.cut,
            at: c.at,
        };
        rep.find(Verdict::Warning, cause, text);
    } else if too_bad(&shown) {
        let after = shown;
        let text = if after.weighted <= opt.max_error {
            format!(
                "fit error {:.1e} at {}, {} (limit {:.0e}), order {n}",
                after.max,
                entry(after.max_at),
                hz(after.max_f),
                opt.max_peak * largest
            )
        } else {
            format!(
                "fit error {:.1e} (weighted) at {}, largest {:.1e} at {}, {} (limit {:.0e}), order {n}",
                after.weighted,
                entry(after.weighted_at),
                after.max,
                entry(after.max_at),
                hz(after.max_f),
                opt.max_error
            )
        };
        let mut text = text;
        if let Some(c) = &against {
            text += &format!(
                "; in S {plain:.1e}, where every passive causal part is at least {:.1e} away",
                c.size
            );
        }
        text += &backwards(net);
        if !few && best.fit.end == End::OrderLimit && (gain || !bounded) && n + 2 < opt.max_order {
            text += &format!(
                "; {} points are too few for more poles: a file with more points",
                kk - start
            );
        }
        let cause = Cause::FitError {
            error: after,
            order: n,
        };
        rep.find(Verdict::Decline, cause, text);
    }
    // a file that is met as usual runs, with a warning
    let verdict = if opt.asked || !too_bad(&shown) {
        Verdict::Warning
    } else {
        Verdict::Decline
    };
    match &grows {
        None | Some(Ok(None)) => {}
        Some(Ok(Some(g))) => {
            let load: Vec<String> = g.load.iter().map(|r| format!("{r:.0}")).collect();
            let text = format!(
                "with loads of {} ohm at the ports the model grows at {} (time constant {:.1e} s), and the \
                 file does not show that",
                load.join(", "),
                hz(g.f),
                g.time
            );
            rep.find(verdict, Cause::Grows { f: g.f }, text);
        }
        Some(Err(())) => {
            let text = format!(
                "whether the model grows with other loads could not be tested ({} states)",
                n * p
            );
            rep.find(verdict, Cause::Grows { f: f64::NAN }, text);
        }
    }
    if bounded
        && !gain
        && best.fit.end == End::OrderLimit
        && (failed || too_bad(&shown) && !within(&shown, opt.allow, named))
        && !excused
    {
        let text = format!("more than order {max_order} was not tried with {p} ports");
        rep.find(Verdict::Decline, Cause::TooLarge { states: n * p }, text);
    }
    if let Some(c) = best.correction {
        // one that was given up because of its errors is refused for them
        let for_errors = best.lost && error;
        let swings = between_points(&c.before, &data.w[start..]);
        if !c.passive && (!for_errors || swings.is_some()) {
            let f = c.after.at / std::f64::consts::TAU;
            let text = if let Some(text) = swings {
                format!("no passive model: {text}")
            } else if c.after.bad.is_empty() {
                "model not proven passive: too close to 1 at too many frequencies".to_string()
            } else {
                format!(
                    "model not passive: {:.6} at {} (order {n}, weighted error in the band {:.1e})",
                    c.after.sigma,
                    hz(f),
                    after.weighted
                )
            };
            let cause = Cause::NotPassive {
                sigma: c.after.sigma,
                f,
                proven: !c.after.bad.is_empty(),
            };
            rep.find(Verdict::Decline, cause, text);
        }
        let mut change = 0.0;
        for k in 0..kk {
            let (a, b) = (model.eval(data.w[k]), best.raw.eval(data.w[k]));
            for (a, b) in a.iter().zip(&b) {
                let d = abs(sub(*a, *b));
                if d > change {
                    change = d;
                }
            }
        }
        rep.passivity = Some(Passivity {
            correction: c,
            change,
        });
    }

    // S(0) against the lowest point: the real part starts flat (its slope at 0 is 0)
    let mut step = 0.0;
    for (a, b) in data.s[start * pp..].iter().zip(&s0) {
        let d = (a.re - b).abs();
        if d > step || d.is_nan() {
            step = d;
        }
    }
    rep.s0_step = Some(step);
    if rep.s0_from == DcSource::Data && !(step <= near) && !work::over() {
        // a jump between 0 Hz and the first point: do the other points lead to the same value?
        let o = rational::Options {
            target: opt.target,
            max_order,
            enough: ENOUGH * opt.max_error,
            start_pairs: pairs,
            damping: 0.0,
            sharp,
            first: 0,
        };
        let mut by = f64::INFINITY;
        let mut both = String::new();
        if let Some(q) = data.fit(|_| true, &data.weight, None, &o, &[], begin) {
            by = 0.0;
            let other = q.model.at_zero();
            both = two_values(&s0, &other, p);
            for (a, b) in other.iter().zip(&s0) {
                if !((a - b).abs() <= by) {
                    by = (a - b).abs();
                }
            }
        }
        if !(by <= near) {
            rep.find(
                Verdict::Warning,
                Cause::DcNotConfirmed { by },
                format!(
                    "the value at 0 Hz is {step:.1e} away from the first point at {}, and the other points do not lead to it (they give a value {by:.1e} away); check that row{both}",
                    hz(rep.f_first)
                ),
            );
        }
    }
    if start == 0 || matches!(rep.s0_from, DcSource::User) {
        let flat = step <= near;
        match (rep.s0_from, flat) {
            (DcSource::Fit, false) => rep.find(
                Verdict::Decline,
                Cause::NoDc {
                    step,
                    s0: s0.clone(),
                },
                format!(
                    "no value at 0 Hz and the data is not flat at {} (the fit goes on by {step:.1e} to S(0) = {}); give dc= (values, open, short or thru)",
                    hz(rep.f_first),
                    matrix(&s0, p)
                ),
            ),
            (DcSource::Fit, true) => rep.find(
                Verdict::Warning,
                Cause::DcFromFit {
                    step,
                    s0: s0.clone(),
                },
                format!(
                    "no value at 0 Hz; S(0) taken from the fit ({step:.1e} from the first point): {}",
                    resistances(&s0, &rep.z0, &rep.s0_spread)
                ),
            ),
            (_, false) => rep.find(
                Verdict::Warning,
                Cause::DcFarFromData { step },
                format!(
                    "dc= is {step:.1e} away from the first point at {}",
                    hz(rep.f_first)
                ),
            ),
            (_, true) => {}
        }
    }
    port_noise(&mut rep, &data, &model, n, noise);
    resonances(
        &mut rep,
        &data,
        &model,
        gain,
        10.0 * opt.target + 3.0 * noise,
    );
    // only where the points themselves look too far apart: it costs one more solution
    if coarse(net).0 > COARSE
        && let Some(at) = data.spacing(&model)
    {
        let f = two_digits(at / std::f64::consts::TAU);
        let text = format!(
            "{TOO_FAR} from about {} on: with steps as wide as there a model misses the points between them; take \
             more points there, best with linear steps, or a file that ends below",
            hz(f)
        );
        rep.find(Verdict::Warning, Cause::Spacing { f }, text);
    }
    let narrow = |f: &Finding| matches!(f.cause, Cause::NarrowResonance { .. });
    if let Some((at, peak)) = doubt.filter(|_| !rep.findings.iter().any(narrow)) {
        let f = at / std::f64::consts::TAU;
        let text = format!(
            "the file seems to have a resonance at {} that is narrower than the frequency grid; the points do not tell its height, and the model does not show it",
            hz(f)
        );
        rep.find(
            Verdict::Warning,
            Cause::NarrowResonance { f, peak, more: 0 },
            text,
        );
    }
    if !gain {
        // data with such an error in S do not tell a small impedance better than that
        let own = against.as_ref().filter(|_| excused).map_or(0.0, |c| c.size);
        let error = too_much + own;
        let hidden = error > 0.0 && {
            data.level += error;
            let low = data.quantities(&model, &s0);
            worst(&low, &|d, v| hard(d, v, opt.likely)).is_none()
        };
        let count = rep.findings.len();
        rep.judge(opt.asked || hidden, opt.likely, excused);
        if let Some(f) = rep.findings.get_mut(count).filter(|_| hidden && own > 0.0) {
            f.text += &format!(
                "; the file contradicts itself by {own:.1e} in S and does not tell this better"
            );
        }
    }
    rep.s0 = Some(s0.clone());
    let other = |f: &Finding| {
        use Cause::{FitError, LowEnd, TooLarge};
        let error = matches!(f.cause, FitError { .. } | TooLarge { .. } | LowEnd { .. });
        f.verdict == Verdict::Decline && !error
    };
    let low =
        |f: &Finding| f.verdict == Verdict::Decline && matches!(f.cause, Cause::LowEnd { .. });
    let bad = too_bad(&shown) && !excused || rep.findings.iter().any(low);
    if bad && !failed && within(&shown, MOST_ERROR, MOST_ERROR) && !rep.findings.iter().any(other) {
        let least = if shown.max > peak(0.0) {
            NAMED
        } else {
            opt.max_error
        };
        let x = (1e3 * shown.weighted).ceil() / 1e3;
        rep.needs = Some((if x > least { x } else { least }, proven));
        rep.runs_with_more();
    }

    let accepted = rep.verdict() != Verdict::Decline;
    let model = accepted.then(|| Model {
        z0: rep.z0.clone(),
        s: model,
        s0,
        reciprocal: rep.reciprocal,
    });
    Ok(Outcome { model, report: rep })
}

fn to_complex(m: &[f64]) -> Vec<C64> {
    m.iter().map(|x| C64::new(*x, 0.0)).collect()
}

fn symmetrize<T: Copy>(p: usize, m: &mut [T], mean: impl Fn(T, T) -> T) {
    for i in 0..p {
        for j in 0..i {
            let v = mean(m[i * p + j], m[j * p + i]);
            m[i * p + j] = v;
            m[j * p + i] = v;
        }
    }
}

/// The matrix the user asked for; `first` = S at the lowest frequency above 0.
pub(crate) fn dc_values(dc: &Dc, first: &[C64], z0: &[f64]) -> Result<Option<Vec<f64>>, Error> {
    let p = z0.len();
    let diagonal = |x: f64| {
        let mut m = vec![0.0; p * p];
        for i in 0..p {
            m[i * p + i] = x;
        }
        m
    };
    Ok(match dc {
        Dc::Data => None,
        Dc::Open => Some(diagonal(1.0)),
        Dc::Short => Some(diagonal(-1.0)),
        Dc::Values(v) => {
            if v.len() != p * p || v.iter().any(|x| !x.is_finite()) {
                return Err(Error::new(format!(
                    "dc= needs {} finite values for {p} ports, row by row",
                    p * p
                )));
            }
            Some(v.clone())
        }
        Dc::Thru => {
            let to: Vec<usize> = if p > 1 {
                let size = |i: usize, j: usize| abs(first[j * p + i]);
                (0..p).map(|i| partner(p, i, &size)).collect()
            } else {
                vec![0]
            };
            let mut m = vec![0.0; p * p];
            for (i, &j) in to.iter().enumerate() {
                if j == i || to[j] != i {
                    return Err(Error::new(
                        "dc=thru: the ports do not form pairs; give the values",
                    ));
                }
                let sum = z0[i] + z0[j];
                m[i * p + i] = (z0[j] - z0[i]) / sum;
                m[i * p + j] = 2.0 * (z0[i] * z0[j]).sqrt() / sum;
            }
            Some(m)
        }
    })
}

/// Is the entry `x` in every row?
fn same(s: &[C64], p: usize, i: usize, j: usize, x: C64) -> bool {
    s.chunks(p * p).all(|s| s[i * p + j] == x)
}

/// A port whose reflection is 1 in every row and that yet passes a signal on, unchanged, to another one:
/// a file of what was measured from one side only, the other columns filled with 0 dB. That port and the
/// entries.
fn not_measured(s: &[C64], p: usize) -> Option<(usize, String)> {
    let one = C64::new(1.0, 0.0);
    (0..p).filter(|j| same(s, p, *j, *j, one)).find_map(|j| {
        let i = (0..p).find(|i| *i != j && same(s, p, *i, j, one))?;
        Some((j, format!("{} and {}", entry((i, j)), entry((j, j)))))
    })
}

/// Noise against the smallest distance of a port from a short or an open; a fit averages over
/// `points / order` values.
fn port_noise(rep: &mut Report, data: &Data, r: &Rational, n: usize, noise: f64) {
    let p = data.p;
    // a port that is an open or a short in every row has no impedance that noise could hide
    let open: Vec<bool> = (0..p)
        .map(|i| {
            let x = data.s[i * p + i];
            abs(x) == 1.0 && x.im == 0.0 && same(&data.s, p, i, i, x)
        })
        .collect();
    let (mut z, mut port) = (f64::INFINITY, 0);
    for w in &data.w[data.first()..] {
        let v = r.eval(*w);
        for (i, open) in open.iter().enumerate() {
            let a = entry_size(&v, p, i, i);
            if a < z && !open {
                (z, port) = (a, i);
            }
        }
    }
    let share = 2.0f64.sqrt() * noise / z * (n as f64 / data.w.len() as f64).sqrt();
    if share > 0.1 {
        // above 1 the data says nothing about it at all
        let v = if share > 1.0 {
            Verdict::Decline
        } else {
            Verdict::Warning
        };
        rep.find(
            v,
            Cause::NoiseHidesImpedance { share, port },
            format!(
                "the noise of the data ({noise:.1e}) is {:.0} % of the smallest or largest impedance of port {}",
                100.0 * share,
                port + 1
            ),
        );
    }
}

/// Does the sample next to the resonance `p` show less than half of its height? `k`: the first sample from there on.
fn unseen(w: &[f64], k: usize, p: C64) -> bool {
    // rounding: the rule of the fit puts poles exactly on the limit
    p.re.abs() < (1.0 - 1e-9) * rational::shown(w, k, p.im)
}

/// Is a resonance of `r` in the band as sharp as the limit [`SHARP`] lets it be?
fn held(w: &[f64], r: &Rational) -> bool {
    r.poles.iter().any(|p| {
        let k = w.partition_point(|x| *x < p.im);
        p.im > 0.0
            && k > 0
            && k < w.len()
            && (p.re.abs() / (SHARP * (w[k] - w[k - 1])) - 1.0).abs() < 1e-9
    })
}

/// Is `p` sharper than the limit [`SHARP`]?
fn narrow(w: &[f64], k: usize, p: C64) -> bool {
    p.re.abs() < (1.0 - 1e-9) * SHARP * (w[k] - w[k - 1])
}

/// The height of the resonance `p` with the residues `res`.
fn height(p: C64, res: &[C64]) -> f64 {
    let mut top = 0.0;
    for x in res {
        let h = abs(*x) / p.re.abs();
        top = if h > top { h } else { top };
    }
    top
}

/// The frequency (rad/s) and the height of the highest resonance of `r` that no sample shows ([`unseen`]), with
/// `all` of every one sharper than half the step.
fn sharpest(w: &[f64], r: &Rational, all: bool) -> Option<(f64, f64)> {
    let mut found: Option<(f64, f64)> = None;
    for (p, res) in r.poles.iter().zip(r.residues().chunks(r.d.len())) {
        let k = w.partition_point(|x| *x < p.im);
        if p.im > 0.0 && k > 0 && k < w.len() && (unseen(w, k, *p) || all && narrow(w, k, *p)) {
            let h = height(*p, res);
            if found.is_none_or(|f| h > f.1) {
                found = Some((p.im, h));
            }
        }
    }
    found
}

/// The frequency (rad/s) and the height of two pairs of poles between the same two samples, each at most half a
/// step wide and higher than [`TELLS`]: they stand for one sharper resonance, and the samples do not tell what is
/// between them.
fn piled(w: &[f64], r: &Rational) -> Option<(f64, f64)> {
    let m = r.d.len();
    let mut at: Vec<usize> = Vec::new();
    for (p, res) in r.poles.iter().zip(r.residues().chunks(m)) {
        let k = w.partition_point(|x| *x < p.im);
        if !(p.im > 0.0 && k > 0 && k < w.len())
            || p.re.abs() > (1.0 + 1e-9) * SHARP * (w[k] - w[k - 1])
        {
            continue;
        }
        let top = height(*p, res);
        if top > TELLS {
            if at.contains(&k) {
                return Some((p.im, top));
            }
            at.push(k);
        }
    }
    None
}

/// A fit that is far above 1 inside the band, although it meets the points: they are too far apart there. Not
/// the correction is to blame then, and what it leaves tells nothing.
fn between_points(before: &crate::passive::Check, w: &[f64]) -> Option<String> {
    let k = w.partition_point(|x| *x < before.at);
    if !(before.sigma > SWINGS) || k == 0 || k == w.len() {
        return None;
    }
    let hz = |w: f64| hz(w / std::f64::consts::TAU);
    Some(format!(
        "at {} the fit reaches {:.1e} between two points of the file ({} and {}); a file with more points there",
        hz(before.at),
        before.sigma,
        hz(w[k - 1]),
        hz(w[k])
    ))
}

/// Resonances in the band that are narrower than half the grid step there and higher than `limit`:
/// no sample shows them.
fn resonances(rep: &mut Report, data: &Data, r: &Rational, gain: bool, limit: f64) {
    let pp = data.p * data.p;
    let w = &data.w;
    let mut worst: Option<(f64, f64)> = None;
    let mut count = 0;
    let mut hidden = false;
    let res = r.residues();
    for (p, res) in r.poles.iter().zip(res.chunks(pp)) {
        if !(p.im > 0.0 && p.im >= w[0] && p.im <= w[w.len() - 1]) {
            continue;
        }
        let k = w.partition_point(|x| *x < p.im);
        let k = if k == 0 { 1 } else { k };
        let mut top = 0.0;
        for x in res {
            if abs(*x) > top {
                top = abs(*x);
            }
        }
        let peak = top / p.re.abs();
        if p.re.abs() < SHARP * (w[k] - w[k - 1]) && peak > limit {
            count += 1;
            hidden |= unseen(w, k, *p);
            if worst.is_none_or(|x| peak > x.1) {
                worst = Some((p.im / std::f64::consts::TAU, peak));
            }
        }
    }
    if let Some((f, peak)) = worst {
        let more = count - 1;
        let mut text = format!(
            "a resonance of the model at {} is narrower than the frequency grid (height {peak:.1e})",
            hz(f)
        );
        if more > 0 {
            text += &format!(", {more} more");
        }
        let hidden = hidden && gain && !data.tells(r, false);
        if gain && !hidden {
            text += "; the points beside it tell its height";
        }
        let v = if hidden {
            Verdict::Decline
        } else {
            Verdict::Warning
        };
        rep.find(v, Cause::NarrowResonance { f, peak, more }, text);
    } else if let Some((at, peak)) = piled(w, r) {
        let f = at / std::f64::consts::TAU;
        let text = format!(
            "two resonances of the model between the same two points at {} (height {peak:.1e}): the file does not tell what is between the points there",
            hz(f)
        );
        rep.find(
            Verdict::Warning,
            Cause::NarrowResonance { f, peak, more: 1 },
            text,
        );
    }
}

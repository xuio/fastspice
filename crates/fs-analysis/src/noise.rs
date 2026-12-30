//! The `noise` analysis: the power spectral density of a transient trace (Welch's method) and
//! the noise in frequency bands (integrated RMS), or the band integration of a `.noise`
//! analysis' output spectrum.
//!
//! Transient (Welch): the waveform (piecewise linear between the raw's points) over [from, to]
//! is resampled at `fs` (default: the raw's mean point rate in the window) with fs-dsp, cut into
//! segments of `segment` points (a power of two; default the largest one that gives at least 7
//! segments, at most 65536) overlapping by half; each segment loses its mean (`detrend`,
//! default on), is windowed (default Hann) and transformed; PSD_k = c_k |X_k|^2 / (fs S2)
//! (c_k = 2 except DC and Nyquist, S2 = sum w^2), averaged over the segments, so the PSD of
//! white noise of variance s^2 is 2 s^2 / fs and its integral over [0, fs / 2] is s^2 for every
//! window. Band power = sum of PSD_k df over the bins with f_k in [lo, hi] (default: every bin
//! but DC); RMS = sqrt(power); mean density = sqrt(power / (hi - lo)).
//!
//! `.noise` spectrum (x = frequency, y = the density in unit / sqrt(Hz), e.g. V(onoise)): the
//! band power is the exact integral of the square of the linearly interpolated density in
//! linear frequency, the rule of LTspice's `.meas NOISE ... INTEG` (Simpson with the midpoint of
//! the linear interpolation; tests/fixtures/ltspice/noise/nz_rc.json), with interpolated band
//! edges; RMS = sqrt(power).
//!
//! Failure paths (a notice and null, never a plausible number): a record too short for one
//! segment, a band without a bin or outside the spectrum, a non-finite sample, time limits on a
//! spectrum.

use crate::cycles::clip_window;
use crate::input::{RunSet, check_axis, first_non_finite};
use crate::json::{self, Obj};
use crate::spectral;
use fs_dsp::Window as Win;
use std::fmt::Write as _;

/// Fewest resampled points a Welch estimate accepts.
pub const MIN_POINTS: usize = 64;
/// Largest automatic segment length.
pub const MAX_SEGMENT: usize = 1 << 16;
/// Largest resampled record (points).
pub const MAX_RECORD: usize = 1 << 26;

/// Options of the `noise` analysis.
#[derive(Debug, Clone, PartialEq)]
pub struct NoiseOptions {
    /// The signals to analyse (trace names, case-insensitive). Empty: an input error.
    pub signals: Vec<String>,
    /// The runs are a `.noise` spectrum (set by the caller from the raw's plot).
    pub spectrum: bool,
    /// Time window of a transient (None: the whole record).
    pub from: Option<f64>,
    pub to: Option<f64>,
    /// Resampling rate in Hz (None: the mean point rate of the raw in the window).
    pub fs: Option<f64>,
    /// Welch segment length, a power of two (None: automatic).
    pub segment: Option<usize>,
    pub window: Win,
    /// Remove each segment's mean.
    pub detrend: bool,
    /// Frequency bands [lo, hi] in Hz (empty: the whole spectrum but DC).
    pub bands: Vec<(f64, f64)>,
}

impl Default for NoiseOptions {
    fn default() -> Self {
        NoiseOptions {
            signals: vec![],
            spectrum: false,
            from: None,
            to: None,
            fs: None,
            segment: None,
            window: Win::Hann,
            detrend: true,
            bands: vec![],
        }
    }
}

impl NoiseOptions {
    /// Checks the option values (the CLI reports a failure as a usage error).
    pub fn validate(&self) -> Result<(), String> {
        if self.signals.is_empty() {
            return Err("no signal given (--signal)".into());
        }
        if let Some(f) = self.fs {
            if !(f.is_finite() && f > 0.0) {
                return Err(format!("--fs {f}: need a positive rate"));
            }
        }
        if let Some(n) = self.segment {
            if !(n.is_power_of_two() && (16..=1 << 24).contains(&n)) {
                return Err(format!(
                    "--segment {n}: need a power of two from 16 to 16777216"
                ));
            }
        }
        for &(lo, hi) in &self.bands {
            if !(lo.is_finite() && hi.is_finite() && lo >= 0.0 && hi > lo) {
                return Err(format!("--band {lo},{hi}: need 0 <= LO < HI"));
            }
        }
        if let (Some(f), Some(t)) = (self.from, self.to) {
            if t <= f {
                return Err(format!("--to {t:e} is not after --from {f:e}"));
            }
        }
        Ok(())
    }
}

/// The noise in one band.
#[derive(Debug, Clone, PartialEq)]
pub struct Band {
    /// The band as asked (or the default).
    pub lo: f64,
    pub hi: f64,
    /// The part of it the spectrum covers (None: none).
    pub used: Option<(f64, f64)>,
    /// Power (unit^2), RMS (unit), mean density sqrt(power / width of `used`) (unit/sqrt(Hz)).
    pub power: Option<f64>,
    pub rms: Option<f64>,
    pub density: Option<f64>,
}

/// The Welch estimate of one transient signal.
#[derive(Debug, Clone, PartialEq)]
pub struct Welch {
    pub fs: f64,
    pub t0: f64,
    /// End of the last segment used.
    pub t1: f64,
    pub segment: usize,
    pub segments: usize,
    pub df: f64,
    /// PSD per bin k = 0..=segment/2 (unit^2 / Hz) at f = k df.
    pub psd: Vec<f64>,
}

/// The result for one signal of one run.
#[derive(Debug, Clone, PartialEq)]
pub struct SignalNoise {
    pub name: String,
    pub unit: String,
    pub error: Option<String>,
    pub welch: Option<Welch>,
    pub bands: Vec<Band>,
}

/// One run.
#[derive(Debug, Clone, PartialEq)]
pub struct RunNoise {
    pub step: usize,
    pub label: Option<String>,
    pub signals: Vec<SignalNoise>,
    pub error: Option<String>,
    pub notices: Vec<String>,
}

impl RunNoise {
    /// The run, its signals and every band were computed.
    pub fn ok(&self) -> bool {
        self.error.is_none()
            && self
                .signals
                .iter()
                .all(|s| s.error.is_none() && s.bands.iter().all(|b| b.power.is_some()))
    }
}

/// The report of the `noise` analysis.
#[derive(Debug, Clone, PartialEq)]
pub struct NoiseReport {
    pub source: String,
    pub options: NoiseOptions,
    pub runs: Vec<RunNoise>,
}

/// The exact integral of the square of the piecewise-linear y(x) over [a, b] (inside x).
pub fn integral_sq(x: &[f64], y: &[f64], a: f64, b: f64) -> f64 {
    let at = |i: usize, t: f64| {
        let (x0, x1) = (x[i], x[i + 1]);
        if x1 > x0 {
            y[i] + (y[i + 1] - y[i]) * ((t - x0) / (x1 - x0))
        } else {
            y[i + 1]
        }
    };
    let mut s = 0.0;
    for i in 0..x.len().saturating_sub(1) {
        let (x0, x1) = (x[i], x[i + 1]);
        if x1 <= a || x0 >= b || x1 <= x0 {
            continue;
        }
        let (u, w) = (if x0 > a { x0 } else { a }, if x1 < b { x1 } else { b });
        let (va, vb) = (
            if u == x0 { y[i] } else { at(i, u) },
            if w == x1 { y[i + 1] } else { at(i, w) },
        );
        s += (w - u) * (va * va + va * vb + vb * vb) / 3.0;
    }
    s
}

fn band_result(lo: f64, hi: f64, used: Option<(f64, f64)>, power: Option<f64>) -> Band {
    Band {
        lo,
        hi,
        used,
        power,
        rms: power.map(|p| p.sqrt()),
        density: match (power, used) {
            (Some(p), Some((a, b))) if b > a => Some((p / (b - a)).sqrt()),
            _ => None,
        },
    }
}

fn welch(
    x: &[f64],
    y: &[f64],
    (lo, hi): (f64, f64),
    o: &NoiseOptions,
    name: &str,
    notes: &mut Vec<String>,
) -> Result<Welch, String> {
    let i0 = x.partition_point(|&v| v < lo);
    let i1 = x.partition_point(|&v| v <= hi);
    let m = i1 - i0;
    let fs = match o.fs {
        Some(f) => f,
        None => {
            if m < 2 {
                return Err(format!(
                    "{m} raw point(s) in the window: give --fs or a longer window"
                ));
            }
            (m - 1) as f64 / (hi - lo)
        }
    };
    // a relative slack of 1e-9 so a record of exactly k sample intervals keeps its last point
    let total = ((hi - lo) * fs * (1.0 + 1e-9)).floor() + 1.0;
    let enough = total >= MIN_POINTS as f64;
    if !enough {
        return Err(format!(
            "too short: {total} resampled point(s) at fs = {fs:e} Hz, Welch needs at least \
             {MIN_POINTS}"
        ));
    }
    if total > MAX_RECORD as f64 {
        return Err(format!(
            "{total:e} resampled points at fs = {fs:e} Hz: more than {MAX_RECORD} (lower --fs or \
             shorten the window)"
        ));
    }
    let total = total as usize;
    let seg = match o.segment {
        Some(s) if s > total => {
            return Err(format!(
                "--segment {s} is longer than the record ({total} points at fs = {fs:e} Hz)"
            ));
        }
        Some(s) => s,
        None => {
            // the largest power of two with at least 7 half-overlapping segments
            let mut s = 16usize;
            while s * 2 <= total / 4 && s * 2 <= MAX_SEGMENT {
                s *= 2;
            }
            s
        }
    };
    let step = seg / 2;
    let k = (total - seg) / step + 1;
    let r = fs_dsp::resample(x, y, total, lo, lo + (total - 1) as f64 / fs);
    let half = seg / 2;
    let mut psd = vec![0.0; half + 1];
    let df = fs / seg as f64;
    let mut buf = vec![0.0; seg];
    for j in 0..k {
        buf.copy_from_slice(&r[j * step..j * step + seg]);
        if o.detrend {
            let mean = buf.iter().sum::<f64>() / seg as f64;
            for v in &mut buf {
                *v -= mean;
            }
        }
        let b = spectral::bins(&buf, o.window);
        for (acc, p) in psd.iter_mut().zip(&b.p) {
            *acc += p;
        }
    }
    let norm = 1.0 / (k as f64 * df);
    for v in &mut psd {
        *v *= norm;
    }
    // the cells of DC and of the Nyquist frequency are half as wide as the others: the power in
    // them belongs to df / 2
    psd[0] *= 2.0;
    psd[half] *= 2.0;
    if k < 4 {
        notes.push(format!(
            "{name}: only {k} Welch segment(s): the PSD varies by about {:.0} % from bin to bin \
             (a shorter --segment averages more)",
            100.0 / (k as f64).sqrt()
        ));
    }
    // linear interpolation across raw steps longer than the sample interval low-passes the
    // waveform: say where the PSD is no longer the raw's
    let max_step = x[i0.saturating_sub(1)..i1.min(x.len() - 1) + 1]
        .windows(2)
        .map(|w| w[1] - w[0])
        .fold(0.0, |a, d| if d > a { d } else { a });
    if max_step * fs > 2.0 {
        notes.push(format!(
            "{name}: raw time steps up to {max_step:e} s are {:.1} sample intervals long: the \
             linear interpolation attenuates the PSD above about {:e} Hz (limit the .tran \
             maxstep, or lower --fs)",
            max_step * fs,
            0.5 / max_step
        ));
    }
    Ok(Welch {
        fs,
        t0: lo,
        t1: lo + ((k - 1) * step + seg - 1) as f64 / fs,
        segment: seg,
        segments: k,
        df,
        psd,
    })
}

/// The power between `lo` and `hi`: bin k stands for its cell from (k - 1/2) df to (k + 1/2) df
/// (cut at DC and Nyquist) and counts with the part of the cell inside the band (whole
/// bins at both ends gave a band of one bin width twice its power). A band narrower than one bin
/// has no result: the segments do not resolve it.
fn welch_band(w: &Welch, lo: f64, hi: f64) -> (Option<(f64, f64)>, Option<f64>) {
    let nyq = w.fs / 2.0;
    let hi = if hi < nyq { hi } else { nyq };
    // in bins; the slack keeps a band of exactly one bin
    let (a, b) = (lo / w.df, hi / w.df);
    if b - a < 1.0 - 1e-9 {
        return (None, None);
    }
    let first = (a + 0.5).floor() as usize;
    let mut p = 0.0;
    for (k, s) in w.psd.iter().enumerate().skip(first) {
        let k = k as f64;
        let (l, r) = (
            if k - 0.5 > a { k - 0.5 } else { a },
            if k + 0.5 < b { k + 0.5 } else { b },
        );
        if l >= b {
            break;
        }
        if r > l {
            p += s * (r - l);
        }
    }
    (Some((lo, hi)), Some(p * w.df))
}

fn spectrum_band(x: &[f64], y: &[f64], lo: f64, hi: f64) -> (Option<(f64, f64)>, Option<f64>) {
    let (f0, f1) = (x[0], x[x.len() - 1]);
    let a = if lo > f0 { lo } else { f0 };
    let b = if hi < f1 { hi } else { f1 };
    if b <= a {
        return (None, None);
    }
    (Some((a, b)), Some(integral_sq(x, y, a, b)))
}

/// Runs the `noise` analysis on every run of `set`. The options must have passed
/// [`NoiseOptions::validate`].
pub fn analyze(set: &RunSet, o: &NoiseOptions) -> NoiseReport {
    let mut runs = vec![];
    for run in &set.runs {
        let mut r = RunNoise {
            step: run.step,
            label: run.label.clone(),
            signals: vec![],
            error: None,
            notices: vec![],
        };
        let fail = |r: &mut RunNoise, e: String| {
            r.notices.push(format!("no result: {e}"));
            r.error = Some(e);
        };
        if let Err(e) = check_axis(&run.x) {
            fail(&mut r, e);
            runs.push(r);
            continue;
        }
        let win = if o.spectrum {
            if o.from.is_some() || o.to.is_some() {
                Err("--from / --to are time limits: a .noise spectrum takes --band LO,HI".into())
            } else {
                Ok((run.x[0], run.x[run.x.len() - 1]))
            }
        } else {
            clip_window(&run.x, o.from, o.to)
        };
        let (lo, hi) = match win {
            Ok(w) => w,
            Err(e) => {
                fail(&mut r, e);
                runs.push(r);
                continue;
            }
        };
        for name in &o.signals {
            let Some(sig) = run.signal(name) else {
                r.signals.push(SignalNoise {
                    name: name.clone(),
                    unit: String::new(),
                    error: Some(format!("{name} is not in the run")),
                    welch: None,
                    bands: vec![],
                });
                continue;
            };
            let mut s = SignalNoise {
                name: sig.name.clone(),
                unit: sig.unit.clone(),
                error: None,
                welch: None,
                bands: vec![],
            };
            if let Some(i) = first_non_finite(&sig.y) {
                let m = format!("not finite at point {i} (x = {:e})", run.x[i]);
                r.notices.push(format!("{}: no result: {m}", sig.name));
                s.error = Some(m);
                r.signals.push(s);
                continue;
            }
            if o.spectrum {
                let bands = if o.bands.is_empty() {
                    vec![(lo, hi)]
                } else {
                    o.bands.clone()
                };
                for (a, b) in bands {
                    let (used, p) = spectrum_band(&run.x, &sig.y, a, b);
                    match used {
                        None => r.notices.push(format!(
                            "{}: band [{a:e}, {b:e}] Hz is outside the spectrum [{lo:e}, {hi:e}] \
                             Hz: no result",
                            sig.name
                        )),
                        Some((ua, ub)) if ua > a || ub < b => r.notices.push(format!(
                            "{}: band [{a:e}, {b:e}] Hz clipped to the spectrum [{ua:e}, {ub:e}] Hz",
                            sig.name
                        )),
                        _ => {}
                    }
                    s.bands.push(band_result(a, b, used, p));
                }
            } else {
                match welch(&run.x, &sig.y, (lo, hi), o, &sig.name, &mut r.notices) {
                    Err(e) => {
                        r.notices.push(format!("{}: no result: {e}", sig.name));
                        s.error = Some(e);
                    }
                    Ok(w) => {
                        let bands = if o.bands.is_empty() {
                            // all but DC: from the lower end of the first bin's cell
                            vec![(0.5 * w.df, w.fs / 2.0)]
                        } else {
                            o.bands.clone()
                        };
                        for (a, b) in bands {
                            let (used, p) = welch_band(&w, a, b);
                            if used.is_none() {
                                r.notices.push(format!(
                                    "{}: band [{a:e}, {b:e}] Hz holds less than one bin (df = \
                                     {:e} Hz, Nyquist {:e} Hz): no result (a longer --segment \
                                     has narrower bins)",
                                    sig.name,
                                    w.df,
                                    w.fs / 2.0
                                ));
                            } else if b > w.fs / 2.0 {
                                r.notices.push(format!(
                                    "{}: band [{a:e}, {b:e}] Hz clipped at the Nyquist frequency \
                                     {:e} Hz (raise --fs)",
                                    sig.name,
                                    w.fs / 2.0
                                ));
                            }
                            s.bands.push(band_result(a, b, used, p));
                        }
                        s.welch = Some(w);
                    }
                }
            }
            r.signals.push(s);
        }
        runs.push(r);
    }
    NoiseReport {
        source: set.source.clone(),
        options: o.clone(),
        runs,
    }
}

impl NoiseReport {
    /// Every run, signal and band was computed.
    pub fn all_ok(&self) -> bool {
        !self.runs.is_empty() && self.runs.iter().all(RunNoise::ok)
    }

    /// Every notice, run-prefixed when the raw has more than one run.
    pub fn notices(&self) -> Vec<String> {
        let multi = self.runs.len() > 1;
        let mut v = vec![];
        for r in &self.runs {
            let pre = if multi {
                format!("run {}: ", r.step)
            } else {
                String::new()
            };
            for s in &r.signals {
                if let Some(e) = &s.error {
                    if !r.notices.iter().any(|n| n.ends_with(e.as_str())) {
                        v.push(format!("{pre}{}: {e}", s.name));
                    }
                }
            }
            for n in &r.notices {
                v.push(format!("{pre}{n}"));
            }
        }
        v
    }

    /// The JSON document (`fastspice-analysis-1`, kind `noise`).
    pub fn json(&self) -> String {
        let o = &self.options;
        let options = Obj::new()
            .raw("signals", json::arr(o.signals.iter().map(|s| json::str(s))))
            .str(
                "input",
                if o.spectrum {
                    "noise_spectrum"
                } else {
                    "transient"
                },
            )
            .opt("from", o.from)
            .opt("to", o.to)
            .opt("fs", o.fs)
            .raw(
                "segment",
                o.segment.map_or("null".into(), |n| n.to_string()),
            )
            .str("window", o.window.name())
            .bool("detrend", o.detrend)
            .str("overlap", "half")
            .raw(
                "bands",
                json::arr(
                    o.bands
                        .iter()
                        .map(|&(a, b)| json::arr([json::num(a), json::num(b)])),
                ),
            )
            .finish();
        let band_json = |b: &Band| {
            Obj::new()
                .num("lo", b.lo)
                .num("hi", b.hi)
                .raw(
                    "used",
                    b.used.map_or("null".into(), |(a, c)| {
                        json::arr([json::num(a), json::num(c)])
                    }),
                )
                .opt("power", b.power)
                .opt("rms", b.rms)
                .opt("density", b.density)
                .finish()
        };
        let runs = self.runs.iter().map(|r| {
            let sigs = r.signals.iter().map(|s| {
                let welch = s.welch.as_ref().map_or("null".into(), |w| {
                    Obj::new()
                        .num("fs", w.fs)
                        .num("t0", w.t0)
                        .num("t1", w.t1)
                        .int("segment", w.segment)
                        .int("segments", w.segments)
                        .num("df", w.df)
                        .raw("psd", json::arr(w.psd.iter().map(|&v| json::num(v))))
                        .finish()
                });
                Obj::new()
                    .str("name", &s.name)
                    .str("unit", &s.unit)
                    .str("status", if s.error.is_some() { "failed" } else { "ok" })
                    .opt_str("error", s.error.as_deref())
                    .raw("welch", welch)
                    .raw("bands", json::arr(s.bands.iter().map(band_json)))
                    .finish()
            });
            Obj::new()
                .int("step", r.step)
                .opt_str("label", r.label.as_deref())
                .str("status", if r.ok() { "ok" } else { "failed" })
                .opt_str("error", r.error.as_deref())
                .raw("signals", json::arr(sigs))
                .raw("notices", json::arr(r.notices.iter().map(|n| json::str(n))))
                .finish()
        });
        let max_rms = self
            .runs
            .iter()
            .flat_map(|r| r.signals.iter())
            .flat_map(|s| s.bands.iter())
            .filter_map(|b| b.rms)
            .reduce(|a, b| if b > a { b } else { a });
        let summary = Obj::new()
            .int("runs", self.runs.len())
            .int("ok_runs", self.runs.iter().filter(|r| r.ok()).count())
            .bool("all_ok", self.all_ok())
            .opt("max_rms", max_rms)
            .finish();
        Obj::new()
            .str("format", crate::FORMAT)
            .str("kind", "noise")
            .str("source", &self.source)
            .raw("options", options)
            .raw("runs", json::arr(runs))
            .raw("summary", summary)
            .finish()
    }

    /// `.meas`-style text lines: per run (under a `.step` header when stepped) and signal the
    /// Welch parameters and per band `noise_rms(NAME)[LO,HI]=VALUE`.
    pub fn meas_lines(&self) -> String {
        let mut out = String::new();
        let multi = self.runs.len() > 1;
        for r in &self.runs {
            if multi {
                let _ = match &r.label {
                    Some(l) => writeln!(out, ".step {l}"),
                    None => writeln!(out, ".step run {}", r.step),
                };
            }
            if let Some(e) = &r.error {
                let _ = writeln!(out, "noise: FAILED: {e}");
                continue;
            }
            for s in &r.signals {
                let n = &s.name;
                if let Some(e) = &s.error {
                    let _ = writeln!(out, "noise({n}): FAILED: {e}");
                    continue;
                }
                if let Some(w) = &s.welch {
                    let _ = writeln!(
                        out,
                        "welch({n}) fs={:e} Hz [{:e}, {:e}] s, {} segments of {}, df={:e} Hz, {}",
                        w.fs,
                        w.t0,
                        w.t1,
                        w.segments,
                        w.segment,
                        w.df,
                        self.options.window.name()
                    );
                }
                for b in &s.bands {
                    match (b.rms, b.density) {
                        (Some(v), d) => {
                            let _ = write!(out, "noise_rms({n})[{:e}, {:e}]={v:e}", b.lo, b.hi);
                            if let Some(d) = d {
                                let _ = write!(out, "  density={d:e}/rtHz");
                            }
                            out.push('\n');
                        }
                        (None, _) => {
                            let _ = writeln!(out, "noise_rms({n})[{:e}, {:e}]: null", b.lo, b.hi);
                        }
                    }
                }
            }
        }
        out
    }
}

#[cfg(test)]
#[path = "noise_tests.rs"]
mod tests;

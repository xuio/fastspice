//! The `stft` analysis: short-time Fourier transform (spectrogram) of transient traces.
//!
//! Per run and signal a time x frequency grid of amplitudes in dB. Frame j covers
//! [lo + j hop, lo + j hop + frame] (lo = the window start of the run) and is exactly the
//! fs-dsp [`spectrum`] of that interval: resampled to N even points (linear interpolation),
//! windowed, real FFT, |X_k| / sum(w), doubled except DC and Nyquist; the value is
//! 20 log10 of that amplitude (dB of the trace's unit, e.g. dBV peak). So a frame is
//! bit-identical to `fastspice fft --from t0 --to t1 --points N --window W --db`, and a
//! stationary sine has the same peak in every frame as in that FFT.
//!
//! Settings (CLI flags, fs-py kwargs, web options; no netlist command): frame length (default
//! the shortest selected run window / 16), hop (or overlap, default 0.5), N (default the
//! smallest power of two >= the stored points of an average frame, 64 to 65536), window
//! (default hann), frequency range [fmin, fmax] (bins k with fmin <= k df <= fmax; default DC
//! to Nyquist), and a size guard: when the grid of all runs and signals would exceed
//! `max_cells` values, the analysis is refused ([`StftError::TooLarge`], the CLI's usage
//! error) or, with `decimate`, the hop is multiplied by the smallest integer that fits and a
//! notice says so. Nothing is ever truncated silently.
//!
//! Output: the JSON grid `db[frame][bin]` per signal, or with a binary sink the values as
//! little-endian f32, run after run, signal after signal, frame-major ([`StftReport::bin`];
//! each signal's `offset` in values), plus per frame the peak bin (DC excluded) as
//! `peak_f` / `peak_db`. A run whose window is shorter than one frame, holds fewer than 4
//! stored points, or a signal with a non-finite value in the window, gives `null` and a
//! notice. Why `analyze stft` and not an own subcommand: the 2-D grid is one more per-signal
//! value of the common document (`fastspice-analysis-1`), and the big values go to `--bin`.

use crate::input::{RunSet, check_axis, first_non_finite};
use crate::json::{self, Obj};
use fs_dsp::{Window, db, next_pow2, spectrum};
use std::fmt::Write as _;

/// Default size guard: values of the whole grid (all runs and signals), 4 Mi (16 MiB as f32).
pub const DEFAULT_MAX_CELLS: usize = 1 << 22;
/// Largest N per frame.
pub const MAX_POINTS: usize = 1 << 20;
/// Default frame: the shortest selected window / this.
pub const DEFAULT_FRAMES: f64 = 16.0;
/// Fewest stored points a run window must hold.
pub const MIN_STORED: usize = 4;

/// Options of the `stft` analysis.
#[derive(Debug, Clone, PartialEq)]
pub struct StftOptions {
    /// Signals (trace names, case-insensitive). Empty: an input error.
    pub signals: Vec<String>,
    /// Analysis window (None: the whole run).
    pub from: Option<f64>,
    pub to: Option<f64>,
    /// Frame length in s (None: the shortest selected window / 16).
    pub frame: Option<f64>,
    /// Hop between frame starts in s (None: frame * (1 - overlap)).
    pub hop: Option<f64>,
    /// Frame overlap in [0, 1) (used when `hop` is None).
    pub overlap: f64,
    /// FFT points per frame, a power of two from 4 to [`MAX_POINTS`] (None: automatic).
    pub points: Option<usize>,
    pub window: Window,
    /// Frequency range in Hz (None: DC / Nyquist).
    pub fmin: Option<f64>,
    pub fmax: Option<f64>,
    /// Size guard: most values of the whole grid.
    pub max_cells: usize,
    /// Above the guard, raise the hop by an integer factor (loudly) instead of refusing.
    pub decimate: bool,
}

impl Default for StftOptions {
    fn default() -> Self {
        StftOptions {
            signals: vec![],
            from: None,
            to: None,
            frame: None,
            hop: None,
            overlap: 0.5,
            points: None,
            window: Window::Hann,
            fmin: None,
            fmax: None,
            max_cells: DEFAULT_MAX_CELLS,
            decimate: false,
        }
    }
}

fn pos(v: Option<f64>, name: &str) -> Result<(), String> {
    match v {
        Some(x) if !(x.is_finite() && x > 0.0) => {
            Err(format!("{name} {x}: need a finite value > 0"))
        }
        _ => Ok(()),
    }
}

impl StftOptions {
    /// Checks the option values (the CLI reports a failure as a usage error).
    pub fn validate(&self) -> Result<(), String> {
        if self.signals.is_empty() {
            return Err("no signal given (--signal)".into());
        }
        pos(self.frame, "--frame")?;
        pos(self.hop, "--hop")?;
        if !(self.overlap.is_finite() && (0.0..1.0).contains(&self.overlap)) {
            return Err(format!("--overlap {}: need 0 <= overlap < 1", self.overlap));
        }
        if let Some(n) = self.points {
            if !(n.is_power_of_two() && (4..=MAX_POINTS).contains(&n)) {
                return Err(format!(
                    "--points {n}: a power of two from 4 to {MAX_POINTS}"
                ));
            }
        }
        if let Some(f) = self.fmin {
            if !(f.is_finite() && f >= 0.0) {
                return Err(format!("--fmin {f}: need a finite value >= 0"));
            }
        }
        pos(self.fmax, "--fmax")?;
        if let (Some(a), Some(b)) = (self.fmin, self.fmax) {
            if b <= a {
                return Err(format!("--fmax {b:e} is not above --fmin {a:e}"));
            }
        }
        if self.max_cells == 0 {
            return Err("--max-cells 0: need at least 1".into());
        }
        if let (Some(f), Some(t)) = (self.from, self.to) {
            if t <= f {
                return Err(format!("--to {t:e} is not after --from {f:e}"));
            }
        }
        Ok(())
    }
}

/// Why an analysis was refused as a whole (the CLI: usage error, exit 2).
#[derive(Debug, Clone, PartialEq)]
pub enum StftError {
    /// The grid exceeds the size guard (and `decimate` is off or cannot help).
    TooLarge(String),
    /// The frequency range holds no bin at the resolved resolution.
    NoBins(String),
}

impl std::fmt::Display for StftError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StftError::TooLarge(m) | StftError::NoBins(m) => f.write_str(m),
        }
    }
}

/// The settings as applied (defaults resolved, the same for every run).
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub frame: f64,
    /// Hop after decimation.
    pub hop: f64,
    /// Integer factor the hop was raised by (1: none).
    pub decimation: usize,
    pub points: usize,
    /// Bin spacing 1 / (N dt), dt = frame / (N - 1).
    pub df: f64,
    /// First and last reported bin (inclusive).
    pub k0: usize,
    pub k1: usize,
    /// Values of the whole grid.
    pub cells: usize,
}

impl Plan {
    pub fn bins(&self) -> usize {
        self.k1 - self.k0 + 1
    }
}

/// Result for one signal of one run.
#[derive(Debug, Clone, PartialEq)]
pub struct SignalStft {
    pub name: String,
    pub unit: String,
    pub error: Option<String>,
    /// dB values, frame-major (frames x bins); empty on error.
    pub db: Vec<f64>,
    /// Per frame: frequency and dB of the largest bin in range (DC excluded); None when the
    /// range holds only DC.
    pub peak_f: Vec<Option<f64>>,
    pub peak_db: Vec<Option<f64>>,
}

/// Result for one `.step` run.
#[derive(Debug, Clone, PartialEq)]
pub struct RunStft {
    pub step: usize,
    pub label: Option<String>,
    pub error: Option<String>,
    /// Analysis window [lo, hi] of the run (None when unusable).
    pub window: Option<(f64, f64)>,
    /// Frame start times.
    pub starts: Vec<f64>,
    pub signals: Vec<SignalStft>,
    pub notices: Vec<String>,
}

/// The `stft` report.
#[derive(Debug, Clone, PartialEq)]
pub struct StftReport {
    pub source: String,
    pub options: StftOptions,
    /// None when no run has a usable window.
    pub plan: Option<Plan>,
    pub runs: Vec<RunStft>,
    /// Report-level notices (decimation).
    pub notices: Vec<String>,
}

fn fmax(a: f64, b: f64) -> f64 {
    if a > b { a } else { b }
}

fn fmin(a: f64, b: f64) -> f64 {
    if a < b { a } else { b }
}

fn frames(span: f64, frame: f64, hop: f64) -> usize {
    ((span - frame) / hop + 1e-9).floor() as usize + 1
}

/// Runs the analysis. `Err` only for a refusal of the whole grid (size guard, empty
/// frequency range); per-run and per-signal failures are `null` + notice in the report.
pub fn analyze(set: &RunSet, o: &StftOptions) -> Result<StftReport, StftError> {
    // 1) per run: window [lo, hi] and the stored-point slice, or an error
    struct Win {
        lo: f64,
        hi: f64,
        s: usize,
        e: usize,
        stored: usize,
    }
    let mut runs = vec![];
    let mut wins: Vec<Option<Win>> = vec![];
    for r in &set.runs {
        let mut rs = RunStft {
            step: r.step,
            label: r.label.clone(),
            error: None,
            window: None,
            starts: vec![],
            signals: vec![],
            notices: vec![],
        };
        let w = (|| {
            check_axis(&r.x)?;
            let x = &r.x;
            let lo = o.from.map_or(x[0], |f| fmax(f, x[0]));
            let hi = o.to.map_or(x[x.len() - 1], |t| fmin(t, x[x.len() - 1]));
            if hi <= lo {
                return Err(format!(
                    "empty window: [{:e}, {:e}] does not overlap the run [{:e}, {:e}]",
                    o.from.unwrap_or(x[0]),
                    o.to.unwrap_or(x[x.len() - 1]),
                    x[0],
                    x[x.len() - 1]
                ));
            }
            let a = x.partition_point(|&t| t < lo);
            let b = x.partition_point(|&t| t <= hi);
            if b - a < MIN_STORED {
                return Err(format!(
                    "too few points: {} stored point(s) in [{lo:e}, {hi:e}], need {MIN_STORED}",
                    b - a
                ));
            }
            Ok(Win {
                lo,
                hi,
                s: a.saturating_sub(1),
                e: b.min(x.len() - 1),
                stored: b - a,
            })
        })();
        match w {
            Ok(w) => {
                rs.window = Some((w.lo, w.hi));
                wins.push(Some(w));
            }
            Err(e) => {
                rs.notices.push(format!("stft: {e}"));
                rs.error = Some(e);
                wins.push(None);
            }
        }
        runs.push(rs);
    }
    let mut report = StftReport {
        source: set.source.clone(),
        options: o.clone(),
        plan: None,
        runs,
        notices: vec![],
    };
    let spans: Vec<(usize, f64)> = wins
        .iter()
        .enumerate()
        .filter_map(|(i, w)| w.as_ref().map(|w| (i, w.hi - w.lo)))
        .collect();
    if spans.is_empty() {
        return Ok(report);
    }
    // 2) the plan: frame, N, df, bins
    let shortest = spans.iter().map(|s| s.1).fold(f64::INFINITY, fmin);
    let frame = o.frame.unwrap_or(shortest / DEFAULT_FRAMES);
    let points = o.points.unwrap_or_else(|| {
        let dense = spans
            .iter()
            .map(|&(i, span)| {
                let w = wins[i].as_ref().map_or(0, |w| w.stored);
                w as f64 * frame / span
            })
            .fold(0.0, fmax);
        next_pow2(dense, 64, 1 << 16)
    });
    let dt = frame / (points - 1) as f64;
    let df = 1.0 / (points as f64 * dt);
    let half = points / 2;
    let k0 = o
        .fmin
        .map_or(0, |f| fmax((f / df - 1e-9).ceil(), 0.0) as usize);
    let k1 = o
        .fmax
        .map_or(half, |f| ((f / df + 1e-9).floor() as usize).min(half));
    if k0 > k1 || k0 > half {
        return Err(StftError::NoBins(format!(
            "no frequency bin in [{:e}, {:e}] Hz at df = {df:e} Hz (bins 0 to {:e} Hz): widen \
             --fmin / --fmax or lengthen --frame",
            o.fmin.unwrap_or(0.0),
            o.fmax.unwrap_or(half as f64 * df),
            half as f64 * df
        )));
    }
    let bins = k1 - k0 + 1;
    let nsig = o.signals.len().max(1);
    let base_hop = o.hop.unwrap_or(frame * (1.0 - o.overlap));
    // runs shorter than one frame fail; the others count towards the guard
    let fitting: Vec<(usize, f64)> = spans
        .iter()
        .copied()
        .filter(|&(_, span)| span >= frame * (1.0 - 1e-12))
        .collect();
    let cells_at = |hop: f64| -> f64 {
        fitting
            .iter()
            .map(|&(_, span)| frames(span, frame, hop) as f64)
            .sum::<f64>()
            * (bins * nsig) as f64
    };
    let mut decimation = 1usize;
    let full = cells_at(base_hop);
    if full > o.max_cells as f64 {
        let min_cells = (fitting.len() * bins * nsig) as f64;
        let advice = "raise --hop or lower --overlap, shorten the window (--from / --to), narrow \
                      --fmin / --fmax, lower --points, or raise --max-cells";
        if !o.decimate {
            return Err(StftError::TooLarge(format!(
                "the grid would hold {full} values (limit --max-cells {}): {advice}; or \
                 --decimate to raise the hop by an integer factor",
                o.max_cells
            )));
        }
        if min_cells > o.max_cells as f64 {
            return Err(StftError::TooLarge(format!(
                "even one frame per run holds {min_cells} values (limit --max-cells {}): \
                 {advice}",
                o.max_cells
            )));
        }
        // smallest integer factor that fits (frames fall monotonically with the hop; one
        // frame per run once the hop exceeds the longest window)
        let longest = fitting.iter().map(|f| f.1).fold(0.0, fmax);
        let mut hi_d = ((longest / base_hop).ceil() as usize)
            .saturating_add(1)
            .max(2);
        let mut lo_d = 1usize; // does not fit
        while hi_d - lo_d > 1 {
            let mid = lo_d + (hi_d - lo_d) / 2;
            if cells_at(base_hop * mid as f64) <= o.max_cells as f64 {
                hi_d = mid;
            } else {
                lo_d = mid;
            }
        }
        let d = hi_d;
        decimation = d;
        report.notices.push(format!(
            "stft: DECIMATED: {full} values exceed --max-cells {}; hop raised x{d} to {:e} s \
             (frames dropped, not truncated)",
            o.max_cells,
            base_hop * d as f64
        ));
    }
    let hop = base_hop * decimation as f64;
    let plan = Plan {
        frame,
        hop,
        decimation,
        points,
        df,
        k0,
        k1,
        cells: cells_at(hop) as usize,
    };
    // 3) the frames
    for (i, r) in set.runs.iter().enumerate() {
        let Some(w) = &wins[i] else { continue };
        let rs = &mut report.runs[i];
        let span = w.hi - w.lo;
        if span < frame * (1.0 - 1e-12) {
            let e = format!(
                "the frame ({frame:e} s) is longer than the window ({span:e} s): lower --frame \
                 or widen --from / --to"
            );
            rs.notices.push(format!("stft: {e}"));
            rs.error = Some(e);
            continue;
        }
        let nf = frames(span, frame, hop);
        rs.starts = (0..nf).map(|j| w.lo + j as f64 * hop).collect();
        let covered = rs.starts[nf - 1] + frame;
        if w.hi - covered > 0.5 * fmin(hop, frame) {
            rs.notices.push(format!(
                "stft: the frames end at {covered:e} s, {:e} s before the window end (whole \
                 hops only)",
                w.hi - covered
            ));
        }
        for name in &o.signals {
            let Some(sig) = r.signal(name) else {
                let e = format!("no signal {name} in the run");
                rs.notices.push(format!("stft: {name}: {e}"));
                rs.signals.push(SignalStft {
                    name: name.clone(),
                    unit: String::new(),
                    error: Some(e),
                    db: vec![],
                    peak_f: vec![],
                    peak_db: vec![],
                });
                continue;
            };
            let mut out = SignalStft {
                name: sig.name.clone(),
                unit: sig.unit.clone(),
                error: None,
                db: vec![],
                peak_f: vec![],
                peak_db: vec![],
            };
            if let Some(j) = first_non_finite(&sig.y[w.s..=w.e]) {
                let e = format!("non-finite value at t = {:e} s in the window", r.x[w.s + j]);
                rs.notices.push(format!("stft: {}: {e}", sig.name));
                out.error = Some(e);
                rs.signals.push(out);
                continue;
            }
            out.db.reserve(nf * bins);
            for &t0 in &rs.starts {
                let t1 = t0 + frame;
                // the stored points that bracket [t0, t1]: the same resampled values as the
                // whole arrays (fs-dsp resample walks to the bracketing pair)
                let a = r.x.partition_point(|&t| t < t0).saturating_sub(1);
                let b = r.x.partition_point(|&t| t < t1).min(r.x.len() - 1);
                let sp = spectrum(&r.x[a..=b], &sig.y[a..=b], points, o.window, t0, t1);
                let mut best: Option<(usize, f64)> = None;
                for k in k0..=k1 {
                    let m = sp.mag[k];
                    out.db.push(db(m));
                    if k >= 1 && best.is_none_or(|(_, bm)| m > bm) {
                        best = Some((k, m));
                    }
                }
                out.peak_f.push(best.map(|(k, _)| k as f64 * df));
                out.peak_db.push(best.map(|(_, m)| db(m)));
            }
            rs.signals.push(out);
        }
    }
    report.plan = Some(plan);
    Ok(report)
}

impl StftReport {
    /// Every notice (report-level first), run-prefixed when the raw has more than one run.
    pub fn notices(&self) -> Vec<String> {
        let multi = self.runs.len() > 1;
        let mut v = self.notices.clone();
        for r in &self.runs {
            for n in &r.notices {
                if multi {
                    v.push(format!("run {}: {n}", r.step));
                } else {
                    v.push(n.clone());
                }
            }
        }
        v
    }

    /// Some run or signal failed.
    pub fn any_failed(&self) -> bool {
        self.runs.is_empty()
            || self
                .runs
                .iter()
                .any(|r| r.error.is_some() || r.signals.iter().any(|s| s.error.is_some()))
    }

    /// The values of every computed grid as little-endian f32 (run, signal, frame, bin order);
    /// the JSON written with `bin = true` gives each signal's `offset` in values.
    pub fn bin(&self) -> Vec<u8> {
        let n: usize = self
            .runs
            .iter()
            .flat_map(|r| r.signals.iter().map(|s| s.db.len()))
            .sum();
        let mut b = Vec::with_capacity(n * 4);
        for r in &self.runs {
            for s in &r.signals {
                for &v in &s.db {
                    b.extend_from_slice(&(v as f32).to_le_bytes());
                }
            }
        }
        b
    }

    /// The JSON document (`fastspice-analysis-1`, kind `stft`). With `bin`, the grids are not
    /// inlined: each signal has `offset` (in values) into [`StftReport::bin`].
    pub fn json(&self, bin: bool) -> String {
        let o = &self.options;
        let p = self.plan.as_ref();
        let options = Obj::new()
            .raw("signals", json::arr(o.signals.iter().map(|s| json::str(s))))
            .opt("from", o.from)
            .opt("to", o.to)
            .opt("frame", p.map(|p| p.frame))
            .opt("hop", p.map(|p| p.hop))
            .opt(
                "overlap",
                if o.hop.is_none() {
                    Some(o.overlap)
                } else {
                    None
                },
            )
            .int("decimation", p.map_or(1, |p| p.decimation))
            .raw("points", p.map_or("null".into(), |p| p.points.to_string()))
            .str("window", o.window.name())
            .opt("df", p.map(|p| p.df))
            .opt("fmin", p.map(|p| p.k0 as f64 * p.df))
            .opt("fmax", p.map(|p| p.k1 as f64 * p.df))
            .raw("k0", p.map_or("null".into(), |p| p.k0.to_string()))
            .raw("bins", p.map_or("null".into(), |p| p.bins().to_string()))
            .int("max_cells", o.max_cells)
            .bool("decimate", o.decimate)
            .raw("cells", p.map_or("null".into(), |p| p.cells.to_string()))
            .str("values", "db_peak_amplitude")
            .raw(
                "bin",
                if bin {
                    json::str("f32le")
                } else {
                    "null".into()
                },
            )
            .finish();
        let mut offset = 0usize;
        let mut runs = vec![];
        for r in &self.runs {
            let mut sigs = vec![];
            for s in &r.signals {
                let ok = s.error.is_none();
                let mut so = Obj::new()
                    .str("name", &s.name)
                    .str("unit", &s.unit)
                    .str("status", if ok { "ok" } else { "failed" })
                    .opt_str("error", s.error.as_deref())
                    .raw(
                        "peak_f",
                        if ok {
                            json::arr(s.peak_f.iter().map(|v| json::opt(*v)))
                        } else {
                            "null".into()
                        },
                    )
                    .raw(
                        "peak_db",
                        if ok {
                            json::arr(s.peak_db.iter().map(|v| json::opt(*v)))
                        } else {
                            "null".into()
                        },
                    );
                if bin {
                    so = so.raw(
                        "offset",
                        if ok {
                            offset.to_string()
                        } else {
                            "null".into()
                        },
                    );
                    so = so.raw("db", "null".into());
                } else {
                    so = so.raw(
                        "db",
                        if ok {
                            grid(&s.db, p.map_or(1, Plan::bins))
                        } else {
                            "null".into()
                        },
                    );
                }
                offset += s.db.len();
                sigs.push(so.finish());
            }
            let ok = r.error.is_none();
            runs.push(
                Obj::new()
                    .int("step", r.step)
                    .opt_str("label", r.label.as_deref())
                    .str("status", if ok { "ok" } else { "failed" })
                    .opt_str("error", r.error.as_deref())
                    .opt("from", r.window.map(|w| w.0))
                    .opt("to", r.window.map(|w| w.1))
                    .raw(
                        "frames",
                        if ok {
                            r.starts.len().to_string()
                        } else {
                            "null".into()
                        },
                    )
                    .raw(
                        "t",
                        if ok {
                            let half = p.map_or(0.0, |p| 0.5 * p.frame);
                            json::arr(r.starts.iter().map(|t| json::num(t + half)))
                        } else {
                            "null".into()
                        },
                    )
                    .raw("signals", format!("[{}]", sigs.join(",")))
                    .raw("notices", json::arr(r.notices.iter().map(|n| json::str(n))))
                    .finish(),
            );
        }
        let failed = self.runs.iter().filter(|r| r.error.is_some()).count();
        let summary = Obj::new()
            .int("runs", self.runs.len())
            .int("failed_runs", failed)
            .bool("all_ok", !self.any_failed())
            .raw(
                "frames",
                json::arr(self.runs.iter().map(|r| r.starts.len().to_string())),
            )
            .raw(
                "notices",
                json::arr(self.notices.iter().map(|n| json::str(n))),
            )
            .finish();
        Obj::new()
            .str("format", crate::FORMAT)
            .str("kind", "stft")
            .str("source", &self.source)
            .raw("options", options)
            .raw("runs", format!("[{}]", runs.join(",")))
            .raw("summary", summary)
            .finish()
    }

    /// `.meas`-style lines: per run (under a `.step` header when stepped) the grid size and per
    /// signal the largest value: `stft(V(out)): F frames x B bins ... max D dB at f, t`.
    pub fn meas_lines(&self) -> String {
        let mut out = String::new();
        let multi = self.runs.len() > 1;
        if let Some(p) = &self.plan {
            let _ = writeln!(
                out,
                "stft: frame={:e} hop={:e} points={} df={:e} f=[{:e}, {:e}] window={}",
                p.frame,
                p.hop,
                p.points,
                p.df,
                p.k0 as f64 * p.df,
                p.k1 as f64 * p.df,
                self.options.window.name()
            );
        }
        for r in &self.runs {
            if multi {
                match &r.label {
                    Some(l) => {
                        let _ = writeln!(out, ".step {l}");
                    }
                    None => {
                        let _ = writeln!(out, ".step run {}", r.step);
                    }
                }
            }
            if let Some(e) = &r.error {
                let _ = writeln!(out, "stft: FAILED: {e}");
                continue;
            }
            let Some(p) = &self.plan else { continue };
            for s in &r.signals {
                if let Some(e) = &s.error {
                    let _ = writeln!(out, "stft({}): FAILED: {e}", s.name);
                    continue;
                }
                let _ = write!(
                    out,
                    "stft({}): {} frames x {} bins",
                    s.name,
                    r.starts.len(),
                    p.bins()
                );
                // the largest peak over the frames (first on ties)
                let best = s
                    .peak_db
                    .iter()
                    .enumerate()
                    .filter_map(|(j, v)| v.map(|v| (j, v)))
                    .fold(None, |a: Option<(usize, f64)>, (j, v)| match a {
                        Some((_, bv)) if bv >= v => a,
                        _ => Some((j, v)),
                    });
                if let Some((j, v)) = best {
                    let f = s.peak_f[j].unwrap_or(f64::NAN);
                    let _ = write!(
                        out,
                        ", max {v:.3} dB at f={f:e} t={:e}",
                        r.starts[j] + 0.5 * p.frame
                    );
                }
                out.push('\n');
            }
        }
        out
    }
}

/// `[[row],[row],..]` of a frame-major grid with `bins` columns.
fn grid(v: &[f64], bins: usize) -> String {
    let mut s = String::with_capacity(v.len() * 20 + 2);
    s.push('[');
    for (j, row) in v.chunks(bins.max(1)).enumerate() {
        if j > 0 {
            s.push(',');
        }
        s.push('[');
        for (k, x) in row.iter().enumerate() {
            if k > 0 {
                s.push(',');
            }
            s.push_str(&json::num(*x));
        }
        s.push(']');
    }
    s.push(']');
    s
}

#[cfg(test)]
#[path = "stft_tests.rs"]
mod tests;

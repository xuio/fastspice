//! The `distortion` analysis: THD, THD+N, SINAD, SNR, SFDR and ENOB of a sine, or the
//! intermodulation products of a two-tone signal (IMD), from the spectrum of a whole number of
//! periods.
//!
//! Window: with a sine, the fundamental is given (`freq`, cycles every 1 / f anchored at the
//! window end) or detected from the signal's own rising crossings ([`Cycles`]); the analysis
//! reads the latest whole cycles ([`Cycles::window`], all of them or the last `cycles`). With two
//! tones f1 < f2 the base period is 1 / fb with f1 = p fb, f2 = q fb (p, q whole, q <= 10000);
//! when no whole base period fits the window, the whole window is read with a Blackman window
//! (a notice says so). The waveform (piecewise linear between the raw's points, as a raw viewer
//! draws it) is resampled to n points per window (power of two; from fs-dsp, like the FFT),
//! sample i at t0 + i (t1 - t0) / n, so with whole periods harmonic k of the fundamental sits
//! exactly on bin k * periods: the rectangular window then has no leakage and gives the
//! Fourier coefficients of `.four` (same amplitudes, phases in LTspice's convention).
//!
//! Power per bin as [`crate::spectral::bins`] (a sine of amplitude A gives A^2 / 2 in its
//! lobe). Each component (DC, fundamental, harmonics, tones, products) sums the bins of its
//! window lobe that no earlier component claimed. With P1 the fundamental's power, H the sum of
//! the harmonics 2..=`harmonics` (as `.four`'s THD; default 9), and ND the power of every bin in
//! the band outside the DC and fundamental lobes:
//!
//! * THD = sqrt(H / P1), THD+N = sqrt(ND / P1), SINAD = 10 log10(P1 / ND),
//! * SNR = 10 log10(P1 / (ND minus the harmonic lobes in the band)),
//! * SFDR = 10 log10(peak bin of the fundamental / largest bin outside the DC and fundamental
//!   lobes in the band), ENOB = (SINAD - 1.76) / 6.02 (IEEE 1241).
//!
//! Two tones: each product a f1 + b f2 of order 2 (f2 - f1, f1 + f2) and 3 (2 f1 - f2, 2 f2 - f1,
//! 2 f1 + f2, 2 f2 + f1) below Nyquist, in dBc of the larger tone; IMD2 / IMD3 = the largest
//! product of that order (dBc); IMD = sqrt(sum of the products' power / the tones' power).
//!
//! A quantity that cannot be computed is None (JSON null) and a notice says why: no fundamental
//! (fewer than 3 crossings, a constant signal, a zero fundamental), a window shorter than one
//! period, a non-finite sample, no noise above zero.

use crate::cycles::{Cycles, clip_window, metrics};
use crate::input::{RunSet, check_axis, first_non_finite};
use crate::json::{self, Obj};
use crate::spectral::{self, Bins, db10};
use fs_dsp::Window as Win;
use std::fmt::Write as _;

/// Default highest harmonic order in THD (as LTspice's `.four`).
pub const DEFAULT_HARMONICS: usize = 9;
/// Smallest and largest automatic FFT length.
pub const MIN_POINTS: usize = 1 << 10;
pub const MAX_POINTS: usize = 1 << 20;
/// Largest denominator of the two-tone frequency ratio for a common base period.
pub const MAX_RATIO_DEN: u64 = 10_000;
/// Relative change of the cycle RMS from the first to the last analysed cycle above which a
/// "start-up transient in the window" notice is given.
pub const TRANSIENT_REL: f64 = 1e-3;

/// Options of the `distortion` analysis.
#[derive(Debug, Clone, PartialEq)]
pub struct DistortionOptions {
    /// The signals to analyse (trace names, case-insensitive). Empty: an input error.
    pub signals: Vec<String>,
    /// The fundamental in Hz (None: detected from each signal's rising crossings).
    pub freq: Option<f64>,
    /// Two-tone mode: the tones in Hz (excludes `freq`).
    pub tones: Option<(f64, f64)>,
    /// Highest harmonic order in THD (>= 2).
    pub harmonics: usize,
    /// The latest whole periods analysed (None: all in the window).
    pub cycles: Option<usize>,
    /// Analysis window (None: the whole record).
    pub from: Option<f64>,
    pub to: Option<f64>,
    /// The FFT window (None: rect with whole periods, blackman otherwise).
    pub window: Option<Win>,
    /// FFT length, a power of two (None: automatic).
    pub points: Option<usize>,
    /// The band of THD+N / SINAD / SNR / SFDR in Hz (None: DC to Nyquist).
    pub band: Option<(f64, f64)>,
}

impl Default for DistortionOptions {
    fn default() -> Self {
        DistortionOptions {
            signals: vec![],
            freq: None,
            tones: None,
            harmonics: DEFAULT_HARMONICS,
            cycles: None,
            from: None,
            to: None,
            window: None,
            points: None,
            band: None,
        }
    }
}

impl DistortionOptions {
    /// Checks the option values (the CLI reports a failure as a usage error).
    pub fn validate(&self) -> Result<(), String> {
        if self.signals.is_empty() {
            return Err("no signal given (--signal)".into());
        }
        if let Some(f) = self.freq {
            if !(f.is_finite() && f > 0.0) {
                return Err(format!("--freq {f}: need a positive frequency"));
            }
        }
        if let Some((a, b)) = self.tones {
            if self.freq.is_some() {
                return Err("--tones gives the frequencies: it excludes --freq".into());
            }
            if !(a.is_finite() && b.is_finite() && a > 0.0 && b > 0.0 && a != b) {
                return Err(format!(
                    "--tones {a},{b}: need two different positive frequencies"
                ));
            }
        }
        if !(2..=1000).contains(&self.harmonics) {
            return Err(format!(
                "--harmonics {}: need an order from 2 to 1000",
                self.harmonics
            ));
        }
        if self.cycles == Some(0) {
            return Err("--cycles 0: need at least 1".into());
        }
        if let Some(n) = self.points {
            if !(n.is_power_of_two() && (16..=1 << 24).contains(&n)) {
                return Err(format!(
                    "--points {n}: need a power of two from 16 to 16777216"
                ));
            }
        }
        if let Some((lo, hi)) = self.band {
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

/// One spectral component.
#[derive(Debug, Clone, PartialEq)]
pub struct Component {
    /// `H1`, `H2`, ... ; `f1`, `f2`; `f2-f1`, `2f1-f2`, ...
    pub label: String,
    pub freq: f64,
    /// Peak amplitude sqrt(2 P).
    pub amplitude: f64,
    /// 20 log10(amplitude / reference) (the fundamental, or the larger tone).
    pub dbc: Option<f64>,
    /// Phase in degrees as LTspice's `.four` prints it (the component is A cos(2 pi f t - phase),
    /// t from 0); rect window and whole periods only.
    pub phase: Option<f64>,
}

/// The result for one signal of one run.
#[derive(Debug, Clone, PartialEq)]
pub struct SignalDistortion {
    pub name: String,
    pub unit: String,
    pub error: Option<String>,
    /// The window read: whole periods of the base frequency (coherent) or not.
    pub coherent: bool,
    pub window: Option<Win>,
    pub t0: Option<f64>,
    pub t1: Option<f64>,
    /// Whole base periods in the window (0 when not coherent).
    pub periods: usize,
    pub points: usize,
    /// Bin spacing 1 / (t1 - t0).
    pub df: Option<f64>,
    pub dc: Option<f64>,
    pub fundamental: Option<Component>,
    pub harmonics: Vec<Component>,
    pub thd: Option<f64>,
    pub thd_n: Option<f64>,
    pub sinad: Option<f64>,
    pub snr: Option<f64>,
    pub sfdr: Option<f64>,
    pub spur_freq: Option<f64>,
    pub enob: Option<f64>,
    pub tones: Vec<Component>,
    /// (order, product).
    pub products: Vec<(usize, Component)>,
    pub imd: Option<f64>,
    pub imd2: Option<f64>,
    pub imd3: Option<f64>,
}

impl SignalDistortion {
    fn new(name: &str, unit: &str) -> Self {
        SignalDistortion {
            name: name.to_string(),
            unit: unit.to_string(),
            error: None,
            coherent: false,
            window: None,
            t0: None,
            t1: None,
            periods: 0,
            points: 0,
            df: None,
            dc: None,
            fundamental: None,
            harmonics: vec![],
            thd: None,
            thd_n: None,
            sinad: None,
            snr: None,
            sfdr: None,
            spur_freq: None,
            enob: None,
            tones: vec![],
            products: vec![],
            imd: None,
            imd2: None,
            imd3: None,
        }
    }
}

/// One run.
#[derive(Debug, Clone, PartialEq)]
pub struct RunDistortion {
    pub step: usize,
    pub label: Option<String>,
    pub signals: Vec<SignalDistortion>,
    /// Run-level error (bad axis, empty window).
    pub error: Option<String>,
    pub notices: Vec<String>,
}

impl RunDistortion {
    /// The run and all its signals were analysed.
    pub fn ok(&self) -> bool {
        self.error.is_none() && self.signals.iter().all(|s| s.error.is_none())
    }
}

/// The report of the `distortion` analysis.
#[derive(Debug, Clone, PartialEq)]
pub struct DistortionReport {
    pub source: String,
    pub options: DistortionOptions,
    pub runs: Vec<RunDistortion>,
}

/// The common base of two tones: (fb, p, q) with f1 = p fb, f2 = q fb (continued-fraction
/// convergents of f1 / f2, relative error <= 1e-9, p and q <= [`MAX_RATIO_DEN`]).
pub fn common_base(f1: f64, f2: f64) -> Option<(f64, u64, u64)> {
    let r = f1 / f2;
    let (mut h0, mut h1, mut k0, mut k1) = (0u64, 1u64, 1u64, 0u64);
    let mut x = r;
    for _ in 0..64 {
        let a = x.floor();
        if !(a.is_finite() && a < MAX_RATIO_DEN as f64 + 1.0) {
            return None;
        }
        let a = a as u64;
        let (h2, k2) = (a * h1 + h0, a * k1 + k0);
        if h2 > MAX_RATIO_DEN || k2 > MAX_RATIO_DEN {
            return None;
        }
        (h0, h1, k0, k1) = (h1, h2, k1, k2);
        if h2 > 0 && (h2 as f64 / k2 as f64 - r).abs() <= 1e-9 * r {
            return Some((f1 / h2 as f64, h2, k2));
        }
        let frac = x - a as f64;
        if frac <= 0.0 {
            return None;
        }
        x = 1.0 / frac;
    }
    None
}

/// The bins with their spacing and the lobe each component sums.
struct Spec {
    b: Bins,
    df: f64,
    lobe: usize,
    used: Vec<bool>,
}

impl Spec {
    fn half(&self) -> usize {
        self.b.p.len() - 1
    }
    /// Claims the unclaimed bins of the lobe around `c`: (power, peak bin power), None when
    /// the lobe reaches Nyquist: at half the sample rate a sine is one number per point, whose
    /// size depends on the phase (0 to sqrt(2) times the amplitude), not a measurement.
    fn claim(&mut self, c: usize) -> Option<(f64, f64)> {
        if c + self.lobe >= self.half() {
            return None;
        }
        let lo = c.saturating_sub(self.lobe);
        let (mut p, mut pk) = (0.0, 0.0);
        for k in lo..=c + self.lobe {
            if !self.used[k] {
                self.used[k] = true;
                p += self.b.p[k];
                if self.b.p[k] > pk {
                    pk = self.b.p[k];
                }
            }
        }
        Some((p, pk))
    }
    /// The phase in LTspice's `.four` convention of bin `c` (window start t0, frequency f).
    fn phase(&self, c: usize, f: f64, t0: f64) -> f64 {
        // X_c = (n A / 2) e^(j theta) for A cos(2 pi f (t - t0) + theta); relative to t = 0 the
        // angle is theta - 2 pi f t0 (whole cycles dropped), and .four prints its negative
        let th = fs_libm::atan2(self.b.im[c], self.b.re[c]);
        let cyc = f * t0;
        let frac = cyc - cyc.floor();
        let mut d = -(th - 2.0 * std::f64::consts::PI * frac).to_degrees();
        while d > 180.0 {
            d -= 360.0;
        }
        while d <= -180.0 {
            d += 360.0;
        }
        d
    }
}

/// Resamples [t0, t1) to `n` points (sample i at t0 + i (t1 - t0) / n) and takes the bins.
fn spectrum(x: &[f64], y: &[f64], t0: f64, t1: f64, n: usize, win: Win, lobe: usize) -> Spec {
    let x1 = t0 + (t1 - t0) * ((n - 1) as f64 / n as f64);
    let r = fs_dsp::resample(x, y, n, t0, x1);
    let b = spectral::bins(&r, win);
    let used = vec![false; b.p.len()];
    Spec {
        b,
        df: 1.0 / (t1 - t0),
        lobe,
        used,
    }
}

/// The automatic FFT length: at least 4 points per raw point in the window, one per shortest
/// raw step (so a fast edge keeps its place), and room for `top_bin` plus its lobe; a power of
/// two in [MIN_POINTS, MAX_POINTS].
fn auto_points(x: &[f64], t0: f64, t1: f64, top_bin: usize, lobe: usize) -> usize {
    let (a, b) = (
        x.partition_point(|&v| v < t0),
        x.partition_point(|&v| v <= t1),
    );
    let m = b - a;
    let min_step = x[a.saturating_sub(1)..b.min(x.len() - 1) + 1]
        .windows(2)
        .map(|w| w[1] - w[0])
        .filter(|&d| d > 0.0)
        .fold(f64::INFINITY, |a, d| if d < a { d } else { a });
    let by_step = (t1 - t0) / min_step;
    let by_step = if by_step < MAX_POINTS as f64 {
        by_step.ceil() as usize
    } else {
        MAX_POINTS
    };
    let need = (4 * m)
        .max(by_step)
        .max(2 * (top_bin + lobe + 1))
        .max(MIN_POINTS);
    need.next_power_of_two().min(MAX_POINTS)
}

fn amp(p: f64) -> f64 {
    (2.0 * p).sqrt()
}

fn dbc(a: f64, r: f64) -> Option<f64> {
    db10((a / r) * (a / r))
}

/// The sine metrics of one signal.
fn sine(
    x: &[f64],
    y: &[f64],
    lo: f64,
    hi: f64,
    o: &DistortionOptions,
    s: &mut SignalDistortion,
    notes: &mut Vec<String>,
) {
    let cycles = match o.freq {
        Some(f) => Cycles::from_freq(lo, hi, f),
        None => Cycles::from_crossings(x, y, lo, hi, None, None),
    };
    let cycles = match cycles {
        Ok(c) => c,
        Err(e) => {
            let m = format!("no fundamental: {e}");
            notes.push(format!("{}: {m}", s.name));
            s.error = Some(m);
            return;
        }
    };
    if cycles.irregular() {
        let m = format!(
            "no fundamental: the crossing intervals vary by {:.1} % around the median {:e} s \
             (not a periodic signal, or ringing through the level): give --freq",
            100.0 * cycles.spread,
            cycles.period
        );
        notes.push(format!("{}: {m}", s.name));
        s.error = Some(m);
        return;
    }
    let Some(w) = cycles.window(None, None, o.cycles) else {
        let m = "no whole cycle in the window".to_string();
        notes.push(format!("{}: {m}", s.name));
        s.error = Some(m);
        return;
    };
    if let Some(c) = o.cycles {
        if w.n_cycles < c {
            notes.push(format!(
                "{}: only {} whole cycle(s) in the window, --cycles asked for {c}",
                s.name, w.n_cycles
            ));
        }
    }
    let regular = cycles.regular_from();
    if regular > 0 {
        notes.push(format!(
            "{}: the period changes: only cycles of {:e} s, from t = {:e} s on, are analysed",
            s.name, cycles.period, cycles.bounds[regular]
        ));
    }
    let nc = w.n_cycles;
    let win = o.window.unwrap_or(Win::Rect);
    let lobe = spectral::lobe(win);
    let n = o
        .points
        .unwrap_or_else(|| auto_points(x, w.t0, w.t1, o.harmonics * nc, lobe));
    // a start-up transient in the window spoils every figure: say so loudly
    if nc >= 2 {
        let tp = (w.t1 - w.t0) / nc as f64;
        let a = metrics(x, y, w.t0, w.t0 + tp).rms;
        let b = metrics(x, y, w.t1 - tp, w.t1).rms;
        if b > 0.0 && (a - b).abs() > TRANSIENT_REL * b {
            notes.push(format!(
                "{}: the cycle RMS changes by {:.3} % from the first to the last analysed cycle: \
                 the window holds a start-up transient (give --from after the settle time, see \
                 fastspice analyze settle, or fewer --cycles)",
                s.name,
                100.0 * (a - b).abs() / b
            ));
        }
    }
    if lobe > 0 && nc <= 2 * lobe {
        notes.push(format!(
            "{}: {nc} period(s) with the {} window: the fundamental's lobe overlaps DC (read more \
             cycles or use --window rect)",
            s.name,
            win.name()
        ));
    }
    let mut sp = spectrum(x, y, w.t0, w.t1, n, win, lobe);
    s.coherent = true;
    s.window = Some(win);
    s.t0 = Some(w.t0);
    s.t1 = Some(w.t1);
    s.periods = nc;
    s.points = n;
    s.df = Some(sp.df);
    s.dc = Some(sp.b.re[0] / sp.b.wsum);
    let f0 = nc as f64 * sp.df;
    sp.claim(0);
    let Some((p1, pk1)) = sp.claim(nc) else {
        let m = format!("the fundamental is at or above the Nyquist frequency of {n} points");
        notes.push(format!("{}: {m}", s.name));
        s.error = Some(m);
        return;
    };
    let a1 = amp(p1);
    let phase_ok = win == Win::Rect;
    s.fundamental = Some(Component {
        label: "H1".into(),
        freq: f0,
        amplitude: a1,
        dbc: Some(0.0),
        phase: phase_ok.then(|| sp.phase(nc, f0, w.t0)),
    });
    let total: f64 = sp.b.p.iter().sum();
    // p1 and total are mean squares: the fundamental's RMS against the signal's RMS
    if !crate::fundamental_resolved(p1.sqrt(), total.sqrt()) {
        let m = format!(
            "no fundamental: its RMS is at or below {:e} x the signal's RMS",
            crate::FUNDAMENTAL_FLOOR
        );
        notes.push(format!("{}: {m}", s.name));
        s.error = Some(m);
        return;
    }
    let mut ph = 0.0;
    let mut above = None;
    for k in 2..=o.harmonics {
        let c = k * nc;
        match sp.claim(c) {
            Some((p, _)) => {
                ph += p;
                let a = amp(p);
                s.harmonics.push(Component {
                    label: format!("H{k}"),
                    freq: k as f64 * f0,
                    amplitude: a,
                    dbc: dbc(a, a1),
                    phase: phase_ok.then(|| sp.phase(c, k as f64 * f0, w.t0)),
                });
            }
            None => {
                above = Some(k);
                break;
            }
        }
    }
    if let Some(k) = above {
        notes.push(format!(
            "{}: harmonics from order {k} are at or above the Nyquist frequency of {n} points: \
             {}, and THD+N, SINAD, SNR and SFDR are not reliable (raise --points)",
            s.name,
            if k > 2 {
                format!("THD holds orders 2..{} only", k - 1)
            } else {
                "no THD".into()
            }
        ));
    }
    // without a single harmonic there is no sum to give
    s.thd = (above != Some(2)).then(|| (ph / p1).sqrt());
    // band sums: everything outside the DC and fundamental lobes, and the harmonic lobes
    let half = sp.half();
    let (blo, bhi) = band_bins(o.band, sp.df, half);
    let fund_lo = nc.saturating_sub(lobe);
    let in_fund = |k: usize| k >= fund_lo && k <= nc + lobe;
    let (mut nd, mut noise, mut spur, mut spur_k) = (0.0, 0.0, 0.0, None);
    // the harmonic lobes: claimed after DC and the fundamental, so `used` marks them too
    let mut harm = vec![false; half + 1];
    for k in 2..=o.harmonics {
        let c = k * nc;
        if c + lobe >= half {
            break;
        }
        for v in harm
            .iter_mut()
            .take(c + lobe + 1)
            .skip(c.saturating_sub(lobe))
        {
            *v = true;
        }
    }
    for (k, (&p, &is_harm)) in sp.b.p.iter().zip(&harm).enumerate() {
        if k < blo || k > bhi || k <= lobe || in_fund(k) {
            continue;
        }
        nd += p;
        if !is_harm {
            noise += p;
        }
        if p > spur {
            spur = p;
            spur_k = Some(k);
        }
    }
    if blo > bhi {
        notes.push(format!(
            "{}: the band holds no bin (df = {:e} Hz): THD+N, SINAD, SNR and SFDR need a wider \
             --band or more cycles",
            s.name, sp.df
        ));
        return;
    }
    if nd > 0.0 {
        s.thd_n = Some((nd / p1).sqrt());
        s.sinad = db10(p1 / nd);
        s.enob = s.sinad.map(|d| (d - 1.76) / 6.02);
    } else {
        notes.push(format!(
            "{}: no noise or distortion above zero in the band: THD+N, SINAD and ENOB undefined",
            s.name
        ));
    }
    if noise > 0.0 {
        s.snr = db10(p1 / noise);
    } else {
        notes.push(format!(
            "{}: no noise above zero outside the harmonics: SNR undefined",
            s.name
        ));
    }
    match spur_k {
        Some(k) => {
            s.sfdr = db10(pk1 / spur);
            s.spur_freq = Some(k as f64 * sp.df);
            if spur > pk1 {
                notes.push(format!(
                    "{}: a spur at {:e} Hz is larger than the fundamental at {f0:e} Hz: the \
                     fundamental may be wrong (give --freq)",
                    s.name,
                    k as f64 * sp.df
                ));
            }
        }
        None => notes.push(format!(
            "{}: no spur above zero in the band: SFDR undefined",
            s.name
        )),
    }
}

/// The band as bin indices [lo, hi] (lo > hi: empty).
fn band_bins(band: Option<(f64, f64)>, df: f64, half: usize) -> (usize, usize) {
    match band {
        None => (0, half),
        Some((lo, hi)) => {
            let a = (lo / df).ceil();
            let b = (hi / df).floor();
            let a = if a < 0.0 { 0 } else { a as usize };
            let b = if b < 0.0 {
                return (1, 0);
            } else if b as usize > half {
                half
            } else {
                b as usize
            };
            (a, b)
        }
    }
}

/// The two-tone metrics of one signal.
fn two_tone(
    x: &[f64],
    y: &[f64],
    (lo, hi): (f64, f64),
    (fa, fb): (f64, f64),
    o: &DistortionOptions,
    s: &mut SignalDistortion,
    notes: &mut Vec<String>,
) {
    let (f1, f2) = if fa < fb { (fa, fb) } else { (fb, fa) };
    // coherent: whole periods of the common base
    let coherent = common_base(f1, f2).and_then(|(base, p, q)| {
        let c = Cycles::from_freq(lo, hi, base).ok()?;
        let w = c.window(None, None, o.cycles)?;
        Some((w, p as usize, q as usize))
    });
    let (t0, t1, nc, p, q) = match coherent {
        Some((w, p, q)) => (w.t0, w.t1, w.n_cycles, p, q),
        None => {
            notes.push(format!(
                "{}: no whole common period of {f1:e} and {f2:e} Hz fits the window: the whole \
                 window is read with a {} window (leakage limits the dynamic range)",
                s.name,
                o.window.unwrap_or(Win::Blackman).name()
            ));
            (lo, hi, 0, 0, 0)
        }
    };
    let coh = nc > 0;
    let win = o
        .window
        .unwrap_or(if coh { Win::Rect } else { Win::Blackman });
    let lobe = spectral::lobe(win) + usize::from(!coh);
    let df = 1.0 / (t1 - t0);
    let bin = |f: f64, a: i64, b: i64| -> Option<usize> {
        if coh {
            let k = (a * p as i64 + b * q as i64) * nc as i64;
            (k > 0).then_some(k as usize)
        } else {
            let k = (f / df).round();
            (k > 0.0).then_some(k as usize)
        }
    };
    let top = bin(2.0 * f2 + f1, 1, 2).unwrap_or(0);
    let n = o
        .points
        .unwrap_or_else(|| auto_points(x, t0, t1, top, lobe));
    let mut sp = spectrum(x, y, t0, t1, n, win, lobe);
    s.coherent = coh;
    s.window = Some(win);
    s.t0 = Some(t0);
    s.t1 = Some(t1);
    s.periods = nc;
    s.points = n;
    s.df = Some(df);
    s.dc = Some(sp.b.re[0] / sp.b.wsum);
    sp.claim(0);
    let phase_ok = coh && win == Win::Rect;
    let mut tone_p = vec![];
    for (label, f, a, b) in [("f1", f1, 1, 0), ("f2", f2, 0, 1)] {
        let got = bin(f, a, b).and_then(|c| {
            let ph = phase_ok.then(|| sp.phase(c, f, t0));
            sp.claim(c).map(|(pw, _)| (pw, ph))
        });
        let Some((pw, ph)) = got else {
            let m = format!("tone {label} = {f:e} Hz is not resolved below Nyquist ({n} points)");
            notes.push(format!("{}: {m}", s.name));
            s.error = Some(m);
            return;
        };
        tone_p.push(pw);
        s.tones.push(Component {
            label: label.into(),
            freq: f,
            amplitude: amp(pw),
            dbc: None,
            phase: ph,
        });
    }
    let pref = if tone_p[0] > tone_p[1] {
        tone_p[0]
    } else {
        tone_p[1]
    };
    let total: f64 = sp.b.p.iter().sum();
    let rms = total.sqrt();
    if !(crate::fundamental_resolved(tone_p[0].sqrt(), rms)
        && crate::fundamental_resolved(tone_p[1].sqrt(), rms))
    {
        let m = format!(
            "no two-tone signal: a tone's RMS is at or below {:e} x the signal's RMS",
            crate::FUNDAMENTAL_FLOOR
        );
        notes.push(format!("{}: {m}", s.name));
        s.error = Some(m);
        return;
    }
    let aref = amp(pref);
    for t in &mut s.tones {
        t.dbc = dbc(t.amplitude, aref);
    }
    let prods: [(usize, &str, i64, i64); 6] = [
        (2, "f2-f1", -1, 1),
        (2, "f1+f2", 1, 1),
        (3, "2f1-f2", 2, -1),
        (3, "2f2-f1", -1, 2),
        (3, "2f1+f2", 2, 1),
        (3, "2f2+f1", 1, 2),
    ];
    let mut sum = 0.0;
    let mut skipped = vec![];
    for (order, label, a, b) in prods {
        let f = a as f64 * f1 + b as f64 * f2;
        let Some(c) = bin(f, a, b) else {
            skipped.push(format!("{label} (at {f:e} Hz, not above DC)"));
            continue;
        };
        if c + lobe > sp.half() {
            skipped.push(format!("{label} (above Nyquist)"));
            continue;
        }
        if sp.used[c] {
            skipped.push(format!("{label} (on another component's bin)"));
            continue;
        }
        let ph = phase_ok.then(|| sp.phase(c, f, t0));
        let (pw, _) = sp.claim(c).unwrap_or((0.0, 0.0));
        sum += pw;
        let a_ = amp(pw);
        let d = dbc(a_, aref);
        let slot = if order == 2 { &mut s.imd2 } else { &mut s.imd3 };
        if let Some(d) = d {
            if slot.is_none_or(|v| d > v) {
                *slot = Some(d);
            }
        }
        s.products.push((
            order,
            Component {
                label: label.into(),
                freq: f,
                amplitude: a_,
                dbc: d,
                phase: ph,
            },
        ));
    }
    if !skipped.is_empty() {
        notes.push(format!(
            "{}: intermodulation products not measured: {}",
            s.name,
            skipped.join(", ")
        ));
    }
    if s.products.is_empty() {
        notes.push(format!(
            "{}: no intermodulation product measured: IMD undefined",
            s.name
        ));
    } else {
        s.imd = Some((sum / (tone_p[0] + tone_p[1])).sqrt());
    }
}

/// Runs the `distortion` analysis on every run of `set`. The options must have passed
/// [`DistortionOptions::validate`].
pub fn analyze(set: &RunSet, o: &DistortionOptions) -> DistortionReport {
    let mut runs = vec![];
    for run in &set.runs {
        let mut r = RunDistortion {
            step: run.step,
            label: run.label.clone(),
            signals: vec![],
            error: None,
            notices: vec![],
        };
        let win = check_axis(&run.x).and_then(|_| clip_window(&run.x, o.from, o.to));
        let (lo, hi) = match win {
            Ok(w) => w,
            Err(e) => {
                r.notices.push(format!("no result: {e}"));
                r.error = Some(e);
                runs.push(r);
                continue;
            }
        };
        for name in &o.signals {
            let Some(sig) = run.signal(name) else {
                let mut s = SignalDistortion::new(name, "");
                s.error = Some(format!("{name} is not in the run"));
                r.signals.push(s);
                continue;
            };
            let mut s = SignalDistortion::new(&sig.name, &sig.unit);
            if let Some(i) = first_non_finite(&sig.y) {
                let m = format!("not finite at point {i} (t = {:e})", run.x[i]);
                r.notices.push(format!("{}: no result: {m}", sig.name));
                s.error = Some(m);
                r.signals.push(s);
                continue;
            }
            match o.tones {
                Some(t) => two_tone(&run.x, &sig.y, (lo, hi), t, o, &mut s, &mut r.notices),
                None => sine(&run.x, &sig.y, lo, hi, o, &mut s, &mut r.notices),
            }
            r.signals.push(s);
        }
        runs.push(r);
    }
    DistortionReport {
        source: set.source.clone(),
        options: o.clone(),
        runs,
    }
}

fn comp_json(c: &Component) -> String {
    Obj::new()
        .str("label", &c.label)
        .num("freq", c.freq)
        .num("amplitude", c.amplitude)
        .opt("dbc", c.dbc)
        .opt("phase", c.phase)
        .finish()
}

fn opt_comp(c: &Option<Component>) -> String {
    c.as_ref().map_or_else(|| "null".into(), comp_json)
}

/// x as a percentage and in dB (amplitude ratio).
fn pct_db(v: f64) -> String {
    let d = db10(v * v).map_or("-inf dB".into(), |d| format!("{d:.3} dB"));
    format!("{v:e} ({:.6} %, {d})", 100.0 * v)
}

impl DistortionReport {
    /// Every run and signal was analysed (no null result).
    pub fn all_ok(&self) -> bool {
        !self.runs.is_empty() && self.runs.iter().all(RunDistortion::ok)
    }

    fn two_tone(&self) -> bool {
        self.options.tones.is_some()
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

    /// The JSON document (`fastspice-analysis-1`, kind `distortion`).
    pub fn json(&self) -> String {
        let o = &self.options;
        let pair = |p: Option<(f64, f64)>| {
            p.map_or_else(
                || "null".into(),
                |(a, b)| json::arr([json::num(a), json::num(b)]),
            )
        };
        let options = Obj::new()
            .raw("signals", json::arr(o.signals.iter().map(|s| json::str(s))))
            .str("mode", if self.two_tone() { "two-tone" } else { "sine" })
            .opt("freq", o.freq)
            .raw("tones", pair(o.tones))
            .int("harmonics", o.harmonics)
            .raw("cycles", o.cycles.map_or("null".into(), |n| n.to_string()))
            .opt("from", o.from)
            .opt("to", o.to)
            .opt_str("window", o.window.map(Win::name))
            .raw("points", o.points.map_or("null".into(), |n| n.to_string()))
            .raw("band", pair(o.band))
            .str("power", "sum_of_lobe_bins")
            .finish();
        let runs = self.runs.iter().map(|r| {
            let sigs = r.signals.iter().map(|s| {
                let mut b = Obj::new()
                    .str("name", &s.name)
                    .str("unit", &s.unit)
                    .str("status", if s.error.is_some() { "failed" } else { "ok" })
                    .opt_str("error", s.error.as_deref())
                    .bool("coherent", s.coherent)
                    .opt_str("window", s.window.map(Win::name))
                    .opt("t0", s.t0)
                    .opt("t1", s.t1)
                    .int("periods", s.periods)
                    .int("points", s.points)
                    .opt("df", s.df)
                    .opt("dc", s.dc);
                if self.two_tone() {
                    b = b
                        .raw("tones", json::arr(s.tones.iter().map(comp_json)))
                        .raw(
                            "products",
                            json::arr(s.products.iter().map(|(ord, c)| {
                                let j = comp_json(c);
                                format!("{{\"order\":{ord},{}", &j[1..])
                            })),
                        )
                        .opt("imd", s.imd)
                        .opt("imd_db", s.imd.and_then(|v| db10(v * v)))
                        .opt("imd2_dbc", s.imd2)
                        .opt("imd3_dbc", s.imd3);
                } else {
                    b = b
                        .raw("fundamental", opt_comp(&s.fundamental))
                        .raw("harmonics", json::arr(s.harmonics.iter().map(comp_json)))
                        .opt("thd", s.thd)
                        .opt("thd_db", s.thd.and_then(|v| db10(v * v)))
                        .opt("thd_n", s.thd_n)
                        .opt("thd_n_db", s.thd_n.and_then(|v| db10(v * v)))
                        .opt("sinad_db", s.sinad)
                        .opt("snr_db", s.snr)
                        .opt("sfdr_db", s.sfdr)
                        .opt("spur_freq", s.spur_freq)
                        .opt("enob", s.enob);
                }
                b.finish()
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
        let worst = |f: fn(&SignalDistortion) -> Option<f64>| {
            self.runs
                .iter()
                .flat_map(|r| r.signals.iter())
                .filter_map(f)
                .reduce(|a, b| if b > a { b } else { a })
        };
        let summary = Obj::new()
            .int("runs", self.runs.len())
            .int("ok_runs", self.runs.iter().filter(|r| r.ok()).count())
            .bool("all_ok", self.all_ok());
        let summary = if self.two_tone() {
            summary.opt("max_imd", worst(|s| s.imd))
        } else {
            summary
                .opt("max_thd", worst(|s| s.thd))
                .opt("max_thd_n", worst(|s| s.thd_n))
        };
        Obj::new()
            .str("format", crate::FORMAT)
            .str("kind", "distortion")
            .str("source", &self.source)
            .raw("options", options)
            .raw("runs", json::arr(runs))
            .raw("summary", summary.finish())
            .finish()
    }

    /// `.meas`-style text lines: per run (under a `.step` header when stepped) and signal the
    /// fundamental, the harmonics and `thd(NAME)=...`, `sinad(NAME)=...`, ... (two tones: the
    /// tones, the products and `imd(NAME)=...`).
    pub fn meas_lines(&self) -> String {
        let mut out = String::new();
        let multi = self.runs.len() > 1;
        let line = |out: &mut String, k: &str, n: &str, v: Option<String>| {
            let _ = writeln!(
                out,
                "{k}({n}){}",
                v.map_or(": null".into(), |v| format!("={v}"))
            );
        };
        for r in &self.runs {
            if multi {
                let _ = match &r.label {
                    Some(l) => writeln!(out, ".step {l}"),
                    None => writeln!(out, ".step run {}", r.step),
                };
            }
            if let Some(e) = &r.error {
                let _ = writeln!(out, "distortion: FAILED: {e}");
                continue;
            }
            for s in &r.signals {
                let n = &s.name;
                if let (Some(t0), Some(t1), Some(w)) = (s.t0, s.t1, s.window) {
                    let _ = writeln!(
                        out,
                        "window({n}) [{t0:e}, {t1:e}] {} period(s), {}, {} points{}",
                        s.periods,
                        w.name(),
                        s.points,
                        if s.coherent {
                            ""
                        } else {
                            " (not whole periods)"
                        }
                    );
                }
                if let Some(e) = &s.error {
                    let _ = writeln!(out, "distortion({n}): FAILED: {e}");
                    continue;
                }
                if let Some(dc) = s.dc {
                    let _ = writeln!(out, "dc({n})={dc:e}");
                }
                let comp = |out: &mut String, c: &Component| {
                    let _ = write!(
                        out,
                        "  {:<7} {:e} Hz  amplitude={:e}",
                        c.label, c.freq, c.amplitude
                    );
                    if let Some(d) = c.dbc {
                        let _ = write!(out, "  {d:.3} dBc");
                    }
                    if let Some(p) = c.phase {
                        let _ = write!(out, "  phase={p:.3} deg");
                    }
                    out.push('\n');
                };
                if self.two_tone() {
                    for c in &s.tones {
                        comp(&mut out, c);
                    }
                    for (_, c) in &s.products {
                        comp(&mut out, c);
                    }
                    line(&mut out, "imd", n, s.imd.map(pct_db));
                    line(&mut out, "imd2", n, s.imd2.map(|d| format!("{d:.3} dBc")));
                    line(&mut out, "imd3", n, s.imd3.map(|d| format!("{d:.3} dBc")));
                } else {
                    if let Some(c) = &s.fundamental {
                        comp(&mut out, c);
                    }
                    for c in &s.harmonics {
                        comp(&mut out, c);
                    }
                    line(&mut out, "thd", n, s.thd.map(pct_db));
                    line(&mut out, "thd_n", n, s.thd_n.map(pct_db));
                    line(&mut out, "sinad", n, s.sinad.map(|d| format!("{d:.3} dB")));
                    line(&mut out, "snr", n, s.snr.map(|d| format!("{d:.3} dB")));
                    line(
                        &mut out,
                        "sfdr",
                        n,
                        s.sfdr.map(|d| {
                            format!(
                                "{d:.3} dB (spur at {:e} Hz)",
                                s.spur_freq.unwrap_or(f64::NAN)
                            )
                        }),
                    );
                    line(&mut out, "enob", n, s.enob.map(|d| format!("{d:.3} bits")));
                }
            }
        }
        out
    }
}

#[cfg(test)]
#[path = "distortion_tests.rs"]
mod tests;

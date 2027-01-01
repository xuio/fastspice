//! Emulated CISPR 16-1-1 EMI receiver (port of the web view's receiver in
//! web/playground/src/viewer/fft.ts).
//!
//! Method: the analysed window is treated as ONE PERIOD of a periodic signal (a real receiver
//! dwells far longer than a simulated millisecond), prepared by [`crate::record`]; one FFT gives
//! its line spectrum c_k at k/T. For each tuned frequency fc the lines within +-2.5 RBW are
//! weighted by the Gaussian filter H(f - fc) and a small inverse FFT gives the IF envelope over
//! one period, env(t) = 2 |sum c_k H(f_k - fc) e^(j 2 pi f_k t)|, so a sine of amplitude A reads A
//! on every detector. PEAK = max env, AVG = mean env, QP = the charge/discharge detector run to
//! its periodic steady state (bisection on the start value), then the critically damped meter
//! (1 / (1 + s tm)^2, applied exactly in the frequency domain), reading = its maximum.
//! [`QpModel::Diode`] and [`Receiver::read_averages`]: the detectors of [`crate::detect`].
//!
//! The average of a window that nobody calls a whole period comes from the window alone
//! ([`crate::alone`]).

use crate::alone::{Alone, END, Span};
use crate::detect::{Averages, DiodeQp};
use crate::fft::{fft_in_place, next_pow2};
use crate::rare::{Rare, Rest};
pub use crate::record::{Record, periodic_record};
use crate::swell::{self, DOUBT, HINT};
use std::f64::consts::{LN_2, PI};

/// A CISPR 16-1-1 receiver band.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Band {
    pub id: char,
    pub f0: f64,
    pub f1: f64,
    /// 6 dB bandwidth (Hz).
    pub rbw: f64,
    /// Scan step (Hz), RBW / 2 by default.
    pub step: f64,
    /// QP charge, discharge and meter time constants (s).
    pub tc: f64,
    pub td: f64,
    pub tm: f64,
}

/// Band A, 9-150 kHz: 200 Hz RBW, QP 45 ms / 500 ms / 160 ms.
pub const BAND_A: Band = Band {
    id: 'A',
    f0: 9e3,
    f1: 150e3,
    rbw: 200.0,
    step: 100.0,
    tc: 45e-3,
    td: 500e-3,
    tm: 160e-3,
};
/// Band B, 0.15-30 MHz: 9 kHz RBW, QP 1 ms / 160 ms / 160 ms.
pub const BAND_B: Band = Band {
    id: 'B',
    f0: 150e3,
    f1: 30e6,
    rbw: 9e3,
    step: 4.5e3,
    tc: 1e-3,
    td: 160e-3,
    tm: 160e-3,
};
/// Band C, 30-300 MHz: 120 kHz RBW, QP 1 ms / 550 ms / 100 ms.
pub const BAND_C: Band = Band {
    id: 'C',
    f0: 30e6,
    f1: 300e6,
    rbw: 120e3,
    step: 60e3,
    tc: 1e-3,
    td: 550e-3,
    tm: 100e-3,
};
/// Band D, 0.3-1 GHz: 120 kHz RBW, QP 1 ms / 550 ms / 100 ms.
pub const BAND_D: Band = Band {
    id: 'D',
    f0: 300e6,
    f1: 1e9,
    rbw: 120e3,
    step: 60e3,
    tc: 1e-3,
    td: 550e-3,
    tm: 100e-3,
};

/// Band E, here 1-6 GHz: 1 MHz IMPULSE bandwidth (the other bands: 6 dB bandwidth), so the 6 dB
/// bandwidth of the Gaussian filter is 1 MHz / (sqrt(pi / ln 2) / 2). No quasi-peak detector.
/// The meter time constant is that of the average detectors.
pub const BAND_E: Band = Band {
    id: 'E',
    f0: 1e9,
    f1: 6e9,
    rbw: 939_437.278_699_651_3,
    step: 500e3,
    tc: 0.0,
    td: 0.0,
    tm: crate::standards::cispr16_1_1::METER_E,
};

/// How the quasi-peak detector charges. Both follow the time constants of CISPR 16-1-1 and read
/// the same for a steady tone; they differ for slow pulses.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum QpModel {
    /// Towards the envelope with one exponential (the receiver of `fastspice emi` up to version
    /// 1.1.0): in band B pulses of 10 Hz and slower read 1 to 3 dB too low.
    Exponential,
    /// Through a diode at the crests of the IF sine ([`crate::detect::DiodeQp`]): meets the pulse
    /// response of the standard in all bands.
    #[default]
    Diode,
    /// None: the peak stands in the place of the quasi-peak, for limits of the peak.
    Peak,
}

impl Band {
    /// Whether the band has a quasi-peak detector.
    pub fn has_qp(&self) -> bool {
        self.tc > 0.0
    }
    /// The band by its letter (A-D, case-insensitive).
    pub fn by_id(c: char) -> Option<Band> {
        match c.to_ascii_uppercase() {
            'A' => Some(BAND_A),
            'B' => Some(BAND_B),
            'C' => Some(BAND_C),
            'D' => Some(BAND_D),
            _ => None,
        }
    }
    /// The band is usable when the window spans at least 5 / RBW.
    pub fn fits(&self, period: f64) -> bool {
        period >= 5.0 / self.rbw
    }
    /// Highest frequency the record must carry: band top + 2.5 RBW (the filter span).
    pub fn fmax(&self) -> f64 {
        self.f1 + 2.5 * self.rbw
    }
}

/// Default cap on the record length (points): 2^21, as the web view.
pub const MAX_RECORD: usize = 1 << 21;

/// Detector readings at one tuned frequency, as sine-peak amplitudes (qp is NaN when not asked for).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Reading {
    pub freq: f64,
    pub pk: f64,
    pub av: f64,
    pub qp: f64,
    /// Not below [`Range::slow`]; 0 when the receiver does not look for slow beats.
    pub reach: f64,
}

/// What the window says about the average at one frequency beside the reading itself, as sine-peak
/// amplitudes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Range {
    /// The average is not below this, whatever repeats: 0 when nothing is known.
    pub least: f64,
    /// The average can be this high.
    pub most: f64,
    /// The average can be this high when the window is a part of a slow beat ([`crate::swell`]), of
    /// up to [`DOUBT`] and of up to [`HINT`] windows; 0 when nobody looked.
    pub slow: [f64; 2],
}

/// QP detector over one period starting at v0; writes v (if given) and returns the end value.
fn qp_period(env: &[f64], v0: f64, kc: f64, ec: f64, ed: f64, mut v: Option<&mut [f64]>) -> f64 {
    let mut x = v0;
    for (m, &e) in env.iter().enumerate() {
        let inf = e * kc;
        x = if e > x { inf + (x - inf) * ec } else { x * ed };
        if let Some(v) = v.as_deref_mut() {
            v[m] = x;
        }
    }
    x
}

/// The bisection of [`qp_reading`] for the periodic start value on [0, hi]: F(v0) - v0 is >= 0
/// at 0 and <= 0 at max(env). Returns the final (lo, hi).
pub(crate) fn qp_bisect(env: &[f64], kc: f64, ec: f64, ed: f64, mut hi: f64) -> (f64, f64) {
    let mut lo = 0.0;
    let mut it = 0;
    while it < 40 && hi - lo > hi * 1e-9 {
        let mid = 0.5 * (lo + hi);
        if qp_period(env, mid, kc, ec, ed, None) > mid {
            lo = mid;
        } else {
            hi = mid;
        }
        it += 1;
    }
    (lo, hi)
}

/// Envelopes whose QP bisections run side by side in [`qp_bisect_lanes`].
pub(crate) const QP_LANES: usize = 8;

/// [`qp_bisect`] for QP_LANES envelopes of one length at once: `env_il` holds them
/// interleaved (sample m of lane l at m * QP_LANES + l), `hi0` their maxima. Every lane runs
/// exactly the serial bisection (same midpoints, same recurrence, same stopping test; a lane
/// that has stopped is carried along and ignored), so each (lo, hi) is bit-identical to
/// `qp_bisect` on that envelope; the lanes only hide the serial recurrence's latency (one pass
/// over the interleaved envelopes serves all of them, and the lanes vectorise). A lane with
/// hi0 <= 0 never starts, as in the serial loop.
pub(crate) fn qp_bisect_lanes(
    env_il: &[f64],
    kc: f64,
    ec: f64,
    ed: f64,
    hi0: [f64; QP_LANES],
) -> ([f64; QP_LANES], [f64; QP_LANES]) {
    const L: usize = QP_LANES;
    let mut lo = [0.0f64; L];
    let mut hi = hi0;
    let mut it = [0u32; L];
    loop {
        let mut mid = [0.0f64; L];
        let mut act = [false; L];
        for l in 0..L {
            act[l] = it[l] < 40 && hi[l] - lo[l] > hi[l] * 1e-9;
            mid[l] = if act[l] { 0.5 * (lo[l] + hi[l]) } else { lo[l] };
        }
        if !act.contains(&true) {
            return (lo, hi);
        }
        let mut x = mid;
        for row in env_il.chunks_exact(L) {
            for l in 0..L {
                let e = row[l];
                let inf = e * kc;
                let charge = (inf + (x[l] - inf) * ec).to_bits();
                let discharge = (x[l] * ed).to_bits();
                // bitwise select (no branch, so the lanes vectorise): charge where e > x
                let m = 0u64.wrapping_sub(u64::from(e > x[l]));
                x[l] = f64::from_bits((charge & m) | (discharge & !m));
            }
        }
        for l in 0..L {
            if act[l] {
                if x[l] > mid[l] {
                    lo[l] = mid[l];
                } else {
                    hi[l] = mid[l];
                }
                it[l] += 1;
            }
        }
    }
}

/// QP detector constants of one envelope length, period and band (pure functions of them).
struct QpConst {
    kc: f64,
    ec: f64,
    ed: f64,
    meter: Meter,
}

/// The critically damped meter 1 / (1 + s tm)^2 on one period of `mm` samples.
pub(crate) struct Meter {
    mm: usize,
    /// Its response at line k of the FFT (re, im).
    hr: Vec<f64>,
    hi: Vec<f64>,
}

impl Meter {
    pub(crate) fn new(mm: usize, period: f64, tm: f64) -> Meter {
        let mut hr = vec![0.0; mm];
        let mut hi = vec![0.0; mm];
        for k in 0..mm {
            let kk = if k <= mm / 2 {
                k as f64
            } else {
                k as f64 - mm as f64
            };
            let w = (2.0 * PI * kk) / period;
            let dr = 1.0 - w * w * tm * tm;
            let di = 2.0 * w * tm;
            let den = dr * dr + di * di;
            hr[k] = dr / den;
            hi[k] = -di / den;
        }
        Meter { mm, hr, hi }
    }

    /// The highest indication in periodic steady state (exactly, in the frequency domain) for
    /// the input `v`, which is overwritten; `vi`: scratch of the same length.
    pub(crate) fn max(&self, v: &mut [f64], vi: &mut [f64]) -> f64 {
        let mm = self.mm;
        vi.fill(0.0);
        fft_in_place(v, vi);
        for k in 0..mm {
            let (hr, hi2) = (self.hr[k], self.hi[k]);
            let re = v[k] * hr - vi[k] * hi2;
            vi[k] = v[k] * hi2 + vi[k] * hr;
            v[k] = re;
        }
        // inverse FFT via conjugation
        for x in vi.iter_mut() {
            *x = -*x;
        }
        fft_in_place(v, vi);
        let mut mx = 0.0;
        for &x in v.iter() {
            let y = x / mm as f64;
            if y > mx {
                mx = y;
            }
        }
        mx
    }
}

impl QpConst {
    fn new(mm: usize, period: f64, b: &Band) -> QpConst {
        let h = period / mm as f64;
        let tau = 1.0 / (1.0 / b.tc + 1.0 / b.td);
        let kc = tau / b.tc; // charge target fraction (= CW steady state)
        let ec = fs_libm::exp(-h / tau);
        let ed = fs_libm::exp(-h / b.td);
        QpConst {
            kc,
            ec,
            ed,
            meter: Meter::new(mm, period, b.tm),
        }
    }

    /// The reading from the bisection's (lo, hi): the QP trajectory from their midpoint, then the
    /// critically damped meter in periodic steady state (exactly, in the frequency domain); its
    /// maximum. `v`, `vi`: scratch of the envelope's length.
    fn finish(&self, env: &[f64], lo: f64, hi: f64, v: &mut [f64], vi: &mut [f64]) -> f64 {
        qp_period(env, 0.5 * (lo + hi), self.kc, self.ec, self.ed, Some(v));
        self.meter.max(v, vi) / self.kc
    }
}

/// Largest value of env (0 when all are <= 0), the QP bisection's upper bound.
fn env_max(env: &[f64]) -> f64 {
    let mut hi = 0.0;
    for &e in env {
        if e > hi {
            hi = e;
        }
    }
    hi
}

/// Periodic steady-state QP reading of one envelope period (normalised: a constant env reads env).
pub fn qp_reading(env: &[f64], period: f64, b: &Band) -> f64 {
    let mm = env.len();
    let c = QpConst::new(mm, period, b);
    let hi = env_max(env);
    if hi <= 0.0 {
        return 0.0;
    }
    let (lo, hi) = qp_bisect(env, c.kc, c.ec, c.ed, hi);
    c.finish(env, lo, hi, &mut vec![0.0; mm], &mut vec![0.0; mm])
}

/// Per-thread working memory of a [`Receiver`] (envelope FFT, QP lanes, meter).
struct Scratch {
    ar: Vec<f64>,
    ai: Vec<f64>,
    /// QP_LANES envelopes, one after the other.
    envs: Vec<f64>,
    /// The same, interleaved for [`qp_bisect_lanes`].
    env_il: Vec<f64>,
    v: Vec<f64>,
    vi: Vec<f64>,
    /// For the window alone.
    alone: [Vec<f64>; 3],
}

impl Scratch {
    fn new(mm: usize, alone: usize) -> Scratch {
        Scratch {
            alone: std::array::from_fn(|_| vec![0.0; alone]),
            ar: vec![0.0; mm],
            ai: vec![0.0; mm],
            envs: vec![0.0; mm * QP_LANES],
            env_il: vec![0.0; mm * QP_LANES],
            v: vec![0.0; mm],
            vi: vec![0.0; mm],
        }
    }
}

/// A receiver prepared on one periodic record: tune it to any frequency inside its band.
pub struct Receiver {
    pub band: Band,
    /// Line spacing of the record (1 / period).
    pub df: f64,
    gain: f64,
    lines: Lines,
    /// Envelope FFT length.
    mm: usize,
    qp: QpConst,
    diode: Option<DiodeQp>,
    /// The peak is read in the place of the quasi-peak ([`QpModel::Peak`]).
    peak: bool,
    /// The window without the joint of its ends; the average is read from it unless `repeats`.
    alone: Option<Alone>,
    /// The record holds so many whole periods; its values, to make `alone` when it is needed.
    repeats: Option<(usize, Vec<f64>)>,
    /// Nobody gave the period: the part of the envelope that is looked at for a slow beat.
    beats: Option<std::ops::Range<usize>>,
    /// The window holds one event that comes less often.
    rare: Option<Rare>,
    scratch: Scratch,
}

/// The lines of a record and the filter that is held over them.
pub(crate) struct Lines {
    n: usize,
    df: f64,
    re: Vec<f64>,
    im: Vec<f64>,
    ga: f64,
    span: f64,
    /// Envelope FFT length.
    pub(crate) mm: usize,
}

impl Lines {
    /// `None` as in [`Receiver::new`].
    pub(crate) fn new(mut re: Vec<f64>, period: f64, b: &Band) -> Option<Lines> {
        let n = re.len();
        let df = 1.0 / period;
        if !n.is_power_of_two() || ((n / 2) as f64) * df < b.f1 + 2.5 * b.rbw {
            return None;
        }
        let half = b.rbw / 2.0;
        let ga = LN_2 / (half * half); // |H| = exp(-ga df^2), 0.5 at +-RBW/2
        let span = 2.5 * b.rbw;
        let nb = ((2.0 * span) / df).ceil() + 1.0;
        let mm = next_pow2(2.0 * nb, 64, 1 << 20).max(64);
        if nb > mm as f64 {
            // the lines of the filter do not fit: part of it would be cut off without a word
            return None;
        }
        let mut im = vec![0.0; n];
        fft_in_place(&mut re, &mut im);
        Some(Lines {
            n,
            df,
            re,
            im,
            ga,
            span,
            mm,
        })
    }

    /// The filter `d` Hz beside its middle; 0 where it ends.
    pub(crate) fn filter(&self, d: f64) -> f64 {
        if d.abs() > self.span {
            0.0
        } else {
            fs_libm::exp(-self.ga * d * d)
        }
    }

    /// The IF envelope at fc into `env` (length mm) of the lines that `take` picks by their
    /// number; returns its (max, sum).
    pub(crate) fn envelope(
        &self,
        fc: f64,
        take: impl Fn(usize) -> bool,
        ar: &mut [f64],
        ai: &mut [f64],
        env: &mut [f64],
    ) -> (f64, f64) {
        let n = self.n;
        let df = self.df;
        let klo = {
            let k = ((fc - self.span) / df).ceil();
            if k > 1.0 { k as i64 } else { 1 }
        };
        let khi = {
            let k = ((fc + self.span) / df).floor();
            let top = (n / 2) as i64 - 1;
            if k < top as f64 { k as i64 } else { top }
        };
        ar.fill(0.0);
        ai.fill(0.0);
        let mm = self.mm;
        let mut k = klo;
        while k <= khi {
            let ku = k as usize;
            let d = k as f64 * df - fc;
            let g = (2.0 / n as f64) * fs_libm::exp(-self.ga * d * d);
            let o = (k - klo) as usize;
            if o < mm && take(ku) {
                // conjugated so that the forward FFT acts as the inverse transform
                ar[o] = self.re[ku] * g;
                ai[o] = -self.im[ku] * g;
            }
            k += 1;
        }
        fft_in_place(ar, ai);
        let mut mx = 0.0;
        let mut sum = 0.0;
        for m in 0..mm {
            let e = fs_libm::hypot(ar[m], ai[m]);
            env[m] = e;
            sum += e;
            if e > mx {
                mx = e;
            }
        }
        (mx, sum)
    }
}

impl Receiver {
    /// Receiver on one periodic record for band `b`: the record's FFT is taken once, each `read`
    /// filters it with the Gaussian RBW around fc and runs the detectors on the envelope. `None`
    /// when the record's Nyquist frequency is below the band's top + 2.5 RBW, or when the window
    /// is so long that the filter spans more than 2^20 lines.
    pub fn new(rec: &Record, b: Band) -> Option<Receiver> {
        let lines = Lines::new(rec.sig.clone(), rec.period, &b)?;
        let mm = lines.mm;
        Some(Receiver {
            band: b,
            df: lines.df,
            gain: rec.gain,
            lines,
            mm,
            qp: QpConst::new(mm, rec.period, &b),
            diode: None,
            peak: false,
            alone: None,
            repeats: None,
            beats: None,
            rare: None,
            scratch: Scratch::new(mm, 0),
        })
    }

    /// Nobody says that `rec`, the faded window this receiver was made with, is a whole period:
    /// its average is read from the window alone.
    pub fn alone(mut self, rec: &Record) -> Receiver {
        let fade = Record::fade(rec.period);
        self.alone = Alone::new(&rec.sig, rec.period, fade, &self.band);
        self.scratch = self.scratch();
        self.beats = Some(swell::inner(self.mm, rec.period, fade, self.band.rbw));
        self
    }

    /// The period was found in the signal, nobody gave it: lines with a slow beat are looked for
    /// too.
    pub fn found_period(mut self) -> Receiver {
        self.beats = Some(swell::inner(self.mm, 1.0 / self.df, 0.0, self.band.rbw));
        self
    }

    /// The record `rec` this receiver was made with holds `n` whole periods, as somebody says.
    /// The readings are those of the ring; [`Receiver::range`] looks at whether it is true.
    pub fn repeats(mut self, rec: Record, n: usize) -> Receiver {
        self.repeats = Some((n.max(1), rec.sig));
        self
    }

    /// What the window holds comes every `t` s only; made with a faded record. `None`: the
    /// window is shorter than [`crate::rare::shortest`], or not shorter than `t`.
    pub fn every(mut self, t: f64) -> Option<Receiver> {
        self.rare = Some(Rare::new(self.mm, 1.0 / self.df, t, &self.band)?);
        Some(self)
    }

    /// From now on nothing at all between the events, or what the window shows.
    pub fn silent(&mut self, silent: bool) {
        if let Some(r) = &mut self.rare {
            r.silent = silent;
        }
    }

    /// What the window shows beside its event; `None` without [`Receiver::every`].
    pub fn rest(&mut self, fc: f64) -> Option<Rest> {
        let (r, s) = (self.rare.as_ref()?, &mut self.scratch);
        let env = &mut s.envs[..self.mm];
        (self.lines).envelope(fc, |_| true, &mut s.ar, &mut s.ai, env);
        Some(r.rest(env))
    }

    fn scratch(&self) -> Scratch {
        Scratch::new(self.mm, self.alone.as_ref().map_or(0, |a| a.lines.mm))
    }

    /// The same receiver with this quasi-peak model.
    pub fn with_qp(mut self, model: QpModel) -> Receiver {
        let period = 1.0 / self.df;
        self.diode = (model == QpModel::Diode && self.band.has_qp())
            .then(|| DiodeQp::new(self.mm, period, &self.band));
        self.peak = model == QpModel::Peak;
        self
    }

    /// The two average detectors with a meter at the tuned frequency fc, as sine-peak
    /// amplitudes.
    pub fn read_averages(&mut self, fc: f64) -> Averages {
        let mm = self.mm;
        let mut s = std::mem::replace(&mut self.scratch, Scratch::new(0, 0));
        (self.lines).envelope(fc, |_| true, &mut s.ar, &mut s.ai, &mut s.envs[..mm]);
        let a = Averages::read(&s.envs[..mm], 1.0 / self.df, &self.band);
        self.scratch = s;
        Averages {
            cav: a.cav / self.gain,
            rav: a.rav / self.gain,
        }
    }

    /// The average at fc: of the window alone, or of the ring with the sum `sum`.
    fn average(&self, fc: f64, sum: f64, alone: &mut [Vec<f64>; 3]) -> f64 {
        match &self.alone {
            Some(a) if self.repeats.is_none() => a.average(fc, alone),
            _ => sum / self.mm as f64 / self.gain,
        }
    }

    fn reach(&self, env: &[f64]) -> f64 {
        (self.beats.as_ref()).map_or(0.0, |part| swell::reach(&env[part.clone()], self.mm))
    }

    /// The peak alone.
    fn peak(&mut self, fc: f64) -> f64 {
        let (mm, s) = (self.mm, &mut self.scratch);
        let env = &mut s.envs[..mm];
        (self.lines.envelope(fc, |_| true, &mut s.ar, &mut s.ai, env)).0
    }

    /// How low and how high the average at fc can be when the signal goes on outside the window
    /// as it is inside. `None` for a receiver that knows only the ring.
    ///
    /// * Nobody says what repeats: any part of the window of at least half its length may be what
    ///   repeats ([`Alone::span`]).
    /// * The window holds n periods, n >= 2: then all lines are multiples of n. The others are no
    ///   part of what repeats; the average is at most that of the multiples plus the highest value
    ///   of the others, taken away from the joint. Without such lines this is the reading.
    /// * One period: nothing in the window can tell. What the joint of the ends takes away is the
    ///   smaller of two readings that it does not touch: the ring without its ends (more than the
    ///   average for a burst in the middle) and the window alone (more for what crosses the joint).
    pub fn range(&mut self, fc: f64) -> Option<Range> {
        if let Some(r) = &self.rare {
            let s = &mut self.scratch;
            let env = &mut s.envs[..self.mm];
            (self.lines).envelope(fc, |_| true, &mut s.ar, &mut s.ai, env);
            return Some(r.range(env));
        }
        if let (None, Some((_, sig))) = (&self.alone, &self.repeats) {
            self.alone = Some(Alone::new(sig, 1.0 / self.df, 0.0, &self.band)?);
            self.scratch = self.scratch();
        }
        let a = self.alone.as_ref()?;
        let s = &mut self.scratch;
        let mut slow = [0.0; 2];
        if let Some(part) = &self.beats {
            let env = &mut s.envs[..self.mm];
            (self.lines).envelope(fc, |_| true, &mut s.ar, &mut s.ai, env);
            slow = swell::highest(&env[part.clone()], self.mm, [DOUBT, HINT]);
        }
        let Span { mean, least, most } = a.span(fc, &mut s.alone);
        let Some((n, _)) = &self.repeats else {
            return Some(Range {
                least: 0.0,
                most,
                slow,
            });
        };
        let mm = self.mm;
        let env = &mut s.envs[..mm];
        // away from the joint
        let end = (END / self.band.rbw * self.df * mm as f64).ceil() as usize;
        let inner = end..mm + 1 - end;
        if *n == 1 {
            (self.lines).envelope(fc, |_| true, &mut s.ar, &mut s.ai, env);
            let of = &env[inner];
            let inner = of.iter().sum::<f64>() / of.len() as f64;
            let most = if inner < mean { inner } else { mean };
            return Some(Range {
                least: 0.0,
                most,
                slow,
            });
        }
        (self.lines).envelope(fc, |k| k % n != 0, &mut s.ar, &mut s.ai, env);
        let others = (env[inner].iter()).fold(0.0, |m: f64, e| if *e > m { *e } else { m });
        let (_, sum) = (self.lines).envelope(fc, |k| k % n == 0, &mut s.ar, &mut s.ai, env);
        let bound = sum / mm as f64 + others;
        Some(Range {
            least,
            most: if bound < most { bound } else { most },
            slow,
        })
    }

    /// Detector readings at the tuned frequency fc (QP only `with_qp`, else NaN).
    pub fn read(&mut self, fc: f64, with_qp: bool) -> Reading {
        let with_qp = with_qp && self.band.has_qp() && !self.peak;
        let mm = self.mm;
        let mut s = std::mem::replace(&mut self.scratch, Scratch::new(0, 0));
        let env = &mut s.envs[..mm];
        let (mx, sum) = (self.lines).envelope(fc, |_| true, &mut s.ar, &mut s.ai, env);
        if let Some(r) = &self.rare {
            let mut x = r.read(fc, env, mx, with_qp);
            x.qp = if self.peak { mx } else { x.qp };
            self.scratch = s;
            return x;
        }
        let qp = if with_qp {
            let hi = env_max(env);
            if hi <= 0.0 {
                0.0
            } else if let Some(d) = &self.diode {
                d.read(env, hi, &mut s.v, &mut s.vi)
            } else {
                let (lo, hi) = qp_bisect(env, self.qp.kc, self.qp.ec, self.qp.ed, hi);
                self.qp.finish(env, lo, hi, &mut s.v, &mut s.vi)
            }
        } else if self.peak {
            mx
        } else {
            f64::NAN
        };
        let av = self.average(fc, sum, &mut s.alone);
        let reach = self.reach(&s.envs[..mm]);
        self.scratch = s;
        Reading {
            freq: fc,
            pk: mx,
            av,
            qp,
            reach,
        }
    }

    /// Readings at `freqs`, with the QP bisections of QP_LANES frequencies run side by side;
    /// each reading is bit-identical to [`Receiver::read`].
    fn read_block(&self, freqs: &[f64], with_qp: bool, s: &mut Scratch) -> Vec<Reading> {
        let with_qp = with_qp && self.band.has_qp() && !self.peak;
        let mm = self.mm;
        let mut out = Vec::with_capacity(freqs.len());
        for fs in freqs.chunks(QP_LANES) {
            let base = out.len();
            let mut hi0 = [0.0f64; QP_LANES];
            for (l, &fc) in fs.iter().enumerate() {
                let env = &mut s.envs[l * mm..(l + 1) * mm];
                let (mx, sum) = (self.lines).envelope(fc, |_| true, &mut s.ar, &mut s.ai, env);
                if let Some(r) = &self.rare {
                    out.push(r.read(fc, env, mx, with_qp));
                    continue;
                }
                hi0[l] = env_max(env);
                out.push(Reading {
                    freq: fc,
                    pk: mx,
                    av: self.average(fc, sum, &mut s.alone),
                    qp: f64::NAN,
                    reach: self.reach(&s.envs[l * mm..(l + 1) * mm]),
                });
            }
            if !with_qp || self.rare.is_some() {
                continue;
            }
            if let Some(d) = &self.diode {
                for l in 0..fs.len() {
                    out[base + l].qp = if hi0[l] <= 0.0 {
                        0.0
                    } else {
                        let env = &s.envs[l * mm..(l + 1) * mm];
                        d.read(env, hi0[l], &mut s.v, &mut s.vi)
                    };
                }
                continue;
            }
            // unused lanes: zero envelopes (hi0 = 0: they never start)
            s.envs[fs.len() * mm..].fill(0.0);
            for m in 0..mm {
                for l in 0..QP_LANES {
                    s.env_il[m * QP_LANES + l] = s.envs[l * mm + m];
                }
            }
            let (lo, hi) = qp_bisect_lanes(&s.env_il, self.qp.kc, self.qp.ec, self.qp.ed, hi0);
            for l in 0..fs.len() {
                out[base + l].qp = if hi0[l] <= 0.0 {
                    0.0
                } else {
                    let env = &s.envs[l * mm..(l + 1) * mm];
                    self.qp.finish(env, lo[l], hi[l], &mut s.v, &mut s.vi)
                };
            }
        }
        if self.peak {
            out.iter_mut().for_each(|r| r.qp = r.pk);
        }
        out
    }

    /// Readings at `freqs` on up to `threads` threads (contiguous blocks of the list, the
    /// calling thread takes the first). Bit-identical for every thread count and to
    /// [`Receiver::read`]: a reading depends only on its frequency and the record. A block whose
    /// thread cannot be started (e.g. wasm without threads) runs on the calling thread.
    pub fn read_many(&mut self, freqs: &[f64], with_qp: bool, threads: usize) -> Vec<Reading> {
        // at least 64 readings per thread: below that, starting a thread costs more than it saves
        let threads = threads.clamp(1, freqs.len().div_ceil(64).max(1));
        let mut own = std::mem::replace(&mut self.scratch, Scratch::new(0, 0));
        let out = if threads <= 1 {
            self.read_block(freqs, with_qp, &mut own)
        } else {
            let per = freqs.len().div_ceil(threads);
            let this = &*self;
            let own = &mut own;
            std::thread::scope(|sc| {
                let mut parts = freqs.chunks(per);
                let first = parts.next().unwrap_or(&[]);
                let rest: Vec<_> = parts
                    .map(|f| {
                        let h = std::thread::Builder::new().spawn_scoped(sc, move || {
                            this.read_block(f, with_qp, &mut this.scratch())
                        });
                        (f, h.ok())
                    })
                    .collect();
                let mut out = this.read_block(first, with_qp, own);
                for (f, h) in rest {
                    match h.map(|h| h.join()) {
                        Some(Ok(r)) => out.extend(r),
                        Some(Err(p)) => std::panic::resume_unwind(p),
                        None => out.extend(this.read_block(f, with_qp, own)),
                    }
                }
                out
            })
        };
        self.scratch = own;
        out
    }

    /// Final measurement at a pre-scan point, like an EMI receiver: peak search within +-step of
    /// fc (inside the band) for the maximum PEAK reading, then all detectors at that frequency.
    /// The search runs on a step/8 grid, then around its best point on a grid of
    /// min(line spacing, step/8). Ties keep the point nearer fc (fc itself first), so the reading
    /// never falls below the pre-scan's PEAK at fc.
    pub fn peak_search(&mut self, fc: f64, with_qp: bool) -> Reading {
        let b = self.band;
        let lo = if fc - b.step > b.f0 {
            fc - b.step
        } else {
            b.f0
        };
        let hi = if fc + b.step < b.f1 {
            fc + b.step
        } else {
            b.f1
        };
        let mut best = fc;
        let mut bp = self.peak(fc);
        let mut grid = |rx: &mut Receiver, c: f64, h: f64, kmax: usize, best: &mut f64| {
            for k in 1..=kmax {
                for f in [c - k as f64 * h, c + k as f64 * h] {
                    if f < lo || f > hi {
                        continue;
                    }
                    let p = rx.peak(f);
                    if p > bp {
                        bp = p;
                        *best = f;
                    }
                }
            }
        };
        let coarse = b.step / 8.0;
        grid(self, fc, coarse, 8, &mut best);
        let fine = if self.df < coarse { self.df } else { coarse };
        if fine < coarse {
            let c = best;
            grid(self, c, fine, (coarse / fine).ceil() as usize, &mut best);
        }
        self.read(best, with_qp)
    }
}

/// The scan grid of band `b`: f0, f0 + step, ... up to f1.
pub fn scan_freqs(b: &Band) -> Vec<f64> {
    let nf = ((b.f1 - b.f0) / b.step + 1e-9).floor() as usize + 1;
    (0..nf).map(|i| b.f0 + i as f64 * b.step).collect()
}

/// Readings of a scan, as sine-peak amplitudes (qp empty when not asked for).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Scan {
    pub freq: Vec<f64>,
    pub pk: Vec<f64>,
    pub av: Vec<f64>,
    pub qp: Vec<f64>,
}

/// Readings of a prepared receiver at a list of tuned frequencies.
pub fn receiver_at(rx: &mut Receiver, freqs: &[f64], with_qp: bool) -> Scan {
    receiver_at_threads(rx, freqs, with_qp, 1)
}

/// [`receiver_at`] on up to `threads` threads (same readings, bit for bit).
pub fn receiver_at_threads(
    rx: &mut Receiver,
    freqs: &[f64],
    with_qp: bool,
    threads: usize,
) -> Scan {
    let mut s = Scan::default();
    for r in rx.read_many(freqs, with_qp, threads) {
        s.freq.push(r.freq);
        s.pk.push(r.pk);
        s.av.push(r.av);
        if with_qp {
            s.qp.push(r.qp);
        }
    }
    s
}

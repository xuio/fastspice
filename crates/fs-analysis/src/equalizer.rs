//! The equaliser of the `eye` analysis: a continuous-time linear equaliser (CTLE) and a decision
//! feedback equaliser (DFE) whose numbers the user sets. It is not the receiver of any vendor or
//! standard, and nothing here chooses or adapts a number ([`NOTE`] goes with every report).
//!
//! Sources: the CTLE with one zero and two poles and the DFE structure are textbook material:
//! S. H. Hall, H. L. Heck, "Advanced Signal Integrity for High-Speed Digital Designs", Wiley 2009
//! (equalisation chapter); M. E. Austin, "Decision-feedback equalization for digital
//! communication over dispersive channels", MIT Lincoln Laboratory TR 437 (1967). The time
//! response is the variation-of-constants solution of the two first-order equations below for a
//! ramp input, the peaking formula the maximum of |H|^2; both derived here.
//!
//! # CTLE
//!
//! H(s) = g (1 + s/wz) / ((1 + s/w1) (1 + s/w2)), w = 2 pi f, w1 <= w2, g = 10^(gain / 20).
//! **Peaking** is max |H| / |H(0)| in dB. With u = (f / f1)^2, a = (f1 / fz)^2, q = (f1 / f2)^2,
//! s = 1 + q: |H / g|^2 = (1 + a u) / (1 + s u + q u^2), with its maximum P > 1 for a > s at
//! u = (a - s) / (q + sqrt(q^2 + a q (a - s))). The other way round, a peaking P needs the
//! double root of P (1 + s u + q u^2) = 1 + a u: a = P s + 2 sqrt(P (P - 1) q).
//!
//! In the time domain, with the input v, the lags e1 = v - x1 and e2 = (output of the first
//! stage) - x2 of the two poles, k = w1 / wz and the slope r of the input:
//!
//! * e1' = r - w1 e1, e2' = r - (1 - k)(r - w1 e1) - w2 e2, y = g (v - (1 - k) e1 - e2);
//! * over a step h with r constant, p(z) = (1 - exp(-z)) / z:
//!   e1 <- e1 exp(-w1 h) + r h p(w1 h),
//!   e2 <- e2 exp(-w2 h) + r h p(w2 h) - (1 - k)(r h - w1 h e1) exp(-w1 h) p((w2 - w1) h).
//!
//! So the output is exact (to rounding) at every time point for the straight lines between the
//! stored points, whatever the steps, also for equal poles and for a jump (h = 0). Between the
//! points the output is curved, and the eye measures straight lines: points are added until a
//! chord is within [`CHORD`] of the output swing, from y'' = g w2 e2' and the bound
//! |e2'(t)| <= |e2'(0)| + |1 - k| |r - w1 e1(0)| w1 / w2 for the rest of the line.
//!
//! The filter starts settled at the first stored value of the run (as after an operating point),
//! not at the start of the window.
//!
//! # DFE
//!
//! Bit k (b_k = +1 for a 1, -1 for a 0) of the grid of the eye has the input
//! v(t) - sum over i = 1..N of tap_i b_(k-i) from its start (x = 0) to the start of the next bit.
//! Its decision is 1 when that is above the decision level (`level`) at the sampling phase
//! (`sample`), and it feeds the next N bits, right or wrong. Taps are in the unit of the signal; a
//! positive tap removes a positive post-cursor: a channel that answers a single 1 among 0s with
//! the post-cursor c_i, i bits later, needs tap_i = c_i / 2, since b swings by 2. The feedback
//! switches in the last [`SWITCH`] UI before the bit start (no loop delay is modelled).
//!
//! The bits before the window are unknown. The DFE therefore runs twice, from all 1 and from
//! all 0; the eye starts one bit after both runs agree on N bits in a row, from where they are the
//! same for good. When they never agree the taps hold the decisions by themselves: an error.
//!
//! The sent bits are unknown too: a wrong decision is not detected as such. Decisions within
//! the hysteresis of the level are counted, and one wrong decision moves the input of a later bit
//! by up to 2 max |tap|.

use crate::cycles::value_at;
use crate::json::{self, Obj};

/// Goes with every report and picture of an equalised eye.
pub const NOTE: &str = "the equaliser has the user's settings, it is not the vendor's receiver; a \
                        DDR5 eye that is closed at the pin can be fine inside the chip, so this \
                        eye gives no DDR5 pass or fail";
/// Most DFE taps.
pub const MAX_TAPS: usize = 64;
/// Largest distance between the CTLE output and the line between two points, as a fraction of
/// input range x largest gain.
pub const CHORD: f64 = 1e-5;
/// Most points of an equalised waveform (a guard of the memory: 16 bytes each).
pub const MAX_POINTS: usize = 50_000_000;
/// Duration of the feedback's switching, in UI.
pub const SWITCH: f64 = 1e-6;

const TWO_PI: f64 = 2.0 * std::f64::consts::PI;

/// What sets the zero of the CTLE.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Boost {
    /// The zero in Hz.
    Zero(f64),
    /// The peaking in dB (>= 0); the zero follows.
    Peaking(f64),
}

/// The CTLE as the user sets it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ctle {
    /// Gain at DC in dB.
    pub gain_db: f64,
    pub boost: Boost,
    /// The poles in Hz, in any order.
    pub poles: (f64, f64),
}

/// The CTLE with everything that follows from its settings.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CtleShape {
    pub gain_db: f64,
    pub gain: f64,
    pub zero: f64,
    /// Lower and higher pole.
    pub poles: (f64, f64),
    pub peaking_db: f64,
    /// Frequency of the largest gain (0: the gain only falls).
    pub peak_freq: f64,
}

impl Ctle {
    /// Checks the settings and works out the rest.
    pub fn shape(&self) -> Result<CtleShape, String> {
        let positive = |v: f64, n: &str| {
            if v.is_finite() && v > 0.0 && (1.0 / v).is_finite() {
                Ok(v)
            } else {
                Err(format!("{n} {v}: need a positive frequency"))
            }
        };
        let (a, b) = self.poles;
        positive(a, "--ctle-poles")?;
        positive(b, "--ctle-poles")?;
        let (f1, f2) = if a <= b { (a, b) } else { (b, a) };
        let gain = fs_libm::pow(10.0, self.gain_db / 20.0);
        if !(gain.is_finite() && gain > 0.0) {
            return Err(format!("--ctle-gain {}: need a gain in dB", self.gain_db));
        }
        let q = (f1 / f2) * (f1 / f2);
        let s = 1.0 + q;
        let (zero, peak, u) = match self.boost {
            Boost::Zero(z) => {
                positive(z, "--ctle-zero")?;
                let a = (f1 / z) * (f1 / z);
                if a > s {
                    let u = (a - s) / (q + (q * q + a * q * (a - s)).sqrt());
                    (z, (1.0 + a * u) / (1.0 + s * u + q * u * u), u)
                } else {
                    (z, 1.0, 0.0)
                }
            }
            Boost::Peaking(d) => {
                let p = fs_libm::pow(10.0, d / 10.0);
                if !(d >= 0.0 && p.is_finite()) {
                    return Err(format!("--ctle-peaking {d}: need 0 dB or more"));
                }
                let a = p * s + 2.0 * (p * (p - 1.0) * q).sqrt();
                (f1 / a.sqrt(), p, ((p - 1.0) / (p * q)).sqrt())
            }
        };
        let r = CtleShape {
            gain_db: self.gain_db,
            gain,
            zero,
            poles: (f1, f2),
            peaking_db: match self.boost {
                Boost::Peaking(d) => d,
                Boost::Zero(_) => 10.0 * fs_libm::log10(peak),
            },
            peak_freq: f1 * u.sqrt(),
        };
        if !(r.zero > 0.0 && r.zero.is_finite() && peak.is_finite() && r.peak_freq.is_finite()) {
            return Err("CTLE: the zero and the poles are too far apart".into());
        }
        Ok(r)
    }
}

/// (1 - exp(-z)) / z for z >= 0.
fn mean_decay(z: f64) -> f64 {
    if z == 0.0 {
        1.0
    } else {
        -fs_libm::expm1(-z) / z
    }
}

/// The two lags of the module docs.
struct Lags {
    w1: f64,
    w2: f64,
    /// 1 - w1 / wz.
    m: f64,
    gain: f64,
    e1: f64,
    e2: f64,
}

impl Lags {
    /// A step `h` over which the input changes linearly by `dv`.
    fn step(&mut self, h: f64, dv: f64) {
        let (z1, z2) = (self.w1 * h, self.w2 * h);
        let (d1, d2) = (fs_libm::exp(-z1), fs_libm::exp(-z2));
        self.e2 = self.e2 * d2 + dv * mean_decay(z2)
            - self.m * (dv - z1 * self.e1) * (d1 * mean_decay(z2 - z1));
        self.e1 = self.e1 * d1 + dv * mean_decay(z1);
    }

    fn out(&self, v: f64) -> f64 {
        self.gain * (v - self.m * self.e1 - self.e2)
    }

    /// Bound of |y''| from now on while the input keeps the slope `r`.
    fn curvature(&self, r: f64) -> f64 {
        let d = self.m * (r - self.w1 * self.e1);
        let q = r - d - self.w2 * self.e2;
        self.gain * (self.w2 * q.abs() + self.w1 * d.abs())
    }
}

/// The CTLE output of the waveform (x, y), with points added inside [lo, hi].
pub fn ctle(
    x: &[f64],
    y: &[f64],
    c: &CtleShape,
    (lo, hi): (f64, f64),
) -> Result<(Vec<f64>, Vec<f64>), String> {
    let mut s = Lags {
        w1: TWO_PI * c.poles.0,
        w2: TWO_PI * c.poles.1,
        m: 1.0 - c.poles.0 / c.zero,
        gain: c.gain,
        e1: 0.0,
        e2: 0.0,
    };
    let (mut mn, mut mx) = (y[0], y[0]);
    for &v in y {
        if v < mn {
            mn = v;
        }
        if v > mx {
            mx = v;
        }
    }
    let tol = CHORD * (mx - mn) * c.gain * fs_libm::pow(10.0, c.peaking_db / 20.0);
    let (mut ox, mut oy) = (vec![x[0]], vec![s.out(y[0])]);
    for i in 1..x.len() {
        let (x0, x1, y0, y1) = (x[i - 1], x[i], y[i - 1], y[i]);
        let (h, dv) = (x1 - x0, y1 - y0);
        let (mut t, mut v) = (x0, y0);
        if h > 0.0 && x1 > lo && x0 < hi {
            loop {
                let left = x1 - t;
                let d = (8.0 * tol / s.curvature(dv / h)).sqrt();
                // also when nothing is curved (d infinite, or 0 / 0 of a constant input)
                if d.is_nan() || d >= left {
                    break;
                }
                let tn = t + if d > 0.5 * left { 0.5 * left } else { d };
                if tn <= t || tn >= x1 {
                    break;
                }
                if ox.len() >= MAX_POINTS {
                    return Err(format!(
                        "the CTLE output needs more than {MAX_POINTS} points: shorten the window \
                     (--from / --to)"
                    ));
                }
                let vn = y0 + dv * ((tn - x0) / h);
                s.step(tn - t, vn - v);
                (t, v) = (tn, vn);
                ox.push(t);
                oy.push(s.out(v));
            }
        }
        s.step(x1 - t, y1 - v);
        ox.push(x1);
        oy.push(s.out(y1));
    }
    match oy.iter().position(|v| !v.is_finite()) {
        Some(i) => Err(format!("the CTLE output is not finite at t = {:e}", ox[i])),
        None => Ok((ox, oy)),
    }
}

/// The decisions of the DFE on the bits of a grid.
#[derive(Debug, Clone, PartialEq)]
pub struct Decisions {
    /// First bit of the eye: the bits before it depend on the unknown bits before the window.
    pub first: usize,
    /// The decision of every bit.
    pub ones: Vec<bool>,
    /// What is subtracted during every bit, and during the one after the last.
    pub feedback: Vec<f64>,
}

/// Why no bit has a sure decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lost {
    /// Two histories before the first bit give different decisions up to the last one.
    Holds,
    /// More histories are left than can be followed.
    TooMany,
}

/// Up to this many unknown bits all histories are followed one by one.
const ALL_HISTORIES: u32 = 16;
/// Most tap products spent on it.
const HISTORY_WORK: usize = 200_000_000;

/// The bit `k` after which the last `taps.len()` decisions are the same for every history before the
/// first bit. The decisions do not rise or fall with those of the past (a tap may have either sign),
/// so two histories that agree prove nothing: all of them are followed. With more than
/// [`ALL_HISTORIES`] taps the bits that are the same for all values of the unknown ones are found
/// first, until few enough are left.
fn in_step(v: &[f64], level: f64, taps: &[f64]) -> Result<usize, Lost> {
    let n = taps.len();
    // bit i: the decision i + 1 bits back
    let mask = if n >= 64 { u64::MAX } else { (1 << n) - 1 };
    let (mut known, mut ones) = (0u64, 0u64);
    let mut k = 0;
    while (mask & !known).count_ones() > ALL_HISTORIES {
        let Some(&u) = v.get(k) else {
            return Err(Lost::TooMany);
        };
        let (mut f, mut open) = (0.0, 0.0);
        for (i, d) in taps.iter().enumerate() {
            if (known >> i) & 1 == 0 {
                open += d.abs();
            } else {
                f += if (ones >> i) & 1 == 1 { *d } else { -d };
            }
        }
        // rounding of the sums
        open += 1e-12 * (u.abs() + level.abs() + f.abs() + open);
        let (one, zero) = (u - f - open > level, u - f + open <= level);
        known = ((known << 1) | u64::from(one || zero)) & mask;
        ones = ((ones << 1) | u64::from(one)) & mask;
        k += 1;
    }
    let free: Vec<u32> = (0..n as u32).filter(|i| (known >> i) & 1 == 0).collect();
    let mut all: Vec<u64> = (0..1u64 << free.len())
        .map(|h| {
            let set = |s, (j, i): (usize, &u32)| s | (((h >> j) & 1) << i);
            free.iter().enumerate().fold(ones, set)
        })
        .collect();
    let mut work = 0;
    while all.len() > 1 {
        let Some(&u) = v.get(k) else {
            return Err(Lost::Holds);
        };
        work += all.len() * n;
        if work > HISTORY_WORK {
            return Err(Lost::TooMany);
        }
        for s in &mut all {
            let mut f = 0.0;
            for (i, &d) in taps.iter().enumerate() {
                f += if (*s >> i) & 1 == 1 { d } else { -d };
            }
            *s = ((*s << 1) | u64::from(u - f > level)) & mask;
        }
        all.sort_unstable();
        all.dedup();
        k += 1;
    }
    // k >= 1: one tap or more has two histories
    Ok(k.saturating_sub(1))
}

/// Runs the DFE on the values `v` of the bits at the sampling phase; an error when the decisions
/// never become independent of the bits before the first.
pub fn decide(v: &[f64], level: f64, taps: &[f64]) -> Result<Decisions, Lost> {
    let sure = in_step(v, level, taps)?;
    // any history will do: they agree from bit `sure` on, and the bits before are not used
    let mut ones: Vec<bool> = Vec::with_capacity(v.len());
    let mut feedback = Vec::with_capacity(v.len() + 1);
    for k in 0..=v.len() {
        let mut f = 0.0;
        for (i, &d) in taps.iter().enumerate() {
            f += if i >= k || ones[k - 1 - i] { d } else { -d };
        }
        feedback.push(f);
        if k < v.len() {
            ones.push(v[k] - f > level);
        }
    }
    Ok(Decisions {
        // the bit after `sure` is the first with a sure feedback; its trace starts in that bit's
        // predecessor, so the eye starts one bit later
        first: sure + 2,
        ones,
        feedback,
    })
}

/// The waveform after the DFE from half a UI before bit `d.first` to half a UI after the last bit;
/// `cells`: the start times of all bits.
pub fn feed_back(
    x: &[f64],
    y: &[f64],
    cells: &[f64],
    ui: f64,
    d: &Decisions,
) -> (Vec<f64>, Vec<f64>) {
    let n = cells.len();
    let end = cells[n - 1] + 1.5 * ui;
    let mut t = cells[d.first] - 0.5 * ui;
    let (mut ox, mut oy) = (vec![], vec![]);
    for k in d.first - 1..=n {
        let f = d.feedback[k];
        // the start of the next bit
        let next = match k + 1 {
            j if j < n => cells[j],
            j if j == n => cells[n - 1] + ui,
            _ => end,
        };
        let stop = if k < n { next - SWITCH * ui } else { end };
        ox.push(t);
        oy.push(value_at(x, y, t) - f);
        for i in x.partition_point(|&v| v <= t)..x.partition_point(|&v| v < stop) {
            ox.push(x[i]);
            oy.push(y[i] - f);
        }
        ox.push(stop);
        oy.push(value_at(x, y, stop) - f);
        t = next;
    }
    (ox, oy)
}

/// What the DFE did on one signal.
#[derive(Debug, Clone, PartialEq)]
pub struct DfeResult {
    /// Start time of the first bit of the eye.
    pub start: f64,
    /// Bits before it that only bring the DFE in step.
    pub lead_in: usize,
    /// Bits whose decision differs from the one without feedback.
    pub changed: usize,
    /// Decisions within the hysteresis of the level, and the time of the first.
    pub weak: usize,
    pub weak_first: Option<f64>,
    /// Smallest distance of a decision from the level, and its time.
    pub min_margin: f64,
    pub min_margin_t: f64,
}

/// Largest shift of a later bit by one wrong decision.
pub fn error_shift(taps: &[f64]) -> f64 {
    2.0 * taps
        .iter()
        .fold(0.0, |m, d| if d.abs() > m { d.abs() } else { m })
}

/// Checks DFE taps.
pub fn check_taps(taps: &[f64]) -> Result<(), String> {
    if taps.is_empty() || taps.len() > MAX_TAPS {
        return Err(format!("--dfe: {} taps, need 1 to {MAX_TAPS}", taps.len()));
    }
    match taps.iter().find(|d| !d.is_finite()) {
        Some(d) => Err(format!("--dfe {d}: need finite values")),
        None => Ok(()),
    }
}

/// The settings in words.
pub fn describe(c: Option<&CtleShape>, taps: &[f64]) -> String {
    let mut v = vec![];
    if let Some(c) = c {
        v.push(format!(
            "CTLE gain {} dB at DC, zero {:e} Hz, poles {:e} and {:e} Hz, peaking {:.4} dB at {:e} Hz",
            c.gain_db, c.zero, c.poles.0, c.poles.1, c.peaking_db, c.peak_freq
        ));
    }
    if !taps.is_empty() {
        let t: Vec<String> = taps.iter().map(|d| d.to_string()).collect();
        v.push(format!("DFE taps {}", t.join(", ")));
    }
    v.join("; ")
}

/// The settings for the JSON options.
pub fn json(c: Option<&CtleShape>, taps: &[f64]) -> String {
    Obj::new()
        .str("note", NOTE)
        .str("settings", &describe(c, taps))
        .raw(
            "ctle",
            c.map_or("null".into(), |c| {
                Obj::new()
                    .num("dc_gain_db", c.gain_db)
                    .num("zero", c.zero)
                    .raw(
                        "poles",
                        json::arr([json::num(c.poles.0), json::num(c.poles.1)]),
                    )
                    .num("peaking_db", c.peaking_db)
                    .num("peak_freq", c.peak_freq)
                    .finish()
            }),
        )
        .raw(
            "dfe",
            if taps.is_empty() {
                "null".into()
            } else {
                Obj::new()
                    .raw("taps", json::arr(taps.iter().map(|&d| json::num(d))))
                    .num("error_shift", error_shift(taps))
                    .finish()
            },
        )
        .finish()
}

#[cfg(test)]
#[path = "equalizer_tests.rs"]
mod tests;

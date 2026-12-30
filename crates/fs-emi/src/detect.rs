//! Detectors on one period of the IF envelope, all normalised so that a steady sine reads its
//! amplitude.
//!
//! [`DiodeQp`], the quasi-peak detector as the circuit it stands for: a diode with a resistor
//! charges a capacitor from the IF SINE, not from its envelope. While the capacitor is at v and
//! the sine has the amplitude e, current flows only around the crests, where the sine is above
//! v, so with cos a = v / e
//!
//! `dv/dt = K e (sin a - a cos a) - v / td`
//!
//! (mean of the current over one cycle). An empty capacitor charges about a third faster than one
//! exponential with the same time constant says, and that is what slow pulses do. K is not a free
//! number: the charge time constant is the time a sine that is switched on needs to 1 - 1/e of
//! its final value, and K follows from it.
//!
//! [`Averages`]: `cav`, the average detector with its meter (highest indication; the plain mean
//! when the envelope repeats faster than the meter moves), and `rav`, the RMS value over
//! 1 / corner frequency followed by the average with the meter.

use crate::rx::{Band, Meter};
use crate::standards::cispr16_1_1::{METER_AB, METER_CD, corner};
use fs_libm::{acos, exp, sqrt};

/// Part of a cycle's charge for v / e = `x` in 0..1: sin a - a cos a.
fn crest(x: f64) -> f64 {
    sqrt((1.0 - x) * (1.0 + x)) - acos(x) * x
}

/// The value a steady sine of amplitude 1 settles at: k crest(v) = v / td.
fn settled(k: f64, td: f64) -> f64 {
    let (mut lo, mut hi) = (0.0, 1.0);
    for _ in 0..60 {
        let m = 0.5 * (lo + hi);
        if k * crest(m) > m / td {
            lo = m;
        } else {
            hi = m;
        }
    }
    0.5 * (lo + hi)
}

/// The quasi-peak detector with its meter for envelopes of one length and period.
pub struct DiodeQp {
    k: f64,
    td: f64,
    /// Time between two samples (s).
    h: f64,
    /// Discharge over one sample.
    ed: f64,
    /// Reading of a steady sine of amplitude 1.
    pub(crate) unit: f64,
    meter: Meter,
}

/// The start value of the capacitor that comes back: `end(v)` is its value after one period from v
/// on, `top` the largest value of the envelope. end(v) - v falls with v, from >= 0 at 0 to <= 0 at
/// the top (regula falsi, Illinois rule).
pub(crate) fn comes_back(mut end: impl FnMut(f64) -> f64, top: f64) -> f64 {
    let mut miss = |x: f64| end(x) - x;
    let (mut a, mut fa) = (0.0, miss(0.0));
    let (mut b, mut fb) = (top, miss(top));
    let mut last = 0;
    for _ in 0..60 {
        if b - a <= 1e-9 * b || fa <= 0.0 || fb >= 0.0 {
            break;
        }
        let x = a + (b - a) * (fa / (fa - fb));
        let fx = miss(x);
        if fx > 0.0 {
            (a, fa) = (x, fx);
            if last == 1 {
                fb *= 0.5;
            }
            last = 1;
        } else {
            (b, fb) = (x, fx);
            if last == -1 {
                fa *= 0.5;
            }
            last = -1;
        }
        if fx.abs() <= 1e-10 * x {
            (a, b) = (x, x);
            break;
        }
    }
    if fa <= 0.0 {
        a
    } else if fb >= 0.0 {
        b
    } else {
        0.5 * (a + b)
    }
}

impl DiodeQp {
    /// `mm` samples over `period` s, time constants of `b` (a band with a quasi-peak detector).
    pub fn new(mm: usize, period: f64, b: &Band) -> DiodeQp {
        // time to 1 - 1/e of the final value: the integral of dv / (dv/dt), midpoint rule
        let rise = |k: f64| {
            let end = (1.0 - exp(-1.0)) * settled(k, b.td);
            let n = 400;
            let dv = end / n as f64;
            let mut t = 0.0;
            for i in 0..n {
                let v = (i as f64 + 0.5) * dv;
                t += dv / (k * crest(v) - v / b.td);
            }
            t
        };
        let (mut lo, mut hi) = (0.1 / b.tc, 20.0 / b.tc);
        for _ in 0..50 {
            let m = 0.5 * (lo + hi);
            if rise(m) > b.tc {
                lo = m;
            } else {
                hi = m;
            }
        }
        let k = 0.5 * (lo + hi);
        let h = period / mm as f64;
        DiodeQp {
            k,
            td: b.td,
            h,
            ed: exp(-h / b.td),
            unit: settled(k, b.td),
            meter: Meter::new(mm, period, b.tm),
        }
    }

    /// The capacitor at `v` after `h` s under the envelope `e`; midpoint rule.
    pub(crate) fn charge(&self, e: f64, v: f64, h: f64) -> f64 {
        let slope = |v: f64| {
            let charge = if e > v {
                self.k * e * crest(v / e)
            } else {
                0.0
            };
            charge - v / self.td
        };
        v + h * slope(v + 0.5 * h * slope(v))
    }

    /// The capacitor after one period that starts at `v`; its course into `out`.
    pub(crate) fn period(&self, env: &[f64], mut v: f64, mut out: Option<&mut [f64]>) -> f64 {
        for (i, &e) in env.iter().enumerate() {
            if e > v {
                // the sample is much shorter than the time constants
                v = self.charge(e, v, self.h);
            } else {
                v *= self.ed;
            }
            if let Some(o) = out.as_deref_mut() {
                o[i] = v;
            }
        }
        v
    }

    /// The capacitor from empty (tests).
    #[cfg(test)]
    pub(crate) fn course(&self, env: &[f64]) -> Vec<f64> {
        let mut v = vec![0.0; env.len()];
        self.period(env, 0.0, Some(&mut v));
        v
    }
    /// What it settles at for a steady envelope of 1 (tests).
    #[cfg(test)]
    pub(crate) fn steady(&self) -> f64 {
        self.unit
    }

    /// The reading in periodic steady state. `top`: the largest value of `env` (> 0); `v`, `vi`:
    /// scratch of the same length.
    pub fn read(&self, env: &[f64], top: f64, v: &mut [f64], vi: &mut [f64]) -> f64 {
        let start = comes_back(|x| self.period(env, x, None), top);
        self.period(env, start, Some(v));
        self.meter.max(v, vi) / self.unit
    }
}

/// Readings of the two average detectors with a meter.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Averages {
    /// Average, highest indication of the meter.
    pub cav: f64,
    /// RMS-average, highest indication of the meter.
    pub rav: f64,
}

impl Averages {
    /// From one period of the envelope.
    pub fn read(env: &[f64], period: f64, b: &Band) -> Averages {
        let mm = env.len();
        let tm = match b.id {
            'A' | 'B' => METER_AB,
            'C' | 'D' => METER_CD,
            _ => b.tm,
        };
        let meter = Meter::new(mm, period, tm);
        let mut vi = vec![0.0; mm];
        let mut v = env.to_vec();
        let cav = meter.max(&mut v, &mut vi);
        // sliding mean of the square over 1 / corner: whole periods plus a rest
        let n = mm as f64 / (corner(b.id) * period);
        let mut sum = vec![0.0; mm + 1];
        for (i, e) in env.iter().enumerate() {
            sum[i + 1] = sum[i] + e * e;
        }
        let whole = (n / mm as f64).floor();
        let rest = n - whole * mm as f64;
        // integral of the square from sample 0 to the position p (0..2 mm)
        let upto = |p: f64| {
            let i = p as usize;
            let u = p - i as f64;
            let (turn, i) = (i / mm, i % mm);
            turn as f64 * sum[mm] + sum[i] + u * (sum[i + 1] - sum[i])
        };
        for (i, x) in v.iter_mut().enumerate() {
            let q = (whole * sum[mm] + upto(i as f64 + rest) - sum[i]) / n;
            *x = sqrt(if q > 0.0 { q } else { 0.0 });
        }
        Averages {
            cav,
            rav: meter.max(&mut v, &mut vi),
        }
    }
}

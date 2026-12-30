//! `sample = { rate, average, bits, range }` of a `[pass.NAME]`: `shift` is then how far a reading of
//! an ADC can be off. A tone near a multiple of the sampling rate comes out near 0 Hz, where no
//! averaging removes it.
//!
//! No sampling is simulated. The settled run has a line of amplitude A at every x; the mean of N samples
//! keeps W(x) = min(1, 1 / (N |sin(pi x / rate)|)) of it, the envelope of the sum of N equal steps (it has
//! no zeros: a real clock is never exact). A reading is off by no more than the shift of the mean plus the
//! sum of all A W, and by no more than the signal itself.

use fs_emi::analyze::eng_fmt;

use super::judge::Pass;
use super::plan::positive;
use super::tests::Setup;
use super::tone::{AM_FREQ, DEPTH, Get, Tone, on_clock};
use crate::study_file::{Data, Entry, Problems, fields, need_number, number_text, whole};

/// A frequency this close to a multiple counts as on it: a laboratory steps by 1 % (IEC 61000-4-6:2023,
/// clause 8).
const NEAR: f64 = 0.01;
/// Two multiples that are added are at least this far apart.
const APART: f64 = 1.25;
/// Harmonics of the tone that count.
const HARMONICS: f64 = 50.0;
/// Periods of the tone in the common period with the clock of the board, at most. With more (the mains)
/// averaging is not counted.
const COMMON: f64 = 64.0;
/// From this part of an error on the ripple of the board is named.
const RIPPLE: f64 = 0.25;

/// How a signal is sampled.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sample {
    pub rate: f64,
    /// Samples per reading.
    pub average: f64,
    /// Volts per step of the ADC.
    pub lsb: Option<f64>,
}

impl Sample {
    /// The table `sample` of the criterion `name`.
    pub fn new(e: &Entry, name: &str, p: &mut Problems) -> Option<Sample> {
        let name = format!("{name} sample");
        let Some(t) = fields(&name, &e.value, &["rate", "average", "bits", "range"], p) else {
            p.at(
                e.line,
                format!("{name}: need {{ rate = \"1meg\", average = 16 }}"),
            );
            return None;
        };
        let what = |k: &str| format!("{name}.{k}");
        let key = |k: &str| t.0.iter().find(|e| e.key == k);
        let average = key("average").map_or(Some(1), |e| whole(e, 1, p));
        let lsb = match (key("bits"), key("range")) {
            (Some(b), Some(r)) => whole(b, 1, p)
                .zip(positive(r, &what("range"), false, p))
                .map(|(b, r)| r / fs_libm::pow(2.0, b as f64)),
            (None, None) => None,
            _ => {
                p.at(e.line, format!("{name}: bits and range belong together"));
                None
            }
        };
        let Some(rate) = key("rate") else {
            p.at(
                e.line,
                format!("{name}: rate is missing: how often this signal is sampled"),
            );
            return None;
        };
        Some(Sample {
            rate: positive(rate, &what("rate"), false, p)?,
            average: average? as f64,
            lsb,
        })
    }

    /// `shift = "4 lsb"` or volts.
    pub fn limit(e: &Entry, what: &str, s: Option<Sample>, p: &mut Problems) -> Option<f64> {
        let steps = match &e.value.data {
            Data::Text(t) => t
                .trim()
                .to_ascii_lowercase()
                .strip_suffix("lsb")
                .map(number_text),
            _ => None,
        };
        let v = match (steps, s.and_then(|s| s.lsb)) {
            (None, _) => need_number(e, what, p)?,
            (Some(Some(n)), Some(lsb)) => n * lsb,
            _ => {
                p.at(
                    e.line,
                    format!("{what}: a limit as \"4 lsb\" needs bits and range in sample"),
                );
                return None;
            }
        };
        if v <= 0.0 {
            p.at(e.line, format!("{what}: must be above 0"));
        }
        (v > 0.0).then_some(v)
    }

    /// The multiple of the rate that `f` counts as.
    fn on(&self, f: f64) -> Option<f64> {
        let k = fs_spec::fmax((f / self.rate).round(), 1.0);
        ((f - k * self.rate).abs() <= NEAR * f).then_some(k)
    }

    /// What a reading keeps of a line at `f`, as a part of the amplitude that is held at the peak of the
    /// modulation (`am`).
    fn weight(&self, f: f64, am: bool) -> f64 {
        // on a multiple is like at 0 Hz
        let f = if self.on(f).is_some() { 0.0 } else { f };
        let one = |f: f64| {
            let s = self.average * fs_libm::sin(std::f64::consts::PI * f / self.rate).abs();
            if s <= 1.0 { 1.0 } else { 1.0 / s }
        };
        match am {
            true => (one(f) + 0.5 * DEPTH * (one(f - AM_FREQ) + one(f + AM_FREQ))) / (1.0 + DEPTH),
            false => one(f),
        }
    }

    /// The sum of the lines that a reading keeps, from the last common `period` of the curve. `f`: of the
    /// tone; `am`: it is modulated.
    pub fn alias(&self, t: &[f64], y: &[f64], (f, period): (f64, f64), am: bool) -> f64 {
        let (low, high) = (y.iter()).fold((f64::INFINITY, f64::NEG_INFINITY), |s, &y| {
            (fs_spec::fmin(s.0, y), fs_spec::fmax(s.1, y))
        });
        let per = (period * f).round();
        if self.average <= 1.0 || per > COMMON {
            return high - low;
        }
        // closed: the last point is followed by the first one
        let (n, w) = (y.len(), 2.0 * std::f64::consts::PI / period);
        let steps: Vec<(f64, f64, f64)> = (0..n)
            .map(|k| match k + 1 < n {
                true => (t[k], t[k + 1], y[k + 1] - y[k]),
                false => (t[k], t[k], y[0] - y[k]),
            })
            .collect();
        (1..=(HARMONICS * per) as usize)
            .map(|j| {
                let w = w * j as f64;
                // of the slope of a curve of straight lines; a step has the limit of a short line
                let (re, im) = steps.iter().fold((0.0, 0.0), |s, &(a, b, dy)| {
                    let half = 0.5 * w * (b - a);
                    let part = if half > 0.0 {
                        fs_libm::sin(half) / half
                    } else {
                        1.0
                    };
                    let mid = 0.5 * w * (a + b);
                    let v = dy * part;
                    (s.0 + v * fs_libm::cos(mid), s.1 + v * fs_libm::sin(mid))
                });
                let amplitude = 2.0 * fs_libm::sqrt(re * re + im * im) / (w * period);
                // the ripple of the board has no modulation
                let x = j as f64 / period;
                let keeps = self.weight(x, am);
                let keeps = if per > 1.0 {
                    fs_spec::fmax(keeps, self.weight(x, false))
                } else {
                    keeps
                };
                amplitude * keeps
            })
            .sum()
    }
}

/// The time after which a tone and the clock of the board repeat together ([`on_clock`]).
pub fn period(f: f64, clock: Option<f64>) -> f64 {
    let Some(c) = clock.filter(|c| f >= c / 16.0) else {
        return 1.0 / f;
    };
    let whole = |q: &f64| ((q * f / c).round() - q * f / c).abs() < 1e-6 * q * f / c;
    [1.0, 2.0, 4.0, 8.0, 16.0]
        .into_iter()
        .find(whole)
        .unwrap_or(16.0)
        / c
}

/// How far a reading can be off the `quiet` one; `None`: a number of the run is missing.
pub fn error(p: &Pass, get: Get<'_>, quiet: f64) -> Option<f64> {
    let far = |a: f64, b: f64| fs_spec::fmax((a - quiet).abs(), (b - quiet).abs());
    let mean = |k: &str| get(k).or_else(|| get("mean"));
    let shift = far(mean("mean_low")?, mean("mean_high")?) + get("alias")?;
    p.sample?;
    Some(fs_spec::fmin(far(get("low")?, get("high")?), shift))
}

/// For the row: what the frequency is to the ADC, and what is in the number `off`. `own`: the part that
/// the board has without the tone.
pub fn text(p: &Pass, f: f64, clock: Option<f64>, off: (f64, f64), own: f64) -> Option<String> {
    let (s, (off, limit)) = (p.sample?, off);
    let rate = eng_fmt(s.rate, "Hz").trim().to_string();
    let mut v = vec![match s.on(f) {
        Some(k) => format!("counts as {k} x {rate}"),
        None => format!("not at a multiple of {rate}"),
    }];
    v.extend(match s.average {
        n if n <= 1.0 => None,
        _ if (period(f, clock) * f).round() > COMMON => Some("averaging not counted".into()),
        n => Some(format!("{n} samples averaged")),
    });
    let short = crate::tol::report::short;
    v.extend(
        s.lsb
            .map(|l| format!("{} LSB (allowed {})", short(off / l), short(limit / l))),
    );
    if own > RIPPLE * off {
        let own = eng_fmt(fs_spec::fmin(own, off), p.signal.unit());
        v.push(format!(
            "up to {} of it is the board's own ripple",
            own.trim()
        ));
    }
    Some(v.join(", "))
}

/// Adds the multiples of the sampling rates that no frequency of `s` stands for, and the rule to the notes.
pub fn add(s: &mut Setup, tone: &Tone, passes: &[&Pass]) {
    let mut seen: Vec<f64> = Vec::new();
    for x in passes.iter().filter_map(|p| p.sample) {
        if seen.contains(&x.rate) || s.freqs.is_empty() {
            continue;
        }
        seen.push(x.rate);
        let hz = |f: f64| eng_fmt(f, "Hz").trim().to_string();
        let (low, high) = (s.freqs[0], s.freqs[s.freqs.len() - 1]);
        let (mut new, mut last): (Vec<f64>, f64) = (Vec::new(), 0.0);
        let mut k = fs_spec::fmax((low / x.rate).ceil(), 1.0);
        while k * x.rate <= high {
            let f = k * x.rate;
            if !s.freqs.iter().any(|t| (t - f).abs() <= NEAR * t) {
                new.push(tone.clock.map_or(f, |c| on_clock(f, c)));
                last = f;
            }
            k = fs_spec::fmax(k + 1.0, (APART * last / x.rate).ceil());
        }
        let more = match new.is_empty() {
            true => String::new(),
            false => format!(
                "; added between the frequencies of the test, our own: {} of them from {} to {}",
                new.len(),
                hz(new[0]),
                hz(new[new.len() - 1])
            ),
        };
        s.notes.push(format!(
            "sampled at {}: a frequency within 1 % of a multiple counts as on it{more}",
            hz(x.rate)
        ));
        s.added.extend(&new);
        s.freqs.extend(new);
        s.freqs.sort_by(f64::total_cmp);
        s.freqs.dedup();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::emc::judge::Signal;
    use fs_analysis::criteria::Criterion;
    use fs_libm::sin;
    use std::f64::consts::PI;

    fn adc(rate: f64, average: f64) -> Sample {
        Sample {
            rate,
            average,
            lsb: None,
        }
    }

    /// A curve of lines (Hz, amplitude) over `period`.
    fn curve(lines: &[(f64, f64)], period: f64) -> (Vec<f64>, Vec<f64>) {
        let y = |t: f64| {
            lines
                .iter()
                .map(|l| l.1 * sin(2.0 * PI * l.0 * t))
                .sum::<f64>()
        };
        (0..=4000)
            .map(|k| f64::from(k) * period / 4000.0)
            .map(|t| (t, y(t)))
            .unzip()
    }

    /// The largest mean of `s.average` samples of the same lines, by an ideal ADC that starts anywhere.
    fn ideal(s: &Sample, lines: &[(f64, f64)]) -> f64 {
        let n = s.average as usize;
        let one = |start: f64| {
            let t = (0..n).map(|k| start + k as f64 / s.rate);
            let y = t.map(|t| {
                lines
                    .iter()
                    .map(|l| l.1 * sin(2.0 * PI * l.0 * t))
                    .sum::<f64>()
            });
            (y.sum::<f64>() / n as f64).abs()
        };
        (0..5000)
            .map(|k| one(f64::from(k) * 0.77003 / s.rate))
            .fold(0.0, fs_spec::fmax)
    }

    fn close(a: f64, b: f64, part: f64) {
        assert!((a - b).abs() <= part * b, "{a} against {b}");
    }

    #[test]
    fn a_reading_against_an_ideal_adc() {
        let s = adc(1e6, 16.0);
        // on 3 x 1 MHz and within 1 % of it, 100 kHz beside it, at half the rate with a second harmonic
        let half = 1.0 / 16.0 + 0.2;
        for (lines, want) in [
            (vec![(3e6, 1.0)], 1.0),
            (vec![(3.02e6, 1.0)], 1.0),
            (vec![(3.1e6, 1.0)], 1.0 / (16.0 * sin(0.1 * PI))),
            (vec![(0.5e6, 1.0), (1e6, 0.2)], half),
        ] {
            let f = lines[0].0;
            let (t, y) = curve(&lines, 1.0 / f);
            let got = s.alias(&t, &y, (f, 1.0 / f), false);
            close(got, want, 1e-3);
            assert!(ideal(&s, &lines) <= got * 1.001, "{lines:?}");
        }
        // one sample per reading: the whole swing
        let (t, y) = curve(&[(3.1e6, 1.0)], 1.0 / 3.1e6);
        close(
            adc(1e6, 1.0).alias(&t, &y, (3.1e6, 1.0 / 3.1e6), false),
            2.0,
            1e-5,
        );
    }

    /// The board's own 500 kHz is 5 x 100 kHz; the tone at 9/4 of it is 25 kHz beside a multiple.
    #[test]
    fn a_board_with_a_clock() {
        let (s, f) = (adc(100e3, 16.0), 1.125e6);
        let common = period(f, Some(500e3));
        close(common, 8e-6, 1e-12);
        let lines = [(f, 1.0), (500e3, 0.05)];
        let (t, y) = curve(&lines, common);
        let got = s.alias(&t, &y, (f, common), false);
        close(got, 0.05 + 1.0 / (16.0 * sin(0.25 * PI)), 1e-3);
        assert!(ideal(&s, &lines) <= got);
        // the mains: a common period of 22500 periods of the tone is not looked at
        let whole = s.alias(&t, &y, (f, period(f, Some(50.0))), false);
        assert!(whole > 2.0, "{whole}");
    }

    /// The side lines of 1 kHz lie nearer to the multiple than the tone or on it.
    #[test]
    fn modulation_moves_the_line() {
        let one = |s: &Sample, d: f64| 1.0 / (s.average * sin(PI * d / s.rate).abs());
        let s = adc(10e3, 256.0);
        let want = (one(&s, 200.0) + 0.4 * (one(&s, 800.0) + one(&s, 1200.0))) / 1.8;
        close(s.weight(10.2e3, true), want, 1e-9);
        let near = (one(&s, 1000.0) + 0.4 + 0.4 * one(&s, 2000.0)) / 1.8;
        close(s.weight(11e3, true), near, 1e-9);
        assert!(near > 4.0 * s.weight(11e3, false));
    }

    #[test]
    fn a_missing_number_is_no_error_of_0() {
        let p = Pass {
            name: "a".into(),
            signal: Signal::parse("V(a)").unwrap(),
            limits: Criterion::default(),
            sample: Some(adc(1e6, 16.0)),
        };
        let all = [("low", 0.5), ("high", 3.0), ("mean", 1.2), ("alias", 0.1)];
        let of = |gone: &str| {
            let get = |k: &str| all.iter().find(|x| x.0 == k && k != gone).map(|x| x.1);
            error(&p, &get, 1.0)
        };
        close(of("").unwrap(), 0.3, 1e-9);
        for (gone, _) in all {
            assert_eq!(of(gone), None, "{gone}");
        }
    }
}

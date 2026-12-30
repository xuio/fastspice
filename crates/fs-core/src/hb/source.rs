//! Independent sources in `.hb`: the settled waveform of each as a Fourier series on the lines
//! of the set. The coefficients are exact per harmonic (no sampling, so no aliasing of an edge):
//! - PULSE and PWL REPEAT FOREVER: straight pieces. The derivative of the waveform is a row of
//!   steps, so a piece that changes the value by `dv` around `tm` within `d` gives harmonic `m`
//!   the peak phasor `-j dv sinc(m d / T) exp(-j 2 pi m tm / T) / (pi m)` (Bracewell, The Fourier
//!   Transform and Its Applications, ch. 7 "derivative theorem"; no difference of two almost
//!   equal exponentials, so a very short edge keeps all digits).
//! - EXP with a period: the transform of the single pulse at `m / T` (Poisson's sum).
//! - SFFM: `sin(a + M sin b) = sum J_n(M) sin(a + n b)` (Jacobi, Anger); `J_n` by the trapezoidal
//!   rule over one turn, which converges faster than any power of the step.
//!
//! A source that ends (a PWL, a pulse or an EXP without a period, Ncycles, a damped SINE) has a
//! settled value too: the one it keeps, read from the same law as `.tran` at a time after its
//! end ([`Drive::ended`]; the caller tells the user). Everything else that does not repeat with
//! the lines of the set is refused, never cut off or approximated.

use super::set::FreqSet;
use fs_ir::{Circuit, PwlRepeat, Wave, WaveKind};
use fs_lu::{C64, Scalar};
use fs_spec::wave::{EXP_DECAYED, Waveform};
use std::f64::consts::PI;

/// Largest modulation index of an SFFM source.
const MAX_MDI: f64 = 1000.0;
/// Harmonics after which the rest of an EXP waveform is not counted any more ([`Drive::rest`]).
const EXP_TAIL: u32 = 4096;

/// One source: its mean, its lines on the set of the card, and what a wider set needs.
pub(super) struct Drive {
    pub inst: u32,
    pub dc: f64,
    pub tones: Vec<(usize, C64)>,
    /// Right-hand sides it writes: row, cell and value per volt or ampere.
    pub rows: Vec<(usize, usize, f64)>,
    /// What the source is if it does not repeat: `dc` is the value it keeps.
    pub ended: Option<&'static str>,
    /// How it was before its end, if that is a state of its own (the on-time of a pulse, a tone of
    /// some cycles), and how long: a `.tran` that is shorter shows that state, not the one of `dc`.
    pub before: Option<(String, f64)>,
    shape: Shape,
    wave: Option<Waveform>,
    /// Start of a settled period and its length.
    from: (f64, f64),
}

enum Shape {
    Const,
    /// The tone itself, or all of a `TONE(...)` source.
    Tones(Vec<(At, C64)>),
    /// Corners `(time, value)` of one period; the line of `1/T`.
    Line(Vec<(f64, f64)>, At),
    Exp(fs_spec::wave::Exp, f64, At),
    /// Lines of the carrier and of the modulation, peak value, `J_n` for `n = -N..=N`.
    Fm(At, At, f64, Vec<f64>),
}

/// A line that every set of the card has under the same indices.
#[derive(Clone)]
struct At {
    /// On the internal axes.
    k: Vec<i32>,
    /// Over the deck's tones.
    name: Vec<i32>,
}

impl At {
    fn plus(&self, other: &At, s: i32) -> At {
        let sum = |a: &[i32], b: &[i32]| a.iter().zip(b).map(|(a, b)| a + s * b).collect();
        At {
            k: sum(&self.k, &other.k),
            name: sum(&self.name, &other.name),
        }
    }
}

/// `exp(-j 2 pi turns)`; whole turns are taken out first.
fn back(turns: f64) -> C64 {
    let a = 2.0 * PI * (turns - turns.floor());
    C64::new(fs_libm::cos(a), -fs_libm::sin(a))
}

/// `J_n(x)` for `n = -N..=N`, `N` where they vanish.
fn bessel(x: f64) -> Vec<f64> {
    let top = (1.2 * x.abs()).ceil() as i32 + 30;
    let m = 4 * top;
    let j = |n: i32| {
        let sum: f64 = (0..m)
            .map(|k| {
                let a = f64::from(k) / f64::from(m);
                let turn = f64::from(n) * a;
                fs_libm::cos(2.0 * PI * (turn - turn.floor()) - x * fs_libm::sin(2.0 * PI * a))
            })
            .sum();
        sum / f64::from(m)
    };
    (-top..=top).map(j).collect()
}

/// Peak phasor of `va sin(w t + ph)` = `Re(va (-j) exp(j ph) exp(j w t))`.
fn sine(va: f64, ph: f64) -> C64 {
    let mut x = C64::new(va * fs_libm::sin(ph), -va * fs_libm::cos(ph));
    if x.re == 0.0 {
        x.re = 0.0;
    }
    x
}

impl Drive {
    /// The peak phasors on the lines of `set`.
    pub fn series(&self, set: &FreqSet) -> Vec<(usize, C64)> {
        let mut out: Vec<(usize, C64)> = Vec::new();
        let mut add = |l: usize, back: bool, x: C64| {
            let x = if back { C64::new(x.re, -x.im) } else { x };
            if l == 0 {
                // only an SFFM sideband falls here: a sine at 0 Hz, 0
            } else if let Some((_, y)) = out.iter_mut().find(|(at, _)| *at == l) {
                *y = C64::new(y.re + x.re, y.im + x.im);
            } else {
                out.push((l, x));
            }
        };
        match &self.shape {
            Shape::Const => {}
            Shape::Tones(t) => {
                for (k, x) in t {
                    if let Some((l, back)) = set.index(&k.k) {
                        add(l, back, *x);
                    }
                }
            }
            Shape::Line(_, k) | Shape::Exp(_, _, k) => {
                for (m, l) in harmonics(set, k) {
                    add(l, false, self.harmonic(m));
                }
            }
            Shape::Fm(kc, ks, va, j) => {
                let top = (j.len() / 2) as i64;
                for (n, l, back) in set.row(&kc.name, &ks.name, -top..=top).on {
                    add(l, back, C64::new(0.0, -va * j[(n + top) as usize]));
                }
            }
        }
        out
    }

    /// A harmonic of which the digits of the tones do not tell whether it is on a line of `set`.
    fn unclear(&self, set: &FreqSet) -> Result<(), String> {
        let (row, size) = match &self.shape {
            Shape::Const | Shape::Tones(_) => return Ok(()),
            Shape::Line(_, k) | Shape::Exp(_, _, k) => {
                let none = vec![0; k.name.len()];
                let row = set.row(&none, &k.name, 1..=i64::from(u32::MAX));
                let one = self.harmonic(1);
                (row, one.re.abs() + one.im.abs())
            }
            Shape::Fm(kc, ks, va, j) => {
                let top = (j.len() / 2) as i64;
                (set.row(&kc.name, &ks.name, -top..=top), va.abs())
            }
        };
        for (n, l) in row.unclear {
            let x = match &self.shape {
                Shape::Fm(_, _, va, j) => (va * j[(n + (j.len() / 2) as i64) as usize]).abs(),
                _ => {
                    let x = self.harmonic(n as u32);
                    x.re.abs() + x.im.abs()
                }
            };
            if l != 0 && x > f64::EPSILON * size {
                return Err(format!(
                    "its harmonic {n} and the line {} Hz differ by no more than some rounding \
                     steps of the .hb frequencies: write these as exact multiples or further apart",
                    set.lines[l].f
                ));
            }
        }
        Ok(())
    }

    /// Peak phasor of harmonic `m` of a repeated waveform.
    fn harmonic(&self, m: u32) -> C64 {
        let m = f64::from(m);
        match &self.shape {
            Shape::Line(p, _) => {
                let t = self.from.1;
                let mut x = C64::ZERO;
                let mut piece = |dv: f64, tm: f64, d: f64| {
                    let a = PI * m * d / t;
                    let s = if a == 0.0 { 1.0 } else { fs_libm::sin(a) / a };
                    let e = back(m * tm / t);
                    x = C64::new(x.re + dv * s * e.re, x.im + dv * s * e.im);
                };
                for w in p.windows(2) {
                    if w[0].1 != w[1].1 {
                        let ((a, va), (b, vb)) = (w[0], w[1]);
                        piece(vb - va, 0.5 * (a + b), b - a);
                    }
                }
                // back to the first value at the end of the period
                if let (Some(a), Some(b)) = (p.first(), p.last())
                    && a.1 != b.1
                {
                    piece(a.1 - b.1, a.0, 0.0);
                }
                // -j x / (pi m)
                C64::new(x.im / (PI * m), -x.re / (PI * m))
            }
            Shape::Exp(e, t, _) => {
                let w = 2.0 * PI * m / t;
                let part = |td: f64, tau: f64| {
                    let (z, b) = (back(m * td / t), w * tau);
                    let d = 1.0 + b * b;
                    // z / (1 + j b)
                    C64::new((z.re + b * z.im) / d, (z.im - b * z.re) / d)
                };
                let x = part(e.td1, e.tau1).sub(part(e.td2, e.tau2));
                let s = (e.v2 - e.v1) / (PI * m);
                C64::new(s * x.im, -s * x.re)
            }
            _ => C64::ZERO,
        }
    }

    /// The share of the waveform's alternating part (rms) that `set` leaves out.
    pub fn rest(&self, set: &FreqSet) -> f64 {
        let half = |z: C64| 0.5 * (z.re * z.re + z.im * z.im);
        let kept = |k: &At| -> f64 {
            (harmonics(set, k).iter())
                .map(|&(m, _)| half(self.harmonic(m)))
                .sum()
        };
        let (all, out) = match &self.shape {
            Shape::Line(p, k) => {
                // Parseval, the mean taken out first
                let all: f64 = (p.windows(2))
                    .map(|w| {
                        let (a, b) = (w[0].1 - self.dc, w[1].1 - self.dc);
                        (w[1].0 - w[0].0) * (a * a + a * b + b * b) / 3.0
                    })
                    .sum();
                let all = all / self.from.1;
                (all, all - kept(k))
            }
            Shape::Exp(_, _, k) => {
                let there: std::collections::BTreeSet<u32> =
                    harmonics(set, k).iter().map(|h| h.0).collect();
                let out: f64 = (1..=EXP_TAIL)
                    .filter(|m| !there.contains(m))
                    .map(|m| half(self.harmonic(m)))
                    .sum();
                (out + kept(k), out)
            }
            Shape::Fm(kc, ks, _, j) => {
                let top = (j.len() / 2) as i64;
                // sidebands at the same frequency are one line, as in `series`: their
                // values add up, one at a negative frequency with the other sign (a sine), and
                // one at 0 Hz is 0
                let on: std::collections::BTreeMap<i64, (usize, bool)> =
                    (set.row(&kc.name, &ks.name, -top..=top).on.into_iter())
                        .map(|(n, l, back)| (n, (l, back)))
                        .collect();
                let sign = |back: bool| if back { -1.0 } else { 1.0 };
                let mut kept = std::collections::BTreeMap::<usize, f64>::new();
                let mut left = std::collections::BTreeMap::<Vec<i64>, f64>::new();
                for (n, j) in (-top..=top).zip(j) {
                    if let Some(&(l, back)) = on.get(&n) {
                        if l != 0 {
                            *kept.entry(l).or_default() += sign(back) * j;
                        }
                        continue;
                    }
                    let k: Vec<i64> = (kc.k.iter().zip(&ks.k))
                        .map(|(c, s)| i64::from(*c) + n * i64::from(*s))
                        .collect();
                    let Some(first) = k.iter().find(|k| **k != 0).map(|k| k.signum()) else {
                        continue;
                    };
                    let k = k.iter().map(|k| first * k).collect();
                    *left.entry(k).or_default() += sign(first < 0) * j;
                }
                let kept: f64 = kept.values().map(|x| x * x).sum();
                let out: f64 = left.values().map(|x| x * x).sum();
                (kept + out, out)
            }
            Shape::Const | Shape::Tones(_) => return 0.0,
        };
        if all > 0.0 {
            fs_spec::fmax(0.0, out / all).sqrt()
        } else {
            0.0
        }
    }

    /// The lines without which a smaller set would not have this source at all.
    pub fn first(&self) -> Vec<Vec<i32>> {
        match &self.shape {
            Shape::Const => Vec::new(),
            Shape::Tones(t) => t.iter().map(|t| t.0.k.clone()).collect(),
            Shape::Line(_, k) | Shape::Exp(_, _, k) => vec![k.k.clone()],
            Shape::Fm(kc, ks, ..) => (-1..=1)
                .map(|n| (kc.k.iter().zip(&ks.k)).map(|(c, s)| c + n * s).collect())
                .collect(),
        }
    }

    /// `(time, value)` as `.tran` has it, at a few times of a period: also where a short pulse
    /// is not at rest.
    pub fn probes(&self) -> Vec<(f64, f64)> {
        let mut t: Vec<f64> = [0.13, 0.41, 0.83]
            .map(|part| self.from.0 + part * self.from.1)
            .to_vec();
        match &self.shape {
            Shape::Line(p, _) => t.extend(p.windows(2).map(|w| 0.5 * (w[0].0 + w[1].0))),
            Shape::Exp(e, ..) => t.extend([e.td1 + 0.5 * e.tau1, 0.5 * (e.td1 + e.td2)]),
            _ => {}
        }
        let v = |t: f64| self.wave.as_ref().map_or(self.dc, |w| w.value(t));
        t.into_iter().map(|t| (t, v(t))).collect()
    }

    /// Size of the waveform.
    pub fn size(&self) -> f64 {
        let peak = |z: &C64| z.re.abs() + z.im.abs();
        self.dc.abs() + self.tones.iter().map(|t| peak(&t.1)).sum::<f64>()
    }
}

/// The harmonics of the line `k` that are lines of `set`, with these: also those far above the order
/// of their own tone that fall on another one's.
fn harmonics(set: &FreqSet, k: &At) -> Vec<(u32, usize)> {
    let none = vec![0; k.name.len()];
    (set.row(&none, &k.name, 1..=i64::from(u32::MAX))
        .on
        .into_iter())
    .map(|(m, l, _)| (m as u32, l))
    .collect()
}

/// Default time constants of EXP, as the source device has them.
fn exp_scale(c: &Circuit) -> f64 {
    let (tstop, tmax) = (c.analyses.iter())
        .find_map(|a| match a {
            fs_ir::Analysis::Tran { tstop, tmax, .. } => Some((Some(*tstop), *tmax)),
            _ => None,
        })
        .unwrap_or((None, None));
    fs_spec::wave::exp_scale(fs_spec::wave::lt_maxstep(tstop, tmax, c.options.maxstep))
}

/// The settled waveform of source `inst` on `set`, or why there is none.
pub(super) fn drive(c: &Circuit, set: &FreqSet, inst: u32) -> Result<Drive, String> {
    let s = c.instances[inst as usize].source.as_ref();
    let mut d = match s.and_then(|s| s.wave.as_ref()) {
        Some(w) => settled(w, exp_scale(c), set)?,
        None => Drive::constant(s.and_then(|s| s.dc).unwrap_or(0.0)),
    };
    d.inst = inst;
    Ok(d)
}

/// `h`: the default times of EXP.
fn settled(w: &Wave, h: f64, set: &FreqSet) -> Result<Drive, String> {
    let mut d = Drive::constant(0.0);
    let wave = match w.kind {
        WaveKind::Pulse => Waveform::pulse(&w.args, w.ncycles),
        WaveKind::Sin => Waveform::sin(&w.args, w.ncycles),
        WaveKind::Exp => Waveform::exp(&w.args, h),
        WaveKind::Pwl => Waveform::pwl(&w.pwl),
        WaveKind::Sffm => Waveform::sffm(&w.args),
        WaveKind::Tones => Waveform::tones(&w.args),
        WaveKind::Fra => return Err("the stimulus of a .fra analysis does not repeat".into()),
        WaveKind::File => return Err("a wavefile does not repeat".into()),
    }
    .map_err(|e| e.message)?;
    // the line of a frequency, never 0 Hz
    let line = |f: f64, what: &str| {
        let Some(l) = set.find(f).filter(|_| f > 0.0) else {
            if set.several(f) {
                return Err(format!(
                    "its {what} {f:e} Hz is as close to several .hb frequencies: they are too \
                     close to each other to tell which one it is"
                ));
            }
            return Err(format!(
                "its {what} {f:e} Hz is none of the .hb frequencies"
            ));
        };
        let line = &set.lines[l];
        Ok(At {
            k: line.k.clone(),
            name: line.names[0].clone(),
        })
    };
    match &wave {
        Waveform::Sin(s) => {
            d.dc = s.vo;
            if s.va != 0.0
                && let Some(end) = s.end()
            {
                d.before = Some(("swings".into(), end - s.td));
                return d.end(wave, "a SINE that ends after Ncycles", end);
            }
            if s.va != 0.0 && s.theta != 0.0 {
                if s.theta < 0.0 {
                    return Err("a SINE with a negative Theta grows without end".into());
                }
                let end = s.td + 2.0 * EXP_DECAYED / s.theta;
                // until 1e-3 of the swing are left
                d.before = Some(("swings".into(), fs_libm::log(1e3) / s.theta));
                return d.end(wave, "a damped SINE (Theta)", end);
            }
            if s.va != 0.0 {
                let k = line(s.freq, "frequency")?;
                // whole turns of the delay are taken out first
                let turns = s.freq * s.td;
                let ph = s.phi * (PI / 180.0) - 2.0 * PI * (turns - turns.floor());
                d.shape = Shape::Tones(vec![(k, sine(s.va, ph))]);
                d.from = (fs_spec::fmax(0.0, s.td), 1.0 / s.freq);
            }
        }
        Waveform::Tones(s) => {
            d.dc = s.vo;
            let mut all = Vec::with_capacity(s.tones.len());
            let mut low = f64::INFINITY;
            // (the sidebands of `am=` with their distance from the carrier)
            let from = w.pwl.iter().map(Some).chain(std::iter::repeat(None));
            for (t, from) in s.tones.iter().zip(from) {
                let by_index = match from {
                    Some(&(c, off)) if off != 0.0 && c + off == t.freq => {
                        let m = line(off.abs(), "fam").ok();
                        (m.zip(line(c, "tone").ok()))
                            .map(|(m, c)| c.plus(&m, if off < 0.0 { -1 } else { 1 }))
                            .filter(|k| set.index(&k.k).is_some())
                    }
                    _ => None,
                };
                let k = match by_index {
                    Some(k) => k,
                    None => line(t.freq, "tone")?,
                };
                if let Some(&(c, off)) = from
                    && off != 0.0
                    && line(c, "tone").is_ok_and(|c| c.k == k.k)
                {
                    return Err(format!(
                        "its sidebands fam= {:e} Hz beside {c:e} Hz are none of the .hb frequencies",
                        off.abs()
                    ));
                }
                all.push((k, sine(t.va, t.phi * (PI / 180.0))));
                low = fs_spec::fmin(low, t.freq);
            }
            if !all.is_empty() {
                d.from = (0.0, 1.0 / low);
                d.shape = Shape::Tones(all);
            }
        }
        Waveform::Pulse(p) => {
            d.dc = p.v1;
            if p.v1 != p.v2 {
                let once = p.td + p.tr + p.ton + p.tf;
                d.before = Some((format!("is not at {}", p.v1), p.tr + p.ton + p.tf));
                let Some(per) = p.per else {
                    return d.end(wave, "a PULSE without Tperiod", once);
                };
                if let Some(n) = p.ncycles {
                    let end = once + n * per;
                    d.before = Some(("repeats".into(), end - p.td));
                    return d.end(wave, "a PULSE that ends after Ncycles", end);
                }
                let mut at = p.td;
                let mut pts = vec![(at, p.v1)];
                for (dt, v) in [(p.tr, p.v2), (p.ton, p.v2), (p.tf, p.v1)] {
                    at += dt;
                    pts.push((at, v));
                }
                // the corners add up to the period within rounding
                pts.push((fs_spec::fmax(at, p.td + per), p.v1));
                d.pieces(pts, per, line(1.0 / per, "repetition rate")?);
            }
        }
        Waveform::Pwl(p) => {
            let (first, last) = (p.pts[0], p.pts[p.pts.len() - 1]);
            d.dc = first.1;
            if p.pts.iter().any(|q| q.1 != first.1) {
                if w.pwl_repeat != Some(PwlRepeat::Forever) {
                    d.before = other_state(&p.pts);
                    return d.end(wave, "a PWL without REPEAT FOREVER", last.0);
                }
                if first.0 != 0.0 || last.0 <= 0.0 {
                    return Err("a repeated PWL must start at time 0".into());
                }
                d.pieces(
                    p.pts.clone(),
                    last.0,
                    line(1.0 / last.0, "repetition rate")?,
                );
            }
        }
        Waveform::Exp(e) => {
            d.dc = e.v1;
            if e.v1 != e.v2 {
                let Some(t) = e.period else {
                    if e.tau1 <= 0.0 || e.tau2 <= 0.0 {
                        return Err("an EXP with a negative time constant has no end value".into());
                    }
                    let gone = 2.0 * EXP_DECAYED * fs_spec::fmax(e.tau1, e.tau2);
                    let end = fs_spec::fmax(e.td1, e.start2()) + gone;
                    d.before = Some((format!("goes to {}", e.v2), e.start2() - e.td1));
                    return d.end(wave, "an EXP without a period (7th value)", end);
                };
                if e.td1 < 0.0 || e.td2 <= 0.0 || e.tau1 <= 0.0 || e.tau2 <= 0.0 {
                    return Err("an EXP with a negative time has no settled waveform".into());
                }
                d.dc += (e.v2 - e.v1) * (e.td2 - e.td1 + e.tau2 - e.tau1) / t;
                d.from = (0.0, t);
                d.shape = Shape::Exp(e.clone(), t, line(1.0 / t, "repetition rate")?);
            }
        }
        Waveform::Sffm(s) => {
            d.dc = s.vo;
            if s.va != 0.0 && (s.fc != 0.0 || (s.mdi != 0.0 && s.fs != 0.0)) {
                if s.mdi.abs() > MAX_MDI {
                    return Err(format!("its modulation index is above {MAX_MDI}"));
                }
                let none = At {
                    k: vec![0; set.base.len()],
                    name: vec![0; set.tones.len()],
                };
                let kc = if s.fc == 0.0 {
                    none.clone()
                } else {
                    line(s.fc, "carrier")?
                };
                let (ks, j) = if s.mdi == 0.0 || s.fs == 0.0 {
                    (none, vec![1.0])
                } else {
                    (line(s.fs, "modulation")?, bessel(s.mdi))
                };
                d.from = (0.0, 1.0 / if s.fc == 0.0 { s.fs } else { s.fc });
                d.shape = Shape::Fm(kc, ks, s.va, j);
            }
        }
        Waveform::Fra(_) | Waveform::File(_) => {
            return Err("the stimulus of a .fra analysis does not repeat".into());
        }
    }
    d.wave = Some(wave);
    d.unclear(set)?;
    d.tones = d.series(set);
    Ok(d)
}

/// The longest time that a PWL which ends stands still at a value that is neither its first nor
/// its last (a supply that is on for a while); one that comes back to its first value: the whole
/// time it is away. A ramp to the final value is a start, no state of its own.
fn other_state(pts: &[(f64, f64)]) -> Option<(String, f64)> {
    let (first, last) = (pts.first()?.1, pts.last()?.1);
    if first == last {
        let from = pts.iter().rposition(|p| p.1 != first)? + 1;
        let to = pts.iter().position(|p| p.1 != first)?;
        let time = pts[from].0 - pts[to.saturating_sub(1)].0;
        return Some((format!("is not at {first}"), time));
    }
    let mut best: Option<(f64, f64)> = None;
    let mut at = 0;
    for (k, p) in pts.iter().enumerate() {
        if p.1 != pts[at].1 {
            at = k;
        }
        let time = p.0 - pts[at].0;
        if p.1 != first && p.1 != last && time > best.map_or(0.0, |b| b.1) {
            best = Some((p.1, time));
        }
    }
    best.map(|(v, time)| (format!("stays at {v}"), time))
}

impl Drive {
    fn constant(dc: f64) -> Drive {
        Drive {
            inst: 0,
            dc,
            tones: Vec::new(),
            rows: Vec::new(),
            ended: None,
            before: None,
            shape: Shape::Const,
            wave: None,
            from: (0.0, 1.0),
        }
    }

    /// The value that `wave` keeps after `end`, by its own law well after it.
    fn end(mut self, wave: Waveform, what: &'static str, end: f64) -> Result<Drive, String> {
        let late = 2.0 * fs_spec::fmax(end, 0.0) + 1.0;
        if !late.is_finite() {
            return Err(format!("{what} whose end is not finite"));
        }
        self.dc = wave.value(late);
        self.from = (late, 1.0);
        self.wave = Some(wave);
        self.ended = Some(what);
        Ok(self)
    }

    fn pieces(&mut self, pts: Vec<(f64, f64)>, t: f64, k: At) {
        let area: f64 = (pts.windows(2))
            .map(|w| (w[1].0 - w[0].0) * 0.5 * (w[0].1 + w[1].1))
            .sum();
        self.dc = area / t;
        self.from = (pts[0].0, t);
        self.shape = Shape::Line(pts, k);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wave(kind: WaveKind, args: &[f64], pwl: &[(f64, f64)]) -> Wave {
        Wave {
            kind,
            args: args.to_vec(),
            ncycles: None,
            pwl: pwl.to_vec(),
            pwl_repeat: (!pwl.is_empty()).then_some(PwlRepeat::Forever),
            samples: None,
        }
    }

    /// `2/T integral v(t) exp(-j 2 pi f t) dt` over a settled period from `from`, by Simpson's
    /// rule between the corners.
    fn integral(d: &Drive, corners: &[f64], period: f64, f: f64) -> C64 {
        let v = |t: f64| {
            let Some(w) = &d.wave else { return 0.0 };
            w.value(t)
        };
        let n = 4000;
        let mut z = C64::ZERO;
        for c in corners.windows(2) {
            let h = (c[1] - c[0]) / f64::from(n);
            for k in 0..=n {
                // not on a corner itself: a jump belongs to the piece it bounds
                let at = f64::from(k).clamp(1e-6, f64::from(n) - 1e-6);
                let t = c[0] + at * h;
                let s = if k == 0 || k == n {
                    1.0
                } else if k % 2 == 1 {
                    4.0
                } else {
                    2.0
                };
                let e = back(f * t);
                let a = s * h / 3.0 * 2.0 / period * v(t);
                z = C64::new(z.re + a * e.re, z.im + a * e.im);
            }
        }
        z
    }

    fn same(d: &Drive, set: &FreqSet, corners: &[f64], period: f64) {
        let mean = 0.5 * integral(d, corners, period, 0.0).re;
        let size = d.size();
        assert!((mean - d.dc).abs() < 1e-7 * size, "{mean} {}", d.dc);
        for l in 1..set.lines.len() {
            let want = integral(d, corners, period, set.lines[l].f);
            let got = (d.tones.iter())
                .find(|t| t.0 == l)
                .map_or(C64::ZERO, |t| t.1);
            let e = got.sub(want);
            assert!(
                e.re.abs() + e.im.abs() < 1e-7 * size,
                "{:e} Hz: {got:?} {want:?}",
                set.lines[l].f
            );
        }
    }

    /// Every series against the integral over the waveform that `.tran` has.
    #[test]
    fn series_are_the_waveforms() {
        let set = FreqSet::new(&[1e6], &[9], 9, &[4]).unwrap();
        let us = 1e-6;
        // edges, delay, duty
        let w = wave(
            WaveKind::Pulse,
            &[1.0, -2.0, 0.13e-6, 1e-8, 0.2e-6, 0.3e-6, us],
            &[],
        );
        let d = settled(&w, 1e-9, &set).unwrap();
        let c = [0.13e-6, 0.14e-6, 0.44e-6, 0.64e-6, 1.13e-6];
        same(&d, &set, &c, us);
        // at the second harmonic of the tone: only every other line
        let w = wave(
            WaveKind::Pulse,
            &[0.0, 1.0, 0.0, 1e-9, 1e-9, 0.1e-6, 0.5e-6],
            &[],
        );
        let d = settled(&w, 1e-9, &set).unwrap();
        assert!(d.tones.iter().all(|t| set.lines[t.0].k[0] % 2 == 0));
        let c = [
            0.0, 1e-9, 0.101e-6, 0.102e-6, 0.5e-6, 0.501e-6, 0.601e-6, 0.602e-6, us,
        ];
        same(&d, &set, &c, us);
        // straight pieces with a jump inside and one at the end
        let p = [
            (0.0, 0.5),
            (0.2e-6, 2.0),
            (0.2e-6, -1.0),
            (0.7e-6, 0.0),
            (us, 1.5),
        ];
        let d = settled(&wave(WaveKind::Pwl, &[], &p), 1e-9, &set).unwrap();
        same(&d, &set, &[0.0, 0.2e-6, 0.7e-6, us], us);
        // EXP: the tails of the pulses before are in the settled period
        let e = [0.2, 1.2, 0.1e-6, 0.3e-6, 0.5e-6, 0.8e-6, us];
        let d = settled(&wave(WaveKind::Exp, &e, &[]), 1e-9, &set).unwrap();
        same(&d, &set, &[80e-6, 80.1e-6, 80.5e-6, 81e-6], us);
    }

    /// SFFM on one tone (carrier = fourth harmonic, modulation = the tone) and on two.
    #[test]
    fn sffm_sidebands() {
        let set = FreqSet::new(&[1e6], &[40], 40, &[4]).unwrap();
        for m in [0.0, 0.5, 5.0, -3.0] {
            let w = wave(WaveKind::Sffm, &[0.3, 2.0, 4e6, m, 1e6], &[]);
            let d = settled(&w, 1e-9, &set).unwrap();
            same(&d, &set, &[0.0, 0.25e-6, 0.5e-6, 0.75e-6, 1e-6], 1e-6);
            assert!(d.rest(&set) < 1e-6, "{}", d.rest(&set));
        }
        let set = FreqSet::new(&[100e6, 1e6], &[1, 6], 7, &[4, 4]).unwrap();
        let w = wave(WaveKind::Sffm, &[0.0, 1.0, 100e6, 1.0, 1e6], &[]);
        let d = settled(&w, 1e-9, &set).unwrap();
        let at = |f: f64| {
            let l = set.find(f).unwrap();
            d.tones.iter().find(|t| t.0 == l).unwrap().1
        };
        // J0(1), J1(1), J2(1): Abramowitz and Stegun, table 9.1
        for (f, j) in [
            (100e6, 0.765_197_686_557_966_6),
            (101e6, 0.440_050_585_744_933_5),
            (99e6, -0.440_050_585_744_933_5),
            (98e6, 0.114_903_484_931_900_5),
        ] {
            let x = at(f);
            assert!(x.re.abs() < 1e-14 && (x.im + j).abs() < 1e-14, "{f} {x:?}");
        }
    }

    /// The share of sidebands that fold onto each other, against the integral over the
    /// waveform: `sin(0.6 sin b)` has odd lines only, of twice the size of one sideband.
    #[test]
    fn rest_of_folded_sidebands() {
        for (order, fc, m) in [(2, 0.0, 0.6), (3, 1e6, 0.9), (4, 2e6, -2.0), (3, 3e6, 1.5)] {
            let set = FreqSet::new(&[1e6], &[order], order, &[4]).unwrap();
            let w = wave(WaveKind::Sffm, &[0.0, 1.0, fc, m, 1e6], &[]);
            let d = settled(&w, 1e-9, &set).unwrap();
            let all = 256;
            let at = |i: i32| 2.0 * PI * f64::from(i) / f64::from(all);
            let v: Vec<f64> = (0..all)
                .map(|i| fs_libm::sin(fc / 1e6 * at(i) + m * fs_libm::sin(at(i))))
                .collect();
            let mean = v.iter().sum::<f64>() / f64::from(all);
            let kept = |k: i32| {
                let part = |f: &dyn Fn(f64) -> f64| {
                    let sum: f64 = (0..all)
                        .zip(&v)
                        .map(|(i, v)| v * f(at(i) * f64::from(k)))
                        .sum();
                    2.0 * sum / f64::from(all)
                };
                let (a, b) = (part(&fs_libm::cos), part(&fs_libm::sin));
                0.5 * (a * a + b * b)
            };
            let power: f64 =
                v.iter().map(|v| (v - mean) * (v - mean)).sum::<f64>() / f64::from(all);
            let left = power - (1..=order as i32).map(kept).sum::<f64>();
            let want = (left / power).sqrt();
            let is = d.rest(&set);
            assert!(
                (is - want).abs() < 1e-7 && want > 0.01,
                "{fc} {m}: {is} {want}"
            );
        }
    }

    /// The share left out: a square wave has `8 / pi^2 / m^2` of its power in the odd line `m`.
    #[test]
    fn rest_of_a_square_wave() {
        let set = FreqSet::new(&[1e6], &[15], 15, &[4]).unwrap();
        let a = [-1.0, 1.0, 0.0, 1e-15, 1e-15, 0.5e-6 - 1e-15, 1e-6];
        let d = settled(&wave(WaveKind::Pulse, &a, &[]), 1e-9, &set).unwrap();
        let kept: f64 = (0..8)
            .map(|k| 1.0 / f64::from((2 * k + 1) * (2 * k + 1)))
            .sum();
        let want = (1.0 - 8.0 / PI / PI * kept).sqrt();
        assert!(
            (d.rest(&set) - want).abs() < 1e-6,
            "{} {want}",
            d.rest(&set)
        );
    }

    /// The value a source keeps, exactly as `.tran` has it; refused only without one.
    #[test]
    fn what_ends_is_its_final_value() {
        let set = FreqSet::new(&[1e6], &[15], 15, &[4]).unwrap();
        let why = |w: &Wave| settled(w, 1e-9, &set).err().unwrap_or_default();
        let pulse = |a: &[f64]| wave(WaveKind::Pulse, a, &[]);
        let sin = |a: &[f64]| wave(WaveKind::Sin, a, &[]);
        let ends = |w: &Wave, what: &str, value: f64| {
            let d = settled(w, 1e-9, &set).unwrap();
            assert!(d.ended.is_some_and(|e| e.contains(what)), "{:?}", d.ended);
            assert!(d.dc == value && d.tones.is_empty() && d.first().is_empty());
            assert!(d.probes().iter().all(|p| p.1 == value), "{:?}", d.probes());
            assert!(d.rest(&set) == 0.0);
        };
        let one = [0.5, 1.0, 0.0, 1e-9, 1e-9, 1e-7];
        ends(&pulse(&one), "without Tperiod", 0.5);
        let n = [0.5, 1.0, 0.0, 1e-9, 1e-9, 1e-7, 3e-7, 5.0];
        ends(&pulse(&n), "Ncycles", 0.5);
        // vertical edge at the end: the value after it
        let mut p = wave(WaveKind::Pwl, &[], &[(0.0, 0.0), (1e-6, 1.0), (1e-6, 3.3)]);
        p.pwl_repeat = None;
        ends(&p, "REPEAT FOREVER", 3.3);
        let e = [0.0, 1.0, 0.0, 1e-7, 3e-7, 1e-7];
        ends(&wave(WaveKind::Exp, &e, &[]), "period", 0.0);
        ends(&sin(&[0.3, 1.0, 1e6, 0.0, 1e5]), "damped", 0.3);
        // a quarter of a cycle: held at the peak
        let q = Waveform::sin(&[0.3, 1.0, 1e6, 0.0, 0.0, 0.0, 0.25], None).unwrap();
        ends(
            &sin(&[0.3, 1.0, 1e6, 0.0, 0.0, 0.0, 0.25]),
            "Ncycles",
            q.value(1.0),
        );
        assert!((q.value(1.0) - 1.3).abs() < 1e-12);
        // these have none
        assert!(why(&sin(&[0.0, 1.0, 1e6, 0.0, -1e5])).contains("grows"));
        let e = [0.0, 1.0, 0.0, -1e-7, 3e-7, 1e-7];
        assert!(why(&wave(WaveKind::Exp, &e, &[])).contains("negative time constant"));
        let other = [0.0, 1.0, 0.0, 1e-9, 1e-9, 1e-7, 3e-7];
        assert!(why(&pulse(&other)).contains("none of the .hb"));
        // a constant one is a DC source
        let d = settled(&pulse(&[2.0, 2.0, 0.0, 1e-9, 1e-9]), 1e-9, &set).unwrap();
        assert!(d.dc == 2.0 && d.tones.is_empty() && d.ended.is_none());
    }
}

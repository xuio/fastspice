//! LTspice `.fra` analysis and `@` FRA device (tier F1): the frequency grid, the tone
//! groups, the segment schedule, the stimulus, the DFT estimator and the loop margins.
//!
//! Semantics from black-box LTspice 17.2.4 probes (`tests/decks/fra/`):
//! - grid: `fstart * 2^(k/oct)`, k >= 0, below `fend`; below `fcoarse` only whole octaves;
//!   `fend` appended unless a grid point hits it; `flist` values merged in.
//! - groups (`nmax`): from the lowest unused point upward, a base takes its doubling chain
//!   (f, 2f, 4f, ... grid points) while the group stays within `floor(nmax(f))` of every member.
//! - schedule: groups in DESCENDING base frequency, back to back from `delay`; a segment lasts
//!   `tsettle + 0.08 T_hi (+ min(0.25 T_hi, tsettle) on the first) + N T_base`,
//!   `N = max(1, ceil(tavgmin * f_base))`; the phase runs on continuously across segments.
//! - stimulus: `A * sum_m sin(m theta)`, `A = pp(f_base)/2 / max_x |sum_m sin(m x)|`.
//! - estimator: rectangular DFT over the last `N T_base` of the segment (exact integral of the
//!   piecewise-linear trace), gain = X_out / X_in. In a circuit with a clock (`Schedule::tsw`)
//!   of the running mean over one clock period, with a step cap of 1/100 of it.
//!
//! Known black-box gaps (documented, not reproduced): LTspice's first (highest-frequency) point
//! is biased (0.22 dB / 1.5 deg on p1, about 1 dB / 9 deg in zm mode); the start phase of
//! multi-tone segments; the gain-margin frequency interpolation (0.07 % on probe a_gm).

use crate::defaults::{
    FRA_FIRST_PERIODS, FRA_OCT, FRA_PP0, FRA_STEPS_PER_PERIOD, FRA_TAIL_PERIODS,
    FRA_TSETTLE_PERIODS,
};
use crate::{fmax, fmin};
use std::f64::consts::PI;

/// Relative tolerance for "the same frequency" (grid hit on `fend`, `flist` duplicates, octave
/// chains) and for whole-number tests on products of decimal inputs.
const REL_TOL: f64 = 1e-6;

/// The device parameters as written (front end: `@name out in [zm] key=value ...`).
#[derive(Clone, Debug, PartialEq)]
pub struct FraParams {
    pub fstart: f64,
    pub fend: f64,
    pub oct: f64,
    pub fcoarse: Option<f64>,
    pub flist: Vec<f64>,
    /// `nmax`: one value (constant) or `f n f n ...` pairs (log-frequency interpolation).
    pub nmax: Vec<f64>,
    pub pp0: f64,
    pub pp1: Option<f64>,
    pub f0: Option<f64>,
    pub f1: Option<f64>,
    pub tavgmin: f64,
    pub tsettle: Option<f64>,
    pub delay: f64,
}

impl FraParams {
    /// Defaults for everything but the required `fstart` / `fend`.
    pub fn new(fstart: f64, fend: f64) -> Self {
        FraParams {
            fstart,
            fend,
            oct: FRA_OCT.value,
            fcoarse: None,
            flist: Vec::new(),
            nmax: Vec::new(),
            pp0: FRA_PP0.value,
            pp1: None,
            f0: None,
            f1: None,
            tavgmin: 0.0,
            tsettle: None,
            delay: 0.0,
        }
    }

    fn check(&self) -> Result<(), String> {
        let pos = |x: f64| x > 0.0 && x.is_finite();
        let nonneg = |x: f64| x >= 0.0 && x.is_finite();
        if !pos(self.fstart) || !pos(self.fend) {
            return Err("fstart and fend must be positive".into());
        }
        if !(self.fend >= self.fstart) {
            return Err("fend must not be below fstart".into());
        }
        if !pos(self.oct) {
            return Err("oct must be positive".into());
        }
        if !pos(self.pp0) || self.pp1.is_some_and(|x| !pos(x)) {
            return Err("pp0 and pp1 must be positive".into());
        }
        if [self.f0, self.f1, self.fcoarse]
            .into_iter()
            .flatten()
            .any(|x| !pos(x))
        {
            return Err("f0, f1 and fcoarse must be positive".into());
        }
        if self.flist.iter().any(|&x| !pos(x)) {
            return Err("flist values must be positive".into());
        }
        if !nonneg(self.tavgmin) || !nonneg(self.delay) || self.tsettle.is_some_and(|x| !nonneg(x))
        {
            return Err("tavgmin, tsettle and delay must not be negative".into());
        }
        match self.nmax.len() {
            0 => {}
            1 => {
                if !(self.nmax[0] >= 1.0 && self.nmax[0].is_finite()) {
                    return Err("nmax must be at least 1".into());
                }
            }
            n if n % 2 == 0 => {
                let ok = self.nmax.chunks(2).all(|p| pos(p[0]) && p[1].is_finite())
                    && self
                        .nmax
                        .chunks(2)
                        .collect::<Vec<_>>()
                        .windows(2)
                        .all(|w| w[1][0] > w[0][0]);
                if !ok {
                    return Err("nmax list must be increasing frequency/value pairs".into());
                }
            }
            _ => return Err("nmax list must hold frequency/value pairs".into()),
        }
        Ok(())
    }

    /// Peak-to-peak stimulus amplitude at `f`: `pp0` below `f0`, `pp1` above `f1`, log-log
    /// interpolation between (probe f_pp01); `pp0` alone is constant.
    pub fn pp(&self, f: f64) -> f64 {
        let (Some(pp1), Some(f0), Some(f1)) = (self.pp1, self.f0, self.f1) else {
            return self.pp0;
        };
        if !(f1 > f0) || f <= f0 {
            return if f >= f1 { pp1 } else { self.pp0 };
        }
        if f >= f1 {
            return pp1;
        }
        let a = (fs_libm::log(f) - fs_libm::log(f0)) / (fs_libm::log(f1) - fs_libm::log(f0));
        fs_libm::exp(fs_libm::log(self.pp0) + a * (fs_libm::log(pp1) - fs_libm::log(self.pp0)))
    }

    /// Largest group size at `f` (`floor(nmax(f))`, at least 1).
    pub fn nmax_at(&self, f: f64) -> usize {
        let v = match self.nmax.len() {
            0 => 1.0,
            1 => self.nmax[0],
            _ => {
                let p: Vec<(f64, f64)> = self.nmax.chunks(2).map(|c| (c[0], c[1])).collect();
                let n = p.len();
                if f <= p[0].0 {
                    p[0].1
                } else if f >= p[n - 1].0 {
                    p[n - 1].1
                } else {
                    let i = p.iter().rposition(|q| q.0 <= f).unwrap_or(0).min(n - 2);
                    let (fa, va) = p[i];
                    let (fb, vb) = p[i + 1];
                    let a = (fs_libm::log(f) - fs_libm::log(fa))
                        / (fs_libm::log(fb) - fs_libm::log(fa));
                    va + a * (vb - va)
                }
            }
        };
        let v = floor_tol(v);
        if v >= 1.0 { v as usize } else { 1 }
    }

    /// The analysis frequencies, ascending.
    pub fn grid(&self) -> Vec<f64> {
        let mut g = Vec::new();
        let mut k: u32 = 0;
        loop {
            let e = k as f64 / self.oct;
            let f = self.fstart * fs_libm::pow(2.0, e);
            if !(f < self.fend * (1.0 - REL_TOL)) {
                break;
            }
            let octave = (e - f64::round(e)).abs() <= REL_TOL;
            if octave || !self.fcoarse.is_some_and(|c| f < c * (1.0 - REL_TOL)) {
                g.push(f);
            }
            k += 1;
        }
        g.push(self.fend);
        for &f in &self.flist {
            if !g.iter().any(|&x| same(x, f)) {
                g.push(f);
            }
        }
        g.sort_by(f64::total_cmp);
        g
    }

    /// The tone groups (indices into `grid`), each ascending, in schedule order (descending base).
    pub fn groups(&self, grid: &[f64]) -> Vec<Vec<usize>> {
        let mut used = vec![false; grid.len()];
        let mut groups = Vec::new();
        for i in 0..grid.len() {
            if used[i] {
                continue;
            }
            used[i] = true;
            let mut grp = vec![i];
            let mut cap = self.nmax_at(grid[i]);
            loop {
                let want = 2.0 * grid[*grp.last().unwrap_or(&i)];
                let Some(j) = (0..grid.len()).find(|&j| !used[j] && same(grid[j], want)) else {
                    break;
                };
                let c = cap.min(self.nmax_at(grid[j]));
                if grp.len() + 1 > c {
                    break;
                }
                cap = c;
                used[j] = true;
                grp.push(j);
            }
            groups.push(grp);
        }
        groups.reverse();
        groups
    }

    /// The segment schedule.
    pub fn schedule(&self) -> Result<Schedule, String> {
        self.check()?;
        let grid = self.grid();
        let tsettle = self
            .tsettle
            .unwrap_or(FRA_TSETTLE_PERIODS.value / self.fend);
        let mut segs = Vec::new();
        let mut t = self.delay;
        let mut theta = 0.0;
        for (k, grp) in self.groups(&grid).into_iter().enumerate() {
            let fbase = grid[grp[0]];
            let mults: Vec<u32> = grp
                .iter()
                .map(|&j| f64::round(grid[j] / fbase) as u32)
                .collect();
            let fhi = fbase * f64::from(*mults.last().unwrap_or(&1));
            let thi = 1.0 / fhi;
            let mut extra = FRA_TAIL_PERIODS.value * thi;
            if k == 0 {
                extra += fmin(FRA_FIRST_PERIODS.value * thi, tsettle);
            }
            let nper = fmax(ceil_tol(self.tavgmin * fbase), 1.0);
            let len = tsettle + extra + nper / fbase;
            let tones = grp
                .iter()
                .zip(&mults)
                .map(|(&j, &m)| Tone {
                    mult: m,
                    freq: grid[j],
                    pp: self.pp(grid[j]),
                })
                .collect();
            let amp = self.pp(fbase) / 2.0 / peak_sum(&mults);
            segs.push(Segment {
                t0: t,
                t1: t + len,
                fbase,
                theta0: theta,
                amp,
                nper,
                tones,
            });
            theta = wrap(theta + 2.0 * PI * fbase * len);
            t += len;
        }
        Ok(Schedule { segs, tsw: 0.0 })
    }
}

/// Floor/ceil that treat a value within `REL_TOL` of an integer as that integer (`tavgmin *
/// f` of decimal inputs: 3m * 8k = 24.000000000000004 is 24 periods in LTspice, probe a_tavg).
fn floor_tol(x: f64) -> f64 {
    let r = x.round();
    if (x - r).abs() <= REL_TOL * fmax(r.abs(), 1.0) {
        r
    } else {
        x.floor()
    }
}

fn ceil_tol(x: f64) -> f64 {
    let r = x.round();
    if (x - r).abs() <= REL_TOL * fmax(r.abs(), 1.0) {
        r
    } else {
        x.ceil()
    }
}

fn same(a: f64, b: f64) -> bool {
    (a - b).abs() <= REL_TOL * fmax(a.abs(), b.abs())
}

fn wrap(x: f64) -> f64 {
    let y = x % (2.0 * PI);
    if y < 0.0 { y + 2.0 * PI } else { y }
}

/// `max_x |sum_m sin(m x)|` (1 for a single tone): a dense scan plus a golden-section refinement
/// (deterministic; 2.23255 for {1, 2, 4}, probe c_nmax3: amplitude 0.0022399 measured).
pub fn peak_sum(mults: &[u32]) -> f64 {
    if mults.len() <= 1 {
        return 1.0;
    }
    let f = |x: f64| -> f64 {
        mults
            .iter()
            .map(|&m| fs_libm::sin(f64::from(m) * x))
            .sum::<f64>()
            .abs()
    };
    const N: usize = 1 << 14;
    let dx = 2.0 * PI / N as f64;
    let (mut best, mut bx) = (0.0, 0.0);
    for i in 0..N {
        let x = i as f64 * dx;
        let v = f(x);
        if v > best {
            best = v;
            bx = x;
        }
    }
    let (mut a, mut b) = (bx - dx, bx + dx);
    let g = (5f64.sqrt() - 1.0) / 2.0;
    for _ in 0..60 {
        let c = b - g * (b - a);
        let d = a + g * (b - a);
        if f(c) > f(d) {
            b = d;
        } else {
            a = c;
        }
    }
    fmax(best, f((a + b) / 2.0))
}

/// One tone of a segment.
#[derive(Clone, Debug, PartialEq)]
pub struct Tone {
    /// Multiple of the segment's base frequency.
    pub mult: u32,
    /// The grid frequency (the raw's axis value).
    pub freq: f64,
    /// Peak-to-peak amplitude at `freq` (the raw's stimulus column).
    pub pp: f64,
}

/// One stimulus segment `[t0, t1)`.
#[derive(Clone, Debug, PartialEq)]
pub struct Segment {
    pub t0: f64,
    pub t1: f64,
    pub fbase: f64,
    /// Phase at `t0` (rad, in [0, 2 pi)).
    pub theta0: f64,
    /// Peak amplitude of each tone.
    pub amp: f64,
    /// Base periods in the analysis window.
    pub nper: f64,
    pub tones: Vec<Tone>,
}

impl Segment {
    /// The highest tone's period.
    pub fn t_hi(&self) -> f64 {
        1.0 / (self.fbase * f64::from(self.tones.last().map_or(1, |t| t.mult)))
    }

    /// The analysis window `[t1 - N T_base, t1]`.
    pub fn window(&self) -> (f64, f64) {
        (self.t1 - self.nper / self.fbase, self.t1)
    }

    /// The two frequencies nearest to `tone` that hold a whole number of periods in the window
    /// and are no tone of the segment: what the window shows there is not the response to the
    /// stimulus (switching jitter, a loop that has not settled, a loop that is not linear).
    pub fn beside(&self, tone: &Tone) -> [f64; 2] {
        let n = |t: &Tone| self.nper as i64 * i64::from(t.mult);
        let near = (1..).flat_map(|d| [n(tone) - d, n(tone) + d]);
        let mut free = near.filter(|&k| k > 0 && !self.tones.iter().any(|t| n(t) == k));
        let mut next = || free.next().unwrap_or(1) as f64 * self.fbase / self.nper;
        [next(), next()]
    }

    /// The step cap inside the segment.
    pub fn cap(&self) -> f64 {
        self.t_hi() / FRA_STEPS_PER_PERIOD.value
    }

    fn value(&self, t: f64) -> f64 {
        let th = self.theta0 + 2.0 * PI * self.fbase * (t - self.t0);
        self.amp
            * self
                .tones
                .iter()
                .map(|tn| fs_libm::sin(f64::from(tn.mult) * th))
                .sum::<f64>()
    }
}

/// A device's stimulus schedule (segments ascending in time, descending in frequency).
#[derive(Clone, Debug, PartialEq)]
pub struct Schedule {
    pub segs: Vec<Segment>,
    /// The switching period of the circuit (0: none known), set for a `.fra` card only.
    /// It caps the step ([`Schedule::cap`]) and the analysis averages over it ([`dft_avg`]).
    pub tsw: f64,
}

const ENC_VERSION: f64 = 1.0;

impl Schedule {
    /// The step cap inside segment `i`: also 1/100 of the switching period. At the
    /// step control's own steps the switching instants scatter by about 0.1 ns, more than a
    /// small tone moves them.
    pub fn cap(&self, i: usize) -> f64 {
        let c = self.segs[i].cap();
        if self.tsw > 0.0 {
            fmin(c, self.tsw / FRA_STEPS_PER_PERIOD.value)
        } else {
            c
        }
    }

    /// End of the last segment (the device's analysis end).
    pub fn end(&self) -> f64 {
        self.segs.last().map_or(0.0, |s| s.t1)
    }

    /// Stimulus value at `t` (0 outside the schedule). Every segment is closed at its end
    /// (`(t0, t1]`, the first one `[t0, t1]`): the segment end is a breakpoint and the last
    /// sample of the segment's closed analysis window `[t1 - N T, t1]`, so the solution there
    /// must still see that segment's tone. The next segment's amplitude (pp0/pp1 interpolation
    /// changes it per segment) takes over on the first step after `t1`; were it already
    /// applied at `t1`, the window's last interval would interpolate towards a sample of the
    /// other amplitude (f_pp01: 0.2-0.57 dB / 2.7 deg off at the interpolated points).
    pub fn value(&self, t: f64) -> f64 {
        let i = self.segs.partition_point(|s| s.t1 < t);
        match self.segs.get(i) {
            Some(s) if t >= s.t0 => s.value(t),
            _ => 0.0,
        }
    }

    /// Index of the segment with `t0 <= t < t1`.
    pub fn segment_at(&self, t: f64) -> Option<usize> {
        let i = self.segs.partition_point(|s| s.t0 <= t);
        let i = i.checked_sub(1)?;
        (t < self.segs[i].t1).then_some(i)
    }

    /// Segment boundaries, ascending (breakpoints).
    pub fn bounds(&self) -> Vec<f64> {
        let mut b: Vec<f64> = self.segs.iter().map(|s| s.t0).collect();
        b.extend(self.segs.last().map(|s| s.t1));
        b
    }

    /// Flat form for `fs_ir::Wave::args`: version, count, then per segment t0, t1, fbase,
    /// theta0, amp, nper, ntones, (mult, freq, pp) per tone; last `tsw` when there is one.
    pub fn encode(&self) -> Vec<f64> {
        let mut v = vec![ENC_VERSION, self.segs.len() as f64];
        for s in &self.segs {
            v.extend([s.t0, s.t1, s.fbase, s.theta0, s.amp, s.nper]);
            v.push(s.tones.len() as f64);
            for t in &s.tones {
                v.extend([f64::from(t.mult), t.freq, t.pp]);
            }
        }
        if self.tsw > 0.0 {
            v.push(self.tsw);
        }
        v
    }

    /// Inverse of [`Schedule::encode`] (validated: ordered, contiguous, finite).
    pub fn decode(a: &[f64]) -> Result<Schedule, String> {
        let bad = || "FRA: malformed stimulus schedule".to_string();
        let mut it = a.iter().copied();
        let mut next = || it.next().filter(|x| x.is_finite()).ok_or_else(bad);
        if next()? != ENC_VERSION {
            return Err(bad());
        }
        let n = next()?;
        if !(0.0..1e7).contains(&n) {
            return Err(bad());
        }
        let mut segs = Vec::with_capacity(n as usize);
        for _ in 0..n as usize {
            let (t0, t1, fbase, theta0, amp, nper) =
                (next()?, next()?, next()?, next()?, next()?, next()?);
            let nt = next()?;
            if !(t1 > t0 && fbase > 0.0 && nper >= 1.0 && (1.0..=64.0).contains(&nt)) {
                return Err(bad());
            }
            let mut tones = Vec::with_capacity(nt as usize);
            for _ in 0..nt as usize {
                let (m, freq, pp) = (next()?, next()?, next()?);
                if !(1.0..=1e9).contains(&m) {
                    return Err(bad());
                }
                tones.push(Tone {
                    mult: m as u32,
                    freq,
                    pp,
                });
            }
            if segs.last().is_some_and(|p: &Segment| p.t1 != t0) {
                return Err(bad());
            }
            segs.push(Segment {
                t0,
                t1,
                fbase,
                theta0,
                amp,
                nper,
                tones,
            });
        }
        let tsw = it.next().unwrap_or(0.0);
        if it.next().is_some() || !(tsw >= 0.0 && tsw.is_finite()) {
            return Err(bad());
        }
        Ok(Schedule { segs, tsw })
    }
}

/// `int_a^b v(t) e^{-j 2 pi f (t - a)} dt` of the piecewise-linear trace `(t, v)` (exact for
/// linear interpolation between the points). `None` when the points do not cover `[a, b]` or
/// fewer than two lie inside it (LTspice: "Insufficient number of time points").
pub fn dft(t: &[f64], v: &[f64], f: f64, a: f64, b: f64) -> Option<(f64, f64)> {
    let n = t.len().min(v.len());
    if n < 2 || !(t[0] <= a) || !(t[n - 1] >= b) || !(b > a) {
        return None;
    }
    let lo = t.partition_point(|&x| x <= a); // first index > a
    let hi = t.partition_point(|&x| x < b); // first index >= b
    let lerp = |x: f64, i: usize| -> f64 {
        // i: first index with t[i] >= x (x inside the data)
        if t[i] == x || i == 0 {
            return v[i];
        }
        let (x0, x1) = (t[i - 1], t[i]);
        v[i - 1] + (x - x0) * ((v[i] - v[i - 1]) / (x1 - x0))
    };
    let w = 2.0 * PI * f;
    let (mut re, mut im) = (0.0, 0.0);
    let mut x0 = a;
    let mut y0 = lerp(a, lo.min(n - 1).max(1));
    let mut push = |x1: f64, y1: f64, x0: f64, y0: f64| {
        let h = x1 - x0;
        if !(h > 0.0) {
            return;
        }
        let ((w0r, w0i), (w1r, w1i)) = pwl_weights(w * h);
        let (s, c) = fs_libm::sincos(w * (x0 - a));
        // e^{-j w (x0 - a)} = c - j s
        let pr = y0 * w0r + y1 * w1r;
        let pi = y0 * w0i + y1 * w1i;
        re += h * (pr * c + pi * s);
        im += h * (pi * c - pr * s);
    };
    let mut points = 0usize;
    for i in lo..hi {
        push(t[i], v[i], x0, y0);
        x0 = t[i];
        y0 = v[i];
        points += 1;
    }
    let yb = lerp(b, hi.min(n - 1));
    push(b, yb, x0, y0);
    if points < 1 {
        return None;
    }
    Some((re, im))
}

/// [`dft`] of the running mean of `v` over the last `l`: what repeats with the period `l`
/// (switching ripple) is gone before the transform, also when `[a, b]` is no whole number of these
/// periods; a tone keeps a factor that depends on its frequency only. `l = 0`: [`dft`].
pub fn dft_avg(t: &[f64], v: &[f64], f: f64, a: f64, b: f64, l: f64) -> Option<(f64, f64)> {
    if !(l > 0.0) {
        return dft(t, v, f, a, b);
    }
    // (offset in the piece, weight) of the 3 point Gauss rule
    const GAUSS: [(f64, f64); 3] = [
        (0.112_701_665_379_258_3, 5.0 / 18.0),
        (0.5, 8.0 / 18.0),
        (0.887_298_334_620_741_7, 5.0 / 18.0),
    ];
    let n = t.len();
    if n < 2 || !(t[0] <= a - l) {
        return None;
    }
    // v(x) counts with (1/l) int e^{-jw(u - a)} du over the u in [a, b] with x in [u - l, u]
    let w = 2.0 * PI * f;
    let e = |x: f64| {
        let (s, c) = fs_libm::sincos(w * (x - a));
        (c, -s)
    };
    let weight = |x: f64| {
        let ((r0, i0), (r1, i1)) = (e(fmax(x, a)), e(fmin(x + l, b)));
        // (e0 - e1) / (j w l)
        ((i0 - i1) / (w * l), (r1 - r0) / (w * l))
    };
    // between the ramps the weight is e^{-jw(x - a)} times its value at a
    let (mid, h) = (dft(t, v, f, a, b - l)?, weight(a));
    let mut re = mid.0 * h.0 - mid.1 * h.1;
    let mut im = mid.0 * h.1 + mid.1 * h.0;
    for (x0, x1) in [(a - l, a), (b - l, b)] {
        let mut i = t.partition_point(|&x| x <= x0).max(1);
        let mut p = x0;
        while p < x1 && i < n {
            let q = fmin(t[i], x1);
            let k = f64::ceil((q - p) / (l / 16.0));
            let g = (q - p) / fmax(k, 1.0);
            let slope = (v[i] - v[i - 1]) / (t[i] - t[i - 1]);
            for j in 0..k as usize {
                for (o, c) in GAUSS {
                    let x = p + (j as f64 + o) * g;
                    let y = c * g * (v[i - 1] + (x - t[i - 1]) * slope);
                    let z = weight(x);
                    re += y * z.0;
                    im += y * z.1;
                }
            }
            p = q;
            i += 1;
        }
    }
    Some((re, im))
}

/// `(w0, w1)` with `int_0^1 ((1-s) y0 + s y1) e^{-j phi s} ds = w0 y0 + w1 y1` (series for small
/// `phi`, where the closed form cancels).
fn pwl_weights(phi: f64) -> ((f64, f64), (f64, f64)) {
    if phi.abs() < 0.5 {
        // w0 = sum (-j phi)^n / (n+2)!,  w1 = sum (-j phi)^n / (n! (n+2))
        let (mut w0, mut w1) = ((0.0, 0.0), (0.0, 0.0));
        let mut p = (1.0, 0.0); // (-j phi)^n
        let mut fact = 1.0; // n!
        for n in 0..16 {
            let nf = n as f64;
            let d0 = fact * (nf + 1.0) * (nf + 2.0);
            let d1 = fact * (nf + 2.0);
            w0 = (w0.0 + p.0 / d0, w0.1 + p.1 / d0);
            w1 = (w1.0 + p.0 / d1, w1.1 + p.1 / d1);
            // p *= -j phi
            p = (p.1 * phi, -p.0 * phi);
            fact *= nf + 1.0;
        }
        return (w0, w1);
    }
    // z = -j phi; A = (e^z - 1)/z, B = e^z/z - (e^z - 1)/z^2; w1 = B, w0 = A - B
    let (s, c) = fs_libm::sincos(phi);
    let ez = (c, -s);
    let em1 = (c - 1.0, -s);
    // 1/z = j/phi ; 1/z^2 = -1/phi^2
    let inv_z = |x: (f64, f64)| (-x.1 / phi, x.0 / phi);
    let a = inv_z(em1);
    let b1 = inv_z(ez);
    let b2 = (-em1.0 / (phi * phi), -em1.1 / (phi * phi));
    let b = (b1.0 - b2.0, b1.1 - b2.1);
    ((a.0 - b.0, a.1 - b.1), b)
}

/// Complex quotient.
pub fn cdiv(a: (f64, f64), b: (f64, f64)) -> (f64, f64) {
    let d = b.0 * b.0 + b.1 * b.1;
    ((a.0 * b.0 + a.1 * b.1) / d, (a.1 * b.0 - a.0 * b.1) / d)
}

fn db(z: (f64, f64)) -> f64 {
    20.0 * fs_libm::log10(fs_libm::hypot(z.0, z.1))
}

fn deg(z: (f64, f64)) -> f64 {
    fs_libm::atan2(z.1, z.0) * (180.0 / PI)
}

fn wrap_deg(x: f64) -> f64 {
    let y = (x + 180.0) % 360.0;
    if y < 0.0 { y + 180.0 } else { y - 180.0 }
}

/// Loop margins of a gain trace (`gain = X_out / X_in = -T` for the usual injection point).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Margins {
    /// The gain does not fall through 0 dB.
    NoCrossover,
    Found {
        /// Crossover frequency and the gain's phase there (= phase margin, degrees).
        f0db: f64,
        pm: f64,
        /// Gain margin (dB) and its frequency, if the phase crosses 0 (T through -180).
        gm: Option<(f64, f64)>,
    },
}

/// LTspice's margins (probes p1, a_gm, i_oct025): the first fall of |gain| through 0 dB,
/// interpolated linearly in dB over log f; the phase interpolated at the same fraction. The
/// gain margin at the first fall of the phase through 0 degrees (log f interpolation; LTspice's
/// gain-margin frequency differs by 0.07 % on a_gm, an open black-box gap).
pub fn margins(pts: &[(f64, (f64, f64))]) -> Margins {
    let g = bode(pts);
    let lf = |f: f64| fs_libm::log(f);
    let cross = g.windows(2).find(|w| w[0].1 > 0.0 && !(w[1].1 > 0.0));
    let Some(w) = cross else {
        return Margins::NoCrossover;
    };
    let a = w[0].1 / (w[0].1 - w[1].1);
    let f0db = fs_libm::exp(lf(w[0].0) + a * (lf(w[1].0) - lf(w[0].0)));
    let pm = w[0].2 + a * wrap_deg(w[1].2 - w[0].2);
    Margins::Found {
        f0db,
        pm,
        gm: phase_fall(&g),
    }
}

/// The gain margin (dB) and its frequency whether or not the gain falls through 0 dB: a loop that
/// stays below 0 dB has one too, although LTspice's table then says `inf` (probe of
/// 12-29: T = 0.5 / (1 + jf/1k)^3, LTspice 17.2.4 writes `inf inf`, the margin is 24.1 dB).
pub fn gain_margin(pts: &[(f64, (f64, f64))]) -> Option<(f64, f64)> {
    phase_fall(&bode(pts))
}

/// The largest phase step between neighbouring points: degrees, and both frequencies.
pub fn phase_step(pts: &[(f64, (f64, f64))]) -> Option<(f64, f64, f64)> {
    let step = |w: &[(f64, f64, f64)]| (wrap_deg(w[1].2 - w[0].2).abs(), w[0].0, w[1].0);
    (bode(pts).windows(2).map(step)).reduce(|a, b| if b.0 > a.0 { b } else { a })
}

/// Frequency, dB and degrees.
fn bode(pts: &[(f64, (f64, f64))]) -> Vec<(f64, f64, f64)> {
    pts.iter().map(|&(f, z)| (f, db(z), deg(z))).collect()
}

fn phase_fall(g: &[(f64, f64, f64)]) -> Option<(f64, f64)> {
    let lf = |f: f64| fs_libm::log(f);
    g.windows(2)
        .find(|w| {
            let d = wrap_deg(w[1].2 - w[0].2);
            w[0].2 > 0.0 && !(w[0].2 + d > 0.0) && w[0].2 + d > -180.0
        })
        .map(|w| {
            let d = wrap_deg(w[1].2 - w[0].2);
            let a = w[0].2 / (-d);
            let f = fs_libm::exp(lf(w[0].0) + a * (lf(w[1].0) - lf(w[0].0)));
            (-(w[0].1 + a * (w[1].1 - w[0].1)), f)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(fstart: f64, fend: f64, oct: f64, tsettle: f64) -> FraParams {
        FraParams {
            oct,
            tsettle: Some(tsettle),
            pp0: 10e-3,
            ..FraParams::new(fstart, fend)
        }
    }

    /// The ratio of two small tones under a ripple 500 times larger, the window 62.5 and
    /// 3.9 ripple periods long. Expected values: the numbers the traces are made of.
    #[test]
    fn dft_avg_takes_the_ripple_out() {
        let l = 2e-6;
        let t: Vec<f64> = (0..200_001).map(|k| k as f64 * 2e-9).collect();
        for f in [8e3, 128e3] {
            let tr = |amp: f64, ph: f64, r: f64| -> Vec<f64> {
                let saw = |x: f64| r * ((x / l).fract() - 0.3) + 5.0;
                let sin = |x: f64| amp * fs_libm::sin(2.0 * PI * f * x + ph);
                t.iter().map(|&x| saw(x) + sin(x)).collect()
            };
            let (y, x) = (tr(2e-4, 0.7, 0.1), tr(1e-4, 0.0, 0.05));
            let (a, b) = (2.1e-4, 2.1e-4 + 1.0 / f);
            let g = |l: f64| {
                let z = |v: &[f64]| dft_avg(&t, v, f, a, b, l).unwrap();
                cdiv(z(&y), z(&x))
            };
            let err = |g: (f64, f64)| {
                let (s, c) = fs_libm::sincos(0.7);
                fs_libm::hypot(g.0 - 2.0 * c, g.1 - 2.0 * s)
            };
            assert!(err(g(l)) < 0.02, "{f}: {:?}", g(l));
            assert!(err(g(0.0)) > 0.2, "{f}: {:?}", g(0.0));
        }
    }

    /// Gain = -T, T = A / (1 + jf)^3: the phase of T passes -180 deg at sqrt(3) with A / 8.
    #[test]
    fn a_gain_margin_needs_no_crossover() {
        for k in 0..40 {
            let a = 0.05 * f64::from(k + 1);
            let pts: Vec<(f64, (f64, f64))> = (0..=60)
                .map(|i| {
                    let f = 0.3 * fs_libm::exp(f64::from(i) * 0.05);
                    // (1 + jf)^3
                    let (re, im) = (1.0 - 3.0 * f * f, 3.0 * f - f * f * f);
                    let d = re * re + im * im;
                    (f, (-a * re / d, a * im / d))
                })
                .collect();
            let (db, f) = gain_margin(&pts).unwrap();
            assert!(
                (db - 20.0 * fs_libm::log10(8.0 / a)).abs() < 0.02,
                "{a}: {db}"
            );
            assert!((f - 3f64.sqrt()).abs() < 5e-3, "{a}: {f}");
            match margins(&pts) {
                Margins::NoCrossover => assert!(a < 1.4),
                Margins::Found { gm, .. } => assert!(a > 1.0 && gm == Some((db, f))),
            }
            assert!(phase_step(&pts).unwrap().0 < 10.0);
        }
    }

    /// The first segments' (frequencies, end times) as LTspice logs them (6 digits).
    fn check(s: &Schedule, want: &[(&[f64], f64)]) {
        assert!(s.segs.len() >= want.len(), "{s:?}");
        for (seg, (fs, t1)) in s.segs.iter().zip(want) {
            let got: Vec<f64> = seg.tones.iter().map(|t| t.freq).collect();
            assert_eq!(got.len(), fs.len(), "{got:?} vs {fs:?}");
            for (a, b) in got.iter().zip(*fs) {
                assert!((a / b - 1.0).abs() < 5e-6, "{got:?} vs {fs:?}");
            }
            assert!((seg.t1 / t1 - 1.0).abs() < 5e-6, "t1 {} vs {t1}", seg.t1);
        }
    }

    #[test]
    fn p1_schedule() {
        // probe p1: fstart=1k fend=1Meg oct=2 tsettle=2m
        let s = p(1e3, 1e6, 2.0, 2e-3).schedule().unwrap();
        assert_eq!(s.segs.len(), 21);
        check(
            &s,
            &[
                (&[1e6], 0.00200133),
                (&[724077.0], 0.00400282),
                (&[512000.0], 0.00600493),
            ],
        );
        assert!((s.end() / 0.0456851 - 1.0).abs() < 5e-6);
        assert_eq!(s.segs[0].t0, 0.0);
        assert!((s.segs[0].cap() - 1e-8).abs() < 1e-20);
    }

    #[test]
    fn nmax_groups_and_timing() {
        // probe c_nmax3: fstart=1k fend=64k oct=1 tsettle=1m nmax=3
        let mut q = p(1e3, 64e3, 1.0, 1e-3);
        q.nmax = vec![3.0];
        check(
            &q.schedule().unwrap(),
            &[
                (&[64e3], 0.00102078),
                (&[8e3, 16e3, 32e3], 0.00214828),
                (&[1e3, 2e3, 4e3], 0.00416828),
            ],
        );
        // probe j_nmaxpwl: oct=2 tsettle=0.5m nmax=1 3 8k 3 9k 1
        let mut q = p(1e3, 64e3, 2.0, 0.5e-3);
        q.nmax = vec![1.0, 3.0, 8e3, 3.0, 9e3, 1.0];
        let s = q.schedule().unwrap();
        assert_eq!(s.segs.len(), 9);
        check(
            &Schedule {
                segs: s.segs[6..].to_vec(),
                tsw: 0.0,
            },
            &[
                (&[8e3], 0.00392409),
                (&[1414.21, 2828.43, 5656.85], 0.00514533),
                (&[1e3, 2e3, 4e3], 0.00666533),
            ],
        );
        // multi-tone amplitude: pp/2 / 2.23255 (probe c_nmax3: 0.0022399 measured)
        let a = q.schedule().unwrap().segs[8].amp;
        assert!((a / 0.0022396 - 1.0).abs() < 2e-4, "{a}");
    }

    #[test]
    fn grid_rules() {
        // probe d_coarse: oct=3 fcoarse=8k, fend 100k appended
        let mut q = p(1e3, 100e3, 3.0, 0.2e-3);
        q.fcoarse = Some(8e3);
        let g = q.grid();
        assert_eq!(&g[..4], &[1e3, 2e3, 4e3, 8e3]);
        assert!((g[4] / 10079.4 - 1.0).abs() < 1e-5);
        assert_eq!(*g.last().unwrap(), 100e3);
        // probe i_oct025: factor 16 steps
        assert_eq!(p(1e3, 100e3, 0.25, 0.2e-3).grid(), vec![1e3, 16e3, 100e3]);
        // probe g_flist: flist merged, exact grid hit on fend not duplicated
        let mut q = p(1e3, 64e3, 4.0, 0.3e-3);
        q.flist = vec![1.5e3, 7e3, 33e3];
        let s = q.schedule().unwrap();
        assert_eq!(s.segs.len(), 28);
        check(
            &s,
            &[
                (&[64e3], 0.000320781),
                (&[53817.4], 0.000640849),
                (&[45254.8], 0.000964714),
                (&[38054.6], 0.00129309),
                (&[33e3], 0.00162582),
            ],
        );
    }

    #[test]
    fn tavgmin_delay_defaults_amplitude() {
        // probe a_tavg: tavgmin=3m (24 periods at 8k despite 3m*8k rounding up)
        let mut q = p(1e3, 8e3, 1.0, 1e-3);
        q.tavgmin = 3e-3;
        check(
            &q.schedule().unwrap(),
            &[
                (&[8e3], 0.00404125),
                (&[4e3], 0.00806125),
                (&[2e3], 0.0121012),
                (&[1e3], 0.0161812),
            ],
        );
        // probe b_delay
        let mut q = p(1e3, 8e3, 1.0, 1.5e-3);
        q.delay = 0.3e-3;
        let s = q.schedule().unwrap();
        assert_eq!(s.segs[0].t0, 0.3e-3);
        check(
            &s,
            &[
                (&[8e3], 0.00196625),
                (&[4e3], 0.00373625),
                (&[2e3], 0.00577625),
                (&[1e3], 0.00835625),
            ],
        );
        // probe h_default: oct 4, tsettle 10/fend
        let s = FraParams::new(10e3, 80e3).schedule().unwrap();
        check(
            &Schedule {
                segs: s.segs[..2].to_vec(),
                tsw: 0.0,
            },
            &[(&[80e3], 0.000141625), (&[67271.7], 0.000282679)],
        );
        // probe f_pp01: log-log amplitude
        let mut q = p(1e3, 64e3, 1.0, 0.2e-3);
        q.pp0 = 20e-3;
        q.pp1 = Some(2e-3);
        q.f0 = Some(2e3);
        q.f1 = Some(32e3);
        assert!((q.pp(4e3) / 0.0112468 - 1.0).abs() < 1e-5);
        assert_eq!(q.pp(1e3), 20e-3);
        assert_eq!(q.pp(64e3), 2e-3);
        // a segment end belongs to its own segment (the window's last sample), the next
        // amplitude starts after it
        let s = q.schedule().unwrap();
        for w in s.segs.windows(2) {
            let b = w[0].t1;
            assert_eq!(s.value(b), w[0].value(b));
            assert_eq!(s.value(b * (1.0 + 1e-12)), w[1].value(b * (1.0 + 1e-12)));
        }
        assert_eq!(s.value(s.segs[0].t0), s.segs[0].value(s.segs[0].t0));
    }

    #[test]
    fn stimulus_and_encoding() {
        let s = p(1e3, 8e3, 1.0, 1e-3).schedule().unwrap();
        let e = s.encode();
        assert_eq!(Schedule::decode(&e).unwrap(), s);
        assert!(Schedule::decode(&e[..e.len() - 1]).is_err());
        assert_eq!(s.value(-1.0), 0.0);
        assert_ne!(s.value(s.end()), 0.0);
        assert_eq!(s.value(s.end() * (1.0 + 1e-12)), 0.0);
        // phase continuity at a segment boundary
        let b = s.segs[1].t0;
        let (l, r) = (s.value(b * (1.0 - 1e-12)), s.value(b));
        assert!((l - r).abs() < 1e-9, "{l} {r}");
        // peak = pp/2
        let s0 = &s.segs[0];
        let tq = s0.t0 + 0.25 / s0.fbase;
        assert!((s.value(tq) - 5e-3).abs() < 1e-12);
    }

    #[test]
    fn dft_exact_on_sine() {
        // 3 periods of a 1 kHz sine sampled unevenly: X = A * N T / 2 * (-j) (sin), exact up to
        // the linear interpolation error
        let f = 1e3;
        let mut t = Vec::new();
        let mut x = 0.0;
        let mut k = 0u32;
        while x < 3.5e-3 {
            t.push(x);
            k += 1;
            x += if k % 3 == 0 { 3e-7 } else { 1.1e-6 };
        }
        let v: Vec<f64> = t.iter().map(|&x| fs_libm::sin(2.0 * PI * f * x)).collect();
        let (re, im) = dft(&t, &v, f, 0.25e-3, 3.25e-3).unwrap();
        // window starts at phase pi/2: sin(wt) = cos(w (t-a)) -> X = N T / 2
        assert!((re - 1.5e-3).abs() < 1e-8, "{re}");
        assert!(im.abs() < 1e-8, "{im}");
        assert!(dft(&t, &v, f, -1e-3, 1e-3).is_none());
        // the series and the closed form agree at the switch
        let (a, b) = (pwl_weights(0.4999999), pwl_weights(0.5000001));
        // (|dw/dphi| <= 1/2, phi differs by 2e-7)
        assert!((a.0.0 - b.0.0).abs() < 2e-7 && (a.1.1 - b.1.1).abs() < 2e-7);
    }

    #[test]
    fn margins_two_pole() {
        // gain = -T for T = 100/((1+s/w1)(1+s/w2)): p1 log line "F(0dB) = 90.986 kHz, Phase
        // Margin = 66.2 degrees" on LTspice's own points (oct 2 grid)
        let s = p(1e3, 1e6, 2.0, 2e-3).schedule().unwrap();
        let mut pts: Vec<(f64, (f64, f64))> = s
            .segs
            .iter()
            .map(|sg| {
                let f = sg.fbase;
                let (a, b) = (f / 1e3, f / 200e3);
                // T = 100 / ((1 + j a)(1 + j b)) ; gain = -T
                let den = (1.0 - a * b, a + b);
                let t = cdiv((100.0, 0.0), den);
                (f, (-t.0, -t.1))
            })
            .collect();
        pts.reverse();
        match margins(&pts) {
            Margins::Found { f0db, pm, gm } => {
                assert!((f0db / 90.986e3 - 1.0).abs() < 2e-3, "{f0db}");
                assert!((pm - 66.2).abs() < 0.3, "{pm}");
                assert!(gm.is_none());
            }
            m => panic!("{m:?}"),
        }
    }
}

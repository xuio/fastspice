//! When has a periodic circuit reached its steady state? The stop rule of `.tran ... steady`
//! shared with the `settle` analysis.
//!
//! **Input.** The signals (node voltages, inductor currents) at the accepted time points and the
//! ends of the periods. Per period and signal: the mean and the RMS value of the piecewise-linear
//! waveform (two integrals: they do not depend on where the time points lie, unlike a sample at
//! the end of the period or the largest point).
//!
//! **Why not "two periods are equal".** The difference of two periods says how fast a circuit
//! moves, not how far it still has to go. A part that decays with the time constant `tau` changes
//! per period `T` by `T/tau` of the distance that is left: with `tau = 1000 T` a change of
//! 1e-5 still hides a distance of 1e-2 (a transformer's DC current).
//!
//! **Rule.** The last third of the periods is cut into three windows of `W` periods each; `C1`,
//! `C2`, `C3` are the means of a metric over them, `D1 = C2 - C1`, `D2 = C3 - C2`. With
//! `thr = tol * max|x| + floor`, for every signal and both metrics:
//!
//! 1. band: every period of the three windows is within `thr` of `C3`;
//! 2. slow parts: a part with the time constant `tau` that is still `r` away from its end at the
//!    last window has `|D2| = r (exp(W/tau) - 1) >= r W/tau`. So
//!    `r <= SLOW * max(|D1|, |D2|)` for every `tau <= SLOW * W`, whatever other parts the signal
//!    has beside it: this bound must be within `thr`. `SLOW * W` is about twice the time
//!    simulated so far. The scatter of the periods (from second differences, which a drift does
//!    not enter) is added to `D`: what the scatter could hide counts as drift;
//! 3. a drift that shows counts more: when the periods of the last two windows lie along a line
//!    (its rise at least `LINE` times the scatter around it; a single shift of the level, as from
//!    another sequence of time steps, is mostly none), `FAR` times its rise per window must be
//!    within `thr`. It finds parts far slower than `SLOW * W`. That the drift fades is no excuse:
//!    a fast part that is still fading beside a slow one looks the same, and an extrapolation from
//!    `|D2| / |D1|` stopped 2 % away from the end (time constants of 2 and 5000 periods).
//!
//! **Edges.** The integral over a step that jumps is uncertain by half the jump times the step:
//! the mean of a switch node depends on where the steps lie, not only on the circuit. A step that
//! moves a signal by at least [`JUMP`] of its last period's swing counts as a jump; what the
//! jumps of a period leave open (`jump`) is taken off band and drift of that signal. The
//! capacitor voltages and inductor currents that carry a slow part do not jump.
//!
//! The rule must hold at every test while the time simulated grows by a quarter: a fast part that
//! is still fading looks like scatter and can hide a slow drift at first. Two parts together (time
//! constants of 2 to 50 and 300 to 10,000 periods, 300 cases, scatter up to 1e-6): none stopped
//! too early, for a third more periods than a rule that trusts the fading (70 too early). The rule
//! cannot see a part that is slower than `SLOW * W` and whose drift is below the scatter, nor an
//! event that has not happened yet.
//!
//! **Bounded work.** Periods are collected in blocks; when [`BLOCKS`] are full, neighbours are
//! joined. Memory is `O(signals)`, a test costs `O(signals)`, and there are at most
//! `BLOCKS / 2` tests per doubling of the time.

use crate::{fmax, fmin};

/// `.options sstol`: the allowed distance from the steady state relative to the signal's largest
/// value (LTspice's name and default).
pub const SSTOL: f64 = 1e-3;
/// Rule 2: time constants up to `SLOW` windows are covered.
pub const SLOW: f64 = 20.0;
/// Rule 3: time constants up to `FAR` windows are covered when their drift is visible.
pub const FAR: f64 = 1e3;
/// Rule 3: a drift shows when its line rises this many times the scatter around it.
pub const LINE: f64 = 3.0;
/// The rule must hold from period `n` to period `n (1 + 1/HOLD)`.
pub const HOLD: u64 = 4;
/// Most blocks kept (even); joined to half when full.
pub const BLOCKS: usize = 96;
/// Fewest blocks for a test, and in a window: with less the scatter is a guess.
pub const MIN_BLOCKS: usize = 24;
pub const MIN_WINDOW: usize = 4;
/// A step that moves a signal by this fraction of its swing is an unresolved edge.
pub const JUMP: f64 = 0.25;
/// Periods kept after the decision (LTspice 17.2.4 keeps about 10).
pub const KEEP: u32 = 10;

/// Integral of `y` and of `y^2` over a segment of length `dt` on which `y` runs straight from
/// `a` to `b`.
#[inline]
pub fn segment(a: f64, b: f64, dt: f64) -> (f64, f64) {
    (0.5 * (a + b) * dt, (a * a + a * b + b * b) * dt / 3.0)
}

/// Per block and signal: sums of the periods' mean and RMS, their smallest and largest, max |x|.
#[derive(Clone, Copy, Debug)]
struct Cell {
    sum: [f64; 2],
    lo: [f64; 2],
    hi: [f64; 2],
    peak: f64,
    /// Largest uncertainty of a period's mean and RMS from its edges.
    jump: f64,
}

const EMPTY: Cell = Cell {
    sum: [0.0; 2],
    lo: [f64::INFINITY; 2],
    hi: [f64::NEG_INFINITY; 2],
    peak: 0.0,
    jump: 0.0,
};

impl Cell {
    fn join(&mut self, o: &Cell) {
        for q in 0..2 {
            self.sum[q] += o.sum[q];
            self.lo[q] = fmin(self.lo[q], o.lo[q]);
            self.hi[q] = fmax(self.hi[q], o.hi[q]);
        }
        self.peak = fmax(self.peak, o.peak);
        self.jump = fmax(self.jump, o.jump);
    }
}

/// One signal in the open period: integrals of `x` and `x^2`, smallest and largest value, the
/// area its edges leave open, and the step size (of `x`) that is an edge.
#[derive(Clone, Copy, Debug)]
struct Open {
    s: [f64; 2],
    lo: f64,
    hi: f64,
    jump: f64,
    edge: f64,
}

impl Open {
    fn new(x: f64, edge: f64) -> Open {
        Open {
            s: [0.0; 2],
            lo: x,
            hi: x,
            jump: 0.0,
            edge,
        }
    }
}

/// The result of a test: the signal with the largest distance.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Verdict {
    /// Index of the signal.
    pub signal: usize,
    /// Its largest possible distance from the steady state over `thr` (rules 1 to 3): steady
    /// when at most 1.
    pub ratio: f64,
    /// The rule (1 to 3) that gave it.
    pub rule: u8,
    /// Rule 1 alone, over all signals: how far the periods differ, over `thr`.
    pub band: f64,
    /// Periods per window.
    pub window: u64,
}

impl Verdict {
    pub fn steady(&self) -> bool {
        self.ratio <= 1.0
    }
}

/// The stop rule on a run of periods (module docs).
#[derive(Clone, Debug)]
pub struct Detector {
    tol: f64,
    floor: Vec<f64>,
    t: f64,
    x: Vec<f64>,
    s: Vec<Open>,
    /// Start of the open period.
    t0: f64,
    /// Periods per block, periods in the open block, periods in all.
    m: u64,
    fill: u64,
    periods: u64,
    /// Finished blocks, `floor.len()` cells each.
    blocks: Vec<Cell>,
    open: Vec<Cell>,
    /// The period since which every test passed.
    since: Option<u64>,
    last: Option<Verdict>,
}

impl Detector {
    /// `floor`: per signal, the absolute part of the tolerance. The first period starts at `t`,
    /// where the signals are `x`.
    pub fn new(tol: f64, floor: Vec<f64>, t: f64, x: &[f64]) -> Detector {
        let n = floor.len();
        Detector {
            tol,
            t,
            x: x.to_vec(),
            // the first period has no swing to compare with
            s: x.iter().map(|&v| Open::new(v, f64::INFINITY)).collect(),
            t0: t,
            m: 1,
            fill: 0,
            periods: 0,
            blocks: Vec::with_capacity(BLOCKS * n),
            open: vec![EMPTY; n],
            since: None,
            last: None,
            floor,
        }
    }

    /// The signals run straight to `x` at `t`.
    pub fn advance(&mut self, t: f64, x: &[f64]) {
        let dt = t - self.t;
        for (i, &b) in x.iter().enumerate() {
            let (a, o) = (self.x[i], &mut self.s[i]);
            let (s1, s2) = segment(a, b, dt);
            o.s[0] += s1;
            o.s[1] += s2;
            o.lo = fmin(o.lo, b);
            o.hi = fmax(o.hi, b);
            let d = (b - a).abs();
            if d >= o.edge {
                o.jump += 0.5 * d * dt;
            }
        }
        self.x.copy_from_slice(x);
        self.t = t;
    }

    /// The open period ends at the last point given. True when this made a test.
    pub fn end_period(&mut self) -> bool {
        let span = self.t - self.t0;
        for i in 0..self.floor.len() {
            let o = self.s[i];
            let mean = o.s[0] / span;
            let ms = o.s[1] / span;
            // rounding can leave a tiny negative mean square for a zero signal
            let v = [mean, if ms > 0.0 { ms.sqrt() } else { 0.0 }];
            self.open[i].join(&Cell {
                sum: v,
                lo: v,
                hi: v,
                peak: fmax(o.lo.abs(), o.hi.abs()),
                jump: o.jump / span,
            });
            let swing = o.hi - o.lo;
            let edge = if swing > 0.0 {
                JUMP * swing
            } else {
                f64::INFINITY
            };
            self.s[i] = Open::new(self.x[i], edge);
        }
        self.t0 = self.t;
        self.periods += 1;
        self.fill += 1;
        if self.fill < self.m {
            return false;
        }
        self.fill = 0;
        self.blocks.append(&mut self.open);
        let n = self.floor.len();
        self.open = vec![EMPTY; n];
        if self.blocks.len() == BLOCKS * n {
            for b in 0..BLOCKS / 2 {
                for i in 0..n {
                    let mut c = self.blocks[2 * b * n + i];
                    c.join(&self.blocks[(2 * b + 1) * n + i]);
                    self.blocks[b * n + i] = c;
                }
            }
            self.blocks.truncate(BLOCKS / 2 * n);
            self.m *= 2;
        }
        self.last = self.test();
        let ok = self.last.is_some_and(|v| v.steady());
        self.since = ok.then(|| self.since.unwrap_or(self.periods));
        self.last.is_some()
    }

    /// The rule has held long enough ([`HOLD`]).
    pub fn steady(&self) -> bool {
        self.since
            .is_some_and(|k| self.periods >= k + k.div_ceil(HOLD))
    }

    /// The time of the last point given.
    pub fn time(&self) -> f64 {
        self.t
    }

    /// The last test's result (None: too few periods so far).
    pub fn last(&self) -> Option<Verdict> {
        self.last
    }

    /// Finished periods.
    pub fn periods(&self) -> u64 {
        self.periods
    }

    fn test(&self) -> Option<Verdict> {
        let n = self.floor.len();
        if n == 0 {
            return None;
        }
        let nb = self.blocks.len() / n;
        if nb < MIN_BLOCKS {
            return None;
        }
        let w = (nb / 9).max(MIN_WINDOW);
        let from = nb - 3 * w;
        let mut worst = Verdict {
            signal: 0,
            ratio: 0.0,
            rule: 1,
            band: 0.0,
            window: w as u64 * self.m,
        };
        let mut y = Vec::with_capacity(3 * w);
        for i in 0..n {
            let cells = || (from..nb).map(|b| &self.blocks[b * n + i]);
            let peak = cells().fold(0.0, |a, c| fmax(a, c.peak));
            let jump = cells().fold(0.0, |a, c| fmax(a, c.jump));
            let thr = self.tol * peak + self.floor[i];
            for q in 0..2 {
                y.clear();
                y.extend(cells().map(|c| c.sum[q] / self.m as f64));
                let lo = cells().fold(f64::INFINITY, |a, c| fmin(a, c.lo[q]));
                let hi = cells().fold(f64::NEG_INFINITY, |a, c| fmax(a, c.hi[q]));
                for (rule, d) in distances(&y, lo, hi, jump) {
                    let ratio = d / thr;
                    // a NaN (a value that is not finite) is never steady
                    let ratio = if ratio.is_nan() { f64::INFINITY } else { ratio };
                    if rule == 1 {
                        worst.band = fmax(worst.band, ratio);
                    }
                    if ratio > worst.ratio {
                        worst = Verdict {
                            signal: i,
                            ratio,
                            rule,
                            ..worst
                        };
                    }
                }
            }
        }
        Some(worst)
    }
}

/// The largest distance from the steady state each rule leaves open, for block values `y` (three
/// windows of equal length, at least two blocks each) whose periods lie in `[lo, hi]` and are
/// known to `jump`.
pub fn distances(y: &[f64], lo: f64, hi: f64, jump: f64) -> [(u8, f64); 3] {
    // what is beyond the uncertainty (a NaN stays one)
    let past = |d: f64| if d <= jump { 0.0 } else { d - jump };
    let w = y.len() / 3;
    let mean = |k: usize| y[k * w..(k + 1) * w].iter().sum::<f64>() / w as f64;
    let (c1, c2, c3) = (mean(0), mean(1), mean(2));
    let band = past(fmax(hi - c3, c3 - lo));
    // variance of one block: a second difference of independent values has 6 times theirs;
    // `unc`: two standard deviations of a difference of two window means
    let dd = (y.windows(3)).fold(0.0, |a, v| {
        let d = (v[2] - v[1]) - (v[1] - v[0]);
        a + d * d
    });
    let var = dd / (6.0 * (y.len() - 2) as f64);
    let unc = 2.0 * (2.0 * var / w as f64).sqrt();
    let (d1, d2) = (c2 - c1, c3 - c2);
    let (a1, a2) = (d1.abs(), d2.abs());
    let slow = SLOW * past(fmax(a1, a2) + unc);
    let (rise, around) = line(&y[w..]);
    let far = if rise > LINE * around {
        FAR * past(0.5 * rise)
    } else {
        0.0
    };
    [(1, band), (2, slow), (3, far)]
}

/// The straight line through `v` (least squares): its rise over all of `v`, and the standard
/// deviation of `v` around it.
fn line(v: &[f64]) -> (f64, f64) {
    let n = v.len() as f64;
    let (mx, my) = (0.5 * (n - 1.0), v.iter().sum::<f64>() / n);
    let slope = (v.iter().enumerate()).fold(0.0, |a, (i, y)| a + (i as f64 - mx) * (y - my))
        / (n * (n * n - 1.0) / 12.0);
    let ss = (v.iter().enumerate()).fold(0.0, |a, (i, y)| {
        let d = y - my - slope * (i as f64 - mx);
        a + d * d
    });
    (slope.abs() * n, (ss / (n - 2.0)).sqrt())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs `x(k)` (one value per period, constant in it) until steady; the period, or None.
    fn stop(f: impl Fn(f64) -> f64, max: u64) -> Option<u64> {
        run(f, max).map(|(k, _)| k)
    }

    /// [`stop`] with the largest time constant covered.
    fn run(f: impl Fn(f64) -> f64, max: u64) -> Option<(u64, f64)> {
        let mut d = Detector::new(SSTOL, vec![1e-9], 0.0, &[f(0.0)]);
        for k in 0..max {
            // the jump to the period's value takes no time
            d.advance(k as f64, &[f(k as f64)]);
            d.advance((k + 1) as f64, &[f(k as f64)]);
            d.end_period();
            if d.steady() {
                return Some((k + 1, SLOW * d.last().unwrap().window as f64));
            }
        }
        None
    }

    /// A small repeatable scatter in [-1, 1].
    fn scatter(k: f64) -> f64 {
        let v = (k * 0.754_877_666 + 0.1).rem_euclid(1.0);
        let w = (v * 7919.13).rem_euclid(1.0);
        2.0 * w - 1.0
    }

    #[test]
    fn a_constant_stops_at_the_first_chance() {
        let first = MIN_BLOCKS as u64 * (HOLD + 1) / HOLD;
        assert_eq!(stop(|_| 5.0, 100), Some(first));
        assert_eq!(stop(|_| 0.0, 100), Some(first));
    }

    #[test]
    fn what_is_left_is_within_the_tolerance_for_every_time_constant() {
        for tau in [1.0, 3.0, 10.0, 30.0, 100.0, 300.0, 1e3, 3e3] {
            for a in [-5.0, -0.5, -0.05, 0.05, 0.5] {
                for noise in [0.0, 1e-6, 1e-4] {
                    let f = |k: f64| 5.0 + a * fs_libm::exp(-k / tau) + 5.0 * noise * scatter(k);
                    let (k, covered) =
                        run(f, 200_000).unwrap_or_else(|| panic!("never: {tau} {a} {noise}"));
                    let left = (a * fs_libm::exp(-(k as f64) / tau)).abs();
                    let ok = left <= SSTOL * 5.0 || (noise > 0.0 && tau > covered);
                    assert!(ok, "tau {tau} a {a} n {noise}: {left} at {k}");
                }
            }
        }
    }

    #[test]
    fn a_slow_part_beside_a_fast_one_counts() {
        // the fast part hides the slow one from any fit of a single decay
        for (fast, slow, b) in [
            (5.0, 500.0, 0.1),
            (20.0, 2000.0, 0.03),
            (2.0, 5000.0, -0.02),
        ] {
            let f = |k: f64| 1.0 - 0.9 * fs_libm::exp(-k / fast) + b * fs_libm::exp(-k / slow);
            let k = stop(f, 200_000).unwrap();
            let left = (b * fs_libm::exp(-(k as f64) / slow)).abs();
            assert!(left <= SSTOL * 1.001, "{fast} {slow}: {left} at {k}");
        }
    }

    #[test]
    fn two_parts_never_stop_early() {
        for fast in [2.0, 5.0, 10.0, 50.0] {
            for a in [0.9, 0.1, -0.5] {
                for slow in [300.0, 1000.0, 3000.0, 10_000.0] {
                    for b in [0.1, 0.02, -0.02, 0.005, -0.005] {
                        let f = |k: f64| {
                            1.0 - a * fs_libm::exp(-k / fast)
                                + b * fs_libm::exp(-k / slow)
                                + 1e-6 * scatter(k)
                        };
                        let k = stop(f, 200_000).unwrap();
                        let left = b.abs() * fs_libm::exp(-(k as f64) / slow);
                        let top = SSTOL * (1.0 + fmax(-a, 0.0) + b.abs());
                        assert!(left <= top, "{fast} {a} {slow} {b}: {left} at {k}");
                    }
                }
            }
        }
    }

    #[test]
    fn a_shift_of_the_level_is_no_drift() {
        // the level moves by up to 1e-5 every 97 periods
        let f = |k: f64| 1.0 - 0.9 * fs_libm::exp(-k / 10.0) + 1e-5 * scatter((k / 97.0).floor());
        assert!(stop(f, 1000).is_some());
        let (rise, around) = line(&[1.0, 2.0, 3.0, 4.0, 5.0]);
        assert!((rise - 5.0).abs() < 1e-12 && around < 1e-12);
    }

    #[test]
    fn never_steady() {
        // a ramp, a beat, an alternation of two periods, a growing oscillation, NaN
        assert_eq!(stop(|k| 1.0 + 1e-5 * k, 5000), None);
        assert_eq!(stop(|k| 1.0 + 0.01 * fs_libm::sin(0.02 * k), 20_000), None);
        assert_eq!(stop(|k| 1.0 + 0.01 * (k % 2.0), 5000), None);
        assert_eq!(stop(|_| f64::NAN, 500), None);
    }

    #[test]
    fn metrics_of_a_triangle() {
        let mut d = Detector::new(1e-3, vec![0.0], 0.0, &[0.0]);
        for k in 0..MIN_BLOCKS {
            let t = k as f64;
            d.advance(t + 0.5, &[3.0]);
            d.advance(t + 1.0, &[0.0]);
            d.end_period();
        }
        let c = d.blocks[0];
        assert_eq!(c.sum[0], 1.5);
        assert!((c.sum[1] - 3.0f64.sqrt()).abs() < 1e-15);
        assert_eq!(c.peak, 3.0);
        assert_eq!(d.last().unwrap().ratio, 0.0);
    }

    #[test]
    fn edges_are_uncertain_and_a_slow_part_beside_them_is_not() {
        // a switch node whose edge lies in a step of 0.01 that starts at a wandering time, and
        // a capacitor voltage with a slow part
        let run = |b: f64| {
            let mut d = Detector::new(SSTOL, vec![1e-9; 2], 0.0, &[0.0, 1.0 + b]);
            for k in 0..20_000 {
                let t = f64::from(k);
                let v = 1.0 + b * fs_libm::exp(-t / 400.0);
                let e = 0.495 + 0.002 * scatter(t) + 0.002 * fs_libm::sin(0.001 * t);
                for (dt, x) in [
                    (0.25, 0.0),
                    (e, 0.0),
                    (e + 0.01, 12.0),
                    (0.99, 12.0),
                    (1.0, 0.0),
                ] {
                    d.advance(t + dt, &[x, v]);
                }
                d.end_period();
                if d.steady() {
                    return Some((k, (b * fs_libm::exp(-t / 400.0)).abs()));
                }
            }
            None
        };
        assert!(run(0.0).unwrap().0 < 40);
        let (k, left) = run(0.1).unwrap();
        assert!(left <= SSTOL && k > 1000, "{k} {left}");
    }

    #[test]
    fn blocks_stay_bounded() {
        let mut d = Detector::new(1e-3, vec![0.0; 2], 0.0, &[1.0, 2.0]);
        for k in 1..=1000 {
            d.advance(f64::from(k), &[1.0, 2.0]);
            d.end_period();
            assert!(d.blocks.len() < BLOCKS * 2);
        }
        assert_eq!(d.periods(), 1000);
        assert_eq!(d.last().unwrap().window, 6 * 16);
    }
}

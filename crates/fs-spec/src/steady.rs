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
//!
//! **Is the settled result that of the circuit?** The rule compares periods made with
//! the same steps, so it cannot see an error every period shares. [`step_error`] is the free
//! bound on it, [`limit`] says where a circuit goes from the first periods after a change.

use crate::{fmax, fmin};

/// Error of one integration step for a part of the solution that oscillates with `wh` radians
/// per step, relative to that part (leading term of the difference between the rule's factor per
/// step and `exp(j wh)`): backward Euler loses `(wh)^2 / 2` of the amplitude, the trapezoidal
/// rule turns the phase by `(wh)^3 / 12`, Gear order 2 by `(wh)^3 / 3`.
///
/// Summed over a period this is what a resonance is detuned by per period; over its time constant
/// of `n` periods it adds up `n` times: `2 pi n (2 pi / P)^2 / 12` for `P` equal trapezoidal steps
/// per period. It is an upper bound: a slow part that does not oscillate is not detuned.
#[inline]
pub fn step_error(wh: f64, order: u32, gear: bool) -> f64 {
    match (order, gear) {
        (0 | 1, _) => 0.5 * wh * wh,
        (_, false) => wh * wh * wh / 12.0,
        (_, true) => wh * wh * wh / 3.0,
    }
}

/// The longest time constant, in periods, of a part that starts at the size it ends with (a
/// resonance starts from rest) and is within `tol` of its end after `periods`.
pub fn longest(periods: f64, tol: f64) -> f64 {
    periods / fs_libm::log(1.0 / tol)
}

/// Blocks [`limit`] is given.
pub const PROBE_BLOCKS: usize = 12;
/// The two estimates of a [`Limit::Rough`] differ by at most this part of the change.
pub const AGREE: f64 = 0.3;

/// Where a value goes after a change of the circuit, from its means over [`PROBE_BLOCKS`] blocks of
/// equal length after the change (complex: a phasor).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Limit {
    /// It has arrived here.
    At([f64; 2]),
    /// It still moves, about to here. Exact for a single decaying part only: with two slow parts
    /// (a resonance and the detector behind it) wrong by a factor of 2 and more. Good for a
    /// decision, not for a number in a message.
    Rough([f64; 2]),
    /// It still moves, by up to this much.
    Open(f64),
}

/// `from`: the value before the change; `longest`: the longest time constant there is, in blocks;
/// `tol`: what does not matter.
///
/// A part with the time constant `n` that moves by `D` within `w` blocks is at most `D n / w` from
/// its end. `D` is the rise of the straight line through the last two thirds of the blocks,
/// where it shows beside the scatter ([`LINE`]). Within `tol`: arrived. Else the means `M1..M3` of
/// three windows on one decaying part, `M_k = z + c q^k` with a complex `q`, give
/// `z = M1 + (M2 - M1) / (1 - q)`, `q = (M3 - M2) / (M2 - M1)` (Aitken); the estimate from all
/// blocks and the one from the last three quarters must agree within [`AGREE`] of the change.
pub fn limit(z: &[[f64; 2]], from: [f64; 2], longest: f64, tol: f64) -> Limit {
    let sub = |a: [f64; 2], b: [f64; 2]| [a[0] - b[0], a[1] - b[1]];
    let abs = |a: [f64; 2]| (a[0] * a[0] + a[1] * a[1]).sqrt();
    let div = |a: [f64; 2], b: [f64; 2]| {
        let n = b[0] * b[0] + b[1] * b[1];
        [
            (a[0] * b[0] + a[1] * b[1]) / n,
            (a[1] * b[0] - a[0] * b[1]) / n,
        ]
    };
    let mean = |z: &[[f64; 2]]| {
        let s = (z.iter()).fold([0.0; 2], |a, v| [a[0] + v[0], a[1] + v[1]]);
        [s[0] / z.len() as f64, s[1] / z.len() as f64]
    };
    let late = &z[z.len() / 3..];
    let part = |q: usize| line(&late.iter().map(|v| v[q]).collect::<Vec<_>>());
    let ((r0, a0), (r1, a1)) = (part(0), part(1));
    let (rise, around) = (abs([r0, r1]), abs([a0, a1]));
    if rise.is_nan() || around.is_nan() {
        return Limit::Open(f64::INFINITY);
    }
    let left = if rise > LINE * around {
        rise * longest / late.len() as f64
    } else {
        0.0
    };
    if left <= tol {
        return Limit::At(mean(late));
    }
    let fit = |z: &[[f64; 2]]| {
        let w = z.len() / 3;
        let m = |k: usize| mean(&z[k * w..(k + 1) * w]);
        let (d1, d2) = (sub(m(1), m(0)), sub(m(2), m(1)));
        let q = div(d2, d1);
        let r = abs(q);
        // no slower than the slowest part there is
        (r < 1.0 && -fs_libm::log(r) >= w as f64 / (2.0 * longest)).then(|| {
            let s = div(d1, sub([1.0, 0.0], q));
            [m(0)[0] + s[0], m(0)[1] + s[1]]
        })
    };
    match (fit(z), fit(&z[z.len() / 4..])) {
        (Some(a), Some(b)) if abs(sub(a, b)) <= AGREE * abs(sub(b, from)) + tol => Limit::Rough(b),
        _ => Limit::Open(left),
    }
}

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
    /// The means over the last finished period.
    mean: Vec<f64>,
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
            mean: vec![0.0; n],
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
            self.mean[i] = mean;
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

    /// The signals' means over the last finished period.
    pub fn mean(&self) -> &[f64] {
        &self.mean
    }

    /// Finished periods.
    pub fn periods(&self) -> u64 {
        self.periods
    }

    /// How far each signal can still move, as a share of its largest value: for a run that ended
    /// without being steady, where [`Verdict::ratio`] is the worst case. Empty: too few periods.
    pub fn ahead(&self) -> Vec<Ahead> {
        let n = self.floor.len();
        let nb = self.blocks.len().checked_div(n).unwrap_or(0);
        if nb < MIN_BLOCKS {
            return Vec::new();
        }
        let of = |i: usize| {
            let cells = || (0..nb).map(|b| &self.blocks[b * n + i]);
            let peak = cells().skip(nb / 4).fold(0.0, |a, c| fmax(a, c.peak));
            let all = peak + self.floor[i] / self.tol;
            let mut a = Ahead {
                size: peak,
                ..Ahead::default()
            };
            for q in 0..2 {
                let y: Vec<f64> = cells().map(|c| c.sum[q] / self.m as f64).collect();
                let w = nb / 4;
                let first = mean(&y[nb - 3 * w..nb - 2 * w]);
                let (go, drifts) = to_go(&y, all, SLOWEST, Faster::One);
                let (mut soon, _) = to_go(&y, all, SOON, Faster::Both);
                let moved = (y[nb - 1] - first).abs() / all;
                // so fast a growth that the window before the last one shows nothing yet
                if drifts && go.is_infinite() && moved > GROWN {
                    soon = go;
                }
                a.moved = fmax(a.moved, moved);
                a.slow = fmax(a.slow, go / all);
                a.soon = fmax(a.soon, soon / all);
                a.drifts |= drifts;
            }
            a
        };
        (0..n).map(of).collect()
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

/// What a signal does at the end of a run that is not steady ([`Detector::ahead`]).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Ahead {
    /// Its largest value in the last three quarters of the run.
    pub size: f64,
    /// Its last value against the mean of the first of these quarters, as a share of `size` ...
    pub moved: f64,
    /// ... and what is still to come at most, when no part of the circuit is slower than
    /// [`SLOWEST`] runs. Infinite: the drift gets faster ([`Faster::One`]).
    pub slow: f64,
    /// The same within [`SOON`] runs. Infinite: the drift gets faster ([`Faster::Both`], or [`Faster::One`]
    /// and it has moved by more than [`GROWN`]).
    pub soon: f64,
    /// It drifts by more than its scatter explains.
    pub drifts: bool,
}

/// [`to_go`]: the slowest time constant, in lengths of the run.
pub const SLOWEST: f64 = 100.0;
/// The same for a signal nobody judges: so slow a drift is told, but refuses no result.
pub const SOON: f64 = 10.0;
/// ... unless it gets faster and has moved by more than this part of its value.
pub const GROWN: f64 = 0.01;

/// [`to_go`]: which of the two windows have to show that a drift gets faster, so that it has no end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Faster {
    /// One of them.
    One,
    /// One of them, unless in the other the steps clearly get smaller or turn round: for a signal that
    /// is judged. (With both, growth by e per run is missed: the short window sees half of it.)
    Unopposed,
    /// Both; else it is a drift like any other.
    Both,
}
/// Standard deviations a step between two windows is uncertain by.
const UNSURE: f64 = 3.0;
/// ... and part of itself: a fast part that is still fading makes a slow drift look as if it would end
/// soon.
const SPEED: f64 = 0.02;
/// A drift that gets faster by this factor per window has no end ...
pub const GROWS: f64 = 1.2;
/// ... when it is more than this part of the signal per window: less can be rounding.
pub const GROWS_FROM: f64 = 1e-5;

fn mean(y: &[f64]) -> f64 {
    y.iter().sum::<f64>() / y.len() as f64
}

/// In the message of a run that ended before the delays of the circuit have passed: what looks at rest may only
/// wait for the first wave.
pub const DELAYED: &str = "the longest delay of the circuit is";

/// How far a signal of the size `most` can still move from its mean over the last quarter of the
/// run: `y` has one value per period (its mean, its highest or lowest value) or per block of periods,
/// from the change on; and whether it drifts by more than its scatter explains. An upper bound at
/// three standard deviations, for circuits without a time constant above `runs` times the run.
///
/// Three windows that follow each other give two steps `D1`, `D2`. One part that decays has
/// `D2^2 / (D1 - D2)` still to go. Scatter (a beat, edges between the time points) can hide or feign the
/// decay, and so can a second part; so both steps are taken at their worst within [`UNSURE`] and
/// [`SPEED`]; where no decay is left for sure, the
/// drift goes on for that time. The larger result of the last three quarters and the
/// last three eighths counts, so that a fast part does not hide a slow one, but no more than
/// the drift of a line through the last three quarters makes in that time. Infinite: the drift grows ([`Faster`]), there
/// are fewer than [`MIN_BLOCKS`] values, or one is no number.
///
/// Limits: a drift far below the scatter leaves no trace in the values, and a fast part that fades against
/// a slow one at the edge of the range hides up to a fifth of it. A run that is longer shows both.
pub fn to_go(y: &[f64], most: f64, runs: f64, faster: Faster) -> (f64, bool) {
    let n = y.len();
    if n < MIN_BLOCKS || y.iter().any(|v| !v.is_finite()) {
        return (f64::INFINITY, false);
    }
    let (one, q) = scatter(&y[n - 3 * n / 8..]);
    let unsure = |w: usize| UNSURE * one * (q as f64 / w as f64).sqrt();
    let steps = [n / 4, n / 8].map(|w| {
        let c = [3, 2, 1].map(|k| mean(&y[n - k * w..n - (k - 1) * w]));
        let u = std::f64::consts::SQRT_2 * unsure(w);
        (w, c[1] - c[0], c[2] - c[1], u)
    });
    let up = steps.map(|(_, d1, d2, u)| {
        let (a1, a2) = (d1.abs(), d2.abs());
        d1 * d2 >= 0.0 && a2 - u > GROWS * (a1 + u) && a2 > GROWS_FROM * most
    });
    let down = steps.map(|(_, d1, d2, u)| {
        let (a1, a2) = (d1.abs(), d2.abs());
        match d1 * d2 >= 0.0 {
            true => a2 + u < a1 - u,
            false => a1 > u && a2 > u,
        }
    });
    if match faster {
        Faster::One => up[0] || up[1],
        Faster::Unopposed => (up[0] && !down[1]) || (up[1] && !down[0]),
        Faster::Both => up[0] && up[1],
    } {
        return (f64::INFINITY, true);
    }
    let mut go: f64 = 0.0;
    for (w, d1, d2, u) in steps {
        let (a1, a2) = (d1.abs(), d2.abs());
        let same = d1 * d2 >= 0.0;
        let (a1, a2) = (
            if same { a1 * (1.0 - SPEED) - u } else { 0.0 },
            a2 * (1.0 + SPEED) + u,
        );
        let on = runs * n as f64 / w as f64 * a2;
        go = fmax(
            go,
            if a1 > a2 {
                fmin(on, a2 * a2 / (a1 - a2))
            } else {
                on
            },
        );
    }
    let late = &y[n - 3 * n / 4..];
    let m = late.len();
    let (rise, u) = (line(late).0, 12f64.sqrt() * unsure(m));
    let on = runs * n as f64 / m as f64 * (rise + u);
    // (a constant has the drift of the last bits)
    (fmin(go, on), rise > u && rise > GROWS_FROM * most)
}

/// The standard deviation of a mean over `q` values, and `q`, a sixth of `v`: from the single
/// values and from the six means (a beat), without the parabola through `v` (a drift is no scatter).
fn scatter(v: &[f64]) -> (f64, usize) {
    let m = v.len() as f64;
    let at = |i: usize| i as f64 - 0.5 * (m - 1.0);
    let bow = |x: f64| x * x - (m * m - 1.0) / 12.0;
    let fit = |p: &dyn Fn(f64) -> f64| {
        let (a, b) = (v.iter().enumerate()).fold((0.0, 0.0), |(a, b), (i, y)| {
            let p = p(at(i));
            (a + p * y, b + p * p)
        });
        a / b
    };
    let (c0, c1, c2) = (mean(v), fit(&|x| x), fit(&bow));
    let r: Vec<f64> = (v.iter().enumerate())
        .map(|(i, y)| y - c0 - c1 * at(i) - c2 * bow(at(i)))
        .collect();
    let q = v.len() / 6;
    let sq = |s: f64, d: f64| s + d * d;
    let single = (r.iter().copied().fold(0.0, sq) / (m - 3.0)).sqrt();
    let means = (r.chunks_exact(q).take(6).map(mean).fold(0.0, sq) / 3.0).sqrt();
    (fmax(single / (q as f64).sqrt(), means), q)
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

    /// As for a signal that is judged.
    fn judged(y: &[f64], most: f64) -> (f64, bool) {
        to_go(y, most, SLOWEST, Faster::Unopposed)
    }

    #[test]
    fn what_is_still_to_go() {
        // a decay without scatter: never too little, and close to it
        for tau in [0.1, 0.3, 1.0, 3.0, 10.0, 30.0, 100.0] {
            for a in [-0.5, 0.5] {
                let f = |k: u32| 2.0 + a * fs_libm::exp(-f64::from(k) / (100.0 * tau));
                let y: Vec<f64> = (0..100).map(f).collect();
                let left = (mean(&y[75..]) - 2.0).abs();
                let (go, drifts) = judged(&y, 2.5);
                assert!(go >= 0.99 * left && drifts, "{tau}: {go} of {left}");
                // (2 % of each step: 1.4 times the rest at 0.3, 1.66 times at 1)
                assert!(tau > 1.0 || go < 1.7 * left + 1e-3, "{tau}: {go} of {left}");
            }
        }
        let (go, drifts) = judged(&[1.0; 40], 1.0);
        assert!(go < 1e-12 && !drifts);
        // too short, no number, growth
        assert_eq!(judged(&[1.0; 23], 1.0).0, f64::INFINITY);
        assert_eq!(judged(&[f64::NAN; 40], 1.0).0, f64::INFINITY);
        let grows: Vec<f64> = (0..80).map(|k| fs_libm::exp(f64::from(k) / 20.0)).collect();
        assert_eq!(judged(&grows, 50.0), (f64::INFINITY, true));
        // growth by e^1 per run, and 1 % of the way to the limit is done: no pass, clean and with a
        // little scatter; both windows together would not see it
        for g in [1.0, 1.4, 2.0, 5.0] {
            for jitter in [0.0, 1e-5] {
                let f = |k: u32| {
                    let x = f64::from(k) / 99.0 - 1.0;
                    1.0 + 1e-3 * fs_libm::exp(g * x) + jitter * scatter(f64::from(k))
                };
                let y: Vec<f64> = (0..100).map(f).collect();
                assert_eq!(judged(&y, 1.0).0, f64::INFINITY, "{g} {jitter}");
                let soon = to_go(&y, 1.0, SOON, Faster::Both).0;
                assert!(g > 1.4 || soon < 0.1, "{g}: {soon}");
            }
        }
        // per signal: one that rests, one that drifts by 1e-3 per period
        let mut d = Detector::new(SSTOL, vec![1e-9; 2], 0.0, &[5.0, 0.0]);
        for k in 1..=90 {
            let t = f64::from(k);
            d.advance(t, &[5.0, 1e-3 * t]);
            d.end_period();
        }
        let a = d.ahead();
        assert!(a[0].slow < 1e-9 && a[0].moved < 1e-9, "{a:?}");
        assert!(
            !a[0].drifts && a[1].drifts && (a[0].size, a[1].size) == (5.0, 0.09),
            "{a:?}"
        );
        // 0.09 per run, and that is its value
        assert!((a[1].slow - 100.0).abs() < 1.5, "{a:?}");
        assert!((a[1].soon - 10.0).abs() < 0.2, "{a:?}");
        // (from the middle of the second quarter to the end)
        assert!((a[1].moved - 0.62).abs() < 0.02, "{a:?}");
    }

    /// Growth so fast that only the last window shows it: it counts from 1 to 2 % of the value on; a
    /// drift that does not grow stays one.
    #[test]
    fn growth_out_of_nothing_counts() {
        let of = |f: &dyn Fn(f64) -> f64| {
            let mut d = Detector::new(SSTOL, vec![1e-9], 0.0, &[f(0.0)]);
            for k in 1..=100 {
                let t = f64::from(k);
                d.advance(t, &[f(t / 100.0)]);
                d.end_period();
            }
            d.ahead()[0]
        };
        for g in [14.0, 20.0] {
            let grows = |way: f64| of(&|x| 1.0 + way * fs_libm::exp(g * (x - 1.0)));
            let a = grows(0.02);
            assert!(a.drifts && a.soon > 0.1, "{g}: {a:?}");
            // (at e^20 the bend counts as scatter: a drift, no growth)
            assert_eq!(a.soon.is_infinite(), g < 20.0, "{g}: {a:?}");
            assert!((0.015..0.02).contains(&a.moved), "{g}: {a:?}");
            // the limit of the rule: told, but no more
            let a = grows(0.005);
            assert!(a.slow > 0.1 && a.soon < 0.1, "{g}: {a:?}");
        }
        for way in [0.02, 0.05] {
            for tau in [0.3, 1.0, 3.0, 100.0] {
                let a = of(&|x| 1.0 - way * fs_libm::exp(-x / tau));
                assert!(
                    a.soon.is_finite() && a.slow.is_finite(),
                    "{way} {tau}: {a:?}"
                );
            }
        }
    }

    /// A slow part under scatter and under a beat: the end is within what is said to be to go.
    #[test]
    fn scatter_hides_no_drift() {
        let (mut wrong, mut all) = (0, 0);
        for tau in [0.3, 1.0, 3.0, 10.0, 30.0, 100.0] {
            for size in [0.02, 0.1, 0.3] {
                for n in 0..200 {
                    let part = 1.0 + f64::from(n);
                    let turn = 0.05 + 0.002 * f64::from(n);
                    let f = |k: u32| {
                        let k = f64::from(k);
                        let s = match n % 2 {
                            0 => scatter(k + 1000.0 * f64::from(n)),
                            _ => fs_libm::sin(2.0 * std::f64::consts::PI * turn * k),
                        };
                        0.5 * size * s - part * fs_libm::exp(-k / (100.0 * tau))
                    };
                    let y: Vec<f64> = (0..100).map(f).collect();
                    // the scatter itself is no drift
                    let left = -mean(&y[75..]) - size;
                    wrong += usize::from(judged(&y, part).0 < left);
                    all += 1;
                }
            }
        }
        // three standard deviations
        assert!(wrong * 200 < all, "{wrong} of {all}");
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

    /// The factor of a rule per step against `exp(j wh)`.
    #[test]
    fn step_errors_of_the_rules() {
        for wh in [0.01, 0.03, 0.06] {
            let (c, s) = (fs_libm::cos(wh), fs_libm::sin(wh));
            // |factor - exp(j wh)| for y' = j w y
            let off = |re: f64, im: f64| ((re - c) * (re - c) + (im - s) * (im - s)).sqrt();
            let near = |a: f64, b: f64| assert!((a / b - 1.0).abs() < 2.0 * wh, "{wh}: {a} {b}");
            // backward Euler: 1 / (1 - j wh)
            let n = 1.0 + wh * wh;
            near(off(1.0 / n, wh / n), step_error(wh, 1, false));
            // trapezoidal: (1 + j wh/2) / (1 - j wh/2)
            let u = 0.25 * wh * wh;
            near(
                off((1.0 - u) / (1.0 + u), wh / (1.0 + u)),
                step_error(wh, 2, false),
            );
            // Gear 2: the residual of 3/2 y0 - 2 y1 + 1/2 y2 = j wh y0 at the exact solution,
            // over the 1 (= 3/2 - 1/2) by which the principal factor answers to it
            let (c2, s2) = (fs_libm::cos(2.0 * wh), fs_libm::sin(2.0 * wh));
            let re = 1.5 - 2.0 * c + 0.5 * c2;
            let im = 2.0 * s - 0.5 * s2 - wh;
            near((re * re + im * im).sqrt(), step_error(wh, 2, true));
        }
        // 100 steps per period and 318 periods: 0.66 rad
        let wh = 2.0 * std::f64::consts::PI / 100.0;
        assert!((318.0 * 100.0 * step_error(wh, 2, false) - 0.657).abs() < 0.002);
    }

    /// Block means of `end + sum c exp(-k / n + j k d)`.
    fn blocks(end: [f64; 2], parts: &[(f64, f64, f64)], noise: f64) -> Vec<[f64; 2]> {
        (0..PROBE_BLOCKS)
            .map(|k| {
                let k = k as f64;
                let mut z = [
                    end[0] + noise * scatter(k),
                    end[1] + noise * scatter(k + 50.0),
                ];
                for &(c, n, d) in parts {
                    let a = c * fs_libm::exp(-k / n);
                    z[0] += a * fs_libm::cos(k * d);
                    z[1] += a * fs_libm::sin(k * d);
                }
                z
            })
            .collect()
    }

    #[test]
    fn the_limit_of_one_part_is_exact() {
        for n in [0.3, 2.0, 10.0, 80.0] {
            for d in [0.0, 0.02, -0.1] {
                let z = blocks([1.1, 0.2], &[(-0.1, n, d)], 0.0);
                let e = match limit(&z, [1.0, 0.2], 100.0, 1e-3) {
                    Limit::At(e) if n < 1.0 => e,
                    Limit::Rough(e) if n > 1.0 => e,
                    l => panic!("{n} {d}: {l:?}"),
                };
                let off = (e[0] - 1.1).abs() + (e[1] - 0.2).abs();
                assert!(off < 1.5e-3, "{n} {d}: {e:?}");
            }
        }
    }

    #[test]
    fn a_value_that_moves_has_not_arrived() {
        // a detector that follows a resonance starts slowly: no single decaying part
        let z: Vec<[f64; 2]> = (0..PROBE_BLOCKS)
            .map(|k| [1.0 + 1e-4 * (k * k) as f64, 0.0])
            .collect();
        assert!(matches!(limit(&z, [1.0, 0.0], 100.0, 1e-4), Limit::Open(l) if l > 0.01));
        // two slow parts: whatever comes out, it is not taken for an arrival
        for (a, b) in [(-0.1, 0.05), (0.02, 0.1), (-0.1, -0.1)] {
            let z = blocks([1.0, 0.0], &[(a, 80.0, 0.01), (b, 250.0, 0.0)], 1e-7);
            let l = limit(&z, [1.0 + a + b, 0.0], 300.0, 1e-3);
            assert!(!matches!(l, Limit::At(_)), "{a} {b}: {l:?}");
        }
        let z = vec![[f64::NAN; 2]; PROBE_BLOCKS];
        assert_eq!(limit(&z, [1.0, 0.0], 9.0, 1e-4), Limit::Open(f64::INFINITY));
    }

    #[test]
    fn scatter_is_no_movement() {
        // another level at once, with scatter: a converter's ripple with other steps
        for noise in [0.0, 1e-4, 3e-3] {
            let z = blocks([1.02, 0.0], &[], noise);
            let Limit::At(e) = limit(&z, [1.0, 0.0], 500.0, 1e-4) else {
                panic!("{noise}")
            };
            assert!((e[0] - 1.02).abs() <= noise + 1e-15, "{noise}: {e:?}");
        }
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

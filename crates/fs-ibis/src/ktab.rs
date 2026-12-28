//! The switching functions `ku(t)`, `kd(t)` of one edge from the waveforms of the file.
//!
//! At each time the current balance of a fixture (`R_fixture` to `V_fixture`, `C_fixture`) is one
//! linear equation in `ku` and `kd`:
//!
//! ```text
//! ku Ipu(V) + kd Ipd(V) = -( (C_comp + C_fixture) dV/dt + (V - V_fixture)/R_fixture + Iclamp(V) )
//! ```
//!
//! so two waveforms of the same edge into different fixtures give both (Tehrani, Chen, Fang, ECTC
//! 1996; with C_comp: Muranyi, IBIS Summit June 2003).

use crate::check::MIN_SWING;
use crate::data::Waveform;
use crate::edges::Drive;
use crate::part::IbisPart;
use crate::pwl::below;
use crate::replay::{replay, simulate};
use crate::{Corner, Level, fmax, fmin};

/// Knots per interval of the time axis of the waveforms.
pub const REFINE: usize = 8;
/// Two equations count as independent above this normalised determinant.
pub const MIN_DET: f64 = 1e-3;
/// Weight of the equation `ku + kd = 1` next to two waveforms, as a part of the largest current.
pub const WEAK: f64 = 1e-3;
/// An edge begins and ends where `k` has moved by this part of its change.
pub const FLAT: f64 = 0.02;
/// Allowed error of `k` between the two ends of a time step.
pub const STEP_TOL: f64 = 3e-2;
/// Least number of steps while `ku` or `kd` moves, and in the same time after that.
pub const STEPS_EDGE: f64 = 20.0;
pub const STEPS_AFTER: f64 = 6.0;
/// ... but never shorter than this part of the table: waveforms written by a simulator have points
/// that lie femtoseconds apart, and the noise between them is no edge.
pub const STEP_FLOOR: f64 = 1e-6;
/// Disagreement of a waveform's end level with the I/V tables that is reported, part of the swing.
pub const DC_NOTICE: f64 = 0.02;
/// Times closer than this part of the table are one time (rounding of the text).
const SAME_TIME: f64 = 1e-9;
/// A solution that reproduces its own waveforms worse than this part of the swing (and worse than
/// 1.5 times the disagreement of the settled levels) is compared with one inside 0..1.
pub const SELF_TEST: f64 = 0.02;
/// Loads (ohm, to either supply) of the test whether a driver runs away: nearly open, a light load
/// and a line; the pad takes another way with each.
pub const TEST_LOADS: [f64; 3] = [1e6, 1e3, 50.0];
/// The pad may leave the range of supplies and waveforms by this part of the supply.
pub const BEYOND: f64 = 0.5;
/// Points of the edge that is made from `[Ramp]`.
const RAMP_POINTS: usize = 33;

/// How `ku` and `kd` were found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    /// Two waveforms, two unknowns.
    TwoWaveforms,
    /// One waveform and `ku + kd = 1`.
    OneWaveform,
    /// Only one of pull-up and pull-down exists.
    OneSided,
    /// No waveform: a straight edge from `[Ramp]`.
    Ramp,
}

/// `ku(t)` and `kd(t)` of one edge: straight lines between the knots, time 0 = the switching of
/// the input. Before the first and after the last knot the values are exactly 0 or 1.
#[derive(Clone, Debug, PartialEq)]
pub struct KTable {
    pub t: Vec<f64>,
    pub ku: Vec<f64>,
    pub kd: Vec<f64>,
    /// Longest time step that starts in each interval (one less than knots), see [`steps`].
    pub step: Vec<f64>,
    /// End of the lead-in and start of the tail: outside of them `k` is nearly constant.
    pub active: (f64, f64),
    pub method: Method,
    /// Lines of the waveforms used (0 = none).
    pub lines: [usize; 2],
    /// Smallest normalised determinant, and how many knots were too close to singular: with two
    /// waveforms the weak equation decides there, with one the neighbours do.
    pub det: f64,
    pub singular: usize,
    /// As solved, minus the exact end value: ku first, ku last, kd first, kd last.
    pub end_error: [f64; 4],
}

impl KTable {
    /// `(ku, kd)` at `t`.
    pub fn at(&self, t: f64) -> (f64, f64) {
        let n = self.t.len() - 1;
        if t <= self.t[0] {
            return (self.ku[0], self.kd[0]);
        }
        if t >= self.t[n] {
            return (self.ku[n], self.kd[n]);
        }
        let i = below(&self.t, t);
        let x = (t - self.t[i]) / (self.t[i + 1] - self.t[i]);
        let lin = |k: &[f64]| k[i] + x * (k[i + 1] - k[i]);
        (lin(&self.ku), lin(&self.kd))
    }

    /// Some `k` is below 0 by more than noise: a negative conductance that counts.
    pub(crate) fn active_conductance(&self) -> bool {
        self.ku.iter().chain(&self.kd).any(|k| *k < -FLAT)
    }

    /// The longest step from `t`; infinite after the end.
    pub fn step_at(&self, t: f64) -> f64 {
        step_at(&self.t, &self.step, t)
    }
}

pub(crate) fn step_at(ts: &[f64], step: &[f64], t: f64) -> f64 {
    let n = ts.len() - 1;
    if t >= ts[n] {
        f64::INFINITY
    } else {
        step[if t < ts[0] { 0 } else { below(ts, t) }]
    }
}

/// The time at which `far(k)`, the distance of the table from its start, exceeds `tol`; the
/// length of the table when it never does.
pub(crate) fn slack(t: &[f64], tol: f64, far: impl Fn(usize) -> f64) -> f64 {
    let n = t.len();
    for i in 1..n {
        let b = far(i);
        if b > tol {
            let a = far(i - 1);
            let x = (tol - a) / (b - a);
            return t[i - 1] + x * (t[i] - t[i - 1]);
        }
    }
    t[n - 1]
}

/// A waveform of one corner, times counted from the origin of the model.
#[derive(Clone, Debug)]
pub struct Wave {
    pub line: usize,
    pub rising: bool,
    pub t: Vec<f64>,
    pub v: Vec<f64>,
    pub r: f64,
    pub vf: f64,
    pub cf: f64,
    /// Taken at the pin, through L or R of a fixture or device: not usable for a solution.
    pub reactive: bool,
    /// `C_fixture` cannot be charged by the driver (a wrong unit, for example farads).
    pub excess: bool,
}

impl Wave {
    pub(crate) fn new(w: &Waveform, c: Corner, origin: f64) -> Wave {
        let (mut t, v) = w.table.column(c);
        t.iter_mut().for_each(|x| *x -= origin);
        let or0 = |x: f64| if x.is_nan() { 0.0 } else { x };
        Wave {
            line: w.line,
            rising: w.rising,
            t,
            v,
            r: w.r_fixture,
            vf: c.of(&w.v_fixture),
            cf: or0(w.c_fixture),
            reactive: [w.l_fixture, w.r_dut, w.l_dut, w.c_dut]
                .iter()
                .any(|x| *x != 0.0),
            excess: false,
        }
    }

    pub(crate) fn usable(&self) -> bool {
        !self.reactive
            && !self.excess
            && self.r > 0.0
            && self.vf.is_finite()
            && self.cf >= 0.0
            && self.t.len() > 1
    }

    /// The least current that moves the charge of `C_fixture` in the length of the waveform.
    fn needs(&self) -> f64 {
        self.cf * (self.v[self.v.len() - 1] - self.v[0]).abs()
            / (self.t[self.t.len() - 1] - self.t[0])
    }

    /// Difference of highest and lowest voltage.
    pub fn swing(&self) -> f64 {
        let hi = self.v.iter().fold(f64::NEG_INFINITY, |a, b| fmax(a, *b));
        let lo = self.v.iter().fold(f64::INFINITY, |a, b| fmin(a, *b));
        hi - lo
    }
}

/// Shape-preserving cubic through the points (Fritsch, Carlson, SIAM J. Numer. Anal. 17, 1980;
/// weighted harmonic slopes: Fritsch, Butland, SIAM J. Sci. Stat. Comput. 5, 1984); slope 0 at
/// both ends, constant outside. No overshoot is added and the slope is continuous.
pub struct Cubic<'a> {
    t: &'a [f64],
    v: &'a [f64],
    m: Vec<f64>,
}

impl<'a> Cubic<'a> {
    pub fn new(t: &'a [f64], v: &'a [f64]) -> Cubic<'a> {
        let n = t.len();
        let mut m = vec![0.0; n];
        for i in 1..n.max(1) - 1 {
            let (h0, h1) = (t[i] - t[i - 1], t[i + 1] - t[i]);
            let (s0, s1) = ((v[i] - v[i - 1]) / h0, (v[i + 1] - v[i]) / h1);
            if (s0 > 0.0 && s1 > 0.0) || (s0 < 0.0 && s1 < 0.0) {
                let (w0, w1) = (2.0 * h1 + h0, h1 + 2.0 * h0);
                m[i] = (w0 + w1) / (w0 / s0 + w1 / s1);
            }
        }
        Cubic { t, v, m }
    }

    /// Value and slope.
    pub fn at(&self, t: f64) -> (f64, f64) {
        let n = self.t.len() - 1;
        if t <= self.t[0] {
            return (self.v[0], 0.0);
        }
        if t >= self.t[n] {
            return (self.v[n], 0.0);
        }
        let i = below(self.t, t);
        let h = self.t[i + 1] - self.t[i];
        let x = (t - self.t[i]) / h;
        let y = 1.0 - x;
        let (a, b, p, q) = (self.v[i], self.v[i + 1], self.m[i], self.m[i + 1]);
        let v = a * ((1.0 + 2.0 * x) * (y * y))
            + b * ((x * x) * (3.0 - 2.0 * x))
            + h * (p * (x * (y * y)) - q * ((x * x) * y));
        let d = (b - a) / h * (6.0 * x * y) + p * (y * (1.0 - 3.0 * x)) + q * (x * (3.0 * x - 2.0));
        (v, d)
    }
}

/// Times of all tables, rising, nearly equal ones once, each interval cut into [`REFINE`] parts.
pub(crate) fn knots(ts: &[&[f64]]) -> Vec<f64> {
    let mut a: Vec<f64> = ts.iter().flat_map(|t| t.iter().copied()).collect();
    a.sort_by(f64::total_cmp);
    let tiny = SAME_TIME * (a[a.len() - 1] - a[0]);
    let mut b: Vec<f64> = Vec::with_capacity(a.len());
    for t in a {
        if b.last().is_none_or(|l| t - l > tiny) {
            b.push(t);
        }
    }
    let mut o = Vec::with_capacity(b.len() * REFINE);
    for w in b.windows(2) {
        let h = w[1] - w[0];
        for j in 0..REFINE {
            o.push(w[0] + h * (j as f64 / REFINE as f64));
        }
    }
    o.push(b[b.len() - 1]);
    o
}

/// The two waveforms whose end levels differ most; ties: first in the file.
fn pick<'a>(ws: &[&'a Wave]) -> Vec<&'a Wave> {
    if ws.len() < 2 {
        return ws.to_vec();
    }
    let level = |w: &Wave| w.v[0] + w.v[w.v.len() - 1];
    let (mut best, mut at) = (-1.0, (0, 1));
    for i in 0..ws.len() {
        for j in i + 1..ws.len() {
            let d = (level(ws[i]) - level(ws[j])).abs();
            if d > best {
                (best, at) = (d, (i, j));
            }
        }
    }
    vec![ws[at.0], ws[at.1]]
}

/// `k` inside `lim`.
fn bound(k: f64, lim: (f64, f64)) -> f64 {
    fmax(lim.0, fmin(lim.1, k))
}

/// `ku` and `kd` of two equations `r[0] ku + r[1] kd = r[2]` and the weak third one
/// `ku + kd = 1`, as least squares.
///
/// Where the two waveforms fix both unknowns, the third equation moves the balance of the
/// currents by at most `WEAK / 2` of the largest current per unit of `1 - ku - kd`. Where they
/// fix only one (both pads at a voltage at which one switch carries nothing, as in a driver
/// that never turns off fully), the other one follows from it instead of from the noise.
/// NaN when even that does not fix both. `ku` and `kd` stay inside `lim`.
fn solve(r: &[f64; 3], s: &[f64; 3], size: f64, lim: (f64, f64)) -> (f64, f64) {
    let bound = |k: f64| bound(k, lim);
    let w2 = WEAK * WEAK;
    let n = |x: &[f64; 3]| [x[0] / size, x[1] / size, x[2] / size];
    let (r, s) = (n(r), n(s));
    let uu = r[0] * r[0] + s[0] * s[0] + w2;
    let ud = r[0] * r[1] + s[0] * s[1] + w2;
    let dd = r[1] * r[1] + s[1] * s[1] + w2;
    let u = r[0] * r[2] + s[0] * s[2] + w2;
    let d = r[1] * r[2] + s[1] * s[2] + w2;
    let det = uu * dd - ud * ud;
    if !(det > 0.1 * w2 * (uu + dd)) {
        return (f64::NAN, f64::NAN);
    }
    let (ku, kd) = ((u * dd - d * ud) / det, (uu * d - ud * u) / det);
    if bound(ku) == ku && bound(kd) == kd {
        return (ku, kd);
    }
    // the sum of squares is convex: its smallest value in the square lies on one of the four sides
    let cost =
        |(a, b): (f64, f64)| (a * (uu * a - 2.0 * u) + b * (dd * b - 2.0 * d)) + 2.0 * ud * a * b;
    let side_u = |a: f64| (a, bound((d - ud * a) / dd));
    let side_d = |b: f64| (bound((u - ud * b) / uu), b);
    let mut best = side_u(lim.0);
    for q in [side_u(lim.1), side_d(lim.0), side_d(lim.1)] {
        if cost(q) < cost(best) {
            best = q;
        }
    }
    best
}

/// NaN between two numbers: straight line in time; before the first and after the last: held.
fn fill(t: &[f64], k: &mut [f64]) -> bool {
    let good: Vec<usize> = (0..k.len()).filter(|&i| !k[i].is_nan()).collect();
    let (Some(&first), Some(&last)) = (good.first(), good.last()) else {
        return false;
    };
    let (a, b) = (k[first], k[last]);
    k[..first].fill(a);
    k[last + 1..].fill(b);
    for g in good.windows(2) {
        let (i, j) = (g[0], g[1]);
        for m in i + 1..j {
            k[m] = k[i] + (t[m] - t[i]) / (t[j] - t[i]) * (k[j] - k[i]);
        }
    }
    true
}

/// Makes the ends exactly `a` and `b` by adding the difference where `k` is flat: before it has
/// moved by `d` and after the last time it is that far from its end. The edge itself stays as
/// solved. Returns the flat limits.
pub(crate) fn exact_ends(t: &[f64], k: &mut [f64], a: f64, b: f64, d: f64) -> (f64, f64) {
    let n = k.len() - 1;
    let (k0, k1) = (k[0], k[n]);
    // a curve that ends where it started has no edge: the whole table takes the correction
    let i = (0..=n).find(|&i| (k[i] - k0).abs() > d).unwrap_or(n);
    let j = (0..=n).rev().find(|&i| (k[i] - k1).abs() > d).unwrap_or(0);
    let (i, j) = (i.max(1), j.min(n - 1));
    let (e0, e1) = (a - k0, b - k1);
    for m in 0..=n {
        let mut x = k[m];
        if m < i {
            x += e0 * ((t[i] - t[m]) / (t[i] - t[0]));
        }
        if m > j {
            x += e1 * ((t[m] - t[j]) / (t[n] - t[j]));
        }
        k[m] = x;
    }
    (k[0], k[n]) = (a, b);
    (t[i], t[j])
}

/// How far a straight line from the knot `i` may go so that it, and every shorter one, misses `k` by
/// at most `tol` at the knots `to` (rising, all behind `i`) on its way: the last of them that it
/// reaches, and the time between that one and the next at which it ends. At least the first of `to`;
/// `None` when the line reaches the end.
fn chord(
    t: &[f64],
    k: &[f64],
    i: usize,
    to: impl Iterator<Item = usize>,
    tol: f64,
) -> Option<(usize, f64)> {
    // the slopes with which a line passes all knots so far
    let (mut lo, mut hi) = (f64::NEG_INFINITY, f64::INFINITY);
    let mut last = i;
    for j in to {
        let d = t[j] - t[i];
        let s = (k[j] - k[i]) / d;
        if s < lo || s > hi {
            // `k` crosses the line with the limiting slope on its way to `j`
            let limit = if s < lo { lo } else { hi };
            let m = (k[j] - k[last]) / (t[j] - t[last]);
            let x = (limit * (t[last] - t[i]) - (k[last] - k[i])) / (m - limit);
            return Some((last, t[last] + fmax(0.0, fmin(x, t[j] - t[last]))));
        }
        lo = fmax(lo, s - tol / d);
        hi = fmin(hi, s + tol / d);
        last = j;
    }
    None
}

/// Knots between which straight lines miss none of the curves by more than `tol`: few, however many
/// points the table has.
fn thin(t: &[f64], ks: &[&[f64]], tol: f64) -> Vec<usize> {
    let n = t.len();
    let mut o = vec![];
    let mut i = 0;
    while i < n - 1 {
        i = (ks.iter().filter_map(|k| chord(t, k, i, i + 1..n, tol)))
            .fold(n - 1, |m, (j, _)| m.min(j));
        o.push(i);
    }
    o
}

/// The longest step over the bend at the knot `i`: it misses `h s / 4`, `s` = change of the slope.
fn bend(t: &[f64], k: &[f64], i: usize) -> f64 {
    if i + 1 >= t.len() {
        return f64::INFINITY;
    }
    let slope = |i: usize| (k[i + 1] - k[i]) / (t[i + 1] - t[i]);
    // without a bend: infinite
    4.0 * STEP_TOL / (slope(i) - slope(i - 1)).abs()
}

/// The longest step per interval: the straight line of a step misses each of the curves by at most
/// [`STEP_TOL`], and the pad, which follows them through its capacitance and the load, gets
/// [`STEPS_EDGE`] points while they move and [`STEPS_AFTER`] in the same time after that; from then on
/// the steps may grow with the time since the end of the edge.
pub(crate) fn steps(t: &[f64], ks: &[&[f64]]) -> Vec<f64> {
    let n = t.len();
    let all = t[n - 1] - t[0];
    // where the first one begins and the last one ends to move
    let (mut a, mut b) = (t[n - 1], t[0]);
    for k in ks {
        let range = |(l, h): (f64, f64), x: &f64| (fmin(l, *x), fmax(h, *x));
        let (l, h) = k.iter().fold((k[0], k[0]), range);
        let far = |x: f64, end: f64| (x - end).abs() > FLAT * (h - l);
        if let Some(i) = (0..n).find(|&i| far(k[i], k[0])) {
            a = fmin(a, t[i - 1]);
        }
        if let Some(i) = (0..n).rev().find(|&i| far(k[i], k[n - 1])) {
            b = fmax(b, t[i + 1]);
        }
    }
    let least = |f: &dyn Fn(&[f64]) -> f64| ks.iter().fold(f64::INFINITY, |h, k| fmin(h, f(k)));
    // latest end of a step from each knot
    let few = thin(t, ks, STEP_TOL / 8.0);
    let end: Vec<f64> = (0..n)
        .map(|i| {
            let to = &few[few.partition_point(|&j| j <= i)..];
            least(&|k| {
                chord(t, k, i, to.iter().copied(), STEP_TOL * 7.0 / 8.0)
                    .map_or(f64::INFINITY, |(_, end)| end)
            })
        })
        .collect();
    (0..n - 1)
        .map(|i| {
            // from anywhere in the interval, so from its end
            let past = fmin(end[i], end[i + 1]) - t[i + 1];
            // or within one interval over the next knot
            let h = least(&|k| fmin(bend(t, k, i + 1), bend(t, k, i + 2)));
            let follow = fmax(past, fmin(h, t[i + 1] - t[i]));
            let resolve = if t[i + 1] <= a {
                all
            } else if t[i] < b {
                (b - a) / STEPS_EDGE
            } else {
                fmax(b - a, t[i] - b) / STEPS_AFTER
            };
            fmax(fmin(follow, resolve), STEP_FLOOR * all)
        })
        .collect()
}

/// Extracts the edge `rising` of `b` from its waveforms (or its ramp).
pub(crate) fn extract(b: &mut IbisPart, rising: bool) -> Option<KTable> {
    let edge = if rising { "rising" } else { "falling" };
    let most = b.most();
    for w in &mut b.waves {
        w.excess = w.needs() > most + w.swing() / w.r;
    }
    let waves: Vec<Wave> = b
        .waves
        .iter()
        .filter(|w| w.rising == rising)
        .cloned()
        .collect();
    let usable: Vec<&Wave> = waves.iter().filter(|w| w.usable()).collect();
    let bad = waves.iter().find(|w| !w.usable());
    if let Some(w) = bad {
        let why = if w.reactive {
            "it was taken through L_fixture, R_dut, L_dut or C_dut"
        } else if w.excess {
            "the tables of the driver cannot charge its C_fixture in the time of the waveform"
        } else {
            "R_fixture or V_fixture is missing or out of range"
        };
        b.note(
            Level::Warning,
            "waveform-unused",
            w.line,
            format!("{edge} waveform is not used: {why}"),
        );
    }
    let one_sided = b.pullup.is_none() || b.pulldown.is_none();
    let ramp;
    let (used, method) = if usable.is_empty() {
        ramp = ramp_wave(b, rising)?;
        (vec![&ramp], Method::Ramp)
    } else if one_sided {
        // the strongest load: with a weak one the pad follows its capacitance, not the switch
        let first = usable[0];
        let w = usable
            .iter()
            .fold(first, |a, b| if b.r < a.r { b } else { a });
        (vec![w], Method::OneSided)
    } else {
        let p = pick(&usable);
        let m = if p.len() == 2 {
            Method::TwoWaveforms
        } else {
            Method::OneWaveform
        };
        (p, m)
    };
    let free = solve_edge(b, &used, method, rising, (f64::NEG_INFINITY, f64::INFINITY));
    let Some(free) = free else {
        b.note(
            Level::Error,
            "no-solution",
            used[0].line,
            format!("{edge} edge: the switching functions cannot be solved from the waveforms"),
        );
        return None;
    };
    // does the driver follow its own waveforms, and does the pad stay in its range with other loads?
    // [Ramp] is no waveform, only a slope
    let (error, dc) = worst(b, &free, &used);
    let good = |error: f64| method == Method::Ramp || error <= fmax(SELF_TEST, 1.5 * dc);
    let leaves = leaves_range(b, &free);
    if good(error) && !leaves {
        return Some(free);
    }
    let bounded = solve_edge(b, &used, method, rising, (0.0, 1.0));
    let better = bounded.filter(|q| {
        let e = worst(b, q, &used).0;
        (leaves && good(e)) || e < error
    });
    let msg = if better.is_some() {
        "the waveforms contradict each other or the I/V tables: ku and kd that follow them exactly \
         give no usable driver, so both are kept between 0 and 1"
    } else if leaves {
        "ku and kd follow the waveforms, but with another load the pad may leave its range by more \
         than half a supply (it is held there); a run is right only near the load of the waveforms"
    } else {
        return Some(free);
    };
    b.note(
        Level::Notice,
        "switching-range",
        used[0].line,
        format!("{edge} edge: {msg}"),
    );
    Some(better.unwrap_or(free))
}

/// Largest error of the replay of `used` and largest distance of their settled levels from the
/// I/V tables, as parts of the swing. Waveforms without a swing do not count.
fn worst(b: &IbisPart, q: &KTable, used: &[&Wave]) -> (f64, f64) {
    let d = Drive::new(q.clone(), q.clone(), None);
    let least = MIN_SWING * (b.supplies.pullup - b.supplies.pulldown).abs();
    let (mut error, mut dc) = (0.0, 0.0);
    for w in used.iter().filter(|w| w.swing().abs() > least) {
        let f = replay(b, &d, w);
        // a run that leaves the numbers is the worst of all
        let part = if f.part.is_nan() {
            f64::INFINITY
        } else {
            f.part
        };
        error = fmax(error, part);
        // the levels of this edge: `d` has no other one
        let level = |i: usize| b.dc(q.ku[i], q.kd[i], w.r, w.vf);
        let (n, m) = (q.t.len() - 1, w.v.len() - 1);
        let off = fmax((level(0) - w.v[0]).abs(), (level(n) - w.v[m]).abs());
        dc = fmax(dc, off / w.swing().abs());
    }
    (error, dc)
}

/// Pad voltages up to which the extracted `ku` and `kd` hold: supplies and waveforms, and
/// [`BEYOND`] more.
pub(crate) fn reach(b: &IbisPart) -> (f64, f64) {
    let s = &b.supplies;
    let rails = [s.pullup, s.pulldown, s.power_clamp, s.gnd_clamp];
    let waves = b.waves.iter().filter(|w| w.usable());
    let (lo, hi) = waves
        .flat_map(|w| &w.v)
        .chain(&rails)
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(l, h), v| {
            (fmin(l, *v), fmax(h, *v))
        });
    (lo - margin(b), hi + margin(b))
}

/// [`BEYOND`] in volts.
pub(crate) fn margin(b: &IbisPart) -> f64 {
    let s = &b.supplies;
    let (a, c) = (s.pullup - s.pulldown, s.power_clamp - s.gnd_clamp);
    BEYOND * fmax(a.abs(), c.abs())
}

/// A `k` below 0 is a negative conductance: into the load of its waveform the pad is held, into
/// another one it may leave its range, where [`crate::edges::Guard`] holds it.
fn leaves_range(b: &IbisPart, q: &KTable) -> bool {
    let (low, high) = reach(b);
    let s = &b.supplies;
    let runs = TEST_LOADS.map(|r| [(r, s.pulldown), (r, s.pullup)]);
    q.active_conductance()
        && runs.into_iter().flatten().any(|(r, vf)| {
            let run = simulate(b, r, vf, 0.0, &q.t, |i| (q.ku[i], q.kd[i]));
            !run.v.iter().all(|v| (low..=high).contains(v))
        })
}

/// `ku(t)` and `kd(t)` from one or two waveforms, both inside `lim`.
fn solve_edge(
    b: &IbisPart,
    used: &[&Wave],
    method: Method,
    rising: bool,
    lim: (f64, f64),
) -> Option<KTable> {
    let times: Vec<&[f64]> = used.iter().map(|w| &w.t[..]).collect();
    let t = knots(&times);
    let n = t.len();
    // rows of the equations: ku a + kd d = r
    let rows: Vec<Vec<[f64; 3]>> = used
        .iter()
        .map(|w| {
            let q = Cubic::new(&w.t, &w.v);
            t.iter()
                .map(|&t| {
                    let (v, dv) = q.at(t);
                    let (a, d) = (b.pullup_at(v).0, b.pulldown_at(v).0);
                    let (s, _) = b.clamps_at(v);
                    let c = b.capacitance_at(v) + w.cf;
                    [a, d, -(c * dv + (v - w.vf) / w.r + s)]
                })
                .collect()
        })
        .collect();
    let (mut ku, mut kd) = (vec![f64::NAN; n], vec![f64::NAN; n]);
    let mut det = f64::INFINITY;
    let mut singular = 0;
    let two = method == Method::TwoWaveforms;
    // one equation: the coefficient against its largest value
    let coef = |r: &[f64; 3]| match (b.pullup.is_none(), b.pulldown.is_none()) {
        (true, _) => r[1],
        (_, true) => r[0],
        _ => r[0] - r[1],
    };
    let top = rows[0].iter().fold(0.0, |m, r| fmax(m, coef(r).abs()));
    // A single switch far below `lim`: the pad is beyond its supply, pulled there by the gate, and
    // its current says nothing about the switch. The neighbours do: it is still on.
    let single = |k: f64| {
        if k < lim.0 - FLAT {
            f64::NAN
        } else {
            bound(k, lim)
        }
    };
    // the largest current of both switches: the size of the weak equation
    let all = rows.iter().flatten();
    let size = all.fold(0.0, |m, r| fmax(m, fmax(r[0].abs(), r[1].abs())));
    for i in 0..n {
        let r = &rows[0][i];
        let q = if two {
            let s = &rows[1][i];
            let own = ((r[0] * r[0] + r[1] * r[1]) * (s[0] * s[0] + s[1] * s[1])).sqrt();
            let d = r[0] * s[1] - s[0] * r[1];
            (ku[i], kd[i]) = solve(r, s, size, lim);
            if own > 0.0 { d.abs() / own } else { 0.0 }
        } else {
            let c = coef(r);
            if b.pullup.is_none() {
                (ku[i], kd[i]) = (0.0, single(r[2] / c));
            } else if b.pulldown.is_none() {
                (ku[i], kd[i]) = (single(r[2] / c), 0.0);
            } else {
                ku[i] = bound((r[2] - r[1]) / c, lim);
                kd[i] = 1.0 - ku[i];
            }
            if top > 0.0 { c.abs() / top } else { 0.0 }
        };
        det = fmin(det, q);
        singular += usize::from(!(q > MIN_DET));
        if !((two || q > MIN_DET) && ku[i].is_finite() && kd[i].is_finite()) {
            (ku[i], kd[i]) = (f64::NAN, f64::NAN);
        }
    }
    let lines = [used[0].line, used.get(1).map_or(0, |w| w.line)];
    if !(fill(&t, &mut ku) && fill(&t, &mut kd)) {
        return None;
    }
    // high: pull-up on, pull-down off
    let on = |x: bool| if x { 1.0 } else { 0.0 };
    let (u0, u1) = if b.pullup.is_none() {
        (0.0, 0.0)
    } else {
        (on(!rising), on(rising))
    };
    let (d0, d1) = if b.pulldown.is_none() {
        (0.0, 0.0)
    } else {
        (on(rising), on(!rising))
    };
    let end_error = [ku[0] - u0, ku[n - 1] - u1, kd[0] - d0, kd[n - 1] - d1];
    let mut active = (t[n - 1], t[0]);
    for (k, a, z) in [(&mut ku, u0, u1), (&mut kd, d0, d1)] {
        if a != z {
            let d = FLAT * (k[n - 1] - k[0]).abs();
            let (i, j) = exact_ends(&t, k, a, z, d);
            active = (fmin(active.0, i), fmax(active.1, j));
        } else {
            k.fill(a);
        }
    }
    let step = steps(&t, &[&ku, &kd]);
    Some(KTable {
        t,
        ku,
        kd,
        step,
        active,
        method,
        lines,
        det,
        singular,
        end_error,
    })
}

/// Voltage of the ramp load and the settled levels before and after the edge. The load pulls
/// against the side that switches on; one-sided drivers need it always on the other side, ECL
/// outputs at 2 V below their supply. A switch may carry nothing between the supplies (a stage
/// that only pulls one way, with a table for the other side that starts beyond the supply): a load
/// that then shows no edge goes to the other side.
pub(crate) fn ramp_levels(b: &IbisPart, r_load: f64, rising: bool) -> (f64, [f64; 2]) {
    let vf = if b.model_type.ecl() {
        b.supplies.pullup - 2.0
    } else if b.pullup.is_none() {
        b.supplies.pullup
    } else if b.pulldown.is_none() || rising {
        b.supplies.pulldown
    } else {
        b.supplies.pullup
    };
    let levels = |vf: f64| {
        let (high, low) = (b.dc(1.0, 0.0, r_load, vf), b.dc(0.0, 1.0, r_load, vf));
        if rising { [low, high] } else { [high, low] }
    };
    let s = &b.supplies;
    let least = MIN_SWING * (s.pullup - s.pulldown).abs();
    let flat = |[a, z]: [f64; 2]| (z - a).abs() <= least;
    let own = levels(vf);
    if flat(own) && !b.model_type.ecl() {
        let other = if vf == s.pullup { s.pulldown } else { s.pullup };
        let q = levels(other);
        if !flat(q) {
            return (other, q);
        }
    }
    (vf, own)
}

/// A straight edge with the duration of `[Ramp]` (dV/dt is 20 to 80 %, so the whole edge takes
/// `dt / 0.6`) between the DC levels of the I/V tables into `R_load`.
fn ramp_wave(b: &mut IbisPart, rising: bool) -> Option<Wave> {
    let edge = if rising { "rising" } else { "falling" };
    let Some(r) = b.ramp.clone() else {
        b.note(
            Level::Error,
            "no-edge-data",
            b.line,
            format!("{edge} edge: neither a usable waveform nor [Ramp]"),
        );
        return None;
    };
    let v = if rising { r.rise } else { r.fall };
    let c = b.corner as usize;
    let (_, dt) = if v[c].0.is_nan() || v[c].1.is_nan() {
        v[0]
    } else {
        v[c]
    };
    let (vf, [a, z]) = ramp_levels(b, r.r_load, rising);
    let ok = dt > 0.0 && dt.is_finite() && r.r_load > 0.0 && a.is_finite() && z.is_finite();
    if !ok || a == z {
        b.note(
            Level::Error,
            "no-edge-data",
            r.line,
            format!("{edge} edge: [Ramp] and the I/V tables give no edge"),
        );
        return None;
    }
    let span = dt / 0.6;
    let n = RAMP_POINTS - 1;
    let x = |i: usize| i as f64 / n as f64;
    Some(Wave {
        line: r.line,
        rising,
        t: (0..=n).map(|i| span * x(i)).collect(),
        v: (0..=n).map(|i| a + (z - a) * x(i)).collect(),
        r: r.r_load,
        vf,
        cf: 0.0,
        reactive: false,
        excess: false,
    })
}

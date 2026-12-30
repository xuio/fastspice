//! Supply impedance: `|Z(f)|` against a target over frequency, its resonance peaks (also those
//! that fall between two points), and the impedance of a part from a two-port file.
//!
//! **Lines.** Between two points `|Z|` and the target are straight lines in log-log scale (linear
//! where a frequency or a value is 0). Margins and band edges are exact for these lines, also where
//! the one is straight in log-log scale and the other in plain numbers; nothing else is assumed
//! about the values between the points. Beside a point at which `Z` does not exist there is no
//! line: that part of the range is a gap ([`Check::gaps`]) and never passes.
//!
//! **Peaks between two points.** A line does not show a resonance that is narrower than the grid,
//! so every interval is examined, with rules for the impedance seen into a port of a passive
//! network:
//! 1. `Z = R + sL + 1/(sC) + SUM (r1 s + r0)/(s^2 + c1 s + c2)`, one, two or three pole pairs on a
//!    smooth background, through the 4, 6 or 8 points around the interval: multiplied out linear in
//!    7, 11 or 15 unknowns with 8, 12 or 16 real equations, solved by least squares. The first one
//!    counts that describes all its points within 1e-3 (with two or three pairs also the points
//!    beside them within 10 %), has no growing pole in the interval and none too sharp for the
//!    points to tell its height, and a `Re Z` that stays positive there. Its top between the two points is the estimate.
//! 2. Else nothing shows that the interval is empty: it counts as a hidden resonance.
//! 3. With fewer than four points there is no model, and the interval is empty only if two points
//!    show it: `R + sL + 1/(sC)` with positive values describes both within 1e-3; or the reactance
//!    goes from capacitive to inductive; or it is larger than the resistance and `|Z|` does not drop
//!    more than the losses explain. For a network without losses `X w` and `X/w` rise between two points unless a pole
//!    lies between them (R. M. Foster, "A Reactance Theorem", Bell System Technical Journal, 1924).
//!    What losses explain: a phase that is off by `d` radians changes the slope of `ln |Z|` over
//!    `ln w` by `2 d/pi` (H. W. Bode, "Relations Between Attenuation and Phase in Feedback Amplifier
//!    Design", Bell System Technical Journal, 1940), taken three times.
//! 4. Beside a point where `Z` is exactly 0: above it a network without a pole is inductive, below
//!    it capacitive (Foster again). The opposite sign is a hidden resonance.
//!
//! With the scatter of a measured file a resonance must stand out from it: if `R + sL + 1/(sC)`
//! alone describes the four points within 6 deviations there is none.
//!
//! Checked on random supply networks (regulator, capacitors, planes, tanks, ladders): of the peaks
//! that exceed both neighbours by 20 % none was missed or estimated wrong by 25 % or more; at 5
//! points per decade 4 % of the intervals without one stay open, at 10 below 1 %, from 20 on none.
//! A plane with a resonance in nearly every interval can deceive the rules. An estimate never fails a
//! network, it leaves the verdict open ([`Verdict::Undecided`]).
//!
//! **A part in a two-port file.** With the part in series between the ports `S11 + S21 = 1`, with
//! the part from the line to ground `S21 - S11 = 1`, at every frequency (from the wave
//! definitions), so the file itself tells which one it is ([`part_kind`]). Then
//! `Z = 2 R (1 - S21)/S21` and `Z = (R/2) S21/(1 - S21)`.

use crate::dense::{NAN, ONE, abs, add, div, finite, mul, scale, sub};
use crate::linalg::{Mat, eigenvalues, least_squares};
use crate::{C64, Error, NPort};

/// A maximum of the points counts as a peak if `|Z|` falls by this factor on both sides.
const PROMINENCE: f64 = 1.05;
/// Share of an estimated height that is not sure ([`Peak::may_exceed`]).
const UNSURE: f64 = 0.1;
/// Relative tolerance of a frequency range (ends that were computed in different ways).
const F_TOL: f64 = 1e-9;

fn up(a: f64, b: f64) -> f64 {
    if b > a { b } else { a }
}

/// The value at `x` of the straight line through two points, log-log where that is possible.
fn line((xa, ya): (f64, f64), (xb, yb): (f64, f64), x: f64) -> f64 {
    if x <= xa || ya == yb {
        ya
    } else if x >= xb {
        yb
    } else if xa > 0.0 && ya > 0.0 && yb > 0.0 {
        let t = fs_libm::log(x / xa) / fs_libm::log(xb / xa);
        ya * fs_libm::exp(t * fs_libm::log(yb / ya))
    } else {
        ya + (yb - ya) * ((x - xa) / (xb - xa))
    }
}

/// True where [`line`] is a power of the frequency (a constant is one too), else it is linear.
fn is_power((xa, ya): (f64, f64), (_, yb): (f64, f64)) -> bool {
    ya == yb || xa > 0.0 && ya > 0.0 && yb > 0.0
}

/// Where the ratio of a power of `x` through `(a, p.0)`, `(b, p.1)` to a straight line through
/// `(a, l.0)`, `(b, l.1)` has its only extremum, if that is between `a` and `b`. From
/// `k/x = d/(c + d x)` for `x^k` and `c + d x`.
fn turn(a: f64, b: f64, p: (f64, f64), l: (f64, f64)) -> Option<f64> {
    let k = fs_libm::log(p.1 / p.0) / fs_libm::log(b / a);
    let d = (l.1 - l.0) / (b - a);
    let c = l.0 - d * a;
    let x = k * c / (d * (1.0 - k));
    (x > a && x < b).then_some(x)
}

/// The largest allowed `|Z|` over frequency.
#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    /// Frequency and ohm; a single point is a flat target.
    points: Vec<(f64, f64)>,
}

impl Target {
    /// The same value at every frequency.
    pub fn flat(z: f64) -> Result<Target, Error> {
        Target::new(vec![(0.0, z)])
    }

    /// `vdd * ripple / step`: a load step of `step` ampere may move the supply of `vdd` volt by the
    /// share `ripple`.
    pub fn from_design(vdd: f64, ripple: f64, step: f64) -> Result<Target, Error> {
        let ok = |x: f64| x.is_finite() && x > 0.0;
        if !(ok(vdd) && ok(ripple) && ripple < 1.0 && ok(step)) {
            return Err(Error::new(
                "a target from design numbers needs vdd > 0, ripple between 0 and 100 % and step > 0",
            ));
        }
        Target::flat(vdd * ripple / step)
    }

    /// Straight lines in log-log scale between `(frequency, ohm)`; two points at one frequency are
    /// a step.
    pub fn new(points: Vec<(f64, f64)>) -> Result<Target, Error> {
        if points.is_empty() {
            return Err(Error::new("the target has no points"));
        }
        for (f, z) in &points {
            if !(z.is_finite() && *z > 0.0 && f.is_finite() && *f >= 0.0) {
                return Err(Error::new(format!(
                    "target {z} ohm at {f} Hz: need ohm > 0 and a frequency >= 0"
                )));
            }
        }
        if points.windows(2).any(|w| !(w[0].0 <= w[1].0))
            || points.windows(3).any(|w| w[0].0 == w[2].0)
            || points.len() > 1 && points[0].0 == points[points.len() - 1].0
        {
            return Err(Error::new(
                "the frequencies of the target must rise (two points at one frequency are a step)",
            ));
        }
        Ok(Target { points })
    }

    /// The points; one for a flat target.
    pub fn points(&self) -> &[(f64, f64)] {
        &self.points
    }

    /// First and last frequency; `None` for a flat target.
    pub fn range(&self) -> Option<(f64, f64)> {
        match &self.points[..] {
            [_] => None,
            p => Some((p[0].0, p[p.len() - 1].0)),
        }
    }

    /// The value just above `f`.
    fn right(&self, f: f64) -> f64 {
        let p = &self.points;
        match p.iter().rposition(|x| x.0 <= f) {
            None => p[0].1,
            Some(i) if i + 1 == p.len() => p[i].1,
            Some(i) => line(p[i], p[i + 1], f),
        }
    }

    /// The value just below `f`.
    fn left(&self, f: f64) -> f64 {
        let p = &self.points;
        match p.iter().position(|x| x.0 >= f) {
            None => p[p.len() - 1].1,
            Some(0) => p[0].1,
            Some(i) => line(p[i - 1], p[i], f),
        }
    }

    /// The value at `f`, at a step the smaller one. A frequency that differs from that of the step
    /// by rounding only is at the step.
    pub fn at(&self, f: f64) -> f64 {
        let mut least = self.left(f);
        let mut see = |z: f64| {
            if z < least {
                least = z;
            }
        };
        see(self.right(f));
        for w in self.points.windows(2) {
            if w[0].0 == w[1].0 && (w[0].0 - f).abs() <= F_TOL * f {
                see(w[0].1);
                see(w[1].1);
            }
        }
        least
    }
}

/// What kind of impedance a curve is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Seen {
    /// Into one port: all three rules for hidden peaks hold.
    Port,
    /// Voltage at one port over the current of another one: rule 1 only.
    Transfer,
}

/// `|Z|` against the target at one frequency.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Margin {
    pub f: f64,
    pub z: f64,
    pub target: f64,
}

impl Margin {
    /// Target over `|Z|`: 1 or more is good.
    pub fn factor(&self) -> f64 {
        self.target / self.z
    }
    pub fn db(&self) -> f64 {
        20.0 * fs_libm::log10(self.factor())
    }
}

/// A frequency range above the target.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Band {
    pub from: f64,
    pub to: f64,
    pub worst: Margin,
}

/// A resonance peak of `|Z|`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Peak {
    /// The highest point of the data; `None` when both neighbours of the peak are on a slope.
    pub point: Option<(f64, f64)>,
    /// Frequency and height estimated from the neighbours, when that is higher than the points.
    pub between: Option<(f64, f64)>,
    /// `f/Q` is the width at 1/sqrt(2) of the height.
    pub q: Option<f64>,
    /// Target at the peak; `None` outside the checked range or without a target.
    pub target: Option<f64>,
}

impl Peak {
    /// Whether the peak may be above the target: an estimate is unsure by [`UNSURE`] of what it
    /// adds to the highest point, or of itself where no point is near its top.
    pub fn may_exceed(&self) -> bool {
        let z = self.top().1;
        let more = self
            .between
            .map_or(0.0, |_| z - self.point.map_or(0.0, |p| p.1));
        self.target.is_some_and(|t| z + UNSURE * more > t)
    }
    /// Frequency and height: the estimate if there is one.
    pub fn top(&self) -> (f64, f64) {
        (self.between.or(self.point)).unwrap_or((f64::NAN, f64::NAN))
    }
}

/// `|Z|` at 0 Hz.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AtDc {
    /// From the row at 0 Hz; infinite where Z does not exist.
    Row(f64),
    /// The resistance at the lowest frequency, where the reactance is below 10 % of it.
    LowEnd(f64),
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Pass,
    Fail,
    /// Nothing is above the target, but the data does not prove that nothing can be.
    Undecided,
}

impl Verdict {
    pub fn word(self) -> &'static str {
        match self {
            Verdict::Pass => "pass",
            Verdict::Fail => "fail",
            Verdict::Undecided => "undecided",
        }
    }
}

/// The comparison with a target.
#[derive(Clone, Debug, PartialEq)]
pub struct Check {
    pub verdict: Verdict,
    /// The range that was asked for.
    pub range: (f64, f64),
    /// The part of it that the data covers.
    pub covered: Option<(f64, f64)>,
    /// Points in the range at which Z does not exist.
    pub undefined: usize,
    /// Parts of the covered range without a value, beside such points.
    pub gaps: Vec<(f64, f64)>,
    /// The smallest margin at the points and on the lines between them.
    pub margin: Option<Margin>,
    pub bands: Vec<Band>,
}

/// Everything about one curve.
#[derive(Clone, Debug, PartialEq)]
pub struct Report {
    pub dc: AtDc,
    /// By margin, the smallest first; without a target by height.
    pub peaks: Vec<Peak>,
    /// Neighbouring points with a resonance between them whose height cannot be estimated (within
    /// the checked range).
    pub hidden: Vec<(f64, f64)>,
    pub check: Option<Check>,
}

/// A resonance between two points.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Resonance {
    f: f64,
    z: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Between {
    Nothing,
    /// A resonance; `true`: |Z| has its top between the points.
    Top(Resonance, bool),
    /// A resonance without an estimate of its height, or nothing that shows that there is none.
    Hidden,
}

/// Pole pairs of the largest model of rule 1.
const PAIRS: usize = 3;
/// Largest deviation of a model from the points of its window, next to 6 deviations of theirs.
const FITS: f64 = 1e-3;
/// Largest deviation of a model with more than one pole pair at the points beside its window.
const FORETELLS: f64 = 0.1;

/// `Z = num(s) / (s den(s))` with `s = j f/mid`; coefficients from the constant one on.
#[derive(Clone, Debug)]
struct Fit {
    mid: f64,
    num: Vec<f64>,
    den: Vec<f64>,
}

impl Fit {
    /// `R + sL + K/s` and `pairs` pole pairs, multiplied out: linear in the coefficients.
    fn new(f: &[f64], z: &[C64], mid: f64, pairs: usize) -> Fit {
        let (rows, d) = (f.len(), 2 * pairs);
        let cols = 2 * d + 3;
        let turn = |v: C64, x: f64| C64::new(-v.im * x, v.re * x);
        let mut a = Mat::zeros(2 * rows, cols);
        let mut b = vec![0.0; 2 * rows];
        for k in 0..rows {
            let w = 1.0 / abs(z[k]);
            let x = f[k] / mid;
            let mut put = |c: usize, v: C64| {
                let col = a.col_mut(c);
                (col[k], col[k + rows]) = (v.re, v.im);
            };
            let mut p = turn(scale(z[k], w), x);
            for c in 0..d {
                put(c, p);
                p = turn(p, x);
            }
            (b[k], b[k + rows]) = (-p.re, -p.im);
            let mut p = C64::new(-w, 0.0);
            for c in d..cols {
                put(c, p);
                p = turn(p, x);
            }
        }
        let mut den = least_squares(a, &b);
        let num = den.split_off(d);
        den.push(1.0);
        Fit { mid, num, den }
    }

    fn at(&self, f: f64) -> C64 {
        let s = C64::new(0.0, f / self.mid);
        let poly = |c: &[f64]| {
            (c.iter().rev()).fold(C64::new(0.0, 0.0), |p, c| add(mul(p, s), C64::new(*c, 0.0)))
        };
        div(poly(&self.num), mul(s, poly(&self.den)))
    }

    /// Largest relative deviation from points.
    fn misfit(&self, f: &[f64], z: &[C64]) -> f64 {
        let mut worst = 0.0;
        for (f, z) in f.iter().zip(z) {
            let e = abs(sub(self.at(*f), *z)) / abs(*z);
            if !e.is_finite() {
                return f64::INFINITY;
            }
            worst = up(worst, e);
        }
        worst
    }

    /// The pole pairs: natural frequency and real part, both in Hz.
    fn poles(&self) -> Option<Vec<(f64, f64)>> {
        let d = self.den.len() - 1;
        let mut m = vec![0.0; d * d];
        for i in 0..d {
            if i > 0 {
                m[i * d + i - 1] = 1.0;
            }
            m[i * d + d - 1] = -self.den[i];
        }
        let all = eigenvalues(d, &m)?;
        Some(
            (all.iter().filter(|p| p.im > 0.0))
                .map(|p| (abs(*p) * self.mid, p.re * self.mid))
                .collect(),
        )
    }

    /// Frequencies that show the shape of the model between `lo` and `hi`.
    fn samples(&self, lo: f64, hi: f64, poles: &[(f64, f64)]) -> Vec<f64> {
        let step = fs_libm::log(hi / lo) / 40.0;
        let mut x: Vec<f64> = (1..40)
            .map(|i| lo * fs_libm::exp(step * f64::from(i)))
            .collect();
        for (w, re) in poles {
            x.extend((-20..=20).map(|i| w + re * f64::from(i) / 10.0));
        }
        x.retain(|x| *x > lo && *x < hi);
        x.extend([lo, hi]);
        x.sort_by(f64::total_cmp);
        x
    }

    /// The largest `|Z|` over the samples `x`, made exact between its neighbours, and the smallest
    /// real part.
    fn top(&self, x: &[f64]) -> (Resonance, f64) {
        let (mut best, mut low) = (0, 0.0);
        let mut z = -1.0;
        for (i, x) in x.iter().enumerate() {
            let v = self.at(*x);
            let h = abs(v);
            if !h.is_finite() {
                let r = Resonance {
                    f: *x,
                    z: f64::INFINITY,
                };
                return (r, low);
            }
            if h > z {
                (best, z) = (i, h);
            }
            if v.re < low {
                low = v.re;
            }
        }
        let mut f = x[best];
        let (mut a, mut b) = (x[best.saturating_sub(1)], x[(best + 1).min(x.len() - 1)]);
        for _ in 0..60 {
            let (p, q) = (a + (b - a) / 3.0, b - (b - a) / 3.0);
            let (zp, zq) = (abs(self.at(p)), abs(self.at(q)));
            for (x, h) in [(p, zp), (q, zq)] {
                if h > z {
                    (f, z) = (x, h);
                }
            }
            if zp < zq {
                a = p;
            } else {
                b = q;
            }
        }
        (Resonance { f, z }, low)
    }
}

/// The outcome of rule 1.
enum Model {
    /// The model describes the points; its poles.
    Good(Fit, Vec<(f64, f64)>),
    /// Without a resonance in the interval.
    Clean,
    /// No model that a network can have describes the points.
    Bad,
}

/// Rule 1 for the interval from point `k` to `k + 1`; `None` without four points around it.
/// `noise`: relative deviation of the points there.
fn model(f: &[f64], z: &[C64], k: usize, seen: Seen, noise: f64) -> Option<Model> {
    let n = f.len();
    let good = |i: usize| f[i] > 0.0 && finite(z[i]) && abs(z[i]) > 0.0;
    // the interval in the middle of the window, at the ends of the data beside the other points
    let window = |pairs: usize| {
        let w = 2 * pairs + 2;
        let a = k.saturating_sub(pairs).min(n.saturating_sub(w));
        (n >= w && (a..a + w).all(good)).then_some(a..a + w)
    };
    let four = window(1)?;
    let (lo, hi) = (f[k], f[k + 1]);
    let mid = (lo * hi).sqrt();
    // computed data without a trace of a pole: a model with one would have it anywhere
    let same = up(6.0 * noise, 1e-9);
    if smooth(&f[four.clone()], &z[four], mid, same).is_some() {
        return Some(Model::Clean);
    }
    let ends = up(abs(z[k]), abs(z[k + 1]));
    let mut clean = false;
    for pairs in 1..=PAIRS {
        let Some(w) = window(pairs) else { continue };
        let fit = Fit::new(&f[w.clone()], &z[w.clone()], mid, pairs);
        let off = fit.misfit(&f[w.clone()], &z[w.clone()]);
        if !(off <= FITS + 6.0 * noise) {
            continue;
        }
        // with more unknowns some curves of many resonances fit by chance
        let beside = [w.start.checked_sub(1), Some(w.end)];
        let foretold = (beside.into_iter().flatten())
            .filter(|&i| i < n && good(i))
            .all(|i| fit.misfit(&f[i..=i], &z[i..=i]) <= FORETELLS + 6.0 * noise);
        if pairs > 1 && !foretold {
            continue;
        }
        let Some(poles) = fit.poles() else { continue };
        let (top, low) = fit.top(&fit.samples(lo, hi, &poles));
        // grows, or so sharp that the points, met within `off`, do not tell its height
        let unsure = |p: &(f64, f64)| p.0 > lo && p.0 < hi && !(-p.1 > off * (hi - lo));
        if top.z.is_finite()
            && !poles.iter().any(unsure)
            && (seen == Seen::Transfer || low >= -1e-3 * top.z)
        {
            return Some(Model::Good(fit, poles));
        }
        // More unknowns than the network has: a pole and a zero that cancel may lie anywhere. The
        // curve beside them is right.
        let flat = |i: i32| {
            let x = lo * fs_libm::exp(fs_libm::log(hi / lo) * f64::from(i) / 40.0);
            abs(fit.at(x)) <= 1.02 * ends
        };
        clean |= off < 1e-6 && (0..=40).all(flat);
    }
    Some(if clean { Model::Clean } else { Model::Bad })
}

/// `R`, `L`, `K` of `R + sL + K/s` with `s = j f/mid` if that describes the points, each part within
/// `same`.
fn smooth(f: &[f64], z: &[C64], mid: f64, same: f64) -> Option<[f64; 3]> {
    let rows = f.len();
    let mut a = Mat::zeros(2 * rows, 3);
    let mut b = vec![0.0; 2 * rows];
    for k in 0..rows {
        let w = 1.0 / abs(z[k]);
        let x = f[k] / mid;
        a.col_mut(0)[k] = w;
        a.col_mut(1)[k + rows] = w * x;
        a.col_mut(2)[k + rows] = -w / x;
        (b[k], b[k + rows]) = (z[k].re * w, z[k].im * w);
    }
    let v = least_squares(a.clone(), &b);
    let off = |i: usize| (0..3).map(|c| a.at(i, c) * v[c]).sum::<f64>() - b[i];
    ((0..2 * rows).all(|i| off(i).abs() <= same)).then(|| [v[0], v[1], v[2]])
}

/// Rule 3: whether nothing shows that the interval between two points is empty. `noise`: relative
/// deviation of `|Z|` there.
fn unproven(f: [f64; 2], z: [C64; 2], noise: f64) -> bool {
    let [a, b] = z;
    // with a negative L or C it is no network: a pole can make the two points look like one
    let none = -FITS * up(abs(a), abs(b));
    let parts = smooth(&f, &z, (f[0] * f[1]).sqrt(), FITS + 6.0 * noise);
    if parts.is_some_and(|v| v[1] >= none && v[2] >= none) {
        return false;
    }
    if !(a.im * b.im > 0.0) {
        // from capacitive to inductive there is a zero of the reactance, and a pole is not needed
        return !(a.im <= 0.0 && b.im >= 0.0);
    }
    let loss = up((a.re / a.im).abs(), (b.re / b.im).abs());
    if !(loss <= 1.0) {
        return true;
    }
    let lf = fs_libm::log(f[1] / f[0]);
    let lz = fs_libm::log(abs(b) / abs(a));
    let short = if a.im > 0.0 { lf - lz } else { lz + lf };
    let explained = 3.0 * (2.0 / std::f64::consts::PI) * fs_libm::atan2(loss, 1.0) * lf;
    short > 0.01 + explained + 6.0 * noise
}

/// What lies between the points `k` and `k + 1`.
fn between(f: &[f64], z: &[C64], k: usize, seen: Seen, noise: &[f64]) -> (Between, Option<Shape>) {
    let good = |i: usize| f[i] > 0.0 && finite(z[i]) && abs(z[i]) > 0.0;
    if !(good(k) && good(k + 1)) {
        // rule 4, for computed data: with scatter a zero is not exact
        let (a, b) = (z[k], z[k + 1]);
        let wrong = |zero: C64, x: f64, r: f64| abs(zero) == 0.0 && x > 0.0 && r.abs() <= x;
        let hides = seen == Seen::Port
            && noise.is_empty()
            && (wrong(a, -b.im, b.re) || wrong(b, a.im, a.re));
        let b = if hides {
            Between::Hidden
        } else {
            Between::Nothing
        };
        return (b, None);
    }
    let n = |i: usize| noise.get(i).copied().unwrap_or(0.0);
    let rough = up(n(k), n(k + 1));
    let found = model(f, z, k, seen, rough);
    if let Some(Model::Good(fit, poles)) = found {
        let (lo, hi) = (f[k], f[k + 1]);
        let ends = up(abs(z[k]), abs(z[k + 1]));
        let (top, _) = fit.top(&fit.samples(lo, hi, &poles));
        let pole = poles.iter().any(|p| p.0 > lo && p.0 < hi);
        let b = if pole || top.z > 1.01 * ends {
            Between::Top(top, top.z > ends * (1.0 + 1e-9))
        } else {
            Between::Nothing
        };
        return (b, Some((fit, poles)));
    }
    if matches!(found, Some(Model::Clean)) {
        return (Between::Nothing, None);
    }
    // when nothing describes the points, nothing shows that the interval is empty
    let two = ([f[k], f[k + 1]], [z[k], z[k + 1]]);
    let hides = found.is_some() || seen == Seen::Port && unproven(two.0, two.1, rough);
    let b = if hides {
        Between::Hidden
    } else {
        Between::Nothing
    };
    (b, None)
}

/// The model of one interval and its poles.
type Shape = (Fit, Vec<(f64, f64)>);

/// `f/width` of the peak `(f0, z0)`, with the width at `1/sqrt(2)` of its height on the curve
/// itself: the models of the intervals, else the straight lines between the points. `None` when
/// the curve does not fall that far on both sides before it gets higher than the peak or ends.
fn quality(f: &[f64], m: &[f64], shapes: &[Option<Shape>], (f0, z0): (f64, f64)) -> Option<f64> {
    let level = z0 * std::f64::consts::FRAC_1_SQRT_2;
    // the first crossing on one side; intervals in the order away from the peak
    let cross = |list: &mut dyn Iterator<Item = usize>, up: bool| -> Option<f64> {
        for k in list {
            let (lo, hi) = (f[k], f[k + 1]);
            let line = |x: f64| line((lo, m[k]), (hi, m[k + 1]), x);
            let value = |x: f64| match &shapes[k] {
                Some((fit, _)) => abs(fit.at(x)),
                None => line(x),
            };
            let mut x = match &shapes[k] {
                Some((fit, poles)) => fit.samples(lo, hi, poles),
                None => vec![lo, hi],
            };
            x.retain(|x| if up { *x > f0 } else { *x < f0 });
            if !up {
                x.reverse();
            }
            let mut last = if f0 > lo && f0 < hi {
                f0
            } else if up {
                lo
            } else {
                hi
            };
            for x in x {
                let z = value(x);
                // the curve may be a little higher than the point on it
                if !(z <= 1.01 * z0) {
                    return None;
                }
                if z <= level {
                    let (mut a, mut b) = (last, x);
                    for _ in 0..60 {
                        let c = 0.5 * (a + b);
                        if value(c) > level {
                            a = c;
                        } else {
                            b = c;
                        }
                    }
                    return Some(b);
                }
                last = x;
            }
        }
        None
    };
    let n = f.len();
    // the interval of the peak, or those beside its point
    let right = f.partition_point(|x| *x <= f0).saturating_sub(1);
    let left = f.partition_point(|x| *x < f0).saturating_sub(1);
    let a = cross(&mut (0..=left).rev(), false)?;
    let b = cross(&mut (right..n - 1), true)?;
    Some(f0 / (b - a))
}

/// The pairs of neighbouring points `(k, k + 1)` that [`Report::hidden`] would name.
pub fn hidden_pairs(f: &[f64], z: &[C64], noise: &[f64]) -> Vec<usize> {
    (0..f.len().saturating_sub(1))
        .filter(|&k| between(f, z, k, Seen::Port, noise).0 == Between::Hidden)
        .collect()
}

/// Points per decade that show a resonance with quality factor `q` within 1 %: half a step off the
/// top `|Z|` is lower by `1/sqrt(1 + (q ln(step))^2)`.
pub fn points_per_decade(q: f64) -> f64 {
    let n = (std::f64::consts::LN_10 / 0.1425 * q).ceil();
    if n > 10.0 { n } else { 10.0 }
}

/// True if `|Z|` falls by [`PROMINENCE`] on both sides of point `k` before it is higher again.
fn stands_out(m: &[f64], k: usize) -> bool {
    let falls = |side: &mut dyn Iterator<Item = &f64>| {
        for v in side {
            if *v > m[k] {
                return false;
            }
            if *v * PROMINENCE < m[k] {
                return true;
            }
        }
        false
    };
    falls(&mut m[..k].iter().rev()) && falls(&mut m[k + 1..].iter())
}

/// The parts of `[lo, hi]` beside a point without a value, where there is no line.
fn gaps(f: &[f64], m: &[f64], lo: f64, hi: f64) -> Vec<(f64, f64)> {
    let mut out: Vec<(f64, f64)> = Vec::new();
    for k in 0..f.len().saturating_sub(1) {
        if !(m[k].is_nan() || m[k + 1].is_nan()) {
            continue;
        }
        let a = up(f[k], lo);
        let b = if hi < f[k + 1] { hi } else { f[k + 1] };
        let point = lo == hi && f[k] < lo && lo < f[k + 1];
        if !(a < b || point) {
            continue;
        }
        match out.last_mut() {
            Some(last) if last.1 == a => last.1 = b,
            _ => out.push((a, b)),
        }
    }
    out
}

/// The straight lines of `|Z|` against the target in `[lo, hi]`, both within the data.
fn compare(f: &[f64], m: &[f64], t: &Target, lo: f64, hi: f64) -> (Option<Margin>, Vec<Band>) {
    let mut nodes: Vec<f64> = vec![lo, hi];
    nodes.extend(f.iter().copied().filter(|x| *x > lo && *x < hi));
    nodes.extend(t.points.iter().map(|p| p.0).filter(|x| *x > lo && *x < hi));
    nodes.sort_by(f64::total_cmp);
    nodes.dedup();
    let value = |x: f64| -> f64 {
        let i = f.partition_point(|v| *v <= x);
        if i > 0 && f[i - 1] == x || i == f.len() {
            return m[i - 1];
        }
        if i == 0 {
            return m[0];
        }
        line((f[i - 1], m[i - 1]), (f[i], m[i]), x)
    };
    // the kinds of the two lines just above a node
    let kinds = |x: f64| -> (bool, bool) {
        let i = f.partition_point(|v| *v <= x);
        let z = i == 0 || i == f.len() || is_power((f[i - 1], m[i - 1]), (f[i], m[i]));
        let p = &t.points;
        let i = p.partition_point(|v| v.0 <= x);
        (z, i == 0 || i == p.len() || is_power(p[i - 1], p[i]))
    };
    // Between two nodes the ratio of two powers or of two straight lines rises or falls all the
    // way; that of a power and a straight line can turn once: one more node there.
    let mut turns = Vec::new();
    for w in nodes.windows(2) {
        let z = (value(w[0]), value(w[1]));
        let l = (t.right(w[0]), t.left(w[1]));
        turns.extend(match kinds(w[0]) {
            (true, false) => turn(w[0], w[1], z, l),
            (false, true) => turn(w[0], w[1], l, z),
            _ => None,
        });
    }
    if !turns.is_empty() {
        nodes.extend(turns);
        nodes.sort_by(f64::total_cmp);
    }
    let mut least: Option<Margin> = None;
    let mut bands: Vec<Band> = Vec::new();
    let mut open: Option<Band> = None;
    let mut see = |p: Margin, open: &mut Option<Band>| {
        // products, so that |Z| = 0 and an infinite |Z| are ordered too
        let worse = |q: &Margin| p.z * q.target > q.z * p.target;
        if !p.z.is_nan() && least.as_ref().is_none_or(worse) {
            least = Some(p);
        }
        if let Some(b) = open {
            b.to = p.f;
            if worse(&b.worst) {
                b.worst = p;
            }
        }
    };
    let above = |p: &Margin| p.z > p.target;
    let first = |p: Margin| Band {
        from: p.f,
        to: p.f,
        worst: p,
    };
    // At a step of the target both limits hold, and the smaller one decides. The lines below see
    // both sides of a step inside the range, but only the inner side of one at an end.
    let end = |x: f64| Margin {
        f: x,
        z: value(x),
        target: t.at(x),
    };
    let start = end(lo);
    see(start, &mut open);
    if above(&start) {
        open = Some(first(start));
    }
    for w in nodes.windows(2) {
        let (za, zb) = (value(w[0]), value(w[1]));
        let a = Margin {
            f: w[0],
            z: za,
            target: t.right(w[0]),
        };
        let b = Margin {
            f: w[1],
            z: zb,
            target: t.left(w[1]),
        };
        if za.is_nan() || zb.is_nan() {
            for p in [a, b] {
                if above(&p) {
                    see(p, &mut open);
                    // `a` may continue the band before it
                    bands.push(open.take().unwrap_or(first(p)));
                } else {
                    bands.extend(open.take());
                    see(p, &mut open);
                }
            }
            continue;
        }
        if !above(&a) {
            // a step of the target upwards
            bands.extend(open.take());
        } else if open.is_none() {
            open = Some(first(a));
        }
        see(a, &mut open);
        if above(&a) != above(&b) {
            let (ra, rb) = (a.z / a.target, b.z / b.target);
            let x = if !ra.is_finite() {
                b.f
            } else if !rb.is_finite() {
                a.f
            } else {
                match kinds(a.f) {
                    (true, true) if a.f > 0.0 => {
                        let (la, lb) = (fs_libm::log(ra), fs_libm::log(rb));
                        a.f * fs_libm::exp(la / (la - lb) * fs_libm::log(b.f / a.f))
                    }
                    // at 0 Hz a power is a constant
                    (z, l) if z == l || a.f == 0.0 => {
                        let (da, db) = (a.z - a.target, b.z - b.target);
                        a.f + (b.f - a.f) * (da / (da - db))
                    }
                    _ => {
                        let (mut p, mut q) = (a.f, b.f);
                        loop {
                            let x = p + 0.5 * (q - p);
                            if !(x > p && x < q) {
                                break x;
                            }
                            if (value(x) > t.right(x)) == above(&a) {
                                p = x;
                            } else {
                                q = x;
                            }
                        }
                    }
                }
            };
            if let Some(mut band) = open.take() {
                band.to = x;
                bands.push(band);
            } else {
                open = Some(Band {
                    from: x,
                    to: b.f,
                    worst: b,
                });
            }
        }
        see(b, &mut open);
    }
    let stop = end(hi);
    if lo < hi {
        see(stop, &mut open);
        if above(&stop) && open.is_none() && bands.last().is_none_or(|b| b.to < hi) {
            open = Some(first(stop));
        }
    }
    bands.extend(open.take());
    (least, bands)
}

/// Voltage over current; NaN where no current flows.
pub fn over(v: C64, i: C64) -> C64 {
    if abs(i) == 0.0 { NAN } else { div(v, i) }
}

/// First and last frequency of a check, where the user gave them.
pub type Ends = (Option<f64>, Option<f64>);

/// Examines the impedance `z` over the rising frequencies `f`.
///
/// `target` with the range to check (`None`: that of the target, else the data). `noise`: relative
/// deviation of `|z|` per point, empty for computed data. `hidden`: pairs of points known to hide a
/// resonance ([`hidden_pairs`] of the two ports of a transfer impedance).
pub fn examine(
    f: &[f64],
    z: &[C64],
    seen: Seen,
    noise: &[f64],
    hidden: &[usize],
    target: Option<(&Target, Ends)>,
) -> Result<Report, Error> {
    let n = f.len();
    if n == 0 || z.len() != n || f.windows(2).any(|w| !(w[0] < w[1])) || !(f[0] >= 0.0) {
        return Err(Error::new("the frequencies must rise from 0 or above"));
    }
    let m: Vec<f64> = z.iter().map(|z| abs(*z)).collect();
    let dc = if f[0] == 0.0 {
        AtDc::Row(if m[0].is_nan() { f64::INFINITY } else { m[0] })
    } else if z[0].im.abs() <= 0.1 * z[0].re {
        AtDc::LowEnd(z[0].re)
    } else {
        AtDc::Unknown
    };
    let range = target.map(|(t, (from, to))| {
        let (a, b) = t.range().unwrap_or((f[0], f[n - 1]));
        (from.unwrap_or(a), to.unwrap_or(b))
    });
    if let Some((a, b)) = range {
        if !(a <= b && a >= 0.0) {
            return Err(Error::new(format!(
                "the frequency range {a} to {b} Hz is empty"
            )));
        }
    }
    // the part of the range with data; ends that agree with the data up to rounding are the data's
    let covered = range.and_then(|(a, b)| {
        let snap = |x: f64, end: f64| {
            if (x - end).abs() <= F_TOL * end {
                end
            } else {
                x
            }
        };
        let (a, b) = (snap(a, f[0]), snap(b, f[n - 1]));
        let lo = up(a, f[0]);
        let hi = if b < f[n - 1] { b } else { f[n - 1] };
        (lo <= hi).then_some((lo, hi, a >= f[0] && b <= f[n - 1]))
    });
    let inside = |x: f64| match (range, covered) {
        (None, _) => true,
        (_, None) => false,
        (_, Some((lo, hi, _))) => x >= lo && x <= hi,
    };
    let limit = |x: f64| target.filter(|_| inside(x)).map(|(t, _)| t.at(x));

    let (pairs, shapes): (Vec<Between>, Vec<Option<Shape>>) = (0..n - 1)
        .map(|k| match between(f, z, k, seen, noise) {
            (Between::Nothing, shape) if hidden.contains(&k) => (Between::Hidden, shape),
            b => b,
        })
        .unzip();
    // an estimate is a peak if it is higher than both points
    let top = |k: usize| match pairs.get(k) {
        Some(Between::Top(r, inside)) => Some((*r, *inside)),
        _ => None,
    };
    let higher = |k: usize| {
        top(k)
            .filter(|(r, inside)| *inside && r.z > up(m[k], m[k + 1]))
            .map(|x| x.0)
    };
    let local = |k: usize| k > 0 && k + 1 < n && m[k] > m[k - 1] && m[k] >= m[k + 1];
    let mut peaks = Vec::new();
    for k in 0..n {
        if local(k) {
            // the resonance is in the interval on either side; it may have its top at the point
            let sides = [k - 1, k];
            let mut tops: Vec<_> = sides.iter().filter_map(|&i| higher(i)).collect();
            tops.sort_by(|a, b| b.z.total_cmp(&a.z));
            let best = tops.first().copied();
            // higher than the point on both sides of it: two peaks
            if let Some(r) = tops.get(1).filter(|r| r.z > 1.01 * m[k]) {
                peaks.push(Peak {
                    point: None,
                    between: Some((r.f, r.z)),
                    q: None,
                    target: None,
                });
            }
            if best.is_some() || stands_out(&m, k) {
                peaks.push(Peak {
                    point: Some((f[k], m[k])),
                    between: best.map(|r| (r.f, r.z)),
                    q: None,
                    target: None,
                });
            }
        }
        if k + 1 < n && !local(k) && !local(k + 1) {
            if let Some(r) = higher(k).filter(|r| r.z > 1.01 * up(m[k], m[k + 1])) {
                peaks.push(Peak {
                    point: None,
                    between: Some((r.f, r.z)),
                    q: None,
                    target: None,
                });
            }
        }
    }
    for p in &mut peaks {
        p.target = limit(p.top().0);
        p.q = quality(f, &m, &shapes, p.top());
    }
    // nearest to the target first, those outside the range last, by height
    peaks.sort_by(|a, b| {
        let key = |p: &Peak| p.target.map_or(0.0, |t| p.top().1 / t);
        (key(b).total_cmp(&key(a))).then(b.top().1.total_cmp(&a.top().1))
    });
    let hidden: Vec<(f64, f64)> = (0..n - 1)
        .filter(|&k| pairs[k] == Between::Hidden)
        .map(|k| (f[k], f[k + 1]))
        .filter(|(a, b)| match (range, covered) {
            (None, _) => true,
            (_, None) => false,
            (_, Some((lo, hi, _))) => *b > lo && *a < hi,
        })
        .collect();

    let check = range.map(|range| {
        let (t, _) = target.expect("a range comes with a target");
        let (margin, bands) =
            covered.map_or((None, vec![]), |(lo, hi, _)| compare(f, &m, t, lo, hi));
        let gaps = covered.map_or(vec![], |(lo, hi, _)| gaps(f, &m, lo, hi));
        let undefined = (f.iter().zip(&m))
            .filter(|(f, m)| inside(**f) && m.is_nan())
            .count();
        let may_exceed = peaks.iter().any(Peak::may_exceed);
        let whole = covered.is_some_and(|c| c.2);
        let verdict = if !bands.is_empty() {
            Verdict::Fail
        } else if whole
            && undefined == 0
            && gaps.is_empty()
            && hidden.is_empty()
            && !may_exceed
            && margin.is_some()
        {
            Verdict::Pass
        } else {
            Verdict::Undecided
        };
        Check {
            verdict,
            range,
            covered: covered.map(|c| (c.0, c.1)),
            undefined,
            gaps,
            margin,
            bands,
        }
    });
    Ok(Report {
        dc,
        peaks,
        hidden,
        check,
    })
}

/// How a part sits in a two-port file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PartKind {
    /// Between port 1 and port 2.
    Series,
    /// From the line between the ports to ground (shunt-through).
    Shunt,
}

impl PartKind {
    pub fn word(self) -> &'static str {
        match self {
            PartKind::Series => "series",
            PartKind::Shunt => "shunt",
        }
    }
}

/// The two-port for one reference resistance at both ports, and that resistance.
fn two_port(net: &NPort) -> Result<(NPort, f64), Error> {
    if net.n() != 2 || !net.modes().is_empty() {
        return Err(Error::new(
            "only a two-port file holds a part in series or shunt",
        ));
    }
    let r = net.z0()[0];
    if net.z0()[1] == r {
        return Ok((net.clone(), r));
    }
    Ok((net.renormalize(&[r, r])?, r))
}

/// Whether a two-port is a single part in series or from the line to ground: the median over the
/// points with `|S11| >= 0.1` of the distance from `S11 + S21 = 1` and from `S21 - S11 = 1`, both
/// over `2 |S11|`, which is 0 for the one and 1 for the other kind. `None`: neither, or no such
/// points.
pub fn part_kind(net: &NPort) -> Option<PartKind> {
    let (net, _) = two_port(net).ok()?;
    let (mut series, mut shunt) = (Vec::new(), Vec::new());
    for k in 0..net.f().len() {
        let s = net.at(k);
        let size = 2.0 * abs(s[0]);
        if size >= 0.2 && finite(s[0]) && finite(s[2]) {
            series.push(abs(sub(add(s[0], s[2]), ONE)) / size);
            shunt.push(abs(sub(sub(s[2], s[0]), ONE)) / size);
        }
    }
    let median = |v: &mut Vec<f64>| {
        v.sort_by(f64::total_cmp);
        v.get(v.len() / 2).copied()
    };
    let (a, b) = (median(&mut series)?, median(&mut shunt)?);
    if a < 0.2 && b > 0.6 {
        Some(PartKind::Series)
    } else if b < 0.2 && a > 0.6 {
        Some(PartKind::Shunt)
    } else {
        None
    }
}

/// The impedance of the part in a two-port file at every point, from S21. NaN where S21 is 0
/// (series) or 1 (shunt).
pub fn part_z(net: &NPort, kind: PartKind) -> Result<Vec<C64>, Error> {
    let (net, r) = two_port(net)?;
    Ok((0..net.f().len())
        .map(|k| {
            let t = net.at(k)[2];
            match kind {
                PartKind::Series => scale(over(sub(ONE, t), t), 2.0 * r),
                PartKind::Shunt => scale(over(t, sub(ONE, t)), 0.5 * r),
            }
        })
        .collect())
}

/// The impedance seen into one port of data with the deviation `sigma` of S, relative: from
/// `Z = R (1 + S)/(1 - S)`, `|dZ| = |Z + R|^2/(2 R) |dS|`.
pub fn relative_noise(z: C64, r: f64, sigma: f64) -> f64 {
    let a = abs(add(z, C64::new(r, 0.0)));
    a * a / (2.0 * r * abs(z)) * sigma
}

#[cfg(test)]
#[path = "impedance_tests.rs"]
mod tests;

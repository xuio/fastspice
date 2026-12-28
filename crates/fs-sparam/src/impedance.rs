//! Supply impedance: `|Z(f)|` against a target over frequency, its resonance peaks (also those
//! that fall between two points), and the impedance of a part from a two-port file.
//!
//! **Lines.** Between two points `|Z|` and the target are straight lines in log-log scale (linear
//! where a frequency or a value is 0). Margins and band edges are exact for these lines; nothing
//! else is assumed about the values between the points.
//!
//! **Peaks between two points.** A line does not show a resonance that is narrower than the grid,
//! so every interval is examined, with rules for the impedance seen into a port of a passive
//! network:
//! 1. `Z = R + sL + 1/(sC) + (r1 s + r0)/(s^2 + c1 s + c2)`, one pole pair on a smooth background,
//!    through the two points on either side: 8 real equations, linear in 7 unknowns after
//!    multiplying out, solved by least squares. It counts if the pole pair lies in the interval,
//!    is stable, and `Re Z` stays positive there.
//! 2. Else, where the reactance goes from inductive to capacitive: an inductive and a capacitive
//!    branch in parallel, `Im Y = a w - b/w`, `Re Y = c w^2 + d/w^2`, exact at the two points.
//! 3. Else, where the model of rule 1 does not describe the points, a proof without an estimate: for a network without losses `X w` and `X/w` rise between
//!    two points unless a pole lies between them (R. M. Foster, "A Reactance Theorem", Bell System
//!    Technical Journal, 1924). A drop that is larger than the losses explain is a hidden
//!    resonance. What losses explain: a phase that is off by `d` radians changes the slope of
//!    `ln |Z|` over `ln w` by `2 d/pi` (H. W. Bode, "Relations Between Attenuation and Phase in
//!    Feedback Amplifier Design", Bell System Technical Journal, 1940), taken three times.
//!
//! With the scatter of a measured file a resonance must stand out from it: if `R + sL + 1/(sC)`
//! alone describes the four points within 6 deviations there is none.
//!
//! Checked on random supply networks (regulator, 1 to 4 kinds of capacitors, planes): of the peaks
//! that exceed both neighbours by 25 % rules 1 to 3 miss 6 % at 5 points per decade, 1 % at 10 and
//! none from 20 on, with no false alarm from 20 on; the estimate is within 4 % for most. An estimate never fails a network, it leaves the
//! verdict open ([`Verdict::Undecided`]).
//!
//! **A part in a two-port file.** With the part in series between the ports `S11 + S21 = 1`, with
//! the part from the line to ground `S21 - S11 = 1`, at every frequency (from the wave
//! definitions), so the file itself tells which one it is ([`part_kind`]). Then
//! `Z = 2 R (1 - S21)/S21` and `Z = (R/2) S21/(1 - S21)`.

use crate::dense::{NAN, ONE, abs, add, div, finite, mul, scale, sub};
use crate::linalg::{Mat, least_squares};
use crate::{C64, Error, NPort};

const TAU: f64 = std::f64::consts::TAU;
/// A maximum of the points counts as a peak if `|Z|` falls by this factor on both sides.
const PROMINENCE: f64 = 1.05;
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

    /// The value at `f`, at a step the smaller one.
    pub fn at(&self, f: f64) -> f64 {
        let (a, b) = (self.left(f), self.right(f));
        if a < b { a } else { b }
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
    q: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Between {
    Nothing,
    /// A resonance; `true`: |Z| has its top between the points.
    Top(Resonance, bool),
    /// A resonance without an estimate of its height.
    Hidden,
}

/// The outcome of rule 1.
enum Model {
    /// A pole pair in the interval. `true`: |Z| has its top inside the interval.
    Pole(Resonance, bool),
    /// The model describes the points and has no pole pair in the interval.
    Clean,
    /// No model that a passive network can have, or not a good one.
    Bad,
}

/// Rule 1 for the interval from `at` to `at + 1` of four points. `noise`: relative deviation.
fn pole_pair(f: &[f64], z: &[C64], at: usize, seen: Seen, noise: f64) -> Model {
    let mid = (f[at] * f[at + 1]).sqrt();
    let turn = |v: C64| C64::new(-v.im, v.re);
    let mut a = Mat::zeros(8, 7);
    let mut b = [0.0; 8];
    // R + sL + K/s alone
    let mut a0 = Mat::zeros(8, 3);
    let mut b0 = [0.0; 8];
    for k in 0..4 {
        let w = 1.0 / abs(z[k]);
        let u = scale(z[k], w);
        let x = f[k] / mid;
        // z s, z s^2, z s^3 with s = j x
        let z1 = scale(turn(u), x);
        let z2 = scale(turn(z1), x);
        let z3 = scale(turn(z2), x);
        let put = |a: &mut Mat, c: usize, v: C64| {
            let col = a.col_mut(c);
            (col[k], col[k + 4]) = (v.re, v.im);
        };
        put(&mut a, 0, z2);
        put(&mut a, 1, z1);
        let mut p = C64::new(-w, 0.0);
        for c in 0..5 {
            put(&mut a, 2 + c, p);
            p = scale(turn(p), x);
        }
        (b[k], b[k + 4]) = (-z3.re, -z3.im);
        put(&mut a0, 0, C64::new(w, 0.0));
        put(&mut a0, 1, C64::new(0.0, w * x));
        put(&mut a0, 2, C64::new(0.0, -w / x));
        (b0[k], b0[k + 4]) = (u.re, u.im);
    }
    if noise > 0.0 {
        let v = least_squares(a0.clone(), &b0);
        let off = |i: usize| (0..3).map(|c| a0.at(i, c) * v[c]).sum::<f64>() - b0[i];
        if (0..8).all(|i| off(i).abs() <= 6.0 * noise) {
            return Model::Clean;
        }
    }
    let v = least_squares(a, &b);
    let (c1, c2) = (v[0], v[1]);
    if !(v.iter().all(|x| x.is_finite()) && c1 > 0.0 && c2 > 0.0) {
        return Model::Bad;
    }
    let model = |x: f64| {
        let s = C64::new(0.0, x);
        let mut p = C64::new(v[6], 0.0);
        for c in (0..4).rev() {
            p = add(mul(p, s), C64::new(v[2 + c], 0.0));
        }
        div(p, mul(s, C64::new(c2 - x * x, c1 * x)))
    };
    let w0 = c2.sqrt();
    let (lo, hi) = (f[at] / mid, f[at + 1] / mid);
    let ends = up(abs(model(lo)), abs(model(hi)));
    let (mut top, mut place, mut low) = (0.0, lo, 0.0);
    let mut look = |x: f64| {
        let z = model(x);
        let h = abs(z);
        if h > top {
            (top, place) = (h, x);
        }
        if z.re < low {
            low = z.re;
        }
    };
    let step = fs_libm::log(hi / lo) / 40.0;
    for i in 0..=40 {
        look(lo * fs_libm::exp(step * f64::from(i)));
    }
    for i in -20..=20 {
        let x = w0 + c1 * f64::from(i) / 20.0;
        if x > lo && x < hi {
            look(x);
        }
    }
    if !top.is_finite() || seen == Seen::Port && low < -1e-3 * top {
        return Model::Bad;
    }
    if lo < w0 && w0 < hi {
        let r = Resonance {
            f: place * mid,
            z: top,
            q: w0 / c1,
        };
        return Model::Pole(r, top > ends * (1.0 + 1e-9));
    }
    let good = (0..4).all(|k| {
        let d = sub(model(f[k] / mid), z[k]);
        abs(d) <= (1e-3 + 3.0 * noise) * abs(z[k])
    });
    if good { Model::Clean } else { Model::Bad }
}

/// Rule 2, for two points with an inductive and a capacitive impedance.
fn two_branches(f: [f64; 2], z: [C64; 2]) -> Option<Resonance> {
    let [y0, y1] = z.map(|z| div(ONE, z));
    let (w0, w1) = (TAU * f[0], TAU * f[1]);
    // Im Y = a w - b/w, Re Y = c w^2 + d/w^2
    let d2 = w1 * w1 - w0 * w0;
    let a = (y1.im * w1 - y0.im * w0) / d2;
    let b = w0 * w1 * (y1.im * w0 - y0.im * w1) / d2;
    let (s0, s1) = (w0 * w0, w1 * w1);
    let d4 = s1 * s1 - s0 * s0;
    let c = (y1.re * s1 - y0.re * s0) / d4;
    let d = s0 * s1 * (y0.re * s1 - y1.re * s0) / d4;
    if !(a > 0.0 && b > 0.0) {
        return None;
    }
    let w = (b / a).sqrt();
    let g = c * w * w + d / (w * w);
    (w > w0 && w < w1 && g > 0.0).then(|| Resonance {
        f: w / TAU,
        z: 1.0 / g,
        q: w * a / g,
    })
}

/// Rule 3. `noise`: relative deviation of `|Z|` at the two points.
fn drops(f: [f64; 2], z: [C64; 2], noise: f64) -> bool {
    let [a, b] = z;
    if !(a.im * b.im > 0.0) {
        return false;
    }
    let loss = up((a.re / a.im).abs(), (b.re / b.im).abs());
    if !(loss <= 1.0) {
        return false;
    }
    let lf = fs_libm::log(f[1] / f[0]);
    let lz = fs_libm::log(abs(b) / abs(a));
    let short = if a.im > 0.0 { lf - lz } else { lz + lf };
    let explained = 3.0 * (2.0 / std::f64::consts::PI) * fs_libm::atan2(loss, 1.0) * lf;
    short > 0.01 + explained + 6.0 * noise
}

/// What lies between the points `k` and `k + 1`.
fn between(f: &[f64], z: &[C64], k: usize, seen: Seen, noise: &[f64]) -> Between {
    let good = |i: usize| f[i] > 0.0 && finite(z[i]) && abs(z[i]) > 0.0;
    if !(good(k) && good(k + 1)) {
        return Between::Nothing;
    }
    let n = |i: usize| noise.get(i).copied().unwrap_or(0.0);
    let rough = up(n(k), n(k + 1));
    // the interval in the middle of four points, at the ends of the data beside the other two
    let a = k.saturating_sub(1).min(f.len().saturating_sub(4));
    let mut clean = false;
    if f.len() >= 4 && (a..a + 4).all(good) {
        match pole_pair(&f[a..a + 4], &z[a..a + 4], k - a, seen, rough) {
            Model::Pole(r, inside) => return Between::Top(r, inside),
            Model::Clean => clean = true,
            Model::Bad => {}
        }
    }
    if seen == Seen::Transfer {
        return Between::Nothing;
    }
    let (ff, zz) = ([f[k], f[k + 1]], [z[k], z[k + 1]]);
    if z[k].im > 0.0 && z[k + 1].im < 0.0 {
        if let Some(r) = two_branches(ff, zz) {
            return Between::Top(r, true);
        }
    }
    if !clean && drops(ff, zz, rough) {
        return Between::Hidden;
    }
    Between::Nothing
}

/// The pairs of neighbouring points `(k, k + 1)` that [`Report::hidden`] would name.
pub fn hidden_pairs(f: &[f64], z: &[C64], noise: &[f64]) -> Vec<usize> {
    (0..f.len().saturating_sub(1))
        .filter(|&k| between(f, z, k, Seen::Port, noise) == Between::Hidden)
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
    let single = [lo, lo];
    let pairs = if nodes.len() == 1 {
        single.windows(2)
    } else {
        nodes.windows(2)
    };
    for w in pairs {
        let (za, zb) = (value(w[0]), value(w[1]));
        let a = Margin {
            f: w[0],
            z: za,
            target: if w[0] == w[1] {
                t.at(w[0])
            } else {
                t.right(w[0])
            },
        };
        let b = Margin {
            f: w[1],
            z: zb,
            target: if w[0] == w[1] { a.target } else { t.left(w[1]) },
        };
        if za.is_nan() || zb.is_nan() {
            bands.extend(open.take());
            for p in [a, b] {
                see(p, &mut None);
                if above(&p) {
                    bands.push(first(p));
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
            let x = if a.f > 0.0 && ra > 0.0 && rb > 0.0 && ra.is_finite() && rb.is_finite() {
                let (la, lb) = (fs_libm::log(ra), fs_libm::log(rb));
                a.f * fs_libm::exp(la / (la - lb) * fs_libm::log(b.f / a.f))
            } else if ra.is_finite() && rb.is_finite() {
                a.f + (b.f - a.f) * ((ra - 1.0) / (ra - rb))
            } else if ra.is_finite() {
                a.f
            } else {
                b.f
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

    let pairs: Vec<Between> = (0..n - 1)
        .map(|k| match between(f, z, k, seen, noise) {
            Between::Nothing if hidden.contains(&k) => Between::Hidden,
            b => b,
        })
        .collect();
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
            let mut best: Option<Resonance> = None;
            for r in sides.iter().filter_map(|&i| higher(i)) {
                if best.is_none_or(|b| r.z > b.z) {
                    best = Some(r);
                }
            }
            if best.is_some() || stands_out(&m, k) {
                let any = best.or_else(|| sides.iter().find_map(|&i| top(i).map(|x| x.0)));
                peaks.push(Peak {
                    point: Some((f[k], m[k])),
                    between: best.map(|r| (r.f, r.z)),
                    q: any.map(|r| r.q),
                    target: None,
                });
            }
        }
        if k + 1 < n && !local(k) && !local(k + 1) {
            if let Some(r) = higher(k).filter(|r| r.z > 1.01 * up(m[k], m[k + 1])) {
                peaks.push(Peak {
                    point: None,
                    between: Some((r.f, r.z)),
                    q: Some(r.q),
                    target: None,
                });
            }
        }
    }
    for p in &mut peaks {
        p.target = limit(p.top().0);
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
        let undefined = (f.iter().zip(&m))
            .filter(|(f, m)| inside(**f) && m.is_nan())
            .count();
        let may_exceed = peaks
            .iter()
            .any(|p| p.target.is_some_and(|t| p.top().1 > t));
        let whole = covered.is_some_and(|c| c.2);
        let verdict = if !bands.is_empty() {
            Verdict::Fail
        } else if whole && undefined == 0 && hidden.is_empty() && !may_exceed && margin.is_some() {
            Verdict::Pass
        } else {
            Verdict::Undecided
        };
        Check {
            verdict,
            range,
            covered: covered.map(|c| (c.0, c.1)),
            undefined,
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

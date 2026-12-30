//! Passivity of the delay form: `sigma_max(Se)`, `sigma_max(So) <= 1` at all frequencies.
//!
//! With delays there is no finite Hamiltonian matrix whose eigenvalues would name the crossings,
//! so the check samples: the true phases where a wavelength is long, and the worst phases of the
//! delays beyond ([`worst`]). The correction is that of [`crate::passive`]
//! with the basis functions of the delay form: the smallest change of the residues of `P` and `A`
//! under linearized limits; poles, `C` and the values at `w = 0` stay.

use crate::C64;
use crate::dense::{ZERO, abs, add, conj, identity, matmul, mul, scale, sub, svd};
use crate::linalg::{Mat, axpy, dot, dual_qp, each};
use crate::passive::{MARGIN, NEAR, inverse_metric, sigma_from};
use crate::planes::Planes;
use crate::rational::log_grid;
use crate::work;

use super::{DC_MARGIN, Data, Model, Unknowns, feedback, is_diagonal, unit};

/// A singular value above 1 by up to this is rounding, for a line without loss at 0 Hz: there the
/// model has exactly 1, and an ideal line has it everywhere. As a conductance next to 50 ohm it is
/// 1e-14 S, a hundredth of the `gmin` of the engine.
pub(super) const ROUNDING: f64 = 1e-12;

/// Weight above the band of the size of a change. (1e-2 as for files made the correction spoil the
/// band: a violation of 0.5 above it is common here and must stay cheap to remove there.)
const OUT: f64 = 1e-3;

/// Weight of a change of a part by itself against one of the sum, see [`metric`].
const OWN: f64 = 0.1;

/// How the correction went.
#[derive(Clone, Debug, PartialEq)]
pub struct Correction {
    /// Largest singular value before and after.
    pub before: f64,
    pub after: f64,
    pub rounds: usize,
    /// Nothing above 1 on the fine grid.
    pub passive: bool,
}

const MAX_ROUNDS: usize = 40;
/// Most new points per round.
const PER_ROUND: usize = 24;
/// Half waves of the slowest delay that are sampled evenly, points in each.
const HALF_WAVES: usize = 30;
const PER_HALF: usize = 50;
/// Points of the smooth functions per decade; the same from [`LAST_POLE`] x the band on.
const PER_DECADE: f64 = 100.0;
const PER_DECADE_ABOVE: f64 = 30.0;
/// No pole is larger than 8 x the band.
const LAST_POLE: f64 = 10.0;
/// First looks at a turn of all delays together; values below [`LOW`] are not followed.
const PER_TURN: usize = 16;
const LOW: f64 = 0.9;
/// Most steps of [`worst`]: in a round of the correction, and in the check that confirms a clean
/// result. A step gains little when `P` is small (matched line): 20 steps left 3e-6.
const CLIMBS: usize = 20;
const CLIMBS_LAST: usize = 400;
/// Peaks of [`worst`] over the frequency from here on are looked at closely.
const CLOSE: f64 = 0.98;

/// How closely [`check`] looks.
#[derive(Clone, Copy)]
struct Look {
    /// Peaks with their true phases are refined from here on.
    close: f64,
    /// [`worst`] goes up the cheap way for a model of any size.
    cheap: bool,
}
const LINE: Look = Look {
    close: 1.0 - MARGIN,
    cheap: true,
};
/// Points of a file can give narrow resonances whose top lies between two points of the grid.
const FILE: Look = Look {
    close: CLOSE,
    cheap: false,
};

/// A frequency and `z_g` in place of `e^(-j w T_g)`.
type Place = (f64, Vec<C64>);
/// The phases found nearby, where to start from.
type Phases<'a> = Option<&'a [C64]>;
/// The largest singular value at a frequency if it is above a level, and its phases.
type Value<'a> = dyn Fn(f64, f64, Phases) -> (f64, Vec<C64>) + Sync + 'a;

fn decades(a: f64, b: f64) -> f64 {
    fs_libm::log(b / a) / std::f64::consts::LN_10
}

/// The frequencies looked at with their true phases: 0, logarithmic points from 1/100 of the first
/// sample and the first half waves of the slowest delay evenly. Then those looked at with free
/// phases ([`worst`]): logarithmic to 1e5 x the band. A model without a delay has only the former.
/// `fine` multiplies the densities.
fn grid(w: &[f64], slowest: f64, fine: usize) -> (Vec<f64>, Vec<f64>) {
    let band = w[w.len() - 1];
    let (lo, hi) = (1e-2 * w[0], 1e5 * band);
    let logs = |a: f64, b: f64, density: f64, x: &mut Vec<f64>| {
        if a < b {
            let count = (density * decades(a, b)).ceil() as usize * fine + 1;
            log_grid(a, b, count, x);
        }
    };
    let mut x = vec![0.0];
    let mut free = Vec::new();
    if slowest > 0.0 {
        let step = std::f64::consts::PI / (slowest * (PER_HALF * fine) as f64);
        let even = HALF_WAVES * PER_HALF * fine;
        let from = even as f64 * step;
        logs(lo, from, PER_DECADE, &mut x);
        x.extend((1..=even).map(|k| k as f64 * step));
        let last = LAST_POLE * if from > band { from } else { band };
        logs(from, last, PER_DECADE, &mut free);
        logs(last, hi, PER_DECADE_ABOVE, &mut free);
    } else {
        logs(lo, hi, PER_DECADE, &mut x);
    }
    x.sort_by(f64::total_cmp);
    x.dedup();
    free.dedup();
    (x, free)
}

/// The larger singular value of `Se` and `So` if it is at least `level`, else 0 or a lower one.
fn sigma(m: &Model, w: f64, level: f64) -> f64 {
    let n = m.n;
    work::add((4 * n * m.states() + 100 * n * n * n) as f64);
    let (e, o) = m.ends(w);
    let mut top = 0.0;
    for s in [e, o] {
        // NaN passes the Cholesky test as "not below"
        let v = sigma_from(m.n, &s, if top > level { top } else { level }).unwrap_or(0.0);
        if v > top || v.is_nan() {
            top = v;
        }
    }
    top
}

/// The largest singular value of `Se` over all phases of the delays, each for itself, and the
/// phases. Above many half waves the true phases of several delays come close to every combination,
/// so nothing less is safe there; and it holds for every frequency at which `P`, `A` and `C` have
/// these values. `So` is `Se` with all phases turned by half a turn.
///
/// With the singular vectors `u`, `v` of a point `z`, `Re sum_g c_g z_g` with
/// `c_g = u^H dS/dz_g v` is largest at `z_g = conj(c_g) / |c_g|`: the next point, as long as the
/// value grows. Starts: a turn of all delays with their true and with equal phases, the best two; or
/// `from` alone, the phases found nearby.
///
/// For a `large` model, and for every line ([`Look::cheap`]), the way up goes with one step of the power iteration for `u` and `v` per point,
/// some ten times cheaper than all singular vectors: `Re u^H S(z) v` grows in each of `z`, `u` and `v`.
/// Its end is the start of the steps above, which decide.
fn worst(m: &Model, w: f64, climbs: usize, large: bool, from: Phases) -> (f64, Vec<C64>) {
    let n = m.n;
    let p = m.p.eval(w);
    let a: Vec<Vec<C64>> = m.a.iter().map(|f| f.eval(w)).collect();
    let c: Vec<Vec<C64>> = m.c.iter().map(|f| f.eval(w)).collect();
    let echo = m.c.iter().any(|c| c.order() > 0);
    let sum = |f: &[Vec<C64>], z: &[C64]| -> Vec<C64> {
        let mut s = vec![ZERO; n * n];
        for (f, z) in f.iter().zip(z) {
            for (s, v) in s.iter_mut().zip(f) {
                *s = add(*s, mul(*v, *z));
            }
        }
        s
    };
    // S - P and (1 - C)^-1
    let parts = |z: &[C64]| -> (Vec<C64>, Vec<C64>) {
        if !echo {
            return (sum(&a, z), identity(n));
        }
        let nan = || vec![C64::new(f64::NAN, f64::NAN); n * n];
        let k = feedback(n, &sum(&c, z), -1.0).unwrap_or_else(nan);
        (matmul(n, &sum(&a, z), &k), k)
    };
    let whole = |r: &[C64]| -> Vec<C64> { p.iter().zip(r).map(|(p, r)| add(*p, *r)).collect() };
    let own = m.turns(w);
    // units of one matrix S for given phases
    let one = (100 * n * n * n + 16 * m.delays.len() * n * n) as f64;
    work::add((4 * n * m.states()) as f64);
    let mut starts: Vec<(f64, Vec<C64>)> = Vec::new();
    if let Some(z) = from {
        starts.push((0.0, z.to_vec()));
    }
    for equal in [false, true] {
        if from.is_some() || equal && own.len() == 1 {
            continue;
        }
        for t in 0..PER_TURN {
            let e = unit(2.0 * std::f64::consts::PI * t as f64 / PER_TURN as f64);
            let z: Vec<C64> = own
                .iter()
                .map(|z| if equal { e } else { mul(*z, e) })
                .collect();
            work::add(one);
            // what is below the best two so far need not be known
            let level = if starts.len() < 2 { LOW } else { starts[1].0 };
            if let Some(v) = sigma_from(n, &whole(&parts(&z).0), level) {
                if v.is_nan() {
                    return (v, z);
                }
                starts.push((v, z));
                starts.sort_by(|a, b| b.0.total_cmp(&a.0));
                starts.truncate(2);
            }
        }
    }
    starts.sort_by(|a, b| b.0.total_cmp(&a.0));
    starts.truncate(if large { 4 } else { 2 });
    let dot = |x: &[C64], y: &[C64]| (x.iter().zip(y)).fold(ZERO, |s, (x, y)| add(s, mul(*x, *y)));
    // the next point from `left` = u^H and v
    let turn = |z: &mut [C64], left: &[C64], v: &[C64], r: &[C64], k: &[C64]| {
        // back = u^H (S - P), right = K v
        let right: Vec<C64> = k.chunks(n).map(|row| dot(row, v)).collect();
        let back: Vec<C64> = (0..n)
            .map(|j| (0..n).fold(ZERO, |s, i| add(s, mul(left[i], r[i * n + j]))))
            .collect();
        for ((z, a), c) in z.iter_mut().zip(&a).zip(&c) {
            let mut g = ZERO;
            for i in 0..n {
                g = add(g, mul(left[i], dot(&a[i * n..(i + 1) * n], &right)));
                if echo {
                    g = add(g, mul(back[i], dot(&c[i * n..(i + 1) * n], &right)));
                }
            }
            let size = abs(g);
            if size > 1e-9 {
                *z = scale(conj(g), 1.0 / size);
            }
        }
    };
    let mut best = (0.0, own);
    for (_, mut z) in starts {
        if large {
            climb(n, climbs, &mut z, one, |z| parts(z), &whole, &turn);
        }
        let mut top = 0.0;
        let mut at = z.clone();
        let mut gain = f64::INFINITY;
        for step in 0..climbs {
            work::add(3.0 * one);
            let (r, k) = parts(&z);
            let Some(sv) = svd(n, &whole(&r)) else {
                return (f64::NAN, z);
            };
            let mut q = 0;
            for i in 1..n {
                if sv.s[i] > sv.s[q] {
                    q = i;
                }
            }
            if !(sv.s[q] > top + 1e-10) {
                break;
            }
            let last = std::mem::replace(&mut gain, sv.s[q] - top);
            top = sv.s[q];
            at.clone_from(&z);
            // what the steps to come add, if their gains go on as a geometric series: the end when ten
            // times that changes no verdict
            if step >= if large { 2 } else { CLIMBS } && gain < last {
                let rest = gain * gain / (last - gain);
                if 10.0 * rest < (1.0 - MARGIN - top).abs() {
                    break;
                }
            }
            let (uu, vv) = (&sv.u[q * n..(q + 1) * n], &sv.v[q * n..(q + 1) * n]);
            let left: Vec<C64> = uu.iter().map(|v| conj(*v)).collect();
            turn(&mut z, &left, vv, &r, &k);
        }
        if top > best.0 {
            best = (top, at);
        }
    }
    best
}

/// The cheap way up of [`worst`], from the singular vectors at `z` on.
fn climb(
    n: usize,
    steps: usize,
    z: &mut [C64],
    one: f64,
    parts: impl Fn(&[C64]) -> (Vec<C64>, Vec<C64>),
    whole: &impl Fn(&[C64]) -> Vec<C64>,
    turn: &impl Fn(&mut [C64], &[C64], &[C64], &[C64], &[C64]),
) {
    work::add(3.0 * one);
    let (mut r, mut k) = parts(z);
    let Some(sv) = svd(n, &whole(&r)) else {
        return;
    };
    let q = (1..n).fold(0, |q, i| if sv.s[i] > sv.s[q] { i } else { q });
    let mut top = sv.s[q];
    let mut left: Vec<C64> = sv.u[q * n..(q + 1) * n].iter().map(|u| conj(*u)).collect();
    let mut v = sv.v[q * n..(q + 1) * n].to_vec();
    let unit = |x: &mut [C64]| -> f64 {
        let size = x
            .iter()
            .map(|x| x.re * x.re + x.im * x.im)
            .sum::<f64>()
            .sqrt();
        x.iter_mut().for_each(|x| *x = scale(*x, 1.0 / size));
        size
    };
    for _ in 0..steps {
        work::add(0.5 * one);
        let mut to = z.to_vec();
        turn(&mut to, &left, &v, &r, &k);
        (r, k) = parts(&to);
        let s = whole(&r);
        // v = S^H u, then u = S v
        let mut row = vec![ZERO; n];
        for (l, s) in left.iter().zip(s.chunks(n)) {
            for (row, s) in row.iter_mut().zip(s) {
                *row = add(*row, mul(*l, *s));
            }
        }
        v = row.iter().map(|x| conj(*x)).collect();
        unit(&mut v);
        for (l, s) in left.iter_mut().zip(s.chunks(n)) {
            *l = conj(s.iter().zip(&v).fold(ZERO, |t, (s, v)| add(t, mul(*s, *v))));
        }
        let now = unit(&mut left);
        // written so that NaN ends it
        if !(now > top) {
            break;
        }
        z.copy_from_slice(&to);
        let gain = now - top;
        top = now;
        if gain < 1e-4 * (1.0 - top).abs() {
            break;
        }
    }
}

/// `f` at all `x`; `flops` for one.
fn all<T: Send>(x: &[f64], flops: f64, f: impl Fn(f64) -> T + Sync) -> Vec<T> {
    let size = 16;
    each(x.len().div_ceil(size), x.len() as f64 * flops, |c| {
        let part = x[c * size..].iter().take(size);
        part.map(|w| f(*w)).collect::<Vec<T>>()
    })
    .into_iter()
    .flatten()
    .collect()
}

/// No distance to 1 at 0 Hz: next to it there is no room for a margin, because the value at 0 stays
/// and everything else comes with the square of the frequency.
pub(super) fn lossless(m: &Model) -> bool {
    let (e, o) = m.ends(0.0);
    let norm = |s: &[C64]| crate::dense::largest_singular_value(m.n, s);
    norm(&e) > 1.0 - 0.5 * DC_MARGIN || norm(&o) > 1.0 - 0.5 * DC_MARGIN
}

/// The largest value, and the peaks above 1, largest first.
fn check(m: &Model, w: &[f64], fine: usize, look: Look, large: bool) -> (f64, Vec<Place>) {
    let most = if lossless(m) { 1.0 + ROUNDING } else { 1.0 };
    let slowest = m.delays[m.delays.len() - 1];
    let (x, free) = grid(w, slowest, fine);
    let level = look.close - 7.0 * MARGIN;
    let flops = (200 * m.n * (m.states() + 8 * m.n * m.n)) as f64;
    let mut top = 0.0;
    let mut bad: Vec<(f64, Place)> = Vec::new();
    let mut peaks = |x: &[f64], v: &[f64], from: f64, f: &Value| {
        let last = x.len().saturating_sub(1);
        let mut found: Vec<usize> = Vec::new();
        for j in 0..x.len() {
            if v[j] > top || v[j].is_nan() {
                top = v[j];
            }
            let up = j == 0 || v[j] >= v[j - 1];
            let down = j == last || v[j] >= v[j + 1];
            if v[j] > from && up && down {
                found.push(j);
            }
        }
        // closer to the top of each
        let near = each(found.len(), found.len() as f64 * 27.0 * flops, |q| {
            let j = found[q];
            let mut a = x[if j == 0 { 0 } else { j - 1 }];
            let mut b = x[if j == last { last } else { j + 1 }];
            let mut peak = (f(x[j], 0.0, None), x[j]);
            for _ in 0..3 {
                let y: [f64; 9] = std::array::from_fn(|i| a + (b - a) * i as f64 / 8.0);
                let start = if large { Some(peak.0.1.clone()) } else { None };
                // the first of the largest; from the middle outwards, because the peak so far is
                // there and most of the others then only have to be shown to be lower
                let mut k = 4;
                let mut s = f(y[4], 0.0, start.as_deref());
                for i in [3, 5, 2, 6, 1, 7, 0, 8] {
                    let t = f(y[i], s.0, start.as_deref());
                    if t.0 > s.0 || t.0 == s.0 && i < k {
                        (k, s) = (i, t);
                    }
                }
                if s.0 > peak.0.0 {
                    peak = (s, y[k]);
                }
                a = y[k.saturating_sub(1)];
                b = y[if k == 8 { 8 } else { k + 1 }];
            }
            peak
        });
        for ((v, z), w) in near {
            if v > top {
                top = v;
            }
            if v > most {
                bad.push((v, (w, z)));
            }
        }
    };
    let v = all(&x, flops, |w| sigma(m, w, level));
    peaks(&x, &v, look.close, &|w, level, _| {
        (sigma(m, w, level), m.turns(w))
    });
    let climbs = if fine > 1 { CLIMBS_LAST } else { CLIMBS };
    let large = large || look.cheap;
    let v = all(&free, 40.0 * flops, |w| worst(m, w, climbs, large, None).0);
    peaks(&free, &v, CLOSE, &|w, _, z| worst(m, w, climbs, large, z));
    bad.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.0.total_cmp(&b.1.0)));
    (top, bad.into_iter().map(|b| b.1).collect())
}

/// `L` with `L L' = H^-1`, `H` = squares of a change of one row of `Se` and `So` at the samples and,
/// with the weight [`OUT`], at 30 points up to 1000 x the band.
///
/// For a `large` model without the echoes: they are a small part of a change, and without them every
/// column of the matrices has the same `H`, one for `n` times fewer unknowns. With several delays every
/// part `A_g` counts by itself too ([`OWN`]): neighbouring delays can hardly be told apart in the band, and a
/// change for which only their sum counts gives them large opposite values, far above 1 with other phases.
fn metric(d: &Data, m: &Model, u: &Unknowns, large: bool) -> Option<Factor> {
    let own = m.n;
    let n = if large { 1 } else { own };
    let mut x = d.w.clone();
    log_grid(d.w[d.w.len() - 1], 1e3 * d.w[d.w.len() - 1], 30, &mut x);
    let np = u.p0.len();
    if !large && is_diagonal(d, m) {
        return metric_of_modes(d, m, u, &x);
    }
    let cols = u.len() * n;
    // the parts one by one: `P` and every `A_g`
    let parts = if large && m.a.len() > 1 {
        m.a.len() + 1
    } else {
        0
    };
    let rows = (4 * n + 2 * parts) * x.len();
    let mut a = Mat::zeros(rows + cols, cols);
    for (k, w) in x.iter().enumerate() {
        let wt = match &d.weights {
            _ if k >= d.w.len() => OUT,
            Some(w) => w.density[k],
            None => 1.0,
        };
        let phi = u.row(m, *w, &m.turns(*w));
        let (kp, km) = if large {
            (identity(1), identity(1))
        } else {
            m.echoes(*w)
        };
        for (part, (echo, sign)) in [(&kp, 1.0), (&km, -1.0)].into_iter().enumerate() {
            for c in 0..n {
                let row = ((k * 2 + part) * n + c) * 2;
                for (q, phi) in phi.iter().enumerate() {
                    for j in 0..n {
                        let v = if q < np {
                            if j != c {
                                continue;
                            }
                            *phi
                        } else {
                            scale(mul(*phi, echo[j * n + c]), sign)
                        };
                        let col = a.col_mut(q * n + j);
                        col[row] = wt * v.re;
                        col[row + 1] = wt * v.im;
                    }
                }
            }
        }
    }
    for (k, w) in x.iter().enumerate().filter(|_| parts > 0) {
        let wt = if k < d.w.len() { OWN } else { OWN * OUT };
        for part in 0..parts {
            // `P` alone without the others, or one of the others
            let mut on = vec![ZERO; m.a.len()];
            if part > 0 {
                on[part - 1] = C64::new(1.0, 0.0);
            }
            let row = 4 * x.len() + 2 * (k * parts + part);
            for (q, phi) in u.row(m, *w, &on).into_iter().enumerate() {
                if (q < np) == (part == 0) {
                    let col = a.col_mut(q);
                    (col[row], col[row + 1]) = (wt * phi.re, wt * phi.im);
                }
            }
        }
    }
    Some(Factor {
        l: inverse_metric(a, rows)?,
        copies: own / n,
    })
}

/// [`metric`] for diagonal matrices: a change of one mode is no change of the others, so `H` falls into one block per
/// mode, and `L` as well.
fn metric_of_modes(d: &Data, m: &Model, u: &Unknowns, x: &[f64]) -> Option<Factor> {
    let (n, nu, np) = (m.n, u.len(), u.p0.len());
    let mut l = Mat::zeros(nu * n, nu * n);
    for j in 0..n {
        let rows = 4 * x.len();
        let mut a = Mat::zeros(rows + nu, nu);
        for (k, w) in x.iter().enumerate() {
            let wt = match &d.weights {
                _ if k >= d.w.len() => OUT,
                Some(w) => w.density[k],
                None => 1.0,
            };
            let phi = u.row(m, *w, &m.turns(*w));
            let (kp, km) = m.echoes(*w);
            for (part, (echo, sign)) in [(&kp, 1.0), (&km, -1.0)].into_iter().enumerate() {
                let row = (k * 2 + part) * 2;
                for (q, phi) in phi.iter().enumerate() {
                    let v = if q < np {
                        *phi
                    } else {
                        scale(mul(*phi, echo[j * (n + 1)]), sign)
                    };
                    let col = a.col_mut(q);
                    (col[row], col[row + 1]) = (wt * v.re, wt * v.im);
                }
            }
        }
        let one = inverse_metric(a, rows)?;
        for q in 0..nu {
            for (r, v) in one.col(q)[..=q].iter().enumerate() {
                l.col_mut(q * n + j)[r * n + j] = *v;
            }
        }
    }
    Some(Factor { l, copies: 1 })
}

/// `L` of [`metric`]; with several `copies` every unknown `q` stands for that many in a row, and `L` acts
/// on each of them alone.
struct Factor {
    l: Mat,
    copies: usize,
}

impl Factor {
    /// `L' v`.
    fn through(&self, v: &[f64]) -> Vec<f64> {
        let (k, l) = (self.copies, &self.l);
        if k == 1 {
            return (0..l.cols)
                .map(|q| dot(&l.col(q)[..=q], &v[..=q]))
                .collect();
        }
        let mut out = vec![0.0; v.len()];
        for (q, out) in out.chunks_mut(k).enumerate() {
            for (l, v) in l.col(q)[..=q].iter().zip(v.chunks(k)) {
                axpy(*l, v, out);
            }
        }
        out
    }

    /// `L z`.
    fn times(&self, z: &[f64]) -> Vec<f64> {
        let (k, l) = (self.copies, &self.l);
        let mut x = vec![0.0; z.len()];
        for (q, z) in z.chunks(k).enumerate() {
            if k == 1 {
                axpy(z[0], &l.col(q)[..=q], &mut x[..=q]);
                continue;
            }
            for (l, x) in l.col(q)[..=q].iter().zip(x.chunks_mut(k)) {
                axpy(*l, z, x);
            }
        }
        x
    }
}

/// A limit `y' z <= limit`; the unknowns `z` are those of one row of the matrices after the other, and the
/// part of the row `i` is `y_i = Re(u_i (re + j im))`.
struct Condition {
    u: Vec<C64>,
    re: Vec<f64>,
    im: Vec<f64>,
    limit: f64,
}

impl Condition {
    /// `to += k y`.
    fn add_to(&self, k: f64, to: &mut [f64]) {
        for (u, to) in self.u.iter().zip(to.chunks_mut(self.re.len())) {
            axpy(k * u.re, &self.re, to);
            axpy(-k * u.im, &self.im, to);
        }
    }

    /// The same limit with `|y| = 1`. Next to 0 Hz, where the value stays, a condition is smaller than one in the
    /// band by the square of the frequency, and the quadratic program would take its violation for rounding.
    fn normalize(&mut self) {
        let size = self.product(self).sqrt();
        if size > 0.0 && size.is_finite() {
            let k = 1.0 / size;
            self.re.iter_mut().chain(&mut self.im).for_each(|v| *v *= k);
            self.limit *= k;
        }
    }

    /// `y' y` of two of them.
    fn product(&self, c: &Condition) -> f64 {
        // sum over the rows of the products of Re u, Im u
        let mut s = [0.0; 4];
        for (a, b) in self.u.iter().zip(&c.u) {
            s[0] += a.re * b.re;
            s[1] -= a.re * b.im;
            s[2] -= a.im * b.re;
            s[3] += a.im * b.im;
        }
        s[0] * dot(&self.re, &c.re)
            + s[1] * dot(&self.re, &c.im)
            + s[2] * dot(&self.im, &c.re)
            + s[3] * dot(&self.im, &c.im)
    }
}

/// Largest share of the low pass in [`mixed`], relative to 1: what it may add to the error.
const MOST_MIXED: f64 = 3e-4;
/// Up to this excess a share is tried before the first round.
const TINY: f64 = 1e-6;
/// Largest asymmetry of S that comes from taking out the slopes at 0 Hz, if a pole allows that.
const MOST_TURNED: f64 = 3e-5;
/// Tries of [`mixed`], each with what the last one left above 1.
const MIXES: usize = 4;

/// `(1 - x) S + x Q` with a small `x`, passive, for a line without leakage or resistance at 0 Hz that is above 1 by
/// little. Next to 0 Hz the change of the residues has nearly nothing to work with there: all its functions
/// start with the square of the frequency, and what they need in the band is fixed by the data.
///
/// `Q` has the values at 0 of `P` and of the sum of the `A_g`, both times `a / (s + a)`, the latter with the delay of
/// `A_0`: `P(0) + z A(0)` is at most 1 for every `|z| = 1`, because one of `Se(0)`, `So(0)` is `+-1` and the other
/// one symmetric. So the norm of `Q` is at most `(1 + (w / a)^2)^(-1/2)`, but for the echoes, which are small next to 0 Hz
/// (a high pass). [`check`] decides. `P` and `A_0` get one more pole. The way of [`crate::passive`] for files
/// which takes a pole of the model.
///
/// `None`: `x` would be above [`MOST_MIXED`].
fn mixed(d: &Data, m: &Model, bad: &[Place], look: Look, large: bool) -> Option<(Model, f64)> {
    let nn = m.n * m.n;
    let room = |a: f64, w: f64| {
        let q = (w / a) * (w / a);
        let y = (1.0 + q).sqrt();
        if q < 1e16 { q / (y * (1.0 + y)) } else { 1.0 }
    };
    let above = |(w, z): &Place| {
        let (e, o) = m.ends_at(*w, z);
        let norm = |s: &[C64]| crate::dense::largest_singular_value(m.n, s);
        let (e, o) = (norm(&e), norm(&o));
        (*w, if e > o { e } else { o } - 1.0)
    };
    // twice what is needed: the rest of a peak lies between the points
    let mut over: Vec<(f64, f64)> = bad.iter().map(above).collect();
    let mut poles = Vec::new();
    let (lo, hi) = (0.2 * d.w[0], d.w[d.w.len() - 1]);
    log_grid(
        lo,
        hi,
        (4.0 * decades(lo, hi)).ceil() as usize + 1,
        &mut poles,
    );
    let mut a0 = vec![0.0; nn];
    for a in &m.a {
        a0.iter_mut().zip(a.at_zero()).for_each(|(s, v)| *s += v);
    }
    let p0 = m.p.at_zero();
    // The antisymmetric parts of the slopes of `Se` and `So` at 0 Hz, over `w`. Where all singular values are 1 there
    // they raise the largest one with the first power of `w`, and nothing that begins with `w^2` makes up for
    // that. A line has none; they come from the rows, which are fitted one by one.
    let first = 1e-2 * d.w[0];
    let (e, o) = m.ends(first);
    let turned = |s: &[C64], k: usize| {
        let (i, j) = (k / m.n, k % m.n);
        0.5 * (s[k].im - s[j * m.n + i].im) / first
    };
    let slopes: [Vec<f64>; 2] = [1.0, -1.0].map(|sign| {
        let one = |k: usize| 0.5 * (turned(&e, k) + sign * turned(&o, k));
        (0..nn).map(one).collect()
    });
    // what that changes above the pole
    let steepest = slopes
        .iter()
        .flatten()
        .fold(0.0, |a: f64, b| if b.abs() > a { b.abs() } else { a });
    // S gets that asymmetric above the pole
    let most = if lo * steepest <= MOST_TURNED {
        MOST_TURNED
    } else {
        MOST_MIXED
    };
    poles.retain(|a| a * steepest <= most);
    let mut last = 0.0;
    for _ in 0..MIXES {
        let need = |a: f64| {
            let x = over.iter().map(|(w, e)| 2.0 * e / room(a, *w));
            x.fold(0.0, |a: f64, b| if b > a { b } else { a })
        };
        let least = poles.iter().map(|a| need(*a));
        let least = least.fold(f64::INFINITY, |a, b| if b < a { b } else { a });
        // of the poles that need about as little the highest one: below it S stays
        let a = *poles.iter().rev().find(|a| need(**a) <= 2.0 * least)?;
        let mut x = need(a);
        if x < 2.0 * last {
            x = 2.0 * last;
        }
        if !(x > 0.0 && x <= MOST_MIXED) {
            return None;
        }
        last = x;
        let mut to = m.clone();
        for f in std::iter::once(&mut to.p).chain(&mut to.a) {
            let parts = f.coef.iter_mut().chain(&mut f.d);
            parts.for_each(|v| *v *= 1.0 - x);
        }
        for ((f, zero), slope) in [(&mut to.p, &p0), (&mut to.a[0], &a0)]
            .into_iter()
            .zip(&slopes)
        {
            f.poles.push(C64::new(-a, 0.0));
            // a / (s + a) has the slope -1 / a
            let own = zero.iter().zip(slope);
            f.coef.extend(own.map(|(z, s)| a * (x * z + a * s)));
        }
        // the values at 0 to the last bit
        let mut rest = a0.clone();
        for a in &to.a {
            rest.iter_mut().zip(a.at_zero()).for_each(|(s, v)| *s -= v);
        }
        to.a[0].d.iter_mut().zip(&rest).for_each(|(d, v)| *d += v);
        let now = to.p.at_zero();
        for ((d, v), z) in to.p.d.iter_mut().zip(now).zip(&p0) {
            *d += z - v;
        }
        let (mut top, mut bad) = check(&to, &d.w, 1, look, large);
        if bad.is_empty() {
            (top, bad) = check(&to, &d.w, 3, look, large);
        }
        if top.is_nan() {
            return None;
        }
        if bad.is_empty() {
            return Some((to, top));
        }
        // against the model without the share
        over.extend(bad.iter().map(above).filter(|o| o.1 > 0.0));
    }
    None
}

/// The largest singular value that [`enforce`] would see.
pub(super) fn top(d: &Data, m: &Model, large: bool) -> f64 {
    let look = if d.weights.is_some() { FILE } else { LINE };
    let (a, b) = (
        check(m, &d.w, 1, look, large).0,
        check(m, &d.w, 3, look, large).0,
    );
    if a > b || a.is_nan() { a } else { b }
}

pub(super) fn enforce(d: &Data, m: Model, large: bool) -> (Model, Correction) {
    enforce_in(d, m, large, MAX_ROUNDS)
}

/// [`enforce`] with at most `most` rounds.
pub(super) fn enforce_in(d: &Data, m: Model, large: bool, most: usize) -> (Model, Correction) {
    let n = m.n;
    let mut m = m;
    let look = if d.weights.is_some() { FILE } else { LINE };
    let (before, mut bad) = check(&m, &d.w, 1, look, large);
    let mut now = before;
    let mut fine = 1;
    let mut rounds = 0;
    let done = |now: f64, rounds: usize, passive: bool| Correction {
        before,
        after: now,
        rounds,
        passive,
    };
    let u = Unknowns::new(&m);
    let np = u.p0.len();
    let nu = u.len();
    let cols = nu * n;
    let mut l: Option<Factor> = None;
    let mut points: Vec<Place> = Vec::new();
    let mut excess = vec![now - 1.0];
    let lossless = lossless(&m);
    let mut last: Option<(Model, Vec<Place>, f64)> = None;
    let margin = |w: f64| {
        let q = (w / d.w[0]) * (w / d.w[0]);
        if lossless && q.is_finite() {
            MARGIN * q / (1.0 + q)
        } else {
            MARGIN
        }
    };
    loop {
        if bad.is_empty() && !now.is_nan() {
            if fine > 1 {
                return (m, done(now, rounds, true));
            }
            fine = 3;
            (now, bad) = check(&m, &d.w, fine, look, large);
            continue;
        }
        // a share costs less than a round. Above `TINY` one round may do it, without another pole
        let slow = if rounds > 0 {
            now - 1.0 > 0.01 * excess[rounds - 1]
        } else {
            now - 1.0 < TINY
        };
        if lossless && slow {
            // a round next to 0 Hz can make 7e-2 out of 2e-9: from the model before it then
            let worse = last.take().filter(|x| !(now - 1.0 < x.2));
            let (from, bad, now) = match &worse {
                Some((m, bad, now)) => (m, bad, *now),
                None => (&m, &bad, now - 1.0),
            };
            if now < MOST_MIXED
                && let Some((other, top)) = mixed(d, from, bad, look, large)
            {
                return (other, done(top, rounds, true));
            }
        } else if lossless && now - 1.0 < MOST_MIXED {
            last = Some((m.clone(), bad.clone(), now - 1.0));
        }
        let k = excess.len();
        // written so that NaN gives up
        let stuck = k > 8 && !(excess[k - 1] <= 0.5 * excess[k - 9]);
        if rounds >= most || stuck || !now.is_finite() || cols == 0 || work::over() {
            return (m, done(now, rounds, false));
        }
        if l.is_none() {
            l = metric(d, &m, &u, large);
        }
        let Some(l) = &l else {
            return (m, done(now, rounds, false));
        };
        for new in bad.iter().take(PER_ROUND) {
            let same = |old: &Place| {
                let mut z = old.1.iter().zip(&new.1);
                (old.0 - new.0).abs() <= 1e-9 * old.0.abs()
                    && z.all(|(a, b)| abs(sub(*a, *b)) < 1e-6)
            };
            if !points.iter().any(same) {
                points.push(new.clone());
            }
        }
        // rows y = L' a of the limits a' dx <= h
        let flops = 8.0 * points.len() as f64 * (cols * cols) as f64;
        let parts = each(points.len(), flops, |q| {
            let (w, z) = (points[q].0, &points[q].1);
            let phi = u.row(&m, w, z);
            let (kp, km) = m.echoes_at(w, z);
            let (e, o) = m.ends_at(w, z);
            let mut out: Vec<Condition> = Vec::new();
            for (s, echo, sign) in [(e, kp, 1.0), (o, km, -1.0)] {
                let Some(sv) = svd(n, &s) else { continue };
                for r in 0..n {
                    if !(sv.s[r] > 1.0 - MARGIN - NEAR) {
                        continue;
                    }
                    let (uu, vv) = (&sv.u[r * n..(r + 1) * n], &sv.v[r * n..(r + 1) * n]);
                    // d sigma = Re(u^H dS v)
                    let mut kv = vec![ZERO; n];
                    for (j, kv) in kv.iter_mut().enumerate() {
                        for (c, v) in vv.iter().enumerate() {
                            *kv = add(*kv, mul(echo[j * n + c], *v));
                        }
                        *kv = scale(*kv, sign);
                    }
                    let (mut re, mut im) = (Vec::with_capacity(cols), Vec::with_capacity(cols));
                    for (q, phi) in phi.iter().enumerate() {
                        let y = if q < np { vv } else { &kv[..] };
                        for y in y {
                            let v: C64 = mul(*phi, *y);
                            re.push(v.re);
                            im.push(v.im);
                        }
                    }
                    work::add((6 * cols * cols / l.copies + 4 * n * cols) as f64);
                    let mut c = Condition {
                        u: uu.iter().map(|u| conj(*u)).collect(),
                        re: l.through(&re),
                        im: l.through(&im),
                        limit: 1.0 - margin(w) - sv.s[r],
                    };
                    if lossless {
                        c.normalize();
                    }
                    out.push(c);
                }
            }
            out
        });
        let on: Vec<Condition> = parts.into_iter().flatten().collect();
        let h: Vec<f64> = on.iter().map(|c| c.limit).collect();
        let mut dx = vec![0.0; n * cols];
        if large {
            // from the products of the conditions alone; a row of all unknowns would be `n` times longer
            let flops = (on.len() * on.len() * (4 * cols + 8 * n)) as f64;
            work::add(flops);
            let products = each(on.len(), flops, |i| {
                on[..=i].iter().map(|c| on[i].product(c)).collect()
            });
            let mut planes = Planes::default();
            planes.add(products, &h);
            let stays = planes.solve();
            let held = on.iter().zip(&stays).filter(|x| *x.1);
            for ((c, _), k) in held.zip(planes.multipliers()) {
                c.add_to(-k, &mut dx);
            }
        } else {
            let mut y = Vec::with_capacity(on.len() * n * cols);
            for c in &on {
                let from = y.len();
                y.resize(from + n * cols, 0.0);
                c.add_to(1.0, &mut y[from..]);
            }
            let k = dual_qp(&y, &h);
            for (k, y) in k.iter().zip(y.chunks(n * cols)) {
                if *k != 0.0 {
                    axpy(-k, y, &mut dx);
                }
            }
        }
        let x: Vec<Vec<f64>> = dx.chunks(cols).map(|z| l.times(z)).collect();
        u.apply(&mut m, |q, e| x[e / n][q * n + e % n]);
        rounds += 1;
        (now, bad) = check(&m, &d.w, fine, look, large);
        excess.push(now - 1.0);
    }
}

/// Largest deviation from reciprocity, `|Se - Se'|` and the same for `So`, at `w` (tests).
#[cfg(test)]
pub(super) fn asymmetry(m: &Model, w: f64) -> f64 {
    let n = m.n;
    let (e, o) = m.ends(w);
    let mut top = 0.0;
    for s in [e, o] {
        for i in 0..n {
            for j in 0..i {
                let v = crate::dense::abs(crate::dense::sub(s[i * n + j], s[j * n + i]));
                if v > top {
                    top = v;
                }
            }
        }
    }
    top
}

/// Largest singular value with the true phases, on a grid of its own (tests): 30 `fine` turns per
/// decade from 1/100 of the first sample to 1e5 x the band with 16 `fine` points each.
#[cfg(test)]
pub(super) fn largest(m: &Model, w: &[f64], fine: usize) -> (f64, f64) {
    let (lo, hi) = (1e-2 * w[0], 1e5 * w[w.len() - 1]);
    let slowest = m.delays[m.delays.len() - 1];
    let mut at = Vec::new();
    log_grid(lo, hi, (30.0 * decades(lo, hi)) as usize * fine, &mut at);
    let count = if slowest > 0.0 { 16 * fine } else { 1 };
    let step = 2.0 * std::f64::consts::PI / (slowest * count as f64);
    let v = all(&at, 1e6, |a| {
        let mut top = (0.0, a);
        for k in 0..count {
            let w = if k == 0 { a } else { a + k as f64 * step };
            let v = sigma(m, w, 1.0 - 8.0 * MARGIN);
            if v > top.0 || v.is_nan() {
                top = (v, w);
            }
        }
        top
    });
    v.into_iter().fold(
        (0.0, 0.0),
        |a, b| if b.0 > a.0 || b.0.is_nan() { b } else { a },
    )
}

/// [`worst`] at `w` with all singular vectors at every step, and with the cheap way up (tests).
#[cfg(test)]
pub(super) fn worst_both(m: &Model, w: f64) -> [f64; 2] {
    [false, true].map(|large| worst(m, w, CLIMBS_LAST, large, None).0)
}

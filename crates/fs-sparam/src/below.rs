//! S between 0 Hz and the first point of the data.
//!
//! `S(0)` and the first point can be far apart: a series capacitor is an open circuit at 0 Hz and may
//! be nearly a short at the first point `f1`. A line or a polynomial between the two is no network. So
//! the curve is made in quantities that are finite at `f1` and simple below it, `x = f/f1`:
//!
//! * **Turned S.** `T = J S Q` with orthogonal real `J`, `Q`, and `X = (1 - T)(1 + T)^-1`. `J0` is the
//!   orthogonal factor of `S(0)` (`J0 S(0)` is symmetric, >= 0), `Q` the eigenvectors of `Re J0 S(f1)`,
//!   separately for the lossless directions of `S(0)` (singular value 1) and the others, and a direction
//!   with a negative eigenvalue changes its sign. So `Re T >= 0` at `f1` and `X` is finite there. It
//!   behaves like an impedance: `Re X >= 0` is a passive network, `Re X = 0` a lossless one, and a real
//!   signal has an even real and an odd imaginary part.
//! * **A pole at or near 0 Hz** (set `N`) where `X` rises towards 0 Hz: `K(x) = (j x E^-1 + G)^-1`, a
//!   capacitor `1/E` with a leak `G`. `E` is the least-squares value of `Im X = -E/x + L x` over the
//!   points up to `4 f1`; `G` follows from `S(0)` and is 0 for a lossless direction. The same pole has
//!   a small share in the other directions if `S(0)` says so.
//! * **The rest** `X - K` is smooth: through the first point and the first one from `2 f1` on, its real
//!   part as a polynomial in `x^2` (with the value at 0 Hz where that is known), the imaginary part as `x`
//!   times one.
//!
//! The curve meets `S(0)` and the points. A singular value above those of the ends is cut.
//!
//! **Doubt.** The data below `f1` is not there, so the curve can be wrong: it is compared with the one
//! made of the points from `2 f1` on and with those for `E` plus and minus twice its deviation.

use crate::C64;
use crate::block::weights;
use crate::dense::{
    Lu, ONE, ZERO, abs, add, conj, equilibrate_rows, finite, fma, identity, matmul, mul, scale,
    sub, svd, transpose,
};
use crate::passive::sigma_from;
use crate::rational::noise_level;

/// The points up to this multiple of the first frequency are used.
const WINDOW: f64 = 4.0;
/// Points from the first `|X|` above this on are not used: a resonance.
const BIG: f64 = 4.0;
/// `Re X` has to rise by more than this towards 0 Hz for a pole near 0 Hz.
const RISE: f64 = 0.02;
/// The same for a direction whose sign was changed, whatever its imaginary part says.
const TURNED: f64 = 3.0;
/// A singular value of `S(0)` this close to 1 is lossless.
const LOSSLESS: f64 = 1e-9;
/// Smallest `E`, and smallest resistance of the leak.
const LEAST_E: f64 = 1e-9;
const LEAST_R: f64 = 1e-3;
/// A second point above this multiple of the first one: the first one is as good as at 0 Hz, and its
/// smallest error would grow with the square of the distance on the way.
const FAR: f64 = 20.0;
/// Just below 1, for frequencies that were rounded.
const NEARLY: f64 = 1.0 - 1e-9;

type M = Vec<C64>;

fn re(x: f64) -> C64 {
    C64::new(x, 0.0)
}

fn larger(a: f64, b: f64) -> f64 {
    if b > a { b } else { a }
}

fn distance(a: &[C64], b: &[C64]) -> f64 {
    let d = a.iter().zip(b).map(|(a, b)| abs(sub(*a, *b)));
    d.fold(0.0, |m, d| if d <= m { m } else { d })
}

/// `A^-1 B` with the rows of `A` scaled.
fn solve(n: usize, mut a: M, mut b: M) -> Option<M> {
    equilibrate_rows(n, &mut a, &mut b);
    let x = Lu::new(n, &a)?.solve(&b);
    x.iter().all(|x| finite(*x)).then_some(x)
}

/// `(1 - T)(1 + T)^-1`, its own inverse.
fn half(n: usize, t: &[C64]) -> Option<M> {
    if n == 0 {
        return Some(Vec::new());
    }
    let plus = |sign: f64| {
        let mut m: M = t.iter().map(|x| scale(*x, sign)).collect();
        (0..n).for_each(|i| m[i * n + i] = add(m[i * n + i], ONE));
        m
    };
    solve(n, plus(1.0), plus(-1.0))
}

/// `(A + A^T) / 2`, real part only.
fn symmetric(n: usize, a: &[C64]) -> M {
    (0..n * n)
        .map(|k| re(0.5 * (a[k].re + a[k % n * n + k / n].re)))
        .collect()
}

/// The part of `a` with the rows and columns `at`.
fn part(n: usize, a: &[C64], at: &[usize]) -> M {
    let row = |i: &usize| at.iter().map(move |j| (*i, *j)).collect::<Vec<_>>();
    at.iter().flat_map(row).map(|(i, j)| a[i * n + j]).collect()
}

/// Writes `x` to the rows and columns `at` of `a`.
fn put(n: usize, a: &mut [C64], at: &[usize], x: &[C64]) {
    for (i, r) in at.iter().enumerate() {
        for (j, c) in at.iter().enumerate() {
            a[r * n + c] = x[i * at.len() + j];
        }
    }
}

/// `A B` for `a x k` and `k x b`.
fn product(a: usize, k: usize, b: usize, x: &[C64], y: &[C64]) -> M {
    let mut out = vec![ZERO; a * b];
    for i in 0..a {
        for j in 0..b {
            for l in 0..k {
                out[i * b + j] = fma(x[i * k + l], y[l * b + j], out[i * b + j]);
            }
        }
    }
    out
}

/// Eigenvalues and eigenvectors (`v[q * n + i]` = entry `i` of vector `q`) of a real symmetric
/// matrix: the singular values of `A + c`, which is positive definite.
fn eigen(n: usize, a: &[C64]) -> Option<(Vec<f64>, M)> {
    let mut c = 0.0;
    for r in a.chunks_exact(n) {
        c = larger(c, 2.0 * r.iter().map(|x| x.re.abs()).sum::<f64>());
    }
    if c == 0.0 {
        return Some((vec![0.0; n], identity(n)));
    }
    let mut b = a.to_vec();
    (0..n).for_each(|i| b[i * n + i].re += c);
    let d = svd(n, &b)?;
    Some((d.s.iter().map(|s| s - c).collect(), d.v))
}

/// `sum_q w_q v_q v_q^T`.
fn compose(n: usize, w: impl Iterator<Item = f64>, v: &[C64]) -> M {
    let mut a = vec![ZERO; n * n];
    for (q, w) in w.enumerate() {
        for i in 0..n {
            for j in 0..n {
                a[i * n + j].re += w * (v[q * n + i].re * v[q * n + j].re);
            }
        }
    }
    a
}

/// No singular value above `limit`.
pub(crate) fn cut(n: usize, s: M, limit: f64) -> M {
    // clearly none, the usual case: no need of the values
    if sigma_from(n, &s, limit * (1.0 - 1e-11)).is_none() {
        return s;
    }
    let Some(d) = svd(n, &s) else { return s };
    if !d.s.iter().any(|x| *x > limit) {
        return s;
    }
    let mut out = vec![ZERO; n * n];
    for (q, v) in d.s.iter().enumerate() {
        let k = if *v > limit { limit } else { *v };
        for i in 0..n {
            for j in 0..n {
                let x = scale(mul(d.u[q * n + i], conj(d.v[q * n + j])), k);
                out[i * n + j] = add(out[i * n + j], x);
            }
        }
    }
    out
}

/// Singular values and vectors of `S(0)` with a complete set of vectors `u`: a singular value 0 has
/// none of its own, so the vector `v`, else a unit vector, made orthogonal to the others, takes its place.
fn factor(n: usize, s0: &[C64]) -> Option<(Vec<f64>, M, M)> {
    let d = svd(n, s0)?;
    let mut u = d.u;
    let small = |q: usize| d.s[q] <= LOSSLESS;
    let mut done: Vec<usize> = (0..n).filter(|q| !small(*q)).collect();
    for q in (0..n).filter(|q| small(*q)) {
        let own = d.v[q * n..(q + 1) * n].to_vec();
        let units = identity(n);
        for c in std::iter::once(&own[..]).chain(units.chunks_exact(n)) {
            let mut c: Vec<f64> = c.iter().map(|x| x.re).collect();
            for _ in 0..2 {
                for p in &done {
                    let k: f64 = (0..n).map(|i| c[i] * u[p * n + i].re).sum();
                    (0..n).for_each(|i| c[i] -= k * u[p * n + i].re);
                }
            }
            let l = c.iter().map(|x| x * x).sum::<f64>().sqrt();
            // among n unit vectors one keeps at least 1/sqrt(n)
            if l * l * (n as f64) >= 0.5 {
                (0..n).for_each(|i| u[q * n + i] = re(c[i] / l));
                break;
            }
        }
        done.push(q);
    }
    Some((d.s, u, d.v))
}

/// Least squares for `y = -e/x + l x`: the weights of `y` in `e` and in `l`.
fn law(x: &[f64]) -> (Vec<f64>, Vec<f64>) {
    let (mut a, mut c) = (0.0, 0.0);
    for x in x {
        a += 1.0 / (x * x);
        c += x * x;
    }
    let k = x.len() as f64;
    let d = a * c - k * k;
    if x.len() < 2 || !(d > 1e-12 * a * c) {
        return (
            x.iter().map(|x| -1.0 / (x * a)).collect(),
            vec![0.0; x.len()],
        );
    }
    let e = x.iter().map(|x| (k * x - c / x) / d);
    (e.collect(), x.iter().map(|x| (a * x - k / x) / d).collect())
}

/// `K(x) = (j x E^-1 + G)^-1` in the directions `at`.
#[derive(Clone, Debug)]
struct Pole {
    at: Vec<usize>,
    inv: M,
    leak: M,
    /// Its share in all directions (`left` n x k, `right` k x n): the unit vectors of `at` with a small
    /// tilt, which counts because `K(0)` may be large.
    left: M,
    right: M,
}

impl Pole {
    fn value(&self, x: f64) -> Option<M> {
        let m = self.at.len();
        let y = self.inv.iter().zip(&self.leak);
        let y = y.map(|(c, g)| C64::new(g.re, x * c.re)).collect();
        solve(m, y, identity(m))
    }
}

/// The curve.
#[derive(Clone, Debug)]
pub struct Below {
    n: usize,
    f1: f64,
    s0: M,
    /// `S = jt T qt`.
    jt: M,
    qt: M,
    pole: Option<Pole>,
    /// The rest: positions (1 and the first from 2 on, the next one too if that is [`FAR`] away), values
    /// there, value at 0 Hz.
    p: Vec<f64>,
    d: Vec<M>,
    d0: M,
    /// The value at 0 Hz of this entry of the rest is not known.
    free: Vec<bool>,
    limit: f64,
}

impl Below {
    /// `f` > 0 ascending, `s` one matrix after the other. `None`: no such form.
    pub fn new(n: usize, s0: &[f64], f: &[f64], s: &[C64]) -> Option<Below> {
        Below::with(n, s0, f, s, 0.0)
    }

    /// `shift`: `E` is larger by this many deviations.
    fn with(n: usize, s0: &[f64], f: &[f64], s: &[C64], shift: f64) -> Option<Below> {
        let m = n * n;
        let f1 = *f.first()?;
        let s0: M = s0.iter().map(|x| re(*x)).collect();
        let s1 = &s[..m];

        // the orientation
        let (p, u, v) = factor(n, &s0)?;
        // rows u_q, v_q: J0 = sum v_q u_q^T, and V^T J0 = U^T
        let turned = matmul(n, &matmul(n, &u, s1), &transpose(n, &v));
        let u1 = symmetric(n, &turned);
        let mut q = vec![ZERO; m];
        let (mut sign, mut lossless) = (Vec::with_capacity(n), Vec::with_capacity(n));
        let is = |q: usize| (p[q] - 1.0).abs() < LOSSLESS;
        for group in [true, false] {
            let at: Vec<usize> = (0..n).filter(|q| is(*q) == group).collect();
            if at.is_empty() {
                continue;
            }
            let k = at.len();
            let (w, e) = eigen(k, &part(n, &u1, &at))?;
            for (a, w) in w.iter().enumerate() {
                let c = sign.len();
                // column c of the rotation in the basis of the singular vectors
                for (b, r) in at.iter().enumerate() {
                    q[r * n + c] = e[a * k + b];
                }
                sign.push(if *w < 0.0 { -1.0 } else { 1.0 });
                lossless.push(group);
            }
        }
        let turn = |a: &[C64]| -> M {
            let mut a = a.to_vec();
            for (r, k) in a.chunks_exact_mut(n).zip(&sign) {
                r.iter_mut().for_each(|x| *x = scale(*x, *k));
            }
            a
        };
        let j = matmul(n, &turn(&transpose(n, &q)), &u);
        let qt = matmul(n, &transpose(n, &q), &v);
        let diag: M = (0..m)
            .map(|i| if i % n == i / n { re(p[i / n]) } else { ZERO })
            .collect();
        let mut t0 = matmul(n, &turn(&transpose(n, &q)), &matmul(n, &diag, &q));
        for i in (0..n).filter(|i| lossless[*i]) {
            for k in 0..n {
                (t0[i * n + k], t0[k * n + i]) = (ZERO, ZERO);
            }
            t0[i * n + i] = re(sign[i]);
        }
        let infinite: Vec<bool> = (0..n).map(|i| lossless[i] && sign[i] < 0.0).collect();
        let known: Vec<usize> = (0..n).filter(|i| !infinite[*i]).collect();
        let mut x0 = vec![ZERO; m];
        put(
            n,
            &mut x0,
            &known,
            &half(known.len(), &part(n, &t0, &known))?,
        );

        // X at the points
        let right = transpose(n, &qt);
        let inside = f.partition_point(|v| *v <= WINDOW * f1 / NEARLY);
        let most = (1024 / m).max(16);
        let step = inside.div_ceil(most).max(1);
        let (mut xs, mut x) = (Vec::new(), Vec::<M>::new());
        for (k, v) in f.iter().enumerate().step_by(step) {
            if k >= inside && xs.len() >= 3 {
                break;
            }
            let Some(y) = half(
                n,
                &matmul(n, &matmul(n, &j, &s[k * m..(k + 1) * m]), &right),
            ) else {
                break;
            };
            if k > 0 && !y.iter().all(|y| abs(*y) <= BIG) {
                break;
            }
            xs.push(v / f1);
            x.push(y);
        }
        if x.is_empty() {
            return None;
        }
        let second = xs.iter().position(|x| *x >= 2.0 * NEARLY);
        // the even part at 0 Hz
        let zero = |y: &[M]| -> M {
            let a = &y[0];
            match second {
                None => a.iter().map(|a| re(a.re)).collect(),
                Some(k) => (a.iter().zip(&y[k]))
                    .map(|(a, b)| re(a.re - (b.re - a.re) / (xs[k] * xs[k] - 1.0)))
                    .collect(),
            }
        };
        let near = f.len().min(64);
        let noise = noise_level(&f[..near], &s[..near * m]);
        let (we, wl) = law(&xs);
        let length = we.iter().map(|w| w * w).sum::<f64>().sqrt();
        // E and its deviation
        let fit = |k: usize, y: &[M]| -> (M, f64) {
            let mut e = vec![ZERO; k * k];
            let mut worst = 0.0;
            for i in 0..k * k {
                let (mut a, mut b) = (0.0, 0.0);
                for ((y, we), wl) in y.iter().zip(&we).zip(&wl) {
                    a += we * y[i].im;
                    b += wl * y[i].im;
                }
                let r = y.iter().zip(&xs).map(|(y, x)| y[i].im + a / x - b * x);
                worst = larger(worst, r.map(|r| r * r).sum());
                e[i] = re(a);
            }
            let free = xs.len().saturating_sub(2);
            let rest = if free > 0 {
                (worst / free as f64).sqrt()
            } else {
                0.0
            };
            (symmetric(k, &e), length * larger(1.5 * noise, rest))
        };
        let (e, deviation) = fit(n, &x);
        let rest = zero(&x);
        let least = larger(3.0 * deviation, 1e-6);
        let mut at = Vec::new();
        for i in 0..n {
            let k = i * n + i;
            let rise = x0[k].re - rest[k].re;
            if infinite[i] || (e[k].re > least && rise > RISE) || (sign[i] < 0.0 && rise > TURNED) {
                at.push(i);
            }
        }

        let mut free = vec![false; m];
        for &i in &at {
            for k in 0..n {
                let both = at.contains(&k) && (infinite[i] || infinite[k]);
                if both || (infinite[i] && !at.contains(&k)) {
                    (free[i * n + k], free[k * n + i]) = (true, true);
                }
            }
        }
        let mut d0 = x0.clone();
        let mut pole = None;
        if !at.is_empty() {
            let k = at.len();
            let own: Vec<M> = x.iter().map(|x| part(n, x, &at)).collect();
            let want = part(n, &x0, &at);
            let tied: Vec<usize> = (0..k).filter(|i| !infinite[at[*i]]).collect();
            let mut bent: Vec<M> = vec![vec![ZERO; k * k]; x.len()];
            let mut leak = vec![ZERO; k * k];
            let mut ohm = Vec::new();
            for _ in 0..30 {
                let less = |a: &[M], b: &[M]| -> Vec<M> {
                    let one =
                        |(a, b): (&M, &M)| a.iter().zip(b).map(|(a, b)| sub(*a, *b)).collect();
                    a.iter().zip(b).map(one).collect()
                };
                let (e, deviation) = fit(k, &less(&own, &bent));
                let (w, v) = eigen(k, &e)?;
                let w: Vec<f64> = (w.iter())
                    .map(|w| larger(w + shift * deviation, LEAST_E))
                    .collect();
                let e = compose(k, w.iter().copied(), &v);
                let inv = compose(k, w.iter().map(|w| 1.0 / w), &v);
                let unit = |a: usize, b: usize| if at[a] == b { ONE } else { ZERO };
                pole = Some(Pole {
                    left: (0..n * k).map(|i| unit(i % k, i / k)).collect(),
                    right: (0..k * n).map(|i| unit(i / n, i % n)).collect(),
                    at: at.clone(),
                    inv,
                    leak: leak.clone(),
                });
                if tied.is_empty() {
                    break;
                }
                let values = |p: &Option<Pole>| -> Option<Vec<M>> {
                    xs.iter().map(|x| p.as_ref()?.value(*x)).collect()
                };
                let r = zero(&less(&own, &values(&pole)?));
                let t = tied.len();
                let miss: M = want.iter().zip(&r).map(|(a, b)| sub(*a, *b)).collect();
                let (w, v) = eigen(t, &symmetric(t, &part(k, &miss, &tied)))?;
                let w: Vec<f64> = w.iter().map(|w| larger(*w, LEAST_R)).collect();
                put(
                    k,
                    &mut leak,
                    &tied,
                    &compose(t, w.iter().map(|w| 1.0 / w), &v),
                );
                ohm = compose(t, w.iter().copied(), &v);
                if let Some(p) = &mut pole {
                    p.leak.clone_from(&leak);
                }
                let new: Vec<M> = (values(&pole)?.iter().zip(&xs))
                    .map(|(y, x)| {
                        let bend = |(y, e): (&C64, &C64)| C64::new(y.re, y.im + e.re / x);
                        y.iter().zip(&e).map(bend).collect()
                    })
                    .collect();
                let moved = new.iter().zip(&bent).map(|(a, b)| distance(a, b));
                let moved = moved.fold(0.0, larger);
                bent = new;
                if moved < 1e-13 {
                    break;
                }
            }
            let t: Vec<usize> = tied.iter().map(|i| at[*i]).collect();
            if let Some(p) = pole.as_mut().filter(|_| !t.is_empty()) {
                let r = part(n, &x0, &t);
                let r: M = r.iter().zip(&ohm).map(|(a, b)| sub(*a, *b)).collect();
                put(n, &mut d0, &t, &r);
                // K(0) times the tilt is what the other entries rise by towards 0 Hz
                let others: Vec<usize> = (0..n).filter(|i| !at.contains(i)).collect();
                for &o in &others {
                    for (a, i) in tied.iter().enumerate() {
                        let (mut l, mut r) = (0.0, 0.0);
                        for (b, c) in t.iter().enumerate() {
                            let g = p.leak[i * k + tied[b]].re;
                            l += (x0[o * n + c].re - rest[o * n + c].re) * g;
                            r += g * (x0[c * n + o].re - rest[c * n + o].re);
                        }
                        (p.left[o * k + i], p.right[i * n + o]) = (re(l), re(r));
                        d0[o * n + t[a]] = rest[o * n + t[a]];
                        d0[t[a] * n + o] = rest[t[a] * n + o];
                    }
                }
                for &o in &others {
                    for &q in &others {
                        let y = t.iter().zip(&tied);
                        let y = y.map(|(c, i)| {
                            (x0[o * n + c].re - rest[o * n + c].re) * p.right[i * n + q].re
                        });
                        d0[o * n + q].re -= y.sum::<f64>();
                    }
                }
            }
        }
        let mut c = Below {
            n,
            f1,
            jt: transpose(n, &j),
            qt,
            pole,
            p: vec![1.0],
            d: Vec::new(),
            d0,
            free,
            limit: 1.0,
            s0,
        };
        let third = second.filter(|k| xs[*k] > FAR);
        let third = third.and_then(|k| xs.iter().position(|x| *x >= 1.5 * xs[k]));
        let more = || second.into_iter().chain(third);
        c.p.extend(more().map(|k| xs[k]));
        for k in std::iter::once(0).chain(more()) {
            let mut d = x[k].clone();
            c.less_pole(xs[k], &mut d, -1.0)?;
            c.d.push(d);
        }
        // `p` = the singular values of S(0)
        let first = crate::dense::largest_singular_value(n, s1);
        c.limit = p.iter().copied().chain([first]).fold(c.limit, larger);
        Some(c)
    }

    /// Adds `sign` times the pole.
    fn less_pole(&self, x: f64, d: &mut [C64], sign: f64) -> Option<()> {
        if let Some(p) = &self.pole {
            let (n, k) = (self.n, p.at.len());
            let y = product(k, k, n, &p.value(x)?, &p.right);
            for (d, y) in d.iter_mut().zip(product(n, k, n, &p.left, &y)) {
                *d = add(*d, scale(y, sign));
            }
        }
        Some(())
    }

    /// Whether S has a pole near 0 Hz: a capacitor, or an inductor that is open at the first point.
    pub fn has_pole(&self) -> bool {
        self.pole.is_some()
    }

    /// Whether the curve goes through the point at `f`.
    pub fn meets(&self, f: f64) -> bool {
        self.p.iter().any(|p| (p * self.f1 - f).abs() <= 1e-14 * f)
    }

    /// S at `f` (>= 0, up to the second position).
    pub fn s(&self, f: f64) -> M {
        self.value(f / self.f1).unwrap_or_else(|| self.s0.clone())
    }

    fn value(&self, x: f64) -> Option<M> {
        if !(x > 0.0) {
            return None;
        }
        let y = x * x;
        let q: Vec<f64> = self.p.iter().map(|p| p * p).collect();
        let l = weights(&q, y);
        let mut with0 = vec![0.0];
        with0.extend(&q);
        let l0 = weights(&with0, y);
        // the imaginary part from the second point on, and the way there from the first one
        let far = x > 1.0 && self.p.get(1).is_some_and(|p| *p > FAR);
        let odd = |y: f64| weights(q.get(1..).unwrap_or(&[]), y);
        let (lx, l1) = (odd(y), odd(1.0));
        let mut t = vec![ZERO; self.n * self.n];
        for (e, t) in t.iter_mut().enumerate() {
            if far {
                let im = |l: &[f64; 4], x: f64| -> f64 {
                    let d = self.d[1..].iter().zip(&self.p[1..]).zip(l);
                    d.map(|((d, p), l)| l * (x / p) * d[e].im).sum()
                };
                let left = (self.p[1] - x) / (self.p[1] - 1.0);
                t.re = self.d.iter().zip(&l).map(|(d, l)| l * d[e].re).sum();
                t.im = im(&lx, x) + left * (self.d[0][e].im - im(&l1, 1.0));
                continue;
            }
            for (k, d) in self.d.iter().enumerate() {
                let w = if self.free[e] { l[k] } else { l0[k + 1] };
                t.re += w * d[e].re;
                t.im += l[k] * (x / self.p[k]) * d[e].im;
            }
            if !self.free[e] {
                t.re += l0[0] * self.d0[e].re;
            }
        }
        // so close to 0 Hz that the pole is infinite: the value there
        self.less_pole(x, &mut t, 1.0)?;
        let t = half(self.n, &t)?;
        let s = matmul(self.n, &matmul(self.n, &self.jt, &t), &self.qt);
        Some(cut(self.n, s, self.limit))
    }
}

/// How far the curve can be off at frequencies from `lo` to the first point `f[0]`: the largest change
/// of an entry when it is made otherwise, and the frequency. Where the points do not reach an octave
/// or allow no other curve, the straight line from `S(0)` to the first point is compared.
pub fn doubt(n: usize, s0: &[f64], f: &[f64], s: &[C64], lo: f64) -> (f64, f64) {
    let m = n * n;
    let f1 = f[0];
    let line = |v: f64| -> M {
        let t = v / f1;
        (s0.iter().zip(&s[..m]))
            .map(|(a, b)| C64::new(a + t * (b.re - a), t * b.im))
            .collect()
    };
    let own = Below::new(n, s0, f, s);
    let far = f.iter().position(|v| *v >= 2.0 * NEARLY * f1);
    let far = far.and_then(|k| Below::new(n, s0, &f[k..], &s[k * m..]));
    let pole = own.as_ref().is_some_and(|c| c.pole.is_some());
    let other: Vec<Below> = [2.0, -2.0]
        .iter()
        .filter(|_| pole)
        .filter_map(|e| Below::with(n, s0, f, s, *e))
        .collect();
    let first: M = s0.iter().map(|x| re(*x)).collect();
    let scale = own.as_ref().map_or(1.0, |c| c.limit);
    let (mut worst, mut at) = (0.0, f1);
    let mut x = 0.75;
    for _ in 0..40 {
        let v = larger(x * f1, lo);
        if !(v < f1) {
            break;
        }
        let d = match &own {
            None => distance(&first, &s[..m]),
            Some(c) => {
                let a = c.s(v);
                let b = far.as_ref().map_or_else(|| line(v), |c| c.s(v));
                let d = other.iter().map(|c| distance(&a, &c.s(v)));
                d.fold(distance(&a, &b), larger)
            }
        };
        if d > worst {
            (worst, at) = (d, v);
        }
        if x * f1 <= lo {
            break;
        }
        x *= 0.5;
    }
    (worst / scale, at)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dense::{congruence, div, largest_singular_value};

    const TAU: f64 = std::f64::consts::TAU;

    /// S of a nodal admittance matrix, 50 ohm; nodes after the first `n` are inside.
    fn s_of(n: usize, nodes: usize, y: &[C64]) -> M {
        // b = 2 V / (a) - 1 with every port fed through 50 ohm
        let mut a = y.to_vec();
        for i in 0..n {
            a[i * nodes + i].re += 0.02;
        }
        let v = solve(nodes, a, identity(nodes)).unwrap();
        (0..n * n)
            .map(|k| {
                let x = scale(v[k / n * nodes + k % n], 0.04);
                if k / n == k % n { sub(x, ONE) } else { x }
            })
            .collect()
    }

    /// A network of branches `(a, b, R, L, C)`: R + j w L + 1 / (j w C); C = 0: none; node 99: ground.
    struct Net {
        n: usize,
        nodes: usize,
        parts: Vec<(usize, usize, f64, f64, f64)>,
    }

    impl Net {
        fn s(&self, f: f64) -> M {
            let mut y = vec![ZERO; self.nodes * self.nodes];
            for &(a, b, r, l, c) in &self.parts {
                let g = if c > 0.0 && f == 0.0 {
                    ZERO
                } else {
                    let x = TAU * f * l - if c > 0.0 { 1.0 / (TAU * f * c) } else { 0.0 };
                    div(ONE, C64::new(r, x))
                };
                for (i, k) in [(a, b), (b, a)] {
                    if i < self.nodes {
                        y[i * self.nodes + i] = add(y[i * self.nodes + i], g);
                        if k < self.nodes {
                            y[i * self.nodes + k] = sub(y[i * self.nodes + k], g);
                        }
                    }
                }
            }
            s_of(self.n, self.nodes, &y)
        }
        fn curve(&self, f: &[f64], noise: f64) -> (Vec<f64>, M, Below) {
            let s0: Vec<f64> = self.s(0.0).iter().map(|x| x.re).collect();
            // a fixed sequence, uniform, deviation 1
            let mut seed = 1_u64;
            let mut next = || {
                seed = seed
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                ((seed >> 33) as f64 / (1_u64 << 31) as f64 - 0.5) * 12_f64.sqrt() * noise
            };
            let s = f.iter().flat_map(|f| self.s(*f));
            let s: M = s.map(|x| C64::new(x.re + next(), x.im + next())).collect();
            let b = Below::new(self.n, &s0, f, &s).unwrap();
            (s0, s, b)
        }
        fn error(&self, b: &Below, f1: f64) -> f64 {
            let x = (0..60).map(|k| f1 * fs_libm::exp(-0.25 * k as f64 - 0.01));
            x.map(|f| distance(&b.s(f), &self.s(f))).fold(0.0, larger)
        }
    }

    const G: usize = 99;
    fn two(parts: &[(usize, usize, f64, f64, f64)]) -> Net {
        let most = parts.iter().flat_map(|p| [p.0, p.1]).filter(|k| *k != G);
        Net {
            n: 2,
            nodes: most.max().unwrap().max(1) + 1,
            parts: parts.to_vec(),
        }
    }
    fn grids(f1: f64) -> [Vec<f64>; 2] {
        [
            (1..=60).map(|k| f1 * k as f64).collect(),
            (0..60)
                .map(|k| f1 * fs_libm::exp(0.115 * k as f64))
                .collect(),
        ]
    }

    #[test]
    fn single_parts_are_exact() {
        for f1 in [1e4, 1e5, 1e6, 1e7] {
            for f in grids(f1) {
                let mut nets = Vec::new();
                for c in [1e-9, 1e-8, 1e-7, 1e-6, 1e-5] {
                    nets.push(two(&[(0, 1, 1e-3, 0.0, c)]));
                    nets.push(two(&[(0, 1, 0.01, 0.4e-9, c)]));
                    nets.push(two(&[(0, 1, 1e-3, 0.0, 0.0), (0, G, 0.01, 0.4e-9, c)]));
                    nets.push(Net {
                        n: 1,
                        nodes: 1,
                        parts: vec![(0, G, 0.02, 0.0, c)],
                    });
                }
                for l in [1e-9, 1e-7, 1e-5, 1e-3] {
                    nets.push(two(&[(0, 1, 0.05, l, 0.0)]));
                    nets.push(two(&[(0, 1, 1e-3, 0.0, 0.0), (0, G, 0.05, l, 0.0)]));
                }
                nets.push(two(&[(0, 1, 1e-3, 0.0, 0.0)]));
                nets.push(two(&[(0, 1, 100.0, 0.0, 0.0), (0, 1, 0.01, 0.4e-9, 1e-6)]));
                for (k, n) in nets.iter().enumerate() {
                    let (.., b) = n.curve(&f, 0.0);
                    let e = n.error(&b, f1);
                    assert!(e < 1e-5, "{k} from {f1}: {e:e}");
                }
            }
        }
    }

    #[test]
    fn more_ports_and_both_modes() {
        // a pair with a blocking capacitor in each line and coupling; a rail with two capacitors
        let pair = Net {
            n: 4,
            nodes: 4,
            parts: vec![
                (0, 2, 0.02, 0.5e-9, 1e-7),
                (1, 3, 0.02, 0.5e-9, 1e-7),
                (0, 1, 1e-3, 0.0, 1e-12),
                (2, 3, 1e-3, 0.0, 1e-12),
            ],
        };
        let rail = Net {
            n: 3,
            nodes: 4,
            parts: vec![
                (0, 3, 0.01, 0.0, 0.0),
                (3, 1, 0.01, 1e-9, 0.0),
                (3, 2, 0.02, 0.0, 0.0),
                (1, G, 0.005, 0.0, 1e-6),
                (2, G, 0.02, 0.0, 1e-7),
                (0, G, 1e3, 0.0, 0.0),
            ],
        };
        for f1 in [1e4, 1e5, 1e6] {
            for f in grids(f1) {
                for (n, most) in [(&pair, 1e-6), (&rail, 1e-3)] {
                    let (.., b) = n.curve(&f, 0.0);
                    let e = n.error(&b, f1);
                    assert!(e < most, "{} ports from {f1}: {e:e}", n.n);
                    let (.., b) = n.curve(&f, 1e-5);
                    let e = n.error(&b, f1);
                    assert!(e < 5e-3, "{} ports from {f1}, noise: {e:e}", n.n);
                }
            }
        }
    }

    #[test]
    fn lossless_stays_lossless_and_passive_stays_passive() {
        for f1 in [1e4, 1e6] {
            for f in grids(f1) {
                for (r, c) in [(0.0, 1e-7), (3.0, 1e-7), (0.0, 1e-5)] {
                    let n = two(&[(0, 1, r, 1e-9, c), (0, G, r, 1e-3, 1e-9)]);
                    for noise in [0.0, 1e-4] {
                        let (s0, s, b) = n.curve(&f, noise);
                        let ends: M = s0.iter().map(|x| re(*x)).collect();
                        let top = |s: &[C64]| largest_singular_value(2, s);
                        let ends = larger(1.0, larger(top(&s[..4]), top(&ends)));
                        for k in 0..60 {
                            let v = b.s(f1 * fs_libm::exp(-0.25 * k as f64));
                            assert!(largest_singular_value(2, &v) <= ends + 1e-12);
                            if r == 0.0 && noise == 0.0 {
                                // 1 - S S^H, the thermal noise
                                let p = congruence(2, &v, &identity(2));
                                let d = distance(&p, &identity(2));
                                assert!(d < 1e-11, "{d:e}");
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn meets_the_ends_and_the_second_point() {
        let n = two(&[(0, 1, 0.5, 1e-9, 1e-8), (1, G, 30.0, 0.0, 0.0)]);
        for f in grids(1e6) {
            let (s0, s, b) = n.curve(&f, 1e-4);
            assert!(distance(&b.s(f[0]), &s[..4]) < 1e-11);
            let first: M = s0.iter().map(|x| re(*x)).collect();
            assert!(distance(&b.s(1e-3), &first) < 1e-6);
            assert_eq!(b.s(0.0), first);
            assert_eq!(b.meets(f[1]), f[1] >= 2e6);
            if b.meets(f[1]) {
                assert!(distance(&b.s(f[1]), &s[4..8]) < 1e-11);
            }
        }
    }

    #[test]
    fn doubt_sees_what_the_points_do_not_fix() {
        let f = &grids(1e6)[0];
        // 1 uF, noise 1e-6: certain; 10 uF with noise 1e-3: C is lost
        for (c, noise, sure) in [(1e-6, 1e-6, true), (1e-5, 1e-3, false)] {
            let n = two(&[(0, 1, 0.01, 0.4e-9, c)]);
            let (s0, s, b) = n.curve(f, noise);
            let (d, at) = doubt(2, &s0, f, &s, 1.0);
            assert_eq!(d < 0.02, sure, "{d:e} at {at}");
            assert!(d >= 0.5 * n.error(&b, 1e6), "{d:e}");
            // nothing is asked that far down: only the range counts
            assert!(doubt(2, &s0, f, &s, 0.9e6).0 < 0.02);
        }
        // a resonance below the first point: 1 uF in series, 10 uH to ground
        let n = two(&[(0, 1, 0.1, 0.0, 1e-6), (0, G, 0.1, 1e-5, 0.0)]);
        let (s0, s, b) = n.curve(f, 0.0);
        let (d, _) = doubt(2, &s0, f, &s, 1.0);
        let e = n.error(&b, 1e6);
        assert!(e < 0.02 || d > 0.02, "error {e:e}, doubt {d:e}");
        // S(0) that is wrong: a short for a capacitor
        let n = two(&[(0, 1, 0.01, 0.4e-9, 1e-7)]);
        let (_, s, _) = n.curve(f, 0.0);
        assert!(doubt(2, &[0.0, 1.0, 1.0, 0.0], f, &s, 1.0).0 > 0.001);
    }
}

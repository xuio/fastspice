//! Passivity of a rational model without eigenvalues: `sigma_max(S(j w)) < 1` for all `w`, shown
//! interval by interval.
//!
//! The eigenvalue test of [`crate::passive`] costs `(order x ports)^3`. Here every step costs `ports^3`,
//! and the steps run side by side. On an interval of length `h` with the ends `a`, `b`
//!
//! ```text
//! S(x) = chord(x) + E(x),   |E(x)| <= h^2/8 max |S''|
//! ```
//!
//! and the largest singular value is a norm, so on the chord it is at most the larger one of the ends:
//!
//! ```text
//! sigma(x) <= max(sigma(a), sigma(b)) + h^2/8 max |S''|
//! ```
//!
//! If that is below 1 the interval is done, else it is cut. `|S''|` comes from the poles: three terms of
//! the Taylor series about the middle, the rest as a geometric series over the distances of the poles.
//! Above twice the largest pole the variable is `u = 1/w`; `S` is a sum of simple poles in it too, and
//! `u = 0` is infinite frequency. So the whole axis is covered by two finite pieces.
//!
//! Near 1 this alone would take steps far below the period of a delay: `S = exp(-j w T)` has `|S''| = T^2`,
//! although its singular values are constant. So the same is done with `G = S^H S`, where the turning drops
//! out: `sigma^2(x) <= max(sigma^2(a), sigma^2(b)) + h^2/8 max |G''|`. `G''` over the interval comes from the
//! products of the first six Taylor matrices of `S` about the middle and a bound of the rest.
//!
//! That a norm of a chord is at most that of an end is its convexity; the error of a chord is the
//! interpolation error of Newton's formula (any textbook of numerical analysis).

use crate::C64;
use crate::dense::{abs, add, div, mul, scale, sub};
use crate::linalg::{axpy, dot, each};
use crate::rational::Rational;
use crate::work;

/// What the search found.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Proof {
    /// Nothing is left open: `sigma < 1` everywhere.
    pub proven: bool,
    /// Angular frequencies with `sigma` above 1, or so close to it that nothing is left to show
    /// (`f64::INFINITY` = the constant term).
    pub bad: Vec<f64>,
}

/// Distances from 1 that are looked for, largest first; after a hit three times as much is tried.
const SLACK: [f64; 10] = [1e-1, 1e-2, 1e-3, 1e-4, 1e-5, 1e-6, 1e-7, 1e-8, 1e-9, 1e-10];
/// An interval is cut into at most this many parts at once.
const MOST_PARTS: usize = 8;
/// Intervals below this part of their place, or of the smallest pole next to 0, are not cut any more.
const NARROW: f64 = 1e-13;
/// Terms of the Taylor series that are taken as matrices.
const TERMS: usize = 6;
const ZERO: C64 = C64::new(0.0, 0.0);

/// S as a sum of simple poles in the variable `x` of a piece: `sum k R / (x - z)`, apart from a constant.
struct Sum {
    p: usize,
    poles: Vec<Pole>,
}

struct Pole {
    /// Position of the pole and of its conjugate partner (`pair`).
    z: [C64; 2],
    /// Factor on the residue `R` and on `conj R`.
    k: [C64; 2],
    pair: bool,
    /// The residue, column by column.
    re: Vec<f64>,
    im: Vec<f64>,
    norm: f64,
}

/// An upper bound of the largest singular value: the smaller one of the Frobenius norm and of the root of
/// the largest row sum times the largest column sum.
fn bound(p: usize, re: &[f64], im: &[f64]) -> f64 {
    let mut squares = 0.0;
    let mut row = vec![0.0; p];
    let mut col = vec![0.0; p];
    for (i, (re, im)) in re.chunks(p).zip(im.chunks(p)).enumerate() {
        for j in 0..p {
            let q = re[j] * re[j] + im[j] * im[j];
            let a = q.sqrt();
            squares += q;
            row[i] += a;
            col[j] += a;
        }
    }
    let top = |v: &[f64]| v.iter().fold(0.0, |a: f64, b| if *b > a { *b } else { a });
    let (f, s) = (squares.sqrt(), (top(&row) * top(&col)).sqrt());
    // written so that NaN stays
    if s < f { s } else { f }
}

/// `x^n` by multiplications: the same bits everywhere.
fn power(x: f64, n: usize) -> f64 {
    (0..n).fold(1.0, |a, _| a * x)
}

impl Sum {
    /// The model in `w`, or in `u = 1/w`:
    /// `R/(j w - q) = -j R/(w + j q)`, and with `u` apart from a constant `-j R/q^2 / (u - j/q)`.
    fn new(r: &Rational, p: usize, inverse: bool) -> Sum {
        let pp = p * p;
        let j = C64::new(0.0, 1.0);
        let place = |q: C64| {
            if inverse {
                div(j, q)
            } else {
                mul(scale(j, -1.0), q)
            }
        };
        let factor = |q: C64| {
            let k = scale(j, -1.0);
            if inverse { div(k, mul(q, q)) } else { k }
        };
        let residues = r.residues();
        let poles = r.poles.iter().zip(residues.chunks(pp)).map(|(q, m)| {
            let c = C64::new(q.re, -q.im);
            let turned = |k: usize| m[k % p * p + k / p];
            let re: Vec<f64> = (0..pp).map(|k| turned(k).re).collect();
            let im: Vec<f64> = (0..pp).map(|k| turned(k).im).collect();
            Pole {
                z: [place(*q), place(c)],
                k: [factor(*q), factor(c)],
                pair: q.im != 0.0,
                norm: bound(p, &re, &im),
                re,
                im,
            }
        });
        Sum {
            p,
            poles: poles.collect(),
        }
    }

    /// An upper bound of `|S''|` from `m - r` to `m + r`; infinite where a pole is nearer than `2 r`.
    fn curvature(&self, m: f64, r: f64) -> f64 {
        let mut s = 0.0;
        for q in &self.poles {
            for (z, f) in q.z.iter().zip(&q.k).take(1 + usize::from(q.pair)) {
                let d = abs(sub(C64::new(m, 0.0), *z));
                let x = r / d;
                if !(x <= 0.5) {
                    return f64::INFINITY;
                }
                // sum of i (i - 1) x^(i - 2) from i = 2 on
                let y = 1.0 - x;
                let sum = 2.0 / y + 4.0 * x / (y * y) + 2.0 * x * x / (y * y * y);
                s += abs(*f) * q.norm / (d * d * d) * sum;
            }
        }
        s
    }

    /// An upper bound of `|G''|`, `G = S^H S`, from `m - r` to `m + r` (no pole nearer than `2 r`).
    /// `at` = the columns of `S(m)`, see [`columns`].
    ///
    /// `S(m + x) = P(x) + T(x)`, `P` = the first [`TERMS`] terms. In `P^H P` the matrices of the powers below
    /// `TERMS` are added up before their norm is taken; the higher powers and everything with `T` by norms.
    fn turning_free(&self, m: f64, r: f64, at: &[f64]) -> f64 {
        let p = self.p;
        let pp = p * p;
        // the columns of the Taylor matrices one after the other
        let mut re = vec![vec![0.0; pp]; TERMS];
        let mut im = vec![vec![0.0; pp]; TERMS];
        for (j, c) in at.chunks(2 * p).enumerate() {
            re[0][j * p..][..p].copy_from_slice(&c[..p]);
            im[0][j * p..][..p].copy_from_slice(&c[p..]);
        }
        // |T|, |T'|, |T''|, and the sizes of the terms of S' and S''
        let mut t = [0.0; 3];
        let mut terms = [0.0; 2];
        for q in &self.poles {
            let mut f = [[ZERO; 2]; TERMS];
            for i in 0..1 + usize::from(q.pair) {
                let d = sub(C64::new(m, 0.0), q.z[i]);
                // 1 / (d + x) = sum of (-1)^k x^k / d^(k + 1)
                let v = div(C64::new(-1.0, 0.0), d);
                let mut now = mul(scale(q.k[i], -1.0), v);
                for f in &mut f {
                    f[i] = now;
                    now = mul(now, v);
                }
                let a = 1.0 / abs(d);
                let x = r * a;
                let y = 1.0 - x;
                let size = abs(q.k[i]) * q.norm * a;
                let low = power(x, TERMS - 2);
                let k = TERMS as f64;
                t[0] += size * low * x * x / y;
                t[1] += size * a * low * (k * x / y + x * x / (y * y));
                t[2] += size
                    * (a * a)
                    * low
                    * (k * (k - 1.0) / y + 2.0 * k * x / (y * y) + 2.0 * x * x / (y * y * y));
                terms[0] += size * a;
                terms[1] += size * a * a;
            }
            for ((f, re), im) in f.iter().zip(&mut re).zip(&mut im).skip(1) {
                // R a + conj(R) b = Re R (a + b) + j Im R (a - b)
                let (s, d) = (add(f[0], f[1]), sub(f[0], f[1]));
                axpy(s.re, &q.re, re);
                axpy(s.im, &q.re, im);
                if q.pair {
                    axpy(-d.im, &q.im, re);
                    axpy(d.re, &q.im, im);
                }
            }
        }
        let size: Vec<f64> = (0..TERMS).map(|n| bound(p, &re[n], &im[n])).collect();
        let mut sum = 0.0;
        let (mut gr, mut gi) = (vec![0.0; pp], vec![0.0; pp]);
        for k in 2..2 * TERMS - 1 {
            let weight = (k * (k - 1)) as f64 * power(r, k - 2);
            if k >= TERMS {
                let pairs = (k + 1 - TERMS..TERMS).map(|i| size[i] * size[k - i]);
                sum += weight * pairs.sum::<f64>();
                continue;
            }
            gr.fill(0.0);
            gi.fill(0.0);
            for a in 0..=k / 2 {
                let b = k - a;
                for i in 0..p {
                    let (ar, ai) = (&re[a][i * p..][..p], &im[a][i * p..][..p]);
                    for j in 0..p {
                        let (br, bi) = (&re[b][j * p..][..p], &im[b][j * p..][..p]);
                        let x = dot(ar, br) + dot(ai, bi);
                        let y = dot(ar, bi) - dot(ai, br);
                        gr[i * p + j] += x;
                        gi[i * p + j] += y;
                        if a != b {
                            gr[j * p + i] += x;
                            gi[j * p + i] -= y;
                        }
                    }
                }
            }
            sum += weight * bound(p, &gr, &gi);
        }
        // P, P', P'' on the interval
        let of = |d: usize| -> f64 {
            let term = |k: usize| {
                let f = (0..d).fold(1.0, |f, i| f * (k - i) as f64);
                f * power(r, k - d) * size[k]
            };
            (d..TERMS).map(term).sum()
        };
        let mixed = of(2) * t[0] + 2.0 * of(1) * t[1] + of(0) * t[2];
        // the sums above are rounded
        let error = (2 * self.poles.len() + 10) as f64 * f64::EPSILON;
        let rounding = 4.0 * error * (size[0] * terms[1] + size[1] * terms[0]);
        sum + 2.0 * (mixed + t[0] * t[2] + t[1] * t[1]) + rounding
    }
}

/// `S` at one place, `[re, im]` of every column, and a bound of its rounding error: the terms of a model
/// can be 1e5 times larger than their sum. `norms` = Frobenius norms of the coefficients.
fn columns(r: &Rational, p: usize, norms: &[f64], w: f64) -> (Vec<f64>, f64) {
    let pp = p * p;
    let (mut re, mut im) = (r.d.clone(), vec![0.0; pp]);
    let mut error = (norms.len() + 8) as f64;
    if w.is_finite() {
        let mut phi = Vec::new();
        crate::rational::basis(w, &r.poles, &mut phi);
        for (phi, c) in phi.iter().zip(r.coef.chunks(pp)) {
            axpy(phi.re, c, &mut re);
            axpy(phi.im, c, &mut im);
        }
        // one rounding for every addition a term is in, a few for the term itself
        for (k, (phi, norm)) in phi.iter().zip(norms).enumerate() {
            error += (norms.len() - k + 8) as f64 * abs(*phi) * norm;
        }
    }
    error *= 0.5 * f64::EPSILON;
    let mut v = vec![0.0; 2 * pp];
    for i in 0..p {
        for j in 0..p {
            v[2 * p * j + i] = re[i * p + j];
            v[2 * p * j + p + i] = im[i * p + j];
        }
    }
    (v, error)
}

/// How far the largest singular value of `S(j w)` is below 1, a lower bound; 0 = above 1 or too close.
fn slack(r: &Rational, p: usize, norms: &[f64], w: f64) -> f64 {
    let (s, error) = columns(r, p, norms, w);
    let col = |j: usize| &s[2 * p * j..2 * p * (j + 1)];
    // the lower triangle of S^H S
    let (mut gr, mut gi) = (vec![0.0; p * p], vec![0.0; p * p]);
    let mut turned = vec![0.0; 2 * p];
    for j in 0..p {
        // conj(a) b = [re a, im a] . [re b, im b] + j [re a, im a] . [im b, -re b]
        let (re, im) = col(j).split_at(p);
        turned[..p].copy_from_slice(im);
        for (t, v) in turned[p..].iter_mut().zip(re) {
            *t = -v;
        }
        for i in j..p {
            gr[i * p + j] = dot(col(i), col(j));
            gi[i * p + j] = dot(col(i), &turned);
        }
    }
    let (mut lr, mut li) = (vec![0.0; p * p], vec![0.0; p * p]);
    // level^2 - S^H S is positive definite: the factorization exists
    let mut below = |level: f64| -> bool {
        for i in 0..p {
            for j in 0..=i {
                let a = i * p..i * p + j;
                let b = j * p..j * p + j;
                let re = dot(&lr[a.clone()], &lr[b.clone()]) + dot(&li[a.clone()], &li[b.clone()]);
                let v = -gr[i * p + j] - re;
                if i == j {
                    let v = level * level + v;
                    if !(v > 0.0) {
                        return false;
                    }
                    // the diagonal holds the reciprocal
                    lr[i * p + i] = 1.0 / v.sqrt();
                } else {
                    let im = dot(&li[a.clone()], &lr[b.clone()]) - dot(&lr[a], &li[b]);
                    let k = lr[j * p + j];
                    lr[i * p + j] = v * k;
                    li[i * p + j] = (-gi[i * p + j] - im) * k;
                }
            }
        }
        true
    };
    for s in SLACK {
        if below(1.0 - s) {
            let s = if below(1.0 - 3.0 * s) { 3.0 * s } else { s };
            return if s > 1.25 * error { s - error } else { 0.0 };
        }
    }
    0.0
}

/// The largest bound of the rounding error of `S` at the places `w`.
pub(crate) fn rounding(r: &Rational, p: usize, w: &[f64]) -> f64 {
    let norm = |c: &[f64]| dot(c, c).sqrt();
    let norms: Vec<f64> = r.coef.chunks(p * p).map(norm).collect();
    let error = w.iter().map(|w| columns(r, p, &norms, *w).1);
    error.fold(0.0, |a, b| if b > a { b } else { a })
}

/// One of the two pieces of the axis.
#[derive(Clone, Copy)]
struct Part {
    inverse: bool,
    /// The ends, and what [`slack`] says there.
    a: (f64, f64),
    b: (f64, f64),
}

/// Looks at the whole axis. At most about `most` places; more than that proves nothing.
pub(crate) fn prove(r: &Rational, p: usize, most: usize) -> Proof {
    let (mut low, mut top) = (f64::INFINITY, 0.0);
    for q in &r.poles {
        let a = abs(*q);
        low = if a < low { a } else { low };
        top = if a > top { a } else { top };
    }
    let n = r.order();
    let flops = (p * p * (8 * n + 30 * p)) as f64;
    let norm = |c: &[f64]| dot(c, c).sqrt();
    let norms: Vec<f64> = r.coef.chunks(p * p).map(norm).collect();
    // places are kept in the variable of their piece
    let at = |inverse: bool, x: f64| match inverse {
        true if x == 0.0 => f64::INFINITY,
        true => 1.0 / x,
        false => x,
    };
    let mut bad: Vec<f64> = Vec::new();
    let end = 2.0 * top;
    let sums = [Sum::new(r, p, false), Sum::new(r, p, true)];
    let mut first: Vec<(bool, Vec<f64>)> = Vec::new();
    if top > 0.0 {
        let mut x: Vec<f64> = r.poles.iter().map(|q| q.im).collect();
        x.extend([0.0, end]);
        first.push((false, x));
        first.push((true, vec![0.0, 1.0 / end]));
    } else {
        first.push((true, vec![0.0]));
    }
    let mut open: Vec<Part> = Vec::new();
    let mut count = 0;
    // the size of the smallest pole in each variable: nothing is narrower than that next to 0
    let least = [low, 1.0 / top];
    for (inverse, mut x) in first {
        x.sort_by(f64::total_cmp);
        x.dedup();
        let s = each(x.len(), x.len() as f64 * flops, |k| {
            slack(r, p, &norms, at(inverse, x[k]))
        });
        count += x.len();
        let of = |k: usize| (x[k], s[k]);
        bad.extend(
            (0..x.len())
                .filter(|k| s[*k] == 0.0)
                .map(|k| at(inverse, x[k])),
        );
        let next = (1..x.len()).map(|k| Part {
            inverse,
            a: of(k - 1),
            b: of(k),
        });
        open.extend(next);
    }
    let mut complete = true;
    while !open.is_empty() {
        if count > most {
            complete = false;
            break;
        }
        // into how many parts every interval has to be cut, 1 = done
        let cuts = each(open.len(), open.len() as f64 * flops, |k| {
            let q = &open[k];
            let (a, b) = (q.a, q.b);
            let room = if a.1 < b.1 { a.1 } else { b.1 };
            // next to a bad place: the correction comes first
            if room == 0.0 {
                return 1;
            }
            let h = b.0 - a.0;
            let sum = &sums[usize::from(q.inverse)];
            let (m, half) = (0.5 * (a.0 + b.0), 0.5 * h);
            let need = |c: f64| (c * h * h / (8.0 * room)).sqrt();
            let far = sum.curvature(m, half);
            if need(far) < 0.999 {
                return 1;
            }
            if !far.is_finite() {
                return 2;
            }
            // sigma^2 <= (1 - room)^2 at the ends
            let (s, _) = columns(r, p, &norms, at(q.inverse, m));
            let far = sum.turning_free(m, half, &s);
            let k = (far * h * h / (8.0 * room * (2.0 - room))).sqrt();
            if k < 0.999 {
                1
            } else if k < MOST_PARTS as f64 {
                (k.ceil() as usize).max(2)
            } else {
                MOST_PARTS
            }
        });
        work::add(open.len() as f64 * flops);
        // the new places
        let mut x: Vec<(usize, f64)> = Vec::new();
        for (k, (q, n)) in open.iter().zip(&cuts).enumerate() {
            let h = (q.b.0 - q.a.0) / *n as f64;
            let near = least[usize::from(q.inverse)];
            let place = if q.b.0 > near { q.b.0 } else { near };
            if *n > 1 && !(h > NARROW * place) {
                complete = false;
                continue;
            }
            x.extend((1..*n).map(|i| (k, q.a.0 + i as f64 * h)));
        }
        let s = each(x.len(), x.len() as f64 * flops, |i| {
            slack(r, p, &norms, at(open[x[i].0].inverse, x[i].1))
        });
        work::add(x.len() as f64 * flops);
        count += x.len();
        let mut next: Vec<Part> = Vec::new();
        for ((k, x), s) in x.into_iter().zip(s) {
            let q = &open[k];
            if s == 0.0 {
                bad.push(at(q.inverse, x));
            }
            // the last part of the same interval ends here
            match next.last_mut() {
                Some(l) if l.inverse == q.inverse && l.b.0 == q.b.0 => l.b = (x, s),
                _ => next.push(Part {
                    inverse: q.inverse,
                    a: q.a,
                    b: (x, s),
                }),
            }
            next.push(Part {
                inverse: q.inverse,
                a: (x, s),
                b: q.b,
            });
        }
        open = next;
    }
    bad.sort_by(f64::total_cmp);
    bad.dedup();
    Proof {
        proven: complete && bad.is_empty(),
        bad,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::passive::{near_crossings, sigma};

    /// A model with `pairs` lightly damped pairs and `p` ports, scaled to the largest singular value `top`
    /// on a fine grid.
    fn model(seed: u64, p: usize, pairs: usize, top: f64, symmetric: bool) -> Rational {
        let mut s = seed;
        let mut u = move || {
            s = s
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (s >> 11) as f64 / (1u64 << 53) as f64 - 0.5
        };
        let pp = p * p;
        let mut poles = vec![C64::new(-0.3, 0.0)];
        for k in 0..pairs {
            let w = 1.0 + 9.0 * (k as f64 + 0.5 + u()) / pairs as f64;
            poles.push(C64::new(-(0.02 + 0.1 * (u() + 0.5)) * w, w));
        }
        let n = 1 + 2 * pairs;
        let mut coef: Vec<f64> = (0..n * pp).map(|_| u()).collect();
        let mut d: Vec<f64> = (0..pp).map(|_| 0.3 * u()).collect();
        if symmetric {
            for m in coef.chunks_mut(pp).chain([&mut d[..]]) {
                for i in 0..p {
                    for j in 0..i {
                        m[i * p + j] = m[j * p + i];
                    }
                }
            }
        }
        let mut r = Rational { poles, coef, d };
        let mut most = crate::passive::sigma_inf(&r);
        for k in 0..20_000 {
            let v = sigma(&r, k as f64 * 1e-3);
            if v > most {
                most = v;
            }
        }
        let k = top / most;
        r.coef.iter_mut().chain(&mut r.d).for_each(|x| *x *= k);
        r
    }

    #[test]
    fn the_same_answer_as_the_eigenvalues() {
        for (seed, p, pairs) in [(1, 1, 3), (2, 2, 6), (3, 3, 10), (4, 5, 8), (5, 8, 12)] {
            for symmetric in [false, true] {
                // the grid misses the true peak by less than 1e-5
                for (top, passive) in [(0.5, true), (0.9999, true), (1.0001, false), (1.3, false)] {
                    let r = model(seed, p, pairs, top, symmetric);
                    let known = near_crossings(&r).expect("eigenvalues");
                    let above = |w: &f64| {
                        sigma(&r, w * (1.0 + 1e-6)) > 1.0 || sigma(&r, w * (1.0 - 1e-6)) > 1.0
                    };
                    assert_eq!(!known.iter().any(above), passive, "{seed} {top}");
                    let q = prove(&r, p, 1_000_000);
                    assert_eq!(q.proven, passive, "{seed} {top}: {q:?}");
                    for w in &q.bad {
                        assert!(sigma(&r, *w) > 1.0 - 1e-9, "{seed} {top}: {w}");
                    }
                    assert_eq!(q.bad.is_empty(), passive);
                }
            }
        }
    }

    #[test]
    fn close_to_one() {
        // a single peak whose top is known: S = k a / (s + a) at 0, k = 1 -+ 1e-7
        for (k, passive) in [(1.0 - 1e-7, true), (1.0 + 1e-7, false)] {
            let r = Rational {
                poles: vec![C64::new(-2.0, 0.0)],
                coef: vec![2.0 * k],
                d: vec![0.0],
            };
            assert_eq!(prove(&r, 1, 10_000).proven, passive);
            // the same as a high pass: the largest value is the constant
            let r = Rational {
                poles: vec![C64::new(-2.0, 0.0)],
                coef: vec![-2.0 * k],
                d: vec![k],
            };
            let q = prove(&r, 1, 10_000);
            assert_eq!(q.proven, passive);
            assert!(passive || q.bad.last() == Some(&f64::INFINITY));
        }
    }

    /// Poles 16 decades apart: a file of a capacitor from 10 MHz on has them.
    #[test]
    fn poles_far_apart() {
        for by in [1.0 - 1e-6, 1.0 + 1e-6] {
            let r = Rational {
                poles: vec![C64::new(-1e-16, 0.0), C64::new(-1.0, 0.0)],
                coef: vec![-1e-16, 0.5 * by],
                d: vec![0.0],
            };
            // 0.5 between the poles; then `by` there
            let mut m = r.clone();
            m.coef[1] = by;
            assert!(prove(&r, 1, 100_000).proven);
            assert_eq!(prove(&m, 1, 100_000).proven, by < 1.0, "{by}");
        }
    }

    #[test]
    fn the_curvature_is_a_bound() {
        let p = 3;
        let r = model(7, p, 6, 0.9, false);
        for inverse in [false, true] {
            let s = Sum::new(&r, p, inverse);
            let place = |x: f64| if inverse { 1.0 / x } else { x };
            let f = |x: f64| r.eval(place(x));
            let gram = |x: f64| -> Vec<C64> {
                let s = f(x);
                let of = |k: usize| {
                    let (i, j) = (k / p, k % p);
                    (0..p).fold(ZERO, |a, l| {
                        add(a, mul(crate::dense::conj(s[l * p + i]), s[l * p + j]))
                    })
                };
                (0..p * p).map(of).collect()
            };
            for (m, d) in [(0.7, 0.02), (3.0, 0.05), (5.5, 0.01), (9.0, 0.03)] {
                let m = if inverse { 1.0 / m } else { m };
                let d = d * m;
                let (all, _) = columns(&r, p, &[], place(m));
                let (far, free) = (s.curvature(m, d), s.turning_free(m, d, &all));
                let second = |f: &dyn Fn(f64) -> Vec<C64>| {
                    let mut top = 0.0;
                    for k in 1..20 {
                        let (x, h) = (m - d + 0.1 * d * f64::from(k), 1e-3 * d);
                        let (a, b, c) = (f(x - h), f(x), f(x + h));
                        let v = (a.iter().zip(&b).zip(&c)).map(|((a, b), c)| {
                            let k = 1.0 / (h * h);
                            let re = (a.re - 2.0 * b.re + c.re) * k;
                            C64::new(re, (a.im - 2.0 * b.im + c.im) * k)
                        });
                        let v: Vec<C64> = v.collect();
                        let v = crate::dense::largest_singular_value(p, &v);
                        if v > top {
                            top = v;
                        }
                    }
                    top
                };
                let (own, square) = (second(&f), second(&gram));
                assert!(far >= 0.9999 * own, "{m}: {far} {own}");
                assert!(
                    free >= 0.9999 * square && free < 20.0 * square,
                    "{m}: {free} {square}"
                );
            }
        }
    }
}

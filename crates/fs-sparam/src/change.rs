//! The size of a change of the coefficients of a model, and linear conditions on it.
//!
//! The unknowns are the coefficients of every entry (`nb` each). The size is
//! `sum_e dx_e^T H_e dx_e + |F dx|^2`: weighted squares per entry, and those of the sums of entries that
//! count by themselves ([`Sum`]). A condition is `Re(sum_e G_e phi(jw)^T dx_e) <= h`. Conditions at the
//! same frequency share `phi`, so the products two of them have in the inverse of the size come from four
//! numbers per entry and pair of frequencies.

use crate::C64;
use crate::linalg::{Mat, axpy, dot, each, forward, products, qr};
use crate::rational::Sum;
use crate::work;

pub(crate) struct Metric {
    nb: usize,
    /// Per entry `L` with `L L^T = H_e^-1`.
    inverse: Vec<Mat>,
    /// Entries and factors of every sum.
    sums: Vec<Vec<(usize, f64)>>,
    /// The sums of every entry, with the same factors.
    of: Vec<Vec<(usize, f64)>>,
    /// The rows of `F`: a sum, and what every coefficient of an entry adds.
    f: Vec<(usize, Vec<f64>)>,
    /// The rows of every sum in `f`.
    rows: Vec<std::ops::Range<usize>>,
    /// Cholesky factor `K` of `I + F H^-1 F^T`.
    chol: Vec<Vec<f64>>,
    /// Instead of `chol` for [`Metric::solve_all`]: the factors of its blocks, one per sum.
    blocks: Vec<Vec<Vec<f64>>>,
}

/// The basis at one frequency, and `H_e^-1` times it for every entry one after the other.
pub(crate) struct Point {
    re: Vec<f64>,
    im: Vec<f64>,
    h_re: Vec<f64>,
    h_im: Vec<f64>,
}

/// For two points `a`, `b` and every entry `a.re H^-1 b.re`, `a.re H^-1 b.im`, `a.im H^-1 b.re` and
/// `a.im H^-1 b.im`: the same points come back in most solutions. Kept up to a limit; a pair is computed in
/// the same way whether it is kept or not.
#[derive(Default)]
pub(crate) struct Pairs {
    /// `of[a][b]`, empty = not known.
    of: Vec<Vec<Vec<[f64; 4]>>>,
    numbers: usize,
}

/// The residual of [`Metric::solve_all`] has fallen by this at the end.
const CLOSE: f64 = 1e-8;
const MOST_STEPS: usize = 1000;
/// Largest square of the weight of a sum, in units of what its entries have together, in [`Metric::by_steps`].
const HEAVY: f64 = 1e4;

/// 128 MiB
const MOST_PAIRS: usize = 1 << 24;

/// A condition at the point `at`.
pub(crate) struct Row {
    pub at: usize,
    /// `G_e`, all real parts, then all imaginary parts.
    g: Vec<f64>,
    /// `K^-1 F H^-1` times the condition.
    t: Vec<f64>,
}

impl Point {
    /// The mean over the entries of how far one unit moves the value here.
    pub fn spread(&self) -> f64 {
        let nb = self.re.len();
        let of = |v: &[f64], h: &[f64]| h.chunks(nb).map(|h| dot(v, h)).sum::<f64>();
        (of(&self.re, &self.h_re) + of(&self.im, &self.h_im)) / (2 * self.h_re.len() / nb) as f64
    }
}

impl Metric {
    /// `entry(e)`: the index of entry `e = i P + j` among the unknowns; `basis(k)`: the basis at sample
    /// `k`.
    fn unsolved(
        inverse: Vec<Mat>,
        sums: &[Sum],
        entry: impl Fn(usize) -> usize,
        basis: impl Fn(usize) -> Vec<C64>,
    ) -> Metric {
        let nb = inverse[0].cols;
        let mut f = Vec::new();
        let mut own_rows = Vec::new();
        let mut own = Vec::new();
        let mut of = vec![Vec::new(); inverse.len()];
        for (s, sum) in sums.iter().enumerate() {
            let entries: Vec<(usize, f64)> = sum.of.iter().map(|(e, c)| (entry(*e), *c)).collect();
            for (e, c) in &entries {
                of[*e].push((s, *c));
            }
            own.push(entries);
            // samples of the sum, two rows each
            let k = sum.at.len();
            let mut rows = Mat::zeros(2 * k, nb);
            for (i, r) in sum.at.iter().enumerate() {
                for (q, v) in basis(r.k).into_iter().enumerate() {
                    let c = rows.col_mut(q);
                    (c[i], c[k + i]) = r.parts(v.re, v.im);
                }
            }
            // the triangle R of the factorization has the same squares
            let whole = 2 * k <= nb;
            if !whole {
                qr(&mut rows, None);
            }
            let from = f.len();
            for i in 0..if whole { 2 * k } else { nb } {
                let from = if whole { 0 } else { i };
                let part = |q| if q < from { 0.0 } else { rows.at(i, q) };
                f.push((s, (0..nb).map(part).collect()));
            }
            own_rows.push(from..f.len());
        }
        Metric {
            nb,
            inverse,
            sums: own,
            of,
            f,
            rows: own_rows,
            chol: Vec::new(),
            blocks: Vec::new(),
        }
    }

    /// For [`Metric::rows`], [`Metric::products`] and [`Metric::change`]: with the factor of the whole matrix.
    pub fn new(
        inverse: Vec<Mat>,
        sums: &[Sum],
        entry: impl Fn(usize) -> usize,
        basis: impl Fn(usize) -> Vec<C64>,
    ) -> Metric {
        let mut m = Metric::unsolved(inverse, sums, entry, basis);
        let nb = m.nb;
        let r = m.f.len();
        let entries: usize = m.sums.iter().map(Vec::len).sum();
        let flops = 2.0 * (r * (entries * nb * (nb + 2) + r * nb)) as f64;
        work::add(flops + (r * r * r) as f64 / 3.0);
        let whole = each(r, flops, |i| -> Vec<f64> {
            // H^-1 times row i, summed over the entries of each sum
            let (s, v) = &m.f[i];
            let mut u = vec![vec![0.0; nb]; m.sums.len()];
            for (e, c) in &m.sums[*s] {
                let x = m.solve(*e, v);
                for (s, d) in &m.of[*e] {
                    axpy(c * d, &x, &mut u[*s]);
                }
            }
            m.f[..=i].iter().map(|(s, v)| dot(v, &u[*s])).collect()
        });
        let mut left = whole.into_iter().peekable();
        while left.peek().is_some() {
            // Ctrl-C: with many sums this takes seconds
            work::stopped();
            // four rows, first all that is left of them
            let mut four: Vec<Vec<f64>> = left.by_ref().take(4).collect();
            let i = m.chol.len();
            forward(&m.chol, &mut four);
            for (r, mut c) in four.into_iter().enumerate() {
                for j in i..i + r {
                    let l = &m.chol[j];
                    c[j] = (c[j] - dot(&c[..j], &l[..j])) / l[j];
                }
                let i = i + r;
                // at least 1 but for rounding
                c[i] = (1.0 + c[i] - dot(&c[..i], &c[..i])).sqrt();
                m.chol.push(c);
            }
        }
        m
    }

    /// `H_e^-1 v`
    fn solve(&self, e: usize, v: &[f64]) -> Vec<f64> {
        let l = &self.inverse[e];
        let mut out = vec![0.0; self.nb];
        for q in 0..self.nb {
            let c = &l.col(q)[..=q];
            axpy(dot(c, &v[..=q]), c, &mut out[..=q]);
        }
        out
    }

    /// The point with the basis `phi`.
    pub fn point(&self, phi: &[C64]) -> Point {
        let (re, im): (Vec<f64>, Vec<f64>) = phi.iter().map(|v| (v.re, v.im)).unzip();
        let ne = self.inverse.len();
        work::add((4 * ne * self.nb * self.nb) as f64);
        let all = |v: &[f64]| (0..ne).flat_map(|e| self.solve(e, v)).collect();
        Point {
            h_re: all(&re),
            h_im: all(&im),
            re,
            im,
        }
    }

    /// The conditions with the factors `g` at the points `at`.
    pub fn rows<'a>(
        &self,
        points: &[Point],
        new: impl Iterator<Item = (usize, &'a [C64])>,
    ) -> Vec<Row> {
        let new: Vec<(usize, &[C64])> = new.collect();
        let (nb, ne, r) = (self.nb, self.inverse.len(), self.f.len());
        let entries: usize = self.sums.iter().map(Vec::len).sum();
        let flops = new.len() * (2 * entries * nb + 4 * ne * nb + 2 * r * nb + r * r);
        work::add(flops as f64);
        // so many go through the factor together
        const PART: usize = 16;
        let parts = each(new.len().div_ceil(PART), flops as f64, |q| -> Vec<Row> {
            let new = &new[PART * q..];
            let new = &new[..if new.len() < PART { new.len() } else { PART }];
            let mut t: Vec<Vec<f64>> = Vec::with_capacity(PART);
            let mut x = vec![0.0; nb];
            let mut u = vec![0.0; self.sums.len() * nb];
            for (at, g) in new {
                let p = &points[*at];
                u.fill(0.0);
                for (e, (of, g)) in self.of.iter().zip(*g).enumerate() {
                    if of.is_empty() {
                        continue;
                    }
                    let h = p.h_re[e * nb..][..nb].iter().zip(&p.h_im[e * nb..][..nb]);
                    for (x, (re, im)) in x.iter_mut().zip(h) {
                        *x = g.re * re - g.im * im;
                    }
                    for (s, c) in of {
                        axpy(*c, &x, &mut u[s * nb..][..nb]);
                    }
                }
                t.push((self.f.iter().map(|(s, v)| dot(v, &u[s * nb..][..nb]))).collect());
            }
            forward(&self.chol, &mut t);
            (new.iter().zip(t))
                .map(|((at, g), t)| Row {
                    at: *at,
                    g: g.iter()
                        .map(|g| g.re)
                        .chain(g.iter().map(|g| g.im))
                        .collect(),
                    t,
                })
                .collect()
        });
        parts.into_iter().flatten().collect()
    }

    /// The products of the rows `new..` with all rows up to themselves; the rows of one point are
    /// neighbours.
    pub fn products(
        &self,
        points: &[Point],
        rows: &[Row],
        new: usize,
        pairs: &mut Pairs,
    ) -> Vec<Vec<f64>> {
        // groups of rows at one point
        let mut groups: Vec<std::ops::Range<usize>> = Vec::new();
        for (i, r) in rows.iter().enumerate() {
            match groups.last_mut() {
                Some(g) if rows[g.start].at == r.at && i != new => g.end = i + 1,
                _ => groups.push(i..i + 1),
            }
        }
        let first = groups.iter().take_while(|g| g.start < new).count();
        let (nb, ne) = (self.nb, self.inverse.len());
        for of in &mut pairs.of {
            of.resize(points.len(), Vec::new());
        }
        pairs
            .of
            .resize(points.len(), vec![Vec::new(); points.len()]);
        // what is not known yet
        let mut count = 0;
        for (q, g) in groups.iter().enumerate().skip(first) {
            let known = &pairs.of[rows[g.start].at];
            let missing = |g: &&std::ops::Range<usize>| known[rows[g.start].at].is_empty();
            count += groups[..=q].iter().filter(missing).count();
        }
        let (all, fresh) = (rows.len(), rows.len() - new);
        let flops = (8 * count * ne * nb + fresh * all * (4 * ne + 2 * self.f.len())) as f64;
        work::add(flops);
        type Found = Vec<(usize, Vec<[f64; 4]>)>;
        let known = &pairs.of;
        let parts = each(groups.len() - first, flops, |q| -> (Vec<Vec<f64>>, Found) {
            let group = groups[first + q].clone();
            let from = rows[group.start].at;
            let a = &points[from];
            let mut found: Found = Vec::new();
            // the parts of the sums, then those of the entries
            let end = group.end;
            let t = |r: std::ops::Range<usize>| -> Vec<&[f64]> {
                rows[r].iter().map(|r| &r.t[..]).collect()
            };
            let less = products(&t(group.clone()), &t(0..end));
            let mut out: Vec<Vec<f64>> = (less.chunks(end).zip(group.clone()))
                .map(|(x, i)| x[..=i].iter().map(|x| -x).collect())
                .collect();
            let mut x = vec![vec![0.0; 2 * ne]; group.len()];
            for other in &groups[..=first + q] {
                let to = rows[other.start].at;
                let b = &points[to];
                let mut k = &known[from][to];
                if k.is_empty() {
                    // two entries at a time
                    let mut all: Vec<[f64; 4]> = Vec::with_capacity(ne + 1);
                    for e in (0..ne).step_by(2) {
                        let next = if e + 1 < ne { e + 1 } else { e };
                        let (x, y) = (e * nb..(e + 1) * nb, next * nb..(next + 1) * nb);
                        let four = [
                            &b.h_re[x.clone()],
                            &b.h_im[x],
                            &b.h_re[y.clone()],
                            &b.h_im[y],
                        ];
                        let p = products(&[&a.re, &a.im], &four);
                        all.push([p[0], p[1], p[4], p[5]]);
                        all.push([p[2], p[3], p[6], p[7]]);
                    }
                    all.truncate(ne);
                    found.push((to, all));
                    k = &found[found.len() - 1].1;
                }
                for (i, x) in group.clone().zip(&mut x) {
                    let (re, im) = rows[i].g.split_at(ne);
                    let (x, y) = x.split_at_mut(ne);
                    for (e, k) in k.iter().enumerate() {
                        x[e] = re[e] * k[0] - im[e] * k[2];
                        y[e] = im[e] * k[3] - re[e] * k[1];
                    }
                }
                let mine: Vec<&[f64]> = x.iter().map(|x| &x[..]).collect();
                let others: Vec<&[f64]> = rows[other.clone()].iter().map(|r| &r.g[..]).collect();
                let all = products(&mine, &others);
                for (out, all) in out.iter_mut().zip(all.chunks(others.len())) {
                    for (out, v) in out.iter_mut().skip(other.start).zip(all) {
                        *out += v;
                    }
                }
            }
            (out, found)
        });
        // no room: pairs with a point that has no row now go
        let more: usize = parts.iter().map(|x| 4 * ne * x.1.len()).sum();
        if pairs.numbers + more > MOST_PAIRS {
            let mut on = vec![false; points.len()];
            rows.iter().for_each(|r| on[r.at] = true);
            for (a, of) in pairs.of.iter_mut().enumerate() {
                for (b, k) in of.iter_mut().enumerate() {
                    let both = on[a] && on[b];
                    if !k.is_empty() && !both {
                        pairs.numbers -= 4 * ne;
                        *k = Vec::new();
                    }
                }
            }
        }
        let mut products = Vec::with_capacity(fresh);
        for (g, (out, found)) in groups[first..].iter().zip(parts) {
            products.extend(out);
            for (to, k) in found {
                let of = &mut pairs.of[rows[g.start].at][to];
                if of.is_empty() && pairs.numbers + 4 * ne <= MOST_PAIRS {
                    pairs.numbers += 4 * ne;
                    *of = k;
                }
            }
        }
        products
    }

    /// The change with the multipliers `l`: the coefficients of every entry.
    pub fn change(&self, points: &[Point], rows: &[Row], l: &[f64]) -> Vec<Vec<f64>> {
        let (nb, ne) = (self.nb, self.inverse.len());
        work::add((ne * (4 * rows.len() * nb + 2 * nb * nb)) as f64);
        let mut b = vec![0.0; ne * nb];
        let mut t = vec![0.0; self.f.len()];
        for (r, l) in rows.iter().zip(l) {
            let p = &points[r.at];
            let (re, im) = r.g.split_at(ne);
            for (e, b) in b.chunks_mut(nb).enumerate() {
                axpy(l * re[e], &p.re, b);
                axpy(-l * im[e], &p.im, b);
            }
            axpy(*l, &r.t, &mut t);
        }
        for i in (0..t.len()).rev() {
            t[i] /= self.chol[i][i];
            let x = t[i];
            axpy(-x, &self.chol[i][..i], &mut t[..i]);
        }
        let mut u = vec![vec![0.0; nb]; self.sums.len()];
        for (t, (s, v)) in t.iter().zip(&self.f) {
            axpy(*t, v, &mut u[*s]);
        }
        for (u, s) in u.iter().zip(&self.sums) {
            for (e, c) in s {
                axpy(-c, u, &mut b[e * nb..][..nb]);
            }
        }
        b.chunks(nb)
            .enumerate()
            .map(|(e, b)| self.solve(e, b).iter().map(|x| -x).collect())
            .collect()
    }

    /// For [`Metric::solve_all`]: with many ports the whole matrix takes gigabytes and minutes. The sums meet little, so
    /// their blocks are close to it.
    pub fn by_steps(
        inverse: Vec<Mat>,
        sums: &[Sum],
        entry: impl Fn(usize) -> usize,
        basis: impl Fn(usize) -> Vec<C64>,
    ) -> Metric {
        let mut m = Metric::unsolved(inverse, sums, entry, basis);
        let nb = m.nb;
        let entries: usize = m.sums.iter().map(Vec::len).sum();
        let flops = (entries * nb * nb * (nb / 3 + 1)) as f64;
        work::add(flops);
        let blocks = each(m.sums.len(), flops, |s| {
            // the sum of H_e^-1, upper triangle, then the whole
            let mut h = Mat::zeros(nb, nb);
            for (e, c) in &m.sums[s] {
                for q in 0..nb {
                    let l = &m.inverse[*e].col(q)[..=q];
                    for (i, v) in l.iter().enumerate() {
                        axpy(c * c * v, &l[..=i], &mut h.col_mut(i)[..=i]);
                    }
                }
            }
            for q in 0..nb {
                for i in 0..q {
                    let v = h.at(i, q);
                    h.col_mut(i)[q] = v;
                }
            }
            let f = &m.f[m.rows[s].clone()];
            // a sum that counts far more than its entries is held anyway, and with less rounding
            let top = f
                .iter()
                .map(|(_, v)| (0..nb).map(|q| v[q] * dot(h.col(q), v)).sum::<f64>());
            let top = top.fold(0.0, |a: f64, b| if b > a { b } else { a });
            let less = if top > HEAVY {
                (HEAVY / top).sqrt()
            } else {
                1.0
            };
            let f: Vec<(usize, Vec<f64>)> = (f.iter())
                .map(|(s, v)| (*s, v.iter().map(|v| less * v).collect()))
                .collect();
            let mut l: Vec<Vec<f64>> = Vec::with_capacity(f.len());
            for (i, (_, v)) in f.iter().enumerate() {
                let hv: Vec<f64> = (0..nb).map(|q| dot(h.col(q), v)).collect();
                let mut c: Vec<f64> = f[..=i].iter().map(|(_, v)| dot(&hv, v)).collect();
                for j in 0..i {
                    let v = c[j] - dot(&c[..j], &l[j][..j]);
                    c[j] = v / l[j][j];
                }
                // at least 1 but for rounding, which is more than that with heavy rows that depend on each other
                let v = 1.0 + c[i] - dot(&c[..i], &c[..i]);
                c[i] = if v > 1.0 { v.sqrt() } else { 1.0 };
                l.push(c);
            }
            (f, l)
        });
        let (f, blocks): (Vec<_>, Vec<_>) = blocks.into_iter().unzip();
        m.f = f.into_iter().flatten().collect();
        m.blocks = blocks;
        m
    }

    /// `H^-1 b` of the whole size for one right-hand side, `nb` numbers per entry, of a metric [`by_steps`](Metric::by_steps):
    /// `(I + F H_e^-1 F^T) y = F H_e^-1 b` by conjugate gradients, with the blocks of the single sums as the preconditioner
    /// (G. H. Golub, C. F. Van Loan, "Matrix Computations", 4th ed. 2013, sec. 11.5).
    pub fn solve_all(&self, b: &[f64]) -> Vec<Vec<f64>> {
        let (nb, ne) = (self.nb, self.inverse.len());
        let own = (4 * ne * nb * nb) as f64;
        work::add(own);
        let mut x = each(ne, own, |e| self.solve(e, &b[e * nb..][..nb]));
        if self.f.is_empty() {
            return x;
        }
        let entries: usize = self.sums.iter().map(Vec::len).sum();
        // F^T y, and H_e^-1 times that
        let spread = |y: &[Vec<f64>]| -> Vec<Vec<f64>> {
            let mut v = vec![vec![0.0; nb]; self.sums.len()];
            for ((s, f), y) in self.f.iter().zip(y.iter().flatten()) {
                axpy(*y, f, &mut v[*s]);
            }
            each(ne, own, |e| {
                let mut w = vec![0.0; nb];
                for (s, c) in &self.of[e] {
                    axpy(*c, &v[*s], &mut w);
                }
                self.solve(e, &w)
            })
        };
        // F x
        let gather = |x: &[Vec<f64>]| -> Vec<Vec<f64>> {
            each(self.sums.len(), (2 * nb * entries) as f64, |s| {
                let mut u = vec![0.0; nb];
                self.sums[s]
                    .iter()
                    .for_each(|(e, c)| axpy(*c, &x[*e], &mut u));
                self.rows[s]
                    .clone()
                    .map(|r| dot(&self.f[r].1, &u))
                    .collect()
            })
        };
        let precondition = |r: &[Vec<f64>]| -> Vec<Vec<f64>> {
            let solve = |(l, r): (&Vec<Vec<f64>>, &Vec<f64>)| {
                let mut z = r.clone();
                for i in 0..z.len() {
                    z[i] = (z[i] - dot(&l[i][..i], &z[..i])) / l[i][i];
                }
                for i in (0..z.len()).rev() {
                    z[i] /= l[i][i];
                    let v = z[i];
                    axpy(-v, &l[i][..i], &mut z[..i]);
                }
                z
            };
            self.blocks.iter().zip(r).map(solve).collect()
        };
        let scalar = |a: &[Vec<f64>], b: &[Vec<f64>]| -> f64 {
            a.iter().zip(b).map(|(a, b)| dot(a, b)).sum()
        };
        let mut r = gather(&x);
        let mut y: Vec<Vec<f64>> = r.iter().map(|r| vec![0.0; r.len()]).collect();
        let mut z = precondition(&r);
        let mut p = z.clone();
        let mut now = scalar(&r, &z);
        let end = CLOSE * CLOSE * now;
        for _ in 0..MOST_STEPS {
            // written so that NaN ends it
            if !(now > end) || work::stopped() {
                break;
            }
            work::add(own + (4 * nb * entries) as f64);
            let q = gather(&spread(&p));
            // I + F H^-1 F^T
            let q: Vec<Vec<f64>> = (q.iter().zip(&p))
                .map(|(q, p)| q.iter().zip(p).map(|(q, p)| q + p).collect())
                .collect();
            let a = now / scalar(&p, &q);
            if !a.is_finite() {
                break;
            }
            for ((y, r), (p, q)) in y.iter_mut().zip(&mut r).zip(p.iter().zip(&q)) {
                axpy(a, p, y);
                axpy(-a, q, r);
            }
            z = precondition(&r);
            let next = scalar(&r, &z);
            let b = next / now;
            for (p, z) in p.iter_mut().zip(&z) {
                for (p, z) in p.iter_mut().zip(z) {
                    *p = z + b * *p;
                }
            }
            now = next;
        }
        for (x, v) in x.iter_mut().zip(spread(&y)) {
            axpy(-1.0, &v, x);
        }
        x
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::linalg::least_squares;
    use crate::linalg::tests::Rnd;
    use crate::rational::Row as Sample;

    /// Products and change against the whole matrix `M = H + F^T F`.
    #[test]
    fn against_the_whole_matrix() {
        let mut rnd = Rnd(3);
        let (ne, nb) = (5, 4);
        let n = ne * nb;
        for with_sums in [false, true] {
            // L upper triangular as from `inverse_metric`
            let mut inverse = Vec::new();
            for _ in 0..ne {
                let mut l = Mat::zeros(nb, nb);
                for q in 0..nb {
                    for i in 0..=q {
                        l.col_mut(q)[i] = rnd.u() - 0.5 + if i == q { 1.0 } else { 0.0 };
                    }
                }
                inverse.push(l);
            }
            let mut c = || C64::new(rnd.u() - 0.5, rnd.u() - 0.5);
            let phi: Vec<Vec<C64>> = (0..6).map(|_| (0..nb).map(|_| c()).collect()).collect();
            let g: Vec<Vec<C64>> = (0..9).map(|_| (0..ne).map(|_| c()).collect()).collect();
            let sample = |k: usize, a: f64| Sample {
                k,
                turn: C64::new(0.8, 0.6 * a),
                weight: (2.0, 3.0),
                noise: 0.0,
            };
            let sums = [
                Sum {
                    of: vec![(0, 0.5), (3, -1.0)],
                    at: vec![sample(0, 1.0), sample(4, -1.0), sample(5, 0.3)],
                },
                Sum {
                    of: vec![(3, 0.7), (1, 0.2), (4, 1.0)],
                    at: vec![sample(2, 0.5)],
                },
                Sum {
                    of: vec![(1, 1.0), (0, -0.3)],
                    at: vec![sample(1, 0.2), sample(3, -0.5)],
                },
            ];
            let sums: &[Sum] = if with_sums { &sums } else { &[] };
            // M^-1 v by least squares on the rows L^-1 and F
            let mut rows_of_m: Vec<Vec<f64>> = Vec::new();
            for (e, l) in inverse.iter().enumerate() {
                let i = crate::linalg::inverse_upper(l).unwrap();
                for r in 0..nb {
                    let mut v = vec![0.0; n];
                    (0..nb).for_each(|q| v[e * nb + q] = i.at(r, q));
                    rows_of_m.push(v);
                }
            }
            for s in sums {
                for r in &s.at {
                    let (mut a, mut b) = (vec![0.0; n], vec![0.0; n]);
                    for (e, c) in &s.of {
                        for (q, v) in phi[r.k].iter().enumerate() {
                            let (x, y) = r.parts(v.re, v.im);
                            a[e * nb + q] += c * x;
                            b[e * nb + q] += c * y;
                        }
                    }
                    rows_of_m.extend([a, b]);
                }
            }
            let solve = |v: &[f64]| -> Vec<f64> {
                // M x = v: twice least squares with the factor R of M = R^T R
                let k = rows_of_m.len();
                let mut m = Mat::zeros(n, n);
                for q in 0..n {
                    for i in 0..n {
                        m.col_mut(q)[i] = (0..k).map(|r| rows_of_m[r][q] * rows_of_m[r][i]).sum();
                    }
                }
                least_squares(m, v)
            };
            let steps = Metric::by_steps(inverse.clone(), sums, |e| e, |k| phi[k].clone());
            let m = Metric::new(inverse, sums, |e| e, |k| phi[k].clone());
            let points: Vec<Point> = phi.iter().map(|v| m.point(v)).collect();
            // some points have two rows
            let at = [0, 0, 1, 2, 3, 3, 4, 5, 5];
            let rows = m.rows(&points, at.iter().copied().zip(g.iter().map(|g| &g[..])));
            let long: Vec<Vec<f64>> = (at.iter().zip(&g))
                .map(|(at, g)| {
                    let f = |g: &C64| {
                        let v = phi[*at].iter();
                        v.map(|v| g.re * v.re - g.im * v.im).collect::<Vec<f64>>()
                    };
                    g.iter().flat_map(f).collect()
                })
                .collect();
            let mut pairs = Pairs::default();
            for new in [0, 1, 4, 5] {
                for (i, p) in (new..).zip(m.products(&points, &rows, new, &mut pairs)) {
                    assert_eq!(p.len(), i + 1);
                    let x = solve(&long[i]);
                    for (p, y) in p.iter().zip(&long) {
                        let want = dot(&x, y);
                        assert!(
                            (p - want).abs() < 1e-7 * (1.0 + want.abs()),
                            "{new} {i}: {p} {want}"
                        );
                    }
                }
            }
            let l: Vec<f64> = (0..9).map(|i| 0.1 * i as f64).collect();
            let mut b = vec![0.0; n];
            for (l, y) in l.iter().zip(&long) {
                axpy(-l, y, &mut b);
            }
            let dx = m.change(&points, &rows, &l).concat();
            for (a, b) in dx.iter().zip(solve(&b)) {
                assert!((a - b).abs() < 1e-7 * (1.0 + b.abs()), "{a} {b}");
            }
            for (a, b) in steps.solve_all(&b).concat().iter().zip(solve(&b)) {
                assert!((a - b).abs() < 1e-6 * (1.0 + b.abs()), "steps: {a} {b}");
            }
        }
    }

    /// Heavy rows that depend on each other: rounding is far more than 1 in their block, and still they count.
    #[test]
    fn heavy_sums_count_in_steps() {
        let mut rnd = Rnd(7);
        let (ne, nb, k) = (4, 9, 4);
        let inverse = |_| {
            let mut l = Mat::zeros(nb, nb);
            (0..nb).for_each(|q| l.col_mut(q)[q] = 1.0);
            l
        };
        let inverse: Vec<Mat> = (0..ne).map(inverse).collect();
        // all samples are sums of two
        let two: Vec<Vec<f64>> = (0..2).map(|_| (0..nb).map(|_| rnd.u()).collect()).collect();
        let phi: Vec<Vec<C64>> = (0..k)
            .map(|_| {
                let (a, b) = (rnd.u(), rnd.u());
                let v = two[0].iter().zip(&two[1]);
                v.map(|(x, y)| C64::new(a * x + b * y, 0.0)).collect()
            })
            .collect();
        let b: Vec<f64> = (0..ne * nb).map(|_| rnd.u() - 0.5).collect();
        let of = vec![(0, 1.0), (1, -0.5), (3, 0.7)];
        for weight in [1e3, 1e6, 1e9] {
            let row = |k| Sample {
                k,
                turn: C64::new(1.0, 0.0),
                weight: (weight, 0.0),
                noise: 0.0,
            };
            let sum = Sum {
                of: of.clone(),
                at: (0..k).map(row).collect(),
            };
            let m = Metric::by_steps(inverse.clone(), &[sum], |e| e, |k| phi[k].clone());
            assert!(
                m.blocks.iter().flatten().flatten().all(|x| x.is_finite()),
                "{weight}"
            );
            let x = m.solve_all(&b);
            // the weight holds the sum at 0
            for v in &two {
                let sum: f64 = of.iter().map(|(e, c)| c * dot(v, &x[*e])).sum();
                assert!(sum.abs() < 1e-3, "{weight}: {sum}");
            }
        }
    }
}

//! Four reflectors at once on many columns: `(I - V T^T V^T) C` (compact WY form).
//!
//! Source: R. Schreiber, C. Van Loan, "A storage-efficient WY representation for products of
//! Householder transformations", SIAM J. Sci. Stat. Comput. 10, 1989. Two columns of `C` go together, every
//! sum has four interleaved parts: the numbers do not depend on the machine, and not on which columns
//! go together. Larger groups are slower: these leave a column of `C` in the first cache.

use fs_libm::lanes::Lanes;

/// Reflectors of a group.
pub(super) const FOUR: usize = 4;

/// `H_0 H_1 .. = I - V T V^T` for the reflectors `I - tau_j v_j v_j^T` of a group.
pub(super) struct Group {
    rows: usize,
    /// Column by column; zeros where there are fewer than four.
    v: Vec<f64>,
    /// Upper triangle.
    t: [[f64; FOUR]; FOUR],
}

impl Group {
    /// `below(j)`: the entries of `v_j` below its 1, which stands in row `j`.
    pub fn new<'a>(rows: usize, taus: &[f64], below: impl Fn(usize) -> &'a [f64]) -> Group {
        let mut v = vec![0.0; rows * FOUR];
        for (j, c) in v.chunks_exact_mut(rows).enumerate().take(taus.len()) {
            c[j] = 1.0;
            c[j + 1..].copy_from_slice(below(j));
        }
        let mut t = [[0.0; FOUR]; FOUR];
        for (j, tau) in taus.iter().enumerate() {
            // T_(0..j, j) = -tau T_(0..j, 0..j) V_(0..j)^T v_j
            let part = |i: usize| &v[i * rows + j..(i + 1) * rows];
            let w: [f64; FOUR] = std::array::from_fn(|i| {
                if i < j {
                    super::dot(part(i), part(j))
                } else {
                    0.0
                }
            });
            for (i, row) in t.iter_mut().enumerate().take(j) {
                let mut s = 0.0;
                for k in i..j {
                    s += row[k] * w[k];
                }
                row[j] = -tau * s;
            }
            t[j][j] = *tau;
        }
        Group { rows, v, t }
    }

    /// `C -= V T^T V^T C` for columns of `rows` numbers.
    pub fn apply<'a>(&self, columns: impl Iterator<Item = &'a mut [f64]>) {
        let mut columns = columns;
        while let Some(a) = columns.next() {
            if let Some(b) = columns.next() {
                self.two(a, b);
            } else {
                // a single one goes together with zeros
                self.two(a, &mut vec![0.0; self.rows]);
            }
        }
    }

    fn two(&self, a: &mut [f64], b: &mut [f64]) {
        let n = self.rows;
        let v = std::array::from_fn(|i| &self.v[i * n..(i + 1) * n]);
        let w = dots(v, a, b).map(|s| {
            std::array::from_fn(|j| {
                let mut sum = 0.0;
                for (row, s) in self.t.iter().zip(&s).take(j + 1) {
                    sum += row[j] * s;
                }
                sum
            })
        });
        update(self.rows, &self.v, w, a, b);
    }
}

/// The vectors of the kernels, and how many of them hold four numbers. (Loops over plain arrays end up as
/// single numbers that are shuffled around.)
#[cfg(all(
    target_arch = "x86_64",
    target_feature = "avx2",
    target_feature = "fma"
))]
type Wide = fs_libm::lanes::W4;
#[cfg(not(all(
    target_arch = "x86_64",
    target_feature = "avx2",
    target_feature = "fma"
)))]
type Wide = fs_libm::lanes::W2;
const PARTS: usize = 4 / Wide::N;

type Vector = <Wide as Lanes>::F;

#[inline(always)]
fn load(x: &[f64; 4], part: usize) -> Vector {
    Wide::load(&x[part * Wide::N..])
}

/// The products of four columns with `a` and with `b`, as long as `a`.
#[inline(never)]
pub(super) fn dots(v: [&[f64]; FOUR], a: &[f64], b: &[f64]) -> [[f64; FOUR]; 2] {
    let n = a.len();
    let (v, b) = (v.map(|v| &v[..n]), &b[..n]);
    let whole = n / 4;
    let [v0, v1, v2, v3] = v.map(|x| x.as_chunks::<4>().0);
    let ab = a.as_chunks::<4>().0.iter().zip(b.as_chunks::<4>().0);
    let zero = [Wide::splat(0.0); PARTS];
    let (mut p, mut q) = ([zero; FOUR], [zero; FOUR]);
    for (((((a, b), v0), v1), v2), v3) in ab.zip(v0).zip(v1).zip(v2).zip(v3) {
        for i in 0..PARTS {
            let (a, b) = (load(a, i), load(b, i));
            for (j, v) in [v0, v1, v2, v3].into_iter().enumerate() {
                let v = load(v, i);
                p[j][i] = p[j][i] + v * a;
                q[j][i] = q[j][i] + v * b;
            }
        }
    }
    let sum = |s: [Vector; PARTS], v: &[f64], c: &[f64]| {
        let mut s: [f64; 4] = std::array::from_fn(|i| Wide::get(s[i / Wide::N], i % Wide::N));
        for (s, (v, c)) in s.iter_mut().zip(v[4 * whole..].iter().zip(&c[4 * whole..])) {
            *s += v * c;
        }
        (s[0] + s[2]) + (s[1] + s[3])
    };
    [
        std::array::from_fn(|j| sum(p[j], v[j], a)),
        std::array::from_fn(|j| sum(q[j], v[j], b)),
    ]
}

/// `a -= V w_0`, `b -= V w_1` for four columns.
#[inline(never)]
fn update(n: usize, v: &[f64], w: [[f64; FOUR]; 2], a: &mut [f64], b: &mut [f64]) {
    let v: [&[f64]; FOUR] = std::array::from_fn(|i| &v[i * n..(i + 1) * n]);
    let (a, b) = (&mut a[..n], &mut b[..n]);
    let whole = n / 4;
    let [v0, v1, v2, v3] = v.map(|x| x.as_chunks::<4>().0);
    let all = w.map(|w| w.map(Wide::splat));
    let a4 = a.as_chunks_mut::<4>().0.iter_mut();
    let ab = a4.zip(b.as_chunks_mut::<4>().0);
    for (((((a, b), v0), v1), v2), v3) in ab.zip(v0).zip(v1).zip(v2).zip(v3) {
        for i in 0..PARTS {
            let (mut x, mut y) = (load(a, i), load(b, i));
            for (j, v) in [v0, v1, v2, v3].into_iter().enumerate() {
                let v = load(v, i);
                x = x - v * all[0][j];
                y = y - v * all[1][j];
            }
            Wide::store(x, &mut a[i * Wide::N..]);
            Wide::store(y, &mut b[i * Wide::N..]);
        }
    }
    for i in 4 * whole..n {
        for j in 0..FOUR {
            a[i] -= v[j][i] * w[0][j];
            b[i] -= v[j][i] * w[1][j];
        }
    }
}

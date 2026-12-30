//! Dense real LU with partial pivoting (Golub and Van Loan, "Matrix Computations", 3.4 and
//! 3.2.11 block form), rows contiguous, plain products: the same bits everywhere.

/// Columns per block, columns per pass over the trailing matrix (their part of `U` fits the
/// first cache), and the part of it that stays in registers.
const BLOCK: usize = 32;
const TILE: usize = 128;
const MR: usize = 4;
const NR: usize = 8;

#[derive(Debug)]
pub(crate) struct Lu {
    n: usize,
    a: Vec<f64>,
    piv: Vec<usize>,
}

/// `l u` of `R` rows and [`NR`] columns, summed over the block.
fn product<const R: usize>(l: [&[f64]; R], u: &[[f64; NR]]) -> [[f64; NR]; R] {
    let l = l.map(|l| &l[..u.len()]);
    let mut s = [[0.0; NR]; R];
    for (k, u) in u.iter().enumerate() {
        for (s, l) in s.iter_mut().zip(&l) {
            let m = l[k];
            for (s, u) in s.iter_mut().zip(u) {
                *s += m * u;
            }
        }
    }
    s
}

/// `x -= l u` for `R` rows: the columns `at..` of the rows, `L` in the columns `k0..k1`.
fn update<const R: usize>(
    rows: &mut [f64],
    n: usize,
    (k0, k1): (usize, usize),
    at: usize,
    u: &[[f64; NR]],
) {
    let s = product::<R>(std::array::from_fn(|r| &rows[r * n + k0..r * n + k1]), u);
    for (row, s) in rows.chunks_exact_mut(n).zip(&s) {
        for (x, s) in row[at..].iter_mut().zip(s) {
            *x -= s;
        }
    }
}

fn sub1(x: &mut [f64], m: f64, y: &[f64]) {
    for (x, y) in x.iter_mut().zip(y) {
        *x -= m * *y;
    }
}

impl Lu {
    pub fn n(&self) -> usize {
        self.n
    }

    /// Factor `a` (n x n, by rows). `Err(column)`: no usable pivot.
    pub fn new(mut a: Vec<f64>, n: usize) -> Result<Lu, usize> {
        assert!(a.len() == n * n);
        let mut piv = vec![0; n];
        let mut k0 = 0;
        while k0 < n {
            let k1 = (k0 + BLOCK).min(n);
            // the panel
            for k in k0..k1 {
                let (mut p, mut big) = (k, 0.0f64);
                for r in k..n {
                    let v = a[r * n + k].abs();
                    if v > big {
                        (p, big) = (r, v);
                    }
                }
                if !(big > 0.0 && big.is_finite()) {
                    return Err(k);
                }
                piv[k] = p;
                if p != k {
                    let (lo, hi) = a.split_at_mut(p * n);
                    lo[k * n..k * n + n].swap_with_slice(&mut hi[..n]);
                }
                let (top, rest) = a.split_at_mut((k + 1) * n);
                let row = &top[k * n..];
                let inv = 1.0 / row[k];
                for r in rest.chunks_exact_mut(n) {
                    let m = r[k] * inv;
                    r[k] = m;
                    if m != 0.0 {
                        sub1(&mut r[k + 1..k1], m, &row[k + 1..k1]);
                    }
                }
            }
            // the block row of U
            for r in k0 + 1..k1 {
                let (top, rest) = a.split_at_mut(r * n);
                for k in k0..r {
                    let m = rest[k];
                    if m != 0.0 {
                        sub1(&mut rest[k1..n], m, &top[k * n + k1..k * n + n]);
                    }
                }
            }
            // the trailing matrix
            let (top, rest) = a.split_at_mut(k1 * n);
            for c0 in (k1..n).step_by(TILE) {
                let mut u = [[[0.0; NR]; BLOCK]; TILE / NR];
                let strips = (c0..n.min(c0 + TILE)).step_by(NR);
                for (u, at) in u.iter_mut().zip(strips.clone()) {
                    for (u, k) in u.iter_mut().zip(k0..k1) {
                        for (u, a) in u.iter_mut().zip(&top[k * n + at..k * n + n]) {
                            *u = *a;
                        }
                    }
                }
                let each = |rows: &mut [f64], f: fn(&mut [f64], _, _, _, _)| {
                    for (u, at) in u.iter().zip(strips.clone()) {
                        f(rows, n, (k0, k1), at, &u[..k1 - k0]);
                    }
                };
                let mut rows = rest.chunks_exact_mut(MR * n);
                for r in rows.by_ref() {
                    each(r, update::<MR>);
                }
                for r in rows.into_remainder().chunks_exact_mut(n) {
                    each(r, update::<1>);
                }
            }
            k0 = k1;
        }
        Ok(Lu { n, a, piv })
    }

    /// Solve in place.
    pub fn solve(&self, b: &mut [f64]) {
        let n = self.n;
        for k in 0..n {
            b.swap(k, self.piv[k]);
        }
        for k in 1..n {
            b[k] -= dot(&self.a[k * n..k * n + k], &b[..k]);
        }
        for k in (0..n).rev() {
            let row = &self.a[k * n..k * n + n];
            b[k] = (b[k] - dot(&row[k + 1..], &b[k + 1..])) / row[k];
        }
    }

    /// `b := A^-T b`: `U^T`, then `L^T`, then the row swaps backwards.
    pub fn solve_t(&self, b: &mut [f64]) {
        let n = self.n;
        for k in 0..n {
            let row = &self.a[k * n..][..n];
            b[k] /= row[k];
            let v = b[k];
            if v != 0.0 {
                sub1(&mut b[k + 1..], v, &row[k + 1..]);
            }
        }
        for k in (1..n).rev() {
            let v = b[k];
            if v != 0.0 {
                sub1(&mut b[..k], v, &self.a[k * n..][..k]);
            }
        }
        for (k, &p) in self.piv.iter().enumerate().rev() {
            b.swap(k, p);
        }
    }
}

/// Sum of products in eight fixed lanes: the order of the additions does not depend on the
/// machine.
pub(crate) fn dot(a: &[f64], b: &[f64]) -> f64 {
    let mut s = [0.0f64; 8];
    let (ca, cb) = (a.chunks_exact(8), b[..a.len()].chunks_exact(8));
    let rest: f64 = (ca.remainder().iter().zip(cb.remainder()))
        .map(|(x, y)| x * y)
        .sum();
    for (x, y) in ca.zip(cb) {
        for i in 0..8 {
            s[i] += x[i] * y[i];
        }
    }
    ((s[0] + s[1]) + (s[2] + s[3])) + ((s[4] + s[5]) + (s[6] + s[7])) + rest
}

#[cfg(test)]
mod tests {
    use super::Lu;

    #[test]
    fn solves_and_refuses() {
        let a = [0.0, 2.0, 1.0, 1.0, -1.0, 3.0, 4.0, 0.5, 2.0];
        let x = [1.0, -2.0, 0.25];
        let mut b = [0.0; 3];
        for r in 0..3 {
            b[r] = (0..3).map(|c| a[3 * r + c] * x[c]).sum();
        }
        let lu = Lu::new(a.to_vec(), 3).unwrap();
        lu.solve(&mut b);
        assert!(b.iter().zip(&x).all(|(p, q)| (p - q).abs() < 1e-14));
        for r in 0..3 {
            b[r] = (0..3).map(|c| a[3 * c + r] * x[c]).sum();
        }
        lu.solve_t(&mut b);
        assert!(b.iter().zip(&x).all(|(p, q)| (p - q).abs() < 1e-14));
        assert_eq!(Lu::new(vec![1.0, 2.0, 2.0, 4.0], 2).err(), Some(1));
    }

    /// Sizes around the block and tile limits, rows that need exchanges.
    #[test]
    fn blocks() {
        for n in [31usize, 32, 33, 70, 201] {
            let mut s = 1u64;
            let mut next = || {
                s = s
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                (s >> 40) as f64 / 16777216.0 - 0.5
            };
            let a: Vec<f64> = (0..n * n).map(|_| next()).collect();
            let x: Vec<f64> = (0..n).map(|_| next()).collect();
            let mut b: Vec<f64> = (0..n)
                .map(|r| (0..n).map(|c| a[r * n + c] * x[c]).sum())
                .collect();
            Lu::new(a, n).unwrap().solve(&mut b);
            assert!(b.iter().zip(&x).all(|(p, q)| (p - q).abs() < 1e-10), "{n}");
        }
    }
}

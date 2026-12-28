//! Many short products `out_r += sum_i a_ri x_i` at once, with the bits of [`crate::linalg::dot`].
//!
//! Four rows lie side by side (`a_0i a_1i a_2i a_3i`), so a vector holds one column of four rows. Each
//! row has its own eight partial sums as in `dot`, added in the same order; what is saved is the call
//! and the sum across a vector per row. A row is filled up with zeros to whole blocks of eight: that
//! changes nothing, as the partial sums start at +0.

const BLOCK: usize = 8;

/// A matrix for products with vectors.
#[derive(Clone, Debug, Default)]
pub struct Packed {
    rows: usize,
    cols: usize,
    /// Groups of 4, 2 or 1 rows, each `[column][row]`.
    a: Vec<f64>,
}

/// Rows of the group that starts at row `r` of `rows`.
fn width(left: usize) -> usize {
    match left {
        1 | 2 => left,
        _ => 4,
    }
}

impl Packed {
    /// From `rows` rows of `cols` values, `at(r, i)`.
    pub fn new(rows: usize, cols: usize, at: impl Fn(usize, usize) -> f64) -> Packed {
        let full = cols.next_multiple_of(BLOCK);
        let mut a = Vec::with_capacity(rows.next_multiple_of(4) * full);
        let mut r = 0;
        while r < rows {
            let w = width(rows - r);
            for i in 0..full {
                a.extend((r..r + w).map(|r| if r < rows && i < cols { at(r, i) } else { 0.0 }));
            }
            r += w;
        }
        Packed { rows, cols, a }
    }

    /// The value in row `r`, column `i`.
    #[inline]
    pub fn at(&self, r: usize, i: usize) -> f64 {
        debug_assert!(r < self.rows && i < self.cols);
        let first = r - r % 4;
        let w = width(self.rows - first);
        self.a[first * self.cols.next_multiple_of(BLOCK) + i * w + r - first]
    }

    /// `out[r] += dot(row r, x)`.
    pub fn add_to(&self, x: &[f64], out: &mut [f64]) {
        assert!(x.len() == self.cols && out.len() == self.rows);
        if self.cols == 0 {
            // `+= 0.0`, as with `dot`
            out.iter_mut().for_each(|o| *o += 0.0);
            return;
        }
        let (blocks, rest) = x.as_chunks::<BLOCK>();
        let mut last = [0.0; BLOCK];
        last[..rest.len()].copy_from_slice(rest);
        let last = if rest.is_empty() { None } else { Some(&last) };
        let full = self.cols.next_multiple_of(BLOCK);
        let mut a = &self.a[..];
        let mut out = out;
        while !out.is_empty() {
            let w = width(out.len());
            let (group, more) = a.split_at(w * full);
            let (o, others) = out.split_at_mut(w.min(out.len()));
            match w {
                1 => group_of::<1>(group, blocks, last, o),
                2 => group_of::<2>(group, blocks, last, o),
                _ => group_of::<4>(group, blocks, last, o),
            }
            (a, out) = (more, others);
        }
    }
}

#[inline]
fn group_of<const W: usize>(
    a: &[f64],
    blocks: &[[f64; BLOCK]],
    last: Option<&[f64; BLOCK]>,
    out: &mut [f64],
) {
    let mut s = [[0.0f64; W]; BLOCK];
    let (a, _) = a.as_chunks::<W>();
    let (a, _) = a.as_chunks::<BLOCK>();
    for (a, x) in a.iter().zip(blocks.iter().chain(last)) {
        for i in 0..BLOCK {
            for r in 0..W {
                s[i][r] += a[i][r] * x[i];
            }
        }
    }
    let mut sum = [0.0; W];
    for r in 0..W {
        sum[r] = ((s[0][r] + s[4][r]) + (s[2][r] + s[6][r]))
            + ((s[1][r] + s[5][r]) + (s[3][r] + s[7][r]));
    }
    for (o, v) in out.iter_mut().zip(sum) {
        *o += v;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::linalg::dot;

    #[test]
    fn single_values() {
        for rows in 1..11 {
            for cols in [1, 7, 8, 19] {
                let value = |r: usize, i: usize| (100 * r + i) as f64;
                let m = Packed::new(rows, cols, value);
                for r in 0..rows {
                    for i in 0..cols {
                        assert_eq!(m.at(r, i), value(r, i), "{rows} {cols}");
                    }
                }
            }
        }
    }

    #[test]
    fn the_bits_are_those_of_dot() {
        let mut seed = 7u64;
        let mut next = || {
            seed = seed.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(11);
            let v = (seed >> 11) as f64 / (1u64 << 53) as f64 - 0.5;
            // some signed zeros and very different sizes
            match seed >> 61 {
                0 => 0.0 * v,
                1 => v * 1e-20,
                _ => v,
            }
        };
        for rows in 0..=9 {
            for cols in 0..=26 {
                let a: Vec<f64> = (0..rows * cols).map(|_| next()).collect();
                let x: Vec<f64> = (0..cols).map(|_| next()).collect();
                let start: Vec<f64> = (0..rows).map(|_| next()).collect();
                let mut out = start.clone();
                Packed::new(rows, cols, |r, i| a[r * cols + i]).add_to(&x, &mut out);
                for r in 0..rows {
                    let want = start[r] + dot(&a[r * cols..(r + 1) * cols], &x);
                    assert_eq!(out[r].to_bits(), want.to_bits(), "{rows} x {cols}, row {r}");
                }
            }
        }
    }
}

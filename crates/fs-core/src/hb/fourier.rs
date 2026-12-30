//! Fourier transform on the product grid of `.hb`: radix 2 (Cooley and Tukey 1965) per axis,
//! twiddles from fs-libm, plain products (no fused multiply-add): the same bits everywhere.

use fs_lu::C64;

pub(crate) struct Fourier {
    grid: Vec<usize>,
    /// Per axis: the columns (indices of the later axes, as one number) with a used line, as
    /// ranges.
    used: Vec<Vec<(usize, usize)>>,
    /// Per axis and step (parts of `len` = 2, 4, .. `n`): `exp(-2 pi j m / len)`, `m < len / 2`.
    tw: Vec<Vec<C64>>,
}

pub(crate) fn mul(a: C64, b: C64) -> C64 {
    C64::new(a.re * b.re - a.im * b.im, a.re * b.im + a.im * b.re)
}

/// The order of the digits backwards, for rows of `width` values.
fn backwards(x: &mut [C64], width: usize) {
    let n = x.len() / width;
    let mut j = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            if width == 1 {
                x.swap(i, j);
            } else {
                let (lo, hi) = x.split_at_mut(j * width);
                lo[i * width..(i + 1) * width].swap_with_slice(&mut hi[..width]);
            }
        }
    }
}

fn turned<const INV: bool>(w: C64) -> C64 {
    C64::new(w.re, if INV { -w.im } else { w.im })
}

/// `(a + b w, a - b w)`.
#[inline(always)]
fn two(a: C64, b: C64, w: C64) -> (C64, C64) {
    let b = mul(b, w);
    (
        C64::new(a.re + b.re, a.im + b.im),
        C64::new(a.re - b.re, a.im - b.im),
    )
}

/// `x` in four equal parts.
fn quarters(x: &mut [C64]) -> [&mut [C64]; 4] {
    let (lo, hi) = x.split_at_mut(x.len() / 2);
    let ((a, b), (c, d)) = (lo.split_at_mut(lo.len() / 2), hi.split_at_mut(hi.len() / 2));
    [a, b, c, d]
}

/// Radix 2, two steps in one pass over the values: the products and sums are those of one step
/// after the other. `tw`: the twiddles of every step, `n / 2` of them for the parts of `n`,
/// from `n / 2 - 1` on.
fn fft<const INV: bool>(x: &mut [C64], tw: &[C64]) {
    let n = x.len();
    backwards(x, 1);
    let mut half = 1;
    if n.trailing_zeros() % 2 == 1 {
        let w = turned::<INV>(tw[0]);
        for p in x.chunks_exact_mut(2) {
            (p[0], p[1]) = two(p[0], p[1], w);
        }
        half = 2;
    }
    while half < n {
        let (w1, w2) = (&tw[half - 1..][..half], &tw[2 * half - 1..][..2 * half]);
        let (w2, w3) = w2.split_at(half);
        for part in x.chunks_exact_mut(4 * half) {
            let [a, b, c, d] = quarters(part);
            let of = (a.iter_mut().zip(b)).zip(c.iter_mut().zip(d));
            for (((a, b), (c, d)), ((w1, w2), w3)) in of.zip(w1.iter().zip(w2).zip(w3)) {
                let w = turned::<INV>(*w1);
                let ((p, q), (r, s)) = (two(*a, *b, w), two(*c, *d, w));
                (*a, *c) = two(p, r, turned::<INV>(*w2));
                (*b, *d) = two(q, s, turned::<INV>(*w3));
            }
        }
        half *= 4;
    }
}

/// [`fft`] along the first of two axes: `x` holds `n` rows of `width` values. Only the columns
/// `cols` are transformed, the others left as they are.
fn fft_rows<const INV: bool>(x: &mut [C64], width: usize, cols: &[(usize, usize)], tw: &[C64]) {
    let n = x.len() / width;
    backwards(x, width);
    let mut half = 1;
    if n.trailing_zeros() % 2 == 1 {
        let w = turned::<INV>(tw[0]);
        for part in x.chunks_exact_mut(2 * width) {
            let (p, q) = part.split_at_mut(width);
            for &(c0, c1) in cols {
                for (p, q) in p[c0..c1].iter_mut().zip(&mut q[c0..c1]) {
                    (*p, *q) = two(*p, *q, w);
                }
            }
        }
        half = 2;
    }
    while half < n {
        for part in x.chunks_exact_mut(4 * half * width) {
            let [a, b, c, d] = quarters(part).map(|x| x.chunks_exact_mut(width));
            for (m, ((a, b), (c, d))) in a.zip(b).zip(c.zip(d)).enumerate() {
                let w1 = turned::<INV>(tw[half - 1 + m]);
                let w2 = turned::<INV>(tw[2 * half - 1 + m]);
                let w3 = turned::<INV>(tw[3 * half - 1 + m]);
                for &(c0, c1) in cols {
                    let ab = a[c0..c1].iter_mut().zip(&mut b[c0..c1]);
                    let cd = c[c0..c1].iter_mut().zip(&mut d[c0..c1]);
                    for ((a, b), (c, d)) in ab.zip(cd) {
                        let ((p, q), (r, s)) = (two(*a, *b, w1), two(*c, *d, w1));
                        (*a, *c) = two(p, r, w2);
                        (*b, *d) = two(q, s, w3);
                    }
                }
            }
        }
        half *= 4;
    }
}

impl Fourier {
    /// `order`: the largest index used per axis.
    pub fn new(grid: &[usize], order: &[u32]) -> Fourier {
        let tw = grid
            .iter()
            .map(|&n| {
                assert!(n.is_power_of_two());
                let all: Vec<C64> = (0..n / 2)
                    .map(|m| {
                        // first octant only, the rest by symmetry (exact at the axes)
                        let q = n / 4;
                        let base = |m: usize| {
                            let a = 2.0 * std::f64::consts::PI * m as f64 / n as f64;
                            if 8 * m <= n {
                                (fs_libm::cos(a), fs_libm::sin(a))
                            } else {
                                let b =
                                    2.0 * std::f64::consts::PI * (q as f64 - m as f64) / n as f64;
                                (fs_libm::sin(b), fs_libm::cos(b))
                            }
                        };
                        if q == 0 || m <= q {
                            let (c, s) = base(m);
                            C64::new(c, -s)
                        } else {
                            let (c, s) = base(n / 2 - m);
                            C64::new(-c, -s)
                        }
                    })
                    .collect();
                (0..n.trailing_zeros())
                    .flat_map(|s| all.iter().step_by(n >> (s + 1)).copied())
                    .collect()
            })
            .collect();
        let used = (1..=grid.len())
            .map(|a| {
                let (later, top) = (&grid[a..], &order[a..]);
                let mut r: Vec<(usize, usize)> = Vec::new();
                for c in 0..later.iter().product() {
                    let mut rest = c;
                    let hit = later.iter().zip(top).rev().all(|(&n, &o)| {
                        let k = rest % n;
                        rest /= n;
                        k.min(n - k) <= o as usize
                    });
                    match r.last_mut() {
                        Some((_, end)) if hit && *end == c => *end += 1,
                        _ if hit => r.push((c, c + 1)),
                        _ => {}
                    }
                }
                r
            })
            .collect();
        Fourier {
            grid: grid.to_vec(),
            used,
            tw,
        }
    }

    /// One axis, in place, unscaled; `all`: every column, else the used ones.
    fn axis(&self, a: usize, x: &mut [C64], inverse: bool, all: bool) {
        let stride: usize = self.grid[a + 1..].iter().product();
        let every = [(0, stride)];
        let cols = if all { &every } else { &self.used[a][..] };
        for b in x.chunks_exact_mut(self.grid[a] * stride) {
            match (stride == 1, inverse) {
                (true, false) => fft::<false>(b, &self.tw[a]),
                (true, true) => fft::<true>(b, &self.tw[a]),
                (false, false) => fft_rows::<false>(b, stride, cols, &self.tw[a]),
                (false, true) => fft_rows::<true>(b, stride, cols, &self.tw[a]),
            }
        }
    }

    fn mean(x: &mut [C64]) {
        let s = 1.0 / x.len() as f64; // a power of two: exact
        for v in x.iter_mut() {
            *v = C64::new(v.re * s, v.im * s);
        }
    }

    /// `X[k] = mean over the samples of x exp(-j k theta)`.
    pub fn forward(&self, x: &mut [C64]) {
        for a in (0..self.grid.len()).rev() {
            self.axis(a, x, false, true);
        }
        Self::mean(x);
    }

    /// [`Fourier::forward`], right only at the used lines.
    pub fn forward_used(&self, x: &mut [C64]) {
        for a in (0..self.grid.len()).rev() {
            self.axis(a, x, false, false);
        }
        Self::mean(x);
    }

    /// `x[j] = sum X[k] exp(+j k theta_j)`; `X` is zero except at the used lines.
    pub fn inverse(&self, x: &mut [C64]) {
        for a in 0..self.grid.len() {
            self.axis(a, x, true, false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fs_lu::Scalar;

    /// Two steps per pass give the bits of the textbook loop.
    #[test]
    fn same_bits_as_step_by_step() {
        for bits in 0..8 {
            let n = 1usize << bits;
            let f = Fourier::new(&[n], &[n as u32]);
            let x: Vec<C64> = (0..n)
                .map(|i| C64::new(0.1 + ((i * 7) % 11) as f64, 1.0 / (3 + (i * 5) % 13) as f64))
                .collect();
            for inverse in [false, true] {
                let mut slow = x.clone();
                backwards(&mut slow, 1);
                let mut half = 1;
                while half < n {
                    for s in (0..n).step_by(2 * half) {
                        for m in 0..half {
                            let mut w = f.tw[0][half - 1 + m];
                            if inverse {
                                w.im = -w.im;
                            }
                            (slow[s + m], slow[s + m + half]) =
                                two(slow[s + m], slow[s + m + half], w);
                        }
                    }
                    half *= 2;
                }
                let mut fast = x.clone();
                f.axis(0, &mut fast, inverse, true);
                // three columns of it, the middle one left as it is
                let mut rows: Vec<C64> = x.iter().flat_map(|&x| [x; 3]).collect();
                let cols = [(0, 1), (2, 3)];
                if inverse {
                    fft_rows::<true>(&mut rows, 3, &cols, &f.tw[0]);
                } else {
                    fft_rows::<false>(&mut rows, 3, &cols, &f.tw[0]);
                }
                for (i, a) in slow.iter().enumerate() {
                    for b in [fast[i], rows[3 * i], rows[3 * i + 2]] {
                        assert_eq!(
                            (a.re.to_bits(), a.im.to_bits()),
                            (b.re.to_bits(), b.im.to_bits())
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn against_the_sum() {
        let grid = [4usize, 8];
        let f = Fourier::new(&grid, &[2, 4]);
        let x: Vec<C64> = (0..32)
            .map(|i| C64::new(((i * 7) % 11) as f64 - 4.0, ((i * 5) % 13) as f64))
            .collect();
        let mut y = x.clone();
        f.forward(&mut y);
        for k0 in 0..4 {
            for k1 in 0..8 {
                let (mut re, mut im) = (0.0, 0.0);
                for j0 in 0..4 {
                    for j1 in 0..8 {
                        let a = -2.0
                            * std::f64::consts::PI
                            * ((k0 * j0) as f64 / 4.0 + (k1 * j1) as f64 / 8.0);
                        let v = x[j0 * 8 + j1];
                        re += v.re * fs_libm::cos(a) - v.im * fs_libm::sin(a);
                        im += v.re * fs_libm::sin(a) + v.im * fs_libm::cos(a);
                    }
                }
                let got = y[k0 * 8 + k1];
                assert!((got.re - re / 32.0).abs() < 1e-14 && (got.im - im / 32.0).abs() < 1e-14);
            }
        }
        // the used lines alone, there and back
        let g = Fourier::new(&grid, &[1, 2]);
        let mut u = x.clone();
        g.forward_used(&mut u);
        let mut only = vec![C64::ZERO; 32];
        for k0 in [0, 1, 3] {
            for k1 in [0, 1, 2, 6, 7] {
                let p = k0 * 8 + k1;
                assert_eq!((u[p].re, u[p].im), (y[p].re, y[p].im));
                only[p] = u[p];
            }
        }
        let mut full = only.clone();
        g.inverse(&mut only);
        f.inverse(&mut full);
        for (a, b) in only.iter().zip(&full) {
            assert_eq!((a.re, a.im), (b.re, b.im));
        }
        f.inverse(&mut y);
        for (a, b) in x.iter().zip(&y) {
            assert!((a.re - b.re).abs() < 1e-13 && (a.im - b.im).abs() < 1e-13);
        }
    }
}

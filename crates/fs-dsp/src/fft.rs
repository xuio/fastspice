//! Radix-2 complex FFT with cached plans.
//!
//! The transform is the iterative decimation-in-time radix-2 FFT (forward, e^-j) that fs-emi and
//! the web view used before: bit-reversal permutation, then stages of length 2, 4, ...
//! n. The reference loop updates the twiddle of a stage by the recurrence
//! `c_{j+1} = c_j * w` (w = e^(-j 2 pi / len), from fs-libm's cos / sin) inside the butterfly
//! loop. A [`FftPlan`] stores exactly those recurrence values per stage (computed once, by the
//! same operations in the same order), so a planned transform performs the same floating-point
//! operations on the same operands as the reference and gives bit-identical results
//! ([`fft_reference`] is kept for the tests), while the butterfly loop has no loop-carried
//! dependency (it vectorises) and the twiddles are reused across transforms of one size.

use std::f64::consts::PI;
use std::sync::Arc;

/// Twiddles of all stages of one transform size (see the module doc).
#[derive(Debug)]
pub struct FftPlan {
    n: usize,
    /// Stage of length `len` (half = len / 2) starts at offset `half - 1`: 1 + 2 + ... = n - 1
    /// values in total.
    twr: Box<[f64]>,
    twi: Box<[f64]>,
}

impl FftPlan {
    /// The plan for length `n` (a power of two, >= 1).
    pub fn new(n: usize) -> FftPlan {
        assert!(n.is_power_of_two(), "FFT length must be a power of two");
        let mut twr = Vec::with_capacity(n.saturating_sub(1));
        let mut twi = Vec::with_capacity(n.saturating_sub(1));
        let mut len = 2;
        while len <= n {
            let ang = (-2.0 * PI) / len as f64;
            let wr = fs_libm::cos(ang);
            let wi = fs_libm::sin(ang);
            let mut cr = 1.0;
            let mut ci = 0.0;
            for _ in 0..len / 2 {
                twr.push(cr);
                twi.push(ci);
                let nr = cr * wr - ci * wi;
                ci = cr * wi + ci * wr;
                cr = nr;
            }
            len <<= 1;
        }
        FftPlan {
            n,
            twr: twr.into_boxed_slice(),
            twi: twi.into_boxed_slice(),
        }
    }

    /// Transform length.
    pub fn len(&self) -> usize {
        self.n
    }

    /// Always false (a plan has at least one point); with [`FftPlan::len`] for clippy.
    pub fn is_empty(&self) -> bool {
        self.n == 0
    }

    /// In-place forward transform of (re, im), both of the plan's length.
    pub fn forward(&self, re: &mut [f64], im: &mut [f64]) {
        let n = self.n;
        assert!(
            re.len() == n && im.len() == n,
            "FFT input length does not match the plan"
        );
        bit_reverse(re, im);
        let mut half = 1;
        while half < n {
            let len = 2 * half;
            let twr = &self.twr[half - 1..len - 1];
            let twi = &self.twi[half - 1..len - 1];
            for (rb, ib) in re.chunks_exact_mut(len).zip(im.chunks_exact_mut(len)) {
                let (ra, rb) = rb.split_at_mut(half);
                let (ia, ib) = ib.split_at_mut(half);
                for j in 0..half {
                    let (cr, ci) = (twr[j], twi[j]);
                    let tr = rb[j] * cr - ib[j] * ci;
                    let ti = rb[j] * ci + ib[j] * cr;
                    rb[j] = ra[j] - tr;
                    ib[j] = ia[j] - ti;
                    ra[j] += tr;
                    ia[j] += ti;
                }
            }
            half = len;
        }
    }
}

/// The bit-reversal permutation of the reference loop (same swaps).
fn bit_reverse(re: &mut [f64], im: &mut [f64]) {
    let n = re.len();
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
}

/// Largest plan [`plan`] caches (2^22 points: 64 MB of twiddles); larger sizes get a fresh plan.
const CACHE_MAX_N: usize = 1 << 22;

static CACHE: crate::cache::Lru<usize, FftPlan> = crate::cache::Lru::new();

/// The shared plan for length `n` (power of two): process-wide cache of the most recently used
/// sizes, safe to call from any thread.
pub fn plan(n: usize) -> Arc<FftPlan> {
    if n > CACHE_MAX_N {
        return Arc::new(FftPlan::new(n));
    }
    CACHE.get_or_insert(n, || FftPlan::new(n))
}

/// In-place forward FFT (e^-j) of (re, im), same power-of-two length, with the cached plan.
/// Bit-identical to [`fft_reference`].
pub fn fft_in_place(re: &mut [f64], im: &mut [f64]) {
    let n = re.len();
    assert!(
        n == im.len() && n.is_power_of_two(),
        "FFT length must be a power of two"
    );
    plan(n).forward(re, im);
}

/// The reference loop (twiddle recurrence inside the butterflies): the definition the planned
/// transform reproduces bit for bit. For tests and benchmarks.
pub fn fft_reference(re: &mut [f64], im: &mut [f64]) {
    let n = re.len();
    assert!(
        n == im.len() && n.is_power_of_two(),
        "FFT length must be a power of two"
    );
    bit_reverse(re, im);
    let mut len = 2;
    while len <= n {
        let ang = (-2.0 * PI) / len as f64;
        let wr = fs_libm::cos(ang);
        let wi = fs_libm::sin(ang);
        let half = len / 2;
        let mut i = 0;
        while i < n {
            let mut cr = 1.0;
            let mut ci = 0.0;
            for j in 0..half {
                let a = i + j;
                let b = a + half;
                let tr = re[b] * cr - im[b] * ci;
                let ti = re[b] * ci + im[b] * cr;
                re[b] = re[a] - tr;
                im[b] = im[a] - ti;
                re[a] += tr;
                im[a] += ti;
                let nr = cr * wr - ci * wi;
                ci = cr * wi + ci * wr;
                cr = nr;
            }
            i += len;
        }
        len <<= 1;
    }
}

/// Smallest power of two >= n, clamped to [min, max] (min and max powers of two).
pub fn next_pow2(n: f64, min: usize, max: usize) -> usize {
    let mut p = min;
    while (p as f64) < n && p < max {
        p <<= 1;
    }
    p
}

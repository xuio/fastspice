//! Tb1 kernels of the block LU: a register-tiled
//! multiply-accumulate that keeps every entry's fma chain in Tb0's order, so Tb1 == Tb0 bit for
//! bit. Only the loop order across entries changes: an MR x NR tile of accumulators is loaded,
//! continued over k ascending (`acc = fma(A(a,k), B(k,b), acc)`, one rounding per step exactly as
//! the scalar chain) and stored back. fma is exactly commutative in its multiplicands, so a
//! transposed call (A and B exchanged) is the same chain. Safe Rust.
//!
//! The kernels are written with the explicit vector lanes of `fs_libm::lanes` ([`Vx`], [`W2`]),
//! not as scalar loops left to the auto-vectorizer: with a PGO profile that never (or hardly)
//! runs the block path, LLVM treats these loops as cold or short and keeps them scalar with a
//! bounds check per element (+16 % instructions on a large RC grid).
#![forbid(unsafe_code)]

use fs_libm::lanes::{Lanes, S1, W2};

/// The widest lanes with a register type on this target: AVX2 `4 x f64`, else [`W2`] (NEON
/// `2 x f64` on AArch64; `W4` is a plain array there, left to the auto-vectorizer).
#[cfg(all(
    target_arch = "x86_64",
    target_feature = "avx2",
    target_feature = "fma"
))]
type Vx = fs_libm::lanes::W4;
#[cfg(not(all(
    target_arch = "x86_64",
    target_feature = "avx2",
    target_feature = "fma"
)))]
type Vx = W2;
/// f64 per [`Vx`] vector.
const VN: usize = <Vx as Lanes>::N;

/// Rows of a register tile.
const MR: usize = 8;
/// Columns of a register tile.
const NR: usize = 4;
/// k extent of one pass (the accumulators are stored and reloaded between passes; the chain
/// order is unchanged).
const KC: usize = 256;
/// Columns of one pass (B block of KC x NC stays in cache across the row tiles).
const NC: usize = 128;

/// Packed path (large products): rows per A block, k per pass, columns per B block.
const MC: usize = 64;
const KCP: usize = 256;
const NCP: usize = 512;
/// Products with all three extents at least this large use the packed path (the packing is
/// amortized over the other two extents).
const PACK_MIN: usize = 64;

/// `C(a, b)` stored at `c[ro[a] + co[b]]` continues its chain over `k = 0..kk` ascending:
/// `C = fma(A(a, k), B(k, b), C)` with `A(a, k) = a[a + k * lda]`, `B(k, b) = b[k * ldb + b]`.
/// `ro` must be strictly ascending; the (a, b) positions must be distinct (`a` and `b` are
/// separate slices, so they cannot alias `c`).
pub(crate) fn gemm(
    c: &mut [f64],
    ro: &[usize],
    co: &[usize],
    a: &[f64],
    lda: usize,
    b: &[f64],
    ldb: usize,
    kk: usize,
) {
    let (m, n) = (ro.len(), co.len());
    if kk == 0 || m == 0 || n == 0 {
        return;
    }
    if kk >= PACK_MIN && m >= PACK_MIN && n >= PACK_MIN {
        return gemm_packed(c, ro, co, a, lda, b, ldb, kk);
    }
    let mut k0 = 0;
    while k0 < kk {
        let kc = (kk - k0).min(KC);
        let ak = &a[k0 * lda..];
        let bk = &b[k0 * ldb..];
        let mut n0 = 0;
        while n0 < n {
            let nc = (n - n0).min(NC);
            let mut a0 = 0;
            while a0 < m {
                let mr = m - a0;
                if mr >= MR {
                    row_tiles::<Vx, { MR / VN }, MR>(
                        c,
                        ro,
                        &co[n0..n0 + nc],
                        ak,
                        lda,
                        &bk[n0..],
                        ldb,
                        kc,
                        a0,
                    );
                    a0 += MR;
                } else if mr >= 4 {
                    row_tiles::<Vx, { 4 / VN }, 4>(
                        c,
                        ro,
                        &co[n0..n0 + nc],
                        ak,
                        lda,
                        &bk[n0..],
                        ldb,
                        kc,
                        a0,
                    );
                    a0 += 4;
                } else if mr >= 2 {
                    row_tiles::<W2, 1, 2>(c, ro, &co[n0..n0 + nc], ak, lda, &bk[n0..], ldb, kc, a0);
                    a0 += 2;
                } else {
                    row_tiles::<S1, 1, 1>(c, ro, &co[n0..n0 + nc], ak, lda, &bk[n0..], ldb, kc, a0);
                    a0 += 1;
                }
            }
            n0 += nc;
        }
        k0 += kc;
    }
}

/// One row tile of R = V * L::N rows over all columns.
#[inline(always)]
fn row_tiles<L: Lanes, const V: usize, const R: usize>(
    c: &mut [f64],
    ro: &[usize],
    co: &[usize],
    a: &[f64],
    lda: usize,
    b: &[f64],
    ldb: usize,
    kk: usize,
    a0: usize,
) {
    let ro: &[usize; R] = ro[a0..a0 + R].try_into().unwrap();
    let a = &a[a0..];
    let n = co.len();
    let mut b0 = 0;
    while b0 < n {
        let nr = n - b0;
        if nr >= NR {
            tile::<L, V, R, NR>(
                c,
                ro,
                co[b0..b0 + NR].try_into().unwrap(),
                a,
                lda,
                &b[b0..],
                ldb,
                kk,
            );
            b0 += NR;
        } else if nr >= 2 {
            tile::<L, V, R, 2>(
                c,
                ro,
                co[b0..b0 + 2].try_into().unwrap(),
                a,
                lda,
                &b[b0..],
                ldb,
                kk,
            );
            b0 += 2;
        } else {
            tile::<L, V, R, 1>(
                c,
                ro,
                co[b0..b0 + 1].try_into().unwrap(),
                a,
                lda,
                &b[b0..],
                ldb,
                kk,
            );
            b0 += 1;
        }
    }
}

/// The register tile: C columns of V vectors of L::N rows (R = V * L::N).
#[inline(always)]
fn tile<L: Lanes, const V: usize, const R: usize, const C: usize>(
    c: &mut [f64],
    ro: &[usize; R],
    co: &[usize; C],
    a: &[f64],
    lda: usize,
    b: &[f64],
    ldb: usize,
    kk: usize,
) {
    const { assert!(R == V * L::N) };
    let mut t = [[L::splat(0.0); V]; C];
    // rows ascending and distinct: contiguous iff the span is R - 1 (vector loads and stores)
    let contig = ro[R - 1] == ro[0] + (R - 1);
    if contig {
        for j in 0..C {
            t[j] = load::<L, V, R>(c[ro[0] + co[j]..ro[0] + co[j] + R].try_into().unwrap());
        }
    } else {
        for j in 0..C {
            t[j] = load::<L, V, R>(&core::array::from_fn(|i| c[ro[i] + co[j]]));
        }
    }
    for k in 0..kk {
        let ak: &[f64; R] = a[k * lda..k * lda + R].try_into().unwrap();
        let bk: &[f64; C] = b[k * ldb..k * ldb + C].try_into().unwrap();
        step::<L, V, C>(&mut t, &load::<L, V, R>(ak), bk);
    }
    if contig {
        for j in 0..C {
            store::<L, V>(&t[j], &mut c[ro[0] + co[j]..ro[0] + co[j] + R]);
        }
    } else {
        for j in 0..C {
            let mut tj = [0.0f64; R];
            store::<L, V>(&t[j], &mut tj);
            for i in 0..R {
                c[ro[i] + co[j]] = tj[i];
            }
        }
    }
}

/// V vectors from R = V * L::N consecutive values.
#[inline(always)]
fn load<L: Lanes, const V: usize, const R: usize>(s: &[f64; R]) -> [L::F; V] {
    let mut v = [L::splat(0.0); V];
    for i in 0..V {
        v[i] = L::load(&s[i * L::N..]);
    }
    v
}

/// The V vectors into `s[0..V * L::N]`.
#[inline(always)]
fn store<L: Lanes, const V: usize>(v: &[L::F; V], s: &mut [f64]) {
    for i in 0..V {
        L::store(v[i], &mut s[i * L::N..]);
    }
}

/// One k of a tile: `t[j] = fma(ak, bk[j], t[j])`.
#[inline(always)]
fn step<L: Lanes, const V: usize, const C: usize>(
    t: &mut [[L::F; V]; C],
    ak: &[L::F; V],
    bk: &[f64; C],
) {
    for j in 0..C {
        let bj = L::splat(bk[j]);
        for i in 0..V {
            t[j][i] = L::fma(ak[i], bj, t[j][i]);
        }
    }
}

/// `y[i] = fma(a[i], x, y[i])` for every i (`a` and `y` of the same length).
#[inline(always)]
pub(crate) fn axpy(y: &mut [f64], a: &[f64], x: f64) {
    assert!(y.len() == a.len(), "axpy lengths");
    let vx = Vx::splat(x);
    let (mut yc, mut ac) = (y.chunks_exact_mut(16), a.chunks_exact(16));
    for (yy, aa) in (&mut yc).zip(&mut ac) {
        let yy: &mut [f64; 16] = yy.try_into().unwrap();
        let av = load::<Vx, { 16 / VN }, 16>(aa.try_into().unwrap());
        let mut t = load::<Vx, { 16 / VN }, 16>(yy);
        for i in 0..16 / VN {
            t[i] = Vx::fma(av[i], vx, t[i]);
        }
        store::<Vx, { 16 / VN }>(&t, yy);
    }
    let (yr, ar) = (yc.into_remainder(), ac.remainder());
    let (mut yc, mut ac) = (yr.chunks_exact_mut(VN), ar.chunks_exact(VN));
    for (yy, aa) in (&mut yc).zip(&mut ac) {
        Vx::store(Vx::fma(Vx::load(aa), vx, Vx::load(yy)), yy);
    }
    for (yy, &aa) in yc.into_remainder().iter_mut().zip(ac.remainder()) {
        *yy = fs_libm::fma(aa, x, *yy);
    }
}

/// `y[i] = f(y[i], a[i])` for every i; returns (every result finite, the largest |result|, at
/// least `m0`). The maximum is exact and independent of the order while all results are finite;
/// with a non-finite result only the first value of the pair is meaningful.
#[inline(always)]
fn map_check(
    y: &mut [f64],
    a: &[f64],
    m0: f64,
    fv: impl Fn(<Vx as Lanes>::F, <Vx as Lanes>::F) -> <Vx as Lanes>::F,
    fs: impl Fn(f64, f64) -> f64,
) -> (bool, f64) {
    assert!(y.len() == a.len(), "map_check lengths");
    let (mut ok, mut max) = (true, m0);
    let nv = y.len() & !7;
    let (yv, yr) = y.split_at_mut(nv);
    let (av, ar) = a.split_at(nv);
    if nv > 0 {
        let mut m = [Vx::splat(m0); 8 / VN];
        // fmax(m, |v|) is `m > |v| ? m : |v|`: a NaN is replaced by the next value, so the finite
        // test is kept apart from the maximum
        let inf = Vx::splat(f64::INFINITY);
        let mut fin = Vx::eq(inf, inf);
        for (yy, aa) in yv.chunks_exact_mut(8).zip(av.chunks_exact(8)) {
            let yy: &mut [f64; 8] = yy.try_into().unwrap();
            let av = load::<Vx, { 8 / VN }, 8>(aa.try_into().unwrap());
            let mut v = load::<Vx, { 8 / VN }, 8>(yy);
            for i in 0..8 / VN {
                v[i] = fv(v[i], av[i]);
                let b = Vx::abs(v[i]);
                fin = Vx::mand(fin, Vx::lt(b, inf));
                m[i] = Vx::fmax(m[i], b);
            }
            store::<Vx, { 8 / VN }>(&v, yy);
        }
        ok = Vx::all(fin);
        for v in m {
            for k in 0..VN {
                max = fs_spec::fmax(max, Vx::get(v, k));
            }
        }
    }
    for (yy, &aa) in yr.iter_mut().zip(ar) {
        let v = fs(*yy, aa);
        ok &= v.is_finite();
        max = fs_spec::fmax(max, v.abs());
        *yy = v;
    }
    (ok, max)
}

/// `y[i] = a[i] - y[i]` ([`map_check`]).
#[inline(always)]
pub(crate) fn rsub(y: &mut [f64], a: &[f64], m0: f64) -> (bool, f64) {
    map_check(y, a, m0, |y, a| a - y, |y, a| a - y)
}

/// `y[i] = y[i] * x` for every i; returns whether every result is finite.
#[inline(always)]
pub(crate) fn scale(y: &mut [f64], x: f64) -> bool {
    let mut ok = true;
    let nv = y.len() & !7;
    let (yv, yr) = y.split_at_mut(nv);
    if nv > 0 {
        let (vx, inf) = (Vx::splat(x), Vx::splat(f64::INFINITY));
        let mut fin = Vx::eq(inf, inf);
        for yy in yv.chunks_exact_mut(8) {
            let yy: &mut [f64; 8] = yy.try_into().unwrap();
            let mut v = load::<Vx, { 8 / VN }, 8>(yy);
            for i in 0..8 / VN {
                v[i] = v[i] * vx;
                fin = Vx::mand(fin, Vx::lt(Vx::abs(v[i]), inf));
            }
            store::<Vx, { 8 / VN }>(&v, yy);
        }
        ok = Vx::all(fin);
    }
    for yy in yr {
        let v = *yy * x;
        ok &= v.is_finite();
        *yy = v;
    }
    ok
}

/// [`gemm`] with A and B copied into contiguous micro-panels (BLIS-like loop nest: B block in
/// cache, A block in L2, one MR x NR register tile per micro-kernel call). Padding lanes of the
/// panels are zero and their results are discarded; every real entry's chain is unchanged.
fn gemm_packed(
    c: &mut [f64],
    ro: &[usize],
    co: &[usize],
    a: &[f64],
    lda: usize,
    b: &[f64],
    ldb: usize,
    kk: usize,
) {
    let (m, n) = (ro.len(), co.len());
    let mut bpk = vec![0.0f64; KCP * NCP.min(n.div_ceil(NR) * NR)];
    let mut apk = vec![0.0f64; KCP * MC.min(m.div_ceil(MR) * MR)];
    let mut j0 = 0;
    while j0 < n {
        let nc = (n - j0).min(NCP);
        let njp = nc.div_ceil(NR);
        let mut k0 = 0;
        while k0 < kk {
            let kc = (kk - k0).min(KCP);
            for jp in 0..njp {
                let pan = &mut bpk[jp * kc * NR..(jp + 1) * kc * NR];
                let jb = j0 + jp * NR;
                let w = (n - jb).min(NR);
                for k in 0..kc {
                    let src = &b[(k0 + k) * ldb + jb..(k0 + k) * ldb + jb + w];
                    let dst = &mut pan[k * NR..k * NR + NR];
                    dst[..w].copy_from_slice(src);
                    dst[w..].fill(0.0);
                }
            }
            let mut i0 = 0;
            while i0 < m {
                let mc = (m - i0).min(MC);
                let nip = mc.div_ceil(MR);
                for ip in 0..nip {
                    let pan = &mut apk[ip * kc * MR..(ip + 1) * kc * MR];
                    let ib = i0 + ip * MR;
                    let h = (m - ib).min(MR);
                    for k in 0..kc {
                        let src = &a[ib + (k0 + k) * lda..ib + (k0 + k) * lda + h];
                        let dst = &mut pan[k * MR..k * MR + MR];
                        dst[..h].copy_from_slice(src);
                        dst[h..].fill(0.0);
                    }
                }
                for jp in 0..njp {
                    let jb = j0 + jp * NR;
                    let cj = &co[jb..(jb + NR).min(n)];
                    let bpan = &bpk[jp * kc * NR..(jp + 1) * kc * NR];
                    for ip in 0..nip {
                        let ib = i0 + ip * MR;
                        let ri = &ro[ib..(ib + MR).min(m)];
                        ukernel(c, ri, cj, &apk[ip * kc * MR..(ip + 1) * kc * MR], bpan, kc);
                    }
                }
                i0 += mc;
            }
            k0 += kc;
        }
        j0 += nc;
    }
}

/// One MR x NR tile from packed panels; only the `ro.len() x co.len()` real entries are loaded
/// and stored.
#[inline(always)]
fn ukernel(c: &mut [f64], ro: &[usize], co: &[usize], ap: &[f64], bp: &[f64], kc: usize) {
    let mut t = [[Vx::splat(0.0); MR / VN]; NR];
    let contig = ro.len() == MR && ro[MR - 1] == ro[0] + (MR - 1);
    if contig {
        for (j, &cj) in co.iter().enumerate() {
            t[j] = load::<Vx, { MR / VN }, MR>(c[ro[0] + cj..ro[0] + cj + MR].try_into().unwrap());
        }
    } else {
        for (j, &cj) in co.iter().enumerate() {
            let mut tj = [0.0f64; MR];
            for (x, &ri) in tj.iter_mut().zip(ro) {
                *x = c[ri + cj];
            }
            t[j] = load::<Vx, { MR / VN }, MR>(&tj);
        }
    }
    for k in 0..kc {
        let av: &[f64; MR] = ap[k * MR..k * MR + MR].try_into().unwrap();
        let bv: &[f64; NR] = bp[k * NR..k * NR + NR].try_into().unwrap();
        step::<Vx, { MR / VN }, NR>(&mut t, &load::<Vx, { MR / VN }, MR>(av), bv);
    }
    if contig {
        for (j, &cj) in co.iter().enumerate() {
            store::<Vx, { MR / VN }>(&t[j], &mut c[ro[0] + cj..ro[0] + cj + MR]);
        }
    } else {
        for (j, &cj) in co.iter().enumerate() {
            let mut tj = [0.0f64; MR];
            store::<Vx, { MR / VN }>(&t[j], &mut tj);
            for (&x, &ri) in tj.iter().zip(ro) {
                c[ri + cj] = x;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// gemm == the scalar chain per entry, bit for bit, for all tile remainders and k passes.
    #[test]
    fn gemm_equals_scalar_chains() {
        let mut s = 0x9e3779b97f4a7c15u64;
        let mut rnd = move || {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            (s >> 11) as f64 / (1u64 << 53) as f64 - 0.5
        };
        for &(m, n, kk) in &[
            (1, 1, 1),
            (7, 3, 5),
            (9, 5, 300),
            (17, 130, 2),
            (8, 4, 513),
            (3, 9, 0),
            (24, 7, 4),
            (33, 6, 3),
            (16, 16, 300),
            (70, 9, 600),
            (131, 517, 20),
            (9, 4, 1000),
            (65, 33, 41),
            (300, 600, 257),
        ] {
            let lda = m + 2;
            let ldb = n + 1;
            let a: Vec<f64> = (0..lda * kk.max(1)).map(|_| rnd()).collect();
            let b: Vec<f64> = (0..ldb * kk.max(1)).map(|_| rnd()).collect();
            let ldc = 2 * m + 3;
            let c0: Vec<f64> = (0..ldc * n + 5).map(|_| rnd()).collect();
            let sp = 1 + kk % 2; // contiguous and strided rows
            let ro: Vec<usize> = (0..m).map(|i| sp * i + 1).collect();
            let co: Vec<usize> = (0..n).map(|j| j * ldc).collect();
            let mut c = c0.clone();
            gemm(&mut c, &ro, &co, &a, lda, &b, ldb, kk);
            let mut r = c0.clone();
            for j in 0..n {
                for i in 0..m {
                    let mut acc = r[ro[i] + co[j]];
                    for k in 0..kk {
                        acc = fs_libm::fma(a[i + k * lda], b[k * ldb + j], acc);
                    }
                    r[ro[i] + co[j]] = acc;
                }
            }
            assert!(
                c.iter().zip(&r).all(|(x, y)| x.to_bits() == y.to_bits()),
                "{m}x{n}x{kk}"
            );
        }
    }
    /// The column kernels == their scalar loops, bit for bit, for every remainder length, and
    /// a non-finite result is reported from every position (vector part and remainder).
    #[test]
    fn column_kernels_equal_scalar_loops() {
        let mut s = 0x2545f4914f6cdd1du64;
        let mut rnd = move || {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            (s >> 11) as f64 / (1u64 << 53) as f64 - 0.5
        };
        let bits = |v: &[f64]| v.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
        for n in 0..70 {
            let a: Vec<f64> = (0..n).map(|_| rnd()).collect();
            let y0: Vec<f64> = (0..n).map(|_| rnd()).collect();
            let (x, m0) = (rnd() * 3.0, rnd().abs());
            let mut y = y0.clone();
            axpy(&mut y, &a, x);
            let r: Vec<f64> = (0..n).map(|i| fs_libm::fma(a[i], x, y0[i])).collect();
            assert_eq!(bits(&y), bits(&r), "axpy {n}");
            let mut y = y0.clone();
            let got = rsub(&mut y, &a, m0);
            let r: Vec<f64> = (0..n).map(|i| a[i] - y0[i]).collect();
            let max = r.iter().fold(m0, |m, v| fs_spec::fmax(m, v.abs()));
            assert_eq!(bits(&y), bits(&r), "rsub {n}");
            assert!(got.0 && got.1.to_bits() == max.to_bits(), "rsub {n}");
            let mut y = y0.clone();
            assert!(scale(&mut y, x));
            let r: Vec<f64> = (0..n).map(|i| y0[i] * x).collect();
            assert_eq!(bits(&y), bits(&r), "scale {n}");
            for i in 0..n {
                for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
                    let mut y = y0.clone();
                    y[i] = bad;
                    assert!(!rsub(&mut y.clone(), &a, m0).0, "rsub {n} {i} {bad}");
                    assert!(!scale(&mut y, 0.5), "scale {n} {i} {bad}");
                }
            }
        }
    }
}

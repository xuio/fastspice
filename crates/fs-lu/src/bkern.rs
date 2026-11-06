//! Tb1 kernels of the block LU: a register-tiled
//! multiply-accumulate that keeps every entry's fma chain in Tb0's order, so Tb1 == Tb0 bit for
//! bit. Only the loop order across entries changes: an MR x NR tile of accumulators is loaded,
//! continued over k ascending (`acc = fma(A(a,k), B(k,b), acc)`, one rounding per step exactly as
//! the scalar chain) and stored back. fma is exactly commutative in its multiplicands, so a
//! transposed call (A and B exchanged) is the same chain. Safe Rust; the fixed-size tiles are
//! vectorized by the compiler (x86-64-v3 FMA / aarch64 NEON).
#![forbid(unsafe_code)]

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
                    row_tiles::<MR>(c, ro, &co[n0..n0 + nc], ak, lda, &bk[n0..], ldb, kc, a0);
                    a0 += MR;
                } else if mr >= 4 {
                    row_tiles::<4>(c, ro, &co[n0..n0 + nc], ak, lda, &bk[n0..], ldb, kc, a0);
                    a0 += 4;
                } else if mr >= 2 {
                    row_tiles::<2>(c, ro, &co[n0..n0 + nc], ak, lda, &bk[n0..], ldb, kc, a0);
                    a0 += 2;
                } else {
                    row_tiles::<1>(c, ro, &co[n0..n0 + nc], ak, lda, &bk[n0..], ldb, kc, a0);
                    a0 += 1;
                }
            }
            n0 += nc;
        }
        k0 += kc;
    }
}

#[inline(always)]
fn row_tiles<const R: usize>(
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
            tile::<R, NR>(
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
            tile::<R, 2>(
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
            tile::<R, 1>(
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

#[inline(always)]
fn tile<const R: usize, const C: usize>(
    c: &mut [f64],
    ro: &[usize; R],
    co: &[usize; C],
    a: &[f64],
    lda: usize,
    b: &[f64],
    ldb: usize,
    kk: usize,
) {
    let mut t = [[0.0f64; R]; C];
    // rows ascending and distinct: contiguous iff the span is R - 1 (vector loads and stores)
    let contig = ro[R - 1] == ro[0] + (R - 1);
    if contig {
        for j in 0..C {
            t[j] = c[ro[0] + co[j]..ro[0] + co[j] + R].try_into().unwrap();
        }
    } else {
        for j in 0..C {
            for i in 0..R {
                t[j][i] = c[ro[i] + co[j]];
            }
        }
    }
    for k in 0..kk {
        let ak: &[f64; R] = a[k * lda..k * lda + R].try_into().unwrap();
        let bk: &[f64; C] = b[k * ldb..k * ldb + C].try_into().unwrap();
        for j in 0..C {
            for i in 0..R {
                t[j][i] = fs_libm::fma(ak[i], bk[j], t[j][i]);
            }
        }
    }
    if contig {
        for j in 0..C {
            c[ro[0] + co[j]..ro[0] + co[j] + R].copy_from_slice(&t[j]);
        }
    } else {
        for j in 0..C {
            for i in 0..R {
                c[ro[i] + co[j]] = t[j][i];
            }
        }
    }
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
    let mut t = [[0.0f64; MR]; NR];
    let contig = ro.len() == MR && ro[MR - 1] == ro[0] + (MR - 1);
    if contig {
        for (j, &cj) in co.iter().enumerate() {
            t[j] = c[ro[0] + cj..ro[0] + cj + MR].try_into().unwrap();
        }
    } else {
        for (j, &cj) in co.iter().enumerate() {
            for (i, &ri) in ro.iter().enumerate() {
                t[j][i] = c[ri + cj];
            }
        }
    }
    for k in 0..kc {
        let av: &[f64; MR] = ap[k * MR..k * MR + MR].try_into().unwrap();
        let bv: &[f64; NR] = bp[k * NR..k * NR + NR].try_into().unwrap();
        for j in 0..NR {
            for i in 0..MR {
                t[j][i] = fs_libm::fma(av[i], bv[j], t[j][i]);
            }
        }
    }
    if contig {
        for (j, &cj) in co.iter().enumerate() {
            c[ro[0] + cj..ro[0] + cj + MR].copy_from_slice(&t[j]);
        }
    } else {
        for (j, &cj) in co.iter().enumerate() {
            for (i, &ri) in ro.iter().enumerate() {
                c[ri + cj] = t[j][i];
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
}

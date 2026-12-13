//! `lanes`: every operation of the two-lane width returns, per lane, exactly the bits of the
//! one-lane width (= the scalar operation / function), for random bit patterns, values in the
//! device ranges and an edge list in both lane positions. NaNs compare equal to each other
//! every other value bitwise. Signalling NaNs are out of scope (see `quiet`).

use fs_libm::lanes::{Lanes, S1, W2, W4};

const EDGE: &[f64] = &[
    0.0,
    -0.0,
    f64::INFINITY,
    f64::NEG_INFINITY,
    f64::NAN,
    1.0,
    -1.0,
    0.5,
    5e-324,
    -5e-324,
    f64::MIN_POSITIVE,
    f64::MAX,
    f64::MIN,
    // Both sides of the Wasm paired exp and exp_fast cutoffs.
    512.0,
    512.0f64.next_up(),
    -512.0,
    (-512.0f64).next_down(),
    708.0,
    708.0f64.next_up(),
    -708.0,
    (-708.0f64).next_down(),
    709.8,
    -745.2,
    40.0,
    -40.0,
];

struct Rng(u64);
impl Rng {
    fn u(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn f(&mut self) -> f64 {
        match self.u() % 4 {
            // Random bits, NaNs quieted: arithmetic never produces a signalling NaN, and LLVM's
            // default FP environment does not preserve them (aarch64 release folds
            // `x < y | z > x` into `fmaxnm(y, z) > x`, which differs only for an sNaN y or z).
            0 => quiet(f64::from_bits(self.u())),
            1 => EDGE[(self.u() % EDGE.len() as u64) as usize],
            2 => (self.u() >> 11) as f64 / (1u64 << 53) as f64 * 80.0 - 40.0,
            _ => ((self.u() >> 11) as f64 / (1u64 << 53) as f64 - 0.5) * 2.0,
        }
    }
}

fn quiet(v: f64) -> f64 {
    if v.is_nan() {
        f64::from_bits(v.to_bits() | 0x0008_0000_0000_0000)
    } else {
        v
    }
}

fn same(a: f64, b: f64) -> bool {
    (a.is_nan() && b.is_nan()) || a.to_bits() == b.to_bits()
}

#[test]
fn two_lanes_equal_one_lane() {
    lanes_equal_one_lane::<W2>();
}

/// The four-lane width (AVX2 on x86-64, portable elsewhere) against the scalar width.
#[test]
fn four_lanes_equal_one_lane() {
    lanes_equal_one_lane::<W4>();
}

fn lanes_equal_one_lane<L: Lanes>() {
    let n: usize = std::env::var("FS_LIBM_IDENTITY_N")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(100_000);
    let w = L::N;
    let mut r = Rng(0x9e37_79b9_7f4a_7c15);
    for _ in 0..n {
        let x: [f64; 4] = core::array::from_fn(|_| r.f());
        let y: [f64; 4] = core::array::from_fn(|_| r.f());
        let z: [f64; 4] = core::array::from_fn(|_| r.f());
        let (a, b, c) = (L::load(&x), L::load(&y), L::load(&z));
        assert!(same(L::get(L::from_fn(|k| x[k]), w - 1), x[w - 1]));
        let mut st = [0.0; 5];
        L::store(a, &mut st[1..]);
        assert!(st[0] == 0.0 && (0..w).all(|k| same(st[1 + k], x[k])));
        let arr = L::arr(a);
        assert!((0..4).all(|k| if k < w {
            same(arr[k], x[k])
        } else {
            arr[k] == 0.0
        }));
        let ma = L::marr(L::lt(a, b));
        assert_eq!(ma, core::array::from_fn(|k| k < w && x[k] < y[k]));
        assert_eq!(S1::arr(x[0])[0].to_bits(), x[0].to_bits());
        for k in 0..w {
            let ops: [(&str, f64, f64); 14] = [
                ("add", L::get(a + b, k), x[k] + y[k]),
                ("sub", L::get(a - b, k), x[k] - y[k]),
                ("mul", L::get(a * b, k), x[k] * y[k]),
                ("div", L::get(a / b, k), x[k] / y[k]),
                ("neg", L::get(-a, k), -x[k]),
                ("abs", L::get(L::abs(a), k), S1::abs(x[k])),
                ("sqrt", L::get(L::sqrt(a), k), S1::sqrt(x[k])),
                ("fma", L::get(L::fma(a, b, c), k), S1::fma(x[k], y[k], z[k])),
                ("fmax", L::get(L::fmax(a, b), k), S1::fmax(x[k], y[k])),
                ("fmin", L::get(L::fmin(a, b), k), S1::fmin(x[k], y[k])),
                ("exp", L::get(L::exp(a), k), S1::exp(x[k])),
                ("log", L::get(L::log(a), k), S1::log(x[k])),
                ("exp_fast", L::get(L::exp_fast(a), k), S1::exp_fast(x[k])),
                ("log_fast", L::get(L::log_fast(a), k), S1::log_fast(x[k])),
            ];
            for (name, wv, s) in ops {
                // bitwise; a NaN equals any NaN: Rust leaves NaN payloads of arithmetic
                // unspecified, so even the scalar side's payload depends on codegen (measured:
                // build, NaN + NaN payload differed from the AVX2 lane)
                assert!(
                    same(wv, s),
                    "{name} lane {k}: {:e} {:e}: {wv:e} vs {s:e}",
                    x[k],
                    y[k]
                );
            }
            let more: [(&str, f64, f64); 4] = [
                ("log1p", L::get(L::log1p(a), k), S1::log1p(x[k])),
                ("tanh", L::get(L::tanh(a), k), S1::tanh(x[k])),
                ("atan", L::get(L::atan(a), k), S1::atan(x[k])),
                (
                    "map",
                    L::get(L::map(a, fs_libm::cbrt), k),
                    fs_libm::cbrt(x[k]),
                ),
            ];
            for (name, wv, s) in more {
                assert!(same(wv, s), "{name} lane {k}: {:e}: {wv:e} vs {s:e}", x[k]);
            }
            let cmp: [(&str, bool, bool); 5] = [
                ("lt", L::mget(L::lt(a, b), k), S1::lt(x[k], y[k])),
                ("le", L::mget(L::le(a, b), k), S1::le(x[k], y[k])),
                ("gt", L::mget(L::gt(a, b), k), S1::gt(x[k], y[k])),
                ("ge", L::mget(L::ge(a, b), k), S1::ge(x[k], y[k])),
                ("eq", L::mget(L::eq(a, b), k), S1::eq(x[k], y[k])),
            ];
            for (name, wv, s) in cmp {
                assert_eq!(wv, s, "{name} lane {k}: {:e} {:e}", x[k], y[k]);
            }
            let m = L::lt(a, b);
            let sm = S1::lt(x[k], y[k]);
            assert!(same(L::get(L::sel(m, b, c), k), S1::sel(sm, y[k], z[k])));
            assert!(same(L::get(L::sel0(m, c), k), S1::sel0(sm, z[k])));
            let m2 = L::gt(c, a);
            let sm2 = S1::gt(z[k], x[k]);
            assert_eq!(L::mget(L::mand(m, m2), k), S1::mand(sm, sm2));
            assert_eq!(L::mget(L::mor(m, m2), k), S1::mor(sm, sm2));
            assert_eq!(L::mget(L::mnot(m), k), S1::mnot(sm));
        }
        let m = L::lt(a, b);
        let l: [bool; 4] = core::array::from_fn(|k| x[k] < y[k]);
        assert_eq!(L::any(m), l[..w].iter().any(|&b| b));
        assert_eq!(L::all(m), l[..w].iter().all(|&b| b));
        let mf = L::mfrom_fn(|k| l[k]);
        assert!((0..w).all(|k| L::mget(mf, k) == l[k]));
    }
}

#[test]
fn central_fma_is_single_rounding() {
    // 1 + 2^-53 is not representable: a*b+c rounded twice gives 1, fused gives 1 + 2^-52
    let a = 1.0 + f64::EPSILON;
    let b = 1.0 - f64::EPSILON / 2.0;
    let c = -1.0;
    let fused = fs_libm::fma(a, b, c);
    assert_eq!(
        fused.to_bits(),
        (f64::EPSILON / 2.0 - f64::EPSILON * f64::EPSILON / 2.0).to_bits()
    );
    assert_eq!(
        W2::get(W2::fma(W2::splat(a), W2::splat(b), W2::splat(c)), 1).to_bits(),
        fused.to_bits()
    );
}

/// Dense sweep of the vector exp/log kernels (including Wasm relaxed SIMD on W2)
/// against the scalar functions: `FS_LIBM_DENSE_N` (default 400 000) evenly spaced
/// bit patterns per range, every pattern in every lane position, the neighbours in the other
/// lanes (so vectors straddle every special-path boundary). Ranges: exp over [-746, 746] (both
/// signs, incl. the special edges 708 / 709.8 / -745) and the device range [-60, 60]; log over
/// all positive doubles incl. subnormals and [0.5, 2]; and the full bit range (negatives, NaNs,
/// infinities mixed into vectors).
#[test]
fn dense_exp_log_lanes_equal_scalar() {
    dense::<W2>();
    dense::<W4>();
}

type Scalar = fn(f64) -> f64;

fn dense<L: Lanes>() {
    let n: u64 = std::env::var("FS_LIBM_DENSE_N")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(400_000);
    let ranges: [(&str, u64, u64); 7] = [
        ("exp+", 0, 746.0f64.to_bits()),
        ("exp-", (-0.0f64).to_bits(), (-746.0f64).to_bits()),
        ("exp dev-", (-1e-300f64).to_bits(), (-60.0f64).to_bits()),
        ("exp dev+", 1e-300f64.to_bits(), 60.0f64.to_bits()),
        ("log pos", 0, f64::INFINITY.to_bits()),
        ("log near 1", 0.5f64.to_bits(), 2.0f64.to_bits()),
        ("all bits", 0, u64::MAX),
    ];
    let w = L::N;
    for (name, a, b) in ranges {
        let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
        let step = ((hi - lo) / n).max(1);
        let xs: Vec<f64> = (0..n)
            .map(|k| quiet(f64::from_bits(lo.wrapping_add(k.wrapping_mul(step)))))
            .collect();
        for shift in 0..w {
            for c in xs[shift..].chunks_exact(w) {
                let v = L::load(c);
                let fns: [(&str, L::F, Scalar); 4] = [
                    ("exp", L::exp(v), S1::exp),
                    ("log", L::log(v), S1::log),
                    ("exp_fast", L::exp_fast(v), S1::exp_fast),
                    ("log_fast", L::log_fast(v), S1::log_fast),
                ];
                for (f, r, s) in fns {
                    for (k, &x) in c.iter().enumerate() {
                        let (got, want) = (L::get(r, k), s(x));
                        assert!(
                            same(got, want),
                            "{name} {f} w{w} lane {k}: x {x:e} ({:#x}): {got:e} vs {want:e}",
                            x.to_bits()
                        );
                    }
                }
            }
        }
    }
}

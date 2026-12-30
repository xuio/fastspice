//! Scalar vs NEON vs array bit identity, plus range variants vs their general function.
//!
//! Inputs per function: (1) uniformly random bit patterns (all classes: NaN, inf, subnormal,
//! every exponent), (2) random sign/mantissa with exponents near 1, (3) uniform in the function's
//! typical range, (4) an edge list (zeros, infinities, NaNs, extremes, thresholds) in every lane
//! position against random partners, (5) every edge x edge pair. Two-argument functions mix the
//! distributions per argument, plus log-uniform magnitudes 2^+-60 and values within 2^-k of +-1
//! (these reach the main paths with large partner arguments, e.g. pow near 1 with |y| ~ 1e5).
//! Samples per function: `FS_LIBM_IDENTITY_N` (default 262144; the
//! report runs use 10^7+ in release builds).

mod common;
use common::*;

const EDGE: &[f64] = &[
    0.0,
    -0.0,
    f64::INFINITY,
    f64::NEG_INFINITY,
    f64::NAN,
    -f64::NAN,
    1.0,
    -1.0,
    2.0,
    -2.0,
    0.5,
    -0.5,
    3.0,
    -3.0,
    f64::MIN_POSITIVE,
    -f64::MIN_POSITIVE,
    5e-324,
    -5e-324,
    2.225073858507201e-308,
    f64::MAX,
    f64::MIN,
    5.551115123125783e-17,
    3.725290298461914e-9,
    7.450580596923828e-9,
    1.4901161193847656e-8,
    -1.4901161193847656e-8,
    268435456.0,
    -268435456.0,
    f64::from_bits(0x41af_ffff_ffff_ffff),
    708.0,
    -708.0,
    709.782712893384,
    709.8,
    710.0,
    -745.1332191019411,
    -745.2,
    -746.0,
    1022.0,
    1024.0,
    -1075.0,
    -1076.0,
    22.0,
    -22.0,
    22.000000000000004,
    44.0,
    -44.0,
    44.00000000000001,
    1e300,
    -1e300,
    1e-300,
    1.152921504606847e18,
    9.223372036854776e18,
    2.710505431213761e-20,
    0.75,
    std::f64::consts::FRAC_PI_2,
    std::f64::consts::PI,
    -1e22,
    1e22,
    8.6e255,
    0.0625,
    0.03125,
    0.96875,
    1.0000000000000002,
    0.9999999999999999,
    3.273390607896142e150,
    3.054936363499605e-151,
    6.546781215792284e150,
    1.5274681817498023e-151,
    0.4999999999999999,
    6.0,
    -6.0,
    28.0,
    27.3,
    -0.5,
    0.25,
    4.0,
    1e-20,
    1e-310,
];

fn draw(r: &mut Rng, kind: u64, lo: f64, hi: f64) -> f64 {
    let b = r.next();
    match kind {
        0 => f64::from_bits(b),
        1 => f64::from_bits((b & 0x800f_ffff_ffff_ffff) | ((1023 - 40 + r.next() % 80) << 52)),
        2 => r.unif(lo, hi),
        3 => EDGE[(b % EDGE.len() as u64) as usize],
        // log-uniform magnitude 2^-60 .. 2^60, random sign
        4 => f64::from_bits((b & 0x800f_ffff_ffff_ffff) | ((1023 - 60 + r.next() % 120) << 52)),
        // within 2^-k of +-1 (main paths with large partner arguments, e.g. pow near 1)
        _ => {
            let e = 1 + (r.next() % 52) as i32;
            let d = f64::from_bits(((1023 - e) as u64) << 52) * r.unif(-1.0, 1.0);
            if b >> 63 != 0 { -1.0 - d } else { 1.0 + d }
        }
    }
}

fn samples() -> usize {
    std::env::var("FS_LIBM_IDENTITY_N")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(262144)
}

const BLK: usize = 1024;

fn check_fn(f: &Func, parent: Option<&Func>, n: usize) -> Vec<String> {
    let mut r = Rng(0x1234567
        ^ f.name
            .bytes()
            .fold(0u64, |h, c| h.wrapping_mul(31).wrapping_add(c as u64)));
    let mut bad = Vec::new();
    let mut x = vec![0.0; BLK];
    let mut y = vec![0.0; BLK];
    let mut ra = vec![0.0; BLK];
    let mut done = 0usize;
    let mut blk = 0usize;
    while done < n {
        let kind = (blk % 8) as u64; // 0..5: one class for x, a rotating class for y; 6, 7: mixed
        for i in 0..BLK {
            let kx = if kind < 6 { kind } else { r.next() % 6 };
            let ky = if kind < 4 {
                (kind + (blk / 8) as u64) % 6
            } else {
                r.next() % 6
            };
            let mut a = draw(&mut r, kx, f.lo, f.hi);
            let mut b = draw(&mut r, ky, f.lo2, f.hi2);
            if f.parent.is_some() {
                let mut tries = 0;
                while !(f.dom)(a, b) && tries < 50 {
                    a = draw(&mut r, 2, f.lo, f.hi);
                    b = draw(&mut r, 2, f.lo2, f.hi2);
                    tries += 1;
                }
                if !(f.dom)(a, b) {
                    a = if f.lo > f64::MIN_POSITIVE {
                        f.lo
                    } else {
                        f64::MIN_POSITIVE
                    };
                    b = 0.3;
                }
            }
            x[i] = a;
            y[i] = b;
        }
        let off = blk % 3; // odd lengths exercise the scalar tail
        let len = BLK - off;
        (f.a)(&mut ra[..len], &x[..len], &y[..len]);
        for i in 0..BLK {
            let s = (f.s)(x[i], y[i]);
            if i < len && !same(s, ra[i]) && bad.len() < 8 {
                bad.push(format!(
                    "{} array x={:e} y={:e}: {:e} vs {:e}",
                    f.name, x[i], y[i], s, ra[i]
                ));
            }
            if i % 2 == 0 {
                let v = (f.v)([x[i], x[i + 1]], [y[i], y[i + 1]]);
                let s1 = (f.s)(x[i + 1], y[i + 1]);
                if (!same(v[0], s) || !same(v[1], s1)) && bad.len() < 8 {
                    bad.push(format!(
                        "{} v2 x=({:e},{:e}) y=({:e},{:e}): ({:e},{:e}) vs ({:e},{:e})",
                        f.name,
                        x[i],
                        x[i + 1],
                        y[i],
                        y[i + 1],
                        v[0],
                        v[1],
                        s,
                        s1
                    ));
                }
            }
            if let Some(p) = parent {
                let g = (p.s)(x[i], y[i]);
                if (f.dom)(x[i], y[i]) && !same(s, g) && bad.len() < 8 {
                    bad.push(format!(
                        "{} vs {} x={:e} y={:e}: {:e} vs {:e}",
                        f.name, p.name, x[i], y[i], s, g
                    ));
                }
            }
        }
        done += BLK;
        blk += 1;
    }
    // edge x edge in both lane positions
    if f.parent.is_none() {
        for &a in EDGE {
            for &b in EDGE {
                let (xa, ya, xb, yb) = if f.nargs == 1 {
                    (a, 0.0, b, 0.0)
                } else {
                    (a, b, b, a)
                };
                let v = (f.v)([xa, xb], [ya, yb]);
                let s0 = (f.s)(xa, ya);
                let s1 = (f.s)(xb, yb);
                if (!same(v[0], s0) || !same(v[1], s1)) && bad.len() < 8 {
                    bad.push(format!(
                        "{} edge v2 ({xa:e},{ya:e}) ({xb:e},{yb:e})",
                        f.name
                    ));
                }
            }
        }
    }
    bad
}

#[test]
fn scalar_vector_array_identity() {
    let n = samples();
    let funcs = funcs();
    let mut all_bad = Vec::new();
    for f in &funcs {
        let parent = f.parent.and_then(|p| funcs.iter().find(|g| g.name == p));
        all_bad.extend(check_fn(f, parent, n));
    }
    assert!(all_bad.is_empty(), "mismatches:\n{}", all_bad.join("\n"));
}

#[test]
fn powi_identity() {
    let mut r = Rng(99);
    let ns = [
        0,
        1,
        -1,
        2,
        -2,
        3,
        7,
        -7,
        10,
        22,
        -22,
        64,
        -100,
        300,
        1000,
        -1074,
        i32::MAX,
        i32::MIN,
    ];
    for _ in 0..(samples() / 16).max(1000) {
        let kind = r.next() % 6;
        let a = draw(&mut r, kind, -3.0, 3.0);
        let kb = r.next() % 6;
        let b = draw(&mut r, kb, -3.0, 3.0);
        let n = ns[(r.next() % ns.len() as u64) as usize];
        let s0 = fs_libm::powi(a, n);
        let s1 = fs_libm::powi(b, n);
        let mut out = [0.0; 3];
        fs_libm::array::powi(&mut out, &[a, b, a], n);
        assert!(
            same(out[0], s0) && same(out[1], s1) && same(out[2], s0),
            "array powi({a:e}, {n})"
        );
        #[cfg(any(
            target_arch = "aarch64",
            all(target_family = "wasm", target_feature = "relaxed-simd")
        ))]
        {
            #[cfg(target_arch = "aarch64")]
            use fs_libm::neon;
            #[cfg(target_family = "wasm")]
            use fs_libm::wasm as neon;
            let v = neon::to_lanes(neon::powi(neon::from_lanes(a, b), n));
            assert!(
                same(v[0], s0) && same(v[1], s1),
                "neon powi({a:e}, {b:e}, {n})"
            );
        }
    }
}

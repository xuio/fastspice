//! Golden result bits: a 64-bit hash of every function's outputs over a fixed input set (random
//! bit patterns, exponents near 1, the typical range, edges). Any change of any result bit fails
//! this test; that is a new libm version (bump `fs_libm::VERSION`, which implies a new spec
//! version) and the hashes are re-blessed with `FS_LIBM_BLESS=1 cargo test -p fs-libm --test
//! golden -- --nocapture`.
//!
//! The same hashes must come out on every platform (arm64, x86-64-v3): running this test there is
//! the cross-ISA check. NaN outputs are hashed by class only (generated NaN vs propagated NaN),
//! because the payload chosen when two NaNs meet differs between ISAs.

mod common;
use common::*;

const N: usize = 500_000;

// re-bless GOLDEN when the version changes
const _: () = assert!(fs_libm::VERSION == 2 && !fs_libm::IS_SHIM);

/// (function, hash) for VERSION 2 (unchanged from 1: the 1 -> 2 change only touched NaN
/// payloads, which the hash ignores).
const GOLDEN: &[(&str, u64)] = &[
    ("exp", 0xe361d064540390a6),
    ("exp_lim", 0x6e2bb2d089628a28),
    ("exp2", 0xe3af50e0a43fdbb9),
    ("expm1", 0xea5cc5f562c63d41),
    ("log", 0xb21cde74806b6e46),
    ("log_pos", 0xa8ab0b41f804b9ba),
    ("exp_fast", 0x5fe35ca3906b4298),
    ("exp_fast_lim", 0xf84fdbb719b7fdc2),
    ("log_fast", 0x34ebb015c4be14a5),
    ("log2", 0x23a92992fc06639d),
    ("log10", 0xbd23d1053a5676a9),
    ("log1p", 0xe3b6ce24003a4d02),
    ("pow", 0xffbf4883eaedeca2),
    ("pow_pos", 0x7f726ae3d05876b6),
    ("powi", 0x5541b86aaf32a3a2),
    ("sqrt", 0xe656859167bc869a),
    ("sin", 0x1e6fdba8355b1a5c),
    ("cos", 0x573029fd270d13d8),
    ("sin_lim", 0x36f0001505203307),
    ("cos_lim", 0x84b2ad15b5b510bc),
    ("tan", 0x260c6f993574ffb9),
    ("asin", 0x0776b8ea9f2a1dd6),
    ("acos", 0x85d028f2b833bf92),
    ("atan", 0xe48d805ba616e594),
    ("atan2", 0xd65f20fe6a260bba),
    ("tanh", 0xbd0717d57b43f2eb),
    ("sinh", 0x202184348e7f2c22),
    ("cosh", 0x87d65d1c5067d0c9),
    ("asinh", 0x27bbaeb30e0f437e),
    ("acosh", 0x4df8dd1d36427f21),
    ("atanh", 0x195e618265cf4fed),
    ("cbrt", 0x0b9005d8ad176896),
    ("hypot", 0xfe443cf129587351),
    ("erf", 0x7117b478e90ea568),
    ("erfc", 0x4becda50cf4c1ba5),
    ("fmod", 0x9e011fca68d2d50e),
];

fn hash_fn(f: &Func) -> u64 {
    let mut r = Rng(0x5eed ^ f.name.len() as u64);
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let edges = [
        0.0,
        -0.0,
        1.0,
        -1.0,
        0.5,
        2.0,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NAN,
        f64::MAX,
        f64::MIN_POSITIVE,
        5e-324,
        708.5,
        -745.0,
        22.5,
        1e22,
        3e9,
        6.0,
        27.0,
        0.75,
    ];
    for i in 0..N {
        let mut gen1 = |k: usize, lo: f64, hi: f64| match k % 4 {
            0 => f64::from_bits(r.next()),
            1 => f64::from_bits(
                (r.next() & 0x800f_ffff_ffff_ffff) | ((1023 - 40 + r.next() % 80) << 52),
            ),
            2 => r.unif(lo, hi),
            _ => edges[(r.next() % edges.len() as u64) as usize],
        };
        let x = gen1(i, f.lo, f.hi);
        let y = gen1(i / 4, f.lo2, f.hi2);
        if f.parent.is_some() && !(f.dom)(x, y) {
            continue;
        }
        let v = (f.s)(x, y);
        let b = if v.is_nan() {
            if v.to_bits() == fs_libm::GENERATED_NAN_BITS {
                1
            } else {
                2
            }
        } else {
            v.to_bits()
        };
        for k in 0..8 {
            h ^= (b >> (8 * k)) & 0xff;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    h
}

#[test]
fn golden_result_bits() {
    let funcs = funcs();
    let bless = std::env::var("FS_LIBM_BLESS").is_ok();
    let mut bad = Vec::new();
    let mut table = String::new();
    for f in &funcs {
        let h = hash_fn(f);
        table.push_str(&format!("    (\"{}\", {:#018x}),\n", f.name, h));
        match GOLDEN.iter().find(|(n, _)| *n == f.name) {
            Some((_, g)) if *g == h => {}
            Some((_, g)) => bad.push(format!("{}: {:#018x} != golden {:#018x}", f.name, h, g)),
            None => bad.push(format!("{}: no golden hash", f.name)),
        }
    }
    if bless {
        println!("const GOLDEN: &[(&str, u64)] = &[\n{table}];");
        return;
    }
    assert!(
        bad.is_empty(),
        "result bits changed (new libm version?):\n{}",
        bad.join("\n")
    );
}

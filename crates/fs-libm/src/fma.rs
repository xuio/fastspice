//! The one scalar fused multiply-add of the engine (D34 code rule: "fma only through
//! one central function"). Every spec `fma` in every crate calls [`fma`]; `f64::mul_add` is
//! disallowed elsewhere (clippy.toml). Vector fma stays behind the SIMD abstraction ([`crate::neon`]).
//!
//! | target | implementation | bits |
//! |---|---|---|
//! | AArch64, x86-64-v3 | `f64::mul_add` = one hardware fma instruction | correctly rounded |
//! | wasm32 without `relaxed-simd` | [`crate::softfma`]: exact product and sum in doubles, C library for extreme exponents | correctly rounded |
//! | wasm32 with `relaxed-simd` | `f64x2.relaxed_madd` | correctly rounded **on a host that fuses it** ([`fma_ready`]) |
//!
//! `relaxed_madd` may be fused or not depending on the host (WebAssembly 3.0, relaxed SIMD); the
//! choice is fixed per host. A module built with `relaxed-simd` therefore has no fallback of its
//! own: the program asks [`fma_ready`] once at its start and does not run where the answer is no
//! (fs-cli `cpu::gate`), and the npm package asks the same question (the same cases,
//! `web/packages/fastspice/src/probes.ts`) before it picks a module, and takes the plain one then.
//! So no `fma` in the engine carries a test, a branch or a call.

/// Single-rounding `a * b + c`.
#[inline(always)]
#[allow(clippy::disallowed_methods)] // the one place f64::mul_add is allowed
pub fn fma(a: f64, b: f64, c: f64) -> f64 {
    #[cfg(all(target_family = "wasm", target_feature = "relaxed-simd"))]
    {
        use core::arch::wasm32::{f64x2_extract_lane, f64x2_relaxed_madd, f64x2_splat};
        f64x2_extract_lane::<0>(f64x2_relaxed_madd(
            f64x2_splat(a),
            f64x2_splat(b),
            f64x2_splat(c),
        ))
    }
    #[cfg(all(target_family = "wasm", not(target_feature = "relaxed-simd")))]
    return crate::softfma::fma(a, b, c);
    #[cfg(not(target_family = "wasm"))]
    a.mul_add(b, c)
}

/// How [`fma`] is computed in this build: `"hardware"`, `"software"` or `"wasm-relaxed-madd"`.
pub fn fma_impl() -> &'static str {
    if cfg!(all(target_family = "wasm", target_feature = "relaxed-simd")) {
        "wasm-relaxed-madd"
    } else if crate::HARDWARE_FMA {
        "hardware"
    } else {
        "software"
    }
}

/// Whether [`fma`] (and `f64x2.relaxed_madd` / `relaxed_nmadd` in both lanes) is correctly rounded
/// on this host. Always true except in a WebAssembly build with `relaxed-simd` on a host that
/// does not fuse. Such a build must ask once before it computes anything.
pub fn fma_ready() -> bool {
    #[cfg(all(target_family = "wasm", target_feature = "relaxed-simd"))]
    {
        use core::arch::wasm32::{
            f64x2, f64x2_extract_lane, f64x2_neg, f64x2_relaxed_madd, f64x2_relaxed_nmadd, v128,
        };
        use core::hint::black_box;
        let v = |x: [f64; 2]| -> v128 { black_box(f64x2(x[0], x[1])) };
        let lanes = |r: v128| [f64x2_extract_lane::<0>(r), f64x2_extract_lane::<1>(r)];
        probe::sum(|a, b, c| {
            let (a, b, c) = (v(a), v(b), v(c));
            let r = black_box(f64x2_relaxed_madd(a, b, c));
            // -(-a * b) + c: the same value
            let n = black_box(f64x2_relaxed_nmadd(f64x2_neg(a), b, c));
            [lanes(r), lanes(n)]
        }) == probe::FUSED
    }
    #[cfg(not(all(target_family = "wasm", target_feature = "relaxed-simd")))]
    true
}

/// The probe of [`fma_ready`]: a checksum over the result bits of fixed cases, compared with the
/// one of the exact fma. `web/packages/fastspice/src/probes.ts` has the same cases and constant.
#[cfg(any(test, all(target_family = "wasm", target_feature = "relaxed-simd")))]
mod probe {
    /// [`sum`] of the correctly rounded fma (computed with exact rational arithmetic; the unit
    /// test checks it with the fma of the build).
    pub const FUSED: u64 = 0x1804_904f_b8f4_8a09;

    /// `f(a, b, c)` = `a * b + c` in both lanes, computed in two ways.
    pub fn sum(f: impl Fn([f64; 2], [f64; 2], [f64; 2]) -> [[f64; 2]; 2]) -> u64 {
        let mut h = 0u64;
        let mut case = |a, b, c| {
            for x in f(a, b, c).into_iter().flatten() {
                h = (h ^ x.to_bits()).wrapping_mul(0x9e37_79b9_7f4a_7c15);
                h ^= h >> 32;
            }
        };
        let p2 = |e: i32| f64::from_bits(((1023 + e) as u64) << 52);
        let tiny = f64::from_bits(1); // 2^-1074
        // product rounding: (1 + 2^-30)(1 - 2^-30) - 1 = -2^-60 fused, 0 unfused
        case(
            [1.0 + p2(-30), 3.0 + p2(-51)],
            [1.0 - p2(-30), 3.0 - p2(-51)],
            [-1.0, -9.0],
        );
        // intermediate overflow: 2^512 * 2^512 - 1.5 * 2^1023 = 2^1022 fused, inf unfused;
        // subnormal result: 2^-1075 + 2^-1074 = 2 * 2^-1074 fused (tie to even), 2^-1074 unfused
        case(
            [p2(512), p2(-600)],
            [p2(512), p2(-475)],
            [-1.5 * p2(1023), tiny],
        );
        // subnormal factor: the rounding error of its product (0 unfused); a subnormal addend
        // stays (0 where subnormals are flushed)
        let (top, w) = (
            f64::from_bits(0x000f_ffff_ffff_ffff),
            p2(1000) * (1.0 + p2(-30)),
        );
        case([top, p2(-600)], [w, p2(-500)], [-(top * w), tiny]);
        // pseudo-random triples (integer LCG: no float library involved)
        let mut s: u64 = 0x2545_f491_4f6c_dd1d;
        let mut next = || {
            s = s
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            // sign, exponent in [-64, 64], full mantissa
            let e = ((s >> 33) % 129) as i64 - 64;
            f64::from_bits((s & 0x800f_ffff_ffff_ffff) | (((1023 + e) as u64) << 52))
        };
        for _ in 0..64 {
            let (a, b, c, d) = (next(), next(), next(), next());
            let (e, f) = (next(), next());
            // c in lane 0 near -a*b to provoke cancellation
            case([a, d], [b, e], [-(a * b) + c * 1e-12, f]);
        }
        h
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The constant is the checksum of a correctly rounded fma, and a separate multiply and add
    /// has another one. On a WebAssembly host this also says that the host fuses.
    #[test]
    fn probe_tells_fused_from_unfused() {
        let both = |g: fn(f64, f64, f64) -> f64| {
            probe::sum(|a, b, c| [[g(a[0], b[0], c[0]), g(a[1], b[1], c[1])]; 2])
        };
        assert_eq!(both(fma), probe::FUSED);
        assert_ne!(both(|a, b, c| a * b + c), probe::FUSED);
        assert!(fma_ready());
    }
}

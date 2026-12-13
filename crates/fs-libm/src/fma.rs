//! The one scalar fused multiply-add of the engine (D34 code rule: "fma only through
//! one central function"). Every spec `fma` in every crate calls [`fma`]; `f64::mul_add` is
//! disallowed elsewhere (clippy.toml). Vector fma stays behind the SIMD abstraction ([`crate::neon`]).
//!
//! | target | implementation | bits |
//! |---|---|---|
//! | AArch64, x86-64-v3 | `f64::mul_add` = one hardware fma instruction | correctly rounded |
//! | wasm32 without `relaxed-simd` | `f64::mul_add` = software fma (compiler-builtins / wasi-libc, musl's algorithm) | correctly rounded, slow |
//! | wasm32 with `relaxed-simd` | `f64x2.relaxed_madd` **only if** a probe at first use found it fused on this host; else software | correctly rounded |
//!
//! `relaxed_madd` may be fused or not depending on the host (WebAssembly 3.0, relaxed SIMD):
//! the probe compares it with the software fma on inputs where a separate multiply and add
//! differ from a fused one (product rounding, intermediate overflow, pseudo-random triples in
//! both lanes) and uses it only if every result is bitwise equal. The engine's relaxed choice is
//! fixed per host, so one probe per process decides for all later calls.
//! `FASTSPICE_WASM_FMA=soft` (environment, diagnostic) skips the probe and keeps the software
//! fma, so one module can test both paths (the browser playground passes no such variable).

/// Single-rounding `a * b + c`.
#[inline(always)]
#[allow(clippy::disallowed_methods)] // the one place f64::mul_add is allowed
pub fn fma(a: f64, b: f64, c: f64) -> f64 {
    #[cfg(all(target_family = "wasm", target_feature = "relaxed-simd"))]
    {
        if relaxed::fused() {
            return relaxed::madd(a, b, c);
        }
    }
    a.mul_add(b, c)
}

/// How [`fma`] is computed in this process: `"hardware"`, `"software"` or
/// `"wasm-relaxed-madd"` (the probe found `relaxed_madd` fused). Runs the probe on wasm.
pub fn fma_impl() -> &'static str {
    #[cfg(all(target_family = "wasm", target_feature = "relaxed-simd"))]
    {
        if relaxed::fused() {
            return "wasm-relaxed-madd";
        }
    }
    if crate::HARDWARE_FMA {
        "hardware"
    } else {
        "software"
    }
}

#[cfg(all(target_family = "wasm", target_feature = "relaxed-simd"))]
pub(crate) use relaxed::fused;

#[cfg(all(target_family = "wasm", target_feature = "relaxed-simd"))]
mod relaxed {
    use core::arch::wasm32::{f64x2, f64x2_extract_lane, f64x2_relaxed_madd, f64x2_splat, v128};
    use core::hint::black_box;
    use core::sync::atomic::{AtomicU8, Ordering};

    /// 0 = not probed, 1 = fused, 2 = not fused.
    static STATE: AtomicU8 = AtomicU8::new(0);

    #[inline(always)]
    pub fn madd(a: f64, b: f64, c: f64) -> f64 {
        f64x2_extract_lane::<0>(f64x2_relaxed_madd(
            f64x2_splat(a),
            f64x2_splat(b),
            f64x2_splat(c),
        ))
    }

    #[inline(always)]
    pub fn fused() -> bool {
        match STATE.load(Ordering::Relaxed) {
            1 => true,
            2 => false,
            _ => probe(),
        }
    }

    #[allow(clippy::disallowed_methods)] // the software reference
    fn soft(a: f64, b: f64, c: f64) -> f64 {
        a.mul_add(b, c)
    }

    fn same(x: f64, y: f64) -> bool {
        x.to_bits() == y.to_bits() || (x.is_nan() && y.is_nan())
    }

    /// Both lanes of one `relaxed_madd` against the software fma.
    fn check(a: [f64; 2], b: [f64; 2], c: [f64; 2]) -> bool {
        let v = |x: [f64; 2]| -> v128 { black_box(f64x2(x[0], x[1])) };
        let r = black_box(f64x2_relaxed_madd(v(a), v(b), v(c)));
        same(f64x2_extract_lane::<0>(r), soft(a[0], b[0], c[0]))
            && same(f64x2_extract_lane::<1>(r), soft(a[1], b[1], c[1]))
    }

    #[cold]
    #[inline(never)]
    fn probe() -> bool {
        if std::env::var_os("FASTSPICE_WASM_FMA").is_some_and(|v| v == "soft") {
            STATE.store(2, Ordering::Relaxed);
            return false;
        }
        let p2 = |e: i32| f64::from_bits(((1023 + e) as u64) << 52);
        // product rounding: (1 + 2^-30)(1 - 2^-30) - 1 = -2^-60 fused, 0 unfused
        let mut ok = check(
            [1.0 + p2(-30), 3.0 + p2(-51)],
            [1.0 - p2(-30), 3.0 - p2(-51)],
            [-1.0, -9.0],
        );
        // intermediate overflow: 2^512 * 2^512 - 1.5 * 2^1023 = 2^1022 fused, inf unfused
        ok &= check(
            [p2(512), p2(-600)],
            [p2(512), p2(-500)],
            [-1.5 * p2(1023), p2(-1074)],
        );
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
            ok &= check([a, d], [b, e], [-(a * b) + c * 1e-12, f]);
        }
        STATE.store(if ok { 1 } else { 2 }, Ordering::Relaxed);
        ok
    }
}

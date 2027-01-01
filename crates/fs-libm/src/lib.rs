//! Deterministic libm.
//!
//! A Rust port of the C prototype ncm (LIBM-FINDINGS) plus the functions it
//! lacked. Contract (normative): <= 1 ulp (target 0.502; sin/cos <= 0.7), C17 Annex F special
//! values, no errno, generated NaN = `0x7ff8_0000_0000_0000`, scalar == vector == array bits,
//! same bits on arm64 and x86-64-v3 (designed for; cross-ISA comparison not run yet). Any result
//! change bumps [`VERSION`] and implies a new spec version.
//!
//! Entry points: scalar functions at the crate root, [`array`] forms for slices (every target),
//! `neon` 2-lane forms on AArch64 (`wasm`: the same kernels on `v128`), and [`lanes`] (the width-generic SIMD abstraction the device
//! kernels are written against). For every input they return identical bits.
//! Range-specialized variants (`exp_lim`, `log_pos`, `pow_pos`, `sin_lim`, `cos_lim`) skip the
//! special-case checks; inside their stated domain they return exactly the bits of the general
//! function, outside it the result is unspecified (never a panic, never UB).

// Operation order is written out as in the derivations (`a = b + a`, not `a += b`).
#![allow(clippy::assign_op_pattern)]

mod atan;
mod common;
#[rustfmt::skip]
#[allow(dead_code)] // the generator emits every split constant; not all are used
mod consts;
mod erf;
mod exp;
mod fma;
mod hyp;
mod log;
mod misc;
mod pow;
#[cfg(any(
    test,
    all(target_family = "wasm", not(target_feature = "relaxed-simd"))
))]
mod softfma;
#[rustfmt::skip]
mod tables;
mod trig;

pub mod array;
pub mod lanes;
#[cfg(target_arch = "aarch64")]
#[allow(unsafe_code)]
pub mod neon;
/// The pair kernels of `neon.rs` on `v128` (modules with `relaxed-simd` only).
#[cfg(all(target_family = "wasm", target_feature = "relaxed-simd"))]
#[allow(unsafe_code)]
#[path = "neon.rs"]
pub mod wasm;
#[cfg(all(
    target_arch = "x86_64",
    target_feature = "avx2",
    target_feature = "fma"
))]
mod x86;

// `fma` must be one correctly rounded fma, and every x86-64 build targets
// x86-64-v3 so that it is the hardware instruction. Without it LLVM calls the C library's `fma`
// (glibc, musl and Apple's libm round correctly; measured: fs-libm golden passes on Linux x86-64
// without v3; Windows CRTs are not trusted), which is slow, and the build would silently differ
// from the shipped configuration (the release CPU gate, fs-cli `cpu.rs`, assumes v3). Refuse every
// x86-64 build without FMA; the workspace's `.cargo/config.toml` sets x86-64-v3 by default.
// rustdoc is exempt: it gets RUSTDOCFLAGS, not the target rustflags, when it documents the
// crate or collects its doctests (the doctests link the library cargo built with v3).
#[cfg(all(
    target_arch = "x86_64",
    not(target_feature = "fma"),
    not(any(doc, doctest))
))]
compile_error!(
    "fastspice on x86-64 needs hardware FMA: build with -C target-cpu=x86-64-v3. In a project of \
     your own, put these two lines into the file .cargo/config.toml next to its Cargo.toml: \
     [target.'cfg(target_arch = \"x86_64\")'] and rustflags = [\"-C\", \"target-cpu=x86-64-v3\"] \
     (RUSTFLAGS overrides that file)"
);

/// True when `f64::mul_add` compiles to a hardware fma instruction (AArch64, x86-64 with FMA);
/// otherwise it is a call to the platform's correctly rounded `fma` (same bits, slower).
pub const HARDWARE_FMA: bool = cfg!(any(target_arch = "aarch64", target_feature = "fma"));

/// libm version: 2 = deterministic NaN results (2026-10-09: `pow`, `atan2`, `hypot`, `fmod`
/// return the first NaN argument, quieted); 1 = the native ncm-derived implementation; 0 was
/// the std shim. Only NaN payloads changed from 1 to 2 (the golden hashes, which compare NaNs
/// by class, are the same).
pub const VERSION: u32 = 2;
/// True while the functions were std wrappers; false since every function is native.
pub const IS_SHIM: bool = false;

pub use atan::{acos, asin, atan, atan2};
pub use erf::{erf, erfc};
pub use exp::{exp, exp_fast, exp_fast_lim, exp_lim, exp2, expm1};
pub use fma::{fma, fma_impl, fma_ready};
pub use hyp::{acosh, asinh, atanh, cosh, sinh, tanh};
pub use log::{log, log_fast, log_pos, log1p, log2, log10};
pub use misc::{cbrt, fmod, hypot};
pub use pow::{pow, pow_pos, powi, sqrt};
pub use trig::{cos, cos_lim, sin, sin_lim, sincos, tan};

/// The NaN every function generates for invalid operands (`0x7ff8_0000_0000_0000`).
pub const GENERATED_NAN_BITS: u64 = 0x7ff8_0000_0000_0000;

//! Array entry points: `out[i] = f(x[i])` (or `f(x[i], y[i])`), bit-identical to the scalar
//! function for every element. On AArch64 and in WebAssembly modules with `relaxed-simd` pairs go
//! through the pair kernels and an odd last element through the scalar function; elsewhere every
//! element is scalar.
//!
//! Every function panics if the slice lengths differ (a caller bug, not an input condition).

#[cfg(target_arch = "aarch64")]
use crate::neon as pair;
#[cfg(all(target_family = "wasm", target_feature = "relaxed-simd"))]
use crate::wasm as pair;

macro_rules! array1 {
    ($($name:ident),*) => {$(
        #[doc = concat!("`out[i] = ", stringify!($name), "(x[i])`, bit-identical to [`crate::",
                        stringify!($name), "`].")]
        #[inline]
        pub fn $name(out: &mut [f64], x: &[f64]) {
            assert_eq!(out.len(), x.len(), "fs_libm::array: length mismatch");
            #[cfg(any(target_arch = "aarch64", all(target_family = "wasm", target_feature = "relaxed-simd")))]
            {
                let mut oc = out.chunks_exact_mut(2);
                let mut xc = x.chunks_exact(2);
                for (o, a) in (&mut oc).zip(&mut xc) {
                    let v = pair::$name(pair::from_slice(a));
                    pair::to_slice(v, o);
                }
                for (o, a) in oc.into_remainder().iter_mut().zip(xc.remainder()) {
                    *o = crate::$name(*a);
                }
            }
            #[cfg(not(any(target_arch = "aarch64", all(target_family = "wasm", target_feature = "relaxed-simd"))))]
            for (o, a) in out.iter_mut().zip(x) {
                *o = crate::$name(*a);
            }
        }
    )*};
}

macro_rules! array2 {
    ($($name:ident),*) => {$(
        #[doc = concat!("`out[i] = ", stringify!($name), "(x[i], y[i])`, bit-identical to [`crate::",
                        stringify!($name), "`].")]
        #[inline]
        pub fn $name(out: &mut [f64], x: &[f64], y: &[f64]) {
            assert!(out.len() == x.len() && x.len() == y.len(), "fs_libm::array: length mismatch");
            #[cfg(any(target_arch = "aarch64", all(target_family = "wasm", target_feature = "relaxed-simd")))]
            {
                let mut oc = out.chunks_exact_mut(2);
                let mut xc = x.chunks_exact(2);
                let mut yc = y.chunks_exact(2);
                for ((o, a), b) in (&mut oc).zip(&mut xc).zip(&mut yc) {
                    let v = pair::$name(
                        pair::from_slice(a),
                        pair::from_slice(b),
                    );
                    pair::to_slice(v, o);
                }
                for ((o, a), b) in oc.into_remainder().iter_mut().zip(xc.remainder()).zip(yc.remainder()) {
                    *o = crate::$name(*a, *b);
                }
            }
            #[cfg(not(any(target_arch = "aarch64", all(target_family = "wasm", target_feature = "relaxed-simd"))))]
            for ((o, a), b) in out.iter_mut().zip(x).zip(y) {
                *o = crate::$name(*a, *b);
            }
        }
    )*};
}

array1!(
    exp,
    exp_lim,
    exp_fast,
    exp_fast_lim,
    exp2,
    expm1,
    log,
    log_pos,
    log_fast,
    log2,
    log10,
    log1p,
    sqrt,
    sin,
    cos,
    sin_lim,
    cos_lim,
    tan,
    asin,
    acos,
    atan,
    sinh,
    cosh,
    tanh,
    asinh,
    acosh,
    atanh,
    cbrt,
    erf,
    erfc
);
array2!(pow, pow_pos, atan2, hypot, fmod);

/// `out[i] = powi(x[i], n)`, bit-identical to [`crate::powi`].
#[inline]
pub fn powi(out: &mut [f64], x: &[f64], n: i32) {
    assert_eq!(out.len(), x.len(), "fs_libm::array: length mismatch");
    #[cfg(any(
        target_arch = "aarch64",
        all(target_family = "wasm", target_feature = "relaxed-simd")
    ))]
    {
        let mut oc = out.chunks_exact_mut(2);
        let mut xc = x.chunks_exact(2);
        for (o, a) in (&mut oc).zip(&mut xc) {
            let v = pair::powi(pair::from_slice(a), n);
            pair::to_slice(v, o);
        }
        for (o, a) in oc.into_remainder().iter_mut().zip(xc.remainder()) {
            *o = crate::powi(*a, n);
        }
    }
    #[cfg(not(any(
        target_arch = "aarch64",
        all(target_family = "wasm", target_feature = "relaxed-simd")
    )))]
    for (o, a) in out.iter_mut().zip(x) {
        *o = crate::powi(*a, n);
    }
}

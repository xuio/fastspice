//! Shared test registry: every public function with its scalar, NEON (or per-lane fallback) and
//! array entry points, the system libm counterpart (comparison column only), the typical range
//! for sampling and, for range-specialized variants, the general function and the domain on
//! which they must agree bit for bit.
#![allow(dead_code, unsafe_code, clippy::disallowed_methods)]

use fs_libm as m;
#[cfg(target_arch = "aarch64")]
use fs_libm::neon as pair;
#[cfg(all(target_family = "wasm", target_feature = "relaxed-simd"))]
use fs_libm::wasm as pair;

pub mod acc;

pub type S = fn(f64, f64) -> f64;
pub type A = fn(&mut [f64], &[f64], &[f64]);
pub type V = fn([f64; 2], [f64; 2]) -> [f64; 2];

pub struct Func {
    pub name: &'static str,
    pub nargs: usize,
    pub s: S,
    pub a: A,
    pub v: V,
    /// system libm (std / libSystem), comparison only
    pub sys: S,
    pub lo: f64,
    pub hi: f64,
    pub lo2: f64,
    pub hi2: f64,
    /// range variant: must equal this function inside `dom`
    pub parent: Option<&'static str>,
    pub dom: fn(f64, f64) -> bool,
}

unsafe extern "C" {
    fn erf(x: f64) -> f64;
    fn erfc(x: f64) -> f64;
    fn fmod(x: f64, y: f64) -> f64;
}
pub fn sys_erf(x: f64) -> f64 {
    // SAFETY: plain C libm function, no pointers.
    unsafe { erf(x) }
}
pub fn sys_erfc(x: f64) -> f64 {
    // SAFETY: plain C libm function, no pointers.
    unsafe { erfc(x) }
}
pub fn sys_fmod(x: f64, y: f64) -> f64 {
    // SAFETY: plain C libm function, no pointers.
    unsafe { fmod(x, y) }
}

fn all(_: f64, _: f64) -> bool {
    true
}

#[cfg(any(
    target_arch = "aarch64",
    all(target_family = "wasm", target_feature = "relaxed-simd")
))]
macro_rules! v1 {
    ($name:ident) => {
        |x: [f64; 2], _: [f64; 2]| pair::to_lanes(pair::$name(pair::from_lanes(x[0], x[1])))
    };
}
#[cfg(not(any(
    target_arch = "aarch64",
    all(target_family = "wasm", target_feature = "relaxed-simd")
)))]
macro_rules! v1 {
    ($name:ident) => {
        |x: [f64; 2], _: [f64; 2]| [m::$name(x[0]), m::$name(x[1])]
    };
}
#[cfg(any(
    target_arch = "aarch64",
    all(target_family = "wasm", target_feature = "relaxed-simd")
))]
macro_rules! v2 {
    ($name:ident) => {
        |x: [f64; 2], y: [f64; 2]| {
            pair::to_lanes(pair::$name(
                pair::from_lanes(x[0], x[1]),
                pair::from_lanes(y[0], y[1]),
            ))
        }
    };
}
#[cfg(not(any(
    target_arch = "aarch64",
    all(target_family = "wasm", target_feature = "relaxed-simd")
)))]
macro_rules! v2 {
    ($name:ident) => {
        |x: [f64; 2], y: [f64; 2]| [m::$name(x[0], y[0]), m::$name(x[1], y[1])]
    };
}

macro_rules! f1 {
    ($name:ident, $sys:expr, $lo:expr, $hi:expr) => {
        f1!($name, $sys, $lo, $hi, None, all)
    };
    ($name:ident, $sys:expr, $lo:expr, $hi:expr, $parent:expr, $dom:expr) => {
        Func {
            name: stringify!($name),
            nargs: 1,
            s: |x, _| m::$name(x),
            a: |o, x, _| m::array::$name(o, x),
            v: v1!($name),
            sys: |x, _| ($sys)(x),
            lo: $lo,
            hi: $hi,
            lo2: 0.0,
            hi2: 0.0,
            parent: $parent,
            dom: $dom,
        }
    };
}
macro_rules! f2 {
    ($name:ident, $sys:expr, $lo:expr, $hi:expr, $lo2:expr, $hi2:expr) => {
        f2!($name, $sys, $lo, $hi, $lo2, $hi2, None, all)
    };
    ($name:ident, $sys:expr, $lo:expr, $hi:expr, $lo2:expr, $hi2:expr, $parent:expr, $dom:expr) => {
        Func {
            name: stringify!($name),
            nargs: 2,
            s: |x, y| m::$name(x, y),
            a: |o, x, y| m::array::$name(o, x, y),
            v: v2!($name),
            sys: $sys,
            lo: $lo,
            hi: $hi,
            lo2: $lo2,
            hi2: $hi2,
            parent: $parent,
            dom: $dom,
        }
    };
}

#[cfg(any(
    target_arch = "aarch64",
    all(target_family = "wasm", target_feature = "relaxed-simd")
))]
fn powi_v(x: [f64; 2], y: [f64; 2]) -> [f64; 2] {
    let (n0, n1) = (y[0] as i32, y[1] as i32);
    if n0 == n1 {
        pair::to_lanes(pair::powi(pair::from_lanes(x[0], x[1]), n0))
    } else {
        [m::powi(x[0], n0), m::powi(x[1], n1)]
    }
}
#[cfg(not(any(
    target_arch = "aarch64",
    all(target_family = "wasm", target_feature = "relaxed-simd")
)))]
fn powi_v(x: [f64; 2], y: [f64; 2]) -> [f64; 2] {
    [m::powi(x[0], y[0] as i32), m::powi(x[1], y[1] as i32)]
}

fn dom_exp_lim(x: f64, _: f64) -> bool {
    x.abs() <= 708.0
}
fn dom_log_pos(x: f64, _: f64) -> bool {
    (f64::MIN_POSITIVE..f64::INFINITY).contains(&x)
}
fn dom_trig_lim(x: f64, _: f64) -> bool {
    x.abs() < 268435456.0
}
fn dom_pow_pos(x: f64, y: f64) -> bool {
    if !(f64::MIN_POSITIVE..f64::INFINITY).contains(&x) {
        return false;
    }
    let ay = y.abs();
    if !(ay >= 2f64.powi(-65) && ay < 2f64.powi(63)) {
        return false;
    }
    if y == 2.0 || y == 1.0 || y == -1.0 || y == 0.5 {
        return false;
    }
    (y * m::log(x)).abs() <= 700.0 // conservative margin vs 708
}

pub fn funcs() -> Vec<Func> {
    vec![
        f1!(exp, f64::exp, -50.0, 50.0),
        f1!(exp_lim, f64::exp, -708.0, 708.0, Some("exp"), dom_exp_lim),
        f1!(exp2, f64::exp2, -60.0, 60.0),
        f1!(expm1, f64::exp_m1, -2.0, 2.0),
        f1!(log, f64::ln, 1e-6, 1e6),
        f1!(log_pos, f64::ln, 1e-6, 1e6, Some("log"), dom_log_pos),
        f1!(exp_fast, f64::exp, -50.0, 50.0),
        f1!(
            exp_fast_lim,
            f64::exp,
            -708.0,
            708.0,
            Some("exp_fast"),
            dom_exp_lim
        ),
        f1!(log_fast, f64::ln, 1e-6, 1e6),
        f1!(log2, f64::log2, 1e-6, 1e6),
        f1!(log10, f64::log10, 1e-6, 1e6),
        f1!(log1p, f64::ln_1p, -0.5, 2.0),
        f2!(pow, f64::powf, 0.0, 10.0, -5.0, 5.0),
        f2!(
            pow_pos,
            f64::powf,
            1e-3,
            1e3,
            -5.0,
            5.0,
            Some("pow"),
            dom_pow_pos
        ),
        Func {
            name: "powi",
            nargs: 2,
            s: |x, y| m::powi(x, y as i32),
            a: |o, x, y| {
                for i in 0..o.len() {
                    m::array::powi(&mut o[i..=i], &x[i..=i], y[i] as i32);
                }
            },
            v: powi_v,
            sys: |x, y| x.powi(y as i32),
            lo: -3.0,
            hi: 3.0,
            lo2: -40.0,
            hi2: 40.0,
            parent: None,
            dom: all,
        },
        f1!(sqrt, f64::sqrt, 0.0, 1e6),
        f1!(sin, f64::sin, -10.0, 10.0),
        f1!(cos, f64::cos, -10.0, 10.0),
        f1!(sin_lim, f64::sin, -1e4, 1e4, Some("sin"), dom_trig_lim),
        f1!(cos_lim, f64::cos, -1e4, 1e4, Some("cos"), dom_trig_lim),
        f1!(tan, f64::tan, -10.0, 10.0),
        f1!(asin, f64::asin, -1.0, 1.0),
        f1!(acos, f64::acos, -1.0, 1.0),
        f1!(atan, f64::atan, -4.0, 4.0),
        f2!(atan2, f64::atan2, -4.0, 4.0, -4.0, 4.0),
        f1!(tanh, f64::tanh, -5.0, 5.0),
        f1!(sinh, f64::sinh, -5.0, 5.0),
        f1!(cosh, f64::cosh, -5.0, 5.0),
        f1!(asinh, f64::asinh, -5.0, 5.0),
        f1!(acosh, f64::acosh, 1.0, 10.0),
        f1!(atanh, f64::atanh, -1.0, 1.0),
        f1!(cbrt, f64::cbrt, -10.0, 10.0),
        f2!(hypot, f64::hypot, -10.0, 10.0, -10.0, 10.0),
        f1!(erf, sys_erf, -4.0, 4.0),
        f1!(erfc, sys_erfc, -4.0, 10.0),
        f2!(fmod, sys_fmod, -100.0, 100.0, -10.0, 10.0),
    ]
}

pub fn find(name: &str) -> Option<Func> {
    funcs().into_iter().find(|f| f.name == name)
}

pub fn same(a: f64, b: f64) -> bool {
    a.to_bits() == b.to_bits()
}

/// splitmix64
pub struct Rng(pub u64);
impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    pub fn unif(&mut self, a: f64, b: f64) -> f64 {
        a + (b - a) * ((self.next() >> 11) as f64 * (1.0 / 9007199254740992.0))
    }
}

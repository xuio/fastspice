//! A small lane abstraction for the vector-first device kernels (BJT, JFET,
//! MOS2/3). Device equations are written once, generic over [`Real`]; T0 instantiates them with
//! `f64` (one instance per call, the scalar spec function) and T1 with [`F2`] (two instances
//! per call). Every lane operation is the same IEEE operation the scalar code performs, and the
//! transcendental functions come from fs-libm, whose scalar, NEON and array forms return
//! identical bits, so both widths give identical bits by construction.
//!
//! Branches on per-lane values are written as selects ([`Real::sel`]): both sides are computed
//! and one is chosen per lane. A side that is not chosen may hold any value (inf, NaN): it never
//! reaches an output. Conditions uniform over a group (analysis mode, method, order) stay
//! ordinary `if`s.
//!
//! The kernels only use the methods below; [`F2`] / [`M2`] sit on the shared lane type
//! `fs_libm::lanes::W2` (NEON registers and all-ones masks instead of `[f64; 2]` /
//! `[u64; 2]`; BJT/JFET/MOS2/MOS3 decks 9-15 % fewer cycles on M4, identical bits).

pub mod group;
#[cfg(test)]
pub mod testutil;

use core::ops::{Add, Div, Mul, Neg, Sub};

use fs_libm::lanes::{F2 as LF2, Lanes, M2 as LM2, W2};

/// Per-lane boolean mask.
pub trait Mask: Copy {
    fn and(self, o: Self) -> Self;
    fn or(self, o: Self) -> Self;
    fn not(self) -> Self;
    /// Lane `i` as a bool.
    fn get(self, i: usize) -> bool;
    fn splat(b: bool) -> Self;
    /// True if any lane is set.
    fn any(self) -> bool;
    /// True if every lane is set.
    #[inline(always)]
    fn all(self) -> bool {
        !self.not().any()
    }
}

impl Mask for bool {
    #[inline(always)]
    fn and(self, o: bool) -> bool {
        self & o
    }
    #[inline(always)]
    fn or(self, o: bool) -> bool {
        self | o
    }
    #[inline(always)]
    fn not(self) -> bool {
        !self
    }
    #[inline(always)]
    fn get(self, _i: usize) -> bool {
        self
    }
    #[inline(always)]
    fn splat(b: bool) -> bool {
        b
    }
    #[inline(always)]
    fn any(self) -> bool {
        self
    }
}

/// A vector of `W` f64 lanes with lane-wise IEEE arithmetic.
pub trait Real:
    Copy
    + Send
    + Sync
    + 'static
    + Add<Output = Self>
    + Sub<Output = Self>
    + Mul<Output = Self>
    + Div<Output = Self>
    + Neg<Output = Self>
{
    type M: Mask;
    const W: usize;
    fn splat(x: f64) -> Self;
    /// Lane `i`.
    fn get(self, i: usize) -> f64;
    /// Build from a per-lane function.
    fn from_fn(f: impl FnMut(usize) -> f64) -> Self;
    /// Lanes from `s[..W]` (one vector load; the values of `from_fn(|i| s[i])`).
    fn load(s: &[f64]) -> Self;
    /// The lanes into `s[..W]` (one vector store).
    fn store(self, s: &mut [f64]);
    fn lt(self, o: Self) -> Self::M;
    fn le(self, o: Self) -> Self::M;
    fn gt(self, o: Self) -> Self::M;
    fn ge(self, o: Self) -> Self::M;
    fn eq(self, o: Self) -> Self::M;
    /// `m ? a : b` per lane.
    fn sel(m: Self::M, a: Self, b: Self) -> Self;
    fn abs(self) -> Self;
    fn exp(self) -> Self;
    fn log(self) -> Self;
    fn sqrt(self) -> Self;
    fn tan(self) -> Self;
    fn pow(self, y: Self) -> Self;
    /// `a > b ? a : b` per lane (fs_spec::fmax).
    #[inline(always)]
    fn fmax(self, o: Self) -> Self {
        Self::sel(self.gt(o), self, o)
    }
    /// `a < b ? a : b` per lane (fs_spec::fmin).
    #[inline(always)]
    fn fmin(self, o: Self) -> Self {
        Self::sel(self.lt(o), self, o)
    }
    /// True if every lane is finite.
    fn all_finite(self) -> bool {
        (0..Self::W).all(|i| self.get(i).is_finite())
    }
}

impl Real for f64 {
    type M = bool;
    const W: usize = 1;
    #[inline(always)]
    fn splat(x: f64) -> f64 {
        x
    }
    #[inline(always)]
    fn get(self, _i: usize) -> f64 {
        self
    }
    #[inline(always)]
    fn from_fn(mut f: impl FnMut(usize) -> f64) -> f64 {
        f(0)
    }
    #[inline(always)]
    fn load(s: &[f64]) -> f64 {
        s[0]
    }
    #[inline(always)]
    fn store(self, s: &mut [f64]) {
        s[0] = self;
    }
    #[inline(always)]
    fn lt(self, o: f64) -> bool {
        self < o
    }
    #[inline(always)]
    fn le(self, o: f64) -> bool {
        self <= o
    }
    #[inline(always)]
    fn gt(self, o: f64) -> bool {
        self > o
    }
    #[inline(always)]
    fn ge(self, o: f64) -> bool {
        self >= o
    }
    #[inline(always)]
    fn eq(self, o: f64) -> bool {
        self == o
    }
    #[inline(always)]
    fn sel(m: bool, a: f64, b: f64) -> f64 {
        if m { a } else { b }
    }
    #[inline(always)]
    fn abs(self) -> f64 {
        f64::abs(self)
    }
    #[inline(always)]
    fn exp(self) -> f64 {
        fs_libm::exp(self)
    }
    #[inline(always)]
    fn log(self) -> f64 {
        fs_libm::log(self)
    }
    #[inline(always)]
    fn sqrt(self) -> f64 {
        fs_libm::sqrt(self)
    }
    #[inline(always)]
    fn tan(self) -> f64 {
        fs_libm::tan(self)
    }
    #[inline(always)]
    fn pow(self, y: f64) -> f64 {
        fs_libm::pow(self, y)
    }
}

/// Two-lane mask on the shared lane type [`W2`] (all-ones lanes = true; a NEON register on
/// AArch64): comparisons, selects and mask logic stay in vector registers (the
/// former `[u64; 2]` form went through general registers).
#[derive(Clone, Copy, Debug)]
pub struct M2(LM2);

impl PartialEq for M2 {
    fn eq(&self, o: &M2) -> bool {
        self.get(0) == o.get(0) && self.get(1) == o.get(1)
    }
}
impl Eq for M2 {}

impl Mask for M2 {
    #[inline(always)]
    fn and(self, o: M2) -> M2 {
        M2(W2::mand(self.0, o.0))
    }
    #[inline(always)]
    fn or(self, o: M2) -> M2 {
        M2(W2::mor(self.0, o.0))
    }
    #[inline(always)]
    fn not(self) -> M2 {
        M2(W2::mnot(self.0))
    }
    #[inline(always)]
    fn get(self, i: usize) -> bool {
        W2::mget(self.0, i)
    }
    #[inline(always)]
    fn splat(b: bool) -> M2 {
        M2(W2::mfrom_fn(|_| b))
    }
    #[inline(always)]
    fn any(self) -> bool {
        W2::any(self.0)
    }
}

/// Two f64 lanes on the shared lane type [`W2`]: lane-wise IEEE operations and the fs_libm
/// NEON kernels on AArch64 (the scalar bits), a portable pair elsewhere.
#[derive(Clone, Copy, Debug)]
pub struct F2(LF2);

impl F2 {
    /// Lanes `(a, b)`.
    #[inline(always)]
    pub fn new(a: f64, b: f64) -> F2 {
        F2(W2::from_fn(|k| if k == 0 { a } else { b }))
    }
}

impl Default for F2 {
    #[inline(always)]
    fn default() -> F2 {
        F2(W2::splat(0.0))
    }
}

impl PartialEq for F2 {
    fn eq(&self, o: &F2) -> bool {
        self.get(0) == o.get(0) && self.get(1) == o.get(1)
    }
}

macro_rules! f2_binop {
    ($tr:ident, $f:ident, $op:tt) => {
        impl $tr for F2 {
            type Output = F2;
            #[inline(always)]
            fn $f(self, o: F2) -> F2 {
                F2(self.0 $op o.0)
            }
        }
    };
}
f2_binop!(Add, add, +);
f2_binop!(Sub, sub, -);
f2_binop!(Mul, mul, *);
f2_binop!(Div, div, /);

impl Neg for F2 {
    type Output = F2;
    #[inline(always)]
    fn neg(self) -> F2 {
        F2(-self.0)
    }
}

macro_rules! f2_un {
    ($name:ident) => {
        #[inline(always)]
        fn $name(self) -> F2 {
            F2(W2::$name(self.0))
        }
    };
}

macro_rules! f2_cmp {
    ($name:ident) => {
        #[inline(always)]
        fn $name(self, o: F2) -> M2 {
            M2(W2::$name(self.0, o.0))
        }
    };
}

impl Real for F2 {
    type M = M2;
    const W: usize = 2;
    #[inline(always)]
    fn splat(x: f64) -> F2 {
        F2(W2::splat(x))
    }
    #[inline(always)]
    fn get(self, i: usize) -> f64 {
        W2::get(self.0, i)
    }
    #[inline(always)]
    fn from_fn(f: impl FnMut(usize) -> f64) -> F2 {
        F2(W2::from_fn(f))
    }
    #[inline(always)]
    fn load(s: &[f64]) -> F2 {
        F2(W2::load(s))
    }
    #[inline(always)]
    fn store(self, s: &mut [f64]) {
        W2::store(self.0, s);
    }
    f2_cmp!(lt);
    f2_cmp!(le);
    f2_cmp!(gt);
    f2_cmp!(ge);
    f2_cmp!(eq);
    #[inline(always)]
    fn sel(m: M2, a: F2, b: F2) -> F2 {
        F2(W2::sel(m.0, a.0, b.0))
    }
    f2_un!(abs);
    f2_un!(exp);
    f2_un!(log);
    f2_un!(sqrt);
    #[inline(always)]
    fn tan(self) -> F2 {
        F2(W2::map(self.0, fs_libm::tan))
    }
    #[inline(always)]
    fn pow(self, y: F2) -> F2 {
        let (a, b) = (self.get(0), self.get(1));
        let (c, d) = (y.get(0), y.get(1));
        #[cfg(target_arch = "aarch64")]
        {
            let r = fs_libm::neon::to_lanes(fs_libm::neon::pow(
                fs_libm::neon::from_lanes(a, b),
                fs_libm::neon::from_lanes(c, d),
            ));
            F2::new(r[0], r[1])
        }
        #[cfg(all(target_family = "wasm", target_feature = "relaxed-simd"))]
        {
            let r = fs_libm::wasm::to_lanes(fs_libm::wasm::pow(
                fs_libm::wasm::from_lanes(a, b),
                fs_libm::wasm::from_lanes(c, d),
            ));
            F2::new(r[0], r[1])
        }
        #[cfg(not(any(
            target_arch = "aarch64",
            all(target_family = "wasm", target_feature = "relaxed-simd")
        )))]
        {
            F2::new(fs_libm::pow(a, c), fs_libm::pow(b, d))
        }
    }
}

/// Declare a per-lane parameter struct (every field a lane value) and its pair packing.
#[macro_export]
macro_rules! lane_struct {
    ($(#[$m:meta])* $name:ident { $($f:ident),* $(,)? }) => {
        $(#[$m])*
        #[derive(Clone, Copy, Debug, Default, PartialEq)]
        pub struct $name<R> { $(pub $f: R),* }
        impl $name<f64> {
            /// Pack two instances' parameters into one two-lane value.
            pub fn pack2(a: &Self, b: &Self) -> $name<$crate::devlanes::F2> {
                $name { $($f: $crate::devlanes::F2::new(a.$f, b.$f)),* }
            }
        }
        impl<R: $crate::devlanes::Real> $name<R> {
            /// The scalar parameters of lane `i` (for per-lane scalar sub-functions).
            #[allow(dead_code)]
            pub fn lane(&self, i: usize) -> $name<f64> {
                $name { $($f: self.$f.get(i)),* }
            }
        }
    };
}

/// pn-junction limiting (fs_spec::limit::pnjlim) per lane: returns `(v, limited)`.
#[inline(always)]
pub fn pnjlim<R: Real>(vnew: R, vold: R, vt: R, vcrit: R) -> (R, R::M) {
    let two_vt = vt + vt;
    // (the `vold <= 0` step only for `vnew > vt`: fs_spec::limit::pnjlim)
    let pos = vold.gt(R::splat(0.0));
    let lim = vnew
        .gt(vcrit)
        .and((vnew - vold).abs().gt(two_vt))
        .and(pos.or(vnew.gt(vt)));
    if !lim.any() {
        // the common case (no lane limited): no logarithm at all
        return (vnew, lim);
    }
    let one = R::splat(1.0);
    let arg = one + (vnew - vold) / vt;
    let a_ok = arg.gt(R::splat(0.0));
    // one logarithm per lane, of the argument the lane's branch needs (1 for lanes that do not
    // use it, so every lane stays on the vector fast path)
    let la = R::sel(lim, R::sel(pos, R::sel(a_ok, arg, one), vnew / vt), one);
    let l = la.log();
    let v_pos = R::sel(a_ok, vold + vt * l, vcrit);
    let v_neg = vt * l;
    let v = R::sel(lim, R::sel(pos, v_pos, v_neg), vnew);
    (v, lim)
}

/// The integration of a nonlinear charge ([`crate::api::integrate`]) per lane: `i0` from the
/// charge `q0` and the history `q1, q2, q3` (states 1..3) and `i1` (current state 1).
#[inline(always)]
pub fn integrate<R: Real>(cx: &crate::api::StepCx, q0: R, qh: [R; 3], i1: R) -> R {
    let ag = &cx.ag;
    match (cx.method, cx.order) {
        (fs_ir::Method::Gear, ord) => {
            let mut acc = R::splat(0.0);
            for k in (1..=ord as usize).rev() {
                acc = acc + R::splat(ag[k]) * qh[k - 1];
            }
            acc + R::splat(ag[0]) * q0
        }
        (_, 1) => R::splat(ag[0]) * q0 + R::splat(ag[1]) * qh[0],
        _ => -i1 * R::splat(ag[1]) + R::splat(ag[0]) * (q0 - qh[0]),
    }
}

/// [`crate::lanes::charge_noise`] of the charge `q0` with the capacitance `cap`.
#[inline(always)]
pub fn charge_noise<R: Real>(cx: &crate::api::StepCx, q0: R, cap: R) -> R {
    R::splat(8.0 * f64::EPSILON * cx.ag[0]) * (q0.abs() + cap.abs())
}

/// [`integrate`] with the history read from the kernel state `st` (charge state `q`, current
/// state `i`) only as far as the method and order need it (the same values
/// and operations as `integrate(cx, q0, [h(0, q), h(1, q), h(2, q)], h(0, i))`).
#[inline(always)]
pub fn integrate_st<R: Real>(
    cx: &crate::api::StepCx,
    q0: R,
    st: &group::KState,
    q: usize,
    i: usize,
) -> R {
    let ag = &cx.ag;
    match (cx.method, cx.order) {
        (fs_ir::Method::Gear, ord) => {
            let mut acc = R::splat(0.0);
            for k in (1..=ord as usize).rev() {
                acc = acc + R::splat(ag[k]) * st.h::<R>(k - 1, q);
            }
            acc + R::splat(ag[0]) * q0
        }
        (_, 1) => R::splat(ag[0]) * q0 + R::splat(ag[1]) * st.h::<R>(0, q),
        _ => -st.h::<R>(0, i) * R::splat(ag[1]) + R::splat(ag[0]) * (q0 - st.h::<R>(0, q)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pnjlim_matches_scalar_spec() {
        let mut s = 0x1234_5678_u64;
        let mut rnd = || {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            (s >> 11) as f64 / (1u64 << 53) as f64
        };
        let vt = 0.025875;
        for (n, is) in [(20000, 1e-14), (20000, 0.41)] {
            let vc = fs_spec::limit::vcrit(vt, is);
            for _ in 0..n {
                let a = (rnd() - 0.3) * 6.0;
                let b = (rnd() - 0.3) * 6.0;
                let c = (rnd() - 0.3) * 6.0;
                let d = (rnd() - 0.3) * 6.0;
                let (v0, l0) = fs_spec::limit::pnjlim(a, b, vt, vc);
                let (v1, l1) = fs_spec::limit::pnjlim(c, d, vt, vc);
                let (w, m) = pnjlim(F2::new(a, c), F2::new(b, d), F2::splat(vt), F2::splat(vc));
                assert_eq!(w.get(0).to_bits(), v0.to_bits());
                assert_eq!(w.get(1).to_bits(), v1.to_bits());
                assert_eq!([m.get(0), m.get(1)], [l0, l1]);
                let (s0, k0) = pnjlim(a, b, vt, vc);
                assert_eq!((s0.to_bits(), k0), (v0.to_bits(), l0));
            }
        }
    }

    /// Micro timing of the lane primitives (ignored; quiet host).
    #[test]
    #[ignore]
    fn lane_primitive_timing() {
        let n = 2_000_000;
        let xs: Vec<f64> = (0..n).map(|i| -3.0 + (i % 1000) as f64 * 0.006).collect();
        let t = std::time::Instant::now();
        let mut acc = 0.0;
        for &x in &xs {
            acc += fs_libm::exp(x);
        }
        let s = t.elapsed().as_nanos() as f64 / n as f64;
        let t = std::time::Instant::now();
        let mut acc2 = F2::splat(0.0);
        for c in xs.chunks_exact(2) {
            acc2 = acc2 + F2::new(c[0], c[1]).exp();
        }
        let v = t.elapsed().as_nanos() as f64 / n as f64;
        let t = std::time::Instant::now();
        let mut acc3 = F2::splat(1.0);
        for c in xs.chunks_exact(2) {
            let a = F2::new(c[0], c[1]);
            let m = a.gt(F2::splat(0.0));
            acc3 = F2::sel(m, acc3 * a + F2::splat(1.0), acc3 - a / F2::splat(3.0));
        }
        let ar = t.elapsed().as_nanos() as f64 / n as f64;
        let t = std::time::Instant::now();
        let mut acc4 = 1.0;
        for &a in &xs {
            acc4 = if a > 0.0 {
                acc4 * a + 1.0
            } else {
                acc4 - a / 3.0
            };
        }
        let sr = t.elapsed().as_nanos() as f64 / n as f64;
        eprintln!(
            "exp: scalar {s:.2} ns, F2 {v:.2} ns per value; arith+sel: F2 {ar:.2} ns, scalar {sr:.2} ns per value ({acc} {:?} {:?} {acc4})",
            acc2.0, acc3.0
        );
    }

    #[test]
    fn f2_libm_matches_scalar() {
        for &(a, b) in &[(0.5, -3.0), (700.0, 1e-300), (-745.5, 2.0), (1e-3, 88.0)] {
            let v = F2::new(a, b);
            assert_eq!(v.exp().get(0).to_bits(), fs_libm::exp(a).to_bits());
            assert_eq!(v.exp().get(1).to_bits(), fs_libm::exp(b).to_bits());
            assert_eq!(
                v.abs().log().get(1).to_bits(),
                fs_libm::log(b.abs()).to_bits()
            );
            assert_eq!(
                v.abs().sqrt().get(0).to_bits(),
                fs_libm::sqrt(a.abs()).to_bits()
            );
        }
    }
}

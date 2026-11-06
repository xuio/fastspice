//! Lane-generic arithmetic for vector-first device kernels.
//!
//! A kernel is written once, generic over [`Real`], and instantiated with `f64` (one lane: the
//! scalar spec function, T0) and [`L2`] (two lanes: the T1 kernel). Data-dependent regions are
//! written as both branches plus [`Real::sel`], so every lane executes the same IEEE operations
//! in the same order as the scalar instantiation and the results are bit-identical
//! Transcendentals go through `fs_libm` (scalar functions, and the NEON 2-lane kernels on
//! AArch64, which return exactly the scalar bits). No fma anywhere (no contraction).
//!
//! The kernels only use this trait; [`L2`] sits on the shared lane type `fs_libm::lanes::W2`
//! (NEON registers and all-ones masks instead of `[f64; 2]` / `[bool; 2]`, whose
//! masks went through general registers; sram_bsim3 -7 %, ro_bsim3_x10 -8 % cycles on M4).

use core::ops::{Add, BitAnd, BitOr, Div, Mul, Neg, Not, Sub};

use fs_libm::lanes::{F2, F4, Lanes, M2 as LM2, M4 as LM4, W2, W4};

/// A lane mask: per-lane booleans.
pub trait Mask: Copy + BitAnd<Output = Self> + BitOr<Output = Self> + Not<Output = Self> {
    fn any(self) -> bool;
    fn all(self) -> bool;
}

impl Mask for bool {
    #[inline(always)]
    fn any(self) -> bool {
        self
    }
    #[inline(always)]
    fn all(self) -> bool {
        self
    }
}

/// Real numbers over lanes. Every operation is lane-wise and IEEE correctly rounded (`+ - * /`,
/// `sqrt`) or a deterministic `fs_libm` function (`exp`, `log`, `pow`).
pub trait Real:
    Copy
    + Default
    + Add<Output = Self>
    + Sub<Output = Self>
    + Mul<Output = Self>
    + Div<Output = Self>
    + Neg<Output = Self>
    + Add<f64, Output = Self>
    + Sub<f64, Output = Self>
    + Mul<f64, Output = Self>
    + Div<f64, Output = Self>
{
    type M: Mask;
    /// Broadcast a constant.
    fn c(x: f64) -> Self;
    fn sqrt(self) -> Self;
    fn exp(self) -> Self;
    fn log(self) -> Self;
    /// [`fs_libm::exp_fast`] (SPEC option `fs_fastexp`; <= 1 ulp from [`Real::exp`]).
    fn exp_fast(self) -> Self;
    /// [`fs_libm::log_fast`] (SPEC option `fs_fastexp`; <= 1 ulp from [`Real::log`]).
    fn log_fast(self) -> Self;
    /// `exp` or, with `fast` (the run's `fs_fastexp`), [`Real::exp_fast`].
    #[inline(always)]
    fn exp_m(self, fast: bool) -> Self {
        if fast { self.exp_fast() } else { self.exp() }
    }
    /// `log` or, with `fast`, [`Real::log_fast`].
    #[inline(always)]
    fn log_m(self, fast: bool) -> Self {
        if fast { self.log_fast() } else { self.log() }
    }
    fn abs(self) -> Self;
    fn lt(self, o: Self) -> Self::M;
    fn le(self, o: Self) -> Self::M;
    fn gt(self, o: Self) -> Self::M;
    fn ge(self, o: Self) -> Self::M;
    fn eq(self, o: Self) -> Self::M;
    /// Per lane: `m ? a : b`.
    fn sel(m: Self::M, a: Self, b: Self) -> Self;
    /// `k - self` for a constant `k` (`f64 - T` cannot be an operator on a generic `T`).
    #[inline(always)]
    fn rsub(self, k: f64) -> Self {
        Self::c(k) - self
    }
    /// `k / self`.
    #[inline(always)]
    fn rdiv(self, k: f64) -> Self {
        Self::c(k) / self
    }
}

impl Real for f64 {
    type M = bool;
    #[inline(always)]
    fn c(x: f64) -> f64 {
        x
    }
    #[inline(always)]
    fn sqrt(self) -> f64 {
        fs_libm::sqrt(self)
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
    fn exp_fast(self) -> f64 {
        fs_libm::exp_fast(self)
    }
    #[inline(always)]
    fn log_fast(self) -> f64 {
        fs_libm::log_fast(self)
    }
    #[inline(always)]
    fn abs(self) -> f64 {
        f64::abs(self)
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
}

/// A lane-vector [`Real`] `$l` with mask `$m` on the shared lane width `$w` (vector `$wf`, mask
/// `$wm`): lane-wise IEEE operations, so the bits equal the scalar instantiation's
/// (one definition for [`L2`] and [`L4`], so the widths cannot drift).
macro_rules! lane_real {
    ($(#[$doc:meta])* $l:ident, $m:ident, $w:ident, $wf:ident, $wm:ident, $n:literal) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug)]
        pub struct $l($wf);

        /// Mask of the lane vector (all-ones lanes = true): comparisons, selects and mask logic
        /// stay in vector registers.
        #[derive(Clone, Copy, Debug)]
        pub struct $m($wm);

        impl $l {
            /// Lane `k` (`k < N`).
            #[inline(always)]
            pub fn lane(self, k: usize) -> f64 {
                $w::get(self.0, k)
            }
            /// Lanes `v[0..N]`.
            #[inline(always)]
            pub fn from_arr(v: [f64; $n]) -> $l {
                $l($w::from_fn(|k| v[k]))
            }
        }

        impl Default for $l {
            #[inline(always)]
            fn default() -> $l {
                $l($w::splat(0.0))
            }
        }

        impl PartialEq for $l {
            fn eq(&self, o: &$l) -> bool {
                (0..$n).all(|k| self.lane(k) == o.lane(k))
            }
        }

        impl $m {
            /// Lane `k` (`k < N`).
            pub fn lane(self, k: usize) -> bool {
                $w::mget(self.0, k)
            }
        }

        impl PartialEq for $m {
            fn eq(&self, o: &$m) -> bool {
                (0..$n).all(|k| self.lane(k) == o.lane(k))
            }
        }
        impl Eq for $m {}

        impl BitAnd for $m {
            type Output = $m;
            #[inline(always)]
            fn bitand(self, o: $m) -> $m {
                $m($w::mand(self.0, o.0))
            }
        }
        impl BitOr for $m {
            type Output = $m;
            #[inline(always)]
            fn bitor(self, o: $m) -> $m {
                $m($w::mor(self.0, o.0))
            }
        }
        impl Not for $m {
            type Output = $m;
            #[inline(always)]
            fn not(self) -> $m {
                $m($w::mnot(self.0))
            }
        }
        impl Mask for $m {
            #[inline(always)]
            fn any(self) -> bool {
                $w::any(self.0)
            }
            #[inline(always)]
            fn all(self) -> bool {
                $w::all(self.0)
            }
        }

        lane_binop!($l, $w, Add, add, +);
        lane_binop!($l, $w, Sub, sub, -);
        lane_binop!($l, $w, Mul, mul, *);
        lane_binop!($l, $w, Div, div, /);

        impl Neg for $l {
            type Output = $l;
            #[inline(always)]
            fn neg(self) -> $l {
                $l(-self.0)
            }
        }

        impl Real for $l {
            type M = $m;
            #[inline(always)]
            fn c(x: f64) -> $l {
                $l($w::splat(x))
            }
            lane_un!($l, $w, sqrt);
            lane_un!($l, $w, exp);
            lane_un!($l, $w, log);
            lane_un!($l, $w, exp_fast);
            lane_un!($l, $w, log_fast);
            lane_un!($l, $w, abs);
            lane_cmp!($l, $m, $w, lt);
            lane_cmp!($l, $m, $w, le);
            lane_cmp!($l, $m, $w, gt);
            lane_cmp!($l, $m, $w, ge);
            lane_cmp!($l, $m, $w, eq);
            #[inline(always)]
            fn sel(m: $m, a: $l, b: $l) -> $l {
                $l($w::sel(m.0, a.0, b.0))
            }
        }

        impl GetLane for $l {
            #[inline(always)]
            fn get_lane(self, k: usize) -> f64 {
                $w::get(self.0, k)
            }
        }

        impl FromBool for $m {
            #[inline(always)]
            fn splat(b: bool) -> $m {
                $m($w::mfrom_fn(|_| b))
            }
        }
    };
}

macro_rules! lane_binop {
    ($l:ident, $w:ident, $tr:ident, $f:ident, $op:tt) => {
        impl $tr for $l {
            type Output = $l;
            #[inline(always)]
            fn $f(self, o: $l) -> $l {
                $l(self.0 $op o.0)
            }
        }
        impl $tr<f64> for $l {
            type Output = $l;
            #[inline(always)]
            fn $f(self, o: f64) -> $l {
                $l(self.0 $op $w::splat(o))
            }
        }
    };
}

macro_rules! lane_cmp {
    ($l:ident, $m:ident, $w:ident, $f:ident) => {
        #[inline(always)]
        fn $f(self, o: $l) -> $m {
            $m($w::$f(self.0, o.0))
        }
    };
}

macro_rules! lane_un {
    ($l:ident, $w:ident, $f:ident) => {
        #[inline(always)]
        fn $f(self) -> $l {
            $l($w::$f(self.0))
        }
    };
}

lane_real!(
    /// Two lanes of `f64` on the shared lane type [`W2`] (a NEON register on AArch64, a portable
    /// pair elsewhere); transcendentals are the `fs_libm` NEON kernels on AArch64 (the scalar
    /// bits).
    L2, M2, W2, F2, LM2, 2
);
lane_real!(
    /// Four lanes of `f64` on [`W4`] (AVX2 on x86-64, a portable quadruple elsewhere)
    /// transcendentals are the scalar `fs_libm` functions per lane.
    L4, M4, W4, F4, LM4, 4
);

impl L2 {
    /// Lanes `(a, b)`.
    #[inline(always)]
    pub fn new(a: f64, b: f64) -> L2 {
        L2(W2::from_fn(|k| if k == 0 { a } else { b }))
    }
}

/// Lane `k` of a lane vector (the kernel outputs' store, generic over the width).
pub trait GetLane: Copy {
    fn get_lane(self, k: usize) -> f64;
}

/// Mask from a per-lane boolean (scalar group constants are broadcast with `Real::c`).
pub trait FromBool: Mask {
    fn splat(b: bool) -> Self;
}
impl FromBool for bool {
    #[inline(always)]
    fn splat(b: bool) -> bool {
        b
    }
}

//! `extern "C"` entry points the generated code calls for the ops it does not inline: every
//! op whose result involves fs-libm (and the rare rounding ops). Each is `prim`'s own function
//! with a constant op, so its bits are `prim::eval`'s by construction.

use fs_expr::prim::{self, H1};
use fs_ir::Op;

pub(crate) type F1 = extern "C" fn(f64) -> f64;
pub(crate) type F2 = extern "C" fn(f64, f64) -> f64;
pub(crate) type F3 = extern "C" fn(f64, f64, f64) -> f64;

macro_rules! value1 {
    ($($name:ident => $op:ident),* $(,)?) => {
        $(extern "C" fn $name(a: f64) -> f64 {
            prim::eval(Op::$op, &[a])
        })*
        /// The wrapper of a unary value op, if it is not inlined.
        pub(crate) fn value1(op: Op) -> Option<F1> {
            match op {
                $(Op::$op => Some($name),)*
                _ => None,
            }
        }
    };
}

value1!(
    v_exp => Exp,
    v_ln => Ln,
    v_log10 => Log10,
    v_sin => Sin,
    v_cos => Cos,
    v_tan => Tan,
    v_asin => Asin,
    v_acos => Acos,
    v_atan => Atan,
    v_sinh => Sinh,
    v_cosh => Cosh,
    v_tanh => Tanh,
    v_asinh => Asinh,
    v_acosh => Acosh,
    v_atanh => Atanh,
    v_int => Int,
    v_floor => Floor,
    v_ceil => Ceil,
    v_round => Round,
);

macro_rules! value2 {
    ($($name:ident => $op:ident),* $(,)?) => {
        $(extern "C" fn $name(a: f64, b: f64) -> f64 {
            prim::eval(Op::$op, &[a, b])
        })*
        /// The wrapper of a binary value op, if it is not inlined.
        pub(crate) fn value2(op: Op) -> Option<F2> {
            match op {
                $(Op::$op => Some($name),)*
                _ => None,
            }
        }
    };
}

value2!(
    v_pow => Pow,
    v_atan2 => Atan2,
    v_hypot => Hypot,
    v_pwr => Pwr,
    v_pwrs => Pwrs,
);

macro_rules! value3 {
    ($($name:ident => $op:ident),* $(,)?) => {
        $(extern "C" fn $name(a: f64, b: f64, c: f64) -> f64 {
            prim::eval(Op::$op, &[a, b, c])
        })*
        /// The wrapper of a ternary value op, if it is not inlined.
        pub(crate) fn value3(op: Op) -> Option<F3> {
            match op {
                $(Op::$op => Some($name),)*
                _ => None,
            }
        }
    };
}

value3!(v_uplim => Uplim, v_dnlim => Dnlim);

/// `a ** n` with a constant integer exponent.
pub(crate) extern "C" fn pow_int(a: f64, n: f64) -> f64 {
    prim::pow_int(a, n)
}

macro_rules! helper1 {
    ($($name:ident => $op:ident),* $(,)?) => {
        $(extern "C" fn $name(a: f64) -> f64 {
            prim::h1(H1::$op, a)
        })*
        /// The wrapper of a derivative helper, if it is not inlined.
        pub(crate) fn helper1(op: H1) -> Option<F1> {
            match op {
                $(H1::$op => Some($name),)*
                _ => None,
            }
        }
    };
}

helper1!(h_log => Log, h_exp => Exp, h_sin => Sin, h_cos => Cos, h_sinh => Sinh, h_cosh => Cosh);

/// The `pow` derivative helper (`prim::h2(H2::Pow, ..)`).
pub(crate) extern "C" fn h_pow(a: f64, b: f64) -> f64 {
    prim::h2(prim::H2::Pow, a, b)
}

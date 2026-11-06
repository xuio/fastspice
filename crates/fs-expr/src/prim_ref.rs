//! The `prim` value semantics as of commit 124d3dc (before the core/post split), verbatim
//! except for names: the reference of `tests::prim_split_is_result_preserving`.
#![allow(dead_code)]

use fs_ir::Op;
use fs_spec::{fmax, fmin};

use crate::prim::{BIG, LN_EPS_X, div, limit, ln_eps, sat, sgn, truth};

#[inline]
fn b(x: bool) -> f64 {
    if x { 1.0 } else { 0.0 }
}

#[inline(always)]
fn ln_mode(x: f64, rt: bool) -> f64 {
    if x < LN_EPS_X {
        ln_eps() + (x - LN_EPS_X) / LN_EPS_X
    } else {
        let r = fs_libm::log(x);
        if rt { sat(r) } else { r }
    }
}

#[inline(always)]
fn log10_mode(x: f64, rt: bool) -> f64 {
    if x < LN_EPS_X {
        (ln_eps() + (x - LN_EPS_X) / LN_EPS_X) * std::f64::consts::LOG10_E
    } else {
        let r = fs_libm::log(x) * std::f64::consts::LOG10_E;
        if rt { sat(r) } else { r }
    }
}

/// `x**y` with a non-constant (or non-integer) exponent: 0 for x < 0.
#[inline]
pub fn old_pow(x: f64, y: f64) -> f64 {
    if x < 0.0 {
        0.0
    } else {
        sat(fs_libm::pow(x, y))
    }
}

/// `x**n` with a constant integer exponent written in the expression (sign-correct).
#[inline]
pub fn old_pow_int(x: f64, n: f64) -> f64 {
    sat(fs_libm::pow(x, n))
}

/// `rt`: run-time semantics (saturation, caps, `a/0` = ±1e200); otherwise [`fold`]'s.
#[inline(always)]
pub fn old_eval_mode(op: Op, a: &[f64], rt: bool) -> f64 {
    use fs_libm as m;
    use std::f64::consts::{FRAC_PI_2, PI};
    let st = |x: f64| if rt { sat(x) } else { x };
    match op {
        Op::Neg => -a[0],
        Op::Add => st(a[0] + a[1]),
        Op::Sub => st(a[0] - a[1]),
        Op::Mul => st(a[0] * a[1]),
        Op::Div => {
            if rt {
                div(a[0], a[1])
            } else {
                fs_spec::exprop::div(a[0], a[1])
            }
        }
        Op::Pow => {
            if a[0] < 0.0 {
                0.0
            } else {
                st(fs_libm::pow(a[0], a[1]))
            }
        }
        Op::Eq => b(a[0] == a[1]),
        Op::Ne => b(a[0] != a[1]),
        Op::Lt => b(a[0] < a[1]),
        Op::Le => b(a[0] <= a[1]),
        Op::Gt => b(a[0] > a[1]),
        Op::Ge => b(a[0] >= a[1]),
        Op::Not => b(!truth(a[0])),
        Op::And => b(truth(a[0]) && truth(a[1])),
        Op::Or => b(truth(a[0]) || truth(a[1])),
        Op::Xor => b(truth(a[0]) != truth(a[1])),
        Op::If => {
            if truth(a[0]) {
                a[1]
            } else {
                a[2]
            }
        }
        Op::Abs => a[0].abs(),
        Op::Sqrt => {
            if a[0] >= 0.0 {
                a[0].sqrt()
            } else if a[0] < 0.0 {
                0.0
            } else {
                a[0]
            }
        }
        Op::Exp => {
            let r = m::exp(a[0]);
            if rt && r > BIG { BIG } else { r }
        }
        Op::Ln => ln_mode(a[0], rt),
        Op::Log10 => log10_mode(a[0], rt),
        Op::Sin => m::sin(a[0]),
        Op::Cos => m::cos(a[0]),
        Op::Tan => st(m::tan(a[0])),
        Op::Asin => {
            if a[0] >= 1.0 {
                FRAC_PI_2
            } else if a[0] <= -1.0 {
                -FRAC_PI_2
            } else {
                m::asin(a[0])
            }
        }
        Op::Acos => {
            if a[0] >= 1.0 {
                0.0
            } else if a[0] <= -1.0 {
                PI
            } else {
                m::acos(a[0])
            }
        }
        Op::Atan => m::atan(a[0]),
        Op::Atan2 => m::atan2(a[0], a[1]),
        Op::Sinh => st(m::sinh(a[0])),
        Op::Cosh => st(m::cosh(a[0])),
        Op::Tanh => m::tanh(a[0]),
        Op::Asinh => m::asinh(a[0]),
        Op::Acosh => {
            if a[0] <= 1.0 {
                0.0
            } else {
                st(m::acosh(a[0]))
            }
        }
        Op::Atanh => {
            // written out independently of `exprop::atanh`
            let x = a[0];
            if x.abs() > fs_spec::exprop::ATANH_XC {
                let y = (x.abs() - fs_spec::exprop::ATANH_XC) * fs_spec::exprop::ATANH_K;
                st(if x < 0.0 { -y } else { y })
            } else {
                st(m::atanh(x))
            }
        }
        Op::Hypot => st(m::hypot(a[0], a[1])),
        Op::Min => fmin(a[0], a[1]),
        Op::Max => fmax(a[0], a[1]),
        Op::Limit => limit(a[0], a[1], a[2]),
        Op::Pwr => st(m::pow(a[0].abs(), a[1])),
        Op::Pwrs => {
            if a[0] < 0.0 {
                -st(m::pow(-a[0], a[1]))
            } else {
                st(m::pow(a[0], a[1]))
            }
        }
        Op::Sgn => sgn(a[0]),
        Op::U | Op::Stp => b(a[0] > 0.0),
        Op::Uramp => fmax(a[0], 0.0),
        Op::Int => a[0].trunc(),
        Op::Floor => a[0].floor(),
        Op::Ceil => a[0].ceil(),
        Op::Round => sgn(a[0]) * (a[0].abs() + 0.5).floor(),
        Op::Buf => b(a[0] > 0.5),
        Op::Inv => b(a[0] <= 0.5),
        Op::Table | Op::Uplim | Op::Dnlim | Op::Ddt | Op::Sdt | Op::Delay | Op::Hold => {
            unreachable!("op {op:?} is not a plain value op")
        }
    }
}

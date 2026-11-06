//! **Parameter-context** semantics of the expression ops ("two evaluation
//! contexts"): how LTspice evaluates `.param`s, `{...}` instance values and subcircuit
//! parameters. The front end folds every parameter expression with [`eval`]. The run-time
//! (B-source) semantics are the other module, `fs_expr::prim`; there is no third copy.
//!
//! Source of truth: LTspice 17.2.4 probes `tests/decks/front/parity/ctx_*_p` (the `.param` value
//! as `.meas PARAM` prints it) and `tests/decks/front/{consts,domain}.net`:
//! - truth is `x > 0.5` everywhere;
//! - `a/0 = copysign(inf, a)`, `0/0 = NaN`; `exp` overflows to inf;
//! - `ln/log/log10`: IEEE (`ln(0) = -inf`, `ln(x<0) = NaN`, no continuation below 1/N_A);
//! - `sqrt(x < 0) = 0`; `pow(x<0, y)` = 0 for non-integer `y` (the `**` form leaves the
//!   parameter unresolved in LTspice: the front end reports it, [`pow_domain`]);
//! - `asin/acos` clamp their argument to [-1, 1]; `acosh(x <= 1) = 0`;
//!   `pwrs(x,y) = x < 0 ? -|x|**y : x**y` (`pwrs(0,-1) = inf`);
//! - `u(0) = 0`, `stp(0) = 0`, `round(-0.5) = -1`, `pwrs(-2,2) = -4` (probe `consts.net`).
//!
//! (LTspice's `.meas` evaluator is a third LTspice context with its own rules, e.g.
//! `sqrt(-4) = NaN`; it lives in fs-out and operates on waveforms.)
//!
//! `min`/`max`/`limit`/`uramp` use the spec's `a > b ? a : b`, which differs from
//! numpy's NaN propagation only on NaN inputs.

use fs_ir::Op;

use crate::{NAN, fmax, fmin};

/// Value of `op` on constant operands with parameter semantics; None for ops that are never
/// folded (stateful ops; `uplim`/`dnlim`, which LTspice cannot resolve in a parameter) or a
/// wrong operand count.
pub fn eval(op: Op, a: &[f64]) -> Option<f64> {
    use fs_libm as m;
    let t = truth;
    Some(match (op, a) {
        (Op::Neg, [p]) => -p,
        (Op::Add, [p, q]) => p + q,
        (Op::Sub, [p, q]) => p - q,
        (Op::Mul, [p, q]) => p * q,
        (Op::Div, [p, q]) => div(*p, *q),
        (Op::Pow, [p, q]) => pow(*p, *q),
        (Op::Eq, [p, q]) => b2f(p == q),
        (Op::Ne, [p, q]) => b2f(p != q),
        (Op::Lt, [p, q]) => b2f(p < q),
        (Op::Le, [p, q]) => b2f(p <= q),
        (Op::Gt, [p, q]) => b2f(p > q),
        (Op::Ge, [p, q]) => b2f(p >= q),
        (Op::Not, [p]) => b2f(!t(*p)),
        (Op::And, [p, q]) => b2f(t(*p) && t(*q)),
        (Op::Or, [p, q]) => b2f(t(*p) || t(*q)),
        (Op::Xor, [p, q]) => b2f(t(*p) != t(*q)),
        (Op::If, [c, p, q]) => {
            if t(*c) {
                *p
            } else {
                *q
            }
        }
        (Op::Abs, [p]) => p.abs(),
        (Op::Sqrt, [p]) => sqrt(*p),
        (Op::Exp, [p]) => m::exp(*p),
        (Op::Ln, [p]) => ln(*p),
        (Op::Log10, [p]) => log10(*p),
        (Op::Sin, [p]) => m::sin(*p),
        (Op::Cos, [p]) => m::cos(*p),
        (Op::Tan, [p]) => m::tan(*p),
        (Op::Asin, [p]) => asin(*p),
        (Op::Acos, [p]) => acos(*p),
        (Op::Atan, [p]) => m::atan(*p),
        (Op::Atan2, [p, q]) => m::atan2(*p, *q),
        (Op::Sinh, [p]) => m::sinh(*p),
        (Op::Cosh, [p]) => m::cosh(*p),
        (Op::Tanh, [p]) => m::tanh(*p),
        (Op::Asinh, [p]) => m::asinh(*p),
        (Op::Acosh, [p]) => acosh(*p),
        (Op::Atanh, [p]) => atanh(*p),
        (Op::Hypot, [p, q]) => m::hypot(*p, *q),
        (Op::Min, [p, q]) => fmin(*p, *q),
        (Op::Max, [p, q]) => fmax(*p, *q),
        (Op::Limit, [v, lo, hi]) => limit(*v, *lo, *hi),
        (Op::Table, [v, pts @ ..]) if pts.len() >= 2 && pts.len() % 2 == 0 => table(*v, pts),
        (Op::Pwr, [p, q]) => pwr(*p, *q),
        (Op::Pwrs, [p, q]) => pwrs(*p, *q),
        (Op::Sgn, [p]) => sgn(*p),
        (Op::U | Op::Stp, [p]) => u(*p),
        (Op::Uramp, [p]) => uramp(*p),
        (Op::Int, [p]) => p.trunc(),
        (Op::Floor, [p]) => p.floor(),
        (Op::Ceil, [p]) => p.ceil(),
        (Op::Round, [p]) => round(*p),
        (Op::Buf, [p]) => b2f(t(*p)),
        (Op::Inv, [p]) => b2f(*p <= 0.5),
        _ => return None,
    })
}

/// `a ** b` with constant operands that LTspice cannot resolve as a parameter (negative base,
/// non-integer exponent: "WARNING: Can't resolve .param", probe `ctx_powh_p`); `pow(a, b)`
/// gives 0 there instead.
pub fn pow_domain(a: f64, b: f64) -> bool {
    a < 0.0 && b.is_finite() && b.trunc() != b
}

/// LTspice truth value.
#[inline]
pub fn truth(x: f64) -> bool {
    x > 0.5
}

/// Boolean result as 1.0 / 0.0.
#[inline]
pub fn b2f(b: bool) -> f64 {
    if b { 1.0 } else { 0.0 }
}

/// Division: IEEE except a zero divisor (either sign): `copysign(inf, a)` for `a != 0`
/// (also NaN `a`, as Env's Python truthiness does), NaN for `a == 0`.
#[inline]
pub fn div(a: f64, b: f64) -> f64 {
    if b != 0.0 {
        a / b
    } else if a != 0.0 {
        f64::INFINITY.copysign(a)
    } else {
        NAN
    }
}

/// `pow()` (and `**` where LTspice resolves it): C pow, but 0 for a negative base with a
/// non-integer exponent (probe `ctx_powfn_p`).
#[inline]
pub fn pow(a: f64, b: f64) -> f64 {
    if pow_domain(a, b) {
        0.0
    } else {
        fs_libm::pow(a, b)
    }
}

/// `sqrt(x < 0) = 0` (and NaN -> 0, as Env's `x >= 0` test gives).
#[inline]
pub fn sqrt(x: f64) -> f64 {
    if x >= 0.0 { x.sqrt() } else { 0.0 }
}

/// `ln`/`log`: `-inf` at 0, NaN for `x < 0` (probes `ctx_ln0_p`, `ctx_lnneg_p`).
#[inline]
pub fn ln(x: f64) -> f64 {
    if x > 0.0 {
        fs_libm::log(x)
    } else if x == 0.0 {
        f64::NEG_INFINITY
    } else {
        NAN
    }
}

/// `log10`: as [`ln`] (probe `ctx_lg30_p`: `log10(1e-30) = -30`).
#[inline]
pub fn log10(x: f64) -> f64 {
    if x > 0.0 {
        fs_libm::log10(x)
    } else if x == 0.0 {
        f64::NEG_INFINITY
    } else {
        NAN
    }
}

/// `asin`: argument clamped to [-1, 1] (probe `ctx_asin2_p`: `asin(2) = pi/2`).
#[inline]
pub fn asin(x: f64) -> f64 {
    if x >= 1.0 {
        std::f64::consts::FRAC_PI_2
    } else if x <= -1.0 {
        -std::f64::consts::FRAC_PI_2
    } else {
        fs_libm::asin(x)
    }
}

/// `acos`: argument clamped to [-1, 1] (by analogy with `asin`; the run time clamps both).
#[inline]
pub fn acos(x: f64) -> f64 {
    if x >= 1.0 {
        0.0
    } else if x <= -1.0 {
        std::f64::consts::PI
    } else {
        fs_libm::acos(x)
    }
}

/// `acosh(x <= 1) = 0` (probe `ctx_acosh05_p`).
#[inline]
pub fn acosh(x: f64) -> f64 {
    if x <= 1.0 { 0.0 } else { fs_libm::acosh(x) }
}

/// `x_c = 1 - e^-15` (the double `1.0 - exp(-15)`): LTspice 17.2.4's `atanh` leaves the
/// logarithm where `|x| > ATANH_XC` (at `x_c` itself the logarithm, probe `atanh_c` m1).
pub const ATANH_XC: f64 = 0.999_999_694_097_679_5;
/// `1 / ((1 - x_c) * (1 + x_c))` (the double), the slope of `atanh` at `x_c`: the slope of the
/// linear branch (and its derivative). LTspice's values match this product form to 12 digits
/// (probe `atanh_c` m3/m4; `1/(1 - x_c^2)` and `1/(e^-15 (2 - e^-15))` differ in the 10th).
pub const ATANH_K: f64 = 1_634_508.936_382_965_7;

/// Whether `atanh(x)` takes LTspice's linear branch: `|x| > x_c` (also every `|x| >= 1`; NaN:
/// no).
#[inline]
pub fn atanh_lin(x: f64) -> bool {
    x.abs() > ATANH_XC
}

/// LTspice 17.2.4's linear branch: `sign(x) * (|x| - x_c) * ATANH_K`
/// (fixture
/// `tests/fixtures/ltspice/front/atanh/`). Not a continuation of the logarithm: it starts at 0
/// at `x_c` (where `atanh` is 7.85) and is `1/(1 + x_c)` = 0.500000076 at `|x| = 1`; LTspice
/// computes it in the B source, the `.param` and the `.meas` evaluator alike.
#[inline]
pub fn atanh_linear(x: f64) -> f64 {
    ((x.abs() - ATANH_XC) * ATANH_K).copysign(x)
}

/// `atanh` with LTspice's law: the logarithm for `|x| <= x_c`, else [`atanh_linear`].
#[inline]
pub fn atanh(x: f64) -> f64 {
    if atanh_lin(x) {
        atanh_linear(x)
    } else {
        fs_libm::atanh(x)
    }
}

/// `sgn`: 1, -1, or x itself for zeros and NaN.
#[inline]
pub fn sgn(x: f64) -> f64 {
    if x > 0.0 {
        1.0
    } else if x < 0.0 {
        -1.0
    } else {
        x
    }
}

/// `limit(x, a, b)`: clamp to [min(a,b), max(a,b)].
#[inline]
pub fn limit(x: f64, a: f64, b: f64) -> f64 {
    fmin(fmax(x, fmin(a, b)), fmax(a, b))
}

/// `pwr(x, y) = |x|**y`.
#[inline]
pub fn pwr(x: f64, y: f64) -> f64 {
    fs_libm::pow(x.abs(), y)
}

/// `pwrs(x, y) = x < 0 ? -|x|**y : x**y` (probe `ctx_pwrs0_p`: `pwrs(0,-1) = inf`).
#[inline]
pub fn pwrs(x: f64, y: f64) -> f64 {
    if x < 0.0 {
        -fs_libm::pow(-x, y)
    } else {
        fs_libm::pow(x, y)
    }
}

/// `u(x)`: 1 for x > 0, else 0. PSpice `stp` is the same function (probe `consts.net`).
#[inline]
pub fn u(x: f64) -> f64 {
    b2f(x > 0.0)
}

/// `uramp(x) = max(x, 0)`.
#[inline]
pub fn uramp(x: f64) -> f64 {
    fmax(x, 0.0)
}

/// `round(x) = sgn(x)*floor(|x| + 0.5)`.
#[inline]
pub fn round(x: f64) -> f64 {
    sgn(x) * (x.abs() + 0.5).floor()
}

/// `table(x, x1, y1, x2, y2, ...)` in parameter context (param-level rules
/// LTspice 17.2.4 probes `tests/decks/front/fe2/expr/tq_param`,
/// `tq_ulp`, `tq_edge`, bitwise in ulps). `pts` = x1,y1,x2,y2,... **as written** (not sorted):
/// - `x <= x_1` → `y_1`; else `x >= x_n` → `y_n`;
/// - otherwise the first segment `i` (in written order) with `x <= x_{i+1}`:
///   `y_i + (x - x_i) * (y_{i+1} - y_i) / (x_{i+1} - x_i)`, each operation rounded in this
///   order (product, quotient, sum; no fma);
/// - no such segment (a NaN `x`): `y_n`; no points: NaN.
///
/// LTspice's parameter evaluator has its own table: the run-time rule (`fs_expr::prim::table`:
/// `x < x_1`, `x > x_n`, one fma) gives another value at `x = x_1` / `x_n` of an unsorted table
/// and differs by a few ulps inside (`tq_ulp`: 8 of 26 points with the fma, 2 with the
/// `slope * dx + y` form).
pub fn table(x: f64, pts: &[f64]) -> f64 {
    let n = pts.len() / 2;
    if n == 0 {
        return NAN;
    }
    let (px, py) = (|i: usize| pts[2 * i], |i: usize| pts[2 * i + 1]);
    if x <= px(0) {
        return py(0);
    }
    if x >= px(n - 1) {
        return py(n - 1);
    }
    match (0..n - 1).find(|&i| x <= px(i + 1)) {
        Some(i) => {
            let (x0, y0, x1, y1) = (px(i), py(i), px(i + 1), py(i + 1));
            y0 + (x - x0) * (y1 - y0) / (x1 - x0)
        }
        None => py(n - 1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn domain_rules() {
        assert_eq!(div(1.0, 0.0), f64::INFINITY);
        assert_eq!(div(-1.0, 0.0), f64::NEG_INFINITY);
        assert_eq!(div(1.0, -0.0), f64::INFINITY);
        assert!(div(0.0, 0.0).is_nan());
        assert_eq!(sqrt(-4.0), 0.0);
        assert!(ln(-1.0).is_nan());
        assert_eq!(ln(0.0), f64::NEG_INFINITY);
        assert_eq!(pow(-2.0, 0.5), 0.0);
        assert_eq!(pow(-2.0, 3.0), -8.0);
        assert!(pow_domain(-2.0, 0.5) && !pow_domain(-2.0, 2.0));
        assert_eq!(asin(2.0), std::f64::consts::FRAC_PI_2);
        assert_eq!(acosh(0.5), 0.0);
        assert_eq!(pwrs(0.0, -1.0), f64::INFINITY);
        assert_eq!(eval(Op::Div, &[1.0, 0.0]), Some(f64::INFINITY));
        assert_eq!(eval(Op::Ddt, &[1.0]), None);
        assert_eq!(round(-0.5), -1.0);
        assert_eq!(round(2.5), 3.0);
        assert_eq!(u(0.0), 0.0);
        assert_eq!(pwrs(-2.0, 2.0), -4.0);
        assert_eq!(limit(5.0, 3.0, 0.0), 3.0);
    }

    #[test]
    fn table_interp() {
        // points as written, not sorted: below x_1 (and at it) y_1, from x_n on y_n
        let p = [1.0, 10.0, 3.0, 40.0, 2.0, 20.0];
        assert_eq!(table(0.0, &p), 10.0);
        assert_eq!(table(1.0, &p), 10.0);
        assert_eq!(table(1.5, &p), 17.5);
        assert_eq!(table(2.0, &p), 20.0);
        assert_eq!(table(2.5, &p), 20.0);
        let d = [3.0, 40.0, 1.0, 10.0, 2.0, 20.0];
        assert_eq!(table(1.5, &d), 40.0);
        // probe tq_edge: x = x_1 of an unsorted table is y_1 (the run time: the segment, 25)
        assert_eq!(table(2.0, &[2.0, 20.0, 1.0, 10.0, 3.0, 40.0]), 20.0);
        assert_eq!(table(2.5, &[2.0, 20.0, 1.0, 10.0, 3.0, 40.0]), 32.5);
        // rounding: product, quotient, sum (probe tq_ulp case 14, the fma and slope forms differ)
        let q = [
            -0.3125, 0.171875, 0.6875, 1.9375, 1.375, -0.765625, 2.9375, 3.3125,
        ];
        let x = 1.58984375;
        let want = -0.765625 + (x - 1.375) * (3.3125 - -0.765625) / (2.9375 - 1.375);
        assert_eq!(table(x, &q), want);
        let slope = (3.3125 - -0.765625) / (2.9375 - 1.375);
        assert_ne!(want, fs_libm::fma(x - 1.375, slope, -0.765625));
        assert_ne!(want, slope * (x - 1.375) + -0.765625);
        assert!(table(1.0, &[]).is_nan());
        assert_eq!(table(f64::NAN, &q), 3.3125);
    }
}

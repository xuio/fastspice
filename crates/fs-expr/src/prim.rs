//! Scalar run-time semantics of every expression op (probe F6) and the helper
//! primitives of the derivative formulas. **Shared by T0 and T1** (a declared blind spot)
//! tested on their own against LTspice probes (`tests/decks/devprobe/f6*`); T0 and
//! T1 differ in how they walk, select, cache and differentiate.
//!
//! Run-time rules (B sources, measured in LTspice 17.2.4, probes f6_*, f6b_funcs, f6c_clamp):
//! - the result of `*`, `/`, unary `-` and of every function with `|r| > 1e200` (or ±inf)
//!   saturates to ±[`BIG`] ([`cap`]); binary `+`/`-`, `if` and comparisons never saturate; the
//!   B-source output is not clamped (** **, bit-level probes
//!   q1/q1b: `V(one)*1e200+V(one)*1e200` = 2e200, `V(one)/V(t)*1e-150` with V(t) = 1e-300 =
//!   1e50, `abs`/`max`/`-x` of 2e200 = 1e200; the threshold is strict);
//! - `a/0` = +1e200 (a > 0), -1e200 (a < 0), +0 (a = 0), the sign of a zero divisor ignored;
//! - `exp(x)` is capped at 1e200;
//! - `ln/log(x)` for `x < EPS = 1/6.022140857e23` continues linearly: `ln(EPS) + (x - EPS)/EPS`;
//!   `log10` = that `/ ln 10` below EPS;
//! - `sqrt(x < 0)` = 0; `x**y` (and `pow`) with `x < 0` is 0 unless `y` is a constant integer in
//!   the expression ([`pow_int`]); `pwr(x,y) = |x|**y`; `pwrs(x,y) = x < 0 ? -|x|**y : x**y`;
//! - `asin/acos` clamp their argument to [-1, 1]; `acosh(x <= 1)` = 0;
//! - NaN never appeared in LTspice; an op producing NaN raises the error flag (G1).
//!
//! NaNs generated here use the fixed pattern [`fs_spec::NAN`]; IEEE ops produce whatever the
//! hardware produces (same ops, same bits in every tier, except the sign and payload of NaNs,
//! which neither Rust nor the ISAs fix: `EvalOut::bit_eq` compares NaNs by class).

use fs_ir::Op;
use fs_spec::{NAN, fmax, fmin};

/// LTspice's run-time saturation value.
pub const BIG: f64 = 1e200;
/// Below this, `ln` continues linearly (1/N_A, CODATA 2014, as measured: probe f6b_funcs).
pub const LN_EPS_X: f64 = 1.0 / 6.022140857e23;

#[inline]
fn b(x: bool) -> f64 {
    if x { 1.0 } else { 0.0 }
}

/// ±inf → ±BIG; everything else unchanged.
#[inline]
pub fn sat(x: f64) -> f64 {
    if x == f64::INFINITY {
        BIG
    } else if x == f64::NEG_INFINITY {
        -BIG
    } else {
        x
    }
}

/// Run-time value saturation of `*`, `/`, unary `-` and functions: `|x| > BIG` → ±BIG (±inf
/// included); NaN passes through (and is an error). Tangents use [`sat`].
#[allow(clippy::manual_clamp)] // the comparison form is the spec text
#[inline]
pub fn cap(x: f64) -> f64 {
    if x > BIG {
        BIG
    } else if x < -BIG {
        -BIG
    } else {
        x
    }
}

/// Output clamp to [-BIG, BIG] of the Laplace source (not probed separately; B sources have no
/// output clamp). NaN passes through and is an error.
#[allow(clippy::manual_clamp)] // the comparison form is the spec text
#[inline]
pub fn clamp_output(x: f64) -> f64 {
    if x > BIG {
        BIG
    } else if x < -BIG {
        -BIG
    } else {
        x
    }
}

/// LTspice truth: `x > 0.5`.
#[inline]
pub fn truth(x: f64) -> bool {
    x > 0.5
}

/// `sgn(x)`: 1, -1, 0 for ±0, NaN for NaN.
#[inline]
pub fn sgn(x: f64) -> f64 {
    if x > 0.0 {
        1.0
    } else if x < 0.0 {
        -1.0
    } else if x == 0.0 {
        0.0
    } else {
        NAN
    }
}

/// Run-time division (F6).
#[inline]
pub fn div(a: f64, c: f64) -> f64 {
    if c != 0.0 {
        cap(a / c)
    } else if a > 0.0 {
        BIG
    } else if a < 0.0 {
        -BIG
    } else if a == 0.0 {
        0.0
    } else {
        NAN
    }
}

/// `ln(EPS)` (fs-libm, so identical in every tier).
#[inline]
pub fn ln_eps() -> f64 {
    fs_libm::log(LN_EPS_X)
}

/// Run-time natural log with LTspice's linear continuation below [`LN_EPS_X`].
#[inline]
pub fn ln(x: f64) -> f64 {
    ln_mode(x, true)
}

#[inline(always)]
fn ln_mode(x: f64, rt: bool) -> f64 {
    post1_mode(Op::Ln, x, fs_libm::log(x), rt)
}

/// The unary value ops whose result is `post1(op, x, core(x))` with `core` one fs-libm function
/// (the list generates [`core1`] and [`core1_array`] from one table, so the scalar and the array
/// core are always the same fs-libm function; fs-libm guarantees scalar == array bits).
macro_rules! cores1 {
    ($($op:ident => $f:ident),* $(,)?) => {
        /// True for the ops of [`core1`].
        #[inline(always)]
        pub fn is_core1(op: Op) -> bool {
            matches!(op, $(Op::$op)|*)
        }
        /// The fs-libm core of a unary value op (see [`post1`]). Panics for other ops.
        #[inline(always)]
        pub fn core1(op: Op, x: f64) -> f64 {
            match op {
                $(Op::$op => fs_libm::$f(x),)*
                _ => unreachable!("{op:?} has no fs-libm core"),
            }
        }
        /// [`core1`] over a slice (`fs_libm::array`; bitwise equal to the scalar per element).
        #[inline(always)]
        pub fn core1_array(op: Op, out: &mut [f64], x: &[f64]) {
            match op {
                $(Op::$op => fs_libm::array::$f(out, x),)*
                _ => unreachable!("{op:?} has no fs-libm core"),
            }
        }
    };
}

cores1!(
    Exp => exp,
    Ln => log,
    Log10 => log,
    Sin => sin,
    Cos => cos,
    Tan => tan,
    Asin => asin,
    Acos => acos,
    Atan => atan,
    Sinh => sinh,
    Cosh => cosh,
    Tanh => tanh,
    Asinh => asinh,
    Acosh => acosh,
    Atanh => atanh,
);

/// The binary value ops whose result is `post2(op, a, b, core2(pre2(op, a, b)))`.
#[inline(always)]
pub fn is_core2(op: Op) -> bool {
    matches!(op, Op::Pow | Op::Atan2 | Op::Hypot | Op::Pwr | Op::Pwrs)
}

/// The fs-libm core of a binary value op. Panics for other ops.
#[inline(always)]
pub fn core2(op: Op, x: f64, y: f64) -> f64 {
    match op {
        Op::Pow | Op::Pwr | Op::Pwrs => fs_libm::pow(x, y),
        Op::Atan2 => fs_libm::atan2(x, y),
        Op::Hypot => fs_libm::hypot(x, y),
        _ => unreachable!("{op:?} has no fs-libm core"),
    }
}

/// [`core2`] over slices (`fs_libm::array`).
#[inline(always)]
pub fn core2_array(op: Op, out: &mut [f64], x: &[f64], y: &[f64]) {
    match op {
        Op::Pow | Op::Pwr | Op::Pwrs => fs_libm::array::pow(out, x, y),
        Op::Atan2 => fs_libm::array::atan2(out, x, y),
        Op::Hypot => fs_libm::array::hypot(out, x, y),
        _ => unreachable!("{op:?} has no fs-libm core"),
    }
}

/// The first argument the fs-libm core of a binary op receives (the second is `b` unchanged):
/// `pwr`: `|a|`; `pwrs`: `a < 0 ? -a : a` (so `pwrs(-0, y)` keeps `-0`); else `a`.
#[inline(always)]
pub fn pre2(op: Op, a: f64) -> f64 {
    match op {
        Op::Pwr => a.abs(),
        Op::Pwrs => {
            if a < 0.0 {
                -a
            } else {
                a
            }
        }
        _ => a,
    }
}

/// Run-time result of a unary core op from its operand `x` and `r = core1(op, x)`.
#[inline(always)]
pub fn post1(op: Op, x: f64, r: f64) -> f64 {
    post1_mode(op, x, r, true)
}

/// `rt`: run-time semantics, else [`fold`]'s (no saturation, `exp` uncapped).
#[inline(always)]
fn post1_mode(op: Op, x: f64, r: f64, rt: bool) -> f64 {
    use std::f64::consts::{FRAC_PI_2, LOG10_E, PI};
    let st = |v: f64| if rt { cap(v) } else { v };
    match op {
        Op::Exp => {
            if rt && r > BIG {
                BIG
            } else {
                r
            }
        }
        // ln/log10: `r = log(x)` is unused below EPS (same bits as not computing it)
        // the continuation saturates like every function result (|r| > 1e200 for x < -1.7e176)
        Op::Ln => {
            if x < LN_EPS_X {
                st(ln_eps() + (x - LN_EPS_X) / LN_EPS_X)
            } else {
                st(r)
            }
        }
        Op::Log10 => {
            if x < LN_EPS_X {
                st((ln_eps() + (x - LN_EPS_X) / LN_EPS_X) * LOG10_E)
            } else {
                st(r * LOG10_E)
            }
        }
        Op::Sin | Op::Cos | Op::Atan | Op::Tanh | Op::Asinh => r,
        Op::Tan | Op::Sinh | Op::Cosh => st(r),
        // LTspice's linear branch for 1 - |x| < e^-15 (`r` unused there)
        Op::Atanh => {
            if fs_spec::exprop::atanh_lin(x) {
                st(fs_spec::exprop::atanh_linear(x))
            } else {
                st(r)
            }
        }
        Op::Asin => {
            if x >= 1.0 {
                FRAC_PI_2
            } else if x <= -1.0 {
                -FRAC_PI_2
            } else {
                r
            }
        }
        Op::Acos => {
            if x >= 1.0 {
                0.0
            } else if x <= -1.0 {
                PI
            } else {
                r
            }
        }
        Op::Acosh => {
            if x <= 1.0 {
                0.0
            } else {
                st(r)
            }
        }
        _ => unreachable!("{op:?} has no fs-libm core"),
    }
}

/// Run-time result of a binary core op from its operands and `r = core2(op, pre2(op, a), b)`.
#[inline(always)]
pub fn post2(op: Op, a: f64, r: f64) -> f64 {
    post2_mode(op, a, r, true)
}

#[inline(always)]
fn post2_mode(op: Op, a: f64, r: f64, rt: bool) -> f64 {
    let st = |v: f64| if rt { cap(v) } else { v };
    match op {
        Op::Pow => {
            if a < 0.0 {
                0.0
            } else {
                st(r)
            }
        }
        Op::Atan2 => r,
        Op::Hypot | Op::Pwr => st(r),
        Op::Pwrs => {
            if a < 0.0 {
                -st(r)
            } else {
                st(r)
            }
        }
        _ => unreachable!("{op:?} has no fs-libm core"),
    }
}

/// Run-time log10.
#[inline]
pub fn log10(x: f64) -> f64 {
    log10_mode(x, true)
}

/// LTspice's `log10` is `ln(x) * log10(e)` (bitwise on probe f6b_funcs at x = 1e-30, 1.7e-24,
/// -1e-24, 400, 460, 700 where `ln(x) / ln(10)` and libm `log10` are 1 ulp off; probe
/// parity/ctx_lg30_b).
#[inline(always)]
fn log10_mode(x: f64, rt: bool) -> f64 {
    post1_mode(Op::Log10, x, fs_libm::log(x), rt)
}

/// `x**y` with a non-constant (or non-integer) exponent: 0 for x < 0.
#[inline]
pub fn pow(x: f64, y: f64) -> f64 {
    post2(Op::Pow, x, fs_libm::pow(x, y))
}

/// `x**n` with a constant integer exponent written in the expression (sign-correct).
#[inline]
pub fn pow_int(x: f64, n: f64) -> f64 {
    cap(fs_libm::pow(x, n))
}

/// Table interpolation over `pts` = x1,y1,x2,y2,... **as written** (LTspice does not sort table
/// points; probes `tests/decks/front/fe2/expr/ts_*`, bitwise on `ts_tg` and `ts_edge`):
/// - `x < x_1` → `y_1`; else `x > x_n` → `y_n` (slope 0; the first test wins, so a descending
///   table is `y_1` up to `x_1` and `y_n` above it);
/// - otherwise the first segment `i` (in written order) with `x <= x_{i+1}`: `y_i` if
///   `x == x_i`, else `fma(x - x_i, s_i, y_i)` with `s_i = (y_{i+1} - y_i) / (x_{i+1} - x_i)`
///   (one rounding, as LTspice: probe `ts_fma`).
///
/// Returns (value, slope of that segment; 0 at the clamped ends). For non-decreasing x this is
/// the familiar clamped piecewise-linear interpolation (the left segment at an interior
/// breakpoint). A NaN `x` takes the last segment's end (flagged by the caller).
pub fn table(x: f64, pts: &[f64], scratch: &mut Vec<(f64, f64)>) -> (f64, f64) {
    table_mode(x, pts, scratch, true)
}

fn table_mode(x: f64, pts: &[f64], scratch: &mut Vec<(f64, f64)>, rt: bool) -> (f64, f64) {
    let mono = table_prep(pts, scratch);
    table_prepared_mode(x, scratch, mono, rt)
}

/// The points of [`table`] as (x, y) pairs in written order, into `out`; returns true when the
/// x values are non-decreasing (then [`table_prepared`] may binary-search). `table(x, pts, _)`
/// is by definition `table_prepared(x, out, table_prep(pts, out))`, so tables whose points are
/// constants may be prepared once (T1 [`crate::t1::Consts`]).
pub fn table_prep(pts: &[f64], out: &mut Vec<(f64, f64)>) -> bool {
    out.clear();
    let mut mono = true;
    for p in pts.chunks_exact(2) {
        if let Some(&(px, _)) = out.last() {
            // `!(a <= b)` so a NaN point forces the linear scan
            mono &= px <= p[0];
        }
        out.push((p[0], p[1]));
    }
    mono
}

/// [`table`] on prepared points ([`table_prep`]; `mono` its result).
pub fn table_prepared(x: f64, s: &[(f64, f64)], mono: bool) -> (f64, f64) {
    table_prepared_mode(x, s, mono, true)
}

#[inline(always)]
fn table_prepared_mode(x: f64, s: &[(f64, f64)], mono: bool, rt: bool) -> (f64, f64) {
    let n = s.len();
    if n == 0 {
        return (NAN, 0.0);
    }
    if x < s[0].0 || n == 1 {
        return (s[0].1, 0.0);
    }
    if x > s[n - 1].0 {
        return (s[n - 1].1, 0.0);
    }
    // the first segment i with x <= x_{i+1}; x_0 <= x <= x_{n-1} here (a NaN x: none)
    let i = if mono {
        // non-decreasing: the smallest i+1 in 1..n with x <= x_{i+1} (binary search)
        let (mut lo, mut hi) = (1usize, n - 1);
        if !(x <= s[hi].0) {
            return (s[n - 1].1, 0.0);
        }
        while lo < hi {
            let mid = (lo + hi) / 2;
            if x <= s[mid].0 {
                hi = mid;
            } else {
                lo = mid + 1;
            }
        }
        lo - 1
    } else {
        match (0..n - 1).find(|&i| x <= s[i + 1].0) {
            Some(i) => i,
            None => return (s[n - 1].1, 0.0),
        }
    };
    let (x0, y0) = s[i];
    let (x1, y1) = s[i + 1];
    let slope = (y1 - y0) / (x1 - x0);
    if x == x0 {
        // A repeated x at the table's start is a vertical edge (dy/0, or 0/0): slope 0,
        // that of the constant part to its left. (Only here: every later segment has x_i < x.)
        return (y0, if slope.is_finite() { slope } else { 0.0 });
    }
    // one rounding (LTspice's build contracts the product and the sum; probe ts_fma: the
    // unfused form is one ulp off on 20-38 % of the points)
    let v = fs_libm::fma(x - x0, slope, y0);
    (if rt { cap(v) } else { v }, slope)
}

/// `uplim(x, pos, z)` (LTspice; probes `tests/decks/front/fe2/expr/ul_*`, bitwise on the Gear
/// runs `ul_tg`, `ul_kneeg_*`): `x` up to the knee `k = pos - z`, above it
/// `fma(-z, exp((k - x)/z), pos)` (one rounding: LTspice's build contracts `pos - z*e`). C1 at
/// the knee for z != 0; z = 0 is `min(x, pos)`; z < 0 grows exponentially. IEEE inside.
#[inline]
pub fn uplim(x: f64, p: f64, z: f64) -> f64 {
    let k = p - z;
    if x > k {
        fs_libm::fma(-z, fs_libm::exp((k - x) / z), p)
    } else {
        x
    }
}

/// `dnlim(x, neg, z)`: the mirror of [`uplim`]: `x` down to the knee `k = neg + z`, below it
/// `fma(z, exp((x - k)/z), neg)`.
#[inline]
pub fn dnlim(x: f64, n: f64, z: f64) -> f64 {
    let k = n + z;
    if x < k {
        fs_libm::fma(z, fs_libm::exp((x - k) / z), n)
    } else {
        x
    }
}

/// `limit(x, a, b)`: lo = min(a,b), hi = max(a,b), `min(max(x, lo), hi)` with spec min/max.
#[inline]
pub fn limit(x: f64, a: f64, c: f64) -> f64 {
    let lo = fmin(a, c);
    let hi = fmax(a, c);
    fmin(fmax(x, lo), hi)
}

/// Value of a plain op (everything except Table and the stateful/declined ops) with LTspice
/// run-time semantics. `a.len()` is the op's arity (checked at compile time).
#[inline]
pub fn eval(op: Op, a: &[f64]) -> f64 {
    eval_mode(op, a, true)
}

/// Constant folding of a B-source (run-time context) sub-expression whose operands are all
/// constants, as LTspice folds it before the run (probes
/// `tests/decks/front/parity/ctx_*_b`, `mix_*`): the run-time *function* rules (`ln`/`log10`
/// continuation below [`LN_EPS_X`], `sqrt(x<0)` = 0, `x**y` = 0 for `x < 0` and non-integer
/// `y`, `asin/acos` clamped, `acosh(x<=1)` = 0, `pwrs`) but plain IEEE arithmetic: no ±1e200
/// saturation, `exp` uncapped, `a/0` = ±inf by the sign of `a`, `0/0` = NaN. A non-finite folded
/// constant raises the error flag where the run time reads it (G1; LTspice would carry the inf).
///
/// None for ops that are never folded (stateful) or a wrong operand count.
pub fn fold(op: Op, a: &[f64]) -> Option<f64> {
    match op {
        Op::Ddt | Op::Sdt | Op::Delay | Op::Hold => None,
        Op::Table => {
            if a.len() < 3 || a.len() % 2 == 0 {
                return None;
            }
            let mut s = Vec::with_capacity((a.len() - 1) / 2);
            Some(table_mode(a[0], &a[1..], &mut s, false).0)
        }
        // a constant exponent: an integer one is the sign-correct power (canon's `PowInt`)
        Op::Pow if a.len() == 2 && a[1].is_finite() && a[1].trunc() == a[1] => {
            Some(fs_libm::pow(a[0], a[1]))
        }
        _ => (arity(op) == Some(a.len())).then(|| eval_mode(op, a, false)),
    }
}

/// `rt`: run-time semantics (saturation, caps, `a/0` = ±1e200); otherwise [`fold`]'s.
#[inline(always)]
fn eval_mode(op: Op, a: &[f64], rt: bool) -> f64 {
    // ops with an fs-libm core: one formula for every tier (the VM runs the core over arrays)
    if is_core1(op) {
        return post1_mode(op, a[0], core1(op, a[0]), rt);
    }
    if is_core2(op) {
        return post2_mode(op, a[0], core2(op, pre2(op, a[0]), a[1]), rt);
    }
    let st = |x: f64| if rt { cap(x) } else { x };
    match op {
        // `+`/`-` never saturate (probe q1b: 1e200 + 1e200 = 2e200); unary minus does
        Op::Neg => st(-a[0]),
        Op::Add => a[0] + a[1],
        Op::Sub => a[0] - a[1],
        Op::Mul => st(a[0] * a[1]),
        Op::Div => {
            if rt {
                div(a[0], a[1])
            } else {
                fs_spec::exprop::div(a[0], a[1])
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
        Op::Abs => st(a[0].abs()),
        Op::Sqrt => {
            if a[0] >= 0.0 {
                a[0].sqrt()
            } else if a[0] < 0.0 {
                0.0
            } else {
                a[0]
            }
        }
        Op::Min => st(fmin(a[0], a[1])),
        Op::Max => st(fmax(a[0], a[1])),
        Op::Limit => st(limit(a[0], a[1], a[2])),
        Op::Uplim => st(uplim(a[0], a[1], a[2])),
        Op::Dnlim => st(dnlim(a[0], a[1], a[2])),
        Op::Sgn => sgn(a[0]),
        Op::U | Op::Stp => b(a[0] > 0.0),
        Op::Uramp => st(fmax(a[0], 0.0)),
        // int/round: LTspice converts through int64 above 2^63 (q1b: 9.223372036854776e18);
        // not reproduced
        Op::Int => a[0].trunc(),
        Op::Floor => st(a[0].floor()),
        Op::Ceil => st(a[0].ceil()),
        Op::Round => sgn(a[0]) * (a[0].abs() + 0.5).floor(),
        Op::Buf => b(a[0] > 0.5),
        Op::Inv => b(a[0] <= 0.5),
        Op::Exp
        | Op::Ln
        | Op::Log10
        | Op::Sin
        | Op::Cos
        | Op::Tan
        | Op::Asin
        | Op::Acos
        | Op::Atan
        | Op::Sinh
        | Op::Cosh
        | Op::Tanh
        | Op::Asinh
        | Op::Acosh
        | Op::Atanh
        | Op::Pow
        | Op::Atan2
        | Op::Hypot
        | Op::Pwr
        | Op::Pwrs => unreachable!("core ops are handled above"),
        Op::Table | Op::Ddt | Op::Sdt | Op::Delay | Op::Hold => {
            unreachable!("op {op:?} is not a plain value op")
        }
    }
}

/// Arity of an op (`None` = variadic: Table, odd >= 3).
pub fn arity(op: Op) -> Option<usize> {
    Some(match op {
        Op::Neg
        | Op::Not
        | Op::Abs
        | Op::Sqrt
        | Op::Exp
        | Op::Ln
        | Op::Log10
        | Op::Sin
        | Op::Cos
        | Op::Tan
        | Op::Asin
        | Op::Acos
        | Op::Atan
        | Op::Sinh
        | Op::Cosh
        | Op::Tanh
        | Op::Asinh
        | Op::Acosh
        | Op::Atanh
        | Op::Sgn
        | Op::U
        | Op::Uramp
        | Op::Int
        | Op::Floor
        | Op::Ceil
        | Op::Round
        | Op::Buf
        | Op::Inv
        | Op::Stp
        | Op::Ddt
        | Op::Sdt
        | Op::Hold => 1,
        Op::Add
        | Op::Sub
        | Op::Mul
        | Op::Div
        | Op::Pow
        | Op::Eq
        | Op::Ne
        | Op::Lt
        | Op::Le
        | Op::Gt
        | Op::Ge
        | Op::And
        | Op::Or
        | Op::Xor
        | Op::Atan2
        | Op::Hypot
        | Op::Min
        | Op::Max
        | Op::Pwr
        | Op::Pwrs
        | Op::Delay => 2,
        Op::If | Op::Limit | Op::Uplim | Op::Dnlim => 3,
        Op::Table => return None,
    })
}

/// Ops whose derivative is identically zero (table): comparisons, booleans, `u`,
/// `stp`, `int`, `round`, `floor`, `ceil`, `sgn`, `buf`, `inv`.
pub fn zero_derivative(op: Op) -> bool {
    matches!(
        op,
        Op::Eq
            | Op::Ne
            | Op::Lt
            | Op::Le
            | Op::Gt
            | Op::Ge
            | Op::Not
            | Op::And
            | Op::Or
            | Op::Xor
            | Op::U
            | Op::Stp
            | Op::Int
            | Op::Round
            | Op::Floor
            | Op::Ceil
            | Op::Sgn
            | Op::Buf
            | Op::Inv
    )
}

/// Helper primitives of the derivative formulas (unflagged; IEEE semantics, no saturation).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum H1 {
    Neg,
    Sgn,
    Abs,
    /// IEEE sqrt (not the clamped `Sqrt` op).
    Sqrt,
    /// fs-libm log, no domain rule.
    Log,
    /// fs-libm exp, no cap (the `uplim`/`dnlim` derivatives).
    Exp,
    Sin,
    Cos,
    Sinh,
    Cosh,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum H2 {
    Add,
    Sub,
    Mul,
    /// IEEE division.
    Div,
    /// fs-libm pow.
    Pow,
    /// 1.0 if a > b else 0.0.
    Gt,
    /// 1.0 if a < b else 0.0.
    Lt,
    /// 1.0 if a == b else 0.0.
    Eq,
}

/// The helper ops that are exactly one fs-libm function (scalar and array from one table).
macro_rules! h1_cores {
    ($($op:ident => $f:ident),* $(,)?) => {
        #[inline]
        pub fn h1(op: H1, a: f64) -> f64 {
            match op {
                H1::Neg => -a,
                H1::Sgn => sgn(a),
                H1::Abs => a.abs(),
                H1::Sqrt => a.sqrt(),
                $(H1::$op => fs_libm::$f(a),)*
            }
        }
        /// `out[i] = h1(op, x[i])` through `fs_libm::array` (bitwise equal to [`h1`]) for the
        /// fs-libm helpers; false (nothing written) for the others.
        #[inline]
        pub fn h1_array(op: H1, out: &mut [f64], x: &[f64]) -> bool {
            match op {
                $(H1::$op => fs_libm::array::$f(out, x),)*
                _ => return false,
            }
            true
        }
    };
}

h1_cores!(Log => log, Exp => exp, Sin => sin, Cos => cos, Sinh => sinh, Cosh => cosh);

#[inline]
pub fn h2(op: H2, a: f64, c: f64) -> f64 {
    match op {
        H2::Add => a + c,
        H2::Sub => a - c,
        H2::Mul => a * c,
        H2::Div => a / c,
        H2::Pow => fs_libm::pow(a, c),
        H2::Gt => b(a > c),
        H2::Lt => b(a < c),
        H2::Eq => b(a == c),
    }
}

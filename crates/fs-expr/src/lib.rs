//! Expression programs.
//!
//! - [`canon`]: canonical form of an instance's expressions (shared structure).
//! - [`t0`]: the reference tree-walking interpreter (lazy `if`, dual numbers).
//! - [`t1`]: one register-VM [`t1::Program`] per expression *shape* (canonical DAG of value +
//!   derivative roots, constants as per-lane table slots), instruction-major over lanes, run on
//!   the lanes whose inputs changed.
//! - [`prim`]: the scalar op semantics both tiers share (LTspice run-time rules, probe F6).
//! - [`testgen`]: random expressions for differential tests (T0 ≡ T1 here, T2 in fs-exprjit).
//!
//! T0 and T1 MUST agree bitwise on values, error flags, tangents, decision bits and crossing
//! values (tested on random expressions over the full op set incl. domain edges).
//!
//! # Derivatives (normative; per rule)
//!
//! Forward mode, one tangent per variable. A tangent is **structurally zero** where the node
//! does not depend on the variable ([`canon::Canon::deps`]); structural zeros are elided from
//! sums (`⊕`: present terms added left to right) and materialized as `+0.0` where an arm is
//! selected. Notation: operands `a, b, c` with values `A, B, C`, tangents `da, db`; result value
//! `R` (after saturation). All arithmetic below is plain IEEE (no saturation), `pow`/`log`/... are
//! fs-libm, `sqrt` is IEEE.
//!
//! | op | tangent |
//! |---|---|
//! | `-a` | `-da` |
//! | `a+b` | `da ⊕ db` |
//! | `a-b` | `da - db`; only db: `-db` |
//! | `a*b` | `(da*B) ⊕ (A*db)` |
//! | `a/b` | `B == 0 ? 0 : num/B`, `num = da - R*db`; only da: `da`; only db: `-(R*db)` |
//! | `a**b` (pow) | `A > 0 ? ((B*pow(A, B-1))*da ⊕ (log(A)*R)*db) : 0` |
//! | `a**n` (const int n) | `K*da`, `K = B*pow(A, B-1)`; n <= 0: 0 where `K` is not finite (n = 0, or A = 0) |
//! | `pwr` / `pwrs` | `A == 0 ? Z : (((B*pow(\|A\|, B-1))*sgn(A))*da ⊕ (log(\|A\|)*R)*db)` (pwrs without `*sgn(A)`); `Z = (pwrs and B == 1) ? da : 0` (the exact slope at 0 where it is finite and nonzero; B < 1 stays 0 like LTspice 17.2.4; .ac/.noise/.tf resolve compositions through it as a limit, `T0::singular_slopes`) |
//! | `sqrt` | `A > 0 ? (0.5/R)*da : 0` |
//! | `exp` | `R < 1e200 ? R*da : 0` |
//! | `ln` / `log10` | `A < EPS ? da/EPS : da/A`; log10: `da/(EPS*LN_10)`, `da/(A*LN_10)` |
//! | `sin` / `cos` / `tan` | `cos(A)*da`, `(-sin(A))*da`, `(1 + R*R)*da` |
//! | `asin` / `acos` | `\|A\| < 1 ? da/sqrt(1 - A*A) : 0`; acos negated: `-(da/sqrt(1 - A*A))` |
//! | `atan` | `da/(1 + A*A)` |
//! | `atan2(a,b)` | `den = A*A + B*B`; `den == 0 ? 0 : (B*da - A*db)/den` (absent terms: `B*da`, `-(A*db)`) |
//! | `sinh` / `cosh` | `\|R\| < 1e200 ? cosh(A)*da : 0`; `R < 1e200 ? sinh(A)*da : 0` |
//! | `tanh` | `(1 - R*R)*da` |
//! | `asinh` / `acosh` / `atanh` | `da/sqrt(A*A + 1)`; `A > 1 ? da/sqrt(A*A - 1) : 0`; `da/(1 - A*A)` |
//! | `hypot` | `R == 0 ? 0 : ((A*da) ⊕ (B*db))/R` |
//! | `abs` | `sgn(A)*da` |
//! | `min` / `max` | `A < B ? da : db`; `A > B ? da : db` |
//! | `limit(x,a,b)` | lo/hi/m as the value: `dlo = A < B ? da : db`, `dhi = A > B ? da : db`, `dm = X > lo ? dx : dlo`, result `m < hi ? dm : dhi` |
//! | `if(c,a,b)` | `C > 0.5 ? da : db` |
//! | `table(x,...)` | `slope*dx` (slope of the current segment, 0 outside; 0 at a repeated x at the table's start) |
//! | `uramp` | `A > 0 ? da : 0` |
//! | comparisons, booleans, `u stp int round floor ceil sgn buf inv` | structurally 0 |
//! | stateful `ddt`/`sdt`/`delay` | rewritten into the ops above over state parameters ([`canon`] module docs): `ddt` `r*dx` (`r = 1/h`), `idt` `hh*dx` (`hh = h/2`, plus `w*dic`), `delay` `w*dx` (`w = 0` in the transient) |
//!
//! Output tangents are saturated (±inf → ±1e200) like values; a NaN tangent is an evaluation
//! error for the device (G1).
//!
//! # Errors
//!
//! Each value op raises its lane's flag if its result is non-finite or an operand's flag is
//! raised; `if` takes `flag(cond) | flag(selected arm)`; constant slots raise when non-finite;
//! variables and parameters never raise. Derivative helpers carry no flags.
//!
//! # Decisions
//!
//! In canonical node order: every `if` condition, `u`, `stp`, `buf`, `inv`, comparison, and two
//! per `limit` (low and high clamp); bits and crossing values by [`canon::decide`], evaluated
//! eagerly regardless of selection.
// unchecked register accesses of the slot-major interpreter (t1.rs)
#![allow(unsafe_code)]
// `!(a >= b)` forms are deliberate: the spec text fixes NaN behaviour.
#![allow(clippy::neg_cmp_op_on_partial_ord)]

pub mod canon;
pub mod events;
pub mod prim;
pub mod range;
pub mod t0;
pub mod t1;
#[doc(hidden)]
pub mod testgen;

pub use canon::{Call, CallKind, Canon, Unsupported};
pub use t0::{SING_FLOOR, SING_RATIO, SING_STEPS, SING_TOL, Singular, T0};
pub use t1::{Consts, Program, Vm};

/// Outputs of one evaluation (one lane), identical layout for T0 and T1.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EvalOut {
    pub values: Vec<f64>,
    pub flags: Vec<bool>,
    /// roots × n_vars, row-major.
    pub tans: Vec<f64>,
    pub bits: Vec<bool>,
    pub cross: Vec<f64>,
}

impl EvalOut {
    pub fn new(roots: usize, vars: usize, decisions: usize) -> EvalOut {
        let mut o = EvalOut::default();
        o.resize(roots, vars, decisions);
        o
    }

    pub fn resize(&mut self, roots: usize, vars: usize, decisions: usize) {
        self.values.resize(roots, 0.0);
        self.flags.resize(roots, false);
        self.tans.resize(roots * vars, 0.0);
        self.bits.resize(decisions, false);
        self.cross.resize(decisions, 0.0);
    }

    /// Bitwise equality for T0 ≡ T1 checks; NaNs compare by class (any NaN equals any NaN).
    /// The sign and payload of a NaN produced by arithmetic are not determined by the program:
    /// Rust (RFC 3514) and LLVM leave them open (LLVM may commute operands or move a negation
    /// across a division, which changes whose NaN propagates), and the hardware differs (x86
    /// generates 0xfff8..., arm64 0x7ff8...). Found by the D33 identity run: case 1255 of
    /// `t0_equals_t1_random` gave T0 0x7ff8... and T1 0xfff8... for the V(2) derivative of
    /// `atan2(atanh(time), exp(V(2)))` at time = 2 (num = -(NaN * dx), den = NaN) on x86-64.
    pub fn bit_eq(&self, o: &EvalOut) -> bool {
        let same = |x: &f64, y: &f64| x.to_bits() == y.to_bits() || (x.is_nan() && y.is_nan());
        let eqf =
            |a: &[f64], b: &[f64]| a.len() == b.len() && a.iter().zip(b).all(|(x, y)| same(x, y));
        eqf(&self.values, &o.values)
            && self.flags == o.flags
            && eqf(&self.tans, &o.tans)
            && self.bits == o.bits
            && eqf(&self.cross, &o.cross)
    }

    /// Bitwise equality except that any NaN equals any NaN. NaN payloads are not part of the
    /// tier contract where an op meets **two** NaN operands: the hardware returns one operand's
    /// payload by operand position, and LLVM may commute `a * b` (it treats NaN payloads as
    /// unspecified), so even two Rust builds may differ. One-NaN results, generated NaNs
    /// (`fs_spec::NAN`, fs-libm) and every non-NaN bit are compared exactly. A NaN value or
    /// tangent is an evaluation error (G1) in every tier, so payloads never reach a result.
    pub fn bit_eq_nan(&self, o: &EvalOut) -> bool {
        let same = |x: f64, y: f64| x.to_bits() == y.to_bits() || (x.is_nan() && y.is_nan());
        let eqf =
            |a: &[f64], b: &[f64]| a.len() == b.len() && a.iter().zip(b).all(|(&x, &y)| same(x, y));
        eqf(&self.values, &o.values)
            && self.flags == o.flags
            && eqf(&self.tans, &o.tans)
            && self.bits == o.bits
            && eqf(&self.cross, &o.cross)
    }
}

#[cfg(test)]
mod prim_ref;
#[cfg(test)]
mod tests;

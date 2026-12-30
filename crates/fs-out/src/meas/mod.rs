//! LTspice `.meas` on in-memory data: a port.
//!
//! Semantics (each verified against LTspice 17.2.4 by meas.py's probes and by this crate's
//! acceptance test on LTspice's own raw files, `tests/meas_vs_ltspice.rs`):
//!
//! * operands are evaluated on the saved points, then linearly interpolated along the axis
//!   (time, frequency or sweep value; `.ac` interpolation is linear in f);
//! * `.ac` values are complex: `mag()/abs()` give |z|, `ph()` degrees, `re()/im()`, `db(z)` =
//!   20·log10(z) as a complex logarithm;
//! * WHEN/TRIG/TARG crossings interpolate `lhs - rhs` linearly; RISE/FALL/CROSS=n count
//!   crossings of that kind after TD (default CROSS=1), LAST takes the last; a run starting
//!   exactly on the value counts as a crossing in the direction it leaves;
//! * FIND ... AT and FROM/TO outside the simulated range FAIL, except in `.ac`: FIND/WHEN
//!   extrapolate the end segment, interval operations run over the overlap of FROM/TO with the
//!   sweep (printed as given); FIND/DERIV without AT or WHEN FAIL with LTspice's "can not be
//!   evaluated over an interval" error;
//! * `.ac` AVG/RMS/INTEG: the exact integral of |z| (RMS: |z|²) along the linear interpolation
//!   of the expression's values, a real result, for every expression (also re()/ph()/db())
//!   (fixtures `ac2`..`ac4`; before: AVG/RMS of a complex operand
//!   FAILed, INTEG returned a complex value, real-valued expressions were integrated signed);
//! * no operation keyword: tokens before the first keyword are ignored and the measurement is
//!   the length of its interval, TO - FROM (default: the run)
//!   (probes `m1`/`m2`; before: FAIL);
//! * MAX/MIN/PP/AVG/RMS/INTEG cover [FROM, TO] (default: the run) with interpolated end points;
//!   INTEG/AVG/RMS use Simpson's rule per segment with the midpoint value from linearly
//!   interpolated operands (`.ac`: above; `.noise`: sqrt of the integral of v²);
//! * PP is max - min; in `.ac` the complex ratio of the largest-|z| to the smallest-|z| point;
//! * DERIV is the slope of the segment holding the point (`.ac` DERIV is unsupported);
//! * TRIG/TARG alone measure targ - trig; with an operation it runs over [trig, targ];
//! * PARAM may reference measurements defined later; probes in a PARAM evaluate at the last
//!   point of the analysis; a measurement referencing a FAILed one FAILs;
//! * in stepped runs a FAILed measurement is tabulated as 0 (see [`crate::log`]);
//! * deviation from meas.py, following LTspice: `sqrt()` of a negative value is NaN
//!   (LTspice probe `tr6misc`: `sqrt(-4)=nan`; meas.py returns 0);
//! * deviations from meas.py, following LTspice 17.2.4 (probes `tests/decks/front/parity/`
//!   `var_tran`, `mw_*`, `syn_m_*`, `shd_*`): on real waveforms `x/0` = ±1e308, `0/0` = 0 and an
//!   overflow from finite values is ±1e308 (scalars keep IEEE inf/NaN); the expression ends at
//!   `?` (no ternary); `&&`, `||`, `!=` FAIL; `pi e k q` and the axis shadow `.param`s;
//! * `{...}` groups are substituted once with the last `.step` point's parameters before
//!   parsing ([`braces`], LTspice probes `tr7brace`, `tr8bracefmt`; meas.py has no such rule);
//! * dropped from meas.py: the ngspice-only `.tran uic` missing-t=0 range rule.
//!
//! Transient data must already be modified-trap smoothed when the deck uses LTspice's default
//! method ([`crate::modtrap`]); LTspice measures on the smoothed saved points.

pub mod braces;
pub mod eval;
pub mod expr;
pub mod hb;
pub mod parse;
pub mod sort;
pub mod value;

#[cfg(test)]
mod order_tests;

pub(crate) use eval::evaluate_items;
pub use eval::{
    FailReason, MeasEnv, MeasNotes, MeasResult, Num, ParamDef, Plots, SpikeCx, Stop, SwSpike,
    eval_param_expr, evaluate, evaluate_spikes, switch_spike,
};
pub use parse::{Cond, Edge, MeasOp, MeasSpec, parse_meas};

//! Default attach policy (tiered, synchronous): every shape starts on the T1 VM; at evaluation
//! boundaries the caller asks [`decide`], and once it says yes the shape is compiled on the
//! evaluating thread ([`crate::batch::compile_quick`]) and runs on T2 from the next evaluation.
//! When a core is idle the caller may instead compile on a background thread (payback
//! [`PAYBACK_BG`]) and attach when it is done. No timed trial: the decision uses counts only,
//! and T2 is bit-identical to the VM, so the switch point never changes results.
//!
//! A shape compiles once the evaluations it has already run, valued at the
//! [`crate::cost::Model`] gain per evaluation, pay for its modelled compile cost [`PAYBACK`]
//! times over (the shape is expected to run at least as many evaluations again).

use crate::cost::Model;

/// Past gain needed per unit of compile cost before compiling. At 1 the short Tier-1 slices
/// paid for compiles they could not use (A/B on M4: one slice -3.0 %); at 3 no slice
/// was below -0.6 % cycles and the long variants kept +3 to +6 % (A/B 7366).
pub const PAYBACK: f64 = 3.0;

/// Evaluations between two decisions (the decision is cheap, but not free per evaluation).
pub const DECIDE_EVERY: u64 = 64;

/// Payback of a compile on an idle core (background thread): it costs no wall time, only
/// cycles, and the evaluating thread keeps running on the VM until it attaches. At 0.3 the
/// Tier-1 slices were 0.993-1.043x base wall and the Tier-L behavioural deck 1.043x (M4,
/// probe 7618, n=5; paybacks 3 and 1 gave 0.980/0.982 on one slice and 1.029/1.036 on
/// Tier-L).
pub const PAYBACK_BG: f64 = 0.3;

fn payback(background: bool) -> f64 {
    if background { PAYBACK_BG } else { PAYBACK }
}

/// Compile a shape of `ins` instructions now, after `evals` evaluations over `lane_evals` lanes?
/// `background`: the compile would run on another (idle) core.
pub fn decide(evals: u64, lane_evals: u64, ins: usize, background: bool) -> bool {
    evals % DECIDE_EVERY == 0
        && Model::current().worth_compiling(evals, lane_evals, ins, payback(background))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decision() {
        // 30 instructions on one lane: compiles after ~43k evaluations (payback 3)
        assert!(!decide(30_016, 30_016, 30, false));
        assert!(decide(45_056, 45_056, 30, false));
        // only at decision points
        assert!(!decide(45_057, 45_057, 30, false));
        // many lanes pay sooner (T2 wins at every lane count measured)
        assert!(decide(12_032, 96_256, 30, false));
        assert!(!decide(0, 0, 30, false));
    }
}

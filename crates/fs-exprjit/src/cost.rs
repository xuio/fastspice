//! Compile decision for expression programs.
//!
//! The T1 VM runs instruction-major over the active lanes: each instruction costs a fixed
//! dispatch/setup overhead plus a per-lane cost (vectorized lane loops, fs-libm as NEON arrays).
//! T2 runs the program as straight-line scalar code per lane, without the per-instruction
//! overhead.
//!
//! Calibration (M4, a probe on 8 Tier-C behavioural decks, re-fitted once): VM - T2 per evaluation ~= `ins * (0.6 + 0.4 * lanes)` ns at
//! every mean lane count seen (1-8.5); T2 was 1.6-2.9x faster than the VM on every deck. The
//! previous model (`ins * (12 - 2 * lanes)` cycles, from one 120-lane microbenchmark on the
//! build host) predicted a loss from 6 lanes on and attached only 0-7 of the 2-26 shapes per
//! deck. The gain per evaluation is therefore modelled as always positive and growing with the
//! lane count; what decides is whether the run is long enough to pay for the compile.
//!
//! Compile cost (verifier off, `opt_level=none`; probe on M4): ~30 us per program plus
//! ~12 us per instruction with the backtracking register allocator (the allocator dominates),
//! ~4 us per instruction with the single-pass allocator, whose code is slower (T2 ~0.8x instead
//! of ~0.6x of the VM time, hence the lower `derate`).
//!
//! The decision uses evaluation and lane COUNTS only (never a clock), so it is reproducible;
//! and whatever it decides, every tier returns the same bits, so it can only change
//! the run time, never a result.

/// Cost model coefficients (ns, M4).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Model {
    /// Gain per instruction and evaluation independent of the lane count.
    pub gain_ins: f64,
    /// Gain per instruction and active lane.
    pub gain_ins_lane: f64,
    /// Discount on the measured gain (allocator-dependent code quality).
    pub derate: f64,
    /// Compile cost per program.
    pub compile_fixed: f64,
    /// Compile cost per instruction.
    pub compile_ins: f64,
}

impl Model {
    /// Backtracking register allocator (the default).
    pub const DEFAULT: Model = Model {
        gain_ins: 0.6,
        gain_ins_lane: 0.4,
        derate: 0.9,
        compile_fixed: 30_000.0,
        compile_ins: 12_000.0,
    };
    /// Single-pass register allocator (`FS_EXPR_JIT_RA=single_pass`).
    pub const SINGLE_PASS: Model = Model {
        derate: 0.45,
        compile_ins: 4_000.0,
        ..Model::DEFAULT
    };

    /// The model of the allocator in use ([`crate::batch::single_pass`]).
    pub fn current() -> Model {
        if crate::batch::single_pass() {
            Model::SINGLE_PASS
        } else {
            Model::DEFAULT
        }
    }

    /// Modelled ns saved per evaluation of `ins` instructions on `lanes` lanes.
    pub fn gain_per_eval(&self, ins: usize, lanes: f64) -> f64 {
        self.derate * ins as f64 * (self.gain_ins + self.gain_ins_lane * lanes)
    }

    /// Modelled compile ns of an `ins`-instruction program.
    pub fn compile_cost(&self, ins: usize) -> f64 {
        self.compile_fixed + self.compile_ins * ins as f64
    }

    /// Compile now? `evals` evaluations with `lane_evals` lanes in total so far; the shape is
    /// expected to run at least as many again, and the past gain must cover the compile
    /// `payback` times (>= 1; larger keeps short runs from paying a compile they cannot use).
    pub fn worth_compiling(&self, evals: u64, lane_evals: u64, ins: usize, payback: f64) -> bool {
        evals > 0
            && evals as f64 * self.gain_per_eval(ins, lane_evals as f64 / evals as f64)
                >= payback * self.compile_cost(ins)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decision() {
        let m = Model::DEFAULT;
        // a unique 30-instruction expression at payback 1: pays after ~14k evaluations
        assert!(!m.worth_compiling(100, 100, 30, 1.0));
        assert!(m.worth_compiling(15_000, 15_000, 30, 1.0));
        // many lanes pay sooner, never later (T2 wins at every lane count measured)
        assert!(m.worth_compiling(1_000, 70_000, 10, 1.0));
        assert!(!m.worth_compiling(0, 0, 10, 1.0));
        // payback scales the threshold
        assert!(!m.worth_compiling(15_000, 15_000, 30, 3.0));
        assert!(m.worth_compiling(45_000, 45_000, 30, 3.0));
    }

    #[test]
    fn gain_grows_with_lanes() {
        let m = Model::DEFAULT;
        for ins in [1usize, 10, 100] {
            let mut last = 0.0;
            for lanes in [1.0, 2.0, 6.0, 8.5, 70.0] {
                let g = m.gain_per_eval(ins, lanes);
                assert!(g > last);
                last = g;
            }
        }
    }
}

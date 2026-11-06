//! Cost-model inputs: compile time as a function of op count, and the break-even
//! number of calls against T1. Coefficients are measured by `examples/jit_bench.rs` on the build host
//! (M4 Pro, one slot); see README.md for the table they come from.

/// Compile-time model `ms = a + b * kops + q * kops^2` (kops = `CompileReport::total_ops() / 1000`).
/// Measured on the build host (M4 Pro, one core, 3.9 GHz), Cranelift 0.132, default chunking (16k ops):
/// linear from 1.8k to 573k ops (2.1-2.6 us/op; least squares 2.63 ms/kop). `q` is kept for
/// other Cranelift versions (0.136 was superlinear above ~100k ops) and is 0 here. The model is
/// pessimistic by ~20 % on the largest benchmark deck (44.7k ops: 96 ms measured, 117 ms modelled).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CompileCost {
    pub a_ms: f64,
    pub b_ms_per_kop: f64,
    pub q_ms_per_kop2: f64,
}

impl CompileCost {
    /// Default options (`OptLevel::None`, backtracking regalloc, verifier on).
    pub const DEFAULT: CompileCost = CompileCost {
        a_ms: 0.5,
        b_ms_per_kop: 2.6,
        q_ms_per_kop2: 0.0,
    };
    /// Default options without the Cranelift verifier.
    pub const NO_VERIFIER: CompileCost = CompileCost {
        a_ms: 0.5,
        b_ms_per_kop: 1.95,
        q_ms_per_kop2: 0.0,
    };

    pub fn ms(&self, ops: usize) -> f64 {
        let k = ops as f64 / 1000.0;
        self.a_ms + self.b_ms_per_kop * k + self.q_ms_per_kop2 * k * k
    }
}

/// Op count of the kernels before compiling (for [`CompileCost::ms`]); cheap (no codegen).
pub fn program_ops(prog: &fs_lu::ProgramExport, kernels: &[crate::Kernel]) -> usize {
    kernels
        .iter()
        .map(|&k| {
            crate::plan::kernel_stmts(prog, k)
                .iter()
                .map(crate::plan::Stmt::ops)
                .sum::<usize>()
        })
        .sum()
}

/// Calls of a kernel pair after which T2 has paid for its compile time on one core:
/// `compile_ms * cycles_per_ms / (t1_cycles - t2_cycles)`; `None` if T2 is not faster.
pub fn break_even_calls(compile_ms: f64, t1_cycles: f64, t2_cycles: f64, ghz: f64) -> Option<f64> {
    let gain = t1_cycles - t2_cycles;
    if gain > 0.0 && gain.is_finite() {
        Some(compile_ms * ghz * 1e6 / gain)
    } else {
        None
    }
}

/// Decision: compile when the expected gain over the remaining calls exceeds the
/// compile cost (both in cycles). `remaining_calls`: estimate of the factor+solve calls left
/// with this program.
pub fn worth_compiling(
    remaining_calls: f64,
    t1_cycles: f64,
    t2_cycles: f64,
    compile_ms: f64,
    ghz: f64,
) -> bool {
    match break_even_calls(compile_ms, t1_cycles, t2_cycles, ghz) {
        Some(b) => remaining_calls > b,
        None => false,
    }
}

/// Measured T1/T2 cycle ratios on the benchmark matrices after the first reorder (the program used at run
/// time), for estimating `t2_cycles` from T1 cycles the core measures while it waits:
/// full factor + solve, and the per-iteration pair (factor_iter + solve_iter).
pub const T1_OVER_T2_FULL: f64 = 3.0;
pub const T1_OVER_T2_ITER: f64 = 4.0;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn break_even_and_decision() {
        // largest benchmark deck per iteration: T1 22.9k, T2 5.5k cycles, 71 ms compile at 3.9 GHz -> ~15.9k calls
        let b = break_even_calls(71.0, 22884.0, 5537.0, 3.9).unwrap();
        assert!((b - 15962.0).abs() < 100.0, "{b}");
        assert!(worth_compiling(1e5, 22884.0, 5537.0, 71.0, 3.9));
        assert!(!worth_compiling(1e3, 22884.0, 5537.0, 71.0, 3.9));
        assert!(break_even_calls(1.0, 1000.0, 2000.0, 3.9).is_none());
        // the model is pessimistic against the largest benchmark deck's measurement (44.7k ops, 96 ms)
        let m = CompileCost::DEFAULT.ms(44_662);
        assert!(m > 96.0 && m < 130.0, "{m}");
    }
}

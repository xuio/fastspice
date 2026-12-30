//! T2 LU integration (protocol "Integration
//! API").
//!
//! The fast engine's `Numeric` (fs-lu `Tier::Tape`) runs T1 tape kernels; this module attaches
//! fs-jit's Cranelift kernels (T2) for the current LU program:
//!
//! - **When.** [`LuTier::T2`]: at every reorder point, compile the new program synchronously
//!   (all six kernels; deterministic: every call after the reorder runs T2; for tests, check
//!   mode and benchmarks). [`LuTier::Auto`] (the default): a cache hit for the new program is
//!   attached at once; otherwise the T2 cost model decides once the transient has made
//!   4 % progress and again every further 2 % while undecided: compile the four transient
//!   kernels (`LuJit::TRANSIENT`) on a background thread when the estimated remaining
//!   iterations (extrapolated from the rate since the 2 % mark) times the per-iteration gain
//!   exceed the compile time, or once the iterations already run on T1 for the program do
//!   (ski-rental, [`decide_auto`]). The simulation keeps
//!   running on T1 meanwhile and attaches the result at the next step boundary. [`LuTier::T1`]:
//!   never.
//!   WebAssembly: the same rules with own constants (`model::wasm`); the host compiles on the
//!   calling thread, and only programs inside `model::wasm::OPS` are compiled at all.
//! - **Exactness.** T2 is bitwise T1 at every call boundary (fs-jit invariants), so attaching
//!   at any step or iteration boundary changes no result bit; check mode compares T0 against
//!   the active fast tier (T1 or T2) as before.
//! - **Safety.** Kernels run only for the program they were compiled from: `attach_kernels`
//!   compares the full program structurally, a reorder that changes the program makes them
//!   inert (T1 runs) until the new program's kernels are attached. Any compile error, compiler
//!   panic or unsupported ISA leaves the engine on T1 (counted in [`LuJitReport`], first message
//!   kept).
//! - **No allocation in the time loop** unless a compile is started (an S6-class event): the
//!   cache lookup at a reorder point offers cached entries by hash without exporting the
//!   program, the decision uses `ProgramInfo` counts, polling is a channel `try_recv`.
//! - **Determinism of decisions.** The Auto decision uses only counts (iterations, progress,
//!   program sizes) and constants, never timings. What varies with timing: the iteration at
//!   which a background result is attached, and through it (no decision while a compile is in
//!   flight or kernels are active; cache hits from other `--jobs` workers) the number of
//!   compiles. Only the T1/T2 choice depends on it, which no result bit depends on; so
//!   `t2_iterations` and `compiles` of [`LuJitReport`] are timing-dependent telemetry and stay
//!   out of every deterministic output.

use std::sync::Arc;
use std::time::Instant;

use fs_jit::{BackgroundCompile, JitCache, JitOptions, Kernel, LuJit, cost};

use crate::lu;

/// LU tier of the fast engine (`ExecTier::T1` and the fast side of `ExecTier::Check`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LuTier {
    /// T1 tape only.
    T1,
    /// Force T2: compile every program at its reorder point and wait for it.
    T2,
    /// Cost model, background compile, attach when ready.
    #[default]
    Auto,
}

impl LuTier {
    pub fn name(self) -> &'static str {
        match self {
            LuTier::T1 => "t1",
            LuTier::T2 => "t2",
            LuTier::Auto => "auto",
        }
    }
}

/// What the T2 integration did during the last run (not part of `RunStats`: the attach time of
/// a background compile is not deterministic).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LuJitReport {
    /// Requested tier.
    pub tier: LuTier,
    /// Cost-model evaluations (Auto).
    pub decisions: u64,
    /// Compiles started (cache misses) and programs served from the cache.
    pub compiles: u64,
    pub cache_hits: u64,
    /// Kernel sets attached to the `Numeric`.
    pub attached: u64,
    /// Fast-engine LU calls (factor_iter + solve_iter pairs) with T2 kernels active / total.
    pub t2_iterations: u64,
    pub iterations: u64,
    /// Transient step boundaries (S3) of the fast engine.
    pub steps: u64,
    /// Auto: the cost model's inputs at the last decision: T1 cycles per iteration and per
    /// step (estimated from the program's counts) and the modelled compile time (ms).
    pub model: Option<(f64, f64, f64)>,
    /// Sizes of the fast engine's LU program at the end of the run.
    pub program: Option<lu::ProgramInfo>,
    /// L+U entries and factor multiply-add pairs of the largest LU program the fast engine
    /// installed in the run (`lu::LuStats::peak_*`; a reorder can grow it far beyond S1's).
    pub program_peak: (u64, u64),
    /// Step-factorization reuse of the fast engine's LU (`RealLu::step_reuse`):
    /// (requests, reused, restored from the multi-entry cache).
    pub step_reuse: (u64, u64, u64),
    /// Compile wall time of the programs compiled in this run (ms).
    pub compile_ms: f64,
    /// Machine-code bytes per kernel of the last compiled program (diagnostic: the T2 kernels
    /// run cold from the instruction cache in the engine, fs-core README).
    pub code_bytes: Vec<(&'static str, usize)>,
    /// Auto's code-size guard fired (a program too large for T2 to beat T1: not compiled,
    /// or compiled but not attached; [`model::MAX_CODE_BYTES`]).
    pub size_guard: u64,
    /// Compile failures (the engine stayed on T1) and the first message.
    pub errors: u64,
    pub first_error: Option<String>,
    /// Diagnostic LU timing (`Sim::set_lu_timing`; 0 otherwise), wall ns: reorder points
    /// (ordering, program build, factor, solve), per step (factor_step + solve_step), per
    /// iteration (factor_iter + solve_iter).
    pub ns_reorder: u64,
    pub ns_step: u64,
    pub ns_iter: u64,
}

/// Which LU stage a timed interval belongs to.
#[derive(Clone, Copy)]
pub(crate) enum LuStage {
    Reorder,
    Step,
    Iter,
}

/// The code caches of a `Sim` (owned by the core, no process-wide state): the
/// T2 LU kernels (fs-jit) and the device groups' caches (fs-exprjit for behavioral shapes,
/// lent to the groups when the engine instantiates them). `Sim::new` creates fresh ones; a
/// caller running several Sims (`.step` points, a job, a batch) creates one set and passes it
/// to each (`Sim::set_jit_caches`) so programs compile once. Their content cannot change a
/// result: a hit requires full structural equality with the program it is used for.
#[derive(Clone)]
pub struct JitCaches {
    pub lu: Arc<JitCache>,
    pub dev: fs_dev::api::DevCaches,
}

impl JitCaches {
    pub fn new() -> JitCaches {
        JitCaches {
            lu: Arc::new(JitCache::new(64)),
            dev: fs_dev::api::DevCaches::new(),
        }
    }
}

impl Default for JitCaches {
    fn default() -> Self {
        JitCaches::new()
    }
}

impl std::fmt::Debug for JitCaches {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JitCaches")
            .field("lu", &self.lu.stats())
            .field("dev", &self.dev)
            .finish()
    }
}

fn code_bytes(j: &LuJit) -> Vec<(&'static str, usize)> {
    j.report()
        .kernels
        .iter()
        .map(|(k, r)| (k.name(), r.code_bytes))
        .collect()
}

/// Cost-model constants.
mod model {
    /// Clock for converting the compile time into cycles (the M4 Pro the coefficients were
    /// measured on; the decision moves by the same factor as an error here, and the break-even
    /// lies ~1-2 orders of magnitude below the iteration counts of runs where T2 matters).
    pub const GHZ: f64 = 3.9;
    /// T1 cycles per counted op of the per-iteration (factor_iter + solve_iter) and per-step
    /// (factor_step + solve_step) LU work. Recalibrated after the T1 shape tape (M4 Pro,
    /// quiet, `core_bench --lu t1|t2 --lu-timing`, best of 3, 9 Tier 1 slices + 8 public decks
    /// of 22-25k iteration ops): iteration 2.2-3.1 on all programs above ~2k ops except two
    /// (4.5, 7.5), median 3.0; step 1.6-2.2 (median 1.8; 1.0 and 6.0 outside).
    pub const T1_CYCLES_PER_ITER_OP: f64 = 3.0;
    pub const T1_CYCLES_PER_STEP_OP: f64 = 1.8;
    /// T1/T2 of the LU calls as measured inside the engine (same runs: iteration 1.1-1.9,
    /// median 1.43; step 0.8-1.9, median 1.4; below ~100 ops T2 is slower than T1, but such
    /// programs never reach the compile cost). The kernel-only ratios of the fs-jit README
    /// (4.1 and 2.3 on the largest benchmark deck) are not reached: the T2 code runs cold from L2 at every call.
    /// Iteration ratio re-measured after the denser T2 code (same 17 decks, M4 Pro,
    /// quiet): 1.31-1.91 on the 15 programs above ~2k ops (median 1.58), median 1.56 over
    /// all 17; the step ratio (median 1.47) was not retuned.
    pub const T1_OVER_T2_ITER: f64 = 1.57;
    pub const T1_OVER_T2_STEP: f64 = 1.4;
    /// Progress fraction between decisions.
    pub const STEP: f64 = if cfg!(target_family = "wasm") {
        0.005
    } else {
        0.02
    };
    /// Compile time of the four transient kernels in the engine per [`super::transient_ops`]
    /// op, as a multiple of fs-jit's `CompileCost::DEFAULT` per op (which counts emitted
    /// statements: `transient_ops` counts fewer). Measured in the engine (wave 4):
    /// 5.9-6.6 ms per 1000 transient ops (40-44 ms, 43-44 ms and 88 ms on three benchmark decks).
    pub const COMPILE_SCALE: f64 = 2.5;
    /// Compile only when the modelled gain exceeds the compile cost by this factor (the
    /// compile runs on another thread but counts in the process's cycles). Measured
    /// (M4 Pro, margins 1.0/1.25/1.5): 1.0 compiles on prof/mixed (-2.5 % cycles) and
    /// earlier on the largest benchmark deck (-2 %), while smaller ones (e.g. prof/buck200) still do not
    /// compile; COMPILE_SCALE already makes the cost estimate conservative.
    pub const MARGIN: f64 = 1.0;
    /// Code-size guard: Auto never runs T2 kernels whose machine code (all transient kernels)
    /// exceeds this. Straight-line T2 code is fetched once per call; once it no longer fits the
    /// last-level cache it streams from memory, and T2 turned 2.5-5x slower than T1 (bigperf,
    /// dense FSSPEC-1-ordered programs: Ryzen 3700X, 16 MB L3 per CCX: 14.6 MB of code 0.65x T1
    /// time, 28.4 MB 3.5x, 107 MB 4.2x; M4 Pro, whole runs: 4.3 MB 0.72x, 0.94M pairs about
    /// even, 2.49M pairs 2.5x). 8 MiB lies below the cliff on both hosts with a margin for
    /// smaller caches (M1 P-cluster L2: 12 MB); between 8 MiB and the cliff T1 runs instead of a
    /// T2 that gained little there. Results are unaffected (T2 is bitwise T1).
    pub const MAX_CODE_BYTES: usize = 8 << 20;
    /// Lower bound of the code bytes per [`super::transient_ops`] op (measured on M4 Pro: 12 B
    /// on a dense 0.36M-op program, 19 B on small sparse ones), so the pre-compile estimate skips
    /// only programs that certainly exceed [`MAX_CODE_BYTES`] (saving their compile: 33 s of CPU
    /// for the 2.49M-pair program); the compiled size is checked again before attaching.
    pub const MIN_CODE_BYTES_PER_OP: f64 = 10.0;

    /// T1/T2 of the compile decision ([`super::decide`]); [`super::sparse_cycles`] keeps the native
    /// ratios on every target, because the choice of the block LU must not depend on it.
    pub const GAIN_ITER: f64 = if cfg!(target_family = "wasm") {
        wasm::T1_OVER_T2
    } else {
        T1_OVER_T2_ITER
    };
    pub const GAIN_STEP: f64 = if cfg!(target_family = "wasm") {
        wasm::T1_OVER_T2
    } else {
        T1_OVER_T2_STEP
    };

    /// WebAssembly (fs-jit `wasm.rs`; V8 on the M4 Pro, generated matrices and a set
    /// of decks): the host compiles in 0.3 to 1 ms on the calling thread and makes
    /// optimized code in the background. The worst deficit against T1 was 0.3 to 2.6 ms, made
    /// good after 3 to 17 ms.
    pub mod wasm {
        /// Compile time and slow first calls together: fixed part and per 1000 [`transient_ops`].
        ///
        /// [`transient_ops`]: super::super::transient_ops
        pub const MS: f64 = 4.0;
        pub const MS_PER_KOP: f64 = 0.5;
        /// T1/T2 of an iteration and of a step: 1.5 to 2.3 inside [`OPS`].
        pub const T1_OVER_T2: f64 = 1.5;
        /// Programs worth a module. Below, the call costs as much as the work (78 ops: 0.6 of
        /// T1's speed, 144 ops: 1.5); above, the straight-line code no longer fits the
        /// instruction cache (4,500 ops: 2.3, 7,100: 2.1, 12,600: 1.9, 13,500: 1.7, 16,000: 0.9
        /// to 1.2). The limit leaves room for smaller caches.
        pub const OPS: std::ops::RangeInclusive<usize> = 120..=10_000;
    }
}

/// Modelled time of compiling a program of `ops` [`transient_ops`].
fn compile_ms(ops: usize) -> f64 {
    if cfg!(target_family = "wasm") {
        model::wasm::MS + model::wasm::MS_PER_KOP * ops as f64 * 1e-3
    } else {
        model::COMPILE_SCALE * cost::CompileCost::DEFAULT.ms(ops)
    }
}

/// Auto never compiles this program: T2 would not be faster than T1.
fn never_wins(i: &lu::ProgramInfo) -> bool {
    if cfg!(target_family = "wasm") {
        !model::wasm::OPS.contains(&transient_ops(i))
    } else {
        too_large(i)
    }
}

/// Total machine code of a compiled kernel set.
fn total_code_bytes(j: &LuJit) -> usize {
    j.report().kernels.iter().map(|(_, r)| r.code_bytes).sum()
}

/// Auto's size guard on a compiled kernel set (see [`model::MAX_CODE_BYTES`]).
fn fits_cache(j: &LuJit) -> bool {
    total_code_bytes(j) <= model::MAX_CODE_BYTES
}

/// T1 cycles of the per-iteration LU work (factor_iter over the N block, the N rows' forward
/// solve, the full backward solve) and of the per-step work (factor_step: L columns, `acc_L`
/// prefixes, region S; solve_step: the L rows' forward solve), estimated from the program's
/// counts. The forward terms are split by the L-phase share of the rows. Size measures for the
/// cost model calibrated on measured runs (README), not exact op counts.
fn t1_cycles(i: &lu::ProgramInfo) -> (f64, f64) {
    let n = i.n.max(1) as f64;
    let lshare = i.p as f64 / n;
    let iter = i.pairs.saturating_sub(i.pairs_l) as f64
        + i.n_block as f64
        + i.fwd as f64 * (1.0 - lshare)
        + i.bwd as f64
        + n;
    let step =
        i.pairs_l as f64 + i.entries.saturating_sub(i.n_block) as f64 + i.fwd as f64 * lshare + n;
    (
        model::T1_CYCLES_PER_ITER_OP * iter,
        model::T1_CYCLES_PER_STEP_OP * step,
    )
}

/// Ops of the four transient kernels (compile-time model input): the whole program once over
/// (factor_step + factor_iter cover every pair and entry; the solves every fwd/bwd term).
fn transient_ops(i: &lu::ProgramInfo) -> usize {
    (i.pairs as usize)
        + (i.entries as usize)
        + (i.fwd as usize)
        + (i.bwd as usize)
        + 2 * i.n as usize
}

/// Modelled cycles of the program's per-iteration and per-step LU work in the best tier it can
/// reach: [`t1_cycles`], divided by the T1/T2 ratios unless its T2 code certainly exceeds the
/// size guard ([`too_large`]). Counts only (the block selector, `lublk::block_wins`, uses it at
/// plan time, before any tier is chosen, so the plan never depends on the tier).
pub(crate) fn sparse_cycles(i: &lu::ProgramInfo) -> (f64, f64) {
    let (ti, ts) = t1_cycles(i);
    if too_large(i) {
        (ti, ts)
    } else {
        (ti / model::T1_OVER_T2_ITER, ts / model::T1_OVER_T2_STEP)
    }
}

/// The program's T2 code certainly exceeds [`model::MAX_CODE_BYTES`] (estimate from the counts).
fn too_large(i: &lu::ProgramInfo) -> bool {
    transient_ops(i) as f64 * model::MIN_CODE_BYTES_PER_OP > model::MAX_CODE_BYTES as f64
}

/// Auto's decision: compile when either the extrapolated remaining work or the work already
/// spent on T1 for this program (`spent`: transient iterations and steps since it was installed)
/// gains more than the compile costs ([`decide`]). The second is the ski-rental rule: a compile
/// started once T1 has spent what T2 would have saved costs at most 2x the best choice in
/// hindsight, however long the run goes on; the extrapolation alone misjudges runs whose
/// iterations come late in the progress (M4, one corpus deck: the rate since the
/// 2 % mark predicted too little for 42 decisions, 26 % of its 983k iterations ran on T1 before
/// a 3 ms compile; break-even is ~34k). Both use only counts (determinism rule).
/// Returns (decision, T1 iteration cycles, T1 step cycles, compile ms).
fn decide_auto(i: &lu::ProgramInfo, rem: (f64, f64), spent: (f64, f64)) -> (bool, f64, f64, f64) {
    let (go, ti, ts, ms) = decide(i, rem.0, rem.1);
    (go || decide(i, spent.0, spent.1).0, ti, ts, ms)
}

/// T2 cost model: compile when the remaining gain exceeds the compile cost, both in cycles.
/// Returns (decision, T1 iteration cycles, T1 step cycles, compile ms).
fn decide(i: &lu::ProgramInfo, rem_iters: f64, rem_steps: f64) -> (bool, f64, f64, f64) {
    let (ti, ts) = t1_cycles(i);
    let gain = rem_iters * ti * (1.0 - 1.0 / model::GAIN_ITER)
        + rem_steps * ts * (1.0 - 1.0 / model::GAIN_STEP);
    let ms = compile_ms(transient_ops(i));
    let go = gain.is_finite() && gain > model::MARGIN * ms * model::GHZ * 1e6;
    (go, ti, ts, ms)
}

/// Whether the T2 compiles of a run use Cranelift's IR verifier: `force` if given (diagnostic,
/// `Sim::set_jit_verifier`), else on in check mode (`check`) and in debug builds (tests), off in
/// release-build runs. The verifier is a compile-time check of the IR fs-jit emits; it never
/// changes the machine code (fs-jit `tests::verifier_changes_no_code` compares the code bytes
/// of every kernel shape with and without it), so no result bit depends on this choice. Off, it
/// saves ~25 % of the compile time (fs-jit `cost::CompileCost::NO_VERIFIER`); what stays
/// guarded: every kernel shape is compiled with the verifier in the fs-jit tests and in the
/// `jit_fuzz` runs, check mode (identity runs on every deck) compiles with it, and a malformed
/// program still fails `plan::validate`/`plan::check_access` before codegen in every build. A
/// verifier rejection is a compile error (`LuJitReport::errors`): the engine stays on T1.
pub(crate) fn verify_ir(check: bool, force: Option<bool>) -> bool {
    force.unwrap_or(check || cfg!(debug_assertions))
}

pub(crate) struct JitCtl {
    tier: LuTier,
    cache: Arc<JitCache>,
    opts: JitOptions,
    /// Background compile in flight and the program hash it is for.
    pending: Option<(u64, BackgroundCompile)>,
    /// Program hash the Auto decision already settled (compile started, or a failure seen):
    /// no further decisions for it.
    settled: Option<u64>,
    /// Next progress fraction at which Auto decides.
    next_decide: f64,
    /// Auto: (progress, transient iterations, steps) at the first mark (2 %). The remaining
    /// work is extrapolated from the rate since that mark, not since the start: the OP and the
    /// first steps are dense in iterations per progress, so the average since the start
    /// overestimates the rest of a short run (a benchmark deck compiled 40 ms of
    /// kernels at 2 % that ran for 5 % of its iterations); the cumulative rate since the mark
    /// is steadier than the last window's (a late, marginal compile on two benchmark decks cost 3 %).
    mark: Option<(f64, u64, u64)>,
    /// Transient iterations and steps so far (Auto's remaining-work estimate).
    tran_iters: u64,
    tran_steps: u64,
    /// Auto: (program hash, transient iterations, steps) when the current program was
    /// installed: the T1 work already spent on it (the ski-rental rule of [`decide_auto`]).
    prog_start: (u64, u64, u64),
    /// Diagnostic LU timing on.
    timing: bool,
    pub report: LuJitReport,
}

impl JitCtl {
    pub fn new(tier: LuTier, cache: Arc<JitCache>, timing: bool, verifier: bool) -> JitCtl {
        JitCtl {
            tier,
            cache,
            opts: JitOptions {
                verifier,
                ..JitOptions::default()
            },
            pending: None,
            settled: None,
            next_decide: model::STEP,
            mark: None,
            tran_iters: 0,
            tran_steps: 0,
            prog_start: (0, 0, 0),
            timing,
            report: LuJitReport {
                tier,
                ..Default::default()
            },
        }
    }

    /// Start of a timed LU interval (diagnostic timing only).
    #[inline]
    pub fn clock(&self) -> Option<Instant> {
        self.timing.then(Instant::now)
    }

    #[inline]
    pub fn add(&mut self, stage: LuStage, t: Option<Instant>) {
        if let Some(t) = t {
            let ns = t.elapsed().as_nanos() as u64;
            match stage {
                LuStage::Reorder => self.report.ns_reorder += ns,
                LuStage::Step => self.report.ns_step += ns,
                LuStage::Iter => self.report.ns_iter += ns,
            }
        }
    }

    fn kernels(&self) -> &'static [Kernel] {
        match self.tier {
            LuTier::Auto => &LuJit::TRANSIENT,
            _ => &Kernel::ALL,
        }
    }

    fn error(&mut self, e: String) {
        self.report.errors += 1;
        if self.report.first_error.is_none() {
            self.report.first_error = Some(e);
        }
    }

    /// Offer cached kernels of the current program to the `Numeric` (no allocation).
    fn attach_cached(&mut self, num: &mut lu::Numeric) -> bool {
        let h = num.program_hash();
        let which = self.kernels();
        // Auto attaches only kernels within the size guard (a forced T2 takes any)
        let auto = self.tier == LuTier::Auto;
        let hit = self.cache.offer(h, &self.opts, which, &mut |j| {
            (!auto || fits_cache(j)) && num.attach_kernels(j.clone() as Arc<dyn lu::LuKernels>)
        });
        if hit {
            self.report.cache_hits += 1;
            self.report.attached += 1;
        }
        hit
    }

    /// After every reorder of the fast engine's `Numeric`.
    pub fn after_reorder(&mut self, num: &mut lu::Numeric) {
        self.note_program(num.program_hash());
        if self.tier == LuTier::T1 || num.kernels_active() || num.program_looped() {
            return;
        }
        if self.attach_cached(num) {
            return;
        }
        match self.tier {
            LuTier::T1 => {}
            LuTier::T2 => {
                // forced: compile now and wait (S6 event; allocates)
                let prog = num.export_program();
                self.report.compiles += 1;
                // through the cache: an equal compile already running (another `.step` point
                // on another thread) is shared, not repeated
                match self
                    .cache
                    .get_or_compile_kernels(&prog, &self.opts, self.kernels())
                {
                    Ok(j) => {
                        self.report.compile_ms += j.report().total_ns as f64 * 1e-6;
                        self.report.code_bytes = code_bytes(&j);
                        if num.attach_kernels(j) {
                            self.report.attached += 1;
                        } else {
                            self.error("T2 kernels rejected by attach_kernels".into());
                        }
                    }
                    Err(e) => self.error(e.to_string()),
                }
            }
            LuTier::Auto => {
                // a new program: decide again at the next step boundary (once progress allows)
                if self.settled != Some(num.program_hash()) {
                    self.next_decide = 0.0;
                }
            }
        }
    }

    /// Start the spent-work count of a newly installed program (Auto's ski-rental rule).
    fn note_program(&mut self, h: u64) {
        if self.prog_start.0 != h {
            self.prog_start = (h, self.tran_iters, self.tran_steps);
        }
    }

    /// Once per transient Newton iteration of the fast engine (counts only).
    #[inline]
    pub fn count_iteration(&mut self, tran: bool, t2: bool) {
        self.report.iterations += 1;
        self.report.t2_iterations += t2 as u64;
        self.tran_iters += tran as u64;
    }

    /// At every step boundary (S3) of the fast engine, before the step's factorization:
    /// attach a finished background compile; in Auto, decide at the progress marks.
    /// `progress`: fraction of the transient done (`None` outside the transient phase).
    #[inline]
    pub fn at_step(&mut self, num: &mut lu::Numeric, progress: Option<f64>) {
        if progress.is_some() {
            self.tran_steps += 1;
            self.report.steps += 1;
        }
        if self.tier == LuTier::Auto {
            self.at_step_auto(num, progress);
        }
    }

    fn at_step_auto(&mut self, num: &mut lu::Numeric, progress: Option<f64>) {
        if self.tier != LuTier::Auto {
            return;
        }
        if let Some((h, bg)) = &mut self.pending {
            let h = *h;
            if let Some(r) = bg.poll() {
                self.pending = None;
                match r {
                    Ok(j) => {
                        self.report.compile_ms += j.report().total_ns as f64 * 1e-6;
                        self.report.code_bytes = code_bytes(&j);
                        if !fits_cache(&j) {
                            self.report.size_guard += 1;
                        } else if h == num.program_hash() && num.attach_kernels(j) {
                            self.report.attached += 1;
                        }
                    }
                    Err(e) => self.error(e.to_string()),
                }
            }
        }
        let Some(f) = progress else {
            return;
        };
        if f < self.next_decide || num.kernels_active() || self.pending.is_some() {
            return;
        }
        let h = num.program_hash();
        if self.settled == Some(h) {
            return;
        }
        if f < model::STEP || self.tran_iters == 0 {
            self.next_decide = model::STEP;
            return;
        }
        // the rate window: opened at the first mark, at least one STEP of progress wide
        let Some((f0, i0, s0)) = self.mark else {
            self.mark = Some((f, self.tran_iters, self.tran_steps));
            self.next_decide = f + model::STEP;
            return;
        };
        if f - f0 < model::STEP {
            // e.g. a new program right after the first mark: wait for a full window
            self.next_decide = f0 + model::STEP;
            return;
        }
        self.next_decide = f + model::STEP;
        if never_wins(&num.info()) || num.program_looped() {
            // size guard (a loop program has no pair lists to compile): T2 would run slower than T1 (settled: no compile for this program)
            self.settled = Some(h);
            self.report.size_guard += 1;
            return;
        }
        self.report.decisions += 1;
        let ahead = fs_spec::fmax(1.0 - f, 0.0) / (f - f0);
        self.note_program(h);
        let (go, ti, ts, ms) = decide_auto(
            &num.info(),
            (
                (self.tran_iters - i0) as f64 * ahead,
                (self.tran_steps - s0) as f64 * ahead,
            ),
            (
                (self.tran_iters - self.prog_start.1) as f64,
                (self.tran_steps - self.prog_start.2) as f64,
            ),
        );
        self.report.model = Some((ti, ts, ms));
        if go {
            self.settled = Some(h);
            if self.attach_cached(num) {
                return;
            }
            self.report.compiles += 1;
            let prog = num.export_program();
            let bg = self
                .cache
                .compile_background_kernels(prog, self.opts, self.kernels());
            self.pending = Some((h, bg));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Ski-rental: the spent work alone triggers the compile once it pays for it, the
    /// extrapolation alone as before, neither below the break-even.
    #[test]
    fn auto_compiles_once_spent_or_remaining_work_pays() {
        let i = lu::ProgramInfo {
            n: 10,
            p: 4,
            nnz: 30,
            entries: 40,
            pairs: 50,
            pairs_l: 20,
            n_block: 12,
            fwd: 15,
            bwd: 16,
        };
        let (_, ti, _, ms) = decide(&i, 0.0, 0.0);
        let be = model::MARGIN * ms * model::GHZ * 1e6 / (ti * (1.0 - 1.0 / model::GAIN_ITER));
        assert!(be > 1.0);
        assert!(!decide_auto(&i, (0.0, 0.0), (0.0, 0.0)).0);
        assert!(!decide_auto(&i, (0.99 * be, 0.0), (0.99 * be, 0.0)).0);
        assert!(decide_auto(&i, (0.0, 0.0), (1.01 * be, 0.0)).0);
        assert!(decide_auto(&i, (1.01 * be, 0.0), (0.0, 0.0)).0);
    }

    #[test]
    fn cost_model_follows_program_counts() {
        let i = lu::ProgramInfo {
            n: 10,
            p: 4,
            nnz: 30,
            entries: 40,
            pairs: 50,
            pairs_l: 20,
            n_block: 12,
            fwd: 15,
            bwd: 16,
        };
        let (ti, ts) = t1_cycles(&i);
        assert_eq!(
            ti,
            model::T1_CYCLES_PER_ITER_OP * (30.0 + 12.0 + 9.0 + 16.0 + 10.0)
        );
        assert_eq!(
            ts,
            model::T1_CYCLES_PER_STEP_OP * (20.0 + 28.0 + 6.0 + 10.0)
        );
        assert_eq!(transient_ops(&i), 50 + 40 + 15 + 16 + 20);
        assert_eq!(LuTier::default(), LuTier::Auto);
        // short runs never compile, long ones do; no work left: never
        assert!(!decide(&i, 1e3, 1e3).0);
        assert!(decide(&i, 1e9, 1e8).0);
        assert!(!decide(&i, 0.0, 0.0).0);
        // size guard: small programs pass, the dense FSSPEC-1-ordered e1600 program (2.49M
        // pairs, T2 2.5x slower than T1) is not even compiled
        assert!(!too_large(&i));
        let big = lu::ProgramInfo {
            n: 870,
            p: 276,
            nnz: 3700,
            entries: 56_502,
            pairs: 2_490_949,
            pairs_l: 0,
            n_block: 53_900,
            fwd: 27_800,
            bwd: 27_800,
        };
        assert!(too_large(&big));
        // the estimate is a lower bound: 0.51M ops (6-10 MB of code at 12-19 B/op) still
        // compile, the compiled size then decides
        let mid = lu::ProgramInfo {
            pairs: 400_000,
            ..big
        };
        assert!(!too_large(&mid));
    }
}

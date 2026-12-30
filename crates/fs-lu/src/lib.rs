//! Sparse LU for MNA matrices.
//!
//! This file is the interface the core compiles against. Changes to existing items
//! are interface changes; additions are free.
//!
//! Indices here are **0-based over the non-ground unknowns** (IR unknown u >= 1 maps to u - 1).
//! Matrix values live in a dense `values` array in **slot order** chosen by [`Symbolic`]; the
//! assembler writes each matrix entry to `values[symbolic.slot(row, col)]`. The array has
//! [`Symbolic::n_slots`] cells: one per original entry plus one per fill entry of the static
//! program. The LU never reads the fill cells (fill is computed as `0.0 - acc`), so their content
//! does not matter; keeping them makes the static program's value layout equal to `values`.
//!
//! # Structure
//!
//! | module | what |
//! |---|---|
//! | `pattern` | validated CSR/CSC of the original pattern |
//! | `order` | S1 static sequence (matching, constrained minimum degree) and the numeric pivot engine (static check, Markowitz fallback) used at reorder points |
//! | `program` | symbolic factorization of a pivot sequence: entries, pairs, solve lists, L/N split |
//! | `t0` | the reference tier: the spec arithmetic executed literally |
//! | `tape` | the T1 tier: shape-grouped tape, partial refactorization, exact column skipping |
//! | `scalar`, `cplx` | real/complex spec arithmetic ([`Scalar`], [`C64`]); the complex LU of the small-signal analyses ([`ComplexLu`]) |
//! | [`verify`], [`mnagen`], [`matfile`] | brute-force verifier, random MNA matrices, captured-matrix reader (tests, tools) |
//!
//! # Arithmetic
//!
//! For each structural entry (i, j) of the filled pattern in step coordinates: `acc = +0.0`; for k
//! ascending over pairs `L(i,k)·U(k,j)`: `acc = fma(L(i,k), U(k,j), acc)`; then `U(i,j) = A - acc`
//! (i <= j) or `L(i,j) = (A - acc) * rpiv_j` (i > j), `rpiv_j = 1.0 / U(j,j)`; fill has `A = +0.0`.
//! Solve: `y_i = b_i - acc`, `x_i = (y_i - acc) * rpiv_i`, k ascending. Every tier, the reorder
//! engine and the brute-force verifier produce identical bits.
#![allow(unsafe_code)]
// T1 tape kernels; every unsafe block has a SAFETY comment.
// Index loops over parallel arrays are the clearest form for the spec arithmetic.
#![allow(clippy::needless_range_loop, clippy::too_many_arguments)]

use std::sync::{Arc, Mutex, OnceLock};

pub use bnum::BlockStats;
pub use bsym::BlockSize;
pub use cplx::{AC_LANES, AC_TAPE_MIN_POINTS, ComplexLu, G14_AC_LANES, GcSys, MultiRhs, TapeOver};
pub use scalar::{C64, Scalar};
pub use skip::IterSkip;

/// The version of this crate, for keys of stored results.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

mod bkern;
mod bnum;
mod bsym;
mod cplx;
mod cplx_tape;
mod loopk;
pub mod matfile;
pub mod mnagen;
mod nd;
mod numeric;
mod order;
mod pattern;
mod program;
mod scalar;
mod skip;
mod t0;
mod tape;
pub mod verify;

/// Structural pattern of the assembled matrix (no fill), plus the ITER partition.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Pattern {
    /// Matrix dimension (non-ground unknowns).
    pub n: usize,
    /// Structural nonzeros (row, col), any order; duplicates are merged.
    pub entries: Vec<(u32, u32)>,
    /// Row receives an ITER contribution (matrix or RHS) — the N partition.
    /// Precondition for forward-solve reuse: every RHS row with an ITER contribution is marked.
    /// Length `n`, or empty (= all false).
    pub nonlinear_row: Vec<bool>,
    /// Column receives an ITER contribution. Length `n`, or empty (= all false).
    pub nonlinear_col: Vec<bool>,
}

/// Pivoting thresholds (from options/defaults).
#[derive(Clone, Copy, Debug)]
pub struct PivotParams {
    pub pivtol: f64,
    pub pivrel: f64,
}

impl PivotParams {
    /// LTspice help defaults (probe F7 pending): pivtol 1e-13, pivrel 1e-3.
    pub const DEFAULT: PivotParams = PivotParams {
        pivtol: 1e-13,
        pivrel: 1e-3,
    };
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LuError {
    /// Structurally singular: no matching exists.
    StructurallySingular { col: u32 },
    /// Numeric pivot failure at elimination step `step` (column `col`): zero, < pivtol, or
    /// non-finite. The core reorders at the next iteration.
    Pivot { step: u32, col: u32 },
    /// No acceptable pivot left in the Markowitz fallback (`col`: smallest active column).
    Singular { col: u32 },
    /// The pattern is malformed: an index >= n, or a partition vector of the wrong length
    /// (`row`/`col` = the offending entry, or `u32::MAX`). Added.
    InvalidPattern { row: u32, col: u32 },
    /// G14: the program of a pivot sequence exceeds the size budget or the 32-bit
    /// index caps; nothing of it was allocated.
    TooLarge(LuSize),
}

/// Size of a declined LU program (G14): counted after the symbolic factorization, before any
/// per-pair allocation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LuSize {
    pub n: u64,
    /// Factor multiply-adds (fma pairs); a lower bound when `!exact`.
    pub fma: u64,
    /// Entries of L+U (original + fill); a lower bound when `!exact`.
    pub entries: u64,
    /// The multiply-add budget in force (`min(budget, G14_LU_FMA_CAP)`, or the loop tier's
    /// budget when `looped`).
    pub budget: u64,
    /// false: counting stopped early (the multiply-adds counted so far or the fill alone
    /// exceeded the budget, or the entries cap).
    pub exact: bool,
    /// The budget in force is the loop tier's (`fs_luloopfma`): no pair lists, so the
    /// multiply-add index cap does not apply.
    pub looped: bool,
}

impl LuSize {
    /// Estimated memory of the program at its build peak, bytes (`G14_BYTES_PER_FMA` per fma).
    pub fn est_bytes(&self) -> u64 {
        self.fma.saturating_mul(fs_spec::guards::G14_BYTES_PER_FMA)
    }
    /// The size exceeds a hard index cap (not raisable by the budget option).
    pub fn over_cap(&self) -> bool {
        (!self.looped && self.fma > fs_spec::guards::G14_LU_FMA_CAP)
            || self.entries > fs_spec::guards::G14_LU_ENTRIES_CAP
    }
}

impl std::fmt::Display for LuSize {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let ge = if self.exact { "" } else { "at least " };
        let b = self.est_bytes() as f64;
        let mem = if b >= 1e9 {
            format!("{:.1} GB", b / 1e9)
        } else {
            format!("{:.1} MB", b / 1e6)
        };
        write!(
            f,
            "LU factorization too large: {ge}{} multiply-adds ({ge}{} L+U entries, n = {}, \
             ~{mem} to build) exceed ",
            self.fma, self.entries, self.n
        )?;
        if self.over_cap() {
            write!(
                f,
                "the program index limit ({} multiply-adds, {} entries; budget {})",
                fs_spec::guards::G14_LU_FMA_CAP,
                fs_spec::guards::G14_LU_ENTRIES_CAP,
                self.budget
            )
        } else if self.looped {
            write!(
                f,
                "the loop-tier budget of {} multiply-adds (raise with .options fs_luloopfma=<n>, \
                 at most {})",
                self.budget,
                fs_spec::guards::G14_LU_LOOP_FMA_MAX
            )
        } else {
            write!(
                f,
                "the budget of {} multiply-adds (raise with .options fs_lumaxfma=<n>, at most {})",
                self.budget,
                fs_spec::guards::G14_LU_FMA_CAP
            )
        }
    }
}

/// G14 default budget of factor multiply-adds per program (`fs_spec::guards::G14_LU_MAX_FMA`).
pub const DEFAULT_MAX_FMA: u64 = fs_spec::guards::G14_LU_MAX_FMA;

/// Execution tier. All tiers produce identical bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tier {
    /// Literal execution of the spec arithmetic over the symbolic structure.
    Ref,
    /// Compact tape.
    Tape,
}

/// What the last [`Numeric::reorder`] decided.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReorderInfo {
    /// Steps accepted on the static path. `== n` iff the static order passed completely;
    /// otherwise the first failing static step.
    pub static_steps: u32,
    /// Matrix dimension.
    pub n: u32,
    /// L-phase steps of the resulting program.
    pub p: u32,
    /// Entries (original + fill) of the resulting program.
    pub entries: u32,
}

impl ReorderInfo {
    /// The static order passed the numeric check at every step.
    pub fn static_passed(&self) -> bool {
        self.static_steps == self.n
    }
}

/// The first static pivot that failed the numeric check at a reorder point (diagnostics).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StaticFailure {
    pub step: u32,
    /// IR row / column of the static pivot.
    pub row: u32,
    pub col: u32,
    /// `a - acc` of the pivot and the column maximum it was tested against.
    pub value: f64,
    pub cmax: f64,
    /// Active structural entries of the pivot row / column at that step.
    pub row_count: u32,
    pub col_count: u32,
}

/// Diagnostic probe of the static order on one matrix (not a spec path): how many static
/// pivots fail only the relative test if the static order is kept through them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StaticProbe {
    /// Steps accepted by the spec rule (first failure, or n).
    pub static_steps: u32,
    /// Static pivots failing the relative test while the static order is kept.
    pub relative_fails: u32,
    /// The first failure.
    pub first: Option<StaticFailure>,
    /// Steps until the absolute test (or a forced Markowitz step) stopped the probe.
    pub probe_steps: u32,
}

impl Symbolic {
    /// Diagnostic: run the static check on `values` (slot order), see [`StaticProbe`].
    pub fn probe_static(&self, values: &[f64], prm: PivotParams) -> Result<StaticProbe, LuError> {
        self.probe_static_with(values, prm, false)
    }
    /// [`Symbolic::probe_static`]; `singleton_exempt`: diagnostic variant of the static test that
    /// accepts singleton-row pivots without the relative test.
    pub fn probe_static_with(
        &self,
        values: &[f64],
        prm: PivotParams,
        singleton_exempt: bool,
    ) -> Result<StaticProbe, LuError> {
        let si = &self.inner;
        let a_of = |pidx: u32| values[si.slot_of_pidx[pidx as usize] as usize];
        let o0 = order::EngineOpts {
            singleton_exempt,
            ..Default::default()
        };
        let spec = order::order_numeric(&si.csr, &si.nlrow, &si.nlcol, &si.st, &a_of, prm, o0)?;
        let eo = order::EngineOpts {
            probe: true,
            singleton_exempt,
            ..Default::default()
        };
        let pr = order::order_numeric(&si.csr, &si.nlrow, &si.nlcol, &si.st, &a_of, prm, eo)?;
        Ok(StaticProbe {
            static_steps: spec.static_steps as u32,
            relative_fails: pr.probe_fails,
            first: spec.fail,
            probe_steps: pr.static_steps as u32,
        })
    }
}

/// Result of [`Symbolic::probe_markowitz`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MarkowitzProbe {
    pub static_steps: u32,
    pub p: u32,
    /// Entries of L + U.
    pub entries: u32,
}

impl Symbolic {
    /// Diagnostic: the ordering engine with rule variants (not FSSPEC-1 unless both flags are
    /// false): `from_step` forces the Markowitz search from that step, `singleton_exempt`
    /// accepts singleton-row pivots without the relative test, `no_diag_pref` drops the
    /// diagonal preference.
    pub fn probe_markowitz(
        &self,
        values: &[f64],
        prm: PivotParams,
        from_step: Option<u32>,
        singleton_exempt: bool,
        no_diag_pref: bool,
    ) -> Result<MarkowitzProbe, LuError> {
        let si = &self.inner;
        let a_of = |pidx: u32| values[si.slot_of_pidx[pidx as usize] as usize];
        let o = order::EngineOpts {
            force_fail: from_step,
            singleton_exempt,
            no_diag_pref,
            ..Default::default()
        };
        let r = order::order_numeric(&si.csr, &si.nlrow, &si.nlcol, &si.st, &a_of, prm, o)?;
        Ok(MarkowitzProbe {
            static_steps: r.static_steps as u32,
            p: r.p as u32,
            entries: r.nent as u32,
        })
    }
}

/// Result of [`Symbolic::probe_order`] (diagnostics, benchmarks).
#[derive(Clone, Debug, PartialEq)]
pub struct OrderProbe {
    /// Pivot `(row, col)` per step (IR).
    pub seq: Vec<(u32, u32)>,
    pub p: u32,
    pub static_steps: u32,
    /// Pivot values `u` (bits).
    pub piv_u: Vec<u64>,
    pub entries: u32,
    pub fail: Option<StaticFailure>,
}

impl Symbolic {
    /// Diagnostic: the numeric ordering engine alone (no program build, no factorization) from
    /// the static order with `rules`; `reference` selects the reference engine (full scans)
    /// instead of the fast one. Both must return identical results.
    #[doc(hidden)]
    pub fn probe_order(
        &self,
        values: &[f64],
        prm: PivotParams,
        rules: OrderRules,
        reference: bool,
    ) -> Result<OrderProbe, LuError> {
        let si = &self.inner;
        let a_of = |pidx: u32| values[si.slot_of_pidx[pidx as usize] as usize];
        let o = order::EngineOpts {
            singleton_exempt: rules.singleton_exempt,
            no_diag_pref: !rules.diag_pref,
            reference,
            ..Default::default()
        };
        let r = order::order_numeric(&si.csr, &si.nlrow, &si.nlcol, &si.st, &a_of, prm, o)?;
        Ok(OrderProbe {
            seq: r
                .piv_row
                .iter()
                .copied()
                .zip(r.piv_col.iter().copied())
                .collect(),
            p: r.p as u32,
            static_steps: r.static_steps as u32,
            piv_u: r.piv_u.iter().map(|x| x.to_bits()).collect(),
            entries: r.nent as u32,
            fail: r.fail,
        })
    }
}

/// Pivot-selection rules at reorder points. [`OrderRules::FSSPEC1`] is the spec rule as written
/// (the default); [`OrderRules::PROPOSED`] is the proposed from the pass-rate study.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OrderRules {
    /// Markowitz: diagonal candidates win over every off-diagonal one. Measured:
    /// fill explodes when diagonals are structurally present but poor (a benchmark matrix: 104k
    /// entries vs 7.1k without the preference).
    pub diag_pref: bool,
    /// A pivot whose active row is a singleton passes the relative test (only the absolute one
    /// applies): eliminating it updates no other row's U part, so there is no element growth.
    /// Removes the spurious `Singular` results on gmin-only (gate-like) nodes.
    pub singleton_exempt: bool,
}

impl OrderRules {
    pub const FSSPEC1: OrderRules = OrderRules {
        diag_pref: true,
        singleton_exempt: false,
    };
    pub const PROPOSED: OrderRules = OrderRules {
        diag_pref: false,
        singleton_exempt: true,
    };
}

/// FSSPEC-1 uses [`OrderRules::PROPOSED`]: the draft rules
/// ([`OrderRules::FSSPEC1`], diagonal preference, no singleton exemption) exploded fill (104k
/// entries on a benchmark matrix) and returned spurious `Singular` on gmin-only nodes.
impl Default for OrderRules {
    fn default() -> Self {
        OrderRules::PROPOSED
    }
}

/// How long the L phase of the ordering lasts, in S1 and at reorder points. Part of
/// the spec: [`LPhase::for_spec`] gives the rule of a spec version.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LPhase {
    /// FSSPEC-1: all L units before any N unit (S1); at a reorder point the Markowitz search
    /// stays in L x L as long as an acceptable L x L candidate exists.
    All,
    /// FSSPEC-2: the L phase also ends at the first step whose best L candidate costs more than
    /// `cap`: in S1 the minimum-degree L unit has degree `d` with `d * d > cap`; at a reorder point
    /// the best L x L Markowitz candidate has product `(r - 1)(c - 1) > cap`. Afterwards L and N
    /// candidates compete alike. Every L-phase elimination therefore creates at most `cap` fill
    /// entries: deferring the N units cannot make the N block dense, as FSSPEC-1's rule does on
    /// large circuits (supply-tree L units between the stages).
    /// `p` (the steps whose factor values are step constants) is the leading run of steps whose
    /// pivot row and column are both L, which may extend past the phase.
    Capped(u32),
}

impl LPhase {
    /// FSSPEC-2's cap: an L-phase pivot creates at most 16 fill entries (S1: degree <= 4).
    /// Measured over 0/4/16/64: the lowest per-iteration LU time, fill within +3 %
    /// of the unconstrained order.
    pub const FSSPEC2_CAP: u32 = 16;

    /// The rule of a spec version.
    pub fn for_spec(v: fs_spec::SpecVersion) -> LPhase {
        match v {
            fs_spec::SpecVersion::Fs1 => LPhase::All,
            fs_spec::SpecVersion::Fs2 => LPhase::Capped(LPhase::FSSPEC2_CAP),
        }
    }

    pub(crate) fn cap(self) -> Option<u64> {
        match self {
            LPhase::All => None,
            LPhase::Capped(k) => Some(k as u64),
        }
    }
}

/// The S1 ordering rule. An analysis option, not part of a spec version: the
/// default [`S1Order::MinDegree`] is the rule of every spec; [`S1Order::Hybrid`] is opt-in
/// (`.options fs_luhybrid=<k>`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum S1Order {
    /// Matching + minimum degree on the symmetrized unit graph (module `order`).
    #[default]
    MinDegree,
    /// Structural Markowitz on L x L pivots while the cheapest costs `(r - 1)(c - 1) <= k`, then
    /// matching + minimum degree on the remainder with an AMD remainder once a capped L phase
    /// ends. Valid for `1 <= k <= HYBRID_MAX_K`.
    Hybrid(u32),
}

impl S1Order {
    /// Largest accepted `k` of [`S1Order::Hybrid`]: the FSSPEC-2 L-phase cap, so a phase-1
    /// pivot never creates more fill than an L-phase pivot may.
    pub const HYBRID_MAX_K: u32 = LPhase::FSSPEC2_CAP;
}

/// Options of [`Numeric::reorder_with`] (test hooks).
#[derive(Clone, Copy, Debug, Default)]
pub struct ReorderOptions {
    /// Treat the static pivot of this step as failing (forces the Markowitz fallback from there).
    pub force_fail_at: Option<u32>,
    /// Check the current program's order first instead of the S1 static order (order reuse).
    pub reuse_current: bool,
    /// Pivot-selection rules.
    pub rules: OrderRules,
    /// Singular recovery (FSSPEC-2): the Markowitz
    /// search runs from step 0 (no static or current sequence) with the normal structural counts
    /// and the tier's engine; only if that finds no pivot, once more with counts of the active
    /// entries that are not exactly zero (again the tier's engine; the same pivots). The engine
    /// uses it, with `pivtol = 0`, only after a reorder returned `Singular`.
    pub recovery: bool,
}

/// Counters of a [`Numeric`] (exact skipping and fallbacks; diagnostics only).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LuStats {
    pub reorders: u64,
    pub fallbacks: u64,
    pub factor_step: u64,
    pub factor_iter: u64,
    /// N columns recomputed / skipped by `factor_iter` (T1 skips; attached kernels compute
    /// every column).
    pub cols_computed: u64,
    pub cols_skipped: u64,
    /// Largest program installed so far: L+U entries and factor multiply-add pairs (a reorder
    /// can install a program much larger than the static one; the CLI's `--jobs` memory
    /// estimate learns from it).
    pub peak_entries: u64,
    pub peak_pairs: u64,
    /// Branch pivot rule: branch columns whose matched row the value-aware
    /// static sequence moved (0: the structural sequence stayed).
    pub branch_moved: u64,
    /// Detector: most pivots on avoided branch rows (`order::branch_risk`) in any
    /// installed order.
    pub branch_risk: u64,
}

/// Static structure of the program (sizes, op counts) for reports and cost models.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProgramInfo {
    pub n: u32,
    /// Step-constant steps: the L phase (FSSPEC-1), the leading run of L x L
    /// pivots (FSSPEC-2).
    pub p: u32,
    /// Original entries.
    pub nnz: u32,
    /// Entries of L+U (original + fill).
    pub entries: u32,
    /// Factor multiply-adds (fma pairs; total, with k < p). A loop program (no pair lists)
    /// reports its layout count here too, so the value is the same for both program kinds.
    pub pairs: u64,
    /// Multiply-adds of the step-constant L phase (k < p); 0 for loop programs (not split).
    pub pairs_l: u64,
    /// Entries of the N block (both steps >= p).
    pub n_block: u32,
    /// Forward / backward solve fma.
    pub fwd: u32,
    pub bwd: u32,
}

/// S1 result: static order, fill pattern, slot map, L/N split. Built from structure only.
#[derive(Clone, Debug)]
pub struct Symbolic {
    inner: Arc<symbolic::SymInner>,
}

mod symbolic {
    use super::*;

    #[derive(Debug)]
    pub(crate) struct SymInner {
        pub csr: pattern::Csr,
        pub nlrow: Vec<bool>,
        pub nlcol: Vec<bool>,
        /// Static sequence (matching + constrained minimum degree).
        pub st: order::StaticSeq,
        /// Program of the static sequence (its entry index is the value slot) and its T1 tape,
        /// built on first use (a reorder that leaves the static order at once never
        /// needs them) and shared by every Sim of this result.
        pub s1: OnceLock<(Arc<program::Program>, Arc<tape::Tape>)>,
        /// Reorder program memo (off until [`Symbolic::enable_memo`]).
        pub memo: Mutex<ProgMemo>,
        /// Number of value slots: the static program's entry count.
        pub nent: usize,
        /// The static program's factor multiply-add pairs (from the layout, no build).
        pub pairs: u64,
        /// Slot of pattern entry `pidx` (CSR order).
        pub slot_of_pidx: Vec<u32>,
        /// G14 budget of every program built from this result (reorders included).
        pub max_fma: u64,
        /// Loop tier budget of every program built from this result (0 = no loop tier).
        pub loop_fma: u64,
        /// `st` is the MinDegree S1 rule's (matching + minimum degree): the branch pivot rule
        /// may replace it per [`crate::Numeric`] (`order::branch_sequence`).
        pub md: bool,
    }

    impl SymInner {
        /// Assemble the result; the static order's G14 check and slots run here.
        pub fn new(
            csr: pattern::Csr,
            nlrow: Vec<bool>,
            nlcol: Vec<bool>,
            st: order::StaticSeq,
            max_fma: u64,
            loop_fma: u64,
        ) -> Result<SymInner, LuError> {
            let b = program::Budget::new(max_fma, loop_fma);
            let (nent, slot_of_pidx, pairs) =
                program::Program::slots(&csr, &st.piv_row, &st.piv_col, st.p, b)?;
            Ok(SymInner {
                csr,
                nlrow,
                nlcol,
                st,
                s1: OnceLock::new(),
                memo: Mutex::new(ProgMemo::default()),
                nent,
                pairs,
                slot_of_pidx,
                max_fma,
                loop_fma,
                md: false,
            })
        }

        /// The G14 budgets of programs built from this result.
        pub fn budget(&self) -> program::Budget {
            program::Budget::new(self.max_fma, self.loop_fma)
        }

        /// The program of the pivot sequence `(piv_row, piv_col, p)` under the budget `b`
        /// `Program::build` on this result's pattern, or the memo's copy when the
        /// memo is on and holds one for the same sequence and budget. `Program::build` is a pure
        /// function of exactly these inputs (the pattern and slots are this result's), so a hit
        /// is the value a rebuild returns; verify mode rebuilds and asserts it.
        pub fn program(
            &self,
            piv_row: &[u32],
            piv_col: &[u32],
            p: usize,
            b: program::Budget,
        ) -> Result<Arc<program::Program>, LuError> {
            let build = || {
                program::Program::build(
                    &self.csr,
                    &self.nlrow,
                    &self.nlcol,
                    piv_row,
                    piv_col,
                    p,
                    Some(&self.slot_of_pidx),
                    b,
                )
                .map(|(prog, _)| Arc::new(prog))
            };
            let (hit, verify) = {
                let mut m = self.memo.lock().unwrap_or_else(|e| e.into_inner());
                if m.cap == 0 {
                    drop(m);
                    return build();
                }
                let k = m.ents.iter().position(|e| {
                    e.budget == b
                        && e.prog.p == p
                        && e.prog.piv_row == piv_row
                        && e.prog.piv_col == piv_col
                });
                let hit = k.map(|k| {
                    // most recently used last (eviction takes the front)
                    let e = m.ents.remove(k);
                    let prog = e.prog.clone();
                    m.ents.push(e);
                    m.hits += 1;
                    prog
                });
                (hit, m.verify)
            };
            if let Some(prog) = hit {
                if verify {
                    let fresh = build()?;
                    assert!(*fresh == *prog, "fs-lu stepcache: memo program != rebuild");
                }
                return Ok(prog);
            }
            let prog = build()?;
            let mut m = self.memo.lock().unwrap_or_else(|e| e.into_inner());
            m.misses += 1;
            if m.ents.len() >= m.cap {
                m.ents.remove(0);
            }
            m.ents.push(MemoEnt {
                budget: b,
                prog: prog.clone(),
                tape: None,
                ctape: None,
            });
            Ok(prog)
        }

        /// The T1 tape of `prog` (a program from [`SymInner::program`]): the memo's copy when
        /// its entry holds one, else `Tape::of` (then stored in the entry of `prog`, if any).
        pub fn tape(&self, prog: &Arc<program::Program>) -> Arc<tape::Tape> {
            self.side(
                prog,
                |e| &mut e.tape,
                || Arc::new(tape::Tape::of(prog)),
                |a, b| format!("{a:?}") == format!("{b:?}"),
            )
        }

        /// The complex tape of `prog` for `n_slots` value slots (see [`SymInner::tape`]).
        pub fn ctape(&self, prog: &Arc<program::Program>, n_slots: usize) -> Arc<cplx_tape::CTape> {
            self.side(
                prog,
                |e| &mut e.ctape,
                || Arc::new(cplx_tape::CTape::build(prog, n_slots)),
                |a, b| format!("{a:?}") == format!("{b:?}"),
            )
        }

        fn side<T>(
            &self,
            prog: &Arc<program::Program>,
            slot: impl Fn(&mut MemoEnt) -> &mut Option<Arc<T>>,
            build: impl FnOnce() -> Arc<T>,
            same: impl Fn(&T, &T) -> bool,
        ) -> Arc<T> {
            let (hit, verify) = {
                let mut m = self.memo.lock().unwrap_or_else(|e| e.into_inner());
                if m.cap == 0 {
                    drop(m);
                    return build();
                }
                let verify = m.verify;
                let hit = m
                    .ents
                    .iter_mut()
                    .find(|e| Arc::ptr_eq(&e.prog, prog))
                    .and_then(|e| slot(e).clone());
                (hit, verify)
            };
            if let Some(t) = hit {
                if verify {
                    assert!(same(&build(), &t), "fs-lu stepcache: memo tape != rebuild");
                }
                return t;
            }
            let t = build();
            let mut m = self.memo.lock().unwrap_or_else(|e| e.into_inner());
            let k = m.ents.iter().position(|e| Arc::ptr_eq(&e.prog, prog));
            let k = match k {
                Some(k) => Some(k),
                // the static program (complex LU): an entry of its own, with its T1 tape
                None => match self.s1.get() {
                    Some((p1, t1)) if Arc::ptr_eq(p1, prog) => {
                        if m.ents.len() >= m.cap {
                            m.ents.remove(0);
                        }
                        m.ents.push(MemoEnt {
                            budget: self.budget(),
                            prog: p1.clone(),
                            tape: Some(t1.clone()),
                            ctape: None,
                        });
                        Some(m.ents.len() - 1)
                    }
                    _ => None,
                },
            };
            if let Some(k) = k {
                *slot(&mut m.ents[k]) = Some(t.clone());
            }
            t
        }

        /// The static program and its tape (built on the first call).
        pub fn s1(&self) -> &(Arc<program::Program>, Arc<tape::Tape>) {
            self.s1.get_or_init(|| {
                let (prog, _) = program::Program::build(
                    &self.csr,
                    &self.nlrow,
                    &self.nlcol,
                    &self.st.piv_row,
                    &self.st.piv_col,
                    self.st.p,
                    Some(&self.slot_of_pidx),
                    self.budget(),
                )
                .expect("fs-lu: the static program passed G14 in Program::slots");
                debug_assert_eq!(prog.nent, self.nent);
                let tape = Arc::new(tape::Tape::of(&prog));
                (Arc::new(prog), tape)
            })
        }
    }
}

/// Reorder program memo of one [`Symbolic`]: the last `cap` programs built by
/// reorders of the [`Numeric`]s and complex LUs that share the result (the `.step` points of a
/// run), with their tapes. Off (`cap = 0`) unless [`Symbolic::enable_memo`] turned it on.
#[derive(Debug, Default)]
pub(crate) struct ProgMemo {
    pub cap: usize,
    /// Rebuild on every hit and assert equality (`FS_STEPCACHE_VERIFY`).
    pub verify: bool,
    pub ents: Vec<MemoEnt>,
    pub hits: u64,
    pub misses: u64,
}

#[derive(Debug)]
pub(crate) struct MemoEnt {
    pub budget: program::Budget,
    pub prog: Arc<program::Program>,
    pub tape: Option<Arc<tape::Tape>>,
    pub ctape: Option<Arc<cplx_tape::CTape>>,
}

/// Counters of the reorder program memo ([`Symbolic::memo_stats`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemoStats {
    pub hits: u64,
    pub misses: u64,
}

impl Symbolic {
    /// Turn on the reorder program memo with room for `cap` programs (LRU), for a
    /// result shared by several simulations of one structure (`.step` points). `verify`: every
    /// hit is rebuilt and compared (a mismatch panics). Results are bitwise unchanged: a hit
    /// returns the program a rebuild would.
    pub fn enable_memo(&self, cap: usize, verify: bool) {
        let mut m = self.inner.memo.lock().unwrap_or_else(|e| e.into_inner());
        m.cap = m.cap.max(cap);
        m.verify |= verify;
    }
    /// Whether the reorder programs are kept ([`Symbolic::enable_memo`]).
    pub fn memo_on(&self) -> bool {
        self.inner
            .memo
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .cap
            > 0
    }
    /// Hits and misses of the reorder program memo.
    pub fn memo_stats(&self) -> MemoStats {
        let m = self.inner.memo.lock().unwrap_or_else(|e| e.into_inner());
        MemoStats {
            hits: m.hits,
            misses: m.misses,
        }
    }
    /// Same analysis (verify: a cached result against a fresh analysis of the same
    /// pattern and options): every field the analysis computed compares equal.
    pub fn same_analysis(&self, o: &Symbolic) -> bool {
        let (a, b) = (&*self.inner, &*o.inner);
        format!("{:?}{:?}{:?}{:?}", a.csr, a.nlrow, a.nlcol, a.st)
            == format!("{:?}{:?}{:?}{:?}", b.csr, b.nlrow, b.nlcol, b.st)
            && (a.nent, a.pairs, &a.slot_of_pidx, a.max_fma, a.loop_fma)
                == (b.nent, b.pairs, &b.slot_of_pidx, b.max_fma, b.loop_fma)
    }
}

impl Symbolic {
    /// Analyze a pattern with the FSSPEC-1 ordering ([`LPhase::All`]): matching, static
    /// minimum-degree order with every L unit before any N unit, fill.
    pub fn analyze(p: &Pattern) -> Result<Symbolic, LuError> {
        Self::analyze_rule(p, LPhase::All)
    }
    /// Analyze a pattern with the ordering rule `lphase` ([`LPhase::for_spec`]). The
    /// rule also governs every reorder of a [`Numeric`] built from this result.
    pub fn analyze_rule(p: &Pattern, lphase: LPhase) -> Result<Symbolic, LuError> {
        Self::analyze_limited(p, lphase, DEFAULT_MAX_FMA)
    }
    /// [`Symbolic::analyze_rule`] with the G14 budget `max_fma` (factor multiply-adds per
    /// program; capped at `G14_LU_FMA_CAP`). The budget also governs every reorder of a
    /// [`Numeric`] or complex LU built from this result: a program above it is never allocated
    /// and the call returns [`LuError::TooLarge`].
    pub fn analyze_limited(p: &Pattern, lphase: LPhase, max_fma: u64) -> Result<Symbolic, LuError> {
        Self::analyze_s1(p, lphase, max_fma, S1Order::MinDegree)
    }
    /// [`Symbolic::analyze_limited`] with the S1 ordering rule `s1`. A [`S1Order::Hybrid`] `k`
    /// outside `1..=S1Order::HYBRID_MAX_K` is [`LuError::InvalidPattern`] `(u32::MAX, u32::MAX)`.
    pub fn analyze_s1(
        p: &Pattern,
        lphase: LPhase,
        max_fma: u64,
        s1: S1Order,
    ) -> Result<Symbolic, LuError> {
        Self::analyze_s1_loop(p, lphase, max_fma, s1, 0)
    }
    /// [`Symbolic::analyze_s1`] with the loop tier: a program over the pair
    /// budget `max_fma` but within `loop_fma` multiply-adds (and the entries cap) is built as a
    /// loop program (memory O(L+U entries), the same pivots and spec arithmetic, executed by the
    /// left-looking column kernel in every tier) instead of declining. `loop_fma = 0`: no loop
    /// tier ([`Symbolic::analyze_s1`]). The complex LU never takes a loop program (its
    /// construction returns [`LuError::TooLarge`]); callers with AC/noise analyses pass 0.
    pub fn analyze_s1_loop(
        p: &Pattern,
        lphase: LPhase,
        max_fma: u64,
        s1: S1Order,
        loop_fma: u64,
    ) -> Result<Symbolic, LuError> {
        if let S1Order::Hybrid(k) = s1 {
            if !(1..=S1Order::HYBRID_MAX_K).contains(&k) {
                return Err(LuError::InvalidPattern {
                    row: u32::MAX,
                    col: u32::MAX,
                });
            }
        }
        let csr = pattern::Csr::build(p)?;
        let nlrow = pattern::partition(&p.nonlinear_row, p.n)?;
        let nlcol = pattern::partition(&p.nonlinear_col, p.n)?;
        // G14: the ordering stops once its lower bound of the multiply-adds exceeds the budget
        // the layout applies below (decision-identical)
        let b = program::Budget::new(max_fma, loop_fma);
        let st = order::static_sequence(&csr, &nlrow, &nlcol, lphase, s1, Some(b.total()))
            .map_err(|e| match e {
                LuError::TooLarge(sz) => LuError::TooLarge(LuSize {
                    looped: b.loop_binds(),
                    ..sz
                }),
                e => e,
            })?;
        let mut si = symbolic::SymInner::new(csr, nlrow, nlcol, st, max_fma, loop_fma)?;
        si.md = matches!(s1, S1Order::MinDegree);
        Ok(Symbolic {
            inner: Arc::new(si),
        })
    }
    /// Analyze with a given pivot sequence `(row, col)` per step (IR) and `p` L-phase steps
    /// instead of the static ordering (benchmarks against other orders, tests). The sequence must
    /// be a permutation whose pivots are structural in the filled pattern.
    #[doc(hidden)]
    pub fn analyze_with_sequence(
        p: &Pattern,
        seq: &[(u32, u32)],
        p_l: usize,
    ) -> Result<Symbolic, LuError> {
        let csr = pattern::Csr::build(p)?;
        let n = p.n;
        let nlrow = pattern::partition(&p.nonlinear_row, n)?;
        let nlcol = pattern::partition(&p.nonlinear_col, n)?;
        let bad = LuError::InvalidPattern {
            row: u32::MAX,
            col: u32::MAX,
        };
        if seq.len() != n || p_l > n {
            return Err(bad);
        }
        let (mut rs, mut cs) = (vec![false; n], vec![false; n]);
        for &(r, c) in seq {
            if r as usize >= n || c as usize >= n || rs[r as usize] || cs[c as usize] {
                return Err(bad);
            }
            rs[r as usize] = true;
            cs[c as usize] = true;
        }
        let st = order::StaticSeq {
            piv_row: seq.iter().map(|x| x.0).collect(),
            piv_col: seq.iter().map(|x| x.1).collect(),
            p: p_l,
            lphase: LPhase::All,
        };
        Ok(Symbolic {
            inner: Arc::new(symbolic::SymInner::new(
                csr,
                nlrow,
                nlcol,
                st,
                DEFAULT_MAX_FMA,
                0,
            )?),
        })
    }
    /// Number of value slots (original entries + fill of the static program).
    pub fn n_slots(&self) -> usize {
        self.inner.nent
    }
    /// Slot of an original structural entry; `None` if (row, col) is not in the pattern.
    pub fn slot(&self, row: u32, col: u32) -> Option<u32> {
        let pidx = self.inner.csr.find(row, col)?;
        Some(self.inner.slot_of_pidx[pidx as usize])
    }
    /// Hash of pattern + pivot sequence + partition (T2 cache key component).
    pub fn program_hash(&self) -> u64 {
        self.inner.s1().0.hash
    }
    /// Matrix dimension.
    pub fn n(&self) -> usize {
        self.inner.csr.n
    }
    /// Static pivot sequence `(row, col)` per step (IR, 0-based) and the number of L-phase steps.
    pub fn static_sequence(&self) -> (Vec<(u32, u32)>, u32) {
        let st = &self.inner.st;
        (
            st.piv_row
                .iter()
                .copied()
                .zip(st.piv_col.iter().copied())
                .collect(),
            st.p as u32,
        )
    }
    /// Sizes and op counts of the static program (builds it if it is not built yet).
    pub fn info(&self) -> ProgramInfo {
        self.inner.s1().0.info()
    }
    /// L+U entries and factor multiply-add pairs of the static program, without building it
    /// (the symbolic layout's counts; equal to `info().entries` / `info().pairs`).
    pub fn static_counts(&self) -> (u64, u64) {
        (self.inner.nent as u64, self.inner.pairs)
    }
    /// The static program is a loop program: its multiply-adds exceed the pair budget
    /// (`min(max_fma, G14_LU_FMA_CAP)`), decided from the layout's count without building it
    /// (equal to `program_looped()` of a `Numeric` on the static order).
    pub fn static_looped(&self) -> bool {
        self.inner.pairs > self.inner.budget().pair
    }
}

/// Numeric factorization state for one Sim. Holds LU values, `acc_L` prefixes, the forward
/// prefix of L rows, and skip state. `factor*`/`solve*` never allocate; `reorder` allocates
/// (S6 event: pivot engine, and a new program when the static order fails).
pub struct Numeric {
    pub(crate) n: numeric::NumericInner,
}

impl Numeric {
    pub fn new(s: &Symbolic, tier: Tier) -> Numeric {
        Numeric {
            n: numeric::NumericInner::new(s.clone(), tier),
        }
    }
    /// At a reorder point: numeric check of the static order; on the first failing pivot switch
    /// to the deterministic Markowitz fallback for the remaining steps and refreeze the program.
    /// `values` holds the full matrix A. On success the matrix is also factored (as by
    /// [`Numeric::factor`]), so the core may solve directly.
    pub fn reorder(&mut self, values: &[f64], p: PivotParams) -> Result<(), LuError> {
        self.n.reorder(values, p, ReorderOptions::default())
    }
    /// [`Numeric::reorder`] with test hooks.
    pub fn reorder_with(
        &mut self,
        values: &[f64],
        p: PivotParams,
        o: ReorderOptions,
    ) -> Result<(), LuError> {
        self.n.reorder(values, p, o)
    }
    /// Once per step (S3): factor the L block and the `acc_L` prefixes from `values`
    /// (which hold `A_step` at this point). See [`Numeric::solve_step`] for the forward reuse.
    pub fn factor_step(&mut self, values: &[f64], p: PivotParams) -> Result<(), LuError> {
        self.n.factor_step(values, p)
    }
    /// Multi-entry step-factor cache: keep up to `k` step factorizations keyed by
    /// their exact input bits (<= 1: the one-entry reuse). Cost only, never a result.
    pub fn set_step_cache(&mut self, k: usize) {
        self.n.set_step_cache(k)
    }
    /// Step factorizations reused so far (one-entry reuse and cache hits).
    pub fn step_hits(&self) -> u64 {
        self.n.step_hits
    }
    /// Of `step_hits`, the multi-entry cache hits that restored another entry.
    pub fn step_cache_hits(&self) -> u64 {
        self.n.step_cache_hits
    }
    /// Puts the counters back (`stats`, `step_hits`, `step_cache_hits`; the OP last resort's
    /// fallback). The factorization itself is not touched.
    pub fn set_counters(&mut self, s: LuStats, step_hits: u64, step_cache_hits: u64) {
        self.n.stats = s;
        self.n.step_hits = step_hits;
        self.n.step_cache_hits = step_cache_hits;
    }
    /// Once per Newton iteration (S4): factor the N block from `values` (full matrix A),
    /// skipping unchanged columns exactly. Without a valid `factor_step` for the current program
    /// this is a full factorization. Precondition (checked by check mode, not here): entries
    /// outside the N block equal those given to the last `factor_step`.
    pub fn factor_iter(&mut self, values: &[f64], p: PivotParams) -> Result<(), LuError> {
        self.n.factor_iter(values, p)
    }
    /// Full factorization with the current order (no reorder). Equals `factor_step` followed by
    /// `factor_iter` on the same values, bitwise.
    pub fn factor(&mut self, values: &[f64], p: PivotParams) -> Result<(), LuError> {
        self.n.factor(values, p)
    }
    /// Solve in place: `b` (length n, unknown order) becomes x. Without a valid factorization
    /// `b` is filled with NaN (the core's G1 guard fires).
    pub fn solve(&mut self, b: &mut [f64]) {
        self.n.solve(b)
    }
    /// [`Numeric::solve`] with caller scratch `y`, `x` (length n + 1 each): bitwise the same
    /// result, and the forward-reuse state of [`Numeric::solve_step`] stays untouched.
    pub fn solve_scratch(&self, b: &mut [f64], y: &mut [f64], x: &mut [f64]) {
        self.n.solve_scratch(b, y, x)
    }
    /// Transposed solve `A^T z = c` with the current factors: `c` (unknown order) becomes z (row
    /// order); caller scratch `y`, `x` (length >= n). One scalar routine for every tier (it reads
    /// only the factors, bitwise equal in every tier); the forward-reuse state stays untouched.
    /// Without a valid factorization `c` is filled with NaN.
    pub fn solve_transposed_scratch(&self, c: &mut [f64], y: &mut [f64], x: &mut [f64]) {
        self.n.solve_transposed_scratch(c, y, x)
    }
    /// Forward-solve reuse, part 1 (once per step, after `factor_step`): the forward solve of the
    /// L-phase rows and the L prefix of the N rows from the step RHS. Precondition: rows with an
    /// ITER RHS contribution are in `nonlinear_row`.
    pub fn solve_step(&mut self, b_step: &[f64]) {
        self.n.solve_step(b_step)
    }
    /// Forward-solve reuse, part 2 (per iteration, after `factor_iter`): continues the forward
    /// solve of the N rows from the stored prefix, then the full backward solve. Equals
    /// [`Numeric::solve`] bitwise when the L-phase rows of `b` equal the step RHS. Without a
    /// valid `solve_step` for the current factorization this is a full solve.
    pub fn solve_iter(&mut self, b: &mut [f64]) {
        self.n.solve_iter(b)
    }
    /// What the last reorder decided.
    pub fn last_reorder(&self) -> ReorderInfo {
        self.n.last
    }
    /// The first failing static pivot of the last reorder, if any.
    pub fn last_static_failure(&self) -> Option<StaticFailure> {
        self.n.last_fail
    }
    /// Counters.
    pub fn stats(&self) -> LuStats {
        self.n.stats
    }
    /// Sizes and op counts of the current program.
    pub fn info(&self) -> ProgramInfo {
        self.n.program().info()
    }
    /// Current pivot sequence `(row, col)` per step (IR, 0-based) and L-phase steps.
    pub fn pivot_sequence(&self) -> (Vec<(u32, u32)>, u32) {
        let pr = self.n.program();
        (
            pr.piv_row
                .iter()
                .copied()
                .zip(pr.piv_col.iter().copied())
                .collect(),
            pr.p as u32,
        )
    }
    /// Hash of the current program (pattern + pivot sequence + partition).
    pub fn program_hash(&self) -> u64 {
        self.n.program().hash
    }
    /// The current program is a loop program (over the pair budget): no T2 kernels attach
    /// and nothing should be compiled for it.
    pub fn program_looped(&self) -> bool {
        self.n.program().looped
    }
    /// Factor values in step coordinates for tests: `(i, j, value)` per entry of L+U; the
    /// diagonal holds `rpiv`.
    #[doc(hidden)]
    /// G17 pivot-move indicator: the reciprocal pivots of the current factors.
    pub fn rpivots(&self, out: &mut Vec<f64>) {
        self.n.rpivots(out)
    }
    /// G17 pivot-move indicator: see [`Numeric::pivots_moved`].
    pub fn pivots_moved(&self, base: &[f64], t: f64) -> bool {
        self.n.pivots_moved(base, t)
    }
    pub fn factor_entries(&self) -> Vec<(u32, u32, f64)> {
        self.n.factor_entries()
    }
    /// The values of [`Numeric::factor_entries`], in its order.
    pub fn factor_values(&self) -> &[f64] {
        self.n.factor_values()
    }
    /// Enable NEON 2-lane pairing in the T1 tape (aarch64; exact, measured neutral; tests).
    #[doc(hidden)]
    pub fn set_tape_neon(&mut self, on: bool) {
        self.n.neon = on;
        self.n.apply_neon();
    }
    /// T1 tape statistics (runs, records) for reports.
    #[doc(hidden)]
    pub fn tape_info(&self) -> String {
        self.n.tape.describe()
    }
}

/// The frozen elimination program, exported for code generators (T2, `fs-jit`). Added.
///
/// Step coordinates and layout as in the crate docs: entry `e` (0..nent) is L+U entry
/// (`ent_row[e]`, `ent_col[e]`) in step coordinates; its value lives in `lu[e]` (the diagonal
/// holds `rpiv`). Region S = entries `0..nb_start` (step data), region N = `nb_start..nent`
/// (the N block, per-iteration data). `ent_src[e]` is the `values` slot of an original entry or
/// [`ProgramExport::NONE`] for fill. Pairs of entry e are `pl[q]`, `pu[q]` (entries of L(i,k) and
/// U(k,j), k ascending) for `q in pair_beg[e]..pair_beg[e+1]`; the first `nlpair[e]` have k < p.
/// Forward solve: row s has L(s,k) entries `lrow_e` / `lrow_k` (k ascending), the first
/// `lrow_nl[s]` with k < p; backward solve: row s has U(s,t) entries `urow_e` / `urow_t`.
///
/// Buffer contract shared by every executor ([`LuKernels`], T1 tape): `lu.len() == nent + 1`
/// (the last cell is the T1 zero cell, +0.0), `y.len() == x.len() == n + 1`,
/// `acc_l.len() == aprev.len() == nent - nb_start`, `changed.len() == fwd_acc.len() == n - p`,
/// `values.len() >= nslots_min`. The column-skip state (`aprev`, `changed`; layout of
/// [`IterSkip`], `aprev[e - nb_start]` = last input of N-block entry `e`) belongs to T1 alone:
/// [`LuKernels::factor_iter`] computes every N column and neither reads nor writes it, so the
/// [`Numeric`] treats skipping as invalid after a kernel call (the next T1 `factor_iter`
/// computes every column and re-seeds `aprev`); after a pivot error the state is invalid too.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProgramExport {
    pub n: usize,
    pub p: usize,
    pub nent: usize,
    pub nb_start: usize,
    /// Smallest admissible `values.len()`.
    pub nslots_min: usize,
    pub piv_row: Vec<u32>,
    pub piv_col: Vec<u32>,
    pub ent_row: Vec<u32>,
    pub ent_col: Vec<u32>,
    pub ent_src: Vec<u32>,
    pub col_beg: Vec<u32>,
    pub col_ent: Vec<u32>,
    pub diag: Vec<u32>,
    pub pair_beg: Vec<u32>,
    pub pl: Vec<u32>,
    pub pu: Vec<u32>,
    pub nlpair: Vec<u32>,
    pub lrow_beg: Vec<u32>,
    pub lrow_e: Vec<u32>,
    pub lrow_k: Vec<u32>,
    pub lrow_nl: Vec<u32>,
    pub urow_beg: Vec<u32>,
    pub urow_e: Vec<u32>,
    pub urow_t: Vec<u32>,
    /// [`Numeric::program_hash`] of this program.
    pub hash: u64,
}

impl ProgramExport {
    /// `ent_src` marker of a fill entry.
    pub const NONE: u32 = pattern::NONE;
}

/// An alternative executor of one frozen program (T2 code). Added.
///
/// Every method has the semantics of the T1 tape method of the same name on the buffers of the
/// [`ProgramExport`] contract and MUST produce identical bits in every output buffer it writes
/// (`lu`, `acc_l`, `y`, `x`, `fwd_acc`, `b`), so that a [`Numeric`] can switch
/// between T1 and the kernels at any call boundary. A method that the implementation does not
/// provide returns `None` (factor) or `false` (solve) without touching any buffer, and the
/// `Numeric` runs T1 for that call. `Err(())` means a pivot failure; the caller re-runs T0 to
/// report the first failing step. Implementations validate the buffer lengths (they are safe
/// functions).
pub trait LuKernels: Send + Sync {
    /// The program these kernels were compiled from (compared in full by
    /// [`Numeric::attach_kernels`]).
    fn program(&self) -> &ProgramExport;
    fn factor(&self, values: &[f64], lu: &mut [f64], pivtol: f64) -> Option<Result<(), ()>>;
    fn factor_step(
        &self,
        values: &[f64],
        lu: &mut [f64],
        acc_l: &mut [f64],
        pivtol: f64,
    ) -> Option<Result<(), ()>>;
    /// The iteration part with every N column computed (no column skipping: measured
    /// faster on the M4 than the inline skip test at every observed skip share). Same `lu` bits
    /// as T1's skipping `factor_iter` (skipping is exact); the T1 skip state is not touched.
    fn factor_iter(
        &self,
        values: &[f64],
        lu: &mut [f64],
        acc_l: &[f64],
        pivtol: f64,
    ) -> Option<Result<(), ()>>;
    fn solve(&self, lu: &[f64], b: &mut [f64], y: &mut [f64], x: &mut [f64]) -> bool;
    fn solve_step(
        &self,
        lu: &[f64],
        b: &[f64],
        y: &mut [f64],
        x: &[f64],
        fwd_acc: &mut [f64],
    ) -> bool;
    fn solve_iter(
        &self,
        lu: &[f64],
        b: &mut [f64],
        y: &mut [f64],
        x: &mut [f64],
        fwd_acc: &[f64],
    ) -> bool;
}

impl Symbolic {
    /// Export the static program (for code generators).
    pub fn export_program(&self) -> ProgramExport {
        self.inner.s1().0.export()
    }
}

impl Numeric {
    /// Export the current program (for code generators). Allocates.
    pub fn export_program(&self) -> ProgramExport {
        self.n.program().export()
    }
    /// Attach T2 kernels (Tier::Tape only). They are used while the current program stays in
    /// effect and ignored after a reorder changes it (T1 runs instead). Returns false (and
    /// attaches nothing) if the tier is not `Tape` or the kernels were compiled from a different
    /// program (full structural comparison, not only the hash). Safe to call between any two
    /// calls: all executors keep identical state.
    pub fn attach_kernels(&mut self, k: Arc<dyn LuKernels>) -> bool {
        self.n.attach_kernels(k)
    }
    /// Drop attached kernels (T1 from the next call).
    pub fn detach_kernels(&mut self) {
        self.n.jit = None;
    }
    /// Attached kernels are in effect for the current program.
    pub fn kernels_active(&self) -> bool {
        self.n.jit_active()
    }
}

/// The pivot predicate of every factorization: finite, non-zero, `|u| >= pivtol`.
#[inline(always)]
pub(crate) fn pivot_ok(u: f64, pivtol: f64) -> bool {
    let a = u.abs();
    a > 0.0 && a >= pivtol && a <= f64::MAX
}

/// One value `x` (a real or an imaginary part) into a running maximum magnitude `m` of the
/// complex LU's reuse screen (`cplx::Screen`): `|x|`, a non-finite `|x|` (NaN or +inf) entering as +inf.
/// Maxima of finite magnitudes do not depend on the fold order, so every tier folds the
/// same set to the same bits.
#[inline(always)]
pub(crate) fn screen_fold(m: &mut f64, x: f64) {
    let a = x.abs();
    let a = if a < f64::INFINITY { a } else { f64::INFINITY };
    *m = if a > *m { a } else { *m };
}

#[cfg(test)]
mod tests;

/// Block-path analysis probe (tools and tests; the block executor is not wired yet): the
/// nested-dissection order, supernodes and G14b sizes of a pattern.
#[doc(hidden)]
#[derive(Clone, Debug)]
pub struct BlockProbe {
    pub size: BlockSize,
    /// Pivot (IR row, IR column) per step.
    pub piv_row: Vec<u32>,
    pub piv_col: Vec<u32>,
    /// Width and rows below of every supernode, in step order.
    pub sn_width: Vec<u32>,
    pub sn_rows: Vec<u32>,
}

/// See [`BlockProbe`].
#[doc(hidden)]
pub fn block_probe(p: &Pattern) -> Result<BlockProbe, LuError> {
    let csr = pattern::Csr::build(p)?;
    let b = bsym::analyze(&csr, &[])?;
    let ns = b.sn_beg.len() - 1;
    Ok(BlockProbe {
        size: b.size,
        sn_width: (0..ns).map(|s| b.sn_beg[s + 1] - b.sn_beg[s]).collect(),
        sn_rows: (0..ns)
            .map(|s| (b.rbeg[s + 1] - b.rbeg[s]) as u32)
            .collect(),
        piv_row: b.piv_row,
        piv_col: b.piv_col,
    })
}

/// A saved block factorization state ([`BlockLu::save_state`]).
#[doc(hidden)]
#[derive(Clone, Debug, Default)]
pub struct BlockState {
    vals: Vec<f64>,
    swp: Vec<u32>,
    final_row: Vec<u32>,
    valid: bool,
    swaps: u64,
    weak: u64,
}

/// Block (supernodal) LU of a pattern: nested-dissection order,
/// supernodes, G14b check, the Tb1 executor (bitwise equal to the literal Tb0) with the block
/// pivot rule. Values are given per CSR entry ([`BlockLu::index`]).
#[doc(hidden)]
#[derive(Clone, Debug)]
pub struct BlockLu {
    csr: pattern::Csr,
    num: bnum::BlockNum,
}

impl BlockLu {
    /// Symbolic analysis and numeric plan; `TooLarge` above the G14b budgets (nothing per value
    /// is allocated before the check).
    pub fn analyze(p: &Pattern) -> Result<BlockLu, LuError> {
        Self::analyze_branches(p, &[])
    }
    /// [`BlockLu::analyze`] with the branch unknowns flagged (`branch[u]`; empty = none): each is
    /// grouped with its pattern neighbours. Unknowns without a
    /// structural diagonal are always branches.
    pub fn analyze_branches(p: &Pattern, branch: &[bool]) -> Result<BlockLu, LuError> {
        let csr = pattern::Csr::build(p)?;
        let sym = bsym::analyze(&csr, branch)?;
        Self::with_sym(csr, sym)
    }
    fn with_sym(csr: pattern::Csr, sym: bsym::BlockSym) -> Result<BlockLu, LuError> {
        let z = sym.size;
        if !z.within(
            fs_spec::guards::G14B_MAX_BYTES,
            fs_spec::guards::G14B_MAX_FMA,
        ) {
            return Err(LuError::TooLarge(LuSize {
                n: z.n,
                fma: z.fma,
                entries: z.entries,
                budget: fs_spec::guards::G14B_MAX_FMA,
                exact: true,
                looped: false,
            }));
        }
        let num = bnum::BlockNum::new(&csr, sym)?;
        Ok(BlockLu { csr, num })
    }
    pub fn n(&self) -> usize {
        self.csr.n
    }
    /// Number of values (pattern entries) of [`BlockLu::factor`].
    pub fn nnz(&self) -> usize {
        self.csr.nnz()
    }
    /// Value index of entry (row, col), or None if not in the pattern.
    pub fn index(&self, row: u32, col: u32) -> Option<u32> {
        self.csr.find(row, col)
    }
    pub fn size(&self) -> BlockSize {
        self.num.sym.size
    }
    /// Static pivot sequence (IR row, IR column) per step (before any swap).
    pub fn static_sequence(&self) -> Vec<(u32, u32)> {
        let s = &self.num.sym;
        s.piv_row
            .iter()
            .copied()
            .zip(s.piv_col.iter().copied())
            .collect()
    }
    /// Pivot sequence of the last factorization (rows after the swaps).
    pub fn pivot_sequence(&self) -> Vec<(u32, u32)> {
        let s = &self.num.sym;
        self.num
            .final_row
            .iter()
            .copied()
            .zip(s.piv_col.iter().copied())
            .collect()
    }
    /// Width and rows below of every supernode, in step order.
    pub fn supernodes(&self) -> Vec<(u32, u32)> {
        let s = &self.num.sym;
        (0..s.sn_beg.len() - 1)
            .map(|j| {
                (
                    s.sn_beg[j + 1] - s.sn_beg[j],
                    (s.rbeg[j + 1] - s.rbeg[j]) as u32,
                )
            })
            .collect()
    }
    /// Factorization of `values` (one per pattern entry, [`BlockLu::index`]).
    pub fn factor(&mut self, values: &[f64], p: PivotParams) -> Result<(), LuError> {
        self.num.factor(values, p)
    }
    /// `b` (row order) becomes x (column order). Panics without a successful factorization.
    pub fn solve(&self, b: &mut [f64]) {
        self.num.solve(b)
    }
    /// Transposed solve: `c` (column order) becomes z with `A^T z = c` (row order), the exact
    /// adjoint of [`BlockLu::solve`]'s operations. Panics without a successful factorization.
    pub fn solve_transposed(&self, c: &mut [f64]) {
        self.num.solve_transposed(c)
    }
    pub fn stats(&self) -> BlockStats {
        self.num.stats
    }
    /// Save the factorization state (factor cache): factor values, row swaps, final rows,
    /// validity and the last factorization's counters (`swaps`, `weak`). `factor` overwrites
    /// exactly this state from its inputs (the one-entry reuse of fs-core's block runtime rests
    /// on the same fact), so restoring the state saved after `factor(a, p)` equals a recompute
    /// of `factor(a, p)` bit for bit, except the cumulative `factors` count.
    pub fn save_state(&self, s: &mut BlockState) {
        let n = &self.num;
        s.vals.clone_from(&n.vals);
        s.swp.clone_from(&n.swp);
        s.final_row.clone_from(&n.final_row);
        s.valid = n.valid;
        (s.swaps, s.weak) = (n.stats.swaps, n.stats.weak);
    }
    /// Restore a state saved by [`BlockLu::save_state`] of this program.
    pub fn load_state(&mut self, s: &BlockState) {
        let n = &mut self.num;
        assert_eq!(s.vals.len(), n.vals.len(), "block state of another program");
        n.vals.copy_from_slice(&s.vals);
        n.swp.copy_from_slice(&s.swp);
        n.final_row.copy_from_slice(&s.final_row);
        n.valid = s.valid;
        (n.stats.swaps, n.stats.weak) = (s.swaps, s.weak);
    }
    /// Bytes of one saved state.
    pub fn state_bytes(&self) -> usize {
        let n = &self.num;
        8 * n.vals.len() + 4 * (n.swp.len() + n.final_row.len())
    }
    /// Hash of the factor bits, final rows and swaps.
    pub fn factor_hash(&self) -> u64 {
        self.num.hash()
    }
    /// Factor value at step coordinates (diagonal: rpiv), if stored.
    pub fn value_at(&self, i: usize, j: usize) -> Option<f64> {
        self.num.value_at(i, j)
    }
}

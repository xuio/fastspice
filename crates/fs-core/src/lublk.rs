//! Real-LU backend of the engine (M2): the sparse
//! per-pair programs (`fs_lu::Symbolic` / `Numeric`, every tier, JIT) or the block
//! (supernodal) LU `fs_lu::BlockLu`, selected once per plan (`PlanOptions::lu_block`, default
//! auto) and never switched during a run.
//!
//! Block backend semantics in the engine's calls: the value slots are the block LU's pattern
//! entries; `reorder_with` and `factor_iter` are full factorizations with the block pivot rule
//! (the symbolic structure is fixed for the whole plan); `factor_step` and `solve_step` do
//! nothing (no L-phase split yet); a solve without a valid factorization yields NaN like the
//! sparse engine. A pivot failure reports `LuError::Pivot` / is retried by the engine's normal
//! singular recovery (pivtol 0, the same factorization), so a failure surfaces as the existing
//! singular-matrix handling, never silently. The block executor (Tb1, bitwise equal to the
//! reference Tb0) is the same in every engine tier, so T0 == T1 == T2 holds by construction; no
//! JIT kernels attach.

use fs_ir::{Analysis, Circuit, InstKind, UnknownKind};

use crate::lu;

/// `PlanOptions::lu_block` (environment `FASTSPICE_LU_BLOCK` in the CLI overrides the default
/// `Auto` for A/B tests).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LuBlock {
    /// Sparse programs only (the loop tier, then a G14 decline, over the pair budget).
    Off,
    /// The spec: the block path for an eligible circuit whose sparse S1
    /// program is over the pair budget (`fs_lumaxfma`): a loop program, or over G14.
    #[default]
    Auto,
    /// The block path for every eligible circuit (A/B testing).
    Force,
}

/// The plan's LU structure.
pub(crate) enum LuSym {
    Sparse(lu::Symbolic),
    /// Analyzed block LU (template; every runtime clones it).
    Block(Box<fs_lu::BlockLu>),
}

impl LuSym {
    pub fn n_slots(&self) -> usize {
        match self {
            LuSym::Sparse(s) => s.n_slots(),
            LuSym::Block(b) => b.nnz(),
        }
    }
    /// Value slot of a pattern entry (IR row, IR column).
    pub fn slot(&self, row: u32, col: u32) -> Option<u32> {
        match self {
            LuSym::Sparse(s) => s.slot(row, col),
            LuSym::Block(b) => b.index(row, col),
        }
    }
    pub fn info(&self) -> lu::ProgramInfo {
        match self {
            LuSym::Sparse(s) => s.info(),
            LuSym::Block(b) => block_info(b),
        }
    }
    /// L+U entries and multiply-adds of the static program (block: stored values incl. padding
    /// and multiply-adds of one factorization), for the `--jobs` memory estimate.
    pub fn static_counts(&self) -> (u64, u64) {
        match self {
            LuSym::Sparse(s) => s.static_counts(),
            LuSym::Block(b) => (b.size().entries, b.size().fma),
        }
    }
    pub fn sparse(&self) -> Option<&lu::Symbolic> {
        match self {
            LuSym::Sparse(s) => Some(s),
            LuSym::Block(_) => None,
        }
    }
    pub fn is_block(&self) -> bool {
        matches!(self, LuSym::Block(_))
    }
}

fn sat(v: u64) -> u32 {
    u32::try_from(v).unwrap_or(u32::MAX)
}

/// Report-only sizes of a block program in [`lu::ProgramInfo`] terms (saturating): `entries` =
/// stored values incl. padding, `pairs` = multiply-adds of one factorization.
fn block_info(b: &fs_lu::BlockLu) -> lu::ProgramInfo {
    let z = b.size();
    lu::ProgramInfo {
        n: sat(z.n),
        p: 0,
        nnz: sat(b.nnz() as u64),
        entries: sat(z.entries),
        pairs: z.fma,
        pairs_l: 0,
        n_block: sat(z.entries),
        fwd: 0,
        bwd: 0,
    }
}

/// Structural eligibility of a circuit for the block path (M2): the block pivot rule only
/// chooses rows inside a supernode's diagonal block. Its rationale covers
/// conductance-type stamps (symmetric, the diagonal dominates at group boundaries) plus the
/// branch groups; a controlled source or a transistor's transconductance breaks it (random
/// mixed MNA: most fail with a pivot error), and delayed pivoting is not built. Analyses that
/// need the complex LU (`.ac`, `.noise`, `.tf`) have no block executor. `Err` = the reason.
pub(crate) fn eligible(c: &Circuit) -> Result<(), String> {
    for a in &c.analyses {
        if !matches!(
            a,
            Analysis::Tran { .. } | Analysis::Op | Analysis::Dc { .. }
        ) {
            return Err("an analysis needs the complex LU (.ac/.noise/.tf)".into());
        }
    }
    for i in &c.instances {
        let ok = matches!(
            i.kind,
            InstKind::Resistor
                | InstKind::Capacitor
                | InstKind::Inductor
                | InstKind::Mutual
                | InstKind::Vsource
                | InstKind::Isource
                | InstKind::Diode
        );
        if !ok {
            return Err(format!(
                "instance {} ({:?}) is not a conductance-type element (controlled sources and \
                 transistors need delayed pivoting)",
                i.name, i.kind
            ));
        }
    }
    Ok(())
}

/// Branch flags per LU unknown (index `unknown - 1`): every branch-current unknown (V sources,
/// inductors incl. Rser = 0, E/H/B-voltage branches, device branches).
/// Block-path cost model of the selector. Cycles on the M4 Pro
/// the sparse model (`jit::model`) is calibrated on.
pub(crate) mod select {
    /// Smallest static sparse program (multiply-add pairs) for which the selector analyses the
    /// block path at all: below it the LU is a small part of a point and the analysis (two
    /// orders of the quotient graph) would only cost plan time.
    pub const MIN_PAIRS: u64 = 1 << 18;
    /// Cycles per block multiply-add (padding included) in the dense kernels. Calibrated on the
    /// two decks of M4 A/B 7242 (039e88e7, full decks, `FASTSPICE_LU_BLOCK` force vs auto, LU
    /// shares of the profile): pg_rc70 ~0.88 (5.98M fma, 1.26x faster than T1), pdn_mesh
    /// ~0.76 (13.9M fma, 7.1x slower); both with >= 95 % of the multiply-adds in supernodes at
    /// least `fs_lu` WIDE (8) columns wide.
    pub const BLOCK_CYCLES_PER_FMA: f64 = 0.9;
    /// Cycles per stored block value of one forward + backward solve (the sparse model's step
    /// op cost; the dense panels are not faster per value in the model, a conservative choice).
    pub const BLOCK_CYCLES_PER_ENTRY: f64 = 1.8;
    /// Newton iterations per factorisation step the comparison assumes (the converged-point
    /// count of the transient runs: 2.0 on both calibration decks). The block path factors the
    /// whole matrix at every iteration of a nonlinear circuit, the sparse one only its N part.
    pub const ITERS_PER_STEP: f64 = 2.0;
    /// The block path is taken only when its modelled cost is below the sparse one by this
    /// factor (the model's calibration spread is ~15 %; a tie keeps the sparse path).
    pub const MARGIN: f64 = 1.25;
    /// Least share of the block multiply-adds in wide supernodes for which the calibration holds;
    /// below it the program is outside the model and stays sparse (narrow supernodes run the
    /// dense kernels at a fraction of their speed).
    pub const MIN_WIDE_SHARE: f64 = 0.8;
}

/// Modelled cycles per step of the sparse program `s` (its best reachable tier) and of the
/// block program `b`, and whether the block path wins. Counts only.
pub(crate) fn block_wins(s: &lu::ProgramInfo, b: &fs_lu::BlockSize) -> (bool, f64, f64) {
    let (ti, ts) = crate::jit::sparse_cycles(s);
    let it = select::ITERS_PER_STEP;
    let sparse = ts + it * ti;
    // a linear circuit (every pair step-constant) factors once per step on both paths
    let factors = if s.pairs_l >= s.pairs { 1.0 } else { it };
    let block = factors * select::BLOCK_CYCLES_PER_FMA * b.fma as f64
        + it * select::BLOCK_CYCLES_PER_ENTRY * b.entries as f64;
    let wide = b.fma_wide as f64 >= select::MIN_WIDE_SHARE * b.fma as f64;
    (wide && block * select::MARGIN < sparse, sparse, block)
}

pub(crate) fn branch_flags(c: &Circuit, unk_kind: &[UnknownKind], n: usize) -> Vec<bool> {
    let mut f = vec![false; n];
    for (u, k) in unk_kind.iter().enumerate().skip(1) {
        if *k == UnknownKind::Branch && u <= n {
            f[u - 1] = true;
        }
    }
    for i in &c.instances {
        if let Some(b) = i.branch {
            let b = b as usize;
            if b >= 1 && b <= n {
                f[b - 1] = true;
            }
        }
    }
    f
}

/// Block LU of one runtime.
pub(crate) struct BlockRt {
    lu: fs_lu::BlockLu,
    valid: bool,
    stats: lu::LuStats,
    /// Inputs of the valid factorization (exact reuse: equal bits in, equal bits out).
    last: Vec<f64>,
    last_piv: (u64, u64),
    /// Multi-entry factor cache (None = the one-entry reuse only).
    cache: Option<BlockCache>,
    /// Factorizations served by the multi-entry cache (telemetry).
    cache_hits: u64,
}

/// Block factor cache: saved factorization states keyed by the exact input bits (all
/// values and both pivot parameters). `BlockLu::factor` is a pure function of those inputs
/// (`BlockLu::save_state`), so a bitwise-equal key restores the recompute's state bit for bit.
/// `hash` is a filter only; every hit compares the full key.
struct BlockCache {
    cap: usize,
    ents: Vec<BlockEnt>,
    clock: u64,
    /// Consecutive misses and the probe pause (cost bound, as fs-lu's step cache).
    miss: u32,
    idle: u32,
}

struct BlockEnt {
    hash: u64,
    piv: (u64, u64),
    key: Vec<u64>,
    state: lu::BlockState,
    used: u64,
}

/// Memory budget of the block factor cache (bytes over all entries).
const BLOCK_CACHE_BYTES: usize = 64 << 20;
const BLOCK_MISS_MAX: u32 = 8;
const BLOCK_IDLE: u32 = 64;

fn block_key_hash(v: &[f64], piv: (u64, u64)) -> u64 {
    let mut h = piv.0 ^ piv.1.rotate_left(17) ^ 0x9e37_79b9_7f4a_7c15;
    for x in v.iter().step_by(7).chain(v.last()) {
        h = (h ^ x.to_bits())
            .wrapping_mul(0x100_0000_01b3)
            .rotate_left(29);
    }
    h
}

fn same_bits(v: &[f64], key: &[u64]) -> bool {
    v.len() == key.len()
        && v.iter()
            .zip(key)
            .fold(0u64, |d, (a, k)| d | (a.to_bits() ^ k))
            == 0
}

/// The engine's real LU.
// the sparse `Numeric` stays inline (hot path); the block runtime is boxed
#[allow(clippy::large_enum_variant)]
pub(crate) enum RealLu {
    Sparse(lu::Numeric),
    Block(Box<BlockRt>),
}

impl RealLu {
    pub fn new(s: &LuSym, tier: lu::Tier) -> RealLu {
        match s {
            LuSym::Sparse(s) => RealLu::Sparse(lu::Numeric::new(s, tier)),
            LuSym::Block(b) => RealLu::Block(Box::new(BlockRt {
                lu: (**b).clone(),
                valid: false,
                stats: lu::LuStats::default(),
                last: vec![0.0; b.nnz()],
                last_piv: (0, 0),
                cache: None,
                cache_hits: 0,
            })),
        }
    }
    /// The sparse `Numeric` (JIT kernels attach only there).
    pub fn sparse_mut(&mut self) -> Option<&mut lu::Numeric> {
        match self {
            RealLu::Sparse(n) => Some(n),
            RealLu::Block(_) => None,
        }
    }
    pub fn reorder_with(
        &mut self,
        values: &[f64],
        p: lu::PivotParams,
        o: lu::ReorderOptions,
    ) -> Result<(), fs_lu::LuError> {
        match self {
            RealLu::Sparse(n) => n.reorder_with(values, p, o),
            RealLu::Block(b) => {
                b.stats.reorders += 1;
                b.factor(values, p)
            }
        }
    }
    pub fn factor_step(
        &mut self,
        values: &[f64],
        p: lu::PivotParams,
    ) -> Result<(), fs_lu::LuError> {
        match self {
            RealLu::Sparse(n) => n.factor_step(values, p),
            RealLu::Block(_) => Ok(()),
        }
    }
    /// Multi-entry factor cache: sparse, the step part (fs-lu `set_step_cache`); block,
    /// whole factorizations (the block path has no step part).
    pub fn set_step_cache(&mut self, k: usize) {
        match self {
            RealLu::Sparse(n) => n.set_step_cache(k),
            RealLu::Block(b) => {
                let per = b.lu.state_bytes() + 8 * b.lu.nnz();
                let cap = k.min(BLOCK_CACHE_BYTES / per.max(1));
                b.cache = (cap >= 2).then(|| BlockCache {
                    cap,
                    ents: Vec::new(),
                    clock: 0,
                    miss: 0,
                    idle: 0,
                });
            }
        }
    }
    pub fn factor_iter(
        &mut self,
        values: &[f64],
        p: lu::PivotParams,
    ) -> Result<(), fs_lu::LuError> {
        match self {
            RealLu::Sparse(n) => n.factor_iter(values, p),
            RealLu::Block(b) => {
                b.stats.factor_iter += 1;
                b.factor(values, p)
            }
        }
    }
    pub fn solve(&mut self, x: &mut [f64]) {
        match self {
            RealLu::Sparse(n) => n.solve(x),
            RealLu::Block(b) => b.solve(x),
        }
    }
    /// `solve` that leaves the sparse forward-reuse state untouched (caller scratch `ys`, `xs`
    /// of length n + 1); block LU keeps no such state (its `solve_iter` is a full solve).
    pub fn solve_scratch(&mut self, x: &mut [f64], ys: &mut [f64], xs: &mut [f64]) {
        match self {
            RealLu::Sparse(n) => n.solve_scratch(x, ys, xs),
            RealLu::Block(b) => b.solve(x),
        }
    }
    /// Transposed solve `A^T z = c` with the current factors (G17 error bound): `c`
    /// (unknown order) becomes z (row order); the sparse forward-reuse state stays untouched.
    /// Without a valid factorization `c` is filled with NaN.
    pub fn solve_transposed_scratch(&self, c: &mut [f64], ys: &mut [f64], xs: &mut [f64]) {
        match self {
            RealLu::Sparse(n) => n.solve_transposed_scratch(c, ys, xs),
            RealLu::Block(b) => {
                if b.valid {
                    b.lu.solve_transposed(c);
                } else {
                    c.iter_mut().for_each(|v| *v = fs_spec::NAN);
                }
            }
        }
    }
    pub fn solve_step(&mut self, b_step: &[f64]) {
        match self {
            RealLu::Sparse(n) => n.solve_step(b_step),
            RealLu::Block(_) => {}
        }
    }
    pub fn solve_iter(&mut self, x: &mut [f64]) {
        match self {
            RealLu::Sparse(n) => n.solve_iter(x),
            RealLu::Block(b) => b.solve(x),
        }
    }
    /// G17 pivot-move indicator, baseline: sparse, the reciprocal pivots of the
    /// current factors into `out`; block, `out` cleared (its indicator is stateless).
    pub fn g17_baseline(&self, out: &mut Vec<f64>) {
        match self {
            RealLu::Sparse(n) => n.rpivots(out),
            RealLu::Block(_) => out.clear(),
        }
    }
    /// G17 pivot-move indicator: sparse, some reciprocal pivot of the current
    /// factors differs from `base` by more than a factor `t` (fs-lu `Numeric::pivots_moved`);
    /// block, a pivot kept below `pivrel * cmax` in the last factorization (`BlockStats::weak`:
    /// the block rule re-pivots in every factorization, see fs-lu bnum).
    pub fn g17_moved(&self, base: &[f64], t: f64) -> bool {
        match self {
            RealLu::Sparse(n) => n.pivots_moved(base, t),
            RealLu::Block(b) => b.lu.stats().weak > 0,
        }
    }
    pub fn stats(&self) -> lu::LuStats {
        match self {
            RealLu::Sparse(n) => n.stats(),
            RealLu::Block(b) => b.stats,
        }
    }
    /// Every counter (`stats`, `step_reuse`; fallback): read by `Engine::work_save`.
    pub fn counters(&self) -> (lu::LuStats, u64, u64) {
        match self {
            RealLu::Sparse(n) => (n.stats(), n.step_hits(), n.step_cache_hits()),
            RealLu::Block(b) => (b.stats, b.cache_hits, 0),
        }
    }
    /// Puts back what [`RealLu::counters`] read (the factorization is not touched).
    pub fn set_counters(&mut self, c: (lu::LuStats, u64, u64)) {
        match self {
            RealLu::Sparse(n) => n.set_counters(c.0, c.1, c.2),
            RealLu::Block(b) => (b.stats, b.cache_hits) = (c.0, c.1),
        }
    }
    /// Step-factorization reuse telemetry: (requests, reused, of those restored from
    /// the multi-entry cache). Sparse: step-part factorizations asked for / served by the
    /// one-entry reuse or the cache; block: whole factorizations asked for / skipped (same
    /// inputs as the last one, or a cache hit).
    pub fn step_reuse(&self) -> (u64, u64, u64) {
        match self {
            RealLu::Sparse(n) => (n.stats().factor_step, n.step_hits(), n.step_cache_hits()),
            RealLu::Block(b) => (
                b.stats.cols_computed + b.stats.cols_skipped,
                b.stats.cols_skipped,
                b.cache_hits,
            ),
        }
    }
    pub fn info(&self) -> lu::ProgramInfo {
        match self {
            RealLu::Sparse(n) => n.info(),
            RealLu::Block(b) => block_info(&b.lu),
        }
    }
    pub fn kernels_active(&self) -> bool {
        match self {
            RealLu::Sparse(n) => n.kernels_active(),
            RealLu::Block(_) => false,
        }
    }
}

impl BlockRt {
    /// Factorization of `values`; skipped when they and the pivot parameters equal the inputs
    /// of the current valid factorization bit for bit (the factor would be the same bits; counted
    /// as `cols_skipped`, one per skipped factorization).
    fn factor(&mut self, values: &[f64], p: lu::PivotParams) -> Result<(), fs_lu::LuError> {
        let v = &values[..self.lu.nnz()];
        let piv = (p.pivtol.to_bits(), p.pivrel.to_bits());
        if self.valid
            && piv == self.last_piv
            && v.iter()
                .zip(&self.last)
                .all(|(a, b)| a.to_bits() == b.to_bits())
        {
            self.stats.cols_skipped += 1;
            return Ok(());
        }
        let probe = match self.cache.as_mut() {
            Some(c) if c.idle > 0 => {
                c.idle -= 1;
                false
            }
            Some(_) => true,
            None => false,
        };
        let h = if probe { block_key_hash(v, piv) } else { 0 };
        if probe {
            let c = self.cache.as_mut().expect("probe");
            c.clock += 1;
            if let Some(e) = c
                .ents
                .iter_mut()
                .find(|e| e.hash == h && e.piv == piv && same_bits(v, &e.key))
            {
                // cache hit: the saved state of `factor(v, p)` (always a success)
                self.lu.load_state(&e.state);
                self.cache_hits += 1;
                e.used = c.clock;
                c.miss = 0;
                #[cfg(debug_assertions)]
                {
                    let mut r = self.lu.clone();
                    debug_assert!(r.factor(v, p).is_ok(), "block cache: recompute fails");
                    debug_assert!(
                        r.factor_hash() == self.lu.factor_hash()
                            && (r.stats().swaps, r.stats().weak)
                                == (self.lu.stats().swaps, self.lu.stats().weak),
                        "block cache: recompute differs"
                    );
                }
                self.valid = true;
                self.last.copy_from_slice(v);
                self.last_piv = piv;
                self.stats.cols_skipped += 1;
                return Ok(());
            }
            if !c.ents.is_empty() {
                c.miss += 1;
                let max = BLOCK_MISS_MAX * c.cap as u32;
                if c.miss >= max {
                    c.idle = BLOCK_IDLE;
                    c.miss = max - 1;
                }
            }
        }
        self.stats.cols_computed += 1;
        let r = self.lu.factor(v, p);
        self.valid = r.is_ok();
        if self.valid {
            self.last.copy_from_slice(v);
            self.last_piv = piv;
            if probe {
                let c = self.cache.as_mut().expect("probe");
                let i = if c.ents.len() < c.cap {
                    c.ents.push(BlockEnt {
                        hash: 0,
                        piv,
                        key: Vec::new(),
                        state: lu::BlockState::default(),
                        used: 0,
                    });
                    c.ents.len() - 1
                } else {
                    (0..c.ents.len())
                        .min_by_key(|&i| c.ents[i].used)
                        .expect("cap >= 2")
                };
                let e = &mut c.ents[i];
                e.hash = h;
                e.piv = piv;
                e.key.clear();
                e.key.extend(v.iter().map(|x| x.to_bits()));
                self.lu.save_state(&mut e.state);
                e.used = c.clock;
            }
        }
        r
    }
    fn solve(&self, x: &mut [f64]) {
        if self.valid {
            self.lu.solve(x);
        } else {
            x.iter_mut().for_each(|v| *v = fs_spec::NAN);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{block_wins, lu};

    /// A linear program's static counts (every pair step-constant, solves split evenly).
    fn linear(n: u32, pairs: u64, entries: u32) -> lu::ProgramInfo {
        lu::ProgramInfo {
            n,
            p: n,
            nnz: 0,
            entries,
            pairs,
            pairs_l: pairs,
            n_block: 0,
            fwd: entries / 2,
            bwd: entries / 2,
        }
    }

    fn block(fma: u64, entries: u64, wide: f64) -> fs_lu::BlockSize {
        fs_lu::BlockSize {
            n: 0,
            supernodes: 0,
            entries,
            fma,
            fma_unpadded: fma,
            fma_wide: (fma as f64 * wide) as u64,
            index_words: 0,
        }
    }

    /// The calibration decks (probe 7479 and M4 A/B 7242): pg_rc70 takes the block path
    /// (its block program has about the sparse pairs: dense kernels win), pdn_mesh stays sparse
    /// (its inductor branch groups make the block program 17x the pairs); a narrow-supernode program
    /// stays sparse whatever its count (outside the calibration).
    #[test]
    fn selector_follows_the_calibration_decks() {
        let pg = linear(4902, 3_993_365, 170_617);
        assert!(block_wins(&pg, &block(4_038_971, 200_000, 0.91)).0);
        // the ND order measured in 7242 (5.98M fma) also wins, as measured
        assert!(block_wins(&pg, &block(5_982_040, 253_142, 0.95)).0);
        assert!(!block_wins(&pg, &block(4_038_971, 200_000, 0.5)).0);
        let pdn = linear(8650, 656_397, 77_673);
        assert!(!block_wins(&pdn, &block(11_115_431, 450_000, 0.98)).0);
        assert!(!block_wins(&pdn, &block(13_867_746, 476_962, 0.98)).0);
    }
}

//! Numeric state of one Sim: current program, values, partial-refactor and skip state.
//!
//! State rules (all invalidations are conservative; any invalid state falls back to a full,
//! exact computation):
//! - `factored`: `lu` holds the complete factorization of the last matrix; `solve*` needs it.
//! - `s_gen`: generation of region S in `lu` (bumped by every write of region S). `acc_ok`: the
//!   `acc_L` prefixes belong to the current region S. `fwd_gen`: the forward prefix of the last
//!   `solve_step` was computed with region S generation `fwd_gen`.
//! - `skip_ok`: `aprev` holds the inputs of the N block that produced the current N-block values
//!   with the current `acc_L` (column skipping allowed). Only T1 maintains `aprev`/`changed`;
//!   an attached kernel's `factor_iter` computes every column and clears `skip_ok`.

use std::sync::Arc;

use crate::loopk::{self, LoopWork, Part};
use crate::program::Program;
use crate::tape::Tape;
use crate::{
    LuError, LuKernels, LuStats, PivotParams, ReorderInfo, ReorderOptions, Symbolic, Tier, order,
    t0,
};

/// The attached kernels if they belong to `prog` (a free function so that callers can borrow
/// the kernels and the numeric buffers, distinct fields, at the same time).
#[inline]
fn kernels_of<'a>(
    jit: &'a Option<(Arc<Program>, Arc<dyn LuKernels>)>,
    prog: &Arc<Program>,
) -> Option<&'a dyn LuKernels> {
    match jit {
        Some((p, k)) if Arc::ptr_eq(p, prog) => Some(&**k),
        _ => None,
    }
}

pub(crate) struct NumericInner {
    sym: Symbolic,
    tier: Tier,
    pub prog: Arc<Program>,
    pub tape: Arc<Tape>,
    lu: Vec<f64>,
    acc_l: Vec<f64>,
    aprev: Vec<f64>,
    changed: Vec<bool>,
    y: Vec<f64>,
    x: Vec<f64>,
    fwd_acc: Vec<f64>,
    factored: bool,
    s_gen: u64,
    acc_ok: bool,
    skip_ok: bool,
    fwd_gen: u64,
    pub last: ReorderInfo,
    pub last_fail: Option<crate::StaticFailure>,
    /// Requested NEON pairing of the T1 tape (kept across program changes).
    pub neon: bool,
    /// `prog`/`tape` are a placeholder until the first reorder or factorization (the
    /// static program is built only when it is used, [`NumericInner::ensure_prog`]).
    s1_pending: bool,
    /// The value-aware static sequence (branch pivot rule) of the last reorder that
    /// applied the rule; `None`: the structural S1 sequence.
    s1v: Option<crate::order::StaticSeq>,
    pub stats: LuStats,
    /// Attached T2 kernels and the program they were verified against; used only while
    /// `prog` is that program (pointer equality).
    pub jit: Option<(Arc<Program>, Arc<dyn LuKernels>)>,
    /// Loop tier work arrays (sized only while a loop program is installed).
    lw: LoopWork,
    /// Step-factor reuse: `step_vals` = the bit patterns of the value
    /// slots the step part reads (`step_src`), as of the last `factor_step` probe, and
    /// `step_pivtol` its pivtol. Valid only while `step_reuse` holds: set by a successful T1/T2
    /// (tape or loop tier) `factor_step` that stored its inputs, cleared by every path that
    /// writes the step block `lu[..nb]`/`acc_l` or changes the kernels (`invalidate`,
    /// `size_buffers`, `attach_kernels`, `apply_neon`, the T0 `factor_iter`).
    step_src: StepSrc,
    step_vals: Vec<u64>,
    step_pivtol: u64,
    step_reuse: bool,
    /// Miss cost bound: consecutive misses of a valid comparison; after
    /// `STEP_MISS_MAX` the next `STEP_IDLE` calls neither compare nor store (`step_idle`).
    step_miss: u32,
    step_idle: u32,
    /// Number of reused step factorizations (tests and counters).
    pub(crate) step_hits: u64,
    /// Of those, hits of the multi-entry cache that restored another entry (telemetry;
    /// an in-place hit is the one-entry reuse).
    pub(crate) step_cache_hits: u64,
    /// Multi-entry step-factor cache: requested entries (`set_step_cache`;
    /// <= 1 keeps the one-entry reuse above) and the cache sized for the current program
    /// (`size_buffers`; None when the request or the memory budget allows < 2 entries).
    step_cache_req: usize,
    step_cache: Option<Box<StepCache>>,
    /// Debug builds: scratch copies of `lu`, `acc_l` and `lw` for `debug_check_step_reuse`,
    /// kept across calls so the check does not allocate in the time loop (fs-core alloc test).
    #[cfg(debug_assertions)]
    dbg_reuse: (Vec<f64>, Vec<f64>, LoopWork),
}

/// The value slots read by the step part of a program: `ent_src[e]` for the entries
/// `e < nb_start` (`Tape::copy_step`, `loopk::a_of`), sorted and distinct; a contiguous set is
/// kept as a range (the identity programs), so the compare is a straight slice loop.
#[derive(Clone, Debug)]
enum StepSrc {
    Range(usize, usize),
    Gather(Vec<u32>),
}

/// The branch pivot rule is on unless `FASTSPICE_NO_BRANCHPIV` is set (diagnostic
/// A/B switch: off reproduces the structural S1 sequence bit for bit; read once per process).
pub(crate) fn branch_rule_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("FASTSPICE_NO_BRANCHPIV").is_none())
}

/// Consecutive step-factor misses before the reuse probe pauses, and the length of the pause
/// (calls). Only the cost of the probe depends on them, never a result.
const STEP_MISS_MAX: u32 = 8;
const STEP_IDLE: u32 = 64;

/// Memory budget of the multi-entry step cache (bytes over all entries); the entry count is
/// reduced to fit (a function of the program sizes only, so deterministic on every platform;
/// it changes only the cost, never a result).
const STEP_CACHE_BYTES: usize = 64 << 20;

/// Multi-entry step-factor cache: each entry holds the exact input bits of one
/// successful step factorization (the `step_src` slots and pivtol) and its result (`lu[..nb]`
/// and `acc_l`). The step part is a pure function of those inputs (see `factor_step`), so a
/// bitwise-equal key makes the stored result the result: a hit is correct by construction.
/// `hash` is a filter only (a strided sample of the key); every hit compares the full key.
#[derive(Debug, Default)]
struct StepCache {
    cap: usize,
    ents: Vec<StepEnt>,
    /// The entry whose result `lu[..nb]`/`acc_l` hold, valid only while `step_reuse` holds.
    cur: Option<usize>,
    clock: u64,
}

#[derive(Debug, Default)]
struct StepEnt {
    hash: u64,
    pivtol: u64,
    key: Vec<u64>,
    lu: Vec<f64>,
    acc: Vec<f64>,
    used: u64,
}

/// Sample stride of the key hash (a filter: correctness rests on the full compare).
const STEP_HASH_STRIDE: usize = 7;

impl StepSrc {
    #[inline]
    fn get(&self, values: &[f64], i: usize) -> u64 {
        match self {
            StepSrc::Range(a, _) => values[a + i].to_bits(),
            StepSrc::Gather(g) => values[g[i] as usize].to_bits(),
        }
    }
    fn hash(&self, values: &[f64], pivtol: u64) -> u64 {
        let mut h = pivtol ^ 0x9e37_79b9_7f4a_7c15;
        let n = self.len();
        let mut i = 0;
        while i < n {
            h = (h ^ self.get(values, i))
                .wrapping_mul(0x100_0000_01b3)
                .rotate_left(29);
            i += STEP_HASH_STRIDE;
        }
        if n > 0 {
            h = (h ^ self.get(values, n - 1)).wrapping_mul(0x100_0000_01b3);
        }
        h
    }
    /// Whether the slots of `values` equal `key` bitwise.
    fn equals(&self, values: &[f64], key: &[u64]) -> bool {
        let d = match self {
            StepSrc::Range(a, b) => values[*a..*b]
                .iter()
                .zip(key)
                .fold(0u64, |d, (v, k)| d | (v.to_bits() ^ k)),
            StepSrc::Gather(g) => g
                .iter()
                .zip(key)
                .fold(0u64, |d, (&s, k)| d | (values[s as usize].to_bits() ^ k)),
        };
        d == 0 && key.len() == self.len()
    }
    fn store(&self, values: &[f64], key: &mut Vec<u64>) {
        key.clear();
        match self {
            StepSrc::Range(a, b) => key.extend(values[*a..*b].iter().map(|v| v.to_bits())),
            StepSrc::Gather(g) => key.extend(g.iter().map(|&s| values[s as usize].to_bits())),
        }
    }
}

impl StepSrc {
    fn of(prog: &Program) -> StepSrc {
        let mut s: Vec<u32> = prog.ent_src[..prog.nb_start]
            .iter()
            .copied()
            .filter(|&s| s != crate::pattern::NONE)
            .collect();
        s.sort_unstable();
        s.dedup();
        match (s.first(), s.last()) {
            (None, _) | (_, None) => StepSrc::Range(0, 0),
            (Some(&a), Some(&b)) if (b - a) as usize + 1 == s.len() => {
                StepSrc::Range(a as usize, b as usize + 1)
            }
            _ => StepSrc::Gather(s),
        }
    }
    fn len(&self) -> usize {
        match self {
            StepSrc::Range(a, b) => b - a,
            StepSrc::Gather(g) => g.len(),
        }
    }
}

impl NumericInner {
    pub fn new(sym: Symbolic, tier: Tier) -> NumericInner {
        // placeholder (n = 0, no entries) until the first reorder or factorization
        let prog = Arc::new(Program::default());
        let tape = Arc::new(Tape::build(&prog));
        let n = sym.n();
        let mut s = NumericInner {
            sym,
            tier,
            prog,
            tape,
            lu: Vec::new(),
            acc_l: Vec::new(),
            aprev: Vec::new(),
            changed: Vec::new(),
            y: vec![0.0; n + 1],
            x: vec![0.0; n + 1],
            fwd_acc: Vec::new(),
            factored: false,
            s_gen: 1,
            acc_ok: false,
            skip_ok: false,
            fwd_gen: 0,
            last: ReorderInfo::default(),
            last_fail: None,
            neon: false,
            s1_pending: true,
            s1v: None,
            stats: LuStats::default(),
            jit: None,
            lw: LoopWork::default(),
            step_src: StepSrc::Range(0, 0),
            step_vals: Vec::new(),
            step_pivtol: 0,
            step_reuse: false,
            step_miss: 0,
            step_idle: 0,
            step_hits: 0,
            step_cache_hits: 0,
            step_cache_req: 0,
            step_cache: None,
            #[cfg(debug_assertions)]
            dbg_reuse: Default::default(),
        };
        s.size_buffers();
        s
    }

    fn size_buffers(&mut self) {
        self.step_reuse = false;
        self.step_miss = 0;
        self.step_idle = 0;
        self.step_src = StepSrc::of(&self.prog);
        self.step_vals.clear();
        self.step_vals.resize(self.step_src.len(), 0);
        let pr = &self.prog;
        let nbk = pr.nent - pr.nb_start;
        self.lu.clear();
        self.lu.resize(pr.nent + 1, 0.0);
        self.acc_l.clear();
        self.acc_l.resize(nbk, 0.0);
        self.aprev.clear();
        self.aprev.resize(nbk, 0.0);
        self.changed.clear();
        self.changed.resize(pr.n - pr.p, true);
        self.fwd_acc.clear();
        self.fwd_acc.resize(pr.n - pr.p, 0.0);
        self.lw.prepare(pr);
        self.size_step_cache();
    }

    /// Request a multi-entry step-factor cache of `k` entries (<= 1: the one-entry
    /// reuse). Kept across program changes; the cache itself is emptied by every program or
    /// kernel change. Changes only the cost of `factor_step`, never a result.
    pub fn set_step_cache(&mut self, k: usize) {
        self.step_cache_req = k;
        self.step_reuse = false;
        self.size_step_cache();
    }

    fn size_step_cache(&mut self) {
        let nb = self.prog.nb_start;
        let per = 8 * (self.step_src.len() + nb + self.acc_l.len()).max(1);
        let cap = self.step_cache_req.min(STEP_CACHE_BYTES / per);
        self.step_cache = (cap >= 2).then(|| {
            Box::new(StepCache {
                cap,
                ..Default::default()
            })
        });
    }

    fn clear_step_cache(&mut self) {
        if let Some(c) = self.step_cache.as_mut() {
            c.ents.clear();
            c.cur = None;
        }
    }

    /// Loop program: the part `part` with `loopk` in every tier; the state rules of the
    /// tape tier (step part valid -> `acc_ok`; complete -> `factored`).
    fn factor_loop(&mut self, values: &[f64], prm: PivotParams, part: Part) -> Result<(), LuError> {
        let run = |s: &mut Self, part| {
            loopk::factor(&s.prog, values, &mut s.lu, &mut s.lw, part, prm.pivtol)
        };
        let r = match part {
            Part::Step => {
                self.invalidate();
                run(self, Part::Step).map(|()| self.acc_ok = true)
            }
            Part::Iter => if !self.acc_ok {
                self.invalidate();
                run(self, Part::Step).map(|()| self.acc_ok = true)
            } else {
                Ok(())
            }
            .and_then(|()| {
                self.factored = false;
                run(self, Part::Iter)
            })
            .map(|()| self.factored = true),
            Part::Full => {
                self.invalidate();
                run(self, Part::Full).map(|()| self.factored = true)
            }
        };
        r.map_err(|step| {
            self.invalidate();
            self.pivot_err(step)
        })
    }

    /// Install the static program if no program is installed yet (a factorization before any
    /// reorder runs on the static order, as before the change).
    fn ensure_prog(&mut self) {
        if self.s1_pending {
            let (prog, tape) = self.sym.inner.s1();
            self.set_prog(prog.clone(), tape.clone());
        }
    }

    fn set_prog(&mut self, prog: Arc<Program>, tape: Arc<Tape>) {
        let st = &mut self.stats;
        st.peak_entries = st.peak_entries.max(prog.nent as u64);
        st.peak_pairs = st.peak_pairs.max(prog.pl.len() as u64);
        self.prog = prog;
        self.tape = tape;
        self.s1_pending = false;
        self.size_buffers();
        self.apply_neon();
    }

    /// The program in effect: the static program while none is installed yet (a factorization
    /// would install it), as before the change. Code generators export this one.
    pub(crate) fn program(&self) -> &Program {
        if self.s1_pending {
            &self.sym.inner.s1().0
        } else {
            &self.prog
        }
    }

    pub fn attach_kernels(&mut self, k: Arc<dyn LuKernels>) -> bool {
        if self.tier != Tier::Tape {
            return false;
        }
        // kernels of the static program attach before the first reorder or factorization, and
        // after a failed reorder, as before the change
        self.ensure_prog();
        if self.prog.looped || !self.prog.same_as(k.program()) {
            return false;
        }
        self.jit = Some((self.prog.clone(), k));
        self.step_reuse = false;
        self.clear_step_cache();
        true
    }

    pub fn jit_active(&self) -> bool {
        self.kernels().is_some()
    }

    /// The attached kernels if they belong to the current program (borrowed: no reference
    /// count traffic per LU call).
    fn kernels(&self) -> Option<&dyn LuKernels> {
        kernels_of(&self.jit, &self.prog)
    }

    pub fn apply_neon(&mut self) {
        self.step_reuse = false;
        self.clear_step_cache();
        if self.tape.neon() != self.neon {
            // in place when the tape is not shared (no whole-tape copy per reorder
            // on aarch64); a shared one (memo, S1) is copied as before
            Arc::make_mut(&mut self.tape).set_neon(self.neon);
        }
    }

    fn invalidate(&mut self) {
        self.step_reuse = false;
        self.factored = false;
        self.acc_ok = false;
        self.skip_ok = false;
        self.s_gen += 1;
    }

    fn pivot_err(&self, step: u32) -> LuError {
        LuError::Pivot {
            step,
            col: self.prog.piv_col[step as usize],
        }
    }

    fn check_values(&self, values: &[f64]) {
        assert!(
            values.len() == self.sym.n_slots(),
            "values.len() != n_slots"
        );
    }

    pub fn reorder(
        &mut self,
        values: &[f64],
        prm: PivotParams,
        o: ReorderOptions,
    ) -> Result<(), LuError> {
        self.check_values(values);
        self.stats.reorders += 1;
        self.invalidate();
        let si = self.sym.inner.clone();
        let a_of = |pidx: u32| values[si.slot_of_pidx[pidx as usize] as usize];
        let eo = order::EngineOpts {
            force_fail: if o.recovery { Some(0) } else { o.force_fail_at },
            singleton_exempt: o.rules.singleton_exempt,
            no_diag_pref: !o.rules.diag_pref,
            // T0 orders with the reference engine, T1 with the fast one: every T0/T1
            // comparison (check mode, differential tests) compares the two engines, the
            // singular recovery's first pass included (structural counts).
            reference: self.tier == Tier::Ref,
            ..Default::default()
        };
        self.last_fail = None;
        let mag = |pidx: u32| values[si.slot_of_pidx[pidx as usize] as usize].abs();
        let mut reuse = o.reuse_current && !self.s1_pending;
        // branch pivot rule: if the sequence this reorder would check
        // pivots a branch column on a row the rule avoids under these values, the value-aware
        // static sequence of these values replaces it (and becomes the static sequence of later
        // reorders). A pure function of the values and the prior sequence, the same in every
        // tier; the singular recovery keeps its own rule.
        if si.md && !o.recovery && branch_rule_on() {
            let (pr, pc) = if reuse {
                (&self.prog.piv_row, &self.prog.piv_col)
            } else {
                let s = self.s1v.as_ref().unwrap_or(&si.st);
                (&s.piv_row, &s.piv_col)
            };
            if order::branch_risk(&si.csr, pr, pc, &mag) > 0 {
                let b = Some(si.budget().total());
                match order::branch_sequence(&si.csr, &si.nlrow, &si.nlcol, &si.st, &mag, b) {
                    Some((s, moved)) => {
                        self.stats.branch_moved = self.stats.branch_moved.max(u64::from(moved));
                        self.s1v = Some(s);
                    }
                    None => self.s1v = None,
                }
                reuse = false;
            }
        }
        let s1v = self.s1v.clone();
        let cur;
        let st = if reuse {
            cur = order::StaticSeq {
                piv_row: self.prog.piv_row.clone(),
                piv_col: self.prog.piv_col.clone(),
                p: self.prog.p,
                lphase: si.st.lphase,
            };
            &cur
        } else {
            s1v.as_ref().unwrap_or(&si.st)
        };
        let no = match order::order_numeric(&si.csr, &si.nlrow, &si.nlcol, st, &a_of, prm, eo) {
            // singular recovery, second pass: counts of non-zero entries (leak
            // clusters that cancel to an exact 0); T0 reference engine, T1 fast one as above
            Err(LuError::Singular { .. }) if o.recovery => {
                let eo = order::EngineOpts {
                    nz_counts: true,
                    ..eo
                };
                order::order_numeric(&si.csr, &si.nlrow, &si.nlcol, st, &a_of, prm, eo)?
            }
            r => r?,
        };
        self.last_fail = no.fail;
        let risk = order::branch_risk(&si.csr, &no.piv_row, &no.piv_col, &mag);
        self.stats.branch_risk = self.stats.branch_risk.max(u64::from(risk));
        let n = si.csr.n;
        // the shared S1 program serves only the structural sequence
        let is_static = s1v.is_none()
            && no.p == si.st.p
            && no.piv_row == si.st.piv_row
            && no.piv_col == si.st.piv_col;
        if no.static_steps < n {
            self.stats.fallbacks += 1;
        }
        if is_static {
            let (prog, tape) = si.s1();
            if self.s1_pending || !Arc::ptr_eq(&self.prog, prog) {
                self.set_prog(prog.clone(), tape.clone());
            }
        } else {
            let same = !self.s1_pending
                && self.prog.p == no.p
                && self.prog.piv_row == no.piv_row
                && self.prog.piv_col == no.piv_col;
            if !same {
                // Peak memory of a reorder: free the old tape before the new
                // program is built and the old program before the new tape is built, so old
                // and new are never alive together (unless shared, e.g. with the memo or the
                // attached kernels). Nothing reads `self.tape` while the placeholder is in.
                self.tape = Tape::empty();
                let prog = match si.program(&no.piv_row, &no.piv_col, no.p, si.budget()) {
                    Ok(prog) => prog,
                    Err(e) => {
                        // restore the tape of the program still installed: `Tape::of` is a
                        // pure function of it, as every installed tape is (`SymInner::tape`,
                        // `SymInner::s1`, the placeholder of `new`), so this is bit-identical
                        self.tape = Arc::new(Tape::of(&self.prog));
                        self.apply_neon();
                        return Err(e);
                    }
                };
                self.prog = prog.clone();
                let tape = si.tape(&prog);
                self.set_prog(prog, tape);
            }
        }
        self.apply_neon();
        self.last = ReorderInfo {
            static_steps: no.static_steps as u32,
            n: n as u32,
            p: no.p as u32,
            entries: self.prog.nent as u32,
        };
        let r = self.factor_iter(values, prm);
        if r.is_ok() {
            debug_assert!(
                (0..n).all(|s| self.lu[self.prog.diag[s] as usize].to_bits()
                    == (1.0 / no.piv_u[s]).to_bits()),
                "reorder engine and factorization disagree"
            );
        }
        r
    }

    pub fn factor_step(&mut self, values: &[f64], prm: PivotParams) -> Result<(), LuError> {
        self.ensure_prog();
        self.check_values(values);
        self.stats.factor_step += 1;
        // Step-factor reuse (bit-identical), T1/T2 only (T0 stays literal).
        // The step part, in the tape tier (`Tape::factor_step`, T2 bit-exact to it) and in the
        // loop tier (`loopk::factor(Part::Step)`), is a pure function of the `step_src` slots
        // of `values` and of `pivtol`: it reads `values` only through `ent_src[e]`, e < nb
        // (copy_step / a_of), and no prior buffer content (the loop tier zeroes its `acc` rows
        // per column before use and never uses a stale N-block U value, whose updates all hit
        // rows >= p = hi). It writes only `lu[..nb]` and `acc_l` (tape) or `lu[..nb]` (loop:
        // rows < p or columns < p). `factor_iter` writes only `lu[nb..]` (tape: targets d >= nb,
        // `validate_iter`; loop: `Part::Iter` computes rows and columns >= p only) and reads
        // the step block. Every other writer of `lu[..nb]`/`acc_l` clears `step_reuse`. So if
        // a successful factor_step stored its inputs (`step_reuse`, `acc_ok`) and the inputs
        // are bitwise equal, `lu[..nb]`/`acc_l` already hold the result: skip the copy and
        // factorization and make the same state changes as a recompute. Debug builds check it.
        let probe = self.tier == Tier::Tape && self.step_probe();
        if probe && self.step_cache.is_some() {
            return self.factor_step_cached(values, prm);
        }
        if probe && self.step_same(values, prm.pivtol) {
            self.step_hits += 1;
            self.step_miss = 0;
            #[cfg(debug_assertions)]
            self.debug_check_step_reuse(values, prm.pivtol);
            self.invalidate();
            self.acc_ok = true;
            self.step_reuse = true;
            return Ok(());
        }
        let r = self.factor_step_compute(values, prm);
        if r.is_ok() && probe {
            // `step_same` stored these inputs (any `invalidate` above cleared the flag)
            self.step_pivtol = prm.pivtol.to_bits();
            self.step_reuse = true;
        }
        r
    }

    /// `factor_step` with the multi-entry cache. The same invariant as the one-entry
    /// reuse: the step part is a pure function of the `step_src` slots and pivtol and writes
    /// only `lu[..nb]` and `acc_l`. An entry stores those inputs and outputs of a successful
    /// step factorization; a hit (full bitwise key compare) restores them (no copy when they
    /// are already in place: `cur` under `step_reuse`) and makes the state changes of a
    /// recompute. Misses count towards the probe pause like the one-entry reuse, with a
    /// streak bound scaled by the entry count (a cache filling up misses once per entry).
    fn factor_step_cached(&mut self, values: &[f64], prm: PivotParams) -> Result<(), LuError> {
        let mut c = self.step_cache.take().expect("cache present");
        let pb = prm.pivtol.to_bits();
        let h = self.step_src.hash(values, pb);
        let nb = self.prog.nb_start;
        let in_place = (self.step_reuse && self.acc_ok).then_some(c.cur).flatten();
        let src = &self.step_src;
        let found = in_place
            .filter(|&i| {
                let e = &c.ents[i];
                e.hash == h && e.pivtol == pb && src.equals(values, &e.key)
            })
            .map(|i| (i, false))
            .or_else(|| {
                c.ents
                    .iter()
                    .position(|e| e.hash == h && e.pivtol == pb && src.equals(values, &e.key))
                    .map(|i| (i, Some(i) != in_place))
            });
        c.clock += 1;
        if let Some((i, copy)) = found {
            let e = &mut c.ents[i];
            if copy {
                self.lu[..nb].copy_from_slice(&e.lu);
                self.acc_l.copy_from_slice(&e.acc);
            }
            e.used = c.clock;
            c.cur = Some(i);
            self.step_cache = Some(c);
            self.step_hits += 1;
            self.step_cache_hits += u64::from(copy);
            self.step_miss = 0;
            #[cfg(debug_assertions)]
            self.debug_check_step_reuse(values, prm.pivtol);
            self.invalidate();
            self.acc_ok = true;
            self.step_reuse = true;
            return Ok(());
        }
        if !c.ents.is_empty() {
            self.step_miss += 1;
            let max = STEP_MISS_MAX * c.cap as u32;
            if self.step_miss >= max {
                self.step_idle = STEP_IDLE;
                self.step_miss = max - 1;
            }
        }
        c.cur = None;
        let r = self.factor_step_compute(values, prm);
        if r.is_ok() {
            let i = if c.ents.len() < c.cap {
                c.ents.push(StepEnt::default());
                c.ents.len() - 1
            } else {
                // least recently used (ties: the lowest index)
                (0..c.ents.len())
                    .min_by_key(|&i| c.ents[i].used)
                    .expect("cap >= 2")
            };
            let e = &mut c.ents[i];
            e.hash = h;
            e.pivtol = pb;
            self.step_src.store(values, &mut e.key);
            e.lu.clear();
            e.lu.extend_from_slice(&self.lu[..nb]);
            e.acc.clear();
            e.acc.extend_from_slice(&self.acc_l);
            e.used = c.clock;
            c.cur = Some(i);
            self.step_reuse = true;
        }
        self.step_cache = Some(c);
        r
    }

    /// Whether this `factor_step` compares and stores its inputs: false during a pause after
    /// `STEP_MISS_MAX` consecutive misses (decks whose step matrix never repeats pay one
    /// counter update per step instead of a compare and a copy).
    #[inline]
    fn step_probe(&mut self) -> bool {
        if self.step_idle > 0 {
            self.step_idle -= 1;
            false
        } else {
            true
        }
    }

    /// Fused compare + store (one pass): stores the `step_src` slots of `values` into
    /// `step_vals` and returns whether the stored inputs were valid and bitwise equal to them
    /// with the same pivtol. A miss of a valid comparison counts towards the probe pause.
    fn step_same(&mut self, values: &[f64], pivtol: f64) -> bool {
        let diff = match &self.step_src {
            StepSrc::Range(a, b) => {
                let mut d = 0u64;
                for (s, v) in self.step_vals.iter_mut().zip(&values[*a..*b]) {
                    let x = v.to_bits();
                    d |= *s ^ x;
                    *s = x;
                }
                d
            }
            StepSrc::Gather(g) => {
                let mut d = 0u64;
                for (s, &k) in self.step_vals.iter_mut().zip(g) {
                    let x = values[k as usize].to_bits();
                    d |= *s ^ x;
                    *s = x;
                }
                d
            }
        };
        let valid = self.step_reuse && self.acc_ok;
        // stored now, but not yet the result of a successful factor_step with these inputs
        self.step_reuse = false;
        if !valid {
            return false;
        }
        if diff == 0 && self.step_pivtol == pivtol.to_bits() {
            return true;
        }
        self.step_miss += 1;
        if self.step_miss >= STEP_MISS_MAX {
            // pause; after it one probe stores, the next compares (one miss pauses again)
            self.step_idle = STEP_IDLE;
            self.step_miss = STEP_MISS_MAX - 1;
        }
        false
    }

    /// Debug check of a reuse hit: a recompute (T1 tape or loop tier) leaves bitwise the
    /// current `lu[..nb]` and `acc_l`.
    #[cfg(debug_assertions)]
    fn debug_check_step_reuse(&mut self, values: &[f64], pivtol: f64) {
        let nb = self.prog.nb_start;
        let (mut lu, mut acc, mut lw) = std::mem::take(&mut self.dbg_reuse);
        // clone_from reuses the capacity: no allocation after the first check
        lu.clone_from(&self.lu);
        acc.clone_from(&self.acc_l);
        let r = if self.prog.looped {
            lw.copy_from(&self.lw);
            loopk::factor(&self.prog, values, &mut lu, &mut lw, Part::Step, pivtol).map_err(|_| ())
        } else {
            self.tape.factor_step(values, &mut lu, &mut acc, pivtol)
        };
        debug_assert!(r.is_ok(), "step reuse: the recompute fails");
        let eq = |a: &[f64], b: &[f64]| a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits());
        debug_assert!(
            eq(&lu[..nb], &self.lu[..nb]) && eq(&acc, &self.acc_l),
            "step reuse: the recompute differs"
        );
        self.dbg_reuse = (lu, acc, lw);
    }

    fn factor_step_compute(&mut self, values: &[f64], prm: PivotParams) -> Result<(), LuError> {
        if self.prog.looped {
            return self.factor_loop(values, prm, Part::Step);
        }
        self.invalidate();
        let r = match self.tier {
            Tier::Ref => t0::factor_step(&self.prog, values, &mut self.lu, prm.pivtol),
            Tier::Tape => {
                let r = match kernels_of(&self.jit, &self.prog)
                    .and_then(|k| k.factor_step(values, &mut self.lu, &mut self.acc_l, prm.pivtol))
                {
                    Some(r) => r,
                    None => {
                        self.tape
                            .factor_step(values, &mut self.lu, &mut self.acc_l, prm.pivtol)
                    }
                };
                match r {
                    Ok(()) => Ok(()),
                    Err(()) => {
                        // exact error: the first failing step in step order (T0)
                        Err(
                            t0::factor_step(&self.prog, values, &mut self.lu, prm.pivtol)
                                .err()
                                .unwrap_or(u32::MAX),
                        )
                    }
                }
            }
        };
        match r {
            Ok(()) => {
                self.acc_ok = true;
                Ok(())
            }
            Err(step) => {
                self.invalidate();
                Err(self.internal_or(step))
            }
        }
    }

    fn internal_or(&self, step: u32) -> LuError {
        if step == u32::MAX {
            // T1 reported a pivot failure that T0 does not see: a tier mismatch (bug)
            debug_assert!(false, "T1 pivot failure not reproduced by T0");
            LuError::Pivot {
                step: 0,
                col: self.prog.piv_col.first().copied().unwrap_or(0),
            }
        } else {
            self.pivot_err(step)
        }
    }

    pub fn factor_iter(&mut self, values: &[f64], prm: PivotParams) -> Result<(), LuError> {
        self.ensure_prog();
        self.check_values(values);
        self.stats.factor_iter += 1;
        if self.prog.looped {
            return self.factor_loop(values, prm, Part::Iter);
        }
        match self.tier {
            Tier::Ref => {
                // T0: the literal full factorization (the precondition makes it equal to the
                // partial one; check mode detects a violation as a T0/T1 mismatch)
                self.factored = false;
                self.skip_ok = false;
                self.step_reuse = false;
                self.s_gen += 1;
                match t0::factor(&self.prog, values, &mut self.lu, prm.pivtol) {
                    Ok(()) => {
                        self.factored = true;
                        Ok(())
                    }
                    Err(step) => {
                        self.invalidate();
                        Err(self.pivot_err(step))
                    }
                }
            }
            Tier::Tape => {
                if !self.acc_ok {
                    self.factor_step(values, prm)?;
                    self.stats.factor_step -= 1;
                }
                self.factored = false;
                // T2 computes every column and leaves `aprev`/`changed` stale: skipping
                // is invalid after it, so the next T1 call computes every column and re-seeds
                // `aprev`; T1 alone keeps skipping
                let ncol = (self.prog.n - self.prog.p) as u64;
                let r = match kernels_of(&self.jit, &self.prog)
                    .and_then(|k| k.factor_iter(values, &mut self.lu, &self.acc_l, prm.pivtol))
                {
                    Some(r) => r.map(|()| (ncol, 0, false)),
                    None => self
                        .tape
                        .factor_iter(
                            values,
                            &mut self.lu,
                            &self.acc_l,
                            &mut self.aprev,
                            &mut self.changed,
                            self.skip_ok,
                            prm.pivtol,
                        )
                        .map(|(c, s)| (c, s, true)),
                };
                match r {
                    Ok((c, s, skip_ok)) => {
                        self.stats.cols_computed += c;
                        self.stats.cols_skipped += s;
                        self.factored = true;
                        self.skip_ok = skip_ok;
                        Ok(())
                    }
                    Err(()) => {
                        let step = t0::factor(&self.prog, values, &mut self.lu, prm.pivtol)
                            .err()
                            .unwrap_or(u32::MAX);
                        self.invalidate();
                        Err(self.internal_or(step))
                    }
                }
            }
        }
    }

    pub fn factor(&mut self, values: &[f64], prm: PivotParams) -> Result<(), LuError> {
        self.ensure_prog();
        self.check_values(values);
        if self.prog.looped {
            return self.factor_loop(values, prm, Part::Full);
        }
        self.invalidate();
        let r = match self.tier {
            Tier::Ref => t0::factor(&self.prog, values, &mut self.lu, prm.pivtol),
            Tier::Tape => match match kernels_of(&self.jit, &self.prog)
                .and_then(|k| k.factor(values, &mut self.lu, prm.pivtol))
            {
                Some(r) => r,
                None => self.tape.factor_full(values, &mut self.lu, prm.pivtol),
            } {
                Ok(()) => Ok(()),
                Err(()) => Err(t0::factor(&self.prog, values, &mut self.lu, prm.pivtol)
                    .err()
                    .unwrap_or(u32::MAX)),
            },
        };
        match r {
            Ok(()) => {
                self.factored = true;
                Ok(())
            }
            Err(step) => {
                self.invalidate();
                Err(self.internal_or(step))
            }
        }
    }

    fn nan_fill(b: &mut [f64]) {
        for v in b.iter_mut() {
            *v = fs_spec::NAN;
        }
    }

    pub fn solve(&mut self, b: &mut [f64]) {
        assert!(b.len() == self.prog.n, "b.len() != n");
        if !self.factored {
            Self::nan_fill(b);
            return;
        }
        match self.tier {
            _ if self.prog.looped => t0::solve(&self.prog, &self.lu, b, &mut self.y, &mut self.x),
            Tier::Ref => t0::solve(&self.prog, &self.lu, b, &mut self.y, &mut self.x),
            Tier::Tape => {
                let done = kernels_of(&self.jit, &self.prog)
                    .is_some_and(|k| k.solve(&self.lu, b, &mut self.y, &mut self.x));
                if !done {
                    self.tape.solve(&self.lu, b, &mut self.y, &mut self.x)
                }
            }
        }
    }

    /// `solve` with caller scratch `y`, `x` (length n + 1): the same operations, so the same
    /// bits, without touching this factorization's forward-reuse state (`solve_step` prefix).
    pub fn solve_scratch(&self, b: &mut [f64], y: &mut [f64], x: &mut [f64]) {
        assert!(b.len() == self.prog.n, "b.len() != n");
        if !self.factored {
            Self::nan_fill(b);
            return;
        }
        match self.tier {
            _ if self.prog.looped => t0::solve(&self.prog, &self.lu, b, y, x),
            Tier::Ref => t0::solve(&self.prog, &self.lu, b, y, x),
            Tier::Tape => {
                let done =
                    kernels_of(&self.jit, &self.prog).is_some_and(|k| k.solve(&self.lu, b, y, x));
                if !done {
                    self.tape.solve(&self.lu, b, y, x)
                }
            }
        }
    }

    pub fn solve_step(&mut self, b_step: &[f64]) {
        assert!(b_step.len() == self.prog.n, "b.len() != n");
        // region S must be valid: after factor_step (acc_ok) or a full factorization
        if !(self.acc_ok || self.factored) {
            self.fwd_gen = 0;
            return;
        }
        if self.tier == Tier::Tape && !self.prog.looped {
            let done = kernels_of(&self.jit, &self.prog).is_some_and(|k| {
                k.solve_step(&self.lu, b_step, &mut self.y, &self.x, &mut self.fwd_acc)
            });
            if !done {
                self.tape
                    .solve_step(&self.lu, b_step, &mut self.y, &self.x, &mut self.fwd_acc)
            }
        }
        self.fwd_gen = self.s_gen;
    }

    pub fn solve_iter(&mut self, b: &mut [f64]) {
        assert!(b.len() == self.prog.n, "b.len() != n");
        if !self.factored {
            Self::nan_fill(b);
            return;
        }
        match self.tier {
            _ if self.prog.looped => t0::solve(&self.prog, &self.lu, b, &mut self.y, &mut self.x),
            Tier::Ref => t0::solve(&self.prog, &self.lu, b, &mut self.y, &mut self.x),
            Tier::Tape => {
                let k = kernels_of(&self.jit, &self.prog);
                if self.fwd_gen == self.s_gen {
                    let done = k.is_some_and(|k| {
                        k.solve_iter(&self.lu, b, &mut self.y, &mut self.x, &self.fwd_acc)
                    });
                    if !done {
                        self.tape
                            .solve_iter(&self.lu, b, &mut self.y, &mut self.x, &self.fwd_acc)
                    }
                } else {
                    let done = k.is_some_and(|k| k.solve(&self.lu, b, &mut self.y, &mut self.x));
                    if !done {
                        self.tape.solve(&self.lu, b, &mut self.y, &mut self.x)
                    }
                }
            }
        }
    }

    /// G17 pivot-move indicator: the reciprocal pivots (`1 / U(k,k)`, step order)
    /// of the current factors into `out`.
    pub fn rpivots(&self, out: &mut Vec<f64>) {
        out.clear();
        out.extend(self.prog.diag.iter().map(|&d| self.lu[d as usize]));
    }
    /// G17 pivot-move indicator: some reciprocal pivot of the current factors
    /// differs from `base` (from [`Numeric::rpivots`]) by more than a factor `t` either way, or
    /// is NaN, or `base` has another length. The factors are bitwise equal in every tier, so is
    /// the indicator.
    pub fn pivots_moved(&self, base: &[f64], t: f64) -> bool {
        base.len() != self.prog.diag.len()
            || self.prog.diag.iter().zip(base).any(|(&d, &b)| {
                let (c, b) = (self.lu[d as usize].abs(), b.abs());
                !(c <= t * b && b <= t * c)
            })
    }
    /// Transposed solve with the current factors (`t0::solve_transposed`, every tier: it reads
    /// only the factors, which are bitwise equal in every tier); NaN without a factorization.
    pub fn solve_transposed_scratch(&self, c: &mut [f64], y: &mut [f64], x: &mut [f64]) {
        assert!(c.len() == self.prog.n, "c.len() != n");
        if !self.factored {
            Self::nan_fill(c);
            return;
        }
        t0::solve_transposed(&self.prog, &self.lu, c, y, x)
    }
    pub fn factor_values(&self) -> &[f64] {
        &self.lu[..self.prog.nent]
    }
    pub fn factor_entries(&self) -> Vec<(u32, u32, f64)> {
        (0..self.prog.nent)
            .map(|e| (self.prog.ent_row[e], self.prog.ent_col[e], self.lu[e]))
            .collect()
    }
}

//! Structure cache of the simulations of one run (`.step` reuse): the sparse S1
//! analysis ([`fs_lu::Symbolic`]) keyed by exactly the inputs it reads, so every `.step` point
//! with the same matrix pattern shares one analysis, its static program and tape, and (via the
//! analysis's reorder program memo, on from the first shared use) the programs and tapes of the
//! numeric reorders.
//!
//! Bitwise neutral by construction: an entry is used only when every input of the pure function
//! that made it compares EQUAL (no hash keys: `fs_ir::hash_structure` omits device level and
//! version); `verify` (fs-cli: `FS_STEPCACHE_VERIFY=1`) recomputes every hit and panics on
//! a difference. Memory bound: [`SYM_CAP`] analyses (LRU), [`MEMO_CAP`] reorder programs each.
//! Owned by the caller (next to [`crate::JitCaches`]); clones share the cache.

use std::sync::{Arc, Mutex};

use fs_lu as lu;

/// Analyses kept (LRU). A `.step` run whose points share one pattern needs 1.
pub const SYM_CAP: usize = 4;
/// Reorder programs kept per analysis (LRU; an external .step deck needed 3 real permutations + 1 complex).
pub const MEMO_CAP: usize = 6;

/// Every input of `lu::Symbolic::analyze_s1_loop`.
#[derive(Clone, Debug, PartialEq)]
struct SymKey {
    pattern: lu::Pattern,
    lphase: lu::LPhase,
    max_fma: u64,
    s1: lu::S1Order,
    loop_fma: u64,
}

#[derive(Debug, Default)]
struct Inner {
    /// The `bool`: no simulation has used it yet ([`StepCache::no_simulation`]).
    syms: Vec<(SymKey, lu::Symbolic, bool)>,
    stats: StepCacheStats,
}

/// Hit counters ([`StepCache::stats`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StepCacheStats {
    pub sym_hits: u64,
    pub sym_misses: u64,
}

/// See the module docs.
#[derive(Clone, Debug, Default)]
pub struct StepCache {
    inner: Arc<Mutex<Inner>>,
    verify: bool,
}

impl StepCache {
    /// An empty cache; `verify`: recompute every hit and assert equality.
    pub fn new(verify: bool) -> StepCache {
        StepCache {
            inner: Arc::default(),
            verify,
        }
    }

    pub fn stats(&self) -> StepCacheStats {
        self.lock().stats
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// What was planned until now was only looked at: the first simulation that uses one of its
    /// analyses is a single one, as if it had made it.
    pub fn no_simulation(&self) {
        for e in &mut self.lock().syms {
            e.2 = true;
        }
    }

    /// `lu::Symbolic::analyze_s1_loop(pattern, lphase, max_fma, s1, loop_fma)`, shared with
    /// earlier calls on equal inputs. Errors are not cached (the call is repeated).
    pub(crate) fn symbolic(
        &self,
        pattern: &lu::Pattern,
        lphase: lu::LPhase,
        max_fma: u64,
        s1: lu::S1Order,
        loop_fma: u64,
    ) -> Result<lu::Symbolic, lu::LuError> {
        let analyze = || lu::Symbolic::analyze_s1_loop(pattern, lphase, max_fma, s1, loop_fma);
        let same = |k: &SymKey| {
            k.lphase == lphase
                && k.max_fma == max_fma
                && k.s1 == s1
                && k.loop_fma == loop_fma
                && k.pattern == *pattern
        };
        let hit = {
            let mut g = self.lock();
            let k = g.syms.iter().position(|(k, ..)| same(k));
            match k {
                Some(k) => {
                    let mut e = g.syms.remove(k);
                    let hit = (e.1.clone(), std::mem::take(&mut e.2));
                    g.syms.push(e);
                    g.stats.sym_hits += 1;
                    Some(hit)
                }
                None => None,
            }
        };
        if let Some((s, first)) = hit {
            // a second simulation shares the analysis: from now on its reorder programs are
            // kept (a single simulation keeps today's memory footprint)
            if !first {
                s.enable_memo(MEMO_CAP, self.verify);
            }
            if self.verify {
                let fresh = analyze()?;
                assert!(
                    fresh.same_analysis(&s),
                    "fs-core stepcache: cached S1 analysis != fresh analysis"
                );
            }
            return Ok(s);
        }
        let s = analyze()?;
        let mut g = self.lock();
        g.stats.sym_misses += 1;
        if g.syms.len() >= SYM_CAP {
            g.syms.remove(0);
        }
        g.syms.push((
            SymKey {
                pattern: pattern.clone(),
                lphase,
                max_fma,
                s1,
                loop_fma,
            },
            s.clone(),
            false,
        ));
        Ok(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pat(entries: &[(u32, u32)], nl: &[bool]) -> lu::Pattern {
        lu::Pattern {
            n: 3,
            entries: entries.to_vec(),
            nonlinear_row: nl.to_vec(),
            nonlinear_col: nl.to_vec(),
        }
    }

    /// The analysis of a memory estimate is reused, but a single simulation after it keeps no
    /// reorder programs; the second one does.
    #[test]
    fn an_estimate_is_no_simulation() {
        let c = StepCache::new(true);
        let p = pat(&[(0, 0), (1, 1), (2, 2)], &[false; 3]);
        let keeps = |c: &StepCache| {
            let s = c.symbolic(&p, lu::LPhase::All, 1000, lu::S1Order::default(), 0);
            s.unwrap().memo_on()
        };
        assert!(!keeps(&c));
        c.no_simulation();
        assert!(!keeps(&c), "one simulation");
        assert!(keeps(&c), "two");
        assert_eq!(c.stats().sym_misses, 1);
    }

    /// A hit requires every input of the analysis to compare EQUAL (no structure hash):
    /// a pattern of the same size and entry count but other positions, other nonlinear flags
    /// (what a device level/version or temperature-gated internal node changes),
    /// and every other analysis input each miss; equal inputs hit and the verify mode accepts.
    #[test]
    fn hits_only_on_equal_inputs() {
        let c = StepCache::new(true);
        let diag = [(0, 0), (1, 1), (2, 2), (0, 1), (1, 0)];
        let moved = [(0, 0), (1, 1), (2, 2), (1, 2), (2, 1)];
        let base = pat(&diag, &[false, false, false]);
        let (lp, s1) = (lu::LPhase::All, lu::S1Order::default());
        // a G14 budget the 3x3 factor fits in (0 would reject every program as too large)
        const M: u64 = 1000;
        c.symbolic(&base, lp, M, s1, 0).unwrap();
        c.symbolic(&base.clone(), lp, M, s1, 0).unwrap();
        assert_eq!(
            c.stats(),
            StepCacheStats {
                sym_hits: 1,
                sym_misses: 1
            }
        );
        let others = [
            (pat(&moved, &[false, false, false]), lp, M, 0),
            (pat(&diag, &[true, false, false]), lp, M, 0),
            (base.clone(), lu::LPhase::Capped(4), M, 0),
            (base.clone(), lp, 2 * M, 0),
            (base.clone(), lp, M, 1000),
        ];
        for (i, (p, lp, max_fma, loop_fma)) in others.iter().enumerate() {
            // fresh cache per variant (SYM_CAP would evict the base entry otherwise)
            let c = StepCache::new(true);
            c.symbolic(&base, lu::LPhase::All, M, s1, 0).unwrap();
            c.symbolic(p, *lp, *max_fma, s1, *loop_fma).unwrap();
            assert_eq!(c.stats().sym_hits, 0, "variant {i} must miss");
        }
    }
}

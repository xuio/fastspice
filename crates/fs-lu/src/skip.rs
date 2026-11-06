//! Column skipping of the iteration program, shared by
//! T1 (`tape.rs`) and T2 (fs-jit): one table-driven pass decides, before any arithmetic, which N
//! columns a `factor_iter` call computes, and records the inputs for the next call.
//!
//! Rule: column `jj` is computed iff skipping is invalid, one of its inputs (the `values` slots
//! of its N-block entries) differs bitwise from the previous call, or one of the earlier N
//! columns it reads (its U rows in the N block: every L entry its pairs read lies in such a
//! column, the k < p part is the step-constant `acc_L` prefix) is computed in this call.
//! `changed[jj]` = computed. A skipped column's inputs and every value it reads are bitwise
//! those of its last computation, so its stored values are what the computation would give
//! (induction over the calls since skipping became valid); computing more columns than needed
//! is always exact. The decision depends on the inputs only, never on computed values, so it
//! runs as one pass ahead of the arithmetic, and the column bodies test one flag.
//!
//! Dependencies are reduced: since `need` is monotone along dependency paths, a dependency `d`
//! of `jj` that is also a dependency of another dependency `d2` of `jj` is implied
//! (`need[d] => need[d2] => need[jj]`) and dropped. Only edges with a two-step path through the
//! ORIGINAL lists are removed, so every reachability is kept (induction on `jj - d`).
//!
//! State layout (`ProgramExport` buffer contract, the same for every executor so a `Numeric`
//! can switch between them with skipping valid): `aprev[e - nb_start]` holds the last input of
//! N-block entry `e` (entries with a values slot only); `changed` is rewritten by every call
//! before it is read (dependencies are earlier columns of the same call).

use crate::ProgramExport;
use crate::pattern::NONE;

/// The skip tables of one program.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IterSkip {
    /// Per input k: its `values` slot.
    slot: Vec<u32>,
    /// Per input k: its `aprev` index (`e - nb_start`).
    apx: Vec<u32>,
    /// Per input k: its N column.
    col: Vec<u32>,
    /// Reduced dependencies `(jj, d)`, `d < jj`, jj ascending.
    dep: Vec<(u32, u32)>,
    /// Per column jj: its inputs `ibeg[jj]..ibeg[jj + 1]` and its dependencies
    /// `dep[dbeg[jj]..dbeg[jj + 1]]` (both tables are in column order).
    ibeg: Vec<u32>,
    dbeg: Vec<u32>,
    ncol: usize,
    /// Length bounds checked by `run`.
    nslots_min: usize,
    naprev: usize,
}

impl IterSkip {
    /// Tables from the program's column structure (the fields of [`ProgramExport`]; the
    /// internal program has the same fields).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn build(
        n: usize,
        p: usize,
        nb_start: usize,
        col_beg: &[u32],
        col_ent: &[u32],
        ent_row: &[u32],
        ent_src: &[u32],
        nslots_min: usize,
    ) -> IterSkip {
        let ncol = n - p;
        let mut slot = Vec::new();
        let mut col = Vec::new();
        let mut apx = Vec::new();
        let mut deps: Vec<Vec<u32>> = Vec::with_capacity(ncol);
        for j in p..n {
            let jj = (j - p) as u32;
            let mut d = Vec::new();
            for q in col_beg[j] as usize..col_beg[j + 1] as usize {
                let e = col_ent[q] as usize;
                if e < nb_start {
                    continue;
                }
                let i = ent_row[e] as usize;
                if i < j {
                    d.push((i - p) as u32);
                }
                if ent_src[e] != NONE {
                    slot.push(ent_src[e]);
                    apx.push((e - nb_start) as u32);
                    col.push(jj);
                }
            }
            deps.push(d);
        }
        let dep = reduce(&deps)
            .into_iter()
            .enumerate()
            .flat_map(|(jj, d)| d.into_iter().map(move |x| (jj as u32, x)))
            .collect::<Vec<(u32, u32)>>();
        let starts = |keys: &mut dyn Iterator<Item = u32>| {
            let mut b = vec![0u32; ncol + 1];
            for c in keys {
                b[c as usize + 1] += 1;
            }
            for i in 0..ncol {
                b[i + 1] += b[i];
            }
            b
        };
        let ibeg = starts(&mut col.iter().copied());
        let dbeg = starts(&mut dep.iter().map(|x| x.0));
        let s = IterSkip {
            slot,
            apx,
            col,
            dep,
            ibeg,
            dbeg,
            ncol,
            nslots_min,
            naprev: ent_row.len() - nb_start,
        };
        s.validate();
        s
    }

    /// Tables of an exported program (fs-jit; equal to the tape's for the same program).
    pub fn from_program(pr: &ProgramExport) -> IterSkip {
        IterSkip::build(
            pr.n,
            pr.p,
            pr.nb_start,
            &pr.col_beg,
            &pr.col_ent,
            &pr.ent_row,
            &pr.ent_src,
            pr.nslots_min,
        )
    }

    /// Every table index is in bounds of the buffer contract (`run` relies on it).
    fn validate(&self) {
        assert!(self.slot.len() == self.col.len() && self.apx.len() == self.slot.len());
        assert!(self.apx.iter().all(|&a| (a as usize) < self.naprev));
        assert!(self.slot.iter().all(|&s| (s as usize) < self.nslots_min));
        assert!(self.col.iter().all(|&c| (c as usize) < self.ncol));
        assert!(
            self.dep
                .iter()
                .all(|&(j, d)| d < j && (j as usize) < self.ncol)
        );
        assert!(self.dep.windows(2).all(|w| w[0].0 <= w[1].0));
        assert!(self.col.windows(2).all(|w| w[0] <= w[1]));
        assert!(self.ibeg.len() == self.ncol + 1 && self.dbeg.len() == self.ncol + 1);
        assert!(self.ibeg[self.ncol] as usize == self.slot.len());
        assert!(self.dbeg[self.ncol] as usize == self.dep.len());
        assert!(self.ibeg.windows(2).all(|w| w[0] <= w[1]));
        assert!(self.dbeg.windows(2).all(|w| w[0] <= w[1]));
    }

    pub fn n_inputs(&self) -> usize {
        self.slot.len()
    }

    pub fn n_deps(&self) -> usize {
        self.dep.len()
    }

    /// Decide the columns of one `factor_iter` call: `changed[jj]` = column `jj` is computed;
    /// `aprev` = this call's inputs. Returns the number of computed columns.
    pub fn run(
        &self,
        values: &[f64],
        aprev: &mut [f64],
        changed: &mut [bool],
        skip_valid: bool,
    ) -> u64 {
        assert!(values.len() >= self.nslots_min);
        assert!(aprev.len() >= self.naprev && changed.len() == self.ncol);
        if !skip_valid {
            changed.fill(true);
            for (&x, &s) in self.apx.iter().zip(&self.slot) {
                // SAFETY: s < nslots_min <= values.len(), x < naprev <= aprev.len() (validate,
                // asserts above)
                unsafe { *aprev.get_unchecked_mut(x as usize) = *values.get_unchecked(s as usize) };
            }
            return self.ncol as u64;
        }
        // column by column, the flag in a register: one store per column, no read-modify-write
        // of the byte flags (on the M4 a store-then-reload chain through `changed` costs more
        // than the whole test)
        let mut comp = 0u64;
        for jj in 0..self.ncol {
            let mut need = false;
            // SAFETY: ibeg/dbeg are monotone with ibeg[ncol] == slot.len() == apx.len() and
            // dbeg[ncol] == dep.len(); s < nslots_min <= values.len(), apx < naprev <=
            // aprev.len(), d < jj < ncol == changed.len() (validate, asserts above)
            unsafe {
                let (i0, i1) = (
                    *self.ibeg.get_unchecked(jj) as usize,
                    *self.ibeg.get_unchecked(jj + 1) as usize,
                );
                for k in i0..i1 {
                    let v = *values.get_unchecked(*self.slot.get_unchecked(k) as usize);
                    let a = aprev.get_unchecked_mut(*self.apx.get_unchecked(k) as usize);
                    need |= v.to_bits() != a.to_bits();
                    *a = v;
                }
                let (q0, q1) = (
                    *self.dbeg.get_unchecked(jj) as usize,
                    *self.dbeg.get_unchecked(jj + 1) as usize,
                );
                for q in q0..q1 {
                    need |= *changed.get_unchecked(self.dep.get_unchecked(q).1 as usize);
                }
                *changed.get_unchecked_mut(jj) = need;
            }
            comp += need as u64;
        }
        comp
    }
}

/// Transitive reduction of the dependency lists (module docs), bounded: a column whose
/// candidate scan would exceed `16 * (deps + 1)` list entries keeps its list (always correct).
/// Lists come back ascending and deduplicated.
fn reduce(deps: &[Vec<u32>]) -> Vec<Vec<u32>> {
    let mut mark = vec![u32::MAX; deps.len()];
    deps.iter()
        .enumerate()
        .map(|(jj, d)| {
            let mut v = d.clone();
            let work: usize = d.iter().map(|&x| deps[x as usize].len()).sum();
            if d.len() >= 2 && work <= 16 * (d.len() + 1) {
                for &x in d {
                    for &y in &deps[x as usize] {
                        mark[y as usize] = jj as u32;
                    }
                }
                v.retain(|&x| mark[x as usize] != jj as u32);
            }
            v.sort_unstable();
            v.dedup();
            v
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `run` follows the rule of the module docs with the FULL dependency lists, over a
    /// sequence of calls on random programs (inputs changing at random, skipping valid or not).
    #[test]
    fn run_follows_the_rule() {
        let mut seed = 777u64;
        let mut rnd = |m: u64| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) % m
        };
        for _ in 0..200 {
            let n = 1 + rnd(10) as usize;
            let nslots = 1 + rnd(12) as usize;
            let (mut col_beg, mut col_ent, mut ent_row, mut ent_src) =
                (vec![0u32], vec![], vec![], vec![]);
            for j in 0..n {
                for i in 0..n {
                    if i == j || rnd(3) == 0 {
                        col_ent.push(ent_row.len() as u32);
                        ent_row.push(i as u32);
                        ent_src.push(if rnd(4) == 0 {
                            NONE
                        } else {
                            rnd(nslots as u64) as u32
                        });
                    }
                }
                col_beg.push(col_ent.len() as u32);
            }
            let sk = IterSkip::build(n, 0, 0, &col_beg, &col_ent, &ent_row, &ent_src, nslots);
            let mut values: Vec<f64> = (0..nslots).map(|i| i as f64).collect();
            let mut aprev = vec![0.0; ent_row.len()];
            let mut changed = vec![false; n];
            let mut old: Vec<f64> = Vec::new();
            for call in 0..6 {
                let valid = call > 0 && rnd(5) != 0;
                for v in values.iter_mut() {
                    if rnd(3) == 0 {
                        *v += 1.0;
                    }
                }
                // reference: inputs of column j are its entries with a slot (column order)
                let mut want = vec![false; n];
                let mut k = 0;
                for j in 0..n {
                    let mut need = !valid;
                    for q in col_beg[j] as usize..col_beg[j + 1] as usize {
                        let e = col_ent[q] as usize;
                        let i = ent_row[e] as usize;
                        if i < j && want[i] {
                            need = true;
                        }
                        if ent_src[e] != NONE {
                            if valid && values[ent_src[e] as usize] != old[k] {
                                need = true;
                            }
                            k += 1;
                        }
                    }
                    want[j] = need;
                }
                let comp = sk.run(&values, &mut aprev, &mut changed, valid);
                assert_eq!(changed, want);
                assert_eq!(comp, want.iter().filter(|&&c| c).count() as u64);
                old.clear();
                for e in 0..ent_row.len() {
                    if ent_src[e] != NONE {
                        assert_eq!(aprev[e], values[ent_src[e] as usize]);
                    }
                }
                for j in 0..n {
                    for q in col_beg[j] as usize..col_beg[j + 1] as usize {
                        let e = col_ent[q] as usize;
                        if ent_src[e] != NONE {
                            old.push(values[ent_src[e] as usize]);
                        }
                    }
                }
            }
        }
    }

    /// The reduced lists give the same computed set as the full lists for every input pattern
    /// (exhaustive over small random DAGs).
    #[test]
    fn reduction_keeps_the_computed_set() {
        let mut seed = 12345u64;
        let mut rnd = |m: u64| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) % m
        };
        for _ in 0..300 {
            let nc = 1 + rnd(12) as usize;
            let deps: Vec<Vec<u32>> = (0..nc)
                .map(|j| (0..j as u32).filter(|_| rnd(3) == 0).collect())
                .collect();
            let red = reduce(&deps);
            for mask in 0u32..(1 << nc) {
                let need = |l: &[Vec<u32>]| {
                    let mut nd = vec![false; nc];
                    for j in 0..nc {
                        nd[j] = mask >> j & 1 == 1 || l[j].iter().any(|&d| nd[d as usize]);
                    }
                    nd
                };
                assert_eq!(need(&deps), need(&red), "deps {deps:?} mask {mask:b}");
            }
        }
    }
}

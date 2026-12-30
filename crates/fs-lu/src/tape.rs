//! T1: the LU program as a compact tape (LU-FINDINGS 4). Bitwise equal to T0.
//!
//! Exact transformations used:
//! - **Copy then ops.** `lu` is a copy of the inputs (memcpy for the static layout), fill cells
//!   are set to +0.0, so every entry computes `lu[e] - acc` and fill is `0.0 - acc` without a
//!   separate kind. An upper entry without pairs keeps A and needs no op.
//! - **Shape grouping.** Ops are scheduled greedily over the dependency DAG: each round emits all
//!   ready ops of the most populated shape (op kind, pair count) as one run, executed by a
//!   fixed-shape kernel (const-generic pair count, no data-dependent trip counts). Ops inside a
//!   run are mutually independent. Any order respecting the dependencies gives identical bits.
//! - **Padding.** Pair counts above `MAXP` are padded to a multiple of 4 with the zero cell
//!   (`fma(+0, +0, acc) == acc` because acc is never -0.0).
//! - **Pivot check.** One early-exit branch per pivot. On a failure the caller re-runs T0 to
//!   report the first failing step exactly (the schedule may meet another failing pivot first).
//! - **Partial refactorization.** The step tape computes region S and the `acc_L` prefixes
//!   (k < p) of the N block; the iteration program continues each N-block entry from its prefix,
//!   per N column, skipping a column when its inputs are bitwise unchanged and none of the N
//!   columns it reads is computed in the same call (one table pass ahead of the arithmetic,
//!   `skip.rs`, shared with T2).
//!
//! - **Contiguous-x records (S2-2).** A BIG factor record whose x indices are stride-1
//!   (`x[q] = x0 + q`) stores `x0` once and only the a indices, without padding: the same pairs
//!   in the same FMA order, and the dropped padding pairs are exact no-ops (see `dot_var_from`).
//!
//! Memory safety: every index stored in a tape is validated against the array lengths it is
//! used with when the tape is built (`Tape::build`, `validate`), and the executors check those
//! lengths before running the unchecked kernels.

use std::collections::{BTreeMap, VecDeque};

use crate::pattern::NONE;
use crate::pivot_ok;
use crate::program::{Program, ix};
use crate::skip::IterSkip;

/// Largest pair count with its own fixed-shape kernel.
const MAXP: usize = 8;
const BIG: u32 = 255;
/// Flag bit in the pair-count word of a BIG record: contiguous-x layout
/// `[.., m | CONTIG, x0, a_0 .. a_{m-1}]` (factor sequences only, `Seq::contig`).
const CONTIG: u32 = 1 << 31;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Op {
    /// lu[d] = lu[d] - acc
    U = 0,
    /// u = lu[d] - acc; check; lu[d] = 1/u
    D = 1,
    /// lu[d] = (lu[d] - acc) * lu[g]
    L = 2,
    /// out[d] = acc (acc_L prefix; operands lu x lu or lu x y)
    Acc = 3,
    /// y[d] = y[d] - acc(lu, y)
    F = 4,
    /// x[d] = (y[d] - acc(lu, x)) * lu[g]
    B = 5,
    /// Iteration ops (N block, `factor_iter`): `a = aprev[ka]`, `acc` starts at
    /// `acc_l[d - nb]`, the op runs iff `changed[jj]` (record `[d, (g), ka, jj, pairs]`).
    /// lu[d] = a - acc
    IU = 6,
    /// u = a - acc; check; lu[d] = 1/u
    ID = 7,
    /// lu[d] = (a - acc) * lu[g]
    IL = 8,
}

impl Op {
    fn has_g(self) -> bool {
        matches!(self, Op::L | Op::B | Op::IL)
    }
    fn is_iter(self) -> bool {
        matches!(self, Op::IU | Op::ID | Op::IL)
    }
}

#[derive(Clone, Copy, Debug)]
struct Run {
    op: Op,
    /// Pairs per record, or BIG (record carries its padded count).
    np: u32,
    count: u32,
    off: u32,
}

/// A scheduled op sequence.
#[derive(Clone, Debug, Default)]
struct Seq {
    runs: Vec<Run>,
    rec: Vec<u32>,
    /// BIG records may use the contiguous-x layout (only sequences executed by `run_factor`).
    contig: bool,
}

/// Scheduler input: one item per op (target `d`, `g`, operand pairs, dependencies on earlier
/// items), stored flat (a reorder point builds tens of thousands of items; per-item vectors made
/// the allocator a large share of the build).
struct Items {
    op: Vec<Op>,
    d: Vec<u32>,
    g: Vec<u32>,
    pbeg: Vec<u32>,
    pairs: Vec<(u32, u32)>,
    dbeg: Vec<u32>,
    deps: Vec<u32>,
    /// Iteration ops: (ka, jj) per item (empty for the other programs).
    kj: Vec<(u32, u32)>,
}

impl Items {
    fn new() -> Items {
        Items {
            op: Vec::new(),
            d: Vec::new(),
            g: Vec::new(),
            pbeg: vec![0],
            pairs: Vec::new(),
            dbeg: vec![0],
            deps: Vec::new(),
            kj: Vec::new(),
        }
    }
    fn len(&self) -> usize {
        self.op.len()
    }
    fn pairs(&self, id: usize) -> &[(u32, u32)] {
        &self.pairs[self.pbeg[id] as usize..self.pbeg[id + 1] as usize]
    }
    fn deps(&self, id: usize) -> &[u32] {
        &self.deps[self.dbeg[id] as usize..self.dbeg[id + 1] as usize]
    }
    /// Close the item whose pairs and dependencies were pushed since the last `finish`
    /// (dependencies sorted ascending, duplicates removed).
    fn finish(&mut self, op: Op, d: u32, g: u32) {
        let b = *self.dbeg.last().expect("dbeg") as usize;
        self.deps[b..].sort_unstable();
        let mut w = b;
        for r in b..self.deps.len() {
            if w == b || self.deps[r] != self.deps[w - 1] {
                self.deps[w] = self.deps[r];
                w += 1;
            }
        }
        self.deps.truncate(w);
        self.op.push(op);
        self.d.push(d);
        self.g.push(g);
        self.pbeg.push(ix(self.pairs.len()));
        self.dbeg.push(ix(self.deps.len()));
    }
}

fn class(np: usize) -> u32 {
    if np <= MAXP { np as u32 } else { BIG }
}

/// A BIG record whose x indices are stride-1 (stored in the contiguous-x layout).
fn contig_x(pairs: &[(u32, u32)]) -> bool {
    class(pairs.len()) == BIG
        && pairs
            .windows(2)
            .all(|w| w[0].1.checked_add(1) == Some(w[1].1))
}

/// Greedy shape-grouping scheduler. Deterministic: largest bucket first, ties by smallest key;
/// items inside a run in ascending id.
fn schedule(items: &Items, zero_a: u32, zero_x: u32, sticky: bool, contig: bool) -> Seq {
    let m = items.len();
    let mut indeg = vec![0u32; m];
    let mut succ_beg = vec![0u32; m + 1];
    for id in 0..m {
        for &d in items.deps(id) {
            succ_beg[d as usize + 1] += 1;
        }
    }
    for i in 0..m {
        succ_beg[i + 1] += succ_beg[i];
    }
    let mut succ = vec![0u32; succ_beg[m] as usize];
    let mut fill = succ_beg.clone();
    for id in 0..m {
        indeg[id] = items.deps(id).len() as u32;
        for &d in items.deps(id) {
            succ[fill[d as usize] as usize] = id as u32;
            fill[d as usize] += 1;
        }
    }
    let key = |id: usize| ((items.op[id] as u32) << 8) | class(items.pairs(id).len());
    let mut buckets: BTreeMap<u32, VecDeque<u32>> = BTreeMap::new();
    for id in 0..m {
        if indeg[id] == 0 {
            buckets.entry(key(id)).or_default().push_back(id as u32);
        }
    }
    // the record size of every item is known up front: allocate `rec` once, exactly (a
    // growing vector's doubling slack and reallocation copies set the peak memory of a large
    // program's build)
    let rec_len: usize = (0..m)
        .map(|id| {
            let (op, np) = (items.op[id], items.pairs(id).len());
            let fixed = 1 + op.has_g() as usize + 2 * op.is_iter() as usize;
            if contig && contig_x(items.pairs(id)) {
                fixed + 2 + np
            } else if class(np) == BIG {
                fixed + 1 + 2 * np.div_ceil(4) * 4
            } else {
                fixed + 2 * np
            }
        })
        .sum();
    let mut seq = Seq {
        runs: Vec::new(),
        rec: Vec::with_capacity(rec_len),
        contig,
    };
    let mut done = 0usize;
    let mut ids: Vec<u32> = Vec::new();
    while done < m {
        let (&k, _) = buckets
            .iter()
            .max_by(|a, b| a.1.len().cmp(&b.1.len()).then(b.0.cmp(a.0)))
            .expect("DAG has a ready op");
        ids.clear();
        if sticky {
            // keep the shape while any op of it is ready, including ops made ready by this run
            // (the run is then a dependency-respecting sequence, not an independent set)
            while let Some(id) = buckets.get_mut(&k).and_then(|q| q.pop_front()) {
                ids.push(id);
                for q in succ_beg[id as usize]..succ_beg[id as usize + 1] {
                    let s = succ[q as usize] as usize;
                    indeg[s] -= 1;
                    if indeg[s] == 0 {
                        buckets.entry(key(s)).or_default().push_back(s as u32);
                    }
                }
            }
            buckets.remove(&k);
        } else {
            ids.extend(buckets.remove(&k).expect("bucket"));
            ids.sort_unstable();
            for &id in &ids {
                for q in succ_beg[id as usize]..succ_beg[id as usize + 1] {
                    let s = succ[q as usize] as usize;
                    indeg[s] -= 1;
                    if indeg[s] == 0 {
                        buckets.entry(key(s)).or_default().push_back(s as u32);
                    }
                }
            }
        }
        let op = items.op[ids[0] as usize];
        let np = k & 0xff;
        let off = ix(seq.rec.len());
        for &id in &ids {
            let id = id as usize;
            let pairs = items.pairs(id);
            seq.rec.push(items.d[id]);
            if op.has_g() {
                seq.rec.push(items.g[id]);
            }
            if op.is_iter() {
                let (ka, jj) = items.kj[id];
                seq.rec.push(ka);
                seq.rec.push(jj);
            }
            if np == BIG && contig && contig_x(pairs) {
                assert!(pairs.len() < CONTIG as usize, "tape: record too long");
                seq.rec.push(pairs.len() as u32 | CONTIG);
                seq.rec.push(pairs[0].1);
                seq.rec.extend(pairs.iter().map(|&(a, _)| a));
                continue;
            }
            let padded = if np == BIG {
                assert!(pairs.len() < CONTIG as usize, "tape: record too long");
                let p4 = pairs.len().div_ceil(4) * 4;
                seq.rec.push(p4 as u32);
                p4
            } else {
                pairs.len()
            };
            for q in 0..padded {
                let (a, x) = pairs.get(q).copied().unwrap_or((zero_a, zero_x));
                seq.rec.push(a);
                seq.rec.push(x);
            }
        }
        seq.runs.push(Run {
            op,
            np,
            count: ids.len() as u32,
            off,
        });
        done += ids.len();
    }
    debug_assert_eq!(seq.rec.len(), rec_len);
    seq.runs.shrink_to_fit();
    seq
}

/// Check every record of `seq` against the bounds `b(op) = (d, g, a, x)` of the arrays it is
/// executed on.
fn validate(seq: &Seq, b: impl Fn(Op) -> (usize, usize, usize, usize)) {
    validate_iter(seq, b, 0, 0, 0)
}

/// [`validate`] with the iteration fields: targets `d >= nb_lo` (so `d - nb` indexes `acc_l`),
/// `ka < bk` (aprev), `jj < bj` (changed).
fn validate_iter(
    seq: &Seq,
    b: impl Fn(Op) -> (usize, usize, usize, usize),
    nb_lo: usize,
    bk: usize,
    bj: usize,
) {
    for r in &seq.runs {
        let (bd, bg, ba, bx) = b(r.op);
        let mut q = r.off as usize;
        for _ in 0..r.count {
            assert!((seq.rec[q] as usize) < bd, "tape: d out of range");
            q += 1;
            if r.op.has_g() {
                assert!((seq.rec[q] as usize) < bg, "tape: g out of range");
                q += 1;
            }
            if r.op.is_iter() {
                assert!(
                    (seq.rec[q - 1 - r.op.has_g() as usize] as usize) >= nb_lo,
                    "tape: iteration target outside the N block"
                );
                assert!((seq.rec[q] as usize) < bk, "tape: ka out of range");
                assert!((seq.rec[q + 1] as usize) < bj, "tape: jj out of range");
                q += 2;
            }
            if r.np == BIG && seq.rec[q] & CONTIG != 0 {
                assert!(seq.contig, "tape: contiguous record in a gather sequence");
                let m = (seq.rec[q] & !CONTIG) as usize;
                let x0 = seq.rec[q + 1] as usize;
                assert!(
                    m > MAXP && x0 + m <= bx,
                    "tape: contiguous x run out of range"
                );
                q += 2;
                for _ in 0..m {
                    assert!((seq.rec[q] as usize) < ba, "tape: pair out of range");
                    q += 1;
                }
                continue;
            }
            let np = if r.np == BIG {
                q += 1;
                seq.rec[q - 1] as usize
            } else {
                r.np as usize
            };
            for _ in 0..np {
                assert!(
                    (seq.rec[q] as usize) < ba && (seq.rec[q + 1] as usize) < bx,
                    "tape: pair out of range"
                );
                q += 2;
            }
        }
        assert!(q <= seq.rec.len(), "tape: record overflow");
    }
}

#[derive(Clone, Debug)]
enum CopyPlan {
    /// memcpy values[lo..hi] -> lu[lo..hi]
    Identity { lo: usize, hi: usize },
    /// lu[e] = values[src]
    Gather(Vec<(u32, u32)>),
}

#[derive(Clone, Debug)]
pub(crate) struct Tape {
    /// NEON 2-lane pairing inside runs (aarch64).
    neon: bool,
    n: usize,
    p: usize,
    nent: usize,
    nb: usize,
    nslots_min: usize,
    copy_full: CopyPlan,
    zero_full: Vec<u32>,
    copy_step: CopyPlan,
    zero_step: Vec<u32>,
    fac_full: Seq,
    fac_step: Seq,
    /// Iteration program: N-block ops (IU/ID/IL), shape-grouped like `fac_full`.
    fac_iter: Seq,
    /// `aprev` cell holding +0.0 for the entries without a value slot (that of the first one).
    zero_k: Option<u32>,
    /// Column skipping (shared with T2).
    skip: IterSkip,
    fwd_full: Seq,
    bwd: Seq,
    fwd_step: Seq,
    /// N rows s >= p: (lrow range of pairs with k >= p).
    fwd_iter: Vec<(u32, u32)>,
    piv_row: Vec<u32>,
    piv_col: Vec<u32>,
    lrow_e: Vec<u32>,
    lrow_k: Vec<u32>,
}

impl Tape {
    /// The tape of `prog`; a loop program (no pair lists) gets the empty tape of the
    /// placeholder program (it is never executed: `loopk` runs loop programs in every tier).
    pub fn of(prog: &Program) -> Tape {
        if prog.looped {
            Tape::build(&Program::default())
        } else {
            Tape::build(prog)
        }
    }

    /// The (shared) tape of the empty placeholder program: a stand-in while a tape is replaced
    /// (never executed).
    pub fn empty() -> std::sync::Arc<Tape> {
        static EMPTY: std::sync::OnceLock<std::sync::Arc<Tape>> = std::sync::OnceLock::new();
        EMPTY
            .get_or_init(|| std::sync::Arc::new(Tape::build(&Program::default())))
            .clone()
    }

    pub fn build(prog: &Program) -> Tape {
        Tape::build_with(prog, true)
    }

    /// [`Tape::build`] with the contiguous-x factor records on or off (`false`: every record in
    /// the gather layout; the tests compare both bitwise).
    pub(crate) fn build_with(prog: &Program, contig: bool) -> Tape {
        // Runs are independent sets (measured: "sticky" runs that continue a shape through
        // dependency chains halve the run count but cost 2-3k cycles more on the benchmark matrices, because
        // chains inside a run expose latency the out-of-order core otherwise overlaps).
        let sticky = false;
        let n = prog.n;
        let p = prog.p;
        let nent = prog.nent;
        let nb = prog.nb_start;
        let zl = nent as u32; // zero cell of lu
        let zy = n as u32; // zero cell of y / x
        let identity = (0..nent).all(|e| prog.ent_src[e] == NONE || prog.ent_src[e] as usize == e);
        let nslots_min = prog
            .ent_src
            .iter()
            .filter(|&&s| s != NONE)
            .map(|&s| s as usize + 1)
            .max()
            .unwrap_or(0);
        let copy = |lo: usize, hi: usize| {
            if identity {
                CopyPlan::Identity { lo, hi }
            } else {
                CopyPlan::Gather(
                    (lo..hi)
                        .filter(|&e| prog.ent_src[e] != NONE)
                        .map(|e| (e as u32, prog.ent_src[e]))
                        .collect(),
                )
            }
        };
        let zeros = |lo: usize, hi: usize| -> Vec<u32> {
            (lo..hi)
                .filter(|&e| prog.ent_src[e] == NONE)
                .map(|e| e as u32)
                .collect()
        };
        // --- factor items in T0 order (a topological order) ---
        let fac_items = |step_only: bool| -> Items {
            let mut items = Items::new();
            let mut prod = vec![NONE; nent];
            for j in 0..n {
                for q in prog.col_beg[j] as usize..prog.col_beg[j + 1] as usize {
                    let e = prog.col_ent[q] as usize;
                    let i = prog.ent_row[e] as usize;
                    let pr = prog.pairs(e);
                    let (op, pr) = if step_only && prog.in_nblock(e) {
                        let nl = prog.nlpair[e] as usize;
                        if nl == 0 {
                            continue;
                        }
                        (Op::Acc, pr.start..pr.start + nl)
                    } else if i < j {
                        if pr.is_empty() {
                            continue;
                        }
                        (Op::U, pr)
                    } else if i == j {
                        (Op::D, pr)
                    } else {
                        (Op::L, pr)
                    };
                    for x in pr {
                        let (a, b) = (prog.pl[x], prog.pu[x]);
                        items.pairs.push((a, b));
                        for s in [a, b] {
                            if prod[s as usize] != NONE {
                                items.deps.push(prod[s as usize]);
                            }
                        }
                    }
                    let g = if op == Op::L { prog.diag[j] } else { 0 };
                    if op == Op::L {
                        items.deps.push(prod[g as usize]);
                    }
                    let d = if op == Op::Acc {
                        (e - nb) as u32
                    } else {
                        e as u32
                    };
                    if op != Op::Acc {
                        prod[e] = items.len() as u32;
                    }
                    items.finish(op, d, g);
                }
            }
            items
        };
        let fac_full = schedule(&fac_items(false), zl, zl, sticky, contig);
        // without an N-block entry the step-only items are the full items, so the schedule is
        // the same: reuse it instead of building it again (the second build's items
        // and successor lists were the peak memory of a large all-L program)
        let fac_step = if nb < nent {
            schedule(&fac_items(true), zl, zl, sticky, contig)
        } else {
            fac_full.clone()
        };
        // Acc targets index acc_l (len nent - nb); other ops index lu
        let fb = |op: Op| {
            (
                if op == Op::Acc { nent - nb } else { nent },
                nent,
                nent + 1,
                nent + 1,
            )
        };
        validate(&fac_full, fb);
        validate(&fac_step, fb);
        // --- iteration program: N-block ops in T0 order, shape-grouped. Dependencies are the
        // N-block producers of the operands (entries before nb are step constants). The input of
        // entry e is aprev[e - nb] (IterSkip's layout, written by IterSkip::run); entries without
        // a values slot read the aprev cell of the first such entry, set to +0.0 per call (no
        // executor reads or writes the aprev cell of an entry without a slot). A skipped
        // column's values are those its computation would give (IterSkip), so running the ops
        // of the computed columns in any dependency-respecting order gives T0's bits.
        let mut items = Items::new();
        // the exact pair count (the loop below pushes these): no growth past it (the
        // doubling left up to 2x the pairs' bytes allocated at a large reorder's peak)
        let npairs: usize = (p..n)
            .flat_map(|j| prog.col_beg[j] as usize..prog.col_beg[j + 1] as usize)
            .map(|q| prog.col_ent[q] as usize)
            .filter(|&e| prog.in_nblock(e))
            .map(|e| prog.pairs(e).len() - prog.nlpair[e] as usize)
            .sum();
        items.pairs.reserve_exact(npairs);
        let mut prod = vec![NONE; nent];
        let mut zero_k: Option<u32> = None;
        for j in p..n {
            for q in prog.col_beg[j] as usize..prog.col_beg[j + 1] as usize {
                let e = prog.col_ent[q] as usize;
                if !prog.in_nblock(e) {
                    continue;
                }
                let i = prog.ent_row[e] as usize;
                let pr = prog.pairs(e);
                for x in pr.start + prog.nlpair[e] as usize..pr.end {
                    let (a, b) = (prog.pl[x], prog.pu[x]);
                    items.pairs.push((a, b));
                    for s in [a, b] {
                        if (s as usize) < nent && prod[s as usize] != NONE {
                            items.deps.push(prod[s as usize]);
                        }
                    }
                }
                let op = if i < j {
                    Op::IU
                } else if i == j {
                    Op::ID
                } else {
                    Op::IL
                };
                let g = if op == Op::IL { prog.diag[j] } else { 0 };
                if op == Op::IL && prod[g as usize] != NONE {
                    items.deps.push(prod[g as usize]);
                }
                let ka = if prog.ent_src[e] == NONE {
                    *zero_k.get_or_insert((e - nb) as u32)
                } else {
                    (e - nb) as u32
                };
                items.kj.push((ka, (j - p) as u32));
                prod[e] = items.len() as u32;
                items.finish(op, e as u32, g);
            }
        }
        debug_assert_eq!(items.pairs.len(), npairs, "tape: iteration pair count");
        let fac_iter = schedule(&items, zl, zl, sticky, false);
        // the scheduler input is done: free it before the solve programs are built (before,
        // it lived to the end of the build, hundreds of MB on a large reorder)
        drop(items);
        drop(prod);
        validate_iter(
            &fac_iter,
            |_| (nent, nent, nent + 1, nent + 1),
            nb,
            nent - nb,
            n - p,
        );
        // --- solve ---
        let lrow = |s: usize| prog.lrow_beg[s] as usize..prog.lrow_beg[s + 1] as usize;
        let urow = |s: usize| prog.urow_beg[s] as usize..prog.urow_beg[s + 1] as usize;
        let fwd_items = |step_only: bool| -> Items {
            let mut items = Items::new();
            let mut prod = vec![NONE; n];
            for s in 0..n {
                let r = lrow(s);
                let (op, r) = if step_only && s >= p {
                    let nl = prog.lrow_nl[s] as usize;
                    if nl == 0 {
                        continue;
                    }
                    (Op::Acc, r.start..r.start + nl)
                } else {
                    if r.is_empty() {
                        continue;
                    }
                    (Op::F, r)
                };
                for q in r {
                    let k = prog.lrow_k[q];
                    items.pairs.push((prog.lrow_e[q], k));
                    if prod[k as usize] != NONE {
                        items.deps.push(prod[k as usize]);
                    }
                }
                let d = if op == Op::Acc {
                    (s - p) as u32
                } else {
                    s as u32
                };
                if op == Op::F {
                    prod[s] = items.len() as u32;
                }
                items.finish(op, d, 0);
            }
            items
        };
        let fwd_full = schedule(&fwd_items(false), zl, zy, sticky, false);
        let fwd_step = schedule(&fwd_items(true), zl, zy, sticky, false);
        let bwd_items = {
            let mut items = Items::new();
            let mut prod = vec![NONE; n];
            for s in (0..n).rev() {
                for q in urow(s) {
                    let t = prog.urow_t[q];
                    items.pairs.push((prog.urow_e[q], t));
                    items.deps.push(prod[t as usize]);
                }
                prod[s] = items.len() as u32;
                items.finish(Op::B, s as u32, prog.diag[s]);
            }
            items
        };
        let bwd = schedule(&bwd_items, zl, zy, sticky, false);
        drop(bwd_items);
        let sb = |op: Op| (if op == Op::Acc { n - p } else { n }, nent, nent + 1, n + 1);
        validate(&fwd_full, sb);
        validate(&fwd_step, sb);
        validate(&bwd, sb);
        let fwd_iter: Vec<(u32, u32)> = (p..n)
            .map(|s| {
                (
                    (lrow(s).start + prog.lrow_nl[s] as usize) as u32,
                    lrow(s).end as u32,
                )
            })
            .collect();
        // the solve paths index these unchecked (`solve`, `solve_step`, `solve_iter`)
        let nent1 = nent + 1;
        assert!(
            prog.piv_row.len() == n && prog.piv_col.len() == n,
            "tape: permutation length"
        );
        assert!(
            prog.piv_row
                .iter()
                .chain(&prog.piv_col)
                .all(|&s| (s as usize) < n),
            "tape: permutation out of range"
        );
        assert!(
            prog.lrow_e.len() == prog.lrow_k.len()
                && prog.lrow_e.iter().all(|&e| (e as usize) < nent1)
                && prog.lrow_k.iter().all(|&k| (k as usize) <= n),
            "tape: L row operand out of range"
        );
        assert!(
            fwd_iter
                .iter()
                .all(|&(q0, q1)| q0 <= q1 && (q1 as usize) <= prog.lrow_e.len()),
            "tape: L row range out of range"
        );
        Tape {
            // NEON pairing measured neutral on the benchmark matrices (the tape is load-bound); off by default,
            // exercised by the tests for exactness (`Numeric::set_tape_neon`).
            neon: false,
            n,
            p,
            nent,
            nb,
            nslots_min,
            copy_full: copy(0, nent),
            zero_full: zeros(0, nent),
            copy_step: copy(0, nb),
            zero_step: zeros(0, nb),
            fac_full,
            fac_step,
            fac_iter,
            zero_k,
            skip: IterSkip::build(
                n,
                p,
                nb,
                &prog.col_beg,
                &prog.col_ent,
                &prog.ent_row,
                &prog.ent_src,
                prog.nslots_min(),
            ),
            fwd_full,
            bwd,
            fwd_step,
            fwd_iter,
            piv_row: prog.piv_row.clone(),
            piv_col: prog.piv_col.clone(),
            lrow_e: prog.lrow_e.clone(),
            lrow_k: prog.lrow_k.clone(),
        }
    }

    pub fn neon(&self) -> bool {
        self.neon
    }

    pub fn set_neon(&mut self, on: bool) {
        self.neon = on && cfg!(target_arch = "aarch64");
    }

    pub fn describe(&self) -> String {
        let d = |name: &str, s: &Seq| {
            let mut ops = [0u32; 9];
            for r in &s.runs {
                ops[r.op as usize] += r.count;
            }
            format!(
                "{name}: {} runs, {} ops, {} words",
                s.runs.len(),
                ops.iter().sum::<u32>(),
                s.rec.len()
            )
        };
        format!(
            "{}; {}; {}; {}; {}; {}",
            d("factor", &self.fac_full),
            d("step", &self.fac_step),
            d("iter", &self.fac_iter),
            d("fwd", &self.fwd_full),
            d("bwd", &self.bwd),
            d("fwd_step", &self.fwd_step),
        )
    }

    fn do_copy(&self, c: &CopyPlan, zeros: &[u32], values: &[f64], lu: &mut [f64]) {
        match c {
            CopyPlan::Identity { lo, hi } => lu[*lo..*hi].copy_from_slice(&values[*lo..*hi]),
            CopyPlan::Gather(g) => {
                for &(e, s) in g {
                    lu[e as usize] = values[s as usize];
                }
            }
        }
        for &z in zeros {
            lu[z as usize] = 0.0;
        }
    }

    fn check_lens(&self, values: &[f64], lu: &[f64]) {
        assert!(
            values.len() >= self.nslots_min,
            "values shorter than n_slots"
        );
        assert!(
            lu.len() == self.nent + 1 && lu[self.nent].to_bits() == 0,
            "lu arena"
        );
    }

    /// Full factorization. Err(()) on a pivot failure (the caller re-runs T0 for the step).
    pub fn factor_full(&self, values: &[f64], lu: &mut [f64], pivtol: f64) -> Result<(), ()> {
        self.check_lens(values, lu);
        self.do_copy(&self.copy_full, &self.zero_full, values, lu);
        run_factor(&self.fac_full, lu, &mut [], pivtol, self.neon)
    }

    /// Step part: region S and the acc_L prefixes.
    pub fn factor_step(
        &self,
        values: &[f64],
        lu: &mut [f64],
        acc_l: &mut [f64],
        pivtol: f64,
    ) -> Result<(), ()> {
        self.check_lens(values, lu);
        assert!(acc_l.len() == self.nent - self.nb);
        self.do_copy(&self.copy_step, &self.zero_step, values, lu);
        run_factor(&self.fac_step, lu, acc_l, pivtol, self.neon)
    }

    /// Iteration part with exact column skipping. Returns (computed, skipped) columns.
    #[allow(clippy::too_many_arguments)]
    pub fn factor_iter(
        &self,
        values: &[f64],
        lu: &mut [f64],
        acc_l: &[f64],
        aprev: &mut [f64],
        changed: &mut [bool],
        skip_valid: bool,
        pivtol: f64,
    ) -> Result<(u64, u64), ()> {
        self.check_lens(values, lu);
        let nb = self.nb;
        assert!(
            acc_l.len() == self.nent - nb
                && aprev.len() == self.nent - nb
                && changed.len() == self.n - self.p
        );
        let comp = self.skip.run(values, aprev, changed, skip_valid);
        if let Some(z) = self.zero_k {
            aprev[z as usize] = 0.0;
        }
        // with skipping invalid every column is computed: no per-op flag test
        run_iter(
            &self.fac_iter,
            lu,
            aprev,
            acc_l,
            changed,
            nb,
            pivtol,
            skip_valid,
        )?;
        Ok((comp, (self.n - self.p) as u64 - comp))
    }

    fn check_solve(&self, lu: &[f64], b: &[f64], y: &[f64], x: &[f64]) {
        assert!(lu.len() == self.nent + 1 && lu[self.nent].to_bits() == 0);
        assert!(b.len() == self.n && y.len() == self.n + 1 && x.len() == self.n + 1);
        assert!(y[self.n].to_bits() == 0 && x[self.n].to_bits() == 0);
    }

    /// `y[s] = b[piv_row[s]]` for `s < m` (`m <= n`; lengths asserted by `check_solve`).
    #[inline(always)]
    fn gather_rows(&self, b: &[f64], y: &mut [f64], m: usize) {
        let pr = &self.piv_row[..m];
        let y = &mut y[..m];
        for (ys, &r) in y.iter_mut().zip(pr) {
            // SAFETY: piv_row[s] < n == b.len() (Tape::build, check_solve)
            *ys = unsafe { *b.get_unchecked(r as usize) };
        }
    }

    /// `b[piv_col[s]] = x[s]` for `s < n` (lengths asserted by `check_solve`).
    #[inline(always)]
    fn scatter_cols(&self, b: &mut [f64], x: &[f64]) {
        for (&xs, &c) in x[..self.n].iter().zip(&self.piv_col) {
            // SAFETY: piv_col[s] < n == b.len() (Tape::build, check_solve)
            unsafe { *b.get_unchecked_mut(c as usize) = xs };
        }
    }

    pub fn solve(&self, lu: &[f64], b: &mut [f64], y: &mut [f64], x: &mut [f64]) {
        self.check_solve(lu, b, y, x);
        self.gather_rows(b, y, self.n);
        run_fwd(&self.fwd_full, lu, y, &mut [], self.neon);
        run_bwd(&self.bwd, lu, y, x, self.neon);
        self.scatter_cols(b, x);
    }

    pub fn solve_step(&self, lu: &[f64], b: &[f64], y: &mut [f64], x: &[f64], fwd_acc: &mut [f64]) {
        self.check_solve(lu, b, y, x);
        assert!(fwd_acc.len() == self.n - self.p);
        self.gather_rows(b, y, self.p);
        run_fwd(&self.fwd_step, lu, y, fwd_acc, self.neon);
    }

    pub fn solve_iter(
        &self,
        lu: &[f64],
        b: &mut [f64],
        y: &mut [f64],
        x: &mut [f64],
        fwd_acc: &[f64],
    ) {
        self.check_solve(lu, b, y, x);
        assert!(fwd_acc.len() == self.fwd_iter.len());
        let p = self.p;
        let (lp, yp, bp) = (lu.as_ptr(), y.as_mut_ptr(), b.as_ptr());
        let (le, lk) = (self.lrow_e.as_ptr(), self.lrow_k.as_ptr());
        for (ss, (&(q0, q1), &a0)) in self.fwd_iter.iter().zip(fwd_acc).enumerate() {
            let s = p + ss;
            let mut acc = Acc::new(a0);
            // SAFETY: q0 <= q1 <= lrow_e.len() == lrow_k.len(), lrow_e[q] < nent + 1 == lu.len(),
            // lrow_k[q] <= n < y.len(), piv_row[s] < n == b.len(), s < n (Tape::build,
            // check_solve)
            unsafe {
                for q in q0 as usize..q1 as usize {
                    acc = cells(acc, lp, le.add(q), yp, lk.add(q));
                }
                *yp.add(s) = *bp.add(*self.piv_row.get_unchecked(s) as usize) - acc.get();
            }
        }
        run_bwd(&self.bwd, lu, y, x, self.neon);
        self.scatter_cols(b, x);
    }
}

// ------------------------------------------------------------------------------------------------
// kernels

/// An fma chain and the operands of its pairs. The chain is `acc = fma(l, u, acc)` in pair order
/// for every implementation.
#[cfg(not(all(target_family = "wasm", target_feature = "relaxed-simd")))]
mod chain {
    #[derive(Clone, Copy)]
    pub(super) struct Acc(f64);

    impl Acc {
        #[inline(always)]
        pub fn new(acc0: f64) -> Acc {
            Acc(acc0)
        }

        /// `fma(*l, *u, acc)`.
        ///
        /// # Safety
        /// `l` and `u` are readable.
        #[inline(always)]
        pub unsafe fn fma(self, l: *const f64, u: *const f64) -> Acc {
            // SAFETY: caller guarantees both reads.
            Acc(fs_libm::fma(unsafe { *l }, unsafe { *u }, self.0))
        }

        #[inline(always)]
        pub fn get(self) -> f64 {
            self.0
        }
    }

    /// The cells `a[*i]` and `x[*j]` added to the chain.
    ///
    /// # Safety
    /// `i` and `j` are readable, the indices in bounds of the arrays behind `a` and `x`.
    #[inline(always)]
    pub(super) unsafe fn cells(
        acc: Acc,
        a: *const f64,
        i: *const u32,
        x: *const f64,
        j: *const u32,
    ) -> Acc {
        // SAFETY: caller guarantees the reads.
        let (l, u) = unsafe { (*a.add(*i as usize), *x.add(*j as usize)) };
        Acc(fs_libm::fma(l, u, acc.0))
    }

    /// Pair `q` of the record pairs at `r`: [`cells`] with `r[2q]` and `r[2q + 1]`.
    ///
    /// # Safety
    /// As [`cells`].
    #[inline(always)]
    pub(super) unsafe fn step(
        acc: Acc,
        a: *const f64,
        x: *const f64,
        r: *const u32,
        q: usize,
    ) -> Acc {
        // SAFETY: caller guarantees the reads.
        unsafe { cells(acc, a, r.add(2 * q), x, r.add(2 * q + 1)) }
    }
}

/// WebAssembly has no scalar fma, only the two-lane `f64x2.relaxed_madd` (fused on every host this
/// build runs on, `fs_libm::fma_ready`). The accumulator stays in lane 0 of a vector over the
/// whole chain, so no lane is extracted and splatted between two steps; `v128.load64_zero` loads
/// an operand into lane 0 with one plain load, and lane 1 computes `0 * 0 + 0`. One 64 bit load
/// reads both indices of a pair (V8 on arm64: 10 % faster than two loads).
#[cfg(all(target_family = "wasm", target_feature = "relaxed-simd"))]
mod chain {
    use core::arch::wasm32::{
        f64x2, f64x2_extract_lane, f64x2_relaxed_madd, v128, v128_load64_zero,
    };

    #[derive(Clone, Copy)]
    pub(super) struct Acc(v128);

    impl Acc {
        #[inline(always)]
        pub fn new(acc0: f64) -> Acc {
            Acc(f64x2(acc0, 0.0))
        }

        /// `fma(*l, *u, acc)`.
        ///
        /// # Safety
        /// `l` and `u` are readable.
        #[inline(always)]
        pub unsafe fn fma(self, l: *const f64, u: *const f64) -> Acc {
            // SAFETY: caller guarantees both reads.
            let (l, u) = unsafe { (v128_load64_zero(l.cast()), v128_load64_zero(u.cast())) };
            Acc(f64x2_relaxed_madd(l, u, self.0))
        }

        #[inline(always)]
        pub fn get(self) -> f64 {
            f64x2_extract_lane::<0>(self.0)
        }
    }

    /// The cells `a[*i]` and `x[*j]` added to the chain.
    ///
    /// # Safety
    /// `i` and `j` are readable, the indices in bounds of the arrays behind `a` and `x`.
    #[inline(always)]
    pub(super) unsafe fn cells(
        acc: Acc,
        a: *const f64,
        i: *const u32,
        x: *const f64,
        j: *const u32,
    ) -> Acc {
        // SAFETY: caller guarantees the reads.
        unsafe { acc.fma(a.add(*i as usize), x.add(*j as usize)) }
    }

    /// Pair `q` of the record pairs at `r`: [`cells`] with `r[2q]` and `r[2q + 1]`.
    ///
    /// # Safety
    /// As [`cells`].
    #[inline(always)]
    pub(super) unsafe fn step(
        acc: Acc,
        a: *const f64,
        x: *const f64,
        r: *const u32,
        q: usize,
    ) -> Acc {
        // SAFETY: caller guarantees the reads; the two indices are 8 bytes (WebAssembly is
        // little-endian).
        unsafe {
            let w = r.add(2 * q).cast::<u64>().read_unaligned();
            acc.fma(a.add(w as u32 as usize), x.add((w >> 32) as usize))
        }
    }
}
use chain::{Acc, cells, step};

/// acc = fma over P pairs (a[r[2q]], x[r[2q+1]]) from +0.0.
///
/// # Safety
/// Every index in `r[0..2P]` is in bounds of the arrays behind `a` and `x` (validated at build).
#[inline(always)]
unsafe fn dot<const P: usize>(a: *const f64, x: *const f64, r: *const u32) -> f64 {
    // SAFETY: as dot_from.
    unsafe { dot_from::<P>(0.0, a, x, r) }
}

/// [`dot`] continuing the chain from `acc`.
///
/// # Safety
/// As [`dot`].
#[inline(always)]
unsafe fn dot_from<const P: usize>(acc0: f64, a: *const f64, x: *const f64, r: *const u32) -> f64 {
    let mut acc = Acc::new(acc0);
    let mut q = 0;
    while q < P {
        // SAFETY: caller guarantees the indices are in bounds.
        acc = unsafe { step(acc, a, x, r, q) };
        q += 1;
    }
    acc.get()
}

/// Variable count (multiple of 4, padded with the zero cell).
///
/// # Safety
/// As [`dot`] for `m` pairs.
#[inline(always)]
unsafe fn dot_var(a: *const f64, x: *const f64, r: *const u32, m: usize) -> f64 {
    // SAFETY: as dot_var_from.
    unsafe { dot_var_from(0.0, a, x, r, m) }
}

/// [`dot_var`] continuing the chain from `acc0`. The padding pairs (zero cell x zero cell) add
/// `fma(+0, +0, acc) = acc` exactly unless `acc` is -0: chains here start at +0.0 or at an
/// `acc_l` value (itself such a chain, or +0.0), and a chain started at +0.0 becomes -0 only
/// where a negative product underflows to zero (an exact zero sum is +0 in round-to-nearest
/// unless both addends are -0).
///
/// # Safety
/// As [`dot`] for `m` pairs.
#[inline(always)]
unsafe fn dot_var_from(acc0: f64, a: *const f64, x: *const f64, r: *const u32, m: usize) -> f64 {
    let mut acc = Acc::new(acc0);
    let mut q = 0;
    while q < m {
        // SAFETY: caller guarantees the indices are in bounds.
        unsafe {
            acc = step(acc, a, x, r, q);
            acc = step(acc, a, x, r, q + 1);
            acc = step(acc, a, x, r, q + 2);
            acc = step(acc, a, x, r, q + 3);
        }
        q += 4;
    }
    acc.get()
}

/// acc = fma over m pairs (a[r[q]], x[q]) from +0.0, in pair order (contiguous-x record).
///
/// # Safety
/// `r[0..m]` in bounds of `a`; `x[0..m]` in bounds (validated at build: `x0 + m <= len`).
#[inline(always)]
unsafe fn dot_contig(a: *const f64, x: *const f64, r: *const u32, m: usize) -> f64 {
    let mut acc = Acc::new(0.0);
    let mut q = 0;
    // SAFETY (whole loop): caller guarantees the bounds.
    unsafe {
        while q + 4 <= m {
            acc = acc.fma(a.add(*r.add(q) as usize), x.add(q));
            acc = acc.fma(a.add(*r.add(q + 1) as usize), x.add(q + 1));
            acc = acc.fma(a.add(*r.add(q + 2) as usize), x.add(q + 2));
            acc = acc.fma(a.add(*r.add(q + 3) as usize), x.add(q + 3));
            q += 4;
        }
        while q < m {
            acc = acc.fma(a.add(*r.add(q) as usize), x.add(q));
            q += 1;
        }
    }
    acc.get()
}

/// Factor kernel for one run with P pairs per record.
///
/// # Safety
/// `rec` holds `count` validated records of this op's layout; `lu`/`out` cover every index.
#[inline(always)]
unsafe fn k_fac<const P: usize>(
    op: Op,
    lu: *mut f64,
    out: *mut f64,
    rec: *const u32,
    count: usize,
    pivtol: f64,
) -> bool {
    // SAFETY (whole body): indices validated at build, lengths checked by the executor.
    unsafe {
        match op {
            Op::U => {
                for i in 0..count {
                    let r = rec.add(i * (1 + 2 * P));
                    let d = *r as usize;
                    let acc = dot::<P>(lu, lu, r.add(1));
                    *lu.add(d) -= acc;
                }
            }
            Op::D => {
                for i in 0..count {
                    let r = rec.add(i * (1 + 2 * P));
                    let d = *r as usize;
                    let acc = dot::<P>(lu, lu, r.add(1));
                    let u = *lu.add(d) - acc;
                    if !pivot_ok(u, pivtol) {
                        return false;
                    }
                    *lu.add(d) = 1.0 / u;
                }
            }
            Op::L => {
                for i in 0..count {
                    let r = rec.add(i * (2 + 2 * P));
                    let (d, g) = (*r as usize, *r.add(1) as usize);
                    let acc = dot::<P>(lu, lu, r.add(2));
                    *lu.add(d) = (*lu.add(d) - acc) * *lu.add(g);
                }
            }
            Op::Acc => {
                for i in 0..count {
                    let r = rec.add(i * (1 + 2 * P));
                    *out.add(*r as usize) = dot::<P>(lu, lu, r.add(1));
                }
            }
            Op::F | Op::B | Op::IU | Op::ID | Op::IL => unreachable!(),
        }
    }
    true
}

/// BIG-shape factor run (variable, padded counts).
///
/// # Safety
/// As [`k_fac`].
unsafe fn k_fac_var(
    op: Op,
    lu: *mut f64,
    out: *mut f64,
    rec: *const u32,
    count: usize,
    pivtol: f64,
) -> bool {
    // SAFETY (whole body): indices validated at build, lengths checked by the executor.
    unsafe {
        let mut r = rec;
        for _ in 0..count {
            let d = *r as usize;
            let g = if op == Op::L { *r.add(1) as usize } else { 0 };
            let h = if op == Op::L { 2 } else { 1 };
            let w = *r.add(h);
            let (acc, next) = if w & CONTIG != 0 {
                // contiguous-x layout [.., m | CONTIG, x0, a indices]
                let m = (w & !CONTIG) as usize;
                let x0 = *r.add(h + 1) as usize;
                (
                    dot_contig(lu, lu.add(x0), r.add(h + 2), m),
                    r.add(h + 2 + m),
                )
            } else {
                let m = w as usize;
                (dot_var(lu, lu, r.add(h + 1), m), r.add(h + 1 + 2 * m))
            };
            match op {
                Op::U => *lu.add(d) -= acc,
                Op::D => {
                    let u = *lu.add(d) - acc;
                    if !pivot_ok(u, pivtol) {
                        return false;
                    }
                    *lu.add(d) = 1.0 / u;
                }
                Op::L => *lu.add(d) = (*lu.add(d) - acc) * *lu.add(g),
                Op::Acc => *out.add(d) = acc,
                Op::F | Op::B | Op::IU | Op::ID | Op::IL => unreachable!(),
            }
            r = next;
        }
    }
    true
}

// ------------------------------------------------------------------------------------------------
// NEON 2-lane pairing: two independent records of one run share one vector
// accumulator. Every lane operation (vfmaq = fused multiply-add, vsubq, vmulq, vdivq) is the IEEE
// operation of the scalar code, so the bits are those of the scalar kernels. Runs are independent
// sets, so the two records of a pair never read each other's results.

#[cfg(target_arch = "aarch64")]
mod lanes {
    use core::arch::aarch64::*;

    use super::{Op, dot, k_bwd, k_fac, k_fwd};
    use crate::pivot_ok;

    /// # Safety
    /// `i0`, `i1` in bounds of `p`.
    #[inline(always)]
    unsafe fn ld2(p: *const f64, i0: u32, i1: u32) -> float64x2_t {
        // SAFETY: caller guarantees bounds.
        unsafe { vld1q_lane_f64::<1>(p.add(i1 as usize), vld1q_dup_f64(p.add(i0 as usize))) }
    }

    /// # Safety
    /// `i0`, `i1` in bounds of `p`.
    #[inline(always)]
    unsafe fn st2(p: *mut f64, i0: u32, i1: u32, v: float64x2_t) {
        // SAFETY: caller guarantees bounds.
        unsafe {
            vst1q_lane_f64::<0>(p.add(i0 as usize), v);
            vst1q_lane_f64::<1>(p.add(i1 as usize), v);
        }
    }

    /// # Safety
    /// As [`dot`] for both records.
    #[inline(always)]
    unsafe fn dot2<const P: usize>(
        a: *const f64,
        x: *const f64,
        r0: *const u32,
        r1: *const u32,
    ) -> float64x2_t {
        // SAFETY: caller guarantees bounds.
        unsafe {
            let mut acc = vdupq_n_f64(0.0);
            let mut q = 0;
            while q < P {
                let l = ld2(a, *r0.add(2 * q), *r1.add(2 * q));
                let u = ld2(x, *r0.add(2 * q + 1), *r1.add(2 * q + 1));
                acc = vfmaq_f64(acc, l, u);
                q += 1;
            }
            acc
        }
    }

    /// # Safety
    /// As [`k_fac`].
    #[inline(always)]
    pub(super) unsafe fn k_fac2<const P: usize>(
        op: Op,
        lu: *mut f64,
        out: *mut f64,
        rec: *const u32,
        count: usize,
        pivtol: f64,
    ) -> bool {
        // SAFETY (whole body): as k_fac.
        unsafe {
            let st = if op == Op::L { 2 + 2 * P } else { 1 + 2 * P };
            let h = st - 2 * P;
            let mut i = 0;
            while i + 2 <= count {
                let r0 = rec.add(i * st);
                let r1 = r0.add(st);
                let (d0, d1) = (*r0, *r1);
                let acc = dot2::<P>(lu, lu, r0.add(h), r1.add(h));
                match op {
                    Op::U => st2(lu, d0, d1, vsubq_f64(ld2(lu, d0, d1), acc)),
                    Op::L => {
                        let rp = ld2(lu, *r0.add(1), *r1.add(1));
                        st2(lu, d0, d1, vmulq_f64(vsubq_f64(ld2(lu, d0, d1), acc), rp));
                    }
                    Op::D => {
                        let u = vsubq_f64(ld2(lu, d0, d1), acc);
                        if !pivot_ok(vgetq_lane_f64::<0>(u), pivtol)
                            || !pivot_ok(vgetq_lane_f64::<1>(u), pivtol)
                        {
                            return false;
                        }
                        st2(lu, d0, d1, vdivq_f64(vdupq_n_f64(1.0), u));
                    }
                    Op::Acc => st2(out, d0, d1, acc),
                    Op::F | Op::B | Op::IU | Op::ID | Op::IL => unreachable!(),
                }
                i += 2;
            }
            if i < count {
                k_fac::<P>(op, lu, out, rec.add(i * st), count - i, pivtol)
            } else {
                true
            }
        }
    }

    /// # Safety
    /// As [`k_fwd`].
    #[inline(always)]
    pub(super) unsafe fn k_fwd2<const P: usize>(
        op: Op,
        lu: *const f64,
        y: *mut f64,
        out: *mut f64,
        rec: *const u32,
        count: usize,
    ) {
        // SAFETY (whole body): as k_fwd.
        unsafe {
            let st = 1 + 2 * P;
            let mut i = 0;
            while i + 2 <= count {
                let r0 = rec.add(i * st);
                let r1 = r0.add(st);
                let (d0, d1) = (*r0, *r1);
                let acc = dot2::<P>(lu, y, r0.add(1), r1.add(1));
                if op == Op::F {
                    st2(y, d0, d1, vsubq_f64(ld2(y, d0, d1), acc));
                } else {
                    st2(out, d0, d1, acc);
                }
                i += 2;
            }
            if i < count {
                k_fwd::<P>(op, lu, y, out, rec.add(i * st), count - i);
            }
        }
    }

    /// # Safety
    /// As [`k_bwd`].
    #[inline(always)]
    pub(super) unsafe fn k_bwd2<const P: usize>(
        lu: *const f64,
        y: *const f64,
        x: *mut f64,
        rec: *const u32,
        count: usize,
    ) {
        // SAFETY (whole body): as k_bwd.
        unsafe {
            let st = 2 + 2 * P;
            let mut i = 0;
            while i + 2 <= count {
                let r0 = rec.add(i * st);
                let r1 = r0.add(st);
                let (d0, d1) = (*r0, *r1);
                let acc = dot2::<P>(lu, x, r0.add(2), r1.add(2));
                let rp = ld2(lu, *r0.add(1), *r1.add(1));
                st2(x, d0, d1, vmulq_f64(vsubq_f64(ld2(y, d0, d1), acc), rp));
                i += 2;
            }
            if i < count {
                k_bwd::<P>(lu, y, x, rec.add(i * st), count - i);
            }
        }
    }

    #[allow(dead_code)]
    fn _use(a: *const f64, r: *const u32) -> f64 {
        // SAFETY: never called; keeps `dot` referenced from this module for documentation links.
        unsafe { dot::<0>(a, a, r) }
    }
}

macro_rules! by_p {
    ($np:expr, $f:ident, $($a:expr),*) => {
        match $np {
            0 => $f::<0>($($a),*),
            1 => $f::<1>($($a),*),
            2 => $f::<2>($($a),*),
            3 => $f::<3>($($a),*),
            4 => $f::<4>($($a),*),
            5 => $f::<5>($($a),*),
            6 => $f::<6>($($a),*),
            7 => $f::<7>($($a),*),
            8 => $f::<8>($($a),*),
            _ => unreachable!(),
        }
    };
}

macro_rules! by_p2 {
    ($np:expr, $f:ident, $c:literal, $($a:expr),*) => {
        match $np {
            0 => $f::<0, $c>($($a),*),
            1 => $f::<1, $c>($($a),*),
            2 => $f::<2, $c>($($a),*),
            3 => $f::<3, $c>($($a),*),
            4 => $f::<4, $c>($($a),*),
            5 => $f::<5, $c>($($a),*),
            6 => $f::<6, $c>($($a),*),
            7 => $f::<7, $c>($($a),*),
            8 => $f::<8, $c>($($a),*),
            _ => unreachable!(),
        }
    };
}

/// Iteration kernel for one run with P pairs per record (`CHECK`: test `changed[jj]`).
///
/// # Safety
/// `rec` holds `count` validated records of this op's layout (`validate_iter`): `d`, `g` and
/// the pair operands index `lu`, `d - nb` indexes `acc_l` (via `accb = acc_l - nb`), `ka`
/// indexes `aprev`, `jj` indexes `changed`.
#[inline(always)]
#[allow(clippy::too_many_arguments)]
unsafe fn k_iter<const P: usize, const CHECK: bool>(
    op: Op,
    lu: *mut f64,
    aprev: *const f64,
    accb: *const f64,
    changed: *const bool,
    rec: *const u32,
    count: usize,
    pivtol: f64,
) -> bool {
    let h = if op == Op::IL { 4 } else { 3 };
    // SAFETY (whole body): indices validated at build, lengths checked by the executor.
    unsafe {
        for i in 0..count {
            let r = rec.add(i * (h + 2 * P));
            let jj = *r.add(h - 1) as usize;
            if CHECK && !*changed.add(jj) {
                continue;
            }
            let d = *r as usize;
            let a = *aprev.add(*r.add(h - 2) as usize);
            let acc = dot_from::<P>(*accb.wrapping_add(d), lu, lu, r.add(h));
            let v = a - acc;
            match op {
                Op::IU => *lu.add(d) = v,
                Op::ID => {
                    if !pivot_ok(v, pivtol) {
                        return false;
                    }
                    *lu.add(d) = 1.0 / v;
                }
                _ => *lu.add(d) = v * *lu.add(*r.add(1) as usize),
            }
        }
    }
    true
}

/// BIG-shape iteration run (variable, padded counts).
///
/// # Safety
/// As [`k_iter`].
#[allow(clippy::too_many_arguments)]
unsafe fn k_iter_var(
    op: Op,
    lu: *mut f64,
    aprev: *const f64,
    accb: *const f64,
    changed: *const bool,
    rec: *const u32,
    count: usize,
    pivtol: f64,
    check: bool,
) -> bool {
    let h = if op == Op::IL { 4 } else { 3 };
    // SAFETY (whole body): indices validated at build, lengths checked by the executor.
    unsafe {
        let mut r = rec;
        for _ in 0..count {
            let m = *r.add(h) as usize;
            let next = r.add(h + 1 + 2 * m);
            if check && !*changed.add(*r.add(h - 1) as usize) {
                r = next;
                continue;
            }
            let d = *r as usize;
            let a = *aprev.add(*r.add(h - 2) as usize);
            let acc = dot_var_from(*accb.wrapping_add(d), lu, lu, r.add(h + 1), m);
            let v = a - acc;
            match op {
                Op::IU => *lu.add(d) = v,
                Op::ID => {
                    if !pivot_ok(v, pivtol) {
                        return false;
                    }
                    *lu.add(d) = 1.0 / v;
                }
                _ => *lu.add(d) = v * *lu.add(*r.add(1) as usize),
            }
            r = next;
        }
    }
    true
}

/// Run the iteration program (`check`: skip the ops of columns with `changed[jj] == false`).
#[allow(clippy::too_many_arguments)]
fn run_iter(
    seq: &Seq,
    lu: &mut [f64],
    aprev: &[f64],
    acc_l: &[f64],
    changed: &[bool],
    nb: usize,
    pivtol: f64,
    check: bool,
) -> Result<(), ()> {
    let lp = lu.as_mut_ptr();
    let ap = aprev.as_ptr();
    // acc_l[d - nb] for d >= nb (validated): never dereferenced outside acc_l
    let accb = acc_l.as_ptr().wrapping_sub(nb);
    let cp = changed.as_ptr();
    for r in &seq.runs {
        // SAFETY: records validated (validate_iter) against lu (nent + 1), acc_l (nent - nb),
        // aprev (nent - nb) and changed (n - p); the caller asserts those lengths.
        let ok = unsafe {
            let rec = seq.rec.as_ptr().add(r.off as usize);
            let c = r.count as usize;
            // the op is passed as a constant to the inlined kernel, so the per-record `match op`
            // folds away (profile: the runtime match was the hottest instruction of the loop)
            macro_rules! by_op {
                ($ck:literal) => {
                    match r.op {
                        Op::IU => {
                            by_p2!(r.np, k_iter, $ck, Op::IU, lp, ap, accb, cp, rec, c, pivtol)
                        }
                        Op::ID => {
                            by_p2!(r.np, k_iter, $ck, Op::ID, lp, ap, accb, cp, rec, c, pivtol)
                        }
                        _ => by_p2!(r.np, k_iter, $ck, Op::IL, lp, ap, accb, cp, rec, c, pivtol),
                    }
                };
            }
            if r.np == BIG {
                k_iter_var(r.op, lp, ap, accb, cp, rec, c, pivtol, check)
            } else if check {
                by_op!(true)
            } else {
                by_op!(false)
            }
        };
        if !ok {
            return Err(());
        }
    }
    Ok(())
}

fn run_factor(
    seq: &Seq,
    lu: &mut [f64],
    out: &mut [f64],
    pivtol: f64,
    neon: bool,
) -> Result<(), ()> {
    let lp = lu.as_mut_ptr();
    let op_ = out.as_mut_ptr();
    for r in &seq.runs {
        // SAFETY: records validated against lu (nent + 1) and out (acc_l) lengths at build; the
        // callers assert those lengths.
        let ok = unsafe {
            let rec = seq.rec.as_ptr().add(r.off as usize);
            if r.np == BIG {
                k_fac_var(r.op, lp, op_, rec, r.count as usize, pivtol)
            } else if neon {
                #[cfg(target_arch = "aarch64")]
                {
                    use lanes::k_fac2;
                    by_p!(r.np, k_fac2, r.op, lp, op_, rec, r.count as usize, pivtol)
                }
                #[cfg(not(target_arch = "aarch64"))]
                by_p!(r.np, k_fac, r.op, lp, op_, rec, r.count as usize, pivtol)
            } else {
                by_p!(r.np, k_fac, r.op, lp, op_, rec, r.count as usize, pivtol)
            }
        };
        if !ok {
            return Err(());
        }
    }
    Ok(())
}

/// Forward kernel: F (y[d] -= acc) or Acc (out[d] = acc), operands (lu, y).
///
/// # Safety
/// As [`k_fac`] with `y` covering n + 1 cells.
#[inline(always)]
unsafe fn k_fwd<const P: usize>(
    op: Op,
    lu: *const f64,
    y: *mut f64,
    out: *mut f64,
    rec: *const u32,
    count: usize,
) {
    // SAFETY (whole body): indices validated at build, lengths checked by the executor.
    unsafe {
        for i in 0..count {
            let r = rec.add(i * (1 + 2 * P));
            let d = *r as usize;
            let acc = dot::<P>(lu, y, r.add(1));
            if op == Op::F {
                *y.add(d) -= acc;
            } else {
                *out.add(d) = acc;
            }
        }
    }
}

fn run_fwd(seq: &Seq, lu: &[f64], y: &mut [f64], out: &mut [f64], neon: bool) {
    let (lp, yp, op_) = (lu.as_ptr(), y.as_mut_ptr(), out.as_mut_ptr());
    for r in &seq.runs {
        // SAFETY: validated at build against (n, nent + 1, n + 1) and out = n - p; lengths asserted
        // by the callers.
        unsafe {
            let rec = seq.rec.as_ptr().add(r.off as usize);
            if r.np == BIG {
                let mut q = rec;
                for _ in 0..r.count {
                    let d = *q as usize;
                    let m = *q.add(1) as usize;
                    let acc = dot_var(lp, yp, q.add(2), m);
                    if r.op == Op::F {
                        *yp.add(d) -= acc;
                    } else {
                        *op_.add(d) = acc;
                    }
                    q = q.add(2 + 2 * m);
                }
            } else if neon {
                #[cfg(target_arch = "aarch64")]
                {
                    use lanes::k_fwd2;
                    by_p!(r.np, k_fwd2, r.op, lp, yp, op_, rec, r.count as usize)
                }
                #[cfg(not(target_arch = "aarch64"))]
                by_p!(r.np, k_fwd, r.op, lp, yp, op_, rec, r.count as usize)
            } else if r.op == Op::F {
                // constant op: the per-record test folds away (as run_iter)
                by_p!(r.np, k_fwd, Op::F, lp, yp, op_, rec, r.count as usize)
            } else {
                by_p!(r.np, k_fwd, Op::Acc, lp, yp, op_, rec, r.count as usize)
            }
        }
    }
}

/// Backward kernel: x[d] = (y[d] - acc(lu, x)) * lu[g].
///
/// # Safety
/// As [`k_fac`] with `y`, `x` covering n + 1 cells.
#[inline(always)]
unsafe fn k_bwd<const P: usize>(
    lu: *const f64,
    y: *const f64,
    x: *mut f64,
    rec: *const u32,
    count: usize,
) {
    // SAFETY (whole body): indices validated at build, lengths checked by the executor.
    unsafe {
        for i in 0..count {
            let r = rec.add(i * (2 + 2 * P));
            let (d, g) = (*r as usize, *r.add(1) as usize);
            let acc = dot::<P>(lu, x, r.add(2));
            *x.add(d) = (*y.add(d) - acc) * *lu.add(g);
        }
    }
}

fn run_bwd(seq: &Seq, lu: &[f64], y: &[f64], x: &mut [f64], neon: bool) {
    let (lp, yp, xp) = (lu.as_ptr(), y.as_ptr(), x.as_mut_ptr());
    for r in &seq.runs {
        // SAFETY: validated at build against (n, nent, nent + 1, n + 1); lengths asserted by the
        // callers.
        unsafe {
            let rec = seq.rec.as_ptr().add(r.off as usize);
            if r.np == BIG {
                let mut q = rec;
                for _ in 0..r.count {
                    let (d, g, m) = (*q as usize, *q.add(1) as usize, *q.add(2) as usize);
                    let acc = dot_var(lp, xp, q.add(3), m);
                    *xp.add(d) = (*yp.add(d) - acc) * *lp.add(g);
                    q = q.add(3 + 2 * m);
                }
            } else if neon {
                #[cfg(target_arch = "aarch64")]
                {
                    use lanes::k_bwd2;
                    by_p!(r.np, k_bwd2, lp, yp, xp, rec, r.count as usize)
                }
                #[cfg(not(target_arch = "aarch64"))]
                by_p!(r.np, k_bwd, lp, yp, xp, rec, r.count as usize)
            } else {
                by_p!(r.np, k_bwd, lp, yp, xp, rec, r.count as usize)
            }
        }
    }
}

#[cfg(test)]
mod chain_tests {
    use super::*;
    use crate::mnagen::Rng;

    /// Every chain kernel against `fs_libm::fma` pair by pair, bits compared: random values of
    /// all signs and exponents, zeros and subnormals, every length up to 40, chains from +0.0 and
    /// from a prefix.
    #[test]
    fn chains_are_the_scalar_fma_chain() {
        let mut rng = Rng(11);
        const LEN: usize = 97;
        let value = |rng: &mut Rng| match rng.below(12) {
            0 => 0.0,
            1 => -0.0,
            2 => rng.sign() * f64::from_bits(1 + rng.next_u64() % 1000),
            3 => rng.sign() * rng.logu(1e-200, 1e-150),
            _ => rng.sign() * rng.logu(1e-12, 1e12),
        };
        for round in 0..400 {
            let a: Vec<f64> = (0..LEN).map(|_| value(&mut rng)).collect();
            let x: Vec<f64> = (0..LEN).map(|_| value(&mut rng)).collect();
            let acc0 = if round % 3 == 0 { 0.0 } else { value(&mut rng) };
            for m in 0..=40usize {
                let ia: Vec<u32> = (0..m).map(|_| rng.below(LEN) as u32).collect();
                let ix: Vec<u32> = (0..m).map(|_| rng.below(LEN) as u32).collect();
                let rec: Vec<u32> = ia.iter().zip(&ix).flat_map(|(&i, &j)| [i, j]).collect();
                let want = |acc0: f64, xi: &dyn Fn(usize) -> usize| {
                    (0..m).fold(acc0, |c, q| fs_libm::fma(a[ia[q] as usize], x[xi(q)], c))
                };
                let w = want(acc0, &|q| ix[q] as usize).to_bits();
                let (ap, xp, r) = (a.as_ptr(), x.as_ptr(), rec.as_ptr());
                // SAFETY: every index is below LEN, the records hold m pairs, x0 + m <= LEN.
                unsafe {
                    if m % 4 == 0 {
                        let v = dot_var_from(acc0, ap, xp, r, m);
                        assert_eq!(v.to_bits(), w, "gather, {m} pairs");
                    }
                    let fixed = match m {
                        0 => dot_from::<0>(acc0, ap, xp, r),
                        1 => dot_from::<1>(acc0, ap, xp, r),
                        3 => dot_from::<3>(acc0, ap, xp, r),
                        8 => dot_from::<8>(acc0, ap, xp, r),
                        _ => f64::from_bits(w),
                    };
                    assert_eq!(fixed.to_bits(), w, "fixed, {m} pairs");
                    let x0 = rng.below(LEN - m);
                    let c = dot_contig(ap, xp.add(x0), ia.as_ptr(), m);
                    let w = want(0.0, &|q| x0 + q).to_bits();
                    assert_eq!(c.to_bits(), w, "contiguous, {m} pairs");
                }
            }
        }
    }

    /// A product that underflows turns a chain from +0.0 into -0.0, and a padding pair after it
    /// gives +0.0: the order and the number of the padding pairs are part of the result.
    #[test]
    fn negative_underflow_and_padding() {
        let a = [-f64::from_bits(1), 0.0];
        let x = [0.5, 0.0];
        // SAFETY: indices 0 and 1 of two cells.
        let (one, padded) = unsafe {
            let r = [0u32, 0, 1, 1, 1, 1, 1, 1];
            (
                dot::<1>(a.as_ptr(), x.as_ptr(), r.as_ptr()),
                dot_var(a.as_ptr(), x.as_ptr(), r.as_ptr(), 4),
            )
        };
        assert_eq!(one.to_bits(), (-0.0f64).to_bits());
        assert_eq!(padded.to_bits(), 0.0f64.to_bits());
    }
}

#[cfg(test)]
mod contig_tests {
    use super::*;
    use crate::mnagen::Rng;

    const LEN: usize = 400;
    const OUT: usize = 64;

    /// Random independent factor items: BIG and small records, x runs contiguous, contiguous with
    /// one break, or gathered; the last cell is the zero cell.
    fn items(rng: &mut Rng) -> Items {
        let mut it = Items::new();
        for _ in 0..200 {
            let op = [Op::U, Op::D, Op::L, Op::Acc][rng.below(4)];
            let m = 1 + rng.below(60);
            let kind = rng.below(3);
            let x0 = rng.below(LEN - 1 - m);
            let brk = rng.below(m);
            for q in 0..m {
                let a = rng.below(LEN - 1) as u32;
                let x = match kind {
                    0 => x0 + q,
                    1 => x0 + q + (q > brk && brk > 0) as usize,
                    _ => rng.below(LEN - 1),
                };
                it.pairs.push((a, x.min(LEN - 2) as u32));
            }
            let d = if op == Op::Acc {
                rng.below(OUT)
            } else {
                rng.below(LEN - 1)
            } as u32;
            let g = if op == Op::L {
                rng.below(LEN - 1) as u32
            } else {
                0
            };
            it.finish(op, d, g);
        }
        it
    }

    fn values(rng: &mut Rng) -> Vec<f64> {
        let mut v: Vec<f64> = (0..LEN)
            .map(|_| match rng.below(10) {
                0 => 0.0,
                1 => -0.0,
                _ => rng.sign() * rng.logu(1e-3, 1e3),
            })
            .collect();
        v[LEN - 1] = 0.0;
        v
    }

    /// S2-2: the contiguous-x layout gives the bits of the gather layout (same pairs, same FMA
    /// order, padding dropped) on random tapes, including pivot failures.
    #[test]
    fn contig_records_equal_gather_records_bitwise() {
        let bounds = |op: Op| (if op == Op::Acc { OUT } else { LEN }, LEN, LEN, LEN);
        let mut contig_recs = 0;
        for seed in 0..40u64 {
            let mut rng = Rng(seed);
            let it = items(&mut rng);
            let zl = (LEN - 1) as u32;
            let gather = schedule(&it, zl, zl, false, false);
            let contig = schedule(&it, zl, zl, false, true);
            validate(&gather, bounds);
            validate(&contig, bounds);
            assert!(contig.rec.len() < gather.rec.len());
            for r in contig.runs.iter().filter(|r| r.np == BIG) {
                let mut q = r.off as usize;
                for _ in 0..r.count {
                    q += 1 + r.op.has_g() as usize;
                    let w = contig.rec[q];
                    if w & CONTIG != 0 {
                        contig_recs += 1;
                        q += 2 + (w & !CONTIG) as usize;
                    } else {
                        q += 1 + 2 * w as usize;
                    }
                }
            }
            let v = values(&mut rng);
            for pivtol in [0.0, 1e-3] {
                let (mut lu_g, mut lu_c) = (v.clone(), v.clone());
                let (mut out_g, mut out_c) = (vec![0.0; OUT], vec![0.0; OUT]);
                let rg = run_factor(&gather, &mut lu_g, &mut out_g, pivtol, false);
                let rc = run_factor(&contig, &mut lu_c, &mut out_c, pivtol, false);
                assert_eq!(rg, rc, "seed {seed}");
                let bits = |s: &[f64]| s.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
                assert_eq!(bits(&lu_g), bits(&lu_c), "seed {seed} lu");
                assert_eq!(bits(&out_g), bits(&out_c), "seed {seed} out");
            }
        }
        assert!(
            contig_recs > 100,
            "too few contiguous records: {contig_recs}"
        );
    }

    #[test]
    #[should_panic(expected = "contiguous x run out of range")]
    fn contig_run_past_the_array_is_rejected() {
        let mut it = Items::new();
        for q in 0..12u32 {
            it.pairs.push((0, LEN as u32 - 6 + q));
        }
        it.finish(Op::U, 0, 0);
        let seq = schedule(&it, 0, 0, false, true);
        validate(&seq, |_| (LEN, LEN, LEN, LEN));
    }

    #[test]
    #[should_panic(expected = "contiguous record in a gather sequence")]
    fn contig_record_in_gather_seq_is_rejected() {
        let mut it = Items::new();
        for q in 0..12u32 {
            it.pairs.push((0, q));
        }
        it.finish(Op::U, 0, 0);
        let mut seq = schedule(&it, 0, 0, false, true);
        seq.contig = false;
        validate(&seq, |_| (LEN, LEN, LEN, LEN));
    }
}

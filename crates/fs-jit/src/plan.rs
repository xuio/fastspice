//! The kernels of one frozen LU program as a flat list of abstract statements (one per computed
//! cell), in the order T0 executes them. The Cranelift emitter (`emit.rs`) translates the list
//! chunk by chunk; nothing here depends on Cranelift, so the list can be validated and executed
//! by the interpreter in `tests.rs` independently of the code generator.
//!
//! Every statement is the spec arithmetic of the LU for one cell:
//! `acc = init; acc = fma(a_q, b_q, acc) for each pair; dst = fin(acc)`.

use fs_lu::ProgramExport;

const NONE: u32 = ProgramExport::NONE;

/// Arrays addressed by the generated code (fields of `Ctx`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) enum Arr {
    Values = 0,
    Lu = 1,
    AccL = 2,
    Y = 3,
    X = 4,
    B = 5,
    FwdAcc = 6,
}

pub(crate) const N_ARR: usize = 7;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Ref {
    pub arr: Arr,
    pub idx: u32,
}

pub(crate) fn r(arr: Arr, idx: u32) -> Ref {
    Ref { arr, idx }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Init {
    /// acc = +0.0
    Zero,
    /// acc = load (a stored prefix: acc_L or the forward prefix)
    Load(Ref),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Fin {
    /// dst = acc
    Acc,
    /// dst = a - acc (`a` None: fill, `0.0 - acc`). With no pairs and a zero init this is a copy
    /// (`a - (+0.0) == a`) and the emitter stores `a` (or +0.0 for fill).
    Sub(Option<Ref>),
    /// u = a - acc; pivot check of elimination step `step`; dst = 1.0 / u.
    Pivot { a: Option<Ref>, step: u32 },
    /// dst = (a - acc) * rp
    Lower { a: Option<Ref>, rp: Ref },
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Cell {
    pub dst: Ref,
    pub init: Init,
    pub pairs: Vec<(Ref, Ref)>,
    pub fin: Fin,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Stmt {
    Cell(Cell),
}

impl Stmt {
    /// Arithmetic op count (fma, sub, mul, div, compare) for chunking and the cost model.
    pub fn ops(&self) -> usize {
        match self {
            Stmt::Cell(c) => {
                c.pairs.len()
                    + match c.fin {
                        Fin::Acc => 0,
                        Fin::Sub(_) => 1,
                        Fin::Pivot { .. } => 3,
                        Fin::Lower { .. } => 2,
                    }
            }
        }
    }
}

/// The six kernels of [`fs_lu::LuKernels`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kernel {
    Factor = 0,
    FactorStep = 1,
    FactorIter = 2,
    Solve = 3,
    SolveStep = 4,
    SolveIter = 5,
}

impl Kernel {
    pub const ALL: [Kernel; 6] = [
        Kernel::Factor,
        Kernel::FactorStep,
        Kernel::FactorIter,
        Kernel::Solve,
        Kernel::SolveStep,
        Kernel::SolveIter,
    ];
    pub fn name(self) -> &'static str {
        match self {
            Kernel::Factor => "factor",
            Kernel::FactorStep => "factor_step",
            Kernel::FactorIter => "factor_iter",
            Kernel::Solve => "solve",
            Kernel::SolveStep => "solve_step",
            Kernel::SolveIter => "solve_iter",
        }
    }
}

fn a_of(pr: &ProgramExport, e: usize) -> Option<Ref> {
    let s = pr.ent_src[e];
    if s == NONE {
        None
    } else {
        Some(r(Arr::Values, s))
    }
}

fn pairs_lu(pr: &ProgramExport, q: std::ops::Range<usize>) -> Vec<(Ref, Ref)> {
    q.map(|x| (r(Arr::Lu, pr.pl[x]), r(Arr::Lu, pr.pu[x])))
        .collect()
}

fn pair_range(pr: &ProgramExport, e: usize) -> std::ops::Range<usize> {
    pr.pair_beg[e] as usize..pr.pair_beg[e + 1] as usize
}

/// Factor cell of entry e in column j with pairs `q` and initial accumulator `init`.
fn fac_cell(pr: &ProgramExport, e: usize, j: usize, init: Init, q: std::ops::Range<usize>) -> Cell {
    let i = pr.ent_row[e] as usize;
    let a = a_of(pr, e);
    let fin = if i < j {
        Fin::Sub(a)
    } else if i == j {
        Fin::Pivot { a, step: j as u32 }
    } else {
        Fin::Lower {
            a,
            rp: r(Arr::Lu, pr.diag[j]),
        }
    };
    Cell {
        dst: r(Arr::Lu, e as u32),
        init,
        pairs: pairs_lu(pr, q),
        fin,
    }
}

/// Statement list of one kernel, in T0 order (columns ascending, rows ascending; forward rows
/// ascending; backward rows descending), so the first failing pivot met is T0's.
pub(crate) fn kernel_stmts(pr: &ProgramExport, k: Kernel) -> Vec<Stmt> {
    let mut v = Vec::new();
    let (n, p, nb) = (pr.n, pr.p, pr.nb_start);
    let col = |j: usize| pr.col_beg[j] as usize..pr.col_beg[j + 1] as usize;
    match k {
        Kernel::Factor => {
            for j in 0..n {
                for q in col(j) {
                    let e = pr.col_ent[q] as usize;
                    v.push(Stmt::Cell(fac_cell(
                        pr,
                        e,
                        j,
                        Init::Zero,
                        pair_range(pr, e),
                    )));
                }
            }
        }
        Kernel::FactorStep => {
            for j in 0..n {
                for q in col(j) {
                    let e = pr.col_ent[q] as usize;
                    let pq = pair_range(pr, e);
                    if e >= nb {
                        let nl = pr.nlpair[e] as usize;
                        if nl > 0 {
                            v.push(Stmt::Cell(Cell {
                                dst: r(Arr::AccL, (e - nb) as u32),
                                init: Init::Zero,
                                pairs: pairs_lu(pr, pq.start..pq.start + nl),
                                fin: Fin::Acc,
                            }));
                        }
                    } else {
                        v.push(Stmt::Cell(fac_cell(pr, e, j, Init::Zero, pq)));
                    }
                }
            }
        }
        Kernel::FactorIter => {
            // every N column computed (no column test, no change tracking, no skip state;
            // the inline test cost more than the columns it skipped on the M4)
            for j in p..n {
                for q in col(j) {
                    let e = pr.col_ent[q] as usize;
                    if e < nb {
                        continue;
                    }
                    let pq = pair_range(pr, e);
                    let nl = pr.nlpair[e] as usize;
                    // acc_L of an entry without L pairs is +0.0 (never written)
                    let init = if nl > 0 {
                        Init::Load(r(Arr::AccL, (e - nb) as u32))
                    } else {
                        Init::Zero
                    };
                    v.push(Stmt::Cell(fac_cell(pr, e, j, init, pq.start + nl..pq.end)));
                }
            }
        }
        Kernel::Solve | Kernel::SolveStep | Kernel::SolveIter => {
            let lrow = |s: usize| pr.lrow_beg[s] as usize..pr.lrow_beg[s + 1] as usize;
            let fpairs = |q: std::ops::Range<usize>| -> Vec<(Ref, Ref)> {
                q.map(|x| (r(Arr::Lu, pr.lrow_e[x]), r(Arr::Y, pr.lrow_k[x])))
                    .collect()
            };
            let frow = |s: usize, init: Init, q: std::ops::Range<usize>| {
                Stmt::Cell(Cell {
                    dst: r(Arr::Y, s as u32),
                    init,
                    pairs: fpairs(q),
                    fin: Fin::Sub(Some(r(Arr::B, pr.piv_row[s]))),
                })
            };
            match k {
                Kernel::Solve => {
                    for s in 0..n {
                        v.push(frow(s, Init::Zero, lrow(s)));
                    }
                }
                Kernel::SolveStep => {
                    for s in 0..p {
                        v.push(frow(s, Init::Zero, lrow(s)));
                    }
                    for s in p..n {
                        let nl = pr.lrow_nl[s] as usize;
                        if nl > 0 {
                            let q = lrow(s);
                            v.push(Stmt::Cell(Cell {
                                dst: r(Arr::FwdAcc, (s - p) as u32),
                                init: Init::Zero,
                                pairs: fpairs(q.start..q.start + nl),
                                fin: Fin::Acc,
                            }));
                        }
                    }
                }
                _ => {
                    for s in p..n {
                        let nl = pr.lrow_nl[s] as usize;
                        let q = lrow(s);
                        let init = if nl > 0 {
                            Init::Load(r(Arr::FwdAcc, (s - p) as u32))
                        } else {
                            Init::Zero
                        };
                        v.push(frow(s, init, q.start + nl..q.end));
                    }
                }
            }
            if k != Kernel::SolveStep {
                // backward rows write x[s] straight into its output slot b[piv_col[s]] and read
                // the x of later rows from there (b is no longer read: the forward pass is done;
                // piv_col is a permutation): one store per row instead of x[s] plus the copy
                for s in (0..n).rev() {
                    let q = pr.urow_beg[s] as usize..pr.urow_beg[s + 1] as usize;
                    v.push(Stmt::Cell(Cell {
                        dst: r(Arr::B, pr.piv_col[s]),
                        init: Init::Zero,
                        pairs: q
                            .map(|x| {
                                let t = pr.urow_t[x] as usize;
                                (r(Arr::Lu, pr.urow_e[x]), r(Arr::B, pr.piv_col[t]))
                            })
                            .collect(),
                        fin: Fin::Lower {
                            a: Some(r(Arr::Y, s as u32)),
                            rp: r(Arr::Lu, pr.diag[s]),
                        },
                    }));
                }
            }
        }
    }
    v
}

/// Array lengths the kernels are compiled for (the `ProgramExport` buffer contract).
pub(crate) fn bounds(pr: &ProgramExport) -> [usize; N_ARR] {
    let nbk = pr.nent - pr.nb_start;
    let mut b = [0usize; N_ARR];
    b[Arr::Values as usize] = pr.nslots_min;
    b[Arr::Lu as usize] = pr.nent + 1;
    b[Arr::AccL as usize] = nbk;
    b[Arr::Y as usize] = pr.n + 1;
    b[Arr::X as usize] = pr.n + 1;
    b[Arr::B as usize] = pr.n;
    b[Arr::FwdAcc as usize] = pr.n - pr.p;
    b
}

/// Every index of every statement is in bounds (checked before any code is generated; the
/// executors assert the lengths at every call).
pub(crate) fn validate(st: &[Stmt], b: &[usize; N_ARR]) -> Result<(), String> {
    let ok = |x: &Ref| (x.idx as usize) < b[x.arr as usize];
    let okv = |x: &Option<Ref>| x.as_ref().is_none_or(ok);
    for s in st {
        let good = match s {
            Stmt::Cell(c) => {
                ok(&c.dst)
                    && match c.init {
                        Init::Zero => true,
                        Init::Load(x) => ok(&x),
                    }
                    && c.pairs.iter().all(|(a, x)| ok(a) && ok(x))
                    && match &c.fin {
                        Fin::Acc => true,
                        Fin::Sub(a) => okv(a),
                        Fin::Pivot { a, .. } => okv(a),
                        Fin::Lower { a, rp } => okv(a) && ok(rp),
                    }
            }
        };
        if !good {
            return Err(format!("statement out of bounds: {s:?}"));
        }
    }
    Ok(())
}

/// Arrays kernel `k` may read and write: the safe wrappers in `lib.rs` pass exactly the read set
/// (writes only through `&mut` slices). Returns (reads, writes) as bit masks over `Arr`.
pub(crate) fn access(k: Kernel) -> (u32, u32) {
    use Arr::*;
    let m = |a: &[Arr]| a.iter().fold(0u32, |m, &x| m | 1 << x as u32);
    match k {
        Kernel::Factor => (m(&[Values, Lu]), m(&[Lu])),
        Kernel::FactorStep => (m(&[Values, Lu, AccL]), m(&[Lu, AccL])),
        Kernel::FactorIter => (m(&[Values, Lu, AccL]), m(&[Lu])),
        Kernel::Solve => (m(&[Lu, B, Y, X]), m(&[B, Y, X])),
        Kernel::SolveStep => (m(&[Lu, B, Y, FwdAcc]), m(&[Y, FwdAcc])),
        Kernel::SolveIter => (m(&[Lu, B, Y, X, FwdAcc]), m(&[B, Y, X])),
    }
}

/// Every statement of kernel `k` reads and writes only arrays of `access(k)` (memory safety of
/// the wrappers: a read-only slice is never written, an absent array never addressed).
pub(crate) fn check_access(st: &[Stmt], k: Kernel) -> Result<(), String> {
    let (rd, wr) = access(k);
    let bit = |a: Arr| 1u32 << a as u32;
    let mut reads = 0u32;
    let mut writes = 0u32;
    for s in st {
        match s {
            Stmt::Cell(c) => {
                writes |= bit(c.dst.arr);
                if let Init::Load(x) = c.init {
                    reads |= bit(x.arr);
                }
                for (a, b) in &c.pairs {
                    reads |= bit(a.arr) | bit(b.arr);
                }
                match &c.fin {
                    Fin::Acc => {}
                    Fin::Sub(a) | Fin::Pivot { a, .. } => {
                        if let Some(a) = a {
                            reads |= bit(a.arr);
                        }
                    }
                    Fin::Lower { a, rp } => {
                        if let Some(a) = a {
                            reads |= bit(a.arr);
                        }
                        reads |= bit(rp.arr);
                    }
                }
            }
        }
    }
    if reads & !rd != 0 || writes & !wr != 0 {
        return Err(format!(
            "kernel {} accesses arrays outside its contract (reads {reads:#x}, writes {writes:#x})",
            k.name()
        ));
    }
    Ok(())
}

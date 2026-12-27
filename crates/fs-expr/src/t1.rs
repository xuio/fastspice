//! T1: register VM. One [`Program`] per expression shape: a straight-line SSA instruction list
//! for the values **and** the symbolic forward-mode derivatives (CSE across value and derivative
//! roots), constants as per-lane table slots. The VM is instruction-major over lanes and runs on
//! a compacted lane list (the caller packs the lanes whose inputs changed). `if` is a
//! branch-free select whose error flag takes `flag(cond) | flag(selected arm)` (equal to T0's
//! lazy evaluation).
//!
//! **Registers.** `val`/`flag` hold one column of `cap` lanes per register: variables, then
//! parameters, then constant slots, then immediates and instruction results (SSA: every operand
//! register is below its destination, checked by [`Program::compile`]).
//!
//! **Constants** ([`Consts`], built once per shape at plan time): a slot whose value is the same
//! (bitwise) in every lane is written into its register column once ([`Vm::with_consts`]) and
//! never touched again; the other slots are gathered per evaluation for the active lanes only.
//! Tables whose points are all constant slots are prepared once per lane
//! ([`prim::table_prep`]; `table == table_prepared ∘ table_prep` by definition).
//!
//! **Speed without result changes.** Each op runs as its own monomorphic lane loop; value ops
//! whose core is one fs-libm function run that function over the contiguous lane slice
//! (`fs_libm::array`, bitwise equal to the scalar function) and then apply `prim`'s run-time
//! rule per lane ([`prim::post1`], [`prim::post2`]; `prim::eval` is defined through the same
//! functions, so T0 and T1 share one formula).

use std::collections::HashMap;

use fs_ir::Op;

use crate::EvalOut;
use crate::canon::{CNode, Canon, decide};
use crate::prim::{self, BIG, H1, H2, LN_EPS_X, sat, truth};

pub type Reg = u32;

/// `ct` of a table instruction whose points are not all constant slots.
pub const NO_CT: u32 = u32::MAX;

/// One VM instruction (public read-only view for code generators: fs-exprjit).
#[derive(Clone, Debug, PartialEq)]
pub enum Ins {
    /// Value op (flagged): 1–3 operands.
    V {
        op: Op,
        d: Reg,
        a: [Reg; 3],
        n: u8,
    },
    /// Value `a ** n` with a constant integer exponent (flagged).
    PowInt {
        d: Reg,
        a: Reg,
        b: Reg,
    },
    /// Value table (flagged); operands args[at..at+len], first is x. `ct`: index of the
    /// constant-point table ([`Program::const_tables`]) or [`NO_CT`].
    Table {
        d: Reg,
        at: u32,
        len: u32,
        ct: u32,
    },
    /// Table slope (unflagged helper).
    Slope {
        d: Reg,
        at: u32,
        len: u32,
        ct: u32,
    },
    H1 {
        op: H1,
        d: Reg,
        a: Reg,
    },
    H2 {
        op: H2,
        d: Reg,
        a: Reg,
        b: Reg,
    },
    /// d = c != 0 ? a : b (unflagged helper).
    Sel {
        d: Reg,
        c: Reg,
        a: Reg,
        b: Reg,
    },
}

impl Ins {
    /// Destination register.
    pub fn dst(&self) -> Reg {
        match *self {
            Ins::V { d, .. }
            | Ins::PowInt { d, .. }
            | Ins::Table { d, .. }
            | Ins::Slope { d, .. }
            | Ins::H1 { d, .. }
            | Ins::H2 { d, .. }
            | Ins::Sel { d, .. } => d,
        }
    }

    /// Operand registers (table operands from `args`).
    pub fn operands(&self, args: &[Reg]) -> Vec<Reg> {
        match *self {
            Ins::V { a, n, .. } => a[..n as usize].to_vec(),
            Ins::PowInt { a, b, .. } | Ins::H2 { a, b, .. } => vec![a, b],
            Ins::Table { at, len, .. } | Ins::Slope { at, len, .. } => {
                args[at as usize..(at + len) as usize].to_vec()
            }
            Ins::H1 { a, .. } => vec![a],
            Ins::Sel { c, a, b, .. } => vec![c, a, b],
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Key {
    V(Op, [Reg; 3], u8),
    PowInt(Reg, Reg),
    Table(Vec<Reg>),
    Slope(Vec<Reg>),
    H1(H1, Reg),
    H2(H2, Reg, Reg),
    Sel(Reg, Reg, Reg),
}

/// A compiled expression shape.
#[derive(Clone, Debug, PartialEq)]
pub struct Program {
    pub n_vars: usize,
    pub n_pars: usize,
    pub n_consts: usize,
    n_regs: usize,
    imm: Vec<(Reg, f64)>,
    code: Vec<Ins>,
    args: Vec<Reg>,
    root_val: Vec<Reg>,
    /// roots × n_vars; `None` = structural zero.
    root_tan: Vec<Option<Reg>>,
    dec: Vec<(Op, u8, [Reg; 3], u8)>,
    /// Constant-point tables: the constant slots of the points (x1,y1,x2,y2,...) per `ct`.
    tabs: Vec<Vec<u32>>,
    /// FNV-1a of [`Program::key`] (cheap identity check for compiled code).
    fp: u64,
}

struct Compiler {
    next: Reg,
    imm: Vec<(Reg, f64)>,
    imm_ix: HashMap<u64, Reg>,
    code: Vec<Ins>,
    args: Vec<Reg>,
    cse: HashMap<Key, Reg>,
    /// Constant slot registers: `cbeg..cbeg + ncon`.
    cbeg: Reg,
    ncon: Reg,
    tabs: Vec<Vec<u32>>,
    tab_ix: HashMap<Vec<Reg>, u32>,
}

impl Compiler {
    fn imm(&mut self, v: f64) -> Reg {
        if let Some(&r) = self.imm_ix.get(&v.to_bits()) {
            return r;
        }
        let r = self.next;
        self.next += 1;
        self.imm.push((r, v));
        self.imm_ix.insert(v.to_bits(), r);
        r
    }

    fn emit(&mut self, key: Key) -> Reg {
        if let Some(&r) = self.cse.get(&key) {
            return r;
        }
        let d = self.next;
        self.next += 1;
        let ins = match &key {
            Key::V(op, a, n) => Ins::V {
                op: *op,
                d,
                a: *a,
                n: *n,
            },
            Key::PowInt(a, b) => Ins::PowInt { d, a: *a, b: *b },
            Key::Table(v) | Key::Slope(v) => {
                let at = self.args.len() as u32;
                self.args.extend_from_slice(v);
                let len = v.len() as u32;
                let pts = &v[1..];
                let (cb, ce) = (self.cbeg, self.cbeg + self.ncon);
                let ct = if pts.iter().all(|&r| r >= cb && r < ce) {
                    match self.tab_ix.get(pts) {
                        Some(&k) => k,
                        None => {
                            let k = self.tabs.len() as u32;
                            self.tabs.push(pts.iter().map(|&r| r - cb).collect());
                            self.tab_ix.insert(pts.to_vec(), k);
                            k
                        }
                    }
                } else {
                    NO_CT
                };
                if matches!(key, Key::Table(_)) {
                    Ins::Table { d, at, len, ct }
                } else {
                    Ins::Slope { d, at, len, ct }
                }
            }
            Key::H1(op, a) => Ins::H1 { op: *op, d, a: *a },
            Key::H2(op, a, b) => Ins::H2 {
                op: *op,
                d,
                a: *a,
                b: *b,
            },
            Key::Sel(c, a, b) => Ins::Sel {
                d,
                c: *c,
                a: *a,
                b: *b,
            },
        };
        self.code.push(ins);
        self.cse.insert(key, d);
        d
    }

    fn h1(&mut self, op: H1, a: Reg) -> Reg {
        self.emit(Key::H1(op, a))
    }
    fn h2(&mut self, op: H2, a: Reg, b: Reg) -> Reg {
        self.emit(Key::H2(op, a, b))
    }
    fn mul(&mut self, a: Reg, b: Reg) -> Reg {
        self.h2(H2::Mul, a, b)
    }
    fn div(&mut self, a: Reg, b: Reg) -> Reg {
        self.h2(H2::Div, a, b)
    }
    fn sel(&mut self, c: Reg, a: Reg, b: Reg) -> Reg {
        self.emit(Key::Sel(c, a, b))
    }
    fn sum2(&mut self, a: Option<Reg>, b: Option<Reg>) -> Reg {
        match (a, b) {
            (Some(a), Some(b)) => self.h2(H2::Add, a, b),
            (Some(a), None) => a,
            (None, Some(b)) => b,
            (None, None) => unreachable!("structural zero"),
        }
    }
}

impl Program {
    /// Compile the shape of `c` (constant values are not part of the program).
    pub fn compile(c: &Canon) -> Program {
        let nv = c.n_vars();
        let (np, nc) = (c.n_pars(), c.consts.len());
        let np_leaf = c.pars.len();
        let mut k = Compiler {
            next: (nv + np + nc) as Reg,
            imm: Vec::new(),
            imm_ix: HashMap::new(),
            code: Vec::new(),
            args: Vec::new(),
            cse: HashMap::new(),
            cbeg: (nv + np) as Reg,
            ncon: nc as Reg,
            tabs: Vec::new(),
            tab_ix: HashMap::new(),
        };
        let zero = k.imm(0.0);
        let one = k.imm(1.0);
        let n = c.nodes.len();
        let mut val: Vec<Reg> = vec![0; n];
        // tangent registers per node and variable (None = structural zero)
        let mut tan: Vec<Option<Reg>> = vec![None; n * nv];
        for (i, node) in c.nodes.iter().enumerate() {
            match node {
                CNode::Var(v) => {
                    val[i] = *v as Reg;
                    tan[i * nv + *v as usize] = Some(one);
                }
                CNode::Par(p) => val[i] = (nv + *p as usize) as Reg,
                CNode::SPar(p) => val[i] = (nv + np_leaf + *p as usize) as Reg,
                // small-signal canons (`Canon::for_ac`) are evaluated by T0 only
                CNode::Pseudo { .. } => unreachable!("T1 program of a small-signal canon"),
                CNode::Const(s) => val[i] = (nv + np + *s as usize) as Reg,
                CNode::PowInt(a, b, guard) => {
                    let (va, vb) = (val[*a as usize], val[*b as usize]);
                    val[i] = k.emit(Key::PowInt(va, vb));
                    for &j in &c.deps[i] {
                        let j = j as usize;
                        let d = tan[*a as usize * nv + j].expect("dep");
                        let e = k.h2(H2::Sub, vb, one);
                        let p = k.h2(H2::Pow, va, e);
                        let kk = k.mul(vb, p);
                        let t = k.mul(kk, d);
                        // Only programs with an exponent <= 0 carry the guard
                        tan[i * nv + j] = Some(if *guard {
                            let inf = k.imm(f64::INFINITY);
                            let m = k.h1(H1::Abs, kk);
                            let fin = k.h2(H2::Lt, m, inf);
                            k.sel(fin, t, zero)
                        } else {
                            t
                        });
                    }
                }
                CNode::Op(op, args) => {
                    let op = *op;
                    let ar: Vec<Reg> = args.iter().map(|&a| val[a as usize]).collect();
                    let r = if op == Op::Table {
                        k.emit(Key::Table(ar.clone()))
                    } else {
                        let mut a3 = [0; 3];
                        a3[..ar.len()].copy_from_slice(&ar);
                        k.emit(Key::V(op, a3, ar.len() as u8))
                    };
                    val[i] = r;
                    for &j in &c.deps[i] {
                        let j = j as usize;
                        let t: Vec<Option<Reg>> =
                            args.iter().map(|&a| tan[a as usize * nv + j]).collect();
                        let d = rule(&mut k, op, &ar, &t, r, zero, one);
                        tan[i * nv + j] = Some(d);
                    }
                }
            }
        }
        let root_val = c.roots.iter().map(|&r| val[r as usize]).collect();
        let mut root_tan = Vec::with_capacity(c.roots.len() * nv);
        for &r in &c.roots {
            for j in 0..nv {
                root_tan.push(tan[r as usize * nv + j]);
            }
        }
        let dec = c
            .decisions
            .iter()
            .map(|d| {
                let CNode::Op(op, args) = &c.nodes[d.node as usize] else {
                    unreachable!()
                };
                let mut a3 = [0; 3];
                for (q, &x) in args.iter().enumerate() {
                    a3[q] = val[x as usize];
                }
                (*op, d.which, a3, args.len() as u8)
            })
            .collect();
        let mut p = Program {
            n_vars: nv,
            n_pars: np,
            n_consts: nc,
            n_regs: k.next as usize,
            imm: k.imm,
            code: k.code,
            args: k.args,
            root_val,
            root_tan,
            dec,
            tabs: k.tabs,
            fp: 0,
        };
        p.fp = fnv(&p.key());
        // SSA order is what makes the VM's split borrows (and T2's straight-line code) valid
        assert!(p.ssa_ok(), "fs-expr: program not in SSA order");
        p
    }

    /// Every instruction's operands are registers below its destination, every destination is
    /// above the input registers and assigned once, every register index is in range.
    fn ssa_ok(&self) -> bool {
        let nin = (self.n_vars + self.n_pars + self.n_consts) as Reg;
        let mut seen = vec![false; self.n_regs];
        for &(r, _) in &self.imm {
            if r < nin
                || r as usize >= self.n_regs
                || std::mem::replace(&mut seen[r as usize], true)
            {
                return false;
            }
        }
        for ins in &self.code {
            let d = ins.dst();
            if d < nin
                || d as usize >= self.n_regs
                || std::mem::replace(&mut seen[d as usize], true)
            {
                return false;
            }
            if ins.operands(&self.args).iter().any(|&a| a >= d) {
                return false;
            }
            if let Ins::Table { len, ct, .. } | Ins::Slope { len, ct, .. } = *ins {
                if len < 3 || len % 2 == 0 {
                    return false;
                }
                if ct != NO_CT
                    && self.tabs.get(ct as usize).map(|t| t.len()) != Some(len as usize - 1)
                {
                    return false;
                }
            }
        }
        let ok = |r: Reg| (r as usize) < self.n_regs;
        self.root_val.iter().all(|&r| ok(r))
            && self.root_tan.iter().flatten().all(|&r| ok(r))
            && self
                .dec
                .iter()
                .all(|d| d.3 as usize <= 3 && d.2[..d.3 as usize].iter().all(|&r| ok(r)))
            && self.root_tan.len() == self.root_val.len() * self.n_vars
            && self
                .tabs
                .iter()
                .flatten()
                .all(|&s| (s as usize) < self.n_consts)
    }

    /// Bitwise structural key: equal keys ⇔ the same program (immediates by their bits, unlike
    /// `PartialEq`, where `0.0 == -0.0`). Code caches compare this key.
    pub fn key(&self) -> Vec<u64> {
        let mut k = vec![
            0x4653_4558_5052_0001, // format tag
            self.n_vars as u64,
            self.n_pars as u64,
            self.n_consts as u64,
            self.n_regs as u64,
            self.imm.len() as u64,
        ];
        for &(r, v) in &self.imm {
            k.extend([r as u64, v.to_bits()]);
        }
        k.push(self.code.len() as u64);
        for ins in &self.code {
            match *ins {
                Ins::V { op, d, a, n } => {
                    k.extend([
                        1,
                        op as u64,
                        d as u64,
                        a[0] as u64,
                        a[1] as u64,
                        a[2] as u64,
                    ]);
                    k.push(n as u64);
                }
                Ins::PowInt { d, a, b } => k.extend([2, d as u64, a as u64, b as u64]),
                Ins::Table { d, at, len, ct } => {
                    k.extend([3, d as u64, at as u64, len as u64, ct as u64])
                }
                Ins::Slope { d, at, len, ct } => {
                    k.extend([4, d as u64, at as u64, len as u64, ct as u64])
                }
                Ins::H1 { op, d, a } => k.extend([5, op as u64, d as u64, a as u64]),
                Ins::H2 { op, d, a, b } => k.extend([6, op as u64, d as u64, a as u64, b as u64]),
                Ins::Sel { d, c, a, b } => k.extend([7, d as u64, c as u64, a as u64, b as u64]),
            }
        }
        k.push(self.args.len() as u64);
        k.extend(self.args.iter().map(|&r| r as u64));
        k.push(self.root_val.len() as u64);
        k.extend(self.root_val.iter().map(|&r| r as u64));
        k.extend(
            self.root_tan
                .iter()
                .map(|r| r.map_or(u64::MAX, |r| r as u64)),
        );
        k.push(self.dec.len() as u64);
        for &(op, which, a, n) in &self.dec {
            k.extend([
                op as u64,
                which as u64,
                a[0] as u64,
                a[1] as u64,
                a[2] as u64,
            ]);
            k.push(n as u64);
        }
        k.push(self.tabs.len() as u64);
        for t in &self.tabs {
            k.push(t.len() as u64);
            k.extend(t.iter().map(|&s| s as u64));
        }
        k
    }

    /// FNV-1a of [`Program::key`].
    pub fn key_hash(&self) -> u64 {
        self.fp
    }

    pub fn n_regs(&self) -> usize {
        self.n_regs
    }

    /// Immediate registers and their values.
    pub fn immediates(&self) -> &[(Reg, f64)] {
        &self.imm
    }

    pub fn code(&self) -> &[Ins] {
        &self.code
    }

    /// Table operand lists (see [`Ins::Table`]).
    pub fn args(&self) -> &[Reg] {
        &self.args
    }

    /// Value register of each root.
    pub fn root_values(&self) -> &[Reg] {
        &self.root_val
    }

    /// Tangent register of each (root, variable), row-major; `None` = structural zero.
    pub fn root_tangents(&self) -> &[Option<Reg>] {
        &self.root_tan
    }

    /// Decisions: (op, which, operand registers, operand count).
    pub fn decisions(&self) -> &[(Op, u8, [Reg; 3], u8)] {
        &self.dec
    }

    /// Constant-point tables: constant slots of the points per `ct`.
    pub fn const_tables(&self) -> &[Vec<u32>] {
        &self.tabs
    }

    /// First register of the constant slots.
    pub fn const_base(&self) -> usize {
        self.n_vars + self.n_pars
    }

    /// Registers whose values the caller reads after a run (root values and flags, root
    /// tangents, decision operands), ascending, deduplicated.
    pub fn output_regs(&self) -> Vec<Reg> {
        let mut v: Vec<Reg> = self.root_val.clone();
        v.extend(self.root_tan.iter().flatten());
        for &(_, _, a, n) in &self.dec {
            v.extend_from_slice(&a[..n as usize]);
        }
        v.sort_unstable();
        v.dedup();
        v
    }

    pub fn n_roots(&self) -> usize {
        self.root_val.len()
    }

    pub fn n_decisions(&self) -> usize {
        self.dec.len()
    }

    /// Instruction count (for cost models and reports).
    pub fn len(&self) -> usize {
        self.code.len()
    }

    pub fn is_empty(&self) -> bool {
        self.code.is_empty()
    }
}

fn fnv(k: &[u64]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for w in k {
        for byte in w.to_le_bytes() {
            h ^= byte as u64;
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    }
    h
}

/// Emit the tangent of `op` (normative formulas, mirrored by T0's `rule`).
fn rule(
    k: &mut Compiler,
    op: Op,
    v: &[Reg],
    t: &[Option<Reg>],
    r: Reg,
    zero: Reg,
    one: Reg,
) -> Reg {
    let tz = |q: usize| t[q].unwrap_or(zero);
    let d0 = || t[0].expect("dep");
    match op {
        Op::Neg => k.h1(H1::Neg, d0()),
        Op::Add => k.sum2(t[0], t[1]),
        Op::Sub => match (t[0], t[1]) {
            (Some(a), Some(b)) => k.h2(H2::Sub, a, b),
            (Some(a), None) => a,
            (None, Some(b)) => k.h1(H1::Neg, b),
            (None, None) => unreachable!(),
        },
        Op::Mul => {
            let a = t[0].map(|d| k.mul(d, v[1]));
            let b = t[1].map(|d| k.mul(v[0], d));
            k.sum2(a, b)
        }
        Op::Div => {
            let num = match (t[0], t[1]) {
                (Some(da), Some(db)) => {
                    let q = k.mul(r, db);
                    k.h2(H2::Sub, da, q)
                }
                (Some(da), None) => da,
                (None, Some(db)) => {
                    let q = k.mul(r, db);
                    k.h1(H1::Neg, q)
                }
                (None, None) => unreachable!(),
            };
            let q = k.div(num, v[1]);
            let c = k.h2(H2::Eq, v[1], zero);
            k.sel(c, zero, q)
        }
        Op::Pow => {
            let a = t[0].map(|d| {
                let e = k.h2(H2::Sub, v[1], one);
                let p = k.h2(H2::Pow, v[0], e);
                let kk = k.mul(v[1], p);
                k.mul(kk, d)
            });
            let b = t[1].map(|d| {
                let l = k.h1(H1::Log, v[0]);
                let lr = k.mul(l, r);
                k.mul(lr, d)
            });
            let s = k.sum2(a, b);
            let c = k.h2(H2::Gt, v[0], zero);
            k.sel(c, s, zero)
        }
        Op::Pwr | Op::Pwrs => {
            let x = k.h1(H1::Abs, v[0]);
            let a = t[0].map(|d| {
                let e = k.h2(H2::Sub, v[1], one);
                let p = k.h2(H2::Pow, x, e);
                let kk = k.mul(v[1], p);
                if op == Op::Pwr {
                    let s = k.h1(H1::Sgn, v[0]);
                    let ks = k.mul(kk, s);
                    k.mul(ks, d)
                } else {
                    k.mul(kk, d)
                }
            });
            let b = t[1].map(|d| {
                let l = k.h1(H1::Log, x);
                let lr = k.mul(l, r);
                k.mul(lr, d)
            });
            let s = k.sum2(a, b);
            // At A == 0 only pwrs(x, 1) has a finite nonzero slope (da); else 0.
            let at0 = match t[0] {
                Some(d) if op == Op::Pwrs => {
                    let b1 = k.h2(H2::Eq, v[1], one);
                    k.sel(b1, d, zero)
                }
                _ => zero,
            };
            let c = k.h2(H2::Eq, v[0], zero);
            k.sel(c, at0, s)
        }
        Op::Sqrt => {
            let half = k.imm(0.5);
            let q = k.div(half, r);
            let m = k.mul(q, d0());
            let c = k.h2(H2::Gt, v[0], zero);
            k.sel(c, m, zero)
        }
        Op::Exp => {
            let big = k.imm(BIG);
            let m = k.mul(r, d0());
            let c = k.h2(H2::Lt, r, big);
            k.sel(c, m, zero)
        }
        Op::Ln | Op::Log10 => {
            let (lo, hi) = if op == Op::Ln {
                let e = k.imm(LN_EPS_X);
                (k.div(d0(), e), k.div(d0(), v[0]))
            } else {
                let e = k.imm(LN_EPS_X * std::f64::consts::LN_10);
                let l10 = k.imm(std::f64::consts::LN_10);
                let a = k.div(d0(), e);
                let m = k.mul(v[0], l10);
                (a, k.div(d0(), m))
            };
            let eps = k.imm(LN_EPS_X);
            let c = k.h2(H2::Lt, v[0], eps);
            k.sel(c, lo, hi)
        }
        Op::Sin => {
            let cs = k.h1(H1::Cos, v[0]);
            k.mul(cs, d0())
        }
        Op::Cos => {
            let s = k.h1(H1::Sin, v[0]);
            let n = k.h1(H1::Neg, s);
            k.mul(n, d0())
        }
        Op::Tan => {
            let rr = k.mul(r, r);
            let s = k.h2(H2::Add, one, rr);
            k.mul(s, d0())
        }
        Op::Asin | Op::Acos => {
            let xx = k.mul(v[0], v[0]);
            let s = k.h2(H2::Sub, one, xx);
            let q = k.h1(H1::Sqrt, s);
            let mut f = k.div(d0(), q);
            if op == Op::Acos {
                f = k.h1(H1::Neg, f);
            }
            let ab = k.h1(H1::Abs, v[0]);
            let c = k.h2(H2::Lt, ab, one);
            k.sel(c, f, zero)
        }
        Op::Atan => {
            let xx = k.mul(v[0], v[0]);
            let s = k.h2(H2::Add, one, xx);
            k.div(d0(), s)
        }
        Op::Atan2 => {
            let yy = k.mul(v[0], v[0]);
            let xx = k.mul(v[1], v[1]);
            let den = k.h2(H2::Add, yy, xx);
            let num = match (t[0], t[1]) {
                (Some(dy), Some(dx)) => {
                    let a = k.mul(v[1], dy);
                    let b = k.mul(v[0], dx);
                    k.h2(H2::Sub, a, b)
                }
                (Some(dy), None) => k.mul(v[1], dy),
                (None, Some(dx)) => {
                    let b = k.mul(v[0], dx);
                    k.h1(H1::Neg, b)
                }
                (None, None) => unreachable!(),
            };
            let q = k.div(num, den);
            let c = k.h2(H2::Eq, den, zero);
            k.sel(c, zero, q)
        }
        Op::Sinh | Op::Cosh => {
            let big = k.imm(BIG);
            let (g, cond_on) = if op == Op::Sinh {
                (k.h1(H1::Cosh, v[0]), k.h1(H1::Abs, r))
            } else {
                (k.h1(H1::Sinh, v[0]), r)
            };
            let m = k.mul(g, d0());
            let c = k.h2(H2::Lt, cond_on, big);
            k.sel(c, m, zero)
        }
        Op::Tanh => {
            let rr = k.mul(r, r);
            let s = k.h2(H2::Sub, one, rr);
            k.mul(s, d0())
        }
        Op::Asinh => {
            let xx = k.mul(v[0], v[0]);
            let s = k.h2(H2::Add, xx, one);
            let q = k.h1(H1::Sqrt, s);
            k.div(d0(), q)
        }
        Op::Acosh => {
            let xx = k.mul(v[0], v[0]);
            let s = k.h2(H2::Sub, xx, one);
            let q = k.h1(H1::Sqrt, s);
            let f = k.div(d0(), q);
            let c = k.h2(H2::Gt, v[0], one);
            k.sel(c, f, zero)
        }
        Op::Atanh => {
            let xx = k.mul(v[0], v[0]);
            let s = k.h2(H2::Sub, one, xx);
            let f = k.div(d0(), s);
            // |x| > x_c takes the linear branch's slope
            let ax = k.h1(H1::Abs, v[0]);
            let xc = k.imm(fs_spec::exprop::ATANH_XC);
            let c = k.h2(H2::Lt, xc, ax);
            let kk = k.imm(fs_spec::exprop::ATANH_K);
            let g = k.mul(d0(), kk);
            k.sel(c, g, f)
        }
        Op::Hypot => {
            let a = t[0].map(|d| k.mul(v[0], d));
            let b = t[1].map(|d| k.mul(v[1], d));
            let s = k.sum2(a, b);
            let q = k.div(s, r);
            let c = k.h2(H2::Eq, r, zero);
            k.sel(c, zero, q)
        }
        Op::Abs => {
            let s = k.h1(H1::Sgn, v[0]);
            k.mul(s, d0())
        }
        Op::Min => {
            let c = k.h2(H2::Lt, v[0], v[1]);
            k.sel(c, tz(0), tz(1))
        }
        Op::Max => {
            let c = k.h2(H2::Gt, v[0], v[1]);
            k.sel(c, tz(0), tz(1))
        }
        Op::Limit => {
            let (x, a, b) = (v[0], v[1], v[2]);
            let alb = k.h2(H2::Lt, a, b);
            let agb = k.h2(H2::Gt, a, b);
            let lo = k.sel(alb, a, b);
            let hi = k.sel(agb, a, b);
            let dlo = k.sel(alb, tz(1), tz(2));
            let dhi = k.sel(agb, tz(1), tz(2));
            let xgl = k.h2(H2::Gt, x, lo);
            let mm = k.sel(xgl, x, lo);
            let dm = k.sel(xgl, tz(0), dlo);
            let c = k.h2(H2::Lt, mm, hi);
            k.sel(c, dm, dhi)
        }
        Op::If => {
            let half = k.imm(0.5);
            let c = k.h2(H2::Gt, v[0], half);
            k.sel(c, tz(1), tz(2))
        }
        Op::Uramp => {
            let c = k.h2(H2::Gt, v[0], zero);
            k.sel(c, d0(), zero)
        }
        Op::Table => {
            let s = k.emit(Key::Slope(v.to_vec()));
            k.mul(s, d0())
        }
        Op::Uplim | Op::Dnlim => {
            // T0's rule: beyond the knee E*dx + (1-E)*dpos + (±E*a)*dz, else dx
            let up = op == Op::Uplim;
            let (x, p, z) = (v[0], v[1], v[2]);
            let kn = k.h2(if up { H2::Sub } else { H2::Add }, p, z);
            let beyond = k.h2(if up { H2::Gt } else { H2::Lt }, x, kn);
            let num = if up {
                k.h2(H2::Sub, kn, x)
            } else {
                k.h2(H2::Sub, x, kn)
            };
            let a = k.div(num, z);
            let e = k.h1(H1::Exp, a);
            let terms = [
                t[0].map(|d| k.mul(e, d)),
                t[1].map(|d| {
                    let ome = k.h2(H2::Sub, one, e);
                    k.mul(ome, d)
                }),
                t[2].map(|d| {
                    let ea = k.mul(e, a);
                    let ez = k.h2(H2::Eq, e, zero);
                    let ea = k.sel(ez, zero, ea);
                    let dz = if up { ea } else { k.h1(H1::Neg, ea) };
                    k.mul(dz, d)
                }),
            ];
            let mut acc: Option<Reg> = None;
            for tm in terms.into_iter().flatten() {
                acc = Some(match acc {
                    None => tm,
                    Some(s) => k.h2(H2::Add, s, tm),
                });
            }
            let lin = tz(0);
            k.sel(beyond, acc.expect("structural zero"), lin)
        }
        _ => unreachable!("no derivative rule for {op:?}"),
    }
}

/// Per-shape constant table (S1): every lane's constant slots, split into uniform slots (the
/// same bits in every lane: written into the VM once) and varying slots (gathered per
/// evaluation for the active lanes), plus the prepared points of every constant-point table.
#[derive(Clone, Debug)]
pub struct Consts {
    lanes: usize,
    n_consts: usize,
    uniform: Vec<Option<f64>>,
    vary: Vec<(u32, Vec<f64>)>,
    tabs: Vec<TabConst>,
}

#[derive(Clone, Debug)]
struct TabConst {
    npairs: usize,
    /// Prepared points of every lane (`npairs` per lane, written order).
    pts: Vec<(f64, f64)>,
    /// Per lane: the x points are non-decreasing ([`prim::table_prep`]).
    mono: Vec<bool>,
    /// Per lane: some point is not finite (the OR of the point registers' flags).
    flag: Vec<bool>,
}

impl Consts {
    /// `lanes[l]` = the constant slot values of lane `l` (its `Canon::consts`).
    pub fn new(p: &Program, lanes: &[&[f64]]) -> Consts {
        for l in lanes {
            assert_eq!(l.len(), p.n_consts, "fs-expr: constant slots of a lane");
        }
        let mut uniform = Vec::with_capacity(p.n_consts);
        let mut vary = Vec::new();
        for s in 0..p.n_consts {
            match lanes.first() {
                Some(l0) if lanes.iter().all(|l| l[s].to_bits() == l0[s].to_bits()) => {
                    uniform.push(Some(l0[s]))
                }
                Some(_) => {
                    uniform.push(None);
                    vary.push((s as u32, lanes.iter().map(|l| l[s]).collect()));
                }
                None => uniform.push(None),
            }
        }
        let mut prepared = Vec::new();
        let mut raw = Vec::new();
        let tabs = p
            .tabs
            .iter()
            .map(|slots| {
                let npairs = slots.len() / 2;
                let mut pts = Vec::with_capacity(npairs * lanes.len());
                let mut flag = Vec::with_capacity(lanes.len());
                let mut mono = Vec::with_capacity(lanes.len());
                for l in lanes {
                    raw.clear();
                    raw.extend(slots.iter().map(|&s| l[s as usize]));
                    mono.push(prim::table_prep(&raw, &mut prepared));
                    pts.extend_from_slice(&prepared);
                    flag.push(raw.iter().any(|v| !v.is_finite()));
                }
                TabConst {
                    npairs,
                    pts,
                    mono,
                    flag,
                }
            })
            .collect();
        Consts {
            lanes: lanes.len(),
            n_consts: p.n_consts,
            uniform,
            vary,
            tabs,
        }
    }

    pub fn n_lanes(&self) -> usize {
        self.lanes
    }

    /// Constant slots gathered per evaluation (not uniform across lanes).
    pub fn n_varying(&self) -> usize {
        self.vary.len()
    }

    /// Prepared points of table `ct` in `lane`, their non-decreasing flag and error flag.
    #[inline]
    fn table(&self, ct: u32, lane: usize) -> (&[(f64, f64)], bool, bool) {
        let t = &self.tabs[ct as usize];
        (
            &t.pts[lane * t.npairs..(lane + 1) * t.npairs],
            t.mono[lane],
            t.flag[lane],
        )
    }

    /// Built for a program of this layout (constant slots, constant-point tables).
    pub fn fits(&self, p: &Program) -> bool {
        self.n_consts == p.n_consts
            && self.tabs.len() == p.tabs.len()
            && self
                .tabs
                .iter()
                .zip(&p.tabs)
                .all(|(t, s)| t.npairs * 2 == s.len())
    }
}

/// Destination column (lanes `0..n`) and everything below it (operands; SSA order).
#[inline(always)]
fn split<'a>(
    val: &'a mut [f64],
    flag: &'a mut [bool],
    d: Reg,
    cap: usize,
    n: usize,
) -> (&'a mut [f64], &'a mut [bool], &'a [f64], &'a [bool]) {
    let o = d as usize * cap;
    let (lo, hi) = val.split_at_mut(o);
    let (flo, fhi) = flag.split_at_mut(o);
    (&mut hi[..n], &mut fhi[..n], lo, flo)
}

#[inline(always)]
fn col<T>(lo: &[T], r: Reg, cap: usize, n: usize) -> &[T] {
    let o = r as usize * cap;
    &lo[o..o + n]
}

/// Lane counts up to this run slot-major ([`Vm::exec_slot`]: the whole program per slot, scalar
/// ops); above it instruction-major over lane columns ([`Vm::exec_ins`], array cores). Either
/// order gives the same bits (element-wise ops); this only picks the cheaper dispatch.
pub(crate) const SLOT_MAJOR_MAX: usize = 4;

/// One lane loop per op: `$m!(Op::X)` for each listed op (a constant op, so `prim`'s match
/// folds away).
macro_rules! mono {
    ($op:expr; $m:ident; $($o:ident),* $(,)?) => {
        match $op {
            $(Op::$o => $m!(Op::$o),)*
            other => unreachable!("op {other:?} in the wrong lane loop"),
        }
    };
}

/// Table value/slope of one slot (shared by the VM loop and T2's helper call).
#[allow(clippy::too_many_arguments)]
#[inline]
fn table_lane(
    regs: &[Reg],
    ct: u32,
    is_val: bool,
    d: Reg,
    val: &mut [f64],
    flag: &mut [bool],
    cap: usize,
    slot: usize,
    cl: Option<(&Consts, usize)>,
    pts: &mut Vec<f64>,
    scratch: &mut Vec<(f64, f64)>,
) {
    let x = val[regs[0] as usize * cap + slot];
    let (v, s, pf) = match cl {
        Some((c, lane)) if ct != NO_CT => {
            let (t, mono, f) = c.table(ct, lane);
            let (v, s) = prim::table_prepared(x, t, mono);
            (v, s, f)
        }
        _ => {
            pts.clear();
            let mut pf = false;
            for &r in &regs[1..] {
                pts.push(val[r as usize * cap + slot]);
                pf |= flag[r as usize * cap + slot];
            }
            let (v, s) = prim::table(x, pts, scratch);
            (v, s, pf)
        }
    };
    let d = d as usize * cap + slot;
    if is_val {
        val[d] = v;
        flag[d] = flag[regs[0] as usize * cap + slot] | pf | !v.is_finite();
    } else {
        val[d] = s;
    }
}

/// Scratch of [`exec_table_slot`] (allocated once per caller).
#[derive(Default)]
pub struct TableScratch {
    pts: Vec<f64>,
    sorted: Vec<(f64, f64)>,
}

/// Execute the table/slope instruction `k` of `p` for one slot on register columns of stride
/// `cap` (the VM's layout), exactly as the VM does; `cl` = (constant table, lane) selects the
/// presorted points of a constant-point table. T2 calls this for the instructions it does not
/// inline. Returns false (nothing done) if instruction `k` is not a table instruction.
#[allow(clippy::too_many_arguments)]
pub fn exec_table_slot(
    p: &Program,
    k: usize,
    val: &mut [f64],
    flag: &mut [bool],
    cap: usize,
    slot: usize,
    cl: Option<(&Consts, usize)>,
    sc: &mut TableScratch,
) -> bool {
    match p.code[k] {
        Ins::Table { d, at, len, ct } | Ins::Slope { d, at, len, ct } => {
            let is_val = matches!(p.code[k], Ins::Table { .. });
            let regs = &p.args[at as usize..(at + len) as usize];
            table_lane(
                regs,
                ct,
                is_val,
                d,
                val,
                flag,
                cap,
                slot,
                cl,
                &mut sc.pts,
                &mut sc.sorted,
            );
            true
        }
        _ => false,
    }
}

/// VM state for one program and a lane capacity (allocated once at plan time).
pub struct Vm {
    cap: usize,
    n_regs: usize,
    val: Vec<f64>,
    flag: Vec<bool>,
    pts: Vec<f64>,
    scratch: Vec<(f64, f64)>,
    /// Argument scratch of `pwr`/`pwrs` (the fs-libm core's first argument).
    tmp: Vec<f64>,
    /// Instructions whose operands are all lane-invariant (immediates, uniform constant
    /// slots, other hoisted results): computed once for every slot by [`Vm::with_consts`] and
    /// skipped by [`Vm::run_lanes`] (the same op on the same operand bits gives the same
    /// bits). Empty unless built with constants; cleared by [`Vm::set_const`].
    hoisted: Vec<bool>,
    /// The program decoded for slot-major execution ([`Vm::exec_slot`]): every instruction /
    /// the non-hoisted ones, operands as register column offsets (`r * cap`). Empty when the
    /// offsets do not fit `u32` (the lane loops run instead).
    sm_all: Vec<SIns>,
    sm_live: Vec<SIns>,
}

/// Operation of a decoded slot-major instruction (see [`Vm::exec_slot`]).
#[derive(Clone, Copy, Debug)]
enum SOp {
    V1(Op),
    V2(Op),
    V3(Op),
    If,
    PowInt,
    /// Table value/slope: index of the instruction in [`Program::code`].
    Table(u32),
    H1(H1),
    H2(H2),
    Sel,
}

/// One decoded instruction: destination and operand column offsets (`r * cap`; unused
/// operands 0). `Sel`: `a` = condition, `b`/`c` = arms; `If`: `a`/`b`/`c` = cond/then/else.
#[derive(Clone, Copy, Debug)]
struct SIns {
    op: SOp,
    d: u32,
    a: u32,
    b: u32,
    c: u32,
}

/// [`SIns`] of the instructions `k` of `p` with `keep(k)`, offsets for column stride `cap`;
/// empty if an offset does not fit `u32`.
/// One decision of a program as a direct kernel: the arm of [`Vm::decision_cols`] with its
/// operands' register offsets (`register * capacity`) in the VM's register file.
#[derive(Clone, Copy, Debug)]
enum DecKernel {
    /// `if`/`buf`: (v > 0.5, v - 0.5)
    Half(usize),
    /// `u`/`stp`: (v > 0, v)
    Pos(usize),
    /// `inv`: (v <= 0.5, v - 0.5)
    Inv(usize),
    /// comparisons: (a op b, a - b)
    Eq(usize, usize),
    Ne(usize, usize),
    Lt(usize, usize),
    Le(usize, usize),
    Gt(usize, usize),
    Ge(usize, usize),
    /// `limit` decision 0: (x > lo, x - lo)
    LimLo(usize, usize, usize),
    /// `limit` decision 1: (max(x, lo) < hi, x - hi)
    LimHi(usize, usize, usize),
    /// any other: [`Vm::decision`] of decision `k`
    Gen(usize),
}

/// The decisions of one program as kernels over one VM's register file ([`Vm::dec_plan`],
/// [`Vm::decide_at`]): per-slot decisions without the per-decision dispatch and operand
/// slicing of [`Vm::decision_cols`].
#[derive(Clone, Debug)]
pub struct DecPlan {
    key: u64,
    cap: usize,
    ks: Vec<DecKernel>,
}

impl DecPlan {
    /// Made for program `p` (key hash) and a VM of `vm`'s capacity: the offsets address `vm`'s
    /// registers.
    pub fn fits(&self, p: &Program, vm: &Vm) -> bool {
        self.key == p.key_hash() && self.cap == vm.cap && self.ks.len() == p.dec.len()
    }
}

fn decode_slot_major(p: &Program, cap: usize, keep: impl Fn(usize) -> bool) -> Vec<SIns> {
    if p.n_regs
        .checked_mul(cap)
        .is_none_or(|m| m > u32::MAX as usize)
    {
        return Vec::new();
    }
    let o = |r: Reg| (r as usize * cap) as u32;
    let mut out = Vec::with_capacity(p.code.len());
    for (k, ins) in p.code.iter().enumerate() {
        if !keep(k) {
            continue;
        }
        let (op, d, a, b, c) = match *ins {
            Ins::V { op, d, a, n } => {
                let sop = match (n, op) {
                    (1, _) => SOp::V1(op),
                    (2, _) => SOp::V2(op),
                    (_, Op::If) => SOp::If,
                    _ => SOp::V3(op),
                };
                let a2 = |i: usize| if i < n as usize { o(a[i]) } else { 0 };
                (sop, d, a2(0), a2(1), a2(2))
            }
            Ins::PowInt { d, a, b } => (SOp::PowInt, d, o(a), o(b), 0),
            Ins::Table { d, .. } | Ins::Slope { d, .. } => (SOp::Table(k as u32), d, 0, 0, 0),
            Ins::H1 { op, d, a } => (SOp::H1(op), d, o(a), 0, 0),
            Ins::H2 { op, d, a, b } => (SOp::H2(op), d, o(a), o(b), 0),
            Ins::Sel { d, c, a, b } => (SOp::Sel, d, o(c), o(a), o(b)),
        };
        out.push(SIns {
            op,
            d: o(d),
            a,
            b,
            c,
        });
    }
    out
}

impl Vm {
    pub fn new(p: &Program, cap: usize) -> Vm {
        let cap = cap.max(1);
        let mut vm = Vm {
            cap,
            n_regs: p.n_regs,
            val: vec![0.0; p.n_regs * cap],
            flag: vec![false; p.n_regs * cap],
            pts: Vec::new(),
            scratch: Vec::new(),
            tmp: vec![0.0; cap],
            hoisted: Vec::new(),
            sm_all: decode_slot_major(p, cap, |_| true),
            sm_live: Vec::new(),
        };
        for &(r, v) in &p.imm {
            vm.val[r as usize * cap..(r as usize + 1) * cap].fill(v);
        }
        vm
    }

    /// A VM whose uniform constant slots are set once (see [`Consts`]); evaluate with
    /// [`Vm::run_lanes`].
    pub fn with_consts(p: &Program, cap: usize, c: &Consts) -> Vm {
        assert!(c.fits(p), "fs-expr: constant table of another program");
        let mut vm = Vm::new(p, cap);
        let cap = vm.cap;
        let mut inv = vec![false; p.n_regs];
        for &(r, _) in &p.imm {
            inv[r as usize] = true;
        }
        for (s, u) in c.uniform.iter().enumerate() {
            if let Some(v) = *u {
                let o = (p.const_base() + s) * cap;
                vm.val[o..o + cap].fill(v);
                vm.flag[o..o + cap].fill(!v.is_finite());
                inv[p.const_base() + s] = true;
            }
        }
        // hoist lane-invariant instructions (tables stay per lane: their points are per-lane
        // presorted data)
        let mut hoisted = vec![false; p.code.len()];
        for (k, ins) in p.code.iter().enumerate() {
            let table = matches!(ins, Ins::Table { .. } | Ins::Slope { .. });
            if !table && ins.operands(&p.args).iter().all(|&r| inv[r as usize]) {
                hoisted[k] = true;
                inv[ins.dst() as usize] = true;
                vm.exec_ins(p, ins, cap, None);
            }
        }
        vm.sm_live = decode_slot_major(p, cap, |k| !hoisted[k]);
        vm.hoisted = hoisted;
        vm
    }

    /// Instructions computed once at construction (see `hoisted`).
    pub fn n_hoisted(&self) -> usize {
        self.hoisted.iter().filter(|&&h| h).count()
    }

    pub fn capacity(&self) -> usize {
        self.cap
    }

    #[inline]
    pub fn set_var(&mut self, var: usize, lane: usize, v: f64) {
        self.val[var * self.cap + lane] = v;
    }

    #[inline]
    pub fn set_par(&mut self, p: &Program, par: usize, lane: usize, v: f64) {
        self.val[(p.n_vars + par) * self.cap + lane] = v;
    }

    #[inline]
    pub fn set_const(&mut self, p: &Program, slot: usize, lane: usize, v: f64) {
        // constants set per slot: nothing is lane-invariant any more
        self.hoisted.clear();
        let r = p.n_vars + p.n_pars + slot;
        self.val[r * self.cap + lane] = v;
        self.flag[r * self.cap + lane] = !v.is_finite();
    }

    /// Input column of variable `var` (all `cap` slots).
    #[inline]
    pub fn var_col(&mut self, var: usize) -> &mut [f64] {
        &mut self.val[var * self.cap..(var + 1) * self.cap]
    }

    /// Input columns of variables `0..nv` (variable `j` at `j*cap..(j+1)*cap`) and `cap`.
    #[inline]
    pub fn var_cols(&mut self, nv: usize) -> (&mut [f64], usize) {
        (&mut self.val[..nv * self.cap], self.cap)
    }

    /// Input column of parameter `par` (all `cap` slots).
    #[inline]
    pub fn par_col(&mut self, p: &Program, par: usize) -> &mut [f64] {
        let r = p.n_vars + par;
        &mut self.val[r * self.cap..(r + 1) * self.cap]
    }

    /// Gather the varying constant slots of `lanes` into slots `0..lanes.len()`.
    pub fn gather_consts(&mut self, p: &Program, c: &Consts, lanes: &[u32]) {
        assert!(lanes.len() <= self.cap, "lane count above capacity");
        assert!(c.fits(p), "fs-expr: constant table of another program");
        let cap = self.cap;
        for (s, vals) in &c.vary {
            let o = (p.const_base() + *s as usize) * cap;
            let (vc, fc) = (&mut self.val[o..o + cap], &mut self.flag[o..o + cap]);
            for ((v, f), &l) in vc.iter_mut().zip(fc.iter_mut()).zip(lanes) {
                let x = vals[l as usize];
                *v = x;
                *f = !x.is_finite();
            }
        }
    }

    /// Evaluate lanes `lanes` (lane indices into `c`) into slots `0..lanes.len()`: gather the
    /// varying constants, then run. Inputs (variables, parameters) must be set for those slots.
    pub fn run_lanes(&mut self, p: &Program, c: &Consts, lanes: &[u32]) {
        self.gather_consts(p, c, lanes);
        self.exec_lanes(p, c, lanes);
    }

    /// [`Vm::run_lanes`] without the constant gather (already done).
    pub fn exec_lanes(&mut self, p: &Program, c: &Consts, lanes: &[u32]) {
        self.exec(p, lanes.len(), Some((c, lanes)));
    }

    /// Execute the program on lanes `0..n` (constants set per slot by the caller).
    pub fn run(&mut self, p: &Program, n: usize) {
        self.exec(p, n, None);
    }

    fn exec(&mut self, p: &Program, n: usize, cl: Option<(&Consts, &[u32])>) {
        assert!(n <= self.cap, "lane count above capacity");
        assert_eq!(self.n_regs, p.n_regs, "fs-expr: VM of another program");
        if let Some((c, _)) = cl {
            assert!(c.fits(p), "fs-expr: constant table of another program");
        }
        if n == 0 {
            return;
        }
        let hoist = cl.is_some() && self.hoisted.len() == p.code.len();
        if n <= SLOT_MAJOR_MAX && self.sm_all.len() == p.code.len() {
            for slot in 0..n {
                self.exec_slot(p, hoist, cl, slot);
            }
            return;
        }
        for (k, ins) in p.code.iter().enumerate() {
            if hoist && self.hoisted[k] {
                continue;
            }
            self.exec_ins(p, ins, n, cl);
        }
    }

    /// The whole program on one slot (slot-major execution of small lane counts, the common
    /// case of behavioural groups) from the decoded form ([`SIns`]: no per-instruction column
    /// slicing, offset arithmetic or loop setup). Bitwise equal to [`Vm::exec_ins`] on that
    /// slot: every op is element-wise (no lane reads another lane), every value op is
    /// [`prim::eval`] (T0's scalar formula: the same fs-libm core + post as the array path, and
    /// fs-libm guarantees scalar == array bits), helpers are [`prim::h1`]/[`prim::h2`], flags
    /// are combined exactly as in the lane loops, tables go through the same [`table_lane`].
    fn exec_slot(&mut self, p: &Program, hoist: bool, cl: Option<(&Consts, &[u32])>, slot: usize) {
        let cap = self.cap;
        let code = if hoist { &self.sm_live } else { &self.sm_all };
        let (val, flag) = (&mut self.val[..], &mut self.flag[..]);
        for ins in code {
            let (d, a, b, c) = (
                ins.d as usize + slot,
                ins.a as usize + slot,
                ins.b as usize + slot,
                ins.c as usize + slot,
            );
            // `prim::eval` per constant op (its op match folds away), as the lane loops
            macro_rules! sc {
                ($op:expr; $args:expr; $($o:ident),* $(,)?) => {
                    match $op {
                        $(Op::$o => prim::eval(Op::$o, $args),)*
                        other => unreachable!("op {other:?} with the wrong operand count"),
                    }
                };
            }
            match ins.op {
                SOp::V1(op) => {
                    let v = sc!(op; &[val[a]]; Exp, Ln, Log10, Sin, Cos, Tan, Asin, Acos, Atan,
                        Sinh, Cosh, Tanh, Asinh, Acosh, Atanh, Neg, Not, Abs, Sqrt, Sgn, U, Uramp,
                        Int, Floor, Ceil, Round, Buf, Inv, Stp);
                    val[d] = v;
                    flag[d] = flag[a] | !v.is_finite();
                }
                SOp::V2(op) => {
                    let v = sc!(op; &[val[a], val[b]]; Pow, Atan2, Hypot, Pwr, Pwrs, Add, Sub, Mul,
                        Div, Eq, Ne, Lt, Le, Gt, Ge, And, Or, Xor, Min, Max);
                    val[d] = v;
                    flag[d] = flag[a] | flag[b] | !v.is_finite();
                }
                SOp::V3(op) => {
                    let v = sc!(op; &[val[a], val[b], val[c]]; Limit, Uplim, Dnlim);
                    val[d] = v;
                    flag[d] = flag[a] | flag[b] | flag[c] | !v.is_finite();
                }
                SOp::If => {
                    // flag(cond) | flag(selected arm); never the finiteness test
                    let arm = if truth(val[a]) { b } else { c };
                    val[d] = val[arm];
                    flag[d] = flag[a] | flag[arm];
                }
                SOp::PowInt => {
                    let v = prim::cap(fs_libm::pow(val[a], val[b]));
                    val[d] = v;
                    flag[d] = flag[a] | flag[b] | !v.is_finite();
                }
                SOp::Table(k) => {
                    let (Ins::Table { d, at, len, ct } | Ins::Slope { d, at, len, ct }) =
                        p.code[k as usize]
                    else {
                        unreachable!("decoded table of a non-table instruction")
                    };
                    let is_val = matches!(p.code[k as usize], Ins::Table { .. });
                    let regs = &p.args[at as usize..(at + len) as usize];
                    let lane = cl.map(|(c, lanes)| (c, lanes[slot] as usize));
                    table_lane(
                        regs,
                        ct,
                        is_val,
                        d,
                        val,
                        flag,
                        cap,
                        slot,
                        lane,
                        &mut self.pts,
                        &mut self.scratch,
                    );
                }
                SOp::H1(op) => val[d] = prim::h1(op, val[a]),
                SOp::H2(op) => val[d] = prim::h2(op, val[a], val[b]),
                SOp::Sel => val[d] = if val[a] != 0.0 { val[b] } else { val[c] },
            }
        }
    }

    /// One instruction over slots `0..n`.
    fn exec_ins(&mut self, p: &Program, ins: &Ins, n: usize, cl: Option<(&Consts, &[u32])>) {
        let cap = self.cap;
        {
            match *ins {
                Ins::V { op, d, a, n: ar } => self.value_op(op, d, a, ar as usize, n),
                Ins::PowInt { d, a, b } => {
                    let (dv, df, lo, flo) = split(&mut self.val, &mut self.flag, d, cap, n);
                    let (xa, xb) = (col(lo, a, cap, n), col(lo, b, cap, n));
                    let (fa, fb) = (col(flo, a, cap, n), col(flo, b, cap, n));
                    // prim::pow_int(x, n) = cap(fs_libm::pow(x, n))
                    fs_libm::array::pow(dv, xa, xb);
                    for i in 0..n {
                        let v = prim::cap(dv[i]);
                        dv[i] = v;
                        df[i] = fa[i] | fb[i] | !v.is_finite();
                    }
                }
                Ins::Table { d, at, len, ct } | Ins::Slope { d, at, len, ct } => {
                    let is_val = matches!(ins, Ins::Table { .. });
                    let regs = &p.args[at as usize..(at + len) as usize];
                    for l in 0..n {
                        let lane = cl.map(|(c, lanes)| (c, lanes[l] as usize));
                        table_lane(
                            regs,
                            ct,
                            is_val,
                            d,
                            &mut self.val,
                            &mut self.flag,
                            cap,
                            l,
                            lane,
                            &mut self.pts,
                            &mut self.scratch,
                        );
                    }
                }
                Ins::H1 { op, d, a } => {
                    let (dv, _, lo, _) = split(&mut self.val, &mut self.flag, d, cap, n);
                    let x = col(lo, a, cap, n);
                    if !prim::h1_array(op, dv, x) {
                        macro_rules! h1_loop {
                            ($o:expr) => {
                                for i in 0..n {
                                    dv[i] = prim::h1($o, x[i]);
                                }
                            };
                        }
                        match op {
                            H1::Neg => h1_loop!(H1::Neg),
                            H1::Sgn => h1_loop!(H1::Sgn),
                            H1::Abs => h1_loop!(H1::Abs),
                            H1::Sqrt => h1_loop!(H1::Sqrt),
                            other => unreachable!("helper {other:?} has an array core"),
                        }
                    }
                }
                Ins::H2 { op, d, a, b } => {
                    let (dv, _, lo, _) = split(&mut self.val, &mut self.flag, d, cap, n);
                    let (x, y) = (col(lo, a, cap, n), col(lo, b, cap, n));
                    macro_rules! h2_loop {
                        ($o:expr) => {
                            for i in 0..n {
                                dv[i] = prim::h2($o, x[i], y[i]);
                            }
                        };
                    }
                    match op {
                        // prim::h2(Pow) = fs_libm::pow
                        H2::Pow => fs_libm::array::pow(dv, x, y),
                        H2::Add => h2_loop!(H2::Add),
                        H2::Sub => h2_loop!(H2::Sub),
                        H2::Mul => h2_loop!(H2::Mul),
                        H2::Div => h2_loop!(H2::Div),
                        H2::Gt => h2_loop!(H2::Gt),
                        H2::Lt => h2_loop!(H2::Lt),
                        H2::Eq => h2_loop!(H2::Eq),
                    }
                }
                Ins::Sel { d, c, a, b } => {
                    let (dv, _, lo, _) = split(&mut self.val, &mut self.flag, d, cap, n);
                    let (xc, xa, xb) = (col(lo, c, cap, n), col(lo, a, cap, n), col(lo, b, cap, n));
                    for i in 0..n {
                        dv[i] = if xc[i] != 0.0 { xa[i] } else { xb[i] };
                    }
                }
            }
        }
    }

    /// One value op over lanes `0..n` (flagged).
    fn value_op(&mut self, op: Op, d: Reg, a: [Reg; 3], ar: usize, n: usize) {
        let cap = self.cap;
        let (dv, df, lo, flo) = split(&mut self.val, &mut self.flag, d, cap, n);
        let (x0, f0) = (col(lo, a[0], cap, n), col(flo, a[0], cap, n));
        match ar {
            1 => {
                if prim::is_core1(op) {
                    prim::core1_array(op, dv, x0);
                    macro_rules! post1_loop {
                        ($o:expr) => {
                            for i in 0..n {
                                let v = prim::post1($o, x0[i], dv[i]);
                                dv[i] = v;
                                df[i] = f0[i] | !v.is_finite();
                            }
                        };
                    }
                    mono!(op; post1_loop; Exp, Ln, Log10, Sin, Cos, Tan, Asin, Acos, Atan, Sinh,
                        Cosh, Tanh, Asinh, Acosh, Atanh);
                } else {
                    macro_rules! un_loop {
                        ($o:expr) => {
                            for i in 0..n {
                                let v = prim::eval($o, &[x0[i]]);
                                dv[i] = v;
                                df[i] = f0[i] | !v.is_finite();
                            }
                        };
                    }
                    mono!(op; un_loop; Neg, Not, Abs, Sqrt, Sgn, U, Uramp, Int, Floor, Ceil,
                        Round, Buf, Inv, Stp);
                }
            }
            2 => {
                let (x1, f1) = (col(lo, a[1], cap, n), col(flo, a[1], cap, n));
                if prim::is_core2(op) {
                    if matches!(op, Op::Pwr | Op::Pwrs) {
                        let t = &mut self.tmp[..n];
                        for i in 0..n {
                            t[i] = prim::pre2(op, x0[i]);
                        }
                        prim::core2_array(op, dv, t, x1);
                    } else {
                        prim::core2_array(op, dv, x0, x1);
                    }
                    macro_rules! post2_loop {
                        ($o:expr) => {
                            for i in 0..n {
                                let v = prim::post2($o, x0[i], dv[i]);
                                dv[i] = v;
                                df[i] = f0[i] | f1[i] | !v.is_finite();
                            }
                        };
                    }
                    mono!(op; post2_loop; Pow, Atan2, Hypot, Pwr, Pwrs);
                } else {
                    macro_rules! bin_loop {
                        ($o:expr) => {
                            for i in 0..n {
                                let v = prim::eval($o, &[x0[i], x1[i]]);
                                dv[i] = v;
                                df[i] = f0[i] | f1[i] | !v.is_finite();
                            }
                        };
                    }
                    mono!(op; bin_loop; Add, Sub, Mul, Div, Eq, Ne, Lt, Le, Gt, Ge, And, Or, Xor,
                        Min, Max);
                }
            }
            _ => {
                let (x1, f1) = (col(lo, a[1], cap, n), col(flo, a[1], cap, n));
                let (x2, f2) = (col(lo, a[2], cap, n), col(flo, a[2], cap, n));
                if op == Op::If {
                    for i in 0..n {
                        let ta = truth(x0[i]);
                        dv[i] = if ta { x1[i] } else { x2[i] };
                        df[i] = f0[i] | if ta { f1[i] } else { f2[i] };
                    }
                } else {
                    macro_rules! tern_loop {
                        ($o:expr) => {
                            for i in 0..n {
                                let v = prim::eval($o, &[x0[i], x1[i], x2[i]]);
                                dv[i] = v;
                                df[i] = f0[i] | f1[i] | f2[i] | !v.is_finite();
                            }
                        };
                    }
                    mono!(op; tern_loop; Limit, Uplim, Dnlim);
                }
            }
        }
    }

    /// Register column `r` (all `cap` slots).
    #[inline]
    pub fn reg(&self, r: Reg) -> &[f64] {
        &self.val[r as usize * self.cap..(r as usize + 1) * self.cap]
    }

    /// Flag column of register `r`.
    #[inline]
    pub fn reg_flag(&self, r: Reg) -> &[bool] {
        &self.flag[r as usize * self.cap..(r as usize + 1) * self.cap]
    }

    /// Raw register file for T2 (fs-exprjit): (values, flags, cap); column `r` is
    /// `[r*cap, (r+1)*cap)`.
    pub fn regs_mut(&mut self) -> (&mut [f64], &mut [bool], usize) {
        (&mut self.val, &mut self.flag, self.cap)
    }

    /// Registers of the program this VM was built for.
    pub fn n_regs(&self) -> usize {
        self.n_regs
    }

    #[inline]
    pub fn value(&self, p: &Program, root: usize, lane: usize) -> f64 {
        self.val[p.root_val[root] as usize * self.cap + lane]
    }

    #[inline]
    pub fn flag(&self, p: &Program, root: usize, lane: usize) -> bool {
        self.flag[p.root_val[root] as usize * self.cap + lane]
    }

    /// Tangent of root w.r.t. variable `var` (saturated; structural zero = +0).
    #[inline]
    pub fn tangent(&self, p: &Program, root: usize, var: usize, lane: usize) -> f64 {
        match p.root_tan[root * p.n_vars + var] {
            Some(r) => sat(self.val[r as usize * self.cap + lane]),
            None => 0.0,
        }
    }

    /// Decision bit and crossing value.
    pub fn decision(&self, p: &Program, k: usize, lane: usize) -> (bool, f64) {
        let (op, which, a, n) = p.dec[k];
        let mut x = [0.0; 3];
        for q in 0..n as usize {
            x[q] = self.val[a[q] as usize * self.cap + lane];
        }
        decide(op, which, &x[..n as usize])
    }

    /// Decision `k` of lane slots `0..lanes.len()` at once: slot `s`'s `(bit, crossing)` goes
    /// to `bits[i]`, `cross[i]` with `i = lanes[s] * stride + k`. The same values as
    /// [`Vm::decision`] per slot (the op's [`decide`] arm, written out per op with the
    /// dispatch hoisted out of the lane loop; other ops go through `decide`).
    pub fn decision_lanes(
        &self,
        p: &Program,
        k: usize,
        lanes: &[u32],
        stride: usize,
        bits: &mut [bool],
        cross: &mut [f64],
    ) {
        self.decision_slots(p, k, lanes.len(), |s, b, c| {
            let i = lanes[s] as usize * stride + k;
            bits[i] = b;
            cross[i] = c;
        });
    }

    /// Decision `k` of slots `0..m` into `bits[s]`, `cross[s]`: the values of
    /// [`Vm::decision_slots`] (the same arms), as plain column loops.
    pub fn decision_cols(
        &self,
        p: &Program,
        k: usize,
        m: usize,
        bits: &mut [bool],
        cross: &mut [f64],
    ) {
        let (op, which, a, n) = p.dec[k];
        let col = |q: usize| &self.val[a[q] as usize * self.cap..][..m];
        let (bits, cross) = (&mut bits[..m], &mut cross[..m]);
        macro_rules! un {
            (|$v:ident| $b:expr, $c:expr) => {{
                for ((o, x), &$v) in bits.iter_mut().zip(cross.iter_mut()).zip(col(0)) {
                    *o = $b;
                    *x = $c;
                }
            }};
        }
        macro_rules! bin {
            (|$u:ident, $v:ident| $b:expr) => {{
                let it = bits
                    .iter_mut()
                    .zip(cross.iter_mut())
                    .zip(col(0).iter().zip(col(1)));
                for ((o, x), (&$u, &$v)) in it {
                    *o = $b;
                    *x = $u - $v;
                }
            }};
        }
        match (op, n) {
            // `if` has its branches as operands too; `decide` reads the condition only
            (Op::If | Op::Buf, _) => un!(|v| v > 0.5, v - 0.5),
            (Op::U | Op::Stp, 1) => un!(|v| v > 0.0, v),
            (Op::Inv, 1) => un!(|v| v <= 0.5, v - 0.5),
            // prim::eval's comparison is `1.0` or `0.0`; the bit is `!= 0.0` of it
            (Op::Eq, 2) => bin!(|u, v| u == v),
            (Op::Ne, 2) => bin!(|u, v| u != v),
            (Op::Lt, 2) => bin!(|u, v| u < v),
            (Op::Le, 2) => bin!(|u, v| u <= v),
            (Op::Gt, 2) => bin!(|u, v| u > v),
            (Op::Ge, 2) => bin!(|u, v| u >= v),
            (Op::Limit, 3) => {
                let it = bits.iter_mut().zip(cross.iter_mut());
                let ops = col(0).iter().zip(col(1)).zip(col(2));
                if which == 0 {
                    for ((o, x), ((&v, &a), &b)) in it.zip(ops) {
                        let lo = fs_spec::fmin(a, b);
                        *o = v > lo;
                        *x = v - lo;
                    }
                } else {
                    for ((o, x), ((&v, &a), &b)) in it.zip(ops) {
                        let (lo, hi) = (fs_spec::fmin(a, b), fs_spec::fmax(a, b));
                        *o = fs_spec::fmax(v, lo) < hi;
                        *x = v - hi;
                    }
                }
            }
            _ => {
                for s in 0..m {
                    let mut x = [0.0; 3];
                    for q in 0..n as usize {
                        x[q] = self.val[a[q] as usize * self.cap + s];
                    }
                    (bits[s], cross[s]) = decide(op, which, &x[..n as usize]);
                }
            }
        }
    }

    /// The decisions of `p` as kernels over this VM's register file ([`DecPlan`]).
    pub fn dec_plan(&self, p: &Program) -> DecPlan {
        let o = |r: Reg| r as usize * self.cap;
        let ks = p
            .dec
            .iter()
            .enumerate()
            .map(|(k, &(op, which, a, n))| match (op, n) {
                // the arms of `decision_cols`, in its order
                (Op::If | Op::Buf, _) => DecKernel::Half(o(a[0])),
                (Op::U | Op::Stp, 1) => DecKernel::Pos(o(a[0])),
                (Op::Inv, 1) => DecKernel::Inv(o(a[0])),
                (Op::Eq, 2) => DecKernel::Eq(o(a[0]), o(a[1])),
                (Op::Ne, 2) => DecKernel::Ne(o(a[0]), o(a[1])),
                (Op::Lt, 2) => DecKernel::Lt(o(a[0]), o(a[1])),
                (Op::Le, 2) => DecKernel::Le(o(a[0]), o(a[1])),
                (Op::Gt, 2) => DecKernel::Gt(o(a[0]), o(a[1])),
                (Op::Ge, 2) => DecKernel::Ge(o(a[0]), o(a[1])),
                (Op::Limit, 3) if which == 0 => DecKernel::LimLo(o(a[0]), o(a[1]), o(a[2])),
                (Op::Limit, 3) => DecKernel::LimHi(o(a[0]), o(a[1]), o(a[2])),
                _ => DecKernel::Gen(k),
            })
            .collect();
        DecPlan {
            key: p.key_hash(),
            cap: self.cap,
            ks,
        }
    }

    /// Decision `k` of slot `s` through `plan` (made by [`Vm::dec_plan`] of this VM and `p`;
    /// checked once per batch with [`DecPlan::fits`]): the values of [`Vm::decision`]
    /// (the arms of [`Vm::decision_cols`]).
    #[inline(always)]
    pub fn decide_at(&self, p: &Program, plan: &DecPlan, k: usize, s: usize) -> (bool, f64) {
        let v = |o: usize| self.val[o + s];
        match plan.ks[k] {
            DecKernel::Half(a) => (v(a) > 0.5, v(a) - 0.5),
            DecKernel::Pos(a) => (v(a) > 0.0, v(a)),
            DecKernel::Inv(a) => (v(a) <= 0.5, v(a) - 0.5),
            DecKernel::Eq(a, b) => (v(a) == v(b), v(a) - v(b)),
            DecKernel::Ne(a, b) => (v(a) != v(b), v(a) - v(b)),
            DecKernel::Lt(a, b) => (v(a) < v(b), v(a) - v(b)),
            DecKernel::Le(a, b) => (v(a) <= v(b), v(a) - v(b)),
            DecKernel::Gt(a, b) => (v(a) > v(b), v(a) - v(b)),
            DecKernel::Ge(a, b) => (v(a) >= v(b), v(a) - v(b)),
            DecKernel::LimLo(x, a, b) => {
                let lo = fs_spec::fmin(v(a), v(b));
                (v(x) > lo, v(x) - lo)
            }
            DecKernel::LimHi(x, a, b) => {
                let (lo, hi) = (fs_spec::fmin(v(a), v(b)), fs_spec::fmax(v(a), v(b)));
                (fs_spec::fmax(v(x), lo) < hi, v(x) - hi)
            }
            DecKernel::Gen(k) => self.decision(p, k, s),
        }
    }

    /// Decision `k` of slots `0..lanes.len()` through `plan` (checked with [`DecPlan::fits`]):
    /// `put(lanes[s], bit, crossing)` per slot in slot order, with the values of
    /// [`Vm::decide_at`] (one loop per kernel; `put` is inlined into each).
    #[inline(always)]
    pub fn decision_lanes_each(
        &self,
        p: &Program,
        plan: &DecPlan,
        k: usize,
        lanes: &[u32],
        mut put: impl FnMut(u32, bool, f64),
    ) {
        let m = lanes.len();
        let col = |o: usize| &self.val[o..o + m];
        macro_rules! un {
            ($a:expr, |$v:ident| $b:expr, $c:expr) => {{
                for (&l, &$v) in lanes.iter().zip(col($a)) {
                    put(l, $b, $c);
                }
            }};
        }
        macro_rules! bin {
            ($a:expr, $b:expr, |$u:ident, $v:ident| $e:expr) => {{
                for (&l, (&$u, &$v)) in lanes.iter().zip(col($a).iter().zip(col($b))) {
                    put(l, $e, $u - $v);
                }
            }};
        }
        match plan.ks[k] {
            DecKernel::Half(a) => un!(a, |v| v > 0.5, v - 0.5),
            DecKernel::Pos(a) => un!(a, |v| v > 0.0, v),
            DecKernel::Inv(a) => un!(a, |v| v <= 0.5, v - 0.5),
            DecKernel::Eq(a, b) => bin!(a, b, |u, v| u == v),
            DecKernel::Ne(a, b) => bin!(a, b, |u, v| u != v),
            DecKernel::Lt(a, b) => bin!(a, b, |u, v| u < v),
            DecKernel::Le(a, b) => bin!(a, b, |u, v| u <= v),
            DecKernel::Gt(a, b) => bin!(a, b, |u, v| u > v),
            DecKernel::Ge(a, b) => bin!(a, b, |u, v| u >= v),
            DecKernel::LimLo(x, a, b) => {
                for (&l, (&v, (&a, &b))) in lanes
                    .iter()
                    .zip(col(x).iter().zip(col(a).iter().zip(col(b))))
                {
                    let lo = fs_spec::fmin(a, b);
                    put(l, v > lo, v - lo);
                }
            }
            DecKernel::LimHi(x, a, b) => {
                for (&l, (&v, (&a, &b))) in lanes
                    .iter()
                    .zip(col(x).iter().zip(col(a).iter().zip(col(b))))
                {
                    let (lo, hi) = (fs_spec::fmin(a, b), fs_spec::fmax(a, b));
                    put(l, fs_spec::fmax(v, lo) < hi, v - hi);
                }
            }
            DecKernel::Gen(k) => {
                for (s, &l) in lanes.iter().enumerate() {
                    let (b, c) = self.decision(p, k, s);
                    put(l, b, c);
                }
            }
        }
    }

    /// Decision `k` of lane slots `0..m` at once: `put(slot, bit, crossing)` per slot, in slot
    /// order, with the values of [`Vm::decision`] (see [`Vm::decision_lanes`]).
    #[inline]
    pub fn decision_slots(
        &self,
        p: &Program,
        k: usize,
        m: usize,
        mut put: impl FnMut(usize, bool, f64),
    ) {
        let (op, which, a, n) = p.dec[k];
        let col = |q: usize| &self.val[a[q] as usize * self.cap..][..m];
        match (op, n) {
            (Op::If | Op::Buf, _) => {
                for (s, &v) in col(0).iter().enumerate() {
                    put(s, v > 0.5, v - 0.5);
                }
            }
            (Op::U | Op::Stp, 1) => {
                for (s, &v) in col(0).iter().enumerate() {
                    put(s, v > 0.0, v);
                }
            }
            (Op::Inv, 1) => {
                for (s, &v) in col(0).iter().enumerate() {
                    put(s, v <= 0.5, v - 0.5);
                }
            }
            (Op::Eq | Op::Ne | Op::Lt | Op::Le | Op::Gt | Op::Ge, 2) => {
                // prim::eval's comparison is `1.0` or `0.0`; the bit is `!= 0.0` of it
                #[inline(always)]
                fn cmp<F: Fn(f64, f64) -> bool>(
                    c0: &[f64],
                    c1: &[f64],
                    f: F,
                    put: &mut impl FnMut(usize, bool, f64),
                ) {
                    for (s, (&x0, &x1)) in c0.iter().zip(c1).enumerate() {
                        put(s, f(x0, x1), x0 - x1);
                    }
                }
                let (c0, c1) = (col(0), col(1));
                match op {
                    Op::Eq => cmp(c0, c1, |x0, x1| x0 == x1, &mut put),
                    Op::Ne => cmp(c0, c1, |x0, x1| x0 != x1, &mut put),
                    Op::Lt => cmp(c0, c1, |x0, x1| x0 < x1, &mut put),
                    Op::Le => cmp(c0, c1, |x0, x1| x0 <= x1, &mut put),
                    Op::Gt => cmp(c0, c1, |x0, x1| x0 > x1, &mut put),
                    _ => cmp(c0, c1, |x0, x1| x0 >= x1, &mut put),
                }
            }
            _ => {
                for s in 0..m {
                    let mut x = [0.0; 3];
                    for q in 0..n as usize {
                        x[q] = self.val[a[q] as usize * self.cap + s];
                    }
                    let (b, c) = decide(op, which, &x[..n as usize]);
                    put(s, b, c);
                }
            }
        }
    }

    /// Copy all outputs of `lane` into `out` (same layout as T0).
    pub fn read(&self, p: &Program, lane: usize, out: &mut EvalOut) {
        out.resize(p.n_roots(), p.n_vars, p.n_decisions());
        for r in 0..p.n_roots() {
            out.values[r] = self.value(p, r, lane);
            out.flags[r] = self.flag(p, r, lane);
            for j in 0..p.n_vars {
                out.tans[r * p.n_vars + j] = self.tangent(p, r, j, lane);
            }
        }
        for k in 0..p.n_decisions() {
            let (b, c) = self.decision(p, k, lane);
            out.bits[k] = b;
            out.cross[k] = c;
        }
    }
}

//! Cranelift code generation for the statement lists of `plan.rs`.
//!
//! One function per chunk (`extern "C" fn(*mut Ctx) -> i32`, 0 = ok, `step + 1` = the pivot of
//! elimination step `step` failed). Arithmetic is emitted one IEEE op per spec op: `fma` exactly
//! where the spec writes it (Cranelift `fma`, lowered to a fused multiply-add instruction), and
//! `fsub`, `fmul`, `fdiv`, `fabs`, `fcmp` elsewhere. Cranelift performs no FP reassociation or
//! contraction (it is the Wasm compiler; Wasm forbids both), no NaN canonicalization unless
//! enabled (it is not), and the emitted code is checked for unrequested fused ops (`vcode` scan).
//!
//! Addressing: every array is split into segments of 4096 elements; the executor passes one
//! pointer per segment in `Ctx::segs` (opaque loads, so Cranelift cannot fold them back into a
//! single base with offsets beyond the aarch64 scaled-immediate range).

use std::collections::HashMap;

use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{AbiParam, InstBuilder, MemFlags, Value, types};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};

use crate::plan::{Arr, Cell, Fin, Init, N_ARR, Ref, Stmt};

/// Elements per segment.
pub(crate) const SEG: usize = 4096;
/// Segment pointer slots in `Ctx`.
pub(crate) const MAXSEG: usize = 128;

/// Segment pointer slots of the small context (`CtxN<SMALLSEG>`), used when a program needs
/// at most that many: the per-call setup then writes 128 bytes instead of 1 KB.
pub(crate) const SMALLSEG: usize = 16;

/// Per-call context of every generated function. Layout is part of the generated code; the
/// code reads only the header and the slots below `SegMap::used`, so a context with `M >= used`
/// slots serves every function of the program.
#[repr(C)]
pub(crate) struct CtxN<const M: usize> {
    /// Pivot test as an integer range on the bits of `|u|`: ok iff
    /// `bits(|u|) - piv_lo <= piv_range` (wrapping, unsigned); see `lib.rs::piv_bounds`.
    pub piv_lo: u64,
    pub piv_range: u64,
    pub segs: [*mut u8; M],
}

/// The full context (`MAXSEG` slots).
pub(crate) type Ctx = CtxN<MAXSEG>;

const OFF_PIVLO: i32 = 0;
const OFF_PIVRANGE: i32 = 8;
const OFF_SEGS: i32 = 16;

/// Element size in bytes of every array (all f64 since the `changed` flags left with).
const ESIZE: usize = 8;

/// Segment slot assignment of one program: `first[arr]` = slot of segment 0 of `arr`,
/// `count[arr]` = slots of `arr` (segments beyond `count` address from the last slot with a
/// larger offset; correct, only slower).
#[derive(Clone, Debug)]
pub(crate) struct SegMap {
    pub first: [usize; N_ARR],
    pub count: [usize; N_ARR],
    /// Slots in use (`sum(count)`), and per slot its segment byte offset (`fill_masked`).
    used: usize,
    slot_off: [usize; MAXSEG],
}

impl SegMap {
    pub fn new(bounds: &[usize; N_ARR]) -> SegMap {
        let mut first = [0; N_ARR];
        let mut count = [0; N_ARR];
        // every array gets its segment 0 first, then the remaining segments while slots last
        let mut used = 0;
        for a in 0..N_ARR {
            first[a] = used;
            count[a] = 1;
            used += 1;
        }
        let mut more = true;
        let mut extra = vec![Vec::new(); N_ARR];
        while more {
            more = false;
            for a in 0..N_ARR {
                let nseg = bounds[a].div_ceil(SEG).max(1);
                let have = 1 + extra[a].len();
                if have < nseg && used < MAXSEG {
                    extra[a].push(used);
                    used += 1;
                    more = true;
                }
            }
        }
        // make slots contiguous per array: rebuild the order
        let mut s = 0;
        for a in 0..N_ARR {
            first[a] = s;
            count[a] = 1 + extra[a].len();
            s += count[a];
        }
        let mut slot_off = [0usize; MAXSEG];
        for a in 0..N_ARR {
            for k in 0..count[a] {
                slot_off[first[a] + k] = k * SEG * ESIZE;
            }
        }
        SegMap {
            first,
            count,
            used: s,
            slot_off,
        }
    }

    /// Segment slots in use.
    pub fn used(&self) -> usize {
        self.used
    }

    /// (slot, byte offset) of element `idx` of `arr`.
    pub fn locate(&self, arr: Arr, idx: u32) -> (usize, i64) {
        let a = arr as usize;
        let k = (idx as usize / SEG).min(self.count[a] - 1);
        let off = (idx as usize - k * SEG) * ESIZE;
        (self.first[a] + k, off as i64)
    }

    /// Fill the slots of the arrays in `mask` (bit `a` = array `a`; slots of an array are
    /// contiguous, `first[a]..first[a] + count[a]`) from the array base pointers: segment `k` of
    /// array `a` points at offset `min(k * SEG, len) * ESIZE`. The other slots are left as they
    /// are (a kernel's code reads only the slots of the arrays it addresses).
    pub fn fill_masked(
        &self,
        segs: &mut [std::mem::MaybeUninit<*mut u8>],
        mask: u32,
        bases: &[*mut u8; N_ARR],
        lens: &[usize; N_ARR],
    ) {
        let mut m = mask;
        while m != 0 {
            let a = m.trailing_zeros() as usize;
            m &= m - 1;
            let (f, c) = (self.first[a], self.count[a]);
            let lim = lens[a] * ESIZE;
            for (s, &off) in segs[f..f + c].iter_mut().zip(&self.slot_off[f..f + c]) {
                // wrapping_add: never dereferenced unless an index of that segment is (which then
                // lies inside the slice, validated at compile time and by the length asserts)
                s.write(bases[a].wrapping_add(off.min(lim)));
            }
        }
    }
}

/// Emission statistics of one function.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct EmitStats {
    pub fma: usize,
    pub loads: usize,
    pub forwarded: usize,
}

struct Em<'a, 'b> {
    b: &'a mut FunctionBuilder<'b>,
    segmap: &'a SegMap,
    seg: HashMap<usize, Value>,
    cache: HashMap<Ref, (Value, usize)>,
    t: usize,
    window: usize,
    /// +0.0, defined once at the chunk entry: the accumulator start of every `fma` chain and the
    /// fill value. One per use cost an instruction per cell (`movi`: 8 % of solve_iter's code on
    /// the engine's program for the largest benchmark deck); the shared value mostly stays in a register (32 FP registers
    /// on aarch64).
    zero0: Value,
    /// (piv_lo, piv_range), loaded once at the entry of a chunk with pivots.
    piv: Option<(Value, Value)>,
    st: EmitStats,
    /// Cold blocks returning `step + 1`, filled after the body (a block must be terminated
    /// before the builder switches away from it).
    fails: Vec<(cranelift_codegen::ir::Block, u32)>,
}

fn mf() -> MemFlags {
    // aligned, cannot trap (indices validated), not read-only (some arrays are written)
    MemFlags::trusted()
}

impl Em<'_, '_> {
    /// The chunk's +0.0 (one definition at the entry; see README "code shape").
    fn zero(&mut self) -> Value {
        self.zero0
    }

    fn addr(&mut self, x: Ref) -> (Value, i32) {
        let (slot, off) = self.segmap.locate(x.arr, x.idx);
        let off = i32::try_from(off).expect("offset validated at compile time");
        let v = self.seg[&slot];
        (v, off)
    }

    fn load_f(&mut self, x: Ref) -> Value {
        if let Some(&(v, t)) = self.cache.get(&x)
            && self.t - t <= self.window
        {
            self.st.forwarded += 1;
            return v;
        }
        let (p, off) = self.addr(x);
        let v = self.b.ins().load(types::F64, mf(), p, off);
        self.st.loads += 1;
        if self.window > 0 {
            self.cache.insert(x, (v, self.t));
        }
        v
    }

    fn store_f(&mut self, x: Ref, v: Value) {
        let (p, off) = self.addr(x);
        self.b.ins().store(mf(), v, p, off);
        if self.window > 0 {
            self.cache.insert(x, (v, self.t));
        } else {
            self.cache.remove(&x);
        }
    }

    fn a_val(&mut self, a: Option<Ref>) -> Value {
        match a {
            Some(x) => self.load_f(x),
            None => self.zero(),
        }
    }

    /// Cold block returning `step + 1` (one per pivot).
    fn fail_block(&mut self, step: u32) -> cranelift_codegen::ir::Block {
        let blk = self.b.create_block();
        self.b.set_cold_block(blk);
        self.fails.push((blk, step));
        blk
    }

    /// One cell.
    fn cell(&mut self, c: &Cell) {
        let mut acc = match c.init {
            Init::Zero => None,
            Init::Load(x) => Some(self.load_f(x)),
        };
        for &(l, u) in &c.pairs {
            self.t += 1;
            let lv = self.load_f(l);
            let uv = self.load_f(u);
            let a0 = match acc {
                Some(a) => a,
                None => self.zero(),
            };
            acc = Some(self.b.ins().fma(lv, uv, a0));
            self.st.fma += 1;
        }
        // `a - acc`; with acc = +0.0 from no pairs and a zero init this is `a` (exact)
        let sub = |em: &mut Self, a: Option<Ref>, acc: Option<Value>| -> Value {
            let av = em.a_val(a);
            match acc {
                None => av,
                Some(acc) => em.b.ins().fsub(av, acc),
            }
        };
        let v = match c.fin {
            Fin::Acc => match acc {
                Some(a) => a,
                None => self.zero(),
            },
            Fin::Sub(a) => sub(self, a, acc),
            Fin::Lower { a, rp } => {
                let d = sub(self, a, acc);
                let rpv = self.load_f(rp);
                self.b.ins().fmul(d, rpv)
            }
            Fin::Pivot { a, step } => {
                let u = sub(self, a, acc);
                let ab = self.b.ins().fabs(u);
                let fail = self.fail_block(step);
                // ok iff pivlo <= |u| <= MAX (the spec predicate, see `pivlo`), as one unsigned
                // range test on the bits of |u| (`piv_bounds`)
                let (lo, range) = self.piv.expect("pivot bounds loaded at chunk entry");
                let ib = self.b.ins().bitcast(types::I64, MemFlags::new(), ab);
                let d = self.b.ins().isub(ib, lo);
                let bad = self.b.ins().icmp(IntCC::UnsignedGreaterThan, d, range);
                let n1 = self.b.create_block();
                self.b.ins().brif(bad, fail, &[], n1, &[]);
                self.b.switch_to_block(n1);
                let one = self.b.ins().f64const(1.0);
                self.b.ins().fdiv(one, u)
            }
        };
        self.store_f(c.dst, v);
    }
}

/// Build the body of one chunk function into `func` (signature set here).
pub(crate) fn build_chunk(
    func: &mut cranelift_codegen::ir::Function,
    fctx: &mut FunctionBuilderContext,
    stmts: &[Stmt],
    segmap: &SegMap,
    window: usize,
    fcfg: cranelift_codegen::isa::TargetFrontendConfig,
) -> EmitStats {
    let ptr = fcfg.pointer_type();
    func.signature.params.push(AbiParam::new(ptr));
    func.signature.returns.push(AbiParam::new(types::I32));
    let mut b = FunctionBuilder::new(func, fctx);
    let entry = b.create_block();
    b.append_block_params_for_function_params(entry);
    b.switch_to_block(entry);
    let ctx = b.block_params(entry)[0];
    // segment pointers used by this chunk
    let mut used: Vec<usize> = Vec::new();
    let mut mark = |x: &Ref| used.push(segmap.locate(x.arr, x.idx).0);
    for s in stmts {
        match s {
            Stmt::Cell(c) => {
                mark(&c.dst);
                if let Init::Load(x) = c.init {
                    mark(&x);
                }
                for (l, u) in &c.pairs {
                    mark(l);
                    mark(u);
                }
                match &c.fin {
                    Fin::Acc => {}
                    Fin::Sub(a) | Fin::Pivot { a, .. } => {
                        if let Some(a) = a {
                            mark(a)
                        }
                    }
                    Fin::Lower { a, rp } => {
                        if let Some(a) = a {
                            mark(a)
                        }
                        mark(rp);
                    }
                }
            }
        }
    }
    used.sort_unstable();
    used.dedup();
    let ro = mf().with_readonly();
    let mut seg = HashMap::new();
    for &s in &used {
        let v = b.ins().load(ptr, ro, ctx, OFF_SEGS + 8 * s as i32);
        seg.insert(s, v);
    }
    let pivots = stmts
        .iter()
        .any(|s| matches!(s, Stmt::Cell(c) if matches!(c.fin, Fin::Pivot { .. })));
    let piv = if pivots {
        let lo = b.ins().load(types::I64, ro, ctx, OFF_PIVLO);
        let range = b.ins().load(types::I64, ro, ctx, OFF_PIVRANGE);
        Some((lo, range))
    } else {
        None
    };
    let zero0 = b.ins().f64const(0.0);
    let mut em = Em {
        zero0,
        b: &mut b,
        segmap,
        seg,
        cache: HashMap::new(),
        t: 0,
        window,
        piv,
        st: EmitStats::default(),
        fails: Vec::new(),
    };
    for s in stmts {
        // the window counts ops: a forwarded value is live for at most ~`window` ops of code
        em.t += 1;
        match s {
            Stmt::Cell(c) => em.cell(c),
        }
    }
    let r0 = em.b.ins().iconst(types::I32, 0);
    em.b.ins().return_(&[r0]);
    for (blk, step) in std::mem::take(&mut em.fails) {
        em.b.switch_to_block(blk);
        let r = em.b.ins().iconst(types::I32, step as i64 + 1);
        em.b.ins().return_(&[r]);
    }
    let st = em.st;
    b.seal_all_blocks();
    b.finalize();
    st
}

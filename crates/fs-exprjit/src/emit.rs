//! Cranelift code for one [`Program`]: a loop over the slots `0..n` whose body is the program
//! as straight-line SSA code (CSE as in T1: one value per register).
//!
//! Semantics are `prim`'s, op by op:
//! - inline: `+ - * /` (plain IEEE, then the run-time saturation as two selects), comparisons,
//!   booleans, `if`, `min/max/limit`, `abs`, `sgn`, `u/stp/buf/inv/uramp`, `sqrt` (IEEE `sqrt`
//!   plus the domain selects), every derivative helper but the fs-libm ones, and `sel`. Every
//!   branch of `prim` is a select over values computed from the same IEEE operations (one
//!   Cranelift instruction per Rust operation, operands in the written order, no fusion, no
//!   reassociation, no NaN canonicalization);
//! - calls: every op with an fs-libm core, the rounding ops and `uplim`/`dnlim` through
//!   `extern "C"` wrappers of `prim` (`wrappers.rs`); tables through a helper that runs the VM's own per-slot code
//!   ([`fs_expr::t1::exec_table_slot`]) on the register file (operands stored before the call);
//! - error flags: `OR(operand flags) | !(|v| < inf)` per value op, `if`: `flag(c) | flag(sel)`.
//!
//! Memory: the VM's register file (`val[r*cap + slot]`, `flag[r*cap + slot]`). Inputs are read
//! from it (variables and parameters carry no flag: the VM never sets their flag bytes; constant
//! slot flags are read), immediates are materialized, and only the registers the caller reads
//! (root values with flags, root tangents, decision operands) and table operands are stored.

use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::{
    AbiParam, Function, InstBuilder, MemFlags, SigRef, Signature, Type, Value, types,
};
use cranelift_codegen::isa::CallConv;
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use fs_expr::prim::{BIG, H1, H2};
use fs_expr::t1::{Ins, Reg};
use fs_expr::{Program, prim};
use fs_ir::Op;

use crate::wrappers;

/// Per-call context (layout is part of the generated code).
#[repr(C)]
pub(crate) struct Ctx {
    pub val: *mut f64,
    pub flag: *mut u8,
    /// `cap * 8` (bytes between value columns).
    pub vstride: u64,
    /// `cap` (bytes between flag columns).
    pub fstride: u64,
    /// Slots to run.
    pub n: u64,
    /// Context of the table helper.
    pub hctx: *mut u8,
    /// `extern "C" fn(hctx, k: u32, slot: u64)`.
    pub helper: usize,
}

const OFF_VAL: i32 = 0;
const OFF_FLAG: i32 = 8;
const OFF_VSTRIDE: i32 = 16;
const OFF_FSTRIDE: i32 = 24;
const OFF_N: i32 = 32;
const OFF_HCTX: i32 = 40;
const OFF_HELPER: i32 = 48;

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct EmitStats {
    pub inline_ops: usize,
    pub calls: usize,
    pub stores: usize,
}

fn mf() -> MemFlags {
    // aligned, cannot trap: every address is r*cap + slot with r < n_regs, slot < n <= cap
    // (asserted by the caller)
    MemFlags::trusted()
}

#[derive(Clone, Copy)]
struct R {
    v: Value,
    /// i8 0/1; None = statically false.
    f: Option<Value>,
}

struct Em<'a, 'b> {
    b: &'a mut FunctionBuilder<'b>,
    p: &'a Program,
    ptr: Type,
    /// `slot * 8` and `slot` (byte offsets of this slot in a value / flag column).
    off8: Value,
    off1: Value,
    /// Column base pointers (value, flag) of the registers accessed in memory, computed once
    /// in the entry block.
    vbase: Vec<Option<Value>>,
    fbase: Vec<Option<Value>>,
    hctx: Value,
    helper: Value,
    slot: Value,
    regs: Vec<Option<R>>,
    stored: Vec<bool>,
    imm: Vec<Option<f64>>,
    sig1: SigRef,
    sig2: SigRef,
    sig3: SigRef,
    sig_tab: SigRef,
    st: EmitStats,
}

impl Em<'_, '_> {
    fn fc(&mut self, x: f64) -> Value {
        self.b.ins().f64const(x)
    }

    fn vaddr(&mut self, r: Reg) -> Value {
        let b = self.vbase[r as usize].expect("column base of a memory register");
        self.b.ins().iadd(b, self.off8)
    }

    fn faddr(&mut self, r: Reg) -> Value {
        let b = self.fbase[r as usize].expect("column base of a memory register");
        self.b.ins().iadd(b, self.off1)
    }

    /// Value (and flag) of register `r` in this slot.
    fn get(&mut self, r: Reg) -> R {
        if let Some(x) = self.regs[r as usize] {
            return x;
        }
        let x = if let Some(v) = self.imm[r as usize] {
            R {
                v: self.fc(v),
                f: None,
            }
        } else {
            let nvp = (self.p.n_vars + self.p.n_pars) as Reg;
            let nin = (self.p.const_base() + self.p.n_consts) as Reg;
            assert!(r < nin, "fs-exprjit: register {r} used before definition");
            let a = self.vaddr(r);
            let v = self.b.ins().load(types::F64, mf(), a, 0);
            let f = if r >= nvp {
                let fa = self.faddr(r);
                Some(self.b.ins().load(types::I8, mf(), fa, 0))
            } else {
                None
            };
            R { v, f }
        };
        self.regs[r as usize] = Some(x);
        x
    }

    fn is_input(&self, r: Reg) -> bool {
        (r as usize) < self.p.const_base() + self.p.n_consts || self.imm[r as usize].is_some()
    }

    /// Store a computed register (value and flag) to the register file.
    fn store(&mut self, r: Reg, with_flag: bool) {
        if self.is_input(r) || self.stored[r as usize] {
            return;
        }
        let x = self.get(r);
        let a = self.vaddr(r);
        self.b.ins().store(mf(), x.v, a, 0);
        if with_flag {
            let f = match x.f {
                Some(f) => f,
                None => self.b.ins().iconst(types::I8, 0),
            };
            let fa = self.faddr(r);
            self.b.ins().store(mf(), f, fa, 0);
        }
        self.st.stores += 1;
        self.stored[r as usize] = true;
    }

    fn set(&mut self, d: Reg, v: Value, f: Option<Value>) {
        self.regs[d as usize] = Some(R { v, f });
    }

    fn or(&mut self, a: Option<Value>, b: Option<Value>) -> Option<Value> {
        match (a, b) {
            (Some(a), Some(b)) => Some(self.b.ins().bor(a, b)),
            (x, None) | (None, x) => x,
        }
    }

    /// `!v.is_finite()` = `!(|v| < inf)`.
    fn nonfinite(&mut self, v: Value) -> Value {
        let a = self.b.ins().fabs(v);
        let inf = self.fc(f64::INFINITY);
        self.b
            .ins()
            .fcmp(FloatCC::UnorderedOrGreaterThanOrEqual, a, inf)
    }

    /// `prim::cap`: `x > BIG ? BIG : x < -BIG ? -BIG : x` (NaN passes).
    fn cap(&mut self, x: Value) -> Value {
        let pb = self.fc(BIG);
        let nb = self.fc(-BIG);
        let is_p = self.b.ins().fcmp(FloatCC::GreaterThan, x, pb);
        let is_n = self.b.ins().fcmp(FloatCC::LessThan, x, nb);
        let s1 = self.b.ins().select(is_n, nb, x);
        self.b.ins().select(is_p, pb, s1)
    }

    /// `c ? 1.0 : 0.0` (prim's `b(c)`).
    fn b01(&mut self, c: Value) -> Value {
        let one = self.fc(1.0);
        let zero = self.fc(0.0);
        self.b.ins().select(c, one, zero)
    }

    fn cmp(&mut self, cc: FloatCC, a: Value, b: Value) -> Value {
        self.b.ins().fcmp(cc, a, b)
    }

    fn cmpk(&mut self, cc: FloatCC, a: Value, k: f64) -> Value {
        let kv = self.fc(k);
        self.b.ins().fcmp(cc, a, kv)
    }

    /// `fs_spec::fmin`: `a < b ? a : b`.
    fn fmin(&mut self, a: Value, b: Value) -> Value {
        let c = self.cmp(FloatCC::LessThan, a, b);
        self.b.ins().select(c, a, b)
    }

    /// `fs_spec::fmax`: `a > b ? a : b`.
    fn fmax(&mut self, a: Value, b: Value) -> Value {
        let c = self.cmp(FloatCC::GreaterThan, a, b);
        self.b.ins().select(c, a, b)
    }

    /// `prim::sgn`: 1, -1, 0 (for ±0), NaN (generated pattern) for NaN.
    fn sgn(&mut self, x: Value) -> Value {
        let gt = self.cmpk(FloatCC::GreaterThan, x, 0.0);
        let lt = self.cmpk(FloatCC::LessThan, x, 0.0);
        let eq = self.cmpk(FloatCC::Equal, x, 0.0);
        let zero = self.fc(0.0);
        let nan = self.fc(fs_spec::NAN);
        let r0 = self.b.ins().select(eq, zero, nan);
        let m1 = self.fc(-1.0);
        let r1 = self.b.ins().select(lt, m1, r0);
        let p1 = self.fc(1.0);
        self.b.ins().select(gt, p1, r1)
    }

    fn call1(&mut self, f: wrappers::F1, a: Value) -> Value {
        let fp = self.b.ins().iconst(self.ptr, f as usize as i64);
        let c = self.b.ins().call_indirect(self.sig1, fp, &[a]);
        self.st.calls += 1;
        self.b.inst_results(c)[0]
    }

    fn call2(&mut self, f: wrappers::F2, a: Value, b: Value) -> Value {
        let fp = self.b.ins().iconst(self.ptr, f as usize as i64);
        let c = self.b.ins().call_indirect(self.sig2, fp, &[a, b]);
        self.st.calls += 1;
        self.b.inst_results(c)[0]
    }

    fn call3(&mut self, f: wrappers::F3, a: Value, b: Value, c: Value) -> Value {
        let fp = self.b.ins().iconst(self.ptr, f as usize as i64);
        let c = self.b.ins().call_indirect(self.sig3, fp, &[a, b, c]);
        self.st.calls += 1;
        self.b.inst_results(c)[0]
    }

    /// Value of a plain op (no flags).
    fn value(&mut self, op: Op, x: &[Value]) -> Value {
        if x.len() == 1
            && let Some(f) = wrappers::value1(op)
        {
            return self.call1(f, x[0]);
        }
        if x.len() == 2
            && let Some(f) = wrappers::value2(op)
        {
            return self.call2(f, x[0], x[1]);
        }
        if x.len() == 3
            && let Some(f) = wrappers::value3(op)
        {
            return self.call3(f, x[0], x[1], x[2]);
        }
        self.st.inline_ops += 1;
        match op {
            Op::Neg => {
                let s = self.b.ins().fneg(x[0]);
                self.cap(s)
            }
            Op::Add => self.b.ins().fadd(x[0], x[1]),
            Op::Sub => self.b.ins().fsub(x[0], x[1]),
            Op::Mul => {
                let s = self.b.ins().fmul(x[0], x[1]);
                self.cap(s)
            }
            Op::Div => {
                // prim::div: c != 0 ? cap(a/c) : a > 0 ? BIG : a < 0 ? -BIG : a == 0 ? 0 : NaN
                let (a, c) = (x[0], x[1]);
                let q = self.b.ins().fdiv(a, c);
                let sq = self.cap(q);
                let cne = self.cmpk(FloatCC::NotEqual, c, 0.0);
                let agt = self.cmpk(FloatCC::GreaterThan, a, 0.0);
                let alt = self.cmpk(FloatCC::LessThan, a, 0.0);
                let aeq = self.cmpk(FloatCC::Equal, a, 0.0);
                let zero = self.fc(0.0);
                let nan = self.fc(fs_spec::NAN);
                let r0 = self.b.ins().select(aeq, zero, nan);
                let nb = self.fc(-BIG);
                let r1 = self.b.ins().select(alt, nb, r0);
                let pb = self.fc(BIG);
                let r2 = self.b.ins().select(agt, pb, r1);
                self.b.ins().select(cne, sq, r2)
            }
            Op::Eq => {
                let c = self.cmp(FloatCC::Equal, x[0], x[1]);
                self.b01(c)
            }
            Op::Ne => {
                let c = self.cmp(FloatCC::NotEqual, x[0], x[1]);
                self.b01(c)
            }
            Op::Lt => {
                let c = self.cmp(FloatCC::LessThan, x[0], x[1]);
                self.b01(c)
            }
            Op::Le => {
                let c = self.cmp(FloatCC::LessThanOrEqual, x[0], x[1]);
                self.b01(c)
            }
            Op::Gt => {
                let c = self.cmp(FloatCC::GreaterThan, x[0], x[1]);
                self.b01(c)
            }
            Op::Ge => {
                let c = self.cmp(FloatCC::GreaterThanOrEqual, x[0], x[1]);
                self.b01(c)
            }
            Op::Not => {
                // b(!truth(a))
                let t = self.cmpk(FloatCC::GreaterThan, x[0], 0.5);
                let zero = self.fc(0.0);
                let one = self.fc(1.0);
                self.b.ins().select(t, zero, one)
            }
            Op::And | Op::Or | Op::Xor => {
                let t0 = self.cmpk(FloatCC::GreaterThan, x[0], 0.5);
                let t1 = self.cmpk(FloatCC::GreaterThan, x[1], 0.5);
                let c = match op {
                    Op::And => self.b.ins().band(t0, t1),
                    Op::Or => self.b.ins().bor(t0, t1),
                    _ => self.b.ins().bxor(t0, t1),
                };
                self.b01(c)
            }
            Op::Abs => {
                let s = self.b.ins().fabs(x[0]);
                self.cap(s)
            }
            Op::Sqrt => {
                // a >= 0 ? sqrt(a) : a < 0 ? 0 : a
                let s = self.b.ins().sqrt(x[0]);
                let ge = self.cmpk(FloatCC::GreaterThanOrEqual, x[0], 0.0);
                let lt = self.cmpk(FloatCC::LessThan, x[0], 0.0);
                let zero = self.fc(0.0);
                let r1 = self.b.ins().select(lt, zero, x[0]);
                self.b.ins().select(ge, s, r1)
            }
            Op::Min => {
                let s = self.fmin(x[0], x[1]);
                self.cap(s)
            }
            Op::Max => {
                let s = self.fmax(x[0], x[1]);
                self.cap(s)
            }
            Op::Limit => {
                let lo = self.fmin(x[1], x[2]);
                let hi = self.fmax(x[1], x[2]);
                let m = self.fmax(x[0], lo);
                let s = self.fmin(m, hi);
                self.cap(s)
            }
            Op::Sgn => self.sgn(x[0]),
            Op::U | Op::Stp => {
                let c = self.cmpk(FloatCC::GreaterThan, x[0], 0.0);
                self.b01(c)
            }
            Op::Buf => {
                let c = self.cmpk(FloatCC::GreaterThan, x[0], 0.5);
                self.b01(c)
            }
            Op::Inv => {
                let c = self.cmpk(FloatCC::LessThanOrEqual, x[0], 0.5);
                self.b01(c)
            }
            Op::Uramp => {
                let zero = self.fc(0.0);
                let s = self.fmax(x[0], zero);
                self.cap(s)
            }
            other => unreachable!("fs-exprjit: no inline form for {other:?}"),
        }
    }

    fn ins(&mut self, k: usize, ins: &Ins) {
        match *ins {
            Ins::V { op, d, a, n } => {
                let n = n as usize;
                let ops: Vec<R> = a[..n].iter().map(|&r| self.get(r)).collect();
                if op == Op::If {
                    let c = self.cmpk(FloatCC::GreaterThan, ops[0].v, 0.5);
                    let v = self.b.ins().select(c, ops[1].v, ops[2].v);
                    let fsel = match (ops[1].f, ops[2].f) {
                        (None, None) => None,
                        (fa, fb) => {
                            let z = self.b.ins().iconst(types::I8, 0);
                            let fa = fa.unwrap_or(z);
                            let fb = fb.unwrap_or(z);
                            Some(self.b.ins().select(c, fa, fb))
                        }
                    };
                    let f = self.or(ops[0].f, fsel);
                    self.set(d, v, f);
                } else {
                    let xs: Vec<Value> = ops.iter().map(|o| o.v).collect();
                    let v = self.value(op, &xs);
                    let mut f = None;
                    for o in &ops {
                        f = self.or(f, o.f);
                    }
                    let nf = self.nonfinite(v);
                    let f = self.or(f, Some(nf));
                    self.set(d, v, f);
                }
            }
            Ins::PowInt { d, a, b } => {
                let (x, y) = (self.get(a), self.get(b));
                let v = self.call2(wrappers::pow_int, x.v, y.v);
                let f = self.or(x.f, y.f);
                let nf = self.nonfinite(v);
                let f = self.or(f, Some(nf));
                self.set(d, v, f);
            }
            Ins::Table { d, at, len, .. } | Ins::Slope { d, at, len, .. } => {
                // operands to memory, the VM's per-slot code, result from memory
                let regs = self.p.args()[at as usize..(at + len) as usize].to_vec();
                for &r in &regs {
                    self.store(r, true);
                }
                let kv = self.b.ins().iconst(types::I32, k as i64);
                self.b
                    .ins()
                    .call_indirect(self.sig_tab, self.helper, &[self.hctx, kv, self.slot]);
                self.st.calls += 1;
                let a = self.vaddr(d);
                let v = self.b.ins().load(types::F64, mf(), a, 0);
                let f = if matches!(ins, Ins::Table { .. }) {
                    let fa = self.faddr(d);
                    Some(self.b.ins().load(types::I8, mf(), fa, 0))
                } else {
                    None
                };
                self.set(d, v, f);
                // the helper wrote both: the register file holds this result
                self.stored[d as usize] = true;
            }
            Ins::H1 { op, d, a } => {
                let x = self.get(a).v;
                let v = match op {
                    H1::Neg => self.b.ins().fneg(x),
                    H1::Abs => self.b.ins().fabs(x),
                    H1::Sqrt => self.b.ins().sqrt(x),
                    H1::Sgn => self.sgn(x),
                    _ => {
                        let f = wrappers::helper1(op).expect("fs-libm helper");
                        self.call1(f, x)
                    }
                };
                self.set(d, v, None);
            }
            Ins::H2 { op, d, a, b } => {
                let (x, y) = (self.get(a).v, self.get(b).v);
                let v = match op {
                    H2::Add => self.b.ins().fadd(x, y),
                    H2::Sub => self.b.ins().fsub(x, y),
                    H2::Mul => self.b.ins().fmul(x, y),
                    H2::Div => self.b.ins().fdiv(x, y),
                    H2::Pow => self.call2(wrappers::h_pow, x, y),
                    H2::Gt => {
                        let c = self.cmp(FloatCC::GreaterThan, x, y);
                        self.b01(c)
                    }
                    H2::Lt => {
                        let c = self.cmp(FloatCC::LessThan, x, y);
                        self.b01(c)
                    }
                    H2::Eq => {
                        let c = self.cmp(FloatCC::Equal, x, y);
                        self.b01(c)
                    }
                };
                self.set(d, v, None);
            }
            Ins::Sel { d, c, a, b } => {
                let (xc, xa, xb) = (self.get(c).v, self.get(a).v, self.get(b).v);
                let t = self.cmpk(FloatCC::NotEqual, xc, 0.0);
                let v = self.b.ins().select(t, xa, xb);
                self.set(d, v, None);
            }
        }
    }
}

/// Build the function `extern "C" fn(*const Ctx)` for `p` into `func`.
pub(crate) fn build(
    func: &mut Function,
    fctx: &mut FunctionBuilderContext,
    p: &Program,
    ptr: Type,
    cc: CallConv,
) -> EmitStats {
    func.signature.params.push(AbiParam::new(ptr));
    let mut b = FunctionBuilder::new(func, fctx);
    let mut s1 = Signature::new(cc);
    s1.params.push(AbiParam::new(types::F64));
    s1.returns.push(AbiParam::new(types::F64));
    let mut s2 = Signature::new(cc);
    s2.params.push(AbiParam::new(types::F64));
    s2.params.push(AbiParam::new(types::F64));
    s2.returns.push(AbiParam::new(types::F64));
    let mut s3 = Signature::new(cc);
    for _ in 0..3 {
        s3.params.push(AbiParam::new(types::F64));
    }
    s3.returns.push(AbiParam::new(types::F64));
    let mut st = Signature::new(cc);
    st.params.push(AbiParam::new(ptr));
    st.params.push(AbiParam::new(types::I32));
    st.params.push(AbiParam::new(types::I64));
    let sig1 = b.import_signature(s1);
    let sig2 = b.import_signature(s2);
    let sig3 = b.import_signature(s3);
    let sig_tab = b.import_signature(st);

    let entry = b.create_block();
    b.append_block_params_for_function_params(entry);
    b.switch_to_block(entry);
    let ctx = b.block_params(entry)[0];
    let ro = mf().with_readonly();
    let val = b.ins().load(ptr, ro, ctx, OFF_VAL);
    let flag = b.ins().load(ptr, ro, ctx, OFF_FLAG);
    let vstride = b.ins().load(types::I64, ro, ctx, OFF_VSTRIDE);
    let fstride = b.ins().load(types::I64, ro, ctx, OFF_FSTRIDE);
    let n = b.ins().load(types::I64, ro, ctx, OFF_N);
    let hctx = b.ins().load(ptr, ro, ctx, OFF_HCTX);
    let helper = b.ins().load(ptr, ro, ctx, OFF_HELPER);
    // registers accessed in memory: inputs read, table operands and results, outputs
    let nin = p.const_base() + p.n_consts;
    let mut mem = vec![false; p.n_regs()];
    for ins in p.code() {
        for r in ins.operands(p.args()) {
            if (r as usize) < nin {
                mem[r as usize] = true;
            }
        }
        if let Ins::Table { at, len, d, .. } | Ins::Slope { at, len, d, .. } = *ins {
            for &r in &p.args()[at as usize..(at + len) as usize] {
                mem[r as usize] = true;
            }
            mem[d as usize] = true;
        }
    }
    for r in p.output_regs() {
        mem[r as usize] = true;
    }
    let mut vbase = vec![None; p.n_regs()];
    let mut fbase = vec![None; p.n_regs()];
    for (r, _) in mem.iter().enumerate().filter(|x| *x.1) {
        let o = b.ins().imul_imm(vstride, r as i64);
        vbase[r] = Some(b.ins().iadd(val, o));
        let o = b.ins().imul_imm(fstride, r as i64);
        fbase[r] = Some(b.ins().iadd(flag, o));
    }
    let slot_var = b.declare_var(types::I64);
    let z = b.ins().iconst(types::I64, 0);
    b.def_var(slot_var, z);
    let header = b.create_block();
    let body = b.create_block();
    let exit = b.create_block();
    b.ins().jump(header, &[]);

    b.switch_to_block(header);
    let slot = b.use_var(slot_var);
    let done = b.ins().icmp(IntCC::UnsignedGreaterThanOrEqual, slot, n);
    b.ins().brif(done, exit, &[], body, &[]);

    b.switch_to_block(body);
    let slot = b.use_var(slot_var);
    let off8 = b.ins().ishl_imm(slot, 3);
    let mut imm = vec![None; p.n_regs()];
    for &(r, v) in p.immediates() {
        imm[r as usize] = Some(v);
    }
    let mut em = Em {
        b: &mut b,
        p,
        ptr,
        off8,
        off1: slot,
        vbase,
        fbase,
        hctx,
        helper,
        slot,
        regs: vec![None; p.n_regs()],
        stored: vec![false; p.n_regs()],
        imm,
        sig1,
        sig2,
        sig3,
        sig_tab,
        st: EmitStats::default(),
    };
    for (k, ins) in p.code().iter().enumerate() {
        em.ins(k, ins);
    }
    // outputs: root values with flags, root tangents and decision operands without
    for &r in p.root_values() {
        em.store(r, true);
    }
    for r in p.output_regs() {
        em.store(r, false);
    }
    let stats = em.st;
    let next = b.ins().iadd_imm(slot, 1);
    b.def_var(slot_var, next);
    b.ins().jump(header, &[]);

    b.switch_to_block(exit);
    b.ins().return_(&[]);
    b.seal_all_blocks();
    b.finalize();
    stats
}

/// Ops the generated code handles: every value op `prim::eval` implements (`uplim`/`dnlim`
/// through their `prim` wrapper); the stateful ops never reach a program, a table op is a
/// `Table` instruction (a compile error is the VM for good).
pub(crate) fn supported(p: &Program) -> Result<(), String> {
    for ins in p.code() {
        if let Ins::V { op, n, .. } = *ins {
            let ok = match op {
                Op::Table | Op::Ddt | Op::Sdt | Op::Delay | Op::Hold => false,
                _ => prim::arity(op) == Some(n as usize),
            };
            if !ok {
                return Err(format!("op {op:?} with {n} operands"));
            }
        }
    }
    Ok(())
}

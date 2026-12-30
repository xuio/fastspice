//! T2 on WebAssembly: one [`Program`] as a function of a small WebAssembly module, compiled by
//! the host through the compile file of `fs_jit::wasm` (host interface, limits, thread rule and
//! what makes a table slot safe to call: see there).
//!
//! **What the function does.** It is the VM's flag-free pass of one slot
//! (`fs_expr::Vm::run_lanes_with`): values and tangents as straight-line code over the register
//! file, output registers stored, result 1 if no value left the plain range, else 0; the VM then
//! evaluates the slot again, with the saturation rules and error flags. So the code holds only the
//! common case, and everything unusual has exactly the interpreter's bits because the
//! interpreter computes it.
//!
//! **Why the check is enough.** `prim`'s run-time rules differ from the plain IEEE operation only
//! if the plain result `r` has `|r| > BIG`, is infinite or NaN (`*`, `/` incl. a zero divisor,
//! `-x`, `abs`, `min`, `max`, `limit`, `uramp`), and a flag is raised only by a non-finite value.
//! The function adds up `|r|` of the value ops; the sum of non-negative terms, rounded to
//! nearest, is never below one of them, and an infinity or NaN stays. `sum <= BIG` at the end
//! proves every term in range. A term is left out only where another one covers it:
//! - the operands are in range already and the op cannot leave it (`-x`, `abs`, `min`, ...);
//! - a non-finite result of `+`/`-` is an operand of `+`, `-`, `*` or a dividend: that result is
//!   non-finite as well (`inf + x`, `inf * x`, `inf / x` are infinite or NaN) and covered itself;
//! - a function that can only give NaN or a value in range, with the result an operand of `+`,
//!   `-`, `*`, `/`: NaN goes through.
//!
//! Tangent helpers are plain IEEE operations in every tier and need no check.
//!
//! **Calls.** What needs fs-libm (or rounding) is a `call_indirect` of the `prim` wrapper
//! (`wrappers.rs`) through its slot of the engine's own function table: the module imports that
//! table (`e.t`) next to the memory. The slot numbers are the engine's function pointers. Tables
//! (`table()`, its slope) are not generated: such a program stays on the VM.
//!
//! **Addresses.** The column stride (the VM's capacity) is a constant of the code
//! ([`crate::Options::cap`]); register `r` is at `val + 8 * r * cap`, `val` = address of the slot
//! in column 0, with `r < n_regs` (SSA-validated program); [`Code::run`] checks the length.

use fs_expr::prim::{BIG, H1, H2};
use fs_expr::t1::{Ins, Reg};
use fs_expr::{Program, prim};
use fs_ir::Op;
use fs_jit::wasm::{import_memory, name, section, sleb, uleb};

use crate::{JitError, wrappers};

/// Type of the generated function: address of the slot's first register, probe flag, two unused
/// parameters that make the type one no function of the engine has. (`f32`: the engine has none.)
type EntryFn = unsafe extern "C" fn(*mut f64, f32, u64, f32) -> i32;

/// Modules of the run's limit (`fs_jit::wasm`) that expressions may take; the rest is for the LU.
const SHARE: u32 = 48;
/// Largest program (instructions, registers).
const MAX_INS: usize = 4000;
const MAX_REGS: usize = 8000;

const P_VAL: u32 = 0;
const P_PROBE: u32 = 1;
/// Locals: the sum of the checked values, a scratch, one `f64` and one `i32` per register.
const L_SUM: u32 = 4;
const L_TMP: u32 = 5;
const L_REG: u32 = 6;

const F64_ABS: u8 = 0x99;
const F64_NEG: u8 = 0x9a;
const F64_SQRT: u8 = 0x9f;
const F64_ADD: u8 = 0xa0;
const F64_SUB: u8 = 0xa1;
const F64_MUL: u8 = 0xa2;
const F64_DIV: u8 = 0xa3;
const F64_EQ: u8 = 0x61;
const F64_NE: u8 = 0x62;
const F64_LT: u8 = 0x63;
const F64_GT: u8 = 0x64;
const F64_LE: u8 = 0x65;
const F64_GE: u8 = 0x66;
const SELECT: u8 = 0x1b;

/// What is known of a value when the final check holds.
#[derive(Clone, Copy, PartialEq)]
enum Known {
    /// Nothing (inputs, `if` over such values, sums of up to the largest double).
    Nothing,
    /// `|v| <= BIG`, not NaN.
    InRange,
}

/// Where a register's value is.
#[derive(Clone, Copy, PartialEq)]
enum Loc {
    /// Not touched yet: an input in the register file.
    Mem,
    Imm(f64),
    /// `f64` local.
    F,
    /// `i32` local, 0 or 1 (a comparison); its number is written only where it is needed.
    B,
    /// Both.
    BF,
}

/// How a value op may leave the range.
#[derive(Clone, Copy, PartialEq)]
enum Leaves {
    /// Any value: must be checked itself.
    Any,
    /// Sums: the value is right unless non-finite.
    NonFinite,
    /// NaN or in range.
    NanOnly,
    /// Never, given its operands are what is known of them.
    Never(Known),
}

struct Em<'a> {
    o: Vec<u8>,
    p: &'a Program,
    cap: usize,
    loc: Vec<Loc>,
    known: Vec<Known>,
    /// Per register: a non-finite / a NaN value makes the result of a checked op non-finite.
    cov_inf: Vec<bool>,
    cov_nan: Vec<bool>,
    checks: usize,
    calls: usize,
}

impl Em<'_> {
    fn b(&mut self, b: &[u8]) {
        self.o.extend_from_slice(b);
    }
    fn local(&mut self, op: u8, l: u32) {
        self.o.push(op);
        uleb(&mut self.o, l);
    }
    fn freg(r: Reg) -> u32 {
        L_REG + r
    }
    fn breg(&self, r: Reg) -> u32 {
        L_REG + self.p.n_regs() as u32 + r
    }
    fn addr(&mut self, op: u8, r: Reg) {
        self.b(&[op, 3]); // align = 8
        // `compile` keeps n_regs * cap * 8 below 2 GiB
        uleb(&mut self.o, (r as usize * self.cap * 8) as u32);
    }
    fn fconst(&mut self, x: f64) {
        self.o.push(0x44);
        self.b(&x.to_bits().to_le_bytes());
    }

    /// Push register `r` as a number.
    fn get(&mut self, r: Reg) {
        match self.loc[r as usize] {
            Loc::Imm(x) => self.fconst(x),
            Loc::F | Loc::BF => self.local(0x20, Self::freg(r)),
            Loc::Mem => {
                self.local(0x20, P_VAL);
                self.addr(0x2b, r); // f64.load
                self.local(0x22, Self::freg(r));
                self.loc[r as usize] = Loc::F;
            }
            Loc::B => {
                self.local(0x20, self.breg(r));
                self.b(&[0xb8]); // f64.convert_i32_u: 0.0 or 1.0
                self.local(0x22, Self::freg(r));
                self.loc[r as usize] = Loc::BF;
            }
        }
    }

    /// Push `r > 0.5` (`prim::truth`).
    fn truth(&mut self, r: Reg) {
        if matches!(self.loc[r as usize], Loc::B | Loc::BF) {
            self.local(0x20, self.breg(r));
        } else {
            self.get(r);
            self.fconst(0.5);
            self.b(&[F64_GT]);
        }
    }

    fn set(&mut self, d: Reg, k: Known) {
        self.local(0x21, Self::freg(d));
        self.loc[d as usize] = Loc::F;
        self.known[d as usize] = k;
    }
    fn set_bool(&mut self, d: Reg) {
        let l = self.breg(d);
        self.local(0x21, l);
        self.loc[d as usize] = Loc::B;
        self.known[d as usize] = Known::InRange;
    }

    fn call(&mut self, slot: usize, args: usize) {
        self.b(&[0x41]);
        sleb(&mut self.o, slot as i32);
        self.b(&[0x11, args as u8, 0]); // call_indirect, type `args` = (f64 x args) -> f64
        self.calls += 1;
    }

    /// `a < b ? a : b` (`fs_spec::fmin`; `>`: `fmax`) of a register and the scratch or another
    /// register, both given as locals.
    fn pick(&mut self, a: u32, b: u32, cmp: u8) {
        self.local(0x20, a);
        self.local(0x20, b);
        self.local(0x20, a);
        self.local(0x20, b);
        self.b(&[cmp, SELECT]);
    }

    /// `r` in its `f64` local.
    fn in_local(&mut self, r: Reg) -> u32 {
        match self.loc[r as usize] {
            Loc::F | Loc::BF => {}
            Loc::Imm(x) => {
                self.fconst(x);
                self.local(0x21, Self::freg(r));
                self.loc[r as usize] = Loc::F;
            }
            _ => {
                self.get(r);
                self.b(&[0x1a]); // drop
            }
        }
        Self::freg(r)
    }

    /// `prim::sgn` of a local.
    fn sgn(&mut self, x: u32) {
        self.fconst(1.0);
        self.fconst(-1.0);
        self.fconst(0.0);
        self.fconst(fs_spec::NAN);
        for cmp in [F64_EQ, F64_LT, F64_GT] {
            self.local(0x20, x);
            self.fconst(0.0);
            self.b(&[cmp, SELECT]);
        }
    }

    /// Finish the value op with its result on the stack.
    fn put(&mut self, d: Reg, l: Leaves) {
        let r = d as usize;
        let known = match l {
            Leaves::Never(k) => k,
            Leaves::NonFinite if self.cov_inf[r] => Known::Nothing,
            Leaves::NanOnly if self.cov_nan[r] => Known::InRange,
            _ => {
                self.set(d, Known::InRange);
                self.local(0x20, Self::freg(d));
                self.b(&[F64_ABS]);
                self.local(0x20, L_SUM);
                self.b(&[F64_ADD]);
                self.local(0x21, L_SUM);
                self.checks += 1;
                return;
            }
        };
        self.set(d, known);
    }

    fn value(&mut self, op: Op, d: Reg, a: &[Reg]) {
        let all = a.iter().all(|&r| self.known[r as usize] == Known::InRange);
        // an op that picks or flips operands in range stays there
        let keeps = if all {
            Leaves::Never(Known::InRange)
        } else {
            Leaves::Any
        };
        let wrap = match a.len() {
            1 => wrappers::value1(op).map(|f| f as usize),
            2 => wrappers::value2(op).map(|f| f as usize),
            _ => wrappers::value3(op).map(|f| f as usize),
        };
        if let Some(f) = wrap {
            for &r in a {
                self.get(r);
            }
            self.call(f, a.len());
            return self.put(d, call_leaves(op));
        }
        match op {
            Op::Add | Op::Sub | Op::Mul | Op::Div => {
                self.get(a[0]);
                self.get(a[1]);
                let (o, l) = match op {
                    Op::Add => (F64_ADD, Leaves::NonFinite),
                    Op::Sub => (F64_SUB, Leaves::NonFinite),
                    Op::Mul => (F64_MUL, Leaves::Any),
                    _ => (F64_DIV, Leaves::Any),
                };
                self.b(&[o]);
                self.put(d, l);
            }
            Op::Neg | Op::Abs => {
                self.get(a[0]);
                self.b(&[if op == Op::Neg { F64_NEG } else { F64_ABS }]);
                self.put(d, keeps);
            }
            Op::Sqrt => {
                // a < 0 ? 0 : sqrt(a); NaN and -0 go through sqrt
                self.fconst(0.0);
                self.get(a[0]);
                self.b(&[F64_SQRT]);
                self.get(a[0]);
                self.fconst(0.0);
                self.b(&[F64_LT, SELECT]);
                self.put(d, keeps);
            }
            Op::Min | Op::Max => {
                let (x, y) = (self.in_local(a[0]), self.in_local(a[1]));
                self.pick(x, y, if op == Op::Min { F64_LT } else { F64_GT });
                self.put(d, keeps);
            }
            Op::Limit => {
                // fmin(fmax(x, fmin(l, u)), fmax(l, u))
                let (x, l, u) = (
                    self.in_local(a[0]),
                    self.in_local(a[1]),
                    self.in_local(a[2]),
                );
                let out = Self::freg(d);
                self.pick(l, u, F64_LT);
                self.local(0x21, L_TMP);
                self.pick(x, L_TMP, F64_GT);
                self.local(0x21, out);
                self.pick(l, u, F64_GT);
                self.local(0x21, L_TMP);
                self.pick(out, L_TMP, F64_LT);
                self.put(d, keeps);
            }
            Op::Uramp => {
                // fmax(x, 0.0)
                self.get(a[0]);
                self.fconst(0.0);
                self.get(a[0]);
                self.fconst(0.0);
                self.b(&[F64_GT, SELECT]);
                self.put(d, keeps);
            }
            Op::Sgn => {
                let x = self.in_local(a[0]);
                self.sgn(x);
                self.put(d, keeps);
            }
            Op::Eq | Op::Ne | Op::Lt | Op::Le | Op::Gt | Op::Ge => {
                self.get(a[0]);
                self.get(a[1]);
                self.b(&[match op {
                    Op::Eq => F64_EQ,
                    Op::Ne => F64_NE,
                    Op::Lt => F64_LT,
                    Op::Le => F64_LE,
                    Op::Gt => F64_GT,
                    _ => F64_GE,
                }]);
                self.set_bool(d);
            }
            Op::Not | Op::Buf => {
                self.truth(a[0]);
                if op == Op::Not {
                    self.b(&[0x45]); // i32.eqz
                }
                self.set_bool(d);
            }
            Op::And | Op::Or | Op::Xor => {
                self.truth(a[0]);
                self.truth(a[1]);
                self.b(&[match op {
                    Op::And => 0x71,
                    Op::Or => 0x72,
                    _ => 0x73,
                }]);
                self.set_bool(d);
            }
            Op::U | Op::Stp => {
                self.get(a[0]);
                self.fconst(0.0);
                self.b(&[F64_GT]);
                self.set_bool(d);
            }
            Op::Inv => {
                self.get(a[0]);
                self.fconst(0.5);
                self.b(&[F64_LE]);
                self.set_bool(d);
            }
            Op::If => {
                self.get(a[1]);
                self.get(a[2]);
                self.truth(a[0]);
                self.b(&[SELECT]);
                let arms = a[1..]
                    .iter()
                    .all(|&r| self.known[r as usize] == Known::InRange);
                self.put(
                    d,
                    Leaves::Never(if arms { Known::InRange } else { Known::Nothing }),
                );
            }
            other => unreachable!("fs-exprjit: no inline form for {other:?}"),
        }
    }

    fn ins(&mut self, ins: &Ins) {
        match *ins {
            Ins::V { op, d, a, n } => self.value(op, d, &a[..n as usize]),
            Ins::PowInt { d, a, b } => {
                self.get(a);
                self.get(b);
                self.call(wrappers::pow_int as *const () as usize, 2);
                self.put(d, Leaves::NanOnly);
            }
            Ins::Table { .. } | Ins::Slope { .. } => unreachable!("rejected by `supported`"),
            Ins::H1 { op, d, a } => {
                match op {
                    H1::Sgn => {
                        let x = self.in_local(a);
                        self.sgn(x);
                    }
                    H1::Neg | H1::Abs | H1::Sqrt => {
                        self.get(a);
                        self.b(&[match op {
                            H1::Neg => F64_NEG,
                            H1::Abs => F64_ABS,
                            _ => F64_SQRT,
                        }]);
                    }
                    _ => {
                        self.get(a);
                        let f = wrappers::helper1(op).expect("fs-libm helper");
                        self.call(f as usize, 1);
                    }
                }
                self.set(d, Known::Nothing);
            }
            Ins::H2 { op, d, a, b } => {
                self.get(a);
                self.get(b);
                let o = match op {
                    H2::Add => F64_ADD,
                    H2::Sub => F64_SUB,
                    H2::Mul => F64_MUL,
                    H2::Div => F64_DIV,
                    H2::Pow => {
                        self.call(wrappers::h_pow as *const () as usize, 2);
                        return self.set(d, Known::Nothing);
                    }
                    H2::Gt | H2::Lt | H2::Eq => {
                        self.b(&[match op {
                            H2::Gt => F64_GT,
                            H2::Lt => F64_LT,
                            _ => F64_EQ,
                        }]);
                        return self.set_bool(d);
                    }
                };
                self.b(&[o]);
                self.set(d, Known::Nothing);
            }
            Ins::Sel { d, c, a, b } => {
                self.get(a);
                self.get(b);
                if matches!(self.loc[c as usize], Loc::B | Loc::BF) {
                    let l = self.breg(c);
                    self.local(0x20, l);
                } else {
                    self.get(c);
                    self.fconst(0.0);
                    self.b(&[F64_NE]);
                }
                self.b(&[SELECT]);
                self.set(d, Known::Nothing);
            }
        }
    }
}

/// How the result of a `prim` wrapper may leave the range: the ops whose saturated result is in
/// range for every operand that is not NaN are listed, the others are checked.
fn call_leaves(op: Op) -> Leaves {
    match op {
        Op::Exp
        | Op::Ln
        | Op::Log10
        | Op::Sin
        | Op::Cos
        | Op::Tan
        | Op::Atan
        | Op::Sinh
        | Op::Cosh
        | Op::Tanh
        | Op::Pow
        | Op::Pwr
        | Op::Pwrs => Leaves::NanOnly,
        _ => Leaves::Any,
    }
}

/// Programs the generator takes: no tables, bounded size, operand counts as `prim` defines them.
pub(crate) fn supported(p: &Program, cap: usize) -> Result<(), String> {
    if p.len() > MAX_INS || p.n_regs() > MAX_REGS {
        return Err("program too large".into());
    }
    if cap == 0
        || p.n_regs()
            .checked_mul(cap * 8)
            .is_none_or(|b| b >= i32::MAX as usize)
    {
        return Err("no column stride, or register file too large".into());
    }
    for ins in p.code() {
        match *ins {
            Ins::Table { .. } | Ins::Slope { .. } => return Err("table".into()),
            Ins::V { op, n, .. } => {
                let ok = !matches!(op, Op::Table | Op::Ddt | Op::Sdt | Op::Delay | Op::Hold)
                    && prim::arity(op) == Some(n as usize);
                if !ok {
                    return Err(format!("op {op:?} with {n} operands"));
                }
            }
            _ => {}
        }
        // every address and local below comes from these (SSA order is `Program::compile`'s)
        let d = ins.dst();
        if d as usize >= p.n_regs() || ins.operands(p.args()).iter().any(|&r| r >= d) {
            return Err("register out of order".into());
        }
    }
    if p.output_regs().iter().any(|&r| r as usize >= p.n_regs()) {
        return Err("output register".into());
    }
    Ok(())
}

/// The module of `p` for column stride `cap`; export `f0` answers `tag` to a probe call.
/// Returns (module, checked values, calls).
pub(crate) fn emit(p: &Program, cap: usize, tag: i32) -> (Vec<u8>, usize, usize) {
    let nr = p.n_regs();
    let nin = p.const_base() + p.n_consts;
    let mut em = Em {
        o: Vec::with_capacity(24 * p.len() + 128),
        p,
        cap,
        loc: vec![Loc::Mem; nr],
        known: vec![Known::Nothing; nr],
        cov_inf: vec![false; nr],
        cov_nan: vec![false; nr],
        checks: 0,
        calls: 0,
    };
    for &(r, v) in p.immediates() {
        em.loc[r as usize] = Loc::Imm(v);
        if v.abs() <= BIG {
            em.known[r as usize] = Known::InRange;
        }
    }
    for ins in p.code() {
        if let Ins::V { op, a, .. } = *ins {
            let (x, y) = (a[0] as usize, a[1] as usize);
            match op {
                Op::Add | Op::Sub | Op::Mul => {
                    for r in [x, y] {
                        em.cov_inf[r] = true;
                        em.cov_nan[r] = true;
                    }
                }
                Op::Div => {
                    em.cov_inf[x] = true;
                    em.cov_nan[x] = true;
                    em.cov_nan[y] = true;
                }
                _ => {}
            }
        }
    }
    // locals: sum, scratch, one f64 and one i32 per register
    em.b(&[2]);
    uleb(&mut em.o, 2 + nr as u32);
    em.b(&[0x7c]);
    uleb(&mut em.o, nr as u32);
    em.b(&[0x7f]);
    // probe: f32.const 0, f32.ne, if, i32.const tag, return, end
    em.local(0x20, P_PROBE);
    em.b(&[0x43, 0, 0, 0, 0, 0x5c, 0x04, 0x40, 0x41]);
    sleb(&mut em.o, tag);
    em.b(&[0x0f, 0x0b]);
    for ins in p.code() {
        em.ins(ins);
    }
    for r in p.output_regs() {
        if (r as usize) >= nin && !matches!(em.loc[r as usize], Loc::Imm(_) | Loc::Mem) {
            // the number first: it may still have to be made from a comparison
            em.in_local(r);
            em.local(0x20, P_VAL);
            em.local(0x20, Em::freg(r));
            em.addr(0x39, r); // f64.store
        }
    }
    em.local(0x20, L_SUM);
    em.fconst(BIG);
    em.b(&[F64_LE, 0x0b]);

    let mut m = vec![0, 0x61, 0x73, 0x6d, 1, 0, 0, 0];
    // type 0: EntryFn; type n: (f64 x n) -> f64
    let mut t = vec![4, 0x60, 4, 0x7f, 0x7d, 0x7e, 0x7d, 1, 0x7f];
    for n in 1..=3u8 {
        t.extend([0x60, n]);
        t.extend(vec![0x7c; n as usize]);
        t.extend([1, 0x7c]);
    }
    section(&mut m, 1, &t);
    let mut imp = vec![2];
    import_memory(&mut imp);
    name(&mut imp, "e");
    name(&mut imp, "t");
    imp.extend([1, 0x70, 0, 0]); // table of funcref, at least 0
    section(&mut m, 2, &imp);
    section(&mut m, 3, &[1, 0]);
    let mut ex = vec![1];
    name(&mut ex, "f0");
    ex.extend([0, 0]);
    section(&mut m, 7, &ex);
    let mut code = vec![1];
    uleb(&mut code, em.o.len() as u32);
    code.extend_from_slice(&em.o);
    section(&mut m, 10, &code);
    (m, em.checks, em.calls)
}

/// An installed function.
pub(crate) struct Code {
    thread: u32,
    f: EntryFn,
    n_regs: usize,
    cap: usize,
}

impl Code {
    pub fn can_install() -> bool {
        fs_jit::wasm::can_install(SHARE)
    }

    pub fn install(module: &[u8], tag: i32, n_regs: usize, cap: usize) -> Result<Code, JitError> {
        let un = |m: &str| JitError::Unsupported(m.into());
        if !Self::can_install() {
            return Err(un("no run-time compiler in this WebAssembly host"));
        }
        let slot = fs_jit::wasm::install_module(module).map_err(|e| un(&e.to_string()))?;
        // SAFETY: on wasm32 a function pointer is an index of the function table, any non-zero
        // value (`install_module` answers no other) is a valid `fn` representation, and the call
        // checks the entry: an empty one or one of another type traps.
        let f = unsafe { std::mem::transmute::<usize, EntryFn>(slot) };
        // SAFETY: with a probe flag other than 0 the function returns its tag and touches no
        // memory; no engine function has this type, so nothing else can run.
        if unsafe { f(std::ptr::null_mut(), 1.0, 0, 0.0) } != tag {
            fs_jit::wasm::refuse();
            return Err(un("the host's function is not the module's"));
        }
        Ok(Code {
            thread: fs_jit::wasm::thread(),
            f,
            n_regs,
            cap,
        })
    }

    /// The table slot belongs to this thread and the code to this column stride.
    #[inline]
    pub fn usable(&self, cap: usize) -> bool {
        self.cap == cap && self.thread == fs_jit::wasm::thread()
    }

    /// One slot of the register file `val` (only after [`Code::usable`]).
    #[inline]
    pub fn run(&self, val: &mut [f64], slot: usize) -> bool {
        assert!(slot < self.cap && val.len() == self.n_regs * self.cap);
        // SAFETY: the code addresses `val[r * cap + slot]` with `r < n_regs` (`supported`),
        // inside `val` by the assertion, which is borrowed mutably for the call; the wrappers it
        // calls touch no memory of the VM. The slot is this thread's (`usable`) and answered as
        // this module's function when it was installed.
        let ok = unsafe { (self.f)(val.as_mut_ptr().add(slot), 0.0, 0, 0.0) != 0 };
        #[cfg(test)]
        RAN.with(|n| n.set((n.get().0 + 1, n.get().1 + ok as usize)));
        ok
    }
}

#[cfg(test)]
thread_local! {
    static RAN: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
}

/// Tests: (slots run, slots accepted) on this thread.
#[cfg(test)]
pub(crate) fn ran() -> (usize, usize) {
    RAN.get()
}

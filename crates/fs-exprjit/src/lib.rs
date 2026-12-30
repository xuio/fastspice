//! T2 tier for expression programs: Cranelift code for one
//! [`fs_expr::Program`] (one expression shape), bitwise equal to the T1 VM and T0.
//!
//! [`ExprJit::compile`] builds one function that loops over the active slots and runs the
//! program as straight-line code per slot (see `emit.rs` for the op-by-op semantics).
//! [`ExprJit::run_lanes`] is a drop-in for [`fs_expr::Vm::run_lanes`]: it reads the inputs from
//! and writes the outputs (root values and flags, root tangents, decision operands) to the
//! VM's register file, so a caller may switch VM <-> T2 at any evaluation boundary.
//!
//! Background compilation and the code cache keyed by the full program
//! ([`fs_expr::Program::key`], bitwise; owned by its user, fs-core lends one per `Sim` or job)
//! are in [`cache`]; the compile cost model in [`cost`], the default tiered attach policy in
//! [`policy`] (synchronous compile of one or many programs: [`batch`]).
//!
//! # Invariants
//!
//! | invariant | where enforced |
//! |---|---|
//! | every op computes `prim`'s bits: inline ops one Cranelift instruction per Rust operation in the written operand order, every `prim` branch a select; fs-libm and rounding ops through `extern "C"` wrappers of `prim`; tables through the VM's per-slot code | `emit.rs`; `tests::t2_equals_vm_random` (T0 vs VM vs T2 on random programs over the full op set incl. domain edges, NaN/inf, flags, decisions) |
//! | no implicit FMA, no reassociation, no NaN canonicalization | `emit.rs` emits `fmul`/`fadd` only; `enable_nan_canonicalization=false`; `tests::no_fused_ops` counts fused instructions in the emitted code (0) |
//! | memory safety: the code addresses `val[r*cap + slot]`/`flag[r*cap + slot]` with `r < n_regs` (SSA-validated program) and `slot < n <= cap` | `ExprJit::run_lanes` asserts the VM's register count, capacity and constant table; `fs_expr::Program::compile` validates SSA order |
//! | code runs only for the program it was compiled from | cache hit = equal `Program::key` (bitwise, not the hash); `run_lanes` asserts the key hash |
//! | a compile failure or panic never affects results | `cache`: errors and panics become `Err`, the caller stays on the VM |
#![allow(unsafe_code)]
// Generated-code entry points; every unsafe block has a SAFETY comment.
// WebAssembly (D34): no executable memory, so no cranelift-jit there; `wasm.rs` emits a module
// that the host compiles (same as fs-jit). Without such a host every compile returns
// `JitError::Unsupported` and the caller stays on the VM.
#![cfg_attr(target_family = "wasm", allow(dead_code, unused_imports))]

use std::sync::Arc;
use std::time::Instant;

use cranelift_codegen::settings::{self, Configurable};
#[cfg(not(target_family = "wasm"))]
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{Linkage, Module, default_libcall_names};
use fs_expr::t1::{TableScratch, exec_table_slot};
use fs_expr::{Consts, Program, Vm};

pub mod batch;
pub mod cache;
pub mod cost;
mod emit;
pub mod policy;
#[cfg(target_family = "wasm")]
mod wasm;
mod wrappers;

pub use cache::{Cache, Pending};

use emit::Ctx;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JitError {
    /// The host ISA is not supported by Cranelift (or the JIT cannot map executable memory).
    Unsupported(String),
    /// Cranelift rejected the generated IR (a bug; the caller stays on the VM).
    Codegen(String),
    /// The program contains an op the generator does not handle (stays on the VM).
    Program(String),
}

impl std::fmt::Display for JitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for JitError {}

/// Compile options (none changes a result bit).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Options {
    /// Cranelift `opt_level=speed` (else `none`).
    pub speed: bool,
    /// Cranelift IR verifier.
    pub verifier: bool,
    /// Keep the disassembly (`ExprJit::disasm`).
    pub disasm: bool,
    /// WebAssembly: the column stride ([`Vm::capacity`]) the code is made for; a VM of another
    /// capacity is not run by it. Native code takes the stride at run time: 0.
    pub cap: usize,
}

impl Options {
    /// These options for a VM of capacity `cap` (unchanged where the code does not depend on it).
    pub fn for_cap(self, cap: usize) -> Options {
        if cfg!(target_family = "wasm") {
            Options { cap, ..self }
        } else {
            self
        }
    }
}

impl Default for Options {
    fn default() -> Self {
        Options {
            speed: false,
            verifier: true,
            disasm: false,
            cap: 0,
        }
    }
}

/// Compile report.
#[derive(Clone, Debug, Default)]
pub struct Report {
    pub instructions: usize,
    pub inline_ops: usize,
    pub calls: usize,
    pub stores: usize,
    pub code_bytes: usize,
    pub compile_ns: u64,
    /// Fused multiply-add instructions in the emitted code (`disasm` only).
    pub fused_in_code: Option<usize>,
}

#[cfg(not(target_family = "wasm"))]
type EntryFn = unsafe extern "C" fn(*const Ctx);

/// Owner of the executable memory.
#[cfg(not(target_family = "wasm"))]
struct Code {
    module: Option<JITModule>,
}

// SAFETY: after `finalize_definitions` the module is only used to free its memory in `drop`
// (exclusive access); the code is immutable and keeps no state between calls.
#[cfg(not(target_family = "wasm"))]
unsafe impl Send for Code {}
// SAFETY: as above; shared access never touches the module.
#[cfg(not(target_family = "wasm"))]
unsafe impl Sync for Code {}

#[cfg(not(target_family = "wasm"))]
impl Drop for Code {
    fn drop(&mut self) {
        if let Some(m) = self.module.take() {
            // SAFETY: dropped with the owning ExprJit; the entry pointer lives only there.
            unsafe { m.free_memory() };
        }
    }
}

/// Compiled code of one program.
pub struct ExprJit {
    key: Vec<u64>,
    key_hash: u64,
    n_regs: usize,
    #[cfg(not(target_family = "wasm"))]
    has_tables: bool,
    opts: Options,
    #[cfg(not(target_family = "wasm"))]
    entry: EntryFn,
    #[cfg(target_family = "wasm")]
    code: wasm::Code,
    report: Report,
    disasm: Option<String>,
    /// Shared by every program of one batch module ([`batch`]); freed with the last of them.
    #[cfg(not(target_family = "wasm"))]
    _code: Arc<Code>,
}

impl std::fmt::Debug for ExprJit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExprJit")
            .field("key_hash", &self.key_hash)
            .field("report", &self.report)
            .finish()
    }
}

fn isa_for(
    opts: &Options,
) -> Result<std::sync::Arc<dyn cranelift_codegen::isa::TargetIsa>, JitError> {
    let mut fb = settings::builder();
    let set = |fb: &mut settings::Builder, k: &str, v: &str| {
        fb.set(k, v)
            .map_err(|e| JitError::Unsupported(format!("setting {k}={v}: {e}")))
    };
    set(
        &mut fb,
        "opt_level",
        if opts.speed { "speed" } else { "none" },
    )?;
    set(
        &mut fb,
        "enable_verifier",
        if opts.verifier { "true" } else { "false" },
    )?;
    set(&mut fb, "use_colocated_libcalls", "false")?;
    set(&mut fb, "is_pic", "false")?;
    set(&mut fb, "unwind_info", "false")?;
    // NaN canonicalization would change NaN payloads: must stay off (the default)
    set(&mut fb, "enable_nan_canonicalization", "false")?;
    let ib = cranelift_native::builder().map_err(|e| JitError::Unsupported(e.to_string()))?;
    ib.finish(settings::Flags::new(fb))
        .map_err(|e| JitError::Unsupported(e.to_string()))
}

/// Fused multiply-add family instructions in Cranelift's disassembly (as fs-jit counts them).
fn count_fused(vcode: &str) -> usize {
    vcode
        .lines()
        .filter(|l| {
            let w = l.split_whitespace().next().unwrap_or("");
            matches!(w, "fmadd" | "fmsub" | "fnmadd" | "fnmsub" | "fmla" | "fmls")
                || w.starts_with("vfmadd")
                || w.starts_with("vfmsub")
                || w.starts_with("vfnmadd")
                || w.starts_with("vfnmsub")
        })
        .count()
}

/// Helper context of one `run_lanes` call (raw parts; see `table_helper`).
struct HCtx {
    p: *const Program,
    consts: *const Consts,
    lanes: *const u32,
    n: usize,
    val: *mut f64,
    flag: *mut bool,
    len: usize,
    cap: usize,
    sc: *mut TableScratch,
}

/// Table/slope instruction `k` for `slot`: the VM's per-slot code on the register file.
extern "C" fn table_helper(h: *mut HCtx, k: u32, slot: u64) {
    // SAFETY: `h` points to the HCtx on `run_lanes`' stack, alive for the whole call of the
    // generated code; its pointers come from live borrows held by `run_lanes` (`p`, `consts`,
    // `lanes`, the VM's register file, the scratch). The generated code accesses the register
    // file only through raw pointers derived from the same base pointers, never concurrently
    // with this call, so the slices below are the only live references during the call.
    let h = unsafe { &mut *h };
    let (p, c) = unsafe { (&*h.p, &*h.consts) };
    let lanes = unsafe { std::slice::from_raw_parts(h.lanes, h.n) };
    let val = unsafe { std::slice::from_raw_parts_mut(h.val, h.len) };
    let flag = unsafe { std::slice::from_raw_parts_mut(h.flag, h.len) };
    let sc = unsafe { &mut *h.sc };
    let slot = slot as usize;
    // `exec_table_slot` bounds-checks k, registers and lanes and returns false otherwise; it
    // cannot panic for the validated program (a panic here would abort: extern "C")
    if slot < lanes.len() && (k as usize) < p.code().len() {
        let lane = lanes[slot] as usize;
        if lane < c.n_lanes() {
            exec_table_slot(p, k as usize, val, flag, h.cap, slot, Some((c, lane)), sc);
        }
    }
}

impl ExprJit {
    /// Compile `p`. Errors leave nothing behind (the caller stays on the VM).
    pub fn compile(p: &Program, opts: &Options) -> Result<ExprJit, JitError> {
        #[cfg(target_family = "wasm")]
        return Self::compile_wasm(p, opts);
        #[cfg(not(target_family = "wasm"))]
        Self::compile_native(p, opts)
    }

    /// The program as a WebAssembly module, compiled by the host (`wasm.rs`).
    #[cfg(target_family = "wasm")]
    fn compile_wasm(p: &Program, opts: &Options) -> Result<ExprJit, JitError> {
        if !wasm::Code::can_install() {
            return Err(JitError::Unsupported(
                "no run-time compiler in this WebAssembly host".into(),
            ));
        }
        let t0 = Instant::now();
        wasm::supported(p, opts.cap).map_err(JitError::Program)?;
        let h = p.key_hash() ^ (opts.cap as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        let tag = (h ^ (h >> 32)) as i32;
        let (module, _, calls) = wasm::emit(p, opts.cap, tag);
        let code = wasm::Code::install(&module, tag, p.n_regs(), opts.cap)?;
        Ok(ExprJit {
            key: p.key(),
            key_hash: p.key_hash(),
            n_regs: p.n_regs(),
            opts: *opts,
            code,
            report: Report {
                instructions: p.len(),
                inline_ops: p.len() - calls,
                calls,
                stores: p.output_regs().len(),
                code_bytes: module.len(),
                compile_ns: t0.elapsed().as_nanos() as u64,
                fused_in_code: None,
            },
            disasm: None,
        })
    }

    #[cfg(not(target_family = "wasm"))]
    fn compile_native(p: &Program, opts: &Options) -> Result<ExprJit, JitError> {
        let t0 = Instant::now();
        emit::supported(p).map_err(JitError::Program)?;
        if p.n_regs().saturating_mul(8) >= i64::MAX as usize / 2 {
            return Err(JitError::Program("too many registers".into()));
        }
        let isa = isa_for(opts)?;
        let ptr = isa.pointer_type();
        let cc = isa.default_call_conv();
        let jb = JITBuilder::with_isa(isa, default_libcall_names());
        let mut module = JITModule::new(jb);
        let mut cctx = module.make_context();
        cctx.set_disasm(opts.disasm);
        let mut fctx = cranelift_frontend::FunctionBuilderContext::new();
        let es = emit::build(&mut cctx.func, &mut fctx, p, ptr, cc);
        let id = module
            .declare_function("expr", Linkage::Local, &cctx.func.signature)
            .map_err(|e| JitError::Codegen(e.to_string()))?;
        module
            .define_function(id, &mut cctx)
            .map_err(|e| JitError::Codegen(format!("{e:?}")))?;
        let mut report = Report {
            instructions: p.len(),
            inline_ops: es.inline_ops,
            calls: es.calls,
            stores: es.stores,
            ..Default::default()
        };
        let mut disasm = None;
        if let Some(cc) = cctx.compiled_code() {
            report.code_bytes = cc.code_info().total_size as usize;
            if let Some(v) = &cc.vcode {
                report.fused_in_code = Some(count_fused(v));
                disasm = Some(v.clone());
            }
        }
        module.clear_context(&mut cctx);
        module
            .finalize_definitions()
            .map_err(|e| JitError::Codegen(e.to_string()))?;
        let f = module.get_finalized_function(id);
        // SAFETY: `f` is the entry of the finalized function built by `emit::build` with the
        // signature (pointer) -> () in the ISA's default (C) calling convention.
        let entry = unsafe { std::mem::transmute::<*const u8, EntryFn>(f) };
        report.compile_ns = t0.elapsed().as_nanos() as u64;
        Ok(ExprJit {
            key: p.key(),
            key_hash: p.key_hash(),
            n_regs: p.n_regs(),
            has_tables: p.code().iter().any(|i| {
                matches!(
                    i,
                    fs_expr::t1::Ins::Table { .. } | fs_expr::t1::Ins::Slope { .. }
                )
            }),
            opts: *opts,
            entry,
            report,
            disasm,
            _code: Arc::new(Code {
                module: Some(module),
            }),
        })
    }

    /// Compiled from exactly this program (full bitwise key).
    pub fn matches(&self, p: &Program) -> bool {
        self.key_hash == p.key_hash() && self.key == p.key()
    }

    pub fn key(&self) -> &[u64] {
        &self.key
    }

    pub fn options(&self) -> &Options {
        &self.opts
    }

    pub fn report(&self) -> &Report {
        &self.report
    }

    pub fn disasm(&self) -> Option<&str> {
        self.disasm.as_deref()
    }

    /// Drop-in for [`Vm::run_lanes`]: gather the varying constants of `lanes`, then evaluate
    /// slots `0..lanes.len()` (inputs set by the caller as for the VM). `p` must be the program
    /// this code was compiled from (checked by its key hash; the full key is compared when the
    /// caller attaches the code, see [`ExprJit::matches`]).
    #[cfg(target_family = "wasm")]
    pub fn run_lanes(
        &self,
        vm: &mut Vm,
        p: &Program,
        c: &Consts,
        lanes: &[u32],
        _: &mut TableScratch,
    ) {
        assert_eq!(
            p.key_hash(),
            self.key_hash,
            "fs-exprjit: code of another program"
        );
        assert_eq!(
            vm.n_regs(),
            self.n_regs,
            "fs-exprjit: VM of another program"
        );
        // another thread's function table, or a VM of another capacity: the VM's own code
        if !self.code.usable(vm.capacity()) {
            return vm.run_lanes(p, c, lanes);
        }
        vm.run_lanes_with(p, c, lanes, |val, slot| self.code.run(val, slot));
    }

    /// Drop-in for [`Vm::run_lanes`]: gather the varying constants of `lanes`, then evaluate
    /// slots `0..lanes.len()` (inputs set by the caller as for the VM). `p` must be the program
    /// this code was compiled from (checked by its key hash; the full key is compared when the
    /// caller attaches the code, see [`ExprJit::matches`]).
    #[cfg(not(target_family = "wasm"))]
    pub fn run_lanes(
        &self,
        vm: &mut Vm,
        p: &Program,
        c: &Consts,
        lanes: &[u32],
        sc: &mut TableScratch,
    ) {
        assert_eq!(
            p.key_hash(),
            self.key_hash,
            "fs-exprjit: code of another program"
        );
        assert_eq!(
            p.n_regs(),
            self.n_regs,
            "fs-exprjit: code of another program"
        );
        assert_eq!(
            vm.n_regs(),
            self.n_regs,
            "fs-exprjit: VM of another program"
        );
        assert!(lanes.len() <= vm.capacity(), "lane count above capacity");
        assert!(c.fits(p), "fs-exprjit: constant table of another program");
        if self.has_tables {
            assert!(
                lanes.iter().all(|&l| (l as usize) < c.n_lanes()),
                "lane index out of range"
            );
        }
        vm.gather_consts(p, c, lanes);
        if lanes.is_empty() {
            return;
        }
        let (val, flag, cap) = vm.regs_mut();
        assert!(val.len() == self.n_regs * cap && flag.len() == self.n_regs * cap);
        let (vp, fp, len) = (val.as_mut_ptr(), flag.as_mut_ptr(), val.len());
        let mut h = HCtx {
            p,
            consts: c,
            lanes: lanes.as_ptr(),
            n: lanes.len(),
            val: vp,
            flag: fp,
            len,
            cap,
            sc,
        };
        let ctx = Ctx {
            val: vp,
            // bool is one byte holding 0 or 1; the code stores only 0 or 1 (fcmp results,
            // their bor/select, constant 0)
            flag: fp as *mut u8,
            vstride: (cap * 8) as u64,
            fstride: cap as u64,
            n: lanes.len() as u64,
            hctx: &mut h as *mut HCtx as *mut u8,
            helper: table_helper as *const () as usize,
        };
        // SAFETY: every address the code forms is `val + (r*cap + slot)*8` or
        // `flag + r*cap + slot` with `r < n_regs` (registers of the SSA-validated program the
        // code was built from, asserted above by key hash and register count) and
        // `slot < n = lanes.len() <= cap`, i.e. inside the VM's register file of
        // `n_regs * cap` elements (asserted). The table helper receives `h`, valid for the call.
        unsafe { (self.entry)(&ctx) };
    }
}

/// Shared handle (the cache hands these out).
pub type Shared = Arc<ExprJit>;

#[cfg(test)]
mod tests;

//! T2 tier: Cranelift straight-line code for the frozen LU program of
//! `fs-lu`, bitwise equal to T0/T1.
//!
//! [`LuJit::compile`] turns a [`ProgramExport`] into six kernels (factor, factor_step,
//! factor_iter computing every N column, solve, solve_step, solve_iter), each a sequence of
//! chunk functions of at most [`JitOptions::chunk_ops`] arithmetic ops. [`LuJit`] implements
//! [`fs_lu::LuKernels`], so the core attaches it to a `Numeric` with
//! [`fs_lu::Numeric::attach_kernels`]; any compile error leaves the `Numeric` on T1. See
//! README.md for the invariants and the integration protocol.
#![allow(unsafe_code)]
// Generated-code entry points; every unsafe block has a SAFETY comment.
// WebAssembly (D34): wasm cannot map executable memory, so cranelift-jit is not built there and
// the Cranelift emitter is dead code; `wasm.rs` emits a WebAssembly module instead, which the host
// compiles if it can (else `JitError::Unsupported`, the engine stays on T1).
#![cfg_attr(target_family = "wasm", allow(dead_code, unused_imports))]

use std::sync::Arc;
use std::time::Instant;

use cranelift_codegen::settings::{self, Configurable};
#[cfg(not(target_family = "wasm"))]
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{Linkage, Module, default_libcall_names};
pub use fs_lu::ProgramExport;

mod cache;
pub mod cost;
mod emit;
mod plan;
#[cfg(target_family = "wasm")]
pub mod wasm;

pub use cache::{BackgroundCompile, JitCache, JitCacheStats};
pub use plan::Kernel;

use emit::{Ctx, CtxN, MAXSEG, SMALLSEG, SegMap};
use plan::{Arr, N_ARR, Stmt};

/// Cranelift optimization level.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OptLevel {
    None,
    Speed,
    SpeedAndSize,
}

/// Cranelift register allocator.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Regalloc {
    Backtracking,
    SinglePass,
}

/// Compile options. Every option leaves the results bitwise unchanged (only speed differs).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct JitOptions {
    pub opt_level: OptLevel,
    pub regalloc: Regalloc,
    /// Cranelift IR verifier: checks the generated IR before code generation (a compile-time
    /// safety net against an emitter bug; it never changes the emitted code, only compile time:
    /// ~25 % of it, `cost::CompileCost::NO_VERIFIER`). On by default; the engine switches it
    /// off only for release-build runs outside check mode (fs-core `jit::verify_ir`).
    pub verifier: bool,
    /// Arithmetic ops per chunk function. Kept <= ~4k (a Clang compile-time
    /// figure); measured with Cranelift: 4k-op chunks cost +30-40 % run time on the largest benchmark deck (Sparse
    /// order) against 16k, while compile time per op grows only above ~16k (README).
    pub chunk_ops: usize,
    /// Register forwarding window in ops: a value stored or loaded within the last `window`
    /// arithmetic ops is reused from its SSA value instead of reloaded (0 = always load). Bounds
    /// live ranges, hence register pressure and register-allocation time.
    pub window: usize,
    /// Keep Cranelift's disassembly (vcode) per chunk for inspection (`LuJit::disasm`).
    pub disasm: bool,
}

/// [`JitOptions::chunk_ops`] and [`JitOptions::window`] by default. WebAssembly (V8 on
/// the M4 Pro): chunks of 150 to 300 ops are as fast as larger ones (500 to 16000) or faster by up
/// to 20 % (above 7000 ops), 80 is slower again; window 16 to 24 is as fast as 48 or faster by up to
/// 10 %, without (0) up to a third of the gain is lost.
const DEFAULT_CHUNK_OPS: usize = if cfg!(target_family = "wasm") {
    300
} else {
    16000
};
const DEFAULT_WINDOW: usize = if cfg!(target_family = "wasm") { 24 } else { 48 };

impl Default for JitOptions {
    fn default() -> Self {
        JitOptions {
            opt_level: OptLevel::None,
            regalloc: Regalloc::Backtracking,
            verifier: true,
            chunk_ops: DEFAULT_CHUNK_OPS,
            window: DEFAULT_WINDOW,
            disasm: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JitError {
    /// The host ISA is not supported by Cranelift (or the JIT cannot map executable memory).
    Unsupported(String),
    /// Cranelift rejected the generated IR (a bug; the caller stays on T1).
    Codegen(String),
    /// The program violates a bound the generated code relies on (a bug; stays on T1).
    Program(String),
}

impl std::fmt::Display for JitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for JitError {}

/// Version of the generated code (the statement plan, `Ctx` layout, emission rules and the
/// buffer contract with fs-lu). Any change to what `LuJit::compile` emits for a program bumps
/// it: an on-disk cache of T2 kernels must key on it (with the program hash, Cranelift version,
/// ISA and options). History: 1 = inline column test with change tracking in factor_iter,
/// `aprev[e - nb]` state (the alternatives, a table pass ahead of the kernel and an
/// inline test with register flags, were measured on the M4 and not adopted); 2 = factor_iter
/// reloads the input values for the `aprev` store instead of keeping them live, the
/// backward solve writes `b[piv_col[s]]` directly (no `x` store and copy), one `+0.0` per chunk
/// 3 = factor_iter computes every N column: no column test, no change tracking, no
/// `aprev`/`changed` arrays or `skip_valid`/`computed` context fields (measured:
/// M4 Tier-L geomean 1.036, code bytes and compile time about halved).
pub const CODEGEN_VERSION: u32 = 3;

/// Per-kernel compile report.
#[derive(Clone, Debug, Default)]
pub struct KernelReport {
    pub stmts: usize,
    /// Arithmetic ops (fma + finalization + compares), the cost-model size.
    pub ops: usize,
    pub fma: usize,
    pub chunks: usize,
    pub code_bytes: usize,
    /// FNV-1a hash of the emitted machine code of all chunks, in order (before relocation):
    /// equal hashes = identical code, e.g. with and without the verifier
    /// (`tests::verifier_changes_no_code`).
    pub code_hash: u64,
    /// Wall time of IR construction + Cranelift compilation of this kernel.
    pub compile_ns: u64,
    /// Fused multiply-add instructions in the emitted code (`disasm` only).
    pub fused_in_code: Option<usize>,
    /// Loads emitted / operands forwarded from registers.
    pub loads: usize,
    pub forwarded: usize,
}

/// Compile report of one program.
#[derive(Clone, Debug, Default)]
pub struct CompileReport {
    pub kernels: Vec<(Kernel, KernelReport)>,
    /// Total wall time incl. finalization (mapping the code executable).
    pub total_ns: u64,
}

impl CompileReport {
    pub fn get(&self, k: Kernel) -> Option<&KernelReport> {
        self.kernels.iter().find(|x| x.0 == k).map(|x| &x.1)
    }
    pub fn total_ops(&self) -> usize {
        self.kernels.iter().map(|x| x.1.ops).sum()
    }
}

type ChunkFn = unsafe extern "C" fn(*mut Ctx) -> i32;

/// Owner of the executable memory.
#[cfg(not(target_family = "wasm"))]
struct Code {
    module: Option<JITModule>,
}

// SAFETY: after `finalize_definitions` the module is never used again except to free its memory
// in `drop` (exclusive access through `&mut self`); the executable code it owns is immutable and
// position-dependent only on itself, so calling it from any thread is sound. The chunk functions
// keep no state between calls (all state is in the caller's buffers).
#[cfg(not(target_family = "wasm"))]
unsafe impl Send for Code {}
// SAFETY: as above; shared access never touches the module.
#[cfg(not(target_family = "wasm"))]
unsafe impl Sync for Code {}

#[cfg(not(target_family = "wasm"))]
impl Drop for Code {
    fn drop(&mut self) {
        if let Some(m) = self.module.take() {
            // SAFETY: `Code` is dropped only when the owning `LuJit` is dropped, so no function
            // pointer taken from the module can be called afterwards (they live in that LuJit).
            unsafe { m.free_memory() };
        }
    }
}

/// The context `run` reuses between calls, with the (base address, length) of every array its
/// slots were filled from (bit `a` of `valid`: the slots of array `a` match `base[a]`, `len[a]`)
/// and per kernel the last pivot tolerance with its `piv_bounds` (factor and solve kernels
/// alternate, the solves passing 0).
struct CallCache {
    ctx: Box<Ctx>,
    valid: u32,
    base: [usize; N_ARR],
    len: [usize; N_ARR],
    piv: [(Option<u64>, u64, u64); 6],
}

impl CallCache {
    fn new() -> Self {
        CallCache {
            ctx: Box::new(Ctx {
                piv_lo: 0,
                piv_range: 0,
                segs: [std::ptr::null_mut(); MAXSEG],
            }),
            valid: 0,
            base: [0; N_ARR],
            len: [0; N_ARR],
            piv: [(None, 0, 0); 6],
        }
    }
}

/// `CallCache` behind a non-blocking, non-poisoning try-lock (`run` falls back to a stack context
/// when it is taken). No poisoning is needed: `call_cached` keeps the cache consistent at every
/// panic point (an array's `valid` bit is cleared before its length check and set only after its
/// slots are refilled), and the generated code does not unwind.
struct CallSlot {
    busy: std::sync::atomic::AtomicBool,
    cell: std::cell::UnsafeCell<CallCache>,
}

// SAFETY: the cell is only reached through `CallSlot::try_take`, which hands out one `&mut` at a
// time (the `busy` flag, acquired with Acquire and released with Release by the guard's drop);
// `CallCache` is `Send`.
unsafe impl Sync for CallSlot {}

struct CallGuard<'a>(&'a CallSlot);

impl CallSlot {
    fn new() -> Self {
        CallSlot {
            busy: std::sync::atomic::AtomicBool::new(false),
            cell: std::cell::UnsafeCell::new(CallCache::new()),
        }
    }

    #[inline(always)]
    fn try_take(&self) -> Option<CallGuard<'_>> {
        use std::sync::atomic::Ordering;
        self.busy
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .ok()
            .map(|_| CallGuard(self))
    }
}

impl std::ops::Deref for CallGuard<'_> {
    type Target = CallCache;
    fn deref(&self) -> &CallCache {
        // SAFETY: the guard holds `busy` (exclusive access, see `CallSlot`)
        unsafe { &*self.0.cell.get() }
    }
}

impl std::ops::DerefMut for CallGuard<'_> {
    fn deref_mut(&mut self) -> &mut CallCache {
        // SAFETY: the guard holds `busy` (exclusive access, see `CallSlot`)
        unsafe { &mut *self.0.cell.get() }
    }
}

impl Drop for CallGuard<'_> {
    #[inline(always)]
    fn drop(&mut self) {
        self.0
            .busy
            .store(false, std::sync::atomic::Ordering::Release);
    }
}

// SAFETY: the context's pointers are plain addresses for the generated code: they are only
// dereferenced (by that code) during a `run` that passed the same (base, length) for their array
// and therefore owns those buffers for the call; moving the cache to another thread (it is only
// reached through `CallSlot`) carries no access rights.
unsafe impl Send for CallCache {}

/// The compiled kernels of one program.
pub struct LuJit {
    prog: ProgramExport,
    opts: JitOptions,
    fns: [Vec<ChunkFn>; 6],
    segmap: SegMap,
    bounds: [usize; N_ARR],
    /// Per kernel: the arrays it addresses (`plan::access`, reads | writes) as a bit mask over
    /// `Arr`, and bit `k` of `compiled` = kernel `k` was compiled (both fixed at construction, so
    /// the per-call path of `run` neither re-derives the masks nor searches the report).
    access: [u32; 6],
    compiled: u32,
    /// The persistent call context (`run`).
    cache: CallSlot,
    report: CompileReport,
    disasm: Vec<(Kernel, String)>,
    // last: owns the code the pointers above point into
    #[cfg(not(target_family = "wasm"))]
    _code: Code,
    #[cfg(target_family = "wasm")]
    installed: wasm::Installed,
}

impl std::fmt::Debug for LuJit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LuJit")
            .field("hash", &self.prog.hash)
            .field("report", &self.report)
            .finish()
    }
}

fn isa_for(opts: &JitOptions) -> Result<Arc<dyn cranelift_codegen::isa::TargetIsa>, JitError> {
    let mut fb = settings::builder();
    let set = |fb: &mut settings::Builder, k: &str, v: &str| {
        fb.set(k, v)
            .map_err(|e| JitError::Unsupported(format!("setting {k}={v}: {e}")))
    };
    set(
        &mut fb,
        "opt_level",
        match opts.opt_level {
            OptLevel::None => "none",
            OptLevel::Speed => "speed",
            OptLevel::SpeedAndSize => "speed_and_size",
        },
    )?;
    set(
        &mut fb,
        "regalloc_algorithm",
        match opts.regalloc {
            Regalloc::Backtracking => "backtracking",
            Regalloc::SinglePass => "single_pass",
        },
    )?;
    set(
        &mut fb,
        "enable_verifier",
        if opts.verifier { "true" } else { "false" },
    )?;
    set(&mut fb, "use_colocated_libcalls", "false")?;
    set(&mut fb, "is_pic", "false")?;
    set(&mut fb, "unwind_info", "false")?;
    // Frames larger than a page (spill-heavy chunks reach tens of KB) must touch the stack page
    // by page: Windows commits stack pages through a single guard page, so skipping it is an
    // access violation (found by the D33 identity run: jit_fuzz seeds 139 and 394 on Windows
    // x64), and on threads with a fixed-size stack a skipped guard page means silent corruption
    // instead of a fault. Inline probes need no runtime symbol; they change no result bits.
    set(&mut fb, "enable_probestack", "true")?;
    set(&mut fb, "probestack_strategy", "inline")?;
    // NaN canonicalization would change NaN payloads: must stay off (the default)
    set(&mut fb, "enable_nan_canonicalization", "false")?;
    let ib = cranelift_native::builder().map_err(|e| JitError::Unsupported(e.to_string()))?;
    ib.finish(settings::Flags::new(fb))
        .map_err(|e| JitError::Unsupported(e.to_string()))
}

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;

/// FNV-1a over `bytes`, continuing from `h`.
fn fnv1a(mut h: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        h = (h ^ b as u64).wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// Count fused multiply-add family instructions in Cranelift's disassembly.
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

/// Chunk boundaries: cut before a statement once `chunk_ops` is reached.
fn chunks(st: &[Stmt], chunk_ops: usize) -> Vec<std::ops::Range<usize>> {
    let mut out = Vec::new();
    let (mut beg, mut ops) = (0, 0);
    for (i, s) in st.iter().enumerate() {
        if ops >= chunk_ops && i > beg {
            out.push(beg..i);
            beg = i;
            ops = 0;
        }
        ops += s.ops();
    }
    if beg < st.len() {
        out.push(beg..st.len());
    }
    out
}

impl LuJit {
    /// The four kernels of the transient loop (factor_step, factor_iter, solve_step,
    /// solve_iter); `factor`/`solve` then run on T1 (reorder points, invalid forward prefix).
    pub const TRANSIENT: [Kernel; 4] = [
        Kernel::FactorStep,
        Kernel::FactorIter,
        Kernel::SolveStep,
        Kernel::SolveIter,
    ];

    /// Compile all six kernels of `prog`. Errors leave nothing behind (the caller stays on T1).
    pub fn compile(prog: &ProgramExport, opts: &JitOptions) -> Result<LuJit, JitError> {
        Self::compile_kernels(prog, opts, &Kernel::ALL)
    }

    /// Compile a subset of the kernels; through [`fs_lu::LuKernels`] the others run on T1 (the
    /// raw methods panic for them).
    pub fn compile_kernels(
        prog: &ProgramExport,
        opts: &JitOptions,
        which: &[Kernel],
    ) -> Result<LuJit, JitError> {
        #[cfg(target_family = "wasm")]
        return Self::compile_wasm(prog, opts, which);
        #[cfg(not(target_family = "wasm"))]
        Self::compile_native(prog, opts, which)
    }

    #[cfg(not(target_family = "wasm"))]
    fn compile_native(
        prog: &ProgramExport,
        opts: &JitOptions,
        which: &[Kernel],
    ) -> Result<LuJit, JitError> {
        let t_all = Instant::now();
        check_program(prog)?;
        let bounds = plan::bounds(prog);
        for b in &bounds {
            if b.saturating_mul(8) >= i32::MAX as usize {
                return Err(JitError::Program("array too large for i32 offsets".into()));
            }
        }
        let segmap = SegMap::new(&bounds);
        let isa = isa_for(opts)?;
        let fcfg = isa.frontend_config();
        let jb = JITBuilder::with_isa(isa, default_libcall_names());
        let mut module = JITModule::new(jb);
        let mut cctx = module.make_context();
        cctx.set_disasm(opts.disasm);
        let mut fctx = cranelift_frontend::FunctionBuilderContext::new();
        let mut ids: [Vec<cranelift_module::FuncId>; 6] = Default::default();
        let mut report = CompileReport::default();
        let mut disasm = Vec::new();
        for &k in which {
            let t0 = Instant::now();
            let st = plan::kernel_stmts(prog, k);
            plan::validate(&st, &bounds).map_err(JitError::Program)?;
            plan::check_access(&st, k).map_err(JitError::Program)?;
            let mut kr = KernelReport {
                code_hash: FNV_OFFSET,
                stmts: st.len(),
                ops: st.iter().map(Stmt::ops).sum(),
                ..Default::default()
            };
            let mut fused = 0;
            let mut text = String::new();
            for (ci, rg) in chunks(&st, opts.chunk_ops).into_iter().enumerate() {
                let name = format!("{}_{ci}", k.name());
                let es = emit::build_chunk(
                    &mut cctx.func,
                    &mut fctx,
                    &st[rg],
                    &segmap,
                    opts.window,
                    fcfg,
                );
                kr.fma += es.fma;
                kr.loads += es.loads;
                kr.forwarded += es.forwarded;
                let id = module
                    .declare_function(&name, Linkage::Local, &cctx.func.signature)
                    .map_err(|e| JitError::Codegen(e.to_string()))?;
                module
                    .define_function(id, &mut cctx)
                    .map_err(|e| JitError::Codegen(format!("{e:?}")))?;
                if let Some(cc) = cctx.compiled_code() {
                    kr.code_bytes += cc.code_info().total_size as usize;
                    kr.code_hash = fnv1a(kr.code_hash, cc.code_buffer());
                    if let Some(v) = &cc.vcode {
                        fused += count_fused(v);
                        text.push_str(&format!("; ---- {name}\n{v}"));
                    }
                }
                module.clear_context(&mut cctx);
                cctx.set_disasm(opts.disasm);
                ids[k as usize].push(id);
                kr.chunks += 1;
            }
            if opts.disasm {
                kr.fused_in_code = Some(fused);
                disasm.push((k, text));
            }
            kr.compile_ns = t0.elapsed().as_nanos() as u64;
            report.kernels.push((k, kr));
        }
        module
            .finalize_definitions()
            .map_err(|e| JitError::Codegen(e.to_string()))?;
        let mut fns: [Vec<ChunkFn>; 6] = Default::default();
        for k in 0..6 {
            for &id in &ids[k] {
                let p = module.get_finalized_function(id);
                // SAFETY: `p` is the entry of a finalized function built by `build_chunk` with the
                // signature (pointer) -> i32 in the ISA's default (C) calling convention.
                fns[k].push(unsafe { std::mem::transmute::<*const u8, ChunkFn>(p) });
            }
        }
        report.total_ns = t_all.elapsed().as_nanos() as u64;
        let access = Kernel::ALL.map(|k| {
            let (rd, wr) = plan::access(k);
            rd | wr
        });
        let compiled = report
            .kernels
            .iter()
            .fold(0u32, |m, (k, _)| m | 1 << *k as u32);
        Ok(LuJit {
            prog: prog.clone(),
            opts: *opts,
            fns,
            segmap,
            bounds,
            access,
            compiled,
            cache: CallSlot::new(),
            report,
            disasm,
            _code: Code {
                module: Some(module),
            },
        })
    }

    /// The kernels as a WebAssembly module, compiled by the host (`wasm.rs`).
    #[cfg(target_family = "wasm")]
    fn compile_wasm(
        prog: &ProgramExport,
        opts: &JitOptions,
        which: &[Kernel],
    ) -> Result<LuJit, JitError> {
        if !wasm::thread_can_install() {
            return Err(JitError::Unsupported(
                "no run-time compiler in this WebAssembly host".into(),
            ));
        }
        let t_all = Instant::now();
        check_program(prog)?;
        let bounds = plan::bounds(prog);
        if bounds
            .iter()
            .any(|b| b.saturating_mul(8) >= i32::MAX as usize)
        {
            return Err(JitError::Program("array too large for i32 offsets".into()));
        }
        let mut ks = Vec::with_capacity(which.len());
        for &k in which {
            let st = plan::kernel_stmts(prog, k);
            plan::validate(&st, &bounds).map_err(JitError::Program)?;
            plan::check_access(&st, k).map_err(JitError::Program)?;
            ks.push((k, st));
        }
        let tags: Vec<i32> = which
            .iter()
            .map(|&k| {
                let h = fnv1a(prog.hash ^ FNV_OFFSET, &[k as u8, which.len() as u8]);
                (h ^ (h >> 32)) as i32
            })
            .collect();
        let (module, emitted) = wasm::emit_module(&ks, &tags, &bounds, opts.chunk_ops, opts.window);
        let installed = wasm::install(&module, which, &tags)?;
        let mut report = CompileReport::default();
        for ((k, st), e) in ks.iter().zip(&emitted) {
            report.kernels.push((
                *k,
                KernelReport {
                    stmts: st.len(),
                    ops: st.iter().map(Stmt::ops).sum(),
                    fma: e.fma,
                    chunks: e.chunks,
                    code_bytes: e.code_bytes,
                    code_hash: e.code_hash,
                    loads: e.loads,
                    forwarded: e.forwarded,
                    ..Default::default()
                },
            ));
        }
        report.total_ns = t_all.elapsed().as_nanos() as u64;
        Ok(LuJit {
            prog: prog.clone(),
            opts: *opts,
            fns: Default::default(),
            segmap: SegMap::new(&bounds),
            bounds,
            access: Kernel::ALL.map(|k| {
                let (rd, wr) = plan::access(k);
                rd | wr
            }),
            compiled: which.iter().fold(0u32, |m, &k| m | 1 << k as u32),
            cache: CallSlot::new(),
            report,
            disasm: Vec::new(),
            installed,
        })
    }

    /// Kernel `k` was compiled (the others fall back to T1 inside `Numeric`).
    #[cfg(target_family = "wasm")]
    #[inline(always)]
    pub fn has(&self, k: Kernel) -> bool {
        self.installed.get(k).is_some() && self.installed.usable()
    }

    /// Kernel `k` was compiled (the others fall back to T1 inside `Numeric`).
    #[cfg(not(target_family = "wasm"))]
    pub fn has(&self, k: Kernel) -> bool {
        self.compiled & (1 << k as u32) != 0
    }

    pub fn report(&self) -> &CompileReport {
        &self.report
    }

    /// Approximate memory held by this entry (the [`JitCache`] byte budget): the emitted
    /// code, the program copy kept for the equality check, the chunk tables and any disassembly.
    /// An estimate for eviction only; it never decides a result.
    pub fn approx_bytes(&self) -> usize {
        let p = &self.prog;
        let prog_u32 = [
            &p.piv_row,
            &p.piv_col,
            &p.ent_row,
            &p.ent_col,
            &p.ent_src,
            &p.col_beg,
            &p.col_ent,
            &p.diag,
            &p.pair_beg,
            &p.pl,
            &p.pu,
            &p.nlpair,
            &p.lrow_beg,
            &p.lrow_e,
            &p.lrow_k,
            &p.lrow_nl,
            &p.urow_beg,
            &p.urow_e,
            &p.urow_t,
        ]
        .iter()
        .map(|v| v.len())
        .sum::<usize>();
        let code: usize = self.report.kernels.iter().map(|(_, r)| r.code_bytes).sum();
        let fns: usize = self.fns.iter().map(|v| v.len()).sum();
        let disasm: usize = self.disasm.iter().map(|(_, s)| s.len()).sum();
        std::mem::size_of::<LuJit>()
            + code
            + prog_u32 * std::mem::size_of::<u32>()
            + fns * std::mem::size_of::<ChunkFn>()
            + disasm
    }

    pub fn options(&self) -> &JitOptions {
        &self.opts
    }

    pub fn program_hash(&self) -> u64 {
        self.prog.hash
    }

    /// Cranelift's disassembly of a kernel (with `JitOptions::disasm`).
    pub fn disasm(&self, k: Kernel) -> Option<&str> {
        self.disasm.iter().find(|x| x.0 == k).map(|x| x.1.as_str())
    }

    /// `run` below for WebAssembly: the lengths are checked and the current addresses passed at
    /// every call.
    #[cfg(target_family = "wasm")]
    #[inline]
    fn run(
        &self,
        k: Kernel,
        bufs: [*mut u8; N_ARR],
        lens: [usize; N_ARR],
        pivtol: f64,
    ) -> Result<(), u32> {
        let f = match self.installed.get(k) {
            Some(f) if self.installed.usable() => f,
            _ => panic!("fs-jit: kernel {} not compiled", k.name()),
        };
        let mut m = self.access[k as usize];
        while m != 0 {
            let a = m.trailing_zeros() as usize;
            m &= m - 1;
            self.check_len(k, a, lens[a]);
        }
        let (lo, range) = piv_bounds(pivtol);
        let b = bufs.map(|p| p.cast::<f64>());
        // SAFETY: the code of kernel `k` addresses only arrays of `access(k)`
        // (plan::check_access) at indices below `self.bounds` (plan::validate), and those arrays
        // were passed with at least that many elements; the callers hold them as slices for the
        // call, `&mut` where the kernel writes. The slot belongs to this thread's table
        // (`usable`) and answered as this module's kernel when it was installed.
        let r = unsafe { f(b[0], b[1], b[2], b[3], b[4], b[5], b[6], lo, range, 0.0) };
        if r != 0 {
            return Err((r - 1) as u32);
        }
        Ok(())
    }

    /// Run kernel `k` on the given buffers. `Err(step)`: the pivot of elimination step `step`
    /// failed (the first one in T0 order: the kernels are emitted in T0 order).
    ///
    /// Every array of the kernel's access set (checked against its statements at compile time)
    /// must be passed with at least the compiled length; arrays outside it are never addressed
    /// by the kernel's code, so their slots are neither checked nor filled.
    #[cfg(not(target_family = "wasm"))]
    #[allow(clippy::too_many_arguments)]
    fn run(
        &self,
        k: Kernel,
        bufs: [*mut u8; N_ARR],
        lens: [usize; N_ARR],
        pivtol: f64,
    ) -> Result<(), u32> {
        assert!(self.has(k), "fs-jit: kernel {} not compiled", k.name());
        let mask = self.access[k as usize];
        // the persistent context (the common case: one thread drives the solver); a concurrent
        // holder falls back to a fresh context on the stack (same pointers, same
        // code, so the same results)
        if let Some(mut c) = self.cache.try_take() {
            return self.call_cached(&mut c, k, mask, &bufs, &lens, pivtol);
        }
        let mut m = mask;
        while m != 0 {
            let a = m.trailing_zeros() as usize;
            m &= m - 1;
            self.check_len(k, a, lens[a]);
        }
        let (lo, range) = piv_bounds(pivtol);
        // the smallest context that holds the program's segment slots (the code reads no
        // slot at or above `SegMap::used`)
        if self.segmap.used() <= SMALLSEG {
            self.call::<SMALLSEG>(k, mask, &bufs, &lens, lo, range)
        } else {
            self.call::<MAXSEG>(k, mask, &bufs, &lens, lo, range)
        }
    }

    /// Array `a` passed to kernel `k` with `len` elements: present and at least the compiled
    /// length (`self.bounds`).
    #[inline(always)]
    fn check_len(&self, k: Kernel, a: usize, len: usize) {
        let bound = self.bounds[a];
        assert!(
            len != usize::MAX,
            "fs-jit: buffer {a} missing for {}",
            k.name()
        );
        assert!(
            len >= bound,
            "fs-jit: buffer {a} has {len} < {bound} elements"
        );
    }

    /// `run` on the persistent context: the slots of an array are refilled (and its length
    /// checked) only when its (base, length) differs from the call that filled them; the
    /// solver passes the same buffers on every call, so the per-call work is the comparison.
    #[allow(clippy::too_many_arguments)]
    fn call_cached(
        &self,
        c: &mut CallCache,
        k: Kernel,
        mask: u32,
        bufs: &[*mut u8; N_ARR],
        lens: &[usize; N_ARR],
        pivtol: f64,
    ) -> Result<(), u32> {
        let mut miss = 0u32;
        let mut m = mask;
        while m != 0 {
            let a = m.trailing_zeros() as usize;
            let bit = m & m.wrapping_neg();
            m &= m - 1;
            let base = bufs[a] as usize;
            if c.valid & bit == 0 || c.base[a] != base || c.len[a] != lens[a] {
                // invalid until refilled below (a panic in between leaves it invalid)
                c.valid &= !bit;
                self.check_len(k, a, lens[a]);
                c.base[a] = base;
                c.len[a] = lens[a];
                miss |= bit;
            }
        }
        if miss != 0 {
            // SAFETY: `[*mut u8; MAXSEG]` and `[MaybeUninit<*mut u8>; MAXSEG]` have the same
            // layout, and only initialized pointer values are written through the view.
            let segs = unsafe {
                &mut *(&raw mut c.ctx.segs).cast::<[std::mem::MaybeUninit<*mut u8>; MAXSEG]>()
            };
            self.segmap.fill_masked(segs, miss, bufs, lens);
            c.valid |= miss;
        }
        let pb = pivtol.to_bits();
        let piv = &mut c.piv[k as usize];
        if piv.0 != Some(pb) {
            let (lo, range) = piv_bounds(pivtol);
            *piv = (Some(pb), lo, range);
        }
        let (lo, range) = (piv.1, piv.2);
        let ctx = &mut *c.ctx;
        ctx.piv_lo = lo;
        ctx.piv_range = range;
        let p: *mut Ctx = ctx;
        // SAFETY: every slot of every array in `mask` holds the pointers `fill_masked` computes
        // from the base and length passed now (equal (base, length) give equal pointers, so a
        // slot kept from an earlier call is the fresh value even if that buffer was freed and
        // another one placed at the same address), each length checked against `self.bounds`
        // when its slots were filled; slots of other arrays are never read by kernel `k`
        // (plan::check_access). The context is exclusively ours while the lock is held.
        unsafe { self.exec(k, p) }
    }

    /// The chunks of kernel `k` in order on context `p`; `Err(step)` at the first failing pivot.
    ///
    /// # Safety
    /// `p` points to a context with the `Ctx` header and at least `SegMap::used` slots, valid
    /// for reads and writes during the call, whose slots of every array of `access(k)` hold the
    /// segment pointers (`SegMap::fill_masked`) of buffers of at least `self.bounds` elements
    /// that stay alive, distinct and otherwise unaccessed for the call.
    #[inline(always)]
    unsafe fn exec(&self, k: Kernel, p: *mut Ctx) -> Result<(), u32> {
        for f in &self.fns[k as usize] {
            // SAFETY: every index the code addresses was validated against `self.bounds`
            // (plan::validate); the code reads only the header and the slots of the arrays its
            // statements address (emit: loads of the marked slots only), all inside the
            // kernel's access set (plan::check_access); the caller guarantees those slots and
            // buffers. The pointer is used only by the generated code during the call.
            let r = unsafe { f(p) };
            if r != 0 {
                return Err((r - 1) as u32);
            }
        }
        Ok(())
    }

    /// `run` with a fresh context of `M >= SegMap::used` segment slots on the stack, of which
    /// only the slots of the arrays in `mask` (lengths checked by `run`) are written.
    #[allow(clippy::too_many_arguments)]
    #[inline(always)]
    fn call<const M: usize>(
        &self,
        k: Kernel,
        mask: u32,
        bufs: &[*mut u8; N_ARR],
        lens: &[usize; N_ARR],
        lo: u64,
        range: u64,
    ) -> Result<(), u32> {
        assert!(self.segmap.used() <= M);
        let mut ctx = std::mem::MaybeUninit::<CtxN<M>>::uninit();
        let p = ctx.as_mut_ptr();
        // SAFETY: `p` points to a live, aligned `CtxN<M>`; the header fields are plain integers
        // written through raw field pointers (no reference to uninitialized memory is formed),
        // and `segs` is viewed as `[MaybeUninit<*mut u8>; M]` (same layout).
        let segs = unsafe {
            (&raw mut (*p).piv_lo).write(lo);
            (&raw mut (*p).piv_range).write(range);
            &mut *(&raw mut (*p).segs).cast::<[std::mem::MaybeUninit<*mut u8>; M]>()
        };
        self.segmap.fill_masked(segs, mask, bufs, lens);
        // SAFETY: the header is written, the slots of every array in `mask` (= access(k)) are
        // filled from buffers whose lengths `run` checked, the other slots are never read (the
        // `Ctx` prefix of a `CtxN<M>` with `M >= used`).
        unsafe { self.exec(k, p.cast::<Ctx>()) }
    }

    /// Full factorization; `Err(step)` = first failing pivot (T0's).
    pub fn factor_raw(&self, values: &[f64], lu: &mut [f64], pivtol: f64) -> Result<(), u32> {
        assert!(lu.len() == self.prog.nent + 1, "lu arena");
        let (b, l) = bufs(&[
            (Arr::Values, values.as_ptr() as *mut u8, values.len()),
            (Arr::Lu, lu.as_mut_ptr() as *mut u8, lu.len()),
        ]);
        self.run(Kernel::Factor, b, l, pivtol)
    }

    /// Step part; `Err(step)` as [`LuJit::factor_raw`].
    pub fn factor_step_raw(
        &self,
        values: &[f64],
        lu: &mut [f64],
        acc_l: &mut [f64],
        pivtol: f64,
    ) -> Result<(), u32> {
        assert!(lu.len() == self.prog.nent + 1, "lu arena");
        assert!(acc_l.len() == self.prog.nent - self.prog.nb_start, "acc_l");
        let (b, l) = bufs(&[
            (Arr::Values, values.as_ptr() as *mut u8, values.len()),
            (Arr::Lu, lu.as_mut_ptr() as *mut u8, lu.len()),
            (Arr::AccL, acc_l.as_mut_ptr() as *mut u8, acc_l.len()),
        ]);
        self.run(Kernel::FactorStep, b, l, pivtol)
    }

    /// Iteration part, every N column computed; `Err(step)` as [`LuJit::factor_raw`].
    pub fn factor_iter_raw(
        &self,
        values: &[f64],
        lu: &mut [f64],
        acc_l: &[f64],
        pivtol: f64,
    ) -> Result<(), u32> {
        let pr = &self.prog;
        assert!(lu.len() == pr.nent + 1, "lu arena");
        assert!(acc_l.len() == pr.nent - pr.nb_start, "acc_l");
        let (b, l) = bufs(&[
            (Arr::Values, values.as_ptr() as *mut u8, values.len()),
            (Arr::Lu, lu.as_mut_ptr() as *mut u8, lu.len()),
            // read-only in this kernel (never stored to: validated by construction of the plan)
            (Arr::AccL, acc_l.as_ptr() as *mut u8, acc_l.len()),
        ]);
        self.run(Kernel::FactorIter, b, l, pivtol)
    }

    fn solve_bufs(
        &self,
        lu: &[f64],
        b: &mut [f64],
        y: &mut [f64],
        x: &mut [f64],
    ) -> ([*mut u8; N_ARR], [usize; N_ARR]) {
        let pr = &self.prog;
        assert!(lu.len() == pr.nent + 1 && b.len() == pr.n);
        assert!(y.len() == pr.n + 1 && x.len() == pr.n + 1);
        bufs(&[
            // read-only in the solve kernels (no statement stores to Lu)
            (Arr::Lu, lu.as_ptr() as *mut u8, lu.len()),
            (Arr::B, b.as_mut_ptr() as *mut u8, b.len()),
            (Arr::Y, y.as_mut_ptr() as *mut u8, y.len()),
            (Arr::X, x.as_mut_ptr() as *mut u8, x.len()),
        ])
    }
}

/// (base pointers, lengths) with unused arrays marked `usize::MAX` length and a dangling base.
fn bufs(x: &[(Arr, *mut u8, usize)]) -> ([*mut u8; N_ARR], [usize; N_ARR]) {
    let mut b = [std::ptr::null_mut(); N_ARR];
    let mut l = [usize::MAX; N_ARR];
    for &(a, p, n) in x {
        b[a as usize] = p;
        l[a as usize] = n;
    }
    (b, l)
}

/// The spec pivot predicate `|u| > 0 && |u| >= pivtol && |u| <= MAX` as `pivlo <= |u| <= MAX`:
/// for pivtol > 0, `|u| >= pivtol` implies `|u| > 0`; for pivtol <= 0, `|u| > 0` is
/// `|u| >= MIN_POSITIVE_SUBNORMAL` (no float in between) and `|u| >= pivtol` always holds for a
/// non-NaN `|u|`; a NaN pivtol fails every comparison in both forms. NaN `|u|` fails both forms.
pub(crate) fn pivlo(pivtol: f64) -> f64 {
    if pivtol.is_nan() || pivtol > 0.0 {
        pivtol
    } else {
        f64::from_bits(1)
    }
}

/// The pivot test `pivlo <= |u| <= MAX` as an unsigned range test on the bits of `|u|`:
/// ok iff `bits(|u|).wrapping_sub(lo) <= range`. Exact: for non-negative doubles (sign bit
/// clear) the integer order of the bit patterns is the numeric order, and every NaN pattern lies
/// above `+inf`, above `MAX`; `pivlo` is a positive number or NaN (`pivlo`). A NaN or infinite
/// `pivlo` (the predicate is always false) maps to `(u64::MAX, 0)`, which no `|u|` passes
/// (`bits(|u|) <= 0x7fff_ffff_ffff_ffff`, so `bits - u64::MAX = bits + 1 > 0`).
pub(crate) fn piv_bounds(pivtol: f64) -> (u64, u64) {
    let lo = pivlo(pivtol);
    if lo.is_nan() || lo > f64::MAX {
        (u64::MAX, 0)
    } else {
        let lo = lo.to_bits();
        (lo, f64::MAX.to_bits() - lo)
    }
}

/// Structural sanity of an export (lengths of every array; index ranges are checked per
/// statement by `plan::validate`).
fn check_program(pr: &ProgramExport) -> Result<(), JitError> {
    let bad = |m: &str| Err(JitError::Program(m.into()));
    if pr.p > pr.n || pr.nb_start > pr.nent {
        return bad("p > n or nb_start > nent");
    }
    let n = pr.n;
    let ne = pr.nent;
    let lens = [
        (pr.piv_row.len(), n),
        (pr.piv_col.len(), n),
        (pr.ent_row.len(), ne),
        (pr.ent_col.len(), ne),
        (pr.ent_src.len(), ne),
        (pr.col_beg.len(), n + 1),
        (pr.col_ent.len(), ne),
        (pr.diag.len(), n),
        (pr.pair_beg.len(), ne + 1),
        (pr.nlpair.len(), ne),
        (pr.lrow_beg.len(), n + 1),
        (pr.lrow_nl.len(), n),
        (pr.urow_beg.len(), n + 1),
        (pr.pu.len(), pr.pl.len()),
        (pr.lrow_k.len(), pr.lrow_e.len()),
        (pr.urow_t.len(), pr.urow_e.len()),
    ];
    if lens.iter().any(|&(a, b)| a != b) {
        return bad("array length");
    }
    let mono = |v: &[u32], end: usize| {
        v.first() == Some(&0)
            && v.windows(2).all(|w| w[0] <= w[1])
            && v.last().map(|&x| x as usize) == Some(end)
    };
    if !mono(&pr.col_beg, ne)
        || !mono(&pr.pair_beg, pr.pl.len())
        || !mono(&pr.lrow_beg, pr.lrow_e.len())
        || !mono(&pr.urow_beg, pr.urow_e.len())
    {
        return bad("ranges");
    }
    let lt = |v: &[u32], m: usize| v.iter().all(|&x| (x as usize) < m);
    if !lt(&pr.col_ent, ne)
        || !lt(&pr.diag, ne)
        || !lt(&pr.ent_row, n)
        || !lt(&pr.ent_col, n)
        || !lt(&pr.piv_row, n)
        || !lt(&pr.piv_col, n)
        || !lt(&pr.lrow_k, n)
        || !lt(&pr.urow_t, n)
    {
        return bad("index range");
    }
    for e in 0..ne {
        let np = (pr.pair_beg[e + 1] - pr.pair_beg[e]) as usize;
        if pr.nlpair[e] as usize > np {
            return bad("nlpair");
        }
        if e >= pr.nb_start && ((pr.ent_row[e] as usize) < pr.p || (pr.ent_col[e] as usize) < pr.p)
        {
            return bad("N block entry outside the N block");
        }
    }
    for s in 0..n {
        let nr = (pr.lrow_beg[s + 1] - pr.lrow_beg[s]) as usize;
        if pr.lrow_nl[s] as usize > nr {
            return bad("lrow_nl");
        }
    }
    Ok(())
}

impl fs_lu::LuKernels for LuJit {
    fn program(&self) -> &ProgramExport {
        &self.prog
    }
    fn factor(&self, values: &[f64], lu: &mut [f64], pivtol: f64) -> Option<Result<(), ()>> {
        self.has(Kernel::Factor)
            .then(|| self.factor_raw(values, lu, pivtol).map_err(|_| ()))
    }
    fn factor_step(
        &self,
        values: &[f64],
        lu: &mut [f64],
        acc_l: &mut [f64],
        pivtol: f64,
    ) -> Option<Result<(), ()>> {
        self.has(Kernel::FactorStep).then(|| {
            self.factor_step_raw(values, lu, acc_l, pivtol)
                .map_err(|_| ())
        })
    }
    fn factor_iter(
        &self,
        values: &[f64],
        lu: &mut [f64],
        acc_l: &[f64],
        pivtol: f64,
    ) -> Option<Result<(), ()>> {
        self.has(Kernel::FactorIter).then(|| {
            self.factor_iter_raw(values, lu, acc_l, pivtol)
                .map_err(|_| ())
        })
    }
    fn solve(&self, lu: &[f64], b: &mut [f64], y: &mut [f64], x: &mut [f64]) -> bool {
        if !self.has(Kernel::Solve) {
            return false;
        }
        let (bb, l) = self.solve_bufs(lu, b, y, x);
        let _ = self.run(Kernel::Solve, bb, l, 0.0);
        true
    }
    fn solve_step(
        &self,
        lu: &[f64],
        b: &[f64],
        y: &mut [f64],
        x: &[f64],
        fwd_acc: &mut [f64],
    ) -> bool {
        if !self.has(Kernel::SolveStep) {
            return false;
        }
        let pr = &self.prog;
        assert!(lu.len() == pr.nent + 1 && b.len() == pr.n && y.len() == pr.n + 1);
        assert!(x.len() == pr.n + 1 && fwd_acc.len() == pr.n - pr.p);
        let (bb, l) = bufs(&[
            (Arr::Lu, lu.as_ptr() as *mut u8, lu.len()),
            // read-only in solve_step (no statement stores to B: plan::access)
            (Arr::B, b.as_ptr() as *mut u8, b.len()),
            (Arr::Y, y.as_mut_ptr() as *mut u8, y.len()),
            (Arr::FwdAcc, fwd_acc.as_mut_ptr() as *mut u8, fwd_acc.len()),
        ]);
        let _ = self.run(Kernel::SolveStep, bb, l, 0.0);
        true
    }
    fn solve_iter(
        &self,
        lu: &[f64],
        b: &mut [f64],
        y: &mut [f64],
        x: &mut [f64],
        fwd_acc: &[f64],
    ) -> bool {
        if !self.has(Kernel::SolveIter) {
            return false;
        }
        let pr = &self.prog;
        assert!(fwd_acc.len() == pr.n - pr.p);
        let (mut bb, mut l) = self.solve_bufs(lu, b, y, x);
        // read-only in solve_iter (plan::access)
        bb[Arr::FwdAcc as usize] = fwd_acc.as_ptr() as *mut u8;
        l[Arr::FwdAcc as usize] = fwd_acc.len();
        let _ = self.run(Kernel::SolveIter, bb, l, 0.0);
        true
    }
}

#[cfg(test)]
mod tests;

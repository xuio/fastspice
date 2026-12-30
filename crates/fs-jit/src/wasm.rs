//! T2 on WebAssembly (D34): the kernels of one program as a small WebAssembly
//! module, written here from the validated statement plan (`plan.rs`) and compiled by the host.
//!
//! **Host interface.** No import: a plain WASI host needs nothing for it. A host that can compile
//! modules at run time (the npm package) names a virtual file in the
//! environment variable `FASTSPICE_WASM_JIT`. The engine writes the
//! module bytes to it and reads back four bytes, an `i32` (little endian): the first of the new
//! consecutive slots of the engine's function table that hold the module's exports `f0`, `f1`, ...
//! or -1. Without the variable, the file or an answer every compile is
//! [`JitError::Unsupported`] and the engine stays on T1. The host offers the engine's memory
//! (`e.m`) and its function table (`e.t`). The kernels here import the memory only, so they can
//! compute and store, not call; the expression modules (fs-exprjit `wasm.rs`) also import the
//! table, for the functions of `prim`.
//!
//! **What makes a slot safe to call.** (1) The module is emitted from the statement list only,
//! after `plan::validate` proved every index below the array length and `plan::check_access` the
//! array set; every address is a parameter (array base) plus such an index, and `LuJit::run`
//! checks the lengths at every call, so an array may move between calls. (2) The type of the
//! kernels ([`KernelFn`]) is used by no other function of the engine, so a slot that holds
//! anything else traps at the call. (3) Each slot answers a probe call with a tag made for this
//! module before it is used. (4) A table belongs to one thread: a `LuJit` answers "not compiled"
//! on every other one ([`Installed::usable`]). Slots are never freed or changed by the host.
//!
//! **Exactness.** Each multiply-add is `f64x2.relaxed_madd` on lane 0, the instruction of the
//! T1 chains (`fs-lu` tape.rs) and of `fs_libm::fma` in this build; the engine starts only where
//! it is fused (`fs_libm::fma_ready`). Builds without relaxed SIMD have no generator.

use crate::plan::{Arr, Cell, Fin, Init, Kernel, N_ARR, Ref, Stmt};

/// Largest module offered to the host.
const MAX_MODULE_BYTES: usize = 4 << 20;

/// Values kept in locals at a time (`JitOptions::window`): few enough for the 16 vector
/// registers of x86-64 next to the operands of the running cell.
const KEEP: usize = 10;

/// Parameters of a kernel function: the array bases, the pivot bounds, the probe flag.
const P_LO: u32 = N_ARR as u32;
const P_RANGE: u32 = P_LO + 1;
const P_PROBE: u32 = P_LO + 2;
const NPARAM: u32 = P_LO + 3;
/// Locals: the running accumulator, the result as `f64`, then `KEEP` kept values.
const L_ACC: u32 = NPARAM;
const L_KEEP: u32 = NPARAM + 1;
const L_VAL: u32 = L_KEEP + KEEP as u32;

/// What was emitted for one kernel.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Emitted {
    pub code_bytes: usize,
    pub code_hash: u64,
    pub chunks: usize,
    pub fma: usize,
    pub loads: usize,
    pub forwarded: usize,
}

/// Unsigned LEB128 of the module format (also for the expression modules of fs-exprjit).
pub fn uleb(o: &mut Vec<u8>, mut x: u32) {
    while x >= 0x80 {
        o.push(x as u8 | 0x80);
        x >>= 7;
    }
    o.push(x as u8);
}

/// Signed LEB128 (`i32.const`).
pub fn sleb(o: &mut Vec<u8>, mut x: i32) {
    loop {
        let b = (x & 0x7f) as u8;
        x >>= 7;
        if (x == 0 && b & 0x40 == 0) || (x == -1 && b & 0x40 != 0) {
            o.push(b);
            return;
        }
        o.push(b | 0x80);
    }
}

/// A length-prefixed name.
pub fn name(o: &mut Vec<u8>, s: &str) {
    uleb(o, s.len() as u32);
    o.extend_from_slice(s.as_bytes());
}

/// Section `id` with the contents `body`.
pub fn section(m: &mut Vec<u8>, id: u8, body: &[u8]) {
    m.push(id);
    uleb(m, body.len() as u32);
    m.extend_from_slice(body);
}

/// The import of the engine's memory (`e.m`), of the kind this build has.
pub fn import_memory(o: &mut Vec<u8>) {
    name(o, "e");
    name(o, "m");
    if cfg!(target_feature = "atomics") {
        o.extend([2, 3, 1]); // shared memory, at least 1 page, at most 4 GiB
        uleb(o, 65536);
    } else {
        o.extend([2, 0, 1]);
    }
}

/// Emits the statements of one chunk.
struct Fx<'a> {
    o: Vec<u8>,
    /// First number of each array in the numbering of all cells.
    first: &'a [usize; N_ARR],
    /// Per cell: the local that holds its value, or 0.
    held: &'a mut [u32],
    free: Vec<u32>,
    /// Per access in program order: whether the next access of the same cell is a read inside
    /// the window.
    keep: std::vec::IntoIter<bool>,
    st: Emitted,
}

/// The accesses of a cell in the order the code performs them: (cell, is a write).
fn accesses(c: &Cell, f: &mut impl FnMut(Ref, bool)) {
    if let Init::Load(r) = c.init {
        f(r, false);
    }
    for &(l, u) in &c.pairs {
        f(l, false);
        f(u, false);
    }
    if let Fin::Sub(Some(a)) | Fin::Pivot { a: Some(a), .. } | Fin::Lower { a: Some(a), .. } = c.fin
    {
        f(a, false);
    }
    if let Fin::Lower { rp, .. } = c.fin {
        f(rp, false);
    }
    f(c.dst, true);
}

impl Fx<'_> {
    fn op(&mut self, b: &[u8]) {
        self.o.extend_from_slice(b);
    }
    fn get(&mut self, l: u32) {
        self.o.push(0x20);
        uleb(&mut self.o, l);
    }
    fn set(&mut self, l: u32) {
        self.o.push(0x21);
        uleb(&mut self.o, l);
    }
    fn tee(&mut self, l: u32) {
        self.o.push(0x22);
        uleb(&mut self.o, l);
    }
    fn offset(&mut self, r: Ref) {
        // `compile` rejects arrays of 2 GiB and more, `plan::validate` indices past their end
        uleb(&mut self.o, r.idx * 8);
    }
    fn cell_no(&self, r: Ref) -> usize {
        self.first[r.arr as usize] + r.idx as usize
    }
    fn next_kept(&mut self) -> bool {
        self.keep.next().expect("one entry per access")
    }

    /// Push the value of `r` in lane 0 of a `v128` (lane 1: +0.0 or the leftover of an earlier
    /// operation, never looked at).
    fn read(&mut self, r: Ref) {
        let (n, keep) = (self.cell_no(r), self.next_kept());
        let h = self.held[n];
        if h != 0 {
            self.get(h);
            self.st.forwarded += 1;
            if !keep {
                self.held[n] = 0;
                self.free.push(h);
            }
            return;
        }
        self.get(r.arr as u32);
        self.op(&[0xfd, 0x5d, 3]); // v128.load64_zero align=8
        self.offset(r);
        self.st.loads += 1;
        if keep && let Some(l) = self.free.pop() {
            self.held[n] = l;
            self.tee(l);
        }
    }

    fn zero(&mut self) {
        self.op(&[0xfd, 0x0c]); // v128.const 0
        self.op(&[0; 16]);
    }

    /// Store the `v128` on the stack (lane 0) to `r`.
    fn write(&mut self, r: Ref) {
        let (n, keep) = (self.cell_no(r), self.next_kept());
        // an old value is kept only if a read comes before this write, which let go of it
        debug_assert_eq!(self.held[n], 0);
        if keep && let Some(l) = self.free.pop() {
            self.held[n] = l;
            self.tee(l);
        }
        self.op(&[0xfd, 0x21, 0]); // f64x2.extract_lane 0
        self.set(L_VAL);
        self.get(r.arr as u32);
        self.get(L_VAL);
        self.op(&[0x39, 3]); // f64.store align=8
        self.offset(r);
    }

    /// `a - acc`; a fill entry has a = +0.0. Without pairs and with a zero start the result is
    /// `a` itself (`a - (+0.0) == a`).
    fn sub(&mut self, a: Option<Ref>, has_acc: bool) {
        match a {
            Some(a) => self.read(a),
            None => self.zero(),
        }
        if has_acc {
            self.get(L_ACC);
            self.op(&[0xfd, 0xf1, 0x01]); // f64x2.sub
        }
    }

    fn cell(&mut self, c: &Cell) {
        let mut has_acc = false;
        if let Init::Load(r) = c.init {
            self.read(r);
            self.set(L_ACC);
            has_acc = true;
        }
        for &(l, u) in &c.pairs {
            self.read(l);
            self.read(u);
            if has_acc {
                self.get(L_ACC);
            } else {
                self.zero();
            }
            self.op(&[0xfd, 0x87, 0x02]); // f64x2.relaxed_madd
            self.set(L_ACC);
            has_acc = true;
            self.st.fma += 1;
        }
        match c.fin {
            Fin::Acc => {
                if has_acc {
                    self.get(L_ACC);
                } else {
                    self.zero();
                }
            }
            Fin::Sub(a) => self.sub(a, has_acc),
            Fin::Lower { a, rp } => {
                self.sub(a, has_acc);
                self.read(rp);
                self.op(&[0xfd, 0xf2, 0x01]); // f64x2.mul
            }
            Fin::Pivot { a, step } => {
                self.sub(a, has_acc);
                self.op(&[0xfd, 0x21, 0]); // f64x2.extract_lane 0
                self.tee(L_VAL);
                // `piv_bounds`: ok iff bits(|u|) - lo <= range (unsigned)
                self.op(&[0x99, 0xbd]); // f64.abs, i64.reinterpret_f64
                self.get(P_LO);
                self.op(&[0x7d]); // i64.sub
                self.get(P_RANGE);
                self.op(&[0x56, 0x04, 0x40, 0x41]); // i64.gt_u, if, i32.const step + 1
                sleb(&mut self.o, step as i32 + 1);
                self.op(&[0x0f, 0x0b, 0x44]); // return, end, f64.const 1.0
                self.op(&1.0f64.to_le_bytes());
                self.get(L_VAL);
                self.op(&[0xa3, 0xfd, 0x14]); // f64.div, f64x2.splat
            }
        }
        self.write(c.dst);
    }
}

/// Body of the function that runs `st`.
fn chunk_body(
    st: &[Stmt],
    first: &[usize; N_ARR],
    held: &mut [u32],
    next: &mut [u32],
    window: usize,
    total: &mut Emitted,
) -> Vec<u8> {
    // which accesses are followed by a read of the same cell at most `window` ops later
    let mut acc: Vec<(u32, bool, u32)> = Vec::new();
    let mut ops = 0u32;
    for s in st {
        let Stmt::Cell(c) = s;
        accesses(c, &mut |r, w| {
            acc.push(((first[r.arr as usize] + r.idx as usize) as u32, w, ops));
        });
        ops += s.ops() as u32;
    }
    let mut keep = vec![false; acc.len()];
    // `next[cell]`: number + 1 of the following access, 0 = none in this chunk
    for (i, &(n, _, at)) in acc.iter().enumerate().rev() {
        let j = next[n as usize];
        if j != 0 {
            let (_, w, then) = acc[j as usize - 1];
            keep[i] = !w && (then - at) as usize <= window && window > 0;
        }
        next[n as usize] = i as u32 + 1;
    }
    for &(n, ..) in &acc {
        next[n as usize] = 0;
    }
    let mut fx = Fx {
        o: Vec::with_capacity(16 * acc.len() + 64),
        first,
        held,
        free: (0..KEEP as u32).map(|i| L_KEEP + i).collect(),
        keep: keep.into_iter(),
        st: *total,
    };
    fx.o.push(2);
    uleb(&mut fx.o, 1 + KEEP as u32);
    fx.op(&[0x7b, 1, 0x7c]); // v128 locals, one f64
    for s in st {
        let Stmt::Cell(c) = s;
        fx.cell(c);
    }
    // a value is kept only for a later read, which hands its local back
    debug_assert_eq!(fx.free.len(), KEEP);
    fx.op(&[0x41, 0, 0x0b]); // i32.const 0, end
    *total = fx.st;
    fx.o
}

/// The module of the kernels `ks`: export `f<i>` runs kernel `ks[i]` and answers `tags[i]` when
/// called with a probe flag other than 0.
pub(crate) fn emit_module(
    ks: &[(Kernel, Vec<Stmt>)],
    tags: &[i32],
    bounds: &[usize; N_ARR],
    chunk_ops: usize,
    window: usize,
) -> (Vec<u8>, Vec<Emitted>) {
    let mut first = [0usize; N_ARR];
    let mut cells = 0;
    for (f, b) in first.iter_mut().zip(bounds) {
        *f = cells;
        cells += b;
    }
    let (mut held, mut next) = (vec![0u32; cells], vec![0u32; cells]);
    let mut m = vec![0, 0x61, 0x73, 0x6d, 1, 0, 0, 0];
    // type 0: KernelFn
    let mut t = vec![1, 0x60, NPARAM as u8];
    t.extend([0x7f; N_ARR]);
    t.extend([0x7e, 0x7e, 0x7d, 1, 0x7f]);
    section(&mut m, 1, &t);
    let mut imp = vec![1];
    import_memory(&mut imp);
    section(&mut m, 2, &imp);
    // functions 0..ks.len() are the exports, the further chunks follow
    let mut entries: Vec<Vec<u8>> = Vec::new();
    let mut rest: Vec<Vec<u8>> = Vec::new();
    let mut reps = Vec::new();
    for ((_, st), &tag) in ks.iter().zip(tags) {
        let mut rep = Emitted {
            code_hash: crate::FNV_OFFSET,
            ..Default::default()
        };
        // one i32 local (`status`): the parameters go unchanged to every chunk
        let status = NPARAM as u8;
        let mut e = vec![1, 1, 0x7f, 0x20];
        uleb(&mut e, P_PROBE);
        // f32.const 0, f32.ne, if, i32.const tag, return, end
        e.extend([0x43, 0, 0, 0, 0, 0x5c, 0x04, 0x40, 0x41]);
        sleb(&mut e, tag);
        e.extend([0x0f, 0x0b]);
        for rg in crate::chunks(st, chunk_ops) {
            let b = chunk_body(&st[rg], &first, &mut held, &mut next, window, &mut rep);
            rep.code_bytes += b.len();
            rep.code_hash = crate::fnv1a(rep.code_hash, &b);
            rep.chunks += 1;
            for p in 0..NPARAM {
                e.push(0x20);
                uleb(&mut e, p);
            }
            e.push(0x10); // call
            uleb(&mut e, (ks.len() + rest.len()) as u32);
            // tee status, if, get status, return, end
            e.extend([0x22, status, 0x04, 0x40, 0x20, status, 0x0f, 0x0b]);
            rest.push(b);
        }
        e.extend([0x41, 0, 0x0b]);
        entries.push(e);
        reps.push(rep);
    }
    let nfun = entries.len() + rest.len();
    let mut f = Vec::new();
    uleb(&mut f, nfun as u32);
    f.resize(f.len() + nfun, 0);
    section(&mut m, 3, &f);
    let mut ex = Vec::new();
    uleb(&mut ex, ks.len() as u32);
    for i in 0..ks.len() {
        name(&mut ex, &format!("f{i}"));
        ex.push(0);
        uleb(&mut ex, i as u32);
    }
    section(&mut m, 7, &ex);
    let mut code = Vec::new();
    uleb(&mut code, nfun as u32);
    for b in entries.iter().chain(&rest) {
        uleb(&mut code, b.len() as u32);
        code.extend_from_slice(b);
    }
    section(&mut m, 10, &code);
    (m, reps)
}

pub(crate) use host::{Installed, install, thread_can_install};
pub use host::{can_install, install_module, refuse, reset_for_tests, thread};

mod host {
    use super::*;
    use crate::JitError;
    use std::cell::{Cell as StdCell, RefCell};
    use std::fs::File;
    use std::io::{Read, Write};
    use std::sync::atomic::{AtomicU32, Ordering};

    /// Environment variable with the path of the host's compile file.
    const ENV: &str = "FASTSPICE_WASM_JIT";
    /// Modules and bytes per thread and run; beyond them programs stay on T1.
    const MAX_MODULES: u32 = if cfg!(test) { u32::MAX } else { 64 };
    const MAX_TOTAL_BYTES: usize = if cfg!(test) { usize::MAX } else { 32 << 20 };

    /// Type of the generated kernels: array bases (`plan::Arr` order), pivot bounds, probe flag.
    pub(crate) type KernelFn = unsafe extern "C" fn(
        *mut f64,
        *mut f64,
        *mut f64,
        *mut f64,
        *mut f64,
        *mut f64,
        *mut f64,
        u64,
        u64,
        f32,
    ) -> i32;

    /// The host's file, or why there is none.
    enum Host {
        Unknown,
        No,
        Open {
            file: File,
            modules: u32,
            bytes: usize,
        },
    }

    thread_local! {
        static HOST: RefCell<Host> = const { RefCell::new(Host::Unknown) };
        static THREAD: StdCell<u32> = const { StdCell::new(0) };
    }

    /// A number of this thread that no other thread ever has.
    pub fn thread() -> u32 {
        static NEXT: AtomicU32 = AtomicU32::new(1);
        THREAD.with(|t| {
            if t.get() == 0 {
                t.set(NEXT.fetch_add(1, Ordering::Relaxed));
            }
            t.get()
        })
    }

    /// Kernels in the function table of thread `thread`.
    pub(crate) struct Installed {
        thread: u32,
        fns: [Option<KernelFn>; 6],
    }

    impl Installed {
        #[inline(always)]
        pub fn usable(&self) -> bool {
            self.thread == thread()
        }
        #[inline(always)]
        pub fn get(&self, k: Kernel) -> Option<KernelFn> {
            self.fns[k as usize]
        }
    }

    fn unsupported(m: &str) -> JitError {
        JitError::Unsupported(m.into())
    }

    impl Host {
        fn open() -> Host {
            if !cfg!(target_feature = "relaxed-simd") {
                return Host::No;
            }
            match std::env::var_os(ENV) {
                Some(p) if !p.is_empty() => match File::options().read(true).write(true).open(p) {
                    Ok(file) => Host::Open {
                        file,
                        modules: 0,
                        bytes: 0,
                    },
                    Err(_) => Host::No,
                },
                _ => Host::No,
            }
        }
    }

    /// Whether this thread has a host that may still compile something (asked before any work).
    pub(crate) fn thread_can_install() -> bool {
        can_install(MAX_MODULES)
    }

    /// [`thread_can_install`] for a user that may only ask while fewer than `share` modules (of
    /// all users together) were made.
    pub fn can_install(share: u32) -> bool {
        HOST.with_borrow_mut(|h| {
            if matches!(h, Host::Unknown) {
                *h = Host::open();
            }
            match h {
                Host::Open { modules, bytes, .. } => {
                    *modules < MAX_MODULES && *modules < share && *bytes < MAX_TOTAL_BYTES
                }
                _ => false,
            }
        })
    }

    /// The host's functions did not answer as the module's: never ask it again (this thread).
    pub fn refuse() {
        HOST.with_borrow_mut(|h| *h = Host::No);
    }

    /// Forget the counts and refusals of this thread (tests that make hundreds of modules).
    #[doc(hidden)]
    pub fn reset_for_tests() {
        HOST.with_borrow_mut(|h| *h = Host::Unknown);
    }

    /// Have the host compile `module`: the table slot of its export `f0` (the others follow).
    /// A host that refuses once is not asked again by this thread. The caller must probe every
    /// slot with a call through a type no engine function has before it uses it.
    pub fn install_module(module: &[u8]) -> Result<usize, JitError> {
        if module.len() > MAX_MODULE_BYTES {
            return Err(unsupported("module too large"));
        }
        if !thread_can_install() {
            return Err(unsupported("no run-time compiler in this WebAssembly host"));
        }
        let slot = HOST.with_borrow_mut(|h| {
            let Host::Open {
                file,
                modules,
                bytes,
            } = h
            else {
                return None;
            };
            *modules += 1;
            *bytes += module.len();
            let mut a = [0u8; 4];
            let r = file
                .write_all(module)
                .and_then(|()| file.read_exact(&mut a));
            let slot = i32::from_le_bytes(a);
            if r.is_err() || slot <= 0 {
                *h = Host::No;
                return None;
            }
            Some(slot as usize)
        });
        slot.ok_or_else(|| unsupported("the host did not compile the module"))
    }

    /// Have the host compile `module` (one export per kernel of `ks`, probe answers `tags`).
    pub(crate) fn install(
        module: &[u8],
        ks: &[Kernel],
        tags: &[i32],
    ) -> Result<Installed, JitError> {
        let slot = install_module(module)?;
        let mut fns = [None; 6];
        for (i, (&k, &tag)) in ks.iter().zip(tags).enumerate() {
            // SAFETY: on wasm32 a function pointer is an index of the function table, any
            // non-zero value is a valid `fn` representation, and the call checks the entry: an
            // empty one or one of another type traps.
            let f = unsafe { std::mem::transmute::<usize, KernelFn>(slot + i) };
            let z = std::ptr::null_mut();
            // SAFETY: with a probe flag other than 0 the kernel returns its tag and touches no
            // memory; no engine function has this type (module docs), so nothing else can run.
            let got = unsafe { f(z, z, z, z, z, z, z, 0, 0, 1.0) };
            if got != tag {
                refuse();
                return Err(unsupported("the host's functions are not the module's"));
            }
            fns[k as usize] = Some(f);
        }
        Ok(Installed {
            thread: thread(),
            fns,
        })
    }
}

//! In-memory code cache keyed by `program_hash`, and background compilation.
//!
//! A hit requires full structural equality of the program and equal options, not only the hash,
//! so a 64-bit hash collision can never attach code compiled for another program.
//!
//! Background compiles are deduplicated: while one compile of a program is pending, a later
//! request it would satisfy (equal program and options, kernels a subset of the pending ones;
//! the same rule as a cache hit) subscribes to it instead of compiling again. The result (or
//! the error) goes to every subscriber; if the compile thread dies, they all get an error.
//! A compile on the calling thread ([`JitCache::get_or_compile_kernels`], e.g. the forced-T2
//! compile) registers and subscribes the same way.
//!
//! Insertion skips an entry that an equal-or-wider cached entry already covers. The cache is
//! bounded by entries and by approximate bytes ([`LuJit::approx_bytes`]); eviction is
//! oldest first and always keeps the newest entry. Neither changes a result: every attached
//! kernel set is compiled from an equal program with equal options.

use std::collections::HashMap;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};

use crate::{JitError, JitOptions, Kernel, LuJit, ProgramExport};

type Reply = Result<Arc<LuJit>, JitError>;

struct Inner {
    map: HashMap<u64, Vec<Arc<LuJit>>>,
    /// Insertion order for eviction (hash, pointer, approximate bytes).
    order: Vec<(u64, *const LuJit, usize)>,
    /// Sum of the approximate bytes in `order`.
    bytes: usize,
    hits: u64,
    misses: u64,
    /// Background compiles in flight (few: one per distinct program being compiled).
    pending: Vec<PendingCompile>,
    next_id: u64,
    /// Background compiles started (each pending entry counts once).
    bg_compiles: u64,
    /// Compiles started through the cache (background and on the calling thread).
    compiles: u64,
    joined: u64,
    dup_inserts: u64,
    evicted: u64,
}

/// Counters of a [`JitCache`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct JitCacheStats {
    pub entries: usize,
    /// Sum of [`LuJit::approx_bytes`] over the entries.
    pub bytes: usize,
    pub hits: u64,
    pub misses: u64,
    /// Compiler invocations started through the cache (background and on the calling thread).
    pub compiles: u64,
    /// Requests served by subscribing to a compile already running.
    pub joined: u64,
    /// Inserts skipped because an equal-or-wider entry was already cached.
    pub dup_inserts: u64,
    /// Entries evicted by the entry or byte budget.
    pub evicted: u64,
}

/// One in-flight background compile and the requests waiting for it.
struct PendingCompile {
    id: u64,
    prog: Arc<ProgramExport>,
    opts: JitOptions,
    which: Vec<Kernel>,
    subs: Vec<mpsc::Sender<Reply>>,
}

impl PendingCompile {
    fn satisfies(&self, prog: &ProgramExport, opts: &JitOptions, which: &[Kernel]) -> bool {
        self.prog.hash == prog.hash
            && self.opts == *opts
            && which.iter().all(|k| self.which.contains(k))
            && *self.prog == *prog
    }
}

// SAFETY: the raw pointers in `order` are only compared, never dereferenced.
unsafe impl Send for Inner {}

/// Shared, thread-safe cache of compiled programs (across `.step` points and Sims).
pub struct JitCache {
    inner: Mutex<Inner>,
    max_entries: usize,
    max_bytes: usize,
}

impl Default for JitCache {
    fn default() -> Self {
        JitCache::new(64)
    }
}

impl JitCache {
    /// Default byte budget of [`JitCache::new`]: 32 entries at the engine's 8 MiB code guard.
    pub const DEFAULT_MAX_BYTES: usize = 256 << 20;

    /// A cache holding at most `max_entries` programs and [`JitCache::DEFAULT_MAX_BYTES`]
    /// (oldest evicted first; an evicted program stays alive while a `Numeric` still holds it).
    pub fn new(max_entries: usize) -> JitCache {
        JitCache::with_budget(max_entries, Self::DEFAULT_MAX_BYTES)
    }

    /// A cache bounded by `max_entries` entries and `max_bytes` approximate bytes (the newest
    /// entry is always kept, even above the byte budget).
    pub fn with_budget(max_entries: usize, max_bytes: usize) -> JitCache {
        let c = JitCache {
            inner: Mutex::new(Inner {
                map: HashMap::new(),
                order: Vec::new(),
                bytes: 0,
                hits: 0,
                misses: 0,
                pending: Vec::new(),
                next_id: 0,
                bg_compiles: 0,
                compiles: 0,
                joined: 0,
                dup_inserts: 0,
                evicted: 0,
            }),
            max_entries: max_entries.max(1),
            max_bytes,
        };
        // the platform lock may be allocated lazily on first use: take it once here, so the
        // first lookup (from inside a simulation's time loop) does not allocate
        drop(c.lock());
        c
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        // a panic while holding the lock leaves the map consistent (only pushes/removes)
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The compiled program for `prog` with `opts` and all six kernels, if cached.
    pub fn get(&self, prog: &ProgramExport, opts: &JitOptions) -> Option<Arc<LuJit>> {
        self.get_kernels(prog, opts, &Kernel::ALL)
    }

    pub fn insert(&self, j: Arc<LuJit>) {
        let mut g = self.lock();
        self.insert_locked(&mut g, j);
    }

    fn insert_locked(&self, g: &mut Inner, j: Arc<LuJit>) {
        let h = j.program_hash();
        let covered = g.map.get(&h).is_some_and(|v| {
            v.iter().any(|x| {
                Arc::ptr_eq(x, &j)
                    || (x.options() == j.options()
                        && Kernel::ALL.iter().all(|&k| !j.has(k) || x.has(k))
                        && x.prog == j.prog)
            })
        });
        if covered {
            g.dup_inserts += 1;
            return;
        }
        let ptr = Arc::as_ptr(&j);
        let bytes = j.approx_bytes();
        g.map.entry(h).or_default().push(j);
        g.order.push((h, ptr, bytes));
        g.bytes += bytes;
        while g.order.len() > 1 && (g.order.len() > self.max_entries || g.bytes > self.max_bytes) {
            let (h, p, b) = g.order.remove(0);
            g.bytes -= b;
            g.evicted += 1;
            if let Some(v) = g.map.get_mut(&h) {
                v.retain(|x| Arc::as_ptr(x) != p);
                if v.is_empty() {
                    g.map.remove(&h);
                }
            }
        }
    }

    /// Cached or freshly compiled (on the calling thread), all six kernels.
    pub fn get_or_compile(
        &self,
        prog: &ProgramExport,
        opts: &JitOptions,
    ) -> Result<Arc<LuJit>, JitError> {
        self.get_or_compile_kernels(prog, opts, &Kernel::ALL)
    }

    /// (entries, hits, misses).
    pub fn stats(&self) -> (usize, u64, u64) {
        let g = self.lock();
        (g.order.len(), g.hits, g.misses)
    }

    /// All counters.
    pub fn stats_full(&self) -> JitCacheStats {
        let g = self.lock();
        JitCacheStats {
            entries: g.order.len(),
            bytes: g.bytes,
            hits: g.hits,
            misses: g.misses,
            compiles: g.compiles,
            joined: g.joined,
            dup_inserts: g.dup_inserts,
            evicted: g.evicted,
        }
    }

    /// Offer every cached entry with program hash `hash`, options `opts` and at least the
    /// kernels `which` to `take` until it returns true (the caller does the full structural
    /// comparison, e.g. `Numeric::attach_kernels`). Allocation-free, so the core can look up
    /// the cache at reorder points inside the time loop. Returns whether `take` accepted one.
    pub fn offer(
        &self,
        hash: u64,
        opts: &JitOptions,
        which: &[Kernel],
        take: &mut dyn FnMut(&Arc<LuJit>) -> bool,
    ) -> bool {
        let mut g = self.lock();
        let hit = g.map.get(&hash).is_some_and(|v| {
            v.iter()
                .filter(|j| j.options() == opts && which.iter().all(|&k| j.has(k)))
                .any(take)
        });
        if hit {
            g.hits += 1;
        } else {
            g.misses += 1;
        }
        hit
    }

    /// The cached program with at least the kernels `which`, the result of a pending compile
    /// that satisfies the request, or a fresh compile of exactly those kernels on the calling
    /// thread (registered as pending, so equal requests meanwhile subscribe to it).
    pub fn get_or_compile_kernels(
        &self,
        prog: &ProgramExport,
        opts: &JitOptions,
        which: &[Kernel],
    ) -> Result<Arc<LuJit>, JitError> {
        let mut g = self.lock();
        if let Some(j) = Self::lookup_locked(&mut g, prog, opts, which) {
            return Ok(j);
        }
        if let Some(p) = g
            .pending
            .iter_mut()
            .find(|p| p.satisfies(prog, opts, which))
        {
            let (tx, rx) = mpsc::channel();
            p.subs.push(tx);
            g.joined += 1;
            drop(g);
            return BackgroundCompile { rx, done: None }.wait();
        }
        let id = g.next_id;
        g.next_id += 1;
        g.compiles += 1;
        let pa = Arc::new(prog.clone());
        g.pending.push(PendingCompile {
            id,
            prog: pa,
            opts: *opts,
            which: which.to_vec(),
            subs: Vec::new(),
        });
        drop(g);
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            LuJit::compile_kernels(prog, opts, which)
        }));
        match r {
            Ok(r) => {
                let r = r.map(Arc::new);
                self.finish(id, r.clone());
                r
            }
            Err(p) => {
                // resolve the subscribers before unwinding further
                self.finish(id, Err(JitError::Codegen("panic in the compiler".into())));
                std::panic::resume_unwind(p)
            }
        }
    }

    /// [`JitCache::get`] restricted to entries that have the kernels `which`.
    pub fn get_kernels(
        &self,
        prog: &ProgramExport,
        opts: &JitOptions,
        which: &[Kernel],
    ) -> Option<Arc<LuJit>> {
        let mut g = self.lock();
        Self::lookup_locked(&mut g, prog, opts, which)
    }

    fn lookup_locked(
        g: &mut Inner,
        prog: &ProgramExport,
        opts: &JitOptions,
        which: &[Kernel],
    ) -> Option<Arc<LuJit>> {
        let hit = g.map.get(&prog.hash).and_then(|v| {
            v.iter()
                .find(|j| j.options() == opts && which.iter().all(|&k| j.has(k)) && j.prog == *prog)
                .cloned()
        });
        if hit.is_some() {
            g.hits += 1;
        } else {
            g.misses += 1;
        }
        hit
    }

    /// Compile on a background thread (cache hit: completes immediately). The simulation keeps
    /// running on T1 and polls [`BackgroundCompile::poll`] at iteration boundaries.
    pub fn compile_background(
        self: &Arc<Self>,
        prog: ProgramExport,
        opts: JitOptions,
    ) -> BackgroundCompile {
        self.compile_background_kernels(prog, opts, &Kernel::ALL)
    }

    /// [`JitCache::compile_background`] of the kernels `which` (e.g. [`LuJit::TRANSIENT`]).
    /// A request that an in-flight compile satisfies subscribes to it (no second compile).
    pub fn compile_background_kernels(
        self: &Arc<Self>,
        prog: ProgramExport,
        opts: JitOptions,
        which: &[Kernel],
    ) -> BackgroundCompile {
        // a WebAssembly module goes into the function table of the thread that asks for it
        if cfg!(target_family = "wasm") {
            let r = self.get_or_compile_kernels(&prog, &opts, which);
            let (_, rx) = mpsc::channel();
            return BackgroundCompile { rx, done: Some(r) };
        }
        let (tx, rx) = mpsc::channel();
        // lookup, subscribe and registration under one lock: the compile thread inserts the
        // result and removes its pending entry under the same lock, so no request falls between
        let mut g = self.lock();
        if let Some(j) = Self::lookup_locked(&mut g, &prog, &opts, which) {
            drop(g);
            let _ = tx.send(Ok(j));
            return BackgroundCompile { rx, done: None };
        }
        if let Some(p) = g
            .pending
            .iter_mut()
            .find(|p| p.satisfies(&prog, &opts, which))
        {
            p.subs.push(tx);
            g.joined += 1;
            return BackgroundCompile { rx, done: None };
        }
        let id = g.next_id;
        g.next_id += 1;
        g.bg_compiles += 1;
        g.compiles += 1;
        let prog = Arc::new(prog);
        let which = which.to_vec();
        g.pending.push(PendingCompile {
            id,
            prog: prog.clone(),
            opts,
            which: which.clone(),
            subs: vec![tx],
        });
        drop(g);
        let cache = self.clone();
        let spawned = std::thread::Builder::new()
            .name("fs-jit".into())
            .spawn(move || {
                // first statement: from here on every exit (also a panic outside the compiler)
                // resolves the pending entry, so no subscriber waits forever
                let mut guard = Resolve {
                    cache: Some(cache),
                    id,
                };
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    LuJit::compile_kernels(&prog, &opts, &which)
                }));
                let r = match r {
                    Ok(Ok(j)) => Ok(Arc::new(j)),
                    Ok(Err(e)) => Err(e),
                    Err(_) => Err(JitError::Codegen("panic in the compiler".into())),
                };
                guard.finish(r);
            });
        if let Err(e) = spawned {
            // the closure never ran (no guard): resolve here
            self.finish(id, Err(JitError::Unsupported(format!("thread: {e}"))));
        }
        BackgroundCompile { rx, done: None }
    }

    /// End the pending compile `id`: cache a success, then reply to every subscriber.
    fn finish(&self, id: u64, r: Reply) {
        let mut g = self.lock();
        if let Ok(j) = &r {
            self.insert_locked(&mut g, j.clone());
        }
        let subs = match g.pending.iter().position(|p| p.id == id) {
            Some(i) => g.pending.swap_remove(i).subs,
            None => Vec::new(),
        };
        drop(g);
        for s in subs {
            let _ = s.send(r.clone());
        }
    }

    /// Background compiles started so far (deduplicated requests do not count).
    #[cfg(test)]
    pub(crate) fn background_compiles(&self) -> u64 {
        self.lock().bg_compiles
    }
}

/// Resolves a pending compile exactly once: with the result, or with an error if the compile
/// thread unwinds before it has one.
struct Resolve {
    cache: Option<Arc<JitCache>>,
    id: u64,
}

impl Resolve {
    fn finish(&mut self, r: Reply) {
        if let Some(c) = self.cache.take() {
            c.finish(self.id, r);
        }
    }
}

impl Drop for Resolve {
    fn drop(&mut self) {
        self.finish(Err(JitError::Codegen("compile thread vanished".into())));
    }
}

/// A pending background compile.
pub struct BackgroundCompile {
    rx: mpsc::Receiver<Result<Arc<LuJit>, JitError>>,
    done: Option<Result<Arc<LuJit>, JitError>>,
}

impl BackgroundCompile {
    /// Non-blocking: `Some(result)` once the compile finished (returned once; later calls
    /// return the same result again).
    pub fn poll(&mut self) -> Option<Result<Arc<LuJit>, JitError>> {
        if self.done.is_none() {
            match self.rx.try_recv() {
                Ok(r) => self.done = Some(r),
                Err(mpsc::TryRecvError::Empty) => return None,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.done = Some(Err(JitError::Codegen("compile thread vanished".into())))
                }
            }
        }
        self.done.clone()
    }

    /// Block until the compile finished.
    pub fn wait(mut self) -> Result<Arc<LuJit>, JitError> {
        if let Some(r) = self.done.take() {
            return r;
        }
        self.rx
            .recv()
            .unwrap_or_else(|_| Err(JitError::Codegen("compile thread vanished".into())))
    }
}

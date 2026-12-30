//! Code cache keyed by the full program and background compilation on one worker
//! thread per cache. The cache is owned by its user (fs-core lends one per `Sim` or job to the
//! behavioral groups; no process-wide state).
//!
//! A hit requires an equal [`Program::key`] (bitwise structure, immediates by their bits) and
//! equal options, not only an equal hash. Compiles run on a single background thread (FIFO), so
//! the simulation keeps running on the VM and polls [`Pending::poll`] at evaluation boundaries;
//! a panic in the compiler becomes an `Err` (the caller stays on the VM).

use std::collections::HashMap;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};

use fs_expr::Program;

use crate::{ExprJit, JitError, Options};

struct Inner {
    map: HashMap<u64, Vec<Arc<ExprJit>>>,
    order: Vec<(u64, usize)>,
    hits: u64,
    misses: u64,
    compiles: u64,
    compile_ns: u64,
}

type Job = (
    Program,
    Options,
    mpsc::Sender<Result<Arc<ExprJit>, JitError>>,
);

/// Shared cache of compiled programs.
pub struct Cache {
    inner: Mutex<Inner>,
    max_entries: usize,
    worker: Mutex<Option<mpsc::Sender<Job>>>,
}

impl Cache {
    pub fn new(max_entries: usize) -> Cache {
        Cache {
            inner: Mutex::new(Inner {
                map: HashMap::new(),
                order: Vec::new(),
                hits: 0,
                misses: 0,
                compiles: 0,
                compile_ns: 0,
            }),
            max_entries: max_entries.max(1),
            worker: Mutex::new(None),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        // a panic while holding the lock leaves the map consistent (pushes/removes only)
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The compiled code of `p` with `opts`, if cached.
    pub fn get(&self, p: &Program, opts: &Options) -> Option<Arc<ExprJit>> {
        let mut g = self.lock();
        let hit = g.map.get(&p.key_hash()).and_then(|v| {
            v.iter()
                .find(|j| j.options() == opts && j.matches(p))
                .cloned()
        });
        if hit.is_some() {
            g.hits += 1;
        } else {
            g.misses += 1;
        }
        hit
    }

    pub fn insert(&self, j: Arc<ExprJit>) {
        let mut g = self.lock();
        g.compiles += 1;
        g.compile_ns += j.report().compile_ns;
        let h = j.key_hash;
        let id = Arc::as_ptr(&j) as usize;
        g.map.entry(h).or_default().push(j);
        g.order.push((h, id));
        while g.order.len() > self.max_entries {
            let (h, id) = g.order.remove(0);
            if let Some(v) = g.map.get_mut(&h) {
                v.retain(|x| Arc::as_ptr(x) as usize != id);
                if v.is_empty() {
                    g.map.remove(&h);
                }
            }
        }
    }

    /// Cached or freshly compiled on the calling thread.
    pub fn get_or_compile(&self, p: &Program, opts: &Options) -> Result<Arc<ExprJit>, JitError> {
        if let Some(j) = self.get(p, opts) {
            return Ok(j);
        }
        let j = Arc::new(compile_caught(p, opts)?);
        self.insert(j.clone());
        Ok(j)
    }

    /// (entries, hits, misses, compiles, total compile ns).
    pub fn stats(&self) -> (usize, u64, u64, u64, u64) {
        let g = self.lock();
        (g.order.len(), g.hits, g.misses, g.compiles, g.compile_ns)
    }

    /// Compile in the background (cache hit: completes immediately).
    pub fn compile_background(self: &Arc<Self>, p: &Program, opts: Options) -> Pending {
        let (tx, rx) = mpsc::channel();
        // a WebAssembly module goes into the function table of the thread that asks for it
        if cfg!(target_family = "wasm") {
            let done = Some(self.get_or_compile(p, &opts));
            return Pending { rx, done };
        }
        if let Some(j) = self.get(p, &opts) {
            let _ = tx.send(Ok(j));
            return Pending { rx, done: None };
        }
        let mut w = self.worker.lock().unwrap_or_else(|e| e.into_inner());
        if w.is_none() {
            let (jtx, jrx) = mpsc::channel::<Job>();
            // The worker holds the cache weakly: when its last owner drops it, the cache (its
            // code and the job sender) is freed, `recv` fails and the thread ends.
            let weak = Arc::downgrade(self);
            let spawned = std::thread::Builder::new()
                .name("fs-exprjit".into())
                .spawn(move || {
                    while let Ok((p, opts, reply)) = jrx.recv() {
                        let r = match weak.upgrade() {
                            // an equal program may have been compiled meanwhile
                            Some(cache) => match cache.get(&p, &opts) {
                                Some(j) => Ok(j),
                                None => compile_caught(&p, &opts).map(|j| {
                                    let j = Arc::new(j);
                                    cache.insert(j.clone());
                                    j
                                }),
                            },
                            None => Err(JitError::Unsupported("cache dropped".into())),
                        };
                        let _ = reply.send(r);
                    }
                });
            match spawned {
                Ok(_) => *w = Some(jtx),
                Err(e) => {
                    let _ = tx.send(Err(JitError::Unsupported(format!("thread: {e}"))));
                    return Pending { rx, done: None };
                }
            }
        }
        let job = (p.clone(), opts, tx);
        // The closure only forwards `send`'s result; its large Err (the unsent job) is consumed here.
        #[allow(clippy::result_large_err)]
        let sent = w.as_ref().map(|s| s.send(job));
        if let Some(Err(mpsc::SendError((_, _, tx)))) = sent {
            *w = None;
            let _ = tx.send(Err(JitError::Unsupported("compile worker gone".into())));
        }
        Pending { rx, done: None }
    }
}

/// Compile with panics caught (a compiler panic is an error, never a crash).
fn compile_caught(p: &Program, opts: &Options) -> Result<ExprJit, JitError> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| ExprJit::compile(p, opts)))
        .unwrap_or_else(|_| Err(JitError::Codegen("panic in the compiler".into())))
}

/// A pending background compile.
pub struct Pending {
    rx: mpsc::Receiver<Result<Arc<ExprJit>, JitError>>,
    done: Option<Result<Arc<ExprJit>, JitError>>,
}

impl Pending {
    /// Non-blocking: `Some(result)` once the compile finished (the same result on later calls).
    pub fn poll(&mut self) -> Option<Result<Arc<ExprJit>, JitError>> {
        if self.done.is_none() {
            match self.rx.try_recv() {
                Ok(r) => self.done = Some(r),
                Err(mpsc::TryRecvError::Empty) => return None,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.done = Some(Err(JitError::Codegen("compile worker vanished".into())))
                }
            }
        }
        self.done.clone()
    }

    /// Block until the compile finished.
    pub fn wait(mut self) -> Result<Arc<ExprJit>, JitError> {
        if let Some(r) = self.done.take() {
            return r;
        }
        self.rx
            .recv()
            .unwrap_or_else(|_| Err(JitError::Codegen("compile worker vanished".into())))
    }
}

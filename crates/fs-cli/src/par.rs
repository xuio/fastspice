//! Ordered parallel execution of independent jobs for `--jobs N`:
//! the `.step` points of a deck, or the decks of a batch.
//!
//! Workers take indices in increasing order; the caller consumes the results **in index
//! order** on its own thread, so everything it writes (`.raw`, `.log`, `.meas`, stats, stderr)
//! is produced exactly as by the serial loop. Jobs share nothing mutable except the code caches
//! (fs-core `JitCaches`, Mutex-protected; a hit requires full structural equality, so their
//! content cannot change a result).
//!
//! Guarantees (each checked by `tests/e2e_jobs.rs` or the unit tests below):
//! - at most `threads` jobs in flight, and at most one in flight beyond the memory budget's
//!   admission rule ([`MemBudget`]);
//! - bounded reorder window: job `i` starts only while `i < consumed + WINDOW_PER_THREAD
//!   x threads`, so at most that many results exist at once (running, or finished and waiting
//!   for an earlier index): a slow early job cannot let the others pile up unconsumed results
//!   outside the budget. The next index the consumer needs is always inside the window, so the
//!   window never blocks progress (no deadlock with the budget: a job waits for the window
//!   before it acquires its lease);
//! - once the consumer stops (the first failing job in index order), no further job starts and
//!   in-flight jobs see their cancel flag (they stop within one Newton iteration, their results
//!   are dropped);
//! - a panic inside a job is caught on its worker and resumed on the caller when the consumer
//!   reaches its index, i.e. at the same point as in the serial loop;
//! - `threads <= 1` (the default) runs the plain serial loop on the caller's thread, without a
//!   cancel flag (so no engine interrupt hook is installed): byte-identical to the code before
//!   `--jobs`.

use std::any::Any;
use std::ops::ControlFlow;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, mpsc};

/// Stack of a worker thread (as fs-py's workers: deep subcircuit/expression recursion).
pub(crate) const STACK: usize = 64 << 20;

/// Reorder window of [`ordered`] per thread: results that may exist at once (in flight plus
/// finished and not yet consumed) = this x threads. 2: a worker can run one job ahead while
/// its previous result waits for an earlier index.
pub const WINDOW_PER_THREAD: usize = 2;

/// A byte budget for the working memory of the jobs in flight. A job is admitted when its
/// estimate fits next to the jobs in flight, or when nothing is in flight (so a job larger than
/// the budget still runs, alone: the budget limits parallelism, it never refuses work). Each job
/// acquires once and holds nothing else while waiting (no hold-and-wait, no deadlock).
#[derive(Debug)]
pub struct MemBudget {
    limit: u64,
    used: Mutex<u64>,
    freed: Condvar,
}

impl MemBudget {
    pub fn new(limit: u64) -> MemBudget {
        MemBudget {
            limit,
            used: Mutex::new(0),
            freed: Condvar::new(),
        }
    }
    pub fn limit(&self) -> u64 {
        self.limit
    }
    /// How many jobs of `each` bytes fit at once (at least 1).
    pub fn fits(&self, each: u64) -> usize {
        (self.limit / each.max(1)).clamp(1, usize::MAX as u64) as usize
    }
    /// Wait until `bytes` fit (see the type), then hold them until the lease drops.
    pub fn acquire(&self, bytes: u64) -> Lease<'_> {
        self.acquire_current(&AtomicU64::new(bytes))
    }
    /// [`MemBudget::acquire`] of the current value of an estimate that may grow while this
    /// waits (re-read at every admission test, so a job admitted after the estimate grew holds
    /// the grown amount). Growth only delays admission: no wakeup is needed for it.
    pub fn acquire_current(&self, bytes: &AtomicU64) -> Lease<'_> {
        let mut u = self.used.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            let b = bytes.load(Ordering::SeqCst);
            if *u == 0 || u.saturating_add(b) <= self.limit {
                *u = u.saturating_add(b);
                return Lease { b: self, bytes: b };
            }
            u = self.freed.wait(u).unwrap_or_else(|e| e.into_inner());
        }
    }
}

/// Bytes held of a [`MemBudget`] (released on drop).
#[derive(Debug)]
pub struct Lease<'a> {
    b: &'a MemBudget,
    bytes: u64,
}

impl Lease<'_> {
    pub fn bytes(&self) -> u64 {
        self.bytes
    }
}

impl Drop for Lease<'_> {
    fn drop(&mut self) {
        let mut u = self.b.used.lock().unwrap_or_else(|e| e.into_inner());
        *u = u.saturating_sub(self.bytes);
        drop(u);
        self.b.freed.notify_all();
    }
}

type Panic = Box<dyn Any + Send + 'static>;

/// The results that arrived ahead of the consumer, in a ring of `min(n, window)` slots
/// (the bookkeeping is bounded by the reorder window, not by the job count). A worker starts
/// index `i` only while `i < consumed + window`, and `consumed` is the consumer's position `at`,
/// so every pending index lies in `at..at + window` and `i % slots` never collides.
struct Reorder<T> {
    slots: Vec<Option<T>>,
}

impl<T> Reorder<T> {
    fn new(n: usize, window: usize) -> Self {
        Reorder {
            slots: (0..n.min(window).max(1)).map(|_| None).collect(),
        }
    }
    fn put(&mut self, i: usize, at: usize, v: T) {
        let len = self.slots.len();
        let slot = &mut self.slots[i % len];
        // loud on a broken window invariant instead of overwriting a result
        assert!(
            i >= at && i - at < len && slot.is_none(),
            "par::ordered: result {i} outside the reorder window ({at}, {len} slots)"
        );
        *slot = Some(v);
    }
    fn take(&mut self, at: usize) -> Option<T> {
        let len = self.slots.len();
        self.slots[at % len].take()
    }
    #[cfg(test)]
    fn capacity(&self) -> usize {
        self.slots.len()
    }
}

/// Run `job(i, cancel)` for `i in 0..n` on up to `threads` threads and hand every result to
/// `consume(i, r)` in index order on the calling thread; `consume` returning `Break` ends the
/// run (later results are dropped). `failed(&r)` marks a result after which no higher index
/// needs to start (the consumer will stop there at the latest). Each job holds the value of
/// `bytes` at its admission of `budget` while it runs (a job may raise `bytes` for the jobs
/// admitted after it, e.g. when its working memory exceeded the estimate). `cancel` is `None`
/// in the serial loop.
pub fn ordered<T: Send>(
    n: usize,
    threads: usize,
    budget: &MemBudget,
    bytes: &AtomicU64,
    job: impl Fn(usize, Option<&AtomicBool>) -> T + Sync,
    failed: impl Fn(&T) -> bool + Sync,
    consume: impl FnMut(usize, T) -> ControlFlow<()>,
) {
    let window = threads.saturating_mul(WINDOW_PER_THREAD);
    ordered_each(
        n,
        (threads, window),
        budget,
        |_| bytes,
        job,
        failed,
        consume,
    );
}

/// [`ordered`] for jobs that differ in size: `bytes(i)` is the estimate of job `i`. A large job
/// that waits for memory cannot starve: the reorder window stops the small ones behind it.
/// `window`: the results that may exist at once.
pub fn ordered_each<'b, T: Send>(
    n: usize,
    (threads, window): (usize, usize),
    budget: &MemBudget,
    bytes: impl Fn(usize) -> &'b AtomicU64 + Sync,
    job: impl Fn(usize, Option<&AtomicBool>) -> T + Sync,
    failed: impl Fn(&T) -> bool + Sync,
    mut consume: impl FnMut(usize, T) -> ControlFlow<()>,
) {
    if threads <= 1 || n <= 1 {
        for i in 0..n {
            if consume(i, job(i, None)).is_break() {
                return;
            }
        }
        return;
    }
    let next = AtomicUsize::new(0);
    // no index >= `stop_at` starts (lowered by a failed job and by the consumer's stop)
    let stop_at = AtomicUsize::new(n);
    let cancel = AtomicBool::new(false);
    // reorder window: the number of results consumed so far, and its wakeup
    let consumed = Mutex::new(0usize);
    let advanced = Condvar::new();
    let mut pending: Reorder<Result<T, Panic>> = Reorder::new(n, window);
    let mut panic: Option<Panic> = None;
    let spawned = std::thread::scope(|s| {
        let (tx, rx) = mpsc::channel::<(usize, Result<T, Panic>)>();
        let (next, stop_at, cancel, job, failed) = (&next, &stop_at, &cancel, &job, &failed);
        let bytes = &bytes;
        let (consumed, advanced) = (&consumed, &advanced);
        let mut spawned = 0;
        for w in 0..threads.min(n) {
            let tx = tx.clone();
            let worker = move || {
                loop {
                    let i = next.fetch_add(1, Ordering::SeqCst);
                    if i >= stop_at.load(Ordering::SeqCst) {
                        break;
                    }
                    // wait for the window (holding nothing): index `consumed` itself is always
                    // inside it; a stop wakes every waiter
                    let mut c = consumed.lock().unwrap_or_else(|e| e.into_inner());
                    while i >= c.saturating_add(window) && i < stop_at.load(Ordering::SeqCst) {
                        c = advanced.wait(c).unwrap_or_else(|e| e.into_inner());
                    }
                    drop(c);
                    if i >= stop_at.load(Ordering::SeqCst) {
                        break;
                    }
                    let lease = budget.acquire_current(bytes(i));
                    if i >= stop_at.load(Ordering::SeqCst) {
                        break;
                    }
                    let r = catch_unwind(AssertUnwindSafe(|| job(i, Some(cancel))));
                    drop(lease);
                    if r.as_ref().is_ok_and(failed) || r.is_err() {
                        stop_at.fetch_min(i + 1, Ordering::SeqCst);
                    }
                    if tx.send((i, r)).is_err() {
                        break;
                    }
                }
            };
            match std::thread::Builder::new()
                .name(format!("fastspice-job-{w}"))
                .stack_size(STACK)
                .spawn_scoped(s, worker)
            {
                Ok(_) => spawned += 1,
                Err(_) => break,
            }
        }
        drop(tx);
        if spawned == 0 {
            return 0;
        }
        let mut at = 0;
        'recv: while at < n {
            // every index below `stop_at` is sent exactly once (a worker that took it either
            // runs it or sees `stop_at` <= it); `stop_at` only drops below n after a failed or
            // panicking job, where the consumer stops at the latest. A closed channel before
            // that is a broken contract (`failed` true without `consume` breaking): loud.
            let Ok((i, r)) = rx.recv() else {
                panic!(
                    "par::ordered: job {at} of {n} never ran (a failed job did not stop the consumer)"
                );
            };
            pending.put(i, at, r);
            while let Some(r) = pending.take(at) {
                let i = at;
                at += 1;
                // a panic of the consumer also stops the workers before it propagates
                let flow = r.and_then(|r| catch_unwind(AssertUnwindSafe(|| consume(i, r))));
                // the result is consumed (dropped): the window moves on
                *consumed.lock().unwrap_or_else(|e| e.into_inner()) = at;
                advanced.notify_all();
                match flow {
                    Ok(ControlFlow::Continue(())) => {}
                    Ok(ControlFlow::Break(())) => break 'recv,
                    Err(p) => {
                        panic = Some(p);
                        break 'recv;
                    }
                }
            }
        }
        // stop: nothing new starts, jobs in flight are cancelled, their results dropped
        stop_at.store(0, Ordering::SeqCst);
        cancel.store(true, Ordering::SeqCst);
        // waiters re-check `stop_at` (taking the lock orders the store before their check)
        drop(consumed.lock().unwrap_or_else(|e| e.into_inner()));
        advanced.notify_all();
        drop(rx);
        spawned
    });
    if let Some(p) = panic {
        resume_unwind(p);
    }
    if spawned == 0 {
        // no thread could be spawned: the serial loop
        for i in 0..n {
            if consume(i, job(i, None)).is_break() {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jobs_of_different_size_share_one_budget() {
        let size = |i: usize| if i % 7 == 3 { 90 } else { 20 };
        let bytes: Vec<AtomicU64> = (0..50).map(|i| AtomicU64::new(size(i))).collect();
        for limit in [1, 50, 100, 1000] {
            let budget = MemBudget::new(limit);
            let (now, most) = (AtomicU64::new(0), AtomicU64::new(0));
            let mut seen = Vec::new();
            ordered_each(
                50,
                (8, 16),
                &budget,
                |i| &bytes[i],
                |i, _| {
                    let u = now.fetch_add(size(i), Ordering::SeqCst) + size(i);
                    most.fetch_max(u, Ordering::SeqCst);
                    std::thread::sleep(std::time::Duration::from_micros(200));
                    now.fetch_sub(size(i), Ordering::SeqCst);
                    i
                },
                |_| false,
                |_, i| {
                    seen.push(i);
                    ControlFlow::Continue(())
                },
            );
            assert_eq!(seen, (0..50).collect::<Vec<_>>());
            // a job larger than the budget runs alone
            assert!(most.into_inner() <= limit.max(90), "{limit}");
        }
    }

    /// The first job ends when all others that the window allows are done; no more of them start.
    #[test]
    fn a_stuck_job_stops_the_others_only_at_the_window() {
        let (done, bytes, mut seen) = (AtomicUsize::new(0), AtomicU64::new(0), Vec::new());
        let nap = |ms| std::thread::sleep(std::time::Duration::from_millis(ms));
        let job = |i: usize, _: Option<&AtomicBool>| {
            while i == 0 && done.load(Ordering::SeqCst) < 39 {
                nap(1);
            }
            if i == 0 {
                nap(50);
                assert_eq!(done.load(Ordering::SeqCst), 39);
            }
            done.fetch_add(1, Ordering::SeqCst);
            i
        };
        let budget = MemBudget::new(u64::MAX);
        ordered_each(
            100,
            (2, 40),
            &budget,
            |_| &bytes,
            job,
            |_| false,
            |_, i| {
                seen.push(i);
                ControlFlow::Continue(())
            },
        );
        assert_eq!(seen, (0..100).collect::<Vec<_>>());
    }

    fn collect(
        n: usize,
        threads: usize,
        stop: Option<usize>,
        budget: u64,
        each: u64,
    ) -> Vec<usize> {
        let b = MemBudget::new(budget);
        let mut seen = vec![];
        ordered(
            n,
            threads,
            &b,
            &AtomicU64::new(each),
            |i, _| {
                // later indices finish first
                std::thread::sleep(std::time::Duration::from_micros(((n - i) * 50) as u64));
                i
            },
            |&i| Some(i) == stop,
            |i, r| {
                assert_eq!(i, r);
                seen.push(r);
                if Some(i) == stop {
                    ControlFlow::Break(())
                } else {
                    ControlFlow::Continue(())
                }
            },
        );
        seen
    }

    #[test]
    fn in_order_for_every_thread_count() {
        for t in [1, 2, 3, 8, 64] {
            assert_eq!(
                collect(40, t, None, u64::MAX, 1),
                (0..40).collect::<Vec<_>>()
            );
            assert_eq!(
                collect(40, t, Some(17), u64::MAX, 1),
                (0..=17).collect::<Vec<_>>()
            );
            // a budget for 2 jobs, and one smaller than a single job (runs alone)
            assert_eq!(collect(20, t, None, 2, 1), (0..20).collect::<Vec<_>>());
            assert_eq!(collect(20, t, Some(5), 1, 10), (0..=5).collect::<Vec<_>>());
        }
        assert!(collect(0, 4, None, 1, 1).is_empty());
    }

    /// A waiting job re-reads a grown estimate: admitted only when the grown amount
    /// fits, and it holds the grown amount (`acquire(load)` would admit it with the old one).
    #[test]
    fn grown_estimate_holds_for_waiting_jobs() {
        let b = MemBudget::new(4);
        let bytes = AtomicU64::new(2);
        let (l1, l2) = (b.acquire_current(&bytes), b.acquire_current(&bytes));
        let got = AtomicU64::new(0);
        std::thread::scope(|s| {
            s.spawn(|| {
                let l = b.acquire_current(&bytes);
                got.store(l.bytes(), Ordering::SeqCst);
            });
            std::thread::sleep(std::time::Duration::from_millis(20));
            assert_eq!(got.load(Ordering::SeqCst), 0, "admitted over the budget");
            bytes.fetch_max(4, Ordering::SeqCst);
            drop(l1);
            std::thread::sleep(std::time::Duration::from_millis(50));
            assert_eq!(
                got.load(Ordering::SeqCst),
                0,
                "admitted with the old estimate"
            );
            drop(l2);
        });
        assert_eq!(got.load(Ordering::SeqCst), 4);
    }

    #[test]
    fn budget_bounds_jobs_in_flight() {
        for (threads, budget, each, want) in [(8, 3, 1, 3), (8, 100, 1, 8), (8, 1, 5, 1)] {
            let b = MemBudget::new(budget);
            let (now, max) = (AtomicU64::new(0), AtomicU64::new(0));
            ordered(
                64,
                threads,
                &b,
                &AtomicU64::new(each),
                |_, _| {
                    let k = now.fetch_add(1, Ordering::SeqCst) + 1;
                    max.fetch_max(k, Ordering::SeqCst);
                    std::thread::sleep(std::time::Duration::from_micros(300));
                    now.fetch_sub(1, Ordering::SeqCst);
                },
                |_| false,
                |_, ()| ControlFlow::Continue(()),
            );
            assert!(
                max.load(Ordering::SeqCst) <= want,
                "{threads} {budget} {each}"
            );
        }
        assert_eq!(MemBudget::new(10).fits(3), 3);
        assert_eq!(MemBudget::new(1).fits(3), 1);
        assert_eq!(MemBudget::new(10).fits(0), 10);
    }

    /// A slow first job while the other workers finish fast later jobs: the results alive
    /// at once (in flight plus finished and unconsumed) stay within the reorder window, and
    /// every result is consumed in order (Codex probe: 20 live with budget 2 before).
    #[test]
    fn reorder_window_bounds_live_results() {
        struct Live<'a>(&'a AtomicUsize);
        impl Drop for Live<'_> {
            fn drop(&mut self) {
                self.0.fetch_sub(1, Ordering::SeqCst);
            }
        }
        for threads in [2, 3, 8] {
            let (live, peak) = (AtomicUsize::new(0), AtomicUsize::new(0));
            let b = MemBudget::new(2);
            let mut seen = vec![];
            ordered(
                40,
                threads,
                &b,
                &AtomicU64::new(1),
                |i, _| {
                    let k = live.fetch_add(1, Ordering::SeqCst) + 1;
                    peak.fetch_max(k, Ordering::SeqCst);
                    if i == 0 {
                        std::thread::sleep(std::time::Duration::from_millis(100));
                    }
                    (i, Live(&live))
                },
                |_| false,
                |i, r| {
                    assert_eq!(i, r.0);
                    seen.push(i);
                    ControlFlow::Continue(())
                },
            );
            assert_eq!(seen, (0..40).collect::<Vec<_>>());
            assert_eq!(live.load(Ordering::SeqCst), 0);
            let p = peak.load(Ordering::SeqCst);
            assert!(p <= WINDOW_PER_THREAD * threads, "{threads}: peak {p}");
        }
    }

    /// A stop (failed job) while workers wait for the window: they wake and end.
    #[test]
    fn stop_wakes_window_waiters() {
        let b = MemBudget::new(u64::MAX);
        let mut seen = vec![];
        ordered(
            100,
            4,
            &b,
            &AtomicU64::new(0),
            |i, _| {
                if i == 0 {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                if i == 2 { Err(i) } else { Ok(i) }
            },
            Result::is_err,
            |i, r| {
                seen.push(i);
                if r.is_err() {
                    ControlFlow::Break(())
                } else {
                    ControlFlow::Continue(())
                }
            },
        );
        assert_eq!(seen, vec![0, 1, 2]);
    }

    #[test]
    fn failure_stops_new_jobs_and_cancels() {
        let started = AtomicUsize::new(0);
        let b = MemBudget::new(u64::MAX);
        let mut last = None;
        ordered(
            1000,
            4,
            &b,
            &AtomicU64::new(0),
            |i, cancel| {
                started.fetch_add(1, Ordering::SeqCst);
                if i == 3 {
                    return Err(i);
                }
                // a long job ends on the cancel flag
                if i > 3 {
                    while !cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
                        std::thread::yield_now();
                    }
                }
                Ok(i)
            },
            Result::is_err,
            |i, r| {
                last = Some(i);
                if r.is_err() {
                    ControlFlow::Break(())
                } else {
                    ControlFlow::Continue(())
                }
            },
        );
        assert_eq!(last, Some(3));
        // indices 0..=3 plus at most the jobs already taken by the other workers
        assert!(started.load(Ordering::SeqCst) <= 4 + 4);
    }

    #[test]
    fn panic_resumes_at_its_index() {
        let b = MemBudget::new(u64::MAX);
        let mut seen = vec![];
        let r = catch_unwind(AssertUnwindSafe(|| {
            ordered(
                50,
                4,
                &b,
                &AtomicU64::new(0),
                |i, _| {
                    if i == 7 {
                        std::panic::resume_unwind(Box::new("boom"));
                    }
                    i
                },
                |_| false,
                |i, _| {
                    seen.push(i);
                    ControlFlow::Continue(())
                },
            )
        }));
        assert_eq!(*r.unwrap_err().downcast::<&str>().unwrap(), "boom");
        assert_eq!(seen, (0..7).collect::<Vec<_>>());
    }

    #[test]
    fn reorder_bookkeeping_is_window_sized() {
        // The slots follow the window, not the job count
        assert_eq!(Reorder::<()>::new(1_000_000, 4).capacity(), 4);
        assert_eq!(Reorder::<()>::new(3, 8).capacity(), 3);
        assert_eq!(Reorder::<()>::new(0, 8).capacity(), 1);
        let mut r = Reorder::new(100, 4);
        for (i, at) in [(2, 0), (3, 0), (0, 0)] {
            r.put(i, at, i);
        }
        assert_eq!((r.take(0), r.take(1)), (Some(0), None));
        r.put(4, 1, 4); // slot of 0, freed
        r.put(1, 1, 1);
        assert_eq!(
            (1..5).map(|i| r.take(i)).collect::<Vec<_>>(),
            [1, 2, 3, 4].map(Some)
        );
        let past = catch_unwind(AssertUnwindSafe(|| Reorder::new(100, 4).put(4, 0, ())));
        assert!(past.is_err(), "an index outside the window must be loud");
    }

    #[test]
    fn a_million_jobs_in_order() {
        // many more jobs than the window: every result arrives once, in order
        let b = MemBudget::new(u64::MAX);
        let mut at = 0usize;
        ordered(
            1_000_000,
            3,
            &b,
            &AtomicU64::new(0),
            |i, _| i,
            |_| false,
            |i, r| {
                assert_eq!((i, r), (at, at));
                at += 1;
                ControlFlow::Continue(())
            },
        );
        assert_eq!(at, 1_000_000);
    }
}

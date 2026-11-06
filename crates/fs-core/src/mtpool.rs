//! MT-1 (single-deck multi-threading): a persistent fork/join team. The only unsafe code of
//! MT-1 lives here, behind one safe entry point, [`Team::run_each`]: member `m` of an `n`-member
//! team gets `&mut items[m]`, every member exactly once per call, and the call returns only
//! after every member finished (also when one of them panicked; the panic is then re-raised on
//! the caller). The caller is member 0; members 1..n are helper threads that spin briefly after
//! a job and then park. Which member does what is fixed by the caller's `items` (never by
//! timing), so results cannot depend on scheduling.
//!
//! Why unsafe: std has no persistent scoped pool (`std::thread::scope` spawns threads per call,
//! ~10 us each, more than a whole parallel device load on many decks). The two unsafe steps are
//! the standard ones of a scoped pool: (1) handing a borrowed job to threads that outlive the
//! borrow (sound because `run` waits for every member before it returns, panics included), and
//! (2) one `&mut` per item from the slice base pointer (sound because each index 0..n is taken by
//! exactly one member per call).
#![allow(unsafe_code)]

use std::cell::UnsafeCell;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// A job with its lifetime erased (see `Team::run`).
type Job = *const (dyn Fn(usize) + Sync + 'static);

#[derive(Clone, Copy)]
struct JobPtr(Job);
// SAFETY: the pointee is `Sync`; the pointer is only dereferenced while `run` keeps it alive.
unsafe impl Send for JobPtr {}

struct Shared {
    epoch: AtomicU64,
    done: AtomicUsize,
    stop: AtomicBool,
    panicked: AtomicBool,
    /// Written by member 0 only while no helper runs a job (all reported `done` for the previous
    /// epoch, or none started), read by a helper only after it observed the next `epoch`
    /// (Release on the bump, Acquire on the load).
    job: UnsafeCell<Option<JobPtr>>,
}

// SAFETY: `job` is accessed under the epoch protocol documented on the field; everything else
// is atomic.
unsafe impl Sync for Shared {}

/// How long an idle helper spins before it parks (performance only; never affects results).
const SPIN: Duration = Duration::from_micros(300);

pub(crate) struct Team {
    n: usize,
    sh: Arc<Shared>,
    hs: Vec<std::thread::JoinHandle<()>>,
}

impl Team {
    /// A team of `n` members (`n - 1` helper threads); `None` when `n < 2` or a thread cannot
    /// be spawned (the caller then runs serially; results are the same).
    pub fn new(n: usize) -> Option<Team> {
        if n < 2 {
            return None;
        }
        let sh = Arc::new(Shared {
            epoch: AtomicU64::new(0),
            done: AtomicUsize::new(0),
            stop: AtomicBool::new(false),
            panicked: AtomicBool::new(false),
            job: UnsafeCell::new(None),
        });
        let mut team = Team {
            n,
            sh: sh.clone(),
            hs: Vec::with_capacity(n - 1),
        };
        for m in 1..n {
            let sh = sh.clone();
            let h = std::thread::Builder::new()
                .name(format!("fs-mt{m}"))
                .spawn(move || helper(&sh, m))
                .ok()?; // `team` drops here: stops and joins the helpers already spawned
            team.hs.push(h);
        }
        Some(team)
    }

    /// The number of members (`>= 2`).
    pub fn members(&self) -> usize {
        self.n
    }

    /// Run `f(&mut items[m])` on member `m` for every `m` in `0..n` (`items.len() == n`);
    /// returns when all are done. A panic in any member is re-raised here after all finished.
    pub fn run_each<T: Send>(&self, items: &mut [T], f: &(dyn Fn(&mut T) + Sync)) {
        assert_eq!(items.len(), self.n, "mt: one item per member");
        let base = ItemPtr(items.as_mut_ptr());
        let g = move |m: usize| {
            let base = base;
            // SAFETY: `run` calls this exactly once for each m in 0..n per call, so each
            // `&mut items[m]` is unique; `items` stays mutably borrowed until `run` returned,
            // which is after every member finished.
            let it = unsafe { &mut *base.0.add(m) };
            f(it)
        };
        self.run(&g);
    }

    fn run(&self, f: &(dyn Fn(usize) + Sync)) {
        // SAFETY: lifetime erasure only. Helpers dereference the pointer between the epoch bump
        // below and their `done` increment; we wait for all `n - 1` increments before returning
        // (also when member 0 panics: its panic is caught first), so `f` outlives every use.
        let p: Job = unsafe {
            std::mem::transmute::<*const (dyn Fn(usize) + Sync + '_), Job>(f as *const _)
        };
        // SAFETY: no helper runs a job now (see `Shared::job`).
        unsafe { *self.sh.job.get() = Some(JobPtr(p)) };
        self.sh.done.store(0, Ordering::Relaxed);
        self.sh.epoch.fetch_add(1, Ordering::Release);
        for h in &self.hs {
            h.thread().unpark();
        }
        let r0 = catch_unwind(AssertUnwindSafe(|| f(0)));
        let want = self.n - 1;
        let t0 = Instant::now();
        let mut k = 0u32;
        while self.sh.done.load(Ordering::Acquire) < want {
            k = k.wrapping_add(1);
            if k % 1024 == 0 && t0.elapsed() > SPIN {
                std::thread::yield_now();
            } else {
                std::hint::spin_loop();
            }
        }
        // SAFETY: every helper finished this epoch.
        unsafe { *self.sh.job.get() = None };
        if let Err(e) = r0 {
            resume_unwind(e);
        }
        if self.sh.panicked.swap(false, Ordering::Relaxed) {
            panic!("mt: a helper thread panicked during a parallel device load");
        }
    }
}

struct ItemPtr<T>(*mut T);
impl<T> Clone for ItemPtr<T> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<T> Copy for ItemPtr<T> {}
// SAFETY: used only by `run_each`, which hands each item to exactly one member (T: Send).
unsafe impl<T: Send> Send for ItemPtr<T> {}
// SAFETY: as above; members never share an item.
unsafe impl<T: Send> Sync for ItemPtr<T> {}

fn helper(sh: &Shared, m: usize) {
    let mut seen = 0u64;
    loop {
        let t0 = Instant::now();
        let mut k = 0u32;
        loop {
            let e = sh.epoch.load(Ordering::Acquire);
            if e != seen {
                seen = e;
                break;
            }
            if sh.stop.load(Ordering::Acquire) {
                return;
            }
            k = k.wrapping_add(1);
            if k % 1024 == 0 && t0.elapsed() > SPIN {
                // `unpark` after the epoch bump makes this return at once (token semantics)
                std::thread::park();
            } else {
                std::hint::spin_loop();
            }
        }
        // SAFETY: we observed the epoch bump (Acquire), so `job` holds this epoch's job, which
        // stays alive until we increment `done` (see `Team::run`).
        let job = unsafe { *sh.job.get() };
        if let Some(JobPtr(p)) = job {
            // SAFETY: as above.
            let f: &(dyn Fn(usize) + Sync) = unsafe { &*p };
            if catch_unwind(AssertUnwindSafe(|| f(m))).is_err() {
                sh.panicked.store(true, Ordering::Relaxed);
            }
        }
        sh.done.fetch_add(1, Ordering::Release);
    }
}

impl Drop for Team {
    fn drop(&mut self) {
        self.sh.stop.store(true, Ordering::Release);
        for h in self.hs.drain(..) {
            h.thread().unpark();
            let _ = h.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Team;

    #[test]
    fn every_member_gets_its_own_item_once() {
        let t = Team::new(4).expect("team");
        let mut v = vec![0u64; 4];
        for round in 1..=1000u64 {
            t.run_each(&mut v, &|x: &mut u64| *x += round);
        }
        assert!(v.iter().all(|&x| x == 1000 * 1001 / 2));
    }

    #[test]
    fn a_helper_panic_is_reraised_after_all_finished() {
        let t = Team::new(3).expect("team");
        let mut v: Vec<usize> = (0..3).collect();
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            t.run_each(&mut v, &|x: &mut usize| {
                if *x == 2 {
                    panic!("boom");
                }
                *x += 10;
            })
        }));
        assert!(r.is_err());
        // the team stays usable
        let mut w = vec![1usize; 3];
        t.run_each(&mut w, &|x: &mut usize| *x *= 2);
        assert_eq!(w, vec![2, 2, 2]);
    }
}

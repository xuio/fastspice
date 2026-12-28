//! Results of long fits, shared by all threads of the process.
//!
//! A run plans its circuit more than once (engine, check mode, log lines, every `.step` point, on
//! several threads) with the same data each time. The first caller of a key computes the result, the
//! others wait for it. A result is a pure function of its key, so who computes it changes nothing.

use std::sync::{Arc, Mutex, OnceLock};

type Slot<T> = Arc<OnceLock<Arc<T>>>;

/// The last [`Memo::new`] results; the oldest goes first.
pub struct Memo<T> {
    most: usize,
    all: Mutex<Vec<(Vec<u64>, Slot<T>)>>,
}

impl<T> Memo<T> {
    pub const fn new(most: usize) -> Memo<T> {
        Memo {
            most,
            all: Mutex::new(Vec::new()),
        }
    }

    /// The result for `key`, which holds every bit that `make` depends on. When `make` unwinds (a
    /// stopped fit) nothing is kept, and one of the waiting callers starts anew.
    pub fn get(&self, key: Vec<u64>, make: impl FnOnce() -> T) -> Arc<T> {
        let slot = {
            // nothing unwinds while the lock is held, so its content is always whole
            let mut all = self.all.lock().unwrap_or_else(|e| e.into_inner());
            match all.iter().find(|(k, _)| *k == key) {
                Some((_, s)) => Arc::clone(s),
                None => {
                    if all.len() >= self.most {
                        // whoever still waits for it holds the slot itself
                        drop(all.remove(0));
                    }
                    let s = Slot::default();
                    all.push((key, Arc::clone(&s)));
                    s
                }
            }
        };
        Arc::clone(slot.get_or_init(|| Arc::new(make())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn computed_once_for_all_threads() {
        let memo: Memo<u64> = Memo::new(4);
        let calls = AtomicUsize::new(0);
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| {
                    let v = memo.get(vec![7], || {
                        calls.fetch_add(1, Ordering::Relaxed);
                        std::thread::sleep(std::time::Duration::from_millis(20));
                        49
                    });
                    assert_eq!(*v, 49);
                });
            }
        });
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn oldest_leaves_and_an_unwound_fit_is_not_kept() {
        let memo: Memo<u64> = Memo::new(2);
        for k in 0..3 {
            assert_eq!(*memo.get(vec![k], || k), k);
        }
        assert_eq!(*memo.get(vec![2], || 99), 2);
        assert_eq!(*memo.get(vec![0], || 99), 99);
        let r = catch_unwind(AssertUnwindSafe(|| {
            memo.get(vec![5], || std::panic::resume_unwind(Box::new(())))
        }));
        assert!(r.is_err());
        assert_eq!(*memo.get(vec![5], || 25), 25);
    }
}

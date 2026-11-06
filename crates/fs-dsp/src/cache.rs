//! A tiny process-wide most-recently-used cache for immutable tables (FFT plans, real-FFT
//! twiddles, window coefficients). Values are computed deterministically from their key, so a
//! hit returns exactly what a fresh computation would: the cache never changes a result.

use std::sync::{Arc, Mutex};

/// Entries kept per cache (most recently used last).
const ENTRIES: usize = 8;

pub(crate) struct Lru<K, V> {
    list: Mutex<Vec<(K, Arc<V>)>>,
}

impl<K: PartialEq + Copy, V> Lru<K, V> {
    pub(crate) const fn new() -> Self {
        Lru {
            list: Mutex::new(Vec::new()),
        }
    }

    /// The cached value of `k`, or `make()` stored as the most recent entry. `make` runs under
    /// the lock (tables are built once even when threads ask for the same key at once).
    pub(crate) fn get_or_insert(&self, k: K, make: impl FnOnce() -> V) -> Arc<V> {
        // a poisoned lock only means a panic elsewhere while it was held; the list stays valid
        let mut l = self.list.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = l.iter().position(|e| e.0 == k) {
            let e = l.remove(i);
            let v = e.1.clone();
            l.push(e);
            return v;
        }
        let v = Arc::new(make());
        if l.len() >= ENTRIES {
            l.remove(0);
        }
        l.push((k, v.clone()));
        v
    }
}

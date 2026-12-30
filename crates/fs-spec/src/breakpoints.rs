//! Breakpoint table semantics.
//!
//! Rules (normative, FSSPEC-1):
//! - The table is sorted ascending and starts as `[0, tstop]`. It always holds at least two
//!   entries and its last entry is `tstop` (the final time is never moved or dropped).
//! - [`BreakTable::set`] ignores non-finite times, times in the past (`time < now`), times within
//!   3 ulps of `now`, and times at or after `tstop`. Otherwise, scanning for the first entry
//!   `bk[i] > time`:
//!   - if `i > 0` and `time - bk[i-1] <= minbreak`: dropped (the earlier point is kept);
//!   - else if `bk[i] - time <= minbreak`: the earlier point wins, `bk[i] = time` (unless `bk[i]`
//!     is the final `tstop` entry, which is kept and the new point dropped);
//!   - else inserted before `bk[i]`.
//!
//!   Consequence: entries are always more than `minbreak` apart, except that `tstop` may be
//!   closer to its predecessor.
//! - [`BreakTable::clear_first`] removes `bk[0]`; with only two entries left it shifts to
//!   `[bk[1], tstop]` (so `bk[0]` and `bk[1]` always exist).
//!
//! The table never allocates while it stays within the capacity given at construction.

use crate::almost_equal_ulps;

#[derive(Clone, Debug)]
pub struct BreakTable {
    bk: Vec<f64>,
    tstop: f64,
    minbreak: f64,
}

impl BreakTable {
    /// `[0, tstop]` with room for `capacity` entries.
    pub fn new(tstop: f64, minbreak: f64, capacity: usize) -> Self {
        let mut bk = Vec::with_capacity(capacity.max(2));
        bk.push(0.0);
        bk.push(tstop);
        BreakTable {
            bk,
            tstop,
            minbreak,
        }
    }

    /// The run starts at `t0` instead of 0 (before any [`BreakTable::set`]).
    pub fn start_at(&mut self, t0: f64) {
        self.bk[0] = t0;
    }

    #[inline]
    pub fn first(&self) -> f64 {
        self.bk[0]
    }

    #[inline]
    pub fn second(&self) -> f64 {
        self.bk[1]
    }

    pub fn as_slice(&self) -> &[f64] {
        &self.bk
    }

    pub fn tstop(&self) -> f64 {
        self.tstop
    }

    pub fn minbreak(&self) -> f64 {
        self.minbreak
    }

    /// Post a breakpoint at `time`, seen from the current time `now`. Returns true if the table
    /// changed.
    pub fn set(&mut self, now: f64, time: f64) -> bool {
        if !time.is_finite() || time < now || almost_equal_ulps(time, now, 3) || time >= self.tstop
        {
            return false;
        }
        let last = self.bk.len() - 1;
        // the first entry > time (the table is non-decreasing and finite, so the binary
        // search finds the same index as a scan from the front)
        let i = self.bk.partition_point(|&b| b <= time);
        if i > last {
            // unreachable: the last entry is tstop > time
            return false;
        }
        if i > 0 && time - self.bk[i - 1] <= self.minbreak {
            return false;
        }
        if self.bk[i] - time <= self.minbreak {
            if i == last {
                return false;
            }
            self.bk[i] = time;
            return true;
        }
        self.bk.insert(i, time);
        true
    }

    /// The final time moves to `tstop`, after the one so far.
    pub fn extend(&mut self, tstop: f64) {
        debug_assert!(tstop >= self.tstop);
        let last = self.bk.len() - 1;
        self.bk[last] = tstop;
        self.tstop = tstop;
    }

    /// Make `self` an exact copy of `other`, reusing `self`'s allocation (no allocation while
    /// `other` fits the capacity).
    pub fn copy_from(&mut self, other: &BreakTable) {
        self.bk.clear();
        self.bk.extend_from_slice(&other.bk);
        self.tstop = other.tstop;
        self.minbreak = other.minbreak;
    }

    /// Remove the first breakpoint.
    pub fn clear_first(&mut self) {
        if self.bk.len() > 2 {
            self.bk.remove(0);
        } else {
            self.bk[0] = self.bk[1];
            self.bk[1] = self.tstop;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extend_moves_the_final_time_only() {
        let mut b = BreakTable::new(10.0, 0.1, 8);
        b.set(0.0, 5.0);
        b.extend(12.0);
        assert_eq!(b.as_slice(), &[0.0, 5.0, 12.0]);
        assert!(b.set(6.0, 11.0));
        assert!(!b.set(6.0, 12.0));
        b.clear_first();
        assert_eq!(b.as_slice(), &[5.0, 11.0, 12.0]);
    }

    #[test]
    fn insert_merge_and_clear() {
        let mut b = BreakTable::new(10.0, 0.1, 8);
        assert!(b.set(0.0, 5.0));
        assert_eq!(b.as_slice(), &[0.0, 5.0, 10.0]);
        // within minbreak before an entry: the earlier point replaces it
        assert!(b.set(0.0, 4.95));
        assert_eq!(b.as_slice(), &[0.0, 4.95, 10.0]);
        // within minbreak after an entry: dropped
        assert!(!b.set(0.0, 5.0));
        // past, at now, beyond tstop, non-finite: ignored
        assert!(!b.set(3.0, 2.0));
        assert!(!b.set(3.0, 3.0));
        assert!(!b.set(3.0, f64::from_bits(3.0f64.to_bits() + 2))); // within 3 ulps
        assert!(!b.set(0.0, 12.0));
        assert!(!b.set(0.0, f64::NAN));
        // near tstop: tstop is kept
        assert!(!b.set(0.0, 9.95));
        assert_eq!(*b.as_slice().last().unwrap(), 10.0);
        b.clear_first();
        assert_eq!(b.as_slice(), &[4.95, 10.0]);
        b.clear_first();
        assert_eq!(b.as_slice(), &[10.0, 10.0]);
        assert_eq!(b.first(), 10.0);
        assert_eq!(b.second(), 10.0);
    }

    /// The original front-to-back scan of `set` (the binary search must agree exactly).
    fn set_linear(b: &mut BreakTable, now: f64, time: f64) -> bool {
        if !time.is_finite() || time < now || almost_equal_ulps(time, now, 3) || time >= b.tstop {
            return false;
        }
        let last = b.bk.len() - 1;
        for i in 0..b.bk.len() {
            if b.bk[i] > time {
                if i > 0 && time - b.bk[i - 1] <= b.minbreak {
                    return false;
                }
                if b.bk[i] - time <= b.minbreak {
                    if i == last {
                        return false;
                    }
                    b.bk[i] = time;
                    return true;
                }
                b.bk.insert(i, time);
                return true;
            }
        }
        false
    }

    #[test]
    fn binary_search_equals_linear_scan() {
        let mut s = 99u64;
        let mut rnd = || {
            s = s
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (s >> 11) as f64 / (1u64 << 53) as f64
        };
        for case in 0..200 {
            let minbreak = [0.0, 1e-4, 1e-2][case % 3];
            let mut a = BreakTable::new(1.0, minbreak, 8);
            let mut b = a.clone();
            let mut now = 0.0;
            for k in 0..300 {
                // duplicates, near-duplicates, past times and clears, like the stepper
                let t = match k % 5 {
                    0 => a.as_slice()[(k / 5) % a.as_slice().len()],
                    1 => a.first() + minbreak * rnd(),
                    _ => now + rnd() * (1.0 - now),
                };
                assert_eq!(a.set(now, t), set_linear(&mut b, now, t));
                assert_eq!(a.as_slice(), b.as_slice());
                if k % 17 == 0 {
                    now = a.first();
                    a.clear_first();
                    b.clear_first();
                }
            }
        }
    }

    #[test]
    fn sorted_after_random_inserts() {
        let mut b = BreakTable::new(1.0, 1e-3, 64);
        let mut s = 12345u64;
        for _ in 0..200 {
            s = s
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let t = (s >> 11) as f64 / (1u64 << 53) as f64;
            b.set(0.0, t);
        }
        let v = b.as_slice();
        assert_eq!(v[0], 0.0);
        assert_eq!(*v.last().unwrap(), 1.0);
        for w in v.windows(2) {
            assert!(w[1] > w[0]);
            assert!(w[1] - w[0] > 1e-3 || w[1] == 1.0 || w[0] == 0.0);
        }
    }
}

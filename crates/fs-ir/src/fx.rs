//! A fast, deterministic hasher for the front end's and planner's internal maps: the
//! multiply-rotate word hash of rustc's `FxHasher`, written out here so no new crate is needed.
//! The std default (SipHash-1-3 with a random key) cost ~3 % of the
//! instructions of a `.step` AC deck (node, instance and expression-pool maps rebuilt at every
//! point).
//!
//! Only for maps whose iteration order never reaches an output: the std maps they replace were
//! randomly seeded per run, so no output can depend on their order. Not DoS resistant: a deck
//! crafted for collisions slows its own load down, it cannot change a result.

use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasherDefault, Hasher};

const K: u64 = 0x517c_c1b7_2722_0a95;

/// rustc's `FxHasher` (64-bit): `h = (h.rotl(5) ^ word) * K` per word.
#[derive(Clone, Copy, Default, Debug)]
pub struct FxHasher {
    h: u64,
}

impl FxHasher {
    #[inline]
    fn add(&mut self, w: u64) {
        self.h = (self.h.rotate_left(5) ^ w).wrapping_mul(K);
    }
}

impl Hasher for FxHasher {
    #[inline]
    fn write(&mut self, mut b: &[u8]) {
        while b.len() >= 8 {
            self.add(u64::from_le_bytes([
                b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
            ]));
            b = &b[8..];
        }
        if b.len() >= 4 {
            self.add(u64::from(u32::from_le_bytes([b[0], b[1], b[2], b[3]])));
            b = &b[4..];
        }
        for &x in b {
            self.add(u64::from(x));
        }
    }
    #[inline]
    fn write_u8(&mut self, i: u8) {
        self.add(u64::from(i));
    }
    #[inline]
    fn write_u16(&mut self, i: u16) {
        self.add(u64::from(i));
    }
    #[inline]
    fn write_u32(&mut self, i: u32) {
        self.add(u64::from(i));
    }
    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.add(i);
    }
    #[inline]
    fn write_usize(&mut self, i: usize) {
        self.add(i as u64);
    }
    #[inline]
    fn finish(&self) -> u64 {
        self.h
    }
}

pub type FxBuild = BuildHasherDefault<FxHasher>;
pub type FxHashMap<K, V> = HashMap<K, V, FxBuild>;
pub type FxHashSet<K> = HashSet<K, FxBuild>;

#[cfg(test)]
mod tests {
    use super::*;
    use std::hash::{BuildHasher, Hash};

    fn h<T: Hash>(t: T) -> u64 {
        FxBuild::default().hash_one(t)
    }

    #[test]
    fn deterministic_and_distinguishing() {
        assert_eq!(h("abc"), h(String::from("abc")));
        assert_ne!(h("abc"), h("abd"));
        assert_ne!(h(("ab", "c")), h(("a", "bc")));
        assert_ne!(h(1u32), h(2u32));
        // every tail length (0..=11 bytes past the 8-byte words)
        let s = "0123456789abcdefghij";
        let hs: HashSet<u64> = (0..=s.len()).map(|n| h(&s[..n])).collect();
        assert_eq!(hs.len(), s.len() + 1);
        let mut m: FxHashMap<String, u32> = FxHashMap::default();
        for i in 0..1000 {
            m.insert(format!("n{i}"), i);
        }
        assert!((0..1000).all(|i| m[&format!("n{i}")] == i));
    }
}

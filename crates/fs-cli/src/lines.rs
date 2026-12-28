//! A global allocator that gives every small heap block cache lines of its own.
//!
//! The engine keeps its hot state in many small heap blocks (a circuit's vectors, the device
//! groups' states). System allocators pack such blocks at 16-byte steps, so blocks of two runs
//! on two threads of one process can lie on one cache line; the threads then take that line
//! from each other at every write, without sharing any data. `run_many` on 4 threads needed
//! 20-25 % more cycles per run than on 4 processes for the same instructions (Apple M4 Pro).
//! With its own lines per block a run costs the same on 1 or 8 threads. Values never depend on
//! where a block lies.
//!
//! Registered by `fs-py` alone, where a batch runs on threads, and only on Apple systems. On Linux
//! (x86-64, glibc) `run_many` gained nothing from it on 1 or 4 threads and took 2-4 % more CPU.
//! The `fastspice` program runs decks and `.step` points on processes, where nothing is shared,
//! and keeps the system allocator: a large deck took 9-10 % more CPU with this one on x86-64
#![allow(unsafe_code)] // an allocator is an unsafe trait

use std::alloc::{GlobalAlloc, Layout, System};

/// The unit no two small blocks share: the line of Apple silicon, and the pair of 64-byte lines
/// x86-64 cores (Intel Macs) prefetch together.
const LINE: usize = 128;
/// Blocks from this size on keep the system's placement: of a large block only the ends can
/// share a line, and the system grows it in place or by moving pages.
const LARGE: usize = 4096;

/// See the module doc. `#[global_allocator] static A: LineAlloc = LineAlloc;`
#[derive(Debug)]
pub struct LineAlloc;

/// The layout the system allocator gets for `l`: a function of `l` alone, so a block is freed
/// with the layout it was allocated with.
fn wide(l: Layout) -> Layout {
    if l.size() >= LARGE {
        return l;
    }
    let size = l.size().next_multiple_of(LINE);
    Layout::from_size_align(size, l.align().max(LINE)).unwrap_or(l)
}

// SAFETY: every block comes from and goes back to `System` with the layout `wide` gives for its
// own layout, which is at least as large and as aligned.
unsafe impl GlobalAlloc for LineAlloc {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        // SAFETY: the caller's contract; `wide` never makes a size zero
        unsafe { System.alloc(wide(l)) }
    }

    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        // SAFETY: as `alloc`
        unsafe { System.alloc_zeroed(wide(l)) }
    }

    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        // SAFETY: `p` was allocated with `wide(l)`
        unsafe { System.dealloc(p, wide(l)) }
    }

    unsafe fn realloc(&self, p: *mut u8, l: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: `new_size` fits the block's alignment (the caller's contract)
        let new = unsafe { Layout::from_size_align_unchecked(new_size, l.align()) };
        let (from, to) = (wide(l), wide(new));
        if from == to {
            // still inside its lines
            return p;
        }
        if from.align() == to.align() {
            // SAFETY: `p` was allocated with `from`; `to` has its alignment and a valid size
            return unsafe { System.realloc(p, from, to.size()) };
        }
        // SAFETY: a new block of the new layout, the common bytes copied, the old block freed
        unsafe {
            let q = System.alloc(to);
            if !q.is_null() {
                std::ptr::copy_nonoverlapping(p, q, l.size().min(new_size));
                System.dealloc(p, from);
            }
            q
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Blocks keep their bytes and alignment through every kind of resize (within the lines,
    /// small, across the large limit both ways, large), and no two small ones share a line.
    #[test]
    fn blocks_keep_their_bytes() {
        let a = LineAlloc;
        let sizes = [1, 8, 120, 128, 129, 1000, 4095, 4096, 5000, 100_000];
        for align in [1, 8, 16, 256] {
            for from in sizes {
                for to in sizes {
                    let l = Layout::from_size_align(from, align).unwrap();
                    let n = Layout::from_size_align(to, align).unwrap();
                    // SAFETY: valid non-zero layouts; every access is inside its block
                    unsafe {
                        let p = a.alloc(l);
                        (0..from).for_each(|i| *p.add(i) = i as u8);
                        let q = a.realloc(p, l, to);
                        assert_eq!(q as usize % align, 0);
                        assert!((0..from.min(to)).all(|i| *q.add(i) == i as u8));
                        a.dealloc(q, n);
                        let z = a.alloc_zeroed(n);
                        assert!((0..to).all(|i| *z.add(i) == 0));
                        a.dealloc(z, n);
                    }
                }
            }
        }
        let l = Layout::new::<u64>();
        // SAFETY: as above
        let v: Vec<*mut u8> = (0..100).map(|_| unsafe { a.alloc(l) }).collect();
        let mut lines: Vec<usize> = v.iter().map(|p| *p as usize / LINE).collect();
        lines.sort_unstable();
        lines.dedup();
        assert_eq!(lines.len(), 100);
        assert!(v.iter().all(|p| *p as usize % LINE == 0));
        // SAFETY: as above
        v.iter().for_each(|p| unsafe { a.dealloc(*p, l) });
    }
}

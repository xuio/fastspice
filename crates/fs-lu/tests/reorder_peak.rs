//! Peak heap of a reorder: a reorder that installs a new program and tape must not
//! hold the previous tape, nor the tape builder's scheduler input, while it builds the new
//! one. Measured with a counting global allocator (this test binary only, one test).
#![allow(unsafe_code)] // the counting allocator

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use fs_lu::mnagen::{self, MnaOpts};
use fs_lu::{Numeric, PivotParams, ReorderOptions, Symbolic, Tier};

struct Counting;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

fn grow(n: usize) {
    let l = LIVE.fetch_add(n, Relaxed) + n;
    PEAK.fetch_max(l, Relaxed);
}

// SAFETY: every call forwards to `System` with the caller's arguments; the counters only
// observe sizes.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(l) };
        if !p.is_null() {
            grow(l.size());
        }
        p
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        let p = unsafe { System.alloc_zeroed(l) };
        if !p.is_null() {
            grow(l.size());
        }
        p
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        unsafe { System.dealloc(p, l) };
        LIVE.fetch_sub(l.size(), Relaxed);
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, new: usize) -> *mut u8 {
        let q = unsafe { System.realloc(p, l, new) };
        if !q.is_null() {
            // a moving realloc holds both blocks for a moment: count the new one first
            grow(new);
            LIVE.fetch_sub(l.size(), Relaxed);
        }
        q
    }
}

#[global_allocator]
static A: Counting = Counting;

/// The heap a reorder holds at its peak above the larger of its start and end state, as a
/// fraction of the bytes the first reorder left installed (program, tape, buffers). Before
/// Before, the previous tape and the scheduler input were alive while the new tape was built.
#[test]
fn reorder_peak_holds_one_tape() {
    let prm = PivotParams::DEFAULT;
    let m = mnagen::mna(&MnaOpts::mixed(1500), 7);
    let sym = Symbolic::analyze(&m.pattern()).expect("analyze");
    let v = m.values(&sym);
    let mut num = Numeric::new(&sym, Tier::Tape);
    let before = LIVE.load(Relaxed);
    // two different forced fallbacks: each reorder installs a program and tape of its own
    let ro = |k: u32| ReorderOptions {
        force_fail_at: Some(k),
        ..Default::default()
    };
    num.reorder_with(&v, prm, ro(0)).expect("reorder 1");
    let installed = LIVE.load(Relaxed).saturating_sub(before);
    let start = LIVE.load(Relaxed);
    PEAK.store(start, Relaxed);
    num.reorder_with(&v, prm, ro(1)).expect("reorder 2");
    let end = LIVE.load(Relaxed);
    let excess = PEAK.load(Relaxed) - start.max(end);
    let ratio = excess as f64 / installed as f64;
    eprintln!(
        "installed {installed} B, start {start}, end {end}, excess {excess} B, ratio {ratio:.3}"
    );
    assert!(
        installed > 1 << 20,
        "matrix too small to measure: {installed} B"
    );
    assert!(
        ratio < BOUND,
        "reorder peak excess {ratio:.3} x the installed bytes (bound {BOUND})"
    );
    // the NEON pairing (aarch64; a no-op flag elsewhere): switching the flag of an unshared
    // tape must not copy it (before, a whole-tape clone)
    let start = LIVE.load(Relaxed);
    PEAK.store(start, Relaxed);
    num.set_tape_neon(true);
    let flip = PEAK.load(Relaxed) - start;
    eprintln!("neon flip: excess {flip} B");
    assert!(
        flip < installed / 100,
        "switching NEON copied {flip} B (installed {installed} B)"
    );
    // and a reorder with it on stays in the bound
    let start = LIVE.load(Relaxed);
    PEAK.store(start, Relaxed);
    num.reorder_with(&v, prm, ro(0)).expect("reorder 3");
    let end = LIVE.load(Relaxed);
    let excess = PEAK.load(Relaxed) - start.max(end);
    let ratio = excess as f64 / installed as f64;
    eprintln!("neon: start {start}, end {end}, excess {excess} B, ratio {ratio:.3}");
    assert!(
        ratio < BOUND,
        "reorder peak excess with NEON {ratio:.3} x the installed bytes (bound {BOUND})"
    );
}

/// The stated bound. Measured (laptop, release, mixed(1500) seed 7): 2.087 before the change
/// (f8b6d93b), 1.321 with the early frees and the exact pair reservation, 0.991 with the old
/// tape and program freed before the new ones are built.
const BOUND: f64 = 1.15;

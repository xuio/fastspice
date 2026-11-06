//! No allocation in the time loop: a counting global allocator (this test
//! binary only) counts allocations of the running thread during `run_tran`. A run 4x as long
//! (4x the points, breakpoints, Newton iterations and rows) must allocate exactly as often as
//! the short one, so every allocation is setup (S1/S2), none per point or iteration. Check mode
//! (T0 and T1 in lockstep) is allocation-free in the time loop too.
#![allow(unsafe_code)] // the counting allocator

mod common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use common::circuits::*;
use common::*;
use fs_core::{ExecTier, PlanOptions, Sim, plan_with};
use fs_ir::Circuit;
use fs_ir::output::RowSink;

thread_local! {
    static COUNT: Cell<u64> = const { Cell::new(0) };
}

struct Counting;

// SAFETY: forwards to the system allocator; only adds a thread-local counter increment
// (const-initialized, so it never allocates itself).
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        COUNT.with(|c| c.set(c.get() + 1));
        // SAFETY: same contract as the caller's.
        unsafe { System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        // SAFETY: same contract as the caller's.
        unsafe { System.dealloc(p, l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        COUNT.with(|c| c.set(c.get() + 1));
        // SAFETY: same contract as the caller's.
        unsafe { System.realloc(p, l, n) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

/// A sink that does not allocate.
#[derive(Default)]
struct Sum {
    rows: u64,
    acc: f64,
}
impl RowSink for Sum {
    fn begin(&mut self, _a: &str, _c: &[String]) {}
    fn row(&mut self, t: f64, v: &[f64]) {
        self.rows += 1;
        self.acc += t + v.iter().sum::<f64>();
    }
    fn end(&mut self) {}
}

fn allocs(c: &Circuit, tier: ExecTier) -> (u64, u64) {
    let p = plan_with(c, &PlanOptions::default(), REG).unwrap();
    let mut sim = Sim::new(&p).unwrap();
    let mut s = Sum::default();
    let before = COUNT.with(|c| c.get());
    sim.run_tran(tier, &mut s).unwrap();
    (COUNT.with(|c| c.get()) - before, s.rows)
}

fn longer(mut c: Circuit, k: f64) -> Circuit {
    for a in &mut c.analyses {
        if let fs_ir::Analysis::Tran { tstop, tmax, .. } = a {
            *tstop *= k;
            // keep the same maximum step so the long run really has more points
            *tmax = Some(*tstop / k / 1024.0);
        }
    }
    c
}

#[test]
fn no_allocation_in_time_loop() {
    let periodic = {
        let mut b = B::new();
        b.v(
            "v1",
            "in",
            "0",
            TWave::Pulse([0.0, 1.0, 1e-6, 1e-7, 1e-7, 2e-6, 5e-6]),
        );
        b.r("r1", "in", "a", 1e3);
        b.diode("d1", "a", "out", 1e-14, 1.0, 1e-12);
        b.cap("c1", "out", "0", 1e-9);
        b.r("r2", "out", "0", 1e4);
        b.tran(0.0, 5e-5, None, false);
        b.build()
    };
    for (name, c) in [
        ("periodic", periodic),
        ("rectifier", rectifier(0.0)),
        ("transformer", transformer()),
    ] {
        for tier in [ExecTier::T0, ExecTier::T1, ExecTier::Check] {
            let (a1, r1) = allocs(&longer(c.clone(), 1.0), tier);
            let (a4, r4) = allocs(&longer(c.clone(), 4.0), tier);
            println!("{name} {tier:?}: {a1} allocations / {r1} rows vs {a4} / {r4}");
            assert!(r4 > 3 * r1, "{name}: the long run must have more rows");
            assert_eq!(
                a1, a4,
                "{name} {tier:?}: allocations grow with the run length"
            );
        }
    }
}

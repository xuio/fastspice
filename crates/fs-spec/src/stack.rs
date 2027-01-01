//! A limit on the stack that reading an expression may use, for programs that use fastspice as a
//! library: a stack overflow ends the whole process, so a circuit nested too deep has to become an
//! error before. Off unless [`within`] sets it (the command line and the Python package do not).
//!
//! The same places look at the time limit of a run ([`until`]): a few nested functions can stand for
//! an expression without end, and there is no step of the simulation yet that could stop.

use std::cell::Cell;
use std::hint::black_box;
use std::time::Instant;

/// What a level of an expression that is built without recursion (the terms of a sum) will take
/// from the stack of those who walk it later, bytes. Measured: 4 KiB in a debug build.
const PER_LEVEL: usize = 8 << 10;

thread_local! {
    /// The lowest address this thread may use; 0: no limit.
    static LOWEST: Cell<usize> = const { Cell::new(0) };
    /// When the work of this thread has to end, and the calls of [`check`] since.
    static END: Cell<Option<Instant>> = const { Cell::new(None) };
    static CALLS: Cell<u32> = const { Cell::new(0) };
}

/// The payload of the unwinding that ends the work after its time.
#[derive(Debug)]
pub struct TooLate;

/// The payload of the unwinding that ends the work beyond the limit (no panic hook runs).
#[derive(Debug)]
pub struct TooDeep;

fn here() -> usize {
    let x = 0u8;
    black_box(std::ptr::from_ref(&x)).addr()
}

/// Unwinds with [`TooDeep`] if this thread has a limit and there is no room below it for `levels`
/// levels of an expression more.
#[inline]
pub fn check(levels: usize) {
    let lowest = LOWEST.get();
    if lowest != 0 && here() < lowest.saturating_add(levels.saturating_mul(PER_LEVEL)) {
        std::panic::resume_unwind(Box::new(TooDeep));
    }
    if let Some(end) = END.get() {
        // (the clock is slow against a level)
        CALLS.set(CALLS.get().wrapping_add(1));
        if CALLS.get() % 256 == 0 && Instant::now() >= end {
            std::panic::resume_unwind(Box::new(TooLate));
        }
    }
}

/// Runs `f`; [`check`] unwinds with [`TooLate`] after `end`. `None`: no limit.
pub fn until<T>(end: Option<Instant>, f: impl FnOnce() -> T) -> T {
    struct Before(Option<Instant>);
    impl Drop for Before {
        fn drop(&mut self) {
            END.set(self.0);
        }
    }
    let _before = Before(END.replace(end));
    f()
}

/// Runs `f`, which may use about `bytes` of the stack of this thread.
pub fn within<T>(bytes: usize, f: impl FnOnce() -> T) -> T {
    struct Before(usize);
    impl Drop for Before {
        fn drop(&mut self) {
            LOWEST.set(self.0);
        }
    }
    let _before = Before(LOWEST.replace(here().saturating_sub(bytes)));
    f()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn down(n: usize) -> usize {
        check(0);
        if n == 0 {
            return 0;
        }
        black_box(down(black_box(n - 1)) + 1)
    }

    #[test]
    fn a_limit_ends_the_work_and_goes_away() {
        let run = |n| std::panic::catch_unwind(|| within(64 << 10, || down(n)));
        assert_eq!(run(10).unwrap(), 10);
        assert!(run(100_000).unwrap_err().is::<TooDeep>());
        let levels = |n| std::panic::catch_unwind(|| within(64 << 10, || check(n)));
        assert!(levels(4).is_ok() && levels(9).is_err());
        // no limit here
        check(usize::MAX);
    }

    #[test]
    fn a_time_limit_ends_the_work_and_goes_away() {
        let end = Instant::now() + std::time::Duration::from_millis(20);
        let work = || {
            loop {
                check(0);
            }
        };
        let r = std::panic::catch_unwind(|| until(Some(end), work));
        assert!(r.unwrap_err().is::<TooLate>() && Instant::now() >= end);
        (0..1000).for_each(|_| check(0));
        until(None, || (0..1000).for_each(|_| check(0)));
    }
}

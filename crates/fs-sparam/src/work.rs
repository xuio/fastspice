//! The work of a long fit: counted, bounded, and ended from outside.
//!
//! Operations are counted, not seconds, so a limit ends the same fit at the same place on every
//! machine and with any number of threads: the threads of [`crate::linalg::each`] add to one
//! integer, and the calling thread compares it with the limit only between such parts. One unit is
//! about one floating-point operation of a QR factorization; other loops count in proportion to
//! the time they take.
//!
//! [`with_stop`] is for library callers (a timeout, Ctrl-C): once the flag is set, the loops of
//! [`crate::linalg`] end early and the calling thread leaves the fit by unwinding with [`Stopped`].
//! No result of an ended loop is ever used. Without a flag and a limit nothing changes.

use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

/// Units of one second on one core, for messages: 5e9 to 9e9 in all parts of fits with 8 to 16
/// conductors on a Ryzen 7 3700X.
pub const PER_SECOND: f64 = 7e9;

/// Unwind payload of a fit that ended because its stop flag was set.
#[derive(Debug)]
pub struct Stopped;

#[derive(Clone, Default)]
struct Meter {
    used: Option<Arc<AtomicU64>>,
    limit: f64,
    /// The limit that counts once there is a usable model ([`usable`]), and the one until then.
    later: f64,
    until: f64,
    stop: Option<Arc<AtomicBool>>,
    /// A thread of `each`: it must not unwind, its caller does.
    helper: bool,
}

thread_local! {
    static METER: RefCell<Meter> = RefCell::new(Meter::default());
}

/// Puts the meter of before back, also when unwinding.
struct Restore(Option<Meter>);

impl Drop for Restore {
    fn drop(&mut self) {
        if let Some(m) = self.0.take() {
            METER.with_borrow_mut(|x| *x = m);
        }
    }
}

fn enter(m: Meter) -> Restore {
    Restore(Some(METER.with_borrow_mut(|x| std::mem::replace(x, m))))
}

/// Runs `f`; its fits end soon after `stop` was set, by unwinding with [`Stopped`].
pub fn with_stop<T>(stop: Arc<AtomicBool>, f: impl FnOnce() -> T) -> T {
    let _back = enter(Meter {
        stop: Some(stop),
        ..METER.with_borrow(Clone::clone)
    });
    f()
}

/// Runs `f` and counts its operations from 0 ([`used`]) for the test [`over`] `limit`.
pub(crate) fn counted<T>(limit: f64, f: impl FnOnce() -> T) -> T {
    let _back = enter(Meter {
        used: Some(Arc::default()),
        limit,
        later: limit,
        until: limit,
        ..METER.with_borrow(Clone::clone)
    });
    let _clock = Clock::start();
    f()
}

/// [`counted`] with a limit that only ends the search for a better model: it counts from [`usable`] on.
pub(crate) fn counted_until_usable<T>(limit: f64, f: impl FnOnce() -> T) -> T {
    counted(0.0, || {
        METER.with_borrow_mut(|m| m.later = limit);
        f()
    })
}

/// There is a model that can be used: from now on the limit counts.
pub(crate) fn usable() {
    METER.with_borrow_mut(|m| m.limit = m.later);
}

/// What there is cannot be used (yet).
pub(crate) fn go_on() {
    METER.with_borrow_mut(|m| m.limit = m.until);
}

/// Runs `f`, for which the limit always counts: nothing depends on its result.
pub(crate) fn optional<T>(f: impl FnOnce() -> T) -> T {
    let m = METER.with_borrow(Clone::clone);
    let _back = enter(Meter {
        limit: m.later,
        until: m.later,
        ..m
    });
    f()
}

/// Runs `f` as a part that may take at most `most` operations, and no more than the limit leaves:
/// inside, [`over`] and [`room`] are about this part, and [`used`] counts from 0. Its operations count
/// for the caller too. Without a count around it `f` runs without a bound.
pub(crate) fn part<T>(most: f64, f: impl FnOnce() -> T) -> T {
    let (count, limit) = METER.with_borrow(|m| (m.used.is_some(), m.limit));
    if !count {
        return f();
    }
    let left = limit - used();
    let bound = if limit > 0.0 && left < most {
        left
    } else {
        most
    };
    let (out, units) = counted(if bound > 1.0 { bound } else { 1.0 }, || {
        let out = f();
        (out, used())
    });
    add(units);
    out
}

/// The meter of this thread for a helper thread, which takes it over with [`Handle::help`].
#[derive(Clone)]
pub(crate) struct Handle(Meter);

pub(crate) fn handle() -> Handle {
    let mut m = METER.with_borrow(Clone::clone);
    m.helper = true;
    Handle(m)
}

impl Handle {
    pub(crate) fn help<T>(self, f: impl FnOnce() -> T) -> T {
        let _back = enter(self.0);
        f()
    }
}

/// Counts operations.
pub(crate) fn add(units: f64) {
    METER.with_borrow(|m| {
        if let Some(u) = &m.used {
            u.fetch_add(units as u64, Ordering::Relaxed);
        }
    });
    Clock::look();
}

/// The operations since [`counted`] began; 0 outside. Exact on the calling thread of `each`.
pub(crate) fn used() -> f64 {
    METER.with_borrow(|m| {
        m.used
            .as_ref()
            .map_or(0.0, |u| u.load(Ordering::Relaxed) as f64)
    })
}

/// Sets the limit of [`counted`] from now on (0 = none).
pub(crate) fn end_at(limit: f64) {
    METER.with_borrow_mut(|m| m.limit = limit);
}

/// The limit is passed. Only for the calling thread of `each`, between its parts.
pub(crate) fn over() -> bool {
    let limit = METER.with_borrow(|m| m.limit);
    limit > 0.0 && used() > limit
}

/// Is there room for a part of this size? If not, the fit counts as over the limit.
pub(crate) fn room(units: f64) -> bool {
    let limit = METER.with_borrow(|m| m.limit);
    if limit > 0.0 && used() + units > limit {
        add(units);
        return false;
    }
    true
}

/// `true` in a helper thread once the stop flag is set: leave the loop, whatever the result. The
/// calling thread unwinds here.
pub(crate) fn stopped() -> bool {
    let (stop, helper) = METER.with_borrow(|m| {
        let stop = m.stop.as_ref().is_some_and(|s| s.load(Ordering::Relaxed));
        (stop, m.helper)
    });
    if stop && !helper {
        std::panic::resume_unwind(Box::new(Stopped));
    }
    stop
}

/// Tells a user at a terminal that a long fit still runs.
struct Clock(bool);

/// The first line comes after this time (s); then the time doubles, up to [`SELDOM`].
const FIRST: f64 = 30.0;
const SELDOM: f64 = 600.0;

thread_local! {
    /// Start of the outermost fit and the time of the next line.
    static CLOCK: Cell<Option<(std::time::Instant, f64)>> = const { Cell::new(None) };
}

impl Clock {
    fn start() -> Clock {
        let first = PROGRESS.get().is_some() && CLOCK.get().is_none();
        if first {
            CLOCK.set(Some((std::time::Instant::now(), FIRST)));
        }
        Clock(first)
    }

    /// Only the thread that began the fit has a clock.
    fn look() {
        if let Some((from, next)) = CLOCK.get() {
            let t = from.elapsed().as_secs_f64();
            if t > next {
                let step = if t < SELDOM { t } else { SELDOM };
                CLOCK.set(Some((from, t + step)));
                if let Some(show) = PROGRESS.get() {
                    show(&format!(
                        "the fit of the .tran model still runs, {} so far (Ctrl-C ends it)",
                        if t < 90.0 {
                            format!("{t:.0} s")
                        } else {
                            format!("{:.0} min", t / 60.0)
                        }
                    ));
                }
            }
        }
    }
}

impl Drop for Clock {
    fn drop(&mut self) {
        if self.0 {
            CLOCK.set(None);
        }
    }
}

static PROGRESS: OnceLock<fn(&str)> = OnceLock::new();

/// Where a program shows that a long fit still runs; set by the command line at a terminal, first call
/// only. The lines come by the clock and are in no log.
pub fn set_progress(show: fn(&str)) {
    let _ = PROGRESS.set(show);
}

static LIVE: OnceLock<fn(&str)> = OnceLock::new();

/// Where a program shows a line at once ([`live`]); set by the command line, first call only.
pub fn set_live(show: fn(&str)) {
    let _ = LIVE.set(show);
}

/// Shows a line about a long fit before it starts. Nothing without [`set_live`]: a library caller
/// finds the line in the notices of the run.
pub fn live(line: &str) {
    if let Some(show) = LIVE.get() {
        show(line);
    }
}

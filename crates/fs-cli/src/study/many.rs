//! Runs of several decks side by side: one list, one pool of workers, one memory budget.
//!
//! [`Study::run_batch`] shares its jobs among the runs of one deck. A test plan has many decks
//! with a few runs each; here a free worker takes the next run of the list, whatever deck it
//! belongs to. The results come in the order of the list for every number of jobs.
//!
//! A deck is opened by the first run that needs it and closed after its last one, so only the
//! decks of the runs in flight are in memory.

use std::ops::ControlFlow;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use super::{RunResult, RunSpec, Study, StudyError, judge, request};
use crate::job::JobError;
use crate::par::{self, MemBudget};

/// Runs at the same time and what they may use.
#[derive(Clone, Copy, Debug)]
pub struct Share<'a> {
    pub jobs: usize,
    /// Memory limit of the runs together, bytes; `None`: no limit.
    pub mem: Option<u64>,
    pub cancel: Option<&'a AtomicBool>,
}

impl Share<'_> {
    fn stopped(&self) -> bool {
        self.cancel.is_some_and(|c| c.load(Ordering::Relaxed))
    }
}

/// `f(i)` for `i` in `0..n` side by side, the results in order. The error of the lowest index
/// counts, whatever finished first.
pub fn each<T: Send, E: Send>(
    n: usize,
    share: Share<'_>,
    f: impl Fn(usize) -> Result<T, E> + Sync,
) -> Result<Vec<T>, E> {
    let mut out = Vec::with_capacity(n);
    let mut error = None;
    par::ordered(
        n,
        share.jobs.max(1),
        &MemBudget::new(u64::MAX),
        &AtomicU64::new(0),
        |i, _| f(i),
        Result::is_err,
        |_, r| match r {
            Ok(v) => {
                out.push(v);
                ControlFlow::Continue(())
            }
            Err(e) => {
                error = Some(e);
                ControlFlow::Break(())
            }
        },
    );
    error.map_or(Ok(out), Err)
}

/// A deck while runs need it.
#[derive(Default)]
struct Slot {
    study: Mutex<Option<Arc<Study>>>,
    /// Runs of the list that have not ended.
    left: AtomicUsize,
}

impl Slot {
    fn get<E>(&self, open: impl FnOnce() -> Result<Study, E>) -> Result<Arc<Study>, E> {
        let mut s = self.study.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(s) = &*s {
            return Ok(s.clone());
        }
        let new = Arc::new(open()?);
        *s = Some(new.clone());
        Ok(new)
    }
}

/// Does the runs `(deck, run)` and hands their results to `sink` in the order of the list;
/// `Break` ends it. `bytes[deck]` is the working memory of one run ([`Study::work_bytes`]),
/// `open(deck)` opens the deck.
pub fn run<E>(
    runs: &[(usize, RunSpec)],
    bytes: &[AtomicU64],
    share: Share<'_>,
    open: impl Fn(usize) -> Result<Study, E> + Sync,
    mut sink: impl FnMut(RunResult) -> ControlFlow<()>,
) -> Result<(), E>
where
    E: From<StudyError> + Send,
{
    let slots: Vec<Slot> = bytes.iter().map(|_| Slot::default()).collect();
    for (d, _) in runs {
        slots[*d].left.fetch_add(1, Ordering::SeqCst);
    }
    let budget = MemBudget::new(share.mem.unwrap_or(u64::MAX));
    let one = |i: usize, stop: Option<&AtomicBool>| -> Result<Option<RunResult>, E> {
        let (d, spec) = &runs[i];
        let stop = || stop.is_some_and(|c| c.load(Ordering::Relaxed)) || share.stopped();
        if stop() {
            return Ok(None);
        }
        let study = slots[*d].get(|| open(*d))?;
        let set = study.check(std::slice::from_ref(spec))?.swap_remove(0);
        let line = request(
            spec.index,
            spec.point,
            study.o.steps_of(spec.index),
            &set,
            &None,
        );
        let mut r = study.on_worker(spec.index, line, &stop);
        if let Some(r) = &mut r {
            judge(&study.o.goals, r);
        }
        Ok(r)
    };
    let mut end = Ok(());
    par::ordered_each(
        runs.len(),
        (
            share.jobs.max(1),
            share.jobs.max(1) * par::WINDOW_PER_THREAD,
        ),
        &budget,
        |i| &bytes[runs[i].0],
        |i, stop| {
            let r = one(i, stop);
            let slot = &slots[runs[i].0];
            if slot.left.fetch_sub(1, Ordering::SeqCst) == 1 {
                *slot.study.lock().unwrap_or_else(|e| e.into_inner()) = None;
            }
            r
        },
        |r| !matches!(r, Ok(Some(_))),
        |_, r| match r {
            Ok(Some(r)) => sink(r),
            Ok(None) => {
                end = Err(StudyError::Job(JobError::Cancelled).into());
                ControlFlow::Break(())
            }
            Err(e) => {
                end = Err(e);
                ControlFlow::Break(())
            }
        },
    );
    end
}

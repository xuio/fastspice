//! Split runs of a stepped deck: the `.step` points of one deck run as
//! separate processes that share no pipe (wasm instances in the browser's Web Workers, which
//! cannot block on each other without SharedArrayBuffer). Three hidden flags:
//! - `--step-count`: prints how many points the deck splits into ([`splits`]); every point is
//!   elaborated once for its errors, none is kept;
//! - `--step-only i`: elaborates and simulates point `i` alone and writes its result to
//!   [`point_file`] with the codec of the step pool's worker protocol
//!   (`steppool::encode_result`);
//! - `--step-merge`: reads every point's file in step order instead of simulating
//!   ([`replay_point`], `StepJobs::replay`) and writes the outputs in the run's normal output
//!   phase, the one `--jobs N` with worker processes uses: `.raw`, `.log`, `.meas`, the raw
//!   stream and a failing point's handling are those of the serial run (a point
//!   depends only on its circuit).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use fs_ir::Circuit;
use fs_out::post::StepOutput;

use crate::engine;
use crate::job::{self, Control, JobError, Opts, Point};
use crate::points::{Points, Reader};
use crate::steppool::{decode_result, encode_result};

pub const STEP_COUNT_FLAG: &str = "--step-count";
pub const STEP_ONLY_FLAG: &str = "--step-only";
pub const STEP_MERGE_FLAG: &str = "--step-merge";

/// The result file of point `i` next to the deck: `<stem>.step-<i>.fspt`.
pub fn point_file(deck: &Path, i: usize) -> PathBuf {
    deck.with_extension(format!("step-{i}.fspt"))
}

/// The number of points a deck with `n` circuits, the first being `c0`, splits into: its `.step`
/// points; 1 when it is not stepped or its points start from each other ([`job::Chain`]) or from
/// one state (`.tran ... then=`).
pub(crate) fn splits(c0: &Circuit, n: usize) -> usize {
    let then = c0.tran_save.as_ref().is_some_and(|s| s.then.is_some());
    if n < 2 || then || job::Chain::of(c0, n).is_some() {
        1
    } else {
        n
    }
}

fn fail(e: JobError) -> i32 {
    eprintln!("fastspice: {}", e.message());
    e.exit_code()
}

/// `--step-count`: prints the deck's [`splits`] on stdout.
pub fn step_count_main(deck: &Path, o: &Opts) -> i32 {
    match Points::load(deck, o, 1, 0, Control::default()) {
        Ok(d) => {
            println!("{}", splits(d.first(), d.len()));
            0
        }
        Err(e) => fail(e),
    }
}

/// Point `i` of the deck and what [`splits`] says; no circuit when `i` is not below that. A
/// point that cannot be made gives the errors of the whole deck, as every other way to run it.
fn one_point<'a>(
    deck: &Path,
    o: &'a Opts,
    i: usize,
) -> Result<(Reader<'a>, usize, Option<Arc<Circuit>>), JobError> {
    let get = || {
        let mut r = Reader::open(deck, o)?;
        let n = splits(r.first(), r.len());
        let c = (n > 1 && i < n).then(|| r.circuit(i)).transpose()?;
        Ok((r, n, c))
    };
    get().map_err(|e| {
        Points::load(deck, o, 1, 0, Control::default())
            .err()
            .unwrap_or(e)
    })
}

/// `--step-only i`: simulates point `i` and writes its result to [`point_file`] (a failed
/// point too: `--step-merge` reports it as the serial run would). With `--raw-stream` the
/// point's rows stream as it runs (a preview: one stepped point, `STEP` index 0; `ERRO` when
/// the deck's rows are not final as they are made). Exit code 0 when the file was written; a
/// point the deck does not have is a usage error.
pub fn step_only_main(deck: &Path, o: &Opts, i: usize) -> i32 {
    let o = job::with_spill_dir(deck, o);
    let hub = match &o.raw_stream {
        Some(t) => match job::open_stream(t) {
            Ok(h) => Some(h),
            Err(e) => return fail(e),
        },
        None => None,
    };
    let stop = |e: JobError| {
        if let Some(h) = &hub {
            h.fail(e.exit_code(), &e.message());
        }
        fail(e)
    };
    let (mut reader, n, circuit) = match one_point(deck, &o, i) {
        Ok(p) => p,
        Err(e) => return stop(e),
    };
    let Some(c) = &circuit else {
        return stop(JobError::Usage(if n < 2 {
            format!("{STEP_ONLY_FLAG} {i}: the deck has no .step points to split")
        } else {
            format!(
                "{STEP_ONLY_FLAG} {i}: the deck has {n} .step points (0..={})",
                n - 1
            )
        }));
    };
    let first = Arc::clone(reader.first());
    let c0 = &*first;
    let caches = engine::Caches::default();
    let _jitstats = engine::JitStatsOnDrop(&caches);
    let plan = job::OutputPlan::new(c0, &o);
    let feed = hub.as_ref().filter(|_| job::rows_live(c0, &plan)).map(|h| {
        h.set_points(vec![job::step_label(&c.step.values)]);
        job::StreamFeed {
            hub: Arc::clone(h),
            job: Arc::new(job::job_spec(c0, &o)),
            stepped: true,
            // the rows go into the point file: always kept
            keep: true,
        }
    });
    let noise = crate::noisecols::of_steps(c0, n, |i| reader.circuit(i), &o);
    let mut r = job::simulate_point_as(
        c,
        &o,
        Control {
            noise: noise.as_deref(),
            ..Control::default()
        },
        plan,
        &caches,
        feed.as_ref().map(|f| (f, 0)),
    );
    if let Some(h) = &hub {
        match (&r, feed.is_some()) {
            (Ok(_), true) => {
                if let Err(m) = h.end() {
                    h.fail(70, &m);
                }
            }
            (Ok(_), false) => h.fail(0, "no live rows for this deck (the merged run has them)"),
            (Err(e), _) => h.fail(e.exit_code(), &e.message()),
        }
    }
    let bytes = match encode_result(&mut r) {
        Ok(b) => b,
        // as the worker protocol: a result that cannot be encoded is the point's internal error
        Err(m) => match encode_result(&mut Err(JobError::Internal(m))) {
            Ok(b) => b,
            Err(m) => return fail(JobError::Internal(m)),
        },
    };
    let p = point_file(deck, i);
    match std::fs::write(&p, bytes) {
        Ok(()) => 0,
        Err(e) => fail(JobError::Io(format!("{}: {e}", p.display()))),
    }
}

/// `--step-merge`: point `i`'s result from its [`point_file`]. A missing or malformed file
/// fails the run loudly (never a silently missing point).
pub(crate) fn replay_point(
    deck: &Path,
    i: usize,
    base: StepOutput,
    spill: Option<(&Path, usize)>,
) -> Result<Point, JobError> {
    let p = point_file(deck, i);
    let bytes = std::fs::read(&p)
        .map_err(|e| JobError::Io(format!("{STEP_MERGE_FLAG}: {}: {e}", p.display())))?;
    decode_result(&bytes, base, spill)
        .map_err(|e| JobError::Internal(format!("{STEP_MERGE_FLAG}: {}: {e}", p.display())))?
}

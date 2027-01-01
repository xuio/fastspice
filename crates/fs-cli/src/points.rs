//! The circuits of a deck's `.step` points, elaborated when they are needed: the
//! deck is read once, a run holds the circuits of the points it is working on and, up to
//! [`KEEP`], those it will need again.
//!
//! - [`Points`]: the parent of a run. It elaborates every point once before anything runs (the
//!   messages and errors of a deck do not depend on how its points run) and remembers of each
//!   what the output needs;
//! - [`Reader`]: a worker process, or a process that runs one point (`stepsplit`). It elaborates
//!   the points it is asked for.

use std::ops::Range;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use fs_front::diag::Diags;
use fs_front::step::PHASE;
use fs_front::{Deck, Diagnostic, Severity, Source};
use fs_ir::transtate::{TranSave, TranState};
use fs_ir::{Analysis, Circuit, SteadyStop, StepPoint};
use fs_out::post::StepOutput;

use crate::job::{self, Control, JobError, Opts, OutputPlan, guarded};
use crate::{engine, par};

/// Circuits kept from the check to the run, in bytes: elaborating a point again costs time only.
pub(crate) const KEEP: u64 = 256 << 20;

/// Fewer points are checked on one thread.
const PARALLEL_FROM: usize = 64;

const FRONT: &str = "the front end (fs-front)";

/// Point `i` again, after its check found no error.
fn circuit(src: &mut Source, i: usize, o: &Opts) -> Result<Arc<Circuit>, JobError> {
    let (mut c, diags) = guarded(FRONT, || src.circuit(i))?;
    if let Some(d) = (diags.list.iter()).find(|d| d.severity >= fs_front::Severity::Unsupported) {
        return Err(JobError::Internal(format!(
            "step point {i}: the circuit differs from its check: {}: {}",
            d.key, d.message
        )));
    }
    job::set_options(&mut c, o)?;
    Ok(Arc::new(c))
}

/// A deck whose points are elaborated one by one, by one thread.
pub(crate) struct Reader<'a> {
    src: Source,
    o: &'a Opts,
    first: Arc<Circuit>,
}

impl<'a> Reader<'a> {
    /// Reads the deck and elaborates its first point.
    pub fn open(deck: &Path, o: &'a Opts) -> Result<Reader<'a>, JobError> {
        let mut src = job::open_source(deck, o)?;
        let d = guarded(FRONT, || {
            let mut diags = src.diagnostics().clone();
            let c = src.circuit_with(0, &mut diags);
            src.deck(vec![Arc::new(c)], diags)
        })?;
        let mut d = job::check_deck_errors(d)?;
        let mut first = d.circuits.swap_remove(0);
        job::set_options(Arc::make_mut(&mut first), o)?;
        Ok(Reader { src, o, first })
    }

    pub fn len(&self) -> usize {
        self.src.points().len()
    }

    pub fn first(&self) -> &Arc<Circuit> {
        &self.first
    }

    pub fn step(&self, i: usize) -> Option<&StepPoint> {
        self.src.points().get(i)
    }

    pub fn circuit(&mut self, i: usize) -> Result<Arc<Circuit>, JobError> {
        match i {
            0 => Ok(Arc::clone(&self.first)),
            _ => circuit(&mut self.src, i, self.o),
        }
    }
}

/// What a run knows of a point.
enum Slot {
    Kept(Arc<Circuit>),
    /// Everything but these is as in the first circuit.
    Values {
        step: StepPoint,
        temp: f64,
        params: Box<[f64]>,
    },
    /// The names differ too.
    Named {
        step: StepPoint,
        base: Box<StepOutput>,
    },
}

impl Slot {
    /// `c` without its circuit.
    fn of(c: Circuit, c0: &Circuit) -> Slot {
        let names = |c: &Circuit| c.params.len();
        let same = names(&c) == names(c0)
            && (c.params.iter().zip(&c0.params)).all(|(a, b)| a.0 == b.0)
            && c.funcs == c0.funcs
            && c.fours == c0.fours
            && c.fras == c0.fras
            && c.hb_tables == c0.hb_tables;
        if same {
            Slot::Values {
                temp: c.temp,
                params: c.params.iter().map(|p| p.1).collect(),
                step: c.step,
            }
        } else {
            Slot::Named {
                base: Box::new(job::point_base(&c)),
                step: c.step,
            }
        }
    }
}

/// The points of a run ([module docs](self)).
pub(crate) struct Points<'a> {
    /// The deck's messages and files; of its circuits only the first point's.
    pub deck: Deck,
    slots: Vec<Slot>,
    /// `None`: every circuit is kept.
    src: Option<Mutex<Source>>,
    o: &'a Opts,
    /// `.tran ... then=`: the deck without its `.step` cards, until [`Points::settle`].
    first_run: Option<Circuit>,
    settled: Option<Settled>,
}

/// The states that the points of `.tran ... then=` start from, one per phase.
struct Settled {
    states: Vec<Arc<TranState>>,
    then: f64,
}

/// The `.tran` of `c` with another length, without what belongs to the start of a run.
fn set_tran(c: &mut Circuit, length: f64) {
    for a in &mut c.analyses {
        if let Analysis::Tran {
            tstop,
            tstart,
            uic,
            startup,
            steady,
            ..
        } = a
        {
            (*tstop, *tstart) = (length, 0.0);
            (*uic, *startup, *steady) = (false, false, SteadyStop::Off);
        }
    }
}

impl Settled {
    /// The circuit of a point starts from its state.
    fn apply(&self, c: &mut Circuit) {
        let phase = c.step.values.iter().find(|v| v.0 == PHASE);
        let state = &self.states[phase.map_or(0, |v| v.1 as usize)];
        set_tran(c, self.then);
        c.tran_start = Some(Arc::clone(state));
        let file = c.step.index == 0 && c.tran_save.as_ref().is_some_and(|s| s.file);
        c.tran_save = file.then(|| TranSave {
            at: Some(0.0),
            file,
            ..TranSave::default()
        });
    }
}

impl<'a> Points<'a> {
    /// [`job::load_run`], with circuits kept up to `keep` bytes. `threads` share the check, which
    /// `ctl` may end before each point.
    pub fn load(
        deck: &Path,
        o: &'a Opts,
        threads: usize,
        keep: u64,
        ctl: Control<'_>,
    ) -> Result<Points<'a>, JobError> {
        Points::of(job::open_source(deck, o)?, o, threads, keep, ctl)
    }

    /// [`Points::load`] of a deck that was read.
    pub fn of(
        mut src: Source,
        o: &'a Opts,
        threads: usize,
        keep: u64,
        ctl: Control<'_>,
    ) -> Result<Points<'a>, JobError> {
        let (d, mut slots) = guarded(FRONT, || check(&mut src, threads, keep, ctl))??;
        let mut deck = job::check_deck_errors(d)?;
        for c in &mut deck.circuits {
            job::set_options(Arc::make_mut(c), o)?;
        }
        let mut all = true;
        for s in &mut slots {
            match s {
                Slot::Kept(_) if o.options.is_empty() => {}
                Slot::Kept(c) => job::set_options(Arc::make_mut(c), o)?,
                _ => all = false,
            }
        }
        slots.insert(0, Slot::Kept(Arc::clone(&deck.circuits[0])));
        let then = (deck.circuits[0].tran_save.as_ref()).is_some_and(|s| s.then.is_some());
        let first_run = if then {
            let d = guarded(FRONT, || {
                let (c, diags) = src.unstepped();
                src.deck(vec![Arc::new(c)], diags)
            })?;
            let mut c = Arc::unwrap_or_clone(job::check_deck_errors(d)?.circuits.swap_remove(0));
            job::set_options(&mut c, o)?;
            Some(c)
        } else {
            None
        };
        let mut p = Points {
            deck,
            slots,
            src: Some(Mutex::new(src)),
            o,
            first_run,
            settled: None,
        };
        if all {
            p.free();
        }
        Ok(p)
    }

    /// The points of a deck that is there with all its circuits.
    pub fn whole(deck: Deck, o: &'a Opts) -> Points<'a> {
        Points {
            slots: deck.circuits.iter().cloned().map(Slot::Kept).collect(),
            deck,
            src: None,
            o,
            first_run: None,
            settled: None,
        }
    }

    /// `.tran ... then=`: runs the deck once without its `.step` cards; all points start from the
    /// state at its end. Nothing for other decks.
    pub fn settle(&mut self, ctl: Control<'_>) -> Result<(), JobError> {
        let Some(mut c) = self.first_run.take() else {
            return Ok(());
        };
        let Some(TranSave {
            then: Some(then),
            phases,
            ..
        }) = c.tran_save.take()
        else {
            return Ok(());
        };
        if let Some(q) = fs_core::before_injection(&c)
            .map_err(|d| JobError::Usage(format!(".tran then=: {}", d.message)))?
        {
            c = q;
        }
        c.tran_save = Some(TranSave::default());
        // only its last state is wanted
        (c.meas, c.fours, c.parts) = (vec![], vec![], vec![]);
        c.savebias.clear();
        c.waves.clear();
        let caches = engine::Caches::default();
        let run = |c: Circuit| {
            let plan = OutputPlan::new(&c, self.o);
            let p = job::simulate_point_as(&Arc::new(c), self.o, ctl, plan, &caches, None)?;
            let state = p.state.clone();
            let state = state.ok_or_else(|| JobError::Internal("the run kept no state".into()))?;
            Ok::<_, JobError>((state, p))
        };
        let (state, mut p) = run(c.clone())?;
        let mut say = p.notes;
        // (the temperatures it settled at; the curves come with the points)
        let heat = |m: &&String| m.trim_start_matches("WARNING: ").starts_with(".heat");
        let told = p.warnings.iter().chain(&p.out.messages).filter(heat);
        say.extend(told.filter(|m| !m.contains(": Zth ")).cloned());
        let beyond = crate::notices::one_beyond(std::iter::once(&mut p.out.messages));
        say.extend(beyond);
        let mut states = vec![Arc::clone(&state)];
        for k in 1..phases {
            let period = p.period.ok_or_else(|| {
                JobError::Usage(
                    ".tran phases=: the settling run ended without a period to spread them over \
                     (give it more time, or a clock)"
                        .into(),
                )
            })?;
            let mut c = c.clone();
            set_tran(&mut c, period * f64::from(k) / f64::from(phases));
            c.tran_start = Some(Arc::clone(&state));
            states.push(run(c)?.0);
        }
        let value = |n: &str| match n {
            "temp" => Some(c.temp),
            _ => c.params.iter().find(|p| p.0 == n).map(|p| p.1),
        };
        let with: Vec<String> = (self.step(0).values.iter())
            .filter_map(|(n, _)| Some(format!("{n}={}", value(n)?)))
            .collect();
        say.push(format!(
            "all points start from the state at {:.6e} s{}{}",
            state.time,
            if phases > 0 {
                format!(" and {} later phases of the period", phases - 1)
            } else {
                String::new()
            },
            if with.is_empty() {
                String::new()
            } else {
                format!(
                    ", settled with {}: stepped values act from there on (without then= every \
                     point settles with its own)",
                    with.join(" ")
                )
            }
        ));
        (self.deck.diagnostics).extend(say.into_iter().map(|message| Diagnostic {
            severity: Severity::Notice,
            key: "fs:tran:then".into(),
            message,
            loc: None,
        }));
        let s = Settled { states, then };
        for c in &mut self.deck.circuits {
            s.apply(Arc::make_mut(c));
        }
        for slot in &mut self.slots {
            if let Slot::Kept(c) = slot {
                s.apply(Arc::make_mut(c));
            }
        }
        self.settled = Some(s);
        Ok(())
    }

    /// The points start from states of this process.
    pub fn settled(&self) -> bool {
        self.settled.is_some()
    }

    /// The text and what was parsed of it; left to the system in a process that ends with the
    /// run ([`job::set_one_shot`]).
    fn free(&mut self) {
        let s = self.src.take();
        if job::one_shot() {
            std::mem::forget(s);
        }
    }

    pub fn len(&self) -> usize {
        self.slots.len()
    }

    pub fn first(&self) -> &Circuit {
        &self.deck.circuits[0]
    }

    pub fn step(&self, i: usize) -> &StepPoint {
        match &self.slots[i] {
            Slot::Kept(c) => &c.step,
            Slot::Values { step, .. } | Slot::Named { step, .. } => step,
        }
    }

    /// [`job::point_base`] of point `i`.
    pub fn base(&self, i: usize) -> StepOutput {
        match &self.slots[i] {
            Slot::Kept(c) => job::point_base(c),
            Slot::Values { step, temp, params } => {
                let c0 = &self.deck.circuits[0];
                job::point_base_of(c0, &step.values, *temp, params.iter().copied())
            }
            Slot::Named { base, .. } => (**base).clone(),
        }
    }

    pub fn circuit(&self, i: usize) -> Result<Arc<Circuit>, JobError> {
        match (&self.slots[i], &self.src) {
            (Slot::Kept(c), _) => Ok(Arc::clone(c)),
            (_, Some(src)) => {
                let mut src = src.lock().unwrap_or_else(|e| e.into_inner());
                let mut c = circuit(&mut src, i, self.o)?;
                if let Some(s) = &self.settled {
                    s.apply(Arc::make_mut(&mut c));
                }
                Ok(c)
            }
            _ => Err(JobError::Internal(format!("step point {i}: no circuit"))),
        }
    }
}

impl Drop for Points<'_> {
    fn drop(&mut self) {
        self.free();
    }
}

/// Elaborates every point: the messages in point order, the first circuit, and the slots of the
/// others.
fn check(
    src: &mut Source,
    threads: usize,
    keep: u64,
    ctl: Control<'_>,
) -> Result<(Deck, Vec<Slot>), JobError> {
    let n = src.points().len();
    let mut diags = src.diagnostics().clone();
    let c0 = src.circuit_with(0, &mut diags);
    let kept = AtomicU64::new(0);
    let part = |src: &mut Source, points: Range<usize>, diags: &mut Diags| -> Vec<Slot> {
        points
            .map(|i| {
                ctl.ask();
                let c = src.circuit_with(i, diags);
                let b = circuit_bytes(&c);
                if keep > 0 && kept.fetch_add(b, Ordering::Relaxed) + b <= keep {
                    Slot::Kept(Arc::new(c))
                } else {
                    Slot::of(c, &c0)
                }
            })
            .collect()
    };
    // the draws of mc() and the like go on from point to point: in order, on one thread
    let threads = if n < PARALLEL_FROM || src.is_random() {
        1
    } else {
        threads
    };
    let each = (n - 1).div_ceil(threads).max(1);
    let mut slots = Vec::with_capacity(n);
    std::thread::scope(|s| {
        let part = &part;
        let others: Vec<_> = (1 + each..n)
            .step_by(each)
            .map(|a| {
                let mut src = src.fork();
                let points = a..n.min(a + each);
                let run = move || {
                    let mut d = Diags::default();
                    guarded(FRONT, || part(&mut src, points, &mut d)).map(|v| (v, d))
                };
                let h = std::thread::Builder::new()
                    .stack_size(par::STACK)
                    .spawn_scoped(s, run);
                (a, h)
            })
            .collect();
        slots.append(&mut part(src, 1..n.min(1 + each), &mut diags));
        for (a, h) in others {
            let r = match h.map(std::thread::ScopedJoinHandle::join) {
                Ok(Ok(r)) => r?,
                // no thread to be had
                _ => {
                    let mut d = Diags::default();
                    (part(src, a..n.min(a + each), &mut d), d)
                }
            };
            slots.extend(r.0);
            diags.absorb(r.1);
        }
        Ok(())
    })?;
    Ok((src.deck(vec![Arc::new(c0)], diags), slots))
}

/// About how much memory a circuit takes.
fn circuit_bytes(c: &Circuit) -> u64 {
    // names, node and parameter lists of an instance; a model card's parameters
    const INSTANCE: usize = 400;
    const MODEL: usize = 4000;
    let b = size_of::<Circuit>()
        + c.instances.len() * (size_of::<fs_ir::Instance>() + INSTANCE)
        + c.unknowns.len() * (size_of::<fs_ir::Unknown>() + 32)
        + c.models.len() * (size_of::<fs_ir::Model>() + MODEL)
        + c.exprs.nodes.len() * (size_of::<fs_ir::ExprNode>() + 16)
        + c.params.len() * 56
        + c.ports.len() * (size_of::<fs_ir::SubcktPort>() + 48)
        + (c.funcs.iter().map(|f| f.body.len() + 120)).sum::<usize>();
    b as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    const DECK: &str = "* many points
.param k=1 q={k*2} off=7
.func f(x) {x*k}
.step param k 1 100 1
V1 in 0 PULSE(0 {k} 0 1u 1u {k*1u} 1m) AC {q}
R1 in out {f(1k)}
D1 out 0 dm
X1 out sub par={k}
.subckt sub a
R1 a b {par*1k}
C1 b 0 {par*1n} Rser={LATE}
.ends
.model dm D(Is={k*1e-15} Bv=50 NOSUCH={k})
.tran 1m
.options reltol=1e-4
.four 1k 5 V(out)
.meas tran m max V(out)
.meas tran p param {k*off}
.end
";

    fn all_ways(name: &str, text: &str, o: &Opts) -> Result<usize, String> {
        let dir = std::env::temp_dir().join(format!("fs-points-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let deck = dir.join("a.net");
        std::fs::write(&deck, text).unwrap();
        // as before: every circuit made in a row, and kept
        let want = job::load_run(&deck, o);
        let mut n = 0;
        for (threads, keep) in [(1, KEEP), (1, 0), (3, 0), (3, 40_000), (3, KEEP)] {
            let what = format!("{name}: {threads} thread(s), {keep} bytes kept");
            let (want, got) = match (
                &want,
                Points::load(&deck, o, threads, keep, Control::default()),
            ) {
                (Ok(w), Ok(g)) => (w, g),
                (Err(w), Err(g)) => {
                    assert_eq!(w.message(), g.message(), "{what}");
                    assert_eq!(w.exit_code(), g.exit_code(), "{what}");
                    continue;
                }
                (w, g) => panic!("{what}: {} but {}", w.is_ok(), g.is_ok()),
            };
            n = want.circuits.len();
            assert_eq!(got.len(), n, "{what}");
            assert_eq!(got.deck.render_diagnostics(), want.render_diagnostics());
            assert_eq!(got.deck.features, want.features, "{what}");
            assert_eq!(got.deck.files, want.files, "{what}");
            assert_eq!(got.src.is_none(), keep == KEEP || n == 1, "{what}");
            // a run takes its points in any order
            for i in (0..n).rev() {
                let w = &want.circuits[i];
                assert_eq!(got.circuit(i).unwrap().to_json(), w.to_json(), "{what} {i}");
                assert_eq!(got.step(i), &w.step, "{what} {i}");
                let (g, w) = (got.base(i), job::point_base(w));
                assert_eq!(format!("{g:?}"), format!("{w:?}"), "{what} {i}");
            }
            // and a worker those it is asked for
            let mut r = Reader::open(&deck, o).map_err(|e| e.message()).unwrap();
            assert_eq!(r.len(), n);
            for i in [n - 1, 0, n / 2] {
                let c = r.circuit(i).unwrap();
                assert_eq!(c.to_json(), want.circuits[i].to_json(), "{what} {i}");
            }
        }
        std::fs::remove_dir_all(&dir).unwrap();
        want.map(|_| n).map_err(|e| e.message())
    }

    #[test]
    fn points_on_demand_are_the_circuits_of_the_whole_load() {
        let o = Opts {
            options: vec![("reltol".into(), 2e-4)],
            ..Opts::default()
        };
        let deck = DECK.replace("{LATE}", "1");
        assert_eq!(all_ways("plain", &deck, &o), Ok(100));
        // the draws of a point follow those of the points before it
        let random = deck.replace("{f(1k)}", "{mc(1k,0.1)}");
        assert_eq!(all_ways("random", &random, &o), Ok(100));
        let nested = deck.replace("k 1 100 1", "k 1 40 1\n.step temp list 0 27 50");
        assert_eq!(all_ways("nested", &nested, &o), Ok(120));
        let single = deck.replace(".step param k 1 100 1\n", "");
        assert_eq!(all_ways("single", &single, &o), Ok(1));
    }

    /// A run makes every point again: its time limit and its cancel cover that too.
    #[test]
    fn a_run_that_is_to_stop_makes_no_more_points() {
        let dir = std::env::temp_dir().join(format!("fs-points-stop-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.net");
        std::fs::write(&path, DECK.replace("{LATE}", "1")).unwrap();
        let o = Opts::default();
        let flag = std::sync::atomic::AtomicBool::new(true);
        let past = Control {
            deadline: Some(std::time::Instant::now()),
            ..Control::default()
        };
        let cancelled = Control {
            cancel: Some(&flag),
            ..Control::default()
        };
        for (threads, keep) in [(1, KEEP), (1, 0), (3, 0)] {
            let r = |ctl| Points::load(&path, &o, threads, keep, ctl).map(|p| p.len());
            assert!(r(Control::default()).is_ok_and(|n| n > PARALLEL_FROM));
            assert!(matches!(r(past), Err(JobError::Timeout(_))), "{threads}");
            assert!(matches!(r(cancelled), Err(JobError::Cancelled)));
        }
        let mut src = job::open_source(&path, &o).unwrap();
        let mut r = |ctl| job::source_run_in(&mut src, &Default::default(), None, &o, ctl);
        assert!(matches!(r(past), Err(JobError::Timeout(_))));
        assert!(matches!(r(cancelled), Err(JobError::Cancelled)));
        assert!(r(Control::default()).is_ok());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_error_in_a_late_point_is_reported_before_the_run() {
        let o = Opts::default();
        // a negative base from point 91 on
        let deck = DECK.replace("{LATE}", "{(90.5-par)**0.5}");
        let r = all_ways("late", &deck, &o);
        assert!(
            r.as_ref().is_err_and(|m| m.contains("negative base")),
            "{r:?}"
        );
        let bad = Opts {
            options: vec![("method".into(), 7.0)],
            ..Opts::default()
        };
        let r = all_ways("option", &DECK.replace("{LATE}", "1"), &bad);
        assert!(r.is_err(), "{r:?}");
    }
}

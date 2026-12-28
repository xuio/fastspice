//! The circuits of a deck's `.step` points, elaborated when they are needed: the
//! deck is read once, a run holds the circuits of the points it is working on and, up to
//! [`KEEP`], those it will need again.
//!
//! - [`Points`]: the parent of a run. It elaborates every point once before anything runs (the
//!   messages and errors of a deck do not depend on how its points run) and remembers of each
//!   what the output needs;
//! - [`Reader`]: a worker process. It elaborates the points it is asked for.

use std::ops::Range;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use fs_front::diag::Diags;
use fs_front::{Deck, Source};
use fs_ir::{Circuit, StepPoint};
use fs_out::post::StepOutput;

use crate::job::{self, JobError, Opts, guarded};
use crate::par;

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
            && c.fras == c0.fras;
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
}

impl<'a> Points<'a> {
    /// [`job::load_run`], with circuits kept up to `keep` bytes. `threads` share the check.
    pub fn load(
        deck: &Path,
        o: &'a Opts,
        threads: usize,
        keep: u64,
    ) -> Result<Points<'a>, JobError> {
        let mut src = job::open_source(deck, o)?;
        let (d, mut slots) = guarded(FRONT, || check(&mut src, threads, keep))??;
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
        let mut p = Points {
            deck,
            slots,
            src: Some(Mutex::new(src)),
            o,
        };
        if all {
            p.free();
        }
        Ok(p)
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
                circuit(&mut src, i, self.o)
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
fn check(src: &mut Source, threads: usize, keep: u64) -> Result<(Deck, Vec<Slot>), JobError> {
    let n = src.points().len();
    let mut diags = src.diagnostics().clone();
    let c0 = src.circuit_with(0, &mut diags);
    let kept = AtomicU64::new(0);
    let part = |src: &mut Source, points: Range<usize>, diags: &mut Diags| -> Vec<Slot> {
        points
            .map(|i| {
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
            let (want, got) = match (&want, Points::load(&deck, o, threads, keep)) {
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

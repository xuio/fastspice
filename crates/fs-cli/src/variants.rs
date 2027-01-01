//! Transient runs that start from one saved state: the Rust half of `fastspice.settle`.
//!
//! [`Settled::settle`] runs a deck to its steady state (or a given time) and keeps the state;
//! [`Settled::run`] goes on from it with other values, from any number of threads. A run starts
//! only after the settling run has ended, from the stored object, and does not change it: the
//! results do not depend on the order or the number of threads.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use fs_front::vary::{Catalog, Override};
use fs_ir::transtate::{TranFile, TranSave, TranState};
use fs_ir::{Analysis, Source, SteadyStop};

use crate::engine;
use crate::job::{self, Control, JobError, JobOutput, JobRequest, Opts};
use crate::points::Points;

/// The deck of a state and what its runs share.
pub(crate) struct Bench {
    deck: PathBuf,
    o: Opts,
    src: Mutex<fs_front::Source>,
    catalog: Catalog,
    caches: engine::Caches,
}

/// A deck at one time point.
#[derive(Clone)]
pub struct Settled {
    bench: Arc<Bench>,
    /// The values the deck has here, other than its own.
    values: Vec<Override>,
    /// The sources that got another wave, each with its place on the time axis of the state.
    waves: Vec<(String, Source)>,
    pub state: Arc<TranState>,
    /// The period, when the deck was found settled and no value was changed since.
    pub period: Option<f64>,
}

/// The `.tran` of a run.
#[derive(Clone, Copy, Debug, Default)]
pub struct Span {
    /// Its length; `None`: that of the deck's card.
    pub tstop: Option<f64>,
    /// Maximum time step; `None`: that of the deck's card, else the usual rule for `tstop`.
    pub tmax: Option<f64>,
}

/// What a run changes at its start.
#[derive(Clone, Debug, Default)]
pub struct Changes {
    pub values: Vec<Override>,
    /// Sources with another value or wave, as a source line has it; its time starts with the run.
    pub sources: Vec<(String, String)>,
}

fn usage(m: impl Into<String>) -> JobError {
    JobError::Usage(m.into())
}

impl Bench {
    fn open(deck: &Path, o: &Opts) -> Result<Arc<Bench>, JobError> {
        let o = job::with_spill_dir(deck, o);
        Bench::of(job::open_source(deck, &o)?, deck, o)
    }

    /// The bench of a deck that was read; `o` says where rows spill.
    pub(crate) fn of(
        mut src: fs_front::Source,
        deck: &Path,
        o: Opts,
    ) -> Result<Arc<Bench>, JobError> {
        if src.points().len() != 1 {
            return Err(usage(
                "a saved state needs one circuit: the deck has a .step, phases= or a list of \
                 temperatures",
            ));
        }
        // (a deck with errors is refused with its messages before its names are asked for)
        let (d, _) = job::source_run(&mut src, &Default::default(), None, &o)?;
        let c = &d.circuits[0];
        if c.tran_start.is_some() || c.tran_save.as_ref().is_some_and(|s| s.then.is_some()) {
            return Err(usage(
                "the .tran of the deck has start= or then=: take the word out, this call keeps \
                 the state itself",
            ));
        }
        Ok(Arc::new(Bench {
            deck: deck.to_path_buf(),
            catalog: job::guarded("the front end (fs-front)", || src.catalog())?,
            src: Mutex::new(src),
            o,
            caches: engine::Caches::default(),
        }))
    }

    /// `text` as the value of a source that starts at `t0`.
    fn wave(&self, name: &str, text: &str, t0: f64) -> Result<Source, JobError> {
        let bad = |why: String| usage(format!("source {name}: {why}"));
        let mut o = self.o.clone();
        let deck = format!("* wave\nV1 a 0 {text}\nR1 a 0 1\n.tran 1\n.end\n");
        o.swaps.text = Some(deck.into_bytes().into());
        let mut src = job::open_source(&self.deck, &o)?;
        let (d, _) = job::source_run(&mut src, &Default::default(), None, &o)
            .map_err(|e| bad(e.message()))?;
        let mut s = match &d.circuits[0].instances[..] {
            [v, _] if v.params.is_empty() && !text.contains(['\n', '\r']) => v.source.clone(),
            _ => None,
        }
        .ok_or_else(|| bad(format!("{text:?} is no value or wave alone")))?;
        if let Some(w) = &mut s.wave {
            w.start_at(t0, true).map_err(|e| bad(e.to_string()))?;
        }
        Ok(s)
    }

    /// One `.tran` of the deck with `values` and `waves`, whose end state is kept.
    #[allow(clippy::too_many_arguments)]
    fn run(
        &self,
        values: &[Override],
        waves: &[(String, Source)],
        span: Span,
        steady: bool,
        start: Option<&Arc<TranState>>,
        o: &Opts,
        req: &JobRequest,
        ctl: Control<'_>,
    ) -> Result<JobOutput, JobError> {
        let t0 = Instant::now();
        let set = (self.catalog.resolve(values)).map_err(|e| usage(e.to_string()))?;
        let (mut d, _) = {
            let mut src = self.src.lock().unwrap_or_else(|e| e.into_inner());
            let read = || job::source_run(&mut src, &set, None, o);
            fs_spec::stack::until(ctl.deadline, read)?
        };
        let c = Arc::make_mut(&mut d.circuits[0]);
        let card = (c.analyses.iter()).find(|a| matches!(a, Analysis::Tran { .. }));
        let mut tran = card.cloned().unwrap_or(Analysis::Tran {
            tstep: 0.0,
            tstop: f64::NAN,
            tstart: 0.0,
            tmax: None,
            uic: false,
            startup: false,
            steady: SteadyStop::Off,
        });
        if let Analysis::Tran {
            tstop,
            tstart,
            tmax,
            steady: s,
            ..
        } = &mut tran
        {
            *tstop = span.tstop.unwrap_or(*tstop);
            *tstart = 0.0;
            *tmax = span.tmax.or(*tmax);
            *s = match *s {
                _ if !steady => SteadyStop::Off,
                // (the card says `steady wait`)
                SteadyStop::Window => SteadyStop::Window,
                _ => SteadyStop::PLAIN,
            };
            if !(*tstop > 0.0 && tstop.is_finite()) {
                return Err(usage("the length of the run must be given and positive"));
            }
            if tmax.is_some_and(|m| !(m > 0.0 && m.is_finite())) {
                return Err(usage("the maximum time step must be positive"));
            }
        }
        c.analyses = vec![tran];
        for (name, w) in waves {
            let mut all = c.instances.iter_mut();
            let own = all.find(|i| i.source.is_some() && i.name.eq_ignore_ascii_case(name));
            let own = own.and_then(|i| {
                i.params.retain(|p| &*p.key != "inject");
                i.source.as_mut()
            });
            let own = own.ok_or_else(|| usage(format!("the deck has no source {name}")))?;
            (own.dc, own.wave) = (w.dc, w.wave.clone());
        }
        // what belongs to a whole run of the deck
        c.fras.clear();
        if start.is_none() {
            c.meas.clear();
            c.fours.clear();
        }
        c.tran_start = start.cloned();
        c.tran_save = Some(TranSave::default());
        let req = JobRequest {
            from_state: true,
            ..req.clone()
        };
        job::run_deck(
            &self.deck,
            &Points::whole(d, o),
            o,
            &req,
            ctl,
            &self.caches,
            Vec::new(),
            false,
            t0,
        )
    }

    fn at(
        self: &Arc<Self>,
        out: &mut JobOutput,
        values: Vec<Override>,
        waves: Vec<(String, Source)>,
    ) -> Result<Settled, JobError> {
        let step = out.steps.first_mut();
        let (state, period) = step.map_or((None, None), |s| (s.state.take(), s.period));
        Ok(Settled {
            bench: Arc::clone(self),
            values,
            waves,
            state: state.ok_or_else(|| JobError::Internal("the run kept no state".into()))?,
            period,
        })
    }
}

impl Settled {
    /// Runs `deck` with `values` to its steady state, at most to the end of `span`, or with
    /// `steady` off to that end. The output has its messages.
    pub fn settle(
        deck: &Path,
        o: &Opts,
        values: Vec<Override>,
        span: Span,
        steady: bool,
        ctl: Control<'_>,
    ) -> Result<(Settled, JobOutput), JobError> {
        Settled::settle_on(Bench::open(deck, o)?, values, span, steady, ctl)
    }

    pub(crate) fn settle_on(
        bench: Arc<Bench>,
        values: Vec<Override>,
        span: Span,
        steady: bool,
        ctl: Control<'_>,
    ) -> Result<(Settled, JobOutput), JobError> {
        let req = JobRequest::default();
        let mut out = bench.run(&values, &[], span, steady, None, &bench.o, &req, ctl)?;
        Ok((bench.at(&mut out, values, Vec::new())?, out))
    }

    /// The state in the text of a file ([`Settled::text`], `.tran ... save`) for `deck` with
    /// `values`. The file does not say which deck that is, nor its period.
    pub fn load(
        deck: &Path,
        o: &Opts,
        values: Vec<Override>,
        text: &str,
    ) -> Result<Settled, JobError> {
        Settled::load_on(Bench::open(deck, o)?, values, text)
    }

    pub(crate) fn load_on(
        bench: Arc<Bench>,
        values: Vec<Override>,
        text: &str,
    ) -> Result<Settled, JobError> {
        (bench.catalog.resolve(&values)).map_err(|e| usage(e.to_string()))?;
        let state =
            TranFile::parse(text, fs_ir::PRODUCT_VERSION).and_then(|f| f.pick(&[]).cloned());
        Ok(Settled {
            state: state.map_err(|e| usage(format!("the file of the state: {e}")))?,
            bench,
            values,
            waves: Vec::new(),
            period: None,
        })
    }

    /// What a file of this state has.
    pub fn text(&self) -> String {
        let states = vec![(Vec::new(), Arc::clone(&self.state))];
        TranFile { states }.text(fs_ir::PRODUCT_VERSION)
    }

    /// Goes on from this state with `changes` (they act from here on) and gives the state at the
    /// end too.
    pub fn run(
        &self,
        changes: &Changes,
        span: Span,
        req: &JobRequest,
        ctl: Control<'_>,
    ) -> Result<(JobOutput, Settled), JobError> {
        self.run_with(changes, span, &self.bench.o, req, ctl)
    }

    /// [`Settled::run`] with other options for its output than those of the state.
    pub(crate) fn run_with(
        &self,
        changes: &Changes,
        span: Span,
        o: &Opts,
        req: &JobRequest,
        ctl: Control<'_>,
    ) -> Result<(JobOutput, Settled), JobError> {
        let values = [&self.values[..], &changes.values].concat();
        let mut waves = self.waves.clone();
        for (name, text) in &changes.sources {
            waves.retain(|w| !w.0.eq_ignore_ascii_case(name));
            let w = self.bench.wave(name, text, self.state.time)?;
            waves.push((name.clone(), w));
        }
        let start = Some(&self.state);
        let mut out = self
            .bench
            .run(&values, &waves, span, false, start, o, req, ctl)?;
        let mut end = self.bench.at(&mut out, values, waves)?;
        end.period =
            (self.period).filter(|_| changes.values.is_empty() && changes.sources.is_empty());
        Ok((out, end))
    }

    /// The step ceiling of the run that found this state.
    pub fn ceiling(&self) -> f64 {
        let (tstop, tmax) = self.state.scale;
        fs_spec::wave::lt_maxstep(Some(tstop), tmax, None)
    }

    pub fn deck(&self) -> &Path {
        &self.bench.deck
    }
}

#[cfg(all(test, feature = "fs-core-api"))]
mod tests {
    use super::*;
    use crate::job::{VecData, VectorSel};

    fn buck(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("fs_variants_{}_{name}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("buck.net");
        let t = "* buck\nVin vin 0 12\nVg gate 0 PULSE(0 5 0 100n 100n 4.9u 10u)\n\
                 S1 vin sw gate 0 SWH\nS2 sw 0 0 gate SWL\nL1 sw out 100u\nC1 out 0 10u\n\
                 R1 out 0 5\n.model SWH SW(Ron=10m Roff=100meg Vt=2.5 Vh=0)\n\
                 .model SWL SW(Ron=10m Roff=100meg Vt=-2.5 Vh=0)\n.tran 0 300u 0 100n\n.end\n";
        std::fs::write(&p, t).unwrap();
        p
    }

    fn rows(o: &JobOutput) -> Vec<(String, Vec<f64>)> {
        (o.steps[0].vectors.iter())
            .map(|(n, v)| match v {
                VecData::F64(x) => (n.clone(), x.clone()),
                _ => panic!("{n}: not double"),
            })
            .collect()
    }

    /// A run from the state has the bits of the run that kept it on its way and went on.
    #[test]
    fn same_bits_as_one_run() {
        let deck = buck("bits");
        let o = Opts {
            raw_double: true,
            ..Opts::default()
        };
        let req = JobRequest {
            vectors: VectorSel::All,
            ..JobRequest::default()
        };
        let ctl = Control::default;
        let (at, rest) = (203.7e-6, 300e-6 - 203.7e-6);
        let span = |t| Span {
            tstop: Some(t),
            tmax: None,
        };
        let (s, _) = Settled::settle(&deck, &o, vec![], span(at), false, ctl()).unwrap();
        let (tail, _) = s.run(&Changes::default(), span(rest), &req, ctl()).unwrap();

        let mut d = job::load_run(&deck, &o).unwrap();
        Arc::make_mut(&mut d.circuits[0]).tran_save = Some(TranSave {
            at: Some(at),
            ..TranSave::default()
        });
        let whole = job::run_deck(
            &deck,
            &Points::whole(d, &o),
            &o,
            &req,
            ctl(),
            &engine::Caches::default(),
            Vec::new(),
            true,
            Instant::now(),
        )
        .unwrap();
        let (whole, tail) = (rows(&whole), rows(&tail));
        let n = tail[0].1.len();
        let from = whole[0].1.len() - n;
        assert!(n > 100 && from > 100, "{n} {from}");
        for ((name, w), (_, t)) in whole.iter().zip(&tail) {
            for (k, (a, b)) in w[from..].iter().zip(t).enumerate() {
                // the times of the tail count from the state
                let a = if name == "time" { a - s.state.time } else { *a };
                assert_eq!(a.to_bits(), b.to_bits(), "{name} row {k}: {a} {b}");
            }
        }
        std::fs::remove_dir_all(deck.parent().unwrap()).ok();
    }
}

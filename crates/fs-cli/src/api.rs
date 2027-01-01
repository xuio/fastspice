//! FastSPICE as a library: [`Circuit`] reads a circuit, [`Circuit::run`] simulates it.
//!
//! A run works on the thread of its caller, prints nothing and writes no file (but see
//! [`Run::log`]); messages are in [`Output::warnings`] and [`Error`]. An internal error (a panic)
//! ends that one run with [`ErrorKind::Internal`]; no panic hook is installed, so the one of the
//! program still prints its line.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Once, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use fs_front::vary::{Catalog, Op, Override};
use fs_front::{Deck, Severity, Source, Swaps, library};
use fs_out::meas::{Num, Stop};
use fs_out::post::MeasPrecision;
use fs_spec::stack;

use crate::engine;
use crate::job::{self, Control, JobError, JobOutput, JobRequest, Opts, VecData, VectorSel};
use crate::notices::{self, Notice};
use crate::points::{self, Points};
use crate::variants::{Bench, Changes, Settled, Span};

#[cfg(all(panic = "abort", not(target_family = "wasm")))]
compile_error!(
    "fastspice needs panic = \"unwind\" (the default): a time limit, a cancel and an internal \
     error end a run by unwinding. Remove panic = \"abort\" from the profile in your Cargo.toml"
);

/// The stack that reading a circuit may take on the thread of the caller, which may have 2 MiB
/// (about 60 levels of an expression, see [`stack`]) ...
const HERE: usize = 512 << 10;
/// ... and on the thread that a circuit beyond it gets.
const DEEP: usize = 32 << 20;
const DEEP_THREAD: usize = 64 << 20;

/// A circuit that was read and checked. Cheap to clone; any number of threads may run it at the
/// same time.
#[derive(Clone)]
pub struct Circuit(Arc<Inner>);

struct Inner {
    /// Names the circuit in messages; the folder of its files.
    path: PathBuf,
    /// The text is not in a file.
    text: bool,
    /// Options for values as f64 and as f32.
    opts: [Opts; 2],
    parts: Option<Parts>,
    warnings: Vec<Finding>,
    env: Vec<String>,
    /// Its expressions need [`DEEP`].
    deep: AtomicBool,
}

struct Parts {
    /// The circuit as it was read; `None`: its points are made for each run.
    one: Option<Deck>,
    /// Readers for runs with other values: the first one stays here, the others are lent out.
    readers: Mutex<Vec<Source>>,
    names: OnceLock<Catalog>,
    caches: engine::Caches,
    /// `.tran ... then=`
    then: bool,
}

impl std::fmt::Debug for Circuit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Circuit({})", self.0.path.display())
    }
}

/// `f` with a limit on its stack: on this thread, or if that is not enough on one of its own.
fn roomy<T: Send>(
    deep: &AtomicBool,
    f: impl Fn() -> Result<T, JobError> + Sync,
) -> Result<T, JobError> {
    // (the lines for stderr are in the result as well)
    let run = |bytes| notices::held(|| stack::within(bytes, &f)).0;
    if cfg!(target_family = "wasm") {
        return notices::held(&f).0;
    }
    if !deep.load(Ordering::Relaxed) {
        match run(HERE) {
            Err(JobError::Declined(f)) if f.first().is_some_and(|f| f.key == job::NESTING) => {
                deep.store(true, Ordering::Relaxed);
            }
            r => return r,
        }
    }
    std::thread::scope(|s| {
        let t = std::thread::Builder::new().stack_size(DEEP_THREAD);
        let t = t.spawn_scoped(s, || run(DEEP));
        let t =
            t.map_err(|e| JobError::Io(format!("no thread for a deeply nested circuit: {e}")))?;
        let lost = |_| Err(JobError::Internal("the thread of the run ended".into()));
        t.join().unwrap_or_else(lost)
    })
}

/// Frees `x`; a deep expression in it takes stack for that too.
fn free<T: Send + 'static>(x: Option<T>, deep: &AtomicBool) {
    if deep.load(Ordering::Relaxed) {
        let t = std::thread::Builder::new().stack_size(DEEP_THREAD);
        if let Ok(t) = t.spawn(move || drop(x)) {
            let _ = t.join();
        }
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        free(self.parts.take(), &self.deep);
    }
}

impl Circuit {
    /// Reads a netlist or a schematic from a file.
    pub fn from_file(path: impl AsRef<Path>) -> Result<Circuit, Error> {
        Circuit::options().from_file(path)
    }

    /// Reads a netlist from a text. Relative `.include` and `.lib` files are looked for in the
    /// current folder; [`CircuitOptions::folder`] names another one.
    pub fn from_text(text: impl Into<String>) -> Result<Circuit, Error> {
        Circuit::options().from_text(text)
    }

    /// Options for reading a circuit.
    pub fn options() -> CircuitOptions {
        CircuitOptions::default()
    }

    /// Simulates the circuit and returns when that is done, so it must not be called directly on
    /// a thread of an async runtime (tokio: `spawn_blocking`). A run that was started ends by
    /// itself, by [`Run::time_limit`] or by [`Run::cancel`], not when a future is dropped.
    pub fn run(&self, run: &Run) -> Result<Output, Error> {
        let c = &*self.0;
        let begin = Instant::now();
        if run.duration.is_some() || run.max_step.is_some() || !run.sources.is_empty() {
            let m = "duration, max_step and source are for settle and for runs from a State";
            return Err(Error::one(ErrorKind::BadRequest, "fs:request", m));
        }
        let ctl = run.control(begin);
        let r = roomy(&c.deep, || c.run(run, ctl, begin));
        match r {
            Ok(o) => Ok(c.output(o, run)),
            Err(e) => Err(c.error(e)),
        }
    }

    /// Does `runs` on at most `jobs` threads, of which the caller's is one, and returns their
    /// results in the order of `runs`. A run that fails does not end the others. `done` is called
    /// as each one ends, on the thread that did it, with its place in `runs`; a [`Cancel`] given
    /// to the runs ends them all.
    pub fn run_many(
        &self,
        runs: &[Run],
        jobs: usize,
        done: impl Fn(usize, &Result<Output, Error>) + Sync,
    ) -> Vec<Result<Output, Error>> {
        let next = AtomicUsize::new(0);
        let work = || {
            let mut mine = Vec::new();
            loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(run) = runs.get(i) else { return mine };
                let r = self.run(run);
                done(i, &r);
                mine.push((i, r));
            }
        };
        let mut all = std::thread::scope(|s| {
            // (without a thread the others do its part)
            let thread = |_| std::thread::Builder::new().spawn_scoped(s, work).ok();
            let others: Vec<_> = (1..jobs.min(runs.len())).map_while(thread).collect();
            let mut all = work();
            for t in others {
                // a panic of `done`
                all.extend(t.join().unwrap_or_else(|p| std::panic::resume_unwind(p)));
            }
            all
        });
        all.sort_by_key(|r| r.0);
        all.into_iter().map(|r| r.1).collect()
    }

    /// Runs the `.tran` of the circuit until it repeats itself (a switching converter: every
    /// period the same), at most for [`Run::duration`] or else the length of its card, and keeps
    /// the state it is in. If it did not settle by then, [`State::period`] is `None` and
    /// [`State::warnings`] says so. The circuit must not have `.step`.
    pub fn settle(&self, run: &Run) -> Result<State, Error> {
        self.state(run, run.duration, true)
    }

    /// The state of the circuit after `time` seconds of its `.tran`.
    pub fn state_at(&self, time: f64, run: &Run) -> Result<State, Error> {
        if run.duration.is_some() {
            let m = "duration is for settle and for runs from a State; state_at has its time";
            return Err(Error::one(ErrorKind::BadRequest, "fs:request", m));
        }
        self.state(run, Some(time), false)
    }

    /// The state in a text from [`State::to_text`]. The text does not say which circuit it is of:
    /// it has to be this one, with the values that `run` sets. Nothing else of `run` counts here.
    pub fn load_state(&self, text: &str, run: &Run) -> Result<State, Error> {
        let c = &*self.0;
        let r = roomy(&c.deep, || {
            Settled::load_on(c.bench()?, run.values.clone(), text)
        });
        r.map(|s| self.keep(s, Vec::new())).map_err(|e| c.error(e))
    }

    fn state(&self, run: &Run, tstop: Option<f64>, steady: bool) -> Result<State, Error> {
        let c = &*self.0;
        if !run.sources.is_empty() {
            let m = "source is for runs from a State";
            return Err(Error::one(ErrorKind::BadRequest, "fs:request", m));
        }
        let (tmax, ctl) = (run.max_step, run.control(Instant::now()));
        let r = roomy(&c.deep, || {
            let span = Span { tstop, tmax };
            Settled::settle_on(c.bench()?, run.values.clone(), span, steady, ctl)
        });
        match r {
            Ok((s, o)) => Ok(self.keep(s, c.output(o, run).warnings)),
            Err(e) => Err(c.error(e)),
        }
    }

    fn keep(&self, s: Settled, warnings: Vec<Finding>) -> State {
        State(Arc::new(Kept {
            circuit: self.clone(),
            settled: Some(s),
            warnings,
        }))
    }

    /// This circuit with another analysis: `".ac dec 20 100k 1g"` takes the place of the analysis
    /// cards it has, at least one; `.step`, `.meas` and all others stay. No file is read again. The card is
    /// treated as if it stood in the text, where its errors are reported.
    pub fn with_analysis(&self, card: &str) -> Result<Circuit, Error> {
        let c = &*self.0;
        let read = roomy(&c.deep, || {
            let src = c.parts()?.reader();
            let new = job::guarded("the front end (fs-front)", || src.with_analysis(card))?;
            Parts::of(new.map_err(JobError::Usage)?, &c.opts[0])
        });
        let mut new = Inner::new(c.path.clone(), c.text, c.opts.clone());
        new.env.clone_from(&c.env);
        *new.deep.get_mut() = c.deep.load(Ordering::Relaxed);
        new.filled(read)
    }

    /// What reading the circuit had to say.
    pub fn warnings(&self) -> &[Finding] {
        &self.0.warnings
    }
}

impl Inner {
    fn new(path: PathBuf, text: bool, opts: [Opts; 2]) -> Inner {
        Inner {
            path,
            text,
            opts,
            parts: None,
            warnings: Vec::new(),
            env: Vec::new(),
            deep: AtomicBool::new(false),
        }
    }

    fn open(path: PathBuf, text: Option<String>, from: CircuitOptions) -> Result<Circuit, Error> {
        cpu()?;
        THREADS.call_once(|| apply_threads(1));
        let double = Opts {
            raw_double: true,
            meas_precision: Some(MeasPrecision::Double),
            lib_dirs: from.library_folders,
            library: from.library.map(|l| l.0),
            dialect: from.dialect.map(|d| match d {
                Dialect::LtSpice => library::Dialect::LtSpice,
                Dialect::PSpice => library::Dialect::PSpice,
                Dialect::Ngspice => library::Dialect::Ngspice,
            }),
            swaps: Swaps {
                name_only: text.is_some(),
                text: text.map(|t| t.into_bytes().into()),
                ..Swaps::default()
            },
            ..Opts::default()
        };
        let single = Opts {
            raw_double: false,
            meas_precision: None,
            ..double.clone()
        };
        let mut c = Inner::new(path, double.swaps.name_only, [double, single]);
        c.env = engine::diag_env().map_err(|m| c.error(JobError::Usage(m)))?;
        let read = roomy(&c.deep, || Parts::read(&c.path, &c.opts[0]));
        c.filled(read)
    }

    fn filled(
        mut self,
        read: Result<(Parts, Vec<job::Finding>), JobError>,
    ) -> Result<Circuit, Error> {
        let c = &mut self;
        match read {
            Ok((parts, said)) => {
                c.warnings = said.into_iter().map(|f| c.finding(f)).collect();
                c.parts = Some(parts);
                Ok(Circuit(Arc::new(self)))
            }
            Err(e) => Err(c.error(e)),
        }
    }

    fn parts(&self) -> Result<&Parts, JobError> {
        let gone = || JobError::Internal("the circuit is gone".into());
        self.parts.as_ref().ok_or_else(gone)
    }

    fn bench(&self) -> Result<Arc<Bench>, JobError> {
        let mut o = self.opts[0].clone();
        // (the rows stay in memory)
        o.rows_mem = Some(u64::MAX);
        Bench::of(self.parts()?.reader(), &self.path, o)
    }

    /// [`job::run_job`] for a circuit that was read.
    fn run(&self, run: &Run, ctl: Control<'_>, begin: Instant) -> Result<JobOutput, JobError> {
        ctl.check()?;
        let (p, o) = (self.parts()?, &self.opts[usize::from(run.float32)]);
        let mut pts = match (&p.one, run.values.is_empty()) {
            (Some(d), true) => Points::whole(d.clone(), o),
            (None, true) => Points::of(p.reader(), o, 1, points::KEEP, ctl)?,
            (_, false) => {
                if p.then {
                    let m = "no values can be set in a circuit whose .tran has then=";
                    return Err(JobError::Usage(m.into()));
                }
                let mut src = p.reader();
                let names = match p.names.get() {
                    Some(n) => n,
                    None => job::guarded("the front end (fs-front)", || {
                        p.names.get_or_init(|| src.catalog())
                    })?,
                };
                let set = names.resolve(&run.values);
                let set = set.map_err(|e| JobError::Usage(e.to_string()))?;
                let d = stack::until(ctl.deadline, || {
                    job::source_run_in(&mut src, &set, None, o, ctl)
                });
                p.keep(src);
                Points::whole(d?.0, o)
            }
        };
        pts.settle(ctl)?;
        let req = run.request();
        let env = self.env.clone();
        job::run_deck(&self.path, &pts, o, &req, ctl, &p.caches, env, true, begin)
    }

    fn output(&self, o: JobOutput, run: &Run) -> Output {
        let mut warnings: Vec<Finding> = o.warnings.into_iter().map(|f| self.finding(f)).collect();
        warnings.extend(o.notices.into_iter().map(Finding::of_run));
        // (the two others are among the notices)
        for d in o.meas_diags {
            let kind = match d.key {
                "meas:syntax" => ErrorKind::Syntax,
                "meas:novector" => ErrorKind::Unresolved,
                _ => continue,
            };
            warnings.push(Finding {
                construct: Some(".meas".into()),
                ..Finding::new(kind, d.key, format!("{} ({})", d.message, d.card), true)
            });
        }
        Output {
            steps: o.steps.into_iter().map(Step::of).collect(),
            warnings,
            log: o.log.filter(|_| run.log),
            elapsed: Duration::try_from_secs_f64(o.wall_s).unwrap_or_default(),
        }
    }

    fn error(&self, e: JobError) -> Error {
        let message = e.message();
        let one = |k, code: &str, m: String| vec![Finding::new(k, code, m, false)];
        let mut warnings = Vec::new();
        let findings = match e {
            JobError::Declined(f) => f.into_iter().map(|f| self.finding(f)).collect(),
            JobError::Failed(f) => {
                warnings = f.notices.into_iter().map(Finding::of_run).collect();
                let kind = match f.label {
                    "op failed" => ErrorKind::NoOperatingPoint,
                    "timestep too small" | "rescue budget" => ErrorKind::TimeStepTooSmall,
                    "diverged" => ErrorKind::Diverged,
                    "engine internal" => ErrorKind::Internal,
                    "no analysis" => ErrorKind::BadValue,
                    _ => ErrorKind::Other,
                };
                one(
                    kind,
                    &format!("run:{}", f.label.replace(' ', "-")),
                    f.message,
                )
            }
            JobError::Usage(m) => one(ErrorKind::BadRequest, "fs:request", m),
            JobError::Io(m) => one(ErrorKind::Io, "fs:io", m),
            JobError::Timeout(m) => one(ErrorKind::TimeLimit, "run:time-limit", m),
            JobError::Cancelled => one(ErrorKind::Cancelled, "run:cancelled", message.clone()),
            JobError::Unavailable(m) => one(ErrorKind::Unsupported, "fs:unavailable", m),
            JobError::Mismatch(m) | JobError::Internal(m) => {
                one(ErrorKind::Internal, "fs:internal", m)
            }
        };
        Error(Box::new(Failed {
            message,
            findings,
            warnings,
        }))
    }

    /// A message of the front end or the planner.
    fn finding(&self, f: job::Finding) -> Finding {
        let (file, line) = match f.loc.as_deref().and_then(|l| l.rsplit_once(':')) {
            Some((f, l)) if l.parse::<u32>().is_ok() => (Some(PathBuf::from(f)), l.parse().ok()),
            _ => (f.loc.map(PathBuf::from), None),
        };
        Finding {
            construct: construct(&f.key),
            // the text of the circuit has no file
            file: file.filter(|p| !self.text || *p != self.path),
            line,
            ..Finding::new(
                kind(&f.key, f.severity),
                f.key,
                f.message,
                f.severity < Severity::Unsupported,
            )
        }
    }
}

impl Parts {
    /// Reads and checks a circuit; with its messages.
    fn read(path: &Path, o: &Opts) -> Result<(Parts, Vec<job::Finding>), JobError> {
        Parts::of(job::open_source(path, o)?, o)
    }

    fn of(mut src: Source, o: &Opts) -> Result<(Parts, Vec<job::Finding>), JobError> {
        let deck = if src.points().len() == 1 {
            let d = job::guarded("the front end (fs-front)", || {
                let mut diags = src.diagnostics().clone();
                let c = src.circuit_with(0, &mut diags);
                src.deck(vec![Arc::new(c)], diags)
            })?;
            job::check_deck_errors(d)?
        } else {
            Points::of(src.fork(), o, 1, 0, Control::default())?
                .deck
                .clone()
        };
        let said = job::findings(&deck, Severity::Notice);
        let then = (deck.circuits[0].tran_save.as_ref()).is_some_and(|s| s.then.is_some());
        let parts = Parts {
            one: (src.points().len() == 1 && !then).then_some(deck),
            readers: Mutex::new(vec![src]),
            names: OnceLock::new(),
            caches: engine::Caches::default(),
            then,
        };
        Ok((parts, said))
    }

    fn reader(&self) -> Source {
        let mut r = self.readers.lock().unwrap_or_else(PoisonError::into_inner);
        if r.len() > 1 {
            r.swap_remove(1)
        } else {
            r[0].fork()
        }
    }

    fn keep(&self, src: Source) {
        let mut r = self.readers.lock().unwrap_or_else(PoisonError::into_inner);
        r.push(src);
    }
}

/// How to read a circuit ([`Circuit::options`]).
#[derive(Clone, Debug, Default)]
#[must_use]
pub struct CircuitOptions {
    folder: PathBuf,
    library_folders: Vec<PathBuf>,
    dialect: Option<Dialect>,
    library: Option<Library>,
}

/// The simulator that a netlist was written for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Dialect {
    LtSpice,
    PSpice,
    Ngspice,
}

/// Model libraries that are read once, for any number of circuits on any number of threads
/// ([`CircuitOptions::library`]). Cheap to clone. It never changes: what happens to the files
/// later is not seen.
///
/// Worth it for many circuits with parts from large files. The files are read again for every
/// circuit, with the same results but no gain, if the circuit is a schematic or in ngspice's
/// dialect, and if the library includes a file that is not found from its own folder, that is
/// encrypted or that is the circuit itself.
#[derive(Clone, Debug)]
pub struct Library(fs_front::Library);

impl Library {
    /// Reads the library at `path`, as the card `.include` does. An error in it that every circuit
    /// would report is reported here.
    pub fn read(path: impl AsRef<Path>) -> Result<Library, Error> {
        Library::of(&[path.as_ref()], None)
    }

    /// Reads several libraries, one after the other.
    pub fn read_all<P: AsRef<Path>>(paths: &[P]) -> Result<Library, Error> {
        let paths: Vec<_> = paths.iter().map(AsRef::as_ref).collect();
        Library::of(&paths, None)
    }

    /// Reads one section of the library at `path`, as the card `.lib <path> <section>` does. A
    /// section that is not there is [`ErrorKind::Unresolved`].
    pub fn read_section(path: impl AsRef<Path>, section: &str) -> Result<Library, Error> {
        Library::of(&[path.as_ref()], Some(section))
    }

    fn of(paths: &[&Path], section: Option<&str>) -> Result<Library, Error> {
        cpu()?;
        paths.iter().try_for_each(|p| is_file(p))?;
        let path = paths.first().map_or(PathBuf::new(), |p| p.to_path_buf());
        let c = Inner::new(path, false, Default::default());
        let read = || match section {
            Some(s) => fs_front::Library::read_section(paths[0], s),
            None => fs_front::Library::read_all(paths),
        };
        let read = roomy(&c.deep, || {
            let lib = job::guarded("the front end (fs-front)", read)?;
            let lib = lib.map_err(|e| JobError::Io(e.to_string()))?;
            let errors = lib.errors().into_iter().map(|(file, d)| {
                let line = d.loc.filter(|_| !file.as_os_str().is_empty());
                let loc = line.map_or(c.path.display().to_string(), |l| {
                    format!("{}:{}", file.display(), l.line)
                });
                job::finding(Some(loc), d)
            });
            match errors.collect::<Vec<_>>() {
                e if e.is_empty() => Ok(lib),
                e => Err(JobError::Declined(e)),
            }
        });
        read.map(Library).map_err(|e| c.error(e))
    }
}

fn cpu() -> Result<(), Error> {
    let m = "this CPU has no AVX2, FMA and BMI, which this program was built for";
    let no = || Error::one(ErrorKind::Unsupported, "fs:cpu", m);
    cpu_supported().then_some(()).ok_or_else(no)
}

fn is_file(path: &Path) -> Result<(), Error> {
    let bad = |k, m: String| Err(Error::one(k, "fs:io", format!("{}: {m}", path.display())));
    match std::fs::metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            bad(ErrorKind::FileNotFound, "there is no such file".into())
        }
        Err(e) => bad(ErrorKind::Io, e.to_string()),
        Ok(m) if m.is_dir() => bad(ErrorKind::Io, "this is a folder".into()),
        Ok(_) => Ok(()),
    }
}

impl CircuitOptions {
    /// The circuit is the one whose first card, right after the title, includes `lib`. It must
    /// have no such card itself: its definitions would count twice. For several files use
    /// [`Library::read_all`]; a second call replaces the first.
    pub fn library(mut self, lib: &Library) -> Self {
        self.library = Some(lib.clone());
        self
    }

    /// Where the relative `.include` and `.lib` files of a text are looked for (a circuit from a
    /// file: in its own folder).
    pub fn folder(mut self, dir: impl Into<PathBuf>) -> Self {
        self.folder = dir.into();
        self
    }

    /// Another folder for `.include` and `.lib` files, asked after the one of the circuit; may be
    /// given more than once.
    pub fn library_folder(mut self, dir: impl Into<PathBuf>) -> Self {
        self.library_folders.push(dir.into());
        self
    }

    /// The dialect of the circuit itself. Without it, it is LTspice's unless the text says
    /// otherwise. An included file is always judged by its own text.
    pub fn dialect(mut self, d: Dialect) -> Self {
        self.dialect = Some(d);
        self
    }

    /// Reads a netlist or a schematic from a file.
    pub fn from_file(self, path: impl AsRef<Path>) -> Result<Circuit, Error> {
        let path = path.as_ref();
        is_file(path)?;
        Inner::open(path.to_path_buf(), None, self)
    }

    /// Reads a netlist from a text. As in a file, the first line is the title.
    pub fn from_text(self, text: impl Into<String>) -> Result<Circuit, Error> {
        let here = self.folder.as_os_str().is_empty();
        let folder = if here { Path::new(".") } else { &self.folder };
        Inner::open(folder.join("<text>"), Some(text.into()), self)
    }
}

/// What one run changes, and what it returns. `Run::new()`: the circuit as it is, all vectors.
#[derive(Clone, Debug, Default)]
#[must_use]
pub struct Run {
    values: Vec<Override>,
    /// `None`: all.
    vectors: Option<Vec<String>>,
    float32: bool,
    log: bool,
    time_limit: Option<Duration>,
    cancel: Option<Cancel>,
    sources: Vec<(String, String)>,
    duration: Option<f64>,
    max_step: Option<f64>,
}

impl Run {
    pub fn new() -> Run {
        Run::default()
    }

    fn control(&self, begin: Instant) -> Control<'_> {
        Control {
            deadline: self.time_limit.and_then(|d| begin.checked_add(d)),
            cancel: self.cancel.as_ref().map(|c| &*c.0),
            ..Control::default()
        }
    }

    fn request(&self) -> JobRequest {
        JobRequest {
            vectors: match &self.vectors {
                None => VectorSel::All,
                Some(v) if v.is_empty() => VectorSel::None,
                Some(v) => VectorSel::Names(v.clone()),
            },
            log: self.log,
            api: true,
            ..JobRequest::default()
        }
    }

    /// Another value for this run: of a `.param` or a part (`"Rload"`, `"x1.r3"`), of a parameter
    /// of a part or a model (`"M1(W)"`), or of the temperature (`"temp"`). A name that the circuit
    /// does not have makes the run fail with [`ErrorKind::BadRequest`].
    pub fn set(self, name: &str, value: f64) -> Self {
        self.change(name, Op::Set(value))
    }

    /// The value of the circuit times `factor`; names as in [`Run::set`].
    pub fn scale(self, name: &str, factor: f64) -> Self {
        self.change(name, Op::Scale(factor))
    }

    fn change(mut self, name: &str, op: Op) -> Self {
        self.values.push(Override {
            target: name.into(),
            op,
        });
        self
    }

    /// Return only these vectors (`"V(out)"`, `"I(R1)"`; upper and lower case are the same), and
    /// the axis. A name that is not in the run is no error: it is in [`Step::missing`].
    pub fn vectors<S: AsRef<str>>(mut self, names: &[S]) -> Self {
        self.vectors = Some(names.iter().map(|n| n.as_ref().to_string()).collect());
        self
    }

    /// Return no vectors, only the `.meas` results.
    pub fn no_vectors(mut self) -> Self {
        self.vectors = Some(Vec::new());
        self
    }

    /// Vectors as f32, and `.meas` from them, as LTspice and the `fastspice` program do unless
    /// told otherwise. Without it both are f64.
    pub fn float32(mut self) -> Self {
        self.float32 = true;
        self
    }

    /// Return the text of the `.log` too. It is written to a folder of its own in the system's
    /// temporary folder, which is removed again.
    pub fn log(mut self) -> Self {
        self.log = true;
        self
    }

    /// End the run with [`ErrorKind::TimeLimit`] after this time. It covers the simulation, not
    /// the reading of the circuit, which builds every `.step` point once, nor the gathering of the
    /// vectors at the end (a `.save` card keeps those few that are needed).
    pub fn time_limit(mut self, d: Duration) -> Self {
        self.time_limit = Some(d);
        self
    }

    /// Another value or wave for a source, as its line has it: `"PULSE(0 5 1u 10n 10n)"`; its
    /// time starts with the run. Only for runs from a [`State`]. A source that the circuit does
    /// not have is [`ErrorKind::BadRequest`].
    pub fn source(mut self, name: &str, wave: &str) -> Self {
        self.sources.push((name.into(), wave.into()));
        self
    }

    /// The length of the run in seconds, instead of that of the `.tran` card. Only for
    /// [`Circuit::settle`] and runs from a [`State`].
    pub fn duration(mut self, tstop: f64) -> Self {
        self.duration = Some(tstop);
        self
    }

    /// The longest time step in seconds, instead of that of the `.tran` card. Only for
    /// [`Circuit::settle`], [`Circuit::state_at`] and runs from a [`State`].
    pub fn max_step(mut self, dt: f64) -> Self {
        self.max_step = Some(dt);
        self
    }

    /// Let `c` end the run.
    pub fn cancel(mut self, c: &Cancel) -> Self {
        self.cancel = Some(c.clone());
        self
    }
}

/// Ends the runs it was given to ([`Run::cancel`]) with [`ErrorKind::Cancelled`], from any thread.
#[derive(Clone, Debug, Default)]
pub struct Cancel(Arc<AtomicBool>);

impl Cancel {
    pub fn new() -> Cancel {
        Cancel::default()
    }

    /// Ends the runs that work and those that start later.
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

/// A circuit at one time point of its `.tran`: runs go on from it, any number at the same time. A
/// state never changes, and it is cheap to clone.
#[derive(Clone)]
pub struct State(Arc<Kept>);

struct Kept {
    circuit: Circuit,
    settled: Option<Settled>,
    warnings: Vec<Finding>,
}

impl Drop for Kept {
    fn drop(&mut self) {
        free(self.settled.take(), &self.circuit.0.deep);
    }
}

impl std::fmt::Debug for State {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "State({:?} at {:e} s)", self.0.circuit, self.time())
    }
}

impl State {
    fn settled(&self) -> &Settled {
        self.0.settled.as_ref().expect("taken by drop only")
    }

    /// Goes on from this state for [`Run::duration`], or else the length of the `.tran` card, with
    /// the values and sources of `run`, which act from here on. The time of the results starts at
    /// 0. Returns the state at the end too.
    pub fn run(&self, run: &Run) -> Result<(Output, State), Error> {
        let (c, s) = (&*self.0.circuit.0, self.settled());
        let ctl = run.control(Instant::now());
        let changes = Changes {
            values: run.values.clone(),
            sources: run.sources.clone(),
        };
        let span = Span {
            tstop: run.duration,
            tmax: run.max_step,
        };
        let o = &c.opts[usize::from(run.float32)];
        let r = roomy(&c.deep, || {
            s.run_with(&changes, span, o, &run.request(), ctl)
        });
        match r {
            Ok((o, end)) => Ok((c.output(o, run), self.0.circuit.keep(end, Vec::new()))),
            Err(e) => Err(c.error(e)),
        }
    }

    /// The time of the state in the run that found it.
    pub fn time(&self) -> f64 {
        self.settled().state.time
    }

    /// The period, if the circuit was found settled and nothing was changed since.
    pub fn period(&self) -> Option<f64> {
        self.settled().period
    }

    /// A voltage or current of the state: `"V(out)"`, `"I(L1)"`.
    pub fn get(&self, name: &str) -> Option<f64> {
        self.settled().state.get(name)
    }

    /// The state as a text to keep, for [`Circuit::load_state`].
    pub fn to_text(&self) -> String {
        self.settled().text()
    }

    /// What the run to this state had to say.
    pub fn warnings(&self) -> &[Finding] {
        &self.0.warnings
    }
}

/// The results of a run.
#[derive(Clone, Debug)]
pub struct Output {
    /// Never empty.
    steps: Vec<Step>,
    warnings: Vec<Finding>,
    log: Option<String>,
    elapsed: Duration,
}

impl Output {
    /// One per point of the `.step` cards; one without `.step`.
    pub fn steps(&self) -> &[Step] {
        &self.steps
    }

    /// The first (without `.step`: the only) one.
    pub fn step(&self) -> &Step {
        &self.steps[0]
    }

    /// [`Output::steps`], to take vectors out of them ([`Step::into_vectors`]).
    pub fn into_steps(self) -> Vec<Step> {
        self.steps
    }

    /// What the circuit and the run had to say: the results are there, but read these.
    pub fn warnings(&self) -> &[Finding] {
        &self.warnings
    }

    /// The text of the `.log`, with [`Run::log`].
    pub fn log(&self) -> Option<&str> {
        self.log.as_deref()
    }

    pub fn elapsed(&self) -> Duration {
        self.elapsed
    }
}

/// The results of one `.step` point.
#[derive(Clone, Debug)]
pub struct Step {
    params: Vec<(String, f64)>,
    vectors: Vec<(String, Vector)>,
    axis: Option<usize>,
    missing: Vec<String>,
    meas: Vec<(String, Measured)>,
}

impl Step {
    fn of(s: job::StepResult) -> Step {
        let vector = |v| match v {
            VecData::F64(v) => Vector::F64(v),
            VecData::F32(v) => Vector::F32(v),
            VecData::Complex(v) => {
                Vector::Complex(v.into_iter().map(|(re, im)| Complex { re, im }).collect())
            }
        };
        let measured = |v| match v {
            Ok(Num::R(x)) => Measured::Real(x),
            Ok(Num::C(z)) => Measured::Complex(Complex { re: z.re, im: z.im }),
            Err(e @ Stop::Fail(_)) | Err(e @ Stop::Error(_)) => {
                Measured::Failed(crate::study::stop_text(&e))
            }
        };
        Step {
            params: s.values,
            vectors: s.vectors.into_iter().map(|(n, v)| (n, vector(v))).collect(),
            axis: s.axis,
            missing: s.missing,
            meas: s
                .meas
                .into_iter()
                .map(|m| (m.name, measured(m.value)))
                .collect(),
        }
    }

    /// The values of the `.step` cards at this point.
    pub fn params(&self) -> &[(String, f64)] {
        &self.params
    }

    /// Name and values of what the run went along: `time`, `frequency` or the swept source.
    /// `None` for `.op`, and with [`Run::no_vectors`].
    pub fn axis(&self) -> Option<(&str, &[f64])> {
        match self.vectors.get(self.axis?)? {
            (n, Vector::F64(v)) => Some((n, v)),
            _ => None,
        }
    }

    /// One value of an operating point (`.op`): `"V(out)"`, `"I(Vds)"`. `None` if the name is not
    /// there, and for every run that goes along an axis (`.dc`, `.ac`, `.tran`): their values are
    /// in [`Step::real`] and [`Step::complex`].
    pub fn value(&self, name: &str) -> Option<f64> {
        match (self.axis, self.vector(name)?) {
            (None, Vector::F64(v)) if v.len() == 1 => Some(v[0]),
            (None, Vector::F32(v)) if v.len() == 1 => Some(v[0].into()),
            _ => None,
        }
    }

    /// The values of a vector of `.op`, `.dc` or `.tran`, one for each value of the axis. `None`
    /// if it is not there or not f64 ([`Run::float32`]: use [`Step::vector`]).
    pub fn real(&self, name: &str) -> Option<&[f64]> {
        match self.vector(name)? {
            Vector::F64(v) => Some(v),
            _ => None,
        }
    }

    /// The values of a vector of `.ac`, one for each frequency.
    pub fn complex(&self, name: &str) -> Option<&[Complex]> {
        match self.vector(name)? {
            Vector::Complex(v) => Some(v),
            _ => None,
        }
    }

    /// Any vector, the axis too. Upper and lower case are the same.
    pub fn vector(&self, name: &str) -> Option<&Vector> {
        let find = |n: &str| self.vectors.iter().find(|v| v.0.eq_ignore_ascii_case(n));
        // (a node in a subcircuit as LTspice writes it: `V(x1.n1)` is `V(1:n1)`)
        let found =
            find(name).or_else(|| find(&fs_out::meas::eval::lt_probe(&name.to_lowercase())));
        found.map(|v| &v.1)
    }

    /// The names of the vectors that are there.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.vectors.iter().map(|v| v.0.as_str())
    }

    /// All vectors with their names, without a copy.
    pub fn into_vectors(self) -> Vec<(String, Vector)> {
        self.vectors
    }

    /// The names given to [`Run::vectors`] that the run does not have.
    pub fn missing(&self) -> &[String] {
        &self.missing
    }

    /// The result of a `.meas` card.
    pub fn meas(&self, name: &str) -> Option<&Measured> {
        let same = |m: &&(String, Measured)| m.0.eq_ignore_ascii_case(name);
        self.meas.iter().find(same).map(|m| &m.1)
    }

    /// The results of all `.meas` cards in the order of the cards.
    pub fn all_meas(&self) -> &[(String, Measured)] {
        &self.meas
    }
}

#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Vector {
    F64(Vec<f64>),
    /// With [`Run::float32`].
    F32(Vec<f32>),
    /// Of an `.ac`.
    Complex(Vec<Complex>),
}

#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(C)]
pub struct Complex {
    pub re: f64,
    pub im: f64,
}

impl Complex {
    pub fn abs(self) -> f64 {
        fs_libm::hypot(self.re, self.im)
    }

    /// 20 log10 of the magnitude.
    pub fn db(self) -> f64 {
        20.0 * fs_libm::log10(self.abs())
    }

    /// The phase, from -180 to 180.
    pub fn degrees(self) -> f64 {
        fs_libm::atan2(self.im, self.re).to_degrees()
    }
}

/// The result of a `.meas` card.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Measured {
    Real(f64),
    Complex(Complex),
    /// It has no value, and why.
    Failed(String),
}

/// Why a circuit was refused or a run gave no results. It is printed as the message of the
/// `fastspice` program.
#[derive(Clone, Debug)]
pub struct Error(Box<Failed>);

#[derive(Clone, Debug)]
struct Failed {
    message: String,
    /// Never empty.
    findings: Vec<Finding>,
    warnings: Vec<Finding>,
}

impl Error {
    fn one(kind: ErrorKind, code: &str, message: impl Into<String>) -> Error {
        let message = message.into();
        Error(Box::new(Failed {
            findings: vec![Finding::new(kind, code, message.clone(), false)],
            message,
            warnings: Vec::new(),
        }))
    }

    /// The kind of the first reason.
    pub fn kind(&self) -> ErrorKind {
        self.0.findings[0].kind
    }

    /// The code of the first reason.
    pub fn code(&self) -> &str {
        self.0.findings[0].code()
    }

    /// All reasons, at least one: a circuit is refused with everything that is wrong in it.
    pub fn findings(&self) -> &[Finding] {
        &self.0.findings
    }

    /// What a run that failed had to say before.
    pub fn warnings(&self) -> &[Finding] {
        &self.0.warnings
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0.message)
    }
}

impl std::error::Error for Error {}

/// A rough sorting of errors and warnings; [`Finding::code`] is finer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ErrorKind {
    /// The circuit or a file it includes is not there.
    FileNotFound,
    /// A file cannot be read or written.
    Io,
    /// A line or an expression cannot be read.
    Syntax,
    /// A value or a number of values that cannot be.
    BadValue,
    /// A model, subcircuit, parameter, function or library section that is not defined. (A function
    /// of LTspice that FastSPICE does not know is one of these: it cannot tell.)
    Unresolved,
    /// Understood, but FastSPICE does not have it.
    Unsupported,
    NoOperatingPoint,
    TimeStepTooSmall,
    /// The solution grew beyond all bounds.
    Diverged,
    TimeLimit,
    Cancelled,
    /// The [`Run`] does not fit the circuit: a name it does not have, a value that cannot be set.
    BadRequest,
    /// A fault of FastSPICE: please report it with the circuit.
    Internal,
    Other,
}

/// One reason for an error, or one warning.
#[derive(Clone, Debug)]
pub struct Finding {
    kind: ErrorKind,
    warning: bool,
    code: String,
    construct: Option<String>,
    file: Option<PathBuf>,
    line: Option<u32>,
    step: Option<usize>,
    message: String,
}

impl Finding {
    fn new(kind: ErrorKind, code: impl Into<String>, message: String, warning: bool) -> Finding {
        Finding {
            kind,
            warning,
            code: code.into(),
            construct: None,
            file: None,
            line: None,
            step: None,
            message,
        }
    }

    /// A message of the engine.
    fn of_run(n: Notice) -> Finding {
        Finding {
            step: n.step,
            ..Finding::new(ErrorKind::Other, n.kind, n.message, true)
        }
    }

    pub fn kind(&self) -> ErrorKind {
        self.kind
    }

    /// The run went on. `false`: a reason why it did not.
    pub fn is_warning(&self) -> bool {
        self.warning
    }

    /// A stable name of this message, as `lt:elem:X:unresolved`: the one the program prints.
    pub fn code(&self) -> &str {
        &self.code
    }

    /// What the message is about, if its code says it: the letter of a part (`X`), the type of a
    /// model or an A device (`VDMOS`, `OTA`), a card (`.print`), the name of a function or an option.
    pub fn construct(&self) -> Option<&str> {
        self.construct.as_deref()
    }

    /// The file of [`Finding::line`]; `None`: the text given to [`Circuit::from_text`], or no
    /// place is known.
    pub fn file(&self) -> Option<&Path> {
        self.file.as_deref()
    }

    /// Counted from 1.
    pub fn line(&self) -> Option<u32> {
        self.line
    }

    /// The `.step` point, counted from 0.
    pub fn step(&self) -> Option<usize> {
        self.step
    }

    /// The text without code and place.
    pub fn message(&self) -> &str {
        &self.message
    }
}

/// From the code alone: no text is looked at.
fn kind(code: &str, severity: Severity) -> ErrorKind {
    let has = |words: &[&str]| {
        code.split(':')
            .any(|s| words.iter().any(|w| s.starts_with(w)))
    };
    let last = code.rsplit(':').next().unwrap_or("");
    if code == "lt:include:missing" || code == "lt:lib:missing" || matches!(last, "open" | "file") {
        ErrorKind::FileNotFound
    } else if code.starts_with("core:matrix:") {
        // two voltage sources in parallel and the like
        ErrorKind::NoOperatingPoint
    } else if severity == Severity::Unsupported {
        // `lt:func:nope`: not defined; `lt:func:mc:runtime`: known, but not in this place
        match code.strip_prefix("lt:func:") {
            Some(name) if !name.contains(':') => ErrorKind::Unresolved,
            _ => ErrorKind::Unsupported,
        }
    } else if code.contains("unresolved")
        || code == "lt:lib:section-missing"
        || code.contains("undefined")
        || has(&["unknown"])
    {
        ErrorKind::Unresolved
    } else if code.starts_with("syntax")
        || code.starts_with("lt:syntax")
        || last == "expr"
        || (code.starts_with("lt:elem:") && code.matches(':').count() == 2)
    {
        ErrorKind::Syntax
    } else if has(&[
        "value",
        "args",
        "param",
        "range",
        "ports",
        "empty",
        "duplicate",
        "multiple",
        "recursive",
    ]) {
        ErrorKind::BadValue
    } else {
        ErrorKind::Other
    }
}

/// `lt:elem:X:unresolved`: `X`; `lt:dot:print`: `.print`. Letters and types of parts are in
/// capitals in a code (but for the four types below), its own words are not.
fn construct(code: &str) -> Option<String> {
    let mut parts = code.split(':').skip(1);
    let (group, name) = (parts.next()?, parts.next());
    let part = |n: &str| n.starts_with(|c: char| c.is_ascii_uppercase());
    match (group, name) {
        ("model", Some("unresolved" | "type")) => parts.next().map(Into::into),
        ("model", Some("nmos" | "pmos" | "nmf" | "pmf")) => name.map(Into::into),
        ("elem" | "model" | "adev", Some(n)) if part(n) => Some(n.into()),
        ("model", _) => Some(".model".into()),
        ("adev", _) => Some("A".into()),
        ("func", Some("duplicate" | "duplicate-local" | "recursive")) => Some(".func".into()),
        ("func", Some("random")) if parts.next().is_some() => None,
        ("src" | "func" | "option", Some(n)) => Some(n.into()),
        ("dot", Some("unknown")) => parts.next().map(|n| format!(".{n}")),
        ("dot", Some(n)) => Some(format!(".{n}")),
        ("include" | "lib" | "param" | "step" | "meas" | "print", _) => Some(format!(".{group}")),
        _ => None,
    }
}

static THREADS: Once = Once::new();

fn apply_threads(n: usize) {
    fs_sparam::linalg::limit_threads(n);
    fs_dev::behavioral::set_expr_jit_background(n > 1);
}

/// The most threads that one run may use besides its own, for the whole process: for fits of lossy
/// lines and S-parameter files, and for compiling expressions. 1 unless called: then a run stays
/// on its thread (but for matrix code of a long `.tran`, which one short thread compiles). No
/// result depends on it.
pub fn set_threads(n: usize) {
    THREADS.call_once(|| ());
    apply_threads(n);
}

/// On x86-64: the CPU has AVX2, FMA and BMI, which FastSPICE needs. Without them every circuit is
/// refused with an [`Error`].
pub fn cpu_supported() -> bool {
    crate::cpu::baseline_ok()
}

#[cfg(all(test, feature = "fs-core-api"))]
mod tests;

//! `fastspice._native`: the Rust half of the `fastspice` Python package (API in
//! README.md, Python half in `python/fastspice/`).
//!
//! Every deck runs through `fs_cli::job::run_job`, the CLI's job logic (load, per-point
//! simulation, modified-trap smoothing, `.meas`), so results are the CLI's. This module only
//! adds the boundary:
//!
//! - jobs run on worker threads (`run_many`; `run` is one job) with the GIL released; results
//!   come back in input order whatever the thread count;
//! - every job runs under `catch_unwind`: a panic anywhere in the job becomes an `internal`
//!   error, never an abort of the interpreter (stack overflow and allocation
//!   failure still abort: Rust cannot catch them; workers get [`STACK`] bytes of stack);
//! - while workers run, the calling thread polls Python signals every 50 ms; Ctrl-C cancels all
//!   jobs (`fs_cli::job::Control`) and raises `KeyboardInterrupt`;
//! - results and errors cross as plain dicts, lists and `bytes`; the Python side builds the
//!   `Result` objects, numpy arrays and exceptions.

// The `.raw` header / `.log` program line print `fs_out::PRODUCT_VERSION`; keep it equal to
// this crate's version (checked at compile time below).
const _: () = assert!(
    fs_out::same_str(fs_out::PRODUCT_VERSION, env!("CARGO_PKG_VERSION")),
    "fs_out::PRODUCT_VERSION must equal this crate's version (bump crates/fs-ir/src/lib.rs)"
);

mod emc;
mod optimize;
mod plain;
mod spectrum;
mod state;
mod study;
mod tolerance;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use fs_cli::engine::Mode;
use fs_cli::fralist::FraListing;
use fs_cli::job::{
    self, Control, Finding, FraResult, JobError, JobOutput, JobRequest, Opts, PlanReport, VecData,
    VectorSel,
};
use fs_cli::notices::Notice;
use fs_cli::pyres::{self, PyJob};
use fs_cli::study::hosts as study_hosts;
use fs_cli::{bundle, dist};
use fs_front::Severity;
use fs_out::meas::{Num, Stop};
use fs_out::post::MeasPrecision;
use fs_spec::SpecVersion;
use pyo3::exceptions::{PyKeyboardInterrupt, PyRuntimeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyBytes, PyDict, PyList, PyString, PyTuple};

// catch_unwind is the panic boundary: an abort-on-panic build would kill the interpreter.
#[cfg(panic = "abort")]
compile_error!("fs-py needs panic = \"unwind\" (panics become internal errors)");

/// `run_many` runs its decks on threads of this process: no two runs share a cache line. Only on
/// Apple systems: on Linux it gained nothing (fs-cli `lines`).
#[cfg(target_vendor = "apple")]
#[global_allocator]
static ALLOC: fs_cli::lines::LineAlloc = fs_cli::lines::LineAlloc;

/// Stack of a worker thread. The CLI runs jobs on the main thread (8 MiB on macOS and Linux);
/// workers get more so a deck that runs in the CLI cannot overflow here (an overflow aborts).
const STACK: usize = 64 << 20;

/// Signal poll interval of the waiting thread.
const POLL: Duration = Duration::from_millis(50);

/// Does `f` on a thread of its own without the GIL, while this one looks for Ctrl-C: that sets
/// the flag `f` gets, and is raised once `f` has ended. `None`: `f` ended in a panic.
fn watched<T: Send>(
    py: Python<'_>,
    f: impl FnOnce(&AtomicBool) -> T + Send,
) -> PyResult<Option<T>> {
    let cancel = AtomicBool::new(false);
    let mut interrupted = None;
    let r = py.detach(|| {
        std::thread::scope(|s| {
            let (tx, rx) = std::sync::mpsc::channel();
            let flag = &cancel;
            s.spawn(move || {
                let _ = tx.send(f(flag));
            });
            loop {
                match rx.recv_timeout(POLL) {
                    Ok(r) => return Some(r),
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                        if interrupted.is_none()
                            && let Err(e) = Python::attach(|py| py.check_signals())
                        {
                            interrupted = Some(e);
                            cancel.store(true, Ordering::Relaxed);
                        }
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return None,
                }
            }
        })
    });
    interrupted.map_or(Ok(r), Err)
}

fn panic_message(p: &(dyn std::any::Any + Send)) -> String {
    p.downcast_ref::<String>()
        .cloned()
        .or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()))
        .unwrap_or_else(|| "panic".into())
}

/// Install (once) a panic hook that records the panic location for the internal-error
/// message (per thread, `fs_cli::record_panic`) and then calls the previous hook.
fn install_panic_hook() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            fs_cli::record_panic(info);
            prev(info);
        }));
    });
}

/// Run `n` jobs on up to `jobs` worker threads with the GIL released; `f(i, cancel)` runs job
/// `i`. Results are in job order. A panic in `f` is caught in the worker and becomes
/// [`JobError::Internal`]. Ctrl-C (or any error from the signal handlers) sets `cancel` and is
/// returned once every worker has stopped.
fn execute<T, F>(py: Python<'_>, n: usize, jobs: usize, f: F) -> PyResult<Vec<Result<T, JobError>>>
where
    T: Send,
    F: Fn(usize, &AtomicBool) -> Result<T, JobError> + Sync,
{
    let cancel = AtomicBool::new(false);
    let next = AtomicUsize::new(0);
    let mut slots: Vec<Option<Result<T, JobError>>> = (0..n).map(|_| None).collect();
    let mut interrupted: Option<PyErr> = None;
    let workers = jobs.clamp(1, n.max(1));
    fs_sparam::linalg::limit_threads(if workers > 1 { 1 } else { 8 });
    let spawn_error = py.detach(|| {
        std::thread::scope(|s| {
            let (tx, rx) = mpsc::channel::<(usize, Result<T, JobError>)>();
            let (cancel, next, f) = (&cancel, &next, &f);
            let mut spawned = 0;
            let mut spawn_error = None;
            for w in 0..workers {
                let tx = tx.clone();
                let worker = move || {
                    loop {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        if i >= n {
                            break;
                        }
                        let r =
                            catch_unwind(AssertUnwindSafe(|| f(i, cancel))).unwrap_or_else(|p| {
                                Err(JobError::Internal(format!(
                                    "fs-py worker panicked: {}{}",
                                    panic_message(p.as_ref()),
                                    fs_cli::panic_location()
                                )))
                            });
                        if tx.send((i, r)).is_err() {
                            break;
                        }
                    }
                };
                match std::thread::Builder::new()
                    .name(format!("fastspice-{w}"))
                    .stack_size(STACK)
                    .spawn_scoped(s, worker)
                {
                    Ok(_) => spawned += 1,
                    Err(e) => {
                        spawn_error = Some(e);
                        break;
                    }
                }
            }
            drop(tx);
            if spawned == 0 {
                return spawn_error;
            }
            let mut done = 0;
            while done < n {
                match rx.recv_timeout(POLL) {
                    Ok((i, r)) => {
                        slots[i] = Some(r);
                        done += 1;
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        if interrupted.is_none() {
                            if let Err(e) = Python::attach(|py| py.check_signals()) {
                                interrupted = Some(e);
                                cancel.store(true, Ordering::Relaxed);
                            }
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
            None
        })
    });
    if let Some(e) = interrupted {
        return Err(e);
    }
    if let Some(e) = spawn_error {
        return Err(PyRuntimeError::new_err(format!(
            "fastspice: cannot start a worker thread: {e}"
        )));
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(PyKeyboardInterrupt::new_err(()));
    }
    Ok(slots
        .into_iter()
        .map(|s| s.unwrap_or_else(|| Err(JobError::Internal("a worker thread ended early".into()))))
        .collect())
}

fn parse_mode(s: &str) -> PyResult<Mode> {
    match s {
        "run" => Ok(Mode::Run),
        "ref" => Ok(Mode::Ref),
        "check" => Ok(Mode::Check),
        m => Err(PyValueError::new_err(format!(
            "unknown mode {m:?} (run, ref, check)"
        ))),
    }
}

/// `--spec` names (case-insensitive), as the CLI accepts them.
fn parse_spec(s: Option<&str>) -> PyResult<SpecVersion> {
    let Some(s) = s else {
        return Ok(SpecVersion::LATEST);
    };
    SpecVersion::parse(s).ok_or_else(|| {
        PyValueError::new_err(format!(
            "unknown spec {s:?} (supported: {})",
            SpecVersion::ALL.map(SpecVersion::name).join(", ")
        ))
    })
}

fn parse_precision(s: Option<&str>) -> PyResult<Option<MeasPrecision>> {
    match s {
        None => Ok(None),
        Some("f32") | Some("float32") => Ok(Some(MeasPrecision::Float32)),
        Some("f64") | Some("double") | Some("float64") => Ok(Some(MeasPrecision::Double)),
        Some(p) => Err(PyValueError::new_err(format!(
            "unknown meas_precision {p:?} (None, 'f32', 'f64')"
        ))),
    }
}

fn severity_name(s: Severity) -> &'static str {
    match s {
        Severity::Note => "note",
        Severity::Notice => "notice",
        Severity::Warning => "warning",
        Severity::Unsupported => "unsupported",
        Severity::Error => "error",
    }
}

fn finding_dict<'py>(py: Python<'py>, f: &Finding) -> PyResult<Bound<'py, PyDict>> {
    let d = PyDict::new(py);
    d.set_item("key", &f.key)?;
    d.set_item("severity", severity_name(f.severity))?;
    d.set_item("loc", &f.loc)?;
    d.set_item("message", &f.message)?;
    d.set_item("text", &f.text)?;
    Ok(d)
}

fn findings_list<'py>(py: Python<'py>, f: &[Finding]) -> PyResult<Bound<'py, PyList>> {
    let l = PyList::empty(py);
    for x in f {
        l.append(finding_dict(py, x)?)?;
    }
    Ok(l)
}

/// `Result.notices`.
fn notices_list<'py>(py: Python<'py>, v: &[Notice]) -> PyResult<Bound<'py, PyList>> {
    let l = PyList::empty(py);
    for n in v {
        let d = PyDict::new(py);
        d.set_item("kind", &n.kind)?;
        d.set_item("severity", if n.warning { "warning" } else { "notice" })?;
        d.set_item("step", n.step)?;
        d.set_item("t", n.t)?;
        d.set_item("count", n.count)?;
        d.set_item("message", &n.message)?;
        l.append(d)?;
    }
    Ok(l)
}

/// Error class of a job error (the Python exception is chosen by it, see `_errors.py`).
fn error_kind(e: &JobError, deck: &Path) -> &'static str {
    match e {
        JobError::Usage(_) => "usage",
        JobError::Io(_) if !deck.exists() => "notfound",
        JobError::Io(_) => "io",
        JobError::Declined(f) if f.iter().any(|x| x.severity >= Severity::Error) => "parse",
        JobError::Declined(_) => "declined",
        JobError::Failed(_) => "failed",
        JobError::Mismatch(_) => "mismatch",
        JobError::Unavailable(_) => "unavailable",
        JobError::Internal(_) => "internal",
        JobError::Timeout(_) => "timeout",
        JobError::Cancelled => "cancelled",
    }
}

fn error_dict<'py>(py: Python<'py>, e: &JobError, deck: &Path) -> PyResult<Bound<'py, PyDict>> {
    let d = PyDict::new(py);
    d.set_item("kind", error_kind(e, deck))?;
    d.set_item("exit_code", e.exit_code())?;
    // the CLI's stderr text (without the `fastspice: ` prefix)
    d.set_item("message", e.message())?;
    let label = match e {
        JobError::Failed(f) => Some(f.label),
        _ => None,
    };
    d.set_item("label", label)?;
    let findings: &[Finding] = match e {
        JobError::Declined(f) => f,
        _ => &[],
    };
    d.set_item("findings", findings_list(py, findings)?)?;
    Ok(d)
}

fn vec_entry<'py>(py: Python<'py>, name: &str, v: &VecData) -> PyResult<Bound<'py, PyAny>> {
    // native byte order, written straight into the `bytes` that Python owns; the Python side
    // wraps them (numpy.frombuffer or memoryview.cast)
    fn put<const N: usize>(b: &mut [u8], v: impl Iterator<Item = [u8; N]>) -> PyResult<()> {
        (b.chunks_exact_mut(N).zip(v)).for_each(|(b, v)| b.copy_from_slice(&v));
        Ok(())
    }
    let (dtype, bytes) = match v {
        VecData::F64(x) => (
            "f8",
            PyBytes::new_with(py, 8 * x.len(), |b| {
                put(b, x.iter().map(|v| v.to_ne_bytes()))
            }),
        ),
        VecData::F32(x) => (
            "f4",
            PyBytes::new_with(py, 4 * x.len(), |b| {
                put(b, x.iter().map(|v| v.to_ne_bytes()))
            }),
        ),
        VecData::Complex(x) => (
            "c16",
            PyBytes::new_with(py, 16 * x.len(), |b| {
                put(
                    b,
                    x.iter()
                        .flat_map(|(re, im)| [re.to_ne_bytes(), im.to_ne_bytes()]),
                )
            }),
        ),
    };
    Ok((name, dtype, bytes?).into_pyobject(py)?.into_any())
}

/// One `@` device's `.fra` result: the margins (None: no crossing) and the vectors of its
/// `.fra_<n>.raw` (this step's rows).
fn fra_dict<'py>(py: Python<'py>, r: &FraResult) -> PyResult<Bound<'py, PyDict>> {
    use fs_spec::fra::Margins;
    let (f0db, pm, gm) = match r.out.margins {
        Some(Margins::Found { f0db, pm, gm }) => (Some(f0db), Some(pm), gm),
        Some(Margins::NoCrossover) | None => (None, None, None),
    };
    let p = &r.out.points;
    let d = PyDict::new(py);
    d.set_item("device", &r.name)?;
    d.set_item("impedance", r.zm)?;
    d.set_item("crossover_freq", f0db)?;
    d.set_item("phase_margin", pm)?;
    d.set_item("gain_margin", gm.map(|g| g.0))?;
    d.set_item("gain_margin_freq", gm.map(|g| g.1))?;
    let mut vecs = vec![
        ("frequency", VecData::F64(p.iter().map(|q| q.0).collect())),
        (
            "response",
            VecData::Complex(p.iter().map(|q| q.1).collect()),
        ),
        ("stimulus", VecData::F64(p.iter().map(|q| q.2).collect())),
    ];
    if r.intnode.is_some() && !r.zm {
        let nan = (f64::NAN, f64::NAN);
        let v = p.iter().map(|q| q.3.unwrap_or(nan)).collect();
        vecs.push(("internal", VecData::Complex(v)));
    }
    let l = PyList::empty(py);
    for (n, v) in &vecs {
        l.append(vec_entry(py, n, v)?)?;
    }
    d.set_item("vectors", l)?;
    Ok(d)
}

/// Counters as `(names, values)`: a tuple of names shared by every result that has the same ones
/// (180 names of a run would be 180 new strings each time) and the values as native u64 bytes.
/// The Python side makes the documented dicts from them on request.
fn counters<'py>(py: Python<'py>, c: &fs_cli::engine::Counters) -> PyResult<Bound<'py, PyTuple>> {
    static NAMES: std::sync::Mutex<Vec<(Vec<&'static str>, Py<PyTuple>)>> =
        std::sync::Mutex::new(Vec::new());
    let same = |k: &[&str]| k.len() == c.len() && k.iter().zip(c).all(|(a, b)| *a == b.0);
    let known = {
        let g = NAMES.lock().unwrap_or_else(|e| e.into_inner());
        g.iter()
            .find(|(k, _)| same(k))
            .map(|(_, t)| t.clone_ref(py))
    };
    let names = match known {
        Some(t) => t.into_bound(py),
        None => {
            let k: Vec<&'static str> = c.iter().map(|x| x.0).collect();
            let t = PyTuple::new(py, k.iter().map(|n| PyString::intern(py, n)))?;
            let mut g = NAMES.lock().unwrap_or_else(|e| e.into_inner());
            // a run has one of a few name sets (analysis, guards that fired); the bound only
            // keeps a process that sees very many of them from searching a long list
            if g.len() < 64 {
                g.push((k, t.clone().unbind()));
            }
            t
        }
    };
    let values: Vec<u8> = c.iter().flat_map(|x| x.1.to_ne_bytes()).collect();
    (names, PyBytes::new(py, &values)).into_pyobject(py)
}

/// `o` gives up its vectors one by one, so that a large result is not there twice.
fn output_dict<'py>(py: Python<'py>, o: &mut JobOutput) -> PyResult<Bound<'py, PyDict>> {
    let d = PyDict::new(py);
    d.set_item("stepped", o.stepped)?;
    d.set_item("raw_double", o.raw_double)?;
    d.set_item(
        "meas_precision",
        match o.meas_precision {
            MeasPrecision::Double => "f64",
            MeasPrecision::Float32 => "f32",
        },
    )?;
    d.set_item("tstart", o.tstart)?;
    d.set_item("wall_s", o.wall_s)?;
    d.set_item("log", &o.log)?;
    d.set_item("warnings", findings_list(py, &o.warnings)?)?;
    d.set_item("notices", notices_list(py, &o.notices)?)?;
    let md = PyList::empty(py);
    for g in &o.meas_diags {
        let x = PyDict::new(py);
        x.set_item("key", g.key)?;
        x.set_item("card", &g.card)?;
        x.set_item("message", &g.message)?;
        md.append(x)?;
    }
    d.set_item("meas_diags", md)?;
    // totals as `deck.stats.json` has them (fingerprints chain, counters add up)
    let per_step: Vec<_> = o.steps.iter().map(|s| s.counters.clone()).collect();
    let totals = job::sum_counters(&per_step);
    let packed = counters(py, &totals)?;
    d.set_item("totals", &packed)?;
    let steps = PyList::empty(py);
    for s in &mut o.steps {
        let x = PyDict::new(py);
        x.set_item("params", s.values.clone())?;
        // an unstepped deck's one step has the deck's counters: stored once
        if s.counters == totals {
            x.set_item("counters", &packed)?;
        } else {
            x.set_item("counters", counters(py, &s.counters)?)?;
        }
        x.set_item("summary", &s.summary)?;
        x.set_item("messages", s.messages.clone())?;
        let meas = PyList::empty(py);
        for r in &s.meas {
            let (status, value): (&str, Bound<'py, PyAny>) = match &r.value {
                Ok(Num::R(v)) => ("ok", v.into_pyobject(py)?.into_any()),
                Ok(Num::C(z)) => (
                    "ok",
                    pyo3::types::PyComplex::from_doubles(py, z.re, z.im).into_any(),
                ),
                Err(Stop::Fail(why)) => ("fail", format!("{why:?}").into_pyobject(py)?.into_any()),
                Err(Stop::Error(m)) => ("error", m.into_pyobject(py)?.into_any()),
            };
            meas.append((&r.name, status, value))?;
        }
        x.set_item("meas", meas)?;
        let vecs = PyList::empty(py);
        for (n, v) in std::mem::take(&mut s.vectors) {
            vecs.append(vec_entry(py, &n, &v)?)?;
        }
        x.set_item("vectors", vecs)?;
        x.set_item("missing", s.missing.clone())?;
        let fra = PyList::empty(py);
        for r in &s.fra {
            fra.append(fra_dict(py, r)?)?;
        }
        x.set_item("fra", fra)?;
        steps.append(x)?;
    }
    d.set_item("steps", steps)?;
    d.set_item("powers", o.powers.clone())?;
    Ok(d)
}

/// Run decks (the Python side's `run` and `run_many`). Returns one dict per deck, in input
/// order: `{"deck", "ok", "exit_code", "error": None | {...}, ...output}`. Raises only for
/// invalid arguments, a failed thread start and KeyboardInterrupt.
///
/// With `hosts` (the CLI's `--hosts` entries) the decks run on worker hosts (fs-cli `dist`; see
/// [`run_hosts`]); every dict then also has `"host"`.
#[pyfunction]
#[pyo3(signature = (paths, *, jobs=None, mode="run", spec=None, vectors=None, all_vectors=false,
    timeout=None, lib_dirs=Vec::new(), meas_precision=None, raw_double=false, log=false,
    hosts=None, ssh_cmd=None, exe=None, estimates=None, progress=None, cancel=None,
    notices="all", raw_dir=None, texts=None))]
#[allow(clippy::too_many_arguments)]
fn run_many<'py>(
    py: Python<'py>,
    paths: Vec<PathBuf>,
    jobs: Option<usize>,
    mode: &str,
    spec: Option<&str>,
    vectors: Option<Vec<String>>,
    all_vectors: bool,
    timeout: Option<f64>,
    lib_dirs: Vec<PathBuf>,
    meas_precision: Option<&str>,
    raw_double: bool,
    log: bool,
    hosts: Option<Vec<String>>,
    ssh_cmd: Option<Vec<String>>,
    exe: Option<PathBuf>,
    estimates: Option<Vec<Option<f64>>>,
    progress: Option<Bound<'py, PyAny>>,
    cancel: Option<Bound<'py, PyAny>>,
    notices: &str,
    raw_dir: Option<PathBuf>,
    texts: Option<Vec<Text>>,
) -> PyResult<Bound<'py, PyList>> {
    install_panic_hook();
    // The CLI's `--notices`; the mode is process-wide, so it is set for this call and
    // restored after it, and the summary lines go to stderr at the end of the call
    let summary = fs_cli::notices::parse_mode(notices).ok_or_else(|| {
        PyValueError::new_err(format!(
            "notices must be \"all\" or \"summary\", got {notices:?}"
        ))
    })?;
    let prev = fs_cli::notices::set_summary(summary);
    let r = run_many_inner(
        py,
        paths,
        jobs,
        mode,
        spec,
        vectors,
        all_vectors,
        timeout,
        lib_dirs,
        meas_precision,
        raw_double,
        log,
        hosts,
        ssh_cmd,
        exe,
        estimates,
        progress,
        cancel,
        raw_dir,
        texts.unwrap_or_default(),
    );
    fs_cli::notices::flush(&mut std::io::stderr());
    fs_cli::notices::set_summary(prev);
    r
}

fn host_specs(hosts: &[String], jobs: Option<usize>) -> PyResult<Vec<dist::HostSpec>> {
    if jobs.is_some() {
        return Err(PyValueError::new_err(
            "hosts runs each deck on a worker host: jobs is per host (jobs=N in the host entry)",
        ));
    }
    let mut specs = Vec::new();
    for h in hosts {
        specs.extend(dist::parse_hosts(h).map_err(PyValueError::new_err)?);
    }
    if specs.is_empty() {
        return Err(PyValueError::new_err("hosts: no host given"));
    }
    Ok(specs)
}

/// `hosts=`, `ssh_cmd=` and `exe=` of a study.
type StudyHosts = (Vec<String>, Option<Vec<String>>, Option<PathBuf>);

/// The runs at the same time of a study here, or the machines that do them.
fn places(
    jobs: Option<usize>,
    hosts: Option<StudyHosts>,
    opts: &Opts,
) -> PyResult<(usize, Option<Arc<study_hosts::Hosts>>)> {
    let Some((hosts, ssh, exe)) = hosts else {
        let n = match jobs {
            Some(0) => return Err(PyValueError::new_err("jobs must be at least 1")),
            Some(j) => j,
            None => std::thread::available_parallelism().map_or(1, |n| n.get()),
        };
        return Ok((n, None));
    };
    let specs = host_specs(&hosts, jobs)?;
    let ssh = ssh.unwrap_or_else(|| study_hosts::ssh_command(None));
    let h = study_hosts::Hosts::open(specs, ssh, exe, study_hosts::engine_args(opts));
    Ok((1, Some(h.map_err(PyValueError::new_err)?)))
}

#[allow(clippy::too_many_arguments)]
fn run_many_inner<'py>(
    py: Python<'py>,
    paths: Vec<PathBuf>,
    jobs: Option<usize>,
    mode: &str,
    spec: Option<&str>,
    vectors: Option<Vec<String>>,
    all_vectors: bool,
    timeout: Option<f64>,
    lib_dirs: Vec<PathBuf>,
    meas_precision: Option<&str>,
    raw_double: bool,
    log: bool,
    hosts: Option<Vec<String>>,
    ssh_cmd: Option<Vec<String>>,
    exe: Option<PathBuf>,
    estimates: Option<Vec<Option<f64>>>,
    progress: Option<Bound<'py, PyAny>>,
    cancel: Option<Bound<'py, PyAny>>,
    raw_dir: Option<PathBuf>,
    texts: Vec<Text>,
) -> PyResult<Bound<'py, PyList>> {
    let raws = match &raw_dir {
        Some(d) => Some(raw_targets(&paths, d)?),
        None => None,
    };
    let opts = Opts {
        mode: parse_mode(mode)?,
        spec: parse_spec(spec)?,
        raw_double,
        write_raw: false,
        lib_dirs,
        library: None,
        dialect: None,
        stats: false,
        meas_precision: parse_precision(meas_precision)?,
        options: vec![],
        rows_mem: None,
        spill_dir: None,
        remote: None,
        swaps: Default::default(),
        smooth_all: false,
        unsmoothed: false,
        fra_old: None,
        raw_stream: None,
        snp: None,
    };
    let req = JobRequest {
        vectors: match (all_vectors, vectors) {
            (true, _) => VectorSel::All,
            (false, Some(v)) => VectorSel::Names(v),
            (false, None) => VectorSel::None,
        },
        log,
        raw: None,
        // one listing of `raw_dir` for the whole call
        fra_old: (raws.as_ref()).map(|r| std::sync::Arc::new(FraListing::new(r))),
        ..JobRequest::default()
    };
    let timeout = match timeout {
        None => None,
        Some(t) if t.is_finite() && t > 0.0 => Duration::try_from_secs_f64(t).ok(),
        Some(t) if t == f64::INFINITY => None,
        Some(t) => {
            return Err(PyValueError::new_err(format!(
                "timeout must be positive, got {t}"
            )));
        }
    };
    if let Some(hosts) = hosts {
        let specs = host_specs(&hosts, jobs)?;
        let pj = PyJob {
            vectors: req.vectors.clone(),
            log,
            timeout: timeout.map(|t| t.as_secs_f64()),
        };
        let h = Hosts {
            specs,
            ssh: ssh_cmd.unwrap_or_else(|| vec!["ssh".into()]),
            exe,
            estimates,
            mode,
            pj,
            timeout,
            raws: raws.as_deref(),
            texts: &texts,
        };
        return run_hosts(py, &paths, &opts, &req, h, progress, cancel);
    }
    let jobs = match jobs {
        Some(0) => return Err(PyValueError::new_err("jobs must be at least 1")),
        Some(j) => j,
        None => std::thread::available_parallelism().map_or(1, |n| n.get()),
    };
    let results = execute(py, paths.len(), jobs, |i, cancel| {
        let start = Instant::now();
        let ctl = Control {
            deadline: timeout.and_then(|t| start.checked_add(t)),
            cancel: Some(cancel),
            limit: None,
            noise: None,
        };
        let req = deck_req(&req, raws.as_deref(), i);
        match texts.get(i) {
            Some(t @ Some(_)) => job::run_job(&paths[i], &with_text(opts.clone(), t), &req, ctl),
            _ => job::run_job(&paths[i], &opts, &req, ctl),
        }
    })?;
    let out = PyList::empty(py);
    for (i, (p, mut r)) in paths.iter().zip(results).enumerate() {
        out.append(result_dict(py, p, &mut r, raw_at(raws.as_deref(), i))?)?;
    }
    Ok(out)
}

/// `raw_dir=`: the `.raw` of each deck, `<raw_dir>/<deck stem>.raw` (the FRA raws next
/// to it as `<stem>.fra_<dev>.raw`). Refused: a `raw_dir` that is no directory, two decks with
/// the same stem (also when they differ only in case: one file on a case-insensitive file
/// system) and a target that is one of the decks.
fn raw_targets(paths: &[PathBuf], dir: &Path) -> PyResult<Vec<PathBuf>> {
    if !dir.is_dir() {
        return Err(PyValueError::new_err(format!(
            "raw_dir {}: not a directory",
            dir.display()
        )));
    }
    let mut seen = std::collections::HashMap::new();
    let decks = job::DeckFiles::new(paths);
    let mut out = Vec::with_capacity(paths.len());
    for p in paths {
        let Some(stem) = p.file_stem() else {
            return Err(PyValueError::new_err(format!(
                "{}: no file name for its .raw",
                p.display()
            )));
        };
        let key = stem.to_string_lossy().to_lowercase();
        if let Some(q) = seen.insert(key, p) {
            return Err(PyValueError::new_err(format!(
                "raw_dir: {} and {} would write the same .raw",
                q.display(),
                p.display()
            )));
        }
        let t = dir.join(stem).with_extension("raw");
        // the same file also through a link; a file that is not there is no deck
        if decks.find(&t).is_some() {
            return Err(PyValueError::new_err(format!(
                "raw_dir: {} is a deck of this batch",
                t.display()
            )));
        }
        out.push(t);
    }
    Ok(out)
}

fn raw_at(raws: Option<&[PathBuf]>, i: usize) -> Option<&Path> {
    raws.map(|r| r[i].as_path())
}

/// The text of a deck that is in no file (`fastspice.Circuit`); its path only names it and says
/// where its files are looked for.
pub(crate) type Text = Option<pyo3::pybacked::PyBackedBytes>;

pub(crate) fn with_text(mut o: Opts, text: &Text) -> Opts {
    if let Some(t) = text {
        o.swaps.text = Some((**t).into());
    }
    o
}

/// How the reader takes the text of a deck: it tells by the first line and by a `.control` block.
#[pyfunction]
fn _dialect(text: &[u8]) -> String {
    let (t, _) = fs_front::source::decode(text);
    format!("{:?}", fs_front::library::detect_deck_dialect(&t))
}

/// A deck taken to pieces (`Circuit.load`): `(text, [(kind, word)], beside, below)` each.
#[pyfunction]
fn _pieces<'py>(py: Python<'py>, path: PathBuf) -> PyResult<Bound<'py, PyDict>> {
    install_panic_hook();
    let p = py.detach(|| fs_front::typed::pieces::pieces(&path, &Default::default()))?;
    let d = PyDict::new(py);
    d.set_item("encoding", p.encoding)?;
    let pieces = (p.pieces.into_iter()).map(|p| (p.text, p.words, p.beside, p.below));
    d.set_item("pieces", pieces.collect::<Vec<_>>())?;
    d.set_item("fixed", p.fixed)?;
    d.set_item("nodes", p.nodes)?;
    d.set_item("elsewhere", p.elsewhere)?;
    Ok(d)
}

/// The bytes of a deck in the encoding it had, UTF-8 if it has a sign that is not in that one.
#[pyfunction]
fn _encode<'py>(py: Python<'py>, text: &str, encoding: &str) -> Bound<'py, PyBytes> {
    PyBytes::new(py, &fs_front::typed::encode(text, encoding))
}

/// The request of deck `i`: `req` plus its `.raw` target.
fn deck_req(req: &JobRequest, raws: Option<&[PathBuf]>, i: usize) -> JobRequest {
    JobRequest {
        raw: raw_at(raws, i).map(Path::to_path_buf),
        ..req.clone()
    }
}

/// The per-deck dict of `run_many`.
fn result_dict<'py>(
    py: Python<'py>,
    p: &Path,
    r: &mut Result<JobOutput, JobError>,
    raw: Option<&Path>,
) -> PyResult<Bound<'py, PyDict>> {
    let d = match r {
        Ok(o) => output_dict(py, o)?,
        Err(_) => PyDict::new(py),
    };
    d.set_item("deck", p)?;
    d.set_item("ok", r.is_ok())?;
    // the written `.raw`: only a finished run has one
    d.set_item("raw_path", raw.filter(|q| r.is_ok() && q.is_file()))?;
    match r {
        Ok(o) => {
            // as the CLI: a stepped `.hb` run with steps without a solution is complete, exit 1
            let lost = |m: &String| m.starts_with("WARNING: .hb: no solution at ");
            let unsolved = o.steps.iter().any(|s| s.messages.iter().any(lost));
            d.set_item("exit_code", i32::from(unsolved))?;
            d.set_item("error", py.None())?;
        }
        Err(e) => {
            d.set_item("exit_code", e.exit_code())?;
            d.set_item("error", error_dict(py, e, p)?)?;
            let notices: &[Notice] = match e {
                JobError::Failed(f) => &f.notices,
                _ => &[],
            };
            d.set_item("notices", notices_list(py, notices)?)?;
        }
    }
    Ok(d)
}

/// The multi-host options of `run_many`.
struct Hosts<'a> {
    specs: Vec<dist::HostSpec>,
    ssh: Vec<String>,
    /// The `fastspice` executable of a `local` host.
    exe: Option<PathBuf>,
    estimates: Option<Vec<Option<f64>>>,
    mode: &'a str,
    pj: PyJob,
    timeout: Option<Duration>,
    /// The decks' `.raw` targets (`raw_dir=`).
    raws: Option<&'a [PathBuf]>,
    /// As `texts` of [`run_many`].
    texts: &'a [Text],
}

/// What the coordinator thread tells the calling thread.
enum HostEv {
    Start(usize, String),
    End(usize, String, f64, Result<JobOutput, JobError>),
    /// A host was probed: name, slots, speed.
    Probed(String, usize, f64),
    /// The per-host summary at the batch's end.
    Summary(Vec<dist::HostSummary>),
}

/// The coordinator's sink: results decoded from the returned `deck.fspy`.
struct PySink<'a> {
    tx: mpsc::Sender<HostEv>,
    cancel: &'a AtomicBool,
    /// Results of decks run in this process ([`dist::Dist::local`]).
    here: &'a std::sync::Mutex<Vec<Option<Result<JobOutput, JobError>>>>,
    /// The decks and their `.raw` targets (`raw_dir=`).
    decks: &'a [PathBuf],
    raws: Option<&'a [PathBuf]>,
    /// The FRA raw names next to the targets at the call's start ([`JobRequest::fra_old`]).
    fra_old: Option<&'a FraListing>,
}

/// Move a fetched output to `to` (a copy when they are on different file systems).
fn move_file(from: &Path, to: &Path) -> std::io::Result<()> {
    if std::fs::rename(from, to).is_ok() {
        return Ok(());
    }
    std::fs::copy(from, to)?;
    std::fs::remove_file(from)
}

/// A deck process's result without a readable `deck.fspy`: an error from its exit code and
/// stderr (the deck process ended before writing it, or no host was left).
fn bare_error(r: &dist::DeckResult, why: Option<String>) -> JobError {
    let text = String::from_utf8_lossy(&r.stderr);
    let last = text
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("")
        .trim_start_matches("fastspice: ")
        .to_string();
    let host = if r.host.is_empty() {
        "no host".to_string()
    } else {
        format!("host {}", r.host)
    };
    if r.kind != 0 {
        return JobError::Internal(format!("{host}: the deck process ended: {} {last}", r.note));
    }
    match (r.code, why) {
        (_, Some(w)) => JobError::Internal(format!("{host}: {w}")),
        (2, None) => JobError::Usage(last),
        (4, None) => JobError::Io(last),
        (130, None) => JobError::Cancelled,
        (c, None) => JobError::Internal(format!("{host}: exit code {c} without a result: {last}")),
    }
}

impl dist::Sink for PySink<'_> {
    fn started(&self, deck: usize, host: &str) {
        let _ = self.tx.send(HostEv::Start(deck, host.to_string()));
    }
    fn done(&self, deck: usize, mut r: dist::DeckResult) {
        let res = if r.host == dist::IN_PROCESS {
            self.here.lock().unwrap_or_else(|e| e.into_inner())[deck]
                .take()
                .unwrap_or_else(|| Err(JobError::Internal("no in-process result".into())))
        } else {
            // the deck's warnings, as a local job prints them; with notices="summary"
            // their NOTICE lines are counted into this call's summary instead
            let err = fs_cli::notices::filter_stderr(&r.stderr);
            if !err.is_empty() {
                use std::io::Write;
                let _ = std::io::stderr().lock().write_all(&err);
            }
            let own = r
                .own
                .take()
                .map(|o| o.downcast::<Result<JobOutput, JobError>>());
            let file = || r.files.iter().find(|(e, _)| e == bundle::PY_RESULT_EXT);
            match (own, file()) {
                (Some(Ok(x)), _) => *x,
                (_, Some((_, p))) => match std::fs::read(p).map(|b| pyres::decode_result(&b)) {
                    Ok(Ok(x)) => x,
                    Ok(Err(e)) | Err(e) => Err(bare_error(&r, Some(format!("bad result: {e}")))),
                },
                _ => Err(bare_error(&r, None)),
            }
        };
        // `raw_dir=`: a remote run's `.raw` and FRA raws replace the target's (an earlier run's
        // go first, as in a local job; a failed run leaves none). A deck the coordinator ran
        // itself wrote them.
        let mut res = res;
        if let (Some(raws), false) = (self.raws, r.host == dist::IN_PROCESS) {
            let target = &raws[deck];
            let mut put = job::clear_raw(&self.decks[deck], target, self.fra_old);
            for (ext, p) in &r.files {
                let is_raw = ext == "raw" || bundle::fra_dev(ext).is_some();
                if put.is_ok() && res.is_ok() && is_raw {
                    let to = target.with_extension(ext);
                    put = move_file(p, &to)
                        .map_err(|e| JobError::Io(format!("{}: {e}", to.display())));
                }
            }
            if let (Err(e), true) = (put, res.is_ok()) {
                res = Err(e);
            }
        }
        for (_, p) in &r.files {
            let _ = std::fs::remove_file(p);
        }
        let wall = match &res {
            Ok(o) => o.wall_s,
            Err(_) => r.wall,
        };
        let _ = self.tx.send(HostEv::End(deck, r.host, wall, res));
    }
    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
    fn probed(&self, host: &str, slots: usize, speed: f64) {
        let _ = self.tx.send(HostEv::Probed(host.to_string(), slots, speed));
    }
    fn summary(&self, hosts: &[dist::HostSummary]) {
        let _ = self.tx.send(HostEv::Summary(hosts.to_vec()));
    }
}

/// A host's `progress` dict of the `"host"` (probed) and `"summary"` events.
fn host_dict<'p>(
    py: Python<'p>,
    host: &str,
    slots: usize,
    speed: f64,
) -> PyResult<Bound<'p, PyDict>> {
    let d = PyDict::new(py);
    d.set_item("host", host)?;
    d.set_item("slots", slots)?;
    d.set_item("speed", speed)?;
    Ok(d)
}

/// `run_many(..., hosts=...)`: the decks run on worker hosts through fs-cli `dist` (the CLI's
/// `--hosts` coordinator) with deck processes that run `job::run_job` and return its result
/// (fs-cli `pyres`), so each dict is the local one plus `"host"`. Without a `local` entry no
/// deck simulates in this process: a deck that cannot be bundled fails with its I/O error, one
/// every host failed on with `unavailable`. `progress(event)` and the signal / `cancel.is_set()`
/// checks run on the calling thread; Ctrl-C or a raising `progress` stops the batch (running
/// units are killed) and raises; `cancel` returns the finished results, the rest `cancelled`.
/// Besides `start`/`end`, `progress` gets `{"event": "host", host, slots, speed}` per probed
/// host and `{"event": "summary", "hosts": [...]}` once at the end; the Python side
/// keeps those two for `Results.hosts` and passes only `start`/`end` to the caller's callback.
fn run_hosts<'py>(
    py: Python<'py>,
    paths: &[PathBuf],
    opts: &Opts,
    req: &JobRequest,
    h: Hosts<'_>,
    progress: Option<Bound<'py, PyAny>>,
    cancel_obj: Option<Bound<'py, PyAny>>,
) -> PyResult<Bound<'py, PyList>> {
    let n = paths.len();
    let raws = h.raws;
    let texts: Vec<_> = (h.texts.iter())
        .map(|t| t.as_ref().map(|t| Arc::<[u8]>::from(&t[..])))
        .collect();
    let of = |i: usize| match texts.get(i) {
        Some(Some(t)) => {
            let mut o = opts.clone();
            o.swaps.text = Some(t.clone());
            std::borrow::Cow::Owned(o)
        }
        _ => std::borrow::Cow::Borrowed(opts),
    };
    if let Some(e) = &h.estimates
        && e.len() != n
    {
        return Err(PyValueError::new_err(
            "estimates must have one entry per deck",
        ));
    }
    let allow_local = h.specs.iter().any(|s| s.via == dist::Via::Local);
    // only the wheel is installed: a `local` host runs on threads of this process, as
    // `run_many(jobs=...)` does; what a worker process would do for it is refused by name
    let threads = allow_local && h.exe.is_none();
    if threads {
        dist::check_threads(&h.specs).map_err(PyValueError::new_err)?;
        fs_sparam::linalg::limit_threads(1);
    }
    let exe = h.exe.clone().unwrap_or_else(|| "fastspice".into());
    // the deck processes' options: those of `opts` (no raw unless `raw_dir=`, no LTspice
    // install search: the lib dirs are exactly the given ones, as in a local job)
    let mut args: Vec<String> = vec![
        "--mode".into(),
        h.mode.into(),
        "--spec".into(),
        opts.spec.name().into(),
        "--no-ltspice-lib".into(),
    ];
    if raws.is_none() {
        args.push("--no-raw".into());
    }
    if opts.raw_double {
        args.push("--raw-double".into());
    }
    match opts.meas_precision {
        Some(MeasPrecision::Float32) => args.push("--meas-f32".into()),
        Some(MeasPrecision::Double) => args.push("--meas-f64".into()),
        None => {}
    }
    for l in &opts.lib_dirs {
        args.push("--lib".into());
        args.push(l.to_string_lossy().into_owned());
    }
    args.push(pyres::PY_JOB_FLAG.into());
    args.push(h.pj.to_arg());

    let cancel = AtomicBool::new(false);
    let here: std::sync::Mutex<Vec<Option<Result<JobOutput, JobError>>>> =
        std::sync::Mutex::new((0..n).map(|_| None).collect());
    let local = |i: usize| -> (Vec<u8>, i32) {
        let deck = &paths[i];
        let own = of(i);
        let fo = fs_front::FrontOptions {
            lib_dirs: own.lib_dirs.clone(),
            swaps: own.swaps.clone(),
            ..Default::default()
        };
        let r = match bundle::plan_with(deck, &args, &fo, bundle::RawMode::Drop) {
            Ok(_) if !allow_local => Err(JobError::Unavailable(format!(
                "{}: no worker host could run the deck (host warnings on stderr)",
                deck.display()
            ))),
            Err(e) if !allow_local => Err(JobError::Io(format!("{}: {e}", deck.display()))),
            _ => {
                let start = Instant::now();
                let ctl = Control {
                    deadline: h.timeout.and_then(|t| start.checked_add(t)),
                    cancel: Some(&cancel),
                    limit: None,
                    noise: None,
                };
                let req = deck_req(req, raws, i);
                catch_unwind(AssertUnwindSafe(|| job::run_job(deck, &own, &req, ctl)))
                    .unwrap_or_else(|p| {
                        Err(JobError::Internal(format!(
                            "fs-py coordinator panicked: {}{}",
                            panic_message(p.as_ref()),
                            fs_cli::panic_location()
                        )))
                    })
            }
        };
        let code = r.as_ref().map_or_else(JobError::exit_code, |_| 0);
        here.lock().unwrap_or_else(|e| e.into_inner())[i] = Some(r);
        (Vec::new(), code)
    };
    let on_thread = |job: dist::Local<'_>, halt: &AtomicBool, size: &dyn Fn(u64)| {
        // `timeout` is for the caller's decks, not for the probe
        let timeout = h.timeout.filter(|_| !matches!(job, dist::Local::Probe(_)));
        let start = Instant::now();
        let ctl = Control {
            deadline: timeout.and_then(|t| start.checked_add(t)),
            cancel: Some(halt),
            limit: None,
            noise: None,
        };
        // the `.raw` first gets a name of its own: the deck may also run on another host
        let (deck, i, raw) = match job {
            dist::Local::Probe(p) => (p, None, None),
            dist::Local::Deck { i, unit } => (
                paths[i].as_path(),
                Some(i),
                raw_at(raws, i).map(|t| dist::staged_name(t, unit, "raw")),
            ),
        };
        let req = match i {
            Some(_) => JobRequest {
                raw: raw.clone(),
                fra_old: None,
                ..req.clone()
            },
            None => JobRequest::default(),
        };
        let own = i.map_or(std::borrow::Cow::Borrowed(opts), of);
        let run = || job::run_job_sized(deck, &own, &req, ctl, Some(size));
        let (r, stderr) = fs_cli::notices::held(|| {
            catch_unwind(AssertUnwindSafe(run)).unwrap_or_else(|p| {
                Err(JobError::Internal(format!(
                    "fs-py worker panicked: {}{}",
                    panic_message(p.as_ref()),
                    fs_cli::panic_location()
                )))
            })
        });
        let files = raw.as_deref().and_then(|p| {
            let stem = p.file_stem()?.to_string_lossy().into_owned();
            Some(bundle::outputs_in(p.parent()?, &stem))
        });
        dist::LocalRun {
            code: r.as_ref().map_or_else(JobError::exit_code, |_| 0),
            stderr,
            files: files.unwrap_or_default(),
            own: Box::new(r),
        }
    };
    let in_process = threads.then(|| dist::InProcess {
        slots: fs_cli::pool::profile(fs_cli::pool::JobsSpec::Auto).workers,
        stack: STACK,
        run: &on_thread,
    });
    let (tx, rx) = mpsc::channel::<HostEv>();
    let mut results: Vec<Option<(String, Result<JobOutput, JobError>)>> =
        (0..n).map(|_| None).collect();
    let mut raised: Option<PyErr> = None;
    let mut interrupted = false;
    fn ev_dict<'p>(
        py: Python<'p>,
        kind: &str,
        i: usize,
        deck: &Path,
        host: &str,
    ) -> PyResult<Bound<'p, PyDict>> {
        let d = PyDict::new(py);
        d.set_item("event", kind)?;
        d.set_item("index", i)?;
        d.set_item("deck", deck.to_string_lossy())?;
        d.set_item("host", host)?;
        Ok(d)
    }
    let progress: Option<Py<PyAny>> = progress.map(Bound::unbind);
    let cancel_obj: Option<Py<PyAny>> = cancel_obj.map(Bound::unbind);
    let spawned = py.detach(|| {
        // owned by this closure (a Receiver is Send, not Sync)
        let rx = rx;
        std::thread::scope(|s| {
            let d = dist::Dist {
                decks: paths,
                texts: &texts,
                args: &args,
                lib_dirs: &opts.lib_dirs,
                dialect: None,
                raw: if raws.is_some() {
                    bundle::RawMode::Fetch
                } else {
                    bundle::RawMode::Drop
                },
                hosts: h.specs.clone(),
                ssh: h.ssh.clone(),
                exe: &exe,
                report: None,
                local: &local,
                sink: None,
                estimates: h.estimates.as_deref(),
                in_process,
            };
            let (cancel, here) = (&cancel, &here);
            let coordinator = std::thread::Builder::new()
                .name("fastspice-hosts".into())
                .stack_size(STACK)
                .spawn_scoped(s, move || {
                    let sink = PySink {
                        tx,
                        cancel,
                        here,
                        decks: paths,
                        raws,
                        fra_old: req.fra_old.as_deref(),
                    };
                    dist::run(&dist::Dist {
                        sink: Some(&sink),
                        ..d
                    })
                });
            let coordinator = match coordinator {
                Ok(c) => c,
                Err(e) => return Err(e),
            };
            loop {
                let ev = match rx.recv_timeout(POLL) {
                    Ok(ev) => Some(ev),
                    Err(mpsc::RecvTimeoutError::Timeout) => None,
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                };
                Python::attach(|py| {
                    let call = |e: PyResult<Bound<'_, PyDict>>| -> PyResult<()> {
                        if let Some(f) = &progress {
                            f.bind(py).call1((e?,))?;
                        }
                        Ok(())
                    };
                    let r = match ev {
                        Some(HostEv::Start(i, host)) => {
                            call(ev_dict(py, "start", i, &paths[i], &host))
                        }
                        Some(HostEv::End(i, host, wall, res)) => {
                            let e = ev_dict(py, "end", i, &paths[i], &host).and_then(|d| {
                                d.set_item("wall_s", wall)?;
                                d.set_item("ok", res.is_ok())?;
                                d.set_item(
                                    "exit_code",
                                    res.as_ref().map_or_else(JobError::exit_code, |_| 0),
                                )?;
                                Ok(d)
                            });
                            results[i] = Some((host, res));
                            call(e)
                        }
                        Some(HostEv::Probed(host, slots, speed)) => {
                            call(host_dict(py, &host, slots, speed).and_then(|d| {
                                d.set_item("event", "host")?;
                                Ok(d)
                            }))
                        }
                        Some(HostEv::Summary(rows)) => {
                            let e = (|| {
                                let l = PyList::empty(py);
                                for s in &rows {
                                    let d = host_dict(py, &s.host, s.slots, s.speed)?;
                                    d.set_item("decks", s.decks)?;
                                    d.set_item("wall_s", s.wall)?;
                                    d.set_item("per_slot_s", s.per_slot())?;
                                    l.append(d)?;
                                }
                                let d = PyDict::new(py);
                                d.set_item("event", "summary")?;
                                d.set_item("hosts", l)?;
                                Ok(d)
                            })();
                            call(e)
                        }
                        None => Ok(()),
                    };
                    if let Err(e) = r {
                        if raised.is_none() {
                            raised = Some(e);
                        }
                        cancel.store(true, Ordering::Relaxed);
                    }
                    if !interrupted && let Err(e) = py.check_signals() {
                        interrupted = true;
                        if raised.is_none() {
                            raised = Some(e);
                        }
                        cancel.store(true, Ordering::Relaxed);
                    }
                    if let Some(c) = &cancel_obj {
                        match c
                            .bind(py)
                            .call_method0("is_set")
                            .and_then(|v| v.is_truthy())
                        {
                            Ok(true) => cancel.store(true, Ordering::Relaxed),
                            Ok(false) => {}
                            Err(e) => {
                                if raised.is_none() {
                                    raised = Some(e);
                                }
                                cancel.store(true, Ordering::Relaxed);
                            }
                        }
                    }
                });
            }
            Ok(coordinator.join())
        })
    });
    let code = match spawned {
        Err(e) => {
            return Err(PyRuntimeError::new_err(format!(
                "fastspice: cannot start the coordinator thread: {e}"
            )));
        }
        Ok(Err(p)) => {
            return Err(PyRuntimeError::new_err(format!(
                "fastspice: the multi-host coordinator panicked: {}",
                panic_message(p.as_ref())
            )));
        }
        Ok(Ok(c)) => c,
    };
    if let Some(e) = raised {
        return Err(e);
    }
    let cancelled = cancel.load(Ordering::Relaxed);
    let out = PyList::empty(py);
    for (i, (p, r)) in paths.iter().zip(results).enumerate() {
        let (host, mut r) = r.unwrap_or_else(|| {
            let e = if cancelled {
                JobError::Cancelled
            } else {
                JobError::Unavailable(format!(
                    "the multi-host batch stopped before this deck finished (exit code {code}; \
                     the reason is on stderr)"
                ))
            };
            (String::new(), Err(e))
        });
        let d = result_dict(py, p, &mut r, raw_at(raws, i))?;
        d.set_item("host", if host.is_empty() { None } else { Some(host) })?;
        out.append(d)?;
    }
    Ok(out)
}

fn plan_dict<'py>(py: Python<'py>, r: &PlanReport) -> PyResult<Bound<'py, PyDict>> {
    let d = PyDict::new(py);
    d.set_item("declines", findings_list(py, &r.declines)?)?;
    d.set_item("warnings", findings_list(py, &r.warnings)?)?;
    let pts = PyList::empty(py);
    for p in &r.points {
        let x = PyDict::new(py);
        x.set_item("params", p.values.clone())?;
        x.set_item("structure_hash", format!("{:016x}", p.structure_hash))?;
        x.set_item("values_hash", format!("{:016x}", p.values_hash))?;
        match &p.decline {
            Some(f) => x.set_item("decline", finding_dict(py, f)?)?,
            None => x.set_item("decline", py.None())?,
        }
        pts.append(x)?;
    }
    d.set_item("points", pts)?;
    Ok(d)
}

/// Load and plan a deck without simulating (the Python side's `plan`).
#[pyfunction]
#[pyo3(signature = (path, *, spec=None, lib_dirs=Vec::new(), text=None))]
fn plan<'py>(
    py: Python<'py>,
    path: PathBuf,
    spec: Option<&str>,
    lib_dirs: Vec<PathBuf>,
    text: Text,
) -> PyResult<Bound<'py, PyDict>> {
    install_panic_hook();
    let mut opts = Opts {
        mode: Mode::Run,
        spec: parse_spec(spec)?,
        raw_double: false,
        write_raw: false,
        lib_dirs,
        library: None,
        dialect: None,
        stats: false,
        meas_precision: None,
        options: vec![],
        rows_mem: None,
        spill_dir: None,
        remote: None,
        swaps: Default::default(),
        smooth_all: false,
        unsmoothed: false,
        fra_old: None,
        raw_stream: None,
        snp: None,
    };
    opts = with_text(opts, &text);
    let mut r = execute(py, 1, 1, |_, cancel| {
        let ctl = Control {
            cancel: Some(cancel),
            ..Control::default()
        };
        job::plan_deck_under(&path, &opts, ctl)
    })?;
    let r = r
        .pop()
        .unwrap_or(Err(JobError::Internal("no plan result".into())));
    let d = match &r {
        Ok(p) => {
            let d = plan_dict(py, p)?;
            d.set_item("error", py.None())?;
            d
        }
        Err(e) => {
            let d = PyDict::new(py);
            d.set_item("error", error_dict(py, e, &path)?)?;
            d
        }
    };
    // e: the include closure as a `--hosts` bundle records it (the loader's own file
    // table: every opened path, sha256, size; a missing include is absent) and its content
    // hash; None when a file of it cannot be read (a missing deck, a read error, non-UTF-8)
    let fo = fs_front::FrontOptions {
        lib_dirs: opts.lib_dirs.clone(),
        swaps: opts.swaps.clone(),
        ..Default::default()
    };
    let closure = py.detach(|| bundle::plan_with(&path, &[], &fo, bundle::RawMode::Drop));
    match closure {
        Ok(b) => {
            let files = PyList::empty(py);
            for f in &b.files {
                let x = PyDict::new(py);
                x.set_item("path", &f.opened)?;
                x.set_item("canonical", &f.canonical)?;
                x.set_item("sha256", fs_cli::wire::hex(&f.sha))?;
                x.set_item("size", f.size)?;
                files.append(x)?;
            }
            d.set_item("inputs", files)?;
            d.set_item("content_hash", fs_cli::wire::hex(&bundle::content_hash(&b)))?;
        }
        Err(_) => {
            d.set_item("inputs", py.None())?;
            d.set_item("content_hash", py.None())?;
        }
    }
    Ok(d)
}

/// Read an LTspice `.raw` file with fs-out's reader (tests compare vectors with the CLI's raw):
/// `{"flags", "offset", "plots": [[(name, bytes of f64), ...] per step]}`.
#[pyfunction]
fn _read_raw<'py>(py: Python<'py>, path: PathBuf) -> PyResult<Bound<'py, PyDict>> {
    let data = std::fs::read(&path)
        .map_err(|e| pyo3::exceptions::PyOSError::new_err(format!("{}: {e}", path.display())))?;
    let raw = fs_out::raw::read_raw(&data).map_err(|e| PyValueError::new_err(e.to_string()))?;
    let d = PyDict::new(py);
    d.set_item("double", raw.header.double)?;
    d.set_item("offset", raw.header.offset)?;
    let plots = PyList::empty(py);
    for p in &raw.plots {
        let cols = PyList::empty(py);
        for (n, c) in p.names.iter().zip(&p.cols) {
            let v = match c {
                fs_out::Column::Real(v) => VecData::F64(v.clone()),
                fs_out::Column::Complex(v) => {
                    VecData::Complex(v.iter().map(|z| (z.re, z.im)).collect())
                }
            };
            cols.append(vec_entry(py, n, &v)?)?;
        }
        plots.append(cols)?;
    }
    d.set_item("plots", plots)?;
    Ok(d)
}

/// `fastspice analyze ARGV...` (fs-cli `analyze`, crate fs-analysis): the CLI's exit code,
/// stdout and stderr, so Python reads exactly the CLI's JSON. Runs without the GIL (a deck as
/// the source is simulated first).
#[pyfunction]
fn _analyze(py: Python<'_>, argv: Vec<String>) -> (i32, String, String) {
    py.detach(|| {
        let (mut out, mut err) = (String::new(), String::new());
        let code = fs_cli::analyze::run(&argv, &mut out, &mut err);
        (code, out, err)
    })
}

/// `fastspice pulses ARGV...` (fs-cli `pulses`, the standard test-pulse library): the CLI's
/// exit code, stdout and stderr.
#[pyfunction]
fn _pulses(py: Python<'_>, argv: Vec<String>) -> (i32, String, String) {
    py.detach(|| {
        let (mut out, mut err) = (String::new(), String::new());
        let code = fs_cli::pulses::run(&argv, &mut out, &mut err);
        (code, out, err)
    })
}

/// `fastspice ibis ARGV...` (fs-cli `ibis`): the CLI's exit code, stdout and stderr.
#[pyfunction]
fn _ibis(py: Python<'_>, argv: Vec<String>) -> (i32, String, String) {
    py.detach(|| {
        let (mut out, mut err) = (String::new(), String::new());
        let code = fs_cli::ibis::run(&argv, &mut out, &mut err);
        (code, out, err)
    })
}

/// Complex values from the native-endian (re, im) doubles of a `complex128` array.
pub(crate) fn complex_values(b: &[u8]) -> PyResult<Vec<fs_sparam::C64>> {
    if b.len() % 16 != 0 {
        return Err(PyValueError::new_err("s must hold complex128 values"));
    }
    let v = |b: &[u8]| f64::from_ne_bytes(b.try_into().expect("8 bytes"));
    Ok((b.chunks_exact(16))
        .map(|c| fs_sparam::C64 {
            re: v(&c[..8]),
            im: v(&c[8..]),
        })
        .collect())
}

fn complex_bytes<'py>(py: Python<'py>, v: &[fs_sparam::C64]) -> Bound<'py, PyBytes> {
    let b: Vec<u8> = (v.iter())
        .flat_map(|z| z.re.to_ne_bytes().into_iter().chain(z.im.to_ne_bytes()))
        .collect();
    PyBytes::new(py, &b)
}

fn value_error(e: impl std::fmt::Display) -> PyErr {
    PyValueError::new_err(e.to_string())
}

/// Fixtures of `deembed` / `embed`: ports of the network, the fixture, its outer and inner ports
/// (all 1-based).
type Fixtures<'py> = Vec<(
    Vec<usize>,
    PyRef<'py, SparamNetwork>,
    Vec<usize>,
    Vec<usize>,
)>;

/// Quantities by column name.
type Columns = Vec<(String, Vec<f64>)>;

/// The network behind `fastspice.SParams`: fs-sparam's data type with everything a Touchstone
/// file can hold (S, reference impedances, port names, modes, noise parameters).
#[pyclass(frozen, name = "_Network", module = "fastspice._native")]
struct SparamNetwork(fs_sparam::NPort);

impl SparamNetwork {
    fn with_fixtures<T>(
        list: &Fixtures,
        run: impl FnOnce(&[fs_sparam::deembed::Fixture]) -> Result<T, fs_sparam::Error>,
    ) -> PyResult<T> {
        let zero = |v: &[usize]| -> PyResult<Vec<usize>> {
            (v.iter())
                .map(|i| {
                    i.checked_sub(1)
                        .ok_or_else(|| PyValueError::new_err("port numbers start at 1"))
                })
                .collect()
        };
        let maps = (list.iter())
            .map(|(p, _, o, i)| Ok([zero(p)?, zero(o)?, zero(i)?]))
            .collect::<PyResult<Vec<_>>>()?;
        let v: Vec<fs_sparam::deembed::Fixture> = (list.iter().zip(&maps))
            .map(|(x, [p, o, i])| fs_sparam::deembed::Fixture {
                ports: p,
                net: &x.1.0,
                outer: o,
                inner: i,
            })
            .collect();
        run(&v).map_err(value_error)
    }
}

fn termination(g: (f64, f64)) -> PyResult<fs_sparam::C64> {
    if g.0 * g.0 + g.1 * g.1 < 1.0 {
        Ok(fs_sparam::C64 { re: g.0, im: g.1 })
    } else {
        Err(PyValueError::new_err(
            "a source or load reflection coefficient needs a magnitude below 1",
        ))
    }
}

#[pymethods]
impl SparamNetwork {
    /// `s`: `complex128` bytes, `s[k][i][j]` = S(i+1)(j+1) at frequency k. `ports`: names or empty.
    /// `noise`: rows of frequency, NFmin (dB), Rn (ohm), Gopt (re, im), and the noise figure (dB) at the
    /// reference of port 1 as the run computed it (NaN: not known). `large`: the comment lines of
    /// large-signal data below the marker; empty: a linear network.
    #[new]
    fn new(
        f: Vec<f64>,
        z0: Vec<f64>,
        ports: Vec<String>,
        s: &[u8],
        noise: Vec<(f64, f64, f64, f64, f64, f64)>,
        large: Vec<String>,
    ) -> PyResult<Self> {
        let mut p = fs_sparam::NPort::new(f, z0, complex_values(s)?).map_err(value_error)?;
        if !ports.is_empty() {
            p = p.with_names(ports).map_err(value_error)?;
        }
        let nf = noise.iter().map(|x| x.5).collect();
        let noise = (noise.into_iter())
            .map(|(f, nfmin_db, rn, re, im, _)| fs_sparam::NoisePoint {
                f,
                nfmin_db,
                gopt: fs_sparam::C64 { re, im },
                rn,
            })
            .collect();
        p.with_noise(noise)
            .and_then(|p| p.with_matched_nf(nf))
            .map(|p| match large.is_empty() {
                true => p,
                false => p.with_large_signal(large),
            })
            .map(SparamNetwork)
            .map_err(value_error)
    }

    /// The comment lines of large-signal data; empty: a linear network.
    fn large(&self) -> Vec<String> {
        self.0.large_signal().to_vec()
    }

    /// Reads a Touchstone file; also returns what the reader had to assume.
    #[staticmethod]
    fn read(data: &[u8], name: &str) -> PyResult<(Self, Vec<String>)> {
        use fs_sparam::touchstone::{ReadOptions, ports_from_name, read_with};
        let o = ReadOptions {
            ports: ports_from_name(name),
            ..Default::default()
        };
        let t = read_with(data, &o).map_err(|e| PyValueError::new_err(format!("{name}: {e}")))?;
        let notes = t.notices.iter().map(|n| match n.line {
            0 => n.msg.clone(),
            l => format!("line {l}: {}", n.msg),
        });
        let notes = notes.chain(fs_cli::snp::impossible_noise(&t.net));
        let notes = notes.collect();
        Ok((SparamNetwork(t.net), notes))
    }

    /// The text of a Touchstone file, its version, 1 or 2, and what is said about noise parameters that
    /// are left out.
    fn write<'py>(
        &self,
        py: Python<'py>,
        format: &str,
    ) -> PyResult<(Bound<'py, PyBytes>, u8, Option<String>)> {
        use fs_sparam::touchstone::{Version, WriteOptions, write};
        let format = fs_cli::snp::format(format)
            .ok_or_else(|| PyValueError::new_err("format must be \"ri\", \"ma\" or \"db\""))?;
        let o = WriteOptions {
            format,
            version: None,
            comments: vec![format!("fastspice {}", env!("CARGO_PKG_VERSION"))],
        };
        let (mut net, lost) = self.0.without_lost_noise().map_err(value_error)?;
        if net.names().is_empty() {
            let names = (1..=net.n()).map(|i| format!("port{i}")).collect();
            net = net.with_names(names).map_err(value_error)?;
        }
        let w = write(&net, &o).map_err(value_error)?;
        let v = if w.version == Version::V2 { 2 } else { 1 };
        let lost = (lost > 0).then(|| fs_cli::snp::lost_noise(lost));
        Ok((PyBytes::new(py, &w.bytes), v, lost))
    }

    fn f(&self) -> Vec<f64> {
        self.0.f().to_vec()
    }
    fn z0(&self) -> Vec<f64> {
        self.0.z0().to_vec()
    }
    fn ports(&self) -> Vec<String> {
        self.0.names().to_vec()
    }
    /// `d1`, `c1`, ... of mixed-mode data, else None.
    fn modes(&self) -> Option<Vec<String>> {
        self.0.mode_labels()
    }

    /// S, Z, Y or H (`kind` "s", "z", "y", "h") as `complex128` bytes; NaN where it does not exist.
    fn matrix<'py>(&self, py: Python<'py>, kind: &str) -> PyResult<Bound<'py, PyBytes>> {
        let n = &self.0;
        let v = match kind {
            "s" => return Ok(complex_bytes(py, n.s())),
            "z" => n.z(),
            "y" => n.y(),
            "h" => (n.h()).ok_or_else(|| PyValueError::new_err("H exists for two ports only"))?,
            _ => return Err(PyValueError::new_err("kind must be s, z, y or h")),
        };
        Ok(complex_bytes(py, &v))
    }

    fn renormalize(&self, z0: Vec<f64>) -> PyResult<Self> {
        self.0
            .renormalize(&z0)
            .map(SparamNetwork)
            .map_err(value_error)
    }
    /// The device, the amplification of errors per frequency, and the number of lost frequencies.
    fn deembed(&self, fixtures: Fixtures) -> PyResult<(Self, Vec<f64>, usize)> {
        let d = Self::with_fixtures(&fixtures, |f| fs_sparam::deembed::deembed(&self.0, f))?;
        Ok((SparamNetwork(d.net), d.amplification, d.lost))
    }
    fn embed(&self, fixtures: Fixtures) -> PyResult<Self> {
        Self::with_fixtures(&fixtures, |f| fs_sparam::embed::embed(&self.0, f)).map(SparamNetwork)
    }
    fn cascade(&self, next: PyRef<Self>) -> PyResult<Self> {
        fs_sparam::embed::cascade(&self.0, &next.0)
            .map(SparamNetwork)
            .map_err(value_error)
    }
    /// `1-3,2-4`.
    fn mixed(&self, pairs: &str) -> PyResult<Self> {
        let p = fs_cli::analyze::sparam::parse_pairs(pairs).map_err(value_error)?;
        self.0.mixed(&p).map(SparamNetwork).map_err(value_error)
    }
    fn single_ended(&self) -> PyResult<Self> {
        self.0
            .single_ended()
            .map(SparamNetwork)
            .map_err(value_error)
    }
    /// `2,1` or `d1,d2`.
    fn select(&self, ports: &str) -> PyResult<Self> {
        let p = fs_cli::analyze::sparam::parse_ports(ports, &self.0).map_err(value_error)?;
        self.0.select(&p).map(SparamNetwork).map_err(value_error)
    }
    fn window(&self, from: f64, to: f64) -> PyResult<Self> {
        self.0
            .window(from, to)
            .map(SparamNetwork)
            .map_err(value_error)
    }

    /// The columns of `fastspice analyze sparam`.
    fn quantities(&self, gs: (f64, f64), gl: (f64, f64)) -> PyResult<Columns> {
        let (gs, gl) = (termination(gs)?, termination(gl)?);
        Ok(fs_cli::analyze::sparam::table(&self.0, gs, gl))
    }
    /// Frequencies and columns of the noise data; None without.
    fn noise(&self, gs: (f64, f64), circles: Vec<f64>) -> PyResult<Option<(Vec<f64>, Columns)>> {
        let gs = termination(gs)?;
        Ok(fs_cli::analyze::sparam::noise_table(&self.0, gs, &circles))
    }
    /// The result of `--tdr SPEC` of `fastspice analyze sparam` as JSON.
    fn tdr(&self, spec: &str) -> PyResult<String> {
        use fs_cli::analyze::tdr::{Spec, Tdr};
        let s = Spec::parse(spec).map_err(value_error)?;
        Ok(Tdr::new(&self.0, &s).map_err(value_error)?.json())
    }
    /// The checks as JSON.
    fn check(
        &self,
        limits: Vec<(String, f64)>,
        require: Vec<String>,
        symmetry: Option<String>,
    ) -> PyResult<String> {
        use fs_cli::analyze::sparam::{CheckOptions, check, checks_json, parse_partner};
        let mut o = CheckOptions::default();
        for (n, v) in &limits {
            o.set(n, *v).map_err(value_error)?;
        }
        let names: Vec<&str> = require.iter().map(String::as_str).collect();
        o.require(&names).map_err(value_error)?;
        if let Some(s) = symmetry {
            o.partner = Some(parse_partner(&s, self.0.n()).map_err(value_error)?);
        }
        Ok(checks_json(&check(&self.0, &o).map_err(value_error)?))
    }
}

/// Exercise the panic boundary: a job that panics (`"panic"`) or panics with a non-string
/// payload (`"payload"`) on a worker thread; returns the error dict.
#[pyfunction]
fn _selftest<'py>(py: Python<'py>, what: &str) -> PyResult<Bound<'py, PyDict>> {
    install_panic_hook();
    let kind = what.to_string();
    let mut r = execute(py, 1, 1, |_, _| -> Result<(), JobError> {
        match kind.as_str() {
            "payload" => std::panic::panic_any(42_u32),
            _ => panic!("fs-py selftest panic"),
        }
    })?;
    match r.pop() {
        Some(Err(e)) => error_dict(py, &e, Path::new("")),
        _ => Err(PyRuntimeError::new_err("selftest did not fail")),
    }
}

#[pymodule]
fn _native(m: &Bound<'_, PyModule>) -> PyResult<()> {
    // FASTSPICE_MODEL_CACHE names another folder, or off; read once, at the import
    fs_cli::model_cache::install(None);
    m.add("__version__", env!("CARGO_PKG_VERSION"))?;
    m.add("SPEC_VERSION", SpecVersion::LATEST.name())?;
    m.add(
        "SPEC_VERSIONS",
        SpecVersion::ALL.map(SpecVersion::name).to_vec(),
    )?;
    m.add_function(wrap_pyfunction!(run_many, m)?)?;
    m.add_function(wrap_pyfunction!(plan, m)?)?;
    m.add_function(wrap_pyfunction!(_dialect, m)?)?;
    m.add_function(wrap_pyfunction!(_pieces, m)?)?;
    m.add_function(wrap_pyfunction!(_encode, m)?)?;
    m.add_class::<study::Study>()?;
    m.add_class::<state::TranState>()?;
    m.add_function(wrap_pyfunction!(state::_settle, m)?)?;
    m.add_function(wrap_pyfunction!(state::_load_state, m)?)?;
    m.add_function(wrap_pyfunction!(optimize::_optimize, m)?)?;
    m.add_function(wrap_pyfunction!(emc::_emc, m)?)?;
    m.add_function(wrap_pyfunction!(emc::_emc_run, m)?)?;
    m.add_function(wrap_pyfunction!(tolerance::_tolerance, m)?)?;
    m.add_function(wrap_pyfunction!(tolerance::_tolerance_run, m)?)?;
    m.add_function(wrap_pyfunction!(_read_raw, m)?)?;
    m.add_function(wrap_pyfunction!(_analyze, m)?)?;
    m.add_function(wrap_pyfunction!(_pulses, m)?)?;
    m.add_function(wrap_pyfunction!(_ibis, m)?)?;
    m.add_class::<SparamNetwork>()?;
    m.add_class::<spectrum::Lines>()?;
    m.add_function(wrap_pyfunction!(spectrum::_hb_wave, m)?)?;
    m.add_function(wrap_pyfunction!(_selftest, m)?)?;
    Ok(())
}

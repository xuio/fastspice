//! `fastspice.settle`: runs that start from one saved state (fs-cli `variants`).

use std::path::PathBuf;
use std::time::{Duration, Instant};

use fs_cli::job::{Control, JobError, JobRequest, Opts, VectorSel};
use fs_cli::variants::{Changes, Settled, Span};
use fs_front::vary::{Op, Override};
use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyList};

use super::study::Number;
use super::{Text, execute, install_panic_hook, parse_mode, parse_spec, result_dict, with_text};

/// (name, operation, number)
type Change = (String, String, Number);
/// (length, maximum time step, changed values, sources with their new text)
type RunArg = (f64, Option<f64>, Vec<Change>, Vec<(String, String)>);

/// The changed values of a run, as `Study` takes them.
pub(super) fn overrides(py: Python<'_>, v: Vec<Change>) -> PyResult<Vec<Override>> {
    v.into_iter()
        .map(|(target, op, v)| {
            let v = v
                .value()
                .map_err(|e| PyValueError::new_err(format!("{target}: {}", e.value(py))))?;
            let op = match op.as_str() {
                "=" => Op::Set(v),
                "*" => Op::Scale(v),
                "+" => Op::Add(v),
                o => return Err(PyValueError::new_err(format!("{target}: operation {o:?}"))),
            };
            Ok(Override { target, op })
        })
        .collect()
}

fn limit(timeout: Option<f64>) -> PyResult<Option<Duration>> {
    match timeout {
        Some(t) if t > 0.0 => Ok(Duration::try_from_secs_f64(t).ok()),
        Some(t) => Err(PyValueError::new_err(format!(
            "timeout must be positive, got {t}"
        ))),
        None => Ok(None),
    }
}

/// A circuit at one time point.
#[pyclass(frozen, module = "fastspice._native")]
pub struct TranState {
    inner: Settled,
}

#[pymethods]
impl TranState {
    #[getter]
    fn time(&self) -> f64 {
        self.inner.state.time
    }

    #[getter]
    fn period(&self) -> Option<f64> {
        self.inner.period
    }

    #[getter]
    fn ceiling(&self) -> f64 {
        self.inner.ceiling()
    }

    #[getter]
    fn deck(&self) -> PathBuf {
        self.inner.deck().to_path_buf()
    }

    fn get(&self, name: &str) -> Option<f64> {
        self.inner.state.get(name)
    }

    /// What a file of this state has.
    fn text(&self) -> String {
        self.inner.text()
    }

    /// One dict per item of `runs` as `run_many` of the package has them, with the state at the
    /// end of the run as `state`.
    #[pyo3(signature = (runs, *, jobs=None, vectors=None, all_vectors=false, timeout=None,
        log=false))]
    #[allow(clippy::too_many_arguments)]
    fn run_many<'py>(
        &self,
        py: Python<'py>,
        runs: Vec<RunArg>,
        jobs: Option<usize>,
        vectors: Option<Vec<String>>,
        all_vectors: bool,
        timeout: Option<f64>,
        log: bool,
    ) -> PyResult<Bound<'py, PyList>> {
        let req = JobRequest {
            vectors: match (all_vectors, vectors) {
                (true, _) => VectorSel::All,
                (false, Some(v)) => VectorSel::Names(v),
                (false, None) => VectorSel::None,
            },
            log,
            ..JobRequest::default()
        };
        let jobs = match jobs {
            Some(0) => return Err(PyValueError::new_err("jobs must be at least 1")),
            Some(j) => j,
            None => std::thread::available_parallelism().map_or(1, |n| n.get()),
        };
        let timeout = limit(timeout)?;
        let mut args = Vec::with_capacity(runs.len());
        for (tstop, tmax, v, sources) in runs {
            let span = Span {
                tstop: Some(tstop),
                tmax,
            };
            let values = overrides(py, v)?;
            args.push((span, Changes { values, sources }));
        }
        let results = execute(py, args.len(), jobs, |i, cancel| {
            let ctl = Control {
                deadline: timeout.and_then(|t| Instant::now().checked_add(t)),
                cancel: Some(cancel),
                limit: None,
                noise: None,
            };
            self.inner.run(&args[i].1, args[i].0, &req, ctl)
        })?;
        let out = PyList::empty(py);
        for r in results {
            let (r, end) = match r {
                Ok((o, end)) => (Ok(o), Some(end)),
                Err(e) => (Err(e), None),
            };
            out.append(with_state(py, self.inner.deck(), r, end)?)?;
        }
        Ok(out)
    }
}

fn with_state<'py>(
    py: Python<'py>,
    deck: &std::path::Path,
    mut r: Result<fs_cli::job::JobOutput, JobError>,
    end: Option<Settled>,
) -> PyResult<Bound<'py, PyDict>> {
    let d = result_dict(py, deck, &mut r, None)?;
    let s = end.map(|inner| Py::new(py, TranState { inner }));
    d.set_item("state", s.transpose()?)?;
    Ok(d)
}

fn opts(mode: &str, spec: Option<&str>, lib_dirs: Vec<PathBuf>, text: &Text) -> PyResult<Opts> {
    let o = Opts {
        mode: parse_mode(mode)?,
        spec: parse_spec(spec)?,
        lib_dirs,
        // differences of two runs are often far smaller than the float32 of a `.raw` resolves
        raw_double: true,
        ..Opts::default()
    };
    Ok(with_text(o, text))
}

/// The state in the text of a file, for `deck` with `params`; an error is the dict of a failed run.
#[pyfunction]
#[pyo3(signature = (deck, text, *, params=vec![], mode="run", spec=None, lib_dirs=vec![], deck_text=None))]
#[allow(clippy::too_many_arguments)]
pub fn _load_state<'py>(
    py: Python<'py>,
    deck: PathBuf,
    text: &str,
    params: Vec<Change>,
    mode: &str,
    spec: Option<&str>,
    lib_dirs: Vec<PathBuf>,
    deck_text: Text,
) -> PyResult<Bound<'py, PyDict>> {
    install_panic_hook();
    let (o, values) = (
        opts(mode, spec, lib_dirs, &deck_text)?,
        overrides(py, params)?,
    );
    match py.detach(|| Settled::load(&deck, &o, values, text)) {
        Ok(inner) => {
            let d = PyDict::new(py);
            d.set_item("state", Py::new(py, TranState { inner })?)?;
            Ok(d)
        }
        Err(e) => with_state(py, &deck, Err(e), None),
    }
}

/// The dict of the settling run with its `state`. `steady` off: the state at `tstop`.
#[pyfunction]
#[pyo3(signature = (deck, *, tstop, steady, tmax=None, params=vec![], mode="run", spec=None,
    lib_dirs=vec![], timeout=None, deck_text=None))]
#[allow(clippy::too_many_arguments)]
pub fn _settle<'py>(
    py: Python<'py>,
    deck: PathBuf,
    tstop: Option<f64>,
    steady: bool,
    tmax: Option<f64>,
    params: Vec<Change>,
    mode: &str,
    spec: Option<&str>,
    lib_dirs: Vec<PathBuf>,
    timeout: Option<f64>,
    deck_text: Text,
) -> PyResult<Bound<'py, PyDict>> {
    install_panic_hook();
    let o = opts(mode, spec, lib_dirs, &deck_text)?;
    let (values, timeout) = (overrides(py, params)?, limit(timeout)?);
    let r = execute(py, 1, 1, |_, cancel| {
        let ctl = Control {
            deadline: timeout.and_then(|t| Instant::now().checked_add(t)),
            cancel: Some(cancel),
            limit: None,
            noise: None,
        };
        Settled::settle(&deck, &o, values.clone(), Span { tstop, tmax }, steady, ctl)
    })?;
    let (r, end) = match r.into_iter().next() {
        Some(Ok((s, o))) => (Ok(o), Some(s)),
        Some(Err(e)) => (Err(e), None),
        None => (Err(JobError::Internal("no result".into())), None),
    };
    with_state(py, &deck, r, end)
}

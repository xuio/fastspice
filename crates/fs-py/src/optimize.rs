//! `fastspice.optimize`: the optimizer (fs-cli `opt`) without files.

use std::path::{Path, PathBuf};

use fs_cli::job::Opts;
use fs_cli::opt::{self, Error, Request, Tolerance};
use fs_cli::study_file::{StudyFile, exit};
use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use pyo3::types::PyDict;

use super::{install_panic_hook, parse_mode, plain, tolerance, watched};

/// The study `study` (the tables of a study file as dicts): exit code, report as JSON, report as
/// text, the runs of the tolerance check with its report as text in front (empty without one). A
/// wrong study raises ValueError; any other problem gives (code, "", message, []).
#[pyfunction]
#[pyo3(signature = (study, *, jobs=None, mode="run", lib_dirs=vec![]))]
pub fn _optimize(
    py: Python<'_>,
    study: &Bound<'_, PyDict>,
    jobs: Option<usize>,
    mode: &str,
    lib_dirs: Vec<PathBuf>,
) -> PyResult<(i32, String, String, Vec<String>)> {
    install_panic_hook();
    let file = StudyFile::from_table(plain::table(study)?, "", Path::new(""))
        .map_err(|p| PyValueError::new_err(p.to_string()))?;
    let r = Request {
        file,
        path: None,
        opts: Opts {
            mode: parse_mode(mode)?,
            lib_dirs,
            ..Opts::default()
        },
        jobs: match jobs {
            Some(0) => return Err(PyValueError::new_err("jobs must be at least 1")),
            Some(j) => j,
            None => std::thread::available_parallelism().map_or(1, |n| n.get()),
        },
        mem: None,
        max_designs: None,
        restart: false,
    };
    let done = watched(py, |cancel| {
        opt::optimize(&r, cancel, &mut |_| {}).map(|o| {
            let runs = match &o.tolerance {
                Some(Tolerance::Done(r)) => std::iter::once(r.text())
                    .chain(tolerance::lines(r))
                    .collect(),
                _ => vec![],
            };
            (o.exit_code(), o.json(), o.text(), runs)
        })
    })?
    .unwrap_or_else(|| {
        Err(Error {
            code: exit::INTERNAL,
            message: "the study ended without a result".into(),
        })
    });
    match done {
        Ok(x) => Ok(x),
        Err(e) if e.code == exit::USAGE => Err(PyValueError::new_err(e.message)),
        Err(e) => Ok((e.code, String::new(), e.message, vec![])),
    }
}
